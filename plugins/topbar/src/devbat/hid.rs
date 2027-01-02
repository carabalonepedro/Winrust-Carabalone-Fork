use super::*;

unsafe fn hid_paths() -> Vec<(String, Vec<u16>)> {
    unsafe {
        let mut g: GUID = zeroed();
        HidD_GetHidGuid(&mut g);
        let mut len = 0u32;
        if CM_Get_Device_Interface_List_SizeW(&mut len, &g, null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS
        {
            return Vec::new();
        }
        let mut buf = vec![0u16; len as usize];
        if CM_Get_Device_Interface_ListW(&g, null(), buf.as_mut_ptr(), len, CM_GET_DEVICE_INTERFACE_LIST_PRESENT)
            != CR_SUCCESS
        {
            return Vec::new();
        }
        buf.split(|&c| c == 0)
            .filter(|p| !p.is_empty())
            .map(|p| (String::from_utf16_lossy(p).to_lowercase(), p.iter().copied().chain([0]).collect()))
            .collect()
    }
}

/// A HID collection opened for overlapped I/O: every read and write gives up after 1.5 s, so a device that does not
/// answer (asleep, out of range) cannot hold up the poller. A mouse behind a Logitech receiver takes up to ~0.8 s.
struct Hid(HANDLE);

impl Hid {
    unsafe fn open(path: &[u16], access: u32) -> Option<Hid> {
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            )
        };
        (h != INVALID_HANDLE_VALUE).then(|| Hid(h))
    }
    unsafe fn write(&self, b: &[u8]) -> bool {
        unsafe { self.io(b.as_ptr().cast_mut(), b.len(), true) }.is_some()
    }
    unsafe fn read(&self, b: &mut [u8]) -> Option<usize> {
        unsafe { self.io(b.as_mut_ptr(), b.len(), false) }
    }
    unsafe fn io(&self, p: *mut u8, n: usize, write: bool) -> Option<usize> {
        unsafe {
            let mut ov: OVERLAPPED = zeroed();
            ov.hEvent = CreateEventW(null(), 1, 0, null());
            if ov.hEvent.is_null() {
                return None;
            }
            let ok = if write {
                WriteFile(self.0, p, n as u32, null_mut(), &mut ov)
            } else {
                ReadFile(self.0, p, n as u32, null_mut(), &mut ov)
            };
            let mut got = 0u32;
            let done = (ok != 0 || GetLastError() == ERROR_IO_PENDING)
                && WaitForSingleObject(ov.hEvent, 1500) == WAIT_OBJECT_0
                && GetOverlappedResult(self.0, &ov, &mut got, 0) != 0;
            if !done {
                CancelIoEx(self.0, &ov);
                GetOverlappedResult(self.0, &ov, &mut got, 1); // the buffer must outlive the cancelled request
            }
            CloseHandle(ov.hEvent);
            done.then_some(got as usize)
        }
    }
}

