//! `draw_text`: GDI's DrawTextW drawn with DirectWrite. GDI fits every letter to whole pixels, which looks jagged next to
//! Windows 11 and browsers; DirectWrite places them at fractions of a pixel and smooths them in grays, like WinUI.
//! A drop-in: it takes the font, colour and background mode selected into the DC, and the same flags. Anything it cannot
//! do (a failure of Direct2D, a flag it does not know) is left to GDI, so text never goes missing. `round_rect` does the
//! same for GDI's rounded boxes.
use std::{cell::RefCell, collections::HashMap, ffi::c_void};
use windows::{
    Win32::{
        Foundation::{COLORREF, POINT, RECT},
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::{
                BS_NULL, BS_SOLID, DC_BRUSH, DC_PEN, DIBSECTION, GdiFlush, GetBkColor, GetBkMode, GetCurrentObject,
                GetDCBrushColor, GetDCPenColor, GetObjectW, GetStockObject, GetTextColor, GetTextMetricsW, HDC, HFONT,
                LOGBRUSH, LOGFONTW, LOGPEN, LPtoDP, OBJ_BITMAP, OBJ_BRUSH, OBJ_FONT, OBJ_PEN, OPAQUE, PEN_STYLE,
                PS_INSIDEFRAME, PS_NULL, PS_SOLID, SetPixelV, TEXTMETRICW,
            },
        },
    },
    core::PCWSTR,
};

const DT_CENTER: u32 = 0x1;
const DT_RIGHT: u32 = 0x2;
const DT_VCENTER: u32 = 0x4;
const DT_BOTTOM: u32 = 0x8;
const DT_WORDBREAK: u32 = 0x10;
const DT_SINGLELINE: u32 = 0x20;
const DT_NOCLIP: u32 = 0x100;
const DT_CALCRECT: u32 = 0x400;
const DT_NOPREFIX: u32 = 0x800;
const DT_EDITCONTROL: u32 = 0x2000;
const DT_PATH_ELLIPSIS: u32 = 0x4000;
const DT_END_ELLIPSIS: u32 = 0x8000;
const DT_WORD_ELLIPSIS: u32 = 0x40000;
const DT_HIDEPREFIX: u32 = 0x100000;
/// The flags this draws itself; with any other, GDI draws.
const KNOWN: u32 = DT_CENTER
    | DT_RIGHT
    | DT_VCENTER
    | DT_BOTTOM
    | DT_WORDBREAK
    | DT_SINGLELINE
    | DT_NOCLIP
    | DT_CALCRECT
    | DT_NOPREFIX
    | DT_EDITCONTROL
    | DT_PATH_ELLIPSIS
    | DT_END_ELLIPSIS
    | DT_WORD_ELLIPSIS
    | DT_HIDEPREFIX;

struct Kit {
    dw: IDWriteFactory,
    rt: ID2D1DCRenderTarget,
    formats: HashMap<(Vec<u16>, u32, u32, bool), IDWriteTextFormat>,
}

/// A kit that is let go with its thread, but not with the process: the main thread's is dropped after Windows has begun to
/// take the process down, where Direct2D's device raises STATUS_INVALID_PARAMETER and every program "crashes" at its end.
struct Held(std::mem::ManuallyDrop<Kit>);

impl std::ops::Deref for Held {
    type Target = Kit;
    fn deref(&self) -> &Kit {
        &self.0
    }
}
impl std::ops::DerefMut for Held {
    fn deref_mut(&mut self) -> &mut Kit {
        &mut self.0
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        #[link(name = "ntdll")]
        unsafe extern "system" {
            fn RtlDllShutdownInProgress() -> u8;
        }
        unsafe {
            if RtlDllShutdownInProgress() == 0 {
                std::mem::ManuallyDrop::drop(&mut self.0);
            }
        }
    }
}

thread_local! {
    // Err: DirectWrite is not to be had on this thread; GDI draws
    static KIT: RefCell<Option<Result<Held, ()>>> = const { RefCell::new(None) };
}

fn kit() -> Result<Held, ()> {
    kit_with(D2D1_ALPHA_MODE_IGNORE)
}

fn kit_with(alpha: D2D1_ALPHA_MODE) -> Result<Held, ()> {
    unsafe {
        let d2: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).map_err(drop)?;
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(drop)?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            // many small pieces of text bound to GDI surfaces: on the CPU, a GPU round trip per label costs more than it saves
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            // the DC's own pixels are the background: blending against them, not against transparent black
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: alpha },
            dpiX: 96.0,
            dpiY: 96.0, // the DC is in pixels: one DIP is one pixel
            usage: D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let rt = d2.CreateDCRenderTarget(&props).map_err(drop)?;
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE); // as WinUI does; no colour fringes on tinted or layered surfaces
        Ok(Held(std::mem::ManuallyDrop::new(Kit { dw, rt, formats: HashMap::new() })))
    }
}

