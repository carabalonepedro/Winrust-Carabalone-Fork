//! The look of the file manager window, in the same palette as topbar: the top part (tabs, back / forward / up / reload,
//! address pill) and the status line are painted by hand (double buffered, eased hover, click flash); the file list is the
//! native list themed dark with taller rows. Its metrics follow the window DPI.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use std::{cell::Cell, collections::HashMap, path::Path};
use windows_sys::Win32::{
    Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*},
    System::LibraryLoader::{GetProcAddress, LoadLibraryW},
    UI::Input::KeyboardAndMouse::{GetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
};

// The colours come from the WinRust style the topbar gear picks (normal, terminal, dock, tiling): the same palette as the bar.
pub use winrust_common::style::{pal, ui_face};
use winrust_common::{Lang, lang, motion, t, tf};
// sunk surfaces: darker than the window on the dark styles, white on the light one
// a background the user picked is used as is: darkened, a white one turned grey (#355)
fn own_bg() -> bool {
    winrust_common::style::custom_colors().is_some_and(|c| c[0] != u32::MAX)
}
pub fn listbg() -> u32 {
    if own_bg() || winrust_common::style::style().own() {
        pal().bg
    } else if winrust_common::style::style().light() {
        winrust_common::style::card()
    } else {
        mix(pal().bg, 0, 0.22)
    }
}
pub fn pill() -> u32 {
    if !own_bg() && winrust_common::style::style().own() {
        pal().hover
    } else if own_bg() || winrust_common::style::style().light() {
        mix(pal().bg, pal().text, 0.06)
    } else {
        mix(pal().bg, 0, 0.35)
    }
}
pub fn off() -> u32 {
    mix(pal().dim, pal().bg, 0.45)
}

pub const CAP_H: i32 = 44; // the tabs' strip: it moves the window
pub const CHROME_H: i32 = 148; // Windows 11 3-row chrome: Tabs -> Nav + Address/Search -> Command bar
pub const STATUS_H: i32 = 36;
pub const PAD: i32 = 32; // between the rail, the content and the window's edge
/// Chrome and rail -> window: wp = what was clicked (below), lp = its index. The buttons send commands instead.
pub const WM_UI: u32 = WM_APP + 4;
pub const TAB_SHOW: usize = 1;
pub const TAB_CLOSE: usize = 2;
pub const RAIL_GO: usize = 3; // a row of the rail
pub const PART_GO: usize = 4; // a part of the path
pub const PART_MENU: usize = 5; // its arrow: the folders in it
pub const PANE_FRONT: usize = 6; // the keyboard went to the other pane
pub const TAB_REORDER: usize = 7; // lp = (from << 16) | to
pub const TAB_TEAR: usize = 8; // lp = tab index torn off into a new window
const WM_MOUSELEAVE: u32 = 0x02A3; // not exported under the enabled features

// what the pointer is over / what a click does
const NONE: i32 = -1;
const BACK: i32 = 1;
const FWD: i32 = 2;
const UP: i32 = 3;
const SORT: i32 = 4;
const SEARCH: i32 = 5;
const VIEW: i32 = 6;
const PLUS: i32 = 7;
const GRID: i32 = 106; // the other half of VIEW
const MORE: i32 = 8; // the folder menu
const NEW: i32 = 9; // new folder
const ARROW: i32 = 500; // + index: the small arrow after a path part, the folders in it
const CMD: i32 = 10; // + 0..5: cut, copy, paste, rename, delete (Windows 11 command buttons)
const TAB: i32 = 100; // + index
const CLOSE: i32 = 200; // + index
const CRUMB: i32 = 400; // + index: a part of the path in the address pill

thread_local! {
    static ARROWS: RefCell<Vec<(RECT, PathBuf)>> = const { RefCell::new(Vec::new()) }; // the arrow after each path part
    static OPEN_ARROW: Cell<i32> = const { Cell::new(-1) }; // the one whose list is open
    static TAB_AT: Cell<(f32, f32, u64)> = const { Cell::new((-1.0, -1.0, 0)) }; // the active tab's mark: from, to (tab numbers), since
    static CRUMBS: RefCell<Vec<(RECT, PathBuf)>> = const { RefCell::new(Vec::new()) }; // where each path part was painted
}
panes::per_pane! {
    static SEARCHING: RefCell<Option<String>> = RefCell::new(None); // the list shows hits for this query
}

/// The list shows search hits for `q` (None: a folder again); the pill says so instead of showing the path.
pub fn set_search(q: Option<String>) {
    SEARCHING.set(q);
}
pub fn searching() -> bool {
    SEARCHING.with_borrow(|query| query.is_some())
}

thread_local! { static ASKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
/// The address box is taking a search (Ctrl+F, the magnifier button): what is typed is a query, not a path.
pub fn set_asking(on: bool) {
    ASKING.set(on);
}
pub fn asking() -> bool {
    ASKING.get()
}

/// Folder of the path part `i` of the address pill.
pub fn crumb_path(i: usize) -> Option<PathBuf> {
    CRUMBS.with_borrow(|c| c.get(i).map(|x| x.1.clone()))
}

/// Folder whose subfolders the arrow `i` lists, and where the list drops down (the toolbar's client px).
pub fn arrow(i: usize) -> Option<(PathBuf, RECT)> {
    ARROWS.with_borrow(|c| c.get(i).map(|x| (x.1.clone(), x.0)))
}
pub fn arrow_open(i: i32) {
    OPEN_ARROW.set(i);
}
fn arrow_at(x: i32, y: i32) -> Option<usize> {
    ARROWS.with_borrow(|c| c.iter().position(|(r, _)| inside(r, x, y)))
}
fn path_hit(x: i32, y: i32) -> i32 {
    arrow_at(x, y).map(|i| ARROW + i as i32).or_else(|| crumb_at(x, y).map(|i| CRUMB + i as i32)).unwrap_or(NONE)
}

fn crumb_at(x: i32, y: i32) -> Option<usize> {
    CRUMBS.with_borrow(|c| c.iter().position(|(r, _)| inside(r, x, y)))
}

/// Path parts with the folder each one opens: C:\Users\me -> [("C:", C:\), ("Users", C:\Users), ("me", C:\Users\me)].
fn crumbs_of(dir: &Path) -> Vec<(String, PathBuf)> {
    if is_pc(dir) {
        return vec![(pc_label().into(), dir.to_path_buf())];
    }
    let mut acc = PathBuf::new();
    dir.components()
        .filter_map(|c| {
            acc.push(c.as_os_str());
            match c {
                std::path::Component::RootDir => None, // folded into the drive part
                std::path::Component::Prefix(p) => {
                    acc.push("\\");
                    Some((p.as_os_str().to_string_lossy().into_owned(), acc.clone()))
                }
                _ => Some((c.as_os_str().to_string_lossy().into_owned(), acc.clone())),
            }
        })
        .collect()
}

#[derive(Clone, Copy)]
struct TabDrag {
    from: usize,
    x0: i32,
    y0: i32,
    moved: bool,
    slot: usize,
    outside: bool,
}

thread_local! {
    static SCALE: Cell<f32> = const { Cell::new(1.0) };
    static HV: RefCell<HashMap<i32, (f32, u64)>> = RefCell::new(HashMap::new()); // eased hover per element: (0..1, last update)
    static BUSY: Cell<bool> = const { Cell::new(false) }; // something is still easing: paint another frame
    static HOT: Cell<i32> = const { Cell::new(NONE) };
    static PRESS: Cell<(i32, u64)> = const { Cell::new((i32::MIN, 0)) };
    static BRUSH: Cell<(isize, u32)> = const { Cell::new((0, 0)) }; // address box background
    static TAB_DRAG: Cell<Option<TabDrag>> = const { Cell::new(None) };
}

fn tab_gap(tabs: &[RECT], x: i32) -> usize {
    for (i, t) in tabs.iter().enumerate() {
        if x < (t.left + t.right) / 2 {
            return i;
        }
    }
    tabs.len()
}

pub fn init_scale() {
    unsafe {
        let dc = GetDC(ptr::null_mut());
        set_dpi(GetDeviceCaps(dc, LOGPIXELSX as i32) as u32);
        ReleaseDC(ptr::null_mut(), dc);
    }
}

pub fn set_dpi(dpi: u32) {
    if dpi != 0 {
        SCALE.set(dpi as f32 / 96.0);
    }
}

pub fn sc(v: i32) -> i32 {
    (v as f32 * SCALE.get()).round() as i32
}

fn now() -> u64 {
    motion::now()
}

fn ease(t: f32) -> f32 {
    motion::blade(t)
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        (x + (y - x) * t) as u32
    };
    ch(0) | ch(8) << 8 | ch(16) << 16
}

/// Eased 0..1 hover value of one element; keeps the painter running while it moves.
fn hv(key: i32, on: bool) -> f32 {
    let t = now();
    let target = if on { 1.0 } else { 0.0 };
    let v = HV.with_borrow_mut(|m| {
        let e = m.entry(key).or_insert((0.0, t));
        let dt = t.saturating_sub(e.1).min(50) as f32;
        e.1 = t;
        e.0 = motion::step(e.0, target, dt, motion::TOUCH, motion::RELEASE);
        e.0
    });
    if v != target {
        BUSY.set(true);
    }
    ease(v)
}

/// 1.0 right after a click, easing to 0.
fn press_t(key: i32) -> f32 {
    let (k, t0) = PRESS.get();
    let t = now().saturating_sub(t0) as f32 / (motion::TOUCH + motion::RELEASE);
    if k != key || t >= 1.0 || !motion::enabled() {
        return 0.0;
    }
    BUSY.set(true);
    1.0 - ease(t)
}

pub fn font(px: i32, weight: i32, face: &str) -> isize {
    unsafe { CreateFontW(-sc(px), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, w(face).as_ptr()) as isize }
}

// ---------- window frame ----------

/// Dark title bar in the bar's colours, rounded corners.
pub fn dark_title(h: HWND) {
    unsafe {
        let set = |attr: u32, v: i32| {
            DwmSetWindowAttribute(h, attr, &v as *const _ as _, 4);
        };
        set(20, !winrust_common::style::style().light() as i32); // immersive dark mode, except on the light style
        set(33, if winrust_common::style::style().square() { 1 } else { 2 }); // round corners, square in the terminal and tiling styles
        set(35, pal().bg as i32); // caption
        set(36, pal().text as i32); // caption text
        set(34, pal().line as i32); // border
        winrust_common::style::set_mica(h, winrust_common::style::mica_enabled());
    }
}

/// Dark context menus / scrollbars for the whole process (uxtheme's unnamed exports 135 and 136). Missing = stays light.
pub fn dark_mode() {
    unsafe {
        let m = LoadLibraryW(w("uxtheme.dll").as_ptr());
        if m.is_null() {
            return;
        }
        if let Some(f) = GetProcAddress(m, 135usize as *const u8) {
            std::mem::transmute::<_, extern "system" fn(i32) -> i32>(f)(2);
        } // SetPreferredAppMode(ForceDark)
        if let Some(f) = GetProcAddress(m, 136usize as *const u8) {
            std::mem::transmute::<_, extern "system" fn()>(f)();
        } // FlushMenuThemes
    }
}

/// The WinRust style changed (the topbar's broadcast): the lists take the new colours and font, everything repaints.
pub unsafe fn restyle(h: HWND) {
    unsafe extern "system" fn each(c: HWND, _: LPARAM) -> i32 {
        let mut cls = [0u16; 32];
        let n = GetClassNameW(c, cls.as_mut_ptr(), 32).max(0) as usize;
        if String::from_utf16_lossy(&cls[..n]) == "SysListView32" {
            style_list(c);
        }
        1
    }
    GLYPHS.set(0); // the old one stays: one per scale
    let (a, b) = FONTS.replace((0, 0)); // keep old fonts alive until the controls switch to their replacements
    let (list, edit) = ST.with_borrow(|s| (s.list, s.edit));
    if list.is_null() {
        EnumChildWindows(h, Some(each), 0);
    }
    // Recycle Bin owns its controls
    else {
        for list in lists() {
            style_browser_list(list, edit);
        }
    }
    for f in [a, b].into_iter().filter(|&f| f != 0) {
        DeleteObject(f as HGDIOBJ);
    }
    dark_title(h);
    // the window class was registered with the old background brush (shows while a pane resizes)
    let old = SetClassLongPtrW(h, GCLP_HBRBACKGROUND, CreateSolidBrush(pal().bg) as isize);
    DeleteObject(old as HGDIOBJ);
    RedrawWindow(h, ptr::null(), ptr::null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_FRAME);
}

/// Dark list: themed scrollbars and header, own colours and font, taller rows.
pub fn style_list(list: HWND) {
    style_list_with_font(list, font(14, 400, ui_face()));
}

pub fn style_browser_list(list: HWND, edit: HWND) {
    let (body, _) = list_fonts();
    style_list_with_font(list, body);
    unsafe {
        SendMessageW(edit, WM_SETFONT, body as usize, 1);
    }
}

fn style_list_with_font(list: HWND, body: isize) {
    style_list_surface(list, body);
    unsafe {
        let hdr = SendMessageW(list, LVM_GETHEADER, 0, 0) as HWND;
        let theme = if winrust_common::style::style().light() { "ItemsView" } else { "DarkMode_ItemsView" };
        SetWindowTheme(hdr, w(theme).as_ptr(), ptr::null());
        SetWindowSubclass(hdr, Some(head_sub), 3, 0);
        SetWindowSubclass(list, Some(list_sub), 1, 0); // paints the column header (the theme alone leaves it dim)
    }
}

fn style_list_surface(list: HWND, body: isize) {
    unsafe {
        SetWindowTheme(
            list,
            w(if winrust_common::style::style().light() { "Explorer" } else { "DarkMode_Explorer" }).as_ptr(),
            ptr::null(),
        );
        for (m, c) in [(LVM_SETBKCOLOR, listbg()), (LVM_SETTEXTBKCOLOR, listbg()), (LVM_SETTEXTCOLOR, pal().text)] {
            SendMessageW(list, m, 0, c as isize);
        }
        SendMessageW(list, WM_SETFONT, body as usize, 1);
        row_height(list, SendMessageW(list, LVM_GETVIEW, 0, 0) == LV_VIEW_DETAILS as isize);
    }
}

pub const ROW_H: i32 = 40;

/// Details rows get ROW_H tall through an empty 1 px wide state image list (a row is as tall as its tallest image).
/// Off for the thumbnail view, where a state image would take room next to every thumbnail.
pub fn row_height(list: HWND, on: bool) {
    unsafe {
        let il = if on { ImageList_Create(1, sc(ROW_H), ILC_COLOR32, 1, 1) as isize } else { 0 };
        let old = SendMessageW(list, LVM_SETIMAGELIST, LVSIL_STATE as usize, il);
        if old != 0 {
            ImageList_Destroy(old as _);
        }
    }
}

panes::per_pane! {
    static ROWHOT: Cell<isize> = Cell::new(-1); // list row under the pointer
}
thread_local! {
    static FONTS: Cell<(isize, isize)> = const { Cell::new((0, 0)) }; // (name, details) fonts of the list rows
}

fn list_fonts() -> (isize, isize) {
    if FONTS.get().0 == 0 {
        FONTS.set((font(15, 600, ui_face()), font(14, 400, ui_face())));
    }
    FONTS.get()
}

