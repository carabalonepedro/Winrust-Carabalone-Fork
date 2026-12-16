//! The notifications under the calendar (#126): Windows keeps them, UserNotificationListener reads and dismisses them.
//! The calls wait, so they run in a thread; the flyout paints the last answer.
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering::Relaxed},
};
use windows::UI::Notifications::{
    KnownNotificationBindings, Management::UserNotificationListener, Management::UserNotificationListenerAccessStatus,
    NotificationKinds, UserNotification,
};
use winrust_common::{motion, wpn};

#[derive(Clone)]
pub struct Note {
    pub id: u32,
    pub app: String,
    pub title: String,
    pub body: String,
    pub text: String, // both, in one line
    pub at: i64,      // seconds since 1970, UTC
}

/// How many the panel shows.
pub const ROWS: usize = 3;

/// None: not read yet or Windows does not let us.
pub static LIST: Mutex<Option<Vec<Note>>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);

/// One line out of a toast's text elements.
fn one_line(parts: &[String]) -> String {
    parts.iter().flat_map(|p| p.split_whitespace()).collect::<Vec<_>>().join(" ")
}

fn note(n: &UserNotification) -> windows::core::Result<Note> {
    let texts =
        n.Notification()?.Visual()?.GetBinding(&KnownNotificationBindings::ToastGeneric()?)?.GetTextElements()?;
    let parts: Vec<String> = texts.into_iter().filter_map(|t| t.Text().ok().map(|s| s.to_string())).collect();
    let app = n
        .AppInfo()
        .and_then(|a| a.DisplayInfo())
        .and_then(|d| d.DisplayName())
        .map(|s| s.to_string())
        .unwrap_or_default();
    let at = n.CreationTime().map_or(0, |t| t.UniversalTime / 10_000_000 - 11_644_473_600);
    let title = parts.first().map(|p| one_line(std::slice::from_ref(p))).unwrap_or_default();
    Ok(Note { id: n.Id()?, app, title, body: one_line(parts.get(1..).unwrap_or_default()), text: one_line(&parts), at })
}

fn read() -> windows::core::Result<Option<Vec<Note>>> {
    let l = UserNotificationListener::Current()?;
    if l.GetAccessStatus()? != UserNotificationListenerAccessStatus::Allowed {
        return Ok(None);
    }
    let all = l.GetNotificationsAsync(NotificationKinds::Toast)?.join()?;
    let mut v: Vec<Note> = all.into_iter().filter_map(|n| note(&n).ok()).collect();
    v.reverse(); // newest first
    Ok(Some(v))
}

/// Runs `f` on the listener (if given), then reads the list again. One thread at a time.
fn run(f: Option<Box<dyn FnOnce(&UserNotificationListener) + Send>>) {
    if BUSY.swap(true, Relaxed) && f.is_none() {
        return;
    }
    std::thread::spawn(move || {
        unsafe {
            let _ =
                windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        if let (Some(f), Ok(l)) = (f, UserNotificationListener::Current()) {
            f(&l);
        }
        *LIST.lock().unwrap() = read().ok().flatten();
        BUSY.store(false, Relaxed);
    });
}

/// Made-up notifications for `--preview`: a picture of the panel shows nobody's messages.
fn sample() -> Vec<Note> {
    let now = crate::usage::utc_now();
    let n = |id, app: &str, title: &str, body: &str, ago: i64| Note {
        id,
        app: app.into(),
        title: title.into(),
        body: body.into(),
        text: format!("{title} {body}"),
        at: now - ago,
    };
    vec![
        n(1, "Chat", "Family", "Did anyone bring the charger?", 120),
        n(2, "Browser", "Download complete", "fonts-test.zip, 2.4 MB", 900),
        n(3, "Chat", "Team", "The meeting moved to 3 pm, same room as always, bring the printed pages", 1500),
        n(4, "Mail", "Revised budget", "Here is the version with the new dates.", 86_400),
        n(5, "Mail", "Invoice", "Due on Friday", 90_000),
    ]
}

pub fn refresh() {
    if crate::fly::PREVIEW.load(Relaxed) {
        LIST.lock().unwrap().get_or_insert_with(sample);
        return;
    }
    run(None);
}

/// Notifications that came since the last look, for the bar's pop-up.
pub static FRESH: Mutex<Vec<Note>> = Mutex::new(Vec::new());
/// The ones of those that no card shows: wintools is optional, and without it they go in a tip by the clock.
pub static PLAIN: Mutex<Vec<Note>> = Mutex::new(Vec::new());

/// Shows each as a card with its buttons, reply field and progress (wintools notify), oldest first. It runs with the
/// user's normal rights: what the card opens must not get the bar's. Starting a program takes a while, so from a thread.
pub fn cards(new: Vec<Note>) {
    std::thread::spawn(move || {
        let exe = std::env::var_os("ProgramFiles")
            .map(|p| std::path::PathBuf::from(p).join(r"wintools\wintools.exe"))
            .filter(|p| p.is_file());
        let shown = |n: &Note| {
            // the card reads it there; one it could not read goes in the tip
            let there = !n.title.is_empty() && wpn::toasts(Some(n.id)).is_some_and(|t| !t.is_empty());
            there
                && exe.as_ref().is_some_and(|e| {
                    winrust_common::launch::executable_args(e, &["notify", "--toast", &n.id.to_string()])
                })
        };
        let plain: Vec<Note> = new.into_iter().rev().filter(|n| !shown(n)).collect();
        if !plain.is_empty() {
            PLAIN.lock().unwrap().extend(plain.into_iter().rev());
            let bar = super::BAR.load(Relaxed) as _;
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(bar, super::TOAST_TIP, 0, 0) };
        }
    });
}

