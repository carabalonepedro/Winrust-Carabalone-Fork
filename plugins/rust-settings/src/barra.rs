//! The bar's settings as pages of this window. The bar keeps them and knows what each does; here they are only shown: the
//! rows come from its hidden window as text (topbar's settings.rs, `rows_text`), a click goes back as a section and a row.
use super::*;

pub const WM_COPYDATA: u32 = 0x4A;
const ASK: usize = 0x5752;
const DO: u32 = 0x8000 + 1; // WM_APP + 1, to the bar's window (topbar's settings.rs, `order`)

#[repr(C)]
struct Cds {
    dw: usize,
    cb: u32,
    p: *const u8,
}

#[derive(Clone)]
pub struct BarRow {
    pub sec: u8,
    pub row: u16,
    pub kind: char, // h caption, r one of several, t switch, c list, a action, d action that takes something away
    pub now: i32,
    pub swatch: Option<u32>,
    pub confirm: bool,
    pub label: String,
    pub hint: String,
    pub opts: Vec<String>,
}

thread_local! {
    static KEY: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; // the bar gives it to this window; it goes back with every click
    static ANSWER: RefCell<Option<String>> = const { RefCell::new(None) };
    static LOOK: std::cell::Cell<[u8; 8]> = const { std::cell::Cell::new([0, 1, 0, 0, 1, 1, 1, 0]) }; // edge, size, icons left, Start left, CPU, memory, Claude, ChatGPT
}

/// The bar's hidden window. Any program can make a window of that name, so only one of the bar's own program counts: it
/// is told the key with every click.
fn window() -> HWND {
    let (class, mut h) = (wide("WinRustBarRows"), null_mut());
    loop {
        h = unsafe { FindWindowExW(null_mut(), h, class.as_ptr(), null()) };
        if h.is_null() || winrust_common::proc::window_is(h, r"topbar\topbar.exe") {
            return h;
        }
    }
}

/// The bar's answer, sent while `ask` waits.
pub fn answer(lp: LPARAM) -> bool {
    let Some(cd) = (unsafe { (lp as *const Cds).as_ref() }) else { return false };
    if cd.dw != ASK || cd.p.is_null() {
        return false;
    }
    let text = String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(cd.p, cd.cb as usize) }).into_owned();
    ANSWER.set(Some(text));
    true
}

fn parse(text: &str) -> Vec<BarRow> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let [sec, row, kind, now, swatch, confirm, label, hint, opts] = f[..] else { return None };
            Some(BarRow {
                sec: sec.parse().ok()?,
                row: row.parse().ok()?,
                kind: kind.chars().next()?,
                now: now.parse().ok()?,
                swatch: swatch.parse::<i64>().ok().filter(|v| *v >= 0).map(|v| v as u32),
                confirm: confirm == "1",
                label: label.into(),
                hint: hint.into(),
                opts: opts.split('\x1f').filter(|o| !o.is_empty()).map(String::from).collect(),
            })
        })
        .collect()
}

/// None while the bar is not running (or an older one is).
fn ask() -> Option<Vec<BarRow>> {
    let (bar, me) = (window(), MAIN.load(std::sync::atomic::Ordering::Relaxed));
    if bar.is_null() || me == 0 {
        return None;
    }
    ANSWER.set(None);
    let cd = Cds { dw: ASK, cb: 0, p: null() };
    unsafe {
        SendMessageTimeoutW(bar, WM_COPYDATA, me as usize, &cd as *const _ as isize, SMTO_ABORTIFHUNG, 1500, null_mut())
    };
    let text = ANSWER.take()?;
    KEY.set(text.lines().find_map(|l| l.strip_prefix("K\t")?.parse().ok()).unwrap_or(0));
    if let Some(p) = text.lines().find(|l| l.starts_with("P\t")) {
        let mut look = LOOK.get();
        for (v, t) in look.iter_mut().zip(p.split('\t').skip(1)) {
            *v = t.parse().unwrap_or(0);
        }
        LOOK.set(look);
    }
    Some(parse(&text))
}

