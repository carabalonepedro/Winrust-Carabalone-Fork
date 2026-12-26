//! Process helpers on plain Win32, so nobody has to start PowerShell (30-60 MB and 0.3 s) just to list or end a process.
use std::{ffi::c_void, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::{
            Debug::ReadProcessMemory,
            ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
            },
        },
        Threading::{OpenProcess, TerminateProcess},
    },
};

const _: () = assert!(size_of::<usize>() == 8, "the PEB offsets below are x64"); // shortcut: x64 only, add the x86 offsets if a 32-bit build appears

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(h: *mut c_void, class: u32, out: *mut c_void, len: u32, ret: *mut u32) -> i32;
}

/// Calls `f` with every running process (one snapshot).
fn each(mut f: impl FnMut(&PROCESSENTRY32W)) {
    unsafe {
        let s = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if s == INVALID_HANDLE_VALUE {
            return;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(s, &mut e) != 0;
        while ok {
            f(&e);
            ok = Process32NextW(s, &mut e) != 0;
        }
        CloseHandle(s);
    }
}

/// `(pid, exe name)` of every running process.
pub fn list() -> Vec<(u32, String)> {
    let mut v = vec![];
    each(|e| {
        let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
        v.push((e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..n])));
    });
    v
}

/// Pids of the running processes that one of `parents` started.
pub fn children(parents: &[u32]) -> Vec<u32> {
    let mut v = vec![];
    if !parents.is_empty() {
        each(|e| {
            if parents.contains(&e.th32ParentProcessID) {
                v.push(e.th32ProcessID)
            }
        });
    }
    v
}

/// Exe file name of one process (`SearchHost.exe`), without a snapshot of all of them. None when it cannot be opened.
pub fn exe_name(pid: u32) -> Option<String> {
    exe_path(pid).map(|path| path.rsplit('\\').next().unwrap_or("").to_string())
}

/// Full path of the exe of one process. None when it cannot be opened.
pub fn exe_path(pid: u32) -> Option<String> {
    use windows_sys::Win32::System::Threading::{PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let (mut b, mut n) = ([0u16; 520], 520u32);
        let ok = QueryFullProcessImageNameW(h, 0, b.as_mut_ptr(), &mut n) != 0;
        CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&b[..n as usize]))
    }
}

/// Was the window's program started from `rel` beside this program's folder (or from this folder itself)? Installed, both
/// are in Program Files, which only administrators write to. The path comes from this program's own place, not from a
/// variable the user's programs can change.
pub fn window_is(h: *mut c_void, rel: &str) -> bool {
    let mut pid = 0;
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(h, &mut pid) };
    let (Ok(me), Some(got)) = (std::env::current_exe(), exe_path(pid)) else { return false };
    let Some(dir) = me.parent() else { return false };
    let same = dir.join(rel.rsplit('\\').next().unwrap_or(rel));
    [dir.parent().map(|d| d.join(rel)), Some(same)]
        .into_iter()
        .flatten()
        .any(|p| p.to_string_lossy().eq_ignore_ascii_case(&got))
}

/// The `units` UTF-16 units at `p`, which points into `buf`, cut where `buf` ends: the length in a program's version
/// resource is whatever its author wrote there. Empty when `p` is outside.
pub fn units_in(buf: &[u8], p: *const c_void, units: u32) -> Vec<u16> {
    let at = (p as usize).checked_sub(buf.as_ptr() as usize);
    let Some(rest) = at.and_then(|at| buf.get(at..)) else { return vec![] };
    rest.as_chunks::<2>().0.iter().take(units as usize).map(|c| u16::from_le_bytes(*c)).collect()
}

/// Ends every process started from the exe at `path`. By path, not by name: `taskkill /im wiztree.exe` also ends the real
/// WizTree (its 32-bit exe is WizTree.exe), and names are no proof of anything. Returns how many were ended.
pub fn kill_exe(path: &std::path::Path) -> usize {
    let hits = of_exe(path);
    hits.iter().for_each(|&p| kill(p));
    hits.len()
}

/// The same, only for those whose arguments `whose` accepts; one that cannot be read is left alone.
pub fn kill_exe_with(path: &std::path::Path, whose: impl Fn(&str) -> bool) {
    let args = |p: u32| cmdline(p).map(|c| after_exe(&c).to_string());
    of_exe(path).into_iter().filter(|&p| args(p).is_some_and(|a| whose(&a))).for_each(kill);
}

