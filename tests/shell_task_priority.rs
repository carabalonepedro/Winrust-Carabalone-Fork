/// 1 = the high class: the programs of the shell start ahead of the rest of a sign-in and go back to normal by themselves
/// (`eco::startup`). 4 = normal: the task manager is opened by hand. Never 0 (realtime) and never the default 7 (slow).
const SHELL_TASKS: [(&str, &str, &str); 4] = [
    ("topbar", include_str!("../src/install/topbar.rs"), "1"),
    ("logon tasks", include_str!("../src/install/session.rs"), "1"),
    ("rs-overlay", include_str!("../src/install/explorer.rs"), "1"),
    ("rtaskmgr", include_str!("../src/install/taskmgr.rs"), "4"),
];

#[test]
fn shell_tasks_have_their_scheduler_priority() {
    for (task, source, priority) in SHELL_TASKS {
        let settings = source
            .split("New-ScheduledTaskSettingsSet")
            .skip(1)
            .map(|call| call.split(") | Out-Null").next().unwrap_or_default());
        let mut found = false;
        for call in settings {
            found = true;
            let args: Vec<_> = call.split_whitespace().collect();
            assert!(
                args.windows(2).any(|pair| pair == ["-Priority", priority]),
                "{task} must explicitly use Task Scheduler priority {priority}"
            );
        }
        assert!(found, "{task} must configure Task Scheduler settings");
    }
}
