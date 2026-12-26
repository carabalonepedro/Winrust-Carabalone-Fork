//! Louder than the file is: Windows' media engine goes no further than 100 %. This stands in the way of its sound and
//! multiplies it, and holds the peaks down, so that a quiet film gets louder and a loud moment does not crackle.
use std::{
    collections::VecDeque,
    mem::ManuallyDrop,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
};
use windows::{
    Win32::{
        Foundation::{E_INVALIDARG, E_NOTIMPL},
        Media::MediaFoundation::*,
    },
    core::{IUnknown, Ref, Result, implement},
};

/// The loudest that goes out.
const CEILING: f32 = 0.98;

/// How much louder; shared with the sound that is playing.
#[derive(Clone)]
pub struct Boost(Arc<AtomicU32>);
impl Boost {
    pub fn new() -> Boost {
        Boost(Arc::new(AtomicU32::new(1f32.to_bits())))
    }
    pub fn set(&self, by: f32) {
        self.0.store(by.max(1.0).to_bits(), Relaxed);
    }
    fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Relaxed))
    }
    /// For the media engine.
    pub fn effect(&self) -> IUnknown {
        let t: IMFTransform = Effect(self.clone(), Mutex::default()).into();
        t.into()
    }
}

/// What a volume above 1 multiplies by. The ear hardly hears twice as much: 200 % are 12 dB.
pub fn factor(volume: f64) -> f32 {
    volume.max(1.0).powi(2) as f32
}

/// Holds the peaks down.
struct Limit {
    /// The wish, reached without a click.
    aim: f32,
    now: f32,
}
impl Default for Limit {
    fn default() -> Self {
        Limit { aim: 1.0, now: 1.0 }
    }
}
impl Limit {
    fn rests(&self, wish: f32) -> bool {
        wish == 1.0 && self.aim == 1.0 && self.now == 1.0
    }

    fn run(&mut self, all: &mut [f32], channels: usize, rate: u32, wish: f32) {
        let per = |ms: f32| 1000.0 / (ms * rate.max(1) as f32);
        let near = |x: f32, to: f32, k: f32| if (to - x).abs() < 1e-4 { to } else { x + (to - x) * k.min(1.0) };
        let mut most: Vec<f32> = all
            .chunks(channels)
            .map(|f| {
                self.aim = near(self.aim, wish, per(10.0));
                let peak = f.iter().fold(0.0f32, |m, x| m.max(x.abs()));
                // what is too loud in the file itself is left as it is
                self.aim.min((CEILING / peak.max(1e-6)).max(1.0))
            })
            .collect();
        // already lower a little before the peak
        let step = wish.max(self.aim) * per(4.0);
        for i in (1..most.len()).rev() {
            most[i - 1] = most[i - 1].min(most[i] + step);
        }
        for (f, most) in all.chunks_mut(channels).zip(most) {
            self.now = near(self.now, self.aim, per(250.0)).max(1.0).min(most);
            f.iter_mut().for_each(|x| *x *= self.now);
        }
    }
}

#[derive(Default)]
struct State {
    kind: Option<IMFMediaType>,
    out: bool,
    /// Another kind comes in the middle: whoever takes it out has to hear of it first.
    changed: bool,
    float: bool,
    channels: usize,
    rate: u32,
    limit: Limit,
    ready: VecDeque<IMFSample>,
}

