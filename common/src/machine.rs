//! What elevated programs keep for the whole PC, where only administrators may write: `KEY` in the registry and
//! `%ProgramFiles%\winrust-data`. Not %ProgramData%: any user may create files in a folder there, so somebody could plant a
//! link for an elevated program to write through, or a list of "old values" for it to put back.
use crate::reg;
use std::{
    fs::{File, OpenOptions},
    io::{ErrorKind, Read},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        IsWellKnownSid, OWNER_SECURITY_INFORMATION, WinBuiltinAdministratorsSid, WinLocalSystemSid,
    },
    Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, FileDispositionInfo, READ_CONTROL,
        SetFileInformationByHandle,
    },
};

const KEY: &str = r"HKLM\SOFTWARE\WinRust\rtaskmgr";
/// Switches of the task manager's Speed page, read by the bar.
pub const AUTO_PURGE: &str = "AutoPurge";
pub const DAILY: &str = "DailyEfficiency";
const PROFILE: &str = "Profile";
const OLD_PURGE: &str = r"WinRust\autopurge.txt";

pub fn is_on(switch: &str) -> bool {
    reg::get_dword(KEY, switch) == Some(1)
}

pub fn set(switch: &str, on: bool) -> Result<(), String> {
    done(if on { reg::set_dword(KEY, switch, 1) } else { reg::delete_value(KEY, switch) })
}

/// The Game / Work profile that is on, and what it stopped (`parse_profile` in rtaskmgr); None: no profile.
pub fn profile() -> Option<String> {
    reg::get_text(KEY, PROFILE)
}

pub fn set_profile(text: Option<&str>) -> Result<(), String> {
    done(match text {
        Some(t) => reg::set_text(KEY, PROFILE, t),
        None => reg::delete_value(KEY, PROFILE),
    })
}

fn done(ok: bool) -> Result<(), String> {
    if ok { Ok(()) } else { Err(KEY.into()) }
}

fn data() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into())).join("winrust-data")
}

pub fn install_log() -> PathBuf {
    data().join("install.log")
}

pub fn undo_file(name: &str) -> PathBuf {
    data().join("undo").join(name)
}

/// The auto purge is on. The task manager moves an older version's switch file (`take_auto_purge`); until then it counts too.
pub fn auto_purge_on() -> bool {
    is_on(AUTO_PURGE) || old_is_admins(OLD_PURGE)
}

pub fn take_auto_purge() -> Result<(), String> {
    take(OLD_PURGE, |_| set(AUTO_PURGE, true))
}

/// Where older versions kept `name`.
pub fn old_file(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into())).join(name)
}

/// An older version left `name`, and an administrator made it.
pub fn old_is_admins(name: &str) -> bool {
    file_of_admins(&old_file(name))
}

/// Hands over what an older version left in %ProgramData% (`old_file`), once: when `keep` has stored it, the file goes.
/// A file or folder that no administrator made is passed over. That alone proves little (a file may be an administrator's and
/// still be open to everybody), so `keep` must take only what an older version could have written there.
/// Err: an administrator's file is there and could not be moved.
pub fn take(name: &str, keep: impl FnOnce(&str) -> Result<(), String>) -> Result<(), String> {
    take_file(&old_file(name), keep)
}

fn take_file(f: &Path, keep: impl FnOnce(&str) -> Result<(), String>) -> Result<(), String> {
    if !file_of_admins(f) {
        return Ok(());
    }
    // to itself: two programs that start together must not both take it
    let mut file = match OpenOptions::new()
        .access_mode(FILE_GENERIC_READ | DELETE)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(f)
    {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", f.display())),
    };
    if is_link(&file) || !of_admins(&file) {
        return Ok(()); // swapped since the look above
    }
    let mut text = String::new();
    file.read_to_string(&mut text).map_err(|e| format!("{}: {e}", f.display()))?;
    keep(&text)?;
    let gone = FILE_DISPOSITION_INFO { DeleteFile: true };
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&gone as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok != 0 { Ok(()) } else { Err(format!("{}: {}", f.display(), std::io::Error::last_os_error())) }
}

