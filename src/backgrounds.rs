//! Pozadí startovací stránky (krok79) – **každý pohled má vlastní** (ukládá se se
//! startovací stránkou v `startovni.json`).
//!
//! Druhy: barva motivu, vlastní barva, přechod, vlastní obrázek, obrázek dne.
//! Obrázky dne jsou bez klíčů a registrace:
//! * **Bing** – `HPImageArchive.aspx` (JSON),
//! * **Wikimedia Commons** – obrázek dne z `api.wikimedia.org/feed` (bez klíče).
//!
//! Stahování a dekódování běží ve vlákně; obrázek dne se ukládá do
//! `~/.local/share/telson/pozadi/<zdroj>-<RRRR-MM-DD>.jpg` (+ `.json` s popisem),
//! takže se stahuje jen jednou denně. Bez sítě se použije poslední stažený.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use chrono::Datelike;
use serde::{Deserialize, Serialize};

use crate::i18n::t;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DailySource {
    #[default]
    Bing,
    Wikimedia,
    NasaIotd,
    EarthObservatory,
    Eso,
    Picsum,
    /// Jeden obrázek denně z kategorie Wikimedia Commons (vybrané fotky); po projití
    /// všech se jede znovu. Kategorie v `Background::commons_category`.
    CommonsCategory,
    /// Zdroj, který už Telson nemá (vyřazený: NASA APOD – často jen videa,
    /// ESA/Hubble – kanál vrací 404). Nenahrazuje se jiným – pozadí zůstane
    /// prázdné, ať je vidět, že je potřeba vybrat znovu. Není v nabídce.
    #[serde(other)]
    Removed,
}

impl DailySource {
    pub const ALL: [DailySource; 7] = [
        // Podle abecedy názvů v nabídce.
        DailySource::Bing,
        DailySource::Eso,
        DailySource::NasaIotd,
        DailySource::EarthObservatory,
        DailySource::Picsum,
        DailySource::Wikimedia,
        DailySource::CommonsCategory,
    ];

    /// Mění služba obrázek opravdu každý den? (Jen u nich se zkouší znovu každou hodinu,
    /// když je po půlnoci pořád včerejší.)
    fn changes_daily(self) -> bool {
        matches!(self, DailySource::Bing | DailySource::Wikimedia)
    }

    pub fn name(self) -> &'static str {
        match self {
            DailySource::Bing => t("Bing – obrázek dne"),
            DailySource::Wikimedia => t("Wikimedia Commons – obrázek dne"),
            DailySource::NasaIotd => t("NASA – obrázek dne (Image of the Day)"),
            DailySource::EarthObservatory => t("NASA Earth Observatory – Země z oběžné dráhy"),
            DailySource::Eso => t("ESO – obrázek týdne"),
            DailySource::Picsum => t("Náhodná fotka dne (Picsum)"),
            DailySource::CommonsCategory => t("Wikimedia Commons – téma (zvířata, příroda…)"),
            DailySource::Removed => t("— zdroj už není k dispozici, vyber jiný —"),
        }
    }

    fn slug(self) -> &'static str {
        match self {
            DailySource::Bing => "bing",
            DailySource::Wikimedia => "wikimedia",
            DailySource::NasaIotd => "nasa-iotd",
            DailySource::EarthObservatory => "earth-observatory",
            DailySource::Eso => "eso",
            DailySource::Picsum => "picsum",
            DailySource::CommonsCategory => "commons",
            DailySource::Removed => "vyrazeny",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BgKind {
    /// Plocha motivu (výchozí).
    #[default]
    Theme,
    Color,
    Gradient,
    Image,
    /// Galerie: obrázky z místní složky (krok82).
    Folder,
    Daily,
}

impl BgKind {
    pub const ALL: [BgKind; 6] =
        [BgKind::Theme, BgKind::Color, BgKind::Gradient, BgKind::Image, BgKind::Folder, BgKind::Daily];

    pub fn name(self) -> &'static str {
        match self {
            BgKind::Theme => t("Podle motivu"),
            BgKind::Color => t("Barva"),
            BgKind::Gradient => t("Přechod"),
            BgKind::Image => t("Vlastní obrázek"),
            BgKind::Folder => t("Galerie (složka s obrázky)"),
            BgKind::Daily => t("Obrázek dne"),
        }
    }
}

/// Kolik starších obrázků dne si nechat v archivu (celý prohlížeč, `startovni.json`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArchiveKeep {
    Off,
    /// Výchozí – ať je hned vidět, k čemu archiv je.
    #[default]
    Days30,
    Count100,
    All,
}

impl ArchiveKeep {
    pub const ALL: [ArchiveKeep; 4] = [ArchiveKeep::Off, ArchiveKeep::Days30, ArchiveKeep::Count100, ArchiveKeep::All];

    pub fn name(self) -> &'static str {
        match self {
            ArchiveKeep::Off => t("Neukládat (staré obrázky mazat)"),
            ArchiveKeep::Days30 => t("Posledních 30 dní"),
            ArchiveKeep::Count100 => t("Posledních 100 obrázků"),
            ArchiveKeep::All => t("Všechny"),
        }
    }

    fn code(self) -> u8 {
        self as u8
    }

    fn from_code(code: u8) -> Self {
        Self::ALL.into_iter().find(|k| k.code() == code).unwrap_or_default()
    }
}

static ARCHIVE_KEEP: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(ArchiveKeep::Days30 as u8);

/// Nastaví archiv pro vlákna stahování (volá startovací stránka a nastavení).
pub fn set_archive_keep(keep: ArchiveKeep) {
    ARCHIVE_KEEP.store(keep.code(), std::sync::atomic::Ordering::Relaxed);
}

fn archive_keep() -> ArchiveKeep {
    ArchiveKeep::from_code(ARCHIVE_KEEP.load(std::sync::atomic::Ordering::Relaxed))
}

