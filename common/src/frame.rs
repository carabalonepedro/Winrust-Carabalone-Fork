//! Windows without a title bar of their own: the content reaches the top edge and draws the three buttons itself. Windows
//! still moves, resizes and snaps the window (the maximize button answers as Windows' own, so its snap menu shows).
//! Call `proc` first in the window procedure, `child_hit` in the WM_NCHITTEST of every child that reaches the top edge.
#![allow(clippy::missing_safety_doc, unsafe_op_in_unsafe_fn)]
use crate::motion;
use std::{
    cell::Cell,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
        Input::KeyboardAndMouse::{TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent},
        WindowsAndMessaging::*,
    },
};

pub const BTN_W: i32 = 46; // 96-dpi px
const IDS: [u32; 3] = [HTMINBUTTON, HTMAXBUTTON, HTCLOSE];

#[derive(Clone, Copy)]
struct State {
    win: isize,
    hot: u32,
    down: u32,
    fade: [f32; 3],
    at: u64,
}
thread_local! { static S: Cell<State> = const { Cell::new(State { win: 0, hot: 0, down: 0, fade: [0.0; 3], at: 0 }) }; }

thread_local! {
    /// The window keeps its size: no maximize button, nothing to pull at the top edge. Set before the window is made.
    pub static FIXED: Cell<bool> = const { Cell::new(false) };
}

fn set(f: impl Fn(&mut State)) {
    let mut s = S.get();
    f(&mut s);
    S.set(s);
}

fn sc(h: HWND, v: i32) -> i32 {
    let d = unsafe { GetDpiForWindow(h) }.max(96) as i32;
    (v * d + 48) / 96
}

unsafe fn edge(h: HWND) -> i32 {
    let d = GetDpiForWindow(h).max(96);
    GetSystemMetricsForDpi(SM_CYSIZEFRAME, d) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, d)
}

/// Makes Windows ask again how much of the window is frame. Once, after the window exists.
pub unsafe fn init(h: HWND) {
    SetWindowPos(h, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
}

unsafe fn button_at(h: HWND, x: i32, y: i32, cap: i32) -> u32 {
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(h, &mut r);
    let i = (r.right - x - 1).div_euclid(sc(h, BTN_W));
    if y < 0 || y >= cap || !(0..3).contains(&i) {
        return 0;
    }
    if FIXED.get() {
        return [HTCLOSE, HTMINBUTTON, 0][i as usize];
    }
    IDS[2 - i as usize]
}

/// The top-level window's messages. `cap`: height of the strip that moves the window; `bar`: the window that paints the buttons.
pub unsafe fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM, cap: i32, bar: HWND) -> Option<LRESULT> {
    match m {
        WM_NCCALCSIZE if wp != 0 => {
            let r = &mut *(lp as *mut RECT);
            let top = r.top;
            DefWindowProcW(h, m, wp, lp);
            r.top = top + if IsZoomed(h) != 0 { edge(h) } else { 0 }; // maximized, the frame lies outside the screen
            Some(0)
        }
        WM_NCHITTEST => {
            let def = DefWindowProcW(h, m, wp, lp);
            if def != HTCLIENT as isize {
                return Some(def);
            }
            let mut p = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
            ScreenToClient(h, &mut p);
            let b = button_at(h, p.x, p.y, cap);
            let grip = sc(h, 6);
            Some(if IsZoomed(h) == 0 && !FIXED.get() && p.y < grip && (b == 0 || p.y < 2) {
                let mut r: RECT = std::mem::zeroed();
                GetClientRect(h, &mut r);
                (if p.x < grip {
                    HTTOPLEFT
                } else if p.x >= r.right - grip {
                    HTTOPRIGHT
                } else {
                    HTTOP
                }) as isize
            } else if b != 0 {
                b as isize
            } else if p.y < cap {
                HTCAPTION as isize
            } else {
                def
            })
        }
        WM_NCMOUSEMOVE => {
            let hot = if IDS.contains(&(wp as u32)) { wp as u32 } else { 0 };
            let s = S.get();
            if s.hot != hot || s.win != h as isize {
                set(|s| {
                    (s.win, s.hot) = (h as isize, hot);
                    if s.down != hot {
                        s.down = 0;
                    }
                });
                let mut t = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: h,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut t);
                InvalidateRect(bar, null(), 0);
            }
            None
        }
        WM_NCMOUSELEAVE => {
            set(|s| (s.hot, s.down) = (0, 0));
            InvalidateRect(bar, null(), 0);
            None
        }
        // answered here: Windows' own handling would draw the buttons of twenty years ago
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if IDS.contains(&(wp as u32)) => {
            set(|s| s.down = wp as u32);
            InvalidateRect(bar, null(), 0);
            Some(0)
        }
        WM_NCLBUTTONUP if IDS.contains(&(wp as u32)) => {
            let down = S.get().down;
            set(|s| s.down = 0);
            InvalidateRect(bar, null(), 0);
            if down == wp as u32 {
                let cmd = match down {
                    HTMINBUTTON => SC_MINIMIZE,
                    HTCLOSE => SC_CLOSE,
                    _ if IsZoomed(h) != 0 => SC_RESTORE,
                    _ => SC_MAXIMIZE,
                };
                PostMessageW(h, WM_SYSCOMMAND, cmd as usize, 0);
            }
            Some(0)
        }
        _ => None,
    }
}

