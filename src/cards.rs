//! Karty na startovací stránce (krok81) – předloha nástěnka ve Vivaldi.
//!
//! **Karty patří stránce pohledu** (ukládají se v `startovni.json` u stránky), každá
//! má vlastní nastavení (menu „⋯“ v rohu). Karty jednoho druhu jde přidat víckrát.
//! Rozložení: sloupce pevné šířky, každá další karta jde do nejkratšího sloupce.
//! Pořadí se mění přetažením karty za hlavičku (puštěním na jinou kartu).
//!
//! Druhy: Datum, Rychlé poznámky, Počasí (MET.no, `weather.rs`), Měna (ČNB / ECB,
//! `currency.rs`), Záložky (profil + složka; klik otevře záložku jako zkratka),
//! Historie a Stahování (posledních N položek profilu nebo všech profilů pohledu). Vyřazený druh = skrytá varianta `Removed` (`#[serde(other)]`) – karta
//! zůstane prázdná s výzvou k odebrání (nic se tiše nenahrazuje).

use std::collections::HashMap;
use std::time::Duration;

use chrono::{Datelike, Timelike};
use serde::{Deserialize, Serialize};

use crate::Engine;
use crate::bookmarks::Bookmarks;
use crate::downloads::{self, DownloadState, Downloads};
use crate::history::History;
use crate::i18n::t;
use crate::currency::{self, Source};
use crate::favicons::FaviconCache;
use crate::startpage::StartAction;
use crate::chrome::{SmallIcon as Icon, paint_small_icon, small_icon_button as icon_button};
use crate::notes::Notes;
use crate::profiles::{Profiles, View};
use crate::weather::{self, Place};

/// Šířka karty a mezera mezi kartami.
const CARD_WIDTH: f32 = 340.0;
const GAP: f32 = 12.0;
/// Nejvíc sloupců karet vedle sebe.
const MAX_COLUMNS: usize = 4;

/// Dny v týdnu (od pondělí) v jazyce rozhraní.
fn days() -> [&'static str; 7] {
    [t("pondělí"), t("úterý"), t("středa"), t("čtvrtek"), t("pátek"), t("sobota"), t("neděle")]
}

/// Zkratky dnů (od pondělí, s velkým písmenem – kalendář).
fn days_short() -> [&'static str; 7] {
    [t("Po"), t("Út"), t("St"), t("Čt"), t("Pá"), t("So"), t("Ne")]
}

/// Měsíce ve 2. pádě („28. listopadu“).
fn months_of() -> [&'static str; 12] {
    [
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
    ]
}

/// Měsíce v 1. pádě (nadpis kalendáře).
fn months() -> [&'static str; 12] {
    [
        t("leden"),
        t("únor"),
        t("březen"),
        t("duben"),
        t("květen"),
        t("červen"),
        t("červenec"),
        t("srpen"),
        t("září (1. pád)"),
        t("říjen"),
        t("listopad"),
        t("prosinec"),
    ]
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Card {
    /// Stálé ID (kvůli synchronizaci a stavu karty v rozhraní).
    pub id: u64,
    pub kind: CardKind,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum CardKind {
    Date(DateCard),
    Notes(NotesCard),
    Weather(WeatherCard),
    Currency(CurrencyCard),
    Bookmarks(BookmarksCard),
    History(ListCard),
    Downloads(ListCard),
    /// Druh karty, který už není k dispozici.
    #[serde(other)]
    Removed,
}

/// Karta Datum: den, datum, číslo týdne, čas a kalendář měsíce.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DateCard {
    pub seconds: bool,
    pub week: bool,
    pub calendar: bool,
}

impl Default for DateCard {
    fn default() -> Self {
        DateCard { seconds: false, week: true, calendar: true }
    }
}

/// Karta Rychlé poznámky: nová poznámka + naposledy změněné poznámky profilu.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NotesCard {
    /// Profil, jehož poznámky karta ukazuje (vybírá se v kartě).
    pub profile: u64,
    #[serde(default = "default_note_count")]
    pub count: usize,
}

/// Karta Počasí: předpověď MET.no pro zvolené místo.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WeatherCard {
    /// Místo (`None` = ještě nevybrané – karta vyzve k výběru).
    pub place: Option<Place>,
    /// Ukazovat týden (jinak dnešek po hodinách).
    pub week: bool,
    /// Vítr v km/h (jinak m/s).
    pub kmh: bool,
}

/// Karta Měna: převod mezi dvěma měnami a seznam kurzů.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CurrencyCard {
    pub source: Source,
    pub from: String,
    pub to: String,
    /// Částka v měně `from`.
    pub amount: f64,
    /// Ukazovat seznam kurzů (jinak převod).
    pub list: bool,
}

impl Default for CurrencyCard {
    fn default() -> Self {
        CurrencyCard { source: Source::Cnb, from: "EUR".to_string(), to: "CZK".to_string(), amount: 1.0, list: false }
    }
}

/// Karta Záložky: záložky profilu ze zvolené složky.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BookmarksCard {
    pub profile: u64,
    /// Složka; `None` = lišta záložek (záložky bez složky a pod nimi všechny složky).
    #[serde(default)]
    pub folder: Option<u64>,
}

/// Karty Historie a Stahování: posledních `count` položek profilu
/// (`None` = všech profilů pohledu, jako panel v boční liště).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ListCard {
    #[serde(default)]
    pub profile: Option<u64>,
    #[serde(default = "default_note_count")]
    pub count: usize,
}

fn default_note_count() -> usize {
    10
}

/// Druhy karet v nabídce „+ Karta“.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NewCard {
    Date,
    Notes,
    Weather,
    Currency,
    Bookmarks,
    History,
    Downloads,
}

impl Card {
    pub fn new(id: u64, kind: NewCard, profile: u64) -> Self {
        let kind = match kind {
            NewCard::Date => CardKind::Date(DateCard::default()),
            NewCard::Notes => CardKind::Notes(NotesCard { profile, count: default_note_count() }),
            NewCard::Weather => CardKind::Weather(WeatherCard::default()),
            NewCard::Currency => CardKind::Currency(CurrencyCard::default()),
            NewCard::Bookmarks => CardKind::Bookmarks(BookmarksCard { profile, folder: None }),
            NewCard::History => CardKind::History(ListCard { profile: None, count: default_note_count() }),
            NewCard::Downloads => CardKind::Downloads(ListCard { profile: None, count: default_note_count() }),
        };
        Card { id, kind }
    }

    /// Profil, ke kterému je karta vázaná (kvůli mazání profilu a dočasným profilům).
    pub fn profile(&self) -> Option<u64> {
        match &self.kind {
            CardKind::Notes(c) => Some(c.profile),
            CardKind::Bookmarks(c) => Some(c.profile),
            CardKind::History(c) | CardKind::Downloads(c) => c.profile,
            _ => None,
        }
    }

    fn title(&self) -> &'static str {
        match self.kind {
            CardKind::Date(_) => t("Datum"),
            CardKind::Notes(_) => t("Rychlé poznámky"),
            CardKind::Weather(_) => t("Počasí"),
            CardKind::Currency(_) => t("Měna"),
            CardKind::Bookmarks(_) => t("Záložky"),
            CardKind::History(_) => t("Historie"),
            CardKind::Downloads(_) => t("Stahování"),
            CardKind::Removed => t("Karta"),
        }
    }
}

