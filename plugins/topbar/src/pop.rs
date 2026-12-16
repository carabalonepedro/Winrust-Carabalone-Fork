//! Start's own small menu, drawn inside its panel: what to do with an app (a right click), what to do with the PC (the
//! power button), and the question before an app is uninstalled. A child of `fly`: it uses its drawing and its state.
use super::*;
use winrust_common::uninstall;

#[derive(Clone, PartialEq, Debug)]
enum Do {
    Open,
    Admin,
    Reveal,
    Pin,
    Ask,  // look for the app's uninstaller
    Yes,  // the question is answered: remove it
    No,   // close the menu
    List, // Settings' list of installed programs
    Power(u8),
}

#[derive(Clone)]
struct Item {
    glyph: &'static str,
    label: String,
    what: Do,
    danger: bool,
}

#[derive(Clone)]
struct Menu {
    app: Option<AppEntry>,
    head: String, // the question, "" for a plain menu
    items: Vec<Item>,
    at: POINT, // top left, px
    w: i32,    // logical px
    t0: u64,
}

/// What an uninstall would remove.
enum Found {
    Classic(Box<uninstall::Program>),
    Store(String), // the package's full name
    Nothing,
}

thread_local! {
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
    static TARGET: RefCell<Option<Found>> = const { RefCell::new(None) }; // what "Yes" removes
    static ASKED: Cell<u64> = const { Cell::new(0) }; // the search that is waited for; another one's answer is dropped
}
static FOUND: Mutex<Option<(u64, Found)>> = Mutex::new(None);
const ROW: i32 = 36;
const HEAD: i32 = 40;
const PAD: i32 = 6;

fn item(glyph: &'static str, label: &str, what: Do) -> Item {
    Item { glyph, label: label.into(), what, danger: false }
}

fn uninstall_item(what: Do) -> Item {
    let label = t!("Удалить", "Uninstall", ja: "アンインストール", pt: "Desinstalar", zh: "卸载", es: "Desinstalar", de: "Deinstallieren", fr: "Désinstaller", tr: "Kaldır", tw: "解除安裝", ko: "제거");
    Item { danger: true, ..item("\u{E74D}", label, what) }
}

pub(super) fn open() -> bool {
    MENU.with_borrow(|m| m.is_some())
}

/// true = there was a menu to close.
pub(super) fn close() -> bool {
    ASKED.set(0);
    TARGET.set(None);
    MENU.take().is_some()
}

fn head_h(m: &Menu) -> i32 {
    if m.head.is_empty() { 0 } else { HEAD }
}

fn height(m: &Menu) -> i32 {
    2 * PAD + head_h(m) + ROW * m.items.len() as i32
}

/// Shows the menu with its corner at `at` (px in the panel), moved to lie inside the panel.
fn show(app: Option<AppEntry>, head: String, items: Vec<Item>, at: POINT) {
    let row = items.iter().map(|i| text_w(&i.label, 14, 400) + 68).max().unwrap_or(0);
    let wide = row.max(text_w(&head, 14, 600) + 32).clamp(200, 420);
    let mut m = Menu { app, head, items, at, w: wide, t0: unsafe { now_ms() } };
    let (w, h) = size(Kind::Start);
    m.at.x = at.x.min(sc(w - m.w - 8)).max(sc(8));
    m.at.y = at.y.min(sc(h - height(&m) - 8)).max(sc(8));
    MENU.set(Some(m));
}

pub(super) fn rects() -> Vec<(RECT, Act)> {
    MENU.with_borrow(|m| {
        let Some(m) = m else { return vec![] };
        let top = m.at.y + sc(PAD + head_h(m));
        (0..m.items.len() as i32)
            .map(|j| {
                let rc = RECT {
                    left: m.at.x + sc(PAD),
                    top: top + sc(ROW * j),
                    right: m.at.x + sc(m.w - PAD),
                    bottom: top + sc(ROW * (j + 1)),
                };
                (rc, Act::Pop(j as u8))
            })
            .collect()
    })
}

