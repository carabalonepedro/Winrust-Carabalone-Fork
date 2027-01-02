// rs [-d X] <term>...   search file names on an NTFS volume (reads the MFT; needs an admin shell).
// rs [-d X] --serve     keep the index in memory, follow the USN journal, answer queries over a named pipe.
// With a server running, `rs <term>` answers in milliseconds; without one it scans the volume itself.
// rs --install / --uninstall   (admin) run the server at every boot as a SYSTEM scheduled task.
use std::{
    env,
    fs::{self, File},
    io::{self, BufWriter, Read, Write},
    mem::{ManuallyDrop, size_of},
    os::windows::io::FromRawHandle,
    path::PathBuf,
    ptr,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
mod common;
use common::*;
use windows_sys::Win32::{
    Foundation::*,
    Security::{
        Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, RevertToSelf, SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::*,
    System::{IO::DeviceIoControl, Ioctl::*, Pipes::*},
};

/// Compact file index. A file's slot is its MFT record number (the low 48 bits of the FRN; the sequence
/// number is dropped), so lookup is a plain Vec index. Names live in one byte arena instead of one
/// String each. ~12 bytes per slot + the name bytes, about a third of a HashMap<u64, (u64, String)>.
#[derive(Clone, Copy, Default)]
#[repr(C, packed(2))] // 10 bytes, not 12: ~3 MB less per 1.6 M slots (the snapshot file keeps its 12-byte slots)
struct Ent {
    parent: u32, // parent's record number
    off: u32,    // name offset in the arena
    len: u16,    // name length in bytes; 0 = slot unused
}

const _: () = assert!(size_of::<Ent>() == 10);

#[derive(Default)]
struct Index {
    ents: Vec<Ent>,
    arena: Vec<u8>,
    live: usize,
    garbage: usize, // arena bytes owned by deleted/renamed entries
}

const MAGIC: &[u8; 8] = b"RSIDX001";
const REC_MASK: u64 = (1 << 48) - 1;
const MAX_REC: usize = 1 << 28; // ignore absurd record numbers rather than allocating for them

impl Index {
    fn new() -> Self {
        Self::default()
    }

    fn len(&self) -> usize {
        self.live
    }

    fn insert(&mut self, frn: u64, parent: u64, name: &str) {
        let rec = (frn & REC_MASK) as usize;
        if rec >= MAX_REC || name.len() > u16::MAX as usize {
            return;
        }
        if rec >= self.ents.len() {
            // grow in fixed chunks: after shrink() a doubling Vec would double the whole index
            if rec >= self.ents.capacity() {
                self.ents.reserve_exact(rec + 1 - self.ents.len() + (1 << 16));
            }
            self.ents.resize(rec + 1, Ent::default());
        }
        let old = self.ents[rec].len as usize;
        if old > 0 {
            self.garbage += old;
        } else {
            self.live += 1;
        }
        if self.arena.capacity() - self.arena.len() < name.len() {
            self.arena.reserve_exact(1 << 20);
        }
        let off = self.arena.len() as u32;
        self.arena.extend_from_slice(name.as_bytes());
        self.ents[rec] = Ent { parent: (parent & REC_MASK) as u32, off, len: name.len() as u16 };
        // a dead name is kept until it is an eighth of the arena (was a third: ~4 MB held for nothing on a busy disk)
        if self.garbage > (2 << 20) && self.garbage * 8 > self.arena.len() {
            self.compact();
        }
    }

    fn remove(&mut self, frn: u64) {
        if let Some(e) = self.ents.get_mut((frn & REC_MASK) as usize)
            && e.len > 0
        {
            self.garbage += e.len as usize;
            e.len = 0;
            self.live -= 1;
        }
    }

    fn name(&self, e: &Ent) -> &str {
        // SAFETY: the arena only ever receives bytes of a &str, and (off, len) always span one whole name.
        unsafe { std::str::from_utf8_unchecked(&self.arena[e.off as usize..e.off as usize + e.len as usize]) }
    }

    /// (parent record, name) of a live record.
    fn get(&self, rec: u32) -> Option<(u32, &str)> {
        self.ents.get(rec as usize).filter(|e| e.len > 0).map(|e| (e.parent, self.name(e)))
    }

    /// `f(record number, name)` over every live entry, split across all cores; results keep record order.
    fn par_filter_map<T: Send>(&self, f: impl Fn(u32, &str) -> Option<T> + Sync) -> Vec<T> {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
        let chunk = self.ents.len().div_ceil(threads).max(1);
        std::thread::scope(|s| {
            let f = &f;
            let jobs: Vec<_> = self
                .ents
                .chunks(chunk)
                .enumerate()
                .map(|(ci, c)| {
                    s.spawn(move || {
                        let live = c.iter().enumerate().filter(|(_, e)| e.len > 0);
                        live.filter_map(|(i, e)| f((ci * chunk + i) as u32, self.name(e))).collect::<Vec<T>>()
                    })
                })
                .collect();
            jobs.into_iter().flat_map(|j| j.join().unwrap()).collect()
        })
    }

    fn compact(&mut self) {
        let mut arena = Vec::with_capacity(self.arena.len() - self.garbage);
        for e in self.ents.iter_mut().filter(|e| e.len > 0) {
            let s = e.off as usize;
            let off = arena.len() as u32;
            arena.extend_from_slice(&self.arena[s..s + e.len as usize]);
            e.off = off;
        }
        self.arena = arena;
        self.garbage = 0;
    }

    /// Snapshot file: header, then the slots, then the name arena. `jid`/`usn` = the journal position the
    /// snapshot is consistent with, so a later run can replay only what changed since.
    fn write_to(&self, w: &mut impl Write, jid: u64, usn: i64) -> io::Result<()> {
        w.write_all(MAGIC)?;
        for v in [jid, usn as u64, self.ents.len() as u64, self.arena.len() as u64, self.live as u64] {
            w.write_all(&v.to_le_bytes())?;
        }
        for e in &self.ents {
            w.write_all(&e.parent.to_le_bytes())?;
            w.write_all(&e.off.to_le_bytes())?;
            w.write_all(&e.len.to_le_bytes())?;
            w.write_all(&[0, 0])?;
        }
        w.write_all(&self.arena)
    }

    /// Inverse of write_to. None for anything that is not a fully consistent snapshot: the arena is read
    /// back through `from_utf8_unchecked`, so every live name is re-validated here.
    fn read_from(b: &[u8]) -> Option<(Index, u64, i64)> {
        const HEADER: usize = 8 + 5 * 8;
        if b.len() < HEADER || &b[..8] != MAGIC {
            return None;
        }
        let num = |i: usize| u64::from_le_bytes(b[8 + i * 8..16 + i * 8].try_into().unwrap());
        let (jid, usn, n_ents, arena_len, live) =
            (num(0), num(1) as i64, num(2) as usize, num(3) as usize, num(4) as usize);
        if n_ents > MAX_REC || b.len() != HEADER + n_ents * 12 + arena_len {
            return None;
        }
        let arena = b[HEADER + n_ents * 12..].to_vec();
        let (mut ents, mut seen, mut used) = (Vec::with_capacity(n_ents), 0usize, 0usize);
        for c in b[HEADER..HEADER + n_ents * 12].as_chunks::<12>().0 {
            let e = Ent {
                parent: u32::from_le_bytes(c[0..4].try_into().unwrap()),
                off: u32::from_le_bytes(c[4..8].try_into().unwrap()),
                len: u16::from_le_bytes(c[8..10].try_into().unwrap()),
            };
            if e.len > 0 {
                let name = arena.get(e.off as usize..e.off as usize + e.len as usize)?;
                std::str::from_utf8(name).ok()?;
                seen += 1;
                used += e.len as usize;
            }
            ents.push(e);
        }
        (seen == live).then(|| (Index { ents, arena, live, garbage: arena_len.saturating_sub(used) }, jid, usn))
    }

    /// Drop the slack left by growth; call once after the initial scan.
    fn shrink(&mut self) {
        self.compact();
        self.ents.shrink_to_fit();
        self.arena.shrink_to_fit();
    }
}
const SHOW: usize = 100;

/// Best-effort `IoPriorityHintVeryLow` on a file/volume handle so background scans & snapshot I/O stay out of foreground work.
fn set_very_low_io_priority(h: HANDLE) {
    #[repr(C, align(8))]
    struct IoPriorityHintInfo {
        hint: u32,
        _pad: u32,
    }
    const FILE_IO_PRIORITY_HINT_INFO: i32 = 12;
    const IO_PRIORITY_HINT_VERY_LOW: u32 = 0;
    let info = IoPriorityHintInfo { hint: IO_PRIORITY_HINT_VERY_LOW, _pad: 0 };
    unsafe {
        let _ = windows_sys::Win32::Storage::FileSystem::SetFileInformationByHandle(
            h,
            FILE_IO_PRIORITY_HINT_INFO,
            (&info as *const IoPriorityHintInfo).cast(),
            size_of::<IoPriorityHintInfo>() as u32,
        );
    }
}

fn open_volume(drive: char) -> Result<HANDLE, String> {
    open_volume_with(drive, false)
}

fn open_volume_with(drive: char, low_io: bool) -> Result<HANDLE, String> {
    let path: Vec<u16> = format!("\\\\.\\{drive}:").encode_utf16().chain([0]).collect();
    let h = unsafe {
        CreateFileW(
            path.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(format!(
            "cannot open {drive}: (error {}). Run from an elevated (admin) shell; volume must be NTFS.",
            unsafe { GetLastError() }
        ));
    }
    if low_io {
        set_very_low_io_priority(h);
    }
    Ok(h)
}

/// Calls f(frn, parent frn, reason, name) for each USN_RECORD_V2 in an ioctl reply (first 8 bytes = next cursor).
fn records(b: &[u8], mut f: impl FnMut(u64, u64, u32, String)) {
    let mut off = 8;
    while off + 60 <= b.len() {
        let r = &b[off..];
        let len = u32::from_le_bytes(r[0..4].try_into().unwrap()) as usize;
        if len == 0 || u16::from_le_bytes(r[4..6].try_into().unwrap()) != 2 {
            break; // only V2 (NTFS)
        }
        let frn = u64::from_le_bytes(r[8..16].try_into().unwrap());
        let parent = u64::from_le_bytes(r[16..24].try_into().unwrap());
        let reason = u32::from_le_bytes(r[40..44].try_into().unwrap());
        let nlen = u16::from_le_bytes(r[56..58].try_into().unwrap()) as usize;
        let noff = u16::from_le_bytes(r[58..60].try_into().unwrap()) as usize;
        let name: Vec<u16> =
            r[noff..noff + nlen].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        f(frn, parent, reason, String::from_utf16_lossy(&name));
        off += len;
    }
}

fn scan(h: HANDLE) -> Result<Index, String> {
    let mut idx = Index::new();
    let mut med = MFT_ENUM_DATA_V0 { StartFileReferenceNumber: 0, LowUsn: 0, HighUsn: i64::MAX };
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let mut n = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                h,
                FSCTL_ENUM_USN_DATA,
                &med as *const _ as _,
                size_of::<MFT_ENUM_DATA_V0>() as u32,
                buf.as_mut_ptr() as _,
                buf.len() as u32,
                &mut n,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            let e = unsafe { GetLastError() };
            return if e == ERROR_HANDLE_EOF {
                idx.shrink();
                Ok(idx)
            } else {
                Err(format!("FSCTL_ENUM_USN_DATA failed (error {e})"))
            };
        }
        let b = &buf[..n as usize];
        med.StartFileReferenceNumber = u64::from_le_bytes(b[..8].try_into().unwrap());
        records(b, |frn, parent, _, name| {
            idx.insert(frn, parent, &name);
        });
    }
}

fn journal(h: HANDLE) -> Result<USN_JOURNAL_DATA_V0, String> {
    let mut j: USN_JOURNAL_DATA_V0 = unsafe { std::mem::zeroed() };
    let mut n = 0u32;
    let query = |j: &mut USN_JOURNAL_DATA_V0, n: &mut u32| unsafe {
        DeviceIoControl(
            h,
            FSCTL_QUERY_USN_JOURNAL,
            ptr::null(),
            0,
            j as *mut _ as _,
            size_of::<USN_JOURNAL_DATA_V0>() as u32,
            n,
            ptr::null_mut(),
        ) != 0
    };
    if query(&mut j, &mut n) {
        return Ok(j);
    }
    let err = unsafe { GetLastError() };
    if err != ERROR_JOURNAL_NOT_ACTIVE {
        return Err(format!("USN journal not available (error {err})"));
    }
    // A drive nobody asked for one yet (a games or data disk) has none and the search used to give up on it. Made with
    // Windows' own default size (32 MB, grown 8 MB at a time), as its indexer would; nothing else on the drive changes.
    let create = CREATE_USN_JOURNAL_DATA { MaximumSize: 32 << 20, AllocationDelta: 8 << 20 };
    let made = unsafe {
        DeviceIoControl(
            h,
            FSCTL_CREATE_USN_JOURNAL,
            &create as *const _ as _,
            size_of::<CREATE_USN_JOURNAL_DATA>() as u32,
            ptr::null_mut(),
            0,
            &mut n,
            ptr::null_mut(),
        ) != 0
    };
    if !made || !query(&mut j, &mut n) {
        return Err(format!("USN journal not available and could not be made (error {})", unsafe { GetLastError() }));
    }
    Ok(j)
}

/// The live index plus the journal position it is consistent with. Index and position change together
/// under one lock, so a snapshot taken under that lock can always be resumed from `usn`.
struct Shared {
    idx: Index,
    jid: u64,
    usn: i64,
    dirty: bool, // changed since the last snapshot
}

/// Applies journal changes to the shared index. Returns only when the journal can no longer be followed.
fn tail(drive: char, sh: &Mutex<Shared>) {
    let h = match open_volume_with(drive, true) {
        Ok(h) => h,
        Err(e) => return eprintln!("{e}"),
    };
    let mask = USN_REASON_FILE_CREATE | USN_REASON_FILE_DELETE | USN_REASON_RENAME_NEW_NAME;
    let mut buf = vec![0u8; 1 << 16];
    let (jid, mut usn) = {
        let g = sh.lock().unwrap();
        (g.jid, g.usn)
    };
    let mut saved_usn = usn;
    loop {
        let rd = READ_USN_JOURNAL_DATA_V0 {
            StartUsn: usn,
            ReasonMask: mask,
            ReturnOnlyOnClose: 0,
            Timeout: 1,
            BytesToWaitFor: 1,
            UsnJournalID: jid,
        };
        let mut n = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                h,
                FSCTL_READ_USN_JOURNAL,
                &rd as *const _ as _,
                size_of::<READ_USN_JOURNAL_DATA_V0>() as u32,
                buf.as_mut_ptr() as _,
                buf.len() as u32,
                &mut n,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            eprintln!("journal read failed (error {}); rebuilding the index", unsafe { GetLastError() });
            unsafe { CloseHandle(h) };
            return;
        }
        let b = &buf[..n as usize];
        usn = i64::from_le_bytes(b[..8].try_into().unwrap());
        {
            let mut g = sh.lock().unwrap();
            if b.len() > 8 {
                records(b, |frn, parent, reason, name| {
                    if reason & USN_REASON_FILE_DELETE != 0 {
                        g.idx.remove(frn);
                    } else {
                        g.idx.insert(frn, parent, &name);
                    }
                });
                g.dirty = true;
            }
            g.usn = usn;
        }
        // Save once the journal advances 16 MB so restarts stay inside the 32 MB journal window.
        if usn.saturating_sub(saved_usn) >= SAVE_STEP {
            save(drive, sh);
            saved_usn = usn;
        }
    }
}

