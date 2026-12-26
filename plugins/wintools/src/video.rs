//! Picture and sound of the player. Windows' media engine reads, decodes and keeps the time; a thread of ours takes its
//! frames, enlarges them (NVIDIA's super resolution where the driver has it), makes the ones in between, applies the
//! filters of `Look` and puts subtitles and notes on top. All on the graphics card; the window's thread only sets wishes.
use crate::{
    gui::{WM_APP, w},
    subs::{self, Cue},
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HWND, RECT, S_OK},
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::*,
            Direct3D11::*,
            DirectWrite::*,
            Dxgi::{Common::*, *},
            Imaging::*,
        },
        Media::MediaFoundation::*,
        System::Com::{StructuredStorage::PROPVARIANT, *},
    },
    core::{BOOL, BSTR, GUID, HRESULT, Interface, PCWSTR, PWSTR, Ref, Result, implement},
};
use winrust_common::{motion, style};

/// What the media engine tells: MF_MEDIA_ENGINE_EVENT in wp, in lp the file it is about (`Video::turn`).
pub const EVENT: u32 = WM_APP + 2;
/// More subtitles were found in the file.
pub const TRACKS: usize = 0x2_0003;
pub const LOADED: usize = MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA.0 as usize;
pub const ENDED: usize = MF_MEDIA_ENGINE_EVENT_ENDED.0 as usize;
pub const FAILED: usize = MF_MEDIA_ENGINE_EVENT_ERROR.0 as usize;

/// The graphics device is gone (a new driver, a hung card): this `Video` shows nothing more, another must be made.
pub const LOST: usize = 0x1_0000;
/// The frame asked for is on the disk (lp = 1) or could not be put there (0).
pub const SAVED: usize = 0x1_0001;

/// As many extra frames as the screen can show.
pub const EVERY: u8 = 255;

/// What NVIDIA's super resolution is asked to make. How hard it works at that is set in NVIDIA's own app.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum Vsr {
    #[default]
    Off,
    /// The size the picture is shown at. The driver does nothing when that is less than the film's own.
    Screen,
    /// The film's own size: only cleaned, as DLAA does for games.
    Clean,
    /// Twice the size shown, made smaller afterwards.
    Double,
}
impl Vsr {
    pub const ALL: [Vsr; 4] = [Vsr::Off, Vsr::Screen, Vsr::Clean, Vsr::Double];

    /// The size it makes, for a film of one size shown at another.
    fn size(self, own: (u32, u32), shown: (u32, u32)) -> (u32, u32) {
        match self {
            Vsr::Off | Vsr::Screen => shown,
            Vsr::Clean => own,
            Vsr::Double => {
                // more than 4K costs a lot and shows nothing
                let k = (3840.0 / shown.0 as f32).min(2160.0 / shown.1 as f32).clamp(1.0, 2.0);
                ((shown.0 as f32 * k) as u32, (shown.1 as f32 * k) as u32)
            }
        }
    }
}

/// The filters. 0 leaves the picture alone.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Look {
    pub vsr: Vsr,
    /// Frames shown for each one of the file; 0 or 1 = its own only.
    pub frames: u8,
    /// denoise, sharpness, debanding (0..1), brightness, contrast, saturation, warmth, gamma (-1..1)
    pub tune: [f32; TUNES],
}
pub const TUNES: usize = 8;

/// A panel over the picture, as the window's thread drew it: BGRA, on a plain ground of the colour `ground`.
#[derive(Clone, Default)]
pub struct Pane {
    /// x, y, width and height on the canvas.
    pub at: [i32; 4],
    pub ground: u32,
    pub px: Arc<Vec<u8>>,
    /// Another number for another drawing.
    pub turn: u32,
}
/// In `panes`: the bar at the bottom and the column at the side.
pub const BAR: usize = 0;
pub const SIDE: usize = 1;

#[derive(Clone, Default)]
struct Want {
    look: Look,
    canvas: (i32, i32),
    panes: [Pane; 2],
    /// Which of them are to be seen.
    out: [bool; 2],
    file: u32,
    line: String,
    /// How large the subtitles are, 1 = as usual.
    size: f32,
    note: String,
    note_at: u64,
    note_since: u64,
    hover: Option<(i32, String)>,
    shot: Option<PathBuf>,
    fresh: bool,
    quit: bool,
}

struct Shared {
    want: Mutex<Want>,
    wake: Condvar,
    vsr: AtomicBool,
}
impl Shared {
    fn lock(&self) -> MutexGuard<'_, Want> {
        self.want.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The media engine and the device are free-threaded.
struct Agile<T>(T);
unsafe impl<T> Send for Agile<T> {}
impl<T> Agile<T> {
    fn get(self) -> T {
        self.0
    }
}

#[implement(IMFMediaEngineNotify)]
struct Notify(isize, Arc<AtomicU32>);
impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> Result<()> {
        tell(self.0, event as usize, self.1.load(Relaxed) as isize);
        Ok(())
    }
}

/// The subtitles that lie in the file: Windows tells each when it is its turn, and again after a jump.
#[implement(IMFTimedTextNotify)]
struct Said(Arc<Mutex<Vec<Cue>>>, isize, Arc<AtomicU32>);
impl IMFTimedTextNotify_Impl for Said_Impl {
    fn TrackAdded(&self, _: u32) {
        tell(self.1, TRACKS, self.2.load(Relaxed) as isize);
    }
    fn TrackRemoved(&self, _: u32) {}
    fn TrackSelected(&self, _: u32, _: BOOL) {}
    fn TrackReadyStateChanged(&self, _: u32) {}
    fn Error(&self, _: MF_TIMED_TEXT_ERROR_CODE, _: HRESULT, _: u32) {}
    fn Cue(&self, _: MF_TIMED_TEXT_CUE_EVENT, _: f64, cue: Ref<IMFTimedTextCue>) {
        let Some(c) = cue.as_ref() else { return };
        let ticks = |s: f64| (s * subs::TICKS as f64) as i64;
        let (from, long) = unsafe { (ticks(c.GetStartTime()), ticks(c.GetDuration())) };
        let lines = (0..unsafe { c.GetLineCount() }.min(20)).filter_map(|i| unsafe {
            let p = c.GetLine(i).ok()?.GetText().ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as _));
            s
        });
        let one = (from, from.saturating_add(long), lines.collect::<Vec<_>>().join("\r\n"));
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let at = all.partition_point(|c| c.0 < one.0);
        if !one.2.trim().is_empty() && !all[at..].iter().take_while(|c| c.0 == one.0).any(|c| *c == one) {
            all.insert(at, one);
        }
    }
    fn Reset(&self) {}
}

/// A sound track, or subtitles that lie in the file.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub id: u32,
    pub lang: String,
    pub name: String,
    pub channels: u32,
    pub on: bool,
}

fn tell(owner: isize, what: usize, more: isize) {
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(owner as _, EVENT, what, more) };
}

pub struct Video {
    engine: IMFMediaEngineEx,
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
    opens: Arc<AtomicU32>,
    /// The file the engine has been given, and who may give it one.
    given: Arc<AtomicU32>,
    gate: Arc<Mutex<()>>,
    texts: Option<IMFTimedText>,
    said: Arc<Mutex<Vec<Cue>>>,
    boost: crate::loud::Boost,
}

/// The slow half of a `Video`, which any thread may make.
pub struct Base(Agile<ID3D11Device>);

/// `soft`: without the graphics card, which has failed.
pub fn base(soft: bool) -> Result<Base> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED); // refused on the window's thread, which has its own way
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        std::thread::spawn(|| {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            crate::dolby::register();
        });
        let device = device(soft)?;
        // brings the engine's library in
        let _: Result<IMFMediaEngineClassFactory> =
            CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER);
        Ok(Base(Agile(device)))
    }
}

