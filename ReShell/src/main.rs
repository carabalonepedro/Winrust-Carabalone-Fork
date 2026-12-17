// a windowed program: as a console one it opened a black command window at every sign-in
#![windows_subsystem = "windows"]
mod hotkeys;
mod saver;
mod watchdog;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.first().is_some_and(|a| a != "hotkeys") {
        // typed in a terminal: the answer goes there
        unsafe {
            use windows_sys::Win32::System::Console::*;
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
    let code = match a.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["saver", m @ ("on" | "off")] => saver::run(*m == "on"),
        ["hotkeys"] | [] => {
            // one hook per session: the copy in Program Files and the one in the user folder must not both run (keys would fire twice)
            unsafe {
                use windows_sys::Win32::{
                    Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
                    System::Threading::CreateMutexW,
                };
                let name: Vec<u16> = "Local\\reshell-hotkeys\0".encode_utf16().collect();
                CreateMutexW(std::ptr::null(), 0, name.as_ptr());
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    std::process::exit(0);
                }
            }
            winrust_common::eco::startup();
            std::thread::spawn(watchdog::run); // brings the taskbar back if topbar dies
            hotkeys::run() // no args: started by the launcher/Run key
        }
        _ => {
            eprintln!("usage: reshell saver on|off | hotkeys (default)");
            2
        }
    };
    std::process::exit(code);
}