fn next_backoff(cur_secs: u64, ran: Duration) -> u64 {
    if ran >= Duration::from_secs(60) { 15 } else { (cur_secs * 2).min(120) }
}

/// Keeps the index current for as long as the process lives: follow the journal, and when that is no
/// longer possible (journal wrapped past us, recreated, volume remounted) index from scratch and go on.
fn maintain(drive: char, sh: Arc<Mutex<Shared>>) {
    let mut backoff = 15u64;
    loop {
        let t0 = Instant::now();
        tail(drive, &sh);
        backoff = next_backoff(backoff, t0.elapsed());
        thread::sleep(Duration::from_secs(backoff)); // never spin or hammer a resetting disk
        loop {
            match open_volume_with(drive, true).and_then(|h| {
                // cursor first, then scan: nothing is missed
                let r = journal(h).and_then(|j| scan(h).map(|idx| (idx, j)));
                unsafe { CloseHandle(h) };
                r
            }) {
                Ok((idx, j)) => {
                    *sh.lock().unwrap() = Shared { idx, jid: j.UsnJournalID, usn: j.NextUsn, dirty: true };
                    eprintln!("index rebuilt");
                    break;
                }
                Err(e) => {
                    backoff = (backoff * 2).min(120);
                    eprintln!("rebuild failed: {e}; retrying in {backoff}s");
                    thread::sleep(Duration::from_secs(backoff));
                }
            }
        }
    }
}

