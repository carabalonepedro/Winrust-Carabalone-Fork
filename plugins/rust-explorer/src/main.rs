// rust-explorer [path] [--new-window] — file manager window (Explorer replacement).
// Virtual list (LVS_OWNERDATA, only visible rows are asked for text/icon), system icons, tabs,
// IFileOperation (recycle bin / undo / elevation prompts), real shell context menu with submenus, OLE drag and drop.
// Keys: Enter open, Backspace up, F2 rename, Del recycle, Ctrl+C/X/V copy/cut/paste, Ctrl+N new folder,
// Ctrl+T new tab, Ctrl+W close tab/window, Ctrl+Tab switch tabs, Ctrl+M thumbnails, Ctrl+L/F4 address bar,
// Ctrl+F or "? terms" in the bar = instant search through the rs service, right click / Menu key = shell context menu.
// Look: topbar's palette, painted tabs / toolbar / address pill and status line (src/ui.rs), dark title bar and list.
// Clipboard is the system one (Ctrl+C/X/V interoperate with Explorer). Also: Alt+Left/Right back/forward, Alt+Up up,
// Alt+Enter properties, F5 refresh, Ctrl+H hidden files, click a column header to sort, right click on empty space = folder menu,
// middle click on a folder = open it in a new tab.
// shortcuts: std::fs listing (not FindFirstFileEx large fetch), icons are extension-based (exe/lnk/ico/url/scr
// per file) and synchronous (thumbnails: one background thread, 96px, no disk cache), internal copy/cut clipboard, silent rename errors,
// search blocks the UI while it waits for the service (no async), the service pipe is admin-only so run as admin,
// drops always land in the current folder (not on a folder row), tabs remember only the folder (no selection/scroll).
// upgrade: each of those one at a time; then register as the folder-open handler.
// rust-explorer --desktop: the desktop for rs-shell (src/desk.rs). The two windows are separate, and share folders and files.
#![windows_subsystem = "windows"]
use commands::{Command, Target};
use listing::{Listing, Then};
use place::{BIN, HOME, Place, address_text, bin_label, here, is_bin, is_pc, label, pc_label, up_target};
use row::{Kind, Row};
use std::{
    cell::RefCell,
    env, fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    ptr,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::{GetStockObject, InvalidateRect, ScreenToClient},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::*,
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{
            GetCapture, GetKeyState, IsWindowEnabled, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_LWIN,
            VK_MENU, VK_RWIN, VK_SHIFT,
        },
        Shell::*,
        WindowsAndMessaging::*,
    },
};
use winrust_common::{THIS_PC, is_this_pc_address, t, tf};

mod commands; // what the toolbar, the keys and the menus can ask for: when it applies and what it does
mod desk; // the desktop's window: the wallpaper, and icons that stay where they are put
mod desk_alpha; // unified 32-bit ARGB dirty-rect desktop compositor (live wallpapers + static)
mod desk_icons; // high-DPI shell icons (SHIL_EXTRALARGE / SHIL_JUMBO) and drag ghost bitmaps
mod git; // the branch, what changed and the everyday actions of a repository
mod home; // the first page: pinned folders and what was opened last
mod icons; // icons for code files
mod jobs; // our own copier, ZIP packer, ZIP/7z unpacker (background, progress in the status line)
mod list; // what the desktop's icon list and a folder window's lists have in common
mod listing; // reading a folder off the window's thread, and which read is still wanted
mod menu; // the folder's own menu, painted in our colours
mod ops; // every change to the user's files: paste, drop, delete, rename, create, undo
mod pane; // the preview pane on the right
mod panes; // which of the two lists the code means, and what is kept once for each
mod pins;
mod place; // what a pane can show: a folder, This PC, an archive, a phone, ...
mod power; // the desktop's Alt+F4: shut down, restart, sleep, sign out
mod preview; // the picture next to the pointer over pictures and videos
mod recents; // the folders opened last
mod recycle; // rust-explorer --bin: the Recycle Bin window (restore, delete, empty) without Explorer
mod row; // one row of a list: what it is, the name it shows, what may be done to it
mod shellwin; // registers the window as a shell window: "Show in folder" from other apps selects the file
mod strip; // the second list coming and going, and the strip above each while both show
mod ui; // the look: palette, painted tabs / toolbar / address pill / status line, dark theme
mod undo; // in-process undo/redo stack for file operations (Ctrl+Z / Ctrl+Y)
mod wall; // the desktop's picture
mod window; // the folder window
mod zipx; // our own ZIP engine (deflate, inflate, container)
mod zone; // which files came from the internet

static DESKTOP: AtomicBool = AtomicBool::new(false);
fn desk() -> bool {
    DESKTOP.load(Relaxed)
}

const THUMB: i32 = 96;
const WM_THUMB: u32 = WM_APP + 2; // worker -> UI: wp = Box<(era, row, HBITMAP)>
static GEN: panes::Newest = panes::Newest::new(); // renewed on every new listing; stale thumbnails are dropped
static TX: std::sync::OnceLock<std::sync::mpsc::Sender<(usize, usize, PathBuf)>> = std::sync::OnceLock::new();
const WM_ICON: u32 = WM_APP + 12; // icon worker -> UI: wp = Box<(generation, path, icon index)>

/// Back / forward trail of visited folders (one for the whole window, not per tab).
#[derive(Default)]
struct Hist {
    v: Vec<PathBuf>,
    pos: usize,
}
impl Hist {
    fn visit(&mut self, p: PathBuf) {
        if self.v.get(self.pos) == Some(&p) {
            return;
        }
        self.v.truncate(self.pos + usize::from(!self.v.is_empty())); // a new visit drops the forward trail
        self.v.push(p);
        self.pos = self.v.len() - 1;
    }
    /// Back to where the window really is, after a step that led nowhere.
    fn settle(&mut self, shown: &Path) {
        if let Some(i) = (0..self.v.len()).filter(|&i| self.v[i] == shown).min_by_key(|i| i.abs_diff(self.pos)) {
            self.pos = i;
        }
    }
    fn back(&mut self) -> Option<PathBuf> {
        if self.pos > 0 {
            self.pos -= 1;
            Some(self.v[self.pos].clone())
        } else {
            None
        }
    }
    fn forward(&mut self) -> Option<PathBuf> {
        if self.pos + 1 < self.v.len() {
            self.pos += 1;
            Some(self.v[self.pos].clone())
        } else {
            None
        }
    }
}

struct State {
    list: HWND,
    tab: HWND,
    edit: HWND,
    dir: PathBuf,
    place: Place, // what `dir` is; `load` sets both
    rows: Vec<Row>,
    thumbs: bool,
    himl: isize,
    tabs: Vec<PathBuf>,
    active: usize,
    hist: Hist,
}
impl State {
    /// The drives and the user's folders are on the screen, not files (a search from This PC lists files).
    fn drives(&self) -> bool {
        self.place.is_pc() && !ui::searching()
    }
}
panes::per_pane! {
    static ST: RefCell<State> = RefCell::new(State { list: 0 as _, tab: 0 as _, edit: 0 as _, dir: PathBuf::new(), place: Place::Folder, rows: vec![], thumbs: false, himl: 0, tabs: vec![], active: 0, hist: Hist { v: vec![], pos: 0 } });
    /// The folder's time when it was last read.
    static SEEN_CHANGE: std::cell::Cell<Option<std::time::SystemTime>> = std::cell::Cell::new(None);
}
/// The lists of the open panes.
fn lists() -> Vec<HWND> {
    [panes::FIRST, panes::SECOND]
        .into_iter()
        .map(|pane| {
            let _at = panes::enter(pane);
            ST.with(|c| c.try_borrow().map_or(ptr::null_mut(), |st| st.list))
        })
        .filter(|l| !l.is_null())
        .collect()
}
static SORT_COL: AtomicUsize = AtomicUsize::new(0); // 0 name, 1 size, 2 modified
static SORT_ASC: AtomicBool = AtomicBool::new(true);
static SHOW_HIDDEN: AtomicBool = AtomicBool::new(false); // Ctrl+H
const WM_DIRSIZE: u32 = WM_APP + 7; // folder-size worker -> UI: wp = Box<(era, folder name, bytes)> (#147)
const WM_SELECT: u32 = WM_APP + 8; // wp = Box<String>: the row to select once the window is up (started with /select)
const WM_JOB: u32 = WM_APP + 5; // jobs.rs worker finished: wp = Box<Option<String>> (the error, if any)

/// Folders first (unless "Folders first" is off in the folder's menu, #162); inside each group by the column (0 name, 1 size, 2 modified), ties by name.
fn sort_rows(rows: &mut [Row], col: usize, asc: bool) {
    let key = |r: &Row| r.name.rsplit('\\').next().unwrap_or("").to_lowercase();
    let mixed = !desk() && mixed_marker().exists();
    rows.sort_by(|a, b| {
        let o = match col {
            1 => a.time.cmp(&b.time),
            2 => type_text(&a.name, a.is_dir()).cmp(&type_text(&b.name, b.is_dir())),
            3 => a.size.cmp(&b.size),
            _ => key(a).cmp(&key(b)),
        };
        let dirs = if mixed { std::cmp::Ordering::Equal } else { (!a.is_dir()).cmp(&!b.is_dir()) };
        dirs.then(if asc { o } else { o.reverse() }).then_with(|| key(a).cmp(&key(b)))
    });
    // grouped by date: the groups are contiguous (the stable sort keeps the order above inside each one)
    if group_on() {
        bucket_refresh();
        rows.sort_by_cached_key(|r| bucket(r.time));
    }
}

// ---------- grouping by date ("Group by date" in the folder's menu): Today, Yesterday, Earlier this week, ... ----------

const DAY: i64 = 864_000_000_000; // FILETIME ticks per day
/// The date headings of "Group by date", in bucket order: shown above the rows of each group.
fn bucket_name(i: usize) -> &'static str {
    [
        t!("Сегодня", "Today", ja: "今日", pt: "Hoje", zh: "今天", es: "Hoy", de: "Heute", fr: "Aujourd’hui", tr: "Bugün", tw: "今天"),
        t!("Вчера", "Yesterday", ja: "昨日", pt: "Ontem", zh: "昨天", es: "Ayer", de: "Gestern", fr: "Hier", tr: "Dün", tw: "昨天"),
        t!("Ранее на этой неделе", "Earlier this week", ja: "今週", pt: "No início desta semana", zh: "本周早些时候", es: "Anteriormente esta semana", de: "Früher in dieser Woche", fr: "Plus tôt cette semaine", tr: "Bu hafta", tw: "本週較早"),
        t!("На прошлой неделе", "Last week", ja: "先週", pt: "Semana passada", zh: "上周", es: "La semana pasada", de: "Letzte Woche", fr: "La semaine dernière", tr: "Geçen hafta", tw: "上週"),
        t!("Ранее в этом месяце", "Earlier this month", ja: "今月", pt: "No início deste mês", zh: "本月早些时候", es: "Anteriormente este mes", de: "Früher in diesem Monat", fr: "Plus tôt ce mois-ci", tr: "Bu ay", tw: "本月較早"),
        t!("В прошлом месяце", "Last month", ja: "先月", pt: "Mês passado", zh: "上个月", es: "El mes pasado", de: "Letzter Monat", fr: "Le mois dernier", tr: "Geçen ay", tw: "上個月"),
        t!("Ранее в этом году", "Earlier this year", ja: "今年", pt: "No início deste ano", zh: "今年早些时候", es: "Anteriormente este año", de: "Früher in diesem Jahr", fr: "Plus tôt cette année", tr: "Bu yıl", tw: "今年較早"),
        t!("Давно", "A long time ago", ja: "ずっと前", pt: "Há muito tempo", zh: "很久以前", es: "Hace mucho tiempo", de: "Vor langer Zeit", fr: "Il y a longtemps", tr: "Uzun zaman önce", tw: "很久以前"),
    ][i]
}

thread_local! {
    static BCTX: std::cell::Cell<(i64, i64)> = const { std::cell::Cell::new((0, 0)) }; // (today's local day number, local - UTC in ticks)
}

/// The file is there = the option is on.
fn flip_marker(k: &Path) {
    if k.exists() {
        let _ = fs::remove_file(k);
    } else {
        if let Some(d) = k.parent() {
            let _ = fs::create_dir_all(d);
        }
        let _ = fs::write(k, "1");
    }
}
/// One window, every folder a tab of it (#313).
fn single_marker() -> PathBuf {
    mixed_marker().with_file_name("single-window")
}
fn mixed_marker() -> PathBuf {
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join("rust-explorer").join("folders-mixed")
}
fn group_marker() -> PathBuf {
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join(r"rust-explorer\group-by-date")
}
/// Each pane in thumbnail view: no headings. The threads that read its folder ask too.
static THUMBS: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];
// tests list folders as they are: the "Group by date" of whoever runs them would add headings and reorder the rows
fn group_on() -> bool {
    !cfg!(test) && !desk() && !THUMBS[panes::now()].load(Relaxed) && group_marker().exists()
}

/// Takes "now" and the time zone offset once, so bucket() is plain arithmetic while a folder is sorted and painted.
fn bucket_refresh() {
    use windows_sys::Win32::{Foundation::FILETIME, Storage::FileSystem::FileTimeToLocalFileTime};
    let now = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() / 100)
        as i64)
        + 116_444_736_000_000_000;
    let (utc, mut local) = (
        FILETIME { dwLowDateTime: now as u32, dwHighDateTime: (now >> 32) as u32 },
        FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 },
    );
    let off = if unsafe { FileTimeToLocalFileTime(&utc, &mut local) } != 0 {
        ((local.dwHighDateTime as i64) << 32 | local.dwLowDateTime as i64) - now
    } else {
        0
    };
    BCTX.set(((now + off) / DAY, off));
}

/// Index into BUCKETS of a FILETIME (UTC ticks).
fn bucket(time: u64) -> i32 {
    let (today, off) = BCTX.get();
    match today - (time as i64 + off) / DAY {
        i64::MIN..=0 => 0,
        1 => 1,
        2..=6 => 2,
        7..=13 => 3,
        14..=29 => 4,
        30..=59 => 5,
        60..=364 => 6,
        _ => 7,
    }
}

/// A heading row ("Today", ...) before the first row of each date group.
fn add_headers(rows: &mut Vec<Row>) {
    if !group_on() {
        return;
    }
    bucket_refresh();
    let mut out = Vec::with_capacity(rows.len() + 8);
    let mut last = -1;
    for r in rows.drain(..) {
        let b = bucket(r.time);
        if b != last {
            last = b;
            out.push(Row::new(Kind::Heading, bucket_name(b as usize).into()));
        }
        out.push(r);
    }
    *rows = out;
}

/// Explorer's "Type" column in short form: "File folder", "TXT file", "File".
fn type_text(name: &str, dir: bool) -> String {
    if dir {
        return t!("Папка с файлами", "File folder", ja: "ファイル フォルダー", pt: "Pasta", zh: "文件夹", es: "Carpeta de archivos", de: "Dateiordner", fr: "Dossier", tr: "Dosya klasörü", tw: "檔案資料夾").into();
    }
    let file = name.rsplit('\\').next().unwrap_or(name);
    match file.rsplit_once('.') { Some((stem, e)) if !stem.is_empty() && !e.is_empty() => tf!("Файл {}", "{} file", ja: "{} ファイル", pt: "Arquivo {}", zh: "{} 文件", es: "Archivo {}", de: "{}-Datei", fr: "{} fichier", tr: "{} dosyası", tw: "{} 檔案", e.to_uppercase()), _ => t!("Файл", "File", ja: "ファイル", pt: "Arquivo", zh: "文件", es: "Archivo", de: "Datei", fr: "Fichier", tr: "Dosya", tw: "檔案").into() }
}

/// Explorer shows file sizes in KB; the bigger ones read better in MB / GB.
fn size_text(b: u64) -> String {
    const MB: u64 = 1 << 20;
    if b < MB {
        format!("{} KB", b.div_ceil(1024))
    } else if b < 1 << 30 {
        format!("{:.1} MB", b as f64 / MB as f64)
    } else {
        format!("{:.2} GB", b as f64 / (1u64 << 30) as f64)
    }
}

fn date_text(ft: u64) -> String {
    use windows_sys::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
    };
    if ft == 0 {
        return String::new();
    }
    unsafe {
        let f = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
        let (mut u, mut l): (SYSTEMTIME, SYSTEMTIME) = (std::mem::zeroed(), std::mem::zeroed());
        if FileTimeToSystemTime(&f, &mut u) == 0 || SystemTimeToTzSpecificLocalTime(ptr::null(), &u, &mut l) == 0 {
            return String::new();
        }
        format!("{:04}-{:02}-{:02} {:02}:{:02}", l.wYear, l.wMonth, l.wDay, l.wHour, l.wMinute)
    }
}

/// Our own tools installed by the launcher (photoview): the exe in Program Files, None when not installed.
fn tool(name: &str) -> Option<PathBuf> {
    let p = PathBuf::from(env::var_os("ProgramFiles")?).join(name).join(format!("{name}.exe"));
    p.is_file().then_some(p)
}

/// Same list as photoview's EXTS.
/// Windows' "single-click to open an item" folder option (#139): a click opens, a click on empty space goes up.
fn single_click() -> bool {
    let mut f: SHELLFLAGSTATE = unsafe { std::mem::zeroed() };
    unsafe { SHGetSettings(&mut f, SSF_DOUBLECLICKINWEBVIEW) };
    f._bitfield & 0x20 == 0 // fDoubleClickInWebView, the 6th flag
}

fn is_pic(p: &std::path::Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["jpg", "jpeg", "jfif", "png", "bmp", "gif", "tif", "tiff", "webp", "heic", "avif"]
            .contains(&e.to_ascii_lowercase().as_str())
    })
}

/// One Properties window for all of `paths`.
fn properties(paths: &[PathBuf]) {
    let path = match paths {
        [one] if one.parent().is_none() => one, // a drive: there is no folder to pick it from
        _ => return sh::props(paths),
    };
    let (f, v) = (w(&path.to_string_lossy()), w("properties"));
    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = 0x0C; // SEE_MASK_INVOKEIDLIST
    sei.lpVerb = v.as_ptr();
    sei.lpFile = f.as_ptr();
    sei.nShow = SW_SHOW;
    unsafe { ShellExecuteExW(&mut sei) };
}

/// Now, or as soon as the read under way is on the screen.
fn when_listed(then: Then) {
    match listing::leave(then) {
        Some(Then::Select(name)) => _ = select_now(&name),
        Some(Then::Rename(name)) => {
            let Some(i) = select_now(&name) else { return };
            let list = ST.with_borrow(|st| st.list);
            unsafe { SetFocus(list) };
            put(list, LVM_EDITLABELW, i, 0);
        }
        Some(Then::Nothing) | None => {}
    }
}

/// Cancels a pending Ctrl+X cut (clears the clipboard and restores normal icon opacity).
/// If another app already replaced the clipboard, clears only the stale dimmed UI and returns false.
fn cancel_cut(h: HWND) -> bool {
    if !ui::has_cut() {
        return false;
    }
    let still_cut = sh::clip_get().is_some_and(|(_, cut)| cut);
    unsafe { ui::clear_cut(h) };
    if !still_cut {
        return false;
    }
    sh::clip_clear();
    unsafe {
        ui::toast(h, t!("Вырезание отменено", "Cut cancelled", pt: "Recorte cancelado", es: "Corte cancelado").into());
    }
    true
}

const MENU_ZIP: u32 = 0x9001;
const MENU_EXTRACT: u32 = 0x9002;
const MENU_PIN: u32 = 0x9003;
const MENU_CLEAN_DISK: u32 = 0x900B;
const MENU_OPEN: u32 = 0x9020;
const MENU_OPEN_WITH: u32 = 0x9021;
const MENU_RUNAS: u32 = 0x9022;

fn warn(h: HWND, text: &str) {
    unsafe { MessageBoxW(h, w(text).as_ptr(), w("WinRust Explorer").as_ptr(), MB_ICONWARNING) };
}

/// (archive, archive paths) when every one of `paths` is something inside one and the same .zip.
fn zip_names(paths: &[PathBuf]) -> Option<(PathBuf, Vec<String>)> {
    let mut arc = None;
    let mut names = vec![];
    for p in paths {
        let (a, inner) = zipx::split_zip(p).filter(|(_, i)| !i.is_empty())?;
        if arc.get_or_insert_with(|| a.clone()) != &a {
            return None;
        }
        names.push(inner);
    }
    Some((arc?, names))
}