/// Stav karet v rozhraní (neukládá se).
#[derive(Default)]
pub struct CardsUi {
    /// Rozepsaná nová poznámka v kartě (podle ID karty).
    drafts: HashMap<u64, String>,
    /// Upravovaná poznámka: (karta, poznámka, text).
    editing: Option<(u64, String, String)>,
    /// Karta, kterou uživatel právě táhne za hlavičku.
    dragging: Option<u64>,
    /// Počasí: rozepsané hledání místa a odeslaný dotaz (podle ID karty).
    place_query: HashMap<u64, String>,
    place_search: HashMap<u64, String>,
    /// Počasí: ručně zadané souřadnice (šířka, délka).
    coords: HashMap<u64, (String, String)>,
    /// Měna: rozepsaný text pole (karta, 0 = částka / 1 = výsledek).
    money_text: HashMap<(u64, u8), String>,
}

/// Co karty potřebují z okolí a kam vrací akci (otevřít záložku).
pub struct CardEnv<'a> {
    pub notes: &'a mut Notes,
    pub profiles: &'a Profiles,
    pub bookmarks: &'a Bookmarks,
    pub history: &'a History,
    pub downloads: &'a Downloads,
    pub favicons: &'a mut FaviconCache,
    pub cef_available: bool,
    /// Pohled startovací stránky (karty „všech profilů pohledu“).
    pub view: View,
    pub action: &'a mut Option<StartAction>,
}

/// Co se s kartami stalo v menu (provede se po vykreslení).
enum CardOp {
    Remove(u64),
}

/// Nakreslí karty pohledu. Vrací `true`, když se změnilo něco k uložení.
pub fn show(
    ui: &mut egui::Ui,
    cards: &mut Vec<Card>,
    state: &mut CardsUi,
    env: &mut CardEnv,
    view: View,
) -> bool {
    let profiles = env.profiles;
    if cards.is_empty() {
        return false;
    }
    let multi = profiles.all().iter().filter(|p| profiles.view_contains(view, p.id)).count() > 1;
    let mut changed = false;
    let mut ops: Vec<CardOp> = Vec::new();

    let width = ui.available_width();
    let columns = (((width + GAP) / (CARD_WIDTH + GAP)).floor().max(1.0) as usize).min(MAX_COLUMNS).min(cards.len());
    let total = columns as f32 * CARD_WIDTH + (columns - 1) as f32 * GAP;
    let left = ui.cursor().left() + ((width - total) / 2.0).max(0.0);
    let top = ui.cursor().top();
    let mut heights = vec![0.0_f32; columns];
    // Kde je která karta (kvůli přetahování) a jestli tah skončil.
    let mut rects: Vec<(u64, egui::Rect, &'static str)> = Vec::with_capacity(cards.len());
    let mut drag_stopped = false;

    for card in cards.iter_mut() {
        // Do nejkratšího sloupce (při shodě do levějšího).
        let column = (0..columns)
            .min_by(|a, b| heights[*a].total_cmp(&heights[*b]).then(a.cmp(b)))
            .unwrap_or(0);
        let x = left + column as f32 * (CARD_WIDTH + GAP);
        let rect = egui::Rect::from_min_size(egui::pos2(x, top + heights[column]), egui::vec2(CARD_WIDTH, 4000.0));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("telson_card", card.id))
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        // Pojistka: nic z karty nesmí zasahovat do sousedního sloupce (dlouhé texty, překlady).
        let clip = child.clip_rect().intersect(rect.expand(2.0));
        child.set_clip_rect(clip);
        let dragged = state.dragging == Some(card.id);
        if dragged {
            child.multiply_opacity(0.4);
        }
        let header = card_frame(&mut child, card, state, env, multi, &mut ops, &mut changed);
        // Přetahování za hlavičku (bez tlačítka „⋯“).
        let drag = child.interact(header, egui::Id::new(("telson_card_drag", card.id)), egui::Sense::drag());
        if drag.drag_started() {
            state.dragging = Some(card.id);
        }
        if drag.dragged() || dragged {
            child.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if drag.hovered() {
            child.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        drag_stopped |= drag.drag_stopped();
        rects.push((card.id, child.min_rect(), card.title()));
        heights[column] += child.min_rect().height() + GAP;
    }
    let height = heights.iter().copied().fold(0.0_f32, f32::max);
    ui.allocate_rect(
        egui::Rect::from_min_size(egui::pos2(left, top), egui::vec2(total, (height - GAP).max(0.0))),
        egui::Sense::hover(),
    );

    // Přetahování: cíl = karta pod myší; orámovat ji, u myši název tažené karty.
    if let Some(dragged) = state.dragging {
        let pointer = ui.ctx().pointer_latest_pos();
        let target = pointer.and_then(|pos| rects.iter().position(|(id, r, _)| *id != dragged && r.contains(pos)));
        if let Some(t) = target {
            let stroke = egui::Stroke::new(2.0_f32, ui.visuals().selection.bg_fill);
            ui.painter().rect_stroke(rects[t].1, egui::CornerRadius::same(8), stroke, egui::StrokeKind::Outside);
        }
        if let (Some(pos), Some((_, _, title))) = (pointer, rects.iter().find(|(id, _, _)| *id == dragged)) {
            let painter = ui
                .ctx()
                .layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("telson_card_ghost")));
            let galley = painter.layout_no_wrap(title.to_string(), egui::FontId::proportional(13.0), ui.visuals().text_color());
            let ghost = egui::Rect::from_min_size(pos + egui::vec2(14.0, 10.0), galley.size() + egui::vec2(20.0, 10.0));
            painter.rect_filled(ghost, egui::CornerRadius::same(6), ui.visuals().window_fill);
            painter.rect_stroke(ghost, egui::CornerRadius::same(6), ui.visuals().window_stroke, egui::StrokeKind::Inside);
            painter.galley(ghost.min + egui::vec2(10.0, 5.0), galley, ui.visuals().text_color());
        }
        let released = drag_stopped || !ui.input(|i| i.pointer.any_down());
        if released {
            state.dragging = None;
            if let (Some(t), Some(i)) = (target, cards.iter().position(|c| c.id == dragged)) {
                // Na místo cílové karty (jako u tabů: doprava za ni, doleva před ni).
                let card = cards.remove(i);
                cards.insert(t, card);
                changed = true;
            }
        }
    }

    for op in ops {
        match op {
            CardOp::Remove(id) => {
                cards.retain(|c| c.id != id);
                state.drafts.remove(&id);
                if state.editing.as_ref().is_some_and(|e| e.0 == id) {
                    state.editing = None;
                }
                changed = true;
            },
        }
    }
    changed
}

/// Rámeček karty s hlavičkou (název, menu „⋯“) a obsahem. Vrací oblast hlavičky
/// bez tlačítka „⋯“ (za ni se karta přetahuje).
#[allow(clippy::too_many_arguments)]
fn card_frame(
    ui: &mut egui::Ui,
    card: &mut Card,
    state: &mut CardsUi,
    env: &mut CardEnv,
    multi: bool,
    ops: &mut Vec<CardOp>,
    changed: &mut bool,
) -> egui::Rect {
    let profiles = env.profiles;
    let bookmarks = env.bookmarks;
    let mut header = egui::Rect::NOTHING;
    egui::Frame::group(ui.style())
        .fill(ui.visuals().faint_bg_color)
        .inner_margin(egui::Margin::same(12))
        .corner_radius(egui::CornerRadius::same(8))
        .show(ui, |ui| {
            ui.set_width(CARD_WIDTH - 26.0);
            let mut more_left = f32::INFINITY;
            let row = ui.horizontal(|ui| {
                ui.label(egui::RichText::new(card.title()).small().weak());
                if let Some(profile) = card.profile()
                    && multi
                    && let Some(p) = profiles.get(profile)
                {
                    let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot.center(), 3.5, p.color32());
                    ui.label(egui::RichText::new(&p.name).small().weak());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let more = icon_button(ui, Icon::More, false, true).on_hover_text(t("Nastavení karty"));
                    more_left = more.rect.left();
                    egui::Popup::from_toggle_button_response(&more)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            ui.set_min_width(200.0);
                            *changed |= card_menu(ui, card, state, profiles, bookmarks);
                            ui.separator();
                            ui.weak(t("Pořadí změníš přetažením za název karty."));
                            if ui.button(t("Odebrat kartu")).clicked() {
                                ops.push(CardOp::Remove(card.id));
                                ui.close();
                            }
                        });
                });
            });
            let r = row.response.rect;
            header = egui::Rect::from_min_max(r.min, egui::pos2(more_left.min(r.right()) - 2.0, r.bottom()));
            ui.add_space(4.0);
            let id = card.id;
            match &mut card.kind {
                CardKind::Date(c) => date_card(ui, c),
                CardKind::Notes(c) => notes_card(ui, id, c, state, env.notes, profiles),
                CardKind::Bookmarks(c) => bookmarks_card(ui, id, c, env),
                CardKind::History(c) => history_card(ui, id, c, env),
                CardKind::Downloads(c) => downloads_card(ui, id, c, env),
                CardKind::Weather(c) => *changed |= weather_card(ui, c),
                CardKind::Currency(c) => *changed |= currency_card(ui, id, c, state),
                CardKind::Removed => {
                    ui.weak(t("Tento druh karty už není k dispozici – odeber ji v nabídce karty."));
                },
            }
        });
    header
}

