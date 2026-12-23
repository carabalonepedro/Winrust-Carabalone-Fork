//! rust-explorer --desktop: the desktop for rs-shell. A window over the whole screen, below every other one, with the files
//! of the Desktop folders (user + public) as icons over the wallpaper it paints itself: without explorer nothing else does.
//! rs-shell converts the picture into %LOCALAPPDATA%\rs-shell\wallpaper.bmp.
//!
//! Icons stay where the user puts them (positions saved per name), dropping one onto a folder icon moves it into the
//! folder, and wallpaper programs get a window to draw in behind the icons.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
};
use windows_sys::Win32::Graphics::Gdi::{FillRect, GetSysColorBrush, HBRUSH, HDC, ScreenToClient};

/// The desktop's window: the whole screen, below every other window. Its class is "Progman" like explorer's, so Wallpaper
/// Engine & co. find it; the title "rs-desktop" tells it apart from explorer's ("Program Manager") for rs-shell.
pub unsafe fn run() {
    // a Progman window of ours up before Explorer's kept a sign-in Explorer from becoming the shell (no Settings, no Win+I)
    winrust_common::settings::wait_for_explorer(std::time::Duration::from_secs(45));
    DESKTOP.store(true, Relaxed);
    let inst = GetModuleHandleW(ptr::null());
    let class = |name: &str, proc: WNDPROC, brush: HBRUSH, icon: HICON| {
        let name = w(name);
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: proc,
            hInstance: inst,
            lpszClassName: name.as_ptr(),
            hCursor: if brush.is_null() { ptr::null_mut() } else { LoadCursorW(0 as _, IDC_ARROW) },
            hIcon: icon,
            hbrBackground: brush,
            ..std::mem::zeroed()
        });
    };
    // COLOR_BACKGROUND, the user's solid colour when there is no picture, never black (#108, #111)
    class("Progman", Some(proc), GetSysColorBrush(1), LoadIconW(inst, 1 as _));
    class("WorkerW", Some(workerw_proc), ptr::null_mut(), ptr::null_mut());
    class("SHELLDLL_DefView", Some(DefWindowProcW), ptr::null_mut(), ptr::null_mut());
    let (vx, vy, vw, vh) = virt(); // every monitor: the wallpaper reaches the secondary ones too (#67)
    let d = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        w("Progman").as_ptr(),
        w("rs-desktop").as_ptr(),
        WS_POPUP,
        vx,
        vy,
        vw,
        vh,
        0 as _,
        0 as _,
        inst,
        ptr::null(),
    );
    SetWindowPos(d, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    pump(|msg| context_key(msg));
}

// the timers of the desktop's window
const FOLLOW: usize = 7; // the wallpaper, the bin and the bar are asked for changes
const CHANGED: usize = 8; // the desktop's folders changed: read them once things settle
const LIVE: usize = 9; // a wallpaper program is putting its window in place

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if list::look_changed(m, wp) {
        InvalidateRect(h, ptr::null(), 1); // the list keeps its see-through colours
        return 0;
    }
    // some messages come in the middle of a change to ST (the shell is asked for an icon): those do without the list
    let list = ST.with(|c| c.try_borrow().map_or(ptr::null_mut(), |st| st.list));
    match m {
        WM_CREATE => {
            create(h);
            0
        }
        WM_DPICHANGED => {
            let dpi = (wp & 0xFFFF) as isize;
            if dpi == 0 || dpi == ui::sc(96) as isize {
                return 0;
            }
            ui::set_dpi(dpi as u32);
            // The desktop spans the virtual screen, independently of the suggested window rectangle.
            apply_icon_size(list);
            place_desk_list(list);
            InvalidateRect(list, ptr::null(), 1);
            0
        }
        // the bar came, went or changed size (it sets the work area), or the screen changed: the icon list follows
        WM_DISPLAYCHANGE => {
            reload_wall(); // monitors came, went or changed resolution: each one gets its picture again
            let (vx, vy, vw, vh) = virt();
            SetWindowPos(h, HWND_BOTTOM, vx, vy, vw, vh, SWP_NOACTIVATE); // WM_SIZE lays out
            desk_alpha::invalidate_wallpaper(list);
            InvalidateRect(h, ptr::null(), 1);
            0
        }
        WM_SETTINGCHANGE => {
            if wp == SPI_SETDESKWALLPAPER as usize {
                follow_wallpaper(h);
            } else if wp == SPI_SETWORKAREA as usize {
                place_desk_list(list);
            }
            0
        }
        WM_SIZE => {
            if wp != SIZE_MINIMIZED as usize {
                place_desk_list(list);
                size_workerw((lp & 0xFFFF) as i32, ((lp >> 16) & 0xFFFF) as i32);
                check_live(h, list);
            }
            0
        }
        WM_ERASEBKGND if erase(wp as _, h) => 1,
        WM_WINDOWPOSCHANGING => {
            // the desktop never rises above other windows
            let wp = &mut *(lp as *mut WINDOWPOS);
            wp.hwndInsertAfter = HWND_BOTTOM;
            wp.flags |= SWP_NOACTIVATE;
            0
        }
        WM_NOTIFY => notify(h, list, lp),
        WM_ICON => {
            list::icon_came(wp, |list, _| desk_alpha::invalidate_wallpaper(list));
            0
        }
        WM_CONTEXTMENU => {
            context_menu(h, list, lp);
            0
        }
        WM_DESKCHANGED => {
            SetTimer(h, CHANGED, 300, None);
            0
        } // debounce
        SPAWN_WORKERW => {
            spawn_workerw(h);
            0
        }
        WM_TIMER if wp == FOLLOW => {
            follow_wallpaper(h);
            if set_desktop_spacing(list) {
                reload(h);
            }
            check_live(h, list);
            follow_bin(list);
            0
        }
        // waits out a drag or an open name box
        WM_TIMER if wp == CHANGED => {
            if !dragging() && put(list, LVM_GETEDITCONTROL, 0, 0) == 0 {
                KillTimer(h, CHANGED);
                reload(h);
            }
            0
        }
        WM_TIMER if wp == LIVE => {
            KillTimer(h, LIVE);
            check_live(h, list);
            0
        }
        // Alt+F4 on the desktop or its icon list (Windows passes it up to us) ends up here. Like Explorer's desktop it
        // offers to shut down; DefWindowProcW would destroy the desktop, wallpaper and icons included (#189)
        WM_CLOSE => {
            power::ask();
            0
        }
        WM_DESTROY => {
            shellwin::revoke();
            PostQuitMessage(0);
            0
        }
        _ => list::message(h, m, wp, lp),
    }
}

