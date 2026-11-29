//! Poznámky – zvlášť pro každý profil (krok80, předloha Vivaldi).
//!
//! Každý profil má svůj soubor `poznamky/<profil>.json`; dočasné profily mají
//! poznámky jen v paměti. Položka je poznámka, nebo složka. Smazaná položka jde
//! do koše (`deleted` = čas smazání), odkud ji jde obnovit nebo smazat natrvalo.
//! Kvůli pozdější synchronizaci má každá položka stálé ID a čas poslední změny.
//!
//! Platí pro celý prohlížeč: řazení a náhled Markdownu v panelu
//! (`poznamky/panel.json`). Data jsou po profilech.
//!
//! Stejná data bude používat karta „Rychlé poznámky“ na startovací stránce
//! (`recent`, `add_note`, `set_text`, `delete`, `move_step`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use chrono::TimeZone;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::Engine;
use crate::bookmarks::BookmarkAction;
use crate::i18n::t;
use crate::chrome::{SmallIcon as Icon, small_icon as icon, small_icon_button as icon_button};
use crate::profiles::Profiles;

/// Nejhlubší vnoření složek, které panel kreslí (ochrana před poškozenými daty).
const MAX_DEPTH: usize = 32;
/// ID editoru – stejné pro rozepsanou novou poznámku i pro vybranou poznámku,
/// aby po vytvoření poznámky zůstal fokus a kurzor na místě.
const EDITOR_ID: &str = "telson_note_editor";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Note {
    /// Stálé ID (stejné na všech počítačích – kvůli synchronizaci).
    pub id: String,
    /// Nadřazená složka (`None` = nejvyšší úroveň).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default)]
    pub folder: bool,
    /// Název složky (poznámka bere název z prvního řádku textu).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default)]
    pub text: String,
    /// Vytvoření a poslední změna (Unix čas v sekundách).
    pub created: i64,
    pub modified: i64,
    /// Ruční pořadí mezi sourozenci (menší = výš).
    #[serde(default)]
    pub order: i64,
    /// Čas smazání – položka je v koši.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted: Option<i64>,
}

impl Note {
    /// Název pro seznam: u složky její název, u poznámky první neprázdný řádek.
    pub fn title(&self) -> String {
        if self.folder {
            return if self.name.trim().is_empty() { t("Nová složka").to_string() } else { self.name.clone() };
        }
        let line = self.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
        let line = plain_line(line);
        if line.is_empty() { t("Prázdná poznámka").to_string() } else { line.chars().take(100).collect() }
    }
}

/// Řádek Markdownu jako prostý text pro název: bez nadpisu, odrážky / úkolu,
/// zvýraznění (`**`, `__`, `~~`, `` ` ``, `*`, `_` na krajích) a s textem odkazu místo `[text](adresa)`.
fn plain_line(line: &str) -> String {
    let mut line = line.trim().trim_start_matches('#').trim_start();
    for prefix in ["- [ ] ", "- [x] ", "- [X] ", "* [ ] ", "* [x] ", "- ", "* ", "+ ", "> "] {
        if let Some(rest) = line.strip_prefix(prefix) {
            line = rest.trim_start();
            break;
        }
    }
    let mut text = line.replace("**", "").replace("__", "").replace("~~", "").replace('`', "");
    // [text](adresa) → text
    while let Some(open) = text.find('[') {
        let Some(close) = text[open..].find("](").map(|i| open + i) else { break };
        let Some(end) = text[close..].find(')').map(|i| close + i) else { break };
        text = format!("{}{}{}", &text[..open], &text[open + 1..close], &text[end + 1..]);
    }
    text.trim().trim_matches(|c: char| c == '*' || c == '_').trim().to_string()
}

/// Řazení v panelu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoteSort {
    #[default]
    Modified,
    Created,
    Title,
    Manual,
}

impl NoteSort {
    pub const ALL: [NoteSort; 4] = [NoteSort::Modified, NoteSort::Created, NoteSort::Title, NoteSort::Manual];

    pub fn label(self) -> &'static str {
        match self {
            NoteSort::Modified => t("Seřadit dle data poslední změny"),
            NoteSort::Created => t("Seřadit dle data vytvoření"),
            NoteSort::Title => t("Seřadit dle názvu"),
            NoteSort::Manual => t("Seřadit ručně"),
        }
    }
}

