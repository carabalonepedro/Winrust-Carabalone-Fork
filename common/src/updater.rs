//! On-demand updater against GitHub Releases (never runs in the background as SYSTEM).
//! Checks `releases/latest` over HTTPS via Windows' `System32\curl.exe`, compares the release asset's
//! SHA-256 digest with the installed `C:\Program Files\WinRust\WinRust.exe`, and when the user asks,
//! downloads the new installer, verifies its SHA-256 before executing, and launches it with `update all`
//! (via UAC) so every installed component—including optional ones—is updated together.
use crate::{t, tf};
use std::{
    fs::{self, File},
    io::Read,
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
};

pub const RELEASE_API: &str = "https://api.github.com/repos/carabalonepedro/Winrust-Carabalone-Fork/releases/latest";
pub const DOWNLOAD_PREFIX: &str = "https://github.com/carabalonepedro/Winrust-Carabalone-Fork/releases/download/";
pub const ASSET_NAME: &str = "WinRust-fork.exe";

/// Fork version embedded at build time (set by CI from the release tag via `WINRUST_FORK_VERSION`).
pub fn fork_version() -> &'static str {
    match option_env!("WINRUST_FORK_VERSION") {
        Some(v) if !v.is_empty() => v,
        _ => "v0.8.3-fork.20",
    }
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub notes: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckResult {
    UpToDate { tag: String, notes: String },
    Available(Release),
}

pub fn installed_exe() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into()))
        .join(r"WinRust\WinRust.exe")
}

pub fn installed_sha256() -> Option<String> {
    sha256_file(&installed_exe()).ok()
}

fn curl_exe() -> PathBuf {
    PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())).join(r"System32\curl.exe")
}

/// Pure-Rust SHA-256 (FIPS 180-4) so `winrust-common` stays dependency-free.
struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
        0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
        0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
        0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            state: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19],
            buf: [0; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(Self::K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (s, v) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *s = s.wrapping_add(v);
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len += data.len() as u64;
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let block: [u8; 64] = data[..64].try_into().unwrap();
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finish_hex(mut self) -> String {
        let bits = self.total_len * 8;
        self.update(&[0x80]);
        if self.buf_len > 56 {
            let pad = 64 - self.buf_len;
            self.update(&vec![0u8; pad]);
        }
        let pad = 56 - self.buf_len;
        if pad > 0 {
            self.update(&vec![0u8; pad]);
        }
        self.update(&bits.to_be_bytes());
        self.state.iter().map(|w| format!("{w:08x}")).collect()
    }
}

pub fn sha256_bytes(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finish_hex()
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    sha256_of(&mut File::open(path).map_err(|e| e.to_string())?)
}

/// Opens `path` so that nobody can change, replace or delete it while the file is held.
fn hold(path: &Path) -> Result<File, String> {
    const FILE_SHARE_READ: u32 = 1;
    fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path).map_err(|e| e.to_string())
}

/// Without the `\\?\` prefix the path still names the same file: Windows drops dots and spaces at the end of a name.
fn plain(p: &str) -> bool {
    !p.split('\\').any(|n| n.ends_with(['.', ' '])) && std::path::absolute(p).is_ok_and(|a| a.as_os_str() == p)
}

/// Where the file really is, spelled with `\\?\`: that spelling names no other file. With the file held nobody can rename the
/// folders of that path or put a link in their place; the path it was opened by may go through a link that can be turned
/// elsewhere.
fn final_name(f: &File) -> Result<String, String> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    let mut buf = vec![0u16; 32768];
    let n = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW(
            f.as_raw_handle(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            0, // with the drive letter
        )
    } as usize;
    if n == 0 || n >= buf.len() {
        return Err(std::io::Error::last_os_error().to_string());
    }
    std::ffi::OsString::from_wide(&buf[..n]).into_string().map_err(|_| "path".into())
}

/// The same as a plain path, which a program can be started by.
fn real_path(f: &File) -> Result<PathBuf, String> {
    let path = final_name(f)?;
    // a drive of this PC, not a share
    match path.strip_prefix(r"\\?\") {
        Some(p) if p.as_bytes().get(1) == Some(&b':') => plain(p).then(|| p.into()).ok_or_else(|| tf!("Не удаётся запустить обновление из этой папки: {}", "The update cannot be run from this folder: {}", pt: "Não é possível executar a atualização a partir desta pasta: {}", es: "No se puede ejecutar la actualización desde esta carpeta: {}", path)),
        _ => Err(
            tf!("Обновление скачано не на локальный диск: {}", "The update was not downloaded to a local drive: {}", pt: "A atualização não foi baixada para um disco deste PC: {}", es: "La actualización no se descargó en un disco local: {}", path),
        ),
    }
}