unsafe fn create(h: HWND) {
    ui::set_dpi(GetDpiForWindow(h));
    let list = list::create(h, LVS_ICON | WS_CLIPCHILDREN);
    let _ = ICON_TX.set(start_icons(h as isize));
    SetWindowTheme(list, w("Explorer").as_ptr(), ptr::null()); // modern translucent selection instead of classic solid blue
    apply_icon_size(list);
    // transparent background (the desktop paints it) and shadowed labels, readable on light wallpapers too
    let ex = LVS_EX_TRANSPARENTBKGND | 0x0080_0000; // LVS_EX_TRANSPARENTSHADOWTEXT
    put(list, LVM_SETEXTENDEDLISTVIEWSTYLE, ex as usize, ex as isize);
    for msg in [LVM_SETBKCOLOR, LVM_SETTEXTBKCOLOR] {
        put(list, msg, 0, CLR_NONE);
    }
    put(list, LVM_SETTEXTCOLOR, 0, 0x00FF_FFFF);
    desk_alpha::attach(list);
    reload_wall();
    // like explorer's desktop: wallpaper apps look for a SHELLDLL_DefView under Progman
    CreateWindowExW(
        0,
        w("SHELLDLL_DefView").as_ptr(),
        ptr::null(),
        WS_CHILD,
        0,
        0,
        0,
        0,
        h,
        0 as _,
        GetModuleHandleW(ptr::null()),
        ptr::null(),
    );
    watch_desktop(h as isize);
    SetTimer(h, FOLLOW, 2000, None);
    let start = sh::desktop_dirs().into_iter().next().unwrap_or_default();
    ST.with_borrow_mut(|st| {
        st.list = list;
        st.tabs = vec![start.clone()];
    });
    let _ = sh::register_drop(list as _, h as isize);
    // live wallpaper: the list is see-through (colour key), so over empty desktop OLE finds the wallpaper window under it,
    // and walks up from there to the desktop window: it must accept the drop too
    let _ = sh::register_drop(h as _, h as isize);
    if icons_hidden() {
        ShowWindow(list, SW_HIDE);
    }
    load(h, start);
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos,
    };
    let mut dirs: Vec<PathBuf> = [
        &FOLDERID_Desktop,
        &FOLDERID_Downloads,
        &FOLDERID_Documents,
        &FOLDERID_Pictures,
        &FOLDERID_Music,
        &FOLDERID_Videos,
    ]
    .iter()
    .filter_map(|id| sh::known_dir(id))
    .collect();
    dirs.extend(pins::load(&[]));
    shellwin::register_resident(&dirs);
}

unsafe fn notify(h: HWND, list: HWND, lp: LPARAM) -> LRESULT {
    let nm = &*(lp as *const NMHDR);
    match nm.code {
        LVN_ITEMCHANGED | LVN_ODSTATECHANGED if nm.hwndFrom == list => desk_alpha::request_render(list),
        LVN_GETDISPINFOW => list::fill_in(lp, true, |icon| desktop_icon(icon)),
        LVN_ITEMACTIVATE => list::activated(h, lp),
        LVN_KEYDOWN => list::key(h, lp, true),
        LVN_BEGINDRAG => {
            if let Some(paths) = list::dragged(h) {
                drag_begin(h, list, lp, &paths);
            }
        }
        LVN_BEGINLABELEDITW => {
            if !list::name_box(lp, true, name_proc) {
                return 1;
            }
            desk_alpha::request_render(list);
        }
        LVN_ENDLABELEDITW => {
            list::named(h, lp, true);
            desk_alpha::request_render(list);
        }
        _ => {}
    }
    0
}

/// The name box over the see-through list, which is drawn again as one types.
unsafe extern "system" fn name_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let r = list::name_proc(h, m, wp, lp);
    if matches!(m, WM_CHAR | WM_KEYDOWN | WM_KEYUP | WM_PASTE | WM_CUT) {
        desk_alpha::request_render(ST.with_borrow(|st| st.list));
    }
    r
}

unsafe fn drag_begin(h: HWND, list: HWND, lp: LPARAM, paths: &[PathBuf]) {
    drag_log(&format!("BEGINDRAG selected={}", paths.len()));
    let p = (*(lp as *const NMLISTVIEW)).ptAction;
    drag_start((p.x, p.y));
    if paths.is_empty() {
        return drag_icon(h, list); // only the Recycle Bin: no file for OLE (#261)
    }
    let sys = first_icon(list);
    let px = ui::sc((32 * desktop_scale() as i32 + 50) / 100).max(1);
    let picture = (sys >= 0).then(|| desk_icons::make_drag_hbitmap(sys, px, paths.len()));
    let r = sh::drag(h, list as _, paths, picture);
    drag_log(&format!("drag finished: {r:?}"));
    // dropped on the desktop itself: the icons were moved (or went into a folder icon), no reload needed
    let handled = drag_end(h, list);
    drag_log(&format!("moved on the desktop: {handled}"));
    if !handled {
        ops::refresh(h);
    }
}

/// The system icon of the first selected row, for the picture under the pointer; -1: none.
fn first_icon(list: HWND) -> i32 {
    let first = put(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize);
    let icon = |st: &mut State| {
        let dir = st.dir.clone();
        let r = st.rows.get_mut(usize::try_from(first).ok()?)?;
        if r.icon < 0 {
            r.icon = icon_now(&r.path(&dir), r.is_dir());
        }
        Some(r.icon)
    };
    ST.with_borrow_mut(icon).unwrap_or(-1)
}

/// Puts the desktop's files, just read, on their places.
pub fn show(dir: PathBuf, l: Listing) {
    let Listing { place, rows, .. } = l.in_order();
    let (list, n) = take_in(dir, place, rows, false);
    reset_thumbs();
    put(list, LVM_DELETEALLITEMS, 0, 0);
    fill(list, n);
}

