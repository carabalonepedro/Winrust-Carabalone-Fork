//! Code shared by the WinRust programs: the language switch (`t!`, `tf!`, `lang!`, `en!`), the NTFS MFT reader, Win+D.
//! Use it with `#[macro_use] extern crate winrust_common;` at the crate root.
//!
//! The language of %LOCALAPPDATA%\WinRust\lang.txt ("en", "ru", "ja", "pt" or "zh", written by the language list in the
//! installer and in rust-settings); until one is picked, the Windows display language (English if untranslated).
//! Every program follows a switch live: the file is read again at most once a second, and the switch broadcasts the
//! "style changed" message (`style::msg()`, which makes windows repaint and re-read it at once).
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed},
};

#[cfg(feature = "audio")]
pub mod audio;
pub mod desktop;
pub mod eco;
pub mod fg;
pub mod files;
pub mod frame;
pub mod journal;
pub mod launch;
pub mod mem;
pub mod mft;
pub mod mods;
pub mod motion;
pub mod power;
pub mod proc;
pub mod reg;
pub mod search;
pub mod settings;
pub mod style;
pub mod svc;
pub mod tables;
#[cfg(feature = "text")]
pub mod text;
pub mod wallpaper;
pub mod wsl;

/// Console programs print the UI language, and Rust writes UTF-8: a console decodes those bytes with its output code page,
/// which is 936 on a Chinese Windows, so every non-ASCII line would come out as noise. Switch this window's output code
/// page to UTF-8. A pipe or a file is left alone: another program reads those bytes as UTF-8 anyway (rtaskmgr reads rs-du).
pub fn utf8_console() {
    use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE, SetConsoleOutputCP};
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0u32;
        if !h.is_null()
            && h != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE
            && GetConsoleMode(h, &mut mode) != 0
        {
            SetConsoleOutputCP(65001);
        }
    }
}

/// wlanapi.dll exists. Windows Server without the Wireless LAN Service feature has none; topbar and rust-settings load it
/// only on first use (/DELAYLOAD in their build.rs) so they start there anyway (#390). Ask this before any Wlan* call:
/// a delay-loaded call into a missing DLL ends the process.
pub fn wlan_api() -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
        let name: Vec<u16> = "wlanapi.dll".encode_utf16().chain([0]).collect();
        !unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_null() // stays loaded for the delay-load stubs
    })
}

/// The installed rust-explorer.
pub fn file_manager() -> Option<PathBuf> {
    std::env::var_os("ProgramFiles")
        .map(|pf| PathBuf::from(pf).join(r"rust-explorer\rust-explorer.exe"))
        .filter(|p| p.is_file())
}

/// Redirect Windows Explorer entry points only while the replacement is enabled.
pub fn replacement_file_manager() -> Option<PathBuf> {
    (reg::get_dword(r"HKCU\Software\rs-shell", "ReplaceExplorer") == Some(1)).then(file_manager).flatten()
}

/// "Show in folder": opens `path`'s folder with the file selected in the installed rust-explorer, else in Windows Explorer.
pub fn reveal(path: &str) {
    use std::{os::windows::process::CommandExt, process::Command};
    let _ = match file_manager() {
        Some(rx) => Command::new(rx).raw_arg(format!("/select,\"{path}\"")).spawn(),
        None => Command::new("explorer.exe").raw_arg(format!("/select,\"{path}\"")).spawn(),
    };
}

pub const THIS_PC: &str = "shell:MyComputerFolder";

pub fn is_this_pc_address(address: &str) -> bool {
    [THIS_PC, "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"]
        .iter()
        .any(|known| address.eq_ignore_ascii_case(known))
}

/// Open the supported This PC address in the active replacement; leave other addresses alone.
pub fn open_this_pc(address: &str) -> bool {
    is_this_pc_address(address)
        && replacement_file_manager().is_some_and(|exe| launch::executable_args(&exe, &[THIS_PC]))
}

/// The UI languages. The Windows display language by default (English if untranslated); the choice lives in %LOCALAPPDATA%\WinRust\lang.txt.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En,
    Ru,
    Ja,
    Pt,
    Zh,
    /// Czech: texts without `cs:` show the English one (#259).
    Cs,
    Es,
    De,
    Fr,
    Tr,
    ZhTw,
    Ko,
}

