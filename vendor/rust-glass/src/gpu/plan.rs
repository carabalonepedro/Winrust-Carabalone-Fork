//! Render pass planning and spatial overlap grid.

use super::geom::Px;
use crate::paint::{ImageId, ShapeInst};

#[derive(Clone, Copy, Debug)]
pub(super) enum Item {
    Shapes { start: u32, end: u32, image: ImageId },
    Glass(u32),
}

/// A glass element in a pass.
#[derive(Clone, Copy, Debug)]
pub(super) struct GlassUse {
    pub(super) index: u32,
    /// Index into the probe list of the frame, or `u32::MAX`.
    pub(super) probe: u32,
    /// What it draws over, its shadow included.
    pub(super) drawn: Px,
    /// What it reads from the backdrop.
    pub(super) reads: Px,
    pub(super) lod: u32,
    /// The first level of the blur chain it reads, see [`super::geom::first_level`].
    pub(super) first: u32,
}

#[derive(Default)]
pub(super) struct Pass {
    pub(super) items: Vec<Item>,
    /// The glass items of the pass, in the same order.
    pub(super) glass: Vec<GlassUse>,
}

#[derive(Default)]
pub(super) struct Plan {
    pub(super) passes: Vec<Pass>,
    /// Shapes reordered by pass.
    pub(super) shapes: Vec<ShapeInst>,
    /// The shapes of each pass while planning.
    pub(super) pass_shapes: Vec<Vec<ShapeInst>>,
    /// Emptied passes of earlier frames, kept so planning allocates nothing.
    pub(super) spare: Vec<Pass>,
}

const TILE: f32 = 8.0;

/// Highest pass that has drawn into each tile (plus one), and the pass whose
/// shadow covers it.
#[derive(Default)]
pub(super) struct Grid {
    w: usize,
    h: usize,
    cells: Vec<[u8; 2]>,
}

impl Grid {
    pub(super) fn reset(&mut self, screen: Px) {
        self.w = (screen.x1 / TILE).ceil() as usize;
        self.h = (screen.y1 / TILE).ceil() as usize;
        self.cells.clear();
        self.cells.resize(self.w * self.h, [0; 2]);
    }
    pub(super) fn span(&self, r: &Px) -> (usize, usize, usize, usize) {
        if r.empty() {
            return (0, 0, 0, 0);
        }
        let f = |v: f32, n: usize| ((v / TILE).max(0.0) as usize).min(n);
        let c = |v: f32, n: usize| ((v / TILE).ceil().max(0.0) as usize).min(n);
        let (x0, y0) = (f(r.x0, self.w), f(r.y0, self.h));
        let (x1, y1) = (c(r.x1, self.w).max(x0), c(r.y1, self.h).max(y0));
        (x0, y0, x1, y1)
    }
    pub(super) fn query(&self, r: &Px) -> (u8, u8) {
        let (x0, y0, x1, y1) = self.span(r);
        let mut m = (0, 0);
        for y in y0..y1 {
            for c in &self.cells[y * self.w + x0..y * self.w + x1] {
                m = (m.0.max(c[0]), m.1.max(c[1]));
            }
        }
        m
    }
    pub(super) fn mark(&mut self, r: &Px, v: u8) {
        self.each(r, |c| c[0] = c[0].max(v));
    }
    pub(super) fn shade(&mut self, r: &Px, v: u8) {
        if !r.empty() {
            self.each(r, |c| c[1] = c[1].max(v));
        }
    }
    fn each(&mut self, r: &Px, f: impl Fn(&mut [u8; 2])) {
        let (x0, y0, x1, y1) = self.span(r);
        for y in y0..y1 {
            for c in &mut self.cells[y * self.w + x0..y * self.w + x1] {
                f(c);
            }
        }
    }
}
