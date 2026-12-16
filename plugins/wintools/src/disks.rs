//! Disks, partitions and volumes; open, rename, re-letter, format, delete, resize and create (all but open need
//! administrator). Format is Windows' own dialog, the rest its Storage cmdlets, so their refusals apply too.
//! On top of that: only lettered volumes can be destroyed (never EFI, recovery or the like), never the system
//! drive or the one this program runs from, and only after the letter is typed.
use crate::{draw, gui::*, theme};
use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
    Graphics::Gdi::*,
    Storage::FileSystem::*,
    System::{IO::DeviceIoControl, Ioctl::*, LibraryLoader::GetModuleHandleW},
    UI::Shell::{SHFMT_ERROR, SHFMT_ID_DEFAULT, SHFMT_NOFORMAT, SHFormatDrive, ShellExecuteW},
};
use winrust_common::{style, t, tf};

#[derive(Clone, Default)]
struct Volume {
    guid: String,  // \\?\Volume{..}\
    mount: String, // "C:\" or empty
    label: String,
    fs: String,
    size: u64,
    free: u64,
    extents: Vec<(u32, i64, u64)>, // disk number, starting offset, length; several when it spans disks
}

/// A partition, or the room between them.
#[derive(Clone, Default)]
struct Part {
    number: u32, // 0 = free room
    offset: i64,
    size: u64,
    kind: &'static str, // what it is for, when Windows keeps it for itself
    dynamic: bool,      // on a dynamic disk: Windows' partition commands do not work there
    volume: Option<Volume>,
}

#[derive(Clone)]
struct Disk {
    n: Option<u32>, // None: volumes on no listed disk
    about: String,
    parts: Vec<Part>,
}

thread_local! {
    static DISKS: RefCell<Vec<Disk>> = const { RefCell::new(Vec::new()) };
    static SEL: Cell<Option<(usize, usize)>> = const { Cell::new(None) }; // disk, part in DISKS
    static MAP: Cell<isize> = const { Cell::new(0) };
    static SCROLL: Cell<i32> = const { Cell::new(0) };
}

fn map_h() -> HWND {
    MAP.get() as HWND
}

pub fn size_text(n: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < units.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        return format!("{n} B");
    }
    // no digit that says nothing: "930 GB", "1,2 TB"
    let s = if v >= 100.0 { format!("{v:.0}") } else { format!("{v:.1}") };
    let s = s.strip_suffix(".0").unwrap_or(&s).replace('.', t!(",", ".", pt: ","));
    format!("{s} {}", units[u])
}

/// Opened with no access rights: the queries below need none, so no administrator either.
fn device(path: &str) -> Option<HANDLE> {
    let h = unsafe {
        CreateFileW(w(path).as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut())
    };
    (h != INVALID_HANDLE_VALUE).then_some(h)
}

/// The result of an ioctl in a buffer aligned for its structures.
fn ioctl(h: HANDLE, code: u32, input: &[u8]) -> Option<Vec<u64>> {
    let mut out = vec![0u64; 4096];
    let mut n = 0;
    let ok = unsafe {
        DeviceIoControl(
            h,
            code,
            input.as_ptr().cast(),
            input.len() as u32,
            out.as_mut_ptr().cast(),
            (out.len() * 8) as u32,
            &mut n,
            null_mut(),
        )
    };
    (ok != 0).then_some(out)
}

fn volumes() -> Vec<Volume> {
    let mut all = vec![];
    let mut name = [0u16; 64];
    let find = unsafe { FindFirstVolumeW(name.as_mut_ptr(), 64) };
    if find == INVALID_HANDLE_VALUE {
        return all;
    }
    loop {
        let mut v = Volume { guid: from_w(&name), ..Default::default() };
        let mut paths = [0u16; 1024];
        let mut n = 0;
        if unsafe { GetVolumePathNamesForVolumeNameW(name.as_ptr(), paths.as_mut_ptr(), 1024, &mut n) } != 0 {
            v.mount = from_w(&paths);
        }
        let (mut label, mut fs) = ([0u16; 261], [0u16; 261]);
        if unsafe {
            GetVolumeInformationW(
                name.as_ptr(),
                label.as_mut_ptr(),
                261,
                null_mut(),
                null_mut(),
                null_mut(),
                fs.as_mut_ptr(),
                261,
            )
        } != 0
        {
            (v.label, v.fs) = (from_w(&label), from_w(&fs));
        }
        unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &mut v.free, &mut v.size, null_mut()) };
        if let Some(h) = device(v.guid.trim_end_matches('\\')) {
            if let Some(b) = ioctl(h, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[]) {
                let e = unsafe { &*(b.as_ptr() as *const VOLUME_DISK_EXTENTS) };
                let first = std::ptr::addr_of!(e.Extents) as *const DISK_EXTENT;
                for i in 0..(e.NumberOfDiskExtents as usize).min(64) {
                    let x = unsafe { &*first.add(i) };
                    v.extents.push((x.DiskNumber, x.StartingOffset, x.ExtentLength as u64));
                }
            }
            unsafe { CloseHandle(h) };
        }
        all.push(v);
        if unsafe { FindNextVolumeW(find, name.as_mut_ptr(), 64) } == 0 {
            break;
        }
    }
    unsafe { FindVolumeClose(find) };
    all
}

