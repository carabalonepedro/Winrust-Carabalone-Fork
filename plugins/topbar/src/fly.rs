// Own flyouts instead of the stock Windows ones: Start (search + all apps + power), Wi-Fi, volume, battery
// (+ brightness), calendar. One popup window; what it shows depends on `Kind`.
use super::*;
#[path = "pop.rs"]
mod pop; // Start's own menu
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{
    Condvar, Mutex, OnceLock,
    atomic::{
        AtomicBool, AtomicI32, AtomicIsize, AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    },
    mpsc,
};
use windows_sys::Win32::Graphics::GdiPlus::{GdipDrawLines, GdipFillPolygon, PointF};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Quick,
    Wifi,
    Cal,
    Start,
    Menu, // right-click menu of the bar
    Ntf,  // every notification (notes.rs)
    Use,  // what uses the memory, the processor and Claude's limits (usage.rs)
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    VolSlide,
    Outputs,
    BrightSlide,
    Mute,
    WifiSwitch,
    WifiScan, // look for networks again
    Tile(u8),
    WifiMore,
    Net(usize),
    NetOff,  // the connected network's Disconnect button (shown on hover)
    Ctx(u8), // an item of the Wi-Fi panel's right-click menu
    Settings(&'static str),
    Awake, // keep PC / display awake (replaces PowerToys Awake)
    Menu(u8),
    MenuClose(u8), // the × of a closable menu row
    CalPrev,
    CalNext,
    CalToday,
    CalDay(i32), // a day of the shown month: the reminders below are for it
    RemAdd,
    RemDel(usize), // the picked day's reminder, by row
    Note(u32),     // dismiss this notification
    NoteOpen(u32), // read it in full (#339)
    NoteClear,
    NoteAll, // the panel with all of them
    Ntf(crate::notes::Hit),
    App(usize),    // index into the filtered list
    Power,         // Start's power button: opens the menu with lock, sleep, restart, shut down
    Pop(u8),       // a row of Start's own menu (pop.rs)
    Media(u8),     // quick settings' player: 0 previous, 1 play / pause, 2 next
    Keyboard,      // the on-screen keyboard button in the Start search field
    Store,         // the mod store banner, at the top of Start's app list
    AllApps,       // Start: "All apps ›" on the hub, "‹ Back" on the list of every app
    Recent(usize), // Start's Recommended: a file opened lately
    Use(crate::usage::Hit),
}

/// Start's banner: the mod store lives in the search card (rs-launcher), opened on its "mods" page (hotkey id 3).
unsafe fn open_store() -> bool {
    let h = FindWindowW(wide("rs_launcher").as_ptr(), null());
    if h.is_null() {
        return false;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(h, &mut pid);
    AllowSetForegroundWindow(pid); // the card must take the keyboard
    PostMessageW(h, WM_HOTKEY, 3, 0);
    true
}

/// The touch keyboard (TabTip), else the classic on-screen keyboard. Windows opens it by itself only for the Explorer shell.
pub fn touch_keyboard() {
    let tip = std::env::var_os("CommonProgramFiles")
        .map(|p| std::path::PathBuf::from(p).join(r"microsoft shared\ink\TabTip.exe"));
    let exe = tip.filter(|p| p.is_file()).unwrap_or_else(|| "osk.exe".into());
    let _ = std::process::Command::new(exe).spawn();
}

struct Net {
    ssid: String,
    q: i32,
    secure: bool,
    profile: Option<String>,
    connected: bool,
    auth: i32,
    g: windows_sys::core::GUID, // the adapter that sees it
}

struct Conn {
    ssid: String,
    auth: i32,
    q: i32,
    rx: u32, // Mbps
    tx: u32,
    phy: &'static str,
}

fn auth_name(a: i32) -> &'static str {
    match a {
        1 => {
            t!("Открытая", "Open", ja: "オープン", pt: "Aberta", zh: "开放", es: "Abrir", de: "Offen", tr: "Aç", tw: "開放")
        }
        2 => "WEP",
        3 => "WPA",
        4 => "WPA‑Personal",
        6 => "WPA2",
        7 => "WPA2‑Personal",
        8 => "WPA3",
        9 => "WPA3‑Personal",
        _ => {
            t!("Защищено", "Secured", ja: "保護あり", pt: "Protegida", zh: "已加密", es: "Protegida", de: "Gesichert", fr: "Sécurisé", tr: "Güvenli", tw: "已加密")
        }
    }
}

fn phy_name(t: i32) -> &'static str {
    match t {
        7 => "Wi‑Fi 4",
        8 => "Wi‑Fi 5",
        10 => "Wi‑Fi 6",
        11 => "Wi‑Fi 7",
        4..=6 => "802.11a/b/g",
        _ => "Wi‑Fi",
    }
}

#[derive(Clone)]
struct AppEntry {
    name: String,
    lower: String,
    initials: String,
    path: Vec<u16>,
    path_str: String,
    is_store: bool,
    is_group: bool,
    loose: bool, // came with the typed text and goes with it
    kind: What,
}

/// What a row of Start is; the search shows them in this order when the names match equally well.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum What {
    App,
    Setting, // a page of Settings
    Exe,     // a program without a shortcut
    File,
}
const STORE: &str = r"shell:AppsFolder\";

impl AppEntry {
    fn new(name: String, path: Vec<u16>, loose: bool) -> Self {
        let lower = name.to_lowercase();
        let initials: String = lower.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.chars().next()).collect();
        let path_str = wstr(&path);
        let is_store = path_str.starts_with("shell:");
        let is_group = path_str.starts_with(GROUP);
        let kind = if path_str.starts_with("ms-settings:") {
            What::Setting
        } else if !loose {
            What::App
        } else if path_str.to_lowercase().ends_with(".exe") {
            What::Exe
        } else {
            What::File
        };
        Self { name, lower, initials, path, path_str, is_store, is_group, loose, kind }
    }
}

static APPS: Mutex<Vec<AppEntry>> = Mutex::new(Vec::new()); // Start menu shortcuts + precomputed search keys
static APPS_GEN: AtomicU64 = AtomicU64::new(0);
static LAST_APPS_LOAD: AtomicU64 = AtomicU64::new(0);
static APPS_LOADING: AtomicBool = AtomicBool::new(false);
static START_HW: AtomicIsize = AtomicIsize::new(0); // current open Start HWND for background worker notifications
static ICON_PX_ATOM: AtomicI32 = AtomicI32::new(24);
pub static PREVIEW: AtomicBool = AtomicBool::new(false); // `--preview`: stays open without focus
const READS_READY: u32 = WM_APP + 1;
const WIFI_CHANGED: u32 = WM_APP + 2;
const BRIGHTNESS_CHANGED: u32 = WM_APP + 3;
static READ_TARGET: AtomicIsize = AtomicIsize::new(0);
const ROWS: usize = 10;
const WM_APP_ICON: u32 = WM_APP + 20;
const WM_APP_APPS: u32 = WM_APP + 21;
const WM_APP_FOUND: u32 = WM_APP + 22; // pop.rs knows what uninstalls the app
const ICON_CACHE_CAP: usize = 256;

struct IconQueue {
    fifo: VecDeque<(Vec<u16>, i32)>,
    queued: HashSet<Vec<u16>>,
}

static ICON_WORK: OnceLock<(Mutex<IconQueue>, Condvar)> = OnceLock::new();
static ICON_DONE: Mutex<Vec<(Vec<u16>, isize)>> = Mutex::new(Vec::new());
static ICON_POSTED: AtomicBool = AtomicBool::new(false);

fn icon_worker() -> &'static (Mutex<IconQueue>, Condvar) {
    ICON_WORK.get_or_init(|| {
        let pair = (Mutex::new(IconQueue { fifo: VecDeque::new(), queued: HashSet::new() }), Condvar::new());
        std::thread::spawn(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let (lock, cvar) = ICON_WORK.get().unwrap();
            loop {
                let item = {
                    let mut q = lock.lock().unwrap();
                    while q.fifo.is_empty() {
                        q = cvar.wait(q).unwrap();
                    }
                    let it = q.fifo.pop_front().unwrap();
                    q.queued.remove(&it.0);
                    it
                };
                let ic = lnk_icon_at(&item.0, item.1);
                ICON_DONE.lock().unwrap().push((item.0, ic as isize));
                let hw = START_HW.load(Relaxed);
                if hw != 0 && !ICON_POSTED.swap(true, Release) {
                    PostMessageW(hw as HWND, WM_APP_ICON, 0, 0);
                }
            }
        });
        pair
    })
}

fn enqueue_icon(path: Vec<u16>, px: i32) {
    let (lock, cvar) = icon_worker();
    let mut q = lock.lock().unwrap();
    if q.queued.insert(path.clone()) {
        q.fifo.push_back((path, px));
        cvar.notify_one();
    }
}

/// Clears cached Start icons (e.g. when the user changes icon size) so they reload at the new size.
pub unsafe fn clear_icons() {
    ICONS.with_borrow_mut(|m| {
        for (_, ic) in m.drain() {
            if !ic.is_null() {
                DestroyIcon(ic);
            }
        }
    });
    for (_, ic) in ICON_DONE.lock().unwrap().drain(..) {
        if ic != 0 {
            DestroyIcon(ic as HICON);
        }
    }
}
// Start with nothing typed is a hub, as Windows 11's: the pinned apps in a grid, then Recommended (the files opened
// lately), and "All apps ›" for the list of every app. Typing searches, in the list, as before.
const PIN_COLS: usize = 6;
const PIN_H: i32 = 92;
const PIN_Y: i32 = 138;
const PIN_TILE: i32 = 48; // the height an app's icon is centred in
const REC_H: i32 = 56;
const REC_MAX: usize = 8;
const START_W: i32 = 664;
const SIDE: i32 = 26; // Start's side margin

/// The hub: Start open with nothing typed and not switched to All apps.
fn hub() -> bool {
    VIEW.get() == 0 && QUERY.with_borrow(|q| q.is_empty())
}
fn all_apps() -> bool {
    VIEW.get() == 1 && QUERY.with_borrow(|q| q.is_empty())
}
fn pin_count() -> usize {
    PINNED.lock().unwrap().len()
}
/// The page shown: the last one when the one it was on is gone (its apps were unpinned).
fn pin_page() -> usize {
    PIN_PAGE.get().min(pin_count().div_ceil(PIN_COLS * pin_max()).saturating_sub(1))
}
/// Rows of pinned apps on a page: two above Recommended, all that fit when there is nothing to recommend.
fn pin_max() -> usize {
    let fit = ((start_h() - START_FOOT - PIN_Y) / PIN_H).clamp(1, 4) as usize;
    if RECENT_N.load(Relaxed) == 0 { fit } else { 2 }
}
/// Rows the pinned apps take on the hub: one when they fit in it, and Recommended moves up.
fn pin_rows() -> usize {
    pin_count().div_ceil(PIN_COLS).clamp(1, pin_max())
}
/// Top of Recommended's files; its title is right above.
fn rec_y() -> i32 {
    PIN_Y + pin_rows() as i32 * PIN_H + 44
}
/// Rows of Recommended (two files each) that fit above the bottom line.
fn rec_rows() -> usize {
    ((start_h() - START_FOOT - rec_y()) / REC_H).clamp(0, REC_MAX as i32 / 2) as usize
}
/// The mod store banner: over the search results and the list of every app, not on the hub.
fn store_y() -> Option<i32> {
    let shown = crate::opt(crate::Opt::NoStore) == 0 && !hub();
    shown.then(|| if all_apps() { 134 } else { 88 })
}
/// The app list starts under the store banner, or in its place (#352); All apps has its title row above both.
fn list_y() -> i32 {
    store_y().map_or(if all_apps() { 134 } else { 88 }, |y| y + 62)
}
/// Start's height below its lists: the line with Settings and the power button.
const START_FOOT: i32 = 70;
/// Start's height in logical px: 604, less when that does not fit next to the bar. On 1600x1200 at 175 % (or a bigger
/// scale) the panel began above the top of the screen and the search field was gone (#474). Never under three rows.
fn start_h() -> i32 {
    let room = (unsafe { pop_room() } as f32 / SCALE.get()) as i32;
    room.clamp(196 + 40 * 3 + START_FOOT, 604)
}
/// App rows that fit in Start.
fn start_rows() -> usize {
    rows_in(start_h(), list_y())
}
fn rows_in(h: i32, top: i32) -> usize {
    ((h - top - START_FOOT) / 40).clamp(0, ROWS as i32) as usize
}

thread_local! {
    static FLY: Cell<Option<Kind>> = const { Cell::new(None) };
    static FH: Cell<HWND> = const { Cell::new(null_mut()) };
    static DEACT: Cell<(Option<Kind>, u64)> = const { Cell::new((None, 0)) }; // panel closed by losing focus, and when
    static CAL: Cell<(i32, i32)> = const { Cell::new((2026, 1)) };
    static SELDAY: Cell<(i32, i32, i32)> = const { Cell::new((0, 0, 0)) }; // the day clicked in the month; 0 = today
    static REM_TEXT: RefCell<String> = const { RefCell::new(String::new()) }; // the reminder being typed
    static REM_PAST: Cell<bool> = const { Cell::new(false) }; // the last Add was refused: that time has passed
    static NETS: RefCell<Vec<Net>> = const { RefCell::new(Vec::new()) };
    static CONN: RefCell<Option<Conn>> = const { RefCell::new(None) };
    static NO_ACCESS: Cell<bool> = const { Cell::new(false) };
    static NET_READY: Cell<bool> = const { Cell::new(false) };
    static BRIGHT: Cell<i32> = const { Cell::new(-1) }; // -1 = no controllable display
    static PASS: RefCell<Option<(usize, String)>> = const { RefCell::new(None) };
    static NOTE: RefCell<String> = const { RefCell::new(String::new()) };
    static CONNECTING: RefCell<Option<(String, u64)>> = const { RefCell::new(None) }; // the network being joined and since when: its row animates
    static CTX: RefCell<Option<(String, i32, i32, u64)>> = const { RefCell::new(None) }; // Wi-Fi right-click menu: network (by name: the list reorders), x, y (px), opened at
    static QUERY: RefCell<String> = const { RefCell::new(String::new()) };
    static QUERY_GEN: Cell<u64> = const { Cell::new(0) };
    static PINNED_GEN: Cell<u64> = const { Cell::new(0) };
    static OPEN_GROUP_GEN: Cell<u64> = const { Cell::new(0) };
    static FILTER_CACHE: RefCell<Option<((u64, u64, u64, u64, u8), Vec<usize>)>> = const { RefCell::new(None) };
    static SCROLL: Cell<usize> = const { Cell::new(0) };
    static VIEW: Cell<u8> = const { Cell::new(0) }; // Start with nothing typed: 0 the hub, 1 All apps
    static PIN_PAGE: Cell<usize> = const { Cell::new(0) }; // the hub's page of pinned apps (12 to a page)
    static SELALL: Cell<bool> = const { Cell::new(false) }; // Ctrl+A in the search: the next key replaces the query
    static CARET_AT: Cell<u64> = const { Cell::new(0) }; // last keypress: resets the 530 ms blink cycle
    static ICONS: RefCell<HashMap<Vec<u16>, HICON>> = RefCell::new(HashMap::new()); // by path: the app list is reloaded and reordered
    static SEL: Cell<usize> = const { Cell::new(0) }; // Start: the row Enter opens (arrow keys move it)
    static OVER: Cell<Option<Act>> = const { Cell::new(None) };
    // a pinned app held down: index in the filtered list, where it went down, pointer still on it
    static PIN_PRESS: Cell<Option<(usize, (i32, i32), bool)>> = const { Cell::new(None) };
    static DRAG: Cell<u8> = const { Cell::new(0) }; // 0 none, 1 volume slider, 2 brightness slider
    static MENU_X: Cell<i32> = const { Cell::new(0) };
    static USE_X: Cell<i32> = const { Cell::new(0) }; // the gauge the usage panel stands over
    static CAL_T: Cell<(u64, i32)> = const { Cell::new((0, 0)) }; // the month changed then, 1 forward, -1 back
    static VOL_AT: Cell<[motion::Slide; 2]> = const { Cell::new([motion::Slide::NEW; 2]) }; // where the two slider knobs are drawn
    static FIN: Cell<(i32, i32)> = const { Cell::new((0, 0)) }; // where the open flyout rests
    static FIN_TOP: Cell<bool> = const { Cell::new(false) }; // fixed top rather than fixed bottom on resize
    static T0: Cell<u64> = const { Cell::new(0) }; // when it started opening
    static JUST: RefCell<(String, u64)> = const { RefCell::new((String::new(), 0)) }; // the app pinned last and when: its row pulses
    static GHOST: Cell<(HWND, u64, (i32, i32))> = const { Cell::new((null_mut(), 0, (0, 0))) }; // the closing flyout: window, start, position
    static READ_GENERATION: Cell<u64> = const { Cell::new(0) };
    static SCAN_NETWORKS: Cell<bool> = const { Cell::new(false) };
    static SCAN_SPIN: Cell<u64> = const { Cell::new(0) }; // when the refresh button was pressed
    static NET_READ: RefCell<ReadSlot<NetworkSnapshot>> = const { RefCell::new(ReadSlot::new()) };
    static QUICK_READ: RefCell<ReadSlot<QuickState>> = const { RefCell::new(ReadSlot::new()) };
    static BRIGHT_READ: RefCell<ReadSlot<i32>> = const { RefCell::new(ReadSlot::new()) };
    static QUICK_CACHE: Cell<QuickState> = const { Cell::new(QuickState { access: false, saver: false, night_light: None }) };
}

/// One in-flight query per data source. Opening again or polling while it runs coalesces
/// into one pending read; the UI alone applies replies.
struct ReadSlot<T> {
    requested: bool,
    revision: u64,
    job: Option<ReadJob<T>>,
}

struct ReadJob<T> {
    generation: u64,
    revision: u64,
    rx: mpsc::Receiver<T>,
}

impl<T: Send + 'static> ReadSlot<T> {
    const fn new() -> Self {
        Self { requested: false, revision: 0, job: None }
    }

    fn invalidate(&mut self) {
        self.revision += 1;
    }

    fn take(&mut self, generation: u64) -> Option<T> {
        let job = self.job.as_ref()?;
        let reply = job.rx.try_recv();
        if matches!(reply, Err(mpsc::TryRecvError::Empty)) {
            return None;
        }
        let current = job.generation == generation && job.revision == self.revision;
        self.job = None;
        if current { reply.ok() } else { None }
    }

    fn start(&mut self, generation: u64, read: impl FnOnce() -> T + Send + 'static) -> bool {
        if self.job.is_some() || !self.requested {
            return false;
        }
        self.requested = false;
        let (tx, rx) = mpsc::channel();
        self.job = Some(ReadJob { generation, revision: self.revision, rx });
        thread::spawn(move || {
            if tx.send(read()).is_ok() {
                wake_reads(READS_READY);
            }
        });
        true
    }
}

fn wake_reads(msg: u32) {
    let hw = READ_TARGET.load(Relaxed) as HWND;
    if !hw.is_null() {
        unsafe {
            PostMessageW(hw, msg, 0, 0);
        }
    }
}

fn quick_changed() {
    QUICK_READ.with_borrow_mut(|slot| {
        slot.invalidate();
        slot.requested = true;
    });
    wake_reads(READS_READY);
}

fn networks_changed() {
    NET_READ.with_borrow_mut(|slot| {
        slot.invalidate();
        slot.requested = true;
    });
    wake_reads(READS_READY);
}

/// A radio operation has finished. Ask the current panel for a fresh list, never publish old data.
pub(crate) fn wifi_changed() {
    wake_reads(WIFI_CHANGED);
}

unsafe fn deliver_reads(hw: HWND, k: Kind) {
    let generation = READ_GENERATION.get();
    let quick = QUICK_READ.with_borrow_mut(|slot| slot.take(generation));
    let network = NET_READ.with_borrow_mut(|slot| slot.take(generation));
    let bright = BRIGHT_READ.with_borrow_mut(|slot| slot.take(generation));
    let mut redraw = false;
    if k == Kind::Quick {
        if let Some(s) = quick {
            QUICK_CACHE.set(s);
            redraw = true;
        }
        if let Some(v) = bright.filter(|_| DRAG.get() != 2) {
            BRIGHT.set(v);
            redraw = true;
        }
    }
    if matches!(k, Kind::Quick | Kind::Wifi)
        && PASS.with_borrow(|p| p.is_none())
        && let Some(n) = network
    {
        apply_networks(n);
        redraw = true;
    }
    if redraw {
        resize_state_panel(hw, k);
        InvalidateRect(hw, null(), 0);
    }

    if k == Kind::Quick {
        QUICK_READ.with_borrow_mut(|slot| slot.start(generation, QuickState::read));
        if DRAG.get() != 2 {
            BRIGHT_READ.with_borrow_mut(|slot| slot.start(generation, read_brightness));
        }
    }
    if matches!(k, Kind::Quick | Kind::Wifi) && PASS.with_borrow(|p| p.is_none()) {
        let scan = SCAN_NETWORKS.get();
        if NET_READ.with_borrow_mut(|slot| slot.start(generation, move || unsafe { read_nets(scan) })) {
            SCAN_NETWORKS.set(false);
        }
    }
}

/// January..December in the UI language; Japanese and Chinese name the month by its number (see `month_title`).
fn month_name(m: i32) -> &'static str {
    [
        t!("Январь", "January", ja: "1月", pt: "Janeiro", zh: "1月", es: "Enero", de: "Januar", fr: "Janvier", tr: "Ocak", tw: "1月"),
        t!("Февраль", "February", ja: "2月", pt: "Fevereiro", zh: "2月", es: "Febrero", de: "Februar", fr: "Février", tr: "Şubat", tw: "2月"),
        t!("Март", "March", ja: "3月", pt: "Março", zh: "3月", es: "Marzo", de: "März", fr: "Mars", tr: "Mart", tw: "3月"),
        t!("Апрель", "April", ja: "4月", pt: "Abril", zh: "4月", es: "Abril", fr: "Avril", tr: "Nisan", tw: "4月"),
        t!("Май", "May", ja: "5月", pt: "Maio", zh: "5月", es: "Mayo", de: "Mai", fr: "Mai", tr: "Mayıs", tw: "5月"),
        t!("Июнь", "June", ja: "6月", pt: "Junho", zh: "6月", es: "Junio", de: "Juni", fr: "Juin", tr: "Haziran", tw: "6月"),
        t!("Июль", "July", ja: "7月", pt: "Julho", zh: "7月", es: "Julio", de: "Juli", fr: "Juillet", tr: "Temmuz", tw: "7月"),
        t!("Август", "August", ja: "8月", pt: "Agosto", zh: "8月", es: "Agosto", fr: "Août", tr: "Ağustos", tw: "8月"),
        t!("Сентябрь", "September", ja: "9月", pt: "Setembro", zh: "9月", es: "Septiembre", fr: "Septembre", tr: "Eylül", tw: "9月"),
        t!("Октябрь", "October", ja: "10月", pt: "Outubro", zh: "10月", es: "Octubre", de: "Oktober", fr: "Octobre", tr: "Ekim", tw: "10月"),
        t!("Ноябрь", "November", ja: "11月", pt: "Novembro", zh: "11月", es: "Noviembre", fr: "Novembre", tr: "Kasım", tw: "11月"),
        t!("Декабрь", "December", ja: "12月", pt: "Dezembro", zh: "12月", es: "Diciembre", de: "Dezember", fr: "Décembre", tr: "Aralık", tw: "12月"),
    ][(m.clamp(1, 12) - 1) as usize]
}

/// The calendar header: "Сентябрь 2026", "2026年9月".
fn month_title(y: i32, m: i32) -> String {
    match winrust_common::lang!() {
        winrust_common::Lang::Ja | winrust_common::Lang::Zh | winrust_common::Lang::ZhTw => format!("{y}年{m}月"),
        _ => format!("{} {y}", month_name(m)),
    }
}

/// Weekday initials of the calendar's first row, Monday first.
pub(crate) fn weekday_initials() -> [&'static str; 7] {
    [
        t!("Пн", "Mo", ja: "月", pt: "seg", zh: "一", es: "Lu", fr: "Lu", tr: "Pt", tw: "一"),
        t!("Вт", "Tu", ja: "火", pt: "ter", zh: "二", es: "Ma", de: "Di", fr: "Ma", tr: "Sa", tw: "二"),
        t!("Ср", "We", ja: "水", pt: "qua", zh: "三", es: "Mi", de: "Mi", fr: "Me", tr: "Ça", tw: "三"),
        t!("Чт", "Th", ja: "木", pt: "qui", zh: "四", es: "Ju", de: "Do", fr: "Je", tr: "Pe", tw: "四"),
        t!("Пт", "Fr", ja: "金", pt: "sex", zh: "五", es: "Vi", fr: "Ve", tr: "Cu", tw: "五"),
        t!("Сб", "Sa", ja: "土", pt: "sáb", zh: "六", es: "Sá", tr: "Ct", tw: "六"),
        t!("Вс", "Su", ja: "日", pt: "dom", zh: "日", es: "Do", de: "So", fr: "Di", tr: "Pz", tw: "日"),
    ]
}

// ---------- data ----------

/// Background: collects the Start menu shortcuts and precomputes search keys.
pub fn load_apps() {
    if APPS_LOADING.swap(true, Acquire) {
        return;
    }
    fn walk(dir: &std::path::Path, depth: u8, out: &mut Vec<AppEntry>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() && depth < 4 {
                walk(&p, depth + 1, out);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                let name = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
                let entry = AppEntry::new(name, wide(&p.to_string_lossy()), false);
                if !entry.lower.contains("uninstall") {
                    out.push(entry);
                }
            }
        }
    }
    let mut v = Vec::new();
    for (var, sub) in [
        ("ProgramData", r"Microsoft\Windows\Start Menu\Programs"),
        ("APPDATA", r"Microsoft\Windows\Start Menu\Programs"),
    ] {
        if let Some(b) = std::env::var_os(var) {
            walk(&PathBuf::from(b).join(sub), 0, &mut v);
        }
    }
    // Store apps (Settings, Calculator, Terminal, Photos...) have no .lnk: the shell's Apps folder lists them
    let have: HashSet<String> = v.iter().map(|a| a.lower.clone()).collect();
    for (name, id) in apps_folder() {
        let ok = id.contains('!')
            || (id.len() >= 4 && id[id.len() - 4..].eq_ignore_ascii_case(".exe"))
            || id.starts_with("Microsoft.Windows."); // apps, not docs / web links
        if ok {
            let entry = AppEntry::new(name, wide(&format!(r"shell:AppsFolder\{id}")), false);
            if !have.contains(&entry.lower) && !entry.lower.contains("uninstall") {
                v.push(entry);
            }
        }
    }
    // the classic panels Windows' own search finds and neither list above has (#307)
    let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    for (name, file) in [
        (
            t!("Программы и компоненты", "Programs and Features", ja: "プログラムと機能", pt: "Programas e Recursos", zh: "程序和功能", es: "Programas y características", de: "Programme und Features", fr: "Programmes et fonctionnalités", tr: "Programlar ve Özellikler", tw: "程式和功能"),
            "appwiz.cpl",
        ),
        (
            t!("Диспетчер устройств", "Device Manager", ja: "デバイス マネージャー", pt: "Gerenciador de Dispositivos", zh: "设备管理器", es: "Administrador de dispositivos", de: "Geräte-Manager", fr: "Gestionnaire de périphériques", tr: "Aygıt Yöneticisi", tw: "裝置管理員"),
            "devmgmt.msc",
        ),
        (
            t!("Управление дисками", "Disk Management", ja: "ディスクの管理", pt: "Gerenciamento de Disco", zh: "磁盘管理", es: "Administración de discos", de: "Datenträgerverwaltung", fr: "Gestion des disques", tr: "Disk Yönetimi", tw: "磁碟管理"),
            "diskmgmt.msc",
        ),
        (
            t!("Сетевые подключения", "Network Connections", ja: "ネットワーク接続", pt: "Conexões de Rede", zh: "网络连接", es: "Conexiones de red", de: "Netzwerkverbindungen", fr: "Connexions réseau", tr: "Ağ Bağlantıları", tw: "網路連線"),
            "ncpa.cpl",
        ),
        (
            t!("Свойства системы", "System Properties", ja: "システムのプロパティ", pt: "Propriedades do Sistema", zh: "系统属性", es: "Propiedades del sistema", de: "Systemeigenschaften", fr: "Propriétés système", tr: "Sistem Özellikleri", tw: "系統內容"),
            "sysdm.cpl",
        ),
    ] {
        v.push(AppEntry::new(name.to_string(), wide(&format!(r"{sys}\System32\{file}")), false));
    }
    v.extend(settings_pages().into_iter().map(|(name, uri)| AppEntry::new(name.into(), wide(uri), false)));
    // with wintools installed, list its programs instead of the ones it replaces
    if std::env::var_os("ProgramFiles").is_some_and(|p| PathBuf::from(p).join(r"wintools\wintools.exe").is_file()) {
        v.retain(|a| !replaced_by_wintools(&a.path_str));
    }
    v.sort_unstable_by(|a, b| a.lower.cmp(&b.lower));
    v.dedup_by(|a, b| a.lower == b.lower);
    // a row for every Start menu folder with several apps in it (#273): "group:<folder>" opens and closes it
    let mut count = std::collections::BTreeMap::<String, u32>::new();
    v.iter().filter_map(|a| group_of(&a.path_str).map(str::to_string)).for_each(|g| *count.entry(g).or_default() += 1);
    v.extend(count.into_iter().filter(|c| c.1 > 1).map(|(g, _)| {
        let id = wide(&format!("{GROUP}{g}"));
        AppEntry::new(g, id, false)
    }));
    v.sort_unstable_by(|a, b| a.lower.cmp(&b.lower));
    *TARGETS.lock().unwrap() = v
        .iter()
        .filter(|a| a.path_str.to_lowercase().ends_with(".lnk"))
        .map(|a| unsafe { crate::lnk_target(&a.path) })
        .filter(|t| !t.is_empty())
        .collect();
    store_pins(&v);
    // Pre-warm icons for the first visible rows so opening Start shows icons immediately with zero UI stutter.
    let px = ICON_PX_ATOM.load(Relaxed).max(16);
    let warm: Vec<Vec<u16>> = {
        let pinned = PINNED.lock().unwrap();
        if pinned.is_empty() {
            v.iter().filter(|a| !a.is_group).take(ROWS).map(|a| a.path.clone()).collect()
        } else {
            pinned.iter().take(ROWS).map(|p| wide(p)).collect()
        }
    };
    *APPS.lock().unwrap() = v;
    APPS_GEN.fetch_add(1, Release);
    LAST_APPS_LOAD.store(unsafe { now_ms() }, Relaxed);
    APPS_LOADING.store(false, Release);
    for path in warm {
        enqueue_icon(path, px);
    }
    let hw = START_HW.load(Relaxed);
    if hw != 0 {
        unsafe { PostMessageW(hw as HWND, WM_APP_APPS, 0, 0) };
    }
}

static TARGETS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new()); // the exes of the Start menu's shortcuts, lower-case

