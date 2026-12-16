//! The badges apps put on their taskbar button (WhatsApp's unread count): a Store app sends them through
//! BadgeUpdateManager, and Windows keeps the last one of each app in its notification database. Explorer's taskbar draws
//! them; with ours in its place we read the same database, read-only, through the SQLite that ships with Windows.
use std::{sync::Mutex, time::Duration};
use winrust_common::wpn::{Db, path, stamp};

#[derive(Clone, Debug, PartialEq)]
pub enum Badge {
    Count(u32), // a number: drawn as is, "99+" above 99
    Glyph,      // one of the badge glyphs ("newMessage", "attention"...): drawn as a dot
}

/// (lower-case AppUserModelID, badge) of every app that has one showing.
static ALL: Mutex<Vec<(String, Badge)>> = Mutex::new(Vec::new());

/// What a badge payload (`<badge value="95"/>`) asks for; None when it clears the badge (0, "none", empty).
fn parse(xml: &str) -> Option<Badge> {
    let at = xml.find("value=")? + 6;
    let q = xml[at..].chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let v = &xml[at + 1..];
    let v = &v[..v.find(q)?];
    match v.trim() {
        "" | "none" => None,
        n => match n.parse::<u32>() {
            Ok(0) => None,
            Ok(n) => Some(Badge::Count(n)),
            Err(_) => Some(Badge::Glyph),
        },
    }
}

/// The badge of an app: `ids` are its AppUserModelIDs and package family names, lower-case.
pub fn of(ids: &[String]) -> Option<Badge> {
    let all = ALL.lock().unwrap();
    all.iter().find(|(aumid, _)| ids.iter().any(|id| matches(aumid, id))).map(|(_, b)| b.clone())
}

/// A package family also names the app inside it: "family!app" belongs to "family".
fn matches(aumid: &str, id: &str) -> bool {
    !id.is_empty() && (aumid == id || aumid.split('!').next() == Some(id))
}

/// How often the database is looked at. A folder notification is no substitute: it came up to 4 s after the write.
const EVERY: Duration = Duration::from_millis(250);

/// Follows the badges in a thread of its own for as long as the bar runs; repaints the bar when they change.
/// The database is never kept open: an idle connection stops Windows from renaming or replacing the file (sharing
/// violation), so it is opened only to read the badges after a write, and closed again at once.
pub fn watch(bar: isize) {
    std::thread::spawn(move || {
        let mut seen = None;
        loop {
            std::thread::sleep(EVERY);
            // taken before the read: a write that lands in between is seen as a change next time
            let now = path().and_then(|p| stamp(&p));
            if now.is_none() || now == seen {
                continue;
            }
            let Some(new) = Db::open().and_then(|db| badges(&db)) else {
                std::thread::sleep(Duration::from_secs(1)); // locked for a moment: `seen` stays, so it is tried again
                continue;
            };
            seen = now;
            let mut all = ALL.lock().unwrap();
            if *all != new {
                *all = new;
                drop(all);
                unsafe { windows_sys::Win32::Graphics::Gdi::InvalidateRect(bar as _, std::ptr::null(), 0) };
            }
        }
    });
}

/// None when the database cannot be read now (Windows has it locked for a moment): the last answer stays.
fn badges(db: &Db) -> Option<Vec<(String, Badge)>> {
    let sql = "select h.PrimaryId, n.Payload from Notification n join NotificationHandler h on h.RecordId = n.HandlerId \
               where n.Type = 'badge' order by n.ArrivalTime\0";
    let mut v: Vec<(String, Badge)> = Vec::new();
    db.each(sql, |st| {
        let (Some(id), Some(xml)) = (st.text(0), st.text(1)) else { return };
        let id = id.to_lowercase();
        v.retain(|(a, _)| *a != id); // the newest of an app wins
        if let Some(b) = parse(&xml) {
            v.push((id, b));
        }
    })
    .then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badge_payloads() {
        assert_eq!(parse(r#"<badge value="95"/>"#), Some(Badge::Count(95)));
        assert_eq!(parse(r#"<badge value='3'/>"#), Some(Badge::Count(3)));
        assert_eq!(parse(r#"<badge value="0"/>"#), None);
        assert_eq!(parse(r#"<badge value="none"/>"#), None);
        assert_eq!(parse(r#"<badge value="newMessage"/>"#), Some(Badge::Glyph));
        assert_eq!(parse("<badge/>"), None);
    }

    #[test]
    fn an_app_is_found_by_its_id_or_its_package() {
        assert!(matches("5319275a.whatsappdesktop_cv1g1gvanyjgm!app", "5319275a.whatsappdesktop_cv1g1gvanyjgm"));
        assert!(matches("5319275a.whatsappdesktop_cv1g1gvanyjgm!app", "5319275a.whatsappdesktop_cv1g1gvanyjgm!app"));
        assert!(!matches("5319275a.whatsappdesktop_cv1g1gvanyjgm!app", ""));
        assert!(!matches("msteams_8wekyb3d8bbwe!msteams", "5319275a.whatsappdesktop_cv1g1gvanyjgm"));
    }

    #[test]
    #[ignore]
    fn reads_the_badges_windows_keeps() {
        let db = Db::open().expect("no notification database");
        println!("{:?}", badges(&db));
        assert!(badges(&db).is_some() && stamp(&path().unwrap()).is_some());
    }
}
