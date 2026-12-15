//! OpenBot's Dynamic Island, seen from outside so the notch can make room for it.
//!
//! OpenBot (an Electron app) shows agent activity in a floating pill at the top of each screen. Its window is a fixed,
//! click-through canvas larger than the pill, so the window's rectangle says nothing about the pill; the page's
//! accessibility tree does. The pill is the element whose class has `openbot-dynamic-island` (and `dynamic-island-idle`
//! while nothing happens); what it shows is the box around its descendants.
//!
//! A thread asks UI Automation a few times a second while OpenBot runs, every two seconds while it does not, and wakes
//! the island when the pill moves, grows or changes state. Read only: nothing is sent to OpenBot.
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
        UI::Accessibility::{
            CUIAutomation, IUIAutomation, IUIAutomationElement, TreeScope_Descendants, UIA_BoundingRectanglePropertyId,
        },
    },
    core::BSTR,
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    },
    UI::WindowsAndMessaging::*,
};

/// The pill as it is on screen now, in screen pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Peer {
    pub hwnd: isize,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    /// Nothing is happening in it: only OpenBot's logo and greeting.
    pub idle: bool,
}

impl Peer {
    pub fn contains(&self, x: i32, y: i32, margin: i32) -> bool {
        x >= self.left - margin && x < self.right + margin && y >= self.top - margin && y < self.bottom + margin
    }
}

static PEER: Mutex<Option<Peer>> = Mutex::new(None);
static STARTED: AtomicBool = AtomicBool::new(false);
pub(crate) const WM_PEER: u32 = WM_APP + 42; // to the island: the pill changed

pub(crate) fn peer() -> Option<Peer> {
    *PEER.lock().unwrap()
}

/// Starts watching, once; `notify` is the island's window.
pub(crate) fn start(notify: isize) {
    if STARTED.swap(true, Relaxed) {
        return;
    }
    let _ = std::thread::Builder::new().name("openbot-island".into()).spawn(move || run(notify));
}

fn run(notify: isize) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(ua) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) else { return };
        let mut pill: Option<(isize, IUIAutomationElement)> = None;
        let mut window: isize = 0;
        let mut since_search = u32::MAX;
        loop {
            // the window is looked for again every two seconds while none is known, and whenever it goes away
            if window == 0 || IsWindow(window as _) == 0 || IsWindowVisible(window as _) == 0 {
                window = 0;
                pill = None;
                if since_search >= 13 {
                    window = find_window();
                    since_search = 0;
                }
                since_search += 1;
            }
            let now = if window != 0 { read(&ua, window, &mut pill) } else { None };
            let changed = {
                let mut p = PEER.lock().unwrap();
                let c = *p != now;
                *p = now;
                c
            };
            if changed {
                PostMessageW(notify as _, WM_PEER, 0, 0);
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
}

/// OpenBot's island window: a visible, topmost tool window of OpenBot.exe touching the top of the primary screen and
/// narrower than it (the main window can also be at the top, but is not a tool window).
unsafe fn find_window() -> isize {
    unsafe extern "system" fn each(h: windows_sys::Win32::Foundation::HWND, out: isize) -> i32 {
        unsafe {
            let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            if IsWindowVisible(h) == 0 || ex & WS_EX_TOPMOST == 0 || ex & WS_EX_TOOLWINDOW == 0 {
                return 1;
            }
            let mut r = std::mem::zeroed();
            GetWindowRect(h, &mut r);
            // it has one on every screen; the primary one starts at 0, 0
            let (mid, width) = ((r.left + r.right) / 2, GetSystemMetrics(SM_CXSCREEN));
            if r.top != 0 || mid < 0 || mid >= width || r.right - r.left >= width || r.bottom - r.top > 400 {
                return 1;
            }
            let mut class = [0u16; 32];
            let n = GetClassNameW(h, class.as_mut_ptr(), 32) as usize;
            if String::from_utf16_lossy(&class[..n]) != "Chrome_WidgetWin_1" || !is_openbot(h) {
                return 1;
            }
            *(out as *mut isize) = h as isize;
            0
        }
    }
    let mut found: isize = 0;
    unsafe { EnumWindows(Some(each), &mut found as *mut isize as isize) };
    found
}

unsafe fn is_openbot(h: windows_sys::Win32::Foundation::HWND) -> bool {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, &mut pid) };
    let p = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if p.is_null() {
        return false;
    }
    let mut buf = [0u16; 520];
    let mut n = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut n) } != 0;
    unsafe { CloseHandle(p) };
    ok && String::from_utf16_lossy(&buf[..n as usize]).to_lowercase().ends_with(r"\openbot.exe")
}

