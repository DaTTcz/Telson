//! „Rám“ okna Telsonu – okno je bez systémového rámečku, vše kreslíme sami:
//!
//! * hlavní ikona s menu aplikace (vlevo v liště tabů),
//! * tlačítka okna (minimalizovat, maximalizovat, zavřít) vpravo,
//! * přetahování okna za volné místo v liště tabů, změna velikosti za okraje,
//! * boční lišta (obsah panelů doplníme později) a stavový řádek.

use egui::{Color32, Rect, Sense, Stroke, Vec2};
use winit::window::ResizeDirection;

use crate::Engine;
use crate::i18n::t;
use crate::profiles::{Profile, Profiles, View};

/// Velikost tlačítek boční lišty – stejně velká je hlavní ikona a podle ní výška
/// lišty tabů.
pub const SIDEBAR_BUTTON: f32 = 30.0;

/// Šířka tlačítek okna (minimalizovat, maximalizovat, zavřít).
pub const WINDOW_BUTTON: f32 = 34.0;

/// Co udělat s oknem (provede se po vykreslení).
pub enum WindowAction {
    Drag,
    Resize(ResizeDirection),
    ToggleMaximize,
    Minimize,
    Close,
}

/// Volby z menu aplikace.
pub enum MenuAction {
    NewTab(Engine, u64),
    CloseTab,
    ReopenClosedTab,
    SetView(View),
    ShowProfiles,
    BookmarkPage,
    ShowBookmarks,
    ToggleSidebar,
    ToggleBookmarksBar,
    ToggleStatusBar,
    SwitchEngine,
    ToggleExperimental,
    /// Hledání na stránce (Ctrl+F), další / předchozí nález (F3 / Shift+F3).
    Find,
    FindNext,
    FindPrevious,
    /// Přiblížení stránky (Ctrl+plus / minus / 0).
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Minimize,
    ToggleMaximize,
    Settings,
    About,
    CheckUpdates,
    Quit,
}

/// Co menu potřebuje vědět.
pub struct MenuContext<'a> {
    pub profiles: &'a Profiles,
    pub view: View,
    pub active_profile: u64,
    pub cef_available: bool,
    pub is_servo_tab: bool,
    pub experimental: bool,
    pub show_sidebar: bool,
    pub show_bookmarks_bar: bool,
    pub show_status_bar: bool,
    pub maximized: bool,
    /// Je co znovu otevřít (zavřené taby)?
    pub can_reopen: bool,
    /// Aktivní tab má stránku (hledat a přibližovat jde jen v ní).
    pub has_page: bool,
}

/// Panely boční lišty. Které a v jakém pořadí: Nastavení › Boční lišta.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SidebarPanel {
    Bookmarks,
    Downloads,
    History,
    Notes,
    /// Hesla (krok89) – procházení a úpravy uložených hesel.
    Passwords,
}

impl SidebarPanel {
    pub const ALL: [SidebarPanel; 5] = [
        SidebarPanel::Bookmarks,
        SidebarPanel::Downloads,
        SidebarPanel::History,
        SidebarPanel::Notes,
        SidebarPanel::Passwords,
    ];

    fn icon(self) -> ToolIcon {
        match self {
            SidebarPanel::Bookmarks => ToolIcon::Bookmark,
            SidebarPanel::Downloads => ToolIcon::Download,
            SidebarPanel::History => ToolIcon::History,
            SidebarPanel::Notes => ToolIcon::Notes,
            SidebarPanel::Passwords => ToolIcon::Key,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            SidebarPanel::Bookmarks => t("Záložky"),
            SidebarPanel::Downloads => t("Stahování"),
            SidebarPanel::History => t("Historie"),
            SidebarPanel::Notes => t("Poznámky"),
            SidebarPanel::Passwords => t("Hesla"),
        }
    }
}

// ---- Hlavní ikona a menu aplikace ---------------------------------------------------------

fn item(ui: &mut egui::Ui, label: &str, shortcut: &str) -> bool {
    let mut button = egui::Button::new(label);
    if !shortcut.is_empty() {
        button = button.shortcut_text(shortcut);
    }
    let clicked = ui.add(button).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

fn check_item(ui: &mut egui::Ui, checked: bool, label: &str) -> bool {
    let mut value = checked;
    let clicked = ui.checkbox(&mut value, label).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

fn profile_item(ui: &mut egui::Ui, profile: &Profile, cef_available: bool) -> Option<MenuAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        crate::profile_dot(ui, profile.color32());
        ui.label(&profile.name);
        if ui.small_button("Servo").clicked() {
            action = Some(MenuAction::NewTab(Engine::Servo, profile.id));
            ui.close();
        }
        if ui
            .add_enabled(cef_available, egui::Button::new("Blink").small())
            .clicked()
        {
            action = Some(MenuAction::NewTab(Engine::Blink, profile.id));
            ui.close();
        }
    });
    action
}

/// Hlavní ikona Telsonu – kliknutím otevře menu aplikace.
pub fn app_menu(ui: &mut egui::Ui, icon: Option<egui::TextureId>, mc: &MenuContext) -> Option<MenuAction> {
    let mut action: Option<MenuAction> = None;
    // Prázdné tlačítko velikosti ikon boční lišty – ikonu Telsonu na něj nakreslíme.
    let button = egui::Button::new("").min_size(Vec2::splat(SIDEBAR_BUTTON));
    let (response, _) = egui::containers::menu::MenuButton::from_button(button).ui(ui, |ui| {
        ui.set_min_width(240.0);
        ui.menu_button(t("Soubor"), |ui| {
            if item(ui, t("Nový tab"), "Ctrl+T") {
                action = Some(MenuAction::NewTab(Engine::Servo, mc.active_profile));
            }
            if ui
                .add_enabled(mc.cef_available, egui::Button::new(t("Nový tab v Blinku")))
                .clicked()
            {
                action = Some(MenuAction::NewTab(Engine::Blink, mc.active_profile));
                ui.close();
            }
            ui.menu_button(t("Nový tab v profilu"), |ui| {
                for profile in mc.profiles.all() {
                    if let Some(a) = profile_item(ui, profile, mc.cef_available) {
                        action = Some(a);
                    }
                }
            });
            ui.separator();
            if item(ui, t("Zavřít tab"), "Ctrl+W") {
                action = Some(MenuAction::CloseTab);
            }
            if ui
                .add_enabled(
                    mc.can_reopen,
                    egui::Button::new(t("Znovu otevřít zavřený tab")).shortcut_text("Ctrl+Shift+T"),
                )
                .clicked()
            {
                action = Some(MenuAction::ReopenClosedTab);
                ui.close();
            }
        });
        ui.menu_button(t("Upravit"), |ui| {
            let page_item = |ui: &mut egui::Ui, text: &str, shortcut: &str| {
                let clicked = ui
                    .add_enabled(mc.has_page, egui::Button::new(text).shortcut_text(shortcut))
                    .clicked();
                if clicked {
                    ui.close();
                }
                clicked
            };
            if page_item(ui, t("Hledat na stránce…"), "Ctrl+F") {
                action = Some(MenuAction::Find);
            }
            if page_item(ui, t("Najít další"), "F3") {
                action = Some(MenuAction::FindNext);
            }
            if page_item(ui, t("Najít předchozí"), "Shift+F3") {
                action = Some(MenuAction::FindPrevious);
            }
        });
        ui.menu_button(t("Zobrazení"), |ui| {
            if check_item(ui, mc.show_sidebar, t("Boční lišta")) {
                action = Some(MenuAction::ToggleSidebar);
            }
            if check_item(ui, mc.show_bookmarks_bar, t("Lišta záložek")) {
                action = Some(MenuAction::ToggleBookmarksBar);
            }
            if check_item(ui, mc.show_status_bar, t("Stavový řádek")) {
                action = Some(MenuAction::ToggleStatusBar);
            }
            ui.separator();
            for (text, shortcut, zoom) in [
                (t("Přiblížit"), "Ctrl+plus", MenuAction::ZoomIn),
                (t("Oddálit"), "Ctrl+minus", MenuAction::ZoomOut),
                (t("Původní velikost"), "Ctrl+0", MenuAction::ZoomReset),
            ] {
                if ui
                    .add_enabled(mc.has_page, egui::Button::new(text).shortcut_text(shortcut))
                    .clicked()
                {
                    action = Some(zoom);
                    ui.close();
                }
            }
        });
        ui.menu_button(t("Záložky"), |ui| {
            if item(ui, t("Přidat stránku do záložek"), "") {
                action = Some(MenuAction::BookmarkPage);
            }
            if item(ui, t("Správa záložek…"), "") {
                action = Some(MenuAction::ShowBookmarks);
            }
        });
        ui.menu_button(t("Profily"), |ui| {
            ui.weak(t("Pohled"));
            if ui
                .selectable_label(mc.view == View::All, t("Všechny profily"))
                .clicked()
            {
                action = Some(MenuAction::SetView(View::All));
                ui.close();
            }
            for profile in mc.profiles.all() {
                let view = View::Profile(profile.id);
                if ui.selectable_label(mc.view == view, &profile.name).clicked() {
                    action = Some(MenuAction::SetView(view));
                    ui.close();
                }
            }
            for group in mc.profiles.groups() {
                let view = View::Group(group.id);
                let response = ui.add_enabled_ui(!group.members.is_empty(), |ui| {
                    ui.selectable_label(mc.view == view, format!("{} (skupina)", group.name))
                });
                if response.inner.clicked() {
                    action = Some(MenuAction::SetView(view));
                    ui.close();
                }
            }
            ui.separator();
            if item(ui, t("Profily a skupiny…"), "") {
                action = Some(MenuAction::ShowProfiles);
            }
        });
        ui.menu_button(t("Nástroje"), |ui| {
            let label = if mc.is_servo_tab {
                t("Otevřít tab v jádře Blink")
            } else {
                t("Otevřít tab v jádře Servo")
            };
            if ui
                .add_enabled(!mc.is_servo_tab || mc.cef_available, egui::Button::new(label))
                .clicked()
            {
                action = Some(MenuAction::SwitchEngine);
                ui.close();
            }
            let response = ui.add_enabled_ui(mc.is_servo_tab, |ui| {
                let mut value = mc.experimental;
                ui.checkbox(&mut value, t("Experimentální funkce Serva (baňka)"))
            });
            if response.inner.clicked() {
                action = Some(MenuAction::ToggleExperimental);
                ui.close();
            }
        });
        ui.menu_button(t("Okno"), |ui| {
            if item(ui, t("Minimalizovat"), "") {
                action = Some(MenuAction::Minimize);
            }
            let label = if mc.maximized { t("Obnovit") } else { t("Maximalizovat") };
            if item(ui, label, "") {
                action = Some(MenuAction::ToggleMaximize);
            }
        });
        ui.menu_button(t("Nápověda"), |ui| {
            if item(ui, t("Zkontrolovat aktualizace…"), "") {
                action = Some(MenuAction::CheckUpdates);
            }
            if item(ui, t("O Telsonu…"), "") {
                action = Some(MenuAction::About);
            }
        });
        ui.separator();
        if item(ui, t("Nastavení…"), "Ctrl+F12") {
            action = Some(MenuAction::Settings);
        }
        ui.separator();
        if item(ui, t("Ukončit Telson"), "Ctrl+Q") {
            action = Some(MenuAction::Quit);
        }
    });
    // Ikona Telsonu přes tlačítko.
    if let Some(icon) = icon {
        let rect = Rect::from_center_size(response.rect.center(), Vec2::splat(SIDEBAR_BUTTON - 4.0));
        let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter().image(icon, rect, uv, Color32::WHITE);
    }
    response.on_hover_text(t("Menu Telsonu"));
    action
}

