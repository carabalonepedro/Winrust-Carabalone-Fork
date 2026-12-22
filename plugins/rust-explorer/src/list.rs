//! What the desktop's icon list and the lists of a folder window have in common: how a row gets its text and icon, the keys,
//! opening, dragging out, the name box, and the messages both windows take the same way. What differs stays in the two
//! windows (desk.rs, window.rs).
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;

static LABEL_OLD: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0); // the rename box (only one exists at a time)

/// The list of the pane the code is in. `view`: how it starts, and LVS_OWNERDATA if its rows are ours.
pub unsafe fn create(h: HWND, view: u32) -> HWND {
    let inst = GetModuleHandleW(ptr::null());
    let list = CreateWindowExW(
        0,
        w("SysListView32").as_ptr(),
        ptr::null(),
        WS_CHILD | WS_CLIPSIBLINGS | WS_VISIBLE | view | LVS_EDITLABELS | LVS_SHOWSELALWAYS | LVS_SHAREIMAGELISTS,
        0,
        0,
        0,
        0,
        h,
        0 as _,
        inst,
        ptr::null(),
    );
    put(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as isize);
    ensure_small_icon_list(list);
    panes::adopt(list);
    list
}

/// Whether `m` says the look of our windows changed; the new one is in use already.
pub fn look_changed(m: u32, wp: WPARAM) -> bool {
    let style = m == winrust_common::style::msg();
    let windows =
        (m == WM_THEMECHANGED || (m == WM_SETTINGCHANGE && wp == 0)) && winrust_common::style::refresh_windows_look();
    if style {
        winrust_common::style::reload(); // the topbar switched the WinRust style
    }
    style || windows
}

