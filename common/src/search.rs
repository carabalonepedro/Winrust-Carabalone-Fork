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
/// What Windows' own search leaves out too: system stores, caches, build output, the innards of installed programs.
const JUNK: [&str; 18] = [
    "\\winsxs\\",
    "\\windowsapps\\",
    "\\windows\\recent\\",
    "\\windows\\prefetch\\",
    "\\crashdumps\\",
    "\\wer\\reportarchive\\",
    "\\system volume information\\",
    "\\node_modules\\",
    "\\__pycache__\\",
    "\\site-packages\\",
    "\\target\\debug\\",
    "\\target\\release\\",
    "\\windows.old\\",
    "\\package cache\\",
    "\\driverstore\\",
    "\\temp\\",
    "\\cache\\",
    "\\code cache\\",
];
const JUNK_EXTS: [&str; 30] = [
    "dll",
    "sys",
    "mui",
    "cat",
    "manifest",
    "pak",
    "tmp",
    "pf",
    "etl",
    "pdb",
    "lib",
    "obj",
    "o",
    "a",
    "rlib",
    "rmeta",
    "pyc",
    "pyd",
    "ocx",
    "drv",
    "nls",
    "mum",
    "resx",
    "ilk",
    "exp",
    "crdownload",
    "partial",
    "blf",
    "class",
    "dex",
];
/// Folders of installed programs and their data: only a program to start is worth showing from there.
const INNARDS: [&str; 4] = ["\\program files\\", "\\program files (x86)\\", "\\programdata\\", "\\appdata\\"];
const HELPERS: [&str; 10] = [
    "unins",
    "crashpad",
    "crashhandler",
    "crash_",
    "crashreport",
    "elevation_service",
    "notification_helper",
    "vcredist",
    "vc_redist",
    "dxsetup",
];

/// Not worth a row in a list of results: nobody looks for it by name. Start menu shortcuts always are.
pub fn is_junk(path: &str) -> bool {
    let l = path.to_lowercase();
    if l.contains(START_MENU) {
        return l.contains("uninstall") || l.ends_with("desktop.ini");
    }
    let file = l.rsplit('\\').next().unwrap_or(&l);
    let ext = file.rsplit_once('.').map_or("", |f| f.1);
    let starts = matches!(ext, "exe" | "msc" | "cpl" | "lnk");
    // the names Windows gives Store apps (wt.exe, notepad.exe) lie loose in this folder
    if let Some((_, rest)) = l.split_once("\\appdata\\local\\microsoft\\windowsapps\\") {
        return rest != file || ext != "exe";
    }
    if JUNK.iter().any(|j| l.contains(j))
        || JUNK_EXTS.contains(&ext)
        || l.split('\\').any(|part| part.starts_with(['.', '$', '~'])) // .git, $Recycle.Bin, Office's ~$lock files
        || matches!(file, "desktop.ini" | "thumbs.db")
    {
        return true;
    }
    // Windows itself: its programs and consoles, none of the rest
    if let Some((_, rest)) = l.split_once(":\\windows\\") {
        return !starts || !(rest == file || rest.strip_prefix("system32\\") == Some(file));
    }
    INNARDS.iter().any(|d| l.contains(d)) && (!starts || ext == "lnk" || HELPERS.iter().any(|h| file.contains(h)))
}

/// The results without the junk; all of them when there is nothing else ("kernel32.dll" is still found).
pub fn tidy(paths: Vec<String>) -> Vec<String> {
    if paths.iter().all(|p| is_junk(p)) { paths } else { paths.into_iter().filter(|p| !is_junk(p)).collect() }
}

pub fn pipe_name(d: char) -> String {
    format!("\\\\.\\pipe\\rs-search-{d}")
}

/// Letters of all mounted drives. Cheap: no volume is touched, so sleeping disks stay asleep.
pub fn drive_letters() -> Vec<char> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26).filter(|i| mask & (1 << i) != 0).map(|i| (b'A' + i as u8) as char).collect()
}

