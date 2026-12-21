//! Second file pane. It owns its navigation, tabs and selection independently of the main view.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use std::cell::{Cell, RefCell};
use windows_sys::Win32::{
    Graphics::Gdi::{
        BeginPaint, DC_BRUSH, DT_CENTER, DT_LEFT, DrawFocusRect, EndPaint, HDC, PAINTSTRUCT, SelectObject, SetBkColor,
        SetBkMode, SetDCBrushColor, SetTextColor, TRANSPARENT,
    },
    UI::Input::KeyboardAndMouse::{GetFocus, VK_F5, VK_RETURN, VK_UP},
};

const TABS: usize = 1;
const ADDRESS: usize = 2;
const LIST: usize = 3;
const NEW_TAB: usize = 4;
const CLOSE_TAB: usize = 5;
const UP: usize = 6;
const GO: usize = 7;
const COPY_RIGHT: usize = 8;
const MOVE_RIGHT: usize = 9;
const COPY_LEFT: usize = 10;
const MOVE_LEFT: usize = 11;
const STATUS: usize = 12;
const WM_ROWS: u32 = WM_APP + 1;

struct Entry {
    name: std::ffi::OsString,
    dir: bool,
    icon: i32,
}

#[derive(Default)]
struct Pane {
    paths: Vec<PathBuf>,
    active: usize,
    rows: Vec<Entry>,
    generation: usize,
    ready: bool,
}

thread_local! {
    static HWND_PANE: Cell<HWND> = const { Cell::new(ptr::null_mut()) };
    static VIEW: RefCell<Pane> = RefCell::new(Pane::default());
}

fn current() -> Option<PathBuf> {
    VIEW.with_borrow(|v| v.paths.get(v.active).cloned())
}

pub fn is_open() -> bool {
    !HWND_PANE.get().is_null()
}

pub fn width(available: i32) -> i32 {
    if is_open() && available >= ui::sc(540) { available / 2 } else { 0 }
}

pub unsafe fn place(x: i32, y: i32, width: i32, height: i32) {
    let h = HWND_PANE.get();
    if !h.is_null() {
        ShowWindow(h, if width > 0 { SW_SHOWNA } else { SW_HIDE });
        if width > 0 {
            MoveWindow(h, x, y, width, height, 1);
        }
    }
}

pub unsafe fn focus() -> bool {
    let h = HWND_PANE.get();
    if h.is_null() || IsWindowVisible(h) == 0 {
        return false;
    }
    SetFocus(GetDlgItem(h, LIST as i32));
    true
}

pub unsafe fn restyle() {
    let h = HWND_PANE.get();
    if !h.is_null() {
        style_controls(h);
    }
}

unsafe fn style_controls(h: HWND) {
    let font = ui::split_font();
    ui::style_list_surface(GetDlgItem(h, LIST as i32), font);
    for id in [TABS, ADDRESS, STATUS] {
        SendMessageW(GetDlgItem(h, id as i32), WM_SETFONT, font as usize, 1);
    }
    InvalidateRect(h, ptr::null(), 1);
}

unsafe extern "system" fn tabs_paint(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return 1;
    }
    if msg != WM_PAINT {
        return DefSubclassProc(h, msg, wp, lp);
    }
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(h, &mut ps);
    let mut bounds = RECT::default();
    GetClientRect(h, &mut bounds);
    let p = winrust_common::style::pal();
    ui::fill(dc, bounds, p.bg, 0);
    let old = SelectObject(dc, ui::split_font() as _);
    SetBkMode(dc, TRANSPARENT as i32);
    VIEW.with_borrow(|v| {
        for (i, path) in v.paths.iter().enumerate() {
            let mut r = RECT::default();
            if SendMessageW(h, TCM_GETITEMRECT, i, &mut r as *mut _ as isize) == 0 {
                continue;
            }
            r.right -= ui::sc(3);
            r.bottom -= ui::sc(2);
            let active = i == v.active;
            ui::fill(dc, r, if active { p.active } else { p.hover }, ui::sc(8));
            r.left += ui::sc(10);
            r.right -= ui::sc(8);
            ui::text(dc, &label(path), r, if active { p.text } else { p.dim }, DT_LEFT);
            if active && GetFocus() == h {
                DrawFocusRect(dc, &r);
            }
        }
    });
    SelectObject(dc, old);
    EndPaint(h, &ps);
    0
}

