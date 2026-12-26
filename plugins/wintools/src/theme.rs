//! Paints every window in the style picked in the bar's menu (common::style), live. One subclass per top-level window draws
//! the title, the menu row, the fields, buttons, lists and trees, so the tools themselves know nothing about colours.
//! Message boxes and file dialogs are Windows' own and stay so.
use crate::{anim, draw, gui::*};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*},
    UI::Shell::{DefSubclassProc, SetWindowSubclass},
};
use winrust_common::{
    frame,
    style::{self, pal, tok},
};

pub type ItemPainter = fn(HDC, RECT, usize, &str, bool); // where, row, its text, picked
pub type Painter = fn(HWND, HDC, RECT);

/// A raised ground behind a control: a field's, or the one all segments share.
struct Surface {
    key: isize, // the edit, or the first segment
    at: RECT,
    glyph: &'static str,
    edit: bool,
}

#[derive(Default)]
struct Window {
    paint: Option<Painter>,
    surfaces: Vec<Surface>,
}

thread_local! {
    static BRUSHES: RefCell<HashMap<u32, isize>> = RefCell::default();
    static FONT: Cell<isize> = const { Cell::new(0) };
    static MENU: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) }; // labels of the owner-drawn menu items
    static WINDOWS: RefCell<HashMap<isize, Window>> = RefCell::default();
    static COLUMNS: RefCell<HashMap<isize, Vec<Look>>> = RefCell::default();
    static TREES: RefCell<HashMap<isize, fn(isize) -> &'static str>> = RefCell::default();
    static ITEMS: RefCell<HashMap<isize, ItemPainter>> = RefCell::default();
}

/// The height of the title strip, 96-dpi px.
pub const HEAD: i32 = 44;
/// The height of the line of facts at the bottom.
pub const STATUS: i32 = 34;

/// The interface font of the current style.
pub fn ui_font() -> HFONT {
    FONT.with(|f| {
        if f.get() == 0 {
            f.set(font(style::ui_face(), 14, 400) as isize);
        }
        f.get() as HFONT
    })
}

/// One brush per colour, kept: menus hold on to the handle, and a style brings only a handful.
fn brush(colour: u32) -> HBRUSH {
    BRUSHES
        .with_borrow_mut(|m| *m.entry(colour).or_insert_with(|| unsafe { CreateSolidBrush(colour) } as isize) as HBRUSH)
}

/// Popup menus get the window colour behind their items.
pub fn menu_bg(m: HMENU) {
    let mut mi: MENUINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = size_of::<MENUINFO>() as u32;
    mi.fMask = MIM_BACKGROUND | MIM_APPLYTOSUBMENUS;
    mi.hbrBack = brush(tok().menu);
    unsafe { SetMenuInfo(m, &mi) };
}

fn flag(h: HWND, name: &str) -> usize {
    unsafe { GetPropW(h, w(name).as_ptr()) as usize }
}

fn set_flag(h: HWND, name: &str, v: usize) {
    unsafe { SetPropW(h, w(name).as_ptr(), v as HANDLE) };
}

fn class_of(h: HWND) -> String {
    let mut name = [0u16; 64];
    unsafe { GetClassNameW(h, name.as_mut_ptr(), 64) };
    from_w(&name).to_ascii_lowercase()
}

/// Call once the controls exist.
pub fn attach(main: HWND) {
    hook(main);
    apply(main);
}

pub fn hook(main: HWND) {
    unsafe { SetWindowSubclass(main, Some(window_proc), 1, 0) };
}

/// The window draws its own title and caption buttons (common::frame).
pub fn own_frame(h: HWND) {
    hook(h);
    set_flag(h, "wr-frame", 1);
    set_flag(h, "wr-paint", 1);
    unsafe { frame::init(h) };
}

/// The window is painted here, `paint` adding its own part over the background.
pub fn own_paint(h: HWND, paint: Painter) {
    hook(h);
    set_flag(h, "wr-paint", 1);
    WINDOWS.with_borrow_mut(|m| m.entry(h as isize).or_default().paint = Some(paint));
}

/// What floats over a window: raised, with a border, its buttons' messages passed on to the parent.
pub fn floating(parent: HWND) -> HWND {
    let h = ctl(parent, "STATIC", "", WS_CLIPCHILDREN | WS_CLIPSIBLINGS, 0, 0);
    hook(h);
    set_flag(h, "wr-paint", 1);
    set_flag(h, "wr-float", 1);
    h
}

/// No title while the window fills the screen.
pub fn full_screen(h: HWND, on: bool) {
    set_flag(h, "wr-full", on as usize);
}

/// Where the content starts.
pub fn head(h: HWND) -> i32 {
    if framed(h) { px(HEAD) } else { 0 }
}

fn framed(h: HWND) -> bool {
    flag(h, "wr-frame") != 0 && flag(h, "wr-full") == 0
}

pub fn redraw_head(h: HWND) {
    let r = RECT { left: 0, top: 0, right: client(h).0, bottom: px(HEAD) };
    unsafe { InvalidateRect(h, &r, 0) };
}

pub fn make_field(parent: HWND, e: HWND, glyph: &'static str) {
    unsafe { SetWindowSubclass(e, Some(field_proc), 3, 0) };
    surface(parent, e, glyph, true);
}

