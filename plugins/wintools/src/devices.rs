//! Devices grouped by class (absent ones too on request), problem codes, enable/disable, rescan, and Windows' own
//! driver update, rollback and removal. Changes need administrator.
use crate::{draw, gui::*, theme};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{Devices::DeviceAndDriverInstallation::*, Graphics::Gdi::*};
use winrust_common::{style, t, tf};

/// Disabling one of these can leave no screen, disk or input to undo it with.
const PROTECTED: [&str; 11] = [
    "system",
    "computer",
    "diskdrive",
    "display",
    "keyboard",
    "mouse",
    "hidclass",
    "hdc",
    "scsiadapter",
    "volume",
    "processor",
];

/// The icon of a device class (its name in the registry, the same in every language).
const GLYPHS: [(&str, &str); 21] = [
    ("", "\u{E950}"),
    ("media", "\u{E767}"),
    ("audioendpoint", "\u{E720}"),
    ("bluetooth", "\u{E702}"),
    ("display", "\u{E7F4}"),
    ("monitor", "\u{E7F4}"),
    ("net", "\u{E774}"),
    ("usb", "\u{E88E}"),
    ("usbdevice", "\u{E88E}"),
    ("keyboard", "\u{E765}"),
    ("mouse", "\u{E962}"),
    ("hidclass", "\u{E7FC}"),
    ("diskdrive", "\u{EDA2}"),
    ("volume", "\u{EDA2}"),
    ("cdrom", "\u{E958}"),
    ("image", "\u{E722}"),
    ("camera", "\u{E722}"),
    ("printer", "\u{E749}"),
    ("printqueue", "\u{E749}"),
    ("battery", "\u{E83F}"),
    ("system", "\u{E770}"),
];

/// Where the class stands in `GLYPHS`.
fn class_glyph(class: &str) -> usize {
    GLYPHS.iter().position(|g| g.0.eq_ignore_ascii_case(class)).unwrap_or(0)
}

/// A device node carries its index, a class node -1 - its place in `GLYPHS`.
fn glyph(param: isize) -> &'static str {
    let i = if param < 0 {
        (-1 - param) as usize
    } else {
        DEVS.with_borrow(|v| v.get(param as usize).map_or(0, |d| class_glyph(&d.class)))
    };
    GLYPHS.get(i).map_or("", |g| g.1)
}

#[derive(Clone)]
struct Dev {
    data: SP_DEVINFO_DATA,
    name: String,
    class: String,
    group: String, // the class in the language of Windows
    maker: String,
    hwid: String,
    problem: u32,
    absent: bool,
}

