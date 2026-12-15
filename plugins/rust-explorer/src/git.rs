//! Git in the explorer: the branch and what changed in the status line, a mark on each changed file, and the everyday
//! actions in the menus. The work is done by the git the user has installed; without one nothing of this shows.
//!
//! Looking at a folder must never run anything that came with it, and a repository's own config can name programs that
//! `git status` would start (core.fsmonitor, clean filters) or places on the network it would read. `look` switches those
//! off or gives up. What the user picks in a menu runs as it would in a terminal.
use super::{menu, ui};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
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
const BRANCH: i32 = 100;
const MAX_BRANCHES: usize = 20;
// and in the shell's menu of a file
pub const MENU_DIFF: u32 = 0x9010;
pub const MENU_LOG: u32 = 0x9011;
pub const MENU_STAGE: u32 = 0x9012;
pub const MENU_UNSTAGE: u32 = 0x9013;

/// What happened to a file, the least to the most important: a folder shows the most important one inside.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Mark { New, Staged, Added, Changed, Conflict }

impl Mark {
    pub fn letter(self) -> &'static str {
        match self { Mark::New => "?", Mark::Staged => "M", Mark::Added => "A", Mark::Changed => "M", Mark::Conflict => "!" }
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
    branch: String,
    ahead: u32,
    behind: u32,
    upstream: bool,
    changes: usize, // in this folder and below
    marks: HashMap<String, Mark>, // lower-case name in this folder
    site: Option<String>,
}

struct Answer { dir: PathBuf, info: Option<Info>, took: Duration }

thread_local! {
    static INFO: RefCell<Option<Info>> = const { RefCell::new(None) };
    static ASK: RefCell<Option<mpsc::Sender<(usize, PathBuf)>>> = const { RefCell::new(None) };
    static NEXT: Cell<Option<Instant>> = const { Cell::new(None) }; // None: an answer is on its way
}

// ---------- finding git and the repository ----------

fn exe() -> Option<&'static Path> {
    static EXE: OnceLock<Option<PathBuf>> = OnceLock::new();
    EXE.get_or_init(|| {
        let known = [("ProgramFiles", r"Git\cmd"), ("LOCALAPPDATA", r"Programs\Git\cmd")].into_iter().filter_map(|(v, s)| Some(PathBuf::from(env::var_os(v)?).join(s)));
        let path = env::var_os("PATH").unwrap_or_default();
        // absolute folders only: never a git.exe that lies in the folder being looked at
        known.chain(env::split_paths(&path).filter(|d| d.is_absolute())).map(|d| d.join("git.exe")).find(|p| p.is_file())
    })
    .as_deref()
}

/// gitk.exe, git-gui.exe: Git for Windows has them next to git.exe.
fn tool(name: &str) -> Option<PathBuf> { exe()?.parent().map(|d| d.join(name)).filter(|p| p.is_file()) }

/// An address on the network, or one past Windows' usual names: it takes either slash, and `\??\` too.
fn remote(p: &str) -> bool {
    let sep = |c: &u8| matches!(c, b'/' | b'\\');
    matches!(p.as_bytes(), [a, b, ..] if sep(a) && (sep(b) || *b == b'?'))
}

/// This PC's Linux folders: their own git does the work, inside the distribution.
fn linux(dir: &Path) -> bool { winrust_common::wsl::split(dir).is_some() }

fn root_of(dir: &Path) -> Option<PathBuf> {
    if !dir.is_absolute() || (remote(&dir.to_string_lossy()) && !linux(dir)) { return None; }
    if dir.components().any(|c| c.as_os_str().eq_ignore_ascii_case(".git")) { return None; } // inside .git itself
    dir.ancestors().find(|d| d.join(".git").exists()).map(Path::to_path_buf)
}

/// Every config file of the repository itself is safe to let git read: none includes another file, which may lie anywhere,
/// on another computer too (Windows would send it the user's network login), and nor do its other pointers lead there.
fn plain_config(root: &Path) -> bool { config_text(root).is_some_and(|t| !t.to_ascii_lowercase().contains("[include")) }

