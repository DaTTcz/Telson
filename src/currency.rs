//! Kurzy měn pro kartu Měna na startovací stránce (krok83).
//!
//! Zdroje (bez klíčů a registrace):
//! - **ČNB** – denní kurz devizového trhu (`denni_kurz.txt`): 1. řádek datum a číslo,
//!   2. řádek hlavička `země|měna|množství|kód|kurz`, pak řádky `Austrálie|dolar|1|AUD|14,868`
//!   (desetinná čárka, kurz za `množství` jednotek v CZK). Vychází v pracovní dny odpoledne.
//! - **ECB** – referenční kurzy (`eurofxref-daily.xml`): `<Cube time='…'>` a
//!   `<Cube currency='USD' rate='1.0957'/>` (kolik jednotek za 1 EUR). Vychází kolem 16:00.
//!
//! Převod mezi dvěma měnami jde přes základní měnu zdroje (CZK / EUR). Kurzy se drží
//! v paměti i na disku (`kurzy/<zdroj>.json`); znovu se stahují, až zdroj mohl vydat nové
//! (každý den po čase vydání). Stahuje se ve vlákně.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use chrono::{Duration, Local, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};

use crate::i18n::{self, Lang, t};

const USER_AGENT: &str = "Telson/0.0.1 (https://github.com/DaTTcz/Telson)";
const CNB_URL: &str =
    "https://www.cnb.cz/cs/financni-trhy/devizovy-trh/kurzy-devizoveho-trhu/kurzy-devizoveho-trhu/denni_kurz.txt";
const ECB_URL: &str = "https://www.ecb.europa.eu/stats/eurofxref/eurofxref-daily.xml";
/// Po chybě zkusit znovu nejdřív za 10 minut.
const RETRY_SECS: i64 = 600;

/// Zdroj kurzů (volba v kartě).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Source {
    #[default]
    Cnb,
    Ecb,
    /// Zdroj, který už není k dispozici (karta vyzve k výběru jiného).
    #[serde(other)]
    Removed,
}

impl Source {
    pub const ALL: [Source; 2] = [Source::Cnb, Source::Ecb];

    pub fn name(self) -> &'static str {
        match self {
            Source::Cnb => t("Česká národní banka"),
            Source::Ecb => t("Evropská centrální banka"),
            Source::Removed => t("už není k dispozici"),
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Source::Cnb => t("ČNB"),
            Source::Ecb => "ECB",
            Source::Removed => "",
        }
    }

    /// Základní měna zdroje.
    pub fn base(self) -> &'static str {
        match self {
            Source::Ecb => "EUR",
            _ => "CZK",
        }
    }

    fn slug(self) -> &'static str {
        match self {
            Source::Cnb => "cnb",
            Source::Ecb => "ecb",
            Source::Removed => "removed",
        }
    }

    /// Kdy zdroj vydává nové kurzy (místní čas, pracovní dny) – s rezervou.
    fn publish_time(self) -> NaiveTime {
        let time = match self {
            Source::Ecb => NaiveTime::from_hms_opt(16, 15, 0),
            _ => NaiveTime::from_hms_opt(14, 45, 0),
        };
        time.unwrap_or_default()
    }
}

/// Kurzy jednoho zdroje.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Rates {
    /// Datum kurzu tak, jak ho zdroj uvádí (ČNB `27.11.2026`, ECB `2026-11-27`).
    pub date: String,
    /// Kód měny → kolik základní měny stojí 1 jednotka (základ sám = 1).
    pub per_unit: HashMap<String, f64>,
    /// Kód měny → název ze zdroje (ČNB: „dolar (USA)“).
    #[serde(default)]
    pub names: HashMap<String, String>,
}

impl Rates {
    /// Převod `amount` z měny `from` do `to` (přes základní měnu).
    pub fn convert(&self, amount: f64, from: &str, to: &str) -> Option<f64> {
        Some(amount * self.per_unit.get(from)? / self.per_unit.get(to)?)
    }

    /// Kódy měn seřazené (základní měna první).
    pub fn codes(&self, source: Source) -> Vec<String> {
        let mut codes: Vec<String> = self.per_unit.keys().cloned().collect();
        codes.sort_by(|a, b| (a != source.base()).cmp(&(b != source.base())).then(a.cmp(b)));
        codes
    }

    /// Česky název měny – ze zdroje, jinak z vlastní tabulky, jinak prázdný.
    pub fn name(&self, code: &str) -> String {
        // Názvy ze zdroje jsou česky (ČNB) – v jiném jazyce mají přednost vlastní přeložené názvy.
        if i18n::lang() != Lang::Cs
            && let Some(name) = czech_name(code)
        {
            return name.to_string();
        }
        self.names.get(code).cloned().or_else(|| czech_name(code).map(str::to_string)).unwrap_or_default()
    }

