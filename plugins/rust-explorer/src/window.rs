//! The folder window: tabs, toolbar, address, left pane, one or two lists and the preview. The desktop has a window of its
//! own (desk.rs); what the two share is in list.rs and in the modules about folders, files and commands.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;

pub unsafe fn run() {
    let inst = GetModuleHandleW(ptr::null());
    let cls = w("RustExplorer");
    let bg = windows_sys::Win32::Graphics::Gdi::CreateSolidBrush(ui::pal().bg);
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(ui::proc),
        hInstance: inst,
        lpszClassName: w("RxChrome").as_ptr(),
        hCursor: LoadCursorW(0 as _, IDC_ARROW),
        ..std::mem::zeroed()
    });
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(home::proc),
        hInstance: inst,
        lpszClassName: w("RxHome").as_ptr(),
        hCursor: LoadCursorW(0 as _, IDC_ARROW),
        ..std::mem::zeroed()
    });
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(ui::nav_proc),
        hInstance: inst,
        lpszClassName: w("RxNav").as_ptr(),
        hCursor: LoadCursorW(0 as _, IDC_ARROW),
        ..std::mem::zeroed()
    });
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: inst,
        lpszClassName: cls.as_ptr(),
        hCursor: LoadCursorW(0 as _, IDC_ARROW),
        hIcon: LoadIconW(inst, 1 as _),
        hbrBackground: bg,
        ..std::mem::zeroed()
    });
    if let Some((c, a)) = fs::read_to_string(sort_file()).ok().as_deref().and_then(parse_sort) {
        SORT_COL.store(c, Relaxed); // the order the last window had (#218)
        SORT_ASC.store(a, Relaxed);
    }
    // where it was last closed, maximized again if it was (#71); a first start gets the default size
    let win = CreateWindowExW(
        0,
        cls.as_ptr(),
        ptr::null(),
        WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        ui::sc(1040),
        ui::sc(728),
        0 as _,
        0 as _,
        inst,
        ptr::null(),
    );
    winrust_common::frame::init(win);
    match saved_place() {
        // the same API that saved it: rcNormalPosition is in work-area coordinates, which CreateWindow does not use
        Some((max, r)) => {
            let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
            wp.length = size_of::<WINDOWPLACEMENT>() as u32;
            wp.showCmd = if max { SW_SHOWMAXIMIZED } else { SW_SHOWNORMAL } as u32;
            wp.rcNormalPosition = r;
            SetWindowPlacement(win, &wp);
        }
        None => {
            ShowWindow(win, SW_SHOWNORMAL);
        }
    }
    pump(|msg| commands::pressed(win, msg));
}

