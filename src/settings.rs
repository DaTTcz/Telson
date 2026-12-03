//! Nastavení Telsonu. Ukládá se do `~/.local/share/telson/nastaveni.json`.
//!
//! Nastavení se otevírá v tabu (`telson:settings/<stránka>`) s nabídkou stránek vlevo,
//! jako ve Vivaldi. Stránka Profily spravuje profily a skupiny – domovskou stránku
//! a vyhledávač může mít každý profil vlastní; tady je ta, která platí pro ostatní.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::i18n::{self, Lang, t};
use crate::profiles::{Profiles, View};

/// Co Telson udělá po spuštění.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Startup {
    /// Obnovit taby z minula (i s profily, jádry a pohledem).
    Restore,
    /// Otevřít startovací stránku pohledu (profil / skupina / všechny profily).
    StartPage(View),
    /// Otevřít pohled s domovskými stránkami jeho profilů.
    View(View),
}

impl Startup {
    fn view(self) -> View {
        match self {
            Startup::Restore => View::All,
            Startup::StartPage(view) | Startup::View(view) => view,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_startup")]
    pub startup: Startup,
    #[serde(default = "default_home_page")]
    pub home_page: String,
    /// Vyhledávač: šablona adresy, `%s` se nahradí hledaným textem.
    #[serde(default = "default_search")]
    pub search: String,
    /// Vzhled: které lišty jsou vidět.
    #[serde(default = "yes")]
    pub show_sidebar: bool,
    #[serde(default = "yes")]
    pub show_bookmarks_bar: bool,
    #[serde(default = "yes")]
    pub show_status_bar: bool,
    /// Hodiny vpravo ve stavovém řádku (celý prohlížeč).
    #[serde(default)]
    pub clock_format: ClockFormat,
    /// Vlastní formát hodin (značky viz `format_clock`).
    #[serde(default = "default_clock_custom")]
    pub clock_custom: String,
    /// Ukazovat vyhledávání na startovací stránce.
    #[serde(default = "yes")]
    pub start_search: bool,
    /// Vzhled zkratek na startovací stránce (stejný pro všechny pohledy).
    #[serde(default)]
    pub start_tiles: crate::startpage::TileStyle,
    /// Co ukazovat na startovací stránce: zkratky, karty, nebo obojí (krok81).
    #[serde(default)]
    pub start_content: crate::startpage::StartContent,
    /// Průhlednost podkladu karet, zkratek a vyhledávání na obrázku / barvě pozadí (0–80 %).
    #[serde(default = "default_card_transparency")]
    pub start_card_transparency: u8,
    /// Taby: uspávat neaktivní taby po `sleep_minutes` minutách (i připnuté?).
    #[serde(default = "yes")]
    pub sleep_tabs: bool,
    #[serde(default = "default_sleep_minutes")]
    pub sleep_minutes: u32,
    #[serde(default)]
    pub sleep_pinned: bool,
    /// Uspávat i taby, které přehrávají zvuk.
    #[serde(default)]
    pub sleep_playing: bool,
    /// Po obnovení relace načíst taby až při přepnutí na ně.
    #[serde(default = "yes")]
    pub lazy_restore: bool,
    /// Pamatovat zavřené taby i po restartu.
    #[serde(default = "yes")]
    pub remember_closed: bool,
    /// Náhled stránky při najetí myší na tab.
    #[serde(default = "yes")]
    pub tab_previews: bool,
    /// Úvodní obrazovka s logem při spuštění.
    #[serde(default = "yes")]
    pub splash: bool,
    /// Jazyk rozhraní (celý prohlížeč): kód jazyka (`"cs"`, `"en"`), prázdný = podle systému.
    /// Uložený kód, který už neexistuje, se bere jako „podle systému“ (`Lang::parse`).
    #[serde(default)]
    pub language: String,
    /// Při spuštění tiše zkontrolovat novou verzi na GitHubu (celý prohlížeč).
    #[serde(default = "yes")]
    pub update_check: bool,
    /// Ukládat historii navštívených stránek (po profilech).
    #[serde(default = "yes")]
    pub history_enabled: bool,
    /// Jak dlouho historii uchovávat (dny; 0 = navždy).
    #[serde(default = "default_history_days")]
    pub history_days: u32,
    /// Složka pro stahování (prázdná = systémová složka Stažené).
    #[serde(default)]
    pub download_dir: String,
    /// Kde oznamovat stahování (celý prohlížeč).
    #[serde(default)]
    pub download_notify: DownloadNotify,
    /// Oznamovat začátek stahování.
    #[serde(default = "yes")]
    pub download_notify_start: bool,
    /// Oznamovat dokončení (i chybu a zrušení).
    #[serde(default = "yes")]
    pub download_notify_done: bool,
    /// Navíc systémové oznámení, když Telson není aktivní okno (u bubliny a rohu).
    #[serde(default)]
    pub download_notify_system_unfocused: bool,
    /// Hesla (krok89, celý prohlížeč): nabízet uložení po přihlášení.
    #[serde(default = "yes")]
    pub passwords_offer_save: bool,
    /// Nabízet uložené účty po kliknutí do pole.
    #[serde(default = "yes")]
    pub passwords_offer_fill: bool,
    /// Zamknout trezor po tolika minutách nečinnosti (0 = jen při zavření Telsonu).
    #[serde(default = "default_password_lock")]
    pub passwords_lock_minutes: u32,
    /// Smazat zkopírované heslo ze schránky po tolika sekundách (0 = nemazat).
    #[serde(default = "default_password_clipboard")]
    pub passwords_clipboard_seconds: u32,
    /// Upozornit na přihlašování na stránce bez HTTPS.
    #[serde(default = "yes")]
    pub passwords_warn_http: bool,
    /// Výchozí nastavení generátoru hesel.
    #[serde(default)]
    pub password_generator: crate::passwords::GeneratorOptions,
    /// Boční lišta: panely (v pořadí), strana, ozubené kolo.
    #[serde(default)]
    pub sidebar: SidebarLayout,
    /// Výchozí přiblížení stránek (1.0 = 100 %).
    #[serde(default = "one_zoom")]
    pub default_zoom: f32,
    /// Rozložení nástrojové lišty (oblast 2).
    #[serde(default)]
    pub toolbar: ToolbarLayout,
    /// Měřit přibližnou paměť stránek v Servu (popisek tabu).
    #[serde(default = "yes")]
    pub servo_page_memory: bool,
    /// Tab otevřený ze stránky ve stohu přidat do stejného stohu.
    #[serde(default = "yes")]
    pub stack_new_tabs: bool,
    /// Motiv (krok79): režim a motiv pro světlý a tmavý vzhled. Platí pro celý prohlížeč.
    #[serde(default)]
    pub theme_mode: crate::theme::ThemeMode,
    #[serde(default = "default_theme_light")]
    pub theme_light: String,
    #[serde(default = "default_theme_dark")]
    pub theme_dark: String,
    /// Vlastní motivy uživatele.
    #[serde(default)]
    pub custom_themes: Vec<crate::theme::Theme>,
    /// Barva zvýraznění podle profilu aktivního tabu.
    #[serde(default)]
    pub accent_from_profile: bool,
    /// Vlastní vyhledávače (Wikipedie, Printables…) – celý prohlížeč.
    #[serde(default)]
    pub custom_engines: Vec<CustomEngine>,
}

fn default_theme_light() -> String {
    crate::theme::DEFAULT_LIGHT.to_string()
}

fn default_theme_dark() -> String {
    crate::theme::DEFAULT_DARK.to_string()
}

fn one_zoom() -> f32 {
    1.0
}

/// Stupně přiblížení stránky (jako v jiných prohlížečích).
pub const ZOOM_STEPS: [f32; 17] = [
    0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0,
];

/// Přiblížení o 1 % nahoru / dolů (25–500 %).
pub fn zoom_step(zoom: f32, up: bool) -> f32 {
    let percent = (zoom * 100.0).round() as i32 + if up { 1 } else { -1 };
    (percent.clamp(25, 500) as f32) / 100.0
}

fn default_sleep_minutes() -> u32 {
    30
}

fn default_history_days() -> u32 {
    90
}

/// Výchozí průhlednost karet na pozadí (dřív pevných 86 % neprůhlednosti).
fn default_card_transparency() -> u8 {
    14
}

fn default_password_lock() -> u32 {
    15
}

fn default_password_clipboard() -> u32 {
    30
}

fn default_clock_custom() -> String {
    "D d. m. Y HH:MM".to_string()
}

/// Formát hodin ve stavovém řádku.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClockFormat {
    #[default]
    Time,
    TimeSeconds,
    DateTime,
    Custom,
    Hidden,
}

impl ClockFormat {
    pub const ALL: [ClockFormat; 5] =
        [ClockFormat::Time, ClockFormat::TimeSeconds, ClockFormat::DateTime, ClockFormat::Custom, ClockFormat::Hidden];

    fn name(self) -> &'static str {
        match self {
            ClockFormat::Time => t("Čas"),
            ClockFormat::TimeSeconds => t("Čas se sekundami"),
            ClockFormat::DateTime => t("Datum a čas"),
            ClockFormat::Custom => t("Vlastní"),
            ClockFormat::Hidden => t("Nezobrazovat"),
        }
    }

    fn pattern(self, custom: &str) -> &str {
        match self {
            ClockFormat::Time => "HH:MM",
            ClockFormat::TimeSeconds => "HH:MM:SS",
            ClockFormat::DateTime => "d. m. Y HH:MM",
            ClockFormat::Custom => custom,
            ClockFormat::Hidden => "",
        }
    }
}

