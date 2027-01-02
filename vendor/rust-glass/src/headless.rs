//! Runs an app without a window: scripted input, fixed time steps, pixels
//! back. Use it for tests and to render screenshots.

use std::sync::atomic::Ordering;

use crate::app::{App, FrameInfo, FrameTimes, Peaks, run_ui};
use crate::context::Context;
use crate::geometry::{Vec2, vec2};
use crate::gpu::{Gpu, Renderer};
use crate::input::Event;

const TARGET_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Clamps target dimensions to `1..=max_dim.max(1)` and replaces non-finite or
/// tiny `pixels_per_point` values so texture creation and `size_points()` stay
/// valid.
fn clamp_size_and_ppp(width: u32, height: u32, pixels_per_point: f32, max_dim: u32) -> (u32, u32, f32) {
    let max = max_dim.max(1);
    let ppp = if pixels_per_point.is_finite() { pixels_per_point.max(0.5) } else { 1.0 };
    (width.clamp(1, max), height.clamp(1, max), ppp)
}

/// Returns `(bytes_per_row, staging_buffer_bytes, output_rgba_bytes)` for an
/// RGBA8 readback using 64-bit checked arithmetic, or `None` on zero dimensions
/// or overflow.
fn pixel_layout(w: u32, h: u32) -> Option<(u32, u64, usize)> {
    if w == 0 || h == 0 {
        return None;
    }
    let row_bytes = (w as u64).checked_mul(4)?;
    let aligned_row = row_bytes.checked_next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as u64)?;
    let bytes_per_row = u32::try_from(aligned_row).ok()?;
    let buf_size = aligned_row.checked_mul(h as u64)?;
    let _ = usize::try_from(buf_size).ok()?;
    let out_len = usize::try_from(row_bytes.checked_mul(h as u64)?).ok()?;
    Some((bytes_per_row, buf_size, out_len))
}

