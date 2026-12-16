//! The newest events of any channel, filtered by level and text; the message of the selected one below.
//! A channel can be exported to .evtx, and cleared once its copy is saved.
use crate::{draw, gui::*, theme};
use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    Graphics::Gdi::*,
    System::{EventLog::*, Time::*},
};
use winrust_common::{t, tf};

const COUNT: usize = 1000; // shortcut: newest 1000 per log, add paging when someone needs older ones
const LOGS: [&str; 4] = ["System", "Application", "Security", "Setup"]; // first in the list, then every other channel
/// (label, the query) of the levels.
fn levels() -> [(&'static str, &'static str); 3] {
    [
        (t!("Все", "All", pt: "Tudo"), "*"),
        (
            t!("Ошибки и предупреждения", "Errors and warnings", pt: "Erros e avisos"),
            "*[System[(Level=1 or Level=2 or Level=3)]]",
        ),
        (t!("Только ошибки", "Errors only", pt: "Só erros"), "*[System[(Level=1 or Level=2)]]"),
    ]
}
const LEVELS: usize = 10; // the segments

struct Evt {
    h: EVT_HANDLE,
    provider: String,
    xml: String,
}

impl Drop for Evt {
    fn drop(&mut self) {
        unsafe { EvtClose(self.h) };
    }
}

thread_local! {
    static EVENTS: RefCell<Vec<Evt>> = const { RefCell::new(Vec::new()) };
    static CTL: Cell<[isize; 4]> = const { Cell::new([0; 4]) }; // log combo, list, message, search
    static LEVEL: Cell<usize> = const { Cell::new(0) };
    static ONLY: RefCell<String> = const { RefCell::new(String::new()) }; // only events of this number
    static TITLE: RefCell<String> = const { RefCell::new(String::new()) }; // the first line of the shown message
    static ROWS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) }; // list row -> event
}

fn channels() -> Vec<String> {
    let mut all: Vec<String> = LOGS.iter().map(|s| s.to_string()).collect();
    let e = unsafe { EvtOpenChannelEnum(0, 0) };
    if e == 0 {
        return all;
    }
    let mut more = vec![];
    let mut b = [0u16; 512];
    let mut used = 0;
    while unsafe { EvtNextChannelPath(e, b.len() as u32, b.as_mut_ptr(), &mut used) } != 0 {
        let name = from_w(&b);
        if !LOGS.contains(&name.as_str()) {
            more.push(name);
        }
    }
    unsafe { EvtClose(e) };
    more.sort_by_key(|n| n.to_lowercase());
    all.extend(more);
    all
}

/// How a log is called in the list; only the four main ones have names of their own.
fn log_name(log: &str) -> &str {
    match log {
        "System" => t!("Система", "System", pt: "Sistema"),
        "Application" => t!("Приложения", "Application", pt: "Aplicativos"),
        "Security" => t!("Безопасность", "Security", pt: "Segurança"),
        "Setup" => t!("Установка", "Setup", pt: "Instalação"),
        _ => log,
    }
}

fn channel() -> String {
    let i = send(ctl_h(0), CB_GETCURSEL, 0, 0);
    LOGS.get(i as usize).map_or_else(|| text(ctl_h(0)), |s| s.to_string())
}

fn query() -> &'static str {
    levels()[LEVEL.get()].1
}

/// Fills the list with the loaded events that contain the search text in their source, id or data.
fn show() {
    let needle = text(ctl_h(3)).to_lowercase();
    let only = ONLY.with_borrow(Clone::clone);
    clear(ctl_h(1));
    detail("");
    send(ctl_h(1), WM_SETREDRAW, 0, 0);
    let rows: Vec<usize> = EVENTS.with_borrow(|v| {
        v.iter()
            .enumerate()
            .filter(|(_, e)| only.is_empty() || field(&e.xml, "EventID", None) == Some(&only))
            .filter(|(_, e)| needle.is_empty() || e.xml.to_lowercase().contains(&needle))
            .map(|(i, _)| i)
            .collect()
    });
    let (today, before) = (crate::notify::now()[..10].to_string(), crate::notify::yesterday());
    for &i in &rows {
        let Some(cells) = EVENTS.with_borrow(|v| {
            v.get(i).map(|e| {
                let field = |tag, attr| field(&e.xml, tag, attr).unwrap_or("").to_string();
                [
                    level(&field("Level", None)),
                    when(&local_time(&field("TimeCreated", Some("SystemTime"))), &today, &before),
                    e.provider.clone(),
                    field("EventID", None),
                ]
            })
        }) else {
            continue;
        };
        row(ctl_h(1), &cells.each_ref().map(String::as_str));
    }
    send(ctl_h(1), WM_SETREDRAW, 1, 0);
    stretch(ctl_h(1), 2);
    ROWS.set(rows);
    let main = unsafe { GetParent(ctl_h(1)) };
    set_text(unsafe { GetDlgItem(main, SAME) }, &same_label());
    redraw(main);
}