/// The pages of Settings that people look for by name.
fn settings_pages() -> [(&'static str, &'static str); 14] {
    [
        (
            t!("Экран", "Display", ja: "ディスプレイ", pt: "Tela e resolução", zh: "屏幕", es: "Pantalla", de: "Anzeige", fr: "Affichage", tr: "Ekran", tw: "顯示器"),
            "ms-settings:display",
        ),
        (
            t!("Звук", "Sound", ja: "サウンド", pt: "Som", zh: "声音", es: "Sonido", de: "Sound", fr: "Son", tr: "Ses", tw: "音效"),
            "ms-settings:sound",
        ),
        (
            t!("Bluetooth и устройства", "Bluetooth and devices", ja: "Bluetooth とデバイス", pt: "Bluetooth e dispositivos", zh: "蓝牙和设备", es: "Bluetooth y dispositivos", de: "Bluetooth und Geräte", fr: "Bluetooth et appareils", tr: "Bluetooth ve cihazlar", tw: "藍牙與裝置"),
            "ms-settings:bluetooth",
        ),
        (
            t!("Сеть и интернет", "Network and internet", ja: "ネットワークとインターネット", pt: "Rede e internet", zh: "网络和 Internet", es: "Red e Internet", de: "Netzwerk und Internet", fr: "Réseau et Internet", tr: "Ağ ve internet", tw: "網路和網際網路"),
            "ms-settings:network-status",
        ),
        (
            t!("Персонализация", "Personalization", ja: "個人用設定", pt: "Personalização", zh: "个性化", es: "Personalización", de: "Personalisierung", fr: "Personnalisation", tr: "Kişiselleştirme", tw: "個人化"),
            "ms-settings:themes",
        ),
        (
            t!("Установленные приложения", "Installed apps", ja: "インストールされているアプリ", pt: "Programas instalados", zh: "安装的应用", es: "Aplicaciones instaladas", de: "Installierte Apps", fr: "Applications installées", tr: "Yüklü uygulamalar", tw: "已安裝的應用程式"),
            "ms-settings:appsfeatures",
        ),
        (t!("Центр обновления Windows", "Windows Update", zh: "Windows 更新"), "ms-settings:windowsupdate"),
        (
            t!("Питание и спящий режим", "Power and sleep", ja: "電源とスリープ", pt: "Energia e suspensão", zh: "电源和睡眠", es: "Energía y suspensión", de: "Energie und Standby", fr: "Alimentation et veille", tr: "Güç ve uyku", tw: "電源與睡眠"),
            "ms-settings:powersleep",
        ),
        (
            t!("Уведомления", "Notifications", ja: "通知", pt: "Notificações", zh: "通知", es: "Notificaciones", de: "Benachrichtigungen", tr: "Bildirimler", tw: "通知"),
            "ms-settings:notifications",
        ),
        (
            t!("Память устройства", "Storage", ja: "ストレージ", pt: "Armazenamento", zh: "存储", es: "Almacenamiento", de: "Speicher", fr: "Stockage", tr: "Depolama", tw: "儲存空間"),
            "ms-settings:storagesense",
        ),
        (
            t!("Дата и время", "Date and time", ja: "日付と時刻", pt: "Data e hora", zh: "日期和时间", es: "Fecha y hora", de: "Datum und Uhrzeit", fr: "Date et heure", tr: "Tarih ve saat", tw: "日期和時間"),
            "ms-settings:dateandtime",
        ),
        (
            t!("Язык и регион", "Language and region", ja: "言語と地域", pt: "Idioma e região", zh: "语言和区域", es: "Idioma y región", de: "Sprache und Region", fr: "Langue et région", tr: "Dil ve bölge", tw: "語言與地區"),
            "ms-settings:regionlanguage",
        ),
        (
            t!("Мышь", "Mouse", ja: "マウス", zh: "鼠标", es: "Ratón", de: "Maus", fr: "Souris", tr: "Fare", tw: "滑鼠"),
            "ms-settings:mousetouchpad",
        ),
        (
            t!("О системе", "About this PC", ja: "バージョン情報", pt: "Sobre este PC", zh: "关于此电脑", es: "Acerca de este PC", de: "Info zu diesem PC", fr: "À propos de ce PC", tr: "Bu bilgisayar hakkında", tw: "關於此電腦"),
            "ms-settings:about",
        ),
    ]
}

/// A path into a Store app's protected folder has neither the app's icon nor its name, and it changes with every update:
/// the same app as the shell lists it. None for anything else.
fn store_app<'a>(path: &str, apps: &'a [AppEntry]) -> Option<&'a AppEntry> {
    let prefix = format!("{STORE}{}!", crate::msix_family(path)?.0).to_lowercase();
    let stem = path.rsplit('\\').next()?.split('.').next()?.to_lowercase();
    let mut own = apps.iter().filter(|a| a.path_str.to_lowercase().starts_with(&prefix));
    own.clone().find(|a| a.lower.starts_with(&stem)).or_else(|| own.next())
}

/// Pinned apps that are such paths (WhatsApp, pinned from its window's button, had a blank icon) get their app's address.
fn store_pins(apps: &[AppEntry]) {
    let mut g = PINNED.lock().unwrap();
    let mut next: Vec<String> = Vec::new();
    for p in g.iter() {
        let p = store_app(p, apps).map_or_else(|| p.clone(), |a| a.path_str.clone());
        if !next.contains(&p) {
            next.push(p);
        }
    }
    if *g != next {
        let _ = std::fs::write(pin_file(), next.join("\n"));
        *g = next;
    }
}

/// A Start entry of a Microsoft program that wintools stands in for.
fn replaced_by_wintools(path: &str) -> bool {
    let p = path.to_lowercase();
    [
        "microsoft.windowscalculator_",
        "microsoft.windowsnotepad_",
        "microsoft.zunemusic_",
        r"\devmgmt.msc",
        r"\diskmgmt.msc",
        r"\notepad.lnk",
        r"\calculator.lnk",
        r"\registry editor.lnk",
        r"\event viewer.lnk",
        r"\windows media player legacy.lnk",
    ]
    .iter()
    .any(|x| p.contains(x))
}

const GROUP: &str = "group:";
static OPEN_GROUP: Mutex<String> = Mutex::new(String::new());

/// The Start menu folder a shortcut sits in (the first one below "Programs").
fn group_of(path: &str) -> Option<&str> {
    path.split_once(r"\Start Menu\Programs\")?.1.split_once('\\').map(|p| p.0)
}

/// The list with nothing typed: `first` (the pinned apps), then loose apps and folders A to Z; the open folder's apps under it.
fn grouped(paths: &[String], first: Vec<usize>, open: &str) -> Vec<usize> {
    let has_row = |g: &str| paths.iter().any(|p| p.strip_prefix(GROUP) == Some(g));
    let mut v = first;
    let pinned = v.len();
    for i in 0..paths.len() {
        if v[..pinned].contains(&i) || group_of(&paths[i]).is_some_and(has_row) {
            continue;
        }
        v.push(i);
        if let Some(g) = paths[i].strip_prefix(GROUP).filter(|g| *g == open) {
            let own: Vec<usize> =
                (0..paths.len()).filter(|&k| group_of(&paths[k]) == Some(g) && !v[..pinned].contains(&k)).collect();
            v.extend(own);
        }
    }
    v
}

/// (display name, app id) of everything in the shell's Apps folder (what the Windows Start menu lists).
pub fn apps_folder() -> Vec<(String, String)> {
    use windows::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{
            BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SHGetKnownFolderItem,
            SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
        },
    };
    let mut out = vec![];
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); // this runs on its own thread
        let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) else {
            return out;
        };
        let Ok(en) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
        loop {
            let mut items = [None];
            let mut got = 0u32;
            if en.Next(&mut items, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(it) = items[0].take() else { break };
            let name = |k: SIGDN| {
                it.GetDisplayName(k).ok().map(|p| {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const _));
                    s
                })
            };
            if let (Some(n), Some(id)) = (name(SIGDN_NORMALDISPLAY), name(SIGDN_PARENTRELATIVEPARSING)) {
                out.push((n, id));
            }
        }
    }
    out
}

const EN_CHARS: [char; 33] = [
    'q', 'w', 'e', 'r', 't', 'y', 'u', 'i', 'o', 'p', '[', ']', 'a', 's', 'd', 'f', 'g', 'h', 'j', 'k', 'l', ';', '\'',
    'z', 'x', 'c', 'v', 'b', 'n', 'm', ',', '.', '`',
];
const RU_CHARS: [char; 33] = [
    'й', 'ц', 'у', 'к', 'е', 'н', 'г', 'ш', 'щ', 'з', 'х', 'ъ', 'ф', 'ы', 'в', 'а', 'п', 'р', 'о', 'л', 'д', 'ж', 'э',
    'я', 'ч', 'с', 'м', 'и', 'т', 'ь', 'б', 'ю', 'ё',
];

/// The same keys typed in the other layout: "сркщьу" -> "chrome", "ntktuhfv" -> "телеграм".
fn flip_layout(q: &str) -> String {
    q.chars()
        .map(|c| {
            EN_CHARS
                .iter()
                .position(|&x| x == c)
                .map(|i| RU_CHARS[i])
                .or_else(|| RU_CHARS.iter().position(|&x| x == c).map(|i| EN_CHARS[i]))
                .unwrap_or(c)
        })
        .collect()
}

/// Zero-allocation scorer on precomputed lowercase name and word initials.
fn score_pre(lower: &str, initials: &str, q: &str, q_chars: usize) -> Option<u8> {
    if q.is_empty() {
        return None;
    }
    if lower.starts_with(q) {
        Some(0)
    } else if lower.split(|c: char| !c.is_alphanumeric()).any(|w| !w.is_empty() && w.starts_with(q)) {
        Some(1)
    } else if q_chars >= 2 && initials.starts_with(q) {
        Some(2)
    } else if lower.contains(q) {
        Some(3)
    } else {
        None
    }
}

/// How well an app name matches the query (both lower-case): 0 the name starts with it, 1 a word does, 2 the word
/// initials do ("vsc" = Visual Studio Code), 3 it is somewhere inside; None = no match.
#[cfg_attr(not(test), allow(dead_code))]
fn score(name: &str, q: &str) -> Option<u8> {
    let initials: String = name.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.chars().next()).collect();
    score_pre(name, &initials, q, q.chars().count())
}

// ---------- apps pinned to the Start panel (empty at first; added from right-click menus) ----------

static PINNED: Mutex<Vec<String>> = Mutex::new(Vec::new()); // paths of .lnk / .exe files, in the order they were added

// ---------- Recommended: the files opened lately ----------

#[derive(Clone)]
struct RecentFile {
    name: String,   // "report.pdf"
    path: Vec<u16>, // the shortcut in the Recent folder: opening it opens the file
    when: u64,      // seconds since 1970
}
static RECENT: Mutex<Vec<RecentFile>> = Mutex::new(Vec::new());
static RECENT_N: AtomicU64 = AtomicU64::new(0); // its length: the layout asks for it while the list is locked

/// The newest files in Windows' Recent folder, as Start's Recommended shows them; none when the user turned off "Show
/// recently opened items". Shortcuts to folders (no extension in the name) are left out.
fn load_recent() {
    let on = winrust_common::reg::get_dword(
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced",
        "Start_TrackDocs",
    )
    .unwrap_or(1)
        != 0;
    let mut v: Vec<RecentFile> = Vec::new();
    if let (true, Some(dir)) =
        (on, std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Recent")))
    {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                continue;
            }
            let name = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
            if !name.contains('.') {
                continue; // a folder
            }
            let when = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            v.push(RecentFile { name, path: wide(&p.to_string_lossy()), when });
        }
    }
    v.sort_by_key(|r| std::cmp::Reverse(r.when));
    v.truncate(REC_MAX);
    RECENT_N.store(v.len() as u64, Relaxed);
    *RECENT.lock().unwrap() = v;
}

/// "now", "5 min ago", "3 h ago", "yesterday", "4 days ago".
fn ago(secs: u64) -> String {
    let (m, h, d) = (secs / 60, secs / 3600, secs / 86400);
    if m < 1 {
        t!("только что", "just now", pt: "agora", es: "ahora").to_string()
    } else if h < 1 {
        tf!("{m} мин назад", "{m} min ago", pt: "há {m} min", es: "hace {m} min")
    } else if d < 1 {
        tf!("{h} ч назад", "{h} h ago", pt: "há {h} h", es: "hace {h} h")
    } else if d == 1 {
        t!("вчера", "yesterday", pt: "ontem", es: "ayer").to_string()
    } else {
        tf!("{d} дн. назад", "{d} days ago", pt: "há {d} dias", es: "hace {d} días")
    }
}

/// An icon at the list's size: from the cache, or queued to the background worker (never extracted while painting).
fn app_icon(path: &[u16]) -> HICON {
    let px = icon_px();
    ICONS.with_borrow_mut(|m| {
        if let Some(&ic) = m.get(path) {
            ic
        } else {
            m.insert(path.to_vec(), null_mut());
            enqueue_icon(path.to_vec(), px);
            null_mut()
        }
    })
}

fn pin_file() -> PathBuf {
    appdata_file("topbar-start.txt")
}

fn start_copy_dir() -> PathBuf {
    appdata_file("topbar-start")
}

fn is_in_dir(path: &std::path::Path, dir: &std::path::Path) -> bool {
    let norm = |p: &std::path::Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    path.parent().is_some_and(|parent| norm(parent) == norm(dir))
}

fn is_lnk_in(path: &str, dir: &std::path::Path) -> bool {
    path.to_lowercase().ends_with(".lnk") && is_in_dir(std::path::Path::new(path), dir)
}

fn free_copy_path(src: &std::path::Path, dir: &std::path::Path) -> PathBuf {
    let stem = src.file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("App");
    let first = dir.join(format!("{stem}.lnk"));
    if !first.exists() {
        return first;
    }
    for n in 2..=999 {
        let cand = dir.join(format!("{stem} ({n}).lnk"));
        if !cand.exists() {
            return cand;
        }
    }
    first
}

fn copy_to_start_dir(src: &std::path::Path, start_dir: &std::path::Path) -> Option<String> {
    if !src.is_file() {
        return None;
    }
    std::fs::create_dir_all(start_dir).ok()?;
    let dst = free_copy_path(src, start_dir);
    std::fs::copy(src, &dst).ok()?;
    Some(dst.to_string_lossy().into_owned())
}

fn same_shortcut(a: &std::path::Path, b: &std::path::Path) -> bool {
    if !a.is_file() || !b.is_file() {
        return false;
    }
    let ka = unsafe { crate::pin_key(&wide(&a.to_string_lossy())) };
    let kb = unsafe { crate::pin_key(&wide(&b.to_string_lossy())) };
    if !ka.0.is_empty() && !kb.0.is_empty() {
        return ka == kb;
    }
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(ba), Ok(bb)) => !ba.is_empty() && ba == bb,
        _ => false,
    }
}

fn find_pinned_index(
    list: &[String],
    path: &str,
    pin_dir: &std::path::Path,
    start_dir: &std::path::Path,
) -> Option<usize> {
    if let Some(i) = list.iter().position(|p| p.eq_ignore_ascii_case(path)) {
        return Some(i);
    }
    if is_lnk_in(path, pin_dir) {
        let src = std::path::Path::new(path);
        return list.iter().position(|p| is_lnk_in(p, start_dir) && same_shortcut(src, std::path::Path::new(p)));
    }
    None
}

fn toggle_in_list(
    list: &mut Vec<String>,
    path: &str,
    pin_dir: &std::path::Path,
    start_dir: &std::path::Path,
) -> Option<String> {
    if let Some(i) = find_pinned_index(list, path, pin_dir, start_dir) {
        let removed = list.remove(i);
        if is_lnk_in(&removed, start_dir) {
            let _ = std::fs::remove_file(&removed);
        }
        return None;
    }
    let stored = if is_lnk_in(path, pin_dir) {
        copy_to_start_dir(std::path::Path::new(path), start_dir).unwrap_or_else(|| path.to_string())
    } else {
        path.to_string()
    };
    list.push(stored.clone());
    Some(stored)
}

fn detach_in_list(list: &mut [String], lnk_path: &str, start_dir: &std::path::Path) -> bool {
    let mut changed = false;
    for entry in list.iter_mut() {
        if entry.eq_ignore_ascii_case(lnk_path)
            && let Some(copy) = copy_to_start_dir(std::path::Path::new(lnk_path), start_dir)
        {
            *entry = copy;
            changed = true;
        }
    }
    changed
}

fn repair_list(
    list: &mut [String],
    pin_dir: &std::path::Path,
    start_dir: &std::path::Path,
    backup_dir: &std::path::Path,
) -> bool {
    let mut changed = false;
    for entry in list.iter_mut() {
        if !is_lnk_in(entry, pin_dir) {
            continue;
        }
        let p = std::path::Path::new(entry.as_str());
        let src = if p.is_file() {
            Some(p.to_path_buf())
        } else {
            p.file_name().map(|n| backup_dir.join(n)).filter(|b| b.is_file())
        };
        if let Some(src) = src
            && let Some(copy) = copy_to_start_dir(&src, start_dir)
        {
            *entry = copy;
            changed = true;
        }
    }
    changed
}

fn pinned_load() {
    let mut next: Vec<String> = std::fs::read_to_string(pin_file())
        .map(|s| s.lines().filter(|l| !l.is_empty()).map(str::to_string).collect())
        .unwrap_or_default();
    if repair_list(&mut next, &crate::pin_dir(), &start_copy_dir(), &appdata_file(r"topbar-taskband\backup")) {
        let _ = std::fs::write(pin_file(), next.join("\n"));
    }
    let mut g = PINNED.lock().unwrap();
    if *g != next {
        *g = next;
        PINNED_GEN.set(PINNED_GEN.get().wrapping_add(1));
    }
}

fn wstr(w: &[u16]) -> String {
    String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())])
}

/// The address under which Start keeps an app.
fn pin_path(path: &str) -> String {
    store_app(path, &APPS.lock().unwrap()).map_or_else(|| path.to_string(), |a| a.path_str.clone())
}

pub fn start_pinned(path: &str) -> bool {
    pinned_load();
    let path = pin_path(path);
    find_pinned_index(&PINNED.lock().unwrap(), &path, &crate::pin_dir(), &start_copy_dir()).is_some()
}

/// Files dropped on the open Start panel are added to it; the panel stays open and the new row pulses.
unsafe fn on_files(hw: HWND, hd: HDROP) {
    let n = DragQueryFileW(hd, u32::MAX, null_mut(), 0);
    let mut added = vec![];
    for i in 0..n {
        let len = DragQueryFileW(hd, i, null_mut(), 0) as usize;
        let mut b = vec![0u16; len + 1];
        DragQueryFileW(hd, i, b.as_mut_ptr(), b.len() as u32);
        let path = String::from_utf16_lossy(&b[..len]);
        if start_pin(&path) {
            added.push(std::path::Path::new(&path).file_stem().unwrap_or_default().to_string_lossy().to_string());
        }
    }
    DragFinish(hd);
    note(&match added.len() {
        0 => t!("Уже в Пуске", "Already in Start", ja: "すでにスタートにあります", pt: "Já está no Iniciar", zh: "已在开始菜单中", es: "Ya está en Inicio", de: "Bereits im Start", fr: "Déjà dans Démarrer", tr: "Zaten Başlat'ta", tw: "已在開始功能表中").to_string(),
        1 => format!("Added to Start: {}", added[0]),
        n => format!("Added {n} items to Start"),
    });
    KillTimer(hw, 6);
    InvalidateRect(hw, null(), 0);
    force_fg(hw); // active again, so a later click elsewhere closes it as usual
}

/// Adds the app to the Start panel unless it is already there (a drop on the Start button). true = it was added.
pub fn start_pin(path: &str) -> bool {
    if start_pinned(path) {
        return false;
    }
    let stored = start_toggle_inner(path).unwrap_or_else(|| path.to_string());
    JUST.set((stored, unsafe { now_ms() }));
    true
}

pub fn is_open(k: Kind) -> bool {
    FLY.get() == Some(k)
}

/// The tab of the usage panel, while it is open.
pub(crate) fn usage_open() -> Option<u8> {
    is_open(Kind::Use).then(crate::usage::tab)
}

/// A click on a gauge of the bar, centred at `x`: its tab. The open panel only changes tab; its own gauge closes it.
pub(crate) fn usage(tab: u8, x: i32) {
    if usage_open().is_some_and(|t| t != tab) {
        crate::usage::click(crate::usage::Hit::Tab(tab));
        unsafe {
            invalidate();
            repaint_bar();
        }
        return;
    }
    let (dk, t) = DEACT.get();
    if dk == Some(Kind::Use) && unsafe { now_ms() }.saturating_sub(t) < 400 && crate::usage::tab() != tab {
        DEACT.set((None, 0)); // the click took the focus away and closed it, but asks for another tab
    }
    USE_X.set(x);
    crate::usage::set_tab(tab);
    toggle_click(Kind::Use);
    unsafe { repaint_bar() };
}

fn weather_picking(k: Kind) -> bool {
    k == Kind::Use && crate::usage::tab() == weather::TAB && weather::picking()
}

pub fn has_text_input() -> bool {
    matches!(FLY.get(), Some(Kind::Start))
        || FLY.get() == Some(Kind::Wifi) && PASS.with_borrow(|pass| pass.is_some())
        || FLY.get().is_some_and(weather_picking)
}

pub fn any_open() -> bool {
    FLY.get().is_some()
}

pub(super) unsafe fn invalidate() {
    let h = FH.get();
    if !h.is_null() {
        InvalidateRect(h, null(), 0);
    }
}

/// Short status line shown at the bottom of the open panel (Start: "Added to Start: ...").
pub fn note(s: &str) {
    NOTE.set(s.to_string());
}

fn start_toggle_inner(path: &str) -> Option<String> {
    pinned_load();
    let path = pin_path(path);
    let mut p = PINNED.lock().unwrap();
    let added = toggle_in_list(&mut p, &path, &crate::pin_dir(), &start_copy_dir());
    PINNED_GEN.set(PINNED_GEN.get().wrapping_add(1));
    let _ = std::fs::write(pin_file(), p.join("\n"));
    added
}

/// Adds the app to the Start panel, or removes it when it is already there.
pub fn start_toggle(path: &str) {
    let _ = start_toggle_inner(path);
}

/// Before unpinning a TaskBar `.lnk`, copies it into Start's own folder if Start still points to it.
pub(crate) fn detach_taskbar_pin(lnk_path: &str) {
    pinned_load();
    let mut p = PINNED.lock().unwrap();
    if detach_in_list(&mut p, lnk_path, &start_copy_dir()) {
        PINNED_GEN.set(PINNED_GEN.get().wrapping_add(1));
        let _ = std::fs::write(pin_file(), p.join("\n"));
    }
}

static EXE_GEN: AtomicU64 = AtomicU64::new(0);
static LOOSE_WORK: OnceLock<(Mutex<Option<(u64, String, isize)>>, Condvar)> = OnceLock::new();

fn loose_worker() -> &'static (Mutex<Option<(u64, String, isize)>>, Condvar) {
    LOOSE_WORK.get_or_init(|| {
        let pair = (Mutex::new(None), Condvar::new());
        std::thread::spawn(|| {
            let rs = PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_default()).join(r"rs-search\rs.exe");
            let (lock, cvar) = LOOSE_WORK.get().unwrap();
            let mut last_done = 0u64;
            loop {
                let (gen_, q, hw) = {
                    let mut g = lock.lock().unwrap();
                    loop {
                        if let Some((gn, ref qs, h)) = *g
                            && gn != last_done
                        {
                            break (gn, qs.clone(), h);
                        }
                        g = cvar.wait(g).unwrap();
                    }
                };
                // Debounce 150ms: if another keystroke arrives during the wait, wake up and restart on the newer query.
                let (g, _) = cvar
                    .wait_timeout_while(lock.lock().unwrap(), std::time::Duration::from_millis(150), |req| {
                        req.as_ref().is_none_or(|(gn, ..)| *gn == gen_)
                    })
                    .unwrap();
                if g.as_ref().is_some_and(|(gn, ..)| *gn != gen_) {
                    continue;
                }
                drop(g);
                last_done = gen_;
                if q.chars().count() < 2 || !rs.is_file() {
                    continue;
                }
                // straight to the service's pipe: no rs.exe process per query (and no full disk scan when the service is down)
                let found = winrust_common::search::ask_all(&q);
                if EXE_GEN.load(Relaxed) != gen_ {
                    continue;
                }
                let mut apps = APPS.lock().unwrap();
                apps.retain(|a| !a.loose);
                let mut added = false;
                let targets = TARGETS.lock().unwrap();
                let (mut exes, mut files) = (0, 0);
                for line in &found {
                    let low = line.to_lowercase();
                    let (exe, w) = (low.ends_with(".exe"), wide(line));
                    let (n, most) = if exe { (&mut exes, 6) } else { (&mut files, 12) };
                    // an app of the list, or a helper that lies next to one; other shortcuts lead to what is here already
                    if *n >= most
                        || exe && beside(&low, &targets)
                        || low.ends_with(".lnk")
                        || apps.iter().any(|a| a.path == w)
                    {
                        continue;
                    }
                    *n += 1;
                    let p = std::path::Path::new(line);
                    let name = if exe { p.file_stem() } else { p.file_name() };
                    apps.push(AppEntry::new(name.unwrap_or_default().to_string_lossy().into(), w, true));
                    added = true;
                }
                drop(targets);
                drop(apps);
                if added {
                    APPS_GEN.fetch_add(1, Release);
                    if START_HW.load(Relaxed) == hw {
                        unsafe { PostMessageW(hw as HWND, WM_APP_APPS, 0, 0) };
                    }
                }
            }
        });
        pair
    })
}

/// `exe` (lower-case) is the program of a Start menu shortcut, or lies among installed programs in the same folder as one.
fn beside(exe: &str, targets: &BTreeSet<String>) -> bool {
    let Some((dir, _)) = exe.rsplit_once('\\') else { return false };
    let same = |t: &String| t.rsplit_once('\\').is_some_and(|t| t.0 == dir);
    targets.contains(exe) || dir.contains(r"\program") && targets.iter().any(same)
}

/// Programs that have no Start menu shortcut (a loose loliland.exe) and files: asks rust-search for what is typed
/// and adds them to the app list, where the normal ranking picks them up. Debounced on a single worker thread; never blocks UI.
fn find_loose_exes(hw: HWND) {
    let q = QUERY.with_borrow(|q| q.trim().to_string());
    let gen_ = EXE_GEN.fetch_add(1, Relaxed) + 1;
    if q.chars().count() < 2 {
        return;
    }
    let (lock, cvar) = loose_worker();
    *lock.lock().unwrap() = Some((gen_, q, hw as isize));
    cvar.notify_one();
}

fn filtered() -> Vec<usize> {
    let key = (QUERY_GEN.get(), APPS_GEN.load(Acquire), PINNED_GEN.get(), OPEN_GROUP_GEN.get(), VIEW.get());
    if let Some(cached) = FILTER_CACHE.with_borrow(|c| c.as_ref().filter(|(k, _)| *k == key).map(|(_, v)| v.clone())) {
        return cached;
    }
    let q = QUERY.with_borrow(|q| q.to_lowercase());
    let mut apps = APPS.lock().unwrap();
    let res: Vec<usize> = if q.is_empty() && VIEW.get() == 1 {
        // All apps: every app in order, folders included; the pinned ones in their place, not first
        let paths: Vec<String> = apps.iter().map(|a| a.path_str.clone()).collect();
        let mut v = grouped(&paths, Vec::new(), &OPEN_GROUP.lock().unwrap());
        v.retain(|&i| apps[i].kind == What::App); // the rest is for the search
        v
    } else if q.is_empty() {
        let pinned = PINNED.lock().unwrap();
        // nothing typed: what the user pinned (an app that is not a Start menu shortcut joins the list on demand), then the
        // rest, so one pinned app does not hide all the others (#273)
        let v: Vec<usize> = pinned
            .iter()
            .map(|p| {
                let w = wide(p);
                apps.iter().position(|a| a.path == w).unwrap_or_else(|| {
                    let stem = std::path::Path::new(p).file_stem().unwrap_or_default().to_string_lossy().to_string();
                    let name: String =
                        stem.chars().take(1).flat_map(char::to_uppercase).chain(stem.chars().skip(1)).collect();
                    apps.push(AppEntry::new(name, w, false));
                    apps.len() - 1
                })
            })
            .collect();
        let paths: Vec<String> = apps.iter().map(|a| a.path_str.clone()).collect();
        grouped(&paths, v, &OPEN_GROUP.lock().unwrap())
    } else {
        // typed in the wrong layout: those matches come after the direct ones
        let fq = flip_layout(&q);
        let q_chars = q.chars().count();
        let fq_chars = fq.chars().count();
        let same_layout = fq == q;
        let mut usage_guard = USAGE.lock().unwrap();
        let usage_map = usage_guard.get_or_insert_with(|| {
            std::fs::read_to_string(appdata_file("topbar-usage.txt"))
                .unwrap_or_default()
                .lines()
                .filter_map(|l| l.rsplit_once('\t'))
                .filter_map(|(k, n)| Some((k.to_string(), n.parse().ok()?)))
                .collect()
        });
        let mut v: Vec<(u8, u32, What, usize)> = apps
            .iter()
            .enumerate()
            .filter(|(_, a)| !a.is_group)
            .filter_map(|(i, a)| {
                let s = score_pre(&a.lower, &a.initials, &q, q_chars).or_else(|| {
                    if same_layout { None } else { score_pre(&a.lower, &a.initials, &fq, fq_chars).map(|s| s + 4) }
                })?;
                let u = usage_map.get(&a.lower).copied().unwrap_or(0);
                // files only after everything that can be started
                Some((s + if a.kind == What::File { 10 } else { 0 }, u32::MAX - u, a.kind, i))
            })
            .collect();
        drop(usage_guard);
        v.sort_unstable(); // best match, then most launched, then alphabetical (the list is sorted by name)
        v.into_iter().map(|x| x.3).collect()
    };
    FILTER_CACHE.set(Some((key, res.clone())));
    res
}

