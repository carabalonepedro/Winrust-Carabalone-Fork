//! topbar: the bottom bar instead of the taskbar, plus reshell hotkeys and the PowerShell profile block.
use crate::*;

pub(crate) fn bar_dir() -> PathBuf {
    program_files().join("topbar")
}

pub(crate) const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

// topbar.cfg next to topbar.exe (the bar re-reads it every few seconds). Missing file = OneDrive shown.
pub(crate) fn cfg_path() -> PathBuf {
    bar_dir().join("topbar.cfg")
}

pub(crate) fn od_hidden() -> bool {
    fs::read_to_string(cfg_path()).is_ok_and(|c| c.contains("hide_onedrive=1"))
}

pub(crate) fn set_od_hidden(v: bool) -> Result<(), String> {
    fs::create_dir_all(bar_dir())
        .and_then(|_| fs::write(cfg_path(), format!("hide_onedrive={}\n", v as u8)))
        .map_err(|e| e.to_string())
}

// PowerShell profile block (profile.ps1 next to this file: zoxide, grep->rg, ll->eza, cat->bat) that lives exactly as long as topbar is installed.
// The profile is the signed-in user's (session.rs), also when UAC was answered with another administrator.
/// Our block in a profile, as a regular expression.
const BLOCK: &str = r"(?s)# >>> topbar >>>.*?# <<< topbar <<<\r?\n?";

fn ps_strip() -> String {
    format!(
        r"$p=$PROFILE; $t=[string]$(if(Test-Path $p){{Get-Content $p -Raw}}); $t=[regex]::Replace($t,'{BLOCK}','');"
    )
}
pub(crate) const PS_BLOCK: &str = include_str!("profile.ps1");

pub(crate) fn profile_install() -> Result<(), String> {
    profile_run(&format!(
        "{}$b=@'\n{PS_BLOCK}'@; New-Item -Force -ItemType Directory (Split-Path $p) | Out-Null; Set-Content $p ($t.TrimEnd() + [Environment]::NewLine + $b) -Encoding utf8",
        ps_strip()
    ))
}

pub(crate) fn profile_uninstall() -> Result<(), String> {
    // delete the file if nothing but our block was in it
    profile_run(&format!(
        "{} if($t.Trim()){{Set-Content $p $t -Encoding utf8}}elseif(Test-Path $p){{Remove-Item $p}}",
        ps_strip()
    ))?;
    // older versions wrote the block for PowerShell 7 too
    profile_run(&format!(
        r"$p=Join-Path (Split-Path (Split-Path $PROFILE)) 'PowerShell\Microsoft.PowerShell_profile.ps1'; if(Test-Path $p){{ $t=[IO.File]::ReadAllText($p); $n=[regex]::Replace($t,'{BLOCK}',''); if($n -ne $t){{ if($n.Trim()){{[IO.File]::WriteAllText($p,$n)}}else{{Remove-Item $p}} }} }}"
    ))
}

/// As the desktop user, never as administrator: the profile is in the user's folder, where a link could lead the write into
/// Windows' own. The script is read from the bar's folder, which only an administrator can change.
fn profile_run(script: &str) -> Result<(), String> {
    let file = bar_dir().join("profile-setup.ps1");
    fs::create_dir_all(bar_dir())
        .and_then(|_| fs::write(&file, format!("$ErrorActionPreference='Stop'\n{script}\n")))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let r = winrust_common::launch::user_wait(
        &i18n::proc::system_exe("powershell"),
        &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", &file.to_string_lossy()],
        60_000,
    );
    let _ = fs::remove_file(&file);
    r
}