/// Per-drive snapshot path. Under the account's own LOCALAPPDATA: for the SYSTEM service that is its private
/// profile, so other users cannot read a listing of every file name on the disk.
fn index_path(drive: char) -> Option<PathBuf> {
    Some(PathBuf::from(env::var_os("LOCALAPPDATA")?).join("rs-search").join(format!("index-{drive}.bin")))
}

fn read_snapshot_sequential(path: &std::path::Path) -> io::Result<Vec<u8>> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut f = fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_SEQUENTIAL_SCAN).open(path)?;
    let mut bytes = Vec::with_capacity(f.metadata().map(|m| m.len() as usize).unwrap_or(0));
    f.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Whether a snapshot belongs to this volume. Even if the journal has run past `usn`, serve the saved names immediately
/// while `tail` returns and `maintain` rebuilds in the background instead of stalling startup for minutes.
/// Position 0 would go unnoticed because Windows resumes from the first remaining record.
fn good_to_start(jid: u64, usn: i64, j: &USN_JOURNAL_DATA_V0) -> bool {
    jid == j.UsnJournalID && usn <= j.NextUsn && (usn >= j.FirstUsn || usn > 0)
}

/// The saved index and the journal position to resume from.
fn load_saved(drive: char, j: &USN_JOURNAL_DATA_V0) -> Option<(Index, i64)> {
    let (idx, jid, usn) = Index::read_from(&read_snapshot_sequential(&index_path(drive)?).ok()?)?;
    good_to_start(jid, usn, j).then_some((idx, usn))
}

/// Writes the snapshot (temp file + rename, so a crash never leaves a torn file) if anything changed.
fn save(drive: char, sh: &Mutex<Shared>) {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    let Some(path) = index_path(drive) else { return };
    let mut g = sh.lock().unwrap();
    if !g.dirty {
        return;
    }
    let tmp = path.with_extension("tmp");
    let r = fs::create_dir_all(path.parent().unwrap()).and_then(|_| {
        let f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN)
            .open(&tmp)?;
        set_very_low_io_priority(f.as_raw_handle() as HANDLE);
        let mut w = BufWriter::new(f);
        g.idx.write_to(&mut w, g.jid, g.usn)?;
        w.flush()?;
        fs::rename(&tmp, &path)
    });
    match r {
        Ok(()) => g.dirty = false,
        Err(e) => eprintln!("cannot save index to {}: {e}", path.display()),
    }
}

const SAVE_EVERY: Duration = Duration::from_secs(600);
const SAVE_STEP: i64 = 16 << 20;

fn full_path(idx: &Index, drive: char, mut rec: u32) -> String {
    let mut parts = Vec::new();
    // depth cap guards against cycles in a corrupt index
    while let Some((parent, name)) = idx.get(rec) {
        parts.push(name);
        rec = parent;
        if parts.len() > 256 {
            break;
        }
    }
    parts.reverse();
    format!("{drive}:\\{}", parts.join("\\"))
}

/// Case-insensitive `name.contains(t)` for an already-lowercase `t`. Names are scanned millions of times
/// per query, so the ASCII case (nearly all names) must not allocate.
fn contains_ci(name: &str, t: &str) -> bool {
    if name.is_ascii() && t.is_ascii() {
        let (h, n) = (name.as_bytes(), t.as_bytes());
        if n.is_empty() {
            return true;
        }
        if n.len() > h.len() {
            return false;
        }
        // hand-rolled: the first-byte test rejects almost every position without a call
        'at: for i in 0..=h.len() - n.len() {
            if h[i].to_ascii_lowercase() != n[0] {
                continue;
            }
            for j in 1..n.len() {
                if h[i + j].to_ascii_lowercase() != n[j] {
                    continue 'at;
                }
            }
            return true;
        }
        false
    } else {
        name.to_lowercase().contains(t)
    }
}

/// Ranked paths (exact name, then name starts with first term, then the rest; shorter names first) and total hit count.
const TEXT_EXTS: &[&str] = &[
    "txt", "md", "rs", "toml", "json", "yaml", "yml", "csv", "xml", "html", "htm", "css", "js", "ts", "tsx", "jsx",
    "py", "c", "h", "cpp", "hpp", "cs", "java", "go", "sql", "ini", "cfg", "conf", "log", "ps1", "bat", "cmd", "sh",
    "rtf", "svg", "env",
];

fn is_text_candidate(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else { return false };
    TEXT_EXTS.iter().any(|e| ext.eq_ignore_ascii_case(e))
}

fn decode_text_bytes(bytes: &[u8], rtf: bool) -> Option<String> {
    let raw = if bytes.starts_with(&[0xFF, 0xFE]) {
        let u16s: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
        String::from_utf16_lossy(&u16s)
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|&c| u16::from_be_bytes(c)).collect();
        String::from_utf16_lossy(&u16s)
    } else {
        if bytes.iter().take(4096).any(|&b| b == 0) {
            return None; // binary file
        }
        String::from_utf8_lossy(bytes).into_owned()
    };
    if !rtf {
        return Some(raw);
    }
    // Strip simple RTF control words (\word123) and braces so `text:` matches human text inside .rtf (#4094).
    let mut out = String::with_capacity(raw.len());
    let mut it = raw.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '{' | '}' => {}
            '\\' => {
                if let Some(&n) = it.peek() {
                    if n.is_ascii_alphabetic() {
                        while it.peek().is_some_and(|ch| ch.is_ascii_alphabetic()) {
                            it.next();
                        }
                        if it.peek() == Some(&'-') {
                            it.next();
                        }
                        while it.peek().is_some_and(|ch| ch.is_ascii_digit()) {
                            it.next();
                        }
                        if it.peek() == Some(&' ') {
                            it.next();
                        }
                    } else {
                        it.next();
                    }
                }
            }
            _ => out.push(c),
        }
    }
    Some(out)
}

fn is_cloud_placeholder(path: &str) -> bool {
    const RECALL_ON_OPEN: u32 = 0x0004_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
    attrs == INVALID_FILE_ATTRIBUTES || (attrs & (FILE_ATTRIBUTE_OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS)) != 0
}

