//! Keys on the left, values on the right. Every change asks or takes explicit input; every delete is backed up to .reg first.
//! HKLM needs "run as administrator" (the File menu restarts elevated).
use crate::{draw, gui::*, regsearch::Search, theme};
use std::cell::{Cell, RefCell};
use std::os::windows::process::CommandExt;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::{
    Graphics::Gdi::*,
    System::Registry::*,
    UI::{
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, SetFocus},
        Shell::IsUserAnAdmin,
    },
};
use winrust_common::{reg, t, tf};

const ROOTS: [(&str, HKEY); 5] = [
    ("HKEY_CLASSES_ROOT", HKEY_CLASSES_ROOT),
    ("HKEY_CURRENT_USER", HKEY_CURRENT_USER),
    ("HKEY_LOCAL_MACHINE", HKEY_LOCAL_MACHINE),
    ("HKEY_USERS", HKEY_USERS),
    ("HKEY_CURRENT_CONFIG", HKEY_CURRENT_CONFIG),
];

thread_local! {
    static TREE: Cell<isize> = const { Cell::new(0) };
    static LIST: Cell<isize> = const { Cell::new(0) };
    static PATH: Cell<isize> = const { Cell::new(0) };
    static SHOWN: RefCell<Vec<(String, u32, Vec<u8>)>> = const { RefCell::new(Vec::new()) };
    static SEARCH: RefCell<Option<Search>> = const { RefCell::new(None) };
    static NEEDLE: RefCell<String> = const { RefCell::new(String::new()) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

const SEARCHED: i32 = 5;
static STOP: AtomicBool = AtomicBool::new(false);
const FOUND: u32 = WM_APP + 1;

fn tree_h() -> HWND {
    TREE.get() as HWND
}
fn list_h() -> HWND {
    LIST.get() as HWND
}

/// The full path of a tree node; the labels are the key names, so no side table is kept.
fn path_of(mut item: HTREEITEM) -> String {
    let mut parts = vec![];
    while item != 0 {
        let mut b = [0u16; 260];
        let mut it: TVITEMW = unsafe { std::mem::zeroed() };
        it.mask = TVIF_TEXT;
        it.hItem = item;
        it.pszText = b.as_mut_ptr();
        it.cchTextMax = b.len() as i32;
        send(tree_h(), TVM_GETITEMW, 0, &mut it as *mut _ as isize);
        parts.push(from_w(&b));
        item = tree_next(tree_h(), TVGN_PARENT, item);
    }
    parts.reverse();
    parts.join("\\")
}

fn current() -> (HTREEITEM, String) {
    let item = tree_next(tree_h(), TVGN_CARET, 0);
    (item, path_of(item))
}

fn split(path: &str) -> Option<(HKEY, Vec<u16>)> {
    let (root, sub) = path.split_once('\\').unwrap_or((path, ""));
    ROOTS.iter().find(|r| r.0 == root).map(|r| (r.1, w(sub)))
}

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn open(path: &str, access: u32) -> Result<Key, u32> {
    let (root, sub) = split(path).ok_or(2u32)?;
    let mut k = null_mut();
    match unsafe { RegOpenKeyExW(root, sub.as_ptr(), 0, access, &mut k) } {
        0 => Ok(Key(k)),
        e => Err(e),
    }
}

/// common::reg knows four roots; HKEY_CURRENT_CONFIG is listed through its HKLM home.
fn readable(path: &str) -> String {
    path.replacen("HKEY_CURRENT_CONFIG", r"HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Hardware Profiles\Current", 1)
}

fn kind(ty: u32) -> &'static str {
    match ty {
        0 => t!("Без типа", "No type", pt: "Sem tipo"),
        1 => t!("Текст", "Text", pt: "Texto"),
        2 => t!("Текст с переменными", "Text with variables", pt: "Texto com variáveis"),
        3 => t!("Двоичные данные", "Binary", pt: "Binário"),
        4 => t!("Число, 32 бита", "Number, 32 bits", pt: "Número, 32 bits"),
        5 => t!("Число, обратный порядок", "Number, big-endian", pt: "Número, ordem invertida"),
        6 => t!("Ссылка", "Link", pt: "Atalho"),
        7 => t!("Несколько строк", "Several lines", pt: "Várias linhas"),
        11 => t!("Число, 64 бита", "Number, 64 bits", pt: "Número, 64 bits"),
        _ => t!("Данные устройства", "Device data", pt: "Dados de dispositivo"),
    }
}

/// What people type for a path: short root names, "Computer\\" in front, stray slashes.
fn full_path(s: &str) -> String {
    let s = s.trim().trim_matches(['\\', '"']).replace('/', "\\");
    let s = match s.split_once('\\') {
        Some((first, rest)) if !first.to_uppercase().starts_with("HK") => rest,
        _ => &s,
    };
    let (root, sub) = s.split_once('\\').map_or((s, None), |(r, s)| (r, Some(s)));
    let root = match root.to_uppercase().as_str() {
        "HKCR" => "HKEY_CLASSES_ROOT".into(),
        "HKCU" => "HKEY_CURRENT_USER".into(),
        "HKLM" => "HKEY_LOCAL_MACHINE".into(),
        "HKU" => "HKEY_USERS".into(),
        "HKCC" => "HKEY_CURRENT_CONFIG".into(),
        r => r.to_string(),
    };
    sub.map_or(root.clone(), |s| format!("{root}\\{s}"))
}

fn units(b: &[u8]) -> Vec<u16> {
    b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
}

/// Data as the text the edit box takes back (see `parse`).
pub fn show(ty: u32, b: &[u8]) -> String {
    match ty {
        1 | 2 => reg::text(ty, b).unwrap_or_default(),
        7 => String::from_utf16_lossy(&units(b)).trim_end_matches('\0').replace('\0', "|"),
        4 if b.len() == 4 => format!("0x{:x}", u32::from_le_bytes(b.try_into().unwrap())),
        11 if b.len() == 8 => format!("0x{:x}", u64::from_le_bytes(b.try_into().unwrap())),
        _ => b.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "),
    }
}

/// The typed text back to bytes. Numbers: decimal or 0x..; binary: hex pairs; multi-string: lines split by |.
pub fn parse(ty: u32, s: &str) -> Option<Vec<u8>> {
    let num = |s: &str| {
        let s = s.trim();
        s.strip_prefix("0x").map_or_else(|| s.parse::<u64>().ok(), |h| u64::from_str_radix(h, 16).ok())
    };
    let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
    Some(match ty {
        1 | 2 => utf16(&format!("{s}\0")),
        7 if s.is_empty() => vec![0, 0],
        7 => utf16(&format!("{}\0\0", s.replace('|', "\0"))),
        4 => u32::try_from(num(s)?).ok()?.to_le_bytes().to_vec(),
        11 => num(s)?.to_le_bytes().to_vec(),
        _ => {
            let h: String = s.split_whitespace().collect();
            if !h.len().is_multiple_of(2) || !h.is_ascii() {
                return None;
            }
            (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16)).collect::<Result<_, _>>().ok()?
        }
    })
}

