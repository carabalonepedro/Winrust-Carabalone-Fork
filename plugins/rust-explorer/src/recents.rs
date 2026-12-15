//! The folders opened last, for the side pane. Kept by this program in %APPDATA%\rust-explorer\recent-folders.txt, only
//! while Windows may keep recent items at all ("Show recently opened items" in Settings).
use std::{
    cell::RefCell,
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const KEPT: usize = 30;
const STAY: Duration = Duration::from_secs(3); // folders only passed through on the way are not remembered

fn file() -> PathBuf {
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join(r"rust-explorer\recent-folders.txt")
}
pub fn allowed() -> bool {
    winrust_common::reg::get_dword(
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced",
        "Start_TrackDocs",
    )
    .unwrap_or(1)
        != 0
}

thread_local! { static HERE: RefCell<Option<(PathBuf, Option<Instant>)>> = const { RefCell::new(None) }; } // None inside: already noted

fn read(f: &Path) -> Vec<PathBuf> {
    fs::read_to_string(f).unwrap_or_default().lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect()
}

fn write(f: &Path, v: &[PathBuf]) {
    if let Some(d) = f.parent() {
        let _ = fs::create_dir_all(d);
    }
    let _ = fs::write(f, v.iter().map(|p| format!("{}\n", p.display())).collect::<String>());
}

fn put_first(v: &mut Vec<PathBuf>, dir: &Path) {
    v.retain(|p| !super::pins::same_path(p, dir));
    v.insert(0, dir.to_path_buf());
    v.truncate(KEPT);
}

/// A network folder, also as a drive letter: not looked for, as a computer that is off would hold up the window, and a
/// Linux one would be started.
pub fn far(p: &Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let s = p.to_string_lossy();
    s.starts_with(r"\\")
        || s.get(..2).is_some_and(|d| unsafe { GetDriveTypeW(super::w(&format!("{d}\\")).as_ptr()) } == 4) // DRIVE_REMOTE
}

/// At most `n` folders, the newest first, without those `skip` says are shown already.
pub fn list(n: usize, skip: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    if !allowed() {
        return vec![];
    }
    read(&file()).into_iter().filter(|p| !skip(p) && (far(p) || p.is_dir())).take(n).collect()
}

/// Called every second or so with the folder shown; true: the list changed.
pub fn tick(dir: &Path) -> bool {
    let stayed = HERE.with_borrow_mut(|h| match h {
        Some((d, since)) if d == dir => {
            since.is_some_and(|t| t.elapsed() >= STAY) && {
                *since = None;
                true
            }
        }
        _ => {
            *h = Some((dir.to_path_buf(), Some(Instant::now())));
            false
        }
    });
    // a drive itself is in the pane anyway
    if !stayed || dir.parent().is_none() || !super::console_dir(dir) || !allowed() {
        return false;
    }
    let mut v = read(&file());
    if v.first().is_some_and(|p| super::pins::same_path(p, dir)) {
        return false;
    }
    put_first(&mut v, dir);
    write(&file(), &v);
    true
}

/// Forgets one folder, or all of them.
pub fn forget(dir: Option<&Path>) {
    let mut v = read(&file());
    v.retain(|p| dir.is_some_and(|d| !super::pins::same_path(p, d)));
    write(&file(), &v);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_and_once() {
        let mut v = vec![];
        for p in [r"C:\a", r"C:\b", r"c:\A"] {
            put_first(&mut v, Path::new(p));
        }
        assert_eq!(v, [PathBuf::from(r"c:\A"), PathBuf::from(r"C:\b")]);
        for i in 0..50 {
            put_first(&mut v, Path::new(&format!(r"C:\{i}")));
        }
        assert_eq!(v.len(), KEPT);
        let f = env::temp_dir().join(format!("rx-recent-{}.txt", std::process::id()));
        write(&f, &v);
        assert_eq!(read(&f), v);
        let _ = fs::remove_file(f);
    }
}
