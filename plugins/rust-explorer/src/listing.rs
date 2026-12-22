//! Reading a folder, for both panes, off the window's thread: a sleeping disk or a server that does not answer must not
//! freeze the window. The list on the screen stays until the new rows land; which read is still wanted is decided here.
use super::*;
use panes::per_pane;
use std::{cell::Cell, io, time::SystemTime};

/// Reader -> the window that asked: wp = which read, lp = Box<io::Result<Listing>>.
pub const WM_LISTED: u32 = WM_APP + 13;
/// Timers of the main window: the read is taking long enough to say so; a refresh waits for a free moment. The second
/// pane has its own two after these.
pub const SLOW: usize = 14;
pub const HELD: usize = 15;

fn own(timer: usize) -> usize {
    timer + 2 * panes::now()
}

/// The pane whose `timer` this is.
pub fn timer(timer: usize, id: usize) -> Option<usize> {
    [panes::FIRST, panes::SECOND].into_iter().find(|pane| id == timer + 2 * pane)
}

pub struct Listing {
    pub place: Place,
    pub rows: Vec<Row>,
    /// The folder's time, taken before reading so a change in between is not missed.
    pub changed: Option<SystemTime>,
    order: (usize, bool),
}

fn order() -> (usize, bool) {
    (SORT_COL.load(Relaxed), SORT_ASC.load(Relaxed))
}

impl Listing {
    /// Sorted again when the user picked another order while the folder was being read.
    pub fn in_order(mut self) -> Listing {
        if self.order != order() && !self.place.is_pc() {
            self.rows.retain(|r| !r.is_heading());
            arrange(&mut self.rows, self.place);
            self.order = order();
        }
        self
    }
}

fn arrange(rows: &mut Vec<Row>, place: Place) {
    let (col, asc) = order();
    sort_rows(rows, col, asc);
    if place != Place::Phone {
        add_headers(rows);
    } // files on a phone come without dates
}

/// Home, This PC and phones belong to the window's thread: the first two are already in memory, and a phone's files are
/// shell objects of the thread that listed them.
// shortcut: a slow phone still holds the window up while it is listed
pub fn on_window_thread(dir: &Path) -> bool {
    is_pc(dir) || sh::is_portable(dir)
}

pub fn read(dir: &PathBuf) -> io::Result<Listing> {
    let (changed, order, place) = (changed_at(dir), order(), Place::of(dir));
    Ok(Listing { place, rows: rows_of(dir, place)?, changed, order })
}

/// Rows of `dir`, folders first. Desktop mode merges the public desktop (absolute names) and hides hidden files.
fn rows_of(dir: &PathBuf, place: Place) -> io::Result<Vec<Row>> {
    let mut rows = match place {
        Place::Home => return Ok(vec![]),
        Place::ThisPc => return Ok(ui::drive_rows()),
        Place::Bin => return Err(io::ErrorKind::Unsupported.into()), // has a window of its own
        Place::Phone => sh::portable_rows(dir)
            .ok_or(io::ErrorKind::NotFound)?
            .into_iter()
            .map(|(name, folder)| Row::entry(folder, name))
            .collect(),
        Place::Zip => {
            let (arc, inner) = zipx::split_zip(dir).ok_or(io::ErrorKind::NotFound)?;
            zipx::list_dir(&arc, &inner)
                .map_err(io::Error::other)?
                .into_iter()
                .map(|i| Row { size: i.size, time: zipx::dos_to_filetime(i.time), ..Row::entry(i.dir, i.name) })
                .collect()
        }
        Place::Folder => files_of(dir)?,
    };
    arrange(&mut rows, place);
    Ok(rows)
}

fn files_of(dir: &Path) -> io::Result<Vec<Row>> {
    let mut dirs = vec![dir.to_path_buf()];
    if desk() {
        dirs.extend(sh::desktop_dirs().into_iter().skip(1));
    }
    // the desktop shows the Recycle Bin like Explorer's (#219): a row named by its shell address, opened by Explorer
    let mut rows = if desk() { vec![Row::new(Kind::Bin, BIN.into())] } else { vec![] };
    for (n, d) in dirs.iter().enumerate() {
        let rd = match fs::read_dir(d) {
            Ok(rd) => rd,
            Err(e) if n == 0 => return Err(e),
            Err(_) => continue,
        };
        for e in rd.flatten() {
            let m = e.metadata().ok();
            if (desk() || !SHOW_HIDDEN.load(Relaxed)) && m.as_ref().is_some_and(|m| m.file_attributes() & 2 != 0) {
                continue;
            } // FILE_ATTRIBUTE_HIDDEN
            let name = if n == 0 {
                e.file_name().to_string_lossy().into_owned()
            } else {
                e.path().to_string_lossy().into_owned()
            };
            rows.push(Row::of(name, m.as_ref()));
        }
    }
    Ok(rows)
}

