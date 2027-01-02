//! "Quiet background programs" (the task manager's Speed page, off by default): programs whose windows are all minimized get EcoQoS
//! and a lower memory priority, so that Windows takes memory from them first. Brought back to the front they are at full speed at once.
//! Left alone: what plays or records sound, what works hard (a render, a build), and what already runs in efficiency mode.
//! What we slowed is marked by its memory priority, `MARK`, not remembered here: a restarted topbar still finds and wakes it.
use crate::eco::{KEEP, TICK, hog, set_power};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, LPARAM, RECT},
    System::Threading::*,
    UI::{Accessibility::*, WindowsAndMessaging::*},
};

/// Between LOW and BELOW_NORMAL: programs that lower their own priority use the others.
const MARK: MEMORY_PRIORITY = MEMORY_PRIORITY_MEDIUM;

/// On top of `eco::KEEP`: file managers may be copying; what runs in a terminal is not seen as a window of its own.
const KEEP_TOO: &[&str] = &[
    "explorer.exe",
    "rust-explorer.exe",
    "applicationframehost.exe",
    "windowsterminal.exe",
    "openconsole.exe",
    "conhost.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
];

/// The switch (rtaskmgr's Speed page writes it in HKLM, topbar's thread acts on it).
pub fn auto_on() -> bool {
    crate::machine::is_on(crate::machine::CALM)
}

fn open(pid: u32) -> Option<HANDLE> {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, 0, pid) };
    (!h.is_null()).then_some(h)
}

fn processes() -> Vec<(u32, String, u64)> {
    crate::usage::processes().into_iter().map(|p| (p.pid, p.exe.to_lowercase(), p.time)).collect()
}

fn throttle(h: HANDLE, on: bool) {
    let bits =
        if on { (PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_EXECUTION_SPEED) } else { (0, 0) };
    set_power(h, bits);
}

fn memory_priority(h: HANDLE) -> Option<MEMORY_PRIORITY> {
    let mut m = MEMORY_PRIORITY_INFORMATION { MemoryPriority: 0 };
    (unsafe {
        GetProcessInformation(
            h,
            ProcessMemoryPriority,
            (&mut m as *mut MEMORY_PRIORITY_INFORMATION).cast(),
            size_of_val(&m) as u32,
        )
    } != 0)
        .then_some(m.MemoryPriority)
}

fn set_memory_priority(h: HANDLE, p: MEMORY_PRIORITY) -> bool {
    let m = MEMORY_PRIORITY_INFORMATION { MemoryPriority: p };
    unsafe {
        SetProcessInformation(
            h,
            ProcessMemoryPriority,
            (&m as *const MEMORY_PRIORITY_INFORMATION).cast(),
            size_of_val(&m) as u32,
        ) != 0
    }
}

/// In efficiency mode by its own choice or the user's (browsers do this to background tabs).
fn throttled(h: HANDLE) -> std::io::Result<bool> {
    let mut s = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: 0,
        StateMask: 0,
    };
    let ok = unsafe {
        GetProcessInformation(
            h,
            ProcessPowerThrottling,
            (&mut s as *mut PROCESS_POWER_THROTTLING_STATE).cast(),
            size_of_val(&s) as u32,
        )
    } != 0;
    if ok {
        Ok(s.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED != 0)
    } else {
        Err(std::io::Error::last_os_error())
    }
}

// Some Windows 10 builds support memory priority but not ProcessPowerThrottling.
fn unsupported(e: &std::io::Error) -> bool {
    use windows_sys::Win32::Foundation::{ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};
    matches!(
        e.raw_os_error().map(|n| n as u32),
        Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED | ERROR_INVALID_PARAMETER)
    )
}

fn calm(h: HANDLE) {
    if memory_priority(h) != Some(MEMORY_PRIORITY_NORMAL) {
        return;
    }
    match throttled(h) {
        Ok(false) if set_memory_priority(h, MARK) => throttle(h, true),
        Err(e) if unsupported(&e) => {
            set_memory_priority(h, MARK);
        }
        _ => {}
    }
}

