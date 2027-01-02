//! Built-in native Win32/GDI per-app Volume Mixer flyout replacing legacy SndVol.exe (#3843, #4375).
//! Polls Core Audio sessions off the UI thread; draws smooth sliders and mute buttons in the active Brasa/Zinco palette.
#![allow(unsafe_op_in_unsafe_fn)]
use std::{
    cell::{Cell, RefCell},
    mem::zeroed,
    ptr::{null, null_mut},
    sync::{Condvar, Mutex, OnceLock},
};
use windows::{
    Win32::{
        Media::Audio::{AudioSessionStateActive, AudioSessionStateExpired, ISimpleAudioVolume},
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    },
    core::Interface,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use winrust_common::{audio, t};

const PANEL_W: i32 = 348;
const HEAD_H: i32 = 46;
const ROW_H: i32 = 54;
const PAD: i32 = 14;
const MAX_H: i32 = 460;
const WM_MIXER_DATA: u32 = WM_APP + 1;

#[derive(Clone, Debug, PartialEq, Eq)]
struct MixerApp {
    id: u64,
    pids: Vec<u32>,
    name: String,
    vol: i32,
    muted: bool,
}

static SNAP: Mutex<Vec<MixerApp>> = Mutex::new(Vec::new());

struct ComGuard(bool);
impl ComGuard {
    fn enter() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn fnv1a(s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (h & !(1u64 << 63)).max(1)
}

fn read_sessions() -> Vec<MixerApp> {
    let _com = ComGuard::enter();
    let default = audio::default_device(false);
    let mut groups: Vec<(u64, bool, Vec<u32>, String, i32, bool)> = Vec::new();
    for (on_default, s) in audio::render_sessions(default) {
        let state = unsafe { s.GetState() }.ok();
        if state == Some(AudioSessionStateExpired) {
            continue;
        }
        let system = unsafe { s.IsSystemSoundsSession() }.0 == 0;
        if system && !on_default {
            continue;
        }
        let pid = if system { 0 } else { unsafe { s.GetProcessId() }.unwrap_or(0) };
        if !system && pid == 0 {
            continue;
        }
        let Ok(sav) = s.cast::<ISimpleAudioVolume>() else { continue };
        let vol = (unsafe { sav.GetMasterVolume() }.unwrap_or(1.0) * 100.0).round().clamp(0.0, 100.0) as i32;
        let muted = unsafe { sav.GetMute() }.map(|b| b.as_bool()).unwrap_or(false);
        let active = state == Some(AudioSessionStateActive);
        let exe = if system { String::new() } else { winrust_common::proc::exe_name(pid).unwrap_or_default() };
        let display = unsafe {
            s.GetDisplayName().ok().map(|p| {
                let txt = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0.cast()));
                txt
            })
        }
        .unwrap_or_default();
        let name = if system {
            t!("Системные звуки", "System sounds", pt: "Sons do sistema").to_string()
        } else if !display.is_empty() && !display.starts_with('@') {
            display
        } else if !exe.is_empty() {
            exe.strip_suffix(".exe").or_else(|| exe.strip_suffix(".EXE")).unwrap_or(&exe).to_string()
        } else {
            format!("PID {pid}")
        };
        let id = if system {
            0
        } else if !exe.is_empty() {
            fnv1a(&exe.to_lowercase())
        } else {
            (1u64 << 63) | u64::from(pid)
        };
        if let Some(g) = groups.iter_mut().find(|g| g.0 == id) {
            if !g.2.contains(&pid) {
                g.2.push(pid);
            }
            if !g.1 && active {
                g.1 = true;
                g.4 = vol;
                g.5 = muted;
            }
        } else {
            groups.push((id, active, vec![pid], name, vol, muted));
        }
    }
    let mut apps: Vec<MixerApp> = groups
        .into_iter()
        .map(|(id, _, mut pids, name, vol, muted)| {
            pids.sort_unstable();
            MixerApp { id, pids, name, vol, muted }
        })
        .collect();
    apps.sort_by(|a, b| (a.id != 0).cmp(&(b.id != 0)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    apps
}

struct ApplyCmd {
    id: u64,
    pids: Vec<u32>,
    vol: Option<i32>,
    mute: Option<bool>,
}

/// Single serialized worker for session volume/mute writes: coalesces rapid slider drags and avoids out-of-order races.
fn apply_session(id: u64, pids: Vec<u32>, vol: Option<i32>, mute: Option<bool>) {
    static WORKER: OnceLock<(Mutex<Vec<ApplyCmd>>, Condvar)> = OnceLock::new();
    let (lock, cv) = WORKER.get_or_init(|| {
        let pair = (Mutex::new(Vec::<ApplyCmd>::new()), Condvar::new());
        std::thread::spawn(|| {
            let _com = ComGuard::enter();
            let (lock, cv) = WORKER.get().unwrap();
            loop {
                let batch = {
                    let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while q.is_empty() {
                        q = cv.wait(q).unwrap_or_else(|e| e.into_inner());
                    }
                    std::mem::take(&mut *q)
                };
                let sessions = audio::render_sessions(audio::default_device(false));
                for cmd in batch {
                    let is_sys = cmd.pids == [0];
                    for (on_default, s) in &sessions {
                        let system = unsafe { s.IsSystemSoundsSession() }.0 == 0;
                        if is_sys {
                            if !system || !*on_default {
                                continue;
                            }
                        } else {
                            let pid = unsafe { s.GetProcessId() }.unwrap_or(0);
                            if system || !cmd.pids.contains(&pid) {
                                continue;
                            }
                        }
                        if let Ok(sav) = s.cast::<ISimpleAudioVolume>() {
                            if let Some(v) = cmd.vol {
                                let _ = unsafe { sav.SetMasterVolume(v.clamp(0, 100) as f32 / 100.0, null()) };
                            }
                            if let Some(m) = cmd.mute {
                                let _ = unsafe { sav.SetMute(m, null()) };
                            }
                        }
                    }
                }
            }
        });
        pair
    });
    let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = q.iter_mut().find(|c| c.id == id) {
        existing.pids = pids;
        if vol.is_some() {
            existing.vol = vol;
        }
        if mute.is_some() {
            existing.mute = mute;
        }
    } else {
        q.push(ApplyCmd { id, pids, vol, mute });
    }
    cv.notify_one();
}

struct Panel {
    hwnd: HWND,
    cx: i32,
    apps: Vec<MixerApp>,
    drag: Option<usize>, // index in apps (0 = master, 1.. = apps)
    hover_mute: Option<usize>,
    scroll: i32,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
    static CLASS_READY: Cell<bool> = const { Cell::new(false) };
}

fn row_count(apps: &[MixerApp]) -> usize {
    1 + apps.len() // row 0 = master volume
}

fn panel_height(n_rows: usize) -> i32 {
    (HEAD_H + n_rows as i32 * ROW_H + PAD).min(MAX_H)
}

fn track_rect(row_y: i32) -> RECT {
    RECT {
        left: crate::sc(PAD + 34),
        top: row_y + crate::sc(26),
        right: crate::sc(PANEL_W - PAD - 40),
        bottom: row_y + crate::sc(46),
    }
}

fn mute_rect(row_y: i32) -> RECT {
    RECT { left: crate::sc(PAD), top: row_y + crate::sc(22), right: crate::sc(PAD + 28), bottom: row_y + crate::sc(48) }
}

fn refresh_async(hw: HWND) {
    let h = hw as isize;
    std::thread::spawn(move || {
        let apps = read_sessions();
        *SNAP.lock().unwrap_or_else(|e| e.into_inner()) = apps;
        unsafe { PostMessageW(h as HWND, WM_MIXER_DATA, 0, 0) };
    });
}

pub(crate) unsafe fn close() {
    if let Some(p) = PANEL.take()
        && IsWindow(p.hwnd) != 0
    {
        DestroyWindow(p.hwnd);
    }
}

pub(crate) unsafe fn toggle(cx: i32) {
    if PANEL.with_borrow(|p| p.is_some()) {
        close();
        return;
    }
    crate::fly::close_now();
    let cls = crate::wide("WinRustVolumeMixer");
    let hi = GetModuleHandleW(null());
    if !CLASS_READY.replace(true) {
        RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(proc_),
            hInstance: hi,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: cls.as_ptr(),
            ..zeroed()
        });
    }
    let apps = SNAP.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let (pw, ph) = (crate::sc(PANEL_W), crate::sc(panel_height(row_count(&apps))));
    let (x, y) = position(cx, pw, ph);
    let mica = winrust_common::style::mica_enabled() && !crate::style().square();
    let hw = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED,
        cls.as_ptr(),
        null(),
        WS_POPUP,
        x,
        y,
        pw,
        ph,
        null_mut(),
        null_mut(),
        hi,
        null(),
    );
    if hw.is_null() {
        return;
    }
    SetLayeredWindowAttributes(hw, 0, if mica { 236 } else { 255 }, LWA_ALPHA);
    let pref = if crate::style().square() { DWMWCP_DONOTROUND } else { DWMWCP_ROUND };
    let _ = DwmSetWindowAttribute(hw, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &pref as *const _ as *const _, 4);
    let dark = (!crate::style().light()) as i32;
    let _ = DwmSetWindowAttribute(hw, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, &dark as *const _ as *const _, 4);
    winrust_common::style::set_blur(hw, mica);
    PANEL.set(Some(Panel { hwnd: hw, cx, apps, drag: None, hover_mute: None, scroll: 0 }));
    ShowWindow(hw, SW_SHOW);
    crate::force_fg(hw);
    refresh_async(hw);
}

