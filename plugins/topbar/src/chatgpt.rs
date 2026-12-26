//! topbar: the ChatGPT limits widget, next to Claude's. The numbers come from Codex, OpenAI's own program: `codex app-server`
//! answers with the limits of the plan it is signed in to. Its login stays its own; nothing here reads or sends it.
//!
//! The bar has admin rights and Codex sits where any program of the user can write, so the bar never starts it: it starts
//! `topbar --chatgpt-limits` with the desktop user's normal token (as the daily wallpaper does), which asks Codex and leaves
//! the numbers in %LOCALAPPDATA%\WinRust\chatgpt-limits.txt. The bar takes nothing but numbers out of that file.
use crate::claude::{Usage, Why, renewed};
use crate::motion;
use std::{
    io::{BufRead, Read, Write},
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, SystemTime},
};

pub(crate) const WORKER: &str = "--chatgpt-limits";
const EVERY_MS: u64 = 5 * 60 * 1000; // each look starts a program
const FRESH_MS: u64 = 60 * 1000; // opening the panel asks again when the numbers are older
const ANSWER_MS: u64 = 60 * 1000; // no file by then: no answer
const OLD_S: i64 = 10 * 60;
const PATIENCE: Duration = Duration::from_secs(30); // what Codex gets

static NEXT: AtomicU64 = AtomicU64::new(0);
static ASKED: AtomicU64 = AtomicU64::new(0);
static TICK: AtomicU64 = AtomicU64::new(0);
static RUNS: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<State> =
    Mutex::new(State { seen: None, took: 0, login: None, at: 0, last: None, why: None, here: true });

struct State {
    seen: Option<SystemTime>,  // the answer that was read
    took: u64,                 // when it was read, ms
    login: Option<SystemTime>, // Codex's login file: a new one is a sign-in or a sign-out
    at: i64,                   // when the numbers were true, seconds since 1970
    last: Option<Usage>,
    why: Option<Why>,
    here: bool, // Codex found
}

fn answer_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join(r"WinRust\chatgpt-limits.txt"))
}

fn stamp(p: Option<PathBuf>) -> Option<SystemTime> {
    p.and_then(|p| p.metadata().ok()).and_then(|m| m.modified().ok())
}

/// Only its date is looked at.
fn login_file() -> Option<PathBuf> {
    let dir = match std::env::var_os("CODEX_HOME") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => PathBuf::from(std::env::var_os("USERPROFILE")?).join(".codex"),
    };
    Some(dir.join("auth.json"))
}

pub(crate) fn usage() -> Option<Usage> {
    STATE.lock().unwrap().last.clone().map(|u| renewed(u, crate::usage::utc_now()))
}

pub(crate) fn why() -> Option<Why> {
    STATE.lock().unwrap().why
}

pub(crate) fn has_cli() -> bool {
    STATE.lock().unwrap().here
}

/// When the numbers were true.
pub(crate) fn as_of() -> i64 {
    STATE.lock().unwrap().at
}

/// Called once a second while the widget is on. The files and the programs are the business of a thread of its own: a disk
/// that does not answer must not hold the bar.
pub(crate) fn tick(now_ms: u64) {
    TICK.store(now_ms, Relaxed);
    if RUNS.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        while motion::now() < TICK.load(Relaxed) + 5000 {
            step(motion::now());
            std::thread::sleep(Duration::from_millis(500));
        }
        RUNS.store(false, Relaxed); // the widget was turned off
    });
}

/// Takes what the worker left, and starts it when it is time.
fn step(now_ms: u64) {
    let (seen, login) = (stamp(answer_file()), stamp(login_file()));
    let asked = ASKED.load(Relaxed);
    let before = STATE.lock().unwrap().seen;
    let new = if seen.is_some() && seen != before { read() } else { None };
    let mut s = STATE.lock().unwrap();
    s.seen = seen;
    if let Some((at, got)) = new {
        s.took = now_ms;
        s.here = got != Err(None);
        match got {
            Ok(u) => (s.last, s.at, s.why) = (Some(u), at, None),
            Err(Some(Why::Offline)) => s.why = Some(Why::Offline), // the last numbers stay
            Err(w) => (s.last, s.why) = (None, Some(w.unwrap_or(Why::Out))),
        }
    } else if asked != 0 && s.took < asked && now_ms > asked + ANSWER_MS {
        s.why = Some(Why::Offline);
    }
    if login != s.login {
        s.login = login;
        if asked != 0 && now_ms > asked + 5000 {
            NEXT.store(0, Relaxed);
        }
    }
    drop(s);
    if now_ms < NEXT.load(Relaxed) {
        return;
    }
    NEXT.store(now_ms + EVERY_MS, Relaxed);
    ASKED.store(now_ms, Relaxed);
    if let Ok(exe) = std::env::current_exe() {
        winrust_common::launch::executable_args(&exe, &[WORKER]);
    }
}

/// The answer in the file, unless it is left from an earlier day of the bar.
fn read() -> Option<(i64, Answer)> {
    let mut t = String::new();
    std::fs::File::open(answer_file()?).ok()?.take(4096).read_to_string(&mut t).ok()?;
    let now = crate::usage::utc_now();
    from_file(&t, now).filter(|(at, _)| now - at < OLD_S)
}