// ---- Tab v liště tabů -------------------------------------------------------------------

/// Co tab potřebuje ke kreslení.
pub struct TabLook<'a> {
    pub id: u64,
    pub title: &'a str,
    pub favicon: Option<egui::TextureId>,
    pub blink: bool,
    pub active: bool,
    /// Barva profilu (jen u jiného než výchozího profilu) – proužek dole na tabu.
    pub profile_color: Option<Color32>,
    /// Připnutý tab (jen ikona, bez křížku) / uspaný tab (vybledlý).
    pub pinned: bool,
    pub sleeping: bool,
    /// Popisek po najetí myší (profil, jádro, stav, paměť).
    pub tooltip: &'a str,
    /// Zvuk: `None` = bez ikony, `Some(ztlumeno)` = reproduktor (hraje / ztlumený).
    pub audio: Option<bool>,
    /// Náhled stránky (textura a velikost) do popisku.
    pub thumbnail: Option<(egui::TextureId, Vec2)>,
    /// Stoh tabů: kolik tabů zastupuje (horní řada).
    pub stack_count: Option<usize>,
    /// Tab ve druhé řadě (taby stohu) – jiné ID než týž tab v horní řadě.
    pub second_row: bool,
}

/// Co uživatel s tabem udělal.
pub struct TabResponse {
    pub clicked: bool,
    pub middle_clicked: bool,
    pub close: bool,
    /// Přetahování tabu začalo / skončilo.
    pub drag_started: bool,
    pub drag_released: bool,
    /// Klik na reproduktor (ztlumit / zapnout zvuk).
    pub toggle_mute: bool,
    /// Odpověď egui (kontextové menu tabu).
    pub response: egui::Response,
}

/// Reproduktor: hraje (vlnky) nebo ztlumený (křížek).
pub fn paint_speaker(painter: &egui::Painter, rect: Rect, muted: bool, color: Color32) {
    let c = rect.center();
    let s = rect.height() / 16.0;
    let body = vec![
        c + Vec2::new(-6.0, -2.5) * s,
        c + Vec2::new(-3.0, -2.5) * s,
        c + Vec2::new(1.0, -6.0) * s,
        c + Vec2::new(1.0, 6.0) * s,
        c + Vec2::new(-3.0, 2.5) * s,
        c + Vec2::new(-6.0, 2.5) * s,
    ];
    painter.add(egui::Shape::convex_polygon(body, color, Stroke::NONE));
    let stroke = Stroke::new(1.4_f32, color);
    if muted {
        painter.line_segment([c + Vec2::new(3.5, -3.0) * s, c + Vec2::new(8.5, 3.0) * s], stroke);
        painter.line_segment([c + Vec2::new(3.5, 3.0) * s, c + Vec2::new(8.5, -3.0) * s], stroke);
    } else {
        for radius in [4.0_f32, 7.0] {
            let points: Vec<egui::Pos2> = (0..=8)
                .map(|i| {
                    let a = -0.8 + 1.6 * i as f32 / 8.0;
                    c + Vec2::new(1.5 + radius * a.cos(), radius * a.sin()) * s
                })
                .collect();
            painter.add(egui::Shape::line(points, stroke));
        }
    }
}

/// ID tabu v egui (podle stálého ID tabu) – podle něj se pozná přetahovaný tab.
pub fn tab_id(tab: u64) -> egui::Id {
    egui::Id::new(("telson_tab", tab))
}