/// Nastavení panelu (celý prohlížeč).
#[derive(Clone, Default, Serialize, Deserialize)]
struct PanelPrefs {
    #[serde(default)]
    sort: NoteSort,
    /// Ukazovat poznámku jako Markdown (M↓).
    #[serde(default)]
    preview: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct ProfileNotes {
    #[serde(default)]
    notes: Vec<Note>,
    #[serde(skip)]
    dirty: bool,
}

/// Co se v panelu stalo – provede se až po vykreslení.
enum Op {
    Select(String),
    ToggleFolder(String),
    NewNote,
    NewFolder,
    CreateFromDraft,
    Delete(String),
    Restore(String),
    Purge(String),
    EmptyTrash,
    MoveTo(String, Option<String>),
    Step(String, bool),
    StartRename(String),
    Rename(String, String),
}

pub struct Notes {
    profiles: HashMap<u64, ProfileNotes>,
    /// Od kdy jsou neuložené změny.
    dirty_since: Option<Instant>,
    prefs: PanelPrefs,
    next_id: u64,
    // -- Stav panelu --
    /// Profil, pro který platí výběr v panelu.
    panel_profile: Option<u64>,
    filter: String,
    selected: Option<String>,
    /// Složka, do které se uloží nová poznámka / složka.
    target: Option<String>,
    open_folders: HashSet<String>,
    trash_open: bool,
    /// Přejmenovávaná složka (ID, rozepsaný název).
    renaming: Option<(String, String)>,
    focus_rename: bool,
    /// Rozepsaná nová poznámka (když není nic vybrané).
    draft: String,
    focus_editor: bool,
    md_cache: egui_commonmark::CommonMarkCache,
}

fn dir() -> PathBuf {
    crate::profiles::data_dir().join("poznamky")
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn time_label(ts: i64) -> String {
    chrono::Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|t| t.format("%-d. %-m. %Y %H:%M").to_string())
        .unwrap_or_default()
}

/// Položka není v koši ani ve smazané složce.
fn alive(list: &[Note], note: &Note) -> bool {
    let mut current = Some(note);
    let mut depth = 0;
    while let Some(n) = current {
        if n.deleted.is_some() {
            return false;
        }
        depth += 1;
        if depth > MAX_DEPTH {
            return true;
        }
        current = n.parent.as_deref().and_then(|p| list.iter().find(|x| x.id == p));
    }
    true
}

/// `id` je `ancestor`, nebo leží (i hluboko) v něm.
fn is_within(list: &[Note], id: &str, ancestor: &str) -> bool {
    let mut current = Some(id.to_string());
    let mut depth = 0;
    while let Some(c) = current {
        if c == ancestor {
            return true;
        }
        depth += 1;
        if depth > MAX_DEPTH {
            return false;
        }
        current = list.iter().find(|n| n.id == c).and_then(|n| n.parent.clone());
    }
    false
}

/// Cesta složek k položce („Práce / Projekty“).
fn folder_path(list: &[Note], parent: Option<&str>) -> String {
    let mut parts = Vec::new();
    let mut current = parent.map(str::to_string);
    while let Some(c) = current {
        if parts.len() > MAX_DEPTH {
            break;
        }
        let Some(n) = list.iter().find(|n| n.id == c) else { break };
        parts.push(n.title());
        current = n.parent.clone();
    }
    parts.reverse();
    parts.join(" / ")
}

/// Seřazené položky jedné úrovně (bez koše): nejdřív složky, pak poznámky.
fn children(list: &[Note], parent: Option<&str>, sort: NoteSort) -> Vec<usize> {
    let mut items: Vec<usize> = list
        .iter()
        .enumerate()
        .filter(|(_, n)| n.deleted.is_none() && n.parent.as_deref() == parent)
        .map(|(i, _)| i)
        .collect();
    items.sort_by(|&a, &b| {
        let (a, b) = (&list[a], &list[b]);
        b.folder.cmp(&a.folder).then_with(|| match sort {
            NoteSort::Modified => b.modified.cmp(&a.modified),
            NoteSort::Created => b.created.cmp(&a.created),
            NoteSort::Title => a.title().to_lowercase().cmp(&b.title().to_lowercase()),
            NoteSort::Manual => a.order.cmp(&b.order),
        })
    });
    items
}

impl Notes {
    /// Načte poznámky všech profilů a nastavení panelu.
    pub fn load(profiles: &Profiles) -> Self {
        let prefs = std::fs::read(dir().join("panel.json"))
            .ok()
            .and_then(|d| serde_json::from_slice::<PanelPrefs>(&d).ok())
            .unwrap_or_default();
        let mut notes = Self {
            profiles: HashMap::new(),
            dirty_since: None,
            prefs,
            next_id: 0,
            panel_profile: None,
            filter: String::new(),
            selected: None,
            target: None,
            open_folders: HashSet::new(),
            trash_open: false,
            renaming: None,
            focus_rename: false,
            draft: String::new(),
            focus_editor: false,
            md_cache: Default::default(),
        };
        for profile in profiles.all() {
            let path = dir().join(format!("{}.json", profile.id));
            if let Some(data) = std::fs::read(path)
                .ok()
                .and_then(|d| serde_json::from_slice::<ProfileNotes>(&d).ok())
            {
                notes.profiles.insert(profile.id, data);
            }
        }
        notes
    }

    fn new_id(&mut self) -> String {
        use std::hash::{Hash, Hasher};
        self.next_id += 1;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        nanos.hash(&mut hasher);
        self.next_id.hash(&mut hasher);
        std::process::id().hash(&mut hasher);
        format!("{:016x}{:08x}", hasher.finish(), (nanos as u32))
    }

    fn mark_dirty(&mut self, profile: u64) {
        self.profiles.entry(profile).or_default().dirty = true;
        self.dirty_since.get_or_insert_with(Instant::now);
    }

    fn save_prefs(&self) {
        let _ = std::fs::create_dir_all(dir());
        if let Ok(data) = serde_json::to_vec_pretty(&self.prefs) {
            let _ = std::fs::write(dir().join("panel.json"), data);
        }
    }

    fn list(&self, profile: u64) -> &[Note] {
        self.profiles.get(&profile).map_or(&[], |p| p.notes.as_slice())
    }

    fn note_mut(&mut self, profile: u64, id: &str) -> Option<&mut Note> {
        self.profiles.get_mut(&profile)?.notes.iter_mut().find(|n| n.id == id)
    }

    pub fn get(&self, profile: u64, id: &str) -> Option<&Note> {
        self.list(profile).iter().find(|n| n.id == id)
    }

    /// Nejmenší ruční pořadí na úrovni `parent` minus jedna (nové položky jdou nahoru).
    fn top_order(&self, profile: u64, parent: Option<&str>) -> i64 {
        self.list(profile)
            .iter()
            .filter(|n| n.parent.as_deref() == parent)
            .map(|n| n.order)
            .min()
            .unwrap_or(1)
            - 1
    }

