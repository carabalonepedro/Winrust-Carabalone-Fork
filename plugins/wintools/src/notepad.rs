//! Tabs of RichEdit controls in plain-text mode: many-step undo and redo, find and replace, zoom, font and printing.
use crate::{
    draw::{self, ONE},
    gui::*,
    richedit::*,
    theme,
};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Globalization::{CP_ACP, MultiByteToWideChar, WideCharToMultiByte},
    Graphics::Gdi::*,
    Storage::Xps::*,
    System::LibraryLoader::LoadLibraryW,
    UI::{
        Controls::Dialogs::*,
        Shell::{DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryFileW, HDROP, SetWindowSubclass},
    },
};
use winrust_common::{style::pal, t, tf};

const MAX: u64 = 50 << 20;

/// How the file was stored; saving keeps it, so opening and saving changes nothing else.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Enc {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Ansi,
}

fn ansi_to_string(b: &[u8]) -> String {
    if b.is_empty() {
        return String::new();
    }
    unsafe {
        let n = MultiByteToWideChar(CP_ACP, 0, b.as_ptr(), b.len() as i32, std::ptr::null_mut(), 0);
        let mut u = vec![0u16; n.max(0) as usize];
        MultiByteToWideChar(CP_ACP, 0, b.as_ptr(), b.len() as i32, u.as_mut_ptr(), n);
        String::from_utf16_lossy(&u)
    }
}

/// None when the ANSI code page cannot hold the text.
fn string_to_ansi(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() {
        return Some(vec![]);
    }
    let u: Vec<u16> = s.encode_utf16().collect();
    let mut b = vec![0u8; u.len() * 4];
    let n = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            0,
            u.as_ptr(),
            u.len() as i32,
            b.as_mut_ptr(),
            b.len() as i32,
            std::ptr::null(),
            std::ptr::null_mut(),
        )
    };
    b.truncate(n.max(0) as usize);
    // a UTF-8 system code page forbids the used-default flag, so compare the way back instead
    (n > 0 && ansi_to_string(&b) == s).then_some(b)
}

/// None = not a text file.
pub fn decode(b: &[u8]) -> Option<(String, Enc)> {
    let utf16 = |b: &[u8], f: fn([u8; 2]) -> u16| {
        b.len()
            .is_multiple_of(2)
            .then(|| String::from_utf16(&b.chunks(2).map(|c| f([c[0], c[1]])).collect::<Vec<_>>()).ok())
            .flatten()
    };
    let r = match b {
        [0xEF, 0xBB, 0xBF, rest @ ..] => (String::from_utf8(rest.to_vec()).ok()?, Enc::Utf8Bom),
        [0xFF, 0xFE, rest @ ..] => (utf16(rest, u16::from_le_bytes)?, Enc::Utf16Le),
        [0xFE, 0xFF, rest @ ..] => (utf16(rest, u16::from_be_bytes)?, Enc::Utf16Be),
        _ => match std::str::from_utf8(b) {
            Ok(s) => (s.to_string(), Enc::Utf8),
            Err(_) => (ansi_to_string(b), Enc::Ansi),
        },
    };
    (!r.0.contains('\0')).then_some(r)
}

pub fn encode(s: &str, e: Enc) -> Option<Vec<u8>> {
    Some(match e {
        Enc::Utf8 => s.as_bytes().to_vec(),
        Enc::Utf8Bom => [&[0xEF, 0xBB, 0xBF], s.as_bytes()].concat(),
        Enc::Utf16Le => [0xFF, 0xFE].into_iter().chain(s.encode_utf16().flat_map(u16::to_le_bytes)).collect(),
        Enc::Utf16Be => [0xFE, 0xFF].into_iter().chain(s.encode_utf16().flat_map(u16::to_be_bytes)).collect(),
        Enc::Ansi => string_to_ansi(s)?,
    })
}

/// Where `needle` stands in `text`, in any case: (start, end) in UTF-16 units, the way RichEdit counts.
pub fn matches(text: &str, needle: &str) -> Vec<(i32, i32)> {
    let low = |c: char| c.to_lowercase().next().unwrap_or(c);
    let n: Vec<char> = needle.chars().map(low).collect();
    let t: Vec<char> = text.chars().collect();
    let (mut out, mut i, mut at) = (vec![], 0, 0);
    let wide = |c: &[char]| c.iter().map(|c| c.len_utf16() as i32).sum::<i32>();
    while i < t.len() {
        if !n.is_empty() && t.len() - i >= n.len() && t[i..i + n.len()].iter().map(|&c| low(c)).eq(n.iter().copied()) {
            let len = wide(&t[i..i + n.len()]);
            out.push((at, at + len));
            (i, at) = (i + n.len(), at + len);
        } else {
            at += t[i].len_utf16() as i32;
            i += 1;
        }
    }
    out
}

/// `text` with every one of `found` replaced.
pub fn replace_all(text: &str, found: &[(i32, i32)], with: &str) -> String {
    let t: Vec<u16> = text.encode_utf16().collect();
    let with: Vec<u16> = with.encode_utf16().collect();
    let (mut out, mut at) = (Vec::with_capacity(t.len()), 0);
    for &(a, b) in found {
        out.extend_from_slice(&t[at..a as usize]);
        out.extend_from_slice(&with);
        at = b as usize;
    }
    out.extend_from_slice(&t[at..]);
    String::from_utf16_lossy(&out)
}