static SEEN: Mutex<Option<Vec<u32>>> = Mutex::new(None);

/// What is new in `now`; the first look only remembers.
fn fresh(seen: &mut Option<Vec<u32>>, now: &[Note]) -> Vec<Note> {
    let old = seen.replace(now.iter().map(|n| n.id).collect());
    old.map(|o| now.iter().filter(|n| !o.contains(&n.id)).cloned().collect()).unwrap_or_default()
}

/// Asking Windows for the list costs some 50 ms of processor time each time, so it is asked only for 10 s after Windows
/// wrote to its notification database, and once a minute in any case.
fn due() -> bool {
    static LAST: Mutex<Option<(Option<Vec<u8>>, u64, u64)>> = Mutex::new(None); // the file then, when it changed, when the list was asked for
    let (file, now) = (wpn::path().and_then(|p| wpn::stamp(&p)), motion::now());
    let mut last = LAST.lock().unwrap();
    let (changed, asked) = match &*last {
        Some((f, c, a)) if *f == file => (*c, *a),
        Some((_, _, a)) => (now, *a),
        None => (now, 0),
    };
    let go = now.saturating_sub(changed) < 10_000 || now.saturating_sub(asked) >= 60_000;
    *last = Some((file, changed, if go { now } else { asked }));
    go
}

/// Looks for new notifications and tells the bar; nothing pops up over a game, a presentation or in quiet hours.
// shortcut: asked every 4 s; Windows gives its own event only to packaged apps
pub fn poll() {
    if !due() {
        return;
    }
    if BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        unsafe {
            let _ =
                windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        if let Ok(Some(v)) = read() {
            let new = fresh(&mut SEEN.lock().unwrap(), &v);
            *LIST.lock().unwrap() = Some(v);
            let mut quns = 0;
            let free =
                unsafe { windows_sys::Win32::UI::Shell::SHQueryUserNotificationState(&mut quns) } < 0 || quns == 5; // QUNS_ACCEPTS_NOTIFICATIONS
            if !new.is_empty() && free && quiet().is_none() {
                FRESH.lock().unwrap().extend(new.into_iter().take(ROWS));
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                        super::BAR.load(Relaxed) as _,
                        super::TOAST,
                        0,
                        0,
                    )
                };
            }
        }
        BUSY.store(false, Relaxed);
    });
}

/// The row has room for one line: the whole text in a box (#339).
pub fn open(id: u32) {
    let Some(n) = LIST.lock().unwrap().iter().flatten().find(|n| n.id == id).cloned() else { return };
    std::thread::spawn(move || {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW};
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                wide(&n.text).as_ptr(),
                wide(&n.app).as_ptr(),
                MB_TOPMOST | MB_SETFOREGROUND,
            )
        };
    });
}

