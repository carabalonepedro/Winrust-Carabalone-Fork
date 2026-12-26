//! The modules the installer puts in: the one list for the installer itself and for the Modules page of rust-settings.
//! Which version each one came from is kept in `KEY`, where only administrators may write.
use crate::{reg, t};
use std::{path::PathBuf, ptr::null};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0},
    System::Threading::{CreateMutexW, OpenMutexW, ReleaseMutex, WaitForSingleObject},
};

const SYNCHRONIZE: u32 = 0x0010_0000;

const KEY: &str = r"HKLM\SOFTWARE\WinRust\modules";
const TOPBAR: &str = "topbar";
const EXPLORER: &str = "rust-explorer";

/// A text in all languages (ru, en, ja, pt, zh) for static tables: `.get()` picks the current one.
#[derive(Clone, Copy)]
pub struct Tr(pub &'static str, pub &'static str, pub &'static str, pub &'static str, pub &'static str);
impl Tr {
    pub fn get(&self) -> &'static str {
        crate::tables::extra(self.1, t!(self.0, self.1, ja: self.2, pt: self.3, zh: self.4))
    }
}

pub struct Module {
    /// What the installer's command line takes.
    pub name: &'static str,
    /// Its main program, inside Program Files.
    pub exe: &'static str,
    /// Never part of "install everything".
    pub extra: bool,
    /// What installing it changes in Windows.
    pub warn: Tr,
}

