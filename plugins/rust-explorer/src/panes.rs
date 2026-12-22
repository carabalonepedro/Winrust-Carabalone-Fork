//! The window's one or two panes. Both are the same thing: whatever belongs to a list (folder, rows, tabs, history,
//! search, what is being read) is kept once per pane in a `PerPane`, and the code that uses it is written as if there
//! were a single list. Which one it means is decided here: the focused pane, or the one entered with `enter`.
//!
//! Every window procedure says so at its door: a list's own enters its pane, the main window's `leave`s whatever pane the
//! code that sent the message was in.
use std::{
    cell::{Cell, RefCell},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    thread::LocalKey,
};
use windows_sys::Win32::Foundation::HWND;

pub const FIRST: usize = 0;
pub const SECOND: usize = 1;

thread_local! {
    static ENTERED: Cell<Option<usize>> = const { Cell::new(None) };
    static FOCUSED: Cell<usize> = const { Cell::new(FIRST) };
    static OPEN: Cell<bool> = const { Cell::new(false) };
    static SHOWN: Cell<bool> = const { Cell::new(false) };
    static WINDOWS: RefCell<Vec<(isize, usize)>> = const { RefCell::new(Vec::new()) };
}

/// The pane the code running now means. Another thread is in the first one until it enters the one it works for.
pub fn now() -> usize {
    ENTERED.get().unwrap_or_else(|| FOCUSED.get())
}

/// Being in a pane; dropping it goes back to where the code was.
#[must_use]
pub struct At(Option<usize>);
impl Drop for At {
    fn drop(&mut self) {
        ENTERED.set(self.0);
    }
}

pub fn enter(pane: usize) -> At {
    At(ENTERED.replace(Some(pane)))
}

/// The pane `h` belongs to; any other window changes nothing.
pub fn enter_of(h: HWND) -> At {
    At(ENTERED.replace(of(h).or(ENTERED.get())))
}

/// The focused pane again.
pub fn leave() -> At {
    At(ENTERED.replace(None))
}

/// Each open pane in turn: `for _at in panes::each()`.
pub fn each() -> impl Iterator<Item = At> {
    (FIRST..=usize::from(OPEN.get())).map(enter)
}

/// `h` is a part of the pane the code is in.
pub fn adopt(h: HWND) {
    WINDOWS.with_borrow_mut(|w| w.push((h as isize, now())));
}

pub fn of(h: HWND) -> Option<usize> {
    WINDOWS.with_borrow(|w| w.iter().find(|x| x.0 == h as isize).map(|x| x.1))
}

/// The keyboard, the toolbar, the tabs and the address are this pane's from now on. False: they were already.
pub fn focus(pane: usize) -> bool {
    FOCUSED.replace(pane) != pane
}

/// The code is in the pane the toolbar, the title and the address speak of.
pub fn focused() -> bool {
    now() == FOCUSED.get()
}

pub fn other() -> usize {
    SECOND - now()
}

/// The user has a second pane open, even if the window is too narrow for it now.
pub fn is_open() -> bool {
    OPEN.get()
}
pub fn set_open(on: bool) {
    OPEN.set(on);
}

/// Both are on the screen.
pub fn both_shown() -> bool {
    SHOWN.get()
}
pub fn set_both_shown(on: bool) {
    SHOWN.set(on);
}

/// One value for each pane, used like a thread_local of one: declared with `per_pane!`.
pub struct PerPane<T: 'static>(LocalKey<[T; 2]>);

