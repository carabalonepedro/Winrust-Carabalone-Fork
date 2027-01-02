//! Window management shortcuts when Explorer is not running:
//! Win+Left/Right/Up/Down (halves, quarters, maximize, restore, minimize, multi-monitor wrap),
//! Win+M (minimize all), Win+Shift+M (restore minimized), Win+Home (minimize all except foreground).
#![allow(unsafe_op_in_unsafe_fn)]
use std::{
    cell::RefCell,
    collections::HashMap,
    mem::{size_of, zeroed},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::DwmGetWindowAttribute, Gdi::*},
    UI::WindowsAndMessaging::*,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Arrow {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Slot {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum State {
    Normal,
    Maximized,
    Snapped(Slot),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Step {
    Snap(Slot),
    SnapNext(Slot),
    Maximize,
    Restore,
    Minimize,
    Nothing,
}

pub(crate) fn is_portrait(work: [i32; 4]) -> bool {
    (work[3] - work[1]) > (work[2] - work[0])
}

pub(crate) fn step_for(state: State, key: Arrow, portrait: bool) -> Step {
    use {Arrow as A, Slot as S, Step::*};
    match (state, key) {
        (State::Normal | State::Maximized, A::Left) => Snap(if portrait { S::Top } else { S::Left }),
        (State::Normal | State::Maximized, A::Right) => Snap(if portrait { S::Bottom } else { S::Right }),
        (State::Normal, A::Up) => Maximize,
        (State::Normal, A::Down) => Minimize,
        (State::Maximized, A::Up) => Nothing,
        (State::Maximized, A::Down) => Restore,
        (State::Snapped(s), k) => match (s, k) {
            (S::Top, A::Up) => Maximize,
            (S::Top, A::Down) | (S::Bottom, A::Up) => Restore,
            (S::Top, A::Left) => Snap(S::TopLeft),
            (S::Top, A::Right) => Snap(S::TopRight),
            (S::Bottom, A::Down) => Minimize,
            (S::Bottom, A::Left) => Snap(S::BottomLeft),
            (S::Bottom, A::Right) => Snap(S::BottomRight),
            (S::Left, A::Left) => SnapNext(S::Right),
            (S::Left, A::Right) | (S::Right, A::Left) => Restore,
            (S::Left, A::Up) => Snap(S::TopLeft),
            (S::Left, A::Down) => Snap(S::BottomLeft),
            (S::Right, A::Right) => SnapNext(S::Left),
            (S::Right, A::Up) => Snap(S::TopRight),
            (S::Right, A::Down) => Snap(S::BottomRight),
            (S::TopLeft | S::TopRight, A::Up) if portrait => Snap(S::Top),
            (S::TopLeft | S::TopRight, A::Up) => Maximize,
            (S::TopLeft, A::Down) if portrait => Snap(S::BottomLeft),
            (S::BottomLeft, A::Up) if portrait => Snap(S::TopLeft),
            (S::TopLeft, A::Down) | (S::BottomLeft, A::Up) => Snap(S::Left),
            (S::TopRight, A::Down) if portrait => Snap(S::BottomRight),
            (S::BottomRight, A::Up) if portrait => Snap(S::TopRight),
            (S::TopRight, A::Down) | (S::BottomRight, A::Up) => Snap(S::Right),
            (S::BottomLeft | S::BottomRight, A::Down) if portrait => Snap(S::Bottom),
            (S::BottomLeft | S::BottomRight, A::Down) => Minimize,
            (S::TopLeft, A::Right) => Snap(S::TopRight),
            (S::TopRight, A::Left) => Snap(S::TopLeft),
            (S::BottomLeft, A::Right) => Snap(S::BottomRight),
            (S::BottomRight, A::Left) => Snap(S::BottomLeft),
            (S::TopLeft, A::Left) => SnapNext(S::TopRight),
            (S::TopRight, A::Right) => SnapNext(S::TopLeft),
            (S::BottomLeft, A::Left) => SnapNext(S::BottomRight),
            (S::BottomRight, A::Right) => SnapNext(S::BottomLeft),
        },
    }
}

pub(crate) fn slot_rect(slot: Slot, [l, t, r, b]: [i32; 4]) -> [i32; 4] {
    let (mx, my) = (l + (r - l) / 2, t + (b - t) / 2);
    match slot {
        Slot::Left => [l, t, mx, b],
        Slot::Right => [mx, t, r, b],
        Slot::Top => [l, t, r, my],
        Slot::Bottom => [l, my, r, b],
        Slot::TopLeft => [l, t, mx, my],
        Slot::TopRight => [mx, t, r, my],
        Slot::BottomLeft => [l, my, mx, b],
        Slot::BottomRight => [mx, my, r, b],
    }
}

thread_local! {
    /// Pre-snap normal rects by HWND so Restore (and dragging a snapped window away) gives back its original size.
    static SAVED: RefCell<HashMap<isize, (Slot, RECT)>> = RefCell::new(HashMap::new());
    /// Windows minimized by Win+M or Win+Home, restored on Win+Shift+M or second Win+Home.
    static MINIMIZED_ALL: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
    static HOME_HIDDEN: RefCell<(isize, Vec<isize>)> = const { RefCell::new((0, Vec::new())) };
}

unsafe fn visible_frame(w: HWND) -> RECT {
    let mut r: RECT = zeroed();
    if DwmGetWindowAttribute(w, 9, &mut r as *mut _ as *mut _, size_of::<RECT>() as u32) != 0 {
        GetWindowRect(w, &mut r);
    }
    r
}

/// Compensate for Windows 10/11 invisible resize borders so the visible frame lands flush on `target`.
pub(crate) unsafe fn place_visible(w: HWND, target: [i32; 4]) {
    let zoomed = IsZoomed(w) != 0;
    let (mut wr, fr) = (zeroed::<RECT>(), visible_frame(w));
    if GetWindowRect(w, &mut wr) == 0 {
        return;
    }
    let dl = (fr.left - wr.left).clamp(0, crate::sc(16));
    // Maximized windows include ~8 px of top border overhang; normal snapped windows have 0 top overhang.
    let dt = if zoomed { 0 } else { (fr.top - wr.top).clamp(0, crate::sc(16)) };
    let dr = (wr.right - fr.right).clamp(0, crate::sc(16));
    let db = (wr.bottom - fr.bottom).clamp(0, crate::sc(16));
    let x = target[0] - dl;
    let y = target[1] - dt;
    let width = (target[2] - target[0]) + dl + dr;
    let height = (target[3] - target[1]) + dt + db;
    if zoomed {
        ShowWindowAsync(w, SW_RESTORE);
    }
    SetWindowPos(w, null_mut(), x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
}

unsafe fn monitors_sorted() -> Vec<(HMONITOR, [i32; 4])> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> i32 {
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(m, &mut mi) != 0 {
            let w = mi.rcWork;
            (*(lp as *mut Vec<(HMONITOR, [i32; 4])>)).push((m, [w.left, w.top, w.right, w.bottom]));
        }
        1
    }
    let mut v: Vec<(HMONITOR, [i32; 4])> = Vec::new();
    EnumDisplayMonitors(null_mut(), null_mut(), Some(cb), &mut v as *mut _ as LPARAM);
    v.sort_by_key(|(_, w)| (w[0], w[1]));
    v
}

fn detect_slot(frame: [i32; 4], work: [i32; 4]) -> Option<Slot> {
    const ALL: [Slot; 8] = [
        Slot::Left,
        Slot::Right,
        Slot::Top,
        Slot::Bottom,
        Slot::TopLeft,
        Slot::TopRight,
        Slot::BottomLeft,
        Slot::BottomRight,
    ];
    ALL.into_iter().find(|&s| {
        let r = slot_rect(s, work);
        (0..4).all(|i| (frame[i] - r[i]).abs() <= 10)
    })
}

/// Record a snap (from mouse drag or Win+Arrow) so Restore and drag-away recover the original size.
pub(crate) unsafe fn note_snapped(w: HWND, slot: Slot, prev: Option<RECT>) {
    SAVED.with_borrow_mut(|m| {
        m.retain(|&h, _| IsWindow(h as HWND) != 0);
        let old = m.get(&(w as isize)).map(|(_, r)| *r).or(prev).unwrap_or_else(|| {
            if IsZoomed(w) != 0 {
                let mut wp: WINDOWPLACEMENT = zeroed();
                wp.length = size_of::<WINDOWPLACEMENT>() as u32;
                if GetWindowPlacement(w, &mut wp) != 0 {
                    return wp.rcNormalPosition;
                }
            }
            let mut r: RECT = zeroed();
            GetWindowRect(w, &mut r);
            r
        });
        m.insert(w as isize, (slot, old));
    });
}

/// If `w` was snapped, restore its pre-snap size when the user drags it away (#2974).
pub(crate) unsafe fn take_saved_size(w: HWND) -> Option<(i32, i32)> {
    SAVED.with_borrow_mut(|m| m.remove(&(w as isize)).map(|(_, r)| (r.right - r.left, r.bottom - r.top)))
}

pub(crate) unsafe fn win_arrow(key: Arrow) {
    let w = GetForegroundWindow();
    if w.is_null() || IsWindowVisible(w) == 0 || IsIconic(w) != 0 {
        return;
    }
    let style = GetWindowLongW(w, GWL_STYLE) as u32;
    if style & WS_THICKFRAME == 0 {
        return;
    }
    let mons = monitors_sorted();
    let mon = MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST);
    let Some(idx) = mons.iter().position(|(m, _)| *m == mon) else { return };
    let work = mons[idx].1;
    let fr = visible_frame(w);
    let state = if IsZoomed(w) != 0 {
        State::Maximized
    } else if let Some(slot) = detect_slot([fr.left, fr.top, fr.right, fr.bottom], work) {
        State::Snapped(slot)
    } else if let Some((slot, _)) = SAVED.with_borrow(|m| m.get(&(w as isize)).copied()) {
        State::Snapped(slot)
    } else {
        State::Normal
    };
    let mut prev: RECT = zeroed();
    GetWindowRect(w, &mut prev);
    match step_for(state, key, is_portrait(work)) {
        Step::Snap(slot) => {
            if state == State::Normal {
                note_snapped(w, slot, Some(prev));
            } else {
                note_snapped(w, slot, None);
            }
            place_visible(w, slot_rect(slot, work));
        }
        Step::SnapNext(slot) => {
            if mons.len() > 1 {
                let next = match key {
                    Arrow::Left => (idx + mons.len() - 1) % mons.len(),
                    _ => (idx + 1) % mons.len(),
                };
                note_snapped(w, slot, None);
                place_visible(w, slot_rect(slot, mons[next].1));
            }
        }
        Step::Maximize => {
            SAVED.with_borrow_mut(|m| m.remove(&(w as isize)));
            ShowWindowAsync(w, SW_MAXIMIZE);
        }
        Step::Restore => {
            if IsZoomed(w) != 0 {
                ShowWindowAsync(w, SW_RESTORE);
            } else if let Some((_, old)) = SAVED.with_borrow_mut(|m| m.remove(&(w as isize))) {
                let (ow, oh) = ((old.right - old.left).max(200), (old.bottom - old.top).max(150));
                let cx = work[0] + ((work[2] - work[0] - ow) / 2).max(0);
                let cy = work[1] + ((work[3] - work[1] - oh) / 2).max(0);
                SetWindowPos(w, null_mut(), cx, cy, ow, oh, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
            }
        }
        Step::Minimize => {
            ShowWindowAsync(w, SW_MINIMIZE);
        }
        Step::Nothing => {}
    }
}

/// Win+M: minimize every visible, resizable top-level window.
pub(crate) unsafe fn minimize_all() {
    let wins = crate::collect_app_windows();
    let mut list = Vec::new();
    for w in wins {
        if IsIconic(w) == 0 && (GetWindowLongW(w, GWL_STYLE) as u32 & WS_MINIMIZEBOX != 0) {
            ShowWindowAsync(w, SW_MINIMIZE);
            list.push(w as isize);
        }
    }
    if !list.is_empty() {
        MINIMIZED_ALL.set(list);
    }
}

/// Win+Shift+M: restore windows minimized by Win+M.
pub(crate) unsafe fn restore_minimized() {
    let list = MINIMIZED_ALL.take();
    for h in list.into_iter().rev() {
        let w = h as HWND;
        if IsWindow(w) != 0 && IsIconic(w) != 0 {
            ShowWindowAsync(w, SW_RESTORE);
        }
    }
}

/// Win+Home: toggle minimizing every other open window except the active one.
pub(crate) unsafe fn win_home() {
    let fg = GetForegroundWindow();
    if fg.is_null() {
        return;
    }
    let restore = HOME_HIDDEN.with_borrow_mut(|(owner, list)| {
        if *owner == fg as isize && !list.is_empty() {
            *owner = 0;
            Some(std::mem::take(list))
        } else {
            None
        }
    });
    if let Some(list) = restore {
        for h in list.into_iter().rev() {
            let w = h as HWND;
            if IsWindow(w) != 0 && IsIconic(w) != 0 {
                ShowWindowAsync(w, SW_RESTORE);
            }
        }
        crate::force_fg(fg);
        return;
    }
    let mut hidden = Vec::new();
    for w in crate::collect_app_windows() {
        if w != fg && IsIconic(w) == 0 && (GetWindowLongW(w, GWL_STYLE) as u32 & WS_MINIMIZEBOX != 0) {
            ShowWindowAsync(w, SW_MINIMIZE);
            hidden.push(w as isize);
        }
    }
    if !hidden.is_empty() {
        HOME_HIDDEN.set((fg as isize, hidden));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_arrows_follow_windows_11_state_machine() {
        assert_eq!(step_for(State::Normal, Arrow::Left, false), Step::Snap(Slot::Left));
        assert_eq!(step_for(State::Snapped(Slot::Left), Arrow::Up, false), Step::Snap(Slot::TopLeft));
        assert_eq!(step_for(State::Snapped(Slot::TopLeft), Arrow::Right, false), Step::Snap(Slot::TopRight));
        assert_eq!(step_for(State::Snapped(Slot::Left), Arrow::Left, false), Step::SnapNext(Slot::Right));
        assert_eq!(step_for(State::Snapped(Slot::Left), Arrow::Right, false), Step::Restore);
        assert_eq!(step_for(State::Maximized, Arrow::Down, false), Step::Restore);
        assert_eq!(step_for(State::Normal, Arrow::Down, false), Step::Minimize);
        assert_eq!(step_for(State::Normal, Arrow::Left, true), Step::Snap(Slot::Top));
    }

    #[test]
    fn slot_rects_partition_work_area() {
        let w = [0, 0, 1920, 1040];
        assert_eq!(slot_rect(Slot::Left, w), [0, 0, 960, 1040]);
        assert_eq!(slot_rect(Slot::BottomRight, w), [960, 520, 1920, 1040]);
    }
}
