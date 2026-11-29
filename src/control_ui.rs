//! Kreslení prvků, které si vyžádala stránka (`page_controls.rs`): kontextové menu,
//! rozbalovací seznam a dialogy `alert` / `confirm` / `prompt`. Stejné pro obě jádra.

use url::Url;

use crate::Engine;
use crate::i18n::t;
use crate::page_controls::{
    ContextInfo, ControlResponse, DialogKind, EditCommand, PageControl, SelectRow,
};
use crate::profiles::Profile;

/// Prvek otevřený v tabu, včetně rozpracovaného stavu (text v `prompt`, výběr v seznamu).
pub struct OpenControl {
    pub control: PageControl,
    prompt: String,
    selected: Vec<usize>,
    focus_requested: bool,
    /// Okno výběru souborů (u `PageControl::FilePicker`).
    picker: Option<crate::filepicker::FilePicker>,
}

impl OpenControl {
    pub fn new(control: PageControl) -> Self {
        let (prompt, selected) = match &control {
            PageControl::Dialog { default_text, .. } => (default_text.clone(), Vec::new()),
            PageControl::Select { selected, .. } => (String::new(), selected.clone()),
            PageControl::ContextMenu(_) | PageControl::FilePicker { .. } => (String::new(), Vec::new()),
        };
        let picker = match &control {
            PageControl::FilePicker {
                multiple,
                folder,
                filters,
                start,
            } => {
                use crate::filepicker::{FilePicker, PickerMode};
                let mode = if *folder {
                    PickerMode::Folder
                } else if *multiple {
                    PickerMode::OpenMultiple
                } else {
                    PickerMode::Open
                };
                let title = match mode {
                    PickerMode::Folder => t("Vybrat složku pro stránku"),
                    PickerMode::OpenMultiple => t("Vybrat soubory pro stránku"),
                    _ => t("Vybrat soubor pro stránku"),
                };
                Some(FilePicker::new(
                    mode,
                    title,
                    start.as_ref().map(std::path::PathBuf::from),
                    filters.clone(),
                    "",
                ))
            },
            _ => None,
        };
        Self {
            control,
            prompt,
            selected,
            focus_requested: false,
            picker,
        }
    }
}

/// Volby z kontextového menu, které obslouží Telson sám (ne jádro).
pub enum PageAction {
    Back,
    Forward,
    Reload,
    CopyText(String),
    /// Přidat stránku do záložek (jako hvězdička).
    AddBookmark,
    OpenTab { engine: Engine, url: Url, profile: u64 },
    /// Stáhnout soubor z adresy (odkaz, obrázek).
    Download(Url),
    /// Stáhnout soubor a předtím se zeptat, kam ho uložit.
    SaveAs(Url),
}

pub enum Outcome {
    /// Odpověď jádru; prvek se zavře.
    Respond(ControlResponse),
    /// Akce Telsonu; prvek se zavře (jádru se pošle „zrušeno“).
    Action(PageAction),
}

/// Co je potřeba vědět o tabu, ve kterém prvek je.
pub struct TabInfo<'a> {
    /// Plocha stránky v okně (body egui).
    pub page_rect: egui::Rect,
    pub pixels_per_point: f32,
    /// Doména stránky – ukazuje se v titulku dialogu, aby nešel splést s Telsonem.
    pub host: String,
    /// Adresa stránky (pro položky „Kopírovat adresu stránky“ apod.).
    pub page_url: Option<Url>,
    /// Je stránka už v záložkách?
    pub bookmarked: bool,
    pub profiles: &'a [Profile],
    pub profile: u64,
    pub engine: Engine,
    pub cef_available: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