/// In install order: removal runs backwards (rust-explorer before topbar).
pub const LIST: &[Module] = &[
    Module {
        name: "rust-search",
        exe: r"rs-search\rs.exe",
        extra: false,
        warn: Tr(
            "Служба поиска Windows (WSearch) будет ОТКЛЮЧЕНА, SearchHost.exe заблокирован, строка поиска на панели задач скрыта: поиск в Пуске, Проводнике и Outlook перестанет работать.",
            "The Windows Search service (WSearch) will be DISABLED, SearchHost.exe blocked and the taskbar search box hidden: search in Start, Explorer and Outlook will stop working.",
            "Windows Search サービス (WSearch) が無効になり、SearchHost.exe がブロックされ、タスクバーの検索ボックスが非表示になります。スタート、エクスプローラー、Outlook での検索は動作しなくなります。",
            "O serviço Pesquisa do Windows (WSearch) será DESATIVADO, o SearchHost.exe bloqueado e a caixa de pesquisa da barra de tarefas ocultada: a pesquisa no Iniciar, no Explorer e no Outlook vai parar de funcionar.",
            "Windows 搜索服务（WSearch）将被停用，SearchHost.exe 被拦截，任务栏搜索框被隐藏：开始菜单、资源管理器和 Outlook 里的搜索将不再可用。",
        ),
    },
    Module {
        name: "rtaskmgr-win32",
        exe: r"rtaskmgr\rtaskmgr-win32.exe",
        extra: false,
        warn: Tr(
            "Ставится в Program Files\\rtaskmgr и в меню «Пуск». Ctrl+Shift+Esc открывает его, пока работает Панель; без неё открывается диспетчер Windows.",
            "Goes to Program Files\\rtaskmgr and the Start menu. Ctrl+Shift+Esc opens it while the Taskbar runs; without it, Windows' own opens.",
            "Program Files\\rtaskmgr とスタート メニューに入ります。タスク バーの実行中は Ctrl+Shift+Esc で開きます。それ以外では Windows 標準のものが開きます。",
            "Fica em Program Files\\rtaskmgr e no menu Iniciar. Ctrl+Shift+Esc abre este enquanto a Barra estiver ativa; sem ela, abre o do Windows.",
            "安装到 Program Files\\rtaskmgr 和开始菜单。任务栏运行时 Ctrl+Shift+Esc 会打开它；否则打开 Windows 自带的。",
        ),
    },
    Module {
        name: "topbar",
        exe: r"topbar\topbar.exe",
        extra: false,
        warn: Tr(
            "Панель задач Windows будет СКРЫТА и заменена панелью внизу экрана. Удаление плагина возвращает её.",
            "The Windows taskbar will be HIDDEN and replaced by a bar at the bottom of the screen. Uninstalling the plugin brings it back.",
            "Windows のタスクバーは非表示になり、画面下部のバーに置き換わります。プラグインをアンインストールすると元に戻ります。",
            "A barra de tarefas do Windows será OCULTADA e substituída por uma barra na parte inferior da tela. Desinstalar o plugin a traz de volta.",
            "Windows 任务栏将被隐藏，由屏幕底部的一条栏取而代之。卸载这个插件就会恢复。",
        ),
    },
    Module {
        name: "rust-explorer",
        exe: r"rust-explorer\rust-explorer.exe",
        extra: false,
        warn: Tr(
            "ОБЫЧНЫЙ Explorer будет ОТКЛЮЧЁН: после установки панель задач, рабочий стол и окна папок дают topbar и rust-explorer. Сначала установите topbar, без него не будет панели. Ещё для экономии RAM отключается служба InventorySvc, DoSvc ставится вручную, службы svchost объединяются (полностью после перезагрузки); удаление плагина вернёт их. Если что-то пойдёт не так: Ctrl+Alt+Del, Диспетчер задач, Запустить новую задачу, explorer.exe; затем удалите плагин.",
            "The REGULAR Explorer will be DISABLED: after install, topbar and rust-explorer provide the taskbar, the desktop and folder windows. Install topbar first, without it there will be no bar. To save RAM the InventorySvc service is also disabled, DoSvc is set to manual, and svchost services are merged (fully after a reboot); uninstalling the plugin restores them. If something goes wrong: Ctrl+Alt+Del, Task Manager, Run new task, explorer.exe; then uninstall the plugin.",
            "通常のエクスプローラーが無効になります: インストール後は topbar と rust-explorer がタスクバー、デスクトップ、フォルダー ウィンドウを提供します。先に topbar をインストールしてください。ないとバーが表示されません。メモリ節約のため、サービス InventorySvc も無効になり、DoSvc は手動に設定され、svchost のサービスは統合されます (完全に反映されるのは再起動後)。プラグインをアンインストールすると元に戻ります。問題が起きたら: Ctrl+Alt+Del、タスク マネージャー、新しいタスクの実行、explorer.exe の順に操作し、その後プラグインをアンインストールしてください。",
            "O Explorer COMUM será DESATIVADO: depois da instalação, a topbar e o rust-explorer fornecem a barra de tarefas, a área de trabalho e as janelas de pastas. Instale a topbar primeiro; sem ela não haverá barra. Para economizar RAM, o serviço InventorySvc também é desativado, o DoSvc passa para manual e os serviços do svchost são unidos (totalmente após reiniciar); desinstalar o plugin os restaura. Se algo der errado: Ctrl+Alt+Del, Gerenciador de Tarefas, Executar nova tarefa, explorer.exe; depois desinstale o plugin.",
            "常规资源管理器将被停用：安装后，任务栏、桌面和文件夹窗口都由 topbar 和 rust-explorer 提供。请先安装 topbar，没有它就没有任务栏。为了省内存，还会停用 InventorySvc 服务，把 DoSvc 设为手动，并合并 svchost 服务（重启后完全生效）；卸载插件会把它们恢复。如果出了问题：按 Ctrl+Alt+Del，打开任务管理器，运行新任务，输入 explorer.exe；然后卸载这个插件。",
        ),
    },
    Module {
        name: "wiztree",
        exe: r"winrust-disk\wiztree.exe",
        extra: false,
        warn: Tr(
            "Ничего системного не меняется: файл в Program Files и ярлык в меню Пуск.",
            "Nothing in the system is changed: a file in Program Files and a Start menu shortcut.",
            "システムは何も変更されません: Program Files 内のファイルとスタート メニューのショートカットのみです。",
            "Nada no sistema é alterado: um arquivo em Program Files e um atalho no menu Iniciar.",
            "不更改系统里的任何东西：只在 Program Files 里放一个文件，并建一个开始菜单快捷方式。",
        ),
    },
    Module {
        name: "photoview",
        exe: r"photoview\photoview.exe",
        extra: false,
        warn: Tr(
            "Программа добавляется в «Открыть с помощью» для jpg, png, bmp, gif, tiff, webp, heic, avif. Приложением по умолчанию её делаете вы сами в Параметрах.",
            "The program is added to 'Open with' for jpg, png, bmp, gif, tiff, webp, heic, avif. You make it the default app yourself in Settings.",
            "jpg、png、bmp、gif、tiff、webp、heic、avif の「プログラムから開く」にプログラムが追加されます。既定のアプリにするのは設定で自分で行ってください。",
            "O programa é adicionado a 'Abrir com' para jpg, png, bmp, gif, tiff, webp, heic e avif. Você mesmo o define como app padrão nas Configurações.",
            "程序会被加入 jpg、png、bmp、gif、tiff、webp、heic、avif 的「打开方式」。要不要设为默认应用，由你在「设置」里决定。",
        ),
    },
    Module {
        name: "rust-settings",
        exe: r"rust-settings\rust-settings.exe",
        extra: false,
        warn: Tr(
            "Ничего системного не меняется: файл в Program Files и ярлык «WinRust Settings» в меню Пуск. Win+I начинает открывать это окно; удалите плагин, и всё вернётся.",
            "Nothing in the system is changed: a file in Program Files and a 'WinRust Settings' Start menu shortcut. Win+I starts opening this window; uninstall the plugin and it goes back.",
            "システムは何も変更されません: Program Files 内のファイルと、スタート メニューの「WinRust Settings」ショートカットのみです。Win+I でこのウィンドウが開くようになります。プラグインをアンインストールすると元に戻ります。",
            "Nada no sistema é alterado: um arquivo em Program Files e um atalho 'WinRust Settings' no menu Iniciar. O Win+I passa a abrir esta janela; desinstale o plugin e ele volta ao normal.",
            "不更改系统里的任何东西：只在 Program Files 里放一个文件，并建一个「WinRust Settings」开始菜单快捷方式。Win+I 会开始打开这个窗口；卸载插件后就会恢复原状。",
        ),
    },
    Module {
        name: "rust-explorer-app",
        exe: r"winrust-files\rs-files.exe",
        extra: true,
        warn: Tr(
            "Ничего системного не меняется: файл в Program Files и ярлык в меню Пуск.",
            "Nothing in the system changes: a file in Program Files and a Start menu shortcut.",
            "システムは何も変更しません: Program Files のファイルとスタート メニューのショートカットだけです。",
            "Nada no sistema muda: um arquivo em Arquivos de Programas e um atalho no menu Iniciar.",
            "不更改任何系统设置：仅在 Program Files 中放置文件并添加开始菜单快捷方式。",
        ),
    },
    Module {
        name: "cine",
        exe: r"winrust-cine\winrust-cine.exe",
        extra: true,
        warn: Tr(
            "Cine — отдельная программа: каталог фильмов и загрузки через торренты. Антивирус может на неё ругаться. В Windows ничего не меняется.",
            "Cine is a program of its own: a film catalogue with torrent downloads. An antivirus may complain about it. Nothing in Windows changes.",
            "Cine は独立したプログラムです: 映画カタログとトレントのダウンロード。ウイルス対策ソフトが警告する場合があります。Windows は変更しません。",
            "O Cine é um programa à parte: catálogo de filmes com downloads por torrent. O antivírus pode reclamar dele. Nada muda no Windows.",
            "Cine 是独立的程序：影片目录和种子下载。杀毒软件可能会报警。不更改 Windows。",
        ),
    },
    Module {
        name: "wintools",
        exe: r"wintools\wintools.exe",
        extra: true,
        warn: Tr(
            "notepad, calc, regedit, eventvwr, devmgmt.msc и diskmgmt.msc, набранные в «Выполнить» или в поиске, открывают программы WinRust. Сами программы Windows не меняются и открываются как раньше из других программ.",
            "notepad, calc, regedit, eventvwr, devmgmt.msc and diskmgmt.msc typed in Run or in the search open the WinRust ones. Windows' own programs are not changed and still open as before from other programs.",
            "「ファイル名を指定して実行」や検索で notepad、calc、regedit、eventvwr、devmgmt.msc、diskmgmt.msc と入力すると WinRust 版が開きます。Windows のプログラム自体は変更せず、ほかのプログラムからは従来どおり開きます。",
            "notepad, calc, regedit, eventvwr, devmgmt.msc e diskmgmt.msc digitados no Executar ou na busca abrem os do WinRust. Os programas do Windows não mudam e continuam abrindo como antes a partir de outros programas.",
            "在“运行”或搜索中输入 notepad、calc、regedit、eventvwr、devmgmt.msc 和 diskmgmt.msc 会打开 WinRust 版本。Windows 自带的程序不变，从其他程序仍照常打开。",
        ),
    },
    Module {
        name: "debloat",
        exe: r"debloat\debloat.exe",
        extra: true,
        warn: Tr(
            "Будут ОТКЛЮЧЕНЫ несколько служб (телеметрия, карты, отчёты об ошибках, диагностика и средства устранения неполадок, AI Fabric) и выставлены политики реестра (Copilot, Recall, реклама). Старые значения сохраняются, uninstall debloat возвращает всё. Приложения и Edge не трогаются.",
            "Several services will be DISABLED (telemetry, maps, error reporting, diagnostics and troubleshooters, AI Fabric) and registry policies set (Copilot, Recall, ads). Old values are saved, uninstall debloat restores everything. No apps or Edge policies are touched.",
            "いくつかのサービス (テレメトリ、マップ、エラー報告、診断とトラブルシューティング ツール、AI Fabric) が無効になり、レジストリ ポリシー (Copilot、Recall、広告) が設定されます。元の値は保存され、debloat をアンインストールするとすべて元に戻ります。アプリや Edge は変更されません。",
            "Vários serviços serão DESATIVADOS (telemetria, mapas, relatório de erros, diagnósticos e solucionadores de problemas, AI Fabric) e políticas de registro serão definidas (Copilot, Recall, anúncios). Os valores antigos são salvos; desinstalar o debloat restaura tudo. Nenhum app nem o Edge são alterados.",
            "将停用若干服务（遥测、地图、错误报告、诊断与疑难解答、AI Fabric），并设置注册表策略（Copilot、Recall、广告）。旧值会被保存，卸载 debloat 会全部还原。不会删除应用，也不会修改 Edge。",
        ),
    },
];

