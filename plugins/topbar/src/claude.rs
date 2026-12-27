//! topbar: the Claude limits widget: how much of the plan's 5-hour and weekly limits is used, as Claude Code's `/usage`
//! shows it. It signs in with the login Claude Code already has (`.credentials.json` in its config folder), so there
//! is nothing to sign in to here. The token is read on every look and sent only to api.anthropic.com; it is never
//! refreshed here (a refresh hands out a new token and Claude Code's own would stop working), so with an expired one
//! the last numbers stay until Claude Code is used again.
use std::{
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed},
    },
};

const EVERY_MS: u64 = 3 * 60 * 1000;
const LIVE_MS: u64 = 60 * 1000; // while Claude Code works
const CALM_MS: u64 = 60 * 60 * 1000; // after "too many questions" the usual pause is kept even then, for this long
const FRESH_MS: u64 = 60 * 1000; // opening the panel asks again when the numbers are older
const RETRY_MS: u64 = 60 * 1000; // after a failure (offline)
const HOLD_MS: u64 = 2 * 60 * 1000; // after "too many questions", doubled each time in a row
const HOLD_MAX_MS: u64 = 16 * 60 * 1000;
const PATIENCE_MS: u64 = 30 * 1000; // for an answer
const WAIT_MS: u64 = 5 * 1000; // nobody signed in: only the file is looked at, so the numbers come right after a sign-in
const URL: &str = "https://api.anthropic.com/api/oauth/usage";

static LAST: Mutex<Option<Usage>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(0);
static WHY: Mutex<Option<Why>> = Mutex::new(None); // what stopped the last look
static HERE: AtomicBool = AtomicBool::new(true); // Claude Code found; looked for only while nobody is signed in
static BUSY: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicU64 = AtomicU64::new(0);
static HOLD: AtomicU64 = AtomicU64::new(0); // not before this, not even for the panel: the service said to wait
static CALM: AtomicU64 = AtomicU64::new(0); // the usual pause until then
static WORKED: AtomicU64 = AtomicU64::new(0); // when Claude Code last wrote into its conversations
static TICK: AtomicU64 = AtomicU64::new(0);
static WATCHED: AtomicBool = AtomicBool::new(false);
static AS_OF: AtomicI64 = AtomicI64::new(0); // when the numbers were true, seconds since 1970

/// Why there are no new numbers.
#[derive(Debug, PartialEq, Clone, Copy)]
pub(crate) enum Why {
    Out,     // nobody is signed in to Claude Code here
    Old,     // the login is past its time, or no longer taken
    Offline, // no answer
    Busy,    // asked too often: the service wants a pause
}

#[derive(Debug, PartialEq, Clone, Default)]
pub(crate) struct Usage {
    pub five_hour: Option<f64>, // percent used; None while no 5-hour window is running
    pub weekly: Option<f64>,
    pub five_reset: Option<i64>, // when each starts again, seconds since 1970
    pub weekly_reset: Option<i64>,
    pub model: Option<Model>, // the week's own limit of one model, on the plans that have one
    /// How long the two windows are, in seconds, None for one the plan does not have. Not told: 5 hours and a week.
    pub lens: Option<[Option<i64>; 2]>,
}

#[derive(Debug, PartialEq, Clone)]
pub(crate) struct Model {
    pub name: String, // "Fable"
    pub used: f64,
    pub reset: Option<i64>,
}

impl Usage {
    /// The limit that is closer to its end: the one number the bar shows.
    pub fn most(&self) -> Option<f64> {
        [self.five_hour, self.weekly, self.model.as_ref().map(|m| m.used)].into_iter().flatten().reduce(f64::max)
    }
}

/// The last answer, with a window that has started again since then back at 0.
pub(crate) fn usage() -> Option<Usage> {
    LAST.lock().unwrap().clone().map(|u| renewed(u, crate::usage::utc_now()))
}

/// What is in the way of the numbers; None when the last look worked, or before the first.
pub(crate) fn why() -> Option<Why> {
    *WHY.lock().unwrap()
}

