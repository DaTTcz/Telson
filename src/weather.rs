//! Počasí pro kartu na startovací stránce (krok82).
//!
//! - Předpověď: **MET.no Locationforecast 2.0 compact** (zdarma, bez klíče, data CC BY 4.0).
//!   Podmínky služby: User-Agent s identifikací, souřadnice nejvýš na 4 desetinná místa,
//!   další dotaz až po čase z hlavičky `Expires`, s `If-Modified-Since` = předchozí
//!   `Last-Modified`. Odpovědi se drží v paměti i na disku (`pocasi/<místo>.json`),
//!   takže po spuštění se nic nestahuje, dokud data neprošla.
//! - Hledání míst: **Open-Meteo geocoding** (bez klíče pro nekomerční použití, data GeoNames).
//! - Ikony počasí kreslí Telson sám (`paint_icon`) podle `symbol_code` z MET.no.
//!
//! Stahuje se ve vlákně; karta se překresluje, dokud se načítá.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use chrono::{DateTime, Local, NaiveDate, TimeZone, Timelike, Utc};
use serde::{Deserialize, Serialize};

use crate::i18n::t;

const USER_AGENT: &str = "Telson/0.0.1 (https://github.com/DaTTcz/Telson)";
const FORECAST_URL: &str = "https://api.met.no/weatherapi/locationforecast/2.0/compact";
const GEOCODING_URL: &str = "https://geocoding-api.open-meteo.com/v1/search";
/// Po chybě zkusit znovu nejdřív za 10 minut, po omezení (429) za hodinu.
const RETRY_SECS: i64 = 600;
const THROTTLED_SECS: i64 = 3600;

/// Místo předpovědi (uložené v kartě).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub name: String,
    /// Kraj a stát (jen pro výběr a popisek).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    pub lat: f64,
    pub lon: f64,
}

/// Souřadnice oříznuté na 4 desetinná místa (podmínka MET.no).
fn truncate4(value: f64) -> f64 {
    (value * 10_000.0).trunc() / 10_000.0
}

impl Place {
    fn key(&self) -> String {
        format!("{:.4}_{:.4}", truncate4(self.lat), truncate4(self.lon))
    }
}

// ---------------------------------------------------------------- data předpovědi

/// Jeden časový bod předpovědi.
#[derive(Clone, Debug)]
pub struct Point {
    pub time: DateTime<Utc>,
    pub temp: f32,
    /// Vítr v m/s.
    pub wind: f32,
    /// Odkud vítr fouká (stupně, 0 = od severu).
    pub wind_dir: Option<f32>,
    pub humidity: Option<f32>,
    /// Symbol počasí pro období od `time` (např. `partlycloudy_night`).
    pub symbol: Option<String>,
    /// Srážky v mm za období `hours` hodin od `time`.
    pub precip: f32,
    pub hours: u32,
}

#[derive(Clone, Debug)]
pub struct Forecast {
    pub points: Vec<Point>,
    /// Kdy MET.no předpověď spočítal.
    pub updated: Option<DateTime<Utc>>,
}

/// Řádek předpovědi (hodiny nebo den).
#[derive(Clone, Debug)]
pub struct Row {
    pub time: DateTime<Local>,
    pub date: NaiveDate,
    pub temp: f32,
    pub min: f32,
    pub max: f32,
    pub precip: f32,
    pub wind: f32,
    pub wind_dir: Option<f32>,
    pub symbol: Option<String>,
}

impl Forecast {
    /// Aktuální bod (poslední, který už začal; jinak první).
    pub fn current(&self) -> Option<&Point> {
        let now = Utc::now();
        self.points.iter().rev().find(|p| p.time <= now).or_else(|| self.points.first())
    }

