//! topbar: widgets: the built-in processor and memory ones (#205) and the mods'. The `widget` blocks of the mods run in rs-launcher (with the user's normal rights, never in this
//! elevated bar); their texts arrive in %LOCALAPPDATA%\WinRust\widgets.txt, one per line, rewritten only when one
//! changes. They sit as small pills between the tray icons and the system group. Not on a side bar: text does not fit.
//!
//! A pill keeps the room it was given. `Layout` takes the widgets' width off the row (`sys.0 - widgets::width()`), and the
//! tray, the button width and the start of the row are laid out from that number. Measuring the text as it is at the
//! moment made "CPU 9%" and "CPU 100%" two different widths, so the whole bar (icons included) jumped sideways every time
//! the value was repainted (#466).
use super::*;
use std::sync::Mutex;

static TEXTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static STAMP: Mutex<Option<std::time::SystemTime>> = Mutex::new(None);

fn file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|a| PathBuf::from(a).join(r"WinRust\widgets.txt"))
}

static OWN: Mutex<Vec<Gauge>> = Mutex::new(Vec::new()); // the built-in ones, left of the mods'

/// A built-in one: a ring and a number, and the usage panel behind it.
#[derive(Clone, PartialEq)]
struct Gauge {
    key: i32,
    name: &'static str,
    pct: Option<i32>,
    note: Option<String>, // said in place of the percentage
}

impl Gauge {
    fn text(&self) -> String {
        match (&self.note, self.pct) {
            (Some(n), _) if self.key == GAUGE_WEATHER => n.clone(),
            (Some(n), _) => format!("{} {n}", self.name),
            (None, Some(p)) => format!("{} {p}%", self.name),
            (None, None) => format!("{} —", self.name),
        }
    }
}
static TIMES: Mutex<(u64, u64)> = Mutex::new((0, 0)); // (idle, total) processor time at the last look

/// Percent busy between two (idle, total) readings.
fn busy(was: (u64, u64), now: (u64, u64)) -> u64 {
    let (idle, total) = (now.0.saturating_sub(was.0), now.1.saturating_sub(was.1));
    (total.saturating_sub(idle) * 100 + total / 2).checked_div(total).unwrap_or(0)
}

fn own() -> Vec<Gauge> {
    use windows_sys::Win32::System::{
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::GetSystemTimes,
    };
    let mut v = Vec::new();
    if crate::opt(Opt::CpuWidget) != 0 {
        let mut t: [FILETIME; 3] = unsafe { zeroed() };
        let [idle, kernel, user] = &mut t;
        unsafe { GetSystemTimes(idle, kernel, user) };
        let n = |f: &FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
        let now = (n(&t[0]), n(&t[1]) + n(&t[2])); // kernel time includes the idle time
        let was = std::mem::replace(&mut *TIMES.lock().unwrap(), now);
        v.push(Gauge { key: GAUGE_CPU, name: "CPU", pct: Some(busy(was, now) as i32), note: None });
    }
    if crate::opt(Opt::MemWidget) != 0 {
        let mut m: MEMORYSTATUSEX = unsafe { zeroed() };
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        unsafe { GlobalMemoryStatusEx(&mut m) };
        v.push(Gauge {
            key: GAUGE_MEM,
            name: t!("ОЗУ", "RAM", pt: "Memória", es: "Memoria"),
            pct: Some(m.dwMemoryLoad as i32),
            note: None,
        });
    }
    if crate::opt(Opt::ClaudeWidget) != 0 {
        crate::claude::tick(unsafe { now_ms() });
        v.push(limits(GAUGE_MEM - 1, "Claude", crate::claude::usage(), crate::claude::why()));
    }
    if crate::opt(Opt::ChatGptWidget) != 0 {
        crate::chatgpt::tick(unsafe { now_ms() });
        v.push(limits(GAUGE_GPT, "ChatGPT", crate::chatgpt::usage(), crate::chatgpt::why()));
    }
    tailscale::start(); // the switch may have come on since
    if tailscale::wanted()
        && let Some(n) = tailscale::net()
    {
        // the ring says how far the connection is, not a share of anything
        let pct = match n.state {
            tailscale::State::On => 100,
            tailscale::State::Starting => 50,
            _ => 0,
        };
        v.push(Gauge { key: GAUGE_TS, name: "Tailscale", pct: Some(pct), note: Some(tailscale::short(&n)) });
    }
    if weather::wanted() {
        weather::tick();
        v.push(Gauge { key: GAUGE_WEATHER, name: weather::label(), pct: None, note: Some(weather::summary()) });
    }
    v
}

