//! The preview pane on the right of the list, like Explorer's: the selected picture, video frame, PDF, document or text,
//! and its details. Pictures and text are ours; everything else goes to the preview handler Windows has for the type
//! (Adobe's or Edge's for PDF, Office's, PowerToys'), which always runs in its own process (prevhost.exe), never in this
//! one. It opens by itself when something it can show is selected, and stays until it is closed (Alt+P, its X, the menu).
//!
//! Two workers, so a slow disk or a stuck handler never holds up the window: one looks at the file, one talks to handlers.
//! A file that came from the internet is not given to a handler until the user asks, as Explorer does: a document can
//! attack the program that previews it just by being selected.
#![allow(unsafe_op_in_unsafe_fn)]
use super::ui::{self, pal, sc};
use std::{
    cell::{Cell, RefCell},
    fs,
    io::Read,
    path::{Path, PathBuf},
    ptr,
    sync::{
        atomic::{AtomicUsize, Ordering::Relaxed},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows::core::GUID;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use winrust_common::{t, tf};

pub const TIMER: usize = 12; // on the explorer window: the selection settled
const HANDLER_TIMER: usize = 1; // on the pane: the handler has had long enough
const HANDLER_MS: u32 = 20_000; // Word's first start is slow
const WM_LOADED: u32 = WM_APP + 40; // worker -> pane: wp = request, lp = Box<Loaded>
const WM_HANDLED: u32 = WM_APP + 41; // worker -> pane: wp = request, lp = 1 when the handler shows the file
const WM_LEAVE: u32 = 0x02A3; // WM_MOUSELEAVE
const MAX_HANDLER: u64 = 64 << 20; // handed over in memory, so the file stays free to rename or delete
const MAX_TEXT: u64 = 256 << 10;
const HEAD: i32 = 44;
const FOOT: i32 = 88;
const GRIP: i32 = 6;
const MIN_W: i32 = 240;
const MIN_LIST: i32 = 360;

/// The newest request; a worker drops anything older.
static LATEST: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, PartialEq, Debug)]
enum Sel {
    None,
    One { path: PathBuf, dir: bool, size: u64, time: u64 },
    Many(usize),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum View {
    Nothing,
    Loading,
    Picture(isize), // HBITMAP
    Text,
    Handler,
    Blocked, // from the internet: shown on a click
}

enum Loaded {
    Picture(isize),
    Icon(isize), // only the type's icon: nothing to open the pane for
    Text(String),
    Handler(GUID),
    Blocked,
    Nothing,
}

struct Ask {
    id: usize,
    to: usize,
    path: PathBuf,
    dir: bool,
    px: i32,
    allow: bool,
    handler: bool,
}

enum Job {
    Show { id: usize, to: usize, host: usize, clsid: GUID, path: PathBuf, size: (i32, i32), bg: u32, fg: u32 },
    Size(i32, i32),
    Unload(mpsc::Sender<()>),
}

thread_local! {
    static WND: Cell<isize> = const { Cell::new(0) };
    static HOST: Cell<isize> = const { Cell::new(0) }; // the handler draws in here
    static EDIT: Cell<isize> = const { Cell::new(0) };
    static EDIT_FONT: Cell<isize> = const { Cell::new(0) };
    static EDIT_BG: Cell<isize> = const { Cell::new(0) };
    static OPEN: Cell<bool> = const { Cell::new(false) }; // it has had something to show in this window
    static WIDTH: Cell<i32> = const { Cell::new(0) }; // at 100 %; 0: not read yet
    static SEL: RefCell<Sel> = const { RefCell::new(Sel::None) };
    static VIEW: Cell<View> = const { Cell::new(View::Nothing) };
    static HELD: Cell<u32> = const { Cell::new(0) };
    static HOT: Cell<bool> = const { Cell::new(false) }; // the pointer is on the X
    static LOAD: RefCell<Option<mpsc::Sender<Ask>>> = const { RefCell::new(None) };
    static HANDLERS: RefCell<Option<mpsc::Sender<Job>>> = const { RefCell::new(None) };
}

fn config(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("rust-explorer").join(name)
}
/// The marker's presence turns the pane off.
fn off_marker() -> PathBuf {
    config("no-preview-pane")
}
pub fn on() -> bool {
    !off_marker().exists()
}

/// The pane takes room in this window now (the hover preview stays away then).
pub fn shown() -> bool {
    WND.get() != 0 && unsafe { IsWindowVisible(WND.get() as HWND) != 0 }
}

pub unsafe fn init(parent: HWND) {
    let inst = GetModuleHandleW(ptr::null());
    let cursor = LoadCursorW(ptr::null_mut(), IDC_ARROW);
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: inst,
        lpszClassName: super::w("RxPane").as_ptr(),
        hCursor: cursor,
        ..std::mem::zeroed()
    });
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(DefWindowProcW),
        hInstance: inst,
        lpszClassName: super::w("RxPaneHost").as_ptr(),
        hCursor: cursor,
        ..std::mem::zeroed()
    });
    let h = CreateWindowExW(
        0,
        super::w("RxPane").as_ptr(),
        ptr::null(),
        WS_CHILD | WS_CLIPCHILDREN,
        0,
        0,
        0,
        0,
        parent,
        ptr::null_mut(),
        inst,
        ptr::null(),
    );
    WND.set(h as isize);
    let style = WS_CHILD | WS_VSCROLL | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32;
    EDIT.set(CreateWindowExW(
        0,
        super::w("EDIT").as_ptr(),
        ptr::null(),
        style,
        0,
        0,
        0,
        0,
        h,
        ptr::null_mut(),
        inst,
        ptr::null(),
    ) as isize);
}