pub(super) fn power(button: RECT) {
    let items = vec![
        item(
            "\u{E72E}",
            t!("Заблокировать", "Lock", ja: "ロック", pt: "Bloquear", zh: "锁定", es: "Bloquear", de: "Sperren", fr: "Verrouiller", tr: "Kilitle", tw: "鎖定"),
            Do::Power(0),
        ),
        item(
            "\u{E708}",
            t!("Спящий режим", "Sleep", ja: "スリープ", pt: "Suspender", zh: "睡眠", es: "Suspender", de: "Energie sparen", fr: "Mettre en veille", tr: "Uyku", tw: "睡眠"),
            Do::Power(1),
        ),
        item(
            "\u{E777}",
            t!("Перезагрузить", "Restart", ja: "再起動", pt: "Reiniciar", zh: "重启", es: "Reiniciar", de: "Neu starten", fr: "Redémarrer", tr: "Yeniden başlat", tw: "重新啟動"),
            Do::Power(2),
        ),
        item(
            "\u{E7E8}",
            t!("Завершить работу", "Shut down", ja: "シャットダウン", pt: "Desligar", zh: "关机", es: "Apagar", de: "Herunterfahren", fr: "Arrêter", tr: "Kapat", tw: "關機"),
            Do::Power(3),
        ),
    ];
    let h = sc(2 * PAD + ROW * items.len() as i32);
    show(None, String::new(), items, POINT { x: button.right, y: button.top - h - sc(8) });
}

pub(super) unsafe fn app(i: usize, x: i32, y: i32) {
    let Some(app) = filtered().get(i).and_then(|&ai| APPS.lock().unwrap().get(ai).cloned()) else { return };
    if app.is_group {
        return;
    }
    let program = matches!(app.kind, What::App | What::Exe);
    let mut v = vec![item(
        "\u{E8A7}",
        t!("Открыть", "Open", ja: "開く", pt: "Abrir", zh: "打开", es: "Abrir", de: "Öffnen", fr: "Ouvrir", tr: "Aç", tw: "開啟", ko: "열기"),
        Do::Open,
    )];
    if program {
        if can_elevate(&app.path_str) {
            v.push(item(
                "\u{E7EF}",
                t!("Запуск от имени администратора", "Run as administrator", ja: "管理者として実行", pt: "Executar como administrador", zh: "以管理员身份运行", es: "Ejecutar como administrador", de: "Als Administrator ausführen", fr: "Exécuter en tant qu’administrateur", tr: "Yönetici olarak çalıştır", tw: "以系統管理員身分執行", ko: "관리자 권한으로 실행"),
                Do::Admin,
            ));
        }
        let (glyph, label) = if start_pinned(&app.path_str) {
            (
                "\u{E77A}",
                t!("Убрать из Пуска", "Remove from Start", ja: "スタートから削除", pt: "Remover do Iniciar", zh: "从开始菜单移除", es: "Quitar de Inicio", de: "Aus Start entfernen", fr: "Retirer de Démarrer", tr: "Başlat'tan kaldır", tw: "從開始功能表移除"),
            )
        } else {
            (
                "\u{E718}",
                t!("Добавить в Пуск", "Add to Start", ja: "スタートに追加", pt: "Adicionar ao Iniciar", zh: "添加到开始菜单", es: "Agregar a Inicio", de: "Zu Start hinzufügen", fr: "Ajouter à Démarrer", tr: "Başlat'a ekle", tw: "新增至開始功能表", ko: "시작 메뉴에 추가"),
            )
        };
        v.push(item(glyph, label, Do::Pin));
    }
    // Store apps and pages of Settings have no file to show
    if !app.is_store && app.kind != What::Setting {
        v.push(item(
            "\u{E838}",
            t!("Расположение файла", "Open file location", ja: "ファイルの場所を開く", pt: "Abrir local do arquivo", zh: "打开文件所在位置", es: "Abrir ubicación del archivo", de: "Dateispeicherort öffnen", fr: "Ouvrir l’emplacement du fichier", tr: "Dosya konumunu aç", tw: "開啟檔案位置"),
            Do::Reveal,
        ));
    }
    if program {
        v.push(uninstall_item(Do::Ask));
    }
    show(Some(app), String::new(), v, POINT { x, y });
}

/// The package family of a Store app's address; None for a file or a classic program the shell lists by name.
fn family(path: &str) -> Option<&str> {
    Some(path.strip_prefix(STORE)?.split_once('!')?.0)
}

/// A Store app can be raised only when it is an ordinary program in a package ("full trust"): the others run in a sandbox.
unsafe fn can_elevate(path: &str) -> bool {
    let Some(family) = family(path) else { return true };
    crate::packages(family)
        .first()
        .and_then(|full| crate::package_dir(full))
        .and_then(|d| std::fs::read_to_string(d.join("AppxManifest.xml")).ok())
        .is_some_and(|x| x.contains("Windows.FullTrustApplication") || x.contains("\"mediumIL\""))
}

/// Looks for what removes the app, away from the window's thread; `found` gets the answer.
fn ask(hw: HWND, app: AppEntry) {
    static N: AtomicU64 = AtomicU64::new(0);
    let id = N.fetch_add(1, Relaxed) + 1;
    ASKED.set(id);
    let hw = hw as isize;
    std::thread::spawn(move || unsafe {
        let found = look(&app);
        *FOUND.lock().unwrap() = Some((id, found));
        PostMessageW(hw as HWND, WM_APP_FOUND, 0, 0);
    });
}

