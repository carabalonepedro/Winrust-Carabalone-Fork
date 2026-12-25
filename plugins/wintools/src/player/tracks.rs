//! "Subtitles and sound" in the player's column: every track there is, wherever it comes from, and the subtitles laid
//! right over the sound, by hand or by themselves.
use super::*;
use crate::{
    dolby,
    subs::{self, Cue},
    sync,
    video::Track,
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{BufRead, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicIsize, AtomicUsize},
        mpsc,
    },
};
use windows::Win32::{
    Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFShutdown, MFStartup},
    System::Com::COINIT_MULTITHREADED,
};

pub const LOAD: usize = 23;
const OFF: usize = 24;
const WORDS: usize = 80;
const AUTO: usize = 81;
const AT_ZERO: usize = 82;
const TAB: usize = 83;
const SIZE: usize = 85;
pub const PICK: usize = 89;
pub const SWITCH: usize = 90;
pub const LISTEN: usize = AUTO;
/// The listener tells how far it is (lp in percent), and at last what it found (-1).
pub const HEARD: u32 = WM_APP + 3;
/// cine.exe has said something.
pub const TOLD: u32 = WM_APP + 4;
const SIZES: [f32; 4] = [0.8, 1.0, 1.25, 1.55];
const ROW: i32 = 42;
/// So few are all shown at once.
const FEW: usize = 8;
/// More than so many of one film nobody looks through.
const MOST: usize = 1000;
/// So many that fail are enough to stop trying others by itself.
const TRIES: usize = 4;

/// Where subtitles come from.
#[derive(Clone, Debug, PartialEq, Default)]
enum From {
    #[default]
    Off,
    Inside(u32),
    File(PathBuf),
    /// By the number cine.exe gave them.
    Cine(u64),
}

#[derive(Clone, Debug)]
struct Text {
    from: From,
    /// As it came, and as it is sorted by: the list asks for it all the time.
    lang: String,
    key: String,
    name: String,
    /// Who has it.
    by: String,
}

impl Text {
    fn new(from: From, lang: &str, name: String, by: &str) -> Text {
        let key = subs::language(lang).map_or_else(|| lang.to_lowercase(), String::from);
        Text { from, lang: lang.into(), key, name, by: by.into() }
    }
}

/// What the other threads bring.
enum News {
    Cine(Value),
    /// What lies in the folder of a film.
    Beside(PathBuf, Vec<PathBuf>),
    /// What one holds; nothing when it cannot be read.
    Read(From, Vec<Cue>),
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Off,
    /// A language: how many it has and whether they are shown.
    Lang(String, usize, bool),
    Text(usize),
    Sound(usize),
    Hint(String),
}

#[derive(Default)]
struct State {
    sound_tab: bool,
    texts: Vec<Text>,
    sounds: Vec<Track>,
    on: From,
    /// What was on before it was switched off, as it was: its words, ratio and shift.
    kept: Option<(From, Vec<Cue>, f64, i64)>,
    cues: Vec<Cue>,
    /// From the times of the file to those of the film.
    ratio: f64,
    late: i64,
    /// Being read or asked of cine.exe, not there yet; and whether the user wants it.
    wait: Option<From>,
    asked: bool,
    /// Those that failed: not tried again by itself.
    bad: Vec<From>,
    /// The folder of the film is still being looked through.
    looking: bool,
    /// Told already that this sound cannot be heard.
    deaf: bool,
    /// The user has chosen: nothing is chosen for them any more.
    decided: bool,
    rows: Vec<Row>,
    open: HashSet<String>,
    shut: HashSet<String>,
    // ---- of cine.exe ----
    film: Option<PathBuf>,
    offers: Vec<Text>,
    asking: bool,
    no_addon: bool,
    ask: Option<mpsc::Sender<String>>,
    // ---- kept between runs ----
    size: usize,
    /// A language, `off`, or nothing chosen yet.
    want: String,
    want_sound: String,
}

struct Ear {
    stop: Arc<AtomicBool>,
    turn: isize,
    percent: isize,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State { ratio: 1.0, size: 1, ..Default::default() });
    static EAR: RefCell<Option<Ear>> = const { RefCell::new(None) };
    static WALK: Cell<bool> = const { Cell::new(false) }; // the arrows move the mark; nothing is chosen by that
}
static TURN: AtomicIsize = AtomicIsize::new(0);
static FOUND: Mutex<Option<(isize, Option<sync::Match>)>> = Mutex::new(None);
static INBOX: Mutex<Vec<News>> = Mutex::new(Vec::new());
/// Listeners at work, those that were stopped but have not noticed yet among them.
static EARS: AtomicUsize = AtomicUsize::new(0);

fn tell(window: isize, n: News) {
    INBOX.lock().unwrap_or_else(|e| e.into_inner()).push(n);
    unsafe { PostMessageW(window as HWND, TOLD, 0, 0) };
}

/// Never held while a window is called: that may come back here.
fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    STATE.with_borrow_mut(f)
}

/// The language of the user, as in `subs::language`.
fn mine() -> &'static str {
    t!("ru", "en", pt: "pb", ja: "ja", zh: "zh", cs: "cs", es: "es", de: "de", fr: "fr", tr: "tr")
}

/// How many words two names of releases share.
fn alike(a: &str, b: &str) -> usize {
    let words = |s: &str| -> HashSet<String> {
        s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1).map(String::from).collect()
    };
    words(a).intersection(&words(b)).count()
}

/// The place of the subtitles to begin with. `heard`: the language of the sound; who understands it needs none, except
/// those that were laid beside the film.
fn choose(texts: &[Text], film: &Path, want: &str, heard: &str, bad: &[From]) -> Option<usize> {
    if want == "off" {
        return None;
    }
    let me = if want.is_empty() { mine() } else { want };
    let needless = subs::suits(heard, me).is_some();
    let rank = |t: &Text| {
        if bad.contains(&t.from) {
            return None;
        }
        let suits = subs::suits(&t.lang, me);
        match &t.from {
            From::File(p) if p.file_stem() == film.file_stem() && t.lang.is_empty() => Some((0, 0)),
            From::File(_) => suits.map(|s| (s, 1)),
            _ if needless => None,
            From::Inside(_) => suits.map(|s| (s, 2)),
            From::Cine(_) => suits.map(|s| (s, 3)),
            From::Off => None,
        }
    };
    texts.iter().enumerate().filter_map(|(i, t)| Some((rank(t)?, i))).min().map(|x| x.1)
}