// the timers of the window
const DRIVES: usize = 9; // drives came or went: look once the devices settle
const WATCH: usize = 11; // the folders shown are asked for changes

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _top = panes::leave();
    if m != WM_NULL && m == pins::changed_msg() {
        if wp != h as usize {
            ui::nav_refresh_pins();
        }
        return 0;
    }
    if m == WM_ACTIVATE && (wp & 0xffff) != WA_INACTIVE as usize {
        ui::nav_refresh_pins();
    }
    if list::look_changed(m, wp) {
        ui::restyle(h);
        return 0;
    }
    let tab = ST.with(|s| s.try_borrow().map_or(ptr::null_mut(), |s| s.tab));
    if let Some(r) = winrust_common::frame::proc(h, m, wp, lp, ui::sc(ui::CAP_H), tab) {
        return r;
    }
    match m {
        WM_CREATE => {
            create(h);
            0
        }
        WM_DPICHANGED => {
            let old = ui::sc(96) as isize;
            let dpi = (wp & 0xFFFF) as isize;
            if dpi == 0 || dpi == old {
                return 0;
            }
            ui::set_dpi(dpi as u32);
            let widths: Vec<_> = lists()
                .into_iter()
                .map(|list| (list, [0, 1, 2, 3].map(|i| put(list, LVM_GETCOLUMNWIDTH, i, 0))))
                .collect();
            ui::restyle(h);
            let r = &*(lp as *const RECT);
            SetWindowPos(
                h,
                ptr::null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let mut client = RECT::default();
            GetClientRect(h, &mut client);
            ui::layout_children(client.right, client.bottom);
            // Layout normally fills the Name column; across a DPI change, scale the user's actual widths instead.
            for (list, widths) in widths {
                for (i, width) in widths.into_iter().enumerate() {
                    put(list, LVM_SETCOLUMNWIDTH, i, (width * dpi + old / 2) / old);
                }
            }
            0
        }
        // mouse buttons 4 / 5 (and keyboard media keys) arrive as APPCOMMAND_BROWSER_BACKWARD / _FORWARD
        0x0319 if matches!((lp >> 16) & 0x7FF, 1 | 2) => {
            nav(h, (lp >> 16) & 0x7FF == 1);
            1
        }
        // the list reports its button downs here: middle click on a folder row opens it in a new tab
        WM_PARENTNOTIFY if (wp & 0xFFFF) as u32 == WM_MBUTTONDOWN => {
            let mut pt: POINT = std::mem::zeroed();
            GetCursorPos(&mut pt);
            let _at = panes::enter_of(WindowFromPoint(pt));
            let list = ST.with_borrow(|st| st.list);
            if WindowFromPoint(pt) == list {
                ScreenToClient(list, &mut pt);
                let mut ht: LVHITTESTINFO = std::mem::zeroed();
                ht.pt = pt;
                let i = put(list, LVM_SUBITEMHITTEST, 0, &mut ht as *mut _ as isize);
                let dir = ST.with_borrow(|st| {
                    usize::try_from(i).ok().and_then(|i| st.rows.get(i)).filter(|r| r.is_dir()).map(|r| r.path(&st.dir))
                });
                if let Some(d) = dir {
                    tab_open(d);
                }
            }
            0
        }
        // minimized: laid out at 0 px the rail would close, and open again before the eyes of whoever brings it back
        WM_SIZE if wp == SIZE_MINIMIZED as usize => 0,
        WM_SIZE => {
            ui::layout_children((lp & 0xFFFF) as i32, ((lp >> 16) & 0xFFFF) as i32);
            InvalidateRect(h, ptr::null(), 0);
            0
        }
        WM_PAINT => {
            ui::paint_status(h);
            0
        }
        WM_COPYDATA => {
            let c = &*(lp as *const windows_sys::Win32::System::DataExchange::COPYDATASTRUCT);
            if c.dwData != TAB_MAGIC || c.lpData.is_null() {
                return 0;
            }
            let s: Vec<u16> = std::slice::from_raw_parts(c.lpData as *const u8, c.cbData as usize)
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            // later: a slow folder must not hold up the sender
            PostMessageW(h, WM_TAB, Box::into_raw(Box::new(String::from_utf16_lossy(&s))) as usize, 0);
            1
        }
        WM_TAB => {
            let s = Box::from_raw(wp as *mut String);
            if let Some((dir, name)) = parse_tab(s.strip_suffix('\0').unwrap_or(&s)) {
                tab_new();
                load(h, dir);
                if let Some(n) = name {
                    select_row(&n);
                }
                if IsIconic(h) != 0 {
                    ShowWindow(h, SW_RESTORE);
                }
                SetForegroundWindow(h);
            }
            0
        }
        ui::WM_UI => {
            match wp {
                ui::PANE_FRONT => fronted(h),
                ui::TAB_SHOW => {
                    let n = ST.with_borrow(|st| st.tabs.len());
                    if (lp as usize) < n {
                        tab_select(h, lp as usize);
                    }
                }
                ui::TAB_CLOSE => tab_close_at(h, lp as usize),
                ui::TAB_REORDER => tab_reorder(h, (lp as usize) >> 16, (lp as usize) & 0xFFFF),
                ui::TAB_TEAR => tab_tear(h, lp as usize),
                ui::PART_MENU => arrow_menu(h, lp as usize),
                ui::RAIL_GO if ui::nav_path(lp as usize).is_some_and(|p| p.as_os_str() == ui::MAPDRIVE) => {
                    map_drive_dialog(h)
                }
                ui::RAIL_GO => {
                    if let Some(p) = ui::nav_path(lp as usize) {
                        if is_bin(&p) {
                            activate(h, p, true);
                        } else {
                            load(h, p);
                        }
                    }
                } // a folder in the left pane
                ui::PART_GO => {
                    if let Some(p) = ui::crumb_path(lp as usize) {
                        load(h, p);
                    }
                } // a part of the path in the address pill
                _ => {}
            }
            0
        }
        // WM_DEVICECHANGE: a drive came or went (device tree changed, arrival, removal): debounce so bus resets don't stall (#186)
        0x0219 if matches!(wp, 0x0007 | 0x8000 | 0x8004) => {
            SetTimer(h, DRIVES, 400, None);
            1
        }
        WM_NOTIFY => notify(h, lp),
        shellwin::WM_SHELL_SELECT => {
            shell_select(h, *Box::from_raw(lp as *mut PathBuf));
            0
        }
        WM_ICON => {
            list::icon_came(wp, |list, i| _ = put(list, LVM_REDRAWITEMS, i, i as isize));
            0
        }
        git::WM_GIT => {
            if let Some(pane) = git::answered(h, wp) {
                let _at = panes::enter(pane);
                InvalidateRect(ST.with_borrow(|st| st.list), ptr::null(), 0);
            }
            0
        }
        // the branch in the status line: its menu
        WM_LBUTTONUP if ui::on_git(h, lp) => {
            git::popup(h);
            0
        }
        WM_DIRSIZE => {
            let (era, name, n) = *Box::from_raw(wp as *mut (usize, String, u64));
            if let Some(pane) = GEN.pane(era) {
                let _at = panes::enter(pane);
                let (list, row) = ST.with_borrow_mut(|st| {
                    (
                        st.list,
                        st.rows.iter_mut().position(|r| r.is_dir() && r.name == name).inspect(|&i| st.rows[i].size = n),
                    )
                });
                if let Some(i) = row {
                    put(list, LVM_REDRAWITEMS, i, i as isize);
                }
            }
            0
        }
        WM_THUMB => {
            let (era, row, bmp) = *Box::from_raw(wp as *mut (usize, usize, isize));
            if let Some(pane) = GEN.pane(era) {
                let _at = panes::enter(pane);
                let (list, himl) = ST.with_borrow(|st| (st.list, st.himl));
                let idx = ImageList_Add(himl as _, bmp as _, ptr::null_mut());
                let ok = idx >= 0 && ST.with_borrow_mut(|st| st.rows.get_mut(row).map(|r| r.thumb = idx).is_some());
                if ok {
                    put(list, LVM_REDRAWITEMS, row, row as isize);
                }
            }
            windows_sys::Win32::Graphics::Gdi::DeleteObject(bmp as _);
            0
        }
        WM_GO => {
            let (edit, list) = ST.with_borrow(|st| (st.edit, st.list));
            if wp == 13 {
                let mut buf = vec![0u16; GetWindowTextLengthW(edit) as usize + 1];
                let n = GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32) as usize;
                let text = String::from_utf16_lossy(&buf[..n]);
                let text = text.trim().trim_matches('"');
                let query = if ui::asking() { Some(text.trim_start_matches('?')) } else { text.strip_prefix('?') };
                if let Some(q) = query {
                    if !q.trim().is_empty() {
                        search(h, q.trim());
                        SetFocus(list);
                        return 0;
                    } // keep the query in the bar
                } else if is_this_pc_address(text) || text.eq_ignore_ascii_case(pc_label()) {
                    load(h, THIS_PC.into());
                } else {
                    let p = PathBuf::from(text);
                    // the first page's field also takes a file's name
                    if here() == Place::Home && !text.is_empty() && !p.has_root() && !text.contains(['\\', '/']) {
                        search(h, text);
                        SetFocus(list);
                        return 0;
                    }
                    // also a .zip, a path inside one, and \\server\share that asks for a login
                    if !text.is_empty() {
                        go(h, p, false, true);
                    }
                }
            }
            SetWindowTextW(edit, w(&address_text(&heading())).as_ptr()); // also undoes Esc
            SetFocus(list);
            0
        }
        WM_TIMER if wp == DRIVES => {
            KillTimer(h, DRIVES);
            jobs::clear_seek_cache();
            ui::nav_refresh();
            for _at in panes::each() {
                if showing_drives() {
                    reload(h);
                }
            }
            0
        }
        WM_TIMER if wp == pane::TIMER => {
            pane::tick(h);
            0
        }
        WM_TIMER if ui::is_selection_status_timer(wp) => {
            ui::selection_status_tick(h);
            0
        }
        WM_TIMER if wp == WATCH => {
            for _at in panes::each() {
                if !listing::leaving() {
                    refresh_if_changed(h);
                    git::tick(h);
                }
            }
            if !listing::leaving() && recents::tick(&cur_dir()) {
                ui::nav_refresh_recents();
            }
            0
        }
        WM_DESTROY => {
            save_place(h);
            pane::close();
            shellwin::revoke();
            PostQuitMessage(0);
            0
        }
        _ => list::message(h, m, wp, lp),
    }
}

