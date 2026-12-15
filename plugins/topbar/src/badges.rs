//! The badges apps put on their taskbar button (WhatsApp's unread count): a Store app sends them through
//! BadgeUpdateManager, and Windows keeps the last one of each app in its notification database. Explorer's taskbar draws
//! them; with ours in its place we read the same database, read-only, through the SQLite that ships with Windows.
use std::{
    ffi::{CStr, c_char, c_void},
    sync::Mutex,
    time::Duration,
};

#[derive(Clone, Debug, PartialEq)]
pub enum Badge {
    Count(u32), // a number: drawn as is, "99+" above 99
    Glyph,      // one of the badge glyphs ("newMessage", "attention"...): drawn as a dot
}

/// (lower-case AppUserModelID, badge) of every app that has one showing.
static ALL: Mutex<Vec<(String, Badge)>> = Mutex::new(Vec::new());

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

/// How often the database is looked at. A folder notification is no substitute: it came up to 4 s after the write.
const EVERY: Duration = Duration::from_millis(250);

/// Follows the badges in a thread of its own for as long as the bar runs; repaints the bar when they change.
/// The database is never kept open: an idle connection stops Windows from renaming or replacing the file (sharing
/// violation), so it is opened only to read the badges after a write, and closed again at once.
pub fn watch(bar: isize) {
    std::thread::spawn(move || {
        let mut seen = None;
        loop {
            std::thread::sleep(EVERY);
            // taken before the read: a write that lands in between is seen as a change next time
            let now = path().and_then(|p| stamp(&p));
            if now.is_none() || now == seen {
                continue;
            }
            let Some(new) = Db::open().and_then(|db| db.badges()) else {
                std::thread::sleep(Duration::from_secs(1)); // locked for a moment: `seen` stays, so it is tried again
                continue;
            };
            seen = now;
            let mut all = ALL.lock().unwrap();
            if *all != new {
                *all = new;
                drop(all);
                unsafe { windows_sys::Win32::Graphics::Gdi::InvalidateRect(bar as _, std::ptr::null(), 0) };
            }
        }
    });
}

pub(crate) fn path() -> Option<String> {
    Some(std::env::var("LOCALAPPDATA").ok()? + r"\Microsoft\Windows\Notifications\wpndatabase.db")
}

/// Something that changes with every write to the database at `db`: the header of its WAL index (`-shm`), which holds
/// SQLite's change counter, or the file's own time and size while there is no index. `File::open` shares everything,
/// deletion too, and the handle lives for one small read.
pub(crate) fn stamp(db: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut head = [0; 48];
    if std::fs::File::open(format!("{db}-shm")).and_then(|mut f| f.read_exact(&mut head)).is_ok() {
        return Some(head.to_vec());
    }
    let m = std::fs::metadata(db).ok()?;
    Some(format!("{:?} {}", m.modified().ok()?, m.len()).into_bytes())
}

type Open = unsafe extern "C" fn(*const c_char, *mut *mut c_void, i32, *const c_char) -> i32;
type Prepare = unsafe extern "C" fn(*mut c_void, *const c_char, i32, *mut *mut c_void, *mut *const c_char) -> i32;
type Step = unsafe extern "C" fn(*mut c_void) -> i32;
type Column = unsafe extern "C" fn(*mut c_void, i32) -> *const u8;
type Bytes = unsafe extern "C" fn(*mut c_void, i32) -> i32;
type Close = unsafe extern "C" fn(*mut c_void) -> i32;

/// The notification database, open read-only.
struct Db {
    db: *mut c_void,
    prepare: Prepare,
    step: Step,
    text: Column,
    blob: Column,
    bytes: Bytes,
    finalize: Close,
    close: Close,
}

impl Drop for Db {
    fn drop(&mut self) {
        unsafe { (self.close)(self.db) };
    }
}

impl Db {
    fn open() -> Option<Db> {
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        let path = path()?;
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
            let mut d = Db {
                db: std::ptr::null_mut(),
                prepare: f!("sqlite3_prepare_v2", Prepare),
                step: f!("sqlite3_step", Step),
                text: f!("sqlite3_column_text", Column),
                blob: f!("sqlite3_column_blob", Column),
                bytes: f!("sqlite3_column_bytes", Bytes),
                finalize: f!("sqlite3_finalize", Close),
                close: f!("sqlite3_close", Close),
            };
            // SQLITE_OPEN_READONLY | SQLITE_OPEN_URI; a failed open still hands out a connection, closed by Drop
            (open(uri.as_ptr() as _, &mut d.db, 0x01 | 0x40, std::ptr::null()) == 0).then_some(d)
        }
    }

    /// Runs `sql` (NUL-terminated), `row` for each row; false when it did not get to the end.
    unsafe fn each(&self, sql: &str, mut row: impl FnMut(*mut c_void)) -> bool {
        unsafe {
            let mut st = std::ptr::null_mut();
            if (self.prepare)(self.db, sql.as_ptr() as _, -1, &mut st, std::ptr::null_mut()) != 0 {
                return false;
            }
            let rc = loop {
                match (self.step)(st) {
                    100 => row(st), // SQLITE_ROW
                    rc => break rc,
                }
            };
            (self.finalize)(st);
            rc == 101 // SQLITE_DONE
        }
    }

    /// None when the database cannot be read now (Windows has it locked for a moment): the last answer stays.
    fn badges(&self) -> Option<Vec<(String, Badge)>> {
        let sql = "select h.PrimaryId, n.Payload from Notification n join NotificationHandler h on h.RecordId = n.HandlerId \
                   where n.Type = 'badge' order by n.ArrivalTime\0";
        let mut v: Vec<(String, Badge)> = Vec::new();
        unsafe {
            self.each(sql, |st| {
                let id = (self.text)(st, 0);
                let (p, n) = ((self.blob)(st, 1), (self.bytes)(st, 1));
                if id.is_null() || p.is_null() || n <= 0 {
                    return;
                }
                let id = CStr::from_ptr(id as _).to_string_lossy().to_lowercase();
                let xml = String::from_utf8_lossy(std::slice::from_raw_parts(p, n as usize));
                v.retain(|(a, _)| *a != id); // the newest of an app wins
                if let Some(b) = parse(&xml) {
                    v.push((id, b));
                }
            })
        }
        .then_some(v)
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
        let db = super::Db::open().expect("no notification database");
        println!("{:?}", db.badges());
        assert!(db.badges().is_some() && super::stamp(&super::path().unwrap()).is_some());
    }
}