/// The rows of the subtitles: by language, the user's first. Of the others only the names, until they are opened.
fn arranged(s: &State) -> Vec<Row> {
    let mut langs: Vec<String> = Vec::new();
    for t in &s.texts {
        if !langs.contains(&t.key) {
            langs.push(t.key.clone());
        }
    }
    let me = if s.want.is_empty() || s.want == "off" { mine() } else { &s.want };
    let on = s.texts.iter().find(|t| t.from == s.on).map(|t| t.key.clone());
    langs.sort_by_cached_key(|l| {
        (subs::suits(l, me).unwrap_or(9), !l.is_empty(), subs::language_name(l).to_lowercase())
    });
    let mut rows = vec![Row::Off];
    for l in langs {
        let of: Vec<usize> = (0..s.texts.len()).filter(|&i| s.texts[i].key == l).collect();
        let plain = s.texts.len() <= FEW || subs::suits(&l, me) == Some(0) || on.as_ref() == Some(&l);
        let open = s.open.contains(&l) || plain && !s.shut.contains(&l);
        rows.push(Row::Lang(l, of.len(), open));
        if open {
            rows.extend(of.into_iter().map(Row::Text));
        }
    }
    if s.asking {
        rows.push(Row::Hint(t!("Поиск субтитров…", "Looking for subtitles…", pt: "Procurando legendas…").into()));
    } else if s.no_addon {
        let hint = t!(
            "Субтитры из интернета: добавьте дополнение в Cine",
            "Subtitles from the web: add an addon in Cine",
            pt: "Legendas da internet: ative em Cine, Complementos"
        );
        rows.push(Row::Hint(hint.into()));
    }
    rows
}

fn refill() {
    let (rows, on) = with(|s| {
        s.rows = if s.sound_tab {
            let none = t!("В файле нет звука", "No sound in this file", pt: "Este arquivo não tem áudio");
            let all: Vec<_> = (0..s.sounds.len()).map(Row::Sound).collect();
            if all.is_empty() { vec![Row::Hint(none.into())] } else { all }
        } else {
            arranged(s)
        };
        (s.rows.len(), s.rows.iter().position(|r| is_on(s, r)))
    });
    let l = item(WORDS);
    let (top, mark) = (send(l, LB_GETTOPINDEX, 0, 0), send(l, LB_GETCURSEL, 0, 0));
    send(l, WM_SETREDRAW, 0, 0);
    send(l, LB_RESETCONTENT, 0, 0);
    for _ in 0..rows {
        send(l, LB_ADDSTRING, 0, w("").as_ptr() as isize);
    }
    send(l, LB_SETTOPINDEX, top.max(0) as usize, 0);
    // the mark is for the keys: it stays only while they are used here
    let mark = if mark >= 0 && unsafe { GetFocus() } == l { Some(mark as usize) } else { on };
    send(l, LB_SETCURSEL, mark.unwrap_or(usize::MAX), 0);
    send(l, WM_SETREDRAW, 1, 0);
    redraw(l);
}

fn is_on(s: &State, r: &Row) -> bool {
    match r {
        Row::Off => s.on == From::Off,
        Row::Text(i) => s.texts.get(*i).is_some_and(|t| t.from == s.on),
        Row::Sound(i) => s.sounds.get(*i).is_some_and(|t| t.on),
        _ => false,
    }
}

fn channels(n: u32) -> String {
    match n {
        0 => String::new(),
        1 => t!("моно", "mono", pt: "mono").into(),
        2 => t!("стерео", "stereo", pt: "estéreo").into(),
        n @ 6..=8 => format!("{}.1", n - 1),
        n => tf!("каналов: {n}", "{n} channels", pt: "{n} canais"),
    }
}

/// The language and what the file calls it, each once.
fn sound_name(t: &Track) -> (String, String) {
    let more: Vec<String> =
        [t.name.trim().to_string(), channels(t.channels)].into_iter().filter(|x| !x.is_empty()).collect();
    (subs::language_name(&t.lang), more.join("  ·  "))
}

/// The names of releases begin alike: when one is too long its end is shown.
fn tail(s: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(s) {
        return s.into();
    }
    let from: Vec<usize> = s.char_indices().map(|x| x.0).skip(1).collect();
    let i = from.partition_point(|&i| !fits(&format!("…{}", &s[i..])));
    format!("…{}", from.get(i).map_or("", |&i| &s[i..]))
}