    /// Srážky (mm) mezi dvěma časy – části delších období se počítají poměrně.
    pub fn precip_between(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> f32 {
        self.points
            .iter()
            .map(|p| {
                let end = p.time + chrono::Duration::hours(i64::from(p.hours.max(1)));
                let overlap = (end.min(to) - p.time.max(from)).num_seconds().max(0) as f32;
                p.precip * overlap / (p.hours.max(1) as f32 * 3600.0)
            })
            .sum()
    }

    /// Pocitová teplota teď (Steadman – „apparent temperature“ z teploty, vlhkosti a větru).
    pub fn feels_like(&self) -> Option<f32> {
        let p = self.current()?;
        Some(apparent_temperature(p.temp, p.humidity.unwrap_or(70.0), p.wind))
    }

    /// Srážky od teď do půlnoci.
    pub fn precip_today(&self) -> f32 {
        let now = Utc::now();
        let midnight = next_midnight(Local::now().date_naive());
        self.precip_between(now, midnight)
    }

    /// Další hodiny po `step` hodinách (od právě probíhající hodiny), nejvýš `count`.
    pub fn hours(&self, count: usize, step: u32) -> Vec<Row> {
        let now = Utc::now();
        self.points
            .iter()
            .filter(|p| p.time + chrono::Duration::hours(1) > now && p.hours == 1)
            .filter(|p| p.time.with_timezone(&Local).hour() % step == 0)
            .take(count)
            .map(|p| {
                let local = p.time.with_timezone(&Local);
                let to = p.time + chrono::Duration::hours(i64::from(step));
                Row {
                    time: local,
                    date: local.date_naive(),
                    temp: p.temp,
                    min: p.temp,
                    max: p.temp,
                    precip: self.precip_between(p.time, to),
                    wind: p.wind,
                    wind_dir: p.wind_dir,
                    symbol: p.symbol.clone(),
                }
            })
            .collect()
    }

    /// Dny (místní čas): nejnižší a nejvyšší teplota, srážky, nejsilnější vítr, symbol kolem poledne.
    pub fn days(&self, count: usize) -> Vec<Row> {
        let mut days: Vec<Row> = Vec::new();
        let mut best_noon: Vec<u32> = Vec::new();
        for p in &self.points {
            let local = p.time.with_timezone(&Local);
            let date = local.date_naive();
            if days.last().is_none_or(|d| d.date != date) {
                if days.len() == count {
                    break;
                }
                days.push(Row {
                    time: local,
                    date,
                    temp: p.temp,
                    min: p.temp,
                    max: p.temp,
                    precip: 0.0,
                    wind: p.wind,
                    wind_dir: p.wind_dir,
                    symbol: None,
                });
                best_noon.push(u32::MAX);
            }
            let (Some(day), Some(best)) = (days.last_mut(), best_noon.last_mut()) else { continue };
            day.min = day.min.min(p.temp);
            day.max = day.max.max(p.temp);
            // Nejsilnější vítr dne i s jeho směrem.
            if p.wind >= day.wind {
                day.wind = p.wind;
                day.wind_dir = p.wind_dir.or(day.wind_dir);
            }
            let distance = local.hour().abs_diff(13);
            if p.symbol.is_some() && distance < *best {
                *best = distance;
                day.symbol = p.symbol.clone();
            }
        }
        for day in &mut days {
            let start = start_of_day(day.date);
            let end = next_midnight(day.date);
            day.precip = self.precip_between(start, end);
        }
        days
    }
}

fn start_of_day(date: NaiveDate) -> DateTime<Utc> {
    Local
        .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap_or_default())
        .earliest()
        .map_or_else(Utc::now, |t| t.with_timezone(&Utc))
}

fn next_midnight(date: NaiveDate) -> DateTime<Utc> {
    start_of_day(date.succ_opt().unwrap_or(date))
}

/// Pocitová teplota (°C) podle Steadmana (používá australský BoM): T + 0,33·e − 0,70·v − 4,00.
pub fn apparent_temperature(temp: f32, humidity: f32, wind: f32) -> f32 {
    let e = humidity / 100.0 * 6.105 * (17.27 * temp / (237.7 + temp)).exp();
    temp + 0.33 * e - 0.70 * wind - 4.00
}

// ---------------------------------------------------------------- čtení odpovědi MET.no

#[derive(Deserialize)]
struct Raw {
    properties: RawProperties,
}

#[derive(Deserialize)]
struct RawProperties {
    #[serde(default)]
    meta: Option<RawMeta>,
    #[serde(default)]
    timeseries: Vec<RawStep>,
}

#[derive(Deserialize)]
struct RawMeta {
    #[serde(default)]
    updated_at: Option<String>,
}

#[derive(Deserialize)]
struct RawStep {
    time: String,
    data: RawData,
}