fn model(h: HANDLE) -> String {
    let mut q: STORAGE_PROPERTY_QUERY = unsafe { std::mem::zeroed() };
    q.PropertyId = StorageDeviceProperty;
    q.QueryType = PropertyStandardQuery;
    let q = unsafe { std::slice::from_raw_parts(&q as *const _ as *const u8, size_of::<STORAGE_PROPERTY_QUERY>()) };
    let Some(b) = ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, q) else { return String::new() };
    let off = unsafe { (*(b.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR)).ProductIdOffset } as usize;
    let bytes = unsafe { std::slice::from_raw_parts(b.as_ptr() as *const u8, b.len() * 8) };
    if off == 0 || off >= bytes.len() {
        return String::new();
    }
    String::from_utf8_lossy(bytes[off..].split(|&c| c == 0).next().unwrap_or(&[])).trim().to_string()
}

/// The first part of the GPT type; 0 on other disks.
fn gpt_type(p: &PARTITION_INFORMATION_EX) -> u32 {
    if p.PartitionStyle == PARTITION_STYLE_GPT { unsafe { p.Anonymous.Gpt.PartitionType }.data1 } else { 0 }
}

/// The one partition that holds all the volumes of a dynamic disk.
fn holds_dynamic(p: &PARTITION_INFORMATION_EX) -> bool {
    match p.PartitionStyle {
        PARTITION_STYLE_GPT => gpt_type(p) == 0xaf9b60a0,
        PARTITION_STYLE_MBR => (unsafe { p.Anonymous.Mbr.PartitionType }) == 0x42,
        _ => false,
    }
}

/// The volumes of a dynamic disk, as boxes of their own.
fn pieces(volumes: &[Volume], n: u32) -> Vec<Part> {
    let mut out = vec![];
    for v in volumes {
        for &(_, offset, size) in v.extents.iter().filter(|e| e.0 == n) {
            let volume = Some(v.clone());
            out.push(Part { number: 1, offset, size, kind: "", dynamic: true, volume });
        }
    }
    out
}

/// What the partition is for, from its type; "" for an ordinary one.
fn purpose(p: &PARTITION_INFORMATION_EX) -> &'static str {
    match gpt_type(p) {
        0xc12a7328 => "EFI",
        0xe3c9e316 | 0x5808c8aa => t!("Служебный", "Reserved", pt: "Reservada"),
        0xde94bba4 => t!("Восстановление", "Recovery", pt: "Recuperação"),
        _ => "",
    }
}

/// Puts the unused room between the partitions (in the order of the disk) where it is. Less than 16 MB is alignment.
fn with_gaps(mut parts: Vec<Part>, size: u64) -> Vec<Part> {
    parts.sort_by_key(|p| p.offset);
    let (mut out, mut at) = (vec![], 0i64);
    let gap = |from: i64, to: i64| {
        (to - from > 16 << 20).then(|| Part { offset: from, size: (to - from) as u64, ..Default::default() })
    };
    for p in parts {
        out.extend(gap(at, p.offset));
        at = at.max(p.offset + p.size as i64);
        out.push(p);
    }
    out.extend(gap(at, size as i64));
    out
}

/// Reads the disks anew. The selected part stays selected while it starts at the same place of the same disk.
fn load() {
    let was = SEL.get().and_then(|(d, p)| DISKS.with_borrow(|v| Some((v.get(d)?.n, v[d].parts.get(p)?.offset))));
    let mut volumes = volumes();
    let mut disks = vec![];
    for n in 0..64u32 {
        let Some(h) = device(&format!(r"\\.\PhysicalDrive{n}")) else { continue };
        let size = ioctl(h, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[])
            .map_or(0, |b| unsafe { (*(b.as_ptr() as *const DISK_GEOMETRY_EX)).DiskSize } as u64);
        let (mut parts, mut style, mut dynamic) = (vec![], "", false);
        if let Some(b) = ioctl(h, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, &[]) {
            let layout = b.as_ptr() as *const DRIVE_LAYOUT_INFORMATION_EX;
            style = match unsafe { (*layout).PartitionStyle } as i32 {
                PARTITION_STYLE_MBR => "MBR",
                PARTITION_STYLE_GPT => "GPT",
                _ => "",
            };
            let count = unsafe { (*layout).PartitionCount as usize }.min(128);
            let first = unsafe { std::ptr::addr_of!((*layout).PartitionEntry) as *const PARTITION_INFORMATION_EX };
            for i in 0..count {
                let p = unsafe { &*first.add(i) };
                if p.PartitionLength == 0 || p.PartitionNumber == 0 {
                    continue;
                }
                if holds_dynamic(p) {
                    parts.extend(pieces(&volumes, n));
                    dynamic = true;
                    continue;
                }
                let here = |v: &Volume| v.extents.first().is_some_and(|e| (e.0, e.1) == (n, p.StartingOffset));
                let v = volumes.iter().position(here).map(|i| volumes.remove(i));
                parts.push(Part {
                    number: p.PartitionNumber,
                    offset: p.StartingOffset,
                    size: p.PartitionLength as u64,
                    kind: purpose(p),
                    dynamic: false,
                    volume: v,
                });
            }
        }
        let about = [model(h), size_text(size), style.into()];
        unsafe { CloseHandle(h) };
        let about = about.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
        let mut parts = with_gaps(parts, size);
        parts.iter_mut().for_each(|p| p.dynamic |= dynamic);
        disks.push(Disk { n: Some(n), about, parts });
    }
    // those of the dynamic disks have been shown there
    volumes
        .retain(|v| !disks.iter().any(|d| d.parts.iter().any(|p| p.volume.as_ref().is_some_and(|x| x.guid == v.guid))));
    // optical drives, RAM disks: volumes on no listed disk
    if !volumes.is_empty() {
        let parts = volumes
            .into_iter()
            .enumerate()
            .map(|(i, v)| Part { number: 1, offset: i as i64, size: v.size, volume: Some(v), ..Default::default() })
            .collect();
        disks.push(Disk { n: None, about: String::new(), parts });
    }
    let at = |n, offset| {
        let d = disks.iter().position(|d| d.n == n)?;
        Some((d, disks[d].parts.iter().position(|p| p.offset == offset)?))
    };
    // at first the system's own volume, so the panel shows something
    let system = std::env::var("SystemDrive").unwrap_or_default() + "\\";
    let home = || {
        disks.iter().enumerate().find_map(|(d, disk)| {
            let on = |p: &Part| p.volume.as_ref().is_some_and(|v| v.mount.eq_ignore_ascii_case(&system));
            Some((d, disk.parts.iter().position(on)?))
        })
    };
    let sel = match was {
        Some((n, offset)) => at(n, offset),
        None => home(),
    };
    SEL.set(sel);
    DISKS.set(disks);
    picked();
}

