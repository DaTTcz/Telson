//! Barevné motivy Telsonu (krok79) – jako ve Vivaldi.
//!
//! **Platí pro celý prohlížeč.** Motiv má pět barev (pozadí lišt, plocha, text,
//! zvýraznění, okraje se dopočítají) a příznak tmavý/světlý. Uživatel vybere režim
//! (světlý / tmavý / podle systému) a ke každému motiv. Vlastní motivy se ukládají
//! v nastavení (`nastaveni.json`), hotové jsou v kódu.
//!
//! Volitelně se jako barva zvýraznění použije barva profilu aktivního tabu
//! (`Settings::accent_from_profile`) – tedy jediná věc, která se mění po profilech.

use egui::Color32;
use serde::{Deserialize, Serialize};

use crate::i18n::t;

/// Kdy použít světlý a kdy tmavý motiv.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    Light,
    Dark,
    /// Podle systému (KDE / GNOME světlý nebo tmavý vzhled).
    #[default]
    System,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 3] = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark];

    pub fn name(self) -> &'static str {
        match self {
            ThemeMode::Light => t("Světlý"),
            ThemeMode::Dark => t("Tmavý"),
            ThemeMode::System => t("Podle systému"),
        }
    }
}

/// Jeden motiv. Barvy jsou RGB.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Theme {
    /// Stálé ID (hotové motivy `telson-…`, vlastní `vlastni-<číslo>`).
    pub id: String,
    pub name: String,
    pub dark: bool,
    /// Lišty, panely, okna.
    pub background: [u8; 3],
    /// Plocha: adresní pole, startovací stránka, textová pole.
    pub surface: [u8; 3],
    pub text: [u8; 3],
    /// Zvýraznění: výběr, aktivní prvky, odkazy.
    pub accent: [u8; 3],
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// Smíchá dvě barvy (`t` = 0 → `a`, 1 → `b`).
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(ch(a.r(), b.r()), ch(a.g(), b.g()), ch(a.b(), b.b()))
}

/// Čitelná barva textu na dané barvě (bílá / téměř černá).
pub fn text_on(color: Color32) -> Color32 {
    let l = 0.299 * color.r() as f32 + 0.587 * color.g() as f32 + 0.114 * color.b() as f32;
    if l > 150.0 { Color32::from_rgb(0x15, 0x18, 0x1d) } else { Color32::WHITE }
}

/// Hotové motivy (pořadí v nabídce).
pub fn builtin() -> Vec<Theme> {
    let theme = |id: &str, name: &str, dark, background, surface, text, accent| Theme {
        id: id.to_string(),
        name: name.to_string(),
        dark,
        background,
        surface,
        text,
        accent,
    };
    vec![
        theme("telson-tmavy", t("Telson tmavý"), true, [0x23, 0x26, 0x2c], [0x18, 0x1a, 0x1f], [0xdc, 0xdf, 0xe4], [0x2f, 0xb8, 0xa6]),
        theme("telson-svetly", t("Telson světlý"), false, [0xec, 0xee, 0xf1], [0xff, 0xff, 0xff], [0x1f, 0x23, 0x29], [0x1f, 0x8f, 0x82]),
        theme("pulnoc", t("Půlnoc"), true, [0x1b, 0x22, 0x33], [0x12, 0x17, 0x24], [0xd6, 0xde, 0xf0], [0x5b, 0x8d, 0xef]),
        theme("les", t("Les"), true, [0x22, 0x2b, 0x25], [0x17, 0x1e, 0x19], [0xd8, 0xe4, 0xda], [0x6c, 0xbf, 0x6a]),
        theme("svestka", t("Švestka"), true, [0x2a, 0x22, 0x30], [0x1d, 0x17, 0x22], [0xe6, 0xdc, 0xec], [0xb4, 0x7a, 0xe0]),
        theme("pisek", t("Písek"), false, [0xee, 0xe6, 0xd8], [0xfb, 0xf7, 0xf0], [0x2e, 0x27, 0x1d], [0xc7, 0x7a, 0x22]),
        theme("obloha", t("Obloha"), false, [0xe3, 0xec, 0xf6], [0xfa, 0xfc, 0xff], [0x1a, 0x25, 0x33], [0x2f, 0x7f, 0xd8]),
        theme("kontrast", t("Vysoký kontrast"), true, [0x00, 0x00, 0x00], [0x00, 0x00, 0x00], [0xff, 0xff, 0xff], [0xff, 0xd4, 0x00]),
    ]
}

pub const DEFAULT_LIGHT: &str = "telson-svetly";
pub const DEFAULT_DARK: &str = "telson-tmavy";

/// Motiv podle ID (hotové i vlastní); neznámé ID → výchozí motiv.
pub fn find(custom: &[Theme], id: &str, dark: bool) -> Theme {
    custom
        .iter()
        .cloned()
        .chain(builtin())
        .find(|t| t.id == id)
        .or_else(|| builtin().into_iter().find(|t| t.id == if dark { DEFAULT_DARK } else { DEFAULT_LIGHT }))
        .expect("výchozí motiv existuje")
}

