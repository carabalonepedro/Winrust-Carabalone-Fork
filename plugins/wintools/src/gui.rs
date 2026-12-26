//! The few Win32 wrappers every tool here needs: a window, native controls, a list, a tree, dialogs.
//! Rule for callers: never hold a RefCell borrow across a call here that can pump or send messages.
use crate::theme::{self, ui_font};
use std::{
    cell::Cell,
    ptr::{null, null_mut},
};
pub use windows_sys::Win32::{
    Foundation::*,
    UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use windows_sys::Win32::{
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Controls::Dialogs::*, HiDpi::GetDpiForSystem},
};

/// Resource id of this tool's icon (app.rc), set once by main.
pub static ICON: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn from_w(b: &[u16]) -> String {
    String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())])
}

/// Logical (96 dpi) pixels to physical.
pub fn px(v: i32) -> i32 {
    v * unsafe { GetDpiForSystem() } as i32 / 96
}

pub fn send(h: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe { SendMessageW(h, msg, wp, lp) }
}

pub fn text(h: HWND) -> String {
    let n = unsafe { GetWindowTextLengthW(h) } as usize;
    let mut b = vec![0u16; n + 1];
    unsafe { GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32) };
    from_w(&b)
}

pub fn set_text(h: HWND, s: &str) {
    unsafe { SetWindowTextW(h, w(s).as_ptr()) };
}

pub fn msg_box(owner: HWND, s: &str, flags: u32) -> i32 {
    unsafe { MessageBoxW(owner, w(s).as_ptr(), w("WinRust").as_ptr(), flags) }
}

pub fn info(owner: HWND, s: &str) {
    msg_box(owner, s, MB_ICONINFORMATION);
}

pub fn confirm(owner: HWND, s: &str) -> bool {
    msg_box(owner, s, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES
}

pub fn os_error(owner: HWND, what: &str, code: u32) {
    info(owner, &format!("{what}: {}", std::io::Error::from_raw_os_error(code as i32)));
}

/// `size` in logical pixels. The caller keeps it or lets the process end with it.
pub fn font(face: &str, size: i32, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(
            -px(size),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            w(face).as_ptr(),
        )
    }
}

pub type Proc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

/// A top-level window of `width` x `height` logical pixels; controls are made in WM_CREATE.
pub fn window(class: &str, title: &str, width: i32, height: i32, proc: Proc, style: u32, ex: u32) -> HWND {
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_TREEVIEW_CLASSES | ICC_BAR_CLASSES,
        };
        InitCommonControlsEx(&icc);
        let class = w(class);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: GetModuleHandleW(null()),
            lpszClassName: class.as_ptr(),
            hIcon: LoadIconW(GetModuleHandleW(null()), ICON.load(std::sync::atomic::Ordering::Relaxed) as *const u16),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_BTNFACE + 1) as usize as HBRUSH,
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        let h = CreateWindowExW(
            ex,
            class.as_ptr(),
            w(title).as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            px(width),
            px(height),
            null_mut(),
            null_mut(),
            wc.hInstance,
            null(),
        );
        assert!(!h.is_null(), "window was not created");
        if style & WS_THICKFRAME != 0 {
            theme::own_frame(h);
        }
        h
    }
}

/// The process has its taskbar id, but only one set on the window itself can be read from outside, as our bar does to tell
/// apart the pins of these programs, which are all one exe.
fn name_window(h: HWND) {
    use windows::{
        Win32::{
            Foundation::{HWND as WHWND, PROPERTYKEY},
            System::Com::StructuredStorage::PROPVARIANT,
            UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
        },
        core::GUID,
    };
    // none of the tools: the window that offers them
    let tool = ICON.load(std::sync::atomic::Ordering::Relaxed).checked_sub(1).and_then(|i| crate::TOOLS.get(i));
    let tool = tool.unwrap_or(&"wintools");
    // PKEY_AppUserModel_ID
    const KEY: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 };
    unsafe {
        if let Ok(all) = SHGetPropertyStoreForWindow::<IPropertyStore>(WHWND(h)) {
            let _ = all.SetValue(&KEY, &PROPVARIANT::from(format!("WinRust.{tool}").as_str()));
        }
    }
}

