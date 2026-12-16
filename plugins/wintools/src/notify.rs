//! `notify <title> <text> [--open <file or link>]` shows a card in the screen corner and records it; `notify` alone
//! opens the notification centre. "Do not disturb" there keeps the record and shows nothing.
//! `notify --toast <id>` shows the notification another program sent, the one Windows keeps under that number: the bar
//! starts it when Explorer is not there to show them.
use crate::{
    anim, draw,
    gui::*,
    theme,
    toast::{self, Act, Content, Progress},
};
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::time::Instant;
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*},
    System::Threading::{CreateMutexW, INFINITE, ReleaseMutex, WaitForSingleObject},
    System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime},
    UI::{
        Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE, VK_RETURN},
        Shell::ShellExecuteW,
    },
};
use winrust_common::{style::pal, t, tf, wpn};

fn history() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"WinRust\notifications.tsv"))
}

/// The file whose presence means "do not disturb".
fn quiet_flag() -> Option<PathBuf> {
    Some(history()?.with_file_name("notifications.quiet"))
}

/// The bar writes when it ends (seconds since 1970); empty or 0 is until switched off.
fn quiet() -> bool {
    let Some(s) = quiet_flag().and_then(|p| std::fs::read_to_string(p).ok()) else { return false };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    s.trim().parse().map_or(true, |t: u64| t == 0 || t > now)
}

/// (body, what the Open button opens).
pub fn split_open(args: &[String]) -> (String, Option<String>) {
    match args.iter().position(|a| a == "--open") {
        Some(i) => (args[..i].join(" "), args.get(i + 1).cloned()),
        None => (args.join(" "), None),
    }
}

/// One history line; tabs and newlines in the texts become spaces.
pub fn line(time: &str, title: &str, text: &str, open: Option<&str>) -> String {
    let clean = |s: &str| s.replace(['\t', '\r', '\n'], " ");
    format!("{}\t{}\t{}\t{}\n", clean(time), clean(title), clean(text), clean(open.unwrap_or("")))
}

fn local() -> SYSTEMTIME {
    let mut t = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    t
}

