//! The line to cine.exe (plugins/cine): what the catalogue asks and is told, and the posters made ready to be drawn.
//! Everything slow happens on threads of its own; the window hears of it through `EVENT` and fetches it with `news`.
use crate::gui::{HWND, WM_APP, w};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, mpsc},
};
use windows::{
    Win32::{
        Graphics::Imaging::*,
        System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
    },
    core::{Interface, PCWSTR, Result},
};
use windows_sys::Win32::{System::Threading::CREATE_NO_WINDOW, UI::WindowsAndMessaging::PostMessageW};

pub const EVENT: u32 = WM_APP + 1;

/// How a picture is cut to size.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Cut {
    /// Fills it, with corners of this radius.
    Card(i32, i32, i32),
    /// Behind a page, at its right: faint, and gone at its left and lower edge.
    Back(i32, i32),
}
pub type Key = (String, Cut);

/// Premultiplied BGRA.
pub struct Pixels {
    pub size: (i32, i32),
    pub px: Vec<u8>,
    /// Nothing shows through it, its corners aside.
    pub opaque: bool,
}

pub enum News {
    Answer(u64, std::result::Result<Value, String>),
    /// What there is of an answer that is still coming.
    Part(u64, Value),
    /// The addons are others than they were.
    Shelf,
    /// Somebody has come further in what they watch.
    Own,
    Film(Value),
    /// The downloads, as they are now.
    Down(Value),
    Picture(Key, Option<Pixels>),
    /// cine.exe is not there any more.
    Gone,
}

type Inbox = Arc<Mutex<Vec<News>>>;

pub struct Link {
    ask: mpsc::Sender<String>,
    news: Inbox,
    pictures: Arc<Mutex<HashMap<u64, Key>>>,
    n: u64,
}

impl Link {
    pub fn new(h: HWND) -> std::io::Result<Link> {
        let me = std::env::current_exe()?;
        let core = std::env::var_os("CINE_CORE").map_or_else(|| me.with_file_name("cine.exe"), PathBuf::from);
        let mut c = Command::new(core)
            .arg("conversar")
            .env("CINE_PLAYER", &me)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        let gone = || std::io::Error::other("no pipe");
        let (mut to, from) = (c.stdin.take().ok_or_else(gone)?, c.stdout.take().ok_or_else(gone)?);
        let (ask, asked) = mpsc::channel::<String>();
        // cine.exe ends when its input does: with this window
        std::thread::spawn(move || {
            for l in asked {
                if to.write_all(l.as_bytes()).and_then(|()| to.flush()).is_err() {
                    break;
                }
            }
        });
        let (news, pictures) = (Inbox::default(), Arc::<Mutex<HashMap<u64, Key>>>::default());
        let (cut, cuts) = mpsc::channel::<(Key, PathBuf)>();
        let cuts = Arc::new(Mutex::new(cuts));
        let window = h as isize;
        let tell = move |news: &Inbox, n: News| {
            news.lock().unwrap().push(n);
            unsafe { PostMessageW(window as HWND, EVENT, 0, 0) };
        };
        for _ in 0..3 {
            let (cuts, news) = (cuts.clone(), news.clone());
            std::thread::spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                loop {
                    let Ok((key, file)) = cuts.lock().unwrap().recv() else { return };
                    let p = pixels(&file, key.1).ok();
                    tell(&news, News::Picture(key, p));
                }
            });
        }
        let (told, wanted) = (news.clone(), pictures.clone());
        std::thread::spawn(move || {
            for l in BufReader::new(from).lines().map_while(std::result::Result::ok) {
                let Ok(mut v) = serde_json::from_str::<Value>(&l) else { continue };
                let Some(n) = v["n"].as_u64() else {
                    let n = match () {
                        _ if v["film"].is_object() => News::Film(v["film"].take()),
                        _ if v["shelf"] == true => News::Shelf,
                        _ if v["own"] == true => News::Own,
                        _ => News::Down(v["down"].take()),
                    };
                    tell(&told, n);
                    continue;
                };
                if !v["part"].is_null() {
                    tell(&told, News::Part(n, v["part"].take()));
                    continue;
                }
                let picture = wanted.lock().unwrap().remove(&n);
                match (picture, v["ok"].as_str(), v["error"].as_str()) {
                    (Some(key), Some(file), _) => drop(cut.send((key, file.into()))),
                    (Some(key), ..) => tell(&told, News::Picture(key, None)),
                    (None, _, Some(e)) => tell(&told, News::Answer(n, Err(e.into()))),
                    (None, ..) => tell(&told, News::Answer(n, Ok(v["ok"].take()))),
                }
            }
            let _ = c.wait();
            tell(&told, News::Gone);
        });
        Ok(Link { ask, news, pictures, n: 0 })
    }

    /// Asks; the answer comes with the number returned.
    pub fn ask(&mut self, mut v: Value) -> u64 {
        self.n += 1;
        v["n"] = self.n.into();
        let _ = self.ask.send(format!("{v}\n"));
        self.n
    }

    pub fn picture(&mut self, key: Key) {
        // known before the answer can come
        self.pictures.lock().unwrap().insert(self.n + 1, key.clone());
        self.ask(json!({ "do": "picture", "address": key.0 }));
    }

    pub fn news(&self) -> Vec<News> {
        std::mem::take(&mut *self.news.lock().unwrap())
    }
}

