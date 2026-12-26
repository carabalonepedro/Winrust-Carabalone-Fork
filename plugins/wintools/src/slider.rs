//! A slider in the look of the other programs: it jumps to where it is clicked and follows the pointer. The parent gets
//! WM_HSCROLL like from Windows' own: SB_THUMBTRACK while it is dragged, SB_ENDSCROLL when it is let go.
//! `HOVER` (the pointer's x in the high word) and `AWAY` tell where the pointer is while nothing is dragged.
use crate::{anim, draw, gui::*};
use std::{cell::RefCell, collections::HashMap};
use windows_sys::Win32::Graphics::Gdi::HDC;
use windows_sys::Win32::System::{LibraryLoader::GetModuleHandleW, SystemServices::MK_LBUTTON};
use winrust_common::{motion, style::pal};

/// Positions 0..=FULL.
pub const FULL: i32 = 10_000;
pub const HOVER: u32 = 100;
pub const AWAY: u32 = 101;
/// The timer of a knob on its way.
const GLIDE: usize = 1;

struct State {
    pos: i32,
    hot: bool,
    /// The middle is a place of its own and is marked.
    middle: bool,
    slide: motion::Slide,
}
thread_local! {
    static STATES: RefCell<HashMap<isize, State>> = RefCell::default();
}
fn state<T>(h: HWND, f: impl FnOnce(&mut State) -> T) -> T {
    let new = || State { pos: 0, hot: false, middle: false, slide: motion::Slide::NEW };
    STATES.with_borrow_mut(|m| f(m.entry(h as isize).or_insert_with(new)))
}
const GET: u32 = WM_USER;
const SET: u32 = WM_USER + 1;

pub fn create(parent: HWND, id: usize) -> HWND {
    unsafe {
        let class = w("wr-slider");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: GetModuleHandleW(std::ptr::null()),
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_HAND),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
    }
    ctl(parent, "wr-slider", "", WS_TABSTOP, 0, id)
}

/// Marks the middle.
pub fn mark(h: HWND) {
    state(h, |s| s.middle = true);
}

pub fn get(h: HWND) -> i32 {
    send(h, GET, 0, 0) as i32
}

/// Ignored while the user drags it.
pub fn set(h: HWND, at: i32) {
    if unsafe { GetCapture() } != h && get(h) != at {
        send(h, SET, at.clamp(0, FULL) as usize, 0);
    }
}

/// The position under `x` in a slider `width` wide whose knob is `knob` wide.
pub fn at(x: i32, width: i32, knob: i32) -> i32 {
    ((x - knob / 2) as i64 * FULL as i64 / (width - knob).max(1) as i64).clamp(0, FULL as i64) as i32
}

fn tell(h: HWND, code: i32) {
    unsafe { SendMessageW(GetParent(h), WM_HSCROLL, code as usize, h as isize) };
}

fn hover(h: HWND, lp: LPARAM) {
    let x = draw::point(lp).0.clamp(0, client(h).0);
    unsafe { SendMessageW(GetParent(h), WM_HSCROLL, HOVER as usize | (x as usize) << 16, h as isize) };
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pos = || state(h, |s| s.pos);
    // a leap glides; the small steps of a drag or of the time playing are simply taken
    let put = |v: i32, leap: bool| {
        state(h, |s| {
            if !leap || (v - s.pos).abs() < FULL / 100 && !s.slide.moving() {
                s.slide = motion::Slide::NEW;
            }
            s.pos = v;
        });
        redraw(h);
    };
    let knob = px(14);
    match msg {
        GET => return pos() as isize,
        SET => put(wp as i32, true),
        WM_TIMER if wp == GLIDE => redraw(h),
        WM_NCDESTROY => {
            STATES.with_borrow_mut(|m| m.remove(&(h as isize)));
        }
        WM_ERASEBKGND => return 1,
        WM_PAINT | WM_PRINTCLIENT => {
            let show = |dc: HDC, r: RECT| {
            let p = pal();
            draw::fill(dc, &r, p.bg);
            let mid = r.bottom / 2;
            motion::BUSY.set(false);
            let (at, hot) = state(h, |s| (s.slide.to(s.pos as f32, motion::QUICK), s.hot));
            if motion::BUSY.get() {
                motion::frame(h, GLIDE);
            }
            let x = ((r.right - knob) as f32 * at / FULL as f32) as i32;
            if state(h, |s| s.middle) {
                let at = r.right / 2;
                draw::fill(dc, &RECT { left: at - 1, top: mid - px(6), right: at + 1, bottom: mid + px(6) }, p.dim);
            }
            let bar = RECT { left: 0, top: mid - px(2), right: r.right, bottom: mid + px(2) };
            draw::gauge(dc, bar, (x + knob / 2) as f32 / r.right.max(1) as f32);
            // smaller at rest, whole under the pointer
            let less = ((1.0 - anim::hover(h, hot)) * px(2) as f32).round() as i32;
            let dot = RECT {
                left: x + less,
                top: mid - knob / 2 + less,
                right: x + knob - less,
                bottom: mid - knob / 2 + knob - less,
            };
            draw::round(dc, &dot, (knob - 2 * less).min(draw::corner(8)), p.accent, None);
            };
            if msg == WM_PAINT {
                draw::paint(h, show);
            } else {
                let (right, bottom) = client(h);
                show(wp as HDC, RECT { left: 0, top: 0, right, bottom });
            }
        }
        WM_LBUTTONDOWN => {
            unsafe { SetCapture(h) };
            put(at(draw::point(lp).0, client(h).0, knob), msg == WM_LBUTTONDOWN);
            hover(h, lp);
            tell(h, SB_THUMBTRACK);
        }
        WM_MOUSEMOVE if wp as u32 & MK_LBUTTON != 0 && unsafe { GetCapture() } == h => {
            put(at(draw::point(lp).0, client(h).0, knob), msg == WM_LBUTTONDOWN);
            hover(h, lp);
            tell(h, SB_THUMBTRACK);
        }
        WM_MOUSEMOVE => {
            if !state(h, |s| std::mem::replace(&mut s.hot, true)) {
                draw::track_leave(h);
                redraw(h);
            }
            hover(h, lp);
        }
        0x02A3 /* WM_MOUSELEAVE */ => {
            state(h, |s| s.hot = false);
            redraw(h);
            tell(h, AWAY as i32);
        }
        WM_LBUTTONUP if unsafe { GetCapture() } == h => {
            unsafe { ReleaseCapture() };
        }
        // also when another window takes the pointer away: the drag must end either way
        WM_CAPTURECHANGED => tell(h, SB_ENDSCROLL),
        WM_KEYDOWN if wp as u16 == VK_LEFT || wp as u16 == VK_RIGHT => {
            put((pos() + if wp as u16 == VK_LEFT { -FULL / 50 } else { FULL / 50 }).clamp(0, FULL), true);
            tell(h, SB_ENDSCROLL);
        }
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_ends_are_reachable() {
        use super::{FULL, at};
        assert_eq!((at(-5, 200, 14), at(7, 200, 14), at(193, 200, 14), at(900, 200, 14)), (0, 0, FULL, FULL));
        assert_eq!(at(100, 200, 14), FULL / 2);
        assert_eq!(at(400_000, 800_000, 14), FULL / 2);
        assert_eq!(at(3, 10, 14), 0); // narrower than its knob
    }
}
