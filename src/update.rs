//! The installer's own copy and its "Installed apps" entry. This fork has no updater: upstream's ran as SYSTEM every day and
//! installed whatever the owner's key signed. Here an update is a new build, run by hand.
use crate::*;

/// Upstream's SYSTEM task. Never created here; removed when an official install is taken over.
const TASK: &str = "WinRust-update";
/// The "Installed apps" entry: WinRust can be removed from Windows Settings even when the downloaded exe is gone (#178).
const ARP: &str = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\WinRust";

fn home() -> PathBuf {
    program_files().join("WinRust")
}

fn self_exe() -> PathBuf {
    home().join("WinRust.exe")
}

/// After install / uninstall: the installer copy and its entry exist exactly while at least one plugin is installed.
pub(crate) fn registration_sync() {
    let _ = run("schtasks", &["/delete", "/tn", TASK, "/f"]);
    // the task may be gone already (that is a failure too): only one that is still there is worth a warning
    if run("schtasks", &["/query", "/tn", TASK]).is_ok() {
        WARN.lock().unwrap().push(t!("официальная задача WinRust-update не удалена", "the official WinRust-update task could not be removed", pt: "a tarefa oficial WinRust-update não pôde ser removida").into());
    }
    leftovers();
    for p in PLUGINS.iter().filter(|p| !(p.installed)()) {
        soft("version", modules::set_version(p.name, None));
    }
    if PLUGINS.iter().any(|p| (p.installed)()) {
        soft(
            t!("установщик не зарегистрирован", "the installer was not registered", pt: "o instalador não foi registrado"),
            register(),
        );
    } else {
        let _ = run("reg", &["delete", ARP, "/f"]);
        let _ = fs::remove_dir_all(home()); // fails harmlessly if this very copy is running
    }
}

/// What an official install leaves that nothing here would ever take away: its updater's old copies, and purge, which this
/// fork does not have. Only names it used; a folder goes only when that empties it.
fn leftovers() {
    let dirs = [
        (tm_dir(), &["rtaskmgr-win32", "rs-du", "debloat"][..]),
        (prog_dir(), &["rs", "rs-launcher"]),
        (bar_dir(), &["topbar", "reshell"]),
        (rx_dir(), &["rust-explorer", "rs-shell"]),
        (files_dir(), &["rs-files"]),
        (wt_dir(), &["wintools", "cine"]),
        (cn_dir(), &["winrust-cine", "cine"]),
        (wz_dir(), &["wiztree"]),
        (pv_dir(), &["photoview"]),
        (st_dir(), &["rust-settings"]),
        (db_dir(), &["debloat"]),
        (program_files().join("purge"), &["purge"]),
        (home(), &["winrust"]),
    ];
    // an installer that was ended half-way leaves its unpacked programs
    for e in fs::read_dir(program_files()).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if let Some(pid) = n.strip_prefix("plugin-launcher-tmp-").and_then(|p| p.parse().ok())
            && winrust_common::proc::exe_path(pid).is_none()
        {
            let _ = fs::remove_dir_all(e.path());
        }
    }
    for (dir, names) in dirs {
        let mut any = false;
        for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let is_purge = || fs::read(e.path()).is_ok_and(|b| b.windows(10).any(|w| w == b"--onedrive")); // that purge, not another program of this name
            let n = e.file_name().to_string_lossy().into_owned();
            if leftover(&n, names) && (!n.eq_ignore_ascii_case("purge.exe") || is_purge()) {
                any |= fs::remove_file(e.path()).is_ok();
            }
        }
        if any {
            let _ = fs::remove_dir(&dir);
        } // fails, as it should, while anything is in it
    }
}

fn leftover(file: &str, names: &[&str]) -> bool {
    let f = file.to_lowercase();
    names.iter().any(|n| f.strip_prefix(n).is_some_and(|r| r.starts_with(".exe.old") || r == ".exe.new"))
        || (f == "purge.exe" && names == ["purge"])
}

#[test]
fn only_the_official_leftovers_go() {
    assert!(
        leftover("Topbar.exe.old", &["topbar"])
            && leftover("topbar.exe.old123", &["topbar"])
            && leftover("purge.exe", &["purge"])
    );
    assert!(
        !leftover("topbar.exe", &["topbar"])
            && !leftover("other.exe.old", &["topbar"])
            && !leftover("topbar.txt", &["topbar"])
    );
}

/// Our own file is copied to Program Files and runs as administrator from there, but the folder it was opened from is the
/// user's: it is held from the start, and where that fails there is no copy. None: we are the copy in Program Files, which
/// is safe there, and holding it would stop the next update.
pub(crate) fn hold_self() -> &'static Option<Result<PathBuf, String>> {
    static HELD: std::sync::OnceLock<Option<Result<PathBuf, String>>> = std::sync::OnceLock::new();
    HELD.get_or_init(|| {
        // Windows gives the path in the letters it was typed in
        let low = |p: PathBuf| PathBuf::from(p.as_os_str().to_ascii_lowercase());
        if env::current_exe().is_ok_and(|e| low(e).starts_with(low(program_files()))) {
            return None;
        }
        Some(winrust_common::updater::hold_running().map(|(file, path)| {
            std::mem::forget(file); // until we end
            path
        }))
    })
}

fn register() -> Result<(), String> {
    fs::create_dir_all(home()).map_err(|e| e.to_string())?;
    match hold_self() {
        Some(me) => put(me.as_ref().map_err(Clone::clone)?, &self_exe())?,
        None => {
            let me = env::current_exe().map_err(|e| e.to_string())?;
            if !me.canonicalize().ok().zip(self_exe().canonicalize().ok()).is_some_and(|(a, b)| a == b) {
                put(&me, &self_exe())?;
            }
        }
    }
    let exe = self_exe().display().to_string();
    let ver = winrust_common::updater::fork_version();
    let _ = fs::write(home().join("version.txt"), ver);
    let uninstall = format!("\"{exe}\" rollback --yes");
    let vals = [
        ("DisplayName", "REG_SZ", "WinRust (Carabalone Fork)"),
        ("DisplayVersion", "REG_SZ", ver),
        ("Publisher", "REG_SZ", "Lemxy / Pedro Carabalone (modified fork)"),
        ("DisplayIcon", "REG_SZ", &exe),
        ("UninstallString", "REG_SZ", &uninstall),
        ("NoModify", "REG_DWORD", "1"),
        ("NoRepair", "REG_DWORD", "1"),
    ];
    for (name, kind, data) in vals {
        soft(
            t!("нет записи в «Установленных приложениях»", "no entry in Installed apps", ja: "インストール済みアプリに登録されませんでした", pt: "sem entrada em Aplicativos instalados", zh: "未添加到“已安装的应用”", es: "no hay entrada en Aplicaciones instaladas", de: "kein Eintrag unter „Installierte Apps“", fr: "aucune entrée dans les applications installées", tr: "Yüklü uygulamalar listesinde kayıt yok", tw: "「已安裝的應用程式」中沒有項目"),
            run("reg", &["add", ARP, "/v", name, "/t", kind, "/d", data, "/f"]),
        );
    }
    Ok(())
}