/// Our own exe, held so that nobody can swap it, and where it really is. Refused when the file of that name is no longer the
/// one that runs: a running exe may be renamed, and another put in its place before we got hold of it.
pub fn hold_running() -> Result<(File, PathBuf), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let f = hold(&me)?;
    if !runs(&f)? {
        return Err(
            tf!("Файл установщика подменили во время работы, скачайте его заново: {}", "The installer's file was replaced while it was running, download it again: {}", pt: "O arquivo do instalador foi trocado enquanto ele rodava, baixe de novo: {}", es: "El archivo del instalador se cambió mientras se ejecutaba, descárguelo de nuevo: {}", me.display()),
        );
    }
    let path = final_name(&f)?;
    Ok((f, path.into()))
}

/// This process was started from the very file `f`. Windows is asked about the files, not their names: a name may be made to
/// look like another, and the one a running exe is known by is out of date once its folder was renamed.
fn runs(f: &File) -> Result<bool, String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::{
            LibraryLoader::GetModuleHandleW,
            Memory::{CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY, UnmapViewOfFile},
        },
    };
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtAreMappedFilesTheSame(image: *const core::ffi::c_void, file: *const core::ffi::c_void) -> i32;
    }
    unsafe {
        let map = CreateFileMappingW(f.as_raw_handle(), std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null());
        if map.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 1);
        let e = std::io::Error::last_os_error();
        CloseHandle(map);
        if view.Value.is_null() {
            return Err(e.to_string());
        }
        let same = NtAreMappedFilesTheSame(GetModuleHandleW(std::ptr::null()), view.Value) == 0;
        UnmapViewOfFile(view);
        Ok(same)
    }
}

fn sha256_of(f: &mut File) -> Result<String, String> {
    let mut h = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finish_hex())
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Extracts a JSON string value for `"key"` starting at or after `from` (handles `\"` and `\\`).
fn json_str_after(json: &str, from: usize, key: &str) -> Option<(String, usize)> {
    let pat = format!("\"{key}\"");
    let mut pos = from;
    while let Some(rel) = json[pos..].find(&pat) {
        let after_key = pos + rel + pat.len();
        let rest = json[after_key..].trim_start();
        let Some(rest) = rest.strip_prefix(':') else {
            pos = after_key;
            continue;
        };
        let rest = rest.trim_start();
        if !rest.starts_with('"') {
            pos = after_key;
            continue;
        }
        let start = json.len() - rest.len() + 1;
        let bytes = json.as_bytes();
        let mut out = String::new();
        let mut i = start;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' if i + 1 < bytes.len() => {
                    match bytes[i + 1] {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        other => out.push(other as char),
                    }
                    i += 2;
                }
                b'"' => return Some((out, i + 1)),
                _ => {
                    let ch = json[i..].chars().next()?;
                    out.push(ch);
                    i += ch.len_utf8();
                }
            }
        }
        return None;
    }
    None
}

fn clean_notes(raw: &str) -> String {
    raw.replace("\r\n", "\n")
        .lines()
        .map(|l| l.trim_end().replace("**", "").replace('`', ""))
        .collect::<Vec<_>>()
        .join("\r\n")
        .trim()
        .to_string()
}

fn json_u64_after(json: &str, from: usize, key: &str) -> Option<(u64, usize)> {
    let pat = format!("\"{key}\"");
    let mut pos = from;
    while let Some(rel) = json[pos..].find(&pat) {
        let after_key = pos + rel + pat.len();
        let rest = json[after_key..].trim_start();
        let Some(rest) = rest.strip_prefix(':') else {
            pos = after_key;
            continue;
        };
        let rest = rest.trim_start();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(v) = digits.parse::<u64>() {
            return Some((v, json.len() - rest.len() + digits.len()));
        }
        pos = after_key;
    }
    None
}

