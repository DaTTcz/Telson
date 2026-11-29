//! Záložky. **Každý profil má svoje záložky i složky** – lišta ukazuje záložky profilů
//! aktuálního pohledu (u skupiny všech jejích profilů, rozlišené barvou). Záložka si navíc
//! pamatuje **jádro**, ve kterém se má stránka otevřít.
//!
//! Ukládají se do `~/.local/share/telson/zalozky.json` (záložky dočasných profilů jen
//! v paměti). Složky jsou jednoúrovňové a v liště záložek se ukazují jako nabídky.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::Engine;
use crate::favicons::FaviconCache;
use crate::i18n::t;
use crate::profiles::{DEFAULT_PROFILE, Profiles, View};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bookmark {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub profile: u64,
    pub engine: Engine,
    /// Experimentální funkce Serva (baňka) pro tuto stránku.
    #[serde(default)]
    pub experimental: bool,
    /// Složka; `None` = přímo v liště záložek.
    #[serde(default)]
    pub folder: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Folder {
    pub id: u64,
    pub name: String,
    /// Profil, kterému složka patří.
    #[serde(default)]
    pub profile: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Bookmarks {
    #[serde(default)]
    items: Vec<Bookmark>,
    #[serde(default)]
    folders: Vec<Folder>,
    #[serde(default)]
    next_id: u64,
}

fn store_path() -> PathBuf {
    crate::profiles::data_dir().join("zalozky.json")
}

impl Bookmarks {
    pub fn load() -> Self {
        let mut bookmarks: Bookmarks = std::fs::read(store_path())
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        let max_id = bookmarks
            .items
            .iter()
            .map(|b| b.id)
            .chain(bookmarks.folders.iter().map(|f| f.id))
            .max()
            .unwrap_or(0);
        bookmarks.next_id = bookmarks.next_id.max(max_id + 1);
        bookmarks
    }

    /// Uloží záložky trvalých profilů (dočasné profily zmizí i se záložkami).
    pub fn save(&self, profiles: &Profiles) {
        let path = store_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let persistent = |profile: u64| profiles.get(profile).is_some_and(|p| !p.temporary);
        let stored = Bookmarks {
            items: self.items.iter().filter(|b| persistent(b.profile)).cloned().collect(),
            folders: self.folders.iter().filter(|f| persistent(f.profile)).cloned().collect(),
            next_id: self.next_id,
        };
        match serde_json::to_vec_pretty(&stored) {
            Ok(data) => {
                // Zápis přes dočasný soubor, ať se záložky při pádu nepoškodí.
                let tmp = path.with_extension("json.tmp");
                if std::fs::write(&tmp, data).and_then(|_| std::fs::rename(&tmp, &path)).is_err() {
                    eprintln!("Telson: záložky se nepodařilo uložit do {}", path.display());
                }
            },
            Err(error) => eprintln!("Telson: záložky nejde uložit: {error}"),
        }
    }

    fn new_id(&mut self) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        id
    }

    pub fn add(&mut self, title: String, url: String, profile: u64, engine: Engine, experimental: bool) -> u64 {
        let id = self.new_id();
        self.items.push(Bookmark {
            id,
            title,
            url,
            profile,
            engine,
            experimental,
            folder: None,
        });
        id
    }

    pub fn remove(&mut self, id: u64) {
        self.items.retain(|b| b.id != id);
    }

    /// Záložka na stejnou adresu ve stejném profilu.
    pub fn find(&self, url: &str, profile: u64) -> Option<u64> {
        self.items
            .iter()
            .find(|b| b.url == url && b.profile == profile)
            .map(|b| b.id)
    }

    fn get_mut(&mut self, id: u64) -> Option<&mut Bookmark> {
        self.items.iter_mut().find(|b| b.id == id)
    }

    fn add_folder(&mut self, name: &str, profile: u64) -> u64 {
        let id = self.new_id();
        let name = name.trim();
        self.folders.push(Folder {
            id,
            name: if name.is_empty() { t("Nová složka") } else { name }.to_string(),
            profile,
        });
        id
    }

    /// Profil byl smazán – smažeme i jeho záložky a složky.
    pub fn remove_profile(&mut self, profile: u64) {
        self.items.retain(|b| b.profile != profile);
        self.folders.retain(|f| f.profile != profile);
    }

    /// Smaže složku; její záložky se přesunou přímo do lišty.
    fn remove_folder(&mut self, id: u64) {
        self.folders.retain(|f| f.id != id);
        for bookmark in &mut self.items {
            if bookmark.folder == Some(id) {
                bookmark.folder = None;
            }
        }
    }

    /// Posune záložku o jedno místo (`delta` = -1 / +1) mezi záložkami téhož profilu.
    fn move_by(&mut self, id: u64, delta: isize) {
        let Some(index) = self.items.iter().position(|b| b.id == id) else {
            return;
        };
        let profile = self.items[index].profile;
        let mut target = index as isize;
        loop {
            target += delta;
            if target < 0 || target as usize >= self.items.len() {
                return;
            }
            if self.items[target as usize].profile == profile {
                break;
            }
        }
        self.items.swap(index, target as usize);
    }
}

/// Co uživatel se záložkami udělal (provede se po vykreslení).
pub enum BookmarkAction {
    /// Otevřít stránku. `new_tab` = vždy do nového tabu (prostřední tlačítko myši).
    Open {
        url: Url,
        profile: u64,
        engine: Engine,
        experimental: bool,
        new_tab: bool,
    },
}

/// Stav oken se záložkami.
#[derive(Default)]
pub struct BookmarkUi {
    /// Záložka v okně úprav (po kliknutí na hvězdičku nebo „Upravit…“).
    pub editing: Option<u64>,
    /// Žádost o otevření správy záložek (stránka „Záložky“ v nastavení).
    /// Hlavní smyčka ji vyřídí a vynuluje.
    pub show_manager: bool,
    /// Profil, jehož záložky ukazuje správa záložek.
    manager_profile: u64,
    /// Hledaný text ve správě záložek.
    filter: String,
    /// Záložka upravovaná přímo v řádku správy – původní stav pro „Zrušit“.
    manager_edit: Option<Bookmark>,
    /// Při příštím vykreslení dát fokus názvu upravované záložky.
    manager_focus: bool,
    /// Název nové složky, kterou uživatel právě zakládá v okně úprav záložky.
    new_folder: Option<String>,
    /// Adresa záložky pod myší (pro stavový řádek).
    pub hovered: Option<String>,
    /// Hledaný text v panelu záložek (boční lišta).
    panel_filter: String,
}

impl Bookmarks {
    /// Záložky profilu `profile` v pořadí, v jakém jsou v liště.
    pub fn for_profile(&self, profile: u64) -> impl Iterator<Item = &Bookmark> {
        self.items.iter().filter(move |b| b.profile == profile)
    }

    /// Složky profilu `profile` (karta Záložky na startovací stránce).
    pub fn folders_for(&self, profile: u64) -> impl Iterator<Item = &Folder> {
        self.folders.iter().filter(move |f| f.profile == profile)
    }
}

impl BookmarkUi {
    /// Otevře správu záložek (v nastavení) na profilu `profile`.
    pub fn open_manager(&mut self, profile: u64) {
        self.show_manager = true;
        self.manager_profile = profile;
    }
}

fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut short: String = text.chars().take(max - 1).collect();
        short.push('…');
        short
    }
}

