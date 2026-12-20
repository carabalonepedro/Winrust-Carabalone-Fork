//! Second file pane. It owns its navigation, tabs and selection independently of the main view.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use std::cell::{Cell, RefCell};
use windows_sys::Win32::{
    Graphics::Gdi::{COLOR_WINDOW, DEFAULT_GUI_FONT},
    UI::Input::KeyboardAndMouse::{VK_F5, VK_RETURN, VK_UP},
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
            hbrBackground: (COLOR_WINDOW + 1) as _,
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
    std::thread::spawn(move || {
        let rows = fs::read_dir(&dir).map(|entries| {
            let mut rows: Vec<Entry> = entries
                .flatten()
                .filter_map(|e| {
                    let dir = e.file_type().ok()?.is_dir();
                    Some(Entry { name: e.file_name(), dir })
                })
                .collect();
            rows.sort_by_cached_key(|r| (!r.dir, r.name.to_string_lossy().to_lowercase()));
            rows
        });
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
                    (TABS, "SysTabControl32", "", WS_TABSTOP),
                    (ADDRESS, "EDIT", "", WS_TABSTOP | ES_AUTOHSCROLL as u32),
                    (
                        LIST,
                        "SysListView32",
                        "",
                        WS_TABSTOP | LVS_REPORT | LVS_OWNERDATA | LVS_NOCOLUMNHEADER | LVS_SHOWSELALWAYS,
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
                        if matches!(id, ADDRESS | LIST) { WS_EX_CLIENTEDGE } else { 0 },
                        w(class).as_ptr(),
                        w(label).as_ptr(),
                        WS_CHILD | WS_VISIBLE | style,
                        0,
                        0,
                        0,
                        0,
                        h,
                        id as _,
                        inst,
                        ptr::null(),
                    );
                    SendMessageW(child, WM_SETFONT, GetStockObject(DEFAULT_GUI_FONT) as usize, 0);
                }
                let list = GetDlgItem(h, LIST as i32);
                col(list, 0, "", 200, false);
                put(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as isize);
            }
            WM_SIZE => {
                let mut r = RECT::default();
                GetClientRect(h, &mut r);
                let (w, height) = (r.right, r.bottom);
                let s = ui::sc;
                let y = (height - s(54)).max(s(66));
                for (id, x, top, width, ch) in [
                    (TABS, s(4), s(2), w - s(64), s(26)),
                    (NEW_TAB, w - s(58), s(2), s(26), s(26)),
                    (CLOSE_TAB, w - s(30), s(2), s(26), s(26)),
                    (UP, s(4), s(32), s(26), s(26)),
                    (ADDRESS, s(34), s(32), w - s(92), s(26)),
                    (GO, w - s(54), s(32), s(50), s(26)),
                    (LIST, s(4), s(62), w - s(8), y - s(64)),
                    (STATUS, s(4), y, w - s(8), s(20)),
                    (COPY_RIGHT, s(4), y + s(22), w / 4 - s(6), s(26)),
                    (MOVE_RIGHT, w / 4 + s(4), y + s(22), w / 4 - s(6), s(26)),
                    (COPY_LEFT, w / 2 + s(4), y + s(22), w / 4 - s(6), s(26)),
                    (MOVE_LEFT, 3 * w / 4 + s(4), y + s(22), w / 4 - s(6), s(26)),
                ] {
                    MoveWindow(GetDlgItem(h, id as i32), x, top, width.max(0), ch.max(0), 1);
                }
                let list = GetDlgItem(h, LIST as i32);
                put(list, LVM_SETCOLUMNWIDTH, 0, (w - s(28)).max(0) as isize);
                let pal = winrust_common::style::pal();
                put(list, LVM_SETBKCOLOR, 0, pal.bg as isize);
                put(list, LVM_SETTEXTBKCOLOR, 0, pal.bg as isize);
                put(list, LVM_SETTEXTCOLOR, 0, pal.text as isize);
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
                        LVN_GETDISPINFOW => {
                            let item = &mut (*(lp as *mut NMLVDISPINFOW)).item;
                            if item.mask & LVIF_TEXT != 0 && item.cchTextMax > 0 && !item.pszText.is_null() {
                                VIEW.with_borrow(|v| {
                                    if let Some(row) = v.rows.get(item.iItem as usize) {
                                        let name = row.name.to_string_lossy();
                                        let label = if row.dir { format!("▸ {name}") } else { name.into_owned() };
                                        let out =
                                            std::slice::from_raw_parts_mut(item.pszText, item.cchTextMax as usize);
                                        let limit = out.len() - 1;
                                        let mut n = 0;
                                        for (unit, slot) in label.encode_utf16().zip(&mut out[..limit]) {
                                            *slot = unit;
                                            n += 1;
                                        }
                                        out[n] = 0;
                                    }
                                });
                            }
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