thread_local! {
    static DEVS: RefCell<Vec<Dev>> = const { RefCell::new(Vec::new()) };
    static SET: Cell<HDEVINFO> = const { Cell::new(0 as HDEVINFO) };
    static CTL: Cell<[isize; 2]> = const { Cell::new([0; 2]) }; // tree, search
    static FACTS: RefCell<Vec<(&'static str, String)>> = const { RefCell::new(Vec::new()) }; // of the shown device
    static HIDDEN: Cell<bool> = const { Cell::new(false) };
}

fn ctl_h(i: usize) -> HWND {
    CTL.get()[i] as HWND
}

fn property(set: HDEVINFO, d: &SP_DEVINFO_DATA, what: u32) -> String {
    let mut b = [0u16; 512];
    let ok =
        unsafe { SetupDiGetDeviceRegistryPropertyW(set, d, what, null_mut(), b.as_mut_ptr().cast(), 1022, null_mut()) }
            != 0;
    if ok { from_w(&b) } else { String::new() } // a multi-string gives its first line
}

/// A driver property of the device as raw bytes; `pid` in DEVPKEY_Device_Driver*.
fn driver_property(d: &SP_DEVINFO_DATA, pid: u32) -> Vec<u8> {
    let key = DEVPROPKEY { fmtid: windows_sys::core::GUID::from_u128(0xa8b865dd_2e3d_4094_ad97_e593a70c75d6), pid };
    let (mut b, mut kind, mut used) = (vec![0u8; 1024], 0, 0);
    let ok = unsafe {
        SetupDiGetDevicePropertyW(SET.get(), d, &key, &mut kind, b.as_mut_ptr(), b.len() as u32, &mut used, 0)
    } != 0;
    b.truncate(if ok { used as usize } else { 0 });
    b
}

fn driver_text(d: &SP_DEVINFO_DATA, pid: u32) -> String {
    from_w(&driver_property(d, pid).as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>())
}

/// The date of the driver, written the way Windows is set to.
fn driver_date(d: &SP_DEVINFO_DATA) -> String {
    let Ok(b) = <[u8; 8]>::try_from(driver_property(d, 2)) else { return String::new() };
    let n = u64::from_le_bytes(b);
    let ft = FILETIME { dwLowDateTime: n as u32, dwHighDateTime: (n >> 32) as u32 };
    let mut out = [0u16; 64];
    unsafe {
        let mut st: SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::Time::FileTimeToSystemTime(&ft, &mut st);
        let (short, len) = (windows_sys::Win32::Globalization::DATE_SHORTDATE, out.len() as i32);
        windows_sys::Win32::Globalization::GetDateFormatEx(null(), short, &st, null(), out.as_mut_ptr(), len, null());
    }
    from_w(&out)
}

/// Reads the devices anew; the selected one stays selected.
fn load() {
    let was = selected_dev().map(|d| d.data.DevInst);
    if SET.get() != 0 as HDEVINFO {
        unsafe { SetupDiDestroyDeviceInfoList(SET.get()) };
    }
    let present = if HIDDEN.get() { 0 } else { DIGCF_PRESENT };
    let set = unsafe { SetupDiGetClassDevsW(null(), null(), null_mut(), DIGCF_ALLCLASSES | present) };
    SET.set(set);
    let mut devs = vec![];
    for i in 0.. {
        let mut d: SP_DEVINFO_DATA = unsafe { std::mem::zeroed() };
        d.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
        if unsafe { SetupDiEnumDeviceInfo(set, i, &mut d) } == 0 {
            break;
        }
        let mut name = property(set, &d, SPDRP_FRIENDLYNAME);
        if name.is_empty() {
            name = property(set, &d, SPDRP_DEVICEDESC);
        }
        let (mut status, mut problem) = (0, 0);
        // no status at all = the device is not there now
        let absent = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, d.DevInst, 0) } != 0;
        if absent || status & DN_HAS_PROBLEM == 0 {
            problem = 0;
        }
        let mut b = [0u16; 256];
        let ok = unsafe { SetupDiGetClassDescriptionW(&d.ClassGuid, b.as_mut_ptr(), 256, null_mut()) } != 0;
        let other = || t!("Другие устройства", "Other devices", pt: "Outros dispositivos").into();
        devs.push(Dev {
            data: d,
            name,
            class: property(set, &d, SPDRP_CLASS),
            group: if ok { from_w(&b) } else { other() },
            maker: property(set, &d, SPDRP_MFG),
            hwid: property(set, &d, SPDRP_HARDWAREID),
            problem,
            absent,
        });
    }
    DEVS.set(devs);
    fill(was);
}

/// The tree of what matches the search; selects the device `pick`, or the first one with a problem.
fn fill(pick: Option<u32>) {
    let tree = ctl_h(0);
    let needle = text(ctl_h(1)).to_lowercase();
    let devs = DEVS.with_borrow(Clone::clone);
    send(tree, WM_SETREDRAW, 0, 0);
    send(tree, TVM_DELETEITEM, 0, TVI_ROOT);
    let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, d) in devs.iter().enumerate() {
        let hit = [&d.name, &d.group, &d.maker].iter().any(|s| s.to_lowercase().contains(&needle));
        if hit {
            groups.entry(&d.group).or_default().push(i);
        }
    }
    let (mut first, mut kept) = (0, 0);
    for (class, mut ids) in groups {
        ids.sort_by_key(|&i| devs[i].name.to_lowercase());
        let top = node(tree, 0, class, -1 - class_glyph(&devs[ids[0]].class) as isize, true);
        let mut open = !needle.is_empty();
        for i in ids {
            let d = &devs[i];
            let label = match (d.absent, d.problem) {
                (true, _) => format!("{} ({})", d.name, t!("отсутствует", "not connected", pt: "desconectado")),
                (false, 0) => d.name.clone(),
                _ => format!("{}{}", theme::WARNING, d.name),
            };
            let n = node(tree, top, &label, i as isize, false);
            if d.problem != 0 {
                open = true;
                first = if first == 0 { n } else { first };
            }
            if pick == Some(d.data.DevInst) {
                kept = n;
            }
        }
        if open {
            expand(tree, top);
        }
    }
    send(tree, WM_SETREDRAW, 1, 0);
    let at = if kept != 0 { kept } else { first };
    send(tree, TVM_SELECTITEM, TVGN_CARET as usize, at);
    if at != 0 {
        send(tree, TVM_ENSUREVISIBLE, 0, at);
    }
    redraw(tree);
    describe();
}

