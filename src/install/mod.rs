//! Install logic, shared by the window and the command line so both do exactly the same thing:
//! process/registry helpers, the embedded payload, and one file per plugin with its install/uninstall pair.
use crate::*;
mod explorer;
mod journal;
mod search;
mod session;
mod taskmgr;
mod tools;
mod topbar;
mod trial;
pub(crate) use {explorer::*, journal::*, search::*, session::*, taskmgr::*, tools::*, topbar::*, trial::*};

pub(crate) fn out(prog: &str, args: &[&str]) -> Result<String, String> {
    // reg.exe: HKCU means the signed-in user's, not the elevated account's (see session.rs)
    let owned: Vec<String> =
        if prog == "reg" { i18n::reg::user_args(args) } else { args.iter().map(|a| a.to_string()).collect() };
    let exe = if Path::new(prog).is_absolute() { PathBuf::from(prog) } else { i18n::proc::system_exe(prog) };
    let start = || {
        let mut c = Command::new(&exe);
        if prog == "powershell" {
            // only Windows' own modules: the user's folder of them comes first otherwise, and this runs as administrator
            c.env("PSModulePath", exe.with_file_name("Modules"));
        }
        c.args(&owned).creation_flags(0x0800_0000).output()
    };
    let mut r = start();
    // an exe unpacked a moment ago may still be in the antivirus's hands
    for _ in 0..50 {
        if !matches!(&r, Err(e) if e.raw_os_error() == Some(32)) {
            break;
        }
        thread::sleep(std::time::Duration::from_millis(200));
        r = start();
    }
    let o = r.map_err(|e| format!("{prog}: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    } else {
        Err(format!(
            "{prog} {}: {}{}",
            owned.join(" "),
            String::from_utf8_lossy(&o.stdout).trim(),
            String::from_utf8_lossy(&o.stderr).trim()
        ))
    }
}

pub(crate) fn run(prog: &str, args: &[&str]) -> Result<(), String> {
    out(prog, args).map(|_| ())
}

// Non-fatal failures of one install: shown as a count in the status line, spelled out in install.log.
pub(crate) static WARN: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(crate) fn soft(what: &str, r: Result<(), String>) {
    if let Err(e) = r {
        WARN.lock().unwrap().push(format!("{what}: {e}"));
    }
}

pub(crate) fn program_data() -> PathBuf {
    PathBuf::from(env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into()))
}

/// Start Menu shortcut: search and the bar's Start panel list Start Menu shortcuts only.
pub(crate) fn start_lnk(name: &str) -> PathBuf {
    program_data().join(format!(r"Microsoft\Windows\Start Menu\Programs\{name}.lnk"))
}

pub(crate) fn shortcut(lnk: &Path, target: &Path, args: &str) -> Result<(), String> {
    run(
        "powershell",
        &[
            "-NoProfile",
            "-Command",
            &format!(
                "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}'); $s.TargetPath='{}'; $s.Arguments='{args}'; $s.Save()",
                lnk.display(),
                target.display()
            ),
        ],
    )
}

pub(crate) fn log(s: &str) {
    let path = winrust_common::machine::install_log();
    let _ = path.parent().map(fs::create_dir_all);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let _ = writeln!(f, "[{t}] {s}"); // shortcut: unix seconds, no date formatting; upgrade if the log gets read by humans a lot
    }
}

/// A line about something that went wrong; the Modules page of rust-settings shows these.
fn log_bad(s: &str) {
    log(&format!("{}{s}", modules::LOG_BAD));
}

/// Only one installer changes modules at a time: two would undo each other's work.
fn alone() -> Result<modules::Alone, String> {
    modules::Alone::take().ok_or_else(|| {
        let e = t!("другой установщик WinRust уже работает; дождитесь его", "another WinRust installer is at work; wait for it to finish", pt: "outro instalador do WinRust já está trabalhando; espere ele terminar", es: "otro instalador de WinRust ya está trabajando; espera a que termine");
        log_bad(e);
        e.to_string()
    })
}

