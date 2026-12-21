//! In-process undo/redo history for file operations in rust-explorer (Ctrl+Z / Ctrl+Y).
//! Pure stack and filesystem-diff helpers live here so they are unit-testable without Win32 UI.
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

const MAX_ENTRIES: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Move,
    Copy,
    Rename,
    Delete,
    Create,
    Restore,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Files or folders moved: `(original_path, destination_path)`.
    Move(Vec<(PathBuf, PathBuf)>),
    /// Files or folders copied: `(source_path, created_copy_path)`.
    Copy(Vec<(PathBuf, PathBuf)>),
    /// A single item renamed in place.
    Rename { from: PathBuf, to: PathBuf },
    /// Items sent to the Recycle Bin (never permanent Shift+Del).
    Delete(Vec<PathBuf>),
    /// New empty folder or file created from the Explorer.
    Create { path: PathBuf, is_dir: bool },
    /// Items dragged out of the Recycle Bin: where they are now.
    Restore(Vec<PathBuf>),
}

impl Action {
    pub fn kind(&self) -> Kind {
        match self {
            Action::Move(_) => Kind::Move,
            Action::Copy(_) => Kind::Copy,
            Action::Rename { .. } => Kind::Rename,
            Action::Delete(_) => Kind::Delete,
            Action::Create { .. } => Kind::Create,
            Action::Restore(_) => Kind::Restore,
        }
    }

    fn is_noop(&self) -> bool {
        match self {
            Action::Move(v) | Action::Copy(v) => v.is_empty(),
            Action::Rename { from, to } => from == to,
            Action::Delete(v) | Action::Restore(v) => v.is_empty(),
            Action::Create { .. } => false,
        }
    }
}

#[derive(Default)]
pub struct History {
    undo: Vec<Action>,
    redo: Vec<Action>,
}

impl History {
    pub const fn new() -> Self {
        Self { undo: Vec::new(), redo: Vec::new() }
    }

    pub fn record(&mut self, action: Action) {
        if action.is_noop() {
            return;
        }
        self.undo.push(action);
        if self.undo.len() > MAX_ENTRIES {
            let excess = self.undo.len() - MAX_ENTRIES;
            self.undo.drain(0..excess);
        }
        self.redo.clear();
    }

    #[cfg(test)]
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    #[cfg(test)]
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn peek_undo(&self) -> Option<Kind> {
        self.undo.last().map(Action::kind)
    }

    pub fn peek_redo(&self) -> Option<Kind> {
        self.redo.last().map(Action::kind)
    }

    pub fn pop_undo(&mut self) -> Option<Action> {
        self.undo.pop()
    }

    pub fn push_redo(&mut self, action: Action) {
        if action.is_noop() {
            return;
        }
        self.redo.push(action);
        if self.redo.len() > MAX_ENTRIES {
            let excess = self.redo.len() - MAX_ENTRIES;
            self.redo.drain(0..excess);
        }
    }

    pub fn pop_redo(&mut self) -> Option<Action> {
        self.redo.pop()
    }

    /// Restores an action onto the undo stack without clearing redo (used after a successful redo or failed undo).
    pub fn push_undo_keep_redo(&mut self, action: Action) {
        if action.is_noop() {
            return;
        }
        self.undo.push(action);
        if self.undo.len() > MAX_ENTRIES {
            let excess = self.undo.len() - MAX_ENTRIES;
            self.undo.drain(0..excess);
        }
    }
}

static HISTORY: Mutex<History> = Mutex::new(History::new());

fn lock() -> std::sync::MutexGuard<'static, History> {
    HISTORY.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn record(action: Action) {
    lock().record(action);
}

pub fn peek_undo() -> Option<Kind> {
    lock().peek_undo()
}

pub fn peek_redo() -> Option<Kind> {
    lock().peek_redo()
}

pub fn pop_undo() -> Option<Action> {
    lock().pop_undo()
}

pub fn push_redo(action: Action) {
    lock().push_redo(action);
}

pub fn pop_redo() -> Option<Action> {
    lock().pop_redo()
}

pub fn push_undo_keep_redo(action: Action) {
    lock().push_undo_keep_redo(action);
}

/// Case-insensitive path equality matching Windows NTFS semantics.
pub fn eq_path_ci(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

/// Lowercase filenames currently in `dir`, used to detect exact destination paths created by Shell operations.
pub fn snapshot_dir(dir: &Path) -> HashSet<String> {
    let Ok(rd) = fs::read_dir(dir) else {
        return HashSet::new();
    };
    rd.flatten().map(|e| e.file_name().to_string_lossy().to_ascii_lowercase()).collect()
}

fn new_entries(dir: &Path, before: &HashSet<String>) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| !before.contains(&e.file_name().to_string_lossy().to_ascii_lowercase()))
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

/// Determines which items from `from` were actually moved into `dir` after a Shell move operation.
pub fn moved_pairs(from: &[PathBuf], dir: &Path, before: &HashSet<String>) -> Vec<(PathBuf, PathBuf)> {
    let mut extras = new_entries(dir, before);
    let mut pairs = Vec::new();
    for src in from {
        if fs::symlink_metadata(src).is_ok() {
            continue;
        }
        let Some(name) = src.file_name() else { continue };
        let direct = dir.join(name);
        if fs::symlink_metadata(&direct).is_ok() {
            extras.retain(|p| !eq_path_ci(p, &direct));
            pairs.push((src.clone(), direct));
        } else if let Some(pos) = extras.iter().position(|p| fs::symlink_metadata(p).is_ok()) {
            let dst = extras.remove(pos);
            pairs.push((src.clone(), dst));
        }
    }
    pairs
}

