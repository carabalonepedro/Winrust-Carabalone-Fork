//! The installed programs and their own uninstallers: Windows' classic list, shared by Settings, Start and the search card.

use crate::{launch, reg};

const KEYS: [&str; 3] = [
    r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
    r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Program {
    pub name: String,
    pub version: String,
    pub uninstall: String,
    pub date: String, // "YYYYMMDD", empty when the program did not say
    pub kb: u32,
    pub publisher: String,
    pub place: String,    // the folder it says it is installed in, as written
    pub picture: String,  // DisplayIcon as written: a file, maybe with ",index"
    pub comments: String, // what some makers write about the program
    pub id: String,       // the key's name; a product code for Windows Installer's programs
    pub mine: bool,       // installed for this user only
    pub guessed: bool,    // `date` is when the entry last changed: the program gave none
    dir: String,          // where it is installed, lower-case, no trailing backslash
    icon: String,         // the exe of its icon, lower-case
}

/// The programs of the classic list (HKLM 64/32-bit and HKCU), by name; components and updates are left out.
pub fn programs() -> Vec<Program> {
    let mut out: Vec<Program> = vec![];
    for base in KEYS {
        for sub in reg::subkeys(base) {
            let key = format!(r"{base}\{sub}");
            let get = |v: &str| reg::get_text(&key, v).filter(|s| !s.trim().is_empty()).map(expand);
            let (Some(name), Some(uninstall)) = (get("DisplayName"), get("UninstallString")) else { continue };
            if reg::get_dword(&key, "SystemComponent") == Some(1) || get("ParentKeyName").is_some() {
                continue;
            }
            if !out.iter().any(|a| a.name == name) {
                let said = get("InstallDate").filter(|d| d.len() == 8 && d.bytes().all(|c| c.is_ascii_digit()));
                let (place, picture) =
                    (get("InstallLocation").unwrap_or_default(), get("DisplayIcon").unwrap_or_default());
                out.push(Program {
                    publisher: get("Publisher").unwrap_or_default(),
                    comments: get("Comments").unwrap_or_default(),
                    mine: base.starts_with("HKCU"),
                    guessed: said.is_none(),
                    version: get("DisplayVersion").unwrap_or_default(),
                    date: said.or_else(|| reg::changed(&key)).unwrap_or_default(),
                    kb: reg::get_dword(&key, "EstimatedSize").unwrap_or(0),
                    dir: folder(&place),
                    icon: icon_exe(&picture),
                    place: place.trim().trim_matches('"').to_string(),
                    picture,
                    name,
                    uninstall,
                    id: sub,
                });
            }
        }
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

impl Program {
    /// The exe of its uninstaller.
    pub fn uninstall_exe(&self) -> String {
        split(&self.uninstall).0
    }

    /// Whether `d` can be this program's own folder: not a drive, not `Program Files`, not Windows' own.
    pub fn owns(&self, d: &std::path::Path) -> bool {
        let d = folder(&d.to_string_lossy());
        own_folder(&d) && !d.contains(r"\package cache\")
    }
}

/// `%ProgramFiles%\X` -> `C:\Program Files\X`
fn expand(s: String) -> String {
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
    if !s.contains('%') {
        return s;
    }
    let from: Vec<u16> = s.encode_utf16().chain([0]).collect();
    let mut to = vec![0u16; 4096];
    let n = unsafe { ExpandEnvironmentStringsW(from.as_ptr(), to.as_mut_ptr(), to.len() as u32) } as usize;
    if n == 0 || n > to.len() { s } else { String::from_utf16_lossy(&to[..n - 1]) }
}

fn folder(s: &str) -> String {
    s.trim().trim_matches('"').trim_end_matches('\\').to_lowercase()
}

/// `"C:\X\a.exe",0` -> `c:\x\a.exe`
fn icon_exe(s: &str) -> String {
    let s = s.trim().to_lowercase();
    let s = match s.rsplit_once(',') {
        Some((p, n)) if n.trim().parse::<i32>().is_ok() => p,
        _ => &s,
    };
    s.trim().trim_matches('"').to_string()
}

/// A folder that can belong to one program only: not a drive, not `Program Files`, not Windows' own.
fn own_folder(d: &str) -> bool {
    let parts: Vec<&str> = d.split('\\').filter(|p| !p.is_empty()).collect();
    let shared = ["program files", "program files (x86)", "programdata", "users", "common files"];
    parts.len() >= 2
        && parts[1] != "windows"
        && !shared.contains(parts.last().unwrap())
        && !(parts[1] == "users"
            && (parts.len() < 5 || matches!(*parts.last().unwrap(), "local" | "roaming" | "programs")))
}

fn inside(path: &str, dir: &str) -> bool {
    own_folder(dir) && path.strip_prefix(dir).is_some_and(|r| r.starts_with('\\'))
}

/// "7-zip" and "7-zip 24.08 (x64)", "notepad++" and "notepad++ (64-bit x64)" are the same program.
fn same_name(app: &str, program: &str) -> bool {
    program.strip_prefix(app).is_some_and(|r| {
        let r = r.trim_start_matches([' ', '-']);
        r.is_empty() || r.starts_with(['(', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9'])
    })
}

/// The program an app belongs to, best evidence first: its exe is the one on the program's icon, lies in the program's
/// folder (the deepest one), lies next to the uninstaller, or the names agree. `target` is the app's exe ("" = unknown).
pub fn find<'a>(list: &'a [Program], name: &str, target: &str) -> Option<&'a Program> {
    let (name, target) = (name.trim().to_lowercase(), target.trim().to_lowercase());
    let named = |p: &&Program| !name.is_empty() && same_name(&name, &p.name.to_lowercase());
    if !target.is_empty() {
        let deep = |d: &str| if inside(&target, d) { d.len() } else { 0 };
        let next = |p: &Program| {
            let (exe, _) = split(&p.uninstall);
            let exe = exe.to_lowercase();
            exe.rsplit_once('\\').map_or(0, |(d, _)| deep(d))
        };
        let icon = |p: &&Program| p.icon == target && target.rsplit_once('\\').is_some_and(|(d, _)| own_folder(d));
        let by_place = |f: &dyn Fn(&Program) -> usize| {
            let best = list.iter().map(f).max().filter(|&n| n > 0)?;
            let mut same = list.iter().filter(|p| f(p) == best);
            let first = same.next()?;
            // several programs in one folder: only a name can tell them apart
            if same.next().is_some() { list.iter().filter(|p| f(p) == best).find(named) } else { Some(first) }
        };
        let one_icon = || {
            let mut same = list.iter().filter(icon);
            same.next().filter(|_| same.next().is_none())
        };
        if let Some(p) = (list.iter().filter(icon).find(named))
            .or_else(one_icon)
            .or_else(|| by_place(&|p| deep(&p.dir)))
            .or_else(|| by_place(&next))
        {
            return Some(p);
        }
    }
    // By name only. A program known to live elsewhere is not it: a portable copy of Git is not the installed one.
    let elsewhere = |p: &Program| {
        !target.is_empty() && (own_folder(&p.dir) || p.icon.rsplit_once('\\').is_some_and(|(d, _)| own_folder(d)))
    };
    let mut same = list.iter().filter(named).filter(|p| !elsewhere(p));
    let first = same.next()?;
    let exact = || list.iter().find(|p| p.name.to_lowercase() == name && !elsewhere(p));
    exact().or_else(|| same.next().is_none().then_some(first)) // "Blender" with two versions installed: no guess
}

/// A command line as (exe, the rest). An unquoted path with spaces ends at its `.exe`.
fn split(cmd: &str) -> (String, String) {
    let cmd = cmd.trim();
    if let Some((exe, rest)) = cmd.strip_prefix('"').and_then(|r| r.split_once('"')) {
        return (exe.into(), rest.trim().into());
    }
    let low = cmd.to_ascii_lowercase();
    let end = low.match_indices(".exe").map(|(i, _)| i + 4).find(|&e| low[e..].is_empty() || low[e..].starts_with(' '));
    let end = end.or_else(|| cmd.find(' ')).unwrap_or(cmd.len());
    (cmd[..end].into(), cmd[end..].trim().into())
}

/// What to run for an uninstall: Windows Installer's `/I{id}` opens its repair page, `/X{id}` removes.
fn command(cmd: &str) -> (String, String) {
    let (exe, args) = split(cmd);
    let low = exe.to_ascii_lowercase();
    let msi = low == "msiexec" || low.ends_with("msiexec.exe");
    let args = match args.get(..2) {
        Some(a) if msi && a.eq_ignore_ascii_case("/i") => format!("/X{}", &args[2..]),
        _ => args,
    };
    (exe, args)
}

/// Starts a program's own uninstaller with the user's normal rights: its file may lie where any program can replace it.
/// One that needs admin rights asks for them.
pub fn start(p: &Program) -> bool {
    let (exe, args) = command(&p.uninstall);
    launch::user_command(&exe, &args)
}

/// The exe a shortcut leads to, "" when it has none.
#[cfg(feature = "text")]
pub fn shortcut_target(lnk: &str) -> String {
    use windows::Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile, STGM,
        },
        UI::Shell::{IShellLinkW, ShellLink},
    };
    use windows_core::{HSTRING, Interface};
    let get = || -> windows_core::Result<String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.cast::<IPersistFile>()?.Load(&HSTRING::from(lnk), STGM(0))?;
            let mut b = [0u16; 520];
            link.GetPath(&mut b, std::ptr::null_mut(), 0)?;
            Ok(String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(0)]))
        }
    };
    get().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str, dir: &str, icon: &str, un: &str) -> Program {
        Program {
            name: name.into(),
            dir: folder(dir),
            icon: icon_exe(icon),
            uninstall: un.into(),
            ..Default::default()
        }
    }

    #[test]
    fn an_app_finds_its_own_program_and_no_other() {
        let list = [
            p("Google Chrome", r"C:\Program Files\Google\Chrome\Application", "", "x"),
            p("7-Zip 24.08 (x64)", r"C:\Program Files\7-Zip\", r"C:\Program Files\7-Zip\7zFM.exe", "x"),
            p(
                "Discord",
                "",
                r"C:\Users\a\AppData\Local\Discord\app.ico",
                r"C:\Users\a\AppData\Local\Discord\Update.exe --uninstall",
            ),
            p("Some Tool", r"C:\Program Files", "", "x"),
            p("Suite Writer", r"C:\Program Files\Suite", "", "x"),
            p("Suite Calc", r"C:\Program Files\Suite", "", "x"),
        ];
        let f = |n: &str, t: &str| find(&list, n, t).map(|p| p.name.as_str());
        assert_eq!(f("Chrome", r"C:\Program Files\Google\Chrome\Application\chrome.exe"), Some("Google Chrome"));
        assert_eq!(f("7-Zip File Manager", r"C:\Program Files\7-Zip\7zFM.exe"), Some("7-Zip 24.08 (x64)"));
        assert_eq!(f("7-Zip", ""), Some("7-Zip 24.08 (x64)"));
        assert_eq!(f("Discord PTB", r"C:\Users\a\AppData\Local\Discord\app-1\Discord.exe"), Some("Discord"));
        assert_eq!(f("Suite Calc", r"C:\Program Files\Suite\calc.exe"), Some("Suite Calc"));
        assert_eq!(f("Suite Help", r"C:\Program Files\Suite\help.exe"), None, "two programs share the folder");
        assert_eq!(f("Other", r"C:\Program Files\Other\o.exe"), None, "Program Files is nobody's folder");
        assert_eq!(f("Notepad", r"C:\Windows\System32\notepad.exe"), None);
        assert_eq!(f("Disc", ""), None, "part of a name is not the name");
        assert_eq!(f("7-Zip", r"D:\Portable\7-Zip\7z.exe"), None, "a portable copy is not the installed one");

        let list = [
            p("Games Box", r"D:\Games", "", "x"),
            p("B Deluxe", "", r"D:\Games\B\b.exe", "x"),
            p("Blender 4.2", "", "", "x"),
            p("Blender 4.5", "", "", "x"),
        ];
        let f = |n: &str, t: &str| find(&list, n, t).map(|p| p.name.as_str());
        assert_eq!(f("B", r"D:\Games\B\b.exe"), Some("B Deluxe"), "its own icon before the folder around it");
        assert_eq!(f("Blender", ""), None, "two versions: no guess");
        assert_eq!(f("Blender 4.5", ""), Some("Blender 4.5"));
    }

    #[test]
    fn variables_in_the_registry_are_expanded() {
        assert_eq!(expand(r"%SystemRoot%\x".into()).to_lowercase(), r"c:\windows\x");
        assert_eq!(expand("100% x".into()), "100% x");
    }

    #[test]
    fn command_lines_are_split_at_the_program() {
        assert_eq!(command(r#""C:\a b\un.exe" /S"#), (r"C:\a b\un.exe".into(), "/S".into()));
        assert_eq!(command(r"C:\a b\un.exe /S"), (r"C:\a b\un.exe".into(), "/S".into()));
        assert_eq!(command("MsiExec.exe /I{AB}"), ("MsiExec.exe".into(), "/X{AB}".into()));
        assert_eq!(command("MsiExec.exe /X{AB} /qb"), ("MsiExec.exe".into(), "/X{AB} /qb".into()));
        assert_eq!(command(r"C:\a\setup.exe /install"), (r"C:\a\setup.exe".into(), "/install".into()));
    }
}
