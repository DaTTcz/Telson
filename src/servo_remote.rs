//! Servo v jiných profilech než výchozím: každý profil má vlastní proces se Servem
//! (`servo_host.rs`), hlavní okno s ním mluví přes `servo_ipc.rs`.
//!
//! * `ServoHosts` – správce procesů (jeden na profil, spouští se při prvním tabu).
//! * `RemoteServoView` – jedna stránka v takovém procesu (obsah jednoho tabu).
//!   Navenek se chová jako `ServoView`, jen snímky dostává jako pixely a nahrává je
//!   do GL textury (podobně jako taby s CEF).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::File;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use euclid::Point2D;
use memmap2::Mmap;
use servo::{Cursor, DevicePixel, InputEvent};
use url::Url;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta};
use winit::event_loop::EventLoopProxy;
use winit::keyboard::ModifiersState;

use crate::UserEvent;
use crate::page_controls::{ControlEvent, ControlResponse};
use crate::profiles::Profile;
use crate::servo_ipc::{self, FromHost, HOST_FLAG, ToHost, ViewId};
use crate::servo_tab;

/// Jak dlouho čekáme, než se nový proces se Servem připojí.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Jak dlouho při ukončení čekáme, než proces uloží data a skončí.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Zpráva z čtecího vlákna: (profil, generace procesu, zpráva).
type Incoming = (u64, u64, FromHost);

/// Jeden běžící proces se Servem.
struct Host {
    generation: u64,
    stream: RefCell<servo_ipc::Stream>,
    child: RefCell<Child>,
    /// Namapovaná sdílená paměť se snímky (cesta, mapa).
    shm: RefCell<Option<(PathBuf, Mmap)>>,
    alive: Cell<bool>,
}

impl Host {
    fn send(&self, message: &ToHost) {
        if !self.alive.get() {
            return;
        }
        if let Err(error) = servo_ipc::send(&mut self.stream.borrow_mut(), message) {
            log::warn!("Telson: zprávu procesu se Servem nejde poslat: {error}");
        }
    }

    /// Zkopíruje snímek ze sdílené paměti.
    fn read_frame(&self, path: &PathBuf, len: usize) -> Option<Vec<u8>> {
        let mut shm = self.shm.borrow_mut();
        if shm.as_ref().is_none_or(|(current, _)| current != path) {
            // Starý soubor: proces se Servem ho už nepoužívá. Na Linuxu je smazaný,
            // na Windows ho proces smazat nemohl, dokud ho máme namapovaný my.
            if let Some((old, map)) = shm.take() {
                drop(map);
                let _ = std::fs::remove_file(old);
            }
            let file = File::open(path).ok()?;
            // SAFETY: do souboru zapisuje jen proces se Servem a to jen mezi naším
            // potvrzením (FrameAck) a další zprávou Frame – teď nezapisuje.
            let map = unsafe { Mmap::map(&file) }.ok()?;
            *shm = Some((path.clone(), map));
        }
        let (_, map) = shm.as_ref()?;
        map.get(..len).map(|pixels| pixels.to_vec())
    }

    fn shutdown(&self) {
        self.send(&ToHost::Shutdown);
        self.alive.set(false);
        let mut child = self.child.borrow_mut();
        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        // Poslední snímek po skončení procesu (na Windows ho proces smazat nemohl).
        let remove_shm = || {
            if let Some((path, map)) = self.shm.borrow_mut().take() {
                drop(map);
                let _ = std::fs::remove_file(path);
            }
        };
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return remove_shm(),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20))
                },
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return remove_shm();
                },
            }
        }
    }
}