impl Video {
    /// Draws into `picture`; `EVENT` goes to `owner`.
    pub fn new(picture: isize, owner: isize, base: Base) -> Result<Video> {
        unsafe {
            let device = base.0.get();
            let given = Arc::<AtomicU32>::default();
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.ok_or_else(windows::core::Error::empty)?;
            manager.ResetDevice(&device, token)?;
            let mut a = None;
            MFCreateAttributes(&mut a, 3)?;
            let a = a.ok_or_else(windows::core::Error::empty)?;
            let notify: IMFMediaEngineNotify = Notify(owner, given.clone()).into();
            a.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
            a.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &manager)?;
            a.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
            let make: IMFMediaEngineClassFactory =
                CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
            let engine: IMFMediaEngineEx = make.CreateInstance(0, &a)?.cast()?;
            engine.SetAutoPlay(true)?;
            let boost = crate::loud::Boost::new();
            let _ = engine.InsertAudioEffect(&boost.effect(), true); // the film plays without it too
            let said = Arc::<Mutex<Vec<Cue>>>::default();
            let texts = engine.cast::<IMFGetService>().and_then(|g| g.GetService(&MF_MEDIA_ENGINE_TIMEDTEXT));
            let texts: Option<IMFTimedText> = texts.ok();
            if let Some(t) = &texts {
                let notify: IMFTimedTextNotify = Said(said.clone(), owner, given.clone()).into();
                t.RegisterNotifications(&notify)?;
                t.SetInBandEnabled(true)?;
            }
            let shared = Arc::new(Shared {
                want: Mutex::new(Want { size: 1.0, ..Default::default() }),
                wake: Condvar::new(),
                vsr: AtomicBool::new(false),
            });
            let all = Agile((engine.clone(), device, shared.clone()));
            let thread = std::thread::Builder::new().name("picture".into()).spawn(move || {
                let (engine, device, shared) = all.get();
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                if Screen::run(HWND(picture as _), owner, &engine, device, &shared).is_err() {
                    tell(owner, LOST, 0);
                }
            });
            Ok(Video {
                engine,
                shared,
                thread: thread.ok(),
                opens: Arc::default(),
                given,
                gate: Arc::default(),
                texts,
                said,
                boost,
            })
        }
    }

    /// The number of the file last asked for.
    pub fn turn(&self) -> isize {
        self.opens.load(Relaxed) as isize
    }

    /// The file is opened on a thread of its own: it may be on a slow disk.
    pub fn open(&self, p: &Path) {
        let n = self.opens.fetch_add(1, Relaxed) + 1;
        self.wish(|w| w.file = n);
        self.said().clear();
        let (path, opens) = (w(&p.display().to_string()), self.opens.clone());
        let name = p.display().to_string();
        let web = crate::player::address(p).is_some();
        let engine = Agile(self.engine.clone());
        let (given, gate) = (self.given.clone(), self.gate.clone());
        std::thread::spawn(move || unsafe {
            let (engine, name) = (engine.get(), BSTR::from(name));
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            crate::dolby::register(); // done, or waited for: the engine is about to look for decoders
            // the engine reads an address by itself
            let file = (!web).then(|| {
                MFCreateFile(
                    MF_ACCESSMODE_READ,
                    MF_OPENMODE_FAIL_IF_NOT_EXIST,
                    MF_FILEFLAGS_NONE,
                    PCWSTR(path.as_ptr()),
                )
            });
            // one at a time, or an older file could be given after a newer one
            let _one = gate.lock().unwrap_or_else(|e| e.into_inner());
            if opens.load(Relaxed) != n {
                return; // another was asked for meanwhile
            }
            given.store(n, Relaxed);
            // the empty source answers with the error event the window waits for
            let _ = match file {
                Some(Ok(f)) => engine.SetSourceFromByteStream(&f, &name),
                _ => engine.SetSource(&name),
            };
        });
    }

    fn wish(&self, f: impl FnOnce(&mut Want)) {
        let mut w = self.shared.lock();
        f(&mut w);
        w.fresh = true;
        self.shared.wake.notify_one();
    }

    pub fn play(&self) {
        unsafe {
            let _ = self.engine.Play();
        }
    }
    pub fn pause(&self) {
        unsafe {
            let _ = self.engine.Pause();
        }
    }
    pub fn paused(&self) -> bool {
        unsafe { self.engine.IsPaused().as_bool() || self.engine.IsEnded().as_bool() }
    }
    pub fn ended(&self) -> bool {
        unsafe { self.engine.IsEnded().as_bool() }
    }
    /// Seconds; 0 while nothing is loaded.
    pub fn length(&self) -> f64 {
        Some(unsafe { self.engine.GetDuration() }).filter(|d| d.is_finite() && *d > 0.0).unwrap_or(0.0)
    }
    pub fn position(&self) -> f64 {
        unsafe { self.engine.GetCurrentTime() }.max(0.0)
    }
    pub fn seeking(&self) -> bool {
        unsafe { self.engine.IsSeeking().as_bool() }
    }
    /// `rough` lands on the nearest whole frame of the file, which is much faster.
    pub fn seek(&self, to: f64, rough: bool) {
        let mode = if rough { MF_MEDIA_ENGINE_SEEK_MODE_APPROXIMATE } else { MF_MEDIA_ENGINE_SEEK_MODE_NORMAL };
        unsafe {
            let _ = self.engine.SetCurrentTimeEx(to, mode);
        }
    }
    pub fn step(&self, forward: bool) {
        unsafe {
            let _ = self.engine.FrameStep(forward);
        }
    }
    /// Also for the files that come after this one.
    pub fn rate(&self, r: f64) {
        unsafe {
            let _ = self.engine.SetDefaultPlaybackRate(r);
            let _ = self.engine.SetPlaybackRate(r);
        }
    }
    /// Above 1 the sound is made louder than it is in the file.
    pub fn volume(&self, v: f64, muted: bool) {
        self.boost.set(crate::loud::factor(v));
        unsafe {
            let _ = self.engine.SetVolume(v.clamp(0.0, 1.0));
            let _ = self.engine.SetMuted(muted);
        }
    }
    pub fn has_picture(&self) -> bool {
        unsafe { self.engine.HasVideo().as_bool() }
    }
    fn about(&self, stream: u32, what: &GUID) -> Option<PROPVARIANT> {
        unsafe { self.engine.GetStreamAttribute(stream, what).ok() }
    }

    pub fn sounds(&self) -> Vec<Track> {
        let word = |i, what| {
            let v = self.about(i, what)?;
            BSTR::try_from(&v).ok().map(|s| s.to_string())
        };
        let is_sound = |i: &u32| {
            self.about(*i, &MF_MT_MAJOR_TYPE).is_some_and(|v| unsafe {
                v.Anonymous.Anonymous.vt.0 == 72 /* VT_CLSID */ && *v.Anonymous.Anonymous.Anonymous.puuid == MFMediaType_Audio
            })
        };
        let n = unsafe { self.engine.GetNumberOfStreams() }.unwrap_or(0);
        let one = |i| Track {
            id: i,
            lang: word(i, &MF_SD_LANGUAGE).unwrap_or_default(),
            name: word(i, &MF_SD_STREAM_NAME).unwrap_or_default(),
            channels: self.about(i, &MF_MT_AUDIO_NUM_CHANNELS).and_then(|v| u32::try_from(&v).ok()).unwrap_or(0),
            on: unsafe { self.engine.GetStreamSelection(i) }.is_ok_and(|b| b.as_bool()),
        };
        (0..n.min(64)).filter(is_sound).map(one).collect()
    }

    pub fn pick_sound(&self, id: u32) -> bool {
        let all = self.sounds();
        unsafe {
            all.iter().all(|t| self.engine.SetStreamSelection(t.id, t.id == id).is_ok())
                && self.engine.ApplyStreamSelections().is_ok()
        }
    }

    /// The subtitles in the file.
    pub fn texts(&self) -> Vec<Track> {
        let word = |p: Result<PWSTR>| unsafe {
            let Ok(p) = p else { return String::new() };
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            s
        };
        let Some(all) = self.texts.as_ref().and_then(|t| unsafe { t.GetTracks().ok() }) else { return vec![] };
        let n = unsafe { all.GetLength() }.min(200);
        let track = |i| unsafe {
            let t = all.GetTrack(i).ok().filter(|t| t.IsInBand().as_bool())?;
            Some(Track {
                id: t.GetId(),
                lang: word(t.GetLanguage()),
                name: word(t.GetLabel()),
                channels: 0,
                on: t.IsActive().as_bool(),
            })
        };
        (0..n).filter_map(track).collect()
    }

    /// None: none of them.
    pub fn pick_text(&self, id: Option<u32>) {
        let Some(t) = &self.texts else { return };
        let all = self.texts();
        for one in all.iter().filter(|x| x.on && Some(x.id) != id) {
            let _ = unsafe { t.SelectTrack(one.id, false) };
        }
        // one that is on already does not tell again what it has told
        if !all.iter().any(|x| x.on && Some(x.id) == id) {
            self.said().clear();
        }
        // even then: an earlier wish to switch it off may still be under way
        if let Some(id) = id {
            let _ = unsafe { t.SelectTrack(id, true) };
        }
    }

    fn said(&self) -> MutexGuard<'_, Vec<Cue>> {
        self.said.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What the subtitles in the file say at a moment.
    pub fn said_at(&self, at: i64) -> String {
        subs::line_at(&self.said(), at)
    }

    pub fn look(&self, l: Look) {
        self.wish(|w| w.look = l);
    }
    /// The size of the window; the picture is fitted into it.
    pub fn place(&self, canvas: (i32, i32)) {
        self.wish(|w| w.canvas = canvas);
    }
    pub fn pane(&self, which: usize, p: Pane) {
        self.wish(|w| w.panes[which] = p);
    }
    /// The panels come and go by themselves.
    pub fn show_panes(&self, out: [bool; 2]) {
        if self.shared.lock().out != out {
            self.wish(|w| w.out = out);
        }
    }
    pub fn subtitle_size(&self, size: f32) {
        self.wish(|w| w.size = size);
    }
    pub fn subtitle(&self, line: &str) {
        if self.shared.lock().line != line {
            self.wish(|w| w.line = line.to_string());
        }
    }
    /// A short word over the picture that goes away by itself.
    pub fn note(&self, s: &str) {
        let now = motion::now();
        self.wish(|w| {
            // one that is still up changes its words without coming in again
            if now.saturating_sub(w.note_at) > stays(&w.note) {
                w.note_since = now;
            }
            (w.note, w.note_at) = (s.to_string(), now);
        });
    }
    /// The time under the pointer on the seek bar, `x` on the canvas.
    pub fn hover(&self, at: Option<(i32, String)>) {
        if self.shared.lock().hover != at {
            self.wish(|w| w.hover = at);
        }
    }
    pub fn save_frame(&self, to: PathBuf) {
        self.wish(|w| w.shot = Some(to));
    }
    /// Super resolution is at work on this picture.
    pub fn enhanced(&self) -> bool {
        self.shared.vsr.load(Relaxed)
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        self.wish(|w| w.quit = true);
        self.opens.fetch_add(1, Relaxed);
        if let Some(t) = self.thread.take() {
            // its swap chain may be sending our window a message: those are answered while waiting
            let start = Instant::now();
            while !t.is_finished() && start.elapsed() < Duration::from_secs(2) {
                use windows_sys::Win32::UI::WindowsAndMessaging::{PM_NOREMOVE, PeekMessageW};
                unsafe { PeekMessageW(&mut std::mem::zeroed(), std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        unsafe {
            let _ = self.engine.Shutdown();
        }
    }
}

/// How long a note stays, ms: long enough to be read.
fn stays(note: &str) -> u64 {
    1100.max(note.chars().count() as u64 * 50)
}

fn device(soft: bool) -> Result<ID3D11Device> {
    let make = |kind, flags| unsafe {
        let mut d = None;
        D3D11CreateDevice(
            None,
            kind,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut d),
            None,
            None,
        )?;
        d.ok_or_else(windows::core::Error::empty)
    };
    let hard = if soft {
        Err(windows::core::Error::empty())
    } else {
        make(D3D_DRIVER_TYPE_HARDWARE, D3D11_CREATE_DEVICE_VIDEO_SUPPORT)
            .or_else(|_| make(D3D_DRIVER_TYPE_HARDWARE, Default::default()))
    };
    let d = hard.or_else(|_| make(D3D_DRIVER_TYPE_WARP, Default::default()))?;
    unsafe {
        let _ = d.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true); // shared with the media engine
    }
    Ok(d)
}

/// A pass of video.hlsl, as build.rs left it.
macro_rules! compiled {
    ($name:literal) => {
        include_bytes!(concat!(env!("OUT_DIR"), "/", $name, ".cso")).as_slice()
    };
}

struct Tex {
    tex: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    target: ID3D11RenderTargetView,
    size: (u32, u32),
    mips: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Consts {
    px: [f32; 2],
    t: f32,
    level: f32,
    denoise: f32,
    sharp: f32,
    deband: f32,
    top: f32,
    colour: [f32; 4],
    gamma: f32,
    seed: f32,
    last: f32,
    pad: f32,
}

struct Scaler {
    key: ((u32, u32), (u32, u32), bool),
    list: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
}

/// The motion between two frames, coarse to fine.
#[derive(Default)]
struct Flow {
    steps: Vec<(Tex, Tex)>, // the field and its cleaned copy, the finest last
    rest: Option<Tex>,
}

struct Gpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: [ID3D11PixelShader; 9],
    /// For what is not the whole picture: colours already multiplied by their alpha.
    over: ID3D11BlendState,
    consts: ID3D11Buffer,
    /// Only ever one: next to a second the driver takes the wish for super resolution and does nothing.
    scaler: Option<Scaler>,
    /// What super resolution made, when that is not the size shown.
    middle: Option<Tex>,
    nvidia: bool,
}
const COPY: usize = 0;
const LUMA: usize = 1;
const FLOW: usize = 2;
const MEDIAN: usize = 3;
const REST: usize = 4;
const BETWEEN: usize = 5;
const FINAL: usize = 6;
const FIT: usize = 7;
const GLASS: usize = 8;

const BGRA: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;

impl Gpu {
    fn new(device: ID3D11Device) -> Result<Gpu> {
        unsafe {
            let ctx = device.GetImmediateContext()?;
            let mut v = None;
            device.CreateVertexShader(compiled!("vs"), None, Some(&mut v))?;
            let mut ps = Vec::new();
            for code in [
                compiled!("copy"),
                compiled!("ps_luma"),
                compiled!("ps_flow"),
                compiled!("ps_median"),
                compiled!("ps_rest"),
                compiled!("ps_between"),
                compiled!("ps_final"),
                compiled!("ps_fit"),
                compiled!("ps_glass"),
            ] {
                let mut p = None;
                device.CreatePixelShader(code, None, Some(&mut p))?;
                ps.extend(p);
            }
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Consts>() as u32,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let mut consts = None;
            device.CreateBuffer(&desc, None, Some(&mut consts))?;
            let mut desc = D3D11_BLEND_DESC::default();
            desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut over = None;
            device.CreateBlendState(&desc, Some(&mut over))?;
            let vendor = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?.VendorId;
            let none = windows::core::Error::empty;
            let g = Gpu {
                device,
                ctx,
                vs: v.ok_or_else(none)?,
                ps: ps.try_into().map_err(|_| none())?,
                over: over.ok_or_else(none)?,
                consts: consts.ok_or_else(none)?,
                scaler: None,
                middle: None,
                nvidia: vendor == 0x10DE,
            };
            g.samplers()?;
            Ok(g)
        }
    }

    fn tex(&self, (cx, cy): (u32, u32), format: DXGI_FORMAT, mips: u32) -> Result<Tex> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: cx.max(1),
            Height: cy.max(1),
            MipLevels: mips,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            MiscFlags: if mips > 1 { D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32 } else { 0 },
            ..Default::default()
        };
        let (mut tex, mut view, mut target) = (None, None, None);
        unsafe {
            self.device.CreateTexture2D(&desc, None, Some(&mut tex))?;
            let tex: ID3D11Texture2D = tex.ok_or_else(windows::core::Error::empty)?;
            self.device.CreateShaderResourceView(&tex, None, Some(&mut view))?;
            self.device.CreateRenderTargetView(&tex, None, Some(&mut target))?;
            match (view, target) {
                (Some(view), Some(target)) => Ok(Tex { tex, view, target, size: (cx.max(1), cy.max(1)), mips }),
                _ => Err(windows::core::Error::empty()),
            }
        }
    }

    /// Makes `slot` a texture of this kind if it is not one already.
    fn fit(&self, slot: &mut Option<Tex>, size: (u32, u32), format: DXGI_FORMAT, mips: u32) -> Result<()> {
        if slot.as_ref().is_none_or(|t| t.size != size || t.mips != mips) {
            *slot = Some(self.tex(size, format, mips)?);
        }
        Ok(())
    }

    fn pass(&self, shader: usize, from: [Option<&Tex>; 4], to: &ID3D11RenderTargetView, at: [f32; 4], c: &Consts) {
        unsafe {
            let none = [const { None }; 4];
            self.ctx.PSSetShaderResources(0, Some(&none)); // the last target may be a source now
            self.ctx.OMSetRenderTargets(Some(&[Some(to.clone())]), None);
            let port = D3D11_VIEWPORT {
                TopLeftX: at[0],
                TopLeftY: at[1],
                Width: at[2],
                Height: at[3],
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            self.ctx.RSSetViewports(Some(&[port]));
            self.ctx.UpdateSubresource(&self.consts, 0, None, (c as *const Consts).cast(), 0, 0);
            self.ctx.PSSetConstantBuffers(0, Some(&[Some(self.consts.clone())]));
            self.ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.OMSetBlendState((shader == GLASS).then_some(&self.over), None, u32::MAX);
            self.ctx.PSSetShader(&self.ps[shader], None);
            self.ctx.PSSetShaderResources(0, Some(&from.map(|t| t.map(|t| t.view.clone()))));
            self.ctx.Draw(3, 0);
            self.ctx.PSSetShaderResources(0, Some(&none));
            self.ctx.OMSetRenderTargets(None, None);
        }
    }

    fn fill(&self, shader: usize, from: [Option<&Tex>; 4], to: &Tex, c: &Consts) {
        self.pass(shader, from, &to.target, [0.0, 0.0, to.size.0 as f32, to.size.1 as f32], c);
    }

    /// True if the driver accepted super resolution for it.
    fn scale(&mut self, from: &Tex, to: &Tex, vsr: Vsr) -> bool {
        let size = vsr.size(from.size, to.size);
        // made smaller, the driver leaves it as it is
        let on = vsr != Vsr::Off && self.nvidia && size.0 >= from.size.0 && size.1 >= from.size.1;
        if on && size != to.size {
            let mut middle = self.middle.take();
            let made = self.fit(&mut middle, size, BGRA, size.0.max(size.1).ilog2() + 1).is_ok()
                && middle.as_ref().is_some_and(|m| self.process(from, m, true).unwrap_or(false));
            if let Some(m) = middle.as_ref().filter(|_| made) {
                unsafe { self.ctx.GenerateMips(&m.view) };
                let c = Consts { px: [1.0 / size.0 as f32, 1.0 / size.1 as f32], ..Default::default() };
                self.fill(FIT, [Some(m), None, None, None], to, &c);
            }
            self.middle = middle;
            if made {
                return true;
            }
        }
        match self.process(from, to, on) {
            Ok(on) => on,
            Err(_) => {
                self.fill(COPY, [Some(from), None, None, None], to, &Consts::default());
                false
            }
        }
    }

    fn process(&mut self, from: &Tex, to: &Tex, vsr: bool) -> Result<bool> {
        unsafe {
            let dev: ID3D11VideoDevice = self.device.cast()?;
            let ctx: ID3D11VideoContext = self.ctx.cast()?;
            let key = (from.size, to.size, vsr);
            if self.scaler.as_ref().is_none_or(|s| s.key != key) {
                let rate = DXGI_RATIONAL { Numerator: 60, Denominator: 1 };
                let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                    InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                    InputFrameRate: rate,
                    InputWidth: from.size.0,
                    InputHeight: from.size.1,
                    OutputFrameRate: rate,
                    OutputWidth: to.size.0,
                    OutputHeight: to.size.1,
                    Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                };
                let list = dev.CreateVideoProcessorEnumerator(&desc)?;
                let vp = dev.CreateVideoProcessor(&list, 0)?;
                ctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
                ctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
                self.scaler = None; // before the next one
                self.scaler = Some(Scaler { key, list, vp });
            }
            let Some(Scaler { list, vp, .. }) = &self.scaler else { return Err(windows::core::Error::empty()) };
            let mut on = false;
            if self.nvidia {
                // the driver's own switch, as in Chromium's swap_chain_presenter.cc: version, method, on
                const PPE: GUID = GUID::from_u128(0xd43ce1b3_1f4b_48ac_baee_c3c25375e6f7);
                let ask = [1u32, 2, vsr as u32];
                on = ctx.VideoProcessorSetStreamExtension(vp, 0, &PPE, 12, ask.as_ptr().cast()) >= 0 && vsr;
            }
            let (mut input, mut output) = (None, None);
            let mut d = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC::default();
            d.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
            dev.CreateVideoProcessorInputView(&from.tex, list, &d, Some(&mut input))?;
            let mut d = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC::default();
            d.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
            dev.CreateVideoProcessorOutputView(&to.tex, list, &d, Some(&mut output))?;
            let output = output.ok_or_else(windows::core::Error::empty)?;
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), ..Default::default() };
            stream.pInputSurface = std::mem::ManuallyDrop::new(input);
            let r = ctx.VideoProcessorBlt(vp, &output, 0, std::slice::from_ref(&stream));
            std::mem::ManuallyDrop::drop(&mut stream.pInputSurface);
            r.map(|()| on)
        }
    }

    /// The brightness of a frame, small enough to look for motion in, with its mips.
    fn luma(&self, from: &Tex, slot: &mut Option<Tex>) -> Result<()> {
        let k = (960.0 / from.size.0.max(from.size.1) as f32).min(1.0);
        let size = ((from.size.0 as f32 * k) as u32, (from.size.1 as f32 * k) as u32);
        let size = (size.0.max(1), size.1.max(1));
        self.fit(slot, size, DXGI_FORMAT_R16_FLOAT, size.0.max(size.1).ilog2() + 1)?;
        if let Some(t) = slot {
            self.fill(LUMA, [Some(from), None, None, None], t, &Consts::default());
            unsafe { self.ctx.GenerateMips(&t.view) };
        }
        Ok(())
    }

    fn motion(&self, a: &Tex, b: &Tex, flow: &mut Flow) -> Result<()> {
        let size = |level: u32| ((a.size.0 >> level).max(1), (a.size.1 >> level).max(1));
        let coarsest = (a.size.0.min(a.size.1).max(16) / 8).ilog2().max(1);
        if flow.steps.len() != coarsest as usize || flow.steps.last().is_none_or(|s| s.0.size != size(1)) {
            flow.steps.clear();
            for level in (1..=coarsest).rev() {
                let new = || self.tex(size(level), DXGI_FORMAT_R16G16_FLOAT, 1);
                flow.steps.push((new()?, new()?));
            }
            let s = size(1);
            flow.rest = Some(self.tex(s, DXGI_FORMAT_R16G16B16A16_FLOAT, s.0.max(s.1).ilog2() + 1)?);
        }
        let mut before: Option<&Tex> = None;
        for ((raw, clean), level) in flow.steps.iter().zip((1..=coarsest).rev()) {
            let px = [1.0 / raw.size.0 as f32, 1.0 / raw.size.1 as f32];
            let c = Consts { px, level: level as f32, top: before.is_none() as u8 as f32, ..Default::default() };
            self.fill(FLOW, [Some(a), Some(b), before, None], raw, &c);
            self.fill(MEDIAN, [None, None, Some(raw), None], clean, &c);
            before = Some(clean);
        }
        if let Some(rest) = &flow.rest {
            let c = Consts { px: [1.0 / a.size.0 as f32, 1.0 / a.size.1 as f32], ..Default::default() };
            self.fill(REST, [Some(a), Some(b), before, None], rest, &c);
            unsafe { self.ctx.GenerateMips(&rest.view) };
        }
        Ok(())
    }

    fn between(&self, a: &Tex, b: &Tex, flow: &Flow, t: f32, to: &Tex) {
        let (Some((_, f)), Some(rest)) = (flow.steps.last(), &flow.rest) else { return };
        let px = [1.0 / f.size.0 as f32, 1.0 / f.size.1 as f32];
        let c = Consts { px, t, last: (rest.mips - 1) as f32, ..Default::default() };
        self.fill(BETWEEN, [Some(a), Some(b), Some(f), Some(rest)], to, &c);
    }

    /// The pixels, 4 bytes each (BGRA).
    fn read(&self, t: &Tex) -> Result<Vec<u8>> {
        unsafe {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            t.tex.GetDesc(&mut d);
            d.Usage = D3D11_USAGE_STAGING;
            (d.BindFlags, d.MiscFlags, d.CPUAccessFlags) = (0, 0, D3D11_CPU_ACCESS_READ.0 as u32);
            let mut copy = None;
            self.device.CreateTexture2D(&d, None, Some(&mut copy))?;
            let copy = copy.ok_or_else(windows::core::Error::empty)?;
            self.ctx.CopyResource(&copy, &t.tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let line = t.size.0 as usize * 4;
            let out = (0..t.size.1 as usize)
                .flat_map(|y| {
                    std::slice::from_raw_parts(m.pData.cast::<u8>().add(y * m.RowPitch as usize), line).to_vec()
                })
                .collect();
            self.ctx.Unmap(&copy, 0);
            Ok(out)
        }
    }
}