impl Lang {
    /// The name of the language in itself (for the switch button).
    pub fn name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Ru => "Русский",
            Lang::Ja => "日本語",
            Lang::Pt => "Português",
            Lang::Zh => "简体中文",
            Lang::Cs => "Čeština",
            Lang::ZhTw => "繁體中文",
            Lang::Tr => "Türkçe",
            Lang::Fr => "Français",
            Lang::De => "Deutsch",
            Lang::Es => "Español",
            Lang::Ko => "한국어",
        }
    }
    /// The language after this one: the switch button goes round them.
    pub fn next(self) -> Lang {
        match self {
            Lang::En => Lang::Ru,
            Lang::Ru => Lang::Ja,
            Lang::Ja => Lang::Pt,
            Lang::Pt => Lang::Zh,
            Lang::Zh => Lang::Cs,
            Lang::Cs => Lang::Es,
            Lang::Es => Lang::De,
            Lang::De => Lang::Fr,
            Lang::Fr => Lang::Tr,
            Lang::Tr => Lang::ZhTw,
            Lang::ZhTw => Lang::Ko,
            Lang::Ko => Lang::En,
        }
    }
    fn code(self) -> &'static str {
        ["en", "ru", "ja", "pt", "zh", "cs", "es", "de", "fr", "tr", "zh-TW", "ko"][self as usize]
    }
    /// The language of a code or a lang.txt line (`en`, `ru`, `ja`, `pt`, `zh`; `zh-CN` and `zh_CN` work too).
    pub fn parse(s: &str) -> Lang {
        let s = s.trim().to_ascii_lowercase().replace('_', "-");
        if ["zh-tw", "zh-hk", "zh-mo", "zh-hant"].iter().any(|p| s.starts_with(p)) {
            return Lang::ZhTw;
        }
        match s.get(..2) {
            Some("ru") => Lang::Ru,
            Some("ja") => Lang::Ja,
            Some("pt") => Lang::Pt,
            Some("zh") => Lang::Zh,
            Some("cs") => Lang::Cs,
            Some("tr") => Lang::Tr,
            Some("fr") => Lang::Fr,
            Some("de") => Lang::De,
            Some("es") => Lang::Es,
            Some("ko") => Lang::Ko,
            _ => Lang::En,
        }
    }
}

static LANG: AtomicU8 = AtomicU8::new(u8::MAX); // MAX = not read yet, else a `Lang`
static LANG_AT: AtomicU64 = AtomicU64::new(0); // when lang.txt was last read, ms since 1970

fn file() -> Option<PathBuf> {
    crate::shared_file("lang.txt")
}

/// The current language at run time. In code that has unit tests use `lang!()` instead: it is always Russian under `cargo test`.
pub fn lang() -> Lang {
    if now_ms().saturating_sub(LANG_AT.load(Relaxed)) > 1000 {
        reload_lang(); // another WinRust program may have switched it
    }
    match LANG.load(Relaxed) {
        0 => Lang::En,
        1 => Lang::Ru,
        2 => Lang::Ja,
        3 => Lang::Pt,
        4 => Lang::Zh,
        5 => Lang::Cs,
        6 => Lang::Es,
        7 => Lang::De,
        8 => Lang::Fr,
        9 => Lang::Tr,
        10 => Lang::ZhTw,
        11 => Lang::Ko,
        _ => {
            let l = file().and_then(|f| std::fs::read_to_string(f).ok()).map_or_else(system_lang, |s| Lang::parse(&s));
            LANG.store(l as u8, Relaxed);
            LANG_AT.store(now_ms(), Relaxed);
            l
        }
    }
}

/// Until a language is picked (no lang.txt yet, e.g. the installer's first start): the Windows display language,
/// English when we have no translation for it (#172).
fn system_lang() -> Lang {
    lang_of_langid(unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() })
}

