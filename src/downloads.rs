//! Stahování souborů – společný seznam pro obě jádra.
//!
//! Jádra hlásí průběh událostmi (`push_event`) a Telson z nich drží seznam stahování,
//! který ukazuje tlačítko v nástrojové liště a panel v boční liště. Seznam se ukládá do
//! `~/.local/share/telson/stahovani.json` (bez dočasných profilů).
//!
//! Blink (CEF) stahuje sám. Servo 0.8 stahování nepodporuje – za něj stahuje Telson
//! (`start_http`, vlastní vlákno). Bez cookies Serva: soubory za přihlášením tak nejdou.
//! Až Servo stahování dostane, nahradíme to jeho podporou.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::Engine;
use crate::i18n::t;
use crate::profiles::Profiles;

/// Stav jednoho stahování.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadState {
    Running,
    Paused,
    Done,
    Canceled,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Download {
    pub id: u64,
    /// ID stahování v CEF (jen za běhu, k pozastavení / zrušení).
    #[serde(skip)]
    pub cef_id: Option<u32>,
    pub url: String,
    pub file_name: String,
    pub path: PathBuf,
    pub profile: u64,
    pub engine: Engine,
    pub received: u64,
    pub total: Option<u64>,
    /// Rychlost (bajty za sekundu).
    #[serde(skip)]
    pub speed: u64,
    pub state: DownloadState,
    /// Kdy stahování začalo (sekundy od 1970).
    pub started: u64,
}

impl Download {
    /// Průběh 0–1 (když je známá velikost).
    pub fn progress(&self) -> Option<f32> {
        match self.state {
            DownloadState::Done => Some(1.0),
            _ => self
                .total
                .filter(|t| *t > 0)
                .map(|t| (self.received as f32 / t as f32).clamp(0.0, 1.0)),
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self.state, DownloadState::Running | DownloadState::Paused)
    }
}

/// Zpráva od jádra o stahování.
pub struct DownloadEvent {
    pub cef_id: u32,
    pub url: String,
    pub path: PathBuf,
    pub file_name: String,
    pub profile: u64,
    pub engine: Engine,
    pub received: u64,
    pub total: Option<u64>,
    pub speed: u64,
    pub state: DownloadState,
}

