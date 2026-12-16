//! The usage panel: what takes the memory and the processor, as a ring whose slices answer to the pointer, and how much of
//! Claude's limits is gone. It opens from the gauges on the bar. Everything here is read only while the panel is open, on its
//! own thread, with one call to Windows per look (no process is opened to be measured).
use super::*;
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::Relaxed},
    },
};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Hit {
    Tab(u8),  // 0 memory, 1 processor, 2 Claude
    Part(u8), // a slice and its row: 0..3 programs, 4 the others; on Claude's tab 0 the 5 hours, 1 the week, 2 one model's week
    Open,     // the task manager
}

pub(crate) const SIZE: (i32, i32) = (440, 608);
const CENTER: (i32, i32) = (220, 188);
const ROWS_Y: i32 = 316;
/// The memory tab has one more: what belongs to no program.
fn row_h() -> i32 {
    if TAB.get() == 0 { 34 } else { 40 }
}

thread_local! {
    static TAB: Cell<u8> = const { Cell::new(0) };
    static PIN: Cell<Option<u8>> = const { Cell::new(None) };
    static SINCE: Cell<u64> = const { Cell::new(0) }; // this tab has been up since: the ring fills from here
    static PINNED: Cell<u64> = const { Cell::new(0) };
    static SHOWN: Cell<(Option<u8>, u64)> = const { Cell::new((None, 0)) }; // what the middle says and since when
    static ENDS: RefCell<[motion::Slide; 6]> = const { RefCell::new([motion::Slide::NEW; 6]) };
    static MARK: Cell<(motion::Slide, motion::Slide)> = const { Cell::new((motion::Slide::NEW, motion::Slide::NEW)) }; // the picked tab's x and width
}

// ---------- reading ----------

#[derive(Clone, Debug, PartialEq)]
struct Prog {
    name: String,
    val: f64,    // bytes, or a share of the whole processor 0..1
    n: u32,      // processes
    top: f64,    // the largest of them
    slot: usize, // its colour: kept for as long as it stays in the list
}

#[derive(Default, Clone)]
struct Snap {
    mem: Vec<Prog>,
    programs: f64,             // every program together
    next: Option<(u32, Prog)>, // how many programs the list leaves out, and the largest of them
    kernel: f64,               // Windows' own tables (the two pools)
    total: f64,
    used: f64,
    cpu: Vec<Prog>,
    busy: f64,
    cpu_ready: bool,
}

static SNAP: Mutex<Option<Snap>> = Mutex::new(None);
static RUN: AtomicU32 = AtomicU32::new(0); // a new number stops the older reader
static WIN: AtomicIsize = AtomicIsize::new(0);
static HELD: AtomicBool = AtomicBool::new(false); // the pointer is on a program: the list must not move under it

/// The four to show. Whoever stays keeps its colour; while `held` the same four stay where they are and only their numbers change.
fn pick(prev: &[Prog], mut all: Vec<Prog>, held: bool) -> Vec<Prog> {
    if held && !prev.is_empty() {
        return prev
            .iter()
            .map(|p| {
                let now = all.iter().find(|a| a.name == p.name);
                Prog {
                    slot: p.slot,
                    name: p.name.clone(),
                    val: now.map_or(0.0, |a| a.val),
                    n: now.map_or(0, |a| a.n),
                    top: now.map_or(0.0, |a| a.top),
                }
            })
            .collect();
    }
    all.sort_by(|a, b| b.val.total_cmp(&a.val).then_with(|| a.name.cmp(&b.name)));
    all.truncate(4);
    let old = |n: &str| prev.iter().find(|p| p.name == n).map(|p| p.slot);
    let mut free: Vec<usize> = (0..4).filter(|s| !all.iter().any(|a| old(&a.name) == Some(*s))).collect();
    for a in &mut all {
        a.slot = old(&a.name).unwrap_or_else(|| free.remove(0));
    }
    all
}

/// How many of `all` the list does not show, and the largest of those.
fn left_out(all: Vec<Prog>, shown: &[Prog]) -> Option<(u32, Prog)> {
    let rest: Vec<Prog> = all.into_iter().filter(|a| !shown.iter().any(|s| s.name == a.name)).collect();
    let n = rest.len() as u32;
    rest.into_iter().max_by(|a, b| a.val.total_cmp(&b.val)).map(|p| (n, p))
}

/// The memory tab's slices after the programs of the list: the other programs, and what no program holds.
fn remainder(used: f64, programs: f64, listed: f64) -> [f64; 2] {
    [(programs.min(used) - listed).max(0.0), (used - programs.max(listed)).max(0.0)]
}

fn kernel_pools() -> f64 {
    use windows_sys::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
    unsafe {
        let mut p: PERFORMANCE_INFORMATION = zeroed();
        p.cb = size_of::<PERFORMANCE_INFORMATION>() as u32;
        if GetPerformanceInfo(&mut p, p.cb) == 0 { 0.0 } else { (p.KernelTotal * p.PageSize) as f64 }
    }
}

