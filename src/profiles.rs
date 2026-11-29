//! Nativní profily – pojmenované sady přihlášení a dat.
//!
//! * Profil má ID, název, barvu a příznak „dočasný“.
//! * Výchozí profil (ID 0) existuje vždy a nejde smazat.
//! * Trvalé profily se ukládají do `~/.local/share/telson/profily.json`.
//! * Dočasné profily žijí jen do zavření Telsonu a jejich data zůstávají jen v paměti.
//! * Profily jde sdružovat do **skupin** (profil může být ve více skupinách).
//!   Okno Telsonu ukazuje taby jednoho **pohledu**: všech profilů, jednoho profilu,
//!   nebo jedné skupiny (`View`).
//!
//! Každé jádro má pro profil vlastní složku s daty:
//! * Blink (CEF): `~/.local/share/telson/cef/profil-<id>` (Chromium vyžaduje, aby složka
//!   profilu byla přímo v `root_cache_path`, ne hlouběji),
//! * Servo: `~/.local/share/telson/servo/profily/<id>` (výchozí profil běží v hlavním
//!   procesu, ostatní každý ve vlastním procesu – viz `servo_remote.rs`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::i18n::t;

/// ID výchozího profilu.
pub const DEFAULT_PROFILE: u64 = 0;

/// Barvy, které dostávají nově vytvořené profily (postupně dokola).
const PALETTE: [[u8; 3]; 8] = [
    [0xe0, 0x6c, 0x2f], // oranžová
    [0x3f, 0xa3, 0x4d], // zelená
    [0xc0, 0x3a, 0x6b], // malinová
    [0x8a, 0x5c, 0xd6], // fialová
    [0xd9, 0xb3, 0x1f], // žlutá
    [0x2f, 0x9b, 0xc8], // modrá
    [0xb0, 0x5a, 0x3c], // hnědá
    [0x5f, 0x7f, 0x8f], // šedomodrá
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub id: u64,
    pub name: String,
    /// Barva profilu (RGB) – proužek pod tabem, štítek v liště.
    pub color: [u8; 3],
    /// Dočasný profil se neukládá a jeho data zůstávají jen v paměti.
    #[serde(skip)]
    pub temporary: bool,
    /// Domovská stránka profilu (nový tab, start). Prázdná = podle nastavení Telsonu.
    #[serde(default)]
    pub home_page: String,
    /// Vyhledávač profilu (šablona adresy s `%s`). Prázdný = podle nastavení Telsonu.
    #[serde(default)]
    pub search: String,
}

impl Profile {
    pub fn is_default(&self) -> bool {
        self.id == DEFAULT_PROFILE
    }

    pub fn color32(&self) -> egui::Color32 {
        egui::Color32::from_rgb(self.color[0], self.color[1], self.color[2])
    }
}

/// Skupina profilů – třeba „Testování e-shopu“ = Admin + Uživatel 1 + Uživatel 2.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Group {
    pub id: u64,
    pub name: String,
    pub color: [u8; 3],
    /// ID profilů ve skupině (v pořadí přidání).
    pub members: Vec<u64>,
}

impl Group {
    pub fn color32(&self) -> egui::Color32 {
        egui::Color32::from_rgb(self.color[0], self.color[1], self.color[2])
    }
}

/// Co okno právě ukazuje: taby všech profilů, jednoho profilu, nebo jedné skupiny.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum View {
    All,
    Profile(u64),
    Group(u64),
}

/// Uložená podoba seznamu profilů.
#[derive(Default, Serialize, Deserialize)]
struct Stored {
    next_id: u64,
    profiles: Vec<Profile>,
    #[serde(default)]
    next_group_id: u64,
    #[serde(default)]
    groups: Vec<Group>,
}

pub struct Profiles {
    list: Vec<Profile>,
    next_id: u64,
    groups: Vec<Group>,
    next_group_id: u64,
}

/// Kořenová složka s daty Telsonu (`$XDG_DATA_HOME/telson` nebo `~/.local/share/telson`;
/// na Windows `%APPDATA%\Telson`).
#[cfg(windows)]
pub fn data_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Telson")
}

