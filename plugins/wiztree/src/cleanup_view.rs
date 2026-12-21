//! Drive picker and the cleanup review inside WinRust Disk.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use rs_du::clean::{How, Item, Risk};
use std::cell::Cell;
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

const DRIVES: usize = 101;
const MAP: usize = 102;
const CLEAN: usize = 103;
const CAPACITY: usize = 104;
const ITEMS: usize = 105;
const DETAIL: usize = 106;
const APPLY: usize = 107;
const RESTORE: usize = 108;
const ROW_HEIGHT: i32 = 58;
pub const WM_CANDIDATES: u32 = WM_APP + 2;
pub const WM_APPLIED: u32 = WM_APP + 3;
pub const WM_CAPACITY: u32 = WM_APP + 4;

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static PREVIEW: Cell<bool> = const { Cell::new(false) };
    static APPLYING: Cell<bool> = const { Cell::new(false) };
    static REQUESTED: Cell<Option<usize>> = const { Cell::new(None) };
    static PLAN: RefCell<Vec<Item>> = const { RefCell::new(Vec::new()) };
    static ROWS: RefCell<Vec<ReviewRow>> = const { RefCell::new(Vec::new()) };
    static RESULT: RefCell<Option<String>> = const { RefCell::new(None) };
}

struct ReviewRow {
    label: String,
    size: String,
    action: &'static str,
}

impl From<&Item> for ReviewRow {
    fn from(item: &Item) -> Self {
        let action = match (item.risk, item.how) {
            (_, How::Quarantine) => t!("Карантин", "Quarantine", pt: "Quarentena"),
            (Risk::Ask, _) => t!("Удаление", "Delete", pt: "Exclusão"),
            (Risk::Rebuild, _) => t!("Можно восстановить сборкой", "Rebuildable", pt: "Recriado na compilação"),
            (Risk::Safe, _) => t!("Временные данные", "Temporary data", pt: "Dados temporários"),
        };
        Self { label: item.label.clone(), size: human(item.bytes), action }
    }
}

fn text(h: HWND, id: usize, text: &str) {
    unsafe { SetWindowTextW(GetDlgItem(h, id as i32), wide(text).as_ptr()) };
}

pub fn active() -> bool {
    ACTIVE.get()
}
pub fn applying() -> bool {
    APPLYING.get()
}

pub unsafe fn create(h: HWND) {
    let inst = GetModuleHandleW(null());
    for (id, class, label, extra) in [
        (DRIVES, "BUTTON", "", WS_TABSTOP),
        (MAP, "BUTTON", t!("Карта", "Map", pt: "Mapa"), WS_TABSTOP),
        (CLEAN, "BUTTON", t!("Очистка", "Cleanup", pt: "Limpeza", es: "Limpieza"), WS_TABSTOP),
        (CAPACITY, "STATIC", "", 0),
        (
            ITEMS,
            "LISTBOX",
            "",
            WS_TABSTOP
                | WS_VSCROLL
                | (LBS_NOTIFY | LBS_MULTIPLESEL | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT) as u32,
        ),
        (DETAIL, "STATIC", "", 0),
        (APPLY, "BUTTON", t!("Очистить выбранное", "Clean selected", pt: "Limpar selecionados"), WS_TABSTOP),
        (RESTORE, "BUTTON", t!("Восстановить карантин", "Restore quarantine", pt: "Restaurar quarentena"), WS_TABSTOP),
    ] {
        CreateWindowExW(
            0,
            wide(class).as_ptr(),
            wide(label).as_ptr(),
            WS_CHILD | extra | if class == "BUTTON" { BS_OWNERDRAW as u32 } else { 0 },
            0,
            0,
            0,
            0,
            h,
            id as _,
            inst,
            null(),
        );
    }
    restyle(h);
    layout(h);
}

pub unsafe fn restyle(h: HWND) {
    let (dpi, font) = APP.with_borrow(|a| (a.dpi, a.font));
    for id in [CAPACITY, DETAIL] {
        SendMessageW(GetDlgItem(h, id as i32), WM_SETFONT, font as usize, 1);
    }
    SendMessageW(GetDlgItem(h, ITEMS as i32), LB_SETITEMHEIGHT, 0, (ROW_HEIGHT * dpi / 96) as isize);
    RedrawWindow(h, null(), null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN);
}