/// The language of a Windows LANGID, by its primary language (the low 10 bits).
fn lang_of_langid(id: u16) -> Lang {
    match id & 0x3FF {
        0x19 => Lang::Ru,
        0x11 => Lang::Ja,
        0x16 => Lang::Pt,
        0x04 if matches!(id >> 10, 1 | 3 | 5) => Lang::ZhTw, // Taiwan, Hong Kong, Macau
        0x04 => Lang::Zh,
        0x05 => Lang::Cs,
        0x1F => Lang::Tr,
        0x0C => Lang::Fr,
        0x07 => Lang::De,
        0x0A => Lang::Es,
        0x12 => Lang::Ko,
        _ => Lang::En,
    }
}

#[test]
fn langid_maps_to_ui_language() {
    assert_eq!(lang_of_langid(0x0419), Lang::Ru); // ru-RU
    assert_eq!(lang_of_langid(0x0411), Lang::Ja);
    assert_eq!(lang_of_langid(0x0416), Lang::Pt); // pt-BR
    assert_eq!(lang_of_langid(0x0816), Lang::Pt); // pt-PT
    assert_eq!(lang_of_langid(0x0804), Lang::Zh); // zh-CN
    assert_eq!(lang_of_langid(0x0409), Lang::En);
    assert_eq!(lang_of_langid(0x0405), Lang::Cs); // cs-CZ
    assert_eq!(lang_of_langid(0x0C0A), Lang::Es); // es-ES
    assert_eq!(lang_of_langid(0x0407), Lang::De); // de-DE
    assert_eq!(lang_of_langid(0x040C), Lang::Fr); // fr-FR
    assert_eq!(lang_of_langid(0x041F), Lang::Tr); // tr-TR
    assert_eq!(lang_of_langid(0x0404), Lang::ZhTw); // zh-TW
    assert_eq!(lang_of_langid(0x0C04), Lang::ZhTw); // zh-HK
    assert_eq!(lang_of_langid(0x0412), Lang::Ko); // ko-KR
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// The Windows build number (19045 = Windows 10 22H2, 22000 and up = Windows 11), read once. 0 if the registry will not say.
pub fn windows_build() -> u32 {
    static BUILD: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *BUILD.get_or_init(|| {
        reg::get_text(r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuildNumber")
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    })
}

/// Windows 11 or later: the taskbar moved its buttons to the middle there.
pub fn win11() -> bool {
    windows_build() >= 22000
}

#[test]
fn the_build_number_is_read() {
    // any Windows these programs run on is 10 or later; 0 would mean the registry read broke
    assert!(windows_build() >= 10240, "{}", windows_build());
    assert_eq!(win11(), windows_build() >= 22000);
}

/// Forgets the cached language: the next `lang()` reads lang.txt (on the broadcast, see `style::reload`).
pub fn reload_lang() {
    LANG.store(u8::MAX, Relaxed);
}

/// Switches this process, writes the choice and tells every WinRust window to repaint in it.
/// False: the file could not be written (a profile folder that cannot be written), so the
/// other programs keep their language; the caller can say so instead of promising a restart that changes nothing.
pub fn set_lang(l: Lang) -> bool {
    LANG.store(l as u8, Relaxed);
    LANG_AT.store(now_ms(), Relaxed);
    let ok = match file() {
        Some(f) => {
            let _ = std::fs::create_dir_all(f.parent().unwrap());
            std::fs::write(&f, l.code()).is_ok()
        }
        None => false,
    };
    if ok {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                windows_sys::Win32::UI::WindowsAndMessaging::HWND_BROADCAST,
                style::msg(),
                0,
                0,
            )
        };
    }
    ok
}

/// `lang!()`: the current `Lang`. `cfg!(test)` is checked in the calling crate, so its unit tests keep their Russian expectations.
#[macro_export]
macro_rules! lang {
    () => {
        if cfg!(test) { $crate::Lang::Ru } else { $crate::lang() }
    };
}

/// `en!()`: true for English only.
#[macro_export]
macro_rules! en {
    () => {
        $crate::lang!() == $crate::Lang::En
    };
}