    /// Platná složka pro nové položky (existuje a není v koši), jinak nejvyšší úroveň.
    fn valid_folder(&self, profile: u64, folder: Option<String>) -> Option<String> {
        let list = self.list(profile);
        folder.filter(|f| list.iter().any(|n| n.id == *f && n.folder && alive(list, n)))
    }

    /// Nová poznámka; vrátí její ID.
    pub fn add_note(&mut self, profile: u64, parent: Option<String>, text: String) -> String {
        let parent = self.valid_folder(profile, parent);
        let id = self.new_id();
        let order = self.top_order(profile, parent.as_deref());
        let time = now();
        self.profiles.entry(profile).or_default().notes.push(Note {
            id: id.clone(),
            parent,
            folder: false,
            name: String::new(),
            text,
            created: time,
            modified: time,
            order,
            deleted: None,
        });
        self.mark_dirty(profile);
        id
    }

    /// Nová složka; vrátí její ID.
    pub fn add_folder(&mut self, profile: u64, parent: Option<String>, name: &str) -> String {
        let parent = self.valid_folder(profile, parent);
        let id = self.new_id();
        let order = self.top_order(profile, parent.as_deref());
        let time = now();
        self.profiles.entry(profile).or_default().notes.push(Note {
            id: id.clone(),
            parent,
            folder: true,
            name: name.to_string(),
            text: String::new(),
            created: time,
            modified: time,
            order,
            deleted: None,
        });
        self.mark_dirty(profile);
        id
    }

    pub fn set_text(&mut self, profile: u64, id: &str, text: &str) {
        let Some(note) = self.note_mut(profile, id) else { return };
        if note.text != text {
            note.text = text.to_string();
            note.modified = now();
            self.mark_dirty(profile);
        }
    }

    pub fn rename(&mut self, profile: u64, id: &str, name: &str) {
        let name = name.trim();
        let Some(note) = self.note_mut(profile, id) else { return };
        if note.name != name && !name.is_empty() {
            note.name = name.to_string();
            note.modified = now();
            self.mark_dirty(profile);
        }
    }

    /// Smazat: poprvé do koše, z koše natrvalo.
    pub fn delete(&mut self, profile: u64, id: &str) {
        let Some(note) = self.note_mut(profile, id) else { return };
        if note.deleted.is_some() {
            self.purge(profile, id);
            return;
        }
        let time = now();
        note.deleted = Some(time);
        note.modified = time;
        self.mark_dirty(profile);
    }

    /// Obnovit z koše. Když nadřazená složka zmizela nebo je v koši, jde na nejvyšší úroveň.
    pub fn restore(&mut self, profile: u64, id: &str) {
        let parent = self.get(profile, id).and_then(|n| n.parent.clone());
        let parent = self.valid_folder(profile, parent);
        let Some(note) = self.note_mut(profile, id) else { return };
        note.deleted = None;
        note.parent = parent;
        note.modified = now();
        self.mark_dirty(profile);
    }

    /// Smazat natrvalo i s obsahem složky.
    pub fn purge(&mut self, profile: u64, id: &str) {
        let Some(data) = self.profiles.get_mut(&profile) else { return };
        let list = std::mem::take(&mut data.notes);
        let keep: Vec<Note> = list.iter().filter(|n| !is_within(&list, &n.id, id)).cloned().collect();
        data.notes = keep;
        self.mark_dirty(profile);
    }

    /// Vysypat koš profilu.
    pub fn empty_trash(&mut self, profile: u64) {
        let Some(data) = self.profiles.get_mut(&profile) else { return };
        let list = std::mem::take(&mut data.notes);
        let keep: Vec<Note> = list.iter().filter(|n| alive(&list, n)).cloned().collect();
        data.notes = keep;
        self.mark_dirty(profile);
    }

    /// Přesunout do složky (`None` = nejvyšší úroveň). Složku nejde dát do sebe samé.
    pub fn move_to(&mut self, profile: u64, id: &str, parent: Option<String>) {
        let parent = self.valid_folder(profile, parent);
        if let Some(p) = &parent {
            if is_within(self.list(profile), p, id) {
                return;
            }
        }
        let order = self.top_order(profile, parent.as_deref());
        let Some(note) = self.note_mut(profile, id) else { return };
        if note.parent != parent {
            note.parent = parent;
            note.order = order;
            note.modified = now();
            self.mark_dirty(profile);
        }
    }

    /// Posunout v ručním pořadí o jedno místo nahoru / dolů (mezi sourozenci stejného druhu).
    pub fn move_step(&mut self, profile: u64, id: &str, up: bool) {
        let list = self.list(profile);
        let Some(note) = list.iter().find(|n| n.id == id) else { return };
        let folder = note.folder;
        let siblings: Vec<usize> = children(list, note.parent.as_deref(), NoteSort::Manual)
            .into_iter()
            .filter(|&i| list[i].folder == folder)
            .collect();
        let Some(pos) = siblings.iter().position(|&i| list[i].id == id) else { return };
        let other = if up { pos.checked_sub(1) } else { Some(pos + 1).filter(|&p| p < siblings.len()) };
        let Some(other) = other else { return };
        let Some(data) = self.profiles.get_mut(&profile) else { return };
        // Pořadí na celé úrovni přečíslovat, ať jsou hodnoty různé, a pak prohodit.
        for (n, &i) in siblings.iter().enumerate() {
            data.notes[i].order = n as i64 * 10;
        }
        let (a, b) = (siblings[pos], siblings[other]);
        let tmp = data.notes[a].order;
        data.notes[a].order = data.notes[b].order;
        data.notes[b].order = tmp;
        self.mark_dirty(profile);
    }

