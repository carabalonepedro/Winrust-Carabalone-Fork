#![windows_subsystem = "windows"]
// wiztree [X:]  Disk usage treemap on the NTFS MFT (the same reader as rs-du, from winrust-common).
// Click a folder: go in. Right click / Backspace: up. Click a file: show it in Explorer. Tab: next drive. F5: rescan. Esc: quit.
// Needs admin (raw volume); starts itself elevated (UAC) when it is not.
// shortcuts: one level of the tree at a time, the 300 biggest items; a folder's own index size is not counted (see common/src/mft.rs).
use std::{
    cell::RefCell,
    collections::HashMap,
    ptr::{null, null_mut},
    sync::Arc,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Dwm::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED, ODT_BUTTON},
        Input::KeyboardAndMouse::*,
        Shell::{IsUserAnAdmin, ShellExecuteW},
        WindowsAndMessaging::*,
    },
};
use winrust_common::mft::*;
use winrust_common::{frame, motion, t, tf};

const WM_DONE: u32 = WM_APP + 1; // lparam = Box<Result<Tree, String>>
mod cleanup_view;
const MAX_CELLS: usize = 300;

const CAP: i32 = 44; // the strip with the path, which also moves the window
const FRAME: usize = 1;

fn mix(a: u32, b: u32, t: f32) -> u32 {
    [0, 8, 16].into_iter().fold(0, |v, k| {
        let (x, y) = ((a >> k & 255) as f32, (b >> k & 255) as f32);
        v | ((x + (y - x) * t).round() as u32) << k
    })
}

struct Tree {
    recs: HashMap<u32, Rec>,
    tot: HashMap<u32, u64>,
    kids: HashMap<u32, Vec<u32>>,
}

fn build(recs: HashMap<u32, Rec>) -> Tree {
    let tot = totals(&recs, false);
    let mut kids: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&id, r) in &recs {
        if id != ROOT && tot.contains_key(&id) {
            kids.entry(r.parent).or_default().push(id);
        }
    }
    for v in kids.values_mut() {
        v.sort_by_key(|id| std::cmp::Reverse(tot[id]));
    }
    Tree { recs, tot, kids }
}

fn sample() -> Tree {
    let mut recs = HashMap::new();
    let mut add = |id, parent, name: &str, gb: f64| {
        recs.insert(id, Rec { parent, name: name.into(), dir: gb == 0.0, alloc: (gb * 1e9) as u64, logical: 0 })
    };
    add(ROOT, ROOT, ".", 0.0);
    for (i, (name, files)) in [
        ("Users", &[("video.mp4", 61.0), ("photos.zip", 22.0), ("mail.pst", 9.0)][..]),
        ("Windows", &[("system.dll", 24.0), ("fonts.ttf", 3.0)]),
        ("Program Files", &[("app.exe", 30.0), ("data.bin", 11.0)]),
        ("Games", &[("world.pak", 48.0), ("sound.pak", 12.0)]),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = 100 * (i as u32 + 1);
        add(dir, ROOT, name, 0.0);
        files.iter().enumerate().for_each(|(k, (n, gb))| _ = add(dir + 1 + k as u32, dir, n, *gb));
    }
    for (i, (n, gb)) in
        [("pagefile.sys", 16.0), ("hiberfil.sys", 12.0), ("backup.iso", 8.0), ("notes.txt", 2.5), ("log.csv", 1.5)]
            .into_iter()
            .enumerate()
    {
        add(50 + i as u32, ROOT, n, gb);
    }
    build(recs)
}