unsafe fn paint_button(item: &DRAWITEMSTRUCT) {
    let p = winrust_common::style::pal();
    let pressed = item.itemState & ODS_SELECTED != 0;
    let disabled = item.itemState & ODS_DISABLED != 0;
    let focused = item.itemState & ODS_FOCUS != 0;
    ui::fill(item.hDC, item.rcItem, p.bg, 0);
    if focused || pressed || item.CtlID as usize >= GO {
        ui::fill(item.hDC, item.rcItem, if pressed || focused { p.active } else { p.hover }, ui::sc(8));
    }
    let mut buf = [0u16; 80];
    GetWindowTextW(item.hwndItem, buf.as_mut_ptr(), buf.len() as i32);
    let old = SelectObject(item.hDC, ui::split_font() as _);
    SetBkMode(item.hDC, TRANSPARENT as i32);
    ui::text(item.hDC, &wstr(buf.as_ptr()), item.rcItem, if disabled { p.dim } else { p.text }, DT_CENTER);
    if focused {
        let d = ui::sc(3);
        let RECT { left, top, right, bottom } = item.rcItem;
        let r = RECT { left: left + d, top: top + d, right: right - d, bottom: bottom - d };
        DrawFocusRect(item.hDC, &r);
    }
    SelectObject(item.hDC, old);
}

unsafe fn paint_list(list: HWND, draw: &NMLVCUSTOMDRAW) -> LRESULT {
    let c = &draw.nmcd;
    match c.dwDrawStage {
        CDDS_PREPAINT => (CDRF_NOTIFYITEMDRAW | CDRF_NOTIFYPOSTPAINT) as isize,
        CDDS_POSTPAINT => {
            let mut bounds = RECT::default();
            GetClientRect(list, &mut bounds);
            let count = put(list, LVM_GETITEMCOUNT, 0, 0);
            let mut last = RECT { left: LVIR_BOUNDS as i32, ..Default::default() };
            if count > 0 {
                put(list, LVM_GETITEMRECT, (count - 1) as usize, &mut last as *mut _ as isize);
            }
            ui::fill(c.hdc, RECT { top: last.bottom.max(0), ..bounds }, ui::listbg(), 0);
            CDRF_DODEFAULT as isize
        }
        CDDS_ITEMPREPAINT => {
            let s = ui::sc;
            let p = winrust_common::style::pal();
            let selected = put(list, LVM_GETITEMSTATE, c.dwItemSpec, LVIS_SELECTED as isize) != 0;
            let mut bounds = RECT::default();
            GetClientRect(list, &mut bounds);
            let r = RECT { left: s(3), right: bounds.right - s(3), ..c.rc };
            ui::fill(c.hdc, r, ui::listbg(), 0);
            if selected {
                ui::fill(c.hdc, r, p.active, s(6));
                ui::fill(
                    c.hdc,
                    RECT { right: r.left + s(3), top: r.top + s(5), bottom: r.bottom - s(5), ..r },
                    p.accent,
                    s(2),
                );
            }
            ui::fill(c.hdc, RECT { top: r.bottom - 1, ..r }, p.line, 0);
            VIEW.with_borrow(|v| {
                let Some(row) = v.rows.get(c.dwItemSpec) else { return };
                let name = row.name.to_string_lossy();
                SetBkMode(c.hdc, TRANSPARENT as i32);
                if let Some(glyph) = ui::line_icon(&name, row.dir, row.icon) {
                    let old = SelectObject(c.hdc, ui::glyph_font() as _);
                    ui::text(c.hdc, glyph, RECT { left: r.left + s(8), right: r.left + s(34), ..r }, p.text, DT_CENTER);
                    SelectObject(c.hdc, old);
                } else if row.icon >= 0 {
                    let images = put(list, LVM_GETIMAGELIST, LVSIL_SMALL as usize, 0);
                    let (mut width, mut height) = (0, 0);
                    if ImageList_GetIconSize(images as _, &mut width, &mut height) != 0 {
                        ImageList_Draw(
                            images as _,
                            row.icon,
                            c.hdc,
                            r.left + s(21) - width / 2,
                            (r.top + r.bottom - height) / 2,
                            ILD_TRANSPARENT,
                        );
                    }
                }
                let old = SelectObject(c.hdc, ui::list_fonts().0 as _);
                ui::text(c.hdc, &name, RECT { left: r.left + s(41), right: r.right - s(8), ..r }, p.text, DT_LEFT);
                SelectObject(c.hdc, old);
            });
            if GetFocus() == list && c.uItemState & CDIS_FOCUS != 0 {
                DrawFocusRect(c.hdc, &r);
            }
            CDRF_SKIPDEFAULT as isize
        }
        _ => CDRF_DODEFAULT as isize,
    }
}