/// Shows the window and pumps messages. `keys`: (Ctrl held, virtual key, command id) sent to the window as WM_COMMAND.
pub fn run(main: HWND, keys: &[(bool, u16, usize)]) {
    theme::attach(main);
    name_window(main);
    crate::anim::open(main);
    unsafe {
        ShowWindow(main, SW_SHOW);
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if m.message == WM_TIMER && crate::anim::tick(m.hwnd, m.wParam) {
                continue;
            }
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            // AltGr arrives as Ctrl+Alt: it types a character ("?" is AltGr+W on a Brazilian keyboard)
            let alt = GetKeyState(VK_MENU as i32) < 0;
            if m.message == WM_KEYDOWN
                && !alt
                && GetAncestor(m.hwnd, GA_ROOT) == main
                && let Some(k) = keys.iter().find(|k| k.0 == ctrl && k.1 as usize == m.wParam)
            {
                send(main, WM_COMMAND, k.2, 0);
                continue;
            }
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

pub fn ctl(parent: HWND, class: &str, label: &str, style: u32, ex: u32, id: usize) -> HWND {
    unsafe {
        let h = CreateWindowExW(
            ex,
            w(class).as_ptr(),
            w(label).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            0,
            0,
            parent,
            id as HMENU,
            GetModuleHandleW(null()),
            null(),
        );
        send(h, WM_SETFONT, ui_font() as usize, 1);
        h
    }
}

pub fn place(h: HWND, x: i32, y: i32, cx: i32, cy: i32) {
    unsafe { MoveWindow(h, x, y, cx.max(0), cy.max(0), 1) };
}

pub fn client(h: HWND) -> (i32, i32) {
    let mut r: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(h, &mut r) };
    (r.right, r.bottom)
}

pub type Item<'a> = (usize, &'a str); // command id and label; id 0 = separator

pub fn popup(items: &[Item]) -> HMENU {
    unsafe {
        let m = CreatePopupMenu();
        for &(id, label) in items {
            let kind = MF_OWNERDRAW | if id == 0 { MF_SEPARATOR } else { 0 };
            AppendMenuW(m, kind, id, theme::add_menu_label(label) as *const u16);
        }
        m
    }
}

/// Opens `m` under the button; the choice comes to the window as WM_COMMAND.
pub fn drop_menu(button: HWND, m: HMENU) {
    theme::menu_bg(m);
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(button, &mut r);
        TrackPopupMenu(
            m,
            TPM_LEFTALIGN | TPM_TOPALIGN,
            r.left,
            r.bottom + px(2),
            0,
            GetAncestor(button, GA_ROOT),
            null(),
        );
    }
}

pub const MENUS: usize = 900; // the buttons of the menu row
/// The height of the menu row with its line.
pub const MENU_ROW: i32 = 40;

/// The row of menus under the title; `place_menu` puts it there.
pub fn menu(h: HWND, items: &[(&str, &[Item])]) {
    theme::hook(h);
    for (i, (title, sub)) in items.iter().enumerate() {
        menu_button(h, MENUS + i, title, KIND_FLAT, sub);
    }
}

pub fn menu_button(h: HWND, id: usize, label: &str, kind: usize, items: &[Item]) -> HWND {
    let b = button(h, id, label, kind);
    theme::make_menu(b, popup(items));
    b
}

/// Lays the menu row out under the title; what comes next starts at the returned y.
pub fn place_menu(h: HWND) -> i32 {
    let y = theme::head(h);
    let mut x = px(8);
    for i in 0.. {
        let b = unsafe { GetDlgItem(h, (MENUS + i) as i32) };
        if b.is_null() {
            break;
        }
        let cx = text_width(&text(b), 14, 400) + px(24);
        place(b, x, y + px(5), cx, px(30));
        x += cx + px(2);
    }
    y + px(MENU_ROW)
}