impl Drop for Hid {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// The devices that keep their level to themselves: a DualSense, a Logitech mouse or keyboard on a receiver (HID++), a
/// SteelSeries Arctis Nova 7 headset on its dongle.
pub(super) unsafe fn hid_devices() -> Vec<Dev> {
    let paths = unsafe { hid_paths() };
    let mut out = Vec::new();
    let read_write = GENERIC_READ | GENERIC_WRITE;
    for (s, path) in &paths {
        if s.contains("054c")
            && ["pid&0ce6", "pid_0ce6", "pid&0df2", "pid_0df2"].iter().any(|p| s.contains(p))
            && let Some((pct, charging)) = unsafe { Hid::open(path, GENERIC_READ).and_then(|h| read_dualsense(&h)) }
        {
            out.push(Dev {
                name: if s.contains("0df2") { "DualSense Edge" } else { "DualSense" }.into(),
                pct,
                charging,
                glyph: "\u{E7FC}",
            });
        }
        // the receiver's HID++ pair: short reports (0x10) go out on Col01, the long answers (0x11) come back on Col02
        if s.contains("vid_046d") && s.contains("&mi_02&col01") {
            let long = paths.iter().find(|(l, _)| hidpp_pair(s, l));
            if let (Some(short), Some(long)) =
                (unsafe { Hid::open(path, read_write) }, long.and_then(|(_, l)| unsafe { Hid::open(l, read_write) }))
            {
                // shortcut: device slots 1..=2 only (one mouse, maybe a keyboard); a Unifying receiver with more is rare
                out.extend((1..=2).filter_map(|dev| unsafe { logitech(&short, &long, dev) }));
            }
        }
        // shortcut: only the Arctis Nova 7 Gen 2 (1038:227E) is checked; other Arctis models answer other commands
        if s.contains("vid_1038&pid_227e&mi_03")
            && let Some(pct) = unsafe { Hid::open(path, read_write).and_then(|h| read_arctis(&h)) }
        {
            out.push(Dev { name: "Arctis Nova 7".into(), pct, charging: false, glyph: "\u{E7F6}" });
        }
    }
    out
}

/// `long` is the Col02 sibling of the Col01 interface `short` (same device instance, next collection).
pub(super) fn hidpp_pair(short: &str, long: &str) -> bool {
    let inst = |p: &str| p.split('#').nth(2).map(|i| i[..i.len().saturating_sub(4)].to_string());
    long.replace("&col02", "&col01").split('#').nth(1) == short.split('#').nth(1)
        && inst(long) == inst(short)
        && long.contains("&col02")
}

unsafe fn read_dualsense(h: &Hid) -> Option<(u8, bool)> {
    // Requesting calibration (feature 0x05) changes the Bluetooth report format for every reader, including games.
    // Leave that choice to the game. The basic report has no battery; keep Windows' reading if one exists.
    let mut r = [0u8; 128];
    let n = unsafe { h.read(&mut r) }?;
    battery_of_report(&r[..n])
}

/// One HID++ 2.0 request to device slot `dev` of a receiver and its answer (feature `feat`, function `func`).
unsafe fn hidpp(short: &Hid, long: &Hid, dev: u8, feat: u8, func: u8, params: [u8; 3]) -> Option<[u8; 20]> {
    const SW: u8 = 0x0a; // our software id, to tell our answers from G HUB's
    let id = func << 4 | SW;
    if !unsafe { short.write(&[0x10, dev, feat, id, params[0], params[1], params[2]]) } {
        return None;
    }
    let mut r = [0u8; 20];
    for _ in 0..8 {
        // other software and the device's own notices share the channel
        let n = unsafe { long.read(&mut r) }?;
        if n >= 5 && r[..4] == [0x11, dev, feat, id] {
            return Some(r);
        }
    }
    None
}

/// A Logitech device behind a receiver: its Unified Battery (0x1004) level and its name (0x0005).
/// shortcut: devices with only the older Battery Voltage feature (0x1001) are not read; add its voltage curve if one shows up
unsafe fn logitech(short: &Hid, long: &Hid, dev: u8) -> Option<Dev> {
    let feature = |id: u16| {
        unsafe { hidpp(short, long, dev, 0, 0, [(id >> 8) as u8, id as u8, 0]) }.map(|r| r[4]).filter(|&i| i != 0)
    };
    let bat = feature(0x1004)?;
    let pct = unsafe { hidpp(short, long, dev, bat, 1, [0; 3]) }?[4].min(100);
    let info = feature(0x0005); // DeviceNameType
    let name = info.and_then(|f| {
        let len = unsafe { hidpp(short, long, dev, f, 0, [0; 3]) }?[4] as usize;
        let mut b = Vec::new();
        while b.len() < len {
            let r = unsafe { hidpp(short, long, dev, f, 1, [b.len() as u8, 0, 0]) }?;
            b.extend_from_slice(&r[4..20]);
        }
        b.truncate(len);
        Some(String::from_utf8_lossy(&b).trim().to_string())
    });
    let name = name.filter(|n| !n.is_empty()).unwrap_or_else(|| "Logitech".into());
    let kind = info.and_then(|f| unsafe { hidpp(short, long, dev, f, 2, [0; 3]) }).map(|r| r[4]);
    Some(Dev { glyph: logitech_glyph(kind).unwrap_or_else(|| glyph(0, &name)), name, pct, charging: false })
}

/// HID++ getDeviceType: 0 keyboard, 3 mouse, 4 trackpad, 5 trackball, 8 headset, 11/12 joystick/gamepad.
fn logitech_glyph(kind: Option<u8>) -> Option<&'static str> {
    match kind? {
        0 | 2 => Some("\u{E765}"),
        3..=5 => Some("\u{E962}"),
        8 => Some("\u{E7F6}"),
        11 | 12 => Some("\u{E7FC}"),
        _ => None,
    }
}

unsafe fn read_arctis(h: &Hid) -> Option<u8> {
    let mut r = [0u8; 65];
    r[1] = 0xb0;
    if !unsafe { h.write(&r) } {
        return None;
    }
    for _ in 0..4 {
        let n = unsafe { h.read(&mut r) }?;
        if let Some(p) = arctis_level(&r[..n]) {
            return Some(p);
        }
    }
    None
}

/// The answer to 0xb0: `00 b0 <state> <percent>`; state 0 = the headset is off (the dongle still answers).
pub(super) fn arctis_level(r: &[u8]) -> Option<u8> {
    match r {
        [0, 0xb0, state, pct, ..] if *state != 0 && *pct <= 100 => Some(*pct),
        _ => None,
    }
}

/// DualSense (percentage, charging). The high nibble reports charging (1) or full (2), independent of the level.
pub(super) fn battery_of_report(r: &[u8]) -> Option<(u8, bool)> {
    let b = match (r.first(), r.len()) {
        (Some(0x31), n) if n > 54 => r[54],
        (Some(0x01), 64) => r[53], // USB only. Windows can pad a basic Bluetooth report to 78 bytes.
        _ => return None,
    };
    let state = b >> 4;
    let pct = if state == 2 { 100 } else { ((b & 0x0f) * 10 + 5).min(100) };
    Some((pct, state == 1))
}
