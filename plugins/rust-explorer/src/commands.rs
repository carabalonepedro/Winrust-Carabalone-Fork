//! What the user can ask of a pane: the toolbar, the keyboard and the menus only name a command. When it applies, what it
//! does and how it is called on the screen are decided here, once.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;

/// Any window of ours -> the main window: wp = `Command::id`.
pub const WM_RUN: u32 = WM_APP + 3;
/// Above what the shell's menu (up to 0x7FFF), our other items (0x9001..) and the Git branches (100..) use.
const FIRST_ID: usize = 0x9100;

macro_rules! commands {
    ($($name:ident),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Command { $($name),* }
        const ALL: &[Command] = &[$(Command::$name),*];
    };
}
commands! {
    // files
    Cut, Copy, Paste, Rename, Delete, Erase, NewFolder, NewText, Properties, QuickLook, SelectAll, Undo, Redo,
    CopyAcross, MoveAcross,
    // the folder in other programs
    Console, ConsoleAdmin, PowerShellAdmin, Terminal, Wsl, Code,
    // going around
    Back, Forward, Up, Refresh, NewTab, NextTab, CloseTab, Search, Address, Cancel,
    // the view
    ToggleView, Hidden, PreviewPane, DualPane, OtherPane, Rail,
    // menus and settings
    ItemMenu, FolderMenu, SortMenu, Settings,
}
use Command::*;

/// What decides whether a command applies.
#[derive(Clone, Copy, Debug)]
pub struct Context {
    pub place: Place,
    /// The rows are hits from anywhere; the folder behind them is not on the screen.
    pub searching: bool,
    /// Another folder is being read: what is still on the screen takes no actions.
    pub leaving: bool,
    pub desktop: bool,
    /// Something is selected: files, or a drive in This PC.
    pub selected: bool,
    /// The other pane is on the screen and takes files from this one.
    pub across: bool,
}

/// The folder of the other pane, if files of this one can be sent there.
fn across() -> Option<PathBuf> {
    if !panes::both_shown() {
        return None;
    }
    // asked while painting, which can come in the middle of a change to the other pane
    let busy = |pane| {
        let _at = panes::enter(pane);
        ST.with(|c| c.try_borrow().is_err())
    };
    if busy(panes::now()) || busy(panes::other()) {
        return None;
    }
    let from = (!ui::searching()).then(cur_dir);
    let _at = panes::enter(panes::other());
    let to = cur_dir();
    let takes = here().takes_files() && !ui::searching() && !listing::leaving();
    (takes && !to.as_os_str().is_empty() && from.as_ref() != Some(&to)).then_some(to)
}

/// What a command acts on: the files, or the folder itself when there are none.
pub struct Target {
    pub dir: PathBuf,
    pub paths: Vec<PathBuf>,
}

impl Target {
    /// The folder on the screen and what is selected in it.
    fn selection() -> Target {
        let (list, dir, mut paths) = selected();
        if showing_drives() {
            paths = drive_at(put(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize)).into_iter().collect();
        }
        Target { dir, paths }
    }
}

impl Context {
    pub fn now(selected: bool) -> Context {
        Context {
            place: here(),
            searching: ui::searching(),
            leaving: listing::leaving(),
            desktop: desk(),
            selected,
            across: across().is_some(),
        }
    }

    /// The rows are drives and the user's folders.
    fn drives(&self) -> bool {
        self.place.is_pc() && !self.searching
    }

    /// The rows are inside an archive: they can only be read.
    fn archived(&self) -> bool {
        self.place == Place::Zip && !self.searching
    }
}

impl Command {
    pub fn id(self) -> usize {
        FIRST_ID + self as usize
    }

    pub fn from_id(id: usize) -> Option<Command> {
        ALL.get(id.checked_sub(FIRST_ID)?).copied()
    }