/// egui vzhled z motivu (a případně jiné barvy zvýraznění).
pub fn visuals(theme: &Theme, accent: Option<Color32>) -> egui::Visuals {
    let mut v = if theme.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    let bg = rgb(theme.background);
    let surface = rgb(theme.surface);
    let text = rgb(theme.text);
    let accent = accent.unwrap_or(rgb(theme.accent));
    let border = mix(bg, text, 0.18);

    v.panel_fill = bg;
    v.window_fill = bg;
    v.window_stroke = egui::Stroke::new(1.0_f32, border);
    v.extreme_bg_color = surface;
    v.text_edit_bg_color = Some(surface);
    v.faint_bg_color = mix(bg, text, 0.04);
    v.code_bg_color = mix(surface, text, 0.08);
    v.hyperlink_color = mix(accent, text, 0.15);
    v.selection.bg_fill = if theme.dark { mix(accent, bg, 0.35) } else { mix(accent, bg, 0.25) };
    v.selection.stroke = egui::Stroke::new(1.0_f32, text_on(v.selection.bg_fill));

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = bg;
    w.noninteractive.weak_bg_fill = bg;
    w.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, border);
    w.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, mix(text, bg, 0.12));
    w.inactive.bg_fill = mix(bg, text, 0.10);
    w.inactive.weak_bg_fill = mix(bg, text, 0.07);
    w.inactive.bg_stroke = egui::Stroke::new(1.0_f32, mix(bg, text, 0.14));
    w.inactive.fg_stroke = egui::Stroke::new(1.0_f32, mix(text, bg, 0.08));
    w.hovered.bg_fill = mix(bg, text, 0.16);
    w.hovered.weak_bg_fill = mix(bg, text, 0.12);
    w.hovered.bg_stroke = egui::Stroke::new(1.0_f32, mix(bg, accent, 0.6));
    w.hovered.fg_stroke = egui::Stroke::new(1.5_f32, text);
    w.active.bg_fill = mix(bg, accent, 0.45);
    w.active.weak_bg_fill = mix(bg, accent, 0.35);
    w.active.bg_stroke = egui::Stroke::new(1.0_f32, accent);
    w.active.fg_stroke = egui::Stroke::new(2.0_f32, text);
    w.open.bg_fill = mix(bg, text, 0.12);
    w.open.weak_bg_fill = mix(bg, text, 0.10);
    w.open.bg_stroke = egui::Stroke::new(1.0_f32, border);
    w.open.fg_stroke = egui::Stroke::new(1.0_f32, text);
    v
}

/// Je systém v tmavém režimu? (egui-winit to hlásí z okna; neznámé = tmavý.)
pub fn system_is_dark(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.raw.system_theme).is_none_or(|t| t == egui::Theme::Dark)
}

/// Motiv, který teď platí (podle režimu a systému).
pub fn current(ctx: &egui::Context, settings: &crate::settings::Settings) -> Theme {
    let dark = match settings.theme_mode {
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
        ThemeMode::System => system_is_dark(ctx),
    };
    let id = if dark { &settings.theme_dark } else { &settings.theme_light };
    find(&settings.custom_themes, id, dark)
}

thread_local! {
    /// Naposledy použitý motiv + zvýraznění (ať se styl nenastavuje každý snímek).
    static APPLIED: std::cell::RefCell<Option<(Theme, Option<Color32>)>> = const { std::cell::RefCell::new(None) };
}

/// Nastaví vzhled celého rozhraní; volá se na začátku každého snímku (levné, když se nic nezměnilo).
pub fn apply(ctx: &egui::Context, settings: &crate::settings::Settings, accent: Option<Color32>) {
    let theme = current(ctx, settings);
    let key = (theme, accent);
    let same = APPLIED.with_borrow(|applied| applied.as_ref() == Some(&key));
    if same {
        return;
    }
    let visuals = visuals(&key.0, key.1);
    // Styl, který upravujeme, musí být ten, který egui právě používá.
    ctx.set_theme(if key.0.dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.global_style_mut(|style| style.visuals = visuals);
    APPLIED.with_borrow_mut(|applied| *applied = Some(key));
    ctx.request_repaint();
}

/// Nové ID vlastního motivu.
pub fn new_custom_id(custom: &[Theme]) -> String {
    let n = custom
        .iter()
        .filter_map(|t| t.id.strip_prefix("vlastni-")?.parse::<u64>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    format!("vlastni-{n}")
}

/// Malý náhled motivu (obdélník s barvami) – do nabídky motivů.
pub fn swatch(ui: &mut egui::Ui, theme: &Theme) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(46.0, 26.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 4.0, rgb(theme.background));
    let inner = egui::Rect::from_min_max(rect.min + egui::vec2(6.0, 9.0), rect.max - egui::vec2(6.0, 4.0));
    p.rect_filled(inner, 2.0, rgb(theme.surface));
    p.rect_filled(
        egui::Rect::from_min_size(rect.min + egui::vec2(6.0, 3.0), egui::vec2(14.0, 3.5)),
        1.0,
        rgb(theme.accent),
    );
    p.rect_filled(
        egui::Rect::from_min_size(inner.min + egui::vec2(4.0, 4.0), egui::vec2(20.0, 2.5)),
        1.0,
        rgb(theme.text),
    );
    p.rect_stroke(rect, 4.0, egui::Stroke::new(1.0_f32, mix(rgb(theme.background), rgb(theme.text), 0.25)), egui::StrokeKind::Inside);
    response
}