/// What a person calls this program: the name in its file, else the file's own without ".exe".
fn friendly(exe: &str, pid: u32) -> String {
    let low = exe.to_lowercase();
    let fixed = match low.as_str() {
        "vmmem" | "vmmemwsl" => "Linux (WSL)",
        "svchost.exe" | "services.exe" | "lsass.exe" | "csrss.exe" | "wininit.exe" | "smss.exe" | "winlogon.exe"
        | "fontdrvhost.exe" | "wmiprvse.exe" => {
            t!("Службы Windows", "Windows services", pt: "Serviços do Windows", es: "Servicios de Windows", de: "Windows-Dienste", fr: "Services Windows")
        }
        "system" | "registry" | "secure system" | "" => "Windows",
        "memory compression" => {
            t!("Сжатая память", "Compressed memory", pt: "Memória compactada", es: "Memoria comprimida", de: "Komprimierter Speicher", fr: "Mémoire compressée")
        }
        "dwm.exe" => {
            t!("Рисование экрана", "Screen drawing", pt: "Desenho da tela", es: "Dibujo de la pantalla", de: "Bildaufbau", fr: "Affichage")
        }
        "msmpeng.exe" => "Windows Defender",
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.into();
    }
    if let Some(n) = described(pid) {
        return n;
    }
    let stem = exe.strip_suffix(".exe").or(exe.strip_suffix(".EXE")).unwrap_or(exe);
    let mut c = stem.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// The description in the program's file.
fn described(pid: u32) -> Option<String> {
    use windows_sys::Win32::{Storage::FileSystem::*, System::Threading::*};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let (mut path, mut n) = ([0u16; 1024], 1023u32);
        let ok = QueryFullProcessImageNameW(h, 0, path.as_mut_ptr(), &mut n) != 0;
        CloseHandle(h);
        if !ok {
            return None;
        }
        let len = GetFileVersionInfoSizeW(path.as_ptr(), null_mut());
        if len == 0 {
            return None;
        }
        let mut data = vec![0u32; len as usize / 4 + 1];
        if GetFileVersionInfoW(path.as_ptr(), 0, len, data.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let bytes = std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), data.len() * 4);
        let units = winrust_common::proc::units_in;
        let (mut p, mut l): (*mut std::ffi::c_void, u32) = (null_mut(), 0);
        if VerQueryValueW(data.as_ptr().cast(), wide(r"\VarFileInfo\Translation").as_ptr(), &mut p, &mut l) == 0
            || l < 4
        {
            return None;
        }
        let [lang, page] = units(bytes, p, 2)[..] else { return None };
        if VerQueryValueW(
            data.as_ptr().cast(),
            wide(&format!(r"\StringFileInfo\{lang:04x}{page:04x}\FileDescription")).as_ptr(),
            &mut p,
            &mut l,
        ) == 0
            || l < 2
        {
            return None;
        }
        let s = String::from_utf16_lossy(&units(bytes, p, l));
        let s = s.split('\0').next().unwrap_or_default().trim().to_string();
        (!s.is_empty() && s.chars().count() <= 40).then_some(s)
    }
}

fn reader(run: u32) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    let mut names: HashMap<String, String> = HashMap::new();
    let mut was: HashMap<u32, u64> = HashMap::new();
    let mut smooth: HashMap<String, f64> = HashMap::new();
    let mut at = std::time::Instant::now();
    let mut round = 0;
    while RUN.load(Relaxed) == run {
        let list = winrust_common::usage::processes();
        let dt = at.elapsed().as_secs_f64().max(0.001) * 1e7 * cores;
        at = std::time::Instant::now();
        let mut by: HashMap<String, (Prog, Prog)> = HashMap::new();
        for p in list.iter().filter(|p| p.pid != 0) {
            let name = names.entry(p.exe.to_lowercase()).or_insert_with(|| friendly(&p.exe, p.pid)).clone();
            let cpu = was.get(&p.pid).map_or(0.0, |w| p.time.saturating_sub(*w) as f64 / dt);
            let new = || Prog { name: name.clone(), val: 0.0, n: 0, top: 0.0, slot: 0 };
            let e = by.entry(name.clone()).or_insert_with(|| (new(), new()));
            for (g, v) in [(&mut e.0, p.mem as f64), (&mut e.1, cpu)] {
                g.val += v;
                g.n += 1;
                g.top = g.top.max(v);
            }
        }
        let first = was.is_empty();
        was = list.iter().map(|p| (p.pid, p.time)).collect();
        let (mut mem, mut cpu): (Vec<Prog>, Vec<Prog>) = by.into_values().unzip();
        mem.retain(|p| p.name != "Windows"); // it has a slice of its own, with the memory no process holds
        let programs = mem.iter().map(|p| p.val).sum();
        if !first {
            // a program that works in bursts must not jump in and out of the list
            smooth.retain(|k, _| cpu.iter().any(|c| c.name == *k));
            for c in &mut cpu {
                let s = smooth.entry(c.name.clone()).or_insert(c.val);
                *s += (c.val - *s) * 0.4;
                c.val = *s;
            }
        }
        let mut m: MEMORYSTATUSEX = unsafe { zeroed() };
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        unsafe { GlobalMemoryStatusEx(&mut m) };
        if RUN.load(Relaxed) != run {
            break;
        }
        {
            let mut g = SNAP.lock().unwrap();
            let held = HELD.load(Relaxed);
            let old = g.take().unwrap_or_default();
            let mem_list = pick(&old.mem, mem.clone(), held);
            *g = Some(Snap {
                programs,
                next: left_out(mem, &mem_list),
                kernel: kernel_pools(),
                total: m.ullTotalPhys as f64,
                used: (m.ullTotalPhys - m.ullAvailPhys) as f64,
                busy: if first { 0.0 } else { cpu.iter().map(|c| c.val).sum::<f64>().min(1.0) },
                mem: mem_list,
                cpu: if first { Vec::new() } else { pick(&old.cpu, cpu, held) },
                cpu_ready: !first,
            });
        }
        unsafe { PostMessageW(WIN.load(Relaxed) as HWND, WM_TIMER, 2, 0) };
        round += 1;
        // the second look comes soon: the processor needs two
        for _ in 0..if round == 1 { 3 } else { 15 } {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if RUN.load(Relaxed) != run {
                return;
            }
        }
    }
}

/// The tab the next opening shows.
pub(crate) fn set_tab(t: u8) {
    TAB.set(t);
}

pub(crate) fn tab() -> u8 {
    TAB.get()
}

fn fresh() {
    PIN.set(None);
    SHOWN.set((None, 0));
    SINCE.set(motion::now());
    ENDS.set([motion::Slide::NEW; 6]);
    motion::forget(|k| (700_000..700_200).contains(&k));
}

pub(crate) fn opened(hw: HWND) {
    fresh();
    MARK.set((motion::Slide::NEW, motion::Slide::NEW));
    HELD.store(false, Relaxed);
    *SNAP.lock().unwrap() = None;
    WIN.store(hw as isize, Relaxed);
    let run = RUN.fetch_add(1, Relaxed) + 1;
    std::thread::spawn(move || reader(run));
}