#[derive(Default)]
struct App {
    tree: Option<Arc<Tree>>,
    drive: char,
    cur: u32,
    status: String,
    cells: Vec<(RECT, u32)>,
    hot: Option<usize>,
    dpi: i32,
    font: isize,
    bold: isize,
    since: u64, // this folder has been shown since
    generation: usize,
}
thread_local! { static APP: RefCell<App> = RefCell::new(App { drive: 'C', cur: ROOT, dpi: 96, ..Default::default() }) }

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Squarified treemap: `items` (id, size) biggest first, laid out in the rectangle (x, y, w, h).
fn squarify(items: &[(u32, u64)], (mut x, mut y, mut w, mut h): (f64, f64, f64, f64)) -> Vec<(u32, [f64; 4])> {
    let total: f64 = items.iter().map(|i| i.1 as f64).sum();
    let mut out = vec![];
    if total <= 0.0 || w <= 0.0 || h <= 0.0 {
        return out;
    }
    let scale = w * h / total;
    let area = |k: usize| items[k].1 as f64 * scale;
    let mut i = 0;
    while i < items.len() {
        let side = w.min(h);
        let worst = |s: f64, mx: f64, mn: f64| (side * side * mx / (s * s)).max(s * s / (side * side * mn));
        let (mut j, mut s, mut mx, mut mn) = (i + 1, area(i), area(i), area(i));
        let mut cur = worst(s, mx, mn);
        while j < items.len() {
            let a = area(j);
            let next = worst(s + a, mx.max(a), mn.min(a));
            if next > cur {
                break;
            }
            (s, mx, mn, cur, j) = (s + a, mx.max(a), mn.min(a), next, j + 1);
        }
        if w >= h {
            // a column on the left
            let (cw, mut yy) = (s / h, y);
            for (k, item) in items.iter().enumerate().take(j).skip(i) {
                let ch = area(k) / cw;
                out.push((item.0, [x, yy, x + cw, yy + ch]));
                yy += ch;
            }
            x += cw;
            w -= cw;
        } else {
            // a row on top
            let (rh, mut xx) = (s / w, x);
            for (k, item) in items.iter().enumerate().take(j).skip(i) {
                let cw = area(k) / rh;
                out.push((item.0, [xx, y, xx + cw, y + rh]));
                xx += cw;
            }
            y += rh;
            h -= rh;
        }
        i = j;
    }
    out
}

/// Stable colour per extension / folder name, out of the look's own: folders are quiet, files take a chart colour.
fn color(name: &str, dir: bool) -> u32 {
    let (p, tok) = (winrust_common::style::pal(), winrust_common::style::tok());
    let key = if dir { name } else { name.rsplit_once('.').map_or("", |e| e.1) };
    let n = key.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b.to_ascii_lowercase() as u32));
    let hue = tok.chart[(n % 4) as usize];
    let step = (n / 4 % 3) as f32;
    if dir { mix(mix(p.bg, p.active, 0.8), hue, 0.06 + 0.05 * step) } else { mix(p.bg, hue, 0.62 + 0.16 * step) }
}

/// The writing that reads best on `c`.
fn ink(c: u32) -> u32 {
    let light = (c & 255) as f32 * 0.299 + (c >> 8 & 255) as f32 * 0.587 + (c >> 16 & 255) as f32 * 0.114;
    if light > 112.0 { 0x1a_1a_1a } else { 0xff_ff_ff }
}

fn fixed_drives() -> Vec<char> {
    winrust_common::disk_cleanup::volumes().into_iter().map(|(drive, _)| drive).collect()
}

fn rescan(hwnd: HWND, drive: char) {
    if cleanup_view::applying() {
        return;
    }
    let generation = APP.with_borrow_mut(|a| {
        (a.tree, a.drive, a.cur, a.hot, a.cells, a.since) = (None, drive, ROOT, None, vec![], motion::now());
        a.status = tf!("Чтение MFT диска {drive}: ...", "Reading the MFT of {drive}: ...", ja: "ドライブ {drive}: の MFT を読み込んでいます...", pt: "Lendo a MFT de {drive}: ...", zh: "正在读取 {drive}: 的 MFT…", es: "Leyendo la MFT de {drive}: ...", de: "MFT von {drive} wird gelesen: ...", fr: "Lecture de la MFT de {drive}…", tr: "{drive} sürücüsünün MFT'si okunuyor: ...", tw: "正在讀取 {drive}: 的 MFT…");
        a.generation += 1;
        a.generation
    });
    unsafe { cleanup_view::reset(hwnd, drive) };
    unsafe { InvalidateRect(hwnd, null(), 0) };
    let h = hwnd as isize;
    std::thread::spawn(move || {
        cleanup_view::read_capacity(h as HWND, drive, generation);
        let r: Result<Tree, String> = scan(drive).map(build);
        let result = Box::into_raw(Box::new(r));
        unsafe {
            if PostMessageW(h as HWND, WM_DONE, generation, result as isize) == 0 {
                drop(Box::from_raw(result));
            }
        }
    });
}

