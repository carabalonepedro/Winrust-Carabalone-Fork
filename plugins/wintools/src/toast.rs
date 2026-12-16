//! Other programs' notifications: what their XML asks for, and how a click, a button or a reply gets back to them. Windows
//! hands those to the COM object the program registered for it (its "toast activator"); so do we. Runs with the user's
//! normal rights: the bar, which may be elevated, only starts us.
use std::path::PathBuf;
use windows::{
    Data::Xml::Dom::{XmlDocument, XmlElement},
    Win32::{
        System::Com::{
            CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoAllowSetForegroundWindow, CoCreateInstance,
            CoInitializeEx, StructuredStorage::PropVariantToGUID,
        },
        UI::{
            Notifications::{INotificationActivationCallback, NOTIFICATION_USER_INPUT_DATA},
            Shell::PropertiesSystem::{GPS_DEFAULT, IPropertyStore, SHGetPropertyStoreFromParsingName},
        },
    },
    core::{GUID, HSTRING, Interface, PCWSTR},
};
use winrust_common::wpn::Toast;

/// What a click on the card or on one of its buttons does.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Close,
    Open(String), // a file, a link or a protocol
    Copy(String),
    App(String), // back to the program, with the arguments it asked for
}

#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    pub value: Option<f32>, // 0..1; None while the program does not know
    pub label: String,      // its own words for the value, or the percentage
}

/// A text field with the button that sends it.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub id: String,
    pub hint: String,
    pub label: String,
    pub act: Act,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Content {
    pub title: String,
    pub body: String,
    pub by: String, // "via ...": the site of a browser's notification
    pub progress: Option<Progress>,
    pub reply: Option<Reply>,
    pub buttons: Vec<(String, Act)>,
    pub click: Option<Act>,
    pub inputs: Vec<(String, String)>, // the other fields, with what they say by themselves
    pub stays: bool,                   // a call, an alarm, a reminder: until answered
    pub long: bool,
    pub keeps: bool, // the program takes it away itself after a button
}

fn attr(e: &XmlElement, name: &str) -> String {
    // attribute names come in the case the program wrote them
    e.GetAttribute(&HSTRING::from(name)).map(|s| s.to_string()).unwrap_or_default()
}

fn all(d: &XmlElement, tag: &str) -> Vec<XmlElement> {
    let Ok(list) = d.GetElementsByTagName(&HSTRING::from(tag)) else { return vec![] };
    (0..list.Length().unwrap_or(0)).filter_map(|i| list.Item(i).ok()?.cast().ok()).collect()
}

/// `{key}` as a whole is replaced by what the program last said for it.
fn bound(s: String, data: &[(String, String)]) -> String {
    let key = s.trim().strip_prefix('{').and_then(|k| k.strip_suffix('}'));
    match key {
        Some(k) => data.iter().find(|d| d.0 == k).map(|d| d.1.clone()).unwrap_or_default(),
        None => s,
    }
}

fn act(kind: &str, args: String) -> Option<Act> {
    match kind {
        "protocol" => link(&args).map(Act::Open),
        "system" => (args == "dismiss").then_some(Act::Close),
        _ => Some(Act::App(args)),
    }
}

/// What a link opens: `scheme:` of two letters or more, never a plain path, which would start a program. Nothing of
/// `shell:`, and of `file:` only a document or a folder on this PC, as the path Windows itself reads in it.
fn link(s: &str) -> Option<String> {
    let s = s.trim();
    let scheme = s.split_once(':').map(|e| e.0.to_ascii_lowercase())?;
    match scheme.as_str() {
        "shell" | "url" => None, // url: hides another link
        "file" => file_link(s),
        _ => (scheme.len() > 1 && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)))
            .then(|| s.to_string()),
    }
}

