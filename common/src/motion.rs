//! One motion language for every WinRust program: three curves, a few durations, and a clock that ticks with the monitor.
//!
//! `frame(hwnd, id)` asks for ONE `WM_TIMER` with that id at the next screen refresh, like requestAnimationFrame: a handler
//! that is still moving asks again, one that has arrived simply does not. Nothing runs while nothing moves.
use std::{
    sync::{
        Condvar, LazyLock, Mutex, Once,
        atomic::{AtomicU8, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Dwm::DwmFlush,
    System::SystemInformation::GetTickCount64,
    UI::WindowsAndMessaging::{PostMessageW, SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW, WM_TIMER},
};

/// Durations, ms.
pub const TOUCH: f32 = 90.0; // the pointer arrives, a button goes down
pub const RELEASE: f32 = 160.0; // ... and leaves
pub const QUICK: f32 = 140.0; // small things: a switch, a number, a tab's content
pub const MEDIUM: f32 = 220.0; // panels, pages, a mark that slides
pub const LONG: f32 = 320.0; // charts filling, the whole bar
pub const OUT: f32 = 150.0; // whatever opened in MEDIUM closes in this
pub const OUT_LONG: f32 = 220.0;

/// A cubic-bezier easing: y at time `t` (both 0..1), the same numbers as CSS.
pub fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let at = |a: f32, b: f32, u: f32| ((1.0 - 3.0 * b + 3.0 * a) * u + (3.0 * b - 6.0 * a)) * u * u + 3.0 * a * u;
    // x(u) only ever grows, so halving always lands; 20 halvings are exact to a millionth
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..20 {
        let mid = (lo + hi) / 2.0;
        if at(x1, x2, mid) < t { lo = mid } else { hi = mid }
    }
    at(y1, y2, (lo + hi) / 2.0)
}

/// "Lâmina": something already on screen changes place, size or colour.
pub fn blade(t: f32) -> f32 {
    bezier(0.2, 0.0, 0.0, 1.0, t)
}

/// Something new arrives: quick start, long soft landing.
pub fn enter(t: f32) -> f32 {
    bezier(0.05, 0.7, 0.1, 1.0, t)
}

/// Something leaves.
pub fn leave(t: f32) -> f32 {
    bezier(0.3, 0.0, 1.0, 1.0, t)
}

/// Progress 0..1 of an animation that started at `t0` (`now()` ms), `delay` ms late, over `len` ms.
pub fn progress(t0: u64, delay: f32, len: f32) -> f32 {
    if !enabled() {
        return 1.0;
    }
    ((now().saturating_sub(t0) as f32 - delay) / len).clamp(0.0, 1.0)
}

/// One step of a 0..1 level gliding to `target`: `dt` ms passed, the whole way takes `up` ms up and `down` ms down.
pub fn step(v: f32, target: f32, dt: f32, up: f32, down: f32) -> f32 {
    if !enabled() {
        return target;
    }
    if v < target { (v + dt / up).min(target) } else { (v - dt / down).max(target) }
}

/// Milliseconds since Windows started, true to the millisecond. `GetTickCount64` moves in 16 ms jumps, far too coarse for a
/// 144 or 180 Hz screen; this one starts from it and may be compared with it.
pub fn now() -> u64 {
    static START: LazyLock<(Instant, u64)> = LazyLock::new(|| (Instant::now(), unsafe { GetTickCount64() }));
    START.1 + START.0.elapsed().as_millis() as u64
}

static ON: AtomicU8 = AtomicU8::new(1);
static ON_AT: AtomicU64 = AtomicU64::new(0);

/// Windows' "animation effects" switch. Asked again at most once a second.
pub fn enabled() -> bool {
    let t = now();
    if ON_AT.load(Relaxed) == 0 || t.saturating_sub(ON_AT.load(Relaxed)) > 1000 {
        let mut on = 1i32;
        unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&mut on as *mut i32).cast(), 0) };
        ON.store((on != 0) as u8, Relaxed);
        ON_AT.store(t.max(1), Relaxed);
    }
    ON.load(Relaxed) != 0
}

thread_local! {
    /// Set by `Slide`, `hover` and `level` while something still moves. A painter clears it first and asks for a `frame` if it is set at the end.
    pub static BUSY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LEVELS: std::cell::RefCell<Vec<(i32, f32, u64)>> = const { std::cell::RefCell::new(Vec::new()) }; // (key, 0..1, when counted)
}