fn selected_dev() -> Option<Dev> {
    let item = tree_next(ctl_h(0), TVGN_CARET, 0);
    let i = tree_param(ctl_h(0), item).filter(|&i| i >= 0)? as usize;
    DEVS.with_borrow(|v| v.get(i).cloned())
}

fn problem_text(code: u32) -> String {
    match code {
        0 => t!("Работает нормально", "Working properly", pt: "Funcionando").into(),
        22 => t!("Отключено (код 22)", "Disabled (code 22)", pt: "Desativado").into(),
        28 => t!("Нет драйвера (код 28)", "No driver (code 28)", pt: "Sem driver (código 28)").into(),
        c => tf!("Ошибка, код {c}", "Problem, code {c}", pt: "Com problema, código {c}"),
    }
}

/// How many are in trouble; one switched off on purpose is not.
fn troubled() -> usize {
    DEVS.with_borrow(|v| v.iter().filter(|d| d.problem != 0 && d.problem != 22).count())
}

/// Reads the facts of the selected device and shows its buttons.
fn describe() {
    let d = selected_dev();
    FACTS.set(d.as_ref().map_or(vec![], |d| {
        vec![
            (t!("Изготовитель", "Manufacturer", pt: "Fabricante"), d.maker.clone()),
            (t!("Версия драйвера", "Driver version", pt: "Versão do driver"), driver_text(&d.data, 3)),
            (t!("Дата драйвера", "Driver date", pt: "Data do driver"), driver_date(&d.data)),
            (t!("Файл", "File", pt: "Arquivo"), driver_text(&d.data, 5)),
            (t!("Расположение", "Location", pt: "Local"), property(SET.get(), &d.data, SPDRP_LOCATION_INFORMATION)),
            (t!("Код оборудования", "Hardware ID", pt: "Código do aparelho"), d.hwid.clone()),
        ]
    }));
    let main = unsafe { GetParent(ctl_h(0)) };
    let item = |id: usize| unsafe { GetDlgItem(main, id as i32) };
    for id in ACTIONS {
        show_if(item(id), d.is_some());
    }
    let off = d.is_some_and(|d| d.problem == 22);
    let label = if off {
        t!("Включить", "Enable", pt: "Ativar")
    } else {
        t!("Отключить", "Disable", pt: "Desativar")
    };
    if text(item(ACTIONS[2])) != label {
        set_text(item(ACTIONS[2]), label);
        layout(main);
    }
    redraw(main);
}

const ACTIONS: [usize; 4] = [20, 21, 22, 23]; // update, roll back, switch, remove
const LEFT: i32 = 320;

fn layout(h: HWND) {
    let (_, cy) = client(h);
    let top = theme::head(h) + px(4);
    let item = |id: usize| unsafe { GetDlgItem(h, id as i32) };
    let pad = px(12);
    place_field(ctl_h(1), pad, top, px(LEFT - 24 - 40), px(34));
    place(item(24), px(LEFT - 12 - 34), top, px(34), px(34));
    let y = top + px(if troubled() > 0 { 92 } else { 44 });
    place(ctl_h(0), px(8), y, px(LEFT - 16), cy - y - px(8));
    let mut x = px(LEFT + 24);
    for id in ACTIONS {
        let n = button_width(item(id));
        place(item(id), x, top + px(90 + 6 * 38 + 20), n, px(34));
        x += n + px(8);
    }
}

