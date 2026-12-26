//! wiztree, photoview, rust-settings, debloat, purge: small stand-alone tools, one exe each in its own Program Files folder.
use crate::*;

// ---------- wiztree, photoview, debloat: small stand-alone tools, one exe each in its own Program Files folder ----------

/// WinRust Disk's own folder. It used to be Program Files\wiztree, which on a case-blind file system is the folder of the
/// real WizTree: installing overwrote its WizTree.exe, the updater kept doing so, and removing deleted the folder (#410).
pub(crate) fn wz_dir() -> PathBuf {
    program_files().join("winrust-disk")
}

/// Where v0.8.1 and older put WinRust Disk.
fn wz_old() -> PathBuf {
    program_files().join(r"wiztree\wiztree.exe")
}

/// Our wiztree.exe, not the real WizTree.exe that may share its path: ours carries the WinRust name in its texts.
fn ours(exe: &Path) -> bool {
    fs::read(exe).is_ok_and(|b| has_mark(&b))
}

fn has_mark(b: &[u8]) -> bool {
    b.windows(7).any(|w| w == b"WinRust")
}

/// An install of v0.8.1 or older is still in Program Files\wiztree.
pub(crate) fn wz_old_install() -> bool {
    wz_old().is_file() && ours(&wz_old())
}

/// Takes our old exe out of Program Files\wiztree. Only that file: the folder goes only if it is empty afterwards, so the
/// real WizTree living there keeps everything of its own.
fn wz_drop_old() {
    let old = wz_old();
    if !wz_old_install() {
        return;
    }
    i18n::proc::kill_exe(&old);
    soft(&old.display().to_string(), retry(|| fs::remove_file(&old)));
    if let Some(d) = old.parent() {
        let _ = fs::remove_dir(d); // fails while anything else is in there, as it should
    }
}

