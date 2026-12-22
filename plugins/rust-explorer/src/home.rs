//! The window's first page: the pinned folders as four plates and the files opened last, as Windows remembers them.
#![allow(unsafe_op_in_unsafe_fn)]
use super::{
    panes::per_pane,
    ui::{faded, fill, font, pal, sc, text, ui_face},
    *,
};
use std::cell::Cell;
use windows_sys::Win32::{
    Graphics::Gdi::*,
    UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
};
use winrust_common::motion;

const ROW: i32 = 40;
const PLATE: i32 = 104;
const HEAD: i32 = 44;

struct Card {
    name: String,
    note: String,
    glyph: &'static str,
    path: PathBuf,
}
struct Recent {
    name: String,
    place: String,
    when: String,
    path: PathBuf,
}

per_pane! {
    static WND: Cell<isize> = Cell::new(0);
    static CARDS: RefCell<Vec<Card>> = RefCell::new(Vec::new());
    static LAST: RefCell<Vec<Recent>> = RefCell::new(Vec::new());
    static HOT: Cell<i32> = Cell::new(-1);
    static FADE: RefCell<Vec<(i32, f32, u64)>> = RefCell::new(Vec::new());
    static SCROLL: Cell<i32> = Cell::new(0);
    static SHOWN: Cell<u64> = Cell::new(0);
}

pub fn window() -> HWND {
    WND.get() as HWND
}

pub unsafe fn create(h: HWND) {
    WND.set(CreateWindowExW(
        0,
        w("RxHome").as_ptr(),
        ptr::null(),
        WS_CHILD | WS_CLIPSIBLINGS,
        0,
        0,
        0,
        0,
        h,
        0 as _,
        GetModuleHandleW(ptr::null()),
        ptr::null(),
    ) as isize);
    panes::adopt(window());
}

