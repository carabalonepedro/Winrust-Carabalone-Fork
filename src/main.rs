// WinRust installer (plugin-launcher.exe): a small dark Win32 window and a command line that install / remove the plugins.
// The plugin exes are embedded (payload.txt, build.rs); nothing beside the installer is used. Needs admin (see app.manifest).
//   main.rs     the plugin table (PLUGINS) and shared state
//   install/    what each plugin changes in the system and how it is undone
//   cli.rs      the command line;  ui.rs  the window
#![windows_subsystem = "windows"]
#![allow(unsafe_op_in_unsafe_fn)]
#[macro_use]
extern crate winrust_common;
use winrust_common as i18n;
use winrust_common::modules::{self, Tr};
mod cli;
mod face;
mod install;
mod selection;
mod ui;
mod update;
use std::{
    cell::Cell,
    env, fs,
    io::Write,
    mem::{size_of, zeroed},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    thread,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{
        Dwm::DwmSetWindowAttribute,
        Gdi::*,
        GdiPlus::{
            FillModeAlternate, GdipAddPathArc, GdipClosePathFigure, GdipCreateFromHDC, GdipCreatePath,
            GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePath, GdipFillPath,
            GdipSetSmoothingMode, GdiplusStartup, GdiplusStartupInput, GpBrush, GpGraphics, GpPath, GpSolidFill,
            SmoothingModeAntiAlias,
        },
    },
    System::{
        Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE},
        LibraryLoader::GetModuleHandleW,
    },
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use {cli::*, install::*, selection::*, ui::*, update::*};

// the fork's own pair, light or dark like Windows
fn bg() -> u32 {
    look().0.bg
}
fn panel() -> u32 {
    look().0.hover
}
fn border() -> u32 {
    look().0.line
}
fn ink() -> u32 {
    look().0.text
}
fn dim_ink() -> u32 {
    look().0.dim
}
fn accent() -> u32 {
    look().0.accent
}
fn good() -> u32 {
    look().1.good
}
fn bad() -> u32 {
    look().1.bad
}
use winrust_common::style::own_look as look;
const WM_DONE: u32 = WM_APP + 1;
const WM_MOUSELEAVE: u32 = 0x02A3; // not exported by windows-sys under the enabled features

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