/// Text hodin pro stavový řádek (prázdný = nezobrazovat).
pub fn clock_text(settings: &Settings) -> String {
    format_clock(settings.clock_format.pattern(&settings.clock_custom), chrono::Local::now())
}

/// Vlastní formát data a času. Značky (velikost písmen rozhoduje):
/// `HH` hodiny 00–23, `H` hodiny bez nuly, `MM` minuty, `SS` sekundy,
/// `dd` den 01–31, `d` den, `mm` měsíc 01–12, `m` měsíc, `Y` rok, `y` rok dvoumístně,
/// `DD` den v týdnu („sobota“), `D` zkratka dne („so“), `N` měsíc slovem („listopadu“),
/// `W` číslo týdne. Ostatní znaky se opisují, `\` před znakem ho opíše vždy.
pub fn format_clock(pattern: &str, now: chrono::DateTime<chrono::Local>) -> String {
    use chrono::{Datelike, Timelike};
    let days = [t("pondělí"), t("úterý"), t("středa"), t("čtvrtek"), t("pátek"), t("sobota"), t("neděle")];
    let days_short = [t("po"), t("út"), t("st"), t("čt"), t("pá"), t("so"), t("ne")];
    // Měsíc ve 2. pádě („29. listopadu“).
    let months_of = [
        t("ledna"),
        t("února"),
        t("března"),
        t("dubna"),
        t("května"),
        t("června"),
        t("července"),
        t("srpna"),
        t("září"),
        t("října"),
        t("listopadu"),
        t("prosince"),
    ];
    let weekday = now.weekday().num_days_from_monday() as usize;
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let double = chars.get(i + 1) == Some(&c);
        let (text, used) = match c {
            '\\' => (chars.get(i + 1).map(|n| n.to_string()).unwrap_or_default(), 2),
            'H' if double => (format!("{:02}", now.hour()), 2),
            'H' => (now.hour().to_string(), 1),
            'M' if double => (format!("{:02}", now.minute()), 2),
            'S' if double => (format!("{:02}", now.second()), 2),
            'd' if double => (format!("{:02}", now.day()), 2),
            'd' => (now.day().to_string(), 1),
            'm' if double => (format!("{:02}", now.month()), 2),
            'm' => (now.month().to_string(), 1),
            'Y' => (now.year().to_string(), 1),
            'y' => (format!("{:02}", now.year() % 100), 1),
            'D' if double => (days[weekday].to_string(), 2),
            'D' => (days_short[weekday].to_string(), 1),
            'N' => (months_of[now.month0() as usize].to_string(), 1),
            'W' => (now.iso_week().week().to_string(), 1),
            other => (other.to_string(), 1),
        };
        out.push_str(&text);
        i += used;
    }
    out
}

fn yes() -> bool {
    true
}

/// Varování s kreslenou ikonou (barva varování z motivu).
fn warning(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let color = ui.visuals().warn_fg_color;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
        crate::chrome::paint_small_icon(ui.painter(), rect, crate::chrome::SmallIcon::Warning, color);
        ui.colored_label(color, text);
    });
}

/// Kde se ukazují oznámení o stahování.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadNotify {
    /// Bublina pod tlačítkem stahování (bez tlačítka v liště vpravo dole).
    #[default]
    Bubble,
    /// Vpravo dole v okně.
    Corner,
    /// Systémové oznámení plochy.
    System,
    /// Neoznamovat.
    Off,
}

impl DownloadNotify {
    pub const ALL: [DownloadNotify; 4] =
        [DownloadNotify::Bubble, DownloadNotify::Corner, DownloadNotify::System, DownloadNotify::Off];

    pub fn label(self) -> &'static str {
        match self {
            DownloadNotify::Bubble => t("Bublina pod tlačítkem stahování"),
            DownloadNotify::Corner => t("Vpravo dole v okně"),
            DownloadNotify::System => t("Systémové oznámení"),
            DownloadNotify::Off => t("Neoznamovat"),
        }
    }
}

/// Přednastavené vyhledávače: (název, šablona adresy s `%s`).
pub const SEARCH_ENGINES: &[(&str, &str)] = &[
    ("DuckDuckGo", "https://duckduckgo.com/?q=%s"),
    ("Google", "https://www.google.com/search?q=%s"),
    ("Seznam", "https://search.seznam.cz/?q=%s"),
    ("Bing", "https://www.bing.com/search?q=%s"),
    ("Brave Search", "https://search.brave.com/search?q=%s"),
    ("Ecosia", "https://www.ecosia.org/search?q=%s"),
    ("Startpage", "https://www.startpage.com/do/search?q=%s"),
];

/// Vlastní vyhledávač uživatele (Nastavení › Vyhledávání) – platí pro celý prohlížeč.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomEngine {
    pub name: String,
    /// Adresa hledání, místo hledaného textu `%s`.
    pub template: String,
}

/// Vlastní vyhledávače z nastavení (kvůli `search_name` a nabídkám, které nastavení nemají po ruce).
static CUSTOM_ENGINES: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// Zveřejní vlastní vyhledávače z nastavení (po načtení a po každé změně).
pub fn publish_custom_engines(custom: &[CustomEngine]) {
    if let Ok(mut list) = CUSTOM_ENGINES.lock() {
        *list = custom
            .iter()
            .filter(|e| !e.name.trim().is_empty() && e.template.contains("%s"))
            .map(|e| (e.name.trim().to_string(), e.template.trim().to_string()))
            .collect();
    }
}

/// Všechny vyhledávače: přednastavené a pak vlastní – (název, šablona).
pub fn engines() -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> =
        SEARCH_ENGINES.iter().map(|(n, t)| (n.to_string(), t.to_string())).collect();
    if let Ok(custom) = CUSTOM_ENGINES.lock() {
        all.extend(custom.iter().cloned());
    }
    all
}

fn default_search() -> String {
    SEARCH_ENGINES[0].1.to_string()
}

/// Název vyhledávače podle šablony.
pub fn search_name(template: &str) -> String {
    engines()
        .into_iter()
        .find(|(_, t)| t == template)
        .map(|(name, _)| name)
        .unwrap_or_else(|| t("vlastní vyhledávač").to_string())
}

/// Adresa hledání: šablona s `%s` nahrazeným zakódovaným textem.
pub fn search_url(template: &str, query: &str) -> Option<url::Url> {
    let encoded: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
    let template = if template.contains("%s") { template } else { SEARCH_ENGINES[0].1 };
    url::Url::parse(&template.replace("%s", &encoded)).ok()
}

/// Výběr vyhledávače. `allow_inherit` = nabídnout „podle nastavení“ (prázdná hodnota –
/// pro profily). U vlastního vyhledávače se ukáže pole na šablonu adresy.
pub fn search_combo(ui: &mut egui::Ui, id_salt: impl std::hash::Hash, value: &mut String, allow_inherit: bool) -> bool {
    let mut changed = false;
    let engines = engines();
    let preset = engines.iter().any(|(_, t)| t == value.as_str());
    let selected = if value.is_empty() {
        t("podle nastavení").to_string()
    } else if preset {
        search_name(value)
    } else {
        t("Vlastní…").to_string()
    };
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(selected)
            .show_ui(ui, |ui| {
                if allow_inherit && ui.selectable_label(value.is_empty(), t("podle nastavení")).clicked() {
                    value.clear();
                    changed = true;
                }
                for (name, template) in &engines {
                    if ui.selectable_label(value == template, name).clicked() {
                        *value = template.clone();
                        changed = true;
                    }
                }
                if ui
                    .selectable_label(!value.is_empty() && !preset, t("Vlastní…"))
                    .on_hover_text(t("Adresa hledání, místo hledaného textu napiš %s"))
                    .clicked()
                {
                    *value = "https://example.com/search?q=%s".to_string();
                    changed = true;
                }
            });
        let preset = engines.iter().any(|(_, t)| t == value.as_str());
        if !value.is_empty() && !preset {
            changed |= ui
                .add(egui::TextEdit::singleline(value).desired_width(240.0))
                .on_hover_text(t("Adresa hledání – místo hledaného textu %s"))
                .changed();
        }
    });
    changed
}

fn default_startup() -> Startup {
    Startup::Restore
}

fn default_home_page() -> String {
    crate::startpage::START_PAGE_URL.to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            startup: default_startup(),
            home_page: default_home_page(),
            search: default_search(),
            show_sidebar: true,
            show_bookmarks_bar: true,
            show_status_bar: true,
            clock_format: ClockFormat::default(),
            clock_custom: default_clock_custom(),
            start_search: true,
            start_tiles: Default::default(),
            start_content: Default::default(),
            start_card_transparency: default_card_transparency(),
            sleep_tabs: true,
            sleep_minutes: default_sleep_minutes(),
            sleep_pinned: false,
            sleep_playing: false,
            lazy_restore: true,
            remember_closed: true,
            tab_previews: true,
            splash: true,
            language: String::new(),
            update_check: true,
            history_enabled: true,
            history_days: default_history_days(),
            stack_new_tabs: true,
            servo_page_memory: true,
            toolbar: ToolbarLayout::default(),
            default_zoom: 1.0,
            sidebar: SidebarLayout::default(),
            download_dir: String::new(),
            download_notify: DownloadNotify::default(),
            download_notify_start: true,
            download_notify_done: true,
            download_notify_system_unfocused: false,
            passwords_offer_save: true,
            passwords_offer_fill: true,
            passwords_lock_minutes: default_password_lock(),
            passwords_clipboard_seconds: default_password_clipboard(),
            passwords_warn_http: true,
            password_generator: Default::default(),
            theme_mode: Default::default(),
            theme_light: default_theme_light(),
            theme_dark: default_theme_dark(),
            custom_themes: Vec::new(),
            accent_from_profile: false,
            custom_engines: Vec::new(),
        }
    }
}

