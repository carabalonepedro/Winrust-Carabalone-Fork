//! Git in the explorer: the branch and what changed in the status line, a mark on each changed file, and the everyday
//! actions in the menus. The work is done by the git the user has installed; without one nothing of this shows.
//!
//! Git runs only in repositories the user switched it on for: the files of one can make a plain `git status` start
//! programs or visit other computers, in more ways than anybody can list. Until then all this does is see that there is a
//! `.git`. In the ones that are on `look` still switches off what it knows of (core.fsmonitor, filters) or gives up, as
//! things get downloaded into them too. What the user picks in a menu runs as it would in a terminal.
use super::{menu, panes, ui};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    env, fs,
    os::windows::process::CommandExt,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{OnceLock, mpsc},
    time::{Duration, Instant},
};
use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};
use winrust_common::{t, tf};

pub const WM_GIT: u32 = WM_APP + 11; // worker -> window: wp = Box<Answer>
const NO_WINDOW: u32 = 0x0800_0000;
const NEW_CONSOLE: u32 = 0x10;
// menu ids in the folder menu (its own ones end at 45); branches from BRANCH up
pub const COMMIT: i32 = 50;
const PULL: i32 = 51;
const PUSH: i32 = 52;
const FETCH: i32 = 53;
const HISTORY: i32 = 54;
const SITE: i32 = 55;
const STAGE_ALL: i32 = 56;
const TRUST: i32 = 57;
const TRUST_ALL: i32 = 58;
const FORGET: i32 = 59;
const BRANCH: i32 = 100;
const MAX_BRANCHES: usize = 20;
// and in the shell's menu of a file
pub const MENU_DIFF: u32 = 0x9010;
pub const MENU_LOG: u32 = 0x9011;
pub const MENU_STAGE: u32 = 0x9012;
pub const MENU_UNSTAGE: u32 = 0x9013;

/// What happened to a file, the least to the most important: a folder shows the most important one inside.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Mark {
    New,
    Staged,
    Added,
    Changed,
    Conflict,
}

impl Mark {
    pub fn letter(self) -> &'static str {
        match self {
            Mark::New => "?",
            Mark::Staged => "M",
            Mark::Added => "A",
            Mark::Changed => "M",
            Mark::Conflict => "!",
        }
    }
    /// Green: ready for the commit. Amber: changed, not added yet. Blue: git does not know it. Red: to be resolved.
    pub fn color(self) -> u32 {
        let (r, g, b) = match (self, winrust_common::style::style().light()) {
            (Mark::New, false) => (110, 170, 240),
            (Mark::New, true) => (30, 95, 180),
            (Mark::Staged | Mark::Added, false) => (115, 200, 125),
            (Mark::Staged | Mark::Added, true) => (25, 120, 50),
            (Mark::Changed, false) => (226, 180, 90),
            (Mark::Changed, true) => (150, 95, 0),
            (Mark::Conflict, false) => (240, 110, 110),
            (Mark::Conflict, true) => (190, 30, 30),
        };
        r | g << 8 | b << 16
    }
}

#[derive(Clone, PartialEq, Debug, Default)]
struct Info {
    root: PathBuf,
    off: bool, // not switched on by the user: nothing else here is known
    branch: String,
    ahead: u32,
    behind: u32,
    upstream: bool,
    changes: usize,               // in this folder and below
    marks: HashMap<String, Mark>, // lower-case name in this folder
    site: Option<String>,
}

struct Answer {
    pane: usize,
    dir: PathBuf,
    info: Option<Info>,
    took: Duration,
}

type Question = (usize, usize, PathBuf); // window, pane, folder
thread_local! {
    static ASK: RefCell<Option<mpsc::Sender<Question>>> = const { RefCell::new(None) };
}
panes::per_pane! {
    static INFO: RefCell<Option<Info>> = RefCell::new(None);
    static NEXT: Cell<Option<Instant>> = Cell::new(None); // None: an answer is on its way
}

// ---------- finding git and the repository ----------

fn exe() -> Option<&'static Path> {
    static EXE: OnceLock<Option<PathBuf>> = OnceLock::new();
    EXE.get_or_init(|| {
        let known = [("ProgramFiles", r"Git\cmd"), ("LOCALAPPDATA", r"Programs\Git\cmd")]
            .into_iter()
            .filter_map(|(v, s)| Some(PathBuf::from(env::var_os(v)?).join(s)));
        let path = env::var_os("PATH").unwrap_or_default();
        // absolute folders only: never a git.exe that lies in the folder being looked at
        known
            .chain(env::split_paths(&path).filter(|d| d.is_absolute()))
            .map(|d| d.join("git.exe"))
            .find(|p| p.is_file())
    })
    .as_deref()
}

/// gitk.exe, git-gui.exe: Git for Windows has them next to git.exe.
fn tool(name: &str) -> Option<PathBuf> {
    exe()?.parent().map(|d| d.join(name)).filter(|p| p.is_file())
}

/// An address on the network, or one past Windows' usual names: it takes either slash, and `\??\` too.
fn remote(p: &str) -> bool {
    let sep = |c: &u8| matches!(c, b'/' | b'\\');
    matches!(p.as_bytes(), [a, b, ..] if sep(a) && (sep(b) || *b == b'?'))
}

/// This PC's Linux folders: their own git does the work, inside the distribution.
fn linux(dir: &Path) -> bool {
    winrust_common::wsl::split(dir).is_some()
}

fn root_of(dir: &Path) -> Option<PathBuf> {
    if !dir.is_absolute() || (remote(&dir.to_string_lossy()) && !linux(dir)) {
        return None;
    }
    if dir.components().any(|c| c.as_os_str().eq_ignore_ascii_case(".git")) {
        return None;
    } // inside .git itself
    dir.ancestors().find(|d| d.join(".git").symlink_metadata().is_ok()).map(Path::to_path_buf)
}

/// The way from `root` to `p` goes through a link, which may lead to the network. From the top down: to look at what lies
/// below a link is to follow it. What is above `root` is how the user got here.
fn linked(p: &Path, root: &Path) -> bool {
    let way: Vec<_> = p.ancestors().take_while(|a| !root.starts_with(a)).collect();
    way.iter().rev().any(|a| a.symlink_metadata().is_ok_and(|m| m.is_symlink()))
}