    /// Naposledy změněné poznámky profilu (pro kartu na startovací stránce).
    pub fn recent(&self, profile: u64, count: usize) -> Vec<&Note> {
        let list = self.list(profile);
        let mut notes: Vec<&Note> = list.iter().filter(|n| !n.folder && alive(list, n)).collect();
        notes.sort_by(|a, b| b.modified.cmp(&a.modified));
        notes.truncate(count);
        notes
    }

    /// Profil byl smazán – zmizí i jeho poznámky.
    pub fn remove_profile(&mut self, profile: u64) {
        self.profiles.remove(&profile);
        let _ = std::fs::remove_file(dir().join(format!("{profile}.json")));
        if self.panel_profile == Some(profile) {
            self.panel_profile = None;
        }
    }

    /// Uloží změněné profily, když od změny uběhla chvíle (volat průběžně) nebo `force`.
    pub fn save_if_due(&mut self, profiles: &Profiles, force: bool) {
        let Some(since) = self.dirty_since else { return };
        if !force && since.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.dirty_since = None;
        let _ = std::fs::create_dir_all(dir());
        for (id, data) in &mut self.profiles {
            if !data.dirty {
                continue;
            }
            data.dirty = false;
            // Dočasné profily mají poznámky jen v paměti.
            if !profiles.get(*id).is_some_and(|p| !p.temporary) {
                continue;
            }
            let path = dir().join(format!("{id}.json"));
            if let Ok(bytes) = serde_json::to_vec_pretty(&*data) {
                let tmp = path.with_extension("json.tmp");
                if std::fs::write(&tmp, bytes).is_ok() {
                    let _ = std::fs::rename(&tmp, &path);
                }
            }
        }
    }

    fn apply(&mut self, profile: u64, op: Op) {
        match op {
            Op::Select(id) => {
                let target = self.get(profile, &id).map(|n| if n.folder { Some(n.id.clone()) } else { n.parent.clone() });
                if let Some(target) = target {
                    self.target = target;
                }
                if self.renaming.as_ref().is_some_and(|(r, _)| *r != id) {
                    self.renaming = None;
                }
                self.selected = Some(id);
            },
            Op::ToggleFolder(id) => {
                if !self.open_folders.remove(&id) {
                    self.open_folders.insert(id);
                }
            },
            Op::NewNote => {
                self.selected = None;
                self.draft.clear();
                self.focus_editor = true;
            },
            Op::NewFolder => {
                let parent = self.target.clone();
                let id = self.add_folder(profile, parent.clone(), t("Nová složka"));
                if let Some(parent) = parent {
                    self.open_folders.insert(parent);
                }
                self.selected = Some(id.clone());
                self.target = Some(id.clone());
                self.renaming = Some((id, t("Nová složka").to_string()));
                self.focus_rename = true;
            },
            Op::CreateFromDraft => {
                let text = std::mem::take(&mut self.draft);
                let parent = self.target.clone();
                let id = self.add_note(profile, parent.clone(), text);
                if let Some(parent) = parent {
                    self.open_folders.insert(parent);
                }
                self.selected = Some(id);
            },
            Op::Delete(id) => {
                if self.selected.as_deref() == Some(id.as_str()) {
                    self.selected = None;
                }
                self.delete(profile, &id);
            },
            Op::Restore(id) => self.restore(profile, &id),
            Op::Purge(id) => {
                if self.selected.as_deref() == Some(id.as_str()) {
                    self.selected = None;
                }
                self.purge(profile, &id);
            },
            Op::EmptyTrash => {
                self.empty_trash(profile);
                if self.selected.as_deref().is_some_and(|s| self.get(profile, s).is_none()) {
                    self.selected = None;
                }
            },
            Op::MoveTo(id, parent) => {
                if let Some(parent) = &parent {
                    self.open_folders.insert(parent.clone());
                }
                self.move_to(profile, &id, parent);
            },
            Op::Step(id, up) => self.move_step(profile, &id, up),
            Op::StartRename(id) => {
                let name = self.get(profile, &id).map(|n| n.name.clone()).unwrap_or_default();
                self.renaming = Some((id, name));
                self.focus_rename = true;
            },
            Op::Rename(id, name) => self.rename(profile, &id, &name),
        }
    }
}

// ---- Panel v boční liště ----------------------------------------------------------------

/// Panel Poznámky. Vrátí odkaz k otevření (klik na odkaz v náhledu Markdownu).
pub fn panel(ui: &mut egui::Ui, notes: &mut Notes, profiles: &Profiles, profile: u64) -> Option<BookmarkAction> {
    // Jiný profil (aktivní tab) – výběr z minulého profilu neplatí.
    if notes.panel_profile != Some(profile) {
        notes.panel_profile = Some(profile);
        notes.selected = None;
        notes.target = None;
        notes.renaming = None;
        notes.draft.clear();
    }
    // Vybraná položka mohla zmizet (smazání natrvalo).
    if notes.selected.as_deref().is_some_and(|s| notes.get(profile, s).is_none()) {
        notes.selected = None;
    }
    let mut ops: Vec<Op> = Vec::new();
    let mut open_url: Option<String> = None;

    // -- Hledání a tlačítka --
    ui.horizontal(|ui| {
        // Přesně: tři tlačítka po 26 px + mezery (jinak panel s každým snímkem roste).
        let gap = ui.spacing().item_spacing.x;
        let width = (ui.available_width() - 3.0 * (26.0 + gap) - 1.0).max(60.0);
        ui.add(egui::TextEdit::singleline(&mut notes.filter).hint_text(t("Vyhledávání")).desired_width(width));
        if icon_button(ui, Icon::Plus, false, true).on_hover_text(t("Nová poznámka")).clicked() {
            ops.push(Op::NewNote);
        }
        let selected = notes.selected.clone();
        if icon_button(ui, Icon::Minus, false, selected.is_some())
            .on_hover_text(t("Smazat (z koše natrvalo)"))
            .clicked()
        {
            if let Some(id) = selected {
                ops.push(Op::Delete(id));
            }
        }
        if icon_button(ui, Icon::NewFolder, false, true).on_hover_text(t("Nová složka")).clicked() {
            ops.push(Op::NewFolder);
        }
    });
    let mut sort = notes.prefs.sort;
    // Šířka výběru je bez šipky a okrajů – ty si ComboBox přidá sám.
    let spacing = ui.spacing();
    let combo_width =
        (ui.available_width() - spacing.icon_width - spacing.icon_spacing - 2.0 * spacing.button_padding.x - 2.0)
            .max(80.0);
    egui::ComboBox::from_id_salt("telson_notes_sort")
        .width(combo_width)
        .truncate()
        .selected_text(sort.label())
        .show_ui(ui, |ui| {
            for s in NoteSort::ALL {
                ui.selectable_value(&mut sort, s, s.label());
            }
        });
    if sort != notes.prefs.sort {
        notes.prefs.sort = sort;
        notes.save_prefs();
    }
    if let Some(name) = profiles.get(profile).map(|p| p.name.as_str()) {
        ui.weak(tr!("Profil {name}", name = name));
    }
    ui.add_space(2.0);

    // -- Editor dole (velikost jde měnit) --
    egui::Panel::bottom("telson_notes_editor").resizable(true).default_size(240.0).show_inside(ui, |ui| {
        editor(ui, notes, profile, &mut ops, &mut open_url);
    });

    // -- Seznam --
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let Notes { profiles: data, prefs, open_folders, selected, renaming, focus_rename, trash_open, filter, .. } =
            &mut *notes;
        let list: &[Note] = data.get(&profile).map_or(&[], |p| p.notes.as_slice());
        let filter = filter.trim().to_lowercase();
        let mut ctx = TreeCtx {
            list,
            sort: prefs.sort,
            open: open_folders,
            selected: selected.as_deref(),
            renaming,
            focus_rename,
            ops: &mut ops,
        };
        if !filter.is_empty() {
            search_results(ui, &mut ctx, &filter);
            return;
        }
        if list.iter().all(|n| n.deleted.is_some()) {
            ui.weak(t("Zatím žádné poznámky. Začněte psát dole."));
        }
        tree(ui, &mut ctx, None, 0);
        trash(ui, &mut ctx, trash_open);
    });

    for op in ops {
        notes.apply(profile, op);
    }

    let url = Url::parse(&open_url?).ok()?;
    Some(BookmarkAction::Open { url, profile, engine: Engine::Servo, experimental: false, new_tab: true })
}