/// All those files' text, following a worktree's or submodule's `.git` file. None: one could not be read, or is remote.
fn config_text(root: &Path) -> Option<String> {
    let dot = root.join(".git");
    let mut dir = dot.clone();
    if dot.is_file() {
        let to = fs::read_to_string(&dot).ok()?;
        let to = to.trim().strip_prefix("gitdir:")?.trim().to_string();
        if remote(&to) { return None; }
        dir = root.join(to);
    }
    let read = |p: PathBuf| match fs::read(p) {
        Ok(b) => Some(String::from_utf8_lossy(&b).into_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(String::new()),
        Err(_) => None,
    };
    let common = read(dir.join("commondir"))?;
    if remote(common.trim()) { return None; }
    let common = if common.trim().is_empty() { dir.clone() } else { dir.join(common.trim()) };
    // objects kept in other repositories: each of those may name more, in ways of writing only git knows
    if read(common.join(r"objects\info\alternates"))?.lines().any(|l| !l.trim().is_empty() && !l.starts_with('#')) { return None; }
    let mut all = String::new();
    for d in [&dir, &common] { for f in ["config", "config.worktree"] { all += &read(d.join(f))?; all.push('\n'); } }
    Some(all)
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
    for v in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] { c.env_remove(v); } // of a git that may have started us
    Some(c)
}

/// git without a window or questions, names taken as they are.
fn git(root: &Path, more: &[(&str, &str)]) -> Option<Command> {
    let vars: Vec<_> = [("GIT_TERMINAL_PROMPT", "0"), ("GIT_LITERAL_PATHSPECS", "1")].into_iter().chain(more.iter().copied()).collect();
    let mut c = base(root, &vars)?;
    c.stdin(Stdio::null()).creation_flags(NO_WINDOW);
    Some(c)
}

/// git for what nobody asked for by name: only in a repository with a plain config, and without fetching anything. A
/// partial clone fetches what it lacks as soon as it is read, with programs its config names; no protocol is allowed
/// for versions of git that do not know GIT_NO_LAZY_FETCH.
fn passive(root: &Path) -> Option<Command> {
    if !plain_config(root) { return None; }
    let mut c = git(root, &[("GIT_NO_LAZY_FETCH", "1"), ("GIT_OPTIONAL_LOCKS", "0"), ("GIT_ALLOW_PROTOCOL", "none")])?;
    c.args(["-c", "core.fsmonitor=false"]);
    Some(c)
}

/// The `-c` options that keep the repository's own config from starting programs, and its web address; None: stay away from it.
/// `list`: `git config --list --show-scope -z`, scope NUL key LF value NUL.
fn tamed(list: &str) -> Option<(Vec<String>, Option<String>)> {
    let mut opts = vec!["core.fsmonitor=false".to_string()];
    let mut site = None;
    let mut it = list.split('\0');
    while let (Some(scope), Some(kv)) = (it.next(), it.next()) {
        if scope != "local" && scope != "worktree" { continue; }
        let (key, value) = kv.split_once('\n').unwrap_or((kv, ""));
        if key.starts_with("include") || (key.starts_with("core.") && remote(value)) { return None; }
        if key == "remote.origin.url" { site = web(value); }
        if let Some(name) = key.strip_prefix("filter.").and_then(|k| k.rsplit_once('.')).map(|(n, _)| n) {
            if name.contains('=') { return None; } // cannot be overridden with -c
            for (k, v) in [("clean", ""), ("smudge", ""), ("process", ""), ("required", "false")] {
                let o = format!("filter.{name}.{k}={v}");
                if !opts.contains(&o) { opts.push(o); }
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

// ---------- looking ----------

fn look(dir: &Path) -> Option<Info> {
    let root = root_of(dir)?;
    let list = passive(&root)?.args(["config", "--list", "--show-scope", "-z"]).output().ok().filter(|o| o.status.success())?;
    let (opts, site) = tamed(&String::from_utf8_lossy(&list.stdout))?;
    let rel: String = dir.strip_prefix(&root).ok()?.components().filter_map(|c| if let Component::Normal(n) = c { Some(format!("{}/", n.to_string_lossy())) } else { None }).collect();
    let mut c = passive(&root)?;
    for o in &opts { c.args(["-c", o]); }
    c.args(["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=normal", "--ignore-submodules=all"]);
    if !rel.is_empty() { c.args(["--", rel.trim_end_matches('/')]); }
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
                    if let [a, b] = n[..] { (i.ahead, i.behind) = (a, b); }
                }
                _ => {}
            }
            continue;
        }
        // fields before the path: "1 XY sub mH mI mW hH hI", "2 ... Xscore" (the old path follows), "u XY sub m1 m2 m3 mW h1 h2 h3"
        let (skip, xy) = match l.as_bytes().first() {
            Some(b'1') => (8, &l[2..4]),
            Some(b'2') => { it.next(); (9, &l[2..4]) }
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
    if i.branch == "(detached)" { i.branch = oid.chars().take(8).collect(); }
    i
}

/// The window shows `dir` now. Never call with ST borrowed.
pub fn ask(h: HWND, dir: &Path) {
    if exe().is_none() && !linux(dir) { return; }
    let gone = INFO.with_borrow_mut(|i| match i {
        Some(x) if dir.starts_with(&x.root) => { x.marks.clear(); x.changes = 0; false } // another folder of it: the branch stays
        Some(_) => { *i = None; true }
        None => false,
    });
    if gone { unsafe { ui::status_dirty(h) }; }
    send(h, dir);
}

fn send(h: HWND, dir: &Path) {
    NEXT.set(None);
    ASK.with_borrow_mut(|a| {
        let tx = a.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<(usize, PathBuf)>();
            std::thread::spawn(move || {
                while let Ok(mut q) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() { q = newer; }
                    let t0 = Instant::now();
                    let info = look(&q.1);
                    let a = Box::into_raw(Box::new(Answer { dir: q.1, info, took: t0.elapsed() }));
                    if unsafe { PostMessageW(q.0 as HWND, WM_GIT, a as usize, 0) } == 0 { drop(unsafe { Box::from_raw(a) }); }
                }
            });
            tx
        });
        let _ = tx.send((h as usize, dir.to_path_buf()));
    });
}