fn stamp(t: &SYSTEMTIME) -> String {
    format!("{}-{:02}-{:02} {:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute)
}

pub fn now() -> String {
    stamp(&local())
}

pub fn yesterday() -> String {
    let (mut ft, mut st): (FILETIME, SYSTEMTIME) = unsafe { std::mem::zeroed() };
    unsafe {
        SystemTimeToFileTime(&local(), &mut ft);
        let day = ((ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64) - 864_000_000_000;
        ft = FILETIME { dwLowDateTime: day as u32, dwHighDateTime: (day >> 32) as u32 };
        FileTimeToSystemTime(&ft, &mut st);
    }
    stamp(&st)[..10].to_string()
}

fn open_target(h: HWND, target: &str) {
    unsafe { ShellExecuteW(h, w("open").as_ptr(), w(target).as_ptr(), null(), null(), SW_SHOW) };
}

// ---------------------------------------------------------------- the card in the corner

const WIDTH: i32 = 380;
const LIFE_MS: f32 = 6500.0;
const LONG_MS: f32 = 25_000.0;
const IN_MS: f32 = winrust_common::motion::MEDIUM;
const OUT_MS: f32 = winrust_common::motion::OUT;

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    In,
    Shown,
    Out,
}

#[derive(Clone, Copy, PartialEq)]
enum Hot {
    None,
    Close,
    Button(usize),
    Field,
    Send,
    Card,
}

#[derive(Clone, Default)]
struct Geo {
    close: RECT,
    title: RECT,
    body: RECT,
    bar: Option<(RECT, RECT)>,   // the bar, what it says
    reply: Option<(RECT, RECT)>, // the field, the button that sends
    buttons: Vec<RECT>,
    height: i32,
}

/// The program a card came from.
#[derive(Clone)]
struct Source {
    id: u32,
    app: String,
    class: Option<windows::core::GUID>, // what takes its clicks
}

struct Card {
    app: String,
    icon: isize, // a bitmap, or 0
    what: Content,
    from: Option<Source>,
    edit: isize,            // the reply field, once clicked
    stamp: Option<Vec<u8>>, // Windows' database when last looked at
    geo: Geo,
    phase: Phase,
    since: Instant,
    last: Instant,
    shown: f32, // ms on screen without the pointer over it
    x: i32,
    y: i32,
    fall: winrust_common::motion::Slide, // down to its place when a card below leaves
    hover: bool,
    hot: Hot,
    rounded: bool, // Windows 11 rounds and borders it; elsewhere a border is drawn
}

thread_local! {
    static NEXT: Cell<u64> = const { Cell::new(0) }; // when to look again at what the program says
    static CARD: RefCell<Option<Card>> = const { RefCell::new(None) };
    /// An answer on its way to the program: whether it arrived, and the reply in it.
    static JOB: RefCell<Option<(std::sync::mpsc::Receiver<bool>, Option<String>)>> = const { RefCell::new(None) };
}

fn geometry(c: &Content) -> Geo {
    let (cx, pad, gap) = (px(WIDTH), px(15), px(8));
    let dc = unsafe { GetDC(null_mut()) };
    let f = draw::ui(14, 400);
    let body_h = if c.body.is_empty() {
        0
    } else {
        draw::height(dc, &c.body, cx - 2 * pad, &f, DT_WORDBREAK | DT_EDITCONTROL).min(px(84))
    };
    let close = RECT { left: cx - px(44), top: px(12), right: cx - px(14), bottom: px(40) };
    let title = RECT { left: pad, top: px(44), right: cx - pad, bottom: px(66) };
    let body = RECT { left: pad, top: title.bottom, right: cx - pad, bottom: title.bottom + body_h };
    let mut bottom = body.bottom;
    let bar = c.progress.as_ref().map(|p| {
        let row = RECT { left: pad, top: bottom + px(6), right: cx - pad, bottom: bottom + px(28) };
        bottom = row.bottom;
        let wide = draw::width(dc, &p.label, &f).min((cx - 2 * pad) / 2);
        let mid = (row.top + row.bottom) / 2;
        let left = row.right - if wide > 0 { wide + px(10) } else { 0 };
        (RECT { right: left, top: mid - px(2), bottom: mid + px(2), ..row }, RECT { left: row.right - wide, ..row })
    });
    let reply = c.reply.as_ref().map(|r| {
        let top = bottom + px(12);
        bottom = top + px(34);
        let wide = (draw::width(dc, send_label(&r.label), &draw::ui(14, 600)) + px(28)).min(px(130));
        let send = RECT { left: cx - pad - wide, top, right: cx - pad, bottom };
        (RECT { left: pad, right: send.left - gap, ..send }, send)
    });
    unsafe { ReleaseDC(null_mut(), dc) };
    let mut buttons = vec![];
    let n = c.buttons.len();
    for row in c.buttons.chunks(if n <= 3 { 3 } else { n.div_ceil(2) }) {
        let top = bottom + if buttons.is_empty() { px(12) } else { gap };
        bottom = top + px(34);
        let k = row.len() as i32;
        let wide = (cx - 2 * pad - gap * (k - 1)) / k;
        buttons.extend((0..k).map(|i| {
            let left = pad + i * (wide + gap);
            RECT { left, top, right: left + wide, bottom }
        }));
    }
    Geo { close, title, body, bar, reply, buttons, height: bottom + px(15) }
}

/// Some programs send only a picture for the button.
fn send_label(label: &str) -> &str {
    if label.trim().is_empty() { t!("Отправить", "Send", pt: "Enviar") } else { label }
}

fn field_back() -> u32 {
    pal().active
}

fn paint_card(dc: HDC, r: RECT, c: &Card) {
    let (p, t) = (pal(), winrust_common::style::tok());
    let back = draw::card();
    draw::fill(dc, &r, back);
    if !c.rounded {
        draw::fill(dc, &RECT { right: r.left + 1, ..r }, p.line);
        draw::fill(dc, &RECT { left: r.right - 1, ..r }, p.line);
        draw::fill(dc, &RECT { bottom: r.top + 1, ..r }, p.line);
        draw::fill(dc, &RECT { top: r.bottom - 1, ..r }, p.line);
    }
    let left = DT_LEFT | draw::ONE | DT_END_ELLIPSIS;
    let centre = DT_CENTER | draw::ONE | DT_END_ELLIPSIS;
    let top = RECT { left: px(15), top: px(12), right: px(33), bottom: px(40) };
    let (f, bold) = (draw::ui(14, 400), draw::ui(14, 600));
    if c.icon != 0 {
        bitmap(dc, c.icon as HBITMAP, top.left, (top.top + top.bottom - px(18)) / 2, px(18));
    } else {
        draw::glyph(dc, "\u{EA8F}", top, t.badge, 16);
    }
    let now = t!("сейчас", "now", pt: "agora");
    let when =
        RECT { left: c.geo.close.left - px(6) - draw::width(dc, now, &f), right: c.geo.close.left - px(6), ..top };
    let app = if c.what.by.is_empty() { c.app.clone() } else { format!("{}, {}", c.app, c.what.by) };
    draw::text(dc, &app, RECT { left: px(41), right: when.left - px(8), ..top }, p.dim, &f, left);
    draw::text(dc, now, when, p.dim, &f, DT_RIGHT | draw::ONE);
    if c.hot == Hot::Close {
        draw::round(dc, &c.geo.close, draw::corner(6), p.active, None);
    }
    draw::glyph(dc, "\u{E8BB}", c.geo.close, p.dim, 10);
    draw::text(dc, &c.what.title, c.geo.title, p.text, &draw::ui(15, 600), left);
    let flow = DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS;
    draw::text(dc, &c.what.body, c.geo.body, p.dim, &f, flow);
    if let (Some((bar, said)), Some(Progress { value, label })) = (c.geo.bar, &c.what.progress) {
        draw::gauge(dc, bar, value.unwrap_or(0.0));
        draw::text(dc, label, said, p.text, &f, DT_RIGHT | draw::ONE | DT_END_ELLIPSIS);
    }
    let accent = |r: &RECT, s: &str, hot: bool| {
        draw::round(dc, r, draw::corner(8), if hot { t.accent_hover } else { p.accent }, None);
        draw::text(dc, s, RECT { left: r.left + px(8), right: r.right - px(8), ..*r }, t.on_accent, &bold, centre);
    };
    if let (Some((field, send)), Some(reply)) = (&c.geo.reply, &c.what.reply) {
        draw::round(dc, field, draw::corner(8), field_back(), (c.hot == Hot::Field).then_some(p.dim));
        let icon = RECT { left: field.left + px(10), right: field.left + px(28), ..*field };
        draw::glyph(dc, "\u{E8BD}", icon, p.dim, 15);
        if c.edit == 0 {
            let hint =
                if reply.hint.is_empty() { t!("Ответить", "Reply", pt: "Responder") } else { &reply.hint };
            draw::text(
                dc,
                hint,
                RECT { left: field.left + px(FIELD_X), right: field.right - px(8), ..*field },
                p.dim,
                &f,
                left,
            );
        }
        accent(send, send_label(&reply.label), c.hot == Hot::Send);
    }
    for (i, (r, (label, _))) in c.geo.buttons.iter().zip(&c.what.buttons).enumerate() {
        let hot = c.hot == Hot::Button(i);
        if i == 0 && c.what.reply.is_none() {
            accent(r, label, hot);
        } else {
            draw::round(dc, r, draw::corner(8), if hot { p.line } else { p.active }, None);
            draw::text(dc, label, RECT { left: r.left + px(8), right: r.right - px(8), ..*r }, p.text, &f, centre);
        }
    }
}

const FIELD_X: i32 = 36; // where the text of the reply field begins

fn bitmap(dc: HDC, b: HBITMAP, x: i32, y: i32, size: i32) {
    unsafe {
        let mut info: BITMAP = std::mem::zeroed();
        GetObjectW(b, size_of::<BITMAP>() as i32, (&mut info as *mut BITMAP).cast());
        let mem = CreateCompatibleDC(dc);
        let old = SelectObject(mem, b);
        let how = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        AlphaBlend(dc, x, y, size, size, mem, 0, 0, info.bmWidth, info.bmHeight, how);
        SelectObject(mem, old);
        DeleteDC(mem);
    }
}

/// What another program's notification says now. Err: Windows no longer has it. None: it cannot be read at the moment.
fn read(from: &Source) -> Option<Result<Content, ()>> {
    let list = wpn::toasts(Some(from.id))?;
    let found = list.first().filter(|t| t.app == from.app).and_then(toast::content);
    Some(found.map(|c| c.only_working(from.class.is_some())).ok_or(()))
}

const FOLLOWED: u32 = WM_APP + 1; // lp = Box<Seen>

/// Windows' database as it was when looked at, and what the notification said then.
type Seen = (Option<Vec<u8>>, Option<Result<Content, ()>>);

/// Follows the program while the card is up: its progress moves, and a call that ended elsewhere takes the card along.
/// The reading is done in a thread.
fn follow(h: HWND) {
    let now = winrust_common::motion::now();
    if now < NEXT.get() {
        return;
    }
    let Some((from, old)) = CARD.with_borrow(|c| c.as_ref().and_then(|c| Some((c.from.clone()?, c.stamp.clone()))))
    else {
        return;
    };
    NEXT.set(u64::MAX); // one at a time; the answer sets the next
    let h = h as isize;
    std::thread::spawn(move || {
        let stamp = wpn::path().and_then(|p| wpn::stamp(&p));
        let what = if stamp == old { None } else { read(&from) };
        let seen = Box::into_raw(Box::new((stamp, what) as Seen));
        if unsafe { PostMessageW(h as HWND, FOLLOWED, 0, seen as LPARAM) } == 0 {
            drop(unsafe { Box::from_raw(seen) });
        }
    });
}

fn followed(h: HWND, (stamp, what): Seen) {
    NEXT.set(winrust_common::motion::now() + 500);
    let Some(what) = what else { return };
    let writing = CARD.with_borrow_mut(|c| {
        c.as_mut().is_some_and(|c| {
            c.stamp = stamp;
            c.edit != 0
        })
    });
    // what is being typed stays, even when the program took its notification back: the reply still finds it
    if writing {
        return;
    }
    let Ok(what) = what else { return leave(h) };
    let moved = CARD.with_borrow_mut(|c| {
        let c = c.as_mut().filter(|c| c.what != what)?;
        let geo = geometry(&what);
        let grown = geo.height - c.geo.height;
        (c.what, c.geo, c.hot) = (what, geo, Hot::None);
        c.y -= grown;
        if grown != 0 {
            c.fall = winrust_common::motion::Slide::NEW;
            c.fall.to(c.y as f32, 0.0);
        }
        Some((c.x, c.y, c.geo.height))
    });
    if let Some((x, y, height)) = moved {
        unsafe {
            SetWindowPos(h, null_mut(), x, y, px(WIDTH), height, SWP_NOZORDER | SWP_NOACTIVATE);
            InvalidateRect(h, null(), 0);
        }
    }
}

/// The text field takes the place of its drawing, and the keyboard.
fn write_reply(h: HWND) {
    let there = CARD.with_borrow(|c| c.as_ref().map_or(0, |c| c.edit)) as HWND;
    if !there.is_null() {
        unsafe {
            SetForegroundWindow(h);
            SetFocus(there);
        }
        return;
    }
    let Some(field) = CARD.with_borrow(|c| c.as_ref().filter(|c| c.edit == 0).and_then(|c| Some(c.geo.reply?.0)))
    else {
        return;
    };
    let e = ctl(h, "EDIT", "", ES_AUTOHSCROLL as u32, 0, 1);
    let high = px(20);
    let left = field.left + px(FIELD_X);
    place(e, left, (field.top + field.bottom - high) / 2, field.right - left - px(10), high);
    send(e, EM_LIMITTEXT, 2000, 0);
    CARD.with_borrow_mut(|c| c.as_mut().unwrap().edit = e as isize);
    unsafe {
        SetForegroundWindow(h);
        SetFocus(e);
        InvalidateRect(h, null(), 0);
    }
}

/// Does it and closes the card. The program may take a while to start, so it is told from a thread.
fn answer(h: HWND, act: Act, typed: Option<(String, String)>) {
    let Some((from, app, mut inputs, keeps)) = CARD.with_borrow(|c| {
        let c = c.as_ref().filter(|c| c.phase != Phase::Out)?;
        Some((c.from.clone(), c.app.clone(), c.what.inputs.clone(), c.what.keeps))
    }) else {
        return;
    };
    if let Act::Copy(s) = &act {
        copy(h, s);
    }
    // the click was ours: this lets the program come to the front
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    let reply = typed.as_ref().map(|t| format!("{app}: {}", t.1));
    inputs.extend(typed);
    let (done, wait) = std::sync::mpsc::channel();
    let lost = reply.clone();
    std::thread::spawn(move || {
        toast::start_com();
        let mut arrived = true;
        match (&act, &from) {
            (Act::Open(target), _) => open_target(null_mut(), target),
            (Act::App(args), Some(f)) => {
                arrived = f.class.is_some_and(|class| toast::activate(&f.app, &class, args, &inputs));
                if !arrived && reply.is_none() {
                    open_target(null_mut(), &format!(r"shell:AppsFolder\{}", f.app));
                    arrived = true;
                }
            }
            _ => {}
        }
        if let Some(f) = from
            && arrived
            && !(keeps && matches!(act, Act::App(_)))
        {
            toast::forget(&[f.id]);
        }
        let _ = done.send(arrived);
    });
    JOB.set(Some((wait, lost)));
    leave(h);
}

fn send_reply(h: HWND) {
    let Some((reply, edit)) = CARD.with_borrow(|c| c.as_ref().and_then(|c| Some((c.what.reply.clone()?, c.edit))))
    else {
        return;
    };
    if edit == 0 {
        return write_reply(h);
    }
    let s = text(edit as HWND);
    if !s.trim().is_empty() {
        answer(h, reply.act, Some((reply.id, s)));
    }
}

fn set_layered(h: HWND, on: bool, alpha: u8) {
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let ex = if on { ex | WS_EX_LAYERED as isize } else { ex & !(WS_EX_LAYERED as isize) };
        SetWindowLongPtrW(h, GWL_EXSTYLE, ex);
        if on {
            SetLayeredWindowAttributes(h, 0, alpha, LWA_ALPHA);
        }
    }
}