pub fn dismiss(ids: Vec<u32>) {
    if let Some(v) = LIST.lock().unwrap().as_mut() {
        v.retain(|n| !ids.contains(&n.id)); // the rows go at once; the read after corrects it
    }
    run(Some(Box::new(move |l| {
        for id in ids {
            let _ = l.RemoveNotification(id);
        }
    })));
}

/// The file that means "do not disturb", shared with WinRust's own notices (wintools notify): empty or "0" lasts until it is
/// deleted, another number is the moment it ends (seconds since 1970).
fn quiet_file() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"WinRust\notifications.quiet"))
}

/// None: notifications show. Some(0): silent until switched off. Some(t): silent until `t`.
pub fn quiet() -> Option<i64> {
    let t = std::fs::read_to_string(quiet_file()?).ok()?.trim().parse().unwrap_or(0);
    (t == 0 || t > crate::usage::utc_now()).then_some(t)
}

pub fn set_quiet(until: Option<i64>) {
    let Some(p) = quiet_file() else { return };
    match until {
        Some(t) => {
            let _ = p.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(p, t.to_string());
        }
        None => _ = std::fs::remove_file(p),
    }
}

pub fn clear() {
    let ids: Vec<u32> = LIST.lock().unwrap().as_mut().map(|v| v.drain(..).map(|n| n.id).collect()).unwrap_or_default();
    run(Some(Box::new(move |l| {
        let _ = l.ClearNotifications(); // fails for an unpackaged app like this one: they came back on the next look (#315)
        for id in ids {
            let _ = l.RemoveNotification(id);
        }
    })));
}

#[cfg(test)]
mod tests {
    /// The card (wintools notify) finds a toast in the database by the listener's id. Prints counts only.
    #[test]
    #[ignore]
    fn the_listener_and_the_database_number_alike() {
        unsafe {
            let _ =
                windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let list = super::read().unwrap().expect("not allowed to read them");
        let db = super::wpn::toasts(None).expect("the database cannot be read");
        let both = list.iter().filter(|n| db.iter().any(|t| t.id == n.id && t.xml.contains(&n.title))).count();
        println!("{} from the listener, {} in the database, {both} the same", list.len(), db.len());
    }

    /// What one look costs here: `cargo test --release -p topbar what_a_look_costs -- --ignored --nocapture`. Prints no text of them.
    #[test]
    #[ignore]
    fn what_a_look_costs() {
        use windows_sys::Win32::{
            Foundation::FILETIME,
            System::Threading::{GetCurrentProcess, GetProcessTimes},
        };
        unsafe {
            let _ =
                windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let cpu = || unsafe {
            let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut a, mut b, mut k, mut u) = (z, z, z, z);
            GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u);
            (k.dwLowDateTime as f64 + u.dwLowDateTime as f64) / 1e4
        };
        let c = cpu();
        #[allow(clippy::double_ended_iterator_last)] // all twenty reads are timed
        let n = (0..20).map(|_| super::read().ok().flatten().map_or(0, |v| v.len())).last();
        println!("{n:?} notifications, {:.1} ms of processor time a look", (cpu() - c) / 20.0);
    }

    #[test]
    fn only_what_came_since_the_last_look_is_fresh() {
        let n = |id| super::Note {
            id,
            app: String::new(),
            title: String::new(),
            body: String::new(),
            text: String::new(),
            at: 0,
        };
        let ids = |v: Vec<super::Note>| v.iter().map(|n| n.id).collect::<Vec<_>>();
        let mut seen = None;
        assert!(super::fresh(&mut seen, &[n(1), n(2)]).is_empty()); // the bar just started
        assert_eq!(ids(super::fresh(&mut seen, &[n(3), n(2)])), [3]);
        assert!(super::fresh(&mut seen, &[n(2)]).is_empty());
    }

    #[test]
    fn toast_lines_become_one() {
        assert_eq!(super::one_line(&["Title".into(), "two\r\n lines".into(), String::new()]), "Title two lines");
    }
}
