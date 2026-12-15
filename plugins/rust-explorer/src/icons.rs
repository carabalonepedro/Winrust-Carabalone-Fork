//! Icons for code files, as code editors show them: Windows has none of its own for most of them, or a video's for a
//! TypeScript file. The drawings are the Material Icon Theme's (MIT, icons/LICENSE), kept as outlines
//! (icons/convert.py makes the two files) and drawn at the size asked for.
#![allow(unsafe_op_in_unsafe_fn)]
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    ptr,
    sync::OnceLock,
};
use windows_sys::Win32::{
    Foundation::RECT,
    Graphics::{Gdi::*, GdiPlus::*},
};

static DRAWINGS: &[u8] = include_bytes!("../icons/icons.bin");
static NAMES: &str = include_str!("../icons/icons.tsv");
const UNITS: f32 = 4096.0; // the drawings' width and height

/// The number of a drawing.
pub type Icon = u16;

/// The marker's presence turns them off.
fn off_marker() -> PathBuf {
    super::mixed_marker().with_file_name("no-code-icons")
}
thread_local! {
    static ON: Cell<Option<bool>> = const { Cell::new(None) };
    static MADE: RefCell<HashMap<(Icon, i32), isize>> = RefCell::new(HashMap::new()); // bitmaps by icon and size
}
pub fn on() -> bool {
    let v = ON.get().unwrap_or_else(|| !off_marker().exists());
    ON.set(Some(v));
    v
}
pub fn toggle() {
    super::flip_marker(&off_marker());
    ON.set(None);
}

/// A file's icon by its name; None: Windows' own.
pub fn of(name: &str, dir: bool, size: u64) -> Option<Icon> {
    if on() { pick(name, dir, size, winrust_common::style::style().light()) } else { None }
}

fn pick(name: &str, dir: bool, size: u64, light: bool) -> Option<Icon> {
    static MAP: OnceLock<HashMap<(char, &str), Icon>> = OnceLock::new();
    let map = MAP.get_or_init(|| {
        NAMES
            .lines()
            .filter_map(|l| {
                let mut f = l.split('\t');
                Some(((f.next()?.chars().next()?, f.next()?), f.next()?.parse().ok()?))
            })
            .collect()
    });
    let n = name.rsplit('\\').next().unwrap_or(name).to_ascii_lowercase();
    if dir {
        return map.get(&('d', n.as_str())).copied();
    }
    // on the light style its own variant first, where there is one
    let find = |kind: char, k: &str| {
        light.then(|| map.get(&(kind.to_ascii_uppercase(), k))).flatten().or_else(|| map.get(&(kind, k))).copied()
    };
    if n.ends_with(".ts") && size > 8 << 20 {
        return None;
    } // a recorded video: no source file is that big
    // the whole name, then the longest ending: "app.d.ts", "d.ts", "ts"
    find('n', &n).or_else(|| n.match_indices('.').find_map(|(i, _)| find('e', &n[i + 1..])))
}

/// The icon in the square that starts at `x`, `y`.
pub unsafe fn draw(dc: HDC, x: i32, y: i32, side: i32, icon: Icon) {
    let bmp = MADE.with_borrow_mut(|m| {
        if m.len() > 400 {
            for (_, b) in m.drain() {
                DeleteObject(b as _);
            }
        }
        *m.entry((icon, side)).or_insert_with(|| bitmap(icon, side, 0) as isize)
    });
    if bmp == 0 {
        return;
    }
    let src = CreateCompatibleDC(dc);
    let old = SelectObject(src, bmp as _);
    AlphaBlend(
        dc,
        x,
        y,
        side,
        side,
        src,
        0,
        0,
        side,
        side,
        BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        },
    );
    SelectObject(src, old);
    DeleteDC(src);
}

fn bgr(c: u32) -> u32 {
    (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255)
}