#[cfg(not(windows))]
pub fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("telson")
}

/// Kořenová složka dat CEF (`root_cache_path`).
pub fn cef_root_dir() -> PathBuf {
    data_dir().join("cef")
}

/// Složka s daty profilu pro CEF. `None` = dočasný profil (data jen v paměti).
pub fn cef_profile_dir(profile: &Profile) -> Option<PathBuf> {
    if profile.temporary {
        None
    } else {
        Some(cef_root_dir().join(format!("profil-{}", profile.id)))
    }
}

/// Složka s daty profilu pro Servo (cookies, úložiště stránek).
/// `None` = dočasný profil (data jen v paměti).
pub fn servo_profile_dir(profile: &Profile) -> Option<PathBuf> {
    if profile.temporary {
        None
    } else {
        Some(data_dir().join("servo").join("profily").join(profile.id.to_string()))
    }
}

fn store_path() -> PathBuf {
    data_dir().join("profily.json")
}

impl Profiles {
    /// Načte profily z disku (nebo vytvoří jen výchozí profil).
    pub fn load() -> Self {
        let stored: Stored = std::fs::read_to_string(store_path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();

        // Výchozí profil existuje vždy (uložený i se svým názvem, barvou a domovskou
        // stránkou, jinak nový).
        let default = stored
            .profiles
            .iter()
            .find(|p| p.id == DEFAULT_PROFILE)
            .cloned()
            .unwrap_or_else(|| Profile {
                id: DEFAULT_PROFILE,
                name: "Výchozí".to_string(),
                color: [0x80, 0x80, 0x80],
                temporary: false,
                home_page: String::new(),
                search: String::new(),
            });
        let mut list = vec![default];
        list.extend(
            stored
                .profiles
                .into_iter()
                .filter(|p| p.id != DEFAULT_PROFILE),
        );
        let next_id = stored
            .next_id
            .max(list.iter().map(|p| p.id + 1).max().unwrap_or(1));
        // Ve skupinách nechat jen existující profily.
        let mut groups = stored.groups;
        for group in &mut groups {
            group.members.retain(|id| list.iter().any(|p| p.id == *id));
        }
        let next_group_id = stored
            .next_group_id
            .max(groups.iter().map(|g| g.id + 1).max().unwrap_or(1));

        let profiles = Self {
            list,
            next_id,
            groups,
            next_group_id,
        };
        profiles.remove_orphan_data();
        profiles
    }

    /// Uloží trvalé profily na disk.
    pub fn save(&self) {
        let stored = Stored {
            next_id: self.next_id,
            profiles: self
                .list
                .iter()
                .filter(|p| !p.temporary)
                .cloned()
                .collect(),
            next_group_id: self.next_group_id,
            // Dočasné profily se neukládají – ani ve skupinách.
            groups: self
                .groups
                .iter()
                .map(|group| {
                    let mut group = group.clone();
                    group
                        .members
                        .retain(|id| self.get(*id).is_some_and(|p| !p.temporary));
                    group
                })
                .collect(),
        };
        let _ = std::fs::create_dir_all(data_dir());
        match serde_json::to_string_pretty(&stored) {
            Ok(text) => {
                if let Err(error) = std::fs::write(store_path(), text) {
                    eprintln!("Telson: profily se nepodařilo uložit: {error}");
                }
            },
            Err(error) => eprintln!("Telson: profily se nepodařilo uložit: {error}"),
        }
    }

    /// Smaže složky s daty profilů, které už neexistují (smazané profily).
    /// Volá se při startu, kdy data ještě nikdo nemá otevřená.
    fn remove_orphan_data(&self) {
        let is_known =
            |id: u64| self.list.iter().any(|p| p.id == id && !p.temporary);

        // CEF: složky `profil-<id>` přímo v kořeni dat CEF (ostatní složky jsou CEF).
        if let Ok(entries) = std::fs::read_dir(cef_root_dir()) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(id) = name.to_str().and_then(|n| n.strip_prefix("profil-")) else {
                    continue;
                };
                if !id.parse::<u64>().is_ok_and(is_known) {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
        // Stará umístění z první verze (CEF je tam profily vytvořit neuměl).
        let _ = std::fs::remove_dir_all(cef_root_dir().join("profily"));

        // Servo: složky `<id>` ve `servo/profily`.
        if let Ok(entries) = std::fs::read_dir(data_dir().join("servo").join("profily")) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let known = name
                    .to_str()
                    .and_then(|n| n.parse::<u64>().ok())
                    .is_some_and(is_known);
                if !known {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
    }

    pub fn all(&self) -> &[Profile] {
        &self.list
    }

    pub fn get(&self, id: u64) -> Option<&Profile> {
        self.list.iter().find(|p| p.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Profile> {
        self.list.iter_mut().find(|p| p.id == id)
    }

    /// Vytvoří nový profil a vrátí jeho ID.
    pub fn add(&mut self, temporary: bool) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let color = PALETTE[(id as usize - 1) % PALETTE.len()];
        let name = if temporary {
            tr!("Dočasný {id}", id = id)
        } else {
            tr!("Profil {id}", id = id)
        };
        self.list.push(Profile {
            id,
            name,
            color,
            temporary,
            home_page: String::new(),
            search: String::new(),
        });
        if !temporary {
            self.save();
        }
        id
    }

    /// Smaže profil (výchozí nejde). Data na disku se smažou při dalším startu.
    pub fn remove(&mut self, id: u64) {
        if id == DEFAULT_PROFILE {
            return;
        }
        self.list.retain(|p| p.id != id);
        for group in &mut self.groups {
            group.members.retain(|member| *member != id);
        }
        self.save();
    }

    // ---- Skupiny ---------------------------------------------------------------------------

    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    pub fn group(&self, id: u64) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }

    pub fn group_mut(&mut self, id: u64) -> Option<&mut Group> {
        self.groups.iter_mut().find(|g| g.id == id)
    }

    pub fn add_group(&mut self) -> u64 {
        let id = self.next_group_id.max(1);
        self.next_group_id = id + 1;
        let color = PALETTE[(id as usize + 3) % PALETTE.len()];
        self.groups.push(Group {
            id,
            name: format!("Skupina {id}"),
            color,
            members: Vec::new(),
        });
        self.save();
        id
    }

    pub fn remove_group(&mut self, id: u64) {
        self.groups.retain(|g| g.id != id);
        self.save();
    }

    // ---- Pohledy ---------------------------------------------------------------------------

    /// Patří profil do pohledu?
    pub fn view_contains(&self, view: View, profile: u64) -> bool {
        match view {
            View::All => true,
            View::Profile(id) => id == profile,
            View::Group(id) => self.group(id).is_some_and(|g| g.members.contains(&profile)),
        }
    }

    /// Existuje ještě profil/skupina pohledu?
    pub fn view_exists(&self, view: View) -> bool {
        match view {
            View::All => true,
            View::Profile(id) => self.get(id).is_some(),
            View::Group(id) => self.group(id).is_some(),
        }
    }

    pub fn view_name(&self, view: View) -> String {
        match view {
            View::All => t("Všechny profily").to_string(),
            View::Profile(id) => self.get(id).map(|p| p.name.clone()).unwrap_or_default(),
            View::Group(id) => self.group(id).map(|g| g.name.clone()).unwrap_or_default(),
        }
    }

    /// Barva pohledu (u „všech profilů“ žádná).
    pub fn view_color(&self, view: View) -> Option<egui::Color32> {
        match view {
            View::All => None,
            View::Profile(id) => self.get(id).map(Profile::color32),
            View::Group(id) => self.group(id).map(Group::color32),
        }
    }

    /// Profil, do kterého v pohledu otevřít nový tab, když žádný jiný není po ruce.
    pub fn view_primary_profile(&self, view: View) -> u64 {
        match view {
            View::All => DEFAULT_PROFILE,
            View::Profile(id) => id,
            View::Group(id) => self
                .group(id)
                .and_then(|g| g.members.first().copied())
                .unwrap_or(DEFAULT_PROFILE),
        }
    }
}
