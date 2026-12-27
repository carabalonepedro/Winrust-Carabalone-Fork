//! Films stay on this disk for a few days, so that one can go back to them; then they make room by themselves.
//! `t/<hash>` holds the files of a torrent, `s/<hash>.*` what is known about it.
use crate::place::place;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const DAYS: u64 = 5;
/// All of them together.
pub const MOST: u64 = 40 << 30;
/// Films of other days do not fill the disk further than this, or a tenth of a small one like that of the TV box ...
const LEFT: u64 = 10 << 30;
/// ... and the one that is watched no further than this.
pub const LEAST: u64 = 1 << 30;

#[derive(Clone, Copy, Default, Debug, PartialEq, Serialize, Deserialize)]
struct Note {
    /// When it was last watched, in seconds.
    seen: u64,
    /// It was closed in order: the list of what is there can be trusted.
    whole: bool,
}

/// Only one program at a time has it.
pub struct Keep {
    dir: PathBuf,
    /// Those that are downloaded for good: they stay, whatever their age and size.
    pins: Mutex<Vec<String>>,
    _lock: File,
}

fn is_hash(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Hash, when it was seen, bytes on the disk.
type Held = (String, u64, u64);

/// Which have to go: those past their days, then the oldest until the rest is no more than `room`.
fn expired(mut all: Vec<Held>, now: u64, room: u64) -> Vec<String> {
    all.sort_by_key(|x| x.1);
    let mut sum: u64 = all.iter().map(|x| x.2).sum();
    all.retain(|&(_, seen, size)| {
        let old = now.saturating_sub(seen) > DAYS * 24 * 3600;
        let goes = old || sum > room;
        if goes {
            sum -= size;
        }
        goes
    });
    all.into_iter().map(|x| x.0).collect()
}

pub fn left(whole: u64) -> u64 {
    LEFT.min(whole / 10)
}

/// What is free on the disk, and how large that is.
#[cfg(windows)]
pub fn space(dir: &Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    let name: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let (mut n, mut all) = (0, 0);
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            name.as_ptr(),
            &mut n,
            &mut all,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some((n, all))
}
#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // these are as wide as the machine
pub fn space(dir: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(name.as_ptr(), &mut s) } == 0).then(|| {
        let of = |blocks| blocks as u64 * s.f_frsize as u64;
        (of(s.f_bavail), of(s.f_blocks))
    })
}

/// What a file really takes: those that are still coming have holes.
pub fn size(file: &Path) -> u64 {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let name: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
        let mut high = 0;
        let low = unsafe { windows_sys::Win32::Storage::FileSystem::GetCompressedFileSizeW(name.as_ptr(), &mut high) };
        if low != u32::MAX {
            return (high as u64) << 32 | low as u64;
        }
    }
    #[cfg(unix)]
    if let Ok(m) = file.metadata() {
        return std::os::unix::fs::MetadataExt::blocks(&m) * 512;
    }
    file.metadata().map_or(0, |m| m.len())
}

/// How much of a film from this torrent is on this disk, in percent. None: nothing of it.
pub fn held(home: &Path, w: &crate::torrent::Wish) -> Option<u64> {
    if !is_hash(&w.hash) {
        return None;
    }
    let dir = place(home).join("filmes/t").join(&w.hash);
    let mut all = within(&dir);
    all.retain(|f| f.file_name().is_some_and(|n| crate::torrent::is_video(&n.to_string_lossy())));
    let called = |f: &&PathBuf| f.file_name().is_some_and(|n| *n == *w.name);
    // of several only the one that is meant
    let f = all.iter().find(called).or(all.first().filter(|_| all.len() == 1))?;
    let len = f.metadata().ok().filter(|m| m.len() > 0)?.len();
    Some(size(f).min(len) * 100 / len)
}

/// Every file in a folder, however deep. Links are not followed.
pub fn within(dir: &Path) -> Vec<PathBuf> {
    let mut all = vec![];
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        match f.file_type() {
            Ok(t) if t.is_dir() => all.extend(within(&f.path())),
            Ok(t) if t.is_file() => all.push(f.path()),
            _ => {}
        }
    }
    all
}

