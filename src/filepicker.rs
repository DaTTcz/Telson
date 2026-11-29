//! Vlastní okno pro výběr souborů a složek (v egui).
//!
//! Vypadá stejně na všech systémech a nepotřebuje systémový dialog ani portál.
//! Používá se pro nahrávání souborů na weby (`<input type=file>` v obou jádrech),
//! „Uložit jako“ a volbu složky pro stahování. Poslední použitá složka platí pro
//! celý prohlížeč (do konce běhu).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{Datelike, Timelike};

use crate::i18n::t;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PickerMode {
    /// Jeden soubor k otevření.
    Open,
    /// Více souborů k otevření (Ctrl+klik).
    OpenMultiple,
    /// Složka.
    Folder,
    /// Kam uložit soubor.
    Save,
}

pub enum PickerResult {
    /// Okno je pořád otevřené.
    Pending,
    Cancel,
    Done(Vec<PathBuf>),
}

#[derive(Clone)]
struct Entry {
    name: String,
    path: PathBuf,
    dir: bool,
    size: u64,
    modified: Option<SystemTime>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortBy {
    Name,
    Size,
    Modified,
}

thread_local! {
    static LAST_DIR: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

pub struct FilePicker {
    mode: PickerMode,
    title: String,
    dir: PathBuf,
    entries: Vec<Entry>,
    error: Option<String>,
    selected: Vec<PathBuf>,
    file_name: String,
    /// Přípony souborů (bez tečky, malými písmeny); prázdné = všechny.
    filters: Vec<String>,
    filter_on: bool,
    show_hidden: bool,
    sort: SortBy,
    sort_desc: bool,
    /// Ukládání by přepsalo existující soubor – čeká na potvrzení.
    confirm_overwrite: Option<PathBuf>,
    /// Cesta psaná ručně (místo drobečkové navigace).
    path_edit: Option<String>,
    focus_name: bool,
}

/// Domovská složka uživatele.
#[cfg(not(windows))]
pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

#[cfg(windows)]
pub fn home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\"))
}

/// Složka uživatele podle klíče `XDG_…` – na Windows pevné podsložky profilu
/// (Plocha, Dokumenty… jsou `Desktop`, `Documents`… i v české verzi Windows).
#[cfg(windows)]
pub fn user_dir(key: &str) -> Option<PathBuf> {
    let name = match key {
        "XDG_DESKTOP_DIR" => "Desktop",
        "XDG_DOCUMENTS_DIR" => "Documents",
        "XDG_DOWNLOAD_DIR" => "Downloads",
        "XDG_PICTURES_DIR" => "Pictures",
        "XDG_MUSIC_DIR" => "Music",
        "XDG_VIDEOS_DIR" => "Videos",
        _ => return None,
    };
    let path = home().join(name);
    path.is_dir().then_some(path)
}

/// Složka uživatele podle `~/.config/user-dirs.dirs` (např. `XDG_DOCUMENTS_DIR`).
#[cfg(not(windows))]
pub fn user_dir(key: &str) -> Option<PathBuf> {
    let home = home();
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let text = std::fs::read_to_string(config.join("user-dirs.dirs")).ok()?;
    let prefix = format!("{key}=");
    let line = text.lines().find_map(|line| line.trim().strip_prefix(&prefix).map(str::to_string))?;
    let value = line.trim().trim_matches('"').replace("$HOME", &home.to_string_lossy());
    let path = PathBuf::from(value);
    (path.is_dir() && path != home).then_some(path)
}

/// Přípony pro filtr ze `accept` stránky (`.png`, `image/*`, `application/pdf`…).
pub fn extensions_from_accept<'a>(accept: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |ext: &str| {
        let ext = ext.trim().trim_start_matches('.').to_lowercase();
        if !ext.is_empty() && !out.contains(&ext) {
            out.push(ext);
        }
    };
    for item in accept {
        for part in item.split([',', ';']) {
            let part = part.trim().to_lowercase();
            match part.as_str() {
                "" => {},
                "image/*" => ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "avif", "heic", "ico", "tif", "tiff"]
                    .iter()
                    .for_each(|e| push(e)),
                "video/*" => ["mp4", "webm", "mkv", "mov", "avi", "m4v", "ogv"].iter().for_each(|e| push(e)),
                "audio/*" => ["mp3", "ogg", "oga", "wav", "flac", "m4a", "opus", "aac"].iter().for_each(|e| push(e)),
                "text/*" => ["txt", "csv", "md", "html", "htm", "xml", "json"].iter().for_each(|e| push(e)),
                "application/pdf" => push("pdf"),
                "application/zip" => push("zip"),
                "application/json" => push("json"),
                "text/plain" => push("txt"),
                "text/csv" => push("csv"),
                "image/png" => push("png"),
                "image/jpeg" => {
                    push("jpg");
                    push("jpeg");
                },
                "image/gif" => push("gif"),
                "image/webp" => push("webp"),
                "image/svg+xml" => push("svg"),
                other if other.starts_with('.') => push(other),
                // Neznámý typ MIME – filtr by mohl schovat správný soubor, radši nic.
                _ if part.contains('/') => {},
                other => push(other),
            }
        }
    }
    out
}