/// Things from an archive as real files in a temp folder: the clipboard, drag and "open with" need files on disk. One path per name.
/// Folders of earlier days are cleaned up here.
fn materialize(arc: &Path, names: &[String]) -> Result<Vec<PathBuf>, String> {
    static N: AtomicUsize = AtomicUsize::new(0);
    let root = env::temp_dir().join("WinRust-zip");
    for e in fs::read_dir(&root).into_iter().flatten().flatten() {
        if e.metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|a| a > std::time::Duration::from_secs(86_400))
        {
            let _ = fs::remove_dir_all(e.path());
        }
    }
    let out = root.join(format!("{}-{}", std::process::id(), N.fetch_add(1, Relaxed)));
    zipx::extract_some(arc, names, &out)?;
    zone::carry(arc, &out)?;
    Ok(names.iter().map(|n| out.join(n.rsplit('/').next().unwrap_or(n))).collect())
}

/// `paths` as files on disk: unchanged, or taken out of the archive they are in first.
fn real_paths(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    match zip_names(paths) {
        Some((arc, names)) => materialize(&arc, &names),
        None => Ok(paths.to_vec()),
    }
}

/// Enter / double click on a row.
unsafe fn activate(h: HWND, p: PathBuf, is_dir: bool) {
    // a file inside a zip: a real copy in the temp folder first
    let p = match zip_names(std::slice::from_ref(&p)) {
        Some((arc, names)) if !is_dir => match materialize(&arc, &names) {
            Ok(mut v) => v.remove(0),
            Err(e) => return warn(h, &e),
        },
        _ => p,
    };
    if is_bin(&p) {
        let _ = std::process::Command::new(env::current_exe().unwrap_or_default()).arg("--bin").spawn();
    } else if is_dir && desk() {
        // the desktop goes nowhere
        let _ = std::process::Command::new(env::current_exe().unwrap_or_default()).arg(p).spawn();
    } else if is_dir {
        load(h, p)
    } else if sh::is_portable(&p) {
        let _ = sh::open_portable(h, &p);
    }
    // a file on a phone: the shell copies it out and opens it
    else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) && !desk() && p.is_file() {
        load(h, p)
    }
    // a zip opens like a folder; "Extract here" is in its menu. From the desktop, in the program zips open with
    else if let Some(exe) = tool("photoview").filter(|_| is_pic(&p)) {
        let _ = std::process::Command::new(exe).arg(&p).spawn();
    } else {
        // like Explorer: the exe starts in its own folder (games look for files next to it)
        let dir = p.parent().map(|d| w(&d.to_string_lossy()));
        let before = sh::top_windows();
        unsafe {
            ShellExecuteW(
                h,
                ptr::null(),
                w(&p.to_string_lossy()).as_ptr(),
                ptr::null(),
                dir.as_ref().map_or(ptr::null(), |d| d.as_ptr()),
                SW_SHOWNORMAL,
            )
        };
        // an unassociated file makes Windows show its "How do you want to open this file?" chooser, which lands partly off
        // screen without Explorer as the shell (#191): pull it back in, as the context menu's own dialogs already are
        sh::keep_on_screen(before);
    }
}

/// The menu for rows inside a zip. They are no shell items, so this is a small menu of our own.
fn zip_menu(h: HWND, paths: &[PathBuf]) {
    let id = unsafe {
        let m = CreatePopupMenu();
        let items = [
            (
                1usize,
                t!("Открыть", "Open", ja: "開く", pt: "Abrir", zh: "打开", es: "Abrir", de: "Öffnen", fr: "Ouvrir", tr: "Aç", tw: "開啟", ko: "열기"),
            ),
            (Command::Copy.id(), Command::Copy.look().1),
            (
                3,
                t!("Извлечь сюда", "Extract here", ja: "ここに展開", pt: "Extrair aqui", zh: "解压到此处", es: "Extraer aquí", de: "Hier entpacken", fr: "Extraire ici", tr: "Buraya çıkar", tw: "解壓縮至此處"),
            ),
        ];
        for (i, lbl) in items {
            AppendMenuW(m, MF_STRING, i, w(lbl).as_ptr());
        }
        let mut pt: POINT = std::mem::zeroed();
        GetCursorPos(&mut pt);
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, h, ptr::null());
        DestroyMenu(m);
        id
    };
    let Some((arc, names)) = zip_names(paths) else { return };
    match id {
        1 => {
            if let [p] = paths {
                let is_dir = ST.with_borrow(|st| st.rows.iter().any(|r| r.is_dir() && r.path(&st.dir) == *p));
                unsafe { activate(h, p.clone(), is_dir) };
            }
        }
        id if id == Command::Copy.id() as i32 => {
            commands::act(h, Command::Copy, &Target { dir: cur_dir(), paths: paths.to_vec() });
        }
        3 => {
            // next to the archive, in a new folder named after it; no progress yet (shortcut: fire and forget)
            let (Some(parent), Some(stem)) = (arc.parent(), arc.file_stem()) else { return };
            let out = jobs::free_name(parent, &stem.to_string_lossy(), true);
            let to = h as usize;
            std::thread::spawn(move || {
                let done = zipx::extract_some(&arc, &names, &out).map(drop).map_err(|e| e.to_string());
                let marked = if out.exists() { zone::carry(&arc, &out) } else { Ok(()) }; // also what came out before an error
                let m = Box::into_raw(Box::new(done.and(marked).err()));
                if unsafe { PostMessageW(to as HWND, WM_JOB, m as usize, 0) } == 0 {
                    drop(unsafe { Box::from_raw(m) });
                }
            });
        }
        _ => {}
    }
}

/// Opens a command prompt in `dir`.
fn open_cmd(dir: &Path) {
    let comspec = env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
    let _ = std::process::Command::new(comspec).current_dir(dir).spawn();
}

/// A folder on disk a console can start in: not the Recycle Bin, a phone or the inside of an archive.
fn console_dir(dir: &Path) -> bool {
    dir.is_absolute() && dir.is_dir() && Place::of(dir) == Place::Folder
}

/// cmd's arguments to start in `dir`. Inside quotes only `%` still means something to cmd (file names cannot hold `"`):
/// each one goes outside the quotes as `^%`, so a folder named `%x%` is not expanded; /V:OFF keeps `!` plain.
fn cmd_args(dir: &str) -> String {
    format!("/V:OFF /k pushd \"{}\"", dir.replace('%', "\"^%\""))
}

/// PowerShell's command to go to `dir`: a single-quoted literal path, PowerShell's four single-quote characters doubled.
fn ps_cd(dir: &str) -> String {
    let q: String = dir
        .chars()
        .flat_map(|c| {
            if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') { vec![c, c] } else { vec![c] }
        })
        .collect();
    format!("Set-Location -LiteralPath '{q}'")
}

/// cmd or Windows PowerShell as administrator in `dir` (UAC asks), by full path from System32. An elevated System32
/// program starts in System32 whatever folder is asked for, so the folder goes in its arguments.
fn open_admin(h: HWND, dir: &Path, ps: bool) {
    let mut sys = [0u16; 260];
    let n =
        unsafe { windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(sys.as_mut_ptr(), 260) } as usize;
    if n == 0 || n >= sys.len() {
        return;
    }
    let sys = PathBuf::from(String::from_utf16_lossy(&sys[..n]));
    let d = dir.to_string_lossy();
    let (exe, args) = if ps {
        (sys.join(r"WindowsPowerShell\v1.0\powershell.exe"), format!("-NoExit -Command \"{}\"", ps_cd(&d)))
    } else {
        (sys.join("cmd.exe"), cmd_args(&d))
    };
    let (f, a, v, cwd) = (w(&exe.to_string_lossy()), w(&args), w("runas"), w(&d));
    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.hwnd = h;
    sei.lpVerb = v.as_ptr();
    sei.lpFile = f.as_ptr();
    sei.lpParameters = a.as_ptr();
    sei.lpDirectory = cwd.as_ptr();
    sei.nShow = SW_SHOWNORMAL;
    unsafe { ShellExecuteExW(&mut sei) }; // "No" in the prompt: nothing opens, nothing to report
}

fn wt() -> Option<PathBuf> {
    Some(PathBuf::from(env::var_os("LOCALAPPDATA")?).join(r"Microsoft\WindowsApps\wt.exe"))
        .filter(|p| p.symlink_metadata().is_ok()) // an app alias: is_file() is false for it
}

/// Visual Studio Code, installed for this user or for everybody.
fn code() -> Option<PathBuf> {
    [("LOCALAPPDATA", r"Programs\Microsoft VS Code\Code.exe"), ("ProgramFiles", r"Microsoft VS Code\Code.exe")]
        .into_iter()
        .find_map(|(v, sub)| Some(PathBuf::from(env::var_os(v)?).join(sub)).filter(|p| p.is_file()))
}

fn open_wsl(dir: &Path) {
    let _ = winrust_common::wsl::open_shell(dir);
}

fn open_term(dir: &Path) {
    // a Linux folder opens in its own distribution, not in PowerShell on a network path
    if winrust_common::wsl::split(dir).is_some() {
        return open_wsl(dir);
    }
    // "-d ." and not the path: wt reads a ";" in it as the next command
    if let Some(exe) = wt() {
        let _ = std::process::Command::new(exe).args(["-d", "."]).current_dir(dir).spawn();
    }
}

fn open_code(what: &Path) {
    let Some(exe) = code() else { return };
    let mut c = std::process::Command::new(exe);
    match winrust_common::wsl::vscode_uri(what) {
        Some(uri) => c.arg(if what.is_dir() { "--folder-uri" } else { "--file-uri" }).arg(uri), // runs on the Linux side
        None => c.arg(what),
    };
    let _ = c.spawn();
}

fn runs_as_admin(p: &Path) -> bool {
    p.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|x| ["exe", "bat", "cmd", "msi", "com", "lnk"].iter().any(|k| x.eq_ignore_ascii_case(k)))
        && p.is_file()
}

fn run_as_admin(h: HWND, p: &Path) {
    let (file, dir, to) = (w(&p.to_string_lossy()), w(&p.parent().unwrap_or(p).to_string_lossy()), h as usize);
    // Windows asks on its own desktop; our window does not wait for the answer
    std::thread::spawn(move || unsafe {
        sh::init();
        ShellExecuteW(to as HWND, w("runas").as_ptr(), file.as_ptr(), ptr::null(), dir.as_ptr(), SW_SHOWNORMAL);
    });
}

/// What the menu shows at once. Id 0: a line. The programs' own entries follow under "More options" (sh::quick).
fn quick_items<'a>(paths: &[PathBuf], extra: &[(u32, &'a str)], rename: (u32, &'a str)) -> Vec<(u32, &'a str)> {
    let mut v = vec![];
    let (one, files) = (paths.len() == 1, paths.iter().all(|p| !p.is_dir()));
    if one || files && paths.len() <= 15 {
        v.push((MENU_OPEN, t!("Открыть", "Open", ja: "開く", pt: "Abrir", zh: "打开", es: "Abrir", de: "Öffnen", fr: "Ouvrir", tr: "Aç", tw: "開啟", ko: "열기")));
    }
    if one && files {
        v.push((MENU_OPEN_WITH, t!("Открыть с помощью…", "Open with…", pt: "Abrir com…", es: "Abrir con…")));
    }
    if one && runs_as_admin(&paths[0]) {
        v.push((MENU_RUNAS, t!("Запуск от имени администратора", "Run as administrator", pt: "Executar como administrador", es: "Ejecutar como administrador")));
    }
    v.push((0, ""));
    if !extra.is_empty() {
        v.extend_from_slice(extra);
        v.push((0, ""));
    }
    v.push(Command::Cut.entry());
    v.push(Command::Copy.entry());
    if one && !files && sh::can_paste() {
        v.push(Command::Paste.entry());
    }
    v.push((0, ""));
    if one && !jobs::busy() {
        v.push(rename);
    }
    v.push(Command::Delete.entry());
    v.push(Command::Properties.entry());
    v
}

/// The shell menu for the selection, with our "Compress to ZIP" / "Extract here" on top.
fn item_menu(h: HWND, dir: &Path, paths: &[PathBuf], at: Option<POINT>) {
    if Place::of(dir) == Place::Zip && !ui::searching() {
        return zip_menu(h, paths);
    }
    let here = match paths {
        [p] if p.is_dir() => p.as_path(),
        _ => dir,
    };
    let mut extra: Vec<(u32, &str)> = commands::consoles(here).into_iter().map(Command::entry).collect();
    if code().is_some() && paths.len() == 1 {
        extra.push(Command::Code.entry());
    }
    extra.push((MENU_ZIP, t!("Сжать в ZIP", "Compress to ZIP", ja: "ZIP に圧縮", pt: "Compactar em ZIP", zh: "压缩为 ZIP", es: "Comprimir en ZIP", de: "In ZIP-Datei komprimieren", fr: "Compresser en ZIP", tr: "ZIP olarak sıkıştır", tw: "壓縮為 ZIP")));
    if paths.iter().all(|p| p.is_file() && jobs::is_archive(p)) {
        extra.insert(0, (MENU_EXTRACT, t!("Извлечь сюда", "Extract here", ja: "ここに展開", pt: "Extrair aqui", zh: "解压到此处", es: "Extraer aquí", de: "Hier entpacken", fr: "Extraire ici", tr: "Buraya çıkar", tw: "解壓縮至此處")));
    }
    // the shell menu has no Rename here (it needs the shell's own folder view to answer it): the same edit box as F2
    let rename = Command::Rename.entry();
    if !desk() && !ui::searching() {
        extra.extend(git::file_items(paths));
    }
    let pin = match paths {
        [path] => ui::pin_action(path),
        _ => None,
    };
    if let Some(action) = pin {
        extra.push((MENU_PIN, action.label()));
    }
    if jobs::busy() {
        extra.clear();
    }
    let picked = if paths.iter().any(|p| sh::is_portable(p)) {
        sh::show(h, paths, &[], at)
    } else if unsafe { GetKeyState(VK_SHIFT as i32) } < 0 {
        // Shift: the whole shell menu at once, however long its programs take
        if paths.len() == 1 && !jobs::busy() {
            extra.push(rename);
        }
        sh::show(h, paths, &extra, at)
    } else {
        sh::quick(h, paths, &quick_items(paths, &extra, rename), at)
    };
    match picked {
        Ok(sh::MenuChoice::Custom(MENU_OPEN)) => {
            for p in paths {
                unsafe {
                    activate(h, p.clone(), p.is_dir());
                }
            }
        }
        Ok(sh::MenuChoice::Custom(MENU_OPEN_WITH)) => sh::open_with(h, &paths[0]),
        Ok(sh::MenuChoice::Custom(MENU_RUNAS)) => run_as_admin(h, &paths[0]),
        Ok(sh::MenuChoice::Custom(id @ git::MENU_DIFF..=git::MENU_UNSTAGE)) => git::file_picked(h, id, paths),
        Ok(sh::MenuChoice::Custom(MENU_PIN)) => {
            if let Some(action) = pin {
                edit_pin(h, &paths[0], action);
            }
        }
        Ok(sh::MenuChoice::Custom(MENU_ZIP)) => {
            let base = if paths.len() == 1 {
                paths[0].file_stem().unwrap_or_default().to_string_lossy().into_owned()
            } else {
                dir.file_name().map_or("Archive".into(), |n| n.to_string_lossy().into_owned())
            };
            let dest = jobs::free_name(dir, &format!("{base}.zip"), false);
            jobs::zip(h as isize, paths.to_vec(), dest);
        }
        Ok(sh::MenuChoice::Custom(MENU_EXTRACT)) => _ = jobs::extract(h as isize, paths.to_vec(), dir.to_path_buf()),
        Ok(sh::MenuChoice::Custom(id)) => {
            if let Some(c) = Command::from_id(id as usize) {
                commands::act(h, c, &Target { dir: here.to_path_buf(), paths: paths.to_vec() });
            }
        }
        Ok(sh::MenuChoice::Dismissed) | Err(_) => {} // nothing ran: the selection stays
        Ok(sh::MenuChoice::Shell) => ops::refresh(h),
    }
}

fn edit_pin(h: HWND, path: &Path, action: pins::Action) {
    if let Err(e) = ui::save_pin(path, action) {
        warn(
            h,
            &tf!("Не удалось сохранить быстрый доступ: {}", "Couldn't save Quick access: {}", ja: "クイック アクセスを保存できませんでした: {}", pt: "Não foi possível salvar o Acesso rápido: {}", zh: "无法保存快速访问：{}", e),
        );
        return;
    }
    ui::nav_refresh_pins();
    let message = pins::changed_msg();
    if message != 0 {
        unsafe {
            PostMessageW(HWND_BROADCAST, message, h as usize, 0);
        }
    }
}

/// A recent folder in the left pane: the shell's menu, with ours on top.
fn recent_menu(h: HWND, path: PathBuf, at: POINT) {
    const ONE: u32 = 0x9020;
    const ALL: u32 = 0x9021;
    let extra = [
        (ONE, t!("Убрать из недавних", "Remove from Recent", pt: "Tirar dos recentes", es: "Quitar de recientes")),
        (ALL, t!("Очистить недавние", "Clear Recent", pt: "Limpar os recentes", es: "Vaciar recientes")),
    ];
    match sh::show(h, std::slice::from_ref(&path), &extra, Some(at)) {
        Ok(sh::MenuChoice::Custom(ONE)) => recents::forget(Some(&path)),
        Ok(sh::MenuChoice::Custom(ALL)) => recents::forget(None),
        Err(_) => recents::forget(Some(&path)), // the folder is gone: no menu for it, and no use in the list
        _ => return,
    }
    ui::nav_refresh_recents();
}

fn nav_menu(h: HWND, path: PathBuf, pinned_row: bool, at: POINT) {
    if sh::is_portable(&path) {
        return;
    }
    let extra = [(MENU_PIN, pins::Action::Unpin.label())];
    match sh::show(h, std::slice::from_ref(&path), if pinned_row { &extra } else { &[] }, pinned_row.then_some(at)) {
        Ok(sh::MenuChoice::Custom(MENU_PIN)) => edit_pin(h, &path, pins::Action::Unpin),
        Ok(_) => ui::nav_refresh(), // e.g. a drive was ejected
        Err(_) if pinned_row => unsafe {
            // The Shell may not have a menu for a disconnected folder. Its shortcut can still be removed.
            let menu = CreatePopupMenu();
            AppendMenuW(menu, MF_STRING, MENU_PIN as usize, w(pins::Action::Unpin.label()).as_ptr());
            let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, 0, h, ptr::null());
            DestroyMenu(menu);
            if picked == MENU_PIN as i32 {
                edit_pin(h, &path, pins::Action::Unpin);
            }
        },
        _ => {}
    }
}

/// A grid row of a folder window: the picture, then two lines of name (the list shows two before it cuts one), so a long
/// name does not run under the icons of the next row.
fn grid_row_height(list: HWND) -> i32 {
    use windows_sys::Win32::Graphics::Gdi::{GetDC, GetTextMetricsW, ReleaseDC, SelectObject, TEXTMETRICW};
    let line = unsafe {
        let dc = GetDC(list);
        let font = SendMessageW(list, WM_GETFONT, 0, 0);
        let old = if font != 0 { SelectObject(dc, font as _) } else { ptr::null_mut() };
        let mut tm: TEXTMETRICW = std::mem::zeroed();
        let ok = GetTextMetricsW(dc, &mut tm) != 0;
        if !old.is_null() {
            SelectObject(dc, old);
        }
        ReleaseDC(list, dc);
        if ok { tm.tmHeight + tm.tmExternalLeading } else { ui::sc(18) }
    };
    THUMB + 2 * line + ui::sc(16)
}

fn cleanup_drive(path: &Path) -> Option<char> {
    use winrust_common::disk_cleanup;
    let drive = disk_cleanup::drive_letter(path)?;
    disk_cleanup::executable()?;
    disk_cleanup::volume_label(drive)?;
    Some(drive)
}

/// The middle of the menu of an empty spot, in a folder and on the desktop: making, pasting, undoing, the consoles.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn create_items(m: HMENU, dir: &Path, at: &commands::Context) {
    let add = |m: HMENU, c: Command, checked: bool| commands::item(m, c, c.allowed(at), checked);
    add(m, Command::NewFolder, false);
    add(m, Command::NewText, false);
    commands::item(m, Command::Paste, sh::can_paste() && Command::Paste.allowed(at), false);
    if ui::has_cut() && sh::clip_get().is_some_and(|(_, cut)| cut) {
        menu::item(
            m,
            Command::Undo.id(),
            "\u{E7A7}",
            t!("Отменить вырезание", "Cancel cut", pt: "Cancelar recorte", es: "Cancelar corte"),
            false,
        );
    } else if let Some(kind) = undo::peek_undo() {
        let lbl = tf!(
            "Отменить: {}",
            "Undo {}",
            pt: "Desfazer: {}",
            es: "Deshacer: {}",
            ops::kind_name(kind)
        );
        menu::item(m, Command::Undo.id(), "\u{E7A7}", &lbl, false);
    } else {
        let undo_lbl = t!("Отменить", "Undo", ja: "元に戻す", pt: "Desfazer", zh: "撤消", es: "Deshacer", de: "Rückgängig", fr: "Annuler", tr: "Geri al", tw: "復原");
        menu::item_off(m, Command::Undo.id(), "\u{E7A7}", undo_lbl);
    }
    if let Some(kind) = undo::peek_redo() {
        let lbl = tf!(
            "Повторить: {}",
            "Redo {}",
            pt: "Refazer: {}",
            es: "Rehacer: {}",
            ops::kind_name(kind)
        );
        menu::item(m, Command::Redo.id(), "\u{E7A6}", &lbl, false);
    }
    let consoles = commands::consoles(dir);
    let editor = (!consoles.is_empty() && code().is_some()).then_some(Command::Code);
    for c in consoles.into_iter().chain(editor) {
        add(m, c, false);
    }
    menu::sep(m);
}