fn fill_children(item: HTREEITEM) {
    if tree_next(tree_h(), TVGN_CHILD, item) != 0 {
        return;
    }
    let mut names = reg::subkeys(&readable(&path_of(item)));
    names.sort_by_key(|n| n.to_lowercase());
    for n in names {
        node(tree_h(), item, &n, 0, true); // shortcut: every key shows [+]; asking each one for subkeys is slow
    }
}

fn show_values() {
    let (item, path) = current();
    set_text(PATH.get() as HWND, &path);
    clear(list_h());
    let mut v = if item == 0 { vec![] } else { reg::values(&readable(&path)) };
    v.sort_by_key(|v| v.0.to_lowercase());
    for (name, ty, data) in &v {
        let mut shown: String = show(*ty, data).chars().take(300).collect();
        if *ty == 7 {
            shown = shown.replace('|', " ");
        }
        if shown.is_empty() {
            shown = t!("нет значения", "no value", pt: "sem valor").into();
        }
        row(
            list_h(),
            &[
                if name.is_empty() { t!("(по умолчанию)", "(Default)", pt: "(Padrão)") } else { name },
                kind(*ty),
                &shown,
            ],
        );
    }
    SHOWN.set(v);
    stretch(list_h(), 2); // the scroll bar may have come or gone
    redraw(unsafe { GetParent(list_h()) });
}