/// Nastavení karty v menu „⋯“ (podle druhu).
fn card_menu(
    ui: &mut egui::Ui,
    card: &mut Card,
    state: &mut CardsUi,
    profiles: &Profiles,
    bookmarks: &Bookmarks,
) -> bool {
    let mut changed = false;
    let id = card.id;
    match &mut card.kind {
        CardKind::Weather(c) => changed |= weather_menu(ui, id, c, state),
        CardKind::History(c) | CardKind::Downloads(c) => {
            ui.weak(t("Profil:"));
            if ui.selectable_label(c.profile.is_none(), t("Všechny profily pohledu")).clicked() && c.profile.is_some() {
                c.profile = None;
                changed = true;
            }
            for p in profiles.all() {
                let name = if p.temporary { tr!("{name} (dočasný)", name = p.name) } else { p.name.clone() };
                if ui.selectable_label(c.profile == Some(p.id), name).clicked() && c.profile != Some(p.id) {
                    c.profile = Some(p.id);
                    changed = true;
                }
            }
            ui.add_space(4.0);
            ui.weak(t("Počet položek:"));
            ui.horizontal(|ui| {
                for n in [5, 10, 15, 20] {
                    if ui.selectable_label(c.count == n, n.to_string()).clicked() && c.count != n {
                        c.count = n;
                        changed = true;
                    }
                }
            });
        },
        CardKind::Bookmarks(c) => {
            ui.weak(t("Záložky profilu:"));
            for p in profiles.all() {
                let name = if p.temporary { tr!("{name} (dočasný)", name = p.name) } else { p.name.clone() };
                if ui.selectable_label(c.profile == p.id, name).clicked() && c.profile != p.id {
                    c.profile = p.id;
                    c.folder = None;
                    changed = true;
                }
            }
            ui.add_space(4.0);
            ui.weak(t("Složka:"));
            if ui.selectable_label(c.folder.is_none(), t("Lišta záložek (vše)")).clicked() && c.folder.is_some() {
                c.folder = None;
                changed = true;
            }
            for folder in bookmarks.folders_for(c.profile) {
                if ui.selectable_label(c.folder == Some(folder.id), &folder.name).clicked()
                    && c.folder != Some(folder.id)
                {
                    c.folder = Some(folder.id);
                    changed = true;
                }
            }
        },
        CardKind::Currency(c) => {
            ui.weak(t("Zdroj kurzů:"));
            for source in Source::ALL {
                if ui.radio(c.source == source, source.name()).clicked() && c.source != source {
                    c.source = source;
                    changed = true;
                }
            }
        },
        CardKind::Date(c) => {
            changed |= ui.checkbox(&mut c.seconds, t("Sekundy")).changed();
            changed |= ui.checkbox(&mut c.week, t("Číslo týdne")).changed();
            changed |= ui.checkbox(&mut c.calendar, t("Kalendář měsíce")).changed();
        },
        CardKind::Notes(c) => {
            ui.weak(t("Poznámky profilu:"));
            for p in profiles.all() {
                let name = if p.temporary { tr!("{name} (dočasný)", name = p.name) } else { p.name.clone() };
                if ui.selectable_label(c.profile == p.id, name).clicked() && c.profile != p.id {
                    c.profile = p.id;
                    changed = true;
                }
            }
            ui.add_space(4.0);
            ui.weak(t("Počet poznámek:"));
            ui.horizontal(|ui| {
                for n in [5, 10, 15, 20] {
                    if ui.selectable_label(c.count == n, n.to_string()).clicked() && c.count != n {
                        c.count = n;
                        changed = true;
                    }
                }
            });
        },
        CardKind::Removed => {},
    }
    changed
}

// ---------------------------------------------------------------- Datum

fn date_card(ui: &mut egui::Ui, card: &DateCard) {
    let now = chrono::Local::now();
    let weekday = now.weekday().num_days_from_monday() as usize;
    let month = now.month0() as usize;
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(egui::RichText::new(days()[weekday]).size(22.0));
            ui.label(
                egui::RichText::new(tr!("{day}. {month} {year}", day = now.day(), month = months_of()[month], year = now.year()))
                    .size(18.0),
            );
            if card.week {
                ui.weak(tr!("{week}. týden", week = now.iso_week().week()));
            }
            ui.add_space(6.0);
            let time = if card.seconds {
                format!("{}:{:02}:{:02}", now.hour(), now.minute(), now.second())
            } else {
                format!("{}:{:02}", now.hour(), now.minute())
            };
            ui.label(egui::RichText::new(time).size(26.0));
        });
        if card.calendar {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                month_calendar(ui, now.date_naive());
            });
        }
    });
    // Překreslit na začátku další sekundy / minuty.
    let millis = u64::from(now.timestamp_subsec_millis().min(999));
    let wait = if card.seconds {
        1000 - millis
    } else {
        (59 - u64::from(now.second())) * 1000 + (1000 - millis)
    };
    ui.ctx().request_repaint_after(Duration::from_millis(wait + 20));
}

/// Malý kalendář aktuálního měsíce (týdny od pondělí, dnešek zvýrazněný).
fn month_calendar(ui: &mut egui::Ui, today: chrono::NaiveDate) {
    let cell = egui::vec2(19.0, 17.0);
    let Some(first) = chrono::NaiveDate::from_ymd_opt(today.year(), today.month(), 1) else { return };
    let (ny, nm) = if today.month() == 12 { (today.year() + 1, 1) } else { (today.year(), today.month() + 1) };
    let days = chrono::NaiveDate::from_ymd_opt(ny, nm, 1).map_or(30, |next| (next - first).num_days() as u32);
    let offset = first.weekday().num_days_from_monday();
    let rows = (offset + days).div_ceil(7);
    let header = 18.0;
    let size = egui::vec2(cell.x * 7.0, header + cell.y * (rows as f32 + 1.0));
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let painter = ui.painter();
    let visuals = ui.visuals();
    let text = visuals.text_color();
    let weak = visuals.weak_text_color();
    let font = egui::FontId::proportional(11.0);
    painter.text(
        egui::pos2(rect.center().x, rect.top() + header / 2.0 - 2.0),
        egui::Align2::CENTER_CENTER,
        months()[today.month0() as usize],
        egui::FontId::proportional(12.0),
        weak,
    );
    let origin = rect.min + egui::vec2(0.0, header);
    let center = |col: u32, row: u32| origin + egui::vec2((col as f32 + 0.5) * cell.x, (row as f32 + 0.5) * cell.y);
    for (col, name) in days_short().iter().enumerate() {
        painter.text(center(col as u32, 0), egui::Align2::CENTER_CENTER, *name, font.clone(), weak);
    }
    for day in 1..=days {
        let pos = offset + day - 1;
        let (col, row) = (pos % 7, pos / 7 + 1);
        let c = center(col, row);
        let color = if day == today.day() {
            painter.circle_filled(c, 8.0, visuals.selection.bg_fill);
            visuals.selection.stroke.color
        } else if col >= 5 {
            weak
        } else {
            text
        };
        painter.text(c, egui::Align2::CENTER_CENTER, day.to_string(), font.clone(), color);
    }
}

