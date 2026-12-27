//! Audio and video through `video` (Windows' media engine, so whatever codecs Windows has). The playlist is the file's
//! folder, or what was dropped / loaded from .m3u. The column at the side holds the playlist, the filters of the picture
//! or the subtitles and sound tracks (`tracks`). Over a film it and the bar are glass (`glass`): they come with the mouse and
//! leave soon after it.
use crate::{
    draw::{self, ONE},
    gui::*,
    slider, theme,
    video::{self, Look, Video, Vsr},
};
use std::cell::{Cell, RefCell};
use std::path::{Component, Path, PathBuf, Prefix};
use std::rc::Rc;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering::Relaxed},
};
mod glass;
mod tracks;

use windows::{
    Win32::{
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree},
        UI::Shell::{
            FOLDERID_Pictures, KF_FLAG_DEFAULT,
            PropertiesSystem::{GPS_BESTEFFORT, IPropertyStore, SHGetPropertyStoreFromParsingName},
            SHGetKnownFolderPath,
        },
    },
    core::{GUID, PCWSTR},
};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryFileW, HDROP, SetWindowSubclass,
};
use winrust_common::{motion, style, t, tf};

const EXTS: [&str; 16] =
    ["mp3", "wav", "wma", "m4a", "aac", "flac", "ogg", "opus", "mp4", "m4v", "mkv", "avi", "wmv", "mov", "webm", "3gp"];
const FILTER: &str =
    "Media|*.mp3;*.wav;*.wma;*.m4a;*.aac;*.flac;*.ogg;*.opus;*.mp4;*.m4v;*.mkv;*.avi;*.wmv;*.mov;*.webm;*.3gp|*.*|*.*|";
const TICKS: i64 = 10_000_000; // times are in 100 ns

thread_local! {
    static VIDEO: RefCell<Option<Rc<Video>>> = const { RefCell::new(None) };
    static FILE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static CTL: Cell<[isize; 3]> = const { Cell::new([0; 3]) }; // video, seek, volume
    static TIMES: Cell<(i64, i64)> = const { Cell::new((0, 0)) }; // position and length
    static LENGTHS: RefCell<Vec<i64>> = const { RefCell::new(Vec::new()) }; // of the files in LIST, 0 = not known
    static DRAG: Cell<bool> = const { Cell::new(false) };
    static LIST: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    static RATE: Cell<usize> = const { Cell::new(2) }; // in RATES
    static MUTED: Cell<bool> = const { Cell::new(false) };
    static REPEAT: Cell<Repeat> = const { Cell::new(Repeat::List) };
    static ON_TOP: Cell<bool> = const { Cell::new(false) };
    static COLUMN: Cell<Column> = const { Cell::new(Column::List) };
    static LOOK: Cell<Look> = const { Cell::new(Look { vsr: Vsr::Off, frames: 1, tune: [0.0; video::TUNES] }) };
    static FULL: Cell<Option<RECT>> = const { Cell::new(None) }; // the window to come back to
    static AWAKE: Cell<bool> = const { Cell::new(false) }; // the bar shows over the film or the full screen
    static BAR_AT: Cell<motion::Slide> = const { Cell::new(motion::Slide::NEW) }; // how much of the bar is out, 0..1
    static SIDE_AT: Cell<motion::Slide> = const { Cell::new(motion::Slide::NEW) }; // ... and of the column
    static PLACES: Cell<Places> = const { Cell::new(Places { bar: 0, side: 0, top: 0, foot: 0 }) };
    static REST: Cell<Column> = const { Cell::new(Column::List) }; // the column to come back to after a film
    static ENHANCED: Cell<bool> = const { Cell::new(false) }; // the driver took the wish for super resolution
    static MOVED: Cell<u64> = const { Cell::new(0) }; // when the pointer last moved
    static AWAY: Cell<u64> = const { Cell::new(0) }; // when it left the window, 0 = it is here
    static MOUSE: Cell<(i32, i32)> = const { Cell::new((0, 0)) }; // where the pointer last was, on the screen
    static JUMP: Cell<Option<i64>> = const { Cell::new(None) }; // where the arrows lead, not gone to yet
    static CLICKED: Cell<bool> = const { Cell::new(false) }; // a click that may still become a double one
    static BUSY: Cell<bool> = const { Cell::new(false) }; // the screen is asked to stay on
    static READY: Cell<bool> = const { Cell::new(false) }; // a file is open; a live stream is so without a length
    static LOADING: Cell<bool> = const { Cell::new(false) }; // the engine still answers for the file before
    static BACK_TO: Cell<Option<(f64, bool)>> = const { Cell::new(None) }; // after the device was lost: where, and paused
    static LOSSES: Cell<(u32, u64)> = const { Cell::new((0, 0)) }; // how many close together, when the last
    static WAITING: RefCell<Option<PathBuf>> = const { RefCell::new(None) }; // to be opened when the engine is there
    static BROKEN: RefCell<Option<String>> = const { RefCell::new(None) }; // why there is no engine and will be none
    static MAKER: RefCell<Option<std::thread::JoinHandle<()>>> = const { RefCell::new(None) }; // of MADE
    static KEPT: Cell<u64> = const { Cell::new(0) }; // when the place was last written down
    static WOKEN: Cell<u64> = const { Cell::new(0) }; // when the bar was last called for
    static MENU: Cell<isize> = const { Cell::new(0) };
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Column {
    Hidden,
    List,
    Filters,
    /// Subtitles and sound.
    Words,
}

/// As laid out: the bar's top, the column's left, top and end.
#[derive(Clone, Copy)]
struct Places {
    bar: i32,
    side: i32,
    top: i32,
    foot: i32,
}

/// What comes after the end of a file.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Repeat {
    List,
    One,
    Stop,
    Shuffle,
}
const REPEATS: [Repeat; 4] = [Repeat::List, Repeat::One, Repeat::Stop, Repeat::Shuffle];