/// "Today, 09:48" / "Yesterday, 21:50" for recent files, the plain date otherwise.
pub(crate) fn friendly_date(ft: u64) -> String {
    let s = date_text(ft);
    let mut now: windows_sys::Win32::Foundation::FILETIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime(&mut now) };
    let now = (now.dwHighDateTime as u64) << 32 | now.dwLowDateTime as u64;
    let (today, yest) = (date_text(now), date_text(now.saturating_sub(864_000_000_000))); // 24 h in 100 ns ticks
    match s.get(..10) {
        Some(d) if s.len() >= 16 && today.get(..10) == Some(d) => {
            tf!("Сегодня, {}", "Today, {}", ja: "今日 {}", pt: "Hoje, {}", zh: "今天 {}", es: "Hoy, {}", de: "Heute, {}", fr: "Aujourd’hui, {}", tr: "Bugün, {}", tw: "今天 {}", &s[11..])
        }
        Some(d) if s.len() >= 16 && yest.get(..10) == Some(d) => {
            tf!("Вчера, {}", "Yesterday, {}", ja: "昨日 {}", pt: "Ontem, {}", zh: "昨天 {}", es: "Ayer, {}", de: "Gestern, {}", fr: "Hier, {}", tr: "Dün, {}", tw: "昨天 {}", &s[11..])
        }
        _ => match (lang!(), s.get(5..7).and_then(|m| m.parse::<usize>().ok()), s.get(8..10)) {
            (Lang::Pt, Some(m @ 1..=12), Some(d)) => {
                let month = ["jan", "fev", "mar", "abr", "mai", "jun", "jul", "ago", "set", "out", "nov", "dez"][m - 1];
                if s.get(..4) == today.get(..4) {
                    format!("{} {month}, {}", d.trim_start_matches('0'), s.get(11..16).unwrap_or_default())
                } else {
                    format!("{} {month} {}", d.trim_start_matches('0'), &s[..4])
                }
            }
            _ => s,
        },
    }
}

/// "3 items" with the right plural: the status line counts rows and the selection.
fn items_text(k: usize) -> String {
    match lang!() {
        Lang::Ru => match (k % 10, k % 100) {
            (1, x) if x != 11 => format!("{k} объект"),
            (2..=4, x) if !(12..=14).contains(&x) => format!("{k} объекта"),
            _ => format!("{k} объектов"),
        },
        Lang::Ja => format!("{k} 個の項目"),
        Lang::Pt => format!("{k} ite{}", if k == 1 { "m" } else { "ns" }),
        Lang::Zh => format!("{k} 个项目"),
        Lang::ZhTw => format!("{k} 個項目"),
        Lang::Tr => format!("{k} öğe"),
        Lang::Ko => format!("{k}개 항목"),
        Lang::Fr => format!("{k} élément{}", if k == 1 { "" } else { "s" }),
        Lang::De => format!("{k} Element{}", if k == 1 { "" } else { "e" }),
        Lang::Es => format!("{k} elemento{}", if k == 1 { "" } else { "s" }),
        Lang::En | Lang::Cs => format!("{k} item{}", if k == 1 { "" } else { "s" }),
    }
}

/// The details rows, painted by hand (NM_CUSTOMDRAW of the list): a rounded accent pill with a marker for the selection,
/// a soft one under the pointer, the name bright and the rest dimmed. The thumbnail view keeps the list's own drawing.
pub unsafe fn list_draw(lp: LPARAM) -> LRESULT {
    let cd = &*(lp as *const NMLVCUSTOMDRAW);
    let list = cd.nmcd.hdr.hwndFrom;
    let (drives, thumbs) = ST.with(|c| c.try_borrow().map_or((false, true), |s| (s.drives(), s.thumbs)));
    if thumbs && !drives {
        return CDRF_DODEFAULT as isize;
    }
    let dc = cd.nmcd.hdc;
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(list, &mut cr);
    match cd.nmcd.dwDrawStage {
        CDDS_PREPAINT => (CDRF_NOTIFYITEMDRAW | CDRF_NOTIFYPOSTPAINT) as isize,
        CDDS_POSTPAINT => {
            // Windows draws lines between the columns below the last row
            let n = SendMessageW(list, LVM_GETITEMCOUNT, 0, 0);
            let mut last: RECT = std::mem::zeroed();
            last.left = LVIR_BOUNDS as i32;
            if n == 0 || SendMessageW(list, LVM_GETITEMRECT, n as usize - 1, &mut last as *mut _ as isize) == 0 {
                last.bottom = sc(36);
            }
            if last.bottom < cr.bottom {
                fill(dc, rc(0, last.bottom, cr.right, cr.bottom), listbg(), 0);
            }
            if n == 0 {
                // an empty folder says so instead of showing a blank list
                let (f_big, f_txt) =
                    (font(40, 400, winrust_common::style::icon_face()) as HFONT, font(14, 400, ui_face()) as HFONT);
                SetBkMode(dc, TRANSPARENT as i32);
                let mid = cr.bottom / 3;
                let of = SelectObject(dc, f_big);
                let glyph = if crate::listing::leaving() { "" } else { "\u{E8B7}" }; // not empty: not read yet
                text(dc, glyph, rc(0, mid - sc(40), cr.right, mid + sc(10)), mix(listbg(), pal().dim, 0.5), DT_CENTER);
                SelectObject(dc, f_txt);
                let msg = if crate::listing::leaving() {
                    &crate::listing::status_text().unwrap_or_default()
                } else if SEARCHING.with_borrow(|s| s.is_some()) {
                    t!("Ничего не найдено", "Nothing found", ja: "何も見つかりません", pt: "Nada encontrado", zh: "未找到任何内容", es: "No se encontró nada", de: "Nichts gefunden", fr: "Aucun résultat", tr: "Bir şey bulunamadı", tw: "找不到任何項目", ko: "검색 결과가 없습니다")
                } else {
                    t!("Эта папка пуста", "This folder is empty", ja: "このフォルダーは空です", pt: "Esta pasta está vazia", zh: "此文件夹为空", es: "Esta carpeta está vacía", de: "Dieser Ordner ist leer", fr: "Ce dossier est vide", tr: "Bu klasör boş", tw: "此資料夾是空的", ko: "이 폴더는 비어 있습니다")
                };
                text(dc, msg, rc(0, mid + sc(14), cr.right, mid + sc(40)), pal().dim, DT_CENTER);
                SelectObject(dc, of);
                DeleteObject(f_big);
                DeleteObject(f_txt);
            }
            CDRF_DODEFAULT as isize
        }
        CDDS_ITEMPREPAINT => {
            let i = cd.nmcd.dwItemSpec;
            if drives {
                return drive_card_draw(list, dc, i);
            }
            let row = ST.with(|c| {
                let mut st = c.try_borrow_mut().ok()?;
                let State { dir, rows, .. } = &mut *st;
                let r = rows.get_mut(i)?;
                let path = r.path(dir);
                if r.icon < 0 && !r.is_heading() {
                    r.icon = icon_now(&path, r.is_dir());
                }
                let key = path.to_string_lossy().to_ascii_lowercase();
                Some((r.name.clone(), r.shown(false), r.kind, r.time, r.size, r.icon, key))
            });
            let Some((name, shown, kind, time, size, icon, full_key)) = row else { return CDRF_DODEFAULT as isize };
            let is_dir = kind == Kind::Folder;
            let mut r = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
            SendMessageW(list, LVM_GETITEMRECT, i, &mut r as *mut _ as isize);
            let row_r = rc(0, r.top, cr.right, r.bottom);
            let b = CreateSolidBrush(listbg());
            FillRect(dc, &row_r, b);
            DeleteObject(b);
            if kind == Kind::Heading {
                // a date heading: only its name, in the accent colour, never highlighted
                let x0 = r.left;
                SetBkMode(dc, TRANSPARENT as i32);
                let of = SelectObject(dc, list_fonts().0 as HFONT);
                text(dc, &shown, rc(x0 + sc(16), r.top + sc(8), cr.right, r.bottom), pal().accent, DT_LEFT);
                fill(dc, rc(sc(16), r.bottom - 1, cr.right - sc(16), r.bottom), pal().line, 0);
                SelectObject(dc, of);
                return CDRF_SKIPDEFAULT as isize;
            }
            let sel = SendMessageW(list, LVM_GETITEMSTATE, i, (LVIS_SELECTED | LVIS_DROPHILITED) as isize) as u32
                & (LVIS_SELECTED | LVIS_DROPHILITED)
                != 0; // or a drag is over it
            let is_cut = is_cut_path(&full_key);
            let flash = clip_flash_level(list, &full_key);
            let th = row_fade(list, i as isize, ROWHOT.get() == i as isize);
            let focus = GetFocus() == list;
            let pill = rc(sc(PAD), r.top + sc(1), cr.right - sc(PAD), r.bottom - sc(1));
            let mut bg = if !sel {
                mix(listbg(), pal().hover, th)
            } else if winrust_common::style::style().own() {
                mix(pal().active, pal().accent, if focus { 0.22 } else { 0.10 })
            } else if focus {
                mix(listbg(), pal().accent, 0.22)
            } else {
                mix(listbg(), pal().text, 0.12)
            };
            if flash > 0.01 {
                bg = mix(bg, pal().accent, 0.34 * flash);
            }
            if bg != listbg() {
                fill(dc, pill, bg, sc(6));
            }
            if sel {
                fill(
                    dc,
                    rc(pill.left, pill.top + sc(5), pill.left + sc(3).max(2), pill.bottom - sc(5)),
                    if focus { pal().accent } else { pal().dim },
                    sc(2),
                );
            }
            fill(dc, rc(pill.left, r.bottom - 1, pill.right, r.bottom), pal().line, 0);
            // a folder just entered: what it holds comes in from the side it lies on
            let (dx, fade) = enter_shift(list);
            let eff_fade = if is_cut { fade * 0.45 } else { fade };
            let r = RECT { left: r.left + dx, ..r };
            // columns from the header widths (left of the row = minus the horizontal scroll)
            let cw: Vec<i32> = (0..4).map(|k| SendMessageW(list, LVM_GETCOLUMNWIDTH, k, 0) as i32).collect();
            let x: Vec<i32> = (0..4).map(|k| r.left + cw[..k].iter().sum::<i32>()).collect();
            let himl = ensure_small_icon_list(list);
            let (mut iw, mut ih) = (0, 0);
            ImageList_GetIconSize(himl as _, &mut iw, &mut ih);
            // The system image list may be unavailable during view transitions. Reserve a
            // full icon cell anyway; otherwise line icons are clipped to an 8 px sliver.
            (iw, ih) = icon_cell_size(iw, ih);
            let left = x[0] + sc(PAD + 12);
            if let Some(g) = line_icon(&name, is_dir, icon) {
                let of = SelectObject(dc, glyph_font() as HFONT);
                SetBkMode(dc, TRANSPARENT as i32);
                faded(
                    dc,
                    g,
                    rc(left - sc(4), r.top, left + iw + sc(4), r.bottom),
                    if is_dir && !is_cut { pal().text } else { pal().dim },
                    DT_CENTER,
                    eff_fade,
                );
                SelectObject(dc, of);
            } else if let Some(t) = crate::icons::of(&name, is_dir, size) {
                crate::icons::draw(dc, left, (r.top + r.bottom - ih) / 2, iw, t);
            } else if icon >= 0 {
                let flags = ILD_TRANSPARENT | if is_cut { ILD_BLEND50 } else { 0 };
                ImageList_Draw(himl as _, icon, dc, left, (r.top + r.bottom - ih) / 2, flags);
            }
            let (f_name, f_det) = list_fonts();
            SetBkMode(dc, TRANSPARENT as i32);
            let of = SelectObject(dc, f_name as HFONT);
            let p = Path::new(&name);
            let hit_of_search = p.is_absolute(); // search hits are absolute paths: show the name, and where it lies in the type column
            let git = if hit_of_search { None } else { crate::git::mark(&name) };
            faded(
                dc,
                &shown,
                rc(left + iw + sc(14), r.top, x[1] - sc(if git.is_some() { 32 } else { 8 }), r.bottom),
                if is_cut { pal().dim } else { git.map_or(pal().text, |m| m.color()) },
                DT_LEFT,
                eff_fade,
            );
            if let Some(m) = git {
                text(dc, m.letter(), rc(x[1] - sc(28), r.top, x[1] - sc(8), r.bottom), m.color(), DT_CENTER);
            }
            SelectObject(dc, f_det as HFONT);
            let dim = if sel && !is_cut { pal().text } else { pal().dim };
            faded(dc, &friendly_date(time), rc(x[1] + sc(10), r.top, x[2] - sc(8), r.bottom), dim, DT_LEFT, eff_fade);
            let kind = if hit_of_search {
                p.parent().map_or(String::new(), |d| d.to_string_lossy().into_owned())
            } else {
                type_text(&name, is_dir)
            };
            faded(
                dc,
                &kind,
                rc(x[2] + sc(10), r.top, x[3] - sc(8), r.bottom),
                dim,
                DT_LEFT | DT_PATH_ELLIPSIS,
                eff_fade,
            );
            if !is_dir {
                let right = x[3] + cw[3] - sc(PAD + 12);
                faded(dc, &size_text(size), rc(x[3], r.top, right, r.bottom), dim, DT_RIGHT, eff_fade);
            }
            SelectObject(dc, of);
            CDRF_SKIPDEFAULT as isize
        }
        _ => CDRF_DODEFAULT as isize,
    }
}

panes::per_pane! {
    static DRIVE_GRID: Cell<(i32, usize, usize)> = Cell::new((320, 1, 0));
}

// Finish the last drive row before starting folders, without inserting selectable spacers.
pub unsafe fn fit_drive_grid(list: HWND) {
    let mut client = RECT::default();
    GetClientRect(list, &mut client);
    let drives = DRIVES.with_borrow(Vec::len);
    let limit = ((client.right - sc(24)) / sc(280)).clamp(1, 6) as usize;
    let cols = (1..=limit).rev().find(|n| drives.is_multiple_of(*n)).unwrap_or(1);
    let width = ((client.right - sc(24)) / cols as i32).max(sc(160));
    DRIVE_GRID.set((width, cols, drives));
    let spacing = ((sc(176) as isize) << 16) | width as isize;
    if SendMessageW(list, LVM_GETITEMSPACING, 0, 0) != spacing {
        SendMessageW(list, LVM_SETICONSPACING, 0, spacing);
        InvalidateRect(list, ptr::null(), 1);
    }
}