struct Plugin {
    name: &'static str,
    desc: Tr,
    installed: fn() -> bool,
    actions: Option<(fn() -> Result<(), String>, fn() -> Result<(), String>)>, // (install, uninstall); None = stub
    settings: bool, // shows a gear button that opens the plugin's settings panel
    bulk: bool,     // visible in the window and eligible for bulk install; false = command line only
}
impl Plugin {
    /// Shown in a confirmation box before install.
    fn warn(&self) -> &'static str {
        modules::find(self.name).map_or("", |m| m.warn.get())
    }
}
const PLUGINS: &[Plugin] = &[
    Plugin {
        name: "rust-search",
        desc: Tr(
            "Быстрый поиск файлов по NTFS (Alt+Space). Заменяет поиск Windows: служба WSearch отключается, SearchHost блокируется.",
            "Fast NTFS file search (Alt+Space). Replaces Windows Search: the WSearch service is disabled and SearchHost is blocked.",
            "NTFS の高速ファイル検索 (Alt+Space)。Windows 検索を置き換えます: WSearch サービスは無効になり、SearchHost はブロックされます。",
            "Pesquisa rápida de arquivos no NTFS (Alt+Espaço). Substitui a Pesquisa do Windows: o serviço WSearch é desativado e o SearchHost é bloqueado.",
            "基于 NTFS 的快速文件搜索（Alt+Space）。取代 Windows 搜索：停用 WSearch 服务并拦截 SearchHost。",
        ),
        installed: search_installed,
        actions: Some((install, uninstall)),
        settings: false,
        bulk: true,
    },
    Plugin {
        name: "rtaskmgr-win32",
        desc: Tr(
            "Диспетчер задач на Rust, в меню Пуск. Стандартный диспетчер Windows остаётся как есть.",
            "A task manager in Rust, in the Start menu. Windows' own Task Manager stays as it is.",
            "Rust 製のタスク マネージャー (スタート メニュー)。Windows のタスク マネージャーはそのまま残ります。",
            "Um gerenciador de tarefas em Rust, no menu Iniciar. O Gerenciador de Tarefas do Windows continua como está.",
            "用 Rust 写的任务管理器，在开始菜单中。Windows 自带的任务管理器保持不变。",
        ),
        installed: tm_installed,
        actions: Some((tm_install, tm_uninstall)),
        settings: false,
        bulk: true,
    },
    Plugin {
        name: "topbar",
        desc: Tr(
            "Нижняя панель в стиле Windows 11 вместо панели задач: окна, часы, меню. Стандартная панель скрывается. Вместе с ней ставятся хоткеи рабочих столов (Win+1/2/3, Win+`).",
            "A Windows 11-style bottom bar instead of the taskbar: windows, clock, menus. The stock taskbar is hidden. Desktop hotkeys (Win+1/2/3, Win+`) are installed with it.",
            "タスクバーの代わりに Windows 11 風の下部バー: ウィンドウ、時計、メニュー。標準のタスクバーは非表示になります。デスクトップのホットキー (Win+1/2/3、Win+`) も一緒にインストールされます。",
            "Uma barra inferior no estilo do Windows 11 no lugar da barra de tarefas: janelas, relógio, menus. A barra de tarefas padrão fica oculta. Os atalhos da área de trabalho (Win+1/2/3, Win+`) são instalados junto.",
            "取代任务栏的 Windows 11 风格底部栏：窗口、时钟、菜单。系统任务栏被隐藏。同时装上桌面快捷键（Win+1/2/3、Win+`）。",
        ),
        installed: || bar_dir().join("topbar.exe").is_file(),
        actions: Some((bar_install, bar_uninstall)),
        settings: true,
        bulk: true,
    },
    Plugin {
        name: RUST_EXPLORER,
        desc: Tr(
            "Файловый менеджер на Rust вместо Проводника: папки и диски открываются в нём (Win+E тоже), рабочий стол рисует он сам. Обычный explorer.exe как оболочка ОТКЛЮЧАЕТСЯ. Нужен topbar.",
            "A Rust file manager instead of Explorer: folders and drives open in it (Win+E too), and it draws the desktop itself. The regular explorer.exe as the shell is DISABLED. Requires topbar.",
            "エクスプローラーの代わりの Rust 製ファイル マネージャー: フォルダーとドライブはこちらで開き (Win+E も)、デスクトップも自分で描画します。シェルとしての通常の explorer.exe は無効になります。topbar が必要です。",
            "Um gerenciador de arquivos em Rust no lugar do Explorer: pastas e unidades abrem nele (Win+E também) e ele desenha a área de trabalho. O explorer.exe comum como shell é DESATIVADO. Requer a topbar.",
            "取代资源管理器的 Rust 文件管理器：文件夹和驱动器（包括 Win+E）都在它里面打开，桌面也由它绘制。作为外壳的常规 explorer.exe 会被停用。需要 topbar。",
        ),
        installed: rx_installed,
        actions: Some((rx_install, rx_uninstall)),
        settings: false,
        bulk: true,
    },
    Plugin {
        name: "wiztree",
        desc: Tr(
            "Анализ диска: карта занятого места (treemap) по MFT за секунды. Ярлык «WinRust Disk» в меню Пуск, запускается от администратора.",
            "Disk analysis: a treemap of used space from the MFT in seconds. A 'WinRust Disk' shortcut in the Start menu, runs as administrator.",
            "ディスク分析: MFT から使用領域のツリーマップを数秒で表示します。スタート メニューに「WinRust Disk」のショートカットが作られ、管理者として実行されます。",
            "Análise de disco: um treemap do espaço usado, a partir da MFT, em segundos. Um atalho 'WinRust Disk' no menu Iniciar, executado como administrador.",
            "磁盘分析：几秒内从 MFT 画出已用空间的矩形树图。开始菜单里有「WinRust Disk」快捷方式，以管理员身份运行。",
        ),
        installed: || wz_dir().join("wiztree.exe").is_file() || wz_old_install(),
        actions: Some((wz_install, wz_uninstall)),
        settings: false,
        bulk: true,
    },
    Plugin {
        name: "photoview",
        desc: Tr(
            "Просмотр фото: открывается мгновенно, листает папку стрелками, учитывает поворот из EXIF. Появляется в «Открыть с помощью» (по умолчанию не назначается).",
            "Photo viewer: opens instantly, browses the folder with the arrow keys, honors EXIF rotation. Appears in 'Open with' (not set as the default).",
            "フォト ビューアー: 一瞬で開き、矢印キーでフォルダー内を移動し、EXIF の回転情報に対応します。「プログラムから開く」に表示されます (既定にはなりません)。",
            "Visualizador de fotos: abre na hora, percorre a pasta com as setas e respeita a rotação EXIF. Aparece em 'Abrir com' (não vira o padrão).",
            "图片查看器：瞬间打开，用方向键浏览整个文件夹，遵循 EXIF 旋转信息。会出现在「打开方式」里（不会设为默认程序）。",
        ),
        installed: || pv_dir().join("photoview.exe").is_file(),
        actions: Some((pv_install, pv_uninstall)),
        settings: false,
        bulk: true,
    },
    Plugin {
        name: "rust-settings",
        desc: Tr(
            "Параметры на Rust: экран (разрешение, частота), звук (громкость), тема, о системе. Win+I и меню панели открывают их, а не Параметры Windows, поэтому Проводник не нужен. Остальные разделы открывают системные.",
            "Settings in Rust: display (resolution, refresh rate), sound (volume), theme, about. Win+I and the bar menus open it instead of Windows Settings, so Explorer is not needed. Other pages open the system ones.",
            "Rust 製の設定: ディスプレイ (解像度、リフレッシュ レート)、サウンド (音量)、テーマ、バージョン情報。Win+I とバーのメニューが Windows の設定の代わりにこれを開くため、エクスプローラーは不要です。その他のページはシステムの設定を開きます。",
            "Configurações em Rust: tela (resolução, taxa de atualização), som (volume), tema, sobre. Win+I e os menus da barra a abrem no lugar das Configurações do Windows, então o Explorer não é necessário. As outras páginas abrem as do sistema.",
            "用 Rust 写的设置：显示（分辨率、刷新率）、声音（音量）、主题、关于。Win+I 和栏上的菜单会打开它而不是 Windows 设置，因此不需要资源管理器。其它页面仍然打开系统自带的。",
        ),
        installed: || st_dir().join("rust-settings.exe").is_file(),
        actions: Some((st_install, st_uninstall)),
        settings: false,
        bulk: true,
    },
    Plugin {
        name: "rust-explorer-app",
        desc: Tr(
            "Только файловый менеджер rust-explorer: ярлык «WinRust Explorer» в меню Пуск рядом с обычной панелью задач Windows. Проводник не заменяется, topbar не нужен.",
            "Just the rust-explorer file manager: a 'WinRust Explorer' Start menu shortcut next to the regular Windows taskbar. Explorer is not replaced, topbar is not needed.",
            "ファイル マネージャー rust-explorer のみ: 通常の Windows タスク バーと一緒に使える「WinRust Explorer」のスタート メニュー ショートカットです。エクスプローラーは置き換えず、topbar も不要です。",
            "Só o gerenciador de arquivos rust-explorer: um atalho 'WinRust Explorer' no menu Iniciar, ao lado da barra de tarefas normal do Windows. O Explorer não é substituído e o topbar não é necessário.",
            "仅安装 rust-explorer 文件管理器：在开始菜单中添加「WinRust Explorer」快捷方式，与常规 Windows 任务栏一起使用。不替换资源管理器，也不需要 topbar。",
        ),
        installed: || files_dir().join(FILES_EXE).is_file(),
        actions: Some((files_install, files_uninstall)),
        settings: false,
        bulk: false, // an extra: never part of "express" or "install everything"
    },
    Plugin {
        name: "cine",
        desc: Tr(
            "Каталог фильмов и сериалов со своим проигрывателем и библиотекой на Google Диске: ярлык «Кино WinRust» в меню Пуск. Отдельная программа, ставится только по желанию.",
            "A catalogue of films and series with its own player and a library on Google Drive: the 'WinRust Cine' Start menu shortcut. A program of its own, installed only on request.",
            "独自のプレーヤーと Google ドライブのライブラリを備えた映画・シリーズのカタログ: スタート メニューの「WinRust Cine」ショートカットです。独立したプログラムで、希望した場合のみインストールされます。",
            "Catálogo de filmes e séries com player próprio e biblioteca no Google Drive: atalho 'WinRust Cine' no menu Iniciar. É um programa à parte, instalado só se você pedir.",
            "影片和剧集目录，自带播放器，可使用 Google 云端硬盘片库：开始菜单中的「WinRust Cine」快捷方式。独立程序，仅在您要求时安装。",
        ),
        installed: cn_installed,
        actions: Some((cn_install, cn_uninstall)),
        settings: false,
        bulk: false, // never with the rest
    },
    Plugin {
        name: "wintools",
        desc: Tr(
            "Свои Блокнот, Калькулятор, редактор реестра, Просмотр событий, Диспетчер устройств, Управление дисками, плеер и уведомления: ярлыки «WinRust …» в меню Пуск.",
            "Own Notepad, Calculator, Registry Editor, Event Viewer, Device Manager, Disk Management, media player and notifications: 'WinRust ...' Start menu shortcuts.",
            "独自のメモ帳、電卓、レジストリ エディター、イベント ビューアー、デバイス マネージャー、ディスクの管理、メディア プレーヤー、通知: スタート メニューの「WinRust …」ショートカットです。",
            "Bloco de Notas, Calculadora, Editor do Registro, Visualizador de Eventos, Gerenciador de Dispositivos, Gerenciamento de Disco, player e notificações próprios: atalhos 'WinRust ...' no menu Iniciar.",
            "自带的记事本、计算器、注册表编辑器、事件查看器、设备管理器、磁盘管理、媒体播放器和通知：开始菜单中的「WinRust …」快捷方式。",
        ),
        installed: || wt_dir().join("wintools.exe").is_file(),
        actions: Some((wt_install, wt_uninstall)),
        settings: false,
        bulk: false, // new and barely tried: only on request
    },
    Plugin {
        name: "debloat",
        desc: Tr(
            "Отключает мусор Windows: телеметрию, Copilot, Recall, рекламу в Пуске. Только обратимое, старые значения запоминаются. Edge не трогается (отдельная опция в Диспетчере).",
            "Disables Windows junk: telemetry, Copilot, Recall, Start menu ads. Reversible changes only, old values are remembered. Edge is left alone (optional toggle in Task Manager).",
            "Windows の不要なものを無効にします: テレメトリ、Copilot、Recall、スタート メニューの広告。元に戻せる変更のみで、元の値は記憶されます (Edge は別途選択可能)。",
            "Desativa o lixo do Windows: telemetria, Copilot, Recall e anúncios no menu Iniciar. Apenas alterações reversíveis; os valores antigos são lembrados. O Edge não é tocado (opção separada no Gerenciador).",
            "关闭 Windows 的垃圾功能：遥测、Copilot、Recall 和开始菜单广告。只做可逆改动，不触碰 Edge（可在任务管理器中单独开关）。",
        ),
        installed: || db_dir().join("debloat.exe").is_file(),
        actions: Some((db_install, db_uninstall)),
        settings: false,
        bulk: false, // changes system behaviour: only on request, never as part of "install everything"
    },
];

