//! Dolby Digital and Dolby Digital Plus, which newer versions of Windows cannot decode any more, for the player's own
//! process only: nothing is installed. Media Foundation finds these decoders by itself, wherever a film needs one.
//! For DTS there is none to be had: the film plays with that track silent instead of not at all.
use oxideav_core::{CodecId, CodecParameters, CodecRegistry, Decoder, Frame, Packet, SampleFormat, TimeBase};
use std::{
    collections::VecDeque,
    mem::ManuallyDrop,
    sync::{
        Mutex, MutexGuard, Once,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};
use windows::{
    Win32::{
        Foundation::{CLASS_E_NOAGGREGATION, E_INVALIDARG, E_NOTIMPL},
        Media::MediaFoundation::*,
        System::Com::*,
    },
    core::{BOOL, GUID, IUnknown, Interface, Ref, Result, implement, w},
};

const SECOND: i64 = 10_000_000; // times are in 100 ns
const DOLBY: [GUID; 2] = [MFAudioFormat_Dolby_AC3, MFAudioFormat_Dolby_DDPlus];
const SILENT: [GUID; 5] =
    [MFAudioFormat_DTS, MFAudioFormat_DTS_RAW, MFAudioFormat_DTS_HD, MFAudioFormat_DTS_XLL, MFAudioFormat_DTS_LBR];

/// A track that cannot be heard is being played.
static MUTE: AtomicBool = AtomicBool::new(false);

/// Whether a silent track was met since the last question.
pub fn silent() -> bool {
    MUTE.swap(false, Relaxed)
}

fn kind(sub: GUID) -> MFT_REGISTER_TYPE_INFO {
    MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Audio, guidSubtype: sub }
}

/// Offers the decoders to this process, for what Windows has none for. Media Foundation must be running.
pub fn register() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        // asking Windows about one kind takes a tenth of a second: all at once
        let missing: Vec<_> = std::thread::scope(|all| {
            let asked: Vec<_> = DOLBY
                .iter()
                .chain(&SILENT)
                .map(|&s| {
                    let ask = move || {
                        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                        known(s)
                    };
                    (s, all.spawn(ask))
                })
                .collect();
            asked.into_iter().filter_map(|(s, t)| (!t.join().unwrap_or(false)).then(|| kind(s))).collect()
        });
        if !missing.is_empty() {
            let make: IClassFactory = Factory.into();
            let flags = MFT_ENUM_FLAG_SYNCMFT.0 as u32;
            let out = [kind(MFAudioFormat_Float)];
            let _ =
                MFTRegisterLocal(&make, &MFT_CATEGORY_AUDIO_DECODER, w!("WinRust"), flags, Some(&missing), Some(&out));
        }
    });
}

/// Whether Windows turns it into plain sound: it also has converters that only pack it for a receiver at the HDMI port.
fn known(sub: GUID) -> bool {
    let flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_HARDWARE;
    [MFAudioFormat_PCM, MFAudioFormat_Float].into_iter().any(|to| unsafe {
        let (mut all, mut n) = (std::ptr::null_mut(), 0);
        let (from, to) = (kind(sub), kind(to));
        let r = MFTEnumEx(MFT_CATEGORY_AUDIO_DECODER, flags, Some(&from), Some(&to), &mut all, &mut n);
        if r.is_err() || all.is_null() {
            return false;
        }
        let mut good = false;
        for i in 0..n as usize {
            // one that is only still listed does not come
            let Some(a) = (*all.add(i)).take() else { continue };
            good |= a.ActivateObject::<IMFTransform>().is_ok();
            let _ = a.ShutdownObject();
        }
        CoTaskMemFree(Some(all as _));
        good
    })
}

#[implement(IClassFactory)]
struct Factory;
impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, id: *const GUID, to: *mut *mut core::ffi::c_void) -> Result<()> {
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let t: IMFTransform = Transform(Mutex::default()).into();
        unsafe { t.query(id, to).ok() }
    }
    fn LockServer(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}