unsafe fn read(ua: &IUIAutomation, window: isize, pill: &mut Option<(isize, IUIAutomationElement)>) -> Option<Peer> {
    if pill.as_ref().is_none_or(|(w, _)| *w != window) {
        *pill = unsafe { find_pill(ua, window) }.map(|e| (window, e));
    }
    let (_, e) = pill.as_ref()?;
    let class = unsafe { e.CurrentClassName() }.ok().map(|c| c.to_string());
    let Some(class) = class.filter(|c| c.contains("openbot-dynamic-island")) else {
        *pill = None; // the page was rebuilt: look for it again next time
        return None;
    };
    // the box around what it shows; the element itself spans its whole hit area
    let mut b: Option<RECT> = None;
    // all the boxes come in one question; asking each element was a round trip to OpenBot for every one of them
    if let Ok(cond) = unsafe { ua.CreateTrueCondition() }
        && let Ok(want) = unsafe { ua.CreateCacheRequest() }
        && unsafe { want.AddProperty(UIA_BoundingRectanglePropertyId) }.is_ok()
        && let Ok(all) = unsafe { e.FindAllBuildCache(TreeScope_Descendants, &cond, &want) }
    {
        for i in 0..unsafe { all.Length() }.unwrap_or(0) {
            let Ok(r) = (unsafe { all.GetElement(i).and_then(|c| c.CachedBoundingRectangle()) }) else { continue };
            if r.right <= r.left || r.bottom <= r.top {
                continue;
            }
            b = Some(b.map_or(r, |u| RECT {
                left: u.left.min(r.left),
                top: u.top.min(r.top),
                right: u.right.max(r.right),
                bottom: u.bottom.max(r.bottom),
            }));
        }
    }
    let r =
        b.or_else(|| unsafe { e.CurrentBoundingRectangle() }.ok()).filter(|r| r.right > r.left && r.bottom > r.top)?;
    Some(Peer {
        hwnd: window,
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
        idle: class.contains("dynamic-island-idle"),
    })
}

/// Chrome builds the page's accessibility tree on the first question, which can come back empty: the next poll asks again.
unsafe fn find_pill(ua: &IUIAutomation, window: isize) -> Option<IUIAutomationElement> {
    unsafe {
        let root = ua.ElementFromHandle(HWND(window as _)).ok()?;
        let all = root.FindAll(TreeScope_Descendants, &ua.CreateTrueCondition().ok()?).ok()?;
        (0..all.Length().ok()?).filter_map(|i| all.GetElement(i).ok()).find(|e| {
            e.CurrentClassName()
                .ok()
                .is_some_and(|c: BSTR| c.to_string().split_whitespace().any(|w| w == "openbot-dynamic-island"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against a running OpenBot: `cargo test -p topbar reads_the_running_openbot -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn reads_the_running_openbot() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let ua = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap();
            let w = find_window();
            assert_ne!(w, 0, "no OpenBot island window");
            let mut pill = None;
            let mut seen = None;
            for _ in 0..10 {
                seen = read(&ua, w, &mut pill);
                if seen.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            println!("{seen:?}");
            assert!(seen.is_some());
        }
    }
}
