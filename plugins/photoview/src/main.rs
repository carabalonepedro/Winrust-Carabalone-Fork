#![windows_subsystem = "windows"]
// photoview [picture]   Fast picture viewer (WIC decoder, GDI window). The other pictures of the folder are one key away.
// Left/Right, Space, Backspace, PgUp/PgDn: previous / next    Home/End: first / last    wheel: zoom    drag: pan
// double click, F: fit <-> 100%    1: 100%    R / Shift+R: turn right / left    Del: to the Recycle Bin    Esc: close
// shortcuts: files sorted by plain case-insensitive name (no "2 before 10" ordering), only the shown picture is decoded
// (no preloading of neighbours). Shown smaller than it is, the picture is scaled by WIC's high-quality filter, once per size.
mod crop;
mod decode;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::atomic::{AtomicU32, Ordering::Relaxed},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{
        Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
        Gdi::*,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::KeyboardAndMouse::*,
        Shell::{
            DragAcceptFiles, DragFinish, DragQueryFileW, FO_DELETE, FOF_ALLOWUNDO, HDROP, SHFILEOPSTRUCTW,
            SHFileOperationW,
        },
        WindowsAndMessaging::*,
    },
};
use winrust_common::{frame, motion};

pub const EXTS: [&str; 11] = ["jpg", "jpeg", "jfif", "png", "bmp", "gif", "tif", "tiff", "webp", "heic", "avif"];
const WM_IMG: u32 = WM_APP + 1; // lparam = Box<(u32, Result<Img, String>)>
const WM_CROP_DONE: u32 = WM_APP + 2; // lparam = Box<(u32, Result<PathBuf, String>)>
const CAP: i32 = 40; // the strip with the picture's name, which also moves the window
const FRAME: usize = 1;

/// The look's background, as the decoder wants it (BGR): see-through pictures lie on it.
fn back() -> [u8; 3] {
    let c = winrust_common::style::pal().bg;
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

static GEN: AtomicU32 = AtomicU32::new(0); // newest load; older decodes that finish late are dropped

#[derive(Default)]
struct App {
    files: Vec<PathBuf>,
    idx: usize,
    img: Option<decode::Img>,
    note: String,
    zoom: Option<f64>, // None = fit
    off: (f64, f64),
    drag: Option<(i32, i32)>,
    font: isize,
    bold: isize,
    dpi: i32,
    head: String, // what the strip says
    way: f64,     // the next picture comes from the right (1), the one before from the left (-1)
    since: u64,
    small: Option<(i32, i32, Vec<u8>)>, // the picture scaled down to the size it is shown at, kept until that changes
    cropping: Option<crop::CropRect>,
    crop_drag: Option<(f64, f64)>,
}
thread_local! { static APP: RefCell<App> = RefCell::new(App::default()) }

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn is_pic(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

fn open(hwnd: HWND, path: &Path) {
    let Some(dir) = path.parent() else { return };
    let mut files: Vec<PathBuf> =
        std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| is_pic(p)).collect();
    files.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    let idx = files
        .iter()
        .position(|p| p.file_name().zip(path.file_name()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b)))
        .unwrap_or_else(|| {
            files.insert(0, path.to_path_buf());
            0
        });
    APP.with_borrow_mut(|a| (a.files, a.idx) = (files, idx));
    load(hwnd);
}

fn load(hwnd: HWND) {
    let Some(path) = APP.with_borrow_mut(|a| {
        (a.zoom, a.off) = (None, (0.0, 0.0));
        (a.cropping, a.crop_drag) = (None, None);
        a.note = "...".into();
        a.files.get(a.idx).cloned()
    }) else {
        return;
    };
    let g = GEN.fetch_add(1, Relaxed) + 1;
    let (h, bg) = (hwnd as isize, back());
    std::thread::spawn(move || {
        decode::com_init();
        let r = decode::decode(&path.to_string_lossy(), bg).map_err(|e| e.message());
        unsafe { PostMessageW(h as HWND, WM_IMG, 0, Box::into_raw(Box::new((g, r))) as isize) };
    });
    unsafe { InvalidateRect(hwnd, null(), 0) };
    title(hwnd);
}

