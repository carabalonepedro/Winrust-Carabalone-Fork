//! User-invoked window layouts, with optional folders for WinRust Explorer windows.
use super::*;
use std::{
    cell::RefCell,
    fs,
    path::Path,
    time::{Duration, Instant},
};

struct Entry {
    exe: String,
    folder: String,
    area: RECT,
    maximized: bool,
}

thread_local! {
    static PENDING: RefCell<Option<(Instant, Vec<Entry>)>> = const { RefCell::new(None) };
}

fn slot(n: usize) -> PathBuf {
    appdata_file(&format!("winrust-workspace-{}.tsv", n + 1))
}

fn read(path: &Path) -> Vec<Entry> {
    parse(&fs::read_to_string(path).unwrap_or_default())
}

fn parse(text: &str) -> Vec<Entry> {
    text.lines()
        .take(32)
        .filter_map(|line| {
            let (position, app) = line.split_once('\t')?;
            let (exe, folder) = app.split_once('\t').unwrap_or((app, ""));
            let values: Vec<i32> = position.split(',').map(str::parse).collect::<Result<_, _>>().ok()?;
            let [left, top, right, bottom, max] = values[..] else { return None };
            if !right.checked_sub(left).is_some_and(|w| w > 0)
                || !bottom.checked_sub(top).is_some_and(|h| h > 0)
                || !Path::new(exe).is_absolute()
                || !exe.to_ascii_lowercase().ends_with(".exe")
                || (!folder.is_empty() && (!is_file_manager(exe) || !Path::new(folder).is_absolute()))
            {
                return None;
            }
            Some(Entry {
                exe: exe.into(),
                folder: folder.into(),
                area: RECT { left, top, right, bottom },
                maximized: max != 0,
            })
        })
        .collect()
}

fn is_file_manager(exe: &str) -> bool {
    exe.rsplit('\\').next().is_some_and(|name| name.eq_ignore_ascii_case("rust-explorer.exe"))
}

unsafe fn explorer_folder(h: HWND, exe: &str) -> String {
    if !is_file_manager(exe) {
        return String::new();
    }
    let chrome = FindWindowExW(h, null_mut(), wide("RxChrome").as_ptr(), null());
    if chrome.is_null() {
        return String::new();
    }
    let edit = FindWindowExW(chrome, null_mut(), wide("Edit").as_ptr(), null());
    let mut path = [0u16; 1024];
    let mut len = 0;
    if !edit.is_null()
        && SendMessageTimeoutW(edit, WM_GETTEXT, path.len(), path.as_mut_ptr() as isize, SMTO_ABORTIFHUNG, 40, &mut len)
            != 0
    {
        let folder = wstr_of(&path);
        if Path::new(&folder).is_absolute() && !folder.contains(['\n', '\r', '\t']) {
            return folder;
        }
    }
    String::new()
}

unsafe fn windows() -> Vec<(String, String, HWND)> {
    let handles: Vec<HWND> = BTNS.with_borrow(|b| b.iter().flat_map(|btn| btn.wins.iter().copied()).collect());
    handles
        .into_iter()
        .filter_map(|h| {
            let mut pid = 0;
            GetWindowThreadProcessId(h, &mut pid);
            winrust_common::proc::exe_path(pid).map(|exe| (explorer_folder(h, &exe), exe, h))
        })
        .map(|(folder, exe, h)| (exe, folder, h))
        .collect()
}

unsafe fn save(n: usize) {
    let mut seen = std::collections::HashSet::new();
    let mut text = String::new();
    for (exe, folder, h) in windows() {
        if IsIconic(h) != 0
            || !seen.insert((exe.to_lowercase(), folder.to_lowercase()))
            || exe.contains(['\n', '\r', '\t'])
        {
            continue;
        }
        let mut area = RECT::default();
        if GetWindowRect(h, &mut area) != 0 {
            use std::fmt::Write;
            let _ = writeln!(
                text,
                "{},{},{},{},{}\t{exe}\t{folder}",
                area.left,
                area.top,
                area.right,
                area.bottom,
                IsZoomed(h)
            );
        }
        if seen.len() == 32 {
            break;
        }
    }
    let owner = BAR.load(Relaxed) as HWND;
    let result = if text.is_empty() {
        t!("Нет открытых окон.", "No open windows to save.", pt: "Nenhuma janela aberta para salvar.")
    } else if fs::write(slot(n), text).is_err() {
        t!("Не удалось сохранить окна.", "Could not save the workspace.", pt: "Não foi possível salvar o espaço de trabalho.")
    } else {
        t!("Окна сохранены.", "Workspace saved.", pt: "Espaço de trabalho salvo.")
    };
    MessageBoxW(owner, wide(result).as_ptr(), wide("WinRust").as_ptr(), MB_OK | MB_ICONINFORMATION);
}