/// Nothing directly in this folder is a link; `deep`: nor further down. No such folder is fine, one that cannot be read is not.
fn no_links(dir: &Path, deep: bool) -> bool {
    match fs::read_dir(dir) {
        Ok(mut all) => all.all(|e| {
            e.is_ok_and(|e| {
                e.file_type().is_ok_and(|t| !t.is_symlink() && (!deep || !t.is_dir() || no_links(&e.path(), true)))
            })
        }),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// The folder's `.git` (a folder, or a worktree's or submodule's file that names one) is whole and leads to nowhere on
/// the network: Windows would send that computer the user's login. Read as git reads it; where it is and the text of each
/// of its config files come back. None: stay away, also from what git would not take for a repository (it would look further up).
fn config_text(at: &Path) -> Option<(PathBuf, Vec<Vec<u8>>)> {
    let read = |p: PathBuf| match fs::read(p) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(vec![]),
        Err(_) => None,
    };
    let pointer = |b: &[u8]| {
        let p = std::str::from_utf8(b).ok()?.trim_end_matches(['\r', '\n']).to_string();
        let odd = p.contains(['\0', '\r', '\n']) || p.trim() != p
            || p.get(1..2) == Some(":") && !p[2..].starts_with(['/', '\\']) // the current folder of a drive, which is not the same for git
            || linux(at) && (p.contains(['\\', ':']) || p.split('/').any(|c| !matches!(c, "." | "..") && c.ends_with(['.', ' ']))); // names Windows reads in its own way
        (!remote(&p) && !odd).then_some(p)
    };
    let dot = at.join(".git");
    let windows = !linux(at); // Linux follows its links itself, and sends no login
    let sound = |d: &Path| !windows || (!linked(d, at) && no_links(d, false));
    if windows && linked(&dot, at) {
        return None;
    }
    let dir = if dot.is_file() {
        at.join(pointer(fs::read(&dot).ok()?.strip_prefix(b"gitdir: ")?).filter(|p| !p.is_empty())?)
    } else {
        dot
    };
    if !sound(&dir) {
        return None;
    }
    let head = String::from_utf8(fs::read(dir.join("HEAD")).ok()?).ok()?;
    // to the letter: where git sees no repository it goes on to the folder above
    let hash = head.trim_end_matches(['\r', '\n', ' ', '\t']);
    if !head.strip_prefix("ref:").is_some_and(|r| r.trim_start_matches([' ', '\t']).starts_with("refs/"))
        && !(matches!(hash.len(), 40 | 64) && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    let common = pointer(&read(dir.join("commondir"))?)?;
    let common = if common.is_empty() { dir.clone() } else { dir.join(common) };
    if !sound(&common)
        || (windows
            && !(["objects", "refs", "reftable", "info"].iter().all(|d| no_links(&common.join(d), true))
                && no_links(&dir.join("refs"), true)))
    {
        return None;
    }
    if !common.join("objects").is_dir() || !common.join("refs").is_dir() {
        return None;
    }
    // objects kept in other repositories: each of those may name more, in ways of writing only git knows
    if String::from_utf8_lossy(&read(common.join(r"objects\info\alternates"))?)
        .lines()
        .any(|l| !l.trim().is_empty() && !l.starts_with('#'))
    {
        return None;
    }
    let mut all = vec![];
    for (i, d) in [&dir, &common].into_iter().enumerate() {
        if i == 1 && dir == common {
            break;
        }
        for f in ["config", "config.worktree"] {
            all.push(read(d.join(f))?);
        }
    }
    all.retain(|t| !t.is_empty());
    Some((dir, all))
}

/// Runs it with this text as its input.
fn feed(mut c: Command, text: Vec<u8>) -> Option<std::process::Output> {
    use std::io::Write;
    let mut p = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut to = p.stdin.take()?;
    let writer = std::thread::spawn(move || _ = to.write_all(&text)); // aside: it answers while it still reads
    let out = p.wait_with_output().ok();
    let _ = writer.join();
    out
}

/// What `tamed` says of the repository's config. Read by git itself, but as plain text and away from the repository: in
/// there it would act on some of it (core.worktree, extensions) before anything could be checked.
fn vetted(root: &Path) -> Option<(Vec<String>, Option<String>)> {
    let (dir, files) = config_text(root)?;
    let mut all = String::new();
    for text in files {
        // one at a time: the end of one could hide the beginning of the next
        let mut c = git(root, &[])?;
        if !linux(root) {
            c.current_dir(exe()?.parent()?);
        }
        c.args(["config", "--file", "-", "--no-includes", "--list", "-z"]);
        let out = feed(c, text).filter(|o| o.status.success())?;
        all += std::str::from_utf8(&out.stdout).ok()?;
    }
    let found = tamed(&all)?;
    // a submodule says where its files are: here, or git would look at a folder nobody has checked
    for to in all.split('\0').filter_map(|kv| kv.strip_prefix("core.worktree\n")).filter(|_| !linux(root)) {
        let to = dir.join(to);
        if linked(&to, root) || to.canonicalize().ok()? != root.canonicalize().ok()? {
            return None;
        }
    }
    Some(found)
}

/// git in the repository, Windows' or the distribution's own, with these variables. In WSL they go through `env`: the
/// ones of this process stay on the Windows side.
fn base(root: &Path, vars: &[(&str, &str)]) -> Option<Command> {
    if let Some(mut c) = winrust_common::wsl::command(root) {
        c.arg("env").args(vars.iter().map(|(k, v)| format!("{k}={v}"))).arg("git");
        return Some(c);
    }
    let mut c = Command::new(exe()?);
    c.current_dir(root).envs(vars.iter().copied());
    for v in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        c.env_remove(v);
    } // of a git that may have started us
    Some(c)
}

/// git without a window or questions, names taken as they are.
fn git(root: &Path, more: &[(&str, &str)]) -> Option<Command> {
    let vars: Vec<_> = [("GIT_TERMINAL_PROMPT", "0"), ("GIT_LITERAL_PATHSPECS", "1")]
        .into_iter()
        .chain(more.iter().copied())
        .collect();
    let mut c = base(root, &vars)?;
    c.stdin(Stdio::null()).creation_flags(NO_WINDOW);
    Some(c)
}

/// git for what nobody asked for by name, with the options `vetted` gave: it fetches nothing. A partial clone fetches
/// what it lacks as soon as it is read, with programs its config names; no protocol is allowed for versions of git that
/// do not know GIT_NO_LAZY_FETCH. And it is this repository or none: not one further up, nor the folder itself as one.
fn passive(root: &Path, opts: &[String]) -> Option<Command> {
    let up = match winrust_common::wsl::split(root) {
        Some((_, p)) => p.rsplit_once('/').map(|(up, _)| up.to_string()),
        None => root.parent().map(|p| p.to_string_lossy().into_owned()),
    };
    if up.as_ref().is_some_and(|u| u.contains(if linux(root) { ':' } else { ';' })) {
        return None;
    } // the list's separator
    let mut c = git(
        root,
        &[
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_ALLOW_PROTOCOL", "none"),
            ("GIT_CEILING_DIRECTORIES", &up.unwrap_or_default()),
        ],
    )?;
    for o in opts {
        c.args(["-c", o]);
    }
    if !linux(root) {
        c.args(["-c", "core.ignorecase=true"]);
    } // `nested` and `git status` have to agree on names
    Some(c)
}

const MAX_FOLDERS: usize = 20_000;

/// `git status` also opens the repositories inside this one, and one of those may lead to the network: each is looked at
/// first, wherever git would come by. Some(false): too many new folders for that, new files are then not asked for.
fn nested(root: &Path, opts: &[String], rel: &str) -> Option<bool> {
    let fine = |at: &Path| vetted(at).is_some();
    let mut c = passive(root, opts)?;
    c.args(["ls-files", "--stage", "-z"]);
    if !rel.is_empty() {
        c.args(["--", rel.trim_end_matches('/')]);
    }
    let out = c.output().ok().filter(|o| o.status.success())?;
    let mut known: HashSet<String> = HashSet::from([rel.trim_end_matches('/').to_ascii_lowercase()]); // ASCII only, as git compares names
    for e in std::str::from_utf8(&out.stdout).ok()?.split('\0') {
        let Some((about, path)) = e.split_once('\t') else { continue };
        // the index is only a file too: a path in it may be anything
        if path.contains(['\\', ':'])
            || !path.split('/').all(|c| !matches!(c, "" | "." | "..") && !c.eq_ignore_ascii_case(".git"))
        {
            return None;
        }
        if about.starts_with("160000")
            && !linked(&root.join(path), root)
            && root.join(path).join(".git").symlink_metadata().is_ok()
            && !fine(&root.join(path))
        {
            return None;
        }
        for (i, _) in path.match_indices('/').rev() {
            if i < rel.len() || !known.insert(path[..i].to_ascii_lowercase()) {
                break;
            }
        }
    }
    // the folders in a folder, and its own `.git` looked at
    let inside = |at: &str| -> Option<Vec<String>> {
        let mut v = vec![];
        if linked(&root.join(at), root) {
            return Some(v);
        } // git takes a link for a file
        for e in fs::read_dir(root.join(at)).into_iter().flatten().flatten() {
            let n = e.file_name();
            if n.eq_ignore_ascii_case(".git") {
                if !at.is_empty() && !fine(&root.join(at)) {
                    return None;
                }
            } else if e.file_type().is_ok_and(|t| t.is_dir()) {
                v.push(if at.is_empty() {
                    n.to_string_lossy().into_owned()
                } else {
                    format!("{at}/{}", n.to_string_lossy())
                });
            }
        }
        Some(v)
    };
    let mut new = vec![];
    for d in &known {
        for sub in inside(d)? {
            if known.contains(&sub.to_ascii_lowercase()) {
                continue;
            }
            if root.join(&sub).join(".git").symlink_metadata().is_ok() && !fine(&root.join(&sub)) {
                return None;
            }
            new.push(sub);
        }
    }
    if new.is_empty() {
        return Some(true);
    }
    // git does not go into the ignored ones, which are the big ones
    let mut c = passive(root, opts)?;
    c.env("GIT_LITERAL_PATHSPECS", "0").args(["check-ignore", "-z", "--stdin"]); // it refuses to run with that on
    let out = feed(c, new.iter().flat_map(|n| n.bytes().chain([0])).collect())
        .filter(|o| matches!(o.status.code(), Some(0 | 1)))?; // 1: none is ignored
    let ignored: HashSet<String> = String::from_utf8_lossy(&out.stdout).split('\0').map(str::to_string).collect();
    new.retain(|n| !ignored.contains(n));
    let mut seen = 0;
    while let Some(d) = new.pop() {
        seen += 1;
        if seen > MAX_FOLDERS {
            return Some(false);
        }
        new.extend(inside(&d)?);
    }
    Some(true)
}

/// The `-c` options that keep the repository's own config from starting programs, and its web address; None: stay away from it.
/// `list`: `git config --list -z`, key LF value NUL.
fn tamed(list: &str) -> Option<(Vec<String>, Option<String>)> {
    let mut opts = vec![
        "core.fsmonitor=false".to_string(),
        "safe.bareRepository=explicit".to_string(),
        "core.untrackedCache=false".to_string(),
    ]; // the cache names folders nobody checked
    let mut site = None;
    for kv in list.split_terminator('\0') {
        let (key, value) = kv.split_once('\n').unwrap_or((kv, ""));
        // git-lfs, which the user's own config starts, would run these
        if key.starts_with("include") || key.starts_with("lfs.extension.") || key == "lfs.storage" {
            return None;
        }
        // only the extensions known here: one may say where the repository keeps its things
        if let Some(e) = key.strip_prefix("extensions.") {
            let known = match e {
                "noop" | "partialclone" | "preciousobjects" | "worktreeconfig" | "relativeworktrees"
                | "objectformat" | "compatobjectformat" => true,
                "refstorage" => matches!(value, "files" | "reftable"),
                _ => false,
            };
            if !known {
                return None;
            }
        }
        // anything may be a path, but for what holds addresses; `:(optional)` and `%(prefix)` may stand before one
        let address = ["remote.", "url.", "branch.", "submodule.", "http."].iter().any(|p| key.starts_with(p));
        if !address && (remote(value) || value.starts_with(":(") || value.starts_with("%(")) {
            return None;
        }
        if key == "remote.origin.url" {
            site = web(value);
        }
        if let Some(name) = key.strip_prefix("filter.").and_then(|k| k.rsplit_once('.')).map(|(n, _)| n) {
            if name.contains('=') {
                return None;
            } // cannot be overridden with -c
            for (k, v) in [("clean", ""), ("smudge", ""), ("process", ""), ("required", "false")] {
                let o = format!("filter.{name}.{k}={v}");
                if !opts.contains(&o) {
                    opts.push(o);
                }
            }
        }
    }
    Some((opts, site))
}

/// The page of a repository: https as it is, and the two ways ssh addresses are written. Nothing else is ever opened.
fn web(url: &str) -> Option<String> {
    let rest = if let Some(r) = url.strip_prefix("https://") {
        r.split_once('/').map(|(host, p)| format!("{}/{p}", host.rsplit('@').next().unwrap_or(host)))? // without a token kept in it
    } else if let Some(r) = url.strip_prefix("ssh://git@") {
        r.to_string()
    } else {
        url.strip_prefix("git@")?.replacen(':', "/", 1)
    };
    let rest = rest.strip_suffix(".git").unwrap_or(&rest);
    let fine = rest.contains('/') && rest.chars().all(|c| c.is_ascii_alphanumeric() || "-._~/:".contains(c));
    fine.then(|| format!("https://{rest}"))
}

// ---------- switched on ----------

fn trust_file() -> PathBuf {
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join(r"rust-explorer\git-folders.txt")
}

/// One a line: `=` and a repository, or `+` and a folder with everything in it.
fn trusted_in(list: &str, root: &str) -> Option<bool> {
    let root = root.to_lowercase();
    let mut found = None;
    for l in list.lines() {
        if let Some(p) = l.strip_prefix('=') {
            if p.to_lowercase() == root {
                return Some(true);
            }
        } else if let Some(p) = l.strip_prefix('+')
            && root.strip_prefix(&p.to_lowercase()).is_some_and(|r| r.is_empty() || r.starts_with('\\'))
        {
            found = Some(false);
        }
    }
    found
}

/// The user switched git on for this repository: itself, or a folder above, which does not count for one that was downloaded.
fn trusted(root: &Path) -> bool {
    match trusted_in(&fs::read_to_string(trust_file()).unwrap_or_default(), &root.to_string_lossy()) {
        Some(itself) => itself || linux(root) || ours(root),
        None => false,
    }
}

/// Not downloaded, as far as its files tell. One whose `.git` is only a file that leads elsewhere does not tell.
fn ours(root: &Path) -> bool {
    let dot = root.join(".git");
    let real = |p: &Path, dir: bool| p.symlink_metadata().is_ok_and(|m| !m.is_symlink() && m.is_dir() == dir);
    real(&dot, true)
        && ["HEAD", "config"].iter().all(|f| real(&dot.join(f), false) && !super::zone::untrusted(&dot.join(f)))
        && !super::zone::untrusted(&dot.join("config.worktree"))
}

fn set_trust(root: &Path, how: i32) -> std::io::Result<()> {
    let f = trust_file();
    let text = fs::read_to_string(&f).unwrap_or_default();
    let me = root.to_string_lossy();
    // off: every line that had it on goes
    let mut v: Vec<String> = text.lines().filter(|l| trusted_in(l, &me).is_none()).map(String::from).collect();
    match how {
        TRUST => {
            v = text.lines().map(String::from).collect();
            v.push(format!("={me}"));
        }
        TRUST_ALL => {
            if let Some(up) = above(root) {
                v = text.lines().map(String::from).collect();
                v.push(format!("+{}", up.display()));
            }
        }
        _ => {}
    }
    if let Some(d) = f.parent() {
        fs::create_dir_all(d)?;
    }
    fs::write(f, v.iter().map(|l| format!("{l}\n")).collect::<String>())
}

/// The folder the repository is in, to be switched on as a whole; not a drive, nor the user's own folder.
fn above(root: &Path) -> Option<&Path> {
    root.parent().filter(|p| {
        p.parent().is_some() && env::var_os("USERPROFILE").is_none_or(|h| !super::pins::same_path(p, Path::new(&h)))
    })
}

// ---------- looking ----------

/// What the window shows of a folder.
fn seen(dir: &Path) -> Option<Info> {
    let root = root_of(dir)?;
    if trusted(&root) { look(dir) } else { Some(Info { root, off: true, ..Info::default() }) }
}

fn look(dir: &Path) -> Option<Info> {
    let root = root_of(dir)?;
    let (opts, site) = vetted(&root)?;
    let rel: String = dir
        .strip_prefix(&root)
        .ok()?
        .components()
        .filter_map(|c| if let Component::Normal(n) = c { Some(format!("{}/", n.to_string_lossy())) } else { None })
        .collect();
    let new = linux(&root) || nested(&root, &opts, &rel)?; // Linux sends no login to anyone for a path
    let mut c = passive(&root, &opts)?;
    c.args([
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        if new { "--untracked-files=normal" } else { "--untracked-files=no" },
        "--ignore-submodules=all",
    ]);
    if !rel.is_empty() {
        c.args(["--", rel.trim_end_matches('/')]);
    }
    let out = c.output().ok().filter(|o| o.status.success())?; // a folder of another user: git refuses, and so nothing shows
    let mut info = parse(&String::from_utf8_lossy(&out.stdout), &rel);
    (info.root, info.site) = (root, site);
    Some(info)
}

/// `git status --porcelain=v2 -z --branch`; `rel`: the folder shown, from the root ("a/b/"), "" for the root itself.
fn parse(out: &str, rel: &str) -> Info {
    let mut i = Info::default();
    let mut oid = "";
    let mut it = out.split('\0');
    while let Some(l) = it.next() {
        if let Some(h) = l.strip_prefix("# branch.") {
            match h.split_once(' ') {
                Some(("oid", v)) => oid = v,
                Some(("head", v)) => i.branch = v.to_string(),
                Some(("upstream", _)) => i.upstream = true,
                Some(("ab", v)) => {
                    let n: Vec<u32> = v.split(' ').map(|n| n[1..].parse().unwrap_or(0)).collect();
                    if let [a, b] = n[..] {
                        (i.ahead, i.behind) = (a, b);
                    }
                }
                _ => {}
            }
            continue;
        }
        // fields before the path: "1 XY sub mH mI mW hH hI", "2 ... Xscore" (the old path follows), "u XY sub m1 m2 m3 mW h1 h2 h3"
        let (skip, xy) = match l.as_bytes().first() {
            Some(b'1') => (8, &l[2..4]),
            Some(b'2') => {
                it.next();
                (9, &l[2..4])
            }
            Some(b'u') => (10, "UU"),
            Some(b'?') => (1, "??"),
            _ => continue,
        };
        let Some(path) = l.splitn(skip + 1, ' ').nth(skip) else { continue };
        let mark = match xy.as_bytes() {
            b"UU" => Mark::Conflict,
            b"??" => Mark::New,
            [b'A', b'.'] => Mark::Added,
            [_, b'.'] => Mark::Staged,
            _ => Mark::Changed,
        };
        i.changes += 1;
        // all of this folder is new: git names the folder above, and everything in here is new too
        if !rel.is_empty() && path.ends_with('/') && rel.starts_with(path) {
            i.marks.insert(String::new(), Mark::New);
            continue;
        }
        let Some(inside) = path.strip_prefix(rel) else { continue };
        let (name, mark) = match inside.split_once('/') {
            Some((n, "")) => (n, mark),
            Some((n, _)) => (n, if mark == Mark::Conflict { mark } else { Mark::Changed }),
            None => (inside, mark),
        };
        let m = i.marks.entry(name.to_lowercase()).or_insert(mark);
        *m = (*m).max(mark);
    }
    if i.branch == "(detached)" {
        i.branch = oid.chars().take(8).collect();
    }
    i
}

/// The window shows `dir` now. Never call with ST borrowed.
pub fn ask(h: HWND, dir: &Path) {
    if exe().is_none() && !linux(dir) {
        return;
    }
    let gone = INFO.with_borrow_mut(|i| match i {
        Some(x) if dir.starts_with(&x.root) => {
            x.marks.clear();
            x.changes = 0;
            false
        } // another folder of it: the branch stays
        Some(_) => {
            *i = None;
            true
        }
        None => false,
    });
    if gone {
        unsafe { ui::status_dirty(h) };
    }
    send(h, dir);
}

fn send(h: HWND, dir: &Path) {
    NEXT.set(None);
    ASK.with_borrow_mut(|a| {
        let tx = a.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<Question>();
            std::thread::spawn(move || {
                while let Ok(q) = rx.recv() {
                    // only the last question of each pane still matters
                    let mut last: [Option<Question>; 2] = [None, None];
                    for q in std::iter::once(q).chain(rx.try_iter()) {
                        let pane = q.1;
                        last[pane] = Some(q);
                    }
                    for (h, pane, dir) in last.into_iter().flatten() {
                        let t0 = Instant::now();
                        let info = seen(&dir);
                        let a = Box::into_raw(Box::new(Answer { pane, dir, info, took: t0.elapsed() }));
                        if unsafe { PostMessageW(h as HWND, WM_GIT, a as usize, 0) } == 0 {
                            drop(unsafe { Box::from_raw(a) });
                        }
                    }
                }
            });
            tx
        });
        let _ = tx.send((h as usize, panes::now(), dir.to_path_buf()));
    });
}

