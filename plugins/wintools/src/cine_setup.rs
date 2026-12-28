//! The settings of Cine: how it looks, the Google Drive, where films lie on this computer, and the addons.
use crate::{cine_told::Size, draw, gui::*};
use windows_sys::Win32::Graphics::Gdi::{DT_CENTER, HDC};
use winrust_common::{
    style::{self, pal},
    t, tf,
};

/// A line of the page.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Set {
    Theme,
    /// Which sources come first.
    Size,
    /// The credential at Google.
    Key,
    Films,
    Series,
    /// Whether downloads go there by themselves.
    Auto,
    Leave,
    /// The folder of the films.
    Place,
    /// Back to where they lay at first.
    Home,
    Clear,
    People,
    Addons,
}

/// What there is to set, with the row each part begins at. `folders`: some of the Drive is chosen.
pub fn rows(key: bool, folders: bool, chosen: bool) -> (Vec<Set>, Vec<(usize, &'static str)>) {
    let mut all = vec![Set::Theme];
    let mut heads = vec![(0, t!("Оформление", "Appearance", pt: "Aparência"))];
    heads.push((all.len(), t!("Загрузки", "Downloads", pt: "Downloads")));
    all.push(Set::Size);
    heads.push((all.len(), t!("Google Диск", "Google Drive", pt: "Google Drive")));
    if key {
        all.extend([Set::Films, Set::Series]);
    }
    // a wrong one can be changed: as long as no folder hangs on it, or once Google refuses it
    if !key || !folders {
        all.push(Set::Key);
    }
    if folders {
        all.extend([Set::Auto, Set::Leave]);
    }
    heads.push((all.len(), t!("Кэш фильмов", "Film cache", pt: "Cache de filmes")));
    all.push(Set::Place);
    if chosen {
        all.push(Set::Home);
    }
    all.push(Set::Clear);
    heads.push((all.len(), t!("Каталог", "Catalogue", pt: "Catálogo")));
    all.extend([Set::Addons, Set::People]);
    (all, heads)
}

/// As the engine tells it.
#[derive(Clone, Default)]
pub struct Cache {
    pub path: String,
    pub chosen: bool,
    pub lost: bool,
    pub films: u64,
    pub n: u64,
    /// Bytes that wait to be sent, or are still coming.
    pub downloads: u64,
    pub free: Option<u64>,
    pub days: u64,
    pub most: u64,
}

/// "12,4 GB"
pub fn size(bytes: u64) -> String {
    if bytes < 1 << 30 {
        return format!("{} MB", bytes.div_ceil(1 << 20));
    }
    let s = format!("{:.1}", bytes as f64 / (1u64 << 30) as f64);
    format!("{} GB", s.replace('.', if winrust_common::dot!() { "." } else { "," }))
}

impl Cache {
    pub fn where_it_is(&self) -> String {
        if self.lost {
            return tf!("Папка недоступна: {}", "This folder cannot be reached: {}", pt: "Esta pasta não está acessível: {}", self.path);
        }
        match self.free {
            Some(n) => tf!("{}  ·  свободно {}", "{}  ·  {} free", pt: "{}  ·  {} livres", self.path, size(n)),
            None => self.path.clone(),
        }
    }

    pub fn how_much(&self) -> String {
        let goes = tf!("удаляется само через {} дн. или сверх {}", "goes by itself after {} days or above {}",
            pt: "some sozinho depois de {} dias ou acima de {}", self.days, size(self.most));
        let kept = (self.downloads > 0).then(|| {
            tf!("ещё {} в загрузках: они остаются, пока вы их не удалите", "{} more in the downloads, which stay until you delete them",
                pt: "mais {} nos downloads, que ficam até você apagar", size(self.downloads))
        });
        let held = if self.n == 0 {
            t!("Пусто", "Empty", pt: "Vazio").into()
        } else {
            tf!("{} (фильмов и серий: {})", "{} in {} titles", pt: "{} em {} títulos", size(self.films), self.n)
        };
        [Some(held), kept, Some(goes)].into_iter().flatten().collect::<Vec<_>>().join("  ·  ")
    }
}

// ---- light or dark ----

fn file() -> Option<std::path::PathBuf> {
    winrust_common::shared_file("cine/tema.txt")
}

const NAMES: [&str; 3] = ["", "claro", "escuro"];

/// 0 as the other programs, 1 light, 2 dark.
pub fn theme() -> usize {
    let s = file().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    NAMES.iter().position(|n| *n == s.trim()).unwrap_or(0)
}

pub fn wear(theme: usize) {
    style::lean([None, Some(true), Some(false)][theme]);
}

pub fn set_theme(h: HWND, theme: usize) {
    if let Some(f) = file() {
        let _ = f.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(f, NAMES[theme]);
    }
    wear(theme);
    // only this window
    send(h, style::msg(), 0, 0);
}

/// The engine reads it from there too, for each download.
pub fn size_wanted() -> Size {
    winrust_common::shared_file("cine").map_or(Size::default(), |home| Size::of(&home))
}

pub fn set_size(size: Size) {
    if let Some(home) = winrust_common::shared_file("cine") {
        let _ = std::fs::create_dir_all(&home);
        let _ = std::fs::write(home.join(Size::FILE), size.word());
    }
}

/// Whether something was not said yet on this computer; from now on it was.
pub fn first_time(what: &str) -> bool {
    let Some(f) = winrust_common::shared_file(&format!("cine/{what}.txt")) else { return false };
    let new = !f.exists();
    if new {
        let _ = std::fs::write(f, "");
    }
    new
}

/// The three choices at the end of their line.
pub fn chip(line: &RECT, i: usize) -> RECT {
    let (wide, right) = (px(112), line.right - px(12));
    let left = right - (3 - i as i32) * wide;
    RECT { left, right: left + wide, top: line.top + px(11), bottom: line.bottom - px(11) }
}

pub const THEMES: fn() -> [&'static str; 3] = || {
    [t!("Авто", "Automatic", pt: "Automático"), t!("Светлая", "Light", pt: "Claro"), t!("Тёмная", "Dark", pt: "Escuro")]
};

/// In the order of `Size::ALL`.
pub const SIZES: fn() -> [&'static str; 3] = || {
    [
        t!("Лучшая", "Best picture", pt: "Melhor imagem"),
        t!("Баланс", "Balanced", pt: "Equilibrado"),
        t!("Экономно", "Save space", pt: "Economizar"),
    ]
};

pub fn draw_chips(dc: HDC, line: &RECT, names: [&str; 3], now: usize) {
    let p = pal();
    let all = RECT { right: chip(line, 2).right, ..chip(line, 0) };
    draw::round(dc, &all, draw::corner(8), p.bg, None);
    for (i, name) in names.into_iter().enumerate() {
        let r = chip(line, i);
        if i == now {
            draw::round(dc, &r, draw::corner(8), p.accent, None);
        }
        let ink = if i == now { draw::on(p.accent) } else { p.dim };
        draw::text(dc, name, r, ink, &draw::ui(13, if i == now { 600 } else { 400 }), DT_CENTER | draw::ONE);
    }
}

/// Lets one of these be chosen, under `r` of the window; 0: none.
pub fn pick_from(h: HWND, items: &[Item], r: &RECT) -> usize {
    let m = popup(items);
    crate::theme::menu_bg(m);
    unsafe {
        let mut at = POINT { x: r.right, y: r.bottom };
        windows_sys::Win32::Graphics::Gdi::ClientToScreen(h, &mut at);
        let how = TPM_RIGHTALIGN | TPM_TOPALIGN | TPM_RETURNCMD | TPM_NONOTIFY;
        let n = TrackPopupMenu(m, how, at.x, at.y, 0, h, std::ptr::null());
        DestroyMenu(m);
        n as usize
    }
}

/// A folder, `initial` to begin with.
pub fn pick_folder(owner: HWND, title: &str, initial: &str) -> Option<std::path::PathBuf> {
    use windows::{
        Win32::{
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
            },
            UI::Shell::{
                FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem,
                SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
            },
        },
        core::PCWSTR,
    };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        d.SetOptions(d.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        let (title, initial) = (w(title), w(initial));
        let _ = d.SetTitle(PCWSTR(title.as_ptr()));
        if let Ok(at) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(initial.as_ptr()), None) {
            let _ = d.SetFolder(&at);
        }
        d.Show(Some(windows::Win32::Foundation::HWND(owner.cast()))).ok()?;
        let name = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok().map(Into::into);
        CoTaskMemFree(Some(name.0.cast()));
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_drive_is_only_asked_for_what_it_lacks() {
        let has = |key, folders, s| rows(key, folders, false).0.contains(&s);
        assert!(has(false, false, Set::Key) && !has(false, false, Set::Films) && !has(false, false, Set::Leave));
        assert!(has(true, false, Set::Key) && has(true, false, Set::Films));
        assert!(!has(true, true, Set::Key) && has(true, true, Set::Leave));
        assert!(has(true, true, Set::Auto) && !has(true, false, Set::Auto));
        let (all, heads) = rows(true, true, true);
        assert_eq!(
            heads.iter().map(|h| all[h.0]).collect::<Vec<_>>(),
            [Set::Theme, Set::Size, Set::Films, Set::Place, Set::Addons]
        );
        assert!(all.contains(&Set::Home));
    }

    #[test]
    fn sizes_can_be_read() {
        assert_eq!(
            (size(0), size(1 << 20), size(40 << 30)),
            ("0 MB".into(), "1 MB".into(), "40.0 GB".replace('.', if winrust_common::dot!() { "." } else { "," }))
        );
        let c = Cache { n: 2, films: 3 << 30, downloads: 1 << 30, days: 5, most: 40 << 30, ..Default::default() };
        assert_eq!(c.how_much().matches("  ·  ").count(), 2);
    }
}