/// The arguments of a command line, without the program itself.
fn after_exe(line: &str) -> &str {
    let l = line.trim();
    let rest = match l.strip_prefix('"') {
        Some(r) => r.split_once('"').map_or("", |r| r.1),
        None => l.split_once(' ').map_or("", |r| r.1),
    };
    rest.trim()
}

#[test]
fn a_command_line_without_its_program() {
    assert_eq!(after_exe(r#""C:\Program Files\a\a.exe" player - "#), "player -");
    assert_eq!(after_exe("a.exe  cine"), "cine");
    assert_eq!((after_exe("a.exe"), after_exe(r#""a b.exe""#)), ("", ""));
}

/// Some process was started from the exe at `path`.
pub fn runs(path: &std::path::Path) -> bool {
    !of_exe(path).is_empty()
}

fn of_exe(path: &std::path::Path) -> Vec<u32> {
    let want = path.to_string_lossy().to_lowercase();
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { return vec![] };
    pids(&name).into_iter().filter(|&p| exe_path(p).is_some_and(|e| e.to_lowercase() == want)).collect()
}

/// Copies `src` over an exe that was running a moment ago. The new file is written next to it first, so a full disk or a
/// lost power never leaves a cut one. The old process ends some time after it was told to, and an antivirus may be reading
/// the file: taking its place is tried for a few seconds, then the old file is renamed out of the way (Windows allows that
/// even while it runs) and goes at the next start of Windows.
pub fn copy_over(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
    let new = dst.with_extension("exe.new");
    let aside = dst.with_extension(format!("exe.old{}", std::process::id()));
    let mut moved = false;
    let mut last = Ok(());
    let mut written = false;
    for n in 0..40 {
        if n > 0 {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        if n > 10 && !moved {
            moved = std::fs::rename(dst, &aside).is_ok();
        }
        last = if written { Ok(()) } else { write_through(src, &new) };
        written = last.is_ok();
        last = last.and_then(|_| std::fs::rename(&new, dst));
        match &last {
            Ok(()) => break,
            Err(e) if !matches!(e.raw_os_error(), Some(32 | 5)) => break, // 32: in use, 5: refused (an exe that runs)
            Err(_) => {}
        }
    }
    if last.is_err() {
        let _ = std::fs::remove_file(&new);
        if moved {
            let _ = std::fs::rename(&aside, dst);
        }
    } else if moved && std::fs::remove_file(&aside).is_err() {
        let w: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(aside.as_os_str()).chain([0]).collect();
        unsafe { MoveFileExW(w.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
    }
    last
}

/// A copy that is on the disk when this returns, not only in Windows' memory.
fn write_through(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::copy(src, dst)?;
    std::fs::OpenOptions::new().write(true).open(dst)?.sync_all()
}

/// What a console program printed. Ours write UTF-8; Windows' own (reg, sc, schtasks) the console's old code page, where
/// "Jo\u{e3}o" is no valid UTF-8.
pub fn said(out: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{CP_OEMCP, MultiByteToWideChar};
    if let Ok(s) = std::str::from_utf8(out) {
        return s.to_string();
    }
    let mut w = vec![0u16; out.len()]; // never more units than bytes
    let n = unsafe { MultiByteToWideChar(CP_OEMCP, 0, out.as_ptr(), out.len() as i32, w.as_mut_ptr(), w.len() as i32) };
    String::from_utf16_lossy(&w[..n.max(0) as usize])
}

/// Pids of the processes with this exe name (case-insensitive, e.g. `explorer.exe`).
pub fn pids(name: &str) -> Vec<u32> {
    list().into_iter().filter(|(_, n)| n.eq_ignore_ascii_case(name)).map(|p| p.0).collect()
}

/// The command line of a process of the same user, read from its PEB. None when it cannot be opened.
pub fn cmdline(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(0x0410, 0, pid); // QUERY_INFORMATION | VM_READ
        if h.is_null() {
            return None;
        }
        let read = |addr: usize, buf: *mut c_void, n: usize| {
            ReadProcessMemory(h, addr as *const c_void, buf, n, null_mut()) != 0
        };
        let r = (|| {
            let mut pbi = [0usize; 6]; // PROCESS_BASIC_INFORMATION: [1] = PebBaseAddress
            if NtQueryInformationProcess(h, 0, pbi.as_mut_ptr().cast(), 48, null_mut()) != 0 {
                return None;
            }
            let mut params = 0usize; // PEB.ProcessParameters
            if !read(pbi[1] + 0x20, (&mut params as *mut usize).cast(), 8) {
                return None;
            }
            let mut us = [0u8; 16]; // RTL_USER_PROCESS_PARAMETERS.CommandLine, a UNICODE_STRING: len u16, max u16, pad, buffer ptr
            if !read(params + 0x70, us.as_mut_ptr().cast(), 16) {
                return None;
            }
            let len = u16::from_le_bytes([us[0], us[1]]) as usize;
            let buf = usize::from_le_bytes(us[8..16].try_into().ok()?);
            let mut w = vec![0u16; len / 2];
            if !read(buf, w.as_mut_ptr().cast(), len) {
                return None;
            }
            Some(String::from_utf16_lossy(&w))
        })();
        CloseHandle(h);
        r
    }
}

pub fn kill(pid: u32) {
    unsafe {
        let h = OpenProcess(1, 0, pid); // PROCESS_TERMINATE
        if !h.is_null() {
            TerminateProcess(h, 1);
            CloseHandle(h);
        }
    }
}

/// An explorer.exe started with no path: the one that runs as the shell. Folder windows (started with a path) and the COM host
/// (`/factory ... -Embedding`) are other explorer.exe processes and must stay.
fn is_shell_cmdline(c: &str) -> bool {
    let mut s = c.trim_end().to_ascii_lowercase();
    if let Some(r) = s.strip_suffix("/nouaccheck") {
        if !r.ends_with(char::is_whitespace) {
            return false;
        }
        s = r.trim_end().to_string();
    }
    s.strip_suffix('"').unwrap_or(&s).ends_with("explorer.exe")
}

/// Pids of the explorer.exe processes that are a shell.
pub fn shell_explorers() -> Vec<u32> {
    pids("explorer.exe").into_iter().filter(|&p| cmdline(p).is_some_and(|c| is_shell_cmdline(&c))).collect()
}

pub fn kill_shell_explorers() {
    shell_explorers().into_iter().for_each(kill);
}

/// Whether this process runs with an elevated (administrator) token.
pub fn elevated() -> bool {
    use windows_sys::Win32::{
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    let (mut t, mut e, mut n) = (null_mut(), TOKEN_ELEVATION { TokenIsElevated: 0 }, 0u32);
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t) == 0 {
            return false;
        }
        let ok =
            GetTokenInformation(t, TokenElevation, &mut e as *mut _ as _, size_of::<TOKEN_ELEVATION>() as u32, &mut n);
        CloseHandle(t);
        ok != 0 && e.TokenIsElevated != 0
    }
}

/// Starts Explorer as the shell with the user's normal token. Started straight from an unelevated process: under the
/// `runas /trustlevel` token it is a shell that never shows a Store app (Settings stays a blue splash, its window cloaked).
/// That token is only for an elevated caller, which must not hand Explorer its admin rights.
pub fn start_shell_explorer() -> std::io::Result<()> {
    use std::{os::windows::process::CommandExt, process::Command};
    crate::settings::end_app_runtime(); // every hand-back goes through here
    // an elevated caller may be another administrator's: the desktop has to come back as the user's own
    if elevated() && crate::launch::program(r"C:\Windows\explorer.exe") {
        Ok(())
    } else if elevated() {
        Command::new(system_exe("runas"))
            .args(["/trustlevel:0x20000", r"C:\Windows\explorer.exe"])
            .creation_flags(0x0800_0000)
            .status()
            .map(|_| ())
    } else {
        Command::new(r"C:\Windows\explorer.exe").spawn().map(|_| ())
    }
}

/// A program of Windows by its full path. A bare name is looked up next to our own exe first, and an installer runs from a
/// folder where anybody may have put a file of that name.
pub fn system_exe(name: &str) -> std::path::PathBuf {
    let mut buf = [0u16; 260];
    let n = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32)
    } as usize;
    let dir = match n {
        1..260 => std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n])),
        _ => r"C:\Windows\System32".into(),
    };
    let sub = if name == "powershell" { r"WindowsPowerShell\v1.0" } else { "" };
    dir.join(sub).join(if name.ends_with(".exe") { name.to_string() } else { format!("{name}.exe") })
}

#[cfg(test)]
mod tests {

    #[test]
    fn windows_programs_keep_their_accents() {
        assert_eq!(super::said("João ok".as_bytes()), "João ok");
        let o = std::process::Command::new(super::system_exe("cmd")).args(["/c", "echo C:\\João"]).output().unwrap();
        assert_eq!(super::said(&o.stdout).trim(), "C:\\João");
    }

    #[test]
    fn a_copy_that_fails_leaves_the_old_program_whole() {
        let d = std::env::temp_dir().join(format!("wr-copy-fail-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let exe = d.join("a.exe");
        std::fs::write(&exe, "old").unwrap();
        assert!(super::copy_over(&d.join("missing"), &exe).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        std::fs::write(d.join("b"), "new").unwrap();
        super::copy_over(&d.join("b"), &exe).unwrap();
        assert_eq!((std::fs::read(&exe).unwrap(), d.join("a.exe.new").exists()), (b"new".to_vec(), false));
        let _ = std::fs::remove_dir_all(d);
    }
    #[test]
    fn windows_programs_are_named_by_their_full_path() {
        for n in ["reg", "sc.exe", "schtasks", "taskkill", "powershell", "runas", "shutdown.exe"] {
            let p = super::system_exe(n);
            assert!(p.is_absolute() && p.is_file(), "{}", p.display());
        }
    }

    #[test]
    fn a_version_text_never_reaches_past_its_buffer() {
        let b = [1u8, 0, 2, 0, 3, 0, 9];
        let at = |i: usize| b.as_ptr().wrapping_add(i).cast::<std::ffi::c_void>();
        assert_eq!(super::units_in(&b, at(2), 2), [2, 3]);
        assert_eq!(super::units_in(&b, at(2), u32::MAX), [2, 3]);
        assert!(super::units_in(&b, at(8), 4).is_empty());
        assert!(super::units_in(&b, std::ptr::null(), 4).is_empty());
    }

    use super::is_shell_cmdline;

    #[test]
    fn only_a_bare_explorer_is_the_shell() {
        assert!(is_shell_cmdline(r"C:\Windows\explorer.exe"));
        assert!(is_shell_cmdline(r#""C:\Windows\explorer.exe""#));
        assert!(is_shell_cmdline(r#""C:\Windows\EXPLORER.EXE" /NoUACCheck "#));
        assert!(!is_shell_cmdline(r"C:\Windows\explorer.exe C:\Users"));
        assert!(!is_shell_cmdline(
            r"C:\Windows\explorer.exe /factory,{5BD95610-9434-43C2-886C-57852CC8A120} -Embedding"
        ));
        assert!(!is_shell_cmdline(r"C:\Windows\explorer.exe ms-settings:"));
    }

    #[test]
    fn lists_own_process() {
        let me = std::process::id();
        assert!(super::list().iter().any(|(p, _)| *p == me));
        assert!(super::cmdline(me).is_some_and(|c| !c.is_empty()));
        let name = super::exe_name(me).unwrap();
        assert!(name.to_lowercase().ends_with(".exe") && !name.contains('\\'), "{name}");
        assert!(super::list().iter().any(|(p, n)| *p == me && n.eq_ignore_ascii_case(&name)));
    }

    #[test]
    fn an_exe_that_still_runs_is_replaced() {
        let d = std::env::temp_dir().join(format!("wr-copy-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (new, exe) = (d.join("new.exe"), d.join("rs.exe"));
        std::fs::write(&new, b"new").unwrap();
        std::fs::copy(r"C:\Windows\System32\PING.EXE", &exe).unwrap();
        let mut child = std::process::Command::new(&exe)
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        assert!(std::fs::copy(&new, &exe).is_err(), "Windows let a running exe be overwritten");
        let r = super::copy_over(&new, &exe);
        let got = std::fs::read(&exe);
        let _ = (child.kill(), child.wait());
        let _ = std::fs::remove_dir_all(&d);
        r.unwrap();
        assert_eq!(got.unwrap(), b"new");
    }

    #[test]
    fn lists_the_children_of_a_process() {
        let mut child = std::process::Command::new("cmd").args(["/c", "ping -n 30 127.0.0.1 >nul"]).spawn().unwrap();
        let kids = super::children(&[std::process::id()]);
        let _ = (child.kill(), child.wait());
        assert!(kids.contains(&child.id()), "{kids:?}");
        assert!(super::children(&[]).is_empty());
    }
}