    /// The place takes the command, whatever is selected: what the toolbar greys out.
    pub fn fits(self, at: &Context) -> bool {
        match self {
            Paste | NewFolder | NewText => at.place.takes_files() && !at.searching,
            Cut | Copy | QuickLook | ItemMenu => !at.drives(),
            Rename | Delete | Erase => !at.drives() && !at.archived(),
            CopyAcross => at.across && !at.drives(),
            MoveAcross => at.across && !at.drives() && !at.archived(),
            ToggleView => !at.drives(),
            _ => true,
        }
    }

    pub fn allowed(self, at: &Context) -> bool {
        let on_files = matches!(self, Cut | Copy | Rename | Delete | Erase | QuickLook | ItemMenu)
            || matches!(self, CopyAcross | MoveAcross);
        let acts_here = on_files
            || matches!(self, Paste | NewFolder | NewText | Properties | SelectAll | Undo | Redo | FolderMenu)
            || matches!(self, Console | ConsoleAdmin | PowerShellAdmin | Terminal | Wsl | Code);
        // the desktop has no tabs, address, toolbar or panes, and its menu key is handled by its own window
        let browses = matches!(self, Back | Forward | Up | NewTab | NextTab | CloseTab | Search | Address)
            || matches!(self, ToggleView | PreviewPane | DualPane | OtherPane | Rail)
            || matches!(self, QuickLook | ItemMenu | CopyAcross | MoveAcross);
        let named = match self {
            // the page itself has no sheet, nor has a file inside an archive
            Properties if at.drives() => at.selected,
            Properties if at.archived() => !at.selected,
            Properties if at.searching => at.selected,
            _ => true,
        };
        self.fits(at) && named && !(on_files && !at.selected) && !(acts_here && at.leaving) && !(browses && at.desktop)
    }