const MENU_DISK: usize = 6;
/// The end of that menu. The disk map's program, if it is installed.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn last_items(m: HMENU, at: &commands::Context) -> Option<PathBuf> {
    let add = |m: HMENU, c: Command, checked: bool| commands::item(m, c, c.allowed(at), checked);
    menu::sep(m);
    add(m, Command::Refresh, false);
    // in its own folder: Program Files\wiztree\wiztree.exe may be the real WizTree (#410)
    let disk =
        env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join(r"winrust-disk\wiztree.exe")).filter(|p| p.is_file());
    if disk.is_some() {
        menu::item(
            m,
            MENU_DISK,
            "\u{EDA2}",
            t!("Занятое место (WinRust Disk)", "Disk usage (WinRust Disk)", ja: "ディスク使用量 (WinRust Disk)", pt: "Uso do disco (WinRust Disk)", zh: "磁盘占用（WinRust Disk）", es: "Uso del disco (WinRust Disk)", de: "Speicherbelegung (WinRust Disk)", fr: "Utilisation du disque (WinRust Disk)", tr: "Disk kullanımı (WinRust Disk)", tw: "磁碟使用量（WinRust Disk）"),
            false,
        );
    }
    add(m, Command::Properties, false);
    disk
}

fn open_disk(disk: Option<PathBuf>, dir: &Path) {
    // wiztree takes the drive letter and asks for admin rights itself
    let drive: String = dir.to_string_lossy().chars().take(2).collect();
    if let Some(exe) = disk {
        let _ = std::process::Command::new(exe).arg(drive).spawn();
    }
}

/// The menu of an empty spot.
unsafe fn bg_menu(h: HWND, at: Option<POINT>) {
    unsafe { if desk() { desk::menu(h, at) } else { window::menu(h, at) } }
}

/// Command line -> (folder to open, file to select there). Understands `/select,"C:\a\b.txt"` (what browsers and other
/// apps pass for "show in folder"), a plain folder, or a plain file path (its folder, file selected).
fn start_target() -> (PathBuf, Option<String>) {
    parse_start_target(env::args().skip(1))
}

fn parse_start_target(args: impl Iterator<Item = String>) -> (PathBuf, Option<String>) {
    let mut explicit_select = false;
    let mut rest: Vec<String> = Vec::new();
    for raw in args.filter(|arg| arg != "--new-window") {
        if !rest.is_empty() {
            let t = raw.trim().trim_matches('"');
            if !t.is_empty() {
                rest.push(t.to_string());
            }
            continue;
        }
        let mut s = raw.trim();
        loop {
            let low = s.to_ascii_lowercase();
            if let Some(after) = low
                .strip_prefix("/n,")
                .or_else(|| low.strip_prefix("/e,"))
                .or_else(|| low.strip_prefix("/separate,"))
                .or_else(|| low.strip_prefix("/reuse,"))
            {
                let cut = s.len() - after.len();
                s = s[cut..].trim_start();
                continue;
            }
            if matches!(low.as_str(), "/n" | "/e" | "/separate" | "/reuse") {
                s = "";
                break;
            }
            if low.starts_with("/select,") || low.starts_with("--select,") || low.starts_with("--select=") {
                explicit_select = true;
                s = s.get(if low.starts_with("/select,") { 8 } else { 9 }..).unwrap_or("").trim_start();
                break;
            }
            if matches!(low.as_str(), "/select" | "--select") {
                explicit_select = true;
                s = "";
                break;
            }
            if let Some(after) = low.strip_prefix("/root,") {
                let cut = s.len() - after.len();
                s = s[cut..].trim_start();
                break;
            }
            break;
        }
        let clean = s.trim_matches('"');
        if !clean.is_empty() {
            rest.push(clean.to_string());
        }
    }
    if rest.is_empty() {
        return (PathBuf::from("C:\\"), None);
    }
    let p = normalize_launch_path(&rest.join(" "));
    if p.as_os_str().is_empty() {
        return (PathBuf::from("C:\\"), None);
    }
    if explicit_select {
        if let (Some(d), Some(name)) = (p.parent(), p.file_name()) {
            return (d.to_path_buf(), Some(name.to_string_lossy().into_owned()));
        }
        return (p, None);
    }
    // a server may take long to answer: the window opens first and finds out by itself
    let server = p.to_string_lossy().starts_with(r"\\");
    match (!server && p.is_file(), p.parent()) {
        (true, Some(d)) => (d.to_path_buf(), p.file_name().map(|n| n.to_string_lossy().into_owned())),
        _ => (p, None),
    }
}

fn normalize_launch_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim().trim_matches('"');
    let without_sep = trimmed.trim_end_matches(['\\', '/']);
    if without_sep.len() == 2 && without_sep.as_bytes()[1] == b':' {
        PathBuf::from(format!("{without_sep}\\"))
    } else if !without_sep.is_empty() {
        PathBuf::from(without_sep)
    } else {
        PathBuf::from(trimmed)
    }
}

/// Selects the row called `name` once the folder is listed.
fn select_row(name: &str) {
    when_listed(Then::Select(name.into()));
}

/// Selects and scrolls to the row called `name` in the current folder; returns its index.
fn select_now(name: &str) -> Option<usize> {
    let (list, i) = ST
        .with_borrow(|st| (st.list, st.rows.iter().position(|r| !r.is_heading() && r.name.eq_ignore_ascii_case(name))));
    let i = i?;
    unsafe {
        let mut it: LVITEMW = std::mem::zeroed();
        it.stateMask = LVIS_SELECTED | LVIS_FOCUSED;
        put(list, LVM_SETITEMSTATE, usize::MAX, &it as *const _ as isize); // the shell selects it alone
        it.state = LVIS_SELECTED | LVIS_FOCUSED;
        put(list, LVM_SETITEMSTATE, i, &it as *const _ as isize);
        put(list, LVM_ENSUREVISIBLE, i, 0);
    }
    Some(i)
}

/// Back / forward along the visited-folder trail.
fn nav(h: HWND, back: bool) {
    let to = ST.with_borrow_mut(|st| if back { st.hist.back() } else { st.hist.forward() });
    if let Some(p) = to {
        go(h, p, true, false);
    }
}

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn put(h: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe { SendMessageW(h, msg, wp, lp) }
}

/// Attach the Shell's shared small icon list, retrying if it was unavailable during startup.
fn ensure_small_icon_list(list: HWND) -> isize {
    let existing = put(list, LVM_GETIMAGELIST, LVSIL_SMALL as usize, 0);
    if existing != 0 {
        return existing;
    }
    let mut info: SHFILEINFOW = unsafe { std::mem::zeroed() };
    let images = unsafe {
        SHGetFileInfoW(
            w("file.txt").as_ptr(),
            0x80,
            &mut info,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_SYSICONINDEX | SHGFI_SMALLICON | SHGFI_USEFILEATTRIBUTES,
        )
    } as isize;
    if images != 0 {
        put(list, LVM_SETIMAGELIST, LVSIL_SMALL as usize, images);
    }
    images
}

fn wstr(p: *const u16) -> String {
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) })
}

pub fn cur_dir() -> PathBuf {
    ST.with_borrow(|st| st.dir.clone())
}

/// Where the window is going: the folder being read, else the one shown.
fn heading() -> PathBuf {
    listing::target().unwrap_or_else(cur_dir)
}

fn own_icon(p: &Path, dir: bool) -> bool {
    !dir && p
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["exe", "lnk", "ico", "url", "scr"].iter().any(|k| e.eq_ignore_ascii_case(k)))
}

static ICON_TX: std::sync::OnceLock<std::sync::mpsc::Sender<(usize, PathBuf)>> = std::sync::OnceLock::new();

thread_local! {
    static OWN_ICONS: RefCell<std::collections::HashMap<PathBuf, (i32, u64)>> = RefCell::default();
    static TYPE_ICONS: RefCell<std::collections::HashMap<(bool, String), i32>> = RefCell::default(); // by extension; emptied with a listing, at most once a minute
}

/// Reads the icons files carry themselves away from the window: a shortcut takes some 10-100 ms (its target is looked up,
/// the antivirus looks too), and a folder of them froze the list while it was drawn.
fn start_icons(main: isize) -> std::sync::mpsc::Sender<(usize, PathBuf)> {
    let (tx, rx) = std::sync::mpsc::channel::<(usize, PathBuf)>();
    let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
    for _ in 0..3 {
        let rx = rx.clone();
        std::thread::spawn(move || {
            sh::init();
            loop {
                // Release the receiver before asking Shell to resolve a potentially slow shortcut.
                let job = rx.lock().unwrap().recv();
                let Ok((era, path)) = job else { break };
                if GEN.pane(era).is_none() {
                    continue;
                }
                let icon = icon_of(&path, false);
                let p = Box::into_raw(Box::new((era, path, icon)));
                if unsafe { PostMessageW(main as HWND, WM_ICON, p as usize, 0) } == 0 {
                    drop(unsafe { Box::from_raw(p) });
                }
            }
        });
    }
    tx
}

/// The icon to draw at once: what is known of the file, else that of its type until the worker has read its own (WM_ICON).
fn icon_now(p: &PathBuf, dir: bool) -> i32 {
    if is_bin(p) {
        return icon_of(p, dir);
    }
    if own_icon(p, dir) {
        let cached = OWN_ICONS.with_borrow(|m| m.get(p).copied());
        if let Some((icon, at)) = cached
            && winrust_common::motion::now().saturating_sub(at) < 30_000
        {
            return icon;
        }
        if let Some(tx) = ICON_TX.get() {
            let _ = tx.send((GEN.get(), p.clone()));
        } else {
            return icon_of(p, dir);
        }
        if let Some((i, _)) = cached {
            return i;
        }
    }
    type_icon_kept(p, dir)
}

#[test]
fn recent_shortcut_icon_is_reused_without_shell_lookup() {
    let path = PathBuf::from(r"C:\Example Files\shortcut.lnk");
    OWN_ICONS.with_borrow_mut(|m| m.insert(path.clone(), (123456, winrust_common::motion::now())));
    assert_eq!(icon_now(&path, false), 123456);
}

/// The blank page Windows shows for a type no program opens.
pub(crate) fn no_program_icon() -> i32 {
    type_icon_kept(Path::new("a.winrust-no-such-type"), false)
}

/// The icon of the file's type, asked once and kept.
pub(crate) fn type_icon_kept(p: &Path, dir: bool) -> i32 {
    let ext =
        if dir { String::new() } else { p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default() };
    TYPE_ICONS.with_borrow_mut(|m| *m.entry((dir, ext)).or_insert_with(|| type_icon(p, dir)))
}

fn type_icon(p: &Path, dir: bool) -> i32 {
    let mut fi: SHFILEINFOW = unsafe { std::mem::zeroed() };
    unsafe {
        SHGetFileInfoW(
            w(&p.to_string_lossy()).as_ptr(),
            if dir { 0x10 } else { 0x80 },
            &mut fi,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_SYSICONINDEX | SHGFI_SMALLICON | SHGFI_USEFILEATTRIBUTES,
        )
    };
    fi.iIcon
}

/// System image-list index. Extension-based (no disk access) except for files that carry their own icon: those take time.
fn icon_of(p: &Path, dir: bool) -> i32 {
    if is_bin(p) {
        use windows_sys::Win32::UI::Shell::{
            SHGSI_SYSICONINDEX, SHGetStockIconInfo, SHSTOCKICONINFO, SIID_RECYCLER, SIID_RECYCLERFULL,
        };
        let mut si: SHSTOCKICONINFO = unsafe { std::mem::zeroed() };
        si.cbSize = size_of::<SHSTOCKICONINFO>() as u32;
        // the stock empty / full bin by what follow_bin last saw; not known yet: empty
        let id = if desk::bin_full() { SIID_RECYCLERFULL } else { SIID_RECYCLER };
        unsafe { SHGetStockIconInfo(id, SHGSI_SYSICONINDEX, &mut si) };
        return si.iSysImageIndex;
    }
    if own_icon(p, dir) {
        let mut fi: SHFILEINFOW = unsafe { std::mem::zeroed() };
        if unsafe {
            SHGetFileInfoW(
                w(&p.to_string_lossy()).as_ptr(),
                0x80,
                &mut fi,
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_SYSICONINDEX | SHGFI_SMALLICON,
            )
        } != 0
        {
            return fi.iIcon;
        }
    }
    type_icon(p, dir)
}

/// The tabs are painted by the chrome window from State.tabs: "setting a tab's text" is just a repaint.
fn tab_text(tab: HWND, _i: usize, _text: &str, _insert: bool) {
    if !tab.is_null() {
        unsafe { InvalidateRect(tab, ptr::null(), 0) };
    }
}

/// How long each step of opening RX_DIR takes. By hand.
#[cfg(test)]
#[test]
#[ignore]
fn folder_times() {
    use std::time::Instant;
    sh::init();
    let d = PathBuf::from(env::var_os("RX_DIR").unwrap());
    for round in 0..2 {
        let t = Instant::now();
        let rows = listing::read(&d).unwrap().rows;
        println!("round {round}: {} rows {:?}", rows.len(), t.elapsed());
        let all = Instant::now();
        for r in &rows {
            let t = Instant::now();
            icon_of(&r.path(&d), r.is_dir());
            if t.elapsed().as_millis() >= 5 {
                println!("  icon {} {:?}", r.name, t.elapsed());
            }
        }
        println!("  icons {:?}", all.elapsed());
        let t = Instant::now();
        for r in &rows {
            let _ = (type_text(&r.name, r.is_dir()), ui::friendly_date(r.time), size_text(r.size));
        }
        println!("  texts {:?}", t.elapsed());
    }
    // what drawing a screen of rows costs
    unsafe {
        use windows_sys::Win32::Graphics::Gdi::*;
        let screen = GetDC(ptr::null_mut());
        let (dc, bmp) = (CreateCompatibleDC(screen), CreateCompatibleBitmap(screen, 1600, 1200));
        SelectObject(dc, bmp as _);
        SelectObject(dc, ui::font(14, 400, "Segoe UI") as _);
        for round in 0..3 {
            let t = Instant::now();
            for i in 0..30 {
                for c in 0..4 {
                    ui::text(
                        dc,
                        &format!("um nome de arquivo {i} {c}"),
                        RECT { left: c * 400, top: i * 36, right: c * 400 + 390, bottom: i * 36 + 36 },
                        0xFFFFFF,
                        DT_LEFT,
                    );
                }
            }
            let a = t.elapsed();
            let t = Instant::now();
            for i in 0..30 {
                ui::fill(dc, RECT { left: 6, top: i * 36, right: 1500, bottom: i * 36 + 34 }, 0x303030, 10);
            }
            println!("round {round}: 30 rows of text {a:?}, 30 pills {:?}", t.elapsed());
        }
        DeleteDC(dc);
        DeleteObject(bmp as _);
        ReleaseDC(ptr::null_mut(), screen);
    }
}

#[cfg(test)]
#[test]
fn missing_small_icon_list_is_restored() {
    unsafe {
        sh::init();
        InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        });
        let inst = GetModuleHandleW(ptr::null());
        let parent = CreateWindowExW(
            0,
            w("STATIC").as_ptr(),
            ptr::null(),
            WS_OVERLAPPED,
            0,
            0,
            800,
            600,
            ptr::null_mut(),
            ptr::null_mut(),
            inst,
            ptr::null(),
        );
        let list = CreateWindowExW(
            0,
            w("SysListView32").as_ptr(),
            ptr::null(),
            WS_CHILD | LVS_REPORT | LVS_OWNERDATA | LVS_SHAREIMAGELISTS,
            0,
            0,
            800,
            600,
            parent,
            ptr::null_mut(),
            inst,
            ptr::null(),
        );
        assert!(!list.is_null());
        assert_eq!(put(list, LVM_GETIMAGELIST, LVSIL_SMALL as usize, 0), 0);
        // the Shell may have none yet while other threads ask it too: the window tries again, so does this
        let system = (0..40)
            .map(|n| {
                std::thread::sleep(std::time::Duration::from_millis(if n == 0 { 0 } else { 50 }));
                ensure_small_icon_list(list)
            })
            .find(|&l| l != 0)
            .unwrap_or(0);
        assert_ne!(system, 0);
        assert_eq!(put(list, LVM_GETIMAGELIST, LVSIL_SMALL as usize, 0), system);
        ui::row_height(list, true);
        assert_eq!(ensure_small_icon_list(list), system);
        let index = type_icon(Path::new("test.txt"), false);
        let icon = ImageList_GetIcon(system as _, index, ILD_NORMAL);
        assert!(!icon.is_null());
        DestroyIcon(icon);
        DestroyWindow(parent);
    }
}

/// A repeatable native-list microbenchmark, run explicitly with `--ignored --nocapture`.
/// This does not measure mouse input, painting, thumbnails, or end-to-end frame latency.
#[cfg(test)]
#[test]
#[ignore]
fn selection_times() {
    use std::time::Instant;
    unsafe {
        InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        });
        let inst = GetModuleHandleW(ptr::null());
        let parent = CreateWindowExW(
            0,
            w("STATIC").as_ptr(),
            ptr::null(),
            WS_OVERLAPPED,
            0,
            0,
            800,
            600,
            ptr::null_mut(),
            ptr::null_mut(),
            inst,
            ptr::null(),
        );
        assert!(!parent.is_null());
        let list = CreateWindowExW(
            0,
            w("SysListView32").as_ptr(),
            ptr::null(),
            WS_CHILD | LVS_REPORT | LVS_OWNERDATA,
            0,
            0,
            800,
            600,
            parent,
            ptr::null_mut(),
            inst,
            ptr::null(),
        );
        assert!(!list.is_null());
        for n in [1_000usize, 5_000, 10_000] {
            ST.with_borrow_mut(|st| {
                st.list = list;
                st.dir = PathBuf::from(r"C:\fixture");
                st.rows = (0..n).map(|i| Row::entry(false, format!("item-{i}.txt"))).collect();
            });
            put(list, LVM_SETITEMCOUNT, n, 0);
            let mut item = LVITEMW { stateMask: LVIS_SELECTED, state: LVIS_SELECTED, ..Default::default() };
            let t = Instant::now();
            put(list, LVM_SETITEMSTATE, usize::MAX, &item as *const _ as isize);
            let select = t.elapsed();
            let t = Instant::now();
            let (_, _, paths) = selected();
            let collect = t.elapsed();
            assert_eq!(paths.len(), n);
            println!("{n} items: native select-all {select:?}, collect selected paths {collect:?}");
            item.state = 0;
            put(list, LVM_SETITEMSTATE, usize::MAX, &item as *const _ as isize);
        }
        ST.with_borrow_mut(|st| {
            st.list = ptr::null_mut();
            st.rows.clear();
        });
        DestroyWindow(parent);
    }
}

#[cfg(test)]
#[test]
fn drive_grid_geometry() {
    unsafe {
        InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        });
        let inst = GetModuleHandleW(ptr::null());
        let parent = CreateWindowExW(
            0,
            w("STATIC").as_ptr(),
            ptr::null(),
            WS_OVERLAPPED,
            0,
            0,
            1000,
            600,
            ptr::null_mut(),
            ptr::null_mut(),
            inst,
            ptr::null(),
        );
        assert!(!parent.is_null());
        let list = CreateWindowExW(
            0,
            w("SysListView32").as_ptr(),
            ptr::null(),
            WS_CHILD | LVS_ICON | LVS_OWNERDATA | LVS_SHAREIMAGELISTS, // shared: the test frees the images itself, once
            0,
            0,
            1000,
            600,
            parent,
            ptr::null_mut(),
            inst,
            ptr::null(),
        );
        assert!(!list.is_null());
        let images = ImageList_Create(THUMB, THUMB, ILC_COLOR32, 1, 1);
        put(list, LVM_SETIMAGELIST, LVSIL_NORMAL as usize, images as isize);
        put(list, LVM_SETICONSPACING, 0, ((ui::sc(144) as isize) << 16) | ui::sc(320) as isize);
        put(list, LVM_SETITEMCOUNT, 3, 0);
        for i in 0..3 {
            let mut r = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
            assert_ne!(put(list, LVM_GETITEMRECT, i, &mut r as *mut _ as isize), 0);
            let x = r.left + ui::sc(8);
            let mut hit =
                LVHITTESTINFO { pt: POINT { x: x + ui::sc(152), y: r.top + ui::sc(65) }, ..std::mem::zeroed() };
            let h = put(list, LVM_HITTEST, 0, &mut hit as *mut _ as isize);
            assert_eq!(h, i as isize);
            for (dx, dy) in [(12, 12), (290, 12), (12, 95), (290, 95)] {
                let mut hit =
                    LVHITTESTINFO { pt: POINT { x: x + ui::sc(dx), y: r.top + ui::sc(dy) }, ..std::mem::zeroed() };
                assert_eq!(
                    put(list, LVM_HITTEST, 0, &mut hit as *mut _ as isize),
                    i as isize,
                    "card {i}, point {dx},{dy}"
                );
            }
        }
        DestroyWindow(parent);
        ImageList_Destroy(images);
    }
}