fn store_path() -> PathBuf {
    crate::profiles::data_dir().join("nastaveni.json")
}

impl Settings {
    pub fn load() -> Self {
        let mut settings: Self = std::fs::read(store_path())
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        settings.sidebar.add_new_panels();
        publish_custom_engines(&settings.custom_engines);
        i18n::set_lang(Lang::parse(&settings.language));
        settings
    }

    pub fn save(&self) {
        let path = store_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match serde_json::to_vec_pretty(self) {
            Ok(data) => {
                if let Err(error) = std::fs::write(&path, data) {
                    eprintln!("Telson: nastavení se nepodařilo uložit: {error}");
                }
            },
            Err(error) => eprintln!("Telson: nastavení nejde uložit: {error}"),
        }
    }
}

/// Výběr pohledu: všechny profily, trvalé profily, skupiny.
fn view_combo(ui: &mut egui::Ui, value: &mut View, profiles: &Profiles) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt("startup_view")
        .selected_text(profiles.view_name(*value))
        .show_ui(ui, |ui| {
            changed |= ui
                .selectable_value(value, View::All, t("Všechny profily"))
                .changed();
            ui.separator();
            for profile in profiles.all().iter().filter(|p| !p.temporary) {
                let text = egui::RichText::new(&profile.name).color(profile.color32());
                ui.horizontal(|ui| {
                    crate::profile_dot(ui, profile.color32());
                    changed |= ui
                        .selectable_value(value, View::Profile(profile.id), text)
                        .changed();
                });
            }
            if !profiles.groups().is_empty() {
                ui.separator();
                for group in profiles.groups() {
                    let text = egui::RichText::new(format!("{} (skupina)", group.name)).color(group.color32());
                    ui.horizontal(|ui| {
                        crate::profile_dot(ui, group.color32());
                        changed |= ui
                            .selectable_value(value, View::Group(group.id), text)
                            .changed();
                    });
                }
            }
        });
    changed
}

// ---- Nástrojová lišta ----------------------------------------------------------------------

/// Ikona nástrojové lišty (oblast 2). Položky mimo `left` a `right` jsou skryté.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolbarItem {
    Sidebar,
    Home,
    Reload,
    Rewind,
    Back,
    Forward,
    FastForward,
    Download,
    Flask,
    User,
}

impl ToolbarItem {
    pub const ALL: [ToolbarItem; 10] = [
        ToolbarItem::Sidebar,
        ToolbarItem::Home,
        ToolbarItem::Reload,
        ToolbarItem::Rewind,
        ToolbarItem::Back,
        ToolbarItem::Forward,
        ToolbarItem::FastForward,
        ToolbarItem::Download,
        ToolbarItem::Flask,
        ToolbarItem::User,
    ];

    pub fn name(self) -> &'static str {
        match self {
            ToolbarItem::Sidebar => t("Boční lišta"),
            ToolbarItem::Home => t("Domů"),
            ToolbarItem::Reload => t("Znovu načíst / Zastavit"),
            ToolbarItem::Rewind => t("Na začátek historie"),
            ToolbarItem::Back => t("Zpět"),
            ToolbarItem::Forward => t("Vpřed"),
            ToolbarItem::FastForward => t("Na konec historie"),
            ToolbarItem::Download => t("Stahování"),
            ToolbarItem::Flask => t("Baňka (experimentální funkce Serva)"),
            ToolbarItem::User => t("Účet a synchronizace"),
        }
    }
}

/// Které ikony jsou vlevo a vpravo od adresního pole (v tomto pořadí) a co je
/// v adresním poli.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolbarLayout {
    pub left: Vec<ToolbarItem>,
    pub right: Vec<ToolbarItem>,
    pub profile_badge: bool,
    pub security: bool,
    pub star: bool,
    pub engine_switch: bool,
}

impl Default for ToolbarLayout {
    fn default() -> Self {
        Self {
            left: vec![
                ToolbarItem::Sidebar,
                ToolbarItem::Home,
                ToolbarItem::Reload,
                ToolbarItem::Rewind,
                ToolbarItem::Back,
                ToolbarItem::Forward,
                ToolbarItem::FastForward,
            ],
            right: vec![ToolbarItem::Download, ToolbarItem::Flask, ToolbarItem::User],
            profile_badge: true,
            security: true,
            star: true,
            engine_switch: true,
        }
    }
}

/// Co udělat s položkou v seznamu (provede se po vykreslení seznamu).
enum ListEdit {
    Up(usize),
    Down(usize),
    ToOther(usize),
    Hide(usize),
}

/// Seznam ikon jedné strany lišty s tlačítky na přesun.
fn toolbar_list(
    ui: &mut egui::Ui,
    id: &str,
    items: &[ToolbarItem],
    other_side: crate::chrome::SmallIcon,
) -> Option<ListEdit> {
    use crate::chrome::{SmallIcon, small_icon_button_sized};
    let size = egui::vec2(22.0, 18.0);
    let mut edit = None;
    egui::Grid::new(id).num_columns(5).spacing(egui::vec2(4.0, 4.0)).show(ui, |ui| {
        for (i, item) in items.iter().enumerate() {
            ui.label(item.name());
            if small_icon_button_sized(ui, SmallIcon::ArrowUp, size, false, i > 0).on_hover_text(t("Dřív")).clicked() {
                edit = Some(ListEdit::Up(i));
            }
            if small_icon_button_sized(ui, SmallIcon::ArrowDown, size, false, i + 1 < items.len())
                .on_hover_text(t("Později"))
                .clicked()
            {
                edit = Some(ListEdit::Down(i));
            }
            if small_icon_button_sized(ui, other_side, size, false, true)
                .on_hover_text(t("Na druhou stranu adresy"))
                .clicked()
            {
                edit = Some(ListEdit::ToOther(i));
            }
            if small_icon_button_sized(ui, SmallIcon::Close, size, false, true).on_hover_text(t("Skrýt")).clicked() {
                edit = Some(ListEdit::Hide(i));
            }
            ui.end_row();
        }
    });
    if items.is_empty() {
        ui.weak(t("(prázdné)"));
    }
    edit
}

fn apply_list_edit(list: &mut Vec<ToolbarItem>, other: &mut Vec<ToolbarItem>, edit: ListEdit) {
    match edit {
        ListEdit::Up(i) if i > 0 => list.swap(i, i - 1),
        ListEdit::Down(i) if i + 1 < list.len() => list.swap(i, i + 1),
        ListEdit::ToOther(i) if i < list.len() => {
            let item = list.remove(i);
            other.push(item);
        },
        ListEdit::Hide(i) if i < list.len() => {
            list.remove(i);
        },
        _ => {},
    }
}

fn toolbar_page(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let mut changed = false;
    let layout = &mut settings.toolbar;
    section(ui, t("Nástrojová lišta"));
    ui.label(t("Které ikony jsou vlevo a vpravo od adresního pole a v jakém pořadí (zleva doprava)."));
    ui.add_space(6.0);
    ui.horizontal_top(|ui| {
        column(ui, t("Vlevo od adresy"), 330.0, |ui| {
            if let Some(edit) = toolbar_list(ui, "toolbar_left", &layout.left, crate::chrome::SmallIcon::ArrowRight) {
                apply_list_edit(&mut layout.left, &mut layout.right, edit);
                changed = true;
            }
        });
        column(ui, t("Vpravo od adresy"), 330.0, |ui| {
            if let Some(edit) = toolbar_list(ui, "toolbar_right", &layout.right, crate::chrome::SmallIcon::ArrowLeft) {
                apply_list_edit(&mut layout.right, &mut layout.left, edit);
                changed = true;
            }
        });
        column(ui, t("Skryté"), 300.0, |ui| {
            let hidden: Vec<ToolbarItem> = ToolbarItem::ALL
                .into_iter()
                .filter(|item| !layout.left.contains(item) && !layout.right.contains(item))
                .collect();
            if hidden.is_empty() {
                ui.weak(t("Všechny ikony jsou v liště."));
            }
            for item in hidden {
                ui.horizontal(|ui| {
                    let size = egui::vec2(22.0, 18.0);
                    let left = crate::chrome::SmallIcon::ArrowLeft;
                    if crate::chrome::small_icon_button_sized(ui, left, size, false, true)
                        .on_hover_text(t("Přidat vlevo od adresy"))
                        .clicked()
                    {
                        layout.left.push(item);
                        changed = true;
                    }
                    let right = crate::chrome::SmallIcon::ArrowRight;
                    if crate::chrome::small_icon_button_sized(ui, right, size, false, true)
                        .on_hover_text(t("Přidat vpravo od adresy"))
                        .clicked()
                    {
                        layout.right.push(item);
                        changed = true;
                    }
                    ui.label(item.name());
                });
            }
        });
    });
    section(ui, t("Adresní pole"));
    ui.horizontal_top(|ui| {
        column(ui, t("Zobrazit v adresním poli"), 330.0, |ui| {
            changed |= ui.checkbox(&mut layout.profile_badge, t("Štítek profilu tabu")).changed();
            changed |= ui.checkbox(&mut layout.security, t("Zámek (zabezpečení stránky)")).changed();
            changed |= ui.checkbox(&mut layout.star, t("Hvězdička (záložka)")).changed();
            changed |= ui.checkbox(&mut layout.engine_switch, t("Přepnutí jádra (Servo / Blink)")).changed();
        });
    });
    ui.add_space(12.0);
    if ui.button(t("Obnovit výchozí rozložení lišty")).clicked() {
        *layout = ToolbarLayout::default();
        changed = true;
    }
    changed
}

