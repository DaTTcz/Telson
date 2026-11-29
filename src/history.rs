//! Historie navštívených stránek – zvlášť pro každý profil.
//!
//! Každý profil má svůj soubor `historie/<profil>.json`; dočasné profily mají
//! historii jen v paměti. Záznam = jedna adresa (počet návštěv, první a poslední
//! návštěva, jádro). Kvůli pozdější synchronizaci má každý záznam stálé ID
//! a čas poslední změny (`last`).
//!
//! Platí pro celý prohlížeč: zapnutí historie a jak dlouho se uchovává
//! (Nastavení › Historie). Data jsou po profilech.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use chrono::{Datelike, TimeZone, Timelike};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::Engine;
use crate::bookmarks::BookmarkAction;
use crate::i18n::t;
use crate::favicons::FaviconCache;
use crate::profiles::Profiles;

/// Kolik záznamů panel ukáže najednou (další tlačítkem).
const PANEL_PAGE: usize = 300;
/// Kolik návrhů ukáže adresní řádek.
pub const MAX_SUGGESTIONS: usize = 8;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// Stálé ID (stejné na všech počítačích – kvůli synchronizaci).
    pub id: String,
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default = "one")]
    pub visits: u32,
    /// První a poslední návštěva (Unix čas v sekundách).
    pub first: i64,
    pub last: i64,
    /// Jádro, ve kterém byla stránka naposledy otevřená.
    #[serde(default = "servo")]
    pub engine: Engine,
}

fn one() -> u32 {
    1
}

fn servo() -> Engine {
    Engine::Servo
}

#[derive(Default, Serialize, Deserialize)]
struct ProfileHistory {
    #[serde(default)]
    entries: Vec<HistoryEntry>,
    /// Adresa → pozice v `entries`.
    #[serde(skip)]
    index: HashMap<String, usize>,
    #[serde(skip)]
    dirty: bool,
}

impl ProfileHistory {
    fn reindex(&mut self) {
        self.index = self.entries.iter().enumerate().map(|(i, e)| (e.url.clone(), i)).collect();
    }

    fn retain(&mut self, keep: impl FnMut(&HistoryEntry) -> bool) {
        let before = self.entries.len();
        self.entries.retain(keep);
        if self.entries.len() != before {
            self.reindex();
            self.dirty = true;
        }
    }
}

/// Návrh pro adresní řádek.
#[derive(Clone, Debug)]
pub struct Suggestion {
    pub url: String,
    pub title: String,
    pub bookmark: bool,
}

/// Co uživatel v panelu historie udělal.
pub enum HistoryAction {
    Open(BookmarkAction),
}

pub struct History {
    profiles: HashMap<u64, ProfileHistory>,
    /// Od kdy jsou neuložené změny.
    dirty_since: Option<Instant>,
    /// Hledaný text v panelu historie.
    panel_filter: String,
    /// Kolik záznamů panel ukazuje.
    panel_limit: usize,
    /// Poslední návrhy adresního řádku (počítají se znovu, jen když se změní text).
    suggest_key: Option<(u64, String)>,
    suggestions: Vec<Suggestion>,
    next_id: u64,
}

fn dir() -> PathBuf {
    crate::profiles::data_dir().join("historie")
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Do historie patří jen opravdové stránky (ne `telson:`, `about:`, `data:`…).
pub fn recordable(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "file")
}

impl History {
    /// Načte historii všech profilů a zahodí záznamy starší než `keep_days` (0 = navždy).
    pub fn load(profiles: &Profiles, keep_days: u32) -> Self {
        let mut history = Self {
            profiles: HashMap::new(),
            dirty_since: None,
            panel_filter: String::new(),
            panel_limit: PANEL_PAGE,
            suggest_key: None,
            suggestions: Vec::new(),
            next_id: 0,
        };
        for profile in profiles.all() {
            let path = dir().join(format!("{}.json", profile.id));
            if let Some(mut data) = std::fs::read(path)
                .ok()
                .and_then(|d| serde_json::from_slice::<ProfileHistory>(&d).ok())
            {
                data.reindex();
                history.profiles.insert(profile.id, data);
            }
        }
        history.prune(keep_days);
        history
    }

    fn new_id(&mut self, url: &str) -> String {
        use std::hash::{Hash, Hasher};
        self.next_id += 1;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        url.hash(&mut hasher);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        nanos.hash(&mut hasher);
        self.next_id.hash(&mut hasher);
        std::process::id().hash(&mut hasher);
        format!("{:016x}{:08x}", hasher.finish(), (nanos as u32))
    }

    fn mark_dirty(&mut self) {
        self.dirty_since.get_or_insert_with(Instant::now);
        self.suggest_key = None;
    }