/// A list of what may open: one of what may not would always miss something that runs.
fn file_link(url: &str) -> Option<String> {
    const SAFE: [&str; 31] = [
        "pdf", "txt", "log", "csv", "png", "jpg", "jpeg", "gif", "bmp", "webp", "heic", "tif", "tiff", "mp3", "wav",
        "flac", "ogg", "m4a", "mp4", "mkv", "avi", "mov", "webm", "zip", "7z", "rar", "docx", "xlsx", "pptx", "odt",
        "epub",
    ];
    let mut out = [0u16; 1024];
    let mut n = out.len() as u32;
    let read = unsafe {
        windows_sys::Win32::UI::Shell::PathCreateFromUrlW(crate::gui::w(url).as_ptr(), out.as_mut_ptr(), &mut n, 0)
    };
    if read != 0 {
        return None;
    }
    let path = String::from_utf16(&out[..out.iter().position(|&c| c == 0)?]).ok()?;
    let b = path.as_bytes();
    // C:\… and no second colon, which names a stream of the file
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || &b[1..3] != b":\\" || path[2..].contains([':', '/', '"', '%']) {
        return None;
    }
    let drive = crate::gui::w(&path[..3]);
    // removable, fixed or in memory: never over the network
    if !matches!(unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(drive.as_ptr()) }, 2 | 3 | 6) {
        return None;
    }
    let file = std::path::Path::new(&path);
    // without the bar at the end, or for a file that is not there, Windows also tries the name with .exe after it
    if file.is_dir() {
        return Some(format!("{}\\", path.trim_end_matches('\\')));
    }
    let safe = file.extension().is_some_and(|e| SAFE.iter().any(|x| e.eq_ignore_ascii_case(x)));
    (safe && file.is_file()).then_some(path)
}

/// None: not a notification we can read.
pub fn content(t: &Toast) -> Option<Content> {
    let doc = XmlDocument::new().ok()?;
    doc.LoadXml(&HSTRING::from(t.xml.trim_start_matches('\u{feff}'))).ok()?;
    let root = doc.DocumentElement().ok()?;
    let binding = all(&root, "binding").into_iter().next()?;
    let mut c = Content::default();
    let mut lines = vec![];
    for e in all(&binding, "text") {
        let s = bound(e.InnerText().map(|s| s.to_string()).unwrap_or_default(), &t.data);
        let s = s.trim().to_string();
        if attr(&e, "placement").eq_ignore_ascii_case("attribution") {
            c.by = s;
        } else if !s.is_empty() {
            lines.push(s);
        }
    }
    if let Some(p) = all(&binding, "progress").first() {
        let get = |n: &str| bound(attr(p, n), &t.data);
        lines.extend([get("title"), get("status")].into_iter().filter(|s| !s.trim().is_empty()));
        let value = get("value").trim().parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0));
        let said = get("valueStringOverride");
        let label = match value {
            _ if !said.is_empty() => said,
            Some(v) => format!("{:.0}%", v * 100.0),
            None => String::new(),
        };
        c.progress = Some(Progress { value, label });
    }
    if !lines.is_empty() {
        c.title = lines.remove(0);
        c.body = lines.join("\n");
    }
    c.long = attr(&root, "duration") == "long";
    c.stays = ["incomingCall", "alarm", "reminder", "urgent"].contains(&attr(&root, "scenario").as_str());
    c.click = act(&attr(&root, "activationType"), attr(&root, "launch"));

    let inputs = all(&root, "input");
    let field = inputs.iter().find(|e| attr(e, "type") == "text");
    let actions: Vec<_> = all(&root, "action")
        .into_iter()
        .filter(|a| attr(a, "placement") != "contextMenu")
        .filter_map(|a| Some((act(&attr(&a, "activationType"), attr(&a, "arguments"))?, a)))
        .collect();
    c.keeps = actions.iter().any(|(_, a)| attr(a, "afterActivationBehavior") == "pendingUpdate");
    let sender = field.and_then(|f| {
        let id = attr(f, "id");
        // the button that names the field, or else the first one
        let i = actions.iter().position(|(_, a)| attr(a, "hint-inputId") == id).or(Some(0))?;
        let (act, a) = actions.get(i).filter(|a| matches!(a.0, Act::App(_)))?;
        let hint = [attr(f, "placeHolderContent"), attr(f, "title")].into_iter().find(|s| !s.is_empty());
        c.reply = Some(Reply { id, hint: hint.unwrap_or_default(), label: attr(a, "content"), act: act.clone() });
        Some(i)
    });
    c.inputs = inputs
        .iter()
        .map(|e| (attr(e, "id"), attr(e, "defaultInput")))
        .filter(|(id, _)| c.reply.as_ref().is_none_or(|r| r.id != *id))
        .collect();
    c.buttons = actions
        .into_iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != sender)
        .map(|(_, (act, a))| (attr(&a, "content"), act))
        .filter(|(label, _)| !label.trim().is_empty())
        .take(5)
        .collect();
    (!c.title.is_empty()).then_some(c)
}