pub fn make_surface(parent: HWND, key: HWND) {
    surface(parent, key, "", false);
}

fn surface(parent: HWND, key: HWND, glyph: &'static str, edit: bool) {
    WINDOWS.with_borrow_mut(|m| {
        let s = Surface { key: key as isize, at: unsafe { std::mem::zeroed() }, glyph, edit };
        m.entry(parent as isize).or_default().surfaces.push(s);
    });
}

/// Moves a surface; returns where a field's text starts in it.
pub fn set_surface(key: HWND, to: RECT) -> i32 {
    let parent = unsafe { GetParent(key) };
    let was = WINDOWS.with_borrow_mut(|m| {
        let s = m.get_mut(&(parent as isize))?.surfaces.iter_mut().find(|s| s.key == key as isize)?;
        Some((std::mem::replace(&mut s.at, to), s.glyph.is_empty()))
    });
    let Some((old, bare)) = was else { return px(12) };
    unsafe {
        InvalidateRect(parent, &old, 0);
        InvalidateRect(parent, &to, 0);
    }
    if bare { px(12) } else { px(37) }
}

/// The button opens `m`; the focus goes back to where it was, as with a menu bar.
pub fn make_menu(b: HWND, m: HMENU) {
    set_flag(b, "wr-menu", m as usize);
    unsafe { SetWindowSubclass(b, Some(menu_proc), 7, 0) };
}

unsafe extern "system" fn menu_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    if msg == WM_SETFOCUS && wp as HWND != h {
        set_flag(h, "wr-back", wp);
    }
    unsafe { DefSubclassProc(h, msg, wp, lp) }
}

pub fn make_combo(c: HWND) {
    unsafe { SetWindowSubclass(c, Some(combo_proc), 4, 0) };
}

pub fn item_painter(l: HWND, paint: ItemPainter) {
    ITEMS.with_borrow_mut(|m| m.insert(l as isize, paint));
}

pub fn make_list(h: HWND, cols: Vec<Look>) {
    COLUMNS.with_borrow_mut(|m| m.insert(h as isize, cols));
    unsafe {
        // an empty picture is what sets the height of a row
        let tall = ImageList_Create(1, px(36), ILC_COLOR32, 0, 1);
        send(h, LVM_SETIMAGELIST, LVSIL_SMALL as usize, tall);
        SetWindowSubclass(h, Some(list_proc), 2, 0);
        SetWindowSubclass(send(h, LVM_GETHEADER, 0, 0) as HWND, Some(header_proc), 5, 0);
    }
}

pub fn make_tree(h: HWND, glyph: fn(isize) -> &'static str) {
    TREES.with_borrow_mut(|m| m.insert(h as isize, glyph));
    unsafe {
        // an empty picture leaves the room of the icon drawn here, so Windows counts it when it scrolls and hit-tests
        let wide = ImageList_Create(px(24), px(16), ILC_COLOR32, 0, 1);
        send(h, TVM_SETIMAGELIST, TVSIL_NORMAL as usize, wide);
    }
    send(h, TVM_SETITEMHEIGHT, px(32) as usize, 0);
    send(h, TVM_SETINDENT, px(20) as usize, 0);
    send(h, TVM_SETEXTENDEDSTYLE, TVS_EX_DOUBLEBUFFER as usize, TVS_EX_DOUBLEBUFFER as isize);
    unsafe { SetWindowSubclass(h, Some(tree_proc), 1, 0) };
}

/// The arrow is drawn beside the picture, not where Windows keeps its [+]: a click on ours goes to the place of theirs.
unsafe extern "system" fn tree_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    let mut lp = lp;
    if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONDBLCLK {
        let (x, y) = draw::point(lp);
        let hit = |x: i32| {
            let mut t: TVHITTESTINFO = unsafe { std::mem::zeroed() };
            t.pt = POINT { x, y };
            send(h, TVM_HITTEST, 0, &mut t as *mut _ as isize);
            (t.hItem, t.flags & TVHT_ONITEMBUTTON != 0)
        };
        let (item, _) = hit(x);
        let mut name = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        unsafe { *(&mut name as *mut RECT).cast::<isize>() = item };
        if item != 0 && send(h, TVM_GETITEMRECT, 1, &mut name as *mut _ as isize) != 0 {
            let arrow = name.left - px(24 + 22)..name.left - px(24);
            let theirs = (0..name.left).rev().find(|&x| hit(x).1);
            match theirs {
                Some(to) if arrow.contains(&x) => lp = ((y as isize) << 16) | (to as isize & 0xffff),
                // and the rest of the row only selects
                Some(_) if hit(x).1 => lp = ((y as isize) << 16) | (name.left as isize + 1),
                _ => {}
            }
        }
    }
    unsafe { DefSubclassProc(h, msg, wp, lp) }
}

pub fn add_menu_label(s: &str) -> usize {
    MENU.with_borrow_mut(|m| {
        m.push(s.to_string());
        m.len() - 1
    })
}

