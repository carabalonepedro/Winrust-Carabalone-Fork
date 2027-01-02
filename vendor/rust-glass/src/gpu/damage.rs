//! Tile-based damage tracking between frames.

use super::PAD;
use super::geom::{Px, hash_bytes, shape_extent};
use super::plan::{Item, Plan};
use crate::paint::DrawData;

const DAMAGE_TILE: f32 = 32.0;

/// Finds the part of the window that changed since the last frame, and the
/// glass that has to read its backdrop again.
///
/// Every tile of the window keeps a hash of what is drawn on it, in the order
/// of the passes. A glass element sees only the passes before its own, so
/// its input is the hash of the tiles it reads at that point. Glass whose
/// input and look are the same as in the last frame keeps the backdrop it
/// captured then, even when it is drawn again because something next to it
/// changed.
#[derive(Default)]
pub(super) struct Damage {
    w: usize,
    h: usize,
    tiles: Vec<u64>,
    prev: Vec<u64>,
    masks: Vec<u64>,
    globals: u64,
    /// The scene texture holds the whole last frame, and the backdrops of
    /// the passes hold what their glass read.
    pub(super) valid: bool,
    /// Per glass in plan order: its look, its input and its pass.
    inputs: Vec<(u64, u64, u32)>,
    prev_inputs: Vec<(u64, u64, u32)>,
    /// For each glass in plan order: it reads its backdrop again.
    pub(super) dirty: Vec<bool>,
    looks: Vec<u64>,
    moved: Vec<Px>,
}

/// The result of [`Damage::find`].
pub(super) struct Found {
    /// The area to draw again, aligned to whole capture blocks.
    pub(super) area: Px,
}

impl Damage {
    /// Tiles under `r`: first and last column and row, the last ones excluded.
    pub(super) fn span(&self, r: &Px) -> (usize, usize, usize, usize) {
        if r.empty() {
            return (0, 0, 0, 0);
        }
        let f = |v: f32, n: usize| ((v / DAMAGE_TILE).max(0.0) as usize).min(n);
        let c = |v: f32, n: usize| ((v / DAMAGE_TILE).ceil().max(0.0) as usize).min(n);
        let (x0, y0) = (f(r.x0, self.w), f(r.y0, self.h));
        let (x1, y1) = (c(r.x1, self.w).max(x0), c(r.y1, self.h).max(y0));
        (x0, y0, x1, y1)
    }

    pub(super) fn mark(&mut self, r: &Px, item: u64) {
        let (x0, y0, x1, y1) = self.span(r);
        for y in y0..y1 {
            for t in &mut self.tiles[y * self.w + x0..y * self.w + x1] {
                *t = (t.rotate_left(7) ^ item).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            }
        }
    }

    /// Hash of the tiles under `r` as they are now.
    pub(super) fn read(&self, r: &Px) -> u64 {
        let (x0, y0, x1, y1) = self.span(r);
        let mut h = hash_bytes(0, bytemuck::bytes_of(&[x0 as u32, y0 as u32, x1 as u32, y1 as u32]));
        for y in y0..y1 {
            for t in &self.tiles[y * self.w + x0..y * self.w + x1] {
                h = (h ^ t).wrapping_mul(0x0100_0000_01b3);
            }
        }
        h
    }

