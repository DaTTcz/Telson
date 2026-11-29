//! Protokol mezi hlavním oknem Telsonu a procesem se Servem pro jeden profil.
//!
//! * Zprávy jdou přes unixový socket jako JSON, jedna zpráva na řádek.
//! * Snímky stránky se nepřenáší socketem, ale přes sdílenou paměť: proces se Servem
//!   zapíše pixely (RGBA, řádky shora dolů) do souboru v `$XDG_RUNTIME_DIR` (tmpfs,
//!   tedy jen v RAM), namapovaného do paměti, a pošle zprávu `Frame` s jeho cestou.
//!   Hlavní okno snímek zkopíruje a potvrdí ho (`FrameAck`); do té doby proces
//!   další snímek nezapisuje.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use servo::{Cursor, InputEvent};

use crate::page_controls::{ControlResponse, PageControl};

/// Přepínač příkazové řádky, kterým hlavní okno spouští proces se Servem.
pub const HOST_FLAG: &str = "--telson-servo-host";

/// ID stránky v rámci jednoho procesu se Servem. Stránky otevřené z hlavního okna
/// mají ID od hlavního okna, stránky otevřené webem (nové okno) dostanou ID od procesu
/// s nejvyšším bitem nastaveným, aby se nepotkaly.
pub type ViewId = u64;
pub const HOST_VIEW_ID_BASE: ViewId = 1 << 63;

/// Hlavní okno → proces se Servem.
#[derive(Debug, Serialize, Deserialize)]
pub enum ToHost {
    /// Otevřít novou stránku.
    Open { view: ViewId, url: String, scale: f32 },
    Close { view: ViewId },
    Load { view: ViewId, url: String },
    Reload { view: ViewId },
    /// Zpět / vpřed o `steps` stránek (1 = o jednu; víc = na začátek / konec historie).
    Back {
        view: ViewId,
        #[serde(default = "one")]
        steps: usize,
    },
    Forward {
        view: ViewId,
        #[serde(default = "one")]
        steps: usize,
    },
    /// Aktivní tab: jen jeho snímky se posílají do hlavního okna.
    SetActive { view: ViewId, active: bool },
    /// Velikost plochy stránky ve fyzických pixelech a měřítko (HiDPI).
    Resize { view: ViewId, width: u32, height: u32, scale: f32 },
    /// Myš, klávesnice, kolečko – už převedené na události Serva.
    Input { view: ViewId, event: InputEvent },
    Experimental(bool),
    /// Ztlumit / zapnout zvuk stránky.
    SetMuted { view: ViewId, muted: bool },
    /// Změřit paměť stránek (odpověď `FromHost::Memory`).
    MemoryReport,
    /// Přiblížení stránky (1.0 = 100 %).
    SetZoom { view: ViewId, zoom: f32 },
    /// Posunout stránku (posuvník Telsonu).
    ScrollTo { view: ViewId, x: f32, y: f32 },
    /// Hledání na stránce (Ctrl+F); `next` = další/předchozí nález téhož textu.
    Find {
        view: ViewId,
        text: String,
        forward: bool,
        match_case: bool,
        next: bool,
    },
    /// Konec hledání (zvýraznění zmizí).
    StopFind { view: ViewId },
    /// Výsledek z menu, seznamu nebo dialogu, který stránka vyžádala.
    ControlResponse { view: ViewId, response: ControlResponse },
    /// Hlavní okno si snímek převzalo, další se může zapsat.
    FrameAck,
    /// Ukončit proces (Servo při tom uloží cookies).
    Shutdown,
}

/// Proces se Servem → hlavní okno.
#[derive(Debug, Serialize, Deserialize)]
pub enum FromHost {
    /// Stav stránky pro tab a nástrojovou lištu.
    State {
        view: ViewId,
        url: Option<String>,
        title: Option<String>,
        loading: bool,
        can_go_back: bool,
        can_go_forward: bool,
        /// Kolik stránek je v historii před a za aktuální.
        #[serde(default)]
        back_steps: usize,
        #[serde(default)]
        forward_steps: usize,
        cursor: Cursor,
        /// Text pro stavový řádek (adresa odkazu pod myší).
        #[serde(default)]
        status: Option<String>,
        /// Stránka přehrává zvuk.
        #[serde(default)]
        audio_playing: bool,
        /// Posun a velikost stránky (pro posuvníky).
        #[serde(default)]
        scroll: Option<crate::audio::ScrollInfo>,
        /// Výsledek hledání na stránce: (počet nálezů, aktivní od 1).
        #[serde(default)]
        find: Option<(usize, usize)>,
    },
    /// Nová ikona stránky (RGBA). `None` = stránka ikonu nemá.
    Favicon {
        view: ViewId,
        icon: Option<(u32, u32, Vec<u8>)>,
    },
    /// Nový snímek stránky ve sdílené paměti `shm` (šířka × výška × 4 bajty).
    Frame {
        view: ViewId,
        width: u32,
        height: u32,
        shm: PathBuf,
    },
    /// Web otevřel stránku v novém okně – patří do nového tabu.
    NewView { view: ViewId },
    /// Stránka chce ukázat menu, seznam nebo dialog.
    Control { view: ViewId, control: PageControl },
    /// Servo prvek zavřelo samo.
    HideControl { view: ViewId },
    /// Stránka se sama zavřela (`window.close()`).
    Closed { view: ViewId },
    /// Uživatel ve stránce klikl na odkaz ke stažení (stáhne ho hlavní okno).
    DownloadRequest { view: ViewId, url: String },
    /// Přibližná paměť stránek podle adresy (bajty).
    Memory { per_url: Vec<(String, u64)> },
    /// Proces skončil nebo spadl (posílá si hlavní okno samo, když se socket zavře).
    Exited,
}

/// Pošle zprávu jako jeden řádek JSON.
pub fn send<T: Serialize>(stream: &mut UnixStream, message: &T) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    stream.flush()
}

/// Čte zprávy ze socketu, dokud se nezavře. Volat ve vlastním vlákně.
pub fn read_loop<T: for<'de> Deserialize<'de>>(stream: UnixStream, mut on_message: impl FnMut(T)) {
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let Ok(line) = line else { break };
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<T>(&line) {
            Ok(message) => on_message(message),
            Err(error) => eprintln!("Telson: neplatná zpráva mezi procesy: {error}"),
        }
    }
}

/// Složka pro sockety a sdílenou paměť (`$XDG_RUNTIME_DIR`, jinak dočasná složka).
pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(std::env::temp_dir)
}

fn one() -> usize {
    1
}