/// Složka archivu obrázků dne (dá se použít jako galerie).
pub fn archive_dir() -> PathBuf {
    cache_dir().join("archiv")
}

/// Obrázky v archivu (nejnovější poslední podle času změny).
fn archive_files() -> Vec<(PathBuf, std::time::SystemTime, u64)> {
    let mut files: Vec<_> = std::fs::read_dir(archive_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            meta.is_file().then(|| (e.path(), meta.modified().unwrap_or(std::time::UNIX_EPOCH), meta.len()))
        })
        .collect();
    files.sort_by_key(|(_, modified, _)| *modified);
    files
}

/// Počet obrázků a velikost archivu v bajtech.
pub fn archive_stats() -> (usize, u64) {
    let files = archive_files();
    (files.len(), files.iter().map(|(_, _, size)| size).sum())
}

/// Smaže celý archiv.
pub fn clear_archive() {
    for (path, _, _) in archive_files() {
        let _ = std::fs::remove_file(path);
    }
}

/// Název souboru obrázku dne pro pozadí (bez data), když pozadí obrázek dne používá.
pub fn daily_slug(bg: &Background) -> Option<String> {
    (bg.kind == BgKind::Daily && bg.daily != DailySource::Removed).then(|| cache_slug(bg))
}

/// Úklid mezipaměti: obrázky dne zdrojů / témat, které už žádný pohled nepoužívá a nejsou
/// z dneška, jdou do archivu (nebo pryč, když je archiv vypnutý). Běží ve vlákně, nejvýš
/// jednou za 10 minut.
pub fn cleanup_unused(used: Vec<String>) {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    if let Ok(mut last) = LAST.lock() {
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(600)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    std::thread::spawn(move || {
        let keep = archive_keep();
        let today = today();
        for entry in std::fs::read_dir(cache_dir()).into_iter().flatten().flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let file = entry.file_name().to_string_lossy().into_owned();
            let stem = file.rsplit_once('.').map_or(file.as_str(), |(stem, _)| stem);
            // Nové názvy „<slug>_<datum>“; staré (z prvních verzí) „<slug>-<datum>“ bez podtržítka.
            let Some((slug, date)) = stem.rsplit_once('_') else {
                let _ = std::fs::remove_file(&path);
                continue;
            };
            if date == today || used.iter().any(|u| u == slug) {
                continue;
            }
            if keep != ArchiveKeep::Off && file.ends_with(".jpg") {
                let _ = std::fs::create_dir_all(archive_dir());
                if std::fs::rename(&path, archive_dir().join(&file)).is_ok() {
                    continue;
                }
            }
            let _ = std::fs::remove_file(&path);
        }
        prune_archive(keep);
    });
}

/// Uklidí archiv podle nastavení (nejstarší pryč).
fn prune_archive(keep: ArchiveKeep) {
    let files = archive_files();
    let remove: Vec<&PathBuf> = match keep {
        ArchiveKeep::All => Vec::new(),
        ArchiveKeep::Off => files.iter().map(|(p, ..)| p).collect(),
        ArchiveKeep::Days30 => {
            let limit = std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 24 * 3600);
            files.iter().filter(|(_, modified, _)| *modified < limit).map(|(p, ..)| p).collect()
        },
        ArchiveKeep::Count100 => {
            let extra = files.len().saturating_sub(100);
            files.iter().take(extra).map(|(p, ..)| p).collect()
        },
    };
    for path in remove {
        let _ = std::fs::remove_file(path);
    }
}

/// Jak umístit obrázek na plochu (jako pozadí plochy v systému).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageFit {
    /// Vyplnit celou plochu, přesah oříznout (na šířku vystředit, na výšku od horního okraje).
    Fill,
    /// Celý obrázek, zbytek plochy v barvě motivu (výchozí).
    #[default]
    Fit,
    /// Roztáhnout přes celou plochu (bez zachování poměru stran).
    Stretch,
    /// Původní velikost uprostřed.
    Center,
    /// Opakovat v původní velikosti od levého horního rohu.
    Tile,
}

impl ImageFit {
    /// Ořízne nebo zdeformuje obrázek, který nemá poměr stran plochy?
    /// Má smysl ukotvení (kde se ořízne / kam se obrázek posadí)?
    pub fn uses_anchor(self) -> bool {
        matches!(self, ImageFit::Fill | ImageFit::Fit | ImageFit::Center)
    }

    pub fn needs_landscape(self) -> bool {
        matches!(self, ImageFit::Fill | ImageFit::Stretch)
    }

    pub const ALL: [ImageFit; 5] = [ImageFit::Fill, ImageFit::Fit, ImageFit::Stretch, ImageFit::Center, ImageFit::Tile];

    pub fn name(self) -> &'static str {
        match self {
            ImageFit::Fill => t("Vyplnit (oříznout)"),
            ImageFit::Fit => t("Přizpůsobit (celý obrázek)"),
            ImageFit::Stretch => t("Roztáhnout"),
            ImageFit::Center => t("Vystředit (původní velikost)"),
            ImageFit::Tile => t("Dlaždice"),
        }
    }
}

/// Jak často měnit obrázek z galerie.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FolderChange {
    /// Jednou denně (podle data, popořadě abecedně).
    #[default]
    Daily,
    /// Při každém zobrazení startovací stránky (náhodně, ne dvakrát po sobě stejný).
    EachView,
}

impl FolderChange {
    pub const ALL: [FolderChange; 2] = [FolderChange::Daily, FolderChange::EachView];

