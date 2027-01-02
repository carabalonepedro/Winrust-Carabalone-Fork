//! Optional Liquid Glass (Rust Glass / wgpu) theme engine for topbar.
//! Lazy-loaded ONLY when `Style::Liquid` is selected: zero GPU/RAM overhead on default Mica/Acrylic themes.
//! Switching back to any native theme calls `stop()` and releases 100% of GPU resources immediately.
#![allow(unsafe_op_in_unsafe_fn)]
use rust_glass::headless::Headless;
use rust_glass::prelude::*;
use std::{
    mem::zeroed,
    ptr::{null, null_mut},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU32, Ordering::Relaxed},
        mpsc::{SyncSender, sync_channel},
    },
};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

struct Job {
    hwnd: isize,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    ppp: f32,
    radius: f32,
    light: bool,
}

struct Rendered {
    w: u32,
    h: u32,
    bgra: Vec<u8>,
}

struct Scene {
    img: Option<ImageId>,
    next: Option<(u32, u32, Vec<u8>)>,
    w: f32,
    h: f32,
    radius: f32,
    light: bool,
}

impl App for Scene {
    fn update(&mut self, ctx: &mut Context, _: &FrameInfo) {
        if let Some((w, h, px)) = self.next.take() {
            if let Some(old) = self.img.take() {
                ctx.remove_image(old);
            }
            self.img = Some(ctx.add_image(w, h, px));
        }
        ctx.theme.dark = !self.light;
        ctx.theme.adaptive = false;
        ctx.theme.glass_tint = if self.light { 0.28 } else { 0.36 };
        let s = ctx.screen;
        let whole = rect(0.0, 0.0, 1.0, 1.0);
        if let Some(id) = self.img {
            ctx.background().image(s.expand(48.0), 0.0, id, whole, Color::WHITE);
            ctx.background().image(s, 0.0, id, whole, Color::WHITE);
        }
        let ppp = ctx.pixels_per_point.max(0.5);
        let mut m = Material::REGULAR;
        m.shadow = 0.0;
        m.light_spill = 0.0;
        Panel::new("bar_glass", rect(0.0, 0.0, self.w / ppp, self.h / ppp))
            .corner(Corner::Radius(self.radius / ppp))
            .material(m)
            .padding(0.0)
            .show(ctx, |_| {});
    }
}

static TX: Mutex<Option<SyncSender<Job>>> = Mutex::new(None);
static EPOCH: AtomicU32 = AtomicU32::new(0);
static STATE: AtomicU8 = AtomicU8::new(0); // 0 = idle, 1 = warming, 2 = ready, 3 = failed
static READY: AtomicBool = AtomicBool::new(false);
static LAST_FRAME: Mutex<Option<Rendered>> = Mutex::new(None);
static LAST_CAPTURE_MS: AtomicU32 = AtomicU32::new(0);
static AFFINITY_HWND: AtomicIsize = AtomicIsize::new(0);

/// Captures the desktop rectangle behind the bar off the UI thread so WM_PAINT never stalls on BitBlt.
unsafe fn capture_desktop_rgba(x: i32, y: i32, w: i32, h: i32) -> Option<Vec<u8>> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let scr = GetDC(null_mut());
    if scr.is_null() {
        return None;
    }
    let mem = CreateCompatibleDC(scr);
    let mut bmi: BITMAPINFO = zeroed();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..zeroed()
    };
    let mut bits: *mut std::ffi::c_void = null_mut();
    let dib = CreateDIBSection(scr, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    let out = if !dib.is_null() && !bits.is_null() {
        let old = SelectObject(mem, dib);
        BitBlt(mem, 0, 0, w, h, scr, x, y, SRCCOPY);
        GdiFlush();
        let len = w as usize * h as usize * 4;
        let mut rgba = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
        for px in rgba.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            px[3] = 255;
        }
        SelectObject(mem, old);
        Some(rgba)
    } else {
        None
    };
    if !dib.is_null() {
        DeleteObject(dib);
    }
    DeleteDC(mem);
    ReleaseDC(null_mut(), scr);
    out
}

pub(crate) fn enabled() -> bool {
    crate::style() == winrust_common::style::Style::Liquid
}

pub(crate) fn sync() {
    if enabled() {
        warm();
    } else {
        stop();
    }
}