/// When the numbers were true.
pub(crate) fn as_of() -> i64 {
    AS_OF.load(Relaxed)
}

/// Claude Code on this PC: its own installation, npm's, or the copy the Claude desktop app keeps for itself.
fn cli() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut v = vec![];
    v.extend(env("USERPROFILE").map(|p| p.join(r".local\bin\claude.exe")));
    v.extend(env("APPDATA").map(|p| p.join(r"npm\claude.cmd")));
    v.extend(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .flat_map(|d| [d.join("claude.exe"), d.join("claude.cmd")]),
    );
    if let Some(p) = v.into_iter().find(|p| p.is_absolute() && p.is_file()) {
        return Some(p);
    }
    let inside = |d: PathBuf| -> Vec<PathBuf> {
        std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect()
    };
    let mut roots: Vec<PathBuf> = env("APPDATA").into_iter().collect();
    // the Store kind of installation keeps its own AppData
    let store = env("LOCALAPPDATA").map(|p| inside(p.join("Packages"))).unwrap_or_default();
    roots.extend(
        store
            .into_iter()
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("Claude_")))
            .map(|p| p.join(r"LocalCache\Roaming")),
    );
    let versions = roots.into_iter().flat_map(|r| inside(r.join(r"Claude\claude-code")));
    let found = versions.flat_map(|v| [vec![v.clone()], inside(v)].concat()).map(|d| d.join("claude.exe"));
    found.filter(|p| p.is_file()).max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
}

/// Claude Code is on this PC, as of the last look. The look itself is the worker's: a folder of PATH may be on a network
/// drive that does not answer.
pub(crate) fn has_cli() -> bool {
    HERE.load(Relaxed)
}

/// Claude Code's own sign-in: it opens the browser and keeps the login itself; nothing of it passes through here. Without
/// Claude Code, the page that installs it.
pub(crate) fn sign_in() {
    if crate::fly::PREVIEW.load(Relaxed) {
        return;
    }
    std::thread::spawn(|| match cli() {
        Some(p) => {
            // the window stays only when something went wrong, to be read
            winrust_common::launch::user_console(&format!("/d /s /c \"call \"{}\" auth login || pause\"", p.display()));
        }
        None => {
            winrust_common::launch::program("https://claude.com/product/claude-code");
        }
    });
}

pub(crate) fn renewed(mut u: Usage, now: i64) -> Usage {
    if u.five_reset.is_some_and(|r| r <= now) {
        (u.five_hour, u.five_reset) = (None, None);
    }
    if u.weekly_reset.is_some_and(|r| r <= now) {
        (u.weekly, u.weekly_reset) = (Some(0.0), None);
    }
    if let Some(m) = u.model.as_mut().filter(|m| m.reset.is_some_and(|r| r <= now)) {
        (m.used, m.reset) = (0.0, None);
    }
    u
}

/// "2026-12-21T06:59:59.123+00:00" in seconds since 1970.
fn moment(s: &str) -> Option<i64> {
    let n = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let t =
        crate::usage::days(n(0, 4)?, n(5, 7)?, n(8, 10)?) * 86_400 + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)?;
    let zone = s.get(19..)?;
    let Some(i) = zone.rfind(['+', '-']) else { return Some(t) }; // "Z"
    let z = |a: usize, b: usize| zone.get(i + a..i + b)?.parse::<i64>().ok();
    let off = z(1, 3)? * 3600 + z(4, 6).unwrap_or(0) * 60;
    Some(if zone[i..].starts_with('-') { t + off } else { t - off })
}

/// The limits have moved since the last question, and the service may be asked again.
fn due(now: u64, asked: u64, worked: u64, hold: u64, calm: u64) -> bool {
    worked > asked && now >= asked + LIVE_MS && now >= hold && now >= calm
}