/// The keys after and below the selected one, in the order the search visits them (next one last).
fn rest_of_registry() -> Vec<String> {
    let mut item = current().0;
    if item == 0 {
        return ROOTS.iter().rev().map(|r| r.0.to_string()).collect();
    }
    let mut ahead = vec![path_of(item)];
    loop {
        let parent = tree_next(tree_h(), TVGN_PARENT, item);
        let mut c = tree_next(tree_h(), TVGN_NEXT, item);
        while c != 0 {
            ahead.push(path_of(c));
            c = tree_next(tree_h(), TVGN_NEXT, c);
        }
        if parent == 0 {
            break;
        }
        item = parent;
    }
    ahead.reverse();
    ahead
}

/// From the selected key on; `next` = after the last match when the text is still the same.
fn find(h: HWND, next: bool) {
    if BUSY.get() {
        return;
    }
    let field = unsafe { GetDlgItem(h, SEARCHED) };
    let needle = text(field);
    if needle.is_empty() {
        unsafe { SetFocus(field) };
        return;
    }
    if !next || SEARCH.with_borrow(Option::is_none) || NEEDLE.with_borrow(|n| *n != needle) {
        NEEDLE.set(needle.clone());
        SEARCH.set(Some(Search::new(&needle, rest_of_registry())));
    }
    let Some(mut search) = SEARCH.take() else { return };
    BUSY.set(true);
    STOP.store(false, Ordering::Relaxed);
    redraw(h);
    let window = h as isize;
    std::thread::spawn(move || {
        let values = |p: &str| reg::values(&readable(p)).into_iter().map(|(n, ty, d)| (n, show(ty, &d))).collect();
        let hit = search.step(|p| reg::subkeys(&readable(p)), values, &STOP);
        let done = Box::into_raw(Box::new((search, hit)));
        unsafe { PostMessageW(window as HWND, FOUND, 0, done as isize) };
    });
}

/// Opens the tree down to `path` and selects the value in the list.
fn go_to(path: &str, value: Option<&str>) {
    let mut item = 0;
    for part in path.split('\\') {
        if item != 0 {
            fill_children(item);
            expand(tree_h(), item);
        }
        let mut c = tree_next(tree_h(), if item == 0 { TVGN_ROOT } else { TVGN_CHILD }, item);
        while c != 0 && !path_of(c).rsplit('\\').next().is_some_and(|n| n.eq_ignore_ascii_case(part)) {
            c = tree_next(tree_h(), TVGN_NEXT, c);
        }
        if c == 0 {
            break;
        }
        item = c;
    }
    send(tree_h(), TVM_SELECTITEM, TVGN_CARET as usize, item);
    show_values();
    let at = value.and_then(|n| SHOWN.with_borrow(|v| v.iter().position(|v| v.0 == n)));
    if let Some(i) = at {
        let mut state: LVITEMW = unsafe { std::mem::zeroed() };
        (state.state, state.stateMask) = (LVIS_SELECTED | LVIS_FOCUSED, LVIS_SELECTED | LVIS_FOCUSED);
        send(list_h(), LVM_SETITEMSTATE, i, &state as *const _ as isize);
        send(list_h(), LVM_ENSUREVISIBLE, i, 0);
        unsafe { SetFocus(list_h()) };
    } else {
        unsafe { SetFocus(tree_h()) };
    }
}