/// The details under the list: the first line as a title, the rest as text.
fn detail(s: &str) {
    let (title, rest) = s.split_once('\n').unwrap_or((s, ""));
    TITLE.set(title.trim().to_string());
    set_text(ctl_h(2), &rest.trim_start().replace("\r\n", "\n").replace('\n', "\r\n"));
    let main = unsafe { GetParent(ctl_h(2)) };
    for id in [COPY, SAME] {
        show_if(unsafe { GetDlgItem(main, id) }, !s.is_empty() || (id == SAME && !ONLY.with_borrow(String::is_empty)));
    }
    redraw(main);
}

/// The number of the selected event.
fn number() -> Option<String> {
    let i = selected(ctl_h(1)).and_then(|i| ROWS.with_borrow(|r| r.get(i).copied()))?;
    EVENTS.with_borrow(|v| field(&v.get(i)?.xml, "EventID", None).map(str::to_string))
}

fn same_label() -> String {
    if !ONLY.with_borrow(String::is_empty) {
        return t!("Показать все", "Show all", pt: "Ver todos").into();
    }
    let n = number().unwrap_or_default();
    tf!("Другие {n}", "Others of {n}", pt: "Ver outros do {n}")
}

/// "2026-12-14 13:11:12" -> "today, 13:11" or "14/12, 13:11".
fn when(s: &str, today: &str, yesterday: &str) -> String {
    let Some((day, time)) = s.split_once(' ') else { return s.to_string() };
    let date: Vec<&str> = day.split('-').collect();
    let &[y, m, d] = date.as_slice() else { return s.to_string() };
    let time = time.get(..5).unwrap_or(time);
    if day == today {
        return tf!("сегодня, {time}", "today, {time}", pt: "hoje, {time}");
    }
    if day == yesterday {
        return tf!("вчера, {time}", "yesterday, {time}", pt: "ontem, {time}");
    }
    let year = if today.starts_with(y) { String::new() } else { tf!(".{y}", "/{y}") };
    tf!("{d}.{m}{year}, {time}", "{m}/{d}{year}, {time}", pt: "{d}/{m}{year}, {time}")
}

/// Asks where to, then writes the channel (with the level filter) as .evtx. true = the file is written.
fn export(h: HWND, query: &str) -> bool {
    let Some(mut to) = save_file(h, "", "*.evtx|*.evtx|") else { return false };
    if to.extension().is_none() {
        to.set_extension("evtx");
    }
    // written beside the target first: a failed export must not cost an older file
    let mut tmp = to.clone().into_os_string();
    tmp.push(format!(".{}.evtx", std::process::id()));
    let log = channel();
    let ok = unsafe {
        EvtExportLog(
            0,
            w(&log).as_ptr(),
            w(query).as_ptr(),
            w(&tmp.to_string_lossy()).as_ptr(),
            EvtExportLogChannelPath,
        )
    } != 0
        && std::fs::rename(&tmp, &to).is_ok();
    if !ok {
        let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
        let _ = std::fs::remove_file(&tmp);
        os_error(h, &log, code);
    }
    ok
}

fn clear_log(h: HWND) {
    let log = channel();
    let ask = tf!(
        "Очистить журнал «{log}»? Сначала сохраните его копию: без неё журнал не очищается.",
        "Clear the '{log}' log? Save a copy first: without one it is not cleared.",
        pt: "Limpar o registro “{log}”? Antes salve uma cópia: sem ela, nada é limpo."
    );
    // the copy holds everything, whatever the level filter says
    if !confirm(h, &ask) || !export(h, "*") {
        return;
    }
    if unsafe { EvtClearLog(0, w(&log).as_ptr(), null(), 0) } == 0 {
        let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
        return os_error(h, &log, code);
    }
    load(h);
}

