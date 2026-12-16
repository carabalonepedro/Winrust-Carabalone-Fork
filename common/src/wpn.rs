//! Windows' notification database, read-only, through the SQLite that ships with Windows: the badges of the taskbar
//! buttons and the toasts, whole (buttons, reply field, progress), which UserNotificationListener does not give.
use std::ffi::{c_char, c_void};

pub fn path() -> Option<String> {
    Some(std::env::var("LOCALAPPDATA").ok()? + r"\Microsoft\Windows\Notifications\wpndatabase.db")
}

/// Something that changes with every write to the database at `db`: the header of its WAL index (`-shm`), which holds
/// SQLite's change counter, or the file's own time and size while there is no index. `File::open` shares everything,
/// deletion too, and the handle lives for one small read.
pub fn stamp(db: &str) -> Option<Vec<u8>> {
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
pub struct Db {
    db: *mut c_void,
    prepare: Prepare,
    step: Step,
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
    pub fn open() -> Option<Db> {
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
                blob: f!("sqlite3_column_blob", Column),
                bytes: f!("sqlite3_column_bytes", Bytes),
                finalize: f!("sqlite3_finalize", Close),
                close: f!("sqlite3_close", Close),
            };
            // SQLITE_OPEN_READONLY | SQLITE_OPEN_URI; a failed open still hands out a connection, closed by Drop
            (open(uri.as_ptr() as _, &mut d.db, 0x01 | 0x40, std::ptr::null()) == 0).then_some(d)
        }
    }

    /// Runs `sql` (NUL-terminated), `row` for each row; false when it did not get to the end (Windows has the database
    /// locked for a moment).
    pub fn each(&self, sql: &str, mut row: impl FnMut(Row)) -> bool {
        assert!(sql.ends_with('\0'));
        unsafe {
            let mut st = std::ptr::null_mut();
            if (self.prepare)(self.db, sql.as_ptr() as _, -1, &mut st, std::ptr::null_mut()) != 0 {
                return false;
            }
            let rc = loop {
                match (self.step)(st) {
                    100 => row(Row { db: self, st }), // SQLITE_ROW
                    rc => break rc,
                }
            };
            (self.finalize)(st);
            rc == 101 // SQLITE_DONE
        }
    }
}

/// The row the statement stands on.
pub struct Row<'a> {
    db: &'a Db,
    st: *mut c_void,
}

impl Row<'_> {
    /// A column as text (numbers too); None when it is null.
    pub fn text(&self, column: i32) -> Option<String> {
        unsafe {
            let p = (self.db.blob)(self.st, column);
            let n = (self.db.bytes)(self.st, column);
            (!p.is_null() && n >= 0)
                .then(|| String::from_utf8_lossy(std::slice::from_raw_parts(p, n as usize)).into_owned())
        }
    }
    pub fn number(&self, column: i32) -> i64 {
        self.text(column).and_then(|s| s.parse().ok()).unwrap_or(0)
    }
}

/// A notification as its program sent it.
#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub id: u32,     // the same as UserNotification.Id
    pub app: String, // AppUserModelID
    pub xml: String,
    pub at: i64,                     // FILETIME, UTC
    pub data: Vec<(String, String)>, // what `{key}` in the XML stands for; the program changes it while the toast lives
}

/// The notifications Windows keeps, newest first, or only the one with this id. None when they cannot be read now.
pub fn toasts(id: Option<u32>) -> Option<Vec<Toast>> {
    let db = Db::open()?;
    let only = id.map_or(String::new(), |i| format!(" and n.Id = {i}"));
    let mut v: Vec<Toast> = vec![];
    let sql = format!(
        "select n.Id, h.PrimaryId, n.Payload, n.ArrivalTime from Notification n \
         join NotificationHandler h on h.RecordId = n.HandlerId \
         where n.Type = 'toast'{only} order by n.ArrivalTime desc\0"
    );
    let mut all = db.each(&sql, |r| {
        if let (Some(app), Some(xml)) = (r.text(1), r.text(2)) {
            v.push(Toast { id: r.number(0) as u32, app, xml, at: r.number(3), data: vec![] });
        }
    });
    for t in v.iter_mut().filter(|t| t.xml.contains('{')) {
        let sql = format!("select Key, Value from NotificationData where NotificationId = {}\0", t.id);
        all &= db.each(&sql, |r| t.data.push((r.text(0).unwrap_or_default(), r.text(1).unwrap_or_default())));
    }
    all.then_some(v)
}