/// The largest rectangle of this shape in the middle of the canvas.
fn fit(canvas: (i32, i32), shape: (u32, u32)) -> [f32; 4] {
    let (cx, cy) = (canvas.0.max(1) as f32, canvas.1.max(1) as f32);
    let k = (cx / shape.0.max(1) as f32).min(cy / shape.1.max(1) as f32);
    let (x, y) = ((shape.0 as f32 * k).round().max(1.0), (shape.1 as f32 * k).round().max(1.0));
    [((cx - x) / 2.0).round(), ((cy - y) / 2.0).round(), x, y]
}

/// Which moment between two frames is shown when the second came `gone` ago and they are `apart`: 0 = the first,
/// 1 = the second. `frames` for each one of the file.
fn moment(gone: f32, apart: f32, frames: u8) -> f32 {
    let t = (gone / apart).clamp(0.0, 1.0);
    if frames == EVERY || t >= 1.0 { t } else { (t * frames as f32).floor() / frames as f32 }
}

#[derive(Default)]
struct Frame {
    own: Option<Tex>,
    scaled: Option<Tex>,
    luma: Option<Tex>,
    pts: i64,
}

/// A panel on the card, and how much of it is to be seen.
#[derive(Default)]
struct Glass {
    tex: Option<Tex>,
    turn: u32,
    slide: motion::Slide,
    out: f32,
}