impl Settings {
    /// Složka, do které se stahuje.
    pub fn download_directory(&self) -> PathBuf {
        let dir = self.download_dir.trim();
        if dir.is_empty() {
            crate::downloads::default_directory()
        } else if let Some(rest) = dir.strip_prefix("~/") {
            std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(rest)
        } else {
            PathBuf::from(dir)
        }
    }
}

fn history_page(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    profiles: &Profiles,
    history: &mut crate::history::History,
) -> bool {
    let keep: [(u32, &str); 5] =
        [(7, t("7 dní")), (30, t("30 dní")), (90, t("90 dní")), (365, t("1 rok")), (0, t("Navždy"))];
    let mut changed = false;
    section(ui, t("Historie"));
    ui.horizontal_top(|ui| {
        column(ui, t("Ukládání"), 360.0, |ui| {
            changed |= ui
                .checkbox(&mut settings.history_enabled, t("Ukládat historii navštívených stránek"))
                .changed();
            ui.add_space(4.0);
            ui.add_enabled_ui(settings.history_enabled, |ui| {
                ui.horizontal(|ui| {
                    ui.label(t("Uchovávat"));
                    let current = keep
                        .iter()
                        .find(|(days, _)| *days == settings.history_days)
                        .map(|(_, name)| *name)
                        .unwrap_or(t("90 dní"));
                    egui::ComboBox::from_id_salt("history_days")
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            for (days, name) in keep {
                                changed |= ui.selectable_value(&mut settings.history_days, days, name).changed();
                            }
                        });
                });
            });
        });
        column(ui, t("Jak to funguje"), 360.0, |ui| {
            ui.weak(
                t("Historie je zvlášť pro každý profil. Dočasné profily ji mají jen do zavření \
                 Telsonu. Z historie a záložek profilu napovídá adresní řádek; projít ji jde \
                 v panelu Historie v boční liště."),
            );
        });
    });
    section(ui, t("Historie profilů"));
    egui::Grid::new("history_profiles")
        .num_columns(3)
        .spacing(egui::vec2(24.0, 6.0))
        .show(ui, |ui| {
            for profile in profiles.all() {
                ui.label(&profile.name);
                let count = history.count(profile.id);
                ui.weak(i18n::tn(count as u64, ["{n} záznam", "{n} záznamy", "{n} záznamů"]));
                if ui.add_enabled(count > 0, egui::Button::new(t("Vymazat")).small()).clicked() {
                    history.clear(profile.id, i64::MIN);
                }
                ui.end_row();
            }
        });
    changed
}

thread_local! {
    /// Otevřené okno výběru složky pro stahování.
    static DOWNLOAD_PICKER: std::cell::RefCell<Option<crate::filepicker::FilePicker>> =
        const { std::cell::RefCell::new(None) };
}

fn downloads_page(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let mut changed = false;
    section(ui, t("Stahování"));
    ui.horizontal_top(|ui| {
        column(ui, t("Složka pro stahování"), 420.0, |ui| {
            let default = crate::downloads::default_directory();
            changed |= ui
                .add(
                    egui::TextEdit::singleline(&mut settings.download_dir)
                        .hint_text(default.display().to_string())
                        .desired_width(400.0),
                )
                .changed();
            ui.weak(t("Prázdné = systémová složka pro stahování."));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button(t("Vybrat…")).clicked() {
                    let picker = crate::filepicker::FilePicker::new(
                        crate::filepicker::PickerMode::Folder,
                        t("Složka pro stahování"),
                        Some(settings.download_directory()),
                        Vec::new(),
                        "",
                    );
                    DOWNLOAD_PICKER.with_borrow_mut(|p| *p = Some(picker));
                }
                if ui.button(t("Otevřít složku")).clicked() {
                    let dir = settings.download_directory();
                    let _ = std::fs::create_dir_all(&dir);
                    crate::downloads::open_path(&dir);
                }
            });
            // Okno výběru složky (dokud ho uživatel nezavře).
            let result = DOWNLOAD_PICKER.with_borrow_mut(|picker| {
                let result = picker.as_mut().map(|p| p.show(ui.ctx()))?;
                if !matches!(result, crate::filepicker::PickerResult::Pending) {
                    *picker = None;
                }
                Some(result)
            });
            if let Some(crate::filepicker::PickerResult::Done(paths)) = result {
                if let Some(dir) = paths.into_iter().next() {
                    settings.download_dir = dir.to_string_lossy().into_owned();
                    changed = true;
                }
            }
        });
        column(ui, t("Jak to funguje"), 340.0, |ui| {
            ui.weak(
                t("Soubory se ukládají rovnou do složky (stejný název dostane „ (1)“). Průběh \
                 ukazuje tlačítko stahování v nástrojové liště a panel Stahování v boční liště."),
            );
        });
    });
    ui.add_space(12.0);
    ui.horizontal_top(|ui| {
        column(ui, t("Oznámení"), 420.0, |ui| {
            for mode in DownloadNotify::ALL {
                changed |= ui.radio_value(&mut settings.download_notify, mode, mode.label()).changed();
            }
            ui.add_space(6.0);
            ui.add_enabled_ui(settings.download_notify != DownloadNotify::Off, |ui| {
                changed |= ui.checkbox(&mut settings.download_notify_start, t("Oznámit začátek stahování")).changed();
                changed |= ui
                    .checkbox(&mut settings.download_notify_done, t("Oznámit dokončení, chybu a zrušení"))
                    .changed();
                let in_window = matches!(settings.download_notify, DownloadNotify::Bubble | DownloadNotify::Corner);
                ui.add_enabled_ui(in_window, |ui| {
                    changed |= ui
                        .checkbox(
                            &mut settings.download_notify_system_unfocused,
                            t("Navíc systémové oznámení, když Telson není aktivní okno"),
                        )
                        .changed();
                });
            });
        });
        column(ui, t("Ikona stahování"), 340.0, |ui| {
            ui.weak(
                t("Během stahování ukazuje tlačítko v liště kroužek s průběhem a počet souborů. \
                 Po dokončení zůstane na ikoně zelená fajfka, dokud neotevřeš panel Stahování."),
            );
        });
    });
    changed
}

// ---- Boční lišta ---------------------------------------------------------------------------

use crate::chrome::SidebarPanel;

/// Které panely jsou v boční liště (v tomto pořadí), na které straně a jestli je dole
/// ozubené kolo nastavení.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarLayout {
    pub panels: Vec<SidebarPanel>,
    pub right_side: bool,
    pub settings_button: bool,
    /// Panely, které už uživatel zná (byly v Telsonu při posledním uložení). Panel
    /// přidaný v nové verzi Telsonu se tak objeví v liště, i když má uložené vlastní pořadí;
    /// panel, který uživatel skryl, zůstane skrytý. Chybí-li v souboru, je prázdné (ne
    /// z `Default` – tam už jsou všechny panely a nový by se nepřidal).
    #[serde(default)]
    pub known: Vec<SidebarPanel>,
}

impl SidebarLayout {
    /// Přidá na konec lišty panely, které v uloženém nastavení ještě nebyly.
    fn add_new_panels(&mut self) {
        // Starší nastavení bez `known` znalo panely, které jsou v liště nebo existovaly do kroku88.
        if self.known.is_empty() {
            self.known = vec![
                SidebarPanel::Bookmarks,
                SidebarPanel::Downloads,
                SidebarPanel::History,
                SidebarPanel::Notes,
            ];
        }
        for panel in SidebarPanel::ALL {
            if !self.known.contains(&panel) {
                self.known.push(panel);
                if !self.panels.contains(&panel) {
                    self.panels.push(panel);
                }
            }
        }
    }
}

impl Default for SidebarLayout {
    fn default() -> Self {
        Self {
            panels: SidebarPanel::ALL.to_vec(),
            right_side: false,
            settings_button: true,
            known: SidebarPanel::ALL.to_vec(),
        }
    }
}