/// The menu of an empty spot of the desktop.
pub unsafe fn menu(h: HWND, at: Option<POINT>) {
    let target = Target { dir: cur_dir(), paths: vec![] }; // the folder, whatever is selected in it
    let now = commands::Context::now(false);
    let m = CreatePopupMenu();
    create_items(m, &target.dir, &now);
    menu::item(
        m,
        8,
        "\u{E8D2}",
        t!("Упорядочить значки по имени", "Sort icons by name", ja: "名前順にアイコンを並べ替え", pt: "Classificar ícones por nome", zh: "按名称排列图标", es: "Ordenar íconos por nombre", de: "Symbole nach Name sortieren", fr: "Trier les icônes par nom", tr: "Simgeleri ada göre sırala", tw: "依名稱排列圖示"),
        false,
    );
    menu::item(
        m,
        9,
        "\u{E787}",
        t!("Упорядочить значки по дате", "Sort icons by date", ja: "日付順にアイコンを並べ替え", pt: "Classificar ícones por data", zh: "按日期排列图标", es: "Ordenar íconos por fecha", de: "Symbole nach Datum sortieren", fr: "Trier les icônes par date", tr: "Simgeleri tarihe göre sırala", tw: "依日期排列圖示"),
        false,
    );
    menu::item(
        m,
        10,
        "\u{E9D9}",
        t!("Упорядочить значки по размеру", "Sort icons by size", ja: "サイズ順にアイコンを並べ替え", pt: "Classificar ícones por tamanho", zh: "按大小排列图标", es: "Ordenar íconos por tamaño", de: "Symbole nach Größe sortieren", fr: "Trier les icônes par taille", tr: "Simgeleri boyuta göre sırala", tw: "依大小排列圖示"),
        false,
    );
    menu::item(
        m,
        11,
        "\u{E80A}",
        t!("Выровнять значки", "Arrange icons", ja: "アイコンの整列", pt: "Alinhar ícones", zh: "排列图标", es: "Organizar íconos", de: "Symbole anordnen", fr: "Organiser les icônes", tr: "Simgeleri düzenle", tw: "排列圖示"),
        false,
    );
    let sizes = CreatePopupMenu();
    for (id, size) in [(40usize, 75), (41, 85), (42, 100), (43, 125)] {
        menu::item(sizes, id, "\u{E8A9}", &format!("{size}%"), desktop_scale() == size);
    }
    menu::submenu(
        m,
        "\u{E8A9}",
        t!("Размер рабочего стола (значки и текст)", "Desktop size (icons and text)", ja: "デスクトップのサイズ (アイコンと文字)", pt: "Tamanho da área de trabalho (ícones e texto)", zh: "桌面大小（图标和文字）", es: "Tamaño del escritorio (iconos y texto)", de: "Desktopgröße (Symbole und Text)", fr: "Taille du bureau (icônes et texte)", tr: "Masaüstü boyutu (simge ve metin)", tw: "桌面大小（圖示與文字）"),
        sizes,
    );
    let lbl = if desktop_scale() < 100 {
        t!("Крупные значки", "Large icons", ja: "大きいアイコン", pt: "Ícones grandes", zh: "大图标", es: "Íconos grandes", de: "Große Symbole", fr: "Grandes icônes", tr: "Büyük simgeler", tw: "大圖示")
    } else {
        t!("Мелкие значки", "Small icons", ja: "小さいアイコン", pt: "Ícones pequenos", zh: "小图标", es: "Íconos pequeños", de: "Kleine Symbole", fr: "Petites icônes", tr: "Küçük simgeler", tw: "小圖示")
    };
    menu::item(m, 12, "\u{E8A9}", lbl, false);
    let lbl = if icons_hidden() {
        t!("Показать значки рабочего стола", "Show desktop icons", ja: "デスクトップ アイコンを表示", pt: "Mostrar ícones da área de trabalho", zh: "显示桌面图标", es: "Mostrar íconos del escritorio", de: "Desktopsymbole anzeigen", fr: "Afficher les icônes du bureau", tr: "Masaüstü simgelerini göster", tw: "顯示桌面圖示")
    } else {
        t!("Скрыть значки рабочего стола", "Hide desktop icons", ja: "デスクトップ アイコンを非表示", pt: "Ocultar ícones da área de trabalho", zh: "隐藏桌面图标", es: "Ocultar íconos del escritorio", de: "Desktopsymbole ausblenden", fr: "Masquer les icônes du bureau", tr: "Masaüstü simgelerini gizle", tw: "隱藏桌面圖示")
    };
    menu::item(m, 7, "\u{E7B3}", lbl, false);
    menu::item(
        m,
        44,
        "\u{E790}",
        t!("Стиль WinRust для меню значков", "Use WinRust theme for icon menus",
        ja: "アイコンのメニューに WinRust テーマを使う", pt: "Usar o tema WinRust nos menus dos ícones",
        zh: "图标右键菜单使用 WinRust 主题"),
        desktop_menu_theme().exists(),
    );
    menu::sep(m);
    menu::item(
        m,
        35,
        "\u{E7F4}",
        t!("Параметры экрана", "Display settings", ja: "ディスプレイ設定", pt: "Configurações de exibição", zh: "显示设置", es: "Configuración de pantalla", de: "Anzeigeeinstellungen", fr: "Paramètres d’affichage", tr: "Ekran ayarları", tw: "顯示設定"),
        false,
    );
    menu::item(
        m,
        36,
        "\u{E771}",
        t!("Персонализация", "Personalize", ja: "個人用設定", pt: "Personalizar", zh: "个性化", es: "Personalizar", de: "Anpassen", fr: "Personnaliser", tr: "Kişiselleştir", tw: "個人化"),
        false,
    );
    let disk = last_items(m, &now);
    let id = menu::track_at(h, m, at);
    if let Some(c) = Command::from_id(id as usize) {
        return commands::act(h, c, &target);
    }
    match id {
        7 => return set_icons_hidden(!icons_hidden()), // the list is still filled: no reload (#267)
        44 => return flip_marker(&desktop_menu_theme()),
        35 => return winrust_common::settings::open("ms-settings:display"),
        36 => return winrust_common::settings::open("ms-settings:personalization"),
        40..=43 => {
            // keep saved icon positions, mapped to the new grid
            set_desktop_scale([75, 85, 100, 125][id as usize - 40]);
        }
        12 => {
            // the grid changes with the size: icons are laid out again
            set_desktop_scale(if desktop_scale() < 100 { 100 } else { 75 });
        }
        8..=11 => {
            // the saved cells are dropped: reload lays every icon out again, down the columns in sort order
            if id != 11 {
                SORT_COL.store([0, 1, 3][id as usize - 8], Relaxed);
                SORT_ASC.store(true, Relaxed);
            }
            let _ = fs::remove_file(pos_file());
        }
        id if id == MENU_DISK as i32 => open_disk(disk, &target.dir),
        _ => {}
    }
    if id != 0 {
        ops::refresh(h);
    }
}

/// Whether the user wants the shell's menus of the icons in our look.
pub fn themed_menu() -> bool {
    desk() && desktop_menu_theme().exists()
}

/// Whether the bin holds anything, by what `follow_bin` last saw; not known yet: no.
pub fn bin_full() -> bool {
    BIN_FULL.load(Relaxed) == 2
}

// ---------- the wallpaper ----------

const CLR_NONE: isize = 0xFFFF_FFFF; // list background / text background: let the parent's wallpaper show through

thread_local! { pub static WALL: std::cell::Cell<(isize, i32, i32)> = const { std::cell::Cell::new((0, 0, 0)) }; } // (HBITMAP, w, h)

/// The virtual screen (every monitor): x, y, width, height. The desktop window covers it so each monitor gets its wallpaper.
fn virt() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// The desktop's icon list covers every monitor (#125); the icons then keep to the monitors' areas (Grid).
fn place_desk_list(list: HWND) {
    let (.., vw, vh) = virt();
    unsafe { MoveWindow(list, 0, 0, vw, vh, 1) };
    relayout(list); // the bar's strips or a monitor changed
}

/// Renders the wallpaper for the current monitor layout (at start and when monitors change), freeing the old one.
fn reload_wall() {
    let (vx, vy, cw, ch) = virt();
    let old = WALL.replace((wall::load(vx, vy, cw, ch), cw, ch)).0;
    if old != 0 {
        unsafe { windows_sys::Win32::Graphics::Gdi::DeleteObject(old as _) };
    }
}