/// RichEdit takes its colours through messages of its own.
pub fn colour(edit: HWND) {
    use crate::richedit::*;
    let p = pal();
    send(edit, EM_SETBKGNDCOLOR, 0, p.bg as isize);
    let mut f: CHARFORMATW = unsafe { std::mem::zeroed() };
    f.cbSize = size_of::<CHARFORMATW>() as u32;
    f.dwMask = CFM_COLOR;
    f.crTextColor = p.text;
    let dirty = send(edit, EM_GETMODIFY, 0, 0);
    for scope in [SCF_DEFAULT, SCF_ALL] {
        send(edit, EM_SETCHARFORMAT, scope as usize, &f as *const _ as isize);
    }
    send(edit, EM_SETMODIFY, dirty as usize, 0);
}

unsafe extern "system" fn style_child(h: HWND, _: LPARAM) -> i32 {
    let p = pal();
    let class = class_of(h);
    let theme = match (class.as_str(), style::style().light()) {
        // one with a scroll bar takes the theme that has a dark one
        ("edit", false) if unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32 & WS_VSCROLL == 0 => "DarkMode_CFD",
        (_, false) => "DarkMode_Explorer",
        _ => "Explorer",
    };
    let set = |h: HWND| unsafe { SetWindowTheme(h, w(theme).as_ptr(), null()) };
    set(h);
    match class.as_str() {
        "richedit50w" => colour(h),
        "combobox" => {
            let mut i: COMBOBOXINFO = unsafe { std::mem::zeroed() };
            i.cbSize = size_of::<COMBOBOXINFO>() as u32;
            if unsafe { GetComboBoxInfo(h, &mut i) } != 0 {
                set(i.hwndList);
            }
        }
        "syslistview32" => {
            send(h, LVM_SETBKCOLOR, 0, p.bg as isize);
            send(h, LVM_SETTEXTBKCOLOR, 0, p.bg as isize);
            send(h, LVM_SETTEXTCOLOR, 0, p.text as isize);
        }
        "systreeview32" => {
            send(h, TVM_SETBKCOLOR, 0, p.bg as isize);
            send(h, TVM_SETTEXTCOLOR, 0, p.text as isize);
        }
        _ => {}
    }
    1
}

struct Fonts {
    old: isize,
    new: isize,
}

unsafe extern "system" fn swap_font(h: HWND, lp: LPARAM) -> i32 {
    let f = unsafe { &*(lp as *const Fonts) };
    if send(h, WM_GETFONT, 0, 0) == f.old {
        send(h, WM_SETFONT, f.new as usize, 1);
    }
    1
}

/// (Re)colours the window, its title bar and controls.
fn apply(main: HWND) {
    let p = pal();
    let dark = !style::style().light() as i32;
    unsafe {
        // 20 dark title bar, 34 border, 35 caption colour, 36 caption text (the last three are Windows 11 only, ignored elsewhere)
        for (attr, value) in [(20, dark as u32), (34, p.line), (35, p.bg), (36, p.text)] {
            DwmSetWindowAttribute(main, attr, (&value as *const u32).cast(), 4);
        }
        EnumChildWindows(main, Some(style_child), 0);
        RedrawWindow(main, null(), null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_FRAME);
    }
}

fn restyle(main: HWND) {
    style::reload();
    let old = FONT.get();
    if old != 0 {
        FONT.set(0);
        let f = Fonts { old, new: ui_font() as isize };
        unsafe {
            EnumChildWindows(main, Some(swap_font), &f as *const Fonts as isize);
            DeleteObject(old as HFONT);
        }
    }
    apply(main);
}

fn draw_menu(d: &DRAWITEMSTRUCT) {
    let p = pal();
    let back = tok().menu;
    let text = MENU.with_borrow(|m| m.get(d.itemData).cloned()).unwrap_or_default();
    draw::fill(d.hDC, &d.rcItem, back);
    if text.is_empty() {
        let mid = (d.rcItem.top + d.rcItem.bottom) / 2;
        return draw::line(d.hDC, d.rcItem.left + px(8), d.rcItem.right - px(8), mid);
    }
    if d.itemState & (ODS_SELECTED | ODS_HOTLIGHT) != 0 {
        let r = RECT { left: d.rcItem.left + px(4), right: d.rcItem.right - px(4), ..d.rcItem };
        draw::round(d.hDC, &r, draw::corner(6), p.active, None);
    }
    let (name, key) = text.split_once('\t').unwrap_or((&text, ""));
    let r = RECT { left: d.rcItem.left + px(16), right: d.rcItem.right - px(16), ..d.rcItem };
    let f = draw::ui(14, 400);
    draw::text(d.hDC, name, r, p.text, &f, DT_LEFT | draw::ONE);
    draw::text(d.hDC, key, r, p.dim, &f, DT_RIGHT | draw::ONE);
}

fn measure_menu(m: &mut MEASUREITEMSTRUCT) {
    let text = MENU.with_borrow(|v| v.get(m.itemData).cloned()).unwrap_or_default();
    m.itemWidth = (text_width(&text.replace('\t', "        "), 14, 400) + px(24)) as u32;
    m.itemHeight = px(if text.is_empty() { 9 } else { 32 }) as u32;
}

/// A label's icon (its first letter when that is one of the icon font) and its text.
pub fn split_icon(s: &str) -> (&str, &str) {
    let n = s.chars().next().filter(|c| ('\u{E000}'..'\u{F8FF}').contains(c)).map_or(0, char::len_utf8);
    s.split_at(n)
}