/// Writes beside the target and renames over it: a failed write leaves the old file whole.
pub fn write_atomic(p: &Path, b: &[u8]) -> std::io::Result<()> {
    let mut tmp = p.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let r = std::fs::write(&tmp, b).and_then(|_| std::fs::rename(&tmp, p));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

#[derive(Clone)]
struct Doc {
    edit: isize,
    tab: isize,
    path: Option<PathBuf>,
    enc: Enc,
    lf: bool, // the file used bare \n
}

thread_local! {
    static DOCS: RefCell<Vec<Doc>> = const { RefCell::new(Vec::new()) };
    static CUR: Cell<usize> = const { Cell::new(0) };
    static MAIN_H: Cell<isize> = const { Cell::new(0) };
    static FOUND: RefCell<Vec<(i32, i32)>> = const { RefCell::new(Vec::new()) }; // of the find panel, in the current tab
    static PANEL: Cell<isize> = const { Cell::new(0) };
    static WITH: Cell<bool> = const { Cell::new(false) }; // the panel also replaces
    static TOP: Cell<(isize, isize)> = const { Cell::new((-1, -1)) }; // what the line numbers were drawn for
    static ABOVE: Cell<(isize, isize, usize)> = const { Cell::new((0, 0, 0)) }; // edit, first character, line ends before it
    static FACE: RefCell<Option<LOGFONTW>> = const { RefCell::new(None) };
    static ZOOM: Cell<u32> = const { Cell::new(100) };
    static STALE: Cell<bool> = const { Cell::new(false) }; // the matches are of an older text
    static JUMP: Cell<bool> = const { Cell::new(false) };
}

fn main_h() -> HWND {
    MAIN_H.get() as HWND
}

fn doc() -> Doc {
    DOCS.with_borrow(|d| d[CUR.get()].clone())
}

fn edit() -> HWND {
    doc().edit as HWND
}

fn modified(e: HWND) -> bool {
    send(e, EM_GETMODIFY, 0, 0) != 0
}

fn name(d: &Doc) -> String {
    d.path
        .as_ref()
        .and_then(|p| p.file_name())
        .map_or_else(|| t!("Без имени", "Untitled", pt: "Sem título").into(), |n| n.to_string_lossy().into_owned())
}

fn titles() {
    let docs = DOCS.with_borrow(Clone::clone);
    for d in &docs {
        let (tab, label) = (d.tab as HWND, name(d));
        if text(tab) != label {
            set_text(tab, &label);
        }
        let (key, dirty) = (w("wr-dirty"), modified(d.edit as HWND) as usize);
        unsafe {
            if GetPropW(tab, key.as_ptr()) as usize != dirty {
                SetPropW(tab, key.as_ptr(), dirty as HANDLE);
                redraw(tab);
            }
        }
    }
    let d = doc();
    let title = format!(
        "{}{} — {}",
        if modified(d.edit as HWND) { "*" } else { "" },
        name(&d),
        t!("Блокнот", "Notepad", pt: "Bloco de Notas")
    );
    if text(main_h()) != title {
        set_text(main_h(), &title);
    }
    status_redraw();
}

fn apply_font(e: HWND) {
    let f = FACE.with_borrow(|f| *f);
    let font = f.map_or_else(|| crate::gui::font("Consolas", 15, 400), |lf| unsafe { CreateFontIndirectW(&lf) });
    let dirty = send(e, EM_GETMODIFY, 0, 0);
    send(e, WM_SETFONT, font as usize, 1);
    send(e, EM_SETMODIFY, dirty as usize, 0);
    send(e, EM_SETZOOM, ZOOM.get() as usize, 100);
}

// the tabs share the title strip, then the menu row, the text, the status line
const GUTTER: i32 = 56;
// the find panel
const NEEDLE: usize = 300;
const NEW: usize = 301;
const PREV: usize = 302;
const NEXT: usize = 303;
const MORE: usize = 304;
const SHUT: usize = 305;
const ONCE: usize = 306;
const ALL: usize = 307;

fn gutter(e: HWND) -> i32 {
    // counting the lines of a huge text would hold up the scrolling
    if length(e) > 4_000_000 { 0 } else { px(GUTTER) }
}

fn length(e: HWND) -> isize {
    let mut q: GETTEXTLENGTHEX = unsafe { std::mem::zeroed() };
    (q.flags, q.codepage) = (GTL_NUMCHARS | GTL_PRECISE, 1200);
    send(e, EM_GETTEXTLENGTHEX, &q as *const _ as usize, 0)
}

fn layout() {
    let h = main_h();
    if DOCS.with_borrow(Vec::is_empty) {
        return;
    }
    let (cx, cy) = client(h);
    let docs = DOCS.with_borrow(Clone::clone);
    let (left, plus) = (px(44), px(32));
    let room = cx - left - plus - px(3 * winrust_common::frame::BTN_W + 20);
    let width = (room / docs.len() as i32).min(px(210));
    let top = place_menu(h);
    for (i, d) in docs.iter().enumerate() {
        place(d.tab as HWND, left + i as i32 * width, px(6), width - px(4), px(32));
        let g = gutter(d.edit as HWND);
        place(d.edit as HWND, g, top + px(6), cx - g, cy - top - px(6 + theme::STATUS));
    }
    place(unsafe { GetDlgItem(h, 90) }, left + docs.len() as i32 * width, px(6), plus, plus);
    place_panel(cx, top);
    redraw(h);
}

fn panel() -> HWND {
    PANEL.get() as HWND
}

fn part(id: usize) -> HWND {
    unsafe { GetDlgItem(panel(), id as i32) }
}

fn place_panel(cx: i32, top: i32) {
    let with = WITH.get();
    let more = button_width(part(MORE));
    let (pad, side) = (px(8), px(34));
    let wide = (px(170 + 76 + 24) + 3 * side + more).min(cx - px(24));
    let field = wide - px(76 + 24) - 3 * side - more;
    place(panel(), cx - wide - px(24), top + px(12), wide, px(if with { 92 } else { 50 }));
    place_field(part(NEEDLE), pad, pad, field, side);
    let mut x = pad + field + px(76);
    for (id, n) in [(PREV, side), (NEXT, side), (MORE, more), (SHUT, side)] {
        place(part(id), x, pad, n, side);
        x += n + px(2);
    }
    let y = pad + px(42);
    place_field(part(NEW), pad, y, field, side);
    let one = button_width(part(ONCE));
    place(part(ONCE), pad + field + pad, y, one, side);
    place(part(ALL), pad + field + pad + one + px(6), y, button_width(part(ALL)), side);
    for id in [NEW, ONCE, ALL] {
        show_if(part(id), with);
    }
}

/// "1 de 2", between the field and its arrows.
fn paint_panel(_: HWND, dc: HDC, r: RECT) {
    let p = pal();
    let n = FOUND.with_borrow(Vec::len);
    let s = match current() {
        _ if text(part(NEEDLE)).is_empty() => String::new(),
        None => n.to_string(),
        Some(i) => tf!("{} из {n}", "{} of {n}", pt: "{} de {n}", i + 1),
    };
    let mut at: RECT = unsafe { std::mem::zeroed() };
    unsafe {
        GetWindowRect(part(PREV), &mut at);
        ScreenToClient(panel(), (&mut at as *mut RECT).cast());
    }
    let r = RECT { left: at.left - px(74), right: at.left - px(4), top: px(8), bottom: px(42).min(r.bottom) };
    draw::text(dc, &s, r, p.dim, &draw::ui(14, 400), DT_CENTER | ONE);
}

fn selection(e: HWND) -> CHARRANGE {
    let mut sel: CHARRANGE = unsafe { std::mem::zeroed() };
    send(e, EM_EXGETSEL, 0, &mut sel as *mut _ as isize);
    sel
}

/// The match that is selected.
fn current() -> Option<usize> {
    let s = selection(edit());
    FOUND.with_borrow(|f| f.iter().position(|&m| m == (s.cpMin, s.cpMax)))
}

/// The text with one character per line end, as RichEdit counts it.
fn plain(e: HWND) -> String {
    text(e).replace("\r\n", "\n").replace('\r', "\n")
}

fn search() {
    let needle = text(part(NEEDLE));
    FOUND.set(if needle.is_empty() { vec![] } else { matches(&plain(edit()), &needle) });
    redraw(panel());
}

const SEARCH: usize = 7; // the timer

/// Looking through a big text at every key would hold the typing up: it waits for a pause, and over 4 million
/// characters for Enter or a button. `jump`: to the first match, when the words changed.
fn search_soon(h: HWND, jump: bool) {
    JUMP.set(JUMP.get() || jump);
    STALE.set(true);
    if length(edit()) <= 4_000_000 {
        unsafe { SetTimer(h, SEARCH, 200, None) };
    }
}

/// What was put off is done before the matches are used.
fn search_now(h: HWND) {
    unsafe { KillTimer(h, SEARCH) };
    JUMP.set(false);
    if STALE.replace(false) {
        search();
    }
}

fn searching() -> bool {
    unsafe { IsWindowVisible(panel()) != 0 }
}

/// To the next match from the caret (`from` = its other end too), wrapping around. false when there is none.
fn go(forward: bool, here: bool) -> bool {
    let e = edit();
    let s = selection(e);
    let found = FOUND.with_borrow(|f| {
        if forward {
            let from = if here { s.cpMin } else { s.cpMax };
            f.iter().find(|m| m.0 >= from).or(f.first()).copied()
        } else {
            f.iter().rev().find(|m| m.1 <= s.cpMin).or(f.last()).copied()
        }
    });
    let Some((a, b)) = found else { return false };
    send(e, EM_EXSETSEL, 0, &CHARRANGE { cpMin: a, cpMax: b } as *const _ as isize);
    send(e, EM_SCROLLCARET, 0, 0);
    redraw(panel());
    true
}

fn open_panel(with: bool) {
    WITH.set(with);
    layout();
    // what is selected is what one looks for
    let (s, all) = (selection(edit()), plain(edit()));
    if s.cpMax > s.cpMin && s.cpMax - s.cpMin < 200 {
        let units: Vec<u16> = all.encode_utf16().skip(s.cpMin as usize).take((s.cpMax - s.cpMin) as usize).collect();
        let picked = String::from_utf16_lossy(&units);
        if !picked.contains('\n') {
            set_text(part(NEEDLE), &picked);
        }
    }
    show_if(panel(), true);
    search();
    unsafe {
        BringWindowToTop(panel());
        SetFocus(part(NEEDLE));
    }
    send(part(NEEDLE), EM_SETSEL, 0, -1);
}

fn close_panel() {
    show_if(panel(), false);
    unsafe { SetFocus(edit()) };
}

fn replace_one() {
    if current().is_some() {
        send(edit(), EM_REPLACESEL, 1, w(&text(part(NEW))).as_ptr() as isize);
        titles();
        search();
    }
    go(true, true);
}

fn replace_every() {
    search();
    let found = FOUND.with_borrow(Clone::clone);
    if found.is_empty() {
        return;
    }
    let e = edit();
    let new = replace_all(&plain(e), &found, &text(part(NEW)));
    // one replacement of everything, so one Ctrl+Z takes it all back
    send(e, EM_SETSEL, 0, -1);
    send(e, EM_REPLACESEL, 1, w(&new).as_ptr() as isize);
    titles();
    search();
}

/// How many lines end before character `first`.
fn lines_above(e: HWND, first: isize) -> usize {
    let (of, at, n) = ABOVE.get();
    if (of, at) == (e as isize, first) {
        return n;
    }
    let mut b = vec![0u16; first as usize + 1];
    let mut r = TEXTRANGEW { chrg: CHARRANGE { cpMin: 0, cpMax: first as i32 }, lpstrText: b.as_mut_ptr() };
    if first > 0 {
        send(e, EM_GETTEXTRANGE, 0, &mut r as *mut _ as isize);
    }
    let n = b.iter().filter(|&&c| c == 13).count();
    ABOVE.set((e as isize, first, n));
    n
}

fn ends_line(e: HWND, at: isize) -> bool {
    let mut b = [0u16; 2];
    let mut r = TEXTRANGEW { chrg: CHARRANGE { cpMin: at as i32, cpMax: at as i32 + 1 }, lpstrText: b.as_mut_ptr() };
    send(e, EM_GETTEXTRANGE, 0, &mut r as *mut _ as isize);
    b[0] == 13
}

/// The number of every line that starts on the screen; a wrapped line has one.
fn paint_numbers(dc: HDC, e: HWND, top: i32, bottom: i32) {
    let p = pal();
    let (first, count) = (send(e, EM_GETFIRSTVISIBLELINE, 0, 0), send(e, EM_GETLINECOUNT, 0, 0));
    let start = send(e, EM_LINEINDEX, first as usize, 0).max(0);
    let mut number = lines_above(e, start);
    let caret = send(e, EM_EXLINEFROMCHAR, 0, selection(e).cpMax as isize);
    let size = (13 * ZOOM.get() as i32 / 100).clamp(7, 18);
    let at = |line: isize| {
        let mut pt = POINT { x: 0, y: 0 };
        let c = send(e, EM_LINEINDEX, line as usize, 0);
        send(e, EM_POSFROMCHAR, &mut pt as *mut _ as usize, c);
        (c, top + pt.y)
    };
    let mut own = 0; // the display line where the caret's line starts
    let mut rows: Vec<(isize, i32, i32, usize)> = vec![];
    let (mut line, (mut c, mut y)) = (first, at(first));
    let mut high = px(18) * ZOOM.get() as i32 / 100;
    while line < count && y < bottom {
        let mut next = if line + 1 < count { at(line + 1) } else { (c, y) };
        // RichEdit puts the empty line after the last break on top of the line before it
        if next.1 > y {
            high = next.1 - y;
        } else {
            next.1 = y + high;
        }
        if c == 0 || ends_line(e, c - 1) {
            number += (line > first) as usize;
            rows.push((line, y, next.1, number + 1));
            if line <= caret {
                own = line;
            }
        }
        line += 1;
        (c, y) = next;
    }
    let clip = unsafe { SaveDC(dc) };
    unsafe { IntersectClipRect(dc, 0, top, px(GUTTER), bottom) };
    for (line, y, below, n) in rows {
        let here = line == own && line <= caret;
        let r = RECT { left: 0, top: y, right: px(GUTTER - 14), bottom: below };
        let f = draw::mono(size, if here { 700 } else { 400 });
        draw::text(dc, &n.to_string(), r, if here { p.text } else { p.dim }, &f, DT_RIGHT | ONE);
    }
    unsafe { RestoreDC(dc, clip) };
}

/// Tells when the text under the line numbers has moved, whatever moved it.
unsafe extern "system" fn edit_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    let r = unsafe { DefSubclassProc(h, msg, wp, lp) };
    if msg == WM_PAINT && h == edit() {
        let line = send(h, EM_GETFIRSTVISIBLELINE, 0, 0);
        let mut pt = POINT { x: 0, y: 0 };
        send(h, EM_POSFROMCHAR, &mut pt as *mut _ as usize, send(h, EM_LINEINDEX, line as usize, 0));
        if TOP.replace((line, pt.y as isize)) != (line, pt.y as isize) {
            numbers_redraw();
        }
    }
    r
}