/// The built-in panel through the video driver (`\\.\LCD`, what Windows' own slider talks to): needs no admin rights and no
/// PowerShell. IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS 0x230498 answers (policy, AC %, DC %); IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS
/// 0x23049C takes the same three bytes (policy 3: both). No panel (a desktop PC) = the open fails.
fn lcd_io(code: u32, input: Option<[u8; 3]>) -> Option<[u8; 3]> {
    use windows_sys::Win32::{
        Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
        System::IO::DeviceIoControl,
    };
    unsafe {
        let h = CreateFileW(
            wide(r"\\.\LCD").as_ptr(),
            0xC000_0000,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let (mut out, mut n) = ([0u8; 3], 0u32);
        let ok = match input {
            Some(i) => DeviceIoControl(h, code, i.as_ptr().cast(), 3, null_mut(), 0, &mut n, null_mut()),
            None => DeviceIoControl(h, code, null(), 0, out.as_mut_ptr().cast(), 3, &mut n, null_mut()),
        } != 0;
        CloseHandle(h);
        ok.then_some(out)
    }
}

fn read_brightness() -> i32 {
    let ac = unsafe {
        let mut s: windows_sys::Win32::System::Power::SYSTEM_POWER_STATUS = zeroed();
        windows_sys::Win32::System::Power::GetSystemPowerStatus(&mut s) != 0 && s.ACLineStatus == 1
    };
    lcd_io(0x23_0498, None)
        .map(|b| if ac { b[1] } else { b[2] } as i32)
        .filter(|v| *v <= 100)
        .or_else(|| {
            // no answer from the driver: WMI (some panels only show up there)
            crate::wmi::int(r"root\WMI", "SELECT CurrentBrightness FROM WmiMonitorBrightness", "CurrentBrightness")
        })
        .unwrap_or(-1)
}

fn set_brightness(v: i32) {
    std::thread::spawn(move || {
        let b = v.clamp(0, 100) as u8;
        if lcd_io(0x23_049C, Some([3, b, b])).is_none() {
            crate::wmi::set_brightness(b);
        }
        wake_reads(BRIGHTNESS_CHANGED);
    });
}

/// Runs `f` for every Wi-Fi adapter with one open WLAN handle.
unsafe fn for_each_wlan(mut f: impl FnMut(HANDLE, &windows_sys::core::GUID)) {
    let (mut h, mut ver) = (null_mut(), 0u32);
    if !winrust_common::wlan_api() || WlanOpenHandle(2, null(), &mut ver, &mut h) != 0 {
        return;
    }
    let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
    if WlanEnumInterfaces(h, null(), &mut list) == 0 {
        let l = &*list;
        for i in 0..l.dwNumberOfItems as usize {
            f(h, &(*l.InterfaceInfo.as_ptr().add(i)).InterfaceGuid);
        }
        WlanFreeMemory(list as *const _);
    }
    WlanCloseHandle(h, null());
}

/// Runs `f` with an open WLAN handle for the adapter `g`.
unsafe fn with_iface<T>(
    g: &windows_sys::core::GUID,
    f: impl FnOnce(HANDLE, &windows_sys::core::GUID) -> T,
) -> Option<T> {
    let (mut h, mut ver) = (null_mut(), 0u32);
    if !winrust_common::wlan_api() || WlanOpenHandle(2, null(), &mut ver, &mut h) != 0 {
        return None;
    }
    let r = f(h, g);
    WlanCloseHandle(h, null());
    Some(r)
}

/// The visible networks, current connection and location permission of one adapter (#279).
unsafe fn read_one(h: HANDLE, g: &windows_sys::core::GUID) -> (Vec<Net>, Option<Conn>, bool) {
    {
        let mut out: Vec<Net> = Vec::new();
        let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = null_mut();
        let err = WlanGetAvailableNetworkList(h, g, 0, null(), &mut list);
        if err == 0 {
            let l = &*list;
            for i in 0..l.dwNumberOfItems as usize {
                let n = &*l.Network.as_ptr().add(i);
                let ssid = String::from_utf8_lossy(&n.dot11Ssid.ucSSID[..n.dot11Ssid.uSSIDLength as usize]).to_string();
                if ssid.is_empty() {
                    continue;
                }
                let pn = String::from_utf16_lossy(
                    &n.strProfileName[..n.strProfileName.iter().position(|&c| c == 0).unwrap_or(0)],
                );
                let net = Net {
                    ssid,
                    q: n.wlanSignalQuality as i32,
                    secure: n.bSecurityEnabled != 0,
                    profile: (n.dwFlags & 2 != 0 && !pn.is_empty()).then_some(pn),
                    connected: n.dwFlags & 1 != 0,
                    auth: n.dot11DefaultAuthAlgorithm as i32,
                    g: *g,
                };
                match out.iter_mut().find(|o| o.ssid == net.ssid) {
                    Some(o) if o.q < net.q => *o = net,
                    Some(_) => {}
                    None => out.push(net),
                }
            }
            WlanFreeMemory(list as *const _);
        }
        out.sort_by_key(|n| (!n.connected, -n.q));
        let (mut size, mut data) = (0u32, null_mut());
        let conn =
            (WlanQueryInterface(h, g, wlan_intf_opcode_current_connection, null(), &mut size, &mut data, null_mut())
                == 0)
                .then(|| {
                    let at = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
                    let a = &at.wlanAssociationAttributes;
                    let ssid =
                        String::from_utf8_lossy(&a.dot11Ssid.ucSSID[..a.dot11Ssid.uSSIDLength as usize]).to_string();
                    let c = Conn {
                        ssid,
                        auth: at.wlanSecurityAttributes.dot11AuthAlgorithm,
                        q: a.wlanSignalQuality as i32,
                        rx: a.ulRxRate / 1000,
                        tx: a.ulTxRate / 1000,
                        phy: phy_name(a.dot11PhyType),
                    };
                    WlanFreeMemory(data);
                    c
                });
        // the network we are on can be missing from the scan list (hidden / not rescanned yet): show it anyway
        if let Some(c) = &conn {
            match out.iter().position(|n| n.ssid == c.ssid) {
                Some(i) => {
                    out[i].connected = true;
                    out.swap(0, i);
                }
                None => out.insert(
                    0,
                    Net {
                        ssid: c.ssid.clone(),
                        q: c.q,
                        secure: c.auth != 1,
                        profile: Some(c.ssid.clone()),
                        connected: true,
                        auth: c.auth,
                        g: *g,
                    },
                ),
            }
        }
        (out, conn, err == ERROR_ACCESS_DENIED)
    }
}

struct NetworkSnapshot {
    nets: Vec<Net>,
    conn: Option<Conn>,
    denied: bool,
}

unsafe fn read_nets(scan: bool) -> NetworkSnapshot {
    let mut nets: Vec<Net> = vec![];
    let mut conn: Option<Conn> = None;
    let mut denied = false;
    for_each_wlan(|h, g| {
        if scan {
            WlanScan(h, g, null(), null(), null());
        }
        let (o, c, blocked) = read_one(h, g);
        denied |= blocked;
        for n in o {
            // one entry per network: the adapter that is connected to it, else the one with the better signal
            match nets.iter_mut().find(|x| x.ssid == n.ssid) {
                Some(x) if (n.connected && !x.connected) || (!x.connected && x.q < n.q) => *x = n,
                Some(_) => {}
                None => nets.push(n),
            }
        }
        if conn.is_none() {
            conn = c;
        }
    });
    nets.sort_by_key(|n| (!n.connected, -n.q));
    nets.truncate(7);
    NetworkSnapshot { nets, conn, denied }
}

unsafe fn apply_networks(n: NetworkSnapshot) {
    NETS.set(n.nets);
    CONN.set(n.conn);
    NO_ACCESS.set(n.denied);
    NET_READY.set(true);
    // the joining animation ends when the network shows up as connected, or gives up after 25 s
    let on = NETS.with_borrow(|n| n.iter().find(|n| n.connected).map(|n| n.ssid.clone()));
    if let Some((ssid, t0)) = CONNECTING.with_borrow(|c| c.clone()) {
        if on.as_deref() == Some(ssid.as_str()) {
            CONNECTING.set(None);
            NOTE.set(String::new());
        } else if now_ms().saturating_sub(t0) > 25_000 {
            CONNECTING.set(None);
            NOTE.set(tf!("Не удалось подключиться к «{ssid}»", "Could not connect to “{ssid}”", ja: "「{ssid}」に接続できませんでした", pt: "Não foi possível conectar a “{ssid}”", zh: "无法连接到“{ssid}”", es: "No se pudo conectar a «{ssid}»", de: "Verbindung mit „{ssid}“ nicht möglich", fr: "Impossible de se connecter à « {ssid} »", tr: "\"{ssid}\" ağına bağlanılamadı", tw: "無法連線至「{ssid}」"));
        }
    }
}

unsafe fn start_connecting(ssid: &str) {
    CONNECTING.set(Some((ssid.to_string(), now_ms())));
    NOTE.set(String::new());
    networks_changed();
}

/// Deletes the saved profile of `ssid` (Windows drops the connection if it is the current one).
unsafe fn forget(ssid: &str) {
    let Some(p) = NETS.with_borrow(|n| n.iter().find(|n| n.ssid == ssid).and_then(|n| n.profile.clone())) else {
        return;
    };
    let w = wide(&p);
    let mut ok = false;
    for_each_wlan(|h, g| ok |= WlanDeleteProfile(h, g, w.as_ptr(), null()) == 0);
    NOTE.set(if ok { tf!("Сеть «{ssid}» забыта", "Forgot “{ssid}”", ja: "「{ssid}」を削除しました", pt: "“{ssid}” esquecida", zh: "已忘记“{ssid}”", es: "Se olvidó «{ssid}»", de: "„{ssid}“ vergessen", fr: "Réseau « {ssid} » oublié", tr: "\"{ssid}\" unutuldu", tw: "已忘記「{ssid}」") } else { tf!("Не удалось забыть «{ssid}»", "Could not forget “{ssid}”", ja: "「{ssid}」を削除できませんでした", pt: "Não foi possível esquecer “{ssid}”", zh: "无法忘记“{ssid}”", es: "No se pudo olvidar «{ssid}»", de: "„{ssid}“ konnte nicht vergessen werden", fr: "Impossible d’oublier le réseau « {ssid} »", tr: "\"{ssid}\" unutulamadı", tw: "無法忘記「{ssid}」") });
    networks_changed();
}

unsafe fn wifi_connect(profile: &str, g: &windows_sys::core::GUID) {
    let p = wide(profile);
    with_iface(g, |h, g| {
        let params = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: p.as_ptr(),
            pDot11Ssid: null_mut(),
            pDesiredBssidList: null_mut(),
            dot11BssType: dot11_BSS_type_any,
            dwFlags: 0,
        };
        WlanConnect(h, g, &params, null());
    });
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Saves a profile for a new network and connects. shortcut: only open and WPA/WPA2/WPA3 personal (password) networks; enterprise ones go to Windows settings.
unsafe fn wifi_join(n: &Net, pass: &str) {
    let (auth, key) = match n.auth {
        1 => ("open", String::new()),
        4 => ("WPAPSK", pass.into()),
        7 => ("WPA2PSK", pass.into()),
        _ => ("WPA3SAE", pass.into()),
    };
    let sec = if auth == "open" {
        "<authEncryption><authentication>open</authentication><encryption>none</encryption><useOneX>false</useOneX></authEncryption>".to_string()
    } else {
        format!(
            "<authEncryption><authentication>{auth}</authentication><encryption>AES</encryption><useOneX>false</useOneX></authEncryption><sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>",
            esc(&key)
        )
    };
    let name = esc(&n.ssid);
    let xml = format!(
        "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{name}</name><SSIDConfig><SSID><name>{name}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>auto</connectionMode><MSM><security>{sec}</security></MSM></WLANProfile>"
    );
    let x = wide(&xml);
    let mut reason = 0u32;
    let ok = with_iface(&n.g, |h, g| WlanSetProfile(h, g, 0, x.as_ptr(), null(), 1, null_mut(), &mut reason) == 0)
        .unwrap_or(false);
    if ok {
        wifi_connect(&n.ssid, &n.g);
        start_connecting(&n.ssid);
    } else {
        NOTE.set(t!("Не удалось сохранить сеть (неверный формат пароля?)", "Could not save the network (wrong password format?)", ja: "ネットワークを保存できませんでした (パスワードの形式が違いませんか?)", pt: "Não foi possível salvar a rede (formato de senha errado?)", zh: "无法保存网络（密码格式有误？）", es: "No se pudo guardar la red (¿formato de contraseña incorrecto?)", de: "Das Netzwerk konnte nicht gespeichert werden (falsches Kennwortformat?)", fr: "Impossible d’enregistrer le réseau (format de mot de passe incorrect ?)", tr: "Ağ kaydedilemedi (parola biçimi yanlış olabilir mi?)", tw: "無法儲存網路（密碼格式錯誤？）").into());
    }
}

// ---------- geometry ----------

const CAL_H: i32 = 366; // the month, up to the line under it
const REM_ROWS: usize = 3; // the reminders of the picked day that fit under the month
const REM_H: i32 = 40 + 30 * REM_ROWS as i32 + 56; // the reminders: title, rows, input
const NOTE_Y: i32 = CAL_H + REM_H; // the notifications start below the reminders
const NOTES_H: i32 = 46 + 52 * crate::notif::ROWS as i32 + 8; // the notifications below it (#126)

/// The dismiss button of notification row `i`.
fn note_x(w: i32, i: i32) -> RECT {
    r(w - 52, NOTE_Y + 56 + 52 * i, w - 22, NOTE_Y + 86 + 52 * i)
}

/// The square of grid place `i` (0..42) of the month.
fn day_box(w: i32, i: i32) -> RECT {
    let cx = 20 + ((w - 40) * (2 * (i % 7) + 1)) / 14;
    let y = 114 + 40 * (i / 7);
    r(cx - 19, y, cx + 19, y + 38)
}

/// Monday-first column of the 1st, and the days in month `m` of year `y`.
fn cal_grid(y: i32, m: i32) -> (i32, i32) {
    let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let yy = if m < 3 { y - 1 } else { y };
    let first = ((yy + yy / 4 - yy / 100 + yy / 400 + t[m as usize - 1] + 1) % 7 + 6) % 7;
    let dim = match m {
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (first, dim)
}

/// The day the reminders are for: the one clicked in the month, else today.
fn pick_day() -> (i32, i32, i32) {
    let p = SELDAY.get();
    if p.0 == 0 {
        let n = crate::rem::now();
        (n.0, n.1, n.2)
    } else {
        p
    }
}

/// The input pill, its Add button, and the delete button of reminder row `i`.
fn rem_input(w: i32) -> RECT {
    r(20, NOTE_Y - 54, w - 20, NOTE_Y - 14)
}
fn rem_add(w: i32) -> RECT {
    r(w - 60, NOTE_Y - 54, w - 20, NOTE_Y - 14)
}
fn rem_del(w: i32, i: i32) -> RECT {
    r(w - 52, CAL_H + 40 + 30 * i, w - 22, CAL_H + 68 + 30 * i)
}

/// Adds what is typed as a reminder for the picked day (Enter / the Add button).
fn rem_commit() {
    let text = REM_TEXT.take();
    let now = crate::rem::now();
    match crate::rem::parse(&text, pick_day(), now) {
        // a time already gone would fire at once and vanish: refuse it and say so
        Some(r) if r.at <= now => {
            REM_TEXT.set(text);
            REM_PAST.set(true);
        }
        Some(r) => crate::rem::add(r),
        None => REM_TEXT.set(text),
    }
}

fn size(k: Kind) -> (i32, i32) {
    match k {
        Kind::Quick => (432, media_top() + MEDIA_H + 52),
        Kind::Cal => (372, CAL_H + REM_H + NOTES_H),
        Kind::Wifi => (360, wifi_rows().2),
        Kind::Start => (START_W, start_h()),
        Kind::Menu => (MENU_W.get(), menu_rows().1),
        Kind::Use => crate::usage::SIZE,
        Kind::Ntf => crate::notes::SIZE,
    }
}

/// Wi-Fi panel rows in logical px: (top, bottom) per network (the connected one is a taller card),
/// y of the "Other networks" label, and the panel height.
/// How long the refresh arrow turns: a scan has reported its networks by then.
const SCAN_MS: u64 = 4000;

/// Three quarters of a ring, starting at `angle` degrees, in the middle of `b`.
unsafe fn spinner(dc: HDC, b: RECT, color: u32, angle: f32) {
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let mut pen: *mut GpPen = null_mut();
    GdipCreatePen1(
        0xFF00_0000 | (color & 255) << 16 | (color & 0xFF00) | (color >> 16 & 255),
        sc(2) as f32,
        UnitPixel,
        &mut pen,
    );
    GdipSetPenStartCap(pen, LineCapRound);
    GdipSetPenEndCap(pen, LineCapRound);
    let d = sc(16) as f32;
    GdipDrawArc(
        g,
        pen,
        (b.left + b.right) as f32 / 2.0 - d / 2.0,
        (b.top + b.bottom) as f32 / 2.0 - d / 2.0,
        d,
        d,
        angle,
        270.0,
    );
    GdipDeletePen(pen);
    GdipDeleteGraphics(g);
}

fn wifi_rows() -> (Vec<(i32, i32)>, Option<i32>, i32) {
    NETS.with_borrow(|n| {
        let (mut y, mut rows, mut label) = (64, vec![], None);
        for net in n.iter() {
            if net.connected {
                rows.push((y, y + 60));
                y += 74;
            } else {
                if label.is_none() {
                    label = Some(y);
                    y += 26;
                }
                rows.push((y, y + 46));
                y += 46;
            }
        }
        (rows, label, y + if n.is_empty() { 70 } else { 10 } + 44)
    })
}

/// Quick settings: how many slider rows (volume, plus brightness on a laptop).
const TILES: u8 = 9; // Wi-Fi (id 0) has the card on top; the other eight stand in two columns

// the tiles can be dragged into another order (#166)
thread_local! {
    static ORDER: Cell<Option<[u8; TILES as usize]>> = const { Cell::new(None) }; // tile ids by place, read on first use
    // the tile the button went down on, where it went down and where the pointer is now (client px)
    static TILE_GRAB: Cell<Option<(u8, (i32, i32), (i32, i32))>> = const { Cell::new(None) };
    static TILE_POS: Cell<[(f32, f32); TILES as usize]> = const { Cell::new([(0.0, 0.0); TILES as usize]) }; // where each is drawn, unscaled
    static TILE_T: Cell<u64> = const { Cell::new(0) }; // when they were last drawn
}

fn order_file() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(r"WinRust\tiles.txt")
}

/// The saved order; unknown and repeated ids are skipped and tiles it does not name follow in their usual order.
fn parse_order(s: &str) -> [u8; TILES as usize] {
    let mut v: Vec<u8> = vec![];
    for id in s.split_whitespace().filter_map(|w| w.parse().ok()).chain(0..TILES) {
        if id < TILES && !v.contains(&id) {
            v.push(id);
        }
    }
    std::array::from_fn(|i| v[i])
}

// One quick-settings tile: 196 x 56, and the 8 px gap between tiles.
const TILE_W: i32 = 196;
const TILE_H: i32 = 56;
const TILE_DX: i32 = TILE_W + 8;
const TILE_DY: i32 = TILE_H + 8;

/// The dragged tile takes the target's place; the ones in between move up.
fn moved(mut o: [u8; TILES as usize], tile: u8, onto: u8) -> [u8; TILES as usize] {
    let at = |id: u8| o.iter().position(|&x| x == id);
    if let (Some(a), Some(b)) = (at(tile), at(onto)) {
        if a < b { o[a..=b].rotate_left(1) } else { o[b..=a].rotate_right(1) }
    }
    o
}

fn order() -> [u8; TILES as usize] {
    ORDER.get().unwrap_or_else(|| {
        let o = parse_order(&std::fs::read_to_string(order_file()).unwrap_or_default());
        ORDER.set(Some(o));
        o
    })
}

fn set_order(o: [u8; TILES as usize]) {
    ORDER.set(Some(o));
    let f = order_file();
    let _ = f.parent().map(std::fs::create_dir_all);
    let _ = std::fs::write(f, o.map(|i| i.to_string()).join(" "));
}

/// Top left of grid place `p`, in unscaled pixels.
fn slot(p: usize) -> (i32, i32) {
    (16 + TILE_DX * (p % 2) as i32, TILES_Y + TILE_DY * (p / 2) as i32)
}

/// The place of a tile in this order: Wi-Fi is not in the grid, whatever the saved order says.
fn place_of(o: &[u8; TILES as usize], id: u8) -> usize {
    o.iter().filter(|&&x| x != 0).position(|&x| x == id).unwrap_or(0)
}

/// Top left of a tile, in unscaled pixels.
fn tile_at(id: u8) -> (i32, i32) {
    slot(place_of(&order(), id))
}

/// The tile whose place is under client point `x, y`.
fn tile_under(x: i32, y: i32) -> Option<u8> {
    (1..TILES).find(|&i| {
        let (l, t) = tile_at(i);
        let rc = r(l, t, l + TILE_W, t + TILE_H);
        x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
    })
}

/// The pointer went far enough from where the button went down for a drag, not a click.
fn dragging(g: (u8, (i32, i32), (i32, i32))) -> bool {
    let (_, (dx, dy), (x, y)) = g;
    (x - dx).abs().max((y - dy).abs()) > sc(4)
}

/// One step of a glide toward `to`: frame-rate independent, about 90% of the way in 160 ms.
fn glide(from: f32, to: f32, dt: f32) -> f32 {
    if dt > 100.0 { to } else { to + (from - to) * (-dt / 70.0).exp() }
}

/// Where each tile is drawn this frame, unscaled: the dragged one under the pointer, the others gliding to the places
/// they would take if it were dropped now; after the drop it glides into its new place.
unsafe fn tiles_drawn() -> [(i32, i32); TILES as usize] {
    let now = now_ms();
    let dt = now.saturating_sub(TILE_T.replace(now)) as f32; // a long gap (the panel just opened) snaps them in place
    let grab = TILE_GRAB.get().filter(|&g| dragging(g));
    let o = match grab {
        Some((t, _, (x, y))) => tile_under(x, y).map_or(order(), |u| moved(order(), t, u)),
        None => order(),
    };
    let mut pos = TILE_POS.get();
    for (id, p) in pos.iter_mut().enumerate() {
        let to = match grab {
            Some((t, (dx, dy), (x, y))) if t as usize == id => {
                let (l, tp) = tile_at(t);
                let s = sc(100) as f32 / 100.0;
                (l as f32 + (x - dx) as f32 / s, tp as f32 + (y - dy) as f32 / s)
            }
            _ => {
                let (l, tp) = slot(place_of(&o, id as u8));
                (l as f32, tp as f32)
            }
        };
        if grab.is_some_and(|g| g.0 as usize == id) {
            *p = to;
        } else {
            *p = (glide(p.0, to.0, dt), glide(p.1, to.1, dt));
            if (p.0 - to.0).abs() > 0.3 || (p.1 - to.1).abs() > 0.3 {
                BUSY.set(true);
            } else {
                *p = to;
            }
        }
    }
    TILE_POS.set(pos);
    pos.map(|(x, y)| (x.round() as i32, y.round() as i32))
}
const WIFI_H: i32 = 128; // the Wi-Fi card on top
const TILES_Y: i32 = 16 + WIFI_H + 8;
const SL_TOP: i32 = TILES_Y + TILE_DY * 4 + 8; // the sliders' first row, inside their card
const OUTPUT_H: i32 = 40;
const MEDIA_H: i32 = 60; // the player card under the sliders

fn media_top() -> i32 {
    SL_TOP + 40 * sliders() + OUTPUT_H + 6 + 8
}

/// The player card: under the sliders, above the footer.
fn media_card(w: i32) -> RECT {
    let t = media_top();
    r(16, t, w - 16, t + MEDIA_H)
}

fn sliders() -> i32 {
    if BRIGHT.get() >= 0 { 2 } else { 1 }
}

const CTX_W: i32 = 196; // right-click menu width, logical px
const CTX_ROW: i32 = 34;

/// The right-click menu's items for a network: (label, what it does: 0 connect, 1 disconnect, 2 forget, 3 known networks).
fn ctx_items(ssid: &str) -> Vec<(&'static str, u8)> {
    NETS.with_borrow(|n| {
        let Some(n) = n.iter().find(|n| n.ssid == ssid) else { return vec![] };
        let mut v = vec![if n.connected { (t!("Отключиться", "Disconnect", ja: "切断", pt: "Desconectar", zh: "断开连接", es: "Desconectar", de: "Trennen", fr: "Déconnecter", tr: "Bağlantıyı kes", tw: "中斷連線"), 1) } else { (t!("Подключиться", "Connect", ja: "接続", pt: "Conectar", zh: "连接", es: "Conectar", de: "Verbinden", fr: "Connecter", tr: "Bağlan", tw: "連線"), 0) }];
        if n.profile.is_some() {
            v.push((t!("Забыть сеть", "Forget network", ja: "ネットワークを削除", pt: "Esquecer rede", zh: "忘记网络", es: "Olvidar red", de: "Netzwerk entfernen", fr: "Oublier le réseau", tr: "Ağı unut", tw: "忘記網路"), 2));
        }
        v.push((t!("Известные сети…", "Known networks…", ja: "既知のネットワーク…", pt: "Redes conhecidas…", zh: "已知网络…", es: "Redes conocidas…", de: "Bekannte Netzwerke …", fr: "Réseaux connus…", tr: "Bilinen ağlar…", tw: "已知網路…"), 3));
        v
    })
}

fn ctx_rects() -> Vec<(RECT, Act)> {
    CTX.with_borrow(|c| match c {
        Some((ssid, x, y, _)) => (0..ctx_items(ssid).len() as i32)
            .map(|j| {
                (
                    RECT {
                        left: x + sc(6),
                        top: y + sc(6 + CTX_ROW * j),
                        right: x + sc(CTX_W - 6),
                        bottom: y + sc(6 + CTX_ROW * (j + 1)),
                    },
                    Act::Ctx(j as u8),
                )
            })
            .collect(),
        None => vec![],
    })
}

fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
    RECT { left: sc(l), top: sc(t), right: sc(rr), bottom: sc(b) }
}

/// The tile's corner button: Wi-Fi's network list, the settings pages of Bluetooth and the hotspot.
fn more(tile: u8) -> Option<Act> {
    match tile {
        0 => Some(Act::WifiMore),
        1 => Some(Act::Settings("ms-settings:bluetooth")),
        6 => Some(Act::Settings("ms-settings:network-mobilehotspot")),
        _ => None,
    }
}

fn awake_rect(w: i32, h: i32) -> RECT {
    r(w - 194, h - 46, w - 58, h - 10)
}

fn rects(k: Kind) -> Vec<(RECT, Act)> {
    let (w, h) = size(k);
    match k {
        Kind::Quick => {
            // the Wi-Fi card opens the list of networks; its switch lies on it (act_at searches backwards)
            let mut v =
                vec![(r(16, 16, w - 16, 16 + WIFI_H), Act::WifiMore), (r(w - 112, 34, w - 72, 60), Act::Tile(0))];
            for i in 1..TILES {
                let (tl, tt) = tile_at(i);
                v.push((r(tl, tt, tl + TILE_W, tt + TILE_H), Act::Tile(i)));
                // Bluetooth and the hotspot have a page of their own behind an arrow
                if let Some(a) = more(i) {
                    v.push((r(tl + TILE_W - 32, tt + 10, tl + TILE_W - 4, tt + TILE_H - 10), a));
                }
            }
            let mc = media_card(w);
            for j in 0..3u8 {
                let x = mc.right - sc(6 + 40 * (3 - j as i32));
                v.push((
                    RECT { left: x, top: mc.top + sc(12), right: x + sc(36), bottom: mc.bottom - sc(12) },
                    Act::Media(j),
                ));
            }
            let mut y = SL_TOP;
            v.push((r(24, y, 62, y + 40), Act::Mute));
            v.push((r(60, y, w - 54, y + 40), Act::VolSlide));
            if BRIGHT.get() >= 0 {
                y += 40;
                v.push((r(60, y, w - 54, y + 40), Act::BrightSlide));
            }
            v.push((r(24, y + 41, w - 24, y + 39 + OUTPUT_H), Act::Outputs));
            v.push((awake_rect(w, h), Act::Awake));
            v.push((r(w - 50, h - 46, w - 14, h - 10), Act::Settings("ms-settings:")));
            v
        }
        Kind::Cal => {
            let mut v = vec![
                (r(w - 104, 22, w - 68, 54), Act::CalPrev),
                (r(w - 60, 22, w - 24, 54), Act::CalNext),
                (r(16, 56, w - 20, 82), Act::CalToday),
            ];
            let (y, m) = CAL.get();
            let (first, dim) = cal_grid(y, m);
            v.extend((1..=dim).map(|d| (day_box(w, first + d - 1), Act::CalDay(d))));
            if REM_TEXT.with_borrow(|t| !t.is_empty()) {
                v.push((rem_add(w), Act::RemAdd));
            }
            v.extend(
                (0..crate::rem::on_day(pick_day()).len().min(REM_ROWS)).map(|i| (rem_del(w, i as i32), Act::RemDel(i))),
            );
            v.push((r(12, NOTE_Y + 14, w - 130, NOTE_Y + 44), Act::NoteAll));
            if let Some(list) = crate::notif::LIST.lock().unwrap().as_ref().filter(|l| !l.is_empty()) {
                v.push((r(w - 120, NOTE_Y + 14, w - 16, NOTE_Y + 44), Act::NoteClear));
                v.extend(list.iter().take(crate::notif::ROWS).enumerate().flat_map(|(i, n)| {
                    let top = NOTE_Y + 46 + 52 * i as i32;
                    [(r(12, top, w - 12, top + 50), Act::NoteOpen(n.id)), (note_x(w, i as i32), Act::Note(n.id))]
                }));
            }
            v
        }
        Kind::Ntf => crate::notes::rects().into_iter().map(|(r, h)| (r, Act::Ntf(h))).collect(),
        Kind::Use => crate::usage::rects().into_iter().map(|(r, h)| (r, Act::Use(h))).collect(),
        Kind::Wifi => {
            let rows = wifi_rows().0;
            let mut v: Vec<_> =
                rows.iter().enumerate().map(|(i, &(t, b))| (r(12, t, w - 12, b), Act::Net(i))).collect();
            if let Some(i) = NETS.with_borrow(|n| n.iter().position(|n| n.connected)) {
                let (t, b) = rows[i];
                v.push((r(w - 12 - 108, t + 14, w - 24, b - 14), Act::NetOff));
            }
            v.push((r(w - 58, 18, w - 16, 42), Act::WifiSwitch));
            if NETS.with_borrow(|n| !n.is_empty()) || WIFI.get() >= 0 {
                v.push((r(w - 96, 14, w - 64, 46), Act::WifiScan));
            }
            v.push((r(12, h - 44, w - 84, h - 8), Act::Settings("ms-settings:network-wifi")));
            v.push((r(w - 80, h - 44, w - 12, h - 8), Act::Settings("ms-settings:network-vpn"))); // #340
            v.extend(ctx_rects()); // last: on top of the rows
            v
        }
        Kind::Menu => {
            let rows = menu_rows().0;
            let mut v: Vec<_> =
                rows.iter().enumerate().map(|(i, &(t, b))| (r(6, t, w - 6, b), Act::Menu(i as u8))).collect();
            // after the rows: the × wins over the row it sits on
            MITEMS.with_borrow(|m| {
                let closable = rows.iter().enumerate().filter(|(i, _)| m.get(*i).is_some_and(|it| it.close));
                v.extend(closable.map(|(i, &(t, b))| (close_box(w, t, b), Act::MenuClose(i as u8))));
            });
            v
        }
        Kind::Start => {
            let mut v: Vec<(RECT, Act)> = Vec::new();
            if hub() {
                // the pinned apps come first in the filtered list, so a cell is an App row like any other
                let (p, per) = (pin_count(), PIN_COLS * pin_max());
                let pw = (w - 2 * SIDE) / PIN_COLS as i32;
                for j in 0..per {
                    let i = pin_page() * per + j;
                    if i >= p {
                        break;
                    }
                    let (c, row) = ((j % PIN_COLS) as i32, (j / PIN_COLS) as i32);
                    v.push((pin_cell(pw, c, row), Act::App(i)));
                }
                let n = RECENT.lock().unwrap().len().min(rec_rows() * 2);
                let cw = (w - 2 * SIDE - 12) / 2;
                let top = rec_y();
                for i in 0..n {
                    let (c, row) = ((i % 2) as i32, (i / 2) as i32);
                    let x = SIDE + c * (cw + 12);
                    v.push((r(x, top + row * REC_H, x + cw, top + (row + 1) * REC_H - 4), Act::Recent(i)));
                }
            } else {
                let f = filtered();
                let s = SCROLL.get();
                v.extend((0..start_rows()).filter(|i| s + i < f.len()).map(|i| {
                    (r(18, list_y() + 40 * i as i32, w - 18, list_y() + 40 * (i as i32 + 1)), Act::App(s + i))
                }));
                if let Some(y) = store_y() {
                    v.push((r(SIDE, y, w - SIDE, y + 52), Act::Store));
                }
            }
            if QUERY.with_borrow(|q| q.is_empty()) {
                let bw = text_w(all_label(), 14, 600) + 24;
                v.push((r(w - SIDE - bw, 92, w - SIDE, 124), Act::AllApps));
            }
            v.push((r(18, h - 58, 230, h - 14), Act::Settings("ms-settings:")));
            v.push((r(w - 70, h - 58, w - SIDE, h - 14), Act::Power));
            v.push((r(w - SIDE - 42, 33, w - SIDE - 10, 65), Act::Keyboard)); // inside the search field, at its right end
            v.extend(pop::rects()); // last: on top of everything
            v
        }
    }
}