/// Copies over an exe that was just killed (see `copy_over`).
pub(crate) fn put(src: &Path, dst: &Path) -> Result<(), String> {
    winrust_common::proc::copy_over(src, dst).map_err(|e| format!("{}: {e}", dst.display()))
}

pub(crate) fn reg_dword(key: &str, name: &str) -> Option<u32> {
    i18n::reg::dword(&out("reg", &["query", key, "/v", name]).ok()?)
}

/// A REG_SZ (or any string-like) value as text.
pub(crate) fn reg_str(key: &str, name: &str) -> Option<String> {
    i18n::reg::value(&out("reg", &["query", key, "/v", name]).ok()?).map(|(_, d)| d.to_string())
}

include!(concat!(env!("OUT_DIR"), "/payload.rs")); // PAYLOAD: the exes listed in payload.txt, embedded by build.rs

/// Update without rebuilding the launcher: in the cargo layout an exe in the project's `payload\` wins over the embedded copy.
/// Nowhere else: a downloaded installer lies in a folder where any program of the user may put a `payload\`.
pub(crate) fn disk_payload() -> Option<PathBuf> {
    let exe = env::current_exe().ok()?;
    payload_of(exe.parent()?).filter(|p| p.is_dir())
}

fn payload_of(dir: &Path) -> Option<PathBuf> {
    dir.ends_with(r"target\release").then(|| dir.join(r"..\..\payload"))
}

#[test]
fn only_the_build_folder_brings_its_own_programs() {
    assert!(payload_of(Path::new(r"C:\src\target\release")).is_some());
    for d in [r"C:\Users\u\AppData\Local\WinRust\updates", r"C:\Program Files\WinRust", r"C:\Users\u\Downloads"] {
        assert_eq!(payload_of(Path::new(d)), None);
    }
}

/// Unpacks the `need`ed bundled plugins, runs `f` on them, deletes them. The folder is under Program Files (admin-only writable),
/// not %TEMP%: a user-level process must not be able to swap an exe that is about to be installed as a SYSTEM task.
pub(crate) fn with_payload<T>(need: &[&str], f: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
    let d = program_files().join(format!("plugin-launcher-tmp-{}", std::process::id()));
    fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
    let disk = disk_payload();
    let unpack = |n: &&str| -> Result<(), String> {
        let bytes = PAYLOAD.iter().find(|(m, _)| m == n).ok_or(tf!("нет {n} в сборке", "{n} is missing from the build", ja: "{n} がビルドに含まれていません", pt: "{n} não está na compilação", zh: "构建中缺少 {n}", es: "falta {n} en la compilación", de: "{n} fehlt im Build", fr: "{n} est absent de la compilation", tr: "Derlemede {n} eksik", tw: "組建中缺少 {n}"))?.1;
        match disk.as_ref().map(|p| p.join(n)).filter(|p| p.is_file()) {
            Some(src) => {
                log(&tf!("{n}: из {}", "{n}: from {}", ja: "{n}: {} から", pt: "{n}: de {}", zh: "{n}：来自 {}", es: "{n}: desde {}", de: "{n}: aus {}", fr: "{n} : depuis {}", tr: "{n}: buradan {}", tw: "{n}：來自 {}", src.display()));
                fs::copy(src, d.join(n)).map(|_| ())
            }
            None => fs::write(d.join(n), bytes),
        }
        .map_err(|e| tf!("распаковка {n}: {e}", "unpacking {n}: {e}", ja: "{n} を展開中: {e}", pt: "descompactando {n}: {e}", zh: "正在解压 {n}：{e}", es: "desempaquetando {n}: {e}", de: "{n} wird entpackt: {e}", fr: "décompression de {n} : {e}", tr: "çıkarılıyor {n}: {e}", tw: "正在解壓縮 {n}：{e}"))
    };
    let r = need.iter().try_for_each(unpack).and_then(|_| f(&d));
    let _ = fs::remove_dir_all(&d);
    r
}

pub(crate) fn program_files() -> PathBuf {
    PathBuf::from(env::var("ProgramFiles").unwrap_or(r"C:\Program Files".into()))
}

