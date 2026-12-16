//! What the Apps page tells about an installed program besides its registry entry: icon, what it is for, whether its file is
//! signed, its size when it did not say one. Files are read on one worker thread, icons first; the page shows what is there.
use crate::{ext::App, sys::wide};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::SYSTEMTIME,
    Globalization::{DATE_SHORTDATE, GetDateFormatEx},
    Security::{Cryptography::*, WinTrust::*},
    Storage::FileSystem::{GetDriveTypeW, GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
    UI::WindowsAndMessaging::{DestroyIcon, PrivateExtractIconsW},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Sign {
    /// Signed and intact, by this name.
    Valid(String, String), // and the file that was checked
    /// A signature that does not check out: changed file, expired or withdrawn certificate.
    Bad,
    None,
    /// There is one, but this PC could not tell: a certificate in the chain is missing here, or the file could not be read.
    Unsure,
    /// No file of the program was found.
    Unknown,
}

#[derive(Clone, Debug, Default)]
pub struct More {
    pub icon: isize, // HICON, 0 = none; kept as long as the program runs
    pub about: Option<String>,
    pub sign: Option<Sign>, // None: not looked at yet
    pub home: Option<PathBuf>,
    pub kb: Option<u64>, // measured, for a program that registered no size
}

static KNOWN: LazyLock<Mutex<HashMap<String, More>>> = LazyLock::new(Default::default);
static RUN: AtomicU32 = AtomicU32::new(0);

fn key(a: &App) -> String {
    format!("{}|{}", a.name, a.version)
}

pub fn more(a: &App) -> More {
    KNOWN.lock().unwrap().get(&key(a)).cloned().unwrap_or_default()
}

fn put(a: &App, f: impl FnOnce(&mut More)) {
    f(KNOWN.lock().unwrap().entry(key(a)).or_default());
}

/// Reads what is not known yet about `list`; `ping` asks the window to draw again, a few times a second at most.
/// A newer call ends the older one.
pub fn load(list: Vec<App>, px: i32, ping: fn()) {
    let run = RUN.fetch_add(1, Relaxed) + 1;
    std::thread::spawn(move || {
        let mut said = Instant::now();
        let mut tell = |last: bool| {
            if last || said.elapsed() > Duration::from_millis(250) {
                said = Instant::now();
                ping();
            }
        };
        let newer = || RUN.load(Relaxed) != run;
        for a in &list {
            if newer() {
                return;
            }
            if more(a).icon == 0 {
                let icon = icon(a, px);
                put(a, |m| match m.icon {
                    0 => m.icon = icon,
                    // an older run was still at it: the one in place may be on the screen
                    _ => {
                        unsafe { DestroyIcon(icon as _) };
                    }
                });
                tell(false);
            }
        }
        tell(true);
        for a in &list {
            if newer() {
                return;
            }
            if more(a).sign.is_none() {
                let exe = main_exe(a);
                let about = about(a, exe.as_deref());
                let sign = signed_file(a, exe).map_or(Sign::Unknown, |f| signature(&f));
                let home = home(a);
                put(a, |m| (m.about, m.sign, m.home) = (about, Some(sign), home));
                tell(false);
            }
        }
        tell(true);
        for a in list.iter().filter(|a| a.kb == 0 && more(a).kb.is_none()) {
            if let Some(d) = more(a).home {
                let mut b = 0;
                if !measure(&d, 0, &mut b, &newer) {
                    return;
                }
                put(a, |m| m.kb = Some(b / 1024));
                tell(false);
            }
        }
        tell(true);
    });
}

/// The page was left: what is still unread waits for the next visit.
pub fn stop() {
    RUN.fetch_add(1, Relaxed);
}

// ---- where things are ----

/// Only files on this PC's own drives: a path in the registry must not make us talk to another computer.
fn local(p: &str) -> Option<PathBuf> {
    let p = p.trim().trim_matches('"').replace('/', r"\");
    if p.split('\\').any(|part| part == "..") {
        return None;
    }
    let b = p.as_bytes();
    let drive = b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
    // 3 = DRIVE_FIXED
    (drive && unsafe { GetDriveTypeW(wide(&p[..3]).as_ptr()) } == 3).then(|| PathBuf::from(p))
}

/// The folder the program is installed in, when it is the program's alone.
fn home(a: &App) -> Option<PathBuf> {
    // a Steam game's icon and uninstaller are Steam's
    let beside = |file: &str| if steam_game(a) { None } else { Some(local(file)?.parent()?.to_path_buf()) };
    [local(&a.place), beside(&icon_at(&a.picture).0), beside(&a.uninstall_exe())]
        .into_iter()
        .flatten()
        .find(|d| a.owns(d) && d.is_dir())
}

/// `"C:\X\a.exe",-3` -> (`C:\X\a.exe`, -3)
fn icon_at(s: &str) -> (String, i32) {
    let s = s.trim();
    let (p, n) = match s.rsplit_once(',') {
        Some((p, n)) if n.trim().parse::<i32>().is_ok() => (p, n.trim().parse().unwrap_or(0)),
        _ => (s, 0),
    };
    (p.trim().trim_matches('"').to_string(), n)
}

fn helper(stem: &str) -> bool {
    ["unins", "setup", "update", "crash", "install", "helper", "report", "elevat", "service"]
        .iter()
        .any(|w| stem.contains(w))
}

/// How well an exe's name fits the program's.
fn fits(stem: &str, name: &str) -> usize {
    let only = |s: &str| s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let (s, n) = (only(stem), only(name));
    let same = s.chars().zip(n.chars()).take_while(|(a, b)| a == b).count();
    let word = name.split(' ').any(|w| w.len() > 2 && only(w) == s);
    if s == n {
        100
    } else if word {
        50
    } else if same >= 3 {
        same
    } else {
        0
    }
}

/// Whether `p` is in a folder the program names as its own. The icon may be any file of the PC: an entry that borrows
/// another program's must not pass for signed by its maker. True when the entry names no folder at all.
fn beside_install(a: &App, p: &Path) -> bool {
    let un = local(&a.uninstall_exe()).and_then(|u| Some(u.parent()?.to_path_buf()));
    let low = |p: &Path| p.to_string_lossy().trim_end_matches('\\').to_lowercase() + r"\";
    let homes: Vec<String> =
        [local(&a.place), un].into_iter().flatten().filter(|d| a.owns(d)).map(|d| low(&d)).collect();
    homes.is_empty() || homes.iter().any(|h| low(p).starts_with(h))
}

/// The program's own exe: the one its icon comes from, else the best-named (then biggest) one at the top of its folder.
fn main_exe(a: &App) -> Option<PathBuf> {
    let stem = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let is_exe = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    let shown = local(&icon_at(&a.picture).0).filter(|p| is_exe(p) && p.is_file());
    if let Some(p) = &shown
        && !helper(&stem(p))
        && p.parent().is_some_and(|d| a.owns(d))
        && beside_install(a, p)
    {
        return shown;
    }
    let best = home(a).and_then(|d| {
        ["", "bin", "cmd"]
            .iter()
            .filter_map(|s| std::fs::read_dir(d.join(s)).ok())
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| is_exe(p) && !helper(&stem(p)))
            .max_by_key(|p| (fits(&stem(p), &a.name), p.metadata().map_or(0, |m| m.len())))
    });
    // the icons Windows Installer keeps have an .exe name but are not programs
    best.or(shown.filter(|p| !windows_own(p) && beside_install(a, p))).or_else(|| uninstaller(a))
}

fn windows_own(p: &Path) -> bool {
    p.to_string_lossy().to_lowercase().contains(r":\windows\")
}

/// The uninstaller, unless it is a shared one: rundll32 and msiexec, or Steam for its games.
fn uninstaller(a: &App) -> Option<PathBuf> {
    local(&a.uninstall_exe()).filter(|p| p.is_file() && !windows_own(p) && !steam_game(a))
}

fn steam_game(a: &App) -> bool {
    a.uninstall.to_lowercase().contains("steam://uninstall")
}

/// The file whose signature stands for the program's.
fn signed_file(a: &App, exe: Option<PathBuf>) -> Option<PathBuf> {
    let picture = || {
        local(&icon_at(&a.picture).0)
            .filter(|p| p.extension().is_some_and(|e| e == "dll") && p.is_file() && beside_install(a, p))
    };
    exe.or_else(picture).or_else(|| msi_package(a))
}

/// Windows Installer writes `{ABCDEFGH-IJKL-MNOP-QRST-UVWXYZ012345}` as `HGFEDCBALKJIPONMRQTSVUXWZY103254` in its own keys.
fn packed(guid: &str) -> Option<String> {
    let g: Vec<char> = guid.strip_prefix('{')?.strip_suffix('}')?.chars().filter(|c| *c != '-').collect();
    if g.len() != 32 || !g.iter().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut at = 0;
    let mut out = String::new();
    for n in [8, 4, 4, 2, 2, 2, 2, 2, 2, 2, 2] {
        out.extend(g[at..at + n].iter().rev());
        at += n;
    }
    Some(out)
}

/// The installer package Windows keeps of a program installed by Windows Installer.
fn msi_package(a: &App) -> Option<PathBuf> {
    let id = packed(&a.id)?;
    let key = format!(
        r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Installer\UserData\S-1-5-18\Products\{id}\InstallProperties"
    );
    local(&winrust_common::reg::get_text(&key, "LocalPackage")?).filter(|p| p.is_file())
}

/// Adds up the folder's bytes; links are not followed. False when a newer load took over.
fn measure(d: &Path, deep: u32, sum: &mut u64, stop: &dyn Fn() -> bool) -> bool {
    use std::os::windows::fs::MetadataExt;
    if stop() {
        return false;
    }
    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
        let Ok(m) = e.metadata() else { continue };
        if m.file_attributes() & 0x400 != 0 {
            continue;
        }
        if !m.is_dir() {
            *sum += m.len();
        } else if deep < 40 && !measure(&e.path(), deep + 1, sum, stop) {
            return false;
        }
    }
    true
}

// ---- icon ----

fn icon(a: &App, px: i32) -> isize {
    let from = |p: &Path, i: i32| {
        let path = wide(&p.to_string_lossy());
        if path.len() > 260 || !p.is_file() {
            return 0;
        }
        let mut b = [0u16; 260];
        b[..path.len()].copy_from_slice(&path);
        let mut h = null_mut();
        // the count is u32::MAX when the file holds no icon
        let n = unsafe { PrivateExtractIconsW(b.as_ptr(), i, px, px, &mut h, null_mut(), 1, 0) };
        if n == 0 || n == u32::MAX { 0 } else { h as isize }
    };
    let at = |s: &str| {
        let (p, i) = icon_at(s);
        local(&p).map_or(0, |p| from(&p, i))
    };
    let own = at(&a.picture);
    if own != 0 {
        return own;
    }
    // Windows Installer keeps the icon of its products in a key of its own
    let msi = packed(&a.id)
        .and_then(|id| {
            winrust_common::reg::get_text(&format!(r"HKLM\SOFTWARE\Classes\Installer\Products\{id}"), "ProductIcon")
        })
        .map_or(0, |s| at(&s));
    if msi != 0 { msi } else { main_exe(a).map_or(0, |p| from(&p, 0)) }
}

// ---- what it is for ----

/// The program's kind, from words of its name (lower-case); the first match counts.
#[rustfmt::skip]
fn kind(name: &str) -> Option<&'static str> {
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    // a short word must stand alone: "git" is not in "digital"
    let is = |words: &[&str]| name.split(|c: char| !c.is_alphanumeric()).any(|p| words.contains(&p));
    Some(if has(&["redistributable", "webview2", "openal", "gameinput"]) || has(&["desktop runtime", ".net runtime"]) {
        t!("Компонент, нужный другим программам", "A component other programs need to run", pt: "Componente que outros programas precisam para funcionar")
    } else if has(&["driver", "chipset", "physx"]) {
        t!("Драйвер или компонент оборудования", "Driver or hardware component", pt: "Driver ou componente de hardware")
    } else if has(&["password manager", "bitwarden", "1password", "keepass", "lastpass"]) {
        t!("Хранит пароли", "Keeps your passwords", pt: "Guarda suas senhas")
    } else if has(&["vpn", "tailscale", "wireguard", "zerotier", "cloudflare"]) {
        t!("Защищённое подключение к сети (VPN)", "Secure network connection (VPN)", pt: "Conexão de rede protegida (VPN)")
    } else if has(&["kaspersky", "antivirus", "malwarebytes", "avast", "bitdefender"]) {
        t!("Защита от вирусов", "Protection against viruses", pt: "Proteção contra vírus")
    } else if has(&["vanguard", "anti-cheat", "battleye"]) {
        t!("Защита игр от читов", "Anti-cheat for games", pt: "Antitrapaça de jogos")
    } else if has(&["maintenance service", "updater"]) {
        t!("Обновляет другую программу", "Keeps another program up to date", pt: "Mantém outro programa atualizado")
    } else if has(&["google chrome", "firefox", "microsoft edge", "vivaldi"]) || is(&["browser", "brave", "opera"]) {
        t!("Браузер", "Web browser", pt: "Navegador de internet")
    } else if has(&["winrar", "7-zip", "winzip", "peazip", "nanazip"]) {
        t!("Архивы: ZIP, RAR и другие", "Opens and makes ZIP, RAR and other archives", pt: "Abre e cria arquivos ZIP, RAR e outros")
    } else if has(&["microsoft 365", "microsoft office", "libreoffice", "onlyoffice", "wps office"]) {
        t!("Документы, таблицы и презентации", "Documents, spreadsheets and presentations", pt: "Documentos, planilhas e apresentações")
    } else if has(&["acrobat", "pdf", "foxit"]) {
        t!("Чтение и правка PDF", "Reads and edits PDF files", pt: "Lê e edita arquivos PDF")
    } else if has(&["onedrive", "dropbox", "google drive", "icloud", "nextcloud"]) {
        t!("Файлы в облаке", "Files in the cloud", pt: "Arquivos na nuvem")
    } else if has(&["whatsapp", "telegram", "discord", "slack", "microsoft teams", "skype"]) || is(&["zoom"]) {
        t!("Сообщения и звонки", "Messages and calls", pt: "Mensagens e chamadas")
    } else if has(&["spotify", "k-lite", "mpc-hc", "itunes", "foobar"]) || is(&["vlc"]) {
        t!("Музыка и видео", "Music and video", pt: "Música e vídeo")
    } else if has(&["blender", "autocad", "sketchup", "fusion 360"]) {
        t!("3D-моделирование", "3D modelling", pt: "Modelagem 3D")
    } else if has(&["photoshop", "inkscape", "illustrator", "paint.net"]) || is(&["gimp", "krita"]) {
        t!("Картинки и графика", "Images and graphics", pt: "Imagens e desenho")
    } else if is(&["steam", "vortex"]) || has(&["epic games", "ubisoft connect", "gog galaxy", "battle.net", "riot client"]) {
        t!("Запуск игр и управление ими", "Starts and manages games", pt: "Abre e gerencia jogos")
    } else if has(&["logitech", "razer", "corsair", "steelseries"]) || is(&["logi"]) {
        t!("Настройка мыши, клавиатуры и других устройств", "Sets up mice, keyboards and other devices", pt: "Ajusta mouse, teclado e outros acessórios")
    } else if is(&["git", "node", "python", "jdk", "sdk", "llvm", "cmake", "docker", "rustup", "cli"]) || has(&["visual studio", "jetbrains", "notepad++", "development kit", "targeting pack", "ripgrep"]) {
        t!("Инструмент разработчика", "Programming tool", pt: "Ferramenta de programação")
    } else if has(&["league of legends", "teamfight tactics", "valorant", "roblox", "minecraft", "fortnite"]) {
        t!("Игра", "Game", pt: "Jogo")
    } else if has(&["chatgpt", "perplexity", "lm studio"]) || is(&["claude", "copilot", "ollama", "grok"]) {
        t!("Помощник с искусственным интеллектом", "Artificial intelligence assistant", pt: "Assistente de inteligência artificial")
    } else if is(&["obsidian", "notion", "evernote"]) {
        t!("Заметки", "Notes", pt: "Anotações")
    } else if has(&["anydesk", "teamviewer", "rustdesk", "parsec"]) {
        t!("Удалённое управление компьютером", "Controls another computer remotely", pt: "Controla outro computador à distância")
    } else {
        return None;
    })
}