fn create_target(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("headless"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: TARGET_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// An app host without a window, for tests and screenshots.
///
/// It still needs a GPU. Time only moves when you call [`Headless::step`].
pub struct Headless {
    /// The window state, for reading what widgets did.
    pub ctx: Context,
    gpu: Gpu,
    renderer: Renderer,
    target: wgpu::Texture,
    view: wgpu::TextureView,
    size: (u32, u32),
    ppp: f32,
    time: f64,
    /// Timings of the last frame.
    pub info: FrameInfo,
    peaks: Peaks,
    full_redraw: Option<bool>,
    half_resolution: Option<bool>,
}

impl Headless {
    /// Creates a host that renders `width` by `height` pixels at
    /// `pixels_per_point`.
    ///
    /// # Errors
    ///
    /// Returns an error when no graphics adapter is available.
    pub fn new(width: u32, height: u32, pixels_per_point: f32) -> Result<Self, String> {
        let gpu = Gpu::headless()?;
        let (width, height, ppp) =
            clamp_size_and_ppp(width, height, pixels_per_point, gpu.device.limits().max_texture_dimension_2d);
        let renderer = Renderer::new(&gpu, TARGET_FORMAT);
        let mut ctx = Context::new();
        ctx.quality = crate::Quality::Full;
        let target = create_target(&gpu.device, width, height);
        Ok(Self {
            ctx,
            gpu,
            renderer,
            view: target.create_view(&Default::default()),
            target,
            size: (width, height),
            ppp,
            time: 0.0,
            info: FrameInfo::default(),
            peaks: Peaks::default(),
            full_redraw: None,
            half_resolution: None,
        })
    }

    /// Returns `true` when the underlying GPU device has been lost (for
    /// example after a driver update, TDR reset, or sleep/wake). Call
    /// [`Self::recover`] to recreate it.
    pub fn is_lost(&self) -> bool {
        self.gpu.lost.load(Ordering::Relaxed)
    }

    /// Rebuilds the GPU device, renderer, and off-screen target after a device
    /// loss. Images uploaded on the old device are cleared and must be
    /// re-added by the app on subsequent frames.
    ///
    /// # Errors
    ///
    /// Returns an error when no graphics adapter or device can be created.
    pub fn recover(&mut self) -> Result<(), String> {
        let next = self.renderer.next_image();
        let gpu = Gpu::headless()?;
        let (width, height, ppp) =
            clamp_size_and_ppp(self.size.0, self.size.1, self.ppp, gpu.device.limits().max_texture_dimension_2d);
        let mut renderer = Renderer::new(&gpu, TARGET_FORMAT);
        renderer.restore_images(&[], next);
        if let Some(on) = self.full_redraw {
            renderer.set_full_redraw(on);
        }
        if let Some(on) = self.half_resolution {
            renderer.set_half_resolution(on);
        }
        let target = create_target(&gpu.device, width, height);
        let view = target.create_view(&Default::default());
        let old_renderer = std::mem::replace(&mut self.renderer, renderer);
        let old_view = std::mem::replace(&mut self.view, view);
        let old_target = std::mem::replace(&mut self.target, target);
        let old_gpu = std::mem::replace(&mut self.gpu, gpu);
        drop((old_renderer, old_view, old_target, old_gpu));
        self.size = (width, height);
        self.ppp = ppp;
        self.ctx.text.rebuild();
        self.info = FrameInfo::default();
        self.peaks = Peaks::default();
        Ok(())
    }

    /// Returns the clamped physical pixel size of the off-screen target.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Changes the size of the frame and the pixels per point. Added for WinRust, which renders one
    /// glass surface after another, each at its own size, with one GPU device.
    pub fn resize(&mut self, width: u32, height: u32, pixels_per_point: f32) {
        let (width, height, ppp) =
            clamp_size_and_ppp(width, height, pixels_per_point, self.gpu.device.limits().max_texture_dimension_2d);
        self.ppp = ppp;
        if (width, height) == self.size {
            return;
        }
        if self.is_lost() {
            self.size = (width, height);
            return;
        }
        self.target = create_target(&self.gpu.device, width, height);
        self.view = self.target.create_view(&Default::default());
        self.size = (width, height);
        self.renderer.set_full_redraw(true);
    }

    /// Returns the name and backend of the GPU in use.
    pub fn describe(&self) -> String {
        self.gpu.describe()
    }

    fn size_points(&self) -> Vec2 {
        vec2(self.size.0 as f32, self.size.1 as f32) / self.ppp
    }

    /// Advances time by `dt` seconds, runs one frame of `app` with `events` and
    /// renders it.
    pub fn step(&mut self, app: &mut dyn App, dt: f64, events: &[Event]) {
        self.time += dt;
        if self.is_lost() {
            return;
        }
        let size = self.size_points();
        let t0 = std::time::Instant::now();
        run_ui(&mut self.ctx, app, &self.info, size, self.ppp, self.time, events);
        self.info.ui_ms = t0.elapsed().as_secs_f32() * 1000.0;
        for u in self.ctx.uploads.drain(..) {
            self.renderer.add_image(u.w, u.h, &u.rgba);
        }
        self.renderer.upload_atlas(&mut self.ctx.text);
        for id in self.ctx.removed_images.drain(..) {
            self.renderer.remove_image(id);
        }
        let view = &self.view;
        let t1 = std::time::Instant::now();
        self.renderer.render(&self.ctx.paint.data, view, self.size.0, self.size.1);
        self.info.encode_ms = t1.elapsed().as_secs_f32() * 1000.0;
        let _ = self.gpu.device.poll(wgpu::PollType::wait_indefinitely());
        let stats = self.renderer.poll_stats();
        self.ctx.apply_stats(stats);
        self.info.gpu = self.renderer.frame_stats;
        let last = FrameTimes {
            ui_ms: self.info.ui_ms,
            encode_ms: self.info.encode_ms,
            gpu_ms: self.info.gpu.gpu_ms_last,
            interval_ms: (dt * 1000.0) as f32,
        };
        self.info.last = last;
        self.info.peak = self.peaks.add(self.time, last);
    }

    /// Runs frames of 1/60 second until nothing animates any more, for at most
    /// `max` seconds. Frames asked for later with
    /// [`Context::request_repaint_after`](crate::Context::request_repaint_after)
    /// count too, as long as they fall before the end.
    pub fn settle(&mut self, app: &mut dyn App, max: f64) {
        let end = self.time + max;
        let mut quiet = 0;
        while self.time < end && quiet < 6 && !self.is_lost() {
            self.step(app, 1.0 / 60.0, &[]);
            let waiting = self.ctx.repaint_deadline().is_some_and(|at| at <= end);
            quiet = if self.ctx.wants_repaint() || waiting { 0 } else { quiet + 1 };
        }
    }

    /// Draws every frame in full when `on`, instead of only the part that
    /// changed. Use it to time how long a whole frame takes.
    pub fn set_full_redraw(&mut self, on: bool) {
        self.full_redraw = Some(on);
        self.renderer.set_full_redraw(on);
    }

    /// Draws the inside of large blurred glass at half resolution when `on`,
    /// the default. Turn it off to compare with a frame drawn at full
    /// resolution everywhere.
    pub fn set_half_resolution(&mut self, on: bool) {
        self.half_resolution = Some(on);
        self.renderer.set_half_resolution(on);
    }

    /// Returns `true` if the last frame was drawn only in part, because the
    /// rest did not change.
    pub fn last_frame_partial(&self) -> bool {
        let (w, h) = (self.size.0.next_multiple_of(32) as u64, self.size.1.next_multiple_of(32) as u64);
        self.info.gpu.redrawn_px < w * h
    }

    /// Returns the pixels of the last frame, row by row, in RGBA order with 8
    /// bits per channel.
    pub fn pixels(&self) -> Vec<u8> {
        if self.is_lost() {
            return Vec::new();
        }
        let (w, h) = self.size;
        let Some((row, buf_size, out_len)) = pixel_layout(w, h) else {
            return Vec::new();
        };
        let buf = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pixels"),
            size: buf_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.gpu.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            self.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.gpu.queue.submit([enc.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.gpu.device.poll(wgpu::PollType::wait_indefinitely());
        if self.is_lost() {
            return Vec::new();
        }
        let row_bytes = (w as usize) * 4;
        let row_stride = row as usize;
        let mut out = Vec::with_capacity(out_len);
        if let Ok(view) = buf.slice(..).get_mapped_range() {
            for y in 0..h as usize {
                let a = y * row_stride;
                out.extend_from_slice(&view[a..a + row_bytes]);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_size_and_ppp_handles_zero_oversized_and_bad_ppp() {
        assert_eq!(clamp_size_and_ppp(0, 0, 1.0, 8192), (1, 1, 1.0));
        assert_eq!(clamp_size_and_ppp(100, 0, 2.0, 8192), (100, 1, 2.0));
        assert_eq!(clamp_size_and_ppp(16384, 32768, 1.5, 8192), (8192, 8192, 1.5));
        assert_eq!(clamp_size_and_ppp(800, 600, 0.0, 8192), (800, 600, 0.5));
        assert_eq!(clamp_size_and_ppp(800, 600, -2.5, 8192), (800, 600, 0.5));
        assert_eq!(clamp_size_and_ppp(800, 600, f32::NAN, 8192), (800, 600, 1.0));
        assert_eq!(clamp_size_and_ppp(800, 600, f32::INFINITY, 8192), (800, 600, 1.0));
        assert_eq!(clamp_size_and_ppp(800, 600, f32::NEG_INFINITY, 8192), (800, 600, 1.0));
        assert_eq!(clamp_size_and_ppp(50, 50, 1.0, 0), (1, 1, 1.0));
    }

    #[test]
    fn pixel_layout_handles_alignment_zero_and_u32_overflow() {
        assert_eq!(pixel_layout(0, 10), None);
        assert_eq!(pixel_layout(10, 0), None);
        assert_eq!(pixel_layout(1, 1), Some((256, 256, 4)));
        assert_eq!(pixel_layout(64, 2), Some((256, 512, 512)));
        assert_eq!(pixel_layout(65, 10), Some((512, 5120, 2600)));
        assert_eq!(pixel_layout(u32::MAX, 1), None);
        assert_eq!(pixel_layout(1 << 30, 1), None);
        // 32768 * 32768 * 4 == 2^32, which overflows u32 to 0.
        #[cfg(target_pointer_width = "64")]
        assert_eq!(pixel_layout(32768, 32768), Some((131_072, 4_294_967_296, 4_294_967_296)));
    }
}
