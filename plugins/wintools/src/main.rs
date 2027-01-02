#![windows_subsystem = "windows"]
// wintools [notepad|calc|regedit|events|devices|disks|player|notify] [args]
// Small replacements of the Windows accessories, one exe. Nothing of Windows is replaced or hooked.
mod anim;
mod calc;
mod devices;
mod disks;
mod dolby;
mod draw;
mod elevate;
mod events;
mod gui;
mod hub;
mod loud;
mod notepad;
mod notify;
mod player;
mod redirect;
mod regedit;
mod regperm;
mod regsearch;
mod richedit;
mod slider;
mod subs;
mod sync;
mod theme;
mod toast;
mod video;

/// Order = icon resource ids 1.. in app.rc.
const TOOLS: [&str; 8] = ["notepad", "calc", "regedit", "events", "devices", "disks", "player", "notify"];

fn cine() -> String {
    let dir = std::env::var_os("ProgramFiles").map(std::path::PathBuf::from).unwrap_or_default();
    let exe = dir.join(r"winrust-cine\winrust-cine.exe");
    if exe.is_file() { exe.display().to_string() } else { String::new() }
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let tool = args.next().and_then(|a| a.into_string().ok()).unwrap_or_default();
    let rest: Vec<std::ffi::OsString> = args.collect();
    let mut file = rest.first().map(std::path::PathBuf::from);
    let mut rest_str: Vec<String> = rest.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    // started by Windows in place of one of its own programs (IFEO): the first argument is that program
    let tool = if !elevate::is_relaunch(&tool, &rest_str) && tool.to_lowercase().ends_with(".exe") {
        match redirect::route(&tool, &rest_str) {
            redirect::To::Tool(t, f) => {
                file = f.map(Into::into);
                t.to_string()
            }
            redirect::To::Windows => return redirect::pass_through(&tool),
        }
    } else {
        tool
    };
    if elevate::maybe_elevate(&tool, &rest_str) {
        return;
    }
    elevate::strip_sentinel(&tool, &mut rest_str);
    if let Some(i) = TOOLS.iter().position(|&t| t == tool) {
        gui::ICON.store(i + 1, std::sync::atomic::Ordering::Relaxed);
        // separate taskbar buttons, each with its own icon
        unsafe {
            windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(
                gui::w(&format!("WinRust.{tool}")).as_ptr(),
            )
        };
    }
    match tool.as_str() {
        "notepad" => notepad::run(file),
        "calc" => calc::run(),
        "regedit" => regedit::run(),
        "events" => events::run(),
        "devices" => devices::run(),
        "disks" => disks::run(),
        "player" => player::run(file, false),
        // an old shortcut or pin of Cine, which is a program of its own now
        "cine" if winrust_common::launch::program(&cine()) => {}
        "notify" => notify::run(&rest.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>()),
        _ => hub::run(),
    }
}