fn ctl_h(i: usize) -> HWND {
    CTL.get()[i] as HWND
}

/// The first `<tag ...>` element: its attribute `attr`, or its text when `attr` is None.
pub fn field<'a>(xml: &'a str, tag: &str, attr: Option<&str>) -> Option<&'a str> {
    let open = format!("<{tag}");
    let at = xml
        .match_indices(&open)
        .map(|m| m.0 + open.len())
        .find(|&i| matches!(xml.as_bytes().get(i), Some(b' ' | b'>' | b'/')))?;
    let rest = &xml[at..];
    let end = rest.find('>')?;
    match attr {
        Some(a) => {
            let key = format!(" {a}='");
            let v = &rest[..end][rest[..end].find(&key)? + key.len()..];
            v.split('\'').next()
        }
        None => rest[end + 1..].split('<').next(),
    }
}

/// "2026-12-14T10:11:12.5Z" (UTC) -> local "2026-12-14 13:11:12".
fn local_time(s: &str) -> String {
    let n: Vec<u16> = s.split(['-', 'T', ':', '.', 'Z']).filter_map(|p| p.parse().ok()).take(6).collect();
    let [y, mo, d, h, mi, sec] = n[..] else { return s.to_string() };
    let utc = SYSTEMTIME {
        wYear: y,
        wMonth: mo,
        wDayOfWeek: 0,
        wDay: d,
        wHour: h,
        wMinute: mi,
        wSecond: sec,
        wMilliseconds: 0,
    };
    let (mut ft, mut l): (FILETIME, SYSTEMTIME) = unsafe { std::mem::zeroed() };
    unsafe {
        if SystemTimeToFileTime(&utc, &mut ft) == 0 || SystemTimeToTzSpecificLocalTime(null(), &utc, &mut l) == 0 {
            return s.to_string();
        }
    }
    format!("{}-{:02}-{:02} {:02}:{:02}:{:02}", l.wYear, l.wMonth, l.wDay, l.wHour, l.wMinute, l.wSecond)
}

/// The level with its icon, for a `Look::State` column.
fn level(n: &str) -> String {
    let (icon, name) = match n {
        "1" => (theme::ERROR, t!("Критический", "Critical", pt: "Crítico")),
        "2" => (theme::ERROR, t!("Ошибка", "Error", pt: "Erro")),
        "3" => (theme::WARNING, t!("Предупреждение", "Warning", pt: "Aviso")),
        "5" => (theme::INFO, t!("Подробно", "Verbose", pt: "Detalhe")),
        _ => (theme::INFO, t!("Сведения", "Information", pt: "Informação")),
    };
    format!("{icon}{name}")
}

fn render_xml(h: EVT_HANDLE) -> String {
    let (mut used, mut props) = (0, 0);
    unsafe {
        EvtRender(0, h, EvtRenderEventXml, 0, null_mut(), &mut used, &mut props);
        let mut b = vec![0u16; used as usize / 2 + 1];
        if EvtRender(0, h, EvtRenderEventXml, (b.len() * 2) as u32, b.as_mut_ptr().cast(), &mut used, &mut props) == 0 {
            return String::new();
        }
        from_w(&b)
    }
}

/// The publisher's text for the event; the raw XML when the publisher has none.
fn message(e: &Evt) -> String {
    let xml = e.xml.replace("><", ">\n<");
    unsafe {
        let meta = EvtOpenPublisherMetadata(0, w(&e.provider).as_ptr(), null(), 0, 0);
        if meta != 0 {
            let mut used = 0;
            EvtFormatMessage(meta, e.h, 0, 0, null(), EvtFormatMessageEvent, 0, null_mut(), &mut used);
            let mut b = vec![0u16; used as usize + 1];
            let ok = used > 0
                && EvtFormatMessage(
                    meta,
                    e.h,
                    0,
                    0,
                    null(),
                    EvtFormatMessageEvent,
                    b.len() as u32,
                    b.as_mut_ptr(),
                    &mut used,
                ) != 0;
            EvtClose(meta);
            if ok {
                return format!("{}\n\n{xml}", from_w(&b));
            }
        }
    }
    format!("{}\n{xml}", t!("Описания нет", "No description", pt: "Sem descrição"))
}

