//! The window: drawing (GDI+ shapes, GDI text), layout, dialogs and the message loop handler.
use crate::face::{label, landscape, logo, tick, what};
use crate::*;
use winrust_common::motion;

// ---------- drawing ----------
//
// One back buffer per paint: GDI+ for the anti-aliased shapes, then GDI (ClearType) for text on top.

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// COLORREF (0x00BBGGRR) + alpha -> GDI+ ARGB.
pub(crate) const fn argb(c: u32, a: u8) -> u32 {
    (a as u32) << 24 | (c & 255) << 16 | (c >> 8 & 255) << 8 | (c >> 16 & 255)
}

pub(crate) fn lerp(a: u32, b: u32, t: f32) -> u32 {
    let m = |sh: u32| (((a >> sh & 255) as f32) * (1.0 - t) + ((b >> sh & 255) as f32) * t) as u32;
    m(0) | m(8) << 8 | m(16) << 16
}

pub(crate) type Box4 = [f32; 4]; // left, top, right, bottom in logical px

pub(crate) struct Ui {
    dc: HDC,
    g: *mut GpGraphics,
    s: f32,
}
impl Ui {
    fn px(&self, v: f32) -> i32 {
        (v * self.s).round() as i32
    }
    unsafe fn shape(&self, b: Box4, rad: f32, color: u32) {
        let (s, mut path) = (self.s, null_mut::<GpPath>());
        let (x, y, w, h) = (b[0] * s, b[1] * s, (b[2] - b[0]) * s, (b[3] - b[1]) * s);
        let d = (rad * 2.0 * s).min(h).min(w).max(0.01);
        GdipCreatePath(FillModeAlternate, &mut path);
        GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
        let mut br = null_mut::<GpSolidFill>();
        GdipCreateSolidFill(color, &mut br);
        GdipFillPath(self.g, br as *mut GpBrush, path);
        GdipDeleteBrush(br as *mut GpBrush);
        GdipDeletePath(path);
    }
    /// Rounded box with a 1 px outline (`line` == `fill` for none).
    unsafe fn round(&self, b: Box4, rad: f32, fill: u32, line: u32) {
        if line != fill {
            self.shape(b, rad, argb(line, 255));
            let i = 1.0 / self.s;
            self.shape([b[0] + i, b[1] + i, b[2] - i, b[3] - i], rad - i, argb(fill, 255));
        } else {
            self.shape(b, rad, argb(fill, 255));
        }
    }
    unsafe fn font(&self, size: f32, weight: i32, face: &str) -> HFONT {
        CreateFontW(-self.px(size), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, wide(face).as_ptr())
    }
    unsafe fn text_in(&self, s: &str, b: Box4, size: f32, weight: i32, color: u32, flags: u32, face: &str) {
        let f = self.font(size, weight, face);
        let of = SelectObject(self.dc, f);
        SetTextColor(self.dc, color);
        SetBkMode(self.dc, TRANSPARENT as i32);
        let mut r = RECT { left: self.px(b[0]), top: self.px(b[1]), right: self.px(b[2]), bottom: self.px(b[3]) };
        winrust_common::text::draw_text(self.dc, wide(s).as_ptr(), -1, &mut r, flags | DT_NOPREFIX);
        SelectObject(self.dc, of);
        DeleteObject(f);
    }
    unsafe fn text(&self, s: &str, b: Box4, size: f32, weight: i32, color: u32, flags: u32) {
        self.text_in(s, b, size, weight, color, flags, winrust_common::style::sans_face());
    }
    /// Width of a single line of text, logical px.
    unsafe fn width(&self, s: &str, size: f32, weight: i32) -> f32 {
        let f = self.font(size, weight, winrust_common::style::sans_face());
        let of = SelectObject(self.dc, f);
        let mut r: RECT = zeroed();
        winrust_common::text::draw_text(
            self.dc,
            wide(s).as_ptr(),
            -1,
            &mut r,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(self.dc, of);
        DeleteObject(f);
        r.right as f32 / self.s
    }
    /// Height of `s` wrapped at `w`, logical px.
    unsafe fn height(&self, s: &str, w: f32, size: f32) -> f32 {
        let f = self.font(size, 400, winrust_common::style::sans_face());
        let of = SelectObject(self.dc, f);
        let mut r = RECT { left: 0, top: 0, right: self.px(w), bottom: 0 };
        winrust_common::text::draw_text(
            self.dc,
            wide(s).as_ptr(),
            -1,
            &mut r,
            DT_CALCRECT | DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX,
        );
        SelectObject(self.dc, of);
        DeleteObject(f);
        r.bottom as f32 / self.s
    }
}

// layout, logical px: the steps on the left over a landscape, one page at a time on the right, its buttons at the bottom right.
pub(crate) const WIN_W: f32 = 880.0;
pub(crate) const WIN_H: f32 = 680.0;
pub(crate) const CAP: f32 = 40.0; // the strip that moves the window
const SIDE_W: f32 = 248.0;
const PAD: f32 = 32.0;
const X0: f32 = SIDE_W + PAD; // left edge of the page
const X1: f32 = WIN_W - PAD; // right edge of the page
const FOOT_Y: f32 = WIN_H - 68.0; // the footer's hairline
const BTN_H: f32 = 36.0;
const BTN_Y: f32 = WIN_H - 52.0;
const TOP: f32 = 120.0; // where a page's content starts, under its title
pub(crate) const N_READY: usize = {
    let (mut n, mut i) = (0, 0);
    while i < PLUGINS.len() {
        if PLUGINS[i].actions.is_some() && PLUGINS[i].bulk {
            n += 1;
        }
        i += 1;
    }
    n
};
/// Tools that change system behaviour (debloat) or remove apps for good (purge): their own group, never ticked by default.
pub(crate) const N_EXTRA: usize = {
    let (mut n, mut i) = (0, 0);
    while i < PLUGINS.len() {
        if PLUGINS[i].actions.is_some() && !PLUGINS[i].bulk {
            n += 1;
        }
        i += 1;
    }
    n
};
const ROW_H: f32 = 38.0;
const LIST_TOP: f32 = 110.0; // the programs page's first row
const EXTRA_SEC_Y: f32 = LIST_TOP + N_READY as f32 * ROW_H + 6.0;
const EXTRA_TOP: f32 = EXTRA_SEC_Y + 30.0;
const NOTE_Y: f32 = FOOT_Y - 48.0; // status / the hovered program's long description
const _: () = assert!(EXTRA_TOP + N_EXTRA as f32 * ROW_H <= NOTE_Y, "the list runs into the note: make WIN_H taller");

// clickable things
pub(crate) const ID_MAIN: usize = 0; // the primary button of the page
pub(crate) const ID_ROLLBACK: usize = 1;
pub(crate) const ID_OK: usize = 2;
pub(crate) const ID_CANCEL: usize = 3;
pub(crate) const ID_SWITCH: usize = 4;
pub(crate) const ID_GEAR: usize = 5;
pub(crate) const ID_LANG: usize = 6;
pub(crate) const ID_SHELL: usize = 7; // settings panel: replace Explorer with rust-explorer
pub(crate) const ID_ALL: usize = 8; // "select all / none" on the custom page
const ID_BACK: usize = 10;
const ID_EXPRESS: usize = 11;
const ID_CUSTOM: usize = 12;
const ID_TRY: usize = 13; // "try without installing" on the first page, nothing installed yet
const ID_SAFE: usize = 14;
const ID_AV: usize = 15; // help with the antivirus, on the first and the last page
const MODE_CARDS: [usize; 3] = [ID_EXPRESS, ID_CUSTOM, ID_SAFE];
pub(crate) const ID_CHECK: usize = 100; // + plugin index: the whole row toggles it
pub(crate) const STARTING: usize = usize::MAX - 1; // JOB before apply() picks its first step

const FRAME: usize = 2; // the timer id of motion::frame

pub(crate) fn light() -> bool {
    look().0.bg & 255 > 128
}
fn rail() -> &'static winrust_common::style::Pal {
    winrust_common::style::look_of(light()).2
} // the step list's colours
fn on_accent() -> u32 {
    look().1.on_accent
} // text and ticks on the accent colour

thread_local! {
    static PAGE: Cell<u8> = const { Cell::new(0) }; // 0 options, 1 components, 2 working, 3 done
    static INSTALL_MODE: Cell<usize> = const { Cell::new(ID_EXPRESS) };
    static REMOVING_ALL: Cell<bool> = const { Cell::new(false) }; // the job is "remove WinRust"
}
/// What the last job did, (plugin, install?, error) in order: the done page lists it.
pub(crate) static RESULTS: Mutex<Vec<(usize, bool, Option<String>)>> = Mutex::new(Vec::new());

/// Installable components, in install order (topbar comes before rust-explorer, which needs it).
pub(crate) fn ready() -> impl Iterator<Item = usize> {
    (0..PLUGINS.len()).filter(|&i| PLUGINS[i].actions.is_some() && PLUGINS[i].bulk)
}

/// The second group: on request only (command line `install debloat` or its box here).
pub(crate) fn extras() -> impl Iterator<Item = usize> {
    (0..PLUGINS.len()).filter(|&i| PLUGINS[i].actions.is_some() && !PLUGINS[i].bulk)
}

/// Every row of the custom page: the components, then the extras.
pub(crate) fn rows() -> impl Iterator<Item = usize> {
    ready().chain(extras())
}

/// The rows that are ticked, in install order (extras last).
pub(crate) fn chosen() -> impl Iterator<Item = usize> {
    rows().filter(|&i| SELECTED[i].load(Relaxed))
}

/// What the button would do now: (to remove, to install).
pub(crate) fn diff() -> (Vec<usize>, Vec<usize>) {
    plan(&rows().collect::<Vec<_>>(), |i| INSTALLED[i].load(Relaxed), |i| SELECTED[i].load(Relaxed))
}

/// The ticks as the custom page starts: what is installed, plus the recommended components on a fresh machine.
pub(crate) fn reset_selection() {
    for i in ready() {
        SELECTED[i].store(selected_by_default(PLUGINS[i].name, INSTALLED[i].load(Relaxed)), Relaxed);
    }
    for i in extras() {
        SELECTED[i].store(INSTALLED[i].load(Relaxed), Relaxed); // an applied extra shows as on; a new one is never pre-ticked
    }
}

/// What "Express" installs (the components not there yet), in install order.
fn express_adds() -> Vec<usize> {
    rows().filter(|&i| !INSTALLED[i].load(Relaxed) && express_pick(PLUGINS[i].name, PLUGINS[i].bulk, false)).collect()
}

fn safe_steps() -> (Vec<usize>, bool) {
    safe_plan(ready().map(|i| (i, PLUGINS[i].name, INSTALLED[i].load(Relaxed))))
}

/// The running job's steps, (plugin, install?) in order: the progress page reads it.
pub(crate) static STEPS: Mutex<Vec<(usize, bool)>> = Mutex::new(Vec::new());

thread_local! {
    static PAGE_AT: Cell<(u64, f32)> = const { Cell::new((0, 0.0)) }; // when the page came, and from which side (px)
    static OVER_AT: Cell<u64> = const { Cell::new(0) }; // when the dialog or the panel opened
    static BAR: Cell<motion::Slide> = const { Cell::new(motion::Slide::NEW) }; // the progress bar
    static STEP_Y: Cell<motion::Slide> = const { Cell::new(motion::Slide::NEW) }; // the mark behind the current step
    static HITS: std::cell::RefCell<Vec<(usize, Box4)>> = const { std::cell::RefCell::new(Vec::new()) }; // what the last paint put where
}

/// Another page: it slides in from the side it lies on.
fn go(page: u8) {
    PAGE_AT.set((motion::now(), if page < PAGE.get() { -12.0 } else { 12.0 }));
    PAGE.set(page);
    motion::forget(|k| k >= 1000);
}

/// Row `k` of rows(): the programs, then the extras under their own caption. Reaches 12 px past the text on both sides.
fn row_box(k: usize) -> Box4 {
    let t = if k < N_READY { LIST_TOP + k as f32 * ROW_H } else { EXTRA_TOP + (k - N_READY) as f32 * ROW_H };
    [X0 - 12.0, t, X1 + 12.0, t + ROW_H]
}

/// Index of rust-explorer in PLUGINS.
fn explorer_idx() -> Option<usize> {
    PLUGINS.iter().position(|p| p.name == crate::selection::RUST_EXPLORER)
}

/// The language at the foot of the steps, and one item of its list.
fn lang_box() -> Box4 {
    [12.0, WIN_H - 48.0, SIDE_W - 12.0, WIN_H - 12.0]
}
const LANG_ITEM_H: f32 = 30.0; // one item of the open list
const LANG_LIST: &str = "WinRustLangList";

/// Pixels per logical px: the screen's DPI, shrunk so the whole window fits the work area (small screens, big DPI).
pub(crate) fn scale() -> f32 {
    unsafe {
        let dc = GetDC(null_mut());
        let mut s = GetDeviceCaps(dc, LOGPIXELSX as i32) as f32 / 96.0;
        ReleaseDC(null_mut(), dc);
        let mut wa: RECT = zeroed();
        if SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut _, 0) != 0 {
            s = s.min(((wa.bottom - wa.top - 24) as f32 / WIN_H).max(0.5));
        }
        s
    }
}

fn put_hit(id: usize, b: Box4) {
    HITS.with_borrow_mut(|h| h.push((id, b)));
}

/// How lit the thing `id` is, 0..1.
fn lit(id: usize) -> f32 {
    motion::hover(id as i32, HOVER.get() == Some(id))
}

