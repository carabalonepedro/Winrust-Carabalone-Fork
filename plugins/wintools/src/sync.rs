//! Finds by itself when subtitles belong to a film: where people speak in its sound is laid over where the subtitles
//! say something, moved and stretched until the two agree best. Nothing leaves this computer.
use crate::subs::{Cue, TICKS};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    time::{Duration, Instant},
};
use windows::{
    Win32::{Media::MediaFoundation::*, System::Com::StructuredStorage::PROPVARIANT},
    core::{BSTR, GUID, HSTRING, Interface, PCWSTR, Result},
};

/// One step of the comparison.
const STEP: i64 = TICKS / 20;
/// As far as subtitles are looked for, to both sides.
const FAR: i64 = 120 * TICKS / STEP;
/// Films run at 24, 23.976 or 25 frames a second, and subtitles made for one speed drift at another.
const RATIOS: [f64; 7] = [1.0, 25.0 / 24.0, 24.0 / 25.0, 25.0 / 23.976, 23.976 / 25.0, 24.0 / 23.976, 23.976 / 24.0];
/// How the best place must stand out: from all of them, in what these usually differ by, and from the next best one.
/// Tried on 24 subtitles that fit two whole films, 12 for another cut and 18 of other films: those that fit had 6.8 and
/// 2.1 at least, the others 5.0 and 1.6 at most.
const CLEAR: f32 = 5.3;
const ALONE: f32 = 1.75;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Match {
    /// A time of the file, times `ratio` and then plus `late`, is the time in the film.
    pub ratio: f64,
    pub late: i64,
    clear: f32,
    alone: f32,
}
impl Match {
    fn sure(&self) -> bool {
        self.clear >= CLEAR && self.alone >= ALONE
    }
}

/// An unbroken piece of the sound: its first step, and how loud each of `BANDS` is in every one.
struct Piece {
    from: i64,
    loud: Vec<[f32; 3]>,
}
/// All of the voice, its low and its middle part.
const BANDS: [(f64, f64); 3] = [(300.0, 3400.0), (250.0, 800.0), (800.0, 2500.0)];

pub struct Film<'a> {
    pub path: &'a Path,
    /// Which of its sound tracks.
    pub track: usize,
    pub long: i64,
    /// Only what lies around here can be had quickly: it is still being downloaded.
    pub near: Option<i64>,
}

/// None when nothing agrees clearly enough, and when `stop` is set. `done` hears how far it is, 0..1.
pub fn find(film: &Film, cues: &[Cue], stop: &AtomicBool, done: impl Fn(f32)) -> Option<Match> {
    let mut sound = Sound::open(film.path, film.track).ok()?;
    let end = cues.last()?.1.min(if film.long > 0 { film.long } else { i64::MAX });
    let start = Instant::now();
    let mut pieces = vec![];
    if let Some(near) = film.near {
        let from = (near - 60 * TICKS).max(0);
        let most = Duration::from_secs(90);
        pieces.push(sound.piece(from, 360 * TICKS, stop, &done, start + most)?);
    } else {
        const EACH: i64 = 75 * TICKS;
        let n = (end / EACH).clamp(1, 14);
        for i in 0..n {
            // spread over what is spoken, in short films all of it
            let from = if n == 1 { 0 } else { (end - EACH).max(0) * i / (n - 1) };
            let most = Duration::from_secs(120);
            pieces.push(sound.piece(from, EACH, stop, |p| done((i as f32 + p) / n as f32), start + most)?);
        }
    }
    if stop.load(Relaxed) {
        return None;
    }
    // near one place only the small differences in speed cannot be told
    let ratios = if film.near.is_some() || end < 1200 * TICKS { &RATIOS[..3] } else { &RATIOS[..] };
    agree(&pieces, cues, ratios, stop).filter(Match::sure)
}

struct Sound {
    reader: IMFSourceReader,
    stream: u32,
}

const ALL: u32 = MF_SOURCE_READER_ALL_STREAMS.0 as u32;