pub unsafe fn toggle(parent: HWND) {
    let current_pane = HWND_PANE.get();
    if current_pane.is_null() {
        let inst = GetModuleHandleW(ptr::null());
        InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_TAB_CLASSES,
        });
        let class = w("WinRustSplitPane");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: inst,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            ..Default::default()
        });
        let h = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class.as_ptr(),
            ptr::null(),
            WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
            0,
            0,
            0,
            0,
            parent,
            ptr::null_mut(),
            inst,
            ptr::null(),
        );
        if h.is_null() {
            return;
        }
        HWND_PANE.set(h);
        let dir = cur_dir();
        let initial = if console_dir(&dir) && !in_zip() {
            dir
        } else {
            PathBuf::from(env::var_os("USERPROFILE").unwrap_or_else(|| r"C:\".into()))
        };
        VIEW.with_borrow_mut(|v| {
            if v.paths.is_empty() {
                v.paths.push(initial);
            }
        });
        navigate(h, current().unwrap());
    } else {
        DestroyWindow(current_pane);
        SetFocus(ST.with_borrow(|s| s.list));
    }
    let mut rect = RECT::default();
    GetClientRect(parent, &mut rect);
    ui::layout_children(rect.right, rect.bottom);
}

unsafe fn tab_labels(h: HWND) {
    let tabs = GetDlgItem(h, TABS as i32);
    SendMessageW(tabs, TCM_DELETEALLITEMS, 0, 0);
    VIEW.with_borrow(|v| {
        for (i, folder) in v.paths.iter().enumerate() {
            let mut name = w(&label(folder));
            let item = TCITEMW { mask: TCIF_TEXT, pszText: name.as_mut_ptr(), ..Default::default() };
            SendMessageW(tabs, TCM_INSERTITEMW, i, &item as *const _ as isize);
        }
        SendMessageW(tabs, TCM_SETCURSEL, v.active, 0);
    });
}

unsafe fn status(h: HWND, msg: &str) {
    SetWindowTextW(GetDlgItem(h, STATUS as i32), w(msg).as_ptr());
}

unsafe fn navigate(h: HWND, dir: PathBuf) {
    let generation = VIEW.with_borrow_mut(|v| {
        let active = v.active;
        v.paths[active] = dir.clone();
        v.rows.clear();
        v.ready = false;
        v.generation += 1;
        v.generation
    });
    tab_labels(h);
    SetWindowTextW(GetDlgItem(h, ADDRESS as i32), w(&dir.to_string_lossy()).as_ptr());
    put(GetDlgItem(h, LIST as i32), LVM_SETITEMCOUNT, 0, 0);
    status(h, t!("Чтение папки…", "Reading folder…", pt: "Lendo pasta…"));
    let target = h as usize;
    let show_hidden = SHOW_HIDDEN.load(Relaxed);
    std::thread::spawn(move || {
        use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
        let initialized = unsafe { OleInitialize(None).is_ok() };
        let rows = fs::read_dir(&dir).map(|entries| {
            let mut rows: Vec<Entry> = entries
                .flatten()
                .filter_map(|e| {
                    let metadata = e.metadata().ok();
                    if !show_hidden && metadata.as_ref().is_some_and(|m| m.file_attributes() & 2 != 0) {
                        return None;
                    }
                    let dir = metadata.is_some_and(|m| m.is_dir());
                    let name = e.file_name();
                    let icon = type_icon_kept(Path::new(&name), dir);
                    Some(Entry { name, dir, icon })
                })
                .collect();
            rows.sort_by_cached_key(|r| (!r.dir, r.name.to_string_lossy().to_lowercase()));
            rows
        });
        if initialized {
            unsafe { OleUninitialize() };
        }
        let p = Box::into_raw(Box::new(rows));
        unsafe {
            if PostMessageW(target as HWND, WM_ROWS, generation, p as isize) == 0 {
                drop(Box::from_raw(p));
            }
        }
    });
}

pub unsafe fn refresh() {
    let h = HWND_PANE.get();
    if !h.is_null()
        && let Some(dir) = current()
    {
        navigate(h, dir);
    }
}