/// Each torrent in the folder `dir`, and the bytes of it on the disk.
pub fn sizes(dir: &Path) -> Vec<(String, u64)> {
    let mut all = std::collections::BTreeSet::<String>::new();
    for f in ["t", "s"].iter().flat_map(|d| std::fs::read_dir(dir.join(d))).flatten().flatten() {
        all.insert(f.file_name().to_string_lossy().split('.').next().unwrap_or_default().into());
    }
    all.retain(|hash| is_hash(hash));
    // one that is kept as a download as well takes no room of its own
    let size = |f: &PathBuf| if crate::place::identity(f).is_some() { 0 } else { size(f) };
    let size = |hash: &str| within(&dir.join("t").join(hash)).iter().map(size).sum();
    all.into_iter().map(|hash| (size(&hash), hash)).map(|(n, hash)| (hash, n)).collect()
}

/// Nobody else has the films as long as this is held. It stays where it is, wherever they lie.
pub fn alone(home: &Path) -> Option<File> {
    std::fs::create_dir_all(home.join("filmes")).ok()?;
    let lock = File::create(home.join("filmes/lock")).ok()?;
    lock.try_lock().ok()?;
    Some(lock)
}

#[derive(Debug)]
pub struct Full;

impl std::fmt::Display for Full {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("não há espaço no disco para este filme")
    }
}

impl std::error::Error for Full {}

impl Keep {
    /// None while another program has it, or the disk is away.
    pub fn open(home: &Path) -> Option<Self> {
        Self::with(alone(home)?, home)
    }

    /// `lock`: from `alone`.
    pub fn with(lock: File, home: &Path) -> Option<Self> {
        // only once it is ours: until then the place may change
        crate::place::finish(home);
        let dir = place(home).join("filmes");
        std::fs::create_dir_all(dir.join("s")).ok()?;
        // the engine would open all of them again by this list; it is to know only the one that is watched
        let _ = std::fs::remove_file(dir.join("s/session.json"));
        // what the queue needs must not go, whoever opens this; not known, nothing is touched
        let pins = Mutex::new(crate::queue::pins(home).ok()?);
        Self::no_more(home);
        Some(Self { dir, pins, _lock: lock })
    }

    /// The same lock once more: nobody else gets the films between this one and the next.
    pub fn lock(&self) -> Option<File> {
        self._lock.try_clone().ok()
    }

    pub fn pin(&self, all: Vec<String>) {
        *self.pins.lock().unwrap() = all;
    }

    fn pinned(&self, hash: &str) -> bool {
        self.pins.lock().unwrap().iter().any(|h| h == hash)
    }

    /// Another program would like to have it: the one without a window lets go of it.
    pub fn ask_for(home: &Path) {
        let _ = std::fs::write(home.join("filmes/vez"), "");
    }

    /// It is not waited for any more.
    pub fn no_more(home: &Path) {
        let _ = std::fs::remove_file(home.join("filmes/vez"));
    }

    pub fn asked_for(home: &Path) -> bool {
        let at = home.join("filmes/vez").metadata().and_then(|m| m.modified());
        at.is_ok_and(|t| t.elapsed().is_ok_and(|d| d < Duration::from_secs(30)))
    }

    pub fn notes(&self) -> PathBuf {
        self.dir.join("s")
    }

    pub fn files(&self) -> PathBuf {
        self.dir.join("t")
    }

    fn of(&self, hash: &str, what: &str) -> PathBuf {
        self.dir.join("s").join(format!("{hash}.{what}"))
    }

    fn note(&self, hash: &str) -> Option<Note> {
        serde_json::from_slice(&std::fs::read(self.of(hash, "json")).ok()?).ok()
    }

    fn write(&self, hash: &str, n: Note) -> Result<()> {
        std::fs::write(self.of(hash, "json"), serde_json::to_vec(&n)?).context("o disco não aceitou o filme")
    }

    /// The torrent itself, if it was open before: nobody has to be asked for it again.
    pub fn torrent(&self, hash: &str) -> Option<Vec<u8>> {
        std::fs::read(self.of(hash, "torrent")).ok()
    }