/// Parses GitHub's `/releases/latest` JSON for `WinRust-fork.exe`, its HTTPS download URL, SHA-256 digest, size and changelog.
pub fn parse_release(json: &str) -> Option<Release> {
    let (tag, _) = json_str_after(json, 0, "tag_name")?;
    let tag = tag.trim().to_string();
    if tag.is_empty() {
        return None;
    }
    let raw_body = json_str_after(json, 0, "body").map(|(b, _)| b).unwrap_or_default();
    let notes = clean_notes(&raw_body);
    let assets_at = json.find("\"assets\"")?;
    let mut pos = assets_at;
    while let Some((name, after_name)) = json_str_after(json, pos, "name") {
        pos = after_name;
        if !name.eq_ignore_ascii_case(ASSET_NAME) {
            continue;
        }
        let next_asset = json[after_name..].find("\"browser_download_url\"")?;
        let slice_end = (after_name + next_asset + 512).min(json.len());
        let (url, after_url) = json_str_after(json, after_name, "browser_download_url")?;
        if !url.starts_with(DOWNLOAD_PREFIX) {
            return None;
        }
        let size = json_u64_after(json, after_name, "size")
            .filter(|(_, end)| *end <= after_url.max(slice_end))
            .map_or(0, |(v, _)| v);
        let digest = json_str_after(json, after_name, "digest")
            .filter(|(_, end)| *end <= after_url.max(slice_end))
            .and_then(|(d, _)| d.strip_prefix("sha256:").map(|h| h.trim().to_ascii_lowercase()))
            .filter(|h| is_sha256_hex(h));
        let sha256 = digest.or_else(|| {
            raw_body
                .split(|c: char| !c.is_ascii_hexdigit())
                .find(|tok| is_sha256_hex(tok))
                .map(|h| h.to_ascii_lowercase())
        })?;
        return Some(Release { tag, url, sha256, size, notes });
    }
    None
}

