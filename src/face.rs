//! What each program is called in the window, its logo, and the landscape behind the steps.
use crate::ui::{Box4, argb, lerp};
use crate::*;
use windows_sys::Win32::Graphics::GdiPlus::*;

/// The name people read (the table's names are what the command line takes).
pub(crate) fn label(name: &str) -> &'static str {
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
pub(crate) fn what(name: &str) -> &'static str {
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
        "wintools" => {
            t!("Блокнот, калькулятор и ещё шесть", "Notepad, Calculator and six more", pt: "Bloco de Notas, Calculadora e mais seis", es: "Bloc de notas, Calculadora y seis más")
        }
        "debloat" => {
            t!("Отключает рекламу и телеметрию. Обратимо", "Turns off ads and telemetry. Can be undone", pt: "Desliga anúncios e telemetria. Dá para desfazer", es: "Apaga anuncios y telemetría. Se puede deshacer")
        }
        _ => "",
    }
}

fn ico(name: &str) -> &'static [u8] {
    match name {
        "topbar" => include_bytes!("../plugins/topbar/app.ico"),
        "rust-explorer" | "rust-explorer-app" => include_bytes!("../plugins/rust-explorer/app.ico"),
        "rust-search" => include_bytes!("../plugins/rust-search/app.ico"),
        "rtaskmgr-win32" => include_bytes!("../plugins/rtaskmgr-win32/app.ico"),
        "rust-settings" => include_bytes!("../plugins/rust-settings/app.ico"),
        "photoview" => include_bytes!("../plugins/photoview/app.ico"),
        "wiztree" => include_bytes!("../plugins/wiztree/app.ico"),
        "wintools" => include_bytes!("../plugins/wintools/icons/notepad.ico"),
        "debloat" => include_bytes!("../plugins/debloat/app.ico"),
        _ => include_bytes!("../app.ico"),
    }
}

/// The pixels of an .ico frame that is stored plainly (BGRA, bottom row first): (side, pixels). The frame closest to `want`, not smaller if there is one.
fn frame_of(ico: &'static [u8], want: i32) -> Option<(i32, &'static [u8])> {
    let n = u16::from_le_bytes(ico.get(4..6)?.try_into().ok()?) as usize;
    let u = |at: usize| ico.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let mut best: Option<(i32, &[u8])> = None;
    for i in 0..n {
        let e = 6 + 16 * i;
        let (side, at) = (*ico.get(e)? as i32, u(e + 12)?);
        if side == 0 || u(at)? != 40 {
            continue;
        } // the big frames are PNG
        let px = ico.get(at + 40..at + 40 + (side * side * 4) as usize)?;
        if best.is_none_or(|(b, _)| if b < want { side > b } else { side >= want && side < b }) {
            best = Some((side, px));
        }
    }
    best
}

/// The program's logo, `b` in device px.
pub(crate) unsafe fn logo(g: *mut GpGraphics, name: &str, x: i32, y: i32, side: i32) {
    let Some((n, px)) = frame_of(ico(name), side) else { return };
    let mut img = null_mut();
    let last = px.as_ptr().add(((n - 1) * n * 4) as usize);
    if GdipCreateBitmapFromScan0(n, n, -n * 4, 0x26200A /* PixelFormat32bppARGB */, last, &mut img) != 0 {
        return;
    }
    GdipSetInterpolationMode(g, 7); // high quality bicubic
    GdipSetPixelOffsetMode(g, 4); // half: no faded edge
    GdipDrawImageRectI(g, img.cast(), x, y, side, side);
    GdipSetPixelOffsetMode(g, 0);
    GdipDisposeImage(img.cast());
}

/// The done page's tick, drawn `k` (0..1) of the way. `b` in logical px, `s` px per logical px.
pub(crate) unsafe fn tick(g: *mut GpGraphics, b: Box4, s: f32, color: u32, k: f32) {
    let u = (b[2] - b[0]) / 64.0;
    let at = |x: f32, y: f32| ((b[0] + x * u) * s, (b[1] + y * u) * s);
    let (p, q, r) = (at(22.0, 33.0), at(29.0, 40.0), at(43.0, 25.0));
    let mut pen = null_mut();
    GdipCreatePen1(argb(color, 255), 3.0 * u * s, UnitPixel, &mut pen);
    GdipSetPenStartCap(pen, LineCapRound);
    GdipSetPenEndCap(pen, LineCapRound);
    let mix = |a: (f32, f32), b: (f32, f32), t: f32| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    let (one, two) = ((k / 0.33).min(1.0), ((k - 0.33) / 0.67).max(0.0));
    if one > 0.0 {
        let e = mix(p, q, one);
        GdipDrawLine(g, pen, p.0, p.1, e.0, e.1);
    }
    if two > 0.0 {
        let e = mix(q, r, two);
        GdipDrawLine(g, pen, q.0, q.1, e.0, e.1);
    }
    GdipDeletePen(pen);
}

/// Dusk over hills at the foot of the steps: `w` x `h` logical px, `base` = the side's colour.
pub(crate) unsafe fn landscape(dc: HDC, g: *mut GpGraphics, w: f32, h: f32, s: f32, base: u32, light: bool) {
    let (top, sky, hills): (f32, u32, &[(f32, f32, u32)]) = if light {
        (
            h - 200.0,
            rgb(0xD6, 0xDB, 0xDB),
            &[
                (118.0, 140.0, rgb(0xC3, 0xCA, 0xCA)),
                (83.0, 105.0, rgb(0xA3, 0xAD, 0xAE)),
                (44.0, 67.0, rgb(0x86, 0x92, 0x95)),
            ],
        )
    } else {
        (h - 240.0, rgb(0x6E, 0x5B, 0x50), &[(83.0, 105.0, rgb(0x49, 0x3D, 0x38)), (44.0, 67.0, rgb(0x2E, 0x27, 0x25))])
    };
    let (y0, y1) = ((top * s) as i32, ((h - hills[0].0) * s) as i32);
    for y in y0..y1 + (8.0 * s) as i32 {
        let b = CreateSolidBrush(lerp(base, sky, ((y - y0) as f32 / (y1 - y0) as f32).min(1.0)));
        FillRect(dc, &RECT { left: 0, top: y, right: (w * s).round() as i32, bottom: y + 1 }, b);
        DeleteObject(b);
    }
    for &(a, b, c) in hills {
        let (l, r, w, h) = ((h - a) * s, (h - b) * s, (w * s).round(), h * s);
        let mut path = null_mut();
        GdipCreatePath(FillModeAlternate, &mut path);
        GdipAddPathBezier(path, 0.0, l, w * 0.52, l + 10.0 * s, w * 0.5, r, w, r);
        GdipAddPathLine(path, w, r, w, h + 1.0);
        GdipAddPathLine(path, w, h + 1.0, 0.0, h + 1.0);
        GdipClosePathFigure(path);
        let mut br = null_mut();
        GdipCreateSolidFill(argb(c, 255), &mut br);
        // half a pixel of smoothing would leak past the right edge into the page
        GdipSetClipRectI(g, 0, 0, w as i32, h as i32 + 1, CombineModeReplace);
        GdipFillPath(g, br.cast(), path);
        GdipResetClip(g);
        GdipDeleteBrush(br.cast());
        GdipDeletePath(path);
    }
}