pub fn text_width(s: &str, size: i32, weight: i32) -> i32 {
    unsafe {
        let dc = GetDC(null_mut());
        let n = crate::draw::width(dc, s, &crate::draw::ui(size, weight));
        ReleaseDC(null_mut(), dc);
        n
    }
}

/// The width a button needs: its icon (a first letter of the icon font), its text and the space around them.
pub fn button_width(b: HWND) -> i32 {
    let s = text(b);
    let (icon, s) = theme::split_icon(&s);
    let n = text_width(s, 14, 600);
    n + px(28) + if icon.is_empty() { 0 } else { px(26) }
}

pub fn button(parent: HWND, id: usize, label: &str, kind: usize) -> HWND {
    let b = ctl(parent, "BUTTON", label, WS_TABSTOP, 0, id);
    set_kind(b, kind);
    b
}

/// A one-line input on a raised ground with an icon. Enter and Esc come to the parent as WM_COMMAND with `ENTER` / `ESC`.
pub fn field(parent: HWND, id: usize, glyph: &'static str, cue: &str) -> HWND {
    let e = ctl(parent, "EDIT", "", WS_TABSTOP | ES_AUTOHSCROLL as u32, 0, id);
    send(e, EM_SETCUEBANNER, 1, w(cue).as_ptr() as isize);
    theme::make_field(parent, e, glyph);
    e
}
pub const ENTER: u32 = 0x7001;
pub const ESC: u32 = 0x7002;

pub fn place_field(e: HWND, x: i32, y: i32, cx: i32, cy: i32) {
    let left = theme::set_surface(e, RECT { left: x, top: y, right: x + cx, bottom: y + cy });
    place(e, x + left, y + (cy - px(20)) / 2, cx - left - px(12), px(20));
}

/// One choice out of a few, side by side.
pub fn segments(parent: HWND, id: usize, labels: &[&str]) {
    for (i, l) in labels.iter().enumerate() {
        let b = button(parent, id + i, l, KIND_SEG);
        if i == 0 {
            theme::make_surface(parent, b);
        }
    }
}

/// Lays `n` segments out from `x`; returns the x after them.
pub fn place_segments(parent: HWND, id: usize, n: usize, x: i32, y: i32) -> i32 {
    let at = |i: usize| unsafe { GetDlgItem(parent, (id + i) as i32) };
    let mut right = x + px(2);
    for i in 0..n {
        let cx = text_width(&text(at(i)), 14, 600) + px(28);
        place(at(i), right, y + px(2), cx, px(30));
        right += cx + px(2);
    }
    theme::set_surface(at(0), RECT { left: x, top: y, right, bottom: y + px(34) });
    right
}

pub fn pick_segment(parent: HWND, id: usize, n: usize, on: usize) {
    for i in 0..n {
        set_active(unsafe { GetDlgItem(parent, (id + i) as i32) }, i == on);
    }
}

pub fn set_active(b: HWND, on: bool) {
    unsafe {
        SetPropW(b, w("wr-active").as_ptr(), on as usize as HANDLE);
        InvalidateRect(b, null(), 0);
    }
}

/// A drop-down list with the look of a button.
pub fn combo(parent: HWND, id: usize, items: &[&str]) -> HWND {
    let c = ctl(
        parent,
        "COMBOBOX",
        "",
        WS_TABSTOP | WS_VSCROLL | (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32,
        0,
        id,
    );
    for i in items {
        send(c, CB_ADDSTRING, 0, w(i).as_ptr() as isize);
    }
    send(c, CB_SETCURSEL, 0, 0);
    send(c, CB_SETITEMHEIGHT, 0, px(32) as isize);
    send(c, CB_SETITEMHEIGHT, usize::MAX, px(28) as isize); // with its frame: 34
    theme::make_combo(c);
    c
}

/// A list of rows drawn by `paint`, `height` logical pixels each.
pub fn list_box(parent: HWND, id: usize, height: i32, paint: theme::ItemPainter) -> HWND {
    let l = ctl(
        parent,
        "LISTBOX",
        "",
        WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS) as u32,
        0,
        id,
    );
    send(l, LB_SETITEMHEIGHT, 0, px(height) as isize);
    theme::item_painter(l, paint);
    l
}

