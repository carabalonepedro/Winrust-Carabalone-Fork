//! Standard, scientific, programmer and unit converter modes, with history and memory.
use crate::{
    draw::{self, ONE},
    gui::*,
    theme,
};
use std::cell::{Cell, RefCell};
use windows_sys::Win32::Graphics::Gdi::*;
use winrust_common::{Lang, style, t};

const FUNCS: [&str; 10] = ["sqrt", "asin", "acos", "atan", "sin", "cos", "tan", "abs", "log", "ln"];
const WORDS: [&str; 6] = ["exp", "pi", "xor", "and", "or", "e"];

/// Operators by rising precedence: or, xor, and, shifts, then + -, * /, ^, functions. Trigonometry is in degrees.
/// None = bad expression or no finite result.
#[cfg(test)]
pub fn eval(s: &str) -> Option<f64> {
    eval_in(s, 10)
}

/// Bare numbers are read in base `radix`; 0x.., 0b.. and 0o.. say their own.
pub fn eval_in(s: &str, radix: u32) -> Option<f64> {
    let s = s.replace(',', ".").replace('×', "*").replace('÷', "/").replace('−', "-");
    let s: Vec<char> = s.chars().filter(|c| !c.is_whitespace()).collect();
    if s.len() > 1000 {
        return None; // also bounds the recursion below
    }
    let mut p = Parser { s, i: 0, depth: 0, radix };
    let v = p.or()?;
    (p.i == p.s.len() && v.is_finite()).then_some(v)
}

fn int(v: f64) -> Option<i64> {
    (v.fract() == 0.0 && v.abs() < 9e15).then_some(v as i64)
}

struct Parser {
    s: Vec<char>,
    i: usize,
    depth: u32,
    radix: u32,
}

impl Parser {
    fn eat(&mut self, word: &str) -> bool {
        let n = word.chars().count();
        let hit = self.s.len() >= self.i + n && self.s[self.i..self.i + n].iter().copied().eq(word.chars());
        if hit {
            self.i += n;
        }
        hit
    }
    fn or(&mut self) -> Option<f64> {
        let mut v = self.xor()?;
        while self.eat("or") || self.eat("|") {
            v = (int(v)? | int(self.xor()?)?) as f64;
        }
        Some(v)
    }
    fn xor(&mut self) -> Option<f64> {
        let mut v = self.and()?;
        while self.eat("xor") {
            v = (int(v)? ^ int(self.and()?)?) as f64;
        }
        Some(v)
    }
    fn and(&mut self) -> Option<f64> {
        let mut v = self.shift()?;
        while self.eat("and") || self.eat("&") {
            v = (int(v)? & int(self.shift()?)?) as f64;
        }
        Some(v)
    }
    fn shift(&mut self) -> Option<f64> {
        let mut v = self.sum()?;
        loop {
            let left = self.eat("<<");
            if !left && !self.eat(">>") {
                return Some(v);
            }
            let (a, n) = (int(v)?, int(self.sum()?).filter(|n| (0..63).contains(n))?);
            v = if left { a.checked_mul(1i64 << n)? } else { a >> n } as f64;
        }
    }
    fn sum(&mut self) -> Option<f64> {
        let mut v = self.product()?;
        loop {
            if self.eat("+") {
                v += self.product()?;
            } else if self.eat("-") {
                v -= self.product()?;
            } else {
                return Some(v);
            }
        }
    }
    fn product(&mut self) -> Option<f64> {
        let mut v = self.unary()?;
        loop {
            if self.eat("*") {
                v *= self.unary()?;
            } else if self.eat("/") {
                v /= self.unary()?;
            } else if self.eat("mod") {
                v %= self.unary()?;
            } else {
                return Some(v);
            }
        }
    }
    fn unary(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > 100 {
            return None; // a pasted wall of brackets must not overflow the stack
        }
        let v = if self.eat("-") {
            -self.unary()?
        } else if self.eat("+") {
            self.unary()?
        } else if self.eat("~") {
            !int(self.unary()?)? as f64
        } else {
            self.power()?
        };
        self.depth -= 1;
        Some(v)
    }
    fn power(&mut self) -> Option<f64> {
        let mut v = self.atom()?;
        loop {
            if self.eat("%") {
                v /= 100.0;
            } else if self.eat("!") {
                let n = int(v).filter(|n| (0..=170).contains(n))?;
                v = (1..=n).map(|i| i as f64).product();
            } else {
                break;
            }
        }
        if self.eat("^") {
            v = v.powf(self.unary()?);
        }
        Some(v)
    }
    fn digits(&mut self, radix: u32) -> Option<f64> {
        let start = self.i;
        // "0xffand1": the a of "and" is not a hex digit
        while self.s.get(self.i).is_some_and(|c| c.is_digit(radix)) && !self.s[self.i..].starts_with(&['a', 'n', 'd']) {
            self.i += 1;
        }
        i64::from_str_radix(&self.s[start..self.i].iter().collect::<String>(), radix).ok().map(|v| v as f64)
    }
    fn atom(&mut self) -> Option<f64> {
        for f in FUNCS {
            if self.eat(f) {
                let x = self.unary()?;
                return Some(match f {
                    "sqrt" => x.sqrt(),
                    // whole multiples of 180 come out as exactly zero
                    "sin" => round(x.to_radians().sin()),
                    "cos" => round(x.to_radians().cos()),
                    "tan" if round(x.to_radians().cos()) == 0.0 => return None,
                    "tan" => round(x.to_radians().tan()),
                    "asin" => x.asin().to_degrees(),
                    "acos" => x.acos().to_degrees(),
                    "atan" => x.atan().to_degrees(),
                    "abs" => x.abs(),
                    "log" => x.log10(),
                    _ => x.ln(),
                });
            }
        }
        if self.eat("√") {
            return Some(self.unary()?.sqrt());
        }
        if self.eat("exp") {
            return Some(self.unary()?.exp());
        }
        if self.eat("pi") || self.eat("π") {
            return Some(std::f64::consts::PI);
        }
        if self.radix != 16 && self.eat("e") {
            return Some(std::f64::consts::E);
        }
        if self.eat("(") {
            let v = self.or()?;
            return self.eat(")").then_some(v);
        }
        for (prefix, radix) in [("0x", 16), ("0b", 2), ("0o", 8)] {
            if self.eat(prefix) {
                return self.digits(radix);
            }
        }
        if self.radix != 10 {
            return self.digits(self.radix);
        }
        let start = self.i;
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == '.') {
            self.i += 1;
        }
        self.s[start..self.i].iter().collect::<String>().parse().ok()
    }
}