/// Alt+P, the pane's X, the folder menu.
pub unsafe fn toggle(h: HWND) {
    if on() && !OPEN.get() {
        OPEN.set(true); // on, but nothing to show had been selected yet: the user wants to see it
    } else {
        super::flip_marker(&off_marker());
        OPEN.set(on());
    }
    forget();
    relayout(h);
    dirty(h);
}

/// The selection or the folder changed: looked at once it settles.
pub unsafe fn dirty(h: HWND) {
    if WND.get() != 0 {
        // closed: after a double click had its time, so the rows never move between its two clicks
        SetTimer(h, TIMER, if OPEN.get() { 150 } else { GetDoubleClickTime() + 50 }, None);
    }
}

pub unsafe fn tick(h: HWND) {
    KillTimer(h, TIMER);
    if WND.get() == 0 || HELD.get() > 0 || !on() || (!OPEN.get() && GetForegroundWindow() != h) {
        return;
    }
    let sel = selection();
    if SEL.with_borrow(|s| *s == sel) {
        return;
    }
    SEL.set(sel);
    ask(false, true);
}

fn selection() -> Sel {
    super::ST.with_borrow(|st| {
        if super::this_pc(&st.dir) && !super::ui::searching() {
            return Sel::None;
        }
        let (mut i, mut count, mut first) = (-1isize, 0usize, None);
        loop {
            i = super::put(st.list, super::LVM_GETNEXTITEM, i as usize, super::LVNI_SELECTED as isize);
            let Some(row) = usize::try_from(i).ok().and_then(|i| st.rows.get(i)) else { break };
            if !row.hdr && row.name != super::BIN {
                count += 1;
                if count == 1 {
                    first = Some(row);
                }
            }
        }
        match (count, first) {
            (0, _) => Sel::None,
            (1, Some(r)) => Sel::One { path: st.dir.join(&r.name), dir: r.dir, size: r.size, time: r.time },
            (n, _) => Sel::Many(n),
        }
    })
}

/// Room for the pane in `avail` px (what the list and the pane share); 0: no pane.
pub fn width(avail: i32) -> i32 {
    if WND.get() == 0 || !OPEN.get() || !on() {
        return 0;
    }
    if WIDTH.get() == 0 {
        WIDTH.set(
            fs::read_to_string(config("preview-pane-width"))
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(360)
                .clamp(MIN_W, 4000),
        );
    }
    fit(sc(WIDTH.get()), avail, sc(MIN_W), sc(MIN_LIST))
}

fn fit(want: i32, avail: i32, min: i32, min_list: i32) -> i32 {
    if avail < min + min_list { 0 } else { want.clamp(min, avail - min_list) }
}

pub unsafe fn place(x: i32, y: i32, cw: i32, ch: i32) {
    let h = WND.get() as HWND;
    if h.is_null() {
        return;
    }
    ShowWindow(h, if cw > 0 { SW_SHOWNA } else { SW_HIDE });
    if cw > 0 {
        MoveWindow(h, x, y, cw, ch, 1);
    }
}

unsafe fn relayout(h: HWND) {
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(h, &mut r);
    ui::layout_children(r.right, r.bottom);
}

/// Between the name and the details.
fn body(cw: i32, ch: i32) -> RECT {
    let m = sc(12);
    RECT { left: m, top: sc(HEAD), right: (cw - m).max(m), bottom: (ch - sc(FOOT)).max(sc(HEAD)) }
}
unsafe fn body_now() -> RECT {
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(WND.get() as HWND, &mut r);
    body(r.right, r.bottom)
}

unsafe fn set_view(v: View) {
    if let View::Picture(old) = VIEW.replace(v) {
        DeleteObject(old as _);
    }
    let vis = |on: bool| if on { SW_SHOWNA } else { SW_HIDE };
    ShowWindow(EDIT.get() as HWND, vis(v == View::Text));
    if HOST.get() != 0 {
        ShowWindow(HOST.get() as HWND, vis(v == View::Handler));
    }
    InvalidateRect(WND.get() as HWND, ptr::null(), 0);
}

/// Nothing is previewed, and the next look starts over.
unsafe fn forget() {
    LATEST.fetch_add(1, Relaxed);
    SEL.set(Sel::None);
    if matches!(VIEW.get(), View::Handler | View::Loading) {
        send(Job::Unload(mpsc::channel().0));
    }
    set_view(View::Nothing);
}