/// Stav stránky, jak ho naposledy poslal proces se Servem.
struct RemoteState {
    url: Option<Url>,
    title: Option<String>,
    loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
    back_steps: usize,
    forward_steps: usize,
    cursor: Cursor,
    /// Text pro stavový řádek.
    status: Option<String>,
    audio_playing: bool,
    scroll: Option<crate::audio::ScrollInfo>,
    /// Výsledek hledání na stránce.
    find: Option<(usize, usize)>,
    /// Odkazy ke stažení ze stránky.
    download_requests: Vec<String>,
    /// Zprávy skriptu hesel (krok89).
    password_messages: Vec<String>,
    /// Nový snímek čekající na nahrání do GPU (šířka, výška, RGBA).
    frame: Option<(u32, u32, Vec<u8>)>,
    /// Nová ikona čekající na nahrání do egui.
    favicon: Option<Option<(u32, u32, Vec<u8>)>>,
    /// Menu, seznamy a dialogy pro tab.
    control_events: Vec<ControlEvent>,
    /// Proces se Servem skončil.
    crashed: bool,
}

impl Default for RemoteState {
    fn default() -> Self {
        Self {
            url: None,
            title: None,
            loading: true,
            can_go_back: false,
            can_go_forward: false,
            back_steps: 0,
            forward_steps: 0,
            cursor: Cursor::Default,
            status: None,
            audio_playing: false,
            scroll: None,
            find: None,
            download_requests: Vec::new(),
            password_messages: Vec::new(),
            frame: None,
            favicon: None,
            control_events: Vec::new(),
            crashed: false,
        }
    }
}

/// Správce procesů se Servem pro jednotlivé profily.
pub struct ServoHosts {
    proxy: EventLoopProxy<UserEvent>,
    hosts: HashMap<u64, Rc<Host>>,
    sender: Sender<Incoming>,
    receiver: Receiver<Incoming>,
    views: HashMap<(u64, ViewId), Weak<RefCell<RemoteState>>>,
    new_views: Vec<(u64, RemoteServoView)>,
    closed: Vec<(u64, ViewId)>,
    next_view: ViewId,
    next_generation: u64,
    /// Experimentální funkce (baňka) podle profilu – nastavení platí pro celý proces
    /// profilu, Telson ho přepíná podle tabu, který se načítá / je aktivní.
    experimental: HashMap<u64, bool>,
    /// Přibližná paměť stránek podle profilu a adresy.
    memory: HashMap<u64, crate::servo_memory::PerUrl>,
}

impl ServoHosts {
    pub fn new(proxy: EventLoopProxy<UserEvent>) -> Self {
        let (sender, receiver) = channel();
        Self {
            proxy,
            hosts: HashMap::new(),
            sender,
            receiver,
            views: HashMap::new(),
            new_views: Vec::new(),
            closed: Vec::new(),
            next_view: 1,
            next_generation: 1,
            experimental: HashMap::new(),
            memory: HashMap::new(),
        }
    }

    /// PID procesů se Servem podle profilu (jen běžících).
    pub fn pids(&self) -> Vec<(u64, u32)> {
        self.hosts
            .iter()
            .filter(|(_, host)| host.alive.get())
            .map(|(profile, host)| (*profile, host.child.borrow().id()))
            .collect()
    }

    /// Proces pro profil – když ještě neběží, spustí ho.
    fn host_for(&mut self, profile: &Profile) -> Option<Rc<Host>> {
        if let Some(host) = self.hosts.get(&profile.id) {
            if host.alive.get() {
                return Some(host.clone());
            }
        }
        let generation = self.next_generation;
        self.next_generation += 1;
        match self.spawn(profile, generation) {
            Ok(host) => {
                let host = Rc::new(host);
                if self.experimental.get(&profile.id).copied().unwrap_or(false) {
                    host.send(&ToHost::Experimental(true));
                }
                self.hosts.insert(profile.id, host.clone());
                Some(host)
            },
            Err(error) => {
                eprintln!("Telson: proces se Servem pro profil „{}“ se nespustil: {error}", profile.name);
                None
            },
        }
    }