/// A restore point made now, or one from the last 24 h (Windows makes at most one per day and only warns when it skips).
/// Checked in the list of points: Checkpoint-Computer alone does not prove there is one to go back to.
pub(crate) fn checkpoint() -> Result<(), String> {
    const PS: &str = "$ErrorActionPreference='Stop'; Checkpoint-Computer -Description 'WinRust' -RestorePointType MODIFY_SETTINGS -WarningAction SilentlyContinue; \
        $t=(Get-Date).AddHours(-24); \
        if(-not @(Get-ComputerRestorePoint | Where-Object { $_.ConvertToDateTime($_.CreationTime) -gt $t })){ throw 'no restore point from the last 24 hours' }";
    static DONE: AtomicBool = AtomicBool::new(false); // one for the whole run, not one per component
    if DONE.load(Relaxed) {
        return Ok(());
    }
    // a stuck System Restore must not hold the installer for ever (#331); powershell is left to finish on its own
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(run("powershell", &["-NoProfile", "-NonInteractive", "-Command", PS])));
    rx.recv_timeout(std::time::Duration::from_secs(120))
        .unwrap_or_else(|_| Err("Checkpoint-Computer: > 120 s".into()))?;
    DONE.store(true, Relaxed);
    Ok(())
}

// Shared by the window and the command line, so both do exactly the same thing.
pub(crate) fn install_plugin(i: usize) -> Result<String, String> {
    let _alone = alone()?;
    let p = &PLUGINS[i];
    let (inst, uninst) = p.actions.ok_or(t!("установка недоступна", "installation is not available", ja: "インストールは利用できません", pt: "a instalação não está disponível", zh: "安装不可用", es: "la instalación no está disponible", de: "Installation nicht verfügbar", fr: "l’installation n’est pas disponible", tr: "yükleme maalesef mevcut değil", tw: "安裝功能無法使用"))?;
    init().inspect_err(|e| log_bad(&tf!("{}: ОШИБКА {e}", "{}: ERROR {e}", ja: "{}: エラー {e}", pt: "{}: ERRO {e}", zh: "{}：错误 {e}", de: "{}: FEHLER {e}", fr: "{} : ERREUR {e}", tr: "{}: HATA {e}", tw: "{}：錯誤 {e}", p.name)))?; // before anything is written: no user, no install
    let was = (p.installed)(); // already installed = an update: a failure must not remove the working copy
    WARN.lock().unwrap().clear();
    if let Err(e) = checkpoint() {
        if needs_restore_point(p.name, was) {
            let why = tf!("точка восстановления не создана, ничего не изменено. Включите защиту системы (sysdm.cpl) и повторите: {e}", "no restore point, so nothing was changed. Turn on System Protection (sysdm.cpl) and try again: {e}", pt: "sem ponto de restauração, então nada foi alterado. Ative a Proteção do Sistema (sysdm.cpl) e tente de novo: {e}");
            log_bad(&format!("{}: {why}", p.name));
            return Err(why);
        }
        soft(
            t!("точка восстановления не создана", "restore point was not created", pt: "o ponto de restauração não foi criado"),
            Err(e),
        );
    }
    if let Err(e) = inst() {
        log_bad(
            &tf!("{}: ОШИБКА {e}", "{}: ERROR {e}", ja: "{}: エラー {e}", pt: "{}: ERRO {e}", zh: "{}：错误 {e}", de: "{}: FEHLER {e}", fr: "{} : ERREUR {e}", tr: "{}: HATA {e}", tw: "{}：錯誤 {e}", p.name),
        );
        if was {
            return Err(e);
        }
        let rollback = match uninst() {
            Ok(()) => t!("автоматический откат завершён", "automatic rollback completed", ja: "自動ロールバックが完了しました", pt: "reversão automática concluída", zh: "自动回滚已完成", es: "reversión automática completada", de: "automatisches Zurücksetzen abgeschlossen", fr: "la restauration automatique est terminée", tr: "otomatik geri yüklersin diye halletik", tw: "自動復原已完成").to_string(),
            Err(u) => tf!("ошибка автоматического отката: {u}", "automatic rollback failed: {u}", ja: "自動ロールバックに失敗しました: {u}", pt: "a reversão automática falhou: {u}", zh: "自动回滚失败：{u}", es: "falló la reversión automática: {u}", de: "automatisches Zurücksetzen fehlgeschlagen: {u}", fr: "échec de la restauration automatique : {u}", tr: "otomatik yüklersin diye yapacaktık hata aldık: {u}", tw: "自動復原失敗：{u}"),
        };
        log_bad(&format!("{}: {rollback}", p.name));
        return Err(format!("{e} ({rollback})"));
    }
    soft("version", modules::set_version(p.name, Some(i18n::updater::fork_version())));
    registration_sync();
    let w = WARN.lock().unwrap().clone();
    log(&format!(
        "{}: {}",
        p.name,
        if was {
            t!("обновлён", "updated", ja: "更新済み", pt: "atualizado", zh: "已更新", es: "actualizado", de: "aktualisiert", fr: "mis à jour", tr: "güncellendi", tw: "已更新")
        } else {
            t!("установлен", "installed", ja: "インストール済み", pt: "instalado", zh: "已安装", es: "instalado", de: "installiert", fr: "installé", tr: "yüklendi", tw: "已安裝")
        },
    ));
    w.iter().for_each(|w| log_bad(&format!("{}: {w}", p.name)));
    let note = if w.is_empty() {
        String::new()
    } else {
        tf!(" Предупреждений: {} (см. %ProgramFiles%\\winrust-data\\install.log).", " Warnings: {} (see %ProgramFiles%\\winrust-data\\install.log).", ja: " 警告: {} 件 (%ProgramFiles%\\winrust-data\\install.log を参照)。", pt: " Avisos: {} (veja %ProgramFiles%\\winrust-data\\install.log).", zh: " 警告：{}（见 %ProgramFiles%\\winrust-data\\install.log）。", es: " Advertencias: {} (consulta %ProgramFiles%\\winrust-data\\install.log).", de: " Warnungen: {} (siehe %ProgramFiles%\\winrust-data\\install.log).", fr: " Avertissements : {} (voir %ProgramFiles%\\winrust-data\\install.log).", tr: " Uyarılar: {} (bkz. %ProgramFiles%\\winrust-data\\install.log).", tw: " 警告：{}（請參閱 %ProgramFiles%\\winrust-data\\install.log）。", w.len())
    };
    Ok(format!(
        "{} {}.{note}",
        p.name,
        if was {
            t!("обновлён", "updated", ja: "更新済み", pt: "atualizado", zh: "已更新", es: "actualizado", de: "aktualisiert", fr: "mis à jour", tr: "güncellendi", tw: "已更新")
        } else {
            t!("установлен", "installed", ja: "インストール済み", pt: "instalado", zh: "已安装", es: "instalado", de: "installiert", fr: "installé", tr: "yüklendi", tw: "已安裝")
        }
    ))
}

