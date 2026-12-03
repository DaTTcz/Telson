//! Protokol mezi hlavním oknem Telsonu a procesem se Servem pro jeden profil.
//!
//! * Zprávy jdou jako JSON, jedna zpráva na řádek. Na Linuxu přes unixový socket,
//!   na Windows přes TCP na `127.0.0.1` (náhodný port); proces se Servem pošle jako
//!   první řádek tajný token z příkazové řádky, cizí spojení hlavní okno odmítne.
//!   Rozdíly řeší `Stream`, `Listener` a `connect()` níže.
//! * Snímky stránky se nepřenáší socketem, ale přes sdílenou paměť: proces se Servem
//!   zapíše pixely (RGBA, řádky shora dolů) do souboru v `$XDG_RUNTIME_DIR` (tmpfs,
//!   tedy jen v RAM; na Windows v dočasné složce), namapovaného do paměti, a pošle
//!   zprávu `Frame` s jeho cestou.
//!   Hlavní okno snímek zkopíruje a potvrdí ho (`FrameAck`); do té doby proces
//!   další snímek nezapisuje.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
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
    /// Spustit skript ve stránce (vyplnění hesla – krok89).
    RunScript { view: ViewId, code: String },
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
    /// Zpráva skriptu hesel (JSON) – krok89.
    PasswordMessage { view: ViewId, message: String },
    /// Přibližná paměť stránek podle adresy (bajty).
    Memory { per_url: Vec<(String, u64)> },
    /// Proces skončil nebo spadl (posílá si hlavní okno samo, když se socket zavře).
    Exited,
}

/// Spojení mezi hlavním oknem a procesem se Servem.
#[cfg(unix)]
pub type Stream = std::os::unix::net::UnixStream;
#[cfg(windows)]
pub type Stream = std::net::TcpStream;

/// Naslouchání hlavního okna, než se proces se Servem připojí.
pub struct Listener {
    #[cfg(unix)]
    inner: std::os::unix::net::UnixListener,
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(windows)]
    inner: std::net::TcpListener,
    #[cfg(windows)]
    token: String,
    /// Co dostane proces se Servem na příkazové řádce (cesta k socketu / adresa a token).
    address: OsString,
}

impl Listener {
    /// Začne naslouchat; `name` = jedinečný název (pro soubor socketu na Linuxu).
    #[cfg(unix)]
    pub fn bind(name: &str) -> std::io::Result<Self> {
        let path = runtime_dir().join(format!("{name}.sock"));
        let _ = std::fs::remove_file(&path);
        let inner = std::os::unix::net::UnixListener::bind(&path)?;
        inner.set_nonblocking(true)?;
        Ok(Self {
            inner,
            address: path.clone().into_os_string(),
            path,
        })
    }

    #[cfg(windows)]
    pub fn bind(_name: &str) -> std::io::Result<Self> {
        let inner = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        inner.set_nonblocking(true)?;
        let token = random_token();
        let address = format!("{}#{token}", inner.local_addr()?).into();
        Ok(Self { inner, token, address })
    }

    /// Parametr příkazové řádky pro proces se Servem.
    pub fn address(&self) -> &OsString {
        &self.address
    }

    /// Zkusí přijmout spojení (neblokuje – `WouldBlock`, když se ještě nikdo nepřipojil).
    /// Vrácené spojení je už blokující.
    pub fn accept(&self) -> std::io::Result<Stream> {
        let (stream, _) = self.inner.accept()?;
        stream.set_nonblocking(false)?;
        #[cfg(windows)]
        {
            // Proces se Servem musí jako první řádek poslat token.
            stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
            let mut line = String::new();
            // Čte se po bajtech, aby BufReader nespolkl první zprávy za tokenem.
            let mut byte = [0u8; 1];
            let mut reader = &stream;
            while line.len() < 200 {
                use std::io::Read;
                if reader.read(&mut byte)? == 0 || byte[0] == b'\n' {
                    break;
                }
                line.push(byte[0] as char);
            }
            stream.set_read_timeout(None)?;
            if line.trim() != self.token {
                // Cizí spojení: zahodit a čekat dál.
                return Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "neplatný token"));
            }
            stream.set_nodelay(true)?;
        }
        Ok(stream)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Připojí proces se Servem k hlavnímu oknu (`address` z příkazové řádky).
#[cfg(unix)]
pub fn connect(address: &std::ffi::OsStr) -> std::io::Result<Stream> {
    Stream::connect(address)
}

#[cfg(windows)]
pub fn connect(address: &std::ffi::OsStr) -> std::io::Result<Stream> {
    let address = address.to_string_lossy();
    let (addr, token) = address
        .split_once('#')
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "chybí token"))?;
    let mut stream = Stream::connect(addr)?;
    stream.set_nodelay(true)?;
    stream.write_all(format!("{token}\n").as_bytes())?;
    stream.flush()?;
    Ok(stream)
}

/// Náhodný token (128 bitů z náhodných klíčů hashování standardní knihovny + čas a PID).
#[cfg(windows)]
fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let part = |salt: u64| {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(salt);
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        hasher.write_u32(std::process::id());
        hasher.finish()
    };
    format!("{:016x}{:016x}", part(1), part(2))
}

/// Pošle zprávu jako jeden řádek JSON.
pub fn send<T: Serialize>(stream: &mut Stream, message: &T) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    stream.flush()
}

/// Čte zprávy ze socketu, dokud se nezavře. Volat ve vlastním vlákně.
pub fn read_loop<T: for<'de> Deserialize<'de>>(stream: Stream, mut on_message: impl FnMut(T)) {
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