/// A branch: a line with two commits and a third one that leaves it. `c`: a COLORREF.
pub unsafe fn branch(dc: HDC, r: RECT, c: u32) {
    let mut g: *mut GpGraphics = ptr::null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let s = (r.right - r.left).min(r.bottom - r.top) as f32;
    let (ox, oy) = ((r.left + r.right) as f32 / 2.0 - s / 2.0, (r.top + r.bottom) as f32 / 2.0 - s / 2.0);
    let p = |x: f32, y: f32| (ox + x * s, oy + y * s);
    let argb = 0xFF00_0000 | bgr(c);
    let (mut pen, mut br): (*mut GpPen, *mut GpSolidFill) = (ptr::null_mut(), ptr::null_mut());
    GdipCreatePen1(argb, (s * 0.08).max(1.0), UnitPixel, &mut pen);
    GdipCreateSolidFill(argb, &mut br);
    let (a, b, d) = (p(0.36, 0.22), p(0.36, 0.78), p(0.68, 0.34));
    GdipDrawLine(g, pen, a.0, a.1, b.0, b.1);
    let (c1, c2, end) = (p(0.68, 0.56), p(0.36, 0.46), p(0.36, 0.68));
    GdipDrawBezier(g, pen, d.0, d.1, c1.0, c1.1, c2.0, c2.1, end.0, end.1);
    let k = s * 0.1;
    for q in [a, b, d] {
        GdipFillEllipse(g, br as *mut GpBrush, q.0 - k, q.1 - k, 2.0 * k, 2.0 * k);
    }
    GdipDeletePen(pen);
    GdipDeleteBrush(br as *mut GpBrush);
    GdipDeleteGraphics(g);
}

/// Reads the numbers of a drawing one after the other.
struct Bytes(&'static [u8]);
impl Bytes {
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let (a, rest) = self.0.split_at(N);
        self.0 = rest;
        a.try_into().unwrap()
    }
}

fn outline(icon: Icon) -> Bytes {
    let at = 2 + icon as usize * 4;
    Bytes(&DRAWINGS[u32::from_le_bytes(DRAWINGS[at..at + 4].try_into().unwrap()) as usize..])
}

/// The icon on a transparent `side` x `side` bitmap, `margin` away from its edges. The caller deletes it.
pub unsafe fn bitmap(icon: Icon, side: i32, margin: i32) -> HBITMAP {
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: side,
        biHeight: -side,
        biPlanes: 1,
        biBitCount: 32,
        ..std::mem::zeroed()
    };
    let mut bits = ptr::null_mut();
    let bmp = CreateDIBSection(ptr::null_mut(), &bi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
    if bmp.is_null() {
        return bmp;
    }
    let (mut on, mut g): (*mut GpBitmap, *mut GpGraphics) = (ptr::null_mut(), ptr::null_mut());
    GdipCreateBitmapFromScan0(side, side, side * 4, 0x000E_200B, bits as *const u8, &mut on); // PixelFormat32bppPARGB: what AlphaBlend takes
    if on.is_null() {
        return bmp;
    }
    GdipGetImageGraphicsContext(on as *mut GpImage, &mut g);
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
    let k = (side - 2 * margin) as f32 / UNITS;
    let mut b = outline(icon);
    for _ in 0..b.take::<1>()[0] {
        let [red, green, blue, alpha] = b.take::<4>();
        let even_odd = b.take::<1>()[0] == 1;
        let mut path: *mut GpPath = ptr::null_mut();
        GdipCreatePath(if even_odd { FillModeAlternate } else { FillModeWinding }, &mut path);
        let mut at = (0f32, 0f32);
        for _ in 0..u16::from_le_bytes(b.take()) {
            let op = b.take::<1>()[0];
            let mut p = || {
                let x = i16::from_le_bytes(b.take()) as f32 * k + margin as f32;
                (x, i16::from_le_bytes(b.take()) as f32 * k + margin as f32)
            };
            match op {
                b'M' => {
                    GdipStartPathFigure(path);
                    at = p();
                }
                b'L' => {
                    let e = p();
                    GdipAddPathLine(path, at.0, at.1, e.0, e.1);
                    at = e;
                }
                b'C' => {
                    let (c, d, e) = (p(), p(), p());
                    GdipAddPathBezier(path, at.0, at.1, c.0, c.1, d.0, d.1, e.0, e.1);
                    at = e;
                }
                _ => {
                    GdipClosePathFigure(path);
                }
            }
        }
        let mut br: *mut GpSolidFill = ptr::null_mut();
        GdipCreateSolidFill(u32::from_be_bytes([alpha, red, green, blue]), &mut br);
        GdipFillPath(g, br as *mut GpBrush, path);
        GdipDeleteBrush(br as *mut GpBrush);
        GdipDeletePath(path);
    }
    GdipDeleteGraphics(g);
    GdipDisposeImage(on as *mut GpImage);
    bmp
}