/// Drive tiles retain the native owner-data list for selection, keyboard and shell actions.
unsafe fn drive_card_draw(list: HWND, dc: HDC, i: usize) -> isize {
    let Some(name) = ST.with(|c| c.try_borrow().ok().and_then(|s| s.rows.get(i).map(|r| r.name.clone()))) else {
        return CDRF_DODEFAULT as isize;
    };
    let mut bounds = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
    if SendMessageW(list, LVM_GETITEMRECT, i, &mut bounds as *mut _ as isize) == 0 {
        return CDRF_DODEFAULT as isize;
    }
    let (pitch, cols, drives) = DRIVE_GRID.get();
    let left = bounds.left + sc(20);
    let first = if i < drives { 0 } else { drives };
    let heading = i - first < cols;
    if i == first {
        let title = if i < drives {
            t!("Диски", "Drives", pt: "Unidades de disco", es: "Unidades de disco")
        } else {
            t!("Папки", "Folders", pt: "Pastas", es: "Carpetas")
        };
        let face = font(20, 600, ui_face()) as HFONT;
        let prev = SelectObject(dc, face);
        SetBkMode(dc, TRANSPARENT as i32);
        text(dc, title, rc(left, bounds.top, left + pitch - sc(24), bounds.top + sc(42)), pal().text, DT_LEFT);
        SelectObject(dc, prev);
        DeleteObject(face);
    }
    let top = bounds.top + sc(if heading { 44 } else { 4 });
    let card = rc(left, top, left + pitch - sc(16), top + sc(114));
    let selected = SendMessageW(list, LVM_GETITEMSTATE, i, LVIS_SELECTED as isize) as u32 & LVIS_SELECTED != 0;
    let hot = row_fade(list, i as isize, ROWHOT.get() == i as isize);
    let folder = pc_folder(&name);
    let base = if folder.is_some() { listbg() } else { pal().hover };
    let surface = if selected { pal().active } else { mix(base, pal().active, hot) };
    fill(dc, card, surface, sc(8));
    if selected {
        fill(dc, rc(card.left, card.top + sc(12), card.left + sc(3), card.bottom - sc(12)), pal().accent, sc(2));
    }
    let glyph = folder.as_ref().map(|(_, glyph)| *glyph).unwrap_or_else(|| drive_glyph(&name));
    SetBkMode(dc, TRANSPARENT as i32);
    let old = SelectObject(dc, glyph_font() as HFONT);
    let x = card.left + sc(16);
    let right = card.right - sc(16);
    let y = card.top + sc(14);
    text(dc, glyph, rc(x, y, x + sc(26), y + sc(26)), pal().accent, DT_CENTER);
    let (bold, normal) = list_fonts();
    SelectObject(dc, bold as HFONT);
    if let Some((label, _)) = folder {
        text(dc, &label, rc(x, y + sc(36), right, y + sc(64)), pal().text, DT_LEFT);
        fill(dc, rc(x, card.bottom - 1, right, card.bottom), pal().line, 0);
        SelectObject(dc, old);
        return CDRF_SKIPDEFAULT as isize;
    }
    text(dc, &drive_text(&name, 0), rc(x + sc(34), y, right, y + sc(26)), pal().text, DT_LEFT);
    SelectObject(dc, normal as HFONT);
    if let Some((free, total)) = drive_capacity(&name).filter(|(_, total)| *total > 0) {
        let used = 1.0 - free.min(total) as f64 / total as f64;
        let label = tf!("{} свободно из {}", "{} free of {}", pt: "{} livres de {}", es: "{} libres de {}", size_text(free), size_text(total));
        text(
            dc,
            &label,
            rc(card.left + sc(16), card.top + sc(57), card.right - sc(16), card.top + sc(79)),
            pal().text,
            DT_LEFT,
        );
        let bar = rc(card.left + sc(16), card.top + sc(82), card.right - sc(16), card.top + sc(88));
        fill(dc, bar, winrust_common::style::tok().track, sc(3));
        let end = bar.left + ((bar.right - bar.left) as f64 * used) as i32;
        if end > bar.left {
            fill(
                dc,
                rc(bar.left, bar.top, end, bar.bottom),
                if used > 0.9 { winrust_common::style::bad() } else { pal().accent },
                sc(3),
            );
        }
        if used > 0.9 {
            text(
                dc,
                t!("Мало места", "Low disk space", pt: "Pouco espaço", es: "Poco espacio"),
                rc(card.left + sc(16), card.top + sc(89), card.right - sc(16), card.bottom),
                winrust_common::style::bad(),
                DT_LEFT,
            );
        }
    } else {
        text(
            dc,
            t!("Нет данных о ёмкости", "Capacity unavailable", pt: "Capacidade indisponível", es: "Capacidad no disponible"),
            rc(card.left + sc(16), card.top + sc(60), card.right - sc(16), card.top + sc(84)),
            pal().dim,
            DT_LEFT,
        );
    }
    SelectObject(dc, old);
    CDRF_SKIPDEFAULT as isize
}

panes::per_pane! {
    static FADES: RefCell<Vec<(isize, f32, u64)>> = RefCell::new(Vec::new()); // rows the pointer is on or just left
    static ENTERED: Cell<(i32, u64)> = Cell::new((0, 0)); // 1: deeper (from the right), -1: back (from the left); since
}
thread_local! {
    static GLYPHS: Cell<isize> = const { Cell::new(0) };
    static CLIP_CUT: RefCell<std::collections::HashSet<String>> = RefCell::new(std::collections::HashSet::new());
    static CLIP_FLASH: RefCell<(std::collections::HashSet<String>, u64)> = RefCell::new((std::collections::HashSet::new(), 0));
    static CLIP_TOAST: RefCell<(String, u64)> = const { RefCell::new((String::new(), 0)) };
}

fn is_cut_path(key: &str) -> bool {
    CLIP_CUT.with_borrow(|c| c.contains(key))
}

unsafe fn clip_flash_level(list: HWND, key: &str) -> f32 {
    let now = now();
    let (level, active) = CLIP_FLASH.with_borrow_mut(|(set, since)| {
        if set.is_empty() {
            return (0.0, false);
        }
        let elapsed = now.saturating_sub(*since) as f32;
        if elapsed >= motion::LONG {
            set.clear();
            return (0.0, false);
        }
        let t = (elapsed / motion::LONG).clamp(0.0, 1.0);
        let v = if set.contains(key) { 1.0 - motion::blade(t) } else { 0.0 };
        (v, true)
    });
    if active {
        motion::frame(list, 5);
    }
    level
}

fn clip_toast_text() -> Option<String> {
    CLIP_TOAST.with_borrow_mut(|(msg, since)| {
        if msg.is_empty() {
            return None;
        }
        if now().saturating_sub(*since) >= 2400 {
            msg.clear();
            return None;
        }
        Some(msg.clone())
    })
}

/// Visual feedback when items are copied or cut: pulses the rows, dims cut items like Windows Explorer, and shows a brief status toast.
pub unsafe fn notify_clip(h: HWND, paths: &[PathBuf], cut: bool) {
    let set: std::collections::HashSet<String> =
        paths.iter().map(|p| p.to_string_lossy().to_ascii_lowercase()).collect();
    if cut {
        CLIP_CUT.replace(set.clone());
    } else {
        CLIP_CUT.with_borrow_mut(|c| c.clear());
    }
    let n = paths.len();
    let msg = if cut {
        if n == 1 {
            t!("1 элемент вырезан", "1 item cut", pt: "1 item recortado", es: "1 elemento cortado").into()
        } else {
            tf!("Вырезано элементов: {}", "{} items cut", pt: "{} itens recortados", es: "{} elementos cortados", n)
        }
    } else if n == 1 {
        t!("1 элемент скопирован", "1 item copied", pt: "1 item copiado", es: "1 elemento copiado").into()
    } else {
        tf!("Скопировано элементов: {}", "{} items copied", pt: "{} itens copiados", es: "{} elementos copiados", n)
    };
    let t0 = now();
    CLIP_FLASH.replace((set, t0));
    CLIP_TOAST.replace((msg, t0));
    for list in lists() {
        motion::frame(list, 5);
        SetTimer(list, 7, 2500, None);
        InvalidateRect(list, ptr::null(), 0);
    }
    InvalidateRect(h, ptr::null(), 0);
}

/// Returns true when items are currently marked as cut (dimmed) in the explorer.
pub fn has_cut() -> bool {
    CLIP_CUT.with_borrow(|c| !c.is_empty())
}

/// Shows a brief status-bar toast (2.4 s), reusing the clipboard toast slot.
pub unsafe fn toast(h: HWND, msg: String) {
    CLIP_TOAST.replace((msg, now()));
    let list = ST.with_borrow(|st| st.list);
    if !list.is_null() {
        SetTimer(list, 7, 2500, None);
    }
    InvalidateRect(h, ptr::null(), 0);
}

/// Clears cut visual state after a paste completes or when a cut is cancelled.
pub unsafe fn clear_cut(h: HWND) {
    CLIP_CUT.with_borrow_mut(|c| c.clear());
    for list in lists() {
        InvalidateRect(list, ptr::null(), 0);
    }
    InvalidateRect(h, ptr::null(), 0);
}

/// Eased highlight of one row; the list repaints only the rows still moving.
unsafe fn row_fade(list: HWND, i: isize, on: bool) -> f32 {
    let now = now();
    let v = FADES.with_borrow_mut(|f| {
        let k = match f.iter().position(|e| e.0 == i) {
            Some(k) => k,
            None if on => {
                f.push((i, 0.0, now));
                f.len() - 1
            }
            None => return 0.0,
        };
        let e = &mut f[k];
        e.1 = motion::step(
            e.1,
            if on { 1.0 } else { 0.0 },
            now.saturating_sub(e.2).min(50) as f32,
            motion::TOUCH,
            motion::RELEASE,
        );
        e.2 = now;
        let v = e.1;
        if v == 0.0 && !on {
            f.swap_remove(k);
        }
        v
    });
    if v != if on { 1.0 } else { 0.0 } {
        motion::frame(list, 4);
    }
    ease(v)
}

/// The list is about to show another folder: 1 = one inside the last, -1 = back up.
pub fn entered(list: HWND, way: i32) {
    FADES.with_borrow_mut(Vec::clear);
    ENTERED.set((way, if motion::enabled() { now() } else { 0 }));
    motion::frame(list, 5);
}

/// The new rows are in. Their first picture is the dear one (every text is new): drawn at once, before the movement's clock
/// starts, or the beginning of the movement is lost to it.
pub unsafe fn arrived(list: HWND) {
    if ENTERED.get().1 == 0 {
        return;
    }
    UpdateWindow(list);
    ENTERED.set((ENTERED.get().0, now()));
}

unsafe fn enter_shift(list: HWND) -> (i32, f32) {
    let (way, t0) = ENTERED.get();
    let t = motion::progress(t0, 0.0, motion::QUICK);
    if t >= 1.0 {
        return (0, 1.0);
    }
    motion::frame(list, 5);
    let k = motion::enter(t);
    ((way as f32 * (1.0 - k) * sc(12) as f32).round() as i32, k)
}

fn glyph_font() -> isize {
    if GLYPHS.get() == 0 {
        GLYPHS.set(font(17, 400, winrust_common::style::icon_face()));
    }
    GLYPHS.get()
}

fn icon_cell_size(width: i32, height: i32) -> (i32, i32) {
    (width.max(sc(16)), height.max(sc(16)))
}

/// The fork's own looks draw folders as plain lines; a file wears the icon of the program that opens it (`icon`), and a
/// drawing only when no program does. None: the icon.
fn line_icon(name: &str, dir: bool, icon: i32) -> Option<&'static str> {
    if !winrust_common::style::style().own() {
        return None;
    }
    if dir {
        return Some("\u{E8B7}");
    }
    if icon >= 0 && icon != crate::no_program_icon() { None } else { file_glyph(name) }
}

pub fn file_glyph(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.').map_or(String::new(), |x| x.1.to_ascii_lowercase());
    Some(match ext.as_str() {
        "exe" | "lnk" | "ico" | "cpl" | "msc" | "url" | "appref-ms" => return None,
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "tif" | "tiff" | "heic" | "avif" | "psd" | "raw" => {
            "\u{E8B9}"
        }
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "opus" | "wma" => "\u{E8D6}",
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" | "m4v" => "\u{E714}",
        "zip" | "7z" | "rar" | "gz" | "tar" | "xz" | "bz2" | "zst" | "cab" | "iso" => "\u{F012}",
        "rs" | "ts" | "js" | "tsx" | "jsx" | "py" | "c" | "h" | "cpp" | "hpp" | "cs" | "go" | "java" | "kt"
        | "swift" | "rb" | "php" | "html" | "css" | "scss" | "json" | "toml" | "yaml" | "yml" | "xml" | "sh"
        | "bat" | "cmd" | "ps1" | "sql" | "lua" | "vue" | "svelte" => "\u{E943}",
        "dll" | "sys" | "ini" | "cfg" | "conf" | "reg" => "\u{E713}",
        _ => "\u{E7C3}",
    })
}

/// `w`, the width of something beside the rail, as it will be once the rail has stopped: what a width switches on or off
/// is decided by that, or buttons and columns would come and go half way.
pub(crate) fn settled(w: i32) -> i32 {
    w - LAID.get().1
}

/// What a list too narrow for all four does without: the kind first, then the size, then the date. The column, the width
/// of the list from which it shows and its own.
const COLUMN_ROOM: [(usize, i32, i32); 3] = [(2, 640, 140), (3, 490, 128), (1, 360, 160)];

/// Name column takes what the other three leave, so the list never needs a horizontal scrollbar.
pub unsafe fn fit_columns(list: HWND) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(list, &mut cr);
    for (k, room, wide) in COLUMN_ROOM {
        let (narrow, now) = (settled(cr.right) < sc(room), SendMessageW(list, LVM_GETCOLUMNWIDTH, k, 0));
        if narrow != (now == 0) {
            SendMessageW(list, LVM_SETCOLUMNWIDTH, k, if narrow { 0 } else { sc(wide) } as isize);
        }
    }
    let rest: i32 = (1..4).map(|k| SendMessageW(list, LVM_GETCOLUMNWIDTH, k, 0) as i32).sum();
    SendMessageW(list, LVM_SETCOLUMNWIDTH, 0, (cr.right - rest).max(sc(200)) as isize);
}