fn file_matches_text(path: &str, text_terms: &[String]) -> bool {
    const MAX_READ: u64 = 4 << 20;
    if is_cloud_placeholder(path) {
        return false;
    }
    let Ok(meta) = fs::metadata(path) else { return false };
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_READ {
        return false;
    }
    let Ok(bytes) = fs::read(path) else { return false };
    let rtf = path.rsplit_once('.').is_some_and(|(_, e)| e.eq_ignore_ascii_case("rtf")) && bytes.starts_with(b"{\\rtf");
    let Some(text) = decode_text_bytes(&bytes, rtf) else { return false };
    let low = text.to_lowercase();
    text_terms.iter().all(|t| low.contains(t.as_str()))
}

struct PipeImpersonation;
impl Drop for PipeImpersonation {
    fn drop(&mut self) {
        unsafe { RevertToSelf() };
    }
}

fn split_text_terms(terms: &[String]) -> (Vec<&String>, Vec<String>) {
    let mut name_terms: Vec<&String> = Vec::new();
    let mut text_terms: Vec<String> = Vec::new();
    for t in terms {
        if let Some(rest) = t.strip_prefix("text:") {
            if !rest.is_empty() {
                text_terms.push(rest.to_string());
            }
        } else {
            name_terms.push(t);
        }
    }
    (name_terms, text_terms)
}

/// Collects non-junk text-file path candidates under the index lock so file I/O runs unlocked.
fn collect_text_candidates(idx: &Index, drive: char, name_terms: &[&String]) -> Vec<String> {
    let mut cands: Vec<(usize, u32)> = idx.par_filter_map(|rec, n| {
        if !is_text_candidate(n) || !name_terms.iter().all(|t| contains_ci(n, t)) {
            return None;
        }
        Some((n.len(), rec))
    });
    const PRE_CAP: usize = 16_000;
    if cands.len() > PRE_CAP {
        cands.select_nth_unstable(PRE_CAP - 1);
        cands.truncate(PRE_CAP);
    }
    let mut paths: Vec<(usize, String)> = cands
        .into_iter()
        .filter_map(|(_, rec)| {
            let p = full_path(idx, drive, rec);
            (!winrust_common::search::is_junk(&p)).then_some((p.len(), p))
        })
        .collect();
    paths.sort_unstable();
    paths.truncate(600);
    paths.into_iter().map(|(_, p)| p).collect()
}

fn filter_text_candidates(paths: Vec<String>, text_terms: &[String], pipe: Option<HANDLE>) -> (Vec<String>, usize) {
    let _guard = if let Some(h) = pipe {
        // The service runs as LOCAL SYSTEM: impersonate the pipe client before touching file contents.
        if unsafe { ImpersonateNamedPipeClient(h) } == 0 {
            return (Vec::new(), 0);
        }
        Some(PipeImpersonation)
    } else {
        None
    };
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut out = Vec::new();
    for p in paths {
        if Instant::now() >= deadline || out.len() >= SHOW {
            break;
        }
        if file_matches_text(&p, text_terms) {
            out.push(p);
        }
    }
    let n = out.len();
    (out, n)
}

fn query(idx: &Index, drive: char, terms: &[String]) -> (Vec<String>, usize) {
    let (name_terms, text_terms) = split_text_terms(terms);
    if !text_terms.is_empty() {
        let cands = collect_text_candidates(idx, drive, &name_terms);
        return filter_text_candidates(cands, &text_terms, None);
    }
    // Shortcuts (.lnk) are candidates first: Start Menu entries are how apps get found, and a plain
    // name-length cut could drop "Google Chrome.lnk" behind hundreds of chrome_*.pak files.
    let mut hits: Vec<(u8, u8, usize, u32)> = idx.par_filter_map(|rec, n| {
        if !terms.iter().all(|t| contains_ci(n, t)) {
            return None;
        }
        let n = n.to_lowercase(); // only for the few hits
        let rank = if n == terms[0] {
            0
        } else if n.starts_with(&terms[0]) {
            1
        } else {
            2
        };
        Some((!(n.ends_with(".lnk") || n.ends_with(".exe")) as u8, rank, n.len(), rec))
    });
    let total = hits.len();
    // shortcut: ties beyond the best CAND candidates are cut in arbitrary order; raise CAND if that ever shows.
    const CAND: usize = 8000;
    if hits.len() > CAND {
        hits.select_nth_unstable(CAND - 1);
        hits.truncate(CAND);
    }
    // Order: what is worth showing before what `is_junk` names (the cards leave that out, so it must not use up the rows);
    // then Start Menu apps, other shortcuts (.lnk), .exe files, everything else; inside a tier by name match rank, then
    // shorter paths first.
    let mut paths: Vec<(u8, u8, u8, usize, String)> = hits
        .into_iter()
        .map(|(_, rank, _, f)| {
            let p = full_path(idx, drive, f);
            let l = p.to_lowercase();
            let tier = if l.ends_with(".lnk") {
                if l.contains(START_MENU) { 0 } else { 1 }
            } else if l.ends_with(".exe") {
                2
            } else {
                3
            };
            (winrust_common::search::is_junk(&p) as u8, tier, rank, p.len(), p)
        })
        .collect();
    paths.sort_unstable();
    (paths.into_iter().take(SHOW).map(|t| t.4).collect(), total)
}

const START_MENU: &str = "\\start menu\\programs\\";

fn format_hits(paths: Vec<String>, total: usize) -> String {
    let mut out = paths.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    if total > SHOW {
        out += &format!("... {} more\n", total - SHOW);
    }
    out
}

fn render(idx: &Index, drive: char, terms: &[String]) -> String {
    let (paths, total) = query(idx, drive, terms);
    format_hits(paths, total)
}

fn render_for_pipe(idx: &Mutex<Shared>, drive: char, terms: &[String], pipe: HANDLE) -> String {
    let (name_terms, text_terms) = split_text_terms(terms);
    if !text_terms.is_empty() {
        let cands = {
            let guard = idx.lock().unwrap();
            collect_text_candidates(&guard.idx, drive, &name_terms)
        };
        let (paths, total) = filter_text_candidates(cands, &text_terms, Some(pipe));
        return format_hits(paths, total);
    }
    let (paths, total) = {
        let guard = idx.lock().unwrap();
        query(&guard.idx, drive, terms)
    };
    format_hits(paths, total)
}

/// Pipe security: only SYSTEM, Administrators and `allow` (a user SID) get access. None = Windows' default for a pipe
/// (full control for SYSTEM, Administrators and the owner; others may read but cannot send a query).
fn pipe_security(allow: Option<&str>) -> Result<Option<SECURITY_ATTRIBUTES>, String> {
    let Some(sid) = allow else { return Ok(None) };
    let sddl: Vec<u16> = format!("O:BAD:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;{sid})").encode_utf16().chain([0]).collect();
    let mut sd = ptr::null_mut();
    let ok =
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut sd, ptr::null_mut()) };
    if ok == 0 {
        return Err(format!("bad --allow SID (error {})", unsafe { GetLastError() }));
    }
    // sd is intentionally never freed: it lives as long as the pipe, i.e. the process
    Ok(Some(SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    }))
}

