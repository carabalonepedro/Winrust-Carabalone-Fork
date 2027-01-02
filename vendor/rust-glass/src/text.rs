//! Text layout. Text uses the interface font of the platform, shaped by
//! cosmic-text. Layouts are cached, so laying out the same text every frame
//! is cheap.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use cosmic_text::{
    Align as CtAlign, Attrs, Buffer, CacheKey, CacheKeyFlags, Family, FontSystem, Metrics, Shaping, SwashCache,
    SwashContent, Weight as CtWeight, Wrap, fontdb,
};

use crate::geometry::{Vec2, vec2};
use crate::icon::Icon;

pub(crate) const ATLAS_SIZE: u32 = 2048;
/// The glyph atlas grows to this size before it is ever cleared.
pub(crate) const MAX_ATLAS_SIZE: u32 = 4096;
pub(crate) const SPRITE_ATLAS_SIZE: u32 = 1024;

/// Font weight.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Weight {
    /// 400.
    #[default]
    Regular,
    /// 500.
    Medium,
    /// 600.
    Semibold,
    /// 700.
    Bold,
}

impl Weight {
    fn value(self) -> u16 {
        match self {
            Weight::Regular => 400,
            Weight::Medium => 500,
            Weight::Semibold => 600,
            Weight::Bold => 700,
        }
    }
}

/// Horizontal alignment of wrapped lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TextAlign {
    /// Lines start at the left edge.
    #[default]
    Left,
    /// Lines are centered.
    Center,
    /// Lines end at the right edge.
    Right,
}

/// How text is set: size, weight, font and wrapping.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    /// Font size in points.
    pub size: f32,
    /// Font weight.
    pub weight: Weight,
    /// Use the monospace font.
    pub mono: bool,
    /// Wrap lines at this width in points. `None` keeps one line.
    pub wrap: Option<f32>,
    /// Alignment of wrapped lines.
    pub align: TextAlign,
}

impl TextStyle {
    /// Creates a regular, unwrapped style of `size` points.
    pub fn new(size: f32) -> Self {
        Self { size, weight: Weight::Regular, mono: false, wrap: None, align: TextAlign::Left }
    }
    /// Sets the weight.
    pub fn weight(mut self, weight: Weight) -> Self {
        self.weight = weight;
        self
    }
    /// Uses the monospace font.
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
    /// Wraps lines at `width` points.
    pub fn wrap(mut self, width: f32) -> Self {
        self.wrap = Some(width);
        self
    }
    /// Sets the alignment of wrapped lines.
    pub fn align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Glyph {
    /// Pen position in points, relative to the layout origin. `y` is the baseline.
    pub pos: Vec2,
    font: fontdb::ID,
    glyph: u16,
    weight: CtWeight,
    flags: CacheKeyFlags,
}

#[derive(Clone, Debug)]
pub(crate) struct Line {
    pub top: f32,
    pub height: f32,
    /// Byte range in the source text.
    pub start: usize,
    pub end: usize,
    /// (byte offset, x) for every cursor stop on the line, in order.
    pub stops: Vec<(usize, f32)>,
}

/// Text that has been shaped and laid out. Paint it with
/// [`Painter::text`](crate::Painter::text).
#[derive(Clone, Debug)]
pub struct TextLayout {
    /// Size of the laid out text in points.
    pub size: Vec2,
    /// Font size it was laid out at.
    pub font_size: f32,
    pub(crate) glyphs: Vec<Glyph>,
    pub(crate) lines: Vec<Line>,
}

impl TextLayout {
    /// Returns the caret before byte `index` as `(x, top, height)`.
    pub fn caret(&self, index: usize) -> (f32, f32, f32) {
        for (i, l) in self.lines.iter().enumerate() {
            let last = i + 1 == self.lines.len();
            if index <= l.end || last {
                let next_starts_here = !last && self.lines[i + 1].start == index && index == l.end;
                if next_starts_here {
                    continue;
                }
                let x = l.stops.iter().rev().find(|s| s.0 <= index).map_or(0.0, |s| s.1);
                return (x, l.top, l.height);
            }
        }
        (0.0, 0.0, self.font_size * 1.3)
    }