static BUSY: AtomicBool = AtomicBool::new(false);
static JOB: AtomicUsize = AtomicUsize::new(usize::MAX); // what BUSY is working on: plugin index, or PLUGINS.len() = rollback
static INSTALLED: [AtomicBool; PLUGINS.len()] = [const { AtomicBool::new(false) }; PLUGINS.len()];
fn refresh() {
    for (p, f) in PLUGINS.iter().zip(&INSTALLED) {
        f.store((p.installed)(), Relaxed);
    }
}
// Initialized when the window opens. Refreshing installed state preserves the user's checkbox choices.
static SELECTED: [AtomicBool; PLUGINS.len()] = [const { AtomicBool::new(false) }; PLUGINS.len()];
static MSG: Mutex<(String, bool)> = Mutex::new((String::new(), true));
thread_local! { static SETTINGS: Cell<Option<usize>> = const { Cell::new(None) }; } // plugin whose settings panel is open
thread_local! { static HOVER: Cell<Option<usize>> = const { Cell::new(None) }; }

fn main() {
    update::hold_self();
    let args: Vec<String> = env::args().skip(1).collect();
    if !args.is_empty() {
        std::process::exit(cli(&args));
    }
    refresh();
    reset_selection();
    unsafe {
        let (mut token, mut input): (usize, GdiplusStartupInput) = (0, zeroed());
        input.GdiplusVersion = 1;
        GdiplusStartup(&mut token, &input, null_mut());
        let hi = GetModuleHandleW(null());
        let cls = wide("WinRust");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: hi,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: cls.as_ptr(),
            ..zeroed()
        };
        RegisterClassW(&wc);
        let s = ui::scale();
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let (w, h) = ((WIN_W * s) as i32, (WIN_H * s) as i32);
        winrust_common::frame::FIXED.set(true);
        let title = wide("WinRust");
        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            w,
            h,
            null_mut(),
            null_mut(),
            hi,
            null(),
        );
        winrust_common::frame::init(hwnd);
        // the frame Windows keeps at the sides and the bottom comes on top; in the middle of the work area
        let (mut c, mut o, mut wa): (RECT, RECT, RECT) = (zeroed(), zeroed(), zeroed());
        GetClientRect(hwnd, &mut c);
        GetWindowRect(hwnd, &mut o);
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut _, 0);
        let (ow, oh) = (w + (o.right - o.left) - c.right, h + (o.bottom - o.top) - c.bottom);
        SetWindowPos(
            hwnd,
            null_mut(),
            (wa.left + wa.right - ow) / 2,
            ((wa.top + wa.bottom - oh) / 2).max(wa.top),
            ow,
            oh,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        DwmSetWindowAttribute(hwnd, 20, &(!ui::light() as i32) as *const i32 as *const _, 4); // the frame's dark or light look
        if let Some(page) = env::var("WINRUST_LOOK").ok().and_then(|v| v.parse().ok()) {
            ui::sample(page);
        }
        ShowWindow(hwnd, SW_SHOWNORMAL);
        let mut m: MSG = zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Modules page of rust-settings shows `modules::LIST` and hands its names to the command line.
    #[test]
    fn the_shared_list_is_the_installers_table() {
        assert_eq!(PLUGINS.len(), modules::LIST.len());
        for (p, m) in PLUGINS.iter().zip(modules::LIST) {
            assert_eq!((p.name, p.bulk), (m.name, !m.extra));
            assert!(!p.warn().is_empty() && !modules::what(p.name).is_empty() && modules::label(p.name) != "WinRust");
        }
        let dirs = [
            prog_dir(),
            tm_dir(),
            bar_dir(),
            rx_dir(),
            wz_dir(),
            pv_dir(),
            st_dir(),
            files_dir(),
            cn_dir(),
            wt_dir(),
            db_dir(),
        ];
        for (d, m) in dirs.iter().zip(modules::LIST) {
            assert_eq!(program_files().join(m.exe).parent(), Some(d.as_path()), "{}", m.name);
        }
    }
}
