//! topbar: the Tailscale widget: is this PC connected, its address, and the devices online.
//!
//! On Windows the Tailscale service connects only while a program of the signed-in user keeps a connection to it (unless
//! its "run unattended" is on), and that program is the tray app, one of the last things a sign-in starts. The bar is up
//! long before, and keeps such a connection itself: the network is there seconds after sign-in, with or without the tray
//! app. Nothing is decided here: "Disconnect" in either place is the service's own setting, and stays.
//!
//! The service answers plain HTTP on a named pipe only administrators can create, with the user it sees on the other end.
//! Read and asked on two threads of their own, never on the window's.
use super::*;
use std::{
    sync::{
        Condvar, Mutex, Once, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{ERROR_PIPE_BUSY, GetLastError, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        CreateFileW, OPEN_EXISTING, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
    },
    System::IO::CancelIoEx,
};

const PIPE: &str = r"\\.\pipe\ProtectedPrefix\Administrators\Tailscale\tailscaled";
const EVERY: Duration = Duration::from_secs(30);
const OPEN_EVERY: Duration = Duration::from_secs(3); // while its panel is open
const PATIENCE: Duration = Duration::from_secs(5);
const BIG: usize = 16 << 20; // an answer larger than this is not one

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(crate) enum State {
    #[default]
    Away, // the service does not answer
    Off,   // disconnected by the user
    Login, // it waits for a sign-in
    Starting,
    On,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub(crate) struct Device {
    pub name: String,
    pub ip: String,
    pub os: String,
    pub online: bool,
    pub exit: bool, // this PC's internet goes through it
}

#[derive(Clone, PartialEq, Debug, Default)]
pub(crate) struct Net {
    pub state: State,
    pub me: Device,
    pub devices: Vec<Device>, // the others: those online first
}

impl Net {
    pub fn online(&self) -> usize {
        self.devices.iter().filter(|d| d.online).count()
    }
}

static NET: Mutex<Option<Net>> = Mutex::new(None);
static HELD: Mutex<isize> = Mutex::new(0); // the connection that keeps the network up, while it is open
static ASK: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
static SEEN: AtomicU64 = AtomicU64::new(0); // when the panel last drew the list
static PRESSED: AtomicBool = AtomicBool::new(false); // a click on the button is on its way

fn folder() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into())).join("Tailscale")
}

pub(crate) fn installed() -> bool {
    static HERE: OnceLock<bool> = OnceLock::new();
    *HERE.get_or_init(|| folder().join("tailscaled.exe").exists())
}

/// The widget is on: it is by default on a PC with Tailscale.
pub(crate) fn wanted() -> bool {
    installed() && opt(Opt::NoTailscale) == 0
}

pub(crate) fn net() -> Option<Net> {
    NET.lock().unwrap().clone()
}

/// Starts the two threads, once. A `--preview` shows made-up devices and never talks to the service.
pub(crate) fn start() {
    if fly::PREVIEW.load(Relaxed) {
        NET.lock().unwrap().get_or_insert_with(example);
        return;
    }
    static ONCE: Once = Once::new();
    if wanted() {
        ONCE.call_once(|| {
            std::thread::spawn(hold);
            std::thread::spawn(look);
        });
    }
}

/// The panel is drawing the list: keep it fresh.
pub(crate) fn watched(now: u64) {
    if now.saturating_sub(SEEN.swap(now, Relaxed)) > OPEN_EVERY.as_millis() as u64 {
        ask();
    }
}

/// Look again now.
fn ask() {
    *ASK.0.lock().unwrap() = true;
    ASK.1.notify_all();
}

struct Pipe(windows_sys::Win32::Foundation::HANDLE);