/// GDI's DrawTextW, drawn with DirectWrite. Same arguments, same return value (the height of the text).
///
/// # Safety
/// As DrawTextW: `dc` a valid DC, `s` `n` UTF-16 units (or NUL-terminated when `n` is -1), `rc` a valid RECT.
pub unsafe fn draw_text(
    dc: *mut c_void,
    s: *const u16,
    n: i32,
    rc: *mut windows_sys::Win32::Foundation::RECT,
    flags: u32,
) -> i32 {
    let gdi = move || unsafe { windows_sys::Win32::Graphics::Gdi::DrawTextW(dc, s, n, rc, flags) };
    if dc.is_null() || s.is_null() || rc.is_null() || flags & !KNOWN != 0 {
        return gdi();
    }
    let len = if n < 0 { (0..).take_while(|&i| unsafe { *s.add(i) } != 0).count() } else { n as usize };
    let text = unsafe { std::slice::from_raw_parts(s, len) };
    let sys = unsafe { &mut *rc };
    if text.is_empty() && flags & DT_CALCRECT == 0 {
        return 0; // Direct2D would be opened and closed for nothing
    }
    // a text drawn before is there as a picture: every window draws the same words again at each step of a movement
    if !text.is_empty()
        && flags & DT_SINGLELINE != 0
        && flags & (DT_CALCRECT | DT_NOCLIP) == 0
        && let Some(h) = LAYERS
            .with(|l| l.try_borrow_mut().ok().and_then(|mut l| unsafe { kept(&mut l, HDC(dc), text, sys, flags, 255) }))
    {
        return h;
    }
    unsafe { draw_anew(dc, text, sys, flags) }.unwrap_or_else(gdi)
}

/// `draw_text` without looking for a picture. None: GDI has to do it.
unsafe fn draw_anew(
    dc: *mut c_void,
    text: &[u16],
    sys: &mut windows_sys::Win32::Foundation::RECT,
    flags: u32,
) -> Option<i32> {
    let mut r = RECT { left: sys.left, top: sys.top, right: sys.right, bottom: sys.bottom };
    let done = KIT.with_borrow_mut(|k| {
        let k = k.get_or_insert_with(kit);
        let Ok(k) = k else { return None };
        unsafe { draw(k, HDC(dc), text, &mut r, flags, true) }
    });
    if done.is_some() {
        (sys.right, sys.bottom) = (r.right, r.bottom); // DT_CALCRECT's answer
    }
    done
}

/// Everything the picture of a text depends on: text, face, height, weight, italic, colour, box, flags.
type LayerKey = (Vec<u16>, [u16; 32], i32, i32, u8, u32, (i32, i32), u32);

#[derive(Default)]
struct Layers {
    kit: Option<Result<Held, ()>>,
    made: HashMap<LayerKey, (isize, i32, i32, u64, i32)>, // bitmap, width, height, when last drawn, the height of the line
    clock: u64,
    bytes: usize,
}

const LAYER_BYTES: usize = 12 << 20;

thread_local! { static LAYERS: RefCell<Layers> = RefCell::default(); }

/// `draw_text` for what is drawn over and over, like the rows of a list being scrolled: Direct2D takes some 0.35 ms to open
/// and close for each piece, so a text is drawn once into a picture of its own and blended from there. Single lines on a
/// transparent background; `draw_text` comes here by itself.
///
/// # Safety
/// As `draw_text`.
pub unsafe fn draw_text_kept(dc: *mut c_void, text: &[u16], rc: &windows_sys::Win32::Foundation::RECT, flags: u32) {
    unsafe { draw_text_faded(dc, text, rc, flags, 255) }
}

/// `draw_text_kept` at `alpha` / 255 of its strength. What fades in must fade this way: mixing the colour instead asks for a
/// new picture at every frame.
///
/// # Safety
/// As `draw_text`.
pub unsafe fn draw_text_faded(
    dc: *mut c_void,
    text: &[u16],
    rc: &windows_sys::Win32::Foundation::RECT,
    flags: u32,
    alpha: u8,
) {
    if alpha == 0 {
        return;
    }
    let done = LAYERS.with_borrow_mut(|l| unsafe { kept(l, HDC(dc), text, rc, flags, alpha) });
    if done.is_none() {
        let mut r = *rc;
        if unsafe { draw_anew(dc, text, &mut r, flags) }.is_none() {
            unsafe {
                windows_sys::Win32::Graphics::Gdi::DrawTextW(dc, text.as_ptr(), text.len() as i32, &mut r, flags)
            };
        }
    }
}