struct TreeCtx<'a> {
    list: &'a [Note],
    sort: NoteSort,
    open: &'a HashSet<String>,
    selected: Option<&'a str>,
    renaming: &'a mut Option<(String, String)>,
    focus_rename: &'a mut bool,
    ops: &'a mut Vec<Op>,
}

/// Jeden řádek seznamu. Vrátí odpověď řádku (kliknutí, kontextové menu).
fn row(ui: &mut egui::Ui, ctx: &mut TreeCtx, note: &Note, depth: usize, subtitle: Option<String>) -> egui::Response {
    let height = if subtitle.is_some() { 36.0 } else { 24.0 };
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let selected = ctx.selected == Some(note.id.as_str());
    if selected {
        ui.painter().rect_filled(rect, 4.0, ui.visuals().selection.bg_fill.gamma_multiply(0.5));
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let inner = rect.shrink2(egui::vec2(4.0, 0.0));
    let inner = egui::Rect::from_min_max(inner.min + egui::vec2(depth as f32 * 14.0, 0.0), inner.max);
    let mut child = ui.new_child(
        egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let ui = &mut child;
    ui.spacing_mut().item_spacing.x = 4.0;
    if note.folder {
        let open = ctx.open.contains(&note.id);
        icon(ui, if open { Icon::ChevronDown } else { Icon::ChevronRight });
        icon(ui, Icon::Folder);
    } else {
        icon(ui, Icon::Note);
    }
    let is_renaming = ctx.renaming.as_ref().is_some_and(|(id, _)| *id == note.id);
    if is_renaming {
        let mut commit = None;
        let mut cancel = false;
        if let Some((_, name)) = ctx.renaming.as_mut() {
            let edit = ui.add(egui::TextEdit::singleline(name).desired_width(ui.available_width()));
            if *ctx.focus_rename {
                *ctx.focus_rename = false;
                edit.request_focus();
            }
            if edit.lost_focus() {
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    cancel = true;
                } else {
                    commit = Some(name.clone());
                }
            }
        }
        if let Some(name) = commit {
            ctx.ops.push(Op::Rename(note.id.clone(), name));
            *ctx.renaming = None;
        } else if cancel {
            *ctx.renaming = None;
        }
    } else {
        if note.folder {
            let count = ctx.list.iter().filter(|n| n.deleted.is_none() && n.parent.as_deref() == Some(&note.id)).count();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if count > 0 {
                    ui.weak(count.to_string());
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(note.title()).truncate().selectable(false));
                });
            });
        } else if let Some(subtitle) = subtitle {
            ui.vertical(|ui| {
                ui.add_space(2.0);
                ui.add(egui::Label::new(note.title()).truncate().selectable(false));
                ui.add(egui::Label::new(egui::RichText::new(subtitle).weak().small()).truncate().selectable(false));
            });
        } else {
            ui.add(egui::Label::new(note.title()).truncate().selectable(false));
        }
    }
    response
}

