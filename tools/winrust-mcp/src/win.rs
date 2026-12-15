//! Windows side of the policy, and what the process gives up at start.
use crate::session::{Ask, Session, clean};
use std::{
    fs::{self, File, Metadata},
    io,
    os::windows::{ffi::OsStringExt, fs::MetadataExt, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
    sync::mpsc,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Globalization::GetUserDefaultUILanguage,
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN, GetDriveTypeW, GetFileInformationByHandle, GetFinalPathNameByHandleW,
    },
    System::Threading::{
        ProcessChildProcessPolicy, ProcessDynamicCodePolicy, ProcessExtensionPointDisablePolicy,
        ProcessImageLoadPolicy, ProcessSignaturePolicy, SetProcessMitigationPolicy,
    },
    UI::WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_TOPMOST, MB_YESNO, MessageBoxW},
};

pub fn fold(s: &str) -> String {
    s.to_lowercase()
}

pub fn too_wide(n: &[String]) -> bool {
    n.len() <= 2 && n[0].eq_ignore_ascii_case("users")
}

/// A plain `X:\...` path and nothing else: no UNC, no device path, no stream, no name Windows would silently change.
pub fn well_formed(p: &str) -> Result<(), String> {
    let b = p.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || !matches!(b[2], b'\\' | b'/') {
        return Err("only absolute local paths like C:\\folder are accepted".into());
    }
    if p[2..].contains(':') || p.chars().any(|c| c.is_control() || "*?\"<>|".contains(c)) {
        return Err("the path has characters that are not allowed".into());
    }
    if p[3..].split(['\\', '/']).any(|c| c != "." && c != ".." && c.ends_with(['.', ' '])) {
        return Err("a name in the path ends with a dot or a space".into());
    }
    Ok(())
}

pub fn canonical(p: &Path) -> Option<PathBuf> {
    // resolving a link that points at \\server\share makes Windows connect there and offer the user's NTLM hash: nothing is
    // followed until the path and every link on the way are known to stay on local drives
    let lexical = resolve(Path::new(""), p).and_then(|p| plain(&p)).filter(|l| local_drive(l))?;
    local_links(&lexical, 0).then_some(())?;
    fs::canonicalize(&lexical).ok().and_then(|c| plain(&c)).filter(|c| local_drive(c))
}

/// True when no link or junction on the way to `p` leads off the local drives, checked without following any of them.
fn local_links(p: &Path, depth: u32) -> bool {
    real(p, depth).is_some()
}

/// `p` with every link in it replaced by where it leads, checked on the way: None when a link leads off the local drives,
/// cannot be read, or links go 16 deep. A relative target is resolved against where its link really is, so after a link
/// the walk carries on from the link's target, never from the path as written.
fn real(p: &Path, depth: u32) -> Option<PathBuf> {
    use std::path::Component::{CurDir, ParentDir, Prefix, RootDir};
    if depth > 16 {
        return None; // a loop, or too deep to be worth it
    }
    let parts: Vec<_> = p.components().collect();
    let mut at = PathBuf::new();
    for (i, c) in parts.iter().enumerate() {
        match c {
            CurDir => continue,
            // not looked at: to Windows a bare `C:` is the current folder on that drive, which may well be a link
            Prefix(_) | RootDir => {
                at.push(c);
                continue;
            }
            ParentDir => {
                at = resolve(&at, Path::new(".."))?;
                continue;
            }
            _ => at.push(c),
        }
        let m = match fs::symlink_metadata(&at) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // the rest does not exist: nothing more to follow
                parts[i + 1..].iter().for_each(|r| at.push(r));
                return plain(&at).filter(|a| local_drive(a));
            }
            Err(_) => return None, // cannot be looked at, so cannot be vouched for
        };
        if !m.file_type().is_symlink() {
            continue;
        }
        let target = fs::read_link(&at).ok()?;
        // Windows resolves a relative target's `..` against the link's folder, by name: so is it resolved here
        let next = if target.is_absolute() || target.has_root() {
            resolve(Path::new(""), &target)
        } else {
            resolve(at.parent()?, &target)
        };
        let next = next.and_then(|n| plain(&n)).filter(|n| local_drive(n))?;
        at = real(&next, depth + 1)?;
    }
    Some(at)
}