unsafe fn transfer(h: HWND, to_right: bool, cut: bool) {
    if in_zip() || ui::searching() || jobs::busy() || !VIEW.with_borrow(|v| v.ready) {
        return;
    }
    let parent = GetParent(h);
    let Some(right) = current() else { return };
    let (_, left, mut selection) = selected();
    if !left.is_absolute() || !right.is_absolute() || left == right {
        return;
    }
    let dest = if to_right {
        right
    } else {
        let list = GetDlgItem(h, LIST as i32);
        selection = VIEW.with_borrow(|v| {
            let mut selection = Vec::new();
            let mut i = -1isize;
            loop {
                i = put(list, LVM_GETNEXTITEM, i as usize, LVNI_SELECTED as isize);
                let Some(row) = v.rows.get(i as usize) else { break };
                selection.push(right.join(&row.name));
            }
            selection
        });
        left
    };
    if !selection.is_empty() && !transfer_paths(parent, selection, &dest, cut) {
        reload(parent);
        refresh();
    }
}

unsafe fn from_address(h: HWND) {
    let edit = GetDlgItem(h, ADDRESS as i32);
    let mut buf = vec![0u16; GetWindowTextLengthW(edit).max(0) as usize + 1];
    GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
    let path = PathBuf::from(wstr(buf.as_ptr()).trim_matches('"'));
    if path.is_absolute() {
        navigate(h, path);
    } else {
        status(
            h,
            t!("Введите полный путь к папке.", "Enter a full folder path.", pt: "Digite o caminho completo de uma pasta."),
        );
    }
}

unsafe fn action(h: HWND, wp: usize) {
    match wp & 0xffff {
        NEW_TAB => {
            if let Some(dir) = current() {
                VIEW.with_borrow_mut(|v| {
                    v.active = v.paths.len();
                    v.paths.push(dir.clone());
                });
                navigate(h, dir);
            }
        }
        CLOSE_TAB => {
            VIEW.with_borrow_mut(|v| {
                if v.paths.len() > 1 {
                    v.paths.remove(v.active);
                    v.active = v.active.min(v.paths.len() - 1);
                }
            });
            if let Some(dir) = current() {
                navigate(h, dir);
            }
        }
        UP => {
            if let Some(dir) = current().and_then(|p| p.parent().map(Path::to_path_buf)) {
                navigate(h, dir);
            }
        }
        GO => from_address(h),
        COPY_RIGHT => transfer(h, true, false),
        COPY_LEFT => transfer(h, false, false),
        MOVE_RIGHT => transfer(h, true, true),
        MOVE_LEFT => transfer(h, false, true),
        _ => {}
    }
}

unsafe fn open_row(h: HWND) {
    let i = put(GetDlgItem(h, LIST as i32), LVM_GETNEXTITEM, usize::MAX, LVNI_FOCUSED as isize);
    let entry = VIEW.with_borrow(|v| {
        let row = v.rows.get(i as usize)?;
        Some((v.paths[v.active].join(&row.name), row.dir))
    });
    if let Some((path, dir)) = entry {
        if dir {
            navigate(h, path);
        } else {
            activate(GetParent(h), path, false);
        }
    }
}