fn leave(h: HWND) {
    let started = CARD.with_borrow_mut(|c| match c {
        Some(c) if c.phase != Phase::Out => {
            c.phase = Phase::Out;
            c.since = Instant::now();
            true
        }
        _ => false,
    });
    if started {
        unsafe { KillTimer(h, 1) };
        winrust_common::motion::frame(h, 1);
        set_layered(h, true, 255);
    }
}

/// Where this card belongs: on the next one below it, or at the bottom of the screen once that one is gone.
fn resting(h: HWND, y: i32) -> i32 {
    let class = w("wintools-toast");
    let mut area: RECT = unsafe { std::mem::zeroed() };
    unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0) };
    let (mut floor, mut other) = (area.bottom, null_mut());
    loop {
        other = unsafe { FindWindowExW(null_mut(), other, class.as_ptr(), null()) };
        if other.is_null() {
            break;
        }
        let mut r: RECT = unsafe { std::mem::zeroed() };
        if other != h && unsafe { GetWindowRect(other, &mut r) } != 0 && r.top > y {
            floor = floor.min(r.top);
        }
    }
    (floor - px(12) - client(h).1).max(area.top)
}

fn tick(h: HWND) {
    let Some((phase, since, last, x, y, hover)) =
        CARD.with_borrow(|c| c.as_ref().map(|c| (c.phase, c.since, c.last, c.x, c.y, c.hover)))
    else {
        return;
    };
    let ms = since.elapsed().as_secs_f32() * 1000.0;
    let moving = anim::enabled();
    let place = |dx: f32, alpha: f32| unsafe {
        SetWindowPos(
            h,
            null_mut(),
            x + (dx * px(1) as f32) as i32,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        SetLayeredWindowAttributes(h, 0, (alpha.clamp(0.0, 1.0) * 255.0) as u8, LWA_ALPHA);
    };
    match phase {
        Phase::In => {
            let t = if moving { anim::ease(ms / IN_MS) } else { 1.0 };
            place((1.0 - t) * 24.0, t);
            if t < 1.0 {
                winrust_common::motion::frame(h, 1);
            } else {
                unsafe { SetTimer(h, 1, 30, None) }; // counts the time left; it waits while the pointer is over the card
                // plain again, so Windows 11 rounds the corners
                set_layered(h, false, 255);
                CARD.with_borrow_mut(|c| {
                    if let Some(c) = c {
                        (c.phase, c.last) = (Phase::Shown, Instant::now());
                    }
                });
                unsafe { InvalidateRect(h, null(), 0) };
            }
        }
        Phase::Shown => {
            follow(h);
            // it may have moved, or be on its way out
            let Some((y, false)) = CARD.with_borrow(|c| c.as_ref().map(|c| (c.y, c.phase == Phase::Out))) else {
                return;
            };
            let dt = if hover { 0.0 } else { last.elapsed().as_secs_f32() * 1000.0 };
            let done = CARD.with_borrow_mut(|c| {
                let c = c.as_mut().unwrap();
                (c.shown, c.last) = (c.shown + dt, Instant::now());
                !c.what.stays && c.edit == 0 && c.shown >= if c.what.long { LONG_MS } else { LIFE_MS }
            });
            let to = resting(h, y);
            let now = CARD.with_borrow_mut(|c| {
                c.as_mut().map_or(y, |c| {
                    c.y = c.fall.to(to as f32, winrust_common::motion::MEDIUM).round() as i32;
                    c.y
                })
            });
            if now != y {
                unsafe { SetWindowPos(h, null_mut(), x, now, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
                winrust_common::motion::frame(h, 1);
            }
            if done {
                leave(h);
            }
        }
        Phase::Out => {
            let t = if moving { (ms / OUT_MS).min(1.0) } else { 1.0 };
            let q = winrust_common::motion::leave(t);
            place(q * 24.0, 1.0 - q);
            if t >= 1.0 {
                unsafe { DestroyWindow(h) };
            } else {
                winrust_common::motion::frame(h, 1);
            }
        }
    }
}

fn hit(c: &Card, at: (i32, i32)) -> Hot {
    if draw::inside(&c.geo.close, at) {
        return Hot::Close;
    }
    if let Some((field, send)) = &c.geo.reply {
        if draw::inside(field, at) {
            return Hot::Field;
        }
        if draw::inside(send, at) {
            return Hot::Send;
        }
    }
    c.geo.buttons.iter().position(|r| draw::inside(r, at)).map_or(Hot::Card, Hot::Button)
}

unsafe extern "system" fn toast_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            draw::paint(h, |dc, r| CARD.with_borrow(|c| c.as_ref().map(|c| paint_card(dc, r, c))).unwrap_or(()))
        }
        WM_TIMER => tick(h),
        FOLLOWED => followed(h, *unsafe { Box::from_raw(lp as *mut Seen) }),
        WM_MOUSEACTIVATE => {
            let writing = CARD.with_borrow(|c| c.as_ref().is_some_and(|c| c.edit != 0));
            return if writing { MA_ACTIVATE } else { MA_NOACTIVATE } as LRESULT;
        }
        WM_MOUSEMOVE => {
            let at = draw::point(lp);
            let changed = CARD.with_borrow_mut(|c| {
                let c = c.as_mut()?;
                let hot = hit(c, at);
                let changed = !c.hover || c.hot != hot;
                (c.hover, c.hot) = (true, hot);
                Some((changed, hot))
            });
            if let Some((changed, hot)) = changed {
                if hot != Hot::Card {
                    draw::hand();
                }
                if changed {
                    draw::track_leave(h);
                    unsafe { InvalidateRect(h, null(), 0) };
                }
            }
        }
        WM_MOUSELEAVE => {
            CARD.with_borrow_mut(|c| {
                if let Some(c) = c {
                    (c.hover, c.hot, c.last) = (false, Hot::None, Instant::now());
                }
            });
            unsafe { InvalidateRect(h, null(), 0) };
        }
        WM_LBUTTONUP => {
            let Some((hot, act)) = CARD.with_borrow(|c| {
                let c = c.as_ref()?;
                let hot = hit(c, draw::point(lp));
                let act = match hot {
                    Hot::Button(i) => c.what.buttons.get(i).map(|b| b.1.clone()),
                    Hot::Card => c.what.click.clone(),
                    _ => None,
                };
                Some((hot, act.unwrap_or(Act::Close)))
            }) else {
                return 0;
            };
            match hot {
                Hot::Field => write_reply(h),
                Hot::Send => send_reply(h),
                // a click beside the field while writing would lose the text
                Hot::Card if CARD.with_borrow(|c| c.as_ref().is_some_and(|c| c.edit != 0)) => {}
                _ => answer(h, act, None),
            }
        }
        WM_CTLCOLOREDIT => {
            thread_local!(static BRUSH: HBRUSH = unsafe { CreateSolidBrush(field_back()) });
            unsafe {
                SetTextColor(wp as HDC, pal().text);
                SetBkColor(wp as HDC, field_back());
            }
            return BRUSH.with(|b| *b as LRESULT);
        }
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

/// Shows the card and waits until it is gone; a reply that did not arrive comes back.
fn show(app: String, icon: isize, what: Content, from: Option<Source>) -> Option<String> {
    // stacked above the cards already on screen; two that start together take turns to look
    let class = w("wintools-toast");
    let turn = unsafe { CreateMutexW(null(), 0, w("WinRust.toast.place").as_ptr()) };
    unsafe { WaitForSingleObject(turn, INFINITE) };
    let mut highest: Option<i32> = None;
    let mut other = null_mut();
    loop {
        other = unsafe { FindWindowExW(null_mut(), other, class.as_ptr(), null()) };
        if other.is_null() {
            break;
        }
        let mut r: RECT = unsafe { std::mem::zeroed() };
        unsafe { GetWindowRect(other, &mut r) };
        highest = Some(highest.map_or(r.top, |t| t.min(r.top)));
    }
    let geo = geometry(&what);
    let h = window(
        "wintools-toast",
        &what.title,
        WIDTH,
        100,
        toast_proc,
        WS_POPUP | WS_CLIPCHILDREN,
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
    );
    let p = pal();
    let rounded = unsafe {
        let (round, border) = (2u32, p.line);
        DwmSetWindowAttribute(h, 34, (&border as *const u32).cast(), 4);
        DwmSetWindowAttribute(h, 33, (&round as *const u32).cast(), 4) == 0
    };
    let mut area: RECT = unsafe { std::mem::zeroed() };
    unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0) };
    let gap = px(12);
    let x = area.right - gap - px(WIDTH);
    let height = geo.height;
    let mut y = highest.unwrap_or(area.bottom) - gap - height;
    if y < area.top {
        y = area.bottom - gap - height;
    }
    let now = Instant::now();
    let mut fall = winrust_common::motion::Slide::NEW;
    fall.to(y as f32, 0.0);
    CARD.set(Some(Card {
        fall,
        app,
        icon,
        what,
        from,
        edit: 0,
        stamp: None,
        geo,
        phase: Phase::In,
        since: now,
        last: now,
        shown: 0.0,
        x,
        y,
        hover: false,
        hot: Hot::None,
        rounded,
    }));
    unsafe {
        SetLayeredWindowAttributes(h, 0, 0, LWA_ALPHA);
        SetWindowPos(h, HWND_TOPMOST, x + px(24), y, px(WIDTH), height, SWP_NOACTIVATE);
        ShowWindow(h, SW_SHOWNOACTIVATE);
        ReleaseMutex(turn);
        winrust_common::motion::frame(h, 1);
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if m.message == WM_TIMER && crate::anim::tick(m.hwnd, m.wParam) {
                continue;
            }
            let edit = CARD.with_borrow(|c| c.as_ref().map_or(0, |c| c.edit));
            if m.message == WM_KEYDOWN && edit != 0 && m.hwnd as isize == edit {
                match m.wParam as u16 {
                    VK_RETURN => {
                        send_reply(h);
                        continue;
                    }
                    VK_ESCAPE => {
                        leave(h);
                        continue;
                    }
                    _ => {}
                }
            }
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    CARD.set(None);
    // a program that hangs does not keep us here
    let (wait, reply) = JOB.take()?;
    let arrived = wait.recv_timeout(std::time::Duration::from_secs(45)).unwrap_or(false);
    reply.filter(|_| !arrived)
}

/// Another program's notification, by its number in Windows' list.
fn foreign(id: u32) {
    toast::start_com();
    // Windows may hold the file for a moment
    let list = (0..10).find_map(|i| {
        if i > 0 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        wpn::toasts(Some(id))
    });
    let Some(t) = list.and_then(|l| l.into_iter().next()) else { return };
    let from = Source { id, class: toast::activator(&t.app), app: t.app.clone() };
    let Some(what) = toast::content(&t).map(|c| c.only_working(from.class.is_some())) else { return };
    let app = toast::name(&t.app);
    let icon = toast::icon(&t.app, px(18)).unwrap_or(0);
    if let Some(lost) = show(app, icon, what, Some(from)) {
        let buttons = vec![
            (t!("Копировать", "Copy", pt: "Copiar").to_string(), Act::Copy(lost.clone())),
            (t!("Закрыть", "Dismiss", pt: "Dispensar").to_string(), Act::Close),
        ];
        let title = t!("Программа не подтвердила ответ", "The program did not confirm the reply", pt: "O programa não confirmou a resposta").to_string();
        show("WinRust".into(), 0, Content { title, body: lost, buttons, stays: true, ..Content::default() }, None);
    }
}

/// WinRust's own: the title, the text and perhaps something to open.
fn own(title: &str, body: &str, open: Option<String>) {
    let buttons = open.iter().flat_map(|o| {
        [
            (t!("Открыть", "Open", pt: "Abrir").to_string(), Act::Open(o.clone())),
            (t!("Закрыть", "Dismiss", pt: "Dispensar").to_string(), Act::Close),
        ]
    });
    let buttons = buttons.collect();
    let click = open.map(Act::Open);
    show(
        "WinRust".into(),
        0,
        Content { title: title.into(), body: body.into(), buttons, click, ..Content::default() },
        None,
    );
}

// ---------------------------------------------------------------- the notification centre

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Day(String),
    Note { time: String, title: String, text: String, open: String },
    From { id: u32, app: String, aumid: String, time: String, title: String, text: String },
}