fn round(v: f64) -> f64 {
    (v * 1e14).round() / 1e14
}

/// What may stand in the field: digits, operators, the words the buttons write and, for programmers, hex literals.
pub fn clean(s: &str, programmer: bool) -> String {
    let mut out = String::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        let mut rest = run.as_str();
        while !rest.is_empty() {
            let word = FUNCS.iter().chain(&WORDS).chain(&["mod"]).find(|w| rest.starts_with(**w));
            let first = rest.chars().next().unwrap();
            if let Some(w) = word {
                out.push_str(w);
                rest = &rest[w.len()..];
                continue;
            }
            if programmer && "abcdefxoABCDEF".contains(first) {
                out.push(first.to_ascii_lowercase());
            }
            rest = &rest[first.len_utf8()..];
        }
        run.clear();
    };
    for c in s.chars() {
        if c.is_ascii_alphabetic() {
            run.push(c);
            continue;
        }
        flush(&mut run, &mut out);
        if c.is_ascii_digit() || " .,+-*/^%()!&|~<>√×÷−π".contains(c) {
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// 15 significant digits, so 0.1+0.2 reads as 0.3. The output parses back with `eval`.
pub fn show(v: f64) -> String {
    let r: f64 = format!("{v:.14e}").parse().unwrap_or(v);
    if r != 0.0 && !(1e-9..1e15).contains(&r.abs()) {
        let s = format!("{r:e}");
        let (m, e) = s.split_once('e').unwrap();
        format!("({m}*10^{e})")
    } else {
        format!("{}", r + 0.0)
    }
}

/// The value in base `radix` the way people write it, in groups. None for fractions.
fn in_base(v: f64, radix: u32) -> Option<String> {
    let i = int(v)?;
    Some(match radix {
        16 => format!("{i:X}"),
        8 => grouped(&format!("{i:o}"), 3, ' '),
        2 => grouped(&format!("{i:b}"), 4, ' '),
        _ => pretty(&i.to_string()),
    })
}

/// The value as `eval_in` reads it back.
fn typed(v: f64, radix: u32) -> String {
    let Some(i) = int(v).filter(|_| radix != 10) else { return show(v) };
    let (sign, n) = (if i < 0 { "-" } else { "" }, i.unsigned_abs());
    match radix {
        16 => format!("{sign}{n:x}"),
        8 => format!("{sign}{n:o}"),
        _ => format!("{sign}{n:b}"),
    }
}

/// "1011110" -> "101 1110": groups of `n` from the right.
fn grouped(s: &str, n: usize, sep: char) -> String {
    let len = s.len(); // digits only
    s.chars()
        .enumerate()
        .flat_map(|(i, c)| (i > 0 && (len - i).is_multiple_of(n)).then_some(sep).into_iter().chain([c]))
        .collect()
}

/// The decimal sign of the language.
fn comma() -> char {
    if winrust_common::dot!() { '.' } else { ',' }
}

/// A result of `show` with the signs of the language: "-15380.5" -> "−15.380,5".
fn pretty(s: &str) -> String {
    let thousands = match winrust_common::lang!() {
        Lang::Pt | Lang::De | Lang::Es | Lang::Tr => '.',
        _ if winrust_common::dot!() => ',',
        _ => '\u{A0}',
    };
    let number = |s: &str| {
        let (sign, s) = s.strip_prefix('-').map_or(("", s), |r| ("−", r));
        let (whole, part) = s.split_once('.').map_or((s, None), |(w, p)| (w, Some(p)));
        let whole = grouped(whole, 3, thousands);
        part.map_or(format!("{sign}{whole}"), |p| format!("{sign}{whole}{}{p}", comma()))
    };
    match s.strip_prefix('(').and_then(|r| r.strip_suffix(')')).and_then(|r| r.split_once("*10^")) {
        Some((m, e)) => format!("{} × 10^{}", number(m), e.replace('-', "−")),
        None => number(s),
    }
}

/// (category, units as (name, size in the base unit)). Temperature is handled apart.
type Units = &'static [(&'static str, f64)];
fn categories() -> [(&'static str, Units); 6] {
    [
        (
            t!("Длина", "Length", pt: "Comprimento"),
            &[
                ("mm", 0.001),
                ("cm", 0.01),
                ("m", 1.0),
                ("km", 1000.0),
                ("in", 0.0254),
                ("ft", 0.3048),
                ("yd", 0.9144),
                ("mi", 1609.344),
            ],
        ),
        (
            t!("Масса", "Mass", pt: "Massa"),
            &[("g", 0.001), ("kg", 1.0), ("t", 1000.0), ("oz", 0.028349523125), ("lb", 0.45359237)],
        ),
        (
            t!("Данные", "Data", pt: "Dados"),
            &[
                ("bit", 0.125),
                ("B", 1.0),
                ("KB", 1024.0),
                ("MB", 1048576.0),
                ("GB", 1073741824.0),
                ("TB", 1099511627776.0),
            ],
        ),
        (
            t!("Скорость", "Speed", pt: "Velocidade"),
            &[("m/s", 1.0), ("km/h", 1.0 / 3.6), ("mph", 0.44704), ("knot", 0.514444)],
        ),
        (
            t!("Площадь", "Area", pt: "Área"),
            &[("cm²", 0.0001), ("m²", 1.0), ("ha", 10000.0), ("km²", 1e6), ("ft²", 0.09290304), ("acre", 4046.8564224)],
        ),
        (t!("Температура", "Temperature", pt: "Temperatura"), &[("°C", 0.0), ("°F", 1.0), ("K", 2.0)]),
    ]
}

pub fn convert(category: usize, v: f64, from: usize, to: usize) -> f64 {
    let units = categories()[category].1;
    if category == 5 {
        let c = match from {
            0 => v,
            1 => (v - 32.0) / 1.8,
            _ => v - 273.15,
        };
        return match to {
            0 => c,
            1 => c * 1.8 + 32.0,
            _ => c + 273.15,
        };
    }
    v * units[from].1 / units[to].1
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Standard,
    Scientific,
    Programmer,
    Converter,
}

const STD: [&str; 20] =
    ["C", "( )", "%", "/", "7", "8", "9", "*", "4", "5", "6", "-", "1", "2", "3", "+", "±", "0", ",", "="];
const SCI: [&str; 15] =
    ["sin", "cos", "tan", "asin", "acos", "atan", "ln", "log", "exp", "π", "e", "!", "sqrt", "^", "mod"];
const PRO: [&str; 12] = ["A", "B", "C ", "D", "E", "F", "and", "or", "xor", "~", "<<", ">>"];
const DIG: [&str; 16] = ["7", "8", "9", "/", "4", "5", "6", "*", "1", "2", "3", "-", "( )", "0", "⌫", "+"];
const MEMORY: [&str; 4] = ["MC", "MR", "M+", "M−"];
const BASES: [u32; 4] = [10, 16, 8, 2];
// control ids; 8, 9 and the modes 10..=13 are commands too
const MODES: usize = 10;
const FIELD: usize = 1;
const HISTORY: usize = 2;
const FORGET: usize = 3;
const CAT: usize = 4;
const FROM: usize = 5;
const TO: usize = 6;
const BACK: usize = 7;
const BASE0: usize = 20;
const KEY0: usize = 100;
const SIDE: i32 = 210;

#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Good,
    Stale, // the last one that could be worked out, while more is being typed
    Wrong, // asked for with = and there is none
}