#[derive(Deserialize)]
struct RawData {
    instant: RawInstant,
    #[serde(default)]
    next_1_hours: Option<RawNext>,
    #[serde(default)]
    next_6_hours: Option<RawNext>,
    #[serde(default)]
    next_12_hours: Option<RawNext>,
}

#[derive(Deserialize)]
struct RawInstant {
    #[serde(default)]
    details: RawDetails,
}

#[derive(Default, Deserialize)]
struct RawDetails {
    air_temperature: Option<f32>,
    wind_speed: Option<f32>,
    wind_from_direction: Option<f32>,
    relative_humidity: Option<f32>,
}

#[derive(Deserialize)]
struct RawNext {
    #[serde(default)]
    summary: Option<RawSummary>,
    #[serde(default)]
    details: Option<RawNextDetails>,
}

#[derive(Deserialize)]
struct RawSummary {
    symbol_code: String,
}

#[derive(Deserialize)]
struct RawNextDetails {
    #[serde(default)]
    precipitation_amount: Option<f32>,
}

impl RawNext {
    fn symbol(&self) -> Option<String> {
        self.summary.as_ref().map(|s| s.symbol_code.clone())
    }

    fn precip(&self) -> f32 {
        self.details.as_ref().and_then(|d| d.precipitation_amount).unwrap_or(0.0)
    }
}

fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text).ok().map(|t| t.with_timezone(&Utc))
}

fn parse_forecast(body: &str) -> Result<Forecast, String> {
    let raw: Raw = serde_json::from_str(body).map_err(|e| tr!("odpověď nejde přečíst: {error}", error = e))?;
    let steps: Vec<(DateTime<Utc>, &RawData)> =
        raw.properties.timeseries.iter().filter_map(|s| Some((parse_time(&s.time)?, &s.data))).collect();
    let mut points = Vec::with_capacity(steps.len());
    for (i, (time, data)) in steps.iter().enumerate() {
        let Some(temp) = data.instant.details.air_temperature else { continue };
        // Délka období do dalšího bodu (1 h na začátku předpovědi, pak 6 h).
        let period = steps.get(i + 1).map_or(6, |(next, _)| (*next - *time).num_hours().clamp(1, 12) as u32);
        let (symbol, precip, hours) = match (&data.next_1_hours, &data.next_6_hours) {
            (Some(n1), _) if period <= 1 => (n1.symbol(), n1.precip(), 1),
            (_, Some(n6)) => (n6.symbol(), n6.precip(), 6),
            (Some(n1), None) => (n1.symbol(), n1.precip(), 1),
            (None, None) => (data.next_12_hours.as_ref().and_then(RawNext::symbol), 0.0, period),
        };
        points.push(Point {
            time: *time,
            temp,
            wind: data.instant.details.wind_speed.unwrap_or(0.0),
            wind_dir: data.instant.details.wind_from_direction,
            humidity: data.instant.details.relative_humidity,
            symbol,
            precip,
            hours,
        });
    }
    if points.is_empty() {
        return Err(t("předpověď je prázdná").to_string());
    }
    let updated = raw.properties.meta.and_then(|m| m.updated_at).as_deref().and_then(parse_time);
    Ok(Forecast { points, updated })
}

// ---------------------------------------------------------------- stahování a mezipaměť

/// Stav předpovědi jednoho místa (pro kartu).
#[derive(Clone, Default)]
pub struct Status {
    pub forecast: Option<Arc<Forecast>>,
    pub error: Option<String>,
    pub loading: bool,
    /// Kdy se smí zeptat znovu (Unix čas).
    pub expires: i64,
}

#[derive(Default)]
struct Entry {
    status: Status,
    last_modified: Option<String>,
    disk_checked: bool,
}

/// Uložená odpověď na disku.
#[derive(Serialize, Deserialize)]
struct Cached {
    expires: i64,
    #[serde(default)]
    last_modified: Option<String>,
    body: String,
}

fn entries() -> &'static Mutex<HashMap<String, Entry>> {
    static ENTRIES: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    ENTRIES.get_or_init(Default::default)
}

fn cache_path(key: &str) -> PathBuf {
    crate::profiles::data_dir().join("pocasi").join(format!("{key}.json"))
}

fn read_cache(key: &str) -> Option<Cached> {
    serde_json::from_slice(&std::fs::read(cache_path(key)).ok()?).ok()
}