/// Nakreslí otevřený prvek. Vrátí výsledek, když ho uživatel uzavřel.
pub fn show(ctx: &egui::Context, open: &mut OpenControl, tab: &TabInfo) -> Option<Outcome> {
    let control = open.control.clone();
    match control {
        PageControl::ContextMenu(info) => context_menu(ctx, &info, tab),
        PageControl::Select {
            x,
            y,
            rows,
            multiple,
            ..
        } => select(ctx, open, tab, (x, y), &rows, multiple),
        PageControl::Dialog { kind, message, .. } => dialog(ctx, open, tab, kind, &message),
        PageControl::FilePicker { .. } => {
            use crate::filepicker::PickerResult;
            let picker = open.picker.as_mut()?;
            match picker.show(ctx) {
                PickerResult::Pending => None,
                PickerResult::Cancel => Some(Outcome::Respond(ControlResponse::Files(None))),
                PickerResult::Done(paths) => Some(Outcome::Respond(ControlResponse::Files(Some(
                    paths.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
                )))),
            }
        },
    }
}

/// Bod v okně (body egui) z pixelů relativně ke stránce.
fn page_pos(tab: &TabInfo, x: f32, y: f32) -> egui::Pos2 {
    let ppp = tab.pixels_per_point.max(0.1);
    tab.page_rect.min + egui::vec2(x / ppp, y / ppp)
}

/// Bylo stisknuto tlačítko myši mimo `rect`?
fn pressed_outside(ctx: &egui::Context, rect: egui::Rect) -> bool {
    ctx.input(|i| {
        i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p))
    })
}

fn escape_pressed(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.key_pressed(egui::Key::Escape))
}

fn menu_item(ui: &mut egui::Ui, enabled: bool, label: &str) -> bool {
    ui.add_enabled(enabled, egui::Button::new(label).frame(false))
        .clicked()
}

fn engine_name(engine: Engine) -> &'static str {
    match engine {
        Engine::Servo => "Servo",
        Engine::Blink => "Blink",
    }
}

