//! topbar: window cards with live DWM previews: the Alt+Tab grid and the previews above an app button (#92).
//! (split out of main.rs; shares its items through `super::*`)
use super::*;
use windows_sys::Win32::{
    Foundation::SIZE,
    Graphics::Dwm::{
        DWM_THUMBNAIL_PROPERTIES, DWM_TNP_RECTDESTINATION, DWM_TNP_RECTSOURCE, DWM_TNP_SOURCECLIENTAREAONLY,
        DWM_TNP_VISIBLE, DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail,
        DwmUpdateThumbnailProperties,
    },
};

/// Card size and spacing before scaling (sc()).
pub(crate) const CARD_W: i32 = 208;
pub(crate) const CARD_H: i32 = 160;
pub(crate) const GAP: i32 = 8;
const PAD: i32 = 8; // inside a card
const TITLE: i32 = 24; // the icon and the name; the picture starts PAD below

/// `n` cards of `cw` x `ch` in rows that fit `aw` x `ah`: the rows are balanced, a short last row is centered, and the
/// cards shrink (down to a third) when there are too many. Returns the card rects from (0,0) and the total width / height.
pub(crate) fn grid(n: usize, aw: i32, ah: i32, cw: i32, ch: i32, gap: i32) -> (Vec<RECT>, i32, i32) {
    if n == 0 {
        return (vec![], 0, 0);
    }
    let mut s = 1.0f32;
    let (w, h, rows, cols) = loop {
        let (w, h) = ((cw as f32 * s) as i32, (ch as f32 * s) as i32);
        let fit = ((aw + gap) / (w + gap)).max(1) as usize;
        let rows = n.div_ceil(fit);
        if rows as i32 * (h + gap) - gap <= ah || s < 0.35 {
            break (w, h, rows, n.div_ceil(rows));
        }
        s *= 0.9;
    };
    let (tw, th) = (cols as i32 * (w + gap) - gap, rows as i32 * (h + gap) - gap);
    let mut out = Vec::with_capacity(n);
    for r in 0..rows {
        let count = cols.min(n - r * cols);
        let x0 = (tw - (count as i32 * (w + gap) - gap)) / 2;
        for c in 0..count {
            let (x, y) = (x0 + c as i32 * (w + gap), r as i32 * (h + gap));
            out.push(RECT { left: x, top: y, right: x + w, bottom: y + h });
        }
    }
    (out, tw, th)
}

/// The little × in a card's top right corner.
pub(crate) fn close_rect(r: &RECT) -> RECT {
    let (s, p) = (sc(TITLE), sc(PAD));
    RECT { left: r.right - p - s, top: r.top + p, right: r.right - p, bottom: r.top + p + s }
}

/// Where the preview goes inside a card: under the title row.
fn preview_area(r: &RECT) -> RECT {
    let p = sc(PAD);
    RECT { left: r.left + p, top: r.top + 2 * p + sc(TITLE), right: r.right - p, bottom: r.bottom - p }
}

pub(crate) fn card_at(rects: &[RECT], x: i32, y: i32) -> Option<usize> {
    rects.iter().position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
}

thread_local! {
    // Each popup owns copies of its icons until it is relaid out or closed.
    static CARD_ICONS: RefCell<HashMap<usize, Vec<HICON>>> = RefCell::new(HashMap::new());
}

unsafe fn load_card_icon(w: HWND) -> HICON {
    let exe = exe_of(w);
    // Generic hosts represent many unrelated applications; preserve the window's icon.
    let shell_icon = if let Some(i) = wintools_index(&exe, w) {
        exe_icon(&exe, i, sc(48))
    } else if exe.is_empty() || is_host(&exe) || is_wintools(&exe) {
        null_mut()
    } else {
        let own = relaunch_icon(w, &exe).map_or(null_mut(), |(file, i)| exe_icon(&file, i, sc(48))); // a browser profile's
        if own.is_null() { item_icon(&exe, sc(48)) } else { own }
    };
    if !shell_icon.is_null() {
        return shell_icon;
    }
    let window_icon = icon_of(w);
    if window_icon.is_null() { null_mut() } else { CopyIcon(window_icon) }
}

