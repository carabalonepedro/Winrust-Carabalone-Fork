//! The notifications under the calendar (#126): Windows keeps them, UserNotificationListener reads and dismisses them.
//! The calls wait, so they run in a thread; the flyout paints the last answer.
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering::Relaxed},
};
use windows::UI::Notifications::{KnownNotificationBindings, Management::UserNotificationListener, Management::UserNotificationListenerAccessStatus, NotificationKinds, UserNotification};

#[derive(Clone)]
pub struct Note {
    pub id: u32,
    pub app: String,
    pub text: String,
    pub aumid: String,  // lower-case AppUserModelID of the app that sent it
    pub family: String, // lower-case package family name, "" for an unpackaged app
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
    let texts = n.Notification()?.Visual()?.GetBinding(&KnownNotificationBindings::ToastGeneric()?)?.GetTextElements()?;
    let parts: Vec<String> = texts.into_iter().filter_map(|t| t.Text().ok().map(|s| s.to_string())).collect();
    let info = n.AppInfo();
    let app = info.as_ref().ok().and_then(|a| a.DisplayInfo().ok()).and_then(|d| d.DisplayName().ok()).map(|s| s.to_string()).unwrap_or_default();
    let aumid = info.as_ref().ok().and_then(|a| a.AppUserModelId().ok()).map(|s| s.to_string().to_lowercase()).unwrap_or_default();
    let family = info.as_ref().ok().and_then(|a| a.PackageFamilyName().ok()).map(|s| s.to_string().to_lowercase()).unwrap_or_default();
    Ok(Note { id: n.Id()?, app, text: one_line(&parts), aumid, family })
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
        unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
        if let (Some(f), Ok(l)) = (f, UserNotificationListener::Current()) {
            f(&l);
        }
        store(read().ok().flatten());
        BUSY.store(false, Relaxed);
    });
}

pub fn refresh() {
    run(None);
}

/// Keeps the new list; the bar repaints its badges when what is waiting changed.
fn store(v: Option<Vec<Note>>) {
    let ids = |l: &Option<Vec<Note>>| l.iter().flatten().map(|n| n.id).collect::<Vec<_>>();
    let mut list = LIST.lock().unwrap();
    let changed = ids(&list) != ids(&v);
    *list = v;
    drop(list);
    if changed {
        unsafe { windows_sys::Win32::Graphics::Gdi::InvalidateRect(super::BAR.load(Relaxed) as _, std::ptr::null(), 0) };
    }
}

/// How many notifications wait for an app: one of `ids` is the AppUserModelID or package family they came from.
pub fn waiting(ids: &[String]) -> usize {
    LIST.lock().unwrap().iter().flatten().filter(|n| sent_by(n, ids)).count()
}

pub fn any() -> bool {
    LIST.lock().unwrap().as_ref().is_some_and(|v| !v.is_empty())
}

fn sent_by(n: &Note, ids: &[String]) -> bool {
    ids.iter().any(|id| !id.is_empty() && (*id == n.aumid || *id == n.family))
}

/// Notifications that came since the last look, for the bar's pop-up.
pub static FRESH: Mutex<Vec<Note>> = Mutex::new(Vec::new());
static SEEN: Mutex<Option<Vec<u32>>> = Mutex::new(None);

/// What is new in `now`; the first look only remembers.
fn fresh(seen: &mut Option<Vec<u32>>, now: &[Note]) -> Vec<Note> {
    let old = seen.replace(now.iter().map(|n| n.id).collect());
    old.map(|o| now.iter().filter(|n| !o.contains(&n.id)).cloned().collect()).unwrap_or_default()
}

/// Looks for new notifications and tells the bar; nothing pops up over a game, a presentation or in quiet hours.
// shortcut: asked every 4 s; Windows gives its own event only to packaged apps
pub fn poll() {
    if BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
        if let Ok(Some(v)) = read() {
            let new = fresh(&mut SEEN.lock().unwrap(), &v);
            store(Some(v));
            let mut quns = 0;
            let free = unsafe { windows_sys::Win32::UI::Shell::SHQueryUserNotificationState(&mut quns) } < 0 || quns == 5; // QUNS_ACCEPTS_NOTIFICATIONS
            if !new.is_empty() && free {
                FRESH.lock().unwrap().extend(new.into_iter().take(ROWS));
                unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(super::BAR.load(Relaxed) as _, super::TOAST, 0, 0) };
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
        unsafe { MessageBoxW(std::ptr::null_mut(), wide(&n.text).as_ptr(), wide(&n.app).as_ptr(), MB_TOPMOST | MB_SETFOREGROUND) };
    });
}

pub fn dismiss(id: u32) {
    if let Some(v) = LIST.lock().unwrap().as_mut() {
        v.retain(|n| n.id != id); // the row goes at once; the read after corrects it
    }
    run(Some(Box::new(move |l| _ = l.RemoveNotification(id))));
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
    #[test]
    fn only_what_came_since_the_last_look_is_fresh() {
        let n = |id| super::Note { id, app: String::new(), text: String::new(), aumid: String::new(), family: String::new() };
        let ids = |v: Vec<super::Note>| v.iter().map(|n| n.id).collect::<Vec<_>>();
        let mut seen = None;
        assert!(super::fresh(&mut seen, &[n(1), n(2)]).is_empty()); // the bar just started
        assert_eq!(ids(super::fresh(&mut seen, &[n(3), n(2)])), [3]);
        assert!(super::fresh(&mut seen, &[n(2)]).is_empty());
    }

    #[test]
    fn a_note_belongs_to_its_app_by_aumid_or_package() {
        let n = super::Note { id: 1, app: "WhatsApp".into(), text: String::new(), aumid: "5319275a.whatsappdesktop_cv1g1gvanyjgm!app".into(), family: "5319275a.whatsappdesktop_cv1g1gvanyjgm".into() };
        assert!(super::sent_by(&n, &["5319275a.whatsappdesktop_cv1g1gvanyjgm".into()]));
        assert!(super::sent_by(&n, &[String::new(), "5319275a.whatsappdesktop_cv1g1gvanyjgm!app".into()]));
        assert!(!super::sent_by(&n, &[String::new(), "chrome".into()])); // an empty id matches nothing
        let plain = super::Note { family: String::new(), ..n };
        assert!(!super::sent_by(&plain, &[String::new()]));
    }

    #[test]
    fn toast_lines_become_one() {
        assert_eq!(super::one_line(&["Title".into(), "two\r\n lines".into(), String::new()]), "Title two lines");
    }
}

#[cfg(test)]
mod live {
    #[test]
    #[ignore]
    fn shows_who_sent_what_is_waiting() {
        unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
        match super::read() {
            Ok(Some(v)) => v.iter().for_each(|n| println!("{} | {} | {}", n.app, n.aumid, n.family)),
            other => println!("no access: {:?}", other.map(|o| o.is_some())),
        }
    }
}