/// Asks for the selected file. `allow`: the user asked for a file from the internet. `handler`: false after one failed.
unsafe fn ask(allow: bool, handler: bool) {
    let id = LATEST.fetch_add(1, Relaxed) + 1;
    let to = WND.get() as usize;
    if matches!(VIEW.get(), View::Handler | View::Loading) {
        send(Job::Unload(mpsc::channel().0)); // the old one lets go of its file
    }
    let one = SEL.with_borrow(|s| match s {
        Sel::One { path, dir, .. } => Some((path.clone(), *dir)),
        _ => None,
    });
    let Some((path, dir)) = one else { return set_view(View::Nothing) };
    set_view(View::Loading);
    let r = body_now();
    let px = (r.right - r.left).max(r.bottom - r.top).clamp(sc(256), 2048);
    LOAD.with_borrow_mut(|l| {
        let tx = l.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<Ask>();
            std::thread::spawn(move || {
                use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
                // Association queries and CLSID parsing use COM on this worker thread.
                let com_ready = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
                for a in rx {
                    if a.id != LATEST.load(Relaxed) {
                        continue;
                    }
                    let got = Box::into_raw(Box::new(if com_ready { load(&a) } else { load_with(&a, |_| None) }));
                    if PostMessageW(a.to as HWND, WM_LOADED, a.id, got as isize) == 0 {
                        drop(Box::from_raw(got));
                    }
                }
                if com_ready {
                    unsafe { CoUninitialize() };
                }
            });
            tx
        });
        let _ = tx.send(Ask { id, to, path, dir, px, allow, handler });
    });
}

/// What to show for a file. Worker thread.
fn load(a: &Ask) -> Loaded {
    load_with(a, handler_of)
}

fn load_with(a: &Ask, handler: impl Fn(&Path) -> Option<GUID>) -> Loaded {
    let thumb = |own: bool| match super::sh::image(&a.path, a.px) {
        Some(b) if own => Loaded::Picture(b),
        Some(b) => Loaded::Icon(b),
        None => Loaded::Nothing,
    };
    if a.dir {
        return thumb(false);
    }
    let Ok(m) = fs::metadata(&a.path) else { return Loaded::Nothing };
    if super::preview::remote(&m) || !m.is_file() {
        return Loaded::Nothing; // only in the cloud: reading it would download it
    }
    if super::preview::is_media(&a.path) && !super::preview::is_code(&a.path) {
        return thumb(true);
    }
    if a.handler
        && m.len() <= MAX_HANDLER
        && let Some(clsid) = handler(&a.path)
    {
        return if !a.allow && super::zone::untrusted(&a.path) { Loaded::Blocked } else { Loaded::Handler(clsid) };
    }
    let mut head = vec![];
    if let Ok(f) = fs::File::open(&a.path)
        && f.take(MAX_TEXT).read_to_end(&mut head).is_ok()
        && let Some(s) = as_text(&head)
    {
        return Loaded::Text(s);
    }
    thumb(false)
}

/// The type's preview handler ({8895b1c6-...} is IPreviewHandler, under the type's shellex key).
fn handler_of(p: &Path) -> Option<GUID> {
    use windows_sys::Win32::UI::Shell::{ASSOCSTR_SHELLEXTENSION, AssocQueryStringW};
    let ext = super::w(&format!(".{}", p.extension()?.to_str()?));
    let (mut buf, mut n) = ([0u16; 64], 64u32);
    let hr = unsafe {
        AssocQueryStringW(
            0,
            ASSOCSTR_SHELLEXTENSION,
            ext.as_ptr(),
            super::w("{8895b1c6-b41f-4c1c-a562-0d564250836f}").as_ptr(),
            buf.as_mut_ptr(),
            &mut n,
        )
    };
    if hr != 0 {
        return None;
    }
    unsafe { windows::Win32::System::Com::CLSIDFromString(windows::core::PCWSTR(buf.as_ptr())).ok() }
}

/// The text in the first bytes of a file, with the line ends an edit box needs; None: not text.
fn as_text(b: &[u8]) -> Option<String> {
    let wide = |b: &[u8], le: bool| {
        String::from_utf16_lossy(
            &b.as_chunks::<2>()
                .0
                .iter()
                .map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) })
                .collect::<Vec<_>>(),
        )
    };
    let s = match b {
        [] => return None,
        [0xFF, 0xFE, r @ ..] => wide(r, true),
        [0xFE, 0xFF, r @ ..] => wide(r, false),
        _ => {
            let b = b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b);
            if b.iter().any(|&c| c < 32 && !matches!(c, 9 | 10 | 12 | 13 | 27)) {
                return None;
            }
            match std::str::from_utf8(b) {
                Ok(s) => s.to_string(),
                Err(e) if e.error_len().is_none() => String::from_utf8_lossy(&b[..e.valid_up_to()]).into_owned(), // cut inside a letter
                Err(_) => b.iter().map(|&c| c as char).collect(), // an old single-byte file
            }
        }
    };
    (!s.contains('\0')).then(|| s.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n"))
}