thread_local! {
    /// Události od jader (obsluha CEF běží v hlavním vlákně).
    static EVENTS: RefCell<Vec<DownloadEvent>> = const { RefCell::new(Vec::new()) };
    /// Složka, do které se stahuje (nastavení).
    static DIRECTORY: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

pub fn push_event(event: DownloadEvent) {
    EVENTS.with(|events| events.borrow_mut().push(event));
}

fn take_events() -> Vec<DownloadEvent> {
    let mut events = EVENTS.with(|events| std::mem::take(&mut *events.borrow_mut()));
    if let Ok(mut shared) = SHARED_EVENTS.lock() {
        events.append(&mut shared);
    }
    events
}

// ---- Stahování za Servo (Telson stahuje sám) -------------------------------------------------

/// Události ze stahovacích vláken.
static SHARED_EVENTS: Mutex<Vec<DownloadEvent>> = Mutex::new(Vec::new());
/// Ovládání běžících stahování (pozastavit / zrušit) podle ID.
static CONTROLS: OnceLock<Mutex<HashMap<u32, Arc<HttpControl>>>> = OnceLock::new();
static NEXT_HTTP_ID: AtomicU32 = AtomicU32::new(1);
/// Probudí hlavní smyčku (překreslí průběh).
static WAKER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

#[derive(Default)]
struct HttpControl {
    paused: AtomicBool,
    canceled: AtomicBool,
}

fn controls() -> &'static Mutex<HashMap<u32, Arc<HttpControl>>> {
    CONTROLS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Nastaví, jak probudit hlavní smyčku (volá se jednou při spuštění).
pub fn set_waker(waker: impl Fn() + Send + Sync + 'static) {
    let _ = WAKER.set(Box::new(waker));
}

fn push_shared(event: DownloadEvent) {
    if let Ok(mut events) = SHARED_EVENTS.lock() {
        events.push(event);
    }
    if let Some(wake) = WAKER.get() {
        wake();
    }
}

/// Pozastavení / pokračování / zrušení stahování, které dělá Telson.
pub fn control_http(id: u32, pause: Option<bool>, cancel: bool) {
    if let Some(control) = controls().lock().ok().and_then(|c| c.get(&id).cloned()) {
        if let Some(pause) = pause {
            control.paused.store(pause, Ordering::Relaxed);
        }
        if cancel {
            control.canceled.store(true, Ordering::Relaxed);
        }
    }
}

const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0 Telson";

/// Procentové kódování v adrese (%C3%A1 → á).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            if let Ok(value) = u8::from_str_radix(&text[i + 1..i + 3], 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Název souboru z hlavičky `Content-Disposition`.
fn disposition_name(header: &str) -> Option<String> {
    for part in header.split(';').map(str::trim) {
        if let Some(value) = part.strip_prefix("filename*=") {
            let value = value.trim_matches('"');
            let encoded = value.split("''").nth(1).unwrap_or(value);
            let name = percent_decode(encoded);
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    for part in header.split(';').map(str::trim) {
        if let Some(value) = part.strip_prefix("filename=") {
            let name = value.trim_matches('"').to_string();
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

/// Název souboru z adresy (poslední část cesty).
pub fn name_from_url(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.path_segments().and_then(|mut s| s.next_back().map(str::to_string)))
        .map(|name| percent_decode(&name))
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "stazeny-soubor".to_string())
}

/// Stáhne soubor za Servo. `referer` = stránka, ze které odkaz je.
/// Cíle z „Uložit jako“ pro stahování v Blinku: adresa → cesta (vyzvedne
/// `on_before_download`, místo složky pro stahování).
static SAVE_TARGETS: Mutex<Vec<(String, PathBuf)>> = Mutex::new(Vec::new());

pub fn set_save_target(url: &str, path: PathBuf) {
    if let Ok(mut targets) = SAVE_TARGETS.lock() {
        targets.retain(|(u, _)| u != url);
        targets.push((url.to_string(), path));
    }
}

pub fn take_save_target(url: &str) -> Option<PathBuf> {
    let mut targets = SAVE_TARGETS.lock().ok()?;
    let index = targets.iter().position(|(u, _)| u == url)?;
    Some(targets.remove(index).1)
}

pub fn start_http(url: String, referer: Option<String>, profile: u64) {
    start_http_to(url, referer, profile, None);
}

/// Stáhne soubor; `target` = přesná cesta z „Uložit jako“ (jinak složka pro stahování).
pub fn start_http_to(url: String, referer: Option<String>, profile: u64, target: Option<PathBuf>) {
    start_http_inner(url, referer, profile, target, 0);
}

/// Zkusit znovu (Telson stahuje sám). `target` = původní soubor; `resume_from` > 0 =
/// navázat od tohoto bajtu (hlavička `Range`). Když server navázání neumí, stáhne se celé znovu.
pub fn retry_http(url: String, profile: u64, target: Option<PathBuf>, resume_from: u64) {
    start_http_inner(url, None, profile, target, resume_from);
}

/// Celková velikost z `Content-Range: bytes 100-999/1000`.
fn content_range_total(header: &str) -> Option<u64> {
    header.rsplit('/').next()?.trim().parse().ok()
}

fn start_http_inner(url: String, referer: Option<String>, profile: u64, target: Option<PathBuf>, resume_from: u64) {
    let id = NEXT_HTTP_ID.fetch_add(1, Ordering::Relaxed);
    let control = Arc::new(HttpControl::default());
    if let Ok(mut controls) = controls().lock() {
        controls.insert(id, control.clone());
    }
    let directory = directory();
    let event_url = url.clone();
    let event = move |state: DownloadState, path: &Path, name: &str, received: u64, total: Option<u64>, speed: u64| {
        DownloadEvent {
            cef_id: id,
            url: event_url.clone(),
            path: path.to_path_buf(),
            file_name: name.to_string(),
            profile,
            engine: Engine::Servo,
            received,
            total,
            speed,
            state,
        }
    };
    push_shared(event(DownloadState::Running, Path::new(""), &name_from_url(&url), 0, None, 0));
    let thread_url = url.clone();
    std::thread::spawn(move || {
        let url = thread_url;
        let finish = |state: DownloadState, path: &Path, name: &str, received: u64, total: Option<u64>| {
            push_shared(event(state, path, name, received, total, 0));
            if let Ok(mut controls) = controls().lock() {
                controls.remove(&id);
            }
        };
        let agent: ureq::Agent =
            ureq::Agent::config_builder().user_agent(USER_AGENT).http_status_as_error(false).build().into();
        // Navázat jde jen do známého souboru, který na disku pořád je.
        let resume_from = match &target {
            Some(path) if resume_from > 0 => {
                std::fs::metadata(path).map(|m| m.len()).unwrap_or(0).min(resume_from)
            },
            _ => 0,
        };
        let send = |range: Option<u64>| {
            let mut request = agent.get(&url);
            if let Some(referer) = &referer {
                request = request.header("Referer", referer);
            }
            if let Some(from) = range {
                request = request.header("Range", format!("bytes={from}-"));
            }
            request.call()
        };
        let mut response = match send((resume_from > 0).then_some(resume_from)) {
            // 416 = požadovaný rozsah nejde (soubor se na serveru změnil) → celé znovu.
            Ok(response) if resume_from > 0 && response.status().as_u16() == 416 => match send(None) {
                Ok(response) => response,
                Err(error) => {
                    eprintln!("Telson: stažení {url} se nepovedlo: {error}");
                    finish(DownloadState::Failed, Path::new(""), &name_from_url(&url), 0, None);
                    return;
                },
            },
            Ok(response) => response,
            Err(error) => {
                eprintln!("Telson: stažení {url} se nepovedlo: {error}");
                finish(DownloadState::Failed, Path::new(""), &name_from_url(&url), 0, None);
                return;
            },
        };
        let status = response.status().as_u16();
        if status >= 400 {
            eprintln!("Telson: stažení {url} se nepovedlo: HTTP {status}");
            let path = target.clone().unwrap_or_default();
            finish(DownloadState::Failed, &path, &name_from_url(&url), 0, None);
            return;
        }
        // 206 = server pošle jen zbytek souboru.
        let partial = resume_from > 0 && status == 206;
        let start = if partial { resume_from } else { 0 };
        let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
        let name = header("content-disposition")
            .and_then(|h| disposition_name(&h))
            .unwrap_or_else(|| name_from_url(&url));
        let length = header("content-length").and_then(|v| v.trim().parse::<u64>().ok());
        let total = if partial {
            header("content-range").and_then(|h| content_range_total(&h)).or(length.map(|l| l + start))
        } else {
            length
        };
        let path = match &target {
            Some(target) => {
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                target.clone()
            },
            None => {
                let _ = std::fs::create_dir_all(&directory);
                unique_path(&directory, &name)
            },
        };
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name);
        let opened = if partial {
            std::fs::OpenOptions::new().append(true).open(&path)
        } else {
            std::fs::File::create(&path)
        };
        let mut file = match opened {
            Ok(file) => file,
            Err(error) => {
                eprintln!("Telson: soubor {} nejde vytvořit: {error}", path.display());
                finish(DownloadState::Failed, &path, &name, 0, total);
                return;
            },
        };
        let mut reader = response.body_mut().as_reader();
        let mut buffer = vec![0u8; 64 * 1024];
        let mut received: u64 = start;
        let mut last_report = Instant::now();
        let mut last_received: u64 = start;
        let mut speed: u64 = 0;
        push_shared(event(DownloadState::Running, &path, &name, received, total, 0));
        loop {
            if control.canceled.load(Ordering::Relaxed) {
                drop(file);
                let _ = std::fs::remove_file(&path);
                finish(DownloadState::Canceled, &path, &name, received, total);
                return;
            }
            if control.paused.load(Ordering::Relaxed) {
                push_shared(event(DownloadState::Paused, &path, &name, received, total, 0));
                while control.paused.load(Ordering::Relaxed) && !control.canceled.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(200));
                }
                last_report = Instant::now();
                last_received = received;
                continue;
            }
            let n = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(error) => {
                    eprintln!("Telson: stahování {url} se přerušilo: {error}");
                    finish(DownloadState::Failed, &path, &name, received, total);
                    return;
                },
            };
            if let Err(error) = file.write_all(&buffer[..n]) {
                eprintln!("Telson: zápis do {} selhal: {error}", path.display());
                finish(DownloadState::Failed, &path, &name, received, total);
                return;
            }
            received += n as u64;
            // Průběh hlásíme asi 4× za sekundu.
            let elapsed = last_report.elapsed();
            if elapsed >= Duration::from_millis(250) {
                speed = ((received - last_received) as f64 / elapsed.as_secs_f64()) as u64;
                last_report = Instant::now();
                last_received = received;
                push_shared(event(DownloadState::Running, &path, &name, received, total, speed));
            }
        }
        let _ = file.flush();
        let _ = speed;
        finish(DownloadState::Done, &path, &name, received, total.or(Some(received)));
    });
}

