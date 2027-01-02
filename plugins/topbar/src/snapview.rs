//! Translucent DWM-rounded snap preview overlay while dragging a resizable window to an edge or corner (#784, #1129).
#![allow(unsafe_op_in_unsafe_fn)]
use crate::winkeys::{Slot, slot_rect};
use std::{
    cell::Cell,
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{
        Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute},
        Gdi::*,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};

const ALPHA: u8 = 115;
const EDGE: i32 = 4;
const CORNER: i32 = 96;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SnapTarget {
    Maximize,
    Slot(Slot),
}

/// Which edge or corner snap target `pt` hits on monitor `m`, if any.
pub(crate) fn hit_target(pt: (i32, i32), m: [i32; 4]) -> Option<SnapTarget> {
    let (x, y) = pt;
    let at_left = x <= m[0] + EDGE;
    let at_right = x >= m[2] - 1 - EDGE;
    let at_top = y <= m[1] + EDGE;
    let near_top = y <= m[1] + CORNER;
    let near_bot = y >= m[3] - CORNER;
    if at_left {
        if near_top {
            Some(SnapTarget::Slot(Slot::TopLeft))
        } else if near_bot {
            Some(SnapTarget::Slot(Slot::BottomLeft))
        } else {
            Some(SnapTarget::Slot(Slot::Left))
        }
    } else if at_right {
        if near_top {
            Some(SnapTarget::Slot(Slot::TopRight))
        } else if near_bot {
            Some(SnapTarget::Slot(Slot::BottomRight))
        } else {
            Some(SnapTarget::Slot(Slot::Right))
        }
    } else if at_top {
        Some(SnapTarget::Maximize)
    } else {
        None
    }
}

pub(crate) fn target_rect(target: SnapTarget, work: [i32; 4]) -> [i32; 4] {
    match target {
        SnapTarget::Maximize => work,
        SnapTarget::Slot(s) => slot_rect(s, work),
    }
}

thread_local! {
    static WND: Cell<HWND> = const { Cell::new(null_mut()) };
    static SHOWN: Cell<Option<(isize, [i32; 4])>> = const { Cell::new(None) };
    static DRAGGING: Cell<HWND> = const { Cell::new(null_mut()) };
}

unsafe fn ensure_window() -> HWND {
    let p = WND.get();
    if !p.is_null() && IsWindow(p) != 0 {
        return p;
    }
    let cls = crate::wide("winrust_snap_preview");
    let hi = GetModuleHandleW(null());
    RegisterClassW(&WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(proc_),
        hInstance: hi,
        lpszClassName: cls.as_ptr(),
        ..zeroed()
    });
    let p = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
        cls.as_ptr(),
        null(),
        WS_POPUP,
        0,
        0,
        0,
        0,
        null_mut(),
        null_mut(),
        hi,
        null(),
    );
    if !p.is_null() {
        SetLayeredWindowAttributes(p, 0, ALPHA, LWA_ALPHA);
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            p,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &round as *const _ as *const _,
            size_of::<i32>() as u32,
        );
        WND.set(p);
    }
    p
}

unsafe extern "system" fn proc_(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_PAINT {
        let mut ps: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(h, &mut ps);
        let mut cr: RECT = zeroed();
        GetClientRect(h, &mut cr);
        let p = crate::pal();
        let fill_c = crate::mix(p.bg, p.accent, 0.35);
        let br = CreateSolidBrush(fill_c);
        FillRect(dc, &cr, br);
        DeleteObject(br);
        let border = CreateSolidBrush(p.accent);
        FrameRect(dc, &cr, border);
        DeleteObject(border);
        EndPaint(h, &ps);
        return 0;
    }
    DefWindowProcW(h, msg, wp, lp)
}

pub(crate) unsafe fn start_drag(w: HWND) {
    if !w.is_null() && GetWindowLongW(w, GWL_STYLE) as u32 & WS_THICKFRAME != 0 {
        DRAGGING.set(w);
    } else {
        DRAGGING.set(null_mut());
    }
}

pub(crate) unsafe fn end_drag() {
    DRAGGING.set(null_mut());
    hide();
}

pub(crate) unsafe fn hide() {
    if SHOWN.replace(None).is_some() {
        let p = WND.get();
        if !p.is_null() && IsWindow(p) != 0 {
            ShowWindow(p, SW_HIDE);
        }
    }
}

/// Called periodically while dragging a window: shows or hides the translucent snap preview under `w`.
/// Returns `false` when the dragged window no longer exists so the caller can stop its 60 Hz timer.
pub(crate) unsafe fn tick() -> bool {
    let w = DRAGGING.get();
    if w.is_null() || IsWindow(w) == 0 {
        end_drag();
        return false;
    }
    if IsZoomed(w) != 0 {
        hide();
        return true;
    }
    let mut pt: POINT = zeroed();
    if GetCursorPos(&mut pt) == 0 {
        hide();
        return true;
    }
    let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) == 0 {
        hide();
        return true;
    }
    let m = [mi.rcMonitor.left, mi.rcMonitor.top, mi.rcMonitor.right, mi.rcMonitor.bottom];
    let work = [mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom];
    let Some(target) = hit_target((pt.x, pt.y), m) else {
        hide();
        return true;
    };
    let r = target_rect(target, work);
    let inset = crate::sc(6);
    let box_r = [r[0] + inset, r[1] + inset, r[2] - inset, r[3] - inset];
    if SHOWN.get() == Some((w as isize, box_r)) {
        return true;
    }
    let p = ensure_window();
    if p.is_null() {
        return true;
    }
    let top = GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0;
    let after = if top { HWND_TOPMOST } else { w };
    SetWindowPos(
        p,
        after,
        box_r[0],
        box_r[1],
        (box_r[2] - box_r[0]).max(1),
        (box_r[3] - box_r[1]).max(1),
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    InvalidateRect(p, null(), 0);
    SHOWN.set(Some((w as isize, box_r)));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_and_corner_hit_targets() {
        let m = [0, 0, 1920, 1080];
        assert_eq!(hit_target((0, 540), m), Some(SnapTarget::Slot(Slot::Left)));
        assert_eq!(hit_target((1919, 540), m), Some(SnapTarget::Slot(Slot::Right)));
        assert_eq!(hit_target((0, 20), m), Some(SnapTarget::Slot(Slot::TopLeft)));
        assert_eq!(hit_target((1919, 1050), m), Some(SnapTarget::Slot(Slot::BottomRight)));
        assert_eq!(hit_target((960, 0), m), Some(SnapTarget::Maximize));
        assert_eq!(hit_target((960, 540), m), None);
    }
}