/// Tab jako jeden celek: společné pozadí, ikona stránky, titulek, značka Blinku
/// a zavírací křížek. Aktivní tab je zvýrazněný, tab jiného profilu má dole proužek
/// barvy profilu. Tab se kreslí do `rect` (polohu určuje lišta – kvůli přetahování).
/// `clip` = viditelná část pruhu tabů (při posouvání je tab vidět jen zčásti).
pub fn tab_button(ui: &mut egui::Ui, rect: Rect, clip: Rect, look: &TabLook) -> TabResponse {
    let id = if look.second_row { tab_id(look.id).with("stack_row") } else { tab_id(look.id) };
    let visible = rect.intersect(clip);
    let response = ui.interact(visible, id, Sense::click_and_drag());
    // Křížek: viditelný na aktivním tabu a na tabu pod myší (a když je tab dost široký).
    let close_rect = Rect::from_center_size(
        egui::pos2(rect.right() - 13.0, rect.center().y),
        Vec2::splat(18.0),
    );
    let show_close = (look.active || response.hovered() || ui.rect_contains_pointer(close_rect))
        && rect.width() >= 72.0
        && !look.pinned;
    let show_close = show_close && clip.contains_rect(close_rect);
    let close = show_close.then(|| ui.interact(close_rect, id.with("close"), Sense::click()));

    let visuals = ui.visuals();
    let hovered = response.hovered() || close.as_ref().is_some_and(|c| c.hovered());
    let (fill, text) = if look.active {
        (visuals.selection.bg_fill, visuals.selection.stroke.color)
    } else if hovered {
        (visuals.widgets.hovered.weak_bg_fill, visuals.widgets.hovered.text_color())
    } else {
        (visuals.widgets.inactive.weak_bg_fill, visuals.widgets.inactive.text_color())
    };
    let painter = ui.painter_at(visible);
    // Stoh: za tabem vykukují další „karty“ (dvě linky nad horním okrajem).
    if look.stack_count.is_some() {
        let back = ui.painter_at(visible.expand2(Vec2::new(0.0, 4.0)));
        for (inset, offset, alpha) in [(10.0, 4.0, 0.35), (5.0, 2.0, 0.6)] {
            let line = Rect::from_min_max(
                egui::pos2(rect.left() + inset, rect.top() - offset),
                egui::pos2(rect.right() - inset, rect.top() - offset + 2.0),
            );
            back.rect_filled(line, 1.0, fill.gamma_multiply(alpha));
        }
    }
    painter.rect_filled(rect, 6.0, fill);
    if let Some(color) = look.profile_color {
        let strip = Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 3.0), rect.right_bottom());
        painter.rect_filled(
            strip,
            egui::CornerRadius {
                nw: 0,
                ne: 0,
                sw: 6,
                se: 6,
            },
            color,
        );
    }

    // Ikona stránky vlevo (u nejužšího tabu uprostřed).
    let icon_x = (rect.left() + 16.0).min(rect.center().x);
    let icon = Rect::from_center_size(egui::pos2(icon_x, rect.center().y), Vec2::splat(16.0));
    crate::paint_favicon(&painter, icon, look.favicon, text.gamma_multiply(0.7), look.sleeping);
    // Uspaný tab: vybledlý titulek.
    let text = if look.sleeping { text.gamma_multiply(0.55) } else { text };

    // Vpravo křížek a značka Blinku, mezi nimi titulek (zkrácený „…“).
    let mut right = rect.right() - 6.0;
    if show_close {
        right = close_rect.left() - 2.0;
    }
    if look.blink {
        let blink = Rect::from_center_size(egui::pos2(right - 8.0, rect.center().y), Vec2::splat(14.0));
        crate::paint_engine_icon(&painter, blink, crate::Engine::Blink, true);
        right = blink.left() - 3.0;
    }
    // Počet tabů ve stohu.
    if let Some(count) = look.stack_count {
        if right - (rect.left() + 26.0) >= 22.0 {
            let badge = Rect::from_center_size(egui::pos2(right - 10.0, rect.center().y), Vec2::new(18.0, 15.0));
            painter.rect_filled(badge, 7.0, text.gamma_multiply(0.22));
            painter.text(
                badge.center(),
                egui::Align2::CENTER_CENTER,
                count.to_string(),
                egui::FontId::proportional(10.5),
                text,
            );
            right = badge.left() - 3.0;
        }
    }
    // Reproduktor (kliknutím ztlumit / zapnout zvuk) – jen když je na něj místo.
    let mut toggle_mute = false;
    if let Some(muted) = look.audio {
        if right - (rect.left() + 26.0) >= 18.0 {
            let speaker = Rect::from_center_size(egui::pos2(right - 9.0, rect.center().y), Vec2::splat(18.0));
            let speaker_response = ui.interact(speaker, id.with("audio"), Sense::click());
            if speaker_response.hovered() {
                painter.circle_filled(speaker.center(), 9.0, text.gamma_multiply(0.25));
            }
            let color = if muted { text.gamma_multiply(0.6) } else { text };
            paint_speaker(&painter, speaker.shrink(2.0), muted, color);
            toggle_mute = speaker_response
                .on_hover_text(if muted { t("Zapnout zvuk tabu") } else { t("Ztlumit tab") })
                .clicked();
            right = speaker.left() - 2.0;
        }
    }
    let text_left = icon.right() + 7.0;
    let max_width = (right - text_left).max(0.0);
    if max_width > 8.0 {
        let mut job = egui::text::LayoutJob::simple_singleline(
            look.title.to_string(),
            egui::FontId::proportional(13.0),
            text,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(max_width);
        let galley = painter.layout_job(job);
        let pos = egui::pos2(text_left, rect.center().y - galley.size().y / 2.0);
        painter.galley(pos, galley, text);
    }

    let mut close_clicked = false;
    if let Some(close) = &close {
        let c = close_rect.center();
        if close.hovered() {
            painter.circle_filled(c, 9.0, text.gamma_multiply(0.25));
        }
        let s = 4.0;
        let stroke = Stroke::new(1.4_f32, text);
        painter.line_segment([c + Vec2::new(-s, -s), c + Vec2::new(s, s)], stroke);
        painter.line_segment([c + Vec2::new(-s, s), c + Vec2::new(s, -s)], stroke);
        close_clicked = close.clicked();
    }

    let response = response.on_hover_ui(|ui| {
        if let Some((texture, size)) = look.thumbnail {
            ui.add(egui::Image::new(egui::load::SizedTexture::new(texture, size)));
            ui.add_space(4.0);
        }
        ui.label(look.tooltip);
    });
    TabResponse {
        clicked: response.clicked() && !close_clicked && !toggle_mute,
        drag_started: response.drag_started(),
        drag_released: response.drag_stopped(),
        middle_clicked: response.middle_clicked(),
        close: close_clicked,
        toggle_mute,
        response,
    }
}

/// Šipka dolů (seznam tabů) doprostřed `rect`.
pub fn paint_chevron_down(ui: &egui::Ui, rect: Rect) {
    let c = rect.center();
    let stroke = Stroke::new(2.0_f32, ui.visuals().widgets.inactive.fg_stroke.color);
    let points = vec![c + Vec2::new(-5.0, -2.5), c + Vec2::new(0.0, 2.5), c + Vec2::new(5.0, -2.5)];
    ui.painter().add(egui::Shape::line(points, stroke));
}

// ---- Tlačítka okna ----------------------------------------------------------------------

#[derive(Clone, Copy)]
enum WindowButton {
    Minimize,
    Maximize { maximized: bool },
    Close,
}

fn window_button(ui: &mut egui::Ui, kind: WindowButton) -> egui::Response {
    let size = Vec2::new(WINDOW_BUTTON, SIDEBAR_BUTTON);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let visuals = ui.visuals();
    let hovered = response.hovered();
    let (bg, fg) = match (kind, hovered) {
        (WindowButton::Close, true) => (Color32::from_rgb(0xc4, 0x2b, 0x1c), Color32::WHITE),
        (_, true) => (visuals.widgets.hovered.weak_bg_fill, visuals.strong_text_color()),
        _ => (Color32::TRANSPARENT, visuals.text_color()),
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, bg);
    let c = rect.center();
    let s = 5.0;
    let stroke = Stroke::new(1.2_f32, fg);
    match kind {
        WindowButton::Minimize => {
            painter.line_segment([c + Vec2::new(-s, 0.0), c + Vec2::new(s, 0.0)], stroke);
        },
        WindowButton::Maximize { maximized: false } => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::splat(2.0 * s)),
                0.0,
                stroke,
                egui::StrokeKind::Inside,
            );
        },
        WindowButton::Maximize { maximized: true } => {
            // Dva překrývající se čtverečky = „obnovit“.
            let back = Rect::from_center_size(c + Vec2::new(1.5, -1.5), Vec2::splat(1.6 * s));
            let front = Rect::from_center_size(c + Vec2::new(-1.5, 1.5), Vec2::splat(1.6 * s));
            painter.rect_stroke(back, 0.0, stroke, egui::StrokeKind::Inside);
            painter.rect_filled(front, 0.0, if hovered { bg } else { visuals.panel_fill });
            painter.rect_stroke(front, 0.0, stroke, egui::StrokeKind::Inside);
        },
        WindowButton::Close => {
            painter.line_segment([c + Vec2::new(-s, -s), c + Vec2::new(s, s)], stroke);
            painter.line_segment([c + Vec2::new(-s, s), c + Vec2::new(s, -s)], stroke);
        },
    }
    response
}

/// Tlačítka okna (zavřít, maximalizovat, minimalizovat). Volat v rozložení zprava doleva.
pub fn window_buttons(ui: &mut egui::Ui, maximized: bool) -> Option<WindowAction> {
    let mut action = None;
    if window_button(ui, WindowButton::Close).on_hover_text(t("Zavřít")).clicked() {
        action = Some(WindowAction::Close);
    }
    let hint = if maximized { t("Obnovit") } else { t("Maximalizovat") };
    if window_button(ui, WindowButton::Maximize { maximized })
        .on_hover_text(hint)
        .clicked()
    {
        action = Some(WindowAction::ToggleMaximize);
    }
    if window_button(ui, WindowButton::Minimize)
        .on_hover_text(t("Minimalizovat"))
        .clicked()
    {
        action = Some(WindowAction::Minimize);
    }
    action
}

/// Volné místo v liště tabů: přetahování okna, dvojklik = maximalizovat.
pub fn drag_area(ui: &mut egui::Ui) -> Option<WindowAction> {
    let size = Vec2::new(ui.available_width(), ui.available_height().max(24.0));
    let (_, drag) = ui.allocate_exact_size(size, Sense::click_and_drag());
    if drag.double_clicked() {
        Some(WindowAction::ToggleMaximize)
    } else if drag.drag_started() {
        Some(WindowAction::Drag)
    } else {
        None
    }
}

/// Šířka šipek na posouvání tabů.
pub const SCROLL_ARROW: f32 = 16.0;

