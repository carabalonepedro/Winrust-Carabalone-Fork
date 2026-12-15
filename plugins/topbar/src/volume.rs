//! What answers the wheel over the bar and the volume keys: a small card over the speaker with the level, its bar and the
//! speaker's waves. Going up the new number comes from below, going down from above; at 0 and 100 the card nudges aside.
use super::*;

const W: i32 = 266;
const H: i32 = 50;
const FRAME: usize = 1;
const HIDE: usize = 2;
const STAY_MS: u32 = 1200; // after the last change

#[derive(Clone, Copy)]
struct Show {
    t0: u64, // opening (or closing) since
    closing: bool,
    from: f32, // how open it was then, 0..1
    at: (i32, i32),
    now: i32,         // the number shown
    was: (i32, u64),  // the one it replaced, and when
    bump: (u64, i32), // the limit was hit at, towards
}

thread_local! {
    static WND: Cell<HWND> = const { Cell::new(null_mut()) };
    static ST: Cell<Show> = const { Cell::new(Show { t0: 0, closing: true, from: 0.0, at: (0, 0), now: -1, was: (-1, 0), bump: (0, 0) }) };
    static LEVEL: Cell<motion::Slide> = const { Cell::new(motion::Slide::NEW) };
}

fn open_at(s: &Show) -> f32 {
    if s.closing {
        s.from * (1.0 - motion::leave(motion::progress(s.t0, 0.0, motion::OUT)))
    } else {
        s.from + (1.0 - s.from) * motion::enter(motion::progress(s.t0, 0.0, motion::MEDIUM))
    }
}

/// Where the card is pushed aside at `t` 0..1 of a bump: out and back.
fn bump(t: f32) -> f32 {
    if t <= 0.0 || t >= 1.0 {
        0.0
    } else if t < 0.5 {
        motion::blade(t * 2.0)
    } else {
        1.0 - motion::blade(t * 2.0 - 1.0)
    }
}