fn reg_exe(args: &[&std::ffi::OsStr]) -> bool {
    std::process::Command::new("reg.exe")
        .args(args)
        .creation_flags(0x0800_0000)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn export(h: HWND) {
    let (item, path) = current();
    if item == 0 {
        return;
    }
    let Some(mut file) = save_file(h, "", "*.reg|*.reg|") else { return };
    if file.extension().is_none() {
        file.set_extension("reg");
    }
    if !reg_exe(&["export".as_ref(), path.as_ref(), file.as_os_str(), "/y".as_ref()]) {
        info(h, t!("Не удалось экспортировать", "Export failed", pt: "Não foi possível exportar"));
    }
}

fn import(h: HWND) {
    let Some(file) = open_file(h, "*.reg|*.reg|") else { return };
    let ask = tf!(
        "Добавить в реестр содержимое файла? Он может изменить что угодно.\n{}",
        "Add this file to the registry? It can change anything.\n{}", pt: "Adicionar este arquivo ao registro? Ele pode mudar qualquer coisa.\n{}",
        file.display()
    );
    if !confirm(h, &ask) {
        return;
    }
    if reg_exe(&["import".as_ref(), file.as_os_str()]) {
        info(h, t!("Импортировано", "Imported", pt: "Importado"));
        show_values();
    } else {
        info(
            h,
            t!("Не удалось импортировать (для HKLM нужен администратор)", "Import failed (HKLM needs administrator)", pt: "Não foi possível importar (HKLM precisa de administrador)"),
        );
    }
}

fn rename(h: HWND) {
    let (item, path) = current();
    if item == 0 {
        return;
    }
    if ON_LIST.get() {
        let Some((old, ty, data)) = selected(list_h()).and_then(|i| SHOWN.with_borrow(|v| v.get(i).cloned())) else {
            return;
        };
        let Some(new) = prompt(h, t!("Новое имя значения", "New value name", pt: "Novo nome do valor"), &old)
            .filter(|n| !n.eq_ignore_ascii_case(&old))
        else {
            return;
        };
        if SHOWN.with_borrow(|v| v.iter().any(|v| v.0.eq_ignore_ascii_case(&new))) {
            return info(
                h,
                t!("Такое значение уже есть", "That value already exists", pt: "Já existe um valor com esse nome"),
            );
        }
        if !backup(h, &path) {
            return;
        }
        // the old one goes only after the new one is written
        let done = open(&path, KEY_SET_VALUE).map(|k| unsafe {
            match RegSetValueExW(k.0, w(&new).as_ptr(), 0, ty, data.as_ptr(), data.len() as u32) {
                0 => RegDeleteValueW(k.0, w(&old).as_ptr()),
                e => e,
            }
        });
        match done {
            Ok(0) => show_values(),
            Ok(e) | Err(e) => os_error(h, &path, e),
        }
        return;
    }
    let Some((parent, old)) = path.rsplit_once('\\').filter(|_| path.matches('\\').count() >= 2) else {
        return info(
            h,
            t!("Этот раздел переименовывать нельзя", "This key cannot be renamed", pt: "Esta chave não pode ser renomeada"),
        );
    };
    let Some(new) = prompt(h, t!("Новое имя раздела", "New key name", pt: "Nome da nova chave"), old)
        .filter(|n| !n.is_empty() && !n.contains('\\') && n != old)
    else {
        return;
    };
    if !backup(h, &path) {
        return;
    }
    match open(parent, KEY_WRITE).map(|k| unsafe { RegRenameKey(k.0, w(old).as_ptr(), w(&new).as_ptr()) }) {
        Ok(0) => {
            let mut text = w(&new);
            let mut it: TVITEMW = unsafe { std::mem::zeroed() };
            (it.mask, it.hItem, it.pszText) = (TVIF_TEXT, item, text.as_mut_ptr());
            send(tree_h(), TVM_SETITEMW, 0, &it as *const _ as isize);
            show_values();
        }
        Ok(e) | Err(e) => os_error(h, &path, e),
    }
}

fn set_value(h: HWND, path: &str, name: &str, ty: u32, data: &[u8]) {
    let r = open(path, KEY_SET_VALUE)
        .map(|k| unsafe { RegSetValueExW(k.0, w(name).as_ptr(), 0, ty, data.as_ptr(), data.len() as u32) });
    match r {
        Ok(0) => show_values(),
        Ok(e) | Err(e) => os_error(h, path, e),
    }
}

fn edit_value(h: HWND) {
    let (_, path) = current();
    let Some((name, ty, data)) = selected(list_h()).and_then(|i| SHOWN.with_borrow(|v| v.get(i).cloned())) else {
        return;
    };
    let title = format!("{} ({})", if name.is_empty() { "@" } else { &name }, kind(ty));
    let Some(s) = prompt(h, &title, &show(ty, &data)) else { return };
    match parse(ty, &s) {
        Some(d) => set_value(h, &path, &name, ty, &d),
        None => info(
            h,
            t!("Не похоже на значение этого типа", "That is not a value of this type", pt: "Isso não serve para este tipo de valor"),
        ),
    }
}

fn new_value(h: HWND, ty: u32) {
    let (item, path) = current();
    if item == 0 {
        return;
    }
    let Some(name) = prompt(h, t!("Имя нового значения", "New value name", pt: "Novo nome do valor"), "")
    else {
        return;
    };
    // never overwrite by accident
    if SHOWN.with_borrow(|v| v.iter().any(|v| v.0.eq_ignore_ascii_case(&name))) {
        return info(
            h,
            t!("Такое значение уже есть", "That value already exists", pt: "Já existe um valor com esse nome"),
        );
    }
    let empty = match ty {
        4 => vec![0; 4],
        11 => vec![0; 8],
        3 => vec![],
        _ => vec![0; 2],
    };
    set_value(h, &path, &name, ty, &empty);
}

/// `reg export` of the key before anything in it is deleted. false = no backup, so do not delete.
fn backup(h: HWND, path: &str) -> bool {
    let Some(dir) =
        std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join(r"WinRust\regedit-backups"))
    else {
        return false;
    };
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let file = dir.join(format!("{stamp}.reg"));
    let ok = std::fs::create_dir_all(&dir).is_ok()
        && std::process::Command::new("reg.exe")
            .args(["export", path])
            .arg(&file)
            .arg("/y")
            .creation_flags(0x0800_0000)
            .output()
            .is_ok_and(|o| o.status.success());
    if !ok {
        info(
            h,
            t!("Не удалось сохранить копию, ничего не удалено", "Could not save a backup, nothing was deleted", pt: "Não deu para salvar a cópia de segurança; nada foi excluído"),
        );
    }
    ok
}