fn engine_name(engine: Engine) -> &'static str {
    match engine {
        Engine::Servo => "Servo",
        Engine::Blink => "Blink",
    }
}

/// Akce otevření záložky – se záchranou, když její profil mezitím zmizel
/// nebo Blink neběží.
fn open_action(bookmark: &Bookmark, profiles: &Profiles, cef_available: bool, new_tab: bool) -> Option<BookmarkAction> {
    let url = Url::parse(&bookmark.url).ok()?;
    let profile = if profiles.get(bookmark.profile).is_some() {
        bookmark.profile
    } else {
        DEFAULT_PROFILE
    };
    let engine = if bookmark.engine == Engine::Blink && !cef_available {
        Engine::Servo
    } else {
        bookmark.engine
    };
    Some(BookmarkAction::Open {
        url,
        profile,
        engine,
        experimental: bookmark.experimental,
        new_tab,
    })
}

/// Popisek pro najetí myší: adresa a jádro.
/// Popisek záložky: název, adresa, profil, jádro (a baňka).
fn hover_text(bookmark: &Bookmark, profiles: &Profiles, cef_available: bool) -> String {
    let mut text = String::new();
    if !bookmark.title.trim().is_empty() {
        text.push_str(bookmark.title.trim());
        text.push('\n');
    }
    text.push_str(&bookmark.url);
    let profile = profiles.get(bookmark.profile).map(|p| p.name.as_str()).unwrap_or(t("(smazaný profil)"));
    text.push_str("\n\n");
    text.push_str(&tr!("Profil: {profile}\nJádro: {engine}", profile = profile, engine = engine_name(bookmark.engine)));
    if bookmark.engine == Engine::Servo && bookmark.experimental {
        text.push_str(t(" · experimentální funkce (baňka)"));
    }
    if bookmark.engine == Engine::Blink && !cef_available {
        text.push('\n');
        text.push_str(t("Blink neběží – otevře se v Servu"));
    }
    text.push_str("\n\n");
    text.push_str(t("Prostřední tlačítko: otevřít v novém tabu"));
    text
}