fn wake(h: HANDLE) {
    if memory_priority(h) == Some(MARK) {
        if matches!(throttled(h), Ok(true)) {
            throttle(h, false);
        }
        set_memory_priority(h, MEMORY_PRIORITY_NORMAL);
    }
}

fn wake_where(pick: impl Fn(&str) -> bool) {
    for (pid, name, _) in processes() {
        if pid > 4
            && pick(&name)
            && let Some(h) = open(pid)
        {
            wake(h);
            unsafe { CloseHandle(h) };
        }
    }
}

/// Every program slowed here runs normally again (the switch is off, topbar is being removed).
pub fn wake_all() {
    wake_where(|_| true);
}

/// pid -> it has a window that is on the screen; false: all of its windows are minimized. Programs without windows are not listed.
fn windows() -> HashMap<u32, bool> {
    unsafe extern "system" fn each(w: HWND, out: LPARAM) -> windows_sys::core::BOOL {
        unsafe {
            let mut r: RECT = std::mem::zeroed();
            let minimized = IsIconic(w) != 0;
            // empty helper windows are "visible" too
            if IsWindowVisible(w) != 0
                && (minimized || GetWindowRect(w, &mut r) != 0 && r.right > r.left && r.bottom > r.top)
            {
                let mut pid = 0;
                GetWindowThreadProcessId(w, &mut pid);
                *(*(out as *mut HashMap<u32, bool>)).entry(pid).or_default() |= !minimized;
            }
        }
        1
    }
    let mut m = HashMap::new();
    unsafe { EnumWindows(Some(each), &mut m as *mut HashMap<u32, bool> as LPARAM) };
    m
}

/// The programs to slow, by exe name: a browser is many processes, and only one of them owns the windows and another one the sound.
fn to_calm(
    procs: &[(u32, String)],
    windows: &HashMap<u32, bool>,
    sound: &HashSet<u32>,
    cpu: &HashMap<&str, u64>,
) -> HashSet<String> {
    let tick_100ns = TICK.as_nanos() as u64 / 100;
    let names = |pick: &dyn Fn(u32) -> bool| -> HashSet<&str> {
        procs.iter().filter(|p| pick(p.0)).map(|p| p.1.as_str()).collect()
    };
    let minimized = names(&|p| windows.get(&p) == Some(&false));
    let awake = names(&|p| windows.get(&p) == Some(&true) || sound.contains(&p));
    minimized
        .into_iter()
        .filter(|n| {
            !awake.contains(n)
                && !KEEP.contains(n)
                && !KEEP_TOO.contains(n)
                && !cpu.get(n).is_some_and(|&c| hog(c, tick_100ns))
        })
        .map(str::to_string)
        .collect()
}

thread_local! {
    static CALM: RefCell<HashSet<String>> = RefCell::default();
    static CPU: RefCell<HashMap<u32, u64>> = RefCell::default();
    /// Starts true: a bar that was killed may have left programs slowed.
    static WAS_ON: Cell<bool> = const { Cell::new(true) };
}

fn tick(playing: fn() -> Option<HashSet<u32>>) {
    // the Game profile sets the same things on busy programs (`eco`): one of the two at a time
    if !auto_on() || crate::eco::game_on() {
        if WAS_ON.replace(false) {
            wake_all();
            CALM.take();
            CPU.take();
        }
        return;
    }
    WAS_ON.set(true);
    let me = std::process::id();
    let snap: Vec<(u32, String, u64)> = processes().into_iter().filter(|p| p.0 > 4 && p.0 != me).collect();
    let procs: Vec<(u32, String)> = snap.iter().map(|(pid, name, _)| (*pid, name.clone())).collect();
    let before = CPU.take();
    let (mut now, mut used) = (HashMap::new(), HashMap::<&str, u64>::new());
    for (pid, name, total) in &snap {
        now.insert(*pid, *total);
        *used.entry(name.as_str()).or_default() += before.get(pid).map_or(0, |b| total.saturating_sub(*b));
    }
    CPU.set(now);
    // the first round does not know yet who is busy; without the list of sounds nobody is slowed
    let calm_now = match playing() {
        Some(sound) if !before.is_empty() => to_calm(&procs, &windows(), &sound, &used),
        _ => HashSet::new(),
    };
    for (pid, name) in &procs {
        if let Some(h) = open(*pid) {
            if calm_now.contains(name) {
                calm(h)
            } else {
                wake(h)
            }
            unsafe { CloseHandle(h) };
        }
    }
    CALM.set(calm_now);
}