const RATES: [f32; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
const PLAYLIST: usize = 9;
const SEEK: usize = 11;
const VOLUME: usize = 12;
const SPEED: usize = 13;
const CC: usize = 14;
const ADD: usize = 15;
const MORE: usize = 16;
const SCREEN: usize = 17;
const MUTE: usize = 18;
/// Stands where the picture would when there is only sound.
const DISC: usize = 19;
const FILTERS: usize = 26;
const SHOT: usize = 27;
const AFTER: usize = 28;
const TOP: usize = 29;
const TRACK: usize = 36;
const EARLIER: usize = 37;
const LATER: usize = 38;
// the arrows
const BACK: usize = 40;
const FORTH: usize = 41;
const LOUDER: usize = 42;
const QUIETER: usize = 43;
const FASTER: usize = 44;
const SLOWER: usize = 45;
const START: usize = 46;
const FRAME_ON: usize = 47;
const FRAME_BACK: usize = 48;
const KEYS: usize = 49;
const ADDRESS: usize = 50;
const RESET: usize = 59;
const VSR: usize = 51; // as in Vsr::ALL
const FRAMES: usize = 62; // as in FRAME_CHOICES
const TUNE: usize = 70; // the sliders, as in Look::tune
/// 100 + n: to n tenths of the file.
const TENTHS: usize = 100;
const FRAME_CHOICES: [u8; 5] = [1, 2, 3, 4, video::EVERY];
/// What the full screen without a film hides while the mouse rests.
const BAR_ITEMS: [usize; 11] = [SEEK, 3, 4, 5, 6, VOLUME, SPEED, CC, FILTERS, SCREEN, MUTE];
const SIDE: i32 = 280;
const BAR: i32 = 92;
const LENGTH: u32 = WM_APP + 1;
/// The engine can be made, or not (lp: the error).
const BASE: u32 = WM_APP + 5;
/// How far an arrow goes: in the file (with Shift), and on the volume slider.
const JUMP_BY: i64 = 30 * TICKS;
const JUMP_LITTLE: i64 = 5 * TICKS;
/// The slider's middle is 100 %, its end 200 %: this is 5 %.
const VOLUME_BY: i32 = slider::FULL / 40;
// timers
const TICK: usize = 1;
const SLEEP: usize = 2; // hides the bar
const LAND: usize = 3; // the arrows have stopped
const SLIDE: usize = 4; // the bar or the column is on its way
const CLICK: usize = 5; // it stayed a single click
const GLASS: usize = 6; // the panels over the film have changed
/// How long the bar stays after the last move; under the pointer or with a column open, longer.
const SLEEP_MS: u32 = 1600;
const LINGER_MS: u32 = 3500;
/// ... and after the pointer has left the window.
const AWAY_MS: u64 = 350;
const LAND_MS: u32 = 120;
const CLICK_MS: u32 = 250;
// WM_APPCOMMAND, from winuser.h
const APPCOMMAND_MEDIA_NEXTTRACK: u32 = 11;
const APPCOMMAND_MEDIA_PREVIOUSTRACK: u32 = 12;
const APPCOMMAND_MEDIA_STOP: u32 = 13;
const APPCOMMAND_MEDIA_PLAY_PAUSE: u32 = 14;
const APPCOMMAND_MEDIA_PLAY: u32 = 46;
const APPCOMMAND_MEDIA_PAUSE: u32 = 47;
/// What the thread that began with the window has made for `ready`.
static MADE: Mutex<Option<windows::core::Result<video::Base>>> = Mutex::new(None);
/// Counts the lists: a reader of an older one stops.
static LISTS: AtomicUsize = AtomicUsize::new(0);

/// A film may also stand at an address of the web; it travels through the player as a path all the same.
pub fn address(p: &Path) -> Option<&str> {
    let s = p.to_str()?;
    let web = |scheme: &str| s.get(..scheme.len()).is_some_and(|x| x.eq_ignore_ascii_case(scheme));
    (web("http://") || web("https://")).then_some(s)
}

/// What the list and the title call it.
fn name_of(p: &Path) -> String {
    let Some(a) = address(p) else { return p.file_name().unwrap_or_default().to_string_lossy().into_owned() };
    let rest = a.split_once("://").map_or(a, |x| x.1);
    let rest = rest.split(['?', '#']).next().unwrap_or(rest).trim_end_matches('/');
    let host = rest.split('/').next().unwrap_or(rest);
    let host = host.rsplit('@').next().unwrap_or(host); // never a password on the screen
    match rest.rsplit_once('/') {
        // anything else may be a key, and this is shown and put into file names
        Some((_, last)) if is_named(Path::new(last)) => decoded(last),
        _ => host.to_string(),
    }
}

fn is_named(p: &Path) -> bool {
    p.extension().is_some_and(|e| EXTS.iter().chain(&["m3u8", "ts"]).any(|x| e.eq_ignore_ascii_case(x)))
}

/// `name_of` without the ending, as part of a file's name.
fn stem(p: &Path) -> String {
    let name = name_of(p);
    let name = name.rsplit_once('.').map_or(name.as_str(), |(n, _)| n);
    name.chars().filter(|c| !r#"<>:"/\|?*"#.contains(*c)).take(120).collect()
}

/// `%20` and the like in an address.
fn decoded(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        let hex = |n: usize| b.get(n).and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(x), Some(y)) => {
                out.push((x * 16 + y) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).chars().filter(|c| !c.is_control()).collect()
}

/// The full path of a file, or the address as it is.
fn whole(p: &Path) -> Option<PathBuf> {
    if address(p).is_some() { Some(p.into()) } else { std::path::absolute(p).ok() }
}

/// The entries of an .m3u list; relative ones start at the list's folder. One on another computer is left out, unless the
/// list is there too: only looking at it would send the user's login to that server.
/// Addresses of the web stay as they are.
pub fn m3u(text: &str, dir: &Path) -> Vec<PathBuf> {
    // the pieces of one film, not a list of films
    let pieces = text.contains("#EXT-X-");
    text.lines()
        .filter(|_| !pieces)
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter(|l| address(Path::new(l)).is_some() || !l.contains("://") && !l.contains('?'))
        .map(|l| if address(Path::new(l)).is_some() { l.into() } else { dir.join(l) })
        .filter(|f| match root(f) {
            _ if address(f).is_some() => true,
            None | Some(Prefix::Disk(_)) => true,
            there => there == root(dir),
        })
        .collect()
}

fn root(p: &Path) -> Option<Prefix<'_>> {
    match p.components().next() {
        Some(Component::Prefix(x)) => Some(x.kind()),
        _ => None,
    }
}

fn ctl_h(i: usize) -> HWND {
    CTL.get()[i] as HWND
}

fn player() -> Option<Rc<Video>> {
    VIDEO.with_borrow(Clone::clone) // its calls may pump messages: never under the borrow
}

fn note(s: &str) {
    if let Some(v) = player() {
        v.note(s);
    }
}

/// Something the window itself draws has changed.
fn refresh(h: HWND) {
    redraw(h);
    glass::ground(h, true);
}

/// 1 = as loud as the file is.
fn volume() -> f32 {
    volume_at(slider::get(ctl_h(2)))
}

fn volume_at(at: i32) -> f32 {
    // the middle holds, as with the filters
    let at = if (at - slider::FULL / 2).abs() < slider::FULL / 64 { slider::FULL / 2 } else { at };
    at as f32 * 2.0 / slider::FULL as f32
}

fn percent(v: f32) -> i32 {
    (v * 100.0).round() as i32
}

fn open(h: HWND, p: PathBuf) {
    let Some(p) = whole(&p) else { return };
    let Some(v) = player() else { return wait(h, p) };
    remember_place(false, false);
    v.rate(RATES[RATE.get()] as f64);
    v.volume(volume() as f64, MUTED.get());
    v.open(&p);
    if !LIST.with_borrow(|l| l.contains(&p)) {
        set_list(if address(&p).is_some() { vec![p.clone()] } else { folder_of(&p) });
    }
    let at = LIST.with_borrow(|l| l.iter().position(|f| f == &p));
    send(item(PLAYLIST), LB_SETCURSEL, at.unwrap_or(usize::MAX), 0);
    set_text(h, &name_of(&p));
    JUMP.set(None);
    if address(&p).is_some() {
        show_time(h, 0, 0);
        slider::set(ctl_h(1), 0);
        set_text(h, &format!("{} {}", t!("Загрузка…", "Loading…", pt: "Carregando…"), name_of(&p)));
    }
    TIMES.set((0, 0));
    READY.set(false);
    LOADING.set(true);
    BACK_TO.set(None);
    FILE.set(Some(p.clone()));
    tracks::opened(h, &p);
    redraw(item(PLAYLIST));
}

fn waiting() -> bool {
    WAITING.with_borrow(Option::is_some)
}

fn wait(h: HWND, p: PathBuf) {
    if let Some(why) = BROKEN.with_borrow(Clone::clone) {
        return info(h, &why);
    }
    set_text(h, &name_of(&p));
    WAITING.set(Some(p));
}

/// An address says in the title that it is loading, until it plays or fails.
fn titled(h: HWND) {
    if let Some(name) = FILE.with_borrow(|f| f.as_deref().filter(|f| address(f).is_some()).map(name_of)) {
        set_text(h, &name);
    }
}

fn step(h: HWND, by: isize) {
    let Some(cur) = FILE.with_borrow(Clone::clone) else { return };
    let files = LIST.with_borrow(Clone::clone);
    let next = if REPEAT.get() == Repeat::Shuffle && by > 0 {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        other(&files, &cur, now.map_or(0, |d| d.subsec_nanos() as usize / 100))
    } else {
        neighbour(&files, &cur, by)
    };
    if let Some(p) = next {
        open(h, p);
    }
}

/// Any file but `cur`, by a number taken at random.
fn other(files: &[PathBuf], cur: &Path, random: usize) -> Option<PathBuf> {
    let rest: Vec<&PathBuf> = files.iter().filter(|f| *f != cur).collect();
    if rest.is_empty() { files.first().cloned() } else { Some(rest[random % rest.len()].clone()) }
}

fn item(id: usize) -> HWND {
    unsafe { GetDlgItem(GetParent(ctl_h(0)), id as i32) }
}

// ---- what is kept between runs ----

fn kept(name: &str) -> String {
    winrust_common::shared_file(name).and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default()
}

fn keep(name: &str, body: &str) {
    if let Some(f) = winrust_common::shared_file(name) {
        let _ = f.parent().map(std::fs::create_dir_all);
        let _ = crate::notepad::write_atomic(&f, body.as_bytes());
    }
}

const PLACES_FILE: &str = "player-places.txt";
const SETTINGS_FILE: &str = "player.txt";

/// `seconds<TAB>path` of the files left in the middle, the latest first. `at` = None: seen to the end.
fn with_place(text: &str, file: &str, at: Option<i64>) -> String {
    let new = at.map(|s| format!("{s}\t{file}"));
    let old = text.lines().filter(|l| l.split_once('\t').is_some_and(|(_, f)| f != file)).map(str::to_string);
    new.into_iter().chain(old).take(200).map(|l| l + "\n").collect()
}

fn place_of(text: &str, file: &str) -> Option<i64> {
    text.lines().filter_map(|l| l.split_once('\t')).find(|(_, f)| *f == file)?.0.parse().ok()
}

/// Worth coming back to: neither just begun nor nearly over, and not a song.
fn worth(pos: i64, len: i64) -> bool {
    len >= 300 && pos >= 30 && pos < len - (len / 20).max(20)
}

/// By what the place in a file is remembered. An address may carry a key anywhere in it, so none is written down; for the
/// one that came from Cine there is the title.
fn place_name(f: &Path, cine: Option<&Path>, title: &str) -> Option<String> {
    if address(f).is_none() {
        return Some(f.display().to_string());
    }
    let plain = title.len() < 120 && !title.contains(char::is_control) && !title.contains("://");
    let ours = cine == Some(f) && title.starts_with("cine:") && plain;
    ours.then(|| title.to_string())
}

fn known_as(f: &Path) -> Option<String> {
    let cine = std::env::var_os("CINE_ADDRESS").and_then(|a| whole(Path::new(&a)));
    place_name(f, cine.as_deref(), &std::env::var("CINE_TITLE").unwrap_or_default())
}

/// The open film is the one Cine sent.
fn from_cine() -> bool {
    std::env::var("CINE_TITLE").is_ok_and(|t| t.starts_with("cine:"))
        && std::env::var_os("CINE_ADDRESS")
            .and_then(|a| whole(Path::new(&a)))
            .is_some_and(|a| FILE.with_borrow(|f| f.as_ref() == Some(&a)))
}

/// `last`: the window goes, and no thread would get to it any more. `aside`: the film runs, so the disk is not waited for.
fn remember_place(last: bool, aside: bool) {
    let (pos, len) = TIMES.get();
    if len <= 0 {
        return;
    }
    if from_cine() {
        tracks::tell_place(pos / TICKS, len / TICKS, last);
    }
    if let Some(name) = FILE.with_borrow(|f| f.as_deref().and_then(known_as)) {
        let at = Some(pos / TICKS).filter(|&p| worth(p, len / TICKS));
        let new = move |old: &str| (at.is_some() || place_of(old, &name).is_some()).then(|| with_place(old, &name, at));
        if aside {
            std::thread::spawn(move || write_places(new));
        } else {
            write_places(new);
        }
    }
}

fn write_places(new: impl FnOnce(&str) -> Option<String>) {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(new) = new(&kept(PLACES_FILE)) {
        keep(PLACES_FILE, &new);
    }
}

/// `text` without what the person number `n` of Cine left in the middle. Number 1 has none in the name.
#[allow(dead_code)] // of Cine alone
fn without_person(text: &str, n: u64) -> String {
    let of = |f: &str| f.rsplit_once('@').and_then(|(_, n)| n.parse().ok()).unwrap_or(1);
    let his = |l: &str| l.split_once('\t').is_some_and(|(_, f)| f.starts_with("cine:") && of(f) == n);
    text.lines().filter(|l| !his(l)).map(|l| format!("{l}\n")).collect()
}

#[allow(dead_code)] // of Cine alone
pub fn forget_person(n: u64) {
    std::thread::spawn(move || write_places(|old| Some(without_person(old, n)).filter(|new| new != old)));
}

fn save_settings(h: HWND) {
    let mut r = FULL.get().unwrap_or(RECT { left: 0, top: 0, right: 0, bottom: 0 });
    if r.right == 0 {
        let mut p: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
        p.length = size_of::<WINDOWPLACEMENT>() as u32;
        unsafe { GetWindowPlacement(h, &mut p) };
        r = p.rcNormalPosition;
    }
    let l = LOOK.get();
    let at = |all: &[Repeat]| all.iter().position(|&x| x == REPEAT.get()).unwrap_or(0);
    let mut s = format!(
        "volume={}\nmuted={}\nrepeat={}\ncolumn={}\nvsr={}\nframes={}\nwidth={}\nheight={}\n",
        percent(volume()) * 100,
        MUTED.get() as u8,
        at(&REPEATS),
        if glass::over() { REST.get() } else { COLUMN.get() } as u8,
        l.vsr as u8,
        l.frames,
        (r.right - r.left) * 96 / px(96),
        (r.bottom - r.top) * 96 / px(96),
    );
    for (i, v) in l.tune.iter().enumerate() {
        s += &format!("tune{i}={v:.3}\n");
    }
    s += &tracks::settings();
    keep(SETTINGS_FILE, &s);
}

fn setting(text: &str, name: &str) -> Option<f32> {
    let v = text.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| *k == name)?.1;
    v.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

fn load_settings(text: &str) {
    let get = |name: &str, or: f32| setting(text, name).unwrap_or(or);
    slider::set(ctl_h(2), (get("volume", 8000.0) / 20_000.0 * slider::FULL as f32) as i32);
    MUTED.set(get("muted", 0.0) != 0.0);
    REPEAT.set(REPEATS[(get("repeat", 0.0).max(0.0) as usize).min(REPEATS.len() - 1)]);
    COLUMN.set(
        [Column::Hidden, Column::List, Column::Filters, Column::Words][(get("column", 1.0).max(0.0) as usize).min(3)],
    );
    tracks::load_settings(text);
    let mut l = Look { vsr: Vsr::ALL[get("vsr", 0.0).clamp(0.0, 3.0) as usize], ..Default::default() };
    l.frames = Some(get("frames", 1.0) as u8).filter(|f| FRAME_CHOICES.contains(f)).unwrap_or(1);
    for (i, v) in l.tune.iter_mut().enumerate() {
        *v = get(&format!("tune{i}"), 0.0).clamp(if one_way(i) { 0.0 } else { -1.0 }, 1.0);
    }
    LOOK.set(l);
}

// ---- the filters ----

/// The first three only add; the others go both ways from the middle.
fn one_way(tune: usize) -> bool {
    tune < 3
}

fn tune_name(i: usize) -> &'static str {
    [
        t!("Шумоподавление", "Noise reduction", pt: "Tirar ruído"),
        t!("Резкость", "Sharpness", pt: "Nitidez"),
        t!("Сглаживание полос", "Smooth banding", pt: "Suavizar faixas"),
        t!("Яркость", "Brightness", pt: "Brilho"),
        t!("Контраст", "Contrast", pt: "Contraste"),
        t!("Насыщенность", "Saturation", pt: "Saturação"),
        t!("Теплота", "Warmth", pt: "Calor"),
        t!("Гамма", "Gamma", pt: "Gama"),
    ][i]
}

