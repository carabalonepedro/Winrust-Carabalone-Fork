//! Motion: windows rise and fade in, button hover fades. All off when Windows' "animation effects" is off.
use crate::gui::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;

use winrust_common::motion;

thread_local! {
    static OPENING: RefCell<HashMap<isize, (Instant, i32, i32)>> = RefCell::new(HashMap::new()); // start, final x, y
    static HOVER: RefCell<HashMap<isize, (f32, f32, Instant)>> = RefCell::new(HashMap::new()); // level, target, last step
}

pub use winrust_common::motion::{enabled, enter as ease};

/// Colour between two COLORREFs.
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    (0..3).fold(0, |c, i| {
        let (x, y) = (((a >> (8 * i)) & 255) as f32, ((b >> (8 * i)) & 255) as f32);
        c | (((x + (y - x) * t).round() as u32) << (8 * i))
    })
}

fn alpha(h: HWND, a: u8) {
    unsafe { SetLayeredWindowAttributes(h, 0, a, LWA_ALPHA) };
}

/// WM_TIMER ids of the two animations; `tick` takes them in the window's procedure.
const OPEN: usize = 0xA11;
const OVER: usize = 0xA12;
/// The caption buttons are fading.
pub const CAPTION: usize = 0xA13;

/// Handles this module's frames; false = the timer is someone else's.
pub fn tick(h: HWND, id: usize) -> bool {
    match id {
        OPEN => unsafe { open_step(h) },
        OVER => unsafe { hover_step(h) },
        CAPTION => crate::theme::redraw_head(h),
        _ => return false,
    }
    true
}

unsafe fn open_step(h: HWND) {
    let Some((start, x, y)) = OPENING.with_borrow(|m| m.get(&(h as isize)).copied()) else { return };
    let t = ease(start.elapsed().as_secs_f32() * 1000.0 / motion::MEDIUM);
    alpha(h, (t * 255.0) as u8);
    unsafe {
        SetWindowPos(
            h,
            std::ptr::null_mut(),
            x,
            y + ((1.0 - t) * px(12) as f32) as i32,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        if t >= 1.0 {
            // video and caret draw faster on a plain window
            SetWindowLongPtrW(h, GWL_EXSTYLE, GetWindowLongPtrW(h, GWL_EXSTYLE) & !(WS_EX_LAYERED as isize));
            RedrawWindow_(h);
            OPENING.with_borrow_mut(|m| m.remove(&(h as isize)));
        } else {
            motion::frame(h, OPEN);
        }
    }
}

#[allow(non_snake_case)]
unsafe fn RedrawWindow_(h: HWND) {
    use windows_sys::Win32::Graphics::Gdi::*;
    unsafe {
        RedrawWindow(
            h,
            std::ptr::null(),
            std::ptr::null_mut(),
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_FRAME,
        )
    };
}

/// Call just before the window is shown.
pub fn open(h: HWND) {
    if !enabled() {
        return;
    }
    let mut r: RECT = unsafe { std::mem::zeroed() };
    unsafe {
        GetWindowRect(h, &mut r);
        SetWindowLongPtrW(h, GWL_EXSTYLE, GetWindowLongPtrW(h, GWL_EXSTYLE) | WS_EX_LAYERED as isize);
    }
    alpha(h, 0);
    OPENING.with_borrow_mut(|m| m.insert(h as isize, (Instant::now(), r.left, r.top)));
    motion::frame(h, OPEN);
}

unsafe fn hover_step(h: HWND) {
    let done = HOVER.with_borrow_mut(|m| {
        let Some(v) = m.get_mut(&(h as isize)) else { return true };
        let dt = v.2.elapsed().as_secs_f32() * 1000.0;
        v.2 = Instant::now();
        v.0 = motion::step(v.0, v.1, dt, motion::TOUCH, motion::RELEASE);
        v.0 == v.1
    });
    unsafe {
        windows_sys::Win32::Graphics::Gdi::InvalidateRect(h, std::ptr::null(), 0);
        if !done {
            motion::frame(h, OVER);
        }
    }
}

/// The hover level 0..1 of a control, moving towards `hot`.
pub fn hover(h: HWND, hot: bool) -> f32 {
    let target = if hot { 1.0 } else { 0.0 };
    if !enabled() {
        return target;
    }
    let (level, start) = HOVER.with_borrow_mut(|m| {
        let v = m.entry(h as isize).or_insert((0.0, 0.0, Instant::now()));
        let start = v.1 != target;
        if start {
            v.1 = target;
            v.2 = Instant::now();
        }
        (v.0, start)
    });
    if start {
        motion::frame(h, OVER);
    }
    level
}
