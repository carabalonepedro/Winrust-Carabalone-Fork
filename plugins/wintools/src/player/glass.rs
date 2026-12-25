//! The bar and the column over a film. The picture covers the whole window and lies on top of the controls, which are
//! as real as ever: they are drawn into memory instead of on the window, and the graphics card lays that drawing over the
//! picture as glass (`video::Pane`). The pointer falls through the picture to them. So the film never moves or shrinks, and
//! coming and going costs this thread nothing.
use super::*;
use std::collections::HashSet;
use std::sync::Arc;
use windows_sys::Win32::System::SystemServices::MK_LBUTTON;

/// A memory bitmap for the part `at` of the window.
struct Sheet {
    at: RECT,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *const u8,
}

impl Sheet {
    fn new(at: RECT) -> Option<Sheet> {
        let (cx, cy) = (at.right - at.left, at.bottom - at.top);
        if cx <= 0 || cy <= 0 {
            return None;
        }
        unsafe {
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: cx,
                biHeight: -cy,
                biPlanes: 1,
                biBitCount: 32,
                ..std::mem::zeroed()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(std::ptr::null_mut(), &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                return None;
            }
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let old = SelectObject(dc, bmp);
            Some(Sheet { at, dc, bmp, old, bits: bits.cast() })
        }
    }

    /// Draws with the window's point (x, y) as the origin, nothing outside `cx` x `cy`.
    fn draw(&self, (x, y): (i32, i32), (cx, cy): (i32, i32), f: impl FnOnce(HDC)) {
        unsafe {
            let was = SaveDC(self.dc);
            SetViewportOrgEx(self.dc, x - self.at.left, y - self.at.top, std::ptr::null_mut());
            IntersectClipRect(self.dc, 0, 0, cx, cy);
            f(self.dc);
            RestoreDC(self.dc, was);
        }
    }

    fn pixels(&self) -> Vec<u8> {
        let n = (self.at.right - self.at.left) as usize * (self.at.bottom - self.at.top) as usize * 4;
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts(self.bits, n).to_vec()
        }
    }
}