/// Push buttons are drawn whole.
fn draw_button(c: &NMCUSTOMDRAW) -> LRESULT {
    if c.dwDrawStage != CDDS_PREPAINT {
        return CDRF_DODEFAULT as LRESULT;
    }
    let (p, t) = (pal(), tok());
    let h = c.hdr.hwndFrom;
    let kind = flag(h, "wr-kind");
    let pressed = c.uItemState & CDIS_SELECTED != 0;
    let off = c.uItemState & CDIS_DISABLED != 0;
    let level = if off { 0.0 } else { anim::hover(h, c.uItemState & CDIS_HOT != 0) };
    let active = flag(h, "wr-active") != 0;
    let mix = anim::mix;
    let raised = kind == KIND_SEG || flag(unsafe { GetParent(h) }, "wr-float") != 0;
    let base = match raised {
        _ if flag(h, "wr-card") != 0 => draw::card(),
        true => p.hover,
        false => p.bg,
    };
    let up = if raised { p.active } else { p.hover };
    let (back, ink) = match kind {
        KIND_ACCENT => (if pressed { t.accent_press } else { mix(p.accent, t.accent_hover, level) }, t.on_accent),
        KIND_FLAT => (if pressed { p.active } else { mix(base, up, level) }, p.text),
        KIND_SEG | KIND_TAB if active => (p.active, p.text),
        KIND_SEG | KIND_TAB => (mix(base, p.active, level * 0.6), mix(p.dim, p.text, level)),
        KIND_OP => (if pressed { p.line } else { mix(p.active, p.line, level) }, p.text),
        _ => (
            if pressed { p.active } else { mix(up, if raised { p.line } else { p.active }, level) },
            if kind == KIND_BAD { t.bad } else { p.text },
        ),
    };
    let ink = if off { mix(base, p.dim, 0.6) } else { ink };
    draw::buffered(c.hdc, c.rc, |dc, r| {
        draw::fill(dc, &r, base);
        if back != base {
            draw::round(dc, &r, draw::corner(if kind == KIND_SEG { 6 } else { 8 }), back, None);
        }
        // only for who walks with the keyboard, and never on a tab
        if c.uItemState & CDIS_FOCUS != 0 && c.uItemState & CDIS_SHOWKEYBOARDCUES != 0 && kind != KIND_TAB {
            draw::round(dc, &r, draw::corner(8), back, Some(if kind == KIND_ACCENT { p.text } else { p.accent }));
        }
        let weight = if kind == KIND_ACCENT || active { 600 } else { 400 };
        let caption = text(h);
        let (icon, name) = split_icon(&caption);
        if kind == KIND_TAB {
            let dirty = flag(h, "wr-dirty") != 0;
            let name_at = RECT { left: r.left + px(14), right: r.right - px(30), ..r };
            draw::text(dc, name, name_at, ink, &draw::ui(14, weight), DT_LEFT | draw::ONE | DT_END_ELLIPSIS);
            let end = RECT { left: r.right - px(30), right: r.right - px(6), ..r };
            // not saved: a dot, which turns into the cross under the pointer
            if dirty && level < 0.5 {
                let (x, y) = ((end.left + end.right) / 2, (r.top + r.bottom) / 2);
                let dot = RECT { left: x - px(4), top: y - px(4), right: x - px(4) + px(8), bottom: y - px(4) + px(8) };
                draw::round(dc, &dot, px(8), t.badge, None);
            } else {
                draw::glyph(dc, "\u{E8BB}", end, p.dim, 9);
            }
            return;
        }
        let size = match kind {
            KIND_KEY => 20,
            KIND_OP => 17,
            KIND_ACCENT if name == "=" => 20,
            _ => 14,
        };
        let f = draw::ui(size, weight);
        if name.is_empty() {
            let size = if flag(h, "wr-big") != 0 { 20 } else { 16 };
            return draw::glyph(dc, icon, r, ink, size);
        }
        if icon.is_empty() {
            return draw::text(dc, name, r, ink, &f, DT_CENTER | draw::ONE | DT_END_ELLIPSIS);
        }
        let x = r.left + (r.right - r.left - draw::width(dc, name, &f) - px(26)) / 2;
        draw::glyph(dc, icon, RECT { left: x, right: x + px(18), ..r }, ink, 16);
        draw::text(dc, name, RECT { left: x + px(26), ..r }, ink, &f, DT_LEFT | draw::ONE);
    });
    CDRF_SKIPDEFAULT as LRESULT
}

/// The colour an icon of a `State` cell stands for.
fn state_ink(icon: &str) -> u32 {
    match icon {
        ERROR => tok().bad,
        WARNING => tok().warn,
        "" => pal().text,
        _ => pal().dim,
    }
}
pub const ERROR: &str = "\u{E783}";
pub const WARNING: &str = "\u{E7BA}";
pub const INFO: &str = "\u{E946}";