    pub fn name(self) -> &'static str {
        match self {
            FolderChange::Daily => t("Jednou denně"),
            FolderChange::EachView => t("Při každém zobrazení startovací stránky"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Background {
    #[serde(default)]
    pub kind: BgKind,
    #[serde(default = "default_color")]
    pub color: [u8; 3],
    #[serde(default = "default_color2")]
    pub color2: [u8; 3],
    /// Přechod shora dolů (jinak zleva doprava).
    #[serde(default = "yes")]
    pub vertical: bool,
    /// Cesta k vlastnímu obrázku.
    #[serde(default)]
    pub image: String,
    #[serde(default)]
    pub daily: DailySource,
    /// Galerie: složka s obrázky a jak často obrázek měnit.
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub folder_change: FolderChange,
    /// Umístění obrázku (vlastní obrázek, galerie, obrázek dne).
    #[serde(default)]
    pub fit: ImageFit,
    /// Ukotvení obrázku: [vodorovně, svisle], 0 = vlevo/nahoře, 1 = střed, 2 = vpravo/dole.
    /// Výchozí nahoře uprostřed (u fotek bývá důležité nahoře – hlava, vrchol hory).
    #[serde(default = "default_anchor")]
    pub anchor: [u8; 2],
    /// Ztmavení / zesvětlení obrázku barvou plochy (0 – 0,8), kvůli čitelnosti.
    #[serde(default = "default_dim")]
    pub dim: f32,
    /// Kategorie Wikimedia Commons pro zdroj „téma“ (bez předpony `Category:`).
    #[serde(default = "default_commons_category")]
    pub commons_category: String,
    /// Popis obrázku dne v pravém dolním rohu.
    #[serde(default = "yes")]
    pub caption: bool,
}

fn yes() -> bool {
    true
}
fn default_color() -> [u8; 3] {
    [0x1f, 0x3a, 0x4d]
}
fn default_color2() -> [u8; 3] {
    [0x2f, 0xb8, 0xa6]
}
fn default_commons_category() -> String {
    commons_topics()[0].1.to_string()
}

/// Hotová témata pro zdroj „Wikimedia Commons – téma“: (název, kategorie).
/// Kategorie „Featured pictures“ = nejlépe hodnocené fotky Commons (velké rozlišení).
pub fn commons_topics() -> [(&'static str, &'static str); 11] {
    [
        (t("Zvířata"), "Featured pictures of animals"),
        (t("Kočky"), "Quality images of cats"),
        (t("Psi"), "Quality images of dogs"),
        (t("Ptáci"), "Featured pictures of birds"),
        (t("Savci"), "Featured pictures of mammals"),
        (t("Rostliny a květiny"), "Featured pictures of plants"),
        (t("Krajina"), "Featured pictures of landscapes"),
        (t("Astronomie a vesmír"), "Featured pictures of astronomy"),
        (t("Architektura"), "Featured pictures of architecture"),
        (t("Kvalitní fotky – zvířata"), "Quality images of animals"),
        (t("Kvalitní fotky – krajina"), "Quality images of landscapes"),
    ]
}

fn default_anchor() -> [u8; 2] {
    [1, 0]
}

fn default_dim() -> f32 {
    0.25
}

impl Default for Background {
    fn default() -> Self {
        Self {
            kind: BgKind::Theme,
            color: default_color(),
            color2: default_color2(),
            vertical: true,
            image: String::new(),
            daily: DailySource::Bing,
            folder: String::new(),
            folder_change: FolderChange::Daily,
            fit: ImageFit::Fit,
            anchor: default_anchor(),
            commons_category: default_commons_category(),
            dim: default_dim(),
            caption: true,
        }
    }
}

impl Background {
    /// Je pod obsahem obrázek (zkratky pak dostanou neprůhledné pozadí)?
    pub fn is_picture(&self) -> bool {
        matches!(self.kind, BgKind::Image | BgKind::Folder | BgKind::Daily)
    }
}

/// Popis obrázku (hlavně obrázku dne).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Info {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub credit: String,
    #[serde(default)]
    pub link: String,
    /// Adresa staženého obrázku (pozná se tak, že služba ještě nevyměnila včerejší).
    #[serde(default)]
    pub url: String,
    /// Dnešní obrázek je zatím stejný jako včerejší – zkoušet znovu každou hodinu.
    #[serde(default)]
    pub stale: bool,
    /// Kdy se naposledy zkoušelo stáhnout (Unix, s).
    #[serde(default)]
    pub checked: u64,
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Obrázky dne, které jsou zatím včerejší („<slug>_<datum>“) – klíč se pak mění každou
/// hodinu, takže se znovu načtou a stáhnou.
fn stale_set() -> &'static Mutex<std::collections::HashSet<String>> {
    static STALE: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    STALE.get_or_init(Default::default)
}

fn set_stale(name: &str, stale: bool) {
    if let Ok(mut set) = stale_set().lock() {
        if stale {
            set.insert(name.to_string());
        } else {
            set.remove(name);
        }
    }
}

enum Slot {
    Loading,
    Ready(egui::ColorImage, Info),
    /// Už je v textuře (v hlavním vlákně).
    Taken,
    Failed(String),
}

fn slots() -> &'static Mutex<HashMap<String, Slot>> {
    static SLOTS: OnceLock<Mutex<HashMap<String, Slot>>> = OnceLock::new();
    SLOTS.get_or_init(Default::default)
}

struct Loaded {
    texture: egui::TextureHandle,
    info: Info,
}

thread_local! {
    static TEXTURES: std::cell::RefCell<HashMap<String, Loaded>> = std::cell::RefCell::new(HashMap::new());
}

fn cache_dir() -> PathBuf {
    crate::profiles::data_dir().join("pozadi")
}

fn today() -> String {
    let now = chrono::Local::now();
    format!("{:04}-{:02}-{:02}", now.year(), now.month(), now.day())
}

/// Klíč obrázku: soubor (i s časem změny, ať se nový obsah načte) nebo zdroj + den.
fn file_key(path: &str) -> String {
    let modified = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    format!("file:{path}:{modified}")
}

/// Obrázky ve složce (abecedně), s mezipamětí – složka se čte nejvýš jednou za 30 s.
fn folder_images(folder: &str) -> Vec<PathBuf> {
    thread_local! {
        static LISTS: std::cell::RefCell<HashMap<String, (std::time::Instant, Vec<PathBuf>)>> =
            std::cell::RefCell::new(HashMap::new());
    }
    LISTS.with_borrow_mut(|lists| {
        if let Some((read, list)) = lists.get(folder) {
            if read.elapsed() < std::time::Duration::from_secs(30) {
                return list.clone();
            }
        }
        let mut list: Vec<PathBuf> = std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| ["jpg", "jpeg", "png", "webp"].contains(&e.to_ascii_lowercase().as_str()))
            })
            .collect();
        list.sort();
        lists.insert(folder.to_string(), (std::time::Instant::now(), list.clone()));
        list
    })
}