pub unsafe fn layout(h: HWND) {
    let dpi = APP.with_borrow(|a| a.dpi);
    let scale = |x| x * dpi / 96;
    let mut rect = RECT::default();
    GetClientRect(h, &mut rect);
    let width = rect.right;
    let top = scale(CAP + 2);
    let bottom = rect.bottom - scale(54);
    let actions = width - scale(397);
    let has_rows = ROWS.with_borrow(|r| !r.is_empty());
    let (detail_x, detail_y, detail_width) = if has_rows {
        (scale(20), bottom - scale(38), width - scale(40))
    } else {
        let inset = (width / 8).max(scale(20));
        (inset, (top + bottom) / 2, width - 2 * inset)
    };
    let controls = [
        (DRIVES, scale(16), top, scale(110), scale(34)),
        (MAP, scale(142), top, scale(90), scale(34)),
        (CLEAN, scale(238), top, scale(112), scale(34)),
        (CAPACITY, scale(372), top + scale(8), width - scale(392), scale(22)),
        (ITEMS, scale(16), top + scale(47), width - scale(32), bottom - top - scale(92)),
        (DETAIL, detail_x, detail_y, detail_width, scale(38)),
        (RESTORE, actions.max(scale(12)), bottom + scale(8), scale(173), scale(34)),
        (APPLY, (actions + scale(181)).max(scale(192)), bottom + scale(8), scale(200), scale(34)),
    ];
    for (id, x, y, w, height) in controls {
        let c = GetDlgItem(h, id as i32);
        MoveWindow(c, x, y, w.max(0), height.max(0), 1);
        let visible = id < ITEMS || active() && (id != ITEMS || has_rows);
        ShowWindow(c, if visible { SW_SHOWNA } else { SW_HIDE });
    }
}

pub unsafe fn measure(m: &mut MEASUREITEMSTRUCT) {
    m.itemHeight = APP.with_borrow(|a| (ROW_HEIGHT * a.dpi / 96) as u32);
}

unsafe fn surface(dc: HDC, r: RECT, color: u32, radius: i32) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let brush = CreateSolidBrush(color);
    if radius == 0 || winrust_common::style::style().square() {
        FillRect(dc, &r, brush);
    } else {
        let old_brush = SelectObject(dc, brush);
        let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
        winrust_common::text::round_rect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
        SelectObject(dc, old_pen);
        SelectObject(dc, old_brush);
    }
    DeleteObject(brush);
}

unsafe fn caption(dc: HDC, text: &str, mut r: RECT, color: u32, align: u32, font: isize) {
    let old = SelectObject(dc, font as _);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, color);
    winrust_common::text::draw_text(
        dc,
        wide(text).as_ptr(),
        -1,
        &mut r,
        align | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    SelectObject(dc, old);
}