unsafe fn look(app: &AppEntry) -> Found {
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let target = if app.path_str.to_lowercase().ends_with(".lnk") {
        crate::lnk_target(&app.path)
    } else if app.is_store {
        String::new()
    } else {
        app.path_str.clone()
    };
    if let Some(f) = family(&app.path_str).map(str::to_string).or_else(|| crate::msix_family(&target).map(|f| f.0)) {
        return crate::packages(&f).into_iter().next().map_or(Found::Nothing, Found::Store);
    }
    match uninstall::find(&uninstall::programs(), &app.name, &target) {
        Some(p) => Found::Classic(Box::new(p.clone())),
        None => Found::Nothing,
    }
}

/// The search is over: the menu turns into the question, or says that there is no uninstaller.
pub(super) fn found() {
    let Some((id, found)) = FOUND.lock().unwrap().take() else { return };
    if id != ASKED.get() {
        return; // closed meanwhile
    }
    let Some((app, at)) = MENU.with_borrow(|m| m.as_ref().and_then(|m| Some((m.app.clone()?, m.at)))) else { return };
    let name = match &found {
        Found::Classic(p) => p.name.clone(),
        _ => app.name.clone(),
    };
    let cancel = item(
        "\u{E711}",
        t!("Отмена", "Cancel", ja: "キャンセル", pt: "Cancelar", zh: "取消", es: "Cancelar", de: "Abbrechen", fr: "Annuler", tr: "İptal", tw: "取消", ko: "취소"),
        Do::No,
    );
    let (head, first) = if matches!(found, Found::Nothing) {
        let list = t!("Список программ", "Installed programs", ja: "インストール済みのプログラム", pt: "Ver programas instalados", zh: "已安装的程序", es: "Programas instalados", de: "Installierte Programme", fr: "Programmes installés", tr: "Yüklü programlar", tw: "已安裝的程式");
        (
            tf!("У «{name}» нет удаления", "“{name}” has no uninstaller", ja: "「{name}」のアンインストーラーがありません", pt: "“{name}” não tem desinstalador", zh: "“{name}”没有卸载程序", es: "«{name}» no tiene desinstalador", de: "„{name}“ hat kein Deinstallationsprogramm", fr: "« {name} » n’a pas de désinstalleur", tr: "\"{name}\" için kaldırıcı yok", tw: "「{name}」沒有解除安裝程式"),
            item("\u{E71D}", list, Do::List),
        )
    } else {
        (
            tf!("Удалить «{name}»?", "Uninstall “{name}”?", ja: "「{name}」をアンインストールしますか?", pt: "Desinstalar “{name}”?", zh: "卸载“{name}”？", es: "¿Desinstalar «{name}»?", de: "„{name}“ deinstallieren?", fr: "Désinstaller « {name} » ?", tr: "\"{name}\" kaldırılsın mı?", tw: "解除安裝「{name}」？"),
            uninstall_item(Do::Yes),
        )
    };
    TARGET.set(Some(found));
    show(Some(app), head, vec![first, cancel], at);
}

/// Removes it on a thread of its own: a Store app takes seconds, and the question of UAC waits for the user.
unsafe fn remove(name: String, what: Found) {
    AllowSetForegroundWindow(u32::MAX); // the uninstaller comes to the front: the click was ours
    std::thread::spawn(move || {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let ok = match what {
            Found::Classic(p) => uninstall::start(&p),
            Found::Store(full) => remove_package(&full),
            Found::Nothing => true,
        };
        LAST_APPS_LOAD.store(0, Relaxed); // the next opening reads the list again
        if !ok {
            let t = tf!("Не удалось удалить «{name}»", "Could not uninstall “{name}”", ja: "「{name}」をアンインストールできませんでした", pt: "Não foi possível desinstalar “{name}”", zh: "无法卸载“{name}”", es: "No se pudo desinstalar «{name}»", de: "„{name}“ konnte nicht deinstalliert werden", fr: "Impossible de désinstaller « {name} »", tr: "\"{name}\" kaldırılamadı", tw: "無法解除安裝「{name}」");
            let flags = MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND;
            MessageBoxW(null_mut(), wide(&t).as_ptr(), wide("WinRust").as_ptr(), flags);
        }
    });
}

