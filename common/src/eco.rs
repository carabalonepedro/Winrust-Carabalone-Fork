//! Background programs that keep a CPU busy give way to the one in use, by Windows' own efficiency mode (EcoQoS). Two modes:
//! - the task manager's "Game" profile: efficiency mode and idle priority after one tick;
//! - every day, a switch of its own on the Speed page: efficiency mode only, after a minute without a pause, and compilers,
//!   virtual machines, browsers and calls are left alone.
//!
//! The program brought to the front, the mode switched off and a restarted bar all give a program back what it had.
//! `Care::step` decides and calls nothing; the rest measures and carries out. topbar runs `auto_loop` on a thread.
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE},
    System::{SystemInformation::GetSystemWindowsDirectoryW, Threading::*},
    UI::WindowsAndMessaging::{FindWindowExW, GetForegroundWindow, GetWindowThreadProcessId},
};

const TICK: Duration = Duration::from_secs(5);
/// How often the window in front is looked at while something is held.
const FRONT_TICK: Duration = Duration::from_millis(500);
/// How often what Windows refused to give back is tried again.
const RETRY: Duration = Duration::from_secs(60);
/// Every day, a program has to be busy this long without a pause.
const DAILY_FOR: Duration = Duration::from_secs(60);

/// Never touched: what keeps sound, the screen, voice chat and streaming smooth, and the shell itself.
const KEEP: &[&str] = &[
    "system",
    "registry",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "dwm.exe",
    "audiodg.exe",
    "fontdrvhost.exe",
    "svchost.exe",
    "msmpeng.exe",
    "topbar.exe",
    "reshell.exe",
    "rs-shell.exe",
    "task manager.exe",
    "rtaskmgr-win32.exe",
    "discord.exe",
    "obs64.exe",
    "obs32.exe",
    "streamlabs obs.exe",
    "teamspeak.exe",
    "ts3client_win64.exe",
    "mumble.exe",
];

/// Also left alone every day: work the user waits for, and what must not stutter. Names without `.exe`.
const KEEP_DAILY: &[&str] = &[
    // compilers and build tools
    "cargo",
    "rustc",
    "rustdoc",
    "clippy-driver",
    "rust-analyzer",
    "rust-lld",
    "lld-link",
    "link",
    "cl",
    "msbuild",
    "vbcscompiler",
    "dotnet",
    "cmake",
    "ninja",
    "make",
    "mingw32-make",
    "gcc",
    "g++",
    "cc1",
    "cc1plus",
    "ld",
    "clang",
    "clang++",
    "clang-cl",
    "go",
    "compile",
    "java",
    "javac",
    "javaw",
    "gradle",
    "node",
    "bun",
    "deno",
    "esbuild",
    "tsc",
    "python",
    "python3",
    "pythonw",
    "sccache",
    "mspdbsrv",
    "git",
    // WSL and virtual machines
    "vmmem",
    "vmmemwsl",
    "wsl",
    "wslhost",
    "wslrelay",
    "wslservice",
    "openconsole", // draws the consoles of Windows Terminal
    "vmwp",
    "vmcompute",
    "vmware-vmx",
    "virtualboxvm",
    "vboxheadless",
    "qemu-system-x86_64",
    "docker",
    "dockerd",
    "docker desktop",
    // browsers, and the web view that Teams and WhatsApp call through
    "chrome",
    "msedge",
    "msedgewebview2",
    "firefox",
    "brave",
    "opera",
    "vivaldi",
    "arc",
    "zen",
    "librewolf",
    "chromium",
    // calls
    "teams",
    "ms-teams",
    "zoom",
    "cpthost",
    "webex",
    "webexhost",
    "ciscocollabhost",
    "slack",
    "skype",
    "whatsapp",
    "whatsapp.root",
    "telegram",
    "signal",
    // sound and streaming
    "spotify",
    "vlc",
    "foobar2000",
    "musicbee",
    "aimp",
    "itunes",
    "applemusic",
    "microsoft.media.player",
    "nvidia broadcast",
    "nvidia overlay",
    "nvcontainer",
    "voicemod",
    "xsplit.core",
    // antivirus
    "avp",
    "avpui",
    "mbamservice",
    // the rest of WinRust
    "rust-explorer",
    "rust-settings",
    "rs",
    "rs-launcher",
    "rs-du",
    "wintools",
    "photoview",
    "wiztree",
    "winrust-disk",
    "debloat",
    "winrust-mcp",
];

fn data_file(name: &str) -> Option<PathBuf> {
    std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust").join(name))
}

/// The "Game" profile is on (rtaskmgr writes `game` as the first line of profile.txt).
pub fn game_on() -> bool {
    data_file("profile.txt")
        .and_then(|f| std::fs::read_to_string(f).ok())
        .is_some_and(|t| t.lines().next().map(str::trim) == Some("game"))
}