fn pick(all: &[BarRow], want: &[(u8, usize)]) -> Vec<Row> {
    let mut out = Vec::new();
    for &(sec, n) in want {
        let mut g = usize::MAX; // the group's number: each caption starts one
        for r in all.iter().filter(|r| r.sec == sec) {
            if r.kind == 'h' {
                g = g.wrapping_add(1);
            }
            if n == usize::MAX || n == g {
                out.push(if r.kind == 'h' { Row::Header(r.label.clone()) } else { Row::Bar(r.clone()) });
            }
        }
    }
    out
}

/// The wanted groups (section, the group's number in it; MAX = the whole section). Nothing while the bar is closed, or a
/// line that says so.
pub fn groups(want: &[(u8, usize)], say: bool) -> Vec<Row> {
    match ask() {
        Some(all) => pick(&all, want),
        None if say => vec![Row::Info(
            t!("Панель WinRust не запущена", "The WinRust bar is not running", ja: "WinRust のバーは実行されていません", pt: "A barra do WinRust não está aberta", zh: "WinRust 任务栏未运行", es: "La barra de WinRust no está en ejecución", de: "Die WinRust-Leiste läuft nicht", fr: "La barre WinRust n’est pas lancée", tr: "WinRust çubuğu çalışmıyor", tw: "WinRust 工作列未執行").into(),
            String::new(),
        )],
        None => Vec::new(),
    }
}

use std::sync::Mutex;
use winrust_common::updater::{self, CheckResult, Release};

#[derive(Clone, Default)]
struct UpdateState {
    busy: Option<String>,
    progress: Option<f32>,
    found: Option<Release>,
    latest: bool, // GitHub was asked and has nothing newer
    changelog: Option<(String, String)>,
    note: String,
}

static UPDATE: Mutex<UpdateState> = Mutex::new(UpdateState {
    busy: None,
    progress: None,
    found: None,
    latest: false,
    changelog: None,
    note: String::new(),
});

fn with_update(f: impl FnOnce(&mut UpdateState)) {
    if let Ok(mut s) = UPDATE.lock() {
        f(&mut s);
    }
}

/// What GitHub said about a newer version.
pub enum News {
    Unknown,
    Latest,
    Newer(String),
}

pub fn news() -> News {
    let mut out = News::Unknown;
    with_update(|s| match &s.found {
        Some(r) => out = News::Newer(r.tag.clone()),
        None if s.latest => out = News::Latest,
        None => {}
    });
    out
}

pub fn busy() -> bool {
    let mut busy = false;
    with_update(|s| busy = s.busy.is_some());
    busy
}

/// Takes the progress row for a job of the Modules page; false: a check, a download or another job is running.
pub fn begin(what: &str) -> bool {
    let mut free = false;
    with_update(|s| {
        free = s.busy.is_none();
        if free {
            (s.busy, s.progress) = (Some(what.into()), None);
        }
    });
    free
}

pub fn step(what: &str, progress: Option<f32>) {
    with_update(|s| (s.busy, s.progress) = (Some(what.into()), progress));
}

/// `rel` was run: it is the latest only when it is also the installer in Program Files now (its window may have been closed
/// without installing anything).
pub fn settle(rel: &Release) -> bool {
    let is_in = updater::installed_sha256().is_some_and(|h| h.eq_ignore_ascii_case(&rel.sha256));
    if is_in {
        with_update(|s| (s.found, s.latest) = (None, true));
    }
    is_in
}

pub fn end() {
    with_update(|s| (s.busy, s.progress) = (None, None));
}