impl Sound {
    fn open(path: &Path, track: usize) -> Result<Sound> {
        crate::dolby::register();
        unsafe {
            let name = path.display().to_string();
            let reader = if crate::player::address(path).is_some() {
                MFCreateSourceReaderFromURL(&HSTRING::from(&name), None)?
            } else {
                let wide = HSTRING::from(&name);
                let f = MFCreateFile(
                    MF_ACCESSMODE_READ,
                    MF_OPENMODE_FAIL_IF_NOT_EXIST,
                    MF_FILEFLAGS_NONE,
                    PCWSTR(wide.as_ptr()),
                )?;
                if let Ok(a) = f.cast::<IMFAttributes>() {
                    let _ = a.SetString(&MF_BYTESTREAM_ORIGIN_NAME, PCWSTR(BSTR::from(name).as_ptr()));
                }
                MFCreateSourceReaderFromByteStream(&f, None)?
            };
            reader.SetStreamSelection(ALL, false)?;
            let is_sound = |i: &u32| {
                let t = reader.GetNativeMediaType(*i, 0).and_then(|t| t.GetGUID(&MF_MT_MAJOR_TYPE));
                t.is_ok_and(|t| t == MFMediaType_Audio)
            };
            let there: Vec<u32> = (0..64).filter(is_sound).collect();
            let stream = *there.get(track).or(there.first()).ok_or(windows::core::Error::from(MF_E_NOT_FOUND))?;
            reader.SetStreamSelection(stream, true)?;
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
            reader.SetCurrentMediaType(stream, None, &t)?;
            Ok(Sound { reader, stream })
        }
    }

    /// None when stopped. What could be read until `until` is enough.
    fn piece(&mut self, from: i64, long: i64, stop: &AtomicBool, done: impl Fn(f32), until: Instant) -> Option<Piece> {
        let mut p = Piece { from: from / STEP, loud: vec![] };
        unsafe {
            let _ = self.reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(from));
            let mut ear: Option<Ear> = None;
            let mut told = Instant::now();
            loop {
                if stop.load(Relaxed) {
                    return None;
                }
                let (mut flags, mut at, mut sample) = (0, 0, None);
                let r =
                    self.reader.ReadSample(self.stream, 0, None, Some(&mut flags), Some(&mut at), Some(&mut sample));
                if r.is_err() || flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 || Instant::now() > until {
                    break;
                }
                let Some(sample) = sample else { continue };
                if at >= from + long {
                    break;
                }
                // the type may only be settled with the first sound
                if ear.is_none() || flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                    ear = self.reader.GetCurrentMediaType(self.stream).ok().and_then(|t| Ear::new(&t));
                }
                let Some(ear) = &mut ear else { break };
                let Ok(b) = sample.ConvertToContiguousBuffer() else { continue };
                let (mut data, mut len) = (std::ptr::null_mut(), 0);
                if b.Lock(&mut data, None, Some(&mut len)).is_ok() {
                    if at >= from && !data.is_null() {
                        let s = std::slice::from_raw_parts(data.cast::<f32>(), len as usize / 4);
                        ear.hear(s, at, &mut p);
                    }
                    let _ = b.Unlock();
                }
                if told.elapsed() > Duration::from_millis(100) {
                    told = Instant::now();
                    done(((at - from) as f32 / long as f32).clamp(0.0, 1.0));
                }
            }
        }
        Some(p)
    }
}

/// Listens where voices are: to the centre when there is one.
struct Ear {
    channels: usize,
    centre: Option<usize>,
    rate: f64,
    pass: [[Pass; 4]; 3],
}

