//! The UI style shared by the WinRust programs: %LOCALAPPDATA%\WinRust\style.txt holds its name (the topbar settings window writes it).
//! Programs re-read it at most once a second and repaint at once on the broadcast `set_style` sends (`msg()`).
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed},
};
use windows_sys::Win32::UI::WindowsAndMessaging::{HWND_BROADCAST, PostMessageW, RegisterWindowMessageW};

mod windows_looks;
pub use windows_looks::{WindowsLooks, following_windows, refresh_windows_look, set_windows_looks, windows_looks};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Normal,
    Terminal, // monospace, green on black, square corners
    Dock,     // the bar is a floating pill in the middle
    Tiling,   // a thin status strip at the top, windows side by side
    Road,     // "White road": light ivory, faint triangles in the background
    Ruby,     // deep ruby, a smooth glossy gradient
    Win98,    // BETA: classic grey, navy accent, square corners, Tahoma
    Win7,     // BETA: Aero-like glass blue
    Win11Light,
    Win11Dark,
    Zinco,  // cool light grey, graphite accent
    Brasa,  // warm charcoal, ember accent
    Auto,   // Zinco or Brasa, whichever matches Windows' light / dark mode (the default). `style()` never returns it
    Liquid, // Optional Rust Glass (wgpu Liquid Glass) theme; lazy-loaded only when selected
}

pub const ALL: [Style; 14] = [
    Style::Normal,
    Style::Terminal,
    Style::Dock,
    Style::Tiling,
    Style::Road,
    Style::Ruby,
    Style::Win98,
    Style::Win7,
    Style::Win11Light,
    Style::Win11Dark,
    Style::Zinco,
    Style::Brasa,
    Style::Auto,
    Style::Liquid,
];

impl Style {
    pub fn name(self) -> &'static str {
        match self {
            Style::Normal => "normal",
            Style::Terminal => "terminal",
            Style::Dock => "dock",
            Style::Tiling => "tiling",
            Style::Road => "road",
            Style::Ruby => "ruby",
            Style::Win98 => "win98",
            Style::Win7 => "win7",
            Style::Win11Light => "win11-light",
            Style::Win11Dark => "win11-dark",
            Style::Zinco => "zinco",
            Style::Brasa => "brasa",
            Style::Auto => "auto",
            Style::Liquid => "liquid",
        }
    }
    /// No text (no file yet) follows Windows between Zinco and Brasa; an unknown name (a hand edit) is the normal style.
    pub fn parse(s: &str) -> Style {
        if s.trim().is_empty() {
            return Style::Auto;
        }
        ALL.into_iter().find(|v| v.name().eq_ignore_ascii_case(s.trim())).unwrap_or(Style::Normal)
    }
    /// Square corners everywhere.
    // only the terminal keeps the monospace, square look; tiling uses the same sans and rounded shapes as the rest
    pub fn square(self) -> bool {
        matches!(self, Style::Terminal | Style::Win98)
    }
    /// Still unfinished: the menu marks it with a red BETA.
    pub fn beta(self) -> bool {
        matches!(self, Style::Win98 | Style::Win7)
    }
    /// The fork's own pair, drawn from exact tokens instead of mixes.
    pub fn own(self) -> bool {
        matches!(self, Style::Zinco | Style::Brasa)
    }
    /// Optional Rust Glass (wgpu Liquid Glass) shader theme.
    pub fn glass(self) -> bool {
        self == Style::Liquid
    }
    pub fn mono(self) -> bool {
        self == Style::Terminal
    }
    /// Dark text on a light background.
    pub fn light(self) -> bool {
        matches!(self, Style::Road | Style::Win98 | Style::Win11Light | Style::Zinco)
    }
}

static CUR: AtomicU8 = AtomicU8::new(u8::MAX); // index into ALL; MAX = not read yet
static READ_AT: AtomicU64 = AtomicU64::new(0); // when the file was last read, ms since the epoch

fn file() -> Option<PathBuf> {
    crate::shared_file("style.txt")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn store(s: Style) {
    CUR.store(ALL.iter().position(|&v| v == s).unwrap_or(0) as u8, Relaxed);
    READ_AT.store(now_ms(), Relaxed);
}

/// Reads the file again now (on the "style changed" broadcast).
pub fn reload() {
    reload_manual_style();
    if windows_looks::reload() {
        COLORS_AT.store(0, Relaxed);
        OPACITY_AT.store(0, Relaxed);
    }
}

fn reload_manual_style() {
    crate::reload_lang(); // the same broadcast also announces a language switch
    // WINRUST_STYLE overrides the file for this process only (to look at a style without switching every window)
    let name = std::env::var("WINRUST_STYLE").ok().or_else(|| file().and_then(|f| std::fs::read_to_string(f).ok()));
    store(Style::parse(&name.unwrap_or_default()));
    LIGHT.store(windows_looks::windows_is_light(), Relaxed);
}

static LIGHT: AtomicBool = AtomicBool::new(false); // Windows' app mode, for Style::Auto

/// The current style as it is drawn. The file is read again at most once a second, so a program that missed the broadcast still follows.
pub fn style() -> Style {
    leaned().unwrap_or_else(picked)
}

fn picked() -> Style {
    match chosen() {
        Style::Auto if LIGHT.load(Relaxed) => Style::Zinco,
        Style::Auto => Style::Brasa,
        s => s,
    }
}

static LEAN: AtomicU8 = AtomicU8::new(0); // 1 light, 2 dark

/// This program is light or dark whatever the style; None: as the style is.
pub fn lean(light: Option<bool>) {
    LEAN.store(light.map_or(0, |l| if l { 1 } else { 2 }), Relaxed);
}

/// This program is dark whatever the style: the player, where a light ground would outshine the film.
pub fn stay_dark() {
    lean(Some(false));
}

/// What is taken in place of the style in use when that is not as `lean` wants it.
fn leaned() -> Option<Style> {
    let light = || {
        let ground = own_colors().map_or(u32::MAX, |c| c[0]);
        if ground == u32::MAX { (picked().light(), picked().light()) } else { (luma(ground) > 160, luma(ground) > 90) }
    };
    match LEAN.load(Relaxed) {
        1 if !light().0 => Some(Style::Zinco),
        2 if light().1 || picked().light() => Some(Style::Brasa),
        _ => None,
    }
}

/// The style as it was picked: `Auto` stays `Auto`.
pub fn chosen() -> Style {
    windows_looks::active().map_or_else(chosen_by_hand, |look| look.style)
}

fn chosen_by_hand() -> Style {
    if CUR.load(Relaxed) == u8::MAX || now_ms().saturating_sub(READ_AT.load(Relaxed)) > 1000 {
        reload_manual_style();
    }
    ALL[CUR.load(Relaxed) as usize % ALL.len()]
}

/// Switches this process, writes the choice and tells the other WinRust windows to repaint in it.
pub fn set_style(s: Style) {
    windows_looks::clear();
    store(s);
    if let Some(f) = file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, s.name());
    }
    broadcast();
}