/// A pinned app: what lights up under the pointer, and exactly what a click reaches.
fn pin_cell(pw: i32, c: i32, row: i32) -> RECT {
    let (x, y) = (SIDE + c * pw, PIN_Y + row * PIN_H);
    r(x + 5, y, x + pw - 5, y + PIN_H - 6)
}

/// The hub's pinned apps wait for the button to come up, so their tiles can react while held; every other row acts at once.
fn pin_pressed(k: Kind, a: Act) -> Option<usize> {
    if k == Kind::Start
        && hub()
        && let Act::App(i) = a
    {
        Some(i)
    } else {
        None
    }
}

/// The button next to the title: to the list of every app, and back.
fn all_label() -> &'static str {
    if hub() {
        t!("Все приложения", "All apps", ja: "すべてのアプリ", pt: "Todos os apps", zh: "所有应用", es: "Todas las aplicaciones", de: "Alle Apps", fr: "Toutes les applications", tr: "Tüm uygulamalar", tw: "所有應用程式")
    } else {
        t!("Назад", "Back", ja: "戻る", pt: "Voltar", zh: "返回", es: "Atrás", de: "Zurück", fr: "Retour", tr: "Geri", tw: "返回")
    }
}

fn act_at(k: Kind, x: i32, y: i32) -> Option<(RECT, Act)> {
    if k == Kind::Start && pop::open() {
        return pop::rects().into_iter().find(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom);
    }
    rects(k).into_iter().rev().find(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom).or_else(|| {
        // a slice is not a box
        if k != Kind::Use {
            return None;
        }
        crate::usage::ring_at(x, y).map(|h| (r(0, 0, 0, 0), Act::Use(h)))
    })
}

// ---------- open / close ----------

pub fn init(hi: HINSTANCE) {
    pinned_load();
    unsafe {
        let class = wide("topbar_fly");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: hi,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..zeroed()
        };
        RegisterClassW(&wc);
    }
}

/// One row of a menu flyout: a label (with a window's icon when it stands for a window), a dim keyboard hint on the right,
/// a dot when it is the current choice, red when it destroys something, a separator line above it when `sep`.
pub struct MItem {
    pub icon: HICON,
    pub label: String,
    pub hint: std::borrow::Cow<'static, str>,
    pub on: bool,
    pub danger: bool,
    pub sep: bool,
    pub close: bool, // a window's row: a × on hover (and a middle click) closes that window only (#401)
}

impl MItem {
    pub fn new(label: impl Into<String>) -> Self {
        MItem {
            icon: null_mut(),
            label: label.into(),
            hint: "".into(),
            on: false,
            danger: false,
            sep: false,
            close: false,
        }
    }
    pub fn closable(mut self) -> Self {
        self.close = true;
        self
    }
    pub fn hint(mut self, h: impl Into<std::borrow::Cow<'static, str>>) -> Self {
        self.hint = h.into();
        self
    }
    pub fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
    pub fn sep(mut self) -> Self {
        self.sep = true;
        self
    }
}