thread_local! {
    static MODE: Cell<Mode> = const { Cell::new(Mode::Standard) };
    static RADIX: Cell<u32> = const { Cell::new(10) };
    static STORED: Cell<f64> = const { Cell::new(0.0) };
    static MAIN_H: Cell<isize> = const { Cell::new(0) };
    static KEYS: RefCell<Vec<(isize, &'static str)>> = const { RefCell::new(Vec::new()) };
    static LINES: RefCell<Vec<(String, f64)>> = const { RefCell::new(Vec::new()) }; // newest first
    static VALUE: Cell<f64> = const { Cell::new(0.0) };
    static STATE: Cell<Shown> = const { Cell::new(Shown::Good) };
    static BEFORE: RefCell<String> = const { RefCell::new(String::new()) }; // the line when = was pressed
    static DONE: Cell<bool> = const { Cell::new(false) }; // = was just pressed: the next digit starts anew
}

fn item(id: usize) -> HWND {
    unsafe { GetDlgItem(MAIN_H.get() as HWND, id as i32) }
}

fn radix() -> u32 {
    if MODE.get() == Mode::Programmer { RADIX.get() } else { 10 }
}

fn value() -> Option<f64> {
    eval_in(&text(item(FIELD)), radix())
}

/// What stands in the field: the signs people write, one for one, so the caret stays where it was.
fn signs(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '*' => '×',
            '/' => '÷',
            '-' => '−',
            '.' | ',' => comma(),
            c => c,
        })
        .collect()
}