/// Šipka na posouvání pruhu tabů (vlevo / vpravo).
pub fn scroll_arrow(left: bool, enabled: bool) -> impl egui::Widget {
    move |ui: &mut egui::Ui| {
        let (rect, response) = ui.allocate_exact_size(Vec2::new(SCROLL_ARROW, SIDEBAR_BUTTON), Sense::click());
        let visuals = ui.visuals();
        if response.hovered() && enabled {
            ui.painter().rect_filled(rect, 5.0, visuals.widgets.hovered.weak_bg_fill);
        }
        let mut color = visuals.widgets.inactive.fg_stroke.color;
        if !enabled {
            color = color.gamma_multiply(0.3);
        }
        let c = rect.center();
        let d = if left { 1.0 } else { -1.0 };
        let points = vec![
            c + Vec2::new(2.5 * d, -5.0),
            c + Vec2::new(-2.5 * d, 0.0),
            c + Vec2::new(2.5 * d, 5.0),
        ];
        ui.painter().add(egui::Shape::line(points, Stroke::new(2.0_f32, color)));
        response.on_hover_text(if left { t("Posunout taby doleva") } else { t("Posunout taby doprava") })
    }
}

/// Okraje okna: změna velikosti (okno nemá systémový rámeček).
pub fn resize_edges(ctx: &egui::Context, maximized: bool) -> Option<WindowAction> {
    if maximized {
        return None;
    }
    let screen = ctx.content_rect();
    let pos = ctx.input(|i| i.pointer.hover_pos())?;
    let margin = 5.0;
    let left = pos.x <= screen.left() + margin;
    let right = pos.x >= screen.right() - margin;
    let top = pos.y <= screen.top() + margin;
    let bottom = pos.y >= screen.bottom() - margin;
    let (direction, cursor) = match (left, right, top, bottom) {
        (true, _, true, _) => (ResizeDirection::NorthWest, egui::CursorIcon::ResizeNorthWest),
        (_, true, true, _) => (ResizeDirection::NorthEast, egui::CursorIcon::ResizeNorthEast),
        (true, _, _, true) => (ResizeDirection::SouthWest, egui::CursorIcon::ResizeSouthWest),
        (_, true, _, true) => (ResizeDirection::SouthEast, egui::CursorIcon::ResizeSouthEast),
        (true, ..) => (ResizeDirection::West, egui::CursorIcon::ResizeWest),
        (_, true, ..) => (ResizeDirection::East, egui::CursorIcon::ResizeEast),
        (_, _, true, _) => (ResizeDirection::North, egui::CursorIcon::ResizeNorth),
        (_, _, _, true) => (ResizeDirection::South, egui::CursorIcon::ResizeSouth),
        _ => return None,
    };
    ctx.set_cursor_icon(cursor);
    ctx.input(|i| i.pointer.primary_pressed())
        .then_some(WindowAction::Resize(direction))
}

// ---- Ikona boční lišty ------------------------------------------------------------------

/// Tlačítko „zobrazit / skrýt boční lištu“ (obdélník se svislým pruhem vlevo).
pub fn sidebar_button(visible: bool) -> impl egui::Widget {
    move |ui: &mut egui::Ui| {
        let size = Vec2::splat(ui.spacing().interact_size.y);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let visuals = ui.style().interact_selectable(&response, visible);
        ui.painter().rect(
            rect,
            visuals.corner_radius,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
            egui::StrokeKind::Inside,
        );
        let icon = Rect::from_center_size(rect.center(), Vec2::new(rect.width() * 0.62, rect.height() * 0.5));
        let stroke = Stroke::new(1.3_f32, visuals.fg_stroke.color);
        ui.painter().rect_stroke(icon, 1.5, stroke, egui::StrokeKind::Inside);
        let bar = Rect::from_min_size(icon.min, Vec2::new(icon.width() * 0.32, icon.height()));
        ui.painter().rect_filled(bar, 1.5, visuals.fg_stroke.color);
        response
    }
}

// ---- Ikony nástrojové lišty -----------------------------------------------------------

/// Kreslené ikony (tenké čáry jako ve Vivaldi – emoji v písmu egui vypadají všelijak).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolIcon {
    Home,
    Reload,
    Stop,
    Back,
    Forward,
    Rewind,
    FastForward,
    Download,
    User,
    Search,
    Lock,
    LockOpen,
    Swap,
    Info,
    Bookmark,
    History,
    Notes,
    /// Ozubené kolo (Všeobecné).
    Gear,
    /// Paleta s barvami (Vzhled).
    Palette,
    /// Dva taby (Taby).
    Tabs,
    /// Klíč (Nástrojová lišta).
    Wrench,
    /// Okno s pruhem vlevo (Boční lišta).
    Sidebar,
    /// Klíč (Hesla).
    Key,
}

