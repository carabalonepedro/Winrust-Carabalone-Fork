//! Interactive crop with free-angle rotation and WIC PNG/JPEG save for photoview (#5550).
use crate::decode::Img;
use std::path::{Path, PathBuf};
use windows::{
    Win32::{Foundation::GENERIC_WRITE, Graphics::Imaging::*, System::Com::*},
    core::*,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CropRect {
    /// Normalized image coordinates in [0.0, 1.0].
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
    /// Rotation angle in degrees (-45.0..=45.0).
    pub angle_deg: f64,
}

impl Default for CropRect {
    fn default() -> Self {
        Self { x0: 0.1, y0: 0.1, x1: 0.9, y1: 0.9, angle_deg: 0.0 }
    }
}

impl CropRect {
    pub fn normalized(self) -> Self {
        let x0 = self.x0.min(self.x1).clamp(0.0, 1.0);
        let x1 = self.x0.max(self.x1).clamp(0.0, 1.0);
        let y0 = self.y0.min(self.y1).clamp(0.0, 1.0);
        let y1 = self.y0.max(self.y1).clamp(0.0, 1.0);
        Self { x0, y0, x1, y1, angle_deg: self.angle_deg.clamp(-45.0, 45.0) }
    }
}

/// Bilinear-sampled crop & free-angle rotation around image center.
pub fn apply_crop(img: &Img, crop: CropRect, bg: [u8; 3]) -> Img {
    let c = crop.normalized();
    let (sw, sh) = (img.w.max(1) as f64, img.h.max(1) as f64);
    let px0 = (c.x0 * sw).floor().clamp(0.0, sw - 1.0);
    let py0 = (c.y0 * sh).floor().clamp(0.0, sh - 1.0);
    let px1 = (c.x1 * sw).ceil().clamp(px0 + 1.0, sw);
    let py1 = (c.y1 * sh).ceil().clamp(py0 + 1.0, sh);
    let dw = (px1 - px0).round().max(1.0) as i32;
    let dh = (py1 - py0).round().max(1.0) as i32;

    let (cx, cy) = (sw * 0.5, sh * 0.5);
    let rad = -c.angle_deg.to_radians();
    let (sin_a, cos_a) = rad.sin_cos();
    let iw = img.w as usize;
    let ih = img.h as usize;

    let mut out = vec![0u8; dw as usize * dh as usize * 4];
    for dy in 0..dh as usize {
        for dx in 0..dw as usize {
            let ux = px0 + dx as f64 + 0.5 - cx;
            let uy = py0 + dy as f64 + 0.5 - cy;
            let sx = ux * cos_a - uy * sin_a + cx - 0.5;
            let sy = ux * sin_a + uy * cos_a + cy - 0.5;
            let dst = (dy * dw as usize + dx) * 4;
            if sx < 0.0 || sy < 0.0 || sx >= (iw - 1) as f64 || sy >= (ih - 1) as f64 {
                // Edge fallback: clamp if within 0.5 px of edge, else background color
                if sx >= -0.5 && sy >= -0.5 && sx <= iw as f64 - 0.5 && sy <= ih as f64 - 0.5 {
                    let ix = sx.round().clamp(0.0, (iw - 1) as f64) as usize;
                    let iy = sy.round().clamp(0.0, (ih - 1) as f64) as usize;
                    let s = (iy * iw + ix) * 4;
                    out[dst..dst + 4].copy_from_slice(&img.bgra[s..s + 4]);
                } else {
                    out[dst] = bg[0];
                    out[dst + 1] = bg[1];
                    out[dst + 2] = bg[2];
                    out[dst + 3] = 255;
                }
                continue;
            }
            let x0 = sx.floor() as usize;
            let y0 = sy.floor() as usize;
            let fx = sx - x0 as f64;
            let fy = sy - y0 as f64;
            let p00 = (y0 * iw + x0) * 4;
            let p10 = p00 + 4;
            let p01 = p00 + iw * 4;
            let p11 = p01 + 4;
            for ch in 0..3 {
                let top = img.bgra[p00 + ch] as f64 * (1.0 - fx) + img.bgra[p10 + ch] as f64 * fx;
                let bot = img.bgra[p01 + ch] as f64 * (1.0 - fx) + img.bgra[p11 + ch] as f64 * fx;
                out[dst + ch] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
            }
            out[dst + 3] = 255;
        }
    }
    Img { w: dw, h: dh, bgra: out }
}

/// Generates a non-clobbering sibling path (`photo_crop.png`, `photo_crop (2).png`, ...).
pub fn cropped_path(orig: &Path) -> PathBuf {
    let dir = orig.parent().unwrap_or_else(|| Path::new("."));
    let stem = orig.file_stem().unwrap_or_default().to_string_lossy();
    let ext = match orig.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("jpg" | "jpeg" | "jfif") => "jpg",
        _ => "png",
    };
    let first = dir.join(format!("{stem}_crop.{ext}"));
    if !first.exists() {
        return first;
    }
    for n in 2..1000u32 {
        let p = dir.join(format!("{stem}_crop ({n}).{ext}"));
        if !p.exists() {
            return p;
        }
    }
    first
}

