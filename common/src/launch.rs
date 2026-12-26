//! Starting things the way the shell does, without relying on Explorer being the shell.
//!
//! `explorer.exe <target>` is how WinRust hands most targets over: it starts paths, shortcuts, shell addresses and protocol
//! URIs (`ms-settings:`) with the desktop user's normal, unelevated token. A program is the exception — Explorer treats it
//! as a path to show, and when Explorer is not the shell (WinRust replaces it: see `rust-explorer`) the command only opens
//! a folder window and Windows never starts the program. That is why "Terminal" in the Win+X menu opened the file manager,
//! and why the installer's own "start it now" steps started nothing at all.
//!
//! [`program`] starts those the way Explorer would. From an elevated caller (the bar runs as admin, so does the installer)
//! the program gets the session's own token, borrowed from sihost.exe (or Explorer), so it can still ask UAC for more.
//! `runas /trustlevel:0x20000` made a "basic user" token out of the caller's admin one instead, and UAC cannot raise that:
//! an app opened from the bar that asked for admin rights got a copy without them, quietly (WinRust Disk relaunched
//! itself that way forever). Other callers keep `runas /trustlevel`; ShellExecuteW is the last resort.

use std::{path::Path, process::Command};

/// CreateProcessW flag: no console window for the helper.
const NO_WINDOW: u32 = 0x0800_0000;

/// The extensions Explorer, not being the shell, opens as a folder instead of starting the program.
const PROGRAM_EXTS: [&str; 7] = ["exe", "com", "scr", "bat", "cmd", "msc", "cpl"];

fn ext_of(target: &str) -> String {
    match target.trim().trim_matches('"').rsplit_once('.') {
        Some((_, ext)) => ext.trim().to_ascii_lowercase(),
        None => String::new(),
    }
}

/// True for the targets [`program`] has to start itself: `wt.exe`, `taskmgr.exe`, `devmgmt.msc`, `powercfg.cpl`, a `.bat`.
pub fn is_program(target: &str) -> bool {
    let t = target.trim().trim_matches('"');
    if t.is_empty() || is_uri(t) {
        return false;
    }
    PROGRAM_EXTS.contains(&ext_of(t).as_str())
}

/// A protocol URI or a shell address: the shell's, even when its host name ends in `.com` like an exe would.
fn is_uri(t: &str) -> bool {
    if t.contains("://") || t.starts_with("::") {
        return true;
    }
    match t.find(':') {
        Some(i)
            if (1..8).contains(&i) && !(i == 1 && (t[i + 1..].starts_with('\\') || t[i + 1..].starts_with('/'))) =>
        {
            t[..i].chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
        }
        _ => false,
    }
}

/// Starts a program with the desktop user's normal token: true when something was started. An elevated caller never lends
/// its own rights, not even when nothing else works: the target may be any file the search found. One that needs admin
/// rights asks for them.
pub fn program(target: &str) -> bool {
    use std::os::windows::process::CommandExt;
    let target = target.trim().trim_matches('"');
    if target.is_empty() {
        return false;
    }
    let exe = matches!(ext_of(target).as_str(), "exe" | "com" | "scr");
    let admin = elevated();
    if admin && user_lines(target).iter().any(|(line, hidden)| as_session_user(line, *hidden)) {
        return true;
    }
    // `runas` starts executables only, and its token is a restricted one
    if exe
        && Command::new(crate::proc::system_exe("runas"))
            .args(["/trustlevel:0x20000", target])
            .creation_flags(NO_WINDOW)
            .spawn()
            .is_ok()
    {
        return true;
    }
    !admin && shell_execute(target)
}

/// The command lines that open `target` from another token, best first, and whether each is only a helper to hide.
fn user_lines(target: &str) -> Vec<(String, bool)> {
    match ext_of(target).as_str() {
        // CreateProcess refuses a program that wants admin rights; the shell asks for them
        "exe" | "com" | "scr" => vec![(format!("\"{target}\""), false), (start_line(target, ""), true)],
        // `start` would leave the console open after the script ends
        "bat" | "cmd" => vec![(format!("\"{}\" /d /s /c \"\"{target}\"\"", cmd_exe()), false)],
        _ => vec![(start_line(target, ""), true)],
    }
}

/// Starts an executable with arguments using the desktop user's normal token.
pub fn executable_args(exe: &Path, args: &[&str]) -> bool {
    use std::{os::windows::process::CommandExt, process::Stdio};
    if elevated() {
        let mut cmdline = quoted_arg(&exe.to_string_lossy());
        for arg in args {
            cmdline.push(' ');
            cmdline.push_str(&quoted_arg(arg));
        }
        return as_session_user(&cmdline, false)
            || Command::new(crate::proc::system_exe("runas"))
                .args(["/trustlevel:0x20000", &cmdline])
                .creation_flags(NO_WINDOW)
                .spawn()
                .is_ok();
    }
    Command::new(exe).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok()
}