/// WM_GIT. The pane whose list has to be painted again, if any.
pub unsafe fn answered(h: HWND, wp: usize) -> Option<usize> {
    let a = unsafe { *Box::from_raw(wp as *mut Answer) };
    let _at = panes::enter(a.pane);
    if a.dir != super::cur_dir() {
        return None;
    } // the answer for this one is still coming
    NEXT.set(Some(Instant::now() + (a.took * 20).max(Duration::from_secs(4)))); // a slow repository is asked less often
    let changed = INFO.with_borrow_mut(|i| {
        let c = *i != a.info;
        *i = a.info;
        c
    });
    if changed {
        unsafe { ui::status_dirty(h) };
    }
    changed.then_some(a.pane)
}

/// Every second or so: a file saved or a commit made elsewhere shows up here too, while the window is the one in use.
pub fn tick(h: HWND) {
    let on = INFO.with_borrow(|i| i.is_some()) || NEXT.get().is_some_and(|_| root_of(&super::cur_dir()).is_some());
    if on && unsafe { GetForegroundWindow() } == h && NEXT.get().is_some_and(|t| Instant::now() >= t) {
        send(h, &super::cur_dir());
    }
}

pub fn mark(name: &str) -> Option<Mark> {
    INFO.with_borrow(|i| {
        i.as_ref()
            .filter(|i| !i.marks.is_empty())
            .and_then(|i| i.marks.get(&name.to_lowercase()).or_else(|| i.marks.get("")).copied())
    })
}

