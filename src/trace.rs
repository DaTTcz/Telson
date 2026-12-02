//! Ladicí značky průběhu (zatím kvůli Windows – Telson se tam zasekne při spouštění).
//!
//! * `mark(text)` – vždy vypíše řádek s časem od startu procesu.
//! * `every(klíč, text)` – opakovaná místa (smyčka, překreslení, Servo, CEF): vypíše
//!   prvních 5 výskytů, pak každý 200. (s počtem), ať výpis nezahltí disk.
//!
//! Výpis jde na stderr – na Windows ve vydání do `%APPDATA%\Telson\telson.log`
//! (podprocesy CEF do `podproces-<typ>.log`), s `--console` do konzole.
//! Po odladění Windows modul ztlumit (`ENABLED = false`) nebo odstranit.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const ENABLED: bool = true;

fn start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// Vypíše značku vždy.
pub fn mark(text: &str) {
    if ENABLED {
        eprintln!("Telson [{:>7} ms]: {text}", start().elapsed().as_millis());
    }
}

/// Vypíše značku opakovaného místa jen občas (prvních 5×, pak každý 200. výskyt).
pub fn every(key: &'static str, text: impl FnOnce() -> String) {
    if !ENABLED {
        return;
    }
    static COUNTS: OnceLock<Mutex<HashMap<&'static str, u64>>> = OnceLock::new();
    let n = {
        let mut counts = COUNTS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let n = counts.entry(key).or_insert(0);
        *n += 1;
        *n
    };
    if n <= 5 || n % 200 == 0 {
        mark(&format!("{key} #{n}: {}", text()));
    }
}