/// Whose pipe is this? The service runs as SYSTEM or from an elevated installer; another program of the user can make a
/// pipe of that name while the service is down, but not one owned by these two.
fn trusted(p: &std::fs::File) -> bool {
    use std::{os::windows::io::AsRawHandle, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT},
            IsWellKnownSid, OWNER_SECURITY_INFORMATION, WinBuiltinAdministratorsSid, WinLocalSystemSid,
        },
    };
    unsafe {
        let (mut owner, mut sd) = (null_mut(), null_mut());
        let (none, all) = (null_mut(), OWNER_SECURITY_INFORMATION);
        let h = p.as_raw_handle();
        if GetSecurityInfo(h, SE_KERNEL_OBJECT, all, &mut owner, none, null_mut(), null_mut(), &mut sd) != 0 {
            return false;
        }
        let ok = !owner.is_null()
            && (IsWellKnownSid(owner, WinLocalSystemSid) != 0
                || IsWellKnownSid(owner, WinBuiltinAdministratorsSid) != 0);
        LocalFree(sd);
        ok
    }
}

/// Connects to drive `d`'s service. None = no service for that drive (or a pipe that is not its own).
fn connect(d: char) -> Option<io::Result<std::fs::File>> {
    use std::os::windows::fs::OpenOptionsExt;
    const SECURITY_IDENTIFICATION: u32 = 0x1_0000; // the other end may see who asks, not act as them
    let name = pipe_name(d);
    let mut attempt = 0;
    loop {
        match OpenOptions::new().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION).open(&name) {
            Ok(p) => return trusted(&p).then_some(Ok(p)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempt < PIPE_RETRY_ATTEMPTS => {
                attempt += 1;
                thread::sleep(PIPE_RETRY_DELAY);
            }
            Err(e) => return Some(Err(e)),
        }
    }
}

/// Does the search service answer for this drive?
pub fn serving(d: char) -> bool {
    connect(d).is_some_and(|p| p.is_ok())
}

/// Asks drive `d`'s service. None = no service for that drive (pipe missing).
pub fn ask(d: char, q: &str) -> Option<io::Result<String>> {
    let mut p = match connect(d)? {
        Ok(p) => p,
        Err(e) => return Some(Err(e)),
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

    let junk = is_junk(path) as u8;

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

/// Result paths from every drive's service without the junk (the "... N more" line dropped). Empty when no service runs.
pub fn ask_all(q: &str) -> Vec<String> {
    let mut out: Vec<String> = drive_letters()
        .into_iter()
        .filter_map(|d| ask(d, q)?.ok())
        .flat_map(|s| {
            s.lines().filter(|l| !l.is_empty() && !l.starts_with("... ")).map(String::from).collect::<Vec<_>>()
        })
        .collect();
    sort_paths(&mut out, q);
    tidy(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junk_is_left_out_unless_there_is_nothing_else() {
        for good in [
            r"C:\Users\a\Documents\relatorio.pdf",
            r"C:\Users\a\Downloads\setup.exe",
            r"C:\Users\a\AppData\Local\Programs\Microsoft VS Code\Code.exe",
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Google Chrome.lnk",
            r"C:\Windows\System32\notepad.exe",
            r"C:\Windows\regedit.exe",
            r"D:\Dev\WinRust\Cargo.toml",
            r"C:\Program Files\7-Zip\7zFM.exe",
        ] {
            assert!(!is_junk(good), "{good}");
        }
        for junk in [
            r"C:\Windows\System32\kernel32.dll",
            r"C:\Windows\System32\drivers\x.exe",
            r"C:\Windows\Logs\chrome.log",
            r"C:\Program Files\Google\Chrome\Application\1.0\chrome_100.pak",
            r"C:\Program Files\App\unins000.exe",
            r"C:\Program Files\App\readme.txt",
            r"C:\Users\a\AppData\Roaming\Code\settings.json",
            r"C:\Users\a\.cargo\registry\chrome.rs",
            r"D:\Dev\x\node_modules\chrome\index.js",
            r"C:\$Recycle.Bin\S-1\chrome.txt",
            r"C:\Users\a\Documents\~$relatorio.docx",
        ] {
            assert!(is_junk(junk), "{junk}");
        }
        let v = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (dll, doc) = (r"C:\Windows\System32\kernel32.dll", r"D:\kernel.txt");
        assert_eq!(tidy(v(&[dll, doc])), v(&[doc]));
        assert_eq!(tidy(v(&[dll])), v(&[dll]));
    }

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