impl Drop for Pipe {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

impl Pipe {
    /// Sends a request. HTTP/1.0: the answer comes in one piece and its end is the end of the connection.
    fn ask(verb: &str, path: &str, body: &str) -> Option<Pipe> {
        let n = body.len();
        let req = format!(
            "{verb} /localapi/v0/{path} HTTP/1.0\r\nHost: local-tailscaled.sock\r\nContent-Length: {n}\r\n\r\n{body}"
        );
        let open = || unsafe {
            // it may see who we are, never act as us
            CreateFileW(
                wide(PIPE).as_ptr(),
                0xC000_0000, // GENERIC_READ | GENERIC_WRITE
                0,
                null(),
                OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                null_mut(),
            )
        };
        unsafe {
            let mut h = open();
            // between one caller and the next the pipe is busy for a moment
            for _ in 0..100 {
                if h != INVALID_HANDLE_VALUE || GetLastError() != ERROR_PIPE_BUSY {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
                h = open();
            }
            if h == INVALID_HANDLE_VALUE {
                return None;
            }
            let (p, mut sent) = (Pipe(h), 0u32);
            let ok = WriteFile(h, req.as_ptr(), req.len() as u32, &mut sent, null_mut()) != 0;
            (ok && sent as usize == req.len()).then_some(p)
        }
    }

    /// The next bytes; empty at the end.
    fn read<'a>(&self, buf: &'a mut [u8]) -> &'a [u8] {
        let mut n = 0u32;
        let ok = unsafe { ReadFile(self.0, buf.as_mut_ptr(), buf.len() as u32, &mut n, null_mut()) } != 0;
        if ok { &buf[..n as usize] } else { &[] }
    }
}

/// One question and its whole answer, within `PATIENCE`.
fn call(verb: &str, path: &str, body: &str) -> Option<String> {
    let p = Pipe::ask(verb, path, body)?;
    let h = p.0 as isize;
    let (done, wait) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|s| {
        s.spawn(move || {
            // the scope ends, and only then the handle is closed, after this thread
            while wait.recv_timeout(PATIENCE) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                unsafe { CancelIoEx(h as _, null()) };
            }
        });
        let all = whole(&p);
        drop(done);
        all
    })
}

fn whole(p: &Pipe) -> Option<String> {
    let (mut all, mut buf) = (Vec::new(), vec![0u8; 64 << 10]);
    loop {
        let b = p.read(&mut buf);
        if b.is_empty() {
            return answer(&all);
        }
        all.extend_from_slice(b);
        if all.len() > BIG {
            return None;
        }
    }
}

/// The body of an answer that says 200.
fn answer(all: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(all);
    let (head, body) = s.split_once("\r\n\r\n")?;
    (head.split_whitespace().nth(1) == Some("200")).then(|| body.to_string())
}

/// Keeps the connection the service waits for, and looks again whenever it tells of a new state.
fn hold() {
    let mut buf = vec![0u8; 64 << 10];
    loop {
        if wanted()
            && let Some(p) = Pipe::ask("GET", "watch-ipn-bus?mask=2", "")
        {
            *HELD.lock().unwrap() = p.0 as isize;
            while wanted() {
                let b = p.read(&mut buf);
                if b.is_empty() {
                    break;
                }
                if b.windows(8).any(|w| w == b"\"State\":") {
                    ask();
                }
            }
            *HELD.lock().unwrap() = 0; // before it is closed: `look` must not cancel a handle that is no longer ours
            drop(p);
            ask();
        }
        std::thread::sleep(Duration::from_secs(2)); // the service is not up yet, or restarts
    }
}

fn look() {
    let mut last: Option<std::time::Instant> = None;
    loop {
        let asked = {
            let g = ASK.0.lock().unwrap();
            let (mut g, _) = ASK.1.wait_timeout_while(g, Duration::from_secs(1), |a| !*a).unwrap();
            std::mem::take(&mut *g)
        };
        if !wanted() {
            // switched off: end the wait of `hold`
            let h = HELD.lock().unwrap();
            if *h != 0 {
                unsafe { CancelIoEx(*h as _, null()) };
            }
            drop(h);
            *NET.lock().unwrap() = None;
            last = None;
            continue;
        }
        let open = unsafe { now_ms() }.saturating_sub(SEEN.load(Relaxed)) < 5000;
        let every = if open { OPEN_EVERY } else { EVERY };
        if asked || last.is_none_or(|t| t.elapsed() >= every) {
            let new = call("GET", "status", "").and_then(|s| parse(&s)).unwrap_or_default();
            *NET.lock().unwrap() = Some(new);
            last = Some(std::time::Instant::now());
        }
    }
}

