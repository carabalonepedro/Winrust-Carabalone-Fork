//! Every change to the user's files goes through here: paste, drop, delete, rename, create, undo and redo. Each one picks
//! copy or move, does the work, records it for Ctrl+Z and shows the result in both panes, so a caller only says what is
//! wanted. Never call with ST borrowed: the shell's boxes pump messages.
use super::*;
use undo::Action;

/// What the operations need from the disk. `Shell` is the real one; the tests use plain files in a temporary folder.
/// Errors are not returned: the shell shows its own, and what really changed is read back from the disk.
trait Disk {
    /// Copies or moves `from` into the folder `dir`; a taken name is the implementation's to settle.
    fn into(&self, copy: bool, from: &[PathBuf], dir: &Path);
    /// Copies or moves each pair to exactly that path.
    fn exact(&self, copy: bool, pairs: &[(PathBuf, PathBuf)]);
    fn rename(&self, from: &Path, new: &str);
    fn trash(&self, paths: &[PathBuf]);
    /// Brings the last deleted entries of these paths back; returns where they are now.
    fn restore(&self, paths: &[PathBuf]) -> Vec<PathBuf>;
}

struct Shell(HWND);

impl Disk for Shell {
    fn into(&self, copy: bool, from: &[PathBuf], dir: &Path) {
        let op = if copy { sh::Op::Copy } else { sh::Op::Move };
        let _ = sh::fileop(self.0 as _, op, from, &dir.to_path_buf());
    }
    fn exact(&self, copy: bool, pairs: &[(PathBuf, PathBuf)]) {
        let _ = sh::exact(self.0 as _, copy, pairs);
    }
    fn rename(&self, from: &Path, new: &str) {
        let _ = sh::rename(self.0 as _, &from.to_path_buf(), new);
    }
    fn trash(&self, paths: &[PathBuf]) {
        let _ = sh::fileop(self.0 as _, sh::Op::Delete, paths, &PathBuf::new());
    }
    fn restore(&self, paths: &[PathBuf]) -> Vec<PathBuf> {
        let mut bin = recycle::list();
        bin.sort_by_key(|it| std::cmp::Reverse(it.deleted));
        let mut used = vec![false; bin.len()];
        let mut restored = Vec::new();
        for p in paths {
            if let Some(i) = (0..bin.len()).find(|&i| !used[i] && undo::eq_path_ci(&bin[i].orig, p)) {
                used[i] = true;
                restored.extend(recycle::restore(&bin[i]));
            }
        }
        restored
    }
}