/// A number that glides to wherever it is sent (the mark of a rail, the rail's width). The first value is simply taken.
#[derive(Clone, Copy, Default)]
pub struct Slide {
    from: f32,
    to: f32,
    t0: u64,
    set: bool,
}
impl Slide {
    pub const NEW: Slide = Slide { from: 0.0, to: 0.0, t0: 0, set: false };
    /// Did it move within the last moments?
    pub fn moving(&self) -> bool {
        self.t0 != 0 && now().saturating_sub(self.t0) < 500
    }

    pub fn to(&mut self, v: f32, len: f32) -> f32 {
        let at = |s: &Slide| slid(s.from, s.to, blade(progress(s.t0, 0.0, len)));
        if !self.set {
            *self = Slide { from: v, to: v, t0: 0, set: true };
        }
        if self.to != v {
            *self = Slide { from: at(self), to: v, t0: now(), set: true };
        }
        let x = at(self);
        if x != self.to {
            BUSY.set(true);
        }
        x
    }

    /// `to`, but a step shorter than `least` is simply taken: nobody sees it move, and gliding there repaints the window at
    /// every refresh of the screen.
    pub fn to_far(&mut self, v: f32, len: f32, least: f32) -> f32 {
        let still = progress(self.t0, 0.0, len) >= 1.0;
        if self.set && still && (v - self.to).abs() < least {
            *self = Slide { from: v, to: v, t0: 0, set: true };
        }
        self.to(v, len)
    }
}

/// `k` (0..1) of the way. The end is `to` itself: `from + (to - from)` may round to its neighbour, and a glide that never
/// quite arrives asks for frames for ever.
fn slid(from: f32, to: f32, k: f32) -> f32 {
    if k >= 1.0 { to } else { from + (to - from) * k }
}

/// A list under the wheel: it runs after the place it is sent to, the faster the further away. Unlike a `Slide`, it does not
/// start anew at every notch, so a quick roll is one even movement.
#[derive(Clone, Copy, Default)]
pub struct Chase {
    at: f32,
    t: Option<Instant>,
}
impl Chase {
    pub const NEW: Chase = Chase { at: 0.0, t: None };

    pub fn to(&mut self, v: f32) -> f32 {
        let new = Instant::now();
        self.at = match self.t.replace(new) {
            // after a rest the first step is a short one
            Some(t) if enabled() => chased(self.at, v, (new - t).as_secs_f32().min(0.016) * 1000.0),
            _ => v,
        };
        if self.at != v {
            BUSY.set(true);
        }
        self.at
    }
}

/// `ms` later on the way from `at` to `v`.
fn chased(at: f32, v: f32, ms: f32) -> f32 {
    let x = v + (at - v) * (-ms / 45.0).exp();
    if (v - x).abs() < 0.5 { v } else { x }
}

#[test]
fn a_chase_arrives_and_never_passes() {
    let (mut at, mut n) = (0.0, 0);
    while at != 900.0 {
        let next = chased(at, 900.0, 5.6);
        assert!(next > at && next <= 900.0);
        (at, n) = (next, n + 1);
    }
    assert!((30..90).contains(&n), "{n} frames");
    assert_eq!(chased(100.0, 0.0, 1e6), 0.0);
}

fn glide(key: i32, on: bool, up: f32, down: f32, first: f32, keep: bool) -> f32 {
    let (t, to) = (now(), if on { 1.0 } else { 0.0 });
    LEVELS.with_borrow_mut(|v| {
        let i = match v.iter().position(|e| e.0 == key) {
            Some(i) => i,
            None if first == to && !keep => return to,
            None => {
                v.push((key, first, t));
                v.len() - 1
            }
        };
        v[i].1 = step(v[i].1, to, t.saturating_sub(v[i].2).min(50) as f32, up, down);
        v[i].2 = t;
        let x = v[i].1;
        if x != to {
            BUSY.set(true)
        } else if !on && !keep {
            v.swap_remove(i);
        }
        blade(x)
    })
}

/// How lit the thing called `key` is, 0..1: it lights in TOUCH when the pointer arrives and fades in RELEASE when it leaves.
pub fn hover(key: i32, on: bool) -> f32 {
    glide(key, on, TOUCH, RELEASE, 0.0, false)
}