/// Puts text on the clipboard.
pub fn copy(h: HWND, s: &str) {
    use windows_sys::Win32::System::{DataExchange::*, Memory::*, Ole::CF_UNICODETEXT};
    let t = w(s);
    unsafe {
        let m = GlobalAlloc(GMEM_MOVEABLE, t.len() * 2);
        let to = GlobalLock(m);
        if to.is_null() {
            return;
        }
        std::ptr::copy_nonoverlapping(t.as_ptr(), to.cast(), t.len());
        GlobalUnlock(m);
        if OpenClipboard(h) == 0 {
            GlobalFree(m);
            return;
        }
        EmptyClipboard();
        if SetClipboardData(CF_UNICODETEXT as u32, m).is_null() {
            GlobalFree(m); // else it belongs to the clipboard now
        }
        CloseClipboard();
    }
}

/// Drops the cached picture of a part of a window.
pub fn redraw(h: HWND) {
    unsafe { InvalidateRect(h, null(), 0) };
}

pub fn show_if(h: HWND, on: bool) {
    unsafe { ShowWindow(h, if on { SW_SHOW } else { SW_HIDE }) };
}

// ---- list view (report mode) ----
/// How a column is drawn; `State` takes an icon in front, whose colour the text shares.
#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    Text,
    Dim,
    Mono,
    State,
}

/// The last column takes the width that is left; `(title, width, look)`.
pub fn list(parent: HWND, id: usize, cols: &[(&str, i32, Look)]) -> HWND {
    let h = ctl(
        parent,
        "SysListView32",
        "",
        WS_TABSTOP | LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_SHAREIMAGELISTS,
        0,
        id,
    );
    send(h, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as isize);
    for (i, (name, width, _)) in cols.iter().enumerate() {
        let mut t = w(name);
        let mut c: LVCOLUMNW = unsafe { std::mem::zeroed() };
        c.mask = LVCF_TEXT | LVCF_WIDTH;
        c.cx = px(*width);
        c.pszText = t.as_mut_ptr();
        send(h, LVM_INSERTCOLUMNW, i, &c as *const _ as isize);
    }
    theme::make_list(h, cols.iter().map(|c| c.2).collect());
    h
}

/// Gives column `col` what the others leave.
pub fn stretch(h: HWND, col: usize) {
    let header = send(h, LVM_GETHEADER, 0, 0) as HWND;
    let n = send(header, HDM_GETITEMCOUNT, 0, 0) as usize;
    let others: isize = (0..n).filter(|&i| i != col).map(|i| send(h, LVM_GETCOLUMNWIDTH, i, 0)).sum();
    let left = client(h).0 as isize - others;
    send(h, LVM_SETCOLUMNWIDTH, col, left.max(px(120) as isize));
}

pub fn row(h: HWND, cells: &[&str]) {
    let at = send(h, LVM_GETITEMCOUNT, 0, 0) as i32;
    for (col, cell) in cells.iter().enumerate() {
        let mut t = w(cell);
        let mut it: LVITEMW = unsafe { std::mem::zeroed() };
        it.mask = LVIF_TEXT;
        it.iItem = at;
        it.iSubItem = col as i32;
        it.pszText = t.as_mut_ptr();
        send(h, if col == 0 { LVM_INSERTITEMW } else { LVM_SETITEMW }, 0, &it as *const _ as isize);
    }
}

pub fn clear(h: HWND) {
    send(h, LVM_DELETEALLITEMS, 0, 0);
}

pub fn selected(h: HWND) -> Option<usize> {
    let i = send(h, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize);
    (i >= 0).then_some(i as usize)
}

/// The notification code and source id of a WM_NOTIFY.
pub fn notification(lp: LPARAM) -> (usize, u32) {
    let n = unsafe { &*(lp as *const NMHDR) };
    (n.idFrom, n.code)
}