pub fn check_update(done: impl FnOnce() + Send + 'static) {
    let mut busy = true;
    with_update(|s| {
        busy = s.busy.is_some();
        if !busy {
            s.progress = None;
            s.busy = Some(
                t!("Проверка обновлений…", "Checking for updates…", pt: "Verificando atualizações…", es: "Buscando actualizaciones…").into(),
            );
        }
    });
    if busy {
        return;
    }
    std::thread::spawn(move || {
        match updater::check() {
            Ok(CheckResult::UpToDate { tag, notes }) => with_update(|s| {
                s.busy = None;
                s.found = None;
                s.latest = true;
                s.changelog = (!notes.is_empty()).then(|| (tag.clone(), notes));
                s.note = tf!("Установлена последняя версия ({})", "Up to date ({})", pt: "Atualizado ({})", es: "Actualizado ({})", tag);
            }),
            Ok(CheckResult::Available(rel)) => with_update(|s| {
                s.busy = None;
                s.note = tf!("Доступна версия {}", "Update available: {}", pt: "Nova versão disponível: {}", es: "Nueva versión disponible: {}", rel.tag);
                s.changelog = (!rel.notes.is_empty()).then(|| (rel.tag.clone(), rel.notes.clone()));
                s.found = Some(rel);
                s.latest = false;
            }),
            Err(e) => with_update(|s| {
                s.busy = None;
                s.note = e;
            }),
        }
        done();
    });
}

pub fn install_update(done: impl Fn() + Send + Sync + 'static) {
    let mut target = None;
    with_update(|s| {
        if s.busy.is_none()
            && let Some(rel) = s.found.clone()
        {
            s.busy = Some(tf!("Загрузка {}…", "Downloading {}…", pt: "Baixando {}…", es: "Descargando {}…", rel.tag));
            s.progress = Some(0.0);
            target = Some(rel);
        }
    });
    let Some(rel) = target else { return };
    crate::modules::remember(); // the update also closes this window
    std::thread::spawn(move || {
        let tag_inst = rel.tag.clone();
        let res = updater::download_and_install(
            &rel,
            |frac| {
                with_update(|s| s.progress = frac);
                done();
            },
            || {
                with_update(|s| {
                    s.progress = None;
                    s.busy = Some(
                        tf!("Установка {}…", "Installing {}…", pt: "Instalando {}…", es: "Instalando {}…", tag_inst),
                    );
                });
                done();
            },
        );
        let installed = res.is_ok() && settle(&rel);
        match res {
            Ok(_) if !installed => with_update(|s| {
                s.busy = None;
                s.progress = None;
                s.note = t!("Ничего не установлено", "Nothing was installed", pt: "Nada foi instalado", es: "No se instaló nada").into();
            }),
            Ok(_) => with_update(|s| {
                s.busy = None;
                s.progress = None;
                s.note = tf!("Обновление завершено ({})!", "Update complete ({})!", pt: "Atualização concluída ({})!", es: "¡Actualización completada ({})!", rel.tag);
            }),
            Err(e) => with_update(|s| {
                s.busy = None;
                s.progress = None;
                s.note = e;
            }),
        }
        done();
    });
}

pub fn show_changelog(hwnd: HWND) {
    let Some((tag, notes)) = UPDATE.lock().ok().and_then(|s| s.changelog.clone()) else { return };
    let title = tf!("Список изменений — {}", "Changelog — {}", pt: "Changelog — {}", es: "Cambios — {}", tag);
    let t = wide(&title);
    let b = wide(&notes);
    let owner = hwnd as isize;
    std::thread::spawn(move || unsafe {
        MessageBoxW(owner as HWND, b.as_ptr(), t.as_ptr(), MB_OK | MB_ICONINFORMATION);
    });
}

