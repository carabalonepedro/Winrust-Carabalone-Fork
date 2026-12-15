//! topbar: closes Windows' shell processes that the task manager's Speed page was asked to block (the Start menu host,
//! Widgets, Phone Link). The task manager only writes the wish (HKLM\SOFTWARE\WinRust\rtaskmgr, ShellBlock = 1); the bar
//! is always running, so it does the closing. This replaces the old IFEO "Debugger" trick, which antivirus flags.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

const SHELL_EXES: [&str; 4] =
    ["StartMenuExperienceHost.exe", "Widgets.exe", "WidgetService.exe", "PhoneExperienceHost.exe"];

static BUSY: AtomicBool = AtomicBool::new(false);

/// Called every few seconds: one registry read, and a process list only when the block is on.
pub(crate) fn poll() {
    if winrust_common::reg::get_dword(r"HKLM\SOFTWARE\WinRust\rtaskmgr", "ShellBlock") != Some(1)
        || BUSY.swap(true, Relaxed)
    {
        return;
    }
    std::thread::spawn(|| {
        for (pid, name) in winrust_common::proc::list() {
            if blocked(&name) {
                winrust_common::proc::kill(pid);
            }
        }
        BUSY.store(false, Relaxed);
    });
}

fn blocked(exe: &str) -> bool {
    SHELL_EXES.iter().any(|e| e.eq_ignore_ascii_case(exe))
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_listed_shell_processes() {
        assert!(super::blocked("widgets.exe") && super::blocked("StartMenuExperienceHost.exe"));
        assert!(!super::blocked("explorer.exe") && !super::blocked("topbar.exe"));
    }
}