fn row(dc: HDC, r: RECT, i: usize, _: &str, marked: bool) {
    let (p, t) = (style::pal(), style::tok());
    let Some((row, on, wait, lines)) = with(|s| {
        let row = s.rows.get(i)?.clone();
        let lines = match &row {
            Row::Text(i) => s.texts.get(*i).map(|t| (t.name.clone(), t.by.clone())),
            Row::Sound(i) => s.sounds.get(*i).map(sound_name),
            _ => None,
        };
        let wait = matches!(&row, Row::Text(i) if s.wait.as_ref() == Some(&s.texts.get(*i)?.from));
        Some((row.clone(), is_on(s, &row), wait, lines.unwrap_or_default()))
    }) else {
        return;
    };
    let r = RECT { right: r.right - px(4), ..r };
    if marked || on {
        draw::round(dc, &r, draw::corner(8), if on { p.active } else { p.hover }, None);
    }
    let sign = RECT { left: r.left + px(8), right: r.left + px(28), ..r };
    let at = RECT { left: r.left + px(34), right: r.right - px(8), ..r };
    let cut = DT_LEFT | ONE | DT_END_ELLIPSIS;
    let bold = |on| draw::ui(14, if on { 600 } else { 400 });
    match &row {
        Row::Off => {
            if on {
                draw::glyph(dc, "\u{E73E}", sign, t.badge, 13);
            }
            draw::text(dc, t!("Выключены", "Off", pt: "Desligada"), at, p.text, &bold(on), cut);
        }
        Row::Lang(l, n, open) => {
            draw::glyph(dc, if *open { "\u{E70D}" } else { "\u{E76C}" }, sign, p.dim, 11);
            let n = n.to_string();
            let wide = draw::width(dc, &n, &draw::ui(13, 400));
            draw::text(dc, &n, at, p.dim, &draw::ui(13, 400), DT_RIGHT | ONE);
            let at = RECT { right: at.right - wide - px(8), ..at };
            draw::text(dc, &subs::language_name(l), at, p.text, &draw::ui(14, 600), cut);
        }
        Row::Text(_) | Row::Sound(_) => {
            if on || wait {
                draw::glyph(dc, if wait { "\u{E896}" } else { "\u{E73E}" }, sign, t.badge, 13);
            }
            let (mut one, two) = lines;
            if matches!(row, Row::Text(_)) {
                one = tail(&one, |s| draw::width(dc, s, &bold(on)) <= at.right - at.left);
            }
            if two.is_empty() {
                draw::text(dc, &one, at, p.text, &bold(on), cut);
            } else {
                let mid = r.top + px(22);
                draw::text(dc, &one, RECT { top: r.top + px(4), bottom: mid, ..at }, p.text, &bold(on), cut);
                draw::text(dc, &two, RECT { top: mid, bottom: r.bottom - px(4), ..at }, p.dim, &draw::ui(12, 400), cut);
            }
        }
        Row::Hint(s) => {
            let at = RECT { left: r.left + px(8), top: r.top + px(4), ..at };
            draw::text(dc, s, at, p.dim, &draw::ui(12, 400), DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS);
        }
    }
}

// ---- the panel ----

pub fn create(h: HWND) {
    segments(h, TAB, &[t!("Субтитры", "Subtitles", pt: "Legendas"), t!("Звук", "Sound", pt: "Áudio")]);
    list_box(h, WORDS, ROW, row);
    button(h, LOAD, "\u{E8E5}", KIND_FLAT);
    for (id, s) in [(AT_ZERO, "\u{E7A7}"), (EARLIER, "−"), (LATER, "+")] {
        button(h, id, s, KIND_FLAT);
    }
    button(h, AUTO, listen_label(None).as_str(), 0);
    segments(h, SIZE, &["P", "M", "G", "GG"]);
}

/// The lines under the list, from the bar up.
const LINES: [i32; 3] = [118, 80, 42];

pub fn lay(h: HWND, on: bool, side: i32, top: i32, bar: i32) {
    let (sound, late, on_now) = with(|s| (s.sound_tab, s.late != 0 || s.ratio != 1.0, s.on.clone()));
    let words = on && !sound;
    for i in [TAB, TAB + 1] {
        show_if(item(i), on);
    }
    show_if(item(WORDS), on);
    show_if(item(LOAD), words);
    // a low window keeps the list and lets the size go
    let sizes = words && bar - top >= px(300);
    let lower = if sizes { 0 } else { px(38) };
    for id in [EARLIER, LATER, AUTO] {
        show_if(item(id), words);
    }
    show_if(item(AT_ZERO), words && late);
    for i in 0..SIZES.len() {
        show_if(item(SIZE + i), sizes);
    }
    if !on {
        return;
    }
    let x = side + px(16);
    place_segments(h, TAB, 2, x, top + px(46));
    pick_segment(h, TAB, 2, sound as usize);
    place(item(LOAD), side + px(SIDE - 44), top + px(8), px(34), px(34));
    let foot = if sound { px(6) } else { px(LINES[0] + 8) - lower };
    place(item(WORDS), side + px(8), top + px(88), px(SIDE - 10), bar - foot - top - px(88));
    let y = |i: usize| bar - px(LINES[i]) + lower;
    place(item(LATER), x + px(SIDE - 32 - 34), y(0), px(34), px(32));
    place(item(EARLIER), x + px(SIDE - 32 - 134), y(0), px(34), px(32));
    place(item(AT_ZERO), x + px(SIDE - 32 - 170), y(0), px(34), px(32));
    place(item(AUTO), x, y(1), px(SIDE - 32), px(32));
    unsafe { EnableWindow(item(AUTO), !matches!(on_now, From::Off | From::Inside(_)) as i32) };
    if sizes {
        place_segments(h, SIZE, SIZES.len(), x + px(66), bar - px(LINES[2]));
        pick_segment(h, SIZE, SIZES.len(), with(|s| s.size));
    }
}

pub fn paint(dc: HDC, side: i32, top: i32, bar: i32) {
    let (p, f) = (style::pal(), draw::ui(13, 400));
    let at =
        |y: i32, high: i32| RECT { left: side + px(18), right: side + px(SIDE - 18), top: y, bottom: y + px(high) };
    let name = t!("Субтитры и звук", "Subtitles and sound", pt: "Legendas e áudio");
    draw::text(dc, name, at(top + px(8), 34), p.text, &draw::ui(14, 600), DT_LEFT | ONE);
    let (sound, late) = with(|s| (s.sound_tab, s.late));
    if sound {
        return;
    }
    let sizes = bar - top >= px(300);
    let y = |i: usize| bar - px(LINES[i]) + if sizes { 0 } else { px(38) };
    draw::text(dc, t!("Сдвиг", "Timing", pt: "Tempo"), at(y(0), 32), p.text, &f, DT_LEFT | ONE);
    let value = RECT { left: side + px(16 + SIDE - 32 - 100), right: side + px(16 + SIDE - 32 - 34), ..at(y(0), 32) };
    draw::text(dc, &seconds(late), value, if late == 0 { p.dim } else { p.text }, &f, DT_CENTER | ONE);
    if sizes {
        draw::text(dc, t!("Размер", "Size", pt: "Tamanho"), at(y(2), 34), p.text, &f, DT_LEFT | ONE);
    }
}