fn sidebar_page(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let mut changed = false;
    section(ui, t("Boční lišta"));
    ui.horizontal_top(|ui| {
        column(ui, t("Zobrazení"), 300.0, |ui| {
            changed |= ui.checkbox(&mut settings.show_sidebar, t("Zobrazit boční lištu")).changed();
            ui.add_space(4.0);
            ui.label(t("Strana okna:"));
            changed |= ui.radio_value(&mut settings.sidebar.right_side, false, t("Vlevo")).changed();
            changed |= ui.radio_value(&mut settings.sidebar.right_side, true, t("Vpravo")).changed();
            ui.add_space(4.0);
            changed |= ui
                .checkbox(&mut settings.sidebar.settings_button, t("Ozubené kolo nastavení dole"))
                .changed();
        });
        column(ui, t("Panely (shora dolů)"), 330.0, |ui| {
            let panels = &mut settings.sidebar.panels;
            let mut edit: Option<(usize, i32)> = None;
            egui::Grid::new("sidebar_panels").num_columns(4).spacing(egui::vec2(4.0, 4.0)).show(ui, |ui| {
                for (i, panel) in panels.iter().enumerate() {
                    ui.label(panel.name());
                    use crate::chrome::{SmallIcon, small_icon_button_sized};
                    let size = egui::vec2(22.0, 18.0);
                    if small_icon_button_sized(ui, SmallIcon::ArrowUp, size, false, i > 0).clicked() {
                        edit = Some((i, -1));
                    }
                    if small_icon_button_sized(ui, SmallIcon::ArrowDown, size, false, i + 1 < panels.len()).clicked() {
                        edit = Some((i, 1));
                    }
                    if small_icon_button_sized(ui, SmallIcon::Close, size, false, true).on_hover_text(t("Skrýt")).clicked() {
                        edit = Some((i, 0));
                    }
                    ui.end_row();
                }
            });
            if let Some((i, d)) = edit {
                match d {
                    -1 => panels.swap(i, i - 1),
                    1 => panels.swap(i, i + 1),
                    _ => {
                        panels.remove(i);
                    },
                }
                changed = true;
            }
            let hidden: Vec<SidebarPanel> = SidebarPanel::ALL.into_iter().filter(|p| !panels.contains(p)).collect();
            if !hidden.is_empty() {
                ui.add_space(8.0);
                ui.weak(t("Skryté:"));
                for panel in hidden {
                    ui.horizontal(|ui| {
                        if ui.small_button("+").on_hover_text(t("Přidat do boční lišty")).clicked() {
                            panels.push(panel);
                            changed = true;
                        }
                        ui.label(panel.name());
                    });
                }
            }
        });
    });
    ui.add_space(12.0);
    if ui.button(t("Obnovit výchozí boční lištu")).clicked() {
        settings.sidebar = SidebarLayout::default();
        changed = true;
    }
    changed
}

// ---- Stránka nastavení v tabu --------------------------------------------------------------

/// Adresa nastavení (stránka se připojí za lomítko).
pub const SETTINGS_URL: &str = "telson:settings";

/// Stránky nastavení (nabídka vlevo).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPage {
    General,
    Search,
    Appearance,
    Toolbar,
    Sidebar,
    Tabs,
    Downloads,
    StartPage,
    Bookmarks,
    History,
    Passwords,
    Profiles,
}

impl SettingsPage {
    const ALL: [SettingsPage; 12] = [
        SettingsPage::General,
        SettingsPage::Search,
        SettingsPage::Appearance,
        SettingsPage::Toolbar,
        SettingsPage::Sidebar,
        SettingsPage::Tabs,
        SettingsPage::Downloads,
        SettingsPage::StartPage,
        SettingsPage::Bookmarks,
        SettingsPage::History,
        SettingsPage::Passwords,
        SettingsPage::Profiles,
    ];

    pub fn name(self) -> &'static str {
        match self {
            SettingsPage::General => t("Všeobecné"),
            SettingsPage::Search => t("Vyhledávání"),
            SettingsPage::Appearance => t("Vzhled"),
            SettingsPage::Tabs => t("Taby"),
            SettingsPage::Toolbar => t("Nástrojová lišta"),
            SettingsPage::Sidebar => t("Boční lišta"),
            SettingsPage::Downloads => t("Stahování"),
            SettingsPage::StartPage => t("Startovací stránka"),
            SettingsPage::Bookmarks => t("Záložky"),
            SettingsPage::History => t("Historie"),
            SettingsPage::Passwords => t("Hesla"),
            SettingsPage::Profiles => t("Profily a skupiny"),
        }
    }

    fn slug(self) -> &'static str {
        match self {
            SettingsPage::General => "vseobecne",
            SettingsPage::Search => "vyhledavani",
            SettingsPage::Appearance => "vzhled",
            SettingsPage::Tabs => "taby",
            SettingsPage::Toolbar => "nastrojova-lista",
            SettingsPage::Sidebar => "bocni-lista",
            SettingsPage::Downloads => "stahovani",
            SettingsPage::StartPage => "startovaci-stranka",
            SettingsPage::Bookmarks => "zalozky",
            SettingsPage::History => "historie",
            SettingsPage::Passwords => "hesla",
            SettingsPage::Profiles => "profily",
        }
    }

    fn icon(self) -> (crate::chrome::ToolIcon, egui::Color32) {
        use crate::chrome::ToolIcon;
        match self {
            SettingsPage::General => (ToolIcon::Gear, egui::Color32::from_rgb(0x9a, 0xa4, 0xb5)),
            SettingsPage::Search => (ToolIcon::Search, egui::Color32::from_rgb(0x4c, 0xaf, 0x50)),
            SettingsPage::Appearance => (ToolIcon::Palette, egui::Color32::from_rgb(0xef, 0x6c, 0x3a)),
            SettingsPage::Tabs => (ToolIcon::Tabs, egui::Color32::from_rgb(0x26, 0xa6, 0x9a)),
            SettingsPage::Toolbar => (ToolIcon::Wrench, egui::Color32::from_rgb(0x8e, 0x7c, 0xc3)),
            SettingsPage::Sidebar => (ToolIcon::Sidebar, egui::Color32::from_rgb(0x3d, 0xb8, 0x8b)),
            SettingsPage::Downloads => (ToolIcon::Download, egui::Color32::from_rgb(0x4a, 0x9e, 0xe8)),
            SettingsPage::StartPage => (ToolIcon::Home, egui::Color32::from_rgb(0xf0, 0x9a, 0x2a)),
            SettingsPage::Bookmarks => (ToolIcon::Bookmark, egui::Color32::from_rgb(0xe5, 0xb8, 0x3a)),
            SettingsPage::History => (ToolIcon::History, egui::Color32::from_rgb(0x7e, 0xa6, 0xe0)),
            SettingsPage::Passwords => (ToolIcon::Key, egui::Color32::from_rgb(0xd4, 0xa0, 0x3c)),
            SettingsPage::Profiles => (ToolIcon::User, egui::Color32::from_rgb(0x4a, 0x9e, 0xe8)),
        }
    }

    /// Adresa stránky, např. `telson:settings/profily`.
    pub fn url(self) -> url::Url {
        url::Url::parse(&format!("{SETTINGS_URL}/{}", self.slug())).expect("platná URL")
    }

    /// Stránka nastavení z adresy; `None`, když adresa není nastavení.
    pub fn from_url(url: &url::Url) -> Option<Self> {
        if url.scheme() != "telson" {
            return None;
        }
        let path = url.path();
        let rest = path.strip_prefix("settings")?;
        let slug = rest.trim_start_matches('/');
        Some(
            Self::ALL
                .into_iter()
                .find(|page| page.slug() == slug)
                .unwrap_or(SettingsPage::General),
        )
    }
}

/// Co se na stránce nastavení změnilo.
#[derive(Default)]
pub struct SettingsOutcome {
    pub settings_changed: bool,
    pub profiles_changed: bool,
    pub removed_profile: Option<u64>,
    pub removed_group: Option<u64>,
    /// Změnilo se pozadí startovací stránky (uložit `startovni.json`).
    pub start_pages_changed: bool,
}

/// Co potřebuje stránka „Záložky“ (správa záložek).
pub struct BookmarkPage<'a> {
    pub bookmarks: &'a mut crate::bookmarks::Bookmarks,
    pub state: &'a mut crate::bookmarks::BookmarkUi,
    pub cef_available: bool,
    pub action: &'a mut Option<crate::bookmarks::BookmarkAction>,
    /// Nastaví se na `true`, když se záložky změnily.
    pub changed: bool,
}

/// Nadpis oddílu (velkými písmeny s čarou, jako ve Vivaldi).
fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(18.0);
    ui.label(egui::RichText::new(title.to_uppercase()).strong().size(14.5));
    ui.separator();
    ui.add_space(6.0);
}

/// Sloupec v oddílu: tučný nadpis a obsah pevné šířky.
fn column(ui: &mut egui::Ui, title: &str, width: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.vertical(|ui| {
        ui.set_width(width);
        ui.strong(title);
        ui.add_space(4.0);
        add(ui);
    });
    ui.add_space(28.0);
}

