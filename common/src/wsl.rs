//! Linux distributions (WSL): which are installed, which folder belongs to one, and opening a folder in it.
//! Nothing here starts a distribution except `open_shell` and what is made with `command`.
use crate::reg;
use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

const LXSS: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss";

/// The installed distributions, from the registry: asking the \\wsl.localhost share would start them.
pub fn distros() -> Vec<String> {
    reg::subkeys(LXSS)
        .iter()
        .filter_map(|k| reg::get_text(&format!(r"{LXSS}\{k}"), "DistributionName"))
        .filter(|d| !d.starts_with("docker-desktop"))
        .collect()
}

/// `\\wsl.localhost\Ubuntu\home\me` -> ("Ubuntu", "/home/me"). None for every other path.
pub fn split(p: &Path) -> Option<(String, String)> {
    let s = p.to_str()?.strip_prefix(r"\\")?;
    let (host, rest) = s.split_once('\\')?;
    if !host.eq_ignore_ascii_case("wsl.localhost") && !host.eq_ignore_ascii_case("wsl$") {
        return None;
    }
    let (distro, path) = rest.split_once('\\').unwrap_or((rest, ""));
    (!distro.is_empty()).then(|| (distro.into(), format!("/{}", path.trim_end_matches('\\').replace('\\', "/"))))
}

/// wsl.exe from System32 by its full path, so a wsl.exe lying in the folder being opened is never the one started.
fn exe() -> Option<PathBuf> {
    let mut b = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(b.as_mut_ptr(), 260) } as usize;
    (n > 0 && n < b.len())
        .then(|| PathBuf::from(String::from_utf16_lossy(&b[..n])).join("wsl.exe"))
        .filter(|p| p.is_file())
}

pub fn available() -> bool {
    exe().is_some() && !distros().is_empty()
}

/// wsl.exe's arguments for a shell in `dir`: its own distribution for a Linux folder, the default one for a Windows folder.
fn args(dir: &Path) -> Vec<String> {
    match split(dir) {
        Some((distro, path)) => vec!["-d".into(), distro, "--cd".into(), path],
        None => vec!["--cd".into(), dir.to_string_lossy().into_owned()],
    }
}

/// The Linux shell in `dir`, in the terminal Windows uses by default. No command line is built: names go as separate arguments.
pub fn open_shell(dir: &Path) -> io::Result<()> {
    Command::new(exe().ok_or(io::ErrorKind::NotFound)?).args(args(dir)).spawn().map(drop)
}

/// A program of the distribution `dir` belongs to, run in that folder without a shell in between; its arguments are added
/// by the caller. None for a Windows folder.
pub fn command(dir: &Path) -> Option<Command> {
    split(dir)?;
    let mut c = Command::new(exe()?);
    c.args(args(dir)).arg("--exec");
    Some(c)
}

/// The address VS Code opens on the Linux side (its WSL extension), None for a Windows path.
pub fn vscode_uri(p: &Path) -> Option<String> {
    let enc = |s: &str, keep: &str| {
        s.bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || keep.as_bytes().contains(&b) {
                    (b as char).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect::<String>()
    };
    split(p).map(|(d, path)| format!("vscode-remote://wsl%2B{}{}", enc(&d, "-._"), enc(&path, "/-._~")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_folders() {
        let s = |p: &str| split(Path::new(p));
        assert_eq!(s(r"\\wsl.localhost\Ubuntu\home\me"), Some(("Ubuntu".into(), "/home/me".into())));
        assert_eq!(s(r"\\WSL$\Ubuntu-24.04\"), Some(("Ubuntu-24.04".into(), "/".into())));
        assert_eq!(s(r"\\wsl.localhost\Ubuntu"), Some(("Ubuntu".into(), "/".into())));
        assert!(s(r"\\server\Ubuntu\home").is_none() && s(r"C:\home").is_none() && s(r"\\wsl.localhost\").is_none());
    }

    #[test]
    fn names_stay_one_argument() {
        assert_eq!(args(Path::new(r"C:\a & b; c")), ["--cd", r"C:\a & b; c"]);
        assert_eq!(args(Path::new(r"\\wsl.localhost\Ubuntu\home\a b")), ["-d", "Ubuntu", "--cd", "/home/a b"]);
    }

    #[test]
    fn vscode_addresses() {
        assert_eq!(
            vscode_uri(Path::new(r"\\wsl.localhost\Ubuntu\home\a b#ç")).unwrap(),
            "vscode-remote://wsl%2BUbuntu/home/a%20b%23%C3%A7"
        );
        assert!(vscode_uri(Path::new(r"C:\x")).is_none());
    }
}
