//! topbar: the Claude limits widget: how much of the plan's 5-hour and weekly limits is used, as Claude Code's `/usage`
//! shows it. It signs in with the login Claude Code already has (`.credentials.json` in its config folder), so there
//! is nothing to sign in to here. The token is read on every look and sent only to api.anthropic.com; it is never
//! refreshed here (a refresh hands out a new token and Claude Code's own would stop working), so with an expired one
//! the last numbers stay until Claude Code is used again.
use std::{
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
};

const EVERY_MS: u64 = 5 * 60 * 1000;
const RETRY_MS: u64 = 60 * 1000; // after a failure (offline)
const WAIT_MS: u64 = 5 * 1000; // nobody signed in: only the file is looked at, so the numbers come right after a sign-in
const URL: &str = "https://api.anthropic.com/api/oauth/usage";

static LAST: Mutex<Option<Usage>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(0);
static WHY: Mutex<Option<Why>> = Mutex::new(None); // what stopped the last look
static HERE: AtomicBool = AtomicBool::new(true); // Claude Code found; looked for only while nobody is signed in
static BUSY: AtomicBool = AtomicBool::new(false);

/// Why there are no new numbers.
#[derive(Debug, PartialEq, Clone, Copy)]
pub(crate) enum Why {
    Out,     // nobody is signed in to Claude Code here
    Old,     // the login is past its time, or no longer taken
    Offline, // no answer
}

#[derive(Debug, PartialEq, Clone, Default)]
pub(crate) struct Usage {
    pub five_hour: Option<f64>, // percent used; None while no 5-hour window is running
    pub weekly: Option<f64>,
    pub five_reset: Option<i64>, // when each starts again, seconds since 1970
    pub weekly_reset: Option<i64>,
    pub model: Option<Model>, // the week's own limit of one model, on the plans that have one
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
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
    LAST.lock().unwrap().clone().map(|u| renewed(u, now))
}

/// What is in the way of the numbers; None when the last look worked, or before the first.
pub(crate) fn why() -> Option<Why> {
    *WHY.lock().unwrap()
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

fn renewed(mut u: Usage, now: i64) -> Usage {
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

/// Called once a second while the widget is on: asks again when it is time.
pub(crate) fn tick(now_ms: u64) {
    if now_ms < NEXT.load(Relaxed) || BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        let got = fetch();
        if matches!(got, Err(Why::Out | Why::Old)) {
            HERE.store(cli().is_some(), Relaxed);
        }
        *WHY.lock().unwrap() = got.as_ref().err().copied();
        let wait = match got {
            Ok(u) => {
                *LAST.lock().unwrap() = Some(u);
                EVERY_MS
            }
            Err(Why::Old) if token().is_err() => WAIT_MS, // past its time: the last numbers stay, Claude Code renews it
            Err(Why::Offline) => RETRY_MS,
            Err(w) => {
                *LAST.lock().unwrap() = None; // signed out, or refused: the old numbers are nobody's now
                if w == Why::Out { WAIT_MS } else { RETRY_MS } // a refused login is not asked again and again
            }
        };
        NEXT.store(now_ms + wait, Relaxed);
        BUSY.store(false, Relaxed);
    });
}

/// "Claude 5h 12% · 7d 49% · Fable 3%" for the tooltip; a limit with no number is left out.
pub(crate) fn label(u: &Usage) -> String {
    let part = |name: &str, v: Option<f64>| v.map(|p| format!("{name} {}%", p.round() as i64));
    let model = u.model.as_ref().and_then(|m| part(&m.name, Some(m.used)));
    let parts: Vec<String> = [part("5h", u.five_hour), part("7d", u.weekly), model].into_iter().flatten().collect();
    if parts.is_empty() { "Claude —".into() } else { format!("Claude {}", parts.join(" · ")) }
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

fn fetch() -> Result<Usage, Why> {
    let token = token()?;
    ask(&token).unwrap_or(Err(Why::Offline))
}

/// None: no answer that makes sense.
fn ask(token: &str) -> Option<Result<Usage, Why>> {
    use windows::{
        Foundation::Uri,
        Web::Http::{Headers::HttpCredentialsHeaderValue, HttpClient},
    };
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
    let client = HttpClient::new().ok()?;
    let h = client.DefaultRequestHeaders().ok()?;
    h.SetAuthorization(&HttpCredentialsHeaderValue::CreateFromSchemeWithToken(&"Bearer".into(), &token.into()).ok()?)
        .ok()?;
    h.TryAppendWithoutValidation(&"anthropic-beta".into(), &"oauth-2025-04-20".into()).ok()?;
    h.TryAppendWithoutValidation(&"User-Agent".into(), &"winrust-topbar".into()).ok()?;
    let r = client.GetAsync(&Uri::CreateUri(&URL.into()).ok()?).ok()?.join().ok()?;
    if matches!(r.StatusCode().ok()?.0, 401 | 403) {
        return Some(Err(Why::Old));
    }
    if !r.IsSuccessStatusCode().ok()? {
        return None;
    }
    parse(&r.Content().ok()?.ReadAsStringAsync().ok()?.join().ok()?.to_string()).map(Ok)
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
        assert_eq!(label(&u), "Claude 7d 49%");
        let u = parse(r#"{"five_hour":{"utilization":12.2},"seven_day":{"utilization":49}}"#).unwrap();
        assert_eq!(label(&u), "Claude 5h 12% · 7d 49%");
        assert_eq!(u.most(), Some(49.0));
        assert_eq!(label(&Usage::default()), "Claude —");
        assert!(parse("not json").is_none());
        let u = parse(r#"{"five_hour":null,"seven_day":{"utilization":62},"limits":[{"kind":"weekly_all","percent":62,"scope":null},
            {"kind":"weekly_scoped","percent":71,"resets_at":"2026-12-21T07:00:00+00:00","scope":{"model":{"id":null,"display_name":"Fable"},"surface":null}}]}"#).unwrap();
        assert_eq!(u.model, Some(Model { name: "Fable".into(), used: 71.0, reset: moment("2026-12-21T07:00:00Z") }));
        assert_eq!(label(&u), "Claude 7d 62% · Fable 71%");
        assert_eq!(u.most(), Some(71.0));
        assert_eq!(renewed(u, 20_809 * 86_400).model.unwrap().used, 0.0);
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
        println!("{:?}", fetch().map(|u| label(&u)));
    }
}