impl State {
    /// The sample, louder. As it came where nothing is to be done.
    unsafe fn louder(&mut self, from: &IMFSample, wish: f32) -> Result<IMFSample> {
        if self.limit.rests(wish) {
            return Ok(from.clone());
        }
        unsafe {
            let b = from.ConvertToContiguousBuffer()?;
            let (mut p, mut len) = (std::ptr::null_mut(), 0);
            b.Lock(&mut p, None, Some(&mut len))?;
            let bytes = if p.is_null() { vec![] } else { std::slice::from_raw_parts(p, len as usize).to_vec() };
            b.Unlock()?;
            let mut all: Vec<f32> = if self.float {
                bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()
            } else {
                bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0).collect()
            };
            self.limit.run(&mut all, self.channels, self.rate, wish);
            #[cfg(test)]
            {
                SEEN.fetch_add(1, Relaxed);
                UPTO.store(from.GetSampleTime().unwrap_or(0) as u32 / 10_000, Relaxed);
            }
            let bytes: Vec<u8> = if self.float {
                all.iter().flat_map(|x| x.to_le_bytes()).collect()
            } else {
                all.iter().flat_map(|x| ((x * 32768.0).round() as i16).to_le_bytes()).collect()
            };
            let to = MFCreateMemoryBuffer(bytes.len().max(1) as u32)?;
            let mut p = std::ptr::null_mut();
            to.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            to.Unlock()?;
            to.SetCurrentLength(bytes.len() as u32)?;
            let sample = MFCreateSample()?;
            from.CopyAllItems(&sample)?;
            sample.AddBuffer(&to)?;
            if let Ok(t) = from.GetSampleTime() {
                sample.SetSampleTime(t)?;
            }
            if let Ok(t) = from.GetSampleDuration() {
                sample.SetSampleDuration(t)?;
            }
            Ok(sample)
        }
    }
}

/// Whether it is sound we can multiply: floats, channels, rate.
fn plain(t: &IMFMediaType) -> Option<(bool, usize, u32)> {
    let n = |k| unsafe { t.GetUINT32(k) }.unwrap_or(0);
    let sub = unsafe { t.GetGUID(&MF_MT_SUBTYPE) }.ok()?;
    let bits = n(&MF_MT_AUDIO_BITS_PER_SAMPLE);
    let float = sub == MFAudioFormat_Float && bits == 32;
    let (channels, rate) = (n(&MF_MT_AUDIO_NUM_CHANNELS), n(&MF_MT_AUDIO_SAMPLES_PER_SECOND));
    ((float || sub == MFAudioFormat_PCM && bits == 16) && (1..=32).contains(&channels) && rate > 0).then_some((
        float,
        channels as usize,
        rate,
    ))
}

