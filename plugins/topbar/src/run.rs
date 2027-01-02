//! topbar: run (split out of main.rs; shares its items through `super::*`).
use super::*;

static TILE_KEY_DOWN: AtomicBool = AtomicBool::new(false);
static WIN_DOWN: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0); // LWin 1, RWin 2, from every event the hook sees

/// The Win keys Windows still holds down although their release already went by.
fn stuck_win(seen: u8, system: u8) -> u8 {
    system & !seen
}

/// The Windows "Run" box. `rundll32 shell32.dll,#61` cannot do it: ordinal 61 is RunFileDlg(hwnd, icon, dir, title,
/// prompt, flags) and rundll32 passes other arguments. Its own thread: the box runs a modal loop until closed.
pub(crate) fn run_dialog() {
    std::thread::spawn(|| unsafe {
        let sh = LoadLibraryW(wide("shell32.dll").as_ptr());
        if let Some(f) = GetProcAddress(sh, 61 as *const u8) {
            type RunFileDlg = unsafe extern "system" fn(HWND, HICON, *const u16, *const u16, *const u16, u32);
            std::mem::transmute::<_, RunFileDlg>(f)(null_mut(), null_mut(), null(), null(), null(), 0);
        }
    });
}

/// Win+R and the Start menu's "Run": rs-launcher's own Run mode when it runs (history, folder completion, the WinRust
/// look), else the Windows box.
pub(crate) unsafe fn run_box() {
    let mut h: HWND = null_mut();
    EnumWindows(Some(find_launcher), &mut h as *mut _ as LPARAM);
    if h.is_null() {
        return run_dialog();
    }
    let mut pid = 0;
    GetWindowThreadProcessId(h, &mut pid);
    AllowSetForegroundWindow(pid); // the card must take the keyboard, or the typing goes to the window below
    PostMessageW(h, WM_HOTKEY, 2, 0); // id 2: Run mode (1 is its Alt+Space)
}

/// Opens WinRust's task manager, or Windows' own when ours is not installed. Nothing redirects taskmgr.exe to ours any more
/// (antivirus flags the IFEO redirect), so every way in has to come through here.
pub(crate) unsafe fn open_task_manager() {
    // a full path: explorer.exe does not search PATH
    let exe = task_manager().unwrap_or_else(|| {
        format!(r"{}\System32\taskmgr.exe", std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()))
    });
    unsafe { crate::open(&crate::wide(&exe)) };
}

/// WinRust's task manager (the rtaskmgr plugin), when installed.
pub(crate) fn task_manager() -> Option<String> {
    let p = std::path::PathBuf::from(std::env::var_os("ProgramFiles")?).join(r"rtaskmgr\rtaskmgr-win32.exe");
    p.is_file().then(|| p.to_string_lossy().into_owned())
}

/// On the keys the bar sends itself (but for the E8 taps): the hook leaves those alone.
pub(crate) const OURS: usize = 0x5752_4B59;
static CHORD: AtomicBool = AtomicBool::new(false); // a Win+key was taken unseen by Windows: Win's release must not open its Start
static PRTSC_DOWN: AtomicBool = AtomicBool::new(false); // the PrtSc held down is ours

/// A Win key going down, or up again: alone, it opens our Start. True = swallow the event.
unsafe fn win_key(vk: u16, down: bool) -> bool {
    if down {
        WIN_ALONE.store(true, Relaxed);
        CHORD.store(false, Relaxed);
        return false;
    }
    let (alone, chord) = (WIN_ALONE.swap(false, Relaxed), CHORD.swap(false, Relaxed));
    if !alone && !chord {
        return false;
    }
    // A lone Win *release* is what opens Windows' own Start. An E8 sent from here used to be queued behind
    // the release already being dispatched, so the shell sometimes saw no other key in time and opened its
    // Start on top of ours. Swallow the real release and hand the shell an E8 and then a synthetic Win-up:
    // it sees a key between down and up (so no Start), and the synthetic up still clears the Win key for
    // everything else (our own hook skips it: marked as ours). A Win+key chord that Windows saw never reaches here:
    // the key down clears WIN_ALONE before the release.
    let sent = win_release(vk);
    if alone {
        PostMessageW(BAR.load(Relaxed) as HWND, WIN_START, 0, 0);
    }
    sent // not sent (UIPI, secure desktop): the real release must get through
}