/// A slider's place for a value and back; the middle holds a little, so that 0 can be found again.
fn to_slider(i: usize, v: f32) -> i32 {
    let k = if one_way(i) { v } else { (v + 1.0) / 2.0 };
    (k * slider::FULL as f32).round() as i32
}
fn from_slider(i: usize, at: i32) -> f32 {
    let k = at as f32 / slider::FULL as f32;
    let v = if one_way(i) { k } else { k * 2.0 - 1.0 };
    if v.abs() < 0.04 { 0.0 } else { v }
}

/// Sends the look to the picture and its state to the controls.
fn show_look(h: HWND, sliders: bool) {
    let l = LOOK.get();
    if let Some(v) = player() {
        v.look(l);
    }
    pick_segment(h, VSR, 4, l.vsr as usize);
    pick_segment(h, FRAMES, 5, FRAME_CHOICES.iter().position(|&f| f == l.frames).unwrap_or(0));
    if sliders {
        for (i, v) in l.tune.iter().enumerate() {
            slider::set(item(TUNE + i), to_slider(i, *v));
        }
    }
    show_active();
    refresh(h);
}

/// The buttons of the bar tell which column is open.
fn show_active() {
    set_active(item(FILTERS), COLUMN.get() == Column::Filters);
    set_active(item(CC), COLUMN.get() == Column::Words);
}

fn is_media(p: &Path) -> bool {
    address(p).is_some() || p.extension().is_some_and(|e| EXTS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// The media files of a folder, sorted.
fn folder_of(file: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = file
        .parent()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|r| r.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    files.retain(|f| is_media(f));
    files.sort_by_key(|f| f.to_string_lossy().to_lowercase());
    files
}

/// The neighbour of `cur` in the playlist, wrapping around.
pub fn neighbour(files: &[PathBuf], cur: &Path, step: isize) -> Option<PathBuf> {
    let i = files.iter().position(|f| f == cur)?;
    Some(files[(i as isize + step).rem_euclid(files.len() as isize) as usize].clone())
}

fn set_list(files: Vec<PathBuf>) {
    send(item(PLAYLIST), LB_RESETCONTENT, 0, 0);
    for f in &files {
        send(item(PLAYLIST), LB_ADDSTRING, 0, w(&name_of(f)).as_ptr() as isize);
    }
    LENGTHS.set(vec![0; files.len()]);
    LIST.set(files.clone());
    read_lengths(unsafe { GetParent(ctl_h(0)) }, files);
}

/// The lengths come one by one from a thread of their own: a file may be on a slow disk.
fn read_lengths(h: HWND, files: Vec<PathBuf>) {
    let (list, window) = (LISTS.fetch_add(1, Relaxed) + 1, h as isize);
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        for (i, f) in files.iter().enumerate() {
            if LISTS.load(Relaxed) != list {
                return;
            }
            if address(f).is_some() {
                continue; // only known once it plays
            }
            let Some(seconds) = length(f).map(|t| (t / TICKS) as isize) else { continue };
            // list and row travel in one number, so an answer for an older list is told apart
            if PostMessageW(window as HWND, LENGTH, (list & 0xffff) << 32 | i, seconds) == 0 {
                return;
            }
        }
    });
}

/// The length the file tells Windows (System.Media.Duration).
fn length(f: &Path) -> Option<i64> {
    let key = windows::Win32::Foundation::PROPERTYKEY {
        fmtid: GUID::from_u128(0x64440490_4c8b_11d1_8b70_080036b11a03),
        pid: 3,
    };
    unsafe {
        let s: IPropertyStore =
            SHGetPropertyStoreFromParsingName(PCWSTR(w(&f.display().to_string()).as_ptr()), None, GPS_BESTEFFORT)
                .ok()?;
        u64::try_from(&s.GetValue(&key).ok()?).ok().map(|v| v as i64)
    }
}

fn playing(i: usize) -> bool {
    let file = FILE.with_borrow(Clone::clone);
    file.is_some() && LIST.with_borrow(|l| l.get(i).cloned()) == file
}

fn list_row(dc: HDC, r: RECT, i: usize, name: &str, on: bool) {
    let (p, t) = (style::pal(), style::tok());
    let now = playing(i);
    let r = RECT { right: r.right - px(4), ..r };
    if on || now {
        draw::round(dc, &r, draw::corner(8), if now { p.active } else { p.hover }, None);
    }
    let at = RECT { left: r.left + px(10), right: r.left + px(30), ..r };
    if now {
        draw::glyph(dc, "\u{E768}", at, t.badge, 13);
    } else {
        draw::text(dc, &(i + 1).to_string(), at, p.dim, &draw::ui(14, 400), DT_LEFT | ONE);
    }
    let long = LENGTHS.with_borrow(|l| l.get(i).copied().unwrap_or(0));
    let long = if long > 0 { clock(long * TICKS) } else { String::new() };
    let f = draw::ui(14, 400);
    let n = draw::width(dc, &long, &f);
    let end = RECT { left: r.right - px(10) - n, right: r.right - px(10), ..r };
    draw::text(dc, &long, end, p.dim, &f, DT_RIGHT | ONE);
    let at = RECT { left: r.left + px(34), right: end.left - px(8), ..r };
    draw::text(dc, name, at, p.text, &draw::ui(14, if now { 600 } else { 400 }), DT_LEFT | ONE | DT_END_ELLIPSIS);
}

/// Files join the end of the list; the first one plays when nothing does.
fn add(h: HWND, p: PathBuf) {
    let Some(p) = whole(&p) else { return };
    let mut all = LIST.with_borrow(Clone::clone);
    if !all.contains(&p) {
        all.push(p.clone());
        set_list(all);
    }
    if FILE.with_borrow(Option::is_none) {
        open(h, p);
    }
}

fn read_text(p: &Path) -> Option<String> {
    let small = std::fs::metadata(p).is_ok_and(|m| m.len() < 4 << 20);
    small.then(|| std::fs::read(p).ok()).flatten().and_then(|b| crate::notepad::decode(&b)).map(|d| d.0)
}

/// Several files make a playlist of their own; one .m3u is read as a list; one file brings its folder.
fn open_all(h: HWND, mut files: Vec<PathBuf>) {
    // an .m3u8 of the web is a film in pieces, which the engine puts together
    if files.len() == 1
        && address(&files[0]).is_none()
        && files[0].extension().is_some_and(|e| e.eq_ignore_ascii_case("m3u") || e.eq_ignore_ascii_case("m3u8"))
    {
        let dir = files[0].parent().map(Path::to_path_buf).unwrap_or_default();
        files = read_text(&files[0]).map(|t| m3u(&t, &dir)).unwrap_or_default();
        files.retain(|f| is_media(f));
        if files.is_empty() {
            return info(h, t!("В списке нет файлов", "The list has no files", pt: "A lista não tem arquivos"));
        }
    } else if files.len() < 2 {
        set_list(vec![]);
        if let Some(p) = files.pop() {
            open(h, p);
        }
        return;
    }
    set_list(files.clone());
    open(h, files.swap_remove(0));
}

fn save_list(h: HWND) {
    let Some(mut to) = save_file(h, "", "*.m3u8|*.m3u8|") else { return };
    if to.extension().is_none() {
        to.set_extension("m3u8");
    }
    let body: String = LIST.with_borrow(|l| l.iter().map(|f| format!("{}\r\n", f.display())).collect());
    if let Err(e) = crate::notepad::write_atomic(&to, body.as_bytes()) {
        info(h, &format!("{}: {e}", to.display()));
    }
}

fn set_rate(i: usize) {
    RATE.set(i);
    if let Some(v) = player() {
        v.rate(RATES[i] as f64);
    }
    let s = format!("{}×", RATES[i]).replace('.', ",");
    set_text(item(SPEED), &s);
    note(&s);
}