/// The switch file of the everyday mode (rtaskmgr's Speed page writes it).
pub fn daily_file() -> Option<PathBuf> {
    data_file("eco-daily.txt")
}

pub fn daily_on() -> bool {
    daily_file().is_some_and(|f| f.is_file())
}

/// What is held right now, on disk, so that a bar that was killed can still give it back. In the user's folder: a bar that
/// reshell restarted is not elevated, and must be able to change what an elevated one wrote (see `shared_file`).
fn held_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("WinRust").join("eco-held.txt"))
}

/// The list of what is held can be written. When it cannot, the everyday mode holds nothing (see `carry_out`).
pub fn can_save() -> bool {
    held_file().is_some_and(|f| writable(&f))
}

/// Changes nothing. A file that is not there yet is fine.
fn writable(f: &std::path::Path) -> bool {
    match std::fs::OpenOptions::new().append(true).open(f) {
        Ok(_) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// How many programs are held back now (a program may have several processes).
pub fn held_count() -> usize {
    let held = load();
    if held.is_empty() {
        return 0;
    }
    let alive: HashSet<Key> = crate::usage::processes().iter().map(|p| (p.pid, p.born)).collect();
    held.into_iter().filter(|h| alive.contains(&h.0)).map(|h| h.2).collect::<HashSet<_>>().len()
}

/// Used over half a core on average (both in 100 ns units).
fn hog(cpu_delta: u64, time_delta: u64) -> bool {
    cpu_delta > time_delta / 2
}

/// How long a program of the shell keeps the front of the queue after it starts.
const STARTUP: Duration = Duration::from_secs(60);

/// For the programs of the shell, called first thing: a sign-in starts everything at once, and the bar, the desktop and
/// the hotkeys must not wait behind it. High priority while they come up, then normal again, so that nothing is taken
/// from a game later. What they start does not inherit it (Windows hands down only the low classes).
pub fn startup() {
    unsafe { SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS) };
    thread::spawn(|| {
        thread::sleep(STARTUP);
        unsafe {
            // only what we set: the task manager may have been used meanwhile
            if GetPriorityClass(GetCurrentProcess()) == HIGH_PRIORITY_CLASS {
                SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS);
            }
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Mode {
    #[default]
    Off,
    Daily,
    Game,
}

/// A process: its number and its creation time, because Windows gives a number out again.
type Key = (u32, u64);

struct Proc {
    key: Key,
    parent: u32,
    name: String, // lower case
    cpu: u64,     // processor time so far, 100 ns
}

/// What a process has before it is touched.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Before {
    prio: u32,
    power: Option<(u32, u32)>, // PROCESS_POWER_THROTTLING_STATE: control mask, state mask
    windows: bool,             // its exe is in the Windows folder
}

/// What a held process gets back. `prio` only when it was changed.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Held {
    prio: Option<u32>,
    power: (u32, u32),
}

#[derive(PartialEq, Debug)]
enum Act {
    Hold(Key, Held),
    Restore(Key, Held, String), // and its name
}

struct Round<'a> {
    now: u64, // 100 ns, from any start
    mode: Mode,
    front: (u32, &'a str), // the program in use: pid and name in lower case
    procs: &'a [Proc],
    before: &'a dyn Fn(Key) -> Option<Before>, // None: cannot be changed (protected, or gone)
}

struct Busy {
    cpu: u64,
    seen: u64,
    since: Option<u64>,
}

#[derive(Default)]
struct Care {
    mode: Mode,
    busy: HashMap<Key, Busy>,
    held: HashMap<Key, (Held, String)>,
    refused: HashMap<Key, (Held, String)>, // to be given back, but Windows did not let us yet
    fronted: HashSet<u32>,                 // in use at some time since the last round
}

/// Whoever starts everything: what they started is not part of them.
const LAUNCHERS: &[&str] =
    &["explorer.exe", "rust-explorer.exe", "topbar.exe", "rs-launcher.exe", "rs-shell.exe", "reshell.exe"];

/// A console opened outside Windows Terminal may still be shown in it: its shell is then not the terminal's child.
const TERMINAL: &str = "windowsterminal.exe";
const SHELLS: &[&str] = &["cmd.exe", "powershell.exe", "pwsh.exe", "bash.exe", "nu.exe"];

/// The program in use: the process in front, others of the same name, and what they started (a tool running in the
/// terminal in front; the Game profile only looks at names, as it always did). A parent is older than its child: else its number was given out again.
fn in_use((pid, name): (u32, &str), mode: Mode, procs: &[Proc]) -> HashSet<u32> {
    let mut all: HashSet<u32> = procs.iter().filter(|p| p.key.0 == pid || p.name == name).map(|p| p.key.0).collect();
    if mode == Mode::Game {
        return all;
    }
    if name == TERMINAL {
        all.extend(procs.iter().filter(|p| SHELLS.contains(&p.name.as_str())).map(|p| p.key.0));
    }
    let mut parents: HashSet<u32> = procs
        .iter()
        .filter(|p| all.contains(&p.key.0) && !LAUNCHERS.contains(&p.name.as_str()))
        .map(|p| p.key.0)
        .collect();
    let born: HashMap<u32, u64> = procs.iter().map(|p| p.key).collect();
    loop {
        let more: Vec<&Proc> = procs
            .iter()
            .filter(|p| !all.contains(&p.key.0) && parents.contains(&p.parent))
            .filter(|p| born.get(&p.parent).is_some_and(|b| *b <= p.key.1))
            .collect();
        if more.is_empty() {
            return all;
        }
        all.extend(more.iter().map(|p| p.key.0));
        parents.extend(more.iter().filter(|p| !LAUNCHERS.contains(&p.name.as_str())).map(|p| p.key.0));
    }
}

fn exempt(name: &str, mode: Mode) -> bool {
    KEEP.contains(&name) || mode == Mode::Daily && KEEP_DAILY.contains(&name.strip_suffix(".exe").unwrap_or(name))
}

impl Care {
    /// Starts with what an earlier bar left held; the first round gives it back.
    fn resume(held: Vec<(Key, Held, String)>) -> Care {
        Care { held: held.into_iter().map(|(k, h, name)| (k, (h, name))).collect(), ..Default::default() }
    }

    /// A program came to the front: all of it runs at full speed again.
    fn came_to_front(&mut self, front: (u32, &str), procs: &[Proc]) -> Vec<Act> {
        let using = in_use(front, self.mode, procs);
        let acts = self.held.extract_if(|k, _| using.contains(&k.0)).map(|(k, h)| Act::Restore(k, h.0, h.1)).collect();
        self.fronted.extend(using);
        acts
    }

    fn step(&mut self, r: &Round) -> Vec<Act> {
        if self.mode != r.mode || r.mode == Mode::Off {
            // the two modes hold differently: give everything back and start over
            self.mode = r.mode;
            self.busy.clear();
            self.fronted.clear();
            return self.held.drain().map(|(k, h)| Act::Restore(k, h.0, h.1)).collect();
        }
        let alive: HashSet<Key> = r.procs.iter().map(|p| p.key).collect();
        self.held.retain(|k, _| alive.contains(k));
        self.refused.retain(|k, _| alive.contains(k));
        let mut acts = self.came_to_front(r.front, r.procs);
        let need = if r.mode == Mode::Daily { DAILY_FOR.as_nanos() as u64 / 100 } else { 0 };
        let mut busy = HashMap::new();
        for p in r.procs {
            if p.key.0 <= 4 || self.fronted.contains(&p.key.0) || exempt(&p.name, r.mode) {
                continue;
            }
            let since = self.busy.get(&p.key).and_then(|b| {
                hog(p.cpu.saturating_sub(b.cpu), r.now.saturating_sub(b.seen)).then(|| b.since.unwrap_or(b.seen))
            });
            busy.insert(p.key, Busy { cpu: p.cpu, seen: r.now, since });
            if self.held.contains_key(&p.key)
                || self.refused.contains_key(&p.key)
                || since.is_none_or(|s| r.now - s < need)
            {
                continue;
            }
            let Some(b) = (r.before)(p.key) else { continue };
            if b.prio == 0 || b.prio == REALTIME_PRIORITY_CLASS {
                continue;
            }
            let held = if r.mode == Mode::Game {
                // high is how our own programs start, and they cannot end it while we hold them down
                let prio = if b.prio == HIGH_PRIORITY_CLASS { NORMAL_PRIORITY_CLASS } else { b.prio };
                Held { prio: Some(prio), power: b.power.unwrap_or_default() }
            } else {
                // not Windows itself, nor where the user or the program already chose
                let free = |m: &(u32, u32)| m.0 & PROCESS_POWER_THROTTLING_EXECUTION_SPEED == 0;
                let Some(power) = b.power.filter(free) else { continue };
                if b.windows || b.prio == IDLE_PRIORITY_CLASS {
                    continue;
                }
                Held { prio: None, power }
            };
            self.held.insert(p.key, (held, p.name.clone()));
            acts.push(Act::Hold(p.key, held));
        }
        self.busy = busy;
        self.fronted.clear();
        acts
    }

    fn retry(&mut self) -> Vec<Act> {
        self.refused.drain().map(|(k, h)| Act::Restore(k, h.0, h.1)).collect()
    }

    fn save(&self) -> bool {
        let Some(f) = held_file() else { return false };
        if self.held.is_empty() && self.refused.is_empty() {
            return std::fs::remove_file(&f).is_ok() || !f.exists();
        }
        let text = write_held(self.held.iter().chain(&self.refused).map(|(k, h)| (*k, h.0, h.1.as_str())));
        f.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::write(&f, text).is_ok()
    }

    /// Carries out what was decided. What is given back leaves the disk only afterwards, and what is to be held goes there
    /// first: every day, what cannot be written down is not held.
    fn carry_out(&mut self, acts: Vec<Act>) {
        if acts.is_empty() {
            return;
        }
        let mut holds = vec![];
        for a in acts {
            match a {
                Act::Hold(k, h) => holds.push((k, h)),
                Act::Restore(k, h, name) => {
                    if !restore(k, h) {
                        self.refused.insert(k, (h, name));
                    }
                }
            }
        }
        let saved = self.save();
        let count = self.held.len();
        for (k, h) in holds {
            if !(saved || h.prio.is_some()) || !hold(k, h) {
                self.held.remove(&k);
            }
        }
        if self.held.len() != count {
            self.save(); // some could not be held
        }
    }
}

/// One line per process: pid, creation time, priority class (0 = not changed), the two power masks, name.
fn write_held<'a>(held: impl Iterator<Item = (Key, Held, &'a str)>) -> String {
    held.map(|((pid, born), h, name)| {
        format!("{pid}|{born}|{}|{}|{}|{name}\n", h.prio.unwrap_or(0), h.power.0, h.power.1)
    })
    .collect()
}