    pub fn put_torrent(&self, hash: &str, b: &[u8]) {
        let _ = std::fs::write(self.of(hash, "torrent"), b);
    }

    /// Before it is watched. `anew`: the engine does not have it yet.
    pub fn begin(&self, hash: &str, anew: bool) -> Result<()> {
        let was = self.note(hash).unwrap_or_default();
        if anew && !was.whole {
            let _ = std::fs::remove_file(self.of(hash, "bitv")); // all of it is looked at once more
        }
        self.write(hash, Note { seen: now(), whole: false })
    }

    pub fn end(&self, hash: &str) {
        let _ = self.write(hash, Note { seen: now(), whole: true });
    }

    fn held(&self) -> Vec<Held> {
        let seen = |hash: &str| self.note(hash).unwrap_or_default().seen;
        sizes(&self.dir).into_iter().map(|(hash, size)| (seen(&hash), hash, size)).map(|(t, h, n)| (h, t, n)).collect()
    }

    /// What has to go because of its age or the space.
    pub fn old(&self) -> Vec<String> {
        self.room("", 0, &[]).0
    }

    /// All that only waits to be watched again. `open`: those in use.
    pub fn idle(&self, open: &[String]) -> Vec<String> {
        let all = sizes(&self.dir).into_iter().map(|x| x.0);
        all.filter(|h| !self.pinned(h) && !open.contains(h)).collect()
    }

    /// What has to go before `need` more bytes come to `stays`, which is not among it, and whether the other files of
    /// `stays` have to go as well. `open`: others that are in use.
    fn room(&self, stays: &str, need: u64, open: &[String]) -> (Vec<String>, bool) {
        let mut all = self.held();
        all.retain(|x| !self.pinned(&x.0));
        if self.pinned(stays) {
            // it does not count among those that make way for one another
            let held: u64 = all.iter().map(|x| x.2).sum();
            let room = space(&self.dir)
                .map_or(MOST, |(f, all)| (f + held).saturating_sub(left(all).saturating_add(need)))
                .min(MOST);
            all.retain(|x| !open.contains(&x.0));
            return (expired(all, now(), room), false);
        }
        let held: u64 = all.iter().map(|x| x.2).sum();
        let room = space(&self.dir).map_or(MOST, |(f, all)| (f + held).saturating_sub(left(all))).min(MOST);
        let mine = all.iter().find(|x| x.0 == stays).map_or(0, |x| x.2).saturating_add(need);
        all.retain(|x| x.0 != stays && !open.contains(&x.0));
        (expired(all, now(), room.saturating_sub(mine)), mine > room)
    }

    /// How much of a file that is to have `len` bytes is not on the disk yet, and what has to go for it: see `room`.
    pub fn plan(&self, hash: &str, file: &str, len: u64, open: &[String]) -> (u64, Vec<String>, bool) {
        let need = len.saturating_sub(size(&self.files().join(hash).join(file)));
        let (old, crowded) = self.room(hash, need, open);
        (need, old, crowded)
    }

    /// Of a torrent the engine does not have open only `file` remains; what is there is looked at once more.
    pub fn only(&self, hash: &str, file: &str) {
        let dir = self.files().join(hash);
        let stays = dir.join(file);
        for f in within(&dir) {
            if f != stays {
                let _ = std::fs::remove_file(f);
            }
        }
        let _ = std::fs::remove_file(self.of(hash, "bitv"));
    }

    /// `need` more bytes can come. What is downloaded for later leaves more of the disk alone.
    pub fn fits(&self, need: u64, later: bool) -> bool {
        need == 0
            || space(&self.dir)
                .is_none_or(|(f, all)| f >= need.saturating_add(if later { left(all) } else { LEAST.min(left(all)) }))
    }

    pub fn forget(&self, hash: &str) {
        let files = self.files().join(hash);
        // what cannot go now goes the next time
        if std::fs::remove_dir_all(&files).is_ok() || !files.exists() {
            for what in ["torrent", "bitv", "json"] {
                let _ = std::fs::remove_file(self.of(hash, what));
            }
        }
    }
}