#[implement(IMFTransform)]
struct Effect(Boost, Mutex<State>);
impl Effect {
    fn state(&self) -> MutexGuard<'_, State> {
        self.1.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn only(stream: u32) -> Result<()> {
    if stream == 0 { Ok(()) } else { Err(MF_E_INVALIDSTREAMNUMBER.into()) }
}
const TEST: u32 = MFT_SET_TYPE_TEST_ONLY.0 as u32;

impl IMFTransform_Impl for Effect_Impl {
    fn GetStreamLimits(&self, a: *mut u32, b: *mut u32, c: *mut u32, d: *mut u32) -> Result<()> {
        for p in [a, b, c, d] {
            if !p.is_null() {
                unsafe { *p = 1 };
            }
        }
        Ok(())
    }
    fn GetStreamCount(&self, a: *mut u32, b: *mut u32) -> Result<()> {
        self.GetStreamLimits(a, b, std::ptr::null_mut(), std::ptr::null_mut())
    }
    fn GetStreamIDs(&self, _: u32, _: *mut u32, _: u32, _: *mut u32) -> Result<()> {
        Err(E_NOTIMPL.into()) // they count from 0
    }
    fn GetInputStreamInfo(&self, n: u32, to: *mut MFT_INPUT_STREAM_INFO) -> Result<()> {
        only(n)?;
        if to.is_null() {
            return Err(E_INVALIDARG.into());
        }
        unsafe { *to = MFT_INPUT_STREAM_INFO::default() };
        Ok(())
    }
    fn GetOutputStreamInfo(&self, n: u32) -> Result<MFT_OUTPUT_STREAM_INFO> {
        only(n)?;
        let flags = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_WHOLE_SAMPLES.0;
        Ok(MFT_OUTPUT_STREAM_INFO { dwFlags: flags as u32, cbSize: 0, cbAlignment: 0 })
    }
    fn GetAttributes(&self) -> Result<IMFAttributes> {
        Err(E_NOTIMPL.into())
    }
    fn GetInputStreamAttributes(&self, _: u32) -> Result<IMFAttributes> {
        Err(E_NOTIMPL.into())
    }
    fn GetOutputStreamAttributes(&self, _: u32) -> Result<IMFAttributes> {
        Err(E_NOTIMPL.into())
    }
    fn DeleteInputStream(&self, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn AddInputStreams(&self, _: u32, _: *const u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GetInputAvailableType(&self, n: u32, i: u32) -> Result<IMFMediaType> {
        only(n)?;
        let (sub, bits) =
            *[(MFAudioFormat_Float, 32), (MFAudioFormat_PCM, 16)].get(i as usize).ok_or(MF_E_NO_MORE_TYPES)?;
        unsafe {
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            t.SetGUID(&MF_MT_SUBTYPE, &sub)?;
            t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, bits)?;
            Ok(t)
        }
    }
    fn GetOutputAvailableType(&self, n: u32, i: u32) -> Result<IMFMediaType> {
        only(n)?;
        let kind = self.state().kind.clone().ok_or(MF_E_TRANSFORM_TYPE_NOT_SET)?;
        if i == 0 { Ok(kind) } else { Err(MF_E_NO_MORE_TYPES.into()) }
    }
    fn SetInputType(&self, n: u32, t: Ref<IMFMediaType>, flags: u32) -> Result<()> {
        only(n)?;
        let good = t.as_ref().map(|t| plain(t).ok_or(MF_E_INVALIDMEDIATYPE)).transpose()?;
        if flags & TEST == 0 {
            let mut s = self.state();
            let Some((float, channels, rate)) = good else {
                *s = State::default();
                return Ok(());
            };
            // the same once more, in the middle of the sound: it goes on
            if s.kind.is_none() || (s.float, s.channels, s.rate) != (float, channels, rate) {
                if !s.ready.is_empty() {
                    return Err(MF_E_TRANSFORM_CANNOT_CHANGE_MEDIATYPE_WHILE_PROCESSING.into());
                }
                let changed = s.changed || s.out;
                *s = State { changed, float, channels, rate, ..Default::default() };
            }
            s.kind = t.cloned();
        }
        Ok(())
    }
    fn SetOutputType(&self, n: u32, t: Ref<IMFMediaType>, flags: u32) -> Result<()> {
        only(n)?;
        let mut s = self.state();
        if let Some(t) = t.as_ref() {
            if s.kind.is_none() {
                return Err(MF_E_TRANSFORM_TYPE_NOT_SET.into());
            }
            // it goes out as it came in
            if plain(t) != Some((s.float, s.channels, s.rate)) {
                return Err(MF_E_INVALIDMEDIATYPE.into());
            }
        }
        if flags & TEST == 0 {
            (s.out, s.changed) = (t.is_some(), false);
        }
        Ok(())
    }
    fn GetInputCurrentType(&self, n: u32) -> Result<IMFMediaType> {
        only(n)?;
        self.state().kind.clone().ok_or(MF_E_TRANSFORM_TYPE_NOT_SET.into())
    }
    fn GetOutputCurrentType(&self, n: u32) -> Result<IMFMediaType> {
        only(n)?;
        let s = self.state();
        s.kind.clone().filter(|_| s.out).ok_or(MF_E_TRANSFORM_TYPE_NOT_SET.into())
    }
    fn GetInputStatus(&self, n: u32) -> Result<u32> {
        only(n)?;
        Ok(if self.state().ready.is_empty() { MFT_INPUT_STATUS_ACCEPT_DATA.0 as u32 } else { 0 })
    }
    fn GetOutputStatus(&self) -> Result<u32> {
        Ok(if self.state().ready.is_empty() { 0 } else { MFT_OUTPUT_STATUS_SAMPLE_READY.0 as u32 })
    }
    fn SetOutputBounds(&self, _: i64, _: i64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn ProcessEvent(&self, _: u32, _: Ref<IMFMediaEvent>) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn ProcessMessage(&self, m: MFT_MESSAGE_TYPE, _: usize) -> Result<()> {
        if m == MFT_MESSAGE_COMMAND_FLUSH {
            self.state().ready.clear();
        }
        Ok(())
    }
    fn ProcessInput(&self, n: u32, sample: Ref<IMFSample>, _: u32) -> Result<()> {
        only(n)?;
        let sample = sample.ok()?;
        let mut s = self.state();
        if !s.out && !s.changed {
            return Err(MF_E_TRANSFORM_TYPE_NOT_SET.into());
        }
        if !s.ready.is_empty() {
            return Err(MF_E_NOTACCEPTING.into());
        }
        let louder = unsafe { s.louder(sample, self.0.get()) }?;
        s.ready.push_back(louder);
        Ok(())
    }
    fn ProcessOutput(&self, _: u32, count: u32, out: *mut MFT_OUTPUT_DATA_BUFFER, status: *mut u32) -> Result<()> {
        if count != 1 || out.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let mut s = self.state();
        let out = unsafe { &mut *out };
        if s.changed {
            out.dwStatus = MFT_OUTPUT_DATA_BUFFER_FORMAT_CHANGE.0 as u32;
            return Err(MF_E_TRANSFORM_STREAM_CHANGE.into());
        }
        let sample = s.ready.pop_front().ok_or(MF_E_TRANSFORM_NEED_MORE_INPUT)?;
        unsafe {
            out.pSample = ManuallyDrop::new(Some(sample));
            out.dwStatus = 0;
            if !status.is_null() {
                *status = 0;
            }
        }
        Ok(())
    }
}

/// Samples made louder.
#[cfg(test)]
static SEEN: AtomicU32 = AtomicU32::new(0);
/// How far the last of them stands in the file, ms.
#[cfg(test)]
static UPTO: AtomicU32 = AtomicU32::new(0);

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(level: f32) -> Vec<f32> {
        (0..48_000).flat_map(|i| [(i as f32 * 0.06).sin() * level; 2]).collect()
    }
    fn peak(a: &[f32]) -> f32 {
        a.iter().fold(0.0, |m, x| m.max(x.abs()))
    }

    #[test]
    fn quiet_sound_gets_louder_and_loud_sound_does_not_break() {
        assert_eq!((factor(0.5), factor(1.0), factor(2.0)), (1.0, 1.0, 4.0));
        let mut l = Limit::default();
        assert!(l.rests(1.0) && !l.rests(4.0));
        let mut quiet = tone(0.1);
        for part in quiet.chunks_mut(960) {
            l.run(part, 2, 48_000, 4.0);
        }
        let end = quiet.len() / 2;
        assert!((peak(&quiet[end..]) - 0.4).abs() < 0.01, "{}", peak(&quiet[end..]));
        // all at once from quiet to as loud as it gets
        let mut loud = tone(1.0);
        for part in loud.chunks_mut(960) {
            l.run(part, 2, 48_000, 4.0);
        }
        assert!(peak(&loud) <= 1.0 && peak(&loud) > 0.9);
        // and back to nothing done
        for part in tone(0.1).chunks_mut(960) {
            l.run(part, 2, 48_000, 1.0);
        }
        assert!(l.rests(1.0));
    }

    /// Another kind of sound in the middle of a film, as an addon's stream may bring.
    #[test]
    fn the_kind_may_change_in_the_middle() {
        let kind = |channels: u32| unsafe {
            let t = MFCreateMediaType().unwrap();
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).unwrap();
            t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float).unwrap();
            t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32).unwrap();
            t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels).unwrap();
            t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000).unwrap();
            t
        };
        let sample = || unsafe {
            let s = MFCreateSample().unwrap();
            let b = MFCreateMemoryBuffer(4800).unwrap();
            b.SetCurrentLength(4800).unwrap();
            s.AddBuffer(&b).unwrap();
            s
        };
        let boost = Boost::new();
        boost.set(4.0);
        let t: IMFTransform = Effect(boost, Mutex::default()).into();
        let take = || unsafe {
            let mut out = [MFT_OUTPUT_DATA_BUFFER::default()];
            let mut status = 0;
            let got = t.ProcessOutput(0, &mut out, &mut status).map_err(|e| e.code());
            let sample = ManuallyDrop::take(&mut out[0].pSample);
            got.map(|_| assert!(sample.is_some()))
        };
        unsafe {
            assert!(t.ProcessInput(0, &sample(), 0).is_err(), "nothing is agreed on yet");
            t.SetInputType(0, &kind(2), 0).unwrap();
            t.SetOutputType(0, &kind(2), 0).unwrap();
            t.ProcessInput(0, &sample(), 0).unwrap();
            // the same: what is on its way stays
            t.SetInputType(0, &kind(2), 0).unwrap();
            assert!(t.SetInputType(0, &kind(6), 0).is_err(), "one of the old kind is still inside");
            assert_eq!(take(), Ok(()));
            assert_eq!(take(), Err(MF_E_TRANSFORM_NEED_MORE_INPUT));
            t.SetInputType(0, &kind(6), 0).unwrap();
            t.ProcessInput(0, &sample(), 0).unwrap();
            assert_eq!(take(), Err(MF_E_TRANSFORM_STREAM_CHANGE));
            assert!(t.SetOutputType(0, &kind(2), 0).is_err());
            t.SetOutputType(0, &t.GetOutputAvailableType(0, 0).unwrap(), 0).unwrap();
            assert_eq!(take(), Ok(()));
        }
    }

    /// Through Windows' own engine, two files one after the other. Muted: nothing is heard.
    #[test]
    #[ignore = "needs a sound device"]
    fn the_engine_lets_it_through() {
        use crate::video::{Video, base};
        let dir = std::env::temp_dir().join(format!("wr-loud-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut files: Vec<_> = ["a.wav", "b.wav"].map(|n| dir.join(n)).into();
        for f in &files {
            let data: Vec<u8> = tone(0.1).iter().flat_map(|x| ((x * 32767.0) as i16).to_le_bytes()).collect();
            let mut w = b"RIFF".to_vec();
            w.extend((36 + data.len() as u32).to_le_bytes());
            w.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
            w.extend(48_000u32.to_le_bytes());
            w.extend(192_000u32.to_le_bytes());
            w.extend(b"\x04\0\x10\0data");
            w.extend((data.len() as u32).to_le_bytes());
            w.extend(data);
            std::fs::write(f, w).unwrap();
        }
        files.extend(std::env::var_os("WR_FILM").map(Into::into));
        let v = Video::new(0, 0, base(true).unwrap()).unwrap();
        for f in &files {
            v.volume(2.0, true);
            v.pause();
            v.open(f);
            // the one before is let go of
            std::thread::sleep(std::time::Duration::from_millis(500));
            let at = v.position();
            SEEN.store(0, Relaxed);
            v.play();
            v.seek(0.0, false);
            let start = std::time::Instant::now();
            println!("starts at {at:.2} of {:.2} s", v.length());
            while v.position() < 0.6 && start.elapsed().as_secs() < 10 {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            println!(
                "{}: at {:.2} s, {} samples, up to {} ms",
                f.display(),
                v.position(),
                SEEN.load(Relaxed),
                UPTO.load(Relaxed)
            );
            assert!(v.position() > 0.5 && SEEN.load(Relaxed) > 0);
        }
        drop(v);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