/// `base` joined with `rel`, with `.` and `..` applied by name; None when `..` climbs above the root.
fn resolve(base: &Path, rel: &Path) -> Option<PathBuf> {
    use std::path::Component::*;
    let mut out = PathBuf::new();
    for c in base.components().chain(rel.components()) {
        match c {
            Prefix(_) | RootDir => out.push(c),
            CurDir => {}
            ParentDir => {
                if matches!(out.components().next_back(), None | Some(Prefix(_) | RootDir)) {
                    return None;
                }
                out.pop();
            }
            Normal(n) => out.push(n),
        }
    }
    Some(out)
}

/// `canonical` already refuses network drives; another local drive is only reached through its own --root.
pub fn same_volume(p: &Path, root: &Path) -> bool {
    p.components().next() == root.components().next()
}

pub fn open(p: &Path) -> io::Result<File> {
    File::open(p)
}

pub fn opened_path(f: &File) -> Option<PathBuf> {
    let mut b = vec![0u16; 32_768];
    let n = unsafe { GetFinalPathNameByHandleW(f.as_raw_handle(), b.as_mut_ptr(), b.len() as u32, 0) } as usize;
    (n > 0 && n < b.len()).then(|| PathBuf::from(std::ffi::OsString::from_wide(&b[..n]))).and_then(|p| plain(&p))
}

pub fn links(f: &File) -> Option<u64> {
    let mut i: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    (unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut i) } != 0).then_some(i.nNumberOfLinks as u64)
}

/// A placeholder of OneDrive and the like: reading it starts a download.
pub fn cloud_only(m: &Metadata) -> bool {
    cloud_attr(m.file_attributes())
}

fn cloud_attr(a: u32) -> bool {
    a & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_RECALL_ON_OPEN) != 0
}

/// Junctions, symbolic links and mount points (every reparse tag that names another place): a walk never goes through one.
/// OneDrive folders and files are reparse points too, but not links: they are ordinary entries.
pub fn is_link(m: &Metadata) -> bool {
    m.file_type().is_symlink()
}

/// `\\?\C:\x` -> `C:\x`; None for everything that is not a drive-letter path (network, volume GUID).
fn plain(p: &Path) -> Option<PathBuf> {
    let mut c = p.components();
    let Component::Prefix(x) = c.next()? else { return None };
    let (Prefix::VerbatimDisk(d) | Prefix::Disk(d)) = x.kind() else { return None };
    let mut out = PathBuf::from(format!("{}:\\", d.to_ascii_uppercase() as char));
    out.extend(c.filter(|c| matches!(c, Component::Normal(_))));
    Some(out)
}

fn local_drive(p: &Path) -> bool {
    let Some(d) = p.to_str().and_then(|s| s.get(..3)) else { return false };
    let w: Vec<u16> = d.encode_utf16().chain([0]).collect();
    matches!(unsafe { GetDriveTypeW(w.as_ptr()) }, 2 | 3 | 6) // removable, fixed, RAM disk; never a network drive
}

/// Given up for good, before the first request: starting programs, generating code, and loading DLLs that are not signed by
/// Microsoft or that come from the network. Windows has no such switch for sockets: this program simply has no networking code.
pub fn lock_down(_roots: &[PathBuf]) -> Result<String, String> {
    for (what, policy, flags) in [
        ("child processes", ProcessChildProcessPolicy, 1u32),
        ("dynamic code", ProcessDynamicCodePolicy, 1),
        ("extension points", ProcessExtensionPointDisablePolicy, 1),
        ("remote images", ProcessImageLoadPolicy, 0b11), // NoRemoteImages | NoLowMandatoryLabelImages
        ("unsigned images", ProcessSignaturePolicy, 1),  // MicrosoftSignedOnly
    ] {
        if unsafe { SetProcessMitigationPolicy(policy, &flags as *const u32 as _, 4) } == 0 {
            return Err(format!("cannot block {what}: {}", io::Error::last_os_error()));
        }
    }
    Ok("Windows: starting programs, dynamic code and foreign DLLs are blocked for this process; it has no networking code".into())
}