thread_local! {
    static WALL_STAMP: std::cell::RefCell<Option<(Option<PathBuf>, Option<std::time::SystemTime>)>> = const { std::cell::RefCell::new(None) };
}

/// Repaints the desktop when the wallpaper was changed (#188). Without explorer a change is not always announced, so the
/// desktop's 2 s timer asks too. The first call only remembers what is there.
fn follow_wallpaper(h: HWND) {
    let now = winrust_common::wallpaper::stamp();
    if WALL_STAMP.replace(Some(now.clone())).is_some_and(|old| old != now) {
        winrust_common::wallpaper::bmp(true);
        reload_wall();
        unsafe { InvalidateRect(h, ptr::null(), 1) };
        let list = ST.with_borrow(|st| st.list);
        unsafe {
            desk_alpha::invalidate_wallpaper(list);
            InvalidateRect(list, ptr::null(), 1);
        }
    }
}

// ---------- what the bar covers ----------

/// The bar's actual edge wins over a stale work area left by its previous position.
fn bar_strips(
    side: winrust_common::style::Side,
    theme: winrust_common::style::Style,
    autohide: bool,
    b: RECT,
    sh: i32,
) -> (i32, i32) {
    use winrust_common::style::{Side, Style};
    if autohide || (theme == Style::Dock && side == Side::Bottom) {
        return (0, 0);
    }
    if side == Side::Top || (side == Side::Bottom && theme == Style::Tiling) {
        (b.bottom.max(0), 0)
    } else if side == Side::Bottom {
        (0, (sh - b.top).max(0))
    } else {
        (0, 0)
    }
}

/// What the bar reserves at the top and bottom of the screen.
fn work_strips() -> (i32, i32) {
    let mut r: RECT = unsafe { std::mem::zeroed() };
    if unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut _ as *mut _, 0) } == 0 {
        return (0, 0);
    }
    let sh = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let fallback = (r.top.max(0), (sh - r.bottom).max(0));
    let bar = unsafe { FindWindowW(w("topbar").as_ptr(), ptr::null()) };
    if bar.is_null() {
        return fallback;
    }
    use winrust_common::style;
    let mut b: RECT = unsafe { std::mem::zeroed() };
    if unsafe { GetWindowRect(bar, &mut b) } == 0 {
        return fallback;
    }
    bar_strips(style::side(), style::style(), style::autohide(), b, sh)
}

/// What a side bar covers on the left and right (#295).
fn desk_sides() -> (i32, i32) {
    use winrust_common::style::{self, Side};
    let bar = unsafe { FindWindowW(w("topbar").as_ptr(), ptr::null()) };
    let mut b: RECT = unsafe { std::mem::zeroed() };
    if bar.is_null() || style::autohide() || unsafe { GetWindowRect(bar, &mut b) } == 0 {
        return (0, 0);
    }
    match style::side() {
        Side::Left => (b.right.max(0), 0),
        Side::Right => (0, (unsafe { GetSystemMetrics(SM_CXSCREEN) } - b.left).max(0)),
        _ => (0, 0),
    }
}

/// Margins of the desktop's icon list, from the bar's real size: its reserved strip (any height, top or bottom).
/// The dock style reserves nothing but floats over the bottom edge, so it gets a fixed gap while topbar runs.
fn desk_top() -> i32 {
    work_strips().0 + ui::sc(8)
}

fn desk_bottom() -> i32 {
    let (top, reserved) = work_strips();
    if reserved > 0 {
        return reserved + ui::sc(4);
    }
    if top > 0 {
        return 0;
    } // a top bar leaves the bottom edge available for desktop icons
    let bar_up = unsafe { !FindWindowW(w("topbar").as_ptr(), ptr::null()).is_null() };
    if bar_up && winrust_common::style::style() == winrust_common::style::Style::Dock { ui::sc(52) } else { ui::sc(8) }
}

// ---------- what changes by itself ----------

/// Whether the bin holds anything: 0 not known yet, 1 empty, 2 full. Asked off the UI thread (a big bin is slow to count).
static BIN_FULL: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

static BIN_ASKING: AtomicBool = AtomicBool::new(false);

thread_local! { static BIN_SHOWN: std::cell::Cell<u8> = const { std::cell::Cell::new(0) }; }

/// The desktop's 2 s timer: the bin icon turns empty / full when its contents change, whoever emptied or filled it.
fn follow_bin(list: HWND) {
    if !BIN_ASKING.swap(true, Relaxed) {
        std::thread::spawn(|| {
            use windows_sys::Win32::UI::Shell::{SHQUERYRBINFO, SHQueryRecycleBinW};
            let mut q = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, i64Size: 0, i64NumItems: 0 };
            if unsafe { SHQueryRecycleBinW(ptr::null(), &mut q) } >= 0 {
                BIN_FULL.store(if q.i64NumItems > 0 { 2 } else { 1 }, Relaxed);
            }
            BIN_ASKING.store(false, Relaxed);
        });
    }
    let now = BIN_FULL.load(Relaxed);
    if now == 0 || BIN_SHOWN.replace(now) == now {
        return;
    }
    let i = ST
        .with_borrow_mut(|st| st.rows.iter_mut().position(|r| r.kind == Kind::Bin).inspect(|&i| st.rows[i].icon = -1));
    if let Some(i) = i {
        put(list, LVM_REDRAWITEMS, i, i as isize);
        unsafe { desk_alpha::request_render(list) };
    }
}

const WM_DESKCHANGED: u32 = WM_APP + 9; // something appeared or vanished on the desktop

/// The desktop follows its folders without F5 (#286).
fn watch_desktop(hw: isize) {
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
    for dir in sh::desktop_dirs() {
        std::thread::spawn(move || unsafe {
            let c = FindFirstChangeNotificationW(
                w(&dir.to_string_lossy()).as_ptr(),
                0,
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME,
            );
            if c == INVALID_HANDLE_VALUE {
                return;
            }
            while WaitForSingleObject(c, INFINITE) == 0 {
                PostMessageW(hw as HWND, WM_DESKCHANGED, 0, 0);
                if FindNextChangeNotification(c) == 0 {
                    break;
                }
            }
        });
    }
}

// ---------- the size of the icons ----------

/// "Hide desktop icons" is a marker file, so it survives restarts.
fn icons_marker() -> PathBuf {
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join(r"WinRust\desktop-icons-hidden.txt")
}

fn small_marker() -> PathBuf {
    icons_marker().with_file_name("small-icons")
}

fn desktop_menu_theme() -> PathBuf {
    icons_marker().with_file_name("desktop-menu-theme.txt")
}

fn desktop_scale_file() -> PathBuf {
    icons_marker().with_file_name("desktop-scale.txt")
}