/// This PC shows free and total space where a folder shows date and size.
pub fn drive_columns(list: HWND, drives: bool) {
    let date = t!("Дата изменения", "Date modified", ja: "更新日時", pt: "Modificado", zh: "修改日期", es: "Fecha de modificación", de: "Änderungsdatum", fr: "Date de modification", tr: "Değiştirilme tarihi", tw: "修改日期");
    let free = t!("Свободно", "Free space", ja: "空き領域", pt: "Espaço livre", zh: "可用空间");
    let size = t!("Размер", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小", es: "Tamaño", de: "Größe", fr: "Taille", tr: "Boyut", tw: "大小", ko: "크기");
    let cap = t!("Ёмкость", "Capacity", ja: "容量", pt: "Capacidade", zh: "容量");
    for (i, txt) in [(1, if drives { free } else { date }), (3, if drives { cap } else { size })] {
        let mut text = w(txt);
        let col = LVCOLUMNW { mask: LVCF_TEXT, pszText: text.as_mut_ptr(), ..Default::default() };
        put(list, LVM_SETCOLUMNW, i, &col as *const _ as isize);
    }
}

/// The list row under the pointer (-1: none), kept by the list's subclass.
pub fn row_hot() -> isize {
    ROWHOT.get()
}

/// Repaints one row (hover moved on or off it).
unsafe fn redraw_row(list: HWND, i: isize) {
    if i < 0 {
        return;
    }
    let mut r = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
    if SendMessageW(list, LVM_GETITEMRECT, i as usize, &mut r as *mut _ as isize) != 0 {
        let mut cr: RECT = std::mem::zeroed();
        GetClientRect(list, &mut cr);
        InvalidateRect(list, &rc(0, r.top, cr.right, r.bottom), 0);
    }
}

unsafe extern "system" fn name_edit(h: HWND, m: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if m == WM_WINDOWPOSCHANGING {
        let p = &mut *(lp as *mut WINDOWPOS);
        if p.flags & SWP_NOMOVE == 0 {
            p.x = sc(PAD + 12 + 14) + 12;
        }
    }
    DefSubclassProc(h, m, wp, lp)
}

/// The header a little taller than Windows makes it.
unsafe extern "system" fn head_sub(h: HWND, m: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    let r = DefSubclassProc(h, m, wp, lp);
    if m == HDM_LAYOUT && lp != 0 {
        let l = &*(lp as *const HDLAYOUT);
        (*l.pwpos).cy = sc(36);
        (*l.prc).top = sc(36);
    }
    r
}

/// Column header, drawn by hand: bar colour, white / dim title, a sort arrow on the sorted column. The header reports its
/// custom draw to its parent, the list, so the hook sits on the list.
unsafe extern "system" fn list_sub(h: HWND, m: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    let _at = panes::enter_of(h);
    if m == WM_MOUSEMOVE {
        // hover row for list_draw
        let mut ht: LVHITTESTINFO = std::mem::zeroed();
        ht.pt = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
        let i = SendMessageW(h, LVM_HITTEST, 0, &mut ht as *mut _ as isize);
        let old = ROWHOT.replace(i);
        if old != i {
            redraw_row(h, old);
            redraw_row(h, i);
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tme);
        }
    } else if m == WM_MOUSELEAVE {
        redraw_row(h, ROWHOT.replace(-1));
    } else if m == WM_TIMER && wp == 4 {
        for i in FADES.with_borrow(|f| f.iter().map(|e| e.0).collect::<Vec<_>>()) {
            redraw_row(h, i);
        }
        return 0;
    } else if m == WM_TIMER && wp == 5 {
        InvalidateRect(h, ptr::null(), 0);
        return 0;
    } else if m == WM_TIMER && wp == 7 {
        KillTimer(h, 7);
        let p = GetParent(h);
        if !p.is_null() {
            InvalidateRect(p, ptr::null(), 0);
        }
        return 0;
    } else if m == LVM_EDITLABELW {
        // the name is drawn further right than the list thinks: its edit box goes there too
        let e = DefSubclassProc(h, m, wp, lp);
        if e != 0 && SendMessageW(h, LVM_GETVIEW, 0, 0) == LV_VIEW_DETAILS as isize {
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(e as HWND, &mut r);
            MapWindowPoints(ptr::null_mut(), h, &mut r as *mut _ as *mut POINT, 2);
            SetWindowSubclass(e as HWND, Some(name_edit), 2, 0);
            SetWindowPos(
                e as HWND,
                ptr::null_mut(),
                r.left,
                r.top,
                (r.right - r.left).max(sc(240)),
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        return e;
    } else if m == WM_SETFOCUS || m == WM_KILLFOCUS {
        InvalidateRect(h, ptr::null(), 0); // the selection is accent-coloured only while the list has the focus
        if m == WM_SETFOCUS
            && let Some(pane) = panes::of(h)
        {
            crate::strip::front(GetParent(h), pane);
            crate::strip::dirty();
        }
    }
    if m == WM_NOTIFY {
        let nm = &*(lp as *const NMCUSTOMDRAW);
        let hdr = SendMessageW(h, LVM_GETHEADER, 0, 0) as HWND;
        if nm.hdr.hwndFrom == hdr && nm.hdr.code == NM_CUSTOMDRAW {
            return match nm.dwDrawStage {
                CDDS_PREPAINT => {
                    let b = CreateSolidBrush(listbg()); // the bar behind the columns too
                    FillRect(nm.hdc, &nm.rc, b);
                    DeleteObject(b);
                    (CDRF_NOTIFYITEMDRAW | CDRF_NOTIFYPOSTPAINT) as isize
                }
                CDDS_POSTPAINT => {
                    // Native header painting can overwrite the strip after the last visible column.
                    let mut tail = RECT::default();
                    GetClientRect(hdr, &mut tail);
                    let count = SendMessageW(hdr, HDM_GETITEMCOUNT, 0, 0);
                    for i in 0..count {
                        let mut item = RECT::default();
                        if SendMessageW(hdr, HDM_GETITEMRECT, i as usize, &mut item as *mut _ as isize) == 0 {
                            return CDRF_DODEFAULT as isize;
                        }
                        tail.left = tail.left.max(item.right);
                    }
                    if count >= 0 && tail.left < tail.right {
                        fill(nm.hdc, tail, listbg(), 0);
                    }
                    CDRF_DODEFAULT as isize
                }
                CDDS_ITEMPREPAINT => {
                    let (dc, r, i) = (nm.hdc, nm.rc, nm.dwItemSpec);
                    let b = CreateSolidBrush(listbg());
                    FillRect(dc, &r, b);
                    DeleteObject(b);
                    let mut bar = RECT::default();
                    GetClientRect(hdr, &mut bar);
                    // the line stops where the rows' do, whichever column is the last one shown
                    let (l, rt) = (if i == 0 { sc(PAD) } else { 0 }, if r.right >= bar.right { sc(PAD) } else { 0 });
                    fill(dc, rc(r.left + l, r.bottom - 1, r.right - rt, r.bottom), pal().line, 0);
                    let mut buf = [0u16; 128];
                    let mut it: HDITEMW = std::mem::zeroed();
                    it.mask = HDI_TEXT;
                    it.pszText = buf.as_mut_ptr();
                    it.cchTextMax = 128;
                    SendMessageW(hdr, HDM_GETITEMW, i, &mut it as *mut _ as isize);
                    let drives = ST.with(|s| s.try_borrow().is_ok_and(|s| s.drives()));
                    let sorted = !drives && SORT_COL.load(Relaxed) == i;
                    let arrow = if !sorted {
                        ""
                    } else if SORT_ASC.load(Relaxed) {
                        "  \u{2191}"
                    } else {
                        "  \u{2193}"
                    };
                    let f = font(14, if sorted { 600 } else { 400 }, ui_face()) as HFONT;
                    let of = SelectObject(dc, f);
                    SetBkMode(dc, TRANSPARENT as i32);
                    let align = if i == 3 { DT_RIGHT } else { DT_LEFT }; // the size column is right-aligned like its numbers
                    text(
                        dc,
                        &format!("{}{arrow}", wstr(buf.as_ptr())),
                        rc(
                            r.left + if i == 0 { sc(PAD + 12 + 14) + 16 } else { sc(10) },
                            r.top,
                            r.right - sc(if i == 3 { PAD + 12 } else { 12 }),
                            r.bottom,
                        ),
                        if sorted { pal().text } else { pal().dim },
                        align,
                    );
                    SelectObject(dc, of);
                    DeleteObject(f);
                    CDRF_SKIPDEFAULT as isize
                }
                _ => 0,
            };
        }
    }
    DefSubclassProc(h, m, wp, lp)
}

// ---------- layout and hit testing ----------

struct Layout {
    tabs: Vec<RECT>,
    close: Vec<RECT>,
    plus: RECT,
    back: RECT,
    fwd: RECT,
    up: RECT,
    pill: RECT,
    search: RECT,
    acts: Vec<(i32, RECT)>,
    disk: RECT,
    home: bool,
}

fn rc(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

fn layout(cw: i32, n: usize) -> Layout {
    let (ty0, ty1) = (sc(6), sc(38));
    // the tabs stop short of the window's buttons and leave some of the strip to hold the window by
    let room = cw - sc(8) - sc(36) - sc(winrust_common::frame::BTN_W) * 3 - sc(48);
    let tw = (room / n.max(1) as i32 - sc(4)).clamp(sc(56), sc(168));
    let tabs: Vec<RECT> = (0..n as i32)
        .map(|i| {
            let l = sc(8) + i * (tw + sc(4));
            rc(l, ty0, l + tw, ty1)
        })
        .collect();
    let close = tabs
        .iter()
        .map(|t| {
            rc(t.right - sc(26), (t.top + t.bottom) / 2 - sc(10), t.right - sc(6), (t.top + t.bottom) / 2 + sc(10))
        })
        .collect();
    let px = tabs.last().map_or(sc(8), |t| t.right + sc(4));
    let plus = rc(px, ty0, px + sc(32), ty1);
    // Row 2: Navigation + wide Address pill + Search. Row 3: Command bar (Windows 11 3-row chrome in our Brasa/Zinco style).
    let (y0, y1, bs, step) = (sc(48), sc(90), sc(36), sc(38));
    let (b0, b1) = (sc(51), sc(87));
    let (cy0, cy1) = (sc(104), sc(140));
    let (home, drives) = ST
        .with(|s| s.try_borrow().map_or((false, false), |s| (s.place == Place::Home && !searching(), s.place.is_pc())));
    let m = sc(PAD).min(cw / 20);
    let (left, right) = (m, cw - m);
    let none = rc(0, 0, 0, 0);
    if home {
        let (hy0, hy1) = (sc(66), sc(114));
        let disk = if settled(cw) >= sc(660) { rc(right - sc(210), hy0, right, hy1) } else { none };
        let pill = rc(left, hy0, if disk.right > 0 { disk.left - sc(24) } else { right }, hy1);
        return Layout {
            tabs,
            close,
            plus,
            back: none,
            fwd: none,
            up: none,
            pill,
            search: none,
            acts: vec![],
            disk,
            home,
        };
    }
    let btn = |i: i32| rc(left + i * step, b0, left + i * step + bs, b1);
    let pill = rc(btn(2).right + sc(12), y0, right.max(btn(2).right + sc(60)), y1);
    let search = rc(pill.right - sc(44), y0, pill.right, y1);

    // Row 3 right side: Sort, List, Grid, More
    let mut right_kinds = if drives { vec![] } else { vec![SORT, VIEW, GRID] };
    right_kinds.push(MORE);
    let rn = right_kinds.len() as i32;
    let mut acts: Vec<(i32, RECT)> = right_kinds
        .into_iter()
        .enumerate()
        .map(|(i, k)| {
            let x = right - (rn - i as i32) * step + (step - bs);
            (k, rc(x, cy0, x + bs, cy1))
        })
        .collect();
    // Row 3 left side: New folder + Cut, Copy, Paste, Rename, Delete (stops cleanly before right group)
    let left_limit = acts.first().map_or(right, |(_, r)| r.left - sc(12));
    if !drives {
        let mut x = left;
        for (idx, k) in std::iter::once(NEW).chain((0..5).map(|i| CMD + i)).enumerate() {
            if idx == 1 {
                x += sc(8); // visual group gap between New and file actions
            }
            if x + bs > left_limit {
                break;
            }
            acts.push((k, rc(x, cy0, x + bs, cy1)));
            x += step;
        }
    }
    Layout { tabs, close, plus, back: btn(0), fwd: btn(1), up: btn(2), pill, search, acts, disk: none, home }
}

/// What a button of the toolbar asks for; None: a tab.
fn command(k: i32) -> Option<Command> {
    Some(match k {
        BACK => Command::Back,
        FWD => Command::Forward,
        UP => Command::Up,
        SORT => Command::SortMenu,
        SEARCH => Command::Search,
        VIEW | GRID => Command::ToggleView,
        PLUS => Command::NewTab,
        MORE => Command::FolderMenu,
        NEW => Command::NewFolder,
        CMD..TAB => {
            *[Command::Cut, Command::Copy, Command::Paste, Command::Rename, Command::Delete].get((k - CMD) as usize)?
        }
        _ => return None,
    })
}

fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// The tab under (x, y), the chrome's client coordinates: files dragged over the tabs go there.
pub unsafe fn tab_at(chrome: HWND, x: i32, y: i32) -> Option<usize> {
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(chrome, &mut r);
    let n = ST.with(|c| c.try_borrow().map_or(1, |s| s.tabs.len()));
    layout(r.right, n).tabs.iter().position(|t| inside(t, x, y))
}

fn hit(l: &Layout, x: i32, y: i32) -> i32 {
    for (i, c) in l.close.iter().enumerate() {
        if inside(c, x, y) && l.tabs.len() > 1 {
            return CLOSE + i as i32;
        }
    }
    for (i, t) in l.tabs.iter().enumerate() {
        if inside(t, x, y) {
            return TAB + i as i32;
        }
    }
    for (k, r) in [(BACK, &l.back), (FWD, &l.fwd), (UP, &l.up), (SEARCH, &l.search), (PLUS, &l.plus)] {
        if inside(r, x, y) {
            return k;
        }
    }
    for (k, r) in &l.acts {
        if inside(r, x, y) {
            return *k;
        }
    }
    NONE
}

/// The tabs are another pane's: their mark is there at once, without sliding from where the last ones had it.
pub fn other_tabs() {
    TAB_AT.set((-1.0, -1.0, 0));
}

/// Puts the address box inside the pill.
pub fn place_edit(chrome: HWND) {
    unsafe {
        let edit = ST.with(|c| c.try_borrow().map_or(ptr::null_mut(), |s| s.edit));
        if edit.is_null() {
            return;
        }
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(chrome, &mut r);
        let p = layout(r.right, 1).pill;
        let eh = sc(22);
        MoveWindow(
            edit,
            p.left + sc(46),
            (p.top + p.bottom - eh) / 2,
            (p.right - p.left - sc(46) - sc(16)).max(0),
            eh,
            1,
        );
        if GetFocus() != edit {
            ShowWindow(edit, SW_HIDE);
        } // the path parts are painted instead until the pill is clicked
    }
}

// ---------- painting ----------

/// GDI+ for anti-aliased rounded shapes (started once in main); fill() falls back to plain GDI without it.
pub fn gdiplus_start() {
    use windows_sys::Win32::Graphics::GdiPlus::{GdiplusStartup, GdiplusStartupInput};
    unsafe {
        let (mut tok, mut inp): (usize, GdiplusStartupInput) = (0, std::mem::zeroed());
        inp.GdiplusVersion = 1;
        GdiplusStartup(&mut tok, &inp, ptr::null_mut());
    }
}

/// Fills `r` (right / bottom exclusive) in `c`; `rad` > 0 rounds the corners (rad = corner diameter), anti-aliased.
pub(crate) unsafe fn fill(dc: HDC, r: RECT, c: u32, rad: i32) {
    let rad = if winrust_common::style::style().square() { 0 } else { rad };
    use windows_sys::Win32::Graphics::GdiPlus::*;
    let (wd, ht) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    if wd <= 0.0 || ht <= 0.0 {
        return;
    }
    let mut g: *mut GpGraphics = ptr::null_mut();
    if rad <= 0 || GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        let b = CreateSolidBrush(c);
        if rad <= 0 {
            FillRect(dc, &r, b);
        } else {
            let (ob, op) = (SelectObject(dc, b), SelectObject(dc, GetStockObject(NULL_PEN)));
            winrust_common::text::round_rect(dc, r.left, r.top, r.right + 1, r.bottom + 1, rad, rad);
            SelectObject(dc, ob);
            SelectObject(dc, op);
        }
        DeleteObject(b);
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    GdipSetPixelOffsetMode(g, PixelOffsetModeHalf); // pixel i spans [i, i+1): straight edges stay crisp
    let (x, y, d) = (r.left as f32, r.top as f32, (rad as f32).min(wd).min(ht));
    let mut path: *mut GpPath = ptr::null_mut();
    GdipCreatePath(FillModeAlternate, &mut path);
    GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
    GdipAddPathArc(path, x + wd - d, y, d, d, 270.0, 90.0);
    GdipAddPathArc(path, x + wd - d, y + ht - d, d, d, 0.0, 90.0);
    GdipAddPathArc(path, x, y + ht - d, d, d, 90.0, 90.0);
    GdipClosePathFigure(path);
    let mut br: *mut GpSolidFill = ptr::null_mut();
    GdipCreateSolidFill(0xFF00_0000 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255), &mut br); // COLORREF -> ARGB
    GdipFillPath(g, br as *mut GpBrush, path);
    GdipDeleteBrush(br as *mut GpBrush);
    GdipDeletePath(path);
    GdipDeleteGraphics(g);
}

pub(crate) unsafe fn text(dc: HDC, s: &str, r: RECT, c: u32, flags: u32) {
    faded(dc, s, r, c, flags, 1.0)
}

/// `text` fading in: `k` 0..1 of the colour.
pub(crate) unsafe fn faded(dc: HDC, s: &str, r: RECT, c: u32, flags: u32, k: f32) {
    SetTextColor(dc, c);
    let t: Vec<u16> = s.encode_utf16().collect();
    winrust_common::text::draw_text_faded(
        dc,
        &t,
        &r,
        flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        (k.clamp(0.0, 1.0) * 255.0) as u8,
    );
}

/// A rounded highlight that eases in on hover and flashes in the accent colour on click; `base` is what it sits on.
unsafe fn glow(dc: HDC, key: i32, r: RECT, base: u32, to: u32, rad: i32, on: bool) {
    let (t, p) = (hv(key, on), press_t(key));
    if t > 0.01 || p > 0.0 {
        fill(dc, r, mix(mix(base, to, t), pal().accent, 0.45 * p), rad);
    }
}

unsafe fn paint_chrome(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let wdc = BeginPaint(hwnd, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    // everything painting needs from the window state, copied out so nothing is borrowed while drawing
    let snap = ST.with(|c| {
        c.try_borrow().ok().map(|s| {
            (
                s.tabs.iter().map(|p| label(p)).collect::<Vec<_>>(),
                s.active,
                s.hist.pos > 0,
                s.hist.pos + 1 < s.hist.v.len(),
                s.thumbs,
                s.edit,
                s.dir.clone(),
            )
        })
    });
    let Some((labels, active, can_back, can_fwd, thumbs, edit, dir)) = snap else {
        EndPaint(hwnd, &ps);
        return;
    };
    BUSY.set(false);
    let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cr.right, cr.bottom));
    let old = SelectObject(dc, bmp);
    let bg = CreateSolidBrush(pal().bg);
    FillRect(dc, &cr, bg);
    DeleteObject(bg);
    winrust_common::style::backdrop(dc, cr, sc(100) as f32 / 100.0);
    SetBkMode(dc, TRANSPARENT as i32);
    let l = layout(cr.right, labels.len());
    let hot = HOT.get();
    let face = winrust_common::style::icon_face();
    let (f_txt, f_bold, f_glyph, f_small) = (
        font(14, 400, ui_face()) as HFONT,
        font(14, 600, ui_face()) as HFONT,
        font(16, 400, face) as HFONT,
        font(11, 400, face) as HFONT,
    );
    let of = SelectObject(dc, f_txt);
    let rad = sc(8); // corner diameter: the explorer's sharp 4 px

    // tabs; one mark slides to the active one
    let (mut from, mut to, mut t0) = TAB_AT.get();
    if to < 0.0 {
        (from, to) = (active as f32, active as f32);
    }
    let at = |from: f32, to: f32, t0: u64| from + (to - from) * ease(motion::progress(t0, 0.0, motion::MEDIUM));
    if to != active as f32 {
        (from, to, t0) = (at(from, to, t0), active as f32, now());
    }
    TAB_AT.set((from, to, t0));
    let at = at(from, to, t0);
    if at != to {
        BUSY.set(true);
    }
    if let Some(t) = l.tabs.first() {
        let x = t.left + (at * (t.right - t.left + sc(4)) as f32).round() as i32;
        fill(dc, rc(x, t.top, x + t.right - t.left, t.bottom), pal().active, rad);
    }
    for (i, t) in l.tabs.iter().enumerate() {
        let on = i == active;
        let th = hv(TAB + i as i32, hot == TAB + i as i32 || hot == CLOSE + i as i32);
        if !on && th > 0.01 {
            fill(dc, *t, mix(pal().bg, pal().hover, th), rad);
        }
        SelectObject(dc, if on { f_bold } else { f_txt });
        text(
            dc,
            &labels[i],
            rc(t.left + sc(14), t.top, t.right - sc(if labels.len() > 1 { 30 } else { 10 }), t.bottom),
            if on { pal().text } else { mix(pal().dim, pal().text, th) },
            DT_LEFT,
        );
        if labels.len() > 1 && (on || th > 0.05) {
            let c = l.close[i];
            glow(
                dc,
                CLOSE + i as i32,
                c,
                if on { pal().active } else { pal().hover },
                mix(pal().active, pal().text, 0.12),
                sc(6),
                hot == CLOSE + i as i32,
            );
            SelectObject(dc, f_small);
            text(
                dc,
                "\u{E711}",
                c,
                mix(pal().dim, pal().text, if hot == CLOSE + i as i32 { 1.0 } else { 0.4 }),
                DT_CENTER,
            );
        }
    }
    glow(dc, PLUS, l.plus, pal().bg, pal().hover, rad, hot == PLUS);
    SelectObject(dc, f_small);
    text(dc, "\u{E710}", l.plus, pal().text, DT_CENTER);

    // Tab drag insertion indicator
    if let Some(d) = TAB_DRAG.get().filter(|d| d.moved && !d.outside)
        && !l.tabs.is_empty()
    {
        let ix =
            if d.slot < l.tabs.len() { l.tabs[d.slot].left - sc(2) } else { l.tabs[l.tabs.len() - 1].right + sc(1) };
        fill(dc, rc(ix, sc(8), ix + sc(2).max(2), sc(36)), pal().accent, sc(2));
    }

    // Crisp 1 px hairline separating Row 2 (Navigation + Address) from Row 3 (Command bar)
    if !l.home {
        fill(dc, rc(0, sc(96), cr.right, sc(96) + 1), pal().line, 0);
        fill(dc, rc(0, cr.bottom - 1, cr.right, cr.bottom), pal().line, 0);
    }

    // toolbar buttons
    SelectObject(dc, f_glyph);
    if !l.home {
        for (k, r, g, enabled) in [
            (BACK, l.back, "\u{E72B}", can_back),
            (FWD, l.fwd, "\u{E72A}", can_fwd),
            (UP, l.up, "\u{E74A}", up_target(&dir).is_some()),
        ] {
            if enabled {
                glow(dc, k, r, pal().bg, pal().hover, rad, hot == k);
            }
            text(dc, g, r, if enabled { pal().text } else { off() }, DT_CENTER);
        }
    }
    let at = crate::commands::Context::now(true);
    for &(k, r) in &l.acts {
        let enabled = command(k).is_none_or(|c| c.fits(&at));
        let (g, on) = match k {
            SORT => ("\u{E8CB}", false),
            VIEW => ("\u{E8FD}", !thumbs),
            GRID => ("\u{F0E2}", thumbs),
            MORE => ("\u{E712}", false),
            _ => (command(k).map_or("", |c| c.look().0), false),
        };
        if on {
            fill(dc, r, pal().active, rad);
        } else if enabled {
            glow(dc, k, r, pal().bg, pal().hover, rad, hot == k);
        }
        text(dc, g, r, if enabled { pal().text } else { off() }, DT_CENTER);
    }

    // the path; while it is being edited, an accent outline
    let focused = !edit.is_null() && GetFocus() == edit;
    let f = hv(2000, focused);
    if f > 0.01 {
        fill(dc, l.pill, mix(pal().bg, pal().accent, f), rad);
    }
    let e = if f > 0.01 { sc(2) } else { 0 };
    fill(dc, rc(l.pill.left + e, l.pill.top + e, l.pill.right - e, l.pill.bottom - e), pill(), rad);
    let searching = SEARCHING.with_borrow(|s| s.clone());
    let looking = l.home || searching.is_some() || asking();
    let first = rc(l.pill.left + sc(8), l.pill.top + sc(6), l.pill.left + sc(40), l.pill.bottom - sc(6));
    let (mut crumbs, mut arrows) = (vec![], vec![]);
    if looking || focused {
        SelectObject(dc, f_glyph);
        text(dc, if looking { "\u{E721}" } else { "\u{E8B7}" }, first, mix(pal().dim, pal().text, f), DT_CENTER);
    }
    SelectObject(dc, f_txt);
    if l.home && !focused {
        text(
            dc,
            t!("Перейти к папке или найти файл", "Go to a folder or find a file", pt: "Ir para uma pasta ou buscar um arquivo", es: "Ir a una carpeta o buscar un archivo", de: "Ordner öffnen oder Datei suchen", fr: "Aller à un dossier ou chercher un fichier"),
            rc(l.pill.left + sc(46), l.pill.top, l.pill.right - sc(12), l.pill.bottom),
            pal().dim,
            DT_LEFT,
        );
    } else if let (Some(q), false) = (&searching, focused) {
        text(
            dc,
            &tf!("Результаты: «{}»", "Results for “{}”", pt: "Resultados de “{}”", es: "Resultados de «{}»", de: "Ergebnisse für „{}“", fr: "Résultats pour « {} »", q),
            rc(l.pill.left + sc(46), l.pill.top, l.search.left, l.pill.bottom),
            pal().text,
            DT_LEFT,
        );
    } else if !focused {
        // the path as clickable parts; the arrow after each one lists the folders in it
        let (t, b) = (first.top, first.bottom);
        let part = |k: i32, r: RECT| glow(dc, k, r, pill(), pal().active, rad, hot == k);
        let arrow = |arrows: &mut Vec<(RECT, PathBuf)>, x: i32, dir: PathBuf| {
            let i = arrows.len() as i32;
            let r = rc(x, t, x + sc(24), b);
            part(ARROW + i, r);
            chevron(dc, r, hv(3000 + i, OPEN_ARROW.get() == i), if hot == ARROW + i { pal().text } else { pal().dim });
            arrows.push((r, dir));
            r.right
        };
        part(CRUMB, first);
        SelectObject(dc, f_glyph);
        text(dc, "\u{E80F}", first, pal().text, DT_CENTER);
        crumbs.push((first, PathBuf::from(HOME)));
        let mut x = arrow(&mut arrows, first.right + sc(2), PathBuf::from(THIS_PC));
        let x1 = l.search.left - sc(4);
        let parts = crumbs_of(&dir);
        SelectObject(dc, f_bold);
        let width = |s: &str| {
            let mut r = rc(0, 0, 0, 0);
            winrust_common::text::draw_text(dc, w(s).as_ptr(), -1, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
            r.right + sc(16)
        };
        let ws: Vec<i32> = parts.iter().map(|p| width(&p.0)).collect();
        // too long: the first folders go into a "..." that opens the last one of them; this folder and the one above always stay
        let mut skip = 0;
        while skip + 2 < parts.len()
            && x + ws[skip..].iter().sum::<i32>()
                + sc(24) * (parts.len() - skip) as i32
                + if skip > 0 { sc(30) } else { 0 }
                > x1
        {
            skip += 1;
        }
        if skip > 0 {
            let r = rc(x, t, x + sc(30), b);
            part(CRUMB + 1, r);
            text(dc, "\u{2026}", r, pal().text, DT_CENTER);
            crumbs.push((r, parts[skip - 1].1.clone()));
            x = r.right;
        }
        let last = parts.len().saturating_sub(1);
        for (i, (label, path)) in parts.into_iter().enumerate().skip(skip) {
            let r = rc(x, t, (x + ws[i]).min(x1), b);
            if r.right - r.left < sc(20) {
                break;
            }
            part(CRUMB + crumbs.len() as i32, r);
            SelectObject(dc, if i == last { f_bold } else { f_txt });
            text(dc, &label, r, pal().text, DT_CENTER);
            crumbs.push((r, path.clone()));
            x = r.right;
            if x + sc(24) <= x1 {
                x = arrow(&mut arrows, x, path);
            }
        }
    }
    CRUMBS.set(crumbs);
    ARROWS.set(arrows);
    if !l.home && !focused {
        let s = rc(l.search.left + sc(4), first.top, l.search.right - sc(8), first.bottom);
        glow(dc, SEARCH, s, pill(), pal().active, rad, hot == SEARCH);
        SelectObject(dc, f_glyph);
        text(dc, "\u{E721}", s, pal().text, DT_CENTER);
    }
    if l.disk.right > 0 {
        crate::home::disk(dc, l.disk, f_bold, f_txt);
    }

    if winrust_common::frame::buttons(dc, GetParent(hwnd), cr.right, sc(CAP_H), pal().bg) {
        BUSY.set(true);
    }
    BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
    SelectObject(dc, of);
    for f in [f_txt, f_bold, f_glyph, f_small] {
        DeleteObject(f);
    }
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    if BUSY.get() {
        motion::frame(hwnd, 4);
    }
    EndPaint(hwnd, &ps);
}

/// A small arrow to the right that turns down while its list is open (`t` 0..1).
unsafe fn chevron(dc: HDC, r: RECT, t: f32, c: u32) {
    use windows_sys::Win32::Graphics::GdiPlus::*;
    let mut g: *mut GpGraphics = ptr::null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let mut pen: *mut GpPen = ptr::null_mut();
    GdipCreatePen1(
        0xFF00_0000 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255),
        1.4 * SCALE.get(),
        UnitPixel,
        &mut pen,
    );
    let (cx, cy, k) = ((r.left + r.right) as f32 / 2.0, (r.top + r.bottom) as f32 / 2.0, 3.6 * SCALE.get());
    let (s, co) = (t * std::f32::consts::FRAC_PI_2).sin_cos();
    let p = |x: f32, y: f32| (cx + (x * co - y * s) * k, cy + (x * s + y * co) * k);
    let (a, m, b) = (p(-0.5, -1.0), p(0.5, 0.0), p(-0.5, 1.0));
    GdipDrawLine(g, pen, a.0, a.1, m.0, m.1);
    GdipDrawLine(g, pen, m.0, m.1, b.0, b.1);
    GdipDeletePen(pen);
    GdipDeleteGraphics(g);
}

/// Item / selection counts and the sort order, along the bottom edge.
pub unsafe fn paint_status(h: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let dc = BeginPaint(h, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(h, &mut cr);
    let strip = rc(LAID.get().0, cr.bottom - sc(STATUS_H), cr.right, cr.bottom);
    let bg = CreateSolidBrush(pal().bg);
    FillRect(dc, &strip, bg);
    DeleteObject(bg);
    winrust_common::style::backdrop(dc, strip, sc(100) as f32 / 100.0);
    fill(dc, rc(strip.left, strip.top, cr.right, strip.top + 1), pal().line, 0); // hairline above the status line
    if MIDDLE.get() > 0 {
        fill(dc, rc(MIDDLE.get(), sc(CHROME_H), MIDDLE.get() + 1, strip.top), pal().line, 0);
    }
    let snap = ST.with(|c| {
        c.try_borrow().ok().map(|s| {
            // selected count and the total size of the selected files
            let (mut n, mut bytes, mut i) = (0usize, 0u64, -1isize);
            loop {
                i = SendMessageW(s.list, LVM_GETNEXTITEM, i as usize, LVNI_SELECTED as isize);
                let Some(r) = usize::try_from(i).ok().and_then(|i| s.rows.get(i)) else { break };
                if r.is_heading() {
                    continue;
                }
                n += 1;
                if !r.is_dir() {
                    bytes += r.size;
                }
            }
            (s.rows.iter().filter(|r| !r.is_heading()).count(), n, bytes, s.drives())
        })
    });
    if let Some((n, sel, bytes, drives)) = snap {
        let selected = |s: usize| tf!("выбрано: {}", "{} selected", ja: "{} 個選択", pt: "{} selecionado(s)", zh: "已选择 {} 项", es: "{} seleccionados", de: "{} ausgewählt", fr: "{} élément(s) sélectionné(s)", tr: "{} seçili", tw: "已選取 {} 個項目", s);
        let left = match (sel, bytes) {
            (0, _) => items_text(n),
            (s, 0) => format!("{}      {}", items_text(n), selected(s)),
            (s, b) => format!("{}      {}, {}", items_text(n), selected(s), size_text(b)),
        };
        let toast = clip_toast_text();
        // a copy, packing, unpacking, a slow folder or clip toast
        let work = crate::jobs::status_text().or_else(crate::listing::status_text);
        let left_col = if toast.is_some() && work.is_none() { pal().accent } else { pal().dim };
        let left = work.or(toast).unwrap_or(left);
        let by = [
            t!("Имя", "Name", ja: "名前", pt: "Nome", zh: "名称", es: "Nombre", fr: "Nom", tr: "Ad", tw: "名稱", ko: "이름"),
            t!("Дата", "Date", ja: "日付", pt: "Data", zh: "日期", es: "Fecha", de: "Datum", tr: "Tarih", tw: "日期", ko: "날짜"),
            t!("Тип", "Type", ja: "種類", pt: "Tipo", zh: "类型", es: "Tipo", de: "Typ", tr: "Tür", tw: "類型", ko: "유형"),
            t!("Размер", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小", es: "Tamaño", de: "Größe", fr: "Taille", tr: "Boyut", tw: "大小", ko: "크기"),
        ][SORT_COL.load(Relaxed).min(3)];
        let right = format!("{by} {}", if SORT_ASC.load(Relaxed) { "\u{2191}" } else { "\u{2193}" });
        let right = match crate::git::status_text().filter(|_| !searching()) {
            Some(g) => format!("{g}      {right}"),
            None => right,
        };
        let git = crate::git::status_text().is_some() && !searching();
        let f = font(14, 400, ui_face()) as HFONT;
        let of = SelectObject(dc, f);
        SetBkMode(dc, TRANSPARENT as i32);
        let mid = (strip.left + strip.right) / 2;
        text(dc, &left, rc(strip.left + sc(PAD), strip.top, mid, strip.bottom), left_col, DT_LEFT);
        if !drives {
            text(
                dc,
                &right,
                rc(mid + if git { sc(20) } else { 0 }, strip.top, strip.right - sc(PAD), strip.bottom),
                pal().dim,
                DT_RIGHT,
            );
            if git {
                let mut size: SIZE = std::mem::zeroed();
                let u = w(&right);
                GetTextExtentPoint32W(dc, u.as_ptr(), u.len() as i32 - 1, &mut size);
                let x = (strip.right - sc(PAD) - size.cx - sc(19)).max(mid);
                crate::icons::branch(dc, rc(x, strip.top + sc(10), x + sc(16), strip.bottom - sc(10)), pal().accent);
            }
        }
        SelectObject(dc, of);
        DeleteObject(f);
    }
    EndPaint(h, &ps);
}

/// The right half of the status line while it names a branch; `lp`: the point of a mouse message.
pub unsafe fn on_git(h: HWND, lp: LPARAM) -> bool {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(h, &mut cr);
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    x > cr.right / 2 && y >= cr.bottom - sc(STATUS_H) && !searching() && crate::git::status_text().is_some()
}

pub unsafe fn status_dirty(h: HWND) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(h, &mut cr);
    let strip = rc(0, cr.bottom - sc(STATUS_H), cr.right, cr.bottom);
    InvalidateRect(h, &strip, 0);
    crate::strip::dirty(); // its buttons follow the selection
    crate::pane::dirty(h); // what it shows follows the selection too
}

// Selection changes can arrive once per item during a marquee drag. Keep the list's native
// selection feedback immediate, but redraw its summary at most once per timer interval.
const SELECTION_STATUS_TIMER: usize = 13;
thread_local! { static SELECTION_STATUS_PENDING: Cell<bool> = const { Cell::new(false) }; }

pub unsafe fn selection_status_dirty(h: HWND) {
    if !SELECTION_STATUS_PENDING.replace(true) && SetTimer(h, SELECTION_STATUS_TIMER, 60, None) == 0 {
        SELECTION_STATUS_PENDING.set(false);
        status_dirty(h);
    }
}

pub unsafe fn selection_status_tick(h: HWND) {
    KillTimer(h, SELECTION_STATUS_TIMER);
    SELECTION_STATUS_PENDING.set(false);
    status_dirty(h);
}

pub fn is_selection_status_timer(id: usize) -> bool {
    id == SELECTION_STATUS_TIMER
}

// ---------- chrome window ----------

pub unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _top = panes::leave();
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    let layout_now = || {
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        layout(r.right, ST.with(|c| c.try_borrow().map_or(1, |s| s.tabs.len())))
    };
    match m {
        WM_NCHITTEST => {
            return winrust_common::frame::child_hit(h, lp, sc(CAP_H), |x, y| hit(&layout_now(), x, y) == NONE);
        }
        WM_PAINT => paint_chrome(h),
        WM_ERASEBKGND => return 1,
        WM_SIZE => {
            place_edit(h);
            InvalidateRect(h, ptr::null(), 0);
        } // the pill and the tabs re-flow: repaint it all
        WM_TIMER if wp == 4 => {
            InvalidateRect(h, ptr::null(), 0);
        }
        WM_MOUSEMOVE => {
            if let Some(mut d) = TAB_DRAG.get() {
                if !d.moved && ((x - d.x0).abs() > sc(6) || (y - d.y0).abs() > sc(6)) {
                    d.moved = true;
                }
                if d.moved {
                    let l = layout_now();
                    d.outside = y < -sc(18) || y > sc(CAP_H + 34);
                    d.slot = tab_gap(&l.tabs, x);
                    TAB_DRAG.set(Some(d));
                    InvalidateRect(h, ptr::null(), 0);
                }
                return 0;
            }
            let k = match hit(&layout_now(), x, y) {
                NONE => path_hit(x, y),
                k => k,
            };
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tme);
            if HOT.replace(k) != k {
                InvalidateRect(h, ptr::null(), 0);
            }
        }
        WM_LBUTTONUP => {
            if let Some(d) = TAB_DRAG.take() {
                ReleaseCapture();
                if d.moved {
                    let n = ST.with(|c| c.try_borrow().map_or(1, |s| s.tabs.len()));
                    if d.outside && n > 1 {
                        PostMessageW(GetParent(h), WM_UI, TAB_TEAR, d.from as isize);
                    } else if !d.outside {
                        let to = if d.slot > d.from { d.slot - 1 } else { d.slot }.min(n.saturating_sub(1));
                        if to != d.from {
                            PostMessageW(GetParent(h), WM_UI, TAB_REORDER, ((d.from << 16) | to) as isize);
                        }
                    }
                    InvalidateRect(h, ptr::null(), 0);
                }
            }
        }
        WM_CAPTURECHANGED => {
            if TAB_DRAG.take().is_some() {
                InvalidateRect(h, ptr::null(), 0);
            }
        }
        WM_MOUSELEAVE => {
            HOT.set(NONE);
            InvalidateRect(h, ptr::null(), 0);
        }
        WM_LBUTTONDOWN | WM_MBUTTONDOWN => {
            let l = layout_now();
            let k = hit(&l, x, y);
            if k == NONE {
                if let Some(i) = arrow_at(x, y) {
                    PostMessageW(GetParent(h), WM_UI, PART_MENU, i as isize);
                } else if let Some(i) = crumb_at(x, y) {
                    PRESS.set((CRUMB + i as i32, now()));
                    PostMessageW(GetParent(h), WM_UI, PART_GO, i as isize);
                } else if inside(&l.pill, x, y) {
                    // the rest of the pill: type a path
                    let edit = ST.with(|c| c.try_borrow().map_or(ptr::null_mut(), |s| s.edit));
                    SetFocus(edit);
                    SendMessageW(edit, EM_SETSEL, 0, -1);
                }
                InvalidateRect(h, ptr::null(), 0);
                return 0;
            }
            PRESS.set((k, now()));
            InvalidateRect(h, ptr::null(), 0);
            if matches!(k, VIEW | GRID) && ST.with(|c| c.try_borrow().is_ok_and(|s| s.thumbs)) == (k == GRID) {
                return 0; // the one shown already
            }
            if let Some(c) = command(k) {
                crate::commands::post(GetParent(h), c);
            } else if k >= CLOSE {
                PostMessageW(GetParent(h), WM_UI, TAB_CLOSE, (k - CLOSE) as isize);
            } else {
                // a middle click on a tab closes it; left click selects and arms tab drag-to-reorder / tear-off
                let idx = (k - TAB) as usize;
                let act = if m == WM_MBUTTONDOWN { TAB_CLOSE } else { TAB_SHOW };
                PostMessageW(GetParent(h), WM_UI, act, idx as isize);
                if m == WM_LBUTTONDOWN {
                    TAB_DRAG.set(Some(TabDrag { from: idx, x0: x, y0: y, moved: false, slot: idx, outside: false }));
                    SetCapture(h);
                }
            }
        }
        WM_COMMAND if (wp >> 16) == 0x0100 || (wp >> 16) == 0x0200 => {
            // edit got / lost focus: shown only while typing (the path parts otherwise), outline colour
            ShowWindow(lp as HWND, if (wp >> 16) == 0x0100 { SW_SHOW } else { SW_HIDE });
            if (wp >> 16) == 0x0200 {
                set_asking(false); // left without a search: the box is an address again
                SendMessageW(lp as HWND, 0x1501, 0, w("").as_ptr() as isize); // EM_SETCUEBANNER: no hint
            }
            InvalidateRect(h, ptr::null(), 0);
        }
        WM_CTLCOLOREDIT => {
            // the address box: white text on the pill's colour
            let dc = wp as HDC;
            SetTextColor(dc, pal().text);
            SetBkColor(dc, pill());
            if BRUSH.get().1 != pill() || BRUSH.get().0 == 0 {
                DeleteObject(BRUSH.replace((CreateSolidBrush(pill()) as isize, pill())).0 as _);
            }
            return BRUSH.get().0;
        }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    0
}

// ---------- navigation pane (left): quick access folders and the drives, like Explorer's ----------

pub const NAV_W: i32 = 216;
const NAV_SLIM: i32 = 64; // closed: only the icons
const NAV_ROW: i32 = 44; // 40 px buttons, 4 px apart
const NAV_HEAD: i32 = 17; // between two groups: a line
const NAV_TOP: i32 = 60; // the open / close button above what scrolls
const NAV_END: i32 = 56; // Settings below it
const RAIL: i32 = 9000; // the open / close button
const GEAR: i32 = 9001;

#[derive(PartialEq)]
struct NavItem {
    title: String,
    path: PathBuf,
    glyph: &'static str,
    cap: Option<(u64, u64)>,
} // empty path = section heading; cap = (free, total) bytes of a drive

const NAV_DRIVE: i32 = 60; // a drive row also shows how full it is

fn nav_h(it: &NavItem) -> i32 {
    sc(if it.path.as_os_str().is_empty() {
        NAV_HEAD
    } else if it.cap.is_some() {
        NAV_DRIVE
    } else {
        NAV_ROW
    })
}

thread_local! {
    static MIDDLE: Cell<i32> = const { Cell::new(0) }; // the line between the two panes; 0: one pane
    static LAID: Cell<(i32, i32)> = const { Cell::new((0, 0)) }; // the rail's width as laid out last, and how much it still has to grow
    static NARROW_OPEN: Cell<bool> = const { Cell::new(false) }; // opened by hand in a window too narrow to keep it open
    static NAV: RefCell<Vec<NavItem>> = const { RefCell::new(Vec::new()) };
    static NAVWND: Cell<isize> = const { Cell::new(0) };
    static NAVHOT: Cell<i32> = const { Cell::new(-1) };
    static NAVSCROLL: Cell<i32> = const { Cell::new(0) }; // px the pane is scrolled down (many drives, #326)
    static KNOWN_FOLDERS: std::cell::OnceCell<Vec<pins::KnownFolder>> = const { std::cell::OnceCell::new() };
    static PIN_COUNT: Cell<usize> = const { Cell::new(0) };
    static OPEN: Cell<Option<bool>> = const { Cell::new(None) }; // the names are shown
    static WIDTH: Cell<(f32, f32, u64)> = const { Cell::new((0.0, 0.0, 0)) }; // the rail's width: from, to, since
    static MARK: Cell<(f32, f32, u64)> = const { Cell::new((-1.0, -1.0, 0)) }; // where the current place's square is (px in the list)
    static TIP: Cell<isize> = const { Cell::new(0) };
}

fn slim_marker() -> PathBuf {
    mixed_marker().with_file_name("rail-closed")
}
fn rail_open() -> bool {
    let v = OPEN.get().unwrap_or_else(|| !slim_marker().exists());
    OPEN.set(Some(v));
    v
}

fn rail_at() -> f32 {
    let (from, to, t0) = WIDTH.get();
    from + (to - from) * ease(motion::progress(t0, 0.0, motion::MEDIUM))
}

/// The rail shows the names, or is on its way there.
fn rail_wide() -> bool {
    WIDTH.get().1 > sc(NAV_SLIM) as f32
}

/// The rail's width in px now, in a window `cw` px wide: narrow windows keep it closed until asked.
fn nav_width(cw: i32) -> i32 {
    if cw >= sc(860) {
        NARROW_OPEN.set(false);
    }
    let open = if cw >= sc(860) { rail_open() } else { NARROW_OPEN.get() };
    let want = sc(if open { NAV_W } else { NAV_SLIM }) as f32;
    let to = WIDTH.get().1;
    if to == 0.0 {
        WIDTH.set((want, want, 0));
    } else if to != want {
        WIDTH.set((rail_at(), want, if motion::enabled() { now() } else { 0 }));
    }
    rail_at().round() as i32
}

/// Ctrl+B and the rail's first button.
pub unsafe fn toggle_rail(h: HWND) {
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(h, &mut r);
    if r.right < sc(860) {
        NARROW_OPEN.set(!NARROW_OPEN.get());
        return rail_step(h);
    }
    let open = !rail_open();
    OPEN.set(Some(open));
    if open {
        let _ = fs::remove_file(slim_marker());
    } else {
        let _ = fs::create_dir_all(slim_marker().parent().unwrap()).and_then(|_| fs::write(slim_marker(), ""));
    }
    rail_step(h);
}

/// One frame of the rail opening or closing; layout_children asks for the next. Everything moves first and is painted
/// after, once, before the screen takes the picture: the list alone drew itself at each of its own changes (the move, the
/// column), and the parts arrived one by one.
unsafe fn rail_step(h: HWND) {
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(h, &mut r);
    // a list without WS_VISIBLE is hidden, and WM_SETREDRAW would show it
    let seen: Vec<HWND> =
        lists().into_iter().filter(|&l| GetWindowLongPtrW(l, GWL_STYLE) as u32 & WS_VISIBLE != 0).collect();
    for &list in &seen {
        SendMessageW(list, WM_SETREDRAW, 0, 0);
    }
    layout_children(r.right, r.bottom);
    for list in seen {
        SendMessageW(list, WM_SETREDRAW, 1, 0);
    }
    RedrawWindow(h, ptr::null(), ptr::null_mut(), RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW);
}

const FIRST_PIN: usize = 2; // after the Quick access heading and Home

fn pin_rows() -> Vec<NavItem> {
    KNOWN_FOLDERS.with(|cell| {
        let folders = cell.get_or_init(pins::known_folders);
        pins::load(folders)
            .into_iter()
            .map(|path| {
                let known = folders.iter().find(|f| pins::same_path(&f.path, &path));
                let (title, glyph) = match known {
                    Some(f) => (f.label.into(), f.glyph),
                    None => (path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(), "\u{E718}"),
                };
                NavItem { title, path, glyph, cap: None }
            })
            .collect()
    })
}

/// The pinned folders: path, name, icon.
pub fn pinned() -> Vec<(PathBuf, String, &'static str)> {
    pin_rows()
        .into_iter()
        .map(|i| (i.path, i.title, if i.glyph == "\u{E718}" { "\u{E8B7}" } else { i.glyph }))
        .collect()
}
pub fn items(k: usize) -> String {
    items_text(k)
}

pub fn pin_action(path: &Path) -> Option<pins::Action> {
    KNOWN_FOLDERS.with(|cell| {
        let folders = cell.get_or_init(pins::known_folders);
        pins::Action::for_path(path, &pins::load(folders))
    })
}

pub fn save_pin(path: &Path, action: pins::Action) -> std::io::Result<()> {
    KNOWN_FOLDERS.with(|cell| pins::edit(path, action, cell.get_or_init(pins::known_folders)))
}

const RECENT: usize = 6;
const CLOCK: &str = "\u{E81C}"; // only the recent folders and their heading have it

/// The "Recent" heading and folders, without what is in `shown` already; nothing at all when there are none.
fn recent_rows(shown: &[NavItem]) -> Vec<NavItem> {
    let dirs = crate::recents::list(RECENT, |p| shown.iter().any(|i| i.glyph != CLOCK && pins::same_path(&i.path, p)));
    if dirs.is_empty() {
        return vec![];
    }
    let mut v = vec![NavItem {
        title: t!("Недавние", "Recent", pt: "Recentes", es: "Recientes").into(),
        path: PathBuf::new(),
        glyph: CLOCK,
        cap: None,
    }];
    v.extend(dirs.into_iter().map(|path| NavItem {
        title: path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(),
        path,
        glyph: CLOCK,
        cap: None,
    }));
    v
}

/// Update the recent folders without rescanning the drives.
pub fn nav_refresh_recents() {
    if NAVWND.get() == 0 {
        return;
    }
    NAV.with_borrow_mut(|nav| {
        let rows = recent_rows(nav);
        nav.retain(|i| i.glyph != CLOCK);
        // above the "Devices" heading, which is above This PC
        let at = nav.iter().position(|i| i.path.as_os_str() == THIS_PC).map_or(nav.len(), |i| i - 1);
        nav.splice(at..at, rows);
    });
    NAVHOT.set(-1);
    unsafe {
        nav_scroll(NAVWND.get() as HWND, 0);
    }
    nav_dirty();
}

pub fn nav_is_recent(i: usize) -> bool {
    NAV.with_borrow(|n| n.get(i).is_some_and(|x| x.glyph == CLOCK))
}

/// Update pins without rescanning the drives and portable devices.
pub fn nav_refresh_pins() {
    if NAVWND.get() == 0 {
        return;
    }
    let rows = pin_rows();
    let changed = NAV.with_borrow_mut(|nav| {
        let range = FIRST_PIN..FIRST_PIN + PIN_COUNT.get();
        let Some(old) = nav.get(range.clone()) else {
            return false;
        };
        if old == rows {
            return false;
        }
        PIN_COUNT.set(rows.len());
        nav.splice(range, rows);
        true
    });
    if changed {
        NAVHOT.set(-1);
        unsafe {
            nav_scroll(NAVWND.get() as HWND, 0);
        }
        nav_dirty();
    }
}

/// Reads the drives again: one was plugged in or removed (#186).
pub fn nav_refresh() {
    let h = NAVWND.get() as HWND;
    if !h.is_null() {
        nav_init(h);
        nav_dirty();
    }
}

pub fn nav_window() -> isize {
    NAVWND.get()
}

/// The pane's item at height `y` and the folder it opens (for a drop onto it).
pub fn nav_at(y: i32) -> Option<(usize, PathBuf)> {
    nav_hit(y).and_then(|i| nav_path(i).map(|p| (i, p)))
}

/// Lights the item a drag is over (-1: none).
pub fn nav_hot(i: i32) {
    if NAVHOT.replace(i) != i {
        nav_dirty();
    }
}

/// Every OneDrive of this user (personal and work accounts, each with its own folder), else the one Windows names.
fn onedrives() -> Vec<PathBuf> {
    const K: &str = r"HKCU\Software\Microsoft\OneDrive\Accounts";
    let mut v: Vec<PathBuf> = winrust_common::reg::subkeys(K)
        .iter()
        .filter_map(|a| winrust_common::reg::get_text(&format!(r"{K}\{a}"), "UserFolder"))
        .map(PathBuf::from)
        .collect();
    v.extend(env::var_os("OneDrive").map(PathBuf::from));
    let mut seen = std::collections::HashSet::new();
    v.retain(|p| p.is_dir() && seen.insert(p.to_string_lossy().to_lowercase()));
    v
}

struct Drive {
    root: String,
    title: String,
    kind: &'static str,
    cap: Option<(u64, u64)>,
    icon: SHSTOCKICONID,
}

thread_local! { static DRIVES: RefCell<Vec<Drive>> = const { RefCell::new(Vec::new()) }; }

fn drive_inventory() -> Vec<Drive> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };
    let mut drives = Vec::new();
    unsafe {
        let mask = GetLogicalDrives();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = (b'A' + i as u8) as char;
            let root = format!("{letter}:\\");
            let path = w(&root);
            let (kind, icon) = match GetDriveTypeW(path.as_ptr()) {
                2 => (
                    t!("Съёмный диск", "Removable drive", ja: "リムーバブル ドライブ", pt: "Unidade removível", zh: "可移动驱动器"),
                    SIID_DRIVEREMOVE,
                ),
                3 => (
                    t!("Локальный диск", "Local disk", ja: "ローカル ディスク", pt: "Disco local", zh: "本地磁盘", es: "Disco local", de: "Lokaler Datenträger", fr: "Disque local", tr: "Yerel disk", tw: "本機磁碟"),
                    SIID_DRIVEFIXED,
                ),
                4 => (
                    t!("Сетевой диск", "Network drive", ja: "ネットワーク ドライブ", pt: "Unidade de rede", zh: "网络驱动器"),
                    SIID_DRIVENET,
                ),
                5 => (
                    t!("Оптический диск", "Optical drive", ja: "光学ドライブ", pt: "Unidade ótica", zh: "光驱"),
                    SIID_DRIVECD,
                ),
                6 => (t!("RAM-диск", "RAM disk", ja: "RAM ディスク", pt: "Disco RAM", zh: "内存盘"), SIID_DRIVEFIXED),
                _ => continue,
            };
            // Do not query a network share's metadata: an unavailable share can stall the UI.
            let mut label = [0u16; 64];
            let mut cap = None;
            if icon != SIID_DRIVENET
                && GetVolumeInformationW(
                    path.as_ptr(),
                    label.as_mut_ptr(),
                    label.len() as u32,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                ) != 0
            {
                let (mut free, mut total) = (0u64, 0u64);
                if GetDiskFreeSpaceExW(path.as_ptr(), &mut free, &mut total, ptr::null_mut()) != 0 && total > 0 {
                    cap = Some((free, total));
                }
            }
            let label = wstr(label.as_ptr());
            let name = if label.is_empty() { kind } else { &label };
            drives.push(Drive { root, title: format!("{name} ({letter}:)"), kind, cap, icon });
        }
    }
    drives
}

