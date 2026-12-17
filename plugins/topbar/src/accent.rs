//! Windows' accent colour follows the look chosen in WinRust. Windows kept a colour of its own, and went back to its light
//! blue when something reset it, so its windows and those of the apps did not match ours. The bar looks once a second (two
//! registry reads) and puts the colour right; what was there before is kept and comes back when this is switched off
//! (bar settings) or WinRust is removed (`topbar --accent-restore`).
use super::*;
use winrust_common::{
    reg,
    style::{self, Style},
};

const DWM: &str = r"HKCU\Software\Microsoft\Windows\DWM";
const ACCENT: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Accent";
const DWORDS: [(&str, &str); 5] = [
    (DWM, "AccentColor"),
    (DWM, "ColorizationColor"),
    (DWM, "ColorizationAfterglow"),
    (ACCENT, "AccentColorMenu"),
    (ACCENT, "StartColorMenu"),
];
const PALETTE: &str = "AccentPalette";

/// The colour (COLORREF) Windows should have. The fork's own pair shares the ember one: graphite, Zinco's accent, would leave
/// Windows with no colour at all.
fn wanted() -> u32 {
    let own = style::style().own() && style::custom_colors().is_none_or(|c| c[4] == u32::MAX);
    if own { style::pal_of(Style::Brasa).accent } else { style::pal().accent }
}

/// Windows' eight entries: three lighter shades, the colour, three darker ones, and one it keeps for itself.
fn shades(c: u32) -> [u32; 7] {
    let (white, black) = (0xFF_FFFF, 0);
    [
        style::mix(c, white, 0.6),
        style::mix(c, white, 0.4),
        style::mix(c, white, 0.2),
        c,
        style::mix(c, black, 0.2),
        style::mix(c, black, 0.4),
        style::mix(c, black, 0.6),
    ]
}

/// A COLORREF as the DWORDS above hold it: the first, AccentColor, and the two of the menu are ABGR, DWM's other two ARGB.
fn dwords(c: u32) -> [u32; 5] {
    let abgr = |c: u32| 0xFF00_0000 | c;
    let argb = 0xC400_0000 | (c & 0xFF) << 16 | c & 0xFF00 | c >> 16 & 0xFF;
    [abgr(c), argb, argb, abgr(c), abgr(shades(c)[4])]
}

/// `old`'s last entry stays: it is not a shade of the colour.
fn palette(c: u32, old: &[u8]) -> Vec<u8> {
    let mut v: Vec<u8> = shades(c).iter().flat_map(|s| s.to_le_bytes()).collect();
    v.extend(old.get(28..32).unwrap_or(&[0x88, 0x17, 0x98, 0]));
    v
}

fn read_palette() -> Vec<u8> {
    reg::values(ACCENT).into_iter().find(|v| v.0.eq_ignore_ascii_case(PALETTE)).map(|v| v.2).unwrap_or_default()
}

fn kept() -> PathBuf {
    appdata_file("topbar-windows-accent.txt")
}

/// The colours as text, one line each in the order of DWORDS and then the palette; `-` = the value was not there.
fn snapshot() -> String {
    let mut s: String =
        DWORDS.iter().map(|(k, n)| reg::get_dword(k, n).map_or("-\n".into(), |v| format!("{v:08X}\n"))).collect();
    let p = read_palette();
    s += &if p.is_empty() { "-".into() } else { p.iter().map(|b| format!("{b:02X}")).collect::<String>() };
    s
}

fn parse(text: &str) -> Option<([Option<u32>; 5], Option<Vec<u8>>)> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    if lines.len() != 6 {
        return None;
    }
    let mut d = [None; 5];
    for (d, l) in d.iter_mut().zip(&lines) {
        *d = if *l == "-" { None } else { Some(u32::from_str_radix(l, 16).ok()?) };
    }
    let p = match lines[5] {
        "-" => None,
        h if h.len() == 64 && h.is_ascii() => {
            Some((0..32).map(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).ok()).collect::<Option<Vec<u8>>>()?)
        }
        _ => return None,
    };
    Some((d, p))
}

/// Held over everything that reads or writes the kept colours: switching off and on again at once must not lose them.
static FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn write(d: [Option<u32>; 5], p: Option<Vec<u8>>) {
    match p {
        Some(p) => _ = reg::set_binary(ACCENT, PALETTE, &p),
        None => _ = reg::delete_value(ACCENT, PALETTE),
    }
    for ((k, n), v) in DWORDS.iter().zip(d) {
        match v {
            Some(v) => _ = reg::set_dword(k, n, v),
            None => _ = reg::delete_value(k, n),
        }
    }
}

/// Waits for every window, so never on the bar's thread.
fn announce_colors() {
    let what = wide("ImmersiveColorSet");
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            what.as_ptr() as LPARAM,
            SMTO_ABORTIFHUNG,
            200,
            null_mut(),
        )
    };
}

/// Once a second, on the bar's thread.
pub(crate) fn tick() {
    thread_local! { static GATE: Cell<(u64, u32)> = const { Cell::new((0, 0)) }; }
    static BUSY: AtomicBool = AtomicBool::new(false);
    if opt(Opt::OwnWinAccent) != 0 || BUSY.load(Relaxed) {
        return;
    }
    let c = wanted();
    let want = dwords(c);
    if [0, 3].iter().all(|&i| reg::get_dword(DWORDS[i].0, DWORDS[i].1) == Some(want[i])) {
        return;
    }
    // another program may insist on its own colour: three tries a minute
    let (next, ok) = drift_gate(GATE.get(), unsafe { now_ms() });
    GATE.set(next);
    if !ok {
        return;
    }
    BUSY.store(true, Relaxed);
    thread::spawn(move || {
        let lock = FILE.lock().unwrap();
        // without the old colours on disk there would be no way back; switched off meanwhile: not ours any more
        let on = opt(Opt::OwnWinAccent) == 0 && (kept().exists() || std::fs::write(kept(), snapshot()).is_ok());
        if on {
            write(want.map(Some), Some(palette(c, &read_palette())));
        }
        drop(lock);
        if on {
            announce_colors();
        }
        BUSY.store(false, Relaxed);
    });
}

/// Windows gets the colours it had before WinRust back.
pub(crate) fn restore() {
    let lock = FILE.lock().unwrap();
    let Some((d, p)) = std::fs::read_to_string(kept()).ok().as_deref().and_then(parse) else { return };
    write(d, p);
    let _ = std::fs::remove_file(kept());
    drop(lock);
    announce_colors();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_value_has_its_own_byte_order() {
        // Windows' own blue, as Windows 11 writes it (the shade for the menu is ours)
        let d = dwords(style::rgb(0, 0x78, 0xD7));
        assert_eq!(d[..4], [0xFFD7_7800, 0xC400_78D7, 0xC400_78D7, 0xFFD7_7800]);
        let p = palette(style::rgb(0, 0x78, 0xD7), &[7; 32]);
        assert_eq!(p.len(), 32);
        assert_eq!(p[12..16], [0, 0x78, 0xD7, 0]);
        assert_eq!(p[28..], [7; 4]);
    }

    #[test]
    fn the_old_colours_survive_the_file() {
        let palette = "00".repeat(31) + "FF";
        let (d, p) = parse(&format!("FFD77800\n-\nC40078D7\r\nFFD77800\nFFBA5F00\n{palette}")).unwrap();
        assert_eq!(d, [Some(0xFFD7_7800), None, Some(0xC400_78D7), Some(0xFFD7_7800), Some(0xFFBA_5F00)]);
        assert_eq!(p.unwrap()[31], 255);
        assert!(parse("FFD77800").is_none());
    }
}