/// Jedna záložka jako tlačítko (v liště nebo ve složce).
fn bookmark_button(
    ui: &mut egui::Ui,
    bookmark: &Bookmark,
    profiles: &Profiles,
    cef_available: bool,
    action: &mut Option<BookmarkAction>,
    state: &mut BookmarkUi,
    remove: &mut Option<u64>,
    show_profile: bool,
    favicons: &mut FaviconCache,
) {
    ui.push_id(bookmark.id, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            // V pohledu s více profily ukážeme, do kterého profilu záložka patří.
            if show_profile {
                if let Some(profile) = profiles.get(bookmark.profile) {
                    crate::profile_dot(ui, profile.color32());
                }
            }
            let favicon = favicons.get_or_fetch(ui.ctx(), &bookmark.url);
            crate::favicon_icon(ui, favicon);
            let title = if bookmark.title.trim().is_empty() {
                bookmark.url.as_str()
            } else {
                bookmark.title.as_str()
            };
            let response = ui
                .add(egui::Button::new(short(title, 28)).frame(false))
                .on_hover_text(hover_text(bookmark, profiles, cef_available));
            if response.hovered() {
                state.hovered = Some(bookmark.url.clone());
            }
            if bookmark.engine == Engine::Blink {
                crate::engine_icon(ui, Engine::Blink);
            }
            if response.clicked() {
                *action = open_action(bookmark, profiles, cef_available, false);
                ui.close();
            }
            if response.middle_clicked() {
                *action = open_action(bookmark, profiles, cef_available, true);
                ui.close();
            }
            response.context_menu(|ui| {
                if ui.button(t("Otevřít v novém tabu")).clicked() {
                    *action = open_action(bookmark, profiles, cef_available, true);
                    ui.close();
                }
                if ui.button(t("Upravit…")).clicked() {
                    state.editing = Some(bookmark.id);
                    ui.close();
                }
                if ui.button(t("Odebrat")).clicked() {
                    *remove = Some(bookmark.id);
                    ui.close();
                }
            });
        });
    });
}

/// Lišta záložek: záložky všech profilů pohledu `view` (u skupiny všech jejích profilů),
/// seřazené po profilech. `active_profile` = profil aktivního tabu (pro správu záložek).
/// Vrací `true`, když se záložky změnily.
#[allow(clippy::too_many_arguments)]
pub fn bar(
    ui: &mut egui::Ui,
    bookmarks: &mut Bookmarks,
    state: &mut BookmarkUi,
    profiles: &Profiles,
    view: View,
    active_profile: u64,
    cef_available: bool,
    favicons: &mut FaviconCache,
    action: &mut Option<BookmarkAction>,
) -> bool {
    let mut remove: Option<u64> = None;
    let view_profiles: Vec<u64> = profiles
        .all()
        .iter()
        .filter(|p| profiles.view_contains(view, p.id))
        .map(|p| p.id)
        .collect();
    let multi = view_profiles.len() > 1;
    state.hovered = None;
    ui.horizontal_wrapped(|ui| {
        let mut any = false;
        let mut first = true;
        for profile in &view_profiles {
            let folders: Vec<&Folder> = bookmarks.folders.iter().filter(|f| f.profile == *profile).collect();
            let items: Vec<&Bookmark> = bookmarks
                .items
                .iter()
                .filter(|b| b.profile == *profile && b.folder.is_none())
                .collect();
            if folders.is_empty() && items.is_empty() {
                continue;
            }
            any = true;
            // Oddělovač mezi profily.
            if multi && !first {
                ui.separator();
            }
            first = false;
            let color = profiles.get(*profile).map(|p| p.color32());
            // Složky jako nabídky.
            for folder in folders {
                let mut label = egui::RichText::new(format!("{}{}", crate::chrome::ICON_GAP, short(&folder.name, 20)));
                if let (true, Some(color)) = (multi, color) {
                    label = label.color(color);
                }
                let menu = ui.menu_button(label, |ui| {
                    let mut empty = true;
                    for bookmark in bookmarks.items.iter().filter(|b| b.folder == Some(folder.id)) {
                        empty = false;
                        bookmark_button(ui, bookmark, profiles, cef_available, action, state, &mut remove, false, favicons);
                    }
                    if empty {
                        ui.weak(t("(prázdná složka)"));
                    }
                });
                let rect = menu.response.rect;
                let left = rect.left() + ui.spacing().button_padding.x;
                crate::chrome::paint_leading_icon(ui, rect, left, crate::chrome::SmallIcon::Folder);
            }
            // Záložky přímo v liště.
            for bookmark in items {
                bookmark_button(ui, bookmark, profiles, cef_available, action, state, &mut remove, multi, favicons);
            }
        }
        if !any {
            ui.weak(t("Stránku přidáš do záložek profilu hvězdičkou vedle adresy."));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button(t("Správa záložek")).clicked() {
                state.show_manager = true;
                state.manager_profile = active_profile;
            }
        });
    });
    if let Some(id) = remove {
        bookmarks.remove(id);
        if state.editing == Some(id) {
            state.editing = None;
        }
        return true;
    }
    false
}