/// "main ↑1 ↓2  ·  3 changes" for the status line.
pub fn status_text() -> Option<String> {
    INFO.with_borrow(|i| i.as_ref().map(line))
}
fn line(i: &Info) -> String {
    if i.off {
        return t!("Git выключен", "Git is off here", pt: "Git desligado aqui", es: "Git desactivado aquí").into();
    }
    let mut s = i.branch.clone();
    if i.ahead > 0 {
        s += &format!(" \u{2191}{}", i.ahead);
    }
    if i.behind > 0 {
        s += &format!(" \u{2193}{}", i.behind);
    }
    if i.changes > 0 {
        s += &tf!("  \u{00B7}  изменений: {}", "  \u{00B7}  {} changed", pt: "  \u{00B7}  {} alterado(s)", es: "  \u{00B7}  {} con cambios", i.changes);
    }
    s
}

// ---------- doing ----------

fn branches(root: &Path) -> Vec<String> {
    let out = vetted(root).and_then(|(o, _)| passive(root, &o)).and_then(|mut c| {
        c.args(["for-each-ref", "--sort=-committerdate", "--format=%(refname:lstrip=2)", "refs/heads"]).output().ok()
    });
    out.map(|o| {
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter(|b| !b.starts_with('-'))
            .take(MAX_BRANCHES)
            .map(String::from)
            .collect()
    })
    .unwrap_or_default()
}