/// Nastaví složku pro stahování (z nastavení).
pub fn set_directory(directory: PathBuf) {
    DIRECTORY.with(|d| *d.borrow_mut() = Some(directory));
}

/// Složka pro stahování: z nastavení, jinak systémová (XDG_DOWNLOAD_DIR), jinak ~/Stažené.
pub fn directory() -> PathBuf {
    DIRECTORY.with(|d| d.borrow().clone()).unwrap_or_else(default_directory)
}

/// Systémová složka pro stahování (Windows: `%USERPROFILE%\Downloads`).
#[cfg(windows)]
pub fn default_directory() -> PathBuf {
    crate::filepicker::home().join("Downloads")
}

/// Systémová složka pro stahování (`~/.config/user-dirs.dirs`).
#[cfg(not(windows))]
pub fn default_directory() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    if let Ok(text) = std::fs::read_to_string(config.join("user-dirs.dirs")) {
        for line in text.lines() {
            if let Some(value) = line.trim().strip_prefix("XDG_DOWNLOAD_DIR=") {
                let value = value.trim().trim_matches('"').replace("$HOME", &home.to_string_lossy());
                if !value.is_empty() {
                    return PathBuf::from(value);
                }
            }
        }
    }
    for name in ["Stažené", "Downloads"] {
        let dir = home.join(name);
        if dir.is_dir() {
            return dir;
        }
    }
    home.join("Downloads")
}