/// Runs a delete again for ~6 s while Windows or an antivirus still holds a file of a process that was just ended (#422).
/// Gone already counts as done.
fn retry(mut f: impl FnMut() -> std::io::Result<()>) -> Result<(), String> {
    let mut r = f();
    for _ in 0..30 {
        match &r {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound && matches!(e.raw_os_error(), Some(5 | 32 | 145)) => {}
            _ => break,
        }
        thread::sleep(std::time::Duration::from_millis(200));
        r = f();
    }
    match r {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

pub(crate) fn pv_dir() -> PathBuf {
    program_files().join("photoview")
}

pub(crate) fn st_dir() -> PathBuf {
    program_files().join("rust-settings")
}

pub(crate) fn db_dir() -> PathBuf {
    program_files().join("debloat")
}

/// Copies `exe` out of the payload into `dir` (an update: the running copy is killed first) and adds the Start Menu shortcut `lnk`.
pub(crate) fn tool_install(exe: &str, dir: &Path, lnk: Option<&str>) -> Result<(), String> {
    tool_replace(exe, dir, lnk, |dst| {
        i18n::proc::kill_exe(dst);
    })
}

/// The same; `end` ends the running copies that may be ended. The others keep the old file until they close.
fn tool_replace(exe: &str, dir: &Path, lnk: Option<&str>, end: impl Fn(&Path)) -> Result<(), String> {
    with_payload(&[exe], |d| {
        let dst = dir.join(exe);
        end(&dst);
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        put(&d.join(exe), &dst)?;
        if let Some(n) = lnk {
            soft(
                &tf!("ярлык «{n}» в меню Пуск не создан, поиск его не увидит", "Start menu shortcut '{n}' was not created, search will not find it", ja: "スタート メニューのショートカット '{n}' を作成できませんでした。検索で見つかりません", pt: "O atalho '{n}' do menu Iniciar não foi criado; a pesquisa não o encontrará", zh: "开始菜单快捷方式「{n}」未创建，搜索将找不到它", es: "no se creó el acceso directo «{n}» del menú Inicio; la búsqueda no lo encontrará", de: "Die Startmenü-Verknüpfung „{n}“ wurde nicht erstellt, die Suche findet sie nicht", fr: "le raccourci « {n} » du menu Démarrer n’a pas été créé ; il ne sera pas trouvé par la recherche", tr: "Başlat menüsünde '{n}' kısayolu oluşturulamadı; aramada görünmeyecek", tw: "未建立「開始」功能表捷徑「{n}」，搜尋將找不到它"),
                shortcut(&start_lnk(n), &dst, ""),
            );
        }
        Ok(())
    })
}

/// Ends the tool and deletes its folder (one of our own, nothing else lives there). Whatever is still held after the retries
/// is reported instead of left behind silently (#422).
pub(crate) fn tool_remove(exe: &str, dir: &Path, lnk: Option<&str>) {
    if let Some(n) = lnk {
        let _ = fs::remove_file(start_lnk(n));
    }
    i18n::proc::kill_exe(&dir.join(exe));
    drop_dir(dir);
}

/// Deletes one of our own folders; what is still held after the retries is told.
pub(crate) fn drop_dir(dir: &Path) {
    soft(&dir.display().to_string(), retry(|| fs::remove_dir_all(dir)));
}

/// The same for one file.
pub(crate) fn drop_file(file: &Path) {
    soft(&file.display().to_string(), retry(|| fs::remove_file(file)));
}

pub(crate) fn wt_dir() -> PathBuf {
    program_files().join("wintools")
}

/// (Russian name, English name, tool); the position + 1 is the icon in wintools.exe.
const WT_LINKS: [(&str, &str, &str); 8] = [
    ("Блокнот WinRust", "WinRust Notepad", "notepad"),
    ("Калькулятор WinRust", "WinRust Calculator", "calc"),
    ("Редактор реестра WinRust", "WinRust Registry Editor", "regedit"),
    ("Просмотр событий WinRust", "WinRust Event Viewer", "events"),
    ("Диспетчер устройств WinRust", "WinRust Device Manager", "devices"),
    ("Управление дисками WinRust", "WinRust Disk Management", "disks"),
    ("Плеер WinRust", "WinRust Player", "player"),
    ("Уведомления WinRust", "WinRust Notifications", "notify"),
];

/// Windows' programs that older installs redirected to wintools (IFEO); undone on install and uninstall.
const WT_REPLACES: [&str; 5] = ["notepad.exe", "calc.exe", "regedit.exe", "mmc.exe", "wmplayer.exe"];

fn ifeo(exe: &str) -> String {
    format!(r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\{exe}")
}

fn wt_redirected(key: &str) -> bool {
    reg_str(key, "Debugger").is_some_and(|d| d.to_lowercase().contains("wintools.exe"))
}

fn wt_restore() -> Result<(), String> {
    for name in WT_REPLACES {
        let key = ifeo(name);
        if wt_redirected(&key) {
            run("reg", &["delete", &key, "/v", "Debugger", "/f"])?;
        }
        if reg_dword(&key, "WinRustUseFilter") == Some(1) {
            run("reg", &["add", &key, "/v", "UseFilter", "/t", "REG_DWORD", "/d", "1", "/f"])?;
            run("reg", &["delete", &key, "/v", "WinRustUseFilter", "/f"])?;
        }
    }
    Ok(())
}

fn wt_unlink() {
    for (ru, en, _) in WT_LINKS {
        let _ = fs::remove_file(start_lnk(ru));
        let _ = fs::remove_file(start_lnk(en));
    }
}

/// A tool's shortcut in the language of now, icon number `i` of its exe.
fn tool_link((ru, en): (&str, &str), exe: &Path, args: &str, i: usize) {
    // WScript.Shell cannot save a Cyrillic file name: save the English one, then rename
    let made = start_lnk(en);
    let script = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}'); $s.TargetPath='{}'; $s.Arguments='{args}'; $s.IconLocation='{},{i}'; $s.Save()",
        made.display(),
        exe.display(),
        exe.display()
    );
    soft(
        en,
        run("powershell", &["-NoProfile", "-Command", &script])
            .and_then(|_| fs::rename(&made, start_lnk(t!(ru, en))).map_err(|e| e.to_string())),
    );
}

pub(crate) fn cn_dir() -> PathBuf {
    program_files().join("winrust-cine")
}

const CN_LINK: (&str, &str) = ("Кино WinRust", "WinRust Cine");
const CINE: &str = "winrust-cine.exe";
/// What finds, downloads and hands over the films; it runs while Cine or a film is open, and until its downloads are done.
const ENGINE: &str = "cine.exe";

/// Cine as it came until fork.46: inside wintools, for everyone.
fn cn_old() -> PathBuf {
    wt_dir().join(ENGINE)
}

/// Where Cine keeps the user's things. None: it is not known whose computer this is.
fn cn_data() -> Option<PathBuf> {
    let s = init().ok()?;
    let local = if s.other {
        // another account answered Windows' question for an administrator: its own folder says nothing
        let key = format!(r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{}", s.sid);
        let home = reg_str(&key, "ProfileImagePath")?;
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        PathBuf::from(home.replace("%SystemDrive%", &drive)).join(r"AppData\Local")
    } else {
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
    };
    Some(local.join(r"WinRust\cine"))
}

/// The old one counts only if it was ever opened (or nobody can tell): an update then brings the new one, and nobody else
/// gets it.
pub(crate) fn cn_installed() -> bool {
    cn_dir().join(CINE).is_file() || (cn_old().is_file() && cn_data().is_none_or(|d| d.exists()))
}

/// Once its windows are gone, gives the engine a moment to end by itself: only so does it leave its films in order. The one
/// that downloads without a window listens for an event.
fn cn_end(engine: &Path) {
    let name: Vec<u16> = "Local\\WinRustCineEnd\0".encode_utf16().collect();
    for _ in 0..25 {
        if !i18n::proc::runs(engine) {
            return;
        }
        // each time: it listens only once its window is gone
        unsafe {
            use windows_sys::Win32::{
                Foundation::CloseHandle,
                System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent},
            };
            let end = OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr());
            if !end.is_null() {
                SetEvent(end);
                CloseHandle(end);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    i18n::proc::kill_exe(engine);
}

fn cn_unlink() {
    let _ = fs::remove_file(start_lnk(CN_LINK.0));
    let _ = fs::remove_file(start_lnk(CN_LINK.1));
}

/// Takes the Cine of before out of wintools.
fn cn_remove_old() -> Result<(), String> {
    if !cn_old().exists() {
        return Ok(());
    }
    if i18n::proc::runs(&cn_old()) {
        // its windows were wintools', as a Notepad with a text not saved yet may be: only they are ended
        i18n::proc::kill_exe_with(&wt_dir().join("wintools.exe"), |a| matches!(a, "cine" | "player -"));
        cn_end(&cn_old());
    }
    retry(|| fs::remove_file(cn_old()))
}

pub(crate) fn cn_install() -> Result<(), String> {
    i18n::proc::kill_exe(&cn_dir().join(CINE));
    cn_end(&cn_dir().join(ENGINE));
    tool_install(ENGINE, &cn_dir(), None)?;
    tool_install(CINE, &cn_dir(), None)?;
    soft("Cine", cn_remove_old()); // last: when an antivirus stops the new one, the next update still knows it was wanted
    cn_unlink(); // the language may have changed since the last install
    tool_link(CN_LINK, &cn_dir().join(CINE), "", 0);
    Ok(())
}

pub(crate) fn cn_uninstall() -> Result<(), String> {
    cn_unlink();
    i18n::proc::kill_exe(&cn_dir().join(CINE));
    cn_end(&cn_dir().join(ENGINE));
    soft("Cine", cn_remove_old());
    if cn_dir().exists() {
        tool_remove(CINE, &cn_dir(), None);
    }
    // we run with other rights and delete nothing in the user's own folders: a link there could lead anywhere
    if let Some(d) = cn_data().filter(|d| d.exists()) {
        log(&tf!("Cine: фильмы, профили и доступ к Google Drive остались в {}. Папку можно удалить.",
            "Cine: films, profiles and the access to Google Drive are still in {}. The folder can be deleted.",
            pt: "Cine: os filmes, os perfis e o acesso ao Google Drive continuam em {}. A pasta pode ser apagada.",
            d.display()));
    }
    Ok(())
}

/// The Cine that lived in wintools becomes one of its own, if that has not happened yet.
fn cn_move() {
    if cn_old().exists() {
        let new = cn_dir().join(CINE).is_file();
        let done = if new { cn_remove_old() } else { cn_install() };
        if !new && done.is_ok() {
            soft("version", i18n::modules::set_version("cine", Some(i18n::updater::fork_version())));
        }
        soft("Cine", done);
    }
}

/// Shortcuts, then Windows' own programs are redirected to ours.
pub(crate) fn wt_install() -> Result<(), String> {
    // Cine left this program: whoever used it gets it as one of its own, for the others it goes
    if cn_installed() {
        cn_move();
    } else {
        soft("Cine", cn_remove_old());
        cn_unlink();
    }
    // a Notepad stays open: it may hold a text that was not saved
    tool_replace("wintools.exe", &wt_dir(), None, |exe| {
        i18n::proc::kill_exe_with(exe, |a| a.split(' ').next() != Some("notepad"))
    })?;
    wt_unlink(); // the language may have changed since the last install
    let exe = wt_dir().join("wintools.exe");
    for (i, (ru, en, tool)) in WT_LINKS.into_iter().enumerate() {
        tool_link((ru, en), &exe, tool, i);
    }
    soft("Open with", wt_open_with());
    // Windows' own programs are no longer redirected to these (an IFEO "Debugger", which antivirus flags as a
    // hijack): an older install's redirect is undone. Run and the search open them by name instead (rust-search).
    wt_restore()
}

/// (ProgID, name in "Open with", tool, what it is, extensions).
const WT_TYPES: [(&str, &str, &str, &str, &[&str]); 2] = [
    ("WinRustText", "WinRust Notepad", "notepad", "Text file", &["txt", "log", "ini", "cfg", "md", "env"]),
    (
        "WinRustMedia",
        "WinRust Player",
        "player",
        "Media file",
        &[
            "mp3", "wav", "wma", "m4a", "aac", "flac", "ogg", "opus", "mp4", "m4v", "mkv", "avi", "wmv", "mov", "webm",
            "3gp",
        ],
    ),
];

/// "Open with" and Default apps entries; Windows lets only the user pick the default.
fn wt_open_with() -> Result<(), String> {
    let exe = wt_dir().join("wintools.exe").display().to_string();
    let add = |key: &str, name: Option<&str>, data: &str| {
        let mut a = vec!["add", key, "/d", data, "/f"];
        match name {
            Some(n) => a.extend(["/v", n]),
            None => a.push("/ve"),
        }
        run("reg", &a)
    };
    for (prog, app, tool, what, exts) in WT_TYPES {
        add(&format!(r"HKLM\SOFTWARE\Classes\{prog}"), None, what)?;
        let icon_index =
            WT_LINKS.iter().position(|(_, _, name)| *name == tool).ok_or_else(|| format!("Missing icon for {tool}"))?;
        let icon = format!("\"{exe}\",{icon_index}");
        add(&format!(r"HKLM\SOFTWARE\Classes\{prog}\DefaultIcon"), None, &icon)?;
        add(&format!(r"HKLM\SOFTWARE\Classes\{prog}\shell\open\command"), None, &format!("\"{exe}\" {tool} \"%1\""))?;
        let caps = format!(r"SOFTWARE\WinRust\wintools\{tool}\Capabilities");
        add(&format!(r"HKLM\{caps}"), Some("ApplicationName"), app)?;
        // without it Windows shows the exe's first icon, Notepad's
        add(&format!(r"HKLM\{caps}"), Some("ApplicationIcon"), &icon)?;
        let own = format!(r"HKLM\SOFTWARE\Classes\{prog}\Application");
        add(&own, Some("ApplicationName"), app)?;
        add(&own, Some("ApplicationIcon"), &icon)?;
        add(&format!(r"HKLM\{caps}"), Some("ApplicationDescription"), what)?;
        for e in exts {
            add(&format!(r"HKLM\{caps}\FileAssociations"), Some(&format!(".{e}")), prog)?;
            add(&format!(r"HKLM\SOFTWARE\Classes\.{e}\OpenWithProgids"), Some(prog), "")?;
        }
        add(r"HKLM\SOFTWARE\RegisteredApplications", Some(app), &caps)?;
    }
    Ok(())
}

fn wt_open_without() {
    for (prog, app, _, _, exts) in WT_TYPES {
        for e in exts {
            let _ = run("reg", &["delete", &format!(r"HKLM\SOFTWARE\Classes\.{e}\OpenWithProgids"), "/v", prog, "/f"]);
        }
        let _ = run("reg", &["delete", r"HKLM\SOFTWARE\RegisteredApplications", "/v", app, "/f"]);
        let _ = run("reg", &["delete", &format!(r"HKLM\SOFTWARE\Classes\{prog}"), "/f"]);
    }
    let _ = run("reg", &["delete", r"HKLM\SOFTWARE\WinRust\wintools", "/f"]);
}

/// A WinRust Notepad holds a text that was not saved: its tabs carry the mark that draws their dot.
fn wt_unsaved() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, EnumWindows, GetPropW, GetWindowThreadProcessId,
    };
    unsafe extern "system" fn tab(h: HWND, found: LPARAM) -> i32 {
        unsafe {
            let dirty = !GetPropW(h, wide("wr-dirty").as_ptr()).is_null();
            *(found as *mut bool) |= dirty;
            !dirty as i32
        }
    }
    unsafe extern "system" fn top(h: HWND, found: LPARAM) -> i32 {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(h, &mut pid);
            if i18n::proc::exe_path(pid).is_some_and(|p| p.to_lowercase().ends_with(r"\wintools.exe")) {
                EnumChildWindows(h, Some(tab), found);
            }
        }
        1
    }
    let mut found = false;
    unsafe { EnumWindows(Some(top), &mut found as *mut bool as LPARAM) };
    found
}

