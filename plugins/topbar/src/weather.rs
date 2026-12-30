//! The weather shown in the bar and its usage panel. Only the selected city's coordinates are sent on refresh.
use super::*;
use std::{
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};
use windows::{Data::Json::JsonObject, Foundation::Uri, Web::Http::HttpClient};

mod picker;
pub(crate) use picker::choose_city;

pub(crate) const TAB: u8 = 5;
const FILE: &str = "topbar-weather-city.txt";
const REFRESH: Duration = Duration::from_secs(15 * 60);
const RETRY: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq)]
struct City {
    name: String,
    lat: f64,
    lon: f64,
}

impl City {
    fn new(name: &str, lat: f64, lon: f64) -> Option<Self> {
        (!name.is_empty()
            && !name.chars().any(char::is_control)
            && (-90.0..=90.0).contains(&lat)
            && (-180.0..=180.0).contains(&lon))
        .then(|| Self { name: name.chars().take(160).collect(), lat, lon })
    }

    fn load() -> Option<Self> {
        let saved = std::fs::read_to_string(appdata_file(FILE)).ok()?;
        let (lat, rest) = saved.split_once('\t')?;
        let (lon, name) = rest.split_once('\t')?;
        Self::new(name.trim(), lat.parse().ok()?, lon.parse().ok()?)
    }

    fn save(self) -> std::io::Result<()> {
        let file = appdata_file(FILE);
        let temp = file.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&temp, format!("{}\t{}\t{}", self.lat, self.lon, self.name))?;
        if let Err(err) = std::fs::rename(&temp, file) {
            let _ = std::fs::remove_file(temp);
            return Err(err);
        }
        let mut state = state().lock().unwrap();
        if state.city.as_ref() != Some(&self) {
            state.city = Some(self);
            state.data = None;
            state.next = None;
            state.failed = false;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Forecast {
    temp: f64,
    feels: Option<f64>,
    humidity: Option<f64>,
    wind: Option<f64>,
    rain: Option<f64>,
    code: Option<i32>,
    low: Option<f64>,
    high: Option<f64>,
    chance: Option<f64>,
}

impl Forecast {
    fn raining(self) -> Option<bool> {
        match self.code {
            Some(51..=57 | 61..=67 | 80..=82) => Some(true),
            _ => self.rain.map(|amount| amount > 0.0),
        }
    }
}

#[derive(Default)]
struct State {
    city: Option<City>,
    data: Option<(Forecast, Instant)>,
    next: Option<Instant>,
    pending: bool,
    failed: bool,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(State { city: City::load(), ..State::default() }))
}

pub(crate) fn wanted() -> bool {
    opt(Opt::NoWeather) == 0
}

pub(crate) fn label() -> &'static str {
    t!("Погода", "Weather", pt: "Clima", es: "Tiempo", de: "Wetter", fr: "Météo")
}

/// Called by the bar's existing widget poll. At most one forecast request is in flight.
pub(crate) fn tick() {
    if fly::PREVIEW.load(Relaxed) || !wanted() {
        return;
    }
    let mut s = state().lock().unwrap();
    let Some(city) = s.city.clone() else { return };
    if s.pending || s.next.is_some_and(|next| next > Instant::now()) {
        return;
    }
    s.pending = true;
    std::thread::spawn(move || {
        let data = ask(&city);
        let mut s = state().lock().unwrap();
        s.pending = false;
        if s.city.as_ref() == Some(&city) && wanted() {
            let now = Instant::now();
            s.failed = data.is_none();
            s.next = Some(now + if s.failed { RETRY } else { REFRESH });
            if let Some(data) = data {
                s.data = Some((data, now));
            }
        }
    });
}

fn get_json<T>(url: impl FnOnce() -> Option<String>, parse: impl FnOnce(&JsonObject) -> Option<T>) -> Option<T> {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()? };
    let result = (|| {
        let client = HttpClient::new().ok()?;
        let op = client.GetStringAsync(&Uri::CreateUri(&url()?.into()).ok()?).ok()?;
        let start = Instant::now();
        while op.Status().ok()?.0 == 0 {
            // AsyncStatus::Started
            if start.elapsed() >= Duration::from_secs(12) {
                let _ = op.Cancel();
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        parse(&JsonObject::Parse(&op.GetResults().ok()?).ok()?)
    })();
    unsafe { CoUninitialize() };
    result
}

fn ask(city: &City) -> Option<Forecast> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={:.4}&longitude={:.4}&timezone=auto&forecast_days=1\
         &current=temperature_2m,apparent_temperature,relative_humidity_2m,wind_speed_10m,rain,showers,weather_code\
         &daily=temperature_2m_min,temperature_2m_max,precipitation_probability_max",
        city.lat, city.lon
    );
    get_json(|| Some(url), parse)
}