fn numbers_redraw() {
    let h = main_h();
    let r = RECT { left: 0, top: theme::head(h) + px(MENU_ROW) + 1, right: px(GUTTER), bottom: client(h).1 };
    unsafe { InvalidateRect(h, &r, 0) };
}

/// (line and column, length, zoom, line ends, encoding) of the current tab.
fn status_parts() -> Option<[String; 5]> {
    let d = DOCS.with_borrow(|v| v.get(CUR.get()).cloned())?;
    let e = d.edit as HWND;
    let sel = selection(e);
    let line = send(e, EM_EXLINEFROMCHAR, 0, sel.cpMax as isize);
    let col = sel.cpMax as isize - send(e, EM_LINEINDEX, line as usize, 0);
    let n = length(e);
    // wrapped rows are not lines: count from the one the numbers start at
    let number = if gutter(e) > 0 { caret_line(e, sel.cpMax as isize) } else { line as usize + 1 };
    let enc = match d.enc {
        Enc::Utf8 => "UTF-8",
        Enc::Utf8Bom => "UTF-8 BOM",
        Enc::Utf16Le => "UTF-16 LE",
        Enc::Utf16Be => "UTF-16 BE",
        Enc::Ansi => "ANSI",
    };
    let eol = if d.lf { "LF" } else { "CRLF" };
    Some([
        tf!("Строка {}, столбец {}", "Line {}, column {}", pt: "Linha {}, coluna {}", number, col + 1),
        tf!("Символов: {n}", "{n} characters", pt: "{n} caracteres"),
        format!("{}%", ZOOM.get()),
        eol.into(),
        enc.into(),
    ])
}