macro_rules! per_pane {
    ($($(#[$doc:meta])* $vis:vis static $name:ident: $t:ty = $new:expr;)*) => { $(
        $(#[$doc])*
        $vis static $name: $crate::panes::PerPane<$t> = {
            thread_local! { static BOTH: [$t; 2] = const { [$new, $new] }; }
            $crate::panes::PerPane::new(BOTH)
        };
    )* };
}
pub(crate) use per_pane;

impl<T> PerPane<T> {
    pub const fn new(both: LocalKey<[T; 2]>) -> Self {
        PerPane(both)
    }
    pub fn with<R>(&'static self, f: impl FnOnce(&T) -> R) -> R {
        self.0.with(|both| f(&both[now()]))
    }
}

impl<T> PerPane<RefCell<T>> {
    pub fn with_borrow<R>(&'static self, f: impl FnOnce(&T) -> R) -> R {
        self.with(|c| f(&c.borrow()))
    }
    pub fn with_borrow_mut<R>(&'static self, f: impl FnOnce(&mut T) -> R) -> R {
        self.with(|c| f(&mut c.borrow_mut()))
    }
    pub fn set(&'static self, v: T) {
        drop(self.with(|c| c.replace(v)));
    }
}
impl<T: Default> PerPane<RefCell<T>> {
    pub fn take(&'static self) -> T {
        self.with(RefCell::take)
    }
}

impl<T> PerPane<Cell<T>> {
    pub fn set(&'static self, v: T) {
        self.with(|c| c.set(v));
    }
    pub fn replace(&'static self, v: T) -> T {
        self.with(|c| c.replace(v))
    }
}
impl<T: Copy> PerPane<Cell<T>> {
    pub fn get(&'static self) -> T {
        self.with(Cell::get)
    }
}

/// The newest request of each pane, for the threads that work for them. A number is never given twice, so an answer finds
/// the pane that asked, or nobody when that one has asked for something else since.
pub struct Newest([AtomicUsize; 2]);

impl Newest {
    pub const fn new() -> Newest {
        Newest([AtomicUsize::new(0), AtomicUsize::new(0)])
    }
    /// A new request of the pane the code is in: what it asked for before is stale.
    pub fn renew(&self) -> usize {
        static LAST: AtomicUsize = AtomicUsize::new(0);
        let id = LAST.fetch_add(1, Relaxed) + 1;
        self.0[now()].store(id, Relaxed);
        id
    }
    pub fn clear(&self) {
        self.0[now()].store(0, Relaxed);
    }
    pub fn get(&self) -> usize {
        self.0[now()].load(Relaxed)
    }
    /// The pane that still waits for `id`.
    pub fn pane(&self, id: usize) -> Option<usize> {
        self.0.iter().position(|n| id != 0 && n.load(Relaxed) == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    per_pane! {
        static NAME: RefCell<String> = RefCell::new(String::new());
        static ROW: Cell<i32> = Cell::new(-1);
    }

    #[test]
    fn each_pane_keeps_its_own() {
        ROW.set(3);
        {
            let _at = enter(SECOND);
            assert_eq!(ROW.get(), -1);
            NAME.set("second".into());
            assert_eq!(ROW.replace(7), -1);
        }
        assert_eq!((ROW.get(), NAME.take()), (3, String::new()));
        focus(SECOND);
        assert_eq!((ROW.get(), NAME.take()), (7, "second".into()));
    }

    #[test]
    fn a_message_in_between_goes_back_to_the_pane_it_interrupted() {
        let _drag = enter(SECOND);
        {
            let _main = leave(); // the main window got a timer while a menu of the second pane is open
            assert!(now() == FIRST && focused());
            let _list = enter(SECOND);
            assert!(!focused() && other() == FIRST);
        }
        assert_eq!(now(), SECOND);
    }

    #[test]
    fn a_window_leads_to_its_pane() {
        let (list, strange) = (1 as HWND, 2 as HWND);
        {
            let _at = enter(SECOND);
            adopt(list);
        }
        assert_eq!((of(list), of(strange)), (Some(SECOND), None));
        let _at = enter_of(list);
        let _same = enter_of(strange);
        assert_eq!(now(), SECOND);
    }

    #[test]
    fn a_closed_pane_is_left_out() {
        let visited = || each().map(|_at| now()).collect::<Vec<_>>();
        assert_eq!(visited(), [FIRST]);
        set_open(true);
        assert_eq!(visited(), [FIRST, SECOND]);
        assert_eq!(now(), FIRST);
    }

    #[test]
    fn an_answer_finds_the_pane_that_still_waits_for_it() {
        let n = Newest::new();
        let old = n.renew();
        let first = n.renew();
        let _at = enter(SECOND);
        let second = n.renew();
        assert_eq!((n.pane(old), n.pane(first), n.pane(second)), (None, Some(FIRST), Some(SECOND)));
        n.clear();
        assert_eq!((n.pane(second), n.pane(0), n.get()), (None, None, 0));
    }
}