unsafe fn kept(
    l: &mut Layers,
    dc: HDC,
    text: &[u16],
    rc: &windows_sys::Win32::Foundation::RECT,
    flags: u32,
    alpha: u8,
) -> Option<i32> {
    use windows::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, AlphaBlend, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
        CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, SelectObject, SetBkMode, SetTextColor,
        TRANSPARENT,
    };
    let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
    if text.is_empty() || w <= 0 || h <= 0 {
        return Some(0);
    }
    if flags & DT_SINGLELINE == 0 || flags & (DT_CALCRECT | DT_NOCLIP) != 0 || flags & !KNOWN != 0 {
        return None;
    }
    unsafe {
        if GetBkMode(dc) == OPAQUE.0 as i32 {
            return None;
        }
        let font = GetCurrentObject(dc, OBJ_FONT);
        let mut lf = LOGFONTW::default();
        if GetObjectW(font, size_of::<LOGFONTW>() as i32, Some(&mut lf as *mut _ as *mut c_void)) == 0 {
            return None;
        }
        let color = GetTextColor(dc);
        // a text that fits looks the same in any box: kept once (width 0) and put where the box wants it, so a column being
        // resized, or sliding with a panel, finds it at every width
        let mut key = (text.to_vec(), lf.lfFaceName, lf.lfHeight, lf.lfWeight, lf.lfItalic, color.0, (0, h), flags);
        let fits = l.made.get(&key).is_some_and(|m| m.1 <= w);
        if !fits {
            key.6.0 = w;
        }
        let src = CreateCompatibleDC(Some(dc));
        l.clock += 1;
        let clock = l.clock;
        let (bmp, bw, bh, line) = match l.made.get_mut(&key) {
            Some(m) => {
                m.3 = clock;
                (m.0, m.1, m.2, m.4)
            }
            None => {
                let Ok(k) = l.kit.get_or_insert_with(|| kit_with(D2D1_ALPHA_MODE_PREMULTIPLIED)) else {
                    let _ = DeleteDC(src);
                    return None;
                };
                let of = SelectObject(src, font);
                let mut need = RECT { left: 0, top: 0, right: w, bottom: h };
                let line = draw(k, src, text, &mut need, flags | DT_CALCRECT, false);
                // a line taller than its box spills over it (see `draw`): not from a picture the size of the box
                let Some(line) = line.filter(|line| *line <= h) else {
                    SelectObject(src, of);
                    let _ = DeleteDC(src);
                    return None;
                };
                let bw = w.min(need.right + 4);
                if need.right + 4 <= w {
                    key.6.0 = 0;
                }
                let bi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: bw,
                        biHeight: -h,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits = std::ptr::null_mut();
                let Ok(bmp) = CreateDIBSection(Some(src), &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                    SelectObject(src, of);
                    let _ = DeleteDC(src);
                    return None;
                };
                let ob = SelectObject(src, bmp.into()); // a new section is all zero: transparent
                SetBkMode(src, TRANSPARENT);
                SetTextColor(src, color);
                let ok =
                    draw(k, src, text, &mut RECT { left: 0, top: 0, right: bw, bottom: h }, flags, false).is_some();
                let _ = GdiFlush();
                SelectObject(src, ob);
                SelectObject(src, of);
                if !ok {
                    let _ = DeleteObject(bmp.into());
                    let _ = DeleteDC(src);
                    l.kit = None;
                    return None;
                }
                let size = (bw * h * 4) as usize;
                if l.bytes + size > LAYER_BYTES {
                    // the half that has not been drawn for longest goes: what is on screen stays
                    let mut ages: Vec<u64> = l.made.values().map(|m| m.3).collect();
                    ages.sort_unstable();
                    let old = ages.get(ages.len() / 2).copied().unwrap_or(0);
                    let bytes = &mut l.bytes;
                    l.made.retain(|_, m| {
                        if m.3 > old {
                            return true;
                        }
                        let _ = DeleteObject(HBITMAP(m.0 as *mut c_void).into());
                        *bytes -= (m.1 * m.2 * 4) as usize;
                        false
                    });
                }
                l.bytes += size;
                l.made.insert(key, (bmp.0 as isize, bw, h, clock, line));
                (bmp.0 as isize, bw, h, line)
            }
        };
        let old = SelectObject(src, HBITMAP(bmp as *mut c_void).into());
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let x = rc.left
            + if flags & DT_RIGHT != 0 {
                w - bw
            } else if flags & DT_CENTER != 0 {
                (w - bw) / 2
            } else {
                0
            };
        // the layered windows read their background's alpha: it stays as it was
        let keep = KeepAlpha::new(dc, &RECT { left: x, top: rc.top, right: x + bw, bottom: rc.top + bh });
        let ok = AlphaBlend(dc, x, rc.top, bw, bh, src, 0, 0, bw, bh, blend).as_bool();
        if let Some(k) = keep {
            k.restore();
        }
        SelectObject(src, old);
        let _ = DeleteDC(src);
        ok.then_some(line)
    }
}

/// What the user sees of a label: "&File" shows "File" (GDI underlines the F; nobody here draws menus with it).
fn shown(text: &[u16], flags: u32) -> Vec<u16> {
    if flags & DT_NOPREFIX != 0 {
        return text.to_vec();
    }
    let mut out = Vec::with_capacity(text.len());
    let mut it = text.iter().peekable();
    while let Some(&c) = it.next() {
        if c == b'&' as u16 {
            if let Some(&&next) = it.peek() {
                out.push(next);
                it.next();
            }
            continue;
        }
        out.push(c);
    }
    out
}