fn context_menu(ctx: &egui::Context, info: &ContextInfo, tab: &TabInfo) -> Option<Outcome> {
    use Outcome::{Action, Respond};
    let mut outcome: Option<Outcome> = None;

    let area = egui::Area::new(egui::Id::new("telson_context_menu"))
        .fixed_pos(page_pos(tab, info.x, info.y))
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(230.0);
                ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                    // -- Odkaz --
                    if let Some(link) = info.link_url.as_deref() {
                        if let Ok(url) = Url::parse(link) {
                            if menu_item(ui, true, t("Otevřít odkaz v novém tabu")) {
                                outcome = Some(Action(PageAction::OpenTab {
                                    engine: tab.engine,
                                    url: url.clone(),
                                    profile: tab.profile,
                                }));
                            }
                            let other = match tab.engine {
                                Engine::Servo => Engine::Blink,
                                Engine::Blink => Engine::Servo,
                            };
                            let label = tr!("Otevřít odkaz v jádře {engine}", engine = engine_name(other));
                            let other_ok = other == Engine::Servo || tab.cef_available;
                            if menu_item(ui, other_ok, &label) {
                                outcome = Some(Action(PageAction::OpenTab {
                                    engine: other,
                                    url: url.clone(),
                                    profile: tab.profile,
                                }));
                            }
                            // Nativní profily: stejný odkaz s jiným přihlášením.
                            let others: Vec<&Profile> =
                                tab.profiles.iter().filter(|p| p.id != tab.profile).collect();
                            if !others.is_empty() {
                                ui.weak(t("Otevřít odkaz v profilu:"));
                                for profile in others {
                                    let text = egui::RichText::new(&profile.name).color(profile.color32());
                                    let clicked = ui
                                        .horizontal(|ui| {
                                            ui.add_space(14.0);
                                            crate::profile_dot(ui, profile.color32());
                                            ui.add(egui::Button::new(text).frame(false)).clicked()
                                        })
                                        .inner;
                                    if clicked {
                                        outcome = Some(Action(PageAction::OpenTab {
                                            engine: tab.engine,
                                            url: url.clone(),
                                            profile: profile.id,
                                        }));
                                    }
                                }
                            }
                        }
                        if let Ok(url) = Url::parse(link) {
                            if menu_item(ui, true, t("Stáhnout odkaz")) {
                                outcome = Some(Action(PageAction::Download(url.clone())));
                            }
                            if menu_item(ui, true, t("Uložit odkaz jako…")) {
                                outcome = Some(Action(PageAction::SaveAs(url)));
                            }
                        }
                        if menu_item(ui, true, t("Kopírovat adresu odkazu")) {
                            outcome = Some(Action(PageAction::CopyText(link.to_string())));
                        }
                        ui.separator();
                    }

                    // -- Obrázek --
                    if let Some(image) = info.image_url.as_deref() {
                        if let Ok(url) = Url::parse(image) {
                            if menu_item(ui, true, t("Otevřít obrázek v novém tabu")) {
                                outcome = Some(Action(PageAction::OpenTab {
                                    engine: tab.engine,
                                    url,
                                    profile: tab.profile,
                                }));
                            }
                        }
                        if let Ok(url) = Url::parse(image) {
                            if menu_item(ui, true, t("Stáhnout obrázek")) {
                                outcome = Some(Action(PageAction::Download(url.clone())));
                            }
                            if menu_item(ui, true, t("Uložit obrázek jako…")) {
                                outcome = Some(Action(PageAction::SaveAs(url)));
                            }
                        }
                        if menu_item(ui, true, t("Kopírovat adresu obrázku")) {
                            outcome = Some(Action(PageAction::CopyText(image.to_string())));
                        }
                        ui.separator();
                    }

                    // -- Úpravy textu --
                    let editable = info.can_cut || info.can_paste;
                    if editable {
                        if menu_item(ui, info.can_cut, t("Vyjmout")) {
                            outcome = Some(Respond(ControlResponse::Menu(Some(EditCommand::Cut))));
                        }
                    }
                    if editable || info.can_copy {
                        if menu_item(ui, info.can_copy, t("Kopírovat")) {
                            outcome = Some(Respond(ControlResponse::Menu(Some(EditCommand::Copy))));
                        }
                    }
                    if editable {
                        if menu_item(ui, info.can_paste, t("Vložit")) {
                            outcome = Some(Respond(ControlResponse::Menu(Some(EditCommand::Paste))));
                        }
                    }
                    if editable || info.can_copy {
                        ui.separator();
                    }

                    // -- Stránka --
                    if menu_item(ui, tab.can_go_back, t("Zpět")) {
                        outcome = Some(Action(PageAction::Back));
                    }
                    if menu_item(ui, tab.can_go_forward, t("Vpřed")) {
                        outcome = Some(Action(PageAction::Forward));
                    }
                    if menu_item(ui, true, t("Znovu načíst")) {
                        outcome = Some(Action(PageAction::Reload));
                    }
                    ui.separator();

                    // -- Celá stránka --
                    if let Some(page_url) = &tab.page_url {
                        let label = if tab.bookmarked {
                            t("Upravit záložku…")
                        } else {
                            t("Přidat stránku do záložek")
                        };
                        if menu_item(ui, true, label) {
                            outcome = Some(Action(PageAction::AddBookmark));
                        }
                        if menu_item(ui, true, t("Kopírovat adresu stránky")) {
                            outcome = Some(Action(PageAction::CopyText(page_url.to_string())));
                        }
                        if matches!(page_url.scheme(), "http" | "https") && menu_item(ui, true, t("Uložit stránku jako…")) {
                            outcome = Some(Action(PageAction::SaveAs(page_url.clone())));
                        }
                        let other = match tab.engine {
                            Engine::Servo => Engine::Blink,
                            Engine::Blink => Engine::Servo,
                        };
                        let label = tr!("Otevřít stránku v jádře {engine} (nový tab)", engine = engine_name(other));
                        let other_ok = other == Engine::Servo || tab.cef_available;
                        if menu_item(ui, other_ok, &label) {
                            outcome = Some(Action(PageAction::OpenTab {
                                engine: other,
                                url: page_url.clone(),
                                profile: tab.profile,
                            }));
                        }
                        ui.separator();
                    }
                    if menu_item(ui, info.can_select_all, t("Vybrat vše")) {
                        outcome = Some(Respond(ControlResponse::Menu(Some(EditCommand::SelectAll))));
                    }
                });
            });
        });

    if outcome.is_none() && (pressed_outside(ctx, area.response.rect) || escape_pressed(ctx)) {
        outcome = Some(Respond(ControlResponse::Menu(None)));
    }
    outcome
}