/// A dark caption on the dark styles (#301).
unsafe fn title_bar(hwnd: HWND) {
    let dark = !winrust_common::style::style().light() as i32;
    unsafe { DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, &dark as *const _ as _, 4) };
}

unsafe fn paint(hwnd: HWND) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(hwnd, &mut ps);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let (w, h) = (rc.right, rc.bottom);
        let mem = CreateCompatibleDC(dc);
        let bmp = CreateCompatibleBitmap(dc, w, h);
        let old = SelectObject(mem, bmp);
        APP.with_borrow_mut(|a| {
            let k = a.dpi as f64 / 96.0;
            let (cap, top, bot) = ((CAP as f64 * k) as i32, ((CAP + 44) as f64 * k) as i32, (36.0 * k) as i32);
            let fill = |r: &RECT, c: u32| {
                let b = CreateSolidBrush(c);
                FillRect(mem, r, b);
                DeleteObject(b as _);
            };
            let pal = winrust_common::style::pal();
            fill(&rc, pal.bg);
            let fade = if a.since == 0 { 1.0 } else { motion::enter(motion::progress(a.since, 0.0, motion::QUICK)) };
            SelectObject(mem, a.font as _);
            SetBkMode(mem, TRANSPARENT as _);
            let text = |s: &str, mut r: RECT, c: u32, fmt: u32| {
                SetTextColor(mem, c);
                let t = wide(s);
                winrust_common::text::draw_text(mem, t.as_ptr(), -1, &mut r, fmt);
            };
            let one = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX;
            a.cells.clear();
            let mut head = format!("{}:", a.drive);
            let mut foot = a.status.clone();
            if let Some(t) = &a.tree && !cleanup_view::active() {
                head = path_of(&t.recs, a.cur, a.drive).0;
                let items: Vec<(u32, u64)> = t.kids.get(&a.cur).map_or(vec![], |v| v.iter().take(MAX_CELLS).map(|&id| (id, t.tot[&id])).collect());
                let pad = 8.0 * k;
                for (id, r) in squarify(&items, (pad, top as f64, w as f64 - 2.0 * pad, (h - top - bot) as f64 - pad)) {
                    a.cells.push((RECT { left: r[0] as i32, top: r[1] as i32, right: r[2] as i32, bottom: r[3] as i32 }, id));
                }
                for (n, (c, id)) in a.cells.iter().enumerate() {
                    let rec = &t.recs[id];
                    let inner = RECT { left: c.left + 1, top: c.top + 1, right: c.right - 1, bottom: c.bottom - 1 };
                    let lit = motion::hover(*id as i32, a.hot == Some(n));
                    let face = color(&rec.name, rec.dir);
                    let face = mix(face, ink(face), 0.14 * lit);
                    let round = (8.0 * k) as i32; // a corner's diameter
                    if inner.right - inner.left > 3 * round && inner.bottom - inner.top > 3 * round {
                        let (b, pen) = (CreateSolidBrush(face), CreatePen(PS_SOLID as _, 1, mix(face, pal.text, lit)));
                        let (b0, p0) = (SelectObject(mem, b as _), SelectObject(mem, pen as _));
                        RoundRect(mem, inner.left, inner.top, inner.right, inner.bottom, round, round);
                        SelectObject(mem, b0);
                        SelectObject(mem, p0);
                        DeleteObject(b as _);
                        DeleteObject(pen as _);
                    } else {
                        fill(&inner, face);
                    }
                    if inner.right - inner.left > (70.0 * k) as i32 && inner.bottom - inner.top > (34.0 * k) as i32 {
                        let e = |v: f64| (v * k) as i32;
                        let r = RECT { left: inner.left + e(8.0), top: inner.top + e(6.0), right: inner.right - e(6.0), bottom: inner.bottom - e(2.0) };
                        text(&format!("{}\n{}", rec.name, human(t.tot[id])), r, ink(face), DT_LEFT | DT_TOP | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX);
                    }
                }
                let size = if a.cur == ROOT { t.tot.values().max().copied().unwrap_or(0) } else { t.tot.get(&a.cur).copied().unwrap_or(0) };
                head = format!("{head}    {}", human(size));
                frame::veil(mem, RECT { left: 0, top, right: w, bottom: h - bot }, pal.bg, fade);
                foot = match a.hot.and_then(|n| a.cells.get(n)) {
                    Some((_, id)) => format!("{}    {}", path_of(&t.recs, *id, a.drive).0, human(t.tot[id])),
                    None => t!("Щелчок: открыть папку / показать файл    Ctrl+щелчок: открыть в проводнике    ПКМ, Backspace: вверх    Tab: диск    F5: обновить", "Click: open folder / show file    Ctrl+click: reveal in Explorer    Right click, Backspace: up    Tab: drive    F5: rescan", ja: "クリック: フォルダーを開く / ファイルを表示    Ctrl+クリック: エクスプローラーで開く    右クリック、Backspace: 上へ    Tab: ドライブ    F5: 再スキャン", pt: "Clique: abrir pasta / mostrar arquivo    Ctrl+clique: abrir no Explorer    Botão direito, Backspace: subir    Tab: unidade    F5: examinar", zh: "单击：打开文件夹 / 定位文件    Ctrl+单击：在资源管理器中定位    右键、Backspace：上一层    Tab：磁盘    F5：重新扫描", es: "Clic: abrir carpeta / mostrar archivo    Ctrl+clic: mostrar en el Explorador    Clic derecho, Retroceso: subir    Tab: unidad    F5: volver a analizar", fr: "Clic : ouvrir le dossier / afficher le fichier    Ctrl+clic : afficher dans l’Explorateur    Clic droit, Retour arrière : remonter    Tab : lecteur    F5 : réanalyser").into(),
                };
            }
            if fade < 1.0 { motion::BUSY.set(true); }
            if a.tree.is_none() && !cleanup_view::active() {
                // reading, or why it could not
                text(&a.status, RECT { left: (48.0 * k) as i32, top, right: w - (48.0 * k) as i32, bottom: h - bot }, pal.text, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
                foot.clear();
            }
            SelectObject(mem, a.bold as _);
            text(&head, RECT { left: (16.0 * k) as i32, top: 0, right: w - ((3 * frame::BTN_W + 12) as f64 * k) as i32, bottom: cap }, pal.text, one);
            SelectObject(mem, a.font as _);
            if frame::buttons(mem, hwnd, w, cap, pal.bg) { motion::BUSY.set(true); }
            text(&foot, RECT { left: (16.0 * k) as i32, top: h - bot, right: w - (16.0 * k) as i32, bottom: h }, pal.dim, one);
        });
        BitBlt(dc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp as _);
        DeleteDC(mem);
        EndPaint(hwnd, &ps);
        if motion::BUSY.take() {
            motion::frame(hwnd, FRAME);
        }
    }
}