pub(crate) fn closed() {
    RUN.fetch_add(1, Relaxed);
}

// ---------- the network's last minute (the quick panel draws it) ----------

#[derive(Clone, Copy, Default)]
pub(crate) struct Traffic {
    pub down: f32,
    pub up: f32,
} // megabits a second

#[derive(Default)]
struct Net {
    v: Vec<Traffic>,
    last: Option<(u64, u64, u64)>,
    card: u32,
    looks: u32,
} // last: when, bytes in, bytes out

thread_local! {
    static NET: RefCell<Net> = RefCell::new(Net::default());
}

/// Once a second: one counter of one network card.
pub(crate) fn net_tick() {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetBestInterface, GetIfEntry2, MIB_IF_ROW2};
    NET.with_borrow_mut(|n| unsafe {
        let now = motion::now();
        if n.last.is_some_and(|l| now.saturating_sub(l.0) < 900) {
            return;
        }
        if n.looks % 10 == 0 {
            let mut i = 0;
            // the card the internet goes through (an address picks the route; nothing is sent)
            if GetBestInterface(0x0808_0808, &mut i) != 0 {
                i = 0;
            }
            if i != n.card {
                n.last = None;
            }
            n.card = i;
        }
        n.looks = n.looks.wrapping_add(1);
        let mut row: MIB_IF_ROW2 = zeroed();
        row.InterfaceIndex = n.card;
        let t = if n.card != 0 && GetIfEntry2(&mut row) == 0 {
            let t = n.last.map_or(Traffic::default(), |(t0, i, o)| {
                let s = now.saturating_sub(t0).max(1) as f32 / 1000.0;
                let mb = |a: u64, b: u64| a.saturating_sub(b) as f32 * 8.0 / 1e6 / s;
                Traffic { down: mb(row.InOctets, i), up: mb(row.OutOctets, o) }
            });
            n.last = Some((now, row.InOctets, row.OutOctets));
            t
        } else {
            n.last = None;
            Traffic::default()
        };
        if n.v.len() >= 60 {
            n.v.remove(0);
        }
        n.v.push(t);
    });
}

pub(crate) fn traffic() -> Vec<Traffic> {
    NET.with_borrow(|n| n.v.clone())
}

// ---------- geometry ----------

fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
    RECT { left: sc(l), top: sc(t), right: sc(rr), bottom: sc(b) }
}

fn tabs() -> Vec<(&'static str, i32, i32)> {
    let mut v = vec![
        (t!("Память", "Memory", pt: "Memória", es: "Memoria", de: "Speicher", fr: "Mémoire"), 20, 88),
        (
            t!("Процессор", "Processor", pt: "Processador", es: "Procesador", de: "Prozessor", fr: "Processeur"),
            112,
            104,
        ),
    ];
    if opt(Opt::ClaudeWidget) != 0 {
        v.push(("Claude", 220, 76));
    }
    v
}

fn parts() -> usize {
    if TAB.get() == 2 { claude_rings().len() } else { shares().len() }
}

/// Claude's rings from the outside in: radius and width. Three when a model has a limit of its own.
fn claude_rings() -> &'static [(f32, f32)] {
    if crate::claude::usage().is_some_and(|u| u.model.is_some()) {
        &[(107.0, 14.0), (87.0, 14.0), (67.0, 14.0)]
    } else {
        &[(104.0, 18.0), (76.0, 18.0)]
    }
}

fn button() -> RECT {
    r(262, 542, 408, 574)
}

pub(crate) fn rects() -> Vec<(RECT, Hit)> {
    let mut v: Vec<(RECT, Hit)> =
        tabs().iter().enumerate().map(|(i, &(_, x, w))| (r(x, 20, x + w, 52), Hit::Tab(i as u8))).collect();
    v.extend(
        (0..parts() as i32)
            .map(|i| (r(12, ROWS_Y + row_h() * i, 428, ROWS_Y + row_h() * (i + 1) - 2), Hit::Part(i as u8))),
    );
    if TAB.get() != 2 {
        v.push((button(), Hit::Open));
    }
    v
}

/// The slices as shares 0..1 of the whole ring.
fn shares() -> Vec<f64> {
    let g = SNAP.lock().unwrap();
    let Some(s) = g.as_ref() else { return vec![] };
    let (list, whole, used) = if TAB.get() == 0 { (&s.mem, s.total, s.used) } else { (&s.cpu, 1.0, s.busy) };
    if list.is_empty() || whole <= 0.0 {
        return vec![];
    }
    let mut v: Vec<f64> = list.iter().map(|p| p.val / whole).collect();
    let listed: f64 = v.iter().sum();
    if TAB.get() == 0 {
        v.extend(remainder(used, s.programs, listed * whole).map(|b| b / whole));
    } else {
        v.push((used / whole - listed).max(0.0));
    }
    v
}

/// The slice under client point (x, y).
pub(crate) fn ring_at(x: i32, y: i32) -> Option<Hit> {
    let s = sc(100) as f32 / 100.0;
    let (dx, dy) = (x as f32 / s - CENTER.0 as f32, y as f32 / s - CENTER.1 as f32);
    let d = dx.hypot(dy);
    if TAB.get() == 2 {
        let half = claude_rings();
        let gap = (half[0].0 - half[1].0) / 2.0;
        return half.iter().position(|(rad, _)| (d - rad).abs() < gap).map(|i| Hit::Part(i as u8));
    }
    if !(74.0..122.0).contains(&d) {
        return None;
    }
    let turn = (dx.atan2(-dy) / std::f32::consts::TAU).rem_euclid(1.0) as f64; // 0 at the top, clockwise
    let mut at = 0.0;
    shares()
        .iter()
        .position(|v| {
            at += v;
            turn < at
        })
        .map(|i| Hit::Part(i as u8))
}