pub fn drive_rows() -> Vec<Row> {
    let mut rows = DRIVES.with_borrow(|drives| {
        drives
            .iter()
            .map(|d| {
                let mut info = SHSTOCKICONINFO { cbSize: size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
                let icon = if unsafe { SHGetStockIconInfo(d.icon, SHGSI_SYSICONINDEX, &mut info) } >= 0 {
                    info.iSysImageIndex
                } else {
                    -1
                };
                Row { icon, ..Row::new(Kind::Drive, d.root.clone()) }
            })
            .collect::<Vec<_>>()
    });
    KNOWN_FOLDERS.with(|cell| {
        for folder in cell.get_or_init(pins::known_folders) {
            rows.push(Row::new(Kind::Drive, folder.path.to_string_lossy().into_owned()));
        }
    });
    rows
}

pub fn drive_text(root: &str, column: i32) -> String {
    if let Some(text) = DRIVES.with_borrow(|drives| {
        drives.iter().find(|d| d.root == root).map(|d| match column {
            0 => d.title.clone(),
            1 => d.cap.map_or_else(String::new, |(free, _)| size_text(free)),
            2 => d.kind.into(),
            _ => d.cap.map_or_else(String::new, |(_, total)| size_text(total)),
        })
    }) {
        return text;
    }
    pc_folder(root).map_or_else(String::new, |(label, _)| match column {
        0 => label,
        2 => t!("Папка", "Folder", pt: "Pasta", es: "Carpeta").into(),
        _ => String::new(),
    })
}

fn pc_folder(path: &str) -> Option<(String, &'static str)> {
    KNOWN_FOLDERS.with(|cell| {
        cell.get_or_init(pins::known_folders)
            .iter()
            .find(|folder| folder.path == Path::new(path))
            .map(|folder| (folder.label.to_string(), folder.glyph))
    })
}

fn drive_glyph(root: &str) -> &'static str {
    DRIVES.with_borrow(|drives| {
        if drives.iter().any(|d| d.root == root && d.icon == SIID_DRIVENET) { "\u{E8CE}" } else { "\u{EDA2}" }
    })
}