/// Lines that make no sense are skipped, and so is a priority we never save.
fn read_held(text: &str) -> Vec<(Key, Held, String)> {
    text.lines()
        .filter_map(|l| {
            let (numbers, name) = l.rsplit_once('|')?;
            let n: Vec<u64> = numbers.split('|').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
            let [pid, born, prio, control, state] = n[..] else { return None };
            let small = |x: u64| u32::try_from(x).ok();
            let prio = match small(prio)? {
                0 => None,
                p @ (IDLE_PRIORITY_CLASS
                | BELOW_NORMAL_PRIORITY_CLASS
                | NORMAL_PRIORITY_CLASS
                | ABOVE_NORMAL_PRIORITY_CLASS) => Some(p),
                _ => return None,
            };
            Some(((small(pid)?, born), Held { prio, power: (small(control)?, small(state)?) }, name.to_string()))
        })
        .collect()
}

fn load() -> Vec<(Key, Held, String)> {
    held_file().and_then(|f| std::fs::read_to_string(f).ok()).map(|t| read_held(&t)).unwrap_or_default()
}

/// The bar is closing: `auto_loop` must not hold anything any more.
static STOPPED: Mutex<bool> = Mutex::new(false);

/// For the bar, when it closes: gives back everything on the list, and `auto_loop` ends. (What the Game profile held while
/// the list could not be written is not on it.)
pub fn stop() {
    let mut stopped = STOPPED.lock().unwrap_or_else(PoisonError::into_inner);
    *stopped = true;
    restore_left_behind();
}