// ---------------------------------------------------------------- Rychlé poznámky

/// Krátký čas změny: dnes jen hodiny, jinak den a měsíc.
fn short_time(ts: i64) -> String {
    use chrono::TimeZone;
    let Some(time) = chrono::Local.timestamp_opt(ts, 0).single() else { return String::new() };
    if time.date_naive() == chrono::Local::now().date_naive() {
        time.format("%H:%M").to_string()
    } else {
        time.format("%-d. %-m.").to_string()
    }
}

fn notes_card(
    ui: &mut egui::Ui,
    card_id: u64,
    card: &NotesCard,
    state: &mut CardsUi,
    notes: &mut Notes,
    profiles: &Profiles,
) {
    let profile = card.profile;
    if profiles.get(profile).is_none() {
        ui.weak(t("Profil této karty už neexistuje – vyber jiný v nabídce karty."));
        return;
    }
    let width = ui.available_width();

    // ---- Nová poznámka ----
    let draft_id = egui::Id::new(("telson_card_draft", card_id));
    let mut draft = state.drafts.remove(&card_id).unwrap_or_default();
    crate::notes::format_toolbar(ui, draft_id, &mut draft);
    // Ctrl+Enter zachytit dřív, než ho pole vezme jako nový řádek.
    let mut add =
        ui.memory(|m| m.has_focus(draft_id)) && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
    ui.add(
        egui::TextEdit::multiline(&mut draft)
            .id(draft_id)
            .hint_text(t("Nová poznámka (Ctrl+Enter uloží)"))
            .desired_rows(2)
            .desired_width(width),
    );
    if !draft.trim().is_empty() {
        ui.horizontal(|ui| {
            add |= ui.button(t("Přidat")).clicked();
            if ui.button(t("Zrušit")).clicked() {
                draft.clear();
            }
        });
    }
    if add && !draft.trim().is_empty() {
        notes.add_note(profile, None, std::mem::take(&mut draft));
    }
    if !draft.is_empty() {
        state.drafts.insert(card_id, draft);
    }
    ui.add_space(6.0);

    // ---- Naposledy změněné ----
    let recent: Vec<(String, String, i64)> =
        notes.recent(profile, card.count).into_iter().map(|n| (n.id.clone(), n.title(), n.modified)).collect();
    if recent.is_empty() {
        ui.weak(t("Zatím žádné poznámky."));
        return;
    }
    let mut start_edit: Option<String> = None;
    let mut delete: Option<String> = None;
    for (id, title, modified) in &recent {
        // Upravovaná poznámka: editor s lištou formátování.
        if let Some((edit_card, edit_note, text)) = &mut state.editing
            && *edit_card == card_id
            && edit_note == id
        {
            let edit_id = egui::Id::new(("telson_card_edit", card_id));
            let (mut save, mut cancel) = (false, false);
            if ui.memory(|m| m.has_focus(edit_id)) {
                ui.input_mut(|i| {
                    save = i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter);
                    cancel = i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
                });
            }
            crate::notes::format_toolbar(ui, edit_id, text);
            ui.add(egui::TextEdit::multiline(text).id(edit_id).desired_rows(4).desired_width(width));
            ui.horizontal(|ui| {
                save |= ui.button(t("Uložit")).on_hover_text("Ctrl+Enter").clicked();
                cancel |= ui.button(t("Zrušit")).on_hover_text(t("Esc")).clicked();
            });
            if save {
                notes.set_text(profile, id, text);
            }
            if save || cancel {
                state.editing = None;
            }
            ui.add_space(4.0);
            continue;
        }
        let (rect, row) = ui.allocate_exact_size(egui::vec2(width, 24.0), egui::Sense::click());
        let hovered = ui.rect_contains_pointer(rect);
        if hovered {
            ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
        }
        let color = ui.visuals().text_color();
        let icon_rect = egui::Rect::from_center_size(egui::pos2(rect.left() + 11.0, rect.center().y), egui::vec2(14.0, 14.0));
        paint_small_icon(ui.painter(), icon_rect, Icon::Note, color);
        // Vpravo čas, pod myší místo něj tlačítka Upravit a Smazat.
        let right = if hovered {
            let delete_rect = egui::Rect::from_min_size(egui::pos2(rect.right() - 26.0, rect.top() + 1.0), egui::vec2(26.0, 22.0));
            let edit_rect = delete_rect.translate(egui::vec2(-28.0, 0.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(edit_rect), |ui| {
                if icon_button(ui, Icon::Edit, false, true).on_hover_text(t("Upravit")).clicked() {
                    start_edit = Some(id.clone());
                }
            });
            ui.scope_builder(egui::UiBuilder::new().max_rect(delete_rect), |ui| {
                if icon_button(ui, Icon::Trash, false, true).on_hover_text(t("Smazat (do koše)")).clicked() {
                    delete = Some(id.clone());
                }
            });
            edit_rect.left() - 4.0
        } else {
            let time = ui.painter().layout_no_wrap(short_time(*modified), egui::FontId::proportional(12.0), ui.visuals().weak_text_color());
            let pos = egui::pos2(rect.right() - 4.0 - time.size().x, rect.center().y - time.size().y / 2.0);
            let left = pos.x - 6.0;
            ui.painter().galley(pos, time, color);
            left
        };
        let text_left = rect.left() + 24.0;
        let galley = egui::WidgetText::from(title.as_str()).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (right - text_left).max(10.0),
            egui::TextStyle::Body,
        );
        ui.painter().galley(egui::pos2(text_left, rect.center().y - galley.size().y / 2.0), galley, color);
        if row.clicked() {
            start_edit = Some(id.clone());
        }
    }
    if let Some(id) = start_edit
        && let Some(note) = notes.get(profile, &id)
    {
        state.editing = Some((card_id, id, note.text.clone()));
        ui.memory_mut(|m| m.request_focus(egui::Id::new(("telson_card_edit", card_id))));
    }
    if let Some(id) = delete {
        notes.delete(profile, &id);
        if state.editing.as_ref().is_some_and(|e| e.0 == card_id && e.1 == id) {
            state.editing = None;
        }
    }
}

// ---------------------------------------------------------------- Počasí

/// Teplota bez „-0“.
fn temp_text(t: f32) -> String {
    let r = t.round();
    format!("{}", if r == 0.0 { 0.0 } else { r })
}

fn wind_text(wind: f32, kmh: bool) -> String {
    if kmh { format!("{:.0} km/h", wind * 3.6) } else { format!("{wind:.1} m/s") }
}

