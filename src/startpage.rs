//! Startovací stránka Telsonu (`telson:start`) – kreslí ji Telson sám v egui.
//!
//! **Každý pohled má vlastní startovací stránku**: každý profil, každá skupina
//! i „všechny profily“. Stránka ukazuje tu, která patří aktuálnímu pohledu.
//!
//! Shora dolů:
//! 1. přepínání pohledů (profily a skupiny),
//! 2. zkratky (rychlé volby) s ikonami – odkazy s profilem a jádrem,
//! 3. vyhledávání (lze vypnout v nastavení),
//! 4. karty (`cards.rs`: Datum, Rychlé poznámky…) – každý pohled vlastní,
//! 5. tlačítka „+ Zkratka“ a „+ Karta“.
//!
//! Co se ukazuje (zkratky / karty / obojí) je volba celého prohlížeče (`StartContent`).
//!
//! Rychlé volby se ukládají do `~/.local/share/telson/startovni.json`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::Engine;
use crate::backgrounds::{self, Background, BgKind, DailySource};
use crate::cards::{self, Card, CardsUi, NewCard};
use crate::favicons::FaviconCache;
use crate::bookmarks::Bookmarks;
use crate::downloads::Downloads;
use crate::history::History;
use crate::i18n::t;
use crate::notes::Notes;
use crate::profiles::{DEFAULT_PROFILE, Profiles, View};

/// Adresa startovací stránky (do adresního řádku i jako domovská stránka).
pub const START_PAGE_URL: &str = "telson:start";

/// Je to adresa startovací stránky?
pub fn is_start_page(url: &Url) -> bool {
    url.as_str() == START_PAGE_URL
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QuickLink {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub profile: u64,
    pub engine: Engine,
    /// Experimentální funkce Serva (baňka) pro tuto stránku.
    #[serde(default)]
    pub experimental: bool,
}

/// Startovací stránka jednoho pohledu.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Page {
    owner: View,
    #[serde(default)]
    links: Vec<QuickLink>,
    /// Pozadí stránky (krok79) – každý pohled vlastní.
    #[serde(default)]
    background: Background,
    /// Karty (krok81) – každý pohled vlastní.
    #[serde(default)]
    cards: Vec<Card>,
}

/// Rychlá volba v okně úprav.
#[derive(Clone)]
struct Editing {
    owner: View,
    link: QuickLink,
    is_new: bool,
}

#[derive(Default, Serialize, Deserialize)]
pub struct StartPages {
    #[serde(default)]
    pages: Vec<Page>,
    #[serde(default)]
    next_id: u64,
    #[serde(skip)]
    editing: Option<Editing>,
    #[serde(skip)]
    search: String,
    /// Vyhledávač vybraný jen pro příští hledání (šablona); `None` = výchozí profilu.
    #[serde(skip)]
    search_once: Option<String>,
    /// Archiv starších obrázků dne – platí pro celý prohlížeč.
    #[serde(default)]
    archive: backgrounds::ArchiveKeep,
    /// Adresa zkratky pod myší (pro stavový řádek).
    #[serde(skip)]
    pub hovered: Option<String>,
    /// Stav karet v rozhraní (rozepsané a upravované poznámky).
    #[serde(skip)]
    cards_ui: CardsUi,
}

/// Co ukazovat na startovací stránce (Nastavení › Startovací stránka; celý prohlížeč).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StartContent {
    #[default]
    Both,
    Links,
    Cards,
}

impl StartContent {
    pub const ALL: [StartContent; 3] = [StartContent::Both, StartContent::Links, StartContent::Cards];

    pub fn name(self) -> &'static str {
        match self {
            StartContent::Both => t("Zkratky i karty"),
            StartContent::Links => t("Jen zkratky"),
            StartContent::Cards => t("Jen karty"),
        }
    }

    fn links(self) -> bool {
        self != StartContent::Cards
    }

    fn cards(self) -> bool {
        self != StartContent::Links
    }
}

/// Jak vypadají zkratky na startovací stránce (Nastavení › Startovací stránka).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TileStyle {
    /// Velká ikona a název pod ní.
    #[default]
    IconText,
    /// Tableta: ikona vlevo, vpravo název a adresa.
    Tablet,
    /// Jen název (bez ikony).
    Text,
    /// Jen ikona (název v popisku po najetí myší).
    Icon,
}

impl TileStyle {
    pub const ALL: [TileStyle; 4] = [TileStyle::IconText, TileStyle::Tablet, TileStyle::Text, TileStyle::Icon];

    pub fn name(self) -> &'static str {
        match self {
            TileStyle::IconText => t("Ikona s názvem"),
            TileStyle::Tablet => t("Tableta (ikona, název a adresa)"),
            TileStyle::Text => t("Jen text"),
            TileStyle::Icon => t("Jen ikona (bez textu)"),
        }
    }

    /// Velikost zkratky.
    fn size(self) -> egui::Vec2 {
        match self {
            TileStyle::IconText => egui::vec2(104.0, 100.0),
            TileStyle::Tablet => egui::vec2(220.0, 60.0),
            TileStyle::Text => egui::vec2(160.0, 38.0),
            TileStyle::Icon => egui::vec2(72.0, 72.0),
        }
    }
}

/// Co uživatel na startovací stránce udělal (provede se po vykreslení).
pub enum StartAction {
    SwitchView(View),
    Open {
        url: Url,
        profile: u64,
        engine: Engine,
        experimental: bool,
        new_tab: bool,
    },
    /// Hledat (nebo otevřít adresu) v tomto tabu.
    Search(String),
    /// Jednorázově hledat jiným vyhledávačem (šablona s `%s`).
    SearchWith(String, String),
}

fn store_path() -> PathBuf {
    crate::profiles::data_dir().join("startovni.json")
}

impl StartPages {
    pub fn load() -> Self {
        let mut pages: StartPages = std::fs::read(store_path())
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        let max_id = pages
            .pages
            .iter()
            .flat_map(|p| p.links.iter().map(|l| l.id).chain(p.cards.iter().map(|c| c.id)))
            .max()
            .unwrap_or(0);
        pages.next_id = pages.next_id.max(max_id + 1);
        pages
    }

