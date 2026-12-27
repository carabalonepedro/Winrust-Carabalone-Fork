//! How a profile looks: the faces it can wear, and the window in which name, colour and face are chosen.
use crate::{
    anim, cine_people as people,
    cine_people::{COLOURS, Person},
    draw,
    gui::*,
    theme,
};
use std::cell::RefCell;
use windows_sys::Win32::Graphics::Gdi::{DT_CENTER, DT_LEFT, HDC};
use winrust_common::{motion, style::pal, t};

/// As many as cine.exe knows (`people::FACES`); the first is the initial of the name.
pub const FACES: usize = 9;

const WHITE: u32 = 0x00FF_FFFF;
const DARK: u32 = 0x0030_2A26;

/// Draws it on a tile that has its colour already.
pub fn face(dc: HDC, r: &RECT, who: &Person) {
    let wide = r.right - r.left;
    let ground = COLOURS[who.colour % COLOURS.len()];
    // in hundredths of the tile: the middle, the size, and the diameter of the corners
    let shape = |x: i32, y: i32, w: i32, h: i32, corner: i32, ink: u32| {
        let of = |v: i32| (v as f32 * wide as f32 / 100.0).round() as i32;
        let (left, top) = (r.left + of(2 * x - w) / 2, r.top + of(2 * y - h) / 2);
        let to = RECT { left, top, right: left + of(w).max(1), bottom: top + of(h).max(1) };
        draw::round(dc, &to, of(corner), ink, None);
    };
    let dot = |x, y, d, ink| shape(x, y, d, d, d, ink);
    // the lower half of a disc; what stands beside it comes after it
    let grin = |y: i32, d: i32| {
        dot(50, y, d, WHITE);
        shape(50, y - d / 4 - 1, d + 4, d / 2 + 2, 0, ground);
    };
    match who.face % FACES {
        1 => {
            grin(56, 44);
            dot(34, 40, 13, WHITE);
            dot(66, 40, 13, WHITE);
        }
        2 => {
            grin(58, 34);
            dot(34, 40, 13, WHITE);
            shape(66, 41, 18, 6, 6, WHITE);
        }
        3 => {
            shape(50, 35, 64, 6, 6, DARK);
            shape(33, 42, 28, 20, 14, DARK);
            shape(67, 42, 28, 20, 14, DARK);
            shape(28, 38, 9, 4, 4, WHITE);
            shape(62, 38, 9, 4, 4, WHITE);
            shape(50, 70, 30, 7, 7, WHITE);
        }
        4 => {
            shape(50, 23, 4, 14, 0, WHITE);
            dot(50, 16, 10, WHITE);
            shape(18, 54, 8, 20, 6, WHITE);
            shape(82, 54, 8, 20, 6, WHITE);
            shape(50, 54, 56, 50, 16, WHITE);
            dot(38, 47, 13, ground);
            dot(62, 47, 13, ground);
            (0..3).for_each(|i| shape(40 + i * 10, 67, 7, 7, 2, ground));
        }
        5 => {
            dot(28, 28, 24, DARK);
            dot(72, 28, 24, DARK);
            shape(50, 53, 64, 58, 56, WHITE);
            shape(36, 50, 18, 21, 18, DARK);
            shape(64, 50, 18, 21, 18, DARK);
            dot(37, 48, 6, WHITE);
            dot(63, 48, 6, WHITE);
            shape(50, 64, 12, 8, 8, DARK);
        }
        6 => {
            shape(50, 47, 52, 56, 52, WHITE);
            shape(50, 59, 52, 28, 0, WHITE);
            (0..3).for_each(|i| dot(33 + i * 17, 73, 18, WHITE));
            dot(41, 45, 11, DARK);
            dot(61, 45, 11, DARK);
            shape(51, 58, 8, 10, 8, DARK);
        }
        7 => {
            dot(50, 42, 46, WHITE);
            dot(52, 43, 24, DARK);
            dot(57, 38, 8, WHITE);
            shape(50, 78, 26, 7, 7, WHITE);
        }
        8 => {
            shape(33, 48, 20, 6, 6, WHITE);
            shape(67, 48, 20, 6, 6, WHITE);
            dot(50, 67, 12, WHITE);
            let of = |v: i32| v * wide / 100;
            let z = RECT { left: r.left + of(66), top: r.top + of(8), right: r.left + of(90), bottom: r.top + of(36) };
            draw::text(dc, "z", z, WHITE, &draw::ui(logical(wide * 22 / 100), 600), DT_CENTER | draw::ONE);
        }
        _ => {
            let f = draw::ui(logical(wide * 40 / 100), 600);
            let first = Some(people::initial(&who.name)).filter(|s| !s.is_empty());
            draw::text(dc, first.as_deref().unwrap_or("?"), *r, WHITE, &f, DT_CENTER | draw::ONE);
        }
    }
}

fn logical(v: i32) -> i32 {
    v * 100 / px(100).max(1)
}

pub enum Said {
    Save(Person),
    /// The profile is to go.
    Part,
}

