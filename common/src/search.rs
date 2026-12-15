//! Client of the rust-search service (rs.exe --serve): one named pipe per indexed drive. Shared by rs, rs-launcher and topbar,
//! so asking for files never needs a new process.
use std::{
    fs::OpenOptions,
    io::{self, Read, Write},
    thread,
    time::Duration,
};
use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;

const ERROR_PIPE_BUSY: i32 = 231;
const PIPE_RETRY_ATTEMPTS: usize = 25;
const PIPE_RETRY_DELAY: Duration = Duration::from_millis(5);
const START_MENU: &str = "\\start menu\\programs\\";
const START_MENU_STARTUP: &str = "\\start menu\\programs\\startup\\";
const JUNK: [&str; 6] = [
    "\\winsxs\\",
    "\\windowsapps\\",
    "\\windows\\recent\\",
    "\\windows\\prefetch\\",
    "\\crashdumps\\",
    "\\wer\\reportarchive\\",
];

pub fn pipe_name(d: char) -> String {
    format!("\\\\.\\pipe\\rs-search-{d}")
}

/// Letters of all mounted drives. Cheap: no volume is touched, so sleeping disks stay asleep.
pub fn drive_letters() -> Vec<char> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26).filter(|i| mask & (1 << i) != 0).map(|i| (b'A' + i as u8) as char).collect()
}

/// Asks drive `d`'s service. None = no service for that drive (pipe missing).
pub fn ask(d: char, q: &str) -> Option<io::Result<String>> {
    let name = pipe_name(d);
    let mut attempt = 0;
    let mut p = loop {
        match OpenOptions::new().read(true).write(true).open(&name) {
            Ok(p) => break p,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempt < PIPE_RETRY_ATTEMPTS => {
                attempt += 1;
                thread::sleep(PIPE_RETRY_DELAY);
            }
            Err(e) => return Some(Err(e)),
        }
    };
    Some((|| {
        p.write_all(q.as_bytes())?;
        let (mut out, mut chunk) = (Vec::new(), [0u8; 1 << 16]);
        loop {
            match p.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&chunk[..n]),
                // the server ends its reply by hanging up: BROKEN_PIPE (109) / NOT_CONNECTED (233) is EOF
                Err(e) if matches!(e.raw_os_error(), Some(109 | 233)) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    })())
}

fn has_word_start(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    haystack
        .match_indices(needle)
        .any(|(idx, _)| haystack[..idx].chars().next_back().is_none_or(|c| !c.is_alphanumeric()))
}

fn strip_app_ext(file: &str) -> &str {
    let without_lnk = file.strip_suffix(".lnk").unwrap_or(file);
    without_lnk.strip_suffix(".exe").unwrap_or(without_lnk)
}

fn rank_key(path: &str, full_q: &str, first: &str) -> (u8, u8, u8, usize, usize, String) {
    let l = path.to_lowercase();
    let file = l.rsplit('\\').next().unwrap_or(&l);
    let stem = strip_app_ext(file);

    let tier = if l.ends_with(".lnk") {
        if l.contains(START_MENU) && !l.contains(START_MENU_STARTUP) {
            0
        } else if !l.contains("\\windows\\recent\\") {
            1
        } else {
            3
        }
    } else if l.ends_with(".exe") {
        2
    } else {
        3
    };

    let junk = JUNK.iter().any(|j| l.contains(j)) as u8;

    let rank = if full_q.is_empty() {
        3
    } else if stem == full_q || file == full_q || stem == first || file == first {
        0
    } else if stem.starts_with(full_q) || stem.starts_with(first) {
        1
    } else if has_word_start(stem, full_q) || has_word_start(stem, first) {
        2
    } else {
        3
    };

    (tier, junk, rank, stem.len(), l.len(), l)
}

/// Re-ranks merged cross-drive paths with Start Menu apps and closer name matches first.
pub fn sort_paths(paths: &mut [String], q: &str) {
    let terms: Vec<String> = q.split_whitespace().map(|t| t.to_lowercase()).collect();
    let full_q = terms.join(" ");
    let first = terms.first().map(String::as_str).unwrap_or("");
    paths.sort_by_cached_key(|p| rank_key(p, &full_q, first));
}