/// Panel záložek v boční liště: záložky profilů pohledu se složkami, s hledáním.
/// Vrací `true`, když se záložky změnily.
pub fn panel(
    ui: &mut egui::Ui,
    bookmarks: &mut Bookmarks,
    state: &mut BookmarkUi,
    profiles: &Profiles,
    view: View,
    active_profile: u64,
    cef_available: bool,
    favicons: &mut FaviconCache,
    action: &mut Option<BookmarkAction>,
) -> bool {
    let mut remove: Option<u64> = None;
    let view_profiles: Vec<u64> = profiles
        .all()
        .iter()
        .filter(|p| profiles.view_contains(view, p.id))
        .map(|p| p.id)
        .collect();
    let multi = view_profiles.len() > 1;
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.panel_filter)
                .hint_text(t("Hledat v záložkách"))
                .desired_width(ui.available_width() - 70.0),
        );
        if ui.small_button(t("Správa")).on_hover_text(t("Správa záložek")).clicked() {
            state.show_manager = true;
            state.manager_profile = active_profile;
        }
    });
    ui.add_space(4.0);
    let filter = state.panel_filter.trim().to_lowercase();
    let matches =
        |b: &Bookmark| filter.is_empty() || b.title.to_lowercase().contains(&filter) || b.url.to_lowercase().contains(&filter);
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let mut any = false;
        for profile in &view_profiles {
            let folders: Vec<Folder> = bookmarks.folders.iter().filter(|f| f.profile == *profile).cloned().collect();
            let root: Vec<Bookmark> = bookmarks
                .items
                .iter()
                .filter(|b| b.profile == *profile && b.folder.is_none() && matches(b))
                .cloned()
                .collect();
            let in_folder = |folder: u64| -> Vec<Bookmark> {
                bookmarks
                    .items
                    .iter()
                    .filter(|b| b.folder == Some(folder) && matches(b))
                    .cloned()
                    .collect()
            };
            let folder_items: Vec<(Folder, Vec<Bookmark>)> = folders
                .into_iter()
                .map(|f| {
                    let items = in_folder(f.id);
                    (f, items)
                })
                .filter(|(_, items)| filter.is_empty() || !items.is_empty())
                .collect();
            if root.is_empty() && folder_items.is_empty() {
                continue;
            }
            any = true;
            if multi {
                if let Some(p) = profiles.get(*profile) {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        crate::profile_dot(ui, p.color32());
                        ui.strong(&p.name);
                    });
                }
            }
            for (folder, items) in &folder_items {
                let header = egui::CollapsingHeader::new(format!("{}{}", crate::chrome::ICON_GAP, folder.name))
                    .id_salt(("panel_folder", folder.id));
                let header = if filter.is_empty() { header } else { header.open(Some(true)) };
                let shown = header.show(ui, |ui| {
                    if items.is_empty() {
                        ui.weak(t("(prázdná složka)"));
                    }
                    for bookmark in items {
                        bookmark_button(ui, bookmark, profiles, cef_available, action, state, &mut remove, false, favicons);
                    }
                });
                // Šipka rozbalení zabírá vlevo `icon_width`, za ní je mezera pro ikonu složky.
                let rect = shown.header_response.rect;
                let left = rect.left() + ui.spacing().icon_width + ui.spacing().icon_spacing;
                crate::chrome::paint_leading_icon(ui, rect, left, crate::chrome::SmallIcon::Folder);
            }
            for bookmark in &root {
                bookmark_button(ui, bookmark, profiles, cef_available, action, state, &mut remove, false, favicons);
            }
        }
        if !any {
            if filter.is_empty() {
                ui.weak(t("Stránku přidáš do záložek profilu hvězdičkou v adresním poli."));
            } else {
                ui.weak(t("Nic nenalezeno."));
            }
        }
    });
    if let Some(id) = remove {
        bookmarks.remove(id);
        if state.editing == Some(id) {
            state.editing = None;
        }
        return true;
    }
    false
}

/// Výběr profilu (přesun záložky do jiného profilu).
fn profile_combo(ui: &mut egui::Ui, id_salt: impl std::hash::Hash, value: &mut u64, profiles: &Profiles) -> bool {
    let selected = profiles
        .get(*value)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| t("(smazaný)").to_string());
    let mut changed = false;
    egui::ComboBox::from_id_salt(id_salt)
        .selected_text(selected)
        .show_ui(ui, |ui| {
            for profile in profiles.all() {
                changed |= ui.selectable_value(value, profile.id, &profile.name).changed();
            }
        });
    changed
}

fn engine_combo(ui: &mut egui::Ui, id_salt: impl std::hash::Hash, value: &mut Engine) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt(id_salt)
        .selected_text(engine_name(*value))
        .show_ui(ui, |ui| {
            changed |= ui.selectable_value(value, Engine::Servo, "Servo").changed();
            changed |= ui.selectable_value(value, Engine::Blink, "Blink").changed();
        });
    changed
}