/// Keys another program sends: Logi Options+ answers for the snip key of its keyboards with a Win+Shift+S of its own, and
/// the touch keyboard and remote control tools press Win this way. Only what Windows would answer by itself is taken here.
/// True = swallow the event.
unsafe fn sent_key(vk: u16, down: bool) -> bool {
    let held = |vk: u16| GetAsyncKeyState(vk as i32) < 0;
    if vk == VK_LWIN || vk == VK_RWIN {
        return win_key(vk, down);
    }
    if !down {
        return false;
    }
    WIN_ALONE.store(false, Relaxed);
    let snip =
        vk == b'S' as u16 && (held(VK_LWIN) || held(VK_RWIN)) && held(VK_SHIFT) && !held(VK_CONTROL) && !held(VK_MENU);
    if snip {
        CHORD.store(true, Relaxed);
        PostMessageW(BAR.load(Relaxed) as HWND, SNIP, 0, 0);
    }
    snip
}

/// PrtSc (also an injected one: Surface's power + volume-up, Logi Options+). With Explorer running only PrtSc and Win+PrtSc are
/// ours: with Ctrl, Shift or Alt it stays Windows' and other programs'. One picture a press. True = swallow the event.
unsafe fn prtsc_key(down: bool, alt: bool) -> bool {
    if !down {
        return PRTSC_DOWN.swap(false, Relaxed); // the release goes where the press went
    }
    if PRTSC_DOWN.load(Relaxed) {
        return true; // held down
    }
    let held = |vk: u16| GetAsyncKeyState(vk as i32) < 0;
    if EXPLORER_UP.load(Relaxed) && (alt || held(VK_CONTROL) || held(VK_SHIFT)) {
        return false;
    }
    PRTSC_DOWN.store(true, Relaxed);
    WIN_ALONE.store(false, Relaxed);
    if WIN_DOWN.load(Relaxed) != 0 {
        CHORD.store(true, Relaxed);
    }
    PostMessageW(BAR.load(Relaxed) as HWND, SNIP, 1, 0);
    true
}

