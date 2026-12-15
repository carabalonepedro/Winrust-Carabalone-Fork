//! topbar: a new wallpaper every day, Bing's image of the day, as Windows Spotlight does on the desktop. Spotlight's
//! desktop background is run by Explorer, so it stops when WinRust is the shell. Every half hour the bar starts
//! `topbar --daily-wallpaper`, which asks Bing (one small JSON request, nothing about the user is sent), downloads the
//! picture when it is a new one, keeps the last week of them in %LOCALAPPDATA%\WinRust\daily and sets it as the wallpaper
//! the Windows way (the desktop follows the change).
//!
//! That is a process of its own because the bar has admin rights and the folder is the user's: a program without them
//! could make it a link to a system folder, and no check by path closes that (it can be swapped after the check). The
//! worker runs with the desktop user's normal token, so it can write only where that user can; it refuses to run as admin.
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};

const EVERY_MS: u64 = 30 * 60 * 1000; // the worker reports nothing back, so being offline is covered by asking again soon
const INFO: &str = "https://www.bing.com/HPImageArchive.aspx?format=js&idx=0&n=1";
const KEEP: usize = 7;
pub(crate) const WORKER: &str = "--daily-wallpaper";
const FORCE: &str = "--set"; // set today's picture even when it is not a new one

static NEXT: AtomicU64 = AtomicU64::new(0);
static FORCED: AtomicBool = AtomicBool::new(false);

/// Called once a second while the option is on: starts the worker when it is time.
pub(crate) fn tick(now_ms: u64) {
    if now_ms < NEXT.load(Relaxed) {
        return;
    }
    NEXT.store(now_ms + EVERY_MS, Relaxed);
    let force = FORCED.swap(false, Relaxed);
    std::thread::spawn(move || {
        let Ok(exe) = std::env::current_exe() else { return };
        winrust_common::launch::executable_args(&exe, if force { &[WORKER, FORCE] } else { &[WORKER] });
    });
}

/// The option was just turned on: looks at once, and sets today's picture even if it is already downloaded.
pub(crate) fn now() {
    FORCED.store(true, Relaxed);
    NEXT.store(0, Relaxed);
}

/// `topbar --daily-wallpaper [--set]`. Only a new picture is set, so a wallpaper the user picked stays until tomorrow's.
pub(crate) fn worker() {
    if unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() } != 0 {
        return;
    }
    let Some(dir) = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join(r"WinRust\daily")) else { return };
    if let Some((file, new)) = fetch(&dir)
        && (new || std::env::args().any(|a| a == FORCE))
    {
        set_wallpaper(&file);
    }
}

/// Today's image in `dir`, and whether it was downloaded just now.
fn fetch(dir: &std::path::Path) -> Option<(PathBuf, bool)> {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
    let (date, url) = image_of_the_day(&get_text(INFO)?)?;
    std::fs::create_dir_all(dir).ok()?;
    let file = dir.join(format!("bing-{date}.jpg"));
    if file.exists() {
        return Some((file, false));
    }
    let bytes = get_bytes(&url)?;
    if !is_jpeg(&bytes) {
        return None;
    }
    let part = file.with_extension("part");
    std::fs::write(&part, &bytes).ok()?;
    std::fs::rename(&part, &file).ok()?;
    prune(dir);
    Some((file, true))
}

/// The newest image's date ("20261214") and its full-size address, from Bing's answer.
pub(crate) fn image_of_the_day(json: &str) -> Option<(String, String)> {
    use windows::Data::Json::JsonObject;
    let o = JsonObject::Parse(&json.into()).ok()?;
    let img = o.GetNamedArray(&"images".into()).ok()?.GetObjectAt(0).ok()?;
    let date = img.GetNamedString(&"startdate".into()).ok()?.to_string();
    let base = img.GetNamedString(&"urlbase".into()).ok()?.to_string();
    // only Bing's own picture path: the answer chooses the file, not the host
    if !base.starts_with("/th?id=") || !date.chars().all(|c| c.is_ascii_digit()) || date.len() != 8 {
        return None;
    }
    Some((date, format!("https://www.bing.com{base}_UHD.jpg")))
}