/// "2026-12-14" -> Today / Yesterday / 14.12.2026.
pub fn date_label(date: &str, today: &str, yesterday: &str) -> String {
    if date == today {
        return t!("Сегодня", "Today", pt: "Hoje").into();
    }
    if date == yesterday {
        return t!("Вчера", "Yesterday", pt: "Ontem").into();
    }
    let mut f = date.split('-');
    match (f.next(), f.next(), f.next()) {
        (Some(y), Some(m), Some(d)) => tf!("{d}.{m}.{y}", "{y}-{m}-{d}", pt: "{d}/{m}/{y}"),
        _ => date.into(),
    }
}

/// The newest 300 of WinRust's history and of the other programs' notifications (with their full time), a day heading
/// before each day.
pub fn entries(all: &str, others: Vec<(String, Entry)>, today: &str, yesterday: &str) -> Vec<Entry> {
    let own = all.lines().rev().filter(|l| !l.trim().is_empty()).take(300).map(|l| {
        let mut f = l.splitn(4, '\t');
        let time = f.next().unwrap_or("").to_string();
        let mut next = || f.next().unwrap_or("").to_string();
        let (title, text, open) = (next(), next(), next());
        let at = time.get(11..).unwrap_or(&time).to_string();
        (time, Entry::Note { time: at, title, text, open })
    });
    let mut v: Vec<_> = own.chain(others).collect();
    v.sort_by(|a, b| b.0.cmp(&a.0)); // stable: the same minute stays in order
    let (mut out, mut day) = (vec![], None);
    for (time, e) in v.into_iter().take(300) {
        let date = time.get(..10).unwrap_or("").to_string();
        if day.as_ref() != Some(&date) {
            out.push(Entry::Day(date_label(&date, today, yesterday)));
            day = Some(date);
        }
        out.push(e);
    }
    out
}