    fn spawn(&self, profile: &Profile, generation: u64) -> std::io::Result<Host> {
        let listener =
            servo_ipc::Listener::bind(&format!("telson-{}-servo-{}", std::process::id(), profile.id))?;

        let config_dir = crate::profiles::servo_profile_dir(profile)
            .map(PathBuf::into_os_string)
            .unwrap_or_else(|| "-".into());
        let mut command = Command::new(std::env::current_exe()?);
        command
            .arg(HOST_FLAG)
            .arg(listener.address())
            .arg(config_dir)
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            // Bez vlastního okna konzole.
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = command.spawn()?;

        // Výpisy procesu (chyby Serva, ovladačů…) označíme profilem, ať je jasné, odkud jsou.
        if let Some(stderr) = child.stderr.take() {
            let prefix = format!("[Servo · profil {}]", profile.name);
            std::thread::spawn(move || {
                use std::io::BufRead;
                for line in std::io::BufReader::new(stderr).lines().map_while(Result::ok) {
                    if !line.trim().is_empty() {
                        eprintln!("{prefix} {line}");
                    }
                }
            });
        }

        // Počkáme, až se proces připojí (běžně zlomek sekundy).
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        let stream = loop {
            match listener.accept() {
                Ok(stream) => break stream,
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    let exited = child.try_wait()?.is_some();
                    if exited || Instant::now() > deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(std::io::Error::new(
                            ErrorKind::TimedOut,
                            "proces se nepřipojil",
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                },
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error);
                },
            }
        };
        drop(listener);

        // Čtení zpráv z procesu ve vlastním vlákně; o každé dáme vědět smyčce okna.
        let reader = stream.try_clone()?;
        let sender = self.sender.clone();
        let proxy = self.proxy.clone();
        let profile_id = profile.id;
        std::thread::spawn(move || {
            servo_ipc::read_loop::<FromHost>(reader, |message| {
                let _ = sender.send((profile_id, generation, message));
                let _ = proxy.send_event(UserEvent::ServoHost);
            });
            let _ = sender.send((profile_id, generation, FromHost::Exited));
            let _ = proxy.send_event(UserEvent::ServoHost);
        });

