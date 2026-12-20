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
pub const WM_CANDIDATES: u32 = WM_APP + 2;
pub const WM_APPLIED: u32 = WM_APP + 3;
pub const WM_CAPACITY: u32 = WM_APP + 4;

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static PREVIEW: Cell<bool> = const { Cell::new(false) };
    static APPLYING: Cell<bool> = const { Cell::new(false) };
    static REQUESTED: Cell<Option<usize>> = const { Cell::new(None) };
    static PLAN: RefCell<Vec<Item>> = const { RefCell::new(Vec::new()) };
    static RESULT: RefCell<Option<String>> = const { RefCell::new(None) };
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
        (CLEAN, "BUTTON", winrust_common::disk_cleanup::label(), WS_TABSTOP),
        (CAPACITY, "STATIC", "", 0),
        (ITEMS, "LISTBOX", "", WS_TABSTOP | WS_VSCROLL | LBS_NOTIFY as u32 | LBS_MULTIPLESEL as u32),
        (DETAIL, "STATIC", "", 0),
        (APPLY, "BUTTON", t!("Очистить выбранное", "Clean selected", pt: "Limpar selecionados"), WS_TABSTOP),
        (RESTORE, "BUTTON", t!("Восстановить карантин", "Restore quarantine", pt: "Restaurar quarentena"), WS_TABSTOP),
    ] {
        let child = CreateWindowExW(
            if id == ITEMS { WS_EX_CLIENTEDGE } else { 0 },
            wide(class).as_ptr(),
            wide(label).as_ptr(),
            WS_CHILD | extra,
            0,
            0,
            0,
            0,
            h,
            id as _,
            inst,
            null(),
        );
        SendMessageW(child, WM_SETFONT, GetStockObject(DEFAULT_GUI_FONT) as usize, 0);
    }
    layout(h);
}

pub unsafe fn layout(h: HWND) {
    let dpi = APP.with_borrow(|a| a.dpi);
    let scale = |x| x * dpi / 96;
    let mut rect = RECT::default();
    GetClientRect(h, &mut rect);
    let width = rect.right;
    let top = scale(CAP + 4);
    let bottom = rect.bottom - scale(44);
    let controls = [
        (DRIVES, scale(12), top, scale(110), scale(30)),
        (MAP, scale(128), top, scale(80), scale(30)),
        (CLEAN, scale(214), top, scale(126), scale(30)),
        (CAPACITY, scale(354), top + scale(8), width - scale(366), scale(22)),
        (ITEMS, scale(12), top + scale(42), width - scale(24), bottom - top - scale(88)),
        (DETAIL, scale(12), bottom - scale(42), width - scale(24), scale(42)),
        (APPLY, scale(12), bottom + scale(3), scale(194), scale(30)),
        (RESTORE, scale(214), bottom + scale(3), scale(180), scale(30)),
    ];
    for (id, x, y, w, height) in controls {
        let c = GetDlgItem(h, id as i32);
        MoveWindow(c, x, y, w.max(0), height.max(0), 1);
        ShowWindow(c, if id < ITEMS || active() { SW_SHOWNA } else { SW_HIDE });
    }
}

pub unsafe fn reset(h: HWND, drive: char) {
    PLAN.set(Vec::new());
    REQUESTED.set(None);
    SendMessageW(GetDlgItem(h, ITEMS as i32), LB_RESETCONTENT, 0, 0);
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
    let list = GetDlgItem(h, ITEMS as i32);
    SendMessageW(list, LB_RESETCONTENT, 0, 0);
    for i in &items {
        let action = match (i.risk, i.how) {
            (_, How::Quarantine) => t!("Карантин", "Quarantine", pt: "Quarentena"),
            (Risk::Ask, _) => t!("Удаление", "Delete", pt: "Exclusão"),
            (Risk::Rebuild, _) => t!("Можно восстановить сборкой", "Rebuildable", pt: "Recriado na compilação"),
            (Risk::Safe, _) => t!("Временные данные", "Temporary data", pt: "Dados temporários"),
        };
        let row = wide(&format!("{}   ·   {}   ·   {action}", i.label, human(i.bytes)));
        if SendMessageW(list, LB_ADDSTRING, 0, row.as_ptr() as isize) < 0 {
            SendMessageW(list, LB_RESETCONTENT, 0, 0);
            text(
                h,
                DETAIL,
                t!("Не удалось показать список.", "Could not display the list.", pt: "Não foi possível exibir a lista."),
            );
            return;
        }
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
            EnableWindow(GetDlgItem(h, APPLY as i32), selection(h).contains(&true) as i32);
        }
        APPLY => apply(h),
        RESTORE => restore(h),
        _ => {}
    }
}