fn delete(h: HWND) {
    let (item, path) = current();
    if item == 0 {
        return;
    }
    if ON_LIST.get() {
        let Some(name) = selected(list_h()).and_then(|i| SHOWN.with_borrow(|v| v.get(i).map(|v| v.0.clone()))) else {
            return;
        };
        if confirm(h, &tf!("Удалить значение «{name}»?", "Delete the value '{name}'?", pt: "Excluir o valor “{name}”?"))
            && backup(h, &path)
        {
            match open(&path, KEY_SET_VALUE).map(|k| unsafe { RegDeleteValueW(k.0, w(&name).as_ptr()) }) {
                Ok(0) => show_values(),
                Ok(e) | Err(e) => os_error(h, &path, e),
            }
        }
        return;
    }
    // roots and their first level (SOFTWARE, SYSTEM...) are never deleted
    if path.matches('\\').count() < 2 {
        return info(
            h,
            t!("Этот раздел удалять нельзя", "This key cannot be deleted", pt: "Esta chave não pode ser excluída"),
        );
    }
    if confirm(
        h,
        &tf!("Удалить раздел со всем содержимым?\n{path}", "Delete the key and everything in it?\n{path}", pt: "Excluir a chave e tudo o que há nela?\n{path}"),
    ) && backup(h, &path)
    {
        let Some((root, sub)) = split(&path) else { return };
        match unsafe { RegDeleteTreeW(root, sub.as_ptr()) } {
            // RegDeleteTreeW leaves the key itself on some builds
            0 => {
                unsafe { RegDeleteKeyW(root, sub.as_ptr()) };
                send(tree_h(), TVM_DELETEITEM, 0, item);
            }
            e => os_error(h, &path, e),
        }
    }
}

fn new_key(h: HWND) {
    let (item, path) = current();
    if item == 0 {
        return;
    }
    let Some(name) = prompt(h, t!("Имя нового раздела", "New key name", pt: "Nome da nova chave"), "")
    else {
        return;
    };
    if name.is_empty() || name.contains('\\') {
        return;
    }
    let r = open(&path, KEY_CREATE_SUB_KEY).and_then(|k| {
        let (mut new, mut how) = (null_mut(), 0);
        let e = unsafe { RegCreateKeyExW(k.0, w(&name).as_ptr(), 0, null(), 0, KEY_READ, null(), &mut new, &mut how) };
        if e != 0 {
            return Err(e);
        }
        drop(Key(new));
        Ok(how == REG_CREATED_NEW_KEY)
    });
    match r {
        Ok(true) => {
            expand(tree_h(), item);
            // an unfilled node filled itself with the new key on expand
            let mut c = tree_next(tree_h(), TVGN_CHILD, item);
            while c != 0 && !path_of(c).ends_with(&format!("\\{name}")) {
                c = tree_next(tree_h(), TVGN_NEXT, c);
            }
            if c == 0 {
                node(tree_h(), item, &name, 0, true);
                expand(tree_h(), item);
            }
        }
        Ok(false) => {
            info(h, t!("Такой раздел уже есть", "That key already exists", pt: "Já existe uma chave com esse nome"))
        }
        Err(e) => os_error(h, &path, e),
    }
}