/// Nakreslí ikonu do `rect` (asi 18 × 18 px uprostřed).
pub fn paint_tool_icon(painter: &egui::Painter, rect: Rect, icon: ToolIcon, color: Color32) {
    let c = rect.center();
    let s = rect.height().min(rect.width()) / 30.0 * 1.0;
    let p = |x: f32, y: f32| c + Vec2::new(x * s, y * s);
    let stroke = Stroke::new(1.6_f32, color);
    let line = |points: Vec<egui::Pos2>| {
        painter.add(egui::Shape::line(points, stroke));
    };
    let arc = |center: egui::Pos2, radius: f32, from: f32, to: f32| -> Vec<egui::Pos2> {
        (0..=24)
            .map(|i| {
                let a = from + (to - from) * i as f32 / 24.0;
                center + Vec2::angled(a) * radius
            })
            .collect()
    };
    match icon {
        ToolIcon::Home => {
            line(vec![p(-8.0, -0.5), p(0.0, -8.0), p(8.0, -0.5)]);
            line(vec![p(-5.5, -2.5), p(-5.5, 7.5), p(-1.8, 7.5), p(-1.8, 2.5), p(1.8, 2.5), p(1.8, 7.5), p(5.5, 7.5), p(5.5, -2.5)]);
        },
        ToolIcon::Reload => {
            let r = 6.5 * s;
            let from = -std::f32::consts::FRAC_PI_2 + 0.5;
            let to = from + std::f32::consts::TAU - 1.1;
            line(arc(c, r, from, to));
            // Šipka na konci oblouku.
            let end = c + Vec2::angled(to) * r;
            let tangent = Vec2::angled(to + std::f32::consts::FRAC_PI_2);
            let normal = Vec2::angled(to);
            line(vec![end - tangent * (3.5 * s) + normal * (2.5 * s), end, end - tangent * (3.5 * s) - normal * (2.5 * s)]);
        },
        ToolIcon::Stop => {
            line(vec![p(-6.0, -6.0), p(6.0, 6.0)]);
            line(vec![p(-6.0, 6.0), p(6.0, -6.0)]);
        },
        ToolIcon::Back | ToolIcon::Forward => {
            let d = if icon == ToolIcon::Back { 1.0 } else { -1.0 };
            line(vec![p(7.5 * d, 0.0), p(-7.5 * d, 0.0)]);
            line(vec![p(-2.0 * d, -5.5), p(-7.5 * d, 0.0), p(-2.0 * d, 5.5)]);
        },
        ToolIcon::Rewind | ToolIcon::FastForward => {
            // Šipka ke svislé čárce (na začátek / na konec).
            let d = if icon == ToolIcon::Rewind { 1.0 } else { -1.0 };
            line(vec![p(-7.5 * d, -6.0), p(-7.5 * d, 6.0)]);
            line(vec![p(7.0 * d, 0.0), p(-5.0 * d, 0.0)]);
            line(vec![p(0.0, -5.0), p(-5.0 * d, 0.0), p(0.0, 5.0)]);
        },
        ToolIcon::Download => {
            line(vec![p(0.0, -8.0), p(0.0, 3.0)]);
            line(vec![p(-4.5, -1.5), p(0.0, 3.0), p(4.5, -1.5)]);
            line(vec![p(-7.5, 3.5), p(-7.5, 7.5), p(7.5, 7.5), p(7.5, 3.5)]);
        },
        ToolIcon::User => {
            painter.circle_stroke(p(0.0, -3.5), 3.8 * s, stroke);
            line(arc(p(0.0, 9.0), 7.5 * s, -std::f32::consts::PI + 0.25, -0.25));
        },
        ToolIcon::Search => {
            painter.circle_stroke(p(-1.5, -1.5), 5.0 * s, stroke);
            line(vec![p(2.3, 2.3), p(7.0, 7.0)]);
        },
        ToolIcon::Lock | ToolIcon::LockOpen => {
            let body = Rect::from_min_max(p(-5.5, -1.0), p(5.5, 7.5));
            painter.rect_stroke(body, 1.5, stroke, egui::StrokeKind::Middle);
            // Oblouk třmenu; u odemčeného zámku je zvednutý a vpravo „vyskočený“.
            let (lift, right_end) = if icon == ToolIcon::Lock { (0.0, -1.0) } else { (-2.5, -5.0) };
            let mut shackle = vec![p(-3.5, -1.0)];
            shackle.extend(arc(p(0.0, -4.0 + lift), 3.5 * s, -std::f32::consts::PI, 0.0));
            shackle.push(p(3.5, right_end));
            line(shackle);
        },
        ToolIcon::Swap => {
            line(vec![p(-7.0, -3.0), p(7.0, -3.0)]);
            line(vec![p(3.5, -6.5), p(7.0, -3.0), p(3.5, 0.5)]);
            line(vec![p(7.0, 3.5), p(-7.0, 3.5)]);
            line(vec![p(-3.5, 0.0), p(-7.0, 3.5), p(-3.5, 7.0)]);
        },
        ToolIcon::Bookmark => {
            // Záložka (stužka se zářezem dole).
            painter.add(egui::Shape::closed_line(
                vec![p(-5.5, -8.0), p(5.5, -8.0), p(5.5, 8.0), p(0.0, 3.5), p(-5.5, 8.0)],
                stroke,
            ));
        },
        ToolIcon::History => {
            // Hodiny se šipkou zpět.
            let r = 7.0 * s;
            let from = -std::f32::consts::PI * 0.9;
            line(arc(c, r, from, from + std::f32::consts::TAU * 0.85));
            let start = c + Vec2::angled(from) * r;
            line(vec![start + Vec2::new(-0.5, -4.0) * s, start, start + Vec2::new(4.0, 0.5) * s]);
            line(vec![p(0.0, -4.0), p(0.0, 0.0), p(3.0, 2.5)]);
        },
        ToolIcon::Gear => {
            // Osm zubů: vrchol zubu na poloměru 8, prohlubeň na 6.
            let tooth = std::f32::consts::TAU / 8.0;
            let mut points = Vec::new();
            for k in 0..8 {
                let a = k as f32 * tooth;
                for (angle, radius) in [(a - 0.2, 8.0), (a + 0.2, 8.0), (a + 0.36, 6.0), (a + tooth - 0.36, 6.0)] {
                    points.push(c + Vec2::angled(angle) * (radius * s));
                }
            }
            painter.add(egui::Shape::closed_line(points, stroke));
            painter.circle_stroke(c, 2.6 * s, stroke);
        },
        ToolIcon::Palette => {
            // Paleta: kruh s výřezem vpravo dole, tři skvrny barvy a otvor na palec.
            let from = 0.35_f32;
            let to = std::f32::consts::TAU - 0.15;
            let mut points = arc(c, 8.0 * s, from, to);
            points.push(p(4.0, 1.0));
            points.push(p(3.5, 4.0));
            painter.add(egui::Shape::closed_line(points, stroke));
            for (x, y) in [(-3.5, -3.5), (1.5, -4.5), (-4.5, 1.5)] {
                painter.circle_filled(p(x, y), 1.4 * s, color);
            }
            painter.circle_stroke(p(-0.5, 4.0), 1.5 * s, stroke);
        },
        ToolIcon::Tabs => {
            line(vec![p(-9.0, 6.5), p(9.0, 6.5)]);
            line(vec![p(-7.5, 6.5), p(-7.5, -3.5), p(-5.5, -5.5), p(0.5, -5.5), p(2.5, -3.5), p(2.5, 6.5)]);
            line(vec![p(2.5, -1.5), p(4.0, -3.0), p(6.5, -3.0), p(8.0, -1.5), p(8.0, 6.5)]);
        },
        ToolIcon::Wrench => {
            // Rukojeť a hlava s otevřenými čelistmi vpravo nahoře.
            let head = p(3.5, -3.5);
            let r = 4.5 * s;
            let jaw = -std::f32::consts::FRAC_PI_4;
            line(arc(head, r, jaw + 0.6, jaw + std::f32::consts::TAU - 0.6));
            line(vec![head + Vec2::angled(jaw + 0.6) * r, head + Vec2::angled(jaw) * (1.5 * s)]);
            line(vec![head + Vec2::angled(jaw - 0.6) * r, head + Vec2::angled(jaw) * (1.5 * s)]);
            let thick = Stroke::new(3.0_f32, color);
            painter.line_segment([p(-7.0, 7.0), p(0.3, -0.3)], thick);
        },
        ToolIcon::Key => {
            // Kroužek vlevo nahoře, dřík šikmo dolů s dvěma zuby.
            let ring = p(-4.0, -4.0);
            painter.circle_stroke(ring, 4.5 * s, stroke);
            painter.circle_filled(ring, 1.2 * s, color);
            line(vec![p(-0.8, -0.8), p(8.0, 8.0)]);
            line(vec![p(4.5, 4.5), p(2.3, 6.7)]);
            line(vec![p(6.8, 6.8), p(4.8, 8.8)]);
        },
        ToolIcon::Sidebar => {
            let frame = Rect::from_min_max(p(-9.0, -7.0), p(9.0, 7.0));
            painter.rect_stroke(frame, 1.5, stroke, egui::StrokeKind::Middle);
            painter.rect_filled(Rect::from_min_max(p(-9.0, -7.0), p(-3.5, 7.0)), 1.5, color);
        },
        ToolIcon::Notes => {
            // List papíru s řádky.
            painter.rect_stroke(Rect::from_min_max(p(-6.0, -8.0), p(6.0, 8.0)), 1.5, stroke, egui::StrokeKind::Middle);
            for y in [-4.0, -0.5, 3.0] {
                line(vec![p(-3.0, y), p(3.0, y)]);
            }
        },
        ToolIcon::Info => {
            painter.circle_stroke(c, 7.0 * s, stroke);
            line(vec![p(0.0, -0.5), p(0.0, 4.5)]);
            painter.circle_filled(p(0.0, -3.5), 1.1 * s, color);
        },
    }
}

// ---- Malé kreslené ikony (řádky seznamů, malá tlačítka) ---------------------------------
// Písmo egui nemá spolehlivě šipky, složku ani koš – Telson ikony kreslí sám.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmallIcon {
    Note,
    Folder,
    NewFolder,
    Trash,
    ChevronRight,
    ChevronDown,
    Plus,
    Minus,
    Markdown,
    ArrowUp,
    ArrowDown,
    Close,
    Bold,
    Italic,
    Heading,
    List,
    Task,
    Link,
    /// Tužka (upravit).
    Edit,
    /// Tři tečky (menu karty).
    More,
    /// Dvě šipky dolů a nahoru (prohodit).
    Swap,
    Pause,
    Play,
    ArrowLeft,
    ArrowRight,
    ChevronUp,
    /// Obrázek (rámeček s horami a sluncem).
    Image,
    /// Výstražný trojúhelník.
    Warning,
    /// Kruhová šipka (zkusit znovu).
    Retry,
    /// Klíč (hesla).
    Key,
    /// Oko (ukázat heslo).
    Eye,
    /// Přeškrtnuté oko (skrýt heslo).
    EyeOff,
    /// Dva listy přes sebe (kopírovat).
    Copy,
}