pub unsafe fn key(m: &MSG) -> bool {
    let h = HWND_PANE.get();
    if h.is_null() || !matches!(m.message, WM_KEYDOWN | WM_SYSKEYDOWN) || IsChild(h, m.hwnd) == 0 {
        return false;
    }
    if m.message == WM_SYSKEYDOWN && m.wParam == VK_UP as usize {
        action(h, UP);
        return true;
    }
    if GetKeyState(VK_CONTROL as i32) < 0 {
        match m.wParam as u8 {
            b'T' => action(h, NEW_TAB),
            b'W' => action(h, CLOSE_TAB),
            b'H' => {
                SHOW_HIDDEN.fetch_xor(true, Relaxed);
                reload(GetParent(h));
                refresh();
            }
            _ => return false,
        }
        return true;
    }
    match m.wParam as u16 {
        VK_RETURN if m.hwnd == GetDlgItem(h, ADDRESS as i32) => from_address(h),
        VK_RETURN if m.hwnd == GetDlgItem(h, LIST as i32) => open_row(h),
        VK_F3 => toggle(GetParent(h)),
        VK_F5 => refresh(),
        VK_F6 => _ = SetFocus(ST.with_borrow(|s| s.list)),
        _ => return false,
    }
    true
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_CREATE => {
                let inst = GetModuleHandleW(ptr::null());
                for (id, class, label, style) in [
                    (TABS, "SysTabControl32", "", WS_TABSTOP | TCS_BUTTONS | TCS_FIXEDWIDTH),
                    (ADDRESS, "EDIT", "", WS_TABSTOP | ES_AUTOHSCROLL as u32),
                    (
                        LIST,
                        "SysListView32",
                        "",
                        WS_TABSTOP
                            | LVS_REPORT
                            | LVS_OWNERDATA
                            | LVS_NOCOLUMNHEADER
                            | LVS_SHOWSELALWAYS
                            | LVS_SHAREIMAGELISTS,
                    ),
                    (NEW_TAB, "BUTTON", "+", WS_TABSTOP),
                    (CLOSE_TAB, "BUTTON", "×", WS_TABSTOP),
                    (UP, "BUTTON", "↑", WS_TABSTOP),
                    (GO, "BUTTON", t!("Открыть", "Go", pt: "Abrir"), WS_TABSTOP),
                    (COPY_RIGHT, "BUTTON", t!("Копировать →", "Copy →", pt: "Copiar →"), WS_TABSTOP),
                    (MOVE_RIGHT, "BUTTON", t!("Переместить →", "Move →", pt: "Mover →"), WS_TABSTOP),
                    (COPY_LEFT, "BUTTON", t!("← Копировать", "← Copy", pt: "← Copiar"), WS_TABSTOP),
                    (MOVE_LEFT, "BUTTON", t!("← Переместить", "← Move", pt: "← Mover"), WS_TABSTOP),
                    (STATUS, "STATIC", "", 0),
                ] {
                    let child = CreateWindowExW(
                        0,
                        w(class).as_ptr(),
                        w(label).as_ptr(),
                        WS_CHILD | WS_VISIBLE | style | if class == "BUTTON" { BS_OWNERDRAW as u32 } else { 0 },
                        0,
                        0,
                        0,
                        0,
                        h,
                        id as _,
                        inst,
                        ptr::null(),
                    );
                    if id == TABS {
                        SetWindowSubclass(child, Some(tabs_paint), 1, 0);
                    }
                }
                let list = GetDlgItem(h, LIST as i32);
                col(list, 0, "", 200, false);
                ensure_small_icon_list(list);
                put(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as isize);
                style_controls(h);
            }
            WM_SIZE => {
                let mut r = RECT::default();
                GetClientRect(h, &mut r);
                let (w, height) = (r.right, r.bottom);
                let s = ui::sc;
                let narrow = w < s(510);
                let y = (height - s(if narrow { 69 } else { 48 })).max(s(84));
                let action = ((w - s(26)) / 4).min(s(105));
                let actions_x = w - 4 * action - s(12);
                let actions_y = y + s(if narrow { 29 } else { 8 });
                for (id, x, top, width, ch) in [
                    (TABS, s(12), s(6), w - s(88), s(32)),
                    (NEW_TAB, w - s(72), s(6), s(28), s(30)),
                    (CLOSE_TAB, w - s(40), s(6), s(28), s(30)),
                    (UP, s(12), s(43), s(30), s(32)),
                    (ADDRESS, s(56), s(50), w - s(138), s(22)),
                    (GO, w - s(65), s(43), s(53), s(32)),
                    (LIST, s(12), s(84), w - s(24), y - s(84)),
                    (
                        STATUS,
                        s(12),
                        y + s(if narrow { 6 } else { 16 }),
                        if narrow { w - s(24) } else { actions_x - s(19) },
                        s(20),
                    ),
                    (COPY_RIGHT, actions_x, actions_y, action - s(5), s(32)),
                    (MOVE_RIGHT, actions_x + action, actions_y, action - s(5), s(32)),
                    (COPY_LEFT, actions_x + 2 * action, actions_y, action - s(5), s(32)),
                    (MOVE_LEFT, actions_x + 3 * action, actions_y, action, s(32)),
                ] {
                    MoveWindow(GetDlgItem(h, id as i32), x, top, width.max(0), ch.max(0), 1);
                }
                let list = GetDlgItem(h, LIST as i32);
                put(list, LVM_SETCOLUMNWIDTH, 0, (w - s(44)).max(0) as isize);
                SendMessageW(GetDlgItem(h, TABS as i32), TCM_SETITEMSIZE, 0, (s(30) << 16 | s(132)) as isize);
            }
            WM_ERASEBKGND => {
                let dc = wp as HDC;
                let p = winrust_common::style::pal();
                let mut r = RECT::default();
                GetClientRect(h, &mut r);
                ui::fill(dc, r, p.bg, 0);
                ui::fill(dc, RECT { right: 1, ..r }, p.line, 0);
                let s = ui::sc;
                ui::fill(dc, RECT { left: s(46), top: s(43), right: r.right - s(72), bottom: s(75) }, p.hover, s(8));
                let footer = s(if r.right < s(510) { 70 } else { 49 });
                ui::fill(
                    dc,
                    RECT { left: s(12), top: r.bottom - footer, right: r.right - s(12), bottom: r.bottom - footer + 1 },
                    p.line,
                    0,
                );
                return 1;
            }
            WM_DRAWITEM => {
                paint_button(&*(lp as *const DRAWITEMSTRUCT));
                return 1;
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
                let dc = wp as HDC;
                let p = winrust_common::style::pal();
                let edit = m == WM_CTLCOLOREDIT;
                let bg = if edit { p.hover } else { p.bg };
                SetTextColor(dc, if edit { p.text } else { p.dim });
                SetBkColor(dc, bg);
                SetDCBrushColor(dc, bg);
                return GetStockObject(DC_BRUSH) as isize;
            }
            WM_NOTIFY => {
                let nm = &*(lp as *const NMHDR);
                if nm.idFrom == TABS && nm.code == TCN_SELCHANGE {
                    let i = SendMessageW(nm.hwndFrom, TCM_GETCURSEL, 0, 0) as usize;
                    if let Some(dir) = VIEW.with_borrow_mut(|v| {
                        let p = v.paths.get(i)?.clone();
                        v.active = i;
                        Some(p)
                    }) {
                        navigate(h, dir);
                    }
                } else if nm.idFrom == LIST {
                    match nm.code {
                        NM_DBLCLK => open_row(h),
                        NM_CUSTOMDRAW => return paint_list(nm.hwndFrom, &*(lp as *const NMLVCUSTOMDRAW)),
                        LVN_GETDISPINFOW => {
                            let item = &mut (*(lp as *mut NMLVDISPINFOW)).item;
                            VIEW.with_borrow(|v| {
                                if let Some(row) = v.rows.get(item.iItem as usize) {
                                    if item.mask & LVIF_IMAGE != 0 {
                                        item.iImage = row.icon;
                                    }
                                    if item.mask & LVIF_TEXT != 0 && item.cchTextMax > 0 && !item.pszText.is_null() {
                                        use std::os::windows::ffi::OsStrExt;
                                        let out =
                                            std::slice::from_raw_parts_mut(item.pszText, item.cchTextMax as usize);
                                        let limit = out.len() - 1;
                                        let mut n = 0;
                                        for (unit, slot) in row.name.encode_wide().zip(&mut out[..limit]) {
                                            *slot = unit;
                                            n += 1;
                                        }
                                        out[n] = 0;
                                    }
                                }
                            });
                        }
                        _ => {}
                    }
                }
            }
            WM_COMMAND => action(h, wp),
            WM_ROWS => {
                let rows = *Box::from_raw(lp as *mut std::io::Result<Vec<Entry>>);
                if VIEW.with_borrow(|v| v.generation != wp) {
                    return 0;
                }
                let list = GetDlgItem(h, LIST as i32);
                match rows {
                    Ok(rows) => {
                        let count = rows.len();
                        status(h, &tf!("Элементов: {}", "{} items", pt: "{} itens", count));
                        VIEW.with_borrow_mut(|v| {
                            v.rows = rows;
                            v.ready = true;
                        });
                        put(list, LVM_SETITEMCOUNT, count, 0);
                        InvalidateRect(list, ptr::null(), 1);
                    }
                    Err(err) => status(h, &err.to_string()),
                }
            }
            WM_DESTROY => {
                ui::row_height(GetDlgItem(h, LIST as i32), false);
                HWND_PANE.set(ptr::null_mut());
                VIEW.with_borrow_mut(|v| {
                    v.rows.clear();
                    v.ready = false;
                    v.generation += 1;
                });
            }
            _ => return DefWindowProcW(h, m, wp, lp),
        }
        0
    }
}