fn put(s: &str) {
    let f = item(FIELD);
    DONE.set(false);
    set_text(f, &signs(s));
    let n = s.encode_utf16().count();
    send(f, EM_SETSEL, n, n as isize);
}

fn equals() {
    let s = text(item(FIELD));
    if s.trim().is_empty() || DONE.get() || MODE.get() == Mode::Converter {
        return;
    }
    match value() {
        Some(v) => {
            // a bare number is not a calculation
            if signs(&typed(v, radix())) != s {
                LINES.with_borrow_mut(|l| {
                    l.insert(0, (s, v));
                    l.truncate(200);
                });
                fill_history();
            }
            DONE.set(true);
            let line = text(item(FIELD));
            let n = line.encode_utf16().count();
            send(item(FIELD), EM_SETSEL, n, n as isize);
            BEFORE.set(line);
        }
        None => STATE.set(Shown::Wrong),
    }
    redraw(MAIN_H.get() as HWND);
}

fn fill_history() {
    let l = item(HISTORY);
    send(l, LB_RESETCONTENT, 0, 0);
    // the rows are drawn from LINES
    for _ in 0..LINES.with_borrow(Vec::len) {
        send(l, LB_ADDSTRING, 0, w("").as_ptr() as isize);
    }
}

fn history_row(dc: HDC, r: RECT, i: usize, _: &str, on: bool) {
    let p = style::pal();
    let Some((expression, v)) = LINES.with_borrow(|l| l.get(i).cloned()) else { return };
    if on {
        draw::round(dc, &r, draw::corner(8), p.hover, None);
    }
    let at = RECT { left: r.left + px(8), right: r.right - px(10), ..r };
    let (top, low) = (RECT { top: r.top + px(8), bottom: r.top + px(28), ..at }, RECT { top: r.top + px(28), ..at });
    let end = DT_RIGHT | ONE | DT_END_ELLIPSIS;
    draw::text(dc, &expression, top, p.dim, &draw::ui(14, 400), end);
    draw::text(dc, &pretty(&show(v)), RECT { bottom: low.top + px(26), ..low }, p.text, &draw::ui(18, 600), end);
}

fn update() {
    match value() {
        Some(v) => {
            VALUE.set(v);
            STATE.set(Shown::Good);
        }
        None if text(item(FIELD)).trim().is_empty() => {
            VALUE.set(0.0);
            STATE.set(Shown::Good);
        }
        None => STATE.set(Shown::Stale),
    }
    redraw(MAIN_H.get() as HWND);
}

fn chosen(id: usize) -> usize {
    send(item(id), CB_GETCURSEL, 0, 0).max(0) as usize
}

fn fill_units() {
    for (id, first) in [(FROM, 0), (TO, 1)] {
        send(item(id), CB_RESETCONTENT, 0, 0);
        for (name, _) in categories()[chosen(CAT)].1 {
            send(item(id), CB_ADDSTRING, 0, w(name).as_ptr() as isize);
        }
        send(item(id), CB_SETCURSEL, first, 0);
    }
}

fn label(key: &str) -> String {
    match key {
        "/" => "÷".into(),
        "*" => "×".into(),
        "-" => "−".into(),
        "," => comma().into(),
        "sqrt" => "√".into(),
        "~" => "NOT".into(),
        "and" | "or" | "xor" => key.to_uppercase(),
        "<<" => "«".into(),
        ">>" => "»".into(),
        "⌫" => "\u{E750}".into(),
        "C" if MODE.get() == Mode::Programmer => t!("Очистить", "Clear", pt: "Limpar").into(),
        k => k.trim().into(),
    }
}

fn digit(key: &str) -> Option<u32> {
    let mut c = key.chars();
    let d = c.next().filter(|_| key != "C" && matches!(c.as_str(), "" | " "))?.to_digit(16);
    d.filter(|_| key != "e")
}

fn set_radix(h: HWND, r: u32) {
    let v = value();
    RADIX.set(r);
    if let Some(v) = v {
        put(&typed(v, r));
    }
    for (b, key) in KEYS.with_borrow(Clone::clone) {
        if let Some(d) = digit(key) {
            unsafe { EnableWindow(b as HWND, (d < radix()) as i32) };
        }
    }
    for (i, b) in BASES.iter().enumerate() {
        set_active(item(BASE0 + i), *b == r);
    }
    update();
    redraw(h);
}