/// The other programs' notifications that Windows still keeps.
fn others() -> Vec<(String, Entry)> {
    toast::start_com();
    let mut names: std::collections::HashMap<String, String> = Default::default();
    let list = wpn::toasts(None).unwrap_or_default();
    list.into_iter()
        .filter_map(|t| {
            let c = toast::content(&t)?;
            let app = names.entry(t.app.clone()).or_insert_with(|| toast::name(&t.app)).clone();
            let time = local_stamp(t.at);
            let at = time.get(11..).unwrap_or("").to_string();
            Some((time, Entry::From { id: t.id, app, aumid: t.app, time: at, title: c.title, text: c.body }))
        })
        .collect()
}

fn local_stamp(at: i64) -> String {
    let utc = FILETIME { dwLowDateTime: at as u32, dwHighDateTime: (at >> 32) as u32 };
    let (mut st, mut here): (SYSTEMTIME, SYSTEMTIME) = unsafe { std::mem::zeroed() };
    unsafe {
        FileTimeToSystemTime(&utc, &mut st);
        SystemTimeToTzSpecificLocalTime(null(), &st, &mut here);
    }
    stamp(&here)
}

/// Opens what a line of the centre is about.
fn open_entry(h: HWND, e: Entry) {
    match e {
        Entry::Note { open, .. } if !open.is_empty() => open_target(h, &open),
        Entry::From { id, aumid, .. } => {
            unsafe { AllowSetForegroundWindow(ASFW_ANY) };
            let h = h as isize;
            std::thread::spawn(move || {
                toast::start_com();
                let click = wpn::toasts(Some(id)).and_then(|v| toast::content(v.first()?)?.click);
                let done = match click {
                    Some(Act::Open(o)) => {
                        open_target(null_mut(), &o);
                        true
                    }
                    Some(Act::App(args)) => {
                        toast::activator(&aumid).is_some_and(|c| toast::activate(&aumid, &c, &args, &[]))
                    }
                    _ => false,
                };
                if !done {
                    open_target(null_mut(), &format!(r"shell:AppsFolder\{aumid}"));
                }
                toast::forget(&[id]);
                unsafe { PostMessageW(h as HWND, RELOAD, 0, 0) };
            });
        }
        _ => {}
    }
}