fn paint(h: HWND, dc: HDC, r: RECT) {
    let (p, t) = (style::pal(), style::tok());
    let top = theme::head(h) + px(4);
    draw::fill(dc, &RECT { left: px(LEFT), right: px(LEFT) + 1, top: theme::head(h), bottom: r.bottom }, p.line);
    let left = DT_LEFT | draw::ONE | DT_END_ELLIPSIS;
    let n = troubled();
    if n > 0 {
        let card = RECT { left: px(12), top: top + px(44), right: px(LEFT - 12), bottom: top + px(84) };
        draw::round(dc, &card, draw::corner(8), p.hover, None);
        draw::glyph(
            dc,
            theme::WARNING,
            RECT { left: card.left + px(12), right: card.left + px(30), ..card },
            t.warn,
            16,
        );
        let s = tf!("С неполадками: {n}", "{n} with a problem", pt: "{n} com problema");
        let at = RECT { left: card.left + px(40), right: card.right - px(8), ..card };
        draw::text(dc, &s, at, p.text, &draw::ui(14, 400), left);
    }
    let x = px(LEFT + 24);
    let Some(d) = selected_dev() else {
        let s = t!("Выберите устройство слева", "Pick a device on the left", pt: "Escolha um dispositivo à esquerda");
        let at = RECT { left: px(LEFT), top, ..r };
        return draw::text(dc, s, at, p.dim, &draw::ui(14, 400), DT_CENTER | draw::ONE);
    };
    let tile = RECT { left: x, top: top + px(8), right: x + px(56), bottom: top + px(64) };
    draw::round(dc, &tile, draw::corner(12), p.hover, None);
    draw::glyph(dc, GLYPHS[class_glyph(&d.class)].1, tile, t.badge, 26);
    let at =
        RECT { left: tile.right + px(16), top: tile.top + px(2), right: r.right - px(20), bottom: tile.top + px(30) };
    draw::text(dc, &d.name, at, p.text, &draw::ui(20, 600), left);
    let state = match d.absent {
        true => t!("Не подключено", "Not connected", pt: "Desconectado").into(),
        false => problem_text(d.problem),
    };
    let ink = match d.problem {
        _ if d.absent => p.dim,
        0 => t.good,
        _ => t.warn,
    };
    let at = RECT { top: tile.top + px(32), bottom: tile.bottom, ..at };
    draw::text(dc, &state, at, ink, &draw::ui(14, 400), left);
    let mut y = top + px(90);
    for (name, value) in FACTS.with_borrow(Clone::clone) {
        let line = RECT { left: x, top: y, right: r.right - px(24), bottom: y + px(38) };
        draw::line(dc, line.left, line.right, y);
        draw::text(dc, name, RECT { right: x + px(150), ..line }, p.dim, &draw::ui(14, 400), left);
        let none = value.is_empty();
        let value = if none { t!("не указано", "not given", pt: "não informado") } else { &value };
        let at = RECT { left: x + px(158), ..line };
        draw::text(dc, value, at, if none { p.dim } else { p.text }, &draw::ui(14, 400), left);
        y += px(38);
    }
}