    /// Returns the byte index closest to `point`.
    pub fn hit(&self, point: Vec2) -> usize {
        let p = point;
        let Some(line) = self.lines.iter().find(|l| p.y < l.top + l.height).or(self.lines.last()) else {
            return 0;
        };
        let mut best = (f32::MAX, line.start);
        for &(i, x) in &line.stops {
            let d = (x - p.x).abs();
            if d < best.0 {
                best = (d, i);
            }
        }
        best.1
    }
}

/// Where a rasterized glyph lives in its atlas.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AtlasEntry {
    pub uv: [f32; 4],
    pub offset: Vec2,
    pub size: Vec2,
    pub color: bool,
}

pub(crate) struct AtlasUpload {
    pub color: bool,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

struct Shelf {
    size: u32,
    x: u32,
    y: u32,
    row: u32,
}

impl Shelf {
    fn new(size: u32) -> Self {
        Self { size, x: 1, y: 1, row: 0 }
    }
    fn allocate(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        if self.x + w + 1 > self.size {
            self.x = 1;
            self.y += self.row + 1;
            self.row = 0;
        }
        if self.y + h + 1 > self.size || w + 2 > self.size {
            return None;
        }
        let at = (self.x, self.y);
        self.x += w + 1;
        self.row = self.row.max(h);
        Some(at)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Glyph(CacheKey),
    Icon(Icon, u32),
}

/// Lays out text and keeps the fonts. Reach it through
/// [`Context::text`](crate::Context::text).
pub struct TextEngine {
    pub(crate) fonts: FontSystem,
    swash: SwashCache,
    buffer: Buffer,
    /// Layouts by key, with the frame and time they were last used.
    layouts: HashMap<u64, (Rc<TextLayout>, u64, f64)>,
    retention: f64,
    time: f64,
    atlas: HashMap<Key, Option<AtlasEntry>>,
    shelf: Shelf,
    sprite_shelf: Shelf,
    pub(crate) uploads: Vec<AtlasUpload>,
    /// Family name of the interface font. Change it after
    /// [`TextEngine::add_font`] to use your own font.
    pub sans: String,
    /// Family name of the monospace font.
    pub mono: String,
    frame: u64,
    full: bool,
    /// This frame started with an empty atlas, so overflowing it again cannot
    /// be helped by another rebuild.
    fresh: bool,
    ppp: f32,
    /// Width and height of the glyph atlas in pixels.
    pub(crate) atlas_size: u32,
    /// The atlases were emptied since the renderer last uploaded, so what it
    /// shows from the last frame is no longer valid.
    pub(crate) atlas_reset: bool,
    grown: bool,
    all_system_fonts_loaded: bool,
}

/// System font database and chosen interface families loaded off the main thread.
pub(crate) struct LoadedFonts {
    db: fontdb::Database,
    sans: String,
    mono: String,
    all_system_fonts_loaded: bool,
}

fn pick_families(db: &fontdb::Database) -> (String, String) {
    let has = |name: &str| db.faces().any(|f| f.families.iter().any(|x| x.0 == name));
    let pick = |names: &[&str]| names.iter().find(|n| has(n)).map(|n| (*n).to_string());
    // The platform's own interface font, so text matches other native apps.
    let sans = pick(&[
        "SF Pro Text",
        ".SF NS",
        "Inter",
        "Segoe UI Variable",
        "Segoe UI",
        "Cantarell",
        "Noto Sans",
        "DejaVu Sans",
        "Arial",
    ])
    .unwrap_or_else(|| "sans-serif".into());
    let mono = pick(&["SF Mono", "Cascadia Mono", "Consolas", "JetBrains Mono", "Menlo", "DejaVu Sans Mono"])
        .unwrap_or_else(|| "monospace".into());
    (sans, mono)
}

#[cfg(windows)]
fn load_windows_core_fonts(db: &mut fontdb::Database) {
    let windir = std::env::var_os("WINDIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    let fonts_dir = windir.join("Fonts");
    const SYSTEM_FONTS: &[&str] = &[
        "InterVariable.ttf",
        "Inter-Regular.ttf",
        "Inter-Medium.ttf",
        "Inter-SemiBold.ttf",
        "Inter-Bold.ttf",
        "SegUIVar.ttf",
        "segoeui.ttf",
        "segoeuib.ttf",
        "segoeuii.ttf",
        "segoeuiz.ttf",
        "segoeuil.ttf",
        "segoeuisl.ttf",
        "seguisb.ttf",
        "seguisbi.ttf",
        "CascadiaMono.ttf",
        "consola.ttf",
        "consolab.ttf",
        "consolai.ttf",
        "consolaz.ttf",
        "seguiemj.ttf",
        "seguisym.ttf",
        "arial.ttf",
    ];
    for name in SYSTEM_FONTS {
        let _ = db.load_font_file(fonts_dir.join(name));
    }
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        let user_fonts = std::path::PathBuf::from(local_app_data).join("Microsoft").join("Windows").join("Fonts");
        const USER_FONTS: &[&str] = &[
            "InterVariable.ttf",
            "Inter-Regular.ttf",
            "Inter-Medium.ttf",
            "Inter-SemiBold.ttf",
            "Inter-Bold.ttf",
            "CascadiaMono.ttf",
        ];
        for name in USER_FONTS {
            let _ = db.load_font_file(user_fonts.join(name));
        }
    }
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TextEngine {
    /// Loads the platform fonts into a `Send` bundle so windowed startup can
    /// overlap font discovery with GPU initialization.
    pub(crate) fn load_fonts() -> LoadedFonts {
        let mut db = fontdb::Database::new();
        #[cfg(windows)]
        let all_system_fonts_loaded = {
            load_windows_core_fonts(&mut db);
            let (sans, mono) = pick_families(&db);
            if db.is_empty() || sans == "sans-serif" || mono == "monospace" {
                db.load_system_fonts();
                true
            } else {
                false
            }
        };
        #[cfg(not(windows))]
        let all_system_fonts_loaded = {
            db.load_system_fonts();
            true
        };
        let (sans, mono) = pick_families(&db);
        LoadedFonts { db, sans, mono, all_system_fonts_loaded }
    }

    pub(crate) fn empty() -> Self {
        Self::from_loaded(LoadedFonts {
            db: fontdb::Database::new(),
            sans: "sans-serif".into(),
            mono: "monospace".into(),
            all_system_fonts_loaded: false,
        })
    }

    pub(crate) fn from_loaded(loaded: LoadedFonts) -> Self {
        let mut fonts = FontSystem::new_with_locale_and_db("en-US".into(), loaded.db);
        let buffer = Buffer::new(&mut fonts, Metrics::new(16.0, 20.0));
        Self {
            fonts,
            swash: SwashCache::new(),
            buffer,
            layouts: HashMap::new(),
            atlas: HashMap::new(),
            shelf: Shelf::new(ATLAS_SIZE),
            sprite_shelf: Shelf::new(SPRITE_ATLAS_SIZE),
            uploads: Vec::new(),
            sans: loaded.sans,
            mono: loaded.mono,
            frame: 0,
            full: false,
            fresh: false,
            ppp: 1.0,
            retention: 30.0,
            time: 0.0,
            atlas_size: ATLAS_SIZE,
            atlas_reset: false,
            grown: false,
            all_system_fonts_loaded: loaded.all_system_fonts_loaded,
        }
    }

    pub(crate) fn install_loaded(&mut self, loaded: LoadedFonts) {
        self.fonts = FontSystem::new_with_locale_and_db("en-US".into(), loaded.db);
        self.buffer = Buffer::new(&mut self.fonts, Metrics::new(16.0, 20.0));
        self.sans = loaded.sans;
        self.mono = loaded.mono;
        self.all_system_fonts_loaded = loaded.all_system_fonts_loaded;
        self.layouts.clear();
    }

    /// Loads the system fonts and picks the interface font of the platform.
    pub fn new() -> Self {
        Self::from_loaded(Self::load_fonts())
    }

    /// Adds a font file. Its family becomes available by name.
    pub fn add_font(&mut self, bytes: Vec<u8>) {
        self.fonts.db_mut().load_font_data(bytes);
        self.layouts.clear();
    }

    /// Keeps layouts that are not drawn for at least `keep`. A layout is
    /// dropped only when both this time and 240 frames have passed since it
    /// was last used. The default is 30 seconds.
    pub fn set_retention(&mut self, keep: std::time::Duration) {
        self.retention = keep.as_secs_f64();
    }

    /// Number of laid out texts in the cache.
    pub fn cached_layouts(&self) -> usize {
        self.layouts.len()
    }

    pub(crate) fn begin_frame(&mut self, ppp: f32, time: f64) {
        self.frame += 1;
        self.time = time;
        if ppp != self.ppp {
            self.ppp = ppp;
            self.layouts.clear();
            self.full = true;
        }
        self.fresh = self.full;
        if self.full {
            // Start over with an empty atlas; visible glyphs are rasterized again
            // during this frame.
            self.full = false;
            self.atlas.clear();
            self.shelf = Shelf::new(self.atlas_size);
            self.sprite_shelf = Shelf::new(SPRITE_ATLAS_SIZE);
            self.uploads.clear();
            self.atlas_reset = true;
        }
        if self.frame.is_multiple_of(240) {
            let (f, now, keep) = (self.frame, self.time, self.retention);
            // A budget keeps text that changes all the time, such as a clock,
            // from filling memory while the time limit has not passed.
            let keep = if self.layouts.len() > 20_000 { 0.0 } else { keep };
            self.layouts.retain(|_, v| f - v.1 < 240 || now - v.2 < keep);
        }
    }

    /// Lays out `text` in `style`. Results are cached.
    pub fn layout(&mut self, text: &str, style: &TextStyle) -> Rc<TextLayout> {
        let st = style;
        let mut h = std::hash::DefaultHasher::new();
        text.hash(&mut h);
        st.size.to_bits().hash(&mut h);
        st.weight.hash(&mut h);
        st.mono.hash(&mut h);
        st.wrap.map(f32::to_bits).hash(&mut h);
        st.align.hash(&mut h);
        let key = h.finish();
        if let Some((l, used, at)) = self.layouts.get_mut(&key) {
            (*used, *at) = (self.frame, self.time);
            return l.clone();
        }
        let l = Rc::new(self.shape(text, st));
        self.layouts.insert(key, (l.clone(), self.frame, self.time));
        l
    }

    fn shape(&mut self, text: &str, st: &TextStyle) -> TextLayout {
        let ppp = self.ppp;
        let px = st.size * ppp;
        let line_h = (px * 1.28).round();
        let family = if st.mono { self.mono.clone() } else { self.sans.clone() };
        let attrs = Attrs::new().family(Family::Name(&family)).weight(CtWeight(st.weight.value()));
        let align = match st.align {
            TextAlign::Left => None,
            TextAlign::Center => Some(CtAlign::Center),
            TextAlign::Right => Some(CtAlign::Right),
        };
        let b = &mut self.buffer;
        b.set_metrics(Metrics::new(px, line_h));
        b.set_wrap(if st.wrap.is_some() { Wrap::WordOrGlyph } else { Wrap::None });
        b.set_size(st.wrap.map(|w| w * ppp), None);
        b.set_text(text, &attrs, Shaping::Advanced, align);
        b.shape_until_scroll(&mut self.fonts, false);
        if !self.all_system_fonts_loaded && needs_system_font_fallback(b, text) {
            self.all_system_fonts_loaded = true;
            self.fonts.db_mut().load_system_fonts();
            b.set_text(text, &attrs, Shaping::Advanced, align);
            b.shape_until_scroll(&mut self.fonts, false);
        }

        // Byte offset of each source line in the full text.
        let line_start = source_line_starts(text);
        let mut glyphs = Vec::new();
        let mut lines: Vec<Line> = Vec::new();
        let mut width = 0f32;
        let mut last_line = None;
        for run in b.layout_runs() {
            last_line = Some(run.line_i);
            let base = line_start.get(run.line_i).copied().unwrap_or(0);
            let mut stops: Vec<(usize, f32)> = Vec::with_capacity(run.glyphs.len() + 1);
            let (mut start, mut end) = (usize::MAX, 0);
            for g in run.glyphs {
                glyphs.push(Glyph {
                    pos: vec2(
                        (g.x + g.font_size * g.x_offset) / ppp,
                        (run.line_y + g.y - g.font_size * g.y_offset) / ppp,
                    ),
                    font: g.font_id,
                    glyph: g.glyph_id,
                    weight: g.font_weight,
                    flags: g.cache_key_flags,
                });
                stops.push((base + g.start, g.x / ppp));
                start = start.min(base + g.start);
                end = end.max(base + g.end);
            }
            let last_x = run.glyphs.last().map_or(0.0, |g| (g.x + g.w) / ppp);
            if start == usize::MAX {
                start = base;
                end = base;
            }
            stops.push((end, last_x));
            width = width.max(last_x - run.glyphs.first().map_or(0.0, |g| g.x / ppp).min(0.0));
            lines.push(Line { top: run.line_top / ppp, height: run.line_height / ppp, start, end, stops });
        }
        // cosmic-text lays out the empty line after a final newline itself;
        // add it only when it did not.
        if text.ends_with(['\n', '\r']) && last_line.is_none_or(|i| i + 1 < line_start.len()) {
            let top = lines.last().map_or(0.0, |l| l.top + l.height);
            lines.push(Line {
                top,
                height: line_h / ppp,
                start: text.len(),
                end: text.len(),
                stops: vec![(text.len(), 0.0)],
            });
        }
        if lines.is_empty() {
            lines.push(Line { top: 0.0, height: line_h / ppp, start: 0, end: 0, stops: vec![(0, 0.0)] });
        }
        if let (Some(w), true) = (st.wrap, st.align != TextAlign::Left) {
            width = w;
        }
        let height = lines.last().map_or(line_h / ppp, |l| l.top + l.height);
        TextLayout { size: vec2(width, height), font_size: st.size, glyphs, lines }
    }

    /// Rasterize (or fetch) a glyph drawn at pixel position `pos`. Returns the
    /// entry plus the integer pixel origin.
    pub(crate) fn glyph(&mut self, g: &Glyph, px: f32, pos: Vec2) -> Option<(AtlasEntry, Vec2)> {
        let (key, x, y) = CacheKey::new(g.font, g.glyph, px, (pos.x, pos.y), g.weight, g.flags);
        let k = Key::Glyph(key);
        let origin = vec2(x as f32, y as f32);
        if let Some(e) = self.atlas.get(&k) {
            return e.map(|e| (e, origin));
        }
        let entry = self.swash.get_image_uncached(&mut self.fonts, key).and_then(|img| {
            let p = img.placement;
            if p.width == 0 || p.height == 0 {
                return None;
            }
            let color = matches!(img.content, SwashContent::Color);
            let data = match img.content {
                SwashContent::SubpixelMask => img.data.as_chunks::<4>().0.iter().map(|c| c[1]).collect(),
                _ => img.data,
            };
            self.insert(color, p.width, p.height, data, vec2(p.left as f32, -p.top as f32))
        });
        self.atlas.insert(k, entry);
        entry.map(|e| (e, origin))
    }

    /// Icon rasterized at `px` by `px` pixels.
    pub(crate) fn icon(&mut self, icon: Icon, px: u32) -> Option<AtlasEntry> {
        let k = Key::Icon(icon, px);
        if let Some(e) = self.atlas.get(&k) {
            return *e;
        }
        let (data, w, h) = icon.rasterize(px);
        let entry = self.insert(false, w, h, data, Vec2::ZERO);
        self.atlas.insert(k, entry);
        entry
    }

    fn insert(&mut self, color: bool, w: u32, h: u32, data: Vec<u8>, offset: Vec2) -> Option<AtlasEntry> {
        let mut place = if color { self.sprite_shelf.allocate(w, h) } else { self.shelf.allocate(w, h) };
        if place.is_none() && !color && self.atlas_size < MAX_ATLAS_SIZE {
            self.grow_atlas();
            place = self.shelf.allocate(w, h);
        }
        let size = if color { SPRITE_ATLAS_SIZE } else { self.atlas_size } as f32;
        let Some((x, y)) = place else {
            // More than fits at once: rebuilding every frame would repaint forever.
            self.full |= !self.fresh;
            return None;
        };
        self.uploads.push(AtlasUpload { color, x, y, w, h, data });
        Some(AtlasEntry {
            uv: [x as f32 / size, y as f32 / size, (x + w) as f32 / size, (y + h) as f32 / size],
            offset,
            size: vec2(w as f32, h as f32),
            color,
        })
    }

    /// Doubles the glyph atlas instead of emptying it. Glyphs keep their
    /// pixels in the top left quarter; the renderer copies them over.
    fn grow_atlas(&mut self) {
        self.grown = true;
        self.atlas_size *= 2;
        self.shelf.size = self.atlas_size;
        for e in self.atlas.values_mut().flatten() {
            if !e.color {
                e.uv = e.uv.map(|v| v * 0.5);
            }
        }
    }

    /// Rasterize everything again on the next frame: the textures were lost.
    pub(crate) fn rebuild(&mut self) {
        self.full = true;
    }

    /// The atlas grew during this frame.
    pub(crate) fn take_grown(&mut self) -> bool {
        std::mem::take(&mut self.grown)
    }

    /// The atlas overflowed during this frame; it is rebuilt on the next one.
    pub(crate) fn needs_rebuild(&self) -> bool {
        self.full
    }
}

/// Byte offset of each source line in `text`, matching cosmic-text's `LineIter`
/// (`\r\n`, `\n\r`, `\n`, and `\r`).
fn source_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                i += if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                starts.push(i);
            }
            b'\n' => {
                i += if bytes.get(i + 1) == Some(&b'\r') { 2 } else { 1 };
                starts.push(i);
            }
            _ => i += 1,
        }
    }
    starts
}