fn part() -> Option<Part> {
    let (d, p) = SEL.get()?;
    DISKS.with_borrow(|v| v.get(d)?.parts.get(p).cloned())
}

fn current(h: HWND) -> Option<Volume> {
    let v = part().and_then(|p| p.volume);
    if v.is_none() {
        info(h, t!("Выберите том", "Select a volume", pt: "Escolha um volume"));
    }
    v
}

fn denied(h: HWND) {
    let e = std::io::Error::last_os_error();
    info(
        h,
        &format!(
            "{e}\n\n{}",
            t!("Нужны права администратора: меню «Действие».", "Administrator rights are needed: see the Action menu.", pt: "Precisa de administrador: veja o menu Ação.")
        ),
    );
}

fn rename(h: HWND) {
    let Some(v) = current(h) else { return };
    let Some(label) = prompt(h, t!("Новая метка тома", "New volume label", pt: "Novo nome do volume"), &v.label)
    else {
        return;
    };
    if unsafe { SetVolumeLabelW(w(&v.guid).as_ptr(), w(&label).as_ptr()) } == 0 {
        denied(h);
    }
    load();
}

/// "d", "D:" -> "D:\". A and B are left alone.
pub fn mount_point(s: &str) -> Option<String> {
    let s = s.trim().trim_end_matches(['\\', ':']);
    let c = s.chars().next()?.to_ascii_uppercase();
    (s.len() == 1 && ('C'..='Z').contains(&c)).then(|| format!("{c}:\\"))
}

fn letter(h: HWND) {
    let Some(v) = current(h) else { return };
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()) + "\\";
    if v.mount.eq_ignore_ascii_case(&system) {
        return info(
            h,
            t!("Букву системного диска менять нельзя", "The system drive keeps its letter", pt: "A letra do disco do sistema não muda"),
        );
    }
    if !v.mount.is_empty() && v.mount.len() != 3 {
        return info(
            h,
            t!(
                "Том подключён в папку, здесь его не переназначить",
                "The volume is mounted in a folder; it cannot be changed here", pt: "O volume está ligado a uma pasta; não dá para mudar aqui"),
        );
    }
    let Some(s) = prompt(
        h,
        t!("Новая буква (пусто — убрать)", "New letter (empty removes it)", pt: "Nova letra (vazio tira a letra)"),
        v.mount.get(..1).unwrap_or(""),
    ) else {
        return;
    };
    let new = if s.trim().is_empty() {
        None
    } else {
        match mount_point(&s) {
            Some(m) if unsafe { GetLogicalDrives() } & (1 << (m.as_bytes()[0] - b'A')) == 0 => Some(m),
            _ => {
                return info(
                    h,
                    t!("Эта буква занята или не подходит", "That letter is taken or not valid", pt: "Essa letra já está em uso ou não serve"),
                );
            }
        }
    };
    if !v.mount.is_empty()
        && !confirm(
            h,
            &tf!(
                "Программы, которые обращаются к {}, перестанут находить файлы. Продолжить?",
                "Programs that use {} will no longer find their files. Continue?", pt: "Programas que usam {} não vão mais achar os arquivos. Continuar?",
                v.mount
            ),
        )
    {
        return;
    }
    // a volume holds one letter here: free the old one first and give it back if the new one fails
    if !v.mount.is_empty() && unsafe { DeleteVolumeMountPointW(w(&v.mount).as_ptr()) } == 0 {
        return denied(h);
    }
    if let Some(m) = new
        && unsafe { SetVolumeMountPointW(w(&m).as_ptr(), w(&v.guid).as_ptr()) } == 0
    {
        denied(h);
        if !v.mount.is_empty() {
            unsafe { SetVolumeMountPointW(w(&v.mount).as_ptr(), w(&v.guid).as_ptr()) };
        }
    }
    load();
}

fn open(h: HWND) {
    let Some(v) = current(h) else { return };
    if !v.mount.is_empty() {
        unsafe { ShellExecuteW(h, w("open").as_ptr(), w(&v.mount).as_ptr(), null(), null(), SW_SHOW) };
    }
}

/// The letter of a volume that may be formatted, deleted or resized: "D:\\" that is neither the system drive
/// nor the one holding `exe`.
pub fn destructible(mount: &str, system: &str, exe: &str) -> Option<char> {
    let m = mount_point(mount).filter(|m| mount.len() == 3 && m.eq_ignore_ascii_case(mount))?;
    let on = |path: &str| path.get(..2).is_some_and(|p| p.eq_ignore_ascii_case(&m[..2]));
    (!on(system) && !on(exe)).then(|| m.as_bytes()[0] as char)
}