/// Six channels as Windows orders them: front left and right, centre, bass, back left and right.
type Six = [f32; 6];

#[derive(Default)]
struct State {
    from: Option<IMFMediaType>,
    to: Option<IMFMediaType>,
    sub: GUID,
    rate: u32,
    /// Of the output: 2 or 6.
    channels: usize,
    plain: Option<filmcraft_ac3::Decoder>,
    plus: Option<Box<dyn Decoder>>,
    bytes: Vec<u8>,
    /// How the channels of the last frame are coded: the mode, and with a bass channel.
    mode: (u8, bool),
    /// When the first frame of an unbroken row stands, and how many samples have come in and gone out since.
    base: Option<i64>,
    taken: i64,
    given: i64,
    ready: VecDeque<(i64, i64, Vec<f32>)>,
}

/// Where each decoded channel belongs; BACK is the single one behind, shared by both sides.
fn places((mode, bass): (u8, bool)) -> Vec<usize> {
    let mut p = match mode {
        1 => vec![2],
        3 => vec![0, 1, 2],
        4 => vec![0, 1, BACK],
        5 => vec![0, 1, 2, BACK],
        6 => vec![0, 1, 4, 5],
        7 => vec![0, 1, 2, 4, 5],
        _ => vec![0, 1],
    };
    if bass {
        p.insert(p.iter().filter(|&&x| x < 3).count(), 3);
    }
    p
}
const BACK: usize = 9;
const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;

fn six(places: &[usize], one: impl Fn(usize) -> f32) -> Six {
    let mut s = Six::default();
    for (i, &p) in places.iter().enumerate() {
        if p == BACK {
            s[4] = one(i) * HALF;
            s[5] = s[4];
        } else {
            s[p] = one(i);
        }
    }
    s
}

/// Down to two: the centre and the back go to both sides, all of it quieter so that nothing is cut off.
fn two(s: &Six, places: &[usize]) -> [f32; 2] {
    let has = |f: &dyn Fn(usize) -> bool| places.iter().any(|&p| f(p)) as u8 as f32;
    let all = has(&|p| p < 2) + HALF * (has(&|p| p == 2) + has(&|p| p >= 4));
    let k = 1.0 / all.max(1.0);
    [(s[0] + HALF * (s[2] + s[4])) * k, (s[1] + HALF * (s[2] + s[5])) * k]
}

impl State {
    fn clear(&mut self) {
        self.bytes.clear();
        self.ready.clear();
        (self.base, self.taken, self.given) = (None, 0, 0);
        self.plain = None;
        self.plus = None;
    }

    fn time(&self, samples: i64) -> i64 {
        samples * SECOND / self.rate.max(1) as i64
    }

    /// One frame of `n` samples goes out; `one` tells a sample by channel and place.
    fn give(&mut self, n: usize, channels: usize, one: impl Fn(usize, usize) -> f32) {
        let mut places = places(self.mode);
        places.truncate(channels);
        // a frame far louder than anything can be was read wrong: better a gap than a bang
        let wrong = (0..n).any(|i| (0..places.len()).any(|c| one(c, i).is_nan() || one(c, i).abs() > 2.0));
        let mut out = Vec::with_capacity(n * self.channels);
        for i in 0..n {
            let s = if wrong { Six::default() } else { six(&places, |c| one(c, i)) };
            if self.channels == 6 { out.extend(s) } else { out.extend(two(&s, &places)) }
        }
        let at = self.base.unwrap_or(0) + self.time(self.given);
        self.given += n as i64;
        let end = self.base.unwrap_or(0) + self.time(self.given);
        self.ready.push_back((at, end - at, out));
    }