    /// Uloží stránky trvalých profilů a skupin (dočasné profily zmizí i se svými).
    pub fn save(&self, profiles: &Profiles) {
        let persistent = |profile: u64| profiles.get(profile).is_some_and(|p| !p.temporary);
        let stored = StartPages {
            pages: self
                .pages
                .iter()
                .filter(|page| match page.owner {
                    View::Profile(id) => persistent(id),
                    _ => true,
                })
                .map(|page| Page {
                    owner: page.owner,
                    links: page.links.iter().filter(|l| persistent(l.profile)).cloned().collect(),
                    background: page.background.clone(),
                    cards: page
                        .cards
                        .iter()
                        .filter(|c| c.profile().is_none_or(persistent))
                        .cloned()
                        .collect(),
                })
                .collect(),
            next_id: self.next_id,
            editing: None,
            search: String::new(),
            search_once: None,
            archive: self.archive,
            hovered: None,
            cards_ui: CardsUi::default(),
        };
        let path = store_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match serde_json::to_vec_pretty(&stored) {
            Ok(data) => {
                if let Err(error) = std::fs::write(&path, data) {
                    eprintln!("Telson: startovací stránky se nepodařilo uložit: {error}");
                }
            },
            Err(error) => eprintln!("Telson: startovací stránky nejde uložit: {error}"),
        }
    }

    /// Profil byl smazán – zmizí jeho stránka i rychlé volby do něj.
    pub fn remove_profile(&mut self, profile: u64) {
        self.pages.retain(|p| p.owner != View::Profile(profile));
        for page in &mut self.pages {
            page.links.retain(|l| l.profile != profile);
            page.cards.retain(|c| c.profile() != Some(profile));
        }
    }

    /// Skupina byla smazána – zmizí její stránka.
    pub fn remove_group(&mut self, group: u64) {
        self.pages.retain(|p| p.owner != View::Group(group));
    }

    fn links(&self, owner: View) -> &[QuickLink] {
        self.pages
            .iter()
            .find(|p| p.owner == owner)
            .map(|p| p.links.as_slice())
            .unwrap_or(&[])
    }

    /// Pozadí stránky pohledu.
    fn background(&self, owner: View) -> Background {
        self.pages
            .iter()
            .find(|p| p.owner == owner)
            .map(|p| p.background.clone())
            .unwrap_or_default()
    }

    fn page_mut(&mut self, owner: View) -> &mut Page {
        if let Some(index) = self.pages.iter().position(|p| p.owner == owner) {
            return &mut self.pages[index];
        }
        self.pages.push(Page {
            owner,
            links: Vec::new(),
            background: Background::default(),
            cards: Vec::new(),
        });
        self.pages.last_mut().expect("právě přidaná stránka")
    }

    fn new_id(&mut self) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        id
    }
}

/// Řada vystředěná podle své skutečné šířky (změří se v minulém snímku, uloží v paměti egui).
fn centered_row<R>(ui: &mut egui::Ui, id: &str, wrap: bool, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let key = egui::Id::new(("telson_start_row", id));
    let measured: egui::Vec2 = ui.ctx().data(|d| d.get_temp(key)).unwrap_or(egui::vec2(0.0, 26.0));
    let left = ui.cursor().left();
    let width = ui.available_width();
    let offset = ((width - measured.x) / 2.0).max(0.0).floor();
    // Výška podle minulého snímku: prvky se vystředí svisle jen v řadě, ne v celé ploše.
    let rect = egui::Rect::from_min_size(
        egui::pos2(left + offset, ui.cursor().top()),
        egui::vec2(width - offset, measured.y.max(1.0)),
    );
    let layout = egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(wrap);
    let inner = ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(layout), add);
    let used = inner.response.rect.size();
    // Když se řada zalomí, je široká jako celá plocha – pak začíná vlevo.
    let used_x = if used.x > width - offset - 1.0 && offset > 0.0 { width } else { used.x };
    let used = egui::vec2(used_x, used.y);
    if (used - measured).length() > 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(key, used));
        ui.ctx().request_repaint();
    }
    inner.inner
}

/// Profily, do kterých smí vést rychlé volby stránky daného pohledu.
fn owner_profiles(profiles: &Profiles, owner: View) -> Vec<u64> {
    profiles
        .all()
        .iter()
        .filter(|p| profiles.view_contains(owner, p.id))
        .map(|p| p.id)
        .collect()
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

/// Přepínač pohledu nahoře (jako záložky skupin rychlých voleb ve Vivaldi).
/// Popisek skupiny: profily, které do ní patří.
fn group_members(ui: &mut egui::Ui, profiles: &Profiles, members: &[u64]) {
    ui.weak(t("Profily ve skupině:"));
    for profile in members.iter().filter_map(|id| profiles.get(*id)) {
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().circle_filled(dot.center(), 4.0, profile.color32());
            ui.label(profile.name.as_str());
        });
    }
}

fn view_pill(ui: &mut egui::Ui, label: &str, color: Option<egui::Color32>, selected: bool, enabled: bool) -> egui::Response {
    let mut text = egui::RichText::new(label);
    if let (Some(color), false) = (color, selected) {
        text = text.color(color);
    }
    let mut button = egui::Button::new(text).selected(selected).min_size(egui::vec2(0.0, 26.0));
    if let (Some(color), true) = (color, selected) {
        button = button.fill(color.gamma_multiply(0.55)).stroke(egui::Stroke::new(1.0_f32, color));
    }
    ui.add_enabled(enabled, button)
}

/// Ikona stránky do `rect` (bez ikony první písmeno názvu).
pub(crate) fn paint_favicon(painter: &egui::Painter, rect: egui::Rect, favicon: Option<egui::TextureId>, title: &str, color: egui::Color32) {
    match favicon {
        Some(id) => {
            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            painter.image(id, rect, uv, egui::Color32::WHITE);
        },
        None => {
            let letter = title
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "?".to_string());
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                letter,
                egui::FontId::proportional(rect.height() * 0.8),
                color,
            );
        },
    }
}

