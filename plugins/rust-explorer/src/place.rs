//! What a pane can show. Tabs, history and drops keep plain paths; `Place::of` is the one that knows which of them are not
//! folders on a disk, so nobody else compares addresses.
use super::*;

/// The Recycle Bin's shell address: the name of its row on the desktop.
pub const BIN: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";
/// The first page: pinned folders and what was opened last.
pub const HOME: &str = "::winrust-home";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Home,
    ThisPc,
    Folder,
    /// A .zip opened like a folder, or a folder inside it. Read-only.
    Zip,
    /// A phone or camera, or a folder on it: shell items without a path on a disk.
    Phone,
    Bin,
}

impl Place {
    /// Reads the disk only when a part of the path ends in ".zip".
    pub fn of(path: &Path) -> Place {
        if let Some(page) = page(path) {
            page
        } else if is_bin(path) {
            Place::Bin
        } else if sh::is_portable(path) {
            Place::Phone
        } else if zipx::split_zip(path).is_some() {
            Place::Zip
        } else {
            Place::Folder
        }
    }

    /// Home or This PC: no folder behind it, so nothing to paste into, create in or watch.
    pub fn is_pc(self) -> bool {
        matches!(self, Place::Home | Place::ThisPc)
    }

    /// Files can be put here, and what is here can be renamed or deleted.
    pub fn takes_files(self) -> bool {
        matches!(self, Place::Folder | Place::Phone)
    }
}

fn page(path: &Path) -> Option<Place> {
    [(HOME, Place::Home), (THIS_PC, Place::ThisPc)].into_iter().find(|(at, _)| path.as_os_str() == *at).map(|x| x.1)
}

/// `Place::of(path).is_pc()` that never reads the disk.
pub fn is_pc(path: &Path) -> bool {
    page(path).is_some()
}

/// Never reads the disk: asked for every row that is drawn.
pub fn is_bin(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == BIN)
}

/// Where the window is now. Kept from the last `load`: asking the disk again would cost a read each time.
pub fn here() -> Place {
    ST.with_borrow(|st| st.place)
}

pub fn home_label() -> &'static str {
    t!("Главная", "Home", ja: "ホーム", pt: "Início", zh: "主页", es: "Inicio", de: "Start", fr: "Accueil", tr: "Giriş", tw: "首頁", ko: "홈")
}

pub fn pc_label() -> &'static str {
    t!("Этот компьютер", "This PC", ja: "PC", pt: "Este Computador", zh: "此电脑", es: "Este equipo", de: "Dieser PC", fr: "Ce PC", tr: "Bu Bilgisayar", tw: "本機", ko: "내 PC")
}

pub fn bin_label() -> &'static str {
    t!("Корзина", "Recycle Bin", ja: "ごみ箱", pt: "Lixeira", zh: "回收站", es: "Papelera de reciclaje", de: "Papierkorb", fr: "Corbeille", tr: "Geri Dönüşüm Kutusu", tw: "資源回收筒", ko: "휴지통")
}

/// The name on a tab and in the title bar. Painted often: never reads the disk.
pub fn label(path: &Path) -> String {
    match page(path) {
        Some(Place::Home) => home_label().into(),
        Some(_) => pc_label().into(),
        _ => path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(),
    }
}

/// What the address box says.
pub fn address_text(path: &Path) -> String {
    match page(path) {
        Some(Place::Home) => String::new(),
        Some(_) => pc_label().into(),
        _ => path.to_string_lossy().into_owned(),
    }
}

pub fn up_target(path: &Path) -> Option<PathBuf> {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| path.has_root().then(|| THIS_PC.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_says_what_it_is() {
        let d = env::temp_dir().join(format!("rx-place-{}", std::process::id()));
        fs::create_dir_all(d.join("folder.zip")).unwrap();
        fs::write(d.join("a.zip"), "").unwrap();
        for (path, place) in [
            (PathBuf::from(HOME), Place::Home),
            (PathBuf::from(THIS_PC), Place::ThisPc),
            (d.join(BIN), Place::Bin),
            (Path::new(sh::PORTABLE).join("Phone"), Place::Phone),
            (d.clone(), Place::Folder),
            (d.join("folder.zip"), Place::Folder),
            (d.join("a.zip"), Place::Zip),
            (d.join(r"a.zip\inner"), Place::Zip),
        ] {
            assert_eq!(Place::of(&path), place, "{}", path.display());
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn only_folders_and_phones_take_files() {
        use Place::*;
        let takes: Vec<Place> =
            [Home, ThisPc, Folder, Zip, Phone, Bin].into_iter().filter(|p| p.takes_files()).collect();
        assert_eq!(takes, [Folder, Phone]);
    }
}