/// Windows doubles backslashes before a literal quote or the closing quote of an argument.
fn quoted_arg(arg: &str) -> String {
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        out.extend(std::iter::repeat_n('\\', if c == '"' { 2 * slashes + 1 } else { slashes }));
        out.push(c);
        slashes = 0;
    }
    out.extend(std::iter::repeat_n('\\', 2 * slashes));
    out.push('"');
    out
}

/// This process really has admin rights: the Administrators group is on. The "basic user" token says it is elevated too
/// (High integrity), but there the group is deny-only.
fn elevated() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

/// Starts `cmdline` with the token of the session's own shell host (sihost.exe, always there and never elevated; Explorer
/// when it is missing): the token a program started from the desktop gets. Needs an elevated caller (CreateProcessWithTokenW
/// wants SeImpersonatePrivilege). `hidden`: a console helper, without its window. False when nothing was started.
fn as_session_user(cmdline: &str, hidden: bool) -> bool {
    let p = session_process(cmdline, hidden);
    if let Some(h) = p {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(h) };
    }
    p.is_some()
}

/// Runs a console program out of sight as the desktop user and waits up to `ms` for it. An elevated caller uses it for what
/// it does in the user's own folders: a link there leads no further than the user could go anyway.
pub fn user_wait(exe: &Path, args: &[&str], ms: u32) -> Result<(), String> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{GetExitCodeProcess, WaitForSingleObject},
    };
    let name = exe.display();
    let mut cmdline = quoted_arg(&exe.to_string_lossy());
    for arg in args {
        cmdline.push(' ');
        cmdline.push_str(&quoted_arg(arg));
    }
    let h = session_process(&cmdline, true).ok_or_else(|| format!("{name}: no user process to start it from"))?;
    let mut code = 1;
    let ended = unsafe {
        let ended = WaitForSingleObject(h, ms) == 0;
        GetExitCodeProcess(h, &mut code);
        CloseHandle(h);
        ended
    };
    match (ended, code) {
        (true, 0) => Ok(()),
        (true, c) => Err(format!("{name}: exit code {c}")),
        _ => Err(format!("{name}: > {} s", ms / 1000)),
    }
}

/// The started process: the caller closes the handle.
fn session_process(cmdline: &str, hidden: bool) -> Option<windows_sys::Win32::Foundation::HANDLE> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        Security::{
            DuplicateTokenEx, SecurityImpersonation, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY, TokenPrimary,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
            },
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{
                CREATE_UNICODE_ENVIRONMENT, CreateProcessWithTokenW, OpenProcess, OpenProcessToken,
                PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
            },
        },
    };
    const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    unsafe {
        let mut mine = 0u32;
        ProcessIdToSessionId(std::process::id(), &mut mine);
        // the donors in this session, sihost first
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap as isize == -1 {
            return None;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut donors: Vec<(u8, u32)> = vec![];
        let mut more = Process32FirstW(snap, &mut pe) != 0;
        while more {
            let name =
                String::from_utf16_lossy(&pe.szExeFile[..pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(0)])
                    .to_lowercase();
            let rank = match name.as_str() {
                "sihost.exe" => Some(0),
                "explorer.exe" => Some(1),
                _ => None,
            };
            let mut s = u32::MAX;
            if let Some(r) = rank
                && ProcessIdToSessionId(pe.th32ProcessID, &mut s) != 0
                && s == mine
            {
                donors.push((r, pe.th32ProcessID));
            }
            more = Process32NextW(snap, &mut pe) != 0;
        }
        CloseHandle(snap);
        donors.sort();
        let dir = std::env::var("USERPROFILE").map(|d| wide(&d)).unwrap_or_else(|_| vec![0]);
        for (_, pid) in donors {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p.is_null() {
                continue;
            }
            let (mut tok, mut prim): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
            let got = OpenProcessToken(p, TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY, &mut tok) != 0;
            CloseHandle(p);
            if !got {
                continue;
            }
            let dup = DuplicateTokenEx(
                tok,
                MAXIMUM_ALLOWED,
                std::ptr::null(),
                SecurityImpersonation,
                TokenPrimary,
                &mut prim,
            ) != 0;
            CloseHandle(tok);
            if !dup {
                continue;
            }
            let mut si: STARTUPINFOW = std::mem::zeroed();
            si.cb = size_of::<STARTUPINFOW>() as u32;
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let mut cmd = wide(cmdline);
            let ok = CreateProcessWithTokenW(
                prim,
                0,
                std::ptr::null(),
                cmd.as_mut_ptr(),
                CREATE_UNICODE_ENVIRONMENT | if hidden { NO_WINDOW } else { 0 },
                std::ptr::null(),
                dir.as_ptr(),
                &si,
                &mut pi,
            ) != 0;
            CloseHandle(prim);
            if ok {
                CloseHandle(pi.hThread);
                return Some(pi.hProcess);
            }
        }
        None
    }
}