pub fn show(on: bool) {
    let list = ST.with_borrow(|s| s.list);
    unsafe {
        let header = SendMessageW(list, LVM_GETHEADER, 0, 0) as HWND;
        if !header.is_null() {
            let details = SendMessageW(list, LVM_GETVIEW, 0, 0) == LV_VIEW_DETAILS as isize;
            ShowWindow(header, if !on && details { SW_SHOWNA } else { SW_HIDE });
        }
    }
    let h = window();
    unsafe {
        if on {
            refresh();
            SHOWN.set(motion::now());
            if panes::now() == panes::SECOND && !panes::both_shown() {
                return; // no room for this pane now: the layout brings the page when there is
            }
            SetWindowPos(h, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            InvalidateRect(h, ptr::null(), 0);
        } else if IsWindowVisible(h) != 0 {
            ShowWindow(h, SW_HIDE);
        }
    }
}

fn refresh() {
    LAST.set(unsafe { recent_files(12) });
    let room = if LAST.with_borrow(Vec::is_empty) { 8 } else { 4 };
    let cards = ui::pinned()
        .into_iter()
        .filter(|(p, ..)| recents::far(p) || p.is_dir())
        .take(room)
        .map(|(path, name, glyph)| {
            // a folder of another computer is not counted: one that is off would hold up the window
            let note = if recents::far(&path) {
                path.to_string_lossy().into_owned()
            } else {
                ui::items(fs::read_dir(&path).map_or(0, |d| d.take(10_000).count()))
            };
            Card { note, name, glyph, path }
        })
        .collect();
    CARDS.set(cards);
}

/// The files opened last: Windows keeps a shortcut to each one, the newest ones are read.
unsafe fn recent_files(n: usize) -> Vec<Recent> {
    if !recents::allowed() {
        return vec![];
    }
    let dir = PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join(r"Microsoft\Windows\Recent");
    let mut links: Vec<(std::time::SystemTime, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    links.sort_by_key(|l| std::cmp::Reverse(l.0));
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for (when, link) in links.into_iter().take(60) {
        let Some(path) = sh::link_target(&link) else { continue };
        // a network file is listed without being looked for: a computer that is off would hold up the window
        if !recents::far(&path) && !path.is_file() || !seen.insert(path.to_string_lossy().to_lowercase()) {
            continue;
        }
        let place = path.parent().map_or(String::new(), |p| {
            let v: Vec<_> = p
                .components()
                .filter_map(|c| match c {
                    std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                    std::path::Component::Prefix(s) => Some(s.as_os_str().to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect();
            v[v.len().saturating_sub(2)..].join(" \u{203A} ")
        });
        out.push(Recent {
            name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            place,
            when: ago(when),
            path,
        });
        if out.len() == n {
            break;
        }
    }
    out
}

/// "5 min ago", "2 h ago", then the day.
fn ago(t: std::time::SystemTime) -> String {
    let s = t.elapsed().map_or(0, |d| d.as_secs());
    match s {
        0..60 => t!("только что", "just now", pt: "agora", es: "ahora", de: "gerade eben", fr: "à l’instant").into(),
        60..3600 => {
            tf!("{} мин назад", "{} min ago", pt: "há {} min", es: "hace {} min", de: "vor {} Min.", fr: "il y a {} min", s / 60)
        }
        3600..21600 => {
            tf!("{} ч назад", "{} h ago", pt: "há {} h", es: "hace {} h", de: "vor {} Std.", fr: "il y a {} h", s / 3600)
        }
        _ => ui::friendly_date(
            t.duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| (d.as_nanos() / 100) as u64 + 116_444_736_000_000_000),
        ),
    }
}

/// The drive Windows is on, beside the page's field: its name, what is free and a bar.
pub unsafe fn disk(dc: HDC, r: RECT, bold: HFONT, plain: HFONT) {
    let root = format!("{}\\", env::var("SystemDrive").unwrap_or("C:".into()));
    let Some((free, total)) = ui::drive_capacity(&root).filter(|(_, total)| *total != 0) else { return };
    let line = RECT { bottom: r.top + sc(34), ..r };
    SelectObject(dc, bold);
    text(
        dc,
        &tf!("Диск {}", "Disk {}", pt: "Disco {}", es: "Disco {}", de: "Datenträger {}", fr: "Disque {}", root.trim_end_matches('\\')),
        line,
        pal().text,
        DT_LEFT,
    );
    SelectObject(dc, plain);
    text(
        dc,
        &tf!("{} ГБ свободно", "{} GB free", pt: "{} GB livres", es: "{} GB libres", de: "{} GB frei", fr: "{} Go libres", free >> 30),
        line,
        pal().dim,
        DT_RIGHT,
    );
    let used = 1.0 - free as f32 / total as f32;
    let bar = RECT { left: r.left, top: r.top + sc(35), right: r.right, bottom: r.top + sc(41) };
    fill(dc, bar, winrust_common::style::tok().track, sc(6));
    fill(
        dc,
        RECT { right: bar.left + ((bar.right - bar.left) as f32 * used) as i32, ..bar },
        if used > 0.9 { winrust_common::style::bad() } else { pal().accent },
        sc(6),
    );
}

struct Places {
    intro: RECT,
    cards: Vec<RECT>,
    heads: [RECT; 2],
    rows: Vec<RECT>,
    storage: RECT,
    height: i32,
}

fn places(cw: i32) -> Places {
    let (l, r) = (sc(ui::PAD).min(cw / 20), cw - sc(ui::PAD).min(cw / 20));
    let (nc, nr) = (CARDS.with_borrow(|c| c.len()) as i32, LAST.with_borrow(|c| c.len()) as i32);
    let cols = if ui::settled(cw) >= sc(660) { 4 } else { 2 };
    let mut y = -SCROLL.get();
    let intro = RECT { left: l, top: y, right: r, bottom: y + sc(80) };
    y = intro.bottom;
    let gap = sc(12);
    let cwid = (r - l - gap * (cols - 1)) / cols;
    let h0 = RECT { left: l, top: y, right: r, bottom: y + sc(HEAD) };
    y += sc(HEAD);
    let cards: Vec<RECT> = (0..nc)
        .map(|i| {
            let (x, t) = (l + (i % cols) * (cwid + gap), y + (i / cols) * (sc(PLATE) + gap));
            RECT { left: x, top: t, right: x + cwid, bottom: t + sc(PLATE) }
        })
        .collect();
    y = cards.last().map_or(y, |c| c.bottom) + sc(16);
    let h1 = RECT { left: l, top: y, right: r, bottom: y + sc(HEAD) };
    y += sc(HEAD);
    let rows: Vec<RECT> =
        (0..nr).map(|i| RECT { left: l, top: y + i * sc(ROW), right: r, bottom: y + (i + 1) * sc(ROW) }).collect();
    y = rows.last().map_or(y + sc(28), |c| c.bottom) + sc(20);
    let storage = RECT { left: l, top: y, right: r, bottom: y + sc(104) };
    let height = storage.bottom + SCROLL.get() + sc(24);
    Places { intro, cards, heads: [h0, h1], rows, storage, height }
}

unsafe fn client(h: HWND) -> RECT {
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(h, &mut r);
    r
}

fn hit(p: &Places, x: i32, y: i32) -> i32 {
    let on = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    p.cards
        .iter()
        .position(on)
        .map(|i| i as i32)
        .or_else(|| p.rows.iter().position(on).map(|i| 100 + i as i32))
        .unwrap_or(-1)
}

fn fade(k: i32) -> f32 {
    let (now, on) = (motion::now(), HOT.get() == k);
    FADE.with_borrow_mut(|f| {
        let i = match f.iter().position(|e| e.0 == k) {
            Some(i) => i,
            None if on => {
                f.push((k, 0.0, now));
                f.len() - 1
            }
            None => return 0.0,
        };
        f[i].1 = motion::step(
            f[i].1,
            if on { 1.0 } else { 0.0 },
            now.saturating_sub(f[i].2).min(50) as f32,
            motion::TOUCH,
            motion::RELEASE,
        );
        f[i].2 = now;
        let v = f[i].1;
        if v != if on { 1.0 } else { 0.0 } {
            motion::frame(window(), 4);
        } else if !on {
            f.swap_remove(i);
        }
        motion::blade(v)
    })
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    [0, 8, 16].into_iter().fold(0, |v, k| {
        let (x, y) = (((a >> k) & 255) as f32, ((b >> k) & 255) as f32);
        v | ((x + (y - x) * t).round() as u32) << k
    })
}

unsafe fn paint(h: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let wdc = BeginPaint(h, &mut ps);
    let cr = client(h);
    let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cr.right.max(1), cr.bottom.max(1)));
    let old = SelectObject(dc, bmp);
    let t = if motion::enabled() { motion::progress(SHOWN.get(), 0.0, motion::QUICK) } else { 1.0 };
    let k = motion::enter(t);
    if t < 1.0 {
        motion::frame(h, 4);
    }
    fill(dc, cr, pal().bg, 0);
    SetBkMode(dc, TRANSPARENT as i32);
    let (p, dx) = (places(cr.right), ((1.0 - k) * sc(12) as f32) as i32);
    let (f_head, f_name, f_note, f_glyph, f_small) = (
        font(20, 600, ui_face()) as HFONT,
        font(15, 600, ui_face()) as HFONT,
        font(14, 400, ui_face()) as HFONT,
        font(24, 400, winrust_common::style::icon_face()) as HFONT,
        font(17, 400, winrust_common::style::icon_face()) as HFONT,
    );
    let of = SelectObject(dc, f_head);
    let mv = |r: RECT| RECT { left: r.left + dx, right: r.right + dx, ..r };
    let (bg, txt, dim) = (pal().bg, pal().text, pal().dim);
    let intro = mv(p.intro);
    faded(dc, crate::place::home_label(), RECT { bottom: intro.top + sc(34), ..intro }, txt, DT_LEFT, k);
    SelectObject(dc, f_note);
    faded(
        dc,
        t!("Закреплённые папки и последние файлы", "Pinned folders and recent files", pt: "Pastas fixadas e arquivos recentes", es: "Carpetas ancladas y archivos recientes"),
        RECT { top: intro.top + sc(35), bottom: intro.top + sc(58), ..intro },
        dim,
        DT_LEFT,
        k,
    );
    SelectObject(dc, f_head);
    faded(
        dc,
        t!("Закреплённые", "Pinned", pt: "Fixados", es: "Anclados", de: "Angeheftet", fr: "Épinglés"),
        mv(p.heads[0]),
        txt,
        DT_LEFT,
        k,
    );
    CARDS.with_borrow(|cards| {
        for (i, (c, r)) in cards.iter().zip(&p.cards).enumerate() {
            let r = mv(*r);
            let under = mix(bg, mix(pal().hover, pal().active, fade(i as i32)), k);
            fill(dc, r, under, sc(8));
            SelectObject(dc, f_glyph);
            faded(
                dc,
                c.glyph,
                RECT { left: r.left + sc(14), top: r.top + sc(12), right: r.right, bottom: r.top + sc(42) },
                txt,
                DT_LEFT,
                k,
            );
            SelectObject(dc, f_name);
            faded(
                dc,
                &c.name,
                RECT { left: r.left + sc(14), top: r.top + sc(48), right: r.right - sc(10), bottom: r.top + sc(70) },
                txt,
                DT_LEFT,
                k,
            );
            SelectObject(dc, f_note);
            faded(
                dc,
                &c.note,
                RECT { left: r.left + sc(14), top: r.top + sc(70), right: r.right - sc(10), bottom: r.top + sc(90) },
                dim,
                DT_LEFT,
                k,
            );
        }
    });
    LAST.with_borrow(|last| {
        SelectObject(dc, f_head);
        faded(dc, t!("Недавние", "Recent", pt: "Últimos acessados", es: "Recientes", de: "Zuletzt verwendet", fr: "Récents"), mv(p.heads[1]), txt, DT_LEFT, k);
        if last.is_empty() {
            SelectObject(dc, f_note);
            let why = if recents::allowed() {
                t!("Здесь появятся открытые файлы.", "Files you open will show up here.", pt: "Os arquivos que você abrir aparecem aqui.", es: "Aquí aparecerán los archivos que abras.", de: "Hier erscheinen geöffnete Dateien.", fr: "Les fichiers ouverts apparaîtront ici.")
            } else {
                t!("Windows не запоминает открытые файлы. Включить: Параметры, Персонализация, Пуск.", "Windows is not keeping the files you open. Turn it on in Settings, Personalization, Start.", pt: "O Windows não está guardando os arquivos abertos. Dá para ligar em Configurações, Personalização, Iniciar.", es: "Windows no guarda los archivos abiertos. Actívalo en Configuración, Personalización, Inicio.", de: "Windows merkt sich geöffnete Dateien nicht. Einschalten: Einstellungen, Personalisierung, Start.", fr: "Windows ne garde pas les fichiers ouverts. À activer dans Paramètres, Personnalisation, Démarrer.")
            };
            let r = mv(p.heads[1]);
            faded(dc, why, RECT { top: r.bottom, bottom: r.bottom + sc(28), ..r }, dim, DT_LEFT, k);
            return;
        }
        fill(dc, RECT { left: p.rows[0].left, top: p.rows[0].top - 1, right: p.rows[0].right, bottom: p.rows[0].top }, pal().line, 0);
        let images = SendMessageW(ST.with(|s| s.try_borrow().map_or(ptr::null_mut(), |s| s.list)), LVM_GETIMAGELIST, LVSIL_SMALL as usize, 0);
        let wide = ui::settled(cr.right) >= sc(640);
        for (i, (f, r)) in last.iter().zip(&p.rows).enumerate() {
            let under = mix(bg, pal().active, fade(100 + i as i32));
            if under != bg { fill(dc, *r, under, 0); }
            fill(dc, RECT { top: r.bottom - 1, ..*r }, pal().line, 0);
            let r = mv(*r);
            let w = r.right - r.left;
            let (c1, c2) = (if wide { r.left + w * 48 / 100 } else { r.right - sc(120) }, r.right - sc(120));
            SelectObject(dc, f_small);
            let (icon, side) = (crate::type_icon_kept(&f.path, false), RECT { left: r.left + sc(8), right: r.left + sc(34), ..r });
            if icon >= 0 && icon != crate::no_program_icon() {
                let (mut iw, mut ih) = (0, 0);
                ImageList_GetIconSize(images as _, &mut iw, &mut ih);
                ImageList_Draw(images as _, icon, dc, (side.left + side.right - iw) / 2, (side.top + side.bottom - ih) / 2, ILD_TRANSPARENT);
            } else {
                faded(dc, ui::file_glyph(&f.name).unwrap_or("\u{E7C3}"), side, dim, DT_CENTER, k);
            }
            SelectObject(dc, f_name);
            faded(dc, &f.name, RECT { left: r.left + sc(44), right: c1 - sc(12), ..r }, txt, DT_LEFT, k);
            SelectObject(dc, f_note);
            if wide { faded(dc, &f.place, RECT { left: c1, right: c2 - sc(12), ..r }, dim, DT_LEFT, k); }
            faded(dc, &f.when, RECT { left: c2, right: r.right - sc(8), ..r }, dim, DT_LEFT, k);
        }
    });
    let storage = mv(p.storage);
    SelectObject(dc, f_head);
    faded(
        dc,
        t!("Хранилище", "Storage", pt: "Armazenamento", es: "Almacenamiento"),
        RECT { bottom: storage.top + sc(32), ..storage },
        txt,
        DT_LEFT,
        k,
    );
    let card = RECT { top: storage.top + sc(38), ..storage };
    fill(dc, card, pal().hover, sc(8));
    let inner =
        RECT { left: card.left + sc(14), top: card.top + sc(8), right: card.right - sc(14), bottom: card.bottom };
    if inner.right > inner.left {
        let root = format!("{}\\", env::var("SystemDrive").unwrap_or("C:".into()));
        if ui::drive_capacity(&root).is_some() {
            disk(dc, inner, f_name, f_note);
        } else {
            SelectObject(dc, f_note);
            text(
                dc,
                t!("Нет данных о ёмкости", "Capacity unavailable", pt: "Capacidade indisponível", es: "Capacidad no disponible"),
                inner,
                dim,
                DT_LEFT,
            );
        }
    }
    BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
    SelectObject(dc, of);
    for f in [f_head, f_name, f_note, f_glyph, f_small] {
        DeleteObject(f);
    }
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    EndPaint(h, &ps);
}

pub unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _at = panes::enter_of(h);
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    let now_hot = || hit(&places(client(h).right), x, y);
    match m {
        WM_PAINT => paint(h),
        WM_ERASEBKGND => return 1,
        WM_SIZE | WM_TIMER => {
            InvalidateRect(h, ptr::null(), 0);
        }
        WM_MOUSEMOVE => {
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut t);
            let k = now_hot();
            if HOT.replace(k) != k {
                InvalidateRect(h, ptr::null(), 0);
            }
        }
        0x02A3 => {
            HOT.set(-1);
            InvalidateRect(h, ptr::null(), 0);
        } // WM_MOUSELEAVE
        WM_MOUSEWHEEL => {
            let cr = client(h);
            let most = (places(cr.right).height - cr.bottom).max(0);
            let by = -i32::from((wp >> 16) as u16 as i16) * sc(ROW * 3) / 120;
            SCROLL.set((SCROLL.get() + by).clamp(0, most));
            InvalidateRect(h, ptr::null(), 0);
        }
        // the list under the page takes the keyboard, and with it the pane becomes the focused one
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => _ = SetFocus(ST.with_borrow(|st| st.list)),
        WM_LBUTTONUP => {
            let k = now_hot();
            let root = GetParent(h);
            if (0..100).contains(&k)
                && let Some(p) = CARDS.with_borrow(|c| c.get(k as usize).map(|c| c.path.clone()))
            {
                load(root, p);
            } else if k >= 100
                && let Some(p) = LAST.with_borrow(|c| c.get(k as usize - 100).map(|c| c.path.clone()))
            {
                activate(root, p, false);
            }
        }
        WM_RBUTTONUP => {
            let k = now_hot();
            let path = if (0..100).contains(&k) {
                CARDS.with_borrow(|c| c.get(k as usize).map(|c| c.path.clone()))
            } else if k >= 100 {
                LAST.with_borrow(|c| c.get(k as usize - 100).map(|c| c.path.clone()))
            } else {
                None
            };
            if let Some(dir) =
                path.as_deref().and_then(|p| if k < 100 { Some(p) } else { p.parent() }).map(Path::to_path_buf)
            {
                let mut at = POINT { x, y };
                ClientToScreen(h, &mut at);
                nav_menu(GetParent(h), dir, false, at);
            }
        }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    0
}