fn format_time(time: SystemTime) -> String {
    let t: chrono::DateTime<chrono::Local> = time.into();
    format!(
        "{}. {}. {} {:02}:{:02}",
        t.day(),
        t.month(),
        t.year(),
        t.hour(),
        t.minute()
    )
}

impl FilePicker {
    /// `start` = počáteční složka (nebo soubor v ní); `file_name` = navržený název (ukládání).
    pub fn new(mode: PickerMode, title: &str, start: Option<PathBuf>, filters: Vec<String>, file_name: &str) -> Self {
        let start = start
            .and_then(|p| if p.is_dir() { Some(p) } else { p.parent().map(Path::to_path_buf) })
            .filter(|p| p.is_dir())
            .or_else(|| LAST_DIR.with_borrow(|d| d.clone()).filter(|p| p.is_dir()))
            .unwrap_or_else(home);
        let mut picker = Self {
            mode,
            title: title.to_string(),
            dir: start,
            entries: Vec::new(),
            error: None,
            selected: Vec::new(),
            file_name: file_name.to_string(),
            filter_on: !filters.is_empty(),
            filters,
            show_hidden: false,
            sort: SortBy::Name,
            sort_desc: false,
            confirm_overwrite: None,
            path_edit: None,
            focus_name: mode == PickerMode::Save,
        };
        picker.load();
        picker
    }

    fn load(&mut self) {
        self.entries.clear();
        self.selected.clear();
        self.error = None;
        self.confirm_overwrite = None;
        match std::fs::read_dir(&self.dir) {
            Ok(read) => {
                for item in read.flatten() {
                    let path = item.path();
                    // Odkaz na složku se chová jako složka.
                    let meta = std::fs::metadata(&path).or_else(|_| item.metadata());
                    let Ok(meta) = meta else { continue };
                    self.entries.push(Entry {
                        name: item.file_name().to_string_lossy().into_owned(),
                        path,
                        dir: meta.is_dir(),
                        size: meta.len(),
                        modified: meta.modified().ok(),
                    });
                }
                self.sort_entries();
            },
            Err(error) => self.error = Some(tr!("Složku nejde otevřít: {error}", error = error)),
        }
    }

    fn sort_entries(&mut self) {
        let sort = self.sort;
        let desc = self.sort_desc;
        self.entries.sort_by(|a, b| {
            // Složky vždy nahoře.
            b.dir.cmp(&a.dir).then_with(|| {
                let order = match sort {
                    SortBy::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                    SortBy::Size => a.size.cmp(&b.size),
                    SortBy::Modified => a.modified.cmp(&b.modified),
                };
                if desc { order.reverse() } else { order }
            })
        });
    }

    fn go_to(&mut self, dir: PathBuf) {
        if dir.is_dir() {
            self.dir = dir;
            self.path_edit = None;
            self.load();
        } else {
            self.error = Some(tr!("Složka {folder} neexistuje", folder = dir.display()));
        }
    }

    fn visible(&self, entry: &Entry) -> bool {
        if !self.show_hidden && entry.name.starts_with('.') {
            return false;
        }
        if entry.dir {
            return true;
        }
        match self.mode {
            PickerMode::Folder => false,
            _ if self.filter_on && !self.filters.is_empty() => {
                let ext = Path::new(&entry.name)
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                self.filters.contains(&ext)
            },
            _ => true,
        }
    }

