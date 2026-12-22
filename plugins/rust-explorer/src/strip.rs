//! The second pane coming and going, and the strip above each pane while both are on the screen: whose folder it is, which
//! one the keyboard and the toolbar act on, and the buttons that send the selection to the other one.
#![allow(unsafe_op_in_unsafe_fn)]
use super::{
    commands::Context,
    panes::{FIRST, SECOND, per_pane},
    ui::{fill, font, pal, sc, text, ui_face},
    *,
};
use std::cell::Cell;
use windows_sys::Win32::{
    Graphics::Gdi::*,
    UI::Input::KeyboardAndMouse::{GetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
};

const HEIGHT: i32 = 40;
const MIN_BOTH: i32 = 540; // below it the second pane waits for a wider window
const WM_LEAVE: u32 = 0x02A3; // WM_MOUSELEAVE

per_pane! {
    static WND: Cell<isize> = Cell::new(0);
    static HOT: Cell<Option<Command>> = Cell::new(None);
    /// How the list was last left: showing it again in each layout would undo the WM_SETREDRAW of an animation.
    static SHOWN: Cell<bool> = Cell::new(true);
}

fn list_of(pane: usize) -> HWND {
    let _at = panes::enter(pane);
    ST.with_borrow(|st| st.list)
}

/// F3: opens the second pane, or closes it; its tabs are kept for the next time.
pub unsafe fn toggle(h: HWND) {
    let opening = !panes::is_open();
    if opening {
        register();
        for pane in [FIRST, SECOND] {
            let _at = panes::enter(pane);
            if WND.get() == 0 {
                create(h);
            }
        }
        let dir = {
            let _at = panes::enter(FIRST);
            // the first page and the drives are not worth having twice: a folder to put things in
            Some(heading()).filter(|d| !is_pc(d) && !d.as_os_str().is_empty())
        }
        .unwrap_or_else(|| env::var_os("USERPROFILE").unwrap_or_else(|| r"C:\".into()).into());
        panes::set_open(true);
        relayout(h);
        let _at = panes::enter(SECOND);
        if ST.with_borrow(|st| st.list.is_null()) {
            second_list(h, dir);
            relayout(h);
        } else if cur_dir().as_os_str().is_empty() {
            load(h, dir); // it was closed before its first folder came
        } else {
            reload(h); // it was not looked after while it was closed
        }
    } else {
        {
            let _at = panes::enter(SECOND);
            if cur_dir().as_os_str().is_empty() {
                listing::forget(h);
            } else {
                give_up(h);
            }
            GEN.clear(); // the threads need not go on counting its folders
        }
        panes::set_open(false);
        relayout(h);
    }
}

/// F6.
pub unsafe fn cross() {
    if panes::both_shown() {
        SetFocus(list_of(panes::other()));
    }
}

unsafe fn relayout(h: HWND) {
    let mut r = RECT::default();
    GetClientRect(h, &mut r);
    ui::layout_children(r.right, r.bottom);
    InvalidateRect(h, ptr::null(), 0);
}

unsafe fn second_list(h: HWND, dir: PathBuf) {
    home::create(h);
    let list = list::create(h, LVS_REPORT | LVS_OWNERDATA);
    let (tab, edit) = {
        let _at = panes::enter(FIRST);
        ST.with_borrow(|st| (st.tab, st.edit))
    };
    ST.with_borrow_mut(|st| {
        (st.list, st.tab, st.edit) = (list, tab, edit);
        st.tabs = vec![dir.clone()];
    });
    window::browser_list(list, edit);
    let _ = sh::register_drop(list as _, h as isize);
    load(h, dir);
}

/// The second pane's width in the `avail` px the panes share; 0: only the first is shown.
pub fn second_width(avail: i32) -> i32 {
    if panes::is_open() && avail >= sc(MIN_BOTH) { avail / 2 } else { 0 }
}

/// The strips' height above the lists.
pub fn height() -> i32 {
    if panes::both_shown() { sc(HEIGHT) } else { 0 }
}

/// The pane the code is in was laid out at `x`, `width` px wide: its strip, and for the second one whether it shows.
pub unsafe fn place(x: i32, y: i32, width: i32) {
    let on = panes::both_shown();
    let strip = WND.get() as HWND;
    if !strip.is_null() {
        ShowWindow(strip, if on { SW_SHOWNA } else { SW_HIDE });
        if on {
            MoveWindow(strip, x, y, width, sc(HEIGHT), 1);
        }
    }
    let list = ST.with(|c| c.try_borrow().map_or(ptr::null_mut(), |st| st.list));
    if panes::now() == FIRST || list.is_null() {
        return;
    }
    if SHOWN.replace(on) != on {
        ShowWindow(list, if on { SW_SHOWNA } else { SW_HIDE });
    }
    let page = on && here() == Place::Home && !ui::searching();
    if page != (IsWindowVisible(home::window()) != 0) {
        ShowWindow(home::window(), if page { SW_SHOWNA } else { SW_HIDE });
    }
    if !on {
        let had = panes::of(GetFocus()) == Some(SECOND);
        front(GetParent(list), FIRST);
        if had {
            SetFocus(list_of(FIRST));
        }
    }
}

/// The keyboard went to a list of `pane`.
pub unsafe fn front(h: HWND, pane: usize) {
    if panes::focus(pane) {
        // later: the list that got the focus may be in the middle of something
        PostMessageW(h, ui::WM_UI, ui::PANE_FRONT, 0);
    }
}

/// The folder, the selection or the focus of a pane changed.
pub unsafe fn dirty() {
    if panes::both_shown() {
        for _at in panes::each() {
            InvalidateRect(WND.get() as HWND, ptr::null(), 0);
        }
    }
}

unsafe fn register() {
    let class = w("RxStrip");
    // a second time changes nothing
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: GetModuleHandleW(ptr::null()),
        lpszClassName: class.as_ptr(),
        hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
        ..Default::default()
    });
}

unsafe fn create(h: HWND) {
    let strip = CreateWindowExW(
        0,
        w("RxStrip").as_ptr(),
        ptr::null(),
        WS_CHILD | WS_CLIPSIBLINGS,
        0,
        0,
        0,
        0,
        h,
        ptr::null_mut(),
        GetModuleHandleW(ptr::null()),
        ptr::null(),
    );
    panes::adopt(strip);
    WND.set(strip as isize);
}

/// The buttons of the strip, from the right.
fn buttons(width: i32) -> Vec<(Command, RECT)> {
    let mut right = width - sc(8);
    let mut v = vec![];
    let mut add = |c, w: i32| {
        v.push((c, RECT { left: right - sc(w), top: sc(6), right, bottom: sc(HEIGHT - 6) }));
        right -= sc(w + 4);
    };
    if panes::now() == SECOND {
        add(Command::DualPane, 28); // closes it
    }
    add(Command::MoveAcross, 84);
    add(Command::CopyAcross, 84);
    v
}

fn hit(width: i32, lp: LPARAM) -> Option<Command> {
    let (x, y) = (lp as i16 as i32, (lp >> 16) as i16 as i32);
    let on = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    buttons(width).into_iter().find(|(_, r)| on(r)).map(|b| b.0)
}

unsafe fn paint(h: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let wdc = BeginPaint(h, &mut ps);
    let snap = ST.with(|c| c.try_borrow().ok().map(|st| label(&st.dir)));
    if let Some(name) = snap {
        let mut r = RECT::default();
        GetClientRect(h, &mut r);
        let at = Context::now(any_selected());
        let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, r.right.max(1), r.bottom.max(1)));
        let old = SelectObject(dc, bmp);
        SetBkMode(dc, TRANSPARENT as i32);
        let (p, front) = (pal(), panes::focused());
        let (bold, plain) = (font(15, if front { 600 } else { 400 }, ui_face()), font(14, 400, ui_face()));
        let small = font(11, 400, winrust_common::style::icon_face());
        fill(dc, r, p.bg, 0);
        let line = sc(if front { 2 } else { 1 });
        fill(dc, RECT { top: r.bottom - line, ..r }, if front { p.accent } else { p.line }, 0);
        let mut room = r.right;
        for (c, b) in buttons(r.right) {
            room = b.left;
            let on = c.allowed(&at);
            if on && HOT.get() == Some(c) {
                fill(dc, b, p.hover, sc(8));
            }
            let close = c == Command::DualPane;
            SelectObject(dc, (if close { small } else { plain }) as HFONT);
            text(dc, if close { "\u{E711}" } else { c.look().1 }, b, if on { p.text } else { ui::off() }, DT_CENTER);
        }
        SelectObject(dc, bold as HFONT);
        let title = RECT { left: sc(20), right: room - sc(8), ..r };
        text(dc, &name, title, if front { p.text } else { p.dim }, DT_LEFT);
        BitBlt(wdc, 0, 0, r.right, r.bottom, dc, 0, 0, SRCCOPY);
        SelectObject(dc, old);
        for f in [bold, plain, small] {
            DeleteObject(f as HGDIOBJ);
        }
        DeleteObject(bmp);
        DeleteDC(dc);
    }
    EndPaint(h, &ps);
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _at = panes::enter_of(h);
    let width = || {
        let mut r = RECT::default();
        GetClientRect(h, &mut r);
        r.right
    };
    match m {
        WM_PAINT => paint(h),
        WM_ERASEBKGND => return 1,
        WM_SIZE => _ = InvalidateRect(h, ptr::null(), 0),
        WM_MOUSEMOVE => {
            let hot = hit(width(), lp);
            if HOT.replace(hot) != hot {
                InvalidateRect(h, ptr::null(), 0);
            }
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut t);
        }
        WM_LEAVE => {
            HOT.set(None);
            InvalidateRect(h, ptr::null(), 0);
        }
        // the command is the focused pane's: this one from now on
        WM_LBUTTONDOWN => {
            SetFocus(ST.with_borrow(|st| st.list));
            if let Some(c) = hit(width(), lp) {
                commands::post(GetParent(h), c);
            }
        }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_second_pane_waits_for_a_wider_window() {
        assert_eq!(second_width(2000), 0, "closed");
        panes::set_open(true);
        assert_eq!((second_width(sc(MIN_BOTH) - 1), second_width(sc(MIN_BOTH))), (0, sc(MIN_BOTH) / 2));
    }

    #[test]
    fn only_the_second_strip_closes_and_buttons_do_not_overlap() {
        let of = |pane| {
            let _at = panes::enter(pane);
            buttons(sc(400))
        };
        let names = |v: &[(Command, RECT)]| v.iter().map(|b| b.0).collect::<Vec<_>>();
        assert_eq!(names(&of(FIRST)), [Command::MoveAcross, Command::CopyAcross]);
        let second = of(SECOND);
        assert_eq!(names(&second), [Command::DualPane, Command::MoveAcross, Command::CopyAcross]);
        assert!(second.windows(2).all(|w| w[1].1.right < w[0].1.left));
        let (x, y) = (second[1].1.left + 1, second[1].1.top + 1);
        let _at = panes::enter(SECOND);
        assert_eq!(hit(sc(400), (y << 16 | x) as LPARAM), Some(Command::MoveAcross));
        assert_eq!(hit(sc(400), 1), None);
    }
}