/// Result paths from every drive's service (the "... N more" line dropped). Empty when no service runs.
pub fn ask_all(q: &str) -> Vec<String> {
    let mut out: Vec<String> = drive_letters()
        .into_iter()
        .filter_map(|d| ask(d, q)?.ok())
        .flat_map(|s| {
            s.lines().filter(|l| !l.is_empty() && !l.starts_with("... ")).map(String::from).collect::<Vec<_>>()
        })
        .collect();
    sort_paths(&mut out, q);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_menu_app_on_c_beats_a_drive_results() {
        let mut paths = vec![
            r"A:\Games\wallpaper_engine\bin\edgewallpaper64.exe".to_string(),
            r"A:\Tools\selenium\webdriver\edge".to_string(),
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Recent\knowledge-notes.pdf.lnk".to_string(),
            r"C:\Users\Alice\Desktop\Microsoft Edge.lnk".to_string(),
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge.lnk".to_string(),
        ];
        sort_paths(&mut paths, "edge");
        assert_eq!(paths[0], r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge.lnk");
        assert_eq!(paths[1], r"C:\Users\Alice\Desktop\Microsoft Edge.lnk");
        assert_eq!(paths[2], r"A:\Games\wallpaper_engine\bin\edgewallpaper64.exe");
        assert_eq!(paths[3], r"A:\Tools\selenium\webdriver\edge");
        assert_eq!(paths[4], r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Recent\knowledge-notes.pdf.lnk");
    }

    #[test]
    fn startup_and_recent_shortcuts_rank_below_start_menu_apps() {
        let mut paths = vec![
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Recent\my code.lnk".to_string(),
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup\Code Helper Auto Start.lnk"
                .to_string(),
            r"D:\Tools\code.exe".to_string(),
            r"C:\Users\Alice\Desktop\Code.lnk".to_string(),
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Visual Studio Code.lnk".to_string(),
        ];
        sort_paths(&mut paths, "code");
        assert_eq!(
            paths[0],
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Visual Studio Code.lnk"
        );
        assert_eq!(paths[1], r"C:\Users\Alice\Desktop\Code.lnk");
        assert_eq!(
            paths[2],
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup\Code Helper Auto Start.lnk"
        );
        assert_eq!(paths[3], r"D:\Tools\code.exe");
        assert_eq!(paths[4], r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Recent\my code.lnk");
    }

    #[test]
    fn word_boundary_beats_midword_substring() {
        let mut code_paths = vec![
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\MySQL\MySQL Command Line Client - Unicode.lnk"
                .to_string(),
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Visual Studio Code.lnk".to_string(),
        ];
        sort_paths(&mut code_paths, "code");
        assert_eq!(
            code_paths[0],
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Visual Studio Code.lnk"
        );

        let mut edge_paths = vec![
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Knowledge Base.lnk".to_string(),
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge.lnk".to_string(),
        ];
        sort_paths(&mut edge_paths, "edge");
        assert_eq!(edge_paths[0], r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge.lnk");
    }

    #[test]
    fn junk_paths_rank_last_within_tier() {
        let mut exes = vec![
            r"C:\Windows\WinSxS\amd64_microsoft-windows-notepad_31bf3856ad364e35\notepad.exe".to_string(),
            r"C:\Windows\System32\notepad.exe".to_string(),
        ];
        sort_paths(&mut exes, "notepad");
        assert_eq!(exes[0], r"C:\Windows\System32\notepad.exe");

        let mut others =
            vec![r"C:\Windows\Prefetch\NOTEPAD.EXE-12345678.pf".to_string(), r"D:\notes\notepad.txt".to_string()];
        sort_paths(&mut others, "notepad");
        assert_eq!(others[0], r"D:\notes\notepad.txt");

        let mut steam_paths = vec![
            r"C:\Users\Alice\Desktop\Steam Launcher.lnk".to_string(),
            r"A:\Games\Steam\steam.exe".to_string(),
            r"C:\Users\Alice\Desktop\steam.exe.lnk".to_string(),
        ];
        sort_paths(&mut steam_paths, "steam");
        assert_eq!(steam_paths[0], r"C:\Users\Alice\Desktop\steam.exe.lnk");
        assert_eq!(steam_paths[1], r"C:\Users\Alice\Desktop\Steam Launcher.lnk");
        assert_eq!(steam_paths[2], r"A:\Games\Steam\steam.exe");
    }

    #[test]
    fn multi_term_and_unicode_safe() {
        let mut paths = vec![
            r"C:\Users\Alice\Desktop\文档 edge 笔记.txt".to_string(),
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\测试应用.lnk".to_string(),
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge Beta.lnk".to_string(),
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge.lnk".to_string(),
        ];
        sort_paths(&mut paths, "  Microsoft   Edge ");
        assert_eq!(paths[0], r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge.lnk");
        assert_eq!(paths[1], r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge Beta.lnk");

        let mut cn = vec![r"D:\docs\关于文档edge说明.txt".to_string(), r"D:\docs\文档 edge.txt".to_string()];
        sort_paths(&mut cn, "edge");
        assert_eq!(cn[0], r"D:\docs\文档 edge.txt");
    }
}