fn set_mode(h: HWND, mode: Mode) {
    let was = value();
    MODE.set(mode);
    for (b, _) in KEYS.take() {
        unsafe { DestroyWindow(b as HWND) };
    }
    let keys: Vec<&'static str> = match mode {
        Mode::Standard => STD.to_vec(),
        Mode::Scientific => STD.into_iter().chain(SCI).collect(),
        Mode::Programmer => DIG.into_iter().chain(PRO).chain(["C", "="]).collect(),
        Mode::Converter => vec![],
    };
    for (i, key) in keys.into_iter().enumerate() {
        let kind = match key {
            "=" => KIND_ACCENT,
            "±" | "," => KIND_KEY,
            k if digit(k).is_some() => KIND_KEY,
            _ => KIND_OP,
        };
        let b = button(h, KEY0 + i, &label(key), kind);
        KEYS.with_borrow_mut(|k| k.push((b as isize, key)));
    }
    let (tape, units) = (matches!(mode, Mode::Standard | Mode::Scientific), mode == Mode::Converter);
    for id in [HISTORY, FORGET] {
        show_if(item(id), tape);
    }
    for i in 0..4 {
        show_if(item(KEY0 - 10 + i), tape);
        show_if(item(BASE0 + i), mode == Mode::Programmer);
    }
    show_if(item(BACK), !units && mode != Mode::Programmer);
    for id in [CAT, FROM, TO] {
        show_if(item(id), units);
    }
    pick_segment(h, MODES, 4, mode as usize);
    let (width, height) = match mode {
        Mode::Standard => (620, 560),
        Mode::Scientific => (820, 560),
        Mode::Programmer => (620, 640),
        Mode::Converter => (620, 400),
    };
    unsafe {
        if IsZoomed(h) == 0 {
            SetWindowPos(h, std::ptr::null_mut(), 0, 0, px(width), px(height), SWP_NOMOVE | SWP_NOZORDER);
        }
        send(h, WM_SIZE, 0, 0);
    }
    if let Some(v) = was {
        put(&typed(v, radix()));
    }
    set_radix(h, RADIX.get());
    unsafe { SetFocus(item(FIELD)) };
}

/// The y under the row of modes, and the right end of the keys.
fn body(h: HWND) -> (i32, i32) {
    let tape = matches!(MODE.get(), Mode::Standard | Mode::Scientific);
    (theme::head(h) + px(49), client(h).0 - if tape { px(SIDE) } else { 0 })
}

fn grid(keys: &[(isize, &str)], cols: i32, r: RECT) {
    let gap = px(6);
    let rows = keys.len() as i32 / cols;
    // the rounding is spread, so the last key ends where the others do
    let at = |i: i32, n: i32, from: i32, to: i32| from + i * (to - from + gap) / n;
    for (i, (b, _)) in keys.iter().enumerate() {
        let (c, l) = (i as i32 % cols, i as i32 / cols);
        let (x, y) = (at(c, cols, r.left, r.right), at(l, rows, r.top, r.bottom));
        let (x2, y2) = (at(c + 1, cols, r.left, r.right), at(l + 1, rows, r.top, r.bottom));
        place(*b as HWND, x, y, x2 - x - gap, y2 - y - gap);
    }
}

fn layout(h: HWND) {
    let (_, cy) = client(h);
    let (top, right) = body(h);
    let pad = px(14);
    place_segments(h, MODES, 4, pad, theme::head(h) + px(4));
    let keys = KEYS.with_borrow(Clone::clone);
    if MODE.get() == Mode::Converter {
        let unit = right - pad - px(130);
        place(item(CAT), pad, top + pad, px(220), px(240));
        place(item(FIELD), pad + px(4), top + px(76), unit - 2 * pad, px(44));
        place(item(FROM), unit, top + px(81), px(130), px(300));
        place(item(TO), unit, top + px(151), px(130), px(300));
        return;
    }
    place(item(FIELD), px(18), top + px(18), right - px(36), px(24));
    place(item(BACK), px(18), top + px(55), px(38), px(34));
    if MODE.get() == Mode::Programmer {
        let y = top + px(102);
        for i in 0..4 {
            place(item(BASE0 + i), pad, y + i as i32 * px(34), right - 2 * pad, px(34));
        }
        let (y, low) = (y + px(148), cy - pad);
        let split = pad + (right - 2 * pad - pad) * 3 / 7;
        let end = low - px(52);
        grid(&keys[16..28], 3, RECT { left: pad, top: y, right: split, bottom: end });
        grid(&keys[..16], 4, RECT { left: split + pad, top: y, right: right - pad, bottom: end });
        grid(&keys[28..29], 1, RECT { left: pad, top: end + px(6), right: split, bottom: low });
        grid(&keys[29..30], 1, RECT { left: split + pad, top: end + px(6), right: right - pad, bottom: low });
        return;
    }
    let wide = (right - 2 * pad) / 4;
    for i in 0..4 {
        place(item(KEY0 - 10 + i), pad + i as i32 * wide, top + px(104), wide, px(30));
    }
    let area = RECT { left: pad, top: top + px(140), right: right - pad, bottom: cy - pad };
    if keys.len() > 20 {
        let split = pad + (right - 2 * pad) * 3 / 7;
        grid(&keys[20..], 3, RECT { right: split - px(6), ..area });
        grid(&keys[..20], 4, RECT { left: split, ..area });
    } else if keys.len() == 20 {
        grid(&keys, 4, area);
    }
    let forget = button_width(item(FORGET));
    place(item(FORGET), client(h).0 - px(10) - forget, top + px(8), forget, px(30));
    place(item(HISTORY), right + px(10), top + px(46), px(SIDE - 14), cy - top - px(50));
}