pub(crate) fn bar_install() -> Result<(), String> {
    with_payload(&["topbar.exe", "rs-du.exe", "reshell.exe", "wiztree.exe"], |d| {
        let dst = bar_dir().join("topbar.exe");
        // Pause rs-shell while replacing topbar so its watchdog never panics and launches explorer.exe mid-update.
        let had_rs_shell = !winrust_common::proc::pids("rs-shell.exe").is_empty();
        if had_rs_shell {
            let _ = run("taskkill", &["/f", "/im", "rs-shell.exe"]);
        }
        let _ = run("taskkill", &["/f", "/im", "topbar.exe"]);
        fs::create_dir_all(bar_dir()).map_err(|e| e.to_string())?;
        put(&d.join("topbar.exe"), &dst)?;
        fs::create_dir_all(tm_dir()).map_err(|e| e.to_string())?;
        put(&d.join("rs-du.exe"), &tm_dir().join("rs-du.exe"))?; // topbar menu "Чистильщик диска"
        let disk = bar_dir().join("winrust-disk.exe");
        soft(&disk.display().to_string(), put(&d.join("wiztree.exe"), &disk));
        let rsh = bar_dir().join("reshell.exe"); // Win+1/2/3 desktop hotkeys, no args = hotkeys
        let _ = run("taskkill", &["/f", "/im", "reshell.exe"]);
        put(&d.join("reshell.exe"), &rsh)?;
        if logon_task("reshell", &rsh, 15) {
            let _ = run("reg", &["delete", RUN_KEY, "/v", "reshell", "/f"]);
        } else {
            run(
                "reg",
                &["add", RUN_KEY, "/v", "reshell", "/t", "REG_SZ", "/d", &format!("\"{}\"", rsh.display()), "/f"],
            )?; // fallback
        }
        let _ = winrust_common::launch::program(&rsh.to_string_lossy());
        winrust_common::style::adopt_own_look(
            t!("До нового вида", "Before the new look", pt: "Antes do novo visual", es: "Antes del nuevo aspecto"),
        ); // once per PC
        if !rx_dir().join("rust-explorer.exe").is_file() {
            bar_restore(&dst)?; // clean state in case a killed instance left the taskbar hidden
        }
        // The bar runs elevated (a task with the highest run level starts it at logon without a UAC prompt): that lets it close
        // elevated windows and click elevated apps' tray icons. It starts everything else through explorer, i.e. unelevated.
        // Fallback when the task cannot be made: the plain Run key and a normal-rights bar.
        let task = format!(
            "{} Register-ScheduledTask -TaskName topbar -Force -Action (New-ScheduledTaskAction -Execute '{}') -Trigger (New-ScheduledTaskTrigger -AtLogOn -User $u) -Principal (New-ScheduledTaskPrincipal -UserId $u -LogonType Interactive -RunLevel Highest) -Settings (New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -Priority 1) | Out-Null",
            task_user(),
            dst.display()
        );
        if run("powershell", &["-NoProfile", "-Command", &task]).is_ok()
            && run("schtasks", &["/run", "/tn", "topbar"]).is_ok()
        {
            let _ = run("reg", &["delete", RUN_KEY, "/v", "topbar", "/f"]);
        } else {
            WARN.lock().unwrap().push(t!("задача topbar не создана: запуск через Run, без прав администратора", "topbar task was not created: it starts via Run, without administrator rights", ja: "topbar タスクを作成できませんでした: 管理者権限なしで Run 経由で起動します", pt: "a tarefa topbar não foi criada: ela inicia pelo Run, sem direitos de administrador", zh: "topbar 计划任务未创建：它将通过 Run 启动，没有管理员权限", es: "no se creó la tarea topbar: se inicia mediante Run, sin permisos de administrador", de: "Aufgabe topbar wurde nicht erstellt: Sie startet über Run, ohne Administratorrechte", fr: "la tâche topbar n’a pas été créée : elle démarre via Run, sans droits d’administrateur", tr: "topbar görevi oluşturulamadı: yönetici izni olmadan Çalıştır üzerinden başlayacak", tw: "未建立 topbar 排程工作：它將透過 Run 機碼啟動，且不具系統管理員權限").into());
            run(
                "reg",
                &["add", RUN_KEY, "/v", "topbar", "/t", "REG_SZ", "/d", &format!("\"{}\"", dst.display()), "/f"],
            )?;
            let _ = winrust_common::launch::program(&dst.to_string_lossy()); // normal user token, like rs-launcher
        }
        soft(
            t!("профиль PowerShell не записан", "PowerShell profile was not written", ja: "PowerShell プロファイルを書き込めませんでした", pt: "o perfil do PowerShell não foi gravado", zh: "PowerShell 配置文件未写入", es: "no se escribió el perfil de PowerShell", de: "Das PowerShell-Profil wurde nicht geschrieben", fr: "le profil PowerShell n’a pas été écrit", tr: "PowerShell profili yazılamadı", tw: "未寫入 PowerShell 設定檔"),
            profile_install(),
        ); // a shell nicety, must not fail the bar install
        if had_rs_shell {
            let sh = rx_dir().join("rs-shell.exe");
            if sh.is_file() && run("schtasks", &["/run", "/tn", "rs-overlay"]).is_err() {
                let _ = winrust_common::launch::executable_args(&sh, &["--overlay"]);
            }
        }
        Ok(())
    })
}