/// Nastavení karty Počasí: hledání místa, ruční souřadnice, jednotky větru.
fn weather_menu(ui: &mut egui::Ui, id: u64, card: &mut WeatherCard, state: &mut CardsUi) -> bool {
    let mut changed = false;
    match &card.place {
        Some(place) => ui.weak(tr!("Místo: {place}", place = place.name)),
        None => ui.weak(t("Místo zatím není vybrané.")),
    };
    let query = state.place_query.entry(id).or_default();
    let mut submit = false;
    ui.horizontal(|ui| {
        let edit = ui.add(egui::TextEdit::singleline(query).hint_text(t("Město nebo obec")).desired_width(150.0));
        submit = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        submit |= ui.button(t("Hledat")).clicked();
    });
    if submit && !query.trim().is_empty() {
        state.place_search.insert(id, query.trim().to_string());
    }
    if let Some(asked) = state.place_search.get(&id).cloned() {
        match weather::search(&asked) {
            weather::Search::Loading => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak(t("Hledám…"));
                });
                ui.ctx().request_repaint_after(Duration::from_millis(200));
            },
            weather::Search::Failed(error) => {
                ui.weak(tr!("Hledání se nepovedlo: {error}", error = error));
            },
            weather::Search::Done(found) if found.is_empty() => {
                ui.weak(t("Nic nenalezeno."));
            },
            weather::Search::Done(found) => {
                for place in found {
                    let label = if place.detail.is_empty() {
                        place.name.clone()
                    } else {
                        format!("{} – {}", place.name, place.detail)
                    };
                    if ui.selectable_label(card.place.as_ref() == Some(&place), label).clicked() {
                        card.place = Some(place);
                        state.place_search.remove(&id);
                        state.place_query.remove(&id);
                        changed = true;
                    }
                }
            },
        }
    }
    ui.add_space(4.0);
    ui.weak(t("Nebo souřadnice (šířka, délka):"));
    let (lat, lon) = state.coords.entry(id).or_insert_with(|| match &card.place {
        Some(p) => (format!("{:.4}", p.lat), format!("{:.4}", p.lon)),
        None => (String::new(), String::new()),
    });
    let mut apply = false;
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(lat).hint_text("49.8209").desired_width(70.0));
        ui.add(egui::TextEdit::singleline(lon).hint_text("18.2625").desired_width(70.0));
        apply = ui.button(t("Použít")).clicked();
    });
    let parse = |text: &str| text.trim().replace(',', ".").parse::<f64>().ok();
    if apply {
        match (parse(lat), parse(lon)) {
            (Some(la), Some(lo)) if (-90.0..=90.0).contains(&la) && (-180.0..=180.0).contains(&lo) => {
                card.place = Some(Place { name: format!("{la:.4}, {lo:.4}"), detail: String::new(), lat: la, lon: lo });
                changed = true;
            },
            _ => {
                ui.weak(t("Souřadnice nejdou přečíst."));
            },
        }
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.weak(t("Vítr:"));
        if ui.selectable_label(!card.kmh, "m/s").clicked() && card.kmh {
            card.kmh = false;
            changed = true;
        }
        if ui.selectable_label(card.kmh, "km/h").clicked() && !card.kmh {
            card.kmh = true;
            changed = true;
        }
    });
    changed
}

/// Ikona počasí v řádku (čtverec `size`).
fn weather_icon(ui: &mut egui::Ui, symbol: Option<&str>, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    if let Some(symbol) = symbol {
        weather::paint_icon(ui.painter(), rect, symbol, ui.visuals().dark_mode);
    }
}

/// Karta Počasí. Vrací `true` po přepnutí Dnes / Týden (ukládá se).
fn weather_card(ui: &mut egui::Ui, card: &mut WeatherCard) -> bool {
    let mut changed = false;
    let Some(place) = card.place.clone() else {
        ui.weak(t("Vyber místo v nabídce karty (vpravo nahoře)."));
        return false;
    };
    let status = weather::forecast(&place);
    let now = chrono::Local::now();
    if status.loading {
        ui.ctx().request_repaint_after(Duration::from_millis(300));
    } else {
        // Probudit se, až data projdou (nejvýš za 10 minut se podívat znovu).
        let wait = (status.expires - chrono::Utc::now().timestamp()).clamp(5, 600) as u64;
        ui.ctx().request_repaint_after(Duration::from_secs(wait));
    }
    let Some(forecast) = status.forecast.clone() else {
        if status.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak(tr!("Načítám předpověď pro {place}…", place = place.name));
            });
        } else {
            // Zalamovat – chyba může být dlouhá (text odpovědi serveru).
            ui.add(
                egui::Label::new(
                    egui::RichText::new(tr!(
                        "Předpověď nejde načíst: {error}",
                        error = status.error.as_deref().unwrap_or(t("neznámá chyba"))
                    ))
                    .weak(),
                )
                .wrap(),
            );
        }
        return false;
    };
    let current = forecast.current().cloned();
    let width = ui.available_width();

    // ---- Hlavička: místo, den, ikona a teplota; vpravo pocitově, srážky, vítr ----
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(width * 0.5);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(egui::Label::new(egui::RichText::new(&place.name).size(22.0)).truncate())
                .on_hover_text(if place.detail.is_empty() { place.name.clone() } else { place.detail.clone() });
            ui.weak(tr!(
                "{weekday} {day}. {month}.",
                weekday = days()[now.weekday().num_days_from_monday() as usize],
                day = now.day(),
                month = now.month()
            ));
            if let Some(p) = &current {
                ui.horizontal(|ui| {
                    weather_icon(ui, p.symbol.as_deref(), 40.0);
                    ui.label(egui::RichText::new(format!("{} °C", temp_text(p.temp))).size(24.0));
                });
            }
        });
        // Vpravo pevná šířka – popisek se zkrátí, hodnota zůstane celá (i v delších překladech).
        let side = (width * 0.5 - ui.spacing().item_spacing.x).max(60.0);
        ui.vertical(|ui| {
            ui.set_width(side);
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.y = 4.0;
            if let Some(feels) = forecast.feels_like() {
                side_row(ui, side, &t("Pocitově"), |ui| {
                    ui.strong(format!("{} °C", temp_text(feels)));
                });
            }
            side_row(ui, side, &t("Srážky dnes"), |ui| {
                ui.strong(format!("{:.1} mm", forecast.precip_today()));
            });
            if let Some(p) = &current {
                side_row(ui, side, &t("Vítr"), |ui| {
                    wind_arrow(ui, p.wind_dir);
                    ui.strong(wind_text(p.wind, card.kmh));
                });
            }
        });
    });
    ui.add_space(6.0);

    // ---- Dnes / Týden ----
    ui.horizontal(|ui| {
        if ui.selectable_label(!card.week, t("Dnes")).clicked() && card.week {
            card.week = false;
            changed = true;
        }
        if ui.selectable_label(card.week, t("Týden")).clicked() && !card.week {
            card.week = true;
            changed = true;
        }
    });
    ui.add_space(4.0);
    let rows = if card.week { forecast.days(7) } else { forecast.hours(24, 1) };
    if rows.is_empty() {
        ui.weak(t("Předpověď zatím nemá data."));
    }
    // Dnes: 24 hodin po jedné v posuvném seznamu na výšku asi 7 řádků; týden celý.
    let row_height = 22.0;
    let max_height = if card.week { f32::INFINITY } else { 7.0 * row_height };
    egui::ScrollArea::vertical()
        .id_salt("weather_rows_scroll")
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| weather_rows(ui, &rows, card.week, card.kmh));

    // ---- Zdroj a čas ----
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(t("Předpověď z MET.no")).small().weak())
            .on_hover_text(t("Norský meteorologický ústav (api.met.no), data pod licencí CC BY 4.0"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let next = chrono::TimeZone::timestamp_opt(&chrono::Local, status.expires, 0).single();
            let updated = forecast.updated.map(|t| t.with_timezone(&chrono::Local));
            let text = match updated {
                Some(time) => tr!("Aktualizováno {time}", time = format!("{}:{:02}", time.hour(), time.minute())),
                None => String::new(),
            };
            let label = ui.label(egui::RichText::new(text).small().weak());
            let mut hover = String::new();
            if let Some(n) = next {
                hover = tr!("Další dotaz nejdřív v {time}", time = format!("{}:{:02}", n.hour(), n.minute()));
            }
            if let Some(error) = &status.error {
                hover = format!("{hover}\n{}", tr!("Poslední pokus se nepovedl: {error}", error = error));
            }
            if !hover.is_empty() {
                label.on_hover_text(hover);
            }
        });
    });
    changed
}