/// Starts the headless wgpu worker in the background ONLY when `Style::Liquid` is active.
pub(crate) fn warm() {
    if !enabled() || STATE.compare_exchange(0, 1, Relaxed, Relaxed).is_err() {
        return;
    }
    let (tx, rx) = sync_channel::<Job>(2);
    let mine = {
        let mut slot = TX.lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(tx);
        EPOCH.load(Relaxed)
    };
    std::thread::spawn(move || {
        // Keep OBS Vulkan layers out of the glass renderer (#4864).
        rust_glass::avoid_vulkan();
        let Ok(mut hl) = Headless::new(64, 64, 1.0) else {
            if EPOCH.load(Relaxed) == mine {
                STATE.store(3, Relaxed);
            }
            return;
        };
        hl.set_full_redraw(true);
        let mut scene = Scene { img: None, next: None, w: 64.0, h: 64.0, radius: 10.0, light: false };
        hl.step(&mut scene, 1.0 / 60.0, &[]);
        if EPOCH.load(Relaxed) != mine {
            return;
        }
        READY.store(true, Relaxed);
        STATE.store(2, Relaxed);
        unsafe {
            let bar = crate::BAR.load(Relaxed) as HWND;
            if !bar.is_null() && IsWindowVisible(bar) != 0 {
                InvalidateRect(bar, null(), 0);
            }
        }
        while let Ok(mut job) = rx.recv() {
            if EPOCH.load(Relaxed) != mine {
                break;
            }
            while let Ok(newer) = rx.try_recv() {
                job = newer;
            }
            if hl.is_lost() {
                scene.img = None;
                if hl.recover().is_err() {
                    break;
                }
            }
            let Some(bg_rgba) = (unsafe { capture_desktop_rgba(job.x, job.y, job.w as i32, job.h as i32) }) else {
                continue;
            };
            hl.resize(job.w, job.h, job.ppp);
            scene.next = Some((job.w, job.h, bg_rgba));
            scene.w = job.w as f32;
            scene.h = job.h as f32;
            scene.radius = job.radius;
            scene.light = job.light;
            hl.step(&mut scene, 1.0 / 60.0, &[]);
            if hl.is_lost() {
                continue;
            }
            let mut rgba = hl.pixels();
            if rgba.len() == job.w as usize * job.h as usize * 4 {
                // Convert RGBA8 -> BGRA8 for GDI StretchDIBits
                for px in rgba.as_chunks_mut::<4>().0 {
                    px.swap(0, 2);
                }
                *LAST_FRAME.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(Rendered { w: job.w, h: job.h, bgra: rgba });
                unsafe {
                    let h = job.hwnd as HWND;
                    if !h.is_null() && IsWindowVisible(h) != 0 {
                        InvalidateRect(h, null(), 0);
                    }
                }
            }
        }
        if EPOCH.load(Relaxed) == mine {
            READY.store(false, Relaxed);
            STATE.store(0, Relaxed);
            *TX.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    });
}

/// Immediately drops the wgpu worker, restores normal window capture affinity, and frees all Liquid Glass buffers.
pub(crate) fn stop() {
    let mut slot = TX.lock().unwrap_or_else(|e| e.into_inner());
    if slot.take().is_some() || STATE.load(Relaxed) != 0 {
        EPOCH.fetch_add(1, Relaxed);
    }
    READY.store(false, Relaxed);
    STATE.store(0, Relaxed);
    LAST_FRAME.lock().unwrap_or_else(|e| e.into_inner()).take();
    LAST_CAPTURE_MS.store(0, Relaxed);
    let prev = AFFINITY_HWND.swap(0, Relaxed);
    if prev != 0 {
        unsafe {
            let h = prev as HWND;
            if IsWindow(h) != 0 {
                let _ = SetWindowDisplayAffinity(h, WDA_NONE);
            }
        }
    }
}

/// Submits a throttled render job to the off-UI worker (capture + wgpu refraction both run off the UI thread).
unsafe fn request_frame(hwnd: HWND, w: i32, h: i32) {
    if !READY.load(Relaxed) || w <= 0 || h <= 0 {
        return;
    }
    let now = (crate::now_ms() & 0xFFFF_FFFF) as u32;
    let prev = LAST_CAPTURE_MS.load(Relaxed);
    if prev != 0 && now.wrapping_sub(prev) < 350 {
        return;
    }
    LAST_CAPTURE_MS.store(now, Relaxed);

    // Exclude the bar from desktop capture once so the worker's BitBlt sees what is behind it without flicker.
    let raw = hwnd as isize;
    if AFFINITY_HWND.load(Relaxed) != raw {
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        AFFINITY_HWND.store(raw, Relaxed);
    }
    let mut wr: RECT = zeroed();
    if GetWindowRect(hwnd, &mut wr) == 0 {
        return;
    }
    if let Some(tx) = TX.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = tx.try_send(Job {
            hwnd: raw,
            x: wr.left,
            y: wr.top,
            w: w as u32,
            h: h as u32,
            ppp: crate::SCALE.get().max(1.0),
            radius: crate::sc(10) as f32,
            light: crate::style().light(),
        });
    }
}

/// Paints the cached Liquid Glass frame onto `dc` if available; returns true if painted.
pub(crate) unsafe fn paint_bg(hwnd: HWND, dc: HDC, w: i32, h: i32) -> bool {
    if !enabled() {
        return false;
    }
    if STATE.load(Relaxed) == 0 {
        warm();
    }
    request_frame(hwnd, w, h);
    let guard = LAST_FRAME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(frame) = guard.as_ref() else { return false };
    if frame.w != w as u32 || frame.h != h as u32 {
        return false;
    }
    let mut bmi: BITMAPINFO = zeroed();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..zeroed()
    };
    StretchDIBits(dc, 0, 0, w, h, 0, 0, w, h, frame.bgra.as_ptr().cast(), &bmi, DIB_RGB_COLORS, SRCCOPY);
    true
}
