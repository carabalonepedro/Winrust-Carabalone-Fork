//! Pixel rectangles, glass backdrop reach, capture merging, and hashing helpers.

use super::{HALF_BLUR, HALF_MIN, MIPS, PAD};
use crate::paint::{DrawData, GlassInst, ShapeInst};

#[derive(Clone, Copy, Debug)]
pub(super) struct Px {
    pub(super) x0: f32,
    pub(super) y0: f32,
    pub(super) x1: f32,
    pub(super) y1: f32,
}

impl Px {
    pub(super) const NONE: Px = Px { x0: 1e9, y0: 1e9, x1: -1e9, y1: -1e9 };
    pub(super) fn new(a: [f32; 4]) -> Self {
        Self { x0: a[0], y0: a[1], x1: a[2], y1: a[3] }
    }
    pub(super) fn union(&self, o: &Px) -> Px {
        if self.empty() {
            return *o;
        }
        if o.empty() {
            return *self;
        }
        Px { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }
    pub(super) fn intersect(&self, o: &Px) -> Px {
        if self.empty() || o.empty() {
            return Px::NONE;
        }
        Px { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }
    pub(super) fn grow(&self, v: f32) -> Px {
        Px { x0: self.x0 - v, y0: self.y0 - v, x1: self.x1 + v, y1: self.y1 + v }
    }
    pub(super) fn empty(&self) -> bool {
        !(self.x1 > self.x0 && self.y1 > self.y0)
    }
    pub(super) fn intersects(&self, o: &Px) -> bool {
        !self.intersect(o).empty()
    }
    pub(super) fn area(&self) -> f32 {
        if self.empty() { 0.0 } else { (self.x1 - self.x0) * (self.y1 - self.y0) }
    }
    /// Grown outwards to multiples of `step`.
    pub(super) fn align(&self, step: f32) -> Px {
        Px {
            x0: (self.x0 / step).floor() * step,
            y0: (self.y0 / step).floor() * step,
            x1: (self.x1 / step).ceil() * step,
            y1: (self.y1 / step).ceil() * step,
        }
    }
}

/// A rectangle of the scene captured for glass to read, and the first level
/// of the blur chain its glass reads. A capture that starts at level 1 skips
/// the full size copy: its first level is filtered from the scene directly.
#[derive(Clone, Copy, Debug)]
pub(super) struct Capture {
    pub(super) rect: Px,
    pub(super) first: u32,
}

/// Adds `c` to a list of captures, merged with the ones it touches. Glass far
/// apart gets separate captures, so two small controls in opposite corners do
/// not copy the whole window between them.
pub(super) fn add_capture(list: &mut Vec<Capture>, c: Capture) {
    let mut c = c;
    while let Some(i) = list.iter().position(|o| o.rect.grow(PAD as f32).intersects(&c.rect)) {
        let o = list.swap_remove(i);
        c = Capture { rect: c.rect.union(&o.rect), first: c.first.min(o.first) };
    }
    list.push(c);
}

/// The first level of the blur chain a glass element reads: 1 for glass
/// blurred by enough that the shader never reads the sharp backdrop, and 0
/// for clear glass. `probe` is the rectangle its backdrop is measured in, if
/// it is measured.
pub(super) fn first_level(g: &GlassInst, probe: Option<[f32; 4]>) -> u32 {
    // Every lookup of the shader blurs by at least 0.45 of the radius, at the
    // rim, and only a blur under 4 / 3 pixels reads the sharp level.
    if g.blur * 0.45 < 1.5 {
        return 0;
    }
    // The measurement reads the sharp level for rectangles under 16 pixels.
    match probe {
        Some(r) if (r[2] - r[0]).max(r[3] - r[1]) < 16.0 => 0,
        _ => 1,
    }
}

/// The mip level a glass element reads its blur from, and how far around its
/// body it reads the backdrop.
pub(super) fn glass_reach(g: &GlassInst, b: &Px, probe: bool, ppp: f32) -> (u32, f32) {
    let half = (b.x1 - b.x0).min(b.y1 - b.y0) * 0.5;
    let mut r = g.blur;
    if g.light_spill > 0.0 {
        r = r.max(14.0 * ppp);
    }
    if g.shadow > 0.0 && g.shadow_tint > 0.0 {
        r = r.max((half * 1.6).max(10.0 * ppp));
    }
    if g.dark_edge > 0.0 {
        r = r.max((half * 0.85).max(6.0 * ppp));
    }
    let mut lod = (1.0 + r * 0.75).log2().ceil();
    if probe {
        lod = lod.max(((b.x1 - b.x0).max(b.y1 - b.y0) / 8.0).log2().ceil().min(4.0));
    }
    let lod = lod.clamp(0.0, (MIPS - 1) as f32) as u32;
    // How far the lens moves a sample away from the pixel: the outward bend,
    // the inner bend where its side flips, and the pinch, all spread by the
    // rainbow of dispersion.
    let bend = (g.outer_amount + g.inner_amount + 1.6 * g.pinch) * (1.0 + g.dispersion.abs());
    // Four texels of the blur level: the blur chain reads a little past the
    // edge of a capture, and glass must not see what lies beyond it.
    let reach = 4.0 * (1u32 << lod) as f32 + g.inner_height * 0.8 + bend + 6.0 * ppp;
    (lod, reach)
}

/// The inside of a glass element that can be drawn at half resolution, in
/// whole pixels: the part of its body where nothing changes faster than the
/// blur. The lens, rim, edge band and dark line all live in the margin left
/// around it.
pub(super) fn interior(data: &DrawData, g: &GlassInst, ppp: f32) -> Option<Px> {
    if g.shape_count != 1 || g.blur < HALF_BLUR || g.opacity <= 0.0 {
        return None;
    }
    let s = data.gshapes.get(g.shape_start as usize)?;
    let curve = g.inner_height.max(g.outer_height).max(g.pinch_width).max(2.0 * ppp);
    let inset = curve + 8.0 * g.rim_width.max(0.9) + 4.0 * ppp + 0.3 * s.radius[0].max(s.radius[1]);
    let r = Px {
        x0: (s.center[0] - s.half[0] + inset).ceil(),
        y0: (s.center[1] - s.half[1] + inset).ceil(),
        x1: (s.center[0] + s.half[0] - inset).floor(),
        y1: (s.center[1] + s.half[1] - inset).floor(),
    };
    (r.x1 - r.x0 >= HALF_MIN && r.y1 - r.y0 >= HALF_MIN).then_some(r)
}

/// The body of a glass element: the union of its shapes.
pub(super) fn glass_body(data: &DrawData, g: &GlassInst) -> Px {
    let mut body = Px::NONE;
    for s in &data.gshapes[g.shape_start as usize..(g.shape_start + g.shape_count) as usize] {
        body = body.union(&Px {
            x0: s.center[0] - s.half[0],
            y0: s.center[1] - s.half[1],
            x1: s.center[0] + s.half[0],
            y1: s.center[1] + s.half[1],
        });
    }
    body
}

/// Where a shape can draw, before its clip.
pub(super) fn shape_extent(s: &ShapeInst) -> Px {
    let e = s.soft * 2.5 + s.stroke + 1.0;
    Px {
        x0: s.rect[0].min(s.rect[2]) - e,
        y0: s.rect[1].min(s.rect[3]) - e,
        x1: s.rect[0].max(s.rect[2]) + e,
        y1: s.rect[1].max(s.rect[3]) + e,
    }
}

/// FNV-1a over 32 bit words.
pub(super) fn hash_bytes(h: u64, bytes: &[u8]) -> u64 {
    let mut h = h;
    for w in bytes.chunks(4) {
        let mut v = [0u8; 4];
        v[..w.len()].copy_from_slice(w);
        h = (h ^ u32::from_le_bytes(v) as u64).wrapping_mul(0x0100_0000_01b3);
    }
    h
}