/// A failed update may have ended what the desktop is made of, and nothing would start it before the next sign-in: whatever
/// is still there and does not run is started again.
pub(crate) fn wake(name: &str) {
    if !matches!(name, "topbar" | "rust-explorer" | "rust-search") {
        return;
    }
    if name == "rust-search" {
        // the servers, one a drive: their tasks start at boot only
        let _ = run("powershell", &["-NoProfile", "-Command", "Get-ScheduledTask 'rs-search*' | Start-ScheduledTask"]);
    }
    let all = [
        (bar_dir().join("topbar.exe"), "topbar", ""),
        (bar_dir().join("reshell.exe"), "reshell", ""),
        (prog_dir().join("rs-launcher.exe"), "rs-launcher", ""),
        (rx_dir().join("rs-shell.exe"), "rs-overlay", "--overlay"), // last: it wants the bar on the screen
    ];
    for (exe, task, args) in all {
        if !exe.is_file() || i18n::proc::runs(&exe) || run("schtasks", &["/run", "/tn", task]).is_ok() {
            continue;
        }
        if args.is_empty() {
            let _ = winrust_common::launch::program(&exe.to_string_lossy());
        } else {
            let _ = winrust_common::launch::executable_args(&exe, &[args]);
        }
    }
}

/// Windows' accent colour from before the bar, put back by the bar's own exe (already ended as a bar). As the desktop user:
/// the colours and the file that keeps them are theirs, whoever answered the administrator prompt. An older bar does not know
/// the switch and would start as a bar, so only an exe that has the file's name in it is asked.
pub(crate) fn accent_restore(bar: &std::path::Path) {
    let name = b"topbar-windows-accent.txt";
    if !fs::read(bar).is_ok_and(|b| b.windows(name.len()).any(|w| w == name)) {
        return;
    }
    as_user(bar, "--accent-restore");
}

/// The taskbar of Windows as it was before the bar. What it was is noted in the user's own folder: with another account's
/// administrator rights only the user finds it.
pub(crate) fn bar_restore(bar: &std::path::Path) -> Result<(), String> {
    if init().is_ok_and(|s| s.other) && as_user(bar, "--restore") {
        return Ok(());
    }
    run(&bar.to_string_lossy(), &["--restore"])
}

/// Runs the bar's exe (already ended as a bar) as the desktop user and waits a few seconds for it: the exe is about to be
/// deleted.
fn as_user(bar: &std::path::Path, arg: &str) -> bool {
    if !winrust_common::launch::executable_args(bar, &[arg]) {
        return false;
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    for _ in 0..20 {
        if !i18n::proc::runs(bar) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    true
}

pub(crate) fn bar_uninstall() -> Result<(), String> {
    let _ = run("reg", &["delete", RUN_KEY, "/v", "topbar", "/f"]);
    let _ = run("schtasks", &["/delete", "/tn", "topbar", "/f"]);
    let _ = run("reg", &["delete", RUN_KEY, "/v", "reshell", "/f"]);
    let _ = run("schtasks", &["/delete", "/tn", "reshell", "/f"]);
    let _ = run("taskkill", &["/f", "/im", "reshell.exe"]);
    let _ = run("taskkill", &["/f", "/im", "topbar.exe"]);
    winrust_common::calm::wake_all();
    soft("PowerShell", profile_uninstall());
    let bar = bar_dir().join("topbar.exe");
    accent_restore(&bar);
    // a killed bar cannot restore the taskbar itself; one that never got here hid nothing
    let r = if bar.is_file() { bar_restore(&bar) } else { Ok(()) };
    if !rx_dir().join("rust-explorer.exe").is_file() {
        winrust_common::settings::ensure_explorer_shell(); // with rust-explorer still there, rs-shell keeps the session
    }
    drop_dir(&bar_dir());
    cleaner_release(tm_dir().join("rtaskmgr-win32.exe").is_file());
    r
}