/// True when the panel has done its part and closes.
pub(crate) fn click(h: Hit) -> bool {
    match h {
        Hit::Tab(t) if t != TAB.get() => {
            TAB.set(t);
            fresh();
        }
        Hit::Tab(_) => {}
        Hit::Part(p) => {
            PIN.set(if PIN.get() == Some(p) { None } else { Some(p) });
            PINNED.set(motion::now());
        }
        Hit::Open => {
            unsafe { run::open_task_manager() };
            return true;
        }
    }
    false
}

// ---------- words ----------

/// "2,6", with the comma where the language writes one.
pub(crate) fn decimal(v: f64, places: usize) -> String {
    let s = format!("{v:.places$}");
    use winrust_common::Lang::*;
    if matches!(winrust_common::lang!(), En | Ja | Zh | ZhTw | Ko) { s } else { s.replace('.', ",") }
}

fn size(v: f64) -> String {
    let gb = v / (1u64 << 30) as f64;
    if gb >= 1.0 { format!("{} GB", decimal(gb, 1)) } else { format!("{} MB", (v / (1u64 << 20) as f64).round()) }
}

fn percent(v: f64) -> String {
    let p = v * 100.0;
    if p > 0.0 && p < 0.5 { "<1%".into() } else { format!("{}%", p.round()) }
}

/// Days since 1970 of a civil date.
pub(crate) fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

pub(crate) fn utc_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Seconds the local clock is ahead of UTC, now.
pub(crate) fn zone() -> i64 {
    let n = crate::rem::now();
    let local = days(n.0 as i64, n.1 as i64, n.2 as i64) * 86_400 + n.3 as i64 * 3600 + n.4 as i64 * 60;
    ((local - utc_now()) as f64 / 900.0).round() as i64 * 900
}

/// The local weekday (0 = Monday) and "HH:MM" of a moment.
pub(crate) fn local(at: i64, zone: i64) -> (usize, String) {
    let t = at + zone;
    let s = t.rem_euclid(86_400);
    ((t.div_euclid(86_400) + 3).rem_euclid(7) as usize, format!("{:02}:{:02}", s / 3600, s % 3600 / 60))
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Lasts,
    Ends(i64), // when, at this pace
    Gone,
    Early, // the window has just begun: any pace read now would be noise
}

/// Will it last? `used` 0..1 with `passed` 0..1 of the window gone, which is `len` seconds long and ends at `reset`.
fn verdict(used: f64, passed: f64, len: i64, reset: i64) -> Verdict {
    if used >= 0.995 {
        return Verdict::Gone;
    }
    if passed < 0.03 {
        return if used < 0.1 { Verdict::Lasts } else { Verdict::Early };
    }
    if used <= passed {
        return Verdict::Lasts;
    }
    Verdict::Ends(reset - len + (passed / used * len as f64) as i64)
}

// ---------- painting ----------

pub(crate) fn argb(c: u32) -> u32 {
    0xFF00_0000 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255)
}

/// One arc: `from` and `len` in turns, clockwise from the top.
unsafe fn arc(g: *mut GpGraphics, (cx, cy): (f32, f32), rad: f32, width: f32, from: f32, len: f32, color: u32) {
    if len <= 0.0 {
        return;
    }
    let mut pen: *mut GpPen = null_mut();
    GdipCreatePen1(argb(color), width, UnitPixel, &mut pen);
    GdipDrawArc(g, pen, cx - rad, cy - rad, rad * 2.0, rad * 2.0, from * 360.0 - 90.0, (len * 360.0).min(360.0));
    GdipDeletePen(pen);
}

/// The small ring of a gauge on the bar.
pub(crate) unsafe fn gauge(dc: HDC, cx: i32, cy: i32, share: f32, back: u32, ink: u32) {
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let (w, rad) = (sc(3) as f32, sc(15) as f32 / 2.0);
    let c = (cx as f32, cy as f32);
    arc(g, c, rad, w, 0.0, 1.0, back);
    arc(g, c, rad, w, 0.0, share.clamp(0.0, 1.0), ink);
    GdipDeleteGraphics(g);
}

pub(crate) unsafe fn paint(dc: HDC, over: Option<Hit>) {
    let p = pal();
    let tab = TAB.get();
    let all = tabs();
    let (_, x, w) = all[(tab as usize).min(all.len() - 1)];
    let (mut a, mut b) = MARK.get();
    let (mx, mw) = (a.to(x as f32, motion::MEDIUM), b.to(w as f32, motion::MEDIUM));
    MARK.set((a, b));
    let s = sc(100) as f32 / 100.0;
    fill(
        dc,
        RECT { left: (mx * s) as i32, top: sc(20), right: ((mx + mw) * s) as i32, bottom: sc(52) },
        p.hover,
        sc(12),
    );
    for (i, (name, x, w)) in all.iter().enumerate() {
        let on = motion::level(700_150 + i as i32, i == tab as usize);
        let h = motion::hover(700_160 + i as i32, over == Some(Hit::Tab(i as u8)));
        SelectObject(dc, fnt(14, if i == tab as usize { 600 } else { 400 }, false));
        text(dc, name, r(*x, 20, x + w, 52), mix(p.dim, p.text, on.max(h)), DT_CENTER);
    }

    let hot = match over {
        Some(Hit::Part(i)) => Some(i),
        _ => None,
    }
    .or(PIN.get());
    HELD.store(hot.is_some(), Relaxed);
    let grow = motion::enter(motion::progress(SINCE.get(), 0.0, motion::LONG));
    if grow < 1.0 {
        BUSY.set(true);
    }
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let c = (CENTER.0 as f32 * s, CENTER.1 as f32 * s);
    let quiet = motion::level(700_100, hot.is_some()); // how far the rest steps back
    if tab == 2 {
        claude_tab(dc, g, c, s, grow, hot, quiet)
    } else {
        programs_tab(dc, g, c, s, grow, hot, quiet, over)
    }
    GdipDeleteGraphics(g);
}