unsafe fn draw(k: &mut Kit, dc: HDC, text: &[u16], r: &mut RECT, flags: u32, keep_alpha: bool) -> Option<i32> {
    let text = shown(text, flags);
    // the font of the DC: its face, its weight, and its em height (what CreateFontW's negative height asked for)
    let font = HFONT(unsafe { GetCurrentObject(dc, OBJ_FONT) }.0);
    let mut lf = LOGFONTW::default();
    if unsafe { GetObjectW(font.into(), size_of::<LOGFONTW>() as i32, Some(&mut lf as *mut _ as *mut c_void)) } == 0 {
        return None;
    }
    let mut tm = TEXTMETRICW::default();
    if !unsafe { GetTextMetricsW(dc, &mut tm) }.as_bool() {
        return None;
    }
    let em = (tm.tmHeight - tm.tmInternalLeading).max(1) as u32;
    let face: Vec<u16> = lf.lfFaceName.iter().copied().take_while(|&c| c != 0).chain([0]).collect();
    let key = (face.clone(), em, lf.lfWeight.clamp(1, 999) as u32, lf.lfItalic != 0);
    let format = match k.formats.get(&key) {
        Some(f) => f.clone(),
        None => {
            let style = if key.3 { DWRITE_FONT_STYLE_ITALIC } else { DWRITE_FONT_STYLE_NORMAL };
            let f = unsafe {
                k.dw.CreateTextFormat(
                    PCWSTR(face.as_ptr()),
                    None,
                    DWRITE_FONT_WEIGHT(key.2 as i32),
                    style,
                    DWRITE_FONT_STRETCH_NORMAL,
                    em as f32,
                    windows::core::w!(""),
                )
            }
            .ok()?;
            k.formats.insert(key, f.clone());
            f
        }
    };
    let (w, h) = ((r.right - r.left).max(0) as f32, (r.bottom - r.top).max(0) as f32);
    let wrap = flags & DT_WORDBREAK != 0 && flags & DT_SINGLELINE == 0;
    let calc = flags & DT_CALCRECT != 0;
    // measuring a single line: no width limit, as GDI widens the rectangle to the text
    let max_w = if calc && !wrap { 100_000.0 } else { w };
    let layout = unsafe { k.dw.CreateTextLayout(&text, &format, max_w, if calc { 100_000.0 } else { h }) }.ok()?;
    unsafe {
        layout.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP }).ok()?;
        if !calc {
            let align = if flags & DT_CENTER != 0 {
                DWRITE_TEXT_ALIGNMENT_CENTER
            } else if flags & DT_RIGHT != 0 {
                DWRITE_TEXT_ALIGNMENT_TRAILING
            } else {
                DWRITE_TEXT_ALIGNMENT_LEADING
            };
            layout.SetTextAlignment(align).ok()?;
            // GDI centres and bottoms only single lines
            let single = flags & DT_SINGLELINE != 0;
            let para = if single && flags & DT_VCENTER != 0 {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            } else if single && flags & DT_BOTTOM != 0 {
                DWRITE_PARAGRAPH_ALIGNMENT_FAR
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            };
            layout.SetParagraphAlignment(para).ok()?;
            if flags & (DT_END_ELLIPSIS | DT_PATH_ELLIPSIS | DT_WORD_ELLIPSIS) != 0 {
                let sign = k.dw.CreateEllipsisTrimmingSign(&format).ok()?;
                let granularity = if flags & DT_WORD_ELLIPSIS != 0 {
                    DWRITE_TRIMMING_GRANULARITY_WORD
                } else {
                    DWRITE_TRIMMING_GRANULARITY_CHARACTER
                };
                layout.SetTrimming(&DWRITE_TRIMMING { granularity, delimiter: 0, delimiterCount: 0 }, &sign).ok()?;
            }
        }
    }
    let mut m = DWRITE_TEXT_METRICS::default();
    unsafe { layout.GetMetrics(&mut m) }.ok()?;
    let height = m.height.ceil() as i32;
    if calc {
        r.right = r.left + m.widthIncludingTrailingWhitespace.ceil() as i32;
        r.bottom = r.top + height;
        return Some(height);
    }
    if w <= 0.0 || h <= 0.0 {
        return Some(height);
    }
    let opaque = unsafe { GetBkMode(dc) } == OPAQUE.0 as i32;
    // one line taller than its box (a 14 px row for 11 px text: DirectWrite's line keeps room for descenders and accents,
    // GDI's is only the font's cell): the box grows to the line, the text kept centred, at the top or at the bottom as
    // asked, or the bottom of a "g" and the top of an "É" were cut off. GDI let them spill past the box as well. An
    // opaque background keeps its box: it is painted.
    let mut bound = *r;
    if flags & DT_SINGLELINE != 0 && !opaque && m.height > h {
        let line = m.height.ceil() as i32;
        let extra = line - (r.bottom - r.top);
        let up = if flags & DT_VCENTER != 0 {
            extra / 2
        } else if flags & DT_BOTTOM != 0 {
            extra
        } else {
            0
        };
        bound.top -= up;
        bound.bottom = bound.top + line;
        unsafe { layout.SetMaxHeight(line as f32) }.ok()?;
    }
    let r = &bound;
    let c = unsafe { GetTextColor(dc) }.0;
    let rgb = |c: u32| D2D1_COLOR_F {
        r: (c & 0xFF) as f32 / 255.0,
        g: ((c >> 8) & 0xFF) as f32 / 255.0,
        b: ((c >> 16) & 0xFF) as f32 / 255.0,
        a: 1.0,
    };
    let bk = unsafe { GetBkColor(dc) }.0;
    unsafe {
        let keep = if keep_alpha { KeepAlpha::new(dc, r) } else { None };
        k.rt.BindDC(dc, r).ok()?;
        k.rt.BeginDraw();
        if opaque {
            k.rt.Clear(Some(&rgb(bk)));
        }
        let brush = k.rt.CreateSolidColorBrush(&rgb(c), None);
        let options = if flags & DT_NOCLIP != 0 { D2D1_DRAW_TEXT_OPTIONS_NONE } else { D2D1_DRAW_TEXT_OPTIONS_CLIP };
        if let Ok(brush) = &brush {
            k.rt.DrawTextLayout(windows_numerics::Vector2 { X: 0.0, Y: 0.0 }, &layout, brush, options);
        }
        let drawn = k.rt.EndDraw(None, None);
        if let Some(k) = keep {
            k.restore();
        }
        // a lost target is made again on the next call
        if drawn.is_err() || brush.is_err() {
            return None;
        }
    }
    Some(height)
}