/// Once per PC, when the fork is installed: puts its own look on. The one in use is kept as a saved template called `keep`.
pub fn adopt_own_look(keep: &str) {
    let Some(mark) = crate::shared_file("own-look.txt") else { return };
    if mark.exists() {
        return;
    }
    let before = Theme::current(keep);
    if !before.style.own() && before.style != Style::Auto && file().is_some_and(|f| f.exists()) {
        let mut all = themes();
        if !all.iter().any(|t| t.name == before.name) {
            all.push(before);
            save_themes(&all);
        }
    }
    Theme { name: String::new(), style: Style::Auto, colors: [u32::MAX; 7], opacity: 100 }.apply();
    let _ = mark.parent().map(std::fs::create_dir_all);
    let _ = std::fs::write(mark, "1");
}

/// Notify windows after the effective look changes.
pub fn broadcast() {
    unsafe { PostMessageW(HWND_BROADCAST, msg(), 0, 0) };
}
fn autohide_file() -> Option<PathBuf> {
    crate::shared_file("autohide.txt")
}

/// The bar hides when the pointer is away and comes back at the screen edge: never, only while the window in front
/// is in its way, or always (#458). autohide.txt holds 0, 2 or 1.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AutoHide {
    Off,
    Always,
    Smart,
}

/// Re-read once a second.
pub fn autohide_mode() -> AutoHide {
    if now_ms().saturating_sub(HIDE_AT.load(Relaxed)) > 1000 {
        HIDE.store(
            autohide_file()
                .and_then(|f| std::fs::read_to_string(f).ok())
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0),
            Relaxed,
        );
        HIDE_AT.store(now_ms(), Relaxed);
    }
    match HIDE.load(Relaxed) {
        1 => AutoHide::Always,
        2 => AutoHide::Smart,
        _ => AutoHide::Off,
    }
}

/// The bar may hide, so it reserves no strip of the screen.
pub fn autohide() -> bool {
    autohide_mode() != AutoHide::Off
}

static HIDE: AtomicU8 = AtomicU8::new(0);
static HIDE_AT: AtomicU64 = AtomicU64::new(0);

pub fn set_autohide_mode(m: AutoHide) {
    HIDE.store(m as u8, Relaxed);
    HIDE_AT.store(now_ms(), Relaxed);
    if let Some(f) = autohide_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, (m as u8).to_string());
    }
}

fn left_file() -> Option<PathBuf> {
    crate::shared_file("align-left.txt")
}

static LEFT: AtomicU8 = AtomicU8::new(0);
static LEFT_AT: AtomicU64 = AtomicU64::new(0);

/// Start and the pinned apps sit at the bar's left end, like Windows 10. The file says 1 or 0; without it the bar looks like the
/// Windows it runs on: left on 10, centered on 11. Re-read once a second.
pub fn align_left() -> bool {
    if now_ms().saturating_sub(LEFT_AT.load(Relaxed)) > 1000 {
        LEFT.store(
            left_file().and_then(|f| std::fs::read_to_string(f).ok()).map_or(!crate::win11(), |s| s.trim() == "1")
                as u8,
            Relaxed,
        );
        LEFT_AT.store(now_ms(), Relaxed);
    }
    LEFT.load(Relaxed) == 1
}

pub fn set_align_left(on: bool) {
    LEFT.store(on as u8, Relaxed);
    LEFT_AT.store(now_ms(), Relaxed);
    if let Some(f) = left_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, if on { "1" } else { "0" });
    }
}

/// A 0/1 switch in %LOCALAPPDATA%\WinRust\<file>, read again at most once a second. No file = the caller's default.
struct Flag {
    file: &'static str,
    val: AtomicU8, // 0 off, 1 on, MAX not read yet
    at: AtomicU64,
}

impl Flag {
    const fn new(file: &'static str) -> Flag {
        Flag { file, val: AtomicU8::new(u8::MAX), at: AtomicU64::new(0) }
    }
    fn path(&self) -> Option<PathBuf> {
        crate::shared_file(self.file)
    }
    fn get(&self, default: impl FnOnce() -> bool) -> bool {
        if self.val.load(Relaxed) == u8::MAX || now_ms().saturating_sub(self.at.load(Relaxed)) > 1000 {
            let on = self
                .path()
                .and_then(|f| std::fs::read_to_string(f).ok())
                .filter(|s| !s.trim().is_empty())
                .map_or_else(default, |s| s.trim() == "1");
            self.val.store(on as u8, Relaxed);
            self.at.store(now_ms(), Relaxed);
        }
        self.val.load(Relaxed) == 1
    }
    fn set(&self, on: bool) {
        self.val.store(on as u8, Relaxed);
        self.at.store(now_ms(), Relaxed);
        if let Some(f) = self.path() {
            let _ = std::fs::create_dir_all(f.parent().unwrap());
            let _ = std::fs::write(f, if on { "1" } else { "0" });
        }
    }
    /// Back to the default: the file is emptied (were it gone, `shared_file` would bring an older version's back), the next `get` asks the default again.
    fn clear(&self) {
        self.val.store(u8::MAX, Relaxed);
        if let Some(f) = self.path().filter(|f| f.exists()) {
            let _ = std::fs::write(f, "");
        }
    }
}

static TRAY_ALL: Flag = Flag::new("tray-all.txt");

/// Every tray icon sits on the bar, none behind the arrow. Without a choice of ours: Windows 10's "Always show all icons"
/// (Windows 11 dropped that switch; its per-icon choices seed the bar instead, see topbar's tray.rs).
pub fn tray_all() -> bool {
    TRAY_ALL.get(|| {
        !crate::win11()
            && crate::reg::get_dword(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer", "EnableAutoTray")
                == Some(0)
    })
}

pub fn set_tray_all(on: bool) {
    TRAY_ALL.set(on);
}

fn start_left_file() -> Option<PathBuf> {
    crate::shared_file("start-left.txt")
}

static START_LEFT: AtomicU8 = AtomicU8::new(0);
static START_LEFT_AT: AtomicU64 = AtomicU64::new(0);

/// Start (Windows) button sits at the bar's far left end next to the gear, even when app buttons stay centered. Re-read once a second.
pub fn start_left() -> bool {
    if now_ms().saturating_sub(START_LEFT_AT.load(Relaxed)) > 1000 {
        START_LEFT.store(
            start_left_file().and_then(|f| std::fs::read_to_string(f).ok()).is_some_and(|s| s.trim() == "1") as u8,
            Relaxed,
        );
        START_LEFT_AT.store(now_ms(), Relaxed);
    }
    START_LEFT.load(Relaxed) == 1
}

pub fn set_start_left(on: bool) {
    START_LEFT.store(on as u8, Relaxed);
    START_LEFT_AT.store(now_ms(), Relaxed);
    if let Some(f) = start_left_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, if on { "1" } else { "0" });
    }
}