        Ok(Host {
            generation,
            stream: RefCell::new(stream),
            child: RefCell::new(child),
            shm: RefCell::new(None),
            alive: Cell::new(true),
        })
    }

    fn new_view(&mut self, profile: u64, id: ViewId, host: Rc<Host>) -> RemoteServoView {
        let state = Rc::new(RefCell::new(RemoteState::default()));
        self.views.insert((profile, id), Rc::downgrade(&state));
        RemoteServoView {
            profile,
            id,
            host,
            state,
            texture: None,
            last_frame: None,
            zoom: std::cell::Cell::new(1.0),
            favicon: None,
            favicon_rgba: None,
            mouse_point: Point2D::new(-1.0, -1.0),
            sent_size: Cell::new(PhysicalSize::new(0, 0)),
            sent_scale: Cell::new(0.0),
        }
    }

    /// Otevře stránku v procesu daného profilu.
    pub fn open(&mut self, profile: &Profile, url: Url, scale: f32) -> Option<RemoteServoView> {
        let host = self.host_for(profile)?;
        let id = self.next_view;
        self.next_view += 1;
        host.send(&ToHost::Open {
            view: id,
            url: url.to_string(),
            scale,
        });
        Some(self.new_view(profile.id, id, host))
    }

    /// Zapne/vypne experimentální funkce Serva v procesu profilu.
    pub fn set_experimental(&mut self, profile: u64, enabled: bool) {
        if self.experimental.get(&profile).copied().unwrap_or(false) == enabled {
            return;
        }
        self.experimental.insert(profile, enabled);
        if let Some(host) = self.hosts.get(&profile) {
            host.send(&ToHost::Experimental(enabled));
        }
    }

    /// Požádá všechny procesy o měření paměti stránek.
    pub fn request_memory(&self) {
        for host in self.hosts.values().filter(|h| h.alive.get()) {
            host.send(&ToHost::MemoryReport);
        }
    }

    /// Přibližná paměť stránky `url` v procesu profilu.
    pub fn page_memory(&self, profile: u64, url: &Url) -> Option<u64> {
        self.memory.get(&profile).and_then(|map| crate::servo_memory::lookup(map, url))
    }

    /// Profil byl smazán – jeho proces ukončíme.
    pub fn forget_profile(&mut self, profile: u64) {
        if let Some(host) = self.hosts.remove(&profile) {
            host.shutdown();
        }
    }

    /// Zpracuje zprávy od procesů. Volat po `UserEvent::ServoHost`.
    pub fn process(&mut self) {
        while let Ok((profile, generation, message)) = self.receiver.try_recv() {
            let Some(host) = self
                .hosts
                .get(&profile)
                .filter(|host| host.generation == generation)
                .cloned()
            else {
                continue; // zpráva od už ukončeného procesu
            };
            match message {
                FromHost::State {
                    view,
                    url,
                    title,
                    loading,
                    can_go_back,
                    can_go_forward,
                    back_steps,
                    forward_steps,
                    cursor,
                    status,
                    audio_playing,
                    scroll,
                    find,
                } => {
                    if let Some(state) = lookup(&self.views, profile, view) {
                        let mut state = state.borrow_mut();
                        state.url = url.and_then(|u| Url::parse(&u).ok());
                        state.title = title;
                        state.loading = loading;
                        state.can_go_back = can_go_back;
                        state.can_go_forward = can_go_forward;
                        state.back_steps = back_steps;
                        state.forward_steps = forward_steps;
                        state.cursor = cursor;
                        state.status = status;
                        state.audio_playing = audio_playing;
                        state.scroll = scroll;
                        state.find = find;
                    }
                },
                FromHost::Favicon { view, icon } => {
                    if let Some(state) = lookup(&self.views, profile, view) {
                        state.borrow_mut().favicon = Some(icon);
                    }
                },
                FromHost::Frame {
                    view,
                    width,
                    height,
                    shm,
                } => {
                    let len = width as usize * height as usize * 4;
                    let pixels = host.read_frame(&shm, len);
                    // Snímek máme zkopírovaný, proces může psát další.
                    host.send(&ToHost::FrameAck);
                    if let (Some(state), Some(pixels)) = (lookup(&self.views, profile, view), pixels) {
                        state.borrow_mut().frame = Some((width, height, pixels));
                    }
                },
                FromHost::NewView { view } => {
                    let remote = self.new_view(profile, view, host.clone());
                    self.new_views.push((profile, remote));
                },
                FromHost::Control { view, control } => {
                    if let Some(state) = lookup(&self.views, profile, view) {
                        state.borrow_mut().control_events.push(ControlEvent::Show(control));
                    }
                },
                FromHost::HideControl { view } => {
                    if let Some(state) = lookup(&self.views, profile, view) {
                        state.borrow_mut().control_events.push(ControlEvent::Hide);
                    }
                },
                FromHost::Closed { view } => self.closed.push((profile, view)),
                FromHost::DownloadRequest { view, url } => {
                    if let Some(state) = lookup(&self.views, profile, view) {
                        state.borrow_mut().download_requests.push(url);
                    }
                },
                FromHost::PasswordMessage { view, message } => {
                    if let Some(state) = lookup(&self.views, profile, view) {
                        state.borrow_mut().password_messages.push(message);
                    }
                },
                FromHost::Memory { per_url } => {
                    self.memory.insert(profile, per_url.into_iter().collect());
                },
                FromHost::Exited => {
                    host.alive.set(false);
                    self.hosts.remove(&profile);
                    eprintln!("Telson: proces se Servem pro profil {profile} skončil.");
                    for ((p, _), state) in &self.views {
                        if *p == profile {
                            if let Some(state) = state.upgrade() {
                                state.borrow_mut().crashed = true;
                            }
                        }
                    }
                },
            }
        }
        // Záznamy zavřených stránek.
        self.views.retain(|_, state| state.strong_count() > 0);
    }

    /// Stránky, které web otevřel do nového okna: (profil, stránka).
    pub fn take_new_views(&mut self) -> Vec<(u64, RemoteServoView)> {
        std::mem::take(&mut self.new_views)
    }

    /// Stránky, které se samy zavřely: (profil, ID stránky).
    pub fn take_closed(&mut self) -> Vec<(u64, ViewId)> {
        std::mem::take(&mut self.closed)
    }
}