/// The middle of the ring: a number and what it is of. A new one comes up 4 px.
unsafe fn middle(dc: HDC, hot: Option<u8>, big: &str, small: &str) {
    if SHOWN.get().0 != hot {
        SHOWN.set((hot, motion::now()));
    }
    let e = motion::enter(motion::progress(SHOWN.get().1, 0.0, motion::QUICK));
    if e < 1.0 {
        BUSY.set(true);
    }
    let dy = ((1.0 - e) * sc(4) as f32).round() as i32;
    let put = |f: HFONT, s: &str, rc: RECT, c: u32| {
        SelectObject(dc, f);
        text(
            dc,
            s,
            RECT { top: rc.top + dy, bottom: rc.bottom + dy, ..rc },
            mix(pal().bg, c, e),
            DT_CENTER | DT_END_ELLIPSIS,
        );
    };
    let (cx, cy) = CENTER;
    put(fnt(32, 600, false), big, r(cx - 74, cy - 30, cx + 74, cy + 12), pal().text);
    put(fnt(14, 400, false), small, r(cx - 66, cy + 10, cx + 66, cy + 32), pal().dim);
}

/// A legend row: the colour, the name, a value and its share.
unsafe fn row(dc: HDC, i: usize, hot: bool, color: u32, name: &str, value: &str, share: &str) {
    let (p, y) = (pal(), ROWS_Y + row_h() * i as i32);
    let h = motion::hover(700_120 + i as i32, hot);
    let rc = r(12, y, 428, y + row_h() - 2);
    if h > 0.0 {
        fill(dc, rc, mix(p.bg, p.hover, h), sc(12));
    }
    fill(dc, r(24, y + 13, 36, y + 25), color, sc(6));
    SelectObject(dc, fnt(15, 600, false));
    text(
        dc,
        name,
        r(48, y, if value.is_empty() { 350 } else { 270 }, y + row_h() - 2),
        p.text,
        DT_LEFT | DT_END_ELLIPSIS,
    );
    SelectObject(dc, fnt(14, 400, false));
    let c = mix(p.dim, p.text, h);
    text(dc, value, r(216, y, 356, y + row_h() - 2), c, DT_RIGHT);
    text(dc, share, r(360, y, 416, y + row_h() - 2), c, DT_RIGHT);
}