pub(crate) fn uninstall_plugin(i: usize) -> Result<String, String> {
    let _alone = alone()?;
    let p = &PLUGINS[i];
    let (_, uninst) = p.actions.ok_or(t!("удаление недоступно", "uninstall is not available", ja: "アンインストールは利用できません", pt: "a desinstalação não está disponível", zh: "卸载不可用", es: "la desinstalación no está disponible", de: "Deinstallation nicht verfügbar", fr: "la désinstallation n’est pas disponible", tr: "gerikaldırma'n mümkün değil", tw: "解除安裝功能無法使用"))?;
    WARN.lock().unwrap().clear();
    init_soft();
    uninst().inspect_err(|e| log_bad(&tf!("{}: ОШИБКА удаления {e}", "{}: uninstall ERROR {e}", ja: "{}: アンインストール エラー {e}", pt: "{}: ERRO ao desinstalar {e}", zh: "{}：卸载错误 {e}", es: "{}: ERROR al desinstalar {e}", de: "{}: FEHLER bei der Deinstallation {e}", fr: "{} : ERREUR de désinstallation {e}", tr: "{}: kaldırma HATASI {e}", tw: "{}：解除安裝錯誤 {e}", p.name)))?;
    registration_sync();
    let w = WARN.lock().unwrap().clone();
    log(&format!(
        "{}: {}",
        p.name,
        t!("удалён", "removed", ja: "削除済み", pt: "removido", zh: "已移除", es: "quitado", de: "entfernt", fr: "supprimé", tr: "kaldırıldı", tw: "已移除"),
    ));
    w.iter().for_each(|w| log_bad(&format!("{}: {w}", p.name)));
    let note = if w.is_empty() {
        String::new()
    } else {
        tf!(" Предупреждений: {} (см. %ProgramFiles%\\winrust-data\\install.log).", " Warnings: {} (see %ProgramFiles%\\winrust-data\\install.log).", ja: " 警告: {} 件 (%ProgramFiles%\\winrust-data\\install.log を参照)。", pt: " Avisos: {} (veja %ProgramFiles%\\winrust-data\\install.log).", zh: " 警告：{}（见 %ProgramFiles%\\winrust-data\\install.log）。", es: " Advertencias: {} (consulta %ProgramFiles%\\winrust-data\\install.log).", de: " Warnungen: {} (siehe %ProgramFiles%\\winrust-data\\install.log).", fr: " Avertissements : {} (voir %ProgramFiles%\\winrust-data\\install.log).", tr: " Uyarılar: {} (bkz. %ProgramFiles%\\winrust-data\\install.log).", tw: " 警告：{}（請參閱 %ProgramFiles%\\winrust-data\\install.log）。", w.len())
    };
    Ok(
        tf!("{} удалён.{note}", "{} removed.{note}", ja: "{} を削除しました。{note}", pt: "{} removido.{note}", zh: "{} 已移除。{note}", es: "{} quitado.{note}", de: "{} entfernt.{note}", fr: "{} supprimé.{note}", tr: "{} kaldırıldı.{note}", tw: "{} 已移除。{note}", p.name),
    )
}