const HEAD: i32 = theme::HEAD + 50;
const LIST_ID: usize = 1;
const RELOAD: u32 = WM_APP + 1;
const LOADED: u32 = WM_APP + 2; // lp = Box<Vec<Entry>>

thread_local! {
    static LIST: Cell<isize> = const { Cell::new(0) };
    static ENTRIES: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    static HOT: Cell<u8> = const { Cell::new(0) }; // 1 the switch, 2 clear
    static KNOB_T: Cell<u64> = const { Cell::new(0) }; // when it last moved
    static KNOB: Cell<f32> = const { Cell::new(0.0) }; // 0 off .. 1 on, moving towards quiet()
}

fn quiet_label() -> &'static str {
    t!("Не беспокоить", "Do not disturb", pt: "Não perturbe")
}

fn clear_label() -> &'static str {
    t!("Очистить всё", "Clear all", pt: "Limpar tudo")
}

/// (switch with its label, the switch itself, clear button).
fn controls(h: HWND) -> (RECT, RECT, RECT) {
    let (cx, _) = client(h);
    // a row under the title: the switch on the left, clearing on the right
    let (top, bottom) = (px(theme::HEAD + 4), px(theme::HEAD + 38));
    let clear =
        RECT { left: cx - px(20) - text_width(clear_label(), 14, 400) - px(28), top, right: cx - px(20), bottom };
    let x = px(24) + text_width(quiet_label(), 14, 400) + px(12);
    let pill = RECT { left: x, top: top + px(7), right: x + px(40), bottom: bottom - px(7) };
    let area = RECT { left: px(16), top, right: pill.right + px(4), bottom };
    (area, pill, clear)
}