fn remove_package(full: &str) -> bool {
    windows::Management::Deployment::PackageManager::new()
        .and_then(|m| m.RemovePackageAsync(&windows::core::HSTRING::from(full)))
        .and_then(|op| op.join())
        .is_ok_and(|r| r.ExtendedErrorCode().is_ok_and(|c| c.is_ok()))
}

pub(super) unsafe fn run(hw: HWND, j: usize) {
    let hit = MENU.with_borrow(|m| m.as_ref().and_then(|m| Some((m.app.clone(), m.items.get(j)?.what.clone()))));
    let Some((app, what)) = hit else { return };
    if what == Do::Ask {
        if let Some(a) = app {
            ask(hw, a); // the menu stays until the answer, some milliseconds
        }
        return;
    }
    let target = TARGET.take();
    close();
    match (what, app) {
        (Do::Power(p), _) => {
            super::close();
            super::power(p);
        }
        (Do::List, _) => {
            crate::open(&wide("ms-settings:appsfeatures"));
            super::close();
        }
        (Do::Open, Some(a)) => {
            if a.is_store {
                bump_name(&a.name); // open() counts only .lnk files
            }
            crate::open(&a.path);
            super::close();
        }
        (Do::Admin, Some(a)) => {
            super::close();
            AllowSetForegroundWindow(u32::MAX);
            std::thread::spawn(move || {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                ShellExecuteW(null_mut(), wide("runas").as_ptr(), a.path.as_ptr(), null(), null(), SW_SHOWNORMAL);
            });
        }
        (Do::Reveal, Some(a)) => {
            winrust_common::reveal(&a.path_str);
            super::close();
        }
        (Do::Pin, Some(a)) => start_toggle(&a.path_str), // the panel stays: its list just changed
        (Do::Yes, Some(a)) => {
            super::close();
            if let Some(t) = target {
                remove(a.name, t);
            }
        }
        _ => {}
    }
}

/// A right click on "Restart" offers the other ways to restart.
pub(super) fn is_restart(j: usize) -> bool {
    MENU.with_borrow(|m| m.as_ref().and_then(|m| m.items.get(j)).is_some_and(|i| i.what == Do::Power(2)))
}

/// The menu unfolds from where it was opened, over the rest of the panel.
pub(super) unsafe fn paint(dc: HDC, over: Option<Act>) {
    let Some(m) = MENU.with_borrow(|m| m.clone()) else { return };
    let t = motion::enter(motion::progress(m.t0, 0.0, motion::MEDIUM));
    if t < 1.0 {
        BUSY.set(true);
    }
    let full = sc(height(&m));
    let mr = RECT {
        left: m.at.x,
        top: m.at.y,
        right: m.at.x + sc(m.w),
        bottom: m.at.y + (full as f32 * (0.6 + 0.4 * t)) as i32,
    };
    let tok = winrust_common::style::tok();
    let light = style().light();
    // one step above the panel, so that the menu stands out from it
    let base = if light { tok.menu } else { mix(tok.menu, pal().text, 0.05) };
    let shade = RECT { left: mr.left - 1, top: mr.top + sc(2), right: mr.right + 1, bottom: mr.bottom + sc(3) };
    fill(dc, shade, mix(pal().bg, 0, if light { 0.10 } else { 0.4 }), sc(18));
    fill(dc, mr, mix(base, pal().text, 0.12), sc(16));
    fill(dc, inset(mr, 1), base, sc(16));
    if !m.head.is_empty() {
        SelectObject(dc, fnt(14, 600, false));
        let top = mr.top + sc(PAD);
        let rc = RECT { left: mr.left + sc(16), top, right: mr.right - sc(12), bottom: top + sc(HEAD) };
        text(dc, &m.head, rc, pal().text, DT_LEFT | DT_END_ELLIPSIS);
    }
    for ((rc, a), it) in rects().into_iter().zip(&m.items) {
        if rc.bottom > mr.bottom {
            break; // still unfolding
        }
        let on = if it.danger { mix(base, bad(), 0.14) } else { mix(base, pal().text, 0.08) };
        glow(dc, rc.top * 4096 + rc.left + 1_000_000, over == Some(a), rc, base, on, sc(12));
        let (ink, icon) = if it.danger { (bad(), bad()) } else { (pal().text, pal().dim) };
        SelectObject(dc, fnt(16, 400, true));
        text(dc, it.glyph, RECT { left: rc.left + sc(6), right: rc.left + sc(38), ..rc }, icon, DT_CENTER);
        SelectObject(dc, fnt(14, 400, false));
        let lr = RECT { left: rc.left + sc(44), right: rc.right - sc(8), ..rc };
        text(dc, &it.label, lr, ink, DT_LEFT | DT_END_ELLIPSIS);
    }
}