/// Zkratka podle zvoleného vzhledu.
fn link_tile(
    ui: &mut egui::Ui,
    link: &QuickLink,
    profiles: &Profiles,
    favicons: &mut FaviconCache,
    show_profile: bool,
    style: TileStyle,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(style.size(), egui::Sense::click());
    let visuals = ui.style().interact(&response).clone();
    let weak = ui.visuals().weak_text_color();
    let card_fill = ui.visuals().faint_bg_color;
    let fill = if response.hovered() { visuals.weak_bg_fill } else { card_fill };
    let favicon = favicons.get_or_fetch(ui.ctx(), &link.url);
    let painter = ui.painter();
    let title = if link.title.trim().is_empty() { link.url.as_str() } else { link.title.as_str() };
    let text_color = visuals.text_color();

    // Plocha, do jejíchž rohů patří tečka profilu a značka Blinku.
    let card = match style {
        TileStyle::IconText => {
            let icon_rect = egui::Rect::from_center_size(
                egui::pos2(rect.center().x, rect.top() + 8.0 + 28.0),
                egui::vec2(56.0, 56.0),
            );
            painter.rect(icon_rect, 10.0, fill, visuals.bg_stroke, egui::StrokeKind::Inside);
            let inner = egui::Rect::from_center_size(icon_rect.center(), egui::vec2(30.0, 30.0));
            paint_favicon(painter, inner, favicon, title, weak);
            painter.text(
                egui::pos2(rect.center().x, icon_rect.bottom() + 8.0),
                egui::Align2::CENTER_TOP,
                short(title, 15),
                egui::FontId::proportional(12.5),
                text_color,
            );
            icon_rect
        },
        TileStyle::Icon => {
            let icon_rect = rect.shrink(4.0);
            painter.rect(icon_rect, 12.0, fill, visuals.bg_stroke, egui::StrokeKind::Inside);
            let inner = egui::Rect::from_center_size(icon_rect.center(), egui::vec2(34.0, 34.0));
            paint_favicon(painter, inner, favicon, title, weak);
            icon_rect
        },
        TileStyle::Tablet => {
            painter.rect(rect, 10.0, fill, visuals.bg_stroke, egui::StrokeKind::Inside);
            let inner = egui::Rect::from_center_size(
                egui::pos2(rect.left() + 30.0, rect.center().y),
                egui::vec2(28.0, 28.0),
            );
            paint_favicon(painter, inner, favicon, title, weak);
            let host = Url::parse(&link.url)
                .ok()
                .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
                .unwrap_or_default();
            let x = rect.left() + 54.0;
            painter.text(
                egui::pos2(x, rect.center().y - 2.0),
                egui::Align2::LEFT_BOTTOM,
                short(title, 22),
                egui::FontId::proportional(13.5),
                text_color,
            );
            painter.text(
                egui::pos2(x, rect.center().y + 2.0),
                egui::Align2::LEFT_TOP,
                short(&host, 26),
                egui::FontId::proportional(11.5),
                weak,
            );
            rect
        },
        TileStyle::Text => {
            painter.rect(rect, 8.0, fill, visuals.bg_stroke, egui::StrokeKind::Inside);
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                short(title, 20),
                egui::FontId::proportional(13.5),
                text_color,
            );
            rect
        },
    };
    // Profil (u pohledu s více profily) a Blink.
    if show_profile {
        if let Some(profile) = profiles.get(link.profile) {
            painter.circle_filled(card.left_top() + egui::vec2(8.0, 8.0), 4.0, profile.color32());
        }
    }
    if link.engine == Engine::Blink {
        let icon = egui::Rect::from_center_size(card.right_top() + egui::vec2(-9.0, 9.0), egui::vec2(12.0, 12.0));
        crate::paint_engine_icon(painter, icon, Engine::Blink, true);
    }

    // Adresa je ve stavovém řádku; popisek ukáže název, profil a jádro.
    let profile_name = profiles.get(link.profile).map(|p| p.name.clone()).unwrap_or_default();
    let engine_name = match link.engine {
        Engine::Servo => "Servo",
        Engine::Blink => "Blink",
    };
    response.on_hover_text(tr!(
        "{title}\nProfil: {profile} · Jádro: {engine}\n\nProstřední tlačítko: nový tab",
        title = title,
        profile = profile_name,
        engine = engine_name
    ))
}