pub(crate) fn wt_uninstall() -> Result<(), String> {
    if wt_unsaved() {
        return Err(t!("в Блокноте WinRust есть несохранённый текст: сохраните его и повторите", "WinRust Notepad has a text that was not saved: save it and try again", pt: "o Bloco de Notas do WinRust tem um texto não salvo: salve e tente de novo", es: "el Bloc de notas de WinRust tiene un texto sin guardar: guárdalo y vuelve a intentarlo").into());
    }
    wt_restore()?; // first: with the exe gone, Notepad and the rest would not start at all
    wt_unlink();
    wt_open_without();
    if cn_installed() {
        cn_move(); // only wintools was to go
    } else {
        soft("Cine", cn_remove_old());
        cn_unlink();
    }
    tool_remove("wintools.exe", &wt_dir(), None);
    Ok(())
}

pub(crate) fn st_install() -> Result<(), String> {
    tool_install("rust-settings.exe", &st_dir(), Some("WinRust Settings"))
}

pub(crate) fn st_uninstall() -> Result<(), String> {
    tool_remove("rust-settings.exe", &st_dir(), Some("WinRust Settings")); // also ends the night-light helper (same exe)
    // what the night-light switch left for the user: its autostart value and its setting
    let _ =
        run("reg", &["delete", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "WinRustNightLight", "/f"]);
    let _ = run("reg", &["delete", r"HKCU\Software\WinRust\NightLight", "/f"]);
    // right-click menu entries turned off in Settings (data "WinRust") come back; the user's own blocks stay
    let blocked = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked";
    if let Ok(list) = out("reg", &["query", blocked, "/f", "WinRust", "/d", "/e"]) {
        for id in list.lines().filter_map(|l| l.split_whitespace().next()).filter(|id| id.starts_with('{')) {
            let _ = run("reg", &["delete", blocked, "/v", id, "/f"]);
        }
    }
    Ok(())
}