/// Gives back what a bar that is gone left held. Not while a bar runs: it does this itself.
pub fn restore_left_behind() {
    let mut c = Care::resume(load());
    let acts = c.held.drain().map(|(k, h)| Act::Restore(k, h.0, h.1)).collect();
    c.carry_out(acts);
}

fn ft(t: FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}

/// Runs `f` on the process, if it can be changed and is still the same one.
fn with<T>((pid, born): Key, f: impl FnOnce(HANDLE) -> T) -> Option<T> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        let same = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0 && ft(c) == born;
        let r = same.then(|| f(h));
        CloseHandle(h);
        r
    }
}

fn power(h: HANDLE) -> Option<(u32, u32)> {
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
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    };
    (ok != 0).then_some((s.ControlMask, s.StateMask))
}

fn set_power(h: HANDLE, (control, state): (u32, u32)) -> bool {
    let s = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: control,
        StateMask: state,
    };
    unsafe {
        SetProcessInformation(
            h,
            ProcessPowerThrottling,
            (&s as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        ) != 0
    }
}

/// The masks with efficiency mode on; the program's other choices stay.
fn efficient((control, state): (u32, u32)) -> (u32, u32) {
    (control | PROCESS_POWER_THROTTLING_EXECUTION_SPEED, state | PROCESS_POWER_THROTTLING_EXECUTION_SPEED)
}

fn hold(k: Key, was: Held) -> bool {
    with(k, |h| {
        let eco = set_power(h, efficient(was.power));
        let idle = was.prio.is_some() && unsafe { SetPriorityClass(h, IDLE_PRIORITY_CLASS) } != 0;
        eco || idle
    })
    .unwrap_or(false)
}