/// Vykreslí startovací stránku pohledu `view` do `rect`.
/// `changed` = rychlé volby se změnily (uložit).
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    pages: &mut StartPages,
    profiles: &Profiles,
    favicons: &mut FaviconCache,
    notes: &mut Notes,
    bookmarks: &Bookmarks,
    history: &History,
    downloads: &Downloads,
    view: View,
    cef_available: bool,
    show_search: bool,
    search_name: &str,
    search_template: &str,
    style: TileStyle,
    content: StartContent,
    card_transparency: u8,
    changed: &mut bool,
) -> Option<StartAction> {
    let mut action: Option<StartAction> = None;
    // Akce z karet (otevřít záložku z karty Záložky).
    let mut card_action: Option<StartAction> = None;
    let mut hovered: Option<String> = None;
    backgrounds::set_archive_keep(pages.archive);
    // Nepoužívané obrázky dne do archivu (sama hlídá, aby běžela nejvýš jednou za 10 min).
    backgrounds::cleanup_unused(pages.pages.iter().filter_map(|p| backgrounds::daily_slug(&p.background)).collect());
    let tile = style.size();
    let background = pages.background(view);
    if let Some(link) = backgrounds::paint(ui, rect, &background) {
        action = Some(StartAction::Search(link));
    }
    let multi = profiles.all().iter().filter(|p| profiles.view_contains(view, p.id)).count() > 1;

    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(16.0)));
    if background.kind != BgKind::Theme {
        // Na obrázku / barvě: zkratky a karty s (skoro) neprůhledným podkladem, ať jsou čitelné.
        let panel = child.visuals().panel_fill;
        let opacity = 1.0 - f32::from(card_transparency.min(100)) / 100.0;
        child.visuals_mut().faint_bg_color = panel.gamma_multiply(opacity);
    }
    egui::ScrollArea::vertical()
        .id_salt("telson_start_page")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            let width = ui.available_width();

            // ---- 1. Přepínač pohledů ----
            ui.add_space(8.0);
            let pills: Vec<(View, String, Option<egui::Color32>, bool)> = std::iter::once((
                View::All,
                t("Všechny profily").to_string(),
                None,
                true,
            ))
            .chain(profiles.all().iter().map(|p| {
                let name = if p.temporary { tr!("{name} (dočasný)", name = p.name) } else { p.name.clone() };
                (View::Profile(p.id), name, Some(p.color32()), true)
            }))
            .chain(profiles.groups().iter().map(|g| {
                (View::Group(g.id), tr!("{name} · skupina", name = g.name), Some(g.color32()), !g.members.is_empty())
            }))
            .collect();
            centered_row(ui, "pills", true, |ui| {
                for (pill_view, name, color, enabled) in &pills {
                    let mut response = view_pill(ui, name, *color, view == *pill_view, *enabled)
                        .on_disabled_hover_text(t("Skupina zatím nemá žádné profily"));
                    // Skupina: po najetí myší ukázat její profily (barevná tečka + název).
                    if let View::Group(id) = pill_view
                        && let Some(group) = profiles.group(*id)
                        && !group.members.is_empty()
                    {
                        response = response.on_hover_ui(|ui| group_members(ui, profiles, &group.members));
                    }
                    if response.clicked() {
                        action = Some(StartAction::SwitchView(*pill_view));
                    }
                }
            });

            ui.add_space(36.0);

            // ---- 2. Rychlé volby (mřížka s ikonami) ----
            let links: Vec<QuickLink> = if content.links() { pages.links(view).to_vec() } else { Vec::new() };
            let mut remove: Option<u64> = None;
            let gap = 8.0;
            let columns = (((width.min(960.0)) + gap) / (tile.x + gap)).floor().max(1.0) as usize;
            for (row, chunk) in links.chunks(columns).enumerate() {
                centered_row(ui, &format!("tiles{row}"), false, |ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for link in chunk {
                        let response = link_tile(ui, link, profiles, favicons, multi, style);
                        if response.hovered() {
                            hovered = Some(link.url.clone());
                        }
                        let open = |new_tab: bool| {
                            Url::parse(&link.url).ok().map(|url| StartAction::Open {
                                url,
                                profile: if profiles.get(link.profile).is_some() {
                                    link.profile
                                } else {
                                    DEFAULT_PROFILE
                                },
                                engine: if link.engine == Engine::Blink && !cef_available {
                                    Engine::Servo
                                } else {
                                    link.engine
                                },
                                experimental: link.experimental,
                                new_tab,
                            })
                        };
                        if response.clicked() {
                            action = open(false);
                        }
                        if response.middle_clicked() {
                            action = open(true);
                        }
                        response.context_menu(|ui| {
                            if ui.button(t("Otevřít v novém tabu")).clicked() {
                                action = open(true);
                                ui.close();
                            }
                            if ui.button(t("Upravit…")).clicked() {
                                pages.editing = Some(Editing {
                                    owner: view,
                                    link: link.clone(),
                                    is_new: false,
                                });
                                ui.close();
                            }
                            if ui.button(t("Odebrat")).clicked() {
                                remove = Some(link.id);
                                ui.close();
                            }
                        });
                    }
                });
                ui.add_space(gap);
            }
            if links.is_empty() && content.links() {
                ui.vertical_centered(|ui| {
                    ui.weak(t("Tento pohled zatím nemá žádné zkratky – přidáš je tlačítkem „+ Zkratka“ dole."));
                });
            }
            if let Some(id) = remove {
                pages.page_mut(view).links.retain(|l| l.id != id);
                *changed = true;
            }

            if content.links() {
                ui.add_space(36.0);
            }

            // ---- 3. Vyhledávání ----
            if show_search {
                let card_width = 560.0_f32.min(width);
                centered_row(ui, "search", false, |ui| {
                    egui::Frame::group(ui.style())
                        .fill(ui.visuals().faint_bg_color)
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(card_width - 26.0);
                            ui.vertical(|ui| {
                                // Jednorázově vybraný vyhledávač (ikona vlevo), jinak výchozí profilu.
                                let template = pages.search_once.clone().unwrap_or_else(|| search_template.to_string());
                                let name = if pages.search_once.is_some() {
                                    crate::settings::search_name(&template)
                                } else {
                                    search_name.to_string()
                                };
                                if pages.search_once.is_some() {
                                    ui.weak(tr!(
                                        "Hledat jednou pomocí {name} (pak zase {default})",
                                        name = name,
                                        default = search_name
                                    ));
                                } else {
                                    ui.weak(tr!("Hledat ({name}) nebo zadat adresu", name = name));
                                }
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    let engine = search_engine_button(ui, favicons, &template, &name);
                                    egui::Popup::from_toggle_button_response(&engine).show(|ui| {
                                        ui.set_min_width(200.0);
                                        ui.weak(t("Jen pro toto hledání:"));
                                        for (engine_name, engine_template) in crate::settings::engines() {
                                            if ui.selectable_label(template == engine_template, &engine_name).clicked() {
                                                pages.search_once =
                                                    (engine_template != search_template).then_some(engine_template);
                                                ui.close();
                                            }
                                        }
                                        if pages.search_once.is_some() {
                                            ui.separator();
                                            if ui.button(tr!("Zpět na výchozí ({name})", name = search_name)).clicked() {
                                                pages.search_once = None;
                                                ui.close();
                                            }
                                        }
                                    });
                                    let edit = ui.add(
                                        egui::TextEdit::singleline(&mut pages.search)
                                            .hint_text(t("Co hledáš?"))
                                            .font(egui::TextStyle::Heading)
                                            .desired_width(card_width - 146.0),
                                    );
                                    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    if (ui.button(t("Hledat")).clicked() || enter) && !pages.search.trim().is_empty() {
                                        let text = std::mem::take(&mut pages.search);
                                        action = Some(match pages.search_once.take() {
                                            Some(once) => StartAction::SearchWith(text, once),
                                            None => StartAction::Search(text),
                                        });
                                    }
                                });
                            });
                        });
                });
                ui.add_space(24.0);
            }

            // ---- 4. Karty ----
            if content.cards() {
                let StartPages { pages: list, cards_ui, .. } = &mut *pages;
                match list.iter_mut().find(|p| p.owner == view && !p.cards.is_empty()) {
                    Some(page) => {
                        let mut env = cards::CardEnv {
                            notes: &mut *notes,
                            profiles,
                            bookmarks,
                            history,
                            downloads,
                            favicons: &mut *favicons,
                            cef_available,
                            view,
                            action: &mut card_action,
                        };
                        *changed |= cards::show(ui, &mut page.cards, cards_ui, &mut env, view);
                        ui.add_space(24.0);
                    },
                    None if content == StartContent::Cards => {
                        ui.vertical_centered(|ui| {
                            ui.weak(t("Tento pohled zatím nemá žádné karty – přidáš je tlačítkem „+ Karta“ dole."));
                        });
                        ui.add_space(24.0);
                    },
                    None => {},
                }
            }

            // ---- 5. Přidat zkratku / kartu ----
            centered_row(ui, "buttons", false, |ui| {
                if content.links() && ui.button(t("+ Zkratka")).on_hover_text(t("Přidat zkratku na tuto stránku")).clicked() {
                    let id = pages.new_id();
                    pages.editing = Some(Editing {
                        owner: view,
                        link: QuickLink {
                            id,
                            title: String::new(),
                            url: "https://".to_string(),
                            profile: profiles.view_primary_profile(view),
                            engine: Engine::Servo,
                            experimental: false,
                        },
                        is_new: true,
                    });
                }
                if content.cards() {
                    let add = ui.button(t("+ Karta")).on_hover_text(t("Přidat kartu na tuto stránku"));
                    egui::Popup::from_toggle_button_response(&add).show(|ui| {
                        ui.set_min_width(160.0);
                        let mut new: Option<NewCard> = None;
                        if ui.button(t("Datum")).clicked() {
                            new = Some(NewCard::Date);
                        }
                        if ui.button(t("Rychlé poznámky")).clicked() {
                            new = Some(NewCard::Notes);
                        }
                        if ui.button(t("Počasí")).clicked() {
                            new = Some(NewCard::Weather);
                        }
                        if ui.button(t("Měna")).clicked() {
                            new = Some(NewCard::Currency);
                        }
                        if ui.button(t("Záložky")).clicked() {
                            new = Some(NewCard::Bookmarks);
                        }
                        if ui.button(t("Historie")).clicked() {
                            new = Some(NewCard::History);
                        }
                        if ui.button(t("Stahování")).clicked() {
                            new = Some(NewCard::Downloads);
                        }
                        if let Some(kind) = new {
                            let id = pages.new_id();
                            let card = Card::new(id, kind, profiles.view_primary_profile(view));
                            pages.page_mut(view).cards.push(card);
                            *changed = true;
                            ui.close();
                        }
                    });
                }
                let bg_button = ui.button(format!("{}{}", crate::chrome::ICON_GAP, t("Pozadí…")));
                let left = bg_button.rect.left() + ui.spacing().button_padding.x;
                crate::chrome::paint_leading_icon(ui, bg_button.rect, left, crate::chrome::SmallIcon::Image);
                if bg_button
                    .on_hover_text(t("Pozadí této startovací stránky (i v Nastavení › Startovací stránka)"))
                    .clicked()
                {
                    BG_VIEW.set(view);
                    BG_WINDOW.set(true);
                }
            });
            ui.add_space(16.0);
        });

    // Okno úprav rychlé volby.
    if edit_window(ui.ctx(), pages, profiles) {
        *changed = true;
    }
    // Okno pozadí – stejný editor jako v nastavení, výsledek je hned vidět.
    if BG_WINDOW.get() {
        let mut open = true;
        let mut bg_changed = false;
        let mut close_bg = false;
        egui::Window::new(t("Pozadí startovací stránky"))
            .id(egui::Id::new("telson_start_background"))
            // Uprostřed startovací stránky (ne celého okna), ať sedí s ostatními prvky.
            .pivot(egui::Align2::CENTER_CENTER)
            .fixed_pos(rect.center())
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ui.ctx(), |ui| {
                bg_changed = background_settings(ui, pages, profiles);
                ui.separator();
                ui.vertical_centered(|ui| {
                    if ui.button(t("Zavřít")).clicked() {
                        close_bg = true;
                    }
                });
            });
        *changed |= bg_changed;
        if !open || close_bg {
            BG_WINDOW.set(false);
        }
    }
    // Stavový řádek se kreslí dřív než stránka – při změně ještě jeden snímek.
    if pages.hovered != hovered {
        pages.hovered = hovered;
        ui.ctx().request_repaint();
    }
    action.or(card_action)
}