    /// Návštěva stránky `url` v profilu `profile`.
    pub fn visit(&mut self, profile: u64, url: &Url, title: &str, engine: Engine) {
        if !recordable(url) {
            return;
        }
        let key = url.as_str().to_string();
        let time = now();
        let existing = self.profiles.get(&profile).and_then(|p| p.index.get(&key).copied());
        let id = if existing.is_none() { Some(self.new_id(&key)) } else { None };
        let history = self.profiles.entry(profile).or_default();
        match existing {
            Some(i) => {
                let entry = &mut history.entries[i];
                entry.visits = entry.visits.saturating_add(1);
                entry.last = time;
                entry.engine = engine;
                if !title.is_empty() {
                    entry.title = title.to_string();
                }
            },
            None => {
                history.index.insert(key.clone(), history.entries.len());
                history.entries.push(HistoryEntry {
                    id: id.unwrap_or_default(),
                    url: key,
                    title: title.to_string(),
                    visits: 1,
                    first: time,
                    last: time,
                    engine,
                });
            },
        }
        history.dirty = true;
        self.mark_dirty();
    }

    /// Titulek stránky přišel až po návštěvě (nebo se změnil).
    pub fn update_title(&mut self, profile: u64, url: &Url, title: &str) {
        if title.is_empty() {
            return;
        }
        let Some(history) = self.profiles.get_mut(&profile) else { return };
        let Some(&i) = history.index.get(url.as_str()) else { return };
        let entry = &mut history.entries[i];
        if entry.title != title {
            entry.title = title.to_string();
            history.dirty = true;
            self.mark_dirty();
        }
    }

    /// Zahodí záznamy starší než `keep_days` dní (0 = nic).
    pub fn prune(&mut self, keep_days: u32) {
        if keep_days == 0 {
            return;
        }
        let limit = now() - i64::from(keep_days) * 86_400;
        let mut changed = false;
        for history in self.profiles.values_mut() {
            history.retain(|e| e.last >= limit);
            changed |= history.dirty;
        }
        if changed {
            self.mark_dirty();
        }
    }

    /// Smaže historii profilu od času `since` (Unix sekundy; `i64::MIN` = celou).
    pub fn clear(&mut self, profile: u64, since: i64) {
        if let Some(history) = self.profiles.get_mut(&profile) {
            history.retain(|e| e.last < since);
            self.mark_dirty();
        }
    }

    /// Smaže jeden záznam.
    pub fn remove(&mut self, profile: u64, url: &str) {
        if let Some(history) = self.profiles.get_mut(&profile) {
            history.retain(|e| e.url != url);
            self.mark_dirty();
        }
    }

    /// Smaže všechny záznamy webu (podle domény).
    pub fn remove_host(&mut self, profile: u64, host: &str) {
        if let Some(history) = self.profiles.get_mut(&profile) {
            history.retain(|e| host_of(&e.url).as_deref() != Some(host));
            self.mark_dirty();
        }
    }

    /// Profil byl smazán – zmizí i jeho historie.
    pub fn remove_profile(&mut self, profile: u64) {
        self.profiles.remove(&profile);
        let _ = std::fs::remove_file(dir().join(format!("{profile}.json")));
        self.suggest_key = None;
    }

    /// Naposledy navštívené stránky profilů `profiles` (nejnovější první, nejvýš `count`).
    /// Vrací i profil záznamu (karta Historie na startovací stránce).
    pub fn recent(&self, profiles: &[u64], count: usize) -> Vec<(u64, &HistoryEntry)> {
        let mut found: Vec<(u64, &HistoryEntry)> = profiles
            .iter()
            .filter_map(|p| self.profiles.get(p).map(|h| (p, h)))
            .flat_map(|(p, h)| h.entries.iter().map(move |e| (*p, e)))
            .collect();
        found.sort_by(|a, b| b.1.last.cmp(&a.1.last));
        found.truncate(count);
        found
    }

    pub fn count(&self, profile: u64) -> usize {
        self.profiles.get(&profile).map_or(0, |p| p.entries.len())
    }

    /// Uloží změněné profily, když od změny uběhla chvíle (volat průběžně) nebo `force`.
    pub fn save_if_due(&mut self, profiles: &Profiles, force: bool) {
        let Some(since) = self.dirty_since else { return };
        if !force && since.elapsed() < Duration::from_secs(5) {
            return;
        }
        self.dirty_since = None;
        let _ = std::fs::create_dir_all(dir());
        for (id, history) in &mut self.profiles {
            if !history.dirty {
                continue;
            }
            history.dirty = false;
            // Dočasné profily mají historii jen v paměti.
            if !profiles.get(*id).is_some_and(|p| !p.temporary) {
                continue;
            }
            let path = dir().join(format!("{id}.json"));
            if let Ok(data) = serde_json::to_vec(&*history) {
                let tmp = path.with_extension("json.tmp");
                if std::fs::write(&tmp, data).is_ok() {
                    let _ = std::fs::rename(&tmp, &path);
                }
            }
        }
    }