/// Measures Shell image requests, not the thumbnail queue or UI repaint latency.
#[cfg(test)]
#[test]
#[ignore]
fn thumbnail_times() {
    use std::time::Instant;
    let dir = PathBuf::from(env::var_os("RX_DIR").expect("set RX_DIR to a synthetic image folder"));
    let mut paths: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("bmp")))
        .collect();
    paths.sort();
    assert!(!paths.is_empty());
    let load = |items: &[PathBuf]| -> usize {
        items
            .iter()
            .filter(|p| {
                if let Some(bmp) = sh::image(p, THUMB) {
                    unsafe {
                        windows_sys::Win32::Graphics::Gdi::DeleteObject(bmp as _);
                    }
                    true
                } else {
                    false
                }
            })
            .count()
    };
    for round in 0..3 {
        let t = Instant::now();
        let n = load(&paths);
        let single = t.elapsed();
        let t = Instant::now();
        let mid = paths.len() / 2;
        let total = std::thread::scope(|s| {
            let other = s.spawn(|| load(&paths[..mid]));
            load(&paths[mid..]) + other.join().unwrap()
        });
        let two = t.elapsed();
        println!("round {round}: {n} images, one worker {single:?}, two workers {two:?}");
        assert_eq!(n, paths.len());
        assert_eq!(total, paths.len());
    }
}

#[cfg(test)]
#[test]
fn this_pc_addresses_and_navigation_stay_in_the_supported_drive_view() {
    for alias in [
        THIS_PC,
        "SHELL:mycomputerfolder",
        "::{20d04fe0-3aea-1069-a2d8-08002b30309d}",
        "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
    ] {
        assert!(is_this_pc_address(alias));
    }
    for other in ["shell:ControlPanelFolder", "shell:RecycleBinFolder", "shell:MyComputerFolder\\", r"C:\"] {
        assert!(!is_this_pc_address(other));
    }
    assert_eq!(up_target(Path::new(r"C:\")), Some(THIS_PC.into()));
    assert_eq!(up_target(Path::new(THIS_PC)), None);
}

fn showing_drives() -> bool {
    ST.with_borrow(State::drives)
}

fn drive_at(i: isize) -> Option<PathBuf> {
    ST.with_borrow(|st| usize::try_from(i).ok().and_then(|i| st.rows.get(i)).map(|r| PathBuf::from(&r.name)))
}

/// Opens `\\server\share`, asking for a login when needed. Blocks while the server answers.
fn net_connect(h: HWND, unc: &std::path::Path) -> bool {
    use windows_sys::Win32::NetworkManagement::WNet::{
        CONNECT_INTERACTIVE, CONNECT_TEMPORARY, NETRESOURCEW, RESOURCETYPE_DISK, WNetAddConnection3W,
    };
    let mut name = w(&unc.to_string_lossy());
    let mut rn: NETRESOURCEW = unsafe { std::mem::zeroed() };
    rn.dwType = RESOURCETYPE_DISK;
    rn.lpRemoteName = name.as_mut_ptr();
    unsafe { WNetAddConnection3W(h as _, &rn, ptr::null(), ptr::null(), CONNECT_INTERACTIVE | CONNECT_TEMPORARY) == 0 }
}

/// The system "Map network drive" dialog; the left pane lists the new drive afterwards.
fn map_drive_dialog(h: HWND) {
    use windows_sys::Win32::NetworkManagement::WNet::{CONNECTDLGSTRUCTW, WNetConnectionDialog1W};
    let mut d: CONNECTDLGSTRUCTW = unsafe { std::mem::zeroed() };
    d.cbStructure = std::mem::size_of::<CONNECTDLGSTRUCTW>() as u32;
    d.hwndOwner = h as _;
    if unsafe { WNetConnectionDialog1W(&mut d) } == 0 {
        ui::nav_init(ui::nav_wnd());
        ui::nav_dirty();
    }
}

fn changed_at(dir: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(dir).and_then(|m| m.modified()).ok()
}

/// Under a drag, an open menu or a name box: rows that move now would put the action on another file.
fn hands_on() -> bool {
    let list = ST.with_borrow(|st| st.list);
    desk::dragging()
        || unsafe { !GetCapture().is_null() }
        || unsafe { IsWindowVisible(FindWindowW(w("#32768").as_ptr(), ptr::null())) } != 0
        || put(list, LVM_GETEDITCONTROL, 0, 0) != 0
}

/// Goes to `dir`: the list and the active tab show it once it is read, until then they stay as they are. An unreadable one
/// (access denied, gone) changes nothing.
/// Never call with ST borrowed: the list sends GETDISPINFO back into the window proc.
fn load(h: HWND, dir: PathBuf) {
    go(h, dir, false, false);
}

/// `trail`: a step along the back / forward trail. `login`: typed by hand, a server may ask for a password.
fn go(h: HWND, dir: PathBuf, trail: bool, login: bool) {
    if !trail {
        ST.with_borrow_mut(|st| st.hist.settle(&st.dir)); // a step back that was still being read is off
    }
    if !listing::on_window_thread(&dir) {
        return listing::ask(h, dir, trail, login);
    }
    listing::forget(h);
    match listing::read(&dir) {
        Ok(l) => show(h, dir, l, trail),
        Err(e) => refused(h, &dir, &e),
    }
}

/// WM_LISTED: a folder was read.
fn listed(h: HWND, id: usize, got: std::io::Result<Listing>) {
    let Some(pane) = listing::wanted(id) else { return };
    let _at = panes::enter(pane);
    if !listing::leaving() && hands_on() {
        return listing::hold(h, id, got);
    }
    let Some(read) = listing::landed(h, id) else { return };
    match got {
        Ok(l) => show(h, read.dir.clone(), l, read.trail),
        Err(e) => return refused(h, &read.dir, &e),
    }
    if read.again {
        listing::ask(h, read.dir, false, false);
    }
    when_listed(read.then);
}

fn refused(h: HWND, dir: &Path, e: &std::io::Error) {
    if *dir == cur_dir() {
        return;
    }
    // a file, given by its path: shown in its folder
    if e.kind() == std::io::ErrorKind::NotADirectory
        && let (Some(folder), Some(name)) = (dir.parent(), dir.file_name())
    {
        load(h, folder.to_path_buf());
        return select_row(&name.to_string_lossy());
    }
    stay(h);
    let text = tf!("Не удалось открыть «{}»: {}", "Could not open \u{201C}{}\u{201D}: {}", pt: "Não foi possível abrir \u{201C}{}\u{201D}: {}", es: "No se pudo abrir «{}»: {}", de: "„{}“ konnte nicht geöffnet werden: {}", fr: "Impossible d’ouvrir « {} » : {}", label(dir), e);
    unsafe { ui::toast(h, text) };
}

/// Gives up going elsewhere: the tab, the trail and the address are again those of the folder shown.
fn stay(h: HWND) {
    give_up(h);
    show_address();
}

/// The address box says where the focused pane is.
fn show_address() {
    if panes::focused() {
        let edit = ST.with_borrow(|st| st.edit);
        unsafe { SetWindowTextW(edit, w(&address_text(&cur_dir())).as_ptr()) };
    }
}

/// `stay` that leaves the address box alone.
fn give_up(h: HWND) {
    listing::forget(h);
    if cur_dir().as_os_str().is_empty() && !desk() {
        return load(h, HOME.into()); // the window has just opened: there is no folder to stay in
    }
    let tab = ST.with_borrow_mut(|st| {
        st.hist.settle(&st.dir);
        if st.tabs.get(st.active).is_some_and(|t| *t != st.dir) {
            match st.tabs.iter().position(|t| *t == st.dir) {
                Some(i) => st.active = i,
                None => st.tabs[st.active] = st.dir.clone(),
            }
        }
        st.tab
    });
    tab_text(tab, 0, "", false);
}

/// Puts a folder that was read into the pane.
fn show(h: HWND, dir: PathBuf, l: Listing, trail: bool) {
    if desk() { desk::show(dir, l) } else { window::show(h, dir, l, trail) }
}

/// The pane the code is in shows `dir` from now on. Its list, which has to be told, and how many rows it has.
fn take_in(dir: PathBuf, place: Place, rows: Vec<Row>, trail: bool) -> (HWND, usize) {
    ST.with_borrow_mut(|st| {
        if let Some(t) = st.tabs.get_mut(st.active) {
            *t = dir.clone();
        }
        st.dir = dir.clone();
        st.place = place;
        st.rows = rows;
        if !trail {
            st.hist.visit(dir);
        }
        (st.list, st.rows.len())
    })
}

/// (paths of the selected rows, path of the focused one)
type Marks = (std::collections::HashSet<PathBuf>, Option<PathBuf>);

fn marked() -> Marks {
    let (list, _, paths) = selected();
    let i = put(list, LVM_GETNEXTITEM, usize::MAX, LVNI_FOCUSED as isize);
    let focus = ST.with_borrow(|st| {
        let row = usize::try_from(i).ok().and_then(|i| st.rows.get(i)).filter(|r| !r.is_heading());
        row.map(|r| r.path(&st.dir))
    });
    (paths.into_iter().collect(), focus)
}

/// The list keeps the selection by position: when the rows move it would be of other files.
fn unmark(list: HWND) {
    let mut none: LVITEMW = unsafe { std::mem::zeroed() };
    none.stateMask = LVIS_SELECTED | LVIS_FOCUSED;
    put(list, LVM_SETITEMSTATE, usize::MAX, &none as *const _ as isize);
}

fn mark(list: HWND, (paths, focus): Marks) {
    if paths.is_empty() && focus.is_none() {
        return;
    }
    let states: Vec<(usize, u32)> = ST.with_borrow(|st| {
        let state = |r: &Row| {
            let p = r.path(&st.dir);
            (if paths.contains(&p) { LVIS_SELECTED } else { 0 })
                | if focus.as_ref() == Some(&p) { LVIS_FOCUSED } else { 0 }
        };
        let rows = st.rows.iter().enumerate().filter(|(_, r)| !r.is_heading());
        rows.map(|(i, r)| (i, state(r))).filter(|x| x.1 != 0).collect()
    });
    for (i, state) in states {
        let mut item: LVITEMW = unsafe { std::mem::zeroed() };
        (item.stateMask, item.state) = (state, state);
        put(list, LVM_SETITEMSTATE, i, &item as *const _ as isize);
    }
}

/// Asks the rust-search service of drive `d` (see plugins/rust-search): terms in, one path per line out.
/// None = no service for that drive or no access (its pipe is admin-only unless started with --allow).
fn ask(d: char, q: &str) -> Option<String> {
    winrust_common::search::ask(d, q)?.ok()
}

/// Fills the list with search hits from every drive's service. Rows hold absolute paths, so joining them
/// onto the current dir still yields the right file. Blocks the UI for the duration of the query (fast).
/// Never call with ST borrowed.
fn search(h: HWND, q: &str) {
    if listing::pending() {
        give_up(h); // what was being read would take the place of the hits
    }
    let mut rows = vec![];
    let mut more = String::new();
    let mut indexed = false; // some drive had a rust-search service
    for d in 'A'..='Z' {
        let Some(reply) = ask(d, q) else { continue };
        indexed = true;
        for line in reply.lines() {
            if line.starts_with("... ") {
                more = format!(", {}", line.trim_start_matches("... "));
                continue;
            }
            let m = fs::metadata(line).ok();
            rows.push(Row::of(line.to_string(), m.as_ref()));
        }
    }
    if !indexed {
        // no rust-search installed: look through the current folder and below instead
        let (local, cut, flipped) = local_search(
            &if here().is_pc() { env::var_os("USERPROFILE").unwrap_or_default().into() } else { cur_dir() },
            q,
        );
        if flipped {
            more = tf!(" для «{}»", " for \u{201C}{}\u{201D}", ja: "「{}」として", pt: " para \u{201C}{}\u{201D}", zh: "（按「{}」）", es: " para «{}»", de: " für „{}“", fr: " pour « {} »", tr: "  “{}” için", flip_layout(q));
        } // typed in the wrong layout: shown what was meant
        rows = local;
        if cut {
            more += t!(", остановлено: уточните запрос", ", stopped early: narrow the search", ja: "、中断: 検索範囲を狭めてください", pt: ", interrompido: refine a pesquisa", zh: "，已提前停止：请缩小搜索范围", es: ", se detuvo antes: afina la búsqueda", de: ", vorzeitig beendet: Suche eingrenzen", fr: ", arrêtée prématurément : affinez la recherche", tr: " , erken durduruldu: aramayı daralt");
        }
    }
    let n = rows.len();
    let where_ = if indexed {
        ""
    } else {
        t!(" в этой папке", " in this folder", ja: "（このフォルダー内）", pt: " nesta pasta", zh: "（仅此文件夹）", es: " en esta carpeta", de: " in diesem Ordner", fr: " dans ce dossier", tr: "  bu klasörde")
    };
    let title = if n == 0 {
        tf!("поиск: {} - ничего не найдено{}{}", "search: {} - nothing{}{}", ja: "検索: {} - 見つかりません{}{}", pt: "pesquisa: {} - nada encontrado{}{}", zh: "搜索：{} - 无结果{}{}", es: "búsqueda: {} - nada{}{}", de: "Suche: {} - nichts gefunden{}{}", fr: "recherche : {} — aucun résultat{}{}", tr: "arama: {} - sonuç yok{}{}", q, where_, "")
    } else {
        tf!("поиск: {} - совпадений: {}{}{}", "search: {} - {} hits{}{}", ja: "検索: {} - {} 件{}{}", pt: "pesquisa: {} - {} resultados{}{}", zh: "搜索：{} - {} 个结果{}{}", es: "búsqueda: {} - {} resultados{}{}", de: "Suche: {} - {} Treffer{}{}", fr: "recherche : {} — {} résultats{}{}", tr: "arama: {} - {} sonuç{}{}", q, n, where_, more)
    };
    home::show(false);
    ui::set_search(Some(q.to_string()));
    unsafe { SetWindowTextW(h, w(&title).as_ptr()) };
    let list = ST.with_borrow_mut(|st| {
        st.rows = rows;
        st.list
    });
    window::list_view(list, false);
    reset_thumbs();
    put(list, LVM_DELETEALLITEMS, 0, 0);
    put(list, LVM_SETITEMCOUNT, n, 0);
}

/// The same keys typed in the other layout (QWERTY <-> ЙЦУКЕН): "сфкпщ" -> "cargo", "ljrevtyns" -> "документы".
fn flip_layout(q: &str) -> String {
    let en: Vec<char> = "qwertyuiop[]asdfghjkl;'zxcvbnm,.`QWERTYUIOP{}ASDFGHJKL:\"ZXCVBNM<>~".chars().collect();
    let ru: Vec<char> = "йцукенгшщзхъфывапролджэячсмитьбюёЙЦУКЕНГШЩЗХЪФЫВАПРОЛДЖЭЯЧСМИТЬБЮЁ".chars().collect();
    q.chars()
        .map(|c| {
            en.iter()
                .position(|&x| x == c)
                .map(|i| ru[i])
                .or_else(|| ru.iter().position(|&x| x == c).map(|i| en[i]))
                .unwrap_or(c)
        })
        .collect()
}

/// Files and folders under `dir` whose name contains `q` (any case), as rows with absolute names. Walks breadth-first and
/// stops after LOCAL_MAX hits or LOCAL_MS so a search from C:\ cannot hang the window. The same walk also matches `q` typed
/// in the other keyboard layout; those hits are used only when `q` itself found nothing.
/// Returns (rows, stopped early, rows are for the other layout).
/// shortcut: blocks the UI while it walks (up to LOCAL_MS); move to a thread if deeper searches are wanted.
fn local_search(dir: &Path, q: &str) -> (Vec<Row>, bool, bool) {
    const LOCAL_MAX: usize = 500;
    const LOCAL_MS: u128 = 1500;
    let (q, t0) = (q.to_lowercase(), std::time::Instant::now());
    let alt = flip_layout(&q);
    let (mut out, mut other, mut queue) = (vec![], vec![], std::collections::VecDeque::from([dir.to_path_buf()]));
    let mut cut = false;
    'walk: while let Some(d) = queue.pop_front() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            if out.len() >= LOCAL_MAX || t0.elapsed().as_millis() > LOCAL_MS {
                cut = true;
                break 'walk;
            }
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() && !ft.is_symlink() {
                queue.push_back(e.path());
            } // no junction loops
            let name = e.file_name().to_string_lossy().to_lowercase();
            let hit =
                |v: &mut Vec<Row>| v.push(Row::of(e.path().to_string_lossy().into_owned(), e.metadata().ok().as_ref()));
            if name.contains(&q) {
                hit(&mut out);
            } else if alt != q && other.len() < LOCAL_MAX && name.contains(&alt) {
                hit(&mut other);
            }
        }
    }
    if out.is_empty() && !other.is_empty() { (other, cut, true) } else { (out, cut, false) }
}

/// Drops all thumbnails and invalidates in-flight ones; call whenever the rows are replaced.
fn reset_thumbs() {
    // asking Windows again costs milliseconds a type while the list is drawn, and a type's program hardly ever changes
    thread_local! { static ASKED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
    let now = winrust_common::motion::now();
    if now.saturating_sub(ASKED.get()) > 60_000 {
        ASKED.set(now);
        TYPE_ICONS.with_borrow_mut(|m| m.clear());
    }
    GEN.renew();
    // a row drawn before this line asked in the old era: it has to ask again
    let himl = ST.with_borrow_mut(|st| {
        st.rows.iter_mut().for_each(|r| r.icon = -1);
        st.himl
    });
    unsafe { ImageList_Remove(himl as _, -1) };
}

/// Bytes under `p`, not following junctions or symlinks (they point elsewhere, often back up the tree); stops when `stale`.
fn tree_size(p: &std::path::Path, stale: &dyn Fn() -> bool) -> u64 {
    let Ok(rd) = fs::read_dir(p) else { return 0 };
    let mut n = 0;
    for e in rd.flatten() {
        if stale() {
            return n;
        }
        let Ok(m) = e.metadata() else { continue };
        if m.is_symlink() {
            continue;
        } // a junction too; a OneDrive folder is also a reparse point, but no link
        n += if m.is_dir() { tree_size(&e.path(), stale) } else { m.len() };
    }
    n
}

/// Fills the Size column of the folders that have none yet in the background, one folder at a time; a new listing stops it.
/// shortcut: walks with read_dir (no MFT, no cache); a drive root or spinning HDD is skipped so navigating folders
/// does not saturate mechanical disks with recursive seeks.
fn folder_sizes(h: HWND) {
    let (dir, names) = ST.with_borrow(|st| {
        let new = st.rows.iter().filter(|r| r.is_dir() && r.size == 0);
        (st.dir.clone(), new.map(|r| r.name.clone()).collect::<Vec<_>>())
    });
    if dir.parent().is_none() || names.is_empty() || jobs::seek_penalty(&dir) {
        return;
    }
    static DIRSIZE_TX: std::sync::OnceLock<std::sync::mpsc::Sender<(usize, usize, PathBuf, Vec<String>)>> =
        std::sync::OnceLock::new();
    let tx = DIRSIZE_TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<(usize, usize, PathBuf, Vec<String>)>();
        std::thread::spawn(move || {
            for (era, hw, dir, names) in rx {
                let stale = || GEN.pane(era).is_none();
                if stale() {
                    continue;
                }
                for name in names {
                    if stale() {
                        break;
                    }
                    let n = tree_size(&dir.join(&name), &stale);
                    if stale() {
                        break;
                    }
                    unsafe {
                        PostMessageW(hw as HWND, WM_DIRSIZE, Box::into_raw(Box::new((era, name, n))) as usize, 0)
                    };
                }
            }
        });
        tx
    });
    let _ = tx.send((GEN.get(), h as usize, dir, names));
}

/// Reads the folder shown again; on the way to another one, that one: it may have changed after its files were read.
fn reload(h: HWND) {
    if !listing::again() {
        load(h, cur_dir());
    }
}