// ---------- preview handlers ----------

fn send(j: Job) -> bool {
    HANDLERS.with_borrow_mut(|h| {
        if h.is_none() && !matches!(j, Job::Show { .. }) {
            return false; // no handler was ever started
        }
        h.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || unsafe { handlers(rx) });
            tx
        })
        .send(j)
        .is_ok()
    })
}

/// The thread that talks to handlers. Multithreaded COM: the handler reads the file through a stream of ours while this
/// thread waits for it or for the next job.
unsafe fn handlers(rx: mpsc::Receiver<Job>) {
    use windows::Win32::{Foundation::RECT, System::Com::*, UI::Shell::IPreviewHandler};
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let mut cur: Option<IPreviewHandler> = None;
    let unload = |cur: &mut Option<IPreviewHandler>| {
        if let Some(p) = cur.take() {
            let _ = p.Unload();
        }
    };
    for job in rx {
        match job {
            Job::Unload(done) => {
                unload(&mut cur);
                let _ = done.send(());
            }
            Job::Size(w, h) => {
                if let Some(p) = &cur {
                    let _ = p.SetRect(&RECT { left: 0, top: 0, right: w, bottom: h });
                }
            }
            Job::Show { id, to, host, clsid, path, size, bg, fg } => {
                unload(&mut cur);
                if id != LATEST.load(Relaxed) {
                    continue;
                }
                cur = start(host, clsid, &path, size, bg, fg).ok();
                if id != LATEST.load(Relaxed) {
                    unload(&mut cur); // another file was selected meanwhile
                }
                PostMessageW(to as HWND, WM_HANDLED, id, cur.is_some() as isize);
            }
        }
    }
    unload(&mut cur);
}

unsafe fn start(
    host: usize,
    clsid: GUID,
    path: &Path,
    (w, h): (i32, i32),
    bg: u32,
    fg: u32,
) -> windows::core::Result<windows::Win32::UI::Shell::IPreviewHandler> {
    use windows::{
        Win32::{
            Foundation::{COLORREF, E_FAIL, HWND, RECT},
            System::Com::*,
            UI::Shell::{
                IInitializeWithItem, IPreviewHandler, IPreviewHandlerVisuals, IShellItem,
                PropertiesSystem::{IInitializeWithFile, IInitializeWithStream},
                SHCreateItemFromParsingName, SHCreateMemStream,
            },
        },
        core::{Interface, PCWSTR},
    };
    let p: IPreviewHandler = CoCreateInstance(&clsid, None, CLSCTX_LOCAL_SERVER)?; // never inside this process
    let name = super::w(&path.to_string_lossy());
    let name = PCWSTR(name.as_ptr());
    if let Ok(i) = p.cast::<IInitializeWithStream>() {
        let bytes = fs::read(path).map_err(|_| windows::core::Error::from(E_FAIL))?;
        let s = SHCreateMemStream(Some(&bytes)).ok_or(windows::core::Error::from(E_FAIL))?;
        i.Initialize(&s, STGM_READ.0)?;
    } else if let Ok(i) = p.cast::<IInitializeWithFile>() {
        i.Initialize(name, STGM_READ.0)?;
    } else {
        let item: IShellItem = SHCreateItemFromParsingName(name, None)?;
        p.cast::<IInitializeWithItem>()?.Initialize(&item, STGM_READ.0)?;
    }
    if let Ok(v) = p.cast::<IPreviewHandlerVisuals>() {
        let _ = v.SetBackgroundColor(COLORREF(bg));
        let _ = v.SetTextColor(COLORREF(fg));
    }
    let r = RECT { left: 0, top: 0, right: w, bottom: h };
    let run = || {
        p.SetWindow(HWND(host as _), &r)?;
        p.SetRect(&r)?;
        p.DoPreview()
    };
    if let Err(e) = run() {
        let _ = p.Unload();
        return Err(e);
    }
    Ok(p)
}

/// While one of these lives nothing is previewed: a handler may keep its file open, and then it cannot be deleted, moved
/// or renamed. The preview comes back when the last one is dropped.
pub struct Hold;
pub fn hold() -> Hold {
    HELD.set(HELD.get() + 1);
    if WND.get() != 0 && HELD.get() == 1 && matches!(VIEW.get(), View::Handler | View::Loading) {
        unsafe {
            LATEST.fetch_add(1, Relaxed);
            let (tx, rx) = mpsc::channel();
            if send(Job::Unload(tx)) {
                let t0 = Instant::now();
                // the handler's window is a child of ours: it may need an answer from this thread to go away
                while rx.recv_timeout(Duration::from_millis(5)) == Err(mpsc::RecvTimeoutError::Timeout)
                    && t0.elapsed() < Duration::from_secs(1)
                {
                    let mut m: MSG = std::mem::zeroed();
                    PeekMessageW(&mut m, ptr::null_mut(), 0, 0, PM_NOREMOVE);
                }
            }
            SEL.set(Sel::None);
            set_view(View::Nothing);
        }
    }
    Hold
}
/// The window is going away: the handler is let go first, or its process (a hidden Word, say) would outlive this one for minutes.
pub fn close() {
    std::mem::forget(hold());
}
impl Drop for Hold {
    fn drop(&mut self) {
        HELD.set(HELD.get() - 1);
        if HELD.get() == 0 && WND.get() != 0 {
            unsafe { dirty(GetParent(WND.get() as HWND)) };
        }
    }
}