fn fullscreen(h: HWND, on: bool) {
    if on == FULL.get().is_some() {
        return;
    }
    unsafe {
        let style = GetWindowLongPtrW(h, GWL_STYLE);
        if on {
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(h, &mut r);
            let mut m: MONITORINFO = std::mem::zeroed();
            m.cbSize = size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut m);
            FULL.set(Some(r));
            AWAKE.set(true); // it is seen going away, so one knows it is there
            SetTimer(h, SLEEP, rest(), None);
            theme::full_screen(h, true);
            SetWindowLongPtrW(h, GWL_STYLE, style & !(WS_OVERLAPPEDWINDOW as isize));
            let s = m.rcMonitor;
            SetWindowPos(
                h,
                std::ptr::null_mut(),
                s.left,
                s.top,
                s.right - s.left,
                s.bottom - s.top,
                SWP_FRAMECHANGED | SWP_NOZORDER,
            );
        } else if let Some(r) = FULL.take() {
            theme::full_screen(h, false);
            if !glass::over() {
                KillTimer(h, SLEEP);
            }
            SetWindowLongPtrW(h, GWL_STYLE, style | WS_OVERLAPPEDWINDOW as isize);
            SetWindowPos(
                h,
                std::ptr::null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_FRAMECHANGED | SWP_NOZORDER,
            );
        }
    }
    set_text(item(SCREEN), if on { "\u{E73F}" } else { "\u{E740}" });
    layout(h);
}

fn rest() -> u32 {
    if COLUMN.get() == Column::Hidden { SLEEP_MS } else { LINGER_MS }
}

/// Shows the bar, until the mouse and the keys have rested for a while.
fn wake(h: HWND) {
    if FULL.get().is_none() && !glass::over() {
        return;
    }
    unsafe { SetTimer(h, SLEEP, rest(), None) };
    AWAY.set(0);
    WOKEN.set(motion::now());
    if !AWAKE.replace(true) {
        if glass::over() { glass::show(h) } else { layout(h) }
    }
}

/// A drag, an open menu or a dialog holds the bar.
fn held(h: HWND) -> bool {
    unsafe {
        let mut g: GUITHREADINFO = std::mem::zeroed();
        g.cbSize = size_of::<GUITHREADINFO>() as u32;
        let thread = GetWindowThreadProcessId(h, std::ptr::null_mut());
        !GetCapture().is_null()
            || IsWindowEnabled(h) == 0
            || GetGUIThreadInfo(thread, &mut g) != 0 && g.flags & GUI_INMENUMODE != 0
    }
}

/// The pointer, in the window's own coordinates, and whether it is over the window. None where it cannot be asked for.
fn pointer(h: HWND) -> Option<((i32, i32), bool)> {
    unsafe {
        let mut at = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut at) == 0 {
            return None;
        }
        let here = GetAncestor(WindowFromPoint(at), GA_ROOT) == h;
        ScreenToClient(h, &mut at);
        Some(((at.x, at.y), here))
    }
}

/// The part of the window under a point.
#[derive(PartialEq)]
enum Part {
    Picture,
    Bar,
    Side,
}

fn part((x, y): (i32, i32)) -> Part {
    let p = PLACES.get();
    if y >= p.bar {
        Part::Bar
    } else if COLUMN.get() != Column::Hidden && x >= p.side && y >= p.top && y < p.foot {
        Part::Side
    } else {
        Part::Picture
    }
}

fn sleep(h: HWND) {
    // not from under a drag or an open menu, nor while filters are tried: the timer asks again
    let at = pointer(h);
    let on = at.filter(|a| a.1).map(|a| part(a.0));
    let still = motion::now().saturating_sub(MOVED.get());
    if held(h) || on == Some(Part::Side) || on == Some(Part::Bar) && still < LINGER_MS as u64 {
        return;
    }
    unsafe { KillTimer(h, SLEEP) };
    AWAKE.set(false);
    if glass::over() {
        if let Some(v) = player() {
            v.hover(None);
        }
        glass::show(h);
        // the next move of the mouse brings only the bar
        if COLUMN.replace(Column::Hidden) != Column::Hidden {
            show_active();
            layout(h);
        }
    } else {
        layout(h);
    }
    if on.is_some() && at.is_some_and(|a| FULL.get().is_some() || a.0.1 >= theme::head(h)) {
        unsafe { SetCursor(std::ptr::null_mut()) };
    }
}

/// The pointer has gone to another window: the bar does not wait for the clock.
fn look_away(h: HWND) {
    if !glass::over() || !AWAKE.get() || COLUMN.get() != Column::Hidden || WOKEN.get() > MOVED.get() {
        return AWAY.set(0);
    }
    match pointer(h) {
        Some((_, false)) if !held(h) => match AWAY.get() {
            0 => AWAY.set(motion::now()),
            t if motion::now().saturating_sub(t) >= AWAY_MS => {
                AWAY.set(0);
                sleep(h);
            }
            _ => {}
        },
        _ => AWAY.set(0),
    }
}

/// The panels lie over the film, or stand in the window when there is none.
fn film(h: HWND, on: bool) {
    if on != glass::over() {
        if on {
            REST.set(COLUMN.replace(Column::Hidden)); // a film starts with nothing over it but the bar
        } else {
            COLUMN.set(REST.get());
        }
        AWAKE.set(true);
        if on || FULL.get().is_some() {
            unsafe { SetTimer(h, SLEEP, rest(), None) };
        } else {
            unsafe { KillTimer(h, SLEEP) };
        }
        show_active();
    }
    glass::cover(on);
    layout(h);
}

/// Windows also sends WM_MOUSEMOVE when only the windows under the pointer change: the place tells.
fn mouse_moved(h: HWND, from: HWND, lp: LPARAM) {
    let (x, y) = draw::point(lp);
    let mut p = POINT { x, y };
    unsafe { ClientToScreen(from, &mut p) };
    if MOUSE.replace((p.x, p.y)) != (p.x, p.y) {
        wake(h);
        MOVED.set(motion::now()); // after WOKEN: it was the pointer that called
    }
}

unsafe extern "system" fn video_proc(v: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => mouse_moved(unsafe { GetParent(v) }, v, lp),
        // the controls lie under the picture: the pointer goes through to them
        WM_NCHITTEST if v == ctl_h(0) && glass::over() => unsafe {
            let (x, y) = draw::point(lp);
            let mut p = POINT { x, y };
            ScreenToClient(GetParent(v), &mut p);
            if AWAKE.get() && part((p.x, p.y)) != Part::Picture {
                return HTTRANSPARENT as LRESULT;
            }
        },
        // the picture's thread draws here, nobody else
        WM_ERASEBKGND => return 1,
        WM_PAINT if v == ctl_h(0) => {
            unsafe { ValidateRect(v, std::ptr::null()) };
            return 0;
        }
        _ => {}
    }
    unsafe { DefSubclassProc(v, msg, wp, lp) }
}

fn glide(at: &'static std::thread::LocalKey<Cell<motion::Slide>>, to: bool) -> f32 {
    let mut s = at.get();
    let v = s.to(to as u8 as f32, motion::MEDIUM);
    at.set(s);
    v
}

/// `place` for the bar. Windows would carry the old pixels along, and with neighbours that move over one another it now
/// and then carries the neighbour's.
fn put(c: HWND, x: i32, y: i32, cx: i32, cy: i32) {
    let flags = SWP_NOCOPYBITS | SWP_NOZORDER | SWP_NOACTIVATE;
    unsafe { SetWindowPos(c, std::ptr::null_mut(), x, y, cx.max(0), cy.max(0), flags) };
}

/// Without a film the bar and the column slide with their controls. Over one all stands where it belongs at once and the
/// panels move as a drawing.
fn layout(h: HWND) {
    let (cx, cy) = client(h);
    let full = FULL.get().is_some();
    let column = COLUMN.get();
    let over = glass::over();
    motion::BUSY.set(false);
    let out = if full && !over {
        glide(&BAR_AT, AWAKE.get())
    } else {
        BAR_AT.set(motion::Slide::NEW);
        1.0
    };
    let open = if over {
        SIDE_AT.set(motion::Slide::NEW);
        (column != Column::Hidden) as u8 as f32
    } else {
        glide(&SIDE_AT, column != Column::Hidden && (!full || AWAKE.get()))
    };
    if motion::BUSY.get() {
        motion::frame(h, SLIDE);
    }
    let head = if full { 0 } else { theme::head(h) };
    let bar = cy - (px(BAR) as f32 * out).round() as i32;
    // over the film the column is a card with some air around it
    let air = if over { px(10) } else { 0 };
    let side = cx - ((px(SIDE) + air) as f32 * open).round() as i32;
    let (top, foot) = (head + air, bar);
    PLACES.set(Places { bar, side, top, foot });

    for id in BAR_ITEMS {
        show_if(item(id), out > 0.0);
    }
    let (list, filters) = (open > 0.0 && column == Column::List, open > 0.0 && column == Column::Filters);
    for id in [PLAYLIST, ADD] {
        show_if(item(id), list);
    }
    place(item(PLAYLIST), side + px(8), top + px(50), px(SIDE - 10), foot - top - px(54));
    place(item(ADD), side + px(SIDE - 44), top + px(8), px(34), px(34));
    lay_filters(h, filters, side + px(16), top, foot);
    tracks::lay(h, open > 0.0 && column == Column::Words, side, top, foot);

    if over {
        put(ctl_h(0), 0, head, cx, cy - head);
        if let Some(v) = player() {
            v.place((cx, cy - head));
        }
    } else {
        place(item(DISC), 0, head, side, bar - head);
    }

    // the times stand at both ends of the slider
    put(item(SEEK), px(72), bar + px(9), cx - px(144), px(20));
    let (y, high) = (bar + px(42), px(34));
    let wide = button_width(item(3));
    put(item(3), px(16), y, wide, high);
    put(item(MORE), px(16) + wide + px(8), y, px(34), high);
    show_if(item(MORE), out > 0.0);
    let mid = cx / 2;
    put(item(5), mid - px(24), bar + px(38), px(48), px(40));
    put(item(4), mid - px(24 + 42), y, high, high);
    put(item(6), mid + px(24 + 8), y, high, high);
    // a narrow window has no room for the volume's slider: the wheel, the arrows and the mute button remain
    let roomy = mid >= px(402);
    show_if(item(VOLUME), out > 0.0 && roomy);
    let mut x = cx - px(12);
    for (id, n) in [(SCREEN, 34), (FILTERS, 34), (CC, 34), (SPEED, 58), (VOLUME, 92), (MUTE, 34)] {
        if id == VOLUME && !roomy {
            continue;
        }
        x -= px(n);
        put(item(id), x, if id == VOLUME { y + px(7) } else { y }, px(n), if id == VOLUME { px(20) } else { high });
        x -= px(6);
    }
    // the keys of a control that is gone would go nowhere
    let on = unsafe { GetFocus() };
    if !on.is_null() && unsafe { GetParent(on) } == h && unsafe { IsWindowVisible(h) != 0 && IsWindowVisible(on) == 0 }
    {
        unsafe { SetFocus(h) };
    }
    redraw(h);
    if over {
        let column = RECT { left: side, top, right: side + px(SIDE), bottom: foot };
        glass::place(h, RECT { left: 0, top: bar, right: cx, bottom: cy }, (open > 0.0).then_some(column));
    }
}