/// `dot!()`: true where the decimal separator is a dot (English, Japanese, Chinese); Russian and Portuguese use a comma.
#[macro_export]
macro_rules! dot {
    () => {
        matches!(
            $crate::lang!(),
            $crate::Lang::En | $crate::Lang::Ja | $crate::Lang::Zh | $crate::Lang::ZhTw | $crate::Lang::Ko
        )
    };
}

/// `t!("русский", "english", ja: "日本語", pt: "português", ..)`: a text in the current language. The named arms are
/// optional, in any order; a language without its arm shows the English text.
#[macro_export]
macro_rules! t {
    ($ru:expr, $en:expr $(, $k:ident : $v:expr)* $(,)?) => {{
        let l = $crate::lang!();
        #[allow(clippy::never_loop)]
        'text: loop {
            $( if l == $crate::__lang!($k) { break 'text $v; } )*
            break 'text if l == $crate::Lang::Ru { $ru } else { $en };
        }
    }};
}

/// `tf!("русский {}", "english {}", ja: "日本語 {}", .., args...)`: format! in the current language (all templates are
/// checked at compile time). A language without its arm uses the English one.
#[macro_export]
macro_rules! tf {
    // collect the named arms one by one (a repetition cannot be followed by the format arguments)
    (@arms $ru:literal $en:literal [$($acc:tt)*] , $k:ident : $v:literal $($rest:tt)*) => {
        $crate::tf!(@arms $ru $en [$($acc)* ($k $v)] $($rest)*)
    };
    (@arms $ru:literal $en:literal $arms:tt $($args:tt)*) => {
        $crate::tf!(@pick $ru $en $arms [$($args)*])
    };
    // the arguments travel as one tree, so that each arm can repeat them
    (@pick $ru:literal $en:literal [$(($k:ident $v:literal))*] $args:tt) => {{
        let l = $crate::lang!();
        #[allow(clippy::never_loop)]
        'text: loop {
            $( if l == $crate::__lang!($k) { break 'text $crate::tf!(@fmt $v $args); } )*
            break 'text if l == $crate::Lang::Ru { $crate::tf!(@fmt $ru $args) } else { $crate::tf!(@fmt $en $args) };
        }
    }};
    (@fmt $f:literal [$(, $a:expr)* $(,)?]) => {
        format!($f $(, $a)*)
    };
    ($ru:literal, $en:literal $($rest:tt)*) => {
        $crate::tf!(@arms $ru $en [] $($rest)*)
    };
}

/// The language a `t!`/`tf!` arm is named after.
#[doc(hidden)]
#[macro_export]
macro_rules! __lang {
    (ja) => {
        $crate::Lang::Ja
    };
    (pt) => {
        $crate::Lang::Pt
    };
    (zh) => {
        $crate::Lang::Zh
    };
    (cs) => {
        $crate::Lang::Cs
    };
    (tw) => {
        $crate::Lang::ZhTw
    };
    (ko) => {
        $crate::Lang::Ko
    };
    (tr) => {
        $crate::Lang::Tr
    };
    (fr) => {
        $crate::Lang::Fr
    };
    (de) => {
        $crate::Lang::De
    };
    (es) => {
        $crate::Lang::Es
    };
}

/// A setting every WinRust program reads (style, colours, sizes, language), in this user's %LOCALAPPDATA%\WinRust. The bar
/// runs elevated from its task and unelevated when reshell restarts it: both are this user and may write here, and nobody
/// else may. (In %ProgramData% a file an elevated program made was the Administrators', so the unelevated bar could not save
/// a new style; and a folder others may write is no place for elevated programs to write to.) A value saved there by an
/// older version is taken over once.
pub fn shared_file(name: &str) -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("WinRust").join(name);
    if !local.exists() {
        let old = std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust").join(name));
        if let Some(old) = old.filter(|o| std::fs::symlink_metadata(o).is_ok_and(|m| m.is_file())) {
            let _ = std::fs::create_dir_all(local.parent()?);
            let _ = std::fs::copy(old, &local);
        }
    }
    Some(local)
}

/// Rounded corners for a popup `w` x `h`. Windows 11 rounds and smooths them itself (DWM); a window region is a 1-bit mask
/// and leaves a staircase (#349), so it is only for Windows 10, which cannot. `small`: the 4 px corners of tooltips.
///
/// # Safety
/// `hwnd` is a window of this process.
pub unsafe fn round_corners(hwnd: *mut std::ffi::c_void, w: i32, h: i32, radius: i32, small: bool) {
    use windows_sys::Win32::Graphics::{
        Dwm::DwmSetWindowAttribute,
        Gdi::{CreateRoundRectRgn, SetWindowRgn},
    };
    let pref: i32 = if small { 3 } else { 2 }; // DWMWCP_ROUNDSMALL / DWMWCP_ROUND
    let dwm = unsafe {
        DwmSetWindowAttribute(hwnd, 33 /* DWMWA_WINDOW_CORNER_PREFERENCE */, &pref as *const i32 as _, 4)
    } == 0;
    let region =
        if dwm { std::ptr::null_mut() } else { unsafe { CreateRoundRectRgn(0, 0, w + 1, h + 1, radius, radius) } };
    unsafe { SetWindowRgn(hwnd, region, 1) };
}

/// Each window at its own monitor's scale (per-monitor DPI, v2), so text stays sharp on a second screen with another
/// scale; Windows older than 10 1703 get the system scale as before. Call once, before the first window.
pub fn dpi_per_monitor() {
    use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
    unsafe {
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
            windows_sys::Win32::UI::WindowsAndMessaging::SetProcessDPIAware();
        }
    }
}