pub fn desktop_scale() -> u32 {
    fs::read_to_string(desktop_scale_file())
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|v| [75, 85, 100, 125].contains(v))
        .unwrap_or(if small_marker().exists() { 75 } else { 100 })
}

unsafe fn set_desktop_scale(percent: u32) {
    let f = desktop_scale_file();
    if let Some(parent) = f.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(f, percent.to_string());
    apply_icon_size(ST.with_borrow(|st| st.list));
}

/// Fit one more usable row when the remaining desktop height is nearly a full icon cell.
fn desktop_row_spacing(height: i32, desired: i32) -> i32 {
    if height <= 0 || desired <= 0 {
        return desired;
    }
    let rows = (height + desired - 1) / desired;
    let fitted = height / rows;
    if fitted * 5 >= desired * 4 { fitted } else { desired }
}

fn set_desktop_spacing(list: HWND) -> bool {
    let scale = desktop_scale() as i32;
    let (cx, desired_cy) = ((88 * scale + 50) / 100, (96 * scale + 50) / 100);
    // the list spans every monitor (#125): rows are fitted to the primary monitor's free height, where Grid starts
    let height = (unsafe { GetSystemMetrics(SM_CYSCREEN) }) - desk_top() - desk_bottom();
    let cy = desktop_row_spacing(height, ui::sc(desired_cy));
    let want = ((cy as isize) << 16) | ui::sc(cx) as isize;
    if put(list, LVM_GETITEMSPACING, 0, 0) == want {
        return false;
    }
    put(list, LVM_SETICONSPACING, 0, want);
    true
}

thread_local! {
    static DESK_IL: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    static DESK_FONT: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    static DESK_ICON_MAP: std::cell::RefCell<std::collections::HashMap<i32, i32>> = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Resize an icon from the high-DPI shell list (SHIL_EXTRALARGE / SHIL_JUMBO) into the desktop's image list.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn desktop_icon(system_index: i32) -> i32 {
    if system_index < 0 {
        return I_IMAGENONE;
    }
    if let Some(index) = DESK_ICON_MAP.with_borrow(|map| map.get(&system_index).copied()) {
        return index;
    }
    let px = ui::sc((32 * desktop_scale() as i32 + 50) / 100).max(1);
    let mut icon = desk_icons::build_hd_hicon(system_index, px);
    if icon.is_null() {
        let mut fi: SHFILEINFOW = std::mem::zeroed();
        let source = SHGetFileInfoW(
            w("C:\\").as_ptr(),
            0,
            &mut fi,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_SYSICONINDEX | SHGFI_LARGEICON,
        );
        let raw = ImageList_GetIcon(source as _, system_index, ILD_NORMAL);
        if raw.is_null() {
            return I_IMAGENONE;
        }
        let resized = CopyImage(raw as _, IMAGE_ICON, px, px, 0) as HICON;
        if !resized.is_null() {
            DestroyIcon(raw);
            icon = resized;
        } else {
            icon = raw;
        }
    }
    let index = ImageList_ReplaceIcon(DESK_IL.get() as _, -1, icon);
    DestroyIcon(icon);
    if index >= 0 {
        DESK_ICON_MAP.with_borrow_mut(|map| {
            map.insert(system_index, index);
        });
    }
    index
}

/// Change desktop icons, labels, and grid spacing together. The regular file manager keeps its own scale.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn apply_icon_size(list: HWND) {
    let scale = desktop_scale() as i32;
    let px = ui::sc((32 * scale + 50) / 100).max(1);
    desk_icons::clear_cache(px);
    desk_alpha::clear_label_cache();
    let il = ImageList_Create(px, px, ILC_COLOR32 | ILC_MASK, 64, 64);
    if il == 0 {
        return;
    }
    let old = DESK_IL.replace(il as isize);
    DESK_ICON_MAP.with_borrow_mut(|map| map.clear());
    put(list, LVM_SETIMAGELIST, LVSIL_NORMAL as usize, il as isize);
    if old != 0 {
        ImageList_Destroy(old as _);
    }
    set_desktop_spacing(list);
    let font = windows_sys::Win32::Graphics::Gdi::CreateFontW(
        -ui::sc((13 * scale + 50) / 100),
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        1,
        0,
        0,
        4,
        0,
        w(ui::ui_face()).as_ptr(),
    );
    put(list, WM_SETFONT, font as usize, 1);
    let old_font = DESK_FONT.replace(font as isize);
    if old_font != 0 {
        windows_sys::Win32::Graphics::Gdi::DeleteObject(old_font as _);
    }
    desk_alpha::request_render(list);
}

fn icons_hidden() -> bool {
    icons_marker().exists()
}

fn set_icons_hidden(hide: bool) {
    let m = icons_marker();
    if hide {
        if let Some(d) = m.parent() {
            let _ = fs::create_dir_all(d);
        }
        let _ = fs::write(&m, "1");
    } else {
        let _ = fs::remove_file(&m);
    }
    let list = ST.with_borrow(|st| st.list);
    unsafe {
        ShowWindow(list, if hide { SW_HIDE } else { SW_SHOW });
        if !hide {
            desk_alpha::request_render(list);
        }
    }
}

/// Trace of the icon drags (%TEMP%\rx-drag.log), to find out where one stops working. Cheap: a few lines per drag.
fn drag_log(s: &str) {
    use std::io::Write;
    let p = std::env::temp_dir().join("rx-drag.log");
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{s}");
    }
}

// ---------- where the icons are ----------

const SPAWN_WORKERW: u32 = 0x052C; // what wallpaper apps send to "Progman" to get a window behind the icons

thread_local! {
    static DRAG_FROM: Cell<Option<(i32, i32)>> = const { Cell::new(None) }; // our own icon drag: where it started (list coords)
    static DROP_AT: Cell<Option<((i32, i32), bool)>> = const { Cell::new(None) }; // ...and where it was dropped (screen coords), with Ctrl held
    static WORKERW: Cell<isize> = const { Cell::new(0) };
}

/// The live-wallpaper window follows the desktop's size (monitors added, removed or resized).
unsafe fn size_workerw(cw: i32, ch: i32) {
    let ww = WORKERW.get() as HWND;
    if !ww.is_null() && IsWindow(ww) != 0 {
        MoveWindow(ww, 0, 0, cw, ch, 1);
    }
}

fn pos_file() -> PathBuf {
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join(r"rust-explorer\desktop-icons.txt")
}

/// Saved icon positions: name -> (x, y), from the top left of the primary monitor's icon area.
fn saved() -> HashMap<String, (i32, i32)> {
    fs::read_to_string(pos_file())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut p = l.splitn(3, '\t');
            Some((p.next()?.parse().ok()?, p.next()?.parse().ok()?, p.next()?.to_string()))
        })
        .map(|(x, y, n): (i32, i32, String)| (n, (x, y)))
        .collect()
}

fn names() -> Vec<String> {
    ST.with_borrow(|st| st.rows.iter().map(|r| r.name.clone()).collect())
}