#[derive(Clone, Copy, Default)]
struct Pass {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}
impl Pass {
    /// Second order; `high` lets through what is above.
    fn new(hz: f64, rate: f64, high: bool) -> Pass {
        let w = std::f64::consts::TAU * (hz / rate).min(0.45);
        let (s, c) = w.sin_cos();
        let al = s * std::f64::consts::FRAC_1_SQRT_2;
        let a0 = 1.0 + al;
        let k = if high { 1.0 + c } else { 1.0 - c };
        let mid = if high { -k } else { k };
        let f = |x: f64| (x / a0) as f32;
        Pass { b: [f(k / 2.0), f(mid), f(k / 2.0)], a: [f(-2.0 * c), f(1.0 - al)], z: [0.0; 2] }
    }
    fn go(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

impl Ear {
    fn new(t: &IMFMediaType) -> Option<Ear> {
        let n = |k| unsafe { t.GetUINT32(k) }.ok();
        let channels = n(&MF_MT_AUDIO_NUM_CHANNELS).filter(|c| (1..=32).contains(c))? as usize;
        let rate = n(&MF_MT_AUDIO_SAMPLES_PER_SECOND).filter(|r| (8000..=768_000).contains(r))? as f64;
        let mask = n(&MF_MT_AUDIO_CHANNEL_MASK).unwrap_or(if channels >= 5 { 0x3F } else { 0 });
        let centre = (channels > 2 && mask & 4 != 0).then(|| (mask & 3).count_ones() as usize);
        let pass = BANDS.map(|(lo, hi)| {
            [(lo, true), (lo, true), (hi, false), (hi, false)].map(|(hz, high)| Pass::new(hz, rate, high))
        });
        Some(Ear { channels, centre, rate, pass })
    }

    fn hear(&mut self, s: &[f32], at: i64, to: &mut Piece) {
        let front = self.channels.min(2);
        let one = (TICKS as f64 / STEP as f64 / self.rate * 800.0) as f32; // as if there were 800 samples in a step
        for (i, x) in s.chunks_exact(self.channels).enumerate() {
            let v = match self.centre {
                Some(c) => x[c.min(self.channels - 1)],
                None => x[..front].iter().sum::<f32>() / front as f32,
            };
            let heard = self.pass.each_mut().map(|band| band.iter_mut().fold(v, |v, p| p.go(v)));
            let k = ((at as f64 + i as f64 * TICKS as f64 / self.rate) / STEP as f64) as i64 - to.from;
            let Some(k) = usize::try_from(k).ok().filter(|&k| k < 1 << 20) else { continue };
            if k >= to.loud.len() {
                to.loud.resize(k + 1, [0.0; 3]);
            }
            to.loud[k].iter_mut().zip(heard).for_each(|(sum, h)| *sum += h * h * one);
        }
    }
}

fn smooth(v: &[f32], by: usize) -> Vec<f32> {
    let mut sum = vec![0.0f64];
    for &x in v {
        sum.push(sum[sum.len() - 1] + x as f64);
    }
    (0..v.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(by), (i + by + 1).min(v.len()));
            ((sum[b] - sum[a]) / (b - a) as f64) as f32
        })
        .collect()
}

/// How much like speech each step is: louder than most of the seconds around it, and restless as syllables are. Music
/// and shots are loud too, but hold on or stand alone.
fn speech(loud: &[[f32; 3]]) -> Vec<f32> {
    const AROUND: usize = 300; // 15 seconds to both sides
    let band = |i: usize| -> Vec<f32> { loud.iter().map(|b| (b[i] + 1e-6).ln()).collect() };
    let bands = [band(0), band(1), band(2)];
    let whole = smooth(&bands[0], 2);
    let jump = |i: usize| bands.iter().map(|b| (b[i] - b[i - 1]).abs().min(2.0)).sum::<f32>();
    let restless = smooth(&(0..loud.len()).map(|i| if i == 0 { 0.0 } else { jump(i) }).collect::<Vec<_>>(), 6);
    let usual = smooth(&restless, AROUND);
    (0..loud.len())
        .map(|i| {
            let near = &whole[i.saturating_sub(AROUND)..(i + AROUND).min(whole.len())];
            let below = near.iter().step_by(4).filter(|&&y| y < whole[i]).count();
            below as f32 / near.len().div_ceil(4) as f32 - 0.5 + 0.4 * (restless[i] - usual[i])
        })
        .collect()
}