/// Kontextové menu položky mimo koš.
fn item_menu(ui: &mut egui::Ui, ctx: &mut TreeCtx, note: &Note) {
    let list = ctx.list;
    if note.folder && ui.button(t("Přejmenovat")).clicked() {
        ctx.ops.push(Op::StartRename(note.id.clone()));
        ui.close();
    }
    if ctx.sort == NoteSort::Manual {
        if ui.button(t("Posunout nahoru")).clicked() {
            ctx.ops.push(Op::Step(note.id.clone(), true));
            ui.close();
        }
        if ui.button(t("Posunout dolů")).clicked() {
            ctx.ops.push(Op::Step(note.id.clone(), false));
            ui.close();
        }
    }
    ui.menu_button(t("Přesunout do"), |ui| {
        if ui.add_enabled(note.parent.is_some(), egui::Button::new(t("Nejvyšší úroveň"))).clicked() {
            ctx.ops.push(Op::MoveTo(note.id.clone(), None));
            ui.close();
        }
        let mut folders: Vec<(&Note, String)> = list
            .iter()
            .filter(|f| f.folder && alive(list, f) && !is_within(list, &f.id, &note.id))
            .map(|f| {
                let path = folder_path(list, Some(&f.id));
                (f, path)
            })
            .collect();
        folders.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        for (folder, path) in folders {
            let here = note.parent.as_deref() == Some(folder.id.as_str());
            if ui.add_enabled(!here, egui::Button::new(path)).clicked() {
                ctx.ops.push(Op::MoveTo(note.id.clone(), Some(folder.id.clone())));
                ui.close();
            }
        }
    });
    ui.separator();
    if ui.button(t("Smazat")).clicked() {
        ctx.ops.push(Op::Delete(note.id.clone()));
        ui.close();
    }
}

/// Strom složek a poznámek od úrovně `parent`.
fn tree(ui: &mut egui::Ui, ctx: &mut TreeCtx, parent: Option<&str>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let list = ctx.list;
    for i in children(list, parent, ctx.sort) {
        let note = &list[i];
        let response = row(ui, ctx, note, depth, None);
        if response.clicked() {
            ctx.ops.push(Op::Select(note.id.clone()));
            if note.folder {
                ctx.ops.push(Op::ToggleFolder(note.id.clone()));
            }
        }
        if note.folder && response.double_clicked() {
            ctx.ops.push(Op::StartRename(note.id.clone()));
        }
        response.context_menu(|ui| item_menu(ui, ctx, note));
        if note.folder && ctx.open.contains(&note.id) {
            tree(ui, ctx, Some(&note.id), depth + 1);
        }
    }
}

/// Výsledky hledání – plochý seznam poznámek se složkou.
fn search_results(ui: &mut egui::Ui, ctx: &mut TreeCtx, filter: &str) {
    let list = ctx.list;
    let mut found: Vec<&Note> = list
        .iter()
        .filter(|n| {
            !n.folder
                && alive(list, n)
                && (n.text.to_lowercase().contains(filter) || n.title().to_lowercase().contains(filter))
        })
        .collect();
    found.sort_by(|a, b| b.modified.cmp(&a.modified));
    if found.is_empty() {
        ui.weak(t("Nic nenalezeno."));
        return;
    }
    for note in found {
        let path = folder_path(list, note.parent.as_deref());
        let subtitle = if path.is_empty() { time_label(note.modified) } else { format!("{path} · {}", time_label(note.modified)) };
        let response = row(ui, ctx, note, 0, Some(subtitle));
        if response.clicked() {
            ctx.ops.push(Op::Select(note.id.clone()));
        }
        response.context_menu(|ui| item_menu(ui, ctx, note));
    }
}

/// Koš na konci seznamu.
fn trash(ui: &mut egui::Ui, ctx: &mut TreeCtx, open: &mut bool) {
    // V koši jsou položky smazané přímo (ne obsah smazané složky – ten jde se složkou).
    let list = ctx.list;
    let mut items: Vec<&Note> = list
        .iter()
        .filter(|n| {
            n.deleted.is_some()
                && n.parent.as_deref().is_none_or(|p| list.iter().find(|x| x.id == p).is_none_or(|x| alive(list, x)))
        })
        .collect();
    items.sort_by(|a, b| b.deleted.cmp(&a.deleted));
    ui.add_space(4.0);
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 24.0), egui::Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(4.0, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.spacing_mut().item_spacing.x = 4.0;
    icon(&mut child, if *open { Icon::ChevronDown } else { Icon::ChevronRight });
    icon(&mut child, Icon::Trash);
    child.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if !items.is_empty() {
            ui.weak(items.len().to_string());
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(t("Koš")).selectable(false));
        });
    });
    if response.clicked() {
        *open = !*open;
    }
    response.context_menu(|ui| {
        if ui.add_enabled(!items.is_empty(), egui::Button::new(t("Vysypat koš"))).clicked() {
            ctx.ops.push(Op::EmptyTrash);
            ui.close();
        }
    });
    if !*open {
        return;
    }
    if items.is_empty() {
        ui.indent("telson_notes_trash_empty", |ui| ui.weak(t("Koš je prázdný.")));
        return;
    }
    for note in items {
        let subtitle = tr!("Smazáno {time}", time = time_label(note.deleted.unwrap_or_default()));
        let response = row(ui, ctx, note, 1, Some(subtitle));
        if response.clicked() {
            ctx.ops.push(Op::Select(note.id.clone()));
        }
        response.context_menu(|ui| {
            if ui.button(t("Obnovit")).clicked() {
                ctx.ops.push(Op::Restore(note.id.clone()));
                ui.close();
            }
            if ui.button(t("Smazat natrvalo")).clicked() {
                ctx.ops.push(Op::Purge(note.id.clone()));
                ui.close();
            }
        });
    }
}