fn parse(root: &JsonObject) -> Option<Forecast> {
    let now = root.GetNamedObject(&"current".into()).ok()?;
    let day = root.GetNamedObject(&"daily".into()).ok();
    let current = |key: &str| now.GetNamedNumber(&key.into()).ok().filter(|n| n.is_finite());
    let daily =
        |key: &str| day.as_ref()?.GetNamedArray(&key.into()).ok()?.GetNumberAt(0).ok().filter(|n| n.is_finite());
    let code = current("weather_code").map(|n| n as i32);
    let rain = match (current("rain"), current("showers")) {
        (Some(rain), Some(showers)) => Some(rain + showers),
        (Some(n), _) | (_, Some(n)) if n > 0.0 => Some(n),
        _ => None,
    };
    Some(Forecast {
        temp: current("temperature_2m").filter(|n| (-99.0..=99.0).contains(n))?,
        feels: current("apparent_temperature"),
        humidity: current("relative_humidity_2m"),
        wind: current("wind_speed_10m"),
        rain,
        code,
        low: daily("temperature_2m_min"),
        high: daily("temperature_2m_max"),
        chance: daily("precipitation_probability_max"),
    })
}

fn condition(code: Option<i32>) -> &'static str {
    match code {
        Some(0 | 1) => t!("Ясно", "Clear", pt: "Céu limpo", es: "Despejado"),
        Some(2) => t!("Переменная облачность", "Partly cloudy", pt: "Parcialmente nublado", es: "Parcialmente nublado"),
        Some(3) => t!("Облачно", "Overcast", pt: "Nublado", es: "Nublado"),
        Some(45 | 48) => t!("Туман", "Fog", pt: "Neblina", es: "Niebla"),
        Some(51..=57) => t!("Морось", "Drizzle", pt: "Garoa", es: "Llovizna"),
        Some(61..=67) => t!("Дождь", "Rain", pt: "Chuva", es: "Lluvia"),
        Some(80..=82) => t!("Ливни", "Showers", pt: "Pancadas de chuva", es: "Chubascos"),
        Some(71..=77 | 85 | 86) => t!("Снег", "Snow", pt: "Neve", es: "Nieve"),
        Some(95 | 96 | 99) => t!("Гроза", "Thunderstorm", pt: "Trovoadas", es: "Tormenta"),
        _ => t!("Нет данных", "Conditions unavailable", pt: "Condição indisponível", es: "Condición no disponible"),
    }
}

fn rain_label(data: Forecast) -> &'static str {
    match data.raining() {
        Some(true) => t!("Дождь", "Rain", pt: "Chuva", es: "Lluvia"),
        Some(false) => t!("Без дождя", "No rain", pt: "Sem chuva", es: "Sin lluvia"),
        None => "—",
    }
}

fn snapshot() -> (Option<String>, Option<Forecast>, bool) {
    if fly::PREVIEW.load(Relaxed) {
        return (
            Some("São Paulo, BR".into()),
            Some(Forecast {
                temp: 24.0,
                feels: Some(26.0),
                humidity: Some(83.0),
                wind: Some(12.0),
                rain: Some(0.8),
                code: Some(80),
                low: Some(19.0),
                high: Some(27.0),
                chance: Some(75.0),
            }),
            false,
        );
    }
    let s = state().lock().unwrap();
    let data = s.data.filter(|(_, at)| at.elapsed() < REFRESH * 4).map(|(d, _)| d);
    (s.city.as_ref().map(|city| city.name.clone()), data, s.failed)
}

fn degrees(n: f64) -> String {
    format!("{}°C", n.round() as i32)
}

pub(crate) fn summary() -> String {
    let (_, data, failed) = snapshot();
    data.map_or_else(
        || format!("{} —", label()),
        |d| {
            let stale = if failed { "~" } else { "" };
            format!("{stale}{} · {}", degrees(d.temp), rain_label(d))
        },
    )
}

pub(crate) fn samples() -> [&'static str; 2] {
    [label(), t!("~−99°C · Без дождя", "~-99°C · No rain", pt: "~-99°C · Sem chuva", es: "~-99°C · Sin lluvia")]
}

pub(crate) fn tip() -> String {
    let (city, data, _) = snapshot();
    match (city, data) {
        (Some(city), Some(data)) => format!("{city} · {} · {}", summary(), condition(data.code)),
        (Some(city), _) => format!("{} · {city}", label()),
        _ => t!("Погода: выберите город", "Weather: choose a city", pt: "Clima: escolha uma cidade", es: "Tiempo: elige una ciudad").into(),
    }
}

fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: sc(l), top: sc(t), right: sc(r), bottom: sc(b) }
}

