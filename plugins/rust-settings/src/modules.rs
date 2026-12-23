//! The Modules page: what the installer can put in, what is in, from which version, and a switch for each.
//! Nothing is changed from here: the installer kept in Program Files does it, as administrator (Windows asks), with the same
//! command line as by hand. When that installer is gone, the latest release is downloaded first (SHA-256 checked, updater.rs).
use crate::{Cmd, MAIN, Row, barra, note, ping, sys::wide, winrust_version};
use std::{
    io::{Read, Seek, SeekFrom},
    sync::atomic::Ordering::Relaxed,
};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};
use winrust_common::{
    machine,
    modules::{LIST, LOG_BAD, Module, find, installer_at_work, label, linked, what},
    reg,
    updater::{self, CheckResult},
};

const KEY: &str = r"HKCU\Software\WinRust";
const UNSEEN: &str = "InstallLogSeen";

pub struct Entry {
    pub name: &'static str,
    pub label: &'static str,
    pub hint: String,
    pub on: bool,
}

/// How an installed module stands against the installer in Program Files and the release found on GitHub.
#[derive(Debug, PartialEq)]
enum Age {
    /// As new as the installer. `true`: and GitHub has nothing newer.
    Current(bool),
    /// GitHub has this version.
    Newer(String),
    /// Another version than the installer's, or the module's version was never noted.
    Behind,
}

fn age(version: Option<&str>, installer: Option<&str>, news: &barra::News) -> Age {
    match news {
        // the installer may be another build of that very release
        barra::News::Newer(tag) if version == Some(tag) => Age::Current(true),
        barra::News::Newer(tag) => Age::Newer(tag.clone()),
        _ if version.is_none() || installer.is_some_and(|i| Some(i) != version) => Age::Behind,
        n => Age::Current(matches!(n, barra::News::Latest)),
    }
}

fn hint(version: Option<&str>, age: &Age) -> String {
    match (age, version) {
        (Age::Newer(tag), Some(v)) => {
            tf!("Есть обновление: {} → {}", "Update available: {} → {}", pt: "Atualização disponível: {} → {}", es: "Actualización disponible: {} → {}", v, tag)
        }
        (Age::Newer(tag), None) => {
            tf!("Есть обновление: {}", "Update available: {}", pt: "Atualização disponível: {}", es: "Actualización disponible: {}", tag)
        }
        (_, None) => t!("Версия не записана: обновите, чтобы она появилась", "Version not noted: update to have it here", pt: "Versão não registrada: atualize para ela aparecer", es: "Versión no registrada: actualiza para que aparezca").into(),
        (Age::Current(true), Some(v)) => {
            tf!("Последняя версия: {}", "Up to date: {}", pt: "Atualizado: {}", es: "Actualizado: {}", v)
        }
        (Age::Current(false), Some(v)) => tf!("Версия {}", "Version {}", pt: "Versão {}", es: "Versión {}", v),
        (Age::Behind, Some(v)) => {
            tf!("Версия {}, не та, что у установщика", "Version {}, not the installer's", pt: "Versão {}, diferente da do instalador", es: "Versión {}, distinta de la del instalador", v)
        }
    }
}

