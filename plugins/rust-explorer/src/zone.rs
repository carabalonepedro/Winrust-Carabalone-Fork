//! Where a file came from, as Windows keeps it: a Zone.Identifier stream next to the data (the "mark of the web").
//! Unpacking an archive hands its mark to everything that was in it; without that a downloaded document loses its mark on
//! the way and is trusted like one written here.
use std::{
    fs, io,
    path::{Path, PathBuf},
};

fn stream(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(":Zone.Identifier");
    s.into()
}

/// The zone a mark names. None: it is there but says nothing readable.
fn parse(s: &str) -> Option<u32> {
    s.lines().find_map(|l| l.trim().strip_prefix("ZoneId=")).and_then(|z| z.trim().parse().ok())
}

/// No mark at all: no such stream, or a disk that has none (FAT, exFAT: "the name is not valid").
fn absent(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(123)
}

/// The file's own mark. An unreadable one counts as the internet's.
fn marked(p: &Path) -> Option<u32> {
    match fs::read(stream(p)) {
        Ok(b) => Some(parse(&String::from_utf8_lossy(&b)).unwrap_or(3)),
        Err(e) if absent(&e) => None,
        Err(_) => Some(3),
    }
}

/// Not to be handed to a program without being asked for: marked, or on a computer Windows does not count as its own
/// network. Worker threads only (COM).
pub fn untrusted(p: &Path) -> bool {
    if marked(p).is_some_and(|z| z >= 3) {
        return true;
    }
    if winrust_common::wsl::split(p).is_some() {
        return false;
    } // this PC's own Linux, whatever its address looks like
    use windows::{
        Win32::System::Com::{
            COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, Urlmon::CoInternetCreateSecurityManager,
        },
        core::PCWSTR,
    };
    let url = super::w(&p.to_string_lossy());
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let mut zone = 4;
        let mut m = None;
        let made = CoInternetCreateSecurityManager(None, &mut m, 0).is_ok();
        let ok = made && m.as_ref().is_some_and(|m| m.MapUrlToZone(PCWSTR(url.as_ptr()), &mut zone, 0).is_ok());
        drop(m);
        if com {
            CoUninitialize();
        }
        !ok || zone >= 3
    }
}

/// Gives the mark of `archive` to every file under `out`. Dates and the read-only attribute stay as they were unpacked.
pub fn carry(archive: &Path, out: &Path) -> Result<(), String> {
    let Some(zone) = marked(archive).filter(|z| *z >= 3) else { return Ok(()) };
    let text = format!("[ZoneTransfer]\r\nZoneId={zone}\r\n");
    give(out, &text).map_err(|e| format!("{}: {e}", out.display()))
}

#[allow(clippy::permissions_set_readonly_false)] // Windows only: the attribute is put back
fn give(p: &Path, text: &str) -> io::Result<()> {
    let m = fs::symlink_metadata(p)?;
    if m.is_symlink() {
        return Ok(());
    }
    if m.is_dir() {
        // one that cannot be marked must not leave the others without: the first error comes after all of them
        let mut done = Ok(());
        for e in fs::read_dir(p)? {
            done = done.and(e.and_then(|e| give(&e.path(), text)));
        }
        return done;
    }
    let (perm, locked) = (m.permissions(), m.permissions().readonly());
    if locked {
        let mut w = perm.clone();
        w.set_readonly(false);
        fs::set_permissions(p, w)?;
    }
    let done = match fs::write(stream(p), text) {
        Err(e) if absent(&e) => Ok(()), // the disk keeps no marks: Windows' own unpacker loses it there too
        r => r,
    };
    if let Ok(t) = m.modified() {
        let _ = fs::File::options().write(true).open(p).and_then(|f| f.set_modified(t));
    }
    if locked {
        fs::set_permissions(p, perm)?;
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_read_and_handed_on() {
        assert_eq!(parse("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=x"), Some(3));
        assert_eq!(parse("[ZoneTransfer]\r\nZoneId=1"), Some(1));
        assert_eq!(parse("junk"), None);
        let d = std::env::temp_dir().join(format!("rx-zone-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("out/sub")).unwrap();
        let (arc, f, ro) = (d.join("a.zip"), d.join("out/sub/x.txt"), d.join("out/ro.txt"));
        for p in [&arc, &f, &ro] {
            fs::write(p, "x").unwrap();
        }
        assert!(!untrusted(&f));
        carry(&arc, &d.join("out")).unwrap();
        assert!(!untrusted(&f)); // an archive made here marks nothing
        fs::write(stream(&arc), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        fs::File::options().write(true).open(&f).unwrap().set_modified(old).unwrap();
        let mut perm = fs::metadata(&ro).unwrap().permissions();
        perm.set_readonly(true);
        fs::set_permissions(&ro, perm.clone()).unwrap();
        carry(&arc, &d.join("out")).unwrap();
        assert!(untrusted(&f) && untrusted(&ro));
        assert_eq!(fs::metadata(&f).unwrap().modified().unwrap(), old);
        assert!(fs::metadata(&ro).unwrap().permissions().readonly());
        fs::write(stream(&f), "broken").unwrap();
        assert!(untrusted(&f)); // unreadable is not "no mark"
        assert!(untrusted(Path::new(r"\\files.example.com\share\x.pdf")));
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        fs::set_permissions(&ro, perm).unwrap();
        let _ = fs::remove_dir_all(d);
    }
}