pub fn run(mut s: Session) -> Result<(), String> {
    let state = lock_down(s.policy().roots())?;
    eprintln!("winrust-mcp: {state}");
    crate::serve(&mut io::stdin().lock(), &mut io::stdout().lock(), |m| {
        s.poll();
        Ok(crate::access_request(&mut s, &m).or_else(|| crate::answer(s.policy(), &state, &m)))
    })
    .map_err(|e| e.to_string())
}

/// The window runs on its own thread; it closes with the process.
struct Window(Option<mpsc::Receiver<bool>>);

impl Ask for Window {
    fn ask(&mut self, folder: &Path, reason: &str) {
        let (tx, rx) = mpsc::channel();
        let (f, r) = (folder.to_string_lossy().into_owned(), reason.to_string());
        std::thread::spawn(move || tx.send(ask(&f, &r)));
        self.0 = Some(rx);
    }
    fn answer(&mut self) -> Option<bool> {
        match self.0.as_ref()?.try_recv() {
            Err(mpsc::TryRecvError::Empty) => None,
            r => Some(r == Ok(true)),
        }
    }
}

pub fn asker(_: Option<&str>) -> Result<Option<Box<dyn Ask>>, String> {
    Ok(Some(Box::new(Window(None))))
}

/// `--approver-service`: shows the questions of the Linux build, one per line, and answers "yes" or "no". Ends with its client,
/// taking an open window along.
pub fn approver_service() -> io::Result<()> {
    for line in io::stdin().lines() {
        let q: serde_json::Value = serde_json::from_str(&line?).unwrap_or_default();
        std::thread::spawn(move || {
            let yes = q["folder"].as_str().is_some_and(|f| {
                ask(&format!("WSL: {}", clean(f, 1000)), &clean(q["reason"].as_str().unwrap_or(""), 300))
            });
            println!("{}", if yes { "yes" } else { "no" });
        });
    }
    Ok(())
}

/// The question to the user. "No" is the default button, and a yes within the first second is asked again: it was a key
/// meant for the window the user was typing in.
fn ask(folder: &str, reason: &str) -> bool {
    let pt = unsafe { GetUserDefaultUILanguage() } & 0x3FF == 0x16;
    let (title, text) = if pt {
        (
            "WinRust: pedido de acesso da IA",
            format!(
                "A IA pede para LER esta pasta e tudo dentro dela:\n\n{folder}\n\nMotivo informado pela IA: {reason}\n\nO que ela ler será enviado ao modelo. A permissão vale até o fim desta sessão.\n\nPermitir?"
            ),
        )
    } else {
        (
            "WinRust: the AI asks for access",
            format!(
                "The AI asks to READ this folder and everything in it:\n\n{folder}\n\nReason given by the AI: {reason}\n\nWhat it reads is sent to the model. The permission lasts until this session ends.\n\nAllow?"
            ),
        )
    };
    let w = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (title, text) = (w(title), w(&text));
    loop {
        let t = Instant::now();
        let r = unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST,
            )
        };
        if r != IDYES || t.elapsed() > Duration::from_secs(1) {
            return r == IDYES;
        }
    }
}

/// Files by name from WinRust's index, at once and for the whole drive. None: no index for this drive (rust-search is not
/// installed), or more hits than it tells. The caller filters: the index knows every file on the drive.
pub fn index(dir: &Path, words: &str) -> Option<Vec<PathBuf>> {
    let s = winrust_common::search::ask(dir.to_str()?.chars().next()?, words)?.ok()?;
    (!s.lines().any(|l| l.starts_with("... ")))
        .then(|| s.lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect())
}

#[cfg(test)]
mod tests {
    #[test]
    fn dot_dot_in_a_link_target_is_applied_by_name() {
        let r = |b: &str, t: &str| resolve(Path::new(b), Path::new(t)).map(|p| p.to_string_lossy().into_owned());
        assert_eq!(r(r"C:\a\b", r"..\c").as_deref(), Some(r"C:\a\c"));
        assert_eq!(r(r"C:\a", r".\x\..\y").as_deref(), Some(r"C:\a\y"));
        assert_eq!(r(r"C:\a", r"..\..\x"), None, "above the root");
        // a `..` never turns a local path into a share
        assert_eq!(r("", r"\\srv\share\..\..\x"), None);
    }

