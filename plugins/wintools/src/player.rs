//! Audio and video through Media Foundation (MFPlay), so whatever codecs Windows has. The playlist is the file's folder,
//! or what was dropped / loaded from .m3u. Subtitles come from .srt files and show in a strip under the picture.
use crate::{
    draw::{self, ONE},
    gui::*,
    slider, theme,
};
use std::cell::{Cell, RefCell};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use windows::{
    Win32::{
        Media::MediaFoundation::*,
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, StructuredStorage::PROPVARIANT},
        UI::Shell::PropertiesSystem::{GPS_BESTEFFORT, IPropertyStore, SHGetPropertyStoreFromParsingName},
    },
    core::{GUID, PCWSTR},
};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use winrust_common::{style, t};

const EXTS: [&str; 16] =
    ["mp3", "wav", "wma", "m4a", "aac", "flac", "ogg", "opus", "mp4", "m4v", "mkv", "avi", "wmv", "mov", "webm", "3gp"];
const FILTER: &str =
    "Media|*.mp3;*.wav;*.wma;*.m4a;*.aac;*.flac;*.ogg;*.opus;*.mp4;*.m4v;*.mkv;*.avi;*.wmv;*.mov;*.webm;*.3gp|*.*|*.*|";
const TICKS: i64 = 10_000_000; // MFPlay times are in 100 ns

thread_local! {
    static PLAYER: RefCell<Option<IMFPMediaPlayer>> = const { RefCell::new(None) };
    static FILE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static CTL: Cell<[isize; 3]> = const { Cell::new([0; 3]) }; // video, seek, volume
    static TIMES: Cell<(i64, i64)> = const { Cell::new((0, 0)) }; // position and length
    static LENGTHS: RefCell<Vec<i64>> = const { RefCell::new(Vec::new()) }; // of the files in LIST, 0 = not known
    static DRAG: Cell<bool> = const { Cell::new(false) };
    static WAIT: Cell<u32> = const { Cell::new(0) }; // timer ticks since open with nothing loaded
    static LIST: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    static SUBS: RefCell<Vec<Cue>> = const { RefCell::new(Vec::new()) };
    static RATE: Cell<f32> = const { Cell::new(1.0) };
    static LIST_SHOWN: Cell<bool> = const { Cell::new(true) };
    static FULL: Cell<Option<RECT>> = const { Cell::new(None) }; // the window to come back to
}