/// rust-explorer as a plain file manager next to the Windows taskbar (#196): nothing replaced, no topbar needed.
/// The copy has its own name: installing or removing it must not end the rust-explorer that is the shell.
pub(crate) fn files_dir() -> PathBuf {
    program_files().join("winrust-files")
}

pub(crate) const FILES_EXE: &str = "rs-files.exe";

pub(crate) fn files_install() -> Result<(), String> {
    with_payload(&["rust-explorer.exe"], |d| {
        let dst = files_dir().join(FILES_EXE);
        i18n::proc::kill_exe(&dst);
        fs::create_dir_all(files_dir()).map_err(|e| e.to_string())?;
        put(&d.join("rust-explorer.exe"), &dst)?;
        soft("WinRust Explorer", shortcut(&start_lnk("WinRust Explorer"), &dst, ""));
        Ok(())
    })
}

pub(crate) fn files_uninstall() -> Result<(), String> {
    tool_remove(FILES_EXE, &files_dir(), Some("WinRust Explorer"));
    Ok(())
}

/// Also moves an old install out of the real WizTree's folder: the shortcut then points at the new place.
pub(crate) fn wz_install() -> Result<(), String> {
    tool_install("wiztree.exe", &wz_dir(), Some("WinRust Disk"))?;
    wz_drop_old();
    Ok(())
}