fn caret_line(e: HWND, at: isize) -> usize {
    let (of, from, n) = ABOVE.get();
    if of != e as isize || at < from {
        let kept = ABOVE.get();
        let n = lines_above(e, at);
        ABOVE.set(kept);
        return n + 1;
    }
    let mut b = vec![0u16; (at - from) as usize + 1];
    let mut r = TEXTRANGEW { chrg: CHARRANGE { cpMin: from as i32, cpMax: at as i32 }, lpstrText: b.as_mut_ptr() };
    if at > from {
        send(e, EM_GETTEXTRANGE, 0, &mut r as *mut _ as isize);
    }
    n + b.iter().filter(|&&c| c == 13).count() + 1
}

fn status_redraw() {
    let h = main_h();
    let (cx, cy) = client(h);
    unsafe { InvalidateRect(h, &RECT { left: 0, top: cy - px(theme::STATUS), right: cx, bottom: cy }, 0) };
}

fn paint(h: HWND, dc: HDC, r: RECT) {
    let top = theme::head(h) + px(MENU_ROW);
    draw::line(dc, r.left, r.right, top - 1);
    let Some([pos, count, zoom, eol, enc]) = status_parts() else { return };
    theme::status(dc, r, &format!("{pos}        {count}"), &[&zoom, &eol, &enc]);
    let e = edit();
    if gutter(e) > 0 {
        paint_numbers(dc, e, top + px(6), r.bottom - px(theme::STATUS));
    }
}

