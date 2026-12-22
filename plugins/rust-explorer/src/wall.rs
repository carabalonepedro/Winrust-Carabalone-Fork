//! The picture behind the desktop: one bitmap for the whole virtual screen, "fill"ed onto each monitor.
use windows_sys::Win32::{
    Foundation::RECT,
    Graphics::Gdi::*,
    UI::WindowsAndMessaging::{IMAGE_BITMAP, LR_LOADFROMFILE, LoadImageW},
};

/// The part of a bw x bh picture that "fill" shows on a cw x ch screen: centered, cropped to the screen's aspect.
/// (x, y, w, h) in the picture.
pub fn fill_src(bw: i32, bh: i32, cw: i32, ch: i32) -> (i32, i32, i32, i32) {
    let (sw, sh) = if bw as i64 * ch as i64 > bh as i64 * cw as i64 {
        (bh * cw / ch.max(1), bh)
    } else {
        (bw, bw * ch / cw.max(1))
    };
    ((bw - sw) / 2, (bh - sh) / 2, sw, sh)
}

/// Every monitor's rectangle, relative to the virtual screen's top-left (vx, vy).
pub fn monitors(vx: i32, vy: i32) -> Vec<RECT> {
    unsafe extern "system" fn each(_: HMONITOR, _: HDC, r: *mut RECT, lp: isize) -> i32 {
        unsafe { (*(lp as *mut Vec<RECT>)).push(*r) };
        1
    }
    let mut v: Vec<RECT> = Vec::new();
    unsafe { EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(each), &mut v as *mut _ as isize) };
    v.iter().map(|r| RECT { left: r.left - vx, top: r.top - vy, right: r.right - vx, bottom: r.bottom - vy }).collect()
}

/// The BMP for the whole virtual screen (vx, vy, cw x ch): scaled with "fill" onto each monitor on its own, so a second
/// monitor of another size or aspect gets a whole picture too. 0 = no wallpaper file.
pub fn load(vx: i32, vy: i32, cw: i32, ch: i32) -> isize {
    let Ok(base) = std::env::var("LOCALAPPDATA") else { return 0 };
    let path: Vec<u16> = format!(r"{base}\rs-shell\wallpaper.bmp").encode_utf16().chain([0]).collect();
    unsafe {
        let src = LoadImageW(std::ptr::null_mut(), path.as_ptr(), IMAGE_BITMAP, 0, 0, LR_LOADFROMFILE);
        if src.is_null() {
            return 0;
        }
        let mut bm: BITMAP = std::mem::zeroed();
        GetObjectW(src, size_of::<BITMAP>() as i32, &mut bm as *mut _ as _);
        let screen = GetDC(std::ptr::null_mut());
        let dst = CreateCompatibleBitmap(screen, cw, ch);
        let (sdc, ddc) = (CreateCompatibleDC(screen), CreateCompatibleDC(screen));
        let (o1, o2) = (SelectObject(sdc, src), SelectObject(ddc, dst));
        PatBlt(ddc, 0, 0, cw, ch, BLACKNESS); // the gaps between monitors of different heights
        SetStretchBltMode(ddc, HALFTONE);
        let mut mons = monitors(vx, vy);
        if mons.is_empty() {
            mons.push(RECT { left: 0, top: 0, right: cw, bottom: ch });
        }
        for m in mons {
            let (mw, mh) = (m.right - m.left, m.bottom - m.top);
            let (sx, sy, sw, sh) = fill_src(bm.bmWidth, bm.bmHeight, mw, mh);
            StretchBlt(ddc, m.left, m.top, mw, mh, sdc, sx, sy, sw, sh, SRCCOPY);
        }
        SelectObject(sdc, o1);
        SelectObject(ddc, o2);
        DeleteDC(sdc);
        DeleteDC(ddc);
        ReleaseDC(std::ptr::null_mut(), screen);
        DeleteObject(src);
        dst as isize
    }
}

pub fn paint(dc: HDC, bmp: isize, cw: i32, ch: i32) {
    unsafe {
        let m = CreateCompatibleDC(dc);
        let old = SelectObject(m, bmp as _);
        BitBlt(dc, 0, 0, cw, ch, m, 0, 0, SRCCOPY);
        SelectObject(m, old);
        DeleteDC(m);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fill_crops_to_the_screen_aspect() {
        assert_eq!(super::fill_src(1920, 1080, 1920, 1080), (0, 0, 1920, 1080));
        assert_eq!(super::fill_src(1920, 1080, 1080, 1080), (420, 0, 1080, 1080)); // square screen: the sides go
        assert_eq!(super::fill_src(1920, 1080, 2560, 1080), (0, 135, 1920, 810)); // ultrawide: top and bottom go
        assert_eq!(super::fill_src(100, 100, 0, 0).2, 100); // no division by zero
    }
}