    /// Its icon and name in a menu; empty for what only a key or a button does.
    pub fn look(self) -> (&'static str, &'static str) {
        match self {
            Cut => ("\u{E8C6}", t!("Вырезать", "Cut", pt: "Recortar", es: "Cortar")),
            Copy => (
                "\u{E8C8}",
                t!("Копировать", "Copy", ja: "コピー", pt: "Copiar", zh: "复制", es: "Copiar", de: "Kopieren", fr: "Copier", tr: "Kopyala", tw: "複製"),
            ),
            Paste => (
                "\u{E77F}",
                t!("Вставить", "Paste", ja: "貼り付け", pt: "Colar", zh: "粘贴", es: "Pegar", de: "Einfügen", fr: "Coller", tr: "Yapıştır", tw: "貼上"),
            ),
            Rename => (
                "\u{E8AC}",
                t!("Переименовать", "Rename", ja: "名前の変更", pt: "Renomear", zh: "重命名", es: "Cambiar nombre", de: "Umbenennen", fr: "Renommer", tr: "Yeniden adlandır", tw: "重新命名", ko: "이름 바꾸기"),
            ),
            Delete => ("\u{E74D}", t!("Удалить", "Delete", pt: "Excluir", es: "Eliminar")),
            NewFolder => (
                "\u{E8F4}",
                t!("Новая папка", "New folder", ja: "新しいフォルダー", pt: "Nova pasta", zh: "新建文件夹", es: "Nueva carpeta", de: "Neuer Ordner", fr: "Nouveau dossier", tr: "Yeni klasör", tw: "新增資料夾"),
            ),
            NewText => (
                "\u{E8A5}",
                t!("Новый текстовый файл", "New text file", ja: "新しいテキスト ドキュメント", pt: "Novo arquivo de texto", zh: "新建文本文件", es: "Nuevo archivo de texto", de: "Neue Textdatei", fr: "Nouveau fichier texte", tr: "Yeni metin dosyası", tw: "新增文字檔"),
            ),
            Properties => (
                "\u{E946}",
                t!("Свойства", "Properties", ja: "プロパティ", pt: "Propriedades", zh: "属性", es: "Propiedades", de: "Eigenschaften", fr: "Propriétés", tr: "Özellikler", tw: "內容"),
            ),
            Console => (
                "\u{E756}",
                t!("Открыть командную строку здесь", "Open cmd here", ja: "ここでコマンド プロンプトを開く", pt: "Abrir cmd aqui", zh: "在此处打开命令提示符", es: "Abrir cmd aquí", de: "Eingabeaufforderung hier öffnen", fr: "Ouvrir l’invite de commandes ici", tr: "cmd'yi burada aç", tw: "在此處開啟命令提示字元"),
            ),
            ConsoleAdmin => (
                "\u{E7EF}",
                t!("Открыть cmd от имени администратора", "Open cmd as administrator", ja: "管理者としてコマンド プロンプトを開く", pt: "Abrir cmd como administrador", zh: "以管理员身份打开命令提示符", es: "Abrir cmd como administrador", de: "cmd als Administrator öffnen", fr: "Ouvrir l’invite de commandes en tant qu’administrateur", tr: "cmd'yi yönetici olarak aç", tw: "以系統管理員身分開啟命令提示字元"),
            ),
            PowerShellAdmin => (
                "\u{E7EF}",
                t!("Открыть PowerShell от имени администратора", "Open PowerShell as administrator", ja: "管理者として PowerShell を開く", pt: "Abrir PowerShell como administrador", zh: "以管理员身份打开 PowerShell", es: "Abrir PowerShell como administrador", de: "PowerShell als Administrator öffnen", fr: "Ouvrir PowerShell en tant qu’administrateur", tr: "PowerShell'i yönetici olarak aç", tw: "以系統管理員身分開啟 PowerShell"),
            ),
            Terminal => (
                "\u{E756}",
                t!("Открыть в Терминале", "Open in Terminal", ja: "ターミナルで開く", pt: "Abrir no Terminal", zh: "在终端中打开", es: "Abrir en Terminal", de: "In Terminal öffnen", fr: "Ouvrir dans le terminal", tr: "Terminal'de aç", tw: "在終端機中開啟"),
            ),
            Wsl => (
                "\u{E756}",
                t!("Открыть в Linux (WSL)", "Open in Linux (WSL)", pt: "Abrir no Linux (WSL)", es: "Abrir en Linux (WSL)"),
            ),
            Code => (
                "\u{E943}",
                t!("Открыть в VS Code", "Open in VS Code", ja: "VS Code で開く", pt: "Abrir no VS Code", zh: "在 VS Code 中打开", es: "Abrir en VS Code", de: "In VS Code öffnen", fr: "Ouvrir dans VS Code", tr: "VS Code'da aç", tw: "在 VS Code 中開啟"),
            ),
            Refresh => (
                "\u{E72C}",
                t!("Обновить", "Refresh", ja: "最新の情報に更新", pt: "Atualizar", zh: "刷新", es: "Actualizar", de: "Aktualisieren", fr: "Actualiser", tr: "Yenile", tw: "重新整理"),
            ),
            Hidden => (
                "\u{E7B3}",
                t!("Скрытые элементы", "Hidden items", ja: "隠しファイル", pt: "Itens ocultos", zh: "隐藏的项目", es: "Elementos ocultos", de: "Ausgeblendete Elemente", fr: "Éléments masqués", tr: "Gizli öğeler", tw: "隱藏的項目"),
            ),
            PreviewPane => (
                "\u{E8FF}",
                t!("Панель просмотра (Alt+P)", "Preview pane (Alt+P)", pt: "Painel de visualização (Alt+P)", es: "Panel de vista previa (Alt+P)"),
            ),
            // the arrow points to the other pane
            CopyAcross if panes::now() == panes::FIRST => {
                ("\u{E8C8}", t!("Копировать →", "Copy →", pt: "Copiar →", es: "Copiar →"))
            }
            CopyAcross => ("\u{E8C8}", t!("← Копировать", "← Copy", pt: "← Copiar", es: "← Copiar")),
            MoveAcross if panes::now() == panes::FIRST => {
                ("\u{E8DE}", t!("Переместить →", "Move →", pt: "Mover →", es: "Mover →"))
            }
            MoveAcross => ("\u{E8DE}", t!("← Переместить", "← Move", pt: "← Mover", es: "← Mover")),
            DualPane => ("\u{E8A9}", t!("Две панели", "Dual pane", pt: "Dois painéis", es: "Dos paneles")),
            _ => ("", ""),
        }
    }