const FOLDER: &str = "\u{E8B7}";

thread_local! {
    static TREE_W: Cell<i32> = const { Cell::new(270) }; // the line between the two can be dragged
    static ON_LIST: Cell<bool> = const { Cell::new(false) }; // which of the two had the keyboard last: what Delete means
}

/// The pointer is on the line between the tree and the values.
fn on_line(h: HWND, (x, y): (i32, i32)) -> bool {
    let top = theme::head(h) + px(MENU_ROW + 51);
    (x - px(TREE_W.get())).abs() <= px(6) && y > top && y < client(h).1 - px(theme::STATUS)
}

fn new_items() -> [Item<'static>; 6] {
    [
        (13, t!("Текст…", "Text…", pt: "Texto…")),
        (14, t!("Число, 32 бита…", "Number, 32 bits…", pt: "Número, 32 bits…")),
        (15, t!("Число, 64 бита…", "Number, 64 bits…", pt: "Número, 64 bits…")),
        (16, t!("Несколько строк…", "Several lines…", pt: "Várias linhas…")),
        (17, t!("Текст с переменными…", "Text with variables…", pt: "Texto com variáveis…")),
        (18, t!("Двоичные данные…", "Binary…", pt: "Binário…")),
    ]
}

fn paint(h: HWND, dc: HDC, r: RECT) {
    let y = theme::head(h) + px(MENU_ROW);
    draw::line(dc, r.left, r.right, y - 1);
    draw::line(dc, r.left, r.right, y + px(50));
    let p = winrust_common::style::pal();
    let low = r.bottom - px(theme::STATUS);
    draw::fill(dc, &RECT { left: px(TREE_W.get()), right: px(TREE_W.get()) + 1, top: y + px(50), bottom: low }, p.line);
    let left = if BUSY.get() {
        t!("Поиск… Esc останавливает", "Searching… Esc stops", pt: "Procurando… Esc para")
    } else if text(PATH.get() as HWND).starts_with(ROOTS[2].0) && unsafe { IsUserAnAdmin() } == 0 {
        t!(
            "Чтобы менять этот раздел, перезапустите от администратора (меню «Файл»)",
            "To change this key, restart as administrator (File menu)",
            pt: "Para mudar esta chave, reabra como administrador (menu Arquivo)"
        )
    } else {
        ""
    };
    let n = SHOWN.with_borrow(Vec::len);
    theme::status(dc, r, left, &[&tf!("Значений: {n}", "{n} values", pt: "{n} valores")]);
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            theme::own_paint(h, paint);
            PATH.set(field(h, 1, FOLDER, t!("Раздел", "Key", pt: "Chave")) as isize);
            field(
                h,
                SEARCHED as usize,
                "\u{E721}",
                t!("Искать во всём реестре", "Search the whole registry", pt: "Buscar no registro todo"),
            );
            menu_button(
                h,
                6,
                t!("\u{E710}Новое значение", "\u{E710}New value", pt: "\u{E710}Novo valor"),
                KIND_ACCENT,
                &new_items(),
            );
            TREE.set(tree(h, 2, |_| FOLDER) as isize);
            let cols = [
                (t!("Имя", "Name", pt: "Nome"), 220, Look::Text),
                (t!("Тип", "Type", pt: "Tipo"), 170, Look::Dim),
                (t!("Значение", "Data", pt: "Dados"), 320, Look::Mono),
            ];
            LIST.set(list(h, 3, &cols) as isize);
            for (name, _) in ROOTS {
                node(tree_h(), 0, name, 0, true);
            }
            menu(
                h,
                &[
                    (
                        t!("Файл", "File", pt: "Arquivo"),
                        &[
                            (
                                1,
                                t!("Перезапустить от администратора", "Restart as administrator", pt: "Reabrir como administrador"),
                            ),
                            (2, t!("Обновить\tF5", "Refresh\tF5", pt: "Atualizar\tF5")),
                            (3, t!("Импорт .reg…", "Import .reg…", pt: "Importar .reg…")),
                            (4, t!("Экспорт раздела…", "Export key…", pt: "Exportar chave…")),
                        ],
                    ),
                    (
                        t!("Правка", "Edit", pt: "Editar"),
                        &[
                            (10, t!("Изменить…\tEnter", "Modify…\tEnter", pt: "Alterar…\tEnter")),
                            (11, t!("Удалить\tDel", "Delete\tDel", pt: "Excluir\tDel")),
                            (19, t!("Переименовать…\tF2", "Rename…\tF2", pt: "Renomear…\tF2")),
                            (20, t!("Разрешения…", "Permissions…", pt: "Permissões…")),
                            (0, ""),
                            (21, t!("Найти…\tCtrl+F", "Find…\tCtrl+F", pt: "Localizar…\tCtrl+F")),
                            (22, t!("Найти далее\tF3", "Find next\tF3", pt: "Localizar próxima\tF3")),
                            (0, ""),
                            (12, t!("Новый раздел…", "New key…", pt: "Nova chave…")),
                        ],
                    ),
                ],
            );
        }
        WM_SIZE => {
            let (cx, cy) = client(h);
            let y = place_menu(h);
            let (pad, high) = (px(12), px(34));
            let new = button_width(unsafe { GetDlgItem(h, 6) });
            let find = px(240);
            let wide = cx - 4 * pad - find - new;
            place_field(PATH.get() as HWND, pad, y + px(8), wide, high);
            place_field(unsafe { GetDlgItem(h, SEARCHED) }, 2 * pad + wide, y + px(8), find, high);
            place(unsafe { GetDlgItem(h, 6) }, cx - pad - new, y + px(8), new, high);
            let top = y + px(51);
            let low = cy - px(theme::STATUS);
            place(tree_h(), px(8), top + px(8), px(TREE_W.get() - 16), low - top - px(16));
            place(list_h(), px(TREE_W.get()) + 1, top, cx - px(TREE_W.get()) - 1, low - top);
            stretch(list_h(), 2);
        }
        WM_SETFOCUS => {
            unsafe { SetFocus(if ON_LIST.get() { list_h() } else { tree_h() }) };
        }
        WM_SETCURSOR if wp as HWND == h => {
            let mut at = POINT { x: 0, y: 0 };
            unsafe {
                GetCursorPos(&mut at);
                ScreenToClient(h, &mut at);
                if !on_line(h, (at.x, at.y)) {
                    return DefWindowProcW(h, msg, wp, lp);
                }
                SetCursor(LoadCursorW(null_mut(), IDC_SIZEWE));
            }
            return 1;
        }
        WM_LBUTTONDOWN if on_line(h, draw::point(lp)) => unsafe { _ = SetCapture(h) },
        WM_MOUSEMOVE if unsafe { GetCapture() } == h => {
            let most = (client(h).0 * 96 / px(96).max(1) - 320).max(200);
            TREE_W.set((draw::point(lp).0 * 96 / px(96).max(1)).clamp(200, most));
            send(h, WM_SIZE, 0, 0);
            redraw(h);
        }
        WM_LBUTTONUP if unsafe { GetCapture() } == h => unsafe { _ = ReleaseCapture() },
        WM_NOTIFY => {
            let (id, code) = notification(lp);
            if code == NM_SETFOCUS && (id == 2 || id == 3) {
                ON_LIST.set(id == 3);
            }
            if id == 2 && (code == TVN_SELCHANGEDW || code == TVN_ITEMEXPANDINGW) {
                let n = unsafe { &*(lp as *const NMTREEVIEWW) };
                if code == TVN_SELCHANGEDW {
                    show_values();
                } else if n.action == TVE_EXPAND {
                    fill_children(n.itemNew.hItem);
                }
            } else if id == 3 && code == NM_DBLCLK {
                edit_value(h);
            } else if id == 3 && code == LVN_KEYDOWN {
                let key = unsafe { (*(lp as *const NMLVKEYDOWN)).wVKey };
                match key {
                    VK_DELETE => delete(h),
                    VK_RETURN => edit_value(h),
                    _ => {}
                }
            } else if id == 2 && code == TVN_KEYDOWN && unsafe { (*(lp as *const NMTVKEYDOWN)).wVKey } == VK_DELETE {
                delete(h);
            }
        }
        WM_COMMAND if lp != 0 => match (wp & 0xffff, (wp >> 16) as u32) {
            (1, ENTER) => go_to(&full_path(&text(lp as HWND)), None),
            (1, ESC) => set_text(lp as HWND, &current().1),
            (5, ENTER) => find(h, true),
            _ => {}
        },
        // menu and keys only: a control with the same id (the path field, the details box) sends WM_COMMAND too
        WM_COMMAND if lp == 0 => match wp & 0xffff {
            1 => elevate(h, "regedit"),
            2 => {
                let item = current().0;
                let mut c = tree_next(tree_h(), TVGN_CHILD, item);
                if item != 0 && c != 0 {
                    while c != 0 {
                        send(tree_h(), TVM_DELETEITEM, 0, c as isize);
                        c = tree_next(tree_h(), TVGN_CHILD, item);
                    }
                    fill_children(item);
                }
                show_values();
            }
            10 => edit_value(h),
            11 => delete(h),
            12 => new_key(h),
            13 => new_value(h, 1),
            14 => new_value(h, 4),
            15 => new_value(h, 11),
            16 => new_value(h, 7),
            17 => new_value(h, 2),
            18 => new_value(h, 3),
            3 => import(h),
            4 => export(h),
            19 => rename(h),
            20 => {
                let (item, path) = current();
                if item != 0 {
                    crate::regperm::dialog(h, &path);
                }
            }
            21 => {
                let f = unsafe { GetDlgItem(h, SEARCHED) };
                unsafe { SetFocus(f) };
                send(f, EM_SETSEL, 0, -1);
            }
            22 => find(h, true),
            23 if BUSY.get() => STOP.store(true, Ordering::Relaxed),
            23 => set_text(PATH.get() as HWND, &current().1),
            _ => {}
        },
        FOUND => {
            let (search, hit) = *unsafe { Box::from_raw(lp as *mut (Search, Option<crate::regsearch::Hit>)) };
            BUSY.set(false);
            redraw(h);
            match hit {
                Some((path, value)) => {
                    SEARCH.set(Some(search));
                    go_to(&path, value.as_deref());
                }
                None => {
                    // stopped: keep the place for "find next"; finished: forget it
                    let stopped = STOP.load(Ordering::Relaxed);
                    SEARCH.set(stopped.then_some(search));
                    show_values();
                    if !stopped {
                        info(
                            h,
                            t!("Поиск по реестру завершён", "Finished searching the registry", pt: "Fim da busca no registro"),
                        );
                    }
                }
            }
        }
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