/// Where the primary monitor's icon area starts in list pixels. Positions are relative to it, so a monitor plugged in on
/// the left or a bar on top does not shift the saved icons.
fn origin() -> (i32, i32) {
    let (vx, vy, ..) = virt();
    (-vx + desk_sides().0, -vy + desk_top())
}

fn pos(list: HWND, i: usize) -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    put(list, LVM_GETITEMPOSITION, i, &mut p as *mut _ as isize);
    let o = origin();
    (p.x - o.0, p.y - o.1)
}

fn set_pos(list: HWND, i: usize, (x, y): (i32, i32)) {
    let o = origin();
    let p = POINT { x: x + o.0, y: y + o.1 };
    put(list, LVM_SETITEMPOSITION32, i, &p as *const _ as isize);
}

/// Writes every icon's position (after a move or a fresh layout).
fn save(list: HWND) {
    let lines: String = names()
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let (x, y) = pos(list, i);
            format!("{x}\t{y}\t{n}\n")
        })
        .collect();
    let f = pos_file();
    let _ = fs::create_dir_all(f.parent().unwrap_or(&f));
    let _ = fs::write(f, lines);
}

/// The work area of the monitor at `m`; both in desktop window coordinates, (vx, vy) = the virtual screen's corner.
fn work_area(m: RECT, (vx, vy): (i32, i32)) -> RECT {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect};
    let screen = RECT { left: m.left + vx, top: m.top + vy, right: m.right + vx, bottom: m.bottom + vy };
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if unsafe { GetMonitorInfoW(MonitorFromRect(&screen, MONITOR_DEFAULTTONEAREST), &mut mi) } == 0 {
        return m;
    }
    let r = mi.rcWork;
    RECT { left: r.left - vx, top: r.top - vy, right: r.right - vx, bottom: r.bottom - vy }
}

/// The icon grid: cell size, and the cells that lie wholly on a monitor, in the order new icons take them.
struct Grid {
    cx: i32,
    cy: i32,
    cells: Vec<(i32, i32)>,
}

impl Grid {
    fn of(list: HWND) -> Grid {
        let s = put(list, LVM_GETITEMSPACING, 0, 0) as u32;
        let (cx, cy) = (((s & 0xFFFF) as i32).max(1), ((s >> 16) as i32).max(1));
        let (vx, vy, ..) = virt();
        let o = origin();
        let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        // the primary monitor first, without the bar's strips; of the others their work area (topbar has a bar there too)
        let (l, r) = desk_sides();
        let mut areas = vec![(0, 0, sw - l - r, sh - desk_top() - desk_bottom())];
        areas.extend(wall::monitors(vx, vy).iter().filter(|m| (m.left, m.top) != (-vx, -vy)).map(|m| {
            let w = work_area(*m, (vx, vy));
            (w.left - o.0, w.top - o.1, w.right - o.0, w.bottom - o.1)
        }));
        Grid::new(cx, cy, &areas)
    }
    /// `areas`: (left, top, right, bottom), the primary one first.
    fn new(cx: i32, cy: i32, areas: &[(i32, i32, i32, i32)]) -> Grid {
        let mut cells = vec![];
        for &(l, t, r, b) in areas {
            for c in (l + cx - 1).div_euclid(cx)..r.div_euclid(cx) {
                cells.extend(((t + cy - 1).div_euclid(cy)..b.div_euclid(cy)).map(|row| (c, row)));
            }
        }
        Grid { cx, cy, cells }
    }
    fn nearest(&self, (x, y): (i32, i32)) -> (i32, i32) {
        ((x + self.cx / 2).div_euclid(self.cx), (y + self.cy / 2).div_euclid(self.cy))
    }
    /// Nearest cell to a position; None if it is on no monitor (one was unplugged or got smaller).
    fn cell(&self, p: (i32, i32)) -> Option<(i32, i32)> {
        Some(self.nearest(p)).filter(|c| self.cells.contains(c))
    }
    fn at(&self, (c, r): (i32, i32)) -> (i32, i32) {
        (c * self.cx, r * self.cy)
    }
    /// Free cell nearest to `want`; with no wish the first free one going down the columns, like Windows.
    fn free(&self, taken: &HashSet<(i32, i32)>, want: Option<(i32, i32)>) -> (i32, i32) {
        let mut all = self.cells.iter().copied().filter(|c| !taken.contains(c));
        match want {
            Some((wc, wr)) => all.min_by_key(|&(c, r)| (c - wc).pow(2) + (r - wr).pow(2)),
            None => all.next(),
        }
        .unwrap_or((0, 0))
    }
}

/// Fills the (non-virtual) desktop list with `n` rows and puts every icon on its saved cell, new ones on free cells.
fn fill(list: HWND, n: usize) {
    for i in 0..n {
        let mut it: LVITEMW = unsafe { std::mem::zeroed() };
        it.mask = LVIF_TEXT | LVIF_IMAGE;
        it.iItem = i as i32;
        it.pszText = usize::MAX as *mut u16; // LPSTR_TEXTCALLBACKW: text and icon come from LVN_GETDISPINFO
        it.iImage = -1; // I_IMAGECALLBACK
        put(list, LVM_INSERTITEMW, 0, &it as *const _ as isize);
    }
    relayout(list);
    unsafe { desk_alpha::request_render(list) };
}

fn relayout(list: HWND) {
    let names = names();
    // not filled yet: saving now would wipe the saved positions
    if names.is_empty() || put(list, LVM_GETITEMCOUNT, 0, 0) as usize != names.len() {
        return;
    }
    let (g, old) = (Grid::of(list), saved());
    let mut taken = HashSet::new();
    let mut later = vec![];
    for (i, name) in names.iter().enumerate() {
        match old.get(name).and_then(|&p| g.cell(p)).filter(|c| !taken.contains(c)) {
            Some(c) => {
                taken.insert(c);
                set_pos(list, i, g.at(c));
            }
            None => later.push(i),
        }
    }
    // a screen not settled yet (boot) must not overwrite the saved layout (#288)
    let only_new = !later.is_empty() && later.iter().all(|&i| !old.contains_key(&names[i]));
    for i in later {
        let c = g.free(&taken, None);
        taken.insert(c);
        set_pos(list, i, g.at(c));
    }
    if only_new {
        save(list);
    }
    unsafe { desk_alpha::request_render(list) };
}

// ---------- moving icons ----------