impl Content {
    /// Without a way back to the program, its own buttons and the reply field would do nothing: they are left out.
    pub fn only_working(mut self, way_back: bool) -> Self {
        if !way_back {
            self.reply = None;
            self.buttons.retain(|(_, a)| !matches!(a, Act::App(_)));
        }
        self
    }
}

// ---------------------------------------------------------------- who sent it

fn reg(app: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key = crate::gui::w(&format!(r"Software\Classes\AppUserModelId\{app}"));
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().find_map(|root| {
        let mut b = [0u16; 1024];
        let mut n = size_of_val(&b) as u32;
        let e = unsafe {
            RegGetValueW(
                root,
                key.as_ptr(),
                crate::gui::w(value).as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                b.as_mut_ptr().cast(),
                &mut n,
            )
        };
        (e == 0).then(|| crate::gui::from_w(&b)).filter(|s| !s.is_empty())
    })
}

/// "@file.dll,-12" and "@{package?ms-resource:...}" name a text kept elsewhere.
fn resolved(s: String) -> Option<String> {
    if !s.starts_with('@') {
        return Some(s);
    }
    let mut b = [0u16; 512];
    let e = unsafe {
        windows_sys::Win32::UI::Shell::SHLoadIndirectString(
            crate::gui::w(&s).as_ptr(),
            b.as_mut_ptr(),
            b.len() as u32,
            std::ptr::null(),
        )
    };
    (e >= 0).then(|| crate::gui::from_w(&b)).filter(|s| !s.is_empty())
}

/// The program's entry in the Start menu's list of everything.
fn entry(app: &str) -> Option<windows::Win32::UI::Shell::IShellItem> {
    let path = HSTRING::from(format!(r"shell:AppsFolder\{app}"));
    unsafe { windows::Win32::UI::Shell::SHCreateItemFromParsingName(&path, None).ok() }
}

/// The name people know the program by.
pub fn name(app: &str) -> String {
    let listed = || unsafe {
        let s = entry(app)?.GetDisplayName(windows::Win32::UI::Shell::SIGDN_NORMALDISPLAY).ok()?;
        let name = s.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(s.0.cast()));
        name
    };
    reg(app, "DisplayName")
        .and_then(resolved)
        .or_else(listed)
        .unwrap_or_else(|| winrust_common::t!("Программа", "Program", pt: "Programa").into())
}

/// Its icon, `size` pixels; the caller owns the bitmap (premultiplied alpha).
pub fn icon(app: &str, size: i32) -> Option<isize> {
    use windows::Win32::{Foundation::SIZE, UI::Shell};
    let f: Shell::IShellItemImageFactory = entry(app)?.cast().ok()?;
    unsafe { f.GetImage(SIZE { cx: size, cy: size }, Shell::SIIGBF_ICONONLY).ok().map(|b| b.0 as isize) }
}

// ---------------------------------------------------------------- the way back to it

/// The COM class that takes the clicks: from the registry, the package or the Start menu shortcut, where each kind of
/// program declares it.
pub fn activator(app: &str) -> Option<GUID> {
    reg(app, "CustomActivator").and_then(|s| guid(&s)).or_else(|| packaged(app)).or_else(|| shortcut(app))
}

fn guid(s: &str) -> Option<GUID> {
    let hex: String = s.chars().filter(|c| !"{}-".contains(*c)).collect();
    let n = u128::from_str_radix(&hex, 16).ok().filter(|_| hex.len() == 32)?;
    Some(GUID::from_u128(n))
}

/// "family!app": its manifest says it.
fn packaged(app: &str) -> Option<GUID> {
    use windows_sys::Win32::Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily};
    let (family, id) = app.split_once('!')?;
    let family = crate::gui::w(family);
    let (mut count, mut chars) = (0, 0);
    let dir = unsafe {
        GetPackagesByPackageFamily(family.as_ptr(), &mut count, std::ptr::null_mut(), &mut chars, std::ptr::null_mut());
        if count == 0 {
            return None;
        }
        let (mut names, mut text) = (vec![std::ptr::null_mut(); count as usize], vec![0u16; chars as usize]);
        if GetPackagesByPackageFamily(family.as_ptr(), &mut count, names.as_mut_ptr(), &mut chars, text.as_mut_ptr())
            != 0
        {
            return None;
        }
        let mut b = [0u16; 1024];
        let mut n = b.len() as u32;
        if GetPackagePathByFullName(*names.first()?, &mut n, b.as_mut_ptr()) != 0 {
            return None;
        }
        crate::gui::from_w(&b)
    };
    let xml = std::fs::read_to_string(PathBuf::from(dir).join("AppxManifest.xml")).ok()?;
    manifest(&xml, id)
}