unsafe fn position(cx: i32, pw: i32, ph: i32) -> (i32, i32) {
    let sw = GetSystemMetrics(SM_CXSCREEN);
    let x = (cx - pw / 2).clamp(crate::sc(8), (sw - pw - crate::sc(8)).max(crate::sc(8)));
    let y = crate::pop_y(ph);
    (x, y)
}

unsafe fn set_row_vol(p: &mut Panel, row: usize, x: i32) {
    let ry = crate::sc(HEAD_H) + row as i32 * crate::sc(ROW_H) - p.scroll;
    let tr = track_rect(ry);
    let w = (tr.right - tr.left).max(1);
    let pct = (((x - tr.left) * 100 + w / 2) / w).clamp(0, 100);
    if row == 0 {
        crate::status::set_volume(pct);
    } else if let Some(app) = p.apps.get_mut(row - 1)
        && app.vol != pct
    {
        app.vol = pct;
        if pct > 0 && app.muted {
            app.muted = false;
            apply_session(app.id, app.pids.clone(), Some(pct), Some(false));
        } else {
            apply_session(app.id, app.pids.clone(), Some(pct), None);
        }
    }
}

unsafe extern "system" fn proc_(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ACTIVATE if (wp & 0xFFFF) == WA_INACTIVE as usize => {
            close();
            0
        }
        WM_KEYDOWN if wp == VK_ESCAPE as usize => {
            close();
            0
        }
        WM_MIXER_DATA => {
            let fresh = SNAP.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let mut resize = None;
            PANEL.with_borrow_mut(|slot| {
                if let Some(p) = slot {
                    if p.drag.is_none() {
                        p.apps = fresh;
                    }
                    let ph = crate::sc(panel_height(row_count(&p.apps)));
                    resize = Some((p.cx, crate::sc(PANEL_W), ph));
                }
            });
            if let Some((cx, pw, ph)) = resize {
                let (x, y) = position(cx, pw, ph);
                SetWindowPos(h, HWND_TOPMOST, x, y, pw, ph, SWP_NOACTIVATE);
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp >> 16) as i16) as i32;
            PANEL.with_borrow_mut(|slot| {
                if let Some(p) = slot {
                    let content = row_count(&p.apps) as i32 * crate::sc(ROW_H);
                    let view = crate::sc(panel_height(row_count(&p.apps)) - HEAD_H - PAD);
                    let max_s = (content - view).max(0);
                    p.scroll = (p.scroll - delta / 3).clamp(0, max_s);
                }
            });
            InvalidateRect(h, null(), 0);
            0
        }
        WM_LBUTTONDOWN => {
            let (mx, my) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
            if my < crate::sc(HEAD_H) {
                return 0;
            }
            let mut captured = false;
            PANEL.with_borrow_mut(|slot| {
                let Some(p) = slot else { return };
                let n = row_count(&p.apps);
                for i in 0..n {
                    let ry = crate::sc(HEAD_H) + i as i32 * crate::sc(ROW_H) - p.scroll;
                    let mr = mute_rect(ry);
                    if mx >= mr.left && mx <= mr.right && my >= mr.top && my <= mr.bottom {
                        if i == 0 {
                            crate::status::toggle_mute();
                        } else if let Some(app) = p.apps.get_mut(i - 1) {
                            app.muted = !app.muted;
                            apply_session(app.id, app.pids.clone(), None, Some(app.muted));
                        }
                        return;
                    }
                    let tr = track_rect(ry);
                    if mx >= tr.left - crate::sc(6) && mx <= tr.right + crate::sc(6) && my >= tr.top && my <= tr.bottom
                    {
                        p.drag = Some(i);
                        set_row_vol(p, i, mx);
                        captured = true;
                        return;
                    }
                }
            });
            if captured {
                SetCapture(h);
            }
            InvalidateRect(h, null(), 0);
            0
        }
        WM_MOUSEMOVE => {
            let (mx, my) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
            let mut redraw = false;
            PANEL.with_borrow_mut(|slot| {
                let Some(p) = slot else { return };
                if let Some(row) = p.drag {
                    set_row_vol(p, row, mx);
                    redraw = true;
                    return;
                }
                let mut hm = None;
                if my >= crate::sc(HEAD_H) {
                    for i in 0..row_count(&p.apps) {
                        let ry = crate::sc(HEAD_H) + i as i32 * crate::sc(ROW_H) - p.scroll;
                        let mr = mute_rect(ry);
                        if mx >= mr.left && mx <= mr.right && my >= mr.top && my <= mr.bottom {
                            hm = Some(i);
                            break;
                        }
                    }
                }
                if p.hover_mute != hm {
                    p.hover_mute = hm;
                    redraw = true;
                }
            });
            if redraw {
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_CAPTURECHANGED => {
            PANEL.with_borrow_mut(|slot| {
                if let Some(p) = slot {
                    p.drag = None;
                }
            });
            0
        }
        WM_DESTROY => {
            PANEL.with_borrow_mut(|slot| {
                if slot.as_ref().is_some_and(|p| p.hwnd == h) {
                    *slot = None;
                }
            });
            0
        }
        WM_LBUTTONUP => {
            PANEL.with_borrow_mut(|slot| {
                if let Some(p) = slot
                    && p.drag.take().is_some()
                {
                    ReleaseCapture();
                }
            });
            0
        }
        WM_PAINT => {
            paint(h);
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

unsafe fn mkfont(px: i32, weight: i32, face: &str) -> HFONT {
    let f = crate::wide(face);
    CreateFontW(-crate::sc(px), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, f.as_ptr())
}

thread_local! {
    static MIXER_FONTS: RefCell<Option<(i32, &'static str, &'static str, [HFONT; 3])>> = const { RefCell::new(None) };
}

unsafe fn cached_fonts() -> (HFONT, HFONT, HFONT) {
    let dpi = crate::sc(96);
    let ui = winrust_common::style::ui_face();
    let ico = winrust_common::style::icon_face();
    MIXER_FONTS.with_borrow_mut(|slot| {
        if let Some((d, u, i, fs)) = *slot
            && d == dpi
            && u == ui
            && i == ico
        {
            return (fs[0], fs[1], fs[2]);
        }
        if let Some((_, _, _, old)) = slot.take() {
            for f in old {
                DeleteObject(f);
            }
        }
        let fs = [mkfont(14, 600, ui), mkfont(13, 400, ui), mkfont(15, 400, ico)];
        *slot = Some((dpi, ui, ico, fs));
        (fs[0], fs[1], fs[2])
    })
}

unsafe fn paint(h: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let wdc = BeginPaint(h, &mut ps);
    let mut cr: RECT = zeroed();
    GetClientRect(h, &mut cr);
    let dc = CreateCompatibleDC(wdc);
    let bmp = CreateCompatibleBitmap(wdc, cr.right.max(1), cr.bottom.max(1));
    let old = SelectObject(dc, bmp);
    let p = crate::pal();
    crate::fill(dc, cr, p.bg, 0);
    winrust_common::style::backdrop(dc, cr, crate::sc(100) as f32 / 100.0);
    let border = CreateSolidBrush(p.line);
    FrameRect(dc, &cr, border);
    DeleteObject(border);
    SetBkMode(dc, TRANSPARENT as i32);

    let (f_head, f_txt, f_ico) = cached_fonts();
    let of = SelectObject(dc, f_head);

    let title = t!("Микшер громкости", "Volume mixer", pt: "Mixer de volume");
    let head_r =
        RECT { left: crate::sc(PAD), top: crate::sc(10), right: cr.right - crate::sc(PAD), bottom: crate::sc(38) };
    crate::text(dc, title, head_r, p.text, DT_LEFT);
    crate::fill(
        dc,
        RECT {
            left: crate::sc(PAD),
            top: crate::sc(HEAD_H - 2),
            right: cr.right - crate::sc(PAD),
            bottom: crate::sc(HEAD_H - 1),
        },
        p.line,
        0,
    );

    let (mvol, mmuted) = crate::VOL.get();
    let out_name = crate::status::OUTPUT_NAME.with_borrow(|s| {
        if s.is_empty() {
            t!("Выход по умолчанию", "Default output", pt: "Saída padrão").to_string()
        } else {
            s.clone()
        }
    });

    PANEL.with_borrow(|slot| {
        let Some(st) = slot else { return };
        let clip_r = CreateRectRgn(0, crate::sc(HEAD_H), cr.right, cr.bottom - crate::sc(4));
        SelectClipRgn(dc, clip_r);
        let rows: Vec<(String, i32, bool)> = std::iter::once((out_name, mvol.max(0), mmuted))
            .chain(st.apps.iter().map(|a| (a.name.clone(), a.vol, a.muted)))
            .collect();
        for (i, (name, vol, muted)) in rows.iter().enumerate() {
            let ry = crate::sc(HEAD_H) + i as i32 * crate::sc(ROW_H) - st.scroll;
            if ry + crate::sc(ROW_H) < crate::sc(HEAD_H) || ry > cr.bottom {
                continue;
            }
            SelectObject(dc, f_txt);
            let nr = RECT {
                left: crate::sc(PAD + 34),
                top: ry + crate::sc(4),
                right: cr.right - crate::sc(PAD),
                bottom: ry + crate::sc(24),
            };
            crate::text(dc, name, nr, if i == 0 { p.accent } else { p.text }, DT_LEFT | DT_END_ELLIPSIS);

            let mr = mute_rect(ry);
            if st.hover_mute == Some(i) {
                crate::fill(dc, mr, p.hover, crate::sc(6));
            }
            SelectObject(dc, f_ico);
            let glyph = if *muted || *vol == 0 {
                "\u{E74F}"
            } else if *vol < 35 {
                "\u{E993}"
            } else {
                "\u{E767}"
            };
            crate::text(dc, glyph, mr, if *muted { crate::bad() } else { p.text }, DT_CENTER);

            let tr = track_rect(ry);
            let mid = (tr.top + tr.bottom) / 2;
            let bar_h = crate::sc(4).max(3);
            let rail = RECT { left: tr.left, top: mid - bar_h / 2, right: tr.right, bottom: mid + bar_h / 2 };
            crate::fill(dc, rail, crate::mix(p.bg, p.text, 0.18), bar_h);
            let fw = ((tr.right - tr.left) * (*vol).clamp(0, 100)) / 100;
            if fw > 0 {
                let fill_r = RECT { right: tr.left + fw, ..rail };
                crate::fill(dc, fill_r, if *muted { p.dim } else { p.accent }, bar_h);
            }
            let kx = tr.left + fw;
            let kr = crate::sc(6);
            crate::fill(dc, RECT { left: kx - kr, top: mid - kr, right: kx + kr, bottom: mid + kr }, p.text, kr * 2);

            SelectObject(dc, f_txt);
            let pr = RECT {
                left: tr.right + crate::sc(4),
                top: tr.top,
                right: cr.right - crate::sc(PAD),
                bottom: tr.bottom,
            };
            crate::text(dc, &format!("{vol}%"), pr, p.dim, DT_RIGHT);
        }
        SelectClipRgn(dc, null_mut());
        DeleteObject(clip_r);
    });

    BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
    SelectObject(dc, of);
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    EndPaint(h, &ps);
}