/// What the panel's button does now.
pub(crate) fn press() {
    if fly::PREVIEW.load(Relaxed) {
        return;
    }
    let on = match net().unwrap_or_default().state {
        State::Away => return,
        State::Login => {
            // its own window has the sign-in
            winrust_common::launch::program(&folder().join("tailscale-ipn.exe").to_string_lossy());
            return;
        }
        State::Off => true,
        State::Starting | State::On => false,
    };
    if PRESSED.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        call("PATCH", "prefs", &format!("{{\"WantRunning\":{on},\"WantRunningSet\":true}}"));
        PRESSED.store(false, Relaxed);
        ask();
    });
}

/// `/localapi/v0/status`, what `tailscale status --json` prints.
fn parse(json: &str) -> Option<Net> {
    use windows::Data::Json::{JsonObject, JsonValueType};
    let o = JsonObject::Parse(&json.into()).ok()?;
    // a missing one is null, which the typed getters refuse
    let obj = |o: &JsonObject, k: &str| -> Option<JsonObject> {
        let v = o.GetNamedValue(&k.into()).ok()?;
        if v.ValueType().ok()? == JsonValueType::Object { v.GetObject().ok() } else { None }
    };
    let device = |o: &JsonObject| {
        let s = |k: &str| o.GetNamedString(&k.into()).map(|s| s.to_string()).unwrap_or_default();
        let b = |k: &str| o.GetNamedBoolean(&k.into()).unwrap_or(false);
        let ips = o.GetNamedValue(&"TailscaleIPs".into()).ok().and_then(|v| v.GetArray().ok());
        let dns = s("DNSName");
        let short = dns.split('.').next().unwrap_or_default();
        let d = Device {
            name: if short.is_empty() { s("HostName") } else { short.into() },
            ip: ips.and_then(|a| a.GetStringAt(0).ok()).map(|s| s.to_string()).unwrap_or_default(),
            os: s("OS"),
            online: b("Online"),
            exit: b("ExitNode"),
        };
        (d, dns.contains(".mullvad.ts.net"))
    };
    let state = match o.GetNamedString(&"BackendState".into()).ok()?.to_string().as_str() {
        "Running" => State::On,
        "Stopped" => State::Off,
        "NeedsLogin" | "NeedsMachineAuth" => State::Login,
        _ => State::Starting, // NoState, Starting
    };
    let mut devices = Vec::new();
    if let Some(peers) = obj(&o, "Peer") {
        for kv in peers {
            let Some(p) = kv.Value().ok().and_then(|v| v.GetObject().ok()) else { continue };
            let (d, rented) = device(&p);
            // the hundreds of exit nodes Mullvad rents out are not the user's devices, but the one in use matters
            if !rented || d.exit {
                devices.push(d);
            }
        }
    }
    devices.sort_by_key(|d| (!d.online, d.name.to_lowercase()));
    Some(Net { state, me: obj(&o, "Self").map(|s| device(&s).0).unwrap_or_default(), devices })
}

/// How the bar's pill ends: the devices online, or that there is no connection.
pub(crate) fn short(n: &Net) -> String {
    match n.state {
        State::On => n.online().to_string(),
        State::Starting => "…".into(),
        _ => "—".into(),
    }
}

pub(crate) fn says(s: State) -> &'static str {
    match s {
        State::On => t!("Подключено", "Connected", pt: "Conectado", es: "Conectado", de: "Verbunden", fr: "Connecté"),
        State::Starting => {
            t!("Подключается", "Connecting", pt: "Conectando", es: "Conectando", de: "Verbindet", fr: "Connexion en cours")
        }
        State::Off => {
            t!("Отключено", "Disconnected", pt: "Desconectado", es: "Desconectado", de: "Getrennt", fr: "Déconnecté")
        }
        State::Login => {
            t!("Нужен вход", "Sign-in needed", pt: "Precisa entrar na conta", es: "Hay que iniciar sesión", de: "Anmeldung nötig", fr: "Connexion au compte requise")
        }
        State::Away => {
            t!("Служба не отвечает", "The service does not answer", pt: "O serviço não responde", es: "El servicio no responde", de: "Der Dienst antwortet nicht", fr: "Le service ne répond pas")
        }
    }
}