// ---- tree view ----
/// `glyph` gives the icon of a node from its parameter.
pub fn tree(parent: HWND, id: usize, glyph: fn(isize) -> &'static str) -> HWND {
    let h = ctl(
        parent,
        "SysTreeView32",
        "",
        WS_TABSTOP | TVS_HASBUTTONS | TVS_LINESATROOT | TVS_SHOWSELALWAYS | TVS_FULLROWSELECT | TVS_NOHSCROLL,
        0,
        id,
    );
    theme::make_tree(h, glyph);
    h
}

/// Adds a node; `has_children` shows the [+] before they are loaded. `parent` 0 = top level.
pub fn node(h: HWND, parent: HTREEITEM, label: &str, param: isize, has_children: bool) -> HTREEITEM {
    let mut t = w(label);
    let mut ins: TVINSERTSTRUCTW = unsafe { std::mem::zeroed() };
    ins.hParent = if parent == 0 { TVI_ROOT } else { parent };
    ins.hInsertAfter = TVI_LAST;
    let item = unsafe { &mut ins.Anonymous.item };
    item.mask = TVIF_TEXT | TVIF_PARAM | TVIF_CHILDREN;
    item.pszText = t.as_mut_ptr();
    item.lParam = param;
    item.cChildren = has_children as i32;
    send(h, TVM_INSERTITEMW, 0, &ins as *const _ as isize) as HTREEITEM
}

pub fn tree_next(h: HWND, rel: u32, item: HTREEITEM) -> HTREEITEM {
    send(h, TVM_GETNEXTITEM, rel as usize, item) as HTREEITEM
}

pub fn tree_param(h: HWND, item: HTREEITEM) -> Option<isize> {
    let mut it: TVITEMW = unsafe { std::mem::zeroed() };
    it.mask = TVIF_PARAM;
    it.hItem = item;
    (item != 0 && send(h, TVM_GETITEMW, 0, &mut it as *mut _ as isize) != 0).then_some(it.lParam)
}

pub fn expand(h: HWND, item: HTREEITEM) {
    send(h, TVM_EXPAND, TVE_EXPAND as usize, item);
}

// ---- dialogs ----
fn file_dialog(owner: HWND, save: bool, initial: &str, filter: &str) -> Option<std::path::PathBuf> {
    let mut buf = vec![0u16; 32768];
    for (d, s) in buf.iter_mut().zip(initial.encode_utf16().take(32000)) {
        *d = s;
    }
    let filter = w(&filter.replace('|', "\0"));
    let mut o: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    o.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    o.hwndOwner = owner;
    o.lpstrFilter = filter.as_ptr();
    o.lpstrFile = buf.as_mut_ptr();
    o.nMaxFile = buf.len() as u32;
    o.Flags = OFN_NOCHANGEDIR | OFN_HIDEREADONLY | if save { OFN_OVERWRITEPROMPT } else { OFN_FILEMUSTEXIST };
    let ok = unsafe { if save { GetSaveFileNameW(&mut o) } else { GetOpenFileNameW(&mut o) } } != 0;
    ok.then(|| from_w(&buf).into())
}

pub fn open_file(owner: HWND, filter: &str) -> Option<std::path::PathBuf> {
    file_dialog(owner, false, "", filter)
}

pub fn save_file(owner: HWND, initial: &str, filter: &str) -> Option<std::path::PathBuf> {
    file_dialog(owner, true, initial, filter)
}

