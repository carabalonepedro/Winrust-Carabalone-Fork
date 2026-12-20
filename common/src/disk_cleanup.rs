use std::{
    path::{Component, Path, PathBuf, Prefix},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::HWND,
    Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW},
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
};

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

pub fn label() -> &'static str {
    crate::t!("Очистить диск", "Clean disk", pt: "Limpar disco", es: "Limpiar disco")
}

pub fn executable() -> Option<PathBuf> {
    disk_app().or_else(console_app)
}

fn disk_app() -> Option<PathBuf> {
    let root = PathBuf::from(std::env::var_os("ProgramFiles")?);
    [root.join(r"topbar\winrust-disk.exe"), root.join(r"winrust-disk\wiztree.exe")].into_iter().find(|p| p.is_file())
}

fn console_app() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("ProgramFiles")?).join(r"rtaskmgr\rs-du.exe");
    path.is_file().then_some(path)
}

pub fn drive_letter(path: &Path) -> Option<char> {
    if !path.is_absolute() {
        return None;
    }
    match path.components().next()? {
        Component::Prefix(p) => match p.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => Some(char::from(letter.to_ascii_uppercase())),
            _ => None,
        },
        _ => None,
    }
}

/// rs-du scans the NTFS MFT, so only offer fixed NTFS volumes.
pub fn volume_label(drive: char) -> Option<String> {
    if !drive.is_ascii_alphabetic() {
        return None;
    }
    let root = wide(&format!("{drive}:\\"));
    let (mut label, mut filesystem) = ([0u16; 261], [0u16; 32]);
    unsafe {
        if GetDriveTypeW(root.as_ptr()) != 3
            || GetVolumeInformationW(
                root.as_ptr(),
                label.as_mut_ptr(),
                label.len() as u32,
                null_mut(),
                null_mut(),
                null_mut(),
                filesystem.as_mut_ptr(),
                filesystem.len() as u32,
            ) == 0
        {
            return None;
        }
    }
    let decode = |buf: &[u16]| String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]);
    decode(&filesystem).eq_ignore_ascii_case("NTFS").then(|| decode(&label))
}

pub fn volumes() -> Vec<(char, String)> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26)
        .filter(|&i| mask & (1 << i) != 0)
        .filter_map(|i| {
            let letter = char::from(b'A' + i);
            let label = volume_label(letter)?;
            let name = if label.is_empty() {
                crate::t!("Локальный диск", "Local disk", pt: "Disco local", es: "Disco local")
            } else {
                &label
            };
            Some((letter, format!("{name} ({letter}:)")))
        })
        .collect()
}

pub fn open(owner: HWND, drive: char) {
    if let Some(exe) = executable().filter(|_| volume_label(drive).is_some()) {
        let gui = !exe.ends_with("rs-du.exe");
        let args = if gui { format!("{drive}: --cleanup") } else { format!("{drive}: --clean --ask") };
        let args = wide(&args);
        unsafe {
            ShellExecuteW(
                owner,
                if gui { null() } else { wide("runas").as_ptr() },
                wide(&exe.to_string_lossy()).as_ptr(),
                args.as_ptr(),
                null(),
                SW_SHOWNORMAL,
            );
        }
    }
}
