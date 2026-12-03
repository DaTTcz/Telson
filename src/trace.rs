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

/// Poslední místo, kudy program prošel (i když se nevypsalo), a kdy.
static LAST: Mutex<Option<(String, Instant)>> = Mutex::new(None);
/// Kdy naposledy proběhla hlavní smyčka (`beat()`).
static BEAT: Mutex<Option<Instant>> = Mutex::new(None);

fn remember(place: String) {
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some((place, Instant::now()));
}

/// Hlavní smyčka žije (volat z každé události smyčky).
pub fn beat() {
    *BEAT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
}

/// Hlídač: vlákno, které každých 500 ms zkontroluje hlavní smyčku. Když se přes
/// 2 s nehnula (okno „neodpovídá“), vypíše poslední místo, kudy program prošel.
pub fn start_watchdog() {
    if !ENABLED {
        return;
    }
    std::thread::spawn(|| {
        let mut reported = false;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let Some(beat) = *BEAT.lock().unwrap_or_else(|e| e.into_inner()) else {
                continue;
            };
            let stalled = beat.elapsed();
            if stalled.as_secs() >= 2 {
                if !reported {
                    reported = true;
                    let last = LAST.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let last = match last {
                        Some((place, at)) => format!("{place} (před {} ms)", at.elapsed().as_millis()),
                        None => "?".to_string(),
                    };
                    mark(&format!(
                        "ZASEKNUTÍ: smyčka stojí {} ms, poslední místo: {last}",
                        stalled.as_millis()
                    ));
                }
            } else if reported {
                reported = false;
                mark("smyčka zase běží");
            }
        }
    });
}

/// Vypíše značku vždy.
pub fn mark(text: &str) {
    if ENABLED {
        remember(text.chars().take(120).collect());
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
    } else {
        remember(format!("{key} #{n}"));
    }
}
