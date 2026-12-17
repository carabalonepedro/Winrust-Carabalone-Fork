//! What the assistant may see. Deny by default: only the folders given with --root, minus the protected names below.
//! Every check is made on the path the system itself resolved (links, junctions, 8.3 names and `..` already followed).
use crate::os;
use std::{
    fs::File,
    path::{Component, Path, PathBuf},
};

/// Folder names that are never entered, at any depth. Every name starting with a dot is refused as well (.ssh, .aws, .git, .claude ...).
const DIRS: &[&str] = &[
    "windows",
    "windows.old",
    "program files",
    "program files (x86)",
    "programdata",
    "appdata",
    "application data",
    "local settings",
    "$recycle.bin",
    "system volume information",
    "recovery",
    "$windows.~bt",
    "$windows.~ws",
    "perflogs",
    "config.msi",
    "personal vault",
    "cofre pessoal",
    "lost+found",
];
const EXTS: &[&str] = &[
    "pem", "key", "pfx", "p12", "p8", "ppk", "jks", "keystore", "kdbx", "kdb", "ovpn", "rdp", "gpg", "asc", "pst",
    "ost", "wallet", "tfstate",
];
/// Parts of a name that mark secrets.
const WORDS: &[&str] = &[
    "credential",
    "credencia",
    "secret",
    "password",
    "passwd",
    "senha",
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    "ntuser",
    "usrclass",
    "service-account",
    "service_account",
];

pub fn secret_component(name: &str) -> bool {
    let n = name.to_lowercase();
    let ext = n.rsplit_once('.').map_or("", |p| p.1);
    n.starts_with('.') || DIRS.contains(&n.as_str()) || EXTS.contains(&ext) || WORDS.iter().any(|w| n.contains(w))
}

/// Whole components only (`C:\work2` is not inside `C:\work`); letter case matters on Linux and not on Windows.
fn inside(p: &Path, root: &Path) -> bool {
    let key = |p: &Path| p.components().map(|c| os::fold(&c.as_os_str().to_string_lossy())).collect::<Vec<_>>();
    key(p).starts_with(&key(root))
}

#[derive(Default)]
pub struct Policy {
    roots: Vec<PathBuf>,
}

impl Policy {
    pub fn new(roots: &[String]) -> Result<Policy, String> {
        Ok(Policy { roots: roots.iter().map(|r| Policy::check_root(r)).collect::<Result<_, _>>()? })
    }

    #[cfg(test)]
    pub fn empty() -> Policy {
        Policy { roots: vec![] }
    }

    /// The real path of a folder that may be a root at all.
    pub fn check_root(r: &str) -> Result<PathBuf, String> {
        let fail = |e: &str| format!("{r}: {e}");
        os::well_formed(r).map_err(|e| fail(&e))?;
        let c = os::canonical(Path::new(r)).ok_or_else(|| fail("not found, or not on a local drive"))?;
        if !c.is_dir() {
            return Err(fail("not a folder"));
        }
        let names: Vec<String> = c
            .components()
            .filter_map(|x| if let Component::Normal(n) = x { Some(n.to_string_lossy().into_owned()) } else { None })
            .collect();
        if names.is_empty() || os::too_wide(&names) {
            return Err(fail("too wide, or a system folder: name the project folders instead"));
        }
        if names.iter().any(|n| secret_component(n)) {
            return Err(fail("a protected folder"));
        }
        Ok(c)
    }