pub(crate) fn drive_capacity(root: &str) -> Option<(u64, u64)> {
    DRIVES.with_borrow(|drives| drives.iter().find(|d| d.root == root).and_then(|d| d.cap))
}

pub fn nav_init(h: HWND) {
    NAVWND.set(h as isize);
    let home = PathBuf::from(HOME);
    let head = |lbl: &str| NavItem { title: lbl.into(), path: PathBuf::new(), glyph: "", cap: None };
    let mut v = vec![head(t!("Быстрый доступ", "Quick access", ja: "クイック アクセス", pt: "Acesso rápido", zh: "快速访问", es: "Acceso rápido", de: "Schnellzugriff", fr: "Accès rapide", tr: "Hızlı erişim", tw: "快速存取", ko: "빠른 액세스")), NavItem { title: t!("Главная", "Home", ja: "ホーム", pt: "Início", zh: "主页", es: "Inicio", de: "Start", fr: "Accueil", tr: "Ana sayfa", tw: "首頁", ko: "홈").into(), path: home.clone(), glyph: "\u{E80F}", cap: None }];
    let rows = pin_rows();
    let pin_count = rows.len();
    v.extend(rows);
    for p in onedrives() {
        let title = p.file_name().map_or("OneDrive".into(), |n| n.to_string_lossy().into_owned()); // "OneDrive", "OneDrive - Company"
        v.push(NavItem { title, path: p, glyph: "\u{E753}", cap: None });
    }
    v.push(NavItem { title: bin_label().into(), path: PathBuf::from(BIN), glyph: "\u{E74D}", cap: None });
    let recent = recent_rows(&v);
    v.extend(recent);
    v.push(head(t!("Устройства", "Devices", pt: "Dispositivos", es: "Dispositivos")));
    v.push(NavItem { title: pc_label().into(), path: THIS_PC.into(), glyph: "\u{E7F4}", cap: None });
    let drives = drive_inventory();
    v.extend(drives.iter().map(|d| NavItem {
        title: d.title.clone(),
        path: PathBuf::from(&d.root),
        glyph: if d.icon == SIID_DRIVENET { "\u{E8CE}" } else { "\u{EDA2}" },
        cap: d.cap,
    }));
    DRIVES.set(drives);
    v.push(NavItem { title: t!("Подключить сетевой диск…", "Map network drive…", ja: "ネットワーク ドライブの割り当て…", pt: "Mapear unidade de rede…", zh: "映射网络驱动器…", es: "Conectar a unidad de red…", fr: "Connecter un lecteur réseau…", ko: "네트워크 드라이브 연결…").into(), path: PathBuf::from(MAPDRIVE), glyph: "\u{E710}", cap: None });
    for d in winrust_common::wsl::distros() {
        v.push(NavItem {
            path: PathBuf::from(format!(r"\\wsl.localhost\{d}\")),
            title: d,
            glyph: "\u{E756}",
            cap: None,
        });
    }
    if !crate::sh::portable_devices().is_empty() {
        v.push(NavItem {
            title: crate::sh::PORTABLE.into(),
            path: PathBuf::from(crate::sh::PORTABLE),
            glyph: "\u{E8EA}",
            cap: None,
        }); // cell phone glyph
    }
    NAV.with_borrow_mut(|n| *n = v);
    PIN_COUNT.set(pin_count);
}

/// Not a folder: the left-pane row that opens the "Map network drive" dialog.
pub const MAPDRIVE: &str = "::mapdrive";
pub fn nav_wnd() -> HWND {
    NAVWND.get() as HWND
}

pub fn nav_path(i: usize) -> Option<PathBuf> {
    NAV.with_borrow(|n| n.get(i).map(|x| x.path.clone()).filter(|p| !p.as_os_str().is_empty()))
}

pub fn nav_dirty() {
    let h = NAVWND.get() as HWND;
    if !h.is_null() {
        unsafe { InvalidateRect(h, ptr::null(), 0) };
    }
}

/// The rail on the left over the whole height, the chrome beside it on top, the lists take the rest.
pub unsafe fn layout_children(cw: i32, ch: i32) {
    let chrome = ST.with(|c| c.try_borrow().map_or(ptr::null_mut(), |s| s.tab));
    let nav = NAVWND.get() as HWND;
    let (top, status) = (sc(CHROME_H), sc(STATUS_H));
    let nw = nav_width(cw);
    LAID.set((nw, WIDTH.get().1 as i32 - nw));
    let h = (ch - top - status).max(0);
    let sw = crate::strip::second_width(cw - nw);
    let both = sw > 0;
    panes::set_both_shown(both);
    let pw = if both { 0 } else { crate::pane::width(cw - nw) };
    let (strip, line) = (crate::strip::height(), i32::from(both)); // 1 px of the window between the two
    MIDDLE.set(if both { cw - sw - line } else { 0 });
    // each pane: where, how wide its list is and its first page, which covers more when it is alone
    let spots = [(panes::FIRST, nw, cw - nw - pw - sw - line, cw - nw - sw - line), (panes::SECOND, cw - sw, sw, sw)];
    let mut d = BeginDeferWindowPos(6);
    let mut place = |w: HWND, x: i32, y: i32, cx: i32, cy: i32| {
        if !w.is_null() && !d.is_null() {
            d = DeferWindowPos(d, w, ptr::null_mut(), x, y, cx.max(0), cy.max(0), SWP_NOZORDER | SWP_NOACTIVATE);
        }
    };
    place(chrome, nw, 0, cw - nw, top);
    place(nav, 0, 0, nw, ch);
    for (pane, x, width, page) in spots {
        let _at = panes::enter(pane);
        let list = ST.with(|c| c.try_borrow().map_or(ptr::null_mut(), |s| s.list));
        place(list, x, top + strip, width, h - strip);
        place(crate::home::window(), x, top + strip, page, if both { h - strip } else { ch - top });
    }
    if !d.is_null() {
        EndDeferWindowPos(d);
    }
    crate::pane::place(cw - pw, top, pw, h);
    for (pane, x, width, _) in spots {
        let _at = panes::enter(pane);
        crate::strip::place(x, top, width);
        let (list, drives) = ST.with(|s| s.try_borrow().map_or((ptr::null_mut(), false), |s| (s.list, s.drives())));
        if list.is_null() {
            continue;
        }
        if drives {
            fit_drive_grid(list);
        }
        fit_columns(list);
    }
    if rail_at() != WIDTH.get().1 {
        motion::frame(nav, 6);
    } // still opening or closing
}

/// The pane's scroll offset after moving by `by` px: never past the first or the last item.
fn nav_clamp(cur: i32, by: i32, content: i32, view: i32) -> i32 {
    (cur + by).min(content - view).max(0)
}

unsafe fn nav_scroll(hwnd: HWND, by: i32) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    let content = NAV.with_borrow(|n| n.iter().map(nav_h).sum::<i32>());
    let s = nav_clamp(NAVSCROLL.get(), by, content, cr.bottom - sc(NAV_TOP + NAV_END));
    if NAVSCROLL.replace(s) != s {
        InvalidateRect(hwnd, ptr::null(), 0);
    }
}

/// Where the scrolled part ends and Settings begins.
fn nav_bottom() -> i32 {
    let mut cr: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(NAVWND.get() as HWND, &mut cr) };
    cr.bottom - sc(NAV_END)
}

