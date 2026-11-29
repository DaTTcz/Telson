//! Relace: otevřené taby (adresa, profil, jádro), aktivní tab a pohled. Ukládá se
//! průběžně při každé změně do `~/.local/share/telson/relace.json` a po spuštění
//! se obnoví. Taby dočasných profilů se neukládají – jejich profil po zavření zmizí.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::Engine;
use crate::profiles::View;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionTab {
    pub url: String,
    pub profile: u64,
    pub engine: Engine,
    /// Experimentální funkce Serva (baňka) pro tuto stránku.
    #[serde(default)]
    pub experimental: bool,
    /// Připnutý tab.
    #[serde(default)]
    pub pinned: bool,
    /// Titulek stránky (pro uspané taby po obnovení relace).
    #[serde(default)]
    pub title: String,
    /// Stoh tabů, do kterého tab patří.
    #[serde(default)]
    pub stack: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub tabs: Vec<SessionTab>,
    /// Index aktivního tabu v `tabs`.
    #[serde(default)]
    pub active: usize,
    #[serde(default)]
    pub view: Option<View>,
    /// Stohy tabů: (ID, název).
    #[serde(default)]
    pub stacks: Vec<(u64, String)>,
}

fn store_path() -> PathBuf {
    crate::profiles::data_dir().join("relace.json")
}

impl Session {
    pub fn load() -> Option<Session> {
        let data = std::fs::read(store_path()).ok()?;
        serde_json::from_slice(&data).ok()
    }

    pub fn save(&self) {
        let path = store_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(data) = serde_json::to_vec_pretty(self) else {
            return;
        };
        // Přes dočasný soubor, ať relace při pádu nezůstane rozbitá.
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, data).and_then(|_| std::fs::rename(&tmp, &path)).is_err() {
            eprintln!("Telson: relaci se nepodařilo uložit do {}", path.display());
        }
    }
}