/// Puts the rows on the screen in the order just picked, which both panes share.
fn sort_again(h: HWND) {
    if showing_drives() {
        return;
    }
    let kept = marked();
    let (list, n) = ST.with_borrow_mut(|st| {
        st.rows.retain(|r| !r.is_heading());
        sort_rows(&mut st.rows, SORT_COL.load(Relaxed), SORT_ASC.load(Relaxed));
        add_headers(&mut st.rows);
        st.rows.iter_mut().for_each(|r| r.thumb = -2); // rows moved: thumbnails are asked for again
        (st.list, st.rows.len())
    });
    unmark(list);
    mark(list, kept);
    reset_thumbs();
    put(list, LVM_REDRAWITEMS, 0, n as isize - 1);
    if !ui::searching() {
        folder_sizes(h); // the new era stopped the count
    }
    unsafe { InvalidateRect(put(list, LVM_GETHEADER, 0, 0) as HWND, ptr::null(), 0) }; // its arrow
}

/// Whether `selected` has files, without putting their paths together.
fn any_selected() -> bool {
    ST.with_borrow(|st| {
        let next = |i: usize| usize::try_from(put(st.list, LVM_GETNEXTITEM, i, LVNI_SELECTED as isize)).ok();
        let mut picked = std::iter::successors(next(usize::MAX), |&i| next(i)).map_while(|i| st.rows.get(i));
        picked.any(|r| r.is_file_item())
    })
}

/// (list, current dir, full paths of the selected rows)
fn selected() -> (HWND, PathBuf, Vec<PathBuf>) {
    ST.with_borrow(|st| {
        let (mut sel, mut i) = (vec![], -1isize);
        loop {
            i = put(st.list, LVM_GETNEXTITEM, i as usize, LVNI_SELECTED as isize);
            let Some(r) = usize::try_from(i).ok().and_then(|i| st.rows.get(i)) else { break };
            if r.is_file_item() {
                sel.push(r.path(&st.dir));
            }
        }
        (st.list, st.dir.clone(), sel)
    })
}

fn col(list: HWND, i: i32, text: &str, width: i32, right: bool) {
    let mut t = w(text);
    let mut c: LVCOLUMNW = unsafe { std::mem::zeroed() };
    c.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_FMT;
    c.pszText = t.as_mut_ptr();
    c.cx = width;
    c.fmt = if right { LVCFMT_RIGHT } else { LVCFMT_LEFT };
    put(list, LVM_INSERTCOLUMNW, i as usize, &c as *const _ as isize);
}

/// Opens a new tab on the current folder, or on the one being read.
fn tab_new() {
    let dir = heading();
    let tab = ST.with_borrow_mut(|st| {
        if let Some(t) = st.tabs.get_mut(st.active) {
            *t = dir.clone();
        }
        st.tabs.push(dir);
        st.active = st.tabs.len() - 1;
        st.tab
    });
    tab_text(tab, 0, "", true);
}

/// Opens `dir` in a new tab, staying on the current one (middle click on a folder row).
fn tab_open(dir: PathBuf) {
    let tab = ST.with_borrow_mut(|st| {
        st.tabs.push(dir);
        st.tab
    });
    tab_text(tab, 0, "", true); // insert: the bar repaints with the new tab, the listing stays
}

fn tab_select(h: HWND, i: usize) {
    let dir = ST.with_borrow_mut(|st| {
        st.active = i;
        st.tabs[i].clone()
    });
    load(h, dir);
}

fn tab_close(h: HWND) {
    let (count, active) = ST.with_borrow(|st| (st.tabs.len(), st.active));
    if count == 1 && panes::now() == panes::SECOND {
        unsafe { strip::toggle(h) }; // its last tab closes the second pane, not the window
    } else if count == 1 {
        unsafe { SendMessageW(h, WM_CLOSE, 0, 0) };
    } else {
        tab_close_at(h, active);
    }
}

/// Closes tab `i` (the last one stays). The listing changes only when the active tab was the one closed.
fn tab_close_at(h: HWND, i: usize) {
    let (tab, was_active) = ST.with_borrow_mut(|st| {
        if st.tabs.len() < 2 || i >= st.tabs.len() {
            return (st.tab, None);
        }
        st.tabs.remove(i);
        let before = st.active;
        st.active = if i < before { before - 1 } else { before.min(st.tabs.len() - 1) };
        (st.tab, Some(i == before))
    });
    match was_active {
        Some(true) => {
            let a = ST.with_borrow(|st| st.active);
            tab_select(h, a);
        }
        Some(false) => tab_text(tab, 0, "", false),
        None => {}
    }
}

/// Reorders tab `from` to slot `to` while preserving which tab is active (#1153).
fn tab_reorder(h: HWND, from: usize, to: usize) {
    let tab = ST.with_borrow_mut(|st| {
        if from >= st.tabs.len() || to >= st.tabs.len() || from == to {
            return None;
        }
        let item = st.tabs.remove(from);
        st.tabs.insert(to, item);
        st.active = if st.active == from {
            to
        } else if from < st.active && st.active <= to {
            st.active - 1
        } else if to <= st.active && st.active < from {
            st.active + 1
        } else {
            st.active
        };
        Some(st.tab)
    });
    if let Some(tab) = tab {
        ui::other_tabs();
        tab_text(tab, 0, "", false);
        unsafe { InvalidateRect(h, ptr::null(), 0) };
    }
}

/// Tears tab `i` off into a new rust-explorer window and closes the tab here (#1153).
fn tab_tear(h: HWND, i: usize) {
    let dir = ST.with_borrow(|st| (st.tabs.len() > 1).then(|| st.tabs.get(i).cloned()).flatten());
    let Some(dir) = dir else { return };
    if let Ok(exe) = std::env::current_exe()
        && std::process::Command::new(exe).arg(&dir).spawn().is_ok()
    {
        tab_close_at(h, i);
    }
}

fn toggle_view(h: HWND) {
    if showing_drives() {
        return;
    }
    let (list, on) = ST.with_borrow_mut(|st| {
        st.thumbs = !st.thumbs;
        (st.list, st.thumbs)
    });
    THUMBS[panes::now()].store(on, Relaxed);
    ui::row_height(list, !on);
    put(list, LVM_SETVIEW, if on { LV_VIEW_ICON } else { LV_VIEW_DETAILS } as usize, 0);
    reload(h);
}

/// Address box in search mode: empty, a grey hint says what typing does (a "?" in front still works, for those used to it).
fn search_focus() {
    let edit = ST.with_borrow(|st| st.edit);
    ui::set_asking(true);
    let hint = w(
        t!("Поиск файлов на всех дисках", "Search files on every drive", ja: "すべてのドライブのファイルを検索", pt: "Pesquisar arquivos em todas as unidades", zh: "在所有驱动器中搜索文件", es: "Buscar archivos en todas las unidades", fr: "Rechercher des fichiers sur tous les lecteurs"),
    );
    unsafe {
        SetWindowTextW(edit, w("").as_ptr());
        SendMessageW(edit, 0x1501, 1, hint.as_ptr() as isize); // EM_SETCUEBANNER, shown while focused too
        SetFocus(edit);
    }
    ui::set_asking(true); // SetFocus ran the focus handlers; the box is still taking a search
    unsafe { InvalidateRect(ST.with_borrow(|st| st.tab), ptr::null(), 0) }; // the pill's magnifier
}

/// Shell integration through COM (windows crate): file operations, context menu, drag and drop.
mod sh {
    use std::{cell::RefCell, ffi::c_void, os::windows::ffi::OsStrExt, path::PathBuf};
    use windows::{
        Win32::{
            Foundation::*,
            System::{
                Com::*,
                DataExchange::{IsClipboardFormatAvailable, RegisterClipboardFormatW},
                Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
                Ole::*,
                SystemServices::MODIFIERKEYS_FLAGS,
            },
            UI::{
                Shell::{Common::ITEMIDLIST, *},
                WindowsAndMessaging::*,
            },
        },
        core::*,
    };

    #[derive(Clone, Copy)]
    pub enum Op {
        Copy,
        Move,
        Delete,
        Erase,
    } // Delete: into the bin. Erase: for good, the shell asks first