/// Only what is still as we left it: the task manager may have been used meanwhile. False: Windows refused.
fn restore(k: Key, was: Held) -> bool {
    const ECO: u32 = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
    with(k, |h| {
        let idle = unsafe { GetPriorityClass(h) } == IDLE_PRIORITY_CLASS;
        if was.prio.is_none() && idle {
            return true; // efficiency mode chosen in the task manager since: it sets both
        }
        let mut ok = true;
        match power(h) {
            Some((control, state)) if control & state & ECO != 0 => {
                ok = set_power(h, (control & !ECO | was.power.0 & ECO, state & !ECO | was.power.1 & ECO));
            }
            Some(_) => {} // switched off since
            None => {
                set_power(h, was.power); // a Windows without this setting: nothing to wait for
            }
        }
        if let Some(p) = was.prio
            && idle
        {
            ok &= unsafe { SetPriorityClass(h, p) } != 0;
        }
        ok
    })
    .unwrap_or_else(|| {
        // gone, or refused; no list at all says nothing
        let all = crate::usage::processes();
        !all.is_empty() && !all.iter().any(|p| (p.pid, p.born) == k)
    })
}

fn windows_dir() -> String {
    let mut b = [0u16; 260];
    let n = unsafe { GetSystemWindowsDirectoryW(b.as_mut_ptr(), b.len() as u32) } as usize;
    String::from_utf16_lossy(&b[..n.min(b.len())]).to_lowercase() + "\\"
}

fn before(k: Key, windows: &str) -> Option<Before> {
    let (prio, power) = with(k, |h| (unsafe { GetPriorityClass(h) }, power(h)))?;
    let path = crate::proc::exe_path(k.0)?.to_lowercase();
    Some(Before { prio, power, windows: path.starts_with(windows) })
}

/// The program in use. A Store app's window belongs to ApplicationFrameHost; the app is the one that made what is in it.
fn front_pid() -> u32 {
    let mut pid = 0u32;
    unsafe {
        let w = GetForegroundWindow();
        GetWindowThreadProcessId(w, &mut pid);
        if name_of(pid) == "applicationframehost.exe" {
            let class: Vec<u16> = "Windows.UI.Core.CoreWindow\0".encode_utf16().collect();
            let core = FindWindowExW(w, std::ptr::null_mut(), class.as_ptr(), std::ptr::null());
            if !core.is_null() {
                GetWindowThreadProcessId(core, &mut pid);
            }
        }
    }
    pid
}

fn name_of(pid: u32) -> String {
    crate::proc::exe_name(pid).unwrap_or_default().to_lowercase()
}

fn snapshot() -> Vec<Proc> {
    let me = std::process::id();
    crate::usage::processes()
        .into_iter()
        .filter(|p| p.pid != me)
        .map(|p| Proc { key: (p.pid, p.born), parent: p.parent, name: p.exe.to_lowercase(), cpu: p.time })
        .collect()
}