/// WM_GIT. True: the list has to be painted again.
pub unsafe fn answered(h: HWND, wp: usize) -> bool {
    let a = unsafe { *Box::from_raw(wp as *mut Answer) };
    if a.dir != super::cur_dir() { return false; } // the answer for this one is still coming
    NEXT.set(Some(Instant::now() + (a.took * 20).max(Duration::from_secs(4)))); // a slow repository is asked less often
    let changed = INFO.with_borrow_mut(|i| { let c = *i != a.info; *i = a.info; c });
    if changed { unsafe { ui::status_dirty(h) }; }
    changed
}

/// Every second or so: a file saved or a commit made elsewhere shows up here too, while the window is the one in use.
pub fn tick(h: HWND) {
    let on = INFO.with_borrow(|i| i.is_some()) || NEXT.get().is_some_and(|_| root_of(&super::cur_dir()).is_some());
    if on && unsafe { GetForegroundWindow() } == h && NEXT.get().is_some_and(|t| Instant::now() >= t) { send(h, &super::cur_dir()); }
}

pub fn mark(name: &str) -> Option<Mark> {
    INFO.with_borrow(|i| i.as_ref().filter(|i| !i.marks.is_empty()).and_then(|i| i.marks.get(&name.to_lowercase()).or_else(|| i.marks.get("")).copied()))
}

/// "main ↑1 ↓2  ·  3 changes" for the status line.
pub fn status_text() -> Option<String> {
    INFO.with_borrow(|i| i.as_ref().map(line))
}
fn line(i: &Info) -> String {
    let mut s = i.branch.clone();
    if i.ahead > 0 { s += &format!(" \u{2191}{}", i.ahead); }
    if i.behind > 0 { s += &format!(" \u{2193}{}", i.behind); }
    if i.changes > 0 { s += &tf!("  \u{00B7}  изменений: {}", "  \u{00B7}  {} changed", pt: "  \u{00B7}  {} alterado(s)", es: "  \u{00B7}  {} con cambios", i.changes); }
    s
}

// ---------- doing ----------

fn branches(root: &Path) -> Vec<String> {
    let out = passive(root).and_then(|mut c| c.args(["for-each-ref", "--sort=-committerdate", "--format=%(refname:lstrip=2)", "refs/heads"]).output().ok());
    out.map(|o| String::from_utf8_lossy(&o.stdout).lines().filter(|b| !b.starts_with('-')).take(MAX_BRANCHES).map(String::from).collect()).unwrap_or_default()
}

/// The Git submenu; the branches it lists, for `picked`.
pub unsafe fn submenu() -> Option<(HMENU, Vec<String>)> {
    let i = INFO.with_borrow(|i| i.clone())?;
    let list = branches(&i.root);
    unsafe {
        let m = CreatePopupMenu();
        if linux(&i.root) || tool("git-gui.exe").is_some() { menu::item(m, COMMIT as usize, "\u{E8FB}", t!("Сделать коммит…", "Commit…", pt: "Fazer commit…", es: "Hacer commit…"), false); }
        menu::item(m, STAGE_ALL as usize, "\u{E710}", t!("Добавить все изменения", "Stage every change", pt: "Preparar todas as alterações", es: "Preparar todos los cambios"), false);
        menu::sep(m);
        menu::item(m, PULL as usize, "\u{E896}", "Pull", false);
        menu::item(m, PUSH as usize, "\u{E898}", "Push", false);
        menu::item(m, FETCH as usize, "\u{E895}", "Fetch", false);
        menu::sep(m);
        if linux(&i.root) || tool("gitk.exe").is_some() { menu::item(m, HISTORY as usize, "\u{E81C}", t!("История", "History", pt: "Histórico", es: "Historial"), false); }
        if i.site.is_some() { menu::item(m, SITE as usize, "\u{E774}", t!("Открыть страницу репозитория", "Open the repository's page", pt: "Abrir a página do repositório", es: "Abrir la página del repositorio"), false); }
        if list.len() > 1 {
            let sub = CreatePopupMenu();
            for (k, b) in list.iter().enumerate() { menu::item(sub, BRANCH as usize + k, "\u{E8AB}", b, *b == i.branch); }
            menu::submenu(m, "\u{E8AB}", t!("Сменить ветку", "Switch branch", pt: "Trocar de ramo", es: "Cambiar de rama"), sub);
        }
        Some((m, list))
    }
}

