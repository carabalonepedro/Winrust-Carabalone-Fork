//! Notifications: the switches of Windows' own Settings > Notifications, without it. That page needs Explorer as the shell,
//! and lending Explorer under rs-shell makes the screen flicker and takes seconds; these are plain HKCU values the
//! notification platform reads, so nothing has to be started.
//! - all notifications: `PushNotifications\ToastEnabled`;
//! - on the lock screen and with sounds: `NOC_GLOBAL_SETTING_*` under `Notifications\Settings`;
//! - each app: `Enabled` in `Notifications\Settings\<app id>` (0 = off, missing = on), one key per app that has sent any.
use crate::sys;
use windows::{
    Win32::{
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
        UI::Shell::{FOLDERID_AppsFolder, IShellItem, KF_FLAG_DEFAULT, SHCreateItemInKnownFolder, SIGDN_NORMALDISPLAY},
    },
    core::HSTRING,
};
use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;

pub const PUSH: &str = r"Software\Microsoft\Windows\CurrentVersion\PushNotifications";
pub const SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings";

pub struct Entry {
    pub name: String,
    pub id: String,
    pub on: bool,
}

/// Every app that has a notification setting, by name.
pub fn entries() -> Vec<Entry> {
    let mut out: Vec<Entry> = sys::subkeys(HKEY_CURRENT_USER, SETTINGS)
        .into_iter()
        .filter(|id| !hidden(id))
        .map(|id| {
            let on = sys::dword(HKEY_CURRENT_USER, &format!(r"{SETTINGS}\{id}"), "Enabled") != Some(0);
            Entry { name: display_name(&id).unwrap_or_else(|| short_name(&id)), id, on }
        })
        .collect();
    out.sort_by_key(|e| e.name.to_lowercase());
    out.dedup_by(|a, b| a.id.eq_ignore_ascii_case(&b.id));
    out
}

pub fn set(id: &str, on: bool) -> bool {
    sys::set_hkcu_dword(&format!(r"{SETTINGS}\{id}"), "Enabled", u32::from(on))
}

/// Windows' own plumbing that Settings does not list either.
fn hidden(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    ["windows.systemtoast.", "windows.actioncenter.", "microsoft.windows.cortana"].iter().any(|p| id.starts_with(p))
        || id.contains("backgroundtasks")
}

/// The name the Start menu shows for an app id, from the Applications folder.
fn display_name(id: &str) -> Option<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let item: IShellItem =
            SHCreateItemInKnownFolder(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, &HSTRING::from(id)).ok()?;
        let p = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let name = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        name.filter(|n| !n.is_empty() && n != id)
    }
}

/// An app id read as a name when the shell knows none: "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App" -> "WhatsAppDesktop",
/// "Microsoft.Windows.Explorer" -> "Explorer", "C:\...\Discord.exe" -> "Discord".
pub fn short_name(id: &str) -> String {
    let base = id.rsplit(['\\', '/']).next().unwrap_or(id);
    let base = base.split('!').next().unwrap_or(base);
    let base = base.split('_').next().unwrap_or(base);
    let base = base.strip_suffix(".exe").or_else(|| base.strip_suffix(".EXE")).unwrap_or(base);
    base.rsplit('.').next().filter(|s| !s.is_empty()).unwrap_or(base).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_ids_read_as_names() {
        assert_eq!(short_name("5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App"), "WhatsAppDesktop");
        assert_eq!(short_name("Microsoft.Windows.Explorer"), "Explorer");
        assert_eq!(short_name(r"C:\Users\x\AppData\Local\Discord\app-1.0\Discord.exe"), "Discord");
        assert_eq!(short_name("Chrome"), "Chrome");
    }

    #[test]
    fn windows_plumbing_is_left_out() {
        assert!(hidden("Windows.SystemToast.Calling"));
        assert!(hidden("windows.actioncenter.quickactions"));
        assert!(!hidden("5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App"));
    }
}