/// A window came to the front or was restored: its program runs at full speed at once, not at the next tick.
unsafe extern "system" fn shown(_: HWINEVENTHOOK, _: u32, w: HWND, _: i32, _: i32, _: u32, _: u32) {
    if CALM.with_borrow(HashSet::is_empty) {
        return;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(w, &mut pid) };
    let Some(name) = crate::proc::exe_name(pid).map(|n| n.to_lowercase()) else { return };
    if CALM.with_borrow_mut(|c| c.remove(&name)) {
        wake_where(|n| n == name);
    }
}

/// Endless loop for topbar. `playing`: the processes with sound (`audio::playing`), None when that is unknown.
pub fn auto_loop(playing: fn() -> Option<HashSet<u32>>) {
    unsafe {
        for e in [EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND] {
            SetWinEventHook(e, e, null_mut(), Some(shown), 0, 0, WINEVENT_OUTOFCONTEXT);
        }
        SetTimer(null_mut(), 0, TICK.as_millis() as u32, None);
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if m.message == WM_TIMER {
                tick(playing);
            }
            DispatchMessageW(&m); // the hooks arrive through here
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_is_slowed() {
        let procs: Vec<(u32, String)> = [
            (10, "edge.exe"),
            (11, "edge.exe"),
            (20, "music.exe"),
            (21, "music.exe"),
            (30, "render.exe"),
            (40, "two.exe"),
            (41, "two.exe"),
            (50, "tray.exe"),
            (60, "cmd.exe"),
            (70, "discord.exe"),
        ]
        .map(|(p, n)| (p, n.to_string()))
        .into();
        let windows =
            HashMap::from([(10, false), (20, false), (30, false), (40, false), (41, true), (60, false), (70, false)]);
        let got = to_calm(
            &procs,
            &windows,
            &HashSet::from([21]),
            &HashMap::from([("render.exe", 40_000_000), ("edge.exe", 1_000_000)]),
        );
        // not: sound in a process without a window, busy, a second window open, no window at all, a terminal, voice chat
        assert_eq!(got, HashSet::from(["edge.exe".to_string()]));
        assert!(KEEP_TOO.iter().all(|k| k.to_lowercase() == *k), "names are compared in lower case");
    }

    #[test]
    fn slows_and_wakes_a_real_process() {
        use std::{
            os::windows::process::CommandExt,
            process::{Command, Stdio},
        };
        let mut child = Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn()
            .unwrap();
        let h = open(child.id()).unwrap();
        set_memory_priority(h, MEMORY_PRIORITY_NORMAL); // a CI runner starts its processes below normal
        let power = throttled(h);
        let start = (memory_priority(h), power.as_ref().ok().copied());
        calm(h);
        let slowed = (memory_priority(h), throttled(h).ok());
        wake(h);
        let woken = (memory_priority(h), throttled(h).ok());
        throttle(h, true); // efficiency mode set by someone else
        calm(h);
        wake(h);
        let foreign = (memory_priority(h), throttled(h).ok());
        unsafe { CloseHandle(h) };
        child.kill().unwrap();
        child.wait().unwrap();
        if let Err(e) = power {
            assert!(unsupported(&e), "{e}");
            assert_eq!(start, (Some(MEMORY_PRIORITY_NORMAL), None));
            assert_eq!(slowed, (Some(MARK), None));
            assert_eq!(woken, start);
            assert_eq!(foreign, start);
            return;
        }
        assert_eq!(start, (Some(MEMORY_PRIORITY_NORMAL), Some(false)));
        assert_eq!(slowed, (Some(MARK), Some(true)));
        assert_eq!(woken, start);
        assert_eq!(foreign, (Some(MEMORY_PRIORITY_NORMAL), Some(true)), "not ours: left alone");
    }
}