/// Which screen edge the topbar sits on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Bottom,
    Top,
    Left,
    Right,
}

impl Side {
    pub fn parse(s: &str) -> Side {
        match s.trim().to_ascii_lowercase().as_str() {
            "top" => Side::Top,
            "left" => Side::Left,
            "right" => Side::Right,
            _ => Side::Bottom,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Side::Bottom => "bottom",
            Side::Top => "top",
            Side::Left => "left",
            Side::Right => "right",
        }
    }
}

fn side_file() -> Option<PathBuf> {
    crate::shared_file("side.txt")
}

static SIDE: AtomicU8 = AtomicU8::new(0);
static SIDE_AT: AtomicU64 = AtomicU64::new(0);

fn side_code(s: Side) -> u8 {
    match s {
        Side::Bottom => 0,
        Side::Left => 1,
        Side::Right => 2,
        Side::Top => 3,
    }
}

/// The bar's edge (bottom unless %LOCALAPPDATA%\WinRust\side.txt names another edge). Re-read once a second.
pub fn side() -> Side {
    if now_ms().saturating_sub(SIDE_AT.load(Relaxed)) > 1000 {
        let s = side_file().and_then(|f| std::fs::read_to_string(f).ok()).map_or(Side::Bottom, |s| Side::parse(&s));
        SIDE.store(side_code(s), Relaxed);
        SIDE_AT.store(now_ms(), Relaxed);
    }
    match SIDE.load(Relaxed) {
        1 => Side::Left,
        2 => Side::Right,
        3 => Side::Top,
        _ => Side::Bottom,
    }
}

pub fn set_side(s: Side) {
    SIDE.store(side_code(s), Relaxed);
    SIDE_AT.store(now_ms(), Relaxed);
    if let Some(f) = side_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, s.name());
    }
}

/// The broadcast message a window gets when the style changed: call `reload()` and repaint.
pub fn msg() -> u32 {
    static M: AtomicU32 = AtomicU32::new(0);
    match M.load(Relaxed) {
        0 => {
            let n: Vec<u16> = "WinRustStyleChanged\0".encode_utf16().collect();
            let m = unsafe { RegisterWindowMessageW(n.as_ptr()) };
            M.store(m, Relaxed);
            m
        }
        m => m,
    }
}

/// Colours of one style, as COLORREF (0x00BBGGRR) like GDI wants them.
#[derive(Clone, Copy)]
pub struct Pal {
    pub bg: u32,
    pub line: u32,
    pub hover: u32,
    pub active: u32,
    pub accent: u32,
    pub text: u32,
    pub dim: u32,
}

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

/// In the order of `ALL`. Neutral, low-contrast surfaces and one restrained accent (the look of macOS / modern fintech apps).
pub const PALS: [Pal; 14] = [
    // normal: graphite with the Apple system blue
    Pal {
        bg: rgb(22, 22, 24),
        line: rgb(46, 46, 50),
        hover: rgb(36, 36, 40),
        active: rgb(44, 44, 49),
        accent: rgb(10, 132, 255),
        text: rgb(245, 245, 247),
        dim: rgb(142, 142, 147),
    },
    // terminal: green on black
    Pal {
        bg: rgb(8, 11, 9),
        line: rgb(30, 48, 35),
        hover: rgb(16, 28, 20),
        active: rgb(22, 38, 27),
        accent: rgb(74, 222, 128),
        text: rgb(204, 232, 212),
        dim: rgb(98, 132, 108),
    },
    // dock: midnight ink with indigo
    Pal {
        bg: rgb(17, 18, 25),
        line: rgb(40, 42, 56),
        hover: rgb(29, 31, 42),
        active: rgb(37, 40, 54),
        accent: rgb(124, 134, 255),
        text: rgb(240, 241, 246),
        dim: rgb(138, 142, 160),
    },
    // tiling: dark with amber
    Pal {
        bg: rgb(16, 17, 20),
        line: rgb(38, 40, 46),
        hover: rgb(27, 29, 34),
        active: rgb(35, 37, 43),
        accent: rgb(245, 182, 82),
        text: rgb(224, 226, 231),
        dim: rgb(120, 125, 138),
    },
    // white road: warm ivory with gold
    Pal {
        bg: rgb(247, 245, 240),
        line: rgb(226, 220, 207),
        hover: rgb(238, 233, 222),
        active: rgb(232, 225, 210),
        accent: rgb(176, 134, 52),
        text: rgb(28, 26, 22),
        dim: rgb(124, 117, 104),
    },
    // ruby: deep garnet surfaces, a bright ruby accent, warm rose-white text
    Pal {
        bg: rgb(26, 7, 13),
        line: rgb(72, 22, 36),
        hover: rgb(46, 13, 24),
        active: rgb(60, 17, 31),
        accent: rgb(232, 52, 84),
        text: rgb(252, 238, 241),
        dim: rgb(178, 126, 139),
    },
    // win98: button-face grey, navy title colour
    Pal {
        bg: rgb(192, 192, 192),
        line: rgb(128, 128, 128),
        hover: rgb(212, 208, 200),
        active: rgb(160, 160, 160),
        accent: rgb(0, 0, 128),
        text: rgb(0, 0, 0),
        dim: rgb(64, 64, 64),
    },
    // win7: Aero glass blue
    Pal {
        bg: rgb(31, 58, 96),
        line: rgb(72, 108, 154),
        hover: rgb(58, 92, 138),
        active: rgb(74, 112, 160),
        accent: rgb(120, 190, 255),
        text: rgb(255, 255, 255),
        dim: rgb(176, 198, 226),
    },
    // Windows 11 light: neutral surfaces, subtle borders, and the system blue accent
    Pal {
        bg: rgb(243, 243, 243),
        line: rgb(229, 229, 229),
        hover: rgb(234, 234, 234),
        active: rgb(214, 214, 214),
        accent: rgb(0, 103, 192),
        text: rgb(26, 26, 26),
        dim: rgb(97, 97, 97),
    },
    // Windows 11 dark: charcoal surfaces and the brighter dark-mode system accent
    Pal {
        bg: rgb(32, 32, 32),
        line: rgb(59, 59, 59),
        hover: rgb(42, 42, 42),
        active: rgb(51, 51, 51),
        accent: rgb(96, 205, 255),
        text: rgb(255, 255, 255),
        dim: rgb(157, 157, 157),
    },
    ZINCO,
    BRASA,
    BRASA, // Auto: only for the swatch in the settings list
    // Liquid Glass (Rust Glass): translucent cool charcoal with crisp frost accent
    Pal {
        bg: rgb(24, 26, 32),
        line: rgb(62, 68, 82),
        hover: rgb(42, 46, 56),
        active: rgb(54, 60, 74),
        accent: rgb(110, 190, 255),
        text: rgb(246, 248, 252),
        dim: rgb(172, 180, 196),
    },
];

