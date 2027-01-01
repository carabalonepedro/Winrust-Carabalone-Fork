//! Inline city picker painted inside the weather tab of the usage flyout.
//! Geocoding uses OpenStreetMap Nominatim so small towns, postal codes (CEPs) and "City - State" queries work reliably.
use super::{City, Uri, http_get, rect};
use crate::{usage::Hit, *};
use std::{
    cell::RefCell,
    collections::HashSet,
    sync::mpsc::{Receiver, TryRecvError, channel},
};
use windows::Data::Json::{JsonArray, JsonObject};

const MAX_ROWS: usize = 7;
const ROW_Y: i32 = 186;
const ROW_PITCH: i32 = 50;
const ROW_H: i32 = 44;

const BR_STATES: [&str; 27] = [
    "acre",
    "alagoas",
    "amapa",
    "amazonas",
    "bahia",
    "ceara",
    "distrito federal",
    "espirito santo",
    "goias",
    "maranhao",
    "mato grosso",
    "mato grosso do sul",
    "minas gerais",
    "para",
    "paraiba",
    "parana",
    "pernambuco",
    "piaui",
    "rio de janeiro",
    "rio grande do norte",
    "rio grande do sul",
    "rondonia",
    "roraima",
    "santa catarina",
    "sao paulo",
    "sergipe",
    "tocantins",
];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PlaceRank {
    Primary,
    Secondary,
    Other,
}

#[derive(Default)]
struct Picker {
    open: bool,
    query: String,
    searched: String,
    sel_all: bool,
    caret_at: u64,
    results: Vec<City>,
    selected: usize,
    status: String,
    seq: u64,
    search: Option<(u64, Receiver<Option<Vec<City>>>)>,
}

thread_local! {
    static PICKER: RefCell<Picker> = RefCell::new(Picker::default());
}

pub(crate) fn is_open() -> bool {
    PICKER.with_borrow(|p| p.open)
}

pub(crate) fn open() {
    if fly::PREVIEW.load(Relaxed) {
        return;
    }
    let now = unsafe { now_ms() };
    PICKER.with_borrow_mut(|p| {
        p.open = true;
        p.query.clear();
        p.searched.clear();
        p.sel_all = false;
        p.caret_at = now;
        p.results.clear();
        p.selected = 0;
        p.search = None;
        p.seq = p.seq.wrapping_add(1);
        p.status = hint_idle().into();
    });
    crate::usage::set_caret_timer(true);
}

pub(crate) fn close() {
    let was_open = PICKER.with_borrow_mut(|p| {
        let had = p.open;
        if !p.open && p.search.is_none() {
            return false;
        }
        p.open = false;
        p.sel_all = false;
        p.search = None;
        p.seq = p.seq.wrapping_add(1);
        had
    });
    if was_open {
        crate::usage::set_caret_timer(false);
    }
}

fn back_button() -> RECT {
    rect(340, 66, 420, 94)
}

fn input_box() -> RECT {
    rect(20, 108, 334, 148)
}

fn search_button() -> RECT {
    rect(342, 108, 420, 148)
}

fn row_rect(i: usize) -> RECT {
    let y = ROW_Y + i as i32 * ROW_PITCH;
    rect(20, y, 420, y + ROW_H)
}

pub(crate) fn rects() -> Vec<(RECT, Hit)> {
    poll();
    let count = PICKER.with_borrow(|p| p.results.len().min(MAX_ROWS));
    let mut v = Vec::with_capacity(count + 3);
    v.push((back_button(), Hit::CityBack));
    v.push((input_box(), Hit::CityInput));
    v.push((search_button(), Hit::CitySearch));
    for i in 0..count {
        v.push((row_rect(i), Hit::CityPick(i as u8)));
    }
    v
}

pub(crate) fn click(h: Hit) {
    match h {
        Hit::CityBack => close(),
        Hit::CityInput => {
            let now = unsafe { now_ms() };
            PICKER.with_borrow_mut(|p| {
                p.sel_all = false;
                p.caret_at = now;
            });
        }
        Hit::CitySearch => start_search(),
        Hit::CityPick(i) => pick(i as usize),
        _ => {}
    }
}

fn cancel_in_flight(p: &mut Picker) {
    if p.search.take().is_some() {
        p.seq = p.seq.wrapping_add(1);
        p.status = hint_idle().into();
    }
}