fn switch(i: usize) {
    CUR.set(i);
    for (k, d) in DOCS.with_borrow(Clone::clone).iter().enumerate() {
        unsafe {
            ShowWindow(d.edit as HWND, if k == i { SW_SHOW } else { SW_HIDE });
        }
        set_active(d.tab as HWND, k == i);
    }
    titles();
    numbers_redraw();
    if searching() {
        search();
        unsafe { BringWindowToTop(panel()) };
    }
    unsafe { SetFocus(edit()) };
}

fn new_tab() {
    let h = main_h();
    let e = ctl(
        h,
        "RICHEDIT50W",
        "",
        WS_VSCROLL | WS_CLIPSIBLINGS | (ES_MULTILINE | ES_AUTOVSCROLL | ES_NOHIDESEL | ES_WANTRETURN) as u32,
        0,
        1,
    );
    send(e, EM_SETTEXTMODE, TM_PLAINTEXT as usize, 0);
    send(e, EM_EXLIMITTEXT, 0, 0x7FFF_FFFE);
    send(e, EM_SETUNDOLIMIT, 1000, 0);
    send(e, EM_SETEVENTMASK, 0, (ENM_CHANGE | ENM_SELCHANGE) as isize);
    send(e, 0xD3 /* EM_SETMARGINS */, 3, (px(4) | px(14) << 16) as isize);
    unsafe { SetWindowSubclass(e, Some(edit_proc), 6, 0) };
    crate::theme::colour(e);
    apply_font(e);
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1000); // above every other id of the window
    let tab = ctl(h, "BUTTON", "", BS_PUSHBUTTON as u32, 0, NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    set_kind(tab, KIND_TAB);
    DOCS.with_borrow_mut(|d| {
        d.push(Doc { edit: e as isize, tab: tab as isize, path: None, enc: Enc::Utf8, lf: false })
    });
    layout();
    switch(DOCS.with_borrow(Vec::len) - 1);
}

/// true = the current text may be thrown away (saved, or the user said so).
fn may_discard() -> bool {
    if !modified(edit()) {
        return true;
    }
    let ask =
        tf!("Сохранить изменения в «{}»?", "Save changes to '{}'?", pt: "Salvar as alterações em “{}”?", name(&doc()));
    match msg_box(main_h(), &ask, MB_YESNOCANCEL | MB_ICONQUESTION) {
        IDYES => save(false),
        IDNO => true,
        _ => false,
    }
}

fn close_tab() {
    if !may_discard() {
        return;
    }
    if DOCS.with_borrow(Vec::len) == 1 {
        unsafe { DestroyWindow(main_h()) };
        return;
    }
    let d = DOCS.with_borrow_mut(|d| d.remove(CUR.get()));
    let last = DOCS.with_borrow(Vec::len) - 1;
    // before the window goes: losing the focus already asks for the current text
    CUR.set(CUR.get().min(last));
    unsafe {
        DestroyWindow(d.edit as HWND);
        DestroyWindow(d.tab as HWND);
    }
    layout();
    switch(CUR.get());
}

fn close_all() {
    for i in 0..DOCS.with_borrow(Vec::len) {
        if modified(DOCS.with_borrow(|d| d[i].edit) as HWND) {
            switch(i);
            if !may_discard() {
                return;
            }
        }
    }
    unsafe { DestroyWindow(main_h()) };
}