pub unsafe fn draw(item: &DRAWITEMSTRUCT) -> bool {
    use winrust_common::style::{on_accent, pal};
    let (dpi, font, bold) = APP.with_borrow(|a| (a.dpi, a.font, a.bold));
    let s = |n| n * dpi / 96;
    let p = pal();
    let dc = item.hDC;
    let r = item.rcItem;
    let chosen = item.itemState & ODS_SELECTED != 0;
    let focused = item.itemState & ODS_FOCUS != 0;
    let disabled = item.itemState & ODS_DISABLED != 0;
    let id = item.CtlID as usize;
    surface(dc, r, p.bg, 0);
    if item.CtlType == ODT_BUTTON {
        let active_tab = id == if active() { CLEAN } else { MAP };
        let primary = id == APPLY && !disabled;
        let bg = if primary {
            p.accent
        } else if chosen || active_tab {
            p.active
        } else if id == MAP || id == CLEAN {
            p.bg
        } else {
            p.hover
        };
        surface(dc, r, bg, s(10));
        if active_tab {
            let mid = (r.left + r.right) / 2;
            surface(
                dc,
                RECT { left: mid - s(9), right: mid + s(9), top: r.bottom - s(4), bottom: r.bottom - s(2) },
                p.accent,
                s(2),
            );
        }
        let mut buf = [0u16; 192];
        let n = GetWindowTextW(item.hwndItem, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
        let name = String::from_utf16_lossy(&buf[..n]);
        let color = if primary {
            on_accent()
        } else if disabled {
            p.dim
        } else {
            p.text
        };
        caption(dc, &name, r, color, DT_CENTER, if active_tab || primary || id == DRIVES { bold } else { font });
    } else if id == ITEMS {
        ROWS.with_borrow(|rows| {
            let Some(row) = rows.get(item.itemID as usize) else { return };
            let tile = RECT { bottom: r.bottom - s(4), right: r.right - s(3), ..r };
            surface(dc, tile, if chosen { p.active } else { p.hover }, s(10));
            let y = (tile.top + tile.bottom - s(18)) / 2;
            let check = RECT { left: tile.left + s(14), top: y, right: tile.left + s(32), bottom: y + s(18) };
            surface(dc, check, if chosen { p.accent } else { p.dim }, s(5));
            if chosen {
                caption(dc, "✓", check, on_accent(), DT_CENTER, bold);
            } else {
                surface(
                    dc,
                    RECT { left: check.left + 1, top: check.top + 1, right: check.right - 1, bottom: check.bottom - 1 },
                    p.hover,
                    s(4),
                );
            }
            let name = RECT {
                left: tile.left + s(45),
                right: tile.right - s(100),
                top: tile.top + s(6),
                bottom: tile.top + s(28),
            };
            caption(dc, &row.label, name, p.text, DT_LEFT, bold);
            caption(
                dc,
                row.action,
                RECT { top: name.bottom - s(1), bottom: tile.bottom - s(5), ..name },
                p.dim,
                DT_LEFT,
                font,
            );
            caption(
                dc,
                &row.size,
                RECT { left: tile.right - s(90), right: tile.right - s(14), ..tile },
                p.text,
                DT_RIGHT,
                bold,
            );
        });
    } else {
        return false;
    }
    if focused {
        let d = s(3);
        DrawFocusRect(dc, &RECT { left: r.left + d, top: r.top + d, right: r.right - d, bottom: r.bottom - d });
    }
    true
}

unsafe fn set_rows(h: HWND, rows: Vec<ReviewRow>) -> bool {
    let list = GetDlgItem(h, ITEMS as i32);
    let labels: Vec<_> = rows.iter().map(|r| wide(&format!("{} · {} · {}", r.label, r.size, r.action))).collect();
    SendMessageW(list, LB_RESETCONTENT, 0, 0);
    ROWS.set(rows);
    for label in labels {
        if SendMessageW(list, LB_ADDSTRING, 0, label.as_ptr() as isize) < 0 {
            SendMessageW(list, LB_RESETCONTENT, 0, 0);
            ROWS.set(Vec::new());
            layout(h);
            return false;
        }
    }
    layout(h);
    true
}

pub unsafe fn reset(h: HWND, drive: char) {
    PLAN.set(Vec::new());
    REQUESTED.set(None);
    set_rows(h, Vec::new());
    EnableWindow(GetDlgItem(h, APPLY as i32), 0);
    EnableWindow(GetDlgItem(h, RESTORE as i32), 0);
    text(h, DRIVES, &format!("{drive}: ▾"));
    text(h, CAPACITY, "");
    text(h, DETAIL, t!("Чтение диска…", "Reading the drive…", pt: "Analisando a unidade…"));
}

pub fn read_capacity(h: HWND, drive: char, generation: usize) {
    let (mut free, mut total) = (0, 0);
    let root = wide(&format!("{drive}:\\"));
    unsafe {
        if GetDiskFreeSpaceExW(root.as_ptr(), &mut free, &mut total, null_mut()) != 0 {
            let p = Box::into_raw(Box::new((free, total)));
            if PostMessageW(h, WM_CAPACITY, generation, p as isize) == 0 {
                drop(Box::from_raw(p));
            }
        }
    }
}

pub unsafe fn capacity_ready(h: HWND, generation: usize, lp: LPARAM) {
    let (free, total) = *Box::from_raw(lp as *mut (u64, u64));
    if APP.with_borrow(|a| a.generation == generation) {
        text(h, CAPACITY, &tf!("Свободно {} из {}", "{} free of {}", pt: "{} livres de {}", human(free), human(total)));
    }
}

pub unsafe fn show(h: HWND, cleanup: bool, preview: bool) {
    ACTIVE.set(cleanup);
    PREVIEW.set(PREVIEW.get() || preview);
    layout(h);
    for id in [MAP, CLEAN] {
        InvalidateRect(GetDlgItem(h, id as i32), null(), 0);
    }
    if cleanup {
        scan_ready(h);
    }
    InvalidateRect(h, null(), 0);
}

pub unsafe fn scan_ready(h: HWND) {
    if !active() || applying() {
        return;
    }
    if PREVIEW.get() {
        if ROWS.with_borrow(Vec::is_empty) {
            set_rows(
                h,
                vec![
                    ReviewRow {
                        label: t!("Временные файлы", "Temporary files", pt: "Arquivos temporários").into(),
                        size: "840 MB".into(),
                        action: t!("Временные данные", "Temporary data", pt: "Dados temporários"),
                    },
                    ReviewRow {
                        label: t!("Папки сборки", "Build folders", pt: "Pastas de compilação").into(),
                        size: "2.4 GB".into(),
                        action: t!("Можно восстановить сборкой", "Rebuildable", pt: "Recriado na compilação"),
                    },
                    ReviewRow {
                        label: t!("Старые установщики", "Old installers", pt: "Instaladores antigos").into(),
                        size: "690 MB".into(),
                        action: t!("Карантин", "Quarantine", pt: "Quarentena"),
                    },
                ],
            );
        }
        text(h, DETAIL, t!("Демонстрационные данные", "Sample data", pt: "Dados de demonstração"));
        return;
    }
    let (tree, drive, generation, status) =
        APP.with_borrow(|a| (a.tree.clone(), a.drive, a.generation, a.status.clone()));
    let Some(tree) = tree else {
        text(h, DETAIL, &status);
        return;
    };
    if REQUESTED.replace(Some(generation)) == Some(generation) {
        return;
    }
    text(
        h,
        DETAIL,
        t!("Поиск элементов для очистки…", "Looking for cleanup candidates…", pt: "Procurando itens que podem ser limpos…"),
    );
    let hwnd = h as usize;
    std::thread::spawn(move || {
        let items = rs_du::clean::candidates(&tree.recs, &tree.tot, drive);
        let p = Box::into_raw(Box::new(items));
        unsafe {
            if PostMessageW(hwnd as HWND, WM_CANDIDATES, generation, p as isize) == 0 {
                drop(Box::from_raw(p));
            }
        }
    });
}

pub unsafe fn candidates_ready(h: HWND, generation: usize, lp: LPARAM) {
    let items = *Box::from_raw(lp as *mut Vec<Item>);
    if !APP.with_borrow(|a| a.generation == generation) {
        return;
    }
    if !set_rows(h, items.iter().map(ReviewRow::from).collect()) {
        text(
            h,
            DETAIL,
            t!("Не удалось показать список.", "Could not display the list.", pt: "Não foi possível exibir a lista."),
        );
        return;
    }
    let message = RESULT.take().unwrap_or_else(|| {
        if items.is_empty() {
            t!("Нет элементов для очистки. Откройте карту, чтобы посмотреть занятое место.", "No cleanup candidates. Open the map to review disk usage.", pt: "Nenhum item para limpeza. Abra o mapa para ver o espaço ocupado.").into()
        } else {
            t!("Выберите, что очистить.", "Select the items to clean.", pt: "Selecione os itens que deseja limpar.").into()
        }
    });
    text(h, DETAIL, &message);
    PLAN.set(items);
    EnableWindow(GetDlgItem(h, RESTORE as i32), 1);
}

unsafe fn selection(h: HWND) -> Vec<bool> {
    let list = GetDlgItem(h, ITEMS as i32);
    (0..PLAN.with_borrow(Vec::len)).map(|i| SendMessageW(list, LB_GETSEL, i, 0) > 0).collect()
}

unsafe fn apply(h: HWND) {
    let selected = selection(h);
    let count = selected.iter().filter(|s| **s).count();
    if count == 0 || applying() || PREVIEW.get() {
        return;
    }
    let drive = APP.with_borrow(|a| a.drive);
    let msg = tf!("Очистить {0} выбранных элементов на {drive}:? Удаление нельзя отменить; файлы в карантине можно восстановить.", "Clean {0} selected entries on {drive}:? Deleted files cannot be restored; quarantined files can.", pt: "Limpar {0} itens selecionados em {drive}:? A exclusão é definitiva. Arquivos em quarentena podem ser restaurados.", count);
    if MessageBoxW(
        h,
        wide(&msg).as_ptr(),
        wide(winrust_common::disk_cleanup::label()).as_ptr(),
        MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
    ) != IDYES
    {
        return;
    }
    begin_operation(h);
    text(h, DETAIL, t!("Очистка диска…", "Cleaning selected items…", pt: "Limpando os itens selecionados…"));
    let items = PLAN.take();
    let hwnd = h as usize;
    std::thread::spawn(move || {
        let report = match rs_du::clean::apply_selection(&items, &selected, drive) {
            Ok((freed, held)) => {
                tf!("Освобождено {}, в карантине {}", "Freed {}, quarantined {}", pt: "Liberado: {}. Em quarentena: {}.", human(freed), human(held))
            }
            Err(error) => error.to_owned(),
        };
        post_report(hwnd, report);
    });
}

unsafe fn begin_operation(h: HWND) {
    APPLYING.set(true);
    for id in [ITEMS, APPLY, RESTORE, DRIVES, MAP, CLEAN] {
        EnableWindow(GetDlgItem(h, id as i32), 0);
    }
}

fn post_report(h: usize, report: String) {
    let p = Box::into_raw(Box::new(report));
    unsafe {
        if PostMessageW(h as HWND, WM_APPLIED, 0, p as isize) == 0 {
            drop(Box::from_raw(p));
        }
    }
}

unsafe fn restore(h: HWND) {
    if PREVIEW.get() {
        return;
    }
    let drive = APP.with_borrow(|a| a.drive);
    let msg = tf!("Восстановить карантин на {drive}:?", "Restore quarantined items on {drive}:?", pt: "Restaurar os itens em quarentena em {drive}:?");
    if MessageBoxW(h, wide(&msg).as_ptr(), wide("WinRust Disk").as_ptr(), MB_YESNO | MB_DEFBUTTON2) != IDYES {
        return;
    }
    begin_operation(h);
    text(h, DETAIL, t!("Восстановление…", "Restoring…", pt: "Restaurando…"));
    let hwnd = h as usize;
    std::thread::spawn(move || {
        let report = match rs_du::clean::restore(drive) {
            Ok((restored, kept)) => {
                tf!("Восстановлено {}, осталось в карантине {}", "{} restored, {} still in quarantine", pt: "{} restaurados, {} ainda em quarentena", restored, kept)
            }
            Err(error) => error.to_owned(),
        };
        post_report(hwnd, report);
    });
}

pub unsafe fn applied(h: HWND, lp: LPARAM) {
    let report = *Box::from_raw(lp as *mut String);
    APPLYING.set(false);
    for id in [ITEMS, DRIVES, MAP, CLEAN] {
        EnableWindow(GetDlgItem(h, id as i32), 1);
    }
    RESULT.set(Some(report));
    let drive = APP.with_borrow(|a| a.drive);
    rescan(h, drive);
}

pub unsafe fn command(h: HWND, wp: usize) {
    if applying() {
        return;
    }
    match wp & 0xffff {
        DRIVES if !PREVIEW.get() => {
            let drives = winrust_common::disk_cleanup::volumes();
            let m = CreatePopupMenu();
            if m.is_null() {
                return;
            }
            for (i, (_, name)) in drives.iter().enumerate() {
                AppendMenuW(m, MF_STRING, i + 1, wide(&name.replace('&', "&&")).as_ptr());
            }
            let mut at = RECT::default();
            GetWindowRect(GetDlgItem(h, DRIVES as i32), &mut at);
            let i = TrackPopupMenu(m, TPM_RETURNCMD, at.left, at.bottom, 0, h, null());
            DestroyMenu(m);
            if let Some((drive, _)) = drives.get((i as usize).wrapping_sub(1)) {
                RESULT.set(None);
                rescan(h, *drive);
            }
        }
        MAP => show(h, false, false),
        CLEAN => show(h, true, false),
        ITEMS if wp >> 16 == LBN_SELCHANGE as usize => {
            let list = GetDlgItem(h, ITEMS as i32);
            let i = SendMessageW(list, LB_GETCARETINDEX, 0, 0);
            PLAN.with_borrow(|p| {
                if let Some(item) = p.get(i as usize) {
                    text(h, DETAIL, item.note);
                }
            });
            EnableWindow(GetDlgItem(h, APPLY as i32), (!PREVIEW.get() && selection(h).contains(&true)) as i32);
        }
        APPLY => apply(h),
        RESTORE => restore(h),
        _ => {}
    }
}