unsafe fn create(h: HWND) {
    ui::set_dpi(GetDpiForWindow(h));
    ui::dark_title(h);
    let child = |class: &str, style: u32, parent: HWND| {
        let class = w(class);
        let (inst, style) = (GetModuleHandleW(ptr::null()), WS_CHILD | WS_VISIBLE | style);
        CreateWindowExW(0, class.as_ptr(), ptr::null(), style, 0, 0, 0, 0, parent, 0 as _, inst, ptr::null())
    };
    // the chrome (tabs, toolbar, address pill) is one painted window; the address box is a real edit inside its pill
    let tab = child("RxChrome", WS_CLIPCHILDREN, h);
    ui::nav_init(child("RxNav", 0, h));
    home::create(h);
    let edit = child("EDIT", ES_AUTOHSCROLL as u32, tab);
    EDIT_OLD.store(SetWindowLongPtrW(edit, GWLP_WNDPROC, edit_proc as *const () as isize), Relaxed);
    // Warm up heavy first-use caches/DLLs (icons.bin, WSL check, shell icon list, OLE/COM) off the UI thread
    // so the first folder navigation and first right-click feel as fast as subsequent ones.
    std::thread::spawn(|| {
        let _ = icons::of("a.rs", false, 0);
        let _ = winrust_common::wsl::available();
        let _ = type_icon(Path::new("a.txt"), false);
        let _ = type_icon(Path::new("a"), true);
        let _ = windows::Win32::System::Ole::OleInitialize(None);
        windows::Win32::System::Ole::OleUninitialize();
    });
    let list = list::create(h, LVS_REPORT | LVS_OWNERDATA);
    let _ = ICON_TX.set(start_icons(h as isize));
    SetTimer(h, WATCH, 1500, None);
    let _ = TX.set(sh::start_thumbs(h as isize));
    browser_list(list, edit);
    pane::init(h);
    let (start, pick) = window_target();
    ST.with_borrow_mut(|st| {
        (st.list, st.tab, st.edit) = (list, tab, edit);
        st.tabs = vec![start.clone()]; // named while it is being read
    });
    ui::place_edit(tab);
    let _ = sh::register_drop(list as _, h as isize);
    let _ = sh::register_drop(ui::nav_window() as _, h as isize); // drops onto the left pane's folders
    let _ = sh::register_tab_drop(tab as _, h as isize); // files dropped onto a tab go to its folder
    load(h, start);
    // the list is still 0x0 here, so scrolling to the row now is lost: select it once the window is shown and sized
    if let Some(name) = pick {
        PostMessageW(h, WM_SELECT, Box::into_raw(Box::new(name)) as usize, 0);
    }
}