/// Win key on its own opens our Start. Runs on its own thread so a busy bar can never stall the system keyboard.
pub(crate) unsafe extern "system" fn kb_hook(n: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if n >= 0 {
        let k = &*(l as *const KBDLLHOOKSTRUCT);
        let down0 = w == WM_KEYDOWN as usize || w == WM_SYSKEYDOWN as usize;
        if k.vkCode == VK_SNAPSHOT as u32 {
            if prtsc_key(down0, k.flags & LLKHF_ALTDOWN != 0) {
                return 1;
            }
            return CallNextHookEx(null_mut(), n, w, l);
        }
        // without explorer nobody handles the volume keys (taken before the check for injected events below)
        if !EXPLORER_UP.load(Relaxed) {
            let vol = [(VK_VOLUME_UP, 0), (VK_VOLUME_DOWN, 1), (VK_VOLUME_MUTE, 2)]
                .into_iter()
                .find(|&(vk, _)| k.vkCode == vk as u32);
            if let Some((_, v)) = vol {
                if down0 {
                    PostMessageW(BAR.load(Relaxed) as HWND, VOLKEY, v, 0);
                }
                return 1;
            }
        }
        // 0xE8 means "Win was used": reshell swallows Win+E before this hook sees E (#452)
        if k.vkCode == 0xE8 && down0 {
            WIN_ALONE.store(false, Relaxed);
        }
        let win_bit = match k.vkCode as u16 {
            VK_LWIN => 1,
            VK_RWIN => 2,
            _ => 0,
        };
        if win_bit != 0 {
            if down0 {
                WIN_DOWN.fetch_or(win_bit, Relaxed)
            } else {
                WIN_DOWN.fetch_and(!win_bit, Relaxed)
            };
        } else if down0 && k.flags & LLKHF_INJECTED == 0 {
            // a lost release leaves Win held: typing G then opened the Game Bar (#308)
            let sys =
                (GetAsyncKeyState(VK_LWIN as i32) < 0) as u8 | ((GetAsyncKeyState(VK_RWIN as i32) < 0) as u8) << 1;
            let stuck = stuck_win(WIN_DOWN.load(Relaxed), sys);
            for (bit, vk) in [(1, VK_LWIN), (2, VK_RWIN)] {
                if stuck & bit != 0 {
                    win_release(vk);
                }
            }
        }
        if k.flags & LLKHF_INJECTED != 0 {
            if k.dwExtraInfo != OURS && sent_key(k.vkCode as u16, down0) {
                return 1;
            }
        } else {
            // Win+Shift+S is our own region clipper (also under Explorer)
            let held = |vk: u16| GetAsyncKeyState(vk as i32) < 0;
            // Ctrl+Shift+Esc opens WinRust's task manager, when it is installed (Windows' own otherwise)
            if k.vkCode == VK_ESCAPE as u32
                && held(VK_CONTROL)
                && held(VK_SHIFT)
                && !held(VK_MENU)
                && task_manager().is_some()
            {
                if down0 {
                    PostMessageW(BAR.load(Relaxed) as HWND, crate::TASK_MANAGER, 0, 0);
                }
                return 1;
            }
            // Ctrl+Alt+T runs the same tiling action as the bar settings window, once per key press.
            if k.vkCode == b'T' as u32 {
                if !down0 {
                    if TILE_KEY_DOWN.swap(false, Relaxed) {
                        return 1;
                    }
                } else if held(VK_CONTROL) && held(VK_MENU) && !held(VK_SHIFT) && !held(VK_LWIN) && !held(VK_RWIN) {
                    if !TILE_KEY_DOWN.swap(true, Relaxed) {
                        PostMessageW(BAR.load(Relaxed) as HWND, TILE_WINDOWS, 0, 0);
                    }
                    return 1;
                }
            }
            let win_shift_s = k.vkCode == b'S' as u32 && down0 && (held(VK_LWIN) || held(VK_RWIN)) && held(VK_SHIFT);
            if win_shift_s {
                WIN_ALONE.store(false, Relaxed);
                // a key between Win down and up, so Windows does not open its Start menu on the release
                keybd_event(0xE8, 0, 0, 0);
                keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                PostMessageW(BAR.load(Relaxed) as HWND, SNIP, 0, 0); // wp 1: PrtSc, 0: Win+Shift+S
                return 1;
            }
            // Win+1..9: the n-th app button of the bar (Windows 11 taskbar behaviour)
            if (0x31..=0x39).contains(&k.vkCode)
                && (held(VK_LWIN) || held(VK_RWIN))
                && !held(VK_CONTROL)
                && !held(VK_MENU)
                && !held(VK_SHIFT)
            {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0); // a key between Win down and up: no Start menu on release
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    PostMessageW(BAR.load(Relaxed) as HWND, WIN_NUM, k.vkCode as usize - 0x31, 0);
                }
                return 1;
            }
            // Win+Space / Win+Shift+Space: without explorer nobody switches the keyboard layout (Alt+Shift still works, the
            // system handles that one itself). Our own Start in front: the system switcher's request never reaches the elevated
            // bar (UIPI drops it), so it is done here too (#105).
            if (!system_switcher() || own_foreground())
                && k.vkCode == VK_SPACE as u32
                && (held(VK_LWIN) || held(VK_RWIN))
                && !held(VK_CONTROL)
                && !held(VK_MENU)
            {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0); // a key between Win down and up: no Start menu on release
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    PostMessageW(BAR.load(Relaxed) as HWND, NEXT_LANG, held(VK_SHIFT) as usize, 0);
                }
                return 1;
            }
            // Win+R: always our Run box, also while Explorer runs (lent to Settings, or not replaced): its own box is the plain one
            if k.vkCode == b'R' as u32
                && (held(VK_LWIN) || held(VK_RWIN))
                && !held(VK_CONTROL)
                && !held(VK_MENU)
                && !held(VK_SHIFT)
            {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0); // a key between Win down and up: no Start menu on release
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    run_box();
                }
                return 1;
            }
            // Win+S: our search card when it runs (rust-search switches Windows' own search off, so Win+S opened nothing)
            if k.vkCode == b'S' as u32
                && (held(VK_LWIN) || held(VK_RWIN))
                && !held(VK_CONTROL)
                && !held(VK_MENU)
                && !held(VK_SHIFT)
            {
                let h = FindWindowW(wide("rs_launcher").as_ptr(), null());
                if !h.is_null() {
                    if down0 {
                        WIN_ALONE.store(false, Relaxed);
                        keybd_event(0xE8, 0, 0, 0); // a key between Win down and up: no Start menu on release
                        keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                        let mut pid = 0;
                        GetWindowThreadProcessId(h, &mut pid);
                        AllowSetForegroundWindow(pid);
                        PostMessageW(h, WM_HOTKEY, 1, 0); // id 1: search mode, like its Alt+Space
                    }
                    return 1;
                }
            }
            // Win+I: without Explorer Windows half-opens its Settings (a black window that eats the clicks, #464)
            if !EXPLORER_UP.load(Relaxed)
                && k.vkCode == b'I' as u32
                && (held(VK_LWIN) || held(VK_RWIN))
                && !held(VK_CONTROL)
                && !held(VK_MENU)
                && !held(VK_SHIFT)
            {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0); // a key between Win down and up: no Start menu on release
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    std::thread::spawn(|| winrust_common::settings::open("ms-settings:")); // the hook must not wait
                }
                return 1;
            }
            if !EXPLORER_UP.load(Relaxed)
                && matches!(k.vkCode as u16, VK_OEM_PERIOD | VK_OEM_1)
                && (held(VK_LWIN) || held(VK_RWIN))
                && !held(VK_CONTROL)
                && !held(VK_MENU)
                && !held(VK_SHIFT)
            {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0);
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    PostMessageW(BAR.load(Relaxed) as HWND, WIN_SYMBOLS, 0, 0);
                }
                return 1;
            }
            // Win+V: clipboard history is Explorer's; without it, ours (#171)
            if !EXPLORER_UP.load(Relaxed)
                && k.vkCode == b'V' as u32
                && (held(VK_LWIN) || held(VK_RWIN))
                && !held(VK_CONTROL)
                && !held(VK_MENU)
                && !held(VK_SHIFT)
            {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0); // a key between Win down and up: no Start menu on release
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    PostMessageW(BAR.load(Relaxed) as HWND, WIN_V, 0, 0);
                }
                return 1;
            }
            // Win+Arrows, Win+M, Win+Shift+M, Win+Home without Explorer
            if !EXPLORER_UP.load(Relaxed) && (held(VK_LWIN) || held(VK_RWIN)) && !held(VK_CONTROL) && !held(VK_MENU) {
                let arrow = match k.vkCode as u16 {
                    VK_LEFT if !held(VK_SHIFT) => Some(0usize),
                    VK_RIGHT if !held(VK_SHIFT) => Some(1),
                    VK_UP if !held(VK_SHIFT) => Some(2),
                    VK_DOWN if !held(VK_SHIFT) => Some(3),
                    _ => None,
                };
                if let Some(dir) = arrow {
                    if down0 {
                        WIN_ALONE.store(false, Relaxed);
                        keybd_event(0xE8, 0, 0, 0);
                        keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                        PostMessageW(BAR.load(Relaxed) as HWND, WIN_ARROW, dir, 0);
                    }
                    return 1;
                }
                if k.vkCode == b'M' as u32 {
                    if down0 {
                        WIN_ALONE.store(false, Relaxed);
                        keybd_event(0xE8, 0, 0, 0);
                        keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                        let msg = if held(VK_SHIFT) { WIN_RESTORE_ALL } else { WIN_MIN_ALL };
                        PostMessageW(BAR.load(Relaxed) as HWND, msg, 0, 0);
                    }
                    return 1;
                }
                if k.vkCode == VK_HOME as u32 && !held(VK_SHIFT) {
                    if down0 {
                        WIN_ALONE.store(false, Relaxed);
                        keybd_event(0xE8, 0, 0, 0);
                        keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                        PostMessageW(BAR.load(Relaxed) as HWND, WIN_HOME, 0, 0);
                    }
                    return 1;
                }
            }
            // Win+X: our power-user menu (the one Start's right click opens); Explorer's needs its own taskbar, which is hidden
            if k.vkCode == b'X' as u32
                && (held(VK_LWIN) || held(VK_RWIN))
                && !held(VK_CONTROL)
                && !held(VK_MENU)
                && !held(VK_SHIFT)
            {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0); // a key between Win down and up: no Start menu on release
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    PostMessageW(BAR.load(Relaxed) as HWND, WIN_X, 0, 0);
                }
                return 1;
            }
            let down = w == WM_KEYDOWN as usize || w == WM_SYSKEYDOWN as usize;
            let bar = BAR.load(Relaxed) as HWND;
            // Alt+Tab: our own switcher. Without explorer Windows only flips to the next window blindly, and a fullscreen
            // game often takes the focus straight back.
            if k.vkCode == VK_TAB as u32 && k.flags & LLKHF_ALTDOWN != 0 && GetAsyncKeyState(VK_CONTROL as i32) >= 0 {
                if down {
                    SWITCHING.store(true, Relaxed);
                    PostMessageW(bar, ALT_TAB, (GetAsyncKeyState(VK_SHIFT as i32) < 0) as usize, 0);
                }
                return 1;
            }
            if SWITCHING.load(Relaxed) {
                if k.vkCode == VK_ESCAPE as u32 && down {
                    SWITCHING.store(false, Relaxed);
                    PostMessageW(bar, ALT_UP, 1, 0);
                    return 1;
                }
                // the switcher owns these keys while open (they must not reach the app behind it, #92)
                if matches!(k.vkCode as u16, VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_DELETE | VK_RETURN) {
                    if down {
                        match k.vkCode as u16 {
                            VK_LEFT | VK_UP => {
                                PostMessageW(bar, ALT_TAB, 1, 0);
                            }
                            VK_RIGHT | VK_DOWN => {
                                PostMessageW(bar, ALT_TAB, 0, 0);
                            }
                            VK_DELETE => {
                                PostMessageW(bar, ALT_UP, 2, 0);
                            }
                            _ => {
                                // Enter: switch now; the Alt release afterwards must not open the menu bar
                                SWITCHING.store(false, Relaxed);
                                PostMessageW(bar, ALT_UP, 0, 0);
                                keys(&[0xE8]);
                            }
                        }
                    }
                    return 1;
                }
                if matches!(k.vkCode as u16, VK_LMENU | VK_RMENU | VK_MENU) && !down {
                    SWITCHING.store(false, Relaxed);
                    keys(&[0xE8]); // the target app must not take the lone Alt release as "open the menu bar"
                    PostMessageW(bar, ALT_UP, 0, 0);
                }
            }
            if k.vkCode == VK_LWIN as u32 || k.vkCode == VK_RWIN as u32 {
                if win_key(k.vkCode as u16, down) {
                    return 1;
                }
            } else if down {
                WIN_ALONE.store(false, Relaxed); // Win+something else: a shortcut, not a Start press
            }
        }
    }
    CallNextHookEx(null_mut(), n, w, l)
}

#[cfg(test)]
mod tests {
    use super::stuck_win;

    #[test]
    fn only_a_released_win_key_is_stuck() {
        assert_eq!(stuck_win(0, 1), 1);
        assert_eq!(stuck_win(1, 1), 0); // really held
        assert_eq!(stuck_win(2, 3), 1);
        assert_eq!(stuck_win(1, 0), 0); // Windows cannot say (an elevated app in front)
    }
}

// ---------- drawing ----------