fn rail_hit(y: i32) -> i32 {
    if (sc(12)..sc(52)).contains(&y) {
        RAIL
    } else if y >= nav_bottom() {
        GEAR
    } else {
        nav_hit(y).map_or(-1, |i| i as i32)
    }
}

/// The name of what the pointer is on, shown beside the rail while it is closed.
fn rail_name(k: i32) -> String {
    match k {
        RAIL if rail_wide() => {
            t!("Свернуть", "Collapse", pt: "Recolher", es: "Contraer", de: "Einklappen", fr: "Réduire").into()
        }
        RAIL => t!("Развернуть", "Expand", pt: "Expandir", es: "Expandir", de: "Ausklappen", fr: "Développer").into(),
        GEAR => {
            t!("Параметры", "Settings", pt: "Configurações", es: "Configuración", de: "Einstellungen", fr: "Paramètres")
                .into()
        }
        k => NAV.with_borrow(|n| n.get(k as usize).map_or(String::new(), |i| i.title.clone())),
    }
}

/// The hint of what the pointer is on: a drive's name and how much of it is taken; of the rest only the name, and only
/// while the rail is closed (open, it is written there).
fn rail_hint(k: i32) -> String {
    let cap = NAV.with_borrow(|n| usize::try_from(k).ok().and_then(|k| n.get(k)).and_then(|i| i.cap));
    match cap {
        Some((free, total)) => format!("{}\r\n{}", rail_name(k), taken(free, total)),
        None if rail_wide() => String::new(),
        None => rail_name(k),
    }
}

