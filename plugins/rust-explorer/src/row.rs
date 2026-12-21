//! One row of a file list. Not every row is a file: what it is, the name it shows and what may be done to it are asked here.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
    /// An entry of This PC: a drive, or one of the user's own folders. Its name is its path.
    Drive,
    /// "Today", "Yesterday", ... above the rows of "Group by date".
    Heading,
    /// The Recycle Bin on the desktop.
    Bin,
}

pub struct Row {
    pub kind: Kind,
    /// The file name; a whole path for a search hit, a drive and an icon of the public desktop.
    pub name: String,
    pub size: u64,
    /// FILETIME ticks.
    pub time: u64,
    /// Index in the system image list, -1: not asked yet.
    pub icon: i32,
    /// -2 not asked, -1 asked, >=0 image-list index.
    pub thumb: i32,
    /// Online only: its contents are not on this computer.
    pub cloud: bool,
}

impl Row {
    pub fn new(kind: Kind, name: String) -> Row {
        Row { kind, name, size: 0, time: 0, icon: -1, thumb: -2, cloud: false }
    }

    pub fn entry(folder: bool, name: String) -> Row {
        Row::new(if folder { Kind::Folder } else { Kind::File }, name)
    }

    pub fn of(name: String, m: Option<&fs::Metadata>) -> Row {
        Row {
            size: m.map_or(0, |m| m.len()),
            time: m.map_or(0, |m| m.last_write_time()),
            cloud: m.is_some_and(|m| !m.is_dir() && preview::remote(m)),
            ..Row::entry(m.is_some_and(|m| m.is_dir()), name)
        }
    }

    pub fn is_dir(&self) -> bool {
        matches!(self.kind, Kind::Folder | Kind::Drive)
    }

    pub fn is_heading(&self) -> bool {
        self.kind == Kind::Heading
    }

    /// A file or folder of its own: can be cut, copied, dragged, deleted, renamed. A drive is only a destination.
    pub fn is_file_item(&self) -> bool {
        matches!(self.kind, Kind::File | Kind::Folder)
    }

    /// Files can be dropped on it.
    pub fn takes_drop(&self) -> bool {
        self.is_dir() || self.kind == Kind::Bin
    }

    /// `dir`: the folder listed. A row named by a whole path keeps it.
    pub fn path(&self, dir: &Path) -> PathBuf {
        dir.join(&self.name)
    }

    fn file_name(&self) -> &str {
        Path::new(&self.name).file_name().and_then(|n| n.to_str()).unwrap_or(&self.name)
    }

    /// The desktop hides the extension of shortcuts, like Explorer. Empty when nothing is hidden.
    fn hidden_ext(&self, desktop: bool) -> &str {
        let file = self.file_name();
        let at = file.len().saturating_sub(4);
        match file.get(at..) {
            Some(ext)
                if desktop
                    && self.kind == Kind::File
                    && at > 0
                    && [".lnk", ".url"].iter().any(|e| ext.eq_ignore_ascii_case(e)) =>
            {
                ext
            }
            _ => "",
        }
    }

    /// The name on the screen.
    pub fn shown(&self, desktop: bool) -> String {
        match self.kind {
            Kind::Heading => self.name.clone(),
            Kind::Drive => ui::drive_text(&self.name, 0),
            Kind::Bin => bin_label().into(),
            Kind::File | Kind::Folder => {
                let file = self.file_name();
                file[..file.len() - self.hidden_ext(desktop).len()].into()
            }
        }
    }

    /// UTF-16 length of what the name box selects at first: the name without its extension, all of a folder's or a dotfile's.
    pub fn stem_end(&self, desktop: bool) -> usize {
        let shown = self.shown(desktop);
        let whole = self.is_dir() || !self.hidden_ext(desktop).is_empty();
        let stem = shown.rfind('.').filter(|&dot| !whole && dot > 0).unwrap_or(shown.len());
        shown[..stem].encode_utf16().count()
    }

    /// The file name for what was typed over the shown one; None when it cannot be renamed to that. A hidden extension is
    /// put back: the shell would drop it, and a shortcut without ".lnk" opens nothing.
    pub fn renamed(&self, typed: &str, desktop: bool) -> Option<String> {
        // separators would move it
        (self.is_file_item() && !typed.is_empty() && !typed.contains(['\\', '/', ':']))
            .then(|| format!("{typed}{}", self.hidden_ext(desktop)))
    }
}