fn change(h: HWND, enable: bool) {
    let Some(d) = selected_dev() else { return };
    if !enable {
        if PROTECTED.contains(&d.class.to_lowercase().as_str()) {
            return info(
                h,
                t!(
                    "Это устройство нужно самой системе, отключать его здесь нельзя",
                    "Windows needs this device; it cannot be disabled here", pt: "O Windows precisa deste dispositivo; ele não pode ser desativado aqui"),
            );
        }
        if !confirm(h, &tf!("Отключить «{}»?", "Disable '{}'?", pt: "Desativar “{}”?", d.name)) {
            return;
        }
    }
    let mut p: SP_PROPCHANGE_PARAMS = unsafe { std::mem::zeroed() };
    p.ClassInstallHeader = SP_CLASSINSTALL_HEADER {
        cbSize: size_of::<SP_CLASSINSTALL_HEADER>() as u32,
        InstallFunction: DIF_PROPERTYCHANGE,
    };
    p.StateChange = if enable { DICS_ENABLE } else { DICS_DISABLE };
    p.Scope = DICS_FLAG_GLOBAL;
    let ok = unsafe {
        SetupDiSetClassInstallParamsW(
            SET.get(),
            &d.data,
            &p.ClassInstallHeader,
            size_of::<SP_PROPCHANGE_PARAMS>() as u32,
        ) != 0
            && SetupDiCallClassInstaller(DIF_PROPERTYCHANGE, SET.get(), &d.data) != 0
    };
    if ok {
        load();
    } else {
        let code = std::io::Error::last_os_error();
        info(
            h,
            &format!(
                "{code}\n\n{}",
                t!(
                    "Нужны права администратора: кнопка «…».",
                    "Administrator rights are needed: see the … button.",
                    pt: "Precisa de administrador: veja o botão “…”."
                )
            ),
        );
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Driver {
    Update,
    Rollback,
    Uninstall,
}

/// Windows' own driver calls (newdev.dll), so its wizard, checks and restore points apply.
fn driver(h: HWND, what: Driver) {
    let Some(d) = selected_dev() else { return };
    let protected = PROTECTED.contains(&d.class.to_lowercase().as_str()) && !d.absent;
    if what == Driver::Uninstall && protected {
        return info(
            h,
            t!(
                "Это устройство нужно самой системе, удалять его здесь нельзя",
                "Windows needs this device; it cannot be removed here", pt: "O Windows precisa deste dispositivo; ele não pode ser removido aqui"),
        );
    }
    let ask = match what {
        Driver::Update => None,
        Driver::Rollback => Some(
            tf!("Откатить драйвер «{}» к предыдущему?", "Roll '{}' back to its previous driver?", pt: "Voltar “{}” para o driver anterior?", d.name),
        ),
        Driver::Uninstall => Some(
            tf!("Удалить устройство «{}»?", "Remove the device '{}'?", pt: "Desinstalar o dispositivo “{}”?", d.name),
        ),
    };
    if ask.is_some_and(|q| !confirm(h, &q)) {
        return;
    }
    let mut reboot = 0;
    let ok = unsafe {
        match what {
            Driver::Update => DiShowUpdateDevice(h, SET.get(), &d.data, 0, &mut reboot),
            Driver::Rollback => DiRollbackDriver(SET.get(), &d.data, h, 0, &mut reboot),
            Driver::Uninstall => DiUninstallDevice(h, SET.get(), &d.data, 0, &mut reboot),
        }
    } != 0;
    if !ok {
        let code = std::io::Error::last_os_error();
        // the wizard reports "cancelled" when it is just closed
        if code.raw_os_error() != Some(ERROR_CANCELLED as i32) {
            info(
                h,
                &format!(
                    "{code}\n\n{}",
                    t!(
                        "Нужны права администратора: кнопка «…».",
                        "Administrator rights are needed: see the … button.",
                    pt: "Precisa de administrador: veja o botão “…”."
                    )
                ),
            );
        }
        return;
    }
    if reboot != 0 {
        info(
            h,
            t!("Изменения вступят в силу после перезагрузки", "The change takes effect after a restart", pt: "A mudança vale depois de reiniciar"),
        );
    }
    load();
}

fn rescan() {
    let mut root = 0;
    unsafe {
        if CM_Locate_DevNodeW(&mut root, null(), 0) == 0 {
            CM_Reenumerate_DevNode(root, CM_REENUMERATE_SYNCHRONOUS);
        }
    }
    load();
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            theme::own_paint(h, paint);
            let tree = tree(h, 1, glyph);
            let search = field(h, 2, "\u{E721}", t!("Найти устройство", "Find a device", pt: "Buscar dispositivo"));
            CTL.set([tree as isize, search as isize]);
            let labels = [
                (t!("Обновить драйвер", "Update driver", pt: "Atualizar driver"), KIND_ACCENT),
                (t!("Откатить", "Roll back", pt: "Voltar driver"), 0),
                ("", 0),
                (t!("Удалить", "Uninstall", pt: "Desinstalar"), KIND_BAD),
            ];
            for (id, (label, kind)) in ACTIONS.into_iter().zip(labels) {
                button(h, id, label, kind);
            }
            menu_button(
                h,
                24,
                "\u{E712}",
                KIND_FLAT,
                &[
                    (3, t!("Искать новое оборудование", "Scan for hardware changes", pt: "Procurar aparelhos novos")),
                    (4, t!("Обновить\tF5", "Refresh\tF5", pt: "Atualizar\tF5")),
                    (
                        9,
                        t!("Показать или скрыть отсутствующие", "Show or hide absent devices", pt: "Mostrar ou ocultar desconectados"),
                    ),
                    (0, ""),
                    (
                        5,
                        t!("Перезапустить от администратора", "Restart as administrator", pt: "Reabrir como administrador"),
                    ),
                ],
            );
            load();
        }
        WM_SIZE => layout(h),
        WM_NOTIFY => {
            if notification(lp) == (1, TVN_SELCHANGEDW) {
                describe();
            }
        }
        WM_COMMAND if lp != 0 => match (wp & 0xffff, (wp >> 16) as u32) {
            (2, EN_CHANGE) => fill(selected_dev().map(|d| d.data.DevInst)),
            (2, ESC) => set_text(lp as HWND, ""),
            (20, BN_CLICKED) => driver(h, Driver::Update),
            (21, BN_CLICKED) => driver(h, Driver::Rollback),
            (22, BN_CLICKED) => change(h, selected_dev().is_some_and(|d| d.problem == 22)),
            (23, BN_CLICKED) => driver(h, Driver::Uninstall),
            _ => {}
        },
        // menu and keys only: a control with the same id (the path field, the details box) sends WM_COMMAND too
        WM_COMMAND if lp == 0 => match wp & 0xffff {
            3 => rescan(),
            4 => load(),
            5 => elevate(h, "devices"),
            9 => {
                HIDDEN.set(!HIDDEN.get());
                load();
            }
            _ => {}
        },
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

pub fn run() {
    let h = window(
        "wintools-devices",
        t!("Диспетчер устройств", "Device Manager", pt: "Gerenciador de Dispositivos"),
        920,
        620,
        proc,
        MAIN,
        0,
    );
    crate::gui::run(h, &[(false, VK_F5, 4)]);
}