/// Položka nabídky stránek: barevná ikona a název, zarovnané vlevo.
fn nav_item(ui: &mut egui::Ui, page: SettingsPage, selected: bool) -> egui::Response {
    let size = egui::vec2(ui.available_width(), 30.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let visuals = ui.style().interact_selectable(&response, selected);
    if selected || response.hovered() {
        ui.painter().rect_filled(rect, 5.0, visuals.weak_bg_fill);
    }
    let (icon, color) = page.icon();
    // Kreslená ikona v barvě stránky (čtverec 30 px → kresba asi 16 px).
    let icon_rect = egui::Rect::from_center_size(egui::pos2(rect.left() + 19.0, rect.center().y), egui::vec2(30.0, 30.0));
    crate::chrome::paint_tool_icon(ui.painter(), icon_rect, icon, color);
    ui.painter().text(
        egui::pos2(rect.left() + 36.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        page.name(),
        egui::FontId::proportional(14.0),
        visuals.text_color(),
    );
    response
}

/// Nastavení v tabu: vlevo nabídka stránek, vpravo obsah stránky.
pub fn show(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    page: &mut SettingsPage,
    profiles: &mut Profiles,
    tabs_per_profile: &HashMap<u64, usize>,
    bookmark_page: &mut BookmarkPage<'_>,
    history: &mut crate::history::History,
    start_pages: &mut crate::startpage::StartPages,
) -> SettingsOutcome {
    let mut outcome = SettingsOutcome::default();

    egui::Panel::left("settings_nav")
        .resizable(false)
        .exact_size(230.0)
        .show_inside(ui, |ui| {
            ui.add_space(12.0);
            ui.label(egui::RichText::new(t("Nastavení")).size(18.0).strong());
            ui.add_space(10.0);
            for candidate in SettingsPage::ALL {
                if nav_item(ui, candidate, *page == candidate).clicked() {
                    *page = candidate;
                }
            }
        });

    egui::CentralPanel::default().show_inside(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(24, 8))
                .show(ui, |ui| {
                    // Tabulka záložek potřebuje šířku, ostatní stránky se čtou lépe užší.
                    if *page != SettingsPage::Bookmarks {
                        ui.set_max_width(1100.0);
                    }
                    match *page {
                        SettingsPage::General => {
                            outcome.settings_changed |= general_page(ui, settings, profiles);
                        },
                        SettingsPage::Search => outcome.settings_changed |= search_page(ui, settings),
                        SettingsPage::Appearance => {
                            outcome.settings_changed |= appearance_page(ui, settings);
                        },
                        SettingsPage::StartPage => {
                            outcome.settings_changed |= start_page_page(ui, settings);
                            section(ui, t("Pozadí"));
                            outcome.start_pages_changed |=
                                crate::startpage::background_settings(ui, start_pages, profiles);
                            ui.add_space(4.0);
                            ui.weak(t("Každý pohled (profil, skupina, všechny profily) má vlastní pozadí."));
                        },
                        SettingsPage::Tabs => outcome.settings_changed |= tabs_page(ui, settings),
                        SettingsPage::Toolbar => outcome.settings_changed |= toolbar_page(ui, settings),
                        SettingsPage::Sidebar => outcome.settings_changed |= sidebar_page(ui, settings),
                        SettingsPage::Downloads => outcome.settings_changed |= downloads_page(ui, settings),
                        SettingsPage::Bookmarks => {
                            bookmark_page.changed |= crate::bookmarks::manager(
                                ui,
                                bookmark_page.bookmarks,
                                bookmark_page.state,
                                profiles,
                                bookmark_page.cef_available,
                                bookmark_page.action,
                            );
                        },
                        SettingsPage::History => {
                            outcome.settings_changed |= history_page(ui, settings, profiles, history);
                        },
                        SettingsPage::Passwords => {
                            outcome.settings_changed |= crate::passwords::settings_page(ui, settings, profiles);
                        },
                        SettingsPage::Profiles => profiles_page(ui, profiles, tabs_per_profile, &mut outcome),
                    }
                    ui.add_space(24.0);
                });
        });
    });
    outcome
}

/// Výběr jazyka rozhraní: Podle systému / Čeština / English. Platí hned, pro celý prohlížeč.
fn language_choice(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let mut changed = false;
    let system = i18n::system_lang();
    let system_label = tr!("Podle systému ({language})", language = system.native_name());
    let current = Lang::parse(&settings.language);
    let selected_text = match current {
        Some(lang) => lang.native_name().to_string(),
        None => system_label.clone(),
    };
    ui.horizontal(|ui| {
        ui.label(t("Jazyk rozhraní:"));
        egui::ComboBox::from_id_salt("interface_language")
            .selected_text(selected_text)
            .show_ui(ui, |ui| {
                if ui.selectable_label(current.is_none(), system_label).clicked() && current.is_some() {
                    settings.language.clear();
                    changed = true;
                }
                for lang in Lang::ALL {
                    if ui.selectable_label(current == Some(lang), lang.native_name()).clicked()
                        && current != Some(lang)
                    {
                        settings.language = lang.code().to_string();
                        changed = true;
                    }
                }
            });
    });
    ui.weak(t("Platí pro celý prohlížeč a projeví se hned."));
    if changed {
        i18n::set_lang(Lang::parse(&settings.language));
        ui.ctx().request_repaint();
    }
    changed
}

fn general_page(ui: &mut egui::Ui, settings: &mut Settings, profiles: &Profiles) -> bool {
    let mut changed = false;
    section(ui, t("Jazyk"));
    changed |= language_choice(ui, settings);
    section(ui, t("Spuštění"));
    ui.horizontal_top(|ui| {
        column(ui, t("Po spuštění Telsonu"), 300.0, |ui| {
            let current = settings.startup;
            let view = current.view();
            if ui
                .radio(matches!(current, Startup::Restore), t("Obnovit taby z minula"))
                .on_hover_text(t("Taby se otevřou ve svých profilech a jádrech, i s pohledem"))
                .clicked()
            {
                settings.startup = Startup::Restore;
                changed = true;
            }
            if ui
                .radio(matches!(current, Startup::StartPage(_)), t("Startovací stránka pohledu"))
                .clicked()
            {
                settings.startup = Startup::StartPage(view);
                changed = true;
            }
            if ui
                .radio(matches!(current, Startup::View(_)), t("Domovské stránky profilů pohledu"))
                .clicked()
            {
                settings.startup = Startup::View(view);
                changed = true;
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                ui.label(t("Pohled:"));
                let mut selected = view;
                ui.add_enabled_ui(!matches!(current, Startup::Restore), |ui| {
                    if view_combo(ui, &mut selected, profiles) {
                        settings.startup = match settings.startup {
                            Startup::StartPage(_) => Startup::StartPage(selected),
                            _ => Startup::View(selected),
                        };
                        changed = true;
                    }
                });
            });
            ui.weak(t("U skupiny se otevře domovská stránka každého jejího profilu."));
            ui.add_space(8.0);
            changed |= ui
                .checkbox(&mut settings.splash, t("Úvodní obrazovka s logem"))
                .on_hover_text(t("Při spuštění se ukáže logo Telsonu, než se načte rozhraní"))
                .changed();
            changed |= ui
                .checkbox(&mut settings.update_check, t("Kontrolovat aktualizace při spuštění"))
                .on_hover_text(t("Nová verze z GitHubu se nabídne v okně; ručně v menu Nápověda"))
                .changed();
        });
        column(ui, t("Domovská stránka"), 320.0, |ui| {
            let is_start = settings.home_page.trim() == crate::startpage::START_PAGE_URL;
            if ui.radio(is_start, t("Startovací stránka")).clicked() && !is_start {
                settings.home_page = crate::startpage::START_PAGE_URL.to_string();
                changed = true;
            }
            if ui.radio(!is_start, t("Určitá stránka")).clicked() && is_start {
                settings.home_page.clear();
                changed = true;
            }
            ui.add_enabled_ui(!is_start, |ui| {
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut settings.home_page)
                            .hint_text(t("https://…"))
                            .desired_width(300.0),
                    )
                    .changed();
            });
            ui.add_space(4.0);
            ui.weak(
                t("Otevře se v novém tabu a tlačítkem Domů. Profil může mít vlastní – \
                 v nastavení Profily a skupiny."),
            );
        });
    });
    changed
}

fn search_page(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let mut changed = false;
    section(ui, t("Vyhledávač"));
    ui.horizontal_top(|ui| {
        column(ui, t("Výchozí vyhledávač"), 420.0, |ui| {
            changed |= search_combo(ui, "settings_search", &mut settings.search, false);
            ui.add_space(4.0);
            ui.weak(
                t("Pro hledání z adresního řádku a ze startovací stránky. Profil může mít \
                 vlastní – v nastavení Profily a skupiny."),
            );
        });
    });

    section(ui, t("Vlastní vyhledávače"));
    ui.weak(
        t("Hledání na libovolném webu – Wikipedie, Printables, mapy… Do adresy napiš %s tam, kam \
         patří hledaný text (zjistíš ho tak, že na webu něco vyhledáš a zkopíruješ adresu)."),
    );
    ui.add_space(6.0);
    let mut remove: Option<usize> = None;
    let mut engines_changed = false;
    egui::Grid::new("custom_engines")
        .num_columns(4)
        .spacing(egui::vec2(10.0, 6.0))
        .show(ui, |ui| {
            if !settings.custom_engines.is_empty() {
                ui.strong(t("Název"));
                ui.strong(t("Adresa hledání"));
                ui.label("");
                ui.label("");
                ui.end_row();
            }
            for (index, engine) in settings.custom_engines.iter_mut().enumerate() {
                engines_changed |= ui
                    .add(egui::TextEdit::singleline(&mut engine.name).hint_text("Wikipedie").desired_width(160.0))
                    .changed();
                engines_changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut engine.template)
                            .hint_text("https://cs.wikipedia.org/w/index.php?search=%s")
                            .desired_width(420.0),
                    )
                    .changed();
                if !engine.template.contains("%s") {
                    warning(ui, t("chybí %s"));
                } else if engine.name.trim().is_empty() {
                    warning(ui, t("chybí název"));
                } else {
                    ui.label("");
                }
                if ui.button(t("Smazat")).clicked() {
                    remove = Some(index);
                }
                ui.end_row();
            }
        });
    if let Some(index) = remove {
        settings.custom_engines.remove(index);
        engines_changed = true;
    }
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        if ui.button(t("+ Vyhledávač")).clicked() {
            settings.custom_engines.push(CustomEngine {
                name: String::new(),
                template: "https://".to_string(),
            });
            engines_changed = true;
        }
        ui.weak(t("Rychle přidat:"));
        let examples = [
            ("Wikipedie", "https://cs.wikipedia.org/w/index.php?search=%s"),
            ("Printables", "https://www.printables.com/search/models?q=%s"),
            ("Mapy.cz", "https://mapy.cz/?q=%s"),
            ("YouTube", "https://www.youtube.com/results?search_query=%s"),
        ];
        for (name, template) in examples {
            let exists = settings.custom_engines.iter().any(|e| e.template == template);
            if ui.add_enabled(!exists, egui::Button::new(name).small()).clicked() {
                settings.custom_engines.push(CustomEngine {
                    name: name.to_string(),
                    template: template.to_string(),
                });
                engines_changed = true;
            }
        }
    });
    if engines_changed {
        publish_custom_engines(&settings.custom_engines);
        changed = true;
    }
    changed
}