fn seconds(late: i64) -> String {
    let s = format!("{:+.1} s", late as f64 / TICKS as f64);
    let s = if s.starts_with("+0.0") || s.starts_with("-0.0") { "0.0 s".into() } else { s };
    if winrust_common::dot!() { s } else { s.replace('.', ",") }
}

/// After anything that the panel shows has changed.
fn show(h: HWND) {
    refill();
    if COLUMN.get() == Column::Words {
        layout(h);
    }
}

// ---- which one ----

/// Another file is given to the engine.
pub fn opened(h: HWND, p: &Path) {
    stop_listening();
    let web = address(p).is_some();
    if !web {
        // a drive that sleeps or lies in the network must not hold the window
        let (window, film) = (h as isize, p.to_path_buf());
        std::thread::spawn(move || {
            let there = subs::beside(&film);
            tell(window, News::Beside(film, there));
        });
    }
    with(|s| {
        s.texts.clear();
        s.sounds.clear();
        s.cues.clear();
        (s.on, s.kept, s.wait, s.looking) = (From::Off, None, None, !web);
        (s.asked, s.deaf) = (false, false);
        s.bad.clear();
        (s.ratio, s.late, s.decided) = (1.0, 0, false);
        s.open.clear();
        s.shut.clear();
        if s.film.as_deref() == Some(p) {
            s.texts.extend(s.offers.iter().cloned());
        } else {
            (s.asking, s.no_addon) = (false, false);
        }
    });
    show(h);
}

fn of_file(f: &Path, film: &Path) -> Text {
    let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let by = if f.parent() == film.parent() || f.starts_with(film.parent().unwrap_or(film)) {
        t!("рядом с фильмом", "beside the film", pt: "na pasta do filme")
    } else {
        t!("открыт вами", "opened by you", pt: "aberta por você")
    };
    Text::new(From::File(f.into()), subs::of_film(f, film).unwrap_or_default(), name, by)
}

/// What lies in the file is known now, or has become more.
fn found() {
    let Some(v) = player() else { return };
    let (sounds, inside) = (v.sounds(), v.texts());
    with(|s| {
        s.sounds = sounds;
        s.texts.retain(|t| !matches!(t.from, From::Inside(_)));
        let first = s.texts.iter().take_while(|t| matches!(t.from, From::File(_))).count();
        let by = t!("в самом видео", "in the video itself", pt: "dentro do vídeo");
        let n = inside.len();
        let own = inside.iter().enumerate().map(|(i, t)| {
            let lang = if subs::language(&t.lang).is_none() { subs::language(&t.name) } else { None };
            let name = match t.name.trim() {
                "" if n > 1 => tf!("Дорожка {}", "Track {}", pt: "Faixa {}", i + 1),
                "" => subs::language_name(&t.lang),
                name => name.into(),
            };
            Text::new(From::Inside(t.id), lang.unwrap_or(&t.lang), name, by)
        });
        let own: Vec<_> = own.collect();
        s.texts.splice(first..first, own);
    });
}

/// Windows has found another track.
pub fn more(h: HWND) {
    found();
    begin(h);
    show(h);
}

/// The file is ready. `again`: the same one, in a new engine.
pub fn loaded(h: HWND, again: bool) {
    let Some(v) = player() else { return };
    dolby::silent(); // that was the file before
    let (on, sound, size) = with(|s| (s.on.clone(), s.sounds.iter().find(|t| t.on).map(|t| t.id), s.size));
    v.subtitle_size(SIZES[size]);
    found();
    if again {
        if let Some(id) = sound {
            v.pick_sound(id);
        }
        v.pick_text(if let From::Inside(id) = on { Some(id) } else { None });
        found();
    } else {
        let id = with(|s| {
            let suits = |t: &Track| subs::suits(&t.lang, &s.want_sound);
            if s.want_sound.is_empty() || s.sounds.iter().any(|t| t.on && suits(t) == Some(0)) {
                return None;
            }
            let best = s.sounds.iter().filter_map(|t| Some((suits(t)?, t.id, t.on))).min()?;
            (!best.2).then_some(best.1)
        });
        if id.is_some_and(|id| v.pick_sound(id)) {
            found();
        }
        v.pick_text(None);
        begin(h);
    }
    show(h);
}

/// Chooses subtitles by itself, once, when the user has not.
fn begin(h: HWND) {
    let Some(film) = FILE.with_borrow(Clone::clone) else { return };
    let from = with(|s| {
        if s.decided || s.looking || s.on != From::Off || s.wait.is_some() || s.bad.len() >= TRIES {
            return None;
        }
        let heard = s.sounds.iter().find(|t| t.on).map(|t| t.lang.clone()).unwrap_or_default();
        choose(&s.texts, &film, &s.want, &heard, &s.bad).map(|i| s.texts[i].from.clone())
    });
    if let Some(f) = from {
        turn_on(h, f, false);
    }
}

/// `asked`: by the user, who is told when it fails.
fn turn_on(h: HWND, from: From, asked: bool) {
    with(|s| s.asked = asked);
    // as it was when it was switched off
    if let Some((from, cues, ratio, late)) = with(|s| s.kept.take_if(|k| k.0 == from)) {
        wear(from, cues);
        with(|s| (s.ratio, s.late) = (ratio, late));
        return show(h);
    }
    if matches!(from, From::Off | From::Inside(_)) {
        wear(from, vec![]);
        return show(h);
    }
    // the old ones stay until the new ones are there
    with(|s| s.wait = Some(from.clone()));
    match &from {
        From::File(p) => read(h, p.clone(), from.clone()),
        From::Cine(n) => {
            let line = format!("{}\n", json!({ "want": n }));
            if !with(|s| s.ask.as_ref().is_some_and(|a| a.send(line).is_ok())) {
                failed(&from, None);
            }
        }
        From::Off | From::Inside(_) => {}
    }
    show(h);
}