    /// Started from inside a junction, `C:` alone is that junction: it must not lead the walk elsewhere.
    #[test]
    fn the_drive_itself_is_never_a_link() {
        let d = std::env::temp_dir().join(format!("wrmcp-cwd-{}", std::process::id()));
        fs::create_dir_all(d.join("real")).unwrap();
        fs::write(d.join(r"real\f.txt"), "x").unwrap();
        let j = d.join("j");
        assert!(
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(&j)
                .arg(d.join("real"))
                .output()
                .unwrap()
                .status
                .success()
        );
        let was = std::env::current_dir().unwrap();
        std::env::set_current_dir(&j).unwrap();
        let got = real(&j.join("f.txt"), 0);
        std::env::set_current_dir(was).unwrap();
        assert_eq!(got, Some(d.join(r"real\f.txt")));
        assert_eq!(canonical(&d.join(r"real\..\real\f.txt")), canonical(&d.join(r"real\f.txt")));
        let _ = fs::remove_dir(&j);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn dot_dot_after_a_link_is_taken_from_where_the_link_leads() {
        let d = std::env::temp_dir().join(format!("wrmcp-chain-{}", std::process::id()));
        fs::create_dir_all(d.join(r"deep\inner")).unwrap();
        let mk = |link: &Path, to: &Path| {
            let ok = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(link)
                .arg(to)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "junction {link:?}");
        };
        // a -> deep\inner: a\.. is deep, not the folder a is written in
        mk(&d.join("a"), &d.join(r"deep\inner"));
        let got = real(&d.join("a").join("x"), 0).unwrap();
        assert_eq!(got, d.join(r"deep\inner\x"));
        let _ = std::process::Command::new("cmd").args(["/c", "rmdir"]).arg(d.join("a")).output();
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn links_to_the_network_are_never_followed() {
        let d = std::env::temp_dir().join(format!("wrmcp-links-{}", std::process::id()));
        fs::create_dir_all(d.join("real")).unwrap();
        // junctions need no privilege, unlike symbolic links
        let junction = |name: &str, to: &str| {
            std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(d.join(name)).arg(to).output().unwrap()
        };
        junction("ok", &d.join("real").to_string_lossy());
        junction("net", r"\\127.0.0.1\c$");
        let ok = local_links(&plain(&d.join(r"ok\x")).unwrap(), 0);
        let net = d.join("net").exists().then(|| local_links(&plain(&d.join(r"net\x")).unwrap(), 0));
        assert!(canonical(Path::new(r"\\127.0.0.1\c$\Windows")).is_none());
        let _ = fs::remove_dir_all(&d);
        assert!(ok);
        assert_ne!(net, Some(true));
    }

    use super::*;

    #[test]
    fn unusual_path_forms_are_refused() {
        for p in [
            r"\\server\share\a.txt",
            r"\\?\C:\work\a.txt",
            r"\\.\PhysicalDrive0",
            r"\\.\pipe\x",
            r"C:work\a.txt",
            r"work\a.txt",
            "",
            "C:",
            r"C:\work\a.txt:stream",
            r"C:\work\a.txt::$DATA",
            r"C:\work\.ssh.\x",
            r"C:\work\AppData \x",
            "C:\\work\\a\0.txt",
            r"C:\work\*.txt",
            "//server/share",
            r"\\wsl.localhost\Ubuntu\etc\shadow",
        ] {
            assert!(well_formed(p).is_err(), "{p:?}");
        }
        assert!(well_formed(r"C:\work\a b\ç.txt").is_ok() && well_formed("C:/work/a.txt").is_ok());
    }

    #[test]
    fn cloud_placeholders() {
        assert!(
            cloud_attr(FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) && cloud_attr(FILE_ATTRIBUTE_OFFLINE) && !cloud_attr(0x20)
        );
    }
}