fn save(ask: bool) -> bool {
    let main = main_h();
    let mut d = doc();
    if ask || d.path.is_none() {
        let initial = d.path.as_ref().map_or(String::new(), |p| p.display().to_string());
        let Some(p) = save_file(main, &initial, "*.txt|*.txt|*.*|*.*|") else { return false };
        d.path = Some(p);
    }
    let mut s = text(d.edit as HWND).replace("\r\n", "\n").replace('\r', "\n");
    if !d.lf {
        s = s.replace('\n', "\r\n");
    }
    let bytes = match encode(&s, d.enc) {
        Some(b) => b,
        None => {
            if !confirm(
                main,
                t!(
                    "Часть символов не помещается в кодировку ANSI. Сохранить в UTF-8?",
                    "Some characters do not fit the ANSI code page. Save as UTF-8?", pt: "Alguns caracteres não cabem na codificação ANSI. Salvar em UTF-8?"),
            ) {
                return false;
            }
            d.enc = Enc::Utf8;
            s.into_bytes()
        }
    };
    let p = d.path.clone().unwrap();
    if let Err(e) = write_atomic(&p, &bytes) {
        info(main, &format!("{}: {e}", p.display()));
        return false;
    }
    let e = d.edit as HWND;
    DOCS.with_borrow_mut(|all| all[CUR.get()] = d);
    send(e, EM_SETMODIFY, 0, 0);
    titles();
    true
}

/// Into the current tab when it is new and untouched, else into a new one.
fn open(p: PathBuf) {
    let main = main_h();
    if let Some(i) = DOCS.with_borrow(|d| d.iter().position(|d| d.path.as_ref() == Some(&p))) {
        return switch(i);
    }
    let read = std::fs::metadata(&p)
        .and_then(|m| if m.len() > MAX { Err(std::io::Error::other("> 50 MB")) } else { std::fs::read(&p) });
    let bytes = match read {
        Ok(b) => b,
        Err(e) => return info(main, &format!("{}: {e}", p.display())),
    };
    let Some((s, enc)) = decode(&bytes) else {
        return info(
            main,
            &tf!("{}: это не текстовый файл", "{}: not a text file", pt: "{} não é um arquivo de texto", p.display()),
        );
    };
    let d = doc();
    if d.path.is_some() || modified(d.edit as HWND) || !text(d.edit as HWND).is_empty() {
        new_tab();
    }
    let e = edit();
    let lf = s.contains('\n') && !s.contains("\r\n");
    set_text(e, &s);
    send(e, EM_EMPTYUNDOBUFFER, 0, 0);
    send(e, EM_SETMODIFY, 0, 0);
    DOCS.with_borrow_mut(|all| {
        let d = &mut all[CUR.get()];
        (d.path, d.enc, d.lf) = (Some(p), enc, lf);
    });
    titles();
}

fn choose_font() {
    let mut lf: LOGFONTW = FACE.with_borrow(|f| *f).unwrap_or_else(|| {
        let mut lf: LOGFONTW = unsafe { std::mem::zeroed() };
        unsafe {
            GetObjectW(
                crate::gui::font("Consolas", 15, 400),
                size_of::<LOGFONTW>() as i32,
                (&mut lf as *mut LOGFONTW).cast(),
            )
        };
        lf
    });
    let mut c: CHOOSEFONTW = unsafe { std::mem::zeroed() };
    c.lStructSize = size_of::<CHOOSEFONTW>() as u32;
    c.hwndOwner = main_h();
    c.lpLogFont = &mut lf;
    c.Flags = CF_SCREENFONTS | CF_INITTOLOGFONTSTRUCT;
    if unsafe { ChooseFontW(&mut c) } != 0 {
        FACE.set(Some(lf));
        for d in DOCS.with_borrow(Clone::clone) {
            apply_font(d.edit as HWND);
        }
    }
}

fn zoom(step: i32) {
    ZOOM.set(if step == 0 { 100 } else { (ZOOM.get() as i32 + step).clamp(20, 500) as u32 });
    for d in DOCS.with_borrow(Clone::clone) {
        send(d.edit as HWND, EM_SETZOOM, ZOOM.get() as usize, 100);
    }
    status_redraw();
    numbers_redraw();
}

fn print() {
    let e = edit();
    let mut pd: PRINTDLGW = unsafe { std::mem::zeroed() };
    pd.lStructSize = size_of::<PRINTDLGW>() as u32;
    pd.hwndOwner = main_h();
    pd.Flags = PD_RETURNDC | PD_NOSELECTION | PD_NOPAGENUMS;
    if unsafe { PrintDlgW(&mut pd) } == 0 {
        return;
    }
    let title = w(&name(&doc()));
    unsafe {
        let dc = pd.hDC;
        let mut di: DOCINFOW = std::mem::zeroed();
        di.cbSize = size_of::<DOCINFOW>() as i32;
        di.lpszDocName = title.as_ptr();
        // rich edit measures pages in twips (1/1440 inch)
        let twips =
            |index, dpi_index| GetDeviceCaps(dc, index as i32) * 1440 / GetDeviceCaps(dc, dpi_index as i32).max(1);
        let (width, height, margin) = (twips(HORZRES, LOGPIXELSX), twips(VERTRES, LOGPIXELSY), 1134);
        let area = RECT { left: margin, top: margin, right: width - margin, bottom: height - margin };
        let mut len_q: GETTEXTLENGTHEX = std::mem::zeroed();
        len_q.flags = GTL_NUMCHARS | GTL_PRECISE;
        len_q.codepage = 1200;
        let len = send(e, EM_GETTEXTLENGTHEX, &len_q as *const _ as usize, 0) as i32;
        if StartDocW(dc, &di) > 0 {
            let mut at = 0;
            while at < len {
                StartPage(dc);
                let mut f: FORMATRANGE = std::mem::zeroed();
                (f.hdc, f.hdcTarget, f.rc, f.rcPage) = (dc, dc, area, area);
                f.chrg = CHARRANGE { cpMin: at, cpMax: -1 };
                let next = send(e, EM_FORMATRANGE, 1, &f as *const _ as isize) as i32;
                EndPage(dc);
                if next <= at {
                    break;
                }
                at = next;
            }
            EndDoc(dc);
        }
        send(e, EM_FORMATRANGE, 0, 0);
        DeleteDC(dc);
    }
}

