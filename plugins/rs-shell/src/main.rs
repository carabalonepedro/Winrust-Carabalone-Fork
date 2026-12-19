// rs-shell              run as the user's shell: wallpaper, Run keys + Startup folders, topbar (restarted when it dies),
//                       explorer.exe as the fallback shell if topbar keeps dying
// rs-shell --enable     make it THIS user's shell (HKCU Winlogon\Shell; other users and the system are untouched)
// rs-shell --disable    back to the normal shell (deletes that one value)
// rs-shell --dry-run    print what it would start, change nothing
// rs-shell --overlay    run NEXT TO explorer.exe (it stays the shell): topbar + desktop + keep the bar alive. Started at logon by the "rs-overlay" scheduled task (HKCU Run as the fallback).
// Put it next to topbar.exe. Recovery from a black screen: Ctrl+Alt+Del -> Task Manager -> run explorer.exe,
// then `rs-shell --disable`; or sign in as another admin and run `reg delete` on the key printed by --enable.
// Also: starts `rust-explorer.exe --desktop` (desktop icons), Win+D = show desktop / bring the windows back (winrust-common),
// Win+E = file manager (rust-explorer.exe if next to us). Put rust-explorer.exe next to rs-shell.exe.
// A windowed program: as a console one, each sign-in opened a black command window before it could be let go of.
// shortcuts: Win+D only minimizes ordinary top-level windows (no per-monitor / virtual-desktop logic),
// Run/Startup entries are started through `cmd /c start` (no RunOnce, no startup-delay rules, no disabled-list in
// StartupApproved), topbar's "open" still shells out to explorer.exe for /select; upgrade when those matter.
#![windows_subsystem = "windows"]
use std::{
    collections::HashSet,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT},
        UI::{
            Input::KeyboardAndMouse::{MOD_NOREPEAT, MOD_WIN, RegisterHotKey},
            WindowsAndMessaging::*,
        },
    },
    core::BOOL,
};
use winrust_common::reg;

const WINLOGON: &str = r"HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon";
const NO_WINDOW: u32 = 0x0800_0000;

/// A Command with null std handles. The shell has no console and so no valid ones, and spawn() inheriting
/// them fails with "The handle is invalid" (this broke every start the first time).
fn quiet(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut c = Command::new(program);
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    c
}

fn reg(args: &[&str]) -> Option<String> {
    let o = Command::new("reg").args(args).creation_flags(NO_WINDOW).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

type Values = [(String, u32, Vec<u8>)];

/// (value name, command) pairs of a Run key's values (`reg::values`); empty commands are left out.
fn parse_run_named(vals: &Values) -> Vec<(String, String)> {
    vals.iter()
        .filter_map(|(n, ty, b)| {
            Some((n.clone(), reg::text(*ty, b)?.trim().to_string())).filter(|(_, v)| !v.is_empty())
        })
        .collect()
}

/// Names (lowercase) the user turned off in Task Manager's Startup tab: under StartupApproved each entry is a
/// REG_BINARY whose first byte is even when enabled (02, 06) and odd when disabled (03, 07). Explorer skips those.
fn parse_disabled(vals: &Values) -> HashSet<String> {
    vals.iter()
        .filter(|(_, ty, b)| *ty == 3 && b.first().is_some_and(|f| f & 1 == 1))
        .map(|(n, _, _)| n.to_lowercase())
        .collect()
}

const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

/// The exe a Run command line points at, %VARS% expanded; None when it is not an .exe we can tell apart (scripts, URIs).
fn exe_path(cmd: &str) -> Option<String> {
    let mut c = cmd.trim().to_string();
    while let Some(a) = c.find('%') {
        let b = c[a + 1..].find('%')?;
        let val = std::env::var(&c[a + 1..a + 1 + b]).ok()?;
        c = format!("{}{}{}", &c[..a], val, &c[a + b + 2..]);
    }
    let path = match c.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?.to_string(),
        None => c[..c.to_lowercase().find(".exe")? + 4].to_string(),
    };
    path.to_lowercase().ends_with(".exe").then_some(path)
}