pub fn update_rows() -> Vec<Row> {
    let st = UPDATE.lock().map(|s| s.clone()).unwrap_or_default();
    if let Some(busy) = st.busy {
        let right = match st.progress {
            Some(f) => format!("{}%", (f * 100.0).round() as u32),
            None => t!("Пожалуйста, подождите", "Please wait", pt: "Aguarde…", es: "Espera…").into(),
        };
        let mut out = vec![Row::Progress(busy, right, st.progress)];
        if let Some((tag, _)) = st.changelog {
            out.push(Row::Item(
                tf!("Список изменений ({})", "View changelog ({})", pt: "Ver changelog ({})", es: "Ver cambios ({})", tag),
                t!("Открыть в окне", "Open in a window", pt: "Abrir em janela", es: "Abrir en ventana").into(),
                Cmd::WinRustChangelog,
            ));
        }
        return out;
    }
    let status = if st.note.is_empty() {
        t!("GitHub Releases (SHA-256)", "GitHub Releases (SHA-256)", pt: "GitHub Releases (SHA-256)").into()
    } else {
        st.note
    };
    let mut out = vec![Row::Item(
        t!("Проверить обновления", "Check for updates", pt: "Verificar atualizações", es: "Buscar actualizaciones")
            .into(),
        status,
        Cmd::WinRustCheck,
    )];
    if let Some(rel) = st.found {
        out.push(Row::Item(
            tf!("Скачать и установить {}", "Download and install {}", pt: "Baixar e instalar {}", es: "Descargar e instalar {}", rel.tag),
            t!("Обновляет все установленные компоненты", "Updates all installed components", pt: "Atualiza todos os componentes instalados", es: "Actualiza todos los componentes instalados").into(),
            Cmd::WinRustUpdate,
        ));
    }
    if let Some((tag, _)) = st.changelog {
        out.push(Row::Item(
            tf!("Список изменений ({})", "View changelog ({})", pt: "Ver changelog ({})", es: "Ver cambios ({})", tag),
            t!("Открыть в окне", "Open in a window", pt: "Abrir em janela", es: "Abrir en ventana").into(),
            Cmd::WinRustChangelog,
        ));
    }
    out
}

/// The bar's page: its picture, what it measures, where it is, what it shows, how windows behave, the island, the defaults.
pub fn rows() -> Vec<Row> {
    let list =
        groups(&[(3, 2), (2, usize::MAX), (3, 0), (3, 1), (4, 0), (4, 1), (5, usize::MAX), (7, usize::MAX)], true);
    if list.len() < 2 {
        return list;
    }
    (0..3).map(Row::BarPic).chain(list).collect()
}

fn find(a: &App, sec: u8, row: u16) -> Option<&BarRow> {
    a.pages.get(a.page)?.rows.iter().find_map(|r| match r {
        Row::Bar(b) if b.sec == sec && b.row == row => Some(b),
        _ => None,
    })
}

pub fn choices(sec: u8, row: u16) -> Option<(Vec<String>, Option<usize>)> {
    APP.with_borrow(|a| find(a, sec, row).map(|b| (b.opts.clone(), usize::try_from(b.now).ok())))
}

/// Does the row (`chip` -1) or takes one of its choices; `sure`: it was clicked a second time. The bar answers with WM_REFRESH when it is done.
pub fn act(sec: u8, row: u16, chip: i32, sure: bool) {
    let key = KEY.get();
    let bar = window();
    if bar.is_null() {
        return;
    }
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(bar, &mut pid);
        AllowSetForegroundWindow(pid); // the colour dialog is the bar's
        PostMessageW(
            bar,
            DO,
            key as usize & !0xFFFF_FFFF | (sure as usize) << 31 | (sec as usize) << 16 | row as usize,
            ((key << 32) | chip as u32 as u64) as isize,
        );
    }
}

