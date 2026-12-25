//! Who watches: the tiles they are picked from, and what is said of what they have begun.
use crate::{draw, gui::*};
use windows_sys::Win32::{
    Foundation::RECT,
    Graphics::Gdi::{DT_CENTER, DT_END_ELLIPSIS, HDC},
};
use winrust_common::{style::pal, t, tf};

pub struct Person {
    pub n: u64,
    pub name: String,
    pub colour: usize,
}

const TILE: i32 = 140;
const GAP: i32 = 32;
const HIGH: i32 = TILE + 56;

/// Red, on any poster and in any style.
const SEEN: u32 = 0x0038_38E0;

/// White can be read on each of them.
pub const COLOURS: [u32; 8] =
    [0x00B0_6A2E, 0x004A_4AC8, 0x0050_8A2E, 0x0010_6CC4, 0x00A0_4A8A, 0x0078_7A1E, 0x0060_5A5A, 0x0082_40C0];

/// Where `n` tiles stand, in the middle of the window.
pub fn area(cx: i32, top: i32, bottom: i32, n: usize) -> RECT {
    let fit = ((cx - px(64) + px(GAP)) / px(TILE + GAP)).clamp(1, 5).min(n.max(1) as i32);
    let wide = fit * px(TILE + GAP) - px(GAP);
    RECT { left: (cx - wide) / 2, right: (cx + wide) / 2, top: top + px(132), bottom }
}

pub fn columns(a: &RECT) -> i32 {
    ((a.right - a.left + px(GAP)) / px(TILE + GAP)).max(1)
}

pub fn rows_high(a: &RECT, n: i32) -> i32 {
    let c = columns(a);
    (n + c - 1) / c * px(HIGH) + px(12)
}

pub fn tile(a: &RECT, i: i32, scroll: i32) -> RECT {
    let c = columns(a);
    let (left, top) = (a.left + i % c * px(TILE + GAP), a.top + px(8) + i / c * px(HIGH) - scroll);
    RECT { left, top, right: left + px(TILE), bottom: top + px(TILE) }
}

/// `p` = None: the one that makes a new one. `lit`: the pointer or the keyboard is on it.
pub fn draw_tile(dc: HDC, r: &RECT, who: Option<&Person>, lit: f32, now: bool) {
    let p = pal();
    if lit > 0.0 || now {
        let d = px(4);
        let ring = RECT { left: r.left - d, top: r.top - d, right: r.right + d, bottom: r.bottom + d };
        let ink = if now { p.accent } else { crate::anim::mix(p.bg, p.accent, lit) };
        draw::round(dc, &ring, draw::corner(20), ink, None);
        let d = px(2);
        let gap = RECT { left: r.left - d, top: r.top - d, right: r.right + d, bottom: r.bottom + d };
        draw::round(dc, &gap, draw::corner(18), p.bg, None);
    }
    let words = RECT { top: r.bottom + px(10), bottom: r.bottom + px(34), ..*r };
    let cut = DT_CENTER | draw::ONE | DT_END_ELLIPSIS;
    let (name, ink) = match who {
        Some(w) => {
            draw::round(dc, r, draw::corner(16), COLOURS[w.colour % COLOURS.len()], None);
            draw::text(dc, &initial(&w.name), *r, 0x00FF_FFFF, &draw::ui(56, 600), DT_CENTER | draw::ONE);
            (w.name.as_str(), p.text)
        }
        None => {
            draw::round(dc, r, draw::corner(16), crate::anim::mix(p.hover, p.active, lit), None);
            draw::glyph(dc, "\u{E710}", *r, p.dim, 36);
            (t!("Новый профиль", "New profile", pt: "Novo perfil"), p.dim)
        }
    };
    draw::text(dc, name, words, ink, &draw::ui(15, if now { 600 } else { 400 }), cut);
}

fn initial(name: &str) -> String {
    name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default()
}

pub fn clock(s: u64) -> String {
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// What stands under a title that was begun.
pub fn goes_on(part: Option<(u64, u64)>, pos: u64, len: u64) -> String {
    let part = part.map(|(s, n)| format!("{s}×{n:02}"));
    let left = len.saturating_sub(pos).div_ceil(60);
    let left = tf!("осталось {left} мин", "{left} min left", pt: "faltam {left} min");
    match (part, len > 0) {
        (Some(p), true) => format!("{p}  ·  {left}"),
        (Some(p), false) => tf!("Дальше: {p}", "Next: {p}", pt: "Próximo: {p}"),
        (None, _) => left,
    }
}

/// How far it was seen, on the lower edge of its poster.
pub fn draw_part(dc: HDC, card: &RECT, pos: u64, len: u64) {
    if len == 0 {
        return;
    }
    let r = RECT {
        left: card.left + px(8),
        right: card.right - px(8),
        top: card.bottom - px(12),
        bottom: card.bottom - px(8),
    };
    draw::round(dc, &r, px(4), 0x0040_4040, None);
    let wide = ((r.right - r.left) as f64 * pos.min(len) as f64 / len as f64) as i32;
    draw::round(dc, &RECT { right: r.left + wide.max(px(4)), ..r }, px(4), SEEN, None);
}

/// The little button on the corner of a card or a tile.
pub fn corner_of(card: &RECT) -> RECT {
    RECT { left: card.right - px(38), right: card.right - px(8), top: card.top + px(8), bottom: card.top + px(38) }
}

pub fn draw_corner(dc: HDC, card: &RECT, glyph: &str, over: bool) {
    let p = pal();
    let r = corner_of(card);
    draw::round(dc, &r, px(30), if over { p.accent } else { p.bg }, None);
    draw::glyph(dc, glyph, r, if over { draw::on(p.accent) } else { p.text }, 12);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_stand_in_the_middle() {
        for (cx, n) in [(820, 1), (820, 9), (1180, 3), (1920, 9)] {
            let a = area(px(cx), 0, px(800), n);
            assert_eq!(a.left, px(cx) - a.right);
            let last = tile(&a, columns(&a) - 1, 0);
            assert!(last.right <= a.right && a.left >= 0, "{cx} {n}");
            assert!(tile(&a, columns(&a), 0).top > last.bottom);
        }
        assert_eq!(columns(&area(px(1920), 0, px(800), 9)), 5);
    }

    #[test]
    fn what_was_begun_is_told() {
        assert!(
            goes_on(Some((1, 3)), 600, 1800).starts_with("1×03") && goes_on(Some((1, 3)), 600, 1800).contains("20")
        );
        assert!(goes_on(Some((1, 4)), 0, 0).contains("1×04"));
        assert_eq!((clock(65), clock(3725)), ("1:05".into(), "1:02:05".into()));
        assert_eq!((initial("ana"), initial("")), ("A".into(), String::new()));
    }
}