fn paint(h: HWND, dc: HDC, r: RECT) {
    let p = style::pal();
    let (top, right) = body(h);
    draw::line(dc, r.left, r.right, top - 1);
    let end = DT_RIGHT | ONE | DT_END_ELLIPSIS;
    let v = VALUE.get();
    if MODE.get() == Mode::Converter {
        let unit = right - px(14) - px(130);
        let out = show(convert(chosen(CAT), v, chosen(FROM), chosen(TO)));
        let at = RECT { left: px(18), top: top + px(143), right: unit - px(10), bottom: top + px(193) };
        draw::line(dc, px(18), right - px(14), top + px(132));
        let ink = if STATE.get() == Shown::Good { p.text } else { p.dim };
        return draw::text(dc, &pretty(&out), at, ink, &draw::ui(32, 600), DT_LEFT | ONE | DT_END_ELLIPSIS);
    }
    let pro = MODE.get() == Mode::Programmer;
    let at = RECT { left: px(60), top: top + px(42), right: right - px(18), bottom: top + px(102) };
    if STATE.get() == Shown::Wrong {
        let s = t!("Не получается посчитать", "Cannot calculate that", pt: "Não dá para calcular isso");
        draw::text(dc, s, at, style::bad(), &draw::ui(20, 400), end);
    } else {
        let whole = if pro { in_base(v, radix()) } else { None };
        let s = whole.unwrap_or_else(|| pretty(&show(v)));
        let face = |size| if pro { draw::mono(size, 600) } else { draw::ui(size, 600) };
        // as large as fits
        let size = [46, 34, 26, 20]
            .into_iter()
            .skip(pro as usize)
            .find(|&n| draw::width(dc, &s, &face(n)) < at.right - at.left);
        let ink = if STATE.get() == Shown::Good { p.text } else { p.dim };
        draw::text(dc, &s, at, ink, &face(size.unwrap_or(16)), end);
    }
    if !pro {
        draw::fill(dc, &RECT { left: right, top, right: right + 1, bottom: r.bottom }, p.line);
        let at = RECT { left: right + px(20), top: top + px(8), right: r.right, bottom: top + px(38) };
        draw::text(dc, t!("История", "History", pt: "Histórico"), at, p.text, &draw::ui(14, 600), DT_LEFT | ONE);
    }
}

/// One row of a base: its name and the value in it.
fn base_row(d: &DRAWITEMSTRUCT) {
    let p = style::pal();
    let i = d.CtlID as usize - BASE0;
    let on = BASES[i] == RADIX.get();
    let name = [
        t!("Десятичная", "Decimal", pt: "Decimal"),
        t!("Шестнадцатеричная", "Hexadecimal", pt: "Hexadecimal"),
        t!("Восьмеричная", "Octal", pt: "Octal"),
        t!("Двоичная", "Binary", pt: "Binário"),
    ][i];
    draw::buffered(d.hDC, d.rcItem, |dc, r| {
        draw::fill(dc, &r, p.bg);
        if on {
            draw::round(dc, &r, draw::corner(8), p.active, None);
        }
        let at = RECT { left: r.left + px(14), right: r.left + px(140), ..r };
        let weight = if on { 600 } else { 400 };
        draw::text(dc, name, at, if on { p.text } else { p.dim }, &draw::ui(14, weight), DT_LEFT | ONE);
        let s = in_base(VALUE.get(), BASES[i]).unwrap_or_default();
        let at = RECT { left: at.right, right: r.right - px(10), ..r };
        draw::text(dc, &s, at, p.text, &draw::mono(15, 400), DT_LEFT | ONE | DT_END_ELLIPSIS);
    });
}

/// "(" or ")", whichever comes next.
fn bracket(s: &str) -> char {
    let open = s.chars().filter(|&c| c == '(').count() > s.chars().filter(|&c| c == ')').count();
    let after = s.trim_end().chars().last().is_some_and(|c| c.is_ascii_hexdigit() || ")%!π,.".contains(c));
    if open && after { ')' } else { '(' }
}

/// After a result, one of these goes on from it; anything else starts anew.
fn goes_on(key: &str) -> bool {
    matches!(
        key,
        "+" | "-" | "−" | "*" | "×" | "/" | "÷" | "%" | "^" | "!" | "mod" | "and" | "or" | "xor" | "<<" | ">>" | "±"
    )
}