fn serve(drive: char, allow: Option<String>) -> Result<(), String> {
    let sa = pipe_security(allow.as_deref())?;
    let h = open_volume(drive)?;
    let j = journal(h)?; // read the cursor BEFORE scanning so no change is missed
    let t = Instant::now();
    // A saved snapshot is only a head start: the journal replays everything that changed since it was written.
    let (idx, usn, how) = match load_saved(drive, &j) {
        Some((idx, usn)) => (idx, usn, "loaded"),
        None => (scan(h)?, j.NextUsn, "scanned"),
    };
    unsafe { CloseHandle(h) };
    eprintln!("{how} {} entries in {:?}, serving {}", idx.len(), t.elapsed(), pipe_name(drive));
    let idx = Arc::new(Mutex::new(Shared { idx, jid: j.UsnJournalID, usn, dirty: how == "scanned" }));

    let sh = idx.clone();
    thread::spawn(move || maintain(drive, sh));
    let sh = idx.clone();
    thread::spawn(move || {
        loop {
            save(drive, &sh);
            thread::sleep(SAVE_EVERY);
        }
    });

    let name: Vec<u16> = pipe_name(drive).encode_utf16().chain([0]).collect();
    // the index names every file on the drive, other users' too: it is answered on this PC only, never over the network
    let pipe = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            1 << 16,
            1 << 16,
            0,
            sa.as_ref().map_or(ptr::null(), |s| s as *const _),
        )
    };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(format!("cannot create pipe (error {}); is a server already running?", unsafe { GetLastError() }));
    }
    loop {
        let ok = unsafe { ConnectNamedPipe(pipe, ptr::null_mut()) };
        if ok != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED {
            // ManuallyDrop: the pipe handle is reused for the next client, so File must not close it
            let mut f = ManuallyDrop::new(unsafe { File::from_raw_handle(pipe as _) });
            let mut buf = [0u8; 4096];
            if let Ok(n) = f.read(&mut buf) {
                let terms = split_terms(&String::from_utf8_lossy(&buf[..n]));
                if !terms.is_empty() {
                    let out = render_for_pipe(&idx, drive, &terms, pipe);
                    let _ = f.write_all(out.as_bytes());
                    let _ = f.sync_all(); // FlushFileBuffers: wait until the client has read the reply
                }
            }
        }
        unsafe { DisconnectNamedPipe(pipe) };
    }
}

/// rs --bench <term>: scan once, then time the query 5 times (separates query cost from pipe/process overhead).
fn bench(drive: char, args: &[String]) -> Result<(), String> {
    let terms = split_terms(&args.join(" "));
    if terms.is_empty() {
        return Err("usage: rs --bench <term>".into());
    }
    let idx = scan(open_volume(drive)?)?;
    for _ in 0..5 {
        let t = Instant::now();
        let (_, total) = query(&idx, drive, &terms);
        println!("query {:?} -> {total} hits in {:?}", terms, t.elapsed());
    }
    Ok(())
}

const TASK: &str = "rs-search";

fn ps(script: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let o = std::process::Command::new("powershell")
        .creation_flags(0x0800_0000)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .map_err(|e| format!("cannot run powershell: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).into_owned())
    }
}

fn install_dir() -> std::path::PathBuf {
    std::path::Path::new(&env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".into())).join("rs-search")
}

/// The boot task of one drive, as Windows keeps it.
fn task_xml(drive: char, exe: &str, sid: &str) -> String {
    let exe = exe.replace('&', "&amp;").replace('<', "&lt;");
    format!(
        "<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\
         <Triggers><BootTrigger><Enabled>true</Enabled></BootTrigger></Triggers>\
         <Principals><Principal id=\"Author\"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal></Principals>\
         <Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\
         <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>4</Priority>\
         <RestartOnFailure><Interval>PT1M</Interval><Count>3</Count></RestartOnFailure></Settings>\
         <Actions Context=\"Author\"><Exec><Command>{exe}</Command><Arguments>-d {drive} --serve --allow {sid}</Arguments></Exec></Actions></Task>"
    )
}

/// Only SYSTEM and administrators may change a task that runs as SYSTEM; others may see it.
const TASK_SDDL: &str = "O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;AU)";

/// Registers the boot task of one drive. A task of that name made by somebody else is removed first: its maker could still
/// change what it runs. First by the scheduler's own interface, over an older task of the same
/// name; when that refuses, the older one is removed and it is tried by PowerShell's cmdlet, which one PC answered with "The parameter is incorrect" while
/// it worked on others. Both answers are reported. `flags`: 6 = create or update, 1 = only check the definition.
fn register_script(drive: char, exe: &str, sid: &str, flags: u32) -> String {
    let q = |s: &str| s.replace('\'', "''");
    let check = flags == 1;
    format!(
        "$ErrorActionPreference = 'Stop'; [Console]::OutputEncoding = [Text.Encoding]::UTF8; $n = '{TASK}-{drive}'; \
         try {{ \
           $svc = New-Object -ComObject Schedule.Service; $svc.Connect(); $f = $svc.GetFolder('\\'); \
           if (-not ${check}) {{ \
             $o = ''; try {{ $o = $f.GetTask($n).GetSecurityDescriptor(1) }} catch {{ }}; \
             if ($o -and $o -notmatch '^O:(SY|BA)') {{ $f.DeleteTask($n, 0) }} \
           }}; \
           [void]$f.RegisterTask($n, '{xml}', {flags}, $null, $null, 5, '{TASK_SDDL}') \
         }} catch {{ \
           $first = $_.Exception.Message; \
           if (${check}) {{ [Console]::Error.Write($first); exit 1 }}; \
           try {{ $f.DeleteTask($n, 0) }} catch {{ }}; \
           try {{ \
             $s = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -Priority 4 -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1); \
             $a = New-ScheduledTaskAction -Execute '{exe}' -Argument '-d {drive} --serve --allow {sid}'; \
             Register-ScheduledTask -TaskName $n -Action $a -Trigger (New-ScheduledTaskTrigger -AtStartup) -Settings $s -User SYSTEM -RunLevel Highest -Force | Out-Null \
           }} catch {{ [Console]::Error.Write(\"task ${{n}}: $first / $($_.Exception.Message)\"); exit 1 }} \
         }}",
        xml = q(&task_xml(drive, exe, sid)),
        exe = q(exe),
    )
}

/// Stops every boot task of the search, the one of older versions too, and with `remove` deletes those not for a drive in
/// `keep`. By the scheduler's own interface: one PC refuses PowerShell's cmdlets. Fails when one of them stays.
fn old_tasks(remove: bool, keep: &[char]) -> String {
    let keep: Vec<String> = keep.iter().map(|d| format!("'{TASK}-{d}'")).collect();
    format!(
        "$ErrorActionPreference = 'Stop'; [Console]::OutputEncoding = [Text.Encoding]::UTF8; \
         try {{ \
           $svc = New-Object -ComObject Schedule.Service; $svc.Connect(); $f = $svc.GetFolder('\\'); $keep = @({keep}); \
           $mine = {{ @($f.GetTasks(1) | Where-Object {{ $_.Name -match '^{TASK}(-[A-Z])?$' -and $keep -notcontains $_.Name }} | ForEach-Object {{ $_.Name }}) }}; \
           foreach ($n in (& $mine)) {{ \
             try {{ $f.GetTask($n).Stop(0) }} catch {{ }}; \
             if (${remove}) {{ try {{ $f.DeleteTask($n, 0) }} catch {{ }} }} \
           }}; \
           if (${remove}) {{ $left = @(& $mine); if ($left.Count) {{ throw ($left -join ', ') }} }} \
         }} catch {{ [Console]::Error.Write('older tasks: ' + $_.Exception.Message); exit 1 }}; exit 0",
        keep = keep.join(","),
    )
}

/// Ends every search server that runs from `dir`, also one whose file an update renamed to rs.exe.old. They run as SYSTEM,
/// which an administrator may only end with the debug privilege. A server left behind keeps its file and its pipe, and the
/// new one gives up. Returns what to tell when one stays.
fn end_servers(dir: &std::path::Path) -> String {
    use windows_sys::Win32::{
        Foundation::WAIT_OBJECT_0,
        System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, QueryFullProcessImageNameW,
            TerminateProcess, WaitForSingleObject,
        },
    };
    const SYNCHRONIZE: u32 = 0x0010_0000;
    winrust_common::mem::enable_privilege("SeDebugPrivilege");
    let dir = format!("{}\\", dir.to_string_lossy().to_lowercase());
    let in_dir = |path: &str| path.to_lowercase().starts_with(&dir);
    let mut left = String::new();
    for pid in winrust_common::proc::pids("rs.exe").into_iter().filter(|&p| p != std::process::id()) {
        unsafe {
            // one handle for the look and the end: the number may go to another process in between
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | SYNCHRONIZE, 0, pid);
            if h.is_null() {
                let e = GetLastError();
                if winrust_common::proc::exe_path(pid).is_some_and(|p| in_dir(&p)) {
                    left += &format!("; an older search (process {pid}) could not be ended (error {e})");
                }
                continue;
            }
            let (mut b, mut n) = ([0u16; 1024], 1024u32);
            if QueryFullProcessImageNameW(h, 0, b.as_mut_ptr(), &mut n) != 0
                && in_dir(&String::from_utf16_lossy(&b[..n as usize]))
            {
                TerminateProcess(h, 0); // refused when it is already ending: only the wait tells
                let e = GetLastError();
                if WaitForSingleObject(h, 5000) != WAIT_OBJECT_0 {
                    left += &format!("; an older search (process {pid}) did not end (error {e})");
                }
            }
            CloseHandle(h);
        }
    }
    left
}

