//! topbar: closes Windows' shell processes that the task manager's Speed page was asked to block (the Start menu host,
//! Widgets, Phone Link). The task manager only writes the wish (HKLM\SOFTWARE\WinRust\rtaskmgr, ShellBlock = 1); the bar
//! is always running, so it does the closing. This replaces the old IFEO "Debugger" trick, which antivirus flags.
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

const SHELL_EXES: [&str; 8] = [
    "StartMenuExperienceHost.exe",
    "Widgets.exe",
    "WidgetBoard.exe",
    "WidgetService.exe",
    "PhoneExperienceHost.exe",
    "CrossDeviceResume.exe",
    "AppActions.exe",
    "MicrosoftStartFeedProvider.exe",
];

static BUSY: AtomicBool = AtomicBool::new(false);

static REST: AtomicU32 = AtomicU32::new(1); // calls from one look to the next
static LEFT: AtomicU32 = AtomicU32::new(0); // ... and still to pass

/// Listing every process costs some 8 ms, so with nothing to close the looks move apart: every call, every second one, ... up
/// to every tenth (half a minute). One that had to close something starts over, as Windows may bring it back.
fn rest(was: u32, closed: bool) -> u32 {
    if closed { 1 } else { (was * 2).min(10) }
}

/// Called every 3 seconds: one registry read, and now and then a process list, only when the block is on.
pub(crate) fn poll() {
    if winrust_common::reg::get_dword(r"HKLM\SOFTWARE\WinRust\rtaskmgr", "ShellBlock") != Some(1) {
        REST.store(1, Relaxed); // switched on later, it works at once
        LEFT.store(0, Relaxed);
        return;
    }
    let left = LEFT.load(Relaxed);
    if left > 0 {
        LEFT.store(left - 1, Relaxed);
        return;
    }
    if BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        let mut closed = false;
        for (pid, name) in winrust_common::proc::list() {
            if blocked(&name) {
                winrust_common::proc::kill(pid);
                closed = true;
            }
        }
        let next = rest(REST.load(Relaxed), closed);
        REST.store(next, Relaxed);
        LEFT.store(next - 1, Relaxed);
        BUSY.store(false, Relaxed);
    });
}

fn blocked(exe: &str) -> bool {
    SHELL_EXES.iter().any(|e| e.eq_ignore_ascii_case(exe))
}

#[cfg(test)]
mod tests {
    #[test]
    fn looks_move_apart_until_something_had_to_be_closed() {
        let quiet: Vec<u32> = std::iter::successors(Some(1), |r| Some(super::rest(*r, false))).take(5).collect();
        assert_eq!(quiet, [1, 2, 4, 8, 10]);
        assert_eq!((super::rest(10, false), super::rest(10, true)), (10, 1));
    }

    #[test]
    fn only_the_listed_shell_processes() {
        assert!(super::blocked("widgets.exe") && super::blocked("StartMenuExperienceHost.exe"));
        assert!(super::blocked("WidgetBoard.exe") && super::blocked("CrossDeviceResume.exe"));
        assert!(super::blocked("AppActions.exe") && super::blocked("MicrosoftStartFeedProvider.exe"));
        assert!(
            !super::blocked("ShellAppRuntime.exe") && !super::blocked("explorer.exe") && !super::blocked("topbar.exe")
        );
    }
}