    /// Returns what to draw again, or `None` when nothing changed. The first
    /// frame, and any after [`Self::valid`] was cleared, is drawn in full.
    pub(super) fn find(&mut self, data: &DrawData, plan: &Plan, screen: Px) -> Option<Found> {
        let (w, h) = ((screen.x1 / DAMAGE_TILE).ceil() as usize, (screen.y1 / DAMAGE_TILE).ceil() as usize);
        if (w, h) != (self.w, self.h) {
            (self.w, self.h) = (w, h);
            self.valid = false;
        }
        let mut gh = hash_bytes(0, bytemuck::cast_slice(&data.clear));
        gh = hash_bytes(gh, bytemuck::cast_slice(&data.light));
        gh = hash_bytes(gh, bytemuck::bytes_of(&data.ppp));
        if gh != self.globals {
            self.globals = gh;
            self.valid = false;
        }
        self.tiles.clear();
        self.tiles.resize(w * h, 0);
        self.masks.clear();
        for m in &data.masks {
            let parent = if m.parent == 0 { 0 } else { self.masks[m.parent as usize - 1] };
            self.masks.push(hash_bytes(parent ^ 0xcbf2_9ce4_8422_2325, bytemuck::bytes_of(m)));
        }
        let mask = |masks: &[u64], i: u32| if i == 0 { 0 } else { masks.get(i as usize - 1).copied().unwrap_or(1) };
        self.inputs.clear();
        let mut dirty = std::mem::take(&mut self.dirty);
        let mut looks = std::mem::take(&mut self.looks);
        // Glass that reads again may look different, which glass in later
        // passes that reads over it must see.
        let mut moved = std::mem::take(&mut self.moved);
        dirty.clear();
        moved.clear();
        for (level, pass) in plan.passes.iter().enumerate() {
            // What the glass of this pass reads: the passes before it.
            looks.clear();
            for u in &pass.glass {
                let g = &data.glasses[u.index as usize];
                let shapes = &data.gshapes[g.shape_start as usize..(g.shape_start + g.shape_count) as usize];
                let look = hash_bytes(mask(&self.masks, g.mask), bytemuck::bytes_of(g));
                let look = hash_bytes(look, bytemuck::cast_slice(shapes));
                let key = (look, self.read(&u.reads), level as u32);
                let i = self.inputs.len();
                let again = !self.valid
                    || self.prev_inputs.get(i) != Some(&key)
                    || moved.iter().any(|m| m.intersects(&u.reads));
                dirty.push(again);
                self.inputs.push(key);
                looks.push(look);
            }
            let first = dirty.len() - pass.glass.len();
            for (k, u) in pass.glass.iter().enumerate() {
                if dirty[first + k] {
                    moved.push(u.drawn);
                }
            }
            let mut k = 0;
            for item in &pass.items {
                match *item {
                    Item::Shapes { start, end, image } => {
                        for s in &plan.shapes[start as usize..end as usize] {
                            let r = shape_extent(s).intersect(&Px::new(s.clip)).intersect(&screen);
                            if !r.empty() {
                                let item =
                                    hash_bytes(mask(&self.masks, s.mask) ^ image.0 as u64, bytemuck::bytes_of(s));
                                self.mark(&r, item);
                            }
                        }
                    }
                    Item::Glass(_) => {
                        self.mark(&pass.glass[k].drawn, looks[k]);
                        k += 1;
                    }
                }
            }
        }
        std::mem::swap(&mut self.inputs, &mut self.prev_inputs);
        std::mem::swap(&mut self.tiles, &mut self.prev);
        self.looks = looks;
        self.moved = moved;
        if !self.valid {
            self.valid = true;
            self.dirty = dirty;
            return Some(Found { area: screen });
        }
        let mut area = Px::NONE;
        for y in 0..h {
            for x in 0..w {
                if self.tiles[y * w + x] != self.prev[y * w + x] {
                    let (fx, fy) = (x as f32 * DAMAGE_TILE, y as f32 * DAMAGE_TILE);
                    area = area.union(&Px { x0: fx, y0: fy, x1: fx + DAMAGE_TILE, y1: fy + DAMAGE_TILE });
                }
            }
        }
        // Glass that reads again needs everything it reads drawn this frame.
        let mut i = 0;
        for pass in &plan.passes {
            for u in &pass.glass {
                if dirty[i] {
                    area = area.union(&u.reads).union(&u.drawn);
                }
                i += 1;
            }
        }
        self.dirty = dirty;
        if area.empty() {
            return None;
        }
        Some(Found { area: area.align(PAD as f32).intersect(&screen) })
    }
}