const fn hex(v: u32) -> u32 {
    rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}
static ZINCO_P: Pal = ZINCO;
static BRASA_P: Pal = BRASA;
const ZINCO: Pal = Pal {
    bg: hex(0xF2F4F4),
    line: hex(0xCDD4D4),
    hover: hex(0xE2E6E6),
    active: hex(0xD6DBDB),
    accent: hex(0x1F2324),
    text: hex(0x1F2324),
    dim: hex(0x535C5E),
};
const BRASA: Pal = Pal {
    bg: hex(0x211E1D),
    line: hex(0x403936),
    hover: hex(0x2F2B29),
    active: hex(0x3A322E),
    accent: hex(0xF08A55),
    text: hex(0xF5F2F0),
    dim: hex(0xB3AAA5),
};

/// The colours beyond `Pal` (COLORREF).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Tokens {
    pub menu: u32,    // menus, tooltips and floating panels
    pub outline: u32, // the border of a field, a switch that is off
    pub accent_hover: u32,
    pub accent_press: u32,
    pub on_accent: u32,
    pub badge: u32, // the unread count on an app
    pub on_badge: u32,
    pub file: u32,       // line icons of files and settings
    pub track: u32,      // the empty part of a slider or a gauge
    pub chart: [u32; 4], // always in this order: CPU, memory, disk, network
    pub good: u32,
    pub warn: u32,
    pub bad: u32,
    pub on_bad: u32,
}

static ZINCO_TOK_S: Tokens = ZINCO_TOK;
static BRASA_TOK_S: Tokens = BRASA_TOK;
const ZINCO_TOK: Tokens = Tokens {
    menu: hex(0xF2F4F4),
    outline: hex(0x748084),
    accent_hover: hex(0x363D3F),
    accent_press: hex(0x0F1213),
    on_accent: hex(0xF2F4F4),
    badge: hex(0xA13C18),
    on_badge: hex(0xFFFFFF),
    file: hex(0x3D4648),
    track: hex(0xC3CBCB),
    chart: [hex(0xB0451C), hex(0x008A70), hex(0xA67800), hex(0x5F5AC0)],
    good: hex(0x1F6239),
    warn: hex(0x6F4E00),
    bad: hex(0xA81D2C),
    on_bad: hex(0xFFFFFF),
};
const BRASA_TOK: Tokens = Tokens {
    menu: hex(0x2F2B29),
    outline: hex(0x8A807A),
    accent_hover: hex(0xF49E70),
    accent_press: hex(0xD97845),
    on_accent: hex(0x2A1109),
    badge: hex(0xF08A55),
    on_badge: hex(0x2A1109),
    file: hex(0xD9D1CC),
    track: hex(0x4A423E),
    chart: [hex(0xE0743C), hex(0x14A08C), hex(0xC08F2A), hex(0x8A86E0)],
    good: hex(0x93CC9F),
    warn: hex(0xECC765),
    bad: hex(0xFF9A98),
    on_bad: hex(0x2E0A0B),
};

/// The extra colours of the current style. The older styles have none of their own: they are worked out from the palette.
pub fn tok() -> Tokens {
    let (s, p) = (style(), pal());
    let base = if s.light() { ZINCO_TOK } else { BRASA_TOK };
    if s.own() && custom_colors().is_none() {
        return base;
    }
    let on =
        if s.own() { if luma(p.accent) > 140 { hex(0x1A1A1A) } else { hex(0xFFFFFF) } } else { on_accent_of(s, p) };
    Tokens {
        menu: p.bg,
        outline: mix(p.dim, p.bg, 0.3),
        accent_hover: mix(p.accent, p.text, 0.14),
        accent_press: mix(p.accent, p.bg, 0.16),
        on_accent: on,
        badge: if s.own() { p.accent } else { rgb(232, 17, 35) },
        on_badge: if s.own() { on } else { rgb(255, 255, 255) },
        file: mix(p.text, p.bg, 0.14),
        track: mix(p.bg, p.text, 0.18),
        chart: base.chart,
        good: if s.light() { base.good } else { GOOD },
        warn: if s.light() { base.warn } else { WARN },
        bad: if s.light() { base.bad } else { BAD },
        on_bad: if s.light() { base.on_bad } else { rgb(255, 255, 255) },
    }
}

fn luma(c: u32) -> u32 {
    ((c & 255) * 299 + (c >> 8 & 255) * 587 + (c >> 16 & 255) * 114) / 1000
}

/// The fork's own pair whatever style is picked, by Windows' light / dark mode: the installer's colours.
pub fn own_look() -> (&'static Pal, &'static Tokens) {
    static L: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // WINRUST_STYLE=zinco / brasa, like for the other programs: to look at one without changing Windows
    if *L.get_or_init(|| match std::env::var("WINRUST_STYLE").as_deref() {
        Ok("zinco") => true,
        Ok("brasa") => false,
        _ => windows_looks::windows_is_light(),
    }) {
        (&ZINCO_P, &ZINCO_TOK_S)
    } else {
        (&BRASA_P, &BRASA_TOK_S)
    }
}

/// Zinco or Brasa whatever the chosen style is, with the palette of its rail: for a program with a light / dark switch of its own.
pub fn look_of(light: bool) -> (&'static Pal, &'static Tokens, &'static Pal) {
    if light { (&ZINCO_P, &ZINCO_TOK_S, &RAIL_Z) } else { (&BRASA_P, &BRASA_TOK_S, &RAIL_B) }
}

/// The taskbar's palette: in the fork's own pair the bar is a shade away from the windows (darker on Brasa, deeper on Zinco).
pub fn bar_pal() -> &'static Pal {
    match style() {
        Style::Zinco if custom_colors().is_none() => &RAIL_Z,
        Style::Brasa if custom_colors().is_none() => &RAIL_B,
        _ => pal(),
    }
}
static RAIL_Z: Pal = Pal {
    bg: hex(0xE2E6E6),
    line: hex(0xCDD4D4),
    hover: hex(0xD3D9D9),
    active: hex(0xC7CECE),
    accent: hex(0x1F2324),
    text: hex(0x1F2324),
    dim: hex(0x4D5658),
};
static RAIL_B: Pal = Pal {
    bg: hex(0x191716),
    line: hex(0x2F2B29),
    hover: hex(0x2B2725),
    active: hex(0x3A322E),
    accent: hex(0xF08A55),
    text: hex(0xEEEAE7),
    dim: hex(0xB3AAA5),
};

pub fn good() -> u32 {
    tok().good
}
pub fn warn() -> u32 {
    tok().warn
}
pub fn bad() -> u32 {
    tok().bad
}

/// Status colours of the older dark styles, use `good()` and friends (Apple's dark-mode system green, yellow, red).
const GOOD: u32 = rgb(48, 209, 88);
const WARN: u32 = rgb(255, 214, 10);
const BAD: u32 = rgb(255, 69, 58);