/// Starts a task now, three ways: the scheduler's own interface, PowerShell's cmdlet, schtasks. One PC answered the cmdlet
/// with "The parameter is incorrect" for a task it had just accepted.
fn start_script(name: &str) -> String {
    format!(
        "$ErrorActionPreference = 'Stop'; [Console]::OutputEncoding = [Text.Encoding]::UTF8; $n = '{name}'; $why = @(); \
         function Why($w) {{ '{{0}} (0x{{1:X8}})' -f $w.Exception.Message.Trim(), $w.Exception.HResult }}; \
         try {{ $svc = New-Object -ComObject Schedule.Service; $svc.Connect(); [void]$svc.GetFolder('\\').GetTask($n).Run($null); exit 0 }} catch {{ $why += Why $_ }}; \
         try {{ Start-ScheduledTask -TaskName $n; exit 0 }} catch {{ $why += Why $_ }}; \
         $ErrorActionPreference = 'Continue'; $null = schtasks.exe /run /tn $n 2>$null; if ($LASTEXITCODE -eq 0) {{ exit 0 }}; $why += \"schtasks $LASTEXITCODE\"; \
         [Console]::Error.Write(\"task $n does not start: $($why -join ' / ')\"); exit 1"
    )
}

/// Starts a program that outlives this one. Our own output handles must not reach it: whoever reads them (the installer)
/// would wait for that program's end.
fn detached(exe: &std::path::Path, args: &[&str], envs: &[(&str, PathBuf)]) -> std::io::Result<std::process::Child> {
    use std::{os::windows::process::CommandExt, process::Stdio};
    use windows_sys::Win32::{
        Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation},
        System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
    };
    for h in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        unsafe { SetHandleInformation(GetStdHandle(h), HANDLE_FLAG_INHERIT, 0) };
    }
    std::process::Command::new(exe)
        .args(args)
        .envs(envs.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000) // no console window
        .spawn()
}

/// Where the SYSTEM service keeps its indexes (writable by administrators only).
fn system_local() -> PathBuf {
    PathBuf::from(env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()))
        .join(r"System32\config\systemprofile\AppData\Local")
}

/// Starts the search of one drive now and waits until it answers; a first look at a big slow disk may take longer than that
/// and goes on. When the scheduler refuses, the program runs until the next boot with the installer's administrator rights.
/// Returns a warning when it did not go as it should.
fn start(drive: char, exe: &std::path::Path, sid: &str) -> Result<Option<String>, String> {
    let wait = |child: &mut Option<std::process::Child>| {
        for _ in 0..100 {
            if serving(drive) {
                return Ok(true);
            }
            if let Some(Ok(Some(code))) = child.as_mut().map(|c| c.try_wait()) {
                return Err(code);
            }
            thread::sleep(Duration::from_millis(200));
        }
        Ok(false)
    };
    let last = || {
        // the server's last line says why it gave up
        let log = std::fs::read(install_dir().join(format!("serve-{drive}.log"))).unwrap_or_default();
        String::from_utf8_lossy(&log).lines().rfind(|l| !l.trim().is_empty()).unwrap_or("no log").to_string()
    };
    let Err(why) = ps(&start_script(&format!("{TASK}-{drive}"))) else {
        let up = wait(&mut None).unwrap_or(false);
        return Ok((!up).then(|| format!("{drive}: started but does not answer yet: {}", last())));
    };
    let args = ["-d", &drive.to_string(), "--serve", "--allow", sid];
    let child = detached(exe, &args, &[("LOCALAPPDATA", system_local())]).map_err(|e| format!("{why}; direct: {e}"))?;
    match wait(&mut Some(child)) {
        Err(code) => Err(format!("{why}; direct: {code}, {}", last())),
        Ok(_) => Ok(Some(why)),
    }
}

/// Runs `rs --serve` for every fixed NTFS drive at boot, as SYSTEM, from Program Files (admin-only writable:
/// a SYSTEM task must never run a binary from a user-writable folder). The installing user gets the pipes.
fn install() -> Result<(), String> {
    // the installer passes the signed-in user's SID when UAC was answered with another administrator
    let (sid, who) = match env::var(winrust_common::reg::SID_ENV).ok().filter(|s| winrust_common::reg::valid_sid(s)) {
        Some(sid) => (sid, String::new()),
        None => {
            let who = ps("whoami /user /fo csv /nh")?;
            (who.trim().rsplit('"').nth(1).unwrap_or("").to_string(), who) // "DOM\user","S-1-5-..."
        }
    };
    if !winrust_common::reg::valid_sid(&sid) {
        return Err(format!("cannot determine your SID from: {who}"));
    }
    let drives = fixed_ntfs_drives();
    if drives.is_empty() {
        return Err("no fixed NTFS drives found".into());
    }
    // the tasks themselves stay until the new ones are in: a failure on the way must not leave the PC without a search
    let mut notes = vec![];
    notes.extend(ps(&old_tasks(false, &[])).err());
    let left = end_servers(&install_dir());
    let dir = install_dir();
    let dst = dir.join("rs.exe");
    let me = env::current_exe().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e} (run as admin)", dir.display()))?;
    if me.canonicalize().ok() != dst.canonicalize().ok() {
        winrust_common::proc::copy_over(&me, &dst).map_err(|e| format!("copy to {}: {e}", dst.display()))?;
    }
    for d in &drives {
        ps(&register_script(*d, &dst.to_string_lossy(), &sid, 6))?;
    }
    notes.extend(ps(&old_tasks(true, &drives)).err());
    let mut failed = vec![];
    for d in &drives {
        match start(*d, &dst, &sid) {
            Ok(why) => notes.extend(why),
            Err(e) => failed.push(e),
        }
    }
    if failed.len() == drives.len() {
        return Err(format!("{}{left}", failed.join(" | ")));
    }
    // the installer puts these lines in its log
    notes.extend(failed);
    notes.extend((!left.is_empty()).then(|| left.trim_start_matches("; ").to_string()));
    for n in notes {
        println!("warning: {}", n.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    let names: Vec<String> = drives.iter().map(|d| format!("{d}:")).collect();
    println!(
        "installed to {} for {} and started; runs at every boot. Query with: rs <term>",
        dst.display(),
        names.join(" ")
    );
    Ok(())
}

fn uninstall() -> Result<(), String> {
    ps(&old_tasks(true, &[]))?;
    let left = end_servers(&install_dir());
    if !left.is_empty() {
        return Err(left.trim_start_matches("; ").to_string());
    }
    let _ = std::fs::remove_dir_all(install_dir());
    // the service's saved indexes live in SYSTEM's profile
    let _ = std::fs::remove_dir_all(system_local().join("rs-search"));
    println!("uninstalled");
    Ok(())
}

fn split_terms(s: &str) -> Vec<String> {
    s.split_whitespace().map(|t| t.to_lowercase()).collect()
}

/// The boot task has no console, so stderr would go nowhere: when run from Program Files, send it to serve-<drive>.log there
/// (admin-only writable, unlike ProgramData where a user could plant a link for SYSTEM to follow). Restarted at 1 MB.
fn serve_log(drive: char) {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};
    if !env::current_exe().is_ok_and(|e| e.starts_with(install_dir())) {
        return;
    }
    let p = install_dir().join(format!("serve-{drive}.log"));
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::remove_file(&p);
    }
    let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) else { return };
    unsafe { SetStdHandle(STD_ERROR_HANDLE, f.into_raw_handle() as _) };
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    eprintln!("[{t}] serve {drive}: start"); // unix seconds, like the launcher's install.log
}