fn paint_centre(h: HWND, dc: HDC, r: RECT) {
    let p = pal();
    let (area, pill, clear) = controls(h);
    let ui = draw::ui(14, 400);
    let one = DT_LEFT | draw::ONE;
    draw::text(dc, quiet_label(), RECT { left: px(24), right: pill.left - px(10), ..area }, p.text, &ui, one);
    let k = winrust_common::motion::blade(KNOB.get());
    let mix = anim::mix;
    let tall = pill.bottom - pill.top;
    draw::round(dc, &pill, tall, mix(p.bg, p.accent, k), Some(mix(p.dim, p.accent, k)));
    let d = tall - px(8) + if HOT.get() == 1 { px(2) } else { 0 };
    let kx = pill.left + px(4) + (((pill.right - pill.left) - px(8) - d) as f32 * k) as i32;
    let ky = (pill.top + pill.bottom - d) / 2;
    draw::round(
        dc,
        &RECT { left: kx, top: ky, right: kx + d, bottom: ky + d },
        d,
        mix(p.dim, draw::on(p.accent), k),
        None,
    );
    if HOT.get() == 2 {
        draw::round(dc, &clear, px(12), p.hover, None);
    }
    draw::text(dc, clear_label(), clear, p.text, &ui, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    if ENTRIES.with_borrow(Vec::is_empty) {
        let mid = (px(HEAD) + r.bottom) / 2;
        draw::glyph(dc, "\u{EA8F}", RECT { top: mid - px(90), bottom: mid - px(20), ..r }, mix(p.dim, p.bg, 0.3), 40);
        draw::text(
            dc,
            t!("Уведомлений нет", "No notifications", pt: "Nenhum aviso"),
            RECT { top: mid - px(10), bottom: mid + px(18), ..r },
            p.text,
            &draw::ui(17, 600),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        let sub = t!("Здесь появятся уведомления программ", "Notifications from your programs will appear here", pt: "Os avisos dos seus programas aparecem aqui");
        draw::text(
            dc,
            sub,
            RECT { top: mid + px(20), bottom: mid + px(44), ..r },
            p.dim,
            &ui,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }
}

fn draw_entry(d: &DRAWITEMSTRUCT) {
    let Some(e) = ENTRIES.with_borrow(|v| v.get(d.itemID as usize).cloned()) else { return };
    let selected = d.itemState & ODS_SELECTED != 0;
    let (e, app) = match e {
        Entry::From { app, time, title, text, .. } => (Entry::Note { time, title, text, open: "app".into() }, app),
        e => (e, "WinRust".to_string()),
    };
    draw::buffered(d.hDC, d.rcItem, |dc, r| {
        let p = pal();
        draw::fill(dc, &r, p.bg);
        match e {
            Entry::Day(s) => draw::text(
                dc,
                &s,
                RECT { left: r.left + px(6), top: r.top + px(12), ..r },
                p.dim,
                &draw::ui(14, 600),
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            ),
            Entry::From { .. } => {}
            Entry::Note { time, title, text, open } => {
                let card = RECT { top: r.top + px(4), bottom: r.bottom - px(4), right: r.right - px(4), ..r };
                draw::round(dc, &card, px(16), draw::card(), Some(if selected { p.accent } else { p.line }));
                let tile = RECT {
                    left: card.left + px(16),
                    top: card.top + px(16),
                    right: card.left + px(48),
                    bottom: card.top + px(48),
                };
                draw::glyph(dc, "\u{EA8F}", tile, winrust_common::style::tok().badge, 20);
                let small = draw::ui(13, 400);
                let time = format!("{app}, {time}");
                let tw = draw::width(dc, &time, &small).min((card.right - card.left) / 2);
                let row = RECT { top: card.top + px(12), bottom: card.top + px(36), ..card };
                draw::text(
                    dc,
                    &time,
                    RECT { left: card.right - px(16) - tw, right: card.right - px(16), ..row },
                    p.dim,
                    &small,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
                let x = card.left + px(62);
                let head = RECT { left: x, right: card.right - px(28) - tw, ..row };
                draw::text(
                    dc,
                    &title,
                    head,
                    p.text,
                    &draw::ui(14, 600),
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
                let right = if open.is_empty() { card.right - px(16) } else { card.right - px(42) };
                let body = RECT { left: x, top: card.top + px(38), right, bottom: card.bottom - px(10) };
                draw::text(
                    dc,
                    &text,
                    body,
                    anim::mix(p.text, p.bg, 0.3),
                    &draw::ui(14, 400),
                    DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS,
                );
                if !open.is_empty() {
                    // double click opens it
                    draw::glyph(
                        dc,
                        "\u{E8A7}",
                        RECT {
                            left: card.right - px(38),
                            top: card.bottom - px(34),
                            right: card.right - px(12),
                            bottom: card.bottom - px(10),
                        },
                        p.dim,
                        13,
                    );
                }
            }
        }
    });
}

/// Reads everything in a thread: naming the programs takes the shell a while.
fn load(h: HWND) {
    let h = h as isize;
    std::thread::spawn(move || {
        let all = history().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        let today = now()[..10].to_string();
        let list = Box::into_raw(Box::new(entries(&all, others(), &today, &yesterday())));
        if unsafe { PostMessageW(h as HWND, LOADED, 0, list as LPARAM) } == 0 {
            drop(unsafe { Box::from_raw(list) });
        }
    });
}

fn loaded(h: HWND, new: Vec<Entry>) {
    if ENTRIES.with_borrow(|e| *e == new) {
        return;
    }
    ENTRIES.set(new);
    let list = LIST.get() as HWND;
    send(list, WM_SETREDRAW, 0, 0);
    send(list, LB_RESETCONTENT, 0, 0);
    for _ in 0..ENTRIES.with_borrow(Vec::len) {
        send(list, LB_ADDSTRING, 0, 0);
    }
    send(list, WM_SETREDRAW, 1, 0);
    unsafe {
        ShowWindow(list, if ENTRIES.with_borrow(Vec::is_empty) { SW_HIDE } else { SW_SHOW });
        InvalidateRect(list, null(), 1);
        InvalidateRect(h, null(), 0);
    }
}

fn toggle_quiet(h: HWND) {
    if let Some(p) = quiet_flag() {
        if quiet() {
            let _ = std::fs::remove_file(p);
        } else {
            let _ = p.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(p, b"");
        }
    }
    KNOB_T.set(winrust_common::motion::now());
    winrust_common::motion::frame(h, 3);
}

fn knob_step(h: HWND) {
    let target = if quiet() { 1.0 } else { 0.0 };
    let now = winrust_common::motion::now();
    let dt = now.saturating_sub(KNOB_T.replace(now)) as f32;
    let k = winrust_common::motion::step(
        KNOB.get(),
        target,
        dt,
        winrust_common::motion::QUICK,
        winrust_common::motion::QUICK,
    );
    KNOB.set(k);
    let (area, ..) = controls(h);
    unsafe {
        InvalidateRect(h, &area, 0);
        if k != target {
            winrust_common::motion::frame(h, 3);
        }
    }
}

unsafe extern "system" fn centre_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            theme::own_paint(h, paint_centre);
            let style = WS_VSCROLL | (LBS_OWNERDRAWVARIABLE | LBS_NOINTEGRALHEIGHT | LBS_NOTIFY) as u32;
            LIST.set(ctl(h, "LISTBOX", "", style, 0, LIST_ID) as isize);
            show_if(LIST.get() as HWND, false); // until something is read
            KNOB.set(if quiet() { 1.0 } else { 0.0 });
            load(h);
        }
        WM_SIZE => {
            let (cx, cy) = client(h);
            place(LIST.get() as HWND, px(16), px(HEAD), cx - px(24), cy - px(HEAD) - px(12));
            unsafe { InvalidateRect(h, null(), 0) };
        }
        WM_MEASUREITEM => {
            let m = unsafe { &mut *(lp as *mut MEASUREITEMSTRUCT) };
            let day = ENTRIES.with_borrow(|e| matches!(e.get(m.itemID as usize), Some(Entry::Day(_))));
            m.itemHeight = px(if day { 38 } else { 96 }) as u32;
            return 1;
        }
        WM_DRAWITEM => {
            draw_entry(unsafe { &*(lp as *const DRAWITEMSTRUCT) });
            return 1;
        }
        WM_ACTIVATE if wp & 0xffff != 0 => load(h),
        RELOAD => load(h),
        LOADED => loaded(h, *unsafe { Box::from_raw(lp as *mut Vec<Entry>) }),
        WM_TIMER if wp == 3 => knob_step(h),
        WM_MOUSEMOVE => {
            let at = draw::point(lp);
            let (area, _, clear) = controls(h);
            let hot = if draw::inside(&area, at) {
                1
            } else if draw::inside(&clear, at) {
                2
            } else {
                0
            };
            if hot != 0 {
                draw::hand();
            }
            if hot != HOT.get() {
                HOT.set(hot);
                draw::track_leave(h);
                unsafe { InvalidateRect(h, null(), 0) };
            }
        }
        WM_MOUSELEAVE => {
            HOT.set(0);
            unsafe { InvalidateRect(h, null(), 0) };
        }
        WM_LBUTTONUP => match HOT.get() {
            1 => toggle_quiet(h),
            2 if !ENTRIES.with_borrow(Vec::is_empty)
                && confirm(
                    h,
                    t!("Удалить все уведомления?", "Delete all notifications?", pt: "Apagar todos os avisos?"),
                ) =>
            {
                if let Some(p) = history() {
                    let _ = std::fs::remove_file(p);
                }
                let ids: Vec<u32> = ENTRIES.with_borrow(|e| {
                    e.iter().filter_map(|e| if let Entry::From { id, .. } = e { Some(*id) } else { None }).collect()
                });
                let back = h as isize;
                std::thread::spawn(move || {
                    toast::start_com();
                    toast::forget(&ids);
                    unsafe { PostMessageW(back as HWND, RELOAD, 0, 0) };
                });
            }
            _ => {}
        },
        WM_COMMAND if wp & 0xffff == LIST_ID && (wp >> 16) as u32 == LBN_DBLCLK => {
            let i = send(LIST.get() as HWND, LB_GETCURSEL, 0, 0);
            if let Some(e) = ENTRIES.with_borrow(|e| e.get(i.max(0) as usize).cloned()) {
                open_entry(h, e);
            }
        }
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

pub fn run(args: &[String]) {
    let Some(title) = args.first() else {
        let h = window(
            "wintools-notify",
            t!("Уведомления", "Notifications", pt: "Notificações"),
            520,
            660,
            centre_proc,
            MAIN,
            0,
        );
        return crate::gui::run(h, &[]);
    };
    if title == "--toast" {
        if let Some(id) = args.get(1).and_then(|s| s.parse().ok())
            && !quiet()
        {
            foreign(id);
        }
        return;
    }
    let (body, open) = split_open(&args[1..]);
    if let Some(p) = history() {
        let _ = p.parent().map(std::fs::create_dir_all);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = f.write_all(line(&now(), title, &body, open.as_deref()).as_bytes());
        }
    }
    if !quiet() {
        own(title, &body, open);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_history_line_stays_one_line() {
        assert_eq!(line("t", "a\tb", "c\r\nd", None), "t\ta b\tc  d\t\n");
        let args = |a: &[&str]| split_open(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(args(&["a", "b", "--open", "c:/x"]), ("a b".into(), Some("c:/x".into())));
        assert_eq!(args(&["a", "--open"]), ("a".into(), None));
    }

    #[test]
    fn groups_by_day_newest_first() {
        let all = "2026-12-12 10:00\tOld\tx\n2026-12-13 09:00\tY\ty\tC:\\a\n2026-12-14 08:00\tNew\tz\t\n";
        let e = entries(all, vec![], "2026-12-14", "2026-12-13");
        let note = |t: &str, ti: &str, x: &str, o: &str| Entry::Note {
            time: t.into(),
            title: ti.into(),
            text: x.into(),
            open: o.into(),
        };
        assert_eq!(
            e,
            [
                Entry::Day("Сегодня".into()),
                note("08:00", "New", "z", ""),
                Entry::Day("Вчера".into()),
                note("09:00", "Y", "y", "C:\\a"),
                Entry::Day("12.12.2026".into()),
                note("10:00", "Old", "x", ""),
            ]
        );
    }
}