fn is_jpeg(b: &[u8]) -> bool {
    b.len() > 10_000 && b.len() < 40 << 20 && b.starts_with(&[0xFF, 0xD8, 0xFF])
}

/// Keeps the newest KEEP images.
fn prune(dir: &std::path::Path) {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("bing-")))
        .collect();
    v.sort(); // bing-YYYYMMDD.jpg: by name is by date
    while v.len() > KEEP {
        let _ = std::fs::remove_file(v.remove(0));
    }
}

/// As Settings sets it: the registry value, and every window (the desktop) is told.
fn set_wallpaper(file: &std::path::Path) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SystemParametersInfoW,
    };
    let mut w: Vec<u16> = file.to_string_lossy().encode_utf16().chain(Some(0)).collect();
    unsafe {
        SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, w.as_mut_ptr() as _, SPIF_UPDATEINIFILE | SPIF_SENDCHANGE)
    };
}

fn client() -> Option<windows::Web::Http::HttpClient> {
    let c = windows::Web::Http::HttpClient::new().ok()?;
    c.DefaultRequestHeaders().ok()?.TryAppendWithoutValidation(&"User-Agent".into(), &"winrust-topbar".into()).ok()?;
    Some(c)
}

fn get_text(url: &str) -> Option<String> {
    use windows::Foundation::Uri;
    let r = client()?.GetAsync(&Uri::CreateUri(&url.into()).ok()?).ok()?.join().ok()?;
    r.IsSuccessStatusCode().ok()?.then_some(())?;
    Some(r.Content().ok()?.ReadAsStringAsync().ok()?.join().ok()?.to_string())
}

fn get_bytes(url: &str) -> Option<Vec<u8>> {
    use windows::{Foundation::Uri, Storage::Streams::DataReader};
    let r = client()?.GetAsync(&Uri::CreateUri(&url.into()).ok()?).ok()?.join().ok()?;
    r.IsSuccessStatusCode().ok()?.then_some(())?;
    let buf = r.Content().ok()?.ReadAsBufferAsync().ok()?.join().ok()?;
    let mut out = vec![0u8; buf.Length().ok()? as usize];
    DataReader::FromBuffer(&buf).ok()?.ReadBytes(&mut out).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bings_answer_gives_the_date_and_the_full_picture() {
        let j = r#"{"images":[{"startdate":"20261214","url":"/th?id=OHR.Foo_PT-BR123_1920x1080.jpg&rf=x","urlbase":"/th?id=OHR.Foo_PT-BR123","copyright":"c"}],"tooltips":{}}"#;
        assert_eq!(
            image_of_the_day(j),
            Some(("20261214".into(), "https://www.bing.com/th?id=OHR.Foo_PT-BR123_UHD.jpg".into()))
        );
        // a picture somewhere else, or a strange date, is not taken
        assert_eq!(image_of_the_day(r#"{"images":[{"startdate":"20261214","urlbase":"//evil.example/x"}]}"#), None);
        assert_eq!(image_of_the_day(r#"{"images":[{"startdate":"../../x","urlbase":"/th?id=OHR.Foo"}]}"#), None);
        assert_eq!(image_of_the_day(r#"{"images":[]}"#), None);
    }

    #[test]
    fn only_a_jpeg_is_saved() {
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE0];
        j.resize(20_000, 0);
        assert!(is_jpeg(&j));
        assert!(!is_jpeg(b"<html>error</html>"));
    }

    #[test]
    #[ignore] // downloads today's picture into a temporary folder; the wallpaper is not touched
    fn downloads_todays_picture_once() {
        let dir = std::env::temp_dir().join(format!("daily-test-{}", std::process::id()));
        let first = fetch(&dir);
        let again = fetch(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(first.is_some_and(|f| f.1));
        assert!(again.is_some_and(|f| !f.1));
    }
}