    fn take(&mut self, more: &[u8], at: i64, long: i64) {
        if !DOLBY.contains(&self.sub) {
            MUTE.store(true, Relaxed);
            let n = if long > 0 { (long * self.rate as i64 / SECOND).clamp(1, self.rate as i64) } else { 512 };
            let long = if long > 0 { long } else { self.time(n) };
            return self.ready.push_back((at, long, vec![0.0; n as usize * self.channels]));
        }
        // the film was moved, or a piece of it is missing
        let here = self.base.map(|b| b + self.time(self.taken));
        if self.bytes.is_empty() && here.is_none_or(|h| (h - at).abs() > SECOND / 20) {
            (self.base, self.taken, self.given) = (Some(at), 0, 0);
        }
        self.bytes.extend_from_slice(more);
        let bytes = std::mem::take(&mut self.bytes);
        let mut i = 0;
        while i + 8 <= bytes.len() {
            match filmcraft_ac3::parse_header(&bytes[i..]) {
                Ok(h) if h.frame_bytes >= 8 => {
                    let Some(frame) = bytes.get(i..i + h.frame_bytes) else { break };
                    if h.is_primary() {
                        self.mode = (h.acmod, h.lfeon);
                        self.taken += h.samples() as i64;
                    }
                    if h.is_eac3() {
                        self.plus(frame)
                    } else {
                        self.plain(frame, h.samples())
                    }
                    i += h.frame_bytes;
                }
                _ => i += 1,
            }
        }
        self.bytes = bytes[i.min(bytes.len())..].to_vec();
        if self.bytes.len() > 1 << 16 {
            self.bytes.clear();
        }
    }

    fn plain(&mut self, frame: &[u8], n: usize) {
        match self.plain.get_or_insert_default().decode(frame) {
            Ok(d) => {
                let c = d.channels;
                let n = c.iter().map(Vec::len).min().unwrap_or(0);
                self.give(n, c.len(), |ch, i| c[ch][i]);
            }
            Err(_) => self.give(n, 0, |_, _| 0.0), // keeps the place
        }
    }

    fn plus(&mut self, frame: &[u8]) {
        if self.plus.is_none() {
            let mut p = CodecParameters::audio(CodecId::new("eac3"));
            p.sample_format = Some(SampleFormat::F32);
            // of 7.1 only its whole core in 5.1: the rest comes in an order that is not ours
            p.channels = Some(6);
            if cfg!(test) {
                p.options.insert("crc", "false"); // or broken frames would not even be looked at
            }
            let mut all = CodecRegistry::new();
            oxideav_ac3::register_codecs(&mut all);
            self.plus = all.first_decoder(&p).ok();
        }
        let Some(d) = &mut self.plus else { return };
        let _ = d.send_packet(&Packet::new(0, TimeBase::new(1, 48_000), frame.to_vec()));
        let mut got = vec![];
        while let Ok(f) = d.receive_frame() {
            if let Frame::Audio(f) = f {
                got.push(f);
            }
        }
        for f in got {
            let n = f.samples as usize;
            let Some(b) = f.data.first().filter(|_| n > 0) else { continue };
            let c = b.len() / 4 / n;
            let one =
                |ch: usize, i: usize| f32::from_le_bytes(b[(i * c + ch) * 4..][..4].try_into().unwrap_or_default());
            self.give(n, c, one);
        }
        // what it could not decode is a gap, or all after it would come too early
        if self.taken - self.given > self.rate as i64 / 2 {
            self.given = self.taken;
        }
    }

    fn output(&self, channels: usize) -> Result<IMFMediaType> {
        unsafe {
            let t = MFCreateMediaType()?;
            let block = channels as u32 * 4;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
            t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels as u32)?;
            t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, self.rate)?;
            t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32)?;
            t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block)?;
            t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, block * self.rate)?;
            t.SetUINT32(&MF_MT_AUDIO_CHANNEL_MASK, if channels == 6 { 0x3F } else { 3 })?;
            t.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
            Ok(t)
        }
    }
}

#[implement(IMFTransform)]
struct Transform(Mutex<State>);