pub fn rows() -> Vec<Row> {
    let installer = updater::installed_exe().is_file().then(winrust_version);
    let news = barra::news();
    let mut behind = 0;
    let entries: Vec<(bool, Entry)> = LIST
        .iter()
        .map(|m| {
            let on = m.installed();
            let hint = if on {
                let v = m.version();
                let a = age(v.as_deref(), installer.as_deref(), &news);
                behind += usize::from(a == Age::Behind);
                hint(v.as_deref(), &a)
            } else {
                what(m.name).to_string()
            };
            (m.extra, Entry { name: m.name, label: label(m.name), hint, on })
        })
        .collect();
    let mut rows = vec![
        Row::Header(t!("Версия", "Version", ja: "バージョン", pt: "Versão", zh: "版本", es: "Versión", tr: "Versiyon", tw: "版本").into()),
        Row::Info(
            t!("Установщик на этом ПК", "Installer on this PC", pt: "Instalador neste PC", es: "Instalador en este PC").into(),
            installer.clone().unwrap_or_else(|| {
                t!("нет, будет скачан при необходимости", "none, downloaded when needed", pt: "nenhum, será baixado quando precisar", es: "ninguno, se descargará cuando haga falta").into()
            }),
        ),
    ];
    rows.extend(barra::update_rows());
    let working = !barra::busy() && installer_at_work();
    if working {
        rows.push(Row::Progress(
            t!("Установщик WinRust работает…", "The WinRust installer is at work…", pt: "O instalador do WinRust está trabalhando…", es: "El instalador de WinRust está trabajando…").into(),
            t!("Пожалуйста, подождите", "Please wait", pt: "Aguarde…", es: "Espera…").into(),
            None,
        ));
    } else if !barra::busy() && !unseen().is_empty() {
        rows.push(Row::Item(
            t!("Последняя установка: есть предупреждения", "Last installation: there are warnings", pt: "Última instalação: há avisos", es: "Última instalación: hay avisos").into(),
            t!("Показать", "Show", pt: "Mostrar", es: "Mostrar").into(),
            Cmd::ModulesLog,
        ));
    }
    if behind > 0 && installer.is_some() && !barra::busy() && !working {
        rows.push(Row::Item(
            t!("Обновить все модули", "Update all modules", pt: "Atualizar todos os módulos", es: "Actualizar todos los módulos").into(),
            tf!("нужно обновить: {}", "to update: {}", pt: "a atualizar: {}", es: "por actualizar: {}", behind),
            Cmd::ModulesUpdate,
        ));
    }
    let (extra, main): (Vec<_>, Vec<_>) = entries.into_iter().partition(|e| e.0);
    for (title, list) in [
        (
            t!("Модули", "Modules", ja: "モジュール", pt: "Módulos", zh: "模块", es: "Módulos", de: "Module", fr: "Modules", tr: "Modüller", tw: "模組", ko: "모듈"),
            main,
        ),
        (
            t!("Дополнительные", "Extras", ja: "追加", pt: "Extras", zh: "附加", es: "Extras", de: "Extras", fr: "Extras", tr: "Ekler", tw: "附加", ko: "추가"),
            extra,
        ),
    ] {
        rows.push(Row::Header(title.into()));
        rows.extend(list.into_iter().map(|(_, e)| Row::Module(e)));
    }
    rows
}

