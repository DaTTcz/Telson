//! Velikost a maximalizace hlavního okna – zapamatuje se při ukončení
//! a použije při dalším spuštění. Platí pro celý prohlížeč (`okno.json`).

use serde::{Deserialize, Serialize};
use winit::dpi::LogicalSize;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    /// Velikost nemaximalizovaného okna v logických bodech.
    pub width: f64,
    pub height: f64,
    pub maximized: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            width: 1280.0,
            height: 800.0,
            maximized: false,
        }
    }
}

/// Menší okno nemá smysl obnovovat (např. zachycená velikost při minimalizaci).
const MIN_WIDTH: f64 = 480.0;
const MIN_HEIGHT: f64 = 320.0;

fn store_path() -> std::path::PathBuf {
    crate::profiles::data_dir().join("okno.json")
}

impl WindowState {
    pub fn load() -> Self {
        let state: Self = std::fs::read(store_path())
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        Self {
            width: state.width.max(MIN_WIDTH),
            height: state.height.max(MIN_HEIGHT),
            maximized: state.maximized,
        }
    }

    pub fn save(&self) {
        if let Ok(data) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(store_path(), data);
        }
    }

    pub fn size(&self) -> LogicalSize<f64> {
        LogicalSize::new(self.width, self.height)
    }

    /// Nová velikost nemaximalizovaného okna (z události `Resized`).
    pub fn remember_size(&mut self, size: LogicalSize<f64>) {
        if size.width >= MIN_WIDTH && size.height >= MIN_HEIGHT {
            self.width = size.width.round();
            self.height = size.height.round();
        }
    }
}