pub(crate) fn wz_uninstall() -> Result<(), String> {
    tool_remove("wiztree.exe", &wz_dir(), Some("WinRust Disk"));
    wz_drop_old();
    Ok(())
}

pub(crate) const PV_EXTS: [&str; 11] =
    ["jpg", "jpeg", "jfif", "png", "bmp", "gif", "tif", "tiff", "webp", "heic", "avif"]; // keep in step with photoview's EXTS
pub(crate) const PV_PROG: &str = "WinRustPhoto";
pub(crate) const PV_APP: &str = "WinRust Photo Viewer";

/// "Open with" entry and a Default apps entry; the default itself stays the user's choice (Windows does not allow setting it from code).
pub(crate) fn pv_install() -> Result<(), String> {
    tool_install("photoview.exe", &pv_dir(), Some("Photo viewer"))?;
    let exe = pv_dir().join("photoview.exe").display().to_string().replace('\\', r"\\");
    let mut reg = format!(
        "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_LOCAL_MACHINE\\SOFTWARE\\Classes\\{PV_PROG}]\r\n@=\"Picture\"\r\n\r\n[HKEY_LOCAL_MACHINE\\SOFTWARE\\Classes\\{PV_PROG}\\shell\\open\\command]\r\n@=\"\\\"{exe}\\\" \\\"%1\\\"\"\r\n\r\n\
         [HKEY_LOCAL_MACHINE\\SOFTWARE\\WinRust\\PhotoView\\Capabilities]\r\n\"ApplicationName\"=\"{PV_APP}\"\r\n\"ApplicationDescription\"=\"Fast picture viewer\"\r\n\r\n[HKEY_LOCAL_MACHINE\\SOFTWARE\\WinRust\\PhotoView\\Capabilities\\FileAssociations]\r\n"
    );
    for e in PV_EXTS {
        reg += &format!("\".{e}\"=\"{PV_PROG}\"\r\n");
    }
    reg += &format!(
        "\r\n[HKEY_LOCAL_MACHINE\\SOFTWARE\\RegisteredApplications]\r\n\"{PV_APP}\"=\"SOFTWARE\\\\WinRust\\\\PhotoView\\\\Capabilities\"\r\n"
    );
    for e in PV_EXTS {
        reg +=
            &format!("\r\n[HKEY_LOCAL_MACHINE\\SOFTWARE\\Classes\\.{e}\\OpenWithProgids]\r\n\"{PV_PROG}\"=hex(0):\r\n");
    }
    // the .reg lives in Program Files (admin-only), not %TEMP%
    let f = pv_dir().join("register.reg");
    fs::write(&f, reg).map_err(|e| format!("{}: {e}", f.display()))?;
    let r = run("reg", &["import", &f.display().to_string()]);
    let _ = fs::remove_file(&f);
    r
}