/// Notes when Claude Code works: it adds every message to a file under `projects`. Only that something changed there is
/// seen; no conversation is opened. Between changes the thread sleeps.
fn watch() {
    if WATCHED.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        let on = || winrust_common::motion::now() < TICK.load(Relaxed) + 5000;
        while on() {
            if let Some(dir) = config_dir().map(|d| d.join("projects")) {
                changes(&dir, 60_000, |changed| {
                    if changed {
                        WORKED.store(winrust_common::motion::now(), Relaxed);
                        std::thread::sleep(std::time::Duration::from_secs(5)); // one is as good as a hundred
                    }
                    on()
                });
            }
            if on() {
                std::thread::sleep(std::time::Duration::from_secs(60)); // no such folder yet, or it went away
            }
        }
        WATCHED.store(false, Relaxed); // the widget was turned off
    });
}

/// Calls `f` at every change of a file under `dir` (true) and after `wait_ms` without one (false), until it says false or
/// the folder cannot be watched.
fn changes(dir: &std::path::Path, wait_ms: u32, mut f: impl FnMut(bool) -> bool) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Foundation::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification,
            FindFirstChangeNotificationW, FindNextChangeNotification,
        },
        System::Threading::WaitForSingleObject,
    };
    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let h = FindFirstChangeNotificationW(path.as_ptr(), 1, FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE);
        if h == INVALID_HANDLE_VALUE {
            return;
        }
        loop {
            let go = match WaitForSingleObject(h, wait_ms) {
                WAIT_OBJECT_0 => f(true) && FindNextChangeNotification(h) != 0,
                WAIT_TIMEOUT => f(false),
                _ => false,
            };
            if !go {
                break;
            }
        }
        FindCloseChangeNotification(h);
    }
}

/// Called once a second while the widget is on: asks again when it is time.
pub(crate) fn tick(now_ms: u64) {
    TICK.store(now_ms, Relaxed);
    watch();
    let [asked, worked, hold, calm] = [&ASKED, &WORKED, &HOLD, &CALM].map(|a| a.load(Relaxed));
    if now_ms < NEXT.load(Relaxed) && !due(now_ms, asked, worked, hold, calm) || BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        ASKED.store(now_ms, Relaxed);
        let got = fetch();
        let why = got.as_ref().err().map(|e| e.0);
        if matches!(why, Some(Why::Out | Why::Old)) {
            HERE.store(cli().is_some(), Relaxed);
        }
        static HELD: AtomicU64 = AtomicU64::new(0); // times in a row
        let held = if why == Some(Why::Busy) { HELD.fetch_add(1, Relaxed) } else { HELD.swap(0, Relaxed) };
        *WHY.lock().unwrap() = why;
        let wait = match got {
            Ok(u) => {
                let now = crate::usage::utc_now();
                AS_OF.store(now, Relaxed);
                let wait = until_next(&u, now);
                *LAST.lock().unwrap() = Some(u);
                wait
            }
            // past its time: the last numbers stay, Claude Code renews it
            Err(No(Why::Old, _)) if token().is_err() => WAIT_MS,
            Err(No(Why::Offline, _)) => RETRY_MS,
            Err(No(Why::Busy, told)) => {
                let wait = pause(held, told);
                HOLD.store(now_ms + wait, Relaxed);
                CALM.store(now_ms + CALM_MS, Relaxed);
                wait
            }
            Err(No(w, _)) => {
                *LAST.lock().unwrap() = None; // signed out, or refused: the old numbers are nobody's now
                if w == Why::Out { WAIT_MS } else { RETRY_MS } // a refused login is not asked again and again
            }
        };
        NEXT.store(now_ms + wait, Relaxed);
        BUSY.store(false, Relaxed);
    });
}

/// The panel opened on these numbers: what is older than a minute is asked for again.
pub(crate) fn look(now_ms: u64) {
    if now_ms > ASKED.load(Relaxed) + FRESH_MS && now_ms >= HOLD.load(Relaxed) {
        NEXT.store(0, Relaxed);
    }
}

/// The usual pause, or up to a few seconds after a window starts again.
fn until_next(u: &Usage, now: i64) -> u64 {
    let resets = [u.five_reset, u.weekly_reset].into_iter().flatten().filter(|r| *r > now);
    resets.map(|r| (r - now + 5) as u64 * 1000).fold(EVERY_MS, u64::min)
}