fn manifest(xml: &str, id: &str) -> Option<GUID> {
    let doc = XmlDocument::new().ok()?;
    doc.LoadXml(&HSTRING::from(xml.trim_start_matches('\u{feff}'))).ok()?;
    let app = all(&doc.DocumentElement().ok()?, "Application")
        .into_iter()
        .find(|e| attr(e, "Id").eq_ignore_ascii_case(id))?
        .GetXml()
        .ok()?
        .to_string();
    let at = app.find("ToastActivatorCLSID=")? + "ToastActivatorCLSID=".len() + 1;
    guid(app[at..].split(['"', '\'']).next()?)
}

fn shortcut(app: &str) -> Option<GUID> {
    const KEYS: windows::core::GUID = GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3);
    use windows::Win32::Foundation::PROPERTYKEY;
    let named: Vec<u8> = app.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut dirs: Vec<PathBuf> = ["APPDATA", "ProgramData"]
        .iter()
        .filter_map(|v| Some(PathBuf::from(std::env::var_os(v)?).join(r"Microsoft\Windows\Start Menu\Programs")))
        .collect();
    while let Some(d) = dirs.pop() {
        for f in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let path = f.path();
            if f.file_type().is_ok_and(|t| t.is_dir()) {
                dirs.push(path);
                continue;
            }
            if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case("lnk"))
                || f.metadata().map_or(0, |m| m.len()) > 1 << 20
            {
                continue;
            }
            // asking the shell about every shortcut takes long: only the ones that hold the name
            let Ok(bytes) = std::fs::read(&path) else { continue };
            if !bytes.windows(named.len()).any(|w| w == named) {
                continue;
            }
            let read = || unsafe {
                let path = HSTRING::from(path.as_os_str());
                let s: IPropertyStore = SHGetPropertyStoreFromParsingName(&path, None, GPS_DEFAULT).ok()?;
                let id = s.GetValue(&PROPERTYKEY { fmtid: KEYS, pid: 5 }).ok()?;
                if !id.to_string().eq_ignore_ascii_case(app) {
                    return None;
                }
                let class = s.GetValue(&PROPERTYKEY { fmtid: KEYS, pid: 26 }).ok()?;
                PropVariantToGUID(&class).ok().filter(|g| *g != GUID::zeroed())
            };
            if let Some(g) = read() {
                return Some(g);
            }
        }
    }
    None
}

pub fn start_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); // what the shell asks for
    }
}

/// Hands `args` and what was typed to the program, starting it when it is closed. Waits for it: not for a window thread.
pub fn activate(app: &str, class: &GUID, args: &str, inputs: &[(String, String)]) -> bool {
    let texts: Vec<_> = inputs.iter().map(|(k, v)| (HSTRING::from(k), HSTRING::from(v))).collect();
    let data: Vec<_> = texts
        .iter()
        .map(|(k, v)| NOTIFICATION_USER_INPUT_DATA { Key: PCWSTR(k.as_ptr()), Value: PCWSTR(v.as_ptr()) })
        .collect();
    unsafe {
        let Ok(back) = CoCreateInstance::<_, INotificationActivationCallback>(class, None, CLSCTX_LOCAL_SERVER) else {
            return false;
        };
        let _ = CoAllowSetForegroundWindow(&back, None);
        back.Activate(&HSTRING::from(app), &HSTRING::from(args), &data).is_ok()
    }
}