thread_local! {
    /// Motiv otevřený v editoru (ID vlastního motivu).
    static THEME_EDITING: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Výběr motivu pro světlý / tmavý vzhled (náhledy v nabídce).
fn theme_combo(ui: &mut egui::Ui, id: &str, settings_id: &mut String, custom: &[crate::theme::Theme], dark: bool) -> bool {
    let mut changed = false;
    let current = crate::theme::find(custom, settings_id, dark);
    egui::ComboBox::from_id_salt(id)
        .selected_text(current.name.clone())
        .width(260.0)
        .show_ui(ui, |ui| {
            let all: Vec<crate::theme::Theme> = crate::theme::builtin().into_iter().chain(custom.iter().cloned()).collect();
            for theme in all.iter().filter(|t| t.dark == dark) {
                ui.horizontal(|ui| {
                    crate::theme::swatch(ui, theme);
                    if ui.selectable_label(*settings_id == theme.id, &theme.name).clicked() && *settings_id != theme.id {
                        *settings_id = theme.id.clone();
                        changed = true;
                    }
                });
            }
        });
    changed
}

fn themes_section(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    use crate::theme::{ThemeMode, builtin, new_custom_id, swatch};
    let mut changed = false;
    section(ui, t("Motiv"));
    ui.horizontal_top(|ui| {
        column(ui, t("Vzhled"), 300.0, |ui| {
            for mode in ThemeMode::ALL {
                if ui.radio(settings.theme_mode == mode, mode.name()).clicked() && settings.theme_mode != mode {
                    settings.theme_mode = mode;
                    changed = true;
                }
            }
            ui.add_space(4.0);
            ui.weak(t("Platí pro celý prohlížeč."));
        });
        column(ui, t("Motivy"), 300.0, |ui| {
            ui.label(t("Světlý vzhled"));
            changed |= theme_combo(ui, "theme_light", &mut settings.theme_light, &settings.custom_themes, false);
            ui.add_space(6.0);
            ui.label(t("Tmavý vzhled"));
            changed |= theme_combo(ui, "theme_dark", &mut settings.theme_dark, &settings.custom_themes, true);
        });
        column(ui, t("Zvýraznění"), 320.0, |ui| {
            changed |= ui
                .checkbox(&mut settings.accent_from_profile, t("Barva profilu aktivního tabu"))
                .on_hover_text(t("Výběr a aktivní prvky dostanou barvu profilu (kromě výchozího profilu)"))
                .changed();
            ui.weak(t("Jinak barva zvýraznění podle motivu."));
        });
    });

    // ---- Vlastní motivy ----
    section(ui, t("Vlastní motivy"));
    let mut remove: Option<String> = None;
    let mut duplicate: Option<crate::theme::Theme> = None;
    let editing = THEME_EDITING.with_borrow(|e| e.clone());
    ui.horizontal_wrapped(|ui| {
        ui.label(t("Nový podle:"));
        for theme in builtin() {
            if ui.add(egui::Button::new(&theme.name).small()).on_hover_text(t("Vytvořit vlastní motiv z tohoto")).clicked() {
                duplicate = Some(theme);
            }
        }
    });
    ui.add_space(6.0);
    if settings.custom_themes.is_empty() {
        ui.weak(t("Zatím žádné vlastní motivy."));
    }
    let mut set_editing: Option<Option<String>> = None;
    for theme in &mut settings.custom_themes {
        ui.horizontal(|ui| {
            swatch(ui, theme);
            ui.label(&theme.name);
            ui.weak(if theme.dark { t("tmavý") } else { t("světlý") });
            let open = editing.as_deref() == Some(theme.id.as_str());
            if ui.button(if open { t("Zavřít") } else { t("Upravit") }).clicked() {
                set_editing = Some((!open).then(|| theme.id.clone()));
            }
            if ui.button(t("Duplikovat")).clicked() {
                duplicate = Some(theme.clone());
            }
            if ui.button(t("Smazat")).clicked() {
                remove = Some(theme.id.clone());
            }
        });
        if editing.as_deref() == Some(theme.id.as_str()) {
            egui::Frame::group(ui.style()).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                egui::Grid::new(("theme_edit", theme.id.as_str()))
                    .num_columns(2)
                    .spacing(egui::vec2(10.0, 6.0))
                    .show(ui, |ui| {
                        ui.label(t("Název"));
                        changed |= ui.add(egui::TextEdit::singleline(&mut theme.name).desired_width(220.0)).changed();
                        ui.end_row();
                        ui.label(t("Druh"));
                        ui.horizontal(|ui| {
                            changed |= ui.radio_value(&mut theme.dark, false, t("Světlý")).changed();
                            changed |= ui.radio_value(&mut theme.dark, true, t("Tmavý")).changed();
                        });
                        ui.end_row();
                        for (label, color) in [
                            (t("Pozadí (lišty, panely)"), &mut theme.background),
                            (t("Plocha (pole, startovací stránka)"), &mut theme.surface),
                            ("Text", &mut theme.text),
                            (t("Zvýraznění"), &mut theme.accent),
                        ] {
                            ui.label(label);
                            changed |= ui.color_edit_button_srgb(color).changed();
                            ui.end_row();
                        }
                    });
                ui.weak(t("Změny se projeví hned, když je motiv vybraný pro současný vzhled."));
            });
        }
    }
    if let Some(value) = set_editing {
        THEME_EDITING.with_borrow_mut(|e| *e = value);
    }
    if let Some(mut theme) = duplicate {
        theme.id = new_custom_id(&settings.custom_themes);
        theme.name = tr!("{name} (vlastní)", name = theme.name);
        // Nový motiv rovnou použít a otevřít v editoru.
        if theme.dark {
            settings.theme_dark = theme.id.clone();
        } else {
            settings.theme_light = theme.id.clone();
        }
        THEME_EDITING.with_borrow_mut(|e| *e = Some(theme.id.clone()));
        settings.custom_themes.push(theme);
        changed = true;
    }
    if let Some(id) = remove {
        settings.custom_themes.retain(|t| t.id != id);
        if settings.theme_light == id {
            settings.theme_light = default_theme_light();
        }
        if settings.theme_dark == id {
            settings.theme_dark = default_theme_dark();
        }
        changed = true;
    }
    changed
}

fn appearance_page(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let mut changed = themes_section(ui, settings);
    section(ui, t("Stránky"));
    ui.horizontal_top(|ui| {
        column(ui, t("Výchozí přiblížení"), 300.0, |ui| {
            egui::ComboBox::from_id_salt("default_zoom")
                .selected_text(format!("{:.0} %", settings.default_zoom * 100.0))
                .show_ui(ui, |ui| {
                    for zoom in ZOOM_STEPS {
                        changed |= ui
                            .selectable_value(&mut settings.default_zoom, zoom, format!("{:.0} %", zoom * 100.0))
                            .changed();
                    }
                });
            ui.weak(t("Pro nové taby. Tab jde přiblížit zvlášť (Ctrl+kolečko, Ctrl+plus/minus, Ctrl+0)."));
        });
    });
    section(ui, t("Lišty"));
    ui.horizontal_top(|ui| {
        column(ui, t("Zobrazit"), 300.0, |ui| {
            changed |= ui.checkbox(&mut settings.show_sidebar, t("Boční lišta")).changed();
            changed |= ui.checkbox(&mut settings.show_bookmarks_bar, t("Lišta záložek")).changed();
            changed |= ui.checkbox(&mut settings.show_status_bar, t("Stavový řádek")).changed();
        });
        column(ui, t("Hodiny ve stavovém řádku"), 380.0, |ui| {
            let now = chrono::Local::now();
            for format in ClockFormat::ALL {
                let pattern = format.pattern(&settings.clock_custom);
                let label = match format {
                    ClockFormat::Hidden | ClockFormat::Custom => format.name().to_string(),
                    _ => format!("{} ({})", format.name(), format_clock(pattern, now)),
                };
                if ui.radio(settings.clock_format == format, label).clicked() && settings.clock_format != format {
                    settings.clock_format = format;
                    changed = true;
                }
            }
            ui.add_enabled_ui(settings.clock_format == ClockFormat::Custom, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    changed |= ui
                        .add(egui::TextEdit::singleline(&mut settings.clock_custom).desired_width(200.0))
                        .changed();
                    ui.label(format_clock(&settings.clock_custom, now));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(24.0);
                    ui.weak(
                        t("HH hodiny, MM minuty, SS sekundy, d/dd den, m/mm měsíc, Y rok, y rok dvoumístně, \
                         D/DD den v týdnu (so / sobota), N měsíc slovem, W týden. \\ před znakem ho opíše."),
                    );
                });
            });
            ui.weak(t("Platí pro celý prohlížeč."));
            if settings.clock_format == ClockFormat::Custom || settings.clock_format == ClockFormat::TimeSeconds {
                // Náhled se sekundami ať běží.
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            }
        });
    });
    changed
}