/// The panel opened on these numbers.
pub(crate) fn look(now_ms: u64) {
    if now_ms > ASKED.load(Relaxed) + FRESH_MS {
        NEXT.store(0, Relaxed);
    }
}

/// OpenAI's own installation, npm's, or whatever PATH has.
fn cli() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut v = vec![];
    v.extend(env("LOCALAPPDATA").map(|p| p.join(r"Programs\OpenAI\Codex\bin\codex.exe")));
    v.extend(env("APPDATA").map(|p| p.join(r"npm\codex.cmd")));
    v.extend(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .flat_map(|d| [d.join("codex.exe"), d.join("codex.cmd")]),
    );
    v.into_iter().find(|p| p.is_absolute() && p.is_file())
}

/// Codex's own sign-in, in the browser; without Codex, the page that installs it.
pub(crate) fn sign_in() {
    if crate::fly::PREVIEW.load(Relaxed) {
        return;
    }
    std::thread::spawn(|| match cli() {
        Some(p) => {
            // the window stays only when something went wrong, to be read
            winrust_common::launch::user_console(&format!("/d /s /c \"call \"{}\" login || pause\"", p.display()));
        }
        None => {
            winrust_common::launch::program("https://chatgpt.com/codex");
        }
    });
}

// ---------- the worker ----------

/// `topbar --chatgpt-limits`: asks Codex once and writes the answer down.
pub(crate) fn worker() {
    if unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() } != 0 {
        return;
    }
    let Some(file) = answer_file() else { return };
    let got = match cli() {
        Some(p) => ask(p),
        None => Err(None),
    };
    let _ = file.parent().map(std::fs::create_dir_all);
    let part = file.with_extension(format!("{}.part", std::process::id()));
    if std::fs::write(&part, to_file(crate::usage::utc_now(), &got)).is_err() || std::fs::rename(&part, &file).is_err()
    {
        let _ = std::fs::remove_file(part);
    }
}

/// The numbers, or what is in the way; Err(None): no Codex here.
type Answer = Result<Usage, Option<Why>>;

