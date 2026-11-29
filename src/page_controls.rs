//! Ovládací prvky, které si stránka vyžádá a Telson je kreslí sám (v egui):
//! kontextové menu (pravé tlačítko), rozbalovací seznam `<select>` a dialogy
//! `alert()` / `confirm()` / `prompt()`.
//!
//! Obě jádra je hlásí po svém (Servo přes `EmbedderControl`, CEF přes své handlery);
//! tady je společná podoba, kterou umí nakreslit hlavní okno. Typy jdou serializovat,
//! protože u profilů se Servem ve vlastním procesu putují přes socket.

use serde::{Deserialize, Serialize};

/// Editační příkaz z kontextového menu – provede ho jádro.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EditCommand {
    Cut,
    Copy,
    Paste,
    SelectAll,
}

/// Na co uživatel klikl pravým tlačítkem.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ContextInfo {
    /// Místo kliknutí relativně k levému hornímu rohu stránky (fyzické pixely).
    pub x: f32,
    pub y: f32,
    pub link_url: Option<String>,
    pub image_url: Option<String>,
    pub can_cut: bool,
    pub can_copy: bool,
    pub can_paste: bool,
    pub can_select_all: bool,
}

/// Řádek rozbalovacího seznamu.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum SelectRow {
    /// Nadpis skupiny (`<optgroup>`).
    Group(String),
    Option {
        id: usize,
        label: String,
        disabled: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DialogKind {
    Alert,
    Confirm,
    Prompt,
}

/// Prvek, který má hlavní okno ukázat.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum PageControl {
    ContextMenu(ContextInfo),
    /// `x`, `y` = levý dolní roh prvku `<select>` (pixely relativně ke stránce).
    Select {
        x: f32,
        y: f32,
        rows: Vec<SelectRow>,
        selected: Vec<usize>,
        multiple: bool,
    },
    Dialog {
        kind: DialogKind,
        message: String,
        default_text: String,
    },
    /// Výběr souborů (`<input type=file>`); Telson ukáže svůj výběr souborů.
    FilePicker {
        multiple: bool,
        /// Výběr složky (`webkitdirectory`).
        folder: bool,
        /// Přípony povolených souborů (bez tečky); prázdné = všechny.
        filters: Vec<String>,
        /// Kde začít (dříve vybraný soubor).
        start: Option<String>,
    },
}

/// Odpověď hlavního okna jádru.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ControlResponse {
    /// `None` = menu zavřené bez volby (nebo volbu obsloužil Telson sám).
    Menu(Option<EditCommand>),
    /// `None` = seznam zavřený beze změny.
    Select(Option<Vec<usize>>),
    Dialog { ok: bool, text: String },
    /// Vybrané soubory; `None` = zrušeno.
    Files(Option<Vec<String>>),
}

impl ControlResponse {
    /// Odpověď „zrušeno“ pro daný prvek.
    pub fn cancel(control: &PageControl) -> Self {
        match control {
            PageControl::ContextMenu(_) => ControlResponse::Menu(None),
            PageControl::Select { .. } => ControlResponse::Select(None),
            PageControl::Dialog { .. } => ControlResponse::Dialog {
                ok: false,
                text: String::new(),
            },
            PageControl::FilePicker { .. } => ControlResponse::Files(None),
        }
    }
}

/// Zpráva od jádra pro tab.
#[derive(Debug)]
pub enum ControlEvent {
    Show(PageControl),
    /// Jádro prvek zavřelo samo (např. stránka mezitím odešla).
    Hide,
}