pub(crate) fn city_button() -> RECT {
    rect(20, 540, 420, 578)
}

pub(crate) unsafe fn paint(dc: HDC, hot: bool) {
    let p = pal();
    let card = mix(p.bg, p.text, 0.055);
    let put = |px, weight, s: &str, rc, ink, align| {
        SelectObject(dc, fnt(px, weight, false));
        text(dc, s, rc, ink, align);
    };
    let (city, data, failed) = snapshot();
    if let Some(city) = city.as_deref() {
        put(16, 600, city, rect(24, 68, 416, 96), p.text, DT_LEFT);
    }
    fill(dc, rect(20, 104, 420, 254), card, sc(14));
    if let Some(d) = data {
        put(52, 600, &degrees(d.temp), rect(36, 115, 404, 188), p.text, DT_LEFT);
        put(19, 600, condition(d.code), rect(36, 188, 404, 215), p.text, DT_LEFT);
        put(14, 400, rain_label(d), rect(36, 216, 404, 243), p.dim, DT_LEFT);
        let amount = |n: Option<f64>, unit: &str| n.map_or_else(|| "—".into(), |n| format!("{:.0}{unit}", n));
        let temp = |n: Option<f64>| n.map_or_else(|| "—".into(), degrees);
        let values = [
            (t!("Ощущается как", "Feels like", pt: "Sensação térmica", es: "Sensación térmica"), temp(d.feels)),
            (t!("Влажность", "Humidity", pt: "Umidade", es: "Humedad"), amount(d.humidity, "%")),
            (t!("Ветер", "Wind", pt: "Vento", es: "Viento"), amount(d.wind, " km/h")),
            (
                t!("Вероятность осадков сегодня", "Precipitation chance today", pt: "Chance de precipitação hoje", es: "Probabilidad de precipitación"),
                amount(d.chance, "%"),
            ),
            (
                t!("Мин. / макс. сегодня", "Today's low / high", pt: "Mín. / máx. hoje", es: "Mín. / máx. de hoy"),
                format!("{} / {}", temp(d.low), temp(d.high)),
            ),
        ];
        for (i, (name, value)) in values.iter().enumerate() {
            let y = 270 + i as i32 * 42;
            fill(dc, rect(20, y, 420, y + 38), card, sc(8));
            put(14, 400, name, rect(34, y, 275, y + 38), p.dim, DT_LEFT);
            put(15, 600, value, rect(275, y, 406, y + 38), p.text, DT_RIGHT);
        }
        if failed {
            put(
                13,
                400,
                t!("Последний прогноз", "Last available forecast", pt: "Última previsão disponível", es: "Último pronóstico disponible"),
                rect(24, 493, 416, 523),
                p.dim,
                DT_LEFT,
            );
        }
    } else {
        let status = if city.is_none() {
            t!("Выберите город", "Choose a city", pt: "Escolha uma cidade", es: "Elige una ciudad")
        } else if failed {
            t!("Погода недоступна", "Weather unavailable", pt: "Clima indisponível", es: "Tiempo no disponible")
        } else {
            t!("Загрузка прогноза…", "Loading forecast…", pt: "Buscando previsão…", es: "Cargando pronóstico…")
        };
        put(19, 600, status, rect(36, 104, 404, 254), p.text, DT_CENTER);
    }
    let button = city_button();
    let h = motion::hover(700_142, hot);
    fill(dc, button, mix(card, p.active, h), sc(10));
    let label = if city.is_some() {
        t!("Изменить город", "Change city", pt: "Alterar cidade", es: "Cambiar ciudad")
    } else {
        t!("Выбрать город", "Choose city", pt: "Escolher cidade", es: "Elegir ciudad")
    };
    put(14, 600, label, button, p.text, DT_CENTER);
    put(12, 400, "Open-Meteo · GeoNames", rect(24, 579, 416, 601), p.dim, DT_RIGHT);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_rain_and_daily_rain_chance_are_independent() {
        let fixture = |rain, showers, code| {
            let json = format!(
                r#"{{"current":{{"temperature_2m":23.1,"rain":{rain},"showers":{showers},"weather_code":{code}}},
                    "daily":{{"precipitation_probability_max":[85],"temperature_2m_min":[19],"temperature_2m_max":[null]}}}}"#
            );
            parse(&JsonObject::Parse(&json.into()).unwrap()).unwrap()
        };
        let dry = fixture("0", "0", 3);
        assert_eq!(dry.raining(), Some(false));
        assert_eq!(dry.chance, Some(85.0));
        assert_eq!(dry.high, None);
        assert_eq!(fixture("0", "0.2", 80).raining(), Some(true));
        assert_eq!(fixture("0", "0", 51).raining(), Some(true));
        assert_eq!(fixture("null", "0", 3).raining(), None);
    }
}