/// Okno úprav (nebo přidání) rychlé volby. Vrací `true` po uložení / smazání.
fn edit_window(ctx: &egui::Context, pages: &mut StartPages, profiles: &Profiles) -> bool {
    let Some(editing) = &mut pages.editing else { return false };
    let allowed = owner_profiles(profiles, editing.owner);
    let mut open = true;
    let mut save = false;
    let mut cancel = false;
    let mut remove = false;
    egui::Window::new(if editing.is_new { t("Nová rychlá volba") } else { t("Rychlá volba") })
        .id(egui::Id::new("telson_quick_link_edit"))
        // Dialogy a malá okna Telsonu jsou vždy uprostřed okna.
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            egui::Grid::new("quick_link_grid")
                .num_columns(2)
                .spacing(egui::vec2(8.0, 6.0))
                .show(ui, |ui| {
                    ui.label(t("Název"));
                    ui.add(
                        egui::TextEdit::singleline(&mut editing.link.title)
                            .hint_text("podle adresy")
                            .desired_width(300.0),
                    );
                    ui.end_row();
                    ui.label(t("Adresa"));
                    ui.add(egui::TextEdit::singleline(&mut editing.link.url).desired_width(300.0));
                    ui.end_row();
                    ui.label(t("Profil"));
                    let selected = profiles
                        .get(editing.link.profile)
                        .map(|p| p.name.clone())
                        .unwrap_or_default();
                    egui::ComboBox::from_id_salt("quick_link_profile")
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            for id in &allowed {
                                if let Some(profile) = profiles.get(*id) {
                                    ui.selectable_value(&mut editing.link.profile, *id, &profile.name);
                                }
                            }
                        });
                    ui.end_row();
                    ui.label(t("Jádro"));
                    egui::ComboBox::from_id_salt("quick_link_engine")
                        .selected_text(match editing.link.engine {
                            Engine::Servo => "Servo",
                            Engine::Blink => "Blink",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut editing.link.engine, Engine::Servo, "Servo");
                            ui.selectable_value(&mut editing.link.engine, Engine::Blink, "Blink");
                        });
                    ui.end_row();
                    ui.label("");
                    ui.add_enabled(
                        editing.link.engine == Engine::Servo,
                        egui::Checkbox::new(&mut editing.link.experimental, t("Experimentální funkce Serva (baňka)")),
                    );
                    ui.end_row();
                });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(t("Uložit")).clicked() {
                    save = true;
                }
                if ui.button(t("Zrušit")).clicked() {
                    cancel = true;
                }
                if !editing.is_new && ui.button(t("Odebrat")).clicked() {
                    remove = true;
                }
            });
        });

    if save {
        let Some(mut editing) = pages.editing.take() else { return false };
        // Adresa bez schématu („seznam.cz“) → https.
        if let Some(url) = crate::parse_location(&editing.link.url) {
            editing.link.url = url.to_string();
        }
        if editing.link.title.trim().is_empty() {
            editing.link.title = Url::parse(&editing.link.url)
                .ok()
                .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
                .unwrap_or_default();
        }
        let page = pages.page_mut(editing.owner);
        match page.links.iter_mut().find(|l| l.id == editing.link.id) {
            Some(existing) => *existing = editing.link,
            None => page.links.push(editing.link),
        }
        return true;
    }
    if remove {
        if let Some(editing) = pages.editing.take() {
            pages.page_mut(editing.owner).links.retain(|l| l.id != editing.link.id);
            return true;
        }
    }
    if cancel || !open {
        pages.editing = None;
    }
    false
}