fn lookup(
    views: &HashMap<(u64, ViewId), Weak<RefCell<RemoteState>>>,
    profile: u64,
    view: ViewId,
) -> Option<Rc<RefCell<RemoteState>>> {
    views.get(&(profile, view)).and_then(Weak::upgrade)
}

impl Drop for ServoHosts {
    fn drop(&mut self) {
        // Procesy ukončíme korektně, ať Servo uloží cookies.
        for host in self.hosts.values() {
            host.send(&ToHost::Shutdown);
        }
        for host in self.hosts.values() {
            host.shutdown();
        }
    }
}

/// Stránka Serva běžící v procesu profilu (obsah jednoho tabu).
pub struct RemoteServoView {
    profile: u64,
    id: ViewId,
    host: Rc<Host>,
    state: Rc<RefCell<RemoteState>>,
    texture: Option<(glow::Texture, egui::TextureId)>,
    /// Poslední snímek (pro náhled tabu, když přestane být aktivní).
    last_frame: Option<(u32, u32, Vec<u8>)>,
    favicon: Option<egui::TextureHandle>,
    /// Nová ikona pro mezipaměť favikon (záložky, rychlé volby).
    favicon_rgba: Option<(u32, u32, Vec<u8>)>,
    /// Poslední pozice myši relativně k levému hornímu rohu stránky (fyzické pixely).
    mouse_point: Point2D<f32, DevicePixel>,
    /// Velikost a měřítko, které jsme procesu naposledy poslali.
    sent_size: Cell<PhysicalSize<u32>>,
    sent_scale: Cell<f32>,
    /// Přiblížení stránky (1.0 = 100 %).
    zoom: std::cell::Cell<f32>,
}

impl RemoteServoView {
    pub fn is(&self, profile: u64, view: ViewId) -> bool {
        self.profile == profile && self.id == view
    }

    fn send(&self, message: ToHost) {
        self.host.send(&message);
    }

    pub fn set_active(&self, active: bool) {
        if active {
            // Velikost pošleme znovu – stránky jednoho procesu sdílí plochu.
            self.sent_size.set(PhysicalSize::new(0, 0));
        }
        self.send(ToHost::SetActive {
            view: self.id,
            active,
        });
    }

    pub fn url(&self) -> Option<Url> {
        self.state.borrow().url.clone()
    }