/// Cesta pro nový soubor: když už soubor existuje, přidá „ (1)“, „ (2)“…
pub fn unique_path(directory: &Path, file_name: &str) -> PathBuf {
    let clean: String = file_name
        .chars()
        .map(|c| if c == '/' || c == '\0' { '_' } else { c })
        .collect();
    let clean = if clean.trim().is_empty() { "stazeny-soubor".to_string() } else { clean };
    let candidate = directory.join(&clean);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = match clean.rfind('.') {
        Some(dot) if dot > 0 => (&clean[..dot], &clean[dot..]),
        _ => (clean.as_str(), ""),
    };
    (1..1000)
        .map(|n| directory.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap_or(candidate)
}

/// Lidsky čitelná velikost.
pub fn format_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} GB", b / 1024.0 / 1024.0 / 1024.0)
    } else if b >= 1024.0 * 1024.0 {
        format!("{:.1} MB", b / 1024.0 / 1024.0)
    } else if b >= 1024.0 {
        format!("{:.0} kB", b / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Otevře soubor nebo složku v systému (xdg-open, na Windows Průzkumník).
pub fn open_path(path: &Path) {
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        #[cfg(windows)]
        let program = "explorer";
        #[cfg(not(windows))]
        let program = "xdg-open";
        let _ = std::process::Command::new(program)
            .arg(path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    });
}

fn store_path() -> PathBuf {
    crate::profiles::data_dir().join("stahovani.json")
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Seznam stahování.
#[derive(Default, Serialize, Deserialize)]
pub struct Downloads {
    #[serde(default)]
    pub items: Vec<Download>,
    #[serde(default)]
    next_id: u64,
    /// Oznámení na obrazovce (nejnovější na konci).
    #[serde(skip)]
    notices: Vec<Notice>,
    /// Nová oznámení pro systémové oznámení plochy (main je vybere a pošle).
    #[serde(skip)]
    system_queue: Vec<(NoticeKind, String)>,
    /// Které události oznamovat (nastavení, main je nastaví před `apply_events`).
    #[serde(skip)]
    pub notify_start: bool,
    #[serde(skip)]
    pub notify_done: bool,
    /// Je dokončené stahování, které uživatel ještě neviděl v panelu (fajfka na ikoně).
    #[serde(skip)]
    pub unseen_done: bool,
}

/// Druh oznámení o stahování.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    Started,
    Done,
    Failed,
    Canceled,
}

impl NoticeKind {
    pub fn title(self) -> &'static str {
        match self {
            NoticeKind::Started => t("Stahování začalo"),
            NoticeKind::Done => t("Staženo"),
            NoticeKind::Failed => t("Stahování se nepovedlo"),
            NoticeKind::Canceled => t("Stahování zrušeno"),
        }
    }

    /// Jak dlouho zůstane na obrazovce (pod myší déle).
    fn duration(self) -> Duration {
        match self {
            NoticeKind::Started => Duration::from_secs(4),
            _ => Duration::from_secs(8),
        }
    }
}

struct Notice {
    /// ID stahování (`Download::id`).
    download: u64,
    kind: NoticeKind,
    since: Instant,
}

impl Downloads {
    pub fn load() -> Self {
        let mut downloads: Downloads = std::fs::read(store_path())
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        // Co běželo při ukončení Telsonu, se už nedokončí.
        for item in &mut downloads.items {
            if item.is_active() {
                item.state = DownloadState::Failed;
            }
        }
        downloads.next_id = downloads.items.iter().map(|d| d.id + 1).max().unwrap_or(1);
        downloads
    }

    pub fn save(&self, profiles: &Profiles) {
        let keep = Downloads {
            items: self
                .items
                .iter()
                .filter(|d| profiles.get(d.profile).is_some_and(|p| !p.temporary))
                .cloned()
                .collect(),
            next_id: self.next_id,
            ..Default::default()
        };
        if let Ok(data) = serde_json::to_vec_pretty(&keep) {
            let _ = std::fs::write(store_path(), data);
        }
    }