/// Šipka směru větru (kam fouká), v popisku odkud.
fn wind_arrow(ui: &mut egui::Ui, from: Option<f32>) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
    let Some(from) = from else { return };
    weather::paint_wind_arrow(ui.painter(), rect, from, ui.visuals().text_color());
    response.on_hover_text(format!("{} ({:.0}°)", tr!("Vítr od {direction}", direction = weather::wind_direction_name(from)), from));
}

/// Řádky předpovědi (hodiny nebo dny) v mřížce.
fn weather_rows(ui: &mut egui::Ui, rows: &[weather::Row], week: bool, kmh: bool) {
    egui::Grid::new("weather_rows").num_columns(6).spacing([10.0, 2.0]).min_row_height(20.0).show(ui, |ui| {
        for row in rows {
            if week {
                let day = days_short()[row.date.weekday().num_days_from_monday() as usize].to_lowercase();
                ui.label(tr!("{weekday} {day}. {month}.", weekday = day, day = row.date.day(), month = row.date.month()));
            } else {
                ui.label(format!("{}:00", row.time.hour()));
            }
            weather_icon(ui, row.symbol.as_deref(), 20.0);
            if week {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.strong(format!("{}°", temp_text(row.max)));
                    ui.weak(format!("/ {}°", temp_text(row.min)));
                });
            } else {
                ui.strong(format!("{}°", temp_text(row.temp)));
            }
            ui.label(format!("{:.1} mm", row.precip));
            ui.label(wind_text(row.wind, kmh));
            wind_arrow(ui, row.wind_dir);
            ui.end_row();
        }
    });
}

// ---------------------------------------------------------------- Měna

/// Částka bez zbytečných nul na konci („1“, „12,5“).
fn amount_text(value: f64) -> String {
    let text = currency::format_number(value, 6);
    if text.contains(',') { text.trim_end_matches('0').trim_end_matches(',').to_string() } else { text }
}

fn parse_amount(text: &str) -> Option<f64> {
    text.trim().replace([' ', '\u{a0}'], "").replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0)
}

/// Výběr měny z kurzů zdroje. Vrací `true` po změně.
fn currency_combo(ui: &mut egui::Ui, salt: (&str, u64), value: &mut String, rates: &currency::Rates, source: Source) -> bool {
    let before = value.clone();
    let name = rates.name(value);
    let selected = if name.is_empty() { value.clone() } else { format!("{value} {name}") };
    egui::ComboBox::from_id_salt(salt).width(165.0).truncate().selected_text(selected).show_ui(ui, |ui| {
        for code in rates.codes(source) {
            let label = format!("{code} {}", rates.name(&code));
            ui.selectable_value(value, code, label);
        }
    });
    *value != before
}

/// Karta Měna. Vrací `true`, když se změnilo něco k uložení.
fn currency_card(ui: &mut egui::Ui, id: u64, card: &mut CurrencyCard, state: &mut CardsUi) -> bool {
    let mut changed = false;
    if card.source == Source::Removed {
        ui.weak(t("Zdroj kurzů této karty už není k dispozici – vyber jiný v nabídce karty."));
        return false;
    }
    let status = currency::rates(card.source);
    if status.loading {
        ui.ctx().request_repaint_after(Duration::from_millis(300));
    } else {
        ui.ctx().request_repaint_after(Duration::from_secs(currency::seconds_to_next_check(card.source)));
    }
    let Some(rates) = status.rates.clone() else {
        if status.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak(tr!("Načítám kurzy {source}…", source = card.source.short()));
            });
        } else {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(tr!(
                        "Kurzy nejde načíst: {error}",
                        error = status.error.as_deref().unwrap_or(t("neznámá chyba"))
                    ))
                    .weak(),
                )
                .wrap(),
            );
        }
        return false;
    };

    // ---- Převod / Měny ----
    ui.horizontal(|ui| {
        if ui.selectable_label(!card.list, t("Převod")).clicked() && card.list {
            card.list = false;
            changed = true;
        }
        if ui.selectable_label(card.list, t("Měny")).clicked() && !card.list {
            card.list = true;
            changed = true;
        }
    });
    ui.add_space(6.0);

    if card.list {
        changed |= currency_list(ui, card, &rates);
    } else {
        changed |= currency_convert(ui, id, card, state, &rates);
    }

    // ---- Zdroj a datum ----
    ui.add_space(6.0);
    let fetched = chrono::TimeZone::timestamp_opt(&chrono::Local, status.fetched, 0).single();
    let mut hover = card.source.name().to_string();
    if let Some(time) = fetched {
        let when = tr!(
            "Staženo {day}. {month}. v {time}",
            day = time.day(),
            month = time.month(),
            time = format!("{}:{:02}", time.hour(), time.minute())
        );
        hover = format!("{hover}\n{when}");
    }
    if let Some(error) = &status.error {
        hover = format!("{hover}\n{}", tr!("Poslední pokus se nepovedl: {error}", error = error));
    }
    ui.vertical_centered(|ui| {
        ui.label(
            egui::RichText::new(tr!("Údaje z {source} · kurz z {date}", source = card.source.short(), date = rates.date_text()))
                .small()
                .weak(),
        )
        .on_hover_text(hover);
    });
    changed
}

/// Převod: dvě pole (částka a výsledek – psát jde do obou), výběr měn, prohození.
fn currency_convert(
    ui: &mut egui::Ui,
    id: u64,
    card: &mut CurrencyCard,
    state: &mut CardsUi,
    rates: &currency::Rates,
) -> bool {
    let mut changed = false;
    let result = rates.convert(card.amount, &card.from, &card.to);
    let ids = [egui::Id::new(("telson_money", id, 0)), egui::Id::new(("telson_money", id, 1))];
    let shown = [
        amount_text(card.amount),
        result.map_or_else(|| "—".to_string(), |r| currency::format_number(r, currency::decimals_for(r))),
    ];
    let mut swap = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            for field in 0..2_u8 {
                let index = usize::from(field);
                let focused = ui.memory(|m| m.has_focus(ids[index]));
                let mut text = if focused {
                    state.money_text.get(&(id, field)).cloned().unwrap_or_else(|| shown[index].clone())
                } else {
                    state.money_text.remove(&(id, field));
                    shown[index].clone()
                };
                ui.horizontal(|ui| {
                    let response = ui.add(egui::TextEdit::singleline(&mut text).id(ids[index]).desired_width(110.0));
                    if response.changed() {
                        if let Some(value) = parse_amount(&text) {
                            let amount = if field == 0 {
                                Some(value)
                            } else {
                                rates.convert(value, &card.to, &card.from)
                            };
                            if let Some(amount) = amount {
                                card.amount = amount;
                                changed = true;
                            }
                        }
                    }
                    if response.has_focus() {
                        state.money_text.insert((id, field), text);
                    }
                    let code = if field == 0 { &mut card.from } else { &mut card.to };
                    changed |= currency_combo(ui, ("telson_money_code", id * 2 + u64::from(field)), code, rates, card.source);
                });
            }
        });
        swap = icon_button(ui, Icon::Swap, false, true).on_hover_text(t("Prohodit měny")).clicked();
    });
    if swap {
        // Částka zůstane „stejná hodnota“: nový vstup = dosavadní výsledek.
        if let Some(r) = result {
            card.amount = r;
        }
        std::mem::swap(&mut card.from, &mut card.to);
        changed = true;
    }
    for (code, side) in [(&card.from, t("první")), (&card.to, t("druhá"))] {
        if !rates.per_unit.contains_key(code.as_str()) {
            ui.weak(tr!(
                "Měna {code} ({side}) v kurzech {source} není – vyber jinou.",
                code = code,
                side = side,
                source = card.source.short()
            ));
        }
    }
    changed
}