pub fn pal_of(s: Style) -> &'static Pal {
    &PALS[ALL.iter().position(|&v| v == s).unwrap_or(0)]
}

pub fn pal() -> &'static Pal {
    let base = &PALS[ALL.iter().position(|&s| s == style()).unwrap_or(0)];
    let Some(o) = custom_colors() else { return base };
    // one leaked copy per (style, overrides): a handful at most, and pal() has to hand out a reference
    static CACHE: std::sync::Mutex<Vec<(usize, [u32; 7], &'static Pal)>> = std::sync::Mutex::new(Vec::new());
    let key = base as *const Pal as usize;
    let mut v = CACHE.lock().unwrap();
    if let Some(e) = v.iter().find(|e| e.0 == key && e.1 == o) {
        return e.2;
    }
    let p: &'static Pal = Box::leak(Box::new(custom_pal(base, o)));
    v.push((key, o, p));
    p
}

/// The style's palette with the user's colours on top. Lines, hover and pressed colours that were not set follow the
/// background and text colours, so changing just the background still gives a consistent bar.
fn custom_pal(base: &Pal, o: [u32; 7]) -> Pal {
    let get = |i: usize, d: u32| if o[i] == u32::MAX { d } else { o[i] };
    let bg = get(0, base.bg);
    let text = get(5, base.text);
    let derive = o[0] != u32::MAX || o[5] != u32::MAX;
    Pal {
        bg,
        line: get(1, if derive { mix(bg, text, 0.12) } else { base.line }),
        hover: get(2, if derive { mix(bg, text, 0.07) } else { base.hover }),
        active: get(3, if derive { mix(bg, text, 0.12) } else { base.active }),
        accent: get(4, base.accent),
        text,
        dim: get(6, if derive { mix(bg, text, 0.55) } else { base.dim }),
    }
}

/// Names of the colours the user can set, in the order of `Pal`'s fields (bg, line, hover, active, accent, text, dim).
pub const COLOR_NAMES: [&str; 7] = ["bg", "line", "hover", "active", "accent", "text", "dim"];

fn colors_file() -> Option<PathBuf> {
    crate::shared_file("colors.txt")
}

static COLORS: std::sync::Mutex<[u32; 7]> = std::sync::Mutex::new([u32::MAX; 7]); // COLORREF, u32::MAX = the style's own
static COLORS_AT: AtomicU64 = AtomicU64::new(0);

fn read_colors() -> [u32; 7] {
    parse_colors(&colors_file().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default())
}

/// `bg=RRGGBB` pairs, one per line or separated by `;` (colors.txt and the templates); unknown names and junk are skipped.
fn parse_colors(text: &str) -> [u32; 7] {
    let mut o = [u32::MAX; 7];
    for l in text.split(['\n', ';']) {
        if let Some((k, v)) = l.split_once('=')
            && let (Some(i), Ok(v)) =
                (COLOR_NAMES.iter().position(|n| *n == k.trim()), u32::from_str_radix(v.trim(), 16))
            && v <= 0xFFFFFF
        {
            o[i] = rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
        }
    }
    o
}

fn colors_text(c: &[u32; 7], sep: &str) -> String {
    c.iter()
        .enumerate()
        .filter(|(_, v)| **v != u32::MAX)
        .map(|(i, v)| format!("{}={:02X}{:02X}{:02X}{sep}", COLOR_NAMES[i], v & 255, (v >> 8) & 255, (v >> 16) & 255))
        .collect()
}

/// The user's colours (one per `COLOR_NAMES`, u32::MAX = not set), None when none is set. Re-read once a second.
pub fn custom_colors() -> Option<[u32; 7]> {
    if leaned().is_some() { None } else { own_colors() }
}

fn own_colors() -> Option<[u32; 7]> {
    if let Some(look) = windows_looks::active() {
        return look.colors.iter().any(|&v| v != u32::MAX).then_some(look.colors);
    }
    let mut c = COLORS.lock().unwrap();
    if now_ms().saturating_sub(COLORS_AT.load(Relaxed)) > 1000 {
        *c = read_colors();
        COLORS_AT.store(now_ms(), Relaxed);
    }
    c.iter().any(|v| *v != u32::MAX).then_some(*c)
}

/// Sets colour `i` (COLORREF; None = back to the style's own) and tells the other WinRust windows to repaint.
pub fn set_custom_color(i: usize, c: Option<u32>) {
    let mut cur = read_colors();
    cur[i] = c.unwrap_or(u32::MAX);
    save_colors(cur);
}

/// Back to the style's own colours and opacity.
pub fn reset_custom() {
    save_colors([u32::MAX; 7]);
    set_bar_opacity(100);
}

fn save_colors(c: [u32; 7]) {
    windows_looks::clear();
    let text = colors_text(&c, "\n");
    if let Some(f) = colors_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, text); // empty, not gone: `shared_file` would bring back the older version's
    }
    *COLORS.lock().unwrap() = c;
    COLORS_AT.store(now_ms(), Relaxed);
    unsafe { PostMessageW(HWND_BROADCAST, msg(), 0, 0) };
}

fn opacity_file() -> Option<PathBuf> {
    crate::shared_file("bar-opacity.txt")
}

static OPACITY: AtomicU8 = AtomicU8::new(100);
static OPACITY_AT: AtomicU64 = AtomicU64::new(0);

/// How opaque the topbar is, percent (30..=100). Re-read once a second.
pub fn bar_opacity() -> u8 {
    if let Some(look) = windows_looks::active() {
        return look.opacity;
    }
    if now_ms().saturating_sub(OPACITY_AT.load(Relaxed)) > 1000 {
        let v = opacity_file()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|s| s.trim().parse::<u8>().ok())
            .map_or(100, |v| v.clamp(30, 100));
        OPACITY.store(v, Relaxed);
        OPACITY_AT.store(now_ms(), Relaxed);
    }
    OPACITY.load(Relaxed)
}

pub fn set_bar_opacity(v: u8) {
    windows_looks::clear(); // a manual change ends "Follow Windows"
    let v = v.clamp(30, 100);
    OPACITY.store(v, Relaxed);
    OPACITY_AT.store(now_ms(), Relaxed);
    if let Some(f) = opacity_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, v.to_string());
    }
}

fn mica_file() -> Option<PathBuf> {
    crate::shared_file("mica.txt")
}

static MICA: AtomicU8 = AtomicU8::new(u8::MAX);
static MICA_AT: AtomicU64 = AtomicU64::new(0);