pub(crate) struct Thumbnail {
    id: isize,
    destination: RECT,
}

fn fit_thumbnail(area: RECT, src: SIZE) -> Option<RECT> {
    let (w, h) = (area.right - area.left, area.bottom - area.top);
    if w <= 0 || h <= 0 || src.cx <= 0 || src.cy <= 0 {
        return None;
    }
    let k = (w as f32 / src.cx as f32).min(h as f32 / src.cy as f32).min(1.0);
    let (dw, dh) = (((src.cx as f32 * k) as i32).max(1), ((src.cy as f32 * k) as i32).max(1));
    let (x, y) = (area.left + (w - dw) / 2, area.top + (h - dh) / 2);
    Some(RECT { left: x, top: y, right: x + dw, bottom: y + dh })
}

/// DWM may draw a live or retained frame over a card. A successful registration alone does not mean a frame exists.
pub(crate) unsafe fn register(host: HWND, wins: &[HWND], rects: &[RECT]) -> Vec<Option<Thumbnail>> {
    let icons = wins.iter().map(|&w| load_card_icon(w)).collect();
    CARD_ICONS.with_borrow_mut(|all| {
        all.insert(host as usize, icons);
    });
    wins.iter()
        .zip(rects)
        .map(|(&w, r)| {
            let mut affinity = WDA_NONE;
            if GetWindowDisplayAffinity(w, &mut affinity) != 0 && affinity != WDA_NONE {
                return None;
            }
            let mut id = 0isize;
            if DwmRegisterThumbnail(host, w, &mut id) != 0 {
                return None;
            }
            let mut src = SIZE { cx: 0, cy: 0 };
            let destination =
                (DwmQueryThumbnailSourceSize(id, &mut src) >= 0).then(|| fit_thumbnail(preview_area(r), src)).flatten();
            let Some(destination) = destination else {
                DwmUnregisterThumbnail(id);
                return None;
            };
            let p = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: destination,
                rcSource: zeroed(),
                opacity: 255,
                fVisible: 1,
                fSourceClientAreaOnly: 0,
            };
            if DwmUpdateThumbnailProperties(id, &p) < 0 {
                DwmUnregisterThumbnail(id);
                None
            } else {
                Some(Thumbnail { id, destination })
            }
        })
        .collect()
}

pub(crate) unsafe fn unregister(host: HWND, ids: &mut Vec<Option<Thumbnail>>) {
    if let Some(icons) = CARD_ICONS.with_borrow_mut(|all| all.remove(&(host as usize))) {
        for icon in icons {
            if !icon.is_null() {
                DestroyIcon(icon);
            }
        }
    }
    ids.drain(..).flatten().for_each(|thumb| {
        DwmUnregisterThumbnail(thumb.id);
    });
}