fn allowed(v: &Volume) -> Option<char> {
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    destructible(&v.mount, &system, &exe)
}

fn target(h: HWND) -> Option<(Volume, char)> {
    let v = current(h)?;
    match allowed(&v) {
        Some(c) => Some((v, c)),
        None => {
            info(
                h,
                t!(
                    "Здесь можно менять только тома с буквой, кроме системного",
                    "Only lettered volumes other than the system one can be changed here", pt: "Aqui só dá para mexer em volumes com letra, fora o do sistema"),
            );
            None
        }
    }
}

fn typed_letter(h: HWND, what: &str, letter: char) -> bool {
    let ask = tf!("{what} Введите {letter}, чтобы подтвердить", "{what} Type {letter} to confirm", pt: "{what} Digite {letter} para confirmar");
    prompt(h, &ask, "").is_some_and(|s| s.trim().eq_ignore_ascii_case(&letter.to_string()))
}

/// One Storage command; only numbers and a checked letter ever go into it.
fn storage(h: HWND, command: String) {
    use std::os::windows::process::CommandExt;
    let script = format!(
        "$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.Encoding]::UTF8; try {{ {command} | Out-Null }} catch {{ [Console]::Out.Write($_.Exception.Message); exit 1 }}"
    );
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    // shortcut: the window waits for the command; move to a thread if a resize takes too long to sit through
    let out = std::process::Command::new(format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(0x0800_0000)
        .output();
    match out {
        Ok(o) if o.status.success() => {}
        Ok(o) => info(
            h,
            &format!(
                "{}\n\n{}",
                String::from_utf8_lossy(&o.stdout).trim(),
                t!(
                    "Возможно, нужны права администратора: меню «Действие».",
                    "Administrator rights may be needed: see the Action menu.", pt: "Talvez precise de administrador: veja o menu Ação.")
            ),
        ),
        Err(e) => info(h, &e.to_string()),
    }
    load();
}

fn format_volume(h: HWND) {
    let Some((_, c)) = target(h) else { return };
    // Windows' own dialog: it shows what will be lost and asks again
    let code = unsafe { SHFormatDrive(h, (c as u8 - b'A') as u32, SHFMT_ID_DEFAULT, 0) };
    if code == SHFMT_ERROR || code == SHFMT_NOFORMAT {
        info(
            h,
            t!(
                "Форматирование не выполнено (нужны права администратора?)",
                "Not formatted (administrator rights needed?)", pt: "Não foi formatado (falta permissão de administrador?)"),
        );
    }
    load();
}

/// Storage commands refuse dynamic disks with an unclear message; say it first.
fn basic(h: HWND) -> bool {
    let dynamic = part().is_some_and(|p| p.dynamic);
    if dynamic {
        info(
            h,
            t!(
                "Это динамический диск: такие разделы здесь не меняются",
                "This is a dynamic disk: its partitions cannot be changed here",
                pt: "Este é um disco dinâmico: aqui não dá para mudar as partições dele"
            ),
        );
    }
    !dynamic
}

fn delete(h: HWND) {
    if !basic(h) {
        return;
    }
    let Some((v, c)) = target(h) else { return };
    let what = tf!(
        "Удалить раздел {c}: «{}» и все файлы на нём? Это не отменить.",
        "Delete partition {c}: '{}' and every file on it? This cannot be undone.", pt: "Excluir a partição {c}: “{}” e todos os arquivos dela? Isso não tem volta.",
        v.label
    );
    if confirm(h, &what) && typed_letter(h, &what, c) {
        storage(h, format!("Remove-Partition -DriveLetter {c} -Confirm:$false"));
    }
}

/// "12,5" GB -> bytes.
pub fn gigabytes(s: &str) -> Option<u64> {
    let v: f64 = s.trim().replace(',', ".").parse().ok()?;
    (0.01..1e7).contains(&v).then_some((v * (1u64 << 30) as f64) as u64)
}

fn resize(h: HWND) {
    if !basic(h) {
        return;
    }
    let Some((_, c)) = target(h) else { return };
    let Some(s) = prompt(
        h,
        &tf!("Новый размер {c}: в гигабайтах", "New size of {c}: in gigabytes", pt: "Novo tamanho de {c}: em gigabytes"),
        "",
    ) else {
        return;
    };
    let Some(bytes) = gigabytes(&s) else {
        return info(h, t!("Это не размер", "That is not a size", pt: "Isso não é um tamanho"));
    };
    let what =
        tf!("Изменить размер {c}: на {s} ГБ?", "Resize {c}: to {s} GB?", pt: "Mudar o tamanho de {c}: para {s} GB?");
    if confirm(h, &what) && typed_letter(h, &what, c) {
        storage(h, format!("Resize-Partition -DriveLetter {c} -Size {bytes}"));
    }
}

/// Where a partition goes in a stretch of free room: whole megabytes, as Windows places them.
fn free_room(offset: i64, size: u64) -> Option<(u64, u64)> {
    const MB: u64 = 1 << 20;
    let start = offset.max(0) as u64;
    let (at, end) = (start.next_multiple_of(MB).max(MB), ((start + size) / MB * MB).saturating_sub(MB)); // the end may hold the disk's own table
    (end > at + MB).then(|| (at, end - at))
}

/// A new NTFS volume in the free space of the selected disk; nothing existing is touched.
fn create(h: HWND) {
    if !basic(h) {
        return;
    }
    let Some((n, room)) = SEL.get().and_then(|s| {
        DISKS.with_borrow(|v| {
            let d = v.get(s.0)?;
            let room = d.parts.get(s.1).filter(|p| p.number == 0).and_then(|p| free_room(p.offset, p.size));
            Some((d.n?, room))
        })
    }) else {
        return info(h, t!("Выберите диск", "Select a disk", pt: "Escolha um disco"));
    };
    let Some(s) = prompt(
        h,
        t!("Размер в гигабайтах (пусто — всё свободное)", "Size in gigabytes (empty = all free space)", pt: "Tamanho em gigabytes (vazio = todo o espaço livre)"),
        "",
    ) else {
        return;
    };
    // the free room that was picked; without one, Windows picks the place
    let size = if s.trim().is_empty() {
        room.map_or("-UseMaximumSize".to_string(), |(at, most)| format!("-Offset {at} -Size {most}"))
    } else {
        match gigabytes(&s) {
            Some(b) => match room {
                Some((_, most)) if b > most => {
                    return info(
                        h,
                        t!("В этом свободном месте столько нет", "There is not that much room there", pt: "Não há tanto espaço nesse trecho livre"),
                    );
                }
                Some((at, _)) => format!("-Offset {at} -Size {b}"),
                None => format!("-Size {b}"),
            },
            None => return info(h, t!("Это не размер", "That is not a size", pt: "Isso não é um tamanho")),
        }
    };
    if confirm(
        h,
        &tf!("Создать новый том NTFS на диске {n}?", "Create a new NTFS volume on disk {n}?", pt: "Criar uma partição NTFS no disco {n}?"),
    ) {
        // only the partition made here is formatted
        storage(
            h,
            format!(
                "New-Partition -DiskNumber {n} {size} -AssignDriveLetter | Format-Volume -FileSystem NTFS -Confirm:$false"
            ),
        );
    }
}

// ---------------------------------------------------------------- the picture of the disks

const SIDE: i32 = 250;
const BOX: i32 = 92;
const BLOCK: i32 = 152; // a disk with its name and the space around it
const ACTIONS: [usize; 7] = [8, 7, 3, 2, 6, 9, 1]; // the commands behind the buttons of the panel, top to bottom
const BUTTON0: usize = 100; // + the command

/// How wide each box is: its share of `total`, but never under `least` while there is room for that.
fn widths(sizes: &[u64], total: i32, least: i32) -> Vec<i32> {
    let n = sizes.len().max(1) as i32;
    let least = least.min(total / n);
    let sum = sizes.iter().map(|&s| s as f64).sum::<f64>().max(1.0);
    let spare = (total - n * least) as f64;
    let mut out: Vec<i32> = sizes.iter().map(|&s| least + (spare * s as f64 / sum) as i32).collect();
    // the rounding goes to the largest
    let rest = total - out.iter().sum::<i32>();
    if let Some(w) = out.iter_mut().max() {
        *w += rest;
    }
    out
}

/// Where every box of disk `i` is, in the map.
fn boxes(i: usize, disk: &Disk, width: i32) -> Vec<RECT> {
    let (pad, gap) = (px(20), px(6));
    let n = disk.parts.len() as i32;
    let sizes: Vec<u64> = disk.parts.iter().map(|p| p.size).collect();
    let top = i as i32 * px(BLOCK) + px(44) - SCROLL.get();
    let mut x = pad;
    widths(&sizes, width - 2 * pad - gap * (n - 1).max(0), px(92))
        .into_iter()
        .map(|w| {
            let r = RECT { left: x, top, right: x + w, bottom: top + px(BOX) };
            x += w + gap;
            r
        })
        .collect()
}

/// "Dev (D:)", "EFI", "Free".
fn part_name(p: &Part) -> String {
    let letter = p.volume.as_ref().map_or("", |v| v.mount.trim_end_matches('\\'));
    let label = p.volume.as_ref().map_or("", |v| v.label.as_str());
    match (label, letter) {
        _ if p.number == 0 => t!("Свободно", "Free", pt: "Livre").into(),
        ("", "") if !p.kind.is_empty() => p.kind.into(),
        ("", "") => tf!("Раздел {}", "Partition {}", pt: "Partição {}", p.number),
        ("", l) => l.into(),
        (n, "") => n.into(),
        (n, l) => format!("{n} ({l})"),
    }
}

fn used(p: &Part) -> Option<f32> {
    let v = p.volume.as_ref().filter(|v| v.size > 0)?;
    Some(1.0 - v.free as f32 / v.size as f32)
}

fn free_text(n: u64) -> String {
    let n = size_text(n);
    tf!("свободно {n}", "{n} free", pt: "{n} livres")
}

fn paint_map(dc: HDC, r: RECT) {
    let p = style::pal();
    draw::fill(dc, &r, p.bg);
    let left = DT_LEFT | draw::ONE | DT_END_ELLIPSIS;
    for (i, d) in DISKS.with_borrow(Clone::clone).iter().enumerate() {
        let top = i as i32 * px(BLOCK) - SCROLL.get();
        if top > r.bottom || top + px(BLOCK) < 0 {
            continue;
        }
        let line = RECT { left: px(50), top: top + px(10), right: r.right - px(20), bottom: top + px(40) };
        draw::glyph(dc, "\u{EDA2}", RECT { left: px(20), right: px(40), ..line }, p.dim, 18);
        let name = match d.n {
            Some(n) => tf!("Диск {n}", "Disk {n}", pt: "Disco {n}"),
            None => t!("Другие тома", "Other volumes", pt: "Outros volumes").into(),
        };
        let bold = draw::ui(14, 600);
        draw::text(dc, &name, line, p.text, &bold, left);
        let x = line.left + draw::width(dc, &name, &bold) + px(10);
        draw::text(dc, &d.about, RECT { left: x, ..line }, p.dim, &draw::ui(14, 400), left);
        for (j, (b, part)) in boxes(i, d, r.right).into_iter().zip(&d.parts).enumerate() {
            let on = SEL.get() == Some((i, j));
            let round = draw::corner(8);
            if part.number == 0 && !on {
                unsafe {
                    let pen = CreatePen(PS_DOT, 1, p.dim);
                    let (old, brush) = (SelectObject(dc, pen), SelectObject(dc, GetStockObject(NULL_BRUSH)));
                    SetBkMode(dc, TRANSPARENT as i32);
                    RoundRect(dc, b.left, b.top, b.right, b.bottom, round, round);
                    SelectObject(dc, old);
                    SelectObject(dc, brush);
                    DeleteObject(pen);
                }
            } else {
                let back = if part.number == 0 { p.bg } else { p.hover };
                if on {
                    draw::round(dc, &b, round, p.accent, None);
                    let e = px(2);
                    let inner = RECT { left: b.left + e, top: b.top + e, right: b.right - e, bottom: b.bottom - e };
                    draw::round(dc, &inner, (round - 2 * e).max(0), back, None);
                } else {
                    draw::round(dc, &b, round, back, Some(p.line));
                }
            }
            let at = RECT { left: b.left + px(12), top: b.top + px(9), right: b.right - px(8), bottom: b.top + px(29) };
            draw::text(dc, &part_name(part), at, p.text, &bold, left);
            let mut about = size_text(part.size);
            if let Some(v) = part.volume.as_ref().filter(|v| v.extents.len() > 1) {
                let all = size_text(v.size);
                about = tf!("{about} из {all}", "{about} of {all}", pt: "{about} de {all}");
            }
            if let Some(v) = part.volume.as_ref().filter(|v| v.size > 0 && !v.mount.is_empty()) {
                about = format!("{about}, {}", free_text(v.free));
            }
            let at = RECT { top: at.bottom, bottom: at.bottom + px(20), ..at };
            draw::text(dc, &about, at, p.dim, &draw::ui(14, 400), left);
            if let Some(u) = used(part).filter(|_| part.volume.as_ref().is_some_and(|v| !v.mount.is_empty())) {
                let bar = RECT { right: b.right - px(12), top: b.bottom - px(17), bottom: b.bottom - px(11), ..at };
                draw::gauge(dc, bar, u);
            }
        }
        draw::line(dc, px(20), r.right - px(20), top + px(BLOCK) - 1);
    }
}

fn set_scroll(h: HWND, to: i32) {
    let total = DISKS.with_borrow(Vec::len) as i32 * px(BLOCK);
    let page = client(h).1;
    SCROLL.set(to.clamp(0, (total - page).max(0)));
    let mut s: SCROLLINFO = unsafe { std::mem::zeroed() };
    s.cbSize = size_of::<SCROLLINFO>() as u32;
    s.fMask = SIF_RANGE | SIF_PAGE | SIF_POS;
    (s.nMax, s.nPage, s.nPos) = (total - 1, page as u32, SCROLL.get());
    unsafe { SetScrollInfo(h, SB_VERT, &s, 1) };
    redraw(h);
}

fn select(h: HWND, to: (usize, usize)) {
    SEL.set(Some(to));
    let (top, page) = (to.0 as i32 * px(BLOCK), client(h).1);
    let s = SCROLL.get();
    set_scroll(h, if top < s { top } else { s.max(top + px(BLOCK) - page) });
    picked();
}

unsafe extern "system" fn map_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => draw::paint(h, paint_map),
        WM_ERASEBKGND => return 1,
        WM_SIZE => set_scroll(h, SCROLL.get()),
        WM_MOUSEWHEEL => set_scroll(h, SCROLL.get() - (wp >> 16) as i16 as i32 * px(60) / 120),
        WM_VSCROLL => {
            let mut s: SCROLLINFO = unsafe { std::mem::zeroed() };
            (s.cbSize, s.fMask) = (size_of::<SCROLLINFO>() as u32, SIF_TRACKPOS);
            unsafe { GetScrollInfo(h, SB_VERT, &mut s) };
            let (at, page) = (SCROLL.get(), client(h).1);
            let to = match (wp & 0xffff) as i32 {
                SB_LINEUP => at - px(40),
                SB_LINEDOWN => at + px(40),
                SB_PAGEUP => at - page,
                SB_PAGEDOWN => at + page,
                SB_THUMBTRACK => s.nTrackPos,
                _ => at,
            };
            set_scroll(h, to);
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            unsafe { SetFocus(h) };
            let wide = client(h).0;
            let disks = DISKS.with_borrow(Clone::clone);
            let hit = disks
                .iter()
                .enumerate()
                .find_map(|(i, d)| Some((i, boxes(i, d, wide).iter().position(|r| draw::inside(r, draw::point(lp)))?)));
            if let Some(s) = hit {
                select(h, s);
                if msg == WM_LBUTTONDBLCLK && part().is_some_and(|p| p.volume.is_some()) {
                    open(unsafe { GetParent(h) });
                }
            }
        }
        WM_GETDLGCODE => return DLGC_WANTARROWS as LRESULT,
        WM_KEYDOWN => {
            let all: Vec<(usize, usize)> = DISKS.with_borrow(|v| {
                v.iter().enumerate().flat_map(|(i, d)| (0..d.parts.len()).map(move |j| (i, j))).collect()
            });
            let at = SEL.get().and_then(|s| all.iter().position(|a| *a == s));
            let step = match wp as u16 {
                VK_LEFT | VK_UP => -1,
                VK_RIGHT | VK_DOWN => 1,
                _ => return 0,
            };
            let to = at.map_or(0, |i| (i as i32 + step).clamp(0, all.len() as i32 - 1) as usize);
            if let Some(&s) = all.get(to) {
                select(h, s);
            }
        }
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

/// After the selection changed: the buttons that apply to it.
fn picked() {
    let main = unsafe { GetParent(map_h()) };
    if main.is_null() {
        return;
    }
    let p = part();
    let dynamic = p.as_ref().is_some_and(|p| p.dynamic);
    let room = p.as_ref().is_some_and(|p| p.number == 0);
    let v = p.and_then(|p| p.volume);
    let mounted = v.as_ref().is_some_and(|v| !v.mount.is_empty());
    let may = v.as_ref().is_some_and(|v| allowed(v).is_some());
    let mut y = theme::head(main) + px(MENU_ROW + 190);
    for id in ACTIONS {
        let on = match id {
            8 => room && !dynamic,
            7 | 9 => may && !dynamic,
            6 => may,
            1 => mounted,
            _ => v.is_some(),
        };
        let b = unsafe { GetDlgItem(main, (BUTTON0 + id) as i32) };
        show_if(b, on);
        if on {
            place(b, client(main).0 - px(SIDE - 20), y, px(SIDE - 40), px(34));
            y += px(42);
        }
    }
    set_scroll(map_h(), SCROLL.get());
    redraw(main);
}

fn paint(h: HWND, dc: HDC, r: RECT) {
    let p = style::pal();
    let top = theme::head(h) + px(MENU_ROW);
    draw::line(dc, r.left, r.right, top - 1);
    let edge = r.right - px(SIDE);
    draw::fill(dc, &RECT { left: edge, right: edge + 1, top, bottom: r.bottom - px(theme::STATUS) }, p.line);
    let n = DISKS.with_borrow(|v| v.iter().filter(|d| d.n.is_some()).count());
    let note = t!("Ничего не меняется без подтверждения.", "Nothing changes without confirmation.", pt: "Nada é alterado sem confirmação.");
    theme::status(dc, r, note, &[&tf!("Дисков: {n}", "{n} disks", pt: "{n} discos")]);
    let Some(part) = part() else { return };
    let left = DT_LEFT | draw::ONE | DT_END_ELLIPSIS;
    let at = RECT { left: edge + px(20), top: top + px(18), right: r.right - px(16), bottom: top + px(48) };
    draw::text(dc, &part_name(&part), at, p.text, &draw::ui(20, 600), left);
    let fs = part.volume.as_ref().map_or("", |v| v.fs.as_str());
    let about = if part.number == 0 {
        t!("Не размечено", "Not in use", pt: "Sem uso")
    } else if fs.is_empty() {
        t!("Без файловой системы", "No readable files", pt: "Sem arquivos para ler")
    } else {
        fs
    };
    let at = RECT { top: at.bottom, bottom: at.bottom + px(20), ..at };
    draw::text(dc, about, at, p.dim, &draw::ui(14, 400), left);
    let size = part.volume.as_ref().filter(|v| v.extents.len() > 1).map_or(part.size, |v| v.size);
    let mut facts = vec![(t!("Размер", "Size", pt: "Tamanho"), size_text(size))];
    if let Some(v) = part.volume.filter(|v| v.size > 0) {
        facts.push((t!("Занято", "Used", pt: "Usado"), size_text(v.size.saturating_sub(v.free))));
        facts.push((t!("Свободно", "Free", pt: "Livre"), size_text(v.free)));
    }
    let mut y = at.bottom + px(14);
    for (name, value) in facts {
        let line = RECT { top: y, right: r.right - px(20), bottom: y + px(30), ..at };
        draw::text(dc, name, line, p.dim, &draw::ui(14, 400), left);
        draw::text(dc, &value, line, p.text, &draw::ui(14, 400), DT_RIGHT | draw::ONE);
        y += px(30);
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            theme::own_paint(h, paint);
            unsafe {
                let class = w("wr-map");
                let wc = WNDCLASSW {
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(map_proc),
                    hInstance: GetModuleHandleW(null()),
                    lpszClassName: class.as_ptr(),
                    hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                    ..std::mem::zeroed()
                };
                RegisterClassW(&wc);
            }
            let labels = [
                t!("Создать раздел", "Create partition", pt: "Criar partição"),
                t!("Изменить размер", "Resize", pt: "Redimensionar"),
                t!("Изменить букву", "Change letter", pt: "Mudar letra"),
                t!("Изменить имя", "Change name", pt: "Mudar nome"),
                t!("Форматировать", "Format", pt: "Formatar"),
                t!("Удалить раздел", "Delete partition", pt: "Excluir partição"),
                t!("Открыть", "Open", pt: "Abrir"),
            ];
            for (id, label) in ACTIONS.into_iter().zip(labels) {
                let kind = match id {
                    7 | 8 => KIND_ACCENT,
                    6 | 9 => KIND_BAD,
                    _ => 0,
                };
                button(h, BUTTON0 + id, label, kind);
            }
            button(h, BUTTON0 + 4, t!("\u{E72C}Обновить", "\u{E72C}Refresh", pt: "\u{E72C}Atualizar"), KIND_FLAT);
            menu(
                h,
                &[(
                    t!("Действие", "Action", pt: "Ação"),
                    &[
                        (1, t!("Открыть", "Open", pt: "Abrir")),
                        (2, t!("Изменить имя…", "Change name…", pt: "Mudar nome…")),
                        (3, t!("Изменить букву…", "Change letter…", pt: "Mudar letra…")),
                        (0, ""),
                        (6, t!("Форматировать…", "Format…", pt: "Formatar…")),
                        (7, t!("Изменить размер…", "Resize…", pt: "Redimensionar…")),
                        (8, t!("Создать том на диске…", "New volume on disk…", pt: "Criar partição no disco…")),
                        (9, t!("Удалить раздел…", "Delete partition…", pt: "Excluir partição…")),
                        (0, ""),
                        (4, t!("Обновить\tF5", "Refresh\tF5", pt: "Atualizar\tF5")),
                        (
                            5,
                            t!("Перезапустить от администратора", "Restart as administrator", pt: "Reabrir como administrador"),
                        ),
                    ],
                )],
            );
            MAP.set(ctl(h, "wr-map", "", WS_TABSTOP | WS_VSCROLL, 0, 50) as isize);
            load();
        }
        WM_SIZE => {
            let (cx, cy) = client(h);
            let top = place_menu(h);
            let b = unsafe { GetDlgItem(h, (BUTTON0 + 4) as i32) };
            let n = button_width(b);
            place(b, cx - n - px(8), theme::head(h) + px(4), n, px(32));
            place(map_h(), 0, top, cx - px(SIDE), cy - top - px(theme::STATUS));
            picked();
        }
        WM_SETFOCUS => {
            unsafe { SetFocus(map_h()) };
        }
        WM_COMMAND if lp != 0 => {
            let (id, code) = (wp & 0xffff, (wp >> 16) as u32);
            if code == BN_CLICKED && id >= BUTTON0 {
                command(h, id - BUTTON0);
            }
        }
        WM_COMMAND => command(h, wp & 0xffff),
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

fn command(h: HWND, id: usize) {
    match id {
        1 => open(h),
        2 => rename(h),
        3 => letter(h),
        4 => load(),
        5 => elevate(h, "disks"),
        6 => format_volume(h),
        7 => resize(h),
        8 => create(h),
        9 => delete(h),
        _ => {}
    }
}

pub fn run() {
    let h = window(
        "wintools-disks",
        t!("Управление дисками", "Disk Management", pt: "Gerenciamento de Disco"),
        1000,
        620,
        proc,
        MAIN,
        0,
    );
    crate::gui::run(h, &[(false, VK_F5, 4)]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_partition_stays_in_the_room_that_was_picked() {
        const MB: u64 = 1 << 20;
        assert_eq!(free_room(MB as i64 + 5, 10 * MB), Some((2 * MB, 8 * MB)));
        let (at, size) = free_room(100 * MB as i64, 50 * MB).unwrap();
        assert!(at >= 100 * MB && at + size <= 150 * MB);
        assert_eq!(free_room(0, MB), None);
        assert_eq!(free_room(0, 100 * MB), Some((MB, 98 * MB))); // the first megabyte is the disk's own
    }

    #[test]
    fn boxes_fill_the_row() {
        for sizes in [&[100u64, 930_000, 750][..], &[1], &[5, 5], &[0, 0, 0]] {
            let w = widths(sizes, 700, 92);
            assert_eq!(w.iter().sum::<i32>(), 700, "{sizes:?}");
            assert!(w.iter().all(|&x| x >= 92));
        }
        assert!(widths(&[1; 20], 700, 92).iter().all(|&x| x >= 35)); // no room for the least
    }

    #[test]
    fn free_room_is_found() {
        let mb = |n: i64| n << 20;
        let p = |at, size: i64| Part { number: 1, offset: mb(at), size: mb(size) as u64, ..Default::default() };
        let all = with_gaps(vec![p(500, 300), p(1, 100)], mb(1000) as u64);
        let seen: Vec<_> = all.iter().map(|p| (p.number, p.offset >> 20, p.size >> 20)).collect();
        assert_eq!(seen, [(1, 1, 100), (0, 101, 399), (1, 500, 300), (0, 800, 200)]);
    }

    #[test]
    fn sizes_and_letters() {
        assert_eq!(destructible("D:\\", "C:", r"C:\a\w.exe"), Some('D'));
        for (mount, exe) in
            [("C:\\", r"C:\w.exe"), ("c:\\", "x"), ("E:\\", r"e:\w.exe"), ("", "x"), ("D:\\mnt\\", "x"), ("A:\\", "x")]
        {
            assert_eq!(destructible(mount, "C:", exe), None, "{mount}");
        }
        assert_eq!(gigabytes("1,5"), Some(3 << 29));
        for bad in ["", "-1", "0", "1; format c:", "inf", "nan"] {
            assert_eq!(gigabytes(bad), None, "{bad}");
        }
        assert_eq!(size_text(512), "512 B");
        assert_eq!(size_text(1536), "1,5 KB"); // tests run in Russian
        assert_eq!(size_text(2 << 40), "2 TB");
        assert_eq!(size_text(930 << 30), "930 GB");
        assert_eq!(mount_point(" d: ").as_deref(), Some("D:\\"));
        for bad in ["", "a", "dd", "1", "ё"] {
            assert_eq!(mount_point(bad), None);
        }
    }
}