/// Výběr složky (jen složky daného profilu).
fn folder_combo(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    value: &mut Option<u64>,
    folders: &[Folder],
    profile: u64,
) -> bool {
    let selected = value
        .and_then(|id| folders.iter().find(|f| f.id == id))
        .map(|f| f.name.clone())
        .unwrap_or_else(|| t("Lišta záložek").to_string());
    let mut changed = false;
    egui::ComboBox::from_id_salt(id_salt)
        .selected_text(selected)
        .show_ui(ui, |ui| {
            changed |= ui.selectable_value(value, None, t("Lišta záložek")).changed();
            for folder in folders.iter().filter(|f| f.profile == profile) {
                changed |= ui.selectable_value(value, Some(folder.id), &folder.name).changed();
            }
        });
    changed
}

/// Okno úprav jedné záložky. Vrací `true`, když se záložky změnily.
pub fn edit_window(
    ctx: &egui::Context,
    bookmarks: &mut Bookmarks,
    state: &mut BookmarkUi,
    profiles: &Profiles,
) -> bool {
    let Some(id) = state.editing else { return false };
    let folders = bookmarks.folders.clone();
    let Some(bookmark) = bookmarks.get_mut(id) else {
        state.editing = None;
        return false;
    };
    let mut changed = false;
    let mut open = true;
    let mut done = false;
    let mut remove = false;
    let mut start_folder = false;
    let mut cancel_folder = false;
    let mut create_folder: Option<String> = None;
    egui::Window::new(t("Záložka"))
        .id(egui::Id::new("telson_bookmark_edit"))
        // Dialogy a malá okna Telsonu jsou vždy uprostřed okna.
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            egui::Grid::new("bookmark_edit_grid")
                .num_columns(2)
                .spacing(egui::vec2(8.0, 6.0))
                .show(ui, |ui| {
                    ui.label(t("Název"));
                    changed |= ui
                        .add(egui::TextEdit::singleline(&mut bookmark.title).desired_width(320.0))
                        .changed();
                    ui.end_row();
                    ui.label(t("Adresa"));
                    changed |= ui
                        .add(egui::TextEdit::singleline(&mut bookmark.url).desired_width(320.0))
                        .changed();
                    ui.end_row();
                    ui.label(t("Profil"));
                    if profile_combo(ui, "edit_profile", &mut bookmark.profile, profiles) {
                        // Složky patří profilu – v novém profilu jde záložka do lišty.
                        bookmark.folder = None;
                        changed = true;
                    }
                    ui.end_row();
                    ui.label(t("Jádro"));
                    changed |= engine_combo(ui, "edit_engine", &mut bookmark.engine);
                    ui.end_row();
                    ui.label("");
                    changed |= ui
                        .add_enabled(
                            bookmark.engine == Engine::Servo,
                            egui::Checkbox::new(&mut bookmark.experimental, t("Experimentální funkce Serva (baňka)")),
                        )
                        .changed();
                    ui.end_row();
                    ui.label(t("Složka"));
                    ui.horizontal(|ui| match &mut state.new_folder {
                        // Zakládání nové složky přímo odsud.
                        Some(name) => {
                            let edit = ui.add(
                                egui::TextEdit::singleline(name)
                                    .hint_text(t("Název složky"))
                                    .desired_width(160.0),
                            );
                            edit.request_focus();
                            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if ui.button(t("Vytvořit")).clicked() || enter {
                                create_folder = Some(name.clone());
                            }
                            if ui.button(t("Zrušit")).clicked() {
                                cancel_folder = true;
                            }
                        },
                        None => {
                            changed |= folder_combo(
                                ui,
                                "edit_folder",
                                &mut bookmark.folder,
                                &folders,
                                bookmark.profile,
                            );
                            if ui.button(t("Nová složka…")).clicked() {
                                start_folder = true;
                            }
                        },
                    });
                    ui.end_row();
                });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(t("Hotovo")).clicked() {
                    done = true;
                }
                if ui.button(t("Odebrat záložku")).clicked() {
                    remove = true;
                }
                if ui.button(t("Správa záložek…")).clicked() {
                    state.show_manager = true;
                    state.manager_profile = bookmark.profile;
                    done = true;
                }
            });
        });
    if start_folder {
        state.new_folder = Some(String::new());
    }
    if cancel_folder {
        state.new_folder = None;
    }
    if let Some(name) = create_folder {
        // Nová složka a záložka rovnou do ní.
        let profile = bookmarks.get_mut(id).map(|b| b.profile).unwrap_or(DEFAULT_PROFILE);
        let folder = bookmarks.add_folder(&name, profile);
        if let Some(bookmark) = bookmarks.get_mut(id) {
            bookmark.folder = Some(folder);
        }
        state.new_folder = None;
        changed = true;
    }
    if remove {
        bookmarks.remove(id);
        changed = true;
        done = true;
    }
    if done || !open {
        state.editing = None;
        state.new_folder = None;
    }
    changed
}