/// Paints the cards (background, title row with icon and close box, big icon where DWM shows no preview) of `host`.
/// `sel` gets the accent ring; a separately hovered Alt+Tab card also shows its close box.
pub(crate) unsafe fn paint(
    host: HWND,
    wins: &[HWND],
    rects: &[RECT],
    ids: &[Option<Thumbnail>],
    sel: Option<usize>,
    hover: Option<usize>,
) {
    let mut ps: PAINTSTRUCT = zeroed();
    let dc = BeginPaint(host, &mut ps);
    let mut r: RECT = zeroed();
    GetClientRect(host, &mut r);
    let Some(frame) = preview_material::Frame::new(host, dc, r, opt(Opt::PreviewGlass) != 0) else {
        EndPaint(host, &ps);
        return;
    };
    let mem = frame.dc();
    // the panel is the colour of the menus; the window itself rounds the corners
    let own = host == PVWND.get();
    fill(mem, r, pal().line, 0);
    let edge = RECT { left: 1, top: 1, right: r.right - 1, bottom: r.bottom - 1 };
    fill(mem, edge, winrust_common::style::tok().menu, if own { 0 } else { sc(18) });
    let of = SelectObject(mem, fnt(14, 400, false));
    SetBkMode(mem, TRANSPARENT as i32);
    for (k, (&w, c)) in wins.iter().zip(rects).enumerate() {
        let on = sel == Some(k);
        let pointed = hover == Some(k);
        let inner = RECT { left: c.left + sc(2), top: c.top + sc(2), right: c.right - sc(2), bottom: c.bottom - sc(2) };
        if on && !own {
            fill(mem, *c, pal().accent, sc(16)); // the card Alt+Tab would switch to
            fill(mem, inner, pal().active, sc(12));
        } else if on || pointed {
            fill(mem, *c, pal().active, sc(16));
        }
        if on || pointed {
            frame.opaque(*c, sc(16));
        }
        // where the picture goes: the window's own background with a hairline around it
        let a = preview_area(c);
        let rim = RECT { left: a.left - 1, top: a.top - 1, right: a.right + 1, bottom: a.bottom + 1 };
        fill(mem, rim, pal().line, sc(12));
        fill(mem, a, pal().bg, sc(12));
        frame.opaque(rim, sc(12));
        let ic = CARD_ICONS
            .with_borrow(|all| all.get(&(host as usize)).and_then(|icons| icons.get(k)).copied().unwrap_or(null_mut()));
        let ic = if ic.is_null() { LoadIconW(null_mut(), IDI_APPLICATION) } else { ic };
        let x = close_rect(c);
        let (left, shown) = (c.left + sc(PAD), on || pointed);
        draw_icon(mem, left, (x.top + x.bottom - sc(16)) / 2, ic, sc(16), sc(16));
        let mut b = [0u16; 256];
        let n = GetWindowTextW(w, b.as_mut_ptr(), 256).max(0) as usize;
        let end = if shown { x.left - sc(4) } else { x.right };
        text(
            mem,
            &String::from_utf16_lossy(&b[..n]),
            RECT { left: left + sc(24), top: x.top, right: end, bottom: x.bottom },
            pal().text,
            0,
        );
        if shown {
            SelectObject(mem, fnt(11, 400, true));
            text(mem, "\u{E8BB}", x, pal().text, DT_CENTER);
            SelectObject(mem, fnt(14, 400, false));
        }
        // Some windows register a thumbnail without supplying pixels. Paint the large icon anyway,
        // entirely under the destination so a frame, when available, covers it without a second icon showing.
        let a = ids.get(k).and_then(Option::as_ref).map_or_else(|| preview_area(c), |thumb| thumb.destination);
        let s = sc(48).min(a.right - a.left).min(a.bottom - a.top);
        if s > 0 {
            draw_icon(mem, (a.left + a.right - s) / 2, (a.top + a.bottom - s) / 2, ic, s, s);
        }
    }
    SelectObject(mem, of);
    frame.present(dc);
    EndPaint(host, &ps);
}

// ---------- previews above an app button ----------

thread_local! {
    pub(crate) static PVWND: Cell<HWND> = const { Cell::new(null_mut()) };
    static PV: RefCell<(Vec<HWND>, Vec<RECT>, Vec<Option<Thumbnail>>, Option<usize>)> = const { RefCell::new((Vec::new(), Vec::new(), Vec::new(), None)) };
    static PV_BTN: Cell<i32> = const { Cell::new(NONE) };
    static PV_AWAY: Cell<u64> = const { Cell::new(0) };
}

/// Shows the windows of app button `btn` as live previews above it. False when it has no windows (the caller shows the tip).
pub(crate) unsafe fn show_preview(btn: i32, cx: i32) -> bool {
    let wins: Vec<HWND> = BTNS
        .with_borrow(|b| b.get(btn as usize).map(|b| b.wins.clone()).unwrap_or_default())
        .into_iter()
        .filter(|&w| IsWindow(w) != 0)
        .collect();
    let pv = PVWND.get();
    if wins.is_empty() || pv.is_null() || btn <= 0 {
        return false;
    }
    PV_BTN.set(btn);
    PV_AWAY.set(0);
    layout(pv, wins, cx);
    SetTimer(pv, 1, 150, None); // hides it once the pointer has left both the button and the previews
    true
}