/// The shell's own "open" association: the last resort, and the normal way for `.msc` / `.cpl` / `.bat`.
fn shell_execute(target: &str) -> bool {
    shell(target, "")
}

/// Opens `exe` with the arguments as they are, the way the desktop would: never with this process's admin rights, and a
/// program that needs them asks (CreateProcessWithTokenW would only refuse it, so `start` goes through the shell).
pub fn user_command(exe: &str, args: &str) -> bool {
    if elevated() { as_session_user(&start_line(exe, args), true) } else { shell(exe, args) }
}

fn start_line(exe: &str, args: &str) -> String {
    format!("\"{}\" /d /s /c \"start \"\" \"{exe}\" {args}\"", cmd_exe())
}

fn cmd_exe() -> String {
    std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()) + r"\System32\cmd.exe"
}

/// Starts a plain program with its arguments as they are and the desktop user's normal rights.
pub fn user_raw(exe: &Path, args: &str) -> bool {
    use std::{os::windows::process::CommandExt, process::Stdio};
    if elevated() {
        return as_session_user(&format!("\"{}\" {args}", exe.display()), false);
    }
    let null = Stdio::null;
    Command::new(exe).raw_arg(args).stdin(null()).stdout(null()).stderr(null()).spawn().is_ok()
}

/// A command line in a console window of its own that the user reads and types in, with their normal rights.
pub fn user_console(args: &str) -> bool {
    let cmd = cmd_exe();
    if elevated() { as_session_user(&format!("\"{cmd}\" {args}"), false) } else { shell(&cmd, args) }
}

/// Opens `target` with the arguments as they are; a program that needs admin rights asks for them. Saying no to that
/// question is an answer, not a failure.
fn shell(target: &str, args: &str) -> bool {
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::{ERROR_CANCELLED, GetLastError},
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    };
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, file, args, none) = (wide("open"), wide(target), wide(args), std::ptr::null());
    unsafe {
        ShellExecuteW(null_mut(), verb.as_ptr(), file.as_ptr(), args.as_ptr(), none, SW_SHOWNORMAL) as isize > 32
            || GetLastError() == ERROR_CANCELLED
    }
}

#[cfg(test)]
mod tests {
    use super::{is_program, start_line, user_lines};

    #[test]
    fn a_script_runs_by_its_whole_path_and_its_console_closes() {
        use std::{os::windows::process::CommandExt, process::Command};
        let dir = std::env::temp_dir().join(format!("winrust a&b {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bat = dir.join("x y.bat");
        std::fs::write(&bat, "@echo ran").unwrap();
        let lines = user_lines(&bat.to_string_lossy());
        let (_, rest) = lines[0].0.split_once("cmd.exe\" ").unwrap();
        let out = Command::new("cmd.exe").raw_arg(rest).output().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ran");
        assert!(!lines[0].1, "the script's own console is shown");
        assert!(user_lines("devmgmt.msc").iter().all(|l| l.1), "only a helper: hidden");
    }

    #[test]
    fn cmd_hands_the_program_and_its_arguments_on_untouched() {
        use std::{os::windows::process::CommandExt, process::Command};
        let line = start_line(r"C:\a b&c\un.exe", "/S \"x y\"");
        let (_, rest) = line.split_once("cmd.exe\" ").unwrap();
        // the same line with `echo` in the place of `start`
        let out = Command::new("cmd.exe").raw_arg(rest.replacen("start", "echo", 1)).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), r#""" "C:\a b&c\un.exe" /S "x y""#);
    }

    #[test]
    fn programs_are_told_from_shell_targets() {
        for p in ["wt.exe", "taskmgr.exe", r"C:\Windows\System32\taskmgr.exe", "devmgmt.msc", "powercfg.cpl"] {
            assert!(is_program(p), "{p} is a program");
        }
        // these go through explorer.exe like before: it hands them to the shell without needing to be the shell
        for p in ["shell:MyComputerFolder", "ms-settings:", "https://example.com", r"C:\Users", "app.lnk", "regedit"] {
            assert!(!is_program(p), "{p} is not a program");
        }
    }
}
