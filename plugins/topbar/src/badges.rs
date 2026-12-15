//! The badges apps put on their taskbar button (WhatsApp's unread count): a Store app sends them through
//! BadgeUpdateManager, and Windows keeps the last one of each app in its notification database. Explorer's taskbar draws
//! them; with ours in its place we read the same database, read-only, through the SQLite that ships with Windows.
use std::{
    ffi::{CStr, c_char, c_void},
    sync::{Mutex, atomic::{AtomicBool, Ordering::Relaxed}},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Badge {
    Count(u32), // a number: drawn as is, "99+" above 99
    Glyph,      // one of the badge glyphs ("newMessage", "attention"...): drawn as a dot
}

/// (lower-case AppUserModelID, badge) of every app that has one showing.
static ALL: Mutex<Vec<(String, Badge)>> = Mutex::new(Vec::new());
static BUSY: AtomicBool = AtomicBool::new(false);

/// What a badge payload (`<badge value="95"/>`) asks for; None when it clears the badge (0, "none", empty).
fn parse(xml: &str) -> Option<Badge> {
    let at = xml.find("value=")? + 6;
    let q = xml[at..].chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let v = &xml[at + 1..];
    let v = &v[..v.find(q)?];
    match v.trim() {
        "" | "none" => None,
        n => match n.parse::<u32>() {
            Ok(0) => None,
            Ok(n) => Some(Badge::Count(n)),
            Err(_) => Some(Badge::Glyph),
        },
    }
}

/// The badge of an app: `ids` are its AppUserModelIDs and package family names, lower-case.
pub fn of(ids: &[String]) -> Option<Badge> {
    let all = ALL.lock().unwrap();
    all.iter().find(|(aumid, _)| ids.iter().any(|id| matches(aumid, id))).map(|(_, b)| b.clone())
}

/// A package family also names the app inside it: "family!app" belongs to "family".
fn matches(aumid: &str, id: &str) -> bool {
    !id.is_empty() && (aumid == id || aumid.split('!').next() == Some(id))
}

/// Reads the badges again in a thread; repaints the bar when they changed.
pub fn refresh(bar: isize) {
    if BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        if let Some(v) = read() {
            let mut all = ALL.lock().unwrap();
            if *all != v {
                *all = v;
                drop(all);
                unsafe { windows_sys::Win32::Graphics::Gdi::InvalidateRect(bar as _, std::ptr::null(), 0) };
            }
        }
        BUSY.store(false, Relaxed);
    });
}

type Open = unsafe extern "C" fn(*const c_char, *mut *mut c_void, i32, *const c_char) -> i32;
type Prepare = unsafe extern "C" fn(*mut c_void, *const c_char, i32, *mut *mut c_void, *mut *const c_char) -> i32;
type Step = unsafe extern "C" fn(*mut c_void) -> i32;
type Column = unsafe extern "C" fn(*mut c_void, i32) -> *const u8;
type Bytes = unsafe extern "C" fn(*mut c_void, i32) -> i32;
type Close = unsafe extern "C" fn(*mut c_void) -> i32;

/// None when the database cannot be read now (Windows has it locked for a moment): the last answer stays.
fn read() -> Option<Vec<(String, Badge)>> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let path = std::env::var("LOCALAPPDATA").ok()? + r"\Microsoft\Windows\Notifications\wpndatabase.db";
    // read-only and never creating it; the URI form also lets a reader in while Windows writes (WAL)
    let uri = format!("file:{}?mode=ro\0", path.replace('\\', "/"));
    unsafe {
        let lib = LoadLibraryW("winsqlite3.dll\0".encode_utf16().collect::<Vec<_>>().as_ptr());
        if lib.is_null() {
            return None;
        }
        macro_rules! f {
            ($name:literal, $t:ty) => {
                std::mem::transmute::<_, $t>(GetProcAddress(lib, concat!($name, "\0").as_ptr())?)
            };
        }
        let open: Open = f!("sqlite3_open_v2", Open);
        let prepare: Prepare = f!("sqlite3_prepare_v2", Prepare);
        let step: Step = f!("sqlite3_step", Step);
        let text: Column = f!("sqlite3_column_text", Column);
        let blob: Column = f!("sqlite3_column_blob", Column);
        let bytes: Bytes = f!("sqlite3_column_bytes", Bytes);
        let finalize: Close = f!("sqlite3_finalize", Close);
        let close: Close = f!("sqlite3_close", Close);
        let mut db = std::ptr::null_mut();
        // SQLITE_OPEN_READONLY | SQLITE_OPEN_URI
        if open(uri.as_ptr() as _, &mut db, 0x01 | 0x40, std::ptr::null()) != 0 {
            close(db);
            return None;
        }
        let sql = "select h.PrimaryId, n.Payload from Notification n join NotificationHandler h on h.RecordId = n.HandlerId \
                   where n.Type = 'badge' order by n.ArrivalTime\0";
        let mut st = std::ptr::null_mut();
        if prepare(db, sql.as_ptr() as _, -1, &mut st, std::ptr::null_mut()) != 0 {
            close(db);
            return None;
        }
        let mut v: Vec<(String, Badge)> = Vec::new();
        let rc = loop {
            match step(st) {
                100 => {
                    // SQLITE_ROW
                    let id = text(st, 0);
                    let (p, n) = (blob(st, 1), bytes(st, 1));
                    if id.is_null() || p.is_null() || n <= 0 {
                        continue;
                    }
                    let id = CStr::from_ptr(id as _).to_string_lossy().to_lowercase();
                    let xml = String::from_utf8_lossy(std::slice::from_raw_parts(p, n as usize));
                    v.retain(|(a, _)| *a != id); // the newest of an app wins
                    if let Some(b) = parse(&xml) {
                        v.push((id, b));
                    }
                }
                rc => break rc,
            }
        };
        finalize(st);
        close(db);
        (rc == 101).then_some(v) // SQLITE_DONE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badge_payloads() {
        assert_eq!(parse(r#"<badge value="95"/>"#), Some(Badge::Count(95)));
        assert_eq!(parse(r#"<badge value='3'/>"#), Some(Badge::Count(3)));
        assert_eq!(parse(r#"<badge value="0"/>"#), None);
        assert_eq!(parse(r#"<badge value="none"/>"#), None);
        assert_eq!(parse(r#"<badge value="newMessage"/>"#), Some(Badge::Glyph));
        assert_eq!(parse("<badge/>"), None);
    }

    #[test]
    fn an_app_is_found_by_its_id_or_its_package() {
        assert!(matches("5319275a.whatsappdesktop_cv1g1gvanyjgm!app", "5319275a.whatsappdesktop_cv1g1gvanyjgm"));
        assert!(matches("5319275a.whatsappdesktop_cv1g1gvanyjgm!app", "5319275a.whatsappdesktop_cv1g1gvanyjgm!app"));
        assert!(!matches("5319275a.whatsappdesktop_cv1g1gvanyjgm!app", ""));
        assert!(!matches("msteams_8wekyb3d8bbwe!msteams", "5319275a.whatsappdesktop_cv1g1gvanyjgm"));
    }

    #[test]
    #[ignore]
    fn reads_the_badges_windows_keeps() {
        println!("{:?}", read());
    }
}