    /// `folder` comes from `check_root`, after the user's yes.
    pub fn add(&mut self, folder: PathBuf) {
        self.roots.push(folder);
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// The rule itself, on a resolved path.
    fn allows(&self, resolved: &Path) -> bool {
        self.roots.iter().any(|r| {
            inside(resolved, r)
                && resolved
                    .components()
                    .skip(r.components().count())
                    .all(|c| !secret_component(&c.as_os_str().to_string_lossy()))
        })
    }

    /// The real path of `p`, if the assistant may see it. One answer for "outside", "protected" and "missing": no hint about what exists.
    pub fn resolve(&self, p: &str) -> Result<PathBuf, String> {
        const NO: &str = "access denied: outside the allowed folders, protected, or not found";
        os::well_formed(p)?;
        // lexically first: a path outside the roots must not cause any disk or network access at all
        let mut lex = PathBuf::new();
        for c in Path::new(p).components() {
            match c {
                Component::ParentDir => _ = lex.pop(),
                Component::CurDir => {}
                c => lex.push(c),
            }
        }
        if !self.roots.iter().any(|r| inside(&lex, r)) {
            return Err(NO.into());
        }
        let c = os::canonical(&lex).ok_or(NO)?;
        if self.allows(&c) && self.roots.iter().any(|r| inside(&c, r) && os::same_volume(&c, r)) {
            Ok(c)
        } else {
            Err(NO.into())
        }
    }

    /// Opens a file for reading and checks the opened handle, so nothing can be swapped between the check and the read.
    pub fn open(&self, p: &str) -> Result<(File, PathBuf), String> {
        let path = self.resolve(p)?;
        let md = path.symlink_metadata().map_err(|e| e.to_string())?;
        if !md.is_file() {
            return Err("not a file".into());
        }
        if os::cloud_only(&md) {
            return Err("the file is only in the cloud: opening it would download it".into());
        }
        self.open_resolved(&path)
    }

    /// For a path that `resolve` or a walk gave. The check that counts is made here, on the opened file.
    pub fn open_resolved(&self, path: &Path) -> Result<(File, PathBuf), String> {
        let f = os::open(path).map_err(|e| e.to_string())?;
        let real = os::opened_path(&f).filter(|r| self.allows(r)).ok_or("access denied")?;
        if !f.metadata().is_ok_and(|m| m.is_file()) || os::links(&f) != Some(1) {
            return Err("access denied: the file has other names (hard links), which may be protected ones".into());
        }
        Ok((f, real))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn dir(n: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("winrust-mcp-{n}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("work")).unwrap();
        Dir(os::canonical(&d).unwrap_or(d))
    }
    /// A policy whose root skips the checks of `new` (%TEMP% is under AppData, /tmp is a system folder).
    fn policy(d: &Dir) -> Policy {
        Policy { roots: vec![os::canonical(&d.0.join("work")).unwrap()] }
    }
    fn s(p: PathBuf) -> String {
        p.to_string_lossy().into_owned()
    }
    fn refused(roots: &[&str]) {
        for r in roots {
            assert!(Policy::new(&[r.to_string()]).is_err(), "{r}");
        }
    }

    #[test]
    fn protected_names() {
        for n in [
            ".ssh",
            ".env",
            ".env.local",
            ".git",
            ".claude",
            "AppData",
            "WINDOWS",
            "Program Files",
            "server.PEM",
            "my-credentials.json",
            "id_rsa",
            "Senhas.xlsx",
            "NTUSER.DAT",
            "a.kdbx",
            "Cofre Pessoal",
        ] {
            assert!(secret_component(n), "{n}");
        }
        for n in ["src", "main.rs", "keyboard.rs", "relatorio.docx", "environment.md"] {
            assert!(!secret_component(n), "{n}");
        }
    }

    #[test]
    fn stays_inside_the_root() {
        let d = dir("inside");
        let (w, p) = (d.0.join("work"), policy(&d));
        fs::create_dir_all(d.0.join("work2")).unwrap();
        for f in [w.join("ok.txt"), w.join(".env"), d.0.join("outside.txt"), d.0.join("work2").join("a.txt")] {
            fs::write(f, "x").unwrap();
        }
        assert!(p.open(&s(w.join("ok.txt"))).is_ok());
        assert_eq!(p.open(&s(w.join("OK.TXT"))).is_ok(), cfg!(windows));
        for bad in [
            w.join("..").join("outside.txt"),
            d.0.join("outside.txt"),
            d.0.join("work2").join("a.txt"),
            w.join(".env"),
            w.join("x").join("..").join("..").join("outside.txt"),
            w.join("missing.txt"),
        ] {
            assert!(p.open(&s(bad.clone())).is_err(), "{}", bad.display());
        }
        assert!(p.open(&s(w)).is_err(), "a folder is not a file");
        assert!(Policy::empty().resolve(&s(d.0.join("outside.txt"))).is_err(), "no root: nothing is readable");
    }

    #[cfg(windows)]
    #[test]
    fn roots_cannot_be_wide_or_protected() {
        refused(&[
            r"C:\",
            r"C:\Users",
            r"C:\Windows",
            r"C:\Windows\System32",
            r"C:\Program Files",
            r"C:\ProgramData",
            r"\\localhost\c$",
            r"\\wsl.localhost\Ubuntu\home",
            "relative",
        ]);
        refused(&[&std::env::var("USERPROFILE").unwrap(), &std::env::var("APPDATA").unwrap()]);
    }

    #[cfg(windows)]
    #[test]
    fn links_out_of_the_root_are_refused() {
        let d = dir("links");
        let (w, p) = (d.0.join("work"), policy(&d));
        fs::create_dir_all(d.0.join("private")).unwrap();
        fs::write(d.0.join(r"private\a.txt"), "x").unwrap();
        // a junction needs no administrator rights, so this is the link anyone could plant
        let ok = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(w.join("j"))
            .arg(d.0.join("private"))
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok && w.join(r"j\a.txt").is_file(), "the junction works");
        assert!(p.open(&s(w.join(r"j\a.txt"))).is_err() && p.resolve(&s(w.join("j"))).is_err());
        fs::hard_link(d.0.join(r"private\a.txt"), w.join("h.txt")).unwrap();
        assert!(p.open(&s(w.join("h.txt"))).is_err());
        let _ = fs::remove_dir(w.join("j")); // the junction first, never through it
    }

    #[cfg(windows)]
    #[test]
    fn short_names_do_not_hide_a_protected_folder() {
        let d = dir("short");
        let (w, p) = (d.0.join("work"), policy(&d));
        fs::create_dir_all(w.join("Program Files")).unwrap();
        fs::write(w.join(r"Program Files\a.txt"), "x").unwrap();
        assert!(p.open(&s(w.join(r"Program Files\a.txt"))).is_err());
        assert!(p.open(&s(w.join(r"PROGRA~1\a.txt"))).is_err()); // refused with 8.3 names on, not found with them off
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn roots_cannot_be_wide_or_protected() {
        refused(&[
            "/",
            "/home",
            "/root",
            "/etc",
            "/proc/self",
            "/sys",
            "/dev",
            "/run",
            "/var/lib",
            "/usr/lib",
            "/boot",
            "/mnt/c",
            "/mnt/c/Users",
            "/tmp",
            "relative",
            "//server/x",
        ]);
        refused(&[&std::env::var("HOME").unwrap()]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn links_out_of_the_root_are_refused() {
        let d = dir("links");
        let (w, p) = (d.0.join("work"), policy(&d));
        fs::write(d.0.join("private.txt"), "x").unwrap();
        std::os::unix::fs::symlink(d.0.join("private.txt"), w.join("s.txt")).unwrap();
        std::os::unix::fs::symlink("/etc", w.join("etc")).unwrap();
        fs::hard_link(d.0.join("private.txt"), w.join("h.txt")).unwrap();
        for f in ["s.txt", "etc", "etc/passwd", "h.txt"] {
            assert!(p.open(&s(w.join(f))).is_err(), "{f}");
        }
        assert!(p.resolve(&s(w.join("etc"))).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_named_pipe_is_refused() {
        let d = dir("fifo");
        let f = std::ffi::CString::new(s(d.0.join("work").join("p"))).unwrap();
        assert_eq!(unsafe { libc::mkfifo(f.as_ptr(), 0o600) }, 0);
        assert!(policy(&d).open(f.to_str().unwrap()).is_err());
    }
}