/// A button as wide as its text, its right edge at `right`; returns where the next one ends. `kind` 0 = primary, 1 = plain (4 on a dialog),
/// 2 = danger, 3 = primary that cannot be pressed.
unsafe fn button(ui: &Ui, id: usize, right: f32, y: f32, text: &str, kind: u8) -> f32 {
    let (p, t) = look();
    let b = [right - (ui.width(text, 14.0, 600) + 32.0).max(72.0), y, right, y + BTN_H];
    let k = if kind == 3 { 0.0 } else { lit(id) };
    let (fill, fg) = match kind {
        0 => (lerp(p.accent, t.accent_hover, k), t.on_accent),
        1 => (lerp(p.hover, p.active, k), p.text),
        4 => (lerp(p.active, p.line, k), p.text), // plain, on a dialog
        2 => (lerp(t.bad, p.text, 0.12 * k), t.on_bad),
        _ => (lerp(p.bg, p.accent, 0.45), lerp(p.bg, t.on_accent, if light() { 1.0 } else { 0.6 })),
    };
    ui.round(b, 8.0, fill, fill);
    ui.text(text, b, 14.0, 600, fg, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    if kind != 3 {
        put_hit(id, b);
    }
    b[0] - 8.0
}

/// A bare text that can be clicked, at the left of the footer.
unsafe fn link(ui: &Ui, id: usize, text: &str, color: u32) {
    link_at(ui, id, BTN_Y, text, color);
}

fn av_word() -> &'static str {
    t!("Антивирус мешает?", "Is the antivirus in the way?", pt: "O antivírus está atrapalhando?", es: "¿El antivirus molesta?", de: "Stört der Virenschutz?", fr: "L’antivirus gêne ?")
}

/// What an antivirus has to be told about. No program can do it for the user (an antivirus that let it would be no use),
/// and an installer that tries looks like malware, so the folders are only copied.
fn av_folders() -> Vec<String> {
    let all = [
        bar_dir(),
        rx_dir(),
        prog_dir(),
        tm_dir(),
        st_dir(),
        wz_dir(),
        pv_dir(),
        db_dir(),
        wt_dir(),
        files_dir(),
        cn_dir(),
    ];
    let here: Vec<_> = all.iter().filter(|d| d.is_dir()).collect();
    let pick = if here.is_empty() { all.iter().collect() } else { here };
    let mut v: Vec<String> = pick.into_iter().map(|d| d.display().to_string()).collect();
    v.sort();
    v.dedup();
    v
}

unsafe fn copy(hwnd: HWND, s: &str) -> bool {
    use windows_sys::Win32::System::{DataExchange::*, Memory::*};
    // another program may be holding it for a moment
    let open = (0..10).any(|i| {
        if i > 0 {
            thread::sleep(std::time::Duration::from_millis(30));
        }
        OpenClipboard(hwnd) != 0
    });
    if !open {
        return false;
    }
    let w = wide(s);
    let g = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
    if g.is_null() {
        CloseClipboard();
        return false;
    }
    std::ptr::copy_nonoverlapping(w.as_ptr(), GlobalLock(g).cast(), w.len());
    GlobalUnlock(g);
    EmptyClipboard();
    let ok = !SetClipboardData(13, g as _).is_null(); // CF_UNICODETEXT; the clipboard owns it now
    CloseClipboard();
    ok
}

unsafe fn link_at(ui: &Ui, id: usize, y: f32, text: &str, color: u32) {
    let b = [X0 - 12.0, y, X0 + ui.width(text, 14.0, 600) + 12.0, y + BTN_H];
    let f = lerp(bg(), panel(), lit(id));
    ui.round(b, 8.0, f, f);
    ui.text(text, b, 14.0, 600, color, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    put_hit(id, b);
}

/// The on/off switch of the settings panel.
unsafe fn switch(ui: &Ui, b: Box4, key: i32, on: bool) {
    let k = motion::level(key, on);
    let f = lerp(look().1.track, accent(), k);
    let h = b[3] - b[1];
    ui.round(b, h / 2.0, f, f);
    let d = h - 8.0;
    let x = b[0] + 4.0 + (b[2] - b[0] - h) * k;
    let c = lerp(ink(), on_accent(), k);
    ui.round([x, b[1] + 4.0, x + d, b[3] - 4.0], d / 2.0, c, c);
}

/// A square check box, `k` 0..1 ticked.
unsafe fn check(ui: &Ui, b: Box4, k: f32, back: u32) {
    ui.shape(b, 4.0, argb(lerp(look().1.outline, accent(), k), 255));
    if k < 1.0 {
        let i = 1.5 + 8.5 * k;
        ui.shape([b[0] + i, b[1] + i, b[2] - i, b[3] - i], (4.0 - i).max(0.5), argb(back, 255));
    }
    if k > 0.5 {
        ui.text_in(
            "\u{E73E}",
            b,
            12.0,
            700,
            on_accent(),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            winrust_common::style::icon_face(),
        );
    }
}

/// A round option button centred on (x, y), `k` 0..1 chosen.
unsafe fn radio(ui: &Ui, x: f32, y: f32, k: f32, back: u32) {
    let ring = |r: f32, c: u32| ui.shape([x - r, y - r, x + r, y + r], r, argb(c, 255));
    ring(10.0, lerp(look().1.outline, accent(), k));
    ring(8.5 - 4.5 * k, if k > 0.0 { lerp(back, on_accent(), k) } else { back });
}

/// The page's title and the line under it.
unsafe fn title(ui: &Ui, y: f32, t: &str, sub: &str) {
    ui.text(t, [X0, y, X1, y + 28.0], 20.0, 600, ink(), DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
    ui.text(
        sub,
        [X0, y + 30.0, X1, y + 52.0],
        14.0,
        400,
        dim_ink(),
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
    );
}

/// The status line (the last job's message, a language switch) or `fallback`, wrapped over two lines above the footer.
unsafe fn note(ui: &Ui, fallback: &str) {
    let (m, ok) = MSG.lock().unwrap().clone();
    let (m, fg) = if m.is_empty() {
        (fallback.to_string(), dim_ink())
    } else if ok {
        (m, good())
    } else {
        (m, bad())
    };
    ui.text(
        &m,
        [X0, NOTE_Y, X1, FOOT_Y - 6.0],
        14.0,
        400,
        fg,
        DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS,
    );
}

/// A program's logo and name at the left of a row.
unsafe fn who(ui: &Ui, i: usize, y: f32, h: f32) {
    let side = 28.0;
    logo(ui.g, PLUGINS[i].name, ui.px(X0), ui.px(y + (h - side) / 2.0), ui.px(side));
    ui.text(
        label(PLUGINS[i].name),
        [X0 + 44.0, y, X0 + 230.0, y + h],
        15.0,
        600,
        ink(),
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
    );
}

fn names(v: &[usize]) -> String {
    v.iter().map(|&i| label(PLUGINS[i].name)).collect::<Vec<_>>().join(", ")
}

/// A copy of what `dc` shows in `r`: (dc, bitmap, what was selected).
unsafe fn shot(dc: HDC, r: &RECT) -> (HDC, HBITMAP, HGDIOBJ) {
    let m = CreateCompatibleDC(dc);
    let b = CreateCompatibleBitmap(dc, r.right - r.left, r.bottom - r.top);
    let o = SelectObject(m, b);
    BitBlt(m, 0, 0, r.right - r.left, r.bottom - r.top, dc, r.left, r.top, SRCCOPY);
    (m, b, o)
}
unsafe fn drop_shot(s: (HDC, HBITMAP, HGDIOBJ)) {
    SelectObject(s.0, s.2);
    DeleteObject(s.1);
    DeleteDC(s.0);
}
const fn fade(k: f32) -> BLENDFUNCTION {
    BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: (k * 255.0) as u8, AlphaFormat: 0 }
}

pub(crate) unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let (cw, ch) = (rc.right, rc.bottom);
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, cw, ch);
    let ob = SelectObject(mem, bmp);
    let s = scale();
    let bgb = CreateSolidBrush(bg());
    FillRect(mem, &rc, bgb);
    DeleteObject(bgb);
    let mut g = null_mut::<GpGraphics>();
    GdipCreateFromHDC(mem, &mut g);
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let ui = Ui { dc: mem, g, s };
    motion::BUSY.set(false);
    HITS.with_borrow_mut(|h| h.clear());

    let page = PAGE.get();
    page_of(&ui, page, hwnd);
    // the page slides in over its empty ground; the steps, the buttons and the window's own buttons stay put
    let (at, from) = PAGE_AT.get();
    let t = motion::progress(at, 0.0, motion::MEDIUM);
    if at != 0 && t < 1.0 {
        motion::BUSY.set(true);
        let k = motion::enter(t);
        let r = RECT { left: ui.px(SIDE_W), top: 0, right: cw, bottom: ui.px(FOOT_Y) };
        let p = shot(mem, &r);
        let b = CreateSolidBrush(bg());
        FillRect(mem, &r, b);
        DeleteObject(b);
        let dx = ui.px(from * (1.0 - k));
        let (sx, w) = ((-dx).max(0), r.right - r.left - dx.abs());
        AlphaBlend(mem, r.left + dx.max(0), 0, w, r.bottom, p.0, sx, 0, w, r.bottom, fade(k));
        drop_shot(p);
    }
    ui.shape([SIDE_W, FOOT_Y, WIN_W, FOOT_Y + 1.0 / s], 0.0, argb(border(), 255));
    foot(&ui, page);
    steps(&ui, page);
    let cap = ui.px(CAP);
    if winrust_common::frame::buttons_in(mem, hwnd, cw, cap, bg(), look().0, look().1) {
        motion::BUSY.set(true);
    }

    let open = DIALOG.with_borrow(|d| d.is_some()) || SETTINGS.get().is_some();
    if open {
        // over the dimmed window; what lies under it no longer answers
        HITS.with_borrow_mut(|h| h.clear());
        let t = motion::progress(OVER_AT.get(), 0.0, motion::MEDIUM);
        let before = (t < 1.0).then(|| shot(mem, &rc));
        ui.shape([0.0, 0.0, WIN_W + 1.0, WIN_H + 1.0], 0.0, argb(0, 130));
        over(&ui, 8.0 * (1.0 - motion::enter(t)));
        if let Some(p) = before {
            motion::BUSY.set(true);
            AlphaBlend(mem, 0, 0, cw, ch, p.0, 0, 0, cw, ch, fade(1.0 - motion::enter(t)));
            drop_shot(p);
        }
    }

    GdipDeleteGraphics(g);
    BitBlt(hdc, 0, 0, cw, ch, mem, 0, 0, SRCCOPY);
    SelectObject(mem, ob);
    DeleteObject(bmp);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
    if motion::BUSY.get() {
        motion::frame(hwnd, FRAME);
    }
}