    /// [user Desktop, public Desktop] (the user one may be redirected, e.g. to OneDrive).
    pub fn desktop_dirs() -> Vec<PathBuf> {
        [&FOLDERID_Desktop, &FOLDERID_PublicDesktop]
            .iter()
            .filter_map(|id| unsafe {
                let p = SHGetKnownFolderPath(*id, KF_FLAG_DEFAULT, None).ok()?;
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0 as *const c_void));
                s.map(PathBuf::from)
            })
            .collect()
    }

    /// A known folder where Windows says it is (it may be moved to another drive).
    pub fn known_dir(id: &GUID) -> Option<PathBuf> {
        unsafe {
            let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const c_void));
            s.map(PathBuf::from)
        }
    }

    /// What a shortcut points at, without looking for it when it is gone.
    pub fn link_target(link: &std::path::Path) -> Option<PathBuf> {
        let wide: Vec<u16> = link.as_os_str().encode_wide().chain([0]).collect();
        unsafe {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            l.cast::<IPersistFile>().ok()?.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;
            let mut buf = [0u16; 1024];
            l.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
            let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
            (n > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n])))
        }
    }

    pub fn init() {
        unsafe {
            let _ = OleInitialize(None);
        }
    }

    // ---------- phones, cameras and other portable (MTP) devices ----------
    // They are not drives: Windows shows them under This PC through the shell. Their folders get readable paths here
    // ("Portable devices\Nothing Phone\Internal storage\DCIM"), mapped to the shell's own items. Their parsing names do not survive
    // SHCreateItemFromParsingName on some phones: the storage folder then never opened (#319).

    pub const PORTABLE: &str = "Portable devices";

    thread_local! {
        static ITEMS: RefCell<std::collections::HashMap<PathBuf, IShellItem>> = RefCell::new(std::collections::HashMap::new());
    }

    pub fn is_portable(p: &std::path::Path) -> bool {
        p.starts_with(PORTABLE)
    }

    unsafe fn name_of(it: &IShellItem, sigdn: SIGDN) -> Option<String> {
        unsafe {
            let p = it.GetDisplayName(sigdn).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const c_void));
            s
        }
    }

    /// None when the folder cannot be opened (the device is gone).
    unsafe fn children(parent: &IShellItem) -> Option<Vec<IShellItem>> {
        unsafe {
            let mut out = vec![];
            let en: IEnumShellItems = parent.BindToHandler(None, &BHID_EnumItems).ok()?;
            loop {
                let mut got = [None];
                let mut n = 0;
                if en.Next(&mut got, Some(&mut n)).is_err() || n == 0 {
                    break;
                }
                if let Some(it) = got[0].take() {
                    out.push(it);
                }
            }
            Some(out)
        }
    }

    /// The devices under This PC that are not drives (no file-system path): phones, cameras, media players.
    pub fn portable_devices() -> Vec<String> {
        unsafe {
            let Ok(pc) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_ComputerFolder, KF_FLAG_DEFAULT, None) else {
                return vec![];
            };
            children(&pc)
                .unwrap_or_default()
                .iter()
                .filter_map(|it| {
                    use windows::Win32::System::SystemServices::{
                        SFGAO_FILESYSANCESTOR, SFGAO_FILESYSTEM, SFGAO_FOLDER,
                    };
                    let a = it.GetAttributes(SFGAO_FOLDER | SFGAO_FILESYSTEM | SFGAO_FILESYSANCESTOR).ok()?.0;
                    // drives and known folders carry a file-system path or contain one; a device has neither
                    if a & SFGAO_FOLDER.0 == 0 || a & (SFGAO_FILESYSTEM.0 | SFGAO_FILESYSANCESTOR.0) != 0 {
                        return None;
                    }
                    let parse = name_of(it, SIGDN_DESKTOPABSOLUTEPARSING)?;
                    if !parse.contains(r"\\?\") {
                        return None;
                    } // device paths (\\?\usb#..., \\?\swd#wpdbusenum#...), not shell folders like Network
                    let shown = name_of(it, SIGDN_NORMALDISPLAY)?;
                    ITEMS.with_borrow_mut(|m| m.insert(PathBuf::from(PORTABLE).join(&shown), it.clone()));
                    Some(shown)
                })
                .collect()
        }
    }

    /// The rows of a portable-device folder: (name, is folder). None when the device is gone.
    pub fn portable_rows(dir: &PathBuf) -> Option<Vec<(String, bool)>> {
        if dir.as_os_str() == PORTABLE {
            return Some(portable_devices().into_iter().map(|n| (n, true)).collect());
        }
        let it = ITEMS.with_borrow(|m| m.get(dir).cloned()).or_else(|| {
            portable_devices();
            ITEMS.with_borrow(|m| m.get(dir).cloned())
        })?;
        unsafe {
            Some(
                children(&it)?
                    .iter()
                    .filter_map(|c| {
                        let shown = name_of(c, SIGDN_NORMALDISPLAY)?;
                        use windows::Win32::System::SystemServices::SFGAO_FOLDER;
                        let folder = c.GetAttributes(SFGAO_FOLDER).is_ok_and(|a| a.0 & SFGAO_FOLDER.0 != 0);
                        ITEMS.with_borrow_mut(|m| m.insert(dir.join(&shown), c.clone()));
                        Some((shown, folder))
                    })
                    .collect(),
            )
        }
    }

    /// Opens a file on a device with its default app (the shell copies it out first, as Explorer does).
    pub fn open_portable(h: *mut c_void, p: &PathBuf) -> Result<()> {
        let it = ITEMS.with_borrow(|m| m.get(p).cloned()).ok_or(Error::empty())?;
        unsafe {
            let pidl = SHGetIDListFromObject(&it)?;
            let mut ei = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_IDLIST,
                hwnd: HWND(h),
                lpIDList: pidl as *mut c_void,
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            let r = ShellExecuteExW(&mut ei);
            CoTaskMemFree(Some(pidl as *const c_void));
            r
        }
    }

    fn wide(p: &std::path::Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain([0]).collect()
    }

    /// The shell item of a path: a file, or something on a phone (listed before).
    fn item(p: &PathBuf) -> Result<IShellItem> {
        match ITEMS.with_borrow(|m| m.get(p).cloned()) {
            Some(it) => Ok(it),
            None => unsafe { SHCreateItemFromParsingName(PCWSTR(wide(p).as_ptr()), None) },
        }
    }

    /// Pastes what is on the clipboard but has no path: files copied from a phone (#160).
    pub fn paste_items(h: *mut c_void, to: &PathBuf) -> Result<()> {
        unsafe {
            let fo: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            fo.SetOwnerWindow(HWND(h))?;
            fo.SetOperationFlags(FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR)?; // a taken name is asked about, like Explorer (#433)
            fo.CopyItems(&OleGetClipboard()?, &item(to)?)?;
            fo.PerformOperations()
        }
    }

    /// Copy / move into `to`, or recycle. Only for `ops`, which records it for Ctrl+Z. Must not be called while ST is borrowed (the shell pumps messages).
    /// A name that is taken in `to` gets Explorer's own box (replace, skip, decide for each); a copy into the folder it came
    /// from still becomes "name - Copy". Renaming every clash on the quiet doubled folders and left the old file under the
    /// name people open (#433).
    pub fn fileop(h: *mut c_void, op: Op, from: &[PathBuf], to: &PathBuf) -> Result<()> {
        let _hold = super::pane::hold(); // a previewed file may be open
        unsafe {
            let fo: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            fo.SetOwnerWindow(HWND(h))?;
            fo.SetOperationFlags(match op {
                Op::Delete => FOF_ALLOWUNDO,
                Op::Erase => FILEOPERATION_FLAGS(0), // no undo and no FOF_NOCONFIRMATION: Windows' "delete permanently?" box
                _ => FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR,
            })?;
            let dest = if matches!(op, Op::Delete | Op::Erase) { None } else { Some(item(to)?) };
            for p in from {
                let it = item(p)?;
                match (op, &dest) {
                    (Op::Copy, Some(d)) => fo.CopyItem(&it, d, PCWSTR::null(), None)?,
                    (Op::Move, Some(d)) => fo.MoveItem(&it, d, PCWSTR::null(), None)?,
                    _ => fo.DeleteItem(&it, None)?,
                }
            }
            fo.PerformOperations()
        }
    }

    /// Rename through the shell: a file in use gets its "Try again" box and a taken name is asked about (#385).
    /// Like `fileop`, not while ST is borrowed.
    pub fn rename(h: *mut c_void, from: &PathBuf, new: &str) -> Result<()> {
        let _hold = super::pane::hold();
        unsafe {
            let fo: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            fo.SetOwnerWindow(HWND(h))?;
            fo.SetOperationFlags(FOF_ALLOWUNDO)?;
            fo.RenameItem(&item(from)?, PCWSTR(wide(&PathBuf::from(new)).as_ptr()), None)?;
            fo.PerformOperations()
        }
    }

    /// Copies or moves each `(src, dst)` pair to its exact destination path and filename (undo and redo).
    pub fn exact(h: *mut c_void, copy: bool, pairs: &[(PathBuf, PathBuf)]) -> Result<()> {
        let _hold = super::pane::hold();
        unsafe {
            let fo: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            fo.SetOwnerWindow(HWND(h))?;
            fo.SetOperationFlags(FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR)?;
            let mut names = Vec::with_capacity(pairs.len());
            for (src, dst) in pairs {
                let Some(parent) = dst.parent() else { continue };
                let Some(name) = dst.file_name() else { continue };
                let _ = std::fs::create_dir_all(parent);
                names.push(wide(std::path::Path::new(name)));
                let ptr = PCWSTR(names.last().unwrap().as_ptr());
                let (src, dir) = (item(src)?, item(&parent.to_path_buf())?);
                if copy { fo.CopyItem(&src, &dir, ptr, None)? } else { fo.MoveItem(&src, &dir, ptr, None)? }
            }
            let r = fo.PerformOperations();
            drop(names);
            r
        }
    }

    /// Background thumbnail loader: GetImage for each (era, row, path) asked for, result posted to the main window.
    pub fn start_thumbs(main: isize) -> std::sync::mpsc::Sender<(usize, usize, PathBuf)> {
        let (tx, rx) = std::sync::mpsc::channel::<(usize, usize, PathBuf)>();
        let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
        for _ in 0..2 {
            let rx = rx.clone();
            std::thread::spawn(move || unsafe {
                let initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
                loop {
                    let request = match rx.lock() {
                        Ok(rx) => rx.recv(),
                        Err(_) => break,
                    };
                    let Ok((era, row, path)) = request else { break };
                    if super::GEN.pane(era).is_none() {
                        continue;
                    }
                    let Ok(f) =
                        SHCreateItemFromParsingName::<_, _, IShellItemImageFactory>(PCWSTR(wide(&path).as_ptr()), None)
                    else {
                        continue;
                    };
                    let Ok(bmp) = f.GetImage(SIZE { cx: super::THUMB, cy: super::THUMB }, SIIGBF_BIGGERSIZEOK) else {
                        continue;
                    };
                    let padded = pad(bmp.0);
                    windows_sys::Win32::Graphics::Gdi::DeleteObject(bmp.0 as _);
                    if padded.is_null() {
                        continue;
                    }
                    if super::GEN.pane(era).is_none() {
                        windows_sys::Win32::Graphics::Gdi::DeleteObject(padded as _);
                        continue;
                    }
                    let b = Box::into_raw(Box::new((era, row, padded as isize)));
                    if PostMessageW(Some(HWND(main as *mut c_void)), super::WM_THUMB, WPARAM(b as usize), LPARAM(0))
                        .is_err()
                    {
                        drop(Box::from_raw(b));
                        windows_sys::Win32::Graphics::Gdi::DeleteObject(padded as _);
                    }
                }
                if initialized {
                    CoUninitialize();
                }
            });
        }
        tx
    }

    /// The item's picture, at most `size` on a side, as an HBITMAP the caller deletes. Blocks: for worker threads.
    pub fn image(path: &std::path::Path, size: i32) -> Option<isize> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let bmp = SHCreateItemFromParsingName::<_, _, IShellItemImageFactory>(PCWSTR(wide(path).as_ptr()), None)
                .and_then(|f| f.GetImage(SIZE { cx: size, cy: size }, SIIGBF_RESIZETOFIT));
            CoUninitialize();
            bmp.ok().map(|b| b.0 as isize)
        }
    }

    /// Centers `src` (any size up to THUMB, 32-bit with alpha) on a transparent THUMB x THUMB bitmap: ImageList_Add needs exact sizes.
    unsafe fn pad(src: *mut c_void) -> *mut c_void {
        use windows_sys::Win32::Graphics::Gdi::*;
        unsafe {
            let t = super::THUMB;
            let mut bm: BITMAP = std::mem::zeroed();
            GetObjectW(src as _, size_of::<BITMAP>() as i32, &mut bm as *mut _ as _);
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: t,
                biHeight: -t,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits = std::ptr::null_mut();
            let dst = CreateDIBSection(std::ptr::null_mut(), &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if dst.is_null() {
                return std::ptr::null_mut();
            }
            let (dc, sdc) = (CreateCompatibleDC(std::ptr::null_mut()), CreateCompatibleDC(std::ptr::null_mut()));
            let (o1, o2) = (SelectObject(dc, dst), SelectObject(sdc, src as _));
            BitBlt(dc, (t - bm.bmWidth) / 2, (t - bm.bmHeight) / 2, bm.bmWidth, bm.bmHeight, sdc, 0, 0, SRCCOPY);
            SelectObject(dc, o1);
            SelectObject(sdc, o2);
            DeleteDC(dc);
            DeleteDC(sdc);
            dst
        }
    }

    /// Puts `paths` on the system clipboard like Explorer: the shell's own data object plus the "Preferred DropEffect"
    /// marker (copy or cut), so Ctrl+V works in a real Explorer window and in other file managers.
    pub fn clip_set(h: *mut c_void, paths: &[PathBuf], cut: bool) -> Result<()> {
        unsafe {
            let data: IDataObject = ui(HWND(h), paths)?;
            let fmt = FORMATETC {
                cfFormat: RegisterClipboardFormatW(w!("Preferred DropEffect")) as u16,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            let hg = GlobalAlloc(GMEM_MOVEABLE, 4)?;
            *(GlobalLock(hg) as *mut u32) = if cut { DROPEFFECT_MOVE.0 } else { DROPEFFECT_COPY.0 };
            let _ = GlobalUnlock(hg);
            let med = STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: hg },
                pUnkForRelease: std::mem::ManuallyDrop::new(None),
            };
            data.SetData(&fmt, &med, true)?; // the data object owns the memory from here
            OleSetClipboard(&data)
        }
    }

    /// What is on the system clipboard as files: (paths, cut?). None = no files there.
    /// Something Paste can take: files, or shell items such as a phone's (#160). Without either it is greyed out (#438).
    pub fn can_paste() -> bool {
        unsafe {
            IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok()
                || IsClipboardFormatAvailable(RegisterClipboardFormatW(w!("Shell IDList Array"))).is_ok()
        }
    }

    pub fn clip_get() -> Option<(Vec<PathBuf>, bool)> {
        unsafe {
            let o = OleGetClipboard().ok()?;
            let paths = hdrop_paths(&o).ok().filter(|p| !p.is_empty())?;
            let fmt = FORMATETC {
                cfFormat: RegisterClipboardFormatW(w!("Preferred DropEffect")) as u16,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            let cut = o.GetData(&fmt).ok().is_some_and(|mut m| {
                let p = GlobalLock(m.u.hGlobal) as *const u32;
                let v = if p.is_null() { 0 } else { *p };
                let _ = GlobalUnlock(m.u.hGlobal);
                ReleaseStgMedium(&mut m);
                v & DROPEFFECT_MOVE.0 != 0
            });
            Some((paths, cut))
        }
    }

    pub fn clip_clear() {
        unsafe {
            let _ = OleSetClipboard(None);
        }
    }

    struct Pidls(Vec<*mut ITEMIDLIST>);
    impl Drop for Pidls {
        fn drop(&mut self) {
            for p in &self.0 {
                unsafe { CoTaskMemFree(Some(*p as *const c_void)) };
            }
        }
    }

    /// Shell menus, clipboard and drag data all use the same item binding.
    fn ui<T: Interface>(h: HWND, paths: &[PathBuf]) -> Result<T> {
        selection_ui(h, paths, super::desk())
    }

    fn selection_ui<T: Interface>(h: HWND, paths: &[PathBuf], desktop: bool) -> Result<T> {
        unsafe {
            let mut abs = Pidls(vec![]);
            for p in paths {
                abs.0.push(SHGetIDListFromObject(&item(p)?)?);
            }
            if desktop && paths.windows(2).any(|p| p[0].parent() != p[1].parent()) {
                // User and Public Desktop files have different filesystem parents. Binding a Public Desktop
                // child ID to the first item's folder can target another file with the same name.
                // Full PIDLs remain relative to their common virtual Desktop parent.
                let ids: Vec<*const ITEMIDLIST> = abs.0.iter().map(|p| p.cast_const()).collect();
                return SHGetDesktopFolder()?.GetUIObjectOf(h, &ids, None);
            }
            let parent: IShellFolder = SHBindToParent(abs.0[0], None)?;
            let kids: Vec<*const ITEMIDLIST> = abs.0.iter().map(|&p| ILFindLastID(p) as *const _).collect();
            parent.GetUIObjectOf(h, &kids, None)
        }
    }

    enum MenuMessages {
        Native(IContextMenu2),
        Themed(IContextMenu3),
    }

    thread_local! { static MENU_MESSAGES: RefCell<Option<MenuMessages>> = const { RefCell::new(None) }; }

    /// Forward popup initialization and drawing back to the Shell, including dynamic submenus.
    /// The opt-in palette also needs the V3 result for native menu mnemonics.
    pub fn menu_msg(m: u32, wp: usize, lp: isize) -> Option<isize> {
        if let Some(r) = full_msg(m, wp, lp) {
            return r;
        }
        let handled = if matches!(m, super::WM_DRAWITEM | super::WM_MEASUREITEM) { 1 } else { 0 };
        MENU_MESSAGES.with_borrow(|c| unsafe {
            match c.as_ref()? {
                MenuMessages::Themed(cm) => {
                    let mut result = LRESULT(handled);
                    cm.HandleMenuMsg2(m, WPARAM(wp), LPARAM(lp), Some(&mut result)).ok()?;
                    Some(if handled != 0 { handled } else { result.0 })
                }
                MenuMessages::Native(cm) if m != super::WM_MENUCHAR => {
                    cm.HandleMenuMsg(m, WPARAM(wp), LPARAM(lp)).ok().map(|_| handled)
                }
                _ => None,
            }
        })
    }

    /// The real shell context menu for `paths`, so 7-Zip/Git/etc. entries show up. `extra` = our own items on top
    /// (ids above the shell's range); returns the one picked, None when the shell handled the pick or nothing was picked.
    /// The name Windows shows for its own "Send to > Compressed (zipped) folder": the stem of the .ZFSendToTarget file in SendTo.
    pub(crate) fn system_zip_name() -> Option<String> {
        let dir = PathBuf::from(std::env::var_os("APPDATA")?).join(r"Microsoft\Windows\SendTo");
        let f = std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ZFSendToTarget")))?;
        f.file_stem().map(|s| s.to_string_lossy().into_owned())
    }

    /// Takes Windows' own zip entry out of the menu: our "Compress to ZIP" is the one. (Menus of other zip tools, 7-Zip etc., stay.)
    unsafe fn hide_system_zip(cm: &IContextMenu, menu: HMENU) {
        use windows::Win32::UI::WindowsAndMessaging::{
            DeleteMenu, GetMenuItemCount, GetMenuStringW, GetSubMenu, MF_BYPOSITION,
        };
        let Some(name) = system_zip_name() else { return };
        // WM_INITMENUPOPUP: the Send to submenu fills itself only when it is opened
        if let Ok(c2) = cm.cast::<IContextMenu2>() {
            let _ = unsafe { c2.HandleMenuMsg(0x0117, WPARAM(menu.0 as usize), LPARAM(0)) };
        }
        unsafe fn strip(m: HMENU, name: &str) {
            unsafe {
                for i in (0..GetMenuItemCount(Some(m)).max(0)).rev() {
                    let mut b = [0u16; 256];
                    let n = GetMenuStringW(m, i as u32, Some(&mut b), MF_BYPOSITION);
                    if String::from_utf16_lossy(&b[..n.max(0) as usize]).replace('&', "").eq_ignore_ascii_case(name) {
                        let _ = DeleteMenu(m, i as u32, MF_BYPOSITION);
                        continue;
                    }
                    let sub = GetSubMenu(m, i);
                    if !sub.is_invalid() {
                        strip(sub, name);
                    }
                }
            }
        }
        unsafe { strip(menu, &name) };
    }

    /// Replace the Shell's Home pin verbs without changing its other command IDs.
    fn hide_shell_pins(cm: &IContextMenu, menu: HMENU) {
        hide_verbs(cm, menu, &["pintohome", "unpinfromhome"]);
    }

    fn hide_verbs(cm: &IContextMenu, menu: HMENU, verbs: &[&str]) {
        unsafe {
            for pos in (0..GetMenuItemCount(Some(menu)).max(0)).rev() {
                let id = GetMenuItemID(menu, pos);
                if !(1..=0x7FFF).contains(&id) {
                    continue;
                }
                let mut verb = [0u16; 64];
                if cm
                    .GetCommandString(
                        (id - 1) as usize,
                        GCS_VERBW,
                        None,
                        PSTR(verb.as_mut_ptr().cast()),
                        verb.len() as u32,
                    )
                    .is_err()
                {
                    continue;
                }
                let end = verb.iter().position(|&c| c == 0).unwrap_or(verb.len());
                let verb = String::from_utf16_lossy(&verb[..end]);
                if verbs.iter().any(|v| verb.eq_ignore_ascii_case(v)) {
                    let _ = DeleteMenu(menu, pos as u32, MF_BYPOSITION);
                }
            }
        }
    }

    unsafe extern "system" fn collect(h: HWND, lp: LPARAM) -> BOOL {
        unsafe {
            (*(lp.0 as *mut Vec<isize>)).push(h.0 as isize);
        }
        TRUE
    }

    pub(crate) fn top_windows() -> Vec<isize> {
        let mut v: Vec<isize> = vec![];
        unsafe {
            let _ = EnumWindows(Some(collect), LPARAM(&mut v as *mut _ as isize));
        }
        v
    }

    /// Dialogs the shell opens for a command ("Open with" > choose another app, Properties) can land partly off screen on some
    /// setups. For a few seconds after the command, any new window that sticks out of its monitor is moved back inside.
    pub(crate) fn keep_on_screen(before: Vec<isize>) {
        std::thread::spawn(move || unsafe {
            for _ in 0..40 {
                std::thread::sleep(std::time::Duration::from_millis(150));
                for h in top_windows().into_iter().filter(|h| !before.contains(h)) {
                    let h = HWND(h as *mut c_void);
                    let mut r = RECT::default();
                    if !IsWindowVisible(h).as_bool()
                        || IsZoomed(h).as_bool()
                        || GetWindowRect(h, &mut r).is_err()
                        || r.right <= r.left
                    {
                        continue;
                    }
                    let mut mi = windows::Win32::Graphics::Gdi::MONITORINFO {
                        cbSize: size_of::<windows::Win32::Graphics::Gdi::MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    let mon = windows::Win32::Graphics::Gdi::MonitorFromWindow(
                        h,
                        windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST,
                    );
                    if !windows::Win32::Graphics::Gdi::GetMonitorInfoW(mon, &mut mi).as_bool() {
                        continue;
                    }
                    let a = mi.rcWork;
                    if r.right - r.left > a.right - a.left || r.bottom - r.top > a.bottom - a.top {
                        continue;
                    } // maximized-like: not a stray dialog
                    let x = r.left.min(a.right - (r.right - r.left)).max(a.left);
                    let y = r.top.min(a.bottom - (r.bottom - r.top)).max(a.top);
                    if (x, y) != (r.left, r.top) {
                        let _ = SetWindowPos(h, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                }
            }
        });
    }

    /// The shell's menu for a selection, put together on a thread of its own. Windows waits for a helper program of every app
    /// that has an entry there (Copilot, Acrobat, OneDrive...): some two seconds at each right click, with the window frozen.
    /// The thread owns the menu's COM object, so whatever concerns its entries is sent to it.
    pub struct Full {
        to: isize,
        menu: isize,
        ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    const FULL_MSG: u32 = WM_APP + 1; // lp = *mut Ask
    const FULL_END: u32 = WM_APP + 2; // wp = the id picked (0: none), lp = *mut POINT (boxed)
    const LOADING: usize = 0x9100;
    struct Ask {
        m: u32,
        wp: usize,
        lp: isize,
        out: Option<isize>,
    }

    thread_local! {
        static FULL: RefCell<Option<Full>> = const { RefCell::new(None) };          // the window's thread
        static FULL_CM: RefCell<Option<IContextMenu>> = const { RefCell::new(None) }; // the menu's thread
        static FULL_PICK: RefCell<Option<(usize, POINT)>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn full_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            match m {
                FULL_MSG => {
                    let ask = &mut *(lp.0 as *mut Ask);
                    let Some(cm) = FULL_CM.with_borrow(Clone::clone) else { return LRESULT(0) };
                    let draws = matches!(ask.m, super::WM_DRAWITEM | super::WM_MEASUREITEM);
                    let mut r = LRESULT(draws as isize);
                    ask.out = if let Ok(c) = cm.cast::<IContextMenu3>() {
                        c.HandleMenuMsg2(ask.m, WPARAM(ask.wp), LPARAM(ask.lp), Some(&mut r))
                            .ok()
                            .map(|_| if draws { 1 } else { r.0 })
                    } else if let Ok(c) = cm.cast::<IContextMenu2>()
                        && ask.m != super::WM_MENUCHAR
                    {
                        c.HandleMenuMsg(ask.m, WPARAM(ask.wp), LPARAM(ask.lp)).ok().map(|_| draws as isize)
                    } else {
                        None
                    };
                    LRESULT(1)
                }
                // only noted: the query itself may be pumping messages, and it has to come back first
                FULL_END => {
                    FULL_PICK.set(Some((wp.0, *Box::from_raw(lp.0 as *mut POINT))));
                    LRESULT(0)
                }
                _ => DefWindowProcW(h, m, wp, lp),
            }
        }
    }

    impl Full {
        pub fn start(h: *mut c_void, paths: &[PathBuf]) -> Option<Full> {
            use std::sync::{
                Arc,
                atomic::{AtomicBool, Ordering::SeqCst},
                mpsc,
            };
            let menu = unsafe { CreatePopupMenu().ok()? };
            let t: Vec<u16> = winrust_common::t!("Загрузка…", "Loading…", pt: "Carregando…", es: "Cargando…")
                .encode_utf16()
                .chain([0])
                .collect();
            unsafe {
                let _ = InsertMenuW(menu, 0, MF_BYPOSITION | MF_STRING | MF_GRAYED, LOADING, PCWSTR(t.as_ptr()));
            }
            let ready = Arc::new(AtomicBool::new(false));
            let (tx, rx) = mpsc::channel();
            let (paths, main, menu_id, done) = (paths.to_vec(), h as usize, menu.0 as isize, ready.clone());
            std::thread::spawn(move || unsafe {
                let cls =
                    WNDCLASSW { lpfnWndProc: Some(full_proc), lpszClassName: w!("RxFullMenu"), ..Default::default() };
                RegisterClassW(&cls); // fails the second time: it is there already
                let me = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("RxFullMenu"),
                    w!(""),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                );
                let _ = tx.send(me.as_ref().map_or(0, |h| h.0 as isize));
                let Ok(me) = me else {
                    return;
                };
                init();
                let (menu, main) = (HMENU(menu_id as *mut c_void), HWND(main as *mut c_void));
                // what a command leaves running holds on to this thread through the count
                let (mut refs, mut own) = (0i32, None);
                if SHCreateThreadRef(&mut refs, &mut own).is_ok() {
                    let _ = SHSetThreadRef(own.as_ref());
                }
                if let Ok(cm) = ui::<IContextMenu>(main, &paths) {
                    if cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL).is_ok() {
                        hide_system_zip(&cm, menu);
                        hide_verbs(&cm, menu, &["pintohome", "unpinfromhome", "cut", "copy", "delete", "properties"]);
                        if GetMenuItemCount(Some(menu)) > 1 {
                            let _ = DeleteMenu(menu, LOADING as u32, MF_BYCOMMAND);
                        }
                    }
                    FULL_CM.set(Some(cm));
                }
                done.store(true, SeqCst);
                let mut m = MSG::default();
                while FULL_PICK.with_borrow(Option::is_none) && GetMessageW(&mut m, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                let (id, pt) = FULL_PICK.take().unwrap_or_default();
                let cm = FULL_CM.take();
                if id > 0
                    && let Some(cm) = &cm
                {
                    invoke(cm, main, id, pt);
                    let none: Box<Option<String>> = Box::new(None);
                    let p = Box::into_raw(none);
                    if PostMessageW(Some(main), super::WM_JOB, WPARAM(p as usize), LPARAM(0)).is_err() {
                        drop(Box::from_raw(p));
                    }
                }
                let _ = DestroyMenu(menu);
                drop(cm);
                drop(own);
                while std::ptr::read_volatile(&refs) > 0 && GetMessageW(&mut m, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                let _ = SHSetThreadRef(None);
                let _ = OleFlushClipboard(); // what a command put there stays after this thread
                let _ = DestroyWindow(me);
                OleUninitialize();
            });
            match rx.recv() {
                Ok(to) if to != 0 => Some(Full { to, menu: menu_id, ready }),
                _ => {
                    unsafe {
                        let _ = DestroyMenu(menu);
                    }
                    None
                }
            }
        }

        /// Waits until the entries are there, as long as that takes within reason. Programs may ask our window things meanwhile.
        pub fn wait(&self) {
            let t = std::time::Instant::now();
            while !self.ready.load(std::sync::atomic::Ordering::SeqCst) && t.elapsed().as_secs() < 6 {
                unsafe {
                    MsgWaitForMultipleObjectsEx(None, 15, QS_SENDMESSAGE, MSG_WAIT_FOR_MULTIPLE_OBJECTS_EX_FLAGS(0));
                    let mut m = MSG::default();
                    let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
                }
            }
        }

        pub fn ask(&self, m: u32, wp: usize, lp: isize) -> Option<isize> {
            let mut ask = Ask { m, wp, lp, out: None };
            unsafe {
                SendMessageW(HWND(self.to as *mut c_void), FULL_MSG, None, Some(LPARAM(&mut ask as *mut Ask as isize)));
            }
            ask.out
        }

        pub fn end(self, id: usize, pt: POINT) {
            let p = Box::into_raw(Box::new(pt));
            unsafe {
                if PostMessageW(Some(HWND(self.to as *mut c_void)), FULL_END, WPARAM(id), LPARAM(p as isize)).is_err() {
                    drop(Box::from_raw(p));
                }
            }
        }
    }

    /// A menu message while a quick menu is open: None = no such menu; Some(None) = nobody's.
    fn full_msg(m: u32, wp: usize, lp: isize) -> Option<Option<isize>> {
        FULL.with_borrow(|f| {
            let f = f.as_ref()?;
            if m == super::WM_INITMENUPOPUP && wp as isize == f.menu {
                f.wait();
            }
            // still loading: nothing of theirs is on the screen yet
            Some(if f.ready.load(std::sync::atomic::Ordering::SeqCst) { f.ask(m, wp, lp) } else { None })
        })
    }

    /// Our own entries at once, the shell's under "More options" as soon as the programs behind them have answered.
    pub fn quick(
        h: *mut c_void,
        paths: &[PathBuf],
        items: &[(u32, &str)],
        at: Option<windows_sys::Win32::Foundation::POINT>,
    ) -> Result<MenuChoice> {
        unsafe {
            let hwnd = HWND(h);
            let pt = match at {
                Some(at) => POINT { x: at.x, y: at.y },
                None => {
                    let mut pt = POINT::default();
                    GetCursorPos(&mut pt)?;
                    pt
                }
            };
            let menu = CreatePopupMenu()?;
            let mut popup = super::menu::Popup::new(menu.0);
            for (id, text) in items {
                let t: Vec<u16> = text.encode_utf16().chain([0]).collect();
                if *id == 0 {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                } else {
                    let _ = AppendMenuW(menu, MF_STRING, *id as usize, PCWSTR(t.as_ptr()));
                }
            }
            let _ = SetMenuDefaultItem(menu, super::MENU_OPEN, 0);
            let full = Full::start(h, paths);
            let more = GetMenuItemCount(Some(menu)) as u32 + 1;
            if let Some(f) = &full {
                let t: Vec<u16> = winrust_common::t!("Дополнительные параметры", "More options", pt: "Mais opções", es: "Más opciones").encode_utf16().chain([0]).collect();
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING | MF_POPUP, f.menu as usize, PCWSTR(t.as_ptr()));
            }
            if super::desk::themed_menu() {
                popup.apply_shell_theme();
            }
            let has = full.is_some();
            FULL.set(full);
            let id = TrackPopupMenuEx(menu, TPM_RETURNCMD.0 | TPM_RIGHTBUTTON.0, pt.x, pt.y, hwnd, None).0;
            let full = FULL.take();
            if has {
                let _ = RemoveMenu(menu, more, MF_BYPOSITION);
            } // its thread destroys it
            drop(popup);
            let theirs = (1..=0x7FFF).contains(&id);
            if let Some(f) = full {
                f.end(if theirs { id as usize } else { 0 }, pt);
            }
            Ok(if id > 0 && !theirs { MenuChoice::Custom(id as u32) } else { MenuChoice::Dismissed })
        }
    }

    unsafe fn invoke(cm: &IContextMenu, hwnd: HWND, id: usize, pt: POINT) {
        // ptInvoke: without it dialogs the shell opens ("Open with" > choose another app) land off screen
        let ci = CMINVOKECOMMANDINFOEX {
            cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: CMIC_MASK_PTINVOKE,
            hwnd,
            lpVerb: PCSTR((id - 1) as *const u8),
            nShow: SW_SHOWNORMAL.0,
            ptInvoke: pt,
            ..Default::default()
        };
        let before = top_windows();
        if unsafe { cm.InvokeCommand(&ci as *const _ as *const CMINVOKECOMMANDINFO) }.is_ok() {
            keep_on_screen(before);
        }
    }

    pub fn open_with(h: *mut c_void, p: &std::path::Path) {
        let f: Vec<u16> = p.as_os_str().encode_wide().chain([0]).collect();
        let before = top_windows();
        let i = OPENASINFO {
            pcszFile: PCWSTR(f.as_ptr()),
            pcszClass: PCWSTR::null(),
            oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC,
        };
        keep_on_screen(before);
        unsafe {
            let _ = SHOpenWithDialog(Some(HWND(h)), &i);
        }
    }

    /// Straight to the sheet: the "properties" verb would first put the whole menu together.
    pub fn props(paths: &[PathBuf]) {
        let before = top_windows();
        if let Ok(data) = ui::<IDataObject>(HWND::default(), paths) {
            unsafe {
                let _ = SHMultiFileProperties(&data, 0);
            }
            keep_on_screen(before);
        }
    }

    pub enum MenuChoice {
        Dismissed,
        Shell,
        Custom(u32),
    }

    pub fn show(
        h: *mut c_void,
        paths: &[PathBuf],
        extra: &[(u32, &str)],
        at: Option<windows_sys::Win32::Foundation::POINT>,
    ) -> Result<MenuChoice> {
        unsafe {
            let hwnd = HWND(h);
            let pt = match at {
                Some(at) => POINT { x: at.x, y: at.y },
                None => {
                    let mut pt = POINT::default();
                    GetCursorPos(&mut pt)?;
                    pt
                }
            };
            let cm: IContextMenu = ui(hwnd, paths)?;
            let menu = CreatePopupMenu()?;
            let mut popup = super::menu::Popup::new(menu.0);
            // Shift: the extended verbs like in Explorer, "Copy as path" among them (#239)
            let shift = windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x10) < 0; // VK_SHIFT
            cm.QueryContextMenu(menu, 0, 1, 0x7FFF, if shift { CMF_NORMAL | CMF_EXTENDEDVERBS } else { CMF_NORMAL })
                .ok()?;
            hide_system_zip(&cm, menu);
            if extra.iter().any(|&(id, _)| id == super::MENU_PIN) {
                hide_shell_pins(&cm, menu);
            }
            if !extra.is_empty() {
                let _ = InsertMenuW(menu, 0, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());
                for (id, text) in extra.iter().rev() {
                    let t: Vec<u16> = text.encode_utf16().chain([0]).collect();
                    let _ = InsertMenuW(menu, 0, MF_BYPOSITION | MF_STRING, *id as usize, PCWSTR(t.as_ptr()));
                }
            }
            if super::desk::themed_menu() {
                popup.apply_shell_theme();
            }
            let themed = if super::menu::themed_shell_active() {
                cm.cast::<IContextMenu3>().ok().map(MenuMessages::Themed)
            } else {
                None
            };
            MENU_MESSAGES.set(themed.or_else(|| cm.cast::<IContextMenu2>().ok().map(MenuMessages::Native)));
            let id = TrackPopupMenuEx(menu, TPM_RETURNCMD.0 | TPM_RIGHTBUTTON.0, pt.x, pt.y, hwnd, None).0;
            MENU_MESSAGES.set(None);
            if id == 0 || extra.iter().any(|e| e.0 as i32 == id) {
                return Ok(if id == 0 { MenuChoice::Dismissed } else { MenuChoice::Custom(id as u32) });
            }
            if id > 0 {
                // ptInvoke: without it dialogs the shell opens ("Open with" > choose another app) land off screen
                let ci = CMINVOKECOMMANDINFOEX {
                    cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                    fMask: CMIC_MASK_PTINVOKE,
                    hwnd,
                    lpVerb: PCSTR((id - 1) as usize as *const u8),
                    nShow: SW_SHOWNORMAL.0,
                    ptInvoke: pt,
                    ..Default::default()
                };
                let before = top_windows();
                cm.InvokeCommand(&ci as *const _ as *const CMINVOKECOMMANDINFO)?;
                keep_on_screen(before);
            }
            Ok(MenuChoice::Shell)
        }
    }

    #[test]
    fn mixed_desktop_selection_keeps_same_named_files_distinct() {
        use std::fs;

        init();
        let root = std::env::temp_dir().join(format!("rx-mixed-desktop-{}", std::process::id()));
        let paths = [root.join("user").join("same.txt"), root.join("public").join("same.txt")];
        for path in &paths {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"desktop selection fixture").unwrap();
        }
        unsafe {
            let data: IDataObject = selection_ui(HWND::default(), &paths, true).unwrap();
            let selected = hdrop_paths(&data).unwrap();
            let cm: IContextMenu = selection_ui(HWND::default(), &paths, true).unwrap();
            let menu = CreatePopupMenu().unwrap();
            let loaded = cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL);
            let menu_items = GetMenuItemCount(Some(menu));
            DestroyMenu(menu).unwrap();
            // the shell answers with long names, TEMP may be a short one (RUNNER~1 on CI)
            let real = |v: &[PathBuf]| {
                let mut v: Vec<PathBuf> = v.iter().map(|p| fs::canonicalize(p).unwrap()).collect();
                v.sort();
                v
            };
            let (got, want) = (real(&selected), real(&paths));
            fs::remove_dir_all(root).unwrap();
            assert_eq!(got, want);
            loaded.ok().unwrap();
            assert!(menu_items > 0);
        }
    }

    #[cfg(test)]
    pub fn menu_dump(paths: &[PathBuf]) -> Vec<String> {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetMenuItemCount, GetMenuItemID, GetMenuStringW, GetSubMenu, MF_BYPOSITION,
        };
        fn walk(m: HMENU, depth: usize, out: &mut Vec<String>) {
            unsafe {
                for i in 0..GetMenuItemCount(Some(m)).max(0) as u32 {
                    let mut b = [0u16; 256];
                    let n = GetMenuStringW(m, i, Some(&mut b), MF_BYPOSITION);
                    out.push(format!(
                        "{}{} (id {})",
                        "  ".repeat(depth),
                        String::from_utf16_lossy(&b[..n.max(0) as usize]),
                        GetMenuItemID(m, i as i32)
                    ));
                    let sub = GetSubMenu(m, i as i32);
                    if !sub.is_invalid() {
                        walk(sub, depth + 1, out);
                    }
                }
            }
        }
        let mut out = vec![];
        unsafe {
            let cm: IContextMenu = ui(HWND::default(), paths).unwrap();
            let menu = CreatePopupMenu().unwrap();
            cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL).ok().unwrap();
            hide_system_zip(&cm, menu);
            walk(menu, 0, &mut out);
        }
        out
    }

    #[test]
    fn the_full_menu_comes_from_its_own_thread() {
        init();
        let p = std::env::temp_dir().join(format!("rx-full-{}.txt", std::process::id()));
        std::fs::write(&p, "x").unwrap();
        let one = std::slice::from_ref(&p);
        // closed before it is ready: it must clean up by itself
        Full::start(std::ptr::null_mut(), one).unwrap().end(0, POINT::default());
        let t = std::time::Instant::now();
        let f = Full::start(std::ptr::null_mut(), one).unwrap();
        let started = t.elapsed();
        f.wait();
        println!("started {started:?}, ready {:?}", t.elapsed());
        assert!(f.ready.load(std::sync::atomic::Ordering::SeqCst));
        let menu = HMENU(f.menu as *mut c_void);
        unsafe {
            assert!(GetMenuItemCount(Some(menu)) > 1);
            assert_eq!(GetMenuState(menu, LOADING as u32, MF_BYCOMMAND), u32::MAX);
        }
        f.ask(super::WM_INITMENUPOPUP, menu.0 as usize, 0);
        f.end(0, POINT::default());
        for _ in 0..200 {
            if unsafe { !IsMenu(menu).as_bool() } {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(unsafe { !IsMenu(menu).as_bool() });
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn a_pick_in_the_full_menu_runs_there() {
        init();
        let dir = std::env::temp_dir().join(format!("rx-pick-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.txt");
        std::fs::write(&p, "x").unwrap();
        let f = Full::start(std::ptr::null_mut(), std::slice::from_ref(&p)).unwrap();
        f.wait();
        // "Create shortcut": the same menu made here tells the number
        let id = unsafe {
            let cm: IContextMenu = ui(HWND::default(), std::slice::from_ref(&p)).unwrap();
            let menu = CreatePopupMenu().unwrap();
            cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL).ok().unwrap();
            let id = (0..GetMenuItemCount(Some(menu)))
                .map(|i| GetMenuItemID(menu, i))
                .filter(|i| (1..=0x7FFF).contains(i))
                .find(|&i| {
                    let mut v = [0u16; 64];
                    cm.GetCommandString((i - 1) as usize, GCS_VERBW, None, PSTR(v.as_mut_ptr().cast()), 64).is_ok()
                        && String::from_utf16_lossy(&v).starts_with("link\0")
                });
            DestroyMenu(menu).unwrap();
            id.expect("no shortcut entry")
        };
        f.end(id as usize, POINT::default());
        let made =
            || std::fs::read_dir(&dir).unwrap().flatten().any(|e| e.path().extension().is_some_and(|x| x == "lnk"));
        for _ in 0..300 {
            if made() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(made());
        let _ = std::fs::remove_dir_all(dir); // another program may still be reading the new shortcut
    }

    /// How long the menu takes to be put together, and whose part it is. RX_MENU: the file or folder. By hand.
    #[test]
    #[ignore]
    fn menu_times() {
        use std::time::Instant;
        init();
        let p = PathBuf::from(std::env::var_os("RX_MENU").unwrap());
        let one = std::slice::from_ref(&p);
        let t = Instant::now();
        let _ = (super::wt(), super::code());
        println!("wt+code {:?}", t.elapsed());
        let t = Instant::now();
        let _ = winrust_common::wsl::available();
        println!("wsl {:?}", t.elapsed());
        let t = Instant::now();
        let _ = super::ui::pin_action(&p);
        println!("pin {:?}", t.elapsed());
        for round in 0..3 {
            unsafe {
                let t = Instant::now();
                let cm: IContextMenu = ui(HWND::default(), one).unwrap();
                let made = t.elapsed();
                let menu = CreatePopupMenu().unwrap();
                let t = Instant::now();
                let _ = cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL);
                let asked = t.elapsed();
                let t = Instant::now();
                hide_system_zip(&cm, menu);
                hide_shell_pins(&cm, menu);
                println!("round {round}: object {made:?}, query {asked:?}, hide {:?}", t.elapsed());
                let t = Instant::now();
                let _ = DestroyMenu(menu);
                drop(cm);
                println!("  gone {:?}", t.elapsed());
            }
        }
        let data: IDataObject = ui(HWND::default(), one).unwrap();
        let kinds: &[&str] =
            if p.is_dir() { &["Directory", "Folder", "AllFilesystemObjects"] } else { &["*", "AllFilesystemObjects"] };
        for k in kinds {
            let key = format!(r"HKCR\{k}\shellex\ContextMenuHandlers");
            let o = std::process::Command::new("reg").args(["query", &key, "/s", "/ve"]).output().unwrap();
            let text = String::from_utf8_lossy(&o.stdout).into_owned();
            let mut name = String::new();
            for l in text.lines() {
                if l.starts_with("HKEY") {
                    name = l.rsplit('\\').next().unwrap().trim().into();
                    if !name.starts_with('{') {
                        continue;
                    }
                }
                let id = if l.starts_with("HKEY") {
                    name.clone()
                } else {
                    match l.find('{') {
                        Some(i) if !name.starts_with('{') => l[i..].trim().into(),
                        _ => continue,
                    }
                };
                unsafe {
                    use windows::Win32::UI::Shell::IShellExtInit;
                    let Ok(g) =
                        windows::Win32::System::Com::CLSIDFromString(&windows::core::HSTRING::from(id.as_str()))
                    else {
                        continue;
                    };
                    let t = Instant::now();
                    let Ok(x) = CoCreateInstance::<_, IShellExtInit>(&g, None, CLSCTX_INPROC_SERVER) else {
                        println!("{k} {name}: not made {:?}", t.elapsed());
                        continue;
                    };
                    let a = t.elapsed();
                    let t = Instant::now();
                    let ok = x.Initialize(None, &data, Default::default()).is_ok();
                    let b = t.elapsed();
                    let t = Instant::now();
                    if ok && let Ok(c) = x.cast::<IContextMenu>() {
                        let m = CreatePopupMenu().unwrap();
                        let _ = c.QueryContextMenu(m, 0, 1, 0x7FFF, CMF_NORMAL);
                        let _ = DestroyMenu(m);
                    }
                    println!("{k} {name}: create {a:?} init {b:?} query {:?}", t.elapsed());
                }
            }
        }
    }

    thread_local! { static OURS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; } // the drag going on started here

    /// Starts an OLE drag of `paths` with an Explorer-style translucent drag ghost (blocks until dropped).
    pub fn drag(
        h: *mut c_void,
        list: *mut c_void,
        paths: &[PathBuf],
        drag_bmp: Option<(*mut c_void, i32, i32)>,
    ) -> Result<()> {
        unsafe {
            let hwnd = HWND(h);
            let data: IDataObject = ui(hwnd, paths)?;
            if let Ok(helper) =
                CoCreateInstance::<_, IDragSourceHelper>(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER)
            {
                if let Some((hbmp, bw, bh)) = drag_bmp.filter(|(b, w, h)| !b.is_null() && *w > 0 && *h > 0) {
                    let shdi = SHDRAGIMAGE {
                        sizeDragImage: SIZE { cx: bw, cy: bh },
                        ptOffset: POINT { x: bw / 2, y: bh / 2 },
                        hbmpDragImage: windows::Win32::Graphics::Gdi::HBITMAP(hbmp),
                        crColorKey: COLORREF(0x00FF_00FF),
                    };
                    if helper.InitializeFromBitmap(&shdi, &data).is_err() {
                        let _ =
                            windows::Win32::Graphics::Gdi::DeleteObject(windows::Win32::Graphics::Gdi::HGDIOBJ(hbmp));
                    }
                } else if !list.is_null() {
                    let _ = helper.InitializeFromWindow(Some(HWND(list)), None, &data);
                }
            } else if let Some((hbmp, ..)) = drag_bmp.filter(|(b, ..)| !b.is_null()) {
                let _ = windows::Win32::Graphics::Gdi::DeleteObject(windows::Win32::Graphics::Gdi::HGDIOBJ(hbmp));
            }
            OURS.set(true);
            let r = SHDoDragDrop(Some(hwnd), &data, None, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK);
            OURS.set(false);
            r.map(drop)
        }
    }

    fn hdrop_paths(o: &IDataObject) -> Result<Vec<PathBuf>> {
        unsafe {
            let fmt = FORMATETC {
                cfFormat: CF_HDROP.0,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            let mut med = o.GetData(&fmt)?;
            let hd = HDROP(med.u.hGlobal.0);
            let mut out = vec![];
            for i in 0..DragQueryFileW(hd, u32::MAX, None) {
                let mut buf = vec![0u16; DragQueryFileW(hd, i, None) as usize + 1];
                let n = DragQueryFileW(hd, i, Some(&mut buf)) as usize;
                out.push(PathBuf::from(String::from_utf16_lossy(&buf[..n])));
            }
            ReleaseStgMedium(&mut med);
            Ok(out)
        }
    }

    #[implement(IDropTarget)]
    struct DropT {
        main: isize,
        own: isize,
        dragged: std::cell::RefCell<Vec<PathBuf>>,
        lit: std::cell::Cell<isize>,
        helper: Option<IDropTargetHelper>,
    }

    /// Ctrl is held: a drop copies.
    fn ctrl(k: MODIFIERKEYS_FLAGS) -> bool {
        k.0 & 8 != 0 // MK_CONTROL
    }

    /// What the source is told: a restore is done here, and it must not delete anything.
    fn effect(d: &super::ops::Drop) -> DROPEFFECT {
        use super::ops::Drop;
        match d {
            Drop::Nothing | Drop::Restore(..) => DROPEFFECT_NONE,
            Drop::Transfer { copy: true, .. } => DROPEFFECT_COPY,
            Drop::Trash(_) | Drop::Transfer { .. } => DROPEFFECT_MOVE,
        }
    }

    impl DropT {
        /// The folder a drop at screen point `pt` goes into, lighting what the pointer is over (#187): a folder of the
        /// left pane, a folder row (or desktop icon), else the folder shown.
        fn target(&self, pt: &POINTL) -> Option<PathBuf> {
            use windows_sys::Win32::{Foundation::POINT, Graphics::Gdi::ScreenToClient};
            let mut p = POINT { x: pt.x, y: pt.y };
            let nav = super::ui::nav_window();
            if self.own == nav {
                unsafe { ScreenToClient(nav as _, &mut p) };
                let hit = super::ui::nav_at(p.y);
                super::ui::nav_hot(hit.as_ref().map_or(-1, |h| h.0 as i32));
                return hit.map(|h| h.1).filter(|p| !super::is_pc(p));
            }
            let _at = super::panes::enter_of(self.own as _);
            let list = super::ST.with_borrow(|st| st.list);
            unsafe { ScreenToClient(list, &mut p) };
            let mut ht: super::LVHITTESTINFO = unsafe { std::mem::zeroed() };
            ht.pt = p;
            let i = super::put(list, super::LVM_HITTEST, 0, &mut ht as *mut _ as isize);
            let row = super::ST.with_borrow(|st| {
                usize::try_from(i).ok().and_then(|i| st.rows.get(i)).filter(|r| r.takes_drop()).map(|r| r.path(&st.dir))
            });
            // a folder that is being dragged is no target for itself
            let row = row.filter(|t| !self.dragged.borrow().contains(t));
            self.light(if row.is_some() { i } else { -1 });
            let here = super::here();
            if here == super::Place::Zip || super::listing::leaving() {
                return None;
            } // nothing can be dropped into an archive, nor into a folder the window is leaving
            row.or_else(|| here.takes_files().then(super::cur_dir))
        }

        fn light(&self, i: isize) {
            let old = self.lit.replace(i);
            if old == i {
                return;
            }
            let _at = super::panes::enter_of(self.own as _);
            let list = super::ST.with_borrow(|st| st.list);
            for (row, state) in [(old, 0), (i, super::LVIS_DROPHILITED)] {
                if row < 0 {
                    continue;
                }
                let mut it: super::LVITEMW = unsafe { std::mem::zeroed() };
                it.stateMask = super::LVIS_DROPHILITED;
                it.state = state;
                super::put(list, super::LVM_SETITEMSTATE, row as usize, &it as *const _ as isize);
                super::put(list, super::LVM_REDRAWITEMS, row as usize, row);
            }
            if super::desk() {
                unsafe { super::desk_alpha::request_render(list) };
            }
        }

        fn unlight(&self) {
            if self.own == super::ui::nav_window() {
                super::ui::nav_hot(-1);
            } else {
                self.light(-1);
            }
        }

        unsafe fn offer(&self, k: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) {
            let to = self.target(pt);
            unsafe {
                *e = match to {
                    None => DROPEFFECT_NONE,
                    Some(to) if super::is_bin(&to) => DROPEFFECT_MOVE,
                    Some(to) if super::ops::copies(self.dragged.borrow().first(), &to, ctrl(k)) => DROPEFFECT_COPY,
                    Some(_) => DROPEFFECT_MOVE,
                }
            };
        }
        fn notify_drop(&self, o: &Ref<'_, IDataObject>, pt: &POINTL, eff: DROPEFFECT) {
            if let (Some(h), Ok(obj)) = (&self.helper, o.ok()) {
                let p = POINT { x: pt.x, y: pt.y };
                unsafe {
                    let _ = h.Drop(obj, &p, eff);
                }
            }
        }
    }

    impl IDropTarget_Impl for DropT_Impl {
        fn DragEnter(
            &self,
            o: Ref<'_, IDataObject>,
            k: MODIFIERKEYS_FLAGS,
            pt: &POINTL,
            e: *mut DROPEFFECT,
        ) -> Result<()> {
            *self.dragged.borrow_mut() = o.ok().and_then(hdrop_paths).unwrap_or_default();
            unsafe {
                self.offer(k, pt, e);
                if let (Some(h), Ok(obj)) = (&self.helper, o.ok()) {
                    let p = POINT { x: pt.x, y: pt.y };
                    let _ = h.DragEnter(HWND(self.own as *mut c_void), obj, &p, *e);
                }
            }
            Ok(())
        }
        fn DragOver(&self, k: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
            unsafe {
                self.offer(k, pt, e);
                if let Some(h) = &self.helper {
                    let p = POINT { x: pt.x, y: pt.y };
                    let _ = h.DragOver(&p, *e);
                }
            }
            Ok(())
        }
        fn DragLeave(&self) -> Result<()> {
            self.unlight();
            if let Some(h) = &self.helper {
                unsafe {
                    let _ = h.DragLeave();
                }
            }
            Ok(())
        }
        fn Drop(&self, o: Ref<'_, IDataObject>, k: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
            let to = self.target(pt);
            self.unlight();
            if super::desk::dragging() {
                // desktop icons dropped back on the desktop: a move of the icons, not of the files (the dragger finishes it)
                super::desk::dropped_here((pt.x, pt.y), ctrl(k));
                unsafe { *e = DROPEFFECT_NONE };
                self.notify_drop(&o, pt, DROPEFFECT_NONE);
                return Ok(());
            }
            let Some(to) = to else {
                unsafe { *e = DROPEFFECT_NONE };
                self.notify_drop(&o, pt, DROPEFFECT_NONE);
                return Ok(());
            };
            let todo = super::ops::drop_on(hdrop_paths(o.ok()?)?, &to, ctrl(k));
            unsafe { *e = effect(&todo) };
            self.notify_drop(&o, pt, effect(&todo));
            if todo.run(self.main as _, OURS.get()) { Ok(()) } else { Err(E_FAIL.into()) }
        }
    }

    pub fn register_drop(list: *mut c_void, main: isize) -> Result<()> {
        let helper =
            unsafe { CoCreateInstance::<_, IDropTargetHelper>(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok() };
        let t: IDropTarget =
            DropT { main, own: list as isize, dragged: Default::default(), lit: std::cell::Cell::new(-1), helper }
                .into();
        unsafe { RegisterDragDrop(HWND(list), &t) }
    }

    /// Files dropped onto a tab go into that tab's folder; held over another tab for a moment, that tab opens, so they
    /// can be dropped into its list (or a second window's) instead.
    #[implement(IDropTarget)]
    struct TabDrop {
        main: isize,
        chrome: isize,
        first: std::cell::RefCell<Option<PathBuf>>,
    }

    thread_local! { static OVER: std::cell::Cell<Option<(usize, std::time::Instant)>> = const { std::cell::Cell::new(None) }; }

    impl TabDrop {
        /// The tab under the drag and its folder, when something can be dropped there (not into an open archive).
        fn target(&self, pt: &POINTL) -> Option<(usize, PathBuf)> {
            let _top = super::panes::leave(); // the tabs are the focused pane's, wherever the drag started
            let mut p = windows_sys::Win32::Foundation::POINT { x: pt.x, y: pt.y };
            let i = unsafe {
                windows_sys::Win32::Graphics::Gdi::ScreenToClient(self.chrome as _, &mut p);
                super::ui::tab_at(self.chrome as _, p.x, p.y)?
            };
            let dir = super::ST.with(|c| c.try_borrow().ok().and_then(|s| s.tabs.get(i).cloned()))?;
            dir.is_dir().then_some((i, dir))
        }

        fn over(&self, k: MODIFIERKEYS_FLAGS, pt: &POINTL) -> DROPEFFECT {
            let Some((i, _)) = self.target(pt) else {
                OVER.set(None);
                return DROPEFFECT_NONE;
            };
            let _top = super::panes::leave();
            let active = super::ST.with(|c| c.try_borrow().map_or(i, |s| s.active));
            match OVER.get() {
                Some((j, since)) if j == i => {
                    if i != active && since.elapsed().as_millis() > 700 {
                        // the tab opens under the pointer, like a browser's
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(self.main as *mut c_void)),
                                super::ui::WM_UI,
                                WPARAM(super::ui::TAB_SHOW),
                                LPARAM(i as isize),
                            );
                        }
                        OVER.set(None);
                    }
                }
                _ => OVER.set(Some((i, std::time::Instant::now()))),
            }
            if super::ops::copies(
                self.first.borrow().as_ref(),
                &self.target(pt).map(|t| t.1).unwrap_or_default(),
                ctrl(k),
            ) {
                DROPEFFECT_COPY
            } else {
                DROPEFFECT_MOVE
            }
        }
    }

    impl IDropTarget_Impl for TabDrop_Impl {
        fn DragEnter(
            &self,
            o: Ref<'_, IDataObject>,
            k: MODIFIERKEYS_FLAGS,
            pt: &POINTL,
            e: *mut DROPEFFECT,
        ) -> Result<()> {
            *self.first.borrow_mut() = o.ok().ok().and_then(|o| hdrop_paths(o).ok()).and_then(|v| v.into_iter().next());
            unsafe { *e = self.over(k, pt) };
            Ok(())
        }
        fn DragOver(&self, k: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
            unsafe { *e = self.over(k, pt) };
            Ok(())
        }
        fn DragLeave(&self) -> Result<()> {
            OVER.set(None);
            Ok(())
        }
        fn Drop(&self, o: Ref<'_, IDataObject>, k: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
            OVER.set(None);
            unsafe { *e = DROPEFFECT_NONE };
            let Some((_, to)) = self.target(pt) else { return Ok(()) };
            let todo = super::ops::drop_on(hdrop_paths(o.ok()?)?, &to, ctrl(k));
            unsafe { *e = effect(&todo) };
            if todo.run(self.main as _, OURS.get()) { Ok(()) } else { Err(E_FAIL.into()) }
        }
    }

    pub fn register_tab_drop(chrome: *mut c_void, main: isize) -> Result<()> {
        let t: IDropTarget = TabDrop { main, chrome: chrome as isize, first: Default::default() }.into();
        unsafe { RegisterDragDrop(HWND(chrome), &t) }
    }
}

/// Ctrl+Backspace in an edit box (it arrives as WM_CHAR 0x7F): deletes back to the start of the previous word.
unsafe fn delete_word(h: HWND) {
    unsafe {
        let (mut a, mut b) = (0u32, 0u32);
        SendMessageW(h, EM_GETSEL, &mut a as *mut u32 as usize, &mut b as *mut u32 as isize);
        if a == b {
            let n = GetWindowTextLengthW(h) as usize;
            let mut buf = vec![0u16; n + 1];
            GetWindowTextW(h, buf.as_mut_ptr(), n as i32 + 1);
            let mut i = a as usize;
            while i > 0 && buf[i - 1] == b' ' as u16 {
                i -= 1;
            }
            while i > 0 && buf[i - 1] != b' ' as u16 {
                i -= 1;
            }
            SendMessageW(h, EM_SETSEL, i, a as isize);
        }
        SendMessageW(h, EM_REPLACESEL, 1, w("").as_ptr() as isize);
    }
}

/// Named shell locations arrive as `::{GUID}` or `shell:...`, not file-system paths.
fn namespace_target() -> Option<String> {
    env::args().skip(1).find_map(|a| {
        let t = a.trim_matches('"').rsplit(',').next().unwrap_or("").to_string(); // `/e,::{...}`
        let l = t.to_lowercase();
        (l.starts_with("::{") || l.starts_with("shell:")).then_some(t)
    })
}

/// `--bin`, or the Recycle Bin's own address (`::{645FF040-...}`, `shell:RecycleBinFolder`) from Start, search or a shortcut.
fn bin_wanted() -> bool {
    env::args().any(|a| a == "--bin")
        || namespace_target().is_some_and(|t| {
            let l = t.to_lowercase();
            l.contains("645ff040-5081-101b-9f08-00aa002f954e") || l.ends_with("recyclebinfolder")
        })
}

fn main() {
    if env::args().nth(1).as_deref() == Some("--settings") {
        return winrust_common::settings::open_and_wait(&env::args().nth(2).unwrap_or_default());
    }
    winrust_common::eco::startup(); // the desktop at sign-in, and every window
    let bin = bin_wanted();
    if let Some(t) = namespace_target().filter(|t| !bin && !is_this_pc_address(t)) {
        // control.exe opens its own window; explorer.exe given a namespace address opens it directly (no folder verb involved)
        // Only the "open" verb of folders is ours: control.exe and explorer.exe <address> both come back here through it
        // (an endless control.exe <-> rust-explorer loop, flickering cursor). The "explore" verb still has Explorer's own
        // handler, so it shows the panel / Recycle Bin in a real Explorer window. The hop mark stops any loop that remains.
        if env::var_os("RX_NS_HOP").is_none() {
            let addr = if t.starts_with("::") { format!("shell:{t}") } else { t };
            unsafe { env::set_var("RX_NS_HOP", "1") }; // inherited by whatever the shell starts from here
            let (f, v) = (w(&addr), w("explore"));
            let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
            sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
            sei.fMask = 0x0000_0100 | 0x0000_0400; // SEE_MASK_NOASYNC (we exit right after) | SEE_MASK_FLAG_NO_UI
            sei.lpVerb = v.as_ptr();
            sei.lpFile = f.as_ptr();
            sei.nShow = SW_SHOWNORMAL;
            unsafe { ShellExecuteExW(&mut sei) };
        }
        return;
    }
    let new_window = env::args().skip(1).any(|arg| arg == "--new-window");
    let desktop = env::args().nth(1).as_deref() == Some("--desktop");
    if !bin && !new_window && !desktop && single_marker().exists() && window::give_to_open_window() {
        return;
    }
    sh::init();
    unsafe {
        // DPI awareness is declared in the manifest. The screen DPI is just the startup default.
        ui::init_scale();
        ui::gdiplus_start();
        ui::dark_mode();
        InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        });
        if bin {
            sh::init();
            return recycle::run();
        } // OLE: for dragging out
        if desktop { desk::run() } else { window::run() }
    }
}