/// `--preview thumbs`: the previews over three windows that stand for an app's, to look at the drawing.
pub(crate) unsafe fn picture() {
    let hi = GetModuleHandleW(null());
    let class = wide("topbar_preview");
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(pv_proc), hInstance: hi, lpszClassName: class.as_ptr(), ..zeroed() });
    let window = |class: &[u16], name: &str, style: u32| {
        let name = wide(name);
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            name.as_ptr(),
            WS_POPUP | style,
            0,
            0,
            50,
            15,
            null_mut(),
            null_mut(),
            hi,
            null(),
        )
    };
    PVWND.set(window(&class, "", 0));
    let wins =
        ["Relatório de dezembro.xlsx", "Bloco de notas", "Downloads"].map(|n| window(&wide("STATIC"), n, WS_VISIBLE));
    layout(PVWND.get(), wins.to_vec(), GetSystemMetrics(SM_CXSCREEN) / 2);
    PV.with_borrow_mut(|p| p.3 = Some(1));
}

const MOVE: usize = 2; // timer id of the preview's movement
thread_local! {
    static PV_MOVE: Cell<(u64, (i32, i32), (i32, i32))> = const { Cell::new((0, (0, 0), (0, 0))) }; // since when, from, to
}

/// Where the moving preview is now.
fn pv_at() -> (i32, i32) {
    let (t0, a, b) = PV_MOVE.get();
    let t = motion::enter(motion::progress(t0, 0.0, motion::MEDIUM));
    let at = |a: i32, b: i32| a + ((b - a) as f32 * t).round() as i32;
    (at(a.0, b.0), at(a.1, b.1))
}