fn taken(free: u64, total: u64) -> String {
    let used = total.saturating_sub(free);
    let part = (used as f64 * 100.0 / total.max(1) as f64).round() as u32;
    let (used, total, free) = (size_text(used), size_text(total), size_text(free));
    tf!("Занято {used} из {total} ({part}%)\r\nСвободно {free}", "{used} of {total} used ({part}%)\r\n{free} free", pt: "{used} de {total} usados ({part}%)\r\n{free} livres", es: "{used} de {total} usados ({part}%)\r\n{free} libres", de: "{used} von {total} belegt ({part}%)\r\n{free} frei", fr: "{used} utilisés sur {total} ({part}%)\r\n{free} libres")
}

/// A drive's room as it is now (the rail's own numbers are from when the window opened). Asked on a thread of its own: a
/// disk that sleeps takes seconds to answer.
fn ask_room(h: HWND, k: i32) {
    let at = NAV.with_borrow(|n| {
        usize::try_from(k).ok().and_then(|k| n.get(k)).filter(|i| i.cap.is_some()).map(|i| i.path.clone())
    });
    let Some(path) = at else { return };
    let h = h as isize;
    std::thread::spawn(move || unsafe {
        let (mut free, mut total) = (0u64, 0u64);
        let root = w(&path.to_string_lossy());
        let ok = windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            root.as_ptr(),
            &mut free,
            &mut total,
            ptr::null_mut(),
        );
        if ok != 0 && total > 0 {
            *ROOM.lock().unwrap() = Some((path, free, total));
            PostMessageW(h as HWND, WM_ROOM, 0, 0);
        }
    });
}

static ROOM: std::sync::Mutex<Option<(PathBuf, u64, u64)>> = std::sync::Mutex::new(None);
const WM_ROOM: u32 = WM_APP + 77; // ROOM holds an answer

/// Item under y (None over headings or empty space).
fn nav_hit(y: i32) -> Option<usize> {
    if y < sc(NAV_TOP) || y >= nav_bottom() {
        return None;
    }
    let mut top = sc(NAV_TOP) - NAVSCROLL.get();
    NAV.with_borrow(|n| {
        for (i, it) in n.iter().enumerate() {
            let hgt = nav_h(it);
            if y >= top && y < top + hgt {
                return (!it.path.as_os_str().is_empty()).then_some(i);
            }
            top += hgt;
        }
        None
    })
}

unsafe fn paint_nav(hwnd: HWND) {
    nav_scroll(hwnd, 0); // the window grew or a drive left: back inside the list
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let wdc = BeginPaint(hwnd, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    BUSY.set(false);
    let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cr.right.max(1), cr.bottom.max(1)));
    let old = SelectObject(dc, bmp);
    let pal = winrust_common::style::bar_pal(); // the rail goes with the taskbar
    let bg = CreateSolidBrush(pal.bg);
    FillRect(dc, &cr, bg);
    DeleteObject(bg);
    winrust_common::style::backdrop(dc, cr, sc(100) as f32 / 100.0);
    SetBkMode(dc, TRANSPARENT as i32);
    let (f_txt, f_glyph, f_small) = (
        font(15, 400, ui_face()) as HFONT,
        font(18, 400, winrust_common::style::icon_face()) as HFONT,
        font(14, 600, ui_face()) as HFONT,
    );
    let of = SelectObject(dc, f_txt);
    // the place the tab is exactly at; inside any other folder nothing is marked
    let cur = ST.with(|c| c.try_borrow().ok().filter(|_| !searching()).map(|s| s.dir.clone())).unwrap_or_default();
    let hot = NAVHOT.get();
    let named = ((cr.right - sc(NAV_SLIM)) as f32 / sc(NAV_W - NAV_SLIM) as f32).clamp(0.0, 1.0); // the names come in with the width
    let on_mark = winrust_common::style::on_accent();
    // one button: its icon never moves, the name shows beside it
    let button = |k: i32, r: RECT, glyph: &str, title: &str, marked: f32| {
        let (th, p) = (hv(5000 + k, hot == k), press_t(5000 + k));
        let under = mix(mix(pal.bg, pal.hover, th), pal.active, p);
        if marked < 0.5 && under != pal.bg {
            fill(dc, r, under, sc(12));
        }
        let ink = mix(pal.text, on_mark, (marked * 8.0).round() / 8.0); // in steps: each colour is a picture of its own
        SelectObject(dc, f_glyph);
        text(dc, glyph, rc(sc(10), r.top, sc(54), r.top + sc(40)), ink, DT_CENTER);
        if named > 0.05 {
            // as wide as in the open rail at any width: the opening edge uncovers the name
            SelectObject(dc, f_txt);
            faded(dc, title, rc(sc(56), r.top, sc(NAV_W - 16), r.top + sc(40)), ink, DT_LEFT, named);
        }
    };
    let (top, end) = (sc(NAV_TOP), cr.bottom - sc(NAV_END));
    IntersectClipRect(dc, 0, top, cr.right, end);
    NAV.with_borrow(|n| {
        let here = n.iter().position(|it| !it.path.as_os_str().is_empty() && pins::same_path(&it.path, &cur));
        let y_of = |i: usize| n[..i].iter().map(nav_h).sum::<i32>();
        // the current place's square slides there
        let (mut from, mut to, mut t0) = MARK.get();
        let at = |from: f32, to: f32, t0: u64| from + (to - from) * ease(motion::progress(t0, 0.0, motion::MEDIUM));
        let want = here.map_or(-1.0, |i| y_of(i) as f32);
        if want != to {
            (from, to, t0) = if to < 0.0 || want < 0.0 { (want, want, 0) } else { (at(from, to, t0), want, now()) };
        }
        MARK.set((from, to, t0));
        let mark = at(from, to, t0);
        if mark != to {
            BUSY.set(true);
        }
        if let Some(i) = here {
            let y = top - NAVSCROLL.get() + mark.round() as i32;
            fill(dc, rc(sc(10), y, cr.right - sc(10), y + nav_h(&n[i]) - sc(4)), pal.accent, sc(12));
        }
        let mut y = top - NAVSCROLL.get();
        for (i, it) in n.iter().enumerate() {
            let hgt = nav_h(it);
            if it.path.as_os_str().is_empty() {
                if i > 0 {
                    fill(dc, rc(sc(18), y + sc(6), cr.right - sc(18), y + sc(7)), pal.line, 0);
                }
                y += hgt;
                continue;
            }
            let r = rc(sc(10), y, cr.right - sc(10), y + hgt - sc(4));
            let marked =
                if here == Some(i) { (1.0 - (mark - to).abs() / sc(NAV_ROW) as f32).clamp(0.0, 1.0) } else { 0.0 };
            let letter = it.cap.is_some() && named < 0.5; // closed: the letter tells the drives apart
            button(i as i32, r, if letter { "" } else { it.glyph }, &it.title, marked);
            if let Some((free, total)) = it.cap {
                // how full the drive is: red once it is more than 90 % full
                let used = 1.0 - free as f32 / total as f32;
                let bar =
                    rc(mix_i(sc(18), sc(56), named), y + sc(42), mix_i(sc(46), cr.right - sc(24), named), y + sc(46));
                let (track, ink) = if marked > 0.5 {
                    (mix(pal.accent, on_mark, 0.25), on_mark)
                } else {
                    (
                        winrust_common::style::tok().track,
                        if used > 0.9 { winrust_common::style::bad() } else { pal.accent },
                    )
                };
                fill(dc, bar, track, sc(4));
                fill(
                    dc,
                    rc(
                        bar.left,
                        bar.top,
                        bar.left + (((bar.right - bar.left) as f32 * used) as i32).max(sc(4)),
                        bar.bottom,
                    ),
                    ink,
                    sc(4),
                );
                if letter {
                    SelectObject(dc, f_small);
                    text(
                        dc,
                        it.path.to_string_lossy().trim_end_matches('\\'),
                        rc(sc(10), y, sc(54), y + sc(42)),
                        mix(pal.text, on_mark, (marked * 8.0).round() / 8.0),
                        DT_CENTER,
                    );
                }
            }
            y += hgt;
        }
    });
    SelectClipRgn(dc, ptr::null_mut());
    button(RAIL, rc(sc(10), sc(12), cr.right - sc(10), sc(52)), "\u{E90C}", &rail_name(RAIL), 0.0);
    button(GEAR, rc(sc(10), end + sc(4), cr.right - sc(10), end + sc(44)), "\u{E713}", &rail_name(GEAR), 0.0);
    BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
    SelectObject(dc, of);
    for f in [f_txt, f_glyph, f_small] {
        DeleteObject(f);
    }
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    if BUSY.get() {
        motion::frame(hwnd, 4);
    }
    EndPaint(hwnd, &ps);
}

fn mix_i(a: i32, b: i32, t: f32) -> i32 {
    a + ((b - a) as f32 * t).round() as i32
}

/// The rail's hint: Windows' own tooltip, following what the pointer is on. `moved`: the pointer came to another row; else
/// only the words change.
unsafe fn tip(h: HWND, k: i32, moved: bool) {
    let mut ti: TTTOOLINFOW = std::mem::zeroed();
    ti.cbSize = size_of::<TTTOOLINFOW>() as u32;
    ti.uFlags = TTF_SUBCLASS | TTF_IDISHWND;
    ti.hwnd = h;
    ti.uId = h as usize;
    if TIP.get() == 0 {
        let t = CreateWindowExW(
            WS_EX_TOPMOST,
            w("tooltips_class32").as_ptr(),
            ptr::null(),
            WS_POPUP | TTS_NOPREFIX | TTS_ALWAYSTIP,
            0,
            0,
            0,
            0,
            h,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null(),
        );
        SetWindowTheme(
            t,
            w(if winrust_common::style::style().light() { "Explorer" } else { "DarkMode_Explorer" }).as_ptr(),
            ptr::null(),
        );
        let mut none = w("");
        ti.lpszText = none.as_mut_ptr();
        SendMessageW(t, TTM_ADDTOOLW, 0, &ti as *const _ as isize);
        SendMessageW(t, TTM_SETMAXTIPWIDTH, 0, sc(400) as isize); // more than one line
        TIP.set(t as isize);
    }
    let mut s = w(&if k < 0 { String::new() } else { rail_hint(k) });
    ti.lpszText = s.as_mut_ptr();
    if moved {
        SendMessageW(TIP.get() as HWND, TTM_POP, 0, 0);
    }
    SendMessageW(TIP.get() as HWND, TTM_UPDATETIPTEXTW, 0, &ti as *const _ as isize);
}

pub unsafe extern "system" fn nav_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _top = panes::leave();
    let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
    match m {
        WM_NCHITTEST => return winrust_common::frame::child_hit(h, lp, sc(CAP_H), |_, y| rail_hit(y) < 0),
        WM_PAINT => paint_nav(h),
        WM_ERASEBKGND => return 1,
        WM_TIMER if wp == 4 => {
            InvalidateRect(h, ptr::null(), 0);
        }
        WM_TIMER if wp == 6 => rail_step(GetParent(h)),
        WM_MOUSEMOVE => {
            let k = rail_hit(y);
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tme);
            if NAVHOT.replace(k) != k {
                tip(h, k, true);
                ask_room(h, k);
                InvalidateRect(h, ptr::null(), 0);
            }
        }
        WM_MOUSELEAVE => {
            NAVHOT.set(-1);
            InvalidateRect(h, ptr::null(), 0);
        }
        WM_ROOM => {
            let Some((path, free, total)) = ROOM.lock().unwrap().take() else { return 0 };
            NAV.with_borrow_mut(|n| {
                n.iter_mut().filter(|i| i.cap.is_some() && i.path == path).for_each(|i| i.cap = Some((free, total)))
            });
            tip(h, NAVHOT.get(), false);
            InvalidateRect(h, ptr::null(), 0);
        }
        // one wheel notch (120) = two rows
        WM_MOUSEWHEEL => nav_scroll(h, -i32::from((wp >> 16) as u16 as i16) * sc(NAV_ROW * 2) / 120),
        WM_RBUTTONUP => {
            if let Some((i, path)) = nav_at(y).filter(|(_, p)| p.as_os_str() != MAPDRIVE) {
                let mut at = POINT { x: (lp & 0xFFFF) as i16 as i32, y };
                ClientToScreen(h, &mut at);
                if nav_is_recent(i) {
                    crate::recent_menu(GetParent(h), path, at);
                    return 0;
                }
                crate::nav_menu(GetParent(h), path, (FIRST_PIN..FIRST_PIN + PIN_COUNT.get()).contains(&i), at);
            }
        }
        WM_LBUTTONDOWN => {
            let k = rail_hit(y);
            if k == RAIL || k == GEAR {
                PRESS.set((5000 + k, now()));
                if k == RAIL {
                    toggle_rail(GetParent(h));
                } else {
                    crate::commands::post(GetParent(h), Command::Settings);
                }
            } else if let Some(i) = nav_hit(y) {
                PRESS.set((5000 + i as i32, now()));
                InvalidateRect(h, ptr::null(), 0);
                PostMessageW(GetParent(h), WM_UI, RAIL_GO, i as isize);
            }
        }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    0
}

#[cfg(test)]
mod nav_tests {
    #[test]
    fn folder_glyph_keeps_a_full_icon_cell_when_the_image_list_is_unavailable() {
        let minimum = super::sc(16);
        assert_eq!(super::icon_cell_size(0, 0), (minimum, minimum));
        assert_eq!(super::icon_cell_size(minimum * 2, minimum * 2), (minimum * 2, minimum * 2));
    }
    #[test]
    fn this_pc_includes_known_folders_after_drives() {
        use super::*;
        KNOWN_FOLDERS.with(|cell| {
            assert!(
                cell.set(vec![pins::KnownFolder {
                    path: PathBuf::from(r"C:\Users\Test\Downloads"),
                    label: "Downloads",
                    glyph: "\u{E896}",
                }])
                .is_ok()
            );
        });
        DRIVES.set(vec![Drive {
            root: r"C:\".into(),
            title: "Disco (C:)".into(),
            kind: "Disk",
            cap: Some((20, 100)),
            icon: SIID_DRIVEFIXED,
        }]);
        let rows = drive_rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, r"C:\");
        assert_eq!(rows[1].name, r"C:\Users\Test\Downloads");
        assert_eq!(drive_text(&rows[1].name, 0), "Downloads");
        assert_eq!(drive_capacity(&rows[1].name), None);
        assert_eq!(pc_folder(&rows[1].name).unwrap().1, "\u{E896}");
    }
    #[test]
    fn a_drive_tells_how_much_is_taken() {
        let s = super::taken(120 << 30, 480 << 30);
        assert!(
            s.contains("360.00 GB") && s.contains("480.00 GB") && s.contains("(75%)") && s.contains("120.00 GB"),
            "{s}"
        );
        assert!(super::taken(5, 0).contains("(0%)")); // no division by nothing
    }
    #[test]
    fn pane_scroll_stays_inside_the_list() {
        use super::nav_clamp;
        assert_eq!(nav_clamp(0, -50, 900, 400), 0);
        assert_eq!(nav_clamp(0, 50, 900, 400), 50);
        assert_eq!(nav_clamp(480, 50, 900, 400), 500);
        assert_eq!(nav_clamp(500, 0, 300, 400), 0); // everything fits
    }
}