fn go(hwnd: HWND, to: impl FnOnce(usize, usize) -> usize) {
    let moved = APP.with_borrow_mut(|a| {
        let n = to(a.idx, a.files.len());
        (!a.files.is_empty() && n != a.idx).then(|| (a.way, a.idx) = (if n > a.idx { 1.0 } else { -1.0 }, n)).is_some()
    });
    if moved {
        load(hwnd);
    }
}

/// (scale, x, y) of the picture in a window of cw x ch, under the strip.
fn view(a: &App, cw: f64, ch: f64) -> Option<(f64, f64, f64)> {
    let i = a.img.as_ref()?;
    let top = cap(a) as f64;
    let ch = (ch - top).max(1.0);
    let z = a.zoom.unwrap_or_else(|| (cw / i.w as f64).min(ch / i.h as f64).min(1.0));
    Some((z, (cw - i.w as f64 * z) / 2.0 + a.off.0, top + (ch - i.h as f64 * z) / 2.0 + a.off.1))
}

fn cap(a: &App) -> i32 {
    CAP * a.dpi.max(96) / 96
}

/// File, place in the folder, size and the zoom it is shown at.
fn title(hwnd: HWND) {
    let mut rc: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(hwnd, &mut rc) };
    let (t, head) = APP.with_borrow(|a| match (a.files.get(a.idx), &a.img) {
        (Some(p), img) => {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let size = img.as_ref().map_or(String::new(), |i| format!("  {}x{}", i.w, i.h));
            let zoom = view(a, rc.right as f64, rc.bottom as f64).map_or(String::new(), |(z, _, _)| format!("  {} %", (z * 100.0).round()));
            let crop_hint = a.cropping.map_or(String::new(), |c| {
                winrust_common::tf!(
                    "  [Обрезка {:.1}° · Enter: сохранить · Esc: отмена · [/]: угол]",
                    "  [Crop {:.1}° · Enter: save · Esc: cancel · [/]: angle]",
                    pt: "  [Recorte {:.1}° · Enter: salvar · Esc: cancelar · [/]: ângulo]",
                    c.angle_deg
                )
            });
            let head = format!("{name}    {} / {}{size}{zoom}{crop_hint}", a.idx + 1, a.files.len()).replace("  ", "   ");
            (format!("{name} - {}", winrust_common::t!("Просмотр фото", "Photo viewer", ja: "フォト ビューアー", pt: "Visualizador de fotos", zh: "图片查看器", es: "Visor de fotos", de: "Fotoanzeige", fr: "Visionneuse de photos", tr: "Fotoğraf görüntüleyici", tw: "相片檢視器")), head)
        }
        _ => { let s: String = winrust_common::t!("Просмотр фото", "Photo viewer", ja: "フォト ビューアー", pt: "Visualizador de fotos", zh: "图片查看器", es: "Visor de fotos", de: "Fotoanzeige", fr: "Visionneuse de photos", tr: "Fotoğraf görüntüleyici", tw: "相片檢視器").into(); (s.clone(), s) }
    });
    let changed = APP.with_borrow_mut(|a| std::mem::replace(&mut a.head, head.clone()) != head);
    unsafe {
        SetWindowTextW(hwnd, wide(&t).as_ptr());
        if changed {
            InvalidateRect(hwnd, null(), 0);
        }
    }
}