    /// As an item of the shell's menu.
    pub fn entry(self) -> (u32, &'static str) {
        (self.id() as u32, self.look().1)
    }
}

/// Adds the command to one of our menus, greyed out when it does not apply.
pub unsafe fn item(m: HMENU, c: Command, on: bool, checked: bool) {
    let (glyph, label) = c.look();
    if on {
        menu::item(m, c.id(), glyph, label, checked);
    } else {
        menu::item_off(m, c.id(), glyph, label);
    }
}

/// The consoles that can be opened in `dir`.
pub fn consoles(dir: &Path) -> Vec<Command> {
    if !console_dir(dir) {
        return vec![];
    }
    let mut v = vec![Console, ConsoleAdmin, PowerShellAdmin];
    if wt().is_some() {
        v.push(Terminal);
    }
    if winrust_common::wsl::available() {
        v.push(Wsl);
    }
    v
}

/// A key pressed in the list. Alt never gets here: the list does not report it.
pub fn key(vk: u32, ctrl: bool, shift: bool, desktop: bool) -> Option<Command> {
    Some(match (vk, ctrl) {
        (0x08, _) => Up,     // Backspace
        (0x1B, _) => Cancel, // Esc
        (0x20, _) => QuickLook,
        (0x2E, _) if shift => Erase, // Shift+Del: not to the bin
        (0x2E, _) => Delete,
        (0x5D, _) => ItemMenu,
        (0x71, _) => Rename,  // F2
        (0x73, _) => Address, // F4
        (0x74, _) => Refresh, // F5
        (0x09, true) => NextTab,
        (0x41, true) => SelectAll,
        (0x42, true) if !shift => Rail,
        (0x43, true) => Copy,
        (0x46, true) => Search,
        (0x48, true) => Hidden,
        (0x4C, true) => Address,
        (0x4D, true) => ToggleView,
        // as in Explorer; the desktop has no tabs, so there Ctrl+N makes a folder too
        (0x4E, true) if shift || desktop => NewFolder,
        (0x4E | 0x54, true) => NewTab,
        (0x56, true) => Paste,
        (0x58, true) => Cut,
        (0x59, true) if !shift => Redo,
        (0x5A, true) if shift => Redo,
        (0x5A, true) => Undo,
        _ => return None,
    })
}

/// A key that works wherever the focus is in the window: the list, the address, the preview.
fn anywhere(vk: u32, alt: bool, ctrl: bool, shift: bool) -> Option<Command> {
    Some(match (vk, alt, ctrl, shift) {
        (0x25, true, ..) => Back,
        (0x27, true, ..) => Forward,
        (0x26, true, ..) => Up,
        (0x0D, true, ..) => Properties,
        (0x50, true, ..) => PreviewPane, // Alt+P
        (0x57, false, true, false) => CloseTab,
        (0x72, false, ..) => DualPane,  // F3
        (0x75, false, ..) => OtherPane, // F6
        _ => return None,
    })
}

/// Before the message reaches the focused child; true when it was a command's key.
pub unsafe fn pressed(h: HWND, msg: &MSG) -> bool {
    if h.is_null()
        || !matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN)
        || GetAncestor(msg.hwnd, GA_ROOT) != h
        || IsWindowEnabled(h) == 0
    {
        return false; // a dialog has its own root and its own keys
    }
    let down = |vk: u16| GetKeyState(vk as i32) < 0;
    if down(VK_LWIN) || down(VK_RWIN) {
        return false;
    }
    let alt = msg.message == WM_SYSKEYDOWN && down(VK_MENU);
    if msg.message == WM_SYSKEYDOWN && !alt {
        return false;
    }
    let Some(c) = anywhere(msg.wParam as u32, alt, down(VK_CONTROL), down(VK_SHIFT)) else { return false };
    // held down: going back repeats, closing or toggling does not
    if msg.lParam & (1 << 30) == 0 || matches!(c, Back | Forward | Up) {
        run(h, c);
    }
    true
}