fn write_cache(key: &str, cached: &Cached) {
    let path = cache_path(key);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(data) = serde_json::to_vec(cached)
        && let Err(error) = std::fs::write(&path, data)
    {
        eprintln!("Telson: předpověď nejde uložit: {error}");
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(USER_AGENT)
        // Chybové kódy čteme sami (i s textem odpovědi – kvůli hlášení v kartě).
        .http_status_as_error(false)
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .build()
        .into()
}

/// Čas z hlavičky `Expires` (+ rozptyl podle místa, ať se dotazy nesejdou); jinak za 30 minut.
fn expires_from(header: Option<&str>, key: &str) -> i64 {
    let now = Utc::now().timestamp();
    let spread = key.bytes().map(i64::from).sum::<i64>() % 60;
    header
        .and_then(|h| DateTime::parse_from_rfc2822(h).ok())
        .map_or(now + 1800, |t| t.timestamp().max(now + 60))
        + spread
}

/// Předpověď pro místo. Když chybí nebo prošla, začne ji stahovat na pozadí.
pub fn forecast(place: &Place) -> Status {
    let key = place.key();
    let Ok(mut map) = entries().lock() else { return Status::default() };
    let entry = map.entry(key.clone()).or_default();
    if !entry.disk_checked {
        entry.disk_checked = true;
        if let Some(cached) = read_cache(&key)
            && let Ok(forecast) = parse_forecast(&cached.body)
        {
            entry.status.forecast = Some(Arc::new(forecast));
            entry.status.expires = cached.expires;
            entry.last_modified = cached.last_modified;
        }
    }
    if !entry.status.loading && Utc::now().timestamp() >= entry.status.expires {
        entry.status.loading = true;
        let last_modified = entry.last_modified.clone();
        let (lat, lon) = (truncate4(place.lat), truncate4(place.lon));
        std::thread::spawn(move || fetch(key, lat, lon, last_modified));
    }
    entry.status.clone()
}

fn fetch(key: String, lat: f64, lon: f64, last_modified: Option<String>) {
    let url = format!("{FORECAST_URL}?lat={lat:.4}&lon={lon:.4}");
    let mut request = agent().get(&url);
    if let Some(lm) = &last_modified {
        request = request.header("If-Modified-Since", lm);
    }
    let now = Utc::now().timestamp();
    // (předpověď, chyba, expires, last_modified, tělo k uložení)
    let result: Result<(Option<(Forecast, String)>, i64, Option<String>), (String, i64)> = match request.call() {
        Ok(mut response) => {
            let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
            let expires = expires_from(header("expires").as_deref(), &key);
            let modified = header("last-modified").or(last_modified.clone());
            let status = response.status().as_u16();
            if status == 304 {
                Ok((None, expires, modified))
            } else if status >= 400 {
                let text = response.body_mut().read_to_string().unwrap_or_default();
                let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
                eprintln!("Telson: MET.no {status} pro {url}: {text}");
                let retry = if status == 429 { THROTTLED_SECS } else { RETRY_SECS };
                let message = match status {
                    429 => t("služba MET.no teď omezuje dotazy").to_string(),
                    _ if text.is_empty() => tr!("MET.no odpověděl chybou {status}", status = status),
                    _ => tr!("MET.no odpověděl chybou {status}: {text}", status = status, text = text),
                };
                Err((message, now + retry))
            } else {
                if status == 203 {
                    eprintln!("Telson: MET.no hlásí zastaralou verzi Locationforecast (203)");
                }
                match response.body_mut().read_to_string() {
                    Ok(body) => match parse_forecast(&body) {
                        Ok(forecast) => Ok((Some((forecast, body)), expires, modified)),
                        Err(error) => Err((error, now + RETRY_SECS)),
                    },
                    Err(error) => Err((error.to_string(), now + RETRY_SECS)),
                }
            }
        },
        Err(error) => {
            eprintln!("Telson: MET.no nejde zavolat ({url}): {error}");
            Err((error.to_string(), now + RETRY_SECS))
        },
    };

    let Ok(mut map) = entries().lock() else { return };
    let entry = map.entry(key.clone()).or_default();
    entry.status.loading = false;
    match result {
        Ok((new, expires, modified)) => {
            entry.status.error = None;
            entry.status.expires = expires;
            entry.last_modified = modified.clone();
            match new {
                Some((forecast, body)) => {
                    entry.status.forecast = Some(Arc::new(forecast));
                    write_cache(&key, &Cached { expires, last_modified: modified, body });
                },
                // 304 – data se nezměnila, jen se posune čas dalšího dotazu.
                None => {
                    if let Some(mut cached) = read_cache(&key) {
                        cached.expires = expires;
                        cached.last_modified = modified;
                        write_cache(&key, &cached);
                    }
                },
            }
        },
        Err((error, retry)) => {
            entry.status.error = Some(error);
            entry.status.expires = retry;
        },
    }
}

// ---------------------------------------------------------------- hledání míst

#[derive(Clone)]
pub enum Search {
    Loading,
    Done(Vec<Place>),
    Failed(String),
}

fn searches() -> &'static Mutex<HashMap<String, Search>> {
    static SEARCHES: OnceLock<Mutex<HashMap<String, Search>>> = OnceLock::new();
    SEARCHES.get_or_init(Default::default)
}