/// Seznam kurzů vůči cílové měně karty; klik na řádek ji nastaví k převodu.
fn currency_list(ui: &mut egui::Ui, card: &mut CurrencyCard, rates: &currency::Rates) -> bool {
    let mut changed = false;
    let to = card.to.clone();
    ui.weak(tr!("Kolik {to} stojí 1 jednotka (klik = převést)", to = to));
    ui.add_space(2.0);
    let width = ui.available_width();
    egui::ScrollArea::vertical().id_salt("telson_money_list").max_height(7.0 * 22.0).auto_shrink([false, true]).show(
        ui,
        |ui| {
            for code in rates.codes(card.source) {
                if code == to {
                    continue;
                }
                let Some(value) = rates.convert(1.0, &code, &to) else { continue };
                let (rect, response) = ui.allocate_exact_size(egui::vec2(width - 12.0, 22.0), egui::Sense::click());
                if response.hovered() {
                    ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
                }
                let painter = ui.painter();
                let text = ui.visuals().text_color();
                let weak = ui.visuals().weak_text_color();
                let y = rect.center().y;
                painter.text(egui::pos2(rect.left() + 4.0, y), egui::Align2::LEFT_CENTER, &code, egui::FontId::proportional(14.0), text);
                let value_text = format!("{} {to}", currency::format_number(value, currency::decimals_for(value)));
                let value_galley = painter.layout_no_wrap(value_text, egui::FontId::proportional(14.0), text);
                let value_x = rect.right() - 4.0 - value_galley.size().x;
                let name = egui::WidgetText::from(rates.name(&code)).color(weak).into_galley(
                    ui,
                    Some(egui::TextWrapMode::Truncate),
                    (value_x - rect.left() - 56.0).max(10.0),
                    egui::TextStyle::Small,
                );
                let painter = ui.painter();
                painter.galley(egui::pos2(rect.left() + 46.0, y - name.size().y / 2.0), name, weak);
                painter.galley(egui::pos2(value_x, y - value_galley.size().y / 2.0), value_galley, text);
                if response.clicked() {
                    card.from = code.clone();
                    card.amount = 1.0;
                    card.list = false;
                    changed = true;
                }
            }
        },
    );
    changed
}

// ---------------------------------------------------------------- Záložky

/// Jeden řádek záložky: favikona a název; klik = otevřít místo startovací stránky,
/// prostřední tlačítko = do nového tabu.
fn bookmark_row(ui: &mut egui::Ui, bookmark: &crate::bookmarks::Bookmark, indent: f32, env: &mut CardEnv) {
    let row = LinkRow {
        url: &bookmark.url,
        title: &bookmark.title,
        profile: bookmark.profile,
        engine: bookmark.engine,
        experimental: bookmark.experimental,
        right: None,
        dot: None,
    };
    link_row(ui, row, indent, env);
}

/// Řádek s odkazem (záložka, historie).
struct LinkRow<'r> {
    url: &'r str,
    title: &'r str,
    profile: u64,
    engine: Engine,
    experimental: bool,
    /// Slabý text vpravo (čas návštěvy).
    right: Option<String>,
    /// Tečka profilu vlevo (karty „všech profilů“ ve víceprofilovém pohledu).
    dot: Option<egui::Color32>,
}

/// Řádek odkazu: (tečka profilu,) favikona, název, (čas); klik = otevřít místo startovací
/// stránky, prostřední tlačítko = do nového tabu.
fn link_row(ui: &mut egui::Ui, row: LinkRow, indent: f32, env: &mut CardEnv) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 24.0), egui::Sense::click());
    let response = response.on_hover_text(row.url);
    if response.hovered() {
        ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let title = if row.title.trim().is_empty() { row.url } else { row.title };
    let mut left = rect.left() + indent;
    if let Some(color) = row.dot {
        ui.painter().circle_filled(egui::pos2(left + 4.0, rect.center().y), 3.0, color);
        left += 10.0;
    }
    let favicon = env.favicons.get_or_fetch(ui.ctx(), row.url);
    let icon = egui::Rect::from_center_size(egui::pos2(left + 12.0, rect.center().y), egui::vec2(16.0, 16.0));
    let weak = ui.visuals().weak_text_color();
    crate::startpage::paint_favicon(ui.painter(), icon, favicon, title, weak);
    let mut right = rect.right() - 4.0;
    if let Some(text) = row.right {
        let galley = ui.painter().layout_no_wrap(text, egui::FontId::proportional(12.0), weak);
        right -= galley.size().x;
        ui.painter().galley(egui::pos2(right, rect.center().y - galley.size().y / 2.0), galley, weak);
        right -= 8.0;
    }
    let text_left = icon.right() + 8.0;
    let galley = egui::WidgetText::from(title).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (right - text_left).max(10.0),
        egui::TextStyle::Body,
    );
    ui.painter().galley(egui::pos2(text_left, rect.center().y - galley.size().y / 2.0), galley, ui.visuals().text_color());
    let new_tab = response.middle_clicked();
    if (response.clicked() || new_tab)
        && let Ok(url) = url::Url::parse(row.url)
    {
        // Blink bez CEF nejde – jako u zkratek se otevře v Servu.
        let engine = if row.engine == Engine::Blink && !env.cef_available { Engine::Servo } else { row.engine };
        *env.action = Some(StartAction::Open {
            url,
            profile: if env.profiles.get(row.profile).is_some() { row.profile } else { crate::profiles::DEFAULT_PROFILE },
            engine,
            experimental: row.experimental,
            new_tab,
        });
    }
}

/// Karta Záložky: záložky profilu ze zvolené složky (nebo celá lišta se složkami).
fn bookmarks_card(ui: &mut egui::Ui, id: u64, card: &BookmarksCard, env: &mut CardEnv) {
    if env.profiles.get(card.profile).is_none() {
        ui.weak(t("Profil této karty už neexistuje – vyber jiný v nabídce karty."));
        return;
    }
    let bookmarks = env.bookmarks;
    if let Some(folder) = card.folder
        && !bookmarks.folders_for(card.profile).any(|f| f.id == folder)
    {
        ui.weak(t("Složka této karty už neexistuje – vyber jinou v nabídce karty."));
        return;
    }
    let items: Vec<&crate::bookmarks::Bookmark> =
        bookmarks.for_profile(card.profile).filter(|b| b.folder == card.folder).collect();
    let folders: Vec<&crate::bookmarks::Folder> =
        if card.folder.is_none() { bookmarks.folders_for(card.profile).collect() } else { Vec::new() };
    if items.is_empty() && folders.is_empty() {
        ui.weak(t("Tady zatím nejsou žádné záložky."));
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt(("telson_card_bookmarks", id))
        .max_height(10.0 * 24.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for bookmark in &items {
                bookmark_row(ui, bookmark, 0.0, env);
            }
            for folder in &folders {
                let inside: Vec<&crate::bookmarks::Bookmark> =
                    bookmarks.for_profile(card.profile).filter(|b| b.folder == Some(folder.id)).collect();
                let open_id = egui::Id::new(("telson_card_bm_folder", id, folder.id));
                let open = ui.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
                let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::click());
                if response.hovered() {
                    ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
                }
                let color = ui.visuals().text_color();
                let arrow = egui::Rect::from_center_size(egui::pos2(rect.left() + 8.0, rect.center().y), egui::vec2(12.0, 12.0));
                paint_small_icon(ui.painter(), arrow, if open { Icon::ChevronDown } else { Icon::ChevronRight }, color);
                let icon = egui::Rect::from_center_size(egui::pos2(rect.left() + 24.0, rect.center().y), egui::vec2(14.0, 14.0));
                paint_small_icon(ui.painter(), icon, Icon::Folder, color);
                let label = format!("{} ({})", folder.name, inside.len());
                let galley = egui::WidgetText::from(label).into_galley(
                    ui,
                    Some(egui::TextWrapMode::Truncate),
                    (rect.right() - 4.0 - (icon.right() + 8.0)).max(10.0),
                    egui::TextStyle::Body,
                );
                ui.painter().galley(egui::pos2(icon.right() + 8.0, rect.center().y - galley.size().y / 2.0), galley, color);
                if response.clicked() {
                    ui.data_mut(|d| d.insert_temp(open_id, !open));
                }
                if open {
                    for bookmark in &inside {
                        bookmark_row(ui, bookmark, 18.0, env);
                    }
                }
            }
        });
}