/// What stands on the window: the frames, where the picture is, the words over it.
struct Screen {
    gpu: Gpu,
    chain: Option<IDXGISwapChain1>,
    back: Option<ID3D11RenderTargetView>,
    words: Words,
    canvas: (i32, i32),
    frames: [Frame; 2], // the older, the newer
    have: usize,
    shape: (u32, u32),
    file: u32,
    flow: Flow,
    mid: Option<Tex>,
    paired: bool,
    came: Instant,
    apart: f32,
    glass: [Glass; 2],
    /// The lowest line for subtitles: they stand on the bar while it is there.
    low: motion::Slide,
    hover: f32,
}

impl Screen {
    fn new(gpu: Gpu) -> Result<Screen> {
        Ok(Screen {
            gpu,
            chain: None,
            back: None,
            words: Words::new()?,
            canvas: (0, 0),
            frames: Default::default(),
            have: 0,
            shape: (0, 0),
            file: 0,
            flow: Flow::default(),
            mid: None,
            paired: false,
            came: Instant::now(),
            apart: 0.0,
            glass: Default::default(),
            low: motion::Slide::NEW,
            hover: 0.0,
        })
    }

    fn run(h: HWND, owner: isize, engine: &IMFMediaEngineEx, device: ID3D11Device, shared: &Shared) -> Result<()> {
        let mut s = Screen::new(Gpu::new(device)?)?;
        let (mut shown, mut scaled_for) = (-1.0f32, None::<(u32, u32, Vsr)>);
        let (mut asked, mut asked_at) = ((0, 0, Vsr::Off), Instant::now());
        let (mut before, mut moved) = (Instant::now(), false);
        loop {
            let mut want = {
                let mut w = shared.lock();
                let copy = w.clone();
                (w.fresh, w.shot) = (false, None);
                copy
            };
            if want.quit {
                return Ok(());
            }
            let dt = before.elapsed().as_secs_f32() * 1000.0;
            before = Instant::now();
            if want.file != s.file {
                (s.file, s.have, s.paired) = (want.file, 0, false);
            }
            let shape = s.shape;
            let new = s.take(engine)?;
            if new && (s.have == 1 || s.shape != shape) {
                scaled_for = None;
            }
            if want.canvas.0 <= 0 || want.canvas.1 <= 0 || unseen(h) {
                // the frames are taken, nothing is made of them
                (scaled_for, s.paired) = (None, false);
                if let Some(to) = want.shot.take() {
                    s.save(to, owner);
                }
                let w = shared.lock();
                if !w.quit {
                    drop(shared.wake.wait_timeout(w, Duration::from_millis(30)));
                }
                continue;
            }
            motion::BUSY.set(false);
            let rect = fit(want.canvas, s.shape);
            let low = s.shine(&want);
            let mut key = (rect[2] as u32, rect[3] as u32, want.look.vsr);
            if key != asked {
                (asked, asked_at) = (key, Instant::now());
            }
            // while a window's edge is dragged the size changes at every step: the old one is stretched until it rests
            if let Some(old) = scaled_for.filter(|o| o.2 == key.2 && asked_at.elapsed() < Duration::from_millis(100)) {
                key = old;
            }
            let rescale = s.have > 0 && scaled_for != Some(key);
            if new || rescale {
                scaled_for = Some(key);
                let on = s.enlarge(key, new && !rescale)?;
                shared.vsr.store(on, Relaxed);
            }
            let making = want.look.frames > 1;
            if new {
                s.pair(making)?;
            }
            let rate = unsafe { engine.GetPlaybackRate() }.max(0.05) as f32;
            let t = if making && s.paired {
                moment(s.came.elapsed().as_secs_f32() * rate, s.apart, want.look.frames)
            } else {
                1.0
            };
            let now = motion::now();
            let note =
                now.saturating_sub(want.note_at) < stays(&want.note) + motion::OUT as u64 && !want.note.is_empty();
            s.hover =
                motion::step(s.hover, want.hover.is_some() as u8 as f32, dt.min(50.0), motion::TOUCH, motion::RELEASE);
            let moving = motion::BUSY.get() || note || s.hover > 0.0 && s.hover < 1.0;
            // and once more when all has arrived
            if new || rescale || want.fresh || moving || moved || t != shown {
                (shown, moved) = (t, moving);
                if let Some(to) = want.shot.take() {
                    s.save(to, owner);
                }
                s.draw(h, &want, rect, low, t, now)?;
                let start = Instant::now();
                if let Some(c) = &s.chain {
                    let r = unsafe { c.Present(1, DXGI_PRESENT(0)) };
                    r.ok()?;
                    if r.0 == 0x087A_0001
                    /* DXGI_STATUS_OCCLUDED */
                    {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                if start.elapsed() < Duration::from_micros(200) {
                    std::thread::sleep(Duration::from_millis(4)); // hidden: it does not wait for the screen
                }
            } else if s.have == 0 || unsafe { engine.IsPaused().as_bool() } {
                let w = shared.lock();
                if !w.fresh && !w.quit {
                    drop(shared.wake.wait_timeout(w, Duration::from_millis(60)));
                }
            } else {
                let start = Instant::now();
                let ok = unsafe { windows_sys::Win32::Graphics::Dwm::DwmFlush() } == 0;
                if !ok || start.elapsed() < Duration::from_micros(200) {
                    std::thread::sleep(Duration::from_millis(4));
                }
            }
        }
    }

    /// The engine's next frame, if there is one.
    fn take(&mut self, engine: &IMFMediaEngineEx) -> Result<bool> {
        unsafe {
            let mut pts = 0i64;
            // S_FALSE = nothing new, which the wrapper hides
            if (Interface::vtable(engine).base__.OnVideoStreamTick)(Interface::as_raw(engine), &mut pts) != S_OK {
                return Ok(false);
            }
            let (mut cx, mut cy, mut ax, mut ay) = (0, 0, 0, 0);
            // between two files it has none
            if engine.GetNativeVideoSize(Some(&mut cx), Some(&mut cy)).is_err()
                || cx == 0
                || cy == 0
                || engine.GetVideoAspectRatio(Some(&mut ax), Some(&mut ay)).is_err()
                || ax == 0
                || ay == 0
            {
                return Ok(false);
            }
            self.shape = shape((cx, cy), (ax, ay));
            self.frames.swap(0, 1);
            let f = &mut self.frames[1];
            self.gpu.fit(&mut f.own, (cx, cy), BGRA, 1)?;
            let Some(own) = &f.own else { return Ok(false) };
            let r = RECT { left: 0, top: 0, right: cx as i32, bottom: cy as i32 };
            if engine.TransferVideoFrame(&own.tex, None, &r, None).is_err() {
                self.frames.swap(0, 1);
                return Ok(false);
            }
            f.pts = pts;
            self.have = (self.have + 1).min(2);
            self.came = Instant::now();
            Ok(true)
        }
    }

    /// Fits the frames to `size`: the newest, or both after a change.
    fn enlarge(&mut self, (cx, cy, vsr): (u32, u32, Vsr), newest: bool) -> Result<bool> {
        let mut on = false;
        for i in if newest { 1..2 } else { 2 - self.have..2 } {
            let Frame { own, scaled, .. } = &mut self.frames[i];
            self.gpu.fit(scaled, (cx, cy), BGRA, 1)?;
            if let (Some(own), Some(to)) = (own, scaled) {
                on = self.gpu.scale(own, to, vsr);
            }
        }
        Ok(on)
    }

    /// Looks for the motion between the last two frames, if they follow each other.
    fn pair(&mut self, wanted: bool) -> Result<()> {
        self.paired = false;
        if !wanted {
            return Ok(());
        }
        let [a, b] = &mut self.frames;
        self.apart = (b.pts - a.pts) as f32 / 1e7;
        let same = |x: &Option<Tex>, y: &Option<Tex>| matches!((x, y), (Some(x), Some(y)) if x.size == y.size);
        if self.have < 2 || !(0.004..0.2).contains(&self.apart) || !same(&a.own, &b.own) {
            return Ok(());
        }
        // the older one's is there unless the frames have only now been asked for
        for f in [a, b] {
            if let Some(own) = &f.own {
                self.gpu.luma(own, &mut f.luma)?;
            }
        }
        let [a, b] = &self.frames;
        if let (Some(x), Some(y)) = (&a.luma, &b.luma) {
            self.gpu.motion(x, y, &mut self.flow)?;
            self.paired = same(&a.scaled, &b.scaled);
        }
        Ok(())
    }

    /// Moves the panels on their way in or out; returns the lowest line for subtitles.
    fn shine(&mut self, want: &Want) -> f32 {
        if want.canvas != self.canvas {
            self.low = motion::Slide::NEW; // a new window size: simply there
        }
        for (g, &out) in self.glass.iter_mut().zip(&want.out) {
            g.out = g.slide.to(out as u8 as f32, if out { motion::MEDIUM } else { motion::OUT });
        }
        let low = if want.out[BAR] { want.panes[BAR].at[1] } else { want.canvas.1 };
        self.low.to(low as f32, motion::MEDIUM)
    }

    /// The panels over the picture. They rise, or come from the side, by a little.
    fn panes(&mut self, want: &Want, back: &ID3D11RenderTargetView) -> Result<()> {
        let one = crate::gui::px(96) as f32 / 96.0;
        for (i, (g, p)) in self.glass.iter_mut().zip(&want.panes).enumerate() {
            let [x, y, cx, cy] = p.at;
            if g.out <= 0.0 || cx <= 0 || cy <= 0 || p.px.len() != (cx * cy * 4) as usize {
                continue;
            }
            let size = (cx as u32, cy as u32);
            if g.turn != p.turn || g.tex.as_ref().is_none_or(|t| t.size != size) {
                self.gpu.fit(&mut g.tex, size, BGRA, 1)?;
                let Some(tex) = &g.tex else { continue };
                unsafe { self.gpu.ctx.UpdateSubresource(&tex.tex, 0, None, p.px.as_ptr().cast(), size.0 * 4, 0) };
                g.turn = p.turn;
            }
            let away = if motion::enabled() { ((1.0 - g.out) * 14.0 * one).round() } else { 0.0 };
            let above = if i == BAR { (56.0 * one).round() } else { 0.0 };
            let (cx, cy) = (cx as f32, cy as f32 + above);
            let (dx, dy) = if i == BAR { (0.0, away) } else { (away, 0.0) };
            let part = |s: u32| ((p.ground >> s) & 255) as f32 / 255.0;
            let c = Consts {
                px: [1.0 / cx, 1.0 / cy],
                t: g.out,
                level: if i == BAR { 0.0 } else { crate::draw::corner(12) as f32 / 2.0 + 0.01 },
                top: above,
                colour: [part(0), part(8), part(16), if i == BAR { 0.76 } else { 0.7 }],
                ..Default::default()
            };
            let at = [x as f32 + dx, y as f32 - above + dy, cx, cy];
            self.gpu.pass(GLASS, [g.tex.as_ref(), None, None, None], back, at, &c);
        }
        Ok(())
    }

    fn draw(&mut self, h: HWND, want: &Want, rect: [f32; 4], low: f32, t: f32, now: u64) -> Result<()> {
        let (cx, cy) = want.canvas;
        if cx <= 0 || cy <= 0 {
            return Ok(());
        }
        unsafe {
            if self.canvas != want.canvas || self.chain.is_none() {
                self.canvas = want.canvas;
                (self.back, self.words.on) = (None, None);
                self.gpu.ctx.ClearState();
                self.gpu.ctx.Flush();
                match &self.chain {
                    Some(c) => c.ResizeBuffers(0, cx as u32, cy as u32, DXGI_FORMAT_UNKNOWN, Default::default())?,
                    None => self.chain = Some(chain(&self.gpu.device, h, want.canvas)?),
                }
                self.gpu.samplers()?;
            }
            let Some(chain) = &self.chain else { return Ok(()) };
            if self.back.is_none() {
                let tex: ID3D11Texture2D = chain.GetBuffer(0)?;
                self.gpu.device.CreateRenderTargetView(&tex, None, Some(&mut self.back))?;
                self.words.on = self.words.target(&chain.GetBuffer(0)?).ok();
            }
            let Some(back) = self.back.clone() else { return Ok(()) };
            self.gpu.ctx.ClearRenderTargetView(&back, &[0.0, 0.0, 0.0, 1.0]);
            if self.have > 0 {
                let [a, b] = &self.frames;
                let mut from = if t <= 0.0 { &a.scaled } else { &b.scaled };
                if let (true, Some(x), Some(y)) = (t > 0.0 && t < 1.0, &a.scaled, &b.scaled) {
                    self.gpu.fit(&mut self.mid, y.size, BGRA, 1)?;
                    if let Some(mid) = &self.mid {
                        self.gpu.between(x, y, &self.flow, t, mid);
                    }
                    from = &self.mid;
                }
                if let Some(from) = from {
                    self.gpu.pass(
                        FINAL,
                        [Some(from), None, None, None],
                        &back,
                        rect,
                        &filters(&want.look, from.size, now),
                    );
                }
            }
            self.panes(want, &back)?;
            self.words.draw(want, rect, low, now, self.hover)?;
        }
        Ok(())
    }

    fn save(&self, to: PathBuf, owner: isize) {
        let Some((px, size)) =
            self.frames[1].own.as_ref().filter(|_| self.have > 0).and_then(|t| Some((self.gpu.read(t).ok()?, t.size)))
        else {
            return tell(owner, SAVED, 0);
        };
        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let ok = unsafe { png(&to, &px, size) }.is_ok();
            if !ok {
                let _ = std::fs::remove_file(&to); // ours, begun and not finished
            }
            tell(owner, SAVED, ok as isize);
        });
    }
}