pub(crate) fn key_down(vk: u16) -> bool {
    if !is_open() {
        return false;
    }
    match vk {
        VK_UP => {
            PICKER.with_borrow_mut(|p| {
                if !p.results.is_empty() {
                    p.selected = p.selected.saturating_sub(1);
                }
            });
            true
        }
        VK_DOWN => {
            PICKER.with_borrow_mut(|p| {
                let n = p.results.len().min(MAX_ROWS);
                if n > 0 {
                    p.selected = (p.selected + 1).min(n - 1);
                }
            });
            true
        }
        VK_LEFT | VK_RIGHT => true, // stay inside the input instead of switching usage tabs
        VK_DELETE => {
            PICKER.with_borrow_mut(|p| {
                if p.sel_all {
                    p.query.clear();
                    p.sel_all = false;
                    cancel_in_flight(p);
                }
            });
            true
        }
        _ => false,
    }
}

pub(crate) unsafe fn on_char(hw: HWND, c: u32) {
    if !is_open() {
        return;
    }
    if c == 27 {
        close();
        return;
    }
    if c == 13 {
        let pick_now = PICKER.with_borrow(|p| {
            p.search.is_none() && !p.results.is_empty() && !p.searched.is_empty() && p.query.trim() == p.searched
        });
        if pick_now {
            let sel = PICKER.with_borrow(|p| p.selected);
            pick(sel);
        } else {
            start_search();
        }
        return;
    }
    let now = now_ms();
    PICKER.with_borrow_mut(|p| {
        p.caret_at = now;
        let all = std::mem::replace(&mut p.sel_all, false);
        let mut edited = false;
        match c {
            1 => p.sel_all = !p.query.is_empty(), // Ctrl+A
            22 => {
                // Ctrl+V
                if let Some(clip) = crate::hist::read_text(hw) {
                    if all {
                        p.query.clear();
                    }
                    let room = 100usize.saturating_sub(p.query.chars().count());
                    let prev_len = p.query.len();
                    p.query.extend(clip.chars().filter(|ch| !ch.is_control()).take(room));
                    edited = all || p.query.len() != prev_len;
                }
            }
            127 => {
                // Ctrl+Backspace: remove the last word
                if all {
                    p.query.clear();
                    edited = true;
                } else if !p.query.is_empty() {
                    let t = p.query.trim_end().len();
                    p.query.truncate(p.query[..t].rfind(' ').map_or(0, |i| i + 1));
                    edited = true;
                }
            }
            8 => {
                if all {
                    p.query.clear();
                    edited = true;
                } else {
                    edited = p.query.pop().is_some();
                }
            }
            _ => {
                if let Some(ch) = char::from_u32(c).filter(|_| c >= 32) {
                    if all {
                        p.query.clear();
                    }
                    if p.query.chars().count() < 100 {
                        p.query.push(ch);
                        edited = true;
                    }
                }
            }
        }
        if edited {
            cancel_in_flight(p);
        }
    });
}

fn start_search() {
    let req = PICKER.with_borrow_mut(|p| {
        let input = p.query.trim().to_owned();
        if input.chars().count() < 2 {
            cancel_in_flight(p);
            p.status = t!(
                "Введите минимум два символа.",
                "Enter at least two characters.",
                pt: "Digite pelo menos dois caracteres.",
                es: "Escribe al menos dos caracteres."
            )
            .into();
            return None;
        }
        if p.search.is_some() && p.searched == input {
            return None;
        }
        p.results.clear();
        p.selected = 0;
        p.searched = input.clone();
        p.status = t!("Поиск…", "Searching…", pt: "Buscando…", es: "Buscando…").into();
        p.seq = p.seq.wrapping_add(1);
        let seq = p.seq;
        let (tx, rx) = channel();
        p.search = Some((seq, rx));
        Some((input, tx))
    });
    let Some((input, tx)) = req else { return };
    let language =
        t!("ru", "en", pt: "pt", es: "es", de: "de", fr: "fr", ja: "ja", zh: "zh", tw: "zh", tr: "tr", ko: "ko");
    std::thread::spawn(move || {
        let _ = tx.send(cities(&input, language));
        crate::usage::notify();
    });
}