pub fn find(name: &str) -> Option<&'static Module> {
    LIST.iter().find(|m| m.name == name)
}

impl Module {
    pub fn installed(&self) -> bool {
        PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into()))
            .join(self.exe)
            .is_file()
    }

    /// The version it was installed from. None: not installed, or by an installer that did not note it yet.
    pub fn version(&self) -> Option<String> {
        reg::get_text(KEY, self.name).filter(|v| !v.is_empty())
    }
}

/// The installer notes the version a module came from, or that it is gone.
pub fn set_version(name: &str, version: Option<&str>) -> Result<(), String> {
    let ok = match version {
        Some(v) => reg::set_text(KEY, name, v),
        None => reg::delete_value(KEY, name),
    };
    if ok { Ok(()) } else { Err(KEY.into()) }
}

/// What the installer puts before the lines of its log that tell of a failure or a warning.
pub const LOG_BAD: &str = "! ";
const LOCK: &str = r"Global\WinRust-installer";

/// Held while modules are changed: one installer at a time, whoever started it.
pub struct Alone(HANDLE);
impl Alone {
    /// None: another installer is at work.
    pub fn take() -> Option<Alone> {
        Self::named(LOCK)
    }

    fn named(name: &str) -> Option<Alone> {
        unsafe {
            let h = CreateMutexW(null(), 0, wide(name).as_ptr());
            if h.is_null() {
                return None;
            }
            match WaitForSingleObject(h, 0) {
                WAIT_OBJECT_0 | WAIT_ABANDONED => Some(Alone(h)),
                _ => {
                    CloseHandle(h);
                    None
                }
            }
        }
    }
}
impl Drop for Alone {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

/// An installer is changing modules right now. Also answers a program that is not elevated: it may not open the lock of an
/// elevated one, and that refusal tells that the lock is there.
pub fn installer_at_work() -> bool {
    exists(LOCK)
}

fn exists(name: &str) -> bool {
    unsafe {
        let h = OpenMutexW(SYNCHRONIZE, 0, wide(name).as_ptr());
        if h.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        CloseHandle(h);
        true
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// A switch that drags another along: rust-explorer needs topbar (on pulls topbar on, topbar off pulls rust-explorer off).
pub fn linked(name: &str, on: bool) -> Option<(&'static str, bool)> {
    match (name, on) {
        (EXPLORER, true) => Some((TOPBAR, true)),
        (TOPBAR, false) => Some((EXPLORER, false)),
        _ => None,
    }
}

/// The name people read (the table's names are what the command line takes).
pub fn label(name: &str) -> &'static str {
    match name {
        "topbar" => {
            t!("Панель", "Taskbar", ja: "タスク バー", pt: "Barra", zh: "任务栏", es: "Barra", de: "Taskleiste", fr: "Barre des tâches", tr: "Görev çubuğu", tw: "工作列", ko: "작업 표시줄")
        }
        "rust-explorer" => {
            t!("Проводник", "Explorer", ja: "エクスプローラー", pt: "Explorador", zh: "资源管理器", es: "Explorador", de: "Explorer", fr: "Explorateur", tw: "檔案總管", ko: "탐색기")
        }
        "rust-explorer-app" => {
            t!("Проводник отдельно", "Explorer, on its own", ja: "エクスプローラー (単体)", pt: "Explorador avulso", zh: "独立资源管理器", es: "Explorador suelto", de: "Explorer, einzeln", fr: "Explorateur seul")
        }
        "rust-search" => {
            t!("Поиск", "Search", ja: "検索", pt: "Busca", zh: "搜索", es: "Búsqueda", de: "Suche", fr: "Recherche", tr: "Arama", tw: "搜尋", ko: "검색")
        }
        "rtaskmgr-win32" => {
            t!("Диспетчер задач", "Task Manager", ja: "タスク マネージャー", pt: "Gerenciador de Tarefas", zh: "任务管理器", es: "Administrador de tareas", de: "Task-Manager", fr: "Gestionnaire des tâches", tr: "Görev Yöneticisi", tw: "工作管理員", ko: "작업 관리자")
        }
        "rust-settings" => {
            t!("Параметры", "Settings", ja: "設定", pt: "Configurações", zh: "设置", es: "Configuración", de: "Einstellungen", fr: "Paramètres", tr: "Ayarlar", tw: "設定", ko: "설정")
        }
        "photoview" => {
            t!("Фотографии", "Photos", ja: "フォト", pt: "Fotos", zh: "照片", es: "Fotos", de: "Fotos", fr: "Photos", tr: "Fotoğraflar", tw: "相片", ko: "사진")
        }
        "wiztree" => {
            t!("Карта диска", "Disk Map", ja: "ディスク マップ", pt: "Mapa do Disco", zh: "磁盘地图", es: "Mapa del disco", de: "Datenträgerkarte", fr: "Carte du disque", tr: "Disk haritası", tw: "磁碟地圖", ko: "디스크 지도")
        }
        "cine" => "Cine",
        "wintools" => {
            t!("Стандартные", "Accessories", ja: "アクセサリ", pt: "Acessórios", zh: "附件", es: "Accesorios", de: "Zubehör", fr: "Accessoires", tr: "Donatılar", tw: "附屬應用程式", ko: "보조프로그램")
        }
        "debloat" => {
            t!("Лёгкая Windows", "Lean Windows", ja: "軽い Windows", pt: "Windows Enxuto", zh: "精简 Windows", es: "Windows ligero", de: "Schlankes Windows", fr: "Windows allégé")
        }
        _ => "WinRust",
    }
}

/// One short line: what it does or how it opens. The table's `desc` stays the long version.
pub fn what(name: &str) -> &'static str {
    match name {
        "topbar" => {
            t!("Вместо панели задач и меню «Пуск»", "Replaces the taskbar and the Start menu", pt: "Troca a barra de tarefas e o menu Iniciar", es: "Cambia la barra de tareas y el menú Inicio")
        }
        "rust-explorer" => {
            t!("Вместо окон папок и рабочего стола", "Replaces folder windows and the desktop", pt: "Troca as janelas de pasta e a área de trabalho", es: "Cambia las ventanas de carpetas y el escritorio")
        }
        "rust-explorer-app" => {
            t!("Только окна папок, ничего не заменяет", "Folder windows only, replaces nothing", pt: "Só as janelas de pasta, sem trocar nada", es: "Solo ventanas de carpetas, no cambia nada")
        }
        "rust-search" => {
            t!("Alt+Пробел. Отключает поиск Windows", "Alt+Space. Turns Windows Search off", pt: "Alt+Espaço. Desliga a pesquisa do Windows", es: "Alt+Espacio. Apaga la búsqueda de Windows")
        }
        "rtaskmgr-win32" => {
            t!("Ctrl+Shift+Esc, если стоит Панель", "Ctrl+Shift+Esc, with the Taskbar installed", pt: "Ctrl+Shift+Esc, junto com a Barra", es: "Ctrl+Mayús+Esc, junto con la Barra")
        }
        "rust-settings" => {
            t!("Win+I, если стоит Панель", "Win+I, with the Taskbar installed", pt: "Win+I, junto com a Barra", es: "Win+I, junto con la Barra")
        }
        "photoview" => {
            t!("Появится в «Открыть с помощью»", "Shows up in \"Open with\"", pt: "Entra em \"Abrir com\"", es: "Aparece en \"Abrir con\"")
        }
        "wiztree" => {
            t!("Показывает, что занимает место", "Shows what takes up space", pt: "Mostra o que ocupa espaço", es: "Muestra qué ocupa espacio")
        }
        "cine" => {
            t!("Каталог фильмов и сериалов", "Catalogue of films and series", pt: "Catálogo de filmes e séries", es: "Catálogo de películas y series")
        }
        "wintools" => {
            t!("Блокнот, калькулятор и ещё шесть", "Notepad, Calculator and six more", pt: "Bloco de Notas, Calculadora e mais seis", es: "Bloc de notas, Calculadora y seis más")
        }
        "debloat" => {
            t!("Отключает рекламу и телеметрию. Обратимо", "Turns off ads and telemetry. Can be undone", pt: "Desliga anúncios e telemetria. Dá para desfazer", es: "Apaga anuncios y telemetría. Se puede deshacer")
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_installer_at_a_time() {
        let name = format!(r"Local\WinRust-test-{}", std::process::id());
        let other = |n: String| std::thread::spawn(move || Alone::named(&n).is_some()).join().unwrap(); // a mutex belongs to its thread
        assert!(!exists(&name));
        let held = Alone::named(&name);
        assert!(held.is_some() && exists(&name) && !other(name.clone()));
        drop(held);
        assert!(!exists(&name) && other(name));
    }
}