thread_local! {
    /// Galerie „při každém zobrazení“: (složka) → (vybraný obrázek, snímek, kdy se naposledy kreslil).
    static FOLDER_PICK: std::cell::RefCell<HashMap<String, (usize, u64)>> = std::cell::RefCell::new(HashMap::new());
}

/// Obrázek z galerie, který se má teď ukázat.
fn folder_pick(ctx: &egui::Context, bg: &Background) -> Option<PathBuf> {
    let folder = bg.folder.trim();
    let images = folder_images(folder);
    if images.is_empty() {
        return None;
    }
    let count = images.len();
    let index = match bg.folder_change {
        FolderChange::Daily => {
            let day = chrono::Local::now().date_naive().num_days_from_ce().max(0) as usize;
            day % count
        },
        FolderChange::EachView => {
            // „Zobrazení“ = startovací stránka se v minulém snímku nekreslila (nový tab,
            // přepnutí na tab se startovací stránkou, návrat ze stránky).
            let frame = ctx.cumulative_pass_nr();
            FOLDER_PICK.with_borrow_mut(|picks| {
                let entry = picks.get(folder).copied();
                let index = match entry {
                    Some((index, last)) if last + 1 >= frame => index,
                    previous => {
                        let nanos = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.subsec_nanos() as usize ^ d.as_secs() as usize);
                        let mut index = nanos % count;
                        if count > 1 && previous.is_some_and(|(old, _)| old == index) {
                            index = (index + 1) % count;
                        }
                        index
                    },
                };
                picks.insert(folder.to_string(), (index, frame));
                index
            })
        },
    };
    images.get(index).cloned()
}

fn key(ctx: &egui::Context, bg: &Background) -> Option<String> {
    match bg.kind {
        BgKind::Folder if !bg.folder.trim().is_empty() => {
            folder_pick(ctx, bg).map(|path| file_key(&path.to_string_lossy()))
        },
        BgKind::Image if !bg.image.trim().is_empty() => {
            Some(file_key(bg.image.trim()))
        },
        BgKind::Daily if bg.daily == DailySource::Removed => None,
        BgKind::Daily => {
            let name = format!("{}_{}", cache_slug(bg), today());
            let stale = stale_set().lock().is_ok_and(|set| set.contains(&name));
            // Včerejší obrázek: jiný klíč každou hodinu → načte se znovu a zkusí se stáhnout.
            let retry = if stale { format!(":h{}", unix_now() / 3600) } else { String::new() };
            Some(format!("daily:{name}{retry}"))
        },
        _ => None,
    }
}

const USER_AGENT: &str = "Telson/0.0.1 (https://github.com/DaTTcz/Telson)";
const MAX_SIDE: u32 = 2560;

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(USER_AGENT)
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .build()
        .into()
}

fn get_text(url: &str) -> Result<String, String> {
    let mut response = agent().get(url).call().map_err(|e| e.to_string())?;
    response.body_mut().read_to_string().map_err(|e| e.to_string())
}

fn get_bytes(url: &str) -> Result<Vec<u8>, String> {
    let mut response = agent().get(url).call().map_err(|e| e.to_string())?;
    response
        .body_mut()
        .with_config()
        .limit(40 * 1024 * 1024)
        .read_to_vec()
        .map_err(|e| e.to_string())
}