    /// Návrhy pro adresní řádek: záložky a historie profilu, které obsahují `text`.
    pub fn suggestions(
        &mut self,
        profile: u64,
        text: &str,
        bookmarks: &crate::bookmarks::Bookmarks,
    ) -> &[Suggestion] {
        let query = text.trim().to_lowercase();
        let key = (profile, query.clone());
        if self.suggest_key.as_ref() == Some(&key) {
            return &self.suggestions;
        }
        self.suggest_key = Some(key);
        self.suggestions.clear();
        if query.is_empty() {
            return &self.suggestions;
        }
        // Shoda na začátku adresy (bez https://www.) nebo názvu má přednost.
        let starts = |url: &str, title: &str| {
            let bare = url
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .trim_start_matches("www.");
            bare.to_lowercase().starts_with(&query) || title.to_lowercase().starts_with(&query)
        };
        let matches = |url: &str, title: &str| url.to_lowercase().contains(&query) || title.to_lowercase().contains(&query);

        let mut seen = std::collections::HashSet::new();
        let mut marked: Vec<(bool, Suggestion)> = Vec::new();
        for bookmark in bookmarks.for_profile(profile) {
            if matches(&bookmark.url, &bookmark.title) && seen.insert(bookmark.url.clone()) {
                marked.push((
                    starts(&bookmark.url, &bookmark.title),
                    Suggestion {
                        url: bookmark.url.clone(),
                        title: bookmark.title.clone(),
                        bookmark: true,
                    },
                ));
            }
        }
        if let Some(history) = self.profiles.get(&profile) {
            let mut found: Vec<&HistoryEntry> = history
                .entries
                .iter()
                .filter(|e| !seen.contains(&e.url) && matches(&e.url, &e.title))
                .collect();
            // Na začátku shoda, pak častěji a nedávno navštívené.
            found.sort_by(|a, b| {
                starts(&b.url, &b.title)
                    .cmp(&starts(&a.url, &a.title))
                    .then(b.visits.cmp(&a.visits))
                    .then(b.last.cmp(&a.last))
            });
            for entry in found.into_iter().take(MAX_SUGGESTIONS) {
                marked.push((
                    starts(&entry.url, &entry.title),
                    Suggestion {
                        url: entry.url.clone(),
                        title: entry.title.clone(),
                        bookmark: false,
                    },
                ));
            }
        }
        // Záložky se shodou na začátku, pak historie se shodou na začátku, pak ostatní.
        marked.sort_by(|a, b| b.0.cmp(&a.0));
        self.suggestions = marked.into_iter().map(|(_, s)| s).take(MAX_SUGGESTIONS).collect();
        &self.suggestions
    }
}

fn host_of(url: &str) -> Option<String> {
    Url::parse(url).ok()?.host_str().map(|h| h.to_string())
}

fn local(ts: i64) -> Option<chrono::DateTime<chrono::Local>> {
    chrono::Local.timestamp_opt(ts, 0).single()
}


/// Nadpis dne v panelu: Dnes, Včera, jinak „pátek 20. 11.“.
fn day_label(date: chrono::NaiveDate, today: chrono::NaiveDate) -> String {
    if date == today {
        return t("Dnes").to_string();
    }
    if Some(date) == today.pred_opt() {
        return t("Včera").to_string();
    }
    let weekdays = [t("pondělí"), t("úterý"), t("středa"), t("čtvrtek"), t("pátek"), t("sobota"), t("neděle")];
    let weekday = weekdays[date.weekday().num_days_from_monday() as usize];
    if date.year() == today.year() {
        tr!("{weekday} {day}. {month}.", weekday = weekday, day = date.day(), month = date.month())
    } else {
        tr!(
            "{weekday} {day}. {month}. {year}",
            weekday = weekday,
            day = date.day(),
            month = date.month(),
            year = date.year()
        )
    }
}