/// Determines which destination items were created in `dir` by a Shell copy operation.
pub fn copied_pairs(from: &[PathBuf], dir: &Path, before: &HashSet<String>) -> Vec<(PathBuf, PathBuf)> {
    let mut extras = new_entries(dir, before);
    let mut pairs = Vec::new();
    let mut unmatched = Vec::new();
    for src in from {
        let Some(name) = src.file_name() else { continue };
        let direct = dir.join(name);
        if let Some(pos) = extras.iter().position(|p| eq_path_ci(p, &direct)) {
            let dst = extras.remove(pos);
            pairs.push((src.clone(), dst));
        } else {
            unmatched.push(src);
        }
    }
    // Same-folder copies ("name - Copy") or conflict-renamed copies land in the remaining newly created entries.
    for (src, dst) in unmatched.into_iter().zip(extras) {
        pairs.push((src.clone(), dst));
    }
    pairs
}

/// Filters `from` to the items that existed before a Recycle Bin delete and are gone afterward.
pub fn deleted_paths(from: &[PathBuf], existed: &[bool]) -> Vec<PathBuf> {
    from.iter()
        .zip(existed.iter().copied())
        .filter(|(p, was)| *was && fs::symlink_metadata(p).is_err())
        .map(|(p, _)| p.clone())
        .collect()
}

/// Returns true if a rename from `from` to `to` actually took effect on disk (including case-only NTFS renames).
pub fn rename_succeeded(from: &Path, to: &Path) -> bool {
    from != to && fs::symlink_metadata(to).is_ok() && (eq_path_ci(from, to) || fs::symlink_metadata(from).is_err())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "winrust-undo-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn stack_undo_redo_and_clear_redo_on_new_action() {
        let mut h = History::new();
        assert!(!h.can_undo());
        assert!(!h.can_redo());

        let a1 = Action::Rename { from: PathBuf::from("a"), to: PathBuf::from("b") };
        let a2 = Action::Create { path: PathBuf::from("c"), is_dir: true };
        h.record(a1.clone());
        h.record(a2.clone());
        assert_eq!(h.peek_undo(), Some(Kind::Create));

        let popped = h.pop_undo().unwrap();
        assert_eq!(popped, a2);
        h.push_redo(popped);
        assert_eq!(h.peek_undo(), Some(Kind::Rename));
        assert_eq!(h.peek_redo(), Some(Kind::Create));

        // Recording a new action clears the redo stack.
        h.record(Action::Delete(vec![PathBuf::from("d")]));
        assert!(!h.can_redo());
        assert_eq!(h.peek_undo(), Some(Kind::Delete));
    }

    #[test]
    fn stack_ignores_noops_and_caps_at_max() {
        let mut h = History::new();
        h.record(Action::Move(vec![]));
        h.record(Action::Copy(vec![]));
        h.record(Action::Delete(vec![]));
        h.record(Action::Rename { from: PathBuf::from("same"), to: PathBuf::from("same") });
        assert!(!h.can_undo());

        for i in 0..(MAX_ENTRIES + 10) {
            h.record(Action::Create { path: PathBuf::from(format!("f{i}")), is_dir: false });
        }
        let mut count = 0;
        let mut last = None;
        while let Some(a) = h.pop_undo() {
            last = Some(a);
            count += 1;
        }
        assert_eq!(count, MAX_ENTRIES);
        assert_eq!(last, Some(Action::Create { path: PathBuf::from("f10"), is_dir: false }));
    }

    #[test]
    fn moved_and_copied_pairs_detect_actual_disk_changes() {
        let root = tmp("move-copy");
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();

        let a = src_dir.join("a.txt");
        let b = src_dir.join("b.txt");
        fs::write(&a, b"1").unwrap();
        fs::write(&b, b"2").unwrap();

        let before = snapshot_dir(&dst_dir);
        // Simulate moving only a.txt (b.txt skipped/cancelled).
        fs::rename(&a, dst_dir.join("a.txt")).unwrap();
        let moved = moved_pairs(&[a.clone(), b.clone()], &dst_dir, &before);
        assert_eq!(moved, vec![(a, dst_dir.join("a.txt"))]);

        // Simulate same-folder copy producing "b - Copy.txt".
        let before_src = snapshot_dir(&src_dir);
        let copy_dst = src_dir.join("b - Copy.txt");
        fs::write(&copy_dst, b"2").unwrap();
        let copied = copied_pairs(std::slice::from_ref(&b), &src_dir, &before_src);
        assert_eq!(copied, vec![(b, copy_dst)]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn deleted_paths_keeps_only_removed_items() {
        let root = tmp("del");
        let kept = root.join("kept.txt");
        let gone = root.join("gone.txt");
        let missing = root.join("never.txt");
        fs::write(&kept, b"x").unwrap();
        fs::write(&gone, b"y").unwrap();

        let paths = vec![kept.clone(), gone.clone(), missing.clone()];
        let existed: Vec<bool> = paths.iter().map(|p| fs::symlink_metadata(p).is_ok()).collect();
        fs::remove_file(&gone).unwrap();

        assert_eq!(deleted_paths(&paths, &existed), vec![gone]);
        let _ = fs::remove_dir_all(&root);
    }
}