fn there(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

/// Shows the change in both panes. Reading the folder ends a search, so the pane at the other side keeps its hits.
pub fn refresh(h: HWND) {
    for _at in panes::each() {
        if panes::focused() || !ui::searching() {
            reload(h);
        }
    }
}

// ---------- copy and move ----------

fn transfer_on(disk: &impl Disk, copy: bool, from: &[PathBuf], dir: &Path) -> Action {
    let before = undo::snapshot_dir(dir);
    disk.into(copy, from, dir);
    if copy {
        Action::Copy(undo::copied_pairs(from, dir, &before))
    } else {
        Action::Move(undo::moved_pairs(from, dir, &before))
    }
}

/// Copies or moves `paths` into `dir`. Copies, and moves to another drive, run in our own copier (jobs.rs: parallel on SSDs,
/// unbuffered for big files), which records and shows the result when it ends (WM_JOB); a move on the same drive (a
/// rename), a taken name and a folder that needs elevation go through the shell.
pub fn transfer(h: HWND, paths: Vec<PathBuf>, dir: &Path, cut: bool) {
    // a name already in `dir` goes to the shell, which asks what to do with it; our copier would only rename (#433)
    let fast = jobs::can_fast_copy(&paths, dir)
        && !(cut && paths.iter().all(|p| jobs::same_volume(p, dir)))
        && !jobs::clashes(&paths, dir)
        && jobs::writable(dir);
    if fast && !jobs::busy() && jobs::copy(h as isize, paths.clone(), dir.to_path_buf(), cut) {
        return;
    }
    undo::record(transfer_on(&Shell(h), !cut, &paths, dir));
    refresh(h);
}

/// Pastes what is on the system clipboard (files copied or cut here or in any other file manager).
pub fn paste(h: HWND, dir: &PathBuf) {
    if Place::of(dir) == Place::Zip {
        return;
    } // an archive is read-only here
    // shortcut: "cut" on a phone pastes as a copy, the originals stay
    let Some((paths, cut)) = sh::clip_get() else {
        let _ = sh::paste_items(h, dir);
        return refresh(h);
    };
    transfer(h, paths, dir, cut);
    if cut {
        sh::clip_clear();
        unsafe { ui::clear_cut(h) };
    }
}

// ---------- drops ----------

/// What a drop does, decided before anything is touched.
#[derive(Debug, PartialEq)]
pub enum Drop {
    Nothing,
    Trash(Vec<PathBuf>),
    /// Items dragged out of the Recycle Bin: back under the names they had.
    Restore(Vec<PathBuf>, PathBuf),
    Transfer {
        paths: Vec<PathBuf>,
        to: PathBuf,
        copy: bool,
    },
}

/// Same drive moves, another drive copies, Ctrl forces a copy, like Explorer.
pub fn copies(from: Option<&PathBuf>, to: &Path, ctrl: bool) -> bool {
    ctrl || !from.is_some_and(|p| jobs::same_volume(p, to))
}

/// Not a folder into itself or below, nor a move into the folder it is in.
fn movable(paths: Vec<PathBuf>, to: &Path, copy: bool) -> Vec<PathBuf> {
    paths.into_iter().filter(|p| !to.starts_with(p) && (copy || p.parent() != Some(to))).collect()
}

/// The selection of one pane into `to`, the folder of the other.
pub fn send(h: HWND, paths: Vec<PathBuf>, to: &Path, cut: bool) {
    let paths = movable(paths, to, !cut);
    if !paths.is_empty() {
        transfer(h, paths, to, cut);
    }
}

/// The one rule for files dropped on `to`, wherever that is: the list, the side pane, a tab, a desktop icon.
pub fn drop_on(paths: Vec<PathBuf>, to: &Path, ctrl: bool) -> Drop {
    let from_bin = !paths.is_empty() && paths.iter().all(|p| recycle::bin_item(p).is_some());
    if is_bin(to) {
        return if from_bin || paths.is_empty() { Drop::Nothing } else { Drop::Trash(paths) };
    }
    if from_bin {
        return Drop::Restore(paths, to.to_path_buf());
    }
    let copy = copies(paths.first(), to, ctrl);
    let paths = movable(paths, to, copy);
    if paths.is_empty() { Drop::Nothing } else { Drop::Transfer { paths, to: to.to_path_buf(), copy } }
}

impl Drop {
    /// Does it; false when something could not be restored. `ours`: the drag started in this window. Another program may
    /// delete its files as soon as the drop returns (an archiver's temporary ones, or the source of a move), so only our
    /// own copies may go on in the background.
    pub fn run(self, h: HWND, ours: bool) -> bool {
        let mut ok = true;
        match self {
            Drop::Nothing => return true,
            Drop::Trash(paths) => undo::record(Action::Delete(trash_on(&Shell(h), &paths))),
            Drop::Restore(paths, to) => {
                let back: Vec<PathBuf> = paths.iter().filter_map(|p| recycle::restore_into(p, &to).ok()).collect();
                ok = back.len() == paths.len();
                undo::record(Action::Restore(back));
            }
            Drop::Transfer { paths, to, copy: true } if ours => {
                transfer(h, paths, &to, false);
                return true;
            }
            Drop::Transfer { paths, to, copy } => undo::record(transfer_on(&Shell(h), copy, &paths, &to)),
        }
        unsafe { PostMessageW(h, WM_APP, 0, 0) }; // both panes, once the drag is over
        ok
    }
}

// ---------- delete, rename, create ----------

/// Into the bin; returns what really went.
fn trash_on(disk: &impl Disk, paths: &[PathBuf]) -> Vec<PathBuf> {
    let existed: Vec<bool> = paths.iter().map(|p| there(p)).collect();
    disk.trash(paths);
    undo::deleted_paths(paths, &existed)
}

/// Into the Recycle Bin, or for good (`forever`: the shell asks first, and there is no undo).
pub fn delete(h: HWND, paths: &[PathBuf], forever: bool) {
    if forever {
        let _ = sh::fileop(h as _, sh::Op::Erase, paths, &PathBuf::new());
    } else {
        undo::record(Action::Delete(trash_on(&Shell(h), paths)));
    }
    refresh(h);
}

fn rename_on(disk: &impl Disk, from: &Path, to: &Path) -> bool {
    let Some(new) = to.file_name().and_then(|n| n.to_str()) else { return false };
    disk.rename(from, new);
    undo::rename_succeeded(from, to)
}

/// Renames through the shell, which reports failures itself. The panes follow once the name box is gone.
pub fn rename(h: HWND, from: &Path, new: &str) {
    let to = from.with_file_name(new);
    if rename_on(&Shell(h), from, &to) {
        undo::record(Action::Rename { from: from.to_path_buf(), to });
    }
    unsafe { PostMessageW(h, WM_APP, 0, 0) };
}

fn create_at(path: &Path, folder: bool) -> bool {
    if folder { fs::create_dir(path) } else { fs::File::create_new(path).map(drop) }.is_ok()
}

/// New folder / new empty file with a free name ("New folder", "New folder (2)", ...), listed; returns the name it got.
pub fn create(h: HWND, dir: &Path, base: &str, folder: bool) -> Option<String> {
    let made = (Place::of(dir) != Place::Zip)
        .then(|| jobs::free_name(dir, base, folder))
        .filter(|path| create_at(path, folder));
    if let Some(path) = &made {
        undo::record(Action::Create { path: path.clone(), is_dir: folder });
    }
    refresh(h);
    made?.file_name().map(|n| n.to_string_lossy().into_owned())
}

// ---------- undo and redo ----------

/// How taking an action back, or doing it again, went.
#[derive(Debug, PartialEq)]
enum Step {
    /// What really changed: it goes on the other stack.
    Done(Action),
    /// The files are not there any more: the action is dropped.
    Gone,
    /// Cancelled or refused: the action stays where it was.
    Refused(Action),
}

fn trash_step(disk: &impl Disk, paths: Vec<PathBuf>, action: fn(Vec<PathBuf>) -> Action) -> Step {
    // one missing path and the shell refuses them all
    let paths: Vec<PathBuf> = paths.into_iter().filter(|p| there(p)).collect();
    if paths.is_empty() {
        return Step::Gone;
    }
    let gone = trash_on(disk, &paths);
    if gone.is_empty() { Step::Refused(action(paths)) } else { Step::Done(action(gone)) }
}

fn restore_step(disk: &impl Disk, paths: &[PathBuf], action: fn(Vec<PathBuf>) -> Action) -> Step {
    let back = disk.restore(paths);
    if back.is_empty() { Step::Gone } else { Step::Done(action(back)) }
}

fn rename_step(disk: &impl Disk, now: &Path, then: &Path, action: Action) -> Step {
    if !there(now) {
        Step::Gone
    } else if rename_on(disk, now, then) {
        Step::Done(action)
    } else {
        Step::Refused(action)
    }
}

fn take_back(disk: &impl Disk, action: Action) -> Step {
    match action {
        Action::Move(pairs) => {
            let back: Vec<_> = pairs.iter().filter(|(_, d)| there(d)).map(|(s, d)| (d.clone(), s.clone())).collect();
            if back.is_empty() {
                return Step::Gone;
            }
            disk.exact(false, &back);
            let done: Vec<_> = pairs.iter().filter(|(s, d)| !there(d) && there(s)).cloned().collect();
            if done.is_empty() { Step::Refused(Action::Move(pairs)) } else { Step::Done(Action::Move(done)) }
        }
        Action::Copy(pairs) => {
            let made: Vec<PathBuf> = pairs.iter().map(|(_, d)| d.clone()).filter(|d| there(d)).collect();
            if made.is_empty() {
                return Step::Gone;
            }
            disk.trash(&made);
            let done: Vec<_> = pairs.iter().filter(|(_, d)| !there(d)).cloned().collect();
            if done.is_empty() { Step::Refused(Action::Copy(pairs)) } else { Step::Done(Action::Copy(done)) }
        }
        Action::Rename { from, to } => {
            rename_step(disk, &to, &from, Action::Rename { from: from.clone(), to: to.clone() })
        }
        Action::Delete(paths) => restore_step(disk, &paths, Action::Delete),
        Action::Restore(paths) => trash_step(disk, paths, Action::Restore),
        Action::Create { path, is_dir } => {
            if !there(&path) {
                return Step::Gone;
            }
            disk.trash(std::slice::from_ref(&path));
            let gone = !there(&path);
            let action = Action::Create { path, is_dir };
            if gone { Step::Done(action) } else { Step::Refused(action) }
        }
    }
}

fn do_again(disk: &impl Disk, action: Action) -> Step {
    match action {
        Action::Move(pairs) => {
            let todo: Vec<_> = pairs.iter().filter(|(s, _)| there(s)).cloned().collect();
            if todo.is_empty() {
                return Step::Gone;
            }
            disk.exact(false, &todo);
            let done: Vec<_> = todo.into_iter().filter(|(s, d)| !there(s) && there(d)).collect();
            if done.is_empty() { Step::Refused(Action::Move(pairs)) } else { Step::Done(Action::Move(done)) }
        }
        Action::Copy(pairs) => {
            let todo: Vec<_> = pairs.iter().filter(|(s, _)| there(s)).cloned().collect();
            if todo.is_empty() {
                return Step::Gone;
            }
            disk.exact(true, &todo);
            let done: Vec<_> = todo.into_iter().filter(|(_, d)| there(d)).collect();
            if done.is_empty() { Step::Refused(Action::Copy(pairs)) } else { Step::Done(Action::Copy(done)) }
        }
        Action::Rename { from, to } => {
            rename_step(disk, &from, &to, Action::Rename { from: from.clone(), to: to.clone() })
        }
        Action::Delete(paths) => trash_step(disk, paths, Action::Delete),
        Action::Restore(paths) => restore_step(disk, &paths, Action::Restore),
        Action::Create { path, is_dir } => {
            // from the bin when it is there: it may have been written to since
            if let Some(path) = disk.restore(std::slice::from_ref(&path)).pop() {
                Step::Done(Action::Create { path, is_dir })
            } else if create_at(&path, is_dir) {
                Step::Done(Action::Create { path, is_dir })
            } else {
                Step::Gone
            }
        }
    }
}

pub fn kind_name(kind: undo::Kind) -> &'static str {
    match kind {
        undo::Kind::Move => t!("перемещение", "move", pt: "mover", es: "mover"),
        undo::Kind::Copy => t!("копирование", "copy", pt: "copiar", es: "copiar"),
        undo::Kind::Rename => t!("переименование", "rename", pt: "renomear", es: "renombrar"),
        undo::Kind::Delete => t!("удаление", "delete", pt: "excluir", es: "eliminar"),
        undo::Kind::Create => t!("создание", "create", pt: "criar", es: "crear"),
        undo::Kind::Restore => t!("восстановление", "restore", pt: "restaurar", es: "restaurar"),
    }
}