fn limits(key: i32, name: &'static str, u: Option<crate::claude::Usage>, why: Option<crate::claude::Why>) -> Gauge {
    use crate::claude::Why;
    let (pct, note) = match (u, why) {
        (Some(u), _) => (u.most().map(|p| p.round() as i32), None),
        (None, Some(Why::Out | Why::Old)) => (
            Some(0),
            Some(t!("войти", "sign in", pt: "entrar", es: "entrar", de: "anmelden", fr: "connexion").to_string()),
        ),
        _ => (None, None), // not asked yet, or offline
    };
    Gauge { key, name, pct, note }
}

fn texts() -> Vec<String> {
    let mut v: Vec<String> = OWN.lock().unwrap().iter().map(Gauge::text).collect();
    v.extend(TEXTS.lock().unwrap().iter().cloned());
    v
}

/// Once a second: true when a widget's text changed.
pub(crate) fn poll() -> bool {
    let new = own();
    let changed = std::mem::replace(&mut *OWN.lock().unwrap(), new.clone()) != new;
    poll_mods() | changed
}

/// Updates the cached weather pill immediately and repaints the bar if it is alive.
pub(crate) fn refresh_weather() {
    let summary = weather::summary();
    let mut own = OWN.lock().unwrap();
    if let Some(g) = own.iter_mut().find(|g| g.key == GAUGE_WEATHER) {
        g.note = Some(summary);
    }
    drop(own);
    let bar = crate::BAR.load(Relaxed) as HWND;
    if !bar.is_null() {
        unsafe { InvalidateRect(bar, null(), 0) };
    }
}

/// Reads the file again when it changed; true when the texts did.
fn poll_mods() -> bool {
    let Some(f) = file() else { return false };
    let stamp = std::fs::metadata(&f).and_then(|m| m.modified()).ok();
    if *STAMP.lock().unwrap() == stamp {
        return false;
    }
    *STAMP.lock().unwrap() = stamp;
    let new = parse(&std::fs::read_to_string(&f).unwrap_or_default());
    let mut t = TEXTS.lock().unwrap();
    let changed = *t != new;
    *t = new;
    changed
}

/// At most 6 widgets of at most 40 characters: a mod must not push the tray off the bar.
fn parse(s: &str) -> Vec<String> {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| l.chars().take(40).collect()).take(6).collect()
}

const PAD: i32 = 10; // inside a pill, each side
const GAP: i32 = 4;
const RING: i32 = 26; // the ring before a gauge's text, with its air

/// The widest a built-in pill can get: a percentage is 0..100, so "CPU 100%" needs the room "CPU 9%" gets as well.
fn sample(s: &str) -> String {
    if s.starts_with("Tailscale ") {
        return "Tailscale 99".into();
    }
    match s.rsplit_once(' ') {
        Some((name, n)) if n == "—" || n.strip_suffix('%').is_some_and(|n| n.parse::<u32>().is_ok()) => {
            format!("{name} 100%")
        }
        _ => s.into(), // a mod's own text: no pattern to widen it to, the latch below keeps it from wobbling
    }
}

/// (the digit cell the widths were latched at, the pill widths)
static SLOTS: Mutex<(i32, Vec<i32>)> = Mutex::new((0, Vec::new()));

