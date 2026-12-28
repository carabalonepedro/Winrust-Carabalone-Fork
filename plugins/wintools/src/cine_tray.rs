//! Cine by the clock, while it downloads without its window. The window is only hidden: the icon belongs to it.
use crate::gui::*;
use std::sync::OnceLock;
use windows_sys::Win32::UI::Shell::*;

/// The icon is clicked: how, stands in the last parameter.
pub const CLICK: u32 = WM_APP + 2;
/// Cine was started once more: this window is to come back.
pub const SHOW: u32 = WM_APP + 3;
pub const CLASS: &str = "wintools-cine";
/// On a window that is hidden behind its icon.
const MARK: &str = "cine-tray";

fn data(h: HWND) -> NOTIFYICONDATAW {
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    (d.cbSize, d.hWnd, d.uID) = (size_of::<NOTIFYICONDATAW>() as u32, h, 1);
    d
}

/// As much of `s` as fits, with the zero at its end.
fn fill(to: &mut [u16], s: &str) {
    let mut n = 0;
    for c in s.chars() {
        let mut b = [0; 2];
        let c = c.encode_utf16(&mut b);
        if n + c.len() >= to.len() {
            break;
        }
        to[n..n + c.len()].copy_from_slice(c);
        n += c.len();
    }
    to[n] = 0;
}

/// False: there is nobody who shows icons.
pub fn put(h: HWND, tip: &str) -> bool {
    let mut d = data(h);
    (d.uFlags, d.uCallbackMessage) = (NIF_ICON | NIF_MESSAGE | NIF_TIP, CLICK);
    fill(&mut d.szTip, tip);
    unsafe {
        let own = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
        let (x, y) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        d.hIcon = LoadImageW(own, 9 as *const u16, IMAGE_ICON, x, y, LR_SHARED) as _;
        Shell_NotifyIconW(NIM_ADD, &d) != 0
    }
}

pub fn tip(h: HWND, tip: &str) {
    let mut d = data(h);
    d.uFlags = NIF_TIP;
    fill(&mut d.szTip, tip);
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
}

/// A few words beside it.
pub fn say(h: HWND, title: &str, text: &str) {
    let mut d = data(h);
    (d.uFlags, d.dwInfoFlags) = (NIF_INFO, NIIF_INFO | NIIF_NOSOUND);
    fill(&mut d.szInfoTitle, title);
    fill(&mut d.szInfo, text);
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
}

pub fn take(h: HWND) {
    unsafe { Shell_NotifyIconW(NIM_DELETE, &data(h)) };
}

/// The bar was started anew and knows no icons.
pub fn anew() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w("TaskbarCreated").as_ptr()) })
}

pub fn mark(h: HWND, on: bool) {
    let name = w(MARK);
    unsafe {
        if on {
            SetPropW(h, name.as_ptr(), 1 as _);
        } else {
            RemovePropW(h, name.as_ptr());
        }
    }
}

/// The windows of Cine but for `h`.
fn windows(h: HWND) -> Vec<HWND> {
    let class = w(CLASS);
    let (mut all, mut at) = (vec![], std::ptr::null_mut());
    loop {
        at = unsafe { FindWindowExW(std::ptr::null_mut(), at, class.as_ptr(), std::ptr::null()) };
        if at.is_null() {
            return all;
        }
        if at != h {
            all.push(at);
        }
    }
}

/// Another one is there, which takes the downloads over.
pub fn others(h: HWND) -> bool {
    !windows(h).is_empty()
}

/// Brings the one that is there already to the front: only one of them can have the downloads. One that is about to end
/// is neither seen nor marked.
pub fn wake() -> bool {
    let name = w(MARK);
    let stays = |h: &HWND| unsafe { IsWindowVisible(*h) != 0 || !GetPropW(*h, name.as_ptr()).is_null() };
    let Some(h) = windows(std::ptr::null_mut()).into_iter().find(stays) else { return false };
    unsafe {
        let mut p = 0;
        GetWindowThreadProcessId(h, &mut p);
        AllowSetForegroundWindow(p);
        PostMessageW(h, SHOW, 0, 0) != 0
    }
}

/// Lets one of these be chosen at the pointer; 0: none.
pub fn menu(h: HWND, items: &[Item]) -> usize {
    let m = popup(items);
    crate::theme::menu_bg(m);
    unsafe {
        let mut at = POINT { x: 0, y: 0 };
        GetCursorPos(&mut at);
        // else it stays when one clicks elsewhere
        SetForegroundWindow(h);
        let n = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_BOTTOMALIGN, at.x, at.y, 0, h, std::ptr::null());
        PostMessageW(h, WM_NULL, 0, 0);
        DestroyMenu(m);
        n as usize
    }
}

#[test]
fn a_long_text_ends_with_a_zero() {
    let mut b = [9; 5];
    fill(&mut b, "abcdef");
    assert_eq!(b, [97, 98, 99, 100, 0]);
    fill(&mut b, "abc😀");
    assert_eq!(b[..4], [97, 98, 99, 0], "a sign is not cut in two");
}