fn draw_row(c: &NMCUSTOMDRAW) -> LRESULT {
    match c.dwDrawStage {
        CDDS_PREPAINT => return (CDRF_NOTIFYITEMDRAW | CDRF_NOTIFYPOSTPAINT) as LRESULT,
        CDDS_ITEMPREPAINT => {}
        // Windows draws column lines under the last row
        CDDS_POSTPAINT => {
            let list = c.hdr.hwndFrom;
            let mut head: RECT = unsafe { std::mem::zeroed() };
            unsafe { GetClientRect(send(list, LVM_GETHEADER, 0, 0) as HWND, &mut head) };
            let mut last: RECT = unsafe { std::mem::zeroed() };
            let n = send(list, LVM_GETITEMCOUNT, 0, 0);
            if n > 0 {
                send(list, LVM_GETITEMRECT, n as usize - 1, &mut last as *mut _ as isize);
            }
            let (right, bottom) = client(list);
            let rest = RECT { left: 0, top: last.bottom.max(head.bottom), right, bottom };
            if rest.top < bottom {
                draw::fill(c.hdc, &rest, pal().bg);
            }
            return CDRF_DODEFAULT as LRESULT;
        }
        _ => return CDRF_DODEFAULT as LRESULT,
    }
    let p = pal();
    let (list, i) = (c.hdr.hwndFrom, c.dwItemSpec);
    let mut r: RECT = unsafe { std::mem::zeroed() }; // left = LVIR_BOUNDS
    send(list, LVM_GETITEMRECT, i, &mut r as *mut _ as isize);
    let on = send(list, LVM_GETITEMSTATE, i, LVIS_SELECTED as isize) != 0;
    draw::fill(c.hdc, &RECT { left: 0, right: r.right.max(client(list).0), ..r }, if on { p.active } else { p.bg });
    draw::line(c.hdc, 0, client(list).0, r.bottom - 1);
    let header = send(list, LVM_GETHEADER, 0, 0) as HWND;
    let looks = COLUMNS.with_borrow(|m| m.get(&(list as isize)).cloned()).unwrap_or_default();
    for (col, look) in looks.into_iter().enumerate() {
        let mut at: RECT = unsafe { std::mem::zeroed() };
        send(header, HDM_GETITEMRECT, col, &mut at as *mut _ as isize);
        let mut b = [0u16; 512];
        let mut it: LVITEMW = unsafe { std::mem::zeroed() };
        (it.iSubItem, it.pszText, it.cchTextMax) = (col as i32, b.as_mut_ptr(), b.len() as i32);
        send(list, LVM_GETITEMTEXTW, i, &mut it as *mut _ as isize);
        let s = from_w(&b);
        let (icon, name) = split_icon(&s);
        let mut cell = RECT { left: r.left + at.left + px(16), right: r.left + at.right - px(4), ..r };
        let ink = match look {
            Look::Dim => p.dim,
            Look::State => state_ink(icon),
            _ => p.text,
        };
        if !icon.is_empty() {
            draw::glyph(c.hdc, icon, RECT { right: cell.left + px(17), ..cell }, ink, 16);
            cell.left += px(25);
        }
        let f = if look == Look::Mono { draw::mono(14, 400) } else { draw::ui(14, 400) };
        draw::text(c.hdc, name, cell, ink, &f, DT_LEFT | draw::ONE | DT_END_ELLIPSIS);
    }
    CDRF_SKIPDEFAULT as LRESULT
}

fn draw_node(c: &NMTVCUSTOMDRAW) -> LRESULT {
    match c.nmcd.dwDrawStage {
        CDDS_PREPAINT => return CDRF_NOTIFYITEMDRAW as LRESULT,
        CDDS_ITEMPREPAINT => {}
        _ => return CDRF_DODEFAULT as LRESULT,
    }
    let p = pal();
    let (tree, dc, item) = (c.nmcd.hdr.hwndFrom, c.nmcd.hdc, c.nmcd.dwItemSpec);
    let mut b = [0u16; 260];
    let mut it: TVITEMW = unsafe { std::mem::zeroed() };
    it.mask = TVIF_TEXT | TVIF_CHILDREN | TVIF_STATE | TVIF_PARAM;
    (it.hItem, it.pszText, it.cchTextMax, it.stateMask) =
        (item as HTREEITEM, b.as_mut_ptr(), b.len() as i32, TVIS_EXPANDED | TVIS_SELECTED);
    send(tree, TVM_GETITEMW, 0, &mut it as *mut _ as isize);
    // TVM_GETITEMRECT takes the item in the rectangle it fills
    let mut name = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { *(&mut name as *mut RECT).cast::<usize>() = item };
    if send(tree, TVM_GETITEMRECT, 1, &mut name as *mut _ as isize) == 0 {
        return CDRF_SKIPDEFAULT as LRESULT;
    }
    let wide = client(tree).0;
    let row = RECT { left: 0, right: wide, ..name };
    draw::fill(dc, &row, p.bg);
    let on = it.state & TVIS_SELECTED != 0;
    if on {
        draw::round(dc, &row, draw::corner(6), p.active, None);
    }
    let x = name.left - px(24);
    if it.cChildren != 0 {
        let g = if it.state & TVIS_EXPANDED != 0 { "\u{E70D}" } else { "\u{E76C}" };
        draw::glyph(dc, g, RECT { left: x - px(20), right: x, ..row }, p.dim, 9);
    }
    let s = from_w(&b);
    let (icon, label) = split_icon(&s);
    let glyph = TREES.with_borrow(|m| m.get(&(tree as isize)).copied()).map_or("", |f| f(it.lParam));
    let (glyph, ink) = if icon.is_empty() { (glyph, if on { p.text } else { p.dim }) } else { (icon, state_ink(icon)) };
    draw::glyph(dc, glyph, RECT { left: x, right: x + px(18), ..row }, ink, 15);
    let f = draw::ui(14, if on { 600 } else { 400 });
    let at = RECT { left: x + px(25), right: wide - px(6), ..row };
    draw::text(dc, label, at, p.text, &f, DT_LEFT | draw::ONE | DT_END_ELLIPSIS);
    CDRF_SKIPDEFAULT as LRESULT
}