/// The Git submenu; the branches it lists, for `picked`.
pub unsafe fn submenu() -> Option<(HMENU, Vec<String>)> {
    let i = INFO.with_borrow(|i| i.clone())?;
    if i.off {
        unsafe {
            let m = CreatePopupMenu();
            menu::item(
                m,
                TRUST as usize,
                "\u{E8FB}",
                t!("Включить для этого репозитория", "Turn on for this repository", pt: "Ligar neste repositório", es: "Activar en este repositorio"),
                false,
            );
            if let Some(up) = above(&i.root) {
                menu::item(
                    m,
                    TRUST_ALL as usize,
                    "\u{E8B7}",
                    &tf!("Включить для всего в {}", "Turn on for everything in {}", pt: "Ligar em tudo dentro de {}", es: "Activar en todo lo de {}", up.display()),
                    false,
                );
            }
            return Some((m, vec![]));
        }
    }
    let list = branches(&i.root);
    unsafe {
        let m = CreatePopupMenu();
        if linux(&i.root) || tool("git-gui.exe").is_some() {
            menu::item(
                m,
                COMMIT as usize,
                "\u{E8FB}",
                t!("Сделать коммит…", "Commit…", pt: "Fazer commit…", es: "Hacer commit…"),
                false,
            );
        }
        menu::item(
            m,
            STAGE_ALL as usize,
            "\u{E710}",
            t!("Добавить все изменения", "Stage every change", pt: "Preparar todas as alterações", es: "Preparar todos los cambios"),
            false,
        );
        menu::sep(m);
        menu::item(m, PULL as usize, "\u{E896}", "Pull", false);
        menu::item(m, PUSH as usize, "\u{E898}", "Push", false);
        menu::item(m, FETCH as usize, "\u{E895}", "Fetch", false);
        menu::sep(m);
        if linux(&i.root) || tool("gitk.exe").is_some() {
            menu::item(
                m,
                HISTORY as usize,
                "\u{E81C}",
                t!("История", "History", pt: "Histórico", es: "Historial"),
                false,
            );
        }
        if i.site.is_some() {
            menu::item(
                m,
                SITE as usize,
                "\u{E774}",
                t!("Открыть страницу репозитория", "Open the repository's page", pt: "Abrir a página do repositório", es: "Abrir la página del repositorio"),
                false,
            );
        }
        if list.len() > 1 {
            let sub = CreatePopupMenu();
            for (k, b) in list.iter().enumerate() {
                menu::item(sub, BRANCH as usize + k, "\u{E8AB}", b, *b == i.branch);
            }
            menu::submenu(
                m,
                "\u{E8AB}",
                t!("Сменить ветку", "Switch branch", pt: "Trocar de ramo", es: "Cambiar de rama"),
                sub,
            );
        }
        menu::sep(m);
        menu::item(
            m,
            FORGET as usize,
            "\u{E711}",
            t!("Выключить Git здесь", "Turn Git off here", pt: "Desligar o Git aqui", es: "Desactivar Git aquí"),
            false,
        );
        Some((m, list))
    }
}

/// The submenu on its own, from the status line.
pub unsafe fn popup(h: HWND) {
    unsafe {
        if let Some((m, list)) = submenu() {
            let id = menu::track(h, m);
            picked(h, id, &list);
        }
    }
}

/// An id of `submenu` was picked; false: not one of them.
pub fn picked(h: HWND, id: i32, list: &[String]) -> bool {
    if !(COMMIT..=FORGET).contains(&id) && id < BRANCH {
        return false;
    }
    let Some(i) = INFO.with_borrow(|i| i.clone()) else { return true };
    match id {
        TRUST | TRUST_ALL | FORGET => {
            if let Err(e) = set_trust(&i.root, id) {
                super::warn(h, &e.to_string());
            }
            ask(h, &super::cur_dir());
        }
        _ if i.off => {}
        // the Windows tools do not open Linux repositories: a terminal there
        COMMIT if linux(&i.root) => terminal(&i.root, &["commit"]),
        HISTORY if linux(&i.root) => terminal(&i.root, &["log", "--graph", "--oneline", "--decorate", "--all"]),
        COMMIT => start(tool("git-gui.exe"), &i.root, &["citool"]),
        HISTORY => start(tool("gitk.exe"), &i.root, &["--all"]),
        PULL => terminal(&i.root, &["pull"]),
        FETCH => terminal(&i.root, &["fetch", "--all", "--prune"]),
        // a branch that was never pushed gets its place on the server
        PUSH => terminal(&i.root, if i.upstream { &["push"] } else { &["push", "-u", "origin", "HEAD"] }),
        STAGE_ALL => run(h, i.root, vec!["add".into(), "--all".into()]),
        SITE => {
            if let Some(u) = i.site {
                winrust_common::settings::open(&u);
            }
        }
        _ => {
            if let Some(b) = list.get((id - BRANCH) as usize).filter(|b| **b != i.branch) {
                run(h, i.root, vec!["switch".into(), b.clone()]);
            }
        }
    }
    true
}