/// Takes notifications out of Windows' own list, as opening or dismissing one there does.
pub fn forget(ids: &[u32]) {
    use windows::UI::Notifications::Management::UserNotificationListener;
    if let Ok(l) = UserNotificationListener::Current() {
        for id in ids {
            let _ = l.RemoveNotification(*id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toast(xml: &str, data: &[(&str, &str)]) -> Toast {
        let data = data.iter().map(|d| (d.0.to_string(), d.1.to_string())).collect();
        Toast { id: 1, app: "x".into(), xml: xml.into(), at: 0, data }
    }

    #[test]
    fn a_message_with_a_reply() {
        let t = toast(
            r#"<toast launch="chat=7"><visual><binding template="ToastGeneric"><text>Marina</text><text>Confirmo &amp; aviso?</text>
               <text placement="attribution">web.chat.com</text></binding></visual><actions>
               <input id="box" type="text" placeHolderContent="Responder"/>
               <action content="Enviar" arguments="send" hint-inputId="box" activationType="background"/>
               <action content="Silenciar" arguments="mute"/>
               <action content="Ajustes" arguments="set" placement="contextMenu"/></actions></toast>"#,
            &[],
        );
        let c = content(&t).unwrap();
        assert_eq!((c.title.as_str(), c.body.as_str(), c.by.as_str()), ("Marina", "Confirmo & aviso?", "web.chat.com"));
        let r = c.reply.clone().unwrap();
        assert_eq!((r.id.as_str(), r.hint.as_str(), r.label.as_str()), ("box", "Responder", "Enviar"));
        assert_eq!(r.act, Act::App("send".into()));
        assert_eq!(c.buttons, [("Silenciar".into(), Act::App("mute".into()))]);
        assert_eq!(c.click, Some(Act::App("chat=7".into())));
        let c = c.only_working(false);
        assert!(c.reply.is_none() && c.buttons.is_empty());
    }

    #[test]
    fn progress_follows_what_the_program_says() {
        let xml = r#"<toast><visual><binding template="ToastGeneric"><text>Baixando</text>
            <progress value="{v}" status="{s}" valueStringOverride="{o}"/></binding></visual></toast>"#;
        let c = content(&toast(xml, &[("v", "0.68"), ("s", "14 MB de 21 MB")])).unwrap();
        assert_eq!(c.body, "14 MB de 21 MB");
        assert_eq!(c.progress, Some(Progress { value: Some(0.68), label: "68%".into() }));
        let c = content(&toast(xml, &[("v", "indeterminate"), ("o", "2 de 5")])).unwrap();
        assert_eq!(c.progress, Some(Progress { value: None, label: "2 de 5".into() }));
        assert_eq!(content(&toast(xml, &[("v", "NaN")])).unwrap().progress.unwrap().value, None);
    }

    #[test]
    fn links_open_and_paths_do_not() {
        let t = |args: &str| {
            let xml = format!(
                r#"<toast><visual><binding template="ToastText02"><text id="1">a</text></binding></visual><actions>
                <action content="b" activationType="protocol" arguments="{args}"/>
                <action content="c" activationType="system" arguments="dismiss"/>
                <action content="d" activationType="system" arguments="snooze"/></actions></toast>"#
            );
            content(&toast(&xml, &[])).unwrap().buttons
        };
        assert_eq!(t("ms-settings:windowsupdate").len(), 2);
        assert_eq!(t(r"C:\Windows\System32\cmd.exe"), [("c".to_string(), Act::Close)]);
        assert_eq!(t("calc.exe").len(), 1);
        for no in [
            "shell:startup",
            "url:file:///C:/x/a.exe",
            "file:///C:/x/a.exe",
            "FILE:///C:/a.%65xe",
            "file:///C:/x/a.exe%20",
            "file:///C:/x/a.exe.",
            "file:///C:/x/a.settingcontent-ms",
            "file:///C:/x/a",
            "file:///C:/x/a.exe:b.txt",
            "file://server/x/a.txt",
            "file:////server/a.txt",
            "file:///%5C%5Cserver/a.txt",
        ] {
            assert_eq!(link(no), None, "{no}");
        }
        let dir = std::env::temp_dir().join(format!("winrust link {}", std::process::id()));
        std::fs::create_dir_all(dir.join("calc")).unwrap();
        std::fs::write(dir.join("calc.exe"), "").unwrap();
        std::fs::write(dir.join("minha nota.pdf"), "").unwrap();
        let url = |name: &str| format!("file:///{}", dir.join(name).display()).replace('\\', "/").replace(' ', "%20");
        let got = ["minha nota.pdf", "calc", "calc.exe", "falta.pdf"].map(|n| link(&url(n)));
        std::fs::remove_dir_all(&dir).unwrap();
        let at = |name: &str| Some(dir.join(name).display().to_string());
        assert_eq!(got, [at("minha nota.pdf"), at("calc\\"), None, None]);
        assert_eq!(link("file:///C:/Windows").as_deref(), Some("C:\\Windows\\"));
        assert_eq!(link("file:///C:/").as_deref(), Some("C:\\"));
        assert!(link("https://a.b/c.exe").is_some());
        assert!(content(&toast("<toast", &[])).is_none());
    }

    #[test]
    fn the_manifest_names_the_class_of_each_app() {
        let xml = r#"<Package xmlns="a" xmlns:desktop="b"><Applications><Application Id="Other"/>
            <Application Id="App"><Extensions><desktop:Extension><desktop:ToastNotificationActivation
            ToastActivatorCLSID="bebd6a5e-1b14-4a57-a195-c772d28b6d15"/></desktop:Extension></Extensions></Application>
            </Applications></Package>"#;
        assert_eq!(manifest(xml, "App"), Some(GUID::from_u128(0xbebd6a5e_1b14_4a57_a195_c772d28b6d15)));
        assert_eq!(manifest(xml, "Other"), None);
    }

    type Got = std::sync::mpsc::Sender<(String, String, Vec<(String, String)>)>;

    #[windows::core::implement(INotificationActivationCallback)]
    struct Program(Got);

    impl windows::Win32::UI::Notifications::INotificationActivationCallback_Impl for Program_Impl {
        fn Activate(
            &self,
            app: &PCWSTR,
            args: &PCWSTR,
            data: *const NOTIFICATION_USER_INPUT_DATA,
            count: u32,
        ) -> windows::core::Result<()> {
            unsafe {
                let data = if count == 0 { &[] } else { std::slice::from_raw_parts(data, count as usize) };
                let typed = data.iter().map(|d| (d.Key.to_string().unwrap(), d.Value.to_string().unwrap())).collect();
                self.0.send((app.to_string()?, args.to_string()?, typed)).unwrap();
            }
            Ok(())
        }
    }

    #[windows::core::implement(windows::Win32::System::Com::IClassFactory)]
    struct Factory(Got);

    impl windows::Win32::System::Com::IClassFactory_Impl for Factory_Impl {
        fn CreateInstance(
            &self,
            _: windows::core::Ref<windows::core::IUnknown>,
            iid: *const GUID,
            out: *mut *mut core::ffi::c_void,
        ) -> windows::core::Result<()> {
            let p: INotificationActivationCallback = Program(self.0.clone()).into();
            unsafe { p.query(iid, out).ok() }
        }
        fn LockServer(&self, _: windows::core::BOOL) -> windows::core::Result<()> {
            Ok(())
        }
    }

    /// The whole way through COM, with a stand-in for the program in this process; nothing is registered on disk.
    #[test]
    fn a_reply_reaches_the_program() {
        use windows::Win32::System::Com::{
            CoRegisterClassObject, CoRevokeClassObject, IClassFactory, REGCLS_MULTIPLEUSE,
        };
        start_com();
        let class = GUID::from_u128(0x5b0c7c9e_2f0b_4f5e_9d0a_7a6f3f1f7e21);
        let (tx, rx) = std::sync::mpsc::channel();
        let f: IClassFactory = Factory(tx).into();
        let cookie = unsafe { CoRegisterClassObject(&class, &f, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE) }.unwrap();
        assert!(activate("chat.app", &class, "send", &[("box".into(), "já vou às 15h".into())]));
        assert_eq!(
            rx.recv().unwrap(),
            ("chat.app".into(), "send".into(), vec![("box".into(), "já vou às 15h".into())])
        );
        unsafe { CoRevokeClassObject(cookie) }.unwrap();
        assert!(!activate("chat.app", &GUID::from_u128(1), "send", &[]));
    }

    /// Who sent the notifications on this PC, with no text of them: -- --ignored --nocapture who_sent
    #[test]
    #[ignore]
    fn who_sent_what_is_here() {
        start_com();
        let mut seen = std::collections::HashSet::new();
        let list = winrust_common::wpn::toasts(None).unwrap();
        for t in list.iter().filter(|t| seen.insert(t.app.clone())) {
            let c = content(t);
            let n = c.as_ref().map(|c| (c.buttons.len(), c.reply.is_some(), c.progress.is_some()));
            let at = std::time::Instant::now();
            let found = activator(&t.app);
            println!("{} | {} | {found:?} {:?} | buttons, reply, progress {n:?}", t.app, name(&t.app), at.elapsed());
        }
        for app in
            ["5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App", "Chrome", "Windows.SystemToast.WindowsUpdate.MoNotification"]
        {
            println!("{app} | {} | {:?} | icon {}", name(app), activator(app), icon(app, 18).is_some());
        }
    }
}