/// Nakreslí malou ikonu do `rect` (návrh v mřížce 16 × 16 kolem středu).
pub fn paint_small_icon(painter: &egui::Painter, rect: Rect, icon: SmallIcon, color: Color32) {
    let c = rect.center();
    let s = rect.height().min(rect.width()) / 16.0;
    let p = |x: f32, y: f32| c + Vec2::new(x * s, y * s);
    let stroke = Stroke::new(1.2_f32, color);
    let line = |points: Vec<egui::Pos2>| {
        painter.add(egui::Shape::line(points, stroke));
    };
    let closed = |points: Vec<egui::Pos2>| {
        painter.add(egui::Shape::closed_line(points, stroke));
    };
    let folder = || closed(vec![p(-7.0, -5.0), p(-2.5, -5.0), p(-0.5, -3.0), p(7.0, -3.0), p(7.0, 5.5), p(-7.0, 5.5)]);
    match icon {
        SmallIcon::Note => {
            closed(vec![p(-5.0, -7.0), p(2.0, -7.0), p(5.0, -4.0), p(5.0, 7.0), p(-5.0, 7.0)]);
            for y in [-2.5, 0.5, 3.5] {
                line(vec![p(-2.5, y), p(2.5, y)]);
            }
        },
        SmallIcon::Folder => folder(),
        SmallIcon::NewFolder => {
            folder();
            line(vec![p(-2.5, 1.25), p(2.5, 1.25)]);
            line(vec![p(0.0, -1.25), p(0.0, 3.75)]);
        },
        SmallIcon::Trash => {
            line(vec![p(-6.0, -4.5), p(6.0, -4.5)]);
            line(vec![p(-2.0, -4.5), p(-2.0, -6.5), p(2.0, -6.5), p(2.0, -4.5)]);
            line(vec![p(-4.5, -4.5), p(-3.5, 6.5), p(3.5, 6.5), p(4.5, -4.5)]);
            line(vec![p(-1.3, -2.0), p(-1.1, 4.0)]);
            line(vec![p(1.3, -2.0), p(1.1, 4.0)]);
        },
        SmallIcon::ChevronRight => line(vec![p(-1.5, -4.0), p(2.5, 0.0), p(-1.5, 4.0)]),
        SmallIcon::ChevronDown => line(vec![p(-4.0, -1.5), p(0.0, 2.5), p(4.0, -1.5)]),
        SmallIcon::Plus => {
            line(vec![p(-5.0, 0.0), p(5.0, 0.0)]);
            line(vec![p(0.0, -5.0), p(0.0, 5.0)]);
        },
        SmallIcon::Minus => line(vec![p(-5.0, 0.0), p(5.0, 0.0)]),
        SmallIcon::Markdown => {
            // „M↓“ v rámečku jako ve Vivaldi.
            painter.rect_stroke(
                Rect::from_min_max(p(-8.0, -5.5), p(8.0, 5.5)),
                2.0,
                stroke,
                egui::StrokeKind::Middle,
            );
            line(vec![p(-5.5, 3.0), p(-5.5, -3.0), p(-3.25, -0.5), p(-1.0, -3.0), p(-1.0, 3.0)]);
            line(vec![p(3.5, -3.0), p(3.5, 3.0)]);
            line(vec![p(1.5, 1.0), p(3.5, 3.0), p(5.5, 1.0)]);
        },
        SmallIcon::ArrowUp => {
            line(vec![p(0.0, 5.0), p(0.0, -5.0)]);
            line(vec![p(-4.0, -1.0), p(0.0, -5.0), p(4.0, -1.0)]);
        },
        SmallIcon::ArrowDown => {
            line(vec![p(0.0, -5.0), p(0.0, 5.0)]);
            line(vec![p(-4.0, 1.0), p(0.0, 5.0), p(4.0, 1.0)]);
        },
        SmallIcon::Close => {
            line(vec![p(-4.0, -4.0), p(4.0, 4.0)]);
            line(vec![p(4.0, -4.0), p(-4.0, 4.0)]);
        },
        SmallIcon::Bold => {
            // Silné „B“.
            let bold = Stroke::new(2.0_f32, color);
            let thick = |points: Vec<egui::Pos2>| {
                painter.add(egui::Shape::line(points, bold));
            };
            thick(vec![p(-3.5, -6.0), p(-3.5, 6.0)]);
            thick(vec![p(-3.5, -6.0), p(1.0, -6.0), p(3.0, -4.5), p(3.0, -1.5), p(1.0, 0.0), p(-3.5, 0.0)]);
            thick(vec![p(1.0, 0.0), p(2.0, 0.0), p(4.0, 1.5), p(4.0, 4.5), p(2.0, 6.0), p(-3.5, 6.0)]);
        },
        SmallIcon::Italic => {
            line(vec![p(2.0, -6.0), p(-2.0, 6.0)]);
            line(vec![p(-0.5, -6.0), p(4.5, -6.0)]);
            line(vec![p(-4.5, 6.0), p(0.5, 6.0)]);
        },
        SmallIcon::Heading => {
            line(vec![p(-4.5, -6.0), p(-4.5, 6.0)]);
            line(vec![p(4.5, -6.0), p(4.5, 6.0)]);
            line(vec![p(-4.5, 0.0), p(4.5, 0.0)]);
        },
        SmallIcon::List => {
            for y in [-4.5, 0.0, 4.5] {
                painter.circle_filled(p(-5.0, y), 1.2 * s, color);
                line(vec![p(-2.0, y), p(6.5, y)]);
            }
        },
        SmallIcon::Task => {
            painter.rect_stroke(
                Rect::from_min_max(p(-6.0, -6.0), p(6.0, 6.0)),
                2.0,
                stroke,
                egui::StrokeKind::Middle,
            );
            line(vec![p(-3.0, 0.0), p(-1.0, 2.5), p(3.5, -2.5)]);
        },
        SmallIcon::Pause => {
            let bold = Stroke::new(2.2_f32, color);
            painter.line_segment([p(-2.5, -5.0), p(-2.5, 5.0)], bold);
            painter.line_segment([p(2.5, -5.0), p(2.5, 5.0)], bold);
        },
        SmallIcon::Play => {
            painter.add(egui::Shape::convex_polygon(
                vec![p(-3.5, -5.5), p(5.0, 0.0), p(-3.5, 5.5)],
                color,
                Stroke::NONE,
            ));
        },
        SmallIcon::ArrowLeft => {
            line(vec![p(5.0, 0.0), p(-5.0, 0.0)]);
            line(vec![p(-1.0, -4.0), p(-5.0, 0.0), p(-1.0, 4.0)]);
        },
        SmallIcon::ArrowRight => {
            line(vec![p(-5.0, 0.0), p(5.0, 0.0)]);
            line(vec![p(1.0, -4.0), p(5.0, 0.0), p(1.0, 4.0)]);
        },
        SmallIcon::ChevronUp => line(vec![p(-4.0, 1.5), p(0.0, -2.5), p(4.0, 1.5)]),
        SmallIcon::Image => {
            painter.rect_stroke(
                Rect::from_min_max(p(-7.0, -5.5), p(7.0, 5.5)),
                1.5,
                stroke,
                egui::StrokeKind::Middle,
            );
            line(vec![p(-5.5, 4.0), p(-1.5, -0.5), p(1.0, 2.0), p(3.0, 0.0), p(5.5, 4.0)]);
            painter.circle_stroke(p(3.0, -2.5), 1.2 * s, stroke);
        },
        SmallIcon::Retry => {
            let r = 5.0 * s;
            let from = -std::f32::consts::FRAC_PI_2 + 0.6;
            let to = from + std::f32::consts::TAU - 1.2;
            let points: Vec<egui::Pos2> = (0..=20)
                .map(|i| c + Vec2::angled(from + (to - from) * i as f32 / 20.0) * r)
                .collect();
            line(points);
            // Šipka na konci oblouku.
            let end = c + Vec2::angled(to) * r;
            let tangent = Vec2::angled(to + std::f32::consts::FRAC_PI_2);
            let normal = Vec2::angled(to);
            line(vec![end - tangent * (3.0 * s) + normal * (2.2 * s), end, end - tangent * (3.0 * s) - normal * (2.2 * s)]);
        },
        SmallIcon::Key => {
            painter.circle_stroke(p(-3.5, -3.5), 3.2 * s, stroke);
            line(vec![p(-1.2, -1.2), p(6.5, 6.5)]);
            line(vec![p(3.0, 3.0), p(1.2, 4.8)]);
            line(vec![p(5.0, 5.0), p(3.4, 6.6)]);
        },
        SmallIcon::Eye | SmallIcon::EyeOff => {
            // Obrys oka ze dvou oblouků a zornice.
            let upper: Vec<egui::Pos2> = (0..=16)
                .map(|i| {
                    let x = -7.0 + 14.0 * i as f32 / 16.0;
                    p(x, -4.5 * (1.0 - (x / 7.0).powi(2)))
                })
                .collect();
            let lower: Vec<egui::Pos2> = upper.iter().map(|q| egui::pos2(q.x, 2.0 * c.y - q.y)).collect();
            line(upper);
            line(lower);
            painter.circle_stroke(c, 2.2 * s, stroke);
            if icon == SmallIcon::EyeOff {
                line(vec![p(-6.0, 6.0), p(6.0, -6.0)]);
            }
        },
        SmallIcon::Copy => {
            painter.rect_stroke(Rect::from_min_max(p(-2.5, -6.5), p(6.5, 3.5)), 1.5, stroke, egui::StrokeKind::Middle);
            line(vec![p(-2.5, -2.5), p(-6.5, -2.5), p(-6.5, 6.5), p(2.5, 6.5), p(2.5, 3.5)]);
        },
        SmallIcon::Warning => {
            closed(vec![p(0.0, -6.5), p(7.0, 6.0), p(-7.0, 6.0)]);
            line(vec![p(0.0, -2.0), p(0.0, 2.0)]);
            painter.circle_filled(p(0.0, 4.0), 0.9 * s, color);
        },
        SmallIcon::Link => {
            // Dva články řetězu.
            let r = 3.0 * s;
            painter.rect_stroke(Rect::from_min_max(p(-7.5, -3.0), p(1.5, 3.0)), r, stroke, egui::StrokeKind::Middle);
            painter.rect_stroke(Rect::from_min_max(p(-1.5, -3.0), p(7.5, 3.0)), r, stroke, egui::StrokeKind::Middle);
        },
        SmallIcon::Edit => {
            closed(vec![p(-6.5, 6.5), p(-6.0, 3.0), p(3.0, -6.0), p(6.0, -3.0), p(-3.0, 6.0)]);
            line(vec![p(0.5, -3.5), p(3.5, -0.5)]);
        },
        SmallIcon::More => {
            for x in [-5.0, 0.0, 5.0] {
                painter.circle_filled(p(x, 0.0), 1.4 * s, color);
            }
        },
        SmallIcon::Swap => {
            line(vec![p(-3.5, -6.0), p(-3.5, 6.0)]);
            line(vec![p(-6.5, 3.0), p(-3.5, 6.0), p(-0.5, 3.0)]);
            line(vec![p(3.5, 6.0), p(3.5, -6.0)]);
            line(vec![p(0.5, -3.0), p(3.5, -6.0), p(6.5, -3.0)]);
        },
    }
}