    fn places() -> Vec<(String, PathBuf)> {
        let home = home();
        let mut places = vec![(t("Domů").to_string(), home.clone())];
        for (key, name) in [
            ("XDG_DESKTOP_DIR", t("Plocha")),
            ("XDG_DOCUMENTS_DIR", t("Dokumenty")),
            ("XDG_DOWNLOAD_DIR", t("Stažené")),
            ("XDG_PICTURES_DIR", t("Obrázky")),
            ("XDG_MUSIC_DIR", t("Hudba")),
            ("XDG_VIDEOS_DIR", t("Videa")),
        ] {
            if let Some(path) = user_dir(key) {
                places.push((name.to_string(), path));
            }
        }
        // Windows: disky (C:\, D:\…).
        #[cfg(windows)]
        for letter in b'C'..=b'Z' {
            let path = PathBuf::from(format!("{}:\\", letter as char));
            if path.is_dir() {
                places.push((format!("{}:", letter as char), path));
            }
        }
        #[cfg(not(windows))]
        places.push((t("Počítač").to_string(), PathBuf::from("/")));
        // Připojené disky.
        #[cfg(not(windows))]
        let user = std::env::var("USER").unwrap_or_default();
        #[cfg(not(windows))]
        for base in [format!("/run/media/{user}"), format!("/media/{user}"), "/mnt".to_string()] {
            if let Ok(read) = std::fs::read_dir(&base) {
                for item in read.flatten() {
                    let path = item.path();
                    if path.is_dir() {
                        places.push((item.file_name().to_string_lossy().into_owned(), path));
                    }
                }
            }
        }
        places
    }

    /// Hlavní tlačítko (Otevřít / Uložit / Vybrat složku) nebo Enter.
    fn confirm(&mut self) -> Option<Vec<PathBuf>> {
        match self.mode {
            PickerMode::Open | PickerMode::OpenMultiple => {
                let files: Vec<PathBuf> = self.selected.iter().filter(|p| p.is_file()).cloned().collect();
                if !files.is_empty() {
                    return Some(files);
                }
                // Vybraná složka (nebo napsaná cesta) – vejít do ní.
                if let Some(dir) = self.selected.iter().find(|p| p.is_dir()).cloned() {
                    self.go_to(dir);
                }
                None
            },
            PickerMode::Folder => {
                let dir = self.selected.iter().find(|p| p.is_dir()).cloned().unwrap_or_else(|| self.dir.clone());
                Some(vec![dir])
            },
            PickerMode::Save => {
                let name = self.file_name.trim();
                if name.is_empty() {
                    self.focus_name = true;
                    return None;
                }
                let path = if name.starts_with('/') || name.starts_with('~') {
                    PathBuf::from(name.replacen('~', &home().to_string_lossy(), 1))
                } else {
                    self.dir.join(name)
                };
                if path.is_dir() {
                    self.file_name.clear();
                    self.go_to(path);
                    return None;
                }
                if path.exists() && self.confirm_overwrite.as_ref() != Some(&path) {
                    self.confirm_overwrite = Some(path);
                    return None;
                }
                Some(vec![path])
            },
        }
    }