pub(crate) fn pv_uninstall() -> Result<(), String> {
    for e in PV_EXTS {
        let _ = run("reg", &["delete", &format!(r"HKLM\SOFTWARE\Classes\.{e}\OpenWithProgids"), "/v", PV_PROG, "/f"]);
    }
    let _ = run("reg", &["delete", r"HKLM\SOFTWARE\RegisteredApplications", "/v", PV_APP, "/f"]);
    let _ = run("reg", &["delete", &format!(r"HKLM\SOFTWARE\Classes\{PV_PROG}"), "/f"]);
    let _ = run("reg", &["delete", r"HKLM\SOFTWARE\WinRust\PhotoView", "/f"]);
    tool_remove("photoview.exe", &pv_dir(), Some("Photo viewer"));
    Ok(())
}

/// Installing = applying: debloat.exe --apply writes an undo file first, uninstalling plays it back.
pub(crate) fn db_install() -> Result<(), String> {
    tool_install("debloat.exe", &db_dir(), None)?;
    out(&db_dir().join("debloat.exe").display().to_string(), &["--apply"]).map(|_| ())
}

pub(crate) fn db_uninstall() -> Result<(), String> {
    let exe = db_dir().join("debloat.exe");
    if exe.is_file() {
        out(&exe.display().to_string(), &["--undo"])?; // on failure the exe and the undo file stay, so it can be repeated
        let old = winrust_common::machine::old_file(r"winrust-debloat\undo.txt");
        if old.is_file() {
            WARN.lock().unwrap().push(
                tf!("не возвращено: {} создан не администратором", "not restored: {} was not made by an administrator", pt: "não restaurado: {} não foi criado por um administrador", old.display()),
            );
        }
    }
    tool_remove("debloat.exe", &db_dir(), None);
    Ok(())
}