fn tabs_page(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let mut changed = false;
    section(ui, t("Uspávání tabů"));
    ui.horizontal_top(|ui| {
        column(ui, t("Šetřit paměť"), 340.0, |ui| {
            changed |= ui
                .checkbox(&mut settings.sleep_tabs, t("Uspávat neaktivní taby"))
                .on_hover_text(t("Uspaný tab zavře stránku a uvolní paměť; načte se znovu, až na něj přepneš"))
                .changed();
            ui.add_enabled_ui(settings.sleep_tabs, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.label("po");
                    egui::ComboBox::from_id_salt("sleep_minutes")
                        .selected_text(format!("{} min", settings.sleep_minutes))
                        .show_ui(ui, |ui| {
                            for minutes in [5, 10, 15, 30, 60, 120, 240] {
                                changed |= ui
                                    .selectable_value(&mut settings.sleep_minutes, minutes, format!("{minutes} min"))
                                    .changed();
                            }
                        });
                    ui.label(t("nečinnosti"));
                });
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    changed |= ui.checkbox(&mut settings.sleep_pinned, t("Uspávat i připnuté taby")).changed();
                });
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    changed |= ui
                        .checkbox(&mut settings.sleep_playing, t("Uspávat i taby, které hrají zvuk"))
                        .changed();
                });
            });
            ui.add_space(4.0);
            ui.weak(t("Tab jde uspat i ručně v jeho menu (pravé tlačítko)."));
        });
        column(ui, t("Po spuštění"), 340.0, |ui| {
            changed |= ui
                .checkbox(&mut settings.lazy_restore, t("Postupné načítání tabů"))
                .changed();
            ui.weak(
                t("Po obnovení relace se hned načte jen aktivní tab, ostatní až při přepnutí \
                 na ně. Telson se spustí rychleji."),
            );
        });
    });
    section(ui, t("Náhledy"));
    ui.horizontal_top(|ui| {
        column(ui, t("Najetí myší na tab"), 340.0, |ui| {
            changed |= ui
                .checkbox(&mut settings.tab_previews, t("Ukazovat náhled stránky"))
                .changed();
            ui.weak(t("Náhled se pořídí, když od tabu odejdeš; uspaný tab si ho ponechá."));
            // Paměť v popiscích tabů je zatím vypnutá (3. 12., viz NAPADY.md).
            if crate::MEMORY_IN_TAB_TIPS {
                ui.add_space(6.0);
                changed |= ui
                    .checkbox(&mut settings.servo_page_memory, t("Měřit paměť stránek v Servu"))
                    .on_hover_text(t("Servo jednou za 15 s změří paměť svých stránek (přibližně). Blink ukazuje paměť procesu stránky vždy."))
                    .changed();
            }
        });
    });
    section(ui, t("Stohy tabů"));
    ui.horizontal_top(|ui| {
        column(ui, t("Jako ve Vivaldi"), 340.0, |ui| {
            changed |= ui
                .checkbox(&mut settings.stack_new_tabs, t("Odkazy z tabu ve stohu otevírat do stohu"))
                .changed();
            ui.weak(
                t("Stoh je v liště jako jeden tab, jeho taby jsou ve druhé řadě. Vytvoříš ho \
                 v menu tabu (Přidat do stohu s…, Seskupit taby podle domény)."),
            );
        });
    });
    section(ui, t("Zavřené taby"));
    ui.horizontal_top(|ui| {
        column(ui, t("Znovu otevřít zavřený tab"), 340.0, |ui| {
            changed |= ui
                .checkbox(&mut settings.remember_closed, t("Pamatovat i po restartu Telsonu"))
                .changed();
            ui.weak(t("Pamatuje se posledních 25 zavřených tabů (Ctrl+Shift+T). Taby dočasných profilů ne."));
        });
    });
    changed
}

fn start_page_page(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let mut changed = false;
    section(ui, t("Startovací stránka"));
    ui.horizontal_top(|ui| {
        column(ui, t("Vzhled zkratek"), 300.0, |ui| {
            for style in crate::startpage::TileStyle::ALL {
                if ui.radio(settings.start_tiles == style, style.name()).clicked() && settings.start_tiles != style {
                    settings.start_tiles = style;
                    changed = true;
                }
            }
            ui.add_space(4.0);
            ui.weak(t("Platí pro startovací stránky všech profilů a skupin."));
        });
        column(ui, t("Co ukazovat"), 300.0, |ui| {
            for content in crate::startpage::StartContent::ALL {
                if ui.radio(settings.start_content == content, content.name()).clicked()
                    && settings.start_content != content
                {
                    settings.start_content = content;
                    changed = true;
                }
            }
            ui.add_space(4.0);
            changed |= ui
                .checkbox(&mut settings.start_search, t("Vyhledávání"))
                .changed();
            ui.add_space(4.0);
            ui.weak(t("Karty (Datum, Rychlé poznámky…) se přidávají tlačítkem „+ Karta“ na startovací stránce, každý pohled má vlastní."));
            ui.add_space(8.0);
            ui.label(t("Průhlednost karet a zkratek"));
            changed |= ui
                .add(egui::Slider::new(&mut settings.start_card_transparency, 0..=80).suffix(" %"))
                .changed();
            ui.weak(t("Jen na obrázku nebo barvě pozadí. 0 % = neprůhledné."));
        });
    });
    changed
}

fn profiles_page(
    ui: &mut egui::Ui,
    profiles: &mut Profiles,
    tabs_per_profile: &HashMap<u64, usize>,
    outcome: &mut SettingsOutcome,
) {
    section(ui, t("Profily"));
    ui.label(
        t("Každý profil má vlastní přihlášení, cookies a data. \
         Dočasný profil se po zavření Telsonu zapomene."),
    );
    ui.add_space(8.0);
    egui::Grid::new("profiles_grid")
        .num_columns(6)
        .spacing(egui::vec2(10.0, 6.0))
        .show(ui, |ui| {
            ui.weak(t("Barva"));
            ui.weak(t("Název"));
            ui.weak("");
            ui.weak(t("Domovská stránka"));
            ui.weak(t("Vyhledávač"));
            ui.weak("");
            ui.end_row();
            let ids: Vec<u64> = profiles.all().iter().map(|p| p.id).collect();
            for id in ids {
                let open_tabs = tabs_per_profile.get(&id).copied().unwrap_or(0);
                let Some(profile) = profiles.get_mut(id) else { continue };
                if ui.color_edit_button_srgb(&mut profile.color).changed() {
                    outcome.profiles_changed = true;
                }
                if profile.is_default() {
                    ui.label(&profile.name);
                } else if ui
                    .add(egui::TextEdit::singleline(&mut profile.name).desired_width(140.0))
                    .changed()
                {
                    outcome.profiles_changed = true;
                }
                let info = match (profile.temporary, open_tabs) {
                    (true, n) => tr!("dočasný · tabů: {n}", n = n),
                    (false, n) => tr!("tabů: {n}", n = n),
                };
                ui.weak(info);
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut profile.home_page)
                            .hint_text(t("podle nastavení Telsonu"))
                            .desired_width(260.0),
                    )
                    .on_hover_text(t("Domovská stránka profilu – prázdná = podle nastavení Telsonu"))
                    .changed()
                {
                    outcome.profiles_changed = true;
                }
                if search_combo(ui, ("profile_search", id), &mut profile.search, true) {
                    outcome.profiles_changed = true;
                }
                let can_remove = !profile.is_default() && open_tabs == 0;
                if ui
                    .add_enabled(can_remove, egui::Button::new(t("Smazat")))
                    .on_disabled_hover_text(if profile.is_default() {
                        t("Výchozí profil nejde smazat")
                    } else {
                        t("Nejdřív zavři taby tohoto profilu")
                    })
                    .clicked()
                {
                    outcome.removed_profile = Some(id);
                }
                ui.end_row();
            }
        });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button(t("Nový profil")).clicked() {
            profiles.add(false);
            outcome.profiles_changed = true;
        }
        if ui.button(t("Nový dočasný profil")).clicked() {
            profiles.add(true);
            outcome.profiles_changed = true;
        }
    });

    section(ui, t("Skupiny"));
    ui.label(
        t("Skupina sdruží několik profilů, se kterými chceš pracovat najednou. \
         Přepneš se na ni přepínačem vlevo v liště tabů."),
    );
    ui.add_space(6.0);
    let all_profiles: Vec<(u64, String, egui::Color32)> = profiles
        .all()
        .iter()
        .map(|p| (p.id, p.name.clone(), p.color32()))
        .collect();
    let group_ids: Vec<u64> = profiles.groups().iter().map(|g| g.id).collect();
    for id in group_ids {
        let Some(group) = profiles.group_mut(id) else { continue };
        ui.push_id(("group", id), |ui| {
            ui.horizontal(|ui| {
                if ui.color_edit_button_srgb(&mut group.color).changed() {
                    outcome.profiles_changed = true;
                }
                if ui
                    .add(egui::TextEdit::singleline(&mut group.name).desired_width(160.0))
                    .changed()
                {
                    outcome.profiles_changed = true;
                }
                if ui.button(t("Smazat")).clicked() {
                    outcome.removed_group = Some(id);
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.add_space(24.0);
                for (profile_id, name, color) in &all_profiles {
                    let mut member = group.members.contains(profile_id);
                    crate::profile_dot(ui, *color);
                    if ui.checkbox(&mut member, name).changed() {
                        if member {
                            group.members.push(*profile_id);
                        } else {
                            group.members.retain(|m| m != profile_id);
                        }
                        outcome.profiles_changed = true;
                    }
                }
            });
        });
        ui.add_space(6.0);
    }
    if ui.button(t("Nová skupina")).clicked() {
        profiles.add_group();
        outcome.profiles_changed = true;
    }
}