/// Our own drag of desktop icons starts (`from` in list coordinates).
fn drag_start(from: (i32, i32)) {
    DRAG_FROM.set(Some(from));
    DROP_AT.set(None);
}
/// Moves icons that OLE cannot drag: waits for the button, then places them.
fn drag_icon(h: HWND, list: HWND) {
    let sys_idx = first_icon(list);
    unsafe {
        SetCapture(h as _);
        let mut m: MSG = std::mem::zeroed();
        while std::ptr::eq(GetCapture(), h) && GetMessageW(&mut m, 0 as _, 0, 0) > 0 {
            if m.message == WM_LBUTTONUP {
                break;
            }
            if m.message == WM_MOUSEMOVE && sys_idx >= 0 {
                let mut pt: POINT = std::mem::zeroed();
                GetCursorPos(&mut pt);
                ScreenToClient(list, &mut pt);
                desk_alpha::set_drag_ghost(list, Some((sys_idx, pt.x, pt.y)));
            }
            DispatchMessageW(&m);
        }
        ReleaseCapture();
        desk_alpha::set_drag_ghost(list, None);
    }
    drag_end(h, list);
}
pub fn dragging() -> bool {
    DRAG_FROM.get().is_some()
}
/// Called by the drop target: the drag ended on the desktop itself at screen point `at`.
pub fn dropped_here(at: (i32, i32), ctrl: bool) {
    DROP_AT.set(Some((at, ctrl)));
}

/// After the drag: on a folder icon (not one of the dragged) the selection goes into that folder; anywhere else the
/// icons move by the drag distance, snapped to the grid, each to the nearest free cell. true = handled here.
fn drag_end(h: HWND, list: HWND) -> bool {
    let Some(from) = DRAG_FROM.take() else { return false };
    // normally our drop target recorded where it ended; over a live wallpaper OLE never reaches it (the wallpaper window of
    // another process is under the pointer), so then: the pointer is over our desktop window = the drop was on the desktop
    let at = DROP_AT.take().or_else(|| unsafe {
        let mut c = POINT { x: 0, y: 0 };
        GetCursorPos(&mut c);
        (GetAncestor(WindowFromPoint(c), GA_ROOT) == h).then(|| ((c.x, c.y), GetKeyState(VK_CONTROL as i32) < 0))
    });
    let Some((at, ctrl)) = at else { return false };
    let mut pt = POINT { x: at.0, y: at.1 };
    unsafe { ScreenToClient(list, &mut pt) };
    let (.., paths) = selected();
    let mut sel = vec![];
    let mut i = -1isize;
    loop {
        i = put(list, LVM_GETNEXTITEM, i as usize, LVNI_SELECTED as isize);
        if i < 0 {
            break;
        }
        sel.push(i as usize);
    }
    // onto a folder icon
    let mut ht: LVHITTESTINFO = unsafe { std::mem::zeroed() };
    ht.pt = pt;
    let tgt = put(list, LVM_HITTEST, 0, &mut ht as *mut _ as isize);
    if tgt >= 0 && !sel.contains(&(tgt as usize)) {
        let target = ST.with_borrow(|st| st.rows.get(tgt as usize).filter(|r| r.takes_drop()).map(|r| r.path(&st.dir)));
        if let Some(t) = target.filter(|_| !paths.is_empty()) {
            ops::drop_on(paths, &t, ctrl).run(h, true);
            return true;
        }
    }
    let g = Grid::of(list);
    let n = put(list, LVM_GETITEMCOUNT, 0, 0).max(0) as usize;
    let mut taken: HashSet<(i32, i32)> =
        (0..n).filter(|i| !sel.contains(i)).filter_map(|i| g.cell(pos(list, i))).collect();
    let (dx, dy) = (pt.x - from.0, pt.y - from.1);
    for &i in &sel {
        let (x, y) = pos(list, i);
        // taken, or off every monitor: the nearest free cell
        let c = g
            .cell((x + dx, y + dy))
            .filter(|c| !taken.contains(c))
            .unwrap_or_else(|| g.free(&taken, Some(g.nearest((x + dx, y + dy)))));
        taken.insert(c);
        set_pos(list, i, g.at(c));
    }
    save(list);
    unsafe { desk_alpha::request_render(list) };
    true
}

// ---------- Wallpaper Engine (and other live wallpapers) ----------
//
// They look for the "Progman" window (our desktop's class), send it 0x052C and place their window into the
// "WorkerW" child behind the icons. While WorkerW holds a live wallpaper the icon list switches to a 32-bit
// premultiplied ARGB layered surface (UpdateLayeredWindowIndirect) so icons, shadowed labels, and marquee
// selection composite cleanly without color-key halos or click-through breakage.

unsafe fn spawn_workerw(h: HWND) {
    if WORKERW.get() != 0 && IsWindow(WORKERW.get() as HWND) != 0 {
        SetTimer(h, LIVE, 150, None);
        return;
    }
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(h, &mut r);
    let ww = CreateWindowExW(
        0,
        w("WorkerW").as_ptr(),
        ptr::null(),
        WS_CHILD | WS_VISIBLE,
        0,
        0,
        r.right,
        r.bottom,
        h,
        0 as _,
        GetModuleHandleW(ptr::null()),
        ptr::null(),
    );
    SetWindowPos(ww, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); // under the icon list
    WORKERW.set(ww as isize);
    SetTimer(h, LIVE, 150, None);
}

/// Checks for visible children inside WorkerW and updates live-alpha mode + non-fullscreen widget cutouts.
unsafe fn check_live(h: HWND, list: HWND) {
    if list.is_null() {
        return; // asked in the middle of a change: the next timer asks again
    }
    let ww = WORKERW.get() as HWND;
    let (mut live, mut cutouts) = (false, vec![]);
    if !ww.is_null() && IsWindow(ww) != 0 {
        let (vx, vy, ..) = virt();
        let mons = wall::monitors(vx, vy);
        let mut child = GetWindow(ww, GW_CHILD);
        while !child.is_null() {
            if IsWindowVisible(child) != 0 {
                live = true;
                let mut wr: RECT = std::mem::zeroed();
                if GetWindowRect(child, &mut wr) != 0 && wr.right > wr.left && wr.bottom > wr.top {
                    let (mut tl, mut br) = (POINT { x: wr.left, y: wr.top }, POINT { x: wr.right, y: wr.bottom });
                    ScreenToClient(h, &mut tl);
                    ScreenToClient(h, &mut br);
                    let cr = RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y };
                    if !mons.iter().any(|&m| desk_alpha::covers_monitor(cr, m)) {
                        cutouts.push(cr);
                    }
                }
            }
            child = GetWindow(child, GW_HWNDNEXT);
        }
    }
    desk_alpha::set_live(h, list, live, cutouts);
}

/// The desktop's static picture background. false = none to paint.
unsafe fn erase(dc: HDC, _h: HWND) -> bool {
    let (bmp, cw, ch) = WALL.get();
    if bmp != 0 {
        wall::paint(dc, bmp, cw, ch);
        true
    } else {
        false
    }
}

/// Route context-menu keys on the desktop's native list without intercepting the rename editor.
unsafe fn context_key(msg: &MSG) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_APPS, VK_F10, VK_SHIFT};
    let down = matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN);
    if !down && !matches!(msg.message, WM_KEYUP | WM_SYSKEYUP) {
        return false;
    }
    let vk = msg.wParam as u16;
    if vk != VK_APPS && !(vk == VK_F10 && GetKeyState(VK_SHIFT as i32) < 0) {
        return false;
    }

    let list = ST.with_borrow(|st| st.list);
    let desktop = GetParent(list);
    if msg.hwnd != list && msg.hwnd != desktop {
        return false;
    }
    if down && msg.lParam & (1 << 30) == 0 {
        SendMessageW(desktop, WM_CONTEXTMENU, msg.hwnd as usize, -1);
    }
    true
}

