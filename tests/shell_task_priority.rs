const SHELL_TASKS: [(&str, &str); 4] = [
    ("topbar", include_str!("../src/install/topbar.rs")),
    ("logon tasks", include_str!("../src/install/session.rs")),
    ("rs-overlay", include_str!("../src/install/explorer.rs")),
    ("rtaskmgr", include_str!("../src/install/taskmgr.rs")),
];

#[test]
fn shell_tasks_use_normal_scheduler_priority() {
    for (task, source) in SHELL_TASKS {
        let settings = source
            .split("New-ScheduledTaskSettingsSet")
            .skip(1)
            .map(|call| call.split(") | Out-Null").next().unwrap_or_default());
        let mut found = false;
        for call in settings {
            found = true;
            let args: Vec<_> = call.split_whitespace().collect();
            assert!(
                args.windows(2).any(|pair| pair == ["-Priority", "4"]),
                "{task} must explicitly use normal Task Scheduler priority 4"
            );
        }
        assert!(found, "{task} must configure Task Scheduler settings");
    }
}