/// GDI never writes the alpha byte of a 32-bit bitmap, and the layered windows count on that: they tell their drawing from
/// the background by it. Direct2D writes it, so it is put back as it was in the box drawn.
struct KeepAlpha {
    bits: *mut u8,
    stride: usize,
    rows: std::ops::Range<usize>,
    cols: std::ops::Range<usize>,
    saved: Vec<u8>,
}

impl KeepAlpha {
    unsafe fn new(dc: HDC, r: &RECT) -> Option<Self> {
        unsafe {
            let bmp = GetCurrentObject(dc, OBJ_BITMAP);
            let mut ds = DIBSECTION::default();
            let got = GetObjectW(bmp, size_of::<DIBSECTION>() as i32, Some(&mut ds as *mut _ as _));
            if got != size_of::<DIBSECTION>() as i32 {
                return None;
            }
            if ds.dsBm.bmBitsPixel != 32 || ds.dsBm.bmBits.is_null() {
                return None;
            }
            let mut pt = [POINT { x: r.left, y: r.top }, POINT { x: r.right, y: r.bottom }];
            let _ = LPtoDP(dc, &mut pt);
            let (w, h) = (ds.dsBm.bmWidth.max(0), ds.dsBm.bmHeight.max(0));
            let x = pt[0].x.min(pt[1].x).clamp(0, w) as usize..pt[0].x.max(pt[1].x).clamp(0, w) as usize;
            let y = pt[0].y.min(pt[1].y).clamp(0, h) as usize..pt[0].y.max(pt[1].y).clamp(0, h) as usize;
            if x.is_empty() || y.is_empty() {
                return None;
            }
            let (bits, stride) = (ds.dsBm.bmBits as *mut u8, ds.dsBm.bmWidthBytes as usize);
            // which way the rows run: GetObject reports a top-down DIB's height as positive too, so a pixel is set to see
            // where it lands, and both candidates are put back byte for byte
            let (px, py) = (pt[0].x, pt[0].y);
            if px < 0 || py < 0 || px >= w || py >= h {
                return None;
            }
            let at = |row: usize| bits.add(row * stride + px as usize * 4) as *mut u32;
            let (down, up) = (at(py as usize), at((h - 1 - py) as usize));
            let _ = GdiFlush();
            let (was_down, was_up) = (down.read_unaligned(), up.read_unaligned());
            let probe = (was_down & 0x00FF_FFFF) ^ 0x00A5_5A3C;
            // COLORREF is 0x00BBGGRR, the pixel 0xAARRGGBB
            let colorref = ((probe & 0xFF) << 16) | (probe & 0xFF00) | ((probe >> 16) & 0xFF);
            let _ = SetPixelV(dc, r.left, r.top, COLORREF(colorref));
            let _ = GdiFlush();
            let top_down = down.read_unaligned() & 0x00FF_FFFF == probe;
            let bottom_up = !top_down && up.read_unaligned() & 0x00FF_FFFF == probe;
            down.write_unaligned(was_down);
            up.write_unaligned(was_up);
            let rows = if top_down {
                y
            } else if bottom_up {
                h as usize - y.end..h as usize - y.start
            } else {
                return None;
            };
            let mut k = Self { bits, stride, rows, cols: x, saved: Vec::new() };
            k.saved = k.alphas().map(|p| *p).collect();
            Some(k)
        }
    }

    fn alphas(&mut self) -> impl Iterator<Item = &mut u8> {
        let (bits, stride, cols) = (self.bits, self.stride, self.cols.clone());
        self.rows
            .clone()
            .flat_map(move |y| cols.clone().map(move |x| unsafe { &mut *bits.add(y * stride + x * 4 + 3) }))
    }