/// Formátování z lišty nad editorem (vkládá značky Markdownu).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Bold,
    Italic,
    Heading,
    List,
    Task,
    Link,
}

impl Format {
    const ALL: [Format; 6] = [Format::Bold, Format::Italic, Format::Heading, Format::List, Format::Task, Format::Link];

    fn icon(self) -> Icon {
        match self {
            Format::Bold => Icon::Bold,
            Format::Italic => Icon::Italic,
            Format::Heading => Icon::Heading,
            Format::List => Icon::List,
            Format::Task => Icon::Task,
            Format::Link => Icon::Link,
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Format::Bold => t("Tučně (Ctrl+B)"),
            Format::Italic => t("Kurzíva (Ctrl+I)"),
            Format::Heading => t("Nadpis"),
            Format::List => t("Odrážky"),
            Format::Task => t("Úkol k odškrtnutí"),
            Format::Link => t("Odkaz (Ctrl+K)"),
        }
    }
}

/// Bajtová pozice `ci`-tého znaku (kurzor egui počítá ve znacích).
fn byte_at(text: &str, ci: usize) -> usize {
    text.char_indices().nth(ci).map_or(text.len(), |(b, _)| b)
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// Obalí výběr `a..b` (znaky) značkami; podruhé je zase odebere. Vrátí nový výběr.
fn wrap(text: &mut String, a: usize, b: usize, pre: &str, post: &str, placeholder: &str) -> (usize, usize) {
    let (pa, pb) = (byte_at(text, a), byte_at(text, b));
    let pre_n = chars(pre);
    if a != b && text[..pa].ends_with(pre) && text[pb..].starts_with(post) {
        text.replace_range(pb..pb + post.len(), "");
        text.replace_range(pa - pre.len()..pa, "");
        return (a - pre_n, b - pre_n);
    }
    if a == b {
        text.insert_str(pa, &format!("{pre}{placeholder}{post}"));
        return (a + pre_n, a + pre_n + chars(placeholder));
    }
    text.insert_str(pb, post);
    text.insert_str(pa, pre);
    (a + pre_n, b + pre_n)
}

/// Začátky řádků, které se navzájem nahrazují (nadpis, úkol, odrážka).
const LINE_PREFIXES: [&str; 6] = ["### ", "## ", "# ", "- [ ] ", "- [x] ", "- "];

/// Přidá / odebere značku na začátku všech řádků výběru. Vrátí nový výběr.
fn line_prefix(text: &mut String, a: usize, b: usize, prefix: &str) -> (usize, usize) {
    let (pa, pb) = (byte_at(text, a), byte_at(text, b));
    let start = text[..pa].rfind('\n').map_or(0, |i| i + 1);
    let end = text[pb..].find('\n').map_or(text.len(), |i| pb + i);
    let lines: Vec<&str> = text[start..end].split('\n').collect();
    let has = |line: &str| {
        // Odrážka „- “ není úkol „- [ ] “.
        line.starts_with(prefix) && (prefix != "- " || !(line.starts_with("- [ ] ") || line.starts_with("- [x] ")))
    };
    let all = lines.iter().all(|&l| has(l));
    let new: Vec<String> = lines
        .iter()
        .map(|&line| {
            if all {
                line[prefix.len()..].to_string()
            } else if has(line) {
                line.to_string()
            } else {
                let rest = LINE_PREFIXES.iter().find_map(|p| line.strip_prefix(p)).unwrap_or(line);
                format!("{prefix}{rest}")
            }
        })
        .collect();
    let block = new.join("\n");
    let start_c = chars(&text[..start]);
    let block_c = chars(&block);
    let single = lines.len() == 1;
    text.replace_range(start..end, &block);
    if single { (start_c + block_c, start_c + block_c) } else { (start_c, start_c + block_c) }
}

/// Provede formátování na výběru `a..b` (znaky). Vrátí nový výběr.
fn format_text(text: &mut String, a: usize, b: usize, format: Format) -> (usize, usize) {
    match format {
        Format::Bold => wrap(text, a, b, "**", "**", t("tučně")),
        Format::Italic => wrap(text, a, b, "_", "_", t("kurzíva")),
        Format::Heading => line_prefix(text, a, b, "# "),
        Format::List => line_prefix(text, a, b, "- "),
        Format::Task => line_prefix(text, a, b, "- [ ] "),
        Format::Link => {
            let (pa, pb) = (byte_at(text, a), byte_at(text, b));
            let selected = text[pa..pb].to_string();
            if selected.starts_with("http://") || selected.starts_with("https://") {
                // Vybraná adresa → [odkaz](adresa), označí se text odkazu.
                let new = tr!("[odkaz]({url})", url = selected);
                text.replace_range(pa..pb, &new);
                (a + 1, a + 1 + chars("odkaz"))
            } else {
                // Vybraný text → [text](https://), označí se adresa k přepsání.
                let label = if selected.is_empty() { "odkaz".to_string() } else { selected };
                let new = format!("[{label}](https://)");
                text.replace_range(pa..pb, &new);
                let url_start = a + chars(&label) + 3;
                (url_start, url_start + chars("https://"))
            }
        },
    }
}

/// Formátování na textu editoru podle jeho uloženého výběru; nastaví nový výběr a fokus.
fn apply_format(ctx: &egui::Context, id: egui::Id, text: &mut String, format: Format) {
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let len = chars(text);
    let (a, b) = state
        .cursor
        .char_range()
        .map(|r| {
            let (x, y) = (r.primary.index.min(len), r.secondary.index.min(len));
            (x.min(y), x.max(y))
        })
        .unwrap_or((len, len));
    let (na, nb) = format_text(text, a, b, format);
    state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
        egui::text::CCursor::new(na),
        egui::text::CCursor::new(nb),
    )));
    state.store(ctx, id);
    ctx.memory_mut(|m| m.request_focus(id));
}