/// Type-ahead of the virtual list (LVN_ODFINDITEM): the first row at or after `start` whose shown name begins with `typed`,
/// wrapping round to the top. Case is ignored; a heading is never a match; a drive also answers to its letter. A list with
/// LVS_OWNERDATA asks us because it has no items of its own to search: unanswered, it always lands on the first row.
pub fn find(rows: &[Row], start: usize, typed: &str, desktop: bool) -> Option<usize> {
    let typed = typed.to_lowercase();
    if typed.is_empty() {
        return None;
    }
    let begins = |name: &str| name.to_lowercase().starts_with(&typed);
    (0..rows.len()).map(|k| (start.min(rows.len()) + k) % rows.len()).find(|&i| {
        let r = &rows[i];
        !r.is_heading()
            && (begins(&r.shown(desktop))
                || r.kind == Kind::Drive && Path::new(&r.name).parent().is_none() && begins(&r.name))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> Row {
        Row::entry(false, name.into())
    }

    #[test]
    fn the_desktop_hides_the_extension_of_shortcuts_and_a_rename_keeps_it() {
        let shortcut = file(r"C:\Users\Public\Desktop\Steam.lnk");
        assert_eq!(shortcut.shown(true), "Steam");
        assert_eq!(shortcut.renamed("Games", true).unwrap(), "Games.lnk");
        assert_eq!(file("Site.URL").shown(true), "Site");
        assert_eq!(file("Site.URL").renamed("Page", true).unwrap(), "Page.URL");
        assert_eq!(file("Notes.txt").shown(true), "Notes.txt");
        assert_eq!(file("Notes.txt").renamed("List.md", true).unwrap(), "List.md");
        // a folder window shows the whole name, so what is typed is the whole name; a search hit shows no path
        assert_eq!(shortcut.shown(false), "Steam.lnk");
        assert_eq!(shortcut.renamed("Games.lnk", false).unwrap(), "Games.lnk");
        assert_eq!(Row::entry(true, "Old.lnk".into()).shown(true), "Old.lnk", "a folder has no extension");
        assert_eq!(file("ação").shown(true), "ação");
    }

    #[test]
    fn a_rename_selects_the_name_without_its_extension() {
        for (name, folder, end) in [
            ("relatorio.pdf", false, 9),
            ("foto.2026.png", false, 9),
            (".gitignore", false, 10),
            ("README", false, 6),
            ("v1.0.pasta", true, 10),
            (r"C:\some.where\ação.txt", false, 4),
        ] {
            assert_eq!(Row::entry(folder, name.into()).stem_end(false), end, "{name}");
        }
        assert_eq!(file("App 1.2.lnk").stem_end(true), 7, "the extension is not even shown");
    }

    #[test]
    fn a_rename_never_moves_the_file_nor_touches_what_is_no_file() {
        for typed in ["", r"a\b", "a/b", "C:x"] {
            assert_eq!(file("x.txt").renamed(typed, false), None, "{typed}");
        }
        for kind in [Kind::Bin, Kind::Heading, Kind::Drive] {
            assert_eq!(Row::new(kind, "x".into()).renamed("y", true), None, "{kind:?}");
        }
    }

    #[test]
    fn typing_a_name_finds_the_row_not_the_first_one() {
        let rows = [
            Row::new(Kind::Heading, "Notes from today".into()),
            file("alpha.txt"),
            file(r"C:\Users\Public\Desktop\Notes.lnk"),
            file("new.txt"),
            file("notes 2.txt"),
            Row::new(Kind::Bin, BIN.into()),
        ];
        assert_eq!(find(&rows, 0, "no", true), Some(2), "by its name, not its path");
        assert_eq!(find(&rows, 3, "NO", true), Some(4), "from the row given, any case");
        assert_eq!(find(&rows, 5, "a", true), Some(1), "round to the top");
        assert_eq!(find(&rows, 0, "кор", true), Some(5), "the bin by the name on the screen");
        assert_eq!(find(&rows, 99, "a", true), Some(1), "a stale start row");
        assert_eq!(find(&rows, 0, "zzz", true), None);
        assert_eq!(find(&rows, 0, "", true), None);
        assert_eq!(find(&[], 3, "a", true), None);
    }
}