/// Lets the engine write down what it has.
pub const SETTLE: Duration = Duration::from_millis(200);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_ones_go_first() {
        let day = 24 * 3600;
        let now = 100 * day;
        let n = |name: &str, days, done| (name.to_string(), now - days * day, done);
        let all = || vec![n("a", 1, 10), n("b", 6, 10), n("c", 3, 10), n("d", 0, 10)];
        assert_eq!(expired(all(), now, 100), ["b"]);
        assert_eq!(expired(all(), now, 20), ["b", "c"]);
        assert_eq!(expired(all(), now, 0).len(), 4);
        // a clock that was set back throws nothing away
        assert_eq!(expired(all(), 0, 100), [""; 0]);
    }

    #[test]
    fn a_small_disk_keeps_films_too() {
        assert_eq!((left(1 << 40), left(10 << 30)), (LEFT, 1 << 30));
    }

    #[test]
    fn what_was_watched_stays_and_strangers_go() {
        let home = std::env::temp_dir().join(format!("cine-keep-{}", crate::serve::token()));
        let k = Keep::open(&home).unwrap();
        assert!(Keep::open(&home).is_none(), "one at a time");
        let lock = k.lock().unwrap();
        drop(k);
        assert!(Keep::open(&home).is_none(), "the lock is still held");
        let k = Keep::with(lock, &home).unwrap();
        let (a, b, c) = ("a".repeat(40), "b".repeat(40), "c".repeat(40));
        for h in [&a, &b, &c] {
            std::fs::create_dir_all(k.files().join(h)).unwrap();
        }
        std::fs::create_dir_all(k.files().join("meu")).unwrap();
        k.begin(&a, true).unwrap();
        std::fs::write(k.of(&a, "bitv"), "x").unwrap();
        k.end(&a);
        k.begin(&a, true).unwrap();
        assert!(k.of(&a, "bitv").exists());
        k.begin(&a, false).unwrap();
        assert!(k.of(&a, "bitv").exists());
        k.begin(&a, true).unwrap(); // it was not closed in between
        assert!(!k.of(&a, "bitv").exists());
        // nothing is known of the other two
        assert_eq!(k.room(&c, 0, &[]).0.join(","), b);
        k.forget(&b);
        let there = |h: &str| k.files().join(h).exists();
        assert_eq!((there(&a), there(&b), there(&c), there("meu")), (true, false, true, true));
        assert!(k.fits(0, true) && !k.fits(u64::MAX, false));
        // the files themselves are counted, and only what lacks is asked for
        let dir = k.files().join(&a);
        std::fs::create_dir_all(dir.join("x")).unwrap();
        std::fs::write(dir.join("x/1.mkv"), vec![1; 100_000]).unwrap();
        std::fs::write(dir.join("x/2.mkv"), vec![1; 200_000]).unwrap();
        assert!(k.held().iter().any(|x| x.0 == a && x.2 >= 300_000));
        assert_eq!(k.plan(&a, "x/1.mkv", 100_000, &[]).0, 0);
        let wish =
            |h: &str, name: &str| crate::torrent::Wish { hash: h.into(), name: name.into(), ..Default::default() };
        assert_eq!(held(&home, &wish(&a, "1.mkv")), Some(100));
        assert_eq!((held(&home, &wish(&a, "")), held(&home, &wish(&c, ""))), (None, None), "which of the two?");
        assert_eq!(k.plan(&a, "x/3.mkv", 7, &[]).0, 7);
        let (old, crowded) = k.room(&c, u64::MAX, &[]);
        assert!(old.contains(&a) && crowded, "it makes room for a larger one");
        assert!(k.room(&c, u64::MAX, std::slice::from_ref(&a)).0.is_empty(), "it is in use");
        k.pin(vec![a.clone()]);
        assert!(k.room(&c, u64::MAX, &[]).0.is_empty() && !k.room(&a, u64::MAX, &[]).1, "it is to stay");
        k.pin(vec![]);
        k.only(&a, "x/1.mkv");
        assert_eq!(within(&dir), [dir.join("x/1.mkv")]);
        k.forget(&a);
        assert!(!there(&a) && k.note(&a).is_none());
        drop(k);
        std::fs::remove_dir_all(home).unwrap();
    }
}