/// A state, 0..1, gliding in QUICK when it changes; drawn for the first time it is simply there.
pub fn level(key: i32, on: bool) -> f32 {
    glide(key, on, QUICK, QUICK, if on { 1.0 } else { 0.0 }, true)
}

/// Forgets the states whose key `f` picks: the next `level` of each is simply taken (another page reuses the keys).
pub fn forget(f: impl Fn(i32) -> bool) {
    LEVELS.with_borrow_mut(|v| v.retain(|e| !f(e.0)));
}

static WANT: Mutex<Vec<(isize, usize)>> = Mutex::new(Vec::new()); // (window, timer id) waiting for the next refresh
static WAKE: Condvar = Condvar::new();

/// One `WM_TIMER` with this `id` at the next screen refresh. Asking twice before it comes still gives one.
pub fn frame(hwnd: HWND, id: usize) {
    static CLOCK: Once = Once::new();
    CLOCK.call_once(|| drop(std::thread::Builder::new().name("frames".into()).stack_size(64 * 1024).spawn(clock)));
    let key = (hwnd as isize, id);
    let mut want = WANT.lock().unwrap();
    if !want.contains(&key) {
        want.push(key);
        WAKE.notify_one();
    }
}

/// Takes back a `frame` that has not come yet (one already in the message queue still arrives).
pub fn cancel(hwnd: HWND, id: usize) {
    WANT.lock().unwrap().retain(|k| *k != (hwnd as isize, id));
}

fn clock() {
    loop {
        {
            let mut want = WANT.lock().unwrap();
            while want.is_empty() {
                want = WAKE.wait(want).unwrap();
            }
        }
        let t = Instant::now();
        // waits for the refresh; with the screen off or over some remote sessions it fails or returns at once
        if unsafe { DwmFlush() } != 0 || t.elapsed() < Duration::from_micros(300) {
            std::thread::sleep(Duration::from_millis(8));
        }
        for (h, id) in std::mem::take(&mut *WANT.lock().unwrap()) {
            unsafe { PostMessageW(h as HWND, WM_TIMER, id, 0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_start_at_0_end_at_1_and_never_go_back() {
        for f in [blade, enter, leave] {
            assert_eq!((f(0.0), f(1.0), f(-1.0), f(2.0)), (0.0, 1.0, 0.0, 1.0));
            let v: Vec<f32> = (0..=100).map(|i| f(i as f32 / 100.0)).collect();
            assert!(v.windows(2).all(|w| w[1] >= w[0] - 1e-4));
        }
        assert!((bezier(0.25, 0.1, 0.25, 1.0, 0.5) - 0.8024).abs() < 0.001); // CSS "ease"
        assert!(enter(0.3) > 0.8 && leave(0.3) < 0.2);
    }

    #[test]
    fn step_takes_its_time_and_stops_on_target() {
        if !enabled() {
            return;
        }
        assert_eq!(step(0.0, 1.0, 45.0, 90.0, 160.0), 0.5);
        assert_eq!(step(0.9, 1.0, 45.0, 90.0, 160.0), 1.0);
        assert_eq!(step(1.0, 0.0, 80.0, 90.0, 160.0), 0.5);
    }

    #[test]
    fn a_slide_arrives_from_any_percent_to_any_other() {
        for (a, b) in (0..=100).flat_map(|a| (0..=100).map(move |b| (a as f32 / 100.0, b as f32 / 100.0))) {
            assert_eq!(slid(a, b, blade(1.0)), b);
        }
    }

    #[test]
    fn a_short_step_is_taken_a_long_one_glides() {
        if !enabled() {
            return;
        }
        let mut s = Slide::NEW;
        assert_eq!(s.to_far(0.50, LONG, 0.03), 0.50);
        BUSY.set(false);
        assert_eq!(s.to_far(0.51, LONG, 0.03), 0.51);
        assert!(!BUSY.get());
        assert!(s.to_far(0.90, LONG, 0.03) < 0.90);
        assert!(BUSY.take());
        assert!(s.to_far(0.91, LONG, 0.03) < 0.90); // on its way already: it goes on from where it is
    }

    #[test]
    fn clock_agrees_with_windows() {
        assert!(now().abs_diff(unsafe { GetTickCount64() }) < 50);
    }
}