#[derive(Deserialize)]
struct GeoResponse {
    #[serde(default)]
    results: Vec<GeoResult>,
}

#[derive(Deserialize)]
struct GeoResult {
    name: String,
    latitude: f64,
    longitude: f64,
    #[serde(default)]
    admin1: Option<String>,
    #[serde(default)]
    country: Option<String>,
}

/// Hledání místa podle názvu (výsledek se pamatuje do konce běhu).
pub fn search(query: &str) -> Search {
    let query = query.trim().to_string();
    let Ok(mut map) = searches().lock() else { return Search::Failed(t("hledání nejde spustit").to_string()) };
    if let Some(found) = map.get(&query) {
        return found.clone();
    }
    map.insert(query.clone(), Search::Loading);
    std::thread::spawn(move || {
        let result = run_search(&query);
        if let Ok(mut map) = searches().lock() {
            map.insert(query, result);
        }
    });
    Search::Loading
}

fn run_search(query: &str) -> Search {
    let url = match url::Url::parse_with_params(
        GEOCODING_URL,
        &[("name", query), ("count", "8"), ("language", "cs"), ("format", "json")],
    ) {
        Ok(url) => url,
        Err(error) => return Search::Failed(error.to_string()),
    };
    let body = match agent().get(url.as_str()).call() {
        Ok(response) if response.status().as_u16() >= 400 => {
            return Search::Failed(tr!("služba odpověděla chybou {status}", status = response.status().as_u16()));
        },
        Ok(mut response) => response.body_mut().read_to_string(),
        Err(error) => return Search::Failed(error.to_string()),
    };
    match body.map_err(|e| e.to_string()).and_then(|b| serde_json::from_str::<GeoResponse>(&b).map_err(|e| e.to_string()))
    {
        Ok(found) => Search::Done(
            found
                .results
                .into_iter()
                .map(|r| Place {
                    detail: [r.admin1, r.country].into_iter().flatten().collect::<Vec<_>>().join(", "),
                    name: r.name,
                    lat: r.latitude,
                    lon: r.longitude,
                })
                .collect(),
        ),
        Err(error) => Search::Failed(error),
    }
}

// ---------------------------------------------------------------- ikony počasí

#[derive(Clone, Copy, PartialEq)]
enum Body {
    None,
    Sun,
    Moon,
}

#[derive(Clone, Copy, PartialEq)]
enum Fall {
    None,
    Rain,
    Snow,
    Sleet,
}

/// Co ikona ukazuje (z `symbol_code` MET.no, např. `lightrainshowers_day`).
struct Look {
    body: Body,
    /// 0 = bez mraku, 1 = malý mrak, 2 = velký mrak, 3 = jen mrak.
    cloud: u8,
    dark_cloud: bool,
    fall: Fall,
    /// 1–3 (slabé, normální, silné).
    amount: u8,
    thunder: bool,
    fog: bool,
}