fn color_row(ui: &mut egui::Ui, label: &str, color: &mut [u8; 3]) {
    ui.label(label);
    ui.color_edit_button_srgb(color);
    ui.end_row();
}

/// Ikona vyhledávače před polem hledání (favikona webu, jinak první písmeno).
fn search_engine_button(ui: &mut egui::Ui, favicons: &mut FaviconCache, template: &str, name: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::click());
    let visuals = ui.style().interact(&response);
    ui.painter().rect(rect, 6.0, visuals.weak_bg_fill, visuals.bg_stroke, egui::StrokeKind::Inside);
    let home = template.split('?').next().unwrap_or(template).to_string();
    let favicon = favicons.get_or_fetch(ui.ctx(), &home);
    paint_favicon(ui.painter(), rect.shrink(6.0), favicon, name, ui.visuals().selection.bg_fill);
    response
        .on_hover_text(tr!("{name} – klikni a vyber jiný vyhledávač jen pro toto hledání", name = name))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Mřížka 3 × 3 pro ukotvení obrázku pozadí (rohy, strany, střed).
fn anchor_picker(ui: &mut egui::Ui, anchor: &mut [u8; 2]) {
    let names = [[t("vlevo nahoře"), t("nahoře"), t("vpravo nahoře")], [t("vlevo"), t("uprostřed"), t("vpravo")], [
        t("vlevo dole"),
        t("dole"),
        t("vpravo dole"),
    ]];
    let cell = 16.0_f32;
    let gap = 3.0_f32;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(cell * 3.0 + gap * 2.0, cell * 3.0 + gap * 2.0), egui::Sense::hover());
    for y in 0..3_u8 {
        for x in 0..3_u8 {
            let min = rect.min + egui::vec2(x as f32 * (cell + gap), y as f32 * (cell + gap));
            let cell_rect = egui::Rect::from_min_size(min, egui::vec2(cell, cell));
            let response = ui
                .interact(cell_rect, ui.id().with(("bg_anchor", x, y)), egui::Sense::click())
                .on_hover_text(names[y as usize][x as usize]);
            let selected = *anchor == [x, y];
            let visuals = ui.style().interact_selectable(&response, selected);
            let fill = if selected { ui.visuals().selection.bg_fill } else { visuals.weak_bg_fill };
            ui.painter().rect(cell_rect, 3.0, fill, visuals.bg_stroke, egui::StrokeKind::Inside);
            if response.clicked() {
                *anchor = [x, y];
            }
        }
    }
}

/// Klíč pohledu pro egui ID.
fn owner_key(view: View) -> (u8, u64) {
    match view {
        View::All => (0, 0),
        View::Profile(id) => (1, id),
        View::Group(id) => (2, id),
    }
}

/// Název pohledu (do nabídky v nastavení).
fn view_name(profiles: &Profiles, view: View) -> String {
    match view {
        View::All => t("Všechny profily").to_string(),
        View::Profile(id) => profiles.get(id).map(|p| p.name.clone()).unwrap_or_default(),
        View::Group(id) => profiles
            .groups()
            .iter()
            .find(|g| g.id == id)
            .map(|g| tr!("{name} · skupina", name = g.name))
            .unwrap_or_default(),
    }
}