/// What a click on the switch of `name` touches: the module, and the one it drags along when that is not so already.
fn plan(name: &'static str, on: bool, installed: impl Fn(&str) -> bool) -> Vec<&'static str> {
    let mut v = vec![name];
    v.extend(linked(name, on).map(|(other, _)| other).filter(|o| installed(o) != on));
    v
}

/// Going off, the one it drags along is always named: what is left of a damaged install counts for the installer, not here.
fn args(names: &[&'static str], on: bool) -> String {
    let mut v = names.to_vec();
    if on {
        return format!("install {} --yes", v.join(" "));
    }
    v.extend(linked(names[0], on).map(|(other, _)| other).filter(|o| !names.contains(o)));
    format!("uninstall {}", v.join(" "))
}

fn question(names: &[&str], on: bool) -> String {
    let mut s = names.iter().map(|n| label(n)).collect::<Vec<_>>().join(" + ");
    if on {
        for m in names.iter().filter_map(|n| find(n)) {
            s.push_str(&format!("\n\n{}: {}", label(m.name), m.warn.get()));
        }
    } else {
        s.push_str("\n\n");
        s.push_str(t!("Модуль будет удалён, а то, что он изменил в Windows, вернётся.", "The module is uninstalled and what it changed in Windows is put back.", pt: "O módulo será desinstalado e o que ele mudou no Windows volta como era.", es: "El módulo se desinstala y lo que cambió en Windows vuelve a como estaba."));
        if names.contains(&"rust-settings") {
            s.push_str("\n\n");
            s.push_str(t!("Это окно закроется. Вернуть его можно только установщиком WinRust.", "This window closes. Only the WinRust installer can bring it back.", pt: "Esta janela vai fechar. Só o instalador do WinRust a traz de volta.", es: "Esta ventana se cerrará. Solo el instalador de WinRust la trae de vuelta."));
        } else {
            s.push(' ');
            s.push_str(t!("Включить его снова можно здесь же.", "You can turn it on again here.", pt: "Dá para ativar de novo aqui.", es: "Puedes activarlo de nuevo aquí."));
        }
        if names.len() > 1 {
            s.push_str("\n\n");
            s.push_str(t!("Проводник WinRust без Панели не работает, поэтому отключаются оба.", "The WinRust Explorer does not work without the Taskbar, so both are turned off.", pt: "O Explorador do WinRust não funciona sem a Barra, então os dois serão desativados.", es: "El Explorador de WinRust no funciona sin la Barra, así que se desactivan los dos."));
        }
    }
    s.push_str("\n\n");
    s.push_str(t!("Windows попросит права администратора.", "Windows will ask for administrator rights.", pt: "O Windows vai pedir permissão de administrador.", es: "Windows pedirá permisos de administrador."));
    s
}

fn message(text: &str, flags: MESSAGEBOX_STYLE) -> bool {
    let owner = MAIN.load(Relaxed) as HWND;
    unsafe { MessageBoxW(owner, wide(text).as_ptr(), wide("WinRust").as_ptr(), flags) == IDOK }
}

/// The switch was clicked: asks, then installs or uninstalls. All of it on a thread of its own.
pub fn toggle(name: &str, on: bool) {
    let Some(name) = find(name).map(|m| m.name) else { return };
    let names = plan(name, on, |n| find(n).is_some_and(Module::installed));
    let what = label(name);
    let doing = if on {
        tf!("Включение: {}…", "Turning on: {}…", pt: "Ativando: {}…", es: "Activando: {}…", what)
    } else {
        tf!("Отключение: {}…", "Turning off: {}…", pt: "Desativando: {}…", es: "Desactivando: {}…", what)
    };
    if installer_at_work() || !barra::begin(&doing) {
        return;
    }
    std::thread::spawn(move || {
        if !message(&question(&names, on), MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2) {
            barra::end();
            return ping();
        }
        let from = remember();
        let r = run(&args(&names, on), &doing);
        // the installer skips what it takes for done already, so the files have the last word
        let done = names.iter().all(|n| find(n).is_some_and(|m| m.installed() == on));
        let good = if on {
            tf!("{}: включено", "{}: turned on", pt: "{}: ativado", es: "{}: activado", what)
        } else {
            tf!("{}: отключено", "{}: turned off", pt: "{}: desativado", es: "{}: desactivado", what)
        };
        finish(r, done, good, from);
    });
}

/// Every installed module again from the installer in Program Files.
pub fn update_all() {
    let doing = t!("Обновление модулей…", "Updating the modules…", pt: "Atualizando os módulos…", es: "Actualizando los módulos…");
    if installer_at_work() || !barra::begin(doing) {
        return;
    }
    std::thread::spawn(move || {
        let ask = t!("Все установленные модули обновятся до версии установщика на этом ПК. Панель перезапустится, а это окно закроется: откройте его снова, когда всё закончится.\n\nWindows попросит права администратора.", "Every installed module is updated to the version of the installer on this PC. The bar restarts and this window closes: open it again when it is done.\n\nWindows will ask for administrator rights.", pt: "Todos os módulos instalados vão para a versão do instalador deste PC. A Barra reinicia e esta janela fecha: abra de novo quando terminar.\n\nO Windows vai pedir permissão de administrador.", es: "Todos los módulos instalados pasan a la versión del instalador de este PC. La Barra se reinicia y esta ventana se cierra: ábrela de nuevo al terminar.\n\nWindows pedirá permisos de administrador.");
        if !message(ask, MB_OKCANCEL | MB_ICONINFORMATION) {
            barra::end();
            return ping();
        }
        let from = remember();
        let r = run("update all", doing);
        finish(
            r,
            true,
            t!("Модули обновлены", "Modules updated", pt: "Módulos atualizados", es: "Módulos actualizados").into(),
            from,
        );
    });
}

fn run(args: &str, doing: &str) -> Result<(), String> {
    if !updater::installed_exe().is_file()
        && let CheckResult::Available(rel) = updater::check()?
    {
        let load = tf!("Загрузка {}…", "Downloading {}…", pt: "Baixando {}…", es: "Descargando {}…", rel.tag);
        let progress = |f| {
            barra::step(&load, f);
            ping();
        };
        let installing = || {
            barra::step(doing, None);
            ping();
        };
        updater::download_and_run(&rel, args, progress, installing)?;
        barra::settle(&rel);
        return Ok(());
    }
    updater::run_installed(args)
}

fn finish(r: Result<(), String>, done: bool, good: String, from: u64) {
    let bad = log_since(from);
    reg::delete_value(KEY, UNSEEN);
    barra::end();
    let (text, icon) = match r {
        Ok(()) if done => (good, MB_ICONINFORMATION),
        Ok(()) => (t!("Установщик ничего не изменил", "The installer changed nothing", pt: "O instalador não mudou nada", es: "El instalador no cambió nada").into(), MB_ICONERROR),
        Err(e) => (e, MB_ICONERROR),
    };
    if !bad.is_empty() {
        ping();
        message(&format!("{text}\n\n{bad}"), MB_OK | icon);
    }
    note(text);
}

/// Notes how long the installer's log is now: an update ends this window, and what went wrong shows when it is open again.
pub fn remember() -> u64 {
    let len = std::fs::metadata(machine::install_log()).map_or(0, |m| m.len());
    reg::set_text(KEY, UNSEEN, &len.to_string());
    len
}

/// What went wrong in an installation this window did not see the end of.
fn unseen() -> String {
    let Some(from) = reg::get_text(KEY, UNSEEN).and_then(|v| v.parse().ok()) else { return String::new() };
    log_since(from)
}

pub fn show_unseen() {
    let text = unseen();
    reg::delete_value(KEY, UNSEEN);
    std::thread::spawn(move || message(&text, MB_OK | MB_ICONWARNING));
}

/// The failures and warnings the installer has logged since the log was `from` bytes long.
fn log_since(from: u64) -> String {
    let mut all = Vec::new();
    if let Ok(mut f) = std::fs::File::open(machine::install_log())
        && f.seek(SeekFrom::Start(from)).is_ok()
    {
        let _ = f.take(1 << 20).read_to_end(&mut all);
    }
    bad_lines(&String::from_utf8_lossy(&all))
}

fn bad_lines(log: &str) -> String {
    let lines: Vec<&str> = log
        .lines()
        .filter_map(|l| l.strip_prefix('[')?.split_once("] ")?.1.strip_prefix(LOG_BAD))
        .map(str::trim)
        .collect();
    lines[lines.len().saturating_sub(8)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use barra::News;

    #[test]
    fn a_module_is_compared_with_the_installer_and_the_release() {
        let (v1, v2) = (Some("v1"), Some("v2"));
        assert_eq!(age(v2, v2, &News::Unknown), Age::Current(false));
        assert_eq!(age(v2, v2, &News::Latest), Age::Current(true));
        assert_eq!(age(v1, v2, &News::Latest), Age::Behind);
        assert_eq!(age(None, v2, &News::Unknown), Age::Behind);
        assert_eq!(age(v2, v2, &News::Newer("v3".into())), Age::Newer("v3".into()));
        assert_eq!(age(v2, v2, &News::Newer("v2".into())), Age::Current(true));
        assert_eq!(age(v2, None, &News::Unknown), Age::Current(false)); // no installer left to compare with
    }

    #[test]
    fn the_bar_and_the_explorer_go_together() {
        assert_eq!(plan("rust-explorer", true, |_| false), ["rust-explorer", "topbar"]);
        assert_eq!(plan("rust-explorer", true, |n| n == "topbar"), ["rust-explorer"]);
        assert_eq!(plan("topbar", false, |_| true), ["topbar", "rust-explorer"]);
        assert_eq!(plan("topbar", false, |n| n == "topbar"), ["topbar"]);
        assert_eq!(args(&["topbar", "rust-explorer"], false), "uninstall topbar rust-explorer");
        assert_eq!(args(&["topbar"], false), "uninstall topbar rust-explorer"); // a damaged one goes too
        assert_eq!(args(&["photoview"], true), "install photoview --yes");
    }

    #[test]
    fn every_module_has_a_row_and_says_what_it_changes() {
        let shown = rows().iter().filter(|r| matches!(r, Row::Module(_))).count();
        assert_eq!(shown, LIST.len());
        assert!(question(&["rust-search"], true).contains("WSearch"));
        assert_ne!(question(&["rust-settings"], false), question(&["photoview"], false));
    }

    #[test]
    fn only_what_went_wrong_is_shown_from_the_log() {
        assert_eq!(
            bad_lines("[17] ! topbar: ERROR x\n\n[18] topbar: installed\n[19] ! debloat: y\n"),
            "topbar: ERROR x\ndebloat: y"
        );
        assert_eq!(bad_lines("[1] topbar: installed\n"), "");
    }
}