/// The text of a file that an administrator made in a folder that an administrator made; None also for links.
pub fn read_admins(f: &Path) -> Option<String> {
    if !file_of_admins(f) {
        return None;
    }
    let mut file = OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(f).ok()?;
    if is_link(&file) || !of_admins(&file) {
        return None; // swapped since the look above
    }
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    Some(text)
}

fn file_of_admins(f: &Path) -> bool {
    f.parent().is_some_and(admins_own)
        && open(f).is_some_and(|f| of_admins(&f) && f.metadata().is_ok_and(|m| m.is_file()))
}

/// Made by an administrator or Windows, and no link.
pub fn admins_own(p: &Path) -> bool {
    open(p).is_some_and(|f| of_admins(&f))
}

fn is_link(f: &File) -> bool {
    f.metadata().map_or(true, |m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

/// Itself, not what it links to; None for a link. Only to look at who made it: such an open does not wait for whoever has the
/// file open, so nobody can hold up an elevated program with a file of their own.
fn open(p: &Path) -> Option<File> {
    let flags = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;
    let f = OpenOptions::new().access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES).custom_flags(flags).open(p).ok()?;
    (!is_link(&f)).then_some(f)
}

fn of_admins(f: &File) -> bool {
    use std::ptr::null_mut;
    let (mut owner, mut sd) = (null_mut(), null_mut());
    unsafe {
        let rc = GetSecurityInfo(
            f.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd,
        );
        let ok = rc == 0
            && !owner.is_null()
            && [WinBuiltinAdministratorsSid, WinLocalSystemSid].iter().any(|s| IsWellKnownSid(owner, *s) != 0);
        LocalFree(sd);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("winrust-machine-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn only_what_an_administrator_made_is_read() {
        let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        assert!(of_admins(&open(&windows.join(r"System32\drivers\etc\hosts")).unwrap()));
        let d = temp("owner");
        let f = d.join("undo.txt");
        fs::write(&f, "svc|x|auto\n").unwrap();
        let mine = open(&f).unwrap();
        // an elevated run makes files of the Administrators
        assert_eq!(read_admins(&f).is_some(), of_admins(&mine) && of_admins(&open(&d).unwrap()));
        assert_eq!(read_admins(&d.join("missing.txt")), None);
        assert_eq!(read_admins(&d), None, "a folder");
        assert_eq!(take_file(&d, |_| panic!("a folder")), Ok(()));
        // somebody who keeps the file to himself does not stop the look at it
        drop(mine);
        let kept = OpenOptions::new().read(true).share_mode(0).open(&f).unwrap();
        let mine = open(&f).unwrap();
        drop(kept);
        drop(mine);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn links_are_not_followed() {
        use std::os::windows::process::CommandExt;
        let d = temp("link");
        let (real, link) = (d.join("real"), d.join("link"));
        fs::create_dir(&real).unwrap();
        fs::write(real.join("undo.txt"), "x\n").unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, &real])
            .creation_flags(0x0800_0000)
            .output()
            .unwrap();
        assert!(made.status.success());
        assert!(link.join("undo.txt").is_file());
        assert!(open(&real).is_some() && open(&link).is_none());
        assert_eq!(read_admins(&link.join("undo.txt")), None);
        fs::remove_dir(&link).unwrap();
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn what_was_not_kept_stays_and_goes_only_once() {
        let d = temp("take");
        let f = d.join("undo.txt");
        assert_eq!(take_file(&f, |_| panic!("nothing there")), Ok(()));
        fs::write(&f, "x\n").unwrap();
        if !admins_own(&d) {
            // not elevated: it is an ordinary user's
            assert_eq!(take_file(&f, |_| panic!("not trusted")), Ok(()));
            assert!(f.exists());
        } else {
            assert!(take_file(&f, |_| Err("no".into())).is_err());
            assert!(f.exists());
            let nested = |t: &str| {
                assert_eq!(t, "x\n");
                assert!(take_file(&f, |_| panic!("taken twice")).is_err());
                Ok(())
            };
            assert_eq!(take_file(&f, nested), Ok(()));
            assert!(!f.exists());
        }
        fs::remove_dir_all(d).unwrap();
    }
}