fn poll() {
    PICKER.with_borrow_mut(|p| {
        let Some((seq, rx)) = p.search.as_ref() else { return };
        let res = match rx.try_recv() {
            Ok(v) => v,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => None,
        };
        let same = *seq == p.seq;
        p.search = None;
        if !same {
            return;
        }
        let Some(found) = res else {
            p.status = t!(
                "Ошибка поиска.",
                "Search unavailable.",
                pt: "Busca indisponível.",
                es: "Búsqueda no disponible."
            )
            .into();
            return;
        };
        p.results = found;
        p.selected = 0;
        p.status = if p.results.is_empty() {
            t!(
                "Город не найден.",
                "No cities found.",
                pt: "Nenhuma cidade encontrada.",
                es: "No se encontraron ciudades."
            )
            .into()
        } else {
            t!(
                "Выберите город в списке.",
                "Choose a city from the list.",
                pt: "Escolha uma cidade na lista.",
                es: "Elige una ciudad de la lista."
            )
            .into()
        };
    });
}

fn pick(i: usize) {
    let city = PICKER.with_borrow(|p| p.results.get(i).cloned());
    let Some(city) = city else { return };
    city.save();
    close();
    super::tick();
    crate::usage::notify();
    crate::widgets::refresh_weather();
}

fn hint_idle() -> &'static str {
    t!(
        "Введите город, регион или индекс и нажмите Enter.",
        "Type a city, state or postal code and press Enter.",
        pt: "Digite cidade, estado ou CEP e pressione Enter.",
        es: "Escribe ciudad, estado o código postal y pulsa Enter."
    )
}

fn ascii_fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

fn is_br_state(s: &str) -> bool {
    let folded = ascii_fold(s.trim());
    BR_STATES.contains(&folded.as_str())
}