/// Native Windows 11 Mica / Acrylic glass (~0 MB extra RAM). On by default; stored in `%LOCALAPPDATA%\WinRust\mica.txt`.
pub fn mica_enabled() -> bool {
    let now = now_ms();
    if MICA.load(Relaxed) == u8::MAX || now.saturating_sub(MICA_AT.load(Relaxed)) > 1000 {
        let on = mica_file().and_then(|f| std::fs::read_to_string(f).ok()).is_none_or(|s| s.trim() != "0");
        MICA.store(on as u8, Relaxed);
        MICA_AT.store(now, Relaxed);
    }
    MICA.load(Relaxed) != 0
}

pub fn set_mica_enabled(on: bool) {
    MICA.store(on as u8, Relaxed);
    MICA_AT.store(now_ms(), Relaxed);
    if let Some(f) = mica_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, if on { "1" } else { "0" });
    }
    unsafe { PostMessageW(HWND_BROADCAST, msg(), 0, 0) };
}

/// Applies Windows 11 native Mica (`DWMWA_SYSTEMBACKDROP_TYPE = DWMSBT_MAINWINDOW`) to a top-level window (~0 MB RAM).
/// Safe no-op on Windows 10 or older builds where attribute 38 is unsupported.
pub unsafe fn set_mica(hwnd: windows_sys::Win32::Foundation::HWND, on: bool) {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
    const DWMSBT_NONE: i32 = 1;
    const DWMSBT_MAINWINDOW: i32 = 2; // Mica
    let val = if on && !style().square() { DWMSBT_MAINWINDOW } else { DWMSBT_NONE };
    let _ = unsafe { DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &val as *const i32 as *const _, 4) };
}

/// Applies a plain native DWM blur behind a translucent window without acrylic tint (`false` disables it).
pub unsafe fn set_blur(hwnd: windows_sys::Win32::Foundation::HWND, on: bool) {
    unsafe { set_accent(hwnd, if on { 3 } else { 0 }, 0, 0) };
}

unsafe fn set_accent(hwnd: windows_sys::Win32::Foundation::HWND, state: u32, flags: u32, color: u32) {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    #[repr(C)]
    struct Accent {
        state: u32,
        flags: u32,
        color: u32,
        anim: u32,
    }
    #[repr(C)]
    struct Data {
        attr: u32,
        data: *mut Accent,
        size: usize,
    }
    type Swca = unsafe extern "system" fn(windows_sys::Win32::Foundation::HWND, *mut Data) -> i32;
    let u: Vec<u16> = "user32.dll\0".encode_utf16().collect();
    let Some(f) =
        (unsafe { GetProcAddress(GetModuleHandleW(u.as_ptr()), c"SetWindowCompositionAttribute".as_ptr().cast()) })
    else {
        return;
    };
    let f: Swca = unsafe { std::mem::transmute(f) };
    let mut a = Accent { state, flags, color, anim: 0 };
    let mut d = Data { attr: 19 /* WCA_ACCENT_POLICY */, data: &mut a, size: std::mem::size_of::<Accent>() };
    unsafe { f(hwnd, &mut d) };
}

/// A saved look (a "template"): the style, the user's colours and the bar's opacity. One per line of
/// %LOCALAPPDATA%\WinRust\themes.txt: `name<TAB>style<TAB>opacity<TAB>bg=RRGGBB;text=RRGGBB;`.
#[derive(Clone, PartialEq, Debug)]
pub struct Theme {
    pub name: String,
    pub style: Style,
    pub colors: [u32; 7],
    pub opacity: u8,
}

impl Theme {
    fn line(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}",
            self.name.replace(['\t', '\r', '\n'], " "),
            self.style.name(),
            self.opacity,
            colors_text(&self.colors, ";")
        )
    }
    fn parse(l: &str) -> Option<Theme> {
        let mut f = l.trim_end_matches('\r').splitn(4, '\t');
        let name = f.next().filter(|n| !n.trim().is_empty())?.to_string();
        let style = Style::parse(f.next()?);
        let opacity = f.next()?.trim().parse::<u8>().ok()?.clamp(30, 100);
        Some(Theme { name, style, colors: parse_colors(f.next().unwrap_or("")), opacity })
    }
    /// What is on screen now.
    pub fn current(name: &str) -> Theme {
        let colors = windows_looks::active().map_or_else(read_colors, |look| look.colors);
        Theme { name: name.into(), style: chosen(), colors, opacity: bar_opacity() }
    }
    /// Switches every WinRust window to this look.
    pub fn apply(&self) {
        set_bar_opacity(self.opacity);
        save_colors(self.colors);
        set_style(self.style);
    }
}

fn themes_file() -> Option<PathBuf> {
    crate::shared_file("themes.txt")
}

/// The saved templates, oldest first.
pub fn themes() -> Vec<Theme> {
    themes_file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .unwrap_or_default()
        .lines()
        .filter_map(Theme::parse)
        .collect()
}

pub fn save_themes(t: &[Theme]) {
    if let Some(f) = themes_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        if std::fs::write(f, t.iter().map(|t| t.line() + "\n").collect::<String>()).is_ok() && windows_looks::reload() {
            broadcast();
        }
    }
}

/// Everything the bar settings window sets, back to how a fresh install looks (the saved templates stay).
pub fn reset_all() {
    set_side(Side::Bottom);
    set_bar_size(1);
    set_icon_size(60);
    set_autohide_mode(AutoHide::Off);
    set_align_left(!crate::win11()); // as a fresh install on this Windows: left on 10, centered on 11
    TRAY_ALL.clear();
    set_start_left(false);
    set_alttab_per_monitor(false);
    Theme { name: String::new(), style: Style::Auto, colors: [u32::MAX; 7], opacity: 100 }.apply();
}

/// A raised surface (a card, a tile): pure white on the light style, a step up from the background on the dark ones.
pub fn card() -> u32 {
    let s = style();
    if s.own() && custom_colors().is_none() {
        return pal().hover;
    }
    if s.light() { rgb(255, 255, 255) } else { mix(pal().bg, pal().text, 0.06) }
}

/// Text and glyphs drawn on an accent fill.
pub fn on_accent() -> u32 {
    tok().on_accent
}

fn on_accent_of(s: Style, p: &Pal) -> u32 {
    if s.light() || s == Style::Ruby { rgb(255, 255, 255) } else { p.bg }
}

/// `a` moved toward `b` by `t` (0..1), per channel.
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        (x + (y - x) * t.clamp(0.0, 1.0)).round() as u32
    };
    ch(0) | ch(8) << 8 | ch(16) << 16
}