unsafe fn programs_tab(
    dc: HDC,
    g: *mut GpGraphics,
    c: (f32, f32),
    s: f32,
    grow: f32,
    hot: Option<u8>,
    quiet: f32,
    over: Option<Hit>,
) {
    let (p, t) = (pal(), tok());
    let mem = TAB.get() == 0;
    let Some(snap) = SNAP.lock().unwrap().clone() else { return arc(g, c, 97.0 * s, 26.0 * s, 0.0, 1.0, t.track) };
    let list = if mem { &snap.mem } else { &snap.cpu };
    let sh = shares();
    let other = mix(p.dim, p.bg, 0.25);
    let windows = mix(p.dim, p.bg, 0.55);
    let last = |i: usize| mem && i == list.len() + 1;
    let color = |i: usize| list.get(i).map_or(if last(i) { windows } else { other }, |x| t.chart[x.slot]);
    arc(g, c, 97.0 * s, 26.0 * s, 0.0, 1.0, t.track);
    let (mut at, mut to) = (0.0f32, 0.0f32);
    let gap = 2.0 / 97.0 / std::f32::consts::TAU;
    for (i, v) in sh.iter().enumerate() {
        to += *v as f32;
        let end = ENDS.with_borrow_mut(|e| e[i.min(5)].to(to, motion::LONG)) * grow;
        let l = motion::level(700_000 + i as i32, hot == Some(i as u8));
        let col = mix(color(i), p.bg, 0.55 * quiet * (1.0 - l));
        if end - at > gap {
            arc(g, c, 97.0 * s, 27.0 * s, at, end - at, p.bg); // the gap shows the panel, not the empty track
            arc(g, c, (97.0 + 4.0 * l) * s, (26.0 + 8.0 * l) * s, at, end - at - gap, col);
        }
        at = end.max(at);
    }
    // rows
    let whole = if mem { snap.total } else { 1.0 };
    let name = |i: usize| {
        let rest = if last(i) {
            t!("Windows и драйверы", "Windows and drivers", pt: "Windows e drivers", es: "Windows y controladores", de: "Windows und Treiber", fr: "Windows et pilotes")
        } else if mem {
            t!("Остальные программы", "Other programs", pt: "Outros programas", es: "Otros programas", de: "Andere Programme", fr: "Autres programmes")
        } else {
            t!("Остальное", "Others", pt: "Outros", es: "Otros", de: "Andere", fr: "Autres")
        };
        list.get(i).map_or(rest, |x| x.name.as_str())
    };
    for (i, v) in sh.iter().enumerate() {
        row(
            dc,
            i,
            hot == Some(i as u8),
            color(i),
            name(i),
            &if mem { size(v * whole) } else { String::new() },
            &percent(*v),
        );
    }
    // the middle
    match hot.map(|i| i as usize).filter(|i| *i < sh.len()) {
        Some(i) => middle(dc, hot, &if mem { size(sh[i] * whole) } else { percent(sh[i]) }, name(i)),
        None if mem => {
            let gb = (1u64 << 30) as f64;
            let (used, total) = (decimal(snap.used / gb, 1), format!("{} GB", (snap.total / gb).ceil()));
            middle(
                dc,
                None,
                &percent(snap.used / snap.total),
                &tf!("{used} из {total}", "{used} of {total}", pt: "{used} de {total}", es: "{used} de {total}", de: "{used} von {total}", fr: "{used} sur {total}"),
            );
        }
        None if snap.cpu_ready => middle(
            dc,
            None,
            &percent(snap.busy),
            t!("в работе", "in use", pt: "em uso", es: "en uso", de: "in Benutzung", fr: "utilisé"),
        ),
        None => {}
    }
    // what the picked one is made of, else what the empty part means; the way to the task manager beside it
    let card = card();
    fill(dc, r(20, 528, 420, 588), card, sc(12));
    let words = match PIN.get().map(|i| i as usize).filter(|i| *i < sh.len()) {
        Some(i) => match list.get(i) {
            Some(x) if x.n == 1 => t!("1 процесс.", "1 process.", pt: "1 processo.", es: "1 proceso.", de: "1 Prozess.", fr: "1 processus.").to_string(),
            Some(x) => {
                let (n, top) = (x.n, if mem { size(x.top) } else { percent(x.top) });
                tf!("Процессов: {n}. Самый большой: {top}.", "{n} processes. The largest uses {top}.", pt: "{n} processos. O maior usa {top}.", es: "{n} procesos. El mayor usa {top}.", de: "{n} Prozesse. Der größte braucht {top}.", fr: "{n} processus. Le plus gros utilise {top}.")
            }
            None if last(i) => {
                let k = size(snap.kernel);
                tf!("Ядро: {k}. Остальное: драйверы, видео и общий код.", "Kernel: {k}. The rest: drivers, video and shared code.", pt: "Núcleo: {k}. O resto é driver, vídeo e código dividido.", es: "Núcleo: {k}. El resto: controladores, vídeo y código común.", de: "Kernel: {k}. Der Rest: Treiber, Grafik, geteilter Code.", fr: "Noyau : {k}. Le reste : pilotes, vidéo, code partagé.")
            }
            None if mem && snap.next.is_some() => {
                let (n, name, val) = snap.next.as_ref().map(|(n, p)| (*n, p.name.as_str(), size(p.val))).unwrap();
                tf!("Программ: {n}. Крупнейшая: {name}, {val}.", "{n} programs. The largest: {name}, {val}.", pt: "{n} programas. O maior: {name}, {val}.", es: "{n} programas. El mayor: {name}, {val}.", de: "{n} Programme. Das größte: {name}, {val}.", fr: "{n} programmes. Le plus gros : {name}, {val}.")
            }
            None => t!("Все остальные программы и сама Windows.", "Every other program and Windows itself.", pt: "Os outros programas e o próprio Windows.", es: "Los demás programas y Windows.", de: "Alle anderen Programme und Windows selbst.", fr: "Les autres programmes et Windows.").to_string(),
        },
        None if mem => {
            let free = size(snap.total - snap.used);
            tf!("Пустая часть — свободная память: {free}.", "The empty part is free memory: {free}.", pt: "A parte vazia é memória livre: {free}.", es: "La parte vacía es memoria libre: {free}.", de: "Der leere Teil ist freier Speicher: {free}.", fr: "La partie vide est la mémoire libre : {free}.")
        }
        None => t!("Пустая часть — свободный процессор.", "The empty part is idle processor.", pt: "A parte vazia é o processador parado.", es: "La parte vacía es procesador libre.", de: "Der leere Teil ist freie Leistung.", fr: "La partie vide est le processeur au repos.").to_string(),
    };
    let e = motion::enter(motion::progress(PINNED.get(), 0.0, motion::MEDIUM));
    if e < 1.0 {
        BUSY.set(true);
    }
    let dy = ((1.0 - e) * sc(8) as f32) as i32;
    para(
        dc,
        &words,
        RECT { top: sc(528) + dy, bottom: sc(588) + dy, left: sc(32), right: sc(254) },
        mix(card, p.text, e),
    );
    let b = button();
    let h = motion::hover(700_140, over == Some(Hit::Open));
    fill(dc, b, mix(mix(card, p.text, 0.07), p.active, h), sc(12));
    SelectObject(dc, fnt(14, 600, false));
    text(
        dc,
        t!("Диспетчер задач", "Task Manager", pt: "Ver no Gerenciador", es: "Administrador", de: "Task-Manager", fr: "Gestionnaire"),
        b,
        p.text,
        DT_CENTER,
    );
}