fn read(h: HWND, file: PathBuf, from: From) {
    let window = h as isize;
    std::thread::spawn(move || {
        let cues = read_text(&file).map(|t| subs::parse(&t)).unwrap_or_default();
        tell(window, News::Read(from, cues));
    });
}

/// What was waited for does not come. Only who asked for it hears of that.
fn failed(from: &From, why: Option<&str>) {
    let asked = with(|s| {
        s.wait = None;
        s.bad.push(from.clone());
        s.asked
    });
    if !asked {
        return;
    }
    let s = if matches!(from, From::File(_)) {
        t!("В файле нет субтитров", "No subtitles in that file", pt: "Não há legendas nesse arquivo")
    } else {
        t!("Эти субтитры не загрузились", "These subtitles did not load", pt: "Esta legenda não carregou")
    };
    note(&why.map_or(s.to_string(), |e| format!("{s}: {e}")));
}

fn wear(from: From, cues: Vec<Cue>) {
    stop_listening(); // that was for the old ones
    if let Some(v) = player() {
        v.pick_text(if let From::Inside(id) = from { Some(id) } else { None });
    }
    with(|s| {
        let old = (std::mem::replace(&mut s.on, from), std::mem::replace(&mut s.cues, cues), s.ratio, s.late);
        if s.on != From::Off {
            s.kept = None;
        } else if old.0 != From::Off {
            s.kept = Some(old);
        }
        (s.wait, s.ratio, s.late) = (None, 1.0, 0);
        if std::mem::take(&mut s.asked) {
            learn(s);
        }
    });
}

/// The user's choice, which later films follow.
fn decide(h: HWND, from: From) {
    with(|s| s.decided = true);
    turn_on(h, from, true);
}

/// Follows what the user has chosen, once it is there: what never came says nothing about them.
fn learn(s: &mut State) {
    if s.on == From::Off {
        s.want = "off".into();
    } else if let Some(l) = s.texts.iter().find(|t| t.from == s.on).and_then(|t| subs::language(&t.lang)) {
        s.want = l.into();
    } else if s.want == "off" {
        s.want.clear();
    }
}

/// A file the user opens or drops.
pub fn add(h: HWND, p: PathBuf) {
    let film = FILE.with_borrow(Clone::clone).unwrap_or_default();
    with(|s| {
        if !s.texts.iter().any(|t| t.from == From::File(p.clone())) {
            s.texts.insert(0, of_file(&p, &film));
        }
    });
    decide(h, From::File(p));
}

fn pick(h: HWND, i: usize) {
    match with(|s| s.rows.get(i).cloned()) {
        Some(Row::Off) => decide(h, From::Off),
        Some(Row::Text(i)) => {
            if let Some(f) = with(|s| s.texts.get(i).map(|t| t.from.clone()).filter(|f| s.wait.is_some() || *f != s.on))
            {
                decide(h, f);
            }
        }
        Some(Row::Lang(l, _, open)) => {
            with(|s| {
                let (to, from) = if open { (&mut s.shut, &mut s.open) } else { (&mut s.open, &mut s.shut) };
                from.remove(&l);
                to.insert(l);
            });
            refill();
        }
        Some(Row::Sound(i)) => sound(h, i),
        Some(Row::Hint(_)) | None => {}
    }
}

fn sound(h: HWND, i: usize) {
    let Some(t) = with(|s| s.sounds.get(i).cloned()) else { return };
    if player().is_some_and(|v| v.pick_sound(t.id)) {
        stop_listening(); // to the old one
        if let Some(l) = subs::language(&t.lang) {
            with(|s| s.want_sound = l.into());
        }
        dolby::silent(); // that was the old one
        with(|s| s.deaf = false);
        let (one, two) = sound_name(&t);
        note(&if two.is_empty() { one } else { format!("{one}  ·  {two}") });
    }
    found();
    show(h);
}

/// The key goes round the sound tracks.
pub fn next_sound(h: HWND) {
    found();
    let (n, on) = with(|s| (s.sounds.len(), s.sounds.iter().position(|t| t.on)));
    if n < 2 {
        return note(t!("Дорожка одна", "Only one sound track", pt: "Só há uma faixa de áudio"));
    }
    sound(h, on.map_or(0, |i| (i + 1) % n));
}

fn switch(h: HWND) {
    let (on, to) = with(|s| (s.on != From::Off, s.kept.as_ref().map(|k| k.0.clone())));
    if on {
        // only for now: the next film has them again
        with(|s| s.decided = true);
        turn_on(h, From::Off, false);
        return note(t!("Субтитры выключены", "Subtitles off", pt: "Legenda desligada"));
    }
    let to = to.or_else(|| {
        let film = FILE.with_borrow(Clone::clone).unwrap_or_default();
        with(|s| {
            let want = if s.want == "off" { "" } else { &s.want };
            // those that failed only when there is nothing else
            let i = choose(&s.texts, &film, want, "", &s.bad);
            let i = i.or_else(|| s.texts.iter().position(|t| !s.bad.contains(&t.from))).unwrap_or(0);
            s.texts.get(i).map(|t| t.from.clone())
        })
    });
    match to {
        Some(f) => {
            note(t!("Субтитры включены", "Subtitles on", pt: "Legenda ligada"));
            decide(h, f);
        }
        None => note(t!("Субтитров нет", "There are no subtitles", pt: "Não há legendas")),
    }
}

// ---- what is said when ----

pub fn line(v: &Video, at: i64) -> String {
    // not over the black before the first picture
    if at > TICKS && dolby::silent() && !with(|s| std::mem::replace(&mut s.deaf, true)) {
        note(t!(
            "Звук DTS здесь не воспроизводится: выберите другую дорожку",
            "DTS sound cannot be played here: choose another track",
            pt: "O som DTS não toca aqui: escolha outra faixa de áudio"
        ));
    }
    with(|s| match s.on {
        From::Off => String::new(),
        From::Inside(_) => v.said_at(at - s.late),
        _ => subs::line_at(&s.cues, subs::back(at, s.ratio, s.late)),
    })
}