/// Lišta formátování + klávesové zkratky (jen když má editor fokus).
fn format_bar(ui: &mut egui::Ui, editor_id: egui::Id) -> Option<Format> {
    let mut format = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for f in Format::ALL {
            if icon_button(ui, f.icon(), false, true).on_hover_text(f.hint()).clicked() {
                format = Some(f);
            }
        }
    });
    if ui.memory(|m| m.has_focus(editor_id)) {
        ui.input_mut(|i| {
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::B) {
                format = Some(Format::Bold);
            } else if i.consume_key(egui::Modifiers::COMMAND, egui::Key::I) {
                format = Some(Format::Italic);
            } else if i.consume_key(egui::Modifiers::COMMAND, egui::Key::K) {
                format = Some(Format::Link);
            }
        });
    }
    format
}

/// Lišta formátování pro jiný editor (karta „Rychlé poznámky“ na startovací stránce).
/// Volat **před** `TextEdit` s ID `editor_id`; vrací `true`, když se text změnil.
pub fn format_toolbar(ui: &mut egui::Ui, editor_id: egui::Id, text: &mut String) -> bool {
    match format_bar(ui, editor_id) {
        Some(format) => {
            apply_format(ui.ctx(), editor_id, text, format);
            true
        },
        None => false,
    }
}

/// Editor vybrané poznámky (nebo rozepsané nové) dole v panelu.
fn editor(ui: &mut egui::Ui, notes: &mut Notes, profile: u64, ops: &mut Vec<Op>, open_url: &mut Option<String>) {
    let selected = notes.selected.clone().and_then(|id| notes.get(profile, &id).cloned());
    let note = selected.filter(|n| !n.folder);
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let preview = notes.prefs.preview;
        if icon_button(ui, Icon::Markdown, preview, note.is_some())
            .on_hover_text(t("Náhled Markdownu"))
            .clicked()
        {
            notes.prefs.preview = !preview;
            notes.save_prefs();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match &note {
            Some(n) if n.deleted.is_some() => {
                if ui.small_button(t("Obnovit")).clicked() {
                    ops.push(Op::Restore(n.id.clone()));
                }
                ui.weak(t("V koši"));
            },
            Some(n) => {
                ui.weak(tr!("Změněno {time}", time = time_label(n.modified)))
                    .on_hover_text(tr!("Vytvořeno {time}", time = time_label(n.created)));
            },
            None => {
                let folder = notes.target.as_deref().and_then(|t| notes.get(profile, t)).map(Note::title);
                ui.weak(match folder {
                    Some(f) => tr!("Nová poznámka ve složce {folder}", folder = f),
                    None => t("Nová poznámka").to_string(),
                });
            },
        });
    });

    let editor_id = egui::Id::new(EDITOR_ID);
    // Lišta formátování: jen při psaní (ne v náhledu a ne v koši).
    let writing = match &note {
        Some(n) => !notes.prefs.preview && n.deleted.is_none(),
        None => true,
    };
    let format = if writing { format_bar(ui, editor_id) } else { None };
    ui.add_space(2.0);

    match note {
        Some(n) if notes.prefs.preview => {
            egui::ScrollArea::vertical().id_salt("telson_note_preview").auto_shrink([false, false]).show(ui, |ui| {
                egui_commonmark::CommonMarkViewer::new().show(ui, &mut notes.md_cache, &n.text);
            });
            // Odkazy z náhledu otevírá Telson v novém tabu.
            ui.ctx().output_mut(|o| {
                o.commands.retain(|c| match c {
                    egui::OutputCommand::OpenUrl(open) => {
                        *open_url = Some(open.url.clone());
                        false
                    },
                    _ => true,
                })
            });
        },
        Some(n) => {
            let editable = n.deleted.is_none();
            let mut text = n.text.clone();
            let mut changed = false;
            if let (Some(format), true) = (format, editable) {
                apply_format(ui.ctx(), editor_id, &mut text, format);
                changed = true;
            }
            changed |= egui::ScrollArea::vertical()
                .id_salt("telson_note_text")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add_sized(
                        ui.available_size(),
                        egui::TextEdit::multiline(&mut text).id(editor_id).interactive(editable).frame(egui::Frame::NONE),
                    )
                    .changed()
                })
                .inner;
            if changed && editable {
                notes.set_text(profile, &n.id, &text);
            }
        },
        None => {
            let mut changed = false;
            if let Some(format) = format {
                apply_format(ui.ctx(), editor_id, &mut notes.draft, format);
                changed = true;
            }
            let response = egui::ScrollArea::vertical()
                .id_salt("telson_note_text")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add_sized(
                        ui.available_size(),
                        egui::TextEdit::multiline(&mut notes.draft)
                            .id(editor_id)
                            .hint_text(t("Nová poznámka"))
                            .frame(egui::Frame::NONE),
                    )
                })
                .inner;
            if notes.focus_editor {
                notes.focus_editor = false;
                response.request_focus();
            }
            changed |= response.changed();
            if changed && !notes.draft.trim().is_empty() {
                ops.push(Op::CreateFromDraft);
            }
        },
    }
}