    /// Nakreslí okno. Vrátí výsledek, když ho uživatel zavřel.
    pub fn show(&mut self, ctx: &egui::Context) -> PickerResult {
        let mut result = PickerResult::Pending;
        let mut navigate: Option<PathBuf> = None;
        let mut open = true;

        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if escape {
            if self.confirm_overwrite.is_some() {
                self.confirm_overwrite = None;
            } else if self.path_edit.is_some() {
                self.path_edit = None;
            } else {
                return PickerResult::Cancel;
            }
        }

        egui::Window::new(self.title.clone())
            .id(egui::Id::new("telson_file_picker"))
            // Dialogy Telsonu jsou vždy uprostřed okna.
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size(egui::vec2(820.0, 500.0))
            .show(ctx, |ui| {
                // -- Cesta --
                ui.horizontal(|ui| {
                    let parent = self.dir.parent().map(Path::to_path_buf);
                    if crate::chrome::small_icon_button(ui, crate::chrome::SmallIcon::ArrowUp, false, parent.is_some())
                        .on_hover_text(t("O úroveň výš (Backspace)"))
                        .clicked()
                    {
                        navigate = parent;
                    }
                    if let Some(text) = &mut self.path_edit {
                        let edit = ui.add(egui::TextEdit::singleline(text).desired_width(ui.available_width() - 90.0));
                        edit.request_focus();
                        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            let typed = text.trim().replacen('~', &home().to_string_lossy(), 1);
                            navigate = Some(PathBuf::from(typed));
                        }
                    } else {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let mut path = PathBuf::new();
                        let components: Vec<_> = self.dir.components().collect();
                        let width = ui.available_width() - 90.0;
                        egui::ScrollArea::horizontal()
                            .max_width(width)
                            .stick_to_right(true)
                            .id_salt("picker_crumbs")
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    for component in components {
                                        // Windows: „C:“ a „\“ jako jedno tlačítko „C:\“.
                                        if matches!(component, std::path::Component::RootDir) && path.has_root() {
                                            continue;
                                        }
                                        path.push(component);
                                        if matches!(component, std::path::Component::Prefix(_)) {
                                            path.push(std::path::MAIN_SEPARATOR_STR);
                                        }
                                        let name = component.as_os_str().to_string_lossy().into_owned();
                                        let label = if name == "/" { "/".to_string() } else { name };
                                        let current = path == self.dir;
                                        let text = if current {
                                            egui::RichText::new(label).strong()
                                        } else {
                                            egui::RichText::new(label)
                                        };
                                        if ui.add(egui::Button::new(text).frame(current)).clicked() && !current {
                                            navigate = Some(path.clone());
                                        }
                                        if path != self.dir && path.as_os_str() != "/" {
                                            ui.weak("›");
                                        }
                                    }
                                });
                            });
                        if crate::chrome::small_icon_button(ui, crate::chrome::SmallIcon::Edit, false, true)
                            .on_hover_text(t("Napsat cestu"))
                            .clicked()
                        {
                            self.path_edit = Some(self.dir.to_string_lossy().into_owned());
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.checkbox(&mut self.show_hidden, t("Skryté"));
                    });
                });
                ui.separator();

                // -- Místa a seznam souborů --
                let bottom = if self.confirm_overwrite.is_some() { 96.0 } else { 66.0 };
                let body_height = (ui.available_height() - bottom).max(120.0);
                ui.allocate_ui(egui::vec2(ui.available_width(), body_height), |ui| {
                    ui.horizontal_top(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(150.0);
                            ui.set_height(body_height);
                            egui::ScrollArea::vertical().id_salt("picker_places").show(ui, |ui| {
                                ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                                    for (name, path) in Self::places() {
                                        let current = path == self.dir;
                                        if ui.selectable_label(current, name).clicked() && !current {
                                            navigate = Some(path);
                                        }
                                    }
                                });
                            });
                        });
                        ui.separator();
                        ui.vertical(|ui| {
                            ui.set_height(body_height);
                            self.list(ui, &mut navigate, &mut result);
                        });
                    });
                });
                ui.separator();

                // -- Spodní řádek: název / výběr, filtr, tlačítka --
                if let Some(path) = self.confirm_overwrite.clone() {
                    ui.horizontal(|ui| {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            tr!(
                                "Soubor „{name}“ už existuje. Přepsat?",
                                name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
                            ),
                        );
                        if ui.button(t("Přepsat")).clicked() {
                            result = PickerResult::Done(vec![path.clone()]);
                        }
                        if ui.button(t("Zpět")).clicked() {
                            self.confirm_overwrite = None;
                        }
                    });
                }
                ui.horizontal(|ui| {
                    match self.mode {
                        PickerMode::Save => {
                            ui.label(t("Název souboru"));
                            let edit = ui.add(egui::TextEdit::singleline(&mut self.file_name).desired_width(320.0));
                            if self.focus_name {
                                self.focus_name = false;
                                edit.request_focus();
                                // Označit název bez přípony (jako v jiných programech).
                                if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), edit.id) {
                                    let stem = Path::new(&self.file_name)
                                        .file_stem()
                                        .map(|s| s.to_string_lossy().chars().count())
                                        .unwrap_or(0);
                                    state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                                        egui::text::CCursor::new(0),
                                        egui::text::CCursor::new(stem),
                                    )));
                                    state.store(ui.ctx(), edit.id);
                                }
                            }
                            if edit.changed() {
                                self.confirm_overwrite = None;
                            }
                            if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                if let Some(paths) = self.confirm() {
                                    result = PickerResult::Done(paths);
                                }
                            }
                        },
                        PickerMode::Folder => {
                            let dir = self.selected.iter().find(|p| p.is_dir()).unwrap_or(&self.dir);
                            ui.label(t("Složka"));
                            ui.add(egui::Label::new(egui::RichText::new(dir.to_string_lossy()).strong()).truncate());
                        },
                        PickerMode::Open | PickerMode::OpenMultiple => {
                            let names: Vec<String> = self
                                .selected
                                .iter()
                                .filter(|p| p.is_file())
                                .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                                .collect();
                            ui.label(if names.len() > 1 { t("Vybrané soubory") } else { t("Vybraný soubor") });
                            let text = if names.is_empty() { "—".to_string() } else { names.join(", ") };
                            ui.add_sized(
                                egui::vec2(320.0, 20.0),
                                egui::Label::new(egui::RichText::new(text).strong()).truncate(),
                            );
                        },
                    }
                    if !self.filters.is_empty() && self.mode != PickerMode::Folder {
                        let mut list = self.filters.join(", ");
                        if list.chars().count() > 28 {
                            list = list.chars().take(26).collect::<String>() + "…";
                        }
                        let selected = if self.filter_on { tr!("Typy: {list}", list = list) } else { t("Všechny soubory").into() };
                        egui::ComboBox::from_id_salt("picker_filter")
                            .selected_text(selected)
                            .width(200.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.filter_on, true, tr!("Typy ze stránky: {list}", list = self.filters.join(", ")));
                                ui.selectable_value(&mut self.filter_on, false, t("Všechny soubory"));
                            });
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let primary = match self.mode {
                            PickerMode::Open | PickerMode::OpenMultiple => t("Otevřít"),
                            PickerMode::Save => t("Uložit"),
                            PickerMode::Folder => t("Vybrat složku"),
                        };
                        let button = egui::Button::new(egui::RichText::new(primary).strong())
                            .fill(ui.visuals().selection.bg_fill)
                            .min_size(egui::vec2(110.0, 28.0));
                        if ui.add(button).clicked() {
                            if let Some(paths) = self.confirm() {
                                result = PickerResult::Done(paths);
                            }
                        }
                        if ui.add(egui::Button::new(t("Zrušit")).min_size(egui::vec2(90.0, 28.0))).clicked() {
                            result = PickerResult::Cancel;
                        }
                    });
                });
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            });

        // Klávesy mimo textová pole: Enter = potvrdit, Backspace = o úroveň výš.
        let typing = ctx.memory(|m| m.focused().is_some());
        if !typing && matches!(result, PickerResult::Pending) {
            let (enter, backspace) = ctx.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Backspace)));
            if enter {
                if let Some(paths) = self.confirm() {
                    result = PickerResult::Done(paths);
                }
            } else if backspace {
                navigate = self.dir.parent().map(Path::to_path_buf);
            }
        }
        if let Some(dir) = navigate {
            self.go_to(dir);
        }
        if !open {
            result = PickerResult::Cancel;
        }
        if matches!(result, PickerResult::Done(_)) {
            let dir = self.dir.clone();
            LAST_DIR.with_borrow_mut(|d| *d = Some(dir));
        }
        result
    }

    /// Seznam souborů ve složce.
    fn list(&mut self, ui: &mut egui::Ui, navigate: &mut Option<PathBuf>, result: &mut PickerResult) {
        const SIZE: f32 = 90.0;
        const DATE: f32 = 140.0;
        const ROW: f32 = 24.0;
        let width = ui.available_width();
        let name_width = (width - SIZE - DATE - 24.0).max(120.0);

        // Záhlaví – kliknutím se řadí.
        let mut sort_click: Option<SortBy> = None;
        ui.horizontal(|ui| {
            let arrow = |by: SortBy| {
                if self.sort == by {
                    Some(if self.sort_desc { crate::chrome::SmallIcon::ChevronDown } else { crate::chrome::SmallIcon::ChevronUp })
                } else {
                    None
                }
            };
            let mut header = |ui: &mut egui::Ui, by: SortBy, text: &str, width: f32, right: bool| {
                let layout = if right {
                    egui::Layout::right_to_left(egui::Align::Center)
                } else {
                    egui::Layout::left_to_right(egui::Align::Center)
                };
                ui.allocate_ui_with_layout(egui::vec2(width, 20.0), layout, |ui| {
                    ui.set_width(width);
                    let label =
                        egui::Label::new(egui::RichText::new(text).strong()).sense(egui::Sense::click()).selectable(false);
                    // Šipka řazení za textem (vpravo zarovnané sloupce: layout zprava, takže dřív).
                    let icon = arrow(by);
                    if right {
                        if let Some(icon) = icon {
                            crate::chrome::small_icon(ui, icon);
                        }
                    }
                    if ui.add(label).clicked() {
                        sort_click = Some(by);
                    }
                    if !right {
                        if let Some(icon) = icon {
                            crate::chrome::small_icon(ui, icon);
                        }
                    }
                });
            };
            ui.add_space(28.0);
            header(ui, SortBy::Name, t("Název"), name_width - 28.0, false);
            header(ui, SortBy::Size, "Velikost", SIZE, true);
            header(ui, SortBy::Modified, t("Změněno"), DATE, true);
        });
        if let Some(by) = sort_click {
            if self.sort == by {
                self.sort_desc = !self.sort_desc;
            } else {
                self.sort = by;
                self.sort_desc = by != SortBy::Name;
            }
            self.sort_entries();
        }

        let visible: Vec<usize> = (0..self.entries.len()).filter(|&i| self.visible(&self.entries[i])).collect();
        let multiple = self.mode == PickerMode::OpenMultiple;
        let mut clicked: Option<(usize, bool)> = None;
        let mut double: Option<usize> = None;
        egui::ScrollArea::vertical()
            .id_salt(("picker_list", self.dir.clone()))
            .auto_shrink([false, false])
            .show_rows(ui, ROW, visible.len(), |ui, range| {
                for &i in &visible[range] {
                    let entry = &self.entries[i];
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(width - 12.0, ROW), egui::Sense::click());
                    let selected = self.selected.contains(&entry.path);
                    if selected {
                        ui.painter().rect_filled(rect, 4.0, ui.visuals().selection.bg_fill.gamma_multiply(0.6));
                    } else if response.hovered() {
                        ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
                    }
                    let mut row = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rect.shrink2(egui::vec2(4.0, 0.0)))
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    row.spacing_mut().item_spacing.x = 6.0;
                    crate::chrome::small_icon(&mut row, if entry.dir { crate::chrome::SmallIcon::Folder } else { crate::chrome::SmallIcon::Note });
                    row.allocate_ui_with_layout(
                        egui::vec2(name_width - 34.0, ROW),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(name_width - 34.0);
                            ui.add(egui::Label::new(&entry.name).truncate().selectable(false));
                        },
                    );
                    let size = if entry.dir { String::new() } else { crate::downloads::format_size(entry.size) };
                    for (text, w) in [(size, SIZE), (entry.modified.map(format_time).unwrap_or_default(), DATE)] {
                        row.allocate_ui_with_layout(
                            egui::vec2(w, ROW),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                ui.set_width(w);
                                ui.weak(text);
                            },
                        );
                    }
                    if response.double_clicked() {
                        double = Some(i);
                    } else if response.clicked() {
                        let ctrl = ui.input(|input| input.modifiers.command);
                        clicked = Some((i, ctrl));
                    }
                }
            });
        if visible.is_empty() && self.error.is_none() {
            ui.weak(t("Složka je prázdná."));
        }

        if let Some((i, ctrl)) = clicked {
            let entry = self.entries[i].clone();
            if multiple && ctrl && !entry.dir {
                if let Some(pos) = self.selected.iter().position(|p| *p == entry.path) {
                    self.selected.remove(pos);
                } else {
                    self.selected.retain(|p| p.is_file());
                    self.selected.push(entry.path);
                }
            } else {
                if self.mode == PickerMode::Save && !entry.dir {
                    self.file_name = entry.name.clone();
                    self.confirm_overwrite = None;
                }
                self.selected = vec![entry.path];
            }
        }
        if let Some(i) = double {
            let entry = self.entries[i].clone();
            if entry.dir {
                *navigate = Some(entry.path);
            } else {
                match self.mode {
                    PickerMode::Open | PickerMode::OpenMultiple => {
                        *result = PickerResult::Done(vec![entry.path]);
                    },
                    PickerMode::Save => {
                        self.file_name = entry.name;
                        if let Some(paths) = self.confirm() {
                            *result = PickerResult::Done(paths);
                        }
                    },
                    PickerMode::Folder => {},
                }
            }
        }
    }
}