    /// Zpracuje události od jader. Vrací `(něco se změnilo, změnil se stav – uložit)`.
    pub fn apply_events(&mut self) -> (bool, bool) {
        let events = take_events();
        if events.is_empty() {
            return (false, false);
        }
        let mut state_changed = false;
        for event in events {
            let index = self
                .items
                .iter()
                .position(|d| d.cef_id == Some(event.cef_id) && d.engine == event.engine && d.is_active());
            let index = match index {
                Some(index) => index,
                None => {
                    let id = self.next_id;
                    self.next_id += 1;
                    self.items.insert(
                        0,
                        Download {
                            id,
                            cef_id: Some(event.cef_id),
                            url: event.url.clone(),
                            file_name: event.file_name.clone(),
                            path: event.path.clone(),
                            profile: event.profile,
                            engine: event.engine,
                            received: 0,
                            total: None,
                            speed: 0,
                            state: DownloadState::Running,
                            started: now(),
                        },
                    );
                    state_changed = true;
                    if self.notify_start {
                        self.notify(id, NoticeKind::Started, &event.file_name);
                    }
                    0
                },
            };
            let item = &mut self.items[index];
            if !event.path.as_os_str().is_empty() {
                item.path = event.path;
            }
            if !event.file_name.is_empty() {
                item.file_name = event.file_name;
            }
            item.received = event.received;
            item.total = event.total.or(item.total);
            item.speed = event.speed;
            if item.state != event.state {
                item.state = event.state;
                state_changed = true;
                let kind = match item.state {
                    DownloadState::Done => Some(NoticeKind::Done),
                    DownloadState::Failed => Some(NoticeKind::Failed),
                    DownloadState::Canceled => Some(NoticeKind::Canceled),
                    _ => None,
                };
                let (id, name) = (item.id, item.file_name.clone());
                if kind == Some(NoticeKind::Done) {
                    self.unseen_done = true;
                }
                if let Some(kind) = kind.filter(|_| self.notify_done) {
                    self.notify(id, kind, &name);
                }
            }
        }
        (true, state_changed)
    }

    /// Nové oznámení; staré oznámení stejného stahování nahradí.
    fn notify(&mut self, download: u64, kind: NoticeKind, file_name: &str) {
        self.notices.retain(|n| n.download != download);
        self.notices.push(Notice { download, kind, since: Instant::now() });
        self.system_queue.push((kind, file_name.to_string()));
    }

    /// Zahodí oznámení na obrazovce (oznamuje se jinak nebo vůbec).
    pub fn clear_notices(&mut self) {
        self.notices.clear();
    }

    /// Nová oznámení od minula (pro systémové oznámení plochy).
    pub fn take_system_notices(&mut self) -> Vec<(NoticeKind, String)> {
        std::mem::take(&mut self.system_queue)
    }

    /// Počet běžících stahování a jejich společný průběh (0–1).
    pub fn active_summary(&self) -> (usize, Option<f32>) {
        let active: Vec<&Download> = self.items.iter().filter(|d| d.is_active()).collect();
        let (received, total) = active.iter().fold((0u64, 0u64), |(r, t), d| {
            (r + d.received, t + d.total.unwrap_or(0))
        });
        let progress = (total > 0).then(|| (received as f32 / total as f32).clamp(0.0, 1.0));
        (active.len(), progress)
    }

    pub fn remove(&mut self, id: u64) {
        self.items.retain(|d| d.id != id || d.is_active());
    }

    /// Smaže ze seznamu dokončená, zrušená a nepovedená stahování (soubory zůstanou).
    pub fn clear_finished(&mut self) {
        self.items.retain(|d| d.is_active());
    }
}

/// Systémové oznámení Windows (toast) přes Windows PowerShell a WinRT – bez další
/// knihovny. Oznámení se zatím ukáže pod jménem PowerShellu (Telson nemá vlastní
/// AppUserModelID). Běží ve vlákně, chyby se tiše přeskočí.
#[cfg(windows)]
pub fn system_notify(kind: NoticeKind, file_name: &str) {
    use std::os::windows::process::CommandExt;
    // Text do XML (escapovat) a do PowerShellu v apostrofech (zdvojit apostrofy).
    let xml = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "''")
    };
    let script = format!(
        "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; \
         [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] > $null; \
         $x = New-Object Windows.Data.Xml.Dom.XmlDocument; \
         $x.LoadXml('<toast><visual><binding template=''ToastGeneric''><text>{}</text><text>{}</text></binding></visual></toast>'); \
         $app = '{{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}}\\WindowsPowerShell\\v1.0\\powershell.exe'; \
         [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($app).Show([Windows.UI.Notifications.ToastNotification]::new($x))",
        xml(kind.title()),
        xml(file_name),
    );
    // -EncodedCommand = Base64 z UTF-16LE – žádné potíže s uvozovkami a diakritikou.
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64(&bytes);
    std::thread::spawn(move || {
        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-EncodedCommand"])
            .arg(encoded)
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    });
}

