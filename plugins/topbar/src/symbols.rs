//! Searchable Win+. picker for the WinRust shell.
use super::*;
use std::cell::{Cell, RefCell};
use windows_sys::Win32::Graphics::Dwm::DWMWA_USE_IMMERSIVE_DARK_MODE;

const SEARCH: usize = 1;
const RESULTS: usize = 2;
const SYMBOLS: &[(&str, &str, &str)] = &[
    ("😀", "Sorriso", "emoji smile happy grin"),
    ("😂", "Risada", "emoji laugh tears lol"),
    ("🙂", "Sorriso leve", "emoji smile calm"),
    ("😊", "Alegria", "emoji happy blush"),
    ("😍", "Apaixonado", "emoji heart eyes love"),
    ("🥹", "Emocionado", "emoji tears touched"),
    ("😎", "Óculos escuros", "emoji cool sunglasses"),
    ("🤔", "Pensando", "emoji thinking"),
    ("😭", "Choro", "emoji crying sad"),
    ("🙏", "Agradecimento", "emoji thanks please pray"),
    ("👍", "Positivo", "emoji thumbs up yes like"),
    ("👋", "Aceno", "emoji wave hello"),
    ("👏", "Palmas", "emoji clap applause"),
    ("❤️", "Coração", "emoji heart love"),
    ("🔥", "Fogo", "emoji fire hot"),
    ("✨", "Brilho", "emoji sparkles star"),
    ("🎉", "Festa", "emoji celebration party"),
    ("🚀", "Foguete", "emoji rocket launch"),
    ("💻", "Computador", "emoji computer laptop"),
    ("📁", "Pasta", "emoji folder"),
    ("📌", "Alfinete", "emoji pin"),
    ("🌎", "Planeta", "emoji globe world"),
    ("☕", "Café", "emoji coffee"),
    ("⚠", "Atenção", "symbol warning alert"),
    ("✓", "Marca de verificação", "symbol check done"),
    ("✗", "Marca de erro", "symbol cross incorrect"),
    ("→", "Seta direita", "symbol right arrow"),
    ("←", "Seta esquerda", "symbol left arrow"),
    ("↑", "Seta para cima", "symbol up arrow"),
    ("↓", "Seta para baixo", "symbol down arrow"),
    ("•", "Marcador", "symbol bullet"),
    ("—", "Travessão", "symbol em dash"),
    ("…", "Reticências", "symbol ellipsis"),
    ("°", "Grau", "symbol degree"),
    ("±", "Mais ou menos", "symbol plus minus"),
    ("×", "Multiplicação", "symbol multiplication times"),
    ("÷", "Divisão", "symbol division"),
    ("∞", "Infinito", "symbol infinity"),
    ("©", "Direitos autorais", "symbol copyright"),
    ("®", "Marca registrada", "symbol registered"),
    ("¯\\_(ツ)_/¯", "Dar de ombros", "kaomoji shrug"),
    ("(づ｡◕‿‿◕｡)づ", "Abraço", "kaomoji hug"),
    ("(＾▽＾)", "Feliz", "kaomoji happy smile"),
    ("(╯°□°)╯︵ ┻━┻", "Virar a mesa", "kaomoji table flip angry"),
];

thread_local! {
    static WINDOW: Cell<HWND> = const { Cell::new(null_mut()) };
    static TARGET: Cell<HWND> = const { Cell::new(null_mut()) };
    static RECENT: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    static MATCHES: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

fn name(pt: &'static str, en: &'static str) -> &'static str {
    if lang!() == i18n::Lang::Pt { pt } else { en }
}

fn matches(query: &str, recent: &[usize]) -> Vec<usize> {
    let query = query.to_lowercase();
    let mut rows = if query.trim().is_empty() { recent.to_vec() } else { Vec::new() };
    for (i, (symbol, pt, keywords)) in SYMBOLS.iter().enumerate() {
        let text = format!("{symbol} {pt} {keywords}").to_lowercase();
        if !rows.contains(&i) && query.split_whitespace().all(|word| text.contains(word)) {
            rows.push(i);
        }
    }
    rows
}

unsafe fn refresh(h: HWND) {
    let edit = GetDlgItem(h, SEARCH as i32);
    let mut query = [0; 160];
    GetWindowTextW(edit, query.as_mut_ptr(), query.len() as i32);
    let rows = RECENT.with_borrow(|recent| matches(&wstr_of(&query), recent));
    let list = GetDlgItem(h, RESULTS as i32);
    SendMessageW(list, LB_RESETCONTENT, 0, 0);
    for &i in &rows {
        let (s, pt, en) = SYMBOLS[i];
        let english = en.split_once(' ').map_or(en, |(_, rest)| rest);
        let text = wide(&format!("{s}   {}", name(pt, english)));
        SendMessageW(list, LB_ADDSTRING, 0, text.as_ptr() as isize);
    }
    if !rows.is_empty() {
        SendMessageW(list, LB_SETCURSEL, 0, 0);
    }
    MATCHES.set(rows);
}