/// The bar as it is set now, in a little landscape: slot `k` of three.
pub unsafe fn picture(dc: HDC, r: RECT, k: u8, t: &Theme, a: &App, p: &dyn Fn(i32) -> i32) {
    unsafe {
        let [body, _, icon, _, strong, icon_s] = a.fonts;
        let [edge, size, left, start_left, cpu, mem, claude, chatgpt] = LOOK.get();
        let b = winrust_common::style::bar_pal();
        let tok = winrust_common::style::tok();
        let top = r.top - p(ROW_H * k as i32);
        let all = RECT { left: r.left, top, right: r.right, bottom: top + p(ROW_H * 3) };
        let rad = if t.square { 0 } else { p(16) };
        let saved = SaveDC(dc);
        IntersectClipRect(dc, r.left, r.top, r.right, r.bottom);
        shape(dc, all, t.bg, 0);
        let sky = mix(t.accent, t.dim, 0.75);
        shape(dc, all, mix(t.bg, sky, 0.55), rad);
        let w = all.right - all.left;
        hill(
            dc,
            RECT {
                left: all.left - w / 8,
                top: all.top + p(46),
                right: all.right + w / 5,
                bottom: all.bottom + p(300),
            },
            mix(t.bg, sky, 0.46),
        );
        let h = p([40, 48, 56][size.min(2) as usize]);
        let upright = edge >= 2;
        let bar = match edge {
            1 => RECT { bottom: all.top + h, ..all },
            2 => RECT { right: all.left + h, ..all },
            3 => RECT { left: all.right - h, ..all },
            _ => RECT { top: all.bottom - h, ..all },
        };
        shape(dc, bar, b.bg, if upright { 0 } else { rad });
        // square where it meets the landscape
        match edge {
            1 => shape(dc, RECT { top: bar.top + h / 2, ..bar }, b.bg, 0),
            0 => shape(dc, RECT { bottom: bar.bottom - h / 2, ..bar }, b.bg, 0),
            _ => {}
        }
        let start = |c: (i32, i32)| {
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (x, y) = (c.0 - p(8) + dx * p(9), c.1 - p(8) + dy * p(9));
                shape(dc, RECT { left: x, top: y, right: x + p(7), bottom: y + p(7) }, b.accent, 0);
            }
        };
        let at = |c: (i32, i32)| RECT { left: c.0 - p(16), top: c.1 - p(16), right: c.0 + p(16), bottom: c.1 + p(16) };
        let apps = ["\u{E8B7}", "\u{E774}", "\u{E8BD}"];
        if upright {
            let x = (bar.left + bar.right) / 2;
            start((x, bar.top + p(24)));
            for (i, g) in apps.iter().take(2).enumerate() {
                text(dc, icon, g, at((x, bar.top + p(60 + 36 * i as i32))), b.text, DT_CENTER);
            }
            text(dc, icon_s, "\u{E767}", at((x, bar.bottom - p(24))), b.text, DT_CENTER);
        } else {
            let y = (bar.top + bar.bottom) / 2;
            let pitch = p(48);
            let mid = (bar.left + bar.right) / 2;
            // the gauges hold the left end, so left-aligned buttons come after them
            let mut x = bar.left + p(12);
            if start_left == 1 {
                start((x + p(12), y));
                x += p(40);
            }
            for (on, name, v) in [
                (cpu, "CPU", 12),
                (mem, t!("Память", "Memory", pt: "Memória", es: "Memoria"), 41),
                (claude, "Claude", 38),
                (chatgpt, "ChatGPT", 25),
            ] {
                if on == 0 {
                    continue;
                }
                ring(dc, x + p(9), y, p(9), p(3), v as f32 / 100.0, b.text, tok.track);
                let s = format!("{name} {v}%");
                let w = text_width(dc, body, &s);
                text(dc, body, &s, RECT { left: x + p(26), right: x + p(28) + w, ..bar }, b.dim, DT_LEFT);
                x += p(26 + 18) + w;
            }
            let n = 3 + (start_left == 0) as i32;
            let mut c = if left == 1 { x + p(12) } else { (mid - pitch * (n - 1) / 2).max(x + p(16)) };
            if start_left == 0 {
                start((c, y));
                c += pitch;
            }
            for (i, g) in apps.iter().enumerate() {
                text(dc, icon, g, at((c, y)), b.text, DT_CENTER);
                if i != 1 {
                    let w = p(if i == 0 { 18 } else { 6 });
                    shape(
                        dc,
                        RECT { left: c - w / 2, top: bar.bottom - p(6), right: c + w / 2, bottom: bar.bottom - p(3) },
                        if i == 0 { b.accent } else { b.dim },
                        p(3),
                    );
                }
                if i == 2 {
                    let br = RECT { left: c + p(1), top: y - p(18), right: c + p(27), bottom: y - p(1) };
                    shape(dc, br, tok.badge, p(17));
                    text(dc, strong, "95", br, tok.on_badge, DT_CENTER);
                }
                c += pitch;
            }
            let clock = "11:08";
            let cw = text_width(dc, strong, clock);
            text(dc, strong, clock, RECT { right: bar.right - p(12), ..bar }, b.text, DT_RIGHT);
            text(dc, icon_s, "\u{E767}", RECT { right: bar.right - p(24) - cw, ..bar }, b.text, DT_RIGHT);
            text(dc, icon_s, "\u{E701}", RECT { right: bar.right - p(54) - cw, ..bar }, b.text, DT_RIGHT);
        }
        RestoreDC(dc, saved);
    }
}