impl Transform {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn only(stream: u32) -> Result<()> {
    if stream == 0 { Ok(()) } else { Err(MF_E_INVALIDSTREAMNUMBER.into()) }
}

const TEST: u32 = MFT_SET_TYPE_TEST_ONLY.0 as u32;

impl IMFTransform_Impl for Transform_Impl {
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
        let sub = DOLBY.iter().chain(&SILENT).nth(i as usize).ok_or(MF_E_NO_MORE_TYPES)?;
        unsafe {
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            t.SetGUID(&MF_MT_SUBTYPE, sub)?;
            Ok(t)
        }
    }
    fn GetOutputAvailableType(&self, n: u32, i: u32) -> Result<IMFMediaType> {
        only(n)?;
        let s = self.state();
        let from = s.from.as_ref().ok_or(MF_E_TRANSFORM_TYPE_NOT_SET)?;
        let many = unsafe { from.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.unwrap_or(2) > 2;
        match (many, i) {
            (true, 0) => s.output(6),
            (true, 1) | (false, 0) => s.output(2),
            _ => Err(MF_E_NO_MORE_TYPES.into()),
        }
    }
    fn SetInputType(&self, n: u32, t: Ref<IMFMediaType>, flags: u32) -> Result<()> {
        only(n)?;
        let mut s = self.state();
        let Some(t) = t.as_ref() else {
            if flags & TEST == 0 {
                (s.from, s.to) = (None, None);
                s.clear();
            }
            return Ok(());
        };
        let sub = unsafe { t.GetGUID(&MF_MT_SUBTYPE)? };
        if !DOLBY.contains(&sub) && !SILENT.contains(&sub) {
            return Err(MF_E_INVALIDMEDIATYPE.into());
        }
        if flags & TEST == 0 {
            s.clear();
            s.sub = sub;
            let rate = unsafe { t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.unwrap_or(0);
            s.rate = if (8_000..=192_000).contains(&rate) { rate } else { 48_000 };
            s.to = None;
            s.from = Some(t.clone());
        }
        Ok(())
    }
    fn SetOutputType(&self, n: u32, t: Ref<IMFMediaType>, flags: u32) -> Result<()> {
        only(n)?;
        let mut s = self.state();
        let Some(t) = t.as_ref() else {
            if flags & TEST == 0 {
                s.to = None;
            }
            return Ok(());
        };
        if s.from.is_none() {
            return Err(MF_E_TRANSFORM_TYPE_NOT_SET.into());
        }
        let n = |k| unsafe { t.GetUINT32(k) }.unwrap_or(0);
        let channels = n(&MF_MT_AUDIO_NUM_CHANNELS);
        let good = unsafe { t.GetGUID(&MF_MT_SUBTYPE) }.is_ok_and(|g| g == MFAudioFormat_Float)
            && matches!(channels, 2 | 6)
            && n(&MF_MT_AUDIO_SAMPLES_PER_SECOND) == s.rate;
        if !good {
            return Err(MF_E_INVALIDMEDIATYPE.into());
        }
        if flags & TEST == 0 {
            s.channels = channels as usize;
            s.to = Some(t.clone());
        }
        Ok(())
    }
    fn GetInputCurrentType(&self, n: u32) -> Result<IMFMediaType> {
        only(n)?;
        self.state().from.clone().ok_or(MF_E_TRANSFORM_TYPE_NOT_SET.into())
    }
    fn GetOutputCurrentType(&self, n: u32) -> Result<IMFMediaType> {
        only(n)?;
        self.state().to.clone().ok_or(MF_E_TRANSFORM_TYPE_NOT_SET.into())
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
            self.state().clear();
        }
        Ok(())
    }
    fn ProcessInput(&self, n: u32, sample: Ref<IMFSample>, _: u32) -> Result<()> {
        only(n)?;
        let sample = sample.ok()?;
        let mut s = self.state();
        if s.to.is_none() {
            return Err(MF_E_TRANSFORM_TYPE_NOT_SET.into());
        }
        if !s.ready.is_empty() {
            return Err(MF_E_NOTACCEPTING.into());
        }
        unsafe {
            let at = sample.GetSampleTime().unwrap_or_else(|_| s.base.unwrap_or(0) + s.time(s.taken));
            let long = sample.GetSampleDuration().unwrap_or(0);
            let b = sample.ConvertToContiguousBuffer()?;
            let (mut p, mut len) = (std::ptr::null_mut(), 0);
            b.Lock(&mut p, None, Some(&mut len))?;
            let bytes = if p.is_null() { vec![] } else { std::slice::from_raw_parts(p, len as usize).to_vec() };
            b.Unlock()?;
            s.take(&bytes, at, long);
        }
        Ok(())
    }
    fn ProcessOutput(&self, _: u32, count: u32, out: *mut MFT_OUTPUT_DATA_BUFFER, status: *mut u32) -> Result<()> {
        if count != 1 || out.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let (at, long, data) = self.state().ready.pop_front().ok_or(MF_E_TRANSFORM_NEED_MORE_INPUT)?;
        unsafe {
            let len = size_of_val(&data[..]) as u32;
            let b = MFCreateMemoryBuffer(len.max(1))?;
            let mut p = std::ptr::null_mut();
            b.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr().cast(), p, len as usize);
            b.Unlock()?;
            b.SetCurrentLength(len)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&b)?;
            sample.SetSampleTime(at)?;
            sample.SetSampleDuration(long)?;
            let out = &mut *out;
            out.pSample = ManuallyDrop::new(Some(sample));
            out.dwStatus = 0;
            if !status.is_null() {
                *status = 0;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_find_their_place() {
        assert_eq!(places((7, true)), [0, 1, 2, 3, 4, 5]);
        assert_eq!(places((2, true)), [0, 1, 3]);
        assert_eq!(places((5, false)), [0, 1, 2, BACK]);
        let s = six(&places((5, false)), |i| [0.1, 0.2, 0.3, 1.0][i]);
        assert_eq!(s, [0.1, 0.2, 0.3, 0.0, HALF, HALF]);
        // the centre is heard on both sides, and full channels together do not go beyond 1
        let all = [0, 1, 2, 3, 4, 5];
        let [l, r] = two(&[1.0; 6], &all);
        assert!((l - 1.0).abs() < 1e-6 && l == r);
        assert_eq!(two(&[0.5, -0.5, 0.0, 0.0, 0.0, 0.0], &[0, 1]), [0.5, -0.5]);
    }

    /// Bytes of a stranger must never end the player: a panic would.
    #[test]
    fn broken_frames_are_survived() {
        let mut seed = 7u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as u8
        };
        // 1536 bytes of AC-3 at 384 kbit/s, then of E-AC-3 in 5.1
        for head in [[0x0B, 0x77, 0, 0, 0x1C, 0x40, 0xE1, 0], [0x0B, 0x77, 0x02, 0xFF, 0x3F, 0x87, 0, 0]] {
            let mut s = State { sub: DOLBY[0], rate: 48_000, channels: 6, ..Default::default() };
            for i in 0..400 {
                let mut f: Vec<u8> = (0..1536).map(|_| next()).collect();
                f[..8].copy_from_slice(&head);
                f[6] = next();
                s.take(&f, i * 320_000, 320_000);
                assert!(s.ready.iter().all(|r| r.2.iter().all(|x| x.abs() <= 2.0)));
                s.ready.clear();
            }
            s.take(&[0x0B, 0x77], 0, 0);
            assert!(s.bytes.len() < 1 << 17);
        }
    }

    #[test]
    fn dts_is_silence_of_the_same_length() {
        let mut s = State { sub: MFAudioFormat_DTS, rate: 48_000, channels: 2, ..Default::default() };
        s.take(&[1, 2, 3], 5, SECOND / 100);
        assert_eq!(s.ready[0], (5, SECOND / 100, vec![0.0; 960]));
        assert!(silent() && !silent());
    }
}
