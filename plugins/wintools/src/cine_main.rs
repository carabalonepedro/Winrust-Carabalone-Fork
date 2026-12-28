#![windows_subsystem = "windows"]
#![allow(dead_code)] // the player and the drawing are those of wintools, and not all of it is used here
// winrust-cine [player -]
// Cine, a program of its own: the catalogue, and the player its films open in. Its engine is cine.exe (plugins/cine).
mod anim;
mod cine;
mod cine_downs;
mod cine_face;
mod cine_link;
mod cine_offer;
mod cine_people;
mod cine_setup;
mod cine_side;
#[path = "../../cine/src/told.rs"]
mod cine_told;
mod cine_tray;
mod dolby;
mod draw;
mod gui;
mod loud;
mod notepad;
mod player;
mod richedit;
mod slider;
mod subs;
mod sync;
mod theme;
mod video;

/// By icon resource id, as in cine.rc: every window belongs to Cine.
const TOOLS: [&str; 9] = ["cine"; 9];

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let film = args.first().is_some_and(|a| a == "player");
    gui::ICON.store(if film { 7 } else { 9 }, std::sync::atomic::Ordering::Relaxed);
    unsafe {
        windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(gui::w("WinRust.cine").as_ptr());
    }
    if film {
        // from cine.exe: the address may carry a key, and a command line is there for all to read
        player::run(std::env::var_os("CINE_ADDRESS").map(Into::into), true)
    } else {
        cine::run()
    }
}