/// Žlutá barva výstrahy (trojúhelník u varování).
pub const WARNING_YELLOW: Color32 = Color32::from_rgb(0xf2, 0xc0, 0x2c);

/// Žlutý výstražný trojúhelník jako prvek v řádku (16 × 16).
pub fn warning_icon(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(16.0, 16.0), Sense::hover());
    paint_small_icon(ui.painter(), rect, SmallIcon::Warning, WARNING_YELLOW);
}

/// Malá ikona jako prvek v řádku (16 × 16, barva textu).
pub fn small_icon(ui: &mut egui::Ui, icon: SmallIcon) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(16.0, 16.0), Sense::hover());
    let color = ui.visuals().text_color();
    paint_small_icon(ui.painter(), rect, icon, color);
}

/// Malé tlačítko s ikonou (26 × 22; pozadí pod myší a když je `selected`).
pub fn small_icon_button(ui: &mut egui::Ui, icon: SmallIcon, selected: bool, enabled: bool) -> egui::Response {
    small_icon_button_sized(ui, icon, Vec2::new(26.0, 22.0), selected, enabled)
}

/// Malé tlačítko s ikonou dané velikosti.
pub fn small_icon_button_sized(
    ui: &mut egui::Ui,
    icon: SmallIcon,
    size: Vec2,
    selected: bool,
    enabled: bool,
) -> egui::Response {
    let enabled = enabled && ui.is_enabled();
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let visuals = ui.style().interact_selectable(&response, selected);
    if enabled && (response.hovered() || selected) {
        ui.painter().rect_filled(rect, 4.0, visuals.weak_bg_fill);
    }
    let color = if enabled { visuals.fg_stroke.color } else { ui.visuals().weak_text_color() };
    let side = (size.y - 6.0).max(8.0);
    paint_small_icon(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(side)), icon, color);
    response
}

/// Mezera na začátku textu, do které se pak dokreslí ikona (`paint_leading_icon`).
/// Pro prvky egui, které berou jen text (nabídka, rozbalovací nadpis).
pub const ICON_GAP: &str = "     ";

/// Dokreslí ikonu do mezery `ICON_GAP` na začátku textu prvku; `left` = kde text začíná.
pub fn paint_leading_icon(ui: &egui::Ui, rect: Rect, left: f32, icon: SmallIcon) {
    let color = ui.visuals().text_color();
    let icon_rect = Rect::from_center_size(egui::Pos2::new(left + 8.0, rect.center().y), Vec2::splat(14.0));
    paint_small_icon(ui.painter(), icon_rect, icon, color);
}

/// Tlačítko s kreslenou ikonou, velké jako tlačítka boční lišty. Bez rámečku – pozadí
/// jen pod myší (a když je `selected`).
pub fn tool_button(icon: ToolIcon, selected: bool) -> impl egui::Widget {
    move |ui: &mut egui::Ui| {
        let size = Vec2::splat(SIDEBAR_BUTTON);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let enabled = ui.is_enabled();
        let visuals = ui.style().interact_selectable(&response, selected);
        if enabled && (response.hovered() || selected) {
            ui.painter().rect_filled(rect, 6.0, visuals.weak_bg_fill);
        }
        let mut color = visuals.fg_stroke.color;
        if !enabled {
            color = ui.visuals().weak_text_color().gamma_multiply(0.6);
        }
        paint_tool_icon(ui.painter(), rect, icon, color);
        response
    }
}

/// Tlačítko stahování: při běžícím stahování kroužek s průběhem a počet;
/// `finished` = je dokončené stahování, které uživatel ještě neviděl (zelená fajfka).
pub fn download_button(active: usize, progress: Option<f32>, finished: bool) -> impl egui::Widget {
    move |ui: &mut egui::Ui| {
        let response = ui.add(tool_button(ToolIcon::Download, false));
        if active == 0 && finished {
            let rect = response.rect;
            let c = rect.right_bottom() + Vec2::new(-9.0, -9.0);
            let painter = ui.painter();
            painter.circle_filled(c, 6.0, Color32::from_rgb(0x3c, 0xb3, 0x71));
            painter.add(egui::Shape::line(
                vec![c + Vec2::new(-3.0, 0.0), c + Vec2::new(-0.8, 2.3), c + Vec2::new(3.2, -2.3)],
                Stroke::new(1.5_f32, Color32::WHITE),
            ));
        }
        if active > 0 {
            let rect = response.rect;
            let accent = ui.visuals().selection.bg_fill;
            let c = rect.center();
            let r = rect.height() * 0.42;
            let painter = ui.painter();
            painter.circle_stroke(c, r, Stroke::new(2.0_f32, accent.gamma_multiply(0.3)));
            let fraction = match progress {
                Some(p) => p.max(0.03),
                // Neznámá velikost: točící se kousek.
                None => {
                    ui.ctx().request_repaint();
                    0.25
                },
            };
            let start = match progress {
                Some(_) => -std::f32::consts::FRAC_PI_2,
                None => ui.input(|i| i.time) as f32 * 4.0,
            };
            let points: Vec<egui::Pos2> = (0..=32)
                .map(|i| c + Vec2::angled(start + std::f32::consts::TAU * fraction * i as f32 / 32.0) * r)
                .collect();
            painter.add(egui::Shape::line(points, Stroke::new(2.0_f32, accent)));
            if active > 1 {
                let badge = Rect::from_center_size(rect.right_bottom() + Vec2::new(-6.0, -6.0), Vec2::splat(12.0));
                painter.circle_filled(badge.center(), 6.0, accent);
                painter.text(
                    badge.center(),
                    egui::Align2::CENTER_CENTER,
                    active.to_string(),
                    egui::FontId::proportional(9.0),
                    Color32::WHITE,
                );
            }
        }
        response
    }
}

/// Menší tlačítko s ikonou uvnitř adresního pole (výška podle `interact_size`).
pub fn field_button(icon: ToolIcon) -> impl egui::Widget {
    move |ui: &mut egui::Ui| {
        let side = ui.spacing().interact_size.y;
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
        let enabled = ui.is_enabled();
        let visuals = ui.style().interact(&response);
        if enabled && response.hovered() {
            ui.painter().rect_filled(rect, 5.0, visuals.weak_bg_fill);
        }
        let color = if enabled {
            visuals.fg_stroke.color
        } else {
            ui.visuals().weak_text_color().gamma_multiply(0.6)
        };
        paint_tool_icon(ui.painter(), rect.expand(3.0), icon, color);
        response
    }
}

// ---- Posuvník stránky (Servo posuvníky nekreslí) --------------------------------------

/// Šířka posuvníku stránky.
pub const SCROLLBAR: f32 = 12.0;

/// Posuvník v pruhu `track`. `pos` = posun, `content` = velikost obsahu, `view` =
/// viditelná část (vše v CSS pixelech stránky). Vrací nový posun, když s ním uživatel
/// pohnul (tažením jezdce, klikem do dráhy nebo kolečkem nad posuvníkem).
pub fn page_scrollbar(
    ui: &mut egui::Ui,
    id: egui::Id,
    track: Rect,
    vertical: bool,
    pos: f32,
    content: f32,
    view: f32,
) -> Option<f32> {
    let max_scroll = (content - view).max(0.0);
    if max_scroll <= 0.0 {
        return None;
    }
    let along = |r: Rect| if vertical { r.height() } else { r.width() };
    let start = |r: Rect| if vertical { r.top() } else { r.left() };
    let track_len = along(track);
    let thumb_len = (track_len * view / content).clamp(24.0_f32.min(track_len), track_len);
    let free = (track_len - thumb_len).max(1.0);
    let thumb_start = start(track) + free * (pos / max_scroll).clamp(0.0, 1.0);
    let thumb = if vertical {
        Rect::from_min_size(egui::pos2(track.left(), thumb_start), Vec2::new(track.width(), thumb_len))
    } else {
        Rect::from_min_size(egui::pos2(thumb_start, track.top()), Vec2::new(thumb_len, track.height()))
    };

    let track_response = ui.interact(track, id.with("track"), Sense::click());
    let thumb_response = ui.interact(thumb, id.with("thumb"), Sense::drag());
    let mut new_pos = None;

    // Tažení jezdce: od pozice, kde tažení začalo.
    let drag_id = id.with("drag_start");
    if thumb_response.drag_started() {
        if let Some(pointer) = ui.ctx().pointer_interact_pos() {
            let p = if vertical { pointer.y } else { pointer.x };
            ui.ctx().data_mut(|d| d.insert_temp(drag_id, (p, pos)));
        }
    }
    if thumb_response.dragged() {
        if let (Some(pointer), Some((p0, pos0))) =
            (ui.ctx().pointer_interact_pos(), ui.ctx().data(|d| d.get_temp::<(f32, f32)>(drag_id)))
        {
            let p = if vertical { pointer.y } else { pointer.x };
            new_pos = Some(pos0 + (p - p0) * max_scroll / free);
        }
    }
    // Klik do dráhy: o stránku nahoru / dolů.
    if track_response.clicked() {
        if let Some(pointer) = track_response.interact_pointer_pos() {
            let p = if vertical { pointer.y } else { pointer.x };
            let page = view * 0.9;
            new_pos = Some(if p < thumb_start { pos - page } else { pos + page });
        }
    }
    // Kolečko nad posuvníkem (nad stránkou kolečko posouvá stránka sama).
    if track_response.hovered() || thumb_response.hovered() {
        let delta = ui.input(|i| i.smooth_scroll_delta);
        let d = if vertical { delta.y } else { delta.x + delta.y };
        if d != 0.0 {
            new_pos = Some(pos - d * 2.0);
        }
    }

    let visuals = ui.visuals();
    ui.painter().rect_filled(track, 0.0, visuals.extreme_bg_color);
    let active = thumb_response.dragged() || thumb_response.hovered();
    let color = if active {
        visuals.widgets.active.bg_fill
    } else {
        visuals.widgets.inactive.bg_fill
    };
    ui.painter().rect_filled(thumb.shrink(2.5), 4.0, color);
    new_pos.map(|p| p.clamp(0.0, max_scroll))
}