/// Up to two lines, centred in height.
unsafe fn para(dc: HDC, s: &str, rc: RECT, color: u32) {
    SelectObject(dc, fnt(14, 400, false));
    SetTextColor(dc, color);
    let w = wide(s);
    let mut m = RECT { left: 0, top: 0, right: rc.right - rc.left, bottom: 0 };
    winrust_common::text::draw_text(dc, w.as_ptr(), -1, &mut m, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
    let mut at = RECT { top: rc.top + ((rc.bottom - rc.top - m.bottom) / 2).max(0), ..rc };
    winrust_common::text::draw_text(dc, w.as_ptr(), -1, &mut at, DT_WORDBREAK | DT_NOPREFIX | DT_LEFT);
}

unsafe fn claude_tab(dc: HDC, g: *mut GpGraphics, c: (f32, f32), s: f32, grow: f32, hot: Option<u8>, quiet: f32) {
    let (p, t) = (pal(), tok());
    const HOURS: i64 = 5 * 3600;
    const WEEK: i64 = 7 * 86_400;
    let u = crate::claude::usage();
    let now = utc_now();
    let model = u.as_ref().and_then(|u| u.model.clone());
    let rings = claude_rings();
    let mut wins = vec![
        (u.as_ref().and_then(|u| u.five_hour), u.as_ref().and_then(|u| u.five_reset), HOURS),
        (u.as_ref().and_then(|u| u.weekly), u.as_ref().and_then(|u| u.weekly_reset), WEEK),
    ];
    if let Some(m) = &model {
        wins.push((Some(m.used), m.reset, WEEK));
    }
    let passed = |reset: Option<i64>, len: i64| reset.map(|r| (1.0 - (r - now) as f64 / len as f64).clamp(0.0, 1.0));
    for (i, ((used, reset, len), (rad, thick))) in wins.iter().zip(rings).enumerate() {
        let l = motion::level(700_000 + i as i32, hot == Some(i as u8));
        let width = (thick + 4.0 * l) * s;
        arc(g, c, rad * s, width, 0.0, 1.0, t.track);
        let v = ENDS.with_borrow_mut(|e| e[i].to(used.unwrap_or(0.0) as f32 / 100.0, motion::LONG)) * grow;
        arc(g, c, rad * s, width, 0.0, v.min(1.0), mix(t.chart[i], p.bg, 0.55 * quiet * (1.0 - l)));
        // the tick: how much of the time is gone
        if let Some(q) = passed(*reset, *len) {
            let a = q as f32 * std::f32::consts::TAU;
            let (dx, dy) = (a.sin(), -a.cos());
            let mut pen: *mut GpPen = null_mut();
            GdipCreatePen1(argb(p.text), 2.5 * s, UnitPixel, &mut pen);
            let (r0, r1) = ((rad - thick / 2.0 - 2.0) * s, (rad + thick / 2.0 + 2.0) * s);
            GdipDrawLine(g, pen, c.0 + dx * r0, c.1 + dy * r0, c.0 + dx * r1, c.1 + dy * r1);
            GdipDeletePen(pen);
        }
    }
    let five = t!("Окно 5 часов", "5-hour window", pt: "Janela de 5 horas", es: "Ventana de 5 horas", de: "5-Stunden-Fenster", fr: "Fenêtre de 5 heures");
    let week = t!("Неделя", "Week", pt: "Semana", es: "Semana", de: "Woche", fr: "Semaine");
    let name = model.map_or(String::new(), |m| m.name);
    let only = tf!("Неделя, {name}", "Week, {name} only", pt: "Semana, só {name}", es: "Semana, solo {name}", de: "Woche, nur {name}", fr: "Semaine, {name} seul");
    let z = zone();
    let pct = |v: Option<f64>| v.map_or("—".to_string(), |v| format!("{}%", v.round()));
    for (i, (used, reset, _)) in wins.iter().enumerate() {
        let when = reset.map(|r| local(r, z)).map_or(String::new(), |(d, h)| if i == 0 {
            tf!("обновится в {h}", "renews at {h}", pt: "renova às {h}", es: "se renueva a las {h}", de: "neu um {h}", fr: "renouvelé à {h}")
        } else {
            let d = fly::weekday_initials()[d];
            tf!("обновится {d}, {h}", "renews {d}, {h}", pt: "renova {d}, {h}", es: "se renueva {d}, {h}", de: "neu {d}, {h}", fr: "renouvelé {d}, {h}")
        });
        row(dc, i, hot == Some(i as u8), t.chart[i], [five, week, &only][i], &when, &pct(*used));
    }
    let i = hot.unwrap_or(if wins[0].0.is_some() { 0 } else { 1 }).min(wins.len() as u8 - 1) as usize;
    let of = [
        t!("за 5 часов", "of the 5 hours", pt: "nas 5 horas", es: "en las 5 horas", de: "in 5 Stunden", fr: "sur 5 heures"),
        t!("за неделю", "of the week", pt: "na semana", es: "en la semana", de: "in der Woche", fr: "sur la semaine"),
        &name,
    ][i];
    middle(dc, hot, &pct(wins[i].0), of);
    if u.is_none() {
        para(
            dc,
            t!("Данных пока нет. Они появятся, когда Claude Code войдёт в аккаунт.", "No numbers yet. They come once Claude Code is signed in.", pt: "Ainda sem números. Eles aparecem quando o Claude Code está conectado à sua conta.", es: "Aún sin datos. Aparecen cuando Claude Code ha iniciado sesión.", de: "Noch keine Zahlen. Sie kommen, sobald Claude Code angemeldet ist.", fr: "Pas encore de chiffres. Ils arrivent quand Claude Code est connecté."),
            r(20, 404, 420, 464),
            p.dim,
        );
        return;
    }
    // room for two: of three, the one furthest from its limit is left to its row
    let spare = if wins.len() > 2 {
        (0..wins.len()).rev().min_by(|a, b| wins[*a].0.unwrap_or(-1.0).total_cmp(&wins[*b].0.unwrap_or(-1.0)))
    } else {
        None
    };
    let top = if wins.len() > 2 { 460 } else { 434 };
    SelectObject(dc, fnt(14, 400, false));
    text(
        dc,
        t!("Черта показывает, сколько времени прошло.", "The tick shows how much of the time has gone.", pt: "O risco mostra quanto do tempo já passou.", es: "La raya muestra cuánto tiempo ha pasado.", de: "Der Strich zeigt die vergangene Zeit.", fr: "Le trait montre le temps écoulé."),
        r(20, top - 32, 420, top - 8),
        p.dim,
        DT_LEFT,
    );
    let card = card();
    for (k, (i, (used, reset, len))) in wins.iter().enumerate().filter(|(i, _)| Some(*i) != spare).enumerate() {
        let y = top + 70 * k as i32;
        fill(dc, r(20, y, 420, y + 62), card, sc(12));
        let name =
            [t!("5 часов", "5 hours", pt: "5 horas", es: "5 horas", de: "5 Stunden", fr: "5 heures"), week, &name][i];
        let (ok, head, sub) = match (used, passed(*reset, *len)) {
            (Some(u), Some(q)) => {
                let v = verdict(u / 100.0, q, *len, reset.unwrap_or(0));
                let tail = match &v {
                    Verdict::Lasts => t!("хватит", "will last", pt: "vai sobrar", es: "va a sobrar", de: "reicht", fr: "ça suffira").to_string(),
                    Verdict::Early => t!("ещё рано судить", "too early to tell", pt: "ainda é cedo para saber", es: "aún es pronto", de: "noch zu früh", fr: "trop tôt pour le dire").to_string(),
                    Verdict::Gone => t!("закончилось", "used up", pt: "acabou", es: "agotado", de: "aufgebraucht", fr: "épuisé").to_string(),
                    Verdict::Ends(at) => {
                        let (d, h) = local(*at, z);
                        if i == 0 {
                            tf!("закончится в {h}", "runs out at {h}", pt: "acaba às {h}", es: "se acaba a las {h}", de: "endet um {h}", fr: "fini à {h}")
                        } else {
                            let d = weekday(d);
                            tf!("закончится: {d}", "runs out on {d}", pt: "acaba {d}", es: "se acaba el {d}", de: "endet am {d}", fr: "fini {d}")
                        }
                    }
                };
                let (a, b) = (u.round(), (q * 100.0).round());
                (matches!(v, Verdict::Lasts | Verdict::Early), format!("{name}: {tail}"), tf!("Ушло {a}%, прошло {b}% времени.", "{a}% used with {b}% of the time gone.", pt: "Usou {a}% com {b}% do tempo já passado.", es: "Usó el {a}% con el {b}% del tiempo pasado.", de: "{a}% genutzt, {b}% der Zeit vorbei.", fr: "{a}% utilisés, {b}% du temps écoulé."))
            }
            _ => (true, format!("{name}: {}", t!("не началось", "not started", pt: "ainda não começou", es: "sin empezar", de: "nicht begonnen", fr: "pas commencé")), t!("Отсчёт начнётся с первого сообщения.", "It starts with your first message.", pt: "Começa a contar na primeira mensagem.", es: "Empieza con el primer mensaje.", de: "Beginnt mit der ersten Nachricht.", fr: "Commence au premier message.").to_string()),
        };
        SelectObject(dc, fnt(16, 400, true));
        text(
            dc,
            if ok { "\u{E73E}" } else { "\u{E7BA}" },
            r(30, y + 8, 54, y + 32),
            if ok { t.good } else { t.warn },
            DT_CENTER,
        );
        SelectObject(dc, fnt(14, 600, false));
        text(dc, &head, r(62, y + 9, 412, y + 31), p.text, DT_LEFT | DT_END_ELLIPSIS);
        SelectObject(dc, fnt(14, 400, false));
        text(dc, &sub, r(62, y + 30, 412, y + 52), p.dim, DT_LEFT | DT_END_ELLIPSIS);
    }
}

/// "na quarta": the day a limit runs out, Monday = 0.
fn weekday(d: usize) -> &'static str {
    [
        t!("понедельник", "Monday", pt: "na segunda", es: "lunes", de: "Montag", fr: "lundi"),
        t!("вторник", "Tuesday", pt: "na terça", es: "martes", de: "Dienstag", fr: "mardi"),
        t!("среда", "Wednesday", pt: "na quarta", es: "miércoles", de: "Mittwoch", fr: "mercredi"),
        t!("четверг", "Thursday", pt: "na quinta", es: "jueves", de: "Donnerstag", fr: "jeudi"),
        t!("пятница", "Friday", pt: "na sexta", es: "viernes", de: "Freitag", fr: "vendredi"),
        t!("суббота", "Saturday", pt: "no sábado", es: "sábado", de: "Samstag", fr: "samedi"),
        t!("воскресенье", "Sunday", pt: "no domingo", es: "domingo", de: "Sonntag", fr: "dimanche"),
    ][d.min(6)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str, val: f64) -> Prog {
        Prog { name: name.into(), val, n: 1, top: val, slot: 0 }
    }

    #[test]
    fn memory_slices_add_up_to_what_is_in_use() {
        // 10 in use: the list shows 4 of the programs' 7, 3 belong to no program
        assert_eq!(remainder(10.0, 7.0, 4.0), [3.0, 3.0]);
        // the counters are read one after the other: the programs may come out above the total
        assert_eq!(remainder(10.0, 11.0, 4.0), [6.0, 0.0]);
        assert_eq!(left_out(vec![p("a", 4.0), p("b", 1.0), p("c", 2.0)], &[p("a", 4.0)]), Some((2, p("c", 2.0))));
        assert_eq!(left_out(vec![p("a", 4.0)], &[p("a", 4.0)]), None);
    }

    #[test]
    fn a_program_keeps_its_colour() {
        let a = pick(&[], vec![p("a", 4.0), p("b", 3.0), p("c", 2.0), p("d", 1.0), p("e", 0.5)], false);
        assert_eq!(
            a.iter().map(|x| (x.name.as_str(), x.slot)).collect::<Vec<_>>(),
            [("a", 0), ("b", 1), ("c", 2), ("d", 3)]
        );
        // c leads now and e took a's place: b, c, d keep their colours, e gets a's
        let b = pick(&a, vec![p("b", 3.0), p("c", 9.0), p("d", 1.0), p("e", 0.5)], false);
        assert_eq!(
            b.iter().map(|x| (x.name.as_str(), x.slot)).collect::<Vec<_>>(),
            [("c", 2), ("b", 1), ("d", 3), ("e", 0)]
        );
        // held: nothing moves, a program that closed reads 0
        let c = pick(&b, vec![p("e", 50.0), p("b", 7.0)], true);
        assert_eq!(
            c.iter().map(|x| (x.name.as_str(), x.val)).collect::<Vec<_>>(),
            [("c", 0.0), ("b", 7.0), ("d", 0.0), ("e", 50.0)]
        );
    }

    #[test]
    fn the_verdict_follows_the_pace() {
        let h = 3600;
        assert_eq!(verdict(0.38, 0.63, 5 * h, 5 * h), Verdict::Lasts);
        assert_eq!(verdict(0.5, 0.25, 4 * h, 4 * h), Verdict::Ends(2 * h)); // half gone in the first hour of four
        assert_eq!(verdict(1.0, 0.5, h, h), Verdict::Gone);
        assert_eq!(verdict(0.2, 0.01, h, h), Verdict::Early);
    }

    #[test]
    fn dates() {
        assert_eq!(days(1970, 1, 1), 0);
        assert_eq!(days(2026, 12, 15), 20_802);
        assert_eq!(local(20_802 * 86_400 + 13 * 3600, -3 * 3600), (1, "10:00".into())); // a Tuesday
    }

    #[test]
    fn windows_lists_the_processes() {
        let l = winrust_common::usage::processes();
        let me = l.iter().find(|p| p.pid == std::process::id()).expect("this test is a process");
        assert!(l.len() > 10 && me.mem > 100_000 && !me.exe.is_empty());
    }
}