/// Undoes either a pending Ctrl+X cut or the latest recorded file operation (Ctrl+Z).
pub fn undo_last(h: HWND) {
    if cancel_cut(h) {
        return;
    }
    let Some(action) = undo::pop_undo() else { return };
    let kind = action.kind();
    let msg = match take_back(&Shell(h), action) {
        Step::Refused(action) => return undo::push_undo_keep_redo(action),
        Step::Done(action) => {
            undo::push_redo(action);
            tf!("Отменено: {}", "Undone: {}", pt: "Desfeito: {}", es: "Deshecho: {}", kind_name(kind))
        }
        Step::Gone => {
            t!("Нечего отменять", "Nothing to undo", pt: "Nada para desfazer", es: "Nada que deshacer").into()
        }
    };
    unsafe { ui::toast(h, msg) };
    refresh(h);
}

/// Re-applies the latest undone file operation (Ctrl+Y / Ctrl+Shift+Z).
pub fn redo_last(h: HWND) {
    let Some(action) = undo::pop_redo() else { return };
    let kind = action.kind();
    let msg = match do_again(&Shell(h), action) {
        Step::Refused(action) => return undo::push_redo(action),
        Step::Done(action) => {
            undo::push_undo_keep_redo(action);
            tf!("Повторено: {}", "Redone: {}", pt: "Refeito: {}", es: "Rehecho: {}", kind_name(kind))
        }
        Step::Gone => t!("Нечего повторять", "Nothing to redo", pt: "Nada para refazer", es: "Nada que rehacer").into(),
    };
    unsafe { ui::toast(h, msg) };
    refresh(h);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plain files in a temporary folder, with a folder for a bin.
    struct Temp {
        root: PathBuf,
        bin: RefCell<Vec<(PathBuf, PathBuf)>>, // where it was, where it is
        refuses: bool,                         // the user pressed Cancel
    }
    impl Temp {
        fn new(tag: &str) -> Self {
            let root = env::temp_dir().join(format!("rx-ops-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            for d in ["a", "b", "bin"] {
                fs::create_dir_all(root.join(d)).unwrap();
            }
            Temp { root, bin: RefCell::default(), refuses: false }
        }
        fn file(&self, name: &str) -> PathBuf {
            let p = self.root.join(name);
            fs::write(&p, name).unwrap();
            p
        }
    }
    impl std::ops::Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
    impl Disk for Temp {
        fn into(&self, copy: bool, from: &[PathBuf], dir: &Path) {
            let pairs: Vec<_> = from.iter().map(|p| (p.clone(), dir.join(p.file_name().unwrap()))).collect();
            self.exact(copy, &pairs);
        }
        fn exact(&self, copy: bool, pairs: &[(PathBuf, PathBuf)]) {
            for (s, d) in pairs.iter().filter(|_| !self.refuses) {
                if copy { fs::copy(s, d).map(drop) } else { fs::rename(s, d) }.unwrap();
            }
        }
        fn rename(&self, from: &Path, new: &str) {
            if !self.refuses {
                fs::rename(from, from.with_file_name(new)).unwrap();
            }
        }
        fn trash(&self, paths: &[PathBuf]) {
            // like the shell: one missing path and nothing goes
            if self.refuses || !paths.iter().all(|p| there(p)) {
                return;
            }
            for p in paths {
                let mut bin = self.bin.borrow_mut();
                let kept = self.root.join("bin").join(bin.len().to_string());
                fs::rename(p, &kept).unwrap();
                bin.push((p.clone(), kept));
            }
        }
        fn restore(&self, paths: &[PathBuf]) -> Vec<PathBuf> {
            let bin = self.bin.borrow();
            let back = |p: &&PathBuf| {
                bin.iter().rev().any(|(orig, kept)| orig == *p && there(kept) && fs::rename(kept, p).is_ok())
            };
            paths.iter().filter(back).cloned().collect()
        }
    }

    fn done(s: Step) -> Action {
        match s {
            Step::Done(a) => a,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn every_action_goes_back_and_forth() {
        let t = Temp::new("round");
        let to = t.root.join("b");

        let f = t.file(r"a\move.txt");
        let a = done(take_back(&t, transfer_on(&t, false, std::slice::from_ref(&f), &to)));
        assert!(there(&f) && !there(&to.join("move.txt")));
        done(do_again(&t, a));
        assert!(!there(&f) && there(&to.join("move.txt")));

        let f = t.file(r"a\copy.txt");
        let a = done(take_back(&t, transfer_on(&t, true, std::slice::from_ref(&f), &to)));
        assert!(there(&f) && !there(&to.join("copy.txt")), "the original stays");
        done(do_again(&t, a));
        assert!(there(&f) && there(&to.join("copy.txt")));

        let f = t.file(r"a\delete.txt");
        let a = done(take_back(&t, Action::Delete(trash_on(&t, std::slice::from_ref(&f)))));
        assert!(there(&f));
        done(do_again(&t, a));
        assert!(!there(&f));

        let f = t.file(r"a\restored.txt"); // as after a drop out of the bin
        let a = done(take_back(&t, Action::Restore(vec![f.clone()])));
        assert!(!there(&f));
        done(do_again(&t, a));
        assert!(there(&f));

        let (from, to) = (t.file(r"a\old.txt"), t.root.join(r"a\new.txt"));
        assert!(rename_on(&t, &from, &to));
        let a = done(take_back(&t, Action::Rename { from: from.clone(), to: to.clone() }));
        assert!(there(&from) && !there(&to));
        done(do_again(&t, a));
        assert!(!there(&from) && there(&to));

        let path = t.root.join(r"a\folder");
        assert!(create_at(&path, true));
        let a = done(take_back(&t, Action::Create { path: path.clone(), is_dir: true }));
        assert!(!there(&path));
        done(do_again(&t, a));
        assert!(path.is_dir());
    }

    #[test]
    fn a_cancelled_undo_keeps_the_action_and_a_vanished_file_drops_it() {
        let mut t = Temp::new("refused");
        let f = t.file(r"a\x.txt");
        let moved = transfer_on(&t, false, &[f], &t.root.join("b"));
        t.refuses = true;
        assert_eq!(take_back(&t, moved.clone()), Step::Refused(moved.clone()));
        fs::remove_file(t.root.join(r"b\x.txt")).unwrap();
        assert_eq!(take_back(&t, moved), Step::Gone);
    }

    #[test]
    fn one_vanished_file_does_not_hold_the_others() {
        let t = Temp::new("partly");
        let (stays, gone) = (t.file(r"a\stays.txt"), t.root.join(r"a\gone.txt"));
        let both = vec![gone, stays.clone()];
        let a = done(take_back(&t, Action::Restore(both.clone())));
        assert_eq!(a, Action::Restore(vec![stays.clone()]));
        assert!(!there(&stays));

        t.file(r"a\stays.txt");
        assert_eq!(done(do_again(&t, Action::Delete(both))), Action::Delete(vec![stays.clone()]));
        assert!(!there(&stays));
    }

    #[test]
    fn a_drop_moves_on_a_drive_and_copies_across_or_with_ctrl() {
        let p = |s: &str| PathBuf::from(s);
        let to = p(r"C:\a");
        let on = |s: &str, ctrl| drop_on(vec![p(s)], &to, ctrl);
        let does = |s: &str, copy| Drop::Transfer { paths: vec![p(s)], to: to.clone(), copy };
        assert_eq!(on(r"C:\b\y.txt", false), does(r"C:\b\y.txt", false));
        assert_eq!(on(r"C:\b\y.txt", true), does(r"C:\b\y.txt", true));
        assert_eq!(on(r"D:\y.txt", false), does(r"D:\y.txt", true));
        assert_eq!(on(r"C:\a\x.txt", false), Drop::Nothing, "already there");
        assert_eq!(on(r"C:\a\x.txt", true), does(r"C:\a\x.txt", true), "Ctrl: a copy next to it");
        assert_eq!(on(r"C:\a", true), Drop::Nothing, "a folder onto itself");
        assert_eq!(drop_on(vec![p(r"C:\a")], &p(r"C:\a\below"), false), Drop::Nothing, "a folder into itself");
        assert_eq!(drop_on(vec![], &to, false), Drop::Nothing);
    }

    #[test]
    fn a_drop_knows_the_recycle_bin_from_both_sides() {
        let t = Temp::new("bin");
        let bin = t.root.join(BIN);
        let f = t.file(r"a\x.txt");
        assert_eq!(drop_on(vec![f.clone()], &bin, false), Drop::Trash(vec![f]));

        // $I: version 2, size, time, length with the nul, the path it had
        let name: Vec<u16> = "C:\\old\\name.txt\0".encode_utf16().collect();
        let mut info = [2u64.to_le_bytes(), [0; 8], [0; 8]].concat();
        info.extend((name.len() as u32).to_le_bytes());
        info.extend(name.iter().flat_map(|c| c.to_le_bytes()));
        fs::write(t.root.join(r"a\$IABC.txt"), info).unwrap();
        let data = t.file(r"a\$RABC.txt");
        let to = t.root.join("b");
        assert_eq!(drop_on(vec![data.clone()], &to, false), Drop::Restore(vec![data.clone()], to.clone()));
        assert_eq!(drop_on(vec![data.clone()], &bin, false), Drop::Nothing, "it is in the bin already");
        assert_eq!(recycle::restore_into(&data, &to).unwrap(), to.join("name.txt"));
    }
}