/// How long to leave the service alone after `before` refusals in a row; `told`: what it asked for, in ms.
fn pause(before: u64, told: u64) -> u64 {
    (HOLD_MS << before.min(3)).max(told).min(HOLD_MAX_MS)
}

/// "Claude 5h 12% · 7d 49% · Fable 3%" for the tooltip; a limit with no number is left out.
pub(crate) fn label(name: &str, u: &Usage) -> String {
    let part = |name: &str, v: Option<f64>| v.map(|p| format!("{name} {}%", p.round() as i64));
    let long = |k: usize, usual: &str| match u.lens.and_then(|l| l[k]) {
        Some(s) if s >= 86_400 => format!("{}d", s / 86_400),
        Some(s) => format!("{}h", (s / 3600).max(1)),
        None => usual.into(),
    };
    let model = u.model.as_ref().and_then(|m| part(&m.name, Some(m.used)));
    let parts = [part(&long(0, "5h"), u.five_hour), part(&long(1, "7d"), u.weekly), model];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    if parts.is_empty() { format!("{name} —") } else { format!("{name} {}", parts.join(" · ")) }
}

/// Claude Code's config folder: CLAUDE_CONFIG_DIR when set, else `.claude` in the profile.
fn config_dir() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(d) if !d.is_empty() => Some(PathBuf::from(d)),
        _ => std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".claude")),
    }
}

/// The access token of Claude Code's login, while it is still valid.
fn token() -> Result<String, Why> {
    let s = config_dir().and_then(|d| std::fs::read_to_string(d.join(".credentials.json")).ok()).ok_or(Why::Out)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    login(&s, now)
}

fn login(file: &str, now: u64) -> Result<String, Why> {
    use windows::Data::Json::JsonObject;
    let o = JsonObject::Parse(&file.into())
        .and_then(|o| o.GetNamedObject(&"claudeAiOauth".into()))
        .map_err(|_| Why::Out)?;
    let expires = o.GetNamedNumber(&"expiresAt".into()).unwrap_or(0.0) as u64;
    let t = o.GetNamedString(&"accessToken".into()).map(|t| t.to_string()).unwrap_or_default();
    if t.is_empty() {
        return Err(Why::Out);
    }
    if expires != 0 && expires <= now + 30_000 {
        return Err(Why::Old); // Claude Code renews it the next time it runs
    }
    Ok(t)
}

/// Why not, and for how long the service asked to be left alone (ms, 0: it did not say).
struct No(Why, u64);

fn fetch() -> Result<Usage, No> {
    let token = token().map_err(|w| No(w, 0))?;
    ask(&token).unwrap_or(Err(No(Why::Offline, 0)))
}