fn select(
    ctx: &egui::Context,
    open: &mut OpenControl,
    tab: &TabInfo,
    (x, y): (f32, f32),
    rows: &[SelectRow],
    multiple: bool,
) -> Option<Outcome> {
    let mut outcome: Option<Outcome> = None;

    let area = egui::Area::new(egui::Id::new("telson_select"))
        .fixed_pos(page_pos(tab, x, y))
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(160.0);
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                        let mut in_group = false;
                        for row in rows {
                            match row {
                                SelectRow::Group(label) => {
                                    in_group = true;
                                    ui.label(egui::RichText::new(label).strong());
                                },
                                SelectRow::Option {
                                    id,
                                    label,
                                    disabled,
                                } => {
                                    let checked = open.selected.contains(id);
                                    let indent = if in_group { "    " } else { "" };
                                    let text = if multiple {
                                        let mark = if checked { "[x]" } else { "[  ]" };
                                        format!("{indent}{mark} {label}")
                                    } else {
                                        format!("{indent}{label}")
                                    };
                                    let clicked = ui
                                        .add_enabled_ui(!disabled, |ui| ui.selectable_label(checked, text))
                                        .inner
                                        .clicked();
                                    if clicked {
                                        if multiple {
                                            if checked {
                                                open.selected.retain(|s| s != id);
                                            } else {
                                                open.selected.push(*id);
                                            }
                                        } else {
                                            outcome = Some(Outcome::Respond(ControlResponse::Select(
                                                Some(vec![*id]),
                                            )));
                                        }
                                    }
                                },
                            }
                        }
                    });
                });
            });
        });

    if outcome.is_none() {
        if escape_pressed(ctx) {
            outcome = Some(Outcome::Respond(ControlResponse::Select(None)));
        } else if pressed_outside(ctx, area.response.rect) {
            // Vícenásobný výběr se potvrdí kliknutím mimo seznam.
            let result = if multiple {
                Some(open.selected.clone())
            } else {
                None
            };
            outcome = Some(Outcome::Respond(ControlResponse::Select(result)));
        }
    }
    outcome
}

fn dialog(
    ctx: &egui::Context,
    open: &mut OpenControl,
    tab: &TabInfo,
    kind: DialogKind,
    message: &str,
) -> Option<Outcome> {
    let mut result: Option<bool> = None;
    // Titulek s doménou – text dialogu píše stránka, ne Telson.
    let title = if tab.host.is_empty() {
        t("Zpráva ze stránky").to_string()
    } else {
        tr!("Stránka {host} říká:", host = tab.host)
    };

    egui::Window::new(title)
        .id(egui::Id::new("telson_page_dialog"))
        .collapsible(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .fixed_pos(tab.page_rect.center())
        .show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.label(message);
            if kind == DialogKind::Prompt {
                ui.add_space(4.0);
                let edit = ui.text_edit_singleline(&mut open.prompt);
                if !open.focus_requested {
                    edit.request_focus();
                    open.focus_requested = true;
                }
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("OK").clicked() {
                    result = Some(true);
                }
                if kind != DialogKind::Alert && ui.button(t("Zrušit")).clicked() {
                    result = Some(false);
                }
            });
        });

    if result.is_none() {
        if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
            result = Some(true);
        } else if escape_pressed(ctx) {
            result = Some(kind == DialogKind::Alert);
        }
    }
    result.map(|ok| {
        Outcome::Respond(ControlResponse::Dialog {
            ok,
            text: open.prompt.clone(),
        })
    })
}