const RATES: [f32; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
const PLAYLIST: usize = 9;
const SUBTITLE: usize = 10;
const SEEK: usize = 11;
const VOLUME: usize = 12;
const SPEED: usize = 13;
const CC: usize = 14;
const ADD: usize = 15;
const MORE: usize = 16;
const SCREEN: usize = 17;
/// What only shows beside the picture, not with the picture alone.
const BAR_ITEMS: [usize; 10] = [SEEK, 3, 4, 5, 6, VOLUME, SPEED, CC, SCREEN, 18];
const MUTE: usize = 18;
const SIDE: i32 = 240;
const BAR: i32 = 92;
const LENGTH: u32 = WM_APP + 1;
/// Counts the lists: a reader of an older one stops.
static LISTS: AtomicUsize = AtomicUsize::new(0);

/// (start, end, text), times in MFPlay ticks.
pub type Cue = (i64, i64, String);

/// SubRip. Blocks without a readable time line are skipped; <i> and {\an8} tags are dropped.
pub fn srt(text: &str) -> Vec<Cue> {
    let time = |t: &str| {
        let (hms, ms) = t.trim().split_once([',', '.'])?;
        let s = hms.split(':').try_fold(0i64, |a, p| a.checked_mul(60)?.checked_add(p.parse().ok()?))?;
        s.checked_mul(TICKS)?.checked_add(ms.get(..3)?.parse::<i64>().ok()? * (TICKS / 1000))
    };
    let plain = |l: &str| {
        let mut tag = false;
        l.chars()
            .filter(|&c| {
                tag |= c == '<' || c == '{';
                let keep = !tag;
                tag &= c != '>' && c != '}';
                keep
            })
            .collect::<String>()
    };
    text.replace('\r', "")
        .split("\n\n")
        .filter_map(|block| {
            let mut lines = block.lines().skip_while(|l| !l.contains("-->"));
            let (a, b) = lines.next()?.split_once("-->")?;
            let body = lines.map(plain).collect::<Vec<_>>().join("\r\n");
            Some((time(a)?, time(b.split_whitespace().next()?)?, body))
        })
        .collect()
}

/// The entries of an .m3u list; relative ones start at the list's folder. One on another computer is left out, unless the
/// list is there too: only looking at it would send the user's login to that server.
pub fn m3u(text: &str, dir: &Path) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.contains("://") && !l.contains('?'))
        .map(|l| dir.join(l))
        .filter(|f| match root(f) {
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

fn player() -> Option<IMFPMediaPlayer> {
    PLAYER.with_borrow(Clone::clone) // COM calls may pump messages: never call under the borrow
}

fn is_media(p: &Path) -> bool {
    p.extension().is_some_and(|e| EXTS.iter().any(|x| e.eq_ignore_ascii_case(x)))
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

fn volume() -> f32 {
    slider::get(ctl_h(2)) as f32 / slider::FULL as f32
}

fn open(h: HWND, p: PathBuf) {
    let Ok(p) = std::path::absolute(&p) else { return };
    if let Some(old) = PLAYER.take() {
        unsafe {
            let _ = old.Shutdown();
        }
    }
    let url = w(&p.display().to_string());
    let mut new = None;
    let r = unsafe {
        MFPCreateMediaPlayer(
            PCWSTR(url.as_ptr()),
            true,
            MFP_OPTION_NONE,
            None,
            Some(windows::Win32::Foundation::HWND(ctl_h(0).cast())),
            Some(&mut new),
        )
    };
    if let Err(e) = r {
        return info(h, &format!("{}: {e}", p.display()));
    }
    if let Some(n) = &new {
        unsafe {
            let _ = n.SetVolume(volume());
        }
    }
    PLAYER.set(new);
    if RATE.get() != 1.0 {
        set_rate(RATE.get());
    }
    if !LIST.with_borrow(|l| l.contains(&p)) {
        set_list(folder_of(&p));
    }
    let at = LIST.with_borrow(|l| l.iter().position(|f| f == &p));
    send(item(PLAYLIST), LB_SETCURSEL, at.unwrap_or(usize::MAX), 0);
    load_subs(&p.with_extension("srt"));
    set_text(h, &p.file_name().unwrap_or_default().to_string_lossy());
    WAIT.set(1);
    TIMES.set((0, 0));
    FILE.set(Some(p));
    redraw(item(PLAYLIST));
}

fn step(h: HWND, by: isize) {
    let Some(cur) = FILE.with_borrow(Clone::clone) else { return };
    let files = LIST.with_borrow(Clone::clone);
    if let Some(p) = neighbour(&files, &cur, by) {
        open(h, p);
    }
}

fn item(id: usize) -> HWND {
    unsafe { GetDlgItem(GetParent(ctl_h(0)), id as i32) }
}

fn set_list(files: Vec<PathBuf>) {
    send(item(PLAYLIST), LB_RESETCONTENT, 0, 0);
    for f in &files {
        send(
            item(PLAYLIST),
            LB_ADDSTRING,
            0,
            w(&f.file_name().unwrap_or_default().to_string_lossy()).as_ptr() as isize,
        );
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
    let Ok(p) = std::path::absolute(p) else { return };
    let mut all = LIST.with_borrow(Clone::clone);
    if !all.contains(&p) {
        all.push(p.clone());
        set_list(all);
    }
    if player().is_none() {
        open(h, p);
    }
}

fn read_text(p: &Path) -> Option<String> {
    let small = std::fs::metadata(p).is_ok_and(|m| m.len() < 4 << 20);
    small.then(|| std::fs::read(p).ok()).flatten().and_then(|b| crate::notepad::decode(&b)).map(|d| d.0)
}

fn load_subs(p: &Path) {
    let cues = read_text(p).map(|t| srt(&t)).unwrap_or_default();
    SUBS.set(cues);
    set_text(item(SUBTITLE), "");
    layout(unsafe { GetParent(ctl_h(0)) });
}

/// Several files make a playlist of their own; one .m3u is read as a list; one file brings its folder.
fn open_all(h: HWND, mut files: Vec<PathBuf>) {
    if files.len() == 1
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

fn set_rate(rate: f32) {
    RATE.set(rate);
    if let Some(p) = player() {
        unsafe {
            let _ = p.SetRate(rate);
        }
    }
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
            theme::full_screen(h, true);
            SetWindowLongPtrW(h, GWL_STYLE, style & !(WS_OVERLAPPEDWINDOW as isize));
            let s = m.rcMonitor;
            SetWindowPos(h, HWND_TOP, s.left, s.top, s.right - s.left, s.bottom - s.top, SWP_FRAMECHANGED);
        } else if let Some(r) = FULL.take() {
            theme::full_screen(h, false);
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
    layout(h);
}

fn layout(h: HWND) {
    let (cx, cy) = client(h);
    let full = FULL.get().is_some();
    let (top, bar) = if full { (0, cy) } else { (theme::head(h), cy - px(BAR)) };
    let side = if LIST_SHOWN.get() && !full { px(SIDE) } else { 0 };
    let subs = if SUBS.with_borrow(Vec::is_empty) { 0 } else { px(if full { 110 } else { 56 }) };
    for id in BAR_ITEMS {
        show_if(item(id), !full);
    }
    for id in [PLAYLIST, ADD] {
        show_if(item(id), side > 0);
    }
    // hidden with the list, nothing would bring it back
    show_if(item(MORE), !full);
    place(ctl_h(0), 0, top, cx - side, bar - subs - top);
    place(item(SUBTITLE), 0, bar - subs + px(8), cx - side, subs - px(8));
    show_if(item(SUBTITLE), subs > 0);
    place(item(PLAYLIST), cx - side + px(8), top + px(50), side - px(10), bar - top - px(54));
    place(item(ADD), cx - px(44), top + px(8), px(34), px(34));
    if side > 0 {
        place(item(MORE), cx - px(80), top + px(8), px(34), px(34));
    } else {
        place(item(MORE), px(16) + button_width(item(3)) + px(8), bar + px(42), px(34), px(34));
    }
    // the times stand at both ends of the slider
    place(item(SEEK), px(72), bar + px(9), cx - px(144), px(20));
    let (y, high) = (bar + px(42), px(34));
    place(item(3), px(16), y, button_width(item(3)), high);
    let mid = cx / 2;
    place(item(5), mid - px(24), bar + px(38), px(48), px(40));
    place(item(4), mid - px(24 + 42), y, high, high);
    place(item(6), mid + px(24 + 8), y, high, high);
    let mut x = cx - px(12);
    for (id, n) in [(SCREEN, 34), (CC, 34), (SPEED, 58), (VOLUME, 92), (MUTE, 34)] {
        x -= px(n);
        place(item(id), x, if id == VOLUME { y + px(7) } else { y }, px(n), if id == VOLUME { px(20) } else { high });
        x -= px(6);
    }
    if let Some(p) = player() {
        unsafe {
            let _ = p.UpdateVideo();
        }
    }
    redraw(h);
}

fn paint(h: HWND, dc: HDC, r: RECT) {
    if FULL.get().is_some() {
        return;
    }
    let p = style::pal();
    let (top, bar) = (theme::head(h), r.bottom - px(BAR));
    draw::line(dc, r.left, r.right, bar);
    if LIST_SHOWN.get() {
        let x = r.right - px(SIDE);
        draw::fill(dc, &RECT { left: x, right: x + 1, top, bottom: bar }, p.line);
        let at = RECT { left: x + px(18), top: top + px(8), right: r.right - px(84), bottom: top + px(42) };
        draw::text(dc, t!("Список", "List", pt: "Lista"), at, p.text, &draw::ui(14, 600), DT_LEFT | ONE);
    }
    let (pos, len) = TIMES.get();
    let line = RECT { left: px(16), top: bar + px(9), right: r.right - px(16), bottom: bar + px(29) };
    let f = draw::ui(14, 400);
    draw::text(dc, &clock(pos), line, p.text, &f, DT_LEFT | ONE);
    draw::text(dc, &clock(len), line, p.dim, &f, DT_RIGHT | ONE);
}

fn state(p: &IMFPMediaPlayer) -> MFP_MEDIAPLAYER_STATE {
    unsafe { p.GetState() }.unwrap_or(MFP_MEDIAPLAYER_STATE_EMPTY)
}

fn has_video(p: &IMFPMediaPlayer) -> bool {
    let mut size = windows::Win32::Foundation::SIZE::default();
    unsafe { p.GetNativeVideoSize(Some(&mut size), None) }.is_ok() && size.cx > 0
}

fn toggle() {
    if let Some(p) = player() {
        unsafe {
            let _ = if state(&p) == MFP_MEDIAPLAYER_STATE_PLAYING { p.Pause() } else { p.Play() };
        }
    }
}

fn time(get: windows::core::Result<PROPVARIANT>) -> i64 {
    get.ok().and_then(|v| i64::try_from(&v).ok()).unwrap_or(0)
}

fn position_and_duration(p: &IMFPMediaPlayer) -> (i64, i64) {
    let t100ns: *const GUID = &MFP_POSITIONTYPE_100NS;
    unsafe { (time(p.GetPosition(t100ns)), time(p.GetDuration(t100ns))) }
}

pub fn clock(ticks: i64) -> String {
    let s = ticks / TICKS;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn tick(h: HWND) {
    let Some(p) = player() else { return };
    let (pos, len) = position_and_duration(&p);
    if (pos / TICKS, len) != (TIMES.get().0 / TICKS, TIMES.get().1) {
        let (cx, cy) = client(h);
        // the two times; the slider between them paints itself
        let r = RECT { left: 0, top: cy - px(BAR) + 1, right: cx, bottom: cy - px(BAR - 32) };
        unsafe { InvalidateRect(h, &r, 0) };
    }
    TIMES.set((pos, len));
    if len > 0 && !DRAG.get() {
        slider::set(ctl_h(1), (pos * slider::FULL as i64 / len) as i32);
    }
    let line =
        SUBS.with_borrow(|s| s.iter().find(|c| c.0 <= pos && pos < c.1).map(|c| c.2.clone())).unwrap_or_default();
    if text(item(SUBTITLE)) != line {
        set_text(item(SUBTITLE), &line);
    }
    let glyph = if state(&p) == MFP_MEDIAPLAYER_STATE_PLAYING { "\u{E769}" } else { "\u{E768}" };
    if text(item(5)) != glyph {
        set_text(item(5), glyph);
    }
    // MFPlay reports a bad file only through a callback; nothing loaded after 5 s means the same
    if WAIT.get() > 0 {
        if state(&p) != MFP_MEDIAPLAYER_STATE_EMPTY || len > 0 {
            WAIT.set(0);
        } else {
            WAIT.set(WAIT.get() + 1);
            if WAIT.get() > 20 {
                WAIT.set(0);
                info(
                    h,
                    t!(
                        "Не получается воспроизвести этот файл (нет кодека?)",
                        "This file cannot be played (missing codec?)", pt: "Não dá para tocar este arquivo (falta o codec?)"),
                );
            }
        }
    } else if len > 0 && pos >= len - TICKS / 4 && state(&p) == MFP_MEDIAPLAYER_STATE_STOPPED {
        step(h, 1);
    }
}

fn seek() {
    let Some(p) = player() else { return };
    let len = position_and_duration(&p).1;
    let to = len * slider::get(ctl_h(1)) as i64 / slider::FULL as i64;
    if len > 0 {
        unsafe {
            let _ = p.SetPosition(&MFP_POSITIONTYPE_100NS, &PROPVARIANT::from(to));
        }
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let video = ctl(h, "STATIC", "", 0xD | 0x100 /* SS_OWNERDRAW | SS_NOTIFY */, 0, 1);
            theme::own_paint(h, paint);
            let (seek, vol) = (slider::create(h, SEEK), slider::create(h, VOLUME));
            slider::set(vol, slider::FULL * 4 / 5);
            CTL.set([video, seek, vol].map(|h| h as isize));
            button(h, 3, t!("\u{E8B7}Открыть", "\u{E8B7}Open", pt: "\u{E8B7}Abrir"), 0);
            for (id, icon) in
                [(4, "\u{E892}"), (6, "\u{E893}"), (MUTE, "\u{E767}"), (SCREEN, "\u{E740}"), (ADD, "\u{E710}")]
            {
                button(h, id, icon, KIND_FLAT);
            }
            button(h, 5, "\u{E768}", KIND_ACCENT);
            let rates = [(30, "0,5×"), (31, "0,75×"), (32, "1×"), (33, "1,25×"), (34, "1,5×"), (35, "2×")];
            menu_button(h, SPEED, "1×", KIND_FLAT, &rates);
            menu_button(
                h,
                CC,
                "\u{E7F0}",
                KIND_FLAT,
                &[
                    (23, t!("Загрузить субтитры…", "Load subtitles…", pt: "Abrir legenda…")),
                    (24, t!("Выключить субтитры", "Subtitles off", pt: "Desligar legenda")),
                ],
            );
            menu_button(
                h,
                MORE,
                "\u{E712}",
                KIND_FLAT,
                &[
                    (20, t!("Сохранить список…", "Save playlist…", pt: "Salvar a lista…")),
                    (22, t!("Скрыть список\tL", "Hide the list\tL", pt: "Esconder a lista\tL")),
                ],
            );
            list_box(h, PLAYLIST, 40, list_row);
            let sub = ctl(h, "STATIC", "", 1 /* SS_CENTER */ | 0x80 /* SS_NOPREFIX */, 0, SUBTITLE);
            send(sub, WM_SETFONT, font(style::ui_face(), 18, 400) as usize, 1);
            unsafe {
                DragAcceptFiles(h, 1);
                SetTimer(h, 1, 250, None);
            }
        }
        WM_SIZE if !ctl_h(0).is_null() => layout(h),
        WM_TIMER => tick(h),
        // under the picture, or instead of it when there is only sound
        WM_DRAWITEM => {
            let d = unsafe { &*(lp as *const DRAWITEMSTRUCT) };
            if let Some(p) = player().filter(has_video) {
                unsafe {
                    let _ = p.UpdateVideo();
                }
                return 1;
            }
            draw::buffered(d.hDC, d.rcItem, |dc, r| {
                draw::fill(dc, &r, 0);
                if FILE.with_borrow(Option::is_some) {
                    draw::glyph(dc, "\u{E8D6}", r, 0x808080, 72);
                }
            });
            return 1;
        }
        WM_HSCROLL if lp == ctl_h(1) as isize => {
            let done = (wp & 0xffff) as u32 == SB_ENDSCROLL as u32;
            DRAG.set(!done);
            if done {
                seek();
            }
        }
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
        WM_HSCROLL if lp == ctl_h(2) as isize => {
            if let Some(p) = player() {
                unsafe {
                    let _ = p.SetVolume(volume());
                    let _ = p.SetMute(false);
                }
            }
            set_text(item(MUTE), "\u{E767}");
        }
        WM_COMMAND => match wp & 0xffff {
            // a double click on the picture (STN_DBLCLK)
            1 if lp != 0 && (wp >> 16) == 1 => fullscreen(h, FULL.get().is_none()),
            3 => {
                if let Some(p) = open_file(h, FILTER) {
                    open_all(h, vec![p]);
                }
            }
            4 => step(h, -1),
            5 => toggle(),
            6 => step(h, 1),
            PLAYLIST if (wp >> 16) as u32 == LBN_DBLCLK => {
                let i = send(item(PLAYLIST), LB_GETCURSEL, 0, 0);
                if let Some(p) = LIST.with_borrow(|l| l.get(i.max(0) as usize).cloned()) {
                    open(h, p);
                }
            }
            MUTE => {
                if let Some(p) = player() {
                    unsafe {
                        let off = !p.GetMute().is_ok_and(|m| m.as_bool());
                        let _ = p.SetMute(off);
                        set_text(item(MUTE), if off { "\u{E74F}" } else { "\u{E767}" });
                    }
                }
            }
            ADD => {
                if let Some(p) = open_file(h, FILTER) {
                    add(h, p);
                }
            }
            20 => save_list(h),
            21 | SCREEN => fullscreen(h, FULL.get().is_none()),
            22 => {
                LIST_SHOWN.set(!LIST_SHOWN.get());
                layout(h);
            }
            23 => {
                if let Some(p) = open_file(h, "*.srt|*.srt|") {
                    load_subs(&p);
                    if SUBS.with_borrow(Vec::is_empty) {
                        info(
                            h,
                            t!("В файле нет субтитров", "No subtitles in that file", pt: "Não há legendas nesse arquivo"),
                        );
                    }
                }
            }
            24 => {
                SUBS.set(vec![]);
                set_text(item(SUBTITLE), "");
                layout(h);
            }
            25 => fullscreen(h, false),
            id @ 30..=35 => {
                set_rate(RATES[id - 30]);
                set_text(item(SPEED), &format!("{}×", RATES[id - 30]).replace('.', ","));
            }
            _ => {}
        },
        WM_DROPFILES => {
            let drop = wp as HDROP;
            let mut b = vec![0u16; 32768];
            let count = unsafe { DragQueryFileW(drop, u32::MAX, std::ptr::null_mut(), 0) };
            let files = (0..count)
                .filter_map(|i| {
                    if unsafe { DragQueryFileW(drop, i, b.as_mut_ptr(), b.len() as u32) } > 0 {
                        Some(from_w(&b).into())
                    } else {
                        None
                    }
                })
                .collect();
            unsafe { DragFinish(drop) };
            open_all(h, files);
        }
        WM_DESTROY => unsafe {
            if let Some(p) = PLAYER.take() {
                let _ = p.Shutdown();
            }
            PostQuitMessage(0)
        },
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

pub fn run(path: Option<PathBuf>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let h = window("wintools-player", t!("Плеер", "Player", pt: "Player"), 900, 560, proc, MAIN, 0);
    if let Some(p) = path {
        open_all(h, vec![p]);
    }
    crate::gui::run(
        h,
        &[
            (false, VK_SPACE, 5),
            (true, b'O' as u16, 3),
            (false, VK_PRIOR, 4),
            (false, VK_NEXT, 6),
            (false, VK_F11, 21),
            (false, b'F' as u16, 21),
            (false, VK_ESCAPE, 25),
            (false, b'L' as u16, 22),
        ],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_subrip() {
        let cues = srt(
            "1\r\n00:00:01,500 --> 00:00:02,000\r\n<i>Привет</i>\r\n{\\an8}мир\r\n\r\nbroken\r\n\r\n2\r\n01:00:00.000 --> 01:00:01.000 X1:10\r\nb",
        );
        assert_eq!(
            cues,
            [(15 * TICKS / 10, 2 * TICKS, "Привет\r\nмир".to_string()), (3600 * TICKS, 3601 * TICKS, "b".to_string())]
        );
        assert!(srt("9999999999999999999:00:00,000 --> 1,0").is_empty());
    }

    #[test]
    fn playlist_wraps_and_skips_other_files() {
        let f = |n: &str| PathBuf::from(n);
        let all = vec![f("b.MP3"), f("a.mp4"), f("c.txt")];
        assert_eq!(neighbour(&all, &f("b.MP3"), 1), Some(f("a.mp4")));
        assert_eq!(neighbour(&all, &f("a.mp4"), -1), Some(f("b.MP3")));
        assert_eq!(neighbour(&all, &f("z"), 1), None);
        assert_eq!(m3u("#EXTM3U\r\na.mp3\r\nhttp://x/y\r\n", &f("d")), [f("d").join("a.mp3")]);
        let far = "\\\\other\\s\\a.mp3\n//other/s/b.mp3\n\\\\?\\UNC\\other\\s\\c.mp3\n\\\\.\\pipe\\x\n";
        assert!(m3u(far, Path::new(r"C:\music")).is_empty());
        assert_eq!(m3u("a.mp3\n\\\\other\\s\\b.mp3", Path::new(r"\\nas\music")), [Path::new(r"\\nas\music\a.mp3")]);
        assert_eq!(clock(3723 * TICKS), "1:02:03");
    }
}