    fn restore(mut self) {
        let _ = unsafe { GdiFlush() };
        let saved = std::mem::take(&mut self.saved);
        self.alphas().zip(saved).for_each(|(p, a)| *p = a);
    }
}

/// GDI's RoundRect, with smooth edges: GDI's is drawn on whole pixels and its corners come out as steps. Filled with the
/// brush selected into the DC and outlined with its pen, as RoundRect is; a brush or pen it does not know (a pattern, a
/// dashed or geometric pen) is left to GDI.
///
/// # Safety
/// As RoundRect: `dc` a valid DC.
pub unsafe fn round_rect(dc: *mut c_void, l: i32, t: i32, r: i32, b: i32, ew: i32, eh: i32) -> i32 {
    let gdi = || unsafe { windows_sys::Win32::Graphics::Gdi::RoundRect(dc, l, t, r, b, ew, eh) };
    if dc.is_null() || r <= l || b <= t {
        return gdi();
    }
    let Some((fill, pen)) = (unsafe { brush_and_pen(HDC(dc)) }) else { return gdi() };
    if let (Some(c), None) = (fill, pen)
        && ew == eh
        && unsafe { round_box(dc, l, t, r, b, ew, c) }
    {
        return 1;
    }
    let done = KIT.with_borrow_mut(|k| {
        let Ok(k) = k.get_or_insert_with(kit) else { return false };
        unsafe {
            shape(
                k,
                HDC(dc),
                RECT { left: l, top: t, right: r, bottom: b },
                ew as f32 / 2.0,
                eh as f32 / 2.0,
                fill,
                pen,
            )
        }
    });
    if done { 1 } else { gdi() }
}

/// A filled box with round corners of diameter `d`: the corners come from a picture kept by size and colour, the rest is
/// plain filling. Opening Direct2D or GDI+ for each box costs tens of times more, and a window draws dozens at every step of
/// a movement. False: nothing drawn (a box smaller than its corners, or no memory).
///
/// # Safety
/// `dc` a valid DC.
pub unsafe fn round_box(dc: *mut c_void, l: i32, t: i32, r: i32, b: i32, d: i32, color: u32) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, AlphaBlend, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
        CreateDIBSection, CreateSolidBrush, DeleteDC, DeleteObject, FillRect, SelectObject,
    };
    thread_local! { static CORNERS: RefCell<HashMap<(i32, u32), isize>> = RefCell::default(); }
    let side = (d + 1) / 2; // of one corner, whole pixels
    if !(1..=64).contains(&side) || r - l < 2 * side || b - t < 2 * side {
        return false;
    }
    unsafe {
        let src = CreateCompatibleDC(dc);
        if src.is_null() {
            return false;
        }
        let bmp = CORNERS.with_borrow_mut(|m| {
            if let Some(&b) = m.get(&(d, color)) {
                return b;
            }
            // colours in movement make new ones at each step
            if m.len() > 200 {
                for (_, b) in m.drain() {
                    DeleteObject(b as _);
                }
            }
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 2 * side,
                biHeight: -2 * side,
                biPlanes: 1,
                biBitCount: 32,
                ..std::mem::zeroed()
            };
            let mut bits = std::ptr::null_mut();
            let b = CreateDIBSection(src, &bi, 0, &mut bits, std::ptr::null_mut(), 0);
            if b.is_null() || bits.is_null() {
                return 0;
            }
            let px = std::slice::from_raw_parts_mut(bits as *mut u32, (4 * side * side) as usize);
            let rad = d as f32 / 2.0;
            for y in 0..side {
                for x in 0..side {
                    // how much of the pixel lies inside the circle, by 8 x 8 points
                    let hit = (0..64)
                        .filter(|i| {
                            let (dx, dy) = (
                                rad - x as f32 - ((i % 8) as f32 + 0.5) / 8.0,
                                rad - y as f32 - ((i / 8) as f32 + 0.5) / 8.0,
                            );
                            dx <= 0.0 || dy <= 0.0 || dx * dx + dy * dy <= rad * rad
                        })
                        .count() as u32;
                    let a = (hit * 255 + 32) / 64;
                    let ch = |v: u32| ((v & 255) * a + 127) / 255;
                    let v = a << 24 | ch(color) << 16 | ch(color >> 8) << 8 | ch(color >> 16);
                    let (mx, my) = (2 * side - 1 - x, 2 * side - 1 - y);
                    for (x, y) in [(x, y), (mx, y), (x, my), (mx, my)] {
                        px[(y * 2 * side + x) as usize] = v;
                    }
                }
            }
            m.insert((d, color), b as isize);
            b as isize
        });
        if bmp == 0 {
            DeleteDC(src);
            return false;
        }
        let keep = KeepAlpha::new(HDC(dc), &RECT { left: l, top: t, right: r, bottom: b });
        let brush = CreateSolidBrush(color);
        for (l, t, r, b) in
            [(l + side, t, r - side, t + side), (l, t + side, r, b - side), (l + side, b - side, r - side, b)]
        {
            FillRect(dc, &windows_sys::Win32::Foundation::RECT { left: l, top: t, right: r, bottom: b }, brush);
        }
        DeleteObject(brush as _);
        let old = SelectObject(src, bmp as _);
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        for (x, y, sx, sy) in
            [(l, t, 0, 0), (r - side, t, side, 0), (l, b - side, 0, side), (r - side, b - side, side, side)]
        {
            AlphaBlend(dc, x, y, side, side, src, sx, sy, side, side, blend);
        }
        if let Some(k) = keep {
            k.restore();
        }
        SelectObject(src, old);
        DeleteDC(src);
        true
    }
}