unsafe fn paint(hwnd: HWND) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(hwnd, &mut ps);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let (cw, ch) = (rc.right, rc.bottom);
        let mem = CreateCompatibleDC(dc);
        let bmp = CreateCompatibleBitmap(dc, cw, ch);
        let old = SelectObject(mem, bmp);
        let pal = winrust_common::style::pal();
        let fill = |r: &RECT| {
            let b = CreateSolidBrush(pal.bg);
            FillRect(mem, r, b);
            DeleteObject(b as _);
        };
        fill(&rc);
        APP.with_borrow_mut(|a| {
            let top = cap(a);
            let come = if a.since == 0 { 1.0 } else { motion::enter(motion::progress(a.since, 0.0, motion::QUICK)) };
            if come < 1.0 { motion::BUSY.set(true); }
            let text = |s: &str, font: isize, c: u32, mut r: RECT, fmt: u32| {
                SelectObject(mem, font as _);
                SetBkMode(mem, TRANSPARENT as _);
                SetTextColor(mem, c);
                winrust_common::text::draw_text(mem, wide(s).as_ptr(), -1, &mut r, fmt | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
            };
            if let Some((z, x, y)) = view(a, cw as f64, ch as f64) {
                let x = x + a.way * 24.0 * (a.dpi as f64 / 96.0) * (1.0 - come as f64);
                let (iw, ih) = a.img.as_ref().map_or((1, 1), |i| (i.w, i.h));
                let (dw, dh) = ((iw as f64 * z).round() as i32, (ih as f64 * z).round() as i32);
                // smaller than it is: the high-quality copy for this size (made once), drawn 1:1
                if z < 1.0 && dw > 0 && dh > 0 && a.small.as_ref().is_none_or(|s| (s.0, s.1) != (dw, dh)) {
                    a.small = a.img.as_ref().and_then(|i| decode::scaled(i, dw, dh)).map(|p| (dw, dh, p));
                }
                let Some(i) = a.img.as_ref() else { return };
                let (sw, sh, px) = match &a.small {
                    Some((w, h, p)) if z < 1.0 && (*w, *h) == (dw, dh) => (*w, *h, p.as_slice()),
                    _ => (i.w, i.h, i.bgra.as_slice()),
                };
                let mut bi: BITMAPINFO = std::mem::zeroed();
                bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: sw, biHeight: -sh, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..std::mem::zeroed() };
                SetStretchBltMode(mem, if z < 1.0 { HALFTONE } else { COLORONCOLOR } as _);
                SetBrushOrgEx(mem, 0, 0, null_mut());
                StretchDIBits(mem, x as i32, y as i32, dw, dh, 0, 0, sw, sh, px.as_ptr() as _, &bi, DIB_RGB_COLORS, SRCCOPY);
                frame::veil(mem, RECT { top, ..rc }, pal.bg, come);
                if let Some(c) = a.cropping {
                    let c = c.normalized();
                    let cr = RECT {
                        left: (x + c.x0 * dw as f64).round() as i32,
                        top: (y + c.y0 * dh as f64).round() as i32,
                        right: (x + c.x1 * dw as f64).round() as i32,
                        bottom: (y + c.y1 * dh as f64).round() as i32,
                    };
                    let pen = CreatePen(PS_SOLID, 2, pal.accent);
                    let old_p = SelectObject(mem, pen);
                    let old_b = SelectObject(mem, GetStockObject(NULL_BRUSH));
                    Rectangle(mem, cr.left, cr.top, cr.right, cr.bottom);
                    // Rule-of-thirds grid lines
                    let grid_pen = CreatePen(PS_SOLID, 1, pal.dim);
                    SelectObject(mem, grid_pen);
                    for k in 1..3 {
                        let gx = cr.left + (cr.right - cr.left) * k / 3;
                        let gy = cr.top + (cr.bottom - cr.top) * k / 3;
                        MoveToEx(mem, gx, cr.top, null_mut());
                        LineTo(mem, gx, cr.bottom);
                        MoveToEx(mem, cr.left, gy, null_mut());
                        LineTo(mem, cr.right, gy);
                    }
                    SelectObject(mem, old_p);
                    SelectObject(mem, old_b);
                    DeleteObject(pen);
                    DeleteObject(grid_pen);
                }
            } else {
                let t = if a.files.is_empty() { winrust_common::t!("Откройте фото этой программой или перетащите его сюда", "Open a picture with this program, or drop one here", ja: "このプログラムで画像を開くか、ここにドロップしてください", pt: "Abra uma imagem com este programa ou solte uma aqui", zh: "用它打开一张图片，或把图片拖到这里", es: "Abre una imagen con este programa o suéltala aquí", de: "Öffnen Sie ein Bild mit diesem Programm oder ziehen Sie eines hierher", fr: "Ouvrez une image avec ce programme ou déposez-la ici", tr: "Bu programla bir resim aç veya buraya sürükle", tw: "使用此程式開啟圖片，或將圖片拖曳至此") } else { a.note.as_str() };
                text(t, a.font, pal.dim, RECT { top, ..rc }, DT_CENTER);
            }
            fill(&RECT { bottom: top, ..rc }); // a zoomed picture ends under the strip
            let pad = 16 * a.dpi / 96;
            text(&a.head, a.bold, pal.text, RECT { left: pad, top: 0, right: cw - (3 * frame::BTN_W + 12) * a.dpi / 96, bottom: top }, DT_LEFT);
            if frame::buttons(mem, hwnd, cw, top, pal.bg) { motion::BUSY.set(true); }
        });
        BitBlt(dc, 0, 0, cw, ch, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp as _);
        DeleteDC(mem);
        EndPaint(hwnd, &ps);
        if motion::BUSY.take() {
            motion::frame(hwnd, FRAME);
        }
    }
}