/// Endless loop for topbar. With both modes off: two file checks per tick.
pub fn auto_loop() {
    let windows = windows_dir();
    let start = Instant::now();
    let mut care = Care::resume(load());
    let mut tried = Instant::now();
    loop {
        let mode = if game_on() {
            Mode::Game
        } else if daily_on() {
            Mode::Daily
        } else {
            Mode::Off
        };
        let mut front = 0;
        let again = !care.refused.is_empty() && tried.elapsed() >= RETRY;
        if mode != Mode::Off || !care.held.is_empty() || again {
            let had = care.held.len() + care.refused.len();
            let procs = snapshot();
            if procs.is_empty() {
                thread::sleep(TICK); // Windows gave no list: that is not "everything ended"
                continue;
            }
            front = front_pid();
            let name = procs.iter().find(|p| p.key.0 == front).map(|p| p.name.as_str()).unwrap_or_default();
            let mut acts = care.step(&Round {
                now: start.elapsed().as_nanos() as u64 / 100,
                mode,
                front: (front, name),
                procs: &procs,
                before: &|k| before(k, &windows),
            });
            if again {
                acts.extend(care.retry());
                tried = Instant::now();
            }
            let quiet = acts.is_empty();
            let stopped = STOPPED.lock().unwrap_or_else(PoisonError::into_inner);
            if *stopped {
                return;
            }
            care.carry_out(acts);
            if quiet && care.held.len() + care.refused.len() != had {
                care.save(); // one of them ended
            }
        } else if care.mode != Mode::Off {
            care = Care { refused: std::mem::take(&mut care.refused), ..Default::default() };
        }
        let tick = Instant::now();
        while let Some(left) = TICK.checked_sub(tick.elapsed()).filter(|d| !d.is_zero()) {
            if care.held.is_empty() {
                thread::sleep(left);
                continue;
            }
            thread::sleep(left.min(FRONT_TICK));
            let now = front_pid();
            if now != front {
                front = now;
                let acts = care.came_to_front((now, &name_of(now)), &snapshot());
                let stopped = STOPPED.lock().unwrap_or_else(PoisonError::into_inner);
                if *stopped {
                    return;
                }
                care.carry_out(acts);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 10_000_000; // one second
    const PLAIN: Before = Before { prio: NORMAL_PRIORITY_CLASS, power: Some((0, 0)), windows: false };
    const ECO: Held = Held { prio: None, power: (0, 0) };
    const APP: Key = (100, 1);

    fn back(held: Held) -> Act {
        Act::Restore(APP, held, "app.exe".into())
    }

    fn one(name: &str, key: Key, parent: u32) -> Vec<Proc> {
        vec![Proc { key, parent, name: name.into(), cpu: 0 }]
    }

    #[test]
    fn a_list_that_cannot_be_written_is_noticed() {
        let f = std::env::temp_dir().join(format!("winrust-eco-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&f);
        assert!(writable(&f));
        assert!(!f.exists());
        std::fs::write(&f, "1|2|0|0|0|a.exe\n").unwrap();
        assert!(writable(&f));
        let lock = std::os::windows::fs::OpenOptionsExt::share_mode(std::fs::OpenOptions::new().read(true), 1).open(&f);
        assert!(!writable(&f)); // another program lets it only be read
        drop(lock);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "1|2|0|0|0|a.exe\n");
        std::fs::remove_file(&f).unwrap();
    }

    /// A PC on paper: programs with a load, a clock, and what the rule asked for.
    struct Pc {
        care: Care,
        now: u64,
        mode: Mode,
        front: (u32, &'static str),
        procs: Vec<(Key, &'static str, u64)>,
        load: f64, // cores that every program uses
        before: Option<Before>,
    }

    impl Pc {
        fn new(mode: Mode, name: &'static str) -> Pc {
            let procs = vec![(APP, name, 0)];
            let mut pc = Pc {
                care: Care::default(),
                now: 0,
                mode,
                front: (9, "front.exe"),
                procs,
                load: 1.0,
                before: Some(PLAIN),
            };
            assert_eq!(pc.run(0), [], "the first round only starts the mode");
            pc
        }
        /// Lets `secs` pass in ticks of 5 s, then returns everything that was asked for.
        fn run(&mut self, secs: u64) -> Vec<Act> {
            let mut acts = vec![];
            for i in 0..=secs / 5 {
                if i > 0 {
                    self.now += 5 * S;
                    self.procs.iter_mut().for_each(|p| p.2 += (5.0 * S as f64 * self.load) as u64);
                } else if secs > 0 {
                    continue;
                }
                let procs: Vec<Proc> =
                    self.procs.iter().map(|p| Proc { key: p.0, parent: 0, name: p.1.into(), cpu: p.2 }).collect();
                let before = self.before;
                acts.extend(self.care.step(&Round {
                    now: self.now,
                    mode: self.mode,
                    front: self.front,
                    procs: &procs,
                    before: &|_| before,
                }));
            }
            acts
        }
    }

    #[test]
    fn a_minute_of_work_in_the_background_is_held_once() {
        let mut pc = Pc::new(Mode::Daily, "app.exe");
        assert_eq!(pc.run(60), [], "the first reading is only a start");
        assert_eq!(pc.run(5), [Act::Hold(APP, ECO)], "efficiency mode only: the priority stays");
        assert_eq!(pc.run(120), []);
    }

    #[test]
    fn a_short_peak_or_a_light_load_is_not() {
        let mut pc = Pc::new(Mode::Daily, "app.exe");
        for _ in 0..4 {
            pc.load = 8.0;
            assert_eq!(pc.run(50), []);
            pc.load = 0.1;
            assert_eq!(pc.run(5), [], "a pause starts the minute over");
        }
        pc.load = 0.4;
        assert_eq!(pc.run(300), []);
    }

    #[test]
    fn the_program_in_use_and_its_other_processes_are_left_alone() {
        let mut pc = Pc::new(Mode::Daily, "app.exe");
        pc.front = (9, "app.exe");
        assert_eq!(pc.run(300), []);
        pc.front = (9, "front.exe");
        assert_eq!(pc.run(55), [], "its minute starts when it leaves the front");
    }

    #[test]
    fn a_look_between_two_rounds_starts_the_minute_over() {
        let mut pc = Pc::new(Mode::Daily, "app.exe");
        pc.run(55);
        assert_eq!(pc.care.came_to_front((APP.0, "app.exe"), &one("app.exe", APP, 0)), []);
        assert_eq!(pc.run(55), []);
    }

    #[test]
    fn a_tool_running_in_the_terminal_in_front_is_part_of_it() {
        let procs = |front: &str, tool_born| {
            [one(front, (9, 5), 1), one("shell.exe", (10, 6), 9), one("ffmpeg.exe", (11, tool_born), 10)]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
        };
        let using = |front, born| in_use((9, front), Mode::Daily, &procs(front, born));
        assert_eq!(using("terminal.exe", 7), HashSet::from([9, 10, 11]));
        assert_eq!(using("terminal.exe", 3), HashSet::from([9, 10]), "older than its parent: a number given out again");
        assert_eq!(using("explorer.exe", 7), HashSet::from([9]), "Explorer starts everything");
        let mut below = procs("terminal.exe", 7);
        below[1].name = "explorer.exe".into();
        let using = in_use((9, "terminal.exe"), Mode::Daily, &below);
        assert_eq!(using, HashSet::from([9, 10]), "also when the terminal started it");

        let mut care = Care::resume(vec![((11, 7), ECO, "ffmpeg.exe".into())]);
        let acts = care.came_to_front((9, "terminal.exe"), &procs("terminal.exe", 7));
        assert_eq!(acts, [Act::Restore((11, 7), ECO, "ffmpeg.exe".into())]);
    }

    #[test]
    fn a_console_shown_in_the_terminal_in_front_is_part_of_it() {
        let mut procs = one(TERMINAL, (9, 5), 1);
        procs.extend(one("explorer.exe", (2, 1), 1));
        procs.extend(one("cmd.exe", (10, 4), 2)); // opened from Explorer, handed to the terminal
        procs.extend(one("ffmpeg.exe", (11, 6), 10));
        procs.extend(one("app.exe", (12, 6), 2));
        assert_eq!(in_use((9, TERMINAL), Mode::Daily, &procs), HashSet::from([9, 10, 11]));
        assert_eq!(in_use((12, "app.exe"), Mode::Daily, &procs), HashSet::from([12]));
    }

    #[test]
    fn what_windows_refused_to_give_back_waits_apart() {
        let mut pc = Pc::new(Mode::Daily, "app.exe");
        pc.care.refused.insert(APP, (ECO, "app.exe".into()));
        assert_eq!(pc.run(300), [], "not held a second time: what it had before would be lost");
        assert_eq!(pc.care.retry(), [back(ECO)]);
        pc.care.refused.insert(APP, (ECO, "app.exe".into()));
        pc.procs.clear();
        pc.run(5);
        assert_eq!(pc.care.retry(), [], "it ended");
    }

    #[test]
    fn who_is_never_held() {
        for name in ["rustc.exe", "vmmemwsl", "chrome.exe", "zoom.exe", "spotify.exe", "dwm.exe", "rust-explorer.exe"] {
            assert_eq!(Pc::new(Mode::Daily, name).run(300), [], "{name}");
        }
        let eco = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
        for before in [
            None,
            Some(Before { windows: true, ..PLAIN }),
            Some(Before { power: Some((eco, eco)), ..PLAIN }), // efficiency mode chosen
            Some(Before { power: Some((eco, 0)), ..PLAIN }),   // full speed chosen
            Some(Before { power: None, ..PLAIN }),
            Some(Before { prio: IDLE_PRIORITY_CLASS, ..PLAIN }), // gives way already
            Some(Before { prio: REALTIME_PRIORITY_CLASS, ..PLAIN }),
        ] {
            let mut pc = Pc::new(Mode::Daily, "app.exe");
            pc.before = before;
            assert_eq!(pc.run(300), [], "{before:?}");
        }
    }

    #[test]
    fn back_in_front_or_switched_off_it_gets_everything_back() {
        let held = || {
            let mut pc = Pc::new(Mode::Daily, "app.exe");
            assert_eq!(pc.run(65).len(), 1);
            pc
        };
        let mut pc = held();
        let other = pc.care.came_to_front((7, "app.exe"), &one("app.exe", APP, 0));
        assert_eq!(other, [back(ECO)], "another process of the same program");
        let mut pc = held();
        pc.front = (APP.0, "app.exe");
        assert_eq!(pc.run(5), [back(ECO)]);
        let mut pc = held();
        pc.mode = Mode::Off;
        assert_eq!(pc.run(5), [back(ECO)]);
        assert_eq!(pc.run(300), []);
    }

    #[test]
    fn a_process_that_ended_or_whose_number_was_given_out_again_is_forgotten() {
        let mut pc = Pc::new(Mode::Daily, "app.exe");
        pc.run(65);
        pc.procs = vec![((APP.0, 2), "other.exe", 0)];
        assert_eq!(pc.run(55), [], "the new one starts from zero");
        assert!(pc.care.held.is_empty());
        pc.mode = Mode::Off;
        assert_eq!(pc.run(5), []);
    }

    #[test]
    fn the_game_profile_acts_at_once_and_wins() {
        let idle = Held { prio: Some(NORMAL_PRIORITY_CLASS), power: (0, 0) };
        let mut pc = Pc::new(Mode::Game, "chrome.exe");
        assert_eq!(pc.run(10), [Act::Hold(APP, idle)], "a browser too, and idle priority");
        pc.mode = Mode::Daily;
        assert_eq!(pc.run(5), [Act::Restore(APP, idle, "chrome.exe".into())], "out of the profile: what it had before");
        assert_eq!(pc.run(300), [], "every day a browser is left alone");

        let mut pc = Pc::new(Mode::Daily, "app.exe");
        pc.run(65);
        pc.mode = Mode::Game;
        assert_eq!(pc.run(5), [back(ECO)], "given back before the other rule looks at it");
        assert_eq!(pc.run(10), [Act::Hold(APP, idle)]);

        let mut pc = Pc::new(Mode::Game, "app.exe");
        pc.before = Some(Before { prio: HIGH_PRIORITY_CLASS, ..PLAIN });
        assert_eq!(pc.run(10), [Act::Hold(APP, idle)], "high goes back to normal");
        assert_eq!(Pc::new(Mode::Game, "discord.exe").run(60), []);
    }

    #[test]
    fn a_restarted_bar_gives_back_what_the_last_one_held() {
        let all = [
            (APP, ECO, "app.exe".to_string()),
            ((7, u64::MAX), Held { prio: Some(NORMAL_PRIORITY_CLASS), power: (4, 4) }, "b c.exe".to_string()),
        ];
        let text = write_held(all.iter().map(|h| (h.0, h.1, h.2.as_str())));
        assert_eq!(read_held(&text), all);
        assert_eq!(
            read_held("junk\n1|2\n1|2|256|0|0|a\n1|2|128|0|0|a\n-1|2|0|0|0|a\n"),
            [],
            "nothing above a normal start"
        );
        for mode in [Mode::Off, Mode::Daily, Mode::Game] {
            let mut care = Care::resume(read_held(&text));
            let r = Round { now: 0, mode, front: (0, ""), procs: &[], before: &|_| None };
            assert_eq!(care.step(&r).len(), 2, "{mode:?}");
            assert_eq!(care.step(&r), []);
        }
    }

    #[test]
    fn names_are_compared_in_lower_case() {
        assert!(KEEP.iter().chain(KEEP_DAILY).all(|k| k.to_lowercase() == *k));
        assert!(KEEP_DAILY.iter().all(|k| !k.ends_with(".exe")));
        assert!(windows_dir().ends_with("\\") && windows_dir().len() > 4);
    }

    /// The real calls, on a program of our own that only waits.
    #[test]
    fn holds_and_gives_back_a_real_process() {
        use std::os::windows::process::CommandExt;
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn()
            .unwrap();
        let born = crate::usage::processes().iter().find(|p| p.pid == child.id()).unwrap().born;
        let k = (child.id(), born);
        let now = || with(k, |h| (unsafe { GetPriorityClass(h) }, power(h).unwrap())).unwrap();
        let was = now();
        let held = Held { prio: Some(was.0), power: was.1 };
        let seen = (before(k, &windows_dir()), hold(k, held), now());
        let given_back = restore(k, held);
        let after = now();
        let daily = Held { prio: None, ..held };
        hold(k, daily);
        with(k, |h| unsafe { SetPriorityClass(h, IDLE_PRIORITY_CLASS) }); // what the task manager's efficiency mode does
        restore(k, daily);
        let chosen = now();
        let stranger = with((k.0, born + 1), |_| ()).is_none();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(seen.0.unwrap().windows, "ping is Windows' own");
        assert_eq!((seen.1, seen.2), (true, (IDLE_PRIORITY_CLASS, efficient(was.1))));
        assert_eq!((given_back, after), (true, was));
        assert_eq!(chosen, (IDLE_PRIORITY_CLASS, efficient(was.1)), "the user's choice since then stays");
        assert!(stranger, "the same number with another creation time is not touched");
    }

    /// What one look at all processes costs; prints, checks nothing: `cargo test ... cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn cost_of_a_round() {
        let mut care = Care::default();
        let windows = windows_dir();
        let start = Instant::now();
        let mut asked = 0;
        for i in 0..200 {
            let procs = snapshot();
            let r = Round {
                now: i * 5 * S,
                mode: Mode::Daily,
                front: (front_pid(), "x"),
                procs: &procs,
                before: &|k| before(k, &windows),
            };
            asked += care.step(&r).len();
        }
        println!("{:?} per round, {asked} asked for", start.elapsed() / 200);
    }
}