fn load(h: HWND) {
    let log = channel();
    let log = log.as_str();
    clear(ctl_h(1));
    detail("");
    EVENTS.set(Vec::new());
    let q =
        unsafe { EvtQuery(0, w(log).as_ptr(), w(query()).as_ptr(), EvtQueryChannelPath | EvtQueryReverseDirection) };
    if q == 0 {
        let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
        return os_error(h, log, code); // Security needs administrator
    }
    let mut events = Vec::new();
    let mut batch = [0isize; 64];
    let mut n = 0;
    while events.len() < COUNT && unsafe { EvtNext(q, batch.len() as u32, batch.as_mut_ptr(), 2000, 0, &mut n) } != 0 {
        for &eh in &batch[..n as usize] {
            let xml = render_xml(eh);
            let provider = field(&xml, "Provider", Some("Name")).unwrap_or("").to_string();
            events.push(Evt { h: eh, provider, xml });
        }
    }
    unsafe { EvtClose(q) };
    EVENTS.set(events);
    show();
}

const COPY: i32 = 21;
const SAME: i32 = 22;
/// The height of the details, without the status line.
const DETAIL: i32 = 128;
/// The width of the buttons beside them.
const SIDE: i32 = 176;

fn paint(h: HWND, dc: HDC, r: RECT) {
    let p = winrust_common::style::pal();
    draw::line(dc, r.left, r.right, theme::head(h) + px(49));
    let top = r.bottom - px(theme::STATUS + DETAIL);
    draw::line(dc, r.left, r.right, top);
    let title = TITLE.with_borrow(Clone::clone);
    let (title, ink) = if title.is_empty() {
        (t!("Выберите событие", "Pick an event", pt: "Escolha um evento").to_string(), p.dim)
    } else {
        (title, p.text)
    };
    let at = RECT { left: px(16), top: top + px(10), right: r.right - px(SIDE + 16), bottom: top + px(34) };
    draw::text(dc, &title, at, ink, &draw::ui(14, 600), DT_LEFT | draw::ONE | DT_END_ELLIPSIS);
    let (n, all) = (ROWS.with_borrow(Vec::len), EVENTS.with_borrow(Vec::len));
    let log = text(ctl_h(0));
    theme::status(
        dc,
        r,
        &tf!("Событий: {n} из {all}", "{n} of {all} events", pt: "{n} de {all} eventos"),
        &[&tf!("Журнал: {log}", "Log: {log}", pt: "Registro: {log}")],
    );
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            theme::own_paint(h, paint);
            let names = channels();
            let log = combo(h, 1, &names.iter().map(|n| log_name(n)).collect::<Vec<_>>());
            segments(h, LEVELS, &levels().map(|l| l.0));
            pick_segment(h, LEVELS, 3, 0);
            let search = field_(h);
            let cols = [
                (t!("Уровень", "Level", pt: "Nível"), 150, Look::State),
                (t!("Время", "When", pt: "Quando"), 150, Look::Dim),
                (t!("Источник", "Source", pt: "Origem"), 340, Look::Text),
                (t!("Код", "Number", pt: "Número"), 100, Look::Text),
            ];
            let list = list(h, 2, &cols);
            let text = ctl(h, "EDIT", "", WS_VSCROLL | (ES_MULTILINE | ES_READONLY) as u32, 0, 3);
            CTL.set([log as isize, list as isize, text as isize, search as isize]);
            button(h, 20, "\u{E72C}", KIND_FLAT);
            menu_button(
                h,
                23,
                "\u{E712}",
                KIND_FLAT,
                &[
                    (2, t!("Обновить\tF5", "Refresh\tF5", pt: "Atualizar\tF5")),
                    (6, t!("Экспорт в .evtx…", "Export as .evtx…", pt: "Exportar como .evtx…")),
                    (7, t!("Очистить журнал…", "Clear log…", pt: "Limpar o registro…")),
                    (0, ""),
                    (
                        3,
                        t!("Перезапустить от администратора", "Restart as administrator", pt: "Reabrir como administrador"),
                    ),
                ],
            );
            let copy = t!("Копировать", "Copy details", pt: "Copiar detalhes");
            button(h, COPY as usize, copy, KIND_ACCENT);
            button(h, SAME as usize, "", 0);
        }
        WM_SIZE => {
            let (cx, cy) = client(h);
            let (pad, high, y) = (px(12), px(34), theme::head(h) + px(8) - px(1));
            place(ctl_h(0), pad, y, px(170), px(400));
            let x = place_segments(h, LEVELS, 3, pad + px(170) + pad, y) + pad;
            let item = |id: i32| unsafe { GetDlgItem(h, id) };
            place_field(ctl_h(3), x, y, cx - x - px(16) - 2 * px(38), high);
            place(item(20), cx - px(8) - 2 * px(38), y, high, high);
            place(item(23), cx - px(8) - px(38), y, high, high);
            let (top, low) = (theme::head(h) + px(50), cy - px(theme::STATUS + DETAIL));
            place(ctl_h(1), 0, top, cx, low - top);
            stretch(ctl_h(1), 2);
            place(ctl_h(2), px(16), low + px(38), cx - px(16 + SIDE), px(DETAIL - 38 - 8));
            let x = cx - px(SIDE);
            place(item(COPY), x, low + px(16), px(SIDE - 16), high);
            place(item(SAME), x, low + px(58), px(SIDE - 16), high);
        }
        WM_NOTIFY => {
            let (id, code) = notification(lp);
            if id == 2 && code == LVN_ITEMCHANGED {
                let at = selected(ctl_h(1)).and_then(|i| ROWS.with_borrow(|r| r.get(i).copied()));
                let text = at.and_then(|i| EVENTS.with_borrow(|v| v.get(i).map(message)));
                if let Some(s) = text {
                    detail(&s);
                    set_text(unsafe { GetDlgItem(h, SAME) }, &same_label());
                }
            }
        }
        WM_COMMAND if lp != 0 => match (wp & 0xffff, (wp >> 16) as u32) {
            (1, CBN_SELCHANGE) => {
                ONLY.take();
                load(h);
            }
            (5, EN_CHANGE) => show(),
            (5, ESC) => set_text(lp as HWND, ""),
            (20, BN_CLICKED) => load(h),
            (i @ LEVELS..=12, BN_CLICKED) => {
                LEVEL.set(i - LEVELS);
                pick_segment(h, LEVELS, 3, i - LEVELS);
                load(h);
            }
            (21, BN_CLICKED) => {
                let title = TITLE.with_borrow(Clone::clone);
                copy(h, &format!("{title}\r\n{}", text(ctl_h(2))));
            }
            (22, BN_CLICKED) => {
                let only =
                    if ONLY.with_borrow(String::is_empty) { number().unwrap_or_default() } else { String::new() };
                ONLY.set(only);
                show();
            }
            _ => {}
        },
        WM_COMMAND => match wp & 0xffff {
            2 => load(h),
            3 => elevate(h, "events"),
            6 => {
                export(h, query());
            }
            7 => clear_log(h),
            _ => {}
        },
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