/// From the top of the column: super resolution, frames, then a line for each slider.
const VSR_Y: i32 = 50;
const FRAMES_Y: i32 = 114;
const TUNE_Y: i32 = 182;
const TUNE_H: i32 = 29;

fn lay_filters(h: HWND, on: bool, x: i32, top: i32, bar: i32) {
    for (id, n, y) in [(VSR, 4, VSR_Y), (FRAMES, 5, FRAMES_Y)] {
        for i in id..id + n {
            show_if(item(i), on);
        }
        if on {
            place_segments(h, id, n, x, top + px(y + 22));
        }
    }
    show_if(item(RESET), on);
    place(item(RESET), x + px(SIDE - 60), top + px(8), px(34), px(34));
    for i in 0..video::TUNES {
        let y = top + px(TUNE_Y + i as i32 * TUNE_H);
        show_if(item(TUNE + i), on && y + px(TUNE_H) <= bar);
        place(item(TUNE + i), x + px(128), y + px(4), px(SIDE - 156), px(20));
    }
}

fn paint(_: HWND, dc: HDC, r: RECT) {
    let Places { bar, side, top, foot } = PLACES.get();
    let (p, over) = (style::pal(), glass::over());
    if side < r.right {
        let x = side;
        if !over {
            draw::fill(dc, &RECT { left: x, right: x + 1, top, bottom: foot }, p.line);
        }
        let line = |y: i32, high: i32| RECT {
            left: x + px(18),
            top: top + px(y),
            right: x + px(SIDE - 18),
            bottom: top + px(y + high),
        };
        let head = |s: &str| draw::text(dc, s, line(8, 34), p.text, &draw::ui(14, 600), DT_LEFT | ONE);
        if COLUMN.get() == Column::Filters {
            let (l, f) = (LOOK.get(), draw::ui(13, 400));
            head(t!("Изображение", "Picture", pt: "Imagem"));
            let name = t!("Суперразрешение RTX", "RTX super resolution", pt: "Super resolução RTX");
            draw::text(dc, name, line(VSR_Y, 20), p.text, &f, DT_LEFT | ONE);
            if let Some(v) = player().filter(|v| l.vsr != Vsr::Off && v.has_picture()) {
                let s = if v.enhanced() {
                    t!("принято драйвером", "accepted by the driver", pt: "aceita pelo driver")
                } else if l.vsr == Vsr::Screen {
                    t!("только при увеличении", "only when enlarged", pt: "só ao ampliar")
                } else {
                    t!("недоступно", "not available", pt: "indisponível")
                };
                draw::text(dc, s, line(VSR_Y, 20), p.dim, &f, DT_RIGHT | ONE);
            }
            let name = t!("Генерация кадров", "Frame generation", pt: "Geração de quadros");
            draw::text(dc, name, line(FRAMES_Y, 20), p.text, &f, DT_LEFT | ONE);
            for (i, v) in l.tune.iter().enumerate() {
                let at = line(TUNE_Y + i as i32 * TUNE_H, TUNE_H - 1);
                if at.bottom <= foot {
                    let ink = if *v == 0.0 { p.dim } else { p.text };
                    draw::text(dc, tune_name(i), at, ink, &f, DT_LEFT | ONE);
                }
            }
        } else if COLUMN.get() == Column::Words {
            tracks::paint(dc, x, top, foot);
        } else {
            head(t!("Список", "List", pt: "Lista"));
        }
    }
    if bar >= r.bottom {
        return;
    }
    // over the full screen the column stops at the bar
    if !over {
        draw::fill(dc, &RECT { left: 0, top: bar, right: r.right, bottom: bar + 1 }, p.line);
    }
    let (pos, len) = TIMES.get();
    let line = RECT { left: px(16), top: bar + px(9), right: r.right - px(16), bottom: bar + px(29) };
    let f = draw::ui(14, 400);
    draw::text(dc, &clock(pos), line, p.text, &f, DT_LEFT | ONE);
    draw::text(dc, &clock(len), line, p.dim, &f, DT_RIGHT | ONE);
}

fn toggle() {
    let Some(v) = player() else { return };
    if v.ended() {
        v.seek(0.0, false);
        v.play();
    } else if v.paused() {
        v.play();
        note(t!("Воспроизведение", "Play", pt: "Reproduzir"));
    } else {
        v.pause();
        note(t!("Пауза", "Pause", pt: "Pausado"));
    }
}

pub fn clock(ticks: i64) -> String {
    let s = ticks / TICKS;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn show_time(h: HWND, pos: i64, len: i64) {
    if (pos / TICKS, len) != (TIMES.get().0 / TICKS, TIMES.get().1) {
        let bar = PLACES.get().bar;
        // the two times; the slider between them paints itself
        let r = RECT { left: 0, top: bar + 1, right: client(h).0, bottom: bar + px(32) };
        if glass::over() {
            glass::ground(h, false)
        } else {
            unsafe { InvalidateRect(h, &r, 0) };
        }
    }
    TIMES.set((pos, len));
    if len > 0 && !DRAG.get() {
        slider::set(ctl_h(1), (pos * slider::FULL as i64 / len) as i32);
    }
}

fn position_and_duration(v: &Video) -> (i64, i64) {
    ((v.position() * TICKS as f64) as i64, (v.length() * TICKS as f64) as i64)
}

fn tick(h: HWND) {
    look_away(h);
    let Some(v) = player().filter(|_| !LOADING.get()) else { return };
    let (now, len) = position_and_duration(&v);
    let pos = JUMP.get().unwrap_or(now);
    show_time(h, pos, len);
    if ENHANCED.replace(v.enhanced()) != v.enhanced() {
        refresh(h); // the column says so
    }
    v.subtitle(&tracks::line(&v, pos));
    let playing = READY.get() && !v.paused();
    // Cine may end this program at once
    if playing && pos >= 30 * TICKS && motion::now() - KEPT.get() > 15_000 {
        KEPT.set(motion::now());
        remember_place(false, true);
    }
    let glyph = if playing { "\u{E769}" } else { "\u{E768}" };
    if text(item(5)) != glyph {
        set_text(item(5), glyph);
    }
    if BUSY.replace(playing) != playing {
        let screen = if v.has_picture() { ES_DISPLAY_REQUIRED } else { 0 };
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | if playing { ES_SYSTEM_REQUIRED | screen } else { 0 }) };
    }
}

/// The file is ready: where it was left, and either its picture or the disc.
fn loaded(h: HWND) {
    let Some(v) = player() else { return };
    LOADING.set(false);
    READY.set(true);
    titled(h);
    film(h, v.has_picture());
    BUSY.set(false); // sound and picture ask for different things
    let name = FILE.with_borrow(|f| f.as_ref().map(|f| f.display().to_string())).unwrap_or_default();
    let len = v.length() as i64;
    // the length of an address is known only now
    if let Some(i) = LIST.with_borrow(|l| l.iter().position(|f| f.to_str() == Some(name.as_str()))) {
        LENGTHS.with_borrow_mut(|l| l[i] = len);
        redraw(item(PLAYLIST));
    }
    let back = BACK_TO.take();
    tracks::loaded(h, back.is_some());
    if let Some((at, paused)) = back {
        v.seek(at, false);
        if paused {
            v.pause();
        }
    } else if let Some(at) = FILE
        .with_borrow(|f| f.as_deref().and_then(known_as))
        .and_then(|name| place_of(&kept(PLACES_FILE), &name))
        .filter(|&at| worth(at, len))
    {
        v.seek(at as f64, false);
        let at = clock(at * TICKS);
        note(&tf!("Продолжение с {at}", "Continuing at {at}", pt: "Continuando em {at}"));
    }
    refresh(h);
}

/// What the engine stands on was made by another thread: the engine, and the file that has been waiting.
fn ready(h: HWND) {
    let made = MADE.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(made) = made else { return };
    match made.and_then(|b| Video::new(ctl_h(0) as isize, h as isize, b)) {
        Ok(v) => VIDEO.set(Some(Rc::new(v))),
        Err(e) => {
            WAITING.take();
            return broken(h, e.to_string());
        }
    }
    show_look(h, false);
    show_volume();
    layout(h);
    if let Some(p) = WAITING.take() {
        open(h, p);
        tracks::told(h);
    }
}

/// Nothing can be played any more.
fn broken(h: HWND, why: String) {
    BROKEN.set(Some(why.clone()));
    info(h, &why);
}

/// The graphics device is gone: another engine takes over at the same place, the third time without the card.
fn lost(h: HWND) {
    let (n, last) = LOSSES.get();
    let n = if motion::now().saturating_sub(last) < 30_000 { n + 1 } else { 1 };
    LOSSES.set((n, motion::now()));
    let at = player().map(|v| (TIMES.get().0 as f64 / TICKS as f64, v.paused()));
    drop(VIDEO.take()); // before the next one: a window takes one swap chain
    if n > 3 {
        film(h, false);
        let s = t!("Видеокарта не отвечает", "The graphics card does not answer", pt: "A placa de vídeo não responde");
        return broken(h, s.to_string());
    }
    match video::base(n > 2).and_then(|b| Video::new(ctl_h(0) as isize, h as isize, b)) {
        Ok(v) => VIDEO.set(Some(Rc::new(v))),
        Err(e) => {
            film(h, false);
            return broken(h, e.to_string());
        }
    }
    show_look(h, false);
    layout(h);
    if let (Some(v), Some(p)) = (player(), FILE.with_borrow(Clone::clone)) {
        v.rate(RATES[RATE.get()] as f64);
        v.volume(volume() as f64, MUTED.get());
        LOADING.set(true);
        BACK_TO.set(at);
        v.open(&p);
    }
}

fn ended(h: HWND) {
    let Some(v) = player() else { return };
    let len = TIMES.get().1;
    // Cine hears of the end itself: from the start, where it goes now, nothing would say the film was seen
    if len > 0 && from_cine() {
        tracks::tell_place(len / TICKS, len / TICKS, false);
    }
    TIMES.set((0, len)); // seen: nothing to come back to
    match REPEAT.get() {
        Repeat::One => {
            v.seek(0.0, false);
            v.play();
        }
        Repeat::Stop => {}
        _ => step(h, 1),
    }
}

fn seek(rough: bool) {
    let Some(v) = player() else { return };
    let len = v.length();
    if len > 0.0 && !(rough && v.seeking()) {
        v.seek(len * slider::get(ctl_h(1)) as f64 / slider::FULL as f64, rough);
    }
}

/// Where a jump of `by` from `pos` lands. Just before the end, which would start the next file.
fn landing(pos: i64, by: i64, len: i64) -> i64 {
    (pos + by).min(len - TICKS).max(0)
}