// ---------------------------------------------------------------- Historie a Stahování

/// Profily, jejichž položky karta ukazuje; `None` = neexistující profil (karta vyzve).
fn list_profiles(card: &ListCard, env: &CardEnv) -> Option<Vec<u64>> {
    match card.profile {
        Some(p) => env.profiles.get(p).map(|_| vec![p]),
        None => Some(env.profiles.all().iter().filter(|p| env.profiles.view_contains(env.view, p.id)).map(|p| p.id).collect()),
    }
}

/// Tečka profilu u řádku – jen když karta ukazuje víc profilů najednou.
fn profile_dot(env: &CardEnv, shown: &[u64], profile: u64) -> Option<egui::Color32> {
    (shown.len() > 1).then(|| env.profiles.get(profile).map(|p| p.color32())).flatten()
}

/// Karta Historie: naposledy navštívené stránky.
fn history_card(ui: &mut egui::Ui, id: u64, card: &ListCard, env: &mut CardEnv) {
    let Some(shown) = list_profiles(card, env) else {
        ui.weak(t("Profil této karty už neexistuje – vyber jiný v nabídce karty."));
        return;
    };
    let history = env.history;
    let entries = history.recent(&shown, card.count);
    if entries.is_empty() {
        ui.weak(t("Historie je zatím prázdná."));
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt(("telson_card_history", id))
        .max_height(10.0 * 24.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (profile, entry) in entries {
                let dot = profile_dot(env, &shown, profile);
                let row = LinkRow {
                    url: &entry.url,
                    title: &entry.title,
                    profile,
                    engine: entry.engine,
                    experimental: false,
                    right: Some(short_time(entry.last)),
                    dot,
                };
                link_row(ui, row, 0.0, env);
            }
        });
}

/// Karta Stahování: poslední stahování; běžící s průběhem, klik na hotové otevře soubor.
fn downloads_card(ui: &mut egui::Ui, id: u64, card: &ListCard, env: &mut CardEnv) {
    let Some(shown) = list_profiles(card, env) else {
        ui.weak(t("Profil této karty už neexistuje – vyber jiný v nabídce karty."));
        return;
    };
    let list = env.downloads;
    let mut items: Vec<&downloads::Download> = list.items.iter().filter(|d| shown.contains(&d.profile)).collect();
    items.sort_by(|a, b| b.started.cmp(&a.started));
    items.truncate(card.count);
    if items.is_empty() {
        ui.weak(t("Zatím se nic nestahovalo."));
        return;
    }
    if items.iter().any(|d| d.is_active()) {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }
    egui::ScrollArea::vertical()
        .id_salt(("telson_card_downloads", id))
        .max_height(10.0 * 30.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for item in items {
                let width = ui.available_width();
                let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 30.0), egui::Sense::click());
                let exists = item.state == DownloadState::Done && item.path.exists();
                let hover = if exists {
                    format!("{}\n{}", item.path.display(), t("Klik otevře soubor"))
                } else if item.state == DownloadState::Done {
                    format!("{}\n{}", item.path.display(), t("Soubor už na disku není"))
                } else {
                    item.url.clone()
                };
                let response = response.on_hover_text(hover);
                if response.hovered() {
                    ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
                    if exists {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                }
                let text = ui.visuals().text_color();
                let weak = ui.visuals().weak_text_color();
                let mut left = rect.left();
                if let Some(color) = profile_dot(env, &shown, item.profile) {
                    ui.painter().circle_filled(egui::pos2(left + 4.0, rect.center().y), 3.0, color);
                    left += 10.0;
                }
                let favicon = env.favicons.get_or_fetch(ui.ctx(), &item.url);
                let icon = egui::Rect::from_center_size(egui::pos2(left + 12.0, rect.center().y), egui::vec2(16.0, 16.0));
                crate::startpage::paint_favicon(ui.painter(), icon, favicon, &item.file_name, weak);
                // Vpravo stav: průběh, velikost a čas, nebo chyba.
                let status = match item.state {
                    DownloadState::Running => {
                        let percent = item.progress().map(|p| format!("{:.0} % · ", p * 100.0)).unwrap_or_default();
                        format!("{percent}{}/s", downloads::format_size(item.speed))
                    },
                    DownloadState::Paused => t("pozastaveno").to_string(),
                    DownloadState::Done => {
                        format!("{} · {}", downloads::format_size(item.received), short_time(item.started as i64))
                    },
                    DownloadState::Canceled => t("zrušeno").to_string(),
                    DownloadState::Failed => t("nepovedlo se").to_string(),
                };
                let status_color = if item.state == DownloadState::Failed { ui.visuals().error_fg_color } else { weak };
                let status = ui.painter().layout_no_wrap(status, egui::FontId::proportional(12.0), status_color);
                let right = rect.right() - 4.0 - status.size().x;
                let text_left = icon.right() + 8.0;
                let name_color = if item.state == DownloadState::Done && !exists { weak } else { text };
                let name = egui::WidgetText::from(item.file_name.as_str()).color(name_color).into_galley(
                    ui,
                    Some(egui::TextWrapMode::Truncate),
                    (right - 8.0 - text_left).max(10.0),
                    egui::TextStyle::Body,
                );
                let y = if item.is_active() { rect.top() + 4.0 } else { rect.center().y - name.size().y / 2.0 };
                let painter = ui.painter();
                painter.galley(egui::pos2(text_left, y), name, name_color);
                painter.galley(egui::pos2(right, rect.center().y - status.size().y / 2.0 - if item.is_active() { 4.0 } else { 0.0 }), status, status_color);
                // Tenký pruh průběhu pod názvem.
                if item.is_active() {
                    let bar = egui::Rect::from_min_max(egui::pos2(text_left, rect.bottom() - 7.0), egui::pos2(rect.right() - 4.0, rect.bottom() - 4.0));
                    painter.rect_filled(bar, 1.5, ui.visuals().widgets.inactive.bg_fill);
                    if let Some(p) = item.progress() {
                        let done = egui::Rect::from_min_max(bar.min, egui::pos2(bar.left() + bar.width() * p, bar.bottom()));
                        painter.rect_filled(done, 1.5, ui.visuals().selection.bg_fill);
                    }
                }
                if response.clicked() && exists {
                    downloads::open_path(&item.path);
                }
            }
        });
}

/// Řádek v pravé části hlavičky Počasí: popisek vlevo (zkrátí se), hodnota vpravo.
/// `value` přidává prvky zprava doleva.
fn side_row(ui: &mut egui::Ui, width: f32, label: &str, value: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(egui::vec2(width, 18.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        value(ui);
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(egui::RichText::new(label).weak()).truncate()).on_hover_text(label);
        });
    });
}
