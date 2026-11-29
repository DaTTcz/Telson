//! Paměť stránek v Servu (přibližně) – z jeho vlastního měření paměti.
//!
//! Servo na požádání změří paměť a vrátí seznam položek s cestou a velikostí.
//! Položky stránek začínají `url(adresa)` – někdy je v závorce víc adres oddělených
//! „, “ (stránky sdílí skriptové vlákno), pak velikost rozdělíme rovným dílem.
//! Počítají se jen „explicitní“ položky (JavaScript, DOM, rozložení…), ne celková
//! paměť procesu – proto je to jen přibližná paměť stránky.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use servo::Servo;
use servo::profile_traits::mem::{MemoryReportResult, ReportKind};
use servo_base::generic_channel::GenericCallback;

/// Větší položku (64 GB) považujeme za chybu měření.
const MAX_SANE_SIZE: u64 = 64 * 1024 * 1024 * 1024;

/// Paměť podle adresy stránky (bajty).
pub type PerUrl = HashMap<String, u64>;

/// Sečte paměť podle adres stránek.
pub fn per_url(result: &MemoryReportResult) -> PerUrl {
    let mut map = PerUrl::new();
    for process in &result.results {
        for report in &process.reports {
            if matches!(report.kind, ReportKind::NonExplicitSize) {
                continue;
            }
            let Some(first) = report.path.first() else { continue };
            let Some(inner) = first.strip_prefix("url(").and_then(|s| s.strip_suffix(')')) else {
                continue;
            };
            let urls: Vec<&str> = inner.split(", ").filter(|u| !u.is_empty()).collect();
            if urls.is_empty() {
                continue;
            }
            // Servo si při sčítání občas „přetočí“ číslo (v release to nehlídá) – nesmyslně
            // velké položky přeskočíme a sčítáme bez přetečení.
            let size = report.size as u64;
            if size > MAX_SANE_SIZE {
                continue;
            }
            let share = size / urls.len() as u64;
            for url in urls {
                let total = map.entry(url.to_string()).or_default();
                *total = total.saturating_add(share);
            }
        }
    }
    map
}

/// Výsledek měření, který přijde z jiného vlákna.
#[derive(Clone, Default)]
pub struct Pending(Arc<Mutex<Option<PerUrl>>>);

impl Pending {
    /// Požádá Servo o měření. `wake` se zavolá (z jiného vlákna), až bude hotové.
    pub fn request(&self, servo: &Servo, wake: impl Fn() + Send + 'static) {
        let slot = self.0.clone();
        let callback = GenericCallback::<MemoryReportResult>::new(move |result| {
            if let Ok(result) = result {
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(per_url(&result));
                }
                wake();
            }
        });
        match callback {
            Ok(callback) => servo.create_memory_report(callback),
            Err(error) => log::warn!("Telson: měření paměti Serva nejde spustit: {error:?}"),
        }
    }

    /// Hotový výsledek (jen jednou).
    pub fn take(&self) -> Option<PerUrl> {
        self.0.lock().ok().and_then(|mut slot| slot.take())
    }
}

/// Paměť stránky podle její adresy (zkusí i adresu bez `#…`).
pub fn lookup(map: &PerUrl, url: &url::Url) -> Option<u64> {
    if let Some(bytes) = map.get(url.as_str()) {
        return Some(*bytes);
    }
    let mut plain = url.clone();
    plain.set_fragment(None);
    map.get(plain.as_str()).copied()
}