/// The left side: the name, the four steps, the language.
unsafe fn steps(ui: &Ui, page: u8) {
    let r = rail();
    let icons = winrust_common::style::icon_face();
    ui.shape([-1.0, -1.0, SIDE_W, WIN_H + 1.0], 0.0, argb(r.bg, 255));
    landscape(ui.dc, ui.g, SIDE_W, WIN_H, ui.s, r.bg, light());
    logo(ui.g, "", ui.px(26.0), ui.px(26.0), ui.px(36.0));
    ui.text("WinRust", [76.0, 24.0, SIDE_W - 8.0, 64.0], 19.0, 600, r.text, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
    let names = [
        t!("Параметры", "Options", ja: "オプション", pt: "Como instalar", zh: "选项", es: "Opciones", de: "Optionen", tr: "Seçenekler", tw: "選項", ko: "옵션"),
        t!("Компоненты", "Components", ja: "コンポーネント", pt: "Programas", zh: "组件", es: "Componentes", de: "Komponenten", fr: "Composants", tr: "Bileşenler", tw: "元件", ko: "구성 요소"),
        t!("Установка", "Installing", ja: "インストール", pt: "Instalação", zh: "安装", es: "Instalando", de: "Installation", fr: "Installation en cours", tr: "Yükleniyor", tw: "正在安裝", ko: "설치 중"),
        t!("Готово", "Finish", ja: "完了", pt: "Pronto", zh: "完成", es: "Finalizar", de: "Fertig", fr: "Terminé", tr: "Bitti", tw: "完成", ko: "완료"),
    ];
    let row = |k: f32| 92.0 + k * 44.0;
    let mut mark = STEP_Y.get();
    let y = mark.to(row(page as f32), motion::MEDIUM);
    STEP_Y.set(mark);
    ui.shape([12.0, y, SIDE_W - 12.0, y + 44.0], 6.0, argb(r.hover, 255));
    for (k, text) in names.iter().enumerate() {
        let y = row(k as f32);
        let cur = k as u8 == page;
        let on = motion::level(900 + k as i32, k as u8 <= page);
        let c = [24.0, y + 10.0, 48.0, y + 34.0];
        let f = lerp(look().1.track, accent(), on);
        ui.round(c, 12.0, f, f);
        ui.text(
            &(k + 1).to_string(),
            c,
            14.0,
            600,
            lerp(ink(), on_accent(), on),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        ui.text(
            text,
            [60.0, y, SIDE_W - 16.0, y + 44.0],
            15.0,
            if cur { 600 } else { 400 },
            if cur { r.text } else { r.dim },
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );
    }
    let fg = if light() { ink() } else { rgb(255, 255, 255) };
    let ver = tf!("Версия {}", "Version {}", ja: "バージョン {}", pt: "Versão {}", zh: "版本 {}", es: "Versión {}", tr: "Sürüm {}", tw: "版本 {}", ko: "버전 {}", env!("CARGO_PKG_VERSION"));
    let lb = lang_box();
    let k = lit(ID_LANG).max(if LANG_OPEN.get().is_some() { 1.0 } else { 0.0 });
    ui.shape(lb, 6.0, argb(fg, (34.0 * k) as u8));
    ui.text(&ver, [24.0, lb[1], 130.0, lb[3]], 14.0, 400, fg, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
    ui.text(
        i18n::lang().name(),
        [120.0, lb[1], lb[2] - 28.0, lb[3]],
        14.0,
        400,
        fg,
        DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
    );
    ui.text_in(
        if LANG_OPEN.get().is_some() { "\u{E70D}" } else { "\u{E70E}" },
        [lb[2] - 24.0, lb[1], lb[2] - 12.0, lb[3]],
        10.0,
        400,
        fg,
        DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        icons,
    );
    if !BUSY.load(Relaxed) {
        put_hit(ID_LANG, lb);
    }
}

/// The page's buttons.
unsafe fn foot(ui: &Ui, page: u8) {
    let right = WIN_W - 24.0;
    let n_inst = rows().filter(|&i| INSTALLED[i].load(Relaxed)).count();
    match page {
        0 => {
            if n_inst == 0 {
                link(
                    ui,
                    ID_TRY,
                    t!("Попробовать 15 минут без установки", "Try for 15 minutes without installing", ja: "インストールせずに 15 分間試す", pt: "Testar por 15 minutos", zh: "免安装试用 15 分钟", es: "Probar 15 minutos sin instalar", de: "15 Minuten ohne Installation testen", fr: "Essayer pendant 15 minutes sans installer", tr: "Yüklemeden 15 dakika dene", tw: "免安裝試用 15 分鐘", ko: "설치 없이 15분 동안 사용해 보기"),
                    ink(),
                );
            } else {
                link(
                    ui,
                    ID_ROLLBACK,
                    t!("Удалить WinRust", "Remove WinRust", ja: "WinRust を削除", pt: "Remover o WinRust", zh: "移除 WinRust", es: "Quitar WinRust", de: "WinRust entfernen", fr: "Désinstaller WinRust", tr: "WinRust'u kaldır", tw: "移除 WinRust", ko: "WinRust 제거"),
                    bad(),
                );
            }
            let mode = INSTALL_MODE.get();
            let update = if mode == ID_SAFE { safe_steps().1 } else { express_adds().is_empty() && n_inst > 0 };
            let text = if mode == ID_CUSTOM {
                t!("Далее", "Next", ja: "次へ", pt: "Escolher", zh: "下一步", es: "Siguiente", de: "Weiter", fr: "Suivant", tr: "İleri", tw: "下一步", ko: "다음")
            } else if update {
                t!("Обновить", "Update", ja: "更新", pt: "Atualizar", zh: "更新", es: "Actualizar", de: "Aktualisieren", fr: "Mettre à jour", tr: "Güncelle", tw: "更新", ko: "업데이트")
            } else {
                t!("Установить", "Install", ja: "インストール", pt: "Instalar", zh: "安装", es: "Instalar", de: "Installieren", fr: "Installer", tr: "Yükle", tw: "安裝", ko: "설치")
            };
            button(ui, ID_MAIN, right, BTN_Y, text, 0);
            link_at(ui, ID_AV, TOP + 386.0, av_word(), dim_ink());
        }
        1 => {
            let (to_rm, to_add) = diff();
            let (text, kind) = match (to_rm.len(), to_add.len()) {
                (0, 0) if n_inst == 0 => (t!("Ничего не выбрано", "Nothing selected", ja: "未選択", pt: "Nada marcado", zh: "未选择", es: "No hay nada seleccionado", de: "Nichts ausgewählt", fr: "Aucun composant sélectionné", tr: "Hiçbir şey seçilmedi", tw: "未選取任何項目").to_string(), 3),
                (0, 0) => (t!("Обновить", "Update", ja: "更新", pt: "Atualizar", zh: "更新", es: "Actualizar", de: "Aktualisieren", fr: "Mettre à jour", tr: "Güncelle", tw: "更新", ko: "업데이트").to_string(), 0),
                (0, 1) => (tf!("Установить: {}", "Install {} program", ja: "インストール ({})", pt: "Instalar {} programa", zh: "安装（{}）", es: "Instalar {} programa", de: "{} Programm installieren", fr: "Installer {} programme", tr: "{} program yükle", tw: "安裝（{}）", 1), 0),
                (0, a) => (tf!("Установить: {}", "Install {} programs", ja: "インストール ({})", pt: "Instalar {} programas", zh: "安装（{}）", es: "Instalar {} programas", de: "{} Programme installieren", fr: "Installer {} programmes", tr: "{} program yükle", tw: "安裝（{}）", a), 0),
                (r, 0) => (tf!("Удалить ({r})", "Remove ({r})", ja: "削除 ({r})", pt: "Remover ({r})", zh: "移除（{r}）", es: "Quitar ({r})", de: "Entfernen ({r})", fr: "Supprimer ({r})", tr: "Kaldır ({r})", tw: "移除（{r}）"), 2),
                (r, a) => (tf!("Применить +{a} −{r}", "Apply +{a} −{r}", ja: "適用 +{a} −{r}", pt: "Aplicar +{a} −{r}", zh: "应用 +{a} −{r}", es: "Aplicar +{a} −{r}", de: "Anwenden +{a} −{r}", fr: "Appliquer +{a} −{r}", tr: "Uygula +{a} -{r}", tw: "套用 +{a} −{r}"), 0),
            };
            let x = button(ui, ID_MAIN, right, BTN_Y, &text, kind);
            button(
                ui,
                ID_BACK,
                x,
                BTN_Y,
                t!("Назад", "Back", ja: "戻る", pt: "Voltar", zh: "上一步", es: "Atrás", de: "Zurück", fr: "Retour", tr: "Geri", tw: "上一步", ko: "뒤로"),
                1,
            );
        }
        2 => {
            let text = if REMOVING_ALL.get() {
                t!("Удаляется", "Removing", ja: "削除中", pt: "Removendo", zh: "正在移除", es: "Quitando", de: "Wird entfernt", fr: "Suppression", tr: "Kaldırılıyor", tw: "正在移除")
            } else {
                t!("Установка", "Installing", ja: "インストール", pt: "Instalando", zh: "安装", es: "Instalando", de: "Installation", fr: "Installation en cours", tr: "Yükleniyor", tw: "正在安裝", ko: "설치 중")
            };
            button(ui, ID_MAIN, right, BTN_Y, text, 3);
        }
        _ => {
            if !REMOVING_ALL.get() {
                link(ui, ID_AV, av_word(), dim_ink());
            }
            let x = button(
                ui,
                ID_MAIN,
                right,
                BTN_Y,
                t!("Закрыть", "Close", ja: "閉じる", pt: "Fechar", zh: "关闭", es: "Cerrar", de: "Schließen", fr: "Fermer", tr: "Kapat", tw: "關閉"),
                0,
            );
            button(
                ui,
                ID_BACK,
                x,
                BTN_Y,
                t!("В начало", "Start over", ja: "最初に戻る", pt: "Voltar ao início", zh: "返回开始", es: "Volver al inicio", de: "Zum Anfang", fr: "Retour au début", tr: "Başa dön", tw: "回到開始"),
                1,
            );
        }
    }
}

unsafe fn page_of(ui: &Ui, page: u8, hwnd: HWND) {
    let icons = winrust_common::style::icon_face();
    let hair = 1.0 / ui.s;
    let n_inst = rows().filter(|&i| INSTALLED[i].load(Relaxed)).count();
    match page {
        0 => {
            let sub = if n_inst == 0 {
                t!("Передумать можно в любой момент: удаление WinRust вернёт всё как было в Windows.", "You can change your mind later: removing WinRust brings everything of Windows back.", pt: "Dá para mudar de ideia depois: remover o WinRust traz de volta tudo do Windows.", es: "Puedes cambiar de idea después: quitar WinRust devuelve todo lo de Windows.", de: "Sie können es sich später anders überlegen: Beim Entfernen von WinRust kommt alles von Windows zurück.", fr: "Vous pourrez changer d’avis : désinstaller WinRust rétablit tout Windows.").to_string()
            } else {
                tf!("Установлено компонентов: {}. Выберите, что сделать.", "{} components installed. Choose what to do.", ja: "インストール済みのコンポーネント: {} 個。操作を選んでください。", pt: "{} programas instalados. Escolha o que fazer.", zh: "已安装 {} 个组件。请选择要执行的操作。", es: "{} componentes instalados. Elige qué hacer.", de: "{} Komponenten installiert. Wählen Sie, was Sie tun möchten.", fr: "{} composants installés. Choisissez l’action à effectuer.", tr: "{} bileşen yüklü. Şimdi ne yapalım?", tw: "已安裝 {} 個元件。請選擇要執行的動作。", n_inst)
            };
            title(
                ui,
                50.0,
                t!("Параметры установки", "Installation options", ja: "インストール オプション", pt: "Como você quer instalar?", zh: "安装选项", es: "Opciones de instalación", de: "Installationsoptionen", fr: "Options d’installation", tr: "Kurulum seçenekleri", tw: "安裝選項", ko: "설치 옵션"),
                &sub,
            );
            let adds = express_adds();
            let express = if adds.is_empty() {
                t!("Всё рекомендуемое уже стоит: установленные компоненты обновятся из этой версии, настройки сохранятся.", "Everything recommended is already there: the installed components are updated from this version, settings are kept.", ja: "推奨コンポーネントはすべてインストール済みです。インストール済みのものをこのバージョンで更新し、設定は保持されます。", pt: "Tudo o que é recomendado já está aqui. Os programas instalados são atualizados e as configurações ficam.", zh: "推荐的组件都已安装：将用此版本更新已安装的组件，设置会保留。", es: "Ya está todo lo recomendado: los componentes instalados se actualizan desde esta versión y la configuración se conserva.", de: "Alles Empfohlene ist bereits vorhanden: Die installierten Komponenten werden mit dieser Version aktualisiert, die Einstellungen bleiben erhalten.", fr: "Tout ce qui est recommandé est déjà installé : les composants seront mis à jour avec cette version, sans modifier vos réglages.", tr: "Önerilenlerin hepsi zaten yüklü: bileşenler bu sürümden güncellenecek, ayarların korunacak.", tw: "所有建議的元件均已安裝：將使用此版本更新已安裝的元件，並保留設定。").to_string()
            } else {
                let what = names(&adds);
                if n_inst > 0 {
                    tf!("Установит: {what}. Уже установленное обновится, ничего не удаляется.", "Installs {what}. What is already there is updated, nothing is removed.", pt: "{what}. O que já está instalado é atualizado e nada é removido.", es: "Instala {what}. Lo ya instalado se actualiza y no se quita nada.")
                } else {
                    tf!("Установит: {}. Проводник и очистка Windows не трогаются, ничего не удаляется.", "Installs {}. Explorer and the Windows clean-up are left alone, nothing is removed.", ja: "インストールするもの: {}。エクスプローラーと Windows のクリーンアップには触れず、何も削除しません。", pt: "{}. O Explorador do Windows continua e nada é removido.", zh: "将安装：{}。不动资源管理器和 Windows 清理，也不会删除任何东西。", es: "Instala {}. No toca el Explorador ni la limpieza de Windows, y no quita nada.", de: "Installiert {}. Der Explorer und die Windows-Bereinigung bleiben unangetastet, nichts wird entfernt.", fr: "Installe {}. L’Explorateur et le nettoyage de Windows restent inchangés ; rien n’est supprimé.", tr: "{} yüklenir. Explorer ve Windows temizliği olduğu gibi kalır; hiçbir şey kaldırılmaz.", tw: "將安裝：{}。不會變更檔案總管與 Windows 清理項目，也不會移除任何內容。", what)
                }
            };
            let cards = [
                (t!("Экспресс (рекомендуется)", "Express (recommended)", ja: "高速 (推奨)", pt: "Recomendada", zh: "快速（推荐）", es: "Rápida (recomendada)", de: "Express (empfohlen)", fr: "Express (recommandé)", tr: "Hızlı (önerilen)", tw: "快速（建議）", ko: "빠른 설치(권장)"), express),
                (t!("Выборочная установка (для опытных)", "Custom (advanced)", ja: "カスタム (上級者向け)", pt: "Escolher programas", zh: "自定义（高级）", es: "Personalizada (avanzada)", de: "Benutzerdefiniert (für Fortgeschrittene)", fr: "Personnalisée (avancé)", tr: "Özel (gelişmiş)", tw: "自訂（進階）", ko: "사용자 지정(고급)"), t!("Выберите компоненты сами: в том числе замену Проводника, очистку Windows и удаление того, что уже стоит.", "Pick the components yourself, including the Explorer replacement, the Windows clean-up and removing what is installed.", ja: "コンポーネントを自分で選びます。エクスプローラーの置き換え、Windows のクリーンアップ、インストール済みのものの削除も含みます。", pt: "Você marca um por um, inclusive o Explorador e a limpeza do Windows. Também serve para remover.", zh: "自己挑选组件，包括替换资源管理器、清理 Windows 以及移除已安装的组件。", es: "Elige tú los componentes, incluidos el reemplazo del Explorador, la limpieza de Windows y quitar lo instalado.", de: "Wählen Sie die Komponenten selbst aus, einschließlich Explorer-Ersatz, Windows-Bereinigung und Entfernen des Installierten.", fr: "Choisissez vous-même les composants, notamment le remplacement de l’Explorateur, le nettoyage de Windows et la suppression des composants installés.", tr: "Explorer'ın yerini almayı, Windows temizliğini ve kurulu bileşenleri kaldırmayı da içeren seçenekleri kendin seç.", tw: "自行挑選元件，包含替換檔案總管、Windows 清理以及移除已安裝的項目。", ko: "탐색기 교체, Windows 정리, 기존 구성 요소 제거를 포함해 설치할 항목을 직접 선택합니다.").to_string()),
                (
                    t!("Только отдельные программы", "Stand-alone programs only", pt: "Só os programas avulsos", es: "Solo los programas sueltos", de: "Nur eigenständige Programme", fr: "Programmes autonomes seulement"),
                    if ready().any(|i| INSTALLED[i].load(Relaxed) && matches!(PLUGINS[i].name, "rust-search" | "rtaskmgr-win32" | RUST_EXPLORER)) {
                        t!("Параметры, Карта диска и Фотографии. Уже установленные замены останутся.", "Settings, Disk Map and Photos. Replacements that are already there stay.", pt: "Configurações, Mapa do Disco e Fotos. O que já foi trocado continua instalado.", es: "Configuración, Mapa del disco y Fotos. Lo que ya se cambió sigue instalado.", de: "Einstellungen, Datenträgerkarte und Fotos. Bereits Ersetztes bleibt installiert.", fr: "Paramètres, Carte du disque et Photos. Les remplacements déjà installés restent.")
                    } else {
                        t!("Параметры, Карта диска и Фотографии. В Windows ничего не заменяется.", "Settings, Disk Map and Photos. Nothing of Windows is replaced.", pt: "Configurações, Mapa do Disco e Fotos. Nada do Windows é trocado.", es: "Configuración, Mapa del disco y Fotos. No se cambia nada de Windows.", de: "Einstellungen, Datenträgerkarte und Fotos. Nichts von Windows wird ersetzt.", fr: "Paramètres, Carte du disque et Photos. Rien de Windows n’est remplacé.")
                    }.to_string(),
                ),
            ];
            for (k, (&id, (head, text))) in MODE_CARDS.iter().zip(&cards).enumerate() {
                let t = TOP + k as f32 * 102.0;
                let b = [X0, t, X1, t + 92.0];
                let on = motion::level(1000 + id as i32, INSTALL_MODE.get() == id);
                let fill = lerp(panel(), look().0.active, lit(id));
                if on > 0.0 {
                    ui.shape(b, 8.0, argb(lerp(fill, accent(), on), 255));
                    let i = 2.0 * on;
                    ui.shape([b[0] + i, b[1] + i, b[2] - i, b[3] - i], 8.0 - i, argb(lerp(fill, bg(), on), 255));
                } else {
                    ui.shape(b, 8.0, argb(fill, 255));
                }
                radio(ui, b[0] + 26.0, b[1] + 27.0, on, lerp(fill, bg(), on));
                ui.text(
                    head,
                    [b[0] + 52.0, b[1] + 14.0, b[2] - 16.0, b[1] + 38.0],
                    15.0,
                    600,
                    ink(),
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                );
                ui.text(
                    text,
                    [b[0] + 52.0, b[1] + 39.0, b[2] - 16.0, b[3] - 8.0],
                    14.0,
                    400,
                    dim_ink(),
                    DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS,
                );
                put_hit(id, b);
            }
            let admin = winrust_common::proc::elevated();
            let checks = [
                (
                    admin,
                    if admin {
                        t!("Права администратора есть", "Running as administrator", ja: "管理者として実行中", pt: "Aberto como administrador", zh: "正以管理员身份运行", es: "Ejecutándose como administrador", de: "Als Administrator ausgeführt", fr: "Exécution en tant qu’administrateur", tr: "Yönetici olarak çalışıyor", tw: "正以系統管理員身分執行", ko: "관리자 권한으로 실행 중")
                    } else {
                        t!("Нет прав администратора: запустите от имени администратора", "Not an administrator: run the installer as administrator", ja: "管理者ではありません: 管理者として実行してください", pt: "Sem permissão de administrador: abra o instalador como administrador", zh: "没有管理员权限：请以管理员身份运行", es: "Sin permisos de administrador: ejecuta el instalador como administrador", de: "Kein Administrator: Starten Sie das Setup als Administrator", fr: "Vous n’êtes pas administrateur : relancez l’installeur en tant qu’administrateur", tr: "Yönetici izni yok: kurucuyu yönetici olarak aç", tw: "沒有系統管理員權限：請以系統管理員身分執行安裝程式", ko: "관리자 권한이 없습니다. 설치 프로그램을 관리자 권한으로 실행하세요.")
                    },
                ),
                (
                    true,
                    t!("Перед изменениями создаётся точка восстановления; если защита системы выключена, она будет включена", "A restore point is made first; System Protection is turned on if it is off", ja: "先に復元ポイントを作成します。システムの保護が無効なら有効にします", pt: "Um ponto de restauração é criado antes; se a Proteção do Sistema estiver desligada, ela é ligada", zh: "会先创建还原点；如果系统保护已关闭，将会开启", es: "Primero se crea un punto de restauración; si la Protección del sistema está desactivada, se activa", de: "Zuerst wird ein Wiederherstellungspunkt erstellt; ist der Systemschutz aus, wird er eingeschaltet", fr: "Un point de restauration est créé d’abord ; si la protection du système est désactivée, elle est activée", tr: "Önce geri yükleme noktası oluşturulur; Sistem Koruması kapalıysa açılır", tw: "會先建立還原點；如果系統保護已關閉，將會開啟", ko: "먼저 복원 지점을 만듭니다. 시스템 보호가 꺼져 있으면 켭니다."),
                ),
            ];
            for (k, (ok, text)) in checks.iter().enumerate() {
                let y = TOP + 320.0 + k as f32 * 26.0;
                ui.text_in(
                    if *ok { "\u{E73E}" } else { "\u{E711}" },
                    [X0, y, X0 + 16.0, y + 22.0],
                    13.0,
                    400,
                    if *ok { good() } else { bad() },
                    DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                    icons,
                );
                ui.text(
                    text,
                    [X0 + 26.0, y, X1 + 16.0, y + 22.0],
                    14.0,
                    400,
                    dim_ink(),
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                );
            }
            note(ui, "");
        }
        1 => {
            title(
                ui,
                50.0,
                t!("Выборочная установка", "Custom installation", ja: "カスタム インストール", pt: "Quais programas?", zh: "自定义安装", es: "Instalación personalizada", de: "Benutzerdefinierte Installation", fr: "Installation personnalisée", tr: "Özel kurulum", tw: "自訂安裝", ko: "사용자 지정 설치"),
                t!("Отметьте, что должно стоять. Снятая галочка у установленного компонента удалит его.", "Tick what should be installed. Unticking an installed component removes it.", ja: "インストールするものにチェックを入れてください。インストール済みのもののチェックを外すと削除されます。", pt: "Marque o que você quer usar. Desmarcar um que já está instalado remove o programa.", zh: "勾选要安装的组件。取消勾选已安装的组件会将其移除。", es: "Marca lo que se debe instalar. Desmarcar un componente instalado lo quita.", de: "Haken Sie an, was installiert werden soll. Wenn Sie den Haken bei einer installierten Komponente entfernen, wird sie entfernt.", fr: "Cochez les composants à installer. Décocher un composant installé le supprimera.", tr: "Yüklemek istediklerini işaretle. Kurulu bir bileşenin işaretini kaldırırsan o bileşen silinir.", tw: "勾選要安裝的元件。取消勾選已安裝的元件將會移除它。", ko: "설치할 구성 요소를 선택하세요. 이미 설치된 항목의 선택을 해제하면 제거됩니다."),
            );
            let all_on = chosen().filter(|&i| PLUGINS[i].bulk).count() == N_READY;
            let text = if all_on {
                t!("Снять все", "Select none", ja: "すべて選択解除", pt: "Desmarcar todos", zh: "全不选", es: "No seleccionar ninguno", de: "Keine auswählen", fr: "Tout désélectionner", tr: "Seçimleri temizle", tw: "全不選", ko: "모두 선택 해제")
            } else {
                t!("Выбрать все", "Select all", ja: "すべて選択", pt: "Marcar todos", zh: "全选", es: "Seleccionar todo", de: "Alle auswählen", fr: "Tout sélectionner", tr: "Hepsini seç", tw: "全選", ko: "모두 선택")
            };
            let ab = [X1 - ui.width(text, 14.0, 600) - 12.0, 48.0, X1 + 12.0, 78.0];
            let f = lerp(bg(), panel(), lit(ID_ALL));
            ui.round(ab, 6.0, f, f);
            ui.text(text, ab, 14.0, 600, ink(), DT_CENTER | DT_SINGLELINE | DT_VCENTER);
            put_hit(ID_ALL, ab);
            if N_EXTRA > 0 {
                ui.shape([X0, EXTRA_SEC_Y, X1, EXTRA_SEC_Y + hair], 0.0, argb(border(), 255));
                ui.text(t!("Только по вашему выбору", "Only when you choose", ja: "選択したときのみ", pt: "Só se você quiser", zh: "仅在手动选择时", es: "Solo si tú lo eliges", de: "Nur nach Ihrer Wahl", fr: "Uniquement sur demande", tr: "Yalnızca sen seçersen", tw: "僅於手動選取時"), [X0, EXTRA_SEC_Y + 7.0, X1, EXTRA_TOP], 14.0, 400, dim_ink(), DT_LEFT | DT_SINGLELINE | DT_VCENTER);
            }
            let (to_rm, _) = diff();
            for (k, i) in rows().enumerate() {
                let (p, r) = (&PLUGINS[i], row_box(k));
                let back = lerp(bg(), panel(), lit(ID_CHECK + i));
                ui.round(r, 6.0, back, back);
                put_hit(ID_CHECK + i, r);
                who(ui, i, r[1], ROW_H);
                let (text, c) = if to_rm.contains(&i) {
                    (
                        t!("Будет удалён", "Will be removed", ja: "削除されます", pt: "Será removido", zh: "将被移除", es: "Se quitará", de: "Wird entfernt", fr: "Sera supprimé", tr: "Kaldırılacak", tw: "將會移除"),
                        bad(),
                    )
                } else {
                    (what(p.name), dim_ink())
                };
                ui.text(
                    text,
                    [X0 + 234.0, r[1], X1 - 32.0, r[3]],
                    14.0,
                    400,
                    c,
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                );
                let y = r[1] + (ROW_H - 20.0) / 2.0;
                check(
                    ui,
                    [X1 - 20.0, y, X1, y + 20.0],
                    motion::level(1100 + i as i32, SELECTED[i].load(Relaxed)),
                    back,
                );
                if p.settings {
                    let gb = [X0 + 196.0, r[1] + 6.0, X0 + 224.0, r[3] - 6.0];
                    let f = lerp(back, look().0.active, lit(ID_GEAR));
                    ui.round(gb, 6.0, f, f);
                    ui.text_in("\u{E713}", gb, 14.0, 400, ink(), DT_CENTER | DT_VCENTER | DT_SINGLELINE, icons);
                    put_hit(ID_GEAR, gb);
                }
            }
            // the hovered program's full description, else the status line
            match HOVER.get().filter(|&h| h >= ID_CHECK).map(|h| h - ID_CHECK) {
                Some(i) => ui.text(
                    PLUGINS[i].desc.get(),
                    [X0, NOTE_Y, X1, FOOT_Y - 6.0],
                    14.0,
                    400,
                    dim_ink(),
                    DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS,
                ),
                None => note(ui, ""),
            }
        }
        2 => working(ui),
        _ => done(ui, hwnd),
    }
}

unsafe fn working(ui: &Ui) {
    let icons = winrust_common::style::icon_face();
    let all = REMOVING_ALL.get();
    title(
        ui,
        50.0,
        if all {
            t!("Удаление WinRust", "Removing WinRust", ja: "WinRust を削除しています", pt: "Removendo o WinRust", zh: "正在移除 WinRust", es: "Quitando WinRust", de: "WinRust wird entfernt", fr: "Désinstallation de WinRust", tr: "WinRust kaldırılıyor", tw: "正在移除 WinRust")
        } else {
            t!("Установка WinRust", "Installing WinRust", ja: "WinRust をインストールしています", pt: "Instalando", zh: "正在安装 WinRust", es: "Instalando WinRust", de: "WinRust wird installiert", fr: "Installation de WinRust", tr: "WinRust yükleniyor", tw: "正在安裝 WinRust")
        },
        t!("Не закрывайте окно до конца. Экран может мигнуть, пока меняются части Windows.", "Keep the window open until it finishes. The screen may flicker while Windows parts are swapped.", ja: "完了するまでウィンドウを閉じないでください。Windows の部品を入れ替える間、画面がちらつくことがあります。", pt: "Deixe esta janela aberta. A tela pode piscar enquanto partes do Windows são trocadas.", zh: "完成之前请不要关闭窗口。替换 Windows 部件时屏幕可能会闪烁。", es: "Deja la ventana abierta hasta que termine. La pantalla puede parpadear mientras se cambian partes de Windows.", de: "Lassen Sie das Fenster geöffnet, bis der Vorgang abgeschlossen ist. Der Bildschirm kann flackern, während Windows-Teile ausgetauscht werden.", fr: "Gardez cette fenêtre ouverte jusqu’à la fin. L’écran peut clignoter pendant le remplacement des composants Windows.", tr: "İşlem bitene kadar pencereyi açık tut. Windows bileşenleri değişirken ekran titreyebilir.", tw: "完成前請勿關閉此視窗。替換 Windows 元件時，螢幕可能會閃爍。"),
    );
    let steps = STEPS.lock().unwrap().clone();
    let pos = steps.iter().position(|&(i, _)| i == JOB.load(Relaxed));
    let bar = [X0, TOP + 28.0, X1, TOP + 34.0];
    let track = look().1.track;
    ui.round(bar, 3.0, track, track);
    let w = bar[2] - bar[0];
    let line = [X0, TOP, X1, TOP + 22.0];
    match pos.filter(|_| !all) {
        // no steps to count: a segment sweeps along the track
        None => {
            let t = if motion::enabled() {
                motion::BUSY.set(true);
                (motion::now() % 1400) as f32 / 1400.0
            } else {
                0.5
            };
            let (a, b) = ((-0.3 + 1.3 * t).max(0.0), (1.3 * t).min(1.0));
            ui.round([bar[0] + w * a, bar[1], bar[0] + w * b, bar[3]], 3.0, accent(), accent());
            ui.text(if all { t!("Возвращаются стандартные части Windows…", "Bringing the stock Windows parts back…", ja: "Windows 標準の部品を戻しています…", pt: "Trazendo de volta as partes do Windows…", zh: "正在恢复系统自带的 Windows 部件…", es: "Devolviendo las partes originales de Windows…", de: "Die Standardteile von Windows werden wiederhergestellt …", fr: "Restauration des composants Windows d’origine…", tr: "Windows'un kendi bileşenleri geri getiriliyor…", tw: "正在還原 Windows 原廠元件…") } else { t!("Подготовка и точка восстановления…", "Preparing and making a restore point…", ja: "準備と復元ポイントの作成中…", pt: "Preparando e criando um ponto de restauração…", zh: "正在准备并创建还原点…", es: "Preparando y creando un punto de restauración…", de: "Vorbereitung und Erstellen eines Wiederherstellungspunkts …", fr: "Préparation et création d’un point de restauration…", tr: "Hazırlanıyor ve geri yükleme noktası oluşturuluyor…", tw: "正在準備並建立還原點…") }, line, 14.0, 600, ink(), DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
        }
        Some(q) => {
            let mut slide = BAR.get();
            let f = slide.to((q as f32 + 0.5) / steps.len() as f32, motion::LONG);
            BAR.set(slide);
            ui.round([bar[0], bar[1], bar[0] + (w * f).max(6.0), bar[3]], 3.0, accent(), accent());
            ui.text(label(PLUGINS[steps[q].0].name), line, 14.0, 600, ink(), DT_LEFT | DT_SINGLELINE | DT_VCENTER);
            ui.text(&tf!("{} из {}", "{} of {}", pt: "{} de {}", es: "{} de {}", de: "{} von {}", fr: "{} sur {}", ja: "{} / {}", zh: "{} / {}", tr: "{} / {}", tw: "{} / {}", ko: "{} / {}", q + 1, steps.len()), line, 14.0, 400, dim_ink(), DT_RIGHT | DT_SINGLELINE | DT_VCENTER);
        }
    }
    let row = ((FOOT_Y - 8.0 - TOP - 48.0) / steps.len().max(1) as f32).min(40.0);
    for (k, &(i, install)) in steps.iter().enumerate() {
        let y = TOP + 48.0 + k as f32 * row;
        who(ui, i, y, row);
        let past = motion::level(1200 + i as i32, pos.is_some_and(|q| k < q));
        let (word, c) = if past > 0.5 {
            (
                if install {
                    t!("Готово", "Done", ja: "完了", pt: "Pronto", zh: "完成", es: "Listo", de: "Fertig", fr: "Terminé", tr: "Tamamlandı", tw: "完成")
                } else {
                    t!("Удалён", "Removed", ja: "削除済み", pt: "Removido", zh: "已移除", es: "Quitado", de: "Entfernt", fr: "Supprimé", tr: "Kaldırıldı", tw: "已移除")
                },
                dim_ink(),
            )
        } else if pos == Some(k) {
            (
                if install {
                    t!("Установка", "Installing", ja: "インストール", pt: "Instalando", zh: "安装", es: "Instalando", de: "Installation", fr: "Installation en cours", tr: "Yükleniyor", tw: "正在安裝", ko: "설치 중")
                } else {
                    t!("Удаляется", "Removing", ja: "削除中", pt: "Removendo", zh: "正在移除", es: "Quitando", de: "Wird entfernt", fr: "Suppression", tr: "Kaldırılıyor", tw: "正在移除")
                },
                ink(),
            )
        } else {
            (
                t!("В очереди", "Queued", ja: "待機中", pt: "Na fila", zh: "已排队", es: "En cola", de: "In der Warteschlange", fr: "En attente", tr: "Sırada", tw: "已排入佇列"),
                dim_ink(),
            )
        };
        ui.text(word, [X0 + 250.0, y, X1 - 30.0, y + row], 14.0, 400, c, DT_RIGHT | DT_SINGLELINE | DT_VCENTER);
        if past > 0.0 {
            let dy = 4.0 * (1.0 - past);
            ui.text_in(
                "\u{E73E}",
                [X1 - 18.0, y + dy, X1, y + row + dy],
                13.0,
                400,
                lerp(bg(), good(), past),
                DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                icons,
            );
        }
    }
}

unsafe fn done(ui: &Ui, _hwnd: HWND) {
    let icons = winrust_common::style::icon_face();
    let (msg, ok) = MSG.lock().unwrap().clone();
    let all = REMOVING_ALL.get();
    let results = RESULTS.lock().unwrap().clone();
    let c = [X0, 60.0, X0 + 64.0, 124.0];
    let col = if ok { accent() } else { bad() };
    ui.round(c, 8.0, col, col);
    if ok {
        let t = motion::progress(PAGE_AT.get().0, motion::QUICK, motion::LONG);
        if t < 1.0 {
            motion::BUSY.set(true);
        }
        tick(ui.g, c, ui.s, on_accent(), motion::enter(t));
    } else {
        ui.text_in("\u{E711}", c, 26.0, 400, look().1.on_bad, DT_CENTER | DT_VCENTER | DT_SINGLELINE, icons);
    }
    let head = match (ok, all) {
        (true, true) => {
            t!("WinRust удалён", "WinRust has been removed", ja: "WinRust を削除しました", pt: "O WinRust foi removido", zh: "WinRust 已移除", es: "WinRust se ha quitado", de: "WinRust wurde entfernt", fr: "WinRust a été désinstallé", tr: "WinRust kaldırıldı", tw: "WinRust 已移除")
        }
        (true, false) => {
            t!("Установка WinRust завершена", "WinRust setup has finished", ja: "WinRust のセットアップが完了しました", pt: "O WinRust está pronto", zh: "WinRust 安装已完成", es: "La instalación de WinRust ha terminado", de: "Das WinRust-Setup ist abgeschlossen", fr: "L’installation de WinRust est terminée", tr: "WinRust kurulumu tamamlandı", tw: "WinRust 安裝已完成")
        }
        (false, _) => {
            t!("Готово, но не всё получилось", "Finished, but not everything worked", ja: "完了しましたが、一部失敗しました", pt: "Terminou, mas nem tudo deu certo", zh: "已完成，但有部分失败", es: "Terminó, pero no todo funcionó", de: "Abgeschlossen, aber nicht alles hat funktioniert", fr: "Terminé, mais certaines opérations ont échoué", tr: "Bitti ama bazı şeyler yolunda gitmedi", tw: "已完成，但部分項目發生問題")
        }
    };
    let sub = if !ok {
        t!("Ошибка указана ниже. Остальное установлено; можно вернуться к параметрам и повторить.", "The error is shown below. The rest is installed; go back to the options to try again.", ja: "エラーは下に表示されています。それ以外はインストール済みです。オプションに戻って再試行できます。", pt: "O erro está abaixo. O resto foi instalado. Volte ao início para tentar de novo.", zh: "错误显示在下方。其余部分已安装；可以返回选项重试。", es: "El error se muestra abajo. El resto está instalado; vuelve a las opciones para intentarlo de nuevo.", de: "Der Fehler wird unten angezeigt. Der Rest ist installiert; gehen Sie zurück zu den Optionen, um es erneut zu versuchen.", fr: "L’erreur est indiquée ci-dessous. Le reste est installé ; revenez aux options pour réessayer.", tr: "Hata aşağıda. Diğerleri yüklendi; yeniden denemek için seçeneklere dön.", tw: "錯誤訊息顯示於下方。其餘項目已安裝；您可返回選項畫面重試。")
    } else if all {
        t!("Вернулись поиск Windows, стандартный диспетчер задач, панель задач и Проводник.", "Windows Search, the stock Task Manager, the taskbar and Explorer are back.", ja: "Windows 検索、標準のタスク マネージャー、タスクバー、エクスプローラーが戻りました。", pt: "A pesquisa, o Gerenciador de Tarefas, a barra e o Explorador do Windows voltaram.", zh: "Windows 搜索、系统任务管理器、任务栏和资源管理器都已恢复。", es: "Volvieron la Búsqueda de Windows, el Administrador de tareas original, la barra de tareas y el Explorador.", de: "Die Windows-Suche, der Standard-Task-Manager, die Taskleiste und der Explorer sind wieder da.", fr: "La recherche Windows, le Gestionnaire des tâches, la barre des tâches et l’Explorateur sont restaurés.", tr: "Windows Arama, eski Görev Yöneticisi, görev çubuğu ve Explorer geri geldi.", tw: "Windows Search、系統工作管理員、工作列與檔案總管皆已還原。")
    } else {
        t!("Компоненты уже работают. Перезагрузка не обязательна.", "The components are already running. No restart is needed.", ja: "コンポーネントはすでに動作しています。再起動は不要です。", pt: "Os programas já estão funcionando. Não precisa reiniciar.", zh: "组件已在运行，无需重启。", es: "Los componentes ya están en marcha. No hace falta reiniciar.", de: "Die Komponenten laufen bereits. Ein Neustart ist nicht nötig.", fr: "Les composants sont déjà actifs. Aucun redémarrage n’est nécessaire.", tr: "Bileşenler çalışıyor. Yeniden başlatmana gerek yok.", tw: "元件已在執行中，無須重新啟動。")
    };
    title(ui, 146.0, head, sub);
    let top = 216.0;
    let has = |n: &str| PLUGINS.iter().zip(&INSTALLED).any(|(p, i)| p.name == n && i.load(Relaxed));
    let bar = has("topbar");
    let tips: Vec<(&str, &str)> = [
        ("rtaskmgr-win32", if bar { t!("Ctrl+Shift+Esc или правый клик по панели", "Ctrl+Shift+Esc, or right-click the taskbar", pt: "Ctrl+Shift+Esc ou botão direito na barra", es: "Ctrl+Mayús+Esc o clic derecho en la barra") } else { t!("В меню «Пуск»", "In the Start menu", pt: "No menu Iniciar", es: "En el menú Inicio") }),
        ("rust-search", t!("Alt+Пробел, где угодно", "Alt+Space, anywhere", pt: "Alt+Espaço, em qualquer lugar", es: "Alt+Espacio, en cualquier lugar")),
        ("rust-settings", if bar { t!("Win+I. Цвета, панель и анимация", "Win+I. Colours, taskbar and motion", pt: "Win+I. Cores, barra e animações", es: "Win+I. Colores, barra y animaciones") } else { t!("В меню «Пуск»", "In the Start menu", pt: "No menu Iniciar", es: "En el menú Inicio") }),
    ].into_iter().filter(|&(n, _)| has(n)).collect();
    if ok && !all && !tips.is_empty() && results.iter().any(|r| r.1) {
        for (k, (n, text)) in tips.iter().enumerate() {
            let y = top + k as f32 * 74.0;
            ui.shape([X0, y, X1, y + 66.0], 8.0, argb(panel(), 255));
            logo(ui.g, n, ui.px(X0 + 16.0), ui.px(y + 15.0), ui.px(36.0));
            ui.text(
                label(n),
                [X0 + 68.0, y + 11.0, X1 - 16.0, y + 33.0],
                15.0,
                600,
                ink(),
                DT_LEFT | DT_SINGLELINE | DT_VCENTER,
            );
            ui.text(
                text,
                [X0 + 68.0, y + 33.0, X1 - 16.0, y + 55.0],
                14.0,
                400,
                dim_ink(),
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
        }
        ui.text(
            &msg,
            [X0, top + tips.len() as f32 * 74.0 + 10.0, X1, FOOT_Y - 8.0],
            14.0,
            400,
            dim_ink(),
            DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS,
        );
        return;
    }
    // what each step did, and under it what went wrong
    let text_h = if ok { 44.0 } else { 100.0 };
    let row = ((FOOT_Y - text_h - top) / results.len().max(1) as f32).min(40.0);
    for (k, (i, install, err)) in results.iter().enumerate() {
        let y = top + k as f32 * row;
        who(ui, *i, y, row);
        let (word, c) = match err {
            Some(_) => (
                t!("Ошибка", "Failed", ja: "失敗", pt: "Falhou", zh: "失败", es: "Falló", de: "Fehlgeschlagen", fr: "Échec", tr: "Başarısız", tw: "失敗"),
                bad(),
            ),
            None if *install => (
                t!("Установлен", "Installed", ja: "インストール済み", pt: "Instalado", zh: "已安装", es: "Instalado", de: "Installiert", fr: "Installé", tr: "Yüklü", tw: "已安裝"),
                dim_ink(),
            ),
            None => (
                t!("Удалён", "Removed", ja: "削除済み", pt: "Removido", zh: "已移除", es: "Quitado", de: "Entfernt", fr: "Supprimé", tr: "Kaldırıldı", tw: "已移除"),
                dim_ink(),
            ),
        };
        ui.text(word, [X0 + 250.0, y, X1, y + row], 14.0, 400, c, DT_RIGHT | DT_SINGLELINE | DT_VCENTER);
    }
    ui.text(
        &msg,
        [X0, top + results.len() as f32 * row + 8.0, X1, FOOT_Y - 8.0],
        14.0,
        400,
        if ok { dim_ink() } else { bad() },
        DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS,
    );
}

/// The confirmation, or the taskbar's settings, `dy` px below its place.
unsafe fn over(ui: &Ui, dy: f32) {
    let frame = |h: f32| {
        let t = ((WIN_H - h) / 2.0).max(16.0) + dy;
        let d = [(WIN_W - 560.0) / 2.0, t, (WIN_W + 560.0) / 2.0, t + h];
        ui.round(d, 10.0, look().1.menu, border());
        d
    };
    let head = |d: Box4, text: &str| {
        ui.text(
            text,
            [d[0] + 24.0, d[1] + 20.0, d[2] - 24.0, d[1] + 48.0],
            18.0,
            600,
            ink(),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        )
    };
    let Some(i) = SETTINGS.get() else {
        let Some((title, text, ok, danger)) =
            DIALOG.with_borrow(|d| d.as_ref().map(|d| (d.title.clone(), d.text.clone(), d.ok.clone(), d.danger)))
        else {
            return;
        };
        let flags = DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL;
        let room = WIN_H - 32.0 - 58.0 - 80.0;
        // long warnings get smaller letters rather than a cut
        let (size, h) = [14.0, 13.0, 12.0]
            .into_iter()
            .map(|z| (z, ui.height(&text, 512.0, z)))
            .find(|&(_, h)| h <= room)
            .unwrap_or((12.0, room));
        let d = frame(58.0 + h + 80.0);
        head(d, &title);
        ui.text(
            &text,
            [d[0] + 24.0, d[1] + 58.0, d[2] - 24.0, d[1] + 60.0 + h],
            size,
            400,
            dim_ink(),
            flags | DT_END_ELLIPSIS,
        );
        let y = d[3] - 24.0 - BTN_H;
        let x = button(ui, ID_OK, d[2] - 24.0, y, &ok, if danger { 2 } else { 0 });
        button(
            ui,
            ID_CANCEL,
            x,
            y,
            t!("Отмена", "Cancel", ja: "キャンセル", pt: "Cancelar", zh: "取消", es: "Cancelar", de: "Abbrechen", fr: "Annuler", tr: "İptal", tw: "取消"),
            4,
        );
        return;
    };
    let d = frame(58.0 + 136.0 + 80.0);
    head(
        d,
        &tf!("{}: настройка", "{} settings", ja: "{} の設定", pt: "Configurações da {}", zh: "{} 设置", es: "Configuración de {}", de: "{}-Einstellungen", fr: "Paramètres : {}", tr: "{} ayarları", tw: "{} 設定", label(PLUGINS[i].name)),
    );
    let rows = [
        (
            ID_SWITCH,
            t!("Скрыть значок OneDrive", "Hide the OneDrive icon", ja: "OneDrive アイコンを隠す", pt: "Ocultar o ícone do OneDrive", zh: "隐藏 OneDrive 图标", es: "Ocultar el ícono de OneDrive", de: "OneDrive-Symbol ausblenden", fr: "Masquer l’icône OneDrive", tr: "OneDrive simgesini gizle", tw: "隱藏 OneDrive 圖示"),
            t!("Синхронизация продолжает работать", "Sync keeps working", ja: "同期は引き続き動作します", pt: "A sincronização continua funcionando", zh: "同步功能仍可正常使用", es: "La sincronización sigue funcionando", de: "Die Synchronisierung läuft weiter", fr: "La synchronisation continue de fonctionner", tr: "Eşitleme çalışmaya devam eder", tw: "同步處理功能仍可正常運作"),
            od_hidden(),
        ),
        (
            ID_SHELL,
            t!("Заменить Проводник", "Replace Explorer", ja: "エクスプローラーを置き換える", pt: "Trocar o Explorador do Windows", zh: "替换资源管理器", es: "Reemplazar el Explorador", de: "Explorer ersetzen", fr: "Remplacer l’Explorateur", tr: "Explorer'ın yerini al", tw: "替換檔案總管"),
            t!("Папки и рабочий стол будут WinRust", "Folders and the desktop become WinRust's", pt: "As pastas e a área de trabalho passam a ser do WinRust", es: "Las carpetas y el escritorio pasan a ser de WinRust"),
            explorer_idx().is_some_and(|e| SELECTED[e].load(Relaxed)),
        ),
    ];
    for (k, (id, name, note, on)) in rows.into_iter().enumerate() {
        let t = d[1] + 60.0 + k as f32 * 68.0;
        let b = [d[0] + 12.0, t, d[2] - 12.0, t + 64.0];
        let f = lerp(look().1.menu, panel(), lit(id));
        ui.round(b, 6.0, f, f);
        ui.text(
            name,
            [b[0] + 12.0, t + 10.0, b[2] - 70.0, t + 32.0],
            15.0,
            600,
            ink(),
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );
        ui.text(
            note,
            [b[0] + 12.0, t + 32.0, b[2] - 70.0, t + 54.0],
            14.0,
            400,
            dim_ink(),
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );
        switch(ui, [b[2] - 52.0, t + 22.0, b[2] - 12.0, t + 42.0], 1300 + id as i32, on);
        put_hit(id, b);
    }
    button(
        ui,
        ID_CANCEL,
        d[2] - 24.0,
        d[3] - 24.0 - BTN_H,
        t!("Готово", "Done", ja: "完了", pt: "Concluído", zh: "完成", es: "Listo", de: "Fertig", fr: "Terminé", tr: "Tamamlandı", tw: "完成"),
        0,
    );
}

// ---------- window ----------

/// What a confirmed dialog runs.
#[derive(Clone, Copy)]
pub(crate) enum Act {
    InstallAll,
    Rollback,
    CopyFolders,
}
pub(crate) struct Dialog {
    title: String,
    text: String,
    ok: String,
    danger: bool,
    act: Act,
}
thread_local! { pub(crate) static DIALOG: std::cell::RefCell<Option<Dialog>> = const { std::cell::RefCell::new(None) }; }

/// Clickable thing under the cursor (ID_*), as the last paint laid them out; the topmost one counts. While a job runs nothing does.
fn hit(lp: isize) -> Option<usize> {
    let s = scale();
    let (x, y) = ((lp & 0xFFFF) as i16 as f32 / s, ((lp >> 16) & 0xFFFF) as i16 as f32 / s);
    if BUSY.load(Relaxed) {
        return None;
    }
    HITS.with_borrow(|h| h.iter().rev().find(|(_, b)| x >= b[0] && x <= b[2] && y >= b[1] && y <= b[3]).map(|h| h.0))
}

/// Runs `job` off the UI thread; its Ok/Err text becomes the status line and the done page follows. `which` = plugin
/// index, n = rollback.
pub(crate) fn start(hwnd: HWND, which: usize, job: impl FnOnce() -> Result<String, String> + Send + 'static) {
    JOB.store(which, Relaxed);
    BUSY.store(true, Relaxed);
    REMOVING_ALL.set(which == PLUGINS.len());
    checkpoint_again();
    RESULTS.lock().unwrap().clear();
    MSG.lock().unwrap().0.clear();
    HOVER.set(None);
    let mut empty = motion::Slide::NEW;
    empty.to(0.0, motion::LONG);
    BAR.set(empty);
    go(2);
    unsafe {
        InvalidateRect(hwnd, null(), 0);
    }
    let h = hwnd as isize;
    thread::spawn(move || {
        *MSG.lock().unwrap() = match job() {
            Ok(m) => (m, true),
            Err(e) => (
                tf!("Ошибка: {e}", "Error: {e}", ja: "エラー: {e}", pt: "Erro: {e}", zh: "错误：{e}", de: "Fehler: {e}", fr: "Erreur : {e}", tr: "Hata: {e}", tw: "錯誤：{e}"),
                false,
            ),
        };
        refresh();
        BUSY.store(false, Relaxed);
        unsafe { PostMessageW(h as HWND, WM_DONE, 0, 0) };
    });
}

/// WINRUST_LOOK=1..5: the window on a later page with made-up steps, to look at it without installing anything.
pub(crate) fn sample(page: u8) {
    let v: Vec<(usize, bool)> = ready().map(|i| (i, true)).collect();
    JOB.store(v[2].0, Relaxed);
    if page == 2 {
        *STEPS.lock().unwrap() = v.clone();
    }
    *RESULTS.lock().unwrap() = v.iter().map(|&(i, on)| (i, on, (page == 4 && i == v[1].0).then(String::new))).collect();
    if page == 4 {
        *MSG.lock().unwrap() = ("Busca: acesso negado.".into(), false);
    }
    REMOVING_ALL.set(page == 5);
    PAGE.set(match page {
        4 => 3,
        5 => 2,
        p => p.min(3),
    });
}

/// The job ended (WM_DONE): the done page.
pub(crate) unsafe fn finished(hwnd: HWND) {
    go(3);
    InvalidateRect(hwnd, null(), 0);
}

/// The button's job: removes what was unticked, installs what was ticked. With no change, and always with `renew`, the
/// installed components (the extras too) are updated from this installer. A failed step does not stop the others; the
/// failures are listed at the end. `h` = window to repaint between steps.
pub(crate) fn apply(h: isize, renew: bool) -> Result<String, String> {
    let rows: Vec<_> = rows().collect();
    apply_steps(h, crate::selection::steps(&rows, |i| INSTALLED[i].load(Relaxed), |i| SELECTED[i].load(Relaxed), renew))
}

fn apply_steps(h: isize, steps: Vec<(usize, bool)>) -> Result<String, String> {
    *STEPS.lock().unwrap() = steps.clone();
    let (mut added, mut updated, mut removed) = (Vec::new(), Vec::new(), Vec::new());
    let (mut failed, mut warned) = (Vec::new(), false);
    for (i, install) in steps {
        JOB.store(i, Relaxed);
        unsafe { InvalidateRect(h as HWND, null(), 0) };
        let was = INSTALLED[i].load(Relaxed);
        let r = if install { install_plugin(i) } else { uninstall_plugin(i) };
        match r {
            Ok(_) => {
                warned |= !WARN.lock().unwrap().is_empty(); // each step clears the list first
                let list = match (install, was) {
                    (true, false) => &mut added,
                    (true, true) => &mut updated,
                    _ => &mut removed,
                };
                list.push(label(PLUGINS[i].name));
                RESULTS.lock().unwrap().push((i, install, None));
            }
            Err(e) => {
                failed.push(format!("{}: {e}", label(PLUGINS[i].name)));
                RESULTS.lock().unwrap().push((i, install, Some(e)));
            }
        }
        refresh();
    }
    STEPS.lock().unwrap().clear();
    let mut done = vec![];
    if !added.is_empty() {
        done.push(format!("{} {}", t!("Установлено:", "Installed:", ja: "インストール:", pt: "Instalados:", zh: "已安装：", es: "Instalado:", de: "Installiert:", fr: "Installé :", tr: "Yüklendi:", tw: "已安裝："), added.join(", ")));
    }
    if !updated.is_empty() {
        done.push(format!("{} {}", t!("Обновлено:", "Updated:", ja: "更新:", pt: "Atualizados:", zh: "已更新：", es: "Actualizado:", de: "Aktualisiert:", fr: "Mis à jour :", tr: "Güncellendi:", tw: "已更新："), updated.join(", ")));
    }
    if !removed.is_empty() {
        done.push(format!("{} {}", t!("Удалено:", "Removed:", ja: "削除:", pt: "Removidos:", zh: "已移除：", es: "Quitado:", de: "Entfernt:", fr: "Supprimé :", tr: "Kaldırıldı:", tw: "已移除："), removed.join(", ")));
    }
    let done = done.join(". ");
    if !failed.is_empty() {
        return Err(format!(
            "{}.{}",
            failed.join("; "),
            if done.is_empty() { String::new() } else { format!(" {done}.") }
        ));
    }
    let note = if warned {
        t!(" Есть предупреждения (см. %ProgramFiles%\\winrust-data\\install.log).", " There are warnings (see %ProgramFiles%\\winrust-data\\install.log).", ja: " 警告があります (%ProgramFiles%\\winrust-data\\install.log を参照)。", pt: " Há avisos (veja %ProgramFiles%\\winrust-data\\install.log).", zh: " 有警告（见 %ProgramFiles%\\winrust-data\\install.log）。", es: " Hay advertencias (consulta %ProgramFiles%\\winrust-data\\install.log).", de: " Es gibt Warnungen (siehe %ProgramFiles%\\winrust-data\\install.log).", fr: " Il y a des avertissements (voir %ProgramFiles%\\winrust-data\\install.log).", tr: " Uyarılar var (bkz. %ProgramFiles%\\winrust-data\\install.log).", tw: " 發生警告（請參閱 %ProgramFiles%\\winrust-data\\install.log）。")
    } else {
        ""
    };
    Ok(format!("{done}.{note}"))
}

pub(crate) unsafe fn ask(hwnd: HWND, d: Dialog) {
    DIALOG.set(Some(d));
    OVER_AT.set(motion::now());
    HOVER.set(None);
    InvalidateRect(hwnd, null(), 0);
}

pub(crate) unsafe fn close_dialog(hwnd: HWND, run: bool) {
    let Some(d) = DIALOG.take() else { return };
    HOVER.set(None);
    InvalidateRect(hwnd, null(), 0);
    if !run {
        return;
    }
    match d.act {
        Act::CopyFolders => {
            if !copy(hwnd, &av_folders().join("\r\n")) {
                ask(hwnd, Dialog {
                    title: t!("Не скопировано", "Not copied", pt: "Não copiou", es: "No se copió", de: "Nicht kopiert", fr: "Non copié").into(),
                    text: t!("Буфер обмена занят другой программой.", "Another program is using the clipboard.", pt: "Outro programa está usando a área de transferência.", es: "Otro programa está usando el portapapeles.", de: "Ein anderes Programm verwendet die Zwischenablage.", fr: "Un autre programme utilise le presse-papiers.").into(),
                    ok: t!("Повторить", "Try again", pt: "Tentar de novo", es: "Reintentar", de: "Erneut versuchen", fr: "Réessayer").into(),
                    danger: false,
                    act: Act::CopyFolders,
                });
            }
        }
        Act::Rollback => start(hwnd, PLUGINS.len(), rollback),
        Act::InstallAll => {
            let h = hwnd as isize;
            start(hwnd, STARTING, move || apply(h, false))
        }
    }
}

pub(crate) unsafe fn click(hwnd: HWND, id: usize) {
    if SETTINGS.get().is_some() {
        if id == ID_SWITCH {
            if let Err(e) = set_od_hidden(!od_hidden()) {
                *MSG.lock().unwrap() = (
                    tf!("Ошибка: {e}", "Error: {e}", ja: "エラー: {e}", pt: "Erro: {e}", zh: "错误：{e}", de: "Fehler: {e}", fr: "Erreur : {e}", tr: "Hata: {e}", tw: "錯誤：{e}"),
                    false,
                );
            }
        } else if id == ID_SHELL {
            if let Some(e) = explorer_idx() {
                let on = !SELECTED[e].fetch_xor(true, Relaxed);
                if let Some((other, v)) = linked(PLUGINS[e].name, on) {
                    PLUGINS.iter().position(|p| p.name == other).inspect(|&o| SELECTED[o].store(v, Relaxed));
                }
            }
        } else if id == ID_CANCEL {
            SETTINGS.set(None);
        }
        HOVER.set(None);
        InvalidateRect(hwnd, null(), 0);
        return;
    }
    if id == ID_OK || id == ID_CANCEL {
        return close_dialog(hwnd, id == ID_OK);
    }
    if BUSY.load(Relaxed) {
        return;
    }
    let repaint = || InvalidateRect(hwnd, null(), 0);
    match (PAGE.get(), id) {
        (_, ID_LANG) => {
            open_lang_list(hwnd);
            HOVER.set(None);
            repaint();
        }
        (0 | 3, ID_AV) => ask(hwnd, Dialog {
            title: t!("Исключение в антивирусе", "Antivirus exclusion", pt: "Exclusão no antivírus", es: "Exclusión en el antivirus", de: "Ausnahme im Virenschutz", fr: "Exclusion dans l’antivirus").into(),
            text: tf!("Добавить исключение можете только вы, в самом антивирусе. Скопируйте папки и вставьте их, по одной, в его список исключений (в Kaspersky: настройки, раздел исключений).\n\n{}\n\nЭти папки антивирус больше не будет проверять. Менять их может только администратор.", "Only you can add an exclusion, in the antivirus itself. Copy the folders and paste them, one at a time, into its list of exclusions (in Kaspersky: settings, the exclusions section).\n\n{}\n\nThe antivirus will no longer check these folders. Only an administrator can change them.", pt: "Só você pode criar a exclusão, dentro do próprio antivírus. Copie as pastas e cole, uma por vez, na lista de exclusões dele (no Kaspersky: configurações, parte de exclusões).\n\n{}\n\nO antivírus deixa de verificar essas pastas. Só um administrador consegue mexer nelas.", es: "Solo tú puedes crear la exclusión, en el propio antivirus. Copia las carpetas y pégalas, una a una, en su lista de exclusiones (en Kaspersky: configuración, sección de exclusiones).\n\n{}\n\nEl antivirus dejará de analizar estas carpetas. Solo un administrador puede cambiarlas.", av_folders().join("\n")),
            ok: t!("Копировать папки", "Copy the folders", pt: "Copiar as pastas", es: "Copiar las carpetas", de: "Ordner kopieren", fr: "Copier les dossiers").into(),
            danger: false,
            act: Act::CopyFolders,
        }),
        (0, ID_EXPRESS | ID_CUSTOM | ID_SAFE) => {
            INSTALL_MODE.set(id);
            repaint();
        }
        (0, ID_MAIN) if INSTALL_MODE.get() == ID_CUSTOM => {
            MSG.lock().unwrap().0.clear();
            go(1);
            HOVER.set(None);
            repaint();
        }
        (0, ID_MAIN) if INSTALL_MODE.get() == ID_SAFE => {
            let (indices, _) = safe_steps();
            let steps = indices.into_iter().map(|i| (i, true)).collect();
            let h = hwnd as isize;
            start(hwnd, STARTING, move || apply_steps(h, steps));
        }
        (0, ID_MAIN) => {
            // Express: the recommended set on top of what is there, no questions (nothing is removed or replaced beyond
            // the components' own job); with everything there already it is an update
            for i in rows() {
                SELECTED[i].store(express_pick(PLUGINS[i].name, PLUGINS[i].bulk, INSTALLED[i].load(Relaxed)), Relaxed);
            }
            let h = hwnd as isize;
            start(hwnd, STARTING, move || apply(h, true));
        }
        (0, ID_TRY) => {
            // its own process: the trial outlives this window and always puts the taskbar back
            match env::current_exe().and_then(|e| Command::new(e).arg("try").spawn()) {
                Ok(_) => { ShowWindow(hwnd, SW_MINIMIZE); }
                Err(e) => *MSG.lock().unwrap() = (tf!("Ошибка: {e}", "Error: {e}", ja: "エラー: {e}", pt: "Erro: {e}", zh: "错误：{e}", de: "Fehler: {e}", fr: "Erreur : {e}", tr: "Hata: {e}", tw: "錯誤：{e}"), false),
            }
            repaint();
        }
        (0, ID_ROLLBACK) => ask(hwnd, Dialog {
            title: t!("Удалить WinRust?", "Remove WinRust?", ja: "WinRust を削除しますか?", pt: "Remover o WinRust?", zh: "移除 WinRust？", es: "¿Quitar WinRust?", de: "WinRust entfernen?", fr: "Désinstaller WinRust ?", tr: "WinRust kaldırılsın mı?", tw: "要移除 WinRust 嗎？").into(),
            text: t!("Все компоненты будут удалены. Вернутся поиск Windows, стандартный диспетчер задач, панель задач и обычный Проводник.", "All components will be removed. Windows Search, the stock Task Manager, the taskbar and regular Explorer come back.", ja: "すべてのコンポーネントが削除されます。Windows 検索、標準のタスク マネージャー、タスクバー、通常のエクスプローラーが元に戻ります。", pt: "Todos os componentes serão removidos. A Pesquisa do Windows, o Gerenciador de Tarefas padrão, a barra de tarefas e o Explorer comum voltam.", zh: "所有组件都将被移除。Windows 搜索、系统自带的任务管理器、任务栏和常规资源管理器都会恢复。", es: "Se quitarán todos los componentes. Vuelven la Búsqueda de Windows, el Administrador de tareas original, la barra de tareas y el Explorador normal.", de: "Alle Komponenten werden entfernt. Die Windows-Suche, der Standard-Task-Manager, die Taskleiste und der normale Explorer kommen zurück.", fr: "Tous les composants seront supprimés. La recherche Windows, le Gestionnaire des tâches, la barre des tâches et l’Explorateur seront restaurés.", tr: "Tüm bileşenler kaldırılacak. Windows Arama, yerleşik Görev Yöneticisi, görev çubuğu ve normal Explorer geri gelecek.", tw: "所有元件都將被移除。Windows Search、系統內建的工作管理員、工作列與標準檔案總管將會還原。").into(),
            ok: t!("Удалить всё", "Remove all", ja: "すべて削除", pt: "Remover tudo", zh: "全部移除", es: "Quitar todo", de: "Alles entfernen", fr: "Tout supprimer", tr: "Hepsini kaldır", tw: "全部移除").into(),
            danger: true,
            act: Act::Rollback,
        }),
        (1, ID_BACK) => {
            go(0);
            HOVER.set(None);
            repaint();
        }
        (1, ID_GEAR) => {
            OVER_AT.set(motion::now());
            SETTINGS.set(PLUGINS.iter().position(|p| p.settings));
            HOVER.set(None);
            repaint();
        }
        (1, ID_ALL) => {
            let on = chosen().filter(|&i| PLUGINS[i].bulk).count() < N_READY;
            ready().for_each(|i| SELECTED[i].store(on, Relaxed));
            repaint();
        }
        (1, i) if i >= ID_CHECK => {
            let i = i - ID_CHECK;
            let on = !SELECTED[i].fetch_xor(true, Relaxed);
            if let Some((other, v)) = linked(PLUGINS[i].name, on) {
                PLUGINS.iter().position(|p| p.name == other).inspect(|&o| SELECTED[o].store(v, Relaxed));
            }
            repaint();
        }
        (1, ID_MAIN) if diff() == (vec![], vec![]) => ask(hwnd, Dialog {
            title: t!("Обновить WinRust?", "Update WinRust?", ja: "WinRust を更新しますか?", pt: "Atualizar o WinRust?", zh: "更新 WinRust？", es: "¿Actualizar WinRust?", de: "WinRust aktualisieren?", fr: "Mettre WinRust à jour ?", tr: "WinRust güncellensin mi?", tw: "要更新 WinRust 嗎？").into(),
            text: t!("Установленные компоненты будут переустановлены из этой версии установщика. Настройки сохранятся.", "The installed components will be reinstalled from this version of the installer. Settings are kept.", ja: "インストール済みのコンポーネントを、このバージョンのインストーラーから再インストールします。設定は保持されます。", pt: "Os componentes instalados serão reinstalados a partir desta versão do instalador. As configurações são mantidas.", zh: "已安装的组件将用此版本的安装程序重新安装。设置会被保留。", es: "Los componentes instalados se reinstalarán desde esta versión del instalador. La configuración se conserva.", de: "Die installierten Komponenten werden mit dieser Version des Installationsprogramms neu installiert. Die Einstellungen bleiben erhalten.", fr: "Les composants installés seront réinstallés depuis cette version de l’installeur. Vos réglages seront conservés.", tr: "Kurulu bileşenler kurucunun bu sürümünden yeniden yüklenecek. Ayarların korunacak.", tw: "已安裝的元件將使用此版本的安裝程式重新安裝，並保留所有設定。").into(),
            ok: t!("Обновить", "Update", ja: "更新", pt: "Atualizar", zh: "更新", es: "Actualizar", de: "Aktualisieren", fr: "Mettre à jour", tr: "Güncelle", tw: "更新", ko: "업데이트").into(),
            danger: false,
            act: Act::InstallAll,
        }),
        (1, ID_MAIN) => {
            let (rm, add) = diff();
            let mut text = String::new();
            if !add.is_empty() {
                text.push_str(&tf!("Будет установлено: {}.", "To be installed: {}.", ja: "インストールされるもの: {}。", pt: "Serão instalados: {}.", zh: "将安装：{}。", es: "Se instalará: {}.", de: "Wird installiert: {}.", fr: "À installer : {}.", tr: "Yüklenecek: {}.", tw: "將安裝：{}。", names(&add)));
            }
            if !rm.is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&tf!("Будет удалено: {} (вернутся стандартные части Windows).", "To be removed: {} (the stock Windows parts come back).", ja: "削除されるもの: {} (Windows 標準の部品が元に戻ります)。", pt: "Serão removidos: {} (as partes originais do Windows voltam).", zh: "将移除：{}（系统自带的 Windows 部件会恢复）。", es: "Se quitará: {} (vuelven las partes originales de Windows).", de: "Wird entfernt: {} (die Standardteile von Windows kommen zurück).", fr: "À supprimer : {} (les composants Windows d’origine seront restaurés).", tr: "Kaldırılacak: {} (Windows'un kendi bileşenleri geri gelir).", tw: "將移除：{}（Windows 原廠元件將會還原）。", names(&rm)));
            }
            // what the big ones change gets its own warning
            for &i in add.iter().filter(|&&i| PLUGINS[i].name == RUST_EXPLORER || !PLUGINS[i].bulk) {
                text.push_str(&format!("\n\n{}: {}", label(PLUGINS[i].name), PLUGINS[i].warn()));
            }
            if !add.is_empty() {
                text.push_str(t!("\n\nСначала создаётся точка восстановления; если защита системы выключена, она будет включена. Без точки компоненты, меняющие Windows, не ставятся.", "\n\nA restore point is made first, and System Protection is turned on if it is off. Without a point, components that change Windows are not installed.", pt: "\n\nAntes é criado um ponto de restauração; se a Proteção do Sistema estiver desligada, ela é ligada. Sem o ponto, componentes que alteram o Windows não são instalados."));
            }
            let (title, ok, danger) = if add.is_empty() {
                (t!("Удалить выбранное?", "Remove the selected?", ja: "選択したものを削除しますか?", pt: "Remover os selecionados?", zh: "移除所选项目？", es: "¿Quitar lo seleccionado?", de: "Auswahl entfernen?", fr: "Supprimer les éléments sélectionnés ?", tr: "Seçilenler kaldırılsın mı?", tw: "要移除選取的項目嗎？"), t!("Удалить", "Remove", ja: "削除", pt: "Remover", zh: "移除", es: "Quitar", de: "Entfernen", fr: "Supprimer", tr: "Kaldır", tw: "移除"), true)
            } else if rm.is_empty() {
                (t!("Установить выбранное?", "Install the selected?", ja: "選択したものをインストールしますか?", pt: "Instalar os selecionados?", zh: "安装所选项目？", es: "¿Instalar lo seleccionado?", de: "Auswahl installieren?", fr: "Installer les éléments sélectionnés ?", tr: "Seçilenler yüklensin mi?", tw: "要安裝選取的項目嗎？"), t!("Установить", "Install", ja: "インストール", pt: "Instalar", zh: "安装", es: "Instalar", de: "Installieren", fr: "Installer", tr: "Yükle", tw: "安裝", ko: "설치"), false)
            } else {
                (t!("Применить изменения?", "Apply the changes?", ja: "変更を適用しますか?", pt: "Aplicar as alterações?", zh: "应用更改？", es: "¿Aplicar los cambios?", de: "Änderungen anwenden?", fr: "Appliquer les modifications ?", tr: "Değişiklikler uygulansın mı?", tw: "要套用變更嗎？"), t!("Применить", "Apply", ja: "適用", pt: "Aplicar", zh: "应用", es: "Aplicar", de: "Anwenden", fr: "Appliquer", tr: "Uygula", tw: "套用"), false)
            };
            ask(hwnd, Dialog { title: title.into(), text, ok: ok.into(), danger, act: Act::InstallAll });
        }
        (3, ID_BACK) => {
            reset_selection();
            MSG.lock().unwrap().0.clear();
            go(0);
            HOVER.set(None);
            repaint();
        }
        (3, ID_MAIN) => {
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

thread_local! { static LANG_OPEN: Cell<Option<HWND>> = const { Cell::new(None) }; } // the open language list
thread_local! { static LANG_PARENT: Cell<Option<HWND>> = const { Cell::new(None) }; } // the window it belongs to
thread_local! { static LANG_HOVER: Cell<usize> = const { Cell::new(usize::MAX) }; }
thread_local! { static LANG_ANIM: Cell<Option<(u64, i32, i32)>> = const { Cell::new(None) }; } // opened at, final x, y
pub(crate) const WM_LANG_DONE: u32 = WM_APP + 9; // a language was picked in the list: say that a restart is needed
const LANGS: [i18n::Lang; 12] = [
    i18n::Lang::En,
    i18n::Lang::Ru,
    i18n::Lang::Ja,
    i18n::Lang::Pt,
    i18n::Lang::Zh,
    i18n::Lang::Cs,
    i18n::Lang::Es,
    i18n::Lang::De,
    i18n::Lang::Fr,
    i18n::Lang::Tr,
    i18n::Lang::ZhTw,
    i18n::Lang::Ko,
];

unsafe fn lang_scale() -> f32 {
    let dc = GetDC(null_mut());
    let s = GetDeviceCaps(dc, LOGPIXELSX as i32) as f32 / 96.0;
    ReleaseDC(null_mut(), dc);
    s
}

/// The item of the open list under `y` (device px), if any.
fn lang_item_at(y: i32, s: f32) -> Option<usize> {
    let pad = (4.0 * s) as i32;
    let h = (LANG_ITEM_H * s) as i32;
    let i = (y - pad) / h.max(1);
    (y >= pad && (i as usize) < LANGS.len()).then_some(i as usize)
}

unsafe fn paint_lang_list(h: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let dc = BeginPaint(h, &mut ps);
    let mut rc: RECT = zeroed();
    GetClientRect(h, &mut rc);
    let s = lang_scale();
    let bg = CreateSolidBrush(look().1.menu);
    FillRect(dc, &rc, bg);
    DeleteObject(bg);
    let border = CreateSolidBrush(border());
    FillRect(dc, &RECT { right: rc.right, bottom: (s as i32).max(1), ..rc }, border);
    FillRect(
        dc,
        &RECT { left: rc.left, top: rc.bottom - (s as i32).max(1), right: rc.right, bottom: rc.bottom },
        border,
    );
    FillRect(dc, &RECT { left: rc.left, top: rc.top, right: (s as i32).max(1), bottom: rc.bottom }, border);
    FillRect(dc, &RECT { left: rc.right - (s as i32).max(1), top: rc.top, right: rc.right, bottom: rc.bottom }, border);
    DeleteObject(border);
    let pad = (4.0 * s) as i32;
    let ih = (LANG_ITEM_H * s) as i32;
    let hover = LANG_HOVER.get();
    let font = CreateFontW(
        -(14.0 * s) as i32,
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        wide(winrust_common::style::sans_face()).as_ptr(),
    );
    for (i, l) in LANGS.iter().enumerate() {
        let r = RECT {
            left: (4.0 * s) as i32,
            top: pad + ih * i as i32,
            right: rc.right - (4.0 * s) as i32,
            bottom: pad + ih * (i as i32 + 1),
        };
        if i == hover {
            let b = CreateSolidBrush(look().0.hover);
            FillRect(dc, &r, b);
            DeleteObject(b);
        }
        let cur = *l == i18n::lang();
        let f = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, if cur { accent() } else { ink() });
        let mut tr = RECT { left: r.left + (10.0 * s) as i32, right: r.right - (10.0 * s) as i32, ..r };
        winrust_common::text::draw_text(
            dc,
            wide(l.name()).as_ptr(),
            -1,
            &mut tr,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        if cur {
            let icon = CreateFontW(
                -(12.0 * s) as i32,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide(winrust_common::style::icon_face()).as_ptr(),
            );
            let fi = SelectObject(dc, icon);
            let mut tr = RECT { right: r.right - (10.0 * s) as i32, ..r };
            winrust_common::text::draw_text(
                dc,
                wide("\u{E73E}").as_ptr(),
                -1,
                &mut tr,
                DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            SelectObject(dc, fi);
            DeleteObject(icon);
        }
        SelectObject(dc, f);
    }
    DeleteObject(font);
    EndPaint(h, &ps);
}

unsafe extern "system" fn lang_list_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_lang_list(h);
            0
        }
        WM_MOUSEMOVE => {
            let s = lang_scale();
            let y = (lp >> 16) as i16 as i32;
            let i = lang_item_at(y, s).unwrap_or(usize::MAX);
            if i != LANG_HOVER.get() {
                LANG_HOVER.set(i);
                InvalidateRect(h, null(), 0);
            }
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut t);
            0
        }
        WM_MOUSELEAVE => {
            LANG_HOVER.set(usize::MAX);
            InvalidateRect(h, null(), 0);
            0
        }
        WM_LBUTTONUP => {
            let s = lang_scale();
            let y = (lp >> 16) as i16 as i32;
            if let Some(i) = lang_item_at(y, s) {
                let written = i18n::set_lang(LANGS[i]);
                // the installer repaints itself; the other programs read lang.txt when they start
                if let Some(parent) = LANG_PARENT.get() {
                    PostMessageW(parent, WM_LANG_DONE, written as usize, 0);
                }
            }
            DestroyWindow(h);
            0
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            DestroyWindow(h);
            0
        }
        WM_KILLFOCUS => {
            DestroyWindow(h);
            0
        }
        WM_TIMER => {
            // opens upwards from its box: 8 px and a fade
            if let Some((t0, x, y)) = LANG_ANIM.get() {
                let t = motion::progress(t0, 0.0, motion::MEDIUM);
                let e = motion::enter(t);
                SetLayeredWindowAttributes(h, 0, (255.0 * e) as u8, LWA_ALPHA);
                SetWindowPos(
                    h,
                    null_mut(),
                    x,
                    y + (8.0 * lang_scale() * (1.0 - e)) as i32,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                if t >= 1.0 { LANG_ANIM.set(None) } else { motion::frame(h, 1) }
            }
            0
        }
        WM_DESTROY => {
            LANG_OPEN.set(None);
            LANG_ANIM.set(None);
            if let Some(p) = LANG_PARENT.get() {
                InvalidateRect(p, null(), 0); // the caret points down again
            }
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

/// Opens the language list under the drop-down box in the top right corner.
pub(crate) unsafe fn open_lang_list(hwnd: HWND) {
    if LANG_OPEN.get().is_some() {
        return;
    }
    let s = lang_scale();
    let hi = GetModuleHandleW(null());
    let cls = wide(LANG_LIST);
    let wc = WNDCLASSW {
        lpfnWndProc: Some(lang_list_proc),
        hInstance: hi,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: cls.as_ptr(),
        ..zeroed()
    };
    RegisterClassW(&wc);
    let b = lang_box();
    let w = ((b[2] - b[0]) * s) as i32;
    let h = ((LANG_ITEM_H * LANGS.len() as f32 + 8.0) * s) as i32;
    let mut pt = POINT { x: (b[0] * scale()) as i32, y: (b[1] * scale()) as i32 - h - 4 };
    ClientToScreen(hwnd, &mut pt);
    let list = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED,
        cls.as_ptr(),
        null(),
        WS_POPUP,
        pt.x,
        pt.y,
        w,
        h,
        null_mut(),
        null_mut(),
        hi,
        null(),
    );
    LANG_HOVER.set(usize::MAX);
    LANG_PARENT.set(Some(hwnd));
    LANG_OPEN.set(Some(list));
    SetLayeredWindowAttributes(list, 0, 0, LWA_ALPHA);
    LANG_ANIM.set(Some((motion::now(), pt.x, pt.y)));
    DwmSetWindowAttribute(list, 33, &3u32 as *const u32 as *const _, 4); // small round corners
    motion::frame(list, 1);
    ShowWindow(list, SW_SHOW);
    SetForegroundWindow(list);
    InvalidateRect(hwnd, null(), 0); // the caret points up while the list is open
}

/// The status line after a language switch: the other programs follow lang.txt at once. `written` is false
/// when lang.txt could not be written (the installer runs without administrator rights), which is said instead.
pub(crate) fn lang_changed(hwnd: HWND, written: bool) {
    let (text, ok) = if written {
        (
            t!(
                "Язык изменён во всех программах WinRust.",
                "Language changed in every WinRust program.",
                ja: "すべての WinRust プログラムの言語を変更しました。",
                pt: "Idioma alterado em todos os programas do WinRust.",
                zh: "所有 WinRust 程序的语言都已切换。", es: "Idioma cambiado en todos los programas de WinRust.", de: "Die Sprache wurde in allen WinRust-Programmen geändert.", fr: "La langue a été changée dans tous les programmes WinRust.", tr: "Dil bütün WinRust programlarında değiştirildi.", tw: "所有 WinRust 程式的語言均已切換。", ko: "모든 WinRust 프로그램의 언어가 변경되었습니다."
            ),
            true,
        )
    } else {
        (
            t!(
                "Язык переключён только в этом окне: %LOCALAPPDATA%\\WinRust\\lang.txt защищён от записи. Запустите установщик от имени администратора, чтобы он применился везде.",
                "Only this window switched: %LOCALAPPDATA%\\WinRust\\lang.txt could not be written. Run the installer as administrator to apply the language everywhere.",
                ja: "このウィンドウだけが切り替わりました: %LOCALAPPDATA%\\WinRust\\lang.txt に書き込めません。すべてに反映するにはインストーラーを管理者として実行してください。",
                pt: "Somente esta janela mudou: não foi possível gravar %LOCALAPPDATA%\\WinRust\\lang.txt. Execute o instalador como administrador para aplicar o idioma em todos.",
                zh: "只有这个窗口切换了：无法写入 %LOCALAPPDATA%\\WinRust\\lang.txt。请以管理员身份运行安装程序，才能让所有程序都生效。", es: "Solo cambió esta ventana: no se pudo escribir %ProgramData%\\WinRust\\lang.txt. Ejecuta el instalador como administrador para aplicar el idioma en todas.", de: "Nur dieses Fenster wurde umgestellt: %ProgramData%\\WinRust\\lang.txt konnte nicht geschrieben werden. Führen Sie das Setup als Administrator aus, um die Sprache überall zu übernehmen.", fr: "La langue n’a changé que dans cette fenêtre : impossible d’écrire %ProgramData%\\WinRust\\lang.txt. Relancez l’installeur en tant qu’administrateur pour appliquer la langue partout.", tr: "Yalnızca bu pencerenin dili değişti: %ProgramData%\\WinRust\\lang.txt yazılamadı. Her yerde uygulamak için kurucuyu yönetici olarak aç.", tw: "僅切換此視窗：無法寫入 %ProgramData%\\WinRust\\lang.txt。請以系統管理員身分執行安裝程式，以套用至所有程式。", ko: "이 창에만 언어가 적용되었습니다. %ProgramData%\\WinRust\\lang.txt에 쓸 수 없습니다. 모든 프로그램에 적용하려면 설치 프로그램을 관리자 권한으로 실행하세요."
            ),
            false,
        )
    };
    *MSG.lock().unwrap() = (text.into(), ok);
    unsafe { InvalidateRect(hwnd, null(), 0) };
}

pub(crate) unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let cap = (CAP * scale()) as i32;
    if let Some(r) = winrust_common::frame::proc(hwnd, msg, wp, lp, cap, hwnd) {
        return r;
    }
    match msg {
        WM_PAINT => paint(hwnd),
        WM_ERASEBKGND => return 1,
        WM_MOUSEMOVE => {
            let h = hit(lp);
            if h != HOVER.get() {
                HOVER.set(h);
                InvalidateRect(hwnd, null(), 0);
            }
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut t);
        }
        WM_SETCURSOR if (lp & 0xFFFF) as u32 == HTCLIENT => {
            SetCursor(LoadCursorW(null_mut(), if HOVER.get().is_some() { IDC_HAND } else { IDC_ARROW }));
            return 1;
        }
        WM_MOUSELEAVE => {
            HOVER.set(None);
            InvalidateRect(hwnd, null(), 0);
        }
        WM_LBUTTONUP => {
            if let Some(i) = hit(lp) {
                click(hwnd, i);
            }
        }
        WM_KEYDOWN if SETTINGS.get().is_some() && wp as u16 == VK_ESCAPE => {
            SETTINGS.set(None);
            InvalidateRect(hwnd, null(), 0);
        }
        WM_KEYDOWN if DIALOG.with_borrow(|d| d.is_some()) => match wp as u16 {
            VK_ESCAPE => close_dialog(hwnd, false),
            VK_RETURN if DIALOG.with_borrow(|d| d.as_ref().is_some_and(|d| !d.danger)) => close_dialog(hwnd, true), // a dangerous one needs the click

            _ => {}
        },
        WM_LANG_DONE => lang_changed(hwnd, wp != 0),
        WM_DONE => finished(hwnd),
        WM_TIMER if wp == FRAME => {
            InvalidateRect(hwnd, null(), 0); // something is still moving
        }
        WM_QUERYENDSESSION if BUSY.load(Relaxed) => return 0, // the same: Windows asks the user
        WM_CLOSE if BUSY.load(Relaxed) => {}                  // closing mid-install would leave the system half-changed
        WM_DESTROY => {
            LANG_OPEN.with(|o| {
                if let Some(h) = o.take() {
                    DestroyWindow(h);
                }
            });
            PostQuitMessage(0)
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}
