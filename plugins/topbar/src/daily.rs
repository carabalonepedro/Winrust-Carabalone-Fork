//! topbar: a new wallpaper every day, Bing's image of the day, as Windows Spotlight does on the desktop. Spotlight's
//! desktop background is run by Explorer, so it stops when WinRust is the shell. The bar asks Bing every few hours (one
//! small JSON request, nothing about the user is sent), downloads the picture when it is a new one, keeps the last week of
//! them in %LOCALAPPDATA%\WinRust\daily and sets it as the wallpaper the Windows way (the desktop follows the change).
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};

const EVERY_MS: u64 = 3 * 60 * 60 * 1000;
const RETRY_MS: u64 = 10 * 60 * 1000; // offline, or Bing did not answer
const INFO: &str = "https://www.bing.com/HPImageArchive.aspx?format=js&idx=0&n=1";
const KEEP: usize = 7;

static NEXT: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicBool = AtomicBool::new(false);

/// Called once a second while the option is on: looks again when it is time.
pub(crate) fn tick(now_ms: u64) {
    if now_ms < NEXT.load(Relaxed) || BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        let ok = update().is_some();
        NEXT.store(now_ms + if ok { EVERY_MS } else { RETRY_MS }, Relaxed);
        BUSY.store(false, Relaxed);
    });
}

/// Turning the option on looks at once.
pub(crate) fn now() {
    NEXT.store(0, Relaxed);
}

fn dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"WinRust\daily"))
}

/// Today's image: downloaded when it is new, then set. Some once the wallpaper is today's.
fn update() -> Option<()> {
    unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
    let (date, url) = image_of_the_day(&get_text(INFO)?)?;
    let dir = dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    // The bar runs with admin rights and this folder is the user's: a program without them could turn it (or WinRust\)
    // into a link to a system folder and have the bar write there. A folder that is a link is refused.
    if is_link(dir.parent()?) || is_link(&dir) {
        return None;
    }
    let file = dir.join(format!("bing-{date}.jpg"));
    if !file.exists() {
        let bytes = get_bytes(&url)?;
        if !is_jpeg(&bytes) {
            return None;
        }
        // a fresh name, created new: an existing file or link of that name is never written through
        let part = dir.join(format!("{}-{date}.part", std::process::id()));
        let _ = std::fs::remove_file(&part);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&part).ok()?;
        std::io::Write::write_all(&mut f, &bytes).ok()?;
        drop(f);
        if is_link(&dir) {
            let _ = std::fs::remove_file(&part);
            return None;
        }
        std::fs::rename(&part, &file).ok()?; // a link already named like the file is replaced, not followed
        prune(&dir);
    }
    if current() != Some(file.clone()) {
        set_wallpaper(&file);
    }
    Some(())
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

/// A junction or symbolic link (a reparse point), or not there.
fn is_link(p: &std::path::Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(p).map_or(true, |m| m.file_attributes() & 0x400 != 0) // FILE_ATTRIBUTE_REPARSE_POINT
}

fn is_jpeg(b: &[u8]) -> bool {
    b.len() > 10_000 && b.len() < 40 << 20 && b.starts_with(&[0xFF, 0xD8, 0xFF])
}

/// Keeps the newest KEEP images.
fn prune(dir: &std::path::Path) {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("bing-"))).collect();
    v.sort(); // bing-YYYYMMDD.jpg: by name is by date
    while v.len() > KEEP {
        let _ = std::fs::remove_file(v.remove(0));
    }
}

fn current() -> Option<PathBuf> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETDESKWALLPAPER, SystemParametersInfoW};
    let mut buf = [0u16; 520];
    if unsafe { SystemParametersInfoW(SPI_GETDESKWALLPAPER, buf.len() as u32, buf.as_mut_ptr() as _, 0) } == 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

/// As Settings sets it: the registry value, and every window (the desktop) is told.
fn set_wallpaper(file: &std::path::Path) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SystemParametersInfoW};
    let mut w: Vec<u16> = file.to_string_lossy().encode_utf16().chain(Some(0)).collect();
    unsafe { SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, w.as_mut_ptr() as _, SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) };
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
        assert_eq!(image_of_the_day(j), Some(("20261214".into(), "https://www.bing.com/th?id=OHR.Foo_PT-BR123_UHD.jpg".into())));
        // a picture somewhere else, or a strange date, is not taken
        assert_eq!(image_of_the_day(r#"{"images":[{"startdate":"20261214","urlbase":"//evil.example/x"}]}"#), None);
        assert_eq!(image_of_the_day(r#"{"images":[{"startdate":"../../x","urlbase":"/th?id=OHR.Foo"}]}"#), None);
        assert_eq!(image_of_the_day(r#"{"images":[]}"#), None);
    }

    #[test]
    fn a_folder_that_is_a_link_is_refused() {
        let base = std::env::temp_dir().join(format!("daily-link-test-{}", std::process::id()));
        let (real, link) = (base.join("real"), base.join("link"));
        std::fs::create_dir_all(&real).unwrap();
        assert!(!is_link(&real));
        assert!(is_link(&base.join("missing")));
        // a junction needs no admin rights: mklink /J
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&real).output().is_ok_and(|o| o.status.success());
        if made {
            assert!(is_link(&link));
        }
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn only_a_jpeg_is_saved() {
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE0];
        j.resize(20_000, 0);
        assert!(is_jpeg(&j));
        assert!(!is_jpeg(b"<html>error</html>"));
    }

    #[test]
    #[ignore] // downloads today's picture and sets it: run by hand
    fn sets_todays_picture() {
        assert!(update().is_some());
    }
}