unsafe fn hill(dc: HDC, r: RECT, color: u32) {
    use windows_sys::Win32::Graphics::GdiPlus::*;
    unsafe {
        let (mut g, mut b) = (null_mut(), null_mut());
        if GdipCreateFromHDC(dc, &mut g) != 0 {
            return;
        }
        GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        GdipCreateSolidFill(0xFF00_0000 | (color & 255) << 16 | (color & 0xFF00) | (color >> 16 & 255), &mut b);
        GdipFillEllipseI(g, b.cast(), r.left, r.top, r.right - r.left, r.bottom - r.top);
        GdipDeleteBrush(b.cast());
        GdipDeleteGraphics(g);
    }
}

/// A little round gauge.
#[allow(clippy::too_many_arguments)]
unsafe fn ring(dc: HDC, cx: i32, cy: i32, rad: i32, w: i32, v: f32, color: u32, track: u32) {
    use windows_sys::Win32::Graphics::GdiPlus::*;
    unsafe {
        let mut g = null_mut();
        if GdipCreateFromHDC(dc, &mut g) != 0 {
            return;
        }
        GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        let argb = |c: u32| 0xFF00_0000 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255);
        let (x, y, d) = ((cx - rad) as f32 + w as f32 / 2.0, (cy - rad) as f32 + w as f32 / 2.0, (rad * 2 - w) as f32);
        for (c, sweep) in [(track, 360.0), (color, 360.0 * v)] {
            let mut pen = null_mut();
            GdipCreatePen1(argb(c), w as f32, UnitPixel, &mut pen);
            GdipDrawArc(g, pen, x, y, d, d, -90.0, sweep);
            GdipDeletePen(pen);
        }
        GdipDeleteGraphics(g);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "P\t1\t2\t0\t1\t1\t0\t1\n3\t0\th\t-1\t-1\t0\tA\t\t\n3\t1\tt\t1\t-1\t0\tB\tnote\t\n3\t2\th\t-1\t-1\t0\tC\t\t\n3\t3\tc\t1\t255\t1\tD\t\tx\x1fy\n";

    #[test]
    fn rows_come_back_from_text_and_junk_is_dropped() {
        let v = parse(TEXT);
        assert_eq!(v.len(), 4);
        assert_eq!((v[1].kind, v[1].now, v[1].hint.as_str(), v[1].swatch), ('t', 1, "note", None));
        assert_eq!((v[3].opts.len(), v[3].swatch, v[3].confirm), (2, Some(255), true));
        assert!(parse("x\ty\n\n3\t0").is_empty());
    }

    #[test]
    fn groups_are_counted_by_their_captions() {
        let v = parse(TEXT);
        assert_eq!(pick(&v, &[(3, 1)]).len(), 2);
        assert_eq!(pick(&v, &[(3, usize::MAX)]).len(), 4);
        assert!(pick(&v, &[(2, 0)]).is_empty());
    }
}