fn agree(pieces: &[Piece], cues: &[Cue], ratios: &[f64], stop: &AtomicBool) -> Option<Match> {
    let heard: Vec<(i64, Vec<f32>)> = pieces
        .iter()
        .filter(|p| p.loud.len() > 200)
        .map(|p| {
            let mut s = speech(&p.loud);
            let mean = s.iter().sum::<f32>() / s.len() as f32;
            s.iter_mut().for_each(|x| *x -= mean);
            (p.from, s)
        })
        .collect();
    let power: f64 = heard.iter().flat_map(|h| &h.1).map(|x| (x * x) as f64).sum();
    if power <= 0.0 {
        return None;
    }
    let mut all: Vec<(f32, usize, i64)> = vec![];
    for (which, &ratio) in ratios.iter().enumerate() {
        // where something is said, on the film's own steps
        let last = (cues.last()?.1 as f64 * ratio) as i64 / STEP + 2;
        if last > 1 << 22 {
            return None;
        }
        let mut said = vec![0u8; last as usize];
        for c in cues {
            // nobody speaks for longer in one go, whatever the file says
            let c = (c.0, c.1.min(c.0.saturating_add(60 * TICKS)));
            let k = |t: i64| ((t as f64 * ratio / STEP as f64).round() as i64).clamp(0, last) as usize;
            said[k(c.0)..k(c.1).max(k(c.0))].fill(1);
        }
        let mut count = vec![0u32];
        for &s in &said {
            count.push(count[count.len() - 1] + s as u32);
        }
        for late in -FAR..=FAR {
            if late % 64 == 0 && stop.load(Relaxed) {
                return None;
            }
            let (mut both, mut vary) = (0.0f64, 0.0f64);
            for (from, s) in &heard {
                let a = from - late;
                let (lo, hi) = (a.clamp(0, last), (a + s.len() as i64).clamp(0, last));
                if lo >= hi {
                    continue;
                }
                let on = (count[hi as usize] - count[lo as usize]) as f64;
                vary += on - on * on / s.len() as f64;
                let part = &s[(lo - a) as usize..(hi - a) as usize];
                let words = &said[lo as usize..hi as usize];
                both += part.iter().zip(words).map(|(x, &w)| x * w as f32).sum::<f32>() as f64;
            }
            // with hardly a word in these places any agreement would be chance
            let score = if vary > 100.0 { (both / (vary * power).sqrt()) as f32 } else { 0.0 };
            all.push((score, which, late));
        }
    }
    let &(score, which, late) = all.iter().max_by(|a, b| a.0.total_cmp(&b.0))?;
    let mean = all.iter().map(|x| x.0).sum::<f32>() / all.len() as f32;
    let spread = (all.iter().map(|x| (x.0 - mean).powi(2)).sum::<f32>() / all.len() as f32).sqrt();
    let next = all.iter().filter(|x| x.1 == which && (x.2 - late).abs() > 3 * TICKS / STEP).map(|x| x.0);
    let next = next.fold(mean, f32::max);
    Some(Match {
        ratio: ratios[which],
        late: late * STEP,
        clear: (score - mean) / spread.max(1e-9),
        alone: (score - mean) / (next - mean).max(1e-9),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    static GO: AtomicBool = AtomicBool::new(false);

    /// Speech where the cues are, over a hum that swells and fades.
    fn film(cues: &[Cue], ratio: f64, late: i64, steps: i64) -> Vec<[f32; 3]> {
        let mut seed = 5u32;
        let mut loud: Vec<f32> = (0..steps)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 16) as f32 / 65536.0;
                (1.0 + (i as f32 / 900.0).sin()) * 0.02 * (0.3 + noise)
            })
            .collect();
        for c in cues {
            let k = |t: i64| ((t as f64 * ratio) as i64 + late) / STEP;
            for i in k(c.0)..k(c.1) {
                if let Some(x) = usize::try_from(i).ok().and_then(|i| loud.get_mut(i)) {
                    *x += if i % 7 < 5 { 0.2 } else { 0.0 };
                }
            }
        }
        loud.iter().map(|&x| [x; 3]).collect()
    }

    fn talk(n: i64) -> Vec<Cue> {
        let mut at = 5 * TICKS;
        (0..n)
            .map(|i| {
                let from = at + (i * i * 7919 % 53) * TICKS / 10;
                at = from + TICKS + (i * 7907 % 31) * TICKS / 10;
                (from, at, "x".into())
            })
            .collect()
    }

    #[test]
    fn moved_and_stretched_subtitles_are_found() {
        let cues = talk(900);
        for (ratio, late) in [(1.0, 0), (1.0, 37 * TICKS / 10), (25.0 / 23.976, -20 * TICKS)] {
            let whole = film(&cues, ratio, late, 5400 * TICKS / STEP);
            let pieces: Vec<_> = (0..8)
                .map(|i| i * 13_000)
                .map(|from| Piece { from: from as i64, loud: whole[from..from + 1500].to_vec() })
                .collect();
            let m = agree(&pieces, &cues, &RATIOS, &GO).unwrap();
            assert!(m.ratio == ratio && (m.late - late).abs() <= STEP && m.sure(), "{m:?} for {ratio} {late}");
        }
    }

    #[test]
    fn a_stranger_s_subtitles_are_not_forced_on() {
        let pieces = [Piece { from: 0, loud: film(&talk(300), 1.0, 0, 20_000) }];
        let mut other = talk(300);
        for (i, c) in other.iter_mut().enumerate() {
            let k = (i as i64 * i as i64 * 104_729 % 97) * TICKS / 5;
            (c.0, c.1) = (c.0 * 11 / 10 + k, c.1 * 11 / 10 + k);
        }
        other.sort_by_key(|c| c.0);
        let m = agree(&pieces, &other, &RATIOS, &GO).unwrap();
        assert!(!m.sure(), "{m:?}");
        assert!(
            agree(&[Piece { from: 0, loud: vec![[0.0; 3]; 5000] }], &other, &RATIOS, &GO).is_none_or(|m| !m.sure())
        );
    }

    /// `SYNC_FILM`, `SYNC_SUBS` (several with `;`): what is found for them as they are, moved and stretched.
    #[test]
    #[ignore = "needs a film"]
    fn a_real_film() {
        unsafe {
            let _ =
                windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
        }
        let path = std::path::PathBuf::from(std::env::var_os("SYNC_FILM").unwrap());
        let near = std::env::var("SYNC_NEAR").ok().map(|s| s.parse::<i64>().unwrap() * TICKS);
        let track = std::env::var("SYNC_TRACK").map_or(0, |s| s.parse().unwrap());
        for f in std::env::var("SYNC_SUBS").unwrap().split(';') {
            let cues = crate::subs::parse(&std::fs::read_to_string(f).unwrap());
            for (ratio, late) in [(1.0, 0), (1.0, 4 * TICKS), (25.0 / 23.976, 0), (1.0, -70 * TICKS)] {
                let moved: Vec<Cue> = cues
                    .iter()
                    .map(|c| (crate::subs::back(c.0, ratio, late), crate::subs::back(c.1, ratio, late), c.2.clone()))
                    .filter(|c| c.0 >= 0)
                    .collect();
                let t = Instant::now();
                let film = Film { path: &path, track, long: 0, near };
                let mut s = Sound::open(film.path, film.track).unwrap();
                let end = moved.last().unwrap().1;
                let stop = AtomicBool::new(false);
                let until = t + Duration::from_secs(60);
                let each = if near.is_some() { 360 * TICKS } else { 75 * TICKS };
                let n = if near.is_some() { 1 } else { (end / each).clamp(1, 14) };
                let from =
                    |i| near.map_or(if n == 1 { 0 } else { (end - each) * i / (n - 1) }, |a| (a - 60 * TICKS).max(0));
                let pieces: Vec<_> = (0..n).map(|i| s.piece(from(i), each, &stop, |_| {}, until).unwrap()).collect();
                let read = t.elapsed();
                let one = agree(&pieces, &moved, &RATIOS[..3], &GO).unwrap();
                let all = agree(&pieces, &moved, &RATIOS, &GO).unwrap();
                eprintln!(
                    "{} made {ratio:.3}/{:.1}: only moved {:.2} {:.1}/{:.2}; also stretched {:.3}/{:.2} {:.1}/{:.2}; read {read:.1?} all {:.1?}",
                    f.rsplit(['/', '\\']).next().unwrap(),
                    late as f64 / TICKS as f64,
                    one.late as f64 / TICKS as f64,
                    one.clear,
                    one.alone,
                    all.ratio,
                    all.late as f64 / TICKS as f64,
                    all.clear,
                    all.alone,
                    t.elapsed()
                );
            }
        }
    }
}