/// What a file's menu offers.
pub fn file_items(paths: &[PathBuf]) -> Vec<(u32, &'static str)> {
    let Some(root) = INFO.with_borrow(|i| i.as_ref().filter(|i| !i.off).map(|i| i.root.clone())) else { return vec![] };
    if paths.is_empty() || !paths.iter().all(|p| p.starts_with(&root) && *p != root) {
        return vec![];
    }
    let marks: Vec<_> = paths.iter().map(|p| p.file_name().and_then(|n| mark(&n.to_string_lossy()))).collect();
    let mut v = vec![];
    if marks.iter().flatten().any(|m| matches!(m, Mark::New | Mark::Changed | Mark::Conflict)) {
        v.push((MENU_STAGE, t!("Git: добавить в коммит", "Git: stage", pt: "Git: preparar para o commit", es: "Git: preparar para el commit")));
    }
    if marks.iter().flatten().any(|m| matches!(m, Mark::Staged | Mark::Added | Mark::Changed)) {
        v.push((
            MENU_DIFF,
            t!("Git: показать изменения", "Git: show changes", pt: "Git: ver alterações", es: "Git: ver cambios"),
        ));
    }
    if marks.iter().flatten().any(|m| matches!(m, Mark::Staged | Mark::Added)) {
        v.push((
            MENU_UNSTAGE,
            t!("Git: убрать из коммита", "Git: unstage", pt: "Git: tirar do commit", es: "Git: quitar del commit"),
        ));
    }
    if paths.len() == 1 && marks[0] != Some(Mark::New) && (linux(&root) || tool("gitk.exe").is_some()) {
        v.push((MENU_LOG, t!("Git: история", "Git: history", pt: "Git: histórico", es: "Git: historial")));
    }
    v
}

pub fn file_picked(h: HWND, id: u32, paths: &[PathBuf]) {
    let Some(root) = INFO.with_borrow(|i| i.as_ref().filter(|i| !i.off).map(|i| i.root.clone())) else { return };
    let rel: Vec<String> = paths
        .iter()
        .filter_map(|p| p.strip_prefix(&root).ok())
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .collect();
    let args = |a: &[&str]| a.iter().map(|s| s.to_string()).chain(rel.iter().cloned()).collect::<Vec<_>>();
    match id {
        MENU_STAGE => run(h, root, args(&["add", "--"])),
        MENU_UNSTAGE => run(h, root, args(&["reset", "--quiet", "--"])),
        MENU_LOG if linux(&root) => pager(&root, &args(&["log", "--patch", "--"])),
        MENU_LOG => start(tool("gitk.exe"), &root, &args(&["--"]).iter().map(String::as_str).collect::<Vec<_>>()),
        MENU_DIFF => pager(&root, &args(&["diff", "HEAD", "--"])),
        _ => {}
    }
}

fn start(tool: Option<PathBuf>, root: &Path, args: &[&str]) {
    if let Some(t) = tool {
        let _ = Command::new(t).current_dir(root).args(args).creation_flags(NO_WINDOW).spawn();
    }
}

/// Something to read, in a console that closes with `q`. git itself, not through cmd: a file name may hold anything.
fn pager(root: &Path, args: &[String]) {
    if let Some(mut c) = base(root, &[("GIT_LITERAL_PATHSPECS", "1")]) {
        let _ = c.args(["-c", "core.pager=less -R -+F -+X"]).args(args).creation_flags(NEW_CONSOLE).spawn(); // -+F: stays on a short text too
    }
}