/// Minimized, or hidden as with a file that has only sound.
fn unseen(h: HWND) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, IsIconic, IsWindowVisible};
    unsafe { IsWindowVisible(h.0) == 0 || IsIconic(GetAncestor(h.0, GA_ROOT)) != 0 }
}

impl Gpu {
    /// ClearState takes the sampler away with the rest.
    fn samplers(&self) -> Result<()> {
        let desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let mut s = None;
        unsafe {
            self.device.CreateSamplerState(&desc, Some(&mut s))?;
            self.ctx.PSSetSamplers(0, Some(&[s]));
        }
        Ok(())
    }
}

fn filters(l: &Look, size: (u32, u32), now: u64) -> Consts {
    let [denoise, sharp, deband, bright, contrast, sat, warm, gamma] = l.tune;
    Consts {
        px: [1.0 / size.0 as f32, 1.0 / size.1 as f32],
        denoise,
        sharp,
        deband,
        colour: [bright, contrast, sat, warm],
        gamma,
        seed: (now % 997) as f32,
        ..Default::default()
    }
}

/// The size of a picture whose pixels are not square, as it should be seen.
fn shape((cx, cy): (u32, u32), (ax, ay): (u32, u32)) -> (u32, u32) {
    let wide = (cy as u64 * ax as u64 / ay as u64) as u32;
    // the ratio is rounded in some files: a pixel or two is not a different shape
    if wide.abs_diff(cx) * 100 <= cx { (cx, cy) } else { (wide.max(1), cy) }
}