/// The messages both windows take the same way.
pub unsafe fn message(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_DRAWITEM | WM_MEASUREITEM if menu::message(h, m, lp) => 1,
        WM_INITMENUPOPUP => {
            let result = sh::menu_msg(m, wp, lp);
            if menu::themed_shell_active() {
                menu::init_shell_popup(wp as HMENU);
            }
            result.unwrap_or_else(|| DefWindowProcW(h, m, wp, lp))
        }
        WM_MENUCHAR if menu::themed_shell_active() => sh::menu_msg(m, wp, lp)
            .filter(|&r| r != 0)
            .or_else(|| menu::menu_char(lp as HMENU, wp as u16))
            .unwrap_or_else(|| DefWindowProcW(h, m, wp, lp)),
        WM_DRAWITEM | WM_MEASUREITEM => sh::menu_msg(m, wp, lp).unwrap_or_else(|| DefWindowProcW(h, m, wp, lp)),
        commands::WM_RUN => {
            if let Some(c) = Command::from_id(wp) {
                commands::run(h, c);
            }
            0
        }
        WM_SETFOCUS => {
            SetFocus(ST.with_borrow(|st| st.list));
            0
        }
        WM_APP => {
            ops::refresh(h);
            0
        }
        WM_SELECT => {
            select_row(&Box::from_raw(wp as *mut String));
            0
        }
        WM_JOB => {
            let err = *Box::from_raw(wp as *mut Option<String>);
            ops::refresh(h);
            ui::status_dirty(h);
            if let Some(e) = err {
                MessageBoxW(h, w(&e).as_ptr(), w("WinRust Explorer").as_ptr(), MB_ICONWARNING);
            }
            0
        }
        listing::WM_LISTED => {
            listed(h, wp, *Box::from_raw(lp as *mut std::io::Result<Listing>));
            0
        }
        WM_TIMER if let Some(pane) = listing::timer(listing::SLOW, wp) => {
            let _at = panes::enter(pane);
            listing::slow(h);
            0
        }
        WM_TIMER if let Some(pane) = listing::timer(listing::HELD, wp) => {
            let _at = panes::enter(pane);
            KillTimer(h, wp);
            if let Some((id, got)) = listing::held() {
                listed(h, id, got);
            }
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

// ---------- WM_NOTIFY ----------

/// LVN_GETDISPINFO. `icon`: the index in the list's own image list for one of the system's.
pub unsafe fn fill_in(lp: LPARAM, desktop: bool, icon: impl Fn(i32) -> i32) {
    let it = &mut (*(lp as *mut NMLVDISPINFOW)).item;
    // a request that arrives while ST is borrowed is skipped; the list repaints later
    ST.with(|c| {
        let Ok(mut st) = c.try_borrow_mut() else { return };
        let State { dir, rows, thumbs, himl, .. } = &mut *st;
        let Some(i) = usize::try_from(it.iItem).ok() else { return };
        let Some(r) = rows.get_mut(i) else { return };
        if it.mask & LVIF_TEXT != 0 && it.cchTextMax > 0 {
            let s = if it.iSubItem == 0 {
                r.shown(desktop)
            } else if r.kind == Kind::Drive {
                ui::drive_text(&r.name, it.iSubItem)
            } else if r.is_heading() {
                String::new()
            } else {
                match it.iSubItem {
                    1 => date_text(r.time),
                    2 if r.cloud => format!(
                        "{} ({})",
                        type_text(&r.name, r.is_dir()),
                        t!("в облаке", "online only", pt: "só na nuvem", es: "solo en línea")
                    ),
                    2 => type_text(&r.name, r.is_dir()),
                    _ if r.is_dir() && r.size == 0 => String::new(),
                    _ => size_text(r.size),
                }
            };
            let u: Vec<u16> = s.encode_utf16().take(it.cchTextMax as usize - 1).collect();
            ptr::copy_nonoverlapping(u.as_ptr(), it.pszText, u.len());
            *it.pszText.add(u.len()) = 0;
        }
        if r.is_heading() {
            if it.mask & LVIF_IMAGE != 0 {
                it.iImage = I_IMAGENONE;
            }
            return;
        }
        if it.mask & LVIF_IMAGE != 0 && *thumbs && r.kind != Kind::Drive {
            if r.thumb == -2 {
                r.thumb = -1;
                if let Some(t) =
                    icons::of(&r.name, r.is_dir(), r.size).filter(|_| !winrust_common::style::style().own())
                {
                    let b = icons::bitmap(t, THUMB, THUMB / 6);
                    r.thumb = ImageList_Add(*himl as _, b, ptr::null_mut());
                    windows_sys::Win32::Graphics::Gdi::DeleteObject(b);
                } else if let Some(tx) = TX.get() {
                    let _ = tx.send((GEN.get(), i, r.path(dir)));
                }
            }
            it.iImage = if r.thumb >= 0 { r.thumb } else { I_IMAGENONE };
        } else if it.mask & LVIF_IMAGE != 0 {
            if r.icon < 0 {
                r.icon = icon_now(&r.path(dir), r.is_dir());
            }
            it.iImage = icon(r.icon);
        }
    });
}

/// LVN_ODFINDITEM.
pub unsafe fn find(lp: LPARAM, desktop: bool) -> LRESULT {
    // typing a name in the list selects the matching row (#130); -1 = no match, the selection stays
    let f = &*(lp as *const NMLVFINDITEMW);
    if f.lvfi.flags & (LVFI_STRING | LVFI_PARTIAL) == 0 || f.lvfi.psz.is_null() {
        return -1;
    }
    let mut n = 0;
    while *f.lvfi.psz.add(n) != 0 {
        n += 1;
    }
    let typed = String::from_utf16_lossy(std::slice::from_raw_parts(f.lvfi.psz, n));
    let start = usize::try_from(f.iStart).unwrap_or(0);
    let hit = ST.with(|c| c.try_borrow().ok().and_then(|st| row::find(&st.rows, start, &typed, desktop)));
    hit.map_or(-1, |i| i as LRESULT)
}

/// LVN_ITEMACTIVATE: a row is opened.
pub unsafe fn activated(h: HWND, lp: LPARAM) {
    let a = &*(lp as *const NMITEMACTIVATE);
    let i = a.iItem;
    let hit = ST.with_borrow(|st| {
        usize::try_from(i)
            .ok()
            .and_then(|i| st.rows.get(i))
            .filter(|r| !r.is_heading())
            .map(|r| (r.path(&st.dir), r.is_dir()))
    });
    if let Some((p, is_dir)) = hit {
        activate(h, p, is_dir);
    }
}

/// LVN_KEYDOWN.
pub unsafe fn key(h: HWND, lp: LPARAM, desktop: bool) {
    let vk = (*(lp as *const NMLVKEYDOWN)).wVKey as u32;
    let down = |vk: u16| GetKeyState(vk as i32) < 0;
    if let Some(c) = commands::key(vk, down(VK_CONTROL), down(VK_SHIFT), desktop) {
        commands::run(h, c);
    }
}

/// LVN_BEGINDRAG: the selected files, real ones even out of a zip. None: they could not be had, and the user was told.
pub fn dragged(h: HWND) -> Option<Vec<PathBuf>> {
    real_paths(&selected().2).map_err(|e| warn(h, &e)).ok()
}

/// LVN_BEGINLABELEDIT: the name without its ending is selected. False: this row has no name to change.
pub unsafe fn name_box(
    lp: LPARAM,
    desktop: bool,
    proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
) -> bool {
    let end = ST.with_borrow(|st| {
        usize::try_from((*(lp as *const NMLVDISPINFOW)).item.iItem)
            .ok()
            .and_then(|i| st.rows.get(i))
            .filter(|r| r.is_file_item())
            .map(|r| r.stem_end(desktop))
    });
    let Some(end) = end else { return false }; // a drive, a heading or the Recycle Bin
    let e = SendMessageW(ST.with_borrow(|st| st.list), LVM_GETEDITCONTROL, 0, 0) as HWND;
    if e != 0 as HWND {
        LABEL_OLD.store(
            SetWindowLongPtrW(e, GWLP_WNDPROC, proc as *const () as isize),
            std::sync::atomic::Ordering::Relaxed,
        );
        PostMessageW(e, EM_SETSEL, 0, end as isize);
    }
    true
}

/// LVN_ENDLABELEDIT.
pub unsafe fn named(h: HWND, lp: LPARAM, desktop: bool) {
    let it = &(*(lp as *const NMLVDISPINFOW)).item;
    if !it.pszText.is_null() {
        let new = wstr(it.pszText);
        let to = ST.with_borrow(|st| {
            let r = usize::try_from(it.iItem).ok().and_then(|i| st.rows.get(i))?;
            Some((r.path(&st.dir), r.renamed(&new, desktop)?))
        });
        if let Some((from, name)) = to {
            ops::rename(h, &from, &name);
        }
    }
}

/// The name box: Ctrl+Backspace.
pub unsafe extern "system" fn name_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m == WM_CHAR && wp == 0x7F {
        delete_word(h);
        return 0;
    }
    CallWindowProcW(std::mem::transmute::<isize, WNDPROC>(LABEL_OLD.load(Relaxed)), h, m, wp, lp)
}

/// WM_ICON: a file's own icon was found; `redraw` paints the row again.
pub unsafe fn icon_came(wp: WPARAM, redraw: impl Fn(HWND, usize)) {
    let (era, path, icon) = *Box::from_raw(wp as *mut (usize, PathBuf, i32));
    if GEN.pane(era).is_none() {
        return;
    }
    // A refresh that confirms the displayed index needs no row scan or repaint.
    let unchanged = OWN_ICONS.with_borrow_mut(|m| {
        if m.len() > 4000 {
            m.clear();
        }
        m.insert(path.clone(), (icon, winrust_common::motion::now())).is_some_and(|(old, _)| old == icon)
    });
    if unchanged {
        return;
    }
    // both panes may show the file, and only the first answer about it gets this far
    for _at in panes::each() {
        let (list, hit) = ST.with_borrow_mut(|st| {
            let dir = &st.dir;
            let hit = st
                .rows
                .iter_mut()
                .enumerate()
                .find(|(_, r)| r.icon >= 0 && !r.is_heading() && r.icon != icon && r.path(dir) == path)
                .map(|(i, r)| {
                    r.icon = icon;
                    i
                });
            (st.list, hit)
        });
        if let Some(i) = hit {
            redraw(list, i);
        }
    }
}