fn look(symbol: &str) -> Look {
    let (base, variant) = symbol.split_once('_').unwrap_or((symbol, "day"));
    let sky = if variant == "night" { Body::Moon } else { Body::Sun };
    let fall = if base.contains("sleet") {
        Fall::Sleet
    } else if base.contains("snow") {
        Fall::Snow
    } else if base.contains("rain") {
        Fall::Rain
    } else {
        Fall::None
    };
    let amount = if base.starts_with("light") {
        1
    } else if base.starts_with("heavy") {
        3
    } else {
        2
    };
    let showers = base.contains("showers");
    let mut look = Look {
        body: Body::None,
        cloud: 3,
        dark_cloud: fall != Fall::None || base.contains("thunder"),
        fall,
        amount,
        thunder: base.contains("thunder"),
        fog: false,
    };
    match base {
        "clearsky" => {
            look.body = sky;
            look.cloud = 0;
        },
        "fair" => {
            look.body = sky;
            look.cloud = 1;
        },
        "partlycloudy" => {
            look.body = sky;
            look.cloud = 2;
        },
        "fog" => {
            look.cloud = 0;
            look.fog = true;
        },
        _ if showers => look.body = sky,
        _ => {},
    }
    look
}

/// Nakreslí ikonu počasí do čtverce `rect` (barvy podle tmavého / světlého vzhledu).
pub fn paint_icon(painter: &egui::Painter, rect: egui::Rect, symbol: &str, dark: bool) {
    let l = look(symbol);
    let s = rect.width().min(rect.height());
    let c = rect.center();
    let p = |x: f32, y: f32| c + egui::vec2(x * s, y * s);
    let sun = egui::Color32::from_rgb(255, 197, 49);
    let moon = egui::Color32::from_rgb(240, 228, 170);
    let light_cloud = if dark { egui::Color32::from_rgb(217, 222, 229) } else { egui::Color32::from_rgb(190, 198, 208) };
    let dark_cloud = if dark { egui::Color32::from_rgb(150, 160, 172) } else { egui::Color32::from_rgb(125, 135, 148) };
    let rain = egui::Color32::from_rgb(74, 157, 255);
    let snow = if dark { egui::Color32::from_rgb(225, 240, 255) } else { egui::Color32::from_rgb(120, 175, 225) };
    let fog = if dark { egui::Color32::from_rgb(180, 188, 198) } else { egui::Color32::from_rgb(140, 150, 162) };

    let falls = l.fall != Fall::None || l.thunder;
    // Kde je slunce / měsíc a mrak (při srážkách je vše výš, dole kapky).
    let (body_at, body_r, cloud_at, cloud_w) = match (l.cloud, falls) {
        (0, _) => (p(0.0, 0.0), 0.22 * s, p(0.0, 0.0), 0.0),
        (1, _) => (p(-0.1, -0.1), 0.2 * s, p(0.12, 0.14), 0.62 * s),
        (2, false) => (p(-0.16, -0.16), 0.17 * s, p(0.05, 0.08), 0.86 * s),
        (_, true) => (p(-0.22, -0.26), 0.14 * s, p(0.03, -0.1), 0.9 * s),
        _ => (p(0.0, 0.0), 0.0, p(0.0, 0.02), s),
    };
    match l.body {
        Body::Sun => paint_sun(painter, body_at, body_r, sun, s),
        Body::Moon => paint_moon(painter, body_at, body_r * 1.15, moon),
        Body::None => {},
    }
    if l.cloud > 0 && cloud_w > 0.0 {
        paint_cloud(painter, cloud_at, cloud_w, if l.dark_cloud { dark_cloud } else { light_cloud });
    }
    if l.fog {
        let stroke = egui::Stroke::new(0.07_f32 * s, fog);
        for (y, a, b) in [(-0.16, -0.32, 0.26), (0.0, -0.26, 0.34), (0.16, -0.34, 0.22), (0.32, -0.2, 0.3)] {
            painter.line_segment([p(a, y), p(b, y)], stroke);
        }
    }
    // Srážky pod mrakem.
    let count = usize::from(l.amount) + 1;
    for i in 0..count {
        let x = if count == 1 { 0.0 } else { -0.24 + 0.48 * i as f32 / (count - 1) as f32 };
        let kind = match l.fall {
            Fall::Sleet => {
                if i % 2 == 0 {
                    Fall::Rain
                } else {
                    Fall::Snow
                }
            },
            other => other,
        };
        if l.thunder && x.abs() < 0.1 {
            continue;
        }
        match kind {
            Fall::Rain => {
                painter.line_segment([p(x + 0.04, 0.2), p(x - 0.04, 0.38)], egui::Stroke::new(0.055_f32 * s, rain));
            },
            Fall::Snow => {
                painter.circle_filled(p(x, 0.3), 0.05 * s, snow);
            },
            _ => {},
        }
    }
    if l.thunder {
        let bolt = vec![p(0.05, 0.12), p(-0.06, 0.29), p(0.04, 0.29), p(-0.05, 0.46)];
        painter.add(egui::Shape::line(bolt, egui::Stroke::new(0.065_f32 * s, sun)));
    }
}