    /// Datum kurzu česky (`27. 11. 2026`).
    pub fn date_text(&self) -> String {
        let parts: Vec<&str> = if self.date.contains('-') {
            let mut p: Vec<&str> = self.date.split('-').collect();
            p.reverse();
            p
        } else {
            self.date.split('.').collect()
        };
        match parts.as_slice() {
            [d, m, y] => format!(
                "{}. {}. {}",
                d.trim_start_matches('0'),
                m.trim_start_matches('0'),
                y
            ),
            _ => self.date.clone(),
        }
    }
}

/// České názvy běžných měn (ECB názvy neposílá).
fn czech_name(code: &str) -> Option<&'static str> {
    Some(match code {
        "CZK" => t("česká koruna"),
        "EUR" => t("euro"),
        "USD" => t("americký dolar"),
        "GBP" => t("britská libra"),
        "CHF" => t("švýcarský frank"),
        "PLN" => t("polský zlotý"),
        "HUF" => t("maďarský forint"),
        "RON" => t("rumunský lei"),
        "BGN" => t("bulharský lev"),
        "DKK" => t("dánská koruna"),
        "SEK" => t("švédská koruna"),
        "NOK" => t("norská koruna"),
        "ISK" => t("islandská koruna"),
        "TRY" => t("turecká lira"),
        "JPY" => t("japonský jen"),
        "CNY" => t("čínský jüan"),
        "HKD" => t("hongkongský dolar"),
        "KRW" => t("jihokorejský won"),
        "INR" => t("indická rupie"),
        "IDR" => t("indonéská rupie"),
        "MYR" => t("malajsijský ringgit"),
        "PHP" => t("filipínské peso"),
        "SGD" => t("singapurský dolar"),
        "THB" => t("thajský baht"),
        "AUD" => t("australský dolar"),
        "NZD" => t("novozélandský dolar"),
        "CAD" => t("kanadský dolar"),
        "MXN" => t("mexické peso"),
        "BRL" => t("brazilský real"),
        "ILS" => t("izraelský šekel"),
        "ZAR" => t("jihoafrický rand"),
        "XDR" => t("zvláštní práva čerpání (MMF)"),
        _ => return None,
    })
}

// ---------------------------------------------------------------- čtení zdrojů

/// Číslo s desetinnou čárkou i tečkou (a mezerami jako oddělovači tisíců).
fn parse_number(text: &str) -> Option<f64> {
    text.trim().replace([' ', '\u{a0}'], "").replace(',', ".").parse().ok()
}

fn parse_cnb(text: &str) -> Result<Rates, String> {
    let mut lines = text.lines();
    let first = lines.next().ok_or(t("prázdná odpověď ČNB"))?;
    let date = first.split_whitespace().next().unwrap_or_default().to_string();
    let mut rates = Rates { date, ..Default::default() };
    rates.per_unit.insert("CZK".to_string(), 1.0);
    rates.names.insert("CZK".to_string(), "česká koruna".to_string());
    for line in lines.skip(1) {
        let cols: Vec<&str> = line.split('|').collect();
        let [country, currency, amount, code, rate] = cols.as_slice() else { continue };
        let (Some(amount), Some(rate)) = (parse_number(amount), parse_number(rate)) else { continue };
        if amount <= 0.0 || rate <= 0.0 {
            continue;
        }
        let code = code.trim().to_string();
        rates.names.insert(code.clone(), format!("{} ({})", currency.trim(), country.trim()));
        rates.per_unit.insert(code, rate / amount);
    }
    if rates.per_unit.len() < 2 {
        return Err(t("odpověď ČNB nejde přečíst").to_string());
    }
    Ok(rates)
}

/// Hodnota atributu `name='…'` nebo `name="…"` v kousku XML.
fn attribute<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let start = text.find(&format!("{name}="))? + name.len() + 1;
    let quote = text[start..].chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let rest = &text[start + 1..];
    Some(&rest[..rest.find(quote)?])
}

fn parse_ecb(text: &str) -> Result<Rates, String> {
    let mut rates = Rates::default();
    rates.per_unit.insert("EUR".to_string(), 1.0);
    for part in text.split("<Cube").skip(1) {
        let tag = &part[..part.find('>').unwrap_or(part.len())];
        if let Some(time) = attribute(tag, "time") {
            rates.date = time.to_string();
        }
        if let (Some(code), Some(rate)) = (attribute(tag, "currency"), attribute(tag, "rate").and_then(parse_number))
            && rate > 0.0
        {
            // ECB: kolik jednotek měny za 1 EUR → 1 jednotka = 1 / rate EUR.
            rates.per_unit.insert(code.to_string(), 1.0 / rate);
        }
    }
    if rates.per_unit.len() < 2 {
        return Err(t("odpověď ECB nejde přečíst").to_string());
    }
    Ok(rates)
}

// ---------------------------------------------------------------- stahování a mezipaměť

/// Stav kurzů jednoho zdroje (pro kartu).
#[derive(Clone, Default)]
pub struct Status {
    pub rates: Option<Arc<Rates>>,
    pub error: Option<String>,
    pub loading: bool,
    /// Kdy se kurzy naposledy stáhly (Unix čas).
    pub fetched: i64,
}

