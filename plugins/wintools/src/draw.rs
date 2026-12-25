//! Hand-painted surfaces (the notification card and centre, notepad's tab strip and status bar): GDI through a back buffer.
use crate::gui::*;
use std::{cell::RefCell, collections::HashMap, ptr::null_mut, rc::Rc};
use windows_sys::Win32::Graphics::Gdi::*;
use winrust_common::style::pal;

pub struct Font(pub HFONT);

impl Font {
    /// `size` in logical pixels.
    pub fn new(face: &str, size: i32, weight: i32) -> Self {
        let height = -px(size);
        Font(unsafe {
            CreateFontW(
                height,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                w(face).as_ptr(),
            )
        })
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        unsafe { DeleteObject(self.0) };
    }
}

/// One font per face, size and weight, kept: a window draws dozens of texts at every step of a movement.
fn kept(face: &'static str, size: i32, weight: i32) -> Rc<Font> {
    type Key = (&'static str, i32, i32);
    thread_local!(static MADE: RefCell<HashMap<Key, Rc<Font>>> = RefCell::default());
    MADE.with_borrow_mut(|m| {
        m.entry((face, size, weight)).or_insert_with(|| Rc::new(Font::new(face, size, weight))).clone()
    })
}

/// The interface font of the current style; `size` in logical pixels.
pub fn ui(size: i32, weight: i32) -> Rc<Font> {
    kept(winrust_common::style::ui_face(), size, weight)
}

pub fn mono(size: i32, weight: i32) -> Rc<Font> {
    kept("Consolas", size, weight)
}

pub const ONE: u32 = DT_SINGLELINE | DT_VCENTER;

pub fn fill(dc: HDC, r: &RECT, colour: u32) {
    unsafe {
        let b = CreateSolidBrush(colour);
        FillRect(dc, r, b);
        DeleteObject(b);
    }
}

/// A rounded rectangle; `radius` is the corner's diameter, as RoundRect takes it.
pub fn round(dc: HDC, r: &RECT, radius: i32, back: u32, border: Option<u32>) {
    unsafe {
        // without an edge there is a way that does not open Direct2D for each box
        if border.is_none_or(|c| c == back)
            && winrust_common::text::round_box(dc, r.left, r.top, r.right, r.bottom, radius, back)
        {
            return;
        }
        let (pen, brush) = (CreatePen(PS_SOLID, 1, border.unwrap_or(back)), CreateSolidBrush(back));
        let (op, ob) = (SelectObject(dc, pen), SelectObject(dc, brush));
        winrust_common::text::round_rect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
        SelectObject(dc, op);
        SelectObject(dc, ob);
        DeleteObject(pen);
        DeleteObject(brush);
    }
}

pub fn text(dc: HDC, s: &str, mut r: RECT, colour: u32, f: &Font, format: u32) {
    unsafe {
        let old = SelectObject(dc, f.0);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, colour);
        winrust_common::text::draw_text(dc, w(s).as_ptr(), -1, &mut r, format | DT_NOPREFIX);
        SelectObject(dc, old);
    }
}

/// The height `s` takes when wrapped to `width`.
pub fn height(dc: HDC, s: &str, width: i32, f: &Font, format: u32) -> i32 {
    let mut r = RECT { left: 0, top: 0, right: width, bottom: 0 };
    unsafe {
        let old = SelectObject(dc, f.0);
        winrust_common::text::draw_text(dc, w(s).as_ptr(), -1, &mut r, format | DT_CALCRECT | DT_NOPREFIX);
        SelectObject(dc, old);
    }
    r.bottom
}

pub fn width(dc: HDC, s: &str, f: &Font) -> i32 {
    let u: Vec<u16> = s.encode_utf16().collect();
    let mut size = SIZE { cx: 0, cy: 0 };
    unsafe {
        let old = SelectObject(dc, f.0);
        GetTextExtentPoint32W(dc, u.as_ptr(), u.len() as i32, &mut size);
        SelectObject(dc, old);
    }
    size.cx
}

/// One icon-font glyph of `size` logical pixels, centred in `r`.
pub fn glyph(dc: HDC, g: &str, r: RECT, colour: u32, size: i32) {
    text(dc, g, r, colour, &kept(winrust_common::style::icon_face(), size, 400), DT_CENTER | ONE);
}

/// A line of text one pixel under which the next thing starts.
pub fn line(dc: HDC, left: i32, right: i32, y: i32) {
    fill(dc, &RECT { left, right, top: y, bottom: y + 1 }, pal().line);
}

/// A corner of `v` logical pixels as `round` takes it; none on the square styles.
pub fn corner(v: i32) -> i32 {
    if winrust_common::style::style().square() { 0 } else { px(2 * v) }
}

/// A used-of-total bar.
pub fn gauge(dc: HDC, r: RECT, part: f32) {
    let d = (r.bottom - r.top).min(corner(8));
    let used = ((r.right - r.left) as f32 * part.clamp(0.0, 1.0)) as i32;
    round(dc, &r, d, winrust_common::style::tok().track, None);
    if used >= 2 * (d + 1) / 2 {
        round(dc, &RECT { right: r.left + used, ..r }, d, pal().accent, None);
    } else if used > 0 {
        fill(dc, &RECT { right: r.left + used.max(1), ..r }, pal().accent);
    }
}

/// What is drawn on `c`: the style's own ink on the accent, else black or white, whichever reads.
pub fn on(c: u32) -> u32 {
    if c == pal().accent {
        return winrust_common::style::on_accent();
    }
    let (r, g, b) = (c & 255, (c >> 8) & 255, (c >> 16) & 255);
    if r * 299 + g * 587 + b * 114 > 150_000 { 0 } else { 0xFF_FFFF }
}

pub use winrust_common::style::card;

/// WM_PAINT of a whole window through a back buffer; `f` draws in client coordinates.
pub fn paint(h: HWND, f: impl FnOnce(HDC, RECT)) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(h, &mut ps);
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        let mut dirty = ps.rcPaint;
        IntersectRect(&mut dirty, &ps.rcPaint, &r);
        buffered(dc, dirty, |dc, _| f(dc, r));
        EndPaint(h, &ps);
    }
}

/// Draws `r` of `dc` off screen first, so nothing flickers.
pub fn buffered(dc: HDC, r: RECT, f: impl FnOnce(HDC, RECT)) {
    let (cx, cy) = (r.right - r.left, r.bottom - r.top);
    if cx <= 0 || cy <= 0 {
        return;
    }
    unsafe {
        let mem = CreateCompatibleDC(dc);
        let bmp = CreateCompatibleBitmap(dc, cx, cy);
        let old = SelectObject(mem, bmp);
        SetViewportOrgEx(mem, -r.left, -r.top, null_mut());
        f(mem, r);
        SetViewportOrgEx(mem, 0, 0, null_mut());
        BitBlt(dc, r.left, r.top, cx, cy, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
    }
}

pub fn point(lp: LPARAM) -> (i32, i32) {
    ((lp & 0xffff) as i16 as i32, ((lp >> 16) & 0xffff) as i16 as i32)
}

pub fn inside(r: &RECT, (x, y): (i32, i32)) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// Asks for WM_MOUSELEAVE once the pointer leaves `h`.
pub fn track_leave(h: HWND) {
    let mut t = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: h,
        dwHoverTime: 0,
    };
    unsafe { TrackMouseEvent(&mut t) };
}

pub fn hand() {
    unsafe { SetCursor(LoadCursorW(null_mut(), IDC_HAND)) };
}
