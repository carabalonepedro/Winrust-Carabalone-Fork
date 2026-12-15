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
const RETRY_MS: u64 = 60 * 1000; // after a failure (offline, a token that just expired)
const URL: &str = "https://api.anthropic.com/api/oauth/usage";

static TEXT: Mutex<Option<String>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicBool = AtomicBool::new(false);

#[derive(Debug, PartialEq)]
pub(crate) struct Usage {
    pub five_hour: Option<f64>, // percent used; None while no 5-hour window is running
    pub weekly: Option<f64>,
}

/// The widget's text, or None before the first answer.
pub(crate) fn text() -> Option<String> {
    TEXT.lock().unwrap().clone()
}

/// Called once a second while the widget is on: asks again when it is time.
pub(crate) fn tick(now_ms: u64) {
    if now_ms < NEXT.load(Relaxed) || BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        let ok = match fetch() {
            Some(u) => {
                *TEXT.lock().unwrap() = Some(label(&u));
                true
            }
            None => false,
        };
        NEXT.store(now_ms + if ok { EVERY_MS } else { RETRY_MS }, Relaxed);
        BUSY.store(false, Relaxed);
    });
}

/// "Claude 5h 12% · 7d 49%"; a limit with no number is left out.
pub(crate) fn label(u: &Usage) -> String {
    let part = |name: &str, v: Option<f64>| v.map(|p| format!("{name} {}%", p.round() as i64));
    let parts: Vec<String> = [part("5h", u.five_hour), part("7d", u.weekly)].into_iter().flatten().collect();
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
fn token() -> Option<String> {
    use windows::Data::Json::JsonObject;
    let s = std::fs::read_to_string(config_dir()?.join(".credentials.json")).ok()?;
    let o = JsonObject::Parse(&s.into()).ok()?.GetNamedObject(&"claudeAiOauth".into()).ok()?;
    let expires = o.GetNamedNumber(&"expiresAt".into()).unwrap_or(0.0) as u64;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64;
    if expires != 0 && expires <= now + 30_000 {
        return None; // expired: Claude Code renews it the next time it runs
    }
    let t = o.GetNamedString(&"accessToken".into()).ok()?.to_string();
    (!t.is_empty()).then_some(t)
}

fn fetch() -> Option<Usage> {
    use windows::{Foundation::Uri, Web::Http::{Headers::HttpCredentialsHeaderValue, HttpClient}};
    unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
    let token = token()?;
    let client = HttpClient::new().ok()?;
    let h = client.DefaultRequestHeaders().ok()?;
    h.SetAuthorization(&HttpCredentialsHeaderValue::CreateFromSchemeWithToken(&"Bearer".into(), &token.into()).ok()?).ok()?;
    h.TryAppendWithoutValidation(&"anthropic-beta".into(), &"oauth-2025-04-20".into()).ok()?;
    h.TryAppendWithoutValidation(&"User-Agent".into(), &"winrust-topbar".into()).ok()?;
    let r = client.GetAsync(&Uri::CreateUri(&URL.into()).ok()?).ok()?.join().ok()?;
    if !r.IsSuccessStatusCode().ok()? {
        return None;
    }
    parse(&r.Content().ok()?.ReadAsStringAsync().ok()?.join().ok()?.to_string())
}

/// The two limits out of the answer: `five_hour` and `seven_day`, each null or `{ "utilization": 49.0, ... }`.
pub(crate) fn parse(json: &str) -> Option<Usage> {
    use windows::Data::Json::{JsonObject, JsonValueType};
    let o = JsonObject::Parse(&json.into()).ok()?;
    let pct = |k: &str| -> Option<f64> {
        let v = o.GetNamedValue(&k.into()).ok()?;
        if v.ValueType().ok()? != JsonValueType::Object {
            return None;
        }
        v.GetObject().ok()?.GetNamedNumber(&"utilization".into()).ok()
    };
    Some(Usage { five_hour: pct("five_hour"), weekly: pct("seven_day") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_becomes_the_widget() {
        let u = parse(r#"{"five_hour":null,"seven_day":{"utilization":48.5,"resets_at":"2026-12-21T06:59:59+00:00"},"limits":[]}"#).unwrap();
        assert_eq!(u, Usage { five_hour: None, weekly: Some(48.5) });
        assert_eq!(label(&u), "Claude 7d 49%");
        let u = parse(r#"{"five_hour":{"utilization":12.2},"seven_day":{"utilization":49}}"#).unwrap();
        assert_eq!(label(&u), "Claude 5h 12% · 7d 49%");
        assert_eq!(label(&Usage { five_hour: None, weekly: None }), "Claude —");
        assert!(parse("not json").is_none());
    }

    #[test]
    #[ignore]
    fn reads_the_live_usage() {
        println!("{:?}", fetch().map(|u| label(&u)));
    }
}
