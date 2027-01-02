//! Shared UAC elevation policy for wintools: `app.manifest` stays `asInvoker` so accessories and pass-throughs
//! never force prompts, while admin tools (mirroring Windows' `highestAvailable`) elevate on launch when appropriate.
use crate::gui::w;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    Security::{GetTokenInformation, TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TokenElevationType, TokenElevationTypeLimited},
    System::Threading::{GetCurrentProcess, OpenProcessToken},
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOW},
};

/// Sentinel passed to the re-launched process so a failed/partial elevation never loops.
const NO_ELEVATE_FLAG: &str = "--no-elevate";

/// Sub-tools that mirror Windows' `highestAvailable` behavior by prompting a limited administrator on launch.
const AUTO_ELEVATE_TOOLS: &[&str] = &["regedit"];

fn auto_elevate_tool(tool: &str) -> Option<&'static str> {
    AUTO_ELEVATE_TOOLS.iter().copied().find(|t| t.eq_ignore_ascii_case(tool))
}

/// True when `arg` is the internal elevation loop-guard sentinel.
pub(crate) fn is_sentinel(arg: &str) -> bool {
    arg == NO_ELEVATE_FLAG
}

/// True when this process is an internal elevated relaunch (`<tool> ... --no-elevate`),
/// so startup dispatch ignores the sentinel during IFEO routing while keeping it for `maybe_elevate`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn is_relaunch(tool: &str, args: &[String]) -> bool {
    auto_elevate_tool(tool).is_some() && args.iter().any(|a| is_sentinel(a))
}

/// Whether `tool` should auto-elevate on startup given the current process token, compat layer, and arguments.
fn should_auto_elevate(tool: &str, args: &[String], kind: Option<TOKEN_ELEVATION_TYPE>, compat: &str) -> bool {
    auto_elevate_tool(tool).is_some() && !args.iter().any(|a| is_sentinel(a)) && can_elevate(kind, compat)
}

/// Only an administrator's limited token is raised: a standard user keeps the program as it is, and an elevated one has
/// nothing to ask for. Respects `__COMPAT_LAYER=RunAsInvoker`.
pub(crate) fn can_elevate(kind: Option<TOKEN_ELEVATION_TYPE>, compat: &str) -> bool {
    kind == Some(TokenElevationTypeLimited)
        && !compat.split_whitespace().any(|l| l.eq_ignore_ascii_case("RunAsInvoker"))
}

pub(crate) fn elevation_type() -> Option<TOKEN_ELEVATION_TYPE> {
    let (mut token, mut kind, mut n): (_, TOKEN_ELEVATION_TYPE, u32) = (null_mut(), 0, 0);
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let ok = GetTokenInformation(
            token,
            TokenElevationType,
            (&mut kind as *mut TOKEN_ELEVATION_TYPE).cast(),
            size_of::<TOKEN_ELEVATION_TYPE>() as u32,
            &mut n,
        );
        CloseHandle(token);
        (ok != 0).then_some(kind)
    }
}

/// Quotes a single argument for Windows `CommandLineToArgvW` parsing.
fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| matches!(c, ' ' | '\t' | '"')) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Builds the parameter string for the elevated re-launch, preserving any caller arguments and adding the loop guard.
fn relaunch_params(tool: &str, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 2);
    parts.push(tool.to_string());
    for arg in args {
        if !is_sentinel(arg) {
            parts.push(quote_win_arg(arg));
        }
    }
    parts.push(NO_ELEVATE_FLAG.to_string());
    parts.join(" ")
}

/// Removes the internal loop-guard sentinel from `args` for auto-elevate tools so handlers never see it.
pub(crate) fn strip_sentinel(tool: &str, args: &mut Vec<String>) {
    if auto_elevate_tool(tool).is_some() {
        args.retain(|a| !is_sentinel(a));
    }
}

/// Re-launches this executable elevated for `tool` when needed. Returns `true` when the elevated instance started
/// and this unelevated process should exit; returns `false` on cancel/failure so the caller opens unelevated.
pub(crate) fn maybe_elevate(tool: &str, args: &[String]) -> bool {
    let Some(canonical) = auto_elevate_tool(tool) else { return false };
    let compat = std::env::var("__COMPAT_LAYER").unwrap_or_default();
    if !should_auto_elevate(canonical, args, elevation_type(), &compat) {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let verb = w("runas");
    let exe_w: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let params = w(&relaunch_params(canonical, args));
    let code = unsafe { ShellExecuteW(null_mut(), verb.as_ptr(), exe_w.as_ptr(), params.as_ptr(), null(), SW_SHOW) };
    code as isize > 32
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::{TokenElevationTypeDefault, TokenElevationTypeFull};

    #[test]
    fn only_listed_tools_elevate_for_a_limited_administrator() {
        assert!(should_auto_elevate("regedit", &[], Some(TokenElevationTypeLimited), ""));
        assert!(should_auto_elevate("Regedit", &[], Some(TokenElevationTypeLimited), ""));
        assert!(!should_auto_elevate("regedit", &[NO_ELEVATE_FLAG.to_string()], Some(TokenElevationTypeLimited), ""));
        assert!(!should_auto_elevate("regedit", &[], Some(TokenElevationTypeLimited), "~ RunAsInvoker"));
        assert!(!should_auto_elevate("regedit", &[], Some(TokenElevationTypeDefault), ""), "standard user");
        assert!(!should_auto_elevate("regedit", &[], Some(TokenElevationTypeFull), ""), "already elevated");
        assert!(!should_auto_elevate("regedit", &[], None, ""));
        for tool in ["notepad", "calc", "player", "notify", "events", "devices", "disks"] {
            assert!(
                !should_auto_elevate(tool, &[], Some(TokenElevationTypeLimited), ""),
                "{tool} should stay unelevated"
            );
        }
    }

    #[test]
    fn relaunch_params_quotes_and_preserves_args_without_duplicating_sentinel() {
        assert_eq!(relaunch_params("regedit", &[]), "regedit --no-elevate");
        assert_eq!(
            relaunch_params("regedit", &["/m".into(), r"C:\my dir\a.reg".into(), NO_ELEVATE_FLAG.into()]),
            r#"regedit /m "C:\my dir\a.reg" --no-elevate"#
        );
        assert_eq!(quote_win_arg(r#"a\"b\"#), r#""a\\\"b\\""#);
    }

    #[test]
    fn strip_sentinel_only_affects_auto_elevate_tools() {
        let mut reg_args = vec!["/m".to_string(), NO_ELEVATE_FLAG.to_string()];
        strip_sentinel("regedit", &mut reg_args);
        assert_eq!(reg_args, vec!["/m".to_string()]);

        let mut note_args = vec![NO_ELEVATE_FLAG.to_string()];
        strip_sentinel("notepad", &mut note_args);
        assert_eq!(note_args, vec![NO_ELEVATE_FLAG.to_string()]);
    }

    #[test]
    fn is_relaunch_matches_only_auto_elevate_sentinel_relaunches() {
        assert!(is_relaunch("regedit", &[NO_ELEVATE_FLAG.into()]));
        assert!(is_relaunch("Regedit", &["/m".into(), NO_ELEVATE_FLAG.into()]));
        assert!(!is_relaunch("regedit", &[]));
        assert!(!is_relaunch("regedit.exe", &[NO_ELEVATE_FLAG.into()]));
        assert!(!is_relaunch(r"C:\Windows\regedit.exe", &[NO_ELEVATE_FLAG.into()]));
        assert!(!is_relaunch("notepad", &[NO_ELEVATE_FLAG.into()]));
    }
}