/// The scale of the monitor a window is on, in DPI (96 = 100 %).
pub fn window_dpi(hwnd: windows_sys::Win32::Foundation::HWND) -> u32 {
    match unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd) } {
        0 => 96,
        d => d,
    }
}

/// WM_DPICHANGED: the new DPI, after moving the window to the size and place Windows suggests for it.
pub fn dpi_changed(hwnd: windows_sys::Win32::Foundation::HWND, wp: usize, lp: isize) -> u32 {
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos},
    };
    if lp != 0 {
        let r = unsafe { &*(lp as *const RECT) };
        unsafe {
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }
    match (wp & 0xFFFF) as u32 {
        0 => 96,
        d => d,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tests_run_in_russian() {
        assert_eq!(t!("да", "yes"), "да");
        assert_eq!(tf!("{} шт", "{} pcs", 3), "3 шт");
        assert_eq!(t!("да", "yes", ja: "はい", pt: "sim", zh: "是"), "да");
        assert_eq!(tf!("{} шт", "{} pcs", ja: "{} 個", pt: "{} un.", zh: "{} 个", 3), "3 шт");
    }

    #[test]
    fn lang_codes() {
        use super::Lang;
        assert_eq!(Lang::parse(" pt-BR "), Lang::Pt);
        assert_eq!(Lang::parse("ZH-cn"), Lang::Zh);
        assert_eq!(Lang::parse("zh_Hans"), Lang::Zh);
        assert_eq!(Lang::Zh.next(), Lang::Cs);
        assert_eq!(Lang::Cs.next(), Lang::Es);
        assert_eq!(Lang::Es.next(), Lang::De);
        assert_eq!(Lang::De.next(), Lang::Fr);
        assert_eq!(Lang::Fr.next(), Lang::Tr);
        assert_eq!(Lang::Tr.next(), Lang::ZhTw);
        assert_eq!(Lang::ZhTw.next(), Lang::Ko);
        assert_eq!(Lang::Ko.next(), Lang::En);
        assert_eq!(Lang::parse("ko-KR"), Lang::Ko);
        assert_eq!(Lang::parse("zh-TW"), Lang::ZhTw);
        assert_eq!(Lang::parse("tr"), Lang::Tr);
        assert_eq!(Lang::parse("fr"), Lang::Fr);
        assert_eq!(Lang::parse("de"), Lang::De);
        assert_eq!(Lang::parse("es"), Lang::Es);
        assert_eq!(Lang::parse("cs-CZ"), Lang::Cs);
        assert_eq!(Lang::parse("JA"), Lang::Ja);
        assert_eq!(Lang::parse("ru"), Lang::Ru);
        assert_eq!(Lang::parse("x"), Lang::En);
        assert_eq!(Lang::Pt.next(), Lang::Zh);
    }
}