/// The submenu on its own, from the status line.
pub unsafe fn popup(h: HWND) {
    unsafe {
        if let Some((m, list)) = submenu() { let id = menu::track(h, m); picked(h, id, &list); }
    }
}

/// An id of `submenu` was picked; false: not one of them.
pub fn picked(h: HWND, id: i32, list: &[String]) -> bool {
    if !(COMMIT..=STAGE_ALL).contains(&id) && id < BRANCH { return false; }
    let Some(i) = INFO.with_borrow(|i| i.clone()) else { return true };
    match id {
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
        SITE => if let Some(u) = i.site { winrust_common::settings::open(&u); },
        _ => if let Some(b) = list.get((id - BRANCH) as usize).filter(|b| **b != i.branch) { run(h, i.root, vec!["switch".into(), b.clone()]); },
    }
    true
}

/// What a file's menu offers.
pub fn file_items(paths: &[PathBuf]) -> Vec<(u32, &'static str)> {
    let Some(root) = INFO.with_borrow(|i| i.as_ref().map(|i| i.root.clone())) else { return vec![] };
    if paths.is_empty() || !paths.iter().all(|p| p.starts_with(&root) && *p != root) { return vec![]; }
    let marks: Vec<_> = paths.iter().map(|p| p.file_name().and_then(|n| mark(&n.to_string_lossy()))).collect();
    let mut v = vec![];
    if marks.iter().flatten().any(|m| matches!(m, Mark::New | Mark::Changed | Mark::Conflict)) { v.push((MENU_STAGE, t!("Git: добавить в коммит", "Git: stage", pt: "Git: preparar para o commit", es: "Git: preparar para el commit"))); }
    if marks.iter().flatten().any(|m| matches!(m, Mark::Staged | Mark::Added | Mark::Changed)) {
        v.push((MENU_DIFF, t!("Git: показать изменения", "Git: show changes", pt: "Git: ver alterações", es: "Git: ver cambios")));
    }
    if marks.iter().flatten().any(|m| matches!(m, Mark::Staged | Mark::Added)) { v.push((MENU_UNSTAGE, t!("Git: убрать из коммита", "Git: unstage", pt: "Git: tirar do commit", es: "Git: quitar del commit"))); }
    if paths.len() == 1 && marks[0] != Some(Mark::New) && (linux(&root) || tool("gitk.exe").is_some()) { v.push((MENU_LOG, t!("Git: история", "Git: history", pt: "Git: histórico", es: "Git: historial"))); }
    v
}