fn paint_sun(painter: &egui::Painter, center: egui::Pos2, r: f32, color: egui::Color32, s: f32) {
    let stroke = egui::Stroke::new(0.05_f32 * s, color);
    for i in 0..8 {
        let a = i as f32 * std::f32::consts::FRAC_PI_4;
        let dir = egui::vec2(a.cos(), a.sin());
        painter.line_segment([center + dir * r * 1.3, center + dir * r * 1.7], stroke);
    }
    painter.circle_filled(center, r, color);
}

/// Srpek měsíce: plocha mezi dvěma oblouky (síť trojúhelníků – egui neumí vyplnit nekonvexní tvar).
fn paint_moon(painter: &egui::Painter, center: egui::Pos2, r: f32, color: egui::Color32) {
    use std::f32::consts::PI;
    let k = 0.8_f32;
    let h = (r * r - (k * r / 2.0).powi(2)).sqrt();
    let tip = h.atan2(k * r / 2.0);
    let inner = center + egui::vec2(k * r, 0.0);
    let steps = 24;
    let mut mesh = egui::Mesh::default();
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let outer_angle = tip + t * (2.0 * PI - 2.0 * tip);
        let inner_angle = (PI - tip) + t * (2.0 * tip);
        mesh.colored_vertex(center + egui::vec2(outer_angle.cos(), outer_angle.sin()) * r, color);
        mesh.colored_vertex(inner + egui::vec2(inner_angle.cos(), inner_angle.sin()) * r, color);
    }
    for i in 0..steps as u32 {
        let (o, n) = (2 * i, 2 * i + 2);
        mesh.add_triangle(o, o + 1, n);
        mesh.add_triangle(o + 1, n + 1, n);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Mrak šířky `w` kolem `center` (kruhy + zaoblený spodek).
fn paint_cloud(painter: &egui::Painter, center: egui::Pos2, w: f32, color: egui::Color32) {
    let q = |x: f32, y: f32| center + egui::vec2(x * w, y * w);
    painter.circle_filled(q(-0.2, 0.02), 0.17 * w, color);
    painter.circle_filled(q(0.02, -0.07), 0.24 * w, color);
    painter.circle_filled(q(0.23, 0.05), 0.15 * w, color);
    painter.rect_filled(
        egui::Rect::from_min_max(q(-0.37, 0.02), q(0.38, 0.19)),
        egui::CornerRadius::same((0.085 * w).round().clamp(0.0, 255.0) as u8),
        color,
    );
}

/// Světová strana, odkud vítr fouká („SZ“).
pub fn wind_direction_name(from: f32) -> &'static str {
    // Zkratky světových stran (sever, severovýchod…); klíče jsou české zkratky.
    let names = [t("S"), t("SV"), t("V"), t("JV"), t("J"), t("JZ"), t("Z"), t("SZ")];
    names[((from.rem_euclid(360.0) + 22.5) / 45.0) as usize % 8]
}

/// Šipka větru: ukazuje, **kam** vítr fouká (`from` = odkud, ve stupních od severu).
pub fn paint_wind_arrow(painter: &egui::Painter, rect: egui::Rect, from: f32, color: egui::Color32) {
    let to = (from + 180.0).to_radians();
    let dir = egui::vec2(to.sin(), -to.cos());
    let side = egui::vec2(-dir.y, dir.x);
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.42;
    let tip = c + dir * r;
    let tail = c - dir * r;
    let base = tip - dir * r * 0.75;
    painter.line_segment([tail, base], egui::Stroke::new(1.5_f32, color));
    painter.add(egui::Shape::convex_polygon(
        vec![tip, base + side * r * 0.45, base - side * r * 0.45],
        color,
        egui::Stroke::NONE,
    ));
}
