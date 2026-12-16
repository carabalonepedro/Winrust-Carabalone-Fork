//! A press on a tray icon, on the bar or behind the arrow. The app hears of the click when the button comes up, as from
//! Explorer, and the left button can carry the icon to the other side.
use super::*;

struct Press {
    id: (HWND, u32, u32, u32),
    key: String,
    cell: i32, // where it lies: the click counts only when the button comes up there
    wnd: HWND, // has the mouse until then
    left: bool,
    from: POINT,
    on_bar: bool,
    ghost: HICON, // our own copy while it is carried: apps replace (and we destroy) animated icons at any time
}

thread_local! { static PRESS: RefCell<Option<Press>> = const { RefCell::new(None) }; }

/// What a carried icon would do if let go now.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Drop {
    None,
    ToBar,
    ToFlyout,
}

fn drop_for(on_bar: bool, over_bar: bool, over_arrow: bool, over_flyout: bool) -> Drop {
    match on_bar {
        true if over_flyout || over_arrow => Drop::ToFlyout,
        false if over_bar && !over_flyout => Drop::ToBar,
        _ => Drop::None,
    }
}

unsafe fn inside(w: HWND, p: POINT) -> bool {
    let mut r: RECT = zeroed();
    IsWindowVisible(w) != 0 && GetWindowRect(w, &mut r) != 0 && PtInRect(&r, p) != 0
}

unsafe fn target(on_bar: bool) -> Drop {
    let mut p: POINT = zeroed();
    GetCursorPos(&mut p);
    let bar = BAR.load(Relaxed) as HWND;
    let over_bar = inside(bar, p);
    let mut c = p;
    ScreenToClient(bar, &mut c);
    drop_for(on_bar, over_bar, over_bar && hit(bar, c.x, c.y) == TAPP, inside(TRAYFLY.get(), p))
}

/// The drop the flyout's text and the bar announce; None while nothing is carried.
pub(crate) fn carrying() -> Option<Drop> {
    PRESS.with_borrow(|p| p.as_ref().filter(|p| !p.ghost.is_null()).map(|p| p.on_bar)).map(|b| unsafe { target(b) })
}

pub(crate) fn pressed() -> bool {
    PRESS.with_borrow(|p| p.is_some())
}

/// The button went down on the icon at `index` of TAPPS.
pub(crate) unsafe fn down(wnd: HWND, index: usize, cell: i32, left: bool, on_bar: bool) {
    if pressed() {
        return; // the other button is already holding one
    }
    let press = TAPPS.with_borrow(|t| {
        t.get(index).map(|x| Press {
            id: (x.hwnd, x.uid, x.cb, x.ver),
            key: x.key.clone(),
            cell,
            wnd,
            left,
            from: POINT { x: 0, y: 0 },
            on_bar,
            ghost: null_mut(),
        })
    });
    if let Some(mut press) = press {
        GetCursorPos(&mut press.from);
        PRESS.set(Some(press));
        SetCapture(wnd);
    }
}

/// true while an icon is being carried.
pub(crate) unsafe fn moved() -> bool {
    let mut p: POINT = zeroed();
    GetCursorPos(&mut p);
    let (mut started, mut on_bar) = (false, false);
    let ghost = PRESS.with_borrow_mut(|d| {
        let d = d.as_mut().filter(|d| d.left)?;
        if d.ghost.is_null() && (p.x - d.from.x).abs().max((p.y - d.from.y).abs()) >= sc(5) {
            // looked up again: the icon may have changed since the press
            let now = TAPPS.with_borrow(|t| {
                t.iter().find(|x| x.hwnd == d.id.0 && x.uid == d.id.1).map(|x| CopyIcon(x.icon)).unwrap_or(null_mut())
            });
            d.ghost = if now.is_null() { CopyIcon(LoadIconW(null_mut(), IDI_APPLICATION)) } else { now };
            (started, on_bar) = (!d.ghost.is_null(), d.on_bar);
        }
        (!d.ghost.is_null()).then_some(d.ghost)
    });
    let Some(ghost) = ghost else { return false };
    SetCursor(ghost); // the icon itself travels under the hand
    if started && on_bar && IsWindowVisible(TRAYFLY.get()) == 0 {
        fly_open(false); // somewhere to drop it
    }
    for w in [TRAYFLY.get(), BAR.load(Relaxed) as HWND] {
        InvalidateRect(w, null(), 0);
    }
    true
}

/// The button came up over `cell`.
pub(crate) unsafe fn up(left: bool, cell: i32) {
    if PRESS.with_borrow(|p| p.as_ref().is_none_or(|p| p.left != left)) {
        return;
    }
    let drop = carrying();
    let Some(press) = PRESS.take() else { return };
    ReleaseCapture();
    match drop {
        Some(d) => {
            end(press.ghost);
            match d {
                Drop::ToBar => set_shown(&press.key, true),
                Drop::ToFlyout => set_shown(&press.key, false),
                Drop::None => {}
            }
            let fly = TRAYFLY.get();
            if press.on_bar && IsWindowVisible(fly) != 0 {
                // it was opened for the carrying, without the focus
                if d == Drop::ToFlyout {
                    SetForegroundWindow(fly);
                } else {
                    hide_tray_flyout(fly)
                }
            }
            fly_refresh();
        }
        None if cell == press.cell => {
            let mut pid = 0;
            GetWindowThreadProcessId(press.id.0, &mut pid);
            TRAY_MENU_OWNER.set(pid); // its menu taking the foreground leaves the flyout open
            tray_click(press.id, left);
        }
        None => {}
    }
}

/// The capture went elsewhere, or Escape.
pub(crate) unsafe fn cancel() -> bool {
    let Some(press) = PRESS.take() else { return false };
    if GetCapture() == press.wnd {
        ReleaseCapture();
    }
    if press.ghost.is_null() {
        return false;
    }
    end(press.ghost);
    fly_refresh();
    true
}

unsafe fn end(ghost: HICON) {
    SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
    DestroyIcon(ghost);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_is_dropped_only_on_the_other_side() {
        assert_eq!(drop_for(false, true, false, false), Drop::ToBar);
        assert_eq!(drop_for(false, true, true, false), Drop::ToBar);
        assert_eq!(drop_for(false, false, false, true), Drop::None);
        assert_eq!(drop_for(false, false, false, false), Drop::None);
        assert_eq!(drop_for(true, false, false, true), Drop::ToFlyout);
        assert_eq!(drop_for(true, true, true, false), Drop::ToFlyout);
        assert_eq!(drop_for(true, true, false, false), Drop::None);
    }
}
