//! Native city picker. The dialog owns the receiver and never waits for the network.
use super::{City, Uri, get_json};
use crate::*;
use std::sync::mpsc::{Receiver, channel};
use windows_sys::Win32::UI::Controls::EM_SETLIMITTEXT;

// Control IDs in app.rc.
const DIALOG: usize = 200;
const QUERY: i32 = 201;
const SEARCH: i32 = 202;
const RESULTS: i32 = 203;
const STATUS: i32 = 204;
const PROMPT: i32 = 205;

#[derive(Default)]
struct Picker {
    results: Vec<City>,
    search: Option<Receiver<Option<Vec<City>>>>,
}

pub(crate) unsafe fn choose_city(owner: HWND) {
    if fly::PREVIEW.load(Relaxed) {
        return;
    }
    let mut picker = Picker::default();
    DialogBoxParamW(GetModuleHandleW(null()), DIALOG as _, owner, Some(dialog), (&mut picker as *mut Picker) as _);
}

unsafe extern "system" fn dialog(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        SetWindowLongPtrW(h, GWLP_USERDATA, lp);
        SetWindowTextW(
            h,
            wide(t!("Город для прогноза", "Forecast city", pt: "Cidade da previsão", es: "Ciudad del pronóstico"))
                .as_ptr(),
        );
        for (id, label) in [
            (
                PROMPT,
                t!("Город или почтовый индекс", "City or postal code", pt: "Cidade ou CEP", es: "Ciudad o código postal"),
            ),
            (SEARCH, t!("Поиск", "Search", pt: "Buscar", es: "Buscar")),
            (IDOK, t!("Выбрать", "Select", pt: "Selecionar", es: "Seleccionar")),
            (IDCANCEL, t!("Отмена", "Cancel", pt: "Cancelar", es: "Cancelar")),
        ] {
            SetDlgItemTextW(h, id, wide(label).as_ptr());
        }
        SendDlgItemMessageW(h, QUERY, EM_SETLIMITTEXT, 100, 0);
        enable(h, IDOK, false);
        return 1;
    }
    let command = (msg, (wp & 0xffff) as i32);
    match command {
        (WM_COMMAND, IDCANCEL) | (WM_CLOSE, _) => {
            EndDialog(h, 0);
            return 1;
        }
        (WM_COMMAND, RESULTS) if (wp >> 16) as u32 == LBN_DBLCLK => {}
        (WM_COMMAND, SEARCH | IDOK) | (WM_TIMER, 1) => {}
        _ => return 0,
    }
    let Some(picker) = (GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Picker).as_mut() else { return 0 };
    match command {
        (WM_COMMAND, SEARCH) => search(h, picker),
        (WM_COMMAND, RESULTS) if (wp >> 16) as u32 == LBN_DBLCLK => select(h, picker),
        (WM_COMMAND, IDOK) => select(h, picker),
        (WM_TIMER, 1) => deliver(h, picker),
        _ => return 0,
    }
    1
}

unsafe fn enable(h: HWND, id: i32, on: bool) {
    EnableWindow(GetDlgItem(h, id), on as i32);
}

unsafe fn status(h: HWND, message: &str) {
    SetDlgItemTextW(h, STATUS, wide(message).as_ptr());
}

unsafe fn search(h: HWND, picker: &mut Picker) {
    if picker.search.is_some() {
        return;
    }
    let mut buf = [0u16; 101];
    GetDlgItemTextW(h, QUERY, buf.as_mut_ptr(), buf.len() as i32);
    let input = wstr_of(&buf).trim().to_owned();
    if input.chars().count() < 2 {
        status(
            h,
            t!("Введите минимум два символа.", "Enter at least two characters.", pt: "Digite pelo menos dois caracteres.", es: "Escribe al menos dos caracteres."),
        );
        return;
    }
    let language =
        t!("ru", "en", pt: "pt", es: "es", de: "de", fr: "fr", ja: "ja", zh: "zh", tw: "zh", tr: "tr", ko: "ko");
    picker.results.clear();
    SendDlgItemMessageW(h, RESULTS, LB_RESETCONTENT, 0, 0);
    enable(h, QUERY, false);
    enable(h, SEARCH, false);
    enable(h, IDOK, false);
    status(h, t!("Поиск…", "Searching…", pt: "Buscando…", es: "Buscando…"));
    let (tx, rx) = channel();
    picker.search = Some(rx);
    SetTimer(h, 1, 100, None);
    std::thread::spawn(move || {
        let _ = tx.send(cities(&input, language));
    });
}

fn cities(query: &str, language: &str) -> Option<Vec<City>> {
    let url = || {
        let query = Uri::EscapeComponent(&query.into()).ok()?.to_string();
        Some(format!("https://geocoding-api.open-meteo.com/v1/search?name={query}&count=10&language={language}"))
    };
    get_json(url, |root| {
        let Some(found) = root.GetNamedArray(&"results".into()).ok() else { return Some(Vec::new()) };
        let city = |i| {
            let item = found.GetObjectAt(i).ok()?;
            let string = |key: &str| item.GetNamedString(&key.into()).ok().map(|s| s.to_string());
            let name = string("name")?;
            let admin = string("admin1").filter(|admin| *admin != name);
            let country = string("country_code");
            let label = [Some(name), admin, country].into_iter().flatten().collect::<Vec<_>>().join(", ");
            City::new(
                &label,
                item.GetNamedNumber(&"latitude".into()).ok()?,
                item.GetNamedNumber(&"longitude".into()).ok()?,
            )
        };
        Some((0..found.Size().ok()?.min(10)).filter_map(city).collect())
    })
}

unsafe fn deliver(h: HWND, picker: &mut Picker) {
    use std::sync::mpsc::TryRecvError;
    let Some(search) = &picker.search else { return };
    let results = match search.try_recv() {
        Ok(results) => results,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => None,
    };
    picker.search = None;
    KillTimer(h, 1);
    enable(h, QUERY, true);
    enable(h, SEARCH, true);
    let Some(cities) = results else {
        status(
            h,
            t!("Ошибка поиска.", "Search unavailable.", pt: "Busca indisponível.", es: "Búsqueda no disponible."),
        );
        SetFocus(GetDlgItem(h, QUERY));
        return;
    };
    for city in cities {
        let label = wide(&city.name);
        if SendDlgItemMessageW(h, RESULTS, LB_ADDSTRING, 0, label.as_ptr() as isize) >= 0 {
            picker.results.push(city);
        }
    }
    if picker.results.is_empty() {
        status(
            h,
            t!("Город не найден.", "No cities found.", pt: "Nenhuma cidade encontrada.", es: "No se encontraron ciudades."),
        );
        SetFocus(GetDlgItem(h, QUERY));
    } else {
        status(
            h,
            t!("Выберите город в списке.", "Choose a city from the list.", pt: "Escolha uma cidade da lista.", es: "Elige una ciudad de la lista."),
        );
        SendDlgItemMessageW(h, RESULTS, LB_SETCURSEL, 0, 0);
        enable(h, IDOK, true);
        SetFocus(GetDlgItem(h, IDOK));
    }
}

unsafe fn select(h: HWND, picker: &Picker) {
    let i = SendDlgItemMessageW(h, RESULTS, LB_GETCURSEL, 0, 0);
    let Some(city) = picker.results.get(i as usize) else { return };
    if city.clone().save().is_ok() {
        super::tick();
        EndDialog(h, 1);
    } else {
        status(
            h,
            t!("Не удалось сохранить город.", "Could not save the city.", pt: "Não foi possível salvar a cidade.", es: "No se pudo guardar la ciudad."),
        );
    }
}