fn main() {
    let mut args: Vec<String> = env::args().skip(1).collect();
    let (mut drive, mut explicit) = ('C', None);
    if args.first().map(|a| a == "-d").unwrap_or(false) && args.len() >= 2 {
        drive = args[1].chars().next().unwrap_or('C').to_ascii_uppercase();
        explicit = Some(drive);
        args.drain(..2);
    }
    let cmd = args.first().map(String::as_str);
    if cmd == Some("--serve") {
        serve_log(drive);
    }
    if matches!(cmd, Some("--serve" | "--install" | "--uninstall" | "--bench")) {
        let allow = args.iter().position(|a| a == "--allow").and_then(|i| args.get(i + 1)).cloned();
        let r = match cmd {
            Some("--serve") => serve(drive, allow),
            Some("--install") => install(),
            Some("--bench") => bench(drive, &args[1..]),
            _ => uninstall(),
        };
        if let Err(e) = r {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    let q = args.join(" ");
    let terms = split_terms(&q);
    if terms.is_empty() {
        eprintln!("usage: rs [-d X] <term>...   |   rs [-d X] --serve");
        std::process::exit(2);
    }

    // Ask every drive's service; a missing pipe only means that drive has none.
    let mut answered = false;
    for d in explicit.map_or_else(drive_letters, |d| vec![d]) {
        match ask(d, &q) {
            Some(Ok(out)) => {
                answered = true;
                print!("{out}");
            }
            Some(Err(e)) => {
                eprintln!("cannot reach the {d}: service: {e}");
                std::process::exit(1);
            }
            None => {}
        }
    }
    if answered {
        return;
    }
    // No service anywhere: scan the volume(s) ourselves (needs an admin shell).
    for d in explicit.map_or_else(fixed_ntfs_drives, |d| vec![d]) {
        let t = Instant::now();
        let idx = open_volume(d).and_then(scan).unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(1);
        });
        eprintln!("no server running; indexed {} entries on {d}: in {:?}", idx.len(), t.elapsed());
        print!("{}", render(&idx, d, &terms));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What reads our output must not wait for the program we leave running.
    #[test]
    #[allow(clippy::zombie_processes)] // left running on purpose
    fn a_detached_program_does_not_hold_our_output() {
        const CHILD: &str = "RS_TEST_DETACHED";
        if env::var_os(CHILD).is_some() {
            let ping = system_local().join(r"..\..\..\..\ping.exe");
            detached(&ping, &["-n", "8", "127.0.0.1"], &[]).unwrap();
            return;
        }
        let t = Instant::now();
        let o = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", "tests::a_detached_program_does_not_hold_our_output"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
        assert!(t.elapsed() < Duration::from_secs(5), "waited {:?}", t.elapsed());
    }

    /// An update renames the file of a server that still runs; that one must be found and ended too, and no other.
    #[test]
    fn ends_the_servers_of_one_folder_only() {
        let base = env::temp_dir().join(format!("rs-end-{}", std::process::id()));
        let run = |sub: &str| {
            let d = base.join(sub);
            std::fs::create_dir_all(&d).unwrap();
            let exe = d.join("rs.exe");
            std::fs::copy(system_local().join(r"..\..\..\..\ping.exe"), &exe).unwrap();
            (detached(&exe, &["-n", "30", "127.0.0.1"], &[]).unwrap(), exe)
        };
        let ((mut mine, exe), (mut other, _)) = (run("rs-search"), run("rs-search2"));
        std::fs::rename(&exe, exe.with_extension("exe.old1")).unwrap();
        let left = end_servers(&base.join("rs-search"));
        let (ended, alive) = (mine.try_wait().unwrap().is_some(), other.try_wait().unwrap().is_none());
        let _ = (mine.kill(), mine.wait(), other.kill(), other.wait());
        let _ = std::fs::remove_dir_all(&base);
        assert!(left.is_empty(), "{left}");
        assert!(ended && alive, "ended {ended}, other alive {alive}");
    }

    #[test]
    fn a_drive_without_a_server_does_not_answer() {
        assert!(!serving('?'));
    }

    #[test]
    fn a_task_that_does_not_start_says_why() {
        let e = ps(&start_script("winrust-no-such-task")).unwrap_err();
        assert!(e.contains("does not start") && e.contains("0x80070002") && e.contains("schtasks 1"), "{e}");
    }

    /// Windows reads the boot task's definition; nothing is registered (flag 1: only check).
    #[test]
    fn windows_accepts_the_boot_task() {
        let sid = "S-1-5-21-1111111111-2222222222-3333333333-1001";
        let r = ps(&register_script('C', r"C:\Program Files\rs-search\rs.exe", sid, 1));
        assert!(r.is_ok(), "{r:?}");
        let bad = ps(&register_script('C', r"C:\a.exe", sid, 1).replace("PT1M", "nonsense"));
        assert!(bad.is_err(), "the check lets anything through");
        // the whole script parses, the way around included
        let full = register_script('C', r"C:\O'Neil\rs.exe", sid, 6).replace('\'', "''");
        let r = ps(&format!(
            "$e = $null; [void][Management.Automation.Language.Parser]::ParseInput('{full}', [ref]$null, [ref]$e); if ($e.Count) {{ [Console]::Error.Write($e[0].Message); exit 1 }}"
        ));
        assert!(r.is_ok(), "{r:?}");
    }

    fn sample() -> Index {
        let mut idx = Index::new();
        idx.insert(5, 0, "Users"); // parent 0 is not in the index = volume root
        idx.insert(6, 5, "Docs");
        idx.insert(7, 6, "Report Final.TXT");
        idx.insert(8, 6, "report");
        idx.insert(10, 0, "WinSxS");
        idx.insert(11, 10, "hosts");
        idx.insert(12, 6, "hosts"); // longer path than the WinSxS one, but must still win
        idx
    }

    #[test]
    fn frn_sequence_bits_are_ignored_and_delete_rename_work() {
        let mut idx = sample();
        idx.insert((3 << 48) | 13, (9 << 48) | 6, "new.txt"); // real FRNs carry a sequence number up top
        assert_eq!(full_path(&idx, 'C', 13), "C:\\Users\\Docs\\new.txt");
        idx.insert(13, 6, "renamed.txt");
        idx.remove((3 << 48) | 7);
        assert_eq!(full_path(&idx, 'C', 13), "C:\\Users\\Docs\\renamed.txt");
        assert_eq!(query(&idx, 'C', &["report".into()]).1, 1); // "Report Final.TXT" is gone
        assert_eq!(idx.len(), 7);
    }

    fn snapshot(idx: &Index) -> Vec<u8> {
        let mut b = Vec::new();
        idx.write_to(&mut b, 42, 1000).unwrap();
        b
    }

    #[test]
    fn snapshot_roundtrips_including_garbage_and_deletes() {
        let mut idx = sample();
        idx.insert(13, 6, "old name");
        idx.insert(13, 6, "new name"); // leaves garbage in the arena
        idx.remove(7);
        let (back, jid, usn) = Index::read_from(&snapshot(&idx)).unwrap();
        assert_eq!((jid, usn, back.len(), back.garbage), (42, 1000, idx.len(), idx.garbage));
        assert_eq!(full_path(&back, 'C', 13), "C:\\Users\\Docs\\new name");
        assert_eq!(query(&back, 'C', &["report".into()]).1, 1); // record 7 stays deleted
    }

    #[test]
    fn corrupt_snapshots_are_rejected_not_trusted() {
        let good = snapshot(&sample());
        assert!(Index::read_from(&good).is_some());
        assert!(Index::read_from(&good[..good.len() - 1]).is_none(), "truncated");
        assert!(Index::read_from(&[good.clone(), vec![0]].concat()).is_none(), "trailing bytes");
        let mut bad_magic = good.clone();
        bad_magic[0] ^= 0xff;
        assert!(Index::read_from(&bad_magic).is_none(), "magic");
        let mut bad_utf8 = good.clone();
        *bad_utf8.last_mut().unwrap() = 0xff; // last byte of the arena: not valid UTF-8 (read back unchecked otherwise)
        assert!(Index::read_from(&bad_utf8).is_none(), "utf-8");
        let mut bad_count = good.clone();
        bad_count[8 + 4 * 8] ^= 1; // the `live` counter no longer matches the slots
        assert!(Index::read_from(&bad_count).is_none(), "live count");
        assert!(Index::read_from(&[]).is_none());
    }

    #[test]
    fn start_menu_shortcuts_come_first() {
        let mut idx = sample();
        idx.insert(30, 0, "ProgramData");
        idx.insert(31, 30, "Start Menu");
        idx.insert(32, 31, "Programs");
        idx.insert(33, 32, "My Editor.lnk");
        idx.insert(34, 6, "editor"); // exact name match, but not an app shortcut
        idx.insert(35, 6, "My Editor.lnk"); // .lnk outside the Start Menu (e.g. Recent): second tier, after the apps
        let (p, _) = query(&idx, 'C', &["editor".into()]);
        assert_eq!(p[0], "C:\\ProgramData\\Start Menu\\Programs\\My Editor.lnk");
        assert!(
            p[1].ends_with("My Editor.lnk") && !p[1].contains("Start Menu"),
            "other shortcuts come right after the apps"
        );
        assert_eq!(p[2], "C:\\Users\\Docs\\editor");
    }

    #[test]
    fn contains_ci_handles_ascii_and_unicode() {
        assert!(contains_ci("Report Final.TXT", "final"));
        assert!(!contains_ci("abc", "abcd"));
        assert!(contains_ci("ÄPFEL.txt", "äpfel")); // non-ASCII falls back to to_lowercase
        assert!(contains_ci("anything", ""));
    }

    // cargo test --release -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_query_over_1_5m_names() {
        let mut idx = Index::new();
        for i in 1..1_500_000u64 {
            idx.insert(i, 5, &format!("Some_File_Name_{i}.dat"));
        }
        let t = std::time::Instant::now();
        let (_, total) = query(&idx, 'C', &["name_77".into()]);
        eprintln!("query over {} names: {:?}, {total} hits", idx.len(), t.elapsed());
    }

    #[test]
    #[ignore]
    fn bench_snapshot_of_1_5m_names() {
        let mut idx = Index::new();
        for i in 1..1_500_000u64 {
            idx.insert(i, 5, &format!("Some_File_Name_{i}.dat"));
        }
        let (t, b) = (Instant::now(), snapshot(&idx));
        let w = t.elapsed();
        let t = Instant::now();
        assert!(Index::read_from(&b).is_some());
        eprintln!("snapshot {} MB: write {w:?}, load+validate {:?}", b.len() >> 20, t.elapsed());
    }

    #[test]
    fn compaction_keeps_live_names() {
        let mut idx = sample();
        let big = "x".repeat(1000);
        for _ in 0..9000 {
            idx.insert(20, 6, &big); // each rewrite orphans 1000 bytes -> triggers compact() past 8 MB
        }
        assert!(idx.arena.len() < 4 << 20, "arena was not compacted: {}", idx.arena.len());
        assert_eq!(idx.get(20).unwrap().1, big);
        assert_eq!(full_path(&idx, 'C', 12), "C:\\Users\\Docs\\hosts");
    }

    #[test]
    fn os_component_stores_rank_last_within_a_tie() {
        let (p, total) = query(&sample(), 'C', &["hosts".into()]);
        assert_eq!(total, 2);
        assert_eq!(p, vec!["C:\\Users\\Docs\\hosts", "C:\\WinSxS\\hosts"]);
    }

    #[test]
    fn exe_files_rank_first() {
        let mut idx = sample();
        idx.insert(20, 6, "tool.txt");
        idx.insert(21, 0, "tooling.exe"); // longer name and path than tool.txt, must still be first
        let (p, _) = query(&idx, 'C', &["tool".into()]);
        assert_eq!(p[0], "C:\\tooling.exe");
    }

    #[test]
    fn resolves_paths() {
        assert_eq!(full_path(&sample(), 'C', 7), "C:\\Users\\Docs\\Report Final.TXT");
    }

    #[test]
    fn ranks_exact_then_prefix_and_requires_all_terms() {
        let idx = sample();
        let (p, total) = query(&idx, 'C', &["report".into()]);
        assert_eq!(total, 2);
        assert_eq!(p[0], "C:\\Users\\Docs\\report");
        assert_eq!(p[1], "C:\\Users\\Docs\\Report Final.TXT");
        assert_eq!(query(&idx, 'C', &["report".into(), "txt".into()]).1, 1);
        assert_eq!(query(&idx, 'C', &["nope".into()]).1, 0);
    }

    #[test]
    fn rebuild_backoff_grows_and_resets_after_stable_run() {
        let b = next_backoff(15, Duration::from_secs(2));
        assert_eq!(b, 30);
        let b = next_backoff(b, Duration::from_secs(5));
        assert_eq!(b, 60);
        let b = next_backoff(b, Duration::from_secs(5));
        assert_eq!(b, 120);
        let b = next_backoff(b, Duration::from_secs(5));
        assert_eq!(b, 120);
        assert_eq!(next_backoff(b, Duration::from_secs(60)), 15);
    }

    #[test]
    fn a_snapshot_the_journal_has_run_past_answers_until_the_drive_is_scanned() {
        let j = USN_JOURNAL_DATA_V0 { UsnJournalID: 7, FirstUsn: 100, NextUsn: 900, ..unsafe { std::mem::zeroed() } };
        assert!([100, 500, 900].iter().all(|usn| good_to_start(7, *usn, &j)));
        assert!(good_to_start(7, 99, &j));
        assert!(!good_to_start(7, 0, &j));
        assert!(!good_to_start(7, 901, &j) && !good_to_start(8, 500, &j));
    }

    #[test]
    fn text_search_decodes_utf8_utf16_rtf_and_skips_binary() {
        assert_eq!(decode_text_bytes(b"Contrato Posse GO", false).as_deref(), Some("Contrato Posse GO"));
        let rtf = br"{\rtf1\ansi\b Posse\b0  Goias}";
        let decoded = decode_text_bytes(rtf, true).unwrap();
        assert!(decoded.contains("Posse") && decoded.contains("Goias"), "{decoded}");
        assert!(decode_text_bytes(&[0, 1, 2, 3, 0], false).is_none());
    }
}