/// Shows the level now in `VOL`, centred on `cx`; `up` is the way the person turned the wheel.
pub(crate) unsafe fn show(cx: i32, up: Option<bool>) {
    let (v, _) = VOL.get();
    if v < 0 {
        return;
    }
    if WND.get().is_null() {
        let (class, hi) = (wide("topbar_volume"), GetModuleHandleW(null()));
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: hi,
            lpszClassName: class.as_ptr(),
            ..zeroed()
        });
        WND.set(CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            class.as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            hi,
            null(),
        ));
    }
    let h = WND.get();
    if h.is_null() {
        return;
    }
    let (mut s, now) = (ST.get(), motion::now());
    let hidden = IsWindowVisible(h) == 0;
    if hidden || s.closing {
        s.from = if hidden { 0.0 } else { open_at(&s) };
        s.closing = false;
        s.t0 = now;
    }
    if hidden {
        s.now = v;
        s.was = (-1, 0);
        LEVEL.set(motion::Slide::NEW);
    }
    if s.now != v {
        s.was = (s.now, now);
        s.now = v;
    } else if up == Some(true) && v >= 100 {
        s.bump = (now, 1);
    } else if up == Some(false) && v <= 0 {
        s.bump = (now, -1);
    }
    let (w, ht) = (sc(W), sc(H));
    s.at = if vert() {
        (side_x(w), (cx - ht / 2).min(GetSystemMetrics(SM_CYSCREEN) - ht - sc(8)).max(sc(8)))
    } else {
        ((cx - w / 2).min(GetSystemMetrics(SM_CXSCREEN) - w - sc(8)).max(sc(8)), pop_y(ht))
    };
    ST.set(s);
    if hidden {
        SetLayeredWindowAttributes(h, 0, 0, LWA_ALPHA);
        winrust_common::round_corners(h, w, ht, rr(20), false);
        SetWindowPos(h, HWND_TOPMOST, s.at.0, s.at.1 + sc(12), w, ht, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    InvalidateRect(h, null(), 0);
    motion::frame(h, FRAME);
    SetTimer(h, HIDE, STAY_MS, None);
}

/// Puts the window where the moment has it; true while something moves.
unsafe fn place(h: HWND) -> bool {
    let s = ST.get();
    let e = open_at(&s);
    if s.closing && e <= 0.001 {
        ShowWindow(h, SW_HIDE);
        return false;
    }
    let t = if s.bump.0 == 0 { 1.0 } else { motion::progress(s.bump.0, 0.0, motion::RELEASE) };
    let dx = (bump(t) * sc(4) as f32) as i32 * s.bump.1;
    let rise = ((1.0 - e) * sc(12) as f32) as i32;
    SetLayeredWindowAttributes(h, 0, (e * 255.0) as u8, LWA_ALPHA);
    SetWindowPos(
        h,
        null_mut(),
        s.at.0 + dx,
        s.at.1 + if at_top() { -rise } else { rise },
        0,
        0,
        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
    t < 1.0 || s.closing || e < 1.0
}

/// The speaker with its three waves, each lit on its own: from 1 %, 34 % and 67 %. Muted: no waves and a stroke across.
pub(crate) unsafe fn speaker(
    dc: HDC,
    cx: i32,
    cy: i32,
    size: i32,
    vol: i32,
    muted: bool,
    ink: u32,
    off: u32,
    key: i32,
) {
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let u = size as f32 / 20.0; // drawn on a 20 x 20 grid
    let (x, y) = (cx as f32 - 10.0 * u, cy as f32 - 10.0 * u);
    let pen = |c: u32| {
        let mut p: *mut GpPen = null_mut();
        GdipCreatePen1(usage::argb(c), 1.5 * u, UnitPixel, &mut p);
        GdipSetPenStartCap(p, LineCapRound);
        GdipSetPenEndCap(p, LineCapRound);
        p
    };
    let body = pen(ink);
    let pts = [(2.5, 7.6), (5.2, 7.6), (9.0, 4.2), (9.0, 15.8), (5.2, 12.4), (2.5, 12.4), (2.5, 7.6)];
    for w in pts.windows(2) {
        GdipDrawLine(g, body, x + w[0].0 * u, y + w[0].1 * u, x + w[1].0 * u, y + w[1].1 * u);
    }
    for (i, (from, rad)) in [(1, 3.0f32), (34, 5.8), (67, 8.6)].into_iter().enumerate() {
        let l = motion::level(key + i as i32, !muted && vol >= from);
        if muted {
            continue;
        }
        let p = pen(mix(off, ink, l));
        GdipDrawArc(g, p, x + (9.0 - rad) * u, y + (10.0 - rad) * u, rad * 2.0 * u, rad * 2.0 * u, -40.0, 80.0);
        GdipDeletePen(p);
    }
    if muted {
        GdipDrawLine(g, body, x + 12.0 * u, y + 7.6 * u, x + 16.8 * u, y + 12.4 * u);
        GdipDrawLine(g, body, x + 16.8 * u, y + 7.6 * u, x + 12.0 * u, y + 12.4 * u);
    }
    GdipDeletePen(body);
    GdipDeleteGraphics(g);
}

unsafe fn paint(h: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let wdc = BeginPaint(h, &mut ps);
    let mut cr: RECT = zeroed();
    GetClientRect(h, &mut cr);
    let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cr.right, cr.bottom));
    let old = SelectObject(dc, bmp);
    let of = SelectObject(dc, fnt(15, 600, false));
    SetBkMode(dc, TRANSPARENT as i32);
    motion::BUSY.set(false);
    let (p, t, s) = (pal(), tok(), ST.get());
    let (v, muted) = VOL.get();
    fill(dc, cr, mix(t.menu, p.text, 0.14), sc(20));
    fill(dc, RECT { left: 1, top: 1, right: cr.right - 1, bottom: cr.bottom - 1 }, t.menu, sc(20));
    speaker(dc, sc(25), cr.bottom / 2, sc(20), v, muted, p.text, mix(t.menu, p.text, 0.28), 710_000);
    // the bar
    let mut l = LEVEL.get();
    let f = l.to(v.max(0) as f32 / 100.0, motion::QUICK);
    LEVEL.set(l);
    let (x0, x1, my) = (sc(47), sc(205), cr.bottom / 2);
    let bar = |r: i32| RECT { left: x0, top: my - sc(4), right: r, bottom: my + sc(4) };
    fill(dc, bar(x1), t.track, sc(8));
    let x = x0 + ((x1 - x0) as f32 * f) as i32;
    if x - x0 > sc(2) {
        fill(dc, bar(x), if muted { p.dim } else { p.accent }, sc(8));
    }
    // the number: the old one leaves the way the new one pushes it
    let e = motion::progress(s.was.1, 0.0, motion::QUICK);
    let up = s.now > s.was.0;
    let num = |n: i32, dy: f32, a: f32| {
        let d = (dy * sc(12) as f32) as i32;
        text(
            dc,
            &n.to_string(),
            RECT { left: sc(212), top: d, right: cr.right - sc(16), bottom: cr.bottom + d },
            mix(t.menu, p.text, a),
            DT_RIGHT,
        );
    };
    let out = motion::progress(s.was.1, 0.0, motion::TOUCH);
    if s.was.1 != 0 && e < 1.0 {
        motion::BUSY.set(true);
        let (i, o) = (motion::enter(e), motion::leave(out));
        let way = if up { 1.0 } else { -1.0 };
        if out < 1.0 {
            num(s.was.0, -way * o, 1.0 - o);
        }
        num(s.now, way * (1.0 - i), i);
    } else {
        num(s.now, 0.0, 1.0);
    }
    BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
    SelectObject(dc, of);
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    if motion::BUSY.get() {
        motion::frame(h, FRAME);
    }
    EndPaint(h, &ps);
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => paint(h),
        WM_ERASEBKGND => return 1,
        WM_TIMER if wp == FRAME => {
            if place(h) {
                motion::frame(h, FRAME);
            }
            InvalidateRect(h, null(), 0);
        }
        WM_TIMER if wp == HIDE => {
            KillTimer(h, HIDE);
            let mut s = ST.get();
            s.from = open_at(&s);
            s.closing = true;
            s.t0 = motion::now();
            ST.set(s);
            motion::frame(h, FRAME);
        }
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    0
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_bump_ends_where_it_began() {
        assert_eq!((super::bump(0.0), super::bump(0.5), super::bump(1.0)), (0.0, 1.0, 0.0));
        assert!(super::bump(0.25) > 0.0 && super::bump(0.75) < 1.0);
    }
}