struct Edit {
    who: Person,
    hot: Option<Spot>,
    done: Option<bool>, // it is closed: whether something is to be done
    part: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Spot {
    Colour(usize),
    Face(usize),
}

thread_local!(static E: RefCell<Edit> = const { RefCell::new(Edit {
    who: Person { n: 0, name: String::new(), colour: 0, face: 0 }, hot: None, done: None, part: false,
}) });

const NAME: usize = 100;
const PART: usize = 101;
const STEP: usize = 1; // timer: a frame of a movement
const HOVER: i32 = 7000; // keys of motion

const LEFT: i32 = 188; // right of the large picture

fn colour_at(i: usize) -> RECT {
    let x = LEFT + i as i32 * 38;
    RECT { left: px(x), top: px(130), right: px(x) + px(30), bottom: px(130) + px(30) }
}

fn face_at(i: usize) -> RECT {
    let x = 24 + i as i32 * 52;
    RECT { left: px(x), top: px(214), right: px(x) + px(44), bottom: px(214) + px(44) }
}

fn spots() -> impl Iterator<Item = (Spot, RECT)> {
    let colours = (0..COLOURS.len()).map(|i| (Spot::Colour(i), colour_at(i)));
    colours.chain((0..FACES).map(|i| (Spot::Face(i), face_at(i))))
}

fn paint(h: HWND, dc: HDC, _: RECT) {
    motion::BUSY.set(false);
    let p = pal();
    let (who, hot) = E.with_borrow(|e| (e.who.clone(), e.hot));
    let large = RECT { left: px(24), top: px(24), right: px(24 + 140), bottom: px(24 + 140) };
    draw::round(dc, &large, draw::corner(16), COLOURS[who.colour % COLOURS.len()], None);
    face(dc, &large, &who);
    let said = |s: &str, x: i32, y: i32| {
        let r = RECT { left: px(x), top: px(y), right: px(x + 300), bottom: px(y + 20) };
        draw::text(dc, s, r, p.dim, &draw::ui(13, 400), DT_LEFT | draw::ONE);
    };
    said(t!("Имя", "Name", pt: "Nome"), LEFT, 24);
    said(t!("Цвет", "Colour", pt: "Cor"), LEFT, 104);
    said(t!("Лицо", "Face", pt: "Rosto"), 24, 188);
    for (i, (spot, r)) in spots().enumerate() {
        let (on, ink, corner) = match spot {
            Spot::Colour(c) => (who.colour == c, COLOURS[c], px(30)),
            Spot::Face(f) => (who.face == f, COLOURS[who.colour % COLOURS.len()], draw::corner(10)),
        };
        let up = motion::hover(HOVER + i as i32, hot == Some(spot));
        let picked = motion::level(HOVER + 100 + i as i32, on);
        let ring = anim::mix(anim::mix(p.bg, p.active, up), p.text, picked);
        for (d, ink) in [(px(4), ring), (px(2), p.bg), (0, ink)] {
            let r = RECT { left: r.left - d, top: r.top - d, right: r.right + d, bottom: r.bottom + d };
            draw::round(dc, &r, if corner == 0 { 0 } else { corner + 2 * d }, ink, None);
        }
        if let Spot::Face(f) = spot {
            face(dc, &r, &Person { face: f, ..who.clone() });
        }
    }
    if motion::BUSY.get() {
        motion::frame(h, STEP);
    }
}

fn pick(h: HWND, s: Spot) {
    E.with_borrow_mut(|e| match s {
        Spot::Colour(c) => e.who.colour = c,
        Spot::Face(f) => e.who.face = f,
    });
    redraw(h);
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let over = |lp| spots().find(|(_, r)| draw::inside(r, draw::point(lp))).map(|x| x.0);
    match msg {
        WM_COMMAND => match (wp & 0xffff, (wp >> 16) as u32) {
            (NAME, EN_CHANGE) => {
                let name = text(unsafe { GetDlgItem(h, NAME as i32) });
                E.with_borrow_mut(|e| e.who.name = name.trim().to_string());
                redraw(h);
            }
            (NAME, _) => {}
            (id, _) if id == IDOK as usize => {
                // without a name there is nothing to save
                let empty = E.with_borrow(|e| e.who.name.is_empty());
                if empty {
                    unsafe { SetFocus(GetDlgItem(h, NAME as i32)) };
                } else {
                    E.with_borrow_mut(|e| e.done = Some(true));
                }
            }
            (id, _) if id == IDCANCEL as usize => E.with_borrow_mut(|e| e.done = Some(false)),
            (PART, _) => E.with_borrow_mut(|e| (e.part, e.done) = (true, Some(true))),
            _ => {}
        },
        WM_CLOSE => E.with_borrow_mut(|e| e.done = Some(false)),
        WM_TIMER if wp == STEP => redraw(h),
        WM_LBUTTONDOWN => over(lp).into_iter().for_each(|s| pick(h, s)),
        WM_MOUSEMOVE => {
            draw::track_leave(h);
            let new = over(lp);
            if E.with_borrow_mut(|e| std::mem::replace(&mut e.hot, new)) != new {
                redraw(h);
            }
        }
        WM_MOUSELEAVE => {
            E.with_borrow_mut(|e| e.hot = None);
            redraw(h);
        }
        WM_SETCURSOR if E.with_borrow(|e| e.hot.is_some()) && lp & 0xffff == HTCLIENT as isize => {
            draw::hand();
            return 1;
        }
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

/// The arrows up and down go through the faces, the pages through the colours: the name does not need them.
fn step(key: u16) -> Option<Spot> {
    let (c, f) = E.with_borrow(|e| (e.who.colour % COLOURS.len(), e.who.face % FACES));
    Some(match key {
        VK_DOWN => Spot::Face((f + 1) % FACES),
        VK_UP => Spot::Face((f + FACES - 1) % FACES),
        VK_NEXT => Spot::Colour((c + 1) % COLOURS.len()),
        VK_PRIOR => Spot::Colour((c + COLOURS.len() - 1) % COLOURS.len()),
        _ => return None,
    })
}

/// Name, colour and face of a profile, new or not. `parts`: it can also be deleted. None: nothing is to change.
pub fn edit(owner: HWND, who: Person, parts: bool) -> Option<Said> {
    let new = who.name.is_empty();
    let title = if new {
        t!("Новый профиль", "New profile", pt: "Novo perfil")
    } else {
        t!("Профиль", "Profile", pt: "Editar perfil")
    };
    let name = who.name.clone();
    E.set(Edit { who, hot: None, done: None, part: false });
    motion::forget(|k| k >= HOVER);
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let h = window("wintools-cine-face", title, 524, 372, proc, style, WS_EX_DLGMODALFRAME);
    theme::own_paint(h, paint);
    let field = field(h, NAME, "\u{E77B}", t!("Как вас зовут?", "What is your name?", pt: "Como você se chama?"));
    send(field, EM_SETLIMITTEXT, 24, 0);
    set_text(field, &name);
    let save =
        if new { t!("Создать", "Create", pt: "Criar") } else { t!("Сохранить", "Save", pt: "Salvar") };
    let ok = ctl(h, "BUTTON", save, WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0, IDOK as usize);
    set_kind(ok, KIND_ACCENT);
    let no = button(h, IDCANCEL as usize, t!("Отмена", "Cancel", pt: "Cancelar"), 0);
    let (cx, cy) = client(h);
    let y = cy - px(18 + 36);
    place_field(field, px(LEFT), px(48), cx - px(LEFT + 24), px(36));
    place(ok, cx - px(24 + 110), y, px(110), px(36));
    place(no, cx - px(24 + 110 + 10 + 110), y, px(110), px(36));
    if parts {
        let b = button(h, PART, t!("Удалить", "Delete", pt: "Apagar perfil"), KIND_BAD);
        place(b, px(24), y, button_width(b), px(36));
    }
    theme::attach(h);
    unsafe {
        let (mut o, mut r): (RECT, RECT) = std::mem::zeroed();
        GetWindowRect(owner, &mut o);
        GetWindowRect(h, &mut r);
        SetWindowLongPtrW(h, GWLP_HWNDPARENT, owner as isize);
        let (x, y) = ((o.left + o.right - r.right + r.left) / 2, (o.top + o.bottom - r.bottom + r.top) / 2);
        SetWindowPos(h, HWND_TOP, x, y.max(0), 0, 0, SWP_NOSIZE);
        EnableWindow(owner, 0);
        anim::open(h);
        ShowWindow(h, SW_SHOW);
        SetFocus(field);
        send(field, EM_SETSEL, 0, -1);
        let mut m: MSG = std::mem::zeroed();
        while E.with_borrow(|e| e.done.is_none()) {
            if GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) <= 0 {
                PostQuitMessage(m.wParam as i32); // the owner was closed meanwhile: its own loop must hear it too
                break;
            }
            if m.message == WM_TIMER && anim::tick(m.hwnd, m.wParam) {
                continue;
            }
            if m.message == WM_KEYDOWN
                && (m.hwnd == h || IsChild(h, m.hwnd) != 0)
                && let Some(s) = step(m.wParam as u16)
            {
                pick(h, s);
                continue;
            }
            if IsDialogMessageW(h, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        EnableWindow(owner, 1);
        DestroyWindow(h);
        SetForegroundWindow(owner);
    }
    E.with_borrow(|e| match (e.done, e.part) {
        (Some(true), true) => Some(Said::Part),
        (Some(true), false) => Some(Said::Save(e.who.clone())),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_to_pick_lies_on_another() {
        let all: Vec<_> = spots().collect();
        assert_eq!(all.len(), COLOURS.len() + FACES);
        for (i, (_, a)) in all.iter().enumerate() {
            assert!(a.right + px(4) <= px(508), "{i}");
            for (_, b) in &all[..i] {
                assert!(a.left >= b.right + px(6) || a.top >= b.bottom + px(6), "{i}");
            }
        }
    }

    #[test]
    fn keys_go_round() {
        E.with_borrow_mut(|e| (e.who.colour, e.who.face) = (0, FACES - 1));
        assert_eq!((step(VK_DOWN), step(VK_PRIOR)), (Some(Spot::Face(0)), Some(Spot::Colour(COLOURS.len() - 1))));
        assert_eq!(step(VK_LEFT), None);
    }
}