pub(crate) fn tip() -> String {
    let n = net().unwrap_or_default();
    if n.state != State::On {
        return format!("Tailscale: {}", says(n.state));
    }
    let k = n.online();
    tf!("Tailscale: подключено, устройств в сети: {k}", "Tailscale: connected, devices online: {k}", pt: "Tailscale: conectado, dispositivos online: {k}", es: "Tailscale: conectado, dispositivos en línea: {k}", de: "Tailscale: verbunden, Geräte online: {k}", fr: "Tailscale : connecté, appareils en ligne : {k}")
}

/// Made-up devices for the pictures of the panel (`--preview`).
fn example() -> Net {
    let d = |name: &str, n: u8, os: &str, online: bool| Device {
        name: name.into(),
        ip: format!("100.64.0.{n}"),
        os: os.into(),
        online,
        exit: n == 4,
    };
    Net {
        state: State::On,
        me: d("pc-de-mesa", 1, "windows", true),
        devices: vec![
            d("celular", 2, "android", true),
            d("notebook", 3, "windows", true),
            d("servidor", 4, "linux", true),
            d("tablet", 5, "iOS", false),
            d("tv-da-sala", 6, "android", false),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: &str = r#"{"BackendState":"Running","Self":{"HostName":"PC","DNSName":"pc.tail1.ts.net.","OS":"windows",
        "TailscaleIPs":["100.64.0.1","fd7a::1"],"Online":true},"Peer":{
        "a":{"HostName":"x","DNSName":"zeta.tail1.ts.net.","OS":"linux","TailscaleIPs":["100.64.0.2"],"Online":true,"ExitNode":false},
        "b":{"HostName":"Fone","DNSName":"","OS":"android","TailscaleIPs":null,"Online":false},
        "c":{"HostName":"m","DNSName":"br-sao-wg-1.mullvad.ts.net.","OS":"","TailscaleIPs":["100.64.0.9"],"Online":true},
        "d":{"HostName":"y","DNSName":"alfa.tail1.ts.net.","OS":"windows","TailscaleIPs":["100.64.0.3"],"Online":true}}}"#;

    #[test]
    fn reads_the_status() {
        let n = parse(ON).unwrap();
        assert_eq!((n.state, n.me.name.as_str(), n.me.ip.as_str()), (State::On, "pc", "100.64.0.1"));
        let names: Vec<_> = n.devices.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["alfa", "zeta", "Fone"]); // online first; nobody's rented exit nodes
        assert_eq!((n.online(), short(&n)), (2, "2".to_string()));
        assert_eq!(n.devices[2].ip, "");
    }

    #[test]
    fn before_the_connection_there_are_no_devices() {
        let n = parse(r#"{"BackendState":"NoState","Self":null,"Peer":null}"#).unwrap();
        assert_eq!((n.state, n.devices.len(), short(&n)), (State::Starting, 0, "…".to_string()));
        assert_eq!(parse(r#"{"BackendState":"Stopped"}"#).unwrap().state, State::Off);
        assert_eq!(parse(r#"{"BackendState":"NeedsLogin"}"#).unwrap().state, State::Login);
        assert!(parse("<html>").is_none());
    }

    #[test]
    fn only_a_200_is_an_answer() {
        assert_eq!(answer(b"HTTP/1.0 200 OK\r\nA: b\r\n\r\n{}").as_deref(), Some("{}"));
        assert_eq!(answer(b"HTTP/1.0 401 Unauthorized\r\n\r\n{}"), None);
        assert_eq!(answer(b""), None);
    }
}