/// Queries GitHub Releases for the latest version and compares its SHA-256 with the installed `WinRust.exe`.
pub fn check() -> Result<CheckResult, String> {
    let o = Command::new(curl_exe())
        .args([
            "-fsSL",
            "--max-time",
            "15",
            "--proto",
            "=https",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: WinRust-Carabalone-Fork",
            RELEASE_API,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if !o.status.success() {
        let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
        return Err(if err.is_empty() {
            t!("Не удалось проверить обновления на GitHub", "Could not check GitHub for updates", pt: "Não foi possível verificar atualizações no GitHub").into()
        } else {
            err
        });
    }
    let body = String::from_utf8_lossy(&o.stdout);
    let release = parse_release(&body).ok_or_else(|| {
        t!("В последнем релизе не найден WinRust-fork.exe с SHA-256", "Latest release has no WinRust-fork.exe with SHA-256", pt: "A última release não tem WinRust-fork.exe com SHA-256").to_string()
    })?;
    if installed_sha256().is_some_and(|local| local.eq_ignore_ascii_case(&release.sha256)) {
        Ok(CheckResult::UpToDate { tag: release.tag, notes: release.notes })
    } else {
        Ok(CheckResult::Available(release))
    }
}

fn safe_tag(tag: &str) -> String {
    let s: String = tag.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')).collect();
    if s.is_empty() { "latest".into() } else { s }
}

/// Downloads `release` (reporting 0.0..=1.0 progress when asset size is known), verifies its SHA-256 against
/// `release.sha256`, launches it elevated (`update all` when WinRust is already installed) and waits for completion.
pub fn download_and_install(
    release: &Release,
    on_download: impl Fn(Option<f32>),
    on_installing: impl FnOnce(),
) -> Result<PathBuf, String> {
    let args = if installed_exe().is_file() { "update all" } else { "" };
    download_and_run(release, args, on_download, on_installing)
}

/// The installer that stays in Program Files, as administrator (Windows asks), with `args`; waits for it.
pub fn run_installed(args: &str) -> Result<(), String> {
    launch_elevated_and_wait(&installed_exe(), args)
}

/// `download_and_install` with a command line of one's own.
pub fn download_and_run(
    release: &Release,
    args: &str,
    on_download: impl Fn(Option<f32>),
    on_installing: impl FnOnce(),
) -> Result<PathBuf, String> {
    if !release.url.starts_with(DOWNLOAD_PREFIX) || !is_sha256_hex(&release.sha256) {
        return Err(t!("Недопустимый адрес или хэш обновления", "Invalid update URL or hash", pt: "Endereço ou hash de atualização inválido").into());
    }
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA")?).join(r"WinRust\updates");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join(format!("WinRust-fork-{}.exe", safe_tag(&release.tag)));
    let part = dir.join(format!("WinRust-fork-{}.exe.part", safe_tag(&release.tag)));
    let _ = fs::remove_file(&part);

    let mut child = Command::new(curl_exe())
        .args([
            "-fsSL",
            "--max-time",
            "300",
            "--proto",
            "=https",
            "-H",
            "User-Agent: WinRust-Carabalone-Fork",
            "-o",
            &part.to_string_lossy(),
            &release.url,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| e.to_string())?;

    let status = loop {
        if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
            break st;
        }
        if release.size > 0
            && let Ok(m) = fs::metadata(&part)
        {
            on_download(Some((m.len() as f32 / release.size as f32).clamp(0.0, 0.99)));
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
    };
    if !status.success() {
        let _ = fs::remove_file(&part);
        return Err(t!("Не удалось скачать обновление", "Could not download the update", pt: "Não foi possível baixar a atualização").into());
    }
    on_download(Some(1.0));
    let _ = fs::remove_file(&dest);
    fs::rename(&part, &dest).map_err(|e| {
        let _ = fs::remove_file(&part);
        e.to_string()
    })?;
    // held from the check until the installer ends: what was checked is what runs as administrator
    let mut held = hold(&dest)?;
    if !sha256_of(&mut held)?.eq_ignore_ascii_case(&release.sha256) {
        drop(held);
        let _ = fs::remove_file(&dest);
        return Err(t!("Контрольная сумма SHA-256 не совпала; файл удалён", "SHA-256 mismatch; downloaded file removed", pt: "SHA-256 não confere; arquivo baixado foi removido").into());
    }

    let real = real_path(&held)?;

    on_installing();
    launch_elevated_and_wait(&real, args)?;
    drop(held);
    Ok(dest)
}

fn launch_elevated_and_wait(exe: &Path, args: &str) -> Result<(), String> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
        UI::{
            Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    };
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
    let verb = wide("runas");
    let file = wide(&exe.to_string_lossy());
    let params = wide(args);
    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_NOCLOSEPROCESS;
    sei.lpVerb = verb.as_ptr();
    sei.lpFile = file.as_ptr();
    sei.lpParameters = if args.is_empty() { std::ptr::null() } else { params.as_ptr() };
    sei.nShow = SW_SHOWNORMAL;
    let ok = unsafe { ShellExecuteExW(&mut sei) };
    if ok == 0 {
        return Err(t!("Запуск установщика отменён или не удался", "Installer launch was cancelled or failed", pt: "A execução do instalador foi cancelada ou falhou").into());
    }
    if !sei.hProcess.is_null() {
        unsafe {
            WaitForSingleObject(sei.hProcess, INFINITE);
            let mut code = 0u32;
            let got = GetExitCodeProcess(sei.hProcess, &mut code) != 0;
            CloseHandle(sei.hProcess);
            if got && code != 0 {
                return Err(t!("Установщик завершился с ошибкой", "Installer finished with an error", pt: "O instalador terminou com erro").into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exe_that_runs_is_held() {
        let me = std::env::current_exe().unwrap();
        if std::env::var_os("WR_CASE").is_some() {
            hold_running().unwrap();
            return;
        }
        if std::env::var_os("WR_SWAPPED").is_some() {
            // the copy started below: somebody renames it while it runs and puts another file there
            std::fs::rename(&me, me.with_file_name(std::env::var_os("WR_SWAPPED").unwrap())).unwrap();
            std::fs::write(&me, "another").unwrap();
            assert!(!runs(&hold(&me).unwrap()).unwrap());
            assert!(hold_running().is_err());
            return;
        }
        let d = std::env::temp_dir().join(format!("wr-hold-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let copy = d.join("copy.exe");
        let run = |exe: &Path, var: &str, value: &str| {
            let o = Command::new(exe).arg("only_the_exe_that_runs_is_held").env(var, value).output().unwrap();
            assert!(o.status.success(), "{var} {value}: {}", String::from_utf8_lossy(&o.stdout));
        };
        // started by a name in other letters it is still itself
        std::fs::copy(&me, &copy).unwrap();
        run(&PathBuf::from(d.to_string_lossy().to_uppercase()).join("COPY.EXE"), "WR_CASE", "1");
        run(&copy, "WR_SWAPPED", "copy.old");
        // its folder renamed after it ran once: Windows still knows it by the old name
        let (was, now) = (d.join("was"), d.join("now"));
        std::fs::create_dir(&was).unwrap();
        std::fs::copy(&me, was.join("c.exe")).unwrap();
        run(&was.join("c.exe"), "WR_CASE", "1");
        std::fs::rename(&was, &now).unwrap();
        run(&now.join("c.exe"), "WR_CASE", "1");
        // from a share, where this account may open one
        let share =
            PathBuf::from(format!(r"\\localhost\{}", now.join("c.exe").display().to_string().replacen(':', "$", 1)));
        println!("share: {}", share.exists());
        if share.exists() {
            run(&share, "WR_CASE", "1");
        }
        // the Kelvin sign, which Unicode lowers to a `k`
        let k = d.join("k.exe");
        std::fs::copy(&me, &k).unwrap();
        run(&k, "WR_SWAPPED", "\u{212a}.exe");
        let _ = std::fs::remove_dir_all(&d);
        let (held, path) = hold_running().unwrap();
        assert_eq!(path.file_name(), me.file_name());
        assert!(std::fs::OpenOptions::new().write(true).open(&path).is_err());
        drop(held);
    }

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(sha256_bytes(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_bytes(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            sha256_bytes(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn a_held_file_can_be_run_but_not_swapped() {
        let dir = std::env::temp_dir().join(format!("winrust-hold-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (exe, other) = (dir.join("a.exe"), dir.join("b.exe"));
        fs::copy(PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\where.exe"), &exe).unwrap();
        fs::write(&other, b"other").unwrap();
        let mut held = hold(&exe).unwrap();
        let sum = sha256_of(&mut held).unwrap();
        assert!(fs::write(&exe, b"x").is_err() && fs::remove_file(&exe).is_err() && fs::rename(&other, &exe).is_err());
        assert!(fs::rename(&dir, dir.with_extension("moved")).is_err());
        assert!(Command::new(&exe).arg("cmd.exe").creation_flags(CREATE_NO_WINDOW).output().unwrap().status.success());
        assert_eq!(sha256_file(&exe).unwrap(), sum);
        // opened through a link: the path that is run does not go through it
        let link = dir.with_extension("link");
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, &dir])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        assert!(made.unwrap().status.success());
        let real = real_path(&hold(&link.join("a.exe")).unwrap()).unwrap();
        assert_eq!(real, real_path(&held).unwrap());
        assert_eq!(real.parent().unwrap().file_name(), dir.file_name());
        fs::remove_dir(&link).unwrap();
        // a folder `x.` is opened as `x` without the `\\?\` prefix: another file would run
        let dotted = PathBuf::from(format!(r"\\?\{}.", dir.display()));
        fs::create_dir(&dotted).unwrap();
        fs::write(dotted.join("a.exe"), b"other").unwrap();
        let got = real_path(&hold(&dotted.join("a.exe")).unwrap());
        fs::remove_dir_all(&dotted).unwrap();
        assert!(got.is_err());
        for p in [r"C:\x.\a.exe", r"C:\x \a.exe", r"C:\x...\a.exe", r"C:\x\a.exe.", r"C:\x\..\a.exe"] {
            assert!(!plain(p), "{p}");
        }
        assert!(plain(r"C:\Users\a.b\x y\a.exe"));
        drop(held);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parses_github_release_and_rejects_foreign_urls() {
        let json = r#"{
            "tag_name": "v0.8.3-fork.19",
            "assets": [
                {
                    "name": "SHA256SUMS.txt",
                    "digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
                    "browser_download_url": "https://github.com/carabalonepedro/Winrust-Carabalone-Fork/releases/download/v0.8.3-fork.19/SHA256SUMS.txt"
                },
                {
                    "name": "WinRust-fork.exe",
                    "digest": "sha256:43603B981CF8BA8E6056C6696C028122103FCBF18485F46229E4B463DDCF821A",
                    "browser_download_url": "https://github.com/carabalonepedro/Winrust-Carabalone-Fork/releases/download/v0.8.3-fork.19/WinRust-fork.exe"
                }
            ]
        }"#;
        let r = parse_release(json).unwrap();
        assert_eq!(r.tag, "v0.8.3-fork.19");
        assert_eq!(r.sha256, "43603b981cf8ba8e6056c6696c028122103fcbf18485f46229e4b463ddcf821a");
        assert!(r.url.starts_with(DOWNLOAD_PREFIX));

        let evil = json.replace(DOWNLOAD_PREFIX, "https://evil.example.com/");
        assert!(parse_release(&evil).is_none());
    }
}