unsafe fn notify(h: HWND, lp: LPARAM) -> LRESULT {
    let nm = &*(lp as *const NMHDR);
    let _at = panes::enter_of(nm.hwndFrom);
    // a request in the middle of a change to ST (the shell is asked for an icon) does without the list
    let list = ST.with(|c| c.try_borrow().map_or(ptr::null_mut(), |st| st.list));
    if nm.hwndFrom == list
        && listing::leaving()
        && let Some(answer) = refuses(nm)
    {
        return answer;
    }
    match nm.code {
        NM_CUSTOMDRAW if nm.hwndFrom == list => return ui::list_draw(lp), // the rows are painted by hand
        LVN_ITEMCHANGED | LVN_ODSTATECHANGED if nm.hwndFrom == list => ui::selection_status_dirty(h),
        LVN_GETDISPINFOW => list::fill_in(lp, false, |icon| icon),
        LVN_ODFINDITEMW if nm.hwndFrom == list => return list::find(lp, false),
        // single-click mode: Ctrl / Shift clicks (2 | 4) only extend the selection
        LVN_ITEMACTIVATE if (*(lp as *const NMITEMACTIVATE)).uKeyFlags & 6 != 0 && single_click() => {}
        LVN_ITEMACTIVATE => list::activated(h, lp),
        // a double click on empty space (a single one in single-click mode) goes up one folder, like QTTabBar (#139)
        NM_CLICK | NM_DBLCLK
            if nm.hwndFrom == list
                && (*(lp as *const NMITEMACTIVATE)).iItem < 0
                && (nm.code == NM_CLICK) == single_click() =>
        {
            commands::post(h, Command::Up);
        }
        NM_RCLICK if nm.hwndFrom == list => {
            right_click(h, list, lp);
            return 1; // else WM_CONTEXTMENU opens a second menu (#262)
        }
        LVN_COLUMNCLICK if !showing_drives() => {
            let c = (*(lp as *const NMLISTVIEW)).iSubItem as usize;
            let asc = if SORT_COL.load(Relaxed) == c { !SORT_ASC.load(Relaxed) } else { true };
            SORT_COL.store(c, Relaxed);
            SORT_ASC.store(asc, Relaxed);
            for _at in panes::each() {
                sort_again(h);
            }
        }
        LVN_BEGINDRAG => {
            if let Some(paths) = list::dragged(h).filter(|p| !p.is_empty()) {
                let _ = sh::drag(h, list as _, &paths, None);
                ops::refresh(h);
            }
        }
        LVN_KEYDOWN => list::key(h, lp, false),
        LVN_BEGINLABELEDITW if !list::name_box(lp, false, list::name_proc) => return 1,
        LVN_ENDLABELEDITW => list::named(h, lp, false),
        _ => {}
    }
    0
}

unsafe fn right_click(h: HWND, list: HWND, lp: LPARAM) {
    if showing_drives() {
        let i = (*(lp as *const NMITEMACTIVATE)).iItem as isize;
        if let Some(drive) = drive_at(i) {
            let menu = CreatePopupMenu();
            menu::item(
                menu,
                1,
                "\u{E838}",
                t!("Открыть", "Open", ja: "開く", pt: "Abrir", zh: "打开", es: "Abrir", de: "Öffnen", fr: "Ouvrir", tr: "Aç", tw: "開啟", ko: "열기"),
                false,
            );
            commands::item(menu, Command::Properties, true, false);
            let cleanup = cleanup_drive(&drive);
            if cleanup.is_some() {
                menu::item(menu, MENU_CLEAN_DISK as usize, "\u{E7B8}", winrust_common::disk_cleanup::label(), false);
            }
            match menu::track(h, menu) {
                1 => load(h, drive),
                id if id == Command::Properties.id() as i32 => properties(&[drive]),
                id if id == MENU_CLEAN_DISK as i32 => {
                    if let Some(letter) = cleanup {
                        winrust_common::disk_cleanup::open(h, letter);
                    }
                }
                _ => {}
            }
        } else {
            bg_menu(h, None);
        }
        return;
    }
    let (_, dir, paths) = selected();
    if !paths.is_empty() {
        let mut at = (*(lp as *const NMITEMACTIVATE)).ptAction;
        ClientToScreen(list, &mut at);
        item_menu(h, &dir, &paths, Some(at));
    } else {
        bg_menu(h, None);
    }
}

// ---------- its lists ----------