/// The DC's brush colour (None: hollow) and pen (None: no outline), or None when GDI must draw.
unsafe fn brush_and_pen(dc: HDC) -> Option<(Option<u32>, Option<(u32, f32)>)> {
    unsafe {
        let brush = GetCurrentObject(dc, OBJ_BRUSH);
        let fill = if brush == GetStockObject(DC_BRUSH) {
            Some(GetDCBrushColor(dc).0)
        } else {
            let mut lb = LOGBRUSH::default();
            if GetObjectW(brush, size_of::<LOGBRUSH>() as i32, Some(&mut lb as *mut _ as _)) == 0 {
                return None;
            }
            match lb.lbStyle {
                BS_SOLID => Some(lb.lbColor.0),
                BS_NULL => None,
                _ => return None,
            }
        };
        let pen = GetCurrentObject(dc, OBJ_PEN);
        let line = if pen == GetStockObject(DC_PEN) {
            Some((GetDCPenColor(dc).0, 1.0))
        } else {
            let mut lp = LOGPEN::default();
            if GetObjectW(pen, size_of::<LOGPEN>() as i32, Some(&mut lp as *mut _ as _)) == 0 {
                return None;
            } // an extended pen
            match PEN_STYLE(lp.lopnStyle as i32) {
                PS_NULL => None,
                PS_SOLID | PS_INSIDEFRAME => Some((lp.lopnColor.0, lp.lopnWidth.x.max(1) as f32)),
                _ => return None,
            }
        };
        Some((fill, line))
    }
}