// ---- Boční lišta ------------------------------------------------------------------------

/// Svislý pruh ikon boční lišty (panely podle nastavení). Vrací panel, který se má
/// otevřít / zavřít, a jestli se kliklo na nastavení (ozubené kolo dole, jako ve Vivaldi).
pub fn sidebar_strip(
    ui: &mut egui::Ui,
    panels: &[SidebarPanel],
    open: Option<SidebarPanel>,
    settings_button: bool,
) -> (Option<SidebarPanel>, bool) {
    let mut clicked = None;
    let mut settings = false;
    ui.vertical_centered(|ui| {
        ui.add_space(6.0);
        for &panel in panels {
            if ui
                .add(tool_button(panel.icon(), open == Some(panel)))
                .on_hover_text(panel.name())
                .clicked()
            {
                clicked = Some(panel);
            }
            ui.add_space(2.0);
        }
    });
    if settings_button {
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
            ui.add_space(6.0);
            ui.spacing_mut().interact_size.y = SIDEBAR_BUTTON;
            if ui
                .add(crate::settings_button())
                .on_hover_text(t("Nastavení Telsonu (Ctrl+F12)"))
                .clicked()
            {
                settings = true;
            }
        });
    }
    (clicked, settings)
}

/// Nadpis panelu boční lišty.
pub fn sidebar_panel_header(ui: &mut egui::Ui, panel: SidebarPanel) {
    ui.add_space(6.0);
    ui.heading(panel.name());
    ui.separator();
}

/// Panel, který ještě nemá obsah (pro další panely).
#[allow(dead_code)]
pub fn sidebar_panel_placeholder(ui: &mut egui::Ui, panel: SidebarPanel) {
    sidebar_panel_header(ui, panel);
    ui.weak(t("Připravujeme."));
}

// ---- Stavový řádek ----------------------------------------------------------------------

pub struct StatusInfo<'a> {
    pub engine: Engine,
    /// Stránka Telsonu („Startovací stránka“, „Nastavení“) místo jádra.
    pub page_kind: Option<&'a str>,
    pub profile: Option<&'a Profile>,
    pub experimental: bool,
    pub loading: bool,
    /// Text ze stránky – adresa odkazu pod myší apod.
    pub status_text: Option<&'a str>,
    /// Přiblížení stránky (`None` = stránka Telsonu, přiblížení nejde).
    pub zoom: Option<f32>,
    /// Text hodin vpravo (prázdný = hodiny se neukazují).
    pub clock: &'a str,
}

/// Podržené tlačítko: po půl sekundě „opakuje“ kliknutí (asi 20× za sekundu).
fn repeating(ui: &egui::Ui, response: &egui::Response) -> bool {
    if !response.is_pointer_button_down_on() {
        return false;
    }
    let held = ui.input(|i| i.pointer.press_start_time().map(|t| i.time - t)).unwrap_or(0.0);
    ui.ctx().request_repaint();
    if held < 0.5 {
        return false;
    }
    let tick = ((held - 0.5) * 20.0) as i64;
    let id = response.id.with("repeat");
    let last = ui.ctx().data(|d| d.get_temp::<i64>(id)).unwrap_or(-1);
    ui.ctx().data_mut(|d| d.insert_temp(id, tick));
    tick != last
}

/// Co se ve stavovém řádku kliklo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZoomAction {
    In,
    Out,
    Reset,
}

pub fn status_bar(ui: &mut egui::Ui, info: &StatusInfo) -> Option<ZoomAction> {
    let mut zoom_action = None;
    ui.horizontal(|ui| {
        // Zprava hodiny a přiblížení; zbytek zleva informace o tabu a text ze stránky.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if !info.clock.is_empty() {
                ui.label(info.clock);
                ui.separator();
            }
            // Přiblížení stránky (zprava doleva: reset, +, procenta, −).
            ui.add_enabled_ui(info.zoom.is_some(), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let zoom = info.zoom.unwrap_or(1.0);
                let reset = egui::Button::new("100 %").small();
                if ui
                    .add_enabled((zoom - 1.0).abs() > 0.001, reset)
                    .on_hover_text(t("Původní velikost (Ctrl+0)"))
                    .clicked()
                {
                    zoom_action = Some(ZoomAction::Reset);
                }
                // Tlačítka po 1 %; podržením se opakují.
                let plus = ui.small_button("+").on_hover_text(t("Přiblížit o 1 % (Ctrl+plus)"));
                if plus.clicked() || repeating(ui, &plus) {
                    zoom_action = Some(ZoomAction::In);
                }
                ui.label(format!("{:.0} %", zoom * 100.0))
                    .on_hover_text(t("Přiblížení stránky – pamatuje se pro každý web (v profilu)"));
                let minus = ui.small_button("−").on_hover_text(t("Oddálit o 1 % (Ctrl+minus)"));
                if minus.clicked() || repeating(ui, &minus) {
                    zoom_action = Some(ZoomAction::Out);
                }
            });
            ui.separator();

            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let engine = info.page_kind.unwrap_or(match info.engine {
                    Engine::Servo => "Servo",
                    Engine::Blink => "Blink",
                });
                ui.weak(engine);
                if let Some(profile) = info.profile {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        crate::profile_dot(ui, profile.color32());
                        ui.weak(&profile.name);
                    });
                }
                if info.experimental && info.engine == Engine::Servo && info.page_kind.is_none() {
                    ui.weak(t("· experimentální funkce"));
                }
                if info.loading {
                    ui.weak(t("· načítám…"));
                }
                if let Some(text) = info.status_text.filter(|t| !t.trim().is_empty()) {
                    ui.separator();
                    ui.add(egui::Label::new(text).truncate());
                }
            });
        });
    });
    zoom_action
}

// ---- Okno „O Telsonu“ -------------------------------------------------------------------

/// Okno „O Telsonu“ uprostřed: logo, verze, jádra, autor a licence.
pub fn about_window(ctx: &egui::Context, open: &mut bool, logo: Option<egui::TextureId>) {
    if !*open {
        return;
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        *open = false;
        return;
    }
    let mut close = false;
    egui::Window::new(t("O Telsonu"))
        .id(egui::Id::new("telson_about"))
        // Dialogy a malá okna Telsonu jsou vždy uprostřed okna.
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .open(open)
        .collapsible(false)
        .resizable(false)
        .title_bar(false)
        .min_width(380.0)
        .max_width(380.0)
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(18.0);
                if let Some(logo) = logo {
                    ui.add(egui::Image::new((logo, Vec2::splat(144.0))));
                }
                ui.add_space(10.0);
                ui.label(egui::RichText::new("Telson").size(30.0).strong());
                ui.label(t("Webový prohlížeč"));
                ui.add_space(6.0);
                ui.label(egui::RichText::new(tr!("Verze {version}", version = env!("CARGO_PKG_VERSION"))).size(15.0));
                ui.add_space(12.0);
                ui.weak(t("Jádra: Servo 0.8 · Blink (CEF 156)"));
                ui.add_space(12.0);
                ui.label(t("Autor: David Trubka"));
                ui.weak("© David Trubka · PolyForm Noncommercial 1.0.0");
                ui.add_space(16.0);
                if ui.add(egui::Button::new(t("Zavřít")).min_size(egui::vec2(96.0, 26.0))).clicked() {
                    close = true;
                }
                ui.add_space(12.0);
            });
        });
    if close {
        *open = false;
    }
}