/// None: no answer that makes sense.
fn ask(token: &str) -> Option<Result<Usage, No>> {
    use windows::{
        Foundation::Uri,
        Web::Http::{
            Filters::{HttpBaseProtocolFilter, HttpCacheReadBehavior, HttpCacheWriteBehavior},
            Headers::HttpCredentialsHeaderValue,
            HttpClient,
        },
    };
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
    // an answer kept from before would be shown as the numbers of now
    let filter = HttpBaseProtocolFilter::new().ok()?;
    let cache = filter.CacheControl().ok()?;
    cache.SetReadBehavior(HttpCacheReadBehavior::NoCache).ok()?;
    cache.SetWriteBehavior(HttpCacheWriteBehavior::NoCache).ok()?;
    let client = HttpClient::Create(&filter).ok()?;
    let h = client.DefaultRequestHeaders().ok()?;
    h.SetAuthorization(&HttpCredentialsHeaderValue::CreateFromSchemeWithToken(&"Bearer".into(), &token.into()).ok()?)
        .ok()?;
    h.TryAppendWithoutValidation(&"anthropic-beta".into(), &"oauth-2025-04-20".into()).ok()?;
    h.TryAppendWithoutValidation(&"User-Agent".into(), &"winrust-topbar".into()).ok()?;
    // a connection that died while the computer slept may never answer
    macro_rules! wait {
        ($op:expr) => {{
            let op = $op;
            let mut left = PATIENCE_MS / 50;
            while op.Status().ok()?.0 == 0 {
                if left == 0 {
                    let _ = op.Cancel();
                    return None;
                }
                left -= 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            op.GetResults().ok()?
        }};
    }
    let r = wait!(client.GetAsync(&Uri::CreateUri(&URL.into()).ok()?).ok()?);
    match r.StatusCode().ok()?.0 {
        401 | 403 => return Some(Err(No(Why::Old, 0))),
        429 => {
            let told = r.Headers().and_then(|h| h.Lookup(&"Retry-After".into())).ok();
            let told = told.and_then(|t| t.to_string().trim().parse::<u64>().ok()).unwrap_or(0);
            return Some(Err(No(Why::Busy, told.saturating_mul(1000))));
        }
        _ => {}
    }
    if !r.IsSuccessStatusCode().ok()? {
        return None;
    }
    parse(&wait!(r.Content().ok()?.ReadAsStringAsync().ok()?).to_string()).map(Ok)
}

/// The limits out of the answer: `five_hour` and `seven_day`, each null or `{ "utilization": 49.0, ... }`, and the week of
/// one model out of the list `limits`: `{ "kind": "weekly_scoped", "percent": 3, "scope": { "model": { "display_name": "Fable" } } }`.
pub(crate) fn parse(json: &str) -> Option<Usage> {
    use windows::Data::Json::{JsonObject, JsonValueType};
    let o = JsonObject::Parse(&json.into()).ok()?;
    let part = |k: &str| -> Option<(f64, Option<i64>)> {
        let v = o.GetNamedValue(&k.into()).ok()?;
        if v.ValueType().ok()? != JsonValueType::Object {
            return None;
        }
        let v = v.GetObject().ok()?;
        let reset = v.GetNamedString(&"resets_at".into()).ok().and_then(|s| moment(&s.to_string()));
        Some((v.GetNamedNumber(&"utilization".into()).ok()?, reset))
    };
    let (five, week) = (part("five_hour"), part("seven_day"));
    let model = o.GetNamedArray(&"limits".into()).ok().and_then(|a| {
        (0..a.Size().unwrap_or(0)).find_map(|i| {
            let v = a.GetObjectAt(i).ok()?;
            if v.GetNamedString(&"kind".into()).ok()? != "weekly_scoped" {
                return None;
            }
            let name = v
                .GetNamedObject(&"scope".into())
                .ok()?
                .GetNamedObject(&"model".into())
                .ok()?
                .GetNamedString(&"display_name".into())
                .ok()?
                .to_string();
            let reset = v.GetNamedString(&"resets_at".into()).ok().and_then(|s| moment(&s.to_string()));
            Some(Model { name, used: v.GetNamedNumber(&"percent".into()).ok()?, reset })
        })
    });
    Some(Usage {
        lens: None,
        model,
        five_hour: five.map(|f| f.0),
        weekly: week.map(|w| w.0),
        five_reset: five.and_then(|f| f.1),
        weekly_reset: week.and_then(|w| w.1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_becomes_the_widget() {
        let u = parse(r#"{"five_hour":null,"seven_day":{"utilization":48.5,"resets_at":"2026-12-21T06:59:59+00:00"},"limits":[]}"#).unwrap();
        assert_eq!(
            u,
            Usage { weekly: Some(48.5), weekly_reset: Some(20_808 * 86_400 + 7 * 3600 - 1), ..Default::default() }
        );
        assert_eq!(moment("2026-12-21T03:59:59.25-03:00"), u.weekly_reset);
        assert_eq!(moment("2026-12-21T06:59:59Z"), u.weekly_reset);
        assert_eq!(moment("soon"), None);
        // the week has started again since the answer
        assert_eq!(renewed(u.clone(), 20_809 * 86_400).weekly, Some(0.0));
        assert_eq!(renewed(u.clone(), 20_800 * 86_400), u);
        assert_eq!(label("Claude", &u), "Claude 7d 49%");
        let u = parse(r#"{"five_hour":{"utilization":12.2},"seven_day":{"utilization":49}}"#).unwrap();
        assert_eq!(label("Claude", &u), "Claude 5h 12% · 7d 49%");
        assert_eq!(u.most(), Some(49.0));
        assert_eq!(label("Claude", &Usage::default()), "Claude —");
        assert!(parse("not json").is_none());
        let u = parse(r#"{"five_hour":null,"seven_day":{"utilization":62},"limits":[{"kind":"weekly_all","percent":62,"scope":null},
            {"kind":"weekly_scoped","percent":71,"resets_at":"2026-12-21T07:00:00+00:00","scope":{"model":{"id":null,"display_name":"Fable"},"surface":null}}]}"#).unwrap();
        assert_eq!(u.model, Some(Model { name: "Fable".into(), used: 71.0, reset: moment("2026-12-21T07:00:00Z") }));
        assert_eq!(label("Claude", &u), "Claude 7d 62% · Fable 71%");
        assert_eq!(u.most(), Some(71.0));
        assert_eq!(renewed(u, 20_809 * 86_400).model.unwrap().used, 0.0);
    }

    #[test]
    fn asks_again_when_it_is_worth_it() {
        let u = |five: i64| Usage { five_reset: Some(five), weekly_reset: Some(1_000_000), ..Default::default() };
        assert_eq!(until_next(&u(100_000), 1000), EVERY_MS);
        assert_eq!(until_next(&u(1060), 1000), 65_000, "right after a window starts again");
        assert_eq!(until_next(&u(900), 1000), EVERY_MS);
        // refused: longer each time, or as long as it says, never for ever
        assert_eq!([0, 1, 2, 3, 9].map(|n| pause(n, 0) / 60_000), [2, 4, 8, 16, 16]);
        assert_eq!((pause(0, 300_000), pause(0, u64::MAX)), (300_000, HOLD_MAX_MS));
    }

    #[test]
    fn asks_sooner_while_claude_code_works() {
        let asked = 1_000_000;
        assert!(due(asked + LIVE_MS, asked, asked + 1, 0, 0));
        assert!(!due(asked + LIVE_MS - 1, asked, asked + 1, 0, 0), "not more than once a minute");
        assert!(!due(asked + LIVE_MS, asked, asked, 0, 0), "nothing was used since");
        assert!(!due(asked + LIVE_MS, asked, asked + 1, asked + HOLD_MS, 0), "told to wait");
        assert!(!due(asked + HOLD_MS, asked, asked + 1, 0, asked + CALM_MS), "refused a while ago");
    }

    #[test]
    fn sees_a_conversation_grow() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("winrust-claude-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("project")).unwrap();
        let file = dir.join("project").join("talk.jsonl");
        std::fs::write(&file, "one\n").unwrap();
        let mut seen = vec![];
        changes(&dir, 300, |changed| {
            if seen.is_empty() && !changed {
                // quiet: now a message is added, as Claude Code does
                std::fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(b"two\n").unwrap();
            }
            seen.push(changed);
            seen.len() < 50 && (changed || seen.len() == 1)
        });
        assert!(seen.contains(&true), "{seen:?}");
        assert_eq!(seen.last(), Some(&false), "quiet again");
        changes(&dir.join("none"), 300, |_| panic!("no such folder"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tells_why_there_is_no_login() {
        let file = |t: &str, e: u64| format!(r#"{{"claudeAiOauth":{{"accessToken":"{t}","expiresAt":{e}}}}}"#);
        assert_eq!(login(&file("x", 100_000), 1000), Ok("x".to_string()));
        assert_eq!(login(&file("x", 100_000), 100_000), Err(Why::Old));
        assert_eq!(login(&file("", 100_000), 1000), Err(Why::Out));
        assert_eq!(login("{}", 1000), Err(Why::Out));
        assert_eq!(login("", 1000), Err(Why::Out));
    }

    #[test]
    #[ignore]
    fn reads_the_live_usage() {
        println!("{:?}", fetch().map(|u| label("Claude", &u)).map_err(|e| e.0));
    }
}