/// A row of a drop-down or a list box.
fn draw_item(d: &DRAWITEMSTRUCT) {
    if d.CtlType == ODT_COMBOBOX && d.itemState & ODS_COMBOBOXEDIT != 0 {
        return redraw(d.hwndItem); // the closed box paints itself
    }
    let p = pal();
    let (len, get) =
        if d.CtlType == ODT_COMBOBOX { (CB_GETLBTEXTLEN, CB_GETLBTEXT) } else { (LB_GETTEXTLEN, LB_GETTEXT) };
    let n = send(d.hwndItem, len, d.itemID as usize, 0);
    if n < 0 {
        return;
    }
    let mut b = vec![0u16; n as usize + 1];
    send(d.hwndItem, get, d.itemID as usize, b.as_mut_ptr() as isize);
    let s = from_w(&b);
    let on = d.itemState & ODS_SELECTED != 0;
    let paint = ITEMS.with_borrow(|m| m.get(&(d.hwndItem as isize)).copied());
    draw::buffered(d.hDC, d.rcItem, |dc, r| {
        if let Some(f) = paint {
            draw::fill(dc, &r, p.bg);
            return f(dc, r, d.itemID as usize, &s, on);
        }
        draw::fill(dc, &r, tok().menu);
        if on {
            draw::round(dc, &r, draw::corner(6), p.active, None);
        }
        let at = RECT { left: r.left + px(13), right: r.right - px(6), ..r };
        draw::text(dc, &s, at, p.text, &draw::ui(14, 400), DT_LEFT | draw::ONE | DT_END_ELLIPSIS);
    });
}

/// The line of facts at the bottom: one on the left, the others from the right.
pub fn status(dc: HDC, r: RECT, left: &str, right: &[&str]) {
    let p = pal();
    let s = RECT { top: r.bottom - px(STATUS), ..r };
    draw::line(dc, r.left, r.right, s.top);
    let f = draw::ui(14, 400);
    let mut x = s.right - px(16);
    for part in right.iter().rev() {
        let n = draw::width(dc, part, &f) + px(2);
        draw::text(dc, part, RECT { left: x - n, right: x, ..s }, p.dim, &f, DT_RIGHT | draw::ONE);
        x -= n + px(22);
    }
    let at = RECT { left: s.left + px(16), right: x, ..s };
    draw::text(dc, left, at, p.dim, &f, DT_LEFT | draw::ONE | DT_END_ELLIPSIS);
}

/// The picture of this tool in its own title.
fn title_glyph() -> &'static str {
    // by icon resource, 1..: main's TOOLS, Cine and the window that offers the tools
    const G: [&str; 10] = [
        "\u{E8A5}", "\u{E8EF}", "\u{E7B8}", "\u{E8FD}", "\u{E950}", "\u{EDA2}", "\u{E768}", "\u{EA8F}", "\u{E8B2}",
        "\u{E71D}",
    ];
    G[(ICON.load(std::sync::atomic::Ordering::Relaxed).max(1) - 1) % G.len()]
}

/// What lies under the controls: the window's own part and the raised grounds. `r`: the whole client area.
pub fn ground(h: HWND, dc: HDC, r: RECT) {
    let p = pal();
    let floats = flag(h, "wr-float") != 0;
    let app = WINDOWS.with_borrow(|m| m.get(&(h as isize)).and_then(|w| w.paint));
    draw::fill(dc, &r, p.bg);
    if floats {
        draw::round(dc, &r, draw::corner(12), p.hover, Some(p.line));
    }
    if let Some(f) = app {
        f(h, dc, r);
    }
    let focus = unsafe { GetFocus() } as isize;
    WINDOWS.with_borrow(|m| {
        for s in m.get(&(h as isize)).map_or(&[][..], |w| &w.surfaces) {
            if unsafe { GetWindowLongPtrW(s.key as HWND, GWL_STYLE) } as u32 & WS_VISIBLE == 0 {
                continue;
            }
            let edge = (s.edit && s.key == focus).then_some(p.accent);
            draw::round(dc, &s.at, draw::corner(8), if floats { p.active } else { p.hover }, edge);
            let at = RECT { left: s.at.left + px(12), right: s.at.left + px(30), ..s.at };
            draw::glyph(dc, s.glyph, at, p.dim, 15);
        }
    });
}

fn paint(h: HWND) {
    let own = framed(h);
    let mut busy = false;
    draw::paint(h, |dc, r| {
        let (p, t) = (pal(), tok());
        ground(h, dc, r);
        if own {
            let top = RECT { bottom: px(HEAD), ..r };
            draw::glyph(dc, title_glyph(), RECT { left: px(14), right: px(33), ..top }, t.badge, 17);
            if flag(h, "wr-untitled") == 0 {
                let at = RECT { left: px(43), right: r.right - px(3 * frame::BTN_W + 10), ..top };
                draw::text(dc, &text(h), at, p.text, &draw::ui(14, 600), DT_LEFT | draw::ONE | DT_END_ELLIPSIS);
            }
            busy = unsafe { frame::buttons(dc, h, r.right, px(HEAD), p.bg) };
        }
    });
    if busy {
        winrust_common::motion::frame(h, anim::CAPTION);
    }
}