unsafe fn shape(k: &mut Kit, dc: HDC, r: RECT, rx: f32, ry: f32, fill: Option<u32>, pen: Option<(u32, f32)>) -> bool {
    let rgb = |c: u32| D2D1_COLOR_F {
        r: (c & 0xFF) as f32 / 255.0,
        g: ((c >> 8) & 0xFF) as f32 / 255.0,
        b: ((c >> 16) & 0xFF) as f32 / 255.0,
        a: 1.0,
    };
    let (w, h) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    // the outline lies inside the box, as GDI's does: half a pen in from every side
    let half = pen.map_or(0.0, |p| p.1 / 2.0);
    let round = |inset: f32| D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F { left: inset, top: inset, right: w - inset, bottom: h - inset },
        radiusX: (rx - inset).max(0.0),
        radiusY: (ry - inset).max(0.0),
    };
    unsafe {
        let keep = KeepAlpha::new(dc, &r);
        if k.rt.BindDC(dc, &r).is_err() {
            return false;
        }
        k.rt.BeginDraw();
        k.rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        let mut ok = true;
        if let Some(c) = fill {
            match k.rt.CreateSolidColorBrush(&rgb(c), None) {
                Ok(b) => k.rt.FillRoundedRectangle(&round(if pen.is_some() { half } else { 0.0 }), &b),
                Err(_) => ok = false,
            }
        }
        if let Some((c, width)) = pen {
            match k.rt.CreateSolidColorBrush(&rgb(c), None) {
                Ok(b) => k.rt.DrawRoundedRectangle(&round(half), &b, width, None),
                Err(_) => ok = false,
            }
        }
        let drawn = k.rt.EndDraw(None, None).is_ok();
        if let Some(k) = keep {
            k.restore();
        }
        drawn && ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_are_hidden_like_gdi() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<_>>();
        assert_eq!(shown(&w("&Arquivo && mais"), 0), w("Arquivo & mais"));
        assert_eq!(shown(&w("a&"), 0), w("a"));
        assert_eq!(shown(&w("&Arquivo"), DT_NOPREFIX), w("&Arquivo"));
    }

    #[test]
    fn a_text_that_fits_is_kept_once_for_every_width() {
        use windows_sys::Win32::{Foundation::RECT, Graphics::Gdi::*};
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            SetBkMode(dc, 1);
            let made = |text: &str, flags: u32| {
                let t: Vec<u16> = text.encode_utf16().collect();
                let before = LAYERS.with_borrow(|l| l.made.len());
                for w in 200..260 {
                    draw_text_kept(
                        dc,
                        &t,
                        &RECT { left: 0, top: 0, right: w, bottom: 40 },
                        DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | flags,
                    );
                }
                LAYERS.with_borrow(|l| l.made.len()) - before
            };
            assert_eq!(made("curto", 0), 1);
            assert_eq!(made("curto", DT_RIGHT), 1);
            DeleteDC(dc);
        }
    }

    #[test]
    fn a_kept_box_looks_like_a_fresh_one() {
        use windows_sys::Win32::Graphics::Gdi::*;
        let (w, h) = (60, 40);
        let draw = |d: i32, kept: bool| unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..std::mem::zeroed()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            let ob = SelectObject(dc, bmp);
            std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize).fill(0x7720_2830);
            if kept {
                assert!(round_box(dc, 3, 4, 50, 34, d, 0x0020_80F0));
            } else {
                let r = RECT { left: 3, top: 4, right: 50, bottom: 34 };
                assert!(shape(
                    &mut kit().unwrap(),
                    HDC(dc),
                    r,
                    d as f32 / 2.0,
                    d as f32 / 2.0,
                    Some(0x0020_80F0),
                    None
                ));
            }
            let _ = GdiFlush();
            let px = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize).to_vec();
            SelectObject(dc, ob);
            DeleteObject(bmp);
            DeleteDC(dc);
            px
        };
        // one pixel of a corner may differ by a few shades: Direct2D samples the edge its own way
        for d in [8, 12, 15, 16, 24, 30] {
            let off = draw(d, true).iter().zip(&draw(d, false)).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(off <= 48, "diameter {d}: {off} levels off");
        }
    }

    #[test]
    fn a_kept_text_looks_like_a_fresh_one() {
        use windows_sys::Win32::{Foundation::RECT, Graphics::Gdi::*};
        let (w, h) = (200, 30);
        let flags = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
        let draw = |text: &str, align: u32, color: u32, kept: bool| unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..std::mem::zeroed()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            SelectObject(dc, bmp);
            let all = RECT { left: 0, top: 0, right: w, bottom: h };
            let b = CreateSolidBrush(0x0030_2820);
            FillRect(dc, &all, b);
            DeleteObject(b);
            let face: Vec<u16> = "Segoe UI".encode_utf16().chain([0]).collect();
            let font = CreateFontW(-14, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
            let of = SelectObject(dc, font);
            SetBkMode(dc, 1);
            SetTextColor(dc, color);
            let t: Vec<u16> = text.encode_utf16().collect();
            let mut r = RECT { left: 10, top: 2, right: 150, bottom: 28 };
            if kept {
                draw_text_kept(dc, &t, &r, flags | align); // makes the picture
                FillRect(dc, &all, CreateSolidBrush(0x0030_2820));
                draw_text_kept(dc, &t, &r, flags | align); // uses it
            } else {
                draw_text(dc, t.as_ptr(), t.len() as i32, &mut r, flags | align);
            }
            GdiFlush();
            let px: Vec<u32> = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize)
                .iter()
                .map(|p| p & 0xFF_FFFF)
                .collect();
            SelectObject(dc, of);
            DeleteObject(font);
            DeleteDC(dc);
            DeleteObject(bmp);
            px
        };
        for (text, align, color) in [
            ("Relatório gq.pdf", 0, 0xF0F0F0),
            ("um nome bem comprido que nao cabe na coluna", 0, 0xF0F0F0),
            ("12,4 MB", DT_RIGHT, 0x80A0FF),
            ("M", DT_CENTER, 0x101010),
        ] {
            let (a, b) = (draw(text, align, color, false), draw(text, align, color, true));
            assert!(a.iter().any(|&p| p != a[0]), "{text}: nothing drawn");
            let worst = a
                .iter()
                .zip(&b)
                .flat_map(|(x, y)| [0, 8, 16].map(|s| ((x >> s & 255) as i32 - (y >> s & 255) as i32).abs()))
                .max()
                .unwrap();
            assert!(worst <= 3, "{text}: off by {worst}");
        }
    }

    #[test]
    fn a_short_box_does_not_cut_the_descenders() {
        use windows_sys::Win32::Graphics::Gdi::*;
        // the same text in a 14 px row and in a 28 px one around the same centre: it must come out the same, not cut
        let draw = |top: i32, bottom: i32, text: &str| unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let (w, h) = (160, 48);
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..std::mem::zeroed()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            SelectObject(dc, bmp);
            let face: Vec<u16> = "Segoe UI".encode_utf16().chain([0]).collect();
            let font = CreateFontW(-11, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
            SelectObject(dc, font);
            SetTextColor(dc, 0x00FF_FFFF);
            SetBkMode(dc, TRANSPARENT as i32);
            let t: Vec<u16> = text.encode_utf16().collect();
            let mut r = windows_sys::Win32::Foundation::RECT { left: 4, top, right: 156, bottom };
            draw_text(dc, t.as_ptr(), t.len() as i32, &mut r, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
            let out = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize)
                .iter()
                .map(|p| p & 0xFF_FFFF)
                .collect::<Vec<_>>();
            DeleteObject(font);
            DeleteObject(bmp);
            DeleteDC(dc);
            out
        };
        for text in ["Desligado", "ÉÇgjpqy"] {
            assert!(draw(17, 31, text) == draw(10, 38, text), "{text}: the 14 px row cut it");
        }
    }
}