/// Pull, push, fetch: in a console that stays, for what they say and the passwords they may ask for.
fn terminal(root: &Path, args: &[&'static str]) {
    if let Some(mut c) = winrust_common::wsl::command(root) {
        // a login shell, for the user's ssh agent; the words come in as arguments, not as part of the script
        let _ = c
            .args(["sh", "-lc", "git \"$@\"; echo; echo '[Enter]'; read -r _", "git"])
            .args(args)
            .creation_flags(NEW_CONSOLE)
            .spawn();
        return;
    }
    let args = args.join(" ");
    let Some(git) = exe() else { return };
    let cmd = env::var_os("SystemRoot").map_or("cmd.exe".into(), |r| PathBuf::from(r).join(r"System32\cmd.exe"));
    // only git's own path and fixed words go through cmd; the folder is the working directory
    let _ = Command::new(cmd)
        .raw_arg(format!("/V:OFF /k \"\"{}\" {args}\"", git.display()))
        .current_dir(root)
        .creation_flags(NEW_CONSOLE)
        .spawn();
}

/// A quick command off the window's thread; the window reloads after it and shows what went wrong (WM_JOB).
fn run(h: HWND, root: PathBuf, args: Vec<String>) {
    let to = h as usize;
    std::thread::spawn(move || {
        let err = match git(&root, &[]).map(|mut c| c.args(&args).output()) {
            Some(Ok(o)) if o.status.success() => None,
            Some(Ok(o)) => Some(String::from_utf8_lossy(&o.stderr).trim().to_string()),
            Some(Err(e)) => Some(e.to_string()),
            None => None,
        };
        let m = Box::into_raw(Box::new(err));
        if unsafe { PostMessageW(to as HWND, super::WM_JOB, m as usize, 0) } == 0 {
            drop(unsafe { Box::from_raw(m) });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: &str = "# branch.oid 1234567890abcdef\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0\
        1 .M N... 100644 100644 100644 a b src/a b.rs\0\
        1 M. N... 100644 100644 100644 a b Read me.md\0\
        1 A. N... 000000 100644 100644 a b new.txt\0\
        2 R. N... 100644 100644 100644 a b R100 moved.txt\0old.txt\0\
        u UU N... 1 2 3 4 a b c both.txt\0\
        ? src/fresh/\0? loose.txt\0";

    #[test]
    fn reads_the_status() {
        let i = parse(OUT, "");
        assert_eq!((i.branch.as_str(), i.ahead, i.behind, i.upstream, i.changes), ("main", 2, 1, true, 7));
        for (n, m) in [
            ("src", Mark::Changed),
            ("read me.md", Mark::Staged),
            ("new.txt", Mark::Added),
            ("moved.txt", Mark::Staged),
            ("both.txt", Mark::Conflict),
            ("loose.txt", Mark::New),
        ] {
            assert_eq!(i.marks.get(n), Some(&m), "{n}");
        }
        assert!(!i.marks.contains_key("old.txt"));
        let i = parse(OUT, "src/");
        assert_eq!(
            (i.marks.get("a b.rs"), i.marks.get("fresh"), i.marks.len()),
            (Some(&Mark::Changed), Some(&Mark::New), 2)
        );
        assert_eq!(parse("? src/fresh/\0", "src/fresh/deep/").marks.get(""), Some(&Mark::New)); // inside a new folder
        assert_eq!(parse("# branch.oid 1234567890abcdef\0# branch.head (detached)\0", "").branch, "12345678");
    }

    #[test]
    fn the_repository_page() {
        let u = Some("https://github.com/a/b".to_string());
        for s in [
            "https://github.com/a/b.git",
            "https://user:token@github.com/a/b",
            "git@github.com:a/b.git",
            "ssh://git@github.com/a/b.git",
        ] {
            assert_eq!(web(s), u, "{s}");
        }
        for s in ["file:///c:/x", r"C:\repo", "http://x/y", "https://x/\" & calc", "ext::sh -c x"] {
            assert_eq!(web(s), None, "{s}");
        }
    }

    #[test]
    fn config_is_tamed() {
        let (o, _) = tamed("filter.a.b.clean\nevil\0core.bare\nfalse\0core.worktree\n../../x\0remote.o.url\n//h/x\0extensions.refstorage\nreftable\0").unwrap();
        assert!(o.contains(&"filter.a.b.clean=".into()) && o.contains(&"filter.a.b.process=".into()));
        for bad in [
            "core.worktree\n//h/s",
            "core.excludesfile\n:(optional)//h/s",
            "core.attributesfile\n%(prefix)//h/s",
            "diff.orderfile\n/\\h/s",
            "extensions.refstorage\nreftable://h/s",
            "extensions.new\n1",
            "include.path\nx",
            "lfs.extension.x.clean\nevil",
            "lfs.storage\n//h/s",
            "includeif.gitdir:/.path\nx",
            "filter.x=y.clean\nevil",
        ] {
            assert!(tamed(&format!("{bad}\0")).is_none(), "{bad}");
        }
    }

    /// Against the git that is installed: a repository with everything that could start a program by being looked at.
    #[test]
    fn looking_runs_nothing_from_the_repository() {
        if exe().is_none() {
            return;
        }
        let root = env::temp_dir().join(format!("rx-git-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sub")).unwrap();
        let g = |a: &[&str]| {
            let o = git(&root, &[])
                .unwrap()
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "core.autocrlf=false",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(a)
                .output()
                .unwrap();
            assert!(o.status.success(), "{a:?} {}", String::from_utf8_lossy(&o.stderr));
        };
        g(&["init", "-q", "-b", "ramo"]);
        fs::write(root.join("a.txt"), "one").unwrap();
        fs::write(root.join("sub/b.txt"), "one").unwrap();
        g(&["add", "."]);
        g(&["commit", "-q", "-m", "x"]);
        let canary = root.join(".git").join("ran");
        let evil = format!("echo x > '{}'; cat", canary.to_string_lossy().replace('\\', "/"));
        g(&["config", "core.fsmonitor", &evil]);
        g(&["config", "filter.evil.clean", &evil]);
        g(&["config", "filter.evil.required", "true"]);
        let _ = fs::remove_file(&canary);
        fs::write(root.join(".gitattributes"), "* filter=evil\n").unwrap();
        fs::write(root.join("a.txt"), "two").unwrap(); // same size: git has to read it, through the filter
        fs::write(root.join("sub/c.txt"), "new").unwrap();
        let i = look(&root).unwrap();
        assert!(!canary.exists());
        assert_eq!(
            (i.branch.as_str(), i.marks.get("a.txt"), i.marks.get("sub")),
            ("ramo", Some(&Mark::Changed), Some(&Mark::Changed))
        );
        let i = look(&root.join("sub")).unwrap();
        assert_eq!((i.marks.get("c.txt"), i.marks.get("b.txt")), (Some(&Mark::New), None));
        assert!(!canary.exists());
        // the trap itself works: plain git does run it
        let _ = git(&root, &[]).unwrap().arg("status").output();
        assert!(canary.exists());
        // an included config is not followed
        let c = root.join(".git").join("config");
        fs::write(&c, fs::read_to_string(&c).unwrap() + "[include]\n\tpath = //nowhere/x\n").unwrap();
        assert!(look(&root).is_none());
        // nor one in the worktree's own file
        fs::write(&c, "[core]\n\trepositoryformatversion = 0\n[extensions]\n\tworktreeConfig = true\n").unwrap();
        assert!(vetted(&root).is_some());
        fs::write(root.join(".git").join("config.worktree"), "[includeIf \"gitdir:/\"]\n\tpath = //nowhere/x\n")
            .unwrap();
        assert!(vetted(&root).is_none() && look(&root).is_none() && branches(&root).is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn only_where_it_was_switched_on() {
        let l = "=D:\\Dev\\One\n+D:\\Work\n";
        let t = |p: &str| trusted_in(l, p);
        assert_eq!(
            (t(r"d:\dev\one"), t(r"D:\Dev\One\sub"), t(r"D:\Dev"), t(r"D:\Dev\Onemore")),
            (Some(true), None, None, None)
        );
        assert_eq!((t(r"D:\work\a\b"), t(r"D:\Work"), t(r"D:\Workshop")), (Some(false), Some(false), None));
        assert_eq!(trusted_in("", r"D:\x"), None);
    }

    #[test]
    fn a_downloaded_repository_is_not_ours() {
        let root = env::temp_dir().join(format!("rx-git-ours-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root); // left by a run that died under the same number
        let dot = root.join(".git");
        fs::create_dir_all(&dot).unwrap();
        fs::write(dot.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(!ours(&root)); // no config: nothing to go by
        fs::write(dot.join("config"), "").unwrap();
        assert!(ours(&root));
        fs::write(format!("{}:Zone.Identifier", dot.join("config").display()), "[ZoneTransfer]\r\nZoneId=3\r\n")
            .unwrap();
        assert!(!ours(&root));
        fs::remove_dir_all(&dot).unwrap();
        fs::write(&dot, "gitdir: elsewhere\n").unwrap();
        assert!(!ours(&root));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn network_addresses_in_any_spelling() {
        for p in [r"\\h\s", "//h/s", r"\/h/s", r"/\h\s", r"\??\UNC\h\s", r"\\?\UNC\h\s"] {
            assert!(remote(p), "{p}");
        }
        for p in ["", "/", r"C:\a", "/home/x", "../a", "a//b"] {
            assert!(!remote(p), "{p}");
        }
    }

    /// Repositories inside a repository, as new folders, in ignored ones and as submodules. No address here is ever asked
    /// for: each must be turned down before git runs.
    #[test]
    fn nested_repositories_are_looked_at_first() {
        if exe().is_none() {
            return;
        }
        let root = env::temp_dir().join(format!("rx-git-nest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src/deep")).unwrap();
        let g = |at: &Path, a: &[&str]| {
            assert!(
                git(at, &[])
                    .unwrap()
                    .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                    .args(a)
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "{a:?}"
            )
        };
        g(&root, &["init", "-q", "-b", "main"]);
        fs::write(root.join("src/deep/a.txt"), "x").unwrap();
        fs::write(root.join(".gitignore"), "big/\n").unwrap();
        g(&root, &["add", "."]);
        // a whole one is no trouble, and new folders show
        fs::create_dir_all(root.join("new/inner/x")).unwrap();
        fs::write(root.join("new/inner/x/f.txt"), "x").unwrap();
        fs::create_dir_all(root.join("good")).unwrap();
        g(&root.join("good"), &["init", "-q"]);
        fs::write(root.join("good/f.txt"), "x").unwrap();
        let i = look(&root).unwrap();
        assert_eq!(
            (i.marks.get("new"), i.marks.get("good"), i.marks.get("src")),
            (Some(&Mark::New), Some(&Mark::New), Some(&Mark::Changed))
        );
        for at in ["new", "new/inner/x", "src/deep/fresh", "src/deep", "big"] {
            let d = root.join(at);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join(".git"), "gitdir: \\/nowhere.invalid/s/x\n").unwrap();
            assert!(look(&root).is_none(), "{at}");
            fs::remove_file(d.join(".git")).unwrap();
        }
        // deep inside an ignored folder git does not look, and neither does this
        fs::create_dir_all(root.join("big/in")).unwrap();
        fs::write(root.join("big/in/.git"), "gitdir: //nowhere.invalid/s/x\n").unwrap();
        assert!(look(&root).is_some());
        // a folder in its common files' place
        fs::write(root.join("good/.git/commondir"), "//nowhere.invalid/s\n").unwrap();
        assert!(look(&root).is_none());
        fs::remove_file(root.join("good/.git/commondir")).unwrap();
        // the rules for the repository itself hold for one inside it, and neither's folder may be elsewhere
        let c = root.join("good/.git/config");
        let was = fs::read_to_string(&c).unwrap();
        fs::write(&c, format!("{was}[extensions]\n\trefStorage = reftable://nowhere.invalid/s\n")).unwrap();
        assert!(look(&root).is_none());
        fs::write(&c, format!("{was}[core]\n\tworktree = ../../src\n")).unwrap();
        assert!(look(&root).is_none());
        fs::write(&c, format!("{was}[core]\n\tworktree = ../../good\n")).unwrap();
        assert!(look(&root).is_some());
        // a file that ends in a backslash does not swallow the start of the next
        let dot = root.join(".git");
        let main = fs::read_to_string(dot.join("config")).unwrap();
        fs::write(dot.join("config"), format!("{main}[x]\n\ty = 1\\")).unwrap();
        fs::write(dot.join("config.worktree"), "[include] path = //nowhere.invalid/x\n").unwrap();
        assert!(look(&root).is_none());
        fs::write(dot.join("config"), main).unwrap();
        fs::remove_file(dot.join("config.worktree")).unwrap();
        assert!(look(&root).is_some());
        // a junction in place of a folder: not gone through
        let j = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(dot.join("info").join("away"))
            .arg(root.join("src"))
            .creation_flags(NO_WINDOW)
            .output()
            .unwrap();
        assert!(j.status.success());
        assert!(look(&root).is_none());
        fs::remove_dir(dot.join("info/away")).unwrap();
        assert!(look(&root).is_some());
        // a path in the index that is an address (git itself refuses to write one: put in by hand, the sum left out)
        let index = fs::read(dot.join("index")).unwrap();
        let at = index.windows(14).position(|w| w == b"src/deep/a.txt").unwrap();
        let mut bad = index.clone();
        bad[at..at + 14].copy_from_slice(b"//no.invalid/x");
        let n = bad.len();
        bad[n - 20..].fill(0); // git takes zeros for "no sum"
        fs::write(dot.join("index"), bad).unwrap();
        assert!(look(&root).is_none());
        fs::write(dot.join("index"), index).unwrap();
        assert!(look(&root).is_some());
        // a submodule, as the index has it
        g(&root, &["update-index", "--add", "--cacheinfo", "160000,1111111111111111111111111111111111111111,mod"]);
        fs::create_dir_all(root.join("mod")).unwrap();
        assert!(look(&root).is_some());
        fs::write(root.join("mod/.git"), "gitdir: //nowhere.invalid/s/x\n").unwrap();
        assert!(look(&root).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    /// How long it takes in a real one. RX_GIT_DIR: the folder. By hand.
    #[test]
    #[ignore]
    fn looks_at_a_real_one() {
        let d = PathBuf::from(env::var_os("RX_GIT_DIR").unwrap());
        let t0 = Instant::now();
        let i = look(&d);
        println!("look took {:?}: {:?}", t0.elapsed(), i.map(|i| (i.branch, i.changes)));
    }

    /// A partial clone lacking a commit, whose config names the program that would bring it.
    #[test]
    fn looking_never_fetches_nor_follows_other_repositories() {
        if exe().is_none() {
            return;
        }
        let root = env::temp_dir().join(format!("rx-git-lazy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        assert!(git(&root, &[]).unwrap().args(["init", "-q", "-b", "main"]).output().unwrap().status.success());
        let dot = root.join(".git");
        let ran = root.join("ran.txt");
        fs::write(dot.join("refs").join("heads").join("main"), "1111111111111111111111111111111111111111\n").unwrap();
        let trap = format!("echo x > '{}' #", ran.to_string_lossy().replace('\\', "/"));
        fs::write(dot.join("config"), format!("[core]\n\trepositoryformatversion = 1\n[extensions]\n\tpartialclone = origin\n[remote \"origin\"]\n\turl = .\n\tpromisor = true\n\tuploadpack = \"{trap}\"\n")).unwrap();
        let sort = ["for-each-ref", "--sort=-committerdate"];
        // the protocol lock holds on its own, as in a git too old for the other one
        let _ = git(&root, &[("GIT_ALLOW_PROTOCOL", "none")]).unwrap().args(sort).output();
        assert!(!ran.exists());
        let _ = (branches(&root), look(&root));
        assert!(!ran.exists());
        // the trap does work without the locks
        let _ = git(&root, &[]).unwrap().args(sort).output();
        assert!(ran.exists());

        let alt = dot.join("objects").join("info").join("alternates");
        fs::create_dir_all(alt.parent().unwrap()).unwrap();
        fs::write(&alt, "# nothing\n\n").unwrap();
        assert!(config_text(&root).is_some());
        fs::write(&alt, "\"\\057/nowhere/x\"\n").unwrap();
        assert!(config_text(&root).is_none());
        let _ = fs::remove_dir_all(root);
    }

    /// A repository inside WSL. By hand: it starts the distribution. RX_WSL_DIR: a folder there, as Windows names it.
    #[test]
    #[ignore]
    fn looks_inside_wsl() {
        let root = PathBuf::from(env::var_os("RX_WSL_DIR").unwrap()).join(format!("rx git {}", std::process::id()));
        fs::create_dir_all(root.join("sub")).unwrap();
        let g = |a: &[&str]| {
            let o =
                git(&root, &[]).unwrap().args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(a).output().unwrap();
            assert!(o.status.success(), "{a:?} {}", String::from_utf8_lossy(&o.stderr));
        };
        g(&["init", "-q", "-b", "ramo"]);
        fs::write(root.join("sub").join("a b$x ç.txt"), "one").unwrap();
        g(&["add", "--", "sub/a b$x ç.txt"]);
        g(&["commit", "-q", "-m", "x"]);
        fs::write(root.join("sub").join("a b$x ç.txt"), "two!").unwrap();
        fs::write(root.join("new.txt"), "new").unwrap();
        let t0 = Instant::now();
        let i = look(&root).unwrap();
        println!("look took {:?}", t0.elapsed());
        assert_eq!(
            (i.branch.as_str(), i.marks.get("sub"), i.marks.get("new.txt")),
            ("ramo", Some(&Mark::Changed), Some(&Mark::New))
        );
        assert_eq!(look(&root.join("sub")).unwrap().marks.get("a b$x ç.txt"), Some(&Mark::Changed));
        assert_eq!(branches(&root), ["ramo"]);
        fs::remove_dir_all(root).unwrap();
    }
}