unsafe fn chain(device: &ID3D11Device, h: HWND, (cx, cy): (i32, i32)) -> Result<IDXGISwapChain1> {
    unsafe {
        let factory: IDXGIFactory2 = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: cx as u32,
            Height: cy as u32,
            Format: BGRA,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 3,
            Scaling: DXGI_SCALING_NONE, // the window may be smaller: it cuts the picture off, not squeezes it
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            ..Default::default()
        };
        let c = factory.CreateSwapChainForHwnd(device, h, &desc, None, None)?;
        let _ = factory.MakeWindowAssociation(h, DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_WINDOW_CHANGES);
        let _ = device.cast::<IDXGIDevice1>()?.SetMaximumFrameLatency(1);
        Ok(c)
    }
}

unsafe fn png(to: &Path, px: &[u8], (cx, cy): (u32, u32)) -> Result<()> {
    unsafe {
        let make: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let file = make.CreateStream()?;
        file.InitializeFromFilename(
            PCWSTR(w(&to.display().to_string()).as_ptr()),
            0x4000_0000, /* GENERIC_WRITE */
        )?;
        let enc = make.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        enc.Initialize(&file, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or_else(windows::core::Error::empty)?;
        frame.Initialize(None)?;
        frame.SetSize(cx, cy)?;
        let mut kind = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut kind)?;
        let rgb: Vec<u8> = px.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        frame.WritePixels(cy, cx * 3, &rgb)?;
        frame.Commit()?;
        enc.Commit()
    }
}

/// Text over the picture. Only `on` belongs to the size of the window.
struct Words {
    make: ID2D1Factory,
    write: IDWriteFactory,
    on: Option<(ID2D1RenderTarget, ID2D1SolidColorBrush)>,
    laid: Vec<Laid>,
}

/// A text ready to be drawn: the same one stands there for many frames.
#[derive(Clone)]
struct Laid {
    key: (String, u32, i32, u32),
    text: IDWriteTextLayout,
    size: (f32, f32),
}

impl Words {
    fn new() -> Result<Words> {
        unsafe {
            Ok(Words {
                make: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
                write: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
                on: None,
                laid: Vec::new(),
            })
        }
    }

