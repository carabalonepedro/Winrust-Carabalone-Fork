//! Reads the system on a thread of its own: going through every process takes 60-150 ms, and on the window's thread that
//! was a hitch in whatever moved, once a second. The window asks, goes on drawing, and gets a message when it is done.
use crate::{perf, suspect, sys};
use std::{
    collections::HashMap,
    sync::mpsc::{Receiver, Sender, channel},
    time::Instant,
};
use sysinfo::{Networks, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// WM_TIMER id the window gets when a reading is ready.
pub const READY: usize = 79;

#[derive(Default)]
pub struct Raw {
    pub ppid: Option<u32>,
    pub name: String,
    pub exe: Option<String>,
    pub cmd: String,
    pub cpu: f32, // % of all cores together
    pub mem: u64,
    pub commit: u64,
    pub disk: u64, // bytes read and written since the last reading
    pub user: String,
    pub exists: bool, // the file it was started from is still there
}

#[derive(Default)]
pub struct Reading {
    pub dt: f64, // seconds since the one before
    pub procs: HashMap<u32, Raw>,
    pub cpu: f32,
    pub cores: Vec<f32>,
    pub brand: String,
    pub used: u64,
    pub total: u64,
    pub rx: u64, // bytes since the last reading, over all interfaces
    pub tx: u64,
    pub sample: perf::Sample,
    pub meminfo: perf::MemInfo,
    pub cpu_times: Option<sys::CpuTimes>,
    pub hung: Vec<(u32, String)>,
    // these are not read every time
    pub titles: Option<HashMap<u32, String>>,
    pub svcs: Option<Vec<sys::Svc>>,
    pub disk_total: Option<u64>,
}

pub struct Gatherer {
    ask: Sender<isize>,
    done: Receiver<Reading>,
    waiting: bool,
}

impl Gatherer {
    pub fn new() -> Gatherer {
        let (ask, asked) = channel::<isize>();
        let (send, done) = channel();
        std::thread::spawn(move || {
            crate::boost::take_over();
            let mut w = Worker::new();
            while let Ok(hwnd) = asked.recv() {
                crate::boost::read_daily();
                if send.send(w.read()).is_err() {
                    return;
                }
                if hwnd != 0 {
                    unsafe { winapi::um::winuser::PostMessageW(hwnd as _, winapi::um::winuser::WM_TIMER, READY, 0) };
                }
            }
        });
        Gatherer { ask, done, waiting: false }
    }

    /// Asks for a reading; `hwnd` gets `READY` once it can be taken. One at a time.
    pub fn ask(&mut self, hwnd: isize) {
        if !self.waiting {
            self.waiting = self.ask.send(hwnd).is_ok();
        }
    }

    pub fn take(&mut self) -> Option<Reading> {
        let r = self.done.try_recv().ok()?;
        self.waiting = false;
        Some(r)
    }

    /// Asks and waits for the answer: the first reading, before there is anything to show.
    pub fn now(&mut self) -> Option<Reading> {
        self.ask(0);
        let r = self.done.recv().ok()?;
        self.waiting = false;
        Some(r)
    }
}

struct Worker {
    sys: System,
    nets: Networks,
    perf: Option<perf::Perf>,
    users: HashMap<u32, String>,
    missing: HashMap<u32, (u8, u32)>, // times in a row its file was not there, the reading to look again at
    ticks: u32,
    prev: Instant,
}

impl Worker {
    fn new() -> Worker {
        Worker {
            sys: System::new().expect("sysinfo"),
            nets: Networks::new_with_refreshed_list().expect("сетевые интерфейсы"),
            perf: perf::Perf::new(),
            users: HashMap::new(),
            missing: HashMap::new(),
            ticks: 0,
            prev: Instant::now(),
        }
    }

    fn read(&mut self) -> Reading {
        let dt = self.prev.elapsed().as_secs_f64().clamp(0.3, 5.0);
        self.prev = Instant::now();
        self.ticks += 1;
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        let kind = ProcessRefreshKind::nothing()
            .with_cpu()
            .with_memory()
            .with_disk_usage()
            .with_exe(UpdateKind::OnlyIfNotSet)
            .with_cmd(UpdateKind::OnlyIfNotSet);
        self.sys.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
        self.nets.refresh(true);
        let cores = self.sys.cpus().len().max(1) as f32;
        // sysinfo asks each process and gets nothing from protected ones (WSL's memory was missing from the list)
        let own: HashMap<u32, u64> = winrust_common::usage::processes().into_iter().map(|u| (u.pid, u.mem)).collect();
        let (users, missing, ticks) = (&mut self.users, &mut self.missing, self.ticks);
        let procs: HashMap<u32, Raw> = self
            .sys
            .processes()
            .values()
            .map(|p| {
                let pid = p.pid().as_u32();
                let exe = p.exe().map(|e| e.display().to_string()).filter(|e| !e.is_empty());
                let look = missing.entry(pid).or_insert((0, 0));
                if ticks >= look.1 {
                    // «файла нет» подтверждаем двумя проверками подряд (через 3 такта), иначе проверяем раз в минуту
                    look.0 =
                        if exe.as_deref().is_some_and(suspect::file_missing) { look.0.saturating_add(1) } else { 0 };
                    look.1 = ticks + if look.0 == 1 { 3 } else { 60 };
                }
                let d = p.disk_usage();
                let raw = Raw {
                    ppid: p.parent().map(|x| x.as_u32()),
                    name: p.name().to_string_lossy().into_owned(),
                    exe,
                    cmd: p.cmd().iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" "),
                    cpu: p.cpu_usage() / cores,
                    mem: own.get(&pid).copied().unwrap_or_else(|| p.memory()),
                    commit: p.virtual_memory(), // sysinfo reads PrivateUsage there on Windows
                    disk: d.read_bytes + d.written_bytes,
                    user: users
                        .entry(pid)
                        .or_insert_with(|| {
                            sys::process_user(pid).unwrap_or_else(|| {
                                t!("СИСТЕМА", "SYSTEM", ja: "SYSTEM", pt: "SYSTEM", zh: "SYSTEM").into()
                            })
                        })
                        .clone(),
                    exists: look.0 < 2,
                };
                (pid, raw)
            })
            .collect();
        users.retain(|k, _| procs.contains_key(k));
        missing.retain(|k, _| procs.contains_key(k));
        let (rx, tx) = self.nets.iter().fold((0u64, 0u64), |a, (_, n)| (a.0 + n.received(), a.1 + n.transmitted()));
        Reading {
            dt,
            procs,
            cpu: self.sys.global_cpu_usage(),
            cores: self.sys.cpus().iter().map(|c| c.usage()).collect(),
            brand: self.sys.cpus().first().map_or(String::new(), |c| c.brand().to_string()),
            used: self.sys.used_memory(),
            total: self.sys.total_memory(),
            rx,
            tx,
            sample: self.perf.as_mut().map(|p| p.sample()).unwrap_or_default(),
            meminfo: perf::mem_info(),
            cpu_times: sys::cpu_times(),
            hung: sys::hung_windows(),
            titles: (ticks % 2 == 1).then(sys::window_titles),
            svcs: (ticks % 5 == 1).then(sys::services),
            disk_total: (ticks % 30 == 1).then(disk_capacity),
        }
    }
}

/// Размер системного диска, байт.
fn disk_capacity() -> u64 {
    use sysinfo::Disks;
    Disks::new_with_refreshed_list()
        .map(|d| {
            (&d).into_iter()
                .find(|x| x.mount_point().to_string_lossy().to_uppercase().starts_with("C:"))
                .map_or(0, |x| x.total_space())
        })
        .unwrap_or(0)
}