/// The bar follows at once; the file is moved when the key rests, as a held one repeats faster than a file can seek.
fn jump(h: HWND, by: i64) {
    let Some(v) = player() else { return };
    let (now, len) = position_and_duration(&v);
    if len <= 0 || LOADING.get() {
        return JUMP.set(None);
    }
    let to = landing(JUMP.get().unwrap_or(now), by, len);
    JUMP.set(Some(to));
    show_time(h, to, len);
    note(&format!("{} {} s  ·  {}", if by < 0 { "−" } else { "+" }, by.abs() / TICKS, clock(to)));
    unsafe { SetTimer(h, LAND, LAND_MS, None) };
}

/// The slider's place becomes the volume; what was silent is heard again.
fn set_volume() {
    MUTED.set(false);
    show_volume();
    note(&tf!("Громкость {} %", "Volume {}%", pt: "Volume {}%", percent(volume())));
}

fn show_volume() {
    if let Some(v) = player() {
        v.volume(volume() as f64, MUTED.get());
    }
    let glyph = match volume() {
        _ if MUTED.get() => "\u{E74F}",
        v if v < 0.01 => "\u{E992}",
        v if v < 0.34 => "\u{E993}",
        v if v < 0.67 => "\u{E994}",
        _ => "\u{E767}",
    };
    if text(item(MUTE)) != glyph {
        set_text(item(MUTE), glyph);
    }
}

fn louder(h: HWND, by: i32) {
    slider::set(ctl_h(2), slider::get(ctl_h(2)) + by);
    set_volume();
    wake(h);
}

fn show_column(h: HWND, c: Column) {
    let to = if COLUMN.get() == c { Column::Hidden } else { c };
    COLUMN.set(to);
    show_active();
    wake(h);
    layout(h);
}

/// Into Pictures\WinRust, named after the file and the moment.
fn save_frame() {
    let (Some(v), Some(f)) = (player().filter(|v| v.has_picture()), FILE.with_borrow(Clone::clone)) else { return };
    let dir = unsafe {
        let Ok(p) = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None) else { return };
        let dir = PathBuf::from(p.to_string().unwrap_or_default()).join("WinRust");
        CoTaskMemFree(Some(p.0 as *const _));
        dir
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return note(
            t!("Не удалось сохранить кадр", "The frame could not be saved", pt: "Não deu para salvar o quadro"),
        );
    }
    let name = format!("{} {}", stem(&f), clock((v.position() * TICKS as f64) as i64).replace(':', "-"));
    let free = (1..).map(|n| dir.join(if n == 1 { format!("{name}.png") } else { format!("{name} ({n}).png") }));
    if let Some(to) = free.into_iter().find(|p| !p.exists()) {
        v.save_frame(to);
    }
}

fn next_repeat() {
    let i = REPEATS.iter().position(|&r| r == REPEAT.get()).unwrap_or(0);
    REPEAT.set(REPEATS[(i + 1) % REPEATS.len()]);
    note(match REPEAT.get() {
        Repeat::List => t!("Повтор списка", "Repeat the list", pt: "Repetir a lista"),
        Repeat::One => t!("Повтор файла", "Repeat this file", pt: "Repetir este arquivo"),
        Repeat::Stop => t!("Остановиться в конце", "Stop at the end", pt: "Parar no fim"),
        Repeat::Shuffle => t!("В случайном порядке", "Shuffle", pt: "Ordem aleatória"),
    });
}

fn keys(h: HWND) {
    info(
        h,
        t!(
            "Пробел или щелчок:  пауза\nF, F11, двойной щелчок:  полный экран\n← →:  30 секунд (с Shift 5)\n↑ ↓, колесо:  громкость (до 200 %)\nM:  без звука\n0…9:  к части файла\nHome:  в начало\n, .:  по кадрам\n+ −:  скорость\nN, P:  следующий, предыдущий\nI:  изображение и фильтры\nL:  список\nS:  сохранить кадр\nR:  повтор\nC:  субтитры и звук\nV:  вкл./выкл. субтитры\nG, H:  субтитры раньше, позже (с Shift 1 с)\nJ:  подогнать субтитры по звуку\nA:  звуковая дорожка\nT:  поверх всех окон",
            "Space or click:  pause\nF, F11, double click:  full screen\n← →:  30 seconds (5 with Shift)\n↑ ↓, wheel:  volume (up to 200%)\nM:  mute\n0…9:  to a part of the file\nHome:  to the start\n, .:  frame by frame\n+ −:  speed\nN, P:  next, previous\nI:  picture and filters\nL:  list\nS:  save the frame\nR:  repeat\nC:  subtitles and sound\nV:  subtitles on, off\nG, H:  subtitles earlier, later (1 s with Shift)\nJ:  match the subtitles to the sound\nA:  sound track\nT:  always on top",
            pt: "Espaço ou clique:  pausa\nF, F11, clique duplo:  tela cheia\n← →:  30 segundos (5 com Shift)\n↑ ↓, roda do mouse:  volume (até 200%)\nM:  sem som\n0…9:  pula para uma parte do arquivo\nHome:  volta ao começo\n, .:  quadro a quadro\n+ −:  velocidade\nN, P:  próximo, anterior\nI:  imagem e filtros\nL:  lista\nS:  salva o quadro\nR:  repetição\nC:  legendas e áudio\nV:  liga ou desliga a legenda\nG, H:  legenda antes, depois (1 s com Shift)\nJ:  sincroniza a legenda com o som\nA:  faixa de áudio\nT:  sempre no topo"
        ),
    );
}