    pub fn title(&self) -> String {
        let state = self.state.borrow();
        if state.crashed {
            return crate::i18n::t("Servo skončilo").to_string();
        }
        state
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| state.url.as_ref().map(|u| u.to_string()))
            .unwrap_or_else(|| crate::i18n::t("Nový tab").to_string())
    }

    pub fn load(&self, url: Url) {
        self.send(ToHost::Load {
            view: self.id,
            url: url.to_string(),
        });
    }

    pub fn reload(&self) {
        self.send(ToHost::Reload { view: self.id });
    }

    pub fn can_go_back(&self) -> bool {
        self.state.borrow().can_go_back
    }

    pub fn can_go_forward(&self) -> bool {
        self.state.borrow().can_go_forward
    }

    pub fn go_back(&self, steps: usize) {
        self.send(ToHost::Back { view: self.id, steps });
    }

    pub fn go_forward(&self, steps: usize) {
        self.send(ToHost::Forward { view: self.id, steps });
    }

    /// Odkazy ke stažení, na které uživatel ve stránce klikl (stáhne je Telson).
    pub fn take_download_requests(&self) -> Vec<String> {
        std::mem::take(&mut self.state.borrow_mut().download_requests)
    }

    /// Zprávy skriptu hesel (krok89).
    pub fn take_password_messages(&self) -> Vec<String> {
        std::mem::take(&mut self.state.borrow_mut().password_messages)
    }

    /// Spustí skript ve stránce (vyplnění hesla).
    pub fn run_script(&self, code: String) {
        self.send(ToHost::RunScript { view: self.id, code });
    }

    /// Posun a velikost stránky (pro posuvníky – Servo je nekreslí).
    pub fn scroll_info(&self) -> Option<crate::audio::ScrollInfo> {
        self.state.borrow().scroll
    }

    /// Hledání na stránce (Ctrl+F).
    pub fn find(&self, text: &str, forward: bool, match_case: bool, next: bool) {
        if text.is_empty() {
            self.stop_find();
            return;
        }
        self.send(ToHost::Find {
            view: self.id,
            text: text.to_string(),
            forward,
            match_case,
            next,
        });
    }

    pub fn stop_find(&self) {
        self.state.borrow_mut().find = None;
        self.send(ToHost::StopFind { view: self.id });
    }

    /// Výsledek hledání: (počet nálezů, aktivní od 1).
    pub fn find_result(&self) -> Option<(usize, usize)> {
        self.state.borrow().find
    }

    pub fn scroll_to(&self, x: f32, y: f32) {
        if let Some(info) = self.state.borrow_mut().scroll.as_mut() {
            info.x = x.clamp(0.0, (info.width - info.client_width).max(0.0));
            info.y = y.clamp(0.0, (info.height - info.client_height).max(0.0));
        }
        self.send(ToHost::ScrollTo { view: self.id, x, y });
    }

    /// Přiblížení stránky (poslední poslané do procesu profilu).
    pub fn zoom(&self) -> f32 {
        self.zoom.get()
    }

    pub fn set_zoom(&self, zoom: f32) {
        self.zoom.set(zoom);
        self.send(ToHost::SetZoom { view: self.id, zoom });
    }

    /// Kolik stránek je v historii před a za aktuální.
    pub fn history_steps(&self) -> (usize, usize) {
        let state = self.state.borrow();
        (state.back_steps, state.forward_steps)
    }

    pub fn is_loading(&self) -> bool {
        let state = self.state.borrow();
        state.loading && !state.crashed
    }

    /// Text pro stavový řádek (adresa odkazu pod myší).
    pub fn status_text(&self) -> Option<String> {
        self.state.borrow().status.clone()
    }

    pub fn audio_playing(&self) -> bool {
        self.state.borrow().audio_playing
    }

    pub fn set_muted(&self, muted: bool) {
        self.send(ToHost::SetMuted { view: self.id, muted });
    }

    pub fn cursor_icon(&self) -> egui::CursorIcon {
        servo_tab::cursor_to_egui(self.state.borrow().cursor)
    }

    /// Pošle procesu novou velikost plochy, pokud se změnila.
    pub fn resize_if_needed(&self, size: PhysicalSize<u32>, scale: f32) {
        if size.width == 0 || size.height == 0 {
            return;
        }
        if self.sent_size.get() != size || self.sent_scale.get() != scale {
            self.sent_size.set(size);
            self.sent_scale.set(scale);
            self.send(ToHost::Resize {
                view: self.id,
                width: size.width,
                height: size.height,
                scale,
            });
        }
    }

    /// Nahraje novou ikonu stránky do egui.
    pub fn update_favicon(&mut self, ctx: &egui::Context) {
        let Some(icon) = self.state.borrow_mut().favicon.take() else {
            return;
        };
        self.favicon = icon.as_ref().map(|(w, h, rgba)| {
            let image = egui::ColorImage::from_rgba_unmultiplied([*w as usize, *h as usize], rgba);
            ctx.load_texture("servo-favicon", image, Default::default())
        });
        self.favicon_rgba = icon;
    }

    /// Nová ikona stránky (RGBA) pro mezipaměť favikon – vrátí ji jen jednou.
    pub fn take_favicon_rgba(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        self.favicon_rgba.take()
    }

    pub fn favicon(&self) -> Option<egui::TextureId> {
        self.favicon.as_ref().map(|t| t.id())
    }

    /// Nahraje poslední snímek ze Serva do GL textury.
    pub fn upload(&mut self, painter: &mut egui_glow::Painter) {
        let Some((w, h, pixels)) = self.state.borrow_mut().frame.take() else {
            return;
        };
        let gl: Arc<glow::Context> = painter.gl().clone();
        // SAFETY: běžné volání OpenGL v aktivním kontextu; data mají velikost w*h*4.
        unsafe {
            use glow::HasContext as _;
            let texture = match self.texture {
                Some((texture, _)) => texture,
                None => {
                    let Ok(texture) = gl.create_texture() else {
                        log::error!("Nepodařilo se vytvořit GL texturu pro Servo");
                        return;
                    };
                    gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                    for (param, value) in [
                        (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                        (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                        (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                        (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                    ] {
                        gl.tex_parameter_i32(glow::TEXTURE_2D, param, value as i32);
                    }
                    let id = painter.register_native_texture(texture);
                    self.texture = Some((texture, id));
                    texture
                },
            };
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                w as i32,
                h as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&pixels)),
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
        self.last_frame = Some((w, h, pixels));
    }

    /// Poslední snímek stránky (RGBA) pro náhled tabu.
    pub fn take_snapshot(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        self.last_frame.take()
    }

    /// ID textury v egui – po zavření tabu ji je potřeba uvolnit.
    pub fn texture_id(&self) -> Option<egui::TextureId> {
        self.texture.map(|(_, id)| id)
    }

    /// Vykreslí poslední snímek stránky do `rect`.
    pub fn paint(&self, ui: &egui::Ui, rect: egui::Rect) {
        if self.state.borrow().crashed {
            ui.painter().rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                crate::i18n::t("Proces se Servem pro tento profil skončil. Zavři tab a otevři stránku znovu."),
                egui::FontId::proportional(16.0),
                ui.visuals().text_color(),
            );
            return;
        }
        match self.texture {
            Some((_, id)) => {
                let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                ui.painter().image(id, rect, uv, egui::Color32::WHITE);
            },
            None => {
                ui.painter().rect_filled(rect, 0.0, egui::Color32::WHITE);
            },
        }
    }

    pub fn take_control_events(&mut self) -> Vec<ControlEvent> {
        std::mem::take(&mut self.state.borrow_mut().control_events)
    }

    /// Výsledek z menu, seznamu nebo dialogu.
    pub fn respond(&mut self, response: ControlResponse) {
        self.send(ToHost::ControlResponse {
            view: self.id,
            response,
        });
    }

    // ---- Vstup ---------------------------------------------------------------------------

    fn input(&self, event: InputEvent) {
        self.send(ToHost::Input {
            view: self.id,
            event,
        });
    }

    fn contains(&self, point: Point2D<f32, DevicePixel>) -> bool {
        let size = self.sent_size.get();
        point.x >= 0.0 && point.y >= 0.0 && point.x < size.width as f32 && point.y < size.height as f32
    }

    pub fn mouse_move(&mut self, position: PhysicalPosition<f64>, origin: (f32, f32)) {
        let point = Point2D::new(position.x as f32 - origin.0, position.y as f32 - origin.1);
        let was_inside = self.contains(self.mouse_point);
        self.mouse_point = point;
        if !self.contains(point) {
            if was_inside {
                self.input(servo_tab::mouse_left_event());
            }
            return;
        }
        self.input(servo_tab::mouse_move_event(point));
    }

    pub fn mouse_button(&self, button: MouseButton, state: ElementState) {
        if self.contains(self.mouse_point) {
            self.input(servo_tab::mouse_button_event(button, state, self.mouse_point));
        }
    }

    pub fn mouse_wheel(&self, delta: MouseScrollDelta) {
        if self.contains(self.mouse_point) {
            self.input(servo_tab::wheel_event(delta, self.mouse_point));
        }
    }

    pub fn key_event(&self, event: &KeyEvent, modifiers: ModifiersState) {
        let event = crate::keyutils::keyboard_event_from_winit(event, modifiers);
        self.input(InputEvent::Keyboard(event));
    }
}

impl Drop for RemoteServoView {
    fn drop(&mut self) {
        self.send(ToHost::Close { view: self.id });
    }
}
