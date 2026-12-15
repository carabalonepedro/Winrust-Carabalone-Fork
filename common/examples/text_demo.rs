//! The same labels drawn by GDI's DrawTextW and by `text::draw_text`, one above the other, into a BMP:
//! `cargo run -p winrust-common --features text --example text_demo -- out.bmp`
use windows_sys::Win32::{Foundation::RECT, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| "text_demo.bmp".into());
    let (w, h) = (900i32, 300i32);
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: if std::env::var_os("BOTTOMUP").is_some() { h } else { -h },
            biPlanes: 1,
            biBitCount: 32,
            ..std::mem::zeroed()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        SelectObject(dc, bmp);
        let bg = CreateSolidBrush(0x00201C1C);
        FillRect(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, bg);
        SetBkMode(dc, TRANSPARENT as i32);
        let face: Vec<u16> = winrust_common::style::sans_face().encode_utf16().chain([0]).collect();
        let lines = [
            "Configurações do Windows   Gerenciador de Tarefas   Ctrl+Shift+Esc",
            "Fechar a janela minimiza para a bandeja",
        ];
        let mut y = 10;
        for (label, gdi) in [("GDI (hoje)", true), ("DirectWrite (novo)", false)] {
            for (px, weight) in [(12, 400), (13, 400), (14, 600), (20, 600)] {
                let font = CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
                let old = SelectObject(dc, font);
                SetTextColor(dc, 0x00F0F0F0);
                let s: Vec<u16> = format!("{label} {px}px: {}", lines[(px == 13) as usize]).encode_utf16().collect();
                let mut r = RECT { left: 16, top: y, right: w - 16, bottom: y + px + 14 };
                let flags = DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
                if gdi {
                    DrawTextW(dc, s.as_ptr(), s.len() as i32, &mut r, flags);
                } else {
                    winrust_common::text::draw_text(dc, s.as_ptr(), s.len() as i32, &mut r, flags);
                }
                SelectObject(dc, old);
                DeleteObject(font);
                y += px + 16;
            }
            y += 12;
        }
        // rounded boxes: GDI on the left, the smooth one on the right
        let fill = CreateSolidBrush(0x00D77800);
        let pen = CreatePen(PS_SOLID, 1, 0x00F0F0F0);
        let (ob, op) = (SelectObject(dc, fill), SelectObject(dc, pen));
        RoundRect(dc, 560, 20, 700, 110, 32, 32);
        winrust_common::text::round_rect(dc, 720, 20, 860, 110, 32, 32);
        SelectObject(dc, ob);
        SelectObject(dc, op);
        {
            let all = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize);
            let a: Vec<u32> =
                (40..90).flat_map(|y| (735..845).map(move |x| (y * w + x) as usize)).map(|i| all[i] >> 24).collect();
            println!("box alpha before text: min {} max {}", a.iter().min().unwrap(), a.iter().max().unwrap());
        }
        let t: Vec<u16> = "Sobre a caixa".encode_utf16().collect();
        let mut tr = RECT { left: 730, top: 50, right: 850, bottom: 80 };
        winrust_common::text::draw_text(dc, t.as_ptr(), t.len() as i32, &mut tr, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
        let all = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize);
        let inside = (40..90).flat_map(|y| (735..845).map(move |x| (y * w + x) as usize)).map(|i| all[i] >> 24);
        println!("alpha inside the box under the text: min {}", inside.min().unwrap());
        let px = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize);
        let mut hist = std::collections::BTreeMap::new();
        for p in px {
            *hist.entry(p >> 24).or_insert(0u32) += 1;
        }
        println!("alpha histogram: {hist:?}");
        // BMP: file header + info header + the top-down pixels
        let px = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
        let mut f = Vec::new();
        f.extend(b"BM");
        f.extend((54 + px.len() as u32).to_le_bytes());
        f.extend([0u8; 4]);
        f.extend(54u32.to_le_bytes());
        f.extend(std::slice::from_raw_parts(&bmi.bmiHeader as *const _ as *const u8, 40));
        f.extend(px);
        std::fs::write(&out, f).unwrap();
        let _ = DrawTextW; // both used above
        let _ = MB_OK;
    }
}