/// The White road background over `r`: faceted ivory triangles, a few of them traced in gold.
/// Does nothing in the other styles. Needs GDI+ started (GdiplusStartup) by the program.
pub unsafe fn backdrop(
    dc: windows_sys::Win32::Graphics::Gdi::HDC,
    r: windows_sys::Win32::Foundation::RECT,
    scale: f32,
) {
    use windows_sys::Win32::Graphics::GdiPlus::*;
    let s = style();
    let ruby = s == Style::Ruby;
    if !matches!(s, Style::Road | Style::Win98) && !ruby {
        return;
    }
    let mut g: *mut GpGraphics = std::ptr::null_mut();
    if unsafe { GdipCreateFromHDC(dc, &mut g) } != 0 || g.is_null() {
        return;
    }
    let argb =
        |c: u32, a: f32| ((a.clamp(0.0, 1.0) * 255.0) as u32) << 24 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255);
    if ruby {
        // smooth: a vertical ruby gradient (lighter on top, near-black garnet below) and a soft gloss over the upper third
        let (x, y, w, h) = (r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1));
        unsafe {
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            let mut br: *mut GpLineGradient = std::ptr::null_mut();
            GdipCreateLineBrushI(
                &Point { X: x, Y: y },
                &Point { X: x, Y: y + h },
                argb(mix(pal().bg, rgb(150, 18, 42), 0.62), 1.0),
                argb(mix(pal().bg, rgb(0, 0, 0), 0.25), 1.0),
                WrapModeTileFlipXY,
                &mut br,
            );
            GdipFillRectangleI(g, br as *mut GpBrush, x, y, w, h);
            GdipDeleteBrush(br as *mut GpBrush);
            let gh = (h / 3).max(1);
            GdipCreateLineBrushI(
                &Point { X: x, Y: y },
                &Point { X: x, Y: y + gh },
                argb(rgb(255, 255, 255), 0.09),
                argb(rgb(255, 255, 255), 0.0),
                WrapModeTileFlipXY,
                &mut br,
            );
            GdipFillRectangleI(g, br as *mut GpBrush, x, y, w, gh);
            GdipDeleteBrush(br as *mut GpBrush);
            GdipDeleteGraphics(g);
        }
        return;
    }
    let (x0, y0, w, h) = (r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32);
    let s = 58.0 * scale.max(0.5);
    let (cols, rows) = ((w / s) as i32 + 2, (h / (s * 0.866)) as i32 + 2);
    // a lattice of equilateral-ish triangles; each vertex nudged by a hash so the facets look cut by hand
    let pt = |i: i32, j: i32| {
        let (hx, hy) = (hash(i, j, 1) - 0.5, hash(i, j, 2) - 0.5);
        let off = if j & 1 == 1 { s * 0.5 } else { 0.0 };
        PointF { X: x0 + i as f32 * s - off + hx * s * 0.34, Y: y0 + j as f32 * s * 0.866 + hy * s * 0.3 - s * 0.4 }
    };
    let gold = pal().accent;
    unsafe {
        GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        let mut br: *mut GpSolidFill = std::ptr::null_mut();
        GdipCreateSolidFill(0, &mut br);
        let mut pen: *mut GpPen = std::ptr::null_mut();
        GdipCreatePen1(0, 1.0, UnitPixel, &mut pen);
        for j in 0..rows {
            for i in 0..cols {
                let (a, b, c, d) = if j & 1 == 0 {
                    (pt(i, j), pt(i + 1, j), pt(i, j + 1), pt(i + 1, j + 1))
                } else {
                    (pt(i, j), pt(i + 1, j), pt(i + 1, j + 1), pt(i + 2, j + 1))
                };
                for (k, tri) in [[a, b, c], [b, d, c]].iter().enumerate() {
                    let v = hash(i, j, 3 + k as u32);
                    // light from the top left: most facets near white, some a touch warmer or greyer
                    let shade = if v < 0.5 {
                        mix(pal().bg, rgb(255, 255, 255), 0.25 + v)
                    } else {
                        mix(pal().bg, rgb(226, 214, 190), (v - 0.5) * 0.45)
                    };
                    GdipSetSolidFillColor(br, argb(shade, 1.0));
                    GdipFillPolygon(g, br as *mut GpBrush, tri.as_ptr(), 3, FillModeAlternate);
                    // facet edges: a hairline of white; one triangle in nine traced in gold
                    let (edge, wd) = if hash(i, j, 7 + k as u32) > 0.84 {
                        (argb(gold, 0.6), 1.0 * scale)
                    } else {
                        (argb(rgb(255, 255, 255), 0.7), 0.6)
                    };
                    GdipSetPenColor(pen, edge);
                    GdipSetPenWidth(pen, wd);
                    GdipDrawPolygon(g, pen, tri.as_ptr(), 3);
                }
            }
        }
        GdipDeletePen(pen);
        GdipDeleteBrush(br as *mut GpBrush);
        GdipDeleteGraphics(g);
    }
}

/// 0..1 from a lattice point (stable between paints).
fn hash(i: i32, j: i32, salt: u32) -> f32 {
    let mut x =
        (i as u32).wrapping_mul(0x9E37_79B1) ^ (j as u32).wrapping_mul(0x85EB_CA77) ^ salt.wrapping_mul(0xC2B2_AE3D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x & 0xFFFF) as f32 / 65535.0
}

fn font_file(name: &str) -> bool {
    std::env::var_os("WINDIR").is_some_and(|w| PathBuf::from(w).join("Fonts").join(name).is_file())
}

/// The proportional UI font: Windows 11's Segoe UI Variable where it is installed, else Segoe UI.
pub fn sans_face() -> &'static str {
    static F: std::sync::OnceLock<&str> = std::sync::OnceLock::new();
    F.get_or_init(|| if font_file("SegUIVar.ttf") { "Segoe UI Variable Text" } else { "Segoe UI" })
}

/// The UI font of the current style.
pub fn ui_face() -> &'static str {
    match style() {
        s if s.mono() => "Consolas",
        Style::Win98 => "Tahoma",
        _ => sans_face(),
    }
}

/// The icon font: Segoe Fluent Icons (Windows 11, same code points) or Segoe MDL2 Assets.
pub fn icon_face() -> &'static str {
    static F: std::sync::OnceLock<&str> = std::sync::OnceLock::new();
    F.get_or_init(|| if font_file("SegoeIcons.ttf") { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" })
}

fn size_file() -> Option<PathBuf> {
    crate::shared_file("bar-size.txt")
}

static SIZE: AtomicU8 = AtomicU8::new(1);
static SIZE_AT: AtomicU64 = AtomicU64::new(0);

/// Height class of the topbar: 0 small, 1 normal (default), 2 large. Re-read once a second.
pub fn bar_size() -> u8 {
    if now_ms().saturating_sub(SIZE_AT.load(Relaxed)) > 1000 {
        let v = size_file()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|s| s.trim().parse::<u8>().ok())
            .filter(|v| *v <= 2)
            .unwrap_or(1);
        SIZE.store(v, Relaxed);
        SIZE_AT.store(now_ms(), Relaxed);
    }
    SIZE.load(Relaxed)
}

pub fn set_bar_size(v: u8) {
    SIZE.store(v.min(2), Relaxed);
    SIZE_AT.store(now_ms(), Relaxed);
    if let Some(f) = size_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, v.min(2).to_string());
    }
}

fn icon_size_file() -> Option<PathBuf> {
    crate::shared_file("icon-size.txt")
}