/// Saves `img` via WIC (PNG or JPEG depending on `dest` extension).
pub fn save_wic(img: &Img, dest: &Path) -> Result<()> {
    let is_jpg = dest
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"));
    let container = if is_jpg { &GUID_ContainerFormatJpeg } else { &GUID_ContainerFormatPng };
    unsafe {
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = f.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(dest.as_os_str()), GENERIC_WRITE.0)?;
        let enc = f.CreateEncoder(container, std::ptr::null())?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        let mut props = None;
        enc.CreateNewFrame(&mut frame, &mut props)?;
        let frame = frame.ok_or_else(|| Error::from_hresult(HRESULT(-1)))?;
        frame.Initialize(props.as_ref())?;
        frame.SetSize(img.w as u32, img.h as u32)?;
        let mut fmt = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut fmt)?;
        if fmt == GUID_WICPixelFormat32bppBGRA {
            let stride = img.w as u32 * 4;
            frame.WritePixels(img.h as u32, stride, &img.bgra)?;
        } else if fmt == GUID_WICPixelFormat24bppBGR {
            // WIC's JPEG encoder negotiates 32bppBGRA down to 24bppBGR; pack 3 bytes/pixel cleanly.
            let mut bgr = Vec::with_capacity((img.w * img.h * 3) as usize);
            for px in img.bgra.as_chunks::<4>().0 {
                bgr.extend_from_slice(&px[..3]);
            }
            let stride = img.w as u32 * 3;
            frame.WritePixels(img.h as u32, stride, &bgr)?;
        } else {
            return Err(Error::from_hresult(HRESULT(-2147467259)));
        }
        frame.Commit()?;
        enc.Commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_and_wic_save_roundtrip() {
        let mut bgra = vec![0u8; 4 * 4 * 4];
        for y in 0..4usize {
            for x in 0..4usize {
                let i = (y * 4 + x) * 4;
                bgra[i] = (x * 60) as u8;
                bgra[i + 1] = (y * 60) as u8;
                bgra[i + 2] = 200;
                bgra[i + 3] = 255;
            }
        }
        let img = Img { w: 4, h: 4, bgra };
        let cropped = apply_crop(&img, CropRect { x0: 0.25, y0: 0.25, x1: 0.75, y1: 0.75, angle_deg: 0.0 }, [0, 0, 0]);
        assert_eq!((cropped.w, cropped.h), (2, 2));
        crate::decode::com_init();
        for ext in ["png", "jpg"] {
            let p = std::env::temp_dir().join(format!("photoview-crop-test-{}.{ext}", std::process::id()));
            save_wic(&cropped, &p).unwrap();
            let decoded = crate::decode::decode(&p.to_string_lossy(), [0, 0, 0]).unwrap();
            let _ = std::fs::remove_file(&p);
            assert_eq!((decoded.w, decoded.h), (2, 2));
        }
    }
}