fn field_(h: HWND) -> HWND {
    crate::gui::field(
        h,
        5,
        "\u{E721}",
        t!("Источник, номер или текст", "Source, number or text", pt: "Origem, número ou texto"),
    )
}

pub fn run() {
    let h = window(
        "wintools-events",
        t!("Просмотр событий", "Event Viewer", pt: "Visualizador de Eventos"),
        900,
        560,
        proc,
        MAIN,
        0,
    );
    load(h);
    crate::gui::run(h, &[(false, VK_F5, 2)]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_told_from_today() {
        let f = |s| when(s, "2026-12-14", "2026-12-13");
        assert_eq!(f("2026-12-14 09:41:12"), "сегодня, 09:41");
        assert_eq!(f("2026-12-13 09:41:12"), "вчера, 09:41");
        assert_eq!(f("2026-11-02 09:41:12"), "02.11, 09:41");
        assert_eq!(f("2025-11-02 09:41:12"), "02.11.2025, 09:41");
        assert_eq!(f("?"), "?");
    }

    #[test]
    fn reads_fields_from_event_xml() {
        let x = "<Event><System><Provider Name='Service Control Manager' Guid='{1}'/><EventID Qualifiers='1'>7036</EventID><Level>4</Level></System></Event>";
        assert_eq!(field(x, "Provider", Some("Name")), Some("Service Control Manager"));
        assert_eq!(field(x, "EventID", None), Some("7036"));
        assert_eq!(field(x, "Level", None), Some("4"));
        assert_eq!(field(x, "Task", None), None);
    }
}