thread_local! {
    /// Okno výběru obrázku pro pozadí.
    static BG_PICKER: std::cell::RefCell<Option<crate::filepicker::FilePicker>> =
        const { std::cell::RefCell::new(None) };
    /// Pohled, jehož pozadí se v nastavení upravuje.
    static BG_VIEW: std::cell::Cell<View> = const { std::cell::Cell::new(View::All) };
    /// Okno pozadí otevřené ze startovací stránky.
    static BG_WINDOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Nastavení › Startovací stránka › Pozadí: výběr pohledu a jeho pozadí.
/// Vrací `true`, když se pozadí změnilo (uložit `startovni.json`).
pub fn background_settings(ui: &mut egui::Ui, pages: &mut StartPages, profiles: &Profiles) -> bool {
    let mut owner = BG_VIEW.get();
    // Pohled mohl zmizet (smazaný profil / skupina).
    let views: Vec<View> = std::iter::once(View::All)
        .chain(profiles.all().iter().map(|p| View::Profile(p.id)))
        .chain(profiles.groups().iter().map(|g| View::Group(g.id)))
        .collect();
    if !views.contains(&owner) {
        owner = View::All;
    }
    let mut bg = pages.background(owner);
    let before = bg.clone();
    let mut copy_to_all = false;

    egui::Grid::new("start_bg_grid")
        .num_columns(2)
        .spacing(egui::vec2(12.0, 8.0))
        .show(ui, |ui| {
            ui.label(t("Pohled"));
            egui::ComboBox::from_id_salt("start_bg_view")
                .selected_text(view_name(profiles, owner))
                .width(300.0)
                .show_ui(ui, |ui| {
                    for view in &views {
                        ui.selectable_value(&mut owner, *view, view_name(profiles, *view));
                    }
                });
            ui.end_row();
            ui.label(t("Druh"));
            egui::ComboBox::from_id_salt("start_bg_kind")
                .selected_text(bg.kind.name())
                .width(300.0)
                .show_ui(ui, |ui| {
                    for kind in BgKind::ALL {
                        ui.selectable_value(&mut bg.kind, kind, kind.name());
                    }
                });
            ui.end_row();
            match bg.kind {
                BgKind::Theme => {
                    ui.label("");
                    ui.weak(t("Barva plochy podle motivu (Nastavení › Vzhled)."));
                    ui.end_row();
                },
                BgKind::Color => color_row(ui, t("Barva"), &mut bg.color),
                BgKind::Gradient => {
                    color_row(ui, t("Barva 1"), &mut bg.color);
                    color_row(ui, t("Barva 2"), &mut bg.color2);
                    ui.label(t("Směr"));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut bg.vertical, true, t("Shora dolů"));
                        ui.radio_value(&mut bg.vertical, false, t("Zleva doprava"));
                    });
                    ui.end_row();
                },
                BgKind::Image => {
                    ui.label(t("Soubor"));
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut bg.image)
                                .hint_text(t("cesta k obrázku (JPEG, PNG, WebP)"))
                                .desired_width(320.0),
                        );
                        if ui.button(t("Vybrat…")).clicked() {
                            let start = (!bg.image.trim().is_empty())
                                .then(|| std::path::PathBuf::from(bg.image.trim()))
                                .or_else(|| crate::filepicker::user_dir("XDG_PICTURES_DIR"));
                            let picker = crate::filepicker::FilePicker::new(
                                crate::filepicker::PickerMode::Open,
                                t("Obrázek na pozadí"),
                                start,
                                ["jpg", "jpeg", "png", "webp"].iter().map(|e| e.to_string()).collect(),
                                "",
                            );
                            BG_PICKER.with_borrow_mut(|p| *p = Some(picker));
                        }
                    });
                    ui.end_row();
                },
                BgKind::Folder => {
                    ui.label(t("Složka"));
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut bg.folder)
                                .hint_text(t("složka s obrázky (JPEG, PNG, WebP)"))
                                .desired_width(320.0),
                        );
                        if ui.button(t("Vybrat…")).clicked() {
                            let start = (!bg.folder.trim().is_empty())
                                .then(|| std::path::PathBuf::from(bg.folder.trim()))
                                .or_else(|| crate::filepicker::user_dir("XDG_PICTURES_DIR"));
                            let picker = crate::filepicker::FilePicker::new(
                                crate::filepicker::PickerMode::Folder,
                                t("Složka s obrázky na pozadí"),
                                start,
                                Vec::new(),
                                "",
                            );
                            BG_PICKER.with_borrow_mut(|p| *p = Some(picker));
                        }
                    });
                    ui.end_row();
                    ui.label(t("Měnit"));
                    ui.vertical(|ui| {
                        for change in backgrounds::FolderChange::ALL {
                            ui.radio_value(&mut bg.folder_change, change, change.name());
                        }
                    });
                    ui.end_row();
                    ui.label("");
                    ui.weak(match bg.folder_change {
                        backgrounds::FolderChange::Daily => t("Každý den další obrázek (abecedně), pak znovu od začátku."),
                        backgrounds::FolderChange::EachView => t("Pokaždé náhodný obrázek, ne dvakrát po sobě stejný."),
                    });
                    ui.end_row();
                },
                BgKind::Daily => {
                    ui.label(t("Zdroj"));
                    egui::ComboBox::from_id_salt("start_bg_daily")
                        .selected_text(bg.daily.name())
                        .width(300.0)
                        .show_ui(ui, |ui| {
                            for source in DailySource::ALL {
                                ui.selectable_value(&mut bg.daily, source, source.name());
                            }
                        });
                    ui.end_row();
                    if bg.daily == DailySource::CommonsCategory {
                        ui.label(t("Téma"));
                        let preset = backgrounds::commons_topics().into_iter().find(|(_, c)| *c == bg.commons_category);
                        egui::ComboBox::from_id_salt("start_bg_commons")
                            .selected_text(preset.map_or(t("Vlastní kategorie"), |(name, _)| name))
                            .width(300.0)
                            .show_ui(ui, |ui| {
                                for (name, category) in backgrounds::commons_topics() {
                                    if ui.selectable_label(bg.commons_category == category, name).clicked() {
                                        bg.commons_category = category.to_string();
                                    }
                                }
                            });
                        ui.end_row();
                        ui.label(t("Kategorie"));
                        // Vlastní kategorie se použije až po Enteru / opuštění pole (ne při každém písmenu).
                        let id = egui::Id::new(("start_bg_commons_edit", owner_key(owner)));
                        let mut text: String =
                            ui.ctx().data(|d| d.get_temp(id)).unwrap_or_else(|| bg.commons_category.clone());
                        let edit = ui
                            .add(
                                egui::TextEdit::singleline(&mut text)
                                    .hint_text(t("název kategorie na commons.wikimedia.org"))
                                    .desired_width(300.0),
                            )
                            .on_hover_text(t("Např. „Featured pictures of cats“ – bez předpony Category:. Potvrď Enterem."));
                        if edit.lost_focus() {
                            let value = text.trim().trim_start_matches("Category:").trim().to_string();
                            if !value.is_empty() {
                                bg.commons_category = value;
                            }
                            ui.ctx().data_mut(|d| d.remove::<String>(id));
                        } else if edit.has_focus() {
                            ui.ctx().data_mut(|d| d.insert_temp(id, text));
                        }
                        ui.end_row();
                        ui.label("");
                        ui.weak(t("Každý den další obrázek z tématu, po projití všech znovu od začátku."));
                        ui.end_row();
                    }
                    ui.label("");
                    ui.checkbox(&mut bg.caption, t("Popis obrázku vpravo dole"));
                    ui.end_row();
                    ui.label("");
                    ui.weak(t("Stahuje se jednou denně, bez sítě zůstane poslední stažený."));
                    ui.end_row();
                },
            }
            if bg.is_picture() {
                ui.label(t("Umístění"));
                egui::ComboBox::from_id_salt("start_bg_fit")
                    .selected_text(bg.fit.name())
                    .width(300.0)
                    .show_ui(ui, |ui| {
                        for fit in backgrounds::ImageFit::ALL {
                            ui.selectable_value(&mut bg.fit, fit, fit.name());
                        }
                    });
                ui.end_row();
                if bg.fit.uses_anchor() {
                    ui.label(t("Ukotvení"));
                    anchor_picker(ui, &mut bg.anchor);
                    ui.end_row();
                }
                ui.label(t("Ztlumení"));
                ui.add(
                    egui::Slider::new(&mut bg.dim, 0.0..=0.8).custom_formatter(|v, _| format!("{:.0} %", v * 100.0)),
                )
                .on_hover_text(t("Překryje obrázek barvou plochy motivu, ať jsou zkratky čitelné"));
                ui.end_row();
            }
            ui.label("");
            if ui
                .button(t("Použít pro všechny pohledy"))
                .on_hover_text(t("Stejné pozadí dostanou startovací stránky všech profilů a skupin"))
                .clicked()
            {
                copy_to_all = true;
            }
            ui.end_row();
        });

    // ---- Archiv obrázků dne (celý prohlížeč) ----
    ui.add_space(10.0);
    ui.strong(t("Archiv obrázků dne"));
    ui.weak(t("Starší obrázky dne (Bing, Wikimedia, NASA…) – dají se použít jako galerie. Platí pro všechny pohledy."));
    ui.add_space(4.0);
    let mut archive_changed = false;
    ui.horizontal(|ui| {
        ui.label(t("Uchovávat"));
        egui::ComboBox::from_id_salt("start_bg_archive")
            .selected_text(pages.archive.name())
            .width(260.0)
            .show_ui(ui, |ui| {
                for keep in backgrounds::ArchiveKeep::ALL {
                    archive_changed |= ui.selectable_value(&mut pages.archive, keep, keep.name()).changed();
                }
            });
    });
    if archive_changed {
        backgrounds::set_archive_keep(pages.archive);
    }
    // Počet a velikost – složka se čte nejvýš jednou za 5 s.
    let stats_id = egui::Id::new("start_bg_archive_stats");
    let now = ui.input(|i| i.time);
    let cached: Option<(f64, usize, u64)> = ui.ctx().data(|d| d.get_temp(stats_id));
    let (count, bytes) = match cached {
        Some((time, count, bytes)) if now - time < 5.0 => (count, bytes),
        _ => {
            let (count, bytes) = backgrounds::archive_stats();
            ui.ctx().data_mut(|d| d.insert_temp(stats_id, (now, count, bytes)));
            (count, bytes)
        },
    };
    ui.weak(tr!(
        "V archivu: {count} obrázků, {size} MB",
        count = count,
        size = format!("{:.1}", bytes as f64 / 1_048_576.0)
    ));
    let mut use_as_gallery = false;
    ui.horizontal(|ui| {
        if ui
            .add_enabled(count > 0, egui::Button::new(t("Použít jako galerii")))
            .on_hover_text(t("Pozadí tohoto pohledu se přepne na Galerii se složkou archivu"))
            .clicked()
        {
            use_as_gallery = true;
        }
        if ui.button(t("Otevřít složku")).clicked() {
            let _ = std::fs::create_dir_all(backgrounds::archive_dir());
            let _ = std::process::Command::new("xdg-open").arg(backgrounds::archive_dir()).spawn();
        }
        if ui.add_enabled(count > 0, egui::Button::new(t("Vysypat archiv"))).clicked() {
            backgrounds::clear_archive();
            ui.ctx().data_mut(|d| d.remove::<(f64, usize, u64)>(stats_id));
        }
    });
    if use_as_gallery {
        bg.kind = BgKind::Folder;
        bg.folder = backgrounds::archive_dir().to_string_lossy().into_owned();
    }

    // Okno výběru souboru.
    let result = BG_PICKER.with_borrow_mut(|picker| {
        let result = picker.as_mut().map(|p| p.show(ui.ctx()))?;
        if !matches!(result, crate::filepicker::PickerResult::Pending) {
            *picker = None;
        }
        Some(result)
    });
    if let Some(crate::filepicker::PickerResult::Done(paths)) = result {
        if let Some(path) = paths.into_iter().next() {
            // Výběr složky patří galerii, výběr souboru vlastnímu obrázku.
            if bg.kind == BgKind::Folder {
                bg.folder = path.to_string_lossy().into_owned();
            } else {
                bg.image = path.to_string_lossy().into_owned();
            }
        }
    }

    // Při přepnutí pohledu se jen zobrazí jeho pozadí, nic se nemění.
    if owner != BG_VIEW.get() {
        BG_VIEW.set(owner);
        return false;
    }
    if bg != before {
        pages.page_mut(owner).background = bg.clone();
    }
    let mut changed = bg != before || archive_changed;
    if copy_to_all {
        for view in views {
            pages.page_mut(view).background = bg.clone();
        }
        changed = true;
    }
    changed
}