/// From another window of ours, answered when the message arrives.
pub fn post(h: HWND, c: Command) {
    unsafe { PostMessageW(h, WM_RUN, c.id(), 0) };
}

/// The command on what is selected now, if it applies.
pub fn run(h: HWND, c: Command) {
    let target = Target::selection();
    if c.allowed(&Context::now(!target.paths.is_empty())) {
        act(h, c, &target);
    }
}

/// The command on `target`. A menu calls it with what it was opened on: the selection may be another by now.
pub fn act(h: HWND, c: Command, target: &Target) {
    let Target { dir, paths } = target;
    match c {
        Cut | Copy => {
            // from an archive: real files in the temp folder, and only a copy (nothing can be cut out of it)
            let cut = c == Cut && zip_names(paths).is_none();
            let done = real_paths(paths).and_then(|p| match sh::clip_set(h, &p, cut) {
                Ok(()) => Ok(p),
                Err(e) => Err(e.message()),
            });
            match done {
                Ok(p) => unsafe { ui::notify_clip(h, &p, cut) },
                Err(e) => warn(h, &e),
            }
        }
        CopyAcross | MoveAcross => {
            let Some(to) = across() else { return };
            match real_paths(paths) {
                Ok(p) => ops::send(h, p, &to, c == MoveAcross),
                Err(e) => warn(h, &e),
            }
        }
        Paste => ops::paste(h, dir),
        Rename => {
            let list = ST.with_borrow(|st| st.list);
            let i = put(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize);
            if i >= 0 {
                unsafe { SetFocus(list) };
                put(list, LVM_EDITLABELW, i as usize, 0);
            }
        }
        Delete | Erase => ops::delete(h, paths, c == Erase),
        NewFolder | NewText => {
            let name = if c == NewFolder {
                c.look().1
            } else {
                t!("Новый текстовый документ.txt", "New text document.txt", ja: "新しいテキスト ドキュメント.txt", pt: "Novo documento de texto.txt", zh: "新建文本文档.txt", es: "Nuevo documento de texto.txt", de: "Neues Textdokument.txt", fr: "Nouveau document texte.txt", tr: "Yeni metin belgesi.txt", tw: "新增文字文件.txt")
            };
            match ops::create(h, dir, name, c == NewFolder) {
                Some(made) => when_listed(Then::Rename(made)),
                None if c == NewFolder => warn(
                    h,
                    t!("Не удалось создать папку", "Could not create the folder", pt: "Não foi possível criar a pasta", es: "No se pudo crear la carpeta", de: "Der Ordner konnte nicht erstellt werden", fr: "Impossible de créer le dossier"),
                ),
                None => warn(
                    h,
                    t!("Не удалось создать файл", "Could not create the file", pt: "Não foi possível criar o arquivo", es: "No se pudo crear el archivo", de: "Die Datei konnte nicht erstellt werden", fr: "Impossible de créer le fichier"),
                ),
            }
        }
        Properties => match (paths.as_slice(), zipx::split_zip(dir)) {
            ([], Some((archive, _))) => properties(&[archive]),
            ([], None) => properties(std::slice::from_ref(dir)),
            (paths, _) => properties(paths),
        },
        // pictures open in photoview, the rest in its default app
        QuickLook => {
            if let Some(p) = paths.first().filter(|p| p.is_file()) {
                unsafe { activate(h, p.clone(), false) };
            }
        }
        SelectAll => {
            let mut it: LVITEMW = unsafe { std::mem::zeroed() };
            (it.stateMask, it.state) = (LVIS_SELECTED, LVIS_SELECTED);
            put(ST.with_borrow(|st| st.list), LVM_SETITEMSTATE, usize::MAX, &it as *const _ as isize);
        }
        Undo => ops::undo_last(h), // a pending cut first
        Redo => ops::redo_last(h),
        Console => open_cmd(dir),
        ConsoleAdmin | PowerShellAdmin => open_admin(h, dir, c == PowerShellAdmin),
        Terminal => open_term(dir),
        Wsl => open_wsl(dir),
        Code => open_code(if let [one] = paths.as_slice() { one } else { dir }),
        Back | Forward => nav(h, c == Back),
        Up => {
            if let Some(p) = up_target(&heading()) {
                load(h, p);
            }
        }
        Refresh => {
            if showing_drives() {
                ui::nav_refresh();
            }
            reload(h);
        }
        NewTab => tab_new(),
        NextTab => {
            let next = ST.with_borrow(|st| (st.active + 1) % st.tabs.len());
            tab_select(h, next);
        }
        CloseTab => tab_close(h),
        Search => search_focus(),
        Address => {
            let edit = ST.with_borrow(|st| st.edit);
            unsafe {
                ShowWindow(edit, SW_SHOW);
                SetFocus(edit);
            }
            put(edit, EM_SETSEL, 0, -1);
        }
        // one thing per press: packing, then the folder being read, then a pending cut
        Cancel => {
            if jobs::busy() {
                jobs::cancel();
            } else if listing::leaving() {
                stay(h);
            } else {
                cancel_cut(h);
            }
        }
        ToggleView => toggle_view(h),
        Hidden => {
            SHOW_HIDDEN.fetch_xor(true, Relaxed);
            ops::refresh(h);
        }
        PreviewPane => unsafe { pane::toggle(h) },
        DualPane => unsafe { strip::toggle(h) },
        OtherPane => unsafe { strip::cross() },
        Rail => unsafe { ui::toggle_rail(h) },
        ItemMenu => item_menu(h, dir, paths, None),
        FolderMenu => unsafe { bg_menu(h, None) },
        SortMenu => unsafe { window::sort_menu(h) },
        Settings => winrust_common::settings::open("ms-settings:"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: Context = Context {
        place: Place::Folder,
        searching: false,
        leaving: false,
        desktop: false,
        selected: true,
        across: true,
    };

    fn refused(at: Context) -> Vec<Command> {
        ALL.iter().copied().filter(|c| !c.allowed(&at)).collect()
    }

    #[test]
    fn a_folder_takes_every_command_and_an_empty_selection_none_on_files() {
        assert_eq!(refused(FOLDER), []);
        let none = Context { selected: false, ..FOLDER };
        assert_eq!(refused(none), [Cut, Copy, Rename, Delete, Erase, QuickLook, CopyAcross, MoveAcross, ItemMenu]);
    }

    #[test]
    fn nothing_is_created_or_pasted_into_a_folder_that_is_not_on_the_screen() {
        assert_eq!(refused(Context { searching: true, ..FOLDER }), [Paste, NewFolder, NewText]);
        for place in [Place::Home, Place::ThisPc, Place::Zip] {
            for c in [Paste, NewFolder, NewText] {
                assert!(!c.allowed(&Context { place, ..FOLDER }), "{c:?} in {place:?}");
            }
        }
    }

    #[test]
    fn an_archive_is_only_read_but_hits_found_from_it_are_files() {
        let zip = Context { place: Place::Zip, ..FOLDER };
        assert_eq!(refused(zip), [Paste, Rename, Delete, Erase, NewFolder, NewText, Properties, MoveAcross]);
        assert!(Properties.allowed(&Context { selected: false, ..zip })); // the archive's own
        assert!(Delete.allowed(&Context { searching: true, ..zip }));
        assert!(Delete.allowed(&Context { searching: true, place: Place::ThisPc, ..FOLDER }));
    }

    #[test]
    fn files_go_across_only_when_the_other_pane_takes_them() {
        assert_eq!(refused(Context { across: false, ..FOLDER }), [CopyAcross, MoveAcross]);
        let hits = Context { searching: true, place: Place::ThisPc, ..FOLDER };
        assert!(CopyAcross.allowed(&hits) && MoveAcross.allowed(&hits));
        assert!(!CopyAcross.allowed(&Context { place: Place::ThisPc, ..FOLDER }));
    }

    #[test]
    fn a_drive_only_shows_its_properties() {
        let pc = Context { place: Place::ThisPc, ..FOLDER };
        assert!(Properties.allowed(&pc) && !Properties.allowed(&Context { selected: false, ..pc }));
        assert!(![Cut, Copy, Delete, Rename, ToggleView].iter().any(|c| c.allowed(&pc)));
        assert!(NewTab.allowed(&pc) && Refresh.allowed(&pc));
    }

    #[test]
    fn while_another_folder_is_read_only_browsing_works() {
        let leaving = Context { leaving: true, ..FOLDER };
        for c in [Cut, Copy, Paste, Rename, Delete, Erase, NewFolder, Properties, SelectAll, Undo, Redo, FolderMenu] {
            assert!(!c.allowed(&leaving), "{c:?}");
        }
        for c in [Back, Forward, Up, Refresh, NewTab, CloseTab, Search, Address, Cancel, Hidden] {
            assert!(c.allowed(&leaving), "{c:?}");
        }
    }

    #[test]
    fn the_desktop_has_files_but_no_browsing() {
        let desk = Context { desktop: true, ..FOLDER };
        for c in [Cut, Copy, Paste, Rename, Delete, NewFolder, SelectAll, Undo, Hidden, Refresh, Cancel, FolderMenu] {
            assert!(c.allowed(&desk), "{c:?}");
        }
        for c in [Up, NewTab, NextTab, Search, Address, ToggleView, Rail, QuickLook, DualPane, CopyAcross] {
            assert!(!c.allowed(&desk), "{c:?}");
        }
    }

    #[test]
    fn keys_name_their_command() {
        let plain = |vk| key(vk, false, false, false);
        let ctrl = |c: u8| key(c as u32, true, false, false);
        let both = |c: u8| key(c as u32, true, true, false);
        assert_eq!((plain(0x2E), key(0x2E, false, true, false)), (Some(Delete), Some(Erase)));
        assert_eq!((plain(0x71), plain(0x74), plain(0x1B)), (Some(Rename), Some(Refresh), Some(Cancel)));
        assert_eq!((ctrl(b'Z'), both(b'Z'), ctrl(b'Y'), both(b'Y')), (Some(Undo), Some(Redo), Some(Redo), None));
        assert_eq!((ctrl(b'N'), both(b'N')), (Some(NewTab), Some(NewFolder)));
        assert_eq!(key(b'N' as u32, true, false, true), Some(NewFolder)); // the desktop
        // letters without Ctrl are typed to find a row
        assert!((b'A'..=b'Z').all(|c| plain(c as u32).is_none()));
        assert_eq!(anywhere(0x25, true, false, false), Some(Back));
        assert_eq!(anywhere(0x25, false, false, false), None);
        assert_eq!((anywhere(0x57, false, true, false), anywhere(0x57, false, true, true)), (Some(CloseTab), None));
    }

    #[test]
    fn ids_come_back_and_no_menu_shares_them() {
        for &c in ALL {
            assert_eq!(Command::from_id(c.id()), Some(c));
        }
        assert_eq!((Command::from_id(0), Command::from_id(FIRST_ID + ALL.len())), (None, None));
        // items that stay outside this list
        for id in [54, MENU_ZIP, MENU_CLEAN_DISK, MENU_RUNAS, git::MENU_DIFF, git::MENU_UNSTAGE] {
            assert_eq!(Command::from_id(id as usize), None);
        }
    }

    #[test]
    fn what_menus_show_has_a_name_and_an_icon() {
        let files = [Cut, Copy, Paste, Rename, Delete, NewFolder, NewText, Properties, Refresh, Hidden, PreviewPane];
        for c in files.into_iter().chain([DualPane, Console, ConsoleAdmin, PowerShellAdmin, Terminal, Wsl, Code]) {
            assert!(!c.look().0.is_empty() && !c.look().1.is_empty(), "{c:?}");
        }
    }
}