unsafe fn place_window(h: HWND, entry: &Entry) {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let monitor = MonitorFromRect(&entry.area, MONITOR_DEFAULTTONEAREST);
    if GetMonitorInfoW(monitor, &mut info) == 0 {
        return;
    }
    let mut area = entry.area;
    clamp_rect(&mut area, info.rcWork);
    ShowWindow(h, SW_RESTORE);
    SetWindowPos(
        h,
        null_mut(),
        area.left,
        area.top,
        area.right - area.left,
        area.bottom - area.top,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
    if entry.maximized {
        ShowWindow(h, SW_MAXIMIZE);
    }
}

unsafe fn open(n: usize) {
    if PENDING.with_borrow(Option::is_some) {
        return;
    }
    let mut entries = read(&slot(n));
    let existing = windows();
    entries.retain(|entry| {
        if let Some(h) = find(entry, &existing) {
            place_window(h, entry);
            false
        } else {
            true
        }
    });
    let owner = BAR.load(Relaxed) as HWND;
    if entries.is_empty() {
        return;
    }
    let apps: Vec<_> = entries.iter().map(|e| (e.exe.clone(), e.folder.clone())).collect();
    std::thread::spawn(move || {
        for (exe, folder) in apps {
            if !Path::new(&exe).is_file() {
                continue;
            }
            if folder.is_empty() {
                winrust_common::launch::program(&exe);
            } else if Path::new(&folder).is_dir() {
                winrust_common::launch::executable_args(Path::new(&exe), &[&folder, "--new-window"]);
            }
        }
    });
    PENDING.set(Some((Instant::now() + Duration::from_secs(20), entries)));
    SetTimer(owner, WORKSPACE_TIMER, 250, None);
}

fn find(entry: &Entry, windows: &[(String, String, HWND)]) -> Option<HWND> {
    windows.iter().find_map(|(exe, folder, h)| {
        (exe.eq_ignore_ascii_case(&entry.exe)
            && (entry.folder.is_empty() || folder.eq_ignore_ascii_case(&entry.folder)))
        .then_some(*h)
    })
}

pub unsafe fn tick(owner: HWND) {
    let Some((deadline, mut entries)) = PENDING.take() else {
        KillTimer(owner, WORKSPACE_TIMER);
        return;
    };
    let existing = windows();
    entries.retain(|entry| {
        if let Some(h) = find(entry, &existing) {
            place_window(h, entry);
            false
        } else {
            true
        }
    });
    if entries.is_empty() || Instant::now() >= deadline {
        KillTimer(owner, WORKSPACE_TIMER);
    } else {
        PENDING.set(Some((deadline, entries)));
    }
}

pub fn menu(x: i32) {
    let names = [
        t!("Разработка", "Development", pt: "Desenvolvimento"),
        t!("Работа", "Work", pt: "Trabalho"),
        t!("Личное", "Personal", pt: "Pessoal"),
    ];
    let mut items = Vec::new();
    let mut actions = Vec::new();
    for (n, label) in names.into_iter().enumerate() {
        let exists = slot(n).is_file();
        if exists {
            items.push(fly::MItem::new(label).sep());
            actions.push((n, false));
        }
        let title = if exists {
            tf!("Обновить {}", "Update {}", pt: "Atualizar {}", label)
        } else {
            tf!("Сохранить как {}", "Save as {}", pt: "Salvar como {}", label)
        };
        items.push(fly::MItem::new(title));
        actions.push((n, true));
    }
    fly::menu(x, None, items, move |i| unsafe {
        if let Some(&(n, write)) = actions.get(i) {
            if write { save(n) } else { open(n) }
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn saved_folders_keep_their_own_windows_and_bad_rows_are_ignored() {
        use super::{find, parse};
        let entries = parse(
            "0,0,300,400,0\tC:\\Rust\\rust-explorer.exe\tD:\\Projects\n0,0,300,400,0\tC:\\Rust\\rust-explorer.exe\tE:\\Media\ninvalid\n0,0,10,10,0\tapp.exe",
        );
        assert_eq!(entries.len(), 2);
        let windows = [
            (entries[0].exe.clone(), entries[1].folder.clone(), 1 as _),
            (entries[0].exe.clone(), entries[0].folder.clone(), 2 as _),
        ];
        assert_eq!(find(&entries[0], &windows), Some(2 as _));
        assert_eq!(find(&entries[1], &windows), Some(1 as _));
    }
}