fn ask(cli: PathBuf) -> Answer {
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    let offline = Err(Some(Why::Offline));
    let mut c = Command::new(cli);
    c.arg("app-server").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let Some(home) = std::env::var_os("USERPROFILE") {
        c.current_dir(home);
    }
    let Ok(mut child) = c.creation_flags(0x0800_0000).spawn() else { return offline };
    let (Some(mut to), Some(from)) = (child.stdin.take(), child.stdout.take()) else { return offline };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(from).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let end = std::time::Instant::now() + PATIENCE;
    let mut say = |s: &str| writeln!(to, "{s}").and_then(|_| to.flush()).is_ok();
    say(
        r#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"winrust_topbar","title":"WinRust","version":"1"}}}"#,
    );
    let mut got = offline;
    while let Ok(line) = rx.recv_timeout(end.saturating_duration_since(std::time::Instant::now())) {
        match reply(&line) {
            Some((1, _)) => {
                say(r#"{"method":"initialized"}"#);
                say(r#"{"id":2,"method":"account/rateLimits/read"}"#);
            }
            Some((2, a)) => {
                got = a;
                break;
            }
            _ => {}
        }
    }
    drop(to); // Codex ends when nobody talks to it any more
    for _ in 0..30 {
        if !matches!(child.try_wait(), Ok(None)) {
            return got;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    got
}

/// A line that answers something: which question, and the limits in it.
fn reply(line: &str) -> Option<(i64, Answer)> {
    use windows::Data::Json::{JsonObject, JsonValueType};
    let o = JsonObject::Parse(&line.into()).ok()?;
    let id = o.GetNamedNumber(&"id".into()).ok()? as i64;
    if let Ok(e) = o.GetNamedObject(&"error".into()) {
        let m = e.GetNamedString(&"message".into()).map(|m| m.to_string().to_lowercase()).unwrap_or_default();
        let out = ["auth", "log in", "login", "sign in", "signed"].iter().any(|w| m.contains(w));
        return Some((id, Err(Some(if out { Why::Out } else { Why::Offline }))));
    }
    let limits = || -> Option<Usage> {
        let l = o.GetNamedObject(&"result".into()).ok()?.GetNamedObject(&"rateLimits".into()).ok()?;
        let windows = ["primary", "secondary"].into_iter().filter_map(|k| {
            let v = l.GetNamedValue(&k.into()).ok()?;
            if v.ValueType().ok()? != JsonValueType::Object {
                return None;
            }
            let v = v.GetObject().ok()?;
            let n = |k: &str| v.GetNamedNumber(&k.into()).ok();
            Some((n("windowDurationMins").map_or(0, |m| m as i64), n("usedPercent")?, n("resetsAt").map(|r| r as i64)))
        });
        usage_of(windows.collect())
    };
    Some((id, limits().ok_or(Some(Why::Offline))))
}

/// (length in minutes, percent used, when it starts again), up to one short window and one long one.
fn usage_of(windows: Vec<(i64, f64, Option<i64>)>) -> Option<Usage> {
    let mut u = Usage { lens: Some([None, None]), ..Default::default() };
    for &(min, used, reset) in &windows {
        if !used.is_finite() || !(0..=527_040).contains(&min) {
            return None;
        }
        let long = min > 24 * 60;
        // a length that is not told: the first is the short one
        let len = if min > 0 { min * 60 } else { 5 * 3600 };
        u.lens.as_mut()?[long as usize] = Some(len);
        if long {
            (u.weekly, u.weekly_reset) = (Some(used), reset);
        } else {
            (u.five_hour, u.five_reset) = (Some(used), reset);
        }
    }
    (!windows.is_empty()).then_some(u)
}

// ---------- the file between the two: "<seconds since 1970> <word>", then a window per line ----------

fn to_file(at: i64, a: &Answer) -> String {
    let word = match a {
        Ok(_) => "ok",
        Err(Some(Why::Offline)) => "offline",
        Err(Some(_)) => "out",
        Err(None) => "none",
    };
    let mut s = format!("{at} {word}\n");
    if let Ok(u) = a {
        let [five, week] = u.lens.unwrap_or_default();
        for (len, used, reset) in [(five, u.five_hour, u.five_reset), (week, u.weekly, u.weekly_reset)] {
            if let (Some(len), Some(used)) = (len, used) {
                s += &format!("{} {used} {}\n", len / 60, reset.unwrap_or(0));
            }
        }
    }
    s
}

/// Any program of the user can write it: what is not as expected is no answer.
fn from_file(s: &str, now: i64) -> Option<(i64, Answer)> {
    let mut lines = s.lines();
    let (at, word) = lines.next()?.split_once(' ')?;
    let at: i64 = at.parse().ok().filter(|a| *a <= now + 60)?;
    let a = match word.trim() {
        "ok" => {
            let mut v = vec![];
            for l in lines.take(2) {
                let mut f = l.split(' ');
                let (len, used, reset) = (f.next()?.parse().ok()?, f.next()?.parse().ok()?, f.next()?.parse().ok()?);
                v.push((len, used, Some(reset).filter(|r| *r > 0)));
            }
            Ok(usage_of(v)?)
        }
        "offline" => Err(Some(Why::Offline)),
        "out" => Err(Some(Why::Out)),
        "none" => Err(None),
        _ => return None,
    };
    Some((at, a))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = r#"{"id":2,"result":{"rateLimits":{"limitId":"codex","primary":{"usedPercent":12,"windowDurationMins":300,"resetsAt":1798300000},"secondary":{"usedPercent":49,"windowDurationMins":10080,"resetsAt":1798700000},"planType":"plus"}}}"#;

    #[test]
    fn the_answer_goes_through_the_file() {
        let (id, a) = reply(LINE).unwrap();
        let u = a.clone().unwrap();
        assert_eq!(
            (id, u.five_hour, u.weekly, u.lens),
            (2, Some(12.0), Some(49.0), Some([Some(18_000), Some(604_800)]))
        );
        assert_eq!(from_file(&to_file(100, &a), 100), Some((100, a)));
        assert_eq!(crate::claude::label("ChatGPT", &u), "ChatGPT 5h 12% · 7d 49%");
        // a plan with only a long window
        let (_, a) = reply(r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":3,"windowDurationMins":43200,"resetsAt":5},"secondary":null}}}"#).unwrap();
        let u = a.clone().unwrap();
        assert_eq!((u.five_hour, u.weekly, u.lens), (None, Some(3.0), Some([None, Some(2_592_000)])));
        assert_eq!(from_file(&to_file(1, &a), 2), Some((1, a)));
    }

    #[test]
    fn what_is_in_the_way() {
        let e = |m: &str| reply(&format!(r#"{{"id":2,"error":{{"code":-32600,"message":"{m}"}}}}"#)).unwrap().1;
        assert_eq!(e("chatgpt authentication required to read rate limits"), Err(Some(Why::Out)));
        assert_eq!(e("failed to fetch codex rate limits: timeout"), Err(Some(Why::Offline)));
        assert!(reply(r#"{"method":"account/updated","params":{}}"#).is_none() && reply("text").is_none());
        for a in [Err(Some(Why::Out)), Err(Some(Why::Offline)), Err(None)] {
            assert_eq!(from_file(&to_file(7, &a), 7), Some((7, a)));
        }
    }

    #[test]
    fn a_foreign_file_is_no_answer() {
        for s in [
            "",
            "x ok\n",
            "5 ok\n",
            "5 ok\n300 NaN 1\n",
            "5 ok\n-3 2 1\n",
            "5 ok\n99999999999 2 1\n",
            "5 what\n",
            "500 ok\n300 1 1\n",
        ] {
            assert_eq!(from_file(s, 100), None, "{s:?}");
        }
    }

    #[test]
    #[ignore]
    fn asks_the_codex_of_this_computer() {
        println!("{}", to_file(0, &cli().map_or(Err(None), ask)));
    }
}