fn decode(bytes: &[u8]) -> Result<egui::ColorImage, String> {
    let mut image = image::load_from_memory(bytes).map_err(|e| tr!("obrázek nejde přečíst: {error}", error = e))?;
    if image.width() > MAX_SIDE || image.height() > MAX_SIDE {
        image = image.thumbnail(MAX_SIDE, MAX_SIDE);
    }
    let rgba = image.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

/// Odstraní HTML značky a zbytečné mezery (popisky z Wikimedie).
fn strip_html(text: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {},
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Zjistí adresu a popis dnešního obrázku.
/// Název v mezipaměti: zdroj, u témat Commons i kategorie (každá má vlastní soubor).
fn cache_slug(bg: &Background) -> String {
    if bg.daily != DailySource::CommonsCategory {
        return bg.daily.slug().to_string();
    }
    let mut slug = String::from("commons-");
    for c in bg.commons_category.trim().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let mut slug = slug.trim_end_matches('-').to_string();
    // Jen fotky na šířku = jiný výběr obrázku než bez omezení.
    if bg.fit.needs_landscape() {
        slug.push_str("-sirka");
    }
    slug
}

/// Dotaz na API Wikimedia Commons.
fn commons_api(params: &[(&str, &str)]) -> Result<serde_json::Value, String> {
    let url = url::Url::parse_with_params(
        "https://commons.wikimedia.org/w/api.php",
        params.iter().copied().chain([("format", "json"), ("formatversion", "2")]),
    )
    .map_err(|e| e.to_string())?;
    let text = get_text(url.as_str())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// Obrázek dne z kategorie Commons: číslo dne modulo počet obrázků – denně o jeden dál,
/// po projití všech znovu od začátku. Na všech počítačích stejný.
fn commons_category(category: &str, landscape_only: bool) -> Result<(String, Info), String> {
    let category = category.trim().trim_start_matches("Category:").trim();
    if category.is_empty() {
        return Err(t("není zadaná kategorie").to_string());
    }
    // `deepcat:` hledá i v podkategoriích (zvířata → ptáci, savci…); stálé pořadí podle nahrání.
    let search = |query: &str, offset: usize| {
        let offset = offset.to_string();
        commons_api(&[
            ("action", "query"),
            ("list", "search"),
            ("srsearch", query),
            ("srnamespace", "6"),
            ("srlimit", "1"),
            ("sroffset", &offset),
            ("srsort", "create_timestamp_asc"),
            ("srinfo", "totalhits"),
            ("srprop", ""),
        ])
    };
    let total_of = |json: &serde_json::Value| json["query"]["searchinfo"]["totalhits"].as_u64().unwrap_or(0);
    let mut query = format!("deepcat:\"{category}\" filetype:bitmap");
    let mut json = search(&query, 0)?;
    let mut total = total_of(&json);
    if total == 0 {
        // Příliš velký strom podkategorií – aspoň obrázky přímo v kategorii.
        query = format!("incategory:\"{category}\" filetype:bitmap");
        json = search(&query, 0)?;
        total = total_of(&json);
    }
    if total == 0 {
        return Err(tr!("v kategorii „{category}“ nejsou obrázky (zkontroluj název)", category = category));
    }
    // Hledání umí posun nejvýš o 10 000.
    let count = total.min(9_999);
    let day = chrono::Local::now().date_naive().num_days_from_ce().max(0) as u64;
    // U „Vyplnit“ / „Roztáhnout“ fotky na výšku a čtvercové přeskočit (ořízly by se moc) – vezme se
    // další v pořadí; nejvýš 25 pokusů, pak nic. U ostatních umístění se bere každá.
    let mut found = None;
    for step in 0..25_u64 {
        let index = ((day + step) % count) as usize;
        let json = search(&query, index)?;
        let Some(title) = json["query"]["search"][0]["title"].as_str().map(str::to_string) else { continue };
        let info = commons_api(&[
            ("action", "query"),
            ("titles", &title),
            ("prop", "imageinfo"),
            ("iiprop", "url|size|extmetadata"),
            ("iiurlwidth", "1920"),
        ])?;
        let image = info["query"]["pages"][0]["imageinfo"][0].clone();
        let width = image["width"].as_u64().unwrap_or(0);
        let height = image["height"].as_u64().unwrap_or(0);
        // Jen výrazně na šířku = aspoň 1,4 : 1 (zhruba 3:2 a širší).
        if height > 0 && (!landscape_only || width * 10 >= height * 14) {
            found = Some((title, image));
            break;
        }
    }
    let (title, image) = found.ok_or(t("v tématu se nenašla fotka dost na šířku"))?;
    let image = &image;
    let url = image["thumburl"]
        .as_str()
        .or_else(|| image["url"].as_str())
        .ok_or(t("soubor nemá adresu obrázku"))?
        .to_string();
    let meta = &image["extmetadata"];
    let description = strip_html(meta["ImageDescription"]["value"].as_str().unwrap_or(""));
    let file = title.trim_start_matches("File:");
    let name = file.rsplit_once('.').map_or(file, |(n, _)| n).to_string();
    Ok((
        url,
        Info {
            title: if description.is_empty() { name } else { description },
            credit: strip_html(meta["Artist"]["value"].as_str().unwrap_or("")),
            link: image["descriptionurl"].as_str().unwrap_or("").to_string(),
            ..Default::default()
        },
    ))
}

fn daily_url(source: DailySource, category: &str, landscape_only: bool) -> Result<(String, Info), String> {
    match source {
        DailySource::CommonsCategory => commons_category(category, landscape_only),

        DailySource::Removed => Err(t("zdroj už není k dispozici").to_string()),
        DailySource::Bing => {
            let text = get_text("https://www.bing.com/HPImageArchive.aspx?format=js&idx=0&n=1&mkt=cs-CZ")?;
            let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            let image = &json["images"][0];
            let base = image["urlbase"].as_str().ok_or(t("Bing nevrátil obrázek"))?;
            let link = image["copyrightlink"].as_str().unwrap_or("").to_string();
            Ok((
                format!("https://www.bing.com{base}_1920x1080.jpg"),
                Info {
                    title: image["title"].as_str().unwrap_or("").to_string(),
                    credit: image["copyright"].as_str().unwrap_or("").to_string(),
                    link,
                    ..Default::default()
                },
            ))
        },
        DailySource::NasaIotd => rss_image("https://www.nasa.gov/feeds/iotd-feed/", "NASA – Image of the Day"),
        DailySource::EarthObservatory => rss_image(
            "https://earthobservatory.nasa.gov/feeds/image-of-the-day.rss",
            "NASA Earth Observatory",
        ),
        DailySource::Eso => rss_image("https://www.eso.org/public/images/potw/feed/", "ESO – Picture of the Week"),
        DailySource::Picsum => {
            // Stejné „semínko“ = celý den stejná fotka.
            let url = format!("https://picsum.photos/seed/telson-{}/1920/1080", today());
            Ok((
                url,
                Info {
                    title: "Náhodná fotka dne".to_string(),
                    credit: "Lorem Picsum (Unsplash)".to_string(),
                    link: "https://picsum.photos".to_string(),
                    ..Default::default()
                },
            ))
        },
        DailySource::Wikimedia => {
            let now = chrono::Local::now();
            let url = format!(
                "https://api.wikimedia.org/feed/v1/wikipedia/en/featured/{:04}/{:02}/{:02}",
                now.year(),
                now.month(),
                now.day()
            );
            let text = get_text(&url)?;
            let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            let image = &json["image"];
            let thumb = image["thumbnail"]["source"].as_str().ok_or(t("Wikimedia dnes obrázek nemá"))?;
            // Náhled má v adrese šířku („…/640px-Soubor.jpg“) – chceme větší.
            let url = match thumb.rfind("px-") {
                Some(px) => {
                    let slash = thumb[..px].rfind('/').map_or(0, |s| s + 1);
                    let width = image["image"]["width"].as_u64().unwrap_or(1920).min(1920);
                    format!("{}{width}{}", &thumb[..slash], &thumb[px..])
                },
                None => thumb.to_string(),
            };
            Ok((
                url,
                Info {
                    title: strip_html(image["description"]["text"].as_str().unwrap_or("")),
                    credit: strip_html(image["artist"]["text"].as_str().unwrap_or("")),
                    link: image["file_page"].as_str().unwrap_or("").to_string(),
                    ..Default::default()
                },
            ))
        },
    }
}

/// Hodnota atributu `name="…"` v kousku XML/HTML.
fn attr(text: &str, tag: &str, name: &str) -> Option<String> {
    let start = text.find(tag)?;
    let rest = &text[start..];
    let end = rest.find('>')?;
    let tag_text = &rest[..end];
    let key = format!("{name}=\"");
    let value_start = tag_text.find(&key)? + key.len();
    let value_end = tag_text[value_start..].find('"')? + value_start;
    Some(tag_text[value_start..value_end].replace("&amp;", "&"))
}

/// Text mezi `<tag>` a `</tag>` (bez CDATA a HTML).
fn element(text: &str, tag: &str) -> Option<String> {
    let start = text.find(&format!("<{tag}>"))? + tag.len() + 2;
    let end = text[start..].find(&format!("</{tag}>"))? + start;
    let value = text[start..end].trim().trim_start_matches("<![CDATA[").trim_end_matches("]]>");
    Some(strip_html(&value.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">")))
}

/// Obrázek z první položky RSS kanálu (enclosure, media:content nebo obrázek v popisu).
fn rss_image(feed: &str, credit: &str) -> Result<(String, Info), String> {
    let xml = get_text(feed)?;
    let start = xml.find("<item").ok_or(t("kanál nemá žádnou položku"))?;
    let end = xml[start..].find("</item>").map_or(xml.len(), |e| e + start);
    let item = &xml[start..end];
    let url = attr(item, "<enclosure", "url")
        .or_else(|| attr(item, "<media:content", "url"))
        .or_else(|| {
            // Obrázek v popisu (HTML je escapované).
            let html = item.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"");
            attr(&html, "<img", "src")
        })
        .or_else(|| attr(item, "<media:thumbnail", "url"))
        .ok_or(t("v kanálu není obrázek"))?;
    Ok((
        url,
        Info {
            title: element(item, "title").unwrap_or_default(),
            credit: credit.to_string(),
            link: element(item, "link").unwrap_or_default(),
            ..Default::default()
        },
    ))
}

/// Obrázek dne – z mezipaměti, nebo stáhnout; bez sítě poslední stažený.
fn load_daily(bg: &Background, date: &str) -> Result<(egui::ColorImage, Info), String> {
    let dir = cache_dir();
    let slug = cache_slug(bg);
    // „_“ před datem: žádný název zdroje ho neobsahuje, takže se kategorie nepletou.
    let prefix = format!("{slug}_");
    let base = dir.join(format!("{prefix}{date}"));
    let image_path = base.with_extension("jpg");
    let info_path = base.with_extension("json");
    let read_info = |path: &Path| {
        std::fs::read(path)
            .ok()
            .and_then(|d| serde_json::from_slice::<Info>(&d).ok())
            .unwrap_or_default()
    };
    let name = format!("{prefix}{date}");
    let today_info = std::fs::read(&info_path).ok().and_then(|d| serde_json::from_slice::<Info>(&d).ok());
    if let Ok(bytes) = std::fs::read(&image_path) {
        let info = today_info.clone().unwrap_or_default();
        let retry = info.stale && bg.daily.changes_daily() && unix_now().saturating_sub(info.checked) >= 3600;
        if !retry {
            set_stale(&name, info.stale && bg.daily.changes_daily());
            return Ok((decode(&bytes)?, info));
        }
    }
    let today_stale = today_info.as_ref().is_some_and(|i| i.stale) && bg.daily.changes_daily();
    // Adresa posledního staženého obrázku (dnešní, jinak nejnovější starší).
    let previous_url = today_info.map(|i| i.url).filter(|u| !u.is_empty()).or_else(|| {
        let mut infos: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension().is_some_and(|e| e == "json")
                    && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&prefix))
            })
            .collect();
        infos.sort();
        infos.pop().map(|p| read_info(&p).url).filter(|u| !u.is_empty())
    });
    let fetched = daily_url(bg.daily, &bg.commons_category, bg.fit.needs_landscape())
        .and_then(|(url, info)| Ok((get_bytes(&url)?, url, info)));
    match fetched {
        Ok((bytes, url, mut info)) => {
            info.stale = bg.daily.changes_daily() && previous_url.as_deref() == Some(url.as_str());
            info.checked = unix_now();
            info.url = url;
            set_stale(&name, info.stale);
            let image = decode(&bytes)?;
            let _ = std::fs::create_dir_all(&dir);
            // Starší obrázky téhož zdroje: do archivu (když je zapnutý a nový obrázek je opravdu
            // jiný – jinak by v archivu byl dvakrát), jinak smazat. V mezipaměti zůstane jen dnešní.
            let keep = archive_keep();
            let archive = keep != ArchiveKeep::Off && !info.stale;
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let file = entry.file_name().to_string_lossy().into_owned();
                    if !file.starts_with(&prefix) {
                        continue;
                    }
                    if archive && file.ends_with(".jpg") && entry.path() != image_path {
                        let _ = std::fs::create_dir_all(archive_dir());
                        if std::fs::rename(entry.path(), archive_dir().join(&file)).is_ok() {
                            continue;
                        }
                    }
                    let _ = std::fs::remove_file(entry.path());
                }
            }
            prune_archive(keep);
            let _ = std::fs::write(&image_path, &bytes);
            if let Ok(data) = serde_json::to_vec_pretty(&info) {
                let _ = std::fs::write(&info_path, data);
            }
            Ok((image, info))
        },
        Err(error) => {
            // Bez sítě: nejnovější uložený obrázek tohoto zdroje (u včerejšího se zkusí
            // znovu za hodinu – klíč se mění dál).
            set_stale(&name, today_stale);
            let mut cached: Vec<PathBuf> = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension().is_some_and(|e| e == "jpg")
                        && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&prefix))
                })
                .collect();
            cached.sort();
            match cached.pop() {
                Some(path) => {
                    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                    Ok((decode(&bytes)?, read_info(&path.with_extension("json"))))
                },
                None => Err(tr!("obrázek dne se nepodařilo stáhnout: {error}", error = error)),
            }
        },
    }
}