fn shift(h: HWND, by: i64) {
    let done = with(|s| {
        if s.on == From::Off {
            return None;
        }
        let to = s.late + by;
        // the engine tells these only when their time has come
        if to < 0 && matches!(s.on, From::Inside(_)) {
            return Some(false);
        }
        s.late = to;
        Some(true)
    });
    match done {
        None => return note(t!("Субтитры выключены", "Subtitles are off", pt: "A legenda está desligada")),
        Some(false) => {
            return note(t!(
                "Субтитры внутри видео можно только задержать",
                "Subtitles inside the video can only be delayed",
                pt: "Legenda de dentro do vídeo só dá para atrasar"
            ));
        }
        Some(true) => {}
    }
    let s = seconds(with(|s| s.late));
    note(&tf!("Субтитры {s}", "Subtitles {s}", pt: "Legenda {s}"));
    if COLUMN.get() == Column::Words {
        layout(h);
    }
}

fn listen_label(percent: Option<isize>) -> String {
    match percent {
        None => {
            t!("\u{E895}Подогнать по звуку", "\u{E895}Match to the sound", pt: "\u{E895}Sincronizar com o som").into()
        }
        Some(n) => tf!("Слушаю… {n} %  ·  отменить", "Listening… {n}%  ·  cancel", pt: "Ouvindo… {n}%  ·  cancelar"),
    }
}

pub fn stop_listening() {
    if let Some(e) = EAR.take() {
        e.stop.store(true, Relaxed);
        set_text(item(AUTO), &listen_label(None));
    }
}

fn listen(h: HWND) {
    if EAR.with_borrow(Option::is_some) {
        return stop_listening();
    }
    let cues = with(|s| s.cues.clone());
    let Some(film) = FILE.with_borrow(Clone::clone).filter(|_| READY.get()) else { return };
    if cues.is_empty() {
        return note(if matches!(with(|s| s.on.clone()), From::Inside(_)) {
            t!(
                "Субтитры внутри видео уже подогнаны",
                "Subtitles inside the video are timed already",
                pt: "A legenda de dentro do vídeo já vem no tempo dele"
            )
        } else {
            t!("Сначала выберите субтитры", "Choose subtitles first", pt: "Escolha uma legenda primeiro")
        });
    }
    if EARS.load(Relaxed) >= 2 {
        return note(t!("Подождите немного", "Wait a moment", pt: "Aguarde um instante"));
    }
    let (track, turn) = (with(|s| s.sounds.iter().position(|t| t.on).unwrap_or(0)), TURN.fetch_add(1, Relaxed) + 1);
    let (at, long) = TIMES.get();
    // a torrent: only what lies around the picture is there
    let near = address(&film).is_some_and(|a| a.starts_with("http://127.0.0.1:")).then_some(at);
    let stop = Arc::new(AtomicBool::new(false));
    EAR.set(Some(Ear { stop: stop.clone(), turn, percent: 0 }));
    set_text(item(AUTO), &listen_label(Some(0)));
    let window = h as isize;
    EARS.fetch_add(1, Relaxed);
    std::thread::spawn(move || unsafe {
        let tell = |n: isize| PostMessageW(window as HWND, HEARD, turn as usize, n);
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut found = None;
        if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_ok() {
            let film = sync::Film { path: &film, track, long, near };
            found = sync::find(&film, &cues, &stop, |k| {
                tell((k * 100.0) as isize);
            });
            let _ = MFShutdown();
        }
        if !stop.load(Relaxed) {
            *FOUND.lock().unwrap_or_else(|e| e.into_inner()) = Some((turn, found));
            tell(-1);
        }
        EARS.fetch_sub(1, Relaxed);
    });
}

pub fn heard(h: HWND, turn: isize, percent: isize) {
    let ours = EAR.with_borrow_mut(|e| {
        let e = e.as_mut().filter(|e| e.turn == turn)?;
        Some(std::mem::replace(&mut e.percent, percent) != percent)
    });
    let Some(new) = ours else { return };
    if percent >= 0 {
        if new {
            set_text(item(AUTO), &listen_label(Some(percent)));
        }
        return;
    }
    stop_listening();
    let found = FOUND.lock().unwrap_or_else(|e| e.into_inner()).take();
    match found.filter(|f| f.0 == turn).and_then(|f| f.1) {
        Some(m) => {
            with(|s| (s.ratio, s.late) = (m.ratio, m.late));
            let s = seconds(m.late);
            note(&tf!("Субтитры подогнаны: {s}", "Subtitles matched: {s}", pt: "Legenda sincronizada: {s}"));
            show(h);
        }
        None => note(t!(
            "Нет уверенности, ничего не изменено: возможно, субтитры от другой версии",
            "Not sure, nothing was changed: these may be for another version",
            pt: "Sem certeza, nada mudou: a legenda pode ser de outra versão"
        )),
    }
}

// ---- cine.exe ----

/// What it says comes over the standard input, and it is asked over the output.
pub fn hear_cine(h: HWND, film: &Path) {
    let (ask, asked) = mpsc::channel::<String>();
    with(|s| (s.ask, s.film, s.asking) = (Some(ask), Some(film.into()), true));
    std::thread::spawn(move || {
        let mut to = std::io::stdout();
        for l in asked {
            if to.write_all(l.as_bytes()).and_then(|()| to.flush()).is_err() {
                return;
            }
        }
    });
    let window = h as isize;
    std::thread::spawn(move || {
        for l in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str(&l) {
                tell(window, News::Cine(v));
            }
        }
        tell(window, News::Cine(json!({ "gone": true })));
    });
}

/// Cine keeps how far each has come. `last`: this program ends, and no thread would get to it any more.
pub fn tell_place(at: i64, of: i64, last: bool) {
    let line = format!("{}\n", json!({ "at": at, "of": of }));
    if !last {
        with(|s| s.ask.as_ref().map(|a| a.send(line)));
    } else if with(|s| s.ask.is_some()) {
        let mut to = std::io::stdout().lock();
        let _ = to.write_all(line.as_bytes()).and_then(|()| to.flush());
    }
}