/// A recorded video (MPEG transport stream), not TypeScript: both end in .ts.
pub fn is_video_ts(p: &Path) -> bool {
    use std::io::Read;
    let mut b = [0u8; 189];
    std::fs::File::open(p).and_then(|mut f| f.read_exact(&mut b)).is_ok() && b[0] == 0x47 && b[188] == 0x47
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_right_icon() {
        let t = |n: &str| pick(n, false, 100, false);
        assert!(t("app.ts").is_some() && t("app.ts") == t(r"D:\x\B.TS"));
        assert!(t("app.ts") != t("app.tsx") && t("app.ts") != t("app.d.ts") && t("a.b.rs") == t("cargo.toml"));
        assert!(t(".gitignore").is_some() && t(".env").is_some() && t("package.json") != t("x.json"));
        assert_eq!((t("photo.jpg"), t("a.pdf"), t("ts"), t("a.zip"), t("a.docx")), (None, None, None, None, None));
        assert_eq!(pick("tv.ts", false, 9 << 20, false), None);
        assert!(pick(".git", true, 0, false).is_some() && pick("src.ts", true, 0, false).is_none());
    }

    /// Every drawing is read to its end, and the next one starts there.
    #[test]
    fn every_drawing_is_whole() {
        let n = u16::from_le_bytes([DRAWINGS[0], DRAWINGS[1]]);
        for i in 0..n {
            let mut b = outline(i);
            for _ in 0..b.take::<1>()[0] {
                b.take::<5>();
                for _ in 0..u16::from_le_bytes(b.take()) {
                    match b.take::<1>()[0] {
                        b'M' | b'L' => _ = b.take::<4>(),
                        b'C' => _ = b.take::<12>(),
                        o => assert_eq!(o, b'Z'),
                    }
                }
            }
            assert_eq!(b.0.len(), if i + 1 < n { outline(i + 1).0.len() } else { 0 }, "{i}");
        }
        assert!(NAMES.lines().all(|l| l.split('\t').nth(2).unwrap().parse::<u16>().unwrap() < n));
    }

    /// RX_ICONS_OUT: a .bmp with icons at the list's size, twice that and the grid's. To be looked at.
    #[test]
    #[ignore]
    fn some_icons() {
        unsafe {
            super::super::ui::gdiplus_start();
            let names = [
                "a.ts",
                "a.tsx",
                "a.js",
                "a.rs",
                "a.py",
                "a.json",
                "a.md",
                "a.yml",
                "a.toml",
                "a.html",
                "a.css",
                "a.sh",
                "a.ps1",
                "a.cpp",
                "a.cs",
                "a.go",
                "a.sql",
                ".gitignore",
                "package.json",
                "dockerfile",
                ".env",
                "a.lock",
                "a.vue",
                "a.java",
                "a.php",
                "a.kt",
                "a.svelte",
                "a.xml",
                "a.ini",
                "readme.md",
                "license",
                "a.bat",
                "tsconfig.json",
                "a.d.ts",
                "a.test.ts",
                "makefile",
            ];
            let (w, h) = (1200, 480);
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader = BITMAPINFOHEADER {
                biSize: 40,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..std::mem::zeroed()
            };
            let mut bits = ptr::null_mut();
            let dc = CreateCompatibleDC(ptr::null_mut());
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
            SelectObject(dc, bmp);
            super::super::ui::fill(dc, RECT { left: 0, top: 0, right: w, bottom: h }, 0x202020, 0);
            for (i, n) in names.iter().enumerate() {
                let (Some(t), x, y) = (pick(n, false, 1, false), i as i32 % 12 * 100, i as i32 / 12 * 160) else {
                    panic!("{n}")
                };
                draw(dc, x + 4, y + 8, 20, t);
                draw(dc, x + 40, y + 4, 40, t);
                draw(dc, x + 15, y + 70, 70, t);
            }
            GdiFlush();
            let mut f = b"BM".to_vec();
            f.extend((54u32 + (w * h * 4) as u32).to_le_bytes());
            f.extend([0; 4]);
            f.extend(54u32.to_le_bytes());
            f.extend(std::slice::from_raw_parts(&bi.bmiHeader as *const _ as *const u8, 40));
            f.extend(std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize));
            std::fs::write(std::env::var("RX_ICONS_OUT").unwrap(), f).unwrap();
        }
    }
}