fn start_loading(key: String, bg: &Background) {
    let mut bg = bg.clone();
    // Galerie: načíst vybraný soubor (je v klíči „file:<cesta>:<čas>“).
    if bg.kind == BgKind::Folder {
        if let Some(path) = key.strip_prefix("file:").and_then(|rest| rest.rsplit_once(':')).map(|(p, _)| p) {
            bg.image = path.to_string();
        }
    }
    if let Ok(mut slots) = slots().lock() {
        if slots.contains_key(&key) {
            return;
        }
        slots.insert(key.clone(), Slot::Loading);
    }
    std::thread::spawn(move || {
        let result = match bg.kind {
            BgKind::Daily => load_daily(&bg, &today()),
            _ => std::fs::read(bg.image.trim())
                .map_err(|e| tr!("soubor nejde otevřít: {error}", error = e))
                .and_then(|bytes| decode(&bytes))
                .map(|image| (image, Info::default())),
        };
        let slot = match result {
            Ok((image, info)) => Slot::Ready(image, info),
            Err(error) => {
                eprintln!("Telson: pozadí startovací stránky: {error}");
                Slot::Failed(error)
            },
        };
        if let Ok(mut slots) = slots().lock() {
            slots.insert(key, slot);
        }
    });
}

enum State {
    None,
    Loading,
    Failed(String),
    Ready(egui::TextureId, egui::Vec2, Info),
}