/// The messages of the window until it closes. `ours`: a key it takes before the control that has the focus.
fn pump(ours: impl Fn(&MSG) -> bool) {
    unsafe {
        let mut msg = std::mem::zeroed();
        while GetMessageW(&mut msg, 0 as _, 0, 0) > 0 {
            if !ours(&msg) {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn start_args_selects_files_and_folders_from_any_explorer_syntax() {
        let parse = |items: &[&str]| super::parse_start_target(items.iter().map(|s| s.to_string()));
        assert_eq!(
            parse(&["/select,C:\\Users\\Alice\\file.txt"]),
            (PathBuf::from("C:\\Users\\Alice"), Some("file.txt".into()))
        );
        assert_eq!(
            parse(&["/select", "C:\\Users\\Alice\\My Folder"]),
            (PathBuf::from("C:\\Users\\Alice"), Some("My Folder".into()))
        );
        assert_eq!(
            parse(&["/n", "/select,\"D:\\Media\\clip.mp4\""]),
            (PathBuf::from("D:\\Media"), Some("clip.mp4".into()))
        );
        assert_eq!(
            parse(&["/e,/select,D:\\Projects\\WinRust\\"]),
            (PathBuf::from("D:\\Projects"), Some("WinRust".into()))
        );
        assert_eq!(
            parse(&["--select=C:\\Program", "Files\\App\\app.exe"]),
            (PathBuf::from("C:\\Program Files\\App"), Some("app.exe".into()))
        );
        assert_eq!(parse(&["D:\\Folder\\"]), (PathBuf::from("D:\\Folder"), None));
        assert_eq!(parse(&["C:\\"]), (PathBuf::from("C:\\"), None));
    }

    #[test]
    fn new_window_keeps_the_default_folder_and_file_selection() {
        use std::path::PathBuf;
        let parse = |args: &[&str]| super::parse_start_target(args.iter().map(|a| (*a).to_string()));
        assert_eq!(parse(&["--new-window"]), (PathBuf::from(r"C:\"), None));
        assert_eq!(parse(&[r"D:\my folder", "--new-window"]), (PathBuf::from(r"D:\my folder"), None));
        assert_eq!(parse(&["--select", "Cargo.toml", "--new-window"]), (PathBuf::new(), Some("Cargo.toml".into())));
    }
    #[test]
    fn a_zip_opens_like_a_folder_and_gives_real_files() {
        let d = std::env::temp_dir().join(format!("rx-zipview-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("f.txt"), "hello").unwrap();
        let z = d.join("a.zip");
        let mut w = zipx::Writer::new(fs::File::create(&z).unwrap());
        w.add_prepared(zipx::prepare("inner/f.txt".into(), &d.join("f.txt")).unwrap()).unwrap();
        w.add_prepared(zipx::prepare("top.txt".into(), &d.join("f.txt")).unwrap()).unwrap();
        w.finish().unwrap();
        let names = |dir: &PathBuf| {
            listing::read(dir)
                .unwrap()
                .rows
                .into_iter()
                .map(|r| format!("{}{}", r.name, if r.is_dir() { "/" } else { "" }))
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&z), ["inner/", "top.txt"]); // folders first
        assert_eq!(names(&z.join("inner")), ["f.txt"]);
        assert!(listing::read(&d.join("nothing.zip")).is_err());
        let paths = [z.join("inner").join("f.txt"), z.join("top.txt")];
        let real = real_paths(&paths).unwrap();
        assert!(real.iter().all(|p| p.is_file() && fs::read_to_string(p).unwrap() == "hello"), "{real:?}");
        assert_eq!(real_paths(&[d.join("f.txt")]).unwrap(), [d.join("f.txt")], "ordinary files stay as they are");
        assert!(
            zip_names(&[z.join("top.txt"), d.join("f.txt")]).is_none(),
            "mixed selections are not archive selections"
        );
        let _ = fs::remove_dir_all(&d);
        let _ = fs::remove_dir_all(real[0].parent().unwrap());
    }

    /// By hand (needs the real shell): `cargo test -p rust-explorer system_zip -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn system_zip_is_not_in_the_menu() {
        sh::init();
        let f = std::env::temp_dir().join("rx-menu-dump.txt");
        std::fs::write(&f, "x").unwrap();
        let menu = sh::menu_dump(std::slice::from_ref(&f));
        let _ = std::fs::remove_file(f);
        println!(
            "{}",
            menu.join(
                "
"
            )
        );
        assert!(
            menu.iter().any(|l| l.contains("Se&nd to")
                || l.contains("Send to")
                || l.contains("&Delete")
                || l.contains("Delete")),
            "the menu is there"
        );
        if let Some(n) = sh::system_zip_name() {
            assert!(!menu.iter().any(|l| l.trim().starts_with(&n)), "{n} should be gone");
        }
    }

    use super::*;

    fn r(name: &str, dir: bool, size: u64, time: u64) -> Row {
        Row { size, time, ..Row::entry(dir, name.into()) }
    }
    fn names(v: &[Row]) -> Vec<&str> {
        v.iter().map(|r| r.name.as_str()).collect()
    }

    /// A folder name full of what cmd and PowerShell treat as code: both consoles must land in it and run nothing else.
    #[test]
    fn admin_consoles_take_any_folder_name_literally() {
        use std::os::windows::process::CommandExt;
        assert_eq!(ps_cd("a’b'c"), "Set-Location -LiteralPath 'a’’b''c'"); // the console output below is ASCII only
        // the long form: CI's temp folder is a short name (RUNNER~1), which PowerShell prints expanded
        let tmp = fs::canonicalize(env::temp_dir()).unwrap().to_string_lossy().trim_start_matches(r"\\?\").to_string();
        let d = PathBuf::from(tmp).join(format!("rx {} a&b'c;d%PATH%e (f)^g!h$i`j", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let sys = PathBuf::from(env::var_os("SystemRoot").unwrap()).join("System32");
        let ds = d.to_string_lossy().into_owned();
        let out = std::process::Command::new(sys.join("cmd.exe"))
            .raw_arg(format!("{} && cd", cmd_args(&ds)))
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).lines().find(|l| !l.trim().is_empty()).map(str::trim),
            Some(ds.as_str())
        );
        let out = std::process::Command::new(sys.join(r"WindowsPowerShell\v1.0\powershell.exe"))
            .raw_arg(format!("-NoProfile -Command \"{}; (Get-Location).Path\"", ps_cd(&ds)))
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let _ = fs::remove_dir(&d);
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), ds);
        assert!(!console_dir(Path::new(r"Portable devices\Phone")) && !console_dir(&d.join(super::BIN)));
    }

    #[test]
    fn folders_first_then_by_the_chosen_column() {
        let mut v = vec![r("b.txt", false, 5, 1), r("A", true, 0, 2), r("a.txt", false, 9, 3)];
        sort_rows(&mut v, 0, true);
        assert_eq!(names(&v), ["A", "a.txt", "b.txt"]);
        sort_rows(&mut v, 3, false); // biggest first, the folder still on top
        assert_eq!(names(&v), ["A", "a.txt", "b.txt"]);
        sort_rows(&mut v, 1, true); // oldest first
        assert_eq!(names(&v), ["A", "b.txt", "a.txt"]);
    }

    #[test]
    fn search_hit_paths_sort_by_file_name() {
        let mut v = vec![r("C:\\z\\b.txt", false, 1, 1), r("D:\\a\\a.txt", false, 1, 1)];
        sort_rows(&mut v, 0, true);
        assert_eq!(names(&v), ["D:\\a\\a.txt", "C:\\z\\b.txt"]);
    }

    #[test]
    fn history_goes_back_and_forward_and_a_new_visit_drops_the_forward_trail() {
        let mut h = Hist::default();
        for p in ["a", "b", "c"] {
            h.visit(p.into());
        }
        assert_eq!(h.back(), Some("b".into()));
        assert_eq!(h.back(), Some("a".into()));
        assert_eq!(h.back(), None);
        assert_eq!(h.forward(), Some("b".into()));
        h.visit("x".into()); // from b: c is no longer ahead
        assert_eq!(h.forward(), None);
        assert_eq!(h.back(), Some("b".into()));
        h.visit("x".into());
        h.visit("x".into()); // same folder twice is one step
        assert_eq!(h.v.len(), 3);
    }

    #[test]
    fn type_and_size_read_like_explorers() {
        // the tests run in Russian (lang!() in a test build), like Explorer's own Type column
        assert_eq!(type_text("x", true), "Папка с файлами");
        assert_eq!(type_text("a.txt", false), "Файл TXT");
        assert_eq!(type_text("C:\\d\\b.tar.gz", false), "Файл GZ");
        assert_eq!(type_text(".gitignore", false), "Файл"); // a dot file has no extension
        assert_eq!(type_text("Makefile", false), "Файл");
        assert_eq!(size_text(1), "1 KB");
        assert_eq!(size_text(2048), "2 KB");
        assert_eq!(size_text(5 << 20), "5.0 MB");
        assert_eq!(size_text(3 << 30), "3.00 GB");
    }

    #[test]
    fn dates_are_formatted_and_zero_is_blank() {
        assert_eq!(date_text(0), "");
        let t = date_text(132_000_000_000_000_000); // some day in 2019, local time zone
        assert!(t.len() == 16 && t.starts_with("20"), "{t}");
    }
}

#[cfg(test)]
mod search_tests {
    #[test]
    fn local_search_finds_names_below_the_folder() {
        let d = std::env::temp_dir().join(format!("rx-search-test-{}", std::process::id()));
        std::fs::create_dir_all(d.join(r"sub\deep")).unwrap();
        for f in [r"Report.txt", r"sub\notes.md", r"sub\deep\REPORT-2.pdf"] {
            std::fs::write(d.join(f), "x").unwrap();
        }
        let (rows, cut, flipped) = super::local_search(&d, "report");
        let (wrong, _, was_flipped) = super::local_search(&d, "кузщке"); // "report" typed in the Russian layout
        let mut names: Vec<String> = rows
            .iter()
            .map(|r| std::path::Path::new(&r.name).file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(names, ["REPORT-2.pdf", "Report.txt"]); // any case, any depth, absolute paths
        assert!(!cut && !flipped);
        assert!(was_flipped && wrong.len() == 2);
    }

    #[test]
    fn layout_flip_both_ways() {
        assert_eq!(super::flip_layout("сфкпщ"), "cargo");
        assert_eq!(super::flip_layout("ljrevtyns"), "документы");
        assert_eq!(super::flip_layout("Ыфму"), "Save");
    }
}

#[cfg(test)]
mod folder_change_tests {
    #[test]
    fn a_new_file_moves_the_folders_time() {
        let d = std::env::temp_dir().join(format!("winrust-changed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d); // left by a run that died under the same number
        std::fs::create_dir_all(&d).unwrap();
        let before = super::changed_at(&d);
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(d.join("new.txt"), "x").unwrap();
        let after = super::changed_at(&d);
        let _ = std::fs::remove_dir_all(&d);
        assert_ne!(before, after);
    }
}
