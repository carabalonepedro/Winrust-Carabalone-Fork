//! wintools on its own, as the search or a double click opens it: all the tools, one click each.
use crate::{TOOLS, draw, gui::*, theme};
use std::cell::Cell;
use windows_sys::Win32::{Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW};
use winrust_common::{style::pal, t};

thread_local! {
    static AT: Cell<usize> = const { Cell::new(0) };
}
const COLUMNS: usize = 2;
const ROWS: usize = TOOLS.len().div_ceil(COLUMNS);
const PAD: i32 = 16;
const GAP: i32 = 8;

/// In the order of TOOLS: the name, and what it does.
fn names() -> [(&'static str, &'static str); TOOLS.len()] {
    [
        (
            t!("Блокнот", "Notepad", pt: "Bloco de Notas"),
            t!("Тексты и заметки", "Texts and notes", pt: "Textos e anotações"),
        ),
        (
            t!("Калькулятор", "Calculator", pt: "Calculadora"),
            t!("Счёт и перевод единиц", "Sums and unit conversion", pt: "Contas e conversão de unidades"),
        ),
        (
            t!("Редактор реестра", "Registry Editor", pt: "Editor do Registro"),
            t!("Настройки внутри Windows", "Windows' inner settings", pt: "Configurações internas do Windows"),
        ),
        (
            t!("Просмотр событий", "Event Viewer", pt: "Visualizador de Eventos"),
            t!("Ошибки и журналы", "Errors and logs", pt: "Erros e registros"),
        ),
        (
            t!("Диспетчер устройств", "Device Manager", pt: "Gerenciador de Dispositivos"),
            t!("Оборудование и драйверы", "Hardware and drivers", pt: "Peças e drivers"),
        ),
        (
            t!("Управление дисками", "Disk Management", pt: "Gerenciamento de Disco"),
            t!("Диски и разделы", "Disks and partitions", pt: "Discos e partições"),
        ),
        (t!("Плеер", "Player", pt: "Player"), t!("Видео и музыка", "Video and music", pt: "Vídeos e músicas")),
        (
            t!("Уведомления", "Notifications", pt: "Notificações"),
            t!("Что показывали программы", "What programs have shown", pt: "O que os programas avisaram"),
        ),
    ]
}

fn card(h: HWND, i: usize) -> RECT {
    let ((cx, cy), top) = (client(h), theme::head(h) + px(4));
    let w = (cx - px(2 * PAD) - px(GAP) * (COLUMNS as i32 - 1)) / COLUMNS as i32;
    let t = (cy - top - px(PAD) - px(GAP) * (ROWS as i32 - 1)) / ROWS as i32;
    let (x, y) = (px(PAD) + (i % COLUMNS) as i32 * (w + px(GAP)), top + (i / COLUMNS) as i32 * (t + px(GAP)));
    RECT { left: x, top: y, right: x + w, bottom: y + t }
}

fn paint(h: HWND, dc: HDC, _: RECT) {
    let p = pal();
    for (i, (name, what)) in names().into_iter().enumerate() {
        let (r, on) = (card(h, i), AT.get() == i);
        draw::round(
            dc,
            &r,
            draw::corner(12),
            if on { p.hover } else { draw::card() },
            Some(if on { p.accent } else { p.line }),
        );
        let (side, x) = (px(32), r.left + px(16));
        unsafe {
            let icon = LoadImageW(
                GetModuleHandleW(std::ptr::null()),
                (i + 1) as *const u16,
                IMAGE_ICON,
                side,
                side,
                LR_SHARED,
            );
            DrawIconEx(dc, x, (r.top + r.bottom - side) / 2, icon, side, side, 0, std::ptr::null_mut(), DI_NORMAL);
        }
        let mid = (r.top + r.bottom) / 2;
        let line = |top, bottom| RECT { left: x + side + px(14), top, right: r.right - px(12), bottom };
        let format = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
        draw::text(dc, name, line(mid - px(21), mid), p.text, &draw::ui(14, 600), format);
        draw::text(dc, what, line(mid, mid + px(20)), p.dim, &draw::ui(12, 400), format);
    }
}

/// Where an arrow key leads; it stays where there is nothing further on.
fn beside(at: usize, key: u16) -> usize {
    let to = match key {
        VK_LEFT if !at.is_multiple_of(COLUMNS) => at - 1,
        VK_RIGHT if at % COLUMNS + 1 < COLUMNS => at + 1,
        VK_UP => at.checked_sub(COLUMNS).unwrap_or(at),
        VK_DOWN => at + COLUMNS,
        _ => at,
    };
    if to < TOOLS.len() { to } else { at }
}

fn select(h: HWND, i: usize) {
    if AT.replace(i) != i {
        redraw(h);
    }
}

fn open(h: HWND) {
    let tool = TOOLS[AT.get()];
    match std::env::current_exe().and_then(|e| std::process::Command::new(e).arg(tool).spawn()) {
        Ok(_) => unsafe {
            DestroyWindow(h);
        },
        Err(e) => info(h, &e.to_string()),
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let under = || (0..TOOLS.len()).find(|&i| draw::inside(&card(h, i), draw::point(lp)));
    match msg {
        WM_CREATE => theme::own_paint(h, paint),
        WM_SIZE => redraw(h),
        WM_MOUSEMOVE => {
            if let Some(i) = under() {
                select(h, i);
                draw::hand();
            }
        }
        WM_LBUTTONUP => {
            if let Some(i) = under() {
                select(h, i);
                open(h);
            }
        }
        WM_KEYDOWN => match wp as u16 {
            VK_RETURN | VK_SPACE => open(h),
            VK_ESCAPE => unsafe {
                DestroyWindow(h);
            },
            k => select(h, beside(AT.get(), k)),
        },
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

pub fn run() {
    ICON.store(10, std::sync::atomic::Ordering::Relaxed);
    unsafe {
        windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(w("WinRust.wintools").as_ptr());
    }
    let h = window(
        "wintools-hub",
        t!("Стандартные", "Accessories", pt: "Acessórios"),
        620,
        440,
        proc,
        WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        0,
    );
    crate::gui::run(h, &[]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arrows_stay_on_the_cards() {
        assert_eq!([VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN].map(|k| beside(0, k)), [0, 1, 0, 2]);
        assert_eq!([VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN].map(|k| beside(7, k)), [6, 7, 5, 7]);
    }
}