fn press(key: &str) {
    let done = DONE.get();
    let mut s = text(item(FIELD));
    if done && key != "=" && key != "⌫" && !key.starts_with('M') {
        s = if goes_on(key) { typed(VALUE.get(), radix()) } else { String::new() };
    }
    match key {
        "C" => put(""),
        "=" => equals(),
        "⌫" => put(&s.chars().take(s.chars().count().saturating_sub(1)).collect::<String>()),
        "( )" => put(&format!("{s}{}", bracket(&s))),
        "±" => put(&signs(&s)
            .strip_prefix("−(")
            .and_then(|r| r.strip_suffix(')'))
            .map_or_else(|| format!("-({s})"), str::to_string)),
        "MC" => STORED.set(0.0),
        "MR" => put(&format!("{}{}", if done { "" } else { &s }, show(STORED.get()))),
        "M+" | "M−" => {
            if let Some(v) = value() {
                STORED.set(STORED.get() + if key == "M+" { v } else { -v });
            }
        }
        k if FUNCS.contains(&k) || k == "exp" => put(&format!("{s}{k}(")),
        "and" | "or" | "xor" | "mod" => put(&format!("{s} {key} ")),
        k if digit(k).is_some() => put(&format!("{s}{}", k.trim().to_lowercase())),
        k => put(&format!("{s}{k}")),
    }
}

/// The field after typing or pasting: letters vanish, the signs become those people write, the caret stays.
fn edited() {
    let f = item(FIELD);
    let s = text(f);
    if DONE.replace(false)
        && let Some(new) = s.strip_prefix(&BEFORE.take()).filter(|n| !n.is_empty())
    {
        // typed after the result: a sign goes on from it, anything else starts over
        let before = s[..s.len() - new.len()].to_string();
        if signs(&clean(new, MODE.get() == Mode::Programmer)).trim().is_empty() {
            set_text(f, &before); // a stray letter
            let n = before.encode_utf16().count();
            send(f, EM_SETSEL, n, n as isize);
            DONE.set(true);
            BEFORE.set(before);
            return;
        }
        let from = if goes_on(new) { typed(VALUE.get(), radix()) } else { String::new() };
        return put(&signs(&clean(&format!("{from}{new}"), MODE.get() == Mode::Programmer)));
    }
    let good = signs(&clean(&s, MODE.get() == Mode::Programmer));
    if good != s {
        let mut end = 0u32;
        send(f, EM_GETSEL, 0, &mut end as *mut u32 as isize);
        let gone = s.encode_utf16().count().saturating_sub(good.encode_utf16().count());
        let at = (end as usize).saturating_sub(gone);
        set_text(f, &good);
        send(f, EM_SETSEL, at, at as isize);
    }
    update();
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            MAIN_H.set(h as isize);
            theme::own_paint(h, paint);
            let names = [
                t!("Обычный", "Standard", pt: "Padrão"),
                t!("Инженерный", "Scientific", pt: "Científica"),
                t!("Программист", "Programmer", pt: "Programador"),
                t!("Конвертер", "Converter", pt: "Conversor"),
            ];
            segments(h, MODES, &names);
            let e = ctl(h, "EDIT", "", WS_TABSTOP | (ES_RIGHT | ES_AUTOHSCROLL) as u32, 0, FIELD);
            send(e, WM_SETFONT, font(style::ui_face(), 17, 400) as usize, 1);
            unsafe { SetPropW(e, w("wr-dim").as_ptr(), 1 as HANDLE) };
            list_box(h, HISTORY, 62, history_row);
            button(h, FORGET, t!("Очистить", "Clear", pt: "Limpar"), KIND_FLAT);
            let back = button(h, BACK, "\u{E750}", KIND_FLAT);
            unsafe { SetPropW(back, w("wr-big").as_ptr(), 1 as HANDLE) };
            for i in 0..4 {
                button(h, KEY0 - 10 + i, MEMORY[i], KIND_FLAT);
                ctl(h, "BUTTON", "", WS_TABSTOP | BS_OWNERDRAW as u32, 0, BASE0 + i);
            }
            let names: Vec<&str> = categories().iter().map(|c| c.0).collect();
            combo(h, CAT, &names);
            combo(h, FROM, &[]);
            combo(h, TO, &[]);
            fill_units();
        }
        WM_SIZE => layout(h),
        WM_SETFOCUS => {
            unsafe { SetFocus(item(FIELD)) };
        }
        WM_DRAWITEM => base_row(unsafe { &*(lp as *const DRAWITEMSTRUCT) }),
        WM_COMMAND => {
            let (id, code) = (wp & 0xffff, (wp >> 16) as u32);
            match id {
                FIELD if code == EN_CHANGE => edited(),
                CAT if code == CBN_SELCHANGE => {
                    fill_units();
                    update();
                }
                FROM | TO if code == CBN_SELCHANGE => update(),
                HISTORY if code == LBN_SELCHANGE => {
                    let i = send(item(HISTORY), LB_GETCURSEL, 0, 0);
                    if let Some(v) = LINES.with_borrow(|l| l.get(i.max(0) as usize).map(|l| l.1)) {
                        put(&show(v));
                        send(item(HISTORY), LB_SETCURSEL, usize::MAX, 0);
                        unsafe { SetFocus(item(FIELD)) };
                    }
                }
                FORGET => {
                    LINES.take();
                    fill_history();
                }
                8 => equals(),
                9 => put(""),
                10 => set_mode(h, Mode::Standard),
                11 => set_mode(h, Mode::Scientific),
                12 => set_mode(h, Mode::Programmer),
                13 => set_mode(h, Mode::Converter),
                i if (BASE0..BASE0 + 4).contains(&i) && code == BN_CLICKED => set_radix(h, BASES[i - BASE0]),
                i if code == BN_CLICKED => {
                    let key = match i {
                        BACK => Some("⌫"),
                        i if i >= KEY0 => KEYS.with_borrow(|k| k.get(i - KEY0).map(|k| k.1)),
                        i => i.checked_sub(KEY0 - 10).and_then(|i| MEMORY.get(i).copied()),
                    };
                    let Some(key) = key else { return 0 };
                    press(key);
                    unsafe { SetFocus(item(FIELD)) };
                    if !DONE.get() {
                        let n = text(item(FIELD)).encode_utf16().count();
                        send(item(FIELD), EM_SETSEL, n, n as isize);
                    }
                }
                _ => {}
            }
        }
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

