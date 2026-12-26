#![windows_subsystem = "windows"]
// wintools <notepad|calc|regedit|events|devices|disks|player|notify|cine> [args]
// Small replacements of the Windows accessories, one exe. Nothing of Windows is replaced or hooked.
mod anim;
mod calc;
mod cine;
mod cine_link;
mod cine_people;
mod cine_side;
mod devices;
mod disks;
mod dolby;
mod draw;
mod events;
mod gui;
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
const TOOLS: [&str; 9] = ["notepad", "calc", "regedit", "events", "devices", "disks", "player", "notify", "cine"];

fn main() {
    let mut args = std::env::args_os().skip(1);
    let tool = args.next().and_then(|a| a.into_string().ok()).unwrap_or_default();
    let rest: Vec<std::ffi::OsString> = args.collect();
    let mut file = rest.first().map(std::path::PathBuf::from);
    // started by Windows in place of one of its own programs (IFEO): the first argument is that program
    let tool = if tool.to_lowercase().ends_with(".exe") {
        let args: Vec<String> = rest.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        match redirect::route(&tool, &args) {
            redirect::To::Tool(t, f) => {
                file = f.map(Into::into);
                t.to_string()
            }
            redirect::To::Windows => return redirect::pass_through(&tool),
        }
    } else {
        tool
    };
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
        // from cine.exe: the address may carry a key, and a command line is there for all to read
        "player" if file.as_deref() == Some("-".as_ref()) => {
            player::run(std::env::var_os("CINE_ADDRESS").map(Into::into), true)
        }
        "player" => player::run(file, false),
        "cine" => cine::run(),
        "notify" => notify::run(&rest.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>()),
        _ => gui::info(
            std::ptr::null_mut(),
            "wintools notepad | calc | regedit | events | devices | disks | player | cine | notify <title> <text>",
        ),
    }
}