pub(crate) fn rollback() -> Result<String, String> {
    let _alone = alone()?;
    WARN.lock().unwrap().clear();
    init_soft();
    // reverse install order: rust-explorer (which switched Explorer off) goes before topbar, else the session is left with no panel and no shell
    let errs: Vec<String> = PLUGINS
        .iter()
        .rev()
        .filter(|p| (p.installed)())
        .filter_map(|p| p.actions.and_then(|a| a.1().err().map(|e| format!("{}: {e}", p.name))))
        .collect();
    registration_sync(); // nothing left: the installer copy goes too
    let warnings = WARN.lock().unwrap().join(" | ");
    let note = if warnings.is_empty() {
        ""
    } else {
        log_bad(&format!("rollback: {warnings}"));
        t!(" Есть предупреждения (см. %ProgramFiles%\\winrust-data\\install.log).", " See warnings in %ProgramFiles%\\winrust-data\\install.log.", ja: " 警告は %ProgramFiles%\\winrust-data\\install.log を参照してください。", pt: " Veja os avisos em %ProgramFiles%\\winrust-data\\install.log.", zh: " 警告请见 %ProgramFiles%\\winrust-data\\install.log。", es: " Consulta las advertencias en %ProgramFiles%\\winrust-data\\install.log.", de: " Warnungen siehe %ProgramFiles%\\winrust-data\\install.log.", fr: " Voir les avertissements dans %ProgramFiles%\\winrust-data\\install.log.", tr: " %ProgramFiles%\\winrust-data\\install.log dosyasındaki uyarıları inceleyin.", tw: " 請參閱 %ProgramFiles%\\winrust-data\\install.log 中的警告。")
    };
    if errs.is_empty() {
        Ok(
            tf!("Все плагины удалены.{note}", "All plugins removed.{note}", ja: "すべてのプラグインを削除しました。{note}", pt: "Todos os plugins foram removidos.{note}", zh: "所有插件已移除。{note}", es: "Se quitaron todos los plugins.{note}", de: "Alle Plugins entfernt.{note}", fr: "Tous les composants ont été supprimés.{note}", tr: "Bütün pluginler yok edildi 💥.{note}", tw: "所有外掛程式已移除。{note}"),
        )
    } else {
        Err(format!("{}{note}", errs.join("; ")))
    }
}