/// Base64 (pro `powershell -EncodedCommand`).
#[cfg(windows)]
fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (chunk.get(1).copied().unwrap_or(0) as u32) << 8
            | chunk.get(2).copied().unwrap_or(0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Systémové oznámení plochy (freedesktop – KDE, GNOME…). Přes `notify-send`,
/// když chybí, přes `gdbus`. Běží ve vlákně, chyby se tiše přeskočí.
#[cfg(not(windows))]
pub fn system_notify(kind: NoticeKind, file_name: &str) {
    let title = kind.title().to_string();
    let body = file_name.to_string();
    std::thread::spawn(move || {
        let quiet = |command: &mut std::process::Command| {
            command
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        };
        let sent = quiet(
            std::process::Command::new("notify-send")
                .args(["-a", "Telson", "-i", crate::desktop::APP_ID, "-e"])
                .arg(&title)
                .arg(&body),
        );
        if !sent {
            // Řetězce pro GVariant: uvozovky a zpětná lomítka escapovat.
            let quote = |text: &str| format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"));
            let (app, title, body) = (quote(crate::desktop::APP_ID), quote(&title), quote(&body));
            let _ = quiet(std::process::Command::new("gdbus").args([
                "call",
                "--session",
                "--dest",
                "org.freedesktop.Notifications",
                "--object-path",
                "/org/freedesktop/Notifications",
                "--method",
                "org.freedesktop.Notifications.Notify",
                "'Telson'",
                "0",
                app.as_str(),
                title.as_str(),
                body.as_str(),
                "[]",
                "{}",
                "5000",
            ]));
        }
    });
}

/// Kde kreslit oznámení na obrazovce.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NoticePlace {
    /// Pod tlačítkem stahování (jeho obdélník).
    Below(egui::Rect),
    /// Vpravo dole v okně.
    Corner,
}

/// Popisek tlačítka „Zkusit znovu“ (Servo naváže, Blink začne znovu).
fn retry_hint(item: &Download) -> String {
    let partial = item.state == DownloadState::Failed
        && item.engine == Engine::Servo
        && std::fs::metadata(&item.path).is_ok_and(|m| m.len() > 0);
    if partial {
        t("Zkusit znovu – naváže tam, kde stahování skončilo (když to server umí)").to_string()
    } else {
        t("Zkusit znovu").to_string()
    }
}