/// Moves the current file to the Recycle Bin (Explorer asks first) and shows the next picture.
fn delete_current(hwnd: HWND) {
    let Some(p) = APP.with_borrow(|a| a.files.get(a.idx).cloned()) else { return };
    let mut from = wide(&p.to_string_lossy());
    from.push(0); // the list ends with a double NUL
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    (op.hwnd, op.wFunc, op.pFrom, op.fFlags) = (hwnd, FO_DELETE, from.as_ptr(), FOF_ALLOWUNDO as u16);
    if unsafe { SHFileOperationW(&mut op) } == 0 && op.fAnyOperationsAborted == 0 {
        APP.with_borrow_mut(|a| {
            a.files.remove(a.idx);
            a.idx = a.idx.min(a.files.len().saturating_sub(1));
            a.img = None;
        });
        load(hwnd);
    }
}

/// The writing at a screen's scale.
unsafe fn fonts(dpi: i32) {
    let face = wide(winrust_common::style::sans_face());
    let f = |px: i32, weight| unsafe {
        CreateFontW(-(px * dpi / 96), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr())
    } as isize;
    let new = (dpi, f(16, 400), f(14, 600));
    let old = APP.with_borrow_mut(|a| {
        let old = (a.font, a.bold);
        (a.dpi, a.font, a.bold) = new;
        old
    });
    unsafe {
        DeleteObject(old.0 as _);
        DeleteObject(old.1 as _);
    }
}