/// The desktop's own context menu. An empty click is not an item click even if a previous selection remains.
unsafe fn context_menu(h: HWND, list: HWND, lp: LPARAM) {
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    let (row, at) = if lp == -1 {
        let mut row = -1;
        if IsWindowVisible(list) != 0 {
            row = put(list, LVM_GETNEXTITEM, usize::MAX, (LVNI_FOCUSED | LVNI_SELECTED) as isize);
            if row < 0 {
                row = put(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize);
            }
        }
        let mut rc = RECT { left: LVIR_LABEL as i32, ..Default::default() };
        let mut at = POINT { x: ui::sc(12), y: desk_top() };
        if row >= 0 && put(list, LVM_GETITEMRECT, row as usize, &mut rc as *mut _ as isize) != 0 {
            at = POINT { x: rc.left, y: rc.bottom };
            ClientToScreen(list, &mut at);
        } else {
            ClientToScreen(h, &mut at);
        }
        (row, at)
    } else {
        let at = POINT { x: lp as i16 as i32, y: (lp >> 16) as i16 as i32 };
        let mut hit = LVHITTESTINFO { pt: at, ..Default::default() };
        ScreenToClient(list, &mut hit.pt);
        let row = if IsWindowVisible(list) != 0 {
            let index = put(list, LVM_HITTEST, 0, &mut hit as *mut _ as isize);
            if hit.flags & (LVHT_ONITEMICON | LVHT_ONITEMLABEL | LVHT_ONITEMSTATEICON) != 0 { index } else { -1 }
        } else {
            -1
        };
        (row, at)
    };
    if row < 0 {
        bg_menu(h, Some(at));
    } else if ST.with_borrow(|st| st.rows.get(row as usize).is_some_and(|r| r.kind == Kind::Bin)) {
        let _ = sh::show(h, &[BIN.into()], &[], Some(at));
    } else {
        if put(list, LVM_GETITEMSTATE, row as usize, LVIS_SELECTED as isize) == 0 {
            let mut item = LVITEMW { stateMask: LVIS_SELECTED | LVIS_FOCUSED, ..Default::default() };
            put(list, LVM_SETITEMSTATE, usize::MAX, &item as *const _ as isize);
            item.state = LVIS_SELECTED | LVIS_FOCUSED;
            put(list, LVM_SETITEMSTATE, row as usize, &item as *const _ as isize);
        }
        let (_, dir, paths) = selected();
        if !paths.is_empty() {
            item_menu(h, &dir, &paths, Some(at));
        }
    }
}

/// WorkerW without a wallpaper in it shows the picture wallpaper, like the desktop behind it.
unsafe extern "system" fn workerw_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m == WM_ERASEBKGND {
        let (bmp, cw, ch) = WALL.get();
        if bmp != 0 {
            wall::paint(wp as _, bmp, cw, ch);
        } else {
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(h, &mut r);
            FillRect(wp as _, &r, windows_sys::Win32::Graphics::Gdi::GetSysColorBrush(1) as _);
        }
        return 1;
    }
    DefWindowProcW(h, m, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::Grid;
    use std::collections::HashSet;

    #[test]
    fn grid_cells() {
        let g = Grid::new(100, 90, &[(0, 0, 500, 360)]);
        assert_eq!(g.cell((0, 0)), Some((0, 0)));
        assert_eq!(g.cell((149, 44)), Some((1, 0))); // rounds to the nearest cell
        assert_eq!(g.cell((900, 0)), None); // off the grid
        let mut taken: HashSet<_> = [(0, 0), (0, 1)].into();
        assert_eq!(g.free(&taken, None), (0, 2)); // down the first column first
        taken.insert((2, 2));
        assert_eq!(g.free(&taken, Some((2, 2))), (1, 2)); // nearest free to the wish (ties: lowest)
    }

    #[test]
    fn grid_spans_monitors() {
        // primary 200x180, one monitor left of it that does not start on a cell edge
        let g = Grid::new(100, 90, &[(0, 0, 200, 180), (-250, 0, -10, 90)]);
        assert_eq!(g.cell((-200, 0)), Some((-2, 0)));
        assert_eq!(g.cell((-300, 0)), None); // that cell would stick out of the left monitor
        assert_eq!(g.cell((200, 0)), None); // right of the primary there is nothing
        let mut taken = HashSet::new();
        for want in [(0, 0), (0, 1), (1, 0), (1, 1), (-2, 0)] {
            assert_eq!(g.free(&taken, None), want); // the primary fills first
            taken.insert(want);
        }
    }

    #[test]
    fn desktop_grid_reaches_the_bottom_row() {
        let cy = super::desktop_row_spacing(1038, 82);
        assert_eq!(cy, 79);
        assert_eq!(1038 / cy, 13);
        assert_eq!(super::desktop_row_spacing(120, 96), 96); // do not squeeze short views excessively
    }

    #[test]
    fn desktop_icons_render_in_a_custom_size_list() {
        unsafe {
            // as in the program: without it another test that leaves COM last unloads the shell's DLLs under this one
            super::sh::init();
            let _ = super::InitCommonControlsEx(&super::INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<super::INITCOMMONCONTROLSEX>() as u32,
                dwICC: super::ICC_LISTVIEW_CLASSES,
            });
            let list = super::ImageList_Create(27, 27, super::ILC_COLOR32 | super::ILC_MASK, 1, 1);
            assert_ne!(list, 0);
            super::DESK_IL.set(list as isize);
            let index = super::desktop_icon(0);
            assert!(index >= 0);
            let icon = super::ImageList_GetIcon(list, index, super::ILD_NORMAL);
            assert!(!icon.is_null());
            super::DestroyIcon(icon);
            super::ImageList_Destroy(list);
            super::DESK_IL.set(0);
        }
    }

    #[test]
    fn desktop_follows_the_bars_current_edge() {
        use winrust_common::style::{Side, Style};
        let top = super::RECT { left: 0, top: 0, right: 1920, bottom: 34 };
        let bottom = super::RECT { left: 0, top: 1046, right: 1920, bottom: 1080 };
        assert_eq!(super::bar_strips(Side::Top, Style::Normal, false, top, 1080), (34, 0));
        assert_eq!(super::bar_strips(Side::Bottom, Style::Normal, false, bottom, 1080), (0, 34));
        assert_eq!(super::bar_strips(Side::Bottom, Style::Tiling, false, top, 1080), (34, 0));
        assert_eq!(super::bar_strips(Side::Top, Style::Normal, true, top, 1080), (0, 0));
    }
}