static ICON_SIZE: AtomicU8 = AtomicU8::new(60);
static ICON_SIZE_AT: AtomicU64 = AtomicU64::new(0);

fn valid_icon_size(v: u8) -> Option<u8> {
    (50..=100).contains(&v).then_some(v).filter(|v| v % 10 == 0)
}

/// Icon size as a percentage of the original, 60 by default. Re-read once a second.
pub fn icon_size() -> u8 {
    if now_ms().saturating_sub(ICON_SIZE_AT.load(Relaxed)) > 1000 {
        let v = icon_size_file()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|s| s.trim().parse::<u8>().ok())
            .and_then(valid_icon_size)
            .unwrap_or(60);
        ICON_SIZE.store(v, Relaxed);
        ICON_SIZE_AT.store(now_ms(), Relaxed);
    }
    ICON_SIZE.load(Relaxed)
}

pub fn set_icon_size(v: u8) {
    let v = valid_icon_size(v).unwrap_or(60);
    ICON_SIZE.store(v, Relaxed);
    ICON_SIZE_AT.store(now_ms(), Relaxed);
    if let Some(f) = icon_size_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, v.to_string());
    }
}

fn mon_file() -> Option<PathBuf> {
    crate::shared_file("alttab-monitor.txt")
}

static MON: AtomicU8 = AtomicU8::new(0);
static MON_AT: AtomicU64 = AtomicU64::new(0);

/// Alt+Tab lists only the windows of the monitor the active window is on (off unless the file says 1). Re-read once a second.
pub fn alttab_per_monitor() -> bool {
    if now_ms().saturating_sub(MON_AT.load(Relaxed)) > 1000 {
        MON.store(
            mon_file().and_then(|f| std::fs::read_to_string(f).ok()).is_some_and(|s| s.trim() == "1") as u8,
            Relaxed,
        );
        MON_AT.store(now_ms(), Relaxed);
    }
    MON.load(Relaxed) == 1
}

pub fn set_alttab_per_monitor(on: bool) {
    MON.store(on as u8, Relaxed);
    MON_AT.store(now_ms(), Relaxed);
    if let Some(f) = mon_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, if on { "1" } else { "0" });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_junk_is_normal() {
        for s in ALL {
            assert_eq!(Style::parse(s.name()), s);
        }
        assert_eq!(Style::parse(" Tiling\r\n"), Style::Tiling);
        assert_eq!(Style::parse(""), Style::Auto);
        assert_eq!(Style::parse("liquid"), Style::Liquid);
        assert!(Style::Liquid.glass() && !Style::Brasa.glass());
        assert_eq!(Style::parse("neon"), Style::Normal);
        assert_eq!(PALS.len(), ALL.len());
    }

    #[test]
    fn windows_11_styles_have_light_and_dark_palettes() {
        assert_eq!(Style::parse("WIN11-LIGHT"), Style::Win11Light);
        assert_eq!(Style::parse("win11-dark"), Style::Win11Dark);
        assert!(Style::Win11Light.light());
        assert!(!Style::Win11Dark.light());
        assert!(!Style::Win11Light.square() && !Style::Win11Dark.square());
        assert!(!Style::Win11Light.beta() && !Style::Win11Dark.beta());
        assert_eq!(PALS[8].bg, rgb(243, 243, 243));
        assert_eq!(PALS[9].bg, rgb(32, 32, 32));
        assert_eq!(PALS[8].accent, rgb(0, 103, 192));
        assert_eq!(PALS[9].accent, rgb(96, 205, 255));
    }

    #[test]
    fn own_pair_is_readable() {
        let lum = |c: u32| {
            let f = |v: u32| {
                let v = v as f64 / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * f(c & 255) + 0.7152 * f(c >> 8 & 255) + 0.0722 * f(c >> 16 & 255)
        };
        let ratio = |a, b| {
            let (a, b) = (lum(a), lum(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        for (p, t) in [(ZINCO, ZINCO_TOK), (BRASA, BRASA_TOK)] {
            for ink in [p.text, p.dim, t.good, t.warn, t.bad] {
                for back in [p.bg, p.hover] {
                    assert!(ratio(ink, back) >= 4.5, "{ink:06x} on {back:06x}");
                }
            }
            for (ink, back) in [
                (t.on_accent, p.accent),
                (t.on_accent, t.accent_hover),
                (t.on_accent, t.accent_press),
                (t.on_badge, t.badge),
                (t.on_bad, t.bad),
            ] {
                assert!(ratio(ink, back) >= 4.5, "{ink:06x} on {back:06x}");
            }
        }
        assert!(Style::Zinco.light() && !Style::Brasa.light());
        assert_eq!((PALS[10].bg, PALS[11].bg), (ZINCO.bg, BRASA.bg));
    }

    #[test]
    fn hash_is_stable_and_in_range() {
        assert_eq!(hash(3, 4, 1), hash(3, 4, 1));
        assert!((0..50).all(|i| (0.0..=1.0).contains(&hash(i, -i, 2))));
        assert_eq!(mix(rgb(0, 0, 0), rgb(200, 100, 50), 0.5), rgb(100, 50, 25));
    }

    #[test]
    fn theme_line_round_trips() {
        let mut c = [u32::MAX; 7];
        c[0] = rgb(1, 2, 3);
        c[4] = rgb(250, 128, 0);
        let t = Theme { name: "Ночь\tтест".into(), style: Style::Ruby, colors: c, opacity: 70 };
        let back = Theme::parse(&t.line()).unwrap();
        assert_eq!(back.name, "Ночь тест");
        assert_eq!((back.style, back.colors, back.opacity), (Style::Ruby, c, 70));
        assert_eq!(Theme::parse("a\tnormal\t5\t").unwrap().opacity, 30);
        assert!(Theme::parse("").is_none() && Theme::parse("x\tnormal").is_none());
        let mut one = [u32::MAX; 7];
        one[0] = rgb(1, 2, 3);
        assert_eq!(parse_colors("bg=010203\nzz=1;text=GG"), one);
    }

    #[test]
    fn side_parses_and_defaults_to_bottom() {
        assert_eq!(
            Side::parse(
                " Left
"
            ),
            Side::Left
        );
        assert_eq!(Side::parse("right"), Side::Right);
        assert_eq!(Side::parse("TOP"), Side::Top);
        assert_eq!(Side::Top.name(), "top");
        assert_eq!(Side::parse(""), Side::Bottom);
        assert_eq!(Side::parse("unknown"), Side::Bottom);
    }

    #[test]
    fn icon_size_accepts_menu_choices_only() {
        assert_eq!(valid_icon_size(50), Some(50));
        assert_eq!(valid_icon_size(60), Some(60));
        assert_eq!(valid_icon_size(100), Some(100));
        assert_eq!(valid_icon_size(55), None);
        assert_eq!(valid_icon_size(0), None);
    }
}