type Pick = Box<dyn FnOnce(usize)>;
thread_local! {
    static MITEMS: RefCell<Vec<MItem>> = const { RefCell::new(Vec::new()) };
    static MHEAD: RefCell<Option<(HICON, &'static str, String, String)>> = const { RefCell::new(None) }; // icon (or a glyph when null), title, subtitle
    static MPICK: RefCell<Option<Pick>> = const { RefCell::new(None) };
    static MCLOSE: RefCell<Option<Pick>> = const { RefCell::new(None) }; // gets the index of a closable row whose × was clicked
    static MKEYS: RefCell<(String, Vec<&'static str>)> = const { RefCell::new((String::new(), Vec::new())) };
}
const MW: i32 = 272; // narrowest menu width
thread_local! { static MENU_W: Cell<i32> = const { Cell::new(MW) }; } // the open menu's width: its longest row fits

/// Width of `s` in the menu's font, in unscaled units.
pub(crate) fn text_w(s: &str, px: i32, weight: i32) -> i32 {
    if s.is_empty() {
        return 0;
    }
    unsafe {
        let dc = GetDC(null_mut());
        let f = CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, wide(ui_face()).as_ptr());
        let old = SelectObject(dc, f);
        let w: Vec<u16> = s.encode_utf16().collect();
        let mut sz = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(dc, w.as_ptr(), w.len() as i32, &mut sz);
        SelectObject(dc, old);
        DeleteObject(f);
        ReleaseDC(null_mut(), dc);
        sz.cx
    }
}

/// Room for a shortcut hint at the right of a row.
fn hint_room(hint: &str) -> i32 {
    if hint.is_empty() { 0 } else { text_w(hint, 12, 400) + 16 }
}

/// Wide enough for every label with its hint (translations are longer than the English), within reason.
fn menu_width(items: &[MItem]) -> i32 {
    let row = |it: &MItem| {
        14 + if it.icon.is_null() { 0 } else { 26 } + text_w(&it.label, 13, 400) + hint_room(&it.hint) + 18 + 34 + 14
    };
    items.iter().map(row).max().unwrap_or(0).clamp(MW, 460)
}
const MROW: i32 = 38;
const MHEAD_H: i32 = 58;

/// Menu flyout above the bar, centered on screen x `cx`. `pick` gets the index of the chosen item (not called on cancel).
/// A right click while a menu is open replaces it.
pub fn menu(
    cx: i32,
    head: Option<(HICON, &'static str, String, String)>,
    items: Vec<MItem>,
    pick: impl FnOnce(usize) + 'static,
) {
    if is_open(Kind::Menu) {
        close_now();
    }
    MENU_W.set(menu_width(&items));
    MITEMS.set(items);
    MHEAD.set(head);
    MPICK.set(Some(Box::new(pick)));
    MCLOSE.set(None);
    MKEYS.set((String::new(), Vec::new()));
    MENU_X.set(if vert() { cx } else { cx - sc(MENU_W.get()) / 2 }); // along a side bar it holds the anchor y
    toggle(Kind::Menu);
}

/// What the × of a closable row of the menu just opened does: gets that row's index. The menu closes, nothing is picked.
pub fn menu_closer(close: impl FnOnce(usize) + 'static) {
    MCLOSE.set(Some(Box::new(close)));
}

/// The × of a closable menu row, at its right end (logical px; the row runs from `t` to `b`).
fn close_box(w: i32, t: i32, b: i32) -> RECT {
    let s = (b - t - 8).clamp(14, 28);
    r(w - 12 - s, (t + b - s) / 2, w - 12, (t + b + s) / 2)
}

/// Letters that pick an item of the menu just opened, by its index ("" = none, two letters = typed one after the other).
pub fn menu_keys(keys: Vec<&'static str>) {
    // shown after the name: the letters were there but nothing told which (#321)
    MITEMS.with_borrow_mut(|items| {
        for (it, k) in items.iter_mut().zip(&keys).filter(|(_, k)| !k.is_empty()) {
            it.label += &format!(" ({})", k.to_uppercase());
        }
    });
    MKEYS.set((String::new(), keys));
}

/// (top, bottom) of each menu item in logical px, and the panel height.
fn menu_rows() -> (Vec<(i32, i32)>, i32) {
    let mut y = if MHEAD.with_borrow(|h| h.is_some()) { MHEAD_H + 9 } else { 6 };
    // a long menu on a small or scaled screen gets lower rows instead of running off it
    let row = MITEMS.with_borrow(|m| {
        let seps = m.iter().filter(|i| i.sep).count() as i32;
        let room = (unsafe { GetSystemMetrics(SM_CYSCREEN) } - bar_h() - sc(24)) * 100 / sc(100).max(1);
        ((room - y - 6 - 9 * seps) / (m.len() as i32).max(1)).clamp(22, MROW)
    });
    let rows = MITEMS.with_borrow(|m| {
        m.iter()
            .map(|it| {
                if it.sep {
                    y += 9;
                }
                y += row;
                (y - row, y)
            })
            .collect()
    });
    (rows, y + 6)
}

fn cleanup_menu(x: i32) {
    use winrust_common::disk_cleanup;
    let (volumes, unavailable) = if disk_cleanup::executable().is_some() {
        (
            disk_cleanup::volumes(),
            t!("Нет доступных дисков NTFS", "No NTFS drives available", pt: "Nenhum disco NTFS disponível", es: "No hay discos NTFS disponibles"),
        )
    } else {
        (
            Vec::new(),
            t!("Очистка диска не установлена", "Disk Cleaner is not installed", pt: "O Limpador de Disco não está instalado", es: "El Limpiador de disco no está instalado"),
        )
    };
    let items = if volumes.is_empty() {
        vec![MItem::new(unavailable)]
    } else {
        volumes.iter().map(|(_, label)| MItem::new(label)).collect()
    };
    menu(x, None, items, move |i| {
        if let Some(&(drive, _)) = volumes.get(i) {
            disk_cleanup::open(null_mut(), drive);
        }
    });
}

/// Right-click menu of an empty spot of the bar.
pub fn context_menu(x: i32) {
    let pu = crate::purge_installed();
    let mut items = vec![
        MItem::new(t!("Параметры Windows", "Windows Settings", ja: "Windows の設定", pt: "Configurações do Windows", zh: "Windows 设置", es: "Configuración de Windows", de: "Windows-Einstellungen", fr: "Paramètres Windows", tr: "Windows Ayarları", tw: "Windows 設定")).hint("Win+I"),
        MItem::new(t!("Персонализация", "Personalization", ja: "個人用設定", pt: "Personalização", zh: "个性化", es: "Personalización", de: "Personalisierung", fr: "Personnalisation", tr: "Kişiselleştirme", tw: "個人化", ko: "개인 설정")),
        MItem::new(t!("Диспетчер задач", "Task Manager", ja: "タスク マネージャー", pt: "Gerenciador de Tarefas", zh: "任务管理器", es: "Administrador de tareas", de: "Task-Manager", fr: "Gestionnaire des tâches", tr: "Görev Yöneticisi", tw: "工作管理員")).hint("Ctrl+Shift+Esc").sep(),
        MItem::new(winrust_common::disk_cleanup::label()),
        MItem::new(t!("Безопасное извлечение устройств", "Safely remove hardware", ja: "ハードウェアの安全な取り外し", pt: "Remover hardware com segurança", zh: "安全删除硬件", es: "Quitar hardware de forma segura", de: "Hardware sicher entfernen", fr: "Retirer le périphérique en toute sécurité", tr: "Donanımı güvenle kaldır", tw: "安全地移除硬體")),
        MItem::new(t!("Настройки панели", "Bar settings", ja: "バーの設定", pt: "Configurações da barra", zh: "任务栏设置", es: "Configuración de la barra", de: "Leisteneinstellungen", fr: "Paramètres de la barre", tr: "Çubuk ayarları", tw: "工作列設定", ko: "작업 표시줄 설정")),
        MItem::new(t!("Обновления WinRust", "WinRust updates", pt: "Atualizações do WinRust", es: "Actualizaciones de WinRust")),
        MItem::new(t!("Закрыть панель", "Close the bar", ja: "バーを閉じる", pt: "Fechar a barra", zh: "关闭任务栏", es: "Cerrar la barra", de: "Leiste schließen", fr: "Fermer la barre", tr: "Çubuğu kapat", tw: "關閉工作列")).danger().sep(),
    ];
    // one click steps the bar through 100 / 85 / 70 / 55 / 40 %, no need to open the settings
    let op = i18n::style::bar_opacity();
    items.insert(7, MItem::new(tf!("Прозрачность панели: {} % (сменить)", "Bar opacity: {} % (next)", ja: "バーの不透明度: {} % (次へ)", pt: "Opacidade da barra: {} % (próxima)", zh: "任务栏不透明度：{} %（切换）", op)));
    if pu {
        items.insert(8, MItem::new(t!("Удалить мусор Windows (необратимо)", "Remove Windows junk (irreversible)", ja: "Windows の不要なものを削除 (元に戻せません)", pt: "Remover lixo do Windows (irreversível)", zh: "删除 Windows 垃圾文件（不可恢复）", es: "Quitar la basura de Windows (irreversible)", de: "Windows-Ballast entfernen (nicht umkehrbar)", fr: "Supprimer les éléments superflus de Windows (irréversible)", tr: "Windows kalıntılarını sil (geri alınamaz)", tw: "清除 Windows 垃圾檔案（無法復原）")).danger());
    }
    let workspace = items.len() - 1;
    items.insert(
        workspace,
        MItem::new(t!("Рабочие наборы", "Workspaces", pt: "Espaços de trabalho", es: "Espacios de trabajo")).sep(),
    );
    let shell_key = r"HKCU\Software\rs-shell";
    let compatibility = winrust_common::reg::get_dword(shell_key, "ReplaceExplorer")
        .filter(|_| winrust_common::reg::get_dword(shell_key, "NativeDesktop") != Some(1));
    if compatibility.is_some() {
        items.insert(workspace + 1, MItem::new(t!("Совместимость с Проводником", "Explorer compatibility", pt: "Compatibilidade com o Explorer", es: "Compatibilidad con Explorer")).on(compatibility == Some(0)));
    }
    menu(x, None, items, move |i| unsafe {
        if i == workspace {
            return crate::workspaces::menu(x);
        }
        if i == workspace + 1
            && let Some(old) = compatibility
        {
            let owner = BAR.load(Relaxed) as HWND;
            let text = if winrust_common::reg::set_dword(shell_key, "ReplaceExplorer", u32::from(old == 0)) {
                t!("Выйдите и войдите снова, чтобы применить настройку.", "Sign out and back in to apply this setting.", pt: "Saia da sessão e entre novamente para aplicar. No modo de compatibilidade, o Explorer fica ativo por baixo da barra do WinRust.", es: "Cierra sesión y vuelve a entrar para aplicar este ajuste.")
            } else {
                t!("Не удалось сохранить настройку.", "Could not save the setting.", pt: "Não foi possível salvar a configuração.", es: "No se pudo guardar el ajuste.")
            };
            MessageBoxW(owner, wide(text).as_ptr(), wide("WinRust").as_ptr(), MB_OK | MB_ICONINFORMATION);
            return;
        }
        let i = if pu && i == 8 { 99 } else { i };
        match i {
            7 => {
                let steps = [100u8, 85, 70, 55, 40];
                let next = steps.iter().position(|&v| v == op).map_or(0, |k| (k + 1) % steps.len());
                i18n::style::set_bar_opacity(steps[next]);
                crate::settings::relook(false);
            }
            0 => open(&wide("ms-settings:")),
            1 => open(&wide("ms-settings:personalization")),
            2 => crate::run::open_task_manager(),
            3 => cleanup_menu(x),
            99 => crate::open_purge(),
            // Explorer's tray icon is gone with its taskbar; this is the dialog behind it (#303)
            4 => _ = Command::new("rundll32.exe").args(["shell32.dll,Control_RunDLL", "hotplug.dll"]).spawn(),
            5 => crate::bar_settings(),
            6 => winrust_common::settings::open("ms-settings:about"),
            _ => crate::close_bar(), // quits the bar, brings the Windows taskbar back
        }
    });
}

/// Starts the fade-out of the open flyout (it stays as a ghost window until the fade ends).
pub fn close() {
    let pin_held = PIN_PRESS.take().is_some();
    motion::forget(|k| (715_000..716_000).contains(&k)); // the next Start opens with no pinned tile still pressed
    let h = FH.replace(null_mut());
    FLY.set(None);
    START_HW.store(0, Relaxed);
    READ_TARGET.store(0, Relaxed);
    crate::usage::closed();
    if h.is_null() {
        return;
    }
    unsafe {
        if pin_held {
            ReleaseCapture();
        }
        repaint_bar(); // the search pill drops the typed text
        kill_ghost();
        GHOST.set((h, now_ms(), FIN.get()));
        KillTimer(h, 1);
        KillTimer(h, 7);
        motion::cancel(h, 2);
        motion::frame(h, 3);
    }
}

/// Closes without the fade (another flyout replaces it, or a fullscreen app needs the screen).
pub fn close_now() {
    close();
    unsafe { kill_ghost() };
}

unsafe fn kill_ghost() {
    let (g, _, _) = GHOST.replace((null_mut(), 0, (0, 0)));
    if !g.is_null() {
        DestroyWindow(g);
    }
}

fn opening_opacity(now: u64) -> f32 {
    if !motion::enabled() {
        return 1.0;
    }
    motion::enter(now.saturating_sub(T0.get()) as f32 / motion::MEDIUM)
}

fn fly_peak_alpha() -> f32 {
    if winrust_common::style::mica_enabled() && !style().square() && !style().glass() { 234.0 } else { 255.0 }
}

/// One frame of a flyout fade: opening rises up from the bar while fading in, closing fades out while sinking back down.
unsafe fn anim_step(hw: HWND) {
    let now = now_ms();
    let (g, gt0, gpos) = GHOST.get();
    if hw == g {
        let t = motion::progress(gt0, 0.0, motion::OUT);
        let q = motion::leave(t);
        SetLayeredWindowAttributes(hw, 0, ((1.0 - q) * fly_peak_alpha()) as u8, LWA_ALPHA);
        SetWindowPos(
            hw,
            null_mut(),
            gpos.0,
            gpos.1 + (q * sc(12) as f32) as i32,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        if t >= 1.0 {
            kill_ghost();
        } else {
            motion::frame(hw, 3);
        }
    } else if hw == FH.get() {
        let p = opening_opacity(now);
        SetLayeredWindowAttributes(hw, 0, (p * fly_peak_alpha()) as u8, LWA_ALPHA);
        let (x, y) = FIN.get();
        SetWindowPos(
            hw,
            null_mut(),
            x,
            y + ((1.0 - p) * sc(12) as f32) as i32,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        if p < 1.0 {
            motion::frame(hw, 3);
        }
    }
}

/// toggle() for a click on the panel's own bar button. The click can deactivate the panel first (closing it), and a
/// plain toggle then opened it again with its animation (#140): a panel of this kind closed that way just now stays closed.
pub fn toggle_click(k: Kind) {
    let (dk, t) = DEACT.replace((None, 0));
    if dk == Some(k) && unsafe { now_ms() }.saturating_sub(t) < 400 {
        return;
    }
    toggle(k);
}

/// What is typed into Start's search while it is open: the bar's search pill shows it (#228).
pub(crate) fn typed() -> Option<String> {
    (FLY.get() == Some(Kind::Start)).then(|| QUERY.with_borrow(|q| q.clone()))
}

pub(crate) fn sel_all() -> bool {
    FLY.get() == Some(Kind::Start) && SELALL.get()
}

pub(crate) fn caret_on() -> bool {
    !SELALL.get() && ((unsafe { now_ms() }.saturating_sub(CARET_AT.get())) / 530).is_multiple_of(2)
}

/// Puts the just opened Start panel over the bar's search pill, its left edge at screen `x` (#228).
pub(crate) fn move_over_pill(x: i32) {
    let x = x.min(unsafe { GetSystemMetrics(SM_CXSCREEN) } - sc(size(Kind::Start).0) - sc(8)).max(sc(8));
    let y = FIN.get().1;
    FIN.set((x, y));
    unsafe { SetWindowPos(FH.get(), null_mut(), x, y + sc(14), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
}

unsafe fn repaint_bar() {
    InvalidateRect(crate::BAR.load(Relaxed) as HWND, null(), 0);
}

/// Moves the just opened panel next to another monitor's bar (`bar`, screen coordinates).
pub(crate) fn move_to_bar(k: Kind, bar: RECT, top: bool) {
    if !is_open(k) {
        return;
    }
    let (w, h) = (sc(size(k).0), sc(size(k).1));
    let x = if k == Kind::Start { (bar.left + bar.right - w) / 2 } else { bar.right - w - sc(8) };
    let y = if top { bar.bottom + sc(8) } else { bar.top - sc(8) - h };
    // a shorter monitor than the main one: keep the top (Start's search field) on it, the bar may cover the bottom (#474)
    let mut mi: MONITORINFO = unsafe { zeroed() };
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    let y = if unsafe { GetMonitorInfoW(MonitorFromRect(&bar, MONITOR_DEFAULTTONEAREST), &mut mi) } != 0 {
        y.max(mi.rcMonitor.top + sc(8))
    } else {
        y
    };
    FIN.set((x, y));
    FIN_TOP.set(top);
    unsafe { SetWindowPos(FH.get(), null_mut(), x, y + sc(14), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
}

/// Preserve the monitor and the edge the flyout was attached to, including during its slide-in.
unsafe fn resize_state_panel(hw: HWND, k: Kind) {
    let (w, h) = (sc(size(k).0), sc(size(k).1));
    let mut r: RECT = zeroed();
    if GetClientRect(hw, &mut r) == 0 || (r.right, r.bottom) == (w, h) {
        return;
    }
    let (x, y) = FIN.get();
    let y = if FIN_TOP.get() { y } else { y + r.bottom - h };
    FIN.set((x, y));
    let offset = ((1.0 - opening_opacity(now_ms())) * sc(12) as f32) as i32;
    SetWindowPos(hw, null_mut(), x, y + offset, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    winrust_common::round_corners(hw, w, h, rr(16), false);
}

unsafe fn begin_state_reads(hw: HWND, k: Kind) {
    if !matches!(k, Kind::Quick | Kind::Wifi) {
        return;
    }
    READ_GENERATION.set(READ_GENERATION.get() + 1);
    READ_TARGET.store(hw as isize, Relaxed);
    SCAN_NETWORKS.set(k == Kind::Wifi);
    NET_READ.with_borrow_mut(|slot| slot.requested = true);
    QUICK_READ.with_borrow_mut(|slot| slot.requested = k == Kind::Quick);
    BRIGHT_READ.with_borrow_mut(|slot| slot.requested = k == Kind::Quick);
    deliver_reads(hw, k);
}

pub fn toggle(k: Kind) {
    // The panel counts as open only while its window is alive: Alt+F4 (or anything else destroying the window behind our
    // back) leaves the state saying "open", and then every Win press would only "close" a dead window and never open a new
    // one — the button looks dead until the bar restarts.
    if FLY.get() == Some(k) && unsafe { IsWindow(FH.get()) } != 0 {
        return close();
    }
    // No debounce here: a Win press right after the panel closed (or while it is still fading out) must open it. The bar is
    // WS_EX_NOACTIVATE, so the click that closes the panel never comes back as a second toggle of its own.
    close();
    unsafe {
        HV.with_borrow_mut(|m| m.retain(|k, _| *k < 1_000_000)); // flyout keys are >= 1_000_000: no stale glow from the last panel
        CTX.set(None);
        QUERY.set(String::new());
        QUERY_GEN.set(QUERY_GEN.get().wrapping_add(1));
        SELALL.set(false);
        SCROLL.set(0);
        SEL.set(0);
        PASS.set(None);
        NOTE.set(String::new());
        pop::close();
        OVER.set(None);
        ICON_PX_ATOM.store(icon_px(), Relaxed);
        let mut t: SYSTEMTIME = zeroed();
        GetLocalTime(&mut t);
        CAL.set((t.wYear as i32, t.wMonth as i32));
        SELDAY.set((0, 0, 0)); // each opening starts on today
        REM_TEXT.set(String::new());
        REM_PAST.set(false);
        match k {
            Kind::Wifi => {
                // Until the first reply, do not offer an adapter/network from a previous opening.
                NETS.set(Vec::new());
                CONN.set(None);
                NO_ACCESS.set(false);
                NET_READY.set(false);
            }
            Kind::Quick => {
                read_volume();
                crate::quick::refresh();
            }
            Kind::Cal => crate::notif::refresh(),
            Kind::Ntf => crate::notes::opened(),
            Kind::Start => {
                VIEW.set(0);
                PIN_PAGE.set(0);
                pinned_load(); // the search card (rs-launcher) can add to this list from another process
                let empty = APPS.lock().unwrap().is_empty();
                let stale = now_ms().saturating_sub(LAST_APPS_LOAD.load(Relaxed)) >= 60_000;
                if empty || stale {
                    std::thread::spawn(load_apps); // refresh at most once a minute, never blocking Start open
                }
            }
            _ => {}
        }
        let (w, h) = (sc(size(k).0), sc(size(k).1));
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let x = if vert() {
            side_x(w)
        } else {
            match k {
                Kind::Start => {
                    if i18n::style::start_left() || i18n::style::align_left() {
                        sc(8)
                    } else {
                        (sw - w) / 2
                    }
                }
                Kind::Menu => MENU_X.get().min(sw - w - sc(8)).max(sc(8)),
                Kind::Use => (USE_X.get() - w / 2).min(sw - w - sc(8)).max(sc(8)),
                _ => sw - w - sc(8),
            }
        };
        let class = wide("topbar_fly");
        // min/max, not clamp: a page taller than the screen (the bar page at 150 %) made clamp panic and the menu never
        // showed on a side bar (#271)
        let fy = if vert() && k == Kind::Menu {
            (MENU_X.get() - h / 2).min(GetSystemMetrics(SM_CYSCREEN) - h - sc(8)).max(sc(8))
        } else {
            pop_y(h)
        }; // above the bar (below it at the top of the screen)
        let hw = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED,
            class.as_ptr(),
            null(),
            WS_POPUP,
            x,
            fy + sc(14),
            w,
            h,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if hw.is_null() {
            return;
        }
        SetLayeredWindowAttributes(hw, 0, 0, LWA_ALPHA); // starts invisible, anim_step fades it in
        if k == Kind::Start {
            // accept file drops (an app dragged onto the panel is added to Start); the bar may be elevated, so lift UIPI for them
            DragAcceptFiles(hw, 1);
            for m in [WM_DROPFILES, 0x49 /* WM_COPYGLOBALDATA */, WM_COPYDATA] {
                ChangeWindowMessageFilterEx(hw, m, MSGFLT_ALLOW, null_mut());
            }
            START_HW.store(hw as isize, Relaxed);
            drain_ready_icons(); // absorb any icons pre-warmed at startup before the first paint
        }
        FIN.set((x, fy));
        FIN_TOP.set(at_top());
        T0.set(now_ms());
        winrust_common::round_corners(hw, w, h, rr(16), false);
        winrust_common::style::set_blur(
            hw,
            winrust_common::style::mica_enabled() && !style().square() && !style().glass(),
        );
        FH.set(hw);
        FLY.set(Some(k));
        begin_state_reads(hw, k);
        ShowWindow(hw, SW_SHOW);
        if k == Kind::Start {
            load_recent(); // a folder listing: quick, and Start is then drawn whole the first time
            // The fade changes only opacity and position. Draw Start before it begins.
            RedrawWindow(hw, null(), null_mut(), RDW_INVALIDATE | RDW_UPDATENOW);
        }
        if k == Kind::Use {
            crate::usage::opened(hw);
        }
        VOL_AT.set([motion::Slide::NEW; 2]);
        CAL_T.set((0, 0));
        force_fg(hw);
        if matches!(k, Kind::Quick | Kind::Wifi | Kind::Cal | Kind::Ntf) {
            SetTimer(hw, 1, 1000, None);
        }
        if k == Kind::Start {
            CARET_AT.set(now_ms());
            SetTimer(hw, 7, 530, None);
        }
        motion::frame(hw, 3);
    }
}

// ---------- actions ----------

unsafe fn slide(a: Act, x: i32, rect: RECT) {
    let f = ((x - rect.left - sc(10)) as f32 / (rect.right - rect.left - sc(20)) as f32).clamp(0.0, 1.0); // as track() draws it
    if a == Act::VolSlide {
        set_volume((f * 100.0).round() as i32);
    } else {
        BRIGHT.set(((f * 100.0) as i32).max(1));
    }
}

/// Wi-Fi radio on/off (the Wi-Fi tile), software radio of every adapter (first PHY of each).
unsafe fn wifi_radio(on: bool) {
    NET_READ.with_borrow_mut(ReadSlot::invalidate);
    crate::quick::set_wifi(on, move || unsafe { wifi_radio_wlan(on) });
}

/// The adapter's own software radio switch (the fallback): it cannot undo what Windows' radio manager switched off.
unsafe fn wifi_radio_wlan(on: bool) {
    for_each_wlan(|h, g| {
        let s = WLAN_PHY_RADIO_STATE {
            dwPhyIndex: 0,
            dot11SoftwareRadioState: if on { dot11_radio_state_on } else { dot11_radio_state_off },
            dot11HardwareRadioState: dot11_radio_state_on,
        };
        WlanSetInterface(
            h,
            g,
            wlan_intf_opcode_radio_state,
            size_of::<WLAN_PHY_RADIO_STATE>() as u32,
            &s as *const _ as *const _,
            null(),
        );
    });
}

/// Starts the i-th app of the filtered Start list and counts the launch (search ranks by it). false = no such row.
unsafe fn launch(i: usize) -> bool {
    let Some(app) = filtered().get(i).and_then(|&ai| APPS.lock().unwrap().get(ai).cloned()) else { return false };
    if let Some(g) = app.path_str.strip_prefix(GROUP) {
        let mut open = OPEN_GROUP.lock().unwrap();
        *open = if *open == g { String::new() } else { g.to_string() };
        OPEN_GROUP_GEN.set(OPEN_GROUP_GEN.get().wrapping_add(1));
        InvalidateRect(FH.get(), null(), 0);
        return false; // the panel stays
    }
    if app.is_store {
        bump_name(&app.name); // open() counts only .lnk files
    }
    open(&app.path);
    true
}

fn output_title() -> &'static str {
    t!("Вывод звука", "Audio output", ja: "音声出力", pt: "Saída de áudio", zh: "音频输出")
}

fn output_items(devices: &[winrust_common::audio::Dev]) -> Vec<MItem> {
    devices
        .iter()
        .enumerate()
        .map(|(i, dev)| {
            // Prefix duplicates so the number survives truncation on a narrow menu.
            let same = |d: &&winrust_common::audio::Dev| d.name == dev.name;
            let label = if devices.iter().filter(same).nth(1).is_some() {
                format!("{}. {}", devices[..i].iter().filter(same).count() + 1, dev.name)
            } else {
                dev.name.clone()
            };
            MItem::new(label).on(dev.default)
        })
        .collect()
}

unsafe fn output_menu() {
    use winrust_common::audio;
    let devices = audio::devices(false);
    if devices.is_empty() {
        let msg = t!("Нет доступных устройств вывода", "No audio outputs available", ja: "使用可能な出力デバイスがありません", pt: "Nenhuma saída disponível", zh: "没有可用的音频输出设备");
        MessageBoxW(FH.get(), wide(msg).as_ptr(), wide(output_title()).as_ptr(), MB_OK | MB_ICONINFORMATION);
        return;
    }
    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    let head = (null_mut(), "\u{E767}", output_title().into(), String::new());
    // Keep the original IDs even if a headset disconnects while the menu is open.
    menu(if vert() { pt.y } else { pt.x }, Some(head), output_items(&devices), move |i| {
        let Some(dev) = devices.get(i) else { return };
        let current = audio::default_device(false).and_then(|d| audio::dev_id(&d));
        if current.as_ref() != Some(&dev.id) && !audio::set_default(&dev.id) {
            let msg = t!("Не удалось сменить устройство вывода", "Could not switch audio output", ja: "音声出力を切り替えられませんでした", pt: "Não foi possível trocar a saída de áudio", zh: "切换音频输出失败，请检查设备连接");
            MessageBoxW(null_mut(), wide(msg).as_ptr(), wide(output_title()).as_ptr(), MB_OK | MB_ICONWARNING);
        }
        toggle(Kind::Quick);
    });
}

unsafe fn run_act(a: Act, rect: RECT, x: i32) {
    match a {
        Act::VolSlide | Act::BrightSlide => {
            if a == Act::BrightSlide {
                BRIGHT_READ.with_borrow_mut(ReadSlot::invalidate);
            }
            DRAG.set(if a == Act::VolSlide { 1 } else { 2 });
            SetCapture(FH.get());
            slide(a, x, rect);
        }
        Act::WifiMore => toggle(Kind::Wifi),
        Act::WifiScan => {
            SCAN_SPIN.set(now_ms());
            SCAN_NETWORKS.set(true);
            NET_READ.with_borrow_mut(|slot| slot.requested = true);
            deliver_reads(FH.get(), Kind::Wifi); // the 1 s timer then shows what the scan finds
            InvalidateRect(FH.get(), null(), 0);
        }
        Act::WifiSwitch => wifi_radio(WIFI.get() < 0 && NETS.with_borrow(|n| n.is_empty())),
        Act::Tile(i) => match i {
            0 => wifi_radio(WIFI.get() < 0),
            5 => {
                close();
                keys(&[VK_LWIN, VK_CONTROL, b'L' as u16]); // live captions
            }
            1 => match crate::quick::bluetooth() {
                Some(on) => crate::quick::set(false, !on),
                None => {
                    // no answer from the radio list (still reading, or Windows hides it from us): do not sit silent, show Windows' page
                    crate::quick::refresh();
                    NOTE.set(t!("Нет данных о Bluetooth, открываю параметры", "No Bluetooth state, opening Settings", ja: "Bluetooth の状態を取得できません。設定を開きます", pt: "Sem estado do Bluetooth, abrindo as Configurações", zh: "无法获取蓝牙状态，正在打开设置", es: "Sin estado de Bluetooth; abriendo Configuración", de: "Kein Bluetooth-Status, Einstellungen werden geöffnet", fr: "État Bluetooth indisponible, ouverture des Paramètres", tr: "Bluetooth durumu alınamadı, Ayarlar açılıyor", tw: "無法取得藍牙狀態，正在開啟設定").into());
                    open(&wide("ms-settings:bluetooth"));
                    close();
                }
            },
            2 => {
                NET_READ.with_borrow_mut(ReadSlot::invalidate);
                crate::quick::set(true, !crate::quick::airplane().unwrap_or(false));
            }
            3 => {
                let mut pt: POINT = zeroed();
                GetCursorPos(&mut pt);
                let (nar, mag) = (crate::quick::running("Narrator.exe"), crate::quick::running("Magnify.exe"));
                let (sticky, filter) = (crate::quick::sticky_keys(), crate::quick::filter_keys());
                let items = vec![
                    MItem::new(t!("Экранный диктор", "Narrator", ja: "ナレーター", pt: "Narrador", zh: "讲述人", es: "Narrador", de: "Sprachausgabe", fr: "Narrateur", tr: "Ekran Okuyucusu", tw: "朗讀程式")).hint("Win+Ctrl+Enter").on(nar),
                    MItem::new(t!("Экранная лупа", "Magnifier", ja: "拡大鏡", pt: "Lupa", zh: "放大镜", es: "Lupa", de: "Bildschirmlupe", fr: "Loupe", tr: "Büyüteç", tw: "放大鏡")).hint("Win +/Esc").on(mag),
                    MItem::new(t!("Залипание клавиш", "Sticky keys", ja: "固定キー機能", pt: "Teclas de Aderência", zh: "粘滞键", es: "Teclas especiales", de: "Einrastfunktion", fr: "Touches rémanentes", tr: "Yapışkan Tuşlar", tw: "相黏鍵")).on(sticky).sep(),
                    MItem::new(t!("Фильтрация ввода", "Filter keys", ja: "フィルター キー機能", pt: "Teclas de Filtro", zh: "筛选键", es: "Teclas filtro", de: "Anschlagverzögerung", fr: "Touches filtres", tr: "Filtre Tuşları", tw: "篩選鍵")).on(filter),
                ];
                menu(pt.x, None, items, move |i| match i {
                    0 => keys(&[VK_LWIN, VK_CONTROL, VK_RETURN]),
                    1 => keys(if mag { &[VK_LWIN, VK_ESCAPE] } else { &[VK_LWIN, VK_OEM_PLUS] }),
                    2 => crate::quick::set_keys(false, !sticky),
                    _ => crate::quick::set_keys(true, !filter),
                });
            }
            4 => {
                crate::quick::set_energy_saver(!crate::quick::energy_saver());
                quick_changed();
            }
            6 => match crate::quick::hotspot() {
                Some(on) => crate::quick::set_hotspot(!on),
                None => {
                    NOTE.set(t!("Нет подключения к интернету для раздачи, открываю параметры", "No internet connection to share, opening Settings", ja: "共有できるインターネット接続がありません。設定を開きます", pt: "Sem conexão com a internet para compartilhar, abrindo as Configurações", zh: "没有可共享的互联网连接，正在打开设置", es: "No hay conexión a internet para compartir, abriendo Configuración", de: "Keine Internetverbindung zum Teilen, Einstellungen werden geöffnet", fr: "Aucune connexion Internet à partager, ouverture des Paramètres", tr: "Paylaşılacak internet bağlantısı yok, Ayarlar açılıyor", tw: "沒有可分享的網際網路連線，正在開啟設定").into());
                    open(&wide("ms-settings:network-mobilehotspot"));
                    close();
                }
            },
            7 => {
                if !crate::quick::set_night_light(!crate::quick::night_light().unwrap_or(false)) {
                    open(&wide("ms-settings:nightlight")); // no state of its own yet (never set up) or an unknown layout
                    close();
                } else {
                    quick_changed();
                }
            }
            8 => {
                close();
                let _ = std::process::Command::new("DisplaySwitch.exe").spawn(); // Win+P's own panel; it needs no Explorer
            }
            _ => {}
        },
        Act::Media(j) => {
            if crate::quick::MEDIA.lock().unwrap().is_some() {
                crate::quick::media(j);
            }
        }
        Act::Use(h) => {
            if crate::usage::click(h) {
                close();
            }
            repaint_bar(); // the gauge of the open tab stays lit
        }
        Act::Mute => toggle_mute(),
        Act::Outputs => output_menu(),
        Act::Menu(i) => {
            close();
            if let Some(pick) = MPICK.take() {
                pick(i as usize);
            }
        }
        Act::MenuClose(i) => {
            close();
            MPICK.take();
            if let Some(shut) = MCLOSE.take() {
                shut(i as usize);
            }
        }
        Act::Settings(u) => {
            open(&wide(u));
            close();
        }
        Act::Awake => {
            crate::awake::toggle();
        }
        Act::Keyboard => touch_keyboard(), // the panel stays open: the keys go to its search field
        Act::Store => {
            if open_store() {
                close();
            } else {
                note(
                    t!("Магазин модов работает вместе с поиском rust-search: установите его в WinRust", "The mod store comes with rust-search: install it from WinRust", ja: "MOD ストアは rust-search と一緒に動作します: WinRust でインストールしてください", pt: "A loja de mods vem com o rust-search: instale-o pela WinRust", zh: "模组商店需要 rust-search：请在 WinRust 中安装", es: "La tienda de mods viene con rust-search: instálalo desde WinRust", de: "Der Mod-Store gehört zu rust-search: Installieren Sie es über WinRust", fr: "La boutique de mods est fournie avec rust-search : installez-le depuis WinRust", tr: "Mod mağazası rust-search ile gelir; WinRust üzerinden yükle", tw: "模組商店隨附於 rust-search：請從 WinRust 安裝"),
                );
            }
        }
        Act::CalPrev | Act::CalNext => {
            let (mut y, mut m) = CAL.get();
            m += if a == Act::CalNext { 1 } else { -1 };
            (y, m) = if m < 1 {
                (y - 1, 12)
            } else if m > 12 {
                (y + 1, 1)
            } else {
                (y, m)
            };
            CAL.set((y, m));
            CAL_T.set((now_ms(), if a == Act::CalNext { 1 } else { -1 }));
        }
        Act::Note(id) => crate::notif::dismiss(vec![id]),
        Act::NoteAll => toggle(Kind::Ntf),
        Act::Ntf(h) => crate::notes::click(h),
        Act::NoteOpen(id) => crate::notif::open(id),
        Act::NoteClear => crate::notif::clear(),
        Act::CalToday => {
            let mut t: SYSTEMTIME = zeroed();
            GetLocalTime(&mut t);
            let (was, now) = (CAL.get(), (t.wYear as i32, t.wMonth as i32));
            CAL.set(now);
            if was != now {
                CAL_T.set((now_ms(), if was < now { 1 } else { -1 }));
            }
            SELDAY.set((0, 0, 0));
        }
        Act::CalDay(d) => {
            let (y, m) = CAL.get();
            SELDAY.set((y, m, d));
        }
        Act::RemAdd => {
            REM_PAST.set(false);
            rem_commit();
        }
        Act::RemDel(i) => {
            if let Some(r) = crate::rem::on_day(pick_day()).get(i) {
                crate::rem::remove(r);
            }
        }
        Act::Net(i) => {
            let n = NETS.with_borrow(|n| {
                n.get(i).map(|n| (n.connected, n.profile.clone(), n.auth, n.secure, n.ssid.clone(), n.g))
            });
            let Some((connected, profile, auth, secure, ssid, iface)) = n else { return };
            if connected {
                // the card is information; its Disconnect button is the action
            } else if let Some(p) = profile {
                wifi_connect(&p, &iface);
                start_connecting(&ssid);
            } else if !secure {
                NETS.with_borrow(|l| wifi_join(&l[i], ""));
            } else if matches!(auth, 4 | 7 | 8 | 9) {
                PASS.set(Some((i, String::new())));
            } else {
                open(&wide("ms-settings:network-wifi"));
                close();
            }
        }
        Act::NetOff => {
            for_each_wlan(|h, g| _ = WlanDisconnect(h, g, null()));
            CONNECTING.set(None);
            NOTE.set(t!("Отключено", "Disconnected", ja: "切断", pt: "Desconectado", zh: "已断开", es: "Desconectado", de: "Getrennt", fr: "Déconnecté", tr: "Bağlı değil", tw: "已中斷連線").into());
            networks_changed();
        }
        Act::Ctx(j) => {
            let Some((ssid, ..)) = CTX.take() else { return };
            match ctx_items(&ssid).get(j as usize).map(|i| i.1) {
                Some(0) => {
                    if let Some(i) = NETS.with_borrow(|n| n.iter().position(|n| n.ssid == ssid)) {
                        run_act(Act::Net(i), rect, x);
                    }
                }
                Some(1) => run_act(Act::NetOff, rect, x),
                Some(2) => forget(&ssid),
                Some(3) => {
                    open(&wide("ms-settings:network-wifisettings"));
                    close();
                }
                _ => {}
            }
        }
        Act::App(i) => {
            if launch(i) {
                close();
            }
        }
        Act::AllApps => {
            VIEW.set(1 - VIEW.get());
            SCROLL.set(0);
            SEL.set(0);
            InvalidateRect(FH.get(), null(), 0);
        }
        Act::Recent(i) => {
            let Some(f) = RECENT.lock().unwrap().get(i).cloned() else { return };
            close();
            // aside: a file on a computer that is off holds up whoever asks for it
            std::thread::spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                open(&f.path); // as the apps: never with the bar's elevated token
            });
        }
        Act::Power => pop::power(rect),
        Act::Pop(j) => pop::run(FH.get(), j as usize),
    }
}

/// 0 lock, 1 sleep, 2 restart, 3 shut down.
fn power(p: u8) {
    let run = |exe: &str, args: &[&str]| drop(Command::new(exe).args(args).creation_flags(NO_WINDOW).spawn());
    match p {
        0 => run("rundll32.exe", &["user32.dll,LockWorkStation"]),
        1 => drop(std::thread::spawn(sleep_now)), // on its own thread: the call returns only after wake-up
        2 => run("shutdown", &["/r", "/t", "0"]),
        _ => run("shutdown", &["/s", "/t", "0"]),
    }
}

pub use winrust_common::power::sleep_now;

// ---------- painting ----------

/// A slider: a 4 px track filled in the accent up to `frac`, and a knob with a ring of the card around it.
unsafe fn track(dc: HDC, rc: RECT, frac: f32) {
    let (l, rr, m, th) = (rc.left + sc(10), rc.right - sc(10), (rc.top + rc.bottom) / 2, sc(2));
    fill(dc, RECT { left: l, top: m - th, right: rr, bottom: m + th }, tok().track, 2 * th);
    let x = l + ((rr - l) as f32 * frac.clamp(0.0, 1.0)) as i32;
    fill(dc, RECT { left: l, top: m - th, right: x.max(l + 2 * th), bottom: m + th }, pal().accent, 2 * th);
    let dot = |d: i32, c: u32| fill(dc, RECT { left: x - d, top: m - d, right: x + d, bottom: m + d }, c, 2 * d);
    dot(sc(13), card());
    dot(sc(9), pal().accent);
}

/// A switch: the track takes the accent and the knob glides across.
pub(crate) unsafe fn switch(dc: HDC, rc: RECT, on: bool, key: i32) {
    let l = motion::level(key, on);
    let h = rc.bottom - rc.top;
    fill(dc, rc, mix(tok().outline, pal().accent, l), h);
    let mid = inset(rc, sc(2).max(1));
    if l < 1.0 {
        fill(dc, mid, mix(card(), pal().accent, l), h - 2 * sc(2).max(1));
    }
    let d = (h / 2 - sc(5)).max(3);
    let x = rc.left + h / 2 + ((rc.right - rc.left - h) as f32 * l) as i32;
    let y = (rc.top + rc.bottom) / 2;
    fill(dc, RECT { left: x - d, top: y - d, right: x + d, bottom: y + d }, mix(pal().dim, on_accent(), l), 2 * d);
}

/// The last minute of the network as a line with its area filled: the down and the up together, the newest at the right.
unsafe fn traffic_line(dc: HDC, rc: RECT, v: &[crate::usage::Traffic]) {
    let top = v.iter().map(|t| t.down + t.up).fold(1.0f32, f32::max); // never under 1 Mb/s: silence is a flat line
    let (w, h) = ((rc.right - rc.left) as f32, (rc.bottom - rc.top) as f32);
    let base = rc.bottom as f32 - 1.0;
    let at = |i: usize| {
        let x = rc.right as f32 - (v.len() - 1 - i) as f32 * w / 59.0;
        (x, base - (v[i].down + v[i].up) / top * (h - sc(4) as f32))
    };
    fill(dc, RECT { top: rc.bottom - 1, ..rc }, mix(card(), pal().text, 0.12), 0);
    if v.len() < 2 {
        return;
    }
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let argb = crate::usage::argb(pal().accent);
    let mut pts: Vec<PointF> = (0..v.len()).map(at).map(|(x, y)| PointF { X: x, Y: y }).collect();
    let mut pen: *mut GpPen = null_mut();
    GdipCreatePen1(argb, sc(2) as f32, UnitPixel, &mut pen);
    GdipDrawLines(g, pen, pts.as_ptr(), pts.len() as i32);
    GdipDeletePen(pen);
    pts.push(PointF { X: rc.right as f32, Y: base });
    pts.push(PointF { X: pts[0].X, Y: base });
    let mut br: *mut GpSolidFill = null_mut();
    GdipCreateSolidFill(argb & 0x00FF_FFFF | 0x2C00_0000, &mut br);
    GdipFillPolygon(g, br as *mut GpBrush, pts.as_ptr(), pts.len() as i32, FillModeAlternate);
    GdipDeleteBrush(br as *mut GpBrush);
    GdipDeleteGraphics(g);
}

/// "Hoje é terça-feira, 15 de dezembro", as Windows' language writes a date.
unsafe fn today_line() -> String {
    let mut t: SYSTEMTIME = zeroed();
    GetLocalTime(&mut t);
    let mut b = [0u16; 80];
    let pt = winrust_common::lang!() == winrust_common::Lang::Pt;
    let pic = wide("dddd, d 'de' MMMM");
    let n =
        GetDateFormatW(0x0400, if pt { 0 } else { 2 }, &t, if pt { pic.as_ptr() } else { null() }, b.as_mut_ptr(), 80)
            .max(1) as usize
            - 1;
    let d = String::from_utf16_lossy(&b[..n]).replace("-feira", "");
    tf!("Сегодня {d}", "Today is {d}", pt: "Hoje é {d}", es: "Hoy es {d}", de: "Heute ist {d}", fr: "Aujourd’hui, {d}", ja: "今日は{d}", zh: "今天是{d}")
}

/// A raised rounded surface: a hairline edge (a soft shadow on the light style) around `base`.
unsafe fn surface(dc: HDC, rc: RECT, base: u32, rad: i32) {
    let light = style().light();
    if light {
        fill(dc, RECT { top: rc.top + sc(1), bottom: rc.bottom + sc(2), ..rc }, mix(pal().bg, pal().dim, 0.16), rad);
    }
    fill(dc, rc, if light { mix(pal().bg, pal().line, 0.9) } else { mix(base, pal().text, 0.07) }, rad);
    fill(dc, RECT { left: rc.left + 1, top: rc.top + 1, right: rc.right - 1, bottom: rc.bottom - 1 }, base, rad - 2);
}

fn inset(rc: RECT, d: i32) -> RECT {
    RECT { left: rc.left + d, top: rc.top + d, right: rc.right - d, bottom: rc.bottom - d }
}

unsafe fn drain_ready_icons() -> bool {
    let ready: Vec<(Vec<u16>, isize)> = {
        let mut g = ICON_DONE.lock().unwrap();
        if g.is_empty() {
            return false;
        }
        std::mem::take(&mut *g)
    };
    ICONS.with_borrow_mut(|m| {
        if m.len() + ready.len() > ICON_CACHE_CAP {
            for (_, ic) in m.drain() {
                if !ic.is_null() {
                    DestroyIcon(ic);
                }
            }
        }
        for (path, raw) in ready {
            let ic = raw as HICON;
            if let Some(old) = m.insert(path, ic)
                && !old.is_null()
                && old != ic
            {
                DestroyIcon(old);
            }
        }
    });
    true
}

#[derive(Clone, Copy)]
struct QuickState {
    access: bool,
    saver: bool,
    night_light: Option<bool>,
}

impl QuickState {
    fn read() -> Self {
        use crate::quick;
        Self { access: quick::accessibility_on(), saver: quick::energy_saver(), night_light: quick::night_light() }
    }
}

unsafe fn paint(hw: HWND, k: Kind) {
    let mut ps: PAINTSTRUCT = zeroed();
    let wdc = BeginPaint(hw, &mut ps);
    let mut cr: RECT = zeroed();
    GetClientRect(hw, &mut cr);
    BUSY.set(false);
    let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cr.right, cr.bottom));
    let old = SelectObject(dc, bmp);
    fill(dc, cr, if style().light() { mix(pal().bg, pal().dim, 0.3) } else { mix(pal().bg, pal().text, 0.12) }, sc(16));
    fill(dc, inset(cr, 1), pal().bg, sc(16));
    winrust_common::style::backdrop(dc, inset(cr, 1), sc(100) as f32 / 100.0);
    SetBkMode(dc, TRANSPARENT as i32);
    motion::BUSY.set(false);
    let (f_txt, f_small, f_glyph, f_title) =
        (fnt(14, 400, false), fnt(13, 400, false), fnt(16, 400, true), fnt(15, 600, false));
    let (f_semi, f_gs) = (fnt(14, 600, false), fnt(11, 400, true));
    let card = card();
    let of = SelectObject(dc, f_txt);
    let (w, h) = size(k);
    let over = OVER.get();
    let hot = |a: Act| over == Some(a);
    // hover highlight that fades; the key is the element's position (flyout keys start at 1_000_000)
    let g = |a: Act, rc: RECT, from: u32, to: u32, rad: i32| {
        glow(dc, rc.top * 4096 + rc.left + 1_000_000, hot(a), rc, from, to, rad)
    };
    let (vol, muted) = VOL.get();

    match k {
        Kind::Quick => {
            let rs = rects(k);
            let q = WIFI.get();
            let text_of = |on: Option<bool>, she: bool| match (on, she) {
                // she: the Portuguese name of the switch is feminine
                (Some(true), true) => {
                    t!("Вкл.", "On", pt: "Ligada", ja: "オン", zh: "开", es: "Activado", de: "Ein", fr: "Activé", tr: "Açık", tw: "開啟")
                }
                (Some(true), false) => {
                    t!("Вкл.", "On", pt: "Ligado", ja: "オン", zh: "开", es: "Activado", de: "Ein", fr: "Activé", tr: "Açık", tw: "開啟")
                }
                (Some(false), true) => {
                    t!("Выкл.", "Off", pt: "Desligada", ja: "オフ", zh: "关", es: "Desactivado", de: "Aus", fr: "Désactivé", tr: "Kapalı", tw: "關閉")
                }
                (Some(false), false) => {
                    t!("Выкл.", "Off", pt: "Desligado", ja: "オフ", zh: "关", es: "Desactivado", de: "Aus", fr: "Désactivé", tr: "Kapalı", tw: "關閉")
                }
                (None, _) => {
                    t!("Недоступно", "Not available", pt: "Indisponível", es: "No disponible", de: "Nicht verfügbar", fr: "Indisponible")
                }
            };
            // the Wi-Fi card: the network, its switch, the way to the list and the last minute
            let wc = r(16, 16, w - 16, 16 + WIFI_H);
            fill(dc, wc, card, sc(16));
            g(Act::WifiMore, wc, card, mix(card, pal().text, 0.03), sc(16));
            let on = q >= 0;
            let name = NETS.with_borrow(|n| n.iter().find(|n| n.connected).map(|n| n.ssid.clone()));
            let (head, sub) = match net() {
                Link::Wifi(q) => (name.unwrap_or_else(|| "Wi‑Fi".into()), match arcs_lit(q) {
                    3 => t!("Подключено, сильный сигнал", "Connected, strong signal", pt: "Conectada, sinal forte", es: "Conectada, señal fuerte", de: "Verbunden, starkes Signal", fr: "Connecté, signal fort"),
                    2 => t!("Подключено, средний сигнал", "Connected, fair signal", pt: "Conectada, sinal médio", es: "Conectada, señal media", de: "Verbunden, mittleres Signal", fr: "Connecté, signal moyen"),
                    _ => t!("Подключено, слабый сигнал", "Connected, weak signal", pt: "Conectada, sinal fraco", es: "Conectada, señal débil", de: "Verbunden, schwaches Signal", fr: "Connecté, signal faible"),
                }),
                Link::NoInternet(_) => (name.unwrap_or_else(|| "Wi‑Fi".into()), t!("Подключено, но интернета нет", "Connected, no internet", pt: "Conectada, sem internet", es: "Conectada, sin internet", de: "Verbunden, kein Internet", fr: "Connecté, sans internet")),
                Link::Cable => (t!("Кабель", "Cable", pt: "Cabo de rede", es: "Cable de red", de: "Netzwerkkabel", fr: "Câble réseau").into(), t!("В интернете по кабелю", "Online over the cable", pt: "Conectado pelo cabo", es: "Conectado por cable", de: "Online über Kabel", fr: "Connecté par câble")),
                Link::Offline => ("Wi‑Fi".into(), t!("Нет подключения", "Not connected", pt: "Sem conexão", es: "Sin conexión", de: "Nicht verbunden", fr: "Non connecté")),
            };
            if matches!(net(), Link::Cable) {
                SelectObject(dc, fnt(18, 400, true));
                text(dc, "\u{E839}", r(28, 32, 56, 60), pal().accent, DT_CENTER);
            } else {
                wifi_glyph(
                    dc,
                    sc(42),
                    sc(45),
                    sc(20),
                    if on { arcs_lit(q) } else { 0 },
                    if on { pal().accent } else { pal().text },
                    mix(card, pal().text, 0.3),
                    if q < 0 { 1 } else { 0 },
                );
            }
            SelectObject(dc, fnt(15, 600, false));
            text(dc, &head, r(64, 26, w - 120, 47), pal().text, DT_LEFT);
            SelectObject(dc, f_txt);
            text(dc, sub, r(64, 46, w - 120, 66), pal().dim, DT_LEFT);
            switch(dc, r(w - 112, 37, w - 72, 59), on || NETS.with_borrow(|n| !n.is_empty()), 713_000);
            SelectObject(dc, fnt(12, 400, true));
            let way = motion::hover(713_010, over == Some(Act::WifiMore));
            text(dc, "\u{E76C}", r(w - 58, 32, w - 26, 64), mix(pal().dim, pal().text, way), DT_CENTER);
            let tr = crate::usage::traffic();
            traffic_line(dc, r(30, 72, w - 30, 110), &tr);
            let last = tr.last().copied().unwrap_or_default();
            let rate = |v: f32| crate::usage::decimal(v as f64, if (0.05..10.0).contains(&v) { 1 } else { 0 });
            let mut x = 30;
            for (arrow, v) in [("↓", last.down), ("↑", last.up)] {
                SelectObject(dc, f_txt);
                text(dc, arrow, r(x, 114, x + 14, 136), pal().dim, DT_LEFT);
                let n = rate(v);
                let nw = text_size(dc, f_semi, &n).0;
                SelectObject(dc, f_semi);
                let at = sc(x + 12);
                text(
                    dc,
                    &n,
                    RECT { left: at, top: sc(114), right: at + nw + sc(6), bottom: sc(136) },
                    pal().text,
                    DT_LEFT,
                );
                SelectObject(dc, f_txt);
                text(
                    dc,
                    "Mb/s",
                    RECT { left: at + nw + sc(4), top: sc(114), right: at + nw + sc(60), bottom: sc(136) },
                    pal().text,
                    DT_LEFT,
                );
                x += 92;
            }
            text(
                dc,
                t!("последняя минута", "last minute", pt: "último minuto", es: "último minuto", de: "letzte Minute", fr: "dernière minute"),
                r(w - 170, 114, w - 30, 136),
                pal().dim,
                DT_RIGHT,
            );
            // the switches
            let QuickState { access: acc, saver: eco, night_light: night } = QUICK_CACHE.get();
            let (bt, air, spot) = (crate::quick::bluetooth(), crate::quick::airplane(), crate::quick::hotspot());
            let states = [
                false,
                bt == Some(true),
                air == Some(true),
                acc,
                eco,
                false,
                spot == Some(true),
                night == Some(true),
                false,
            ];
            let tiles: [(&str, &str, &str); TILES as usize] = [
                ("", "", ""),
                (
                    "\u{E702}",
                    t!("Bluetooth", "Bluetooth", ja: "Bluetooth", pt: "Bluetooth", zh: "蓝牙", tw: "藍牙"),
                    text_of(bt, false),
                ),
                (
                    "\u{E709}",
                    t!("Авиарежим", "Airplane mode", ja: "機内モード", pt: "Modo avião", zh: "飞行模式", es: "Modo avión", de: "Flugzeugmodus", fr: "Mode avion", tr: "Uçak modu", tw: "飛航模式"),
                    text_of(Some(air == Some(true)), false),
                ),
                (
                    "\u{E776}",
                    t!("Спец. возможности", "Accessibility", ja: "アクセシビリティ", pt: "Acessibilidade", zh: "辅助功能", es: "Accesibilidad", de: "Barrierefreiheit", fr: "Accessibilité", tr: "Erişilebilirlik", tw: "協助工具"),
                    if acc {
                        text_of(Some(true), true)
                    } else {
                        t!("Открыть", "Open options", pt: "Abrir opções", es: "Abrir opciones", de: "Optionen öffnen", fr: "Ouvrir les options")
                    },
                ),
                (
                    "\u{E945}",
                    t!("Экономия энергии", "Energy saver", ja: "省エネ", pt: "Economia de energia", zh: "节能模式", es: "Modo ahorro", de: "Energiesparmodus", fr: "Économiseur d’énergie", tr: "Enerji tasarrufu", tw: "節能模式"),
                    text_of(Some(eco), true),
                ),
                (
                    "\u{E7F0}",
                    t!("Субтитры", "Live captions", ja: "ライブ キャプション", pt: "Legendas ao vivo", zh: "实时字幕", es: "Subtítulos", de: "Live-Untertitel", fr: "Sous-titres en direct", tr: "Canlı altyazılar", tw: "即時輔助字幕"),
                    t!("Вкл. или выкл.", "Turn on or off", pt: "Ligar ou desligar", es: "Activar o desactivar", de: "Ein- oder ausschalten", fr: "Activer ou non"),
                ),
                (
                    "\u{E704}",
                    t!("Точка доступа", "Mobile hotspot", ja: "モバイル ホットスポット", pt: "Hotspot móvel", zh: "移动热点", es: "Zona Wi-Fi", de: "Mobiler Hotspot", fr: "Point d’accès mobile", tr: "Mobil erişim noktası", tw: "行動熱點"),
                    text_of(spot, false),
                ),
                (
                    "\u{E708}",
                    t!("Ночной свет", "Night light", ja: "夜間モード", pt: "Luz noturna", zh: "夜间模式", es: "Luz nocturna", de: "Nachtlicht", fr: "Éclairage nocturne", tr: "Gece ışığı", tw: "夜間光線"),
                    text_of(Some(night == Some(true)), true),
                ),
                (
                    "\u{E7F4}",
                    t!("Проецировать", "Project", ja: "表示", pt: "Projetar", zh: "投影", es: "Proyectar", de: "Projizieren", fr: "Projeter", tr: "Yansıt", tw: "投影"),
                    t!("Выбрать экран", "Choose the screen", pt: "Escolher a tela", es: "Elegir la pantalla", de: "Anzeige wählen", fr: "Choisir l’écran"),
                ),
            ];
            let drawn = tiles_drawn();
            let lifted = TILE_GRAB.get().filter(|&g| dragging(g)).map(|g| g.0 as usize);
            // the dragged tile last, so it passes over the others
            let mut ids: Vec<usize> = (1..tiles.len()).filter(|&i| Some(i) != lifted).collect();
            ids.extend(lifted.filter(|&i| i > 0));
            for i in ids {
                let (glyph, label, sub) = tiles[i];
                let (tl, tt) = drawn[i];
                let full = r(tl, tt, tl + TILE_W, tt + TILE_H);
                if lifted == Some(i) {
                    // lifted off the grid: a soft shadow under it
                    fill(
                        dc,
                        RECT {
                            left: full.left - sc(2),
                            top: full.top + sc(4),
                            right: full.right + sc(2),
                            bottom: full.bottom + sc(8),
                        },
                        mix(pal().bg, 0, if style().light() { 0.12 } else { 0.5 }),
                        sc(16),
                    );
                }
                fill(dc, full, card, sc(16));
                g(Act::Tile(i as u8), full, card, mix(card, pal().text, 0.05), sc(16));
                let lit = motion::level(713_100 + i as i32, states[i]);
                let plate = r(tl + 10, tt + 11, tl + 44, tt + 45);
                fill(dc, plate, mix(mix(card, pal().text, 0.07), pal().accent, lit), sc(16));
                SelectObject(dc, f_glyph);
                text(dc, glyph, plate, mix(pal().text, on_accent(), lit), DT_CENTER);
                let end = if more(i as u8).is_some() { TILE_W - 32 } else { TILE_W - 6 };
                // a long name takes a size smaller rather than lose its end
                let room = sc(end - 54);
                SelectObject(dc, if text_size(dc, f_semi, label).0 <= room { f_semi } else { fnt(13, 600, false) });
                text(dc, label, r(tl + 54, tt + 9, tl + end, tt + 29), pal().text, DT_LEFT);
                SelectObject(dc, f_txt);
                text(dc, sub, r(tl + 54, tt + 28, tl + end, tt + 48), pal().dim, DT_LEFT);
                if let Some(m) = more(i as u8) {
                    let mr = r(tl + TILE_W - 32, tt + 10, tl + TILE_W - 4, tt + TILE_H - 10);
                    g(m, mr, card, mix(card, pal().text, 0.1), sc(12));
                    SelectObject(dc, f_gs);
                    text(dc, "\u{E76C}", mr, if over == Some(m) { pal().text } else { pal().dim }, DT_CENTER);
                }
            }
            // sliders sit together on one card
            fill(dc, r(16, SL_TOP - 8, w - 16, media_top() - 8), card, sc(16));
            let mut at = VOL_AT.get();
            let b = BRIGHT.get();
            let mut slider = |i: usize, y: i32, v: i32, act: Act| {
                let to = v.max(0) as f32 / 100.0;
                // under the finger the knob is where the finger is; a wheel or a key sends it there
                let f = if DRAG.get() as usize == i + 1 {
                    at[i] = motion::Slide::NEW;
                    at[i].to(to, 1.0)
                } else {
                    at[i].to(to, motion::QUICK)
                };
                track(dc, rs.iter().find(|(_, a)| *a == act).unwrap().0, f);
                SelectObject(dc, fnt(15, 400, false));
                text(dc, &v.max(0).to_string(), r(w - 60, y, w - 28, y + 40), pal().text, DT_RIGHT);
            };
            slider(0, SL_TOP, if muted { 0 } else { vol }, Act::VolSlide);
            if b >= 0 {
                slider(1, SL_TOP + 40, b, Act::BrightSlide);
                SelectObject(dc, f_glyph);
                text(dc, "\u{E706}", r(24, SL_TOP + 40, 62, SL_TOP + 80), pal().text, DT_CENTER);
            }
            VOL_AT.set(at);
            g(Act::Mute, r(26, SL_TOP + 3, 60, SL_TOP + 37), card, mix(card, pal().text, 0.08), sc(16));
            crate::volume::speaker(
                dc,
                sc(43),
                sc(SL_TOP + 20),
                sc(19),
                vol,
                muted,
                if muted { bad() } else { pal().text },
                mix(card, pal().text, 0.3),
                713_020,
            );
            let row = rs.iter().find(|(_, a)| *a == Act::Outputs).unwrap().0;
            g(Act::Outputs, row, card, mix(card, pal().text, 0.06), sc(12));
            SelectObject(dc, f_txt);
            let out = t!("Вывод", "Output", pt: "Saída", es: "Salida", de: "Ausgabe", fr: "Sortie");
            let ow = text_size(dc, f_txt, out).0;
            text(dc, out, RECT { left: row.left + sc(14), ..row }, pal().dim, DT_LEFT);
            SelectObject(dc, fnt(15, 400, false));
            OUTPUT_NAME.with_borrow(|name| {
                let label = if name.is_empty() { output_title() } else { name.as_str() };
                text(
                    dc,
                    label,
                    RECT { left: row.left + sc(28) + ow, right: row.right - sc(36), ..row },
                    pal().text,
                    DT_LEFT | DT_END_ELLIPSIS,
                );
            });
            SelectObject(dc, f_gs);
            text(dc, "\u{E76C}", RECT { left: row.right - sc(36), ..row }, pal().dim, DT_CENTER);
            // the player: what plays now, previous / play-pause / next
            let mc = media_card(w);
            fill(dc, mc, card, sc(16));
            let m = crate::quick::MEDIA.lock().unwrap().clone();
            let tr = RECT {
                left: mc.left + sc(14),
                top: mc.top + sc(11),
                right: mc.right - sc(6 + 40 * 3 + 4),
                bottom: mc.top + sc(31),
            };
            match &m {
                Some(m) => {
                    SelectObject(dc, fnt(15, 600, false));
                    text(
                        dc,
                        if m.title.is_empty() {
                            t!("Без названия", "Untitled", ja: "タイトルなし", pt: "Sem título", zh: "无标题", es: "Sin título", de: "Ohne Titel", fr: "Sans titre", tr: "Başlıksız", tw: "無標題")
                        } else {
                            &m.title
                        },
                        tr,
                        pal().text,
                        DT_LEFT | DT_END_ELLIPSIS,
                    );
                    SelectObject(dc, f_txt);
                    text(
                        dc,
                        &m.artist,
                        RECT { top: tr.bottom, bottom: tr.bottom + sc(20), ..tr },
                        pal().dim,
                        DT_LEFT | DT_END_ELLIPSIS,
                    );
                }
                None => {
                    SelectObject(dc, f_txt);
                    text(
                        dc,
                        t!("Ничего не воспроизводится", "Nothing playing", ja: "再生中のメディアはありません", pt: "Nada tocando", zh: "没有正在播放的内容", es: "Nada en reproducción", de: "Keine Wiedergabe", fr: "Aucune lecture", tr: "Çalan bir şey yok", tw: "沒有播放中的內容"),
                        RECT { top: mc.top, bottom: mc.bottom, ..tr },
                        pal().dim,
                        DT_LEFT,
                    );
                }
            }
            SelectObject(dc, f_glyph);
            let playing = m.as_ref().is_some_and(|m| m.playing);
            for (rc, a) in rs.iter().filter(|(_, a)| matches!(a, Act::Media(_))) {
                let Act::Media(j) = *a else { continue };
                if m.is_some() {
                    g(*a, *rc, card, mix(card, pal().text, 0.08), sc(16));
                }
                let glyph = match j {
                    0 => "\u{E892}",
                    2 => "\u{E893}",
                    _ if playing => "\u{E769}",
                    _ => "\u{E768}",
                };
                text(dc, glyph, *rc, if m.is_some() { pal().text } else { mix(card, pal().text, 0.35) }, DT_CENTER);
            }
            // footer: the battery where there is one, else how the switches move; the settings gear
            let (pct, ac) = BAT.get();
            let mut left = 18;
            if pct >= 0 {
                SelectObject(dc, f_glyph);
                text(
                    dc,
                    if ac { "\u{E83E}" } else { "\u{E83F}" },
                    r(18, h - 46, 42, h - 10),
                    if ac {
                        good()
                    } else if pct <= 15 {
                        bad()
                    } else {
                        pal().text
                    },
                    DT_CENTER,
                );
                SelectObject(dc, f_semi);
                text(dc, &format!("{pct}%"), r(48, h - 46, 92, h - 10), pal().text, DT_LEFT);
                left = 100;
            }
            SelectObject(dc, f_txt);
            text(
                dc,
                t!("Кнопки можно перетаскивать", "Drag the buttons to reorder them", pt: "Arraste para reordenar", es: "Arrastra para ordenar", de: "Zum Ordnen ziehen", fr: "Glissez pour ordonner"),
                r(left, h - 46, w - 202, h - 10),
                pal().dim,
                DT_LEFT | DT_END_ELLIPSIS,
            );
            let awake_rc = awake_rect(w, h);
            let awake_on = crate::awake::active();
            let awake_lit = motion::level(713_199, awake_on);
            let awake_bg = mix(card, pal().accent, awake_lit);
            let awake_hv = mix(awake_bg, pal().text, if awake_on { 0.1 } else { 0.06 });
            g(Act::Awake, awake_rc, awake_bg, awake_hv, sc(16));
            let awake_ink = mix(pal().dim, on_accent(), awake_lit);
            SelectObject(dc, f_glyph);
            text(dc, "\u{EA80}", r(w - 188, h - 46, w - 164, h - 10), awake_ink, DT_CENTER);
            SelectObject(dc, if awake_on { f_semi } else { f_txt });
            text(
                dc,
                crate::awake::short(),
                r(w - 162, h - 46, w - 64, h - 10),
                mix(pal().text, on_accent(), awake_lit),
                DT_LEFT | DT_END_ELLIPSIS,
            );
            let gear = r(w - 50, h - 46, w - 14, h - 10);
            g(Act::Settings("ms-settings:"), gear, pal().bg, pal().hover, sc(16));
            SelectObject(dc, f_glyph);
            text(dc, "\u{E713}", gear, pal().text, DT_CENTER);
        }
        Kind::Cal => {
            let (y, m) = CAL.get();
            let bg = pal().bg;
            // another month comes from where the wheel went: 12 px, and the numbers light up on the way
            let (t0, way) = CAL_T.get();
            let e = if t0 == 0 { 1.0 } else { motion::enter(motion::progress(t0, 0.0, motion::MEDIUM)) };
            if e < 1.0 {
                BUSY.set(true);
            }
            let dy = ((1.0 - e) * sc(12) as f32) as i32 * way;
            SelectObject(dc, fnt(20, 600, false));
            text(dc, &month_title(y, m), r(20, 20, w - 108, 54), pal().text, DT_LEFT);
            for (a, glyph, x) in [(Act::CalPrev, "\u{E70E}", w - 104), (Act::CalNext, "\u{E70D}", w - 60)] {
                let b = r(x, 22, x + 36, 54);
                g(a, b, bg, pal().hover, sc(16));
                SelectObject(dc, fnt(12, 400, true));
                text(dc, glyph, b, pal().text, DT_CENTER);
            }
            let n = crate::rem::now();
            SelectObject(dc, f_txt);
            if (n.0, n.1) == (y, m) {
                text(dc, &today_line(), r(20, 56, w - 20, 82), pal().dim, DT_LEFT);
            } else {
                let l = motion::hover(714_000, over == Some(Act::CalToday));
                text(
                    dc,
                    t!("Вернуться к сегодня", "Back to today", pt: "Voltar para hoje", es: "Volver a hoy", de: "Zurück zu heute", fr: "Revenir à aujourd’hui"),
                    r(20, 56, w - 20, 82),
                    mix(pal().accent, pal().text, l * 0.4),
                    DT_LEFT,
                );
            }
            for (i, d) in weekday_initials().iter().enumerate() {
                let c = day_box(w, i as i32);
                text(
                    dc,
                    d,
                    RECT { top: sc(86), bottom: sc(112), left: c.left - sc(4), right: c.right + sc(4) },
                    pal().dim,
                    DT_CENTER,
                );
            }
            let (first, dim) = cal_grid(y, m);
            let before = cal_grid(if m == 1 { y - 1 } else { y }, if m == 1 { 12 } else { m - 1 }).1;
            let picked = pick_day();
            for i in 0..42 {
                let d = i - first + 1;
                let b = day_box(w, i);
                let cell = RECT { top: b.top + dy, bottom: b.bottom + dy, ..b };
                if d < 1 || d > dim {
                    // the neighbours' days, so every month has the same six rows
                    SelectObject(dc, fnt(15, 400, false));
                    text(
                        dc,
                        &if d < 1 { before + d } else { d - dim }.to_string(),
                        cell,
                        mix(bg, pal().dim, 0.75 * e),
                        DT_CENTER,
                    );
                    continue;
                }
                let today = (n.0, n.1, n.2) == (y, m, d);
                let (here, full) = (picked == (y, m, d), mix(bg, pal().accent, e));
                if here {
                    // a ring around the day the reminders below are for
                    fill(dc, cell, if today { full } else { mix(bg, pal().dim, e) }, sc(14));
                    fill(dc, inset(cell, sc(2)), bg, sc(11));
                } else if !today {
                    g(Act::CalDay(d), b, bg, pal().hover, sc(14));
                }
                if today {
                    fill(dc, inset(cell, sc(4)), full, sc(8));
                }
                let ink = if today { on_accent() } else { pal().text };
                SelectObject(dc, fnt(15, if today { 600 } else { 400 }, false));
                text(dc, &d.to_string(), cell, mix(if today { full } else { bg }, ink, e), DT_CENTER);
                if !crate::rem::on_day((y, m, d)).is_empty() {
                    // a dash: something is set for this day
                    let (cx, by) = ((cell.left + cell.right) / 2, cell.bottom - sc(8));
                    fill(
                        dc,
                        RECT { left: cx - sc(3), top: by, right: cx + sc(3), bottom: by + sc(3) },
                        if today { on_accent() } else { tok().badge },
                        sc(3),
                    );
                }
            }
            // reminders for the picked day
            fill(dc, r(20, CAL_H, w - 20, CAL_H + 1), pal().line, 0);
            SelectObject(dc, fnt(15, 600, false));
            let rems = crate::rem::on_day(picked);
            let title = if (n.0, n.1, n.2) == picked {
                t!("Напоминания на сегодня", "Today's reminders", pt: "Lembretes de hoje", es: "Recordatorios de hoy", de: "Erinnerungen heute", fr: "Rappels du jour", ja: "今日のリマインダー", zh: "今天的提醒").to_string()
            } else {
                let (d, mo) = (picked.2, picked.1);
                tf!("Напоминания на {d:02}.{mo:02}", "Reminders for {mo}/{d}", pt: "Lembretes de {d:02}/{mo:02}", es: "Recordatorios del {d:02}/{mo:02}", de: "Erinnerungen am {d:02}.{mo:02}.", fr: "Rappels du {d:02}/{mo:02}")
            };
            text(dc, &title, r(20, CAL_H + 12, w - 60, CAL_H + 38), pal().text, DT_LEFT);
            if rems.len() > REM_ROWS {
                SelectObject(dc, f_txt);
                text(
                    dc,
                    &format!("+{}", rems.len() - REM_ROWS),
                    r(w - 80, CAL_H + 12, w - 24, CAL_H + 38),
                    pal().dim,
                    DT_RIGHT,
                );
            }
            for (i, rm) in rems.iter().take(REM_ROWS).enumerate() {
                let top = CAL_H + 40 + 30 * i as i32;
                SelectObject(dc, f_txt);
                text(dc, &format!("{:02}:{:02}", rm.at.3, rm.at.4), r(22, top, 70, top + 28), pal().dim, DT_LEFT);
                SelectObject(dc, fnt(15, 400, false));
                text(dc, &rm.text, r(74, top, w - 56, top + 28), pal().text, DT_LEFT);
                let x = rem_del(w, i as i32);
                g(Act::RemDel(i), x, bg, pal().hover, sc(12));
                SelectObject(dc, f_gs);
                text(dc, "\u{E711}", x, pal().text, DT_CENTER);
            }
            if rems.is_empty() {
                SelectObject(dc, f_txt);
                text(
                    dc,
                    t!("Ничего не запланировано", "Nothing set for this day", pt: "Nada marcado para este dia", es: "Nada para este día", de: "Nichts für diesen Tag", fr: "Rien ce jour-là"),
                    r(20, CAL_H + 40, w - 20, CAL_H + 68),
                    pal().dim,
                    DT_LEFT,
                );
            }
            let inp = rem_input(w);
            fill(dc, inp, card, sc(16));
            SelectObject(dc, fnt(12, 400, true));
            text(dc, "\u{E710}", RECT { right: inp.left + sc(44), ..inp }, pal().dim, DT_CENTER);
            SelectObject(dc, fnt(15, 400, false));
            let typed = REM_TEXT.with_borrow(|t| t.clone());
            let inner = RECT { left: inp.left + sc(42), right: inp.right - sc(44), ..inp };
            if REM_PAST.get() {
                text(
                    dc,
                    t!("Это время уже прошло", "That time has already passed", ja: "その時刻は過ぎています", pt: "Esse horário já passou", zh: "该时间已过", es: "Esa hora ya pasó", de: "Diese Zeit ist schon vorbei", fr: "Cette heure est déjà passée"),
                    inner,
                    bad(),
                    DT_LEFT,
                );
            } else if typed.is_empty() {
                text(
                    dc,
                    t!("15:30 позвонить маме", "15:30 call mum", ja: "15:30 電話する", pt: "15:30 ligar para a oficina", zh: "15:30 打电话", es: "15:30 llamar al taller", de: "15:30 anrufen", fr: "15:30 appeler"),
                    inner,
                    pal().dim,
                    DT_LEFT,
                );
            } else {
                text(dc, &format!("{typed}|"), inner, pal().text, DT_LEFT);
                let add = inset(rem_add(w), sc(5));
                g(Act::RemAdd, add, card, pal().active, sc(12));
                SelectObject(dc, f_glyph);
                text(dc, "\u{E73E}", add, pal().accent, DT_CENTER); // Enter does the same
            }
            // notifications
            fill(dc, r(20, NOTE_Y, w - 20, NOTE_Y + 1), pal().line, 0);
            SelectObject(dc, fnt(15, 600, false));
            let all = t!("Уведомления", "Notifications", ja: "通知", pt: "Notificações", zh: "通知", es: "Notificaciones", de: "Benachrichtigungen", tr: "Bildirimler", tw: "通知", ko: "알림");
            let l = motion::hover(714_001, over == Some(Act::NoteAll));
            let end = 20 + text_w(all, 15, 600) * 100 / sc(100).max(1);
            text(dc, all, r(20, NOTE_Y + 14, w - 124, NOTE_Y + 44), pal().text, DT_LEFT);
            SelectObject(dc, fnt(10, 400, true));
            text(
                dc,
                "\u{E76C}",
                r(end + 8, NOTE_Y + 15, end + 24, NOTE_Y + 45),
                mix(pal().dim, pal().text, l),
                DT_LEFT,
            );
            let list = crate::notif::LIST.lock().unwrap().clone();
            match list.as_deref() {
                Some([_, ..]) => {
                    let clear = r(w - 120, NOTE_Y + 14, w - 16, NOTE_Y + 44);
                    g(Act::NoteClear, clear, bg, pal().hover, sc(12));
                    SelectObject(dc, f_txt);
                    text(
                        dc,
                        t!("Очистить", "Clear all", ja: "すべて消去", pt: "Limpar tudo", zh: "全部清除", es: "Borrar todo", de: "Alle löschen", fr: "Tout effacer", tr: "Hepsini temizle", tw: "全部清除"),
                        clear,
                        pal().text,
                        DT_CENTER,
                    );
                    for (i, n) in list.iter().flatten().take(crate::notif::ROWS).enumerate() {
                        let top = NOTE_Y + 46 + 52 * i as i32;
                        g(Act::NoteOpen(n.id), r(12, top, w - 12, top + 50), bg, mix(bg, pal().hover, 0.7), sc(12));
                        SelectObject(dc, f_glyph);
                        text(dc, "\u{E8BD}", r(18, top, 46, top + 50), pal().text, DT_CENTER);
                        SelectObject(dc, f_semi);
                        text(dc, &n.app, r(56, top + 5, w - 58, top + 25), pal().text, DT_LEFT);
                        SelectObject(dc, f_txt);
                        text(dc, &n.text, r(56, top + 25, w - 58, top + 45), pal().dim, DT_LEFT);
                        let x = note_x(w, i as i32);
                        g(Act::Note(n.id), x, bg, pal().hover, sc(12));
                        SelectObject(dc, f_gs);
                        text(dc, "\u{E711}", x, pal().text, DT_CENTER);
                    }
                }
                other => {
                    SelectObject(dc, f_txt);
                    let msg = if other.is_some() {
                        t!("Новых уведомлений нет", "No new notifications", ja: "新しい通知はありません", pt: "Nenhuma notificação nova", zh: "没有新通知", es: "No hay notificaciones nuevas", de: "Keine neuen Benachrichtigungen", fr: "Aucune nouvelle notification", tr: "Yeni bildirim yok", tw: "沒有新通知")
                    } else {
                        t!("Windows пока не показал уведомления", "Windows has not shared them yet", pt: "O Windows ainda não liberou as notificações", es: "Windows aún no las comparte", de: "Windows gibt sie noch nicht frei", fr: "Windows ne les partage pas encore")
                    };
                    text(dc, msg, r(20, NOTE_Y + 46, w - 20, NOTE_Y + 74), pal().dim, DT_LEFT);
                }
            }
        }
        Kind::Ntf => crate::notes::paint(
            dc,
            match over {
                Some(Act::Ntf(h)) => Some(h),
                _ => None,
            },
        ),
        Kind::Use => crate::usage::paint(
            dc,
            match over {
                Some(Act::Use(h)) => Some(h),
                _ => None,
            },
        ),
        Kind::Wifi => {
            let on = NETS.with_borrow(|n| !n.is_empty()) || WIFI.get() >= 0;
            let state = net();
            // header: the title, and a status line only when it says something the list does not
            let note = NOTE.with_borrow(|n| n.clone());
            let sub = if !note.is_empty() {
                Some((note, pal().dim))
            } else if !NET_READY.get() {
                None
            } else if NO_ACCESS.get() {
                Some((t!("Список сетей: включите геолокацию в Windows", "Turn on Windows location to see networks", ja: "一覧には Windows の位置情報が必要です", pt: "Ative a localização para ver as redes", zh: "请开启 Windows 定位以查看网络", es: "Activa la ubicación de Windows para ver las redes", de: "Standort in Windows aktivieren, um Netzwerke zu sehen", fr: "Activez la localisation Windows pour voir les réseaux", tr: "Ağları görmek için Windows konum hizmetini aç", tw: "請開啟 Windows 定位以檢視網路").into(), pal().dim))
            } else {
                match state {
                    Link::Wifi(_) => None,
                    Link::NoInternet(_) => Some((t!("Подключено, но интернета нет", "Connected, no internet", ja: "接続済み、インターネットなし", pt: "Conectado, sem internet", zh: "已连接，无 Internet", es: "Conectado, sin internet", de: "Verbunden, kein Internet", fr: "Connecté, sans accès à Internet", tr: "Bağlı, internet yok", tw: "已連線，沒有網際網路").to_string(), warn())),
                    Link::Cable => Some((t!("Интернет по кабелю", "Online over a cable", ja: "有線でオンライン", pt: "Online por cabo", zh: "有线联网", es: "En línea por cable", de: "Online über Kabel", fr: "Connecté par câble", tr: "Kablolu bağlantı çevrimiçi", tw: "有線網路連線").into(), pal().dim)),
                    Link::Offline if on => Some((t!("Не подключено", "Not connected", ja: "未接続", pt: "Não conectado", zh: "未连接", es: "No conectado", de: "Nicht verbunden", fr: "Non connecté", tr: "Bağlı değil", tw: "未連線").into(), pal().dim)),
                    Link::Offline => Some((t!("Выключен", "Turned off", ja: "オフ", pt: "Desligado", zh: "已关闭", es: "Apagado", de: "Ausgeschaltet", fr: "Désactivé", tr: "Kapatıldı", tw: "已關閉").into(), pal().dim)),
                }
            };
            SelectObject(dc, f_title);
            match &sub {
                Some((s, c)) => {
                    text(dc, "Wi‑Fi", r(18, 13, w - 100, 33), pal().text, DT_LEFT);
                    SelectObject(dc, f_small);
                    text(dc, s, r(18, 33, w - 100, 51), *c, DT_LEFT);
                }
                None => text(dc, "Wi‑Fi", r(18, 18, w - 100, 42), pal().text, DT_LEFT),
            }
            // refresh: the arrow turns while Windows looks for networks
            if on {
                let b = r(w - 96, 14, w - 64, 46);
                g(Act::WifiScan, b, card, mix(card, pal().text, 0.1), sc(32));
                let since = now_ms().saturating_sub(SCAN_SPIN.get());
                if since < SCAN_MS {
                    spinner(dc, b, pal().accent, (since % 900) as f32 * 0.4);
                    BUSY.set(true);
                } else {
                    SelectObject(dc, f_glyph);
                    text(dc, "\u{E72C}", b, pal().text, DT_CENTER);
                }
            }
            // switch: the track fades to the accent, a white knob glides across
            let sw = r(w - 58, 18, w - 16, 42);
            let ts = ease(hv(1_500_000, on));
            let swh = sw.bottom - sw.top;
            fill(dc, sw, mix(mix(card, pal().text, 0.18), pal().accent, ts), swh);
            let kr = swh / 2 - sc(2);
            let kx = sw.left + swh / 2 + ((sw.right - sw.left - swh) as f32 * ts) as i32;
            let ky = (sw.top + sw.bottom) / 2;
            fill(dc, RECT { left: kx - kr, top: ky - kr, right: kx + kr, bottom: ky + kr }, rgb(255, 255, 255), 2 * kr);
            let rs = rects(k);
            let pass = PASS.with_borrow(|p| p.clone());
            if let Some((i, p)) = pass {
                let name = NETS.with_borrow(|n| n.get(i).map(|n| n.ssid.clone()).unwrap_or_default());
                SelectObject(dc, f_txt);
                text(
                    dc,
                    &tf!("Пароль для «{name}»", "Password for “{name}”", ja: "「{name}」のパスワード", pt: "Senha de “{name}”", zh: "“{name}”的密码", es: "Contraseña para «{name}»", de: "Kennwort für „{name}“", fr: "Mot de passe de « {name} »", tr: "\"{name}\" parolası", tw: "「{name}」的密碼"),
                    r(18, 62, w - 18, 84),
                    pal().text,
                    DT_LEFT,
                );
                fill(dc, r(16, 90, w - 16, 128), pal().accent, sc(10));
                fill(dc, r(18, 92, w - 18, 126), card, sc(8));
                let dots = "•".repeat(p.chars().count());
                text(dc, &dots, r(30, 90, w - 30, 128), pal().text, DT_LEFT);
                // a blinking caret after the dots
                if (now_ms() / 530).is_multiple_of(2) {
                    let mut tr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                    let wd = wide(&dots);
                    winrust_common::text::draw_text(
                        dc,
                        wd.as_ptr(),
                        -1,
                        &mut tr,
                        DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    let cx = sc(30) + tr.right - tr.left + sc(2);
                    fill(dc, RECT { left: cx, top: sc(100), right: cx + sc(2), bottom: sc(118) }, pal().accent, 0);
                }
                BUSY.set(true);
                SelectObject(dc, f_small);
                text(
                    dc,
                    t!("Enter — подключиться · Esc — отмена", "Enter — connect · Esc — cancel", ja: "Enter — 接続 · Esc — キャンセル", pt: "Enter — conectar · Esc — cancelar", zh: "Enter — 连接 · Esc — 取消", es: "Enter — conectar · Esc — cancelar", de: "Enter — verbinden · Esc — abbrechen", fr: "Entrée — connecter · Échap — annuler", tr: "Enter - bağlan · Esc - iptal", tw: "Enter — 連線 · Esc — 取消"),
                    r(18, 136, w - 18, 156),
                    pal().dim,
                    DT_LEFT,
                );
            } else {
                let (rows, label, _) = wifi_rows();
                let conn = CONN.with_borrow(|c| c.as_ref().map(|c| (c.q, c.phy, c.rx, c.tx)));
                let joining = CONNECTING.with_borrow(|c| c.as_ref().map(|c| c.0.clone()));
                let age = now_ms().saturating_sub(T0.get()) as f32;
                let now = now_ms();
                NETS.with_borrow(|nets| {
                    if nets.is_empty() {
                        SelectObject(dc, f_txt);
                        let label = if !NET_READY.get() {
                            t!("Поиск сетей…", "Looking for networks…", ja: "ネットワークを検索中…", pt: "Procurando redes…", zh: "正在查找网络…")
                        } else if on {
                            t!("Рядом нет сетей", "No networks nearby", ja: "近くにネットワークがありません", pt: "Nenhuma rede por perto", zh: "附近没有网络", es: "No hay redes cerca", de: "Keine Netzwerke in der Nähe", fr: "Aucun réseau à proximité", tr: "Yakında ağ yok", tw: "附近沒有網路")
                        } else {
                            t!("Включите Wi‑Fi, чтобы увидеть сети", "Turn Wi‑Fi on to see networks", ja: "ネットワークを表示するには Wi‑Fi をオンにしてください", pt: "Ative o Wi‑Fi para ver as redes", zh: "开启 Wi‑Fi 以查看网络", es: "Activa el Wi‑Fi para ver las redes", de: "Wi‑Fi einschalten, um Netzwerke zu sehen", fr: "Activez le Wi‑Fi pour voir les réseaux", tr: "Ağları görmek için Wi-Fi'yi aç", tw: "開啟 Wi‑Fi 以檢視網路")
                        };
                        text(dc, label, r(18, 70, w - 18, 110), pal().dim, DT_LEFT);
                    }
                    if let Some(ly) = label {
                        SelectObject(dc, f_small);
                        text(dc, t!("Другие сети", "Other networks", ja: "その他のネットワーク", pt: "Outras redes", zh: "其他网络", es: "Otras redes", de: "Weitere Netzwerke", fr: "Autres réseaux", tr: "Diğer ağlar", tw: "其他網路"), r(20, ly + 2, w - 16, ly + 22), pal().dim, DT_LEFT);
                    }
                    // the connected network on its own card, the others together on one, split by hairlines
                    let others: Vec<usize> = (0..nets.len()).filter(|&i| !nets[i].connected).collect();
                    if let (Some(&a), Some(&b)) = (others.first(), others.last()) {
                        surface(dc, r(12, rows[a].0, w - 12, rows[b].1), card, sc(14));
                    }
                    for (i, n) in nets.iter().enumerate() {
                        let rc = rs[i].0;
                        // rows fade in together when the panel opens
                        let t = ease((age / motion::MEDIUM).clamp(0.0, 1.0));
                        if t < 1.0 {
                            BUSY.set(true);
                        }
                        let ink = |c: u32| mix(card, c, t);
                        let busy = joining.as_deref() == Some(n.ssid.as_str());
                        if n.connected {
                            surface(dc, rc, card, sc(14));
                        } else if others.last() != Some(&i) {
                            fill(dc, RECT { left: rc.left + sc(48), top: rc.bottom - 1, right: rc.right - sc(14), bottom: rc.bottom }, mix(card, pal().text, 0.08), 0);
                        }
                        let open = hot(Act::Net(i)) || (n.connected && hot(Act::NetOff));
                        g(Act::Net(i), RECT { left: rc.left + sc(4), top: rc.top + sc(4), right: rc.right - sc(4), bottom: rc.bottom - sc(4) }, card, mix(card, pal().text, 0.045), sc(10));
                        // signal arcs; while joining they sweep up one after another
                        let lit = if busy { BUSY.set(true); (now / 230 % 4) as i32 } else { arcs_lit(n.q) };
                        let online = !matches!(state, Link::NoInternet(_));
                        let cy = (rc.top + rc.bottom) / 2;
                        let arc = if n.connected || busy { pal().accent } else { pal().text };
                        wifi_glyph(dc, rc.left + sc(26), cy - sc(1), sc(16), lit, ink(arc), ink(mix(pal().dim, card, 0.55)), if n.connected && !online { 2 } else { 0 });
                        let saved = n.profile.is_some();
                        let (sub, sub_c) = if busy {
                            (format!("{}{}", t!("Подключение", "Connecting", ja: "接続中", pt: "Conectando", zh: "正在连接", es: "Conectando", de: "Verbindung wird hergestellt", fr: "Connexion en cours", tr: "Bağlanıyor", tw: "正在連線"), &"...."[..(now / 400 % 4) as usize]), pal().accent)
                        } else if n.connected {
                            let q = conn.map(|c| c.0).unwrap_or(n.q);
                            match conn {
                                _ if !online => (t!("Подключено, без интернета", "Connected, no internet", ja: "接続済み、インターネットなし", pt: "Conectado, sem internet", zh: "已连接，无 Internet", es: "Conectado, sin internet", de: "Verbunden, kein Internet", fr: "Connecté, sans accès à Internet", tr: "Bağlı, internet yok", tw: "已連線，沒有網際網路").into(), warn()),
                                // under the pointer the line shows the link details instead
                                Some((_, _, rx, tx)) if open => (format!("↓{rx} ↑{tx} {} · {}", t!("Мбит/с", "Mbps", ja: "Mbps", pt: "Mbps", zh: "Mbps", de: "Mbit/s", fr: "Mbit/s"), auth_name(n.auth)), pal().dim),
                                Some((_, phy, ..)) => (format!("{} · {phy} · {q}%", t!("Подключено", "Connected", ja: "接続済み", pt: "Conectado", zh: "已连接", es: "Conectado", de: "Verbunden", fr: "Connecté", tr: "Bağlı", tw: "已連線")), pal().dim),
                                None => (format!("{} · {q}%", t!("Подключено", "Connected", ja: "接続済み", pt: "Conectado", zh: "已连接", es: "Conectado", de: "Verbunden", fr: "Connecté", tr: "Bağlı", tw: "已連線")), pal().dim),
                            }
                        } else if !n.secure {
                            (t!("Открытая сеть", "Open network", ja: "オープン ネットワーク", pt: "Rede aberta", zh: "开放网络", es: "Red abierta", de: "Offenes Netzwerk", fr: "Réseau ouvert", tr: "Açık ağ", tw: "開放式網路").into(), warn())
                        } else if saved {
                            (t!("Сохранена", "Saved", ja: "保存済み", pt: "Salva", zh: "已保存", es: "Guardada", de: "Gespeichert", fr: "Enregistré", tr: "Kaydedildi", tw: "已儲存").into(), pal().dim)
                        } else {
                            (String::new(), pal().dim)
                        };
                        let right = rc.right - sc(118);
                        SelectObject(dc, if n.connected { f_semi } else { f_txt });
                        if sub.is_empty() {
                            text(dc, &n.ssid, RECT { left: rc.left + sc(48), right, ..rc }, ink(pal().text), DT_LEFT);
                        } else {
                            text(dc, &n.ssid, RECT { left: rc.left + sc(48), top: cy - sc(19), right, bottom: cy + sc(1) }, ink(pal().text), DT_LEFT);
                            SelectObject(dc, f_small);
                            text(dc, &sub, RECT { left: rc.left + sc(48), top: cy, right, bottom: cy + sc(18) }, ink(sub_c), DT_LEFT);
                        }
                        if busy {
                            // an indeterminate bar sliding along the row's bottom edge
                            let (l, rr) = (rc.left + sc(48), rc.right - sc(16));
                            let span = rr - l;
                            let p = (now % 1300) as f32 / 1300.0;
                            let a = l + ((span as f32) * (ease(p) * 1.3 - 0.3)) as i32;
                            let b = a + span * 3 / 10;
                            fill(dc, RECT { left: l, top: rc.bottom - sc(5), right: rr, bottom: rc.bottom - sc(3) }, mix(card, pal().accent, 0.18), sc(2));
                            fill(dc, RECT { left: a.max(l), top: rc.bottom - sc(5), right: b.min(rr), bottom: rc.bottom - sc(3) }, pal().accent, sc(2));
                        }
                        if n.connected {
                            if open {
                                if let Some(&(ob, _)) = rs.iter().find(|(_, a)| *a == Act::NetOff) {
                                    g(Act::NetOff, ob, card, mix(card, bad(), 0.14), ob.bottom - ob.top);
                                    SelectObject(dc, f_semi);
                                    text(dc, t!("Отключиться", "Disconnect", ja: "切断", pt: "Desconectar", zh: "断开连接", es: "Desconectar", de: "Trennen", fr: "Déconnecter", tr: "Bağlantıyı kes", tw: "中斷連線"), ob, if hot(Act::NetOff) { bad() } else { pal().dim }, DT_CENTER);
                                }
                            } else {
                                SelectObject(dc, f_glyph);
                                text(dc, "\u{E73E}", RECT { left: rc.right - sc(44), right: rc.right - sc(14), ..rc }, ink(pal().accent), DT_CENTER); // check mark
                            }
                        } else if open && !busy {
                            SelectObject(dc, f_semi);
                            let action = if saved || !n.secure { t!("Подключить", "Connect", ja: "接続", pt: "Conectar", zh: "连接", es: "Conectar", de: "Verbinden", fr: "Connecter", tr: "Bağlan", tw: "連線") } else { t!("Ввести пароль", "Enter password", ja: "パスワードを入力", pt: "Digite a senha", zh: "输入密码", es: "Escribe la contraseña", de: "Kennwort eingeben", fr: "Saisissez le mot de passe", tr: "Parolayı gir", tw: "輸入密碼") };
                            text(dc, action, RECT { left: rc.right - sc(130), right: rc.right - sc(16), ..rc }, pal().accent, DT_RIGHT);
                        } else if n.secure && !busy {
                            SelectObject(dc, f_gs);
                            text(dc, "\u{E72E}", RECT { left: rc.right - sc(42), right: rc.right - sc(14), ..rc }, ink(mix(pal().dim, card, 0.35)), DT_CENTER); // lock
                        }
                    }
                });
            }
            if let Some(&(lr, la)) = rs.iter().find(|(_, a)| matches!(a, Act::Settings(_))) {
                g(la, lr, pal().bg, mix(pal().bg, pal().text, 0.05), sc(10));
                SelectObject(dc, f_txt);
                text(
                    dc,
                    t!("Параметры сети", "Network settings", ja: "ネットワーク設定", pt: "Configurações de rede", zh: "网络设置", es: "Configuración de red", de: "Netzwerkeinstellungen", fr: "Paramètres réseau", tr: "Ağ ayarları", tw: "網路設定"),
                    RECT { left: lr.left + sc(8), ..lr },
                    pal().accent,
                    DT_LEFT,
                );
                SelectObject(dc, f_gs);
                text(dc, "\u{E76C}", RECT { left: lr.right - sc(34), ..lr }, pal().dim, DT_CENTER); // chevron right
            }
            if let Some(&(vr, va)) = rs.iter().find(|(_, a)| matches!(a, Act::Settings("ms-settings:network-vpn"))) {
                g(va, vr, pal().bg, mix(pal().bg, pal().text, 0.05), sc(10));
                SelectObject(dc, f_txt);
                text(dc, "VPN", vr, pal().accent, DT_CENTER);
            }
            // the right-click menu unfolds downward from where it was opened
            if let Some((ssid, mx, my, t0)) = CTX.with_borrow(|c| c.clone()) {
                let items = ctx_items(&ssid);
                let t = motion::enter(motion::progress(t0, 0.0, motion::MEDIUM));
                if t < 1.0 {
                    BUSY.set(true);
                }
                let full = sc(12 + CTX_ROW * items.len() as i32);
                let mr = RECT {
                    left: mx,
                    top: my,
                    right: mx + sc(CTX_W),
                    bottom: my + (full as f32 * (0.4 + 0.6 * t)) as i32,
                };
                fill(
                    dc,
                    RECT { left: mr.left - 1, top: mr.top + sc(2), right: mr.right + 1, bottom: mr.bottom + sc(4) },
                    mix(pal().bg, 0, if style().light() { 0.12 } else { 0.5 }),
                    sc(14),
                );
                surface(dc, mr, card, sc(12));
                for ((ir, a), (label, what)) in ctx_rects().iter().zip(&items) {
                    if ir.bottom > mr.bottom - sc(4) {
                        break; // still unfolding
                    }
                    g(
                        *a,
                        *ir,
                        card,
                        if *what == 2 { mix(card, bad(), 0.12) } else { mix(card, pal().text, 0.06) },
                        sc(8),
                    );
                    SelectObject(dc, f_txt);
                    text(
                        dc,
                        label,
                        RECT { left: ir.left + sc(12), ..*ir },
                        if *what == 2 { bad() } else { pal().text },
                        DT_LEFT,
                    );
                }
            }
        }
        Kind::Menu => {
            // header: the app's icon on an accent-tinted tile, its name, and what is open
            MHEAD.with_borrow(|hd| {
                if let Some((ic, glyph, title, sub)) = hd {
                    let tile = r(14, 12, 48, 46);
                    fill(dc, tile, mix(pal().bg, pal().accent, 0.16), sc(10));
                    if !ic.is_null() {
                        draw_icon(dc, tile.left + sc(5), tile.top + sc(5), *ic, sc(24), sc(24));
                    } else {
                        SelectObject(dc, f_glyph); // no app icon (Style, Language): the menu's own symbol
                        text(dc, glyph, tile, pal().accent, DT_CENTER);
                    }
                    SelectObject(dc, f_title);
                    text(dc, title, r(60, 10, w - 14, 32), pal().text, DT_LEFT);
                    SelectObject(dc, f_small);
                    text(dc, sub, r(60, 30, w - 14, 48), pal().dim, DT_LEFT);
                    fill(dc, r(12, MHEAD_H + 4, w - 12, MHEAD_H + 5), pal().line, 0);
                }
            });
            let rs = rects(k);
            MITEMS.with_borrow(|items| {
                for (rc, a) in rs.iter() {
                    let Act::Menu(i) = *a else { continue };
                    let it = &items[i as usize];
                    if it.sep {
                        fill(
                            dc,
                            RECT {
                                left: rc.left + sc(6),
                                top: rc.top - sc(5),
                                right: rc.right - sc(6),
                                bottom: rc.top - sc(5) + 1,
                            },
                            pal().line,
                            0,
                        );
                    }
                    let col = if it.danger { bad() } else { pal().text };
                    // the row stays lit while the pointer is on its ×
                    let lit = hot(*a) || hot(Act::MenuClose(i));
                    glow(
                        dc,
                        rc.top * 4096 + rc.left + 1_000_000,
                        lit,
                        *rc,
                        pal().bg,
                        if it.danger { mix(pal().bg, bad(), 0.22) } else { pal().hover },
                        sc(8),
                    );
                    // plain text rows: a window's own icon is the only picture; the current choice gets an accent dot
                    let mut lx = rc.left + sc(14);
                    if !it.icon.is_null() {
                        draw_icon(dc, lx, (rc.top + rc.bottom) / 2 - sc(8), it.icon, sc(16), sc(16));
                        lx += sc(26);
                    }
                    let mut rx = rc.right - sc(14);
                    if let Some(&(xr, xa)) = rs.iter().find(|(_, b)| *b == Act::MenuClose(i)) {
                        if lit {
                            g(xa, xr, pal().hover, mix(pal().hover, bad(), 0.3), sc(6));
                            SelectObject(dc, f_gs);
                            text(dc, "\u{E711}", xr, if hot(xa) { bad() } else { pal().dim }, DT_CENTER);
                        }
                        rx = xr.left - sc(6);
                    }
                    if it.on {
                        let (cy, d) = ((rc.top + rc.bottom) / 2, sc(4));
                        fill(
                            dc,
                            RECT { left: rx - 2 * d, top: cy - d, right: rx, bottom: cy + d },
                            pal().accent,
                            2 * d,
                        );
                        rx -= sc(18);
                    }
                    SelectObject(dc, f_small);
                    if !it.hint.is_empty() {
                        text(
                            dc,
                            &it.hint,
                            RECT { left: lx, right: rx, ..*rc },
                            mix(pal().dim, pal().bg, 0.25),
                            DT_RIGHT,
                        );
                    }
                    SelectObject(dc, f_txt);
                    text(
                        dc,
                        &it.label,
                        RECT { left: lx, right: rx - sc(hint_room(&it.hint)), ..*rc },
                        if it.on { pal().accent } else { col },
                        DT_LEFT,
                    );
                }
            });
        }
        Kind::Start => {
            fill(dc, r(SIDE, 24, w - SIDE, 74), pal().hover, sc(16));
            SelectObject(dc, f_glyph);
            text(dc, "\u{E721}", r(SIDE + 10, 24, SIDE + 42, 74), pal().dim, DT_CENTER);
            SelectObject(dc, fnt(15, 400, false));
            let q = QUERY.with_borrow(|q| q.clone());
            let mut tr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            if !q.is_empty() {
                winrust_common::text::draw_text(
                    dc,
                    wide(&q).as_ptr(),
                    -1,
                    &mut tr,
                    DT_SINGLELINE | DT_NOPREFIX | DT_CALCRECT,
                );
            }
            if q.is_empty() {
                text(
                    dc,
                    t!("Поиск приложений, файлов и параметров", "Search apps, files and settings", ja: "アプリ、ファイル、設定を検索", pt: "Buscar apps, arquivos e ajustes", zh: "搜索应用、文件和设置", es: "Buscar aplicaciones, archivos y ajustes", de: "Apps, Dateien und Einstellungen suchen", fr: "Rechercher applications, fichiers et réglages", tr: "Uygulama, dosya ve ayar ara", tw: "搜尋應用程式、檔案和設定"),
                    r(SIDE + 48, 24, w - 74, 74),
                    pal().dim,
                    DT_LEFT,
                );
            } else {
                if SELALL.get() {
                    let sr = RECT {
                        left: sc(SIDE + 46),
                        top: sc(36),
                        right: (sc(SIDE + 50) + tr.right).min(sc(w - 72)),
                        bottom: sc(62),
                    };
                    fill(dc, sr, pal().accent, sc(4));
                }
                text(
                    dc,
                    &q,
                    r(SIDE + 48, 24, w - 74, 74),
                    if SELALL.get() { tok().on_accent } else { pal().text },
                    DT_LEFT,
                );
            }
            SelectObject(dc, f_txt);
            if caret_on() {
                let cx = (sc(SIDE + 48) + tr.right).min(sc(w - 74));
                fill(dc, RECT { left: cx, top: sc(39), right: cx + sc(1).max(1), bottom: sc(59) }, pal().accent, 0);
            }
            if let Some((kr, ka)) = rects(k).into_iter().find(|(_, a)| *a == Act::Keyboard) {
                g(ka, kr, pal().hover, pal().active, sc(12));
                SelectObject(dc, f_glyph);
                text(dc, "\u{E765}", kr, if hot(ka) { pal().text } else { pal().dim }, DT_CENTER); // keyboard
                SelectObject(dc, f_txt);
            }
            if let Some((sr, sa)) = rects(k).into_iter().find(|(_, a)| *a == Act::Store) {
                let tint = mix(card, pal().accent, 0.16);
                g(sa, sr, tint, mix(tint, pal().accent, 0.12), sc(12));
                fill(
                    dc,
                    RECT { left: sr.left, top: sr.top + sc(12), right: sr.left + sc(3), bottom: sr.bottom - sc(12) },
                    pal().accent,
                    sc(3),
                );
                SelectObject(dc, f_glyph);
                text(
                    dc,
                    "\u{E719}",
                    RECT { left: sr.left + sc(14), right: sr.left + sc(46), ..sr },
                    pal().accent,
                    DT_CENTER,
                ); // shopping bag
                SelectObject(dc, f_txt);
                text(
                    dc,
                    t!("Магазин модов", "Mod store", ja: "MOD ストア", pt: "Loja de mods", zh: "模组商店", es: "Tienda de mods", de: "Mod-Store", fr: "Boutique de mods", tr: "Mod mağazası", tw: "模組商店"),
                    RECT {
                        left: sr.left + sc(56),
                        top: sr.top + sc(6),
                        right: sr.right - sc(40),
                        bottom: sr.top + sc(28),
                    },
                    pal().text,
                    DT_LEFT,
                );
                SelectObject(dc, f_small);
                text(
                    dc,
                    t!("Фишки от сообщества, проверенные модератором", "Features from the community, checked by a moderator", ja: "コミュニティ製の機能、モデレーター確認済み", pt: "Recursos da comunidade, verificados por um moderador", zh: "社区制作的功能，经审核员审核", es: "Funciones de la comunidad, revisadas por un moderador", de: "Funktionen aus der Community, von einem Moderator geprüft", fr: "Fonctionnalités proposées par la communauté et vérifiées par un modérateur", tr: "Topluluk özellikleri, moderatör kontrolünden geçmiş", tw: "社群製作的功能，經審核員審查"),
                    RECT {
                        left: sr.left + sc(56),
                        top: sr.top + sc(27),
                        right: sr.right - sc(40),
                        bottom: sr.bottom - sc(6),
                    },
                    pal().dim,
                    DT_LEFT,
                );
                SelectObject(dc, f_txt);
                text(dc, "›", RECT { left: sr.right - sc(36), right: sr.right - sc(12), ..sr }, pal().dim, DT_CENTER);
            }
            let f = filtered();
            if q.is_empty() {
                SelectObject(dc, f_title);
                let title = if hub() {
                    t!("Закреплённые", "Pinned", pt: "Fixados", es: "Anclados")
                } else {
                    t!("Все приложения", "All apps", pt: "Todos os apps", es: "Todas las aplicaciones")
                };
                text(dc, title, r(SIDE, 92, w - 220, 124), pal().text, DT_LEFT);
                if hub() && !RECENT.lock().unwrap().is_empty() && rec_rows() > 0 {
                    text(
                        dc,
                        t!("Рекомендуем", "Recommended", pt: "Recomendados", es: "Recomendado"),
                        r(SIDE, rec_y() - 40, w - SIDE, rec_y() - 8),
                        pal().text,
                        DT_LEFT,
                    );
                }
                SelectObject(dc, f_txt);
                if hub() && pin_count() > PIN_COLS * pin_max() {
                    // one dot a page, the current one lit
                    let pages = pin_count().div_ceil(PIN_COLS * pin_max()) as i32;
                    let x0 = w / 2 - pages * 7;
                    for pg in 0..pages {
                        let c = if pg as usize == pin_page() { pal().accent } else { mix(pal().bg, pal().dim, 0.6) };
                        fill(
                            dc,
                            r(
                                x0 + pg * 14 + 3,
                                PIN_Y + pin_max() as i32 * PIN_H,
                                x0 + pg * 14 + 9,
                                PIN_Y + pin_max() as i32 * PIN_H + 6,
                            ),
                            c,
                            sc(3),
                        );
                    }
                }
            }
            let empty_hub = hub() && pin_count() == 0;
            if f.is_empty() || empty_hub {
                let ly = if hub() { PIN_Y } else { list_y() };
                if q.is_empty() {
                    text(
                        dc,
                        t!("Здесь пока пусто", "Nothing here yet", ja: "まだ何もありません", pt: "Nada aqui ainda", zh: "这里还什么都没有", es: "Todavía no hay nada aquí", de: "Hier ist noch nichts", fr: "Rien pour le moment", tr: "Şimdilik burada bir şey yok", tw: "這裡還沒有任何項目"),
                        r(SIDE, ly, w - SIDE, ly + 30),
                        pal().text,
                        DT_LEFT,
                    );
                    text(
                        dc,
                        t!("Перетащите приложение или файл на кнопку «Пуск», чтобы добавить", "Drag an app or file onto the Start button to add it", ja: "スタート ボタンにアプリやファイルをドラッグして追加します", pt: "Arraste um app ou arquivo para o botão Iniciar para adicionar", zh: "把应用或文件拖到“开始”按钮即可添加", es: "Arrastra una aplicación o un archivo al botón Inicio para agregarlo", de: "Ziehen Sie eine App oder Datei auf die Start-Schaltfläche, um sie hinzuzufügen", fr: "Faites glisser une application ou un fichier sur le bouton Démarrer pour l’ajouter", tr: "Eklemek için bir uygulamayı veya dosyayı Başlat düğmesine sürükle", tw: "將應用程式或檔案拖曳到「開始」按鈕即可新增"),
                        r(SIDE, ly + 30, w - SIDE, ly + 58),
                        pal().dim,
                        DT_LEFT,
                    );
                    text(
                        dc,
                        t!("Или найдите приложение и добавьте его из меню по правой кнопке", "Or search an app and right-click it → Add to Start", ja: "またはアプリを検索し、右クリックして「スタートに追加」を選びます", pt: "Ou pesquise um app e use o menu do botão direito → Adicionar ao Iniciar", zh: "或者搜索应用，右键点击 → 添加到开始菜单", es: "O busca una aplicación y haz clic derecho → Agregar a Inicio", de: "Oder suchen Sie eine App und klicken Sie mit der rechten Maustaste darauf → Zu Start hinzufügen", fr: "Ou recherchez une application et faites un clic droit dessus → Ajouter à Démarrer", tr: "Ya da uygulamayı ara ve sağ tıkla → Başlat'a ekle", tw: "或搜尋應用程式並按一下右鍵 → 新增至「開始」"),
                        r(SIDE, ly + 58, w - SIDE, ly + 86),
                        pal().dim,
                        DT_LEFT,
                    );
                } else {
                    text(
                        dc,
                        t!("Приложения не найдены", "No apps found", ja: "アプリが見つかりません", pt: "Nenhum app encontrado", zh: "未找到应用", es: "No se encontraron aplicaciones", de: "Keine Apps gefunden", fr: "Aucune application trouvée", tr: "Uygulama bulunamadı", tw: "找不到應用程式"),
                        r(SIDE, list_y(), w - SIDE, list_y() + 40),
                        pal().dim,
                        DT_LEFT,
                    );
                }
            }
            let rs = rects(k);
            let apps = APPS.lock().unwrap();
            for (rc, a) in &rs {
                match *a {
                    Act::App(i) => {
                        // the list is reloaded on a background thread: an index from a moment ago may be gone
                        let Some(app) = f.get(i).and_then(|&ai| apps.get(ai)) else { continue };
                        if hub() {
                            // a pinned app: the icon over its name, on a card that lights under the pointer and sinks while
                            // held, opening when the button comes up
                            let held = PIN_PRESS.get().is_some_and(|(pi, _, on)| pi == i && on);
                            let pk = 715_000 + i as i32;
                            let press = motion::hover(pk, held);
                            let lit = hv(rc.top * 4096 + rc.left + 1_000_000, hot(*a) || held);
                            let dx = (sc(3) as f32 * press).round() as i32;
                            let sink = (sc(1).max(1) as f32 * press).round() as i32;
                            let card = RECT {
                                left: rc.left + dx,
                                top: rc.top + dx,
                                right: rc.right - dx,
                                bottom: rc.bottom - dx,
                            };
                            if lit > 0.01 || press > 0.0 {
                                let base = mix(pal().bg, pal().hover, lit);
                                let face = mix(mix(base, pal().active, press), pal().accent, 0.14 * press);
                                fill(dc, card, face, sc(14));
                            }
                            let tile = RECT {
                                top: card.top + sc(6) + sink,
                                bottom: card.top + sc(6 + PIN_TILE) + sink,
                                ..card
                            };
                            let px = icon_px();
                            let ic = app_icon(&app.path);
                            if !ic.is_null() {
                                draw_icon(
                                    dc,
                                    (tile.left + tile.right - px) / 2,
                                    (tile.top + tile.bottom - px) / 2,
                                    ic,
                                    px,
                                    px,
                                );
                            }
                            text(
                                dc,
                                &app.name,
                                RECT {
                                    left: card.left + sc(3),
                                    top: tile.bottom,
                                    right: card.right - sc(3),
                                    bottom: card.bottom - sc(4),
                                },
                                pal().text,
                                DT_CENTER,
                            );
                            continue;
                        }
                        // the row that was just pinned pulses in the accent colour for a moment
                        let pulse = JUST.with_borrow(|j| {
                            let age = now_ms().saturating_sub(j.1) as f32 / 1200.0;
                            if age < 1.0 && !j.0.is_empty() && app.path == wide(&j.0) {
                                (1.0 - age) * (1.0 - age)
                            } else {
                                0.0
                            }
                        });
                        let sel = i == SEL.get(); // what Enter opens
                        if pulse > 0.0 || sel {
                            BUSY.set(BUSY.get() || pulse > 0.0);
                            fill(
                                dc,
                                *rc,
                                mix(
                                    if sel { mix(pal().bg, pal().accent, 0.14) } else { pal().bg },
                                    pal().accent,
                                    0.45 * pulse,
                                ),
                                sc(8),
                            );
                        }
                        g(
                            *a,
                            *rc,
                            if sel { mix(pal().bg, pal().accent, 0.14) } else { pal().bg },
                            if sel { mix(pal().hover, pal().accent, 0.18) } else { pal().hover },
                            sc(16),
                        );
                        if sel {
                            fill(
                                dc,
                                RECT {
                                    left: rc.left,
                                    top: rc.top + sc(10),
                                    right: rc.left + sc(3),
                                    bottom: rc.bottom - sc(10),
                                },
                                pal().accent,
                                sc(3),
                            );
                        }
                        let folder = app.path_str.strip_prefix(GROUP);
                        if app.kind == What::Setting {
                            SelectObject(dc, f_glyph);
                            let ir = RECT { left: rc.left + sc(8), right: rc.left + sc(44), ..*rc };
                            text(dc, "\u{E713}", ir, pal().dim, DT_CENTER);
                            SelectObject(dc, f_txt);
                        } else if folder.is_some() {
                            SelectObject(dc, f_glyph);
                            text(
                                dc,
                                if folder == Some(OPEN_GROUP.lock().unwrap().as_str()) {
                                    "\u{E70D}"
                                } else {
                                    "\u{E8B7}"
                                },
                                RECT { left: rc.left + sc(8), right: rc.left + sc(44), ..*rc },
                                pal().accent,
                                DT_CENTER,
                            );
                            SelectObject(dc, f_txt);
                        } else {
                            // Never extract icons synchronously in WM_PAINT: queue missing ones to the background worker.
                            let px = icon_px();
                            let ic = ICONS.with_borrow_mut(|m| {
                                if let Some(&ic) = m.get(&app.path) {
                                    ic
                                } else {
                                    m.insert(app.path.clone(), null_mut());
                                    enqueue_icon(app.path.clone(), px);
                                    null_mut()
                                }
                            });
                            if !ic.is_null() {
                                draw_icon(dc, rc.left + sc(13), (rc.top + rc.bottom - px) / 2, ic, px, px); // at its loaded size: no stretching
                            }
                        }
                        text(
                            dc,
                            &app.name,
                            RECT { left: rc.left + sc(52), top: rc.top, right: rc.right - sc(110), bottom: rc.bottom },
                            pal().text,
                            DT_LEFT,
                        );
                        SelectObject(dc, f_small);
                        let kind = if sel && !q.is_empty() {
                            "Enter ↵"
                        } else if app.kind == What::Setting {
                            t!("Параметры", "Settings", ja: "設定", pt: "Ajustes", zh: "设置", es: "Ajustes", de: "Einstellungen", fr: "Réglages", tr: "Ayarlar", tw: "設定")
                        } else if app.kind == What::File {
                            // its folder tells files of one name apart
                            let dir = std::path::Path::new(&app.path_str).parent();
                            dir.and_then(|d| d.file_name()).and_then(|n| n.to_str()).unwrap_or(&app.path_str)
                        } else if app.is_store {
                            t!("Приложение", "App", ja: "アプリ", pt: "App", zh: "应用", es: "Aplicación", fr: "Application", tr: "Uygulama", tw: "應用程式")
                        } else {
                            ""
                        };
                        text(
                            dc,
                            kind,
                            RECT { left: rc.right - sc(110), top: rc.top, right: rc.right - sc(14), bottom: rc.bottom },
                            pal().dim,
                            DT_RIGHT,
                        );
                        SelectObject(dc, f_txt);
                    }
                    Act::AllApps => {
                        fill(dc, *rc, pal().hover, sc(16)); // a button at rest too
                        g(*a, *rc, pal().hover, pal().active, sc(16));
                        SelectObject(dc, f_semi);
                        text(dc, all_label(), *rc, pal().text, DT_CENTER);
                        SelectObject(dc, f_txt);
                    }
                    Act::Recent(i) => {
                        let Some(file) = RECENT.lock().unwrap().get(i).cloned() else { continue };
                        g(*a, *rc, pal().bg, pal().hover, sc(16));
                        let px = icon_px();
                        let ic = app_icon(&file.path);
                        if !ic.is_null() {
                            draw_icon(dc, rc.left + sc(10), (rc.top + rc.bottom - px) / 2, ic, px, px);
                        }
                        let left = rc.left + sc(20) + px;
                        SelectObject(dc, f_semi);
                        text(
                            dc,
                            &file.name,
                            RECT { left, top: rc.top + sc(4), right: rc.right - sc(8), bottom: rc.top + sc(26) },
                            pal().text,
                            DT_LEFT,
                        );
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_secs());
                        SelectObject(dc, f_small);
                        text(
                            dc,
                            &ago(now.saturating_sub(file.when)),
                            RECT { left, top: rc.top + sc(24), right: rc.right - sc(8), bottom: rc.bottom - sc(4) },
                            pal().dim,
                            DT_LEFT,
                        );
                        SelectObject(dc, f_txt);
                    }
                    Act::Settings(_) => {
                        g(*a, *rc, pal().bg, pal().hover, sc(16));
                        SelectObject(dc, f_glyph);
                        text(dc, "\u{E713}", RECT { right: rc.left + sc(36), ..*rc }, pal().dim, DT_CENTER);
                        SelectObject(dc, f_txt);
                        let label = t!("Параметры", "Settings", ja: "設定", pt: "Configurações", zh: "设置", es: "Configuración", de: "Einstellungen", fr: "Paramètres", tr: "Ayarlar", tw: "設定");
                        text(dc, label, RECT { left: rc.left + sc(38), ..*rc }, pal().dim, DT_LEFT);
                    }
                    Act::Power => {
                        // lit while its menu is open
                        let on = hot(*a) || pop::is_restart(2);
                        glow(dc, rc.top * 4096 + rc.left + 1_000_000, on, *rc, pal().bg, pal().hover, sc(16));
                        SelectObject(dc, f_glyph);
                        text(dc, "\u{E7E8}", *rc, pal().dim, DT_CENTER);
                    }
                    _ => {}
                }
            }
            drop(apps);
            SelectObject(dc, f_small);
            text(dc, &NOTE.with_borrow(|n| n.clone()), r(240, h - 58, w - 80, h - 14), pal().dim, DT_RIGHT);
            pop::paint(dc, over);
        }
    }

    BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
    SelectObject(dc, of);
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    if BUSY.get() || motion::BUSY.get() {
        motion::frame(hw, 2); // next animation frame
    }
    EndPaint(hw, &ps);
}

// ---------- window proc ----------

unsafe extern "system" fn proc(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_TIMER && wp == 3 {
        anim_step(hw); // also for the fading-out ghost window
        return 0;
    }
    if hw != FH.get() {
        return DefWindowProcW(hw, msg, wp, lp); // ghost or a window still being created
    }
    let Some(k) = FLY.get() else { return DefWindowProcW(hw, msg, wp, lp) };
    let (x, y) = ((lp & 0xffff) as i16 as i32, (lp >> 16 & 0xffff) as i16 as i32);
    match msg {
        READS_READY => deliver_reads(hw, k),
        WIFI_CHANGED if matches!(k, Kind::Quick | Kind::Wifi) => networks_changed(),
        BRIGHTNESS_CHANGED if k == Kind::Quick => {
            BRIGHT_READ.with_borrow_mut(|slot| {
                slot.invalidate();
                slot.requested = true;
            });
            deliver_reads(hw, k);
        }
        WM_PAINT => paint(hw, k),
        WM_ERASEBKGND => return 1,
        WM_APP_ICON => {
            ICON_POSTED.store(false, Release);
            if drain_ready_icons() {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_APP_APPS => {
            InvalidateRect(hw, null(), 0);
        }
        WM_APP_FOUND => {
            pop::found();
            InvalidateRect(hw, null(), 0);
        }
        WM_ACTIVATE if wp & 0xffff == 0 && !PREVIEW.load(Relaxed) => {
            // A file drag that began elsewhere (desktop icon, folder window) deactivates this panel with the button still
            // down: keep Start open so the drop can land on it, and close once the button is up (timer 6).
            if k == Kind::Start && GetAsyncKeyState(VK_LBUTTON as i32) < 0 {
                SetTimer(hw, 6, 150, None);
            } else {
                DEACT.set((Some(k), now_ms()));
                close();
            }
        }
        WM_TIMER if wp == 6 => {
            if GetAsyncKeyState(VK_LBUTTON as i32) >= 0 {
                KillTimer(hw, 6);
                if GetForegroundWindow() != hw {
                    close();
                }
            }
        }
        WM_DROPFILES => on_files(hw, wp as HDROP),
        WM_TIMER if wp == 2 => {
            InvalidateRect(hw, null(), 0);
        }
        WM_TIMER if wp == 7 => {
            InvalidateRect(hw, null(), 0);
            repaint_bar();
        }
        WM_TIMER => {
            if matches!(k, Kind::Cal | Kind::Ntf) {
                crate::notif::refresh();
            }
            if k == Kind::Quick {
                QUICK_READ.with_borrow_mut(|slot| slot.requested = true);
                crate::usage::net_tick(); // the bar counts too; whoever comes first in a second does
            }
            if k == Kind::Wifi && PASS.with_borrow(|p| p.is_none()) {
                NET_READ.with_borrow_mut(|slot| slot.requested = true);
            }
            if matches!(k, Kind::Quick | Kind::Wifi) {
                deliver_reads(hw, k);
            }
            InvalidateRect(hw, null(), 0);
        }
        WM_MOUSEMOVE => {
            if let Some((t, down, _)) = TILE_GRAB.get() {
                TILE_GRAB.set(Some((t, down, (x, y))));
                InvalidateRect(hw, null(), 0);
            }
            if DRAG.get() != 0 {
                let want = if DRAG.get() == 1 { Act::VolSlide } else { Act::BrightSlide };
                if let Some((rc, a)) = rects(k).into_iter().find(|(_, a)| *a == want) {
                    slide(a, x, rc);
                }
            }
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hw,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tme);
            let at = act_at(k, x, y);
            let mut repaint = false;
            if let Some((pi, down, over)) = PIN_PRESS.get() {
                let still = matches!(at, Some((_, Act::App(j))) if j == pi);
                if still != over {
                    PIN_PRESS.set(Some((pi, down, still)));
                    repaint = true;
                }
            }
            let o = at.map(|a| a.1);
            if OVER.replace(o) != o || DRAG.get() != 0 || repaint {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_LBUTTONDOWN => {
            let hit = act_at(k, x, y);
            if CTX.with_borrow(|c| c.is_some()) && !matches!(hit, Some((_, Act::Ctx(_)))) {
                CTX.set(None); // a click beside the open menu only closes it
            } else if pop::open() && hit.is_none() {
                pop::close();
            } else if let Some((rc, a)) = hit {
                // a tile acts when the button comes up: until then it may be a drag
                if let Act::Tile(i) = a {
                    TILE_GRAB.set(Some((i, (x, y), (x, y))));
                    SetCapture(hw);
                } else if let Some(i) = pin_pressed(k, a) {
                    // a pinned app sinks while the button is held and opens when it comes up on it
                    PIN_PRESS.set(Some((i, (x, y), true)));
                    SetCapture(hw);
                } else {
                    run_act(a, rc, x);
                }
            }
            if FLY.get().is_some() {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_RBUTTONUP => {
            if PIN_PRESS.take().is_some() {
                ReleaseCapture();
            }
            let restart = matches!(act_at(k, x, y), Some((_, Act::Pop(j))) if pop::is_restart(j as usize));
            pop::close(); // another right click opens the menu of what is under it
            match (k, act_at(k, x, y)) {
                (Kind::Start, Some((_, Act::App(i)))) if !restart => pop::app(i, x, y),
                (Kind::Quick, Some((_, Act::Tile(0) | Act::WifiMore))) => {
                    toggle(Kind::Wifi);
                    return 0;
                }
                (Kind::Start, _) if restart => {
                    let mut at = POINT { x, y };
                    ClientToScreen(hw, &mut at);
                    crate::restart_menu(if vert() { at.y } else { at.x });
                    return 0;
                }
                (Kind::Wifi, Some((_, Act::Net(_) | Act::NetOff))) if PASS.with_borrow(|p| p.is_none()) => {
                    let i = if let Some((_, Act::Net(i))) = act_at(k, x, y) {
                        i
                    } else {
                        NETS.with_borrow(|n| n.iter().position(|n| n.connected)).unwrap_or(0)
                    };
                    if let Some(ssid) = NETS.with_borrow(|n| n.get(i).map(|n| n.ssid.clone())) {
                        // keep the menu inside the panel
                        let (pw, ph) = (sc(size(k).0), sc(size(k).1));
                        let mh = sc(12 + CTX_ROW * ctx_items(&ssid).len() as i32);
                        CTX.set(Some((
                            ssid,
                            x.min(pw - sc(CTX_W) - sc(8)).max(sc(8)),
                            y.min(ph - mh - sc(8)).max(sc(8)),
                            now_ms(),
                        )));
                    }
                }
                _ => {}
            }
            InvalidateRect(hw, null(), 0);
        }
        // a middle click on a window's row closes that window, as on a bar button (#401)
        WM_MBUTTONUP if k == Kind::Menu => {
            if let Some((rc, Act::Menu(i) | Act::MenuClose(i))) = act_at(k, x, y)
                && MITEMS.with_borrow(|m| m.get(i as usize).is_some_and(|it| it.close))
            {
                run_act(Act::MenuClose(i), rc, x);
            }
        }
        WM_LBUTTONUP => {
            if let Some((i, _, _)) = PIN_PRESS.take() {
                ReleaseCapture();
                if let Some((rc, a)) = act_at(k, x, y)
                    && a == Act::App(i)
                {
                    run_act(a, rc, x);
                }
                if FLY.get().is_some() {
                    InvalidateRect(hw, null(), 0);
                }
            }
            if let Some(g) = TILE_GRAB.take() {
                ReleaseCapture();
                match tile_under(x, y) {
                    // not moved: a click (a drag that came back to its own place does nothing)
                    Some(i) if i == g.0 && !dragging((g.0, g.1, (x, y))) => {
                        let (l, t) = tile_at(i);
                        run_act(Act::Tile(i), r(l, t, l + TILE_W, t + TILE_H), x);
                    }
                    Some(i) if i != g.0 => set_order(moved(order(), g.0, i)),
                    _ => {}
                }
                if FLY.get().is_some() {
                    InvalidateRect(hw, null(), 0);
                }
            }
            let d = DRAG.replace(0);
            if d != 0 {
                ReleaseCapture();
                if d == 2 {
                    set_brightness(BRIGHT.get());
                }
            }
        }
        WM_MOUSELEAVE => {
            let mut changed = OVER.replace(None).is_some();
            if let Some((i, down, true)) = PIN_PRESS.get() {
                PIN_PRESS.set(Some((i, down, false)));
                changed = true;
            }
            if changed {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_CAPTURECHANGED => {
            if PIN_PRESS.take().is_some() && FLY.get().is_some() {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_MOUSEWHEEL => {
            pop::close();
            if k == Kind::Cal {
                run_act(if (wp >> 16) as i16 > 0 { Act::CalPrev } else { Act::CalNext }, r(0, 0, 0, 0), 0);
                InvalidateRect(hw, null(), 0);
            } else if k == Kind::Ntf {
                crate::notes::wheel((wp >> 16) as i16 > 0);
                InvalidateRect(hw, null(), 0);
            } else if k == Kind::Quick {
                add_volume(if (wp >> 16) as i16 > 0 { 2 } else { -2 });
                InvalidateRect(hw, null(), 0);
            } else if k == Kind::Start && hub() {
                // the hub's wheel turns the pages of pinned apps
                let up = (wp >> 16) as i16 > 0;
                let pages = pin_count().div_ceil(PIN_COLS * pin_max()).max(1);
                PIN_PAGE.set(if up { pin_page().saturating_sub(1) } else { (pin_page() + 1).min(pages - 1) });
                InvalidateRect(hw, null(), 0);
            } else if k == Kind::Start {
                let up = (wp >> 16) as i16 > 0;
                SCROLL.set(if up {
                    SCROLL.get().saturating_sub(2)
                } else {
                    (SCROLL.get() + 2).min(filtered().len().saturating_sub(start_rows()))
                });
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_KEYDOWN if k == Kind::Cal && matches!(wp as u16, VK_LEFT | VK_RIGHT | VK_PRIOR | VK_NEXT) => {
            run_act(
                if matches!(wp as u16, VK_LEFT | VK_PRIOR) { Act::CalPrev } else { Act::CalNext },
                r(0, 0, 0, 0),
                0,
            );
            InvalidateRect(hw, null(), 0);
        }
        WM_KEYDOWN if weather_picking(k) => {
            if weather::picker_key(wp as u16) {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_KEYDOWN if k == Kind::Use && matches!(wp as u16, VK_LEFT | VK_RIGHT) => {
            crate::usage::click(crate::usage::Hit::Tab(crate::usage::beside(wp as u16 == VK_LEFT)));
            InvalidateRect(hw, null(), 0);
            repaint_bar();
        }
        WM_KEYDOWN if k == Kind::Start && !hub() && (wp == VK_DOWN as usize || wp == VK_UP as usize) => {
            // arrows move the row Enter opens; the list scrolls to keep it in view
            let n = filtered().len();
            if n > 0 {
                let s = if wp == VK_DOWN as usize { (SEL.get() + 1).min(n - 1) } else { SEL.get().saturating_sub(1) };
                SEL.set(s);
                SCROLL.set(SCROLL.get().min(s).max((s + 1).saturating_sub(start_rows())));
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_CHAR => {
            let c = wp as u32;
            if weather_picking(k) {
                weather::picker_char(hw, c);
            } else if k == Kind::Use && crate::usage::tab() == weather::TAB && c == 13 && !PREVIEW.load(Relaxed) {
                weather::open_picker();
            } else if k == Kind::Cal && c != 27 {
                // typing in the calendar goes to the reminder field
                REM_PAST.set(false);
                match c {
                    13 => rem_commit(),
                    8 => _ = REM_TEXT.with_borrow_mut(|t| t.pop()),
                    _ => {
                        if let Some(ch) = char::from_u32(c).filter(|_| c >= 32) {
                            REM_TEXT.with_borrow_mut(|t| {
                                if t.chars().count() < 80 {
                                    t.push(ch)
                                }
                            })
                        }
                    }
                }
            } else if k == Kind::Cal && REM_TEXT.with_borrow(|t| !t.is_empty()) {
                REM_TEXT.set(String::new()); // Esc clears the field first, the next one closes
            } else if c == 27 {
                if pop::close() {
                    // only the small menu: the next Esc goes on
                } else if CTX.with_borrow(|c| c.is_some()) {
                    CTX.set(None);
                } else if PASS.with_borrow(|p| p.is_some()) {
                    PASS.set(None);
                } else if k == Kind::Start && QUERY.with_borrow(|q| !q.is_empty()) {
                    QUERY.set(String::new()); // Esc clears the search first, the next one closes
                    QUERY_GEN.set(QUERY_GEN.get().wrapping_add(1));
                    SCROLL.set(0);
                    SEL.set(0);
                } else {
                    close();
                    return 0;
                }
            } else if k == Kind::Wifi && PASS.with_borrow(|p| p.is_some()) {
                if c == 13 {
                    if let Some((i, p)) = PASS.take() {
                        NETS.with_borrow(|n| wifi_join(&n[i], &p));
                    }
                } else if let Some(p) = PASS.with_borrow_mut(|p| p.as_mut().map(|p| &mut p.1 as *mut String)) {
                    let p = &mut *p;
                    if c == 8 {
                        p.pop();
                    } else if let Some(ch) = char::from_u32(c).filter(|_| c >= 32) {
                        p.push(ch);
                    }
                }
            } else if k == Kind::Menu {
                let ch: String = char::from_u32(c).into_iter().flat_map(char::to_lowercase).collect();
                let hit = MKEYS.with_borrow_mut(|(typed, keys)| {
                    typed.push_str(&if ch.is_ascii() { ch } else { flip_layout(&ch) });
                    let hit = keys.iter().position(|k| *k == typed.as_str());
                    if !keys.iter().any(|k| k.starts_with(typed.as_str())) {
                        typed.clear();
                    }
                    hit
                });
                if let Some(i) = hit {
                    close();
                    if let Some(pick) = MPICK.take() {
                        pick(i);
                    }
                    return 0;
                }
            } else if k == Kind::Start {
                if c == 13 {
                    // with the small menu open, Enter must not start the app behind it
                    if !pop::open() && !hub() && launch(SEL.get()) {
                        close();
                        return 0;
                    }
                } else {
                    CARET_AT.set(now_ms());
                    pop::close();
                    let mut changed = false;
                    QUERY.with_borrow_mut(|q| {
                        let all = SELALL.replace(false);
                        if c == 1 {
                            SELALL.set(!q.is_empty()); // Ctrl+A
                        } else if c == 127 {
                            // Ctrl+Backspace: the last word
                            if all {
                                q.clear()
                            } else {
                                let t = q.trim_end().len();
                                q.truncate(q[..t].rfind(' ').map_or(0, |i| i + 1));
                            }
                            changed = true;
                        } else if c == 8 {
                            if all {
                                q.clear()
                            } else {
                                q.pop();
                            }
                            changed = true;
                        } else if let Some(ch) = char::from_u32(c).filter(|_| c >= 32) {
                            if all {
                                q.clear()
                            }
                            q.push(ch);
                            changed = true;
                        }
                    });
                    if changed {
                        QUERY_GEN.set(QUERY_GEN.get().wrapping_add(1));
                        SCROLL.set(0);
                        SEL.set(0);
                        find_loose_exes(hw);
                    }
                }
            }
            InvalidateRect(hw, null(), 0);
            repaint_bar();
        }
        _ => return DefWindowProcW(hw, msg, wp, lp),
    }
    0
}

#[cfg(test)]
mod tile_glide_tests {
    #[test]
    fn glides_reach_their_place() {
        let mut x = 0.0;
        for _ in 0..10 {
            x = super::glide(x, 100.0, 16.0);
        }
        assert!(x > 85.0 && x < 100.0, "{x}");
        assert_eq!(super::glide(0.0, 100.0, 500.0), 100.0); // the panel just opened: no glide
    }
}

#[cfg(test)]
mod group_tests {
    #[test]
    fn folders_keep_their_apps_until_opened() {
        let p = |s: &str| format!(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\{s}");
        assert_eq!(super::group_of(&p(r"Git\Git Bash.lnk")), Some("Git"));
        assert_eq!(super::group_of(&p("Paint.lnk")), None);
        let paths = vec![
            "group:Git".to_string(),
            p(r"Git\Git Bash.lnk"),
            p(r"Git\Git GUI.lnk"),
            p("Paint.lnk"),
            p(r"Solo\Solo.lnk"),
        ];
        assert_eq!(super::grouped(&paths, vec![], ""), [0, 3, 4]); // a folder with one app has no row: the app is listed
        assert_eq!(super::grouped(&paths, vec![], "Git"), [0, 1, 2, 3, 4]);
        assert_eq!(super::grouped(&paths, vec![3], ""), [3, 0, 4]);
    }
}

#[cfg(test)]
mod state_read_tests {
    use super::*;

    #[test]
    fn only_replies_for_this_opening_and_revision_are_accepted() {
        let ready = |generation, revision| {
            let (tx, rx) = mpsc::channel();
            tx.send(42).unwrap();
            ReadSlot { job: Some(ReadJob { generation, revision, rx }), revision: 3, ..ReadSlot::new() }
        };
        assert_eq!(ready(6, 3).take(7), None);
        assert_eq!(ready(7, 2).take(7), None);
        assert_eq!(ready(7, 3).take(7), Some(42));
    }

    #[test]
    fn a_refresh_can_wait_behind_an_in_flight_read() {
        let (tx, rx) = mpsc::channel();
        let mut slot = ReadSlot { job: Some(ReadJob { generation: 1, revision: 0, rx }), ..ReadSlot::new() };
        slot.requested = true;
        assert_eq!(slot.take(2), None); // the previous opening is still reading
        assert!(!slot.start(2, || 9));
        assert!(slot.requested);
        tx.send(1).unwrap();
        assert_eq!(slot.take(2), None); // old reply is discarded and frees the worker slot
        assert!(slot.start(2, || 9));
        assert!(!slot.requested);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DestroyWindow, FH, FLY, GetModuleHandleW, GetUpdateRect, IsWindow, Kind, SetProcessDPIAware, close_now,
        flip_layout, init, is_open, null, null_mut, score, toggle,
    };

    #[test]
    fn outputs_mark_the_default_and_distinguish_identical_names() {
        use winrust_common::audio::Dev;
        let devices = ["LG", "USB", "LG"].map(|name| name.to_string());
        let devices: Vec<_> =
            devices.into_iter().enumerate().map(|(i, name)| Dev { name, id: i.to_string(), default: i == 2 }).collect();
        let items = super::output_items(&devices);
        assert_eq!(
            items.iter().map(|it| (it.label.as_str(), it.on)).collect::<Vec<_>>(),
            [("1. LG", false), ("USB", false), ("2. LG", true)]
        );
    }

    #[test]
    fn start_keeps_its_rows_on_a_short_screen() {
        use super::{ROWS, START_FOOT, rows_in};
        assert_eq!(rows_in(604, 150), 9); // search results under the store banner
        assert_eq!(rows_in(604, 88), ROWS, "no banner: ten");
        assert_eq!(rows_in(480, 196), 5); // 1600x1200 at 200 %: a shorter panel, the search field stays on screen
        assert_eq!(rows_in(196 + 3 * 40 + START_FOOT, 196), 3); // the shortest panel
        assert_eq!(rows_in(100, 128), 0, "nonsense in, nothing out");
    }

    /// A window's row in an app's menu has a × of its own, inside the row and on top of it; other rows have none (#401).
    #[test]
    fn a_window_row_has_its_own_close_box() {
        use super::{Act, MHEAD, MITEMS, MItem, act_at, rects};
        MHEAD.set(None);
        MITEMS.set(vec![
            MItem::new("Edge – a").closable(),
            MItem::new("Edge – b").closable(),
            MItem::new("New window").sep(),
        ]);
        let rs = rects(Kind::Menu);
        let at = |a: Act| rs.iter().find(|(_, b)| *b == a).map(|(r, _)| *r);
        for i in 0..2u8 {
            let (row, x) = (at(Act::Menu(i)).unwrap(), at(Act::MenuClose(i)).unwrap());
            assert!(
                x.left > row.left && x.right <= row.right && x.top >= row.top && x.bottom <= row.bottom,
                "inside its row"
            );
            let hit = act_at(Kind::Menu, (x.left + x.right) / 2, (x.top + x.bottom) / 2).map(|a| a.1);
            assert!(hit == Some(Act::MenuClose(i)), "a click on the × closes, it does not activate");
            let hit = act_at(Kind::Menu, row.left + 4, (row.top + row.bottom) / 2).map(|a| a.1);
            assert!(hit == Some(Act::Menu(i)), "the rest of the row still activates the window");
        }
        assert!(at(Act::MenuClose(2)).is_none(), "only window rows");
        MITEMS.set(Vec::new());
    }

    #[test]
    fn layout_flip_both_ways() {
        assert_eq!(flip_layout("сркщьу"), "chrome");
        assert_eq!(flip_layout("ntktuhfv"), "телеграм");
        assert_eq!(flip_layout("vs code"), "мы сщву");
    }

    static START_PANEL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn wheel_only_scrolls_the_start_flyout() {
        use super::*;
        let _guard = START_PANEL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE,
                wide("STATIC").as_ptr(),
                null(),
                WS_POPUP | WS_VISIBLE,
                -32000,
                -32000,
                100,
                100,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!hwnd.is_null());
            FH.set(hwnd);
            FLY.set(Some(Kind::Wifi)); // not Quick: its wheel is the volume, the real one
            SCROLL.set(2);
            ValidateRect(hwnd, null());
            proc(hwnd, WM_MOUSEWHEEL, 120 << 16, 0);
            assert_eq!(SCROLL.get(), 2);
            assert_eq!(GetUpdateRect(hwnd, null_mut(), 0), 0);

            FLY.set(Some(Kind::Start));
            VIEW.set(1); // All apps scrolls; the hub's wheel turns the pages of pinned apps
            proc(hwnd, WM_MOUSEWHEEL, 120 << 16, 0);
            VIEW.set(0);
            assert_eq!(SCROLL.get(), 0);
            assert_ne!(GetUpdateRect(hwnd, null_mut(), 0), 0);
            FH.set(null_mut());
            FLY.set(None);
            DestroyWindow(hwnd);
        }
    }

    #[test]
    fn pinned_apps_wait_for_the_button_to_come_up() {
        use super::{Act, QUERY, VIEW, pin_pressed};
        VIEW.set(0);
        QUERY.with_borrow_mut(|q| q.clear());
        assert_eq!(pin_pressed(Kind::Start, Act::App(3)), Some(3));
        assert_eq!(pin_pressed(Kind::Start, Act::AllApps), None);
        assert_eq!(pin_pressed(Kind::Quick, Act::App(3)), None);
        VIEW.set(1);
        assert_eq!(pin_pressed(Kind::Start, Act::App(3)), None);
        VIEW.set(0);
    }

    /// The Win button always opens Start: a press right after a close is not dropped, and a state left saying "open" with no
    /// window behind it (CreateWindowExW failed) does not turn the button into a close-only no-op.
    #[test]
    fn win_button_always_opens_start() {
        let _guard = START_PANEL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                super::close_now();
                super::PREVIEW.store(false, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let _reset = Reset;
        super::PREVIEW.store(true, std::sync::atomic::Ordering::Relaxed); // another test taking focus must not close Start mid-test
        unsafe {
            SetProcessDPIAware();
            init(GetModuleHandleW(null()));
            toggle(Kind::Start);
            assert!(is_open(Kind::Start), "the first press opens Start");
            assert_eq!(GetUpdateRect(FH.get(), null_mut(), 0), 0, "Start paints before returning to the message loop");
            toggle(Kind::Start);
            assert!(!is_open(Kind::Start), "the second press closes it");
            toggle(Kind::Start);
            assert!(is_open(Kind::Start), "a press right after the close opens it again");
            let live = FH.get();
            assert!(!live.is_null() && IsWindow(live) != 0);
            DestroyWindow(live);
            close_now();
            // the window is gone but the state still says "open" (what a failed creation or a kill behind our back leaves)
            FLY.set(Some(Kind::Start));
            FH.set(null_mut());
            toggle(Kind::Start);
            assert!(is_open(Kind::Start) && IsWindow(FH.get()) != 0, "the press opens a real panel");
            close_now();
        }
    }

    #[test]
    fn ranking() {
        assert_eq!(score("visual studio code", "vis"), Some(0));
        assert_eq!(score("visual studio code", "cod"), Some(1));
        assert_eq!(score("visual studio code", "vsc"), Some(2));
        assert_eq!(score("calculator", "cul"), Some(3));
        assert_eq!(score("calculator", "xyz"), None);
        assert_eq!(score("calculator", ""), None);
        assert_eq!(score("v", "v"), Some(0)); // one-letter initials do not count, the prefix does
    }
}

#[cfg(test)]
mod tile_tests {
    use super::*;

    #[test]
    fn a_pin_into_a_store_package_becomes_the_app() {
        let app = |name: &str, path: &str| AppEntry::new(name.into(), wide(path), false);
        let apps = [
            app("Notas", r"shell:AppsFolder\Other.Notes_abc123!App"),
            app("WhatsApp", r"shell:AppsFolder\5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App"),
        ];
        let exe =
            r"C:\Program Files\WindowsApps\5319275A.WhatsAppDesktop_2.2640.1.0_x64__cv1g1gvanyjgm\WhatsApp.Root.exe";
        assert_eq!(store_app(exe, &apps).map(|a| a.name.as_str()), Some("WhatsApp"));
        assert!(store_app(r"C:\Tools\WhatsApp.Root.exe", &apps).is_none());
        assert!(store_app(exe, &apps[..1]).is_none());
    }

    #[test]
    fn helpers_next_to_an_app_are_left_out() {
        let t: BTreeSet<String> =
            [r"c:\program files\app\app.exe", r"c:\windows\explorer.exe"].map(String::from).into();
        assert!(beside(r"c:\program files\app\app.exe", &t));
        assert!(beside(r"c:\program files\app\helper.exe", &t));
        assert!(!beside(r"c:\windows\regedit.exe", &t));
        assert!(!beside(r"d:\games\loliland.exe", &t));
    }

    #[test]
    fn rows_know_what_they_are() {
        let kind = |path: &str, loose| AppEntry::new("x".into(), wide(path), loose).kind;
        assert_eq!(kind("ms-settings:sound", false), What::Setting);
        assert_eq!(kind(r"C:\a\x.lnk", false), What::App);
        assert_eq!(kind(r"C:\a\x.EXE", true), What::Exe);
        assert_eq!(kind(r"C:\a\x.pdf", true), What::File);
    }

    #[test]
    fn saved_order_survives_junk_and_moves() {
        assert_eq!(parse_order(""), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(parse_order("2 2 99 x 0"), [2, 0, 1, 3, 4, 5, 6, 7, 8]);
        let o = parse_order("");
        assert_eq!(moved(o, 0, 2), [1, 2, 0, 3, 4, 5, 6, 7, 8]);
        assert_eq!(moved(o, 8, 0), [8, 0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(moved(o, 4, 4), o);
    }
}

#[cfg(test)]
mod start_pin_copy_tests {
    use super::*;

    fn temp_dirs(tag: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("winrust-start-copy-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let pin = base.join("TaskBar");
        let start = base.join("topbar-start");
        let backup = base.join("backup");
        std::fs::create_dir_all(&pin).unwrap();
        std::fs::create_dir_all(&backup).unwrap();
        (base, pin, start, backup)
    }

    #[test]
    fn taskbar_pin_copied_for_start_survives_unpin_and_keeps_original_on_remove() {
        let (base, pin, start, _) = temp_dirs("survive");
        let src = pin.join("Odysseus.lnk");
        std::fs::write(&src, b"lnk-odysseus").unwrap();
        let src_s = src.to_string_lossy().to_string();

        let mut list = Vec::new();
        let stored = toggle_in_list(&mut list, &src_s, &pin, &start).unwrap();
        assert!(is_lnk_in(&stored, &start));
        assert_eq!(std::fs::read(&stored).unwrap(), b"lnk-odysseus");
        // Recognizing the copy from the taskbar button avoids duplicating on a second toggle.
        assert_eq!(find_pinned_index(&list, &src_s, &pin, &start), Some(0));

        // Removing from Start while still pinned removes only the copy, never the taskbar pin.
        assert_eq!(toggle_in_list(&mut list, &src_s, &pin, &start), None);
        assert!(list.is_empty());
        assert!(!std::path::Path::new(&stored).exists());
        assert!(src.is_file());

        // Adding again and then unpinning the taskbar shortcut keeps Start's copy intact.
        let stored2 = toggle_in_list(&mut list, &src_s, &pin, &start).unwrap();
        std::fs::remove_file(&src).unwrap();
        assert!(std::path::Path::new(&stored2).is_file());
        assert_eq!(std::fs::read(&stored2).unwrap(), b"lnk-odysseus");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn two_profiles_keep_distinct_copies_and_free_names() {
        let (base, pin, start, _) = temp_dirs("profiles");
        let p1 = pin.join("Edge.lnk");
        let p2 = pin.join("Edge (2).lnk");
        std::fs::write(&p1, b"edge-profile-1").unwrap();
        std::fs::write(&p2, b"edge-profile-2").unwrap();
        let (s1, s2) = (p1.to_string_lossy().to_string(), p2.to_string_lossy().to_string());

        let mut list = Vec::new();
        let c1 = toggle_in_list(&mut list, &s1, &pin, &start).unwrap();
        assert_eq!(find_pinned_index(&list, &s1, &pin, &start), Some(0));
        assert_eq!(find_pinned_index(&list, &s2, &pin, &start), None);
        let c2 = toggle_in_list(&mut list, &s2, &pin, &start).unwrap();
        assert_ne!(c1, c2);
        assert_eq!(list.len(), 2);
        assert_eq!(find_pinned_index(&list, &s2, &pin, &start), Some(1));

        // Same stem collision produces "Edge (2).lnk" cleanly when another "Edge.lnk" exists.
        let extra_src = pin.join("Edge.lnk");
        std::fs::write(&extra_src, b"edge-profile-3").unwrap();
        let free = free_copy_path(&extra_src, &start);
        assert!(free.to_string_lossy().ends_with("Edge (3).lnk"), "{free:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn legacy_taskbar_entry_is_detached_on_unpin_and_broken_entry_recovers_from_backup() {
        let (base, pin, start, backup) = temp_dirs("legacy");
        let live = pin.join("LiveApp.lnk");
        std::fs::write(&live, b"live-bytes").unwrap();
        let live_s = live.to_string_lossy().to_string();

        let mut list = vec![live_s.clone()];
        assert!(detach_in_list(&mut list, &live_s, &start));
        std::fs::remove_file(&live).unwrap();
        assert!(is_lnk_in(&list[0], &start));
        assert_eq!(std::fs::read(&list[0]).unwrap(), b"live-bytes");

        // Broken TaskBar entry recovers from topbar-taskband\backup\<name>.lnk
        let missing = pin.join("Odysseus.lnk");
        let bk = backup.join("Odysseus.lnk");
        std::fs::write(&bk, b"backup-odysseus").unwrap();
        let mut broken = vec![missing.to_string_lossy().to_string()];
        assert!(repair_list(&mut broken, &pin, &start, &backup));
        assert!(is_lnk_in(&broken[0], &start));
        assert_eq!(std::fs::read(&broken[0]).unwrap(), b"backup-odysseus");

        // Non-copy Start menu entry is never deleted from disk when removed from Start.
        let sm = base.join("StartMenuApp.lnk");
        std::fs::write(&sm, b"start-menu").unwrap();
        let sm_s = sm.to_string_lossy().to_string();
        let mut sm_list = vec![sm_s.clone()];
        assert_eq!(toggle_in_list(&mut sm_list, &sm_s, &pin, &start), None);
        assert!(sm.is_file());
        let _ = std::fs::remove_dir_all(&base);
    }
}