/// What a list needs in a folder window: thumbnails, the columns, our look and the preview under the pointer.
pub unsafe fn browser_list(list: HWND, edit: HWND) {
    unsafe {
        let himl = ImageList_Create(THUMB, THUMB, ILC_COLOR32, 64, 64);
        put(list, LVM_SETIMAGELIST, LVSIL_NORMAL as usize, himl as isize);
        put(list, LVM_SETICONSPACING, 0, ((grid_row_height(list) as isize) << 16) | (THUMB as isize + 24));
        ST.with_borrow_mut(|st| st.himl = himl as isize);
        // the same columns, in the same order, as Explorer's details view
        col(
            list,
            0,
            t!("Имя", "Name", ja: "名前", pt: "Nome", zh: "名称", es: "Nombre", fr: "Nom", tr: "Ad", tw: "名稱", ko: "이름"),
            ui::sc(360),
            false,
        );
        col(
            list,
            1,
            t!("Дата изменения", "Date modified", ja: "更新日時", pt: "Modificado", zh: "修改日期", es: "Fecha de modificación", de: "Änderungsdatum", fr: "Date de modification", tr: "Değiştirilme tarihi", tw: "修改日期"),
            ui::sc(160),
            false,
        );
        col(
            list,
            2,
            t!("Тип", "Type", ja: "種類", pt: "Tipo", zh: "类型", es: "Tipo", de: "Typ", tr: "Tür", tw: "類型", ko: "유형"),
            ui::sc(140),
            false,
        );
        col(
            list,
            3,
            t!("Размер", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小", es: "Tamaño", de: "Größe", fr: "Taille", tr: "Boyut", tw: "大小", ko: "크기"),
            ui::sc(128),
            true,
        );
        ui::style_browser_list(list, edit);
        if single_click() {
            put(list, LVM_SETEXTENDEDLISTVIEWSTYLE, LVS_EX_ONECLICKACTIVATE as usize, LVS_EX_ONECLICKACTIVATE as isize);
        }
        preview::attach(list);
    }
}

pub fn list_view(list: HWND, drives: bool) {
    ensure_small_icon_list(list);
    ui::drive_columns(list, drives);
    let thumbs = ST.with_borrow(|st| st.thumbs) && !drives;
    let mode = if thumbs || drives { LV_VIEW_ICON } else { LV_VIEW_DETAILS };
    if put(list, LVM_GETVIEW, 0, 0) != mode as isize {
        ui::row_height(list, !thumbs && !drives);
        put(list, LVM_SETVIEW, mode as usize, 0);
    }
    if drives {
        unsafe { ui::fit_drive_grid(list) };
    } else if thumbs {
        let (width, height) = (THUMB + 24, grid_row_height(list));
        put(list, LVM_SETICONSPACING, 0, ((height as isize) << 16) | width as isize);
    }
}

/// Puts a folder that was read into the list and the active tab.
pub fn show(h: HWND, dir: PathBuf, l: Listing, trail: bool) {
    let Listing { place, rows, changed, .. } = l.in_order();
    SEEN_CHANGE.set(changed);
    if panes::focused() {
        unsafe { SetWindowTextW(h, w(&label(&dir)).as_ptr()) };
    }
    let first = cur_dir().as_os_str().is_empty(); // the window has just opened
    let same = ST.with_borrow(|st| st.dir == dir); // a reload keeps the scroll (#281) and the selection
    let kept = same.then(marked);
    let way = ST.with_borrow(|st| if st.dir != dir && st.dir.starts_with(&dir) { -1 } else { 1 });
    let tab = ST.with_borrow(|st| st.tab);
    if !same {
        // an open name box means a row of the old folder
        put(ST.with_borrow(|st| st.list), LVM_CANCELEDITLABEL, 0, 0);
    }
    let (list, n) = take_in(dir.clone(), place, rows, trail);
    show_address();
    if panes::focused() {
        shellwin::navigated(&dir); // to other programs the window is where its focused pane is
    } else {
        shellwin::locate(&dir);
    }
    if first && panes::now() == panes::FIRST {
        shellwin::register(h as isize);
    }
    ui::set_search(None); // a folder again: the pill shows its path
    list_view(list, place.is_pc());
    if panes::focused() {
        ui::place_edit(tab);
    }
    tab_text(tab, 0, "", false);
    home::show(place == Place::Home);
    if !same {
        ui::entered(list, way);
    }
    reset_thumbs();
    let width = || {
        let mut r = RECT::default();
        unsafe { GetClientRect(list, &mut r) };
        r.right
    };
    let before = width();
    if let Some(kept) = kept {
        unmark(list);
        put(list, LVM_SETITEMCOUNT, n, 2); // LVSICF_NOSCROLL
        mark(list, kept);
    } else {
        put(list, LVM_DELETEALLITEMS, 0, 0);
        put(list, LVM_SETITEMCOUNT, n, 0);
    }
    // the scroll bar came or went: without this a second one appears below the columns
    if !place.is_pc() && width() != before {
        unsafe { ui::fit_columns(list) };
    }
    if !place.is_pc() {
        folder_sizes(h);
    }
    if !same {
        unsafe { ui::arrived(list) };
    }
    git::ask(h, &cur_dir());
    ui::nav_dirty(); // the pane highlights where we are
    unsafe { strip::dirty() };
}

/// What the list does not answer while another folder is on its way: opening, dragging and
/// renaming. Keys and buttons are commands, which know it themselves.
fn refuses(nm: &NMHDR) -> Option<LRESULT> {
    match nm.code {
        LVN_ITEMACTIVATE | LVN_BEGINDRAG => Some(0),
        NM_RCLICK | LVN_BEGINLABELEDITW => Some(1),
        _ => None,
    }
}

/// The keyboard went to the other pane: the title, the tabs, the address and the status line speak of this one now.
fn fronted(h: HWND) {
    let (dir, tab) = ST.with_borrow(|st| (st.dir.clone(), st.tab));
    unsafe { SetWindowTextW(h, w(&label(&dir)).as_ptr()) };
    show_address();
    ui::other_tabs();
    ui::place_edit(tab);
    tab_text(tab, 0, "", false);
    if !dir.as_os_str().is_empty() {
        shellwin::fronted(&dir); // else `show` says it once the first folder is read
    }
    ui::nav_dirty();
    unsafe { ui::status_dirty(h) };
}

/// A local folder's write time moves when something in it appears, vanishes or is renamed; polled, so no handle is held
/// that would block renaming a parent or ejecting a drive.
// shortcut: network folders (a dead share would stall the window) and FAT drives (no folder times) still need F5
unsafe fn refresh_if_changed(h: HWND) {
    let dir = cur_dir();
    if ui::searching() || listing::pending() || here() != Place::Folder || dir.to_string_lossy().starts_with(r"\\") {
        return;
    }
    let root: PathBuf = dir.components().take(2).collect();
    if unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(w(&root.to_string_lossy()).as_ptr()) } == 4 {
        return;
    } // DRIVE_REMOTE
    if changed_at(&dir) == SEEN_CHANGE.get() {
        return;
    }
    reload(h);
}