impl Drop for Sheet {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

thread_local! {
    static OVER: Cell<bool> = const { Cell::new(false) };
    static SHEETS: RefCell<[Option<Rc<Sheet>>; 2]> = const { RefCell::new([None, None]) };
    static GROUND: Cell<[bool; 2]> = const { Cell::new([false; 2]) }; // to be drawn whole
    static STALE: RefCell<HashSet<isize>> = RefCell::default(); // controls to be drawn again
    static TURN: Cell<u32> = const { Cell::new(0) };
}

/// A film is shown and the panels lie over it. Else (sound alone, nothing open) they are ordinary parts of the window.
pub fn over() -> bool {
    OVER.get()
}

/// Every control but the picture and the disc reports here when it has to be drawn.
pub fn watch(h: HWND) {
    unsafe extern "system" fn each(c: HWND, h: LPARAM) -> i32 {
        if unsafe { GetParent(c) } == h as HWND && c != ctl_h(0) && c != item(DISC) {
            unsafe { SetWindowSubclass(c, Some(control_proc), 9, 0) };
        }
        1
    }
    unsafe { EnumChildWindows(h, Some(each), h as isize) };
}

/// Lays the picture on top of the controls, or takes it away from there.
pub fn cover(on: bool) {
    OVER.set(on);
    let after = if on { HWND_TOP } else { HWND_BOTTOM };
    unsafe { SetWindowPos(ctl_h(0), after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    show_if(ctl_h(0), on);
    show_if(item(DISC), !on);
}

/// Where the panels stand. One that is closed keeps its last drawing while it leaves.
pub fn place(h: HWND, bar: RECT, side: Option<RECT>) {
    SHEETS.with_borrow_mut(|s| {
        for (s, at) in s.iter_mut().zip([Some(bar), side]) {
            let Some(at) = at else { continue };
            let same = |r: &RECT| (r.left, r.top, r.right, r.bottom) == (at.left, at.top, at.right, at.bottom);
            if !s.as_ref().is_some_and(|s| same(&s.at)) {
                *s = Sheet::new(at).map(Rc::new);
            }
        }
    });
    ground(h, true);
    show(h);
}

/// The panels come or go, by what the player wants now.
pub fn show(h: HWND) {
    let out = [AWAKE.get(), AWAKE.get() && COLUMN.get() != Column::Hidden];
    if out[0] {
        publish(h); // what comes in is up to date
    }
    if let Some(v) = player() {
        v.show_panes(out);
    }
}

/// The ground of the bar, and of the column if `both`, is drawn again with everything on it.
pub fn ground(h: HWND, both: bool) {
    if over() {
        GROUND.set([true, both || GROUND.get()[1]]);
        motion::frame(h, GLASS);
    }
}

fn stale(c: HWND) {
    let new = STALE.with_borrow_mut(|s| s.insert(c as isize));
    // asleep, nobody sees it: `show` catches up
    if new && AWAKE.get() {
        motion::frame(unsafe { GetParent(c) }, GLASS);
    }
}

/// Draws what has changed and hands it to the picture.
pub fn publish(h: HWND) {
    if !over() || !AWAKE.get() {
        return;
    }
    let Some(v) = player() else { return };
    let whole = GROUND.take();
    let old = STALE.take();
    let sheets = SHEETS.with_borrow(Clone::clone);
    let open = [true, COLUMN.get() != Column::Hidden];
    let mut left = [false; 2];
    for (i, s) in sheets.iter().enumerate() {
        let Some(s) = s.as_ref() else { continue };
        if !open[i] {
            left[i] = whole[i];
            continue;
        }
        if whole[i] {
            let (right, bottom) = client(h);
            s.draw((0, 0), (right, bottom), |dc| theme::ground(h, dc, RECT { left: 0, top: 0, right, bottom }));
        }
        let mut drawn = whole[i];
        let mut c = unsafe { GetWindow(h, GW_CHILD) };
        while !c.is_null() {
            if (whole[i] || old.contains(&(c as isize)))
                && c != ctl_h(0)
                && unsafe { GetWindowLongPtrW(c, GWL_STYLE) } as u32 & WS_VISIBLE != 0
            {
                drawn |= print(h, s, c);
            }
            c = unsafe { GetWindow(c, GW_HWNDNEXT) };
        }
        if drawn {
            TURN.set(TURN.get().wrapping_add(1));
            let head = if FULL.get().is_some() { 0 } else { theme::head(h) };
            let r = s.at;
            let at = [r.left, r.top - head, r.right - r.left, r.bottom - r.top];
            let px = Arc::new(s.pixels());
            v.pane(i, video::Pane { at, ground: style::pal().bg, px, turn: TURN.get() });
        }
    }
    GROUND.set(left);
}

/// The control as it looks now; false if it is not on this sheet.
fn print(h: HWND, s: &Sheet, c: HWND) -> bool {
    let mut r: RECT = unsafe { std::mem::zeroed() };
    unsafe {
        GetWindowRect(c, &mut r);
        MapWindowPoints(std::ptr::null_mut(), h, (&mut r as *mut RECT).cast(), 2);
    }
    let mut both: RECT = unsafe { std::mem::zeroed() };
    if unsafe { IntersectRect(&mut both, &r, &s.at) } == 0 {
        return false;
    }
    // a list has its scroll bar beside the client area
    let bars = unsafe { GetWindowLongPtrW(c, GWL_STYLE) } as u32 & WS_VSCROLL != 0;
    let (msg, what) = if bars {
        (WM_PRINT, PRF_CLIENT | PRF_NONCLIENT | PRF_ERASEBKGND)
    } else {
        (WM_PRINTCLIENT, PRF_CLIENT | PRF_ERASEBKGND)
    };
    s.draw((r.left, r.top), (r.right - r.left, r.bottom - r.top), |dc| {
        send(c, msg, dc as usize, what as isize);
    });
    true
}

unsafe extern "system" fn control_proc(c: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    if msg == WM_MOUSEMOVE {
        mouse_moved(unsafe { GetParent(c) }, c, lp);
    }
    if !over() {
        return unsafe { DefSubclassProc(c, msg, wp, lp) };
    }
    if msg == WM_PAINT {
        unsafe { ValidateRect(c, std::ptr::null()) };
        stale(c);
        return 0;
    }
    let r = unsafe { DefSubclassProc(c, msg, wp, lp) };
    // Windows' controls draw some changes at once, without a WM_PAINT
    let at_once = match msg {
        WM_MOUSEMOVE => wp as u32 & MK_LBUTTON != 0,
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_MOUSEWHEEL | WM_VSCROLL | WM_KEYDOWN | WM_KEYUP
        | WM_SETFOCUS | WM_KILLFOCUS | WM_ENABLE | WM_SETTEXT | WM_CAPTURECHANGED | BM_SETSTATE | LB_SETCURSEL
        | LB_SETTOPINDEX | LB_RESETCONTENT => true,
        _ => false,
    };
    if at_once {
        stale(c);
    }
    r
}