fn command(id: usize) {
    match id {
        1 => new_tab(),
        2 => {
            if let Some(p) = open_file(main_h(), "*.txt|*.txt|*.*|*.*|") {
                open(p);
            }
        }
        3 => {
            save(false);
        }
        4 => {
            save(true);
        }
        5 => close_all(),
        6 => {
            open_panel(false);
        }
        7 => {
            if text(part(NEEDLE)).is_empty() {
                open_panel(false);
            } else {
                search();
                go(true, false);
            }
        }
        8 => {
            // in the find panel Ctrl+A is about its field
            let f = unsafe { GetFocus() };
            send(if f == part(NEEDLE) || f == part(NEW) { f } else { edit() }, EM_SETSEL, 0, -1);
        }
        9 => print(),
        10 => close_tab(),
        11 => {
            send(edit(), EM_UNDO, 0, 0);
        }
        12 => {
            send(edit(), EM_REDO, 0, 0);
        }
        13 => open_panel(true),
        14 => choose_font(),
        15 => zoom(10),
        16 => zoom(-10),
        17 => zoom(0),
        18 => {
            let n = DOCS.with_borrow(Vec::len);
            switch((CUR.get() + 1) % n);
        }
        _ => {}
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            MAIN_H.set(h as isize);
            theme::own_paint(h, paint);
            // the tabs stand where the title would
            unsafe { SetPropW(h, w("wr-untitled").as_ptr(), 1 as HANDLE) };
            button(h, 90, "\u{E710}", KIND_FLAT);
            menu(
                h,
                &[
                    (
                        t!("Файл", "File", pt: "Arquivo"),
                        &[
                            (1, t!("Новая вкладка\tCtrl+N", "New tab\tCtrl+N", pt: "Nova aba\tCtrl+N")),
                            (2, t!("Открыть…\tCtrl+O", "Open…\tCtrl+O", pt: "Abrir…\tCtrl+O")),
                            (3, t!("Сохранить\tCtrl+S", "Save\tCtrl+S", pt: "Salvar\tCtrl+S")),
                            (4, t!("Сохранить как…", "Save as…", pt: "Salvar como…")),
                            (9, t!("Печать…\tCtrl+P", "Print…\tCtrl+P", pt: "Imprimir…\tCtrl+P")),
                            (0, ""),
                            (10, t!("Закрыть вкладку\tCtrl+W", "Close tab\tCtrl+W", pt: "Fechar aba\tCtrl+W")),
                            (5, t!("Выход", "Exit", pt: "Sair")),
                        ],
                    ),
                    (
                        t!("Правка", "Edit", pt: "Editar"),
                        &[
                            (11, t!("Отменить\tCtrl+Z", "Undo\tCtrl+Z", pt: "Desfazer\tCtrl+Z")),
                            (12, t!("Повторить\tCtrl+Y", "Redo\tCtrl+Y", pt: "Refazer\tCtrl+Y")),
                            (0, ""),
                            (6, t!("Найти…\tCtrl+F", "Find…\tCtrl+F", pt: "Localizar…\tCtrl+F")),
                            (7, t!("Найти далее\tF3", "Find next\tF3", pt: "Localizar próxima\tF3")),
                            (13, t!("Заменить…\tCtrl+H", "Replace…\tCtrl+H", pt: "Substituir…\tCtrl+H")),
                            (8, t!("Выделить всё\tCtrl+A", "Select all\tCtrl+A", pt: "Selecionar tudo\tCtrl+A")),
                        ],
                    ),
                    (
                        t!("Вид", "View", pt: "Exibir"),
                        &[
                            (14, t!("Шрифт…", "Font…", pt: "Fonte…")),
                            (15, t!("Крупнее\tCtrl++", "Zoom in\tCtrl++", pt: "Aumentar\tCtrl++")),
                            (16, t!("Мельче\tCtrl+-", "Zoom out\tCtrl+-", pt: "Diminuir\tCtrl+-")),
                            (17, t!("Обычный размер\tCtrl+0", "Reset zoom\tCtrl+0", pt: "Tamanho normal\tCtrl+0")),
                        ],
                    ),
                ],
            );
            let f = theme::floating(h);
            PANEL.set(f as isize);
            show_if(f, false);
            theme::own_paint(f, paint_panel);
            field(f, NEEDLE, "\u{E721}", t!("Найти", "Find", pt: "Localizar"));
            field(f, NEW, "\u{E8AB}", t!("Заменить на", "Replace with", pt: "Trocar por"));
            let labels = [
                (PREV, "\u{E70E}"),
                (NEXT, "\u{E70D}"),
                (MORE, t!("Заменить", "Replace", pt: "Substituir")),
                (SHUT, "\u{E711}"),
                (ONCE, t!("Заменить", "Replace", pt: "Substituir")),
                (ALL, t!("Заменить все", "Replace all", pt: "Substituir tudo")),
            ];
            for (id, label) in labels {
                button(f, id, label, KIND_FLAT);
            }
            set_kind(part(ONCE), 0);
            set_kind(part(ALL), 0);
            unsafe { DragAcceptFiles(h, 1) };
        }
        WM_SIZE => layout(),
        WM_TIMER if wp == SEARCH => {
            let jump = JUMP.get();
            search_now(h);
            if jump {
                go(true, true);
            }
        }
        WM_NOTIFY if unsafe { (*(lp as *const NMHDR)).code } == RE_SELCHANGE => {
            status_redraw();
            numbers_redraw();
            if searching() {
                redraw(panel());
            }
        }
        WM_SETFOCUS if DOCS.with_borrow(|d| !d.is_empty()) => {
            unsafe { SetFocus(edit()) };
        }
        WM_COMMAND if lp != 0 => {
            let (id, code) = (wp & 0xffff, (wp >> 16) as u32);
            match (id, code) {
                (1, EN_CHANGE) => {
                    ABOVE.set((0, 0, 0));
                    titles();
                    numbers_redraw();
                    if searching() {
                        search_soon(h, false);
                    }
                }
                (90, BN_CLICKED) => new_tab(),
                (NEEDLE, EN_CHANGE) => search_soon(h, true),
                (NEEDLE, ENTER) => {
                    search_now(h);
                    go(unsafe { GetKeyState(VK_SHIFT as i32) } >= 0, false);
                }
                (NEW, ENTER) | (ONCE, BN_CLICKED) => {
                    search_now(h);
                    replace_one();
                }
                (NEEDLE | NEW, ESC) | (SHUT, BN_CLICKED) => close_panel(),
                (PREV | NEXT, BN_CLICKED) => {
                    search_now(h);
                    go(id == NEXT, false);
                }
                (MORE, BN_CLICKED) => {
                    WITH.set(!WITH.get());
                    layout();
                    unsafe { SetFocus(part(if WITH.get() { NEW } else { NEEDLE })) };
                }
                (ALL, BN_CLICKED) => {
                    search_now(h);
                    replace_every();
                }
                _ => {}
            }
            if code == BN_CLICKED
                && let Some(i) = DOCS.with_borrow(|d| d.iter().position(|d| d.tab == lp))
            {
                // the cross at the tab's right end closes it
                let mut at = POINT { x: 0, y: 0 };
                unsafe {
                    GetCursorPos(&mut at);
                    ScreenToClient(lp as HWND, &mut at);
                }
                switch(i);
                if at.x > client(lp as HWND).0 - px(30) {
                    close_tab();
                }
            }
        }
        WM_COMMAND => command(wp & 0xffff),
        WM_DROPFILES => {
            let mut b = vec![0u16; 32768];
            let drop = wp as HDROP;
            let count = unsafe { DragQueryFileW(drop, u32::MAX, std::ptr::null_mut(), 0) };
            let files: Vec<PathBuf> = (0..count)
                .filter_map(|i| {
                    if unsafe { DragQueryFileW(drop, i, b.as_mut_ptr(), b.len() as u32) } > 0 {
                        Some(from_w(&b).into())
                    } else {
                        None
                    }
                })
                .collect();
            unsafe { DragFinish(drop) };
            files.into_iter().for_each(open);
        }
        WM_CLOSE => close_all(),
        WM_QUERYENDSESSION => {
            return DOCS.with_borrow(|d| d.clone()).iter().all(|d| !modified(d.edit as HWND)) as LRESULT;
        }
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

pub fn run(path: Option<PathBuf>) {
    unsafe { LoadLibraryW(w("Msftedit.dll").as_ptr()) };
    let h = window("wintools-notepad", "", 900, 560, proc, MAIN, 0);
    new_tab();
    if let Some(p) = path {
        // a new file named on the command line is created on first save
        if p.exists() {
            open(p);
        } else {
            DOCS.with_borrow_mut(|d| d[0].path = Some(p));
            titles();
        }
    }
    let ctrl = |k: u16, id| (true, k, id);
    crate::gui::run(
        h,
        &[
            ctrl(b'N' as u16, 1),
            ctrl(b'O' as u16, 2),
            ctrl(b'S' as u16, 3),
            ctrl(b'F' as u16, 6),
            (false, VK_F3, 7),
            ctrl(b'A' as u16, 8),
            ctrl(b'P' as u16, 9),
            ctrl(b'W' as u16, 10),
            ctrl(b'H' as u16, 13),
            ctrl(b'Y' as u16, 12),
            ctrl(VK_OEM_PLUS, 15),
            ctrl(VK_OEM_MINUS, 16),
            ctrl(b'0' as u16, 17),
            ctrl(VK_TAB, 18),
        ],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_encoding_survives_a_round_trip() {
        for e in [Enc::Utf8, Enc::Utf8Bom, Enc::Utf16Le, Enc::Utf16Be] {
            let b = encode("a\r\nб", e).unwrap();
            assert_eq!(decode(&b), Some(("a\r\nб".to_string(), e)));
        }
        assert_eq!(decode(&[0x4d, 0x5a, 0, 0]), None);
    }

    #[test]
    fn replaces_every_match_in_any_case() {
        let all = |t: &str, n: &str, w: &str| {
            let m = matches(t, n);
            (replace_all(t, &m, w), m.len())
        };
        assert_eq!(all("Да да дА!", "да", "нет"), ("нет нет нет!".to_string(), 3));
        assert_eq!(all("aaa", "aa", "b"), ("ba".to_string(), 1));
        assert_eq!(all("abc", "", "x"), ("abc".to_string(), 0));
        assert_eq!(matches("😀ab AB", "ab"), [(2, 4), (5, 7)]); // RichEdit counts the face as two
    }
}