unsafe fn loaded(h: HWND, id: usize, l: Loaded) {
    if id != LATEST.load(Relaxed) {
        if let Loaded::Picture(b) | Loaded::Icon(b) = l {
            DeleteObject(b as _);
        }
        return;
    }
    if !OPEN.get() && !matches!(l, Loaded::Icon(_) | Loaded::Nothing) {
        OPEN.set(true);
        relayout(GetParent(h));
    }
    match l {
        Loaded::Picture(b) | Loaded::Icon(b) => set_view(View::Picture(b)),
        Loaded::Nothing => set_view(View::Nothing),
        Loaded::Blocked => set_view(View::Blocked),
        Loaded::Text(s) => {
            let e = EDIT.get() as HWND;
            let old = EDIT_FONT.replace(ui::font(12, 400, "Consolas"));
            SendMessageW(e, WM_SETFONT, EDIT_FONT.get() as usize, 0);
            if old != 0 {
                DeleteObject(old as _);
            }
            let theme = if winrust_common::style::style().light() { "Explorer" } else { "DarkMode_Explorer" };
            windows_sys::Win32::UI::Controls::SetWindowTheme(e, super::w(theme).as_ptr(), ptr::null());
            SetWindowTextW(e, super::w(&s).as_ptr());
            set_view(View::Text);
        }
        Loaded::Handler(clsid) => {
            let r = body_now();
            let (w, hh) = (r.right - r.left, r.bottom - r.top);
            if HOST.get() == 0 {
                HOST.set(CreateWindowExW(
                    0,
                    super::w("RxPaneHost").as_ptr(),
                    ptr::null(),
                    WS_CHILD | WS_CLIPCHILDREN,
                    r.left,
                    r.top,
                    w,
                    hh,
                    h,
                    ptr::null_mut(),
                    GetModuleHandleW(ptr::null()),
                    ptr::null(),
                ) as isize);
            }
            let one = SEL.with_borrow(|s| match s {
                Sel::One { path, .. } => Some(path.clone()),
                _ => None,
            });
            let Some(path) = one else { return };
            SetTimer(h, HANDLER_TIMER, HANDLER_MS, None);
            send(Job::Show {
                id,
                to: h as usize,
                host: HOST.get() as usize,
                clsid,
                path,
                size: (w, hh),
                bg: pal().bg,
                fg: pal().text,
            });
        }
    }
}

unsafe fn handled(h: HWND, id: usize, ok: bool) {
    if id != LATEST.load(Relaxed) {
        return;
    }
    KillTimer(h, HANDLER_TIMER);
    if !ok {
        return ask(true, false); // as text, or its icon
    }
    set_view(View::Handler);
    let r = body_now();
    send(Job::Size(r.right - r.left, r.bottom - r.top)); // the pane may have been resized while it loaded
    // some handlers take the keyboard when they open: the arrows must go on walking the list
    let f = GetFocus();
    if GetForegroundWindow() == GetAncestor(h, GA_ROOT) && (f.is_null() || IsChild(HOST.get() as HWND, f) != 0) {
        SetFocus(super::ST.with_borrow(|st| st.list));
    }
}

// ---------- the window ----------

fn x_rect(cw: i32) -> RECT {
    RECT { left: cw - sc(40), top: sc(8), right: cw - sc(10), bottom: sc(38) }
}
fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// `w` x `h` in the middle of `r`, made smaller to fit but never bigger.
fn centered(w: i32, h: i32, r: RECT) -> RECT {
    let (rw, rh) = ((r.right - r.left).max(1), (r.bottom - r.top).max(1));
    let k = (rw as f64 / w.max(1) as f64).min(rh as f64 / h.max(1) as f64).min(1.0);
    let (w, h) = (((w as f64 * k) as i32).max(1), ((h as f64 * k) as i32).max(1));
    let (x, y) = (r.left + (rw - w) / 2, r.top + (rh - h) / 2);
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

unsafe fn draw_picture(dc: HDC, bmp: isize, r: RECT) {
    let mut d: DIBSECTION = std::mem::zeroed();
    let n = GetObjectW(bmp as _, size_of::<DIBSECTION>() as i32, &mut d as *mut _ as _);
    let (w, h) = (d.dsBm.bmWidth, d.dsBm.bmHeight);
    if n == 0 || w <= 0 || h <= 0 {
        return;
    }
    // a thumbnail without transparency may come with every alpha at 0: that one is copied as it is
    let alpha = n as usize == size_of::<DIBSECTION>()
        && d.dsBm.bmBitsPixel == 32
        && !d.dsBm.bmBits.is_null()
        && std::slice::from_raw_parts(d.dsBm.bmBits as *const u8, (w * h * 4) as usize)
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] != 0);
    let to = centered(w, h, r);
    let src = CreateCompatibleDC(dc);
    let old = SelectObject(src, bmp as _);
    let (tw, th) = (to.right - to.left, to.bottom - to.top);
    if alpha {
        AlphaBlend(
            dc,
            to.left,
            to.top,
            tw,
            th,
            src,
            0,
            0,
            w,
            h,
            BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            },
        );
    } else {
        SetStretchBltMode(dc, HALFTONE);
        StretchBlt(dc, to.left, to.top, tw, th, src, 0, 0, w, h, SRCCOPY);
    }
    SelectObject(src, old);
    DeleteDC(src);
}