// ---------- its menus ----------

/// The menu of an empty spot of the list.
pub unsafe fn menu(h: HWND, at: Option<POINT>) {
    let target = Target { dir: cur_dir(), paths: vec![] }; // the folder, whatever is selected in it
    let at_now = commands::Context::now(false);
    let add = |m: HMENU, c: Command, checked: bool| commands::item(m, c, c.allowed(&at_now), checked);
    if here().is_pc() {
        let menu = CreatePopupMenu();
        add(menu, Command::Refresh, false);
        add(menu, Command::DualPane, panes::is_open());
        if let Some(c) = Command::from_id(menu::track_at(h, menu, at) as usize) {
            commands::act(h, c, &target);
        }
        return;
    }
    let m = CreatePopupMenu();
    let cleanup_drive = if here() != Place::Zip && !ui::searching() { cleanup_drive(&cur_dir()) } else { None };
    if let Some(drive) = cleanup_drive {
        let label = format!("{} ({drive}:)", winrust_common::disk_cleanup::label());
        menu::item(m, MENU_CLEAN_DISK as usize, "\u{E7B8}", &label, false);
        menu::sep(m);
    }
    create_items(m, &target.dir, &at_now);
    add(m, Command::DualPane, panes::is_open());
    let sort = CreatePopupMenu();
    sort_items(sort);
    menu::submenu(
        m,
        "\u{E8CB}",
        t!("Сортировка", "Sort by", ja: "並べ替え", pt: "Classificar por", zh: "排序方式", es: "Ordenar por", de: "Sortieren nach", fr: "Trier par", tr: "Sırala", tw: "排序方式"),
        sort,
    );
    menu::item(
        m,
        15,
        "\u{E91B}",
        t!("Предпросмотр при наведении", "Preview on hover", ja: "ポイントしてプレビュー", pt: "Pré-visualizar ao passar o mouse", zh: "悬停预览", es: "Vista previa al pasar el ratón", de: "Vorschau beim Zeigen", fr: "Aperçu au survol", tr: "Üzerine gelince önizle", tw: "游標懸停預覽"),
        !preview::off_marker().exists(),
    );
    add(m, Command::PreviewPane, pane::on());
    menu::item(
        m,
        46,
        "\u{E943}",
        t!("Значки для файлов кода", "Icons for code files", pt: "Ícones de arquivos de código", es: "Iconos de archivos de código"),
        icons::on(),
    );
    // the same switch as Ctrl+H, here because nobody finds the shortcut (#264)
    add(m, Command::Hidden, SHOW_HIDDEN.load(Relaxed));
    menu::item(
        m,
        13,
        "\u{E81C}",
        t!("Группировать по дате", "Group by date", ja: "日付でグループ化", pt: "Agrupar por data", zh: "按日期分组", es: "Agrupar por fecha", de: "Nach Datum gruppieren", fr: "Grouper par date", tr: "Tarihe göre grupla", tw: "依日期分組"),
        group_on(),
    );
    menu::item(
        m,
        32,
        "\u{E737}",
        t!("Все папки в одном окне", "All folders in one window", ja: "すべてのフォルダーを 1 つのウィンドウで", pt: "Todas as pastas em uma janela", zh: "所有文件夹使用同一窗口", es: "Todas las carpetas en una ventana", de: "Alle Ordner in einem Fenster", fr: "Tous les dossiers dans une seule fenêtre", tr: "Tüm klasörler tek pencerede", tw: "所有資料夾使用同一視窗"),
        single_marker().exists(),
    );
    let disk = last_items(m, &at_now);
    let branches = git::submenu().map(|(sub, list)| {
        menu::sep(m);
        menu::submenu(m, "\u{E943}", "Git", sub);
        list
    });
    let id = menu::track_at(h, m, at);
    // before Git: a branch's id is any number from 100 on
    if let Some(c) = Command::from_id(id as usize) {
        return commands::act(h, c, &target);
    }
    if id == MENU_CLEAN_DISK as i32 {
        if let Some(drive) = cleanup_drive {
            winrust_common::disk_cleanup::open(h, drive);
        }
        return;
    }
    if branches.is_some_and(|b| git::picked(h, id, &b)) {
        return;
    }
    match id {
        20..=23 => SORT_COL.store(id as usize - 20, Relaxed), // the reload below sorts again
        30 | 31 => SORT_ASC.store(id == 30, Relaxed),
        13 => flip_marker(&group_marker()),
        14 => flip_marker(&mixed_marker()),
        15 => flip_marker(&preview::off_marker()),
        46 => icons::toggle(),
        32 => flip_marker(&single_marker()),
        id if id == MENU_DISK as i32 => open_disk(disk, &target.dir),
        _ => {}
    }
    if id != 0 {
        ops::refresh(h); // the order, the headings and the icons are the same in both panes
    }
}