thread_local! {
    static PROMPT: Cell<i32> = const { Cell::new(0) }; // 0 open, 1 OK, 2 cancel
    static ASKED: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

fn paint_prompt(_: HWND, dc: HDC, r: RECT) {
    let ask = ASKED.with_borrow(Clone::clone);
    let at = RECT { left: px(18), top: px(14), right: r.right - px(18), bottom: r.bottom - px(104) };
    let ink = winrust_common::style::pal().text;
    crate::draw::text(dc, &ask, at, ink, &crate::draw::ui(14, 400), DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS);
}

unsafe extern "system" fn prompt_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND if (wp & 0xffff) == IDOK as usize || (wp & 0xffff) == IDCANCEL as usize => {
            PROMPT.set(if (wp & 0xffff) == IDOK as usize { 1 } else { 2 });
            0
        }
        WM_CLOSE => {
            PROMPT.set(2);
            0
        }
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

/// A modal one-line input box. None = cancelled.
pub fn prompt(owner: HWND, title: &str, initial: &str) -> Option<String> {
    ASKED.set(title.to_string());
    let lines = text_width(title, 14, 400) / px(380) + 1 + title.matches('\n').count() as i32;
    let h = window(
        "wintools-prompt",
        "WinRust",
        440,
        (170 + 20 * lines).min(420),
        prompt_proc,
        WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
        WS_EX_DLGMODALFRAME,
    );
    theme::own_paint(h, paint_prompt);
    // not id 1: that is IDOK, and the edit's focus notice would press it
    let edit = field(h, 100, "", "");
    set_text(edit, initial);
    send(edit, EM_SETLIMITTEXT, 0x10000, 0);
    let ok = ctl(h, "BUTTON", "OK", WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0, IDOK as usize);
    set_kind(ok, KIND_ACCENT);
    let no = button(h, IDCANCEL as usize, winrust_common::t!("Отмена", "Cancel", pt: "Cancelar"), 0);
    let (cx, cy) = client(h);
    place_field(edit, px(18), cy - px(94), cx - px(36), px(34));
    place(ok, cx - px(18 + 100), cy - px(48), px(100), px(34));
    place(no, cx - px(18 + 208), cy - px(48), px(100), px(34));
    theme::attach(h);
    PROMPT.set(0);
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(owner, &mut r);
        SetWindowLongPtrW(h, GWLP_HWNDPARENT, owner as isize);
        // else it opens behind an owner that is always on top
        let above = GetWindowLongPtrW(owner, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0;
        let after = if above { HWND_TOPMOST } else { HWND_TOP };
        SetWindowPos(h, after, r.left + px(80), r.top + px(80), 0, 0, SWP_NOSIZE);
        EnableWindow(owner, 0);
        crate::anim::open(h);
        ShowWindow(h, SW_SHOW);
        SetFocus(edit);
        send(edit, EM_SETSEL, 0, -1);
        let mut m: MSG = std::mem::zeroed();
        while PROMPT.get() == 0 {
            if GetMessageW(&mut m, null_mut(), 0, 0) <= 0 {
                PostQuitMessage(m.wParam as i32); // the owner was closed meanwhile: its own loop must hear it too
                break;
            }
            if m.message == WM_TIMER && crate::anim::tick(m.hwnd, m.wParam) {
                continue;
            }
            if IsDialogMessageW(h, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        let r = (PROMPT.get() == 1).then(|| text(edit));
        EnableWindow(owner, 1);
        DestroyWindow(h);
        SetForegroundWindow(owner);
        r
    }
}

pub const MAIN: u32 = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;

/// How theme paints a push button.
pub const KIND_TAB: usize = 1;
pub const KIND_FLAT: usize = 2;
pub const KIND_ACCENT: usize = 4;
pub const KIND_SEG: usize = 5;
pub const KIND_BAD: usize = 6; // takes something away
pub const KIND_KEY: usize = 7; // a digit of the calculator
pub const KIND_OP: usize = 8; // its other keys

pub fn set_kind(button: HWND, kind: usize) {
    unsafe { SetPropW(button, w("wr-kind").as_ptr(), kind as HANDLE) };
}

/// Restarts this tool as administrator and closes the current window.
pub fn elevate(main: HWND, tool: &str) {
    let Ok(exe) = std::env::current_exe() else { return };
    let (verb, exe, tool) = (w("runas"), w(&exe.display().to_string()), w(tool));
    let code = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(main, verb.as_ptr(), exe.as_ptr(), tool.as_ptr(), null(), SW_SHOW)
    };
    if code as isize > 32 {
        unsafe { DestroyWindow(main) };
    }
}