fn state(ctx: &egui::Context, bg: &Background) -> State {
    let Some(key) = key(ctx, bg) else { return State::None };
    if let Some(state) = TEXTURES.with_borrow(|t| {
        t.get(&key).map(|l| State::Ready(l.texture.id(), l.texture.size_vec2(), l.info.clone()))
    }) {
        return state;
    }
    let mut ready = None;
    let mut start = false;
    let state = {
        let Ok(mut slots) = slots().lock() else { return State::Failed(t("interní chyba").to_string()) };
        let taken = matches!(slots.get(&key), Some(Slot::Taken));
        if taken {
            // Textura se mezitím zahodila – načíst znovu.
            slots.remove(&key);
        }
        match slots.remove(&key) {
            None => {
                start = true;
                State::Loading
            },
            Some(Slot::Ready(image, info)) => {
                slots.insert(key.clone(), Slot::Taken);
                ready = Some((image, info));
                State::Loading
            },
            Some(Slot::Failed(error)) => {
                slots.insert(key.clone(), Slot::Failed(error.clone()));
                State::Failed(error)
            },
            Some(other) => {
                slots.insert(key.clone(), other);
                State::Loading
            },
        }
    };
    if start {
        start_loading(key.clone(), bg);
    }
    if let Some((image, info)) = ready {
        let texture = ctx.load_texture(format!("telson-bg-{key}"), image, egui::TextureOptions::LINEAR);
        let result = State::Ready(texture.id(), texture.size_vec2(), info.clone());
        TEXTURES.with_borrow_mut(|t| {
            // Galerie by časem nasbírala hodně velkých textur – nechat jen pár posledních
            // (zahozená se při dalším zobrazení načte znovu z disku / mezipaměti).
            while t.len() >= 4 {
                let Some(old) = t.keys().find(|k| **k != key).cloned() else { break };
                t.remove(&old);
                if let Ok(mut slots) = slots().lock() {
                    slots.remove(&old);
                }
            }
            t.insert(key, Loaded { texture, info });
        });
        return result;
    }
    state
}

fn rgb(c: [u8; 3]) -> egui::Color32 {
    egui::Color32::from_rgb(c[0], c[1], c[2])
}