pub fn told(h: HWND) {
    if waiting() {
        return; // `ready` comes back: what is told is about a film that is not open yet
    }
    let news = std::mem::take(&mut *INBOX.lock().unwrap_or_else(|e| e.into_inner()));
    let film = FILE.with_borrow(Clone::clone);
    let name = film.as_deref().map(name_of).unwrap_or_default();
    for one in news {
        match one {
            News::Cine(v) => cine_said(h, &v, film.as_deref(), &name),
            News::Beside(of, there) => with(|s| {
                if film.as_ref() == Some(&of) {
                    s.looking = false;
                    lie_beside(s, &there, &of);
                }
            }),
            // of one that is not waited for any more
            News::Read(from, _) if with(|s| s.wait.as_ref() != Some(&from)) => {}
            News::Read(from, cues) if cues.is_empty() => failed(&from, None),
            News::Read(from, cues) => wear(from, cues),
        }
    }
    if READY.get() {
        begin(h);
    }
    show(h);
}

/// The files with the film, before all others but those the user has opened meanwhile.
fn lie_beside(s: &mut State, there: &[PathBuf], film: &Path) {
    let new: Vec<_> = there.iter().map(|f| of_file(f, film)).collect();
    let new: Vec<_> = new.into_iter().filter(|n| s.texts.iter().all(|t| t.from != n.from)).collect();
    let first = s.texts.iter().take_while(|t| matches!(t.from, From::File(_))).count();
    s.texts.splice(first..first, new);
}

fn cine_said(h: HWND, v: &Value, film: Option<&Path>, name: &str) {
    let ours = with(|s| film == s.film.as_deref());
    if let Some(all) = v["subs"].as_array() {
        return with(|s| offered(s, all, name, ours));
    }
    if let Some(n) = v["id"].as_u64() {
        let from = From::Cine(n);
        if with(|s| s.wait.as_ref() == Some(&from)) {
            match v["file"].as_str() {
                Some(f) => read(h, f.into(), from),
                None => failed(&from, v["error"].as_str()),
            }
        }
        return;
    }
    let gone = v["gone"] == true;
    let lost = with(|s| {
        s.asking = false;
        s.no_addon = ours && v["addons"] == false;
        if !gone {
            return None;
        }
        // nobody is there to fetch the others
        s.ask = None;
        s.offers.clear();
        let had = s.kept.as_ref().map(|k| k.0.clone());
        s.texts.retain(|t| !matches!(t.from, From::Cine(_)) || t.from == s.on || had.as_ref() == Some(&t.from));
        s.wait.clone().filter(|w| matches!(w, From::Cine(_)))
    });
    if let Some(w) = lost {
        failed(&w, None);
    }
}

fn offered(s: &mut State, all: &[Value], film: &str, now: bool) {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let mut new: Vec<Text> = Vec::new();
    for v in all.iter().take(MOST.saturating_sub(s.offers.len())) {
        let Some(id) = v["id"].as_u64() else { continue };
        let (name, mut lang, mut by) = (text(&v["name"]), text(&v["lang"]), text(&v["from"]));
        if lang.is_empty() {
            lang = subs::named(Path::new(&name)).unwrap_or_default().into();
        }
        if by.is_empty() {
            by = t!("вместе с видео", "comes with the video", pt: "veio com o vídeo").into();
        }
        let name =
            if name.is_empty() { tf!("Вариант {}", "Version {}", pt: "Versão {}", id + 1) } else { name };
        new.push(Text::new(From::Cine(id), &lang, name, &by));
    }
    // those made for this very file first
    new.sort_by_cached_key(|t| std::cmp::Reverse(alike(&t.name, film)));
    if now {
        s.texts.extend(new.iter().cloned());
    }
    s.offers.extend(new);
}

// ---- the rest ----

/// Whether it was one of ours.
pub fn command(h: HWND, id: usize, code: u32) -> bool {
    match id {
        WORDS => {
            if code == LBN_SELCHANGE && !WALK.get() {
                pick(h, send(item(WORDS), LB_GETCURSEL, 0, 0).max(0) as usize);
            }
        }
        PICK => {
            let on = unsafe { GetFocus() };
            if on == item(WORDS) {
                pick(h, send(on, LB_GETCURSEL, 0, 0).max(0) as usize);
            }
        }
        LOAD => {
            if let Some(p) = open_file(h, "*.srt, *.vtt, *.ass, *.ssa|*.srt;*.vtt;*.ass;*.ssa;*.sub|*.*|*.*|") {
                add(h, p);
            }
        }
        OFF => decide(h, From::Off),
        SWITCH => switch(h),
        EARLIER | LATER => {
            let by = if unsafe { GetKeyState(VK_SHIFT as i32) } < 0 { TICKS } else { TICKS / 10 };
            shift(h, if id == LATER { by } else { -by });
        }
        AT_ZERO => {
            with(|s| (s.ratio, s.late) = (1.0, 0));
            show(h);
        }
        AUTO => listen(h),
        TAB | 84 => {
            with(|s| s.sound_tab = id != TAB);
            if READY.get() {
                found();
            }
            send(item(WORDS), LB_SETCURSEL, usize::MAX, 0);
            show(h);
        }
        _ if (SIZE..SIZE + SIZES.len()).contains(&id) => {
            with(|s| s.size = id - SIZE);
            pick_segment(h, SIZE, SIZES.len(), id - SIZE);
            if let Some(v) = player() {
                v.subtitle_size(SIZES[id - SIZE]);
            }
        }
        _ => return false,
    }
    true
}

/// An arrow key, when the list has the focus.
pub fn walk(key: usize) -> bool {
    let l = item(WORDS);
    if unsafe { GetFocus() } != l {
        return false;
    }
    WALK.set(true);
    send(l, WM_KEYDOWN, key, 0);
    WALK.set(false);
    true
}