    fn target(&self, on: &IDXGISurface) -> Result<(ID2D1RenderTarget, ID2D1SolidColorBrush)> {
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_UNKNOWN, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let target = self.make.CreateDxgiSurfaceRenderTarget(on, &props)?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let ink = target.CreateSolidColorBrush(&rgba(0, 1.0), None)?;
            Ok((target, ink))
        }
    }

    unsafe fn lay(&mut self, s: &str, size: f32, weight: i32, wide: f32) -> Result<(IDWriteTextLayout, f32, f32)> {
        let key = (s.to_string(), size.to_bits(), weight, wide.to_bits());
        if let Some(l) = self.laid.iter().find(|l| l.key == key) {
            return Ok((l.text.clone(), l.size.0, l.size.1));
        }
        unsafe {
            let face = w(style::ui_face());
            let f = self.write.CreateTextFormat(
                PCWSTR(face.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT(weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                windows::core::w!(""),
            )?;
            f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let s: Vec<u16> = s.encode_utf16().collect();
            let l = self.write.CreateTextLayout(&s, &f, wide, 10_000.0)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m)?;
            if self.laid.len() >= 4 {
                self.laid.remove(0);
            }
            self.laid.push(Laid { key, text: l.clone(), size: (m.width, m.height) });
            Ok((l, m.width, m.height))
        }
    }

    /// Words on a dark ground, their middle at `x`, the ground's top at `y`.
    unsafe fn pill(&mut self, s: &str, size: f32, x: f32, y: f32, alpha: f32, room: f32) -> Result<()> {
        unsafe {
            let (l, cx, cy) = self.lay(s, size, 600, room)?;
            let Some((target, ink)) = &self.on else { return Ok(()) };
            let (px, py) = (size * 0.85, size * 0.45);
            let half = cx / 2.0 + px;
            let x = within(x, half, room);
            let r = D2D_RECT_F { left: x - half, top: y, right: x + half, bottom: y + cy + py * 2.0 };
            let round = if style::style().square() { 0.0 } else { size * 0.5 };
            ink.SetColor(&rgba(0x14_1414, 0.78 * alpha));
            target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: round, radiusY: round }, ink);
            ink.SetColor(&rgba(0xFF_FFFF, alpha));
            target.DrawTextLayout(at(x - room / 2.0, y + py), &l, ink, D2D1_DRAW_TEXT_OPTIONS_NONE);
            Ok(())
        }
    }

    unsafe fn draw(&mut self, want: &Want, rect: [f32; 4], low: f32, now: u64, hover: f32) -> Result<()> {
        // the words keep clear of the column
        let wide = if want.out[SIDE] { want.panes[SIDE].at[0] } else { want.canvas.0 }.max(1) as f32;
        let one = crate::gui::px(96) as f32 / 96.0;
        let Some((target, ink)) = self.on.clone() else { return Ok(()) };
        unsafe {
            target.BeginDraw();
            if !want.line.is_empty() {
                let size = (rect[3] / 19.0).clamp(17.0 * one, 60.0 * one) * want.size.clamp(0.5, 2.0);
                let (l, _, cy) = self.lay(&want.line, size, 600, wide * 0.9)?;
                let low = (rect[1] + rect[3]).min(low) - size * 0.7;
                let (x, y, edge) = (wide * 0.05, low - cy, size / 14.0);
                ink.SetColor(&rgba(0, 0.9));
                for (dx, dy) in [
                    (-1.0, 0.0),
                    (1.0, 0.0),
                    (0.0, -1.0),
                    (0.0, 1.0),
                    (-0.7, -0.7),
                    (0.7, -0.7),
                    (-0.7, 0.7),
                    (0.7, 0.7),
                    (0.6, 1.6),
                ] {
                    target.DrawTextLayout(at(x + dx * edge, y + dy * edge), &l, &ink, D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
                ink.SetColor(&rgba(0xFF_FFFF, 1.0));
                target.DrawTextLayout(at(x, y), &l, &ink, D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
            if !want.note.is_empty() {
                let come = motion::enter(motion::progress(want.note_since, 0.0, motion::QUICK));
                let gone = now.saturating_sub(want.note_at) as f32 - stays(&want.note) as f32;
                let go = motion::leave((gone / motion::OUT).clamp(0.0, 1.0));
                let up = if motion::enabled() { (1.0 - come + go) * 10.0 * one } else { 0.0 };
                if go < 1.0 {
                    self.pill(&want.note, 17.0 * one, wide / 2.0, 22.0 * one - up, come * (1.0 - go), wide)?;
                }
            }
            if let (Some((x, s)), true) = (&want.hover, hover > 0.0) {
                let y = want.panes[BAR].at[1] as f32 - 34.0 * one - 4.0 * one * motion::blade(hover);
                self.pill(s, 13.0 * one, *x as f32, y, hover, want.canvas.0 as f32)?;
            }
            target.EndDraw(None, None)
        }
    }
}

/// `x` moved so that what reaches `half` to both sides stays in the room, 4 from its edges.
fn within(x: f32, half: f32, room: f32) -> f32 {
    if room >= half * 2.0 + 8.0 { x.clamp(half + 4.0, room - half - 4.0) } else { room / 2.0 }
}

fn at(x: f32, y: f32) -> windows_numerics::Vector2 {
    windows_numerics::Vector2 { X: x, Y: y }
}
fn rgba(c: u32, a: f32) -> D2D1_COLOR_F {
    let f = |s: u32| ((c >> s) & 255) as f32 / 255.0;
    D2D1_COLOR_F { r: f(16), g: f(8), b: f(0), a }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upload(g: &Gpu, size: (u32, u32), f: impl Fn(i32, i32) -> [u8; 3]) -> Tex {
        let t = g.tex(size, BGRA, 1).unwrap();
        let px: Vec<u8> = (0..size.1 as i32)
            .flat_map(|y| (0..size.0 as i32).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let c = f(x, y);
                [c[0], c[1], c[2], 255]
            })
            .collect();
        unsafe { g.ctx.UpdateSubresource(&t.tex, 0, None, px.as_ptr().cast(), size.0 * 4, 0) };
        t
    }

    fn far(a: &[u8], b: &[u8]) -> f64 {
        a.iter().zip(b).map(|(x, y)| x.abs_diff(*y) as f64).sum::<f64>() / a.len() as f64
    }

    /// A textured block going right over a quiet ground.
    fn scene(x0: i32) -> impl Fn(i32, i32) -> [u8; 3] {
        move |x, y| {
            if (x0..x0 + 120).contains(&x) && (100..220).contains(&y) {
                let (u, v) = (x - x0, y - 100);
                [(u * 2) as u8, 200 - v as u8, if (u / 12 + v / 12) % 2 == 0 { 230 } else { 90 }]
            } else {
                [40 + (x / 16 % 3) as u8 * 6, 40, 44 + (y / 16 % 4) as u8 * 5]
            }
        }
    }

    #[test]
    fn a_frame_in_between_shows_the_block_half_way() {
        let mut g = Gpu::new(device(false).unwrap()).unwrap();
        let size = (640, 360);
        let (a, b, truth) = (upload(&g, size, scene(200)), upload(&g, size, scene(248)), upload(&g, size, scene(224)));
        let (mut la, mut lb, mut flow) = (None, None, Flow::default());
        g.luma(&a, &mut la).unwrap();
        g.luma(&b, &mut lb).unwrap();
        g.motion(la.as_ref().unwrap(), lb.as_ref().unwrap(), &mut flow).unwrap();
        let mid = g.tex(size, BGRA, 1).unwrap();
        g.between(&a, &b, &flow, 0.5, &mid);
        let (made, truth) = (g.read(&mid).unwrap(), g.read(&truth).unwrap());
        let (ours, still) = (far(&made, &truth), far(&g.read(&a).unwrap(), &truth));
        println!("made {ours:.2}, repeated {still:.2}");
        assert!(ours * 4.0 < still, "{ours} against {still}");
        // another scene: one of the two frames, not a mixture
        let c = upload(&g, size, |x, y| [(x * 7 % 251) as u8, (y * 5 % 241) as u8, 250]);
        let mut lc = None;
        g.luma(&c, &mut lc).unwrap();
        g.motion(la.as_ref().unwrap(), lc.as_ref().unwrap(), &mut flow).unwrap();
        g.between(&a, &c, &flow, 0.25, &mid);
        assert!(far(&g.read(&mid).unwrap(), &g.read(&a).unwrap()) < 0.5);
        let _ = g.scale(&a, &mid, Vsr::Off);
    }

    /// A film that moves by `x0` between black bars, under words and a mark that lie in the picture and stand still.
    fn film(x0: i32) -> impl Fn(i32, i32) -> [u8; 3] {
        move |x, y| {
            if !(90..630).contains(&y) {
                return [0; 3];
            }
            // strokes of letters, white with a black edge
            let words = |x: i32, y: i32| {
                let (u, v) = (x - 400, y - 560);
                (0..480).contains(&u) && (0..36).contains(&v) && (u % 24 < 5 || (u % 24 < 16 && (v % 16 < 5)))
            };
            if words(x, y) || ((1100..1160).contains(&x) && (130..160).contains(&y) && (x / 6 + y / 6) % 3 > 0) {
                return [240; 3];
            }
            if (-2..=2).any(|d| words(x + d, y) || words(x, y + d)) {
                return [8; 3];
            }
            let (u, v) = ((x - x0) as f32, y as f32);
            let a = (u * 0.043).sin() * (v * 0.031).cos() + (u * 0.017 + v * 0.023).sin() + (u * 0.11 - v * 0.07).sin();
            [(120.0 + 30.0 * a) as u8, (110.0 + 25.0 * a) as u8, (100.0 + 35.0 * (u * 0.029).cos()) as u8]
        }
    }

    #[test]
    fn what_stands_still_in_a_moving_film_stays() {
        let g = Gpu::new(device(false).unwrap()).unwrap();
        let size = (1280, 720);
        for by in [6, 16, 40] {
            let (a, b, truth) = (upload(&g, size, film(0)), upload(&g, size, film(by)), upload(&g, size, film(by / 2)));
            let (mut la, mut lb, mut flow) = (None, None, Flow::default());
            g.luma(&a, &mut la).unwrap();
            g.luma(&b, &mut lb).unwrap();
            g.motion(la.as_ref().unwrap(), lb.as_ref().unwrap(), &mut flow).unwrap();
            let mid = g.tex(size, BGRA, 1).unwrap();
            g.between(&a, &b, &flow, 0.5, &mid);
            let (made, truth, old) = (g.read(&mid).unwrap(), g.read(&truth).unwrap(), g.read(&a).unwrap());
            let part = |p: &[u8], [x0, y0, x1, y1]: [usize; 4]| -> Vec<u8> {
                (y0..y1).flat_map(|y| p[(y * 1280 + x0) * 4..(y * 1280 + x1) * 4].to_vec()).collect()
            };
            for (name, at) in [
                ("bar", [0, 70, 1280, 90]),
                ("words", [396, 556, 884, 600]),
                ("mark", [1100, 130, 1160, 160]),
                ("film", [100, 200, 1000, 500]),
            ] {
                let (m, t, o) = (part(&made, at), part(&truth, at), part(&old, at));
                let (made, old) = (far(&m, &t), far(&o, &t));
                println!("{by} {name}: made {made:.2}, repeated {old:.2}");
                assert!(made <= old * 0.8, "{by} {name}");
            }
        }
    }

    /// The opposite of a mark on a moving film: a small ball over a drawn ground that stands still.
    #[test]
    fn a_small_thing_that_flies_past_is_not_lost() {
        let g = Gpu::new(device(false).unwrap()).unwrap();
        let ball = |x0: i32| {
            move |x: i32, y: i32| {
                if (x - x0).pow(2) + (y - 300).pow(2) < 14 * 14 {
                    return [30, 60, 250];
                }
                if (x / 9 + y / 7) % 4 == 0 { [170; 3] } else { [70 + (x % 40) as u8, 80, 90] }
            }
        };
        let size = (1280, 720);
        let (a, b, truth) = (upload(&g, size, ball(600)), upload(&g, size, ball(624)), upload(&g, size, ball(612)));
        let (mut la, mut lb, mut flow) = (None, None, Flow::default());
        g.luma(&a, &mut la).unwrap();
        g.luma(&b, &mut lb).unwrap();
        g.motion(la.as_ref().unwrap(), lb.as_ref().unwrap(), &mut flow).unwrap();
        let mid = g.tex(size, BGRA, 1).unwrap();
        g.between(&a, &b, &flow, 0.5, &mid);
        let near = |t: &Tex| -> Vec<u8> {
            let p = g.read(t).unwrap();
            (280..320).flat_map(|y| p[(y * 1280 + 580) * 4..(y * 1280 + 645) * 4].to_vec()).collect()
        };
        let (made, still) = (far(&near(&mid), &near(&truth)), far(&near(&a), &near(&truth)));
        println!("ball: made {made:.2}, repeated {still:.2}");
        assert!(made < still * 0.8);
    }

    #[test]
    fn untouched_filters_leave_the_picture_alone() {
        let g = Gpu::new(device(false).unwrap()).unwrap();
        let a = upload(&g, (320, 180), scene(100));
        let out = g.tex(a.size, BGRA, 1).unwrap();
        let run = |l: Look| {
            g.fill(FINAL, [Some(&a), None, None, None], &out, &filters(&l, a.size, 5));
            g.read(&out).unwrap()
        };
        let plain = g.read(&a).unwrap();
        assert!(far(&run(Look::default()), &plain) < 0.3);
        for i in 0..TUNES {
            let mut l = Look::default();
            l.tune[i] = 1.0;
            let d = far(&run(l), &plain);
            println!("{i}: {d:.2}");
            assert!(d > 0.02, "filter {i} does nothing");
        }
    }

    /// Needs an NVIDIA card: does the driver's super resolution take our frames?
    #[test]
    #[ignore = "needs an NVIDIA RTX card"]
    fn super_resolution_changes_the_picture() {
        let mut g = Gpu::new(device(false).unwrap()).unwrap();
        let a = upload(&g, (640, 360), scene(200));
        let (x, y) = (g.tex((1920, 1080), BGRA, 1).unwrap(), g.tex((1920, 1080), BGRA, 1).unwrap());
        g.process(&a, &x, false).unwrap();
        g.process(&a, &y, true).unwrap();
        let d = far(&g.read(&x).unwrap(), &g.read(&y).unwrap());
        println!("difference {d:.3}, nvidia {}", g.nvidia);
        assert!(d > 0.05);
        // the last step alone keeps the picture, larger or smaller
        for size in [(1280, 720), (320, 180)] {
            let (to, plain) = (g.tex(size, BGRA, 1).unwrap(), g.tex(size, BGRA, 1).unwrap());
            g.process(&a, &plain, false).unwrap();
            let c = Consts { px: [1.0 / 640.0, 1.0 / 360.0], ..Default::default() };
            g.fill(FIT, [Some(&a), None, None, None], &to, &c);
            let d = far(&g.read(&to).unwrap(), &g.read(&plain).unwrap());
            println!("fitted to {size:?} and by the driver: {d:.3}");
            assert!(d < 3.0);
        }
        // each of the choices gives another picture, and one of a smaller window none
        let mut shot = |size, vsr| {
            let to = g.tex(size, BGRA, 1).unwrap();
            let mut on = false;
            for _ in 0..8 {
                on = g.scale(&a, &to, vsr); // it takes some frames to get going
                unsafe { g.ctx.Flush() };
                std::thread::sleep(Duration::from_millis(15));
            }
            (on, g.read(&to).unwrap())
        };
        let all = Vsr::ALL.map(|v| shot((1280, 720), v));
        assert_eq!(all.each_ref().map(|x| x.0), [false, true, true, true]);
        for i in 0..4 {
            for j in 0..i {
                let d = far(&all[i].1, &all[j].1);
                println!("{:?} and {:?}: {d:.3}", Vsr::ALL[i], Vsr::ALL[j]);
                assert!(d > 0.05);
            }
        }
        let small = Vsr::ALL.map(|v| shot((480, 270), v).0);
        assert_eq!(small, [false, false, true, true]);
    }

    #[test]
    fn super_resolution_makes_the_size_asked_for() {
        let all = |own, shown| Vsr::ALL.map(|v| v.size(own, shown));
        assert_eq!(all((1280, 720), (960, 540)), [(960, 540), (960, 540), (1280, 720), (1920, 1080)]);
        assert_eq!(all((1920, 800), (2560, 1080))[3], (3840, 1620));
        assert_eq!(all((640, 480), (4096, 3072))[3], (4096, 3072));
    }

    #[test]
    fn frames_in_between_come_in_even_steps() {
        assert_eq!([0.0, 0.01, 0.021, 0.04, 9.0].map(|g| moment(g, 0.04, 2)), [0.0, 0.0, 0.5, 1.0, 1.0]);
        assert_eq!(moment(0.03, 0.04, 4), 0.75);
        assert!((moment(0.013, 0.04, EVERY) - 0.325).abs() < 1e-4);
    }

    #[test]
    fn a_frame_is_saved_as_a_picture() {
        let to = std::env::temp_dir().join(format!("wr-quadro ção {}.png", std::process::id()));
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            png(&to, &[9; 3 * 2 * 4], (3, 2)).unwrap();
        }
        let saved = std::fs::read(&to).unwrap();
        std::fs::remove_file(&to).unwrap();
        assert_eq!(&saved[1..4], b"PNG");
        assert_eq!((saved[19], saved[23]), (3, 2)); // width and height
    }

    #[test]
    fn words_find_a_place_in_any_room() {
        assert_eq!((within(0.0, 50.0, 300.0), within(299.0, 50.0, 300.0)), (54.0, 246.0));
        for room in 90..120 {
            assert_eq!(within(0.0, 50.0, room as f32), if room < 108 { room as f32 / 2.0 } else { 54.0 });
        }
    }

    #[test]
    fn the_picture_keeps_its_shape() {
        assert_eq!(fit((1920, 1080), (640, 480)), [240.0, 0.0, 1440.0, 1080.0]);
        assert_eq!(fit((100, 100), (200, 100)), [0.0, 25.0, 100.0, 50.0]);
        assert_eq!(shape((720, 576), (16, 9)), (1024, 576));
        assert_eq!(shape((1920, 1088), (30, 17)), (1920, 1088));
    }
}