/// Správa všech záložek a složek – stránka „Záložky“ v nastavení.
/// Vrací `true`, když se záložky změnily.
pub fn manager(
    ui: &mut egui::Ui,
    bookmarks: &mut Bookmarks,
    state: &mut BookmarkUi,
    profiles: &Profiles,
    cef_available: bool,
    action: &mut Option<BookmarkAction>,
) -> bool {
    let mut changed = false;
    let mut remove: Option<u64> = None;
    let mut remove_folder: Option<u64> = None;
    let mut move_by: Option<(u64, isize)> = None;
    let mut add_folder = false;

    // -- Profil, jehož záložky spravujeme --
    ui.add_space(18.0);
    ui.horizontal(|ui| {
        ui.label(t("Záložky profilu"));
        profile_combo(ui, "manager_profile", &mut state.manager_profile, profiles);
    });
    let profile = state.manager_profile;

    // -- Složky --
    settings_section(ui, t("Složky"));
    if !bookmarks.folders.iter().any(|f| f.profile == profile) {
        ui.weak(t("Žádné složky. Složka se v liště záložek ukáže jako nabídka."));
    }
    for folder in bookmarks.folders.iter_mut().filter(|f| f.profile == profile) {
        ui.push_id(("folder", folder.id), |ui| {
            ui.horizontal(|ui| {
                crate::chrome::small_icon(ui, crate::chrome::SmallIcon::Folder);
                changed |= ui
                    .add(egui::TextEdit::singleline(&mut folder.name).desired_width(260.0))
                    .changed();
                if ui
                    .small_button(t("Smazat"))
                    .on_hover_text(t("Záložky ze složky se přesunou přímo do lišty"))
                    .clicked()
                {
                    remove_folder = Some(folder.id);
                }
            });
        });
    }
    ui.add_space(4.0);
    if ui.button(t("Nová složka")).clicked() {
        add_folder = true;
    }

    // -- Záložky --
    settings_section(ui, t("Záložky"));
    ui.add(
        egui::TextEdit::singleline(&mut state.filter)
            .hint_text(t("Hledat v názvu nebo adrese"))
            .desired_width(320.0),
    );
    ui.add_space(8.0);
    let filter = state.filter.to_lowercase();
    let folders = bookmarks.folders.clone();
    // Pořadí v rámci profilu: první a poslední záložka profilu (pro šipky).
    let profile_ids: Vec<u64> = bookmarks
        .items
        .iter()
        .filter(|b| b.profile == profile)
        .map(|b| b.id)
        .collect();
    let first = profile_ids.first().copied();
    let last = profile_ids.last().copied();

    // Řádky jen ke čtení; Upravit nebo dvojklik přepne řádek na úpravu přímo v tabulce.
    // Pevné sloupce jsou úzké, název a adresa si rozdělí zbytek šířky.
    const ROW_HEIGHT: f32 = 28.0;
    const GAP: f32 = 10.0;
    const ARROWS: f32 = 52.0;
    const ENGINE: f32 = 90.0;
    const FOLDER: f32 = 130.0;
    const BUTTONS: f32 = 190.0;
    let width = ui.available_width();
    let free = (width - ARROWS - ENGINE - FOLDER - BUTTONS - GAP * 6.0).max(260.0);
    let title_width = (free * 0.4).floor();
    let url_width = free - title_width;

    // Buňka pevné šířky s textem zkráceným „…“ (celý text ukáže najetí myší).
    let cell = |ui: &mut egui::Ui, width: f32, text: egui::RichText| {
        ui.allocate_ui_with_layout(
            egui::vec2(width, ROW_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_width(width);
                ui.add(egui::Label::new(text).truncate().selectable(false));
            },
        );
    };
    let row_ui = |ui: &mut egui::Ui, rect: egui::Rect| {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(egui::vec2(6.0, 0.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        child.spacing_mut().item_spacing.x = GAP;
        child
    };

    // Záhlaví.
    let (header, _) = ui.allocate_exact_size(egui::vec2(width, ROW_HEIGHT), egui::Sense::hover());
    {
        let mut row = row_ui(ui, header);
        row.add_space(ARROWS);
        cell(&mut row, title_width, egui::RichText::new(t("Název")).strong());
        cell(&mut row, url_width, egui::RichText::new(t("Adresa")).strong());
        cell(&mut row, ENGINE, egui::RichText::new(t("Jádro")).strong());
        cell(&mut row, FOLDER, egui::RichText::new(t("Složka")).strong());
    }

    let stripe = ui.visuals().faint_bg_color;
    let hover = ui.visuals().widgets.hovered.weak_bg_fill;
    let editing_id = state.manager_edit.as_ref().map(|b| b.id);
    let mut start_edit: Option<u64> = None;
    let mut finish_edit = false;
    let mut cancel_edit = false;
    let mut move_to_profile: Option<(u64, u64)> = None;
    let mut index = 0usize;
    for bookmark in bookmarks.items.iter_mut().filter(|b| b.profile == profile) {
        let id = bookmark.id;
        let editing = editing_id == Some(id);
        // Upravovaný řádek filtr neschová, i když se mu změní název.
        if !editing
            && !filter.is_empty()
            && !bookmark.title.to_lowercase().contains(&filter)
            && !bookmark.url.to_lowercase().contains(&filter)
        {
            continue;
        }
        // Pozadí řádku se registruje první, tlačítka v řádku tak mají přednost.
        let (rect, response) = ui.allocate_exact_size(egui::vec2(width, ROW_HEIGHT), egui::Sense::click());
        if editing {
            ui.painter().rect_filled(rect, 4.0, ui.visuals().selection.bg_fill.gamma_multiply(0.35));
        } else if ui.rect_contains_pointer(rect) {
            ui.painter().rect_filled(rect, 4.0, hover);
        } else if index % 2 == 1 {
            ui.painter().rect_filled(rect, 4.0, stripe);
        }
        index += 1;
        if response.double_clicked() && !editing {
            start_edit = Some(id);
        }
        response.context_menu(|ui| {
            if ui.button(t("Upravit")).clicked() {
                start_edit = Some(id);
                ui.close();
            }
            if ui.button(t("Otevřít v novém tabu")).clicked() {
                *action = open_action(bookmark, profiles, cef_available, true);
                ui.close();
            }
            ui.menu_button(t("Přesunout do profilu"), |ui| {
                for other in profiles.all().iter().filter(|p| p.id != bookmark.profile) {
                    if ui.button(&other.name).clicked() {
                        move_to_profile = Some((id, other.id));
                        ui.close();
                    }
                }
            });
            ui.separator();
            if ui.button(t("Smazat")).clicked() {
                remove = Some(id);
                ui.close();
            }
        });

        let mut row = row_ui(ui, rect);
        row.push_id(id, |row| {
            row.allocate_ui_with_layout(
                egui::vec2(ARROWS, ROW_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.set_width(ARROWS);
                    let size = egui::vec2(24.0, 20.0);
                    let up = crate::chrome::SmallIcon::ArrowUp;
                    if crate::chrome::small_icon_button_sized(ui, up, size, false, first != Some(id))
                        .on_hover_text(t("Posunout nahoru"))
                        .clicked()
                    {
                        move_by = Some((id, -1));
                    }
                    let down = crate::chrome::SmallIcon::ArrowDown;
                    if crate::chrome::small_icon_button_sized(ui, down, size, false, last != Some(id))
                        .on_hover_text(t("Posunout dolů"))
                        .clicked()
                    {
                        move_by = Some((id, 1));
                    }
                },
            );

            if editing {
                // -- Úprava přímo v řádku --
                let edit_cell = |ui: &mut egui::Ui, width: f32, text: &mut String, focus: bool| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, ROW_HEIGHT),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(width);
                            let edit = ui.add(egui::TextEdit::singleline(text).desired_width(width));
                            if focus {
                                edit.request_focus();
                            }
                            edit.changed()
                        },
                    )
                    .inner
                };
                let focus = std::mem::take(&mut state.manager_focus);
                changed |= edit_cell(row, title_width, &mut bookmark.title, focus);
                changed |= edit_cell(row, url_width, &mut bookmark.url, false);
                // Jádro a baňka v jednom výběru.
                row.spacing_mut().combo_width = ENGINE;
                let current = match (bookmark.engine, bookmark.experimental) {
                    (Engine::Servo, true) => t("Servo (baňka)"),
                    (engine, _) => engine_name(engine),
                };
                egui::ComboBox::from_id_salt("engine").selected_text(current).show_ui(row, |ui| {
                    for (engine, experimental, label) in [
                        (Engine::Servo, false, "Servo"),
                        (Engine::Servo, true, t("Servo (baňka)")),
                        (Engine::Blink, false, "Blink"),
                    ] {
                        let selected = bookmark.engine == engine && bookmark.experimental == experimental;
                        if ui.selectable_label(selected, label).clicked() && !selected {
                            bookmark.engine = engine;
                            bookmark.experimental = experimental;
                            changed = true;
                        }
                    }
                });
                row.spacing_mut().combo_width = FOLDER;
                changed |= folder_combo(row, "folder", &mut bookmark.folder, &folders, bookmark.profile);
                if row.small_button(t("Hotovo")).on_hover_text("Enter").clicked() {
                    finish_edit = true;
                }
                if row.small_button(t("Zrušit")).on_hover_text(t("Esc – vrátí původní hodnoty")).clicked() {
                    cancel_edit = true;
                }
            } else {
                let title = if bookmark.title.is_empty() { bookmark.url.as_str() } else { bookmark.title.as_str() };
                cell(row, title_width, egui::RichText::new(title));
                cell(row, url_width, egui::RichText::new(&bookmark.url).weak());
                let engine = match (bookmark.engine, bookmark.experimental) {
                    (Engine::Servo, true) => t("Servo (baňka)"),
                    (engine, _) => engine_name(engine),
                };
                cell(row, ENGINE, egui::RichText::new(engine));
                let folder = bookmark
                    .folder
                    .and_then(|f| folders.iter().find(|folder| folder.id == f))
                    .map(|f| f.name.as_str())
                    .unwrap_or(t("Lišta záložek"));
                cell(row, FOLDER, egui::RichText::new(folder));
                if row.small_button(t("Upravit")).on_hover_text(t("Nebo dvojklik na řádek")).clicked() {
                    start_edit = Some(id);
                }
                if row.small_button(t("Otevřít")).clicked() {
                    *action = open_action(bookmark, profiles, cef_available, true);
                }
                if row.small_button(t("Smazat")).clicked() {
                    remove = Some(id);
                }
            }
        });
    }

    // Enter úpravu potvrdí, Esc ji zruší.
    if editing_id.is_some() {
        let (enter, escape) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
        finish_edit |= enter;
        cancel_edit |= escape;
    }
    if cancel_edit {
        if let Some(backup) = state.manager_edit.take() {
            if let Some(bookmark) = bookmarks.get_mut(backup.id) {
                *bookmark = backup;
                changed = true;
            }
        }
    } else if finish_edit {
        state.manager_edit = None;
    }
    // Jiný řádek do úprav – změny předchozího už jsou uložené.
    if let Some(id) = start_edit {
        state.manager_edit = bookmarks.items.iter().find(|b| b.id == id).cloned();
        state.manager_focus = true;
    }
    if let Some((id, target)) = move_to_profile {
        if let Some(bookmark) = bookmarks.get_mut(id) {
            // Složky patří profilu – v novém profilu jde záložka do lišty.
            bookmark.profile = target;
            bookmark.folder = None;
            changed = true;
        }
        if editing_id == Some(id) {
            state.manager_edit = None;
        }
    }
    if profile_ids.is_empty() {
        ui.weak(t("Tento profil zatím nemá žádné záložky. Přidáš je hvězdičkou vedle adresy."));
    }

    if add_folder {
        bookmarks.add_folder("", state.manager_profile);
        changed = true;
    }
    if let Some(id) = remove_folder {
        bookmarks.remove_folder(id);
        changed = true;
    }
    if let Some(id) = remove {
        bookmarks.remove(id);
        if state.editing == Some(id) {
            state.editing = None;
        }
        if state.manager_edit.as_ref().is_some_and(|b| b.id == id) {
            state.manager_edit = None;
        }
        changed = true;
    }
    if let Some((id, delta)) = move_by {
        bookmarks.move_by(id, delta);
        changed = true;
    }
    changed
}