/// A new page comes in: what `dc` shows in `r` is laid over `bg` 12 px lower and fades up. Call last, over a finished page opened at `t0`.
pub unsafe fn page_in(dc: HDC, r: RECT, bg: u32, t0: u64, drop: i32) {
    let t = motion::progress(t0, 0.0, motion::MEDIUM);
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if t >= 1.0 || w <= 0 || h <= 0 {
        return;
    }
    motion::BUSY.set(true);
    let k = motion::enter(t);
    let (layer, shot) = (CreateCompatibleDC(dc), CreateCompatibleBitmap(dc, w, h));
    let was = SelectObject(layer, shot);
    BitBlt(layer, 0, 0, w, h, dc, r.left, r.top, SRCCOPY);
    let b = CreateSolidBrush(bg);
    FillRect(dc, &r, b);
    DeleteObject(b);
    let dy = ((1.0 - k) * drop as f32) as i32;
    AlphaBlend(
        dc,
        r.left,
        r.top + dy,
        w,
        h - dy,
        layer,
        0,
        0,
        w,
        h - dy,
        BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: (k * 255.0) as u8, AlphaFormat: 0 },
    );
    SelectObject(layer, was);
    DeleteObject(shot);
    DeleteDC(layer);
}

/// Lays `bg` over what `dc` shows in `r`: `k` 0 hides it, 1 leaves it as it is.
pub unsafe fn veil(dc: HDC, r: RECT, bg: u32, k: f32) {
    if k >= 1.0 {
        return;
    }
    let (layer, dot) = (CreateCompatibleDC(dc), CreateCompatibleBitmap(dc, 1, 1));
    let was = SelectObject(layer, dot);
    SetPixelV(layer, 0, 0, bg);
    AlphaBlend(
        dc,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        layer,
        0,
        0,
        1,
        1,
        BLENDFUNCTION {
            BlendOp: 0,
            BlendFlags: 0,
            SourceConstantAlpha: ((1.0 - k.max(0.0)) * 255.0) as u8,
            AlphaFormat: 0,
        },
    );
    SelectObject(layer, was);
    DeleteObject(dot);
    DeleteDC(layer);
}

/// WM_NCHITTEST of a child at the top edge: passes the point on to the window where `free` (client px) says nothing is there.
pub unsafe fn child_hit(child: HWND, lp: LPARAM, cap: i32, free: impl Fn(i32, i32) -> bool) -> LRESULT {
    let h = GetAncestor(child, GA_ROOT);
    let at = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
    let (mut p, mut q) = (at, at);
    ScreenToClient(h, &mut p);
    ScreenToClient(child, &mut q);
    let grip = IsZoomed(h) == 0 && p.y < sc(h, 6);
    (if grip || button_at(h, p.x, p.y, cap) != 0 || (p.y < cap && free(q.x, q.y)) {
        HTTRANSPARENT
    } else {
        HTCLIENT as i32
    }) as isize
}

/// Draws the three buttons at the right end of a strip that ends at `right`; true: something is still fading, ask for a frame.
pub unsafe fn buttons(dc: HDC, h: HWND, right: i32, cap: i32, bg: u32) -> bool {
    buttons_in(dc, h, right, cap, bg, crate::style::pal(), &crate::style::tok())
}

/// The same in given colours, for a window whose light or dark look is not the chosen style's.
pub unsafe fn buttons_in(
    dc: HDC,
    h: HWND,
    right: i32,
    cap: i32,
    bg: u32,
    pal: &crate::style::Pal,
    tok: &crate::style::Tokens,
) -> bool {
    let (s0, now) = (S.get(), motion::now());
    let mut s = State { fade: if s0.win == h as isize { s0.fade } else { [0.0; 3] }, ..s0 };
    let dt = now.saturating_sub(s.at).min(50) as f32;
    let w = sc(h, BTN_W);
    let face: Vec<u16> = crate::style::icon_face().encode_utf16().chain([0]).collect();
    let f = CreateFontW(-sc(h, 10), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
    let old = SelectObject(dc, f);
    SetBkMode(dc, TRANSPARENT as i32);
    let mut busy = false;
    for (i, id) in IDS.into_iter().enumerate() {
        if FIXED.get() && id == HTMAXBUTTON {
            continue;
        }
        let on = s0.win == h as isize && s0.hot == id;
        let to = if on { 1.0 } else { 0.0 };
        s.fade[i] = motion::step(s.fade[i], to, dt, motion::TOUCH, motion::RELEASE);
        busy |= s.fade[i] != to;
        let t = motion::blade(s.fade[i]);
        let at = if FIXED.get() && id == HTMINBUTTON { 1 } else { 2 - i as i32 };
        let r = RECT { left: right - w * (at + 1), top: 0, right: right - w * at, bottom: cap };
        let (face, ink) = if id == HTCLOSE {
            (tok.bad, tok.on_bad)
        } else if on && s0.down == id {
            (pal.active, pal.text)
        } else {
            (pal.hover, pal.text)
        };
        if t > 0.01 {
            let b = CreateSolidBrush(mix(bg, face, t));
            FillRect(dc, &r, b);
            DeleteObject(b);
        }
        SetTextColor(dc, mix(pal.text, ink, t));
        let g = [match id {
            HTMINBUTTON => 0xE921u16,
            HTCLOSE => 0xE8BB,
            _ if IsZoomed(h) != 0 => 0xE923,
            _ => 0xE922,
        }];
        let mut r = r;
        DrawTextW(dc, g.as_ptr(), 1, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    }
    SelectObject(dc, old);
    DeleteObject(f);
    s.at = now;
    if s.win == h as isize || s.win == 0 {
        S.set(s);
    }
    busy
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    [0, 8, 16].into_iter().fold(0, |v, k| {
        let (x, y) = (((a >> k) & 255) as f32, ((b >> k) & 255) as f32);
        v | ((x + (y - x) * t).round() as u32) << k
    })
}