/// The folders in the path part `i`, to step aside without going back. After the house: the drives.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn arrow_menu(h: HWND, i: usize) {
    let Some((dir, r)) = ui::arrow(i) else { return };
    let pc = is_pc(&dir);
    let mut dirs: Vec<(String, PathBuf)> = if pc {
        ui::drive_rows().into_iter().map(|d| (d.shown(false), d.path(&dir))).collect()
    } else {
        listing::read(&dir)
            .map_or(vec![], |l| l.rows)
            .into_iter()
            .filter(Row::is_dir)
            .map(|r| (r.shown(false), r.path(&dir)))
            .collect()
    };
    dirs.truncate(60); // a menu longer than the screen helps nobody: the folder itself is one click away
    if dirs.is_empty() {
        return;
    }
    let m = CreatePopupMenu();
    for (k, (name, _)) in dirs.iter().enumerate() {
        menu::item(m, k + 1, if pc { "\u{EDA2}" } else { "\u{E8B7}" }, name, false);
    }
    let tab = ST.with_borrow(|st| st.tab);
    ui::arrow_open(i as i32);
    InvalidateRect(tab, ptr::null(), 0);
    let mut at = POINT { x: r.left, y: r.bottom + ui::sc(4) };
    ClientToScreen(tab, &mut at);
    let id = menu::track_at(h, m, Some(at));
    ui::arrow_open(-1);
    InvalidateRect(tab, ptr::null(), 0);
    if id > 0
        && let Some((_, p)) = dirs.into_iter().nth(id as usize - 1)
    {
        load(h, p);
    }
}

/// What the folder is sorted by, under its button.
#[allow(unsafe_op_in_unsafe_fn)]
pub unsafe fn sort_menu(h: HWND) {
    let m = CreatePopupMenu();
    sort_items(m);
    let id = menu::track_at(h, m, None) as usize;
    match id {
        20..=23 => SORT_COL.store(id - 20, Relaxed),
        30 | 31 => SORT_ASC.store(id == 30, Relaxed),
        14 => flip_marker(&mixed_marker()),
        _ => return,
    }
    ops::refresh(h); // both panes have the same order
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn sort_items(sort: HMENU) {
    let (col, asc) = (SORT_COL.load(Relaxed), SORT_ASC.load(Relaxed));
    // columns of sort_rows: 0 name, 1 modified, 2 type, 3 size
    let cols = [
        (
            0usize,
            "\u{E8D2}",
            t!("По имени", "Name", ja: "名前", pt: "Nome", zh: "名称", es: "Nombre", fr: "Nom", tr: "Ad", tw: "名稱"),
        ),
        (
            1,
            "\u{E787}",
            t!("По дате изменения", "Date modified", ja: "更新日時", pt: "Modificado", zh: "修改日期", es: "Fecha de modificación", de: "Änderungsdatum", fr: "Date de modification", tr: "Değiştirilme tarihi", tw: "修改日期"),
        ),
        (
            2,
            "\u{E7C3}",
            t!("По типу", "Type", ja: "種類", pt: "Tipo", zh: "类型", es: "Tipo", de: "Typ", tr: "Tür", tw: "類型"),
        ),
        (
            3,
            "\u{E9D9}",
            t!("По размеру", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小", es: "Tamaño", de: "Größe", fr: "Taille", tr: "Boyut", tw: "大小"),
        ),
    ];
    for (c, glyph, lbl) in cols {
        menu::item(sort, 20 + c, glyph, lbl, col == c);
    }
    menu::sep(sort);
    menu::item(
        sort,
        30,
        "\u{E74A}",
        t!("По возрастанию", "Ascending", ja: "昇順", pt: "Crescente", zh: "升序", es: "Ascendente", de: "Aufsteigend", fr: "Croissant", tr: "Artan", tw: "遞增"),
        asc,
    );
    menu::item(
        sort,
        31,
        "\u{E74B}",
        t!("По убыванию", "Descending", ja: "降順", pt: "Decrescente", zh: "降序", es: "Descendente", de: "Absteigend", fr: "Décroissant", tr: "Azalan", tw: "遞減"),
        !asc,
    );
    menu::sep(sort);
    menu::item(
        sort,
        14,
        "\u{E8B7}",
        t!("Папки сверху", "Folders first", ja: "フォルダーを先頭に表示", pt: "Pastas primeiro", zh: "文件夹优先", es: "Carpetas primero", de: "Ordner zuerst", fr: "Dossiers en premier", tr: "Önce klasörler", tw: "資料夾優先"),
        !mixed_marker().exists(),
    );
}

// ---------- the address box ----------

const WM_GO: u32 = WM_APP + 1; // address bar: Enter (wp 13) / Esc (wp 27)

static EDIT_OLD: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Address bar subclass: Enter / Esc go to the main window, everything else is the normal edit control.
unsafe extern "system" fn edit_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if matches!(wp, 13 | 27) && matches!(m, WM_KEYDOWN | WM_CHAR) {
            if m == WM_KEYDOWN {
                PostMessageW(GetAncestor(h, GA_ROOT), WM_GO, wp, 0);
            }
            return 0; // WM_CHAR swallowed so there is no beep
        }
        if m == WM_CHAR && wp == 0x7F {
            delete_word(h);
            return 0;
        }
        CallWindowProcW(
            std::mem::transmute::<isize, WNDPROC>(EDIT_OLD.load(std::sync::atomic::Ordering::Relaxed)),
            h,
            m,
            wp,
            lp,
        )
    }
}

// ---------- where it was, and what it is asked to show ----------

/// Where the file manager window was when it last closed: %APPDATA%\rust-explorer\window.txt, `max|normal left top right bottom`
/// (the restored rectangle, so un-maximizing goes back to the size it had).
fn place_file() -> PathBuf {
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join(r"rust-explorer\window.txt")
}

fn parse_place(s: &str) -> Option<(bool, RECT)> {
    let mut it = s.split_whitespace();
    let max = match it.next()? {
        "max" => true,
        "normal" => false,
        _ => return None,
    };
    let n: Vec<i32> = it.map(str::parse).collect::<Result<_, _>>().ok()?;
    let [left, top, right, bottom] = n[..] else { return None };
    (right - left >= 200 && bottom - top >= 150).then_some((max, RECT { left, top, right, bottom })) // junk or a collapsed window: default size
}