/// Nakreslí pozadí do `rect`. Popis obrázku dne kreslí do pravého dolního rohu.
/// Vrací adresu zdroje, když uživatel klikl na popis obrázku dne.
pub fn paint(ui: &mut egui::Ui, rect: egui::Rect, bg: &Background) -> Option<String> {
    let mut clicked = None;
    let surface = ui.visuals().extreme_bg_color;
    let painter = ui.painter().clone();
    match bg.kind {
        BgKind::Theme => {
            painter.rect_filled(rect, 0.0, surface);
        },
        BgKind::Color => {
            painter.rect_filled(rect, 0.0, rgb(bg.color));
        },
        BgKind::Gradient => {
            let (a, b) = (rgb(bg.color), rgb(bg.color2));
            let mut mesh = egui::Mesh::default();
            let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()];
            let colors = if bg.vertical { [a, a, b, b] } else { [a, b, b, a] };
            for (pos, color) in corners.into_iter().zip(colors) {
                mesh.colored_vertex(pos, color);
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            painter.add(egui::Shape::mesh(mesh));
        },
        BgKind::Image | BgKind::Folder | BgKind::Daily => {
            painter.rect_filled(rect, 0.0, surface);
            let note = |text: &str| {
                painter.text(
                    rect.right_bottom() - egui::vec2(12.0, 10.0),
                    egui::Align2::RIGHT_BOTTOM,
                    text,
                    egui::FontId::proportional(12.0),
                    ui.visuals().weak_text_color(),
                );
            };
            match state(ui.ctx(), bg) {
                State::None if bg.kind == BgKind::Daily => {
                    note(t("Zdroj obrázku dne už není k dispozici – vyber jiný v nastavení pozadí"))
                },
                State::None if bg.kind == BgKind::Folder && !bg.folder.trim().is_empty() => {
                    note(t("Ve složce galerie nejsou obrázky (JPEG, PNG, WebP)"))
                },
                State::None => note(t("Vyber obrázek v nastavení pozadí")),
                State::Loading => {
                    note(t("Načítám obrázek…"));
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
                },
                State::Failed(error) => note(&tr!("Pozadí: {error}", error = error)),
                State::Ready(id, size, info) => {
                    let anchor = egui::vec2(bg.anchor[0].min(2) as f32 / 2.0, bg.anchor[1].min(2) as f32 / 2.0);
                    let ppp = ui.ctx().pixels_per_point();
                    paint_image(&painter.with_clip_rect(rect), rect, id, size, bg.fit, anchor, ppp);
                    if bg.dim > 0.0 {
                        painter.rect_filled(rect, 0.0, surface.gamma_multiply(bg.dim.clamp(0.0, 0.9)));
                    }
                    if bg.caption && bg.kind == BgKind::Daily && !(info.title.is_empty() && info.credit.is_empty()) {
                        clicked = caption(ui, rect, &info);
                    }
                },
            }
        },
    }
    clicked
}

/// Nakreslí obrázek (`size` v pixelech textury) do `rect` podle zvoleného umístění.
/// `anchor` 0–1 na každé ose (0 = vlevo/nahoře, 0,5 = střed, 1 = vpravo/dole).
fn paint_image(
    painter: &egui::Painter,
    rect: egui::Rect,
    id: egui::TextureId,
    size: egui::Vec2,
    fit: ImageFit,
    anchor: egui::Vec2,
    ppp: f32,
) {
    // Obdélník velikosti `size` umístěný v `rect` podle ukotvení (přesah na obě strany podle něj).
    let place = |size: egui::Vec2| {
        let min = rect.min + (rect.size() - size) * anchor;
        egui::Rect::from_min_size(min, size)
    };
    let full = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    let white = egui::Color32::WHITE;
    let (rw, rh) = (rect.width().max(1.0), rect.height().max(1.0));
    let (sw, sh) = (size.x.max(1.0), size.y.max(1.0));
    match fit {
        ImageFit::Fill => {
            let scale = (rw / sw).max(rh / sh);
            let (uw, uh) = (rw / (sw * scale), rh / (sh * scale));
            // Která část obrázku zůstane vidět – podle ukotvení.
            let uv = egui::Rect::from_min_size(
                egui::pos2((1.0 - uw) * anchor.x, (1.0 - uh) * anchor.y),
                egui::vec2(uw, uh),
            );
            painter.image(id, rect, uv, white);
        },
        ImageFit::Fit => {
            let scale = (rw / sw).min(rh / sh);
            let target = place(egui::vec2(sw * scale, sh * scale));
            painter.image(id, target, full, white);
        },
        ImageFit::Stretch => {
            painter.image(id, rect, full, white);
        },
        ImageFit::Center => {
            let target = place(egui::vec2(sw, sh) / ppp);
            painter.image(id, target, full, white);
        },
        ImageFit::Tile => {
            let tile = (egui::vec2(sw, sh) / ppp).max(egui::vec2(8.0, 8.0));
            let mut y = rect.top();
            while y < rect.bottom() {
                let mut x = rect.left();
                while x < rect.right() {
                    painter.image(id, egui::Rect::from_min_size(egui::pos2(x, y), tile), full, white);
                    x += tile.x;
                }
                y += tile.y;
            }
        },
    }
}

/// Popis obrázku dne (vpravo dole, po najetí myší celý text, kliknutím otevře zdroj).
fn caption(ui: &mut egui::Ui, rect: egui::Rect, info: &Info) -> Option<String> {
    let title = if info.title.is_empty() { info.credit.clone() } else { info.title.clone() };
    let short: String = if title.chars().count() > 70 {
        format!("{}…", title.chars().take(69).collect::<String>())
    } else {
        title
    };
    let font = egui::FontId::proportional(12.5);
    let galley = ui.painter().layout_no_wrap(short, font, egui::Color32::WHITE);
    let pad = egui::vec2(10.0, 6.0);
    let size = galley.size() + pad * 2.0;
    let area = egui::Rect::from_min_size(rect.right_bottom() - size - egui::vec2(12.0, 10.0), size);
    let response = ui
        .interact(area, egui::Id::new("telson_bg_caption"), egui::Sense::click())
        .on_hover_text(format!("{}\n{}", info.title, info.credit).trim().to_string());
    let alpha = if response.hovered() { 200 } else { 140 };
    ui.painter().rect_filled(area, 6.0, egui::Color32::from_black_alpha(alpha));
    ui.painter().galley(area.min + pad, galley, egui::Color32::WHITE);
    if info.link.is_empty() {
        return None;
    }
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.clicked().then(|| info.link.clone())
}