/// Pill widths for these texts: whole digit cells, and never smaller than a pill has already been in this run, so a value
/// that gains or loses a digit (or a mod that rewrites its text) cannot resize anything on the bar.
fn slots(dc: HDC, f: HFONT, t: &[String]) -> Vec<i32> {
    let own = OWN.lock().unwrap();
    let cell = unsafe { text_size(dc, f, "0").0.max(1) };
    let mut g = SLOTS.lock().unwrap();
    if g.0 != cell || g.1.len() != t.len() {
        *g = (cell, vec![0; t.len()]); // another scale or face, or another set of widgets: measure afresh
    }
    for (i, s) in t.iter().enumerate() {
        let measure = |s: &str| unsafe { text_size(dc, f, s).0 };
        let want = if own.get(i).is_some_and(|g| g.key == GAUGE_WEATHER) {
            weather::samples().into_iter().map(measure).max().unwrap_or(0).max(measure(s))
        } else {
            measure(&sample(s)) + if i < own.len() { sc(RING) } else { 0 }
        } + 2 * sc(PAD);
        let want = (want + cell - 1) / cell * cell; // a digit more is a whole cell, never half of one
        if want > g.1[i] {
            g.1[i] = want;
        }
    }
    g.1.clone()
}

/// The width the widgets take on the bar (0 without any, or on a side bar).
pub(crate) fn width() -> i32 {
    let t = texts();
    if t.is_empty() || vert() {
        return 0;
    }
    unsafe {
        let [f_txt, ..] = bar_fonts();
        let dc = CreateCompatibleDC(null_mut());
        let w: i32 = slots(dc, f_txt, &t).iter().map(|w| w + sc(GAP)).sum::<i32>() + sc(GAP);
        DeleteDC(dc);
        w
    }
}

/// Each pill's (left, right) from the strip's left edge.
fn spans() -> Vec<(i32, i32)> {
    let t = texts();
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        let ws = slots(dc, bar_fonts()[0], &t);
        DeleteDC(dc);
        ws.iter()
            .scan(sc(GAP), |x, w| {
                let l = *x;
                *x += w + sc(GAP);
                Some((l, l + w))
            })
            .collect()
    }
}

/// The gauge at `x` from the strip's left edge; a mod's text is text only.
pub(crate) fn hit(x: i32) -> i32 {
    let own = OWN.lock().unwrap().clone();
    spans().iter().zip(&own).find(|((l, r), _)| x >= *l && x < *r).map_or(NONE, |(_, g)| g.key)
}

pub(crate) fn centre(key: i32) -> i32 {
    let i = OWN.lock().unwrap().iter().position(|g| g.key == key).unwrap_or(0);
    spans().get(i).map_or(0, |(l, r)| (l + r) / 2)
}

/// The usage panel's tab behind a gauge.
pub(crate) fn tab(key: i32) -> u8 {
    match key {
        GAUGE_MEM => 0,
        GAUGE_CPU => 1,
        GAUGE_TS => 3,
        GAUGE_GPT => 4,
        GAUGE_WEATHER => weather::TAB,
        _ => 2,
    }
}

pub(crate) fn tip(key: i32) -> String {
    match key {
        GAUGE_TS => tailscale::tip(),
        GAUGE_WEATHER => weather::tip(),
        GAUGE_MEM => t!("Память: что её занимает", "Memory: see what uses it", pt: "Memória: veja quem está usando", es: "Memoria: qué la usa", de: "Speicher: was ihn belegt", fr: "Mémoire : ce qui l’utilise").into(),
        GAUGE_CPU => t!("Процессор: что его занимает", "Processor: see what uses it", pt: "Processador: veja quem está usando", es: "Procesador: qué lo usa", de: "Prozessor: was ihn belegt", fr: "Processeur : ce qui l’utilise").into(),
        _ => {
            let gpt = key == GAUGE_GPT;
            let name = if gpt { "ChatGPT" } else { "Claude" };
            let u = if gpt { crate::chatgpt::usage() } else { crate::claude::usage() };
            let old = usage::stale(gpt).map_or(String::new(), |s| format!("\n{s}"));
            u.map_or_else(|| name.into(), |u| crate::claude::label(name, &u) + &old)
        }
    }
}