/// The kind of program, else what its maker wrote about it, unless that only repeats the name.
fn about(a: &App, exe: Option<&Path>) -> Option<String> {
    let name = a.name.to_lowercase();
    if steam_game(a) {
        return Some(t!("Игра Steam", "Steam game", pt: "Jogo da Steam").into());
    }
    if let Some(k) = kind(&name) {
        return Some(k.into());
    }
    let only = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let new = |s: &String| {
        let l = s.trim().to_lowercase();
        let told = only(&name).contains(&only(&l)) || l == name;
        l.contains(' ') && !told && !l.contains("setup") && !l.contains("uninstall")
    };
    // an uninstaller describes itself, or the launcher of many programs
    let wrote = exe.filter(|p| uninstaller(a).as_deref() != Some(*p)).and_then(description).filter(new);
    wrote.or_else(|| Some(a.comments.clone()).filter(new)).map(|s| s.trim().chars().take(120).collect())
}

fn description(p: &Path) -> Option<String> {
    let path = wide(&p.to_string_lossy());
    unsafe {
        let n = GetFileVersionInfoSizeW(path.as_ptr(), null_mut());
        if n == 0 {
            return None;
        }
        let mut b = vec![0u8; n as usize];
        if GetFileVersionInfoW(path.as_ptr(), 0, n, b.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let (mut at, mut len) = (null_mut(), 0u32);
        let q = wide(r"\VarFileInfo\Translation");
        if VerQueryValueW(b.as_ptr().cast(), q.as_ptr(), &mut at, &mut len) == 0 || len < 4 {
            return None;
        }
        // the resource is the file's own word: nothing past the copy of it is read
        let units = |at: *mut std::ffi::c_void, n: usize| -> Vec<u16> {
            let from = (at as usize).wrapping_sub(b.as_ptr() as usize);
            let left = b.get(from..).unwrap_or_default();
            left.as_chunks::<2>().0.iter().take(n).map(|c| u16::from_le_bytes(*c)).collect()
        };
        let &[lang, page] = units(at, 2).as_slice() else { return None };
        let q = wide(&format!(r"\StringFileInfo\{lang:04x}{page:04x}\FileDescription"));
        if VerQueryValueW(b.as_ptr().cast(), q.as_ptr(), &mut at, &mut len) == 0 || len < 2 {
            return None;
        }
        let s = units(at, len as usize);
        Some(String::from_utf16_lossy(s.split(|&c| c == 0).next().unwrap_or_default()))
    }
}

// ---- signature ----

/// Checks the file's embedded signature without asking the network (so a certificate withdrawn since is not noticed).
fn signature(p: &Path) -> Sign {
    let path = wide(&p.to_string_lossy());
    unsafe {
        let mut file = WINTRUST_FILE_INFO {
            cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: path.as_ptr(),
            hFile: null_mut(),
            pgKnownSubject: null_mut(),
        };
        let mut d: WINTRUST_DATA = std::mem::zeroed();
        d.cbStruct = size_of::<WINTRUST_DATA>() as u32;
        d.dwUIChoice = WTD_UI_NONE;
        d.fdwRevocationChecks = WTD_REVOKE_NONE;
        d.dwUnionChoice = WTD_CHOICE_FILE;
        d.Anonymous.pFile = &mut file;
        d.dwStateAction = WTD_STATEACTION_VERIFY;
        d.dwProvFlags = WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE;
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let no_ui = -1isize as _;
        let rc = WinVerifyTrust(no_ui, &mut action, (&raw mut d).cast());
        let got = match rc as u32 {
            0 => {
                let file = p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                Sign::Valid(signer(d.hWVTStateData), file)
            }
            // no signature; a kind of file that has none
            0x800B_0100 | 0x800B_0003 | 0x800B_0001 => Sign::None,
            // changed file, expired, withdrawn, distrusted
            0x8009_6010 | 0x800B_0101 | 0x800B_010C | 0x800B_0111 => Sign::Bad,
            _ => Sign::Unsure,
        };
        d.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(no_ui, &mut action, (&raw mut d).cast());
        got
    }
}

/// The name on the certificate of a checked file.
unsafe fn signer(state: windows_sys::Win32::Foundation::HANDLE) -> String {
    unsafe {
        let data = WTHelperProvDataFromStateData(state);
        if data.is_null() {
            return String::new();
        }
        let s = WTHelperGetProvSignerFromChain(data, 0, 0, 0);
        if s.is_null() {
            return String::new();
        }
        let c = WTHelperGetProvCertFromChain(s, 0);
        if c.is_null() {
            return String::new();
        }
        let mut b = [0u16; 200];
        let n =
            CertGetNameStringW((*c).pCert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, null(), b.as_mut_ptr(), b.len() as u32);
        String::from_utf16_lossy(&b[..(n as usize).saturating_sub(1)])
    }
}

// ---- texts ----

/// "20261216" as Windows writes a short date; "" when it is not a date.
pub fn date(d: &str) -> String {
    if d.len() != 8 || !d.bytes().all(|c| c.is_ascii_digit()) {
        return String::new();
    }
    let n = |r: std::ops::Range<usize>| d[r].parse().unwrap_or(0);
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    (st.wYear, st.wMonth, st.wDay) = (n(0..4), n(4..6), n(6..8));
    let mut b = [0u16; 64];
    let len = unsafe { GetDateFormatEx(null(), DATE_SHORTDATE, &st, null(), b.as_mut_ptr(), b.len() as i32, null()) };
    String::from_utf16_lossy(&b[..(len.max(1) - 1) as usize])
}

pub fn size(kb: u64) -> String {
    match kb {
        0 => String::new(),
        1..1024 => format!("{kb} KB"),
        1024..1_048_576 => format!("{:.0} MB", kb as f64 / 1024.0),
        _ => format!("{:.1} GB", kb as f64 / 1_048_576.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installer_ids_are_packed_as_windows_does() {
        assert_eq!(
            packed("{C9D46F25-5F9D-4E25-B24F-BC00E9EDF529}").as_deref(),
            Some("52F64D9CD9F552E42BF4CB009EDE5F92")
        );
        assert_eq!(packed("Steam App 1086940"), None);
        assert_eq!(packed("{C9D46F25}"), None);
    }

    #[test]
    fn names_tell_the_kind_of_program() {
        assert!(kind("microsoft visual c++ 2013 redistributable (x64)").is_some());
        assert_eq!(kind("git"), kind("node.js"));
        assert_eq!(kind("digital clock"), None, "git inside another word");
        assert_ne!(kind("kaspersky vpn"), kind("kaspersky"));
        assert_eq!(kind("baldur's gate 3"), None);
    }

    #[test]
    fn a_borrowed_icon_does_not_lend_its_signature() {
        let app = |place: &str| {
            let mut a = App::default();
            (a.name, a.place) = ("X".into(), place.into());
            a
        };
        let p = Path::new(r"C:\Program Files\Other\other.exe");
        assert!(!beside_install(&app(r"C:\Program Files\X"), p));
        assert!(beside_install(&app(r"c:\program files\other\"), p));
        assert!(!beside_install(&app(r"C:\Program Files\Oth"), p), "a name that only begins alike");
    }

    #[test]
    fn only_this_pcs_drives_are_read() {
        assert_eq!(local(r"\\server\share\a.ico"), None);
        assert_eq!(local("a.exe"), None);
        assert_eq!(local(r"C:\Program Files\X\.."), None);
        assert_eq!(local("C:/Windows/x.ico"), local(r"C:\Windows\x.ico"));
        assert!(local(r#""C:\Windows\notepad.exe""#).is_some());
    }

    #[test]
    fn sizes_and_dates_are_short() {
        assert_eq!(size(0), "");
        assert_eq!(size(500), "500 KB");
        assert_eq!(size(2048), "2 MB");
        assert_eq!(size(1_572_864), "1.5 GB");
        assert_eq!(date("2026"), "");
        assert!(date("20261216").contains("16"));
    }

    #[test]
    fn a_signed_file_names_its_signer_and_a_plain_one_has_none() {
        let edge = Path::new(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe");
        if edge.is_file() {
            assert_eq!(signature(edge), Sign::Valid("Microsoft Corporation".into(), "msedge.exe".into()));
        }
        assert_eq!(signature(&std::env::current_exe().unwrap()), Sign::None);
    }

    /// This PC's programs: how much is found out and how long it takes.
    #[test]
    #[ignore]
    fn live_coverage() {
        let t = Instant::now();
        let l = crate::ext::programs();
        println!("{} programs read in {:?}", l.len(), t.elapsed());
        let t = Instant::now();
        let icons = l.iter().filter(|a| icon(a, 32) != 0).count();
        println!("icons {icons} in {:?}", t.elapsed());
        let t = Instant::now();
        let (mut known, mut signs) = (0, [0; 4]);
        for a in &l {
            let exe = main_exe(a);
            let about = about(a, exe.as_deref());
            known += about.is_some() as i32;
            let s = signed_file(a, exe).map_or(Sign::Unknown, |f| signature(&f));
            println!("{:<48.48} | {:<40.40} | {:?}", a.name, about.unwrap_or_default(), s);
            signs[match s {
                Sign::Valid(..) => 0,
                Sign::Bad | Sign::Unsure => 1,
                Sign::None => 2,
                Sign::Unknown => 3,
            }] += 1;
        }
        println!("about {known}, signed/bad/none/unknown {signs:?} in {:?}", t.elapsed());
    }
}