pub fn file_picked(h: HWND, id: u32, paths: &[PathBuf]) {
    let Some(root) = INFO.with_borrow(|i| i.as_ref().map(|i| i.root.clone())) else { return };
    let rel: Vec<String> = paths.iter().filter_map(|p| p.strip_prefix(&root).ok()).map(|p| p.to_string_lossy().replace('\\', "/")).collect();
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
    if let Some(t) = tool { let _ = Command::new(t).current_dir(root).args(args).creation_flags(NO_WINDOW).spawn(); }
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
        let _ = c.args(["sh", "-lc", "git \"$@\"; echo; echo '[Enter]'; read -r _", "git"]).args(args).creation_flags(NEW_CONSOLE).spawn();
        return;
    }
    let args = args.join(" ");
    let Some(git) = exe() else { return };
    let cmd = env::var_os("SystemRoot").map_or("cmd.exe".into(), |r| PathBuf::from(r).join(r"System32\cmd.exe"));
    // only git's own path and fixed words go through cmd; the folder is the working directory
    let _ = Command::new(cmd).raw_arg(format!("/V:OFF /k \"\"{}\" {args}\"", git.display())).current_dir(root).creation_flags(NEW_CONSOLE).spawn();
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
        if unsafe { PostMessageW(to as HWND, super::WM_JOB, m as usize, 0) } == 0 { drop(unsafe { Box::from_raw(m) }); }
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
        for (n, m) in [("src", Mark::Changed), ("read me.md", Mark::Staged), ("new.txt", Mark::Added), ("moved.txt", Mark::Staged), ("both.txt", Mark::Conflict), ("loose.txt", Mark::New)] { assert_eq!(i.marks.get(n), Some(&m), "{n}"); }
        assert!(!i.marks.contains_key("old.txt"));
        let i = parse(OUT, "src/");
        assert_eq!((i.marks.get("a b.rs"), i.marks.get("fresh"), i.marks.len()), (Some(&Mark::Changed), Some(&Mark::New), 2));
        assert_eq!(parse("? src/fresh/\0", "src/fresh/deep/").marks.get(""), Some(&Mark::New)); // inside a new folder
        assert_eq!(parse("# branch.oid 1234567890abcdef\0# branch.head (detached)\0", "").branch, "12345678");
    }

    #[test]
    fn the_repository_page() {
        let u = Some("https://github.com/a/b".to_string());
        for s in ["https://github.com/a/b.git", "https://user:token@github.com/a/b", "git@github.com:a/b.git", "ssh://git@github.com/a/b.git"] { assert_eq!(web(s), u, "{s}"); }
        for s in ["file:///c:/x", r"C:\repo", "http://x/y", "https://x/\" & calc", "ext::sh -c x"] { assert_eq!(web(s), None, "{s}"); }
    }

    #[test]
    fn config_is_tamed() {
        let (o, _) = tamed("global\0filter.lfs.clean\ngit-lfs clean\0local\0filter.a.b.clean\nevil\0").unwrap();
        assert!(o.contains(&"filter.a.b.clean=".into()) && o.contains(&"filter.a.b.process=".into()));
        assert!(!o.iter().any(|x| x.contains("lfs"))); // the user's own
        assert!(tamed("local\0core.worktree\n//evil/share\0").is_none());
        assert!(tamed("local\0filter.x=y.clean\nevil\0").is_none());
    }

    /// Against the git that is installed: a repository with everything that could start a program by being looked at.
    #[test]
    fn looking_runs_nothing_from_the_repository() {
        if exe().is_none() { return; }
        let root = env::temp_dir().join(format!("rx-git-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sub")).unwrap();
        let g = |a: &[&str]| {
            let o = git(&root, &[]).unwrap().args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"]).args(a).output().unwrap();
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
        assert_eq!((i.branch.as_str(), i.marks.get("a.txt"), i.marks.get("sub")), ("ramo", Some(&Mark::Changed), Some(&Mark::Changed)));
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
        assert!(plain_config(&root));
        fs::write(root.join(".git").join("config.worktree"), "[includeIf \"gitdir:/\"]\n\tpath = //nowhere/x\n").unwrap();
        assert!(!plain_config(&root) && look(&root).is_none() && branches(&root).is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn network_addresses_in_any_spelling() {
        for p in [r"\\h\s", "//h/s", r"\/h/s", r"/\h\s", r"\??\UNC\h\s", r"\\?\UNC\h\s"] { assert!(remote(p), "{p}"); }
        for p in ["", "/", r"C:\a", "/home/x", "../a", "a//b"] { assert!(!remote(p), "{p}"); }
    }

    /// A partial clone lacking a commit, whose config names the program that would bring it.
    #[test]
    fn looking_never_fetches_nor_follows_other_repositories() {
        if exe().is_none() { return; }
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
        assert!(plain_config(&root));
        fs::write(&alt, "\"\\057/nowhere/x\"\n").unwrap();
        assert!(!plain_config(&root));
        let _ = fs::remove_dir_all(root);
    }

    /// A repository inside WSL. By hand: it starts the distribution. RX_WSL_DIR: a folder there, as Windows names it.
    #[test]
    #[ignore]
    fn looks_inside_wsl() {
        let root = PathBuf::from(env::var_os("RX_WSL_DIR").unwrap()).join(format!("rx git {}", std::process::id()));
        fs::create_dir_all(root.join("sub")).unwrap();
        let g = |a: &[&str]| {
            let o = git(&root, &[]).unwrap().args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(a).output().unwrap();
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
        assert_eq!((i.branch.as_str(), i.marks.get("sub"), i.marks.get("new.txt")), ("ramo", Some(&Mark::Changed), Some(&Mark::New)));
        assert_eq!(look(&root.join("sub")).unwrap().marks.get("a b$x ç.txt"), Some(&Mark::Changed));
        assert_eq!(branches(&root), ["ramo"]);
        fs::remove_dir_all(root).unwrap();
    }
}