/// Oznámení o stahování na obrazovce. Vrátí, jestli se má ukázat panel stahování,
/// a případnou akci (Zkusit znovu).
pub fn notices_ui(ctx: &egui::Context, downloads: &mut Downloads, place: NoticePlace) -> (bool, Option<DownloadAction>) {
    // Vypršelá oznámení pryč (kromě toho pod myší).
    let hovered_id = ctx.data(|d| d.get_temp::<u64>(egui::Id::new("telson_notice_hover")));
    let now = Instant::now();
    // Pod myší se odpočet zastaví (začne znovu po odjetí myši).
    if let Some(id) = hovered_id {
        for notice in downloads.notices.iter_mut().filter(|n| n.download == id) {
            notice.since = now;
        }
    }
    downloads
        .notices
        .retain(|n| now.duration_since(n.since) < n.kind.duration());
    if downloads.notices.is_empty() {
        return (false, None);
    }
    // Překreslit, až první oznámení vyprší (a průběžně kvůli pruhu průběhu).
    if let Some(left) = downloads
        .notices
        .iter()
        .map(|n| n.kind.duration().saturating_sub(now.duration_since(n.since)))
        .min()
    {
        ctx.request_repaint_after(left.min(Duration::from_millis(500)));
    }

    let screen = ctx.content_rect();
    let (pos, pivot) = match place {
        NoticePlace::Below(rect) => {
            (egui::pos2(rect.right().min(screen.right() - 8.0), rect.bottom() + 6.0), egui::Align2::RIGHT_TOP)
        },
        NoticePlace::Corner => (screen.right_bottom() - egui::vec2(12.0, 40.0), egui::Align2::RIGHT_BOTTOM),
    };
    let mut show_panel = false;
    let mut action: Option<DownloadAction> = None;
    let mut close: Option<u64> = None;
    let mut seen = false;
    let mut hover: Option<u64> = None;
    egui::Area::new(egui::Id::new("telson_download_notices"))
        .order(egui::Order::Foreground)
        .pivot(pivot)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            // Nejvýš tři nejnovější, nejnovější nahoře.
            let notices: Vec<(u64, NoticeKind)> =
                downloads.notices.iter().rev().take(3).map(|n| (n.download, n.kind)).collect();
            for (id, kind) in notices {
                let Some(item) = downloads.items.iter().find(|d| d.id == id) else { continue };
                let response = egui::Frame::popup(ui.style())
                    .show(ui, |ui| {
                        ui.set_width(300.0);
                        ui.horizontal(|ui| {
                            ui.strong(kind.title());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let x = crate::chrome::small_icon_button_sized(
                                    ui,
                                    crate::chrome::SmallIcon::Close,
                                    egui::vec2(20.0, 18.0),
                                    false,
                                    true,
                                );
                                if x.on_hover_text(t("Zavřít")).clicked() {
                                    close = Some(id);
                                }
                            });
                        });
                        ui.add(egui::Label::new(&item.file_name).truncate());
                        match kind {
                            NoticeKind::Started => {
                                let size = match item.total {
                                    Some(total) => {
                                        format!("{} z {}", format_size(item.received), format_size(total))
                                    },
                                    None => format_size(item.received),
                                };
                                let bar = match item.progress() {
                                    Some(p) => egui::ProgressBar::new(p),
                                    None => egui::ProgressBar::new(0.0).animate(true),
                                };
                                ui.add(bar.desired_height(6.0));
                                ui.weak(size);
                            },
                            NoticeKind::Done => {
                                ui.horizontal(|ui| {
                                    if ui.button(t("Otevřít")).clicked() {
                                        open_path(&item.path);
                                        close = Some(id);
                                        seen = true;
                                    }
                                    if ui.button(t("Otevřít složku")).clicked() {
                                        if let Some(dir) = item.path.parent() {
                                            open_path(dir);
                                        }
                                        close = Some(id);
                                        seen = true;
                                    }
                                    if ui.button(t("Stahování")).clicked() {
                                        show_panel = true;
                                        close = Some(id);
                                    }
                                });
                            },
                            NoticeKind::Failed | NoticeKind::Canceled => {
                                ui.horizontal(|ui| {
                                    if ui.button(t("Zkusit znovu")).on_hover_text(retry_hint(item)).clicked() {
                                        action = Some(DownloadAction::Retry(id));
                                        close = Some(id);
                                    }
                                    if ui.button(t("Zobrazit stahování")).clicked() {
                                        show_panel = true;
                                        close = Some(id);
                                    }
                                });
                            },
                        }
                    })
                    .response;
                if response.contains_pointer() {
                    hover = Some(id);
                }
                ui.add_space(4.0);
            }
        });
    ctx.data_mut(|d| match hover {
        Some(id) => {
            d.insert_temp(egui::Id::new("telson_notice_hover"), id);
        },
        None => d.remove::<u64>(egui::Id::new("telson_notice_hover")),
    });
    if let Some(id) = close {
        downloads.notices.retain(|n| n.download != id);
    }
    if seen {
        downloads.unseen_done = false;
    }
    (show_panel, action)
}

/// Co uživatel se stahováním udělal (provede se po vykreslení).
pub enum DownloadAction {
    Pause(u64),
    Resume(u64),
    Cancel(u64),
    /// Zkusit znovu nepovedené / zrušené stahování (Servo naváže, kde skončilo).
    Retry(u64),
    Remove(u64),
    ClearFinished,
}