/// On the list view: its header reports custom draw to the list, not to the main window.
unsafe extern "system" fn list_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    if msg == WM_NOTIFY && unsafe { (*(lp as *const NMHDR)).code } == NM_CUSTOMDRAW {
        let c = unsafe { &*(lp as *const NMCUSTOMDRAW) };
        let p = pal();
        match c.dwDrawStage {
            CDDS_PREPAINT => return (CDRF_NOTIFYITEMDRAW | CDRF_NOTIFYPOSTPAINT) as LRESULT,
            // the header paints its own background right of the last column: cover it afterwards
            CDDS_POSTPAINT => {
                let mut r: RECT = unsafe { std::mem::zeroed() };
                unsafe { GetClientRect(c.hdr.hwndFrom, &mut r) };
                for i in 0..send(c.hdr.hwndFrom, HDM_GETITEMCOUNT, 0, 0) {
                    let mut item: RECT = unsafe { std::mem::zeroed() };
                    send(c.hdr.hwndFrom, HDM_GETITEMRECT, i as usize, &mut item as *mut _ as isize);
                    r.left = r.left.max(item.right);
                }
                if r.left < r.right {
                    draw::fill(c.hdc, &r, p.bg);
                    draw::line(c.hdc, r.left, r.right, r.bottom - 1);
                }
            }
            CDDS_ITEMPREPAINT => {
                let mut b = [0u16; 128];
                let mut it: HDITEMW = unsafe { std::mem::zeroed() };
                it.mask = HDI_TEXT;
                it.pszText = b.as_mut_ptr();
                it.cchTextMax = 128;
                send(c.hdr.hwndFrom, HDM_GETITEMW, c.dwItemSpec, &mut it as *mut _ as isize);
                draw::fill(c.hdc, &c.rc, p.bg);
                draw::line(c.hdc, c.rc.left, c.rc.right, c.rc.bottom - 1);
                let at = RECT { left: c.rc.left + px(16), right: c.rc.right - px(4), ..c.rc };
                draw::text(c.hdc, &from_w(&b), at, p.dim, &draw::ui(14, 400), DT_LEFT | draw::ONE | DT_END_ELLIPSIS);
                return CDRF_SKIPDEFAULT as LRESULT;
            }
            _ => {}
        }
    }
    unsafe { DefSubclassProc(h, msg, wp, lp) }
}

/// The header is as tall as a row.
unsafe extern "system" fn header_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    let r = unsafe { DefSubclassProc(h, msg, wp, lp) };
    if msg == HDM_LAYOUT && lp != 0 {
        unsafe {
            let l = &*(lp as *const HDLAYOUT);
            if !l.prc.is_null() && !l.pwpos.is_null() {
                (*l.pwpos).cy = px(36);
                (*l.prc).top = (*l.pwpos).y + px(36);
            }
        }
    }
    r
}

/// Enter and Esc go to the window (they would only beep here).
unsafe extern "system" fn field_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    let parent = unsafe { GetParent(h) };
    let tell = |code: u32| unsafe {
        PostMessageW(parent, WM_COMMAND, (code as usize) << 16 | GetDlgCtrlID(h) as usize, h as isize)
    };
    match (msg, wp as u16) {
        (WM_KEYDOWN, VK_RETURN) => {
            tell(ENTER);
            0
        }
        (WM_KEYDOWN, VK_ESCAPE) => {
            tell(ESC);
            0
        }
        (WM_CHAR, 13 | 27 | 10) => 0,
        // the hint in our own ink: Windows' grey cannot be read on a dark ground
        (WM_PAINT, _) if unsafe { GetWindowTextLengthW(h) } == 0 => {
            let r = unsafe { DefSubclassProc(h, msg, wp, lp) };
            let mut b = [0u16; 128];
            send(h, EM_GETCUEBANNER, b.as_mut_ptr() as usize, b.len() as isize);
            let p = pal();
            unsafe {
                HideCaret(h);
                let dc = GetDC(h);
                let (cx, cy) = client(h);
                let mut at = RECT { left: 0, top: 0, right: cx, bottom: cy };
                draw::fill(dc, &at, if flag(parent, "wr-float") != 0 { p.active } else { p.hover });
                at.left = (send(h, EM_GETMARGINS, 0, 0) & 0xffff) as i32 + 1;
                draw::text(dc, &from_w(&b), at, p.dim, &draw::ui(14, 400), DT_LEFT | draw::ONE | DT_END_ELLIPSIS);
                ReleaseDC(h, dc);
                ShowCaret(h);
            }
            r
        }
        _ => {
            let r = unsafe { DefSubclassProc(h, msg, wp, lp) };
            if msg == WM_SETFOCUS || msg == WM_KILLFOCUS {
                let at = WINDOWS.with_borrow(|m| {
                    m.get(&(parent as isize))?.surfaces.iter().find(|s| s.key == h as isize).map(|s| s.at)
                });
                if let Some(at) = at {
                    unsafe { InvalidateRect(parent, &at, 0) };
                }
            }
            r
        }
    }
}