fn needs_system_font_fallback(buffer: &Buffer, text: &str) -> bool {
    buffer.layout_runs().any(|r| r.glyphs.iter().any(|g| g.glyph_id == 0))
        || (!text.trim().is_empty() && buffer.layout_runs().all(|r| r.glyphs.is_empty()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn pick_families_falls_back_on_empty_database() {
        let db = fontdb::Database::new();
        let (sans, mono) = pick_families(&db);
        assert_eq!(sans, "sans-serif");
        assert_eq!(mono, "monospace");
    }

    #[test]
    fn empty_text_engine_installs_loaded_fonts() {
        let mut t = TextEngine::empty();
        assert_eq!(t.sans, "sans-serif");
        assert_eq!(t.mono, "monospace");
        let loaded = TextEngine::load_fonts();
        let expected_sans = loaded.sans.clone();
        let expected_mono = loaded.mono.clone();
        t.install_loaded(loaded);
        assert_eq!(t.sans, expected_sans);
        assert_eq!(t.mono, expected_mono);
        let l = t.layout("Hello", &TextStyle::new(16.0));
        assert!(!l.glyphs.is_empty());
    }

    use super::*;

    #[test]
    fn overflow_after_a_rebuild_does_not_ask_for_another() {
        let mut t = TextEngine::new();
        let too_wide = SPRITE_ATLAS_SIZE + 1;
        assert!(t.insert(true, too_wide, 1, Vec::new(), Vec2::ZERO).is_none());
        assert!(t.needs_rebuild());
        t.begin_frame(1.0, 0.0);
        assert!(t.insert(true, too_wide, 1, Vec::new(), Vec2::ZERO).is_none());
        assert!(!t.needs_rebuild());
    }

    #[test]
    fn caret_and_hit_agree() {
        let mut t = TextEngine::new();
        let l = t.layout("Hello glass", &TextStyle::new(16.0));
        for i in 0..=11 {
            let (x, top, h) = l.caret(i);
            assert_eq!(l.hit(vec2(x, top + h * 0.5)), i);
        }
    }

    #[test]
    fn multi_line_offsets() {
        let mut t = TextEngine::new();
        let l = t.layout("ab\ncd", &TextStyle::new(16.0));
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.caret(3).1, l.lines[1].top);
        assert_eq!(l.hit(vec2(0.0, l.lines[1].top + 1.0)), 3);
    }

    #[test]
    fn caret_after_a_final_newline_sits_on_the_next_line() {
        let mut t = TextEngine::new();
        let l = t.layout("ab\n", &TextStyle::new(16.0));
        assert_eq!(l.lines.len(), 2);
        let typed = t.layout("ab\nc", &TextStyle::new(16.0));
        assert_eq!(l.caret(3).1, typed.caret(3).1);
        assert_eq!(l.size.y, typed.size.y);
    }

    #[test]
    fn layout_is_cached() {
        let mut t = TextEngine::new();
        let a = t.layout("same", &TextStyle::new(14.0));
        let b = t.layout("same", &TextStyle::new(14.0));
        assert!(Rc::ptr_eq(&a, &b));
    }

    #[test]
    fn source_line_starts_matches_all_line_endings() {
        assert_eq!(source_line_starts(""), vec![0]);
        assert_eq!(source_line_starts("a\r日"), vec![0, 2]);
        assert_eq!(source_line_starts("a\r\n日"), vec![0, 3]);
        assert_eq!(source_line_starts("a\n\r日"), vec![0, 3]);
        assert_eq!(source_line_starts("LF\nCRLF\r\nCR\rLFCR\n\rNONE"), vec![0, 3, 9, 12, 18]);
    }

    #[test]
    fn cr_crlf_and_lfcr_stops_stay_on_utf8_boundaries() {
        let mut t = TextEngine::new();
        let st = TextStyle::new(16.0);
        for s in ["a\r日", "a\n\r日", "a\r\n日", "a\r", "a\r\n", "a\n\r"] {
            let l = t.layout(s, &st);
            assert_eq!(l.lines.len(), 2, "expected 2 lines for {s:?}");
            for ln in &l.lines {
                assert!(s.is_char_boundary(ln.start), "bad line start {} in {s:?}", ln.start);
                assert!(s.is_char_boundary(ln.end), "bad line end {} in {s:?}", ln.end);
                for &(idx, x) in &ln.stops {
                    assert!(s.is_char_boundary(idx), "bad stop {} in {s:?}", idx);
                    let hit = l.hit(vec2(x, ln.top + ln.height * 0.5));
                    assert!(s.is_char_boundary(hit), "bad hit {hit} in {s:?}");
                }
            }
            // Clicking past the end of line 1 must also land on a valid char boundary.
            let line1 = &l.lines[1];
            let hit = l.hit(vec2(1000.0, line1.top + line1.height * 0.5));
            assert!(s.is_char_boundary(hit), "bad end-of-line hit {hit} in {s:?}");
            assert_eq!(hit, s.len());
        }
    }
}