unsafe fn insert(h: HWND) {
    let i = SendMessageW(GetDlgItem(h, RESULTS as i32), LB_GETCURSEL, 0, 0);
    let Some(id) = MATCHES.with_borrow(|v| v.get(i as usize).copied()) else { return };
    let target = TARGET.get();
    let owner = GetWindow(h, GW_OWNER);
    if !hist::set_text(owner, SYMBOLS[id].0) {
        return;
    }
    RECENT.with_borrow_mut(|r| {
        r.retain(|&n| n != id);
        r.insert(0, id);
        r.truncate(8);
    });
    DestroyWindow(h);
    if !target.is_null() && IsWindow(target) != 0 {
        force_fg(target);
        if GetForegroundWindow() == target {
            keys(&[VK_CONTROL, b'V' as u16]);
        }
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_COMMAND if wp == SEARCH | ((EN_CHANGE as usize) << 16) => refresh(h),
        WM_COMMAND if wp == RESULTS | ((LBN_DBLCLK as usize) << 16) => insert(h),
        WM_ACTIVATE if wp & 0xffff == WA_INACTIVE as usize => {
            PostMessageW(h, WM_CLOSE, 0, 0);
        }
        WM_DESTROY => WINDOW.set(null_mut()),
        WM_ERASEBKGND => {
            let mut rc = RECT::default();
            GetClientRect(h, &mut rc);
            let dc = wp as HDC;
            SetDCBrushColor(dc, pal().bg);
            FillRect(dc, &rc, GetStockObject(DC_BRUSH));
            return 1;
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let dc = wp as HDC;
            let palette = pal();
            SetTextColor(dc, palette.text);
            SetBkColor(dc, palette.bg);
            SetDCBrushColor(dc, palette.bg);
            return GetStockObject(DC_BRUSH) as isize;
        }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    0
}

pub unsafe fn show(owner: HWND) {
    if !WINDOW.get().is_null() {
        DestroyWindow(WINDOW.get());
        return;
    }
    TARGET.set(GetForegroundWindow());
    let inst = GetModuleHandleW(null());
    let class = wide("WinRustSymbols");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: inst,
        lpszClassName: class.as_ptr(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: (COLOR_WINDOW + 1) as _,
        ..Default::default()
    };
    RegisterClassW(&wc);
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    GetMonitorInfoW(MonitorFromWindow(TARGET.get(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
    let dpi = winrust_common::window_dpi(if TARGET.get().is_null() { owner } else { TARGET.get() }) as i32;
    let sc = |n| n * dpi / 96;
    let h = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        class.as_ptr(),
        wide(name("Emojis e símbolos", "Emoji and symbols")).as_ptr(),
        WS_POPUP | WS_CAPTION | WS_SYSMENU,
        mi.rcWork.right - sc(376),
        mi.rcWork.bottom - sc(392),
        sc(360),
        sc(376),
        owner,
        null_mut(),
        inst,
        null(),
    );
    if h.is_null() {
        return;
    }
    let dark = (!style().light()) as i32;
    DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, &dark as *const _ as _, 4);
    WINDOW.set(h);
    let edit = CreateWindowExW(
        WS_EX_CLIENTEDGE,
        wide("EDIT").as_ptr(),
        null(),
        WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
        sc(12),
        sc(12),
        sc(324),
        sc(28),
        h,
        SEARCH as _,
        inst,
        null(),
    );
    let list = CreateWindowExW(
        WS_EX_CLIENTEDGE,
        wide("LISTBOX").as_ptr(),
        null(),
        WS_CHILD | WS_VISIBLE | WS_VSCROLL | LBS_NOTIFY as u32,
        sc(12),
        sc(48),
        sc(324),
        sc(280),
        h,
        RESULTS as _,
        inst,
        null(),
    );
    let font = GetStockObject(DEFAULT_GUI_FONT);
    SendMessageW(edit, WM_SETFONT, font as usize, 1);
    SendMessageW(list, WM_SETFONT, font as usize, 1);
    refresh(h);
    ShowWindow(h, SW_SHOW);
    force_fg(h);
    SetFocus(edit);
}

pub unsafe fn key(m: &MSG) -> bool {
    let h = WINDOW.get();
    if h.is_null() || m.message != WM_KEYDOWN || (m.hwnd != h && IsChild(h, m.hwnd) == 0) {
        return false;
    }
    let list = GetDlgItem(h, RESULTS as i32);
    match m.wParam as u16 {
        VK_ESCAPE => _ = DestroyWindow(h),
        VK_RETURN => insert(h),
        VK_UP | VK_DOWN if m.hwnd != list => {
            let at = SendMessageW(list, LB_GETCURSEL, 0, 0);
            let n = SendMessageW(list, LB_GETCOUNT, 0, 0);
            if n > 0 {
                let next = at + if m.wParam as u16 == VK_UP { -1 } else { 1 };
                SendMessageW(list, LB_SETCURSEL, next.clamp(0, n - 1) as usize, 0);
            }
        }
        VK_TAB => _ = SetFocus(if m.hwnd == list { GetDlgItem(h, SEARCH as i32) } else { list }),
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn query_searches_symbols_and_keywords_and_keeps_recent_first() {
        use super::{SYMBOLS, matches};
        let rocket = matches("foguete", &[])[0];
        assert_eq!(matches("🚀", &[]), [rocket]);
        assert_eq!(matches("rocket launch", &[]), [rocket]);
        assert_eq!(matches("", &[rocket]).first(), Some(&rocket));
        assert_eq!(matches("", &[rocket]).len(), SYMBOLS.len());
    }
}