/// Panel historie v boční liště (historie profilu aktivního tabu).
pub fn panel(
    ui: &mut egui::Ui,
    history: &mut History,
    profiles: &Profiles,
    profile: u64,
    cef_available: bool,
    favicons: &mut FaviconCache,
) -> Option<HistoryAction> {
    let mut action = None;
    let mut remove: Option<String> = None;
    let mut remove_host: Option<String> = None;
    let mut clear_since: Option<i64> = None;

    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut history.panel_filter)
                .hint_text(t("Hledat v historii"))
                .desired_width(ui.available_width() - 70.0),
        );
        ui.menu_button(t("Vymazat"), |ui| {
            let now = now();
            if ui.button(t("Poslední hodinu")).clicked() {
                clear_since = Some(now - 3600);
                ui.close();
            }
            if ui.button(t("Posledních 24 hodin")).clicked() {
                clear_since = Some(now - 86_400);
                ui.close();
            }
            if ui.button(t("Posledních 7 dní")).clicked() {
                clear_since = Some(now - 7 * 86_400);
                ui.close();
            }
            ui.separator();
            if ui.button(t("Celou historii profilu")).clicked() {
                clear_since = Some(i64::MIN);
                ui.close();
            }
        });
    });
    if let Some(name) = profiles.get(profile).map(|p| p.name.as_str()) {
        ui.weak(tr!("Profil {name}", name = name));
    }
    ui.add_space(4.0);

    let filter = history.panel_filter.trim().to_lowercase();
    let limit = history.panel_limit;
    let mut more = false;
    let today = chrono::Local::now().date_naive();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let Some(data) = history.profiles.get(&profile) else {
            ui.weak(t("Historie tohoto profilu je prázdná."));
            return;
        };
        let mut entries: Vec<&HistoryEntry> = data
            .entries
            .iter()
            .filter(|e| {
                filter.is_empty() || e.url.to_lowercase().contains(&filter) || e.title.to_lowercase().contains(&filter)
            })
            .collect();
        entries.sort_by(|a, b| b.last.cmp(&a.last));
        if entries.is_empty() {
            ui.weak(if filter.is_empty() {
                t("Historie tohoto profilu je prázdná.")
            } else {
                t("Nic nenalezeno.")
            });
            return;
        }
        more = entries.len() > limit;
        let mut last_day = None;
        for entry in entries.into_iter().take(limit) {
            let time = local(entry.last);
            let day = time.map(|t| t.date_naive());
            if day != last_day {
                last_day = day;
                if let Some(day) = day {
                    ui.add_space(6.0);
                    ui.strong(day_label(day, today));
                    ui.add_space(2.0);
                }
            }
            let row_height = 24.0;
            let width = ui.available_width();
            let (rect, response) = ui.allocate_exact_size(egui::vec2(width, row_height), egui::Sense::click());
            if response.hovered() {
                ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
            }
            let mut row = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect.shrink2(egui::vec2(4.0, 0.0)))
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            let favicon = favicons.get(row.ctx(), &entry.url);
            crate::favicon_icon(&mut row, favicon);
            let clock = time.map(|t| format!("{:02}:{:02}", t.hour(), t.minute())).unwrap_or_default();
            row.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak(clock);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let title = if entry.title.is_empty() { entry.url.as_str() } else { entry.title.as_str() };
                    ui.add(egui::Label::new(title).truncate().selectable(false));
                });
            });

            let response = response.on_hover_ui(|ui| {
                ui.set_max_width(420.0);
                if !entry.title.is_empty() {
                    ui.strong(&entry.title);
                }
                ui.label(&entry.url);
                let visits = crate::i18n::tn(entry.visits as u64, ["{n} návštěva", "{n} návštěvy", "{n} návštěv"]);
                let engine = match entry.engine {
                    Engine::Servo => "Servo",
                    Engine::Blink => "Blink",
                };
                ui.weak(tr!("{visits} · naposledy v jádře {engine}", visits = visits, engine = engine));
            });
            let open = |new_tab: bool| {
                let url = Url::parse(&entry.url).ok()?;
                let engine = if entry.engine == Engine::Blink && !cef_available {
                    Engine::Servo
                } else {
                    entry.engine
                };
                Some(HistoryAction::Open(BookmarkAction::Open {
                    url,
                    profile,
                    engine,
                    experimental: false,
                    new_tab,
                }))
            };
            if response.clicked() {
                action = open(false);
            }
            if response.middle_clicked() {
                action = open(true);
            }
            response.context_menu(|ui| {
                if ui.button(t("Otevřít")).clicked() {
                    action = open(false);
                    ui.close();
                }
                if ui.button(t("Otevřít v novém tabu")).clicked() {
                    action = open(true);
                    ui.close();
                }
                if ui.button(t("Kopírovat adresu")).clicked() {
                    ui.ctx().copy_text(entry.url.clone());
                    ui.close();
                }
                ui.separator();
                if ui.button(t("Smazat z historie")).clicked() {
                    remove = Some(entry.url.clone());
                    ui.close();
                }
                if let Some(host) = host_of(&entry.url) {
                    if ui.button(tr!("Smazat vše z {host}", host = host)).clicked() {
                        remove_host = Some(host);
                        ui.close();
                    }
                }
            });
        }
        if more {
            ui.add_space(6.0);
            if ui.button(t("Zobrazit další")).clicked() {
                history.panel_limit += PANEL_PAGE;
            }
        }
    });
    if let Some(url) = remove {
        history.remove(profile, &url);
    }
    if let Some(host) = remove_host {
        history.remove_host(profile, &host);
    }
    if let Some(since) = clear_since {
        history.clear(profile, since);
    }
    action
}