fn entry_line(c: &str) -> String {
    let c = c.trim();
    if !c.starts_with('"') && (PathBuf::from(c).is_absolute() || c.starts_with('%')) {
        for (i, _) in c.match_indices('.') {
            if c.get(i..i + 4).is_some_and(|e| e.eq_ignore_ascii_case(".exe")) {
                let (path, args) = c.split_at(i + 4);
                if args.is_empty() || args.starts_with(char::is_whitespace) {
                    return format!(r#""{path}"{args}"#);
                }
            }
        }
    }
    c.to_owned()
}

fn start_entry(c: &str) -> std::io::Result<std::process::Child> {
    quiet("cmd").raw_arg(format!(r#"/d /c start "" /b {}"#, entry_line(c))).creation_flags(NO_WINDOW).spawn()
}

#[test]
fn startup_preserves_arguments() {
    let quoted = r#""C:\Program Files\App.exe" --file "a b""#;
    assert_eq!(entry_line(r#"C:\Program Files\App.exe --file "a b""#), quoted);
    assert_eq!(entry_line(quoted), quoted);
}

/// Everything the shell should start at logon.
fn autostart() -> Vec<String> {
    let mut v = vec![];
    let off = |key: String| parse_disabled(&reg::values(&key));
    // each Run key with the StartupApproved list Task Manager keeps for it; 32-bit programs register under WOW6432Node
    let runs = [
        (r"HKLM\Software\Microsoft\Windows\CurrentVersion\Run", format!(r"HKLM\{APPROVED}\Run")),
        (r"HKLM\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run", format!(r"HKLM\{APPROVED}\Run32")),
        (r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", format!(r"HKCU\{APPROVED}\Run")),
    ];
    for (key, approved) in runs {
        let disabled = off(approved);
        v.extend(
            parse_run_named(&reg::values(key))
                .into_iter()
                .filter(|(n, _)| !disabled.contains(&n.to_lowercase()))
                .map(|(_, c)| c),
        );
    }
    let dirs = [
        (
            std::env::var("APPDATA").map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs\Startup")),
            format!(r"HKCU\{APPROVED}\StartupFolder"),
        ),
        (
            std::env::var("ProgramData")
                .map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs\StartUp")),
            format!(r"HKLM\{APPROVED}\StartupFolder"),
        ),
    ];
    for (d, approved) in dirs {
        let Ok(d) = d else { continue };
        let disabled = off(approved); // Startup folder items are listed by file name
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if name == "desktop.ini" || disabled.contains(&name) {
                continue;
            }
            v.push(format!("\"{}\"", e.path().display()));
        }
    }
    // the same program in the 64- and 32-bit keys starts once
    let mut seen = HashSet::new();
    v.retain(|c| seen.insert(c.to_lowercase()));
    v.retain(|c| !c.to_lowercase().contains("rs-shell")); // never start ourselves twice
    // topbar's own helper (reshell) is started from our folder below, not from the Run entry that points into Program Files
    v.retain(|c| !c.to_lowercase().contains(r"\topbar\"));
    // a Run entry whose exe is gone is skipped silently by explorer; `cmd /c start` would pop an error dialog (Rave did)
    v.retain(|c| program_of(c).is_none_or(|p| std::path::Path::new(&p).exists()));
    v
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())).unwrap_or_default()
}

/// An exe next to us, else the one the topbar plugin installed (the rust-explorer plugin keeps only its own files in its folder).
fn find_exe(name: &str) -> PathBuf {
    let own = dir().join(name);
    if own.exists() {
        return own;
    }
    PathBuf::from(std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into()))
        .join("topbar")
        .join(name)
}

fn bar_up() -> bool {
    unsafe { !FindWindowW(wide("topbar").as_ptr(), std::ptr::null()).is_null() }
}

/// Explorer is not the shell, so the dialogs it normally places (Windows' "How do you want to open this file?" chooser,
/// Properties, ...) can be created at (0,0) or off the monitor and get clipped (#191). Pull a shown top-level window back
/// inside its monitor when it sticks out. Small windows only, so a maximized or full-screen one is never touched.
unsafe fn keep_inside(h: HWND) {
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow,
    };
    unsafe {
        if h.is_null() || IsWindowVisible(h) == 0 || IsIconic(h) != 0 || IsZoomed(h) != 0 {
            return;
        }
        if GetAncestor(h, GA_ROOT) != h {
            return;
        } // top-level only: a child's rectangle is relative to its parent
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(h, &mut r) == 0 || r.right <= r.left || r.bottom <= r.top {
            return;
        }
        // not on any monitor at all = parked there on purpose; a tool or no-activate window (bars, popups sliding in) is no dialog
        if MonitorFromWindow(h, MONITOR_DEFAULTTONULL).is_null() {
            return;
        }
        if GetWindowLongW(h, GWL_EXSTYLE) as u32 & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0 {
            return;
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi) == 0 {
            return;
        }
        let a = mi.rcWork;
        if r.right - r.left > a.right - a.left || r.bottom - r.top > a.bottom - a.top {
            return;
        } // bigger than the screen: not a stray dialog
        let x = r.left.min(a.right - (r.right - r.left)).max(a.left);
        let y = r.top.min(a.bottom - (r.bottom - r.top)).max(a.top);
        if (x, y) != (r.left, r.top) {
            SetWindowPos(h, ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

/// Keeps stray dialogs on screen for sessions without Explorer. A WinEvent hook, not a poll: nothing runs until a window
/// shows, and only that window is looked at. Installed on its own thread, which pumps the messages the hook needs.
fn watch_stray_windows() {
    use windows_sys::Win32::UI::Accessibility::SetWinEventHook;
    unsafe extern "system" fn on_show(
        _hook: *mut std::ffi::c_void,
        _event: u32,
        h: HWND,
        id_object: i32,
        id_child: i32,
        _thread: u32,
        _time: u32,
    ) {
        if id_object == OBJID_WINDOW && id_child == CHILDID_SELF as i32 {
            unsafe { keep_inside(h) };
        }
    }
    thread::spawn(|| unsafe {
        SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_SHOW,
            ptr::null_mut(),
            Some(on_show),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    });
}

/// A minimized window left on screen (or minimized before the hide setting was applied) shows as a caption stub on
/// the desktop: park it where Windows itself parks hidden minimized windows.
unsafe extern "system" fn park(h: HWND, _: LPARAM) -> BOOL {
    unsafe {
        if IsWindowVisible(h) != 0 && IsIconic(h) != 0 {
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(h, &mut r);
            if r.left > -30000 {
                SetWindowPos(h, ptr::null_mut(), -32000, -32000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        1
    }
}

/// HKCU\Control Panel\Desktop\WallPaper through the registry API: `reg query` prints in the OEM code page, which garbled
/// non-ASCII paths (a Cyrillic user name), and REG_EXPAND_SZ came back unexpanded.
/// Shell mode only: without explorer's transcoder the system desktop paints only BMP. Next to Explorer (`--overlay`) the
/// system wallpaper is never touched: Explorer shows the original itself.
fn set_wallpaper() {
    let Some(path) = winrust_common::wallpaper::bmp(false) else { return };
    unsafe { SystemParametersInfoW(0x14, 0, wide(&path.to_string_lossy()).as_ptr() as _, 0) }; // SPI_SETDESKWALLPAPER
}

/// Appends a line to %LOCALAPPDATA%\rs-shell\log.txt: a shell has no console, so this is the only way to see what it did.
fn log(msg: &str) {
    use std::io::Write;
    let Ok(base) = std::env::var("LOCALAPPDATA") else { return };
    let dir = PathBuf::from(base).join("rs-shell");
    let _ = std::fs::create_dir_all(&dir);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("log.txt")) {
        let _ = writeln!(f, "[{t}] {msg}");
    }
}

fn run_shell() {
    log("start");
    start_app_runtime();
    watch_stray_windows(); // Explorer is gone here: keep its dialogs (the "open this file" chooser) on screen (#191)
    // without explorer a minimized window is drawn as a little caption stub on the desktop (apps started with
    // --minimized left grey rectangles over the icons): hide them, the bar lists the windows anyway
    let mut mm = MINIMIZEDMETRICS {
        cbSize: size_of::<MINIMIZEDMETRICS>() as u32,
        iWidth: 0,
        iHorzGap: 0,
        iVertGap: 0,
        iArrange: ARW_HIDE,
    };
    unsafe { SystemParametersInfoW(SPI_SETMINIMIZEDMETRICS, mm.cbSize, &mut mm as *mut _ as _, 0) };
    // the desktop is blank without explorer: repaint the user's wallpaper (again below, once the session has settled)
    thread::spawn(set_wallpaper); // the first conversion takes a second or two; do not hold up autostart
    let list = autostart();
    log(&format!("autostart: {} entries", list.len()));
    for c in list {
        let r = start_entry(&c);
        log(&format!("start {c} -> {:?}", r.map(|_| ())));
    }
    thread::sleep(Duration::from_secs(4)); // topbar may already have been started by its own Run entry
    set_wallpaper();
    // no bar yet (its logon task is gone in user mode): start it and its hotkey helper from our folder, with our normal rights
    if !bar_up() {
        log(&format!("topbar spawn -> {:?}", quiet(find_exe("topbar.exe")).spawn().map(|_| ())));
    }
    let hotkeys = find_exe("reshell.exe"); // lives in topbar's folder, not ours
    if hotkeys.exists() {
        log(&format!("reshell spawn -> {:?}", quiet(&hotkeys).spawn().map(|_| ())));
    }
    let desktop = dir().join("rust-explorer.exe");
    // the rust-explorer desktop: class "Progman" (so Wallpaper Engine finds it), title "rs-desktop" (explorer's is "Program Manager")
    let desktop_up = || unsafe { !FindWindowW(wide("Progman").as_ptr(), wide("rs-desktop").as_ptr()).is_null() };
    log(&format!("desktop exe {} exists={} up={}", desktop.display(), desktop.exists(), desktop_up()));
    if desktop.exists() && !desktop_up() {
        log(&format!("desktop spawn -> {:?}", quiet(&desktop).arg("--desktop").spawn().map(|_| ())));
    }
    // the supervisor runs on its own thread; this one owns the hotkeys (RegisterHotKey needs the thread's message loop)
    thread::spawn(supervise);
    hotkey_loop();
}

/// Win+D (show desktop) and Win+E (file manager) for sessions where Explorer is not the shell. Never returns.
fn hotkey_loop() {
    unsafe {
        RegisterHotKey(ptr::null_mut(), 1, MOD_WIN | MOD_NOREPEAT, 'D' as u32);
        RegisterHotKey(ptr::null_mut(), 2, MOD_WIN | MOD_NOREPEAT, 'E' as u32);
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, ptr::null_mut(), 0, 0) > 0 {
            match (m.message == WM_HOTKEY).then_some(m.wParam) {
                Some(1) => winrust_common::desktop::toggle(),
                Some(2) => {
                    let fm = dir().join("rust-explorer.exe");
                    let _ = quiet(if fm.exists() { fm } else { "explorer.exe".into() }).spawn();
                }
                _ => {}
            }
        }
    }
}

/// Keeps topbar alive; if it will not stay up, hands the session to explorer.exe and ends the shell.
fn supervise() {
    let (mut starts, mut since, mut misses) = (0, Instant::now(), 0);
    loop {
        unsafe { EnumWindows(Some(park), 0) };
        if bar_up() {
            misses = 0;
        } else {
            misses += 1;
        }
        if misses >= 6 {
            // ~6 s: the loop ticks every second now
            if since.elapsed() > Duration::from_secs(120) {
                (starts, since) = (0, Instant::now());
            }
            starts += 1;
            if starts > 3 || quiet(find_exe("topbar.exe")).spawn().is_err() {
                // topbar will not stay up: hand the session to explorer so the user is never left with nothing
                let _ = quiet(find_exe("topbar.exe")).arg("--restore").creation_flags(NO_WINDOW).status();
                let _ = quiet("explorer.exe").spawn();
                std::process::exit(0);
            }
            misses = 0;
        }
        thread::sleep(Duration::from_secs(1));
    }
}

/// `rs-shell --overlay`: runs next to explorer.exe, which stays the real shell (Win+D / Win+E / wallpaper / Run keys are
/// its job). Starts topbar and the rust-explorer desktop on top of it and keeps the bar alive. Started from the user's
/// Run key, so it can live in a folder the user owns (Windows stopped starting our own shell at logon).
/// The rust-explorer plugin's "replace Explorer" switch (HKCU\Software\rs-shell\ReplaceExplorer = 1).
fn replace_on() -> bool {
    winrust_common::reg::get_dword(r"HKCU\Software\rs-shell", "ReplaceExplorer") == Some(1)
}

/// Wallpaper/desktop organisers need Explorer's actual shell, not a second Progman
/// painted over it. NativeDesktop overrides replacement AND suppresses our desktop.
/// Keeping Explorer alive alone would still leave two competing desktop surfaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DesktopPolicy {
    replace: bool,
    custom_desktop: bool,
}

impl DesktopPolicy {
    fn new(replace: bool, native: bool) -> Self {
        Self { replace: replace && !native, custom_desktop: !native }
    }
}

/// Ends the Explorer that runs as the shell (started without arguments). Folder windows (started with a path) and the COM
/// host (`/factory ... -Embedding`) are other explorer.exe processes and keep running.
fn kill_shell_explorer() {
    winrust_common::proc::kill_shell_explorers();
    log("explorer shell stopped");
}

/// How long after the overlay starts Explorer may be ended even without the markers below: newer Windows builds (26300)
/// no longer write them, and the overlay then waited forever. Explorer gets through the autostart well within this.
const AUTOSTART_GRACE: Duration = Duration::from_secs(90);

/// How long Explorer must have started no new program before it may go. It starts the autostart one program at a time,
/// about a second apart (up to 4 s between the Run keys and the Startup folder on a Windows 10 PC).
const AUTOSTART_QUIET: Duration = Duration::from_secs(8);
/// The same while programs of the autostart have not been seen yet.
const AUTOSTART_SLOW: Duration = Duration::from_secs(30);

/// True once Explorer has begun this session's Run keys and Startup folder. The overlay starts at logon (a scheduled task),
/// before Explorer gets to them: ending Explorer earlier would lose the user's autostart apps. Explorer writes each marker
/// just before its pass, not after it (StartupHasBeenRun 30 ms before the first Startup folder app), so a marker alone
/// does not mean the programs are running: `may_end_explorer` also waits until Explorer stops starting new ones.
fn startup_run() -> bool {
    let mut sid = 0;
    unsafe { windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId(std::process::id(), &mut sid) };
    let k = format!(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo\{sid}");
    // read in place: this runs every 3 s during logon (it started two reg.exe processes each time)
    ["RunStuffHasBeenRun", "StartupHasBeenRun"].iter().all(|n| winrust_common::reg::exists(&format!(r"{k}\{n}"), None))
}

/// What Explorer's autostart should leave running: the exe names (lowercase) of the entries we can recognise, and how many
/// we cannot (Startup folder shortcuts, scripts, URIs).
fn expected_autostart(list: &[String]) -> (Vec<String>, usize) {
    let exes: Vec<String> = list.iter().filter_map(|c| started_exe(c)).collect();
    let untracked = list.len() - exes.len();
    (exes, untracked)
}

/// The exe name (lowercase) an autostart entry leaves running.
fn started_exe(c: &str) -> Option<String> {
    // Squirrel apps (Discord, Slack...) autostart as `Update.exe --processStart "App.exe"`: Update.exe quits at once,
    // the app is what keeps running
    let lc = c.to_lowercase();
    if let Some(i) = lc.find("--processstart") {
        let app = c[i + "--processstart".len()..].trim_start().trim_start_matches('"');
        return app.split(['"', ' ']).next().filter(|a| a.to_lowercase().ends_with(".exe")).map(str::to_lowercase);
    }
    let path = program_of(c)?;
    let name = std::path::Path::new(&path).file_name()?.to_string_lossy().to_lowercase();
    name.ends_with(".exe").then_some(name)
}

/// The local path a shortcut points at (MS-SHLLINK: LinkInfo's LocalBasePath); None for Store apps and the like. Only its
/// file name is used, so the 8-bit form is enough.
fn link_target(b: &[u8]) -> Option<String> {
    let u16_at = |i: usize| Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize);
    let u32_at = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize);
    let flags = u32_at(0x14)?;
    if u32_at(0)? != 0x4C || flags & 2 == 0 {
        return None;
    }
    let info = 0x4C + if flags & 1 != 0 { 2 + u16_at(0x4C)? } else { 0 };
    if u32_at(info + 8)? & 1 == 0 {
        return None; // on the network
    }
    let path = b.get(info.checked_add(u32_at(info + 16)?)?..)?;
    let end = path.iter().position(|c| *c == 0)?;
    (end > 0).then(|| ansi(&path[..end]))
}

/// Text in the system's 8-bit code page.
fn ansi(b: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{CP_ACP, MultiByteToWideChar};
    let mut w = vec![0u16; b.len()];
    let n = unsafe { MultiByteToWideChar(CP_ACP, 0, b.as_ptr(), b.len() as i32, w.as_mut_ptr(), w.len() as i32) };
    String::from_utf16_lossy(&w[..n.max(0) as usize])
}

/// The program an autostart entry runs: its own path, or where its shortcut points.
fn program_of(c: &str) -> Option<String> {
    let file = c.trim().trim_matches('"');
    if file.to_lowercase().ends_with(".lnk") { link_target(&std::fs::read(file).ok()?) } else { exe_path(c) }
}

/// Its manifest asks for administrator: Explorer never starts such a program at sign-in, it would open a prompt.
fn wants_admin(exe: &str) -> bool {
    use windows_sys::Win32::System::LibraryLoader::*;
    let id = |n: usize| n as *const u16;
    unsafe {
        let m = LoadLibraryExW(
            wide(exe).as_ptr(),
            ptr::null_mut(),
            LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE,
        );
        if m.is_null() {
            return false;
        }
        let r = FindResourceW(m, id(1), id(24)); // 24: RT_MANIFEST
        let (p, n) = (LockResource(LoadResource(m, r)), SizeofResource(m, r) as usize);
        let yes = !r.is_null()
            && !p.is_null()
            && String::from_utf8_lossy(std::slice::from_raw_parts(p.cast::<u8>(), n)).contains("requireAdministrator");
        windows_sys::Win32::Foundation::FreeLibrary(m);
        yes
    }
}

/// This session began a moment ago: Explorer is about to go through the autostart. Not so when an update starts us anew in
/// the middle of the day, and then a program that is not running is one the user closed.
fn just_signed_in() -> bool {
    signed_in_for().is_some_and(|t| t < Duration::from_secs(180))
}

/// How long ago this session began.
fn signed_in_for() -> Option<Duration> {
    use windows_sys::Win32::System::RemoteDesktop::*;
    let (mut p, mut n) = (ptr::null_mut(), 0u32);
    let ok = unsafe {
        WTSQuerySessionInformationW(ptr::null_mut(), WTS_CURRENT_SESSION, WTSSessionInfo, &mut p, &mut n) != 0
    };
    if !ok || p.is_null() {
        return None;
    }
    let (mut logon, mut now) = (0, 0);
    unsafe {
        if n as usize >= size_of::<WTSINFOW>() {
            let i = p.cast::<WTSINFOW>().read_unaligned();
            (logon, now) = (i.LogonTime, i.CurrentTime);
        }
        WTSFreeMemory(p.cast());
    }
    // 100 ns units
    (logon > 0).then(|| Duration::from_millis(((now - logon) / 10_000).max(0) as u64))
}

/// The installer's logon task starts the bar, with the rights it needs. Without one (user mode) it is ours to start.
/// (Its file: the registry's list of tasks is for administrators only, and the overlay runs without those rights.)
fn bar_has_task() -> bool {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    std::fs::File::open(PathBuf::from(root).join(r"System32\Tasks\topbar")).is_ok()
}

/// The bar was given up and Windows' taskbar is back: nothing may hide it again.
static GAVE_UP: AtomicBool = AtomicBool::new(false);

/// At a sign-in: how long the bar's own task has to bring it up before we start it ourselves.
const BAR_TASK: Duration = Duration::from_secs(25);
/// And how long Windows' taskbar stays hidden while ours is still on its way.
const BAR_LATE: Duration = Duration::from_secs(45);

fn wait_bar(max: Duration) {
    let t = Instant::now();
    while !bar_up() && t.elapsed() < max {
        thread::sleep(Duration::from_millis(50));
    }
}

/// Explorer's taskbar (the bar has a window of that class too).
fn explorer_taskbar() -> Option<HWND> {
    let class = wide("Shell_TrayWnd");
    let mut t = ptr::null_mut();
    loop {
        t = unsafe { FindWindowExW(ptr::null_mut(), t, class.as_ptr(), ptr::null()) };
        if t.is_null() {
            return None;
        }
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(t, &mut pid) };
        if winrust_common::proc::exe_name(pid).is_some_and(|n| n.eq_ignore_ascii_case("explorer.exe")) {
            return Some(t);
        }
    }
}

/// Sign-in: Windows' taskbar does not show first and then make way for ours. The bar takes over from here once it is up;
/// if it does not come, the user gets Windows' one back.
fn hide_taskbar_until_bar() {
    let t = Instant::now();
    while !bar_up() && !GAVE_UP.load(Relaxed) {
        let tray = explorer_taskbar();
        if t.elapsed() >= BAR_LATE {
            if let Some(h) = tray {
                unsafe { ShowWindow(h, SW_SHOWNA) };
            }
            log("the bar is late: Windows' taskbar shown again");
            return;
        }
        if let Some(h) = tray.filter(|&h| unsafe { IsWindowVisible(h) } != 0) {
            unsafe { ShowWindow(h, SW_HIDE) };
        }
        thread::sleep(Duration::from_millis(30));
    }
}

/// The names (lowercase) of the programs of this session: a service may carry the name of the app it belongs to.
fn session_programs() -> Vec<String> {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let session = |pid: u32| {
        let mut s = 0;
        (unsafe { ProcessIdToSessionId(pid, &mut s) } != 0).then_some(s)
    };
    let mine = session(std::process::id());
    let all = winrust_common::proc::list().into_iter();
    all.filter(|(pid, _)| session(*pid) == mine).map(|(_, n)| n.to_lowercase()).collect()
}

/// The expected exes that have not been seen running yet.
fn missing_autostart<'a>(expected: &'a [String], seen: &HashSet<String>) -> Vec<&'a str> {
    expected.iter().filter(|e| !seen.contains(*e)).map(String::as_str).collect()
}

/// Explorer may go once it has started the autostart: its markers say so (older builds), or every program we expect is
/// running and Explorer had its startup delay (~10 s; 30 s when there are entries we cannot watch, such as Startup
/// folder shortcuts, which it runs in the same pass), or the grace time ran out (an app that starts and quits at once).
/// In every case Explorer must have started nothing new for `quiet`: ending it in the middle of a pass loses the rest (#159).
/// While programs are missing it must be quiet for longer: on a cold morning Explorer took over 9 s from one to the next, was
/// ended in between, and Tailscale and six others never started.
fn may_end_explorer(
    markers: bool,
    since_start: Duration,
    all_running: bool,
    untracked: usize,
    quiet: Duration,
) -> bool {
    let settle = Duration::from_secs(if untracked > 0 { 30 } else { 15 });
    let enough = if all_running { AUTOSTART_QUIET } else { AUTOSTART_SLOW };
    quiet >= enough && (markers || since_start >= AUTOSTART_GRACE || (all_running && since_start >= settle))
}

/// When Explorer last started a program: `kids` are its children now, `seen` the ones of the last look. Returns the
/// new `last` (now if a child is new) and keeps `kids` as the next `seen`.
fn last_start(seen: &mut Vec<u32>, kids: Vec<u32>, last: Instant, now: Instant) -> Instant {
    let new = kids.iter().any(|k| !seen.contains(k));
    *seen = kids;
    if new { now } else { last }
}

/// Store apps (Calculator) need the immersive shell services Explorer hosted: without them activation fails with "Class not
/// registered" or a hidden window (#242). ShellAppRuntime provides them without an Explorer shell.
/// Only once Explorer is gone. True when one was started.
fn start_app_runtime() -> bool {
    if unsafe { !GetShellWindow().is_null() } {
        return false;
    }
    let Some(root) = std::env::var_os("SystemRoot") else { return false };
    let runtime = PathBuf::from(root).join(r"System32\ShellAppRuntime.exe");
    if !runtime.exists() || !winrust_common::settings::app_runtimes().is_empty() {
        return false;
    }
    let r = quiet(runtime).spawn().map(|p| p.id());
    log(&format!("ShellAppRuntime spawn -> {r:?}"));
    r.is_ok()
}

/// Gives the user Explorer back (with a normal, not elevated, token: the shell must never run elevated).
fn start_shell_explorer() {
    let r = winrust_common::proc::start_shell_explorer();
    log(&format!("explorer shell started -> {:?}", r.map(|_| ())));
}

/// Use the same desktop-session launcher as other WinRust programs: inheriting
/// an elevated overlay's token can break packaged shell experiences.
fn start_native_explorer() {
    winrust_common::settings::end_app_runtime();
    let started = winrust_common::launch::program(r"C:\Windows\explorer.exe");
    log(&format!("native explorer start requested: {started}"));
}

/// Starts one of ours ahead of the rest of the sign-in (it goes back to normal by itself: `eco::startup`).
fn first(exe: &std::path::Path, args: &[&str]) -> std::io::Result<()> {
    const HIGH_PRIORITY_CLASS: u32 = 0x80;
    quiet(exe).args(args).creation_flags(HIGH_PRIORITY_CLASS).spawn().map(|_| ())
}

fn overlay() {
    winrust_common::eco::startup();
    let began = Instant::now();
    let fresh = just_signed_in();
    let policy =
        DesktopPolicy::new(replace_on(), reg::get_dword(r"HKCU\Software\rs-shell", "NativeDesktop") == Some(1));
    let replace = policy.replace;
    log(&format!(
        "overlay start (replace explorer: {replace}, native desktop: {}), {} s after the sign-in",
        !policy.custom_desktop,
        signed_in_for().unwrap_or_default().as_secs()
    ));
    if replace && fresh {
        thread::spawn(hide_taskbar_until_bar);
    }
    if !policy.custom_desktop && winrust_common::proc::shell_explorers().is_empty() {
        start_native_explorer();
    }
    // Explorer kept as the shell: it must be up before the bar and our desktop (each waits for it too), or it never becomes the
    // shell; and the watch below must not count the waiting bar as one that keeps dying
    if !replace {
        let t = Instant::now();
        let ok = winrust_common::settings::wait_for_explorer(Duration::from_secs(45));
        log(&format!("explorer shell {} after {} s", if ok { "up" } else { "not up" }, t.elapsed().as_secs()));
    }
    if replace {
        watch_stray_windows();
    } // Explorer is ended below: keep its dialogs on screen (#191)
    // every program of the session seen so far, often enough to notice one that does its work and quits: such a one has had
    // its turn. From the start: at a cold sign-in what comes next takes a while.
    let seen = Arc::new(Mutex::new(HashSet::new()));
    if replace {
        let all = Arc::downgrade(&seen);
        thread::spawn(move || {
            while let Some(all) = all.upgrade() {
                let now = session_programs();
                all.lock().unwrap().extend(now);
                drop(all);
                thread::sleep(Duration::from_millis(500));
            }
        });
    }
    let wp = thread::spawn(|| winrust_common::wallpaper::bmp(false)); // the BMP the desktop window paints; the system wallpaper stays Explorer's
    let desktop = dir().join("rust-explorer.exe");
    let up = || unsafe { !FindWindowW(wide("Progman").as_ptr(), wide("rs-desktop").as_ptr()).is_null() };
    // The bar first and alone: at a cold sign-in each program takes seconds to start (12 s measured), longer the more of them
    // start at once, and this one is what the user waits for. Its own task is already on it; a second copy only got in its way,
    // and one that won the race ran without the rights the task gives.
    if fresh {
        if bar_has_task() {
            wait_bar(BAR_TASK);
        }
        if !bar_up() {
            log(&format!("topbar spawn -> {:?}", first(&find_exe("topbar.exe"), &[])));
            wait_bar(Duration::from_secs(10));
        }
        log(&format!("bar up: {}, {} s after the overlay", bar_up(), began.elapsed().as_secs()));
    }
    // the rest side by side
    thread::scope(|s| {
        s.spawn(|| {
            let _ = wp.join(); // the BMP conversion (only on a fresh install or a new wallpaper) finishes before the desktop paints it
            if policy.custom_desktop && desktop.exists() && !up() {
                log(&format!("desktop spawn -> {:?}", first(&desktop, &["--desktop"])));
            }
        });
        s.spawn(|| {
            if !fresh && !bar_up() {
                log(&format!("topbar spawn -> {:?}", first(&find_exe("topbar.exe"), &[])));
            }
        });
        // Win+I / Win+E / Win+D live in reshell: its Run entry may be missing (another account's HKCU), and without it Explorer's own Win+I
        // fails once the shell is gone. A second copy exits at once (one hook per session).
        let hk = find_exe("reshell.exe");
        if hk.exists() {
            log(&format!("reshell spawn -> {:?}", first(&hk, &[])));
        }
    });
    if replace {
        // Explorer is being replaced: this thread watches, the main one owns Win+D / Win+E
        thread::spawn(move || overlay_watch(policy, desktop, up, seen, began, fresh));
        hotkey_loop();
    } else {
        overlay_watch(policy, desktop, up, seen, began, fresh);
    }
}

/// How often the watch below puts the shell right before it leaves things as they are, and the quiet time that starts the
/// count over.
const MAX_REPAIRS: u32 = 3;
const CALM: Duration = Duration::from_secs(600);

/// Keeps topbar and the desktop alive. With `replace` it also ends the shell Explorer once both are up, and gives it back
/// (so the user is never left without a shell) if the bar will not stay up.
fn overlay_watch(
    policy: DesktopPolicy,
    desktop: PathBuf,
    up: impl Fn() -> bool,
    seen: Arc<Mutex<HashSet<String>>>,
    began: Instant,
    fresh: bool,
) {
    let mut seen = Some(seen); // let go of once Explorer is ended, which stops the sampling

    let replace = policy.replace;
    let mut native_retry = Instant::now();
    let (mut starts, mut misses, mut dmiss, mut stable, mut killed, mut runtime) = (0, 0, 0, 0, false, false);
    // newer builds write no markers: watch for the autostart programs themselves instead of always waiting the full grace
    let list = if replace { autostart() } else { vec![] };
    let (expected, untracked) = expected_autostart(&list);
    let fresh = replace && fresh;
    if replace {
        log(&format!(
            "autostart to wait for: {} exe(s) {:?}, {} other entr(ies), just signed in: {fresh}",
            expected.len(),
            expected,
            untracked
        ));
    }
    // what the shell Explorer has started so far, and when it last started something (Startup folder shortcuts and Store
    // apps' startup tasks are its children too, even though we cannot name them in advance)
    let (mut kids, mut last) = (vec![], Instant::now());
    // looks in a row with no shell window, and with Explorer back uninvited; how often that was put right, and when last
    let (mut empty, mut back, mut repairs, mut repaired) = (0, 0, 0, began);
    let mut bar_since = Instant::now();
    loop {
        thread::sleep(Duration::from_secs(3));
        if !policy.custom_desktop && native_retry.elapsed() >= Duration::from_secs(15) {
            native_retry = Instant::now();
            if winrust_common::proc::shell_explorers().is_empty() {
                start_native_explorer();
            }
        }
        if replace && !killed {
            // both our surfaces must be on screen before the system's one goes away
            stable = if bar_up() && up() { stable + 1 } else { 0 };
            let had = seen.as_ref().map(|s| s.lock().unwrap().clone()).unwrap_or_default();
            let missing = missing_autostart(&expected, &had);
            last = last_start(
                &mut kids,
                winrust_common::proc::children(&winrust_common::proc::shell_explorers()),
                last,
                Instant::now(),
            );
            if stable >= 3
                && may_end_explorer(
                    startup_run(),
                    began.elapsed(),
                    missing.is_empty() || !fresh,
                    untracked,
                    last.elapsed(),
                )
            {
                log(&format!(
                    "autostart done (markers: {}, after {} s, last start {} s ago, not running: {:?})",
                    startup_run(),
                    began.elapsed().as_secs(),
                    last.elapsed().as_secs(),
                    missing
                ));
                kill_shell_explorer();
                killed = true;
                seen = None;
                // whatever Explorer did not get to is ours to start
                for c in list.iter().filter(|_| fresh) {
                    let late = started_exe(c).is_some_and(|e| !had.contains(&e));
                    if late && !program_of(c).is_some_and(|p| wants_admin(&p)) {
                        let r = start_entry(c);
                        log(&format!("autostart left over: {c} -> {:?}", r.map(|_| ())));
                    }
                }
            }
        }
        // once Explorer's shell window is really gone (TerminateProcess is asynchronous), also when an earlier rs-shell ended it
        // Explorer lent to Windows' Settings ends the runtime: start it again once Explorer is gone
        let lending = replace && winrust_common::settings::explorer_lent();
        runtime &= !lending;
        // and when it died later: with nobody as the shell, the next explorer.exe anything starts brings its taskbar and menu
        empty = if replace && !lending && unsafe { GetShellWindow().is_null() } { empty + 1 } else { 0 };
        if empty > 0 && !runtime {
            start_app_runtime();
            runtime = true;
        } else if empty >= 2 && repairs < MAX_REPAIRS && bar_up() && winrust_common::proc::shell_explorers().is_empty()
        {
            // (an Explorer on its way up is somebody's wish: left to come up)
            if empty >= 5 {
                winrust_common::settings::end_app_runtime(); // there, but without its window all this time
            }
            if start_app_runtime() {
                (repairs, repaired, empty) = (repairs + 1, Instant::now(), 0);
            }
        }
        // Explorer is the shell again and nobody lent it: its taskbar lies over ours and Win opens both menus
        let stray = if replace && killed && !lending && bar_up() {
            winrust_common::settings::idle_shell_explorer()
        } else {
            None
        };
        back = if stray.is_some() { back + 1 } else { 0 };
        if let Some((p, folders)) = stray
            && back >= if folders { 4 } else { 2 }
            && repairs <= MAX_REPAIRS
        {
            repairs += 1;
            if repairs > MAX_REPAIRS {
                log("explorer keeps coming back as the shell: left alone");
            } else {
                log(&format!("explorer came back as the shell by itself: ending it ({repairs} of {MAX_REPAIRS})"));
                winrust_common::proc::kill(p);
                (back, runtime, repaired) = (0, false, Instant::now());
            }
        }
        // a good while without trouble: the next one is a new story
        if stray.is_none() && empty == 0 && repaired.elapsed() >= CALM {
            repairs = 0;
        }
        // after we ended Explorer, a shell Explorer is back only because Settings needs it (common/src/settings.rs ends our
        // desktop for that and brings it back when Settings closes): a desktop raised under it leaves Store apps cloaked
        // asked only when the desktop is missing: a process snapshot plus a PEB read per explorer.exe every 3 s was for nothing
        // the marker first: Settings sets it before it ends our desktop, so the gap until Explorer shows up is covered too
        let lent = || {
            winrust_common::settings::explorer_lent()
                || (replace && killed && !winrust_common::proc::shell_explorers().is_empty())
        };
        dmiss = if policy.custom_desktop && desktop.exists() && !up() && !lent() { dmiss + 1 } else { 0 };
        if dmiss >= 2 {
            log(&format!("desktop respawn -> {:?}", quiet(&desktop).arg("--desktop").spawn().map(|_| ())));
            dmiss = 0;
        }
        if bar_up() {
            misses = 0;
            if bar_since.elapsed() >= CALM {
                starts = 0;
            }
            continue;
        }
        bar_since = Instant::now();
        misses += 1;
        if misses < 2 {
            continue;
        }
        starts += 1;
        if starts > 3 || quiet(find_exe("topbar.exe")).spawn().is_err() {
            GAVE_UP.store(true, Relaxed);
            // the bar will not stay up: give the system's taskbar (and, if we ended it, Explorer) back and stop
            let _ = quiet(find_exe("topbar.exe")).arg("--restore").creation_flags(NO_WINDOW).status();
            if replace {
                start_shell_explorer();
            }
            log("overlay: topbar keeps dying, system shell restored");
            return;
        }
        misses = 0;
    }
}

/// Windows will not start a shell from a folder the user can write to (a boot from %LOCALAPPDATA% fell back to explorer),
/// so the copy in Program Files is only a loader: it runs the real rs-shell from %LOCALAPPDATA%\plugin-launcher\bin, which
/// can be updated without admin. true = the user-folder shell took over (the loader must not run the shell logic as well).
/// A missing copy or one that dies within 3 s (it started nothing yet) leaves false: the loader then does the job itself.
fn bootstrap() -> bool {
    let Ok(base) = std::env::var("LOCALAPPDATA") else { return false };
    let real = PathBuf::from(base).join(r"plugin-launcher\bin\rs-shell.exe");
    let me = std::env::current_exe().and_then(|p| p.canonicalize()).ok();
    let age = |p: &PathBuf| p.metadata().and_then(|m| m.modified()).ok();
    // an older user copy is a leftover (nothing writes there any more): the installed shell runs itself
    if !real.exists()
        || real.canonicalize().ok() == me
        || age(&real) < std::env::current_exe().ok().as_ref().and_then(age)
    {
        return false;
    }
    let t = Instant::now();
    match quiet(&real).spawn() {
        Ok(mut child) => {
            log(&format!("loader: started {}", real.display()));
            let _ = child.wait();
            t.elapsed() > Duration::from_secs(3)
        }
        Err(e) => {
            log(&format!("loader: cannot start {}: {e}", real.display()));
            false
        }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.first().is_some_and(|a| a != "--overlay") {
        // typed in a terminal: the answer goes there
        unsafe {
            use windows_sys::Win32::System::Console::*;
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
    let code = match a.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] => {
            if !bootstrap() {
                run_shell();
            }
            0
        }
        ["--overlay"] => {
            overlay();
            0
        }
        ["--dry-run"] => {
            println!(
                "desktop policy: {:?}",
                DesktopPolicy::new(replace_on(), reg::get_dword(r"HKCU\Software\rs-shell", "NativeDesktop") == Some(1))
            );
            println!("wallpaper: {:?}", reg::get_text(r"HKCU\Control Panel\Desktop", "WallPaper"));
            autostart().iter().for_each(|c| println!("autostart: {c}"));
            println!(
                "topbar: {} ({})",
                find_exe("topbar.exe").display(),
                if find_exe("topbar.exe").exists() { "found" } else { "MISSING" }
            );
            println!("explorer ran this session's autostart: {}", startup_run());
            0
        }
        ["--enable"] => {
            let exe = std::env::current_exe().unwrap_or_default();
            if !find_exe("topbar.exe").exists() {
                eprintln!("refusing: topbar.exe is not next to {} (no bar = no way to launch anything)", exe.display());
                1
            } else if reg(&["add", WINLOGON, "/v", "Shell", "/t", "REG_SZ", "/d", &exe.to_string_lossy(), "/f"])
                .is_some()
            {
                println!(
                    "done: you get rs-shell instead of explorer at the next sign-in.\nundo: rs-shell --disable   (or: reg delete \"{WINLOGON}\" /v Shell /f)"
                );
                0
            } else {
                eprintln!("reg add failed");
                1
            }
        }
        ["--disable"] => {
            // deleting a value that is not there is fine too
            let _ = reg(&["delete", WINLOGON, "/v", "Shell", "/f"]);
            println!("done: normal shell at the next sign-in");
            0
        }
        _ => {
            eprintln!("usage: rs-shell [--enable | --disable | --dry-run]");
            2
        }
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_desktop_overrides_replacement_and_prevents_desktop_respawn() {
        use super::DesktopPolicy;
        for replace in [false, true] {
            assert_eq!(DesktopPolicy::new(replace, true), DesktopPolicy { replace: false, custom_desktop: false });
        }
        assert_eq!(DesktopPolicy::new(true, false), DesktopPolicy { replace: true, custom_desktop: true });
        assert_eq!(DesktopPolicy::new(false, false), DesktopPolicy { replace: false, custom_desktop: true });
    }
    use super::{exe_path, may_end_explorer};
    use std::time::Duration;
    #[test]
    fn ends_explorer_on_markers_or_after_grace() {
        let (s, q) = (Duration::from_secs, Duration::from_secs(8)); // q: Explorer has started nothing new for 8 s
        assert!(may_end_explorer(true, s(9), true, 0, q));
        // begun, but most of it is still to come: a slow morning, not the end of the pass
        assert!(!may_end_explorer(true, s(27), false, 0, s(9)));
        assert!(may_end_explorer(true, s(50), false, 0, s(30)));
        assert!(!may_end_explorer(false, s(30), false, 0, q)); // something still missing
        assert!(may_end_explorer(false, s(90), false, 3, s(30))); // grace over, whatever is missing
        // everything we watch is running: after Explorer's startup delay, longer with shortcuts we cannot watch
        assert!(!may_end_explorer(false, s(9), true, 0, q));
        assert!(may_end_explorer(false, s(15), true, 0, q));
        assert!(!may_end_explorer(false, s(20), true, 1, q));
        assert!(may_end_explorer(false, s(30), true, 1, q));
    }
    #[test]
    fn waits_while_explorer_still_starts_programs() {
        // #159: the markers are written before Explorer starts the programs; ending it then lost the rest of the pass
        let recent = Duration::from_secs(2);
        assert!(!may_end_explorer(true, Duration::from_secs(20), true, 0, recent));
        assert!(!may_end_explorer(false, Duration::from_secs(90), false, 0, recent));
        assert!(!may_end_explorer(false, Duration::from_secs(30), true, 1, recent));
    }
    #[test]
    fn notices_each_program_explorer_starts() {
        let t0 = std::time::Instant::now();
        let (t1, t2, t3) = (t0 + Duration::from_secs(3), t0 + Duration::from_secs(6), t0 + Duration::from_secs(9));
        let mut seen = vec![];
        assert_eq!(super::last_start(&mut seen, vec![10, 11], t0, t1), t1); // the first look: everything is new
        assert_eq!(super::last_start(&mut seen, vec![10, 11], t1, t2), t1); // nothing new
        assert_eq!(super::last_start(&mut seen, vec![11], t1, t2), t1); // one quit: still nothing new
        assert_eq!(super::last_start(&mut seen, vec![11, 12], t1, t3), t3); // a new one
    }
    #[test]
    fn watches_the_autostart_exes() {
        let list = [
            r#""C:\a b\Steam.exe" -silent"#.to_string(),
            r"C:\d\y.exe /background".to_string(),
            r#""C:\Users\u\Startup\x.lnk""#.to_string(),
        ];
        let (exes, untracked) = super::expected_autostart(&list);
        assert_eq!((exes.clone(), untracked), (vec!["steam.exe".to_string(), "y.exe".to_string()], 1));
        let seen = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        assert_eq!(super::missing_autostart(&exes, &seen(&["steam.exe", "explorer.exe"])), ["y.exe"]);
        assert!(super::missing_autostart(&exes, &seen(&["steam.exe", "y.exe"])).is_empty());
        // Squirrel: the app it starts, not Update.exe
        let sq = [
            r#"C:\Users\u\AppData\Local\Discord\Update.exe --processStart Discord.exe"#.to_string(),
            r#""C:\S\Update.exe" --processStart "slack.exe" --process-start-args "--startup""#.to_string(),
        ];
        assert_eq!(super::expected_autostart(&sq).0, ["discord.exe", "slack.exe"]);
    }
    #[test]
    fn follows_a_startup_shortcut() {
        let link = |flags: u32, list: &[u8], kind: u32| {
            let mut b = vec![0u8; 0x4C];
            b[0] = 0x4C;
            b[0x14..0x18].copy_from_slice(&flags.to_le_bytes());
            b.extend_from_slice(list);
            for v in [0x50u32, 0x1C, kind, 0x1C, 0x20, 0, 0, 0] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            b.extend_from_slice(b"C:\\Program Files\\T\\tailscale-ipn.exe\0");
            b
        };
        let path = Some(r"C:\Program Files\T\tailscale-ipn.exe".to_string());
        assert_eq!(super::link_target(&link(3, &[3, 0, 1, 2, 3], 1)), path); // an item list comes first
        assert_eq!(super::link_target(&link(2, &[], 1)), path);
        assert_eq!(super::link_target(&link(2, &[], 2)), None); // a network path
        assert_eq!(super::link_target(&link(1, &[3, 0, 1, 2, 3], 1)), None); // no path at all
        assert_eq!(super::link_target(&link(3, &[255, 255], 1)), None);
        assert_eq!(super::link_target(b"short"), None);
        assert_eq!(super::ansi(b"plain.exe"), "plain.exe");
        assert!(!super::ansi(b"Gest\xE3o.exe").is_empty());
    }
    #[test]
    fn tells_who_asks_for_administrator() {
        let sys = std::env::var("SystemRoot").unwrap();
        assert!(super::wants_admin(&format!(r"{sys}\System32\dfrgui.exe")) || !super::wants_admin("nothing.exe"));
        assert!(!super::wants_admin(&format!(r"{sys}\System32\notepad.exe")));
    }
    #[test]
    fn finds_the_exe_in_run_commands() {
        assert_eq!(exe_path(r#""C:\a b\x.exe" --hidden"#).as_deref(), Some(r"C:\a b\x.exe"));
        assert_eq!(exe_path(r"C:\d\y.exe /background").as_deref(), Some(r"C:\d\y.exe"));
        assert_eq!(exe_path("script.bat"), None);
        assert!(exe_path(r"%windir%\system32\z.exe").unwrap().to_lowercase().ends_with(r"system32\z.exe"));
    }
    #[test]
    fn reads_run_values() {
        let sz = |n: &str, ty: u32, s: &str| {
            (n.to_string(), ty, s.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect::<Vec<u8>>())
        };
        let vals = [
            sz("Foo", 1, "foo.exe --x"),
            sz("Bar", 2, "%APPDATA%\\bar.exe"),
            sz("Empty", 1, " "),
            ("Bin".into(), 3, vec![1, 2]),
        ];
        let named = super::parse_run_named(&vals);
        assert_eq!(named.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), ["foo.exe --x", "%APPDATA%\\bar.exe"]);
        assert_eq!(
            super::parse_run_named(&[sz("Steam Client", 1, "\"C:\\s\\steam.exe\" -silent")]),
            [("Steam Client".to_string(), "\"C:\\s\\steam.exe\" -silent".to_string())]
        );
    }
    #[test]
    fn reads_task_managers_disabled_entries() {
        let b = |n: &str, d: &[u8]| (n.to_string(), 3u32, d.to_vec());
        let out = [
            b("Discord", &[3, 0, 0, 0, 0x6A]),
            b("OneDrive", &[2, 0, 0, 0]),
            b("Spotify Web", &[7, 0, 0, 0, 0xFF]),
            b("Odd", &[6]),
            b("Junk", &[]),
            ("Sz".into(), 1, vec![3, 0]),
        ];
        let off = super::parse_disabled(&out);
        assert!(off.contains("discord") && off.contains("spotify web"));
        assert!(!off.contains("onedrive") && !off.contains("odd") && !off.contains("junk"));
    }
}