unsafe fn layout(pv: HWND, wins: Vec<HWND>, cx: i32) {
    let pad = sc(GAP);
    let (scw, sch) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    let (mut rects, tw, th) = grid(wins.len(), scw - sc(16) - 2 * pad, sch / 2, sc(CARD_W), sc(CARD_H), sc(GAP));
    rects
        .iter_mut()
        .for_each(|r| *r = RECT { left: r.left + pad, top: r.top + pad, right: r.right + pad, bottom: r.bottom + pad });
    let (w, h) = (tw + 2 * pad, th + 2 * pad);
    let old = PV.take();
    let mut ids = old.2;
    unregister(pv, &mut ids);
    winrust_common::round_corners(pv, w, h, rr(18), false);
    let was = (IsWindowVisible(pv) != 0).then(|| {
        let mut r: RECT = zeroed();
        GetWindowRect(pv, &mut r);
        (r.left, r.top)
    });
    let to = if vert() {
        let y = (cx - h / 2).min(sch - h - sc(4)).max(sc(4));
        (side_x(w), y)
    } else {
        let x = (cx - w / 2).min(scw - w - sc(4)).max(sc(4));
        (x, if at_top() { bar_h() - bar_off() + sc(6) } else { bar_top() + bar_off() - h - sc(6) })
    };
    // a new preview rises 8 px from the bar; one that is already up slides over to the other button
    let from = was.map_or_else(
        || if vert() { to } else { (to.0, to.1 + if at_top() { -sc(8) } else { sc(8) }) },
        |(x, _)| if vert() { to } else { (x, to.1) },
    );
    PV_MOVE.set((now_ms(), from, to));
    let (x, y) = pv_at();
    SetWindowPos(pv, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    motion::frame(pv, MOVE);
    let ids = register(pv, &wins, &rects);
    PV.set((wins, rects, ids, None));
    InvalidateRect(pv, null(), 0);
}

/// Peek: resting on a preview shows that window where it is, over a darkened screen. Two click-through windows of ours: the
/// veil (plain black, see-through) and the stage (the window's live DWM picture at its real place). DWM composes both on the
/// graphics card, so nothing is drawn here, not even while they fade; hidden, they cost nothing.
mod peek {
    use super::*;

    #[derive(Clone, Copy)]
    struct State {
        veil: HWND,
        stage: HWND,
        shown: HWND, // the window on the stage, null = none or on its way out
        thumb: isize,
        t0: u64,
        from: f32, // how visible the peek was when this fade began
    }
    thread_local! {
        static STATE: Cell<State> = const { Cell::new(State { veil: null_mut(), stage: null_mut(), shown: null_mut(), thumb: 0, t0: 0, from: 0.0 }) };
        static RESTING: Cell<(usize, u64)> = const { Cell::new((usize::MAX, 0)) }; // card under the pointer, since when
    }
    const DELAY_MS: u64 = 300;
    const DARK: f32 = 150.0; // the veil's opacity, of 255
    const FADE: usize = 1;

    /// How visible the peek is now, 0..1.
    fn level(s: &State) -> f32 {
        if s.shown.is_null() {
            s.from * (1.0 - motion::leave(motion::progress(s.t0, 0.0, motion::OUT)))
        } else {
            s.from + (1.0 - s.from) * motion::enter(motion::progress(s.t0, 0.0, motion::MEDIUM))
        }
    }

    /// The part of a DWM picture of size `src` that is the visible frame: the picture may have the invisible resize borders
    /// around the frame, as the window's rectangle does.
    pub(super) fn visible_part(src: SIZE, window: RECT, frame: RECT) -> RECT {
        let (fw, fh) = (frame.right - frame.left, frame.bottom - frame.top);
        let whole = src.cx == window.right - window.left && src.cy == window.bottom - window.top;
        let (l, t) = if whole { (frame.left - window.left, frame.top - window.top) } else { (0, 0) };
        RECT { left: l, top: t, right: (l + fw).min(src.cx), bottom: (t + fh).min(src.cy) }
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
            WM_TIMER if wp == FADE => {
                fade();
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    unsafe fn fade() {
        let s = STATE.get();
        let v = level(&s);
        SetLayeredWindowAttributes(s.veil, 0, (DARK * v) as u8, LWA_ALPHA);
        SetLayeredWindowAttributes(s.stage, 0, (255.0 * v) as u8, LWA_ALPHA);
        if s.shown.is_null() && v <= 0.0 {
            ShowWindow(s.stage, SW_HIDE);
            ShowWindow(s.veil, SW_HIDE);
            DwmUnregisterThumbnail(s.thumb);
            STATE.set(State { thumb: 0, from: 0.0, ..s });
        } else if v < 1.0 || s.shown.is_null() {
            motion::frame(s.veil, FADE);
        }
    }

    /// Makes the two windows, once. False when Windows refuses them.
    unsafe fn ready() -> bool {
        if !STATE.get().stage.is_null() {
            return true;
        }
        let hi = GetModuleHandleW(null());
        let class = wide("topbar_peek");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: hi,
            lpszClassName: class.as_ptr(),
            hbrBackground: GetStockObject(BLACK_BRUSH),
            ..zeroed()
        });
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let make = || {
            let none = null_mut();
            CreateWindowExW(ex, class.as_ptr(), null(), WS_POPUP, 0, 0, 1, 1, none, none, hi, null())
        };
        let (veil, stage) = (make(), make());
        if veil.is_null() || stage.is_null() {
            DestroyWindow(veil);
            DestroyWindow(stage);
            return false;
        }
        STATE.set(State { veil, stage, ..STATE.get() });
        true
    }

    /// Puts `w` on the stage, right under the previews.
    unsafe fn show(pv: HWND, w: HWND) {
        let mut affinity = WDA_NONE;
        if !ready() || (GetWindowDisplayAffinity(w, &mut affinity) != 0 && affinity != WDA_NONE) {
            return stop(); // a window that forbids pictures of itself would be a black box
        }
        let s = STATE.get();
        let mut window: RECT = zeroed();
        GetWindowRect(w, &mut window);
        let frame = frame(w);
        let (fw, fh) = (frame.right - frame.left, frame.bottom - frame.top);
        let (mut thumb, mut src) = (0isize, SIZE { cx: 0, cy: 0 });
        if fw <= 0 || fh <= 0 || DwmRegisterThumbnail(s.stage, w, &mut thumb) < 0 {
            return stop();
        }
        DwmQueryThumbnailSourceSize(thumb, &mut src);
        let p = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: RECT { left: 0, top: 0, right: fw, bottom: fh },
            rcSource: visible_part(src, window, frame),
            opacity: 255,
            fVisible: 1,
            fSourceClientAreaOnly: 0,
        };
        if DwmUpdateThumbnailProperties(thumb, &p) < 0 {
            DwmUnregisterThumbnail(thumb);
            return stop();
        }
        if s.thumb != 0 {
            DwmUnregisterThumbnail(s.thumb);
        }
        // a peek already up changes windows at once; a new one, or one that was leaving, goes on from how visible it is
        let (from, t0) = if s.shown.is_null() { (level(&s), now_ms()) } else { (s.from, s.t0) };
        STATE.set(State { shown: w, thumb, from, t0, ..s });
        fade();
        let m = |i| GetSystemMetrics(i);
        let (x, y, cx, cy) = (m(SM_XVIRTUALSCREEN), m(SM_YVIRTUALSCREEN), m(SM_CXVIRTUALSCREEN), m(SM_CYVIRTUALSCREEN));
        // under the previews and every bar: the lowest of them, as they are stacked now
        let mut above = vec![pv, BAR.load(Relaxed) as HWND];
        above.extend(second::bars().iter().map(|b| b.0));
        let (mut top, mut at) = (pv, GetTopWindow(null_mut()));
        while !at.is_null() {
            if above.contains(&at) {
                top = at;
            }
            at = GetWindow(at, GW_HWNDNEXT);
        }
        SetWindowPos(s.stage, top, frame.left, frame.top, fw, fh, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        SetWindowPos(s.veil, s.stage, x, y, cx, cy, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let corners = if IsZoomed(w) != 0 { 1i32 } else { 2 }; // DWMWCP_DONOTROUND / DWMWCP_ROUND
        DwmSetWindowAttribute(s.stage, 33 /* DWMWA_WINDOW_CORNER_PREFERENCE */, (&raw const corners).cast(), 4);
    }

    /// The pointer is over card `k` (None: over no card, or away). Called on every move and by the preview's timer.
    pub(super) unsafe fn track(pv: HWND, k: Option<usize>, w: Option<HWND>) {
        let now = now_ms();
        let key = k.unwrap_or(usize::MAX);
        if RESTING.get().0 != key {
            RESTING.set((key, now));
        }
        let shown = STATE.get().shown;
        match w {
            // once a peek is on, moving to another card switches at once, as in Windows
            Some(w)
                if IsWindowVisible(w) != 0
                    && IsIconic(w) == 0
                    && (!shown.is_null() || now.saturating_sub(RESTING.get().1) >= DELAY_MS) =>
            {
                if w != shown {
                    show(pv, w);
                }
            }
            _ => stop(), // the time resting on a card keeps counting: only a new card starts it again
        }
    }

    #[cfg(test)]
    pub(super) fn windows() -> (HWND, HWND, HWND) {
        let s = STATE.get();
        (s.veil, s.stage, s.shown)
    }

    #[cfg(test)]
    pub(super) fn resting() -> (usize, u64) {
        RESTING.get()
    }

    /// The previews closed or a card was clicked: the peek ends and the next rest starts from zero.
    pub(super) unsafe fn end() {
        RESTING.set((usize::MAX, 0));
        stop();
    }

    /// Fades the peek out, if one is on.
    unsafe fn stop() {
        let s = STATE.get();
        if !s.shown.is_null() {
            STATE.set(State { shown: null_mut(), from: level(&s), t0: now_ms(), ..s });
            fade();
        }
    }
}

pub(crate) unsafe fn hide_preview() {
    peek::end();
    let pv = PVWND.get();
    if pv.is_null() || IsWindowVisible(pv) == 0 {
        return;
    }
    KillTimer(pv, 1);
    ShowWindow(pv, SW_HIDE);
    let (_, _, mut ids, _) = PV.take();
    unregister(pv, &mut ids);
    PV_BTN.set(NONE);
}

pub(crate) unsafe extern "system" fn pv_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xffff) as i16 as i32, (lp >> 16) as i16 as i32);
    match msg {
        WM_PAINT => PV.with_borrow(|(w, r, ids, sel)| paint(hwnd, w, r, ids, *sel, None)),
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as isize,
        WM_MOUSEMOVE => {
            let k = PV.with_borrow(|p| card_at(&p.1, x, y));
            if PV.with_borrow_mut(|p| std::mem::replace(&mut p.3, k)) != k {
                InvalidateRect(hwnd, null(), 0);
            }
            peek::track(hwnd, k, k.and_then(|k| PV.with_borrow(|p| p.0.get(k).copied())));
        }
        WM_LBUTTONUP | WM_MBUTTONUP => {
            let Some((k, w, r)) = PV.with_borrow(|p| card_at(&p.1, x, y).map(|k| (k, p.0[k], p.1[k]))) else {
                return 0;
            };
            let c = close_rect(&r);
            peek::end();
            if msg == WM_MBUTTONUP || (x >= c.left && x < c.right && y >= c.top && y < c.bottom) {
                PostMessageW(w, WM_CLOSE, 0, 0);
                let mut rest = PV.with_borrow(|p| p.0.clone());
                rest.remove(k);
                if rest.is_empty() {
                    hide_preview();
                } else {
                    let mut wr: RECT = zeroed();
                    GetWindowRect(hwnd, &mut wr);
                    layout(hwnd, rest, if vert() { (wr.top + wr.bottom) / 2 } else { (wr.left + wr.right) / 2 });
                }
            } else {
                hide_preview();
                bring(w);
            }
        }
        WM_TIMER if wp == MOVE => {
            let (x, y) = pv_at();
            SetWindowPos(hwnd, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            if motion::progress(PV_MOVE.get().0, 0.0, motion::MEDIUM) < 1.0 && IsWindowVisible(hwnd) != 0 {
                motion::frame(hwnd, MOVE);
            }
        }
        WM_TIMER if wp == 1 => {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            let mut wr: RECT = zeroed();
            GetWindowRect(hwnd, &mut wr);
            let inside = pt.x >= wr.left && pt.x < wr.right && pt.y >= wr.top && pt.y < wr.bottom;
            // the peek starts once the pointer has rested on a card, and ends as soon as it leaves the previews
            let k = if inside { PV.with_borrow(|p| card_at(&p.1, pt.x - wr.left, pt.y - wr.top)) } else { None };
            peek::track(hwnd, k, k.and_then(|k| PV.with_borrow(|p| p.0.get(k).copied())));
            if inside || HOT.get() == PV_BTN.get() {
                PV_AWAY.set(0);
            } else if PV_AWAY.get() == 0 {
                PV_AWAY.set(now_ms());
            } else if now_ms().saturating_sub(PV_AWAY.get()) > 300 {
                hide_preview(); // a short grace period: the pointer crosses the gap between the button and the previews
            }
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

#[cfg(test)]
mod tests {
    use super::{RECT, SIZE, fit_thumbnail, grid};

    #[test]
    fn native_frame_is_centered_and_can_hide_the_icon_underneath() {
        let area = RECT { left: 10, top: 28, right: 210, bottom: 128 };
        let skinny = fit_thumbnail(area, SIZE { cx: 30, cy: 300 }).unwrap();
        assert_eq!((skinny.left, skinny.top, skinny.right, skinny.bottom), (105, 28, 115, 128));
        assert!(fit_thumbnail(area, SIZE { cx: 0, cy: 0 }).is_none());
        let small = fit_thumbnail(area, SIZE { cx: 20, cy: 20 }).unwrap();
        assert_eq!((small.left, small.top, small.right, small.bottom), (100, 68, 120, 88));
    }

    #[test]
    fn closing_a_popup_releases_its_icon_copies() {
        unsafe {
            use super::*;
            let host = 1usize as HWND;
            let icon = CopyIcon(LoadIconW(null_mut(), IDI_APPLICATION));
            assert!(!icon.is_null());
            CARD_ICONS.with_borrow_mut(|all| {
                all.insert(host as usize, vec![icon]);
            });
            unregister(host, &mut Vec::new());
            assert!(CARD_ICONS.with_borrow(|all| !all.contains_key(&(host as usize))));
            let mut info: ICONINFO = zeroed();
            assert_eq!(GetIconInfo(icon, &mut info), 0);
        }
    }

    #[test]
    fn grid_balances_rows_and_centers_the_last_one() {
        // 5 cards of 100 in 350 px: at most 3 fit per row -> 2 rows of 3 + 2, the 2 centered under the 3
        let (r, tw, th) = grid(5, 350, 1000, 100, 50, 10);
        assert_eq!((tw, th), (320, 110));
        assert_eq!(r[0].left, 0);
        assert_eq!(r[3].left, 55);
        assert_eq!(r[4].top, 60);
    }

    #[test]
    fn grid_shrinks_cards_when_they_do_not_fit() {
        let (r, _, th) = grid(40, 500, 200, 100, 50, 10);
        assert_eq!(r.len(), 40);
        assert!(th <= 200, "{th}");
        assert!(r[0].right < 100);
    }

    #[test]
    fn grid_of_nothing_is_empty() {
        assert_eq!(grid(0, 100, 100, 10, 10, 1).0.len(), 0);
    }
}

#[cfg(test)]
mod peek_live {
    #[test]
    fn resting_keeps_counting_until_the_peek_starts() {
        unsafe {
            let pv = std::ptr::null_mut();
            let w = super::GetDesktopWindow(); // a window that is never minimized; with no DWM export loaded nothing shows
            super::peek::end();
            super::peek::track(pv, Some(0), Some(w));
            let first = super::peek::resting();
            assert_eq!(first.0, 0, "the card the pointer rests on was forgotten");
            std::thread::sleep(std::time::Duration::from_millis(30));
            super::peek::track(pv, Some(0), Some(w)); // the next tick, still before the delay
            assert_eq!(super::peek::resting(), first, "the rest started over");
            super::peek::end();
        }
    }

    #[test]
    fn the_picture_is_cut_to_the_visible_frame() {
        use super::{RECT, SIZE};
        let r = |l, t, r, b| RECT { left: l, top: t, right: r, bottom: b };
        let part = |cx, cy| {
            let p = super::peek::visible_part(SIZE { cx, cy }, r(93, 50, 507, 357), r(100, 50, 500, 350));
            (p.left, p.top, p.right, p.bottom)
        };
        assert_eq!(part(414, 307), (7, 0, 407, 300), "a picture with the invisible borders");
        assert_eq!(part(400, 300), (0, 0, 400, 300), "a picture of the frame alone");
    }

    /// On a desktop of its own, never shown: the peek comes up over a window, its windows let clicks through, and it leaves.
    #[test]
    fn the_peek_comes_and_goes() {
        use super::*;
        use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, CreateDesktopW, SetThreadDesktop};
        std::thread::spawn(|| unsafe {
            let name = wide(&format!("winrust-peek-{}", std::process::id()));
            let desk = CreateDesktopW(name.as_ptr(), null(), null(), 0, 0x1000_0000, null());
            assert!(!desk.is_null() && SetThreadDesktop(desk) != 0);
            let (class, none) = (wide("STATIC"), null_mut());
            let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
            let w = CreateWindowExW(0, class.as_ptr(), null(), style, 50, 50, 400, 300, none, none, none, null());
            let pump = |ms: u64| {
                let end = now_ms() + ms;
                let mut m: MSG = zeroed();
                while now_ms() < end {
                    while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        DispatchMessageW(&m);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
            };
            super::peek::track(w, Some(0), Some(w));
            std::thread::sleep(std::time::Duration::from_millis(330));
            super::peek::track(w, Some(0), Some(w));
            let up = super::peek::windows();
            println!("peek windows {up:?}");
            if !up.2.is_null() {
                pump(400);
                let at = WindowFromPoint(POINT { x: 200, y: 200 });
                assert!(at != up.0 && at != up.1, "the peek takes clicks");
                assert!(IsWindowVisible(up.0) != 0 && IsWindowVisible(up.1) != 0);
            }
            super::peek::end();
            pump(400);
            let gone = super::peek::windows();
            assert!(gone.2.is_null() && IsWindowVisible(gone.0) == 0 && IsWindowVisible(gone.1) == 0);
            for h in [w, gone.0, gone.1] {
                DestroyWindow(h);
            }
            CloseDesktop(desk);
        })
        .join()
        .unwrap();
    }
}