/// How large a picture of `own` becomes so that it fills `to`, and where the part that shows starts.
fn cover(own: (u32, u32), to: (u32, u32)) -> ((u32, u32), (u32, u32)) {
    let k = (to.0 as f64 / own.0 as f64).max(to.1 as f64 / own.1 as f64);
    let size = ((own.0 as f64 * k).round() as u32, (own.1 as f64 * k).round() as u32);
    let size = (size.0.max(to.0), size.1.max(to.1));
    (size, ((size.0 - to.0) / 2, (size.1 - to.1) / 2))
}

fn pixels(file: &Path, cut: Cut) -> Result<Pixels> {
    let (cx, cy) = match cut {
        Cut::Card(x, y, _) | Cut::Back(x, y) => (x.max(1) as u32, y.max(1) as u32),
    };
    let mut px = vec![0; (cx * cy * 4) as usize];
    unsafe {
        let make: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let name = w(&file.display().to_string());
        let d = make.CreateDecoderFromFilename(
            PCWSTR(name.as_ptr()),
            None,
            windows::Win32::Foundation::GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = d.GetFrame(0)?;
        let mut own = (0, 0);
        frame.GetSize(&mut own.0, &mut own.1)?;
        // a thin strip would become huge when it fills the card
        let ((sx, sy), (x, y)) = cover((own.0.max(1), own.1.max(1)), (cx, cy));
        if own.0 as u64 * own.1 as u64 > 30_000_000 || sx.max(sy) > 10_000 {
            return Err(windows::core::Error::empty());
        }
        // the whole picture is only read once: the parts asked for would decode it again and again
        let whole = make.CreateBitmapFromSource(&frame, WICBitmapCacheOnLoad)?;
        let small = make.CreateBitmapScaler()?;
        small.Initialize(&whole, sx, sy, WICBitmapInterpolationModeFant)?;
        let bgra = make.CreateFormatConverter()?;
        bgra.Initialize(
            &small.cast::<IWICBitmapSource>()?,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let part = WICRect { X: x as i32, Y: y as i32, Width: cx as i32, Height: cy as i32 };
        bgra.CopyPixels(&part, cx * 4, &mut px)?;
    }
    let opaque = px.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
    let (w, h) = (cx as i32, cy as i32);
    for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let k = strength(cut, i as i32 % w, i as i32 / w);
        if k < 1.0 {
            p.iter_mut().for_each(|c| *c = (*c as f32 * k).round() as u8);
        }
    }
    Ok(Pixels { size: (w, h), px, opaque })
}

/// How much of the picture is there at this place.
fn strength(cut: Cut, x: i32, y: i32) -> f32 {
    match cut {
        Cut::Card(_, _, 0) => 1.0,
        Cut::Card(w, h, r) => {
            let far = |v: i32, len: i32| (r as f32 - (v.min(len - 1 - v) as f32 + 0.5)).max(0.0);
            (r as f32 + 0.5 - far(x, w).hypot(far(y, h))).clamp(0.0, 1.0)
        }
        Cut::Back(w, h) => {
            let (t, side) = (y as f32 / h as f32, x as f32 / w as f32);
            0.4 * (side / 0.5).min(1.0) * (t / 0.12).min(1.0) * (1.0 - t).powf(0.8)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_fills_its_card() {
        assert_eq!(cover((300, 450), (150, 225)), ((150, 225), (0, 0)));
        assert_eq!(cover((400, 225), (150, 225)), ((400, 225), (125, 0)));
        let ((w, h), (x, y)) = cover((101, 7), (150, 225));
        assert!(w >= x + 150 && h >= y + 225);
    }

    #[test]
    fn corners_are_round_and_the_back_fades() {
        let c = Cut::Card(100, 150, 10);
        assert_eq!((strength(c, 0, 0), strength(c, 99, 149)), (0.0, 0.0));
        assert_eq!((strength(c, 50, 0), strength(c, 0, 75), strength(c, 10, 10)), (1.0, 1.0, 1.0));
        assert_eq!(strength(Cut::Card(10, 10, 0), 0, 0), 1.0);
        let b = Cut::Back(10, 100);
        assert!(strength(b, 5, 20) > strength(b, 5, 60) && strength(b, 5, 99) < 0.02 && strength(b, 0, 20) == 0.0);
    }
}