unsafe fn draw(dc: HDC, cw: i32, ch: i32) {
    let all = RECT { left: 0, top: 0, right: cw, bottom: ch };
    ui::fill(dc, all, pal().bg, 0);
    winrust_common::style::backdrop(dc, all, sc(100) as f32 / 100.0);
    ui::fill(dc, RECT { right: 1, ..all }, pal().line, 0); // hairline between the list and the pane
    SetBkMode(dc, TRANSPARENT as i32);
    let (f_txt, f_name, f_glyph) = (
        ui::font(12, 400, ui::ui_face()) as HFONT,
        ui::font(13, 600, ui::ui_face()) as HFONT,
        ui::font(12, 400, winrust_common::style::icon_face()) as HFONT,
    );
    let of = SelectObject(dc, f_name);
    let m = sc(16);
    let x = x_rect(cw);
    let (title, details) = SEL.with_borrow(|s| match s {
        Sel::None => (t!("Просмотр", "Preview", pt: "Visualização", es: "Vista previa").to_string(), vec![]),
        Sel::Many(n) => (tf!("выбрано: {}", "{} selected", pt: "{} selecionados", es: "{} seleccionados", n), vec![]),
        Sel::One { path, dir, size, time } => {
            let name = path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
            let mut d = vec![super::type_text(&name, *dir)];
            if !dir {
                d.push(super::size_text(*size));
            }
            if *time != 0 {
                d.push(tf!("Изменён: {}", "Modified: {}", pt: "Modificado: {}", es: "Modificado: {}", ui::friendly_date(*time)));
            }
            (name, d)
        }
    });
    ui::text(dc, &title, RECT { left: m, top: 0, right: x.left - sc(4), bottom: sc(HEAD) }, pal().text, DT_LEFT);
    if HOT.get() {
        ui::fill(dc, x, pal().hover, sc(8));
    }
    SelectObject(dc, f_glyph);
    ui::text(dc, "\u{E711}", x, if HOT.get() { pal().text } else { pal().dim }, DT_CENTER);
    SelectObject(dc, f_txt);
    let b = body(cw, ch);
    let one = SEL.with_borrow(|s| matches!(s, Sel::One { .. }));
    let mid = (b.top + b.bottom) / 2;
    let line = |i: i32| RECT {
        left: b.left,
        top: mid + sc(22) * i - sc(11),
        right: b.right,
        bottom: mid + sc(22) * i + sc(11),
    };
    match VIEW.get() {
        View::Picture(p) => draw_picture(dc, p, b),
        View::Loading => {
            ui::text(dc, t!("Загрузка…", "Loading…", pt: "Carregando…", es: "Cargando…"), line(0), pal().dim, DT_CENTER)
        }
        View::Blocked => {
            ui::text(
                dc,
                t!("Файл из интернета", "This file came from the internet", pt: "Este arquivo veio da internet", es: "Este archivo viene de internet"),
                line(0),
                pal().text,
                DT_CENTER,
            );
            ui::text(
                dc,
                t!("Нажмите для просмотра", "Click to preview it", pt: "Clique para visualizar", es: "Haz clic para verlo"),
                line(1),
                pal().accent,
                DT_CENTER,
            );
        }
        View::Nothing => {
            let s = if one {
                t!("Просмотр недоступен", "No preview available", pt: "Sem visualização disponível", es: "Vista previa no disponible")
            } else {
                t!("Выберите файл для просмотра", "Select a file to preview", pt: "Selecione um arquivo para visualizar", es: "Selecciona un archivo para verlo")
            };
            ui::text(dc, s, line(0), pal().dim, DT_CENTER);
        }
        View::Text | View::Handler => {} // their own windows
    }
    for (i, d) in details.iter().enumerate() {
        let y = ch - sc(FOOT) + sc(10) + sc(22) * i as i32;
        ui::text(dc, d, RECT { left: m, top: y, right: cw - m, bottom: y + sc(22) }, pal().dim, DT_LEFT);
    }
    SelectObject(dc, of);
    for f in [f_txt, f_name, f_glyph] {
        DeleteObject(f);
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(h, &mut cr);
    match m {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let wdc = BeginPaint(h, &mut ps);
            let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cr.right.max(1), cr.bottom.max(1)));
            let old = SelectObject(dc, bmp);
            draw(dc, cr.right, cr.bottom);
            BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
            EndPaint(h, &ps);
        }
        WM_ERASEBKGND => return 1,
        WM_SIZE => {
            let b = body(cr.right, cr.bottom);
            let (bw, bh) = (b.right - b.left, b.bottom - b.top);
            for c in [EDIT.get(), HOST.get()].into_iter().filter(|&c| c != 0) {
                MoveWindow(c as HWND, b.left, b.top, bw, bh, 1);
            }
            if VIEW.get() == View::Handler {
                send(Job::Size(bw, bh));
            }
            InvalidateRect(h, ptr::null(), 0);
        }
        // the read-only text box asks for its colours with this one
        WM_CTLCOLORSTATIC => {
            SetTextColor(wp as HDC, pal().text);
            SetBkColor(wp as HDC, pal().bg);
            let old = EDIT_BG.replace(CreateSolidBrush(pal().bg) as isize);
            if old != 0 {
                DeleteObject(old as _);
            }
            return EDIT_BG.get();
        }
        WM_SETCURSOR if wp == h as usize => {
            let mut p: POINT = std::mem::zeroed();
            GetCursorPos(&mut p);
            ScreenToClient(h, &mut p);
            let hand = VIEW.get() == View::Blocked && inside(&body_now(), p.x, p.y);
            SetCursor(LoadCursorW(
                ptr::null_mut(),
                if p.x < sc(GRIP) {
                    IDC_SIZEWE
                } else if hand {
                    IDC_HAND
                } else {
                    IDC_ARROW
                },
            ));
            return 1;
        }
        WM_MOUSEMOVE => {
            if GetCapture() == h {
                // the left edge follows the pointer; the right one stays
                WIDTH.set(((cr.right - x) * 96 / sc(96)).clamp(MIN_W, 4000));
                relayout(GetParent(h));
            }
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut t);
            let hot = inside(&x_rect(cr.right), x, y);
            if HOT.replace(hot) != hot {
                InvalidateRect(h, &x_rect(cr.right), 0);
            }
        }
        WM_LEAVE => {
            HOT.set(false);
            InvalidateRect(h, &x_rect(cr.right), 0);
        }
        WM_LBUTTONDOWN if x < sc(GRIP) => {
            SetCapture(h);
        }
        WM_LBUTTONUP if GetCapture() == h => {
            ReleaseCapture();
            let f = config("preview-pane-width");
            let _ = f.parent().map(fs::create_dir_all);
            let _ = fs::write(f, WIDTH.get().to_string());
        }
        WM_LBUTTONUP if inside(&x_rect(cr.right), x, y) => {
            HOT.set(false);
            toggle(GetParent(h));
        }
        WM_LBUTTONUP if VIEW.get() == View::Blocked && inside(&body_now(), x, y) => ask(true, true),
        WM_LOADED => loaded(h, wp, *Box::from_raw(lp as *mut Loaded)),
        WM_HANDLED => handled(h, wp, lp != 0),
        WM_TIMER if wp == HANDLER_TIMER => {
            KillTimer(h, HANDLER_TIMER);
            if VIEW.get() == View::Loading {
                // stuck: that thread and its window are left behind, the next file gets new ones
                HANDLERS.take();
                HOST.set(0);
                ask(true, false);
            }
        }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Native association stress probe. RX_ASSOC_COM=1 initializes each worker as MTA.
    #[test]
    #[ignore]
    fn native_association_stress() {
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
        let com = std::env::var_os("RX_ASSOC_COM").is_some();
        let start = std::sync::Arc::new(std::sync::Barrier::new(12));
        let threads: Vec<_> = (0..12)
            .map(|_| {
                let start = start.clone();
                std::thread::spawn(move || {
                    let init = if com { unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() } } else { false };
                    start.wait();
                    let mut found = 0;
                    for _ in 0..500 {
                        found += usize::from(handler_of(Path::new("example.txt")).is_some());
                    }
                    if init {
                        unsafe { CoUninitialize() };
                    }
                    found
                })
            })
            .collect();
        let found: usize = threads.into_iter().map(|t| t.join().unwrap()).sum();
        println!("COM initialized: {com}; successful queries: {found}/6000");
    }

    #[test]
    fn the_list_keeps_its_room() {
        assert_eq!(fit(360, 1000, 240, 360), 360);
        assert_eq!(fit(900, 1000, 240, 360), 640); // a wide pane gives way
        assert_eq!(fit(100, 1000, 240, 360), 240);
        assert_eq!(fit(360, 599, 240, 360), 0); // no room for both
    }

    #[test]
    fn pictures_shrink_to_fit_and_never_grow() {
        let r = RECT { left: 10, top: 10, right: 110, bottom: 210 };
        let c = |w, h| {
            let t = centered(w, h, r);
            (t.left, t.top, t.right, t.bottom)
        };
        assert_eq!(c(200, 100), (10, 85, 110, 135));
        assert_eq!(c(50, 50), (35, 85, 85, 135));
    }

    #[test]
    fn text_files_and_the_rest() {
        assert_eq!(as_text(b"a\nb\r\nc").as_deref(), Some("a\r\nb\r\nc"));
        assert_eq!(as_text("\u{feff}olá".as_bytes()).as_deref(), Some("olá"));
        assert_eq!(as_text(&"olá".as_bytes()[..3]).as_deref(), Some("ol")); // cut inside a letter
        assert_eq!(as_text(b"ol\xe1 mundo").as_deref(), Some("olá mundo"));
        assert_eq!(as_text(&[0xFF, 0xFE, b'h', 0, b'i', 0]).as_deref(), Some("hi"));
        assert_eq!(as_text(b"PK\x03\x04\x00\x00"), None);
        assert_eq!(as_text(b""), None);
    }

    #[test]
    fn downloads_wait_for_a_click() {
        let f = std::env::temp_dir().join(format!("rx-wait-{}.txt", std::process::id()));
        fs::write(&f, "x").unwrap();
        fs::write(format!("{}:Zone.Identifier", f.display()), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        let mut a = Ask { id: 0, to: 0, path: f.clone(), dir: false, px: 64, allow: false, handler: true };
        let id = GUID::from_u128(0x8895b1c6_b41f_4c1c_a562_0d564250836f);
        assert!(matches!(load_with(&a, |_| Some(id)), Loaded::Blocked));
        assert!(matches!(load_with(&a, |_| None), Loaded::Text(_)));
        a.allow = true;
        assert!(matches!(load_with(&a, |_| Some(id)), Loaded::Handler(got) if got == id));
        let _ = fs::remove_file(f);
    }

    /// Runs the real preview of RX_PREVIEW_FILE and saves what the pane draws to RX_PREVIEW_OUT (a .bmp). The windows are
    /// off the screen and fully transparent. By hand: it needs the type's handler installed.
    #[test]
    #[ignore]
    fn the_real_preview() {
        let (file, out) =
            (PathBuf::from(std::env::var_os("RX_PREVIEW_FILE").unwrap()), std::env::var("RX_PREVIEW_OUT").unwrap());
        unsafe {
            crate::sh::init();
            ui::gdiplus_start();
            let inst = GetModuleHandleW(ptr::null());
            let top = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                crate::w("STATIC").as_ptr(),
                ptr::null(),
                WS_POPUP | WS_CLIPCHILDREN,
                -20000,
                -20000,
                500,
                700,
                ptr::null_mut(),
                ptr::null_mut(),
                inst,
                ptr::null(),
            );
            SetLayeredWindowAttributes(top, 0, 0, LWA_ALPHA);
            init(top);
            ShowWindow(top, SW_SHOWNOACTIVATE);
            OPEN.set(true);
            place(0, 0, 500, 700);
            let m = fs::metadata(&file).unwrap();
            SEL.set(Sel::One {
                path: file,
                dir: false,
                size: m.len(),
                time: std::os::windows::fs::MetadataExt::last_write_time(&m),
            });
            ask(true, true);
            let (t0, mut done) = (Instant::now(), None);
            while t0.elapsed() < Duration::from_secs(40)
                && done.is_none_or(|d: Instant| d.elapsed() < Duration::from_secs(4))
            {
                let mut m: MSG = std::mem::zeroed();
                while PeekMessageW(&mut m, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&m);
                }
                if VIEW.get() != View::Loading && done.is_none() {
                    done = Some(Instant::now());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            println!("{:?} after {:?}", VIEW.get(), done.map(|d| d - t0));
            let scr = GetDC(ptr::null_mut());
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader = BITMAPINFOHEADER {
                biSize: 40,
                biWidth: 500,
                biHeight: -700,
                biPlanes: 1,
                biBitCount: 32,
                ..std::mem::zeroed()
            };
            let mut bits = ptr::null_mut();
            let (dc, bmp) =
                (CreateCompatibleDC(scr), CreateDIBSection(scr, &bi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0));
            SelectObject(dc, bmp);
            windows_sys::Win32::Storage::Xps::PrintWindow(top, dc, 2); // PW_RENDERFULLCONTENT
            GdiFlush();
            let mut f = b"BM".to_vec();
            f.extend((54u32 + 500 * 700 * 4).to_le_bytes());
            f.extend([0; 4]);
            f.extend(54u32.to_le_bytes());
            f.extend(std::slice::from_raw_parts(&bi.bmiHeader as *const _ as *const u8, 40));
            f.extend(std::slice::from_raw_parts(bits as *const u8, 500 * 700 * 4));
            fs::write(out, f).unwrap();
            assert_ne!(VIEW.get(), View::Loading);
            let handler = VIEW.get() == View::Handler;
            drop(hold()); // the handler lets go of the file
            assert!(!handler || VIEW.get() == View::Nothing);
            DestroyWindow(top);
        }
    }
}