fn up(hwnd: HWND) {
    APP.with_borrow_mut(|a| {
        if let (Some(t), true) = (&a.tree, a.cur != ROOT) {
            a.cur = t.recs.get(&a.cur).map_or(ROOT, |r| r.parent);
            (a.hot, a.since) = (None, motion::now());
        }
    });
    unsafe { InvalidateRect(hwnd, null(), 0) };
}

/// The writing at a screen's scale.
unsafe fn fonts(hwnd: HWND, dpi: i32) {
    let face = wide(winrust_common::style::sans_face());
    let f = |weight| unsafe { CreateFontW(-(14 * dpi / 96), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr()) }
        as isize;
    let new = (dpi, f(400), f(600));
    let old = APP.with_borrow_mut(|a| {
        let old = (a.font, a.bold);
        (a.dpi, a.font, a.bold) = new;
        old
    });
    unsafe {
        cleanup_view::restyle(hwnd);
        DeleteObject(old.0 as _);
        DeleteObject(old.1 as _);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == winrust_common::style::msg() {
            winrust_common::style::reload(); // the style changed in the bar's menu
            fonts(hwnd, APP.with_borrow(|a| a.dpi));
            title_bar(hwnd);
            InvalidateRect(hwnd, null(), 0);
            return 0;
        }
        let cap = APP.with_borrow(|a| CAP * a.dpi / 96);
        if let Some(r) = frame::proc(hwnd, msg, wp, lp, cap, hwnd) {
            return r;
        }
        match msg {
            WM_TIMER if wp == FRAME => {
                InvalidateRect(hwnd, null(), 0);
                0
            }
            0x02A3 => {
                // WM_MOUSELEAVE
                if APP.with_borrow_mut(|a| a.hot.take()).is_some() {
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_CREATE => {
                fonts(hwnd, winrust_common::window_dpi(hwnd) as i32);
                cleanup_view::create(hwnd);
                0
            }
            WM_SIZE => {
                cleanup_view::layout(hwnd);
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_COMMAND => {
                cleanup_view::command(hwnd, wp);
                0
            }
            WM_PAINT => {
                paint(hwnd);
                0
            }
            WM_ERASEBKGND => 1,
            WM_MEASUREITEM => {
                cleanup_view::measure(&mut *(lp as *mut MEASUREITEMSTRUCT));
                1
            }
            WM_DRAWITEM => cleanup_view::draw(&*(lp as *const DRAWITEMSTRUCT)) as isize,
            WM_CTLCOLORSTATIC | WM_CTLCOLORLISTBOX => {
                let dc = wp as HDC;
                let pal = winrust_common::style::pal();
                SetTextColor(dc, if msg == WM_CTLCOLORSTATIC { pal.dim } else { pal.text });
                SetBkColor(dc, pal.bg);
                SetDCBrushColor(dc, pal.bg);
                GetStockObject(DC_BRUSH) as isize
            }
            0x02E0 => {
                // WM_DPICHANGED: moved to a monitor with another scale; the font is made again at it
                fonts(hwnd, winrust_common::dpi_changed(hwnd, wp, lp) as i32);
                cleanup_view::layout(hwnd);
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_DONE => {
                let outcome = *Box::from_raw(lp as *mut Result<Tree, String>);
                if !APP.with_borrow(|a| a.generation == wp) {
                    return 0;
                }
                match outcome {
                    Ok(t) => APP.with_borrow_mut(|a| {
                        a.status = String::new();
                        (a.tree, a.since) = (Some(Arc::new(t)), motion::now());
                    }),
                    Err(e) => APP.with_borrow_mut(|a| a.status = e),
                }
                cleanup_view::scan_ready(hwnd);
                InvalidateRect(hwnd, null(), 0);
                0
            }
            cleanup_view::WM_CANDIDATES => {
                cleanup_view::candidates_ready(hwnd, wp, lp);
                0
            }
            cleanup_view::WM_CAPACITY => {
                cleanup_view::capacity_ready(hwnd, wp, lp);
                0
            }
            cleanup_view::WM_APPLIED => {
                cleanup_view::applied(hwnd, lp);
                0
            }
            WM_MOUSEMOVE => {
                let (x, y) = ((lp & 0xFFFF) as i16 as i32, (lp >> 16) as i16 as i32);
                let changed = APP.with_borrow_mut(|a| {
                    let n = a.cells.iter().position(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom);
                    std::mem::replace(&mut a.hot, n) != n
                });
                if changed {
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut t);
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_LBUTTONDOWN => {
                let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                let act = APP.with_borrow_mut(|a| {
                    let id = a.hot.and_then(|n| a.cells.get(n))?.1;
                    let t = a.tree.as_ref()?;
                    let path = path_of(&t.recs, id, a.drive).0;
                    if t.recs[&id].dir && !ctrl {
                        // Click: open folder
                        (a.cur, a.hot, a.since) = (id, None, motion::now());
                        None
                    } else {
                        // Ctrl+Click: reveal in Explorer
                        Some(path)
                    }
                });
                if let Some(p) = act {
                    winrust_common::reveal(&p);
                }
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_RBUTTONDOWN => {
                up(hwnd);
                0
            }
            WM_KEYDOWN => {
                match wp as u16 {
                    VK_ESCAPE if !cleanup_view::applying() => {
                        DestroyWindow(hwnd);
                    }
                    VK_BACK => up(hwnd),
                    VK_F5 => rescan(hwnd, APP.with_borrow(|a| a.drive)),
                    VK_TAB => {
                        let (d, all) = (APP.with_borrow(|a| a.drive), fixed_drives());
                        if let Some(n) = all.iter().position(|&c| c == d) {
                            rescan(hwnd, all[(n + 1) % all.len()]);
                        }
                    }
                    _ => {}
                }
                0
            }
            WM_CLOSE if cleanup_view::applying() => 0,
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// The token's elevation type: 3 is the split token Explorer gives, which a UAC request raises. Anything else without admin
/// rights cannot be raised from here: a standard user (1), or the "basic user" token `runas /trustlevel` derives from an
/// elevated one (WinRust starts the bar, the search and what they open with it), which still says 2 (full). From that one
/// a UAC request quietly starts another copy without rights.
fn elevation() -> i32 {
    use windows_sys::Win32::{
        Security::{GetTokenInformation, TOKEN_QUERY, TokenElevationType},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    unsafe {
        let (mut tok, mut kind, mut n) = (null_mut(), 0i32, 0u32);
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return 1;
        }
        let ok = GetTokenInformation(tok, TokenElevationType, (&mut kind as *mut i32).cast(), 4, &mut n) != 0;
        CloseHandle(tok);
        if ok { kind } else { 1 }
    }
}

/// Explorer is the shell (not WinRust's file manager): it can start a program with its own token.
fn explorer_is_shell() -> bool {
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetShellWindow(), &mut pid);
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if p.is_null() {
            return false;
        }
        let (mut b, mut len) = ([0u16; 520], 520u32);
        let ok = QueryFullProcessImageNameW(p, 0, b.as_mut_ptr(), &mut len) != 0;
        CloseHandle(p);
        ok && String::from_utf16_lossy(&b[..len as usize]).to_lowercase().ends_with("\\explorer.exe")
    }
}

/// Explorer starts programs without arguments: the copy it starts finds them here (written a moment before).
fn note_path() -> Option<std::path::PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|l| std::path::PathBuf::from(l).join(r"WinRust\disk-start.txt"))
}

fn take_note() -> Option<Vec<String>> {
    let p = note_path()?;
    let fresh = p.metadata().ok()?.modified().ok()?.elapsed().is_ok_and(|e| e.as_secs() < 30);
    let text = std::fs::read_to_string(&p).ok()?;
    let _ = std::fs::remove_file(&p);
    fresh.then(|| text.split_whitespace().map(String::from).collect())
}

fn main() {
    unsafe {
        let mut args: Vec<String> = std::env::args().skip(1).collect();
        if args.is_empty() {
            args = take_note().unwrap_or_default();
        }
        let has = |f: &str| args.iter().any(|a| a == f);
        let drive = args
            .iter()
            .find(|a| a.len() == 2 && a.ends_with(':'))
            .and_then(|a| a.chars().next())
            .filter(char::is_ascii_alphabetic)
            .map_or('C', |c| c.to_ascii_uppercase());
        let preview = has("--preview"); // a made-up drive, for pictures of the window: nothing is read
        let cleanup = has("--cleanup");
        let mode = format!("{drive}:{}", if cleanup { " --cleanup" } else { "" });
        if !preview && IsUserAnAdmin() == 0 {
            // raw volume access needs admin. Asked for once at most: on a PC that elevates without a prompt, a copy that
            // could not be raised started the next one forever (the cursor spun, nothing opened)
            let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
            if has("--elevated") {
                let msg = t!("WinRust Disk нужны права администратора, чтобы читать диски, а Windows их не дала. Откройте его из меню «Пуск».", "WinRust Disk needs administrator rights to read the drives, and Windows did not give them. Open it from the Start menu.", ja: "WinRust Disk はドライブを読み取るために管理者権限が必要ですが、Windows から付与されませんでした。スタート メニューから開いてください。", pt: "O WinRust Disk precisa de direitos de administrador para ler as unidades, e o Windows não os concedeu. Abra-o pelo menu Iniciar.", zh: "WinRust Disk 需要管理员权限才能读取磁盘，但 Windows 没有授予。请从开始菜单打开它。", es: "WinRust Disk necesita permisos de administrador para leer las unidades y Windows no los concedió. Ábrelo desde el menú Inicio.", de: "WinRust Disk benötigt Administratorrechte, um die Laufwerke zu lesen, und Windows hat sie nicht erteilt. Öffnen Sie es über das Startmenü.", fr: "WinRust Disk a besoin des droits d’administrateur pour lire les lecteurs, mais Windows ne les lui a pas accordés. Ouvrez-le depuis le menu Démarrer.", tr: "WinRust Disk sürücüleri okumak için yönetici izni istiyor, Windows vermedi. Başlat menüsünden aç.", tw: "WinRust Disk 需要系統管理員權限才能讀取磁碟機，但 Windows 未授予該權限。請從「開始」功能表開啟它。");
                MessageBoxW(null_mut(), wide(msg).as_ptr(), wide("WinRust Disk").as_ptr(), MB_ICONWARNING);
                return;
            }
            if elevation() != 3
                && !has("--via-shell")
                && explorer_is_shell()
                && let Some(note) = note_path()
            {
                // a token UAC cannot raise: Explorer starts a copy with its own, and that one asks
                let _ = note.parent().map(std::fs::create_dir_all);
                if std::fs::write(&note, format!("{mode} --via-shell")).is_ok()
                    && std::process::Command::new("explorer.exe").arg(&exe).spawn().is_ok()
                {
                    return;
                }
            }
            ShellExecuteW(
                null_mut(),
                wide("runas").as_ptr(),
                wide(&exe).as_ptr(),
                wide(&format!("{mode} --elevated")).as_ptr(),
                null(),
                SW_SHOWNORMAL,
            );
            return;
        }
        winrust_common::dpi_per_monitor();
        let (inst, class) = (GetModuleHandleW(null()), wide("WinRustDisk"));
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: LoadIconW(inst, 1 as _),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("WinRust Disk").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            800,
            null_mut(),
            null_mut(),
            inst,
            null(),
        );
        title_bar(hwnd);
        frame::init(hwnd);
        if preview {
            APP.with_borrow_mut(|a| (a.drive, a.tree, a.since) = (drive, Some(Arc::new(sample())), motion::now()));
            cleanup_view::reset(hwnd, drive);
            InvalidateRect(hwnd, null(), 0);
        } else {
            rescan(hwnd, drive);
        }
        if cleanup {
            cleanup_view::show(hwnd, true, preview);
        }
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if m.message == WM_KEYDOWN && m.hwnd != hwnd && IsChild(hwnd, m.hwnd) != 0 {
                if matches!(m.wParam as u16, VK_ESCAPE | VK_F5) {
                    SendMessageW(hwnd, m.message, m.wParam, m.lParam);
                    continue;
                }
                if m.wParam as u16 == VK_TAB && IsDialogMessageW(hwnd, &mut m) != 0 {
                    continue;
                }
            }
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn treemap_fills_the_rect_and_keeps_size_ratios() {
        let items = [(1, 600), (2, 300), (3, 200), (4, 100), (5, 100)];
        let cells = squarify(&items, (0.0, 0.0, 400.0, 300.0));
        assert_eq!(cells.len(), 5);
        let a = |id: u32| {
            let r = cells.iter().find(|c| c.0 == id).unwrap().1;
            (r[2] - r[0]) * (r[3] - r[1])
        };
        let total: f64 = (1..=5).map(a).sum();
        assert!((total - 120_000.0).abs() < 1.0, "area {total}");
        assert!((a(1) / a(2) - 2.0).abs() < 1e-6);
    }
}
