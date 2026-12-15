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

pub(crate) fn current() -> &'static str {
    concat!("v", env!("CARGO_PKG_VERSION"), "-fork")
}

/// After install / uninstall: the installer copy and its entry exist exactly while at least one plugin is installed.
pub(crate) fn registration_sync() {
    let _ = run("schtasks", &["/delete", "/tn", TASK, "/f"]);
    // the task may be gone already (that is a failure too): only one that is still there is worth a warning
    if run("schtasks", &["/query", "/tn", TASK]).is_ok() {
        WARN.lock().unwrap().push(t!("официальная задача WinRust-update не удалена", "the official WinRust-update task could not be removed", pt: "a tarefa oficial WinRust-update não pôde ser removida").into());
    }
    if PLUGINS.iter().any(|p| (p.installed)()) {
        soft(t!("установщик не зарегистрирован", "the installer was not registered", pt: "o instalador não foi registrado"), register());
    } else {
        let _ = run("reg", &["delete", ARP, "/f"]);
        let _ = fs::remove_dir_all(home()); // fails harmlessly if this very copy is running
    }
}

fn register() -> Result<(), String> {
    let me = env::current_exe().map_err(|e| e.to_string())?;
    fs::create_dir_all(home()).map_err(|e| e.to_string())?;
    let same = me.canonicalize().ok().zip(self_exe().canonicalize().ok()).is_some_and(|(a, b)| a == b);
    if !same {
        put(&me, &self_exe())?;
    }
    let exe = self_exe().display().to_string();
    let uninstall = format!("\"{exe}\" rollback --yes");
    let vals = [("DisplayName", "REG_SZ", "WinRust (local fork)"), ("DisplayVersion", "REG_SZ", env!("CARGO_PKG_VERSION")), ("Publisher", "REG_SZ", "Lemxy (modified local build)"), ("DisplayIcon", "REG_SZ", &exe), ("UninstallString", "REG_SZ", &uninstall), ("NoModify", "REG_DWORD", "1"), ("NoRepair", "REG_DWORD", "1")];
    for (name, kind, data) in vals {
        soft(t!("нет записи в «Установленных приложениях»", "no entry in Installed apps", ja: "インストール済みアプリに登録されませんでした", pt: "sem entrada em Aplicativos instalados", zh: "未添加到“已安装的应用”", es: "no hay entrada en Aplicaciones instaladas", de: "kein Eintrag unter „Installierte Apps“", fr: "aucune entrée dans les applications installées", tr: "Yüklü uygulamalar listesinde kayıt yok", tw: "「已安裝的應用程式」中沒有項目"), run("reg", &["add", ARP, "/v", name, "/t", kind, "/d", data, "/f"]));
    }
    Ok(())
}