/// Turns Brazilian/informal separators ("posse -goias", "posse-goias", "posse-go", "Posse – GO", "Posse/GO")
/// and unhyphenated 8-digit Brazilian CEPs ("73900000" -> "73900-000") into Nominatim-friendly queries,
/// while keeping hyphenated place names ("Xique-Xique", "Saint-Denis") intact.
fn normalize_query(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() == 8 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return format!("{}-{}", &trimmed[..5], &trimmed[5..]);
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let mut out = String::with_capacity(trimmed.len() + 4);
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '/' {
            out.push_str(", ");
            i += 1;
            continue;
        }
        if matches!(ch, '-' | '–' | '—') {
            let prev = i.checked_sub(1).and_then(|j| chars.get(j).copied());
            let next = chars.get(i + 1).copied();
            let spaced = prev.is_some_and(char::is_whitespace) || next.is_some_and(char::is_whitespace);
            let digits_around = prev.is_some_and(|c| c.is_ascii_digit()) && next.is_some_and(|c| c.is_ascii_digit());
            let tail: String = chars[i + 1..].iter().collect();
            let trailing_uf = !prev.is_some_and(|c| c.is_ascii_digit())
                && tail.len() == 2
                && tail.bytes().all(|b| b.is_ascii_alphabetic());
            let trailing_state = !prev.is_some_and(|c| c.is_ascii_digit()) && is_br_state(&tail);
            if !digits_around && (spaced || trailing_uf || trailing_state || ch != '-') {
                out.push_str(", ");
                i += 1;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out.split(',')
        .map(|part| part.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

fn cities(query: &str, language: &str) -> Option<Vec<City>> {
    let normalized = normalize_query(query);
    if normalized.chars().count() < 2 {
        return Some(Vec::new());
    }
    let url = || {
        let encoded = Uri::EscapeComponent(&normalized.into()).ok()?.to_string();
        Some(format!(
            "https://nominatim.openstreetmap.org/search?q={encoded}&format=jsonv2&limit=10&addressdetails=1&accept-language={language}"
        ))
    };
    let body = http_get(url)?;
    parse_nominatim(&body)
}

fn parse_nominatim(json: &str) -> Option<Vec<City>> {
    let arr = JsonArray::Parse(&json.into()).ok()?;
    let mut ranked: Vec<(PlaceRank, City)> = Vec::new();
    for i in 0..arr.Size().ok()?.min(15) {
        let Ok(item) = arr.GetObjectAt(i) else { continue };
        let Some((rank, city)) = parse_item(&item) else { continue };
        ranked.push((rank, city));
    }
    if ranked.iter().any(|(rank, _)| *rank != PlaceRank::Other) {
        ranked.retain(|(rank, _)| *rank != PlaceRank::Other);
    }
    ranked.sort_by_key(|(rank, _)| *rank);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (_, city) in ranked {
        let key = city.name.to_lowercase();
        if seen.insert(key) {
            out.push(city);
            if out.len() >= MAX_ROWS {
                break;
            }
        }
    }
    Some(out)
}

fn parse_item(item: &JsonObject) -> Option<(PlaceRank, City)> {
    let get_str = |obj: &JsonObject, key: &str| {
        obj.GetNamedString(&key.into()).ok().map(|s| s.to_string()).filter(|s| !s.trim().is_empty())
    };
    let lat = get_str(item, "lat")?.parse::<f64>().ok()?;
    let lon = get_str(item, "lon")?.parse::<f64>().ok()?;
    let addresstype = get_str(item, "addresstype").unwrap_or_default();
    let category = get_str(item, "category").unwrap_or_default();
    let addr = item.GetNamedObject(&"address".into()).ok();
    let addr_first = |keys: &[&str]| addr.as_ref().and_then(|a| keys.iter().find_map(|k| get_str(a, k)));

    let raw_name = get_str(item, "name");
    let locality = addr_first(&["city", "town", "municipality", "village", "hamlet", "county"]);
    let prefer_locality = matches!(
        addresstype.as_str(),
        "postcode" | "road" | "house" | "building" | "neighbourhood" | "quarter" | "residential"
    );
    let name = if prefer_locality { locality.clone().or(raw_name)? } else { raw_name.or_else(|| locality.clone())? };
    let parent_city = matches!(addresstype.as_str(), "district" | "suburb" | "village" | "hamlet")
        .then(|| addr_first(&["city", "town", "municipality"]))
        .flatten()
        .filter(|m| !m.eq_ignore_ascii_case(&name));
    let admin = addr_first(&["state", "province", "region", "county"]).filter(|a| {
        !a.eq_ignore_ascii_case(&name) && parent_city.as_deref().is_none_or(|m| !a.eq_ignore_ascii_case(m))
    });
    let country = addr_first(&["country_code"]).map(|cc| cc.to_uppercase()).or_else(|| addr_first(&["country"]));
    let label = [Some(name), parent_city, admin, country].into_iter().flatten().collect::<Vec<_>>().join(", ");
    let rank = match addresstype.as_str() {
        "city" | "town" | "municipality" | "village" | "hamlet" | "postcode" => PlaceRank::Primary,
        "district" | "suburb" | "city_district" | "county" | "state" | "administrative" => PlaceRank::Secondary,
        _ if matches!(category.as_str(), "place" | "boundary") => PlaceRank::Secondary,
        _ => PlaceRank::Other,
    };
    Some((rank, City::new(&label, lat, lon)?))
}

fn split_label(label: &str) -> (&str, Option<&str>) {
    match label.split_once(", ") {
        Some((head, tail)) => (head, Some(tail)),
        None => (label, None),
    }
}

pub(crate) unsafe fn paint(dc: HDC, over: Option<Hit>) {
    poll();
    let p = pal();
    let t = tok();
    let card = mix(p.bg, p.text, 0.055);
    let put = |px, weight, s: &str, rc, ink, align| {
        SelectObject(dc, fnt(px, weight, false));
        text(dc, s, rc, ink, align);
    };

    // Header
    put(
        16,
        600,
        t!("Выбрать город", "Choose a city", pt: "Escolher cidade", es: "Elegir ciudad"),
        rect(24, 66, 332, 94),
        p.text,
        DT_LEFT | DT_END_ELLIPSIS,
    );
    let back = back_button();
    let hb = motion::hover(700_143, over == Some(Hit::CityBack));
    fill(dc, back, mix(card, p.hover, hb), sc(10));
    put(13, 600, t!("Назад", "Back", pt: "Voltar", es: "Volver"), back, mix(p.dim, p.text, hb), DT_CENTER);

    let (q, sel_all, caret_at, searching, status, results, selected) = PICKER.with_borrow(|s| {
        (s.query.clone(), s.sel_all, s.caret_at, s.search.is_some(), s.status.clone(), s.results.clone(), s.selected)
    });

    // Search input (same accent-bordered rounded field as topbar's Start and Wi-Fi password inputs)
    let inp = input_box();
    fill(dc, inp, p.accent, sc(12));
    fill(
        dc,
        RECT { left: inp.left + sc(2), top: inp.top + sc(2), right: inp.right - sc(2), bottom: inp.bottom - sc(2) },
        mix(p.bg, p.text, 0.045),
        sc(10),
    );
    SelectObject(dc, fnt(15, 400, true));
    text(dc, "\u{E721}", RECT { left: inp.left + sc(8), right: inp.left + sc(36), ..inp }, p.dim, DT_CENTER);

    let text_left = inp.left + sc(38);
    let text_right = inp.right - sc(12);
    let text_rc = RECT { left: text_left, top: inp.top, right: text_right, bottom: inp.bottom };
    let caret_on = (now_ms().saturating_sub(caret_at) / 530).is_multiple_of(2);
    SelectObject(dc, fnt(15, 400, false));
    if q.is_empty() {
        text(
            dc,
            t!("Город или индекс", "City, state or postal code", pt: "Cidade, estado ou CEP", es: "Ciudad o código postal"),
            text_rc,
            p.dim,
            DT_LEFT | DT_END_ELLIPSIS,
        );
        if caret_on {
            fill(
                dc,
                RECT {
                    left: text_left,
                    top: inp.top + sc(11),
                    right: text_left + sc(2).max(1),
                    bottom: inp.bottom - sc(11),
                },
                p.accent,
                0,
            );
        }
    } else {
        let mut tr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        winrust_common::text::draw_text(dc, wide(&q).as_ptr(), -1, &mut tr, DT_SINGLELINE | DT_NOPREFIX | DT_CALCRECT);
        let avail = (text_right - text_left - sc(3)).max(1);
        let shift = (tr.right - avail).max(0);
        let saved = SaveDC(dc);
        IntersectClipRect(dc, text_left, inp.top + sc(2), text_right, inp.bottom - sc(2));
        let draw_left = text_left - shift;
        if sel_all {
            let sr = RECT {
                left: (draw_left - sc(2)).max(text_left),
                top: inp.top + sc(9),
                right: (draw_left + tr.right + sc(2)).min(text_right),
                bottom: inp.bottom - sc(9),
            };
            fill(dc, sr, p.accent, sc(4));
        }
        text(
            dc,
            &q,
            RECT { left: draw_left, top: inp.top, right: draw_left + tr.right + sc(4), bottom: inp.bottom },
            if sel_all { t.on_accent } else { p.text },
            DT_LEFT,
        );
        if !sel_all && caret_on {
            let cx = (draw_left + tr.right + sc(1)).min(text_right - sc(2));
            fill(
                dc,
                RECT { left: cx, top: inp.top + sc(11), right: cx + sc(2).max(1), bottom: inp.bottom - sc(11) },
                p.accent,
                0,
            );
        }
        RestoreDC(dc, saved);
    }

    // Search button
    let sb = search_button();
    let can_search = !searching && q.trim().chars().count() >= 2;
    let hs = motion::hover(700_144, can_search && over == Some(Hit::CitySearch));
    let (sbg, sfk) =
        if can_search { (mix(p.accent, mix(p.accent, p.text, 0.18), hs), t.on_accent) } else { (card, p.dim) };
    fill(dc, sb, sbg, sc(12));
    put(14, 600, t!("Поиск", "Search", pt: "Buscar", es: "Buscar"), sb, sfk, DT_CENTER);

    // Status line
    put(13, 400, &status, rect(24, 156, 416, 178), p.dim, DT_LEFT | DT_END_ELLIPSIS);

    // Results list
    for (i, city) in results.iter().take(MAX_ROWS).enumerate() {
        let rc = row_rect(i);
        let hovered = over == Some(Hit::CityPick(i as u8));
        let is_sel = i == selected;
        let h = motion::hover(700_170 + i as i32, hovered);
        let lit = h.max(if is_sel { 0.85 } else { 0.0 });
        fill(dc, rc, mix(card, p.hover, lit), sc(10));
        if is_sel {
            fill(
                dc,
                RECT { left: rc.left, top: rc.top + sc(10), right: rc.left + sc(3), bottom: rc.bottom - sc(10) },
                p.accent,
                sc(3),
            );
        }
        let (head, tail) = split_label(&city.name);
        if let Some(sub) = tail {
            put(
                14,
                600,
                head,
                RECT { left: rc.left + sc(14), top: rc.top + sc(4), right: rc.right - sc(14), bottom: rc.top + sc(23) },
                p.text,
                DT_LEFT | DT_END_ELLIPSIS,
            );
            put(
                12,
                400,
                sub,
                RECT {
                    left: rc.left + sc(14),
                    top: rc.top + sc(23),
                    right: rc.right - sc(14),
                    bottom: rc.bottom - sc(3),
                },
                p.dim,
                DT_LEFT | DT_END_ELLIPSIS,
            );
        } else {
            put(
                14,
                600,
                head,
                RECT { left: rc.left + sc(14), top: rc.top, right: rc.right - sc(14), bottom: rc.bottom },
                p.text,
                DT_LEFT | DT_END_ELLIPSIS,
            );
        }
    }

    // Footer hint + attribution
    put(
        12,
        400,
        t!("Enter — поиск/выбор · Esc — назад", "Enter — search/pick · Esc — back", pt: "Enter — buscar/escolher · Esc — voltar", es: "Enter — buscar/elegir · Esc — volver"),
        rect(24, 577, 304, 601),
        p.dim,
        DT_LEFT | DT_END_ELLIPSIS,
    );
    put(12, 400, "OpenStreetMap", rect(304, 577, 416, 601), p.dim, DT_RIGHT);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_brazilian_city_and_postal_queries() {
        assert_eq!(normalize_query("posse -goias"), "posse, goias");
        assert_eq!(normalize_query("posse - goias"), "posse, goias");
        assert_eq!(normalize_query("posse-goias"), "posse, goias");
        assert_eq!(normalize_query("posse-goiás"), "posse, goiás");
        assert_eq!(normalize_query("POSSE-GOIÁS"), "POSSE, GOIÁS");
        assert_eq!(normalize_query("CAMPINAS-SÃO PAULO"), "CAMPINAS, SÃO PAULO");
        assert_eq!(normalize_query("posse-go"), "posse, go");
        assert_eq!(normalize_query("Posse – GO"), "Posse, GO");
        assert_eq!(normalize_query("Posse/GO"), "Posse, GO");
        assert_eq!(normalize_query("73900-000"), "73900-000");
        assert_eq!(normalize_query("73900000"), "73900-000");
        assert_eq!(normalize_query("Xique-Xique"), "Xique-Xique");
        assert_eq!(normalize_query("Sítio d'Abadia"), "Sítio d'Abadia");
    }

    #[test]
    fn parses_and_deduplicates_nominatim_results() {
        let json = r#"[
            {"lat":"-14.0835852","lon":"-46.3563185","category":"boundary","addresstype":"district","name":"Posse",
             "address":{"district":"Posse","municipality":"Posse","state":"Goiás","country_code":"br"}},
            {"lat":"-14.2238843","lon":"-46.3910104","category":"boundary","addresstype":"municipality","name":"Posse",
             "address":{"municipality":"Posse","state":"Goiás","country_code":"br"}},
            {"lat":"-14.1192035","lon":"-46.3647286","category":"place","addresstype":"postcode","name":"73900-000",
             "address":{"postcode":"73900-000","municipality":"Posse","state":"Goiás","country_code":"br"}}
        ]"#;
        let out = parse_nominatim(json).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "Posse, Goiás, BR");
        assert!((out[0].lat - -14.2238843).abs() < 1e-6);
    }

    #[test]
    fn postal_and_street_results_use_city_name_not_digits_or_street() {
        let json = r#"[
            {"lat":"-23.5505249","lon":"-46.6336522","category":"place","addresstype":"postcode","name":"01001-000",
             "address":{"postcode":"01001-000","suburb":"Sé","city":"São Paulo","state":"São Paulo","country_code":"br"}},
            {"lat":"-23.5614140","lon":"-46.6558819","category":"highway","addresstype":"road","name":"Avenida Paulista",
             "address":{"road":"Avenida Paulista","city":"São Paulo","state":"São Paulo","country_code":"br"}}
        ]"#;
        let out = parse_nominatim(json).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "São Paulo, BR");
    }

    #[test]
    fn homonymous_districts_keep_parent_municipality() {
        let json = r#"[
            {"lat":"-16.1","lon":"-48.1","category":"place","addresstype":"district","name":"Vila Nova",
             "address":{"district":"Vila Nova","municipality":"Posse","state":"Goiás","country_code":"br"}},
            {"lat":"-16.5","lon":"-49.2","category":"place","addresstype":"district","name":"Vila Nova",
             "address":{"district":"Vila Nova","municipality":"Goiânia","state":"Goiás","country_code":"br"}}
        ]"#;
        let out = parse_nominatim(json).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].name, "Vila Nova, Posse, Goiás, BR");
        assert_eq!(out[1].name, "Vila Nova, Goiânia, Goiás, BR");
    }

    #[test]
    fn editing_query_cancels_in_flight_search() {
        let (tx, rx) = channel();
        let mut p = Picker {
            open: true,
            query: "Posse".into(),
            searched: "Posse".into(),
            seq: 1,
            search: Some((1, rx)),
            ..Picker::default()
        };
        cancel_in_flight(&mut p);
        assert!(p.search.is_none());
        assert_eq!(p.seq, 2);
        let _ = tx.send(Some(vec![City::new("Posse, Goiás, BR", -14.22, -46.39).unwrap()]));
    }
}