fn save_place(h: HWND) {
    let mut wp: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
    wp.length = size_of::<WINDOWPLACEMENT>() as u32;
    if unsafe { GetWindowPlacement(h, &mut wp) } == 0 {
        return;
    }
    let r = wp.rcNormalPosition;
    let f = place_file();
    let _ = fs::create_dir_all(f.parent().unwrap_or(&f));
    let _ = fs::write(
        f,
        format!(
            "{} {} {} {} {}",
            if wp.showCmd == SW_SHOWMAXIMIZED as u32 { "max" } else { "normal" },
            r.left,
            r.top,
            r.right,
            r.bottom
        ),
    );
    let _ = fs::write(sort_file(), format!("{} {}", SORT_COL.load(Relaxed), SORT_ASC.load(Relaxed) as u8));
}

/// The file manager's sort order: %APPDATA%\rust-explorer\sort.txt, `column ascending` (columns of sort_rows, 1 = ascending).
fn sort_file() -> PathBuf {
    place_file().with_file_name("sort.txt")
}

fn parse_sort(s: &str) -> Option<(usize, bool)> {
    let (c, a) = s.trim().split_once(' ')?;
    let c: usize = c.parse().ok()?;
    (c <= 3).then_some((c, a == "1"))
}

/// The saved place, if it is still on a monitor (one may have been unplugged since).
fn saved_place() -> Option<(bool, RECT)> {
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromRect};
    let (max, r) = parse_place(&fs::read_to_string(place_file()).ok()?)?;
    (!unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONULL) }.is_null()).then_some((max, r))
}

fn window_target() -> (PathBuf, Option<String>) {
    if namespace_target().as_deref().is_some_and(is_this_pc_address) {
        (THIS_PC.into(), None)
    } else if env::args().skip(1).all(|a| a == "--new-window") {
        (HOME.into(), None)
    } else {
        start_target()
    }
}

const WM_TAB: u32 = WM_APP + 10; // wp = Box<String>: "folder\0file to select" from another rust-explorer that gave way to this window

const TAB_MAGIC: usize = 0x5258_5441; // WM_COPYDATA's dwData for it

fn parse_tab(s: &str) -> Option<(PathBuf, Option<String>)> {
    let (dir, name) = s.split_once('\0')?;
    (!dir.is_empty()).then(|| (dir.into(), (!name.is_empty()).then(|| name.to_string())))
}

/// Hands this start's folder to the open window as a new tab; false = there is none, or it does not answer.
pub fn give_to_open_window() -> bool {
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    let (dir, name) = window_target();
    let dir = if is_pc(&dir) || sh::is_portable(&dir) { dir } else { std::path::absolute(&dir).unwrap_or(dir) };
    let text = w(&format!("{}\0{}", dir.display(), name.unwrap_or_default()));
    unsafe {
        let open = FindWindowW(w("RustExplorer").as_ptr(), ptr::null());
        if open.is_null() {
            return false;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(open, &mut pid);
        AllowSetForegroundWindow(pid);
        let c = COPYDATASTRUCT { dwData: TAB_MAGIC, cbData: (text.len() * 2) as u32, lpData: text.as_ptr() as *mut _ };
        let mut r = 0usize;
        SendMessageTimeoutW(open, WM_COPYDATA, 0, &c as *const _ as isize, SMTO_ABORTIFHUNG, 3000, &mut r) != 0
            && r == 1
    }
}

/// Another app asked the shell to show `p` in a folder window (SHOpenFolderAndSelectItems): open its folder here, select it, come to front.
fn shell_select(h: HWND, p: PathBuf) {
    let (Some(dir), Some(name)) = (p.parent(), p.file_name()) else { return };
    if !heading().as_os_str().eq_ignore_ascii_case(dir.as_os_str()) {
        load(h, dir.to_path_buf());
    }
    select_row(&name.to_string_lossy());
    unsafe {
        if IsIconic(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        }
        SetForegroundWindow(h);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn window_place_parses_and_rejects_junk() {
        let (max, r) = super::parse_place("max 10 20 1010 680").unwrap();
        assert!(max);
        assert_eq!((r.left, r.top, r.right, r.bottom), (10, 20, 1010, 680));
        assert!(!super::parse_place("normal -1900 5 -900 700").unwrap().0); // a monitor left of the primary
        assert!(super::parse_place("max 0 0 50 50").is_none()); // collapsed
        assert!(super::parse_place("max 0 0 800").is_none());
        assert!(super::parse_place("big 0 0 800 600").is_none());
        assert!(super::parse_place("").is_none());
        assert_eq!(super::parse_sort("1 0\n"), Some((1, false)));
        assert_eq!(super::parse_sort("3 1"), Some((3, true)));
        assert!(super::parse_sort("9 1").is_none() && super::parse_sort("").is_none());
    }

    #[test]
    fn a_tab_request_names_the_folder_and_the_file() {
        assert_eq!(super::parse_tab("C:\\a\0b.txt"), Some(("C:\\a".into(), Some("b.txt".into()))));
        assert_eq!(super::parse_tab("C:\\a\0"), Some(("C:\\a".into(), None)));
        assert_eq!(super::parse_tab("\0b"), None);
        assert_eq!(super::parse_tab("junk"), None);
    }
}