pub fn run() {
    let h = window("wintools-calc", t!("Калькулятор", "Calculator", pt: "Calculadora"), 620, 560, proc, MAIN, 0);
    set_mode(h, Mode::Standard);
    let ctrl = |k: u8, id| (true, k as u16, id);
    crate::gui::run(
        h,
        &[(false, VK_RETURN, 8), (false, VK_ESCAPE, 9), ctrl(b'1', 10), ctrl(b'2', 11), ctrl(b'3', 12), ctrl(b'4', 13)],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programmers_bases() {
        assert_eq!(eval_in("beef and ff", 16), Some(0xef as f64));
        assert_eq!(eval_in("e+1", 16), Some(15.0));
        assert_eq!(eval_in("101<<1", 2), Some(10.0));
        assert_eq!(eval_in("19", 8), None);
        for (v, r) in [(48879.0, 16), (-10.0, 16), (-5.0, 2), (64.0, 8), (1.5, 10)] {
            assert_eq!(eval_in(&signs(&typed(v, r)), r), Some(v), "{v} {r}");
        }
        assert_eq!(in_base(48879.0, 2).unwrap(), "1011 1110 1110 1111");
        assert_eq!(in_base(1.5, 16), None);
    }

    #[test]
    fn numbers_read_as_people_write_them() {
        assert_eq!(pretty("-15380.5"), "−15\u{A0}380,5"); // tests run in Russian
        assert_eq!(pretty("380"), "380");
        assert_eq!(pretty("(1.5*10^-12)"), "1,5 × 10^−12");
        assert_eq!(bracket("2×(3"), ')');
        assert_eq!(bracket("2×"), '(');
        assert_eq!(bracket("(2×"), '(');
        assert_eq!(
            (digit("C"), digit("C "), digit("e"), digit("7"), digit("exp")),
            (None, Some(12), None, Some(7), None)
        );
    }

    #[test]
    fn letters_are_dropped() {
        assert_eq!(clean("2+аб3qz*(4,5)", false), "2+3*(4,5)");
        assert_eq!(clean("sqrt(9)z", false), "sqrt(9)");
        assert_eq!(clean("sin(90)+0xFF", true), "sin(90)+0xff");
        assert_eq!(clean("0xff", false), "0");
    }

    #[test]
    fn evaluates_with_precedence() {
        for (s, v) in [
            ("1+2*3", "7"),
            ("0,1+0,2", "0.3"),
            ("-2^2", "-4"),
            ("2^3^2", "512"),
            ("sqrt(16)/2", "2"),
            ("50%*200", "100"),
            ("(1+2)×3", "9"),
            ("sin(180)", "0"),
            ("cos(60)", "0.5"),
            ("log(1000)", "3"),
            ("5!", "120"),
            ("0xff and 0x0f", "15"),
            ("1<<4|1", "17"),
            ("6 xor 3", "5"),
            ("7 mod 4", "3"),
            ("~0", "-1"),
        ] {
            assert_eq!(eval(s).map(show).as_deref(), Some(v), "{s}");
        }
        for s in [
            "",
            "1/0",
            "1+",
            "(1",
            "abc",
            "tan(90)",
            "1.5 and 1",
            "1<<99",
            "200!",
            &"(".repeat(10_000),
            &"√".repeat(999),
        ] {
            assert_eq!(eval(s), None, "{s}");
        }
        let big = eval("2^70").unwrap();
        assert!((eval(&show(big)).unwrap() / big - 1.0).abs() < 1e-9);
        assert_eq!(show(convert(5, 100.0, 0, 1)), "212");
        assert_eq!(show(convert(0, 1.0, 3, 2)), "1000");
    }
}
