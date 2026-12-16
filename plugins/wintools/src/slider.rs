//! A slider in the look of the other programs: it jumps to where it is clicked and follows the pointer. The parent gets
//! WM_HSCROLL like from Windows' own: SB_THUMBTRACK while it is dragged, SB_ENDSCROLL when it is let go.
use crate::{draw, gui::*};
use windows_sys::Win32::System::{LibraryLoader::GetModuleHandleW, SystemServices::MK_LBUTTON};
use winrust_common::style::pal;

/// Positions 0..=1000.
pub const FULL: i32 = 1000;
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
    ((x - knob / 2) * FULL / (width - knob).max(1)).clamp(0, FULL)
}

fn tell(h: HWND, code: i32) {
    unsafe { SendMessageW(GetParent(h), WM_HSCROLL, code as usize, h as isize) };
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pos = || unsafe { GetWindowLongPtrW(h, GWLP_USERDATA) } as i32;
    let put = |v: i32| unsafe {
        SetWindowLongPtrW(h, GWLP_USERDATA, v as isize);
        redraw(h);
    };
    let knob = px(14);
    match msg {
        GET => return pos() as isize,
        SET => put(wp as i32),
        WM_ERASEBKGND => return 1,
        WM_PAINT => draw::paint(h, |dc, r| {
            let p = pal();
            draw::fill(dc, &r, p.bg);
            let mid = r.bottom / 2;
            let x = (r.right - knob) * pos() / FULL;
            let bar = RECT { left: 0, top: mid - px(2), right: r.right, bottom: mid + px(2) };
            draw::gauge(dc, bar, (x + knob / 2) as f32 / r.right.max(1) as f32);
            let dot = RECT { left: x, top: mid - knob / 2, right: x + knob, bottom: mid - knob / 2 + knob };
            draw::round(dc, &dot, knob.min(draw::corner(8)), p.accent, None);
        }),
        WM_LBUTTONDOWN => {
            unsafe { SetCapture(h) };
            put(at(draw::point(lp).0, client(h).0, knob));
            tell(h, SB_THUMBTRACK);
        }
        WM_MOUSEMOVE if wp as u32 & MK_LBUTTON != 0 && unsafe { GetCapture() } == h => {
            put(at(draw::point(lp).0, client(h).0, knob));
            tell(h, SB_THUMBTRACK);
        }
        WM_LBUTTONUP if unsafe { GetCapture() } == h => {
            unsafe { ReleaseCapture() };
        }
        // also when another window takes the pointer away: the drag must end either way
        WM_CAPTURECHANGED => tell(h, SB_ENDSCROLL),
        WM_KEYDOWN if wp as u16 == VK_LEFT || wp as u16 == VK_RIGHT => {
            put((pos() + if wp as u16 == VK_LEFT { -20 } else { 20 }).clamp(0, FULL));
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
        assert_eq!(at(3, 10, 14), 0); // narrower than its knob
    }
}