/// The menu of the right button and of "...".
fn actions() -> [(usize, &'static str); 13] {
    [
        (ADDRESS, t!("Открыть адрес…\tCtrl+U", "Open an address…\tCtrl+U", pt: "Abrir endereço…\tCtrl+U")),
        (FILTERS, t!("Изображение и фильтры\tI", "Picture and filters\tI", pt: "Imagem e filtros\tI")),
        (CC, t!("Субтитры и звук\tC", "Subtitles and sound\tC", pt: "Legendas e áudio\tC")),
        (22, t!("Список\tL", "List\tL", pt: "Lista\tL")),
        (SCREEN, t!("Полный экран\tF", "Full screen\tF", pt: "Tela cheia\tF")),
        (TOP, t!("Поверх всех окон\tT", "Always on top\tT", pt: "Sempre no topo\tT")),
        (0, ""),
        (AFTER, t!("Повтор\tR", "Repeat mode\tR", pt: "Modo de repetição\tR")),
        (TRACK, t!("Звуковая дорожка\tA", "Sound track\tA", pt: "Faixa de áudio\tA")),
        (SHOT, t!("Сохранить кадр\tS", "Save the frame\tS", pt: "Salvar o quadro\tS")),
        (20, t!("Сохранить список…", "Save playlist…", pt: "Salvar a lista…")),
        (0, ""),
        (KEYS, t!("Клавиши\tF1", "Keyboard shortcuts\tF1", pt: "Atalhos do teclado\tF1")),
    ]
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let video = ctl(h, "STATIC", "", 0x100 /* SS_NOTIFY */ | WS_CLIPSIBLINGS, 0, 1);
            let disc = ctl(h, "STATIC", "", 0xD | 0x100 /* SS_OWNERDRAW | SS_NOTIFY */, 0, DISC);
            show_if(video, false);
            theme::own_paint(h, paint);
            let (seek, vol) = (slider::create(h, SEEK), slider::create(h, VOLUME));
            slider::mark(vol);
            CTL.set([video, seek, vol].map(|h| h as isize));
            button(h, 3, t!("\u{E8B7}Открыть", "\u{E8B7}Open", pt: "\u{E8B7}Abrir"), 0);
            for (id, icon) in [
                (4, "\u{E892}"),
                (6, "\u{E893}"),
                (MUTE, "\u{E767}"),
                (SCREEN, "\u{E740}"),
                (ADD, "\u{E710}"),
                (FILTERS, "\u{E9E9}"),
                (CC, "\u{E7F0}"),
                (RESET, "\u{E7A7}"),
            ] {
                button(h, id, icon, KIND_FLAT);
            }
            button(h, 5, "\u{E768}", KIND_ACCENT);
            let rates = [(30, "0,5×"), (31, "0,75×"), (32, "1×"), (33, "1,25×"), (34, "1,5×"), (35, "2×")];
            menu_button(h, SPEED, "1×", KIND_FLAT, &rates);
            menu_button(h, MORE, "\u{E712}", KIND_FLAT, &actions());
            MENU.set(popup(&actions()) as isize);
            let off = t!("Выкл.", "Off", pt: "Desligada");
            segments(h, VSR, &[off, t!("Экран", "Screen", pt: "Tela"), "1:1", "2×"]);
            segments(h, FRAMES, &["1×", "2×", "3×", "4×", t!("Макс", "Max", pt: "Máx")]);
            for i in 0..video::TUNES {
                slider::create(h, TUNE + i);
            }
            list_box(h, PLAYLIST, 40, list_row);
            tracks::create(h);
            glass::watch(h);
            load_settings(&kept(SETTINGS_FILE));
            // half a second of work: the window does not wait for it
            let owner = h as isize;
            let maker = std::thread::spawn(move || {
                *MADE.lock().unwrap_or_else(|e| e.into_inner()) = Some(video::base(false));
                unsafe { PostMessageW(owner as HWND, BASE, 0, 0) };
            });
            MAKER.set(Some(maker));
            show_look(h, true);
            show_volume();
            unsafe {
                DragAcceptFiles(h, 1);
                SetTimer(h, TICK, 60, None);
                for v in [video, disc] {
                    SetWindowSubclass(v, Some(video_proc), 8, 0);
                }
            }
        }
        WM_SIZE if !ctl_h(0).is_null() => layout(h),
        // any narrower and the buttons of the bar would run into each other
        WM_GETMINMAXINFO => unsafe {
            DefWindowProcW(h, msg, wp, lp);
            (*(lp as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: px(660), y: px(400) };
        },
        WM_TIMER if wp == SLEEP => sleep(h),
        WM_TIMER if wp == SLIDE => layout(h),
        WM_TIMER if wp == GLASS => glass::publish(h),
        WM_TIMER if wp == LAND => {
            unsafe { KillTimer(h, LAND) };
            if let (Some(to), Some(v)) = (JUMP.take(), player()) {
                v.seek(to as f64 / TICKS as f64, false);
            }
        }
        WM_TIMER if wp == CLICK => {
            unsafe { KillTimer(h, CLICK) };
            if CLICKED.take() {
                toggle();
            }
        }
        WM_TIMER => tick(h),
        video::EVENT => match wp {
            video::LOST => lost(h),
            video::SAVED if lp != 0 => note(
                t!("Кадр сохранён в «Изображения»", "Frame saved to Pictures", pt: "Quadro salvo em Imagens\\WinRust"),
            ),
            video::SAVED => note(
                t!("Не удалось сохранить кадр", "The frame could not be saved", pt: "Não deu para salvar o quadro"),
            ),
            // of a file that is not the one asked for any more
            _ if player().is_none_or(|v| v.turn() != lp) => {}
            video::LOADED => loaded(h),
            video::TRACKS if !LOADING.get() => tracks::more(h),
            video::ENDED => ended(h),
            video::FAILED => {
                LOADING.set(false);
                titled(h);
                let web = FILE.with_borrow(|f| f.as_deref().and_then(address).is_some());
                let s = if web {
                    t!(
                        "Этот адрес не открывается. Проверьте интернет и сам адрес; ссылка могла устареть.",
                        "This address does not open. Check the internet and the address; the link may have expired.",
                        pt: "Este endereço não abre. Confira a internet e o endereço; o link pode ter vencido.")
                } else {
                    t!(
                        "Не получается воспроизвести этот файл (нет кодека?)",
                        "This file cannot be played (missing codec?)", pt: "Não dá para tocar este arquivo (falta o codec?)")
                };
                info(h, s);
            }
            _ => {}
        },
        WM_MOUSEMOVE => mouse_moved(h, h, lp),
        WM_MOUSEWHEEL => louder(h, ((wp >> 16) as i16 as i32) * VOLUME_BY / 120),
        WM_CONTEXTMENU => {
            let (mut x, mut y) = draw::point(lp);
            if (x, y) == (-1, -1) {
                let mut p = POINT { x: px(40), y: px(80) }; // from the keyboard
                unsafe { ClientToScreen(h, &mut p) };
                (x, y) = (p.x, p.y);
            }
            let m = MENU.get() as HMENU;
            theme::menu_bg(m);
            unsafe { TrackPopupMenu(m, TPM_LEFTALIGN | TPM_TOPALIGN, x, y, 0, h, std::ptr::null()) };
        }
        WM_APPCOMMAND => {
            // the media keys of a keyboard or a headset
            match ((lp >> 16) & 0xfff) as u32 {
                APPCOMMAND_MEDIA_PLAY_PAUSE => toggle(),
                APPCOMMAND_MEDIA_NEXTTRACK => step(h, 1),
                APPCOMMAND_MEDIA_PREVIOUSTRACK => step(h, -1),
                APPCOMMAND_MEDIA_PLAY => player().iter().for_each(|v| v.play()),
                APPCOMMAND_MEDIA_PAUSE | APPCOMMAND_MEDIA_STOP => player().iter().for_each(|v| v.pause()),
                _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
            }
            return 1;
        }
        // the children ask here first
        WM_SETCURSOR if (FULL.get().is_some() || glass::over()) && !AWAKE.get() && (lp & 0xffff) as u32 == HTCLIENT => {
            unsafe { SetCursor(std::ptr::null_mut()) };
            return 1;
        }
        // instead of the picture when there is only sound
        WM_DRAWITEM => {
            let d = unsafe { &*(lp as *const DRAWITEMSTRUCT) };
            draw::buffered(d.hDC, d.rcItem, |dc, r| {
                draw::fill(dc, &r, 0);
                if FILE.with_borrow(Option::is_some) {
                    draw::glyph(dc, "\u{E8D6}", r, 0x808080, 72);
                }
            });
            return 1;
        }
        WM_HSCROLL if lp == ctl_h(1) as isize => {
            let len = TIMES.get().1;
            match (wp & 0xffff) as u32 {
                slider::HOVER => {
                    let x = (wp >> 16) as i32;
                    let at = slider::at(x, client(ctl_h(1)).0, px(14)) as i64;
                    if let Some(v) = player().filter(|_| len > 0) {
                        v.hover(Some((px(72) + x, clock(len * at / slider::FULL as i64))));
                    }
                }
                slider::AWAY => player().iter().for_each(|v| v.hover(None)),
                code => {
                    let done = code == SB_ENDSCROLL as u32;
                    DRAG.set(!done);
                    JUMP.set(None);
                    seek(!done);
                }
            }
        }
        tracks::HEARD => tracks::heard(h, wp as isize, lp),
        tracks::TOLD => tracks::told(h),
        BASE => ready(h),
        LENGTH => {
            if (wp >> 32) & 0xffff == LISTS.load(Relaxed) & 0xffff {
                LENGTHS.with_borrow_mut(|l| {
                    if let Some(x) = l.get_mut(wp & 0xffff_ffff) {
                        *x = lp as i64;
                    }
                });
                redraw(item(PLAYLIST));
            }
        }
        WM_HSCROLL if (wp & 0xffff) as u32 >= slider::HOVER => {}
        WM_HSCROLL if lp == ctl_h(2) as isize => set_volume(),
        WM_HSCROLL => {
            let id = unsafe { GetDlgCtrlID(lp as HWND) } as usize;
            if (TUNE..TUNE + video::TUNES).contains(&id) {
                let (i, mut l) = (id - TUNE, LOOK.get());
                l.tune[i] = from_slider(i, slider::get(lp as HWND));
                if l != LOOK.replace(l) {
                    show_look(h, false);
                    note(&format!("{} {:+}", tune_name(i), percent(l.tune[i])));
                }
            }
        }
        WM_COMMAND => command(h, wp, lp),
        WM_DROPFILES => {
            let drop = wp as HDROP;
            let mut b = vec![0u16; 32768];
            let count = unsafe { DragQueryFileW(drop, u32::MAX, std::ptr::null_mut(), 0) };
            let mut files: Vec<PathBuf> = Vec::new();
            for i in 0..count {
                if unsafe { DragQueryFileW(drop, i, b.as_mut_ptr(), b.len() as u32) } > 0 {
                    files.push(from_w(&b).into());
                }
            }
            unsafe { DragFinish(drop) };
            let (texts, films): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| crate::subs::is_subs(f));
            if !films.is_empty() {
                open_all(h, films);
            }
            // subtitles go to the film that is playing
            for t in texts {
                tracks::add(h, t);
            }
        }
        WM_DESTROY => {
            // the process should not end while the driver is being started
            let from = motion::now();
            while MAKER.with_borrow(|m| m.as_ref().is_some_and(|m| !m.is_finished())) && motion::now() - from < 2000 {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            tracks::stop_listening();
            remember_place(true, false);
            save_settings(h);
            drop(VIDEO.take());
            unsafe { PostQuitMessage(0) }
        }
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

fn command(h: HWND, wp: WPARAM, lp: LPARAM) {
    if AWAKE.get() && COLUMN.get() != Column::Hidden {
        wake(h); // the column is in use
    }
    match wp & 0xffff {
        // on the picture: STN_CLICKED, then perhaps STN_DBLCLK
        1 | DISC if lp != 0 => match wp >> 16 {
            0 => {
                CLICKED.set(true);
                unsafe { SetTimer(h, CLICK, CLICK_MS, None) };
            }
            1 => {
                unsafe { KillTimer(h, CLICK) };
                if !CLICKED.take() {
                    toggle(); // a slow double click had already paused it
                }
                fullscreen(h, FULL.get().is_none());
            }
            _ => {}
        },
        3 => {
            if let Some(p) = open_file(h, FILTER) {
                open_all(h, vec![p]);
            }
        }
        4 => step(h, -1),
        5 => {
            toggle();
            wake(h);
        }
        6 => step(h, 1),
        PLAYLIST if (wp >> 16) as u32 == LBN_DBLCLK => {
            let i = send(item(PLAYLIST), LB_GETCURSEL, 0, 0);
            if let Some(p) = LIST.with_borrow(|l| l.get(i.max(0) as usize).cloned()) {
                open(h, p);
            }
        }
        MUTE => {
            MUTED.set(!MUTED.get());
            show_volume();
            note(&if MUTED.get() {
                t!("Без звука", "Muted", pt: "Sem som").to_string()
            } else {
                tf!("Громкость {} %", "Volume {}%", pt: "Volume {}%", percent(volume()))
            });
        }
        ADD => {
            if let Some(p) = open_file(h, FILTER) {
                add(h, p);
            }
        }
        ADDRESS => {
            let s = t!("Адрес видео (http или https)", "Address of the video (http or https)", pt: "Endereço do vídeo (http ou https)");
            if let Some(a) = prompt(h, s, "") {
                let p = PathBuf::from(a.trim());
                if address(&p).is_some() {
                    open_all(h, vec![p]);
                } else if !a.trim().is_empty() {
                    info(
                        h,
                        t!("Это не адрес http или https", "That is not an http or https address", pt: "Isso não é um endereço http ou https"),
                    );
                }
            }
        }
        20 => save_list(h),
        21 | SCREEN => fullscreen(h, FULL.get().is_none()),
        22 => show_column(h, Column::List),
        FILTERS => show_column(h, Column::Filters),
        CC => show_column(h, Column::Words),
        25 => fullscreen(h, false),
        id @ 30..=35 => set_rate(id - 30),
        FASTER => set_rate((RATE.get() + 1).min(RATES.len() - 1)),
        SLOWER => set_rate(RATE.get().saturating_sub(1)),
        SHOT => save_frame(),
        AFTER => next_repeat(),
        TOP => {
            ON_TOP.set(!ON_TOP.get());
            let after = if ON_TOP.get() { HWND_TOPMOST } else { HWND_NOTOPMOST };
            unsafe { SetWindowPos(h, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
            note(if ON_TOP.get() {
                t!("Поверх всех окон", "Always on top", pt: "Sempre no topo")
            } else {
                t!("Обычное окно", "No longer on top", pt: "Janela normal")
            });
        }
        TRACK => tracks::next_sound(h),
        KEYS => keys(h),
        START => {
            JUMP.set(Some(0));
            jump(h, 0);
        }
        id @ (FRAME_ON | FRAME_BACK) => {
            if let Some(v) = player() {
                v.pause();
                v.step(id == FRAME_ON);
            }
        }
        id if (TENTHS..TENTHS + 10).contains(&id) => {
            JUMP.set(Some(TIMES.get().1 * (id - TENTHS) as i64 / 10));
            jump(h, 0);
        }
        id @ (BACK | FORTH) => {
            // on a filter's slider these move it
            let on = unsafe { GetFocus() };
            if (TUNE..TUNE + video::TUNES).contains(&(unsafe { GetDlgCtrlID(on) } as usize)) {
                send(on, WM_KEYDOWN, if id == BACK { VK_LEFT } else { VK_RIGHT } as usize, 0);
            } else {
                let by = if unsafe { GetKeyState(VK_SHIFT as i32) } < 0 { JUMP_LITTLE } else { JUMP_BY };
                jump(h, if id == BACK { -by } else { by });
            }
            wake(h);
        }
        id @ (LOUDER | QUIETER) => {
            let list = item(PLAYLIST);
            // in the list these walk the files
            let key = if id == LOUDER { VK_UP } else { VK_DOWN } as usize;
            if unsafe { GetFocus() } == list {
                send(list, WM_KEYDOWN, key, 0);
            } else if !tracks::walk(key) {
                louder(h, if id == LOUDER { VOLUME_BY } else { -VOLUME_BY });
            }
        }
        RESET => {
            LOOK.set(Look { frames: 1, ..Default::default() });
            show_look(h, true);
            note(t!("Фильтры сброшены", "Filters reset", pt: "Filtros zerados"));
        }
        id if (VSR..VSR + 4).contains(&id) => {
            let vsr = Vsr::ALL[id - VSR];
            LOOK.set(Look { vsr, ..LOOK.get() });
            show_look(h, false);
            note(match vsr {
                Vsr::Off => t!("Суперразрешение выключено", "Super resolution off", pt: "Super resolução desligada"),
                Vsr::Screen => {
                    t!("Увеличивает до размера экрана", "Enlarges to the size shown", pt: "Amplia até o tamanho da tela")
                }
                Vsr::Clean => {
                    t!("Только очищает, без увеличения (как DLAA)", "Only cleans, without enlarging (like DLAA)", pt: "Só limpa, sem ampliar (como o DLAA)")
                }
                Vsr::Double => {
                    t!("Вдвое больше экрана, затем уменьшает", "Twice the size shown, then reduces", pt: "Faz o dobro da tela e reduz (mais pesado)")
                }
            });
        }
        id if (FRAMES..FRAMES + 5).contains(&id) => {
            LOOK.set(Look { frames: FRAME_CHOICES[id - FRAMES], ..LOOK.get() });
            show_look(h, false);
        }
        id => drop(tracks::command(h, id, (wp >> 16) as u32)),
    }
}

/// `cine`: started by cine.exe, which has subtitles to offer.
pub fn run(path: Option<PathBuf>, cine: bool) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    style::stay_dark();
    let old = kept(SETTINGS_FILE);
    let size = |name: &str, or: i32, least: i32| setting(&old, name).map_or(or, |v| (v as i32).clamp(least, 8000));
    let (cx, cy) = (size("width", 1100, 640), size("height", 660, 360));
    let h = window("wintools-player", t!("Плеер", "Player", pt: "Player"), cx, cy, proc, MAIN, 0);
    if let Some(p) = path {
        if cine {
            tracks::hear_cine(h, &p);
        }
        open_all(h, vec![p]);
    }
    let mut keys = vec![
        (false, VK_SPACE, 5),
        (true, b'O' as u16, 3),
        (true, b'U' as u16, ADDRESS),
        (false, VK_PRIOR, 4),
        (false, VK_NEXT, 6),
        (false, b'P' as u16, 4),
        (false, b'N' as u16, 6),
        (false, VK_F11, 21),
        (false, b'F' as u16, 21),
        (false, VK_ESCAPE, 25),
        (false, b'L' as u16, 22),
        (false, b'I' as u16, FILTERS),
        (false, b'M' as u16, MUTE),
        (false, b'S' as u16, SHOT),
        (false, b'R' as u16, AFTER),
        (false, b'T' as u16, TOP),
        (false, b'A' as u16, TRACK),
        (false, b'C' as u16, CC),
        (false, b'V' as u16, tracks::SWITCH),
        (false, b'J' as u16, tracks::LISTEN),
        (false, VK_RETURN, tracks::PICK),
        (false, b'G' as u16, EARLIER),
        (false, b'H' as u16, LATER),
        (false, VK_LEFT, BACK),
        (false, VK_RIGHT, FORTH),
        (false, VK_UP, LOUDER),
        (false, VK_DOWN, QUIETER),
        (false, VK_OEM_PLUS, FASTER),
        (false, VK_ADD, FASTER),
        (false, VK_OEM_MINUS, SLOWER),
        (false, VK_SUBTRACT, SLOWER),
        (false, VK_HOME, START),
        (false, VK_OEM_PERIOD, FRAME_ON),
        (false, VK_OEM_COMMA, FRAME_BACK),
        (false, VK_F1, KEYS),
    ];
    for n in 0..10 {
        keys.push((false, b'0' as u16 + n, TENTHS + n as usize));
        keys.push((false, VK_NUMPAD0 + n, TENTHS + n as usize));
    }
    crate::gui::run(h, &keys);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_jump_stays_inside_the_file() {
        let len = 60 * TICKS;
        assert_eq!(landing(10 * TICKS, JUMP_BY, len), 40 * TICKS);
        assert_eq!(landing(2 * TICKS, -JUMP_BY, len), 0);
        assert_eq!(landing(58 * TICKS, JUMP_BY, len), 59 * TICKS);
        assert_eq!(landing(0, JUMP_BY, TICKS / 2), 0); // shorter than the margin
    }

    #[test]
    fn places_are_kept_for_films_left_in_the_middle() {
        let one = with_place("", r"C:\\a.mkv", Some(90));
        let two = with_place(&one, r"C:\\b.mkv", Some(45));
        assert_eq!((place_of(&two, r"C:\\a.mkv"), place_of(&two, r"C:\\b.mkv")), (Some(90), Some(45)));
        assert_eq!(place_of(&with_place(&two, r"C:\\a.mkv", None), r"C:\\a.mkv"), None);
        assert_eq!(with_place(&two, r"C:\\a.mkv", Some(99)).lines().count(), 2);
        assert!(worth(600, 3600) && !worth(10, 3600) && !worth(3500, 3600) && !worth(100, 200));
    }

    #[test]
    fn a_film_of_cine_is_known_by_its_title() {
        let (a, b) = (Path::new("http://127.0.0.1:1/k/a.mkv"), Path::new("https://x.y/key/b.mkv"));
        assert_eq!(place_name(a, Some(a), "cine:movie:tt1").as_deref(), Some("cine:movie:tt1"));
        assert_eq!(place_name(b, Some(a), "cine:movie:tt1"), None);
        assert_eq!(place_name(a, Some(a), ""), None);
        assert_eq!(place_name(a, Some(a), "cine:a\nb"), None);
        let all = "5\tcine:movie:tt1\n6\tcine:movie:tt1@2\n7\tC:\\a@2\n8\tcine:movie:tt1@12\n";
        assert_eq!(without_person(all, 2), all.replace("6\tcine:movie:tt1@2\n", ""));
        assert_eq!(without_person(all, 1), all.replace("5\tcine:movie:tt1\n", ""));
        assert_eq!(place_name(Path::new(r"C:\a.mkv"), None, "").as_deref(), Some(r"C:\a.mkv"));
    }

    #[test]
    fn a_filter_slider_goes_there_and_back() {
        for i in 0..video::TUNES {
            for v in [0.0, 0.5, 1.0] {
                assert!((from_slider(i, to_slider(i, v)) - v).abs() < 0.01);
            }
        }
        assert_eq!(from_slider(4, slider::FULL / 2 + 100), 0.0); // the middle holds
        let at = [0, slider::FULL / 4, slider::FULL / 2 - 90, slider::FULL / 2 + VOLUME_BY, slider::FULL];
        assert_eq!(at.map(|a| percent(volume_at(a))), [0, 50, 100, 105, 200]);
        assert_eq!(setting("a=1\nvolume=0.5\n", "volume"), Some(0.5));
        let f = [PathBuf::from("a"), PathBuf::from("b")];
        assert_eq!(other(&f, &f[0], 7), Some(f[1].clone()));
    }

    #[test]
    fn addresses_are_told_from_files() {
        let p = Path::new;
        assert_eq!(address(p("HTTPS://a.b/c.mp4")), Some("HTTPS://a.b/c.mp4"));
        for file in [r"C:\http\a.mp4", "a.mp4", "http:", "ftp://a/b.mp4", r"\\srv\a.mp4", "é"] {
            assert_eq!(address(p(file)), None, "{file}");
        }
        assert_eq!(name_of(p("http://127.0.0.1:11470/ab/Um%20filme%C3%A7.mkv?k=1/2#t")), "Um filmeç.mkv");
        assert_eq!(name_of(p("https://eu:senha@casa.local/?k=1")), "casa.local");
        assert_eq!(name_of(p("http://a/100%.mp4")), "100%.mp4");
        assert_eq!(name_of(p("https://srv/play/CHAVE")), "srv");
        assert_eq!(stem(p("http://a/x%3A%2F..%5Cy.z.mp4")), "x..y.z");
        assert_eq!(name_of(p(r"C:\x\y.mp4")), "y.mp4");
        let list = m3u(
            "#EXTM3U\nhttp://127.0.0.1:11470/h/0?a=b\nftp://a/b.mp4\nfile://srv/x.mp4\nc.mp4\n\\\\srv\\s\\d.mp4",
            p(r"C:\f"),
        );
        assert_eq!(list, [PathBuf::from("http://127.0.0.1:11470/h/0?a=b"), PathBuf::from(r"C:\f\c.mp4")]);
        assert!(m3u("#EXTM3U\n#EXT-X-VERSION:3\nhttp://a/1.ts", p(r"C:\f")).is_empty());
        assert_eq!(whole(p("http://a/b c.mp4")), Some("http://a/b c.mp4".into()));
    }

    #[test]
    fn playlist_wraps_and_skips_other_files() {
        let f = |n: &str| PathBuf::from(n);
        let all = vec![f("b.MP3"), f("a.mp4"), f("c.txt")];
        assert_eq!(neighbour(&all, &f("b.MP3"), 1), Some(f("a.mp4")));
        assert_eq!(neighbour(&all, &f("a.mp4"), -1), Some(f("b.MP3")));
        assert_eq!(neighbour(&all, &f("z"), 1), None);
        assert_eq!(m3u("#EXTM3U\r\na.mp3\r\nftp://x/y\r\n", &f("d")), [f("d").join("a.mp3")]);
        let far = "\\\\other\\s\\a.mp3\n//other/s/b.mp3\n\\\\?\\UNC\\other\\s\\c.mp3\n\\\\.\\pipe\\x\n";
        assert!(m3u(far, Path::new(r"C:\music")).is_empty());
        assert_eq!(m3u("a.mp3\n\\\\other\\s\\b.mp3", Path::new(r"\\nas\music")), [Path::new(r"\\nas\music\a.mp3")]);
        assert_eq!(clock(3723 * TICKS), "1:02:03");
    }
}