pub fn settings() -> String {
    with(|s| format!("subsize={}\nsubs={}\nsound={}\n", s.size, s.want, s.want_sound))
}

pub fn load_settings(text: &str) {
    let get = |name: &str| text.lines().filter_map(|l| l.split_once('=')).find(|x| x.0 == name).map_or("", |x| x.1);
    let lang = |s: &str| subs::language(s).unwrap_or_default().to_string();
    with(|s| {
        s.size = get("subsize").parse().unwrap_or(1).min(SIZES.len() - 1);
        s.want = if get("subs") == "off" { "off".into() } else { lang(get("subs")) };
        s.want_sound = lang(get("sound"));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(from: From, lang: &str) -> Text {
        Text::new(from, lang, "n".into(), "")
    }

    #[test]
    fn subtitles_are_chosen_for_the_user() {
        let film = Path::new(r"C:\f\Um.mkv");
        let own = text(From::File(r"C:\f\Um.srt".into()), "");
        let all = [
            text(From::Cine(0), "eng"),
            text(From::Cine(1), "por"),
            text(From::Inside(3), "pt-BR"),
            text(From::Cine(2), "pob"),
        ];
        assert_eq!(choose(&all, film, "pb", "en", &[]), Some(2));
        assert_eq!(choose(&all[..2], film, "pb", "en", &[]), Some(1));
        assert_eq!(choose(&all, film, "off", "en", &[]), None);
        // the sound is understood
        assert_eq!(choose(&all, film, "en", "eng", &[]), None);
        assert_eq!(choose(&all, film, "ja", "en", &[]), None);
        let with_own = [all[2].clone(), own];
        assert_eq!(
            (choose(&with_own, film, "pb", "en", &[]), choose(&with_own, film, "pb", "pt", &[])),
            (Some(1), Some(1))
        );
    }

    #[test]
    fn languages_fold() {
        let mut s = State { want: "pb".into(), ..Default::default() };
        s.texts = (0..12).map(|i| text(From::Cine(i), if i % 3 == 0 { "eng" } else { "pob" })).collect();
        let rows = arranged(&s);
        assert_eq!((&rows[0], &rows[1]), (&Row::Off, &Row::Lang("pb".into(), 8, true)));
        assert_eq!((rows.len(), &rows[10]), (11, &Row::Lang("en".into(), 4, false)));
        s.open.insert("en".into());
        s.shut.insert("pb".into());
        assert_eq!(arranged(&s).len(), 7);
        s.texts.truncate(3);
        s.open.clear();
        s.shut.clear();
        assert_eq!(arranged(&s).len(), 6);
    }

    #[test]
    fn the_release_that_fits_comes_first() {
        let mut s = State::default();
        let all = [json!({"id":0,"lang":"pob","name":"Um.DVDRip"}), json!({"id":1,"lang":"pob","name":"Um.1080p.WEB"})];
        offered(&mut s, &all, "Um.1080p.WEB.mkv", true);
        assert_eq!(s.texts[0].from, From::Cine(1));
        assert_eq!((s.offers.len(), alike("a.b", "a-b")), (2, 0));
        assert_eq!(seconds(-12 * TICKS / 10), "-1,2 s");
        assert_eq!(seconds(-1), "0,0 s");
        let fits = |s: &str| s.chars().count() <= 6;
        assert_eq!((tail("Umé.WEB", fits).as_str(), tail("Umé", fits).as_str()), ("…é.WEB", "Umé"));
    }

    #[test]
    fn what_fails_is_not_asked_for_again() {
        let film = Path::new(r"C:\f\Um.mkv");
        let all = [text(From::Cine(0), "pob"), text(From::Cine(1), "pob")];
        assert_eq!(choose(&all, film, "pb", "en", &[From::Cine(0)]), Some(1));
        assert_eq!(choose(&all, film, "pb", "en", &[From::Cine(0), From::Cine(1)]), None);
        let none = std::ptr::null_mut();
        with(|s| (s.wait, s.texts) = (Some(From::Cine(1)), all.to_vec()));
        // of another one
        cine_said(none, &json!({"id": 0, "error": "x"}), None, "");
        assert!(with(|s| s.bad.is_empty() && s.wait.is_some()));
        cine_said(none, &json!({"id": 1, "error": "x"}), None, "");
        assert!(with(|s| s.bad == [From::Cine(1)] && s.wait.is_none()));
    }

    #[test]
    fn switched_off_subtitles_keep_their_place_when_cine_is_gone() {
        let none = std::ptr::null_mut();
        let cues = vec![(0, TICKS, "a".to_string())];
        with(|s| s.texts = (0..3).map(|i| text(From::Cine(i), "pob")).collect());
        with(|s| (s.asked, s.wait) = (true, Some(From::Cine(0))));
        failed(&From::Cine(0), None);
        assert_eq!(with(|s| s.want.clone()), ""); // nothing learned from what never came
        with(|s| s.asked = true);
        wear(From::Cine(1), cues.clone());
        assert_eq!(with(|s| s.want.clone()), "pb");
        with(|s| s.late = 5);
        wear(From::Off, vec![]);
        with(|s| s.wait = Some(From::Cine(2)));
        cine_said(none, &json!({"gone": true}), None, "");
        with(|s| {
            assert!(s.wait.is_none() && s.texts.len() == 1);
            assert_eq!(s.kept, Some((From::Cine(1), cues, 1.0, 5)));
        });
    }

    #[test]
    fn files_beside_the_film_come_once() {
        let film = Path::new(r"C:\f\Um.mkv");
        let mut s = State::default();
        s.texts = vec![of_file(Path::new(r"C:\f\Um.srt"), film), text(From::Inside(1), "en")];
        lie_beside(&mut s, &[r"C:\f\Um.srt".into(), r"C:\f\Um.en.srt".into()], film);
        assert_eq!(s.texts.len(), 3);
        assert!(s.texts[1].from == From::File(r"C:\f\Um.en.srt".into()) && s.texts[1].key == "en");
    }
}