pub fn run() {
    let h = window(
        "wintools-regedit",
        t!("Редактор реестра", "Registry Editor", pt: "Editor do Registro"),
        1000,
        560,
        proc,
        MAIN,
        0,
    );
    crate::gui::run(
        h,
        &[(false, VK_F5, 2), (true, b'F' as u16, 21), (false, VK_F3, 22), (false, VK_ESCAPE, 23), (false, VK_F2, 19)],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_paths_are_understood() {
        assert_eq!(full_path(r"hkcu\Software\"), r"HKEY_CURRENT_USER\Software");
        assert_eq!(full_path(r"Computador\HKEY_LOCAL_MACHINE\SYSTEM"), r"HKEY_LOCAL_MACHINE\SYSTEM");
        assert_eq!(full_path("HKLM"), "HKEY_LOCAL_MACHINE");
    }

    #[test]
    fn typed_values_round_trip() {
        for (ty, s) in
            [(1, "a b"), (2, "%TEMP%\\x"), (7, "a|b"), (7, ""), (4, "0x1f"), (11, "0xffffffffff"), (3, "00 ff 10")]
        {
            assert_eq!(show(ty, &parse(ty, s).unwrap()), s);
        }
        assert_eq!(parse(4, "10"), Some(vec![10, 0, 0, 0]));
        assert_eq!(parse(4, "0x100000000"), None);
        assert_eq!(parse(3, "abc"), None);
        assert_eq!(parse(3, "ёё"), None);
    }
}