/// Nadpis oddílu ve stylu stránek nastavení.
fn settings_section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(18.0);
    ui.label(egui::RichText::new(title.to_uppercase()).strong().size(14.5));
    ui.separator();
    ui.add_space(6.0);
}

/// Hvězdička vedle adresního řádku: plná, když je stránka v záložkách.
/// (Znaky ☆/★ v písmu egui nemusí být, proto ji kreslíme.)
pub fn star_button(filled: bool) -> impl egui::Widget {
    move |ui: &mut egui::Ui| {
        let size = egui::vec2(ui.spacing().interact_size.y, ui.spacing().interact_size.y);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        let visuals = ui.style().interact(&response);
        ui.painter().rect(
            rect,
            visuals.corner_radius,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
            egui::StrokeKind::Inside,
        );
        let center = rect.center();
        let outer = rect.height() * 0.36;
        let inner = outer * 0.45;
        let points: Vec<egui::Pos2> = (0..10)
            .map(|i| {
                let angle = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                let radius = if i % 2 == 0 { outer } else { inner };
                center + egui::vec2(angle.cos() * radius, angle.sin() * radius)
            })
            .collect();
        if filled {
            let gold = egui::Color32::from_rgb(0xf0, 0xbe, 0x28);
            // Hvězda není konvexní: vnitřní pětiúhelník + pět cípů.
            let pentagon: Vec<egui::Pos2> = points.iter().skip(1).step_by(2).copied().collect();
            ui.painter().add(egui::Shape::convex_polygon(pentagon, gold, egui::Stroke::NONE));
            for k in 0..5 {
                let tip = points[2 * k];
                let left = points[(2 * k + 9) % 10];
                let right = points[2 * k + 1];
                ui.painter().add(egui::Shape::convex_polygon(
                    vec![left, tip, right],
                    gold,
                    egui::Stroke::NONE,
                ));
            }
        } else {
            ui.painter()
                .add(egui::Shape::closed_line(points, egui::Stroke::new(1.3_f32, visuals.fg_stroke.color)));
        }
        response
    }
}