/// Panel stahování v boční liště. Ukazuje stahování profilů pohledu.
pub fn panel(
    ui: &mut egui::Ui,
    downloads: &Downloads,
    profiles: &Profiles,
    view: crate::profiles::View,
) -> Option<DownloadAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        if ui
            .small_button(t("Otevřít složku"))
            .on_hover_text(directory().display().to_string())
            .clicked()
        {
            let _ = std::fs::create_dir_all(directory());
            open_path(&directory());
        }
        let any_finished = downloads.items.iter().any(|d| !d.is_active());
        if ui
            .add_enabled(any_finished, egui::Button::new(t("Vymazat seznam")).small())
            .on_hover_text(t("Smaže dokončená stahování ze seznamu (soubory zůstanou)"))
            .clicked()
        {
            action = Some(DownloadAction::ClearFinished);
        }
    });
    ui.add_space(4.0);
    let multi = profiles.all().iter().filter(|p| profiles.view_contains(view, p.id)).count() > 1;
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let mut any = false;
        for item in downloads.items.iter().filter(|d| profiles.view_contains(view, d.profile)) {
            any = true;
            ui.push_id(item.id, |ui| {
                egui::Frame::new()
                    .fill(ui.visuals().faint_bg_color)
                    .corner_radius(6)
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            if multi {
                                if let Some(p) = profiles.get(item.profile) {
                                    crate::profile_dot(ui, p.color32());
                                }
                            }
                            let name = ui.add(
                                egui::Label::new(egui::RichText::new(&item.file_name).strong())
                                    .truncate()
                                    .sense(egui::Sense::click()),
                            );
                            let name = name.on_hover_text(format!("{}\n{}", item.path.display(), item.url));
                            if name.double_clicked() && item.state == DownloadState::Done {
                                open_path(&item.path);
                            }
                        });
                        if item.is_active() {
                            let bar = match item.progress() {
                                Some(p) => egui::ProgressBar::new(p),
                                None => egui::ProgressBar::new(0.0).animate(item.state == DownloadState::Running),
                            };
                            ui.add(bar.desired_height(6.0));
                        }
                        let info = match item.state {
                            DownloadState::Running | DownloadState::Paused => {
                                let size = match item.total {
                                    Some(total) => tr!("{done} z {total}", done = format_size(item.received), total = format_size(total)),
                                    None => format_size(item.received),
                                };
                                if item.state == DownloadState::Paused {
                                    format!("{size} · {}", t("pozastaveno"))
                                } else if item.speed > 0 {
                                    format!("{size} · {}/s", format_size(item.speed))
                                } else {
                                    size
                                }
                            },
                            DownloadState::Done => tr!("Hotovo · {size}", size = format_size(item.total.unwrap_or(item.received))),
                            DownloadState::Canceled => t("Zrušeno").to_string(),
                            DownloadState::Failed => t("Nepovedlo se").to_string(),
                        };
                        ui.horizontal(|ui| {
                            ui.weak(info);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                match item.state {
                                    DownloadState::Running => {
                                        if crate::chrome::small_icon_button_sized(ui, crate::chrome::SmallIcon::Close, egui::vec2(22.0, 18.0), false, true).on_hover_text(t("Zrušit")).clicked() {
                                            action = Some(DownloadAction::Cancel(item.id));
                                        }
                                        if crate::chrome::small_icon_button_sized(ui, crate::chrome::SmallIcon::Pause, egui::vec2(22.0, 18.0), false, true).on_hover_text(t("Pozastavit")).clicked() {
                                            action = Some(DownloadAction::Pause(item.id));
                                        }
                                    },
                                    DownloadState::Paused => {
                                        if crate::chrome::small_icon_button_sized(ui, crate::chrome::SmallIcon::Close, egui::vec2(22.0, 18.0), false, true).on_hover_text(t("Zrušit")).clicked() {
                                            action = Some(DownloadAction::Cancel(item.id));
                                        }
                                        if crate::chrome::small_icon_button_sized(ui, crate::chrome::SmallIcon::Play, egui::vec2(22.0, 18.0), false, true).on_hover_text(t("Pokračovat")).clicked() {
                                            action = Some(DownloadAction::Resume(item.id));
                                        }
                                    },
                                    _ => {
                                        if crate::chrome::small_icon_button_sized(ui, crate::chrome::SmallIcon::Close, egui::vec2(22.0, 18.0), false, true)
                                            .on_hover_text(t("Odebrat ze seznamu"))
                                            .clicked()
                                        {
                                            action = Some(DownloadAction::Remove(item.id));
                                        }
                                        if matches!(item.state, DownloadState::Failed | DownloadState::Canceled)
                                            && crate::chrome::small_icon_button_sized(
                                                ui,
                                                crate::chrome::SmallIcon::Retry,
                                                egui::vec2(22.0, 18.0),
                                                false,
                                                true,
                                            )
                                            .on_hover_text(retry_hint(item))
                                            .clicked()
                                        {
                                            action = Some(DownloadAction::Retry(item.id));
                                        }
                                        if item.state == DownloadState::Done {
                                            if ui.small_button(t("Složka")).on_hover_text(t("Ukázat ve složce")).clicked() {
                                                if let Some(dir) = item.path.parent() {
                                                    open_path(dir);
                                                }
                                            }
                                            if ui.small_button(t("Otevřít")).clicked() {
                                                open_path(&item.path);
                                            }
                                        }
                                    },
                                }
                            });
                        });
                    });
            });
            ui.add_space(4.0);
        }
        if !any {
            ui.weak(t("Zatím nic nestahuješ."));
        }
    });
    action
}