unsafe extern "system" fn combo_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            draw::paint(h, |dc, r| {
                let p = pal();
                draw::fill(dc, &r, p.bg);
                let edge = (unsafe { GetFocus() } == h).then_some(p.accent);
                draw::round(dc, &r, draw::corner(8), p.hover, edge);
                let at = RECT { left: px(13), right: r.right - px(30), ..r };
                draw::text(dc, &text(h), at, p.text, &draw::ui(14, 400), DT_LEFT | draw::ONE | DT_END_ELLIPSIS);
                draw::glyph(dc, "\u{E70D}", RECT { left: r.right - px(30), right: r.right - px(10), ..r }, p.dim, 10);
            });
            0
        }
        _ => {
            let r = unsafe { DefSubclassProc(h, msg, wp, lp) };
            if matches!(msg, WM_SETFOCUS | WM_KILLFOCUS | CB_SETCURSEL) {
                redraw(h);
            }
            r
        }
    }
}

unsafe extern "system" fn window_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    if msg == style::msg() {
        restyle(h);
        return 0;
    }
    unsafe {
        if framed(h)
            && let Some(r) = frame::proc(h, msg, wp, lp, px(HEAD), h)
        {
            return r;
        }
        match msg {
            WM_ERASEBKGND => {
                if flag(h, "wr-paint") == 0 {
                    let mut r: RECT = std::mem::zeroed();
                    GetClientRect(h, &mut r);
                    FillRect(wp as HDC, &r, brush(pal().bg));
                }
                return 1;
            }
            WM_PAINT if flag(h, "wr-paint") != 0 => {
                paint(h);
                return 0;
            }
            WM_SIZE if flag(h, "wr-paint") != 0 => {
                InvalidateRect(h, null(), 0);
            }
            WM_SETTEXT => {
                let r = DefSubclassProc(h, msg, wp, lp);
                redraw_head(h);
                return r;
            }
            // beside the text of a field is still the field
            WM_LBUTTONDOWN => {
                let at = draw::point(lp);
                let edit = WINDOWS.with_borrow(|m| {
                    let s = &m.get(&(h as isize))?.surfaces;
                    s.iter().find(|s| s.edit && draw::inside(&s.at, at)).map(|s| s.key as HWND)
                });
                if let Some(e) = edit.filter(|&e| IsWindowVisible(e) != 0) {
                    SetFocus(e);
                    return 0;
                }
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC | WM_CTLCOLORLISTBOX | WM_CTLCOLORBTN => {
                let p = pal();
                let on_field = WINDOWS
                    .with_borrow(|m| m.get(&(h as isize)).is_some_and(|w| w.surfaces.iter().any(|s| s.key == lp)));
                let back = match on_field {
                    true if flag(h, "wr-float") != 0 => p.active,
                    true => p.hover,
                    false => p.bg,
                };
                SetTextColor(wp as HDC, if flag(lp as HWND, "wr-dim") != 0 { p.dim } else { p.text });
                SetBkColor(wp as HDC, back);
                return brush(back) as LRESULT;
            }
            WM_MEASUREITEM if (*(lp as *const MEASUREITEMSTRUCT)).CtlType == ODT_MENU => {
                measure_menu(&mut *(lp as *mut MEASUREITEMSTRUCT));
                return 1;
            }
            WM_DRAWITEM => {
                let d = &*(lp as *const DRAWITEMSTRUCT);
                match d.CtlType {
                    ODT_MENU => draw_menu(d),
                    ODT_COMBOBOX => draw_item(d),
                    ODT_LISTBOX if ITEMS.with_borrow(|m| m.contains_key(&(d.hwndItem as isize))) => draw_item(d),
                    _ => return DefSubclassProc(h, msg, wp, lp),
                }
                return 1;
            }
            WM_COMMAND if lp != 0 => {
                let m = flag(lp as HWND, "wr-menu");
                if m != 0 && (wp >> 16) as u32 == BN_CLICKED {
                    drop_menu(lp as HWND, m as HMENU);
                    // before the choice arrives: it was posted
                    let back = flag(lp as HWND, "wr-back") as HWND;
                    if GetFocus() == lp as HWND && IsWindowVisible(back) != 0 && IsWindowEnabled(back) != 0 {
                        SetFocus(back);
                    }
                    return 0;
                }
                if flag(h, "wr-float") != 0 {
                    return SendMessageW(GetParent(h), msg, wp, lp);
                }
            }
            WM_NOTIFY if (*(lp as *const NMHDR)).code == NM_CUSTOMDRAW => {
                let c = &*(lp as *const NMCUSTOMDRAW);
                match class_of(c.hdr.hwndFrom).as_str() {
                    "button" => return draw_button(c),
                    "syslistview32" => return draw_row(c),
                    "systreeview32" => return draw_node(&*(lp as *const NMTVCUSTOMDRAW)),
                    _ => {}
                }
            }
            WM_NCDESTROY => {
                WINDOWS.with_borrow_mut(|m| m.remove(&(h as isize)));
            }
            _ => {}
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_label_may_start_with_an_icon() {
        assert_eq!(super::split_icon("\u{E710}Novo"), ("\u{E710}", "Novo"));
        assert_eq!(super::split_icon("Ação"), ("", "Ação"));
        assert_eq!(super::split_icon(""), ("", ""));
    }
}