pub(crate) unsafe fn paint(dc: HDC, x0: i32, top: i32, bot: i32, hot: i32) {
    let t = texts();
    if t.is_empty() || vert() {
        return;
    }
    let own = OWN.lock().unwrap().clone();
    let [f_txt, _, _, f_bold] = bar_fonts();
    let (pt, pb) = (top + sc(2), bot - sc(2));
    let p = pal();
    for (i, (s, (l, r))) in t.iter().zip(spans()).enumerate() {
        let rc = RECT { left: x0 + l, top: pt, right: x0 + r, bottom: pb };
        let Some(g) = own.get(i) else {
            fill(dc, rc, mix(p.bg, p.hover, 0.8), sc(8));
            SelectObject(dc, f_txt);
            text(dc, s, rc, p.text, DT_CENTER);
            continue;
        };
        let open = fly::usage_open() == Some(tab(g.key));
        let lit = hv(g.key, hot == g.key || open);
        let down = press_t(g.key);
        if lit > 0.01 || down > 0.0 {
            fill(dc, rc, mix(mix(p.bg, p.hover, lit), p.active, down), sc(12));
        }
        let full = g.note.is_none() && g.pct.is_some_and(|v| v >= 90);
        let ink = if full { bad() } else { mix(mix(p.dim, p.text, 0.35), p.text, lit) };
        if g.key == GAUGE_WEATHER {
            SelectObject(dc, f_txt);
            text(dc, s, rc, ink, DT_CENTER);
            continue;
        }
        let share = glide(g.key, g.pct.unwrap_or(0) as f32 / 100.0);
        // an AI's limit has its colour all the way, not only at the end
        let ring = if matches!(tab(g.key), 2 | 4) { usage::heat(share) } else { ink };
        usage::gauge(dc, rc.left + sc(PAD) + sc(9), (pt + pb) / 2, share, mix(p.bg, p.text, 0.22), ring);
        SelectObject(dc, if full { f_bold } else { f_txt });
        text(dc, s, RECT { left: rc.left + sc(PAD + RING), ..rc }, ink, DT_LEFT);
    }
    if motion::BUSY.take() {
        BUSY.set(true);
    }
}

/// The ring goes to its new value instead of jumping. Memory in use goes up and down a percent all day: on so small a ring
/// that is half a pixel, not worth some sixty pictures of the whole bar.
fn glide(key: i32, v: f32) -> f32 {
    thread_local! { static AT: Cell<[motion::Slide; 5]> = const { Cell::new([motion::Slide::NEW; 5]) }; }
    let mut a = AT.get();
    let i = (GAUGE_MEM - key).clamp(0, 4) as usize;
    let x = a[i].to_far(v, motion::LONG, 0.03);
    AT.set(a);
    x
}

#[cfg(test)]
mod tests {
    #[test]
    fn processor_load_is_the_share_not_idle() {
        assert_eq!(super::busy((100, 200), (150, 400)), 75);
        assert_eq!(super::busy((0, 0), (0, 0)), 0);
    }

    #[test]
    fn caps() {
        let many = (0..9).map(|i| format!("w{i}")).collect::<Vec<_>>().join("\n");
        assert_eq!(super::parse(&many).len(), 6);
        assert_eq!(super::parse(&"x".repeat(80))[0].chars().count(), 40);
        assert_eq!(super::parse("\n  \nCPU 5%\n"), vec!["CPU 5%"]);
    }

    #[test]
    fn a_built_in_pill_is_measured_at_its_widest() {
        // 9% and 100% must be the same pill: the layout takes its width, so the value must not move the tray
        assert_eq!(super::sample("CPU 9%"), "CPU 100%");
        assert_eq!(super::sample("Memória 7%"), "Memória 100%");
        assert_eq!(super::sample("Claude —"), "Claude 100%");
        assert_eq!(super::sample("CPU 100%"), "CPU 100%");
        assert_eq!(super::sample("Tailscale …"), super::sample("Tailscale 6"));
        assert_eq!(super::sample("12:30"), "12:30"); // a mod's own text is taken as it is
    }
}