/// Reads `dir` on a thread of its own (one stuck on a dead server holds up nobody else) and posts WM_LISTED to `h`.
/// `login`: a `\\server\share` that does not open may ask for a name and password (#23).
pub fn start(h: HWND, id: usize, dir: PathBuf, login: bool) {
    let to = h as usize;
    std::thread::spawn(move || {
        let _at = wanted(id).map(panes::enter); // thumbnails or details: each pane has its own
        let mut got = read(&dir);
        let s = dir.to_string_lossy();
        // nobody is asked for the password of a folder already given up
        let ask = got.is_err() && login && wanted(id).is_some() && s.starts_with(r"\\") && !s.starts_with(r"\\?\");
        if ask && net_connect(to as HWND, &dir) {
            got = read(&dir);
        }
        let p = Box::into_raw(Box::new(got));
        if unsafe { PostMessageW(to as HWND, WM_LISTED, id, p as isize) } == 0 {
            drop(unsafe { Box::from_raw(p) });
        }
    });
}

// ---------- what the main window waits for ----------

/// What to do with the list once it is up to date.
#[derive(Debug, Default, PartialEq)]
pub enum Then {
    #[default]
    Nothing,
    Select(String),
    Rename(String),
}

#[derive(Debug, PartialEq)]
pub struct Read {
    id: usize,
    pub dir: PathBuf,
    /// Along the back / forward trail: not recorded in it again.
    pub trail: bool,
    /// Asked for again meanwhile: what lands may already be old.
    pub again: bool,
    pub then: Then,
}

/// At most one read is wanted: a newer one for another folder replaces it, one for the same folder follows it.
#[derive(Default)]
struct Reads {
    now: Option<Read>,
}

impl Reads {
    /// The read to start, if any.
    fn ask(&mut self, dir: &Path, trail: bool, new_id: impl FnOnce() -> usize) -> Option<usize> {
        if let Some(r) = self.now.as_mut().filter(|r| r.dir == dir) {
            r.again = true;
            return None;
        }
        let id = new_id();
        self.now = Some(Read { id, dir: dir.into(), trail, again: false, then: Then::Nothing });
        Some(id)
    }

    /// The read that landed; None when nobody waits for it any more.
    fn landed(&mut self, id: usize) -> Option<Read> {
        self.now.take_if(|r| r.id == id)
    }
}

/// The read each pane waits for; the reader threads look at it too.
static WANTED: panes::Newest = panes::Newest::new();

type Held = (usize, io::Result<Listing>);
per_pane! {
    static READS: RefCell<Reads> = RefCell::new(Reads { now: None });
    static WAITING: RefCell<Option<Held>> = RefCell::new(None);
    static IS_SLOW: Cell<bool> = Cell::new(false);
}

pub fn ask(h: HWND, dir: PathBuf, trail: bool, login: bool) {
    if let Some(id) = READS.with_borrow_mut(|r| r.ask(&dir, trail, || WANTED.renew())) {
        IS_SLOW.set(false);
        if !desk() {
            unsafe { SetTimer(h, own(SLOW), 150, None) };
        }
        start(h, id, dir, login);
    }
}

pub fn landed(h: HWND, id: usize) -> Option<Read> {
    let read = READS.with_borrow_mut(|r| r.landed(id))?;
    WANTED.clear();
    quiet(h);
    Some(read)
}

/// Whatever is being read is not wanted any more.
pub fn forget(h: HWND) {
    READS.with_borrow_mut(|r| r.now = None);
    WANTED.clear();
    quiet(h);
}

/// Leaves `then` for the read under way; given back when there is none: the list is up to date, do it now.
pub fn leave(then: Then) -> Option<Then> {
    READS.with_borrow_mut(|r| match &mut r.now {
        Some(read) => {
            read.then = then;
            None
        }
        None => Some(then),
    })
}

/// The folder being read, which the window will show next.
pub fn target() -> Option<PathBuf> {
    READS.with_borrow(|r| r.now.as_ref().map(|r| r.dir.clone()))
}

/// The read under way is to be followed by one more; false = there is none.
pub fn again() -> bool {
    READS.with_borrow_mut(|r| r.now.as_mut().map(|r| r.again = true).is_some())
}

/// The pane that waits for this read.
pub fn wanted(id: usize) -> Option<usize> {
    WANTED.pane(id)
}

pub fn pending() -> bool {
    READS.with_borrow(|r| r.now.is_some())
}

/// Another folder is on its way: what the list still shows is not to be acted on.
pub fn leaving() -> bool {
    target().is_some_and(|d| d != cur_dir())
}

/// Keeps a landed read for a later moment (the HELD timer).
pub fn hold(h: HWND, id: usize, got: io::Result<Listing>) {
    quiet(h);
    WAITING.set(Some((id, got)));
    unsafe { SetTimer(h, own(HELD), 100, None) };
}

pub fn held() -> Option<Held> {
    WAITING.take()
}

fn quiet(h: HWND) {
    unsafe { KillTimer(h, own(SLOW)) };
    if IS_SLOW.replace(false) {
        unsafe { ui::status_dirty(h) };
    }
}

/// The SLOW timer.
pub fn slow(h: HWND) {
    unsafe { KillTimer(h, own(SLOW)) };
    if pending() {
        IS_SLOW.set(true);
        unsafe { ui::status_dirty(h) };
        unsafe { InvalidateRect(ST.with_borrow(|st| st.list), ptr::null(), 0) }; // an empty list says it too
    }
}

pub fn status_text() -> Option<String> {
    IS_SLOW.get().then(|| {
        t!("Чтение папки…", "Reading folder…", ja: "フォルダーを読み込み中…", pt: "Lendo pasta…", zh: "正在读取文件夹…", es: "Leyendo carpeta…", de: "Ordner wird gelesen…", fr: "Lecture du dossier…", tr: "Klasör okunuyor…", tw: "正在讀取資料夾…", ko: "폴더 읽는 중…").into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(l: &Listing) -> Vec<&str> {
        l.rows.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn only_the_last_folder_asked_for_lands() {
        let mut r = Reads::default();
        let slow = r.ask(Path::new(r"\\dead\share"), false, || WANTED.renew()).unwrap();
        let next = r.ask(Path::new(r"C:\"), true, || WANTED.renew()).unwrap();
        assert_eq!(r.landed(slow), None);
        let read = r.landed(next).unwrap();
        assert!(read.dir == Path::new(r"C:\") && read.trail && !read.again);
        assert_eq!(r.landed(next), None, "once");
    }

    #[test]
    fn a_change_during_a_read_asks_for_one_more_not_for_many() {
        let mut r = Reads::default();
        let id = r.ask(Path::new(r"C:\"), false, || WANTED.renew()).unwrap();
        assert!((0..5).all(|_| r.ask(Path::new(r"C:\"), false, || WANTED.renew()).is_none()));
        r.now.as_mut().unwrap().then = Then::Rename("New folder".into());
        let read = r.landed(id).unwrap();
        assert!(read.again);
        assert_eq!(read.then, Then::Rename("New folder".into()), "waits for the read that has the new folder");
    }

    #[test]
    fn an_order_picked_meanwhile_is_kept() {
        let d = env::temp_dir().join(format!("rx-listing-{}", std::process::id()));
        fs::create_dir_all(d.join("folder")).unwrap();
        for f in ["b.txt", "a.txt"] {
            fs::write(d.join(f), "").unwrap();
        }
        let mut l = read(&d).unwrap();
        let _ = fs::remove_dir_all(&d);
        assert_eq!(names(&l), ["folder", "a.txt", "b.txt"]);
        assert!(l.place == Place::Folder && l.changed.is_some());
        l.rows.reverse();
        l = l.in_order();
        assert_eq!(names(&l), ["b.txt", "a.txt", "folder"], "same order: not sorted twice");
        l.order.1 = !l.order.1;
        assert_eq!(names(&l.in_order()), ["folder", "a.txt", "b.txt"]);
        assert!(read(&d).is_err(), "a folder that is gone says so");
    }

    #[test]
    fn each_pane_has_its_own_timers() {
        let _at = panes::enter(panes::SECOND);
        assert_eq!((timer(SLOW, own(SLOW)), timer(HELD, own(HELD))), (Some(panes::SECOND), Some(panes::SECOND)));
        assert_eq!((timer(SLOW, SLOW), timer(SLOW, HELD), timer(HELD, own(SLOW))), (Some(panes::FIRST), None, None));
    }

    /// The reader posts to a window of the test, on no screen.
    #[test]
    fn a_read_comes_back_as_a_message() {
        unsafe {
            let h = CreateWindowExW(
                0,
                w("STATIC").as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            );
            assert!(!h.is_null());
            start(h, 7, env::temp_dir(), false);
            let mut m: MSG = std::mem::zeroed();
            assert!(GetMessageW(&mut m, h, WM_LISTED, WM_LISTED) > 0);
            assert_eq!(m.wParam, 7);
            assert!(Box::from_raw(m.lParam as *mut io::Result<Listing>).is_ok());
            DestroyWindow(h);
        }
    }
}