#[derive(Default)]
struct Entry {
    status: Status,
    /// Další pokus po chybě nejdřív v (Unix čas).
    retry_at: i64,
    disk_checked: bool,
}

#[derive(Serialize, Deserialize)]
struct Cached {
    fetched: i64,
    rates: Rates,
}

fn entries() -> &'static Mutex<HashMap<Source, Entry>> {
    static ENTRIES: OnceLock<Mutex<HashMap<Source, Entry>>> = OnceLock::new();
    ENTRIES.get_or_init(Default::default)
}

fn cache_path(source: Source) -> PathBuf {
    crate::profiles::data_dir().join("kurzy").join(format!("{}.json", source.slug()))
}

/// Poslední okamžik, kdy zdroj mohl vydat nové kurzy (dnes nebo včera v čas vydání).
fn last_publish(source: Source) -> i64 {
    let now = Local::now();
    let today = now.date_naive().and_time(source.publish_time());
    let at = if now.naive_local() >= today { today } else { today - Duration::days(1) };
    Local.from_local_datetime(&at).earliest().map_or(0, |t| t.timestamp())
}

/// Kurzy zdroje. Když chybí nebo mohly vyjít nové, začne je stahovat na pozadí.
pub fn rates(source: Source) -> Status {
    if source == Source::Removed {
        return Status::default();
    }
    let Ok(mut map) = entries().lock() else { return Status::default() };
    let entry = map.entry(source).or_default();
    if !entry.disk_checked {
        entry.disk_checked = true;
        if let Some(cached) = std::fs::read(cache_path(source))
            .ok()
            .and_then(|data| serde_json::from_slice::<Cached>(&data).ok())
        {
            entry.status.rates = Some(Arc::new(cached.rates));
            entry.status.fetched = cached.fetched;
        }
    }
    let now = chrono::Utc::now().timestamp();
    let stale = entry.status.fetched < last_publish(source);
    if !entry.status.loading && stale && now >= entry.retry_at {
        entry.status.loading = true;
        std::thread::spawn(move || fetch(source));
    }
    entry.status.clone()
}

/// Kdy se karta má znovu podívat, jestli nevyšly nové kurzy (sekundy od teď, nejvýš hodina).
pub fn seconds_to_next_check(source: Source) -> u64 {
    let next = last_publish(source) + 24 * 3600;
    (next - chrono::Utc::now().timestamp()).clamp(30, 3600) as u64
}

fn fetch(source: Source) {
    let url = match source {
        Source::Ecb => ECB_URL,
        _ => CNB_URL,
    };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent(USER_AGENT)
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .http_status_as_error(false)
        .build()
        .into();
    let result = match agent.get(url).call() {
        Ok(response) if response.status().as_u16() >= 400 => {
            Err(tr!("{source} odpověděla chybou {status}", source = source.short(), status = response.status().as_u16()))
        },
        Ok(mut response) => match response.body_mut().read_to_vec() {
            Ok(body) => {
                let text = String::from_utf8_lossy(&body);
                match source {
                    Source::Ecb => parse_ecb(&text),
                    _ => parse_cnb(&text),
                }
            },
            Err(error) => Err(error.to_string()),
        },
        Err(error) => Err(error.to_string()),
    };
    if let Err(error) = &result {
        eprintln!("Telson: kurzy {} ({url}): {error}", source.short());
    }

    let now = chrono::Utc::now().timestamp();
    let Ok(mut map) = entries().lock() else { return };
    let entry = map.entry(source).or_default();
    entry.status.loading = false;
    match result {
        Ok(rates) => {
            let cached = Cached { fetched: now, rates };
            let path = cache_path(source);
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(data) = serde_json::to_vec(&cached) {
                let _ = std::fs::write(&path, data);
            }
            entry.status.rates = Some(Arc::new(cached.rates));
            entry.status.fetched = now;
            entry.status.error = None;
        },
        Err(error) => {
            entry.status.error = Some(error);
            entry.retry_at = now + RETRY_SECS;
        },
    }
}

/// Číslo česky: desetinná čárka, mezery mezi tisíci, `decimals` desetinných míst.
pub fn format_number(value: f64, decimals: usize) -> String {
    let text = format!("{:.*}", decimals, value.abs());
    let (int, frac) = text.split_once('.').unwrap_or((&text, ""));
    let mut grouped = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push('\u{a0}');
        }
        grouped.push(c);
    }
    let sign = if value < 0.0 && text.chars().any(|c| c.is_ascii_digit() && c != '0') { "-" } else { "" };
    if frac.is_empty() { format!("{sign}{grouped}") } else { format!("{sign}{grouped},{frac}") }
}

/// Rozumný počet desetinných míst pro částku (malé částky víc míst).
pub fn decimals_for(value: f64) -> usize {
    match value.abs() {
        v if v >= 100.0 => 2,
        v if v >= 1.0 => 3,
        v if v >= 0.01 => 4,
        _ => 6,
    }
}