/// The frame's colours follow the look.
unsafe fn look(hwnd: HWND) {
    let dark = !winrust_common::style::style().light() as i32;
    unsafe {
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, &dark as *const _ as _, 4);
        winrust_common::style::set_mica(hwnd, winrust_common::style::mica_enabled());
    };
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let client = || {
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            (rc.right as f64, rc.bottom as f64)
        };
        if msg == winrust_common::style::msg() {
            winrust_common::style::reload();
            look(hwnd);
            load(hwnd); // a see-through picture lies on the new background
            return 0;
        }
        let top = APP.with_borrow(cap);
        if let Some(r) = frame::proc(hwnd, msg, wp, lp, top, hwnd) {
            return r;
        }
        match msg {
            WM_CROP_DONE => {
                let (g, res) = *Box::from_raw(lp as *mut (u32, Result<PathBuf, String>));
                if g == GEN.load(Relaxed) {
                    match res {
                        Ok(dest) => open(hwnd, &dest),
                        Err(e) => {
                            APP.with_borrow_mut(|a| a.note = e);
                            InvalidateRect(hwnd, null(), 0);
                            title(hwnd);
                        }
                    }
                }
                0
            }
            WM_TIMER if wp == FRAME => {
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_CREATE => {
                fonts(winrust_common::window_dpi(hwnd) as i32);
                look(hwnd);
                DragAcceptFiles(hwnd, 1);
                0
            }
            WM_PAINT => {
                paint(hwnd);
                0
            }
            WM_ERASEBKGND => 1,
            0x02E0 => {
                // WM_DPICHANGED: moved to a monitor with another scale; the font is made again at it
                fonts(winrust_common::dpi_changed(hwnd, wp, lp) as i32);
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_SIZE => {
                InvalidateRect(hwnd, null(), 0);
                title(hwnd); // a fitted picture changes its zoom with the window
                0
            }
            WM_DROPFILES => {
                let d = wp as HDROP;
                let mut buf = [0u16; 1024];
                let n = DragQueryFileW(d, 0, buf.as_mut_ptr(), buf.len() as u32) as usize;
                DragFinish(d);
                open(hwnd, Path::new(&String::from_utf16_lossy(&buf[..n])));
                0
            }
            WM_IMG => {
                let (g, r) = *Box::from_raw(lp as *mut (u32, Result<decode::Img, String>));
                if g == GEN.load(Relaxed) {
                    APP.with_borrow_mut(|a| match r {
                        Ok(i) => (a.img, a.note, a.small, a.since) = (Some(i), String::new(), None, motion::now()),
                        Err(e) => (a.img, a.note) = (None, winrust_common::tf!("Не удалось открыть это изображение: {}", "Cannot open this picture: {}", ja: "この画像を開けません: {}", pt: "Não foi possível abrir esta imagem: {}", zh: "无法打开这张图片：{}", es: "No se puede abrir esta imagen: {}", de: "Dieses Bild kann nicht geöffnet werden: {}", fr: "Impossible d’ouvrir cette image : {}", tr: "Bu resim açılamadı: {}", tw: "無法開啟此圖片：{}", e)),
                    });
                    InvalidateRect(hwnd, null(), 0);
                    title(hwnd);
                }
                0
            }
            WM_MOUSEWHEEL => {
                let mut p = POINT { x: (lp & 0xFFFF) as i16 as i32, y: (lp >> 16) as i16 as i32 };
                ScreenToClient(hwnd, &mut p);
                let delta = (wp >> 16) as i16;
                // In crop mode with Shift held, wheel adjusts free-angle rotation by 0.5 deg per notch.
                let rotated = GetKeyState(VK_SHIFT as i32) < 0
                    && APP.with_borrow_mut(|a| {
                        if let Some(c) = a.cropping.as_mut() {
                            c.angle_deg = (c.angle_deg + if delta > 0 { 0.5 } else { -0.5 }).clamp(-45.0, 45.0);
                            true
                        } else {
                            false
                        }
                    });
                if rotated {
                    InvalidateRect(hwnd, null(), 0);
                    title(hwnd);
                    return 0;
                }
                let (cw, ch) = client();
                let k = if delta > 0 { 1.15 } else { 1.0 / 1.15 };
                APP.with_borrow_mut(|a| {
                    if let (Some(i), Some((z, x, y))) = (&a.img, view(a, cw, ch)) {
                        let z2 = (z * k).clamp(0.02, 32.0);
                        // keep the image point under the cursor where it is
                        let (u, v) = ((p.x as f64 - x) / z, (p.y as f64 - y) / z);
                        let top = cap(a) as f64;
                        a.off = (
                            p.x as f64 - u * z2 - (cw - i.w as f64 * z2) / 2.0,
                            p.y as f64 - v * z2 - top - (ch - top - i.h as f64 * z2) / 2.0,
                        );
                        a.zoom = Some(z2);
                    }
                });
                InvalidateRect(hwnd, null(), 0);
                title(hwnd);
                0
            }
            WM_LBUTTONDOWN => {
                SetCapture(hwnd);
                let (mx, my) = ((lp & 0xFFFF) as i16 as i32, (lp >> 16) as i16 as i32);
                let (cw, ch) = client();
                APP.with_borrow_mut(|a| {
                    if a.cropping.is_some()
                        && let (Some(img), Some((z, x, y))) = (a.img.as_ref(), view(a, cw, ch))
                    {
                        let u = ((mx as f64 - x) / (img.w as f64 * z)).clamp(0.0, 1.0);
                        let v = ((my as f64 - y) / (img.h as f64 * z)).clamp(0.0, 1.0);
                        a.crop_drag = Some((u, v));
                        if let Some(c) = a.cropping.as_mut() {
                            (c.x0, c.y0, c.x1, c.y1) = (u, v, u, v);
                        }
                    } else {
                        a.drag = Some((mx, my));
                    }
                });
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_MOUSEMOVE => {
                let (mx, my) = ((lp & 0xFFFF) as i16 as i32, (lp >> 16) as i16 as i32);
                let (cw, ch) = client();
                let moved = APP.with_borrow_mut(|a| {
                    if let (Some((u0, v0)), Some(img), Some((z, x, y))) = (a.crop_drag, a.img.as_ref(), view(a, cw, ch))
                    {
                        let u = ((mx as f64 - x) / (img.w as f64 * z)).clamp(0.0, 1.0);
                        let v = ((my as f64 - y) / (img.h as f64 * z)).clamp(0.0, 1.0);
                        if let Some(c) = a.cropping.as_mut() {
                            (c.x0, c.y0, c.x1, c.y1) = (u0, v0, u, v);
                        }
                        return true;
                    }
                    let Some((px, py)) = a.drag else { return false };
                    a.off = (a.off.0 + (mx - px) as f64, a.off.1 + (my - py) as f64);
                    a.drag = Some((mx, my));
                    true
                });
                if moved {
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_LBUTTONUP => {
                ReleaseCapture();
                APP.with_borrow_mut(|a| {
                    a.drag = None;
                    a.crop_drag = None;
                });
                0
            }
            WM_MBUTTONDOWN => {
                // One-handed mouse control: middle click toggles fit <-> 100% (#5548).
                APP.with_borrow_mut(|a| (a.zoom, a.off) = (a.zoom.is_none().then_some(1.0), (0.0, 0.0)));
                InvalidateRect(hwnd, null(), 0);
                title(hwnd);
                0
            }
            WM_XBUTTONDOWN => {
                // Side mouse buttons navigate prev / next picture one-handed (#5548).
                let btn = (wp >> 16) as u16;
                if btn == 1 {
                    go(hwnd, |i, _| i.saturating_sub(1));
                } else if btn == 2 {
                    go(hwnd, |i, n| (i + 1).min(n.saturating_sub(1)));
                }
                1
            }
            WM_LBUTTONDBLCLK => {
                APP.with_borrow_mut(|a| (a.zoom, a.off) = (a.zoom.is_none().then_some(1.0), (0.0, 0.0)));
                InvalidateRect(hwnd, null(), 0);
                title(hwnd);
                0
            }
            WM_KEYDOWN => {
                match wp as u16 {
                    VK_ESCAPE => {
                        let cancelled = APP.with_borrow_mut(|a| {
                            a.crop_drag = None;
                            a.cropping.take().is_some()
                        });
                        if cancelled {
                            InvalidateRect(hwnd, null(), 0);
                            title(hwnd);
                        } else {
                            DestroyWindow(hwnd);
                        }
                    }
                    k if k == b'C' as u16 => {
                        APP.with_borrow_mut(|a| {
                            if a.img.is_some() {
                                a.cropping = if a.cropping.is_some() { None } else { Some(crop::CropRect::default()) };
                                a.crop_drag = None;
                            }
                        });
                        InvalidateRect(hwnd, null(), 0);
                        title(hwnd);
                    }
                    VK_OEM_4 | VK_OEM_6 => {
                        let step = if wp as u16 == VK_OEM_4 { -0.5 } else { 0.5 };
                        let changed = APP.with_borrow_mut(|a| {
                            if let Some(c) = a.cropping.as_mut() {
                                c.angle_deg = (c.angle_deg + step).clamp(-45.0, 45.0);
                                true
                            } else {
                                false
                            }
                        });
                        if changed {
                            InvalidateRect(hwnd, null(), 0);
                            title(hwnd);
                        }
                    }
                    VK_RETURN => {
                        let job = APP.with_borrow_mut(|a| {
                            let (Some(c), Some(img), Some(orig)) = (a.cropping, a.img.as_ref(), a.files.get(a.idx))
                            else {
                                return None;
                            };
                            a.note = winrust_common::t!("Сохранение...", "Saving...", pt: "Salvando...").into();
                            Some((c, decode::Img { w: img.w, h: img.h, bgra: img.bgra.clone() }, orig.clone()))
                        });
                        if let Some((c, img, orig)) = job {
                            title(hwnd);
                            let g = GEN.load(Relaxed);
                            let (h, bg) = (hwnd as isize, back());
                            std::thread::spawn(move || {
                                decode::com_init();
                                let out = crop::apply_crop(&img, c, bg);
                                let dest = crop::cropped_path(&orig);
                                let res = crop::save_wic(&out, &dest).map(|()| dest).map_err(|e| e.message());
                                PostMessageW(h as HWND, WM_CROP_DONE, 0, Box::into_raw(Box::new((g, res))) as isize);
                            });
                        }
                    }
                    VK_RIGHT | VK_SPACE | VK_NEXT => go(hwnd, |i, n| (i + 1).min(n.saturating_sub(1))),
                    VK_LEFT | VK_BACK | VK_PRIOR => go(hwnd, |i, _| i.saturating_sub(1)),
                    VK_HOME => go(hwnd, |_, _| 0),
                    VK_END => go(hwnd, |_, n| n.saturating_sub(1)),
                    VK_DELETE => delete_current(hwnd),
                    0x52 => {
                        // R: a quarter turn right (Shift: left); the view fits again
                        let cw = GetKeyState(VK_SHIFT as i32) >= 0;
                        APP.with_borrow_mut(|a| {
                            if let Some(i) = a.img.as_ref() {
                                a.img = Some(decode::turned(i, cw));
                                (a.zoom, a.off, a.small) = (None, (0.0, 0.0), None);
                            }
                        });
                        InvalidateRect(hwnd, null(), 0);
                        title(hwnd);
                    }
                    k if k == b'1' as u16 || k == b'F' as u16 || k == b'0' as u16 => {
                        APP.with_borrow_mut(|a| {
                            (a.zoom, a.off) = (if k == b'1' as u16 { Some(1.0) } else { None }, (0.0, 0.0))
                        });
                        InvalidateRect(hwnd, null(), 0);
                        title(hwnd);
                    }
                    _ => {}
                }
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn main() {
    unsafe {
        decode::com_init();
        winrust_common::dpi_per_monitor();
        let (inst, class) = (GetModuleHandleW(null()), wide("WinRustPhoto"));
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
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
        let hwnd = CreateWindowExW(0, class.as_ptr(), wide(winrust_common::t!("Просмотр фото", "Photo viewer", ja: "フォト ビューアー", pt: "Visualizador de fotos", zh: "图片查看器", es: "Visor de fotos", de: "Fotoanzeige", fr: "Visionneuse de photos", tr: "Fotoğraf görüntüleyici", tw: "相片檢視器")).as_ptr(), WS_OVERLAPPEDWINDOW | WS_VISIBLE, CW_USEDEFAULT, CW_USEDEFAULT, 1280, 800, null_mut(), null_mut(), inst, null());
        frame::init(hwnd);
        title(hwnd);
        if let Some(p) = std::env::args_os().nth(1) {
            open(hwnd, Path::new(&p));
        }
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}
