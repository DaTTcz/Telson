//! Telson – webový prohlížeč se dvěma jádry.
//!
//! * **Servo** – `servo_tab.rs`: instance Serva výchozího profilu, stránky kreslí do
//!   sdíleného offscreen GL kontextu. Ostatní profily mají Servo ve vlastním procesu
//!   (`servo_host.rs`, `servo_remote.rs`, protokol `servo_ipc.rs`).
//! * **Blink (CEF)** – `cef_tab.rs`: CEF ve více procesech, stránky kreslí do paměti
//!   a my je nahráváme jako textury do egui.
//!
//! Každý tab má jedno z jader. Nové taby se otevírají tlačítky „+ Servo“ / „+ Blink“
//! nebo když stránka otevře odkaz do nového okna (`target="_blank"`, `window.open`) –
//! takový tab dostane stejné jádro jako stránka, která ho otevřela.
//!
//! GUI je egui přes `egui_glow` nad stejným GL kontextem, který vytvoří Servo
//! (`WindowRenderingContext`). Stejně to dělá servoshell, demo prohlížeč Serva.

// Windows (vydání): bez okna konzole. Ve vývojovém sestavení konzole zůstává (výpisy).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[macro_use]
mod i18n;
mod instance;
mod audio;
mod backgrounds;
mod bookmarks;
mod cards;
mod currency;
mod cef_tab;
mod chrome;
mod control_ui;
mod desktop;
mod downloads;
mod favicons;
mod keyutils;
mod memory;
mod page_controls;
mod profiles;
mod servo_host;
mod session;
mod filepicker;
mod history;
mod notes;
mod passwords;
mod settings;
mod splash;
mod window_state;
mod startpage;
mod theme;
mod update;
mod weather;
mod servo_ipc;
mod servo_memory;
mod servo_remote;
mod servo_tab;

use std::rc::Rc;
use std::time::{Duration, Instant};

use egui_glow::EguiGlow;
use servo::{OffscreenRenderingContext, RenderingContext, WindowRenderingContext};
use url::Url;
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::{Icon, Window, WindowId};

use crate::bookmarks::{BookmarkAction, BookmarkUi, Bookmarks};
use crate::cef_tab::{CefEngine, CefView};
use crate::chrome::{MenuAction, SidebarPanel, WindowAction};
use crate::control_ui::{OpenControl, Outcome, PageAction};
use crate::favicons::FaviconCache;
use crate::i18n::t;
use crate::page_controls::{ControlEvent, ControlResponse};
use crate::profiles::{DEFAULT_PROFILE, Profile, Profiles, View};
use crate::session::{Session, SessionTab};
use crate::settings::{Settings, SettingsPage, Startup};
use crate::startpage::{StartAction, StartPages};
use crate::servo_remote::{RemoteServoView, ServoHosts};
use crate::servo_tab::{ServoEngine, ServoView};

const START_URL: &str = "https://servo.org/";
const ICON_PNG: &[u8] = include_bytes!("../assets/icon/telson-64.png");
/// Jak často pumpujeme smyčku CEF.
const CEF_PUMP_INTERVAL: Duration = Duration::from_millis(10);

/// Událost, kterou si posíláme do winit smyčky (Servo nás tím budí).
#[derive(Debug)]
pub enum UserEvent {
    WakeServo,
    /// Přišla zpráva od procesu se Servem některého profilu.
    ServoHost,
    /// Průběh stahování (stahuje Telson za Servo).
    Downloads,
    /// Stránka Blinku chce překreslit (Windows – CEF na vlastním vlákně).
    WakeCef,
    /// Další spuštění Telsonu poslalo adresy / chce okno do popředí (`instance.rs`).
    Instance,
}

// ---- Taby ---------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
enum Engine {
    Servo,
    Blink,
}

enum TabContent {
    /// Servo ve výchozím profilu (v hlavním procesu).
    Servo(ServoView),
    /// Servo v jiném profilu (ve vlastním procesu).
    ServoRemote(RemoteServoView),
    Cef(CefView),
    /// Startovací stránka Telsonu (`telson:start`) – kreslí ji Telson sám. Pamatuje si
    /// jádro, ve kterém ji uživatel otevřel – v něm se otevře hledání i zadaná adresa.
    Start(Engine),
    /// Nastavení Telsonu (`telson:settings/<stránka>`) – kreslí ho Telson sám.
    Settings(SettingsPage),
    /// Uspaný tab: stránka je zavřená (uvolněná paměť), pamatujeme si jen adresu,
    /// titulek a jádro. Při přepnutí na tab se stránka znovu načte.
    Sleeping(SleepingTab),
}

struct SleepingTab {
    url: Url,
    title: String,
    engine: Engine,
}

impl TabContent {
    /// GL textury, které je po zavření tabu potřeba uvolnit.
    fn texture_ids(&self) -> Vec<egui::TextureId> {
        match self {
            TabContent::Servo(_) => Vec::new(),
            TabContent::ServoRemote(view) => view.texture_id().into_iter().collect(),
            TabContent::Cef(view) => view.texture_ids(),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => Vec::new(),
        }
    }

    /// Stránka Telsonu (startovací stránka, nastavení) – ne web.
    fn is_internal(&self) -> bool {
        matches!(self, TabContent::Start(_) | TabContent::Settings(_))
    }
}

struct Tab {
    /// Stálé ID tabu – egui podle něj rozlišuje widgety tabu i po zavření jiných tabů.
    id: u64,
    /// Nativní profil, ve kterém tab běží (přihlášení, cookies, data).
    profile: u64,
    content: TabContent,
    /// Text v adresním řádku tohoto tabu.
    location: String,
    /// `true`, když uživatel adresu upravuje – pak ji nepřepisujeme URL ze stránky.
    location_dirty: bool,
    /// URL stránky z minulého snímku – podle změny poznáme dokončenou navigaci.
    last_url: Option<Url>,
    /// Otevřené kontextové menu, rozbalovací seznam nebo dialog stránky.
    ui: Option<OpenControl>,
    /// Experimentální funkce Serva (baňka) pro tento tab. Servo je má jen pro celou
    /// instanci (profil) – Telson je nastaví před načtením stránky tabu a při přepnutí
    /// na tab.
    experimental: bool,
    /// Připnutý tab: úzký (jen ikona), vždy vlevo, nejde zavřít prostředním tlačítkem.
    pinned: bool,
    /// Kdy byl tab naposledy aktivní (pro uspávání).
    last_active: Instant,
    /// Ztlumený tab (platí i po probuzení nebo přepnutí jádra).
    muted: bool,
    /// Zmenšený náhled stránky (pořídí se, když tab přestane být aktivní).
    thumbnail: Option<egui::TextureHandle>,
    /// Stoh tabů, do kterého tab patří (taby stohu jsou v seznamu vždy za sebou).
    stack: Option<u64>,
    /// Přiblížení stránky (1.0 = 100 %) – drží i po probuzení a přepnutí jádra.
    zoom: f32,
    /// Web, pro který platí `zoom` (při přechodu na jiný web se vezme jeho přiblížení).
    zoom_host: Option<String>,
    /// Adresa, kterou už má historie zapsanou jako návštěvu tohoto tabu.
    history_url: Option<Url>,
    /// Lišta hledání na stránce (Ctrl+F) – každý tab má svou.
    find_bar: Option<FindBar>,
}

/// Rozpracované „Uložit jako…“ (odkaz, obrázek, stránka).
struct SaveAs {
    picker: filepicker::FilePicker,
    url: Url,
    /// Tab, ze kterého přišlo (Blink stahuje sám, s přihlášením stránky).
    tab_id: u64,
    profile: u64,
    referer: Option<String>,
}

/// Lišta hledání na stránce.
#[derive(Default)]
struct FindBar {
    text: String,
    match_case: bool,
    /// Dát fokus do pole (a označit text) při příštím vykreslení.
    focus: bool,
}

/// Co udělat s hledáním po vykreslení lišty.
enum FindCommand {
    /// Nový text nebo rozlišování velikosti – hledat od začátku.
    Search,
    /// Další (`true`) nebo předchozí nález.
    Step(bool),
    Close,
}

/// Stoh tabů (jako ve Vivaldi): v liště je jako jeden tab, jeho taby jsou ve druhé řadě.
struct Stack {
    id: u64,
    /// Název stohu (prázdný = ukazuje se titulek tabu).
    name: String,
}

impl Tab {
    fn new(id: u64, profile: u64, content: TabContent) -> Self {
        // Uspaný tab (např. z obnovené relace) se po probuzení nepočítá jako nová návštěva.
        let history_url = match &content {
            TabContent::Sleeping(sleeping) => Some(sleeping.url.clone()),
            _ => None,
        };
        Self {
            history_url,
            find_bar: None,
            id,
            profile,
            content,
            location: String::new(),
            location_dirty: false,
            last_url: None,
            ui: None,
            experimental: false,
            pinned: false,
            last_active: Instant::now(),
            muted: false,
            thumbnail: None,
            stack: None,
            zoom: 1.0,
            zoom_host: None,
        }
    }

    /// Dorovná přiblížení stránky na `zoom` tabu (jádro ho mohlo zapomenout – nová
    /// stránka, probuzení, CEF má přiblížení podle webu).
    fn sync_zoom(&self) {
        let differs = |current: f32| (current - self.zoom).abs() > 0.005;
        match &self.content {
            TabContent::Servo(view) if differs(view.zoom()) => view.set_zoom(self.zoom),
            TabContent::ServoRemote(view) if differs(view.zoom()) => view.set_zoom(self.zoom),
            TabContent::Cef(view) if differs(view.zoom()) => view.set_zoom(self.zoom),
            _ => {},
        }
    }

    /// Přehrává stránka zvuk?
    fn audio_playing(&self) -> bool {
        match &self.content {
            TabContent::Servo(view) => view.audio_playing(),
            TabContent::ServoRemote(view) => view.audio_playing(),
            TabContent::Cef(view) => view.audio_playing(),
            _ => false,
        }
    }

    /// Ztlumí / zapne zvuk tabu.
    fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        match &self.content {
            TabContent::Servo(view) => view.set_muted(muted),
            TabContent::ServoRemote(view) => view.set_muted(muted),
            TabContent::Cef(view) => view.set_muted(muted),
            _ => {},
        }
    }

    fn is_sleeping(&self) -> bool {
        matches!(self.content, TabContent::Sleeping(_))
    }

    fn take_control_events(&mut self) -> Vec<ControlEvent> {
        match &mut self.content {
            TabContent::Servo(view) => view.take_control_events(),
            TabContent::ServoRemote(view) => view.take_control_events(),
            TabContent::Cef(view) => view.take_control_events(),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => Vec::new(),
        }
    }

    /// Pošle jádru výsledek z menu, seznamu nebo dialogu a prvek zavře.
    fn respond(&mut self, response: ControlResponse) {
        self.ui = None;
        match &mut self.content {
            TabContent::Servo(view) => view.respond(response),
            TabContent::ServoRemote(view) => view.respond(response),
            TabContent::Cef(view) => view.respond(response),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => {},
        }
    }

    fn engine(&self) -> Engine {
        match self.content {
            TabContent::Servo(_) | TabContent::ServoRemote(_) => Engine::Servo,
            TabContent::Start(engine) => engine,
            TabContent::Settings(_) => Engine::Servo,
            TabContent::Sleeping(ref sleeping) => sleeping.engine,
            TabContent::Cef(_) => Engine::Blink,
        }
    }

    fn title(&self) -> String {
        match &self.content {
            TabContent::Servo(view) => view.title(),
            TabContent::ServoRemote(view) => view.title(),
            TabContent::Cef(view) => view.title(),
            TabContent::Start(_) => t("Startovací stránka").to_string(),
            TabContent::Settings(page) => tr!("Nastavení: {page}", page = page.name()),
            TabContent::Sleeping(sleeping) => sleeping.title.clone(),
        }
    }

    fn favicon(&self) -> Option<egui::TextureId> {
        match &self.content {
            TabContent::Servo(view) => view.favicon(),
            TabContent::ServoRemote(view) => view.favicon(),
            TabContent::Cef(view) => view.favicon(),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => None,
        }
    }

    /// Text pro stavový řádek (adresa odkazu pod myší).
    fn status_text(&self) -> Option<String> {
        match &self.content {
            TabContent::Servo(view) => view.status_text(),
            TabContent::ServoRemote(view) => view.status_text(),
            TabContent::Cef(view) => view.status_text(),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => None,
        }
    }

    fn url(&self) -> Option<Url> {
        match &self.content {
            TabContent::Servo(view) => view.url(),
            TabContent::ServoRemote(view) => view.url(),
            TabContent::Cef(view) => view.url(),
            TabContent::Start(_) => Url::parse(startpage::START_PAGE_URL).ok(),
            TabContent::Settings(page) => Some(page.url()),
            TabContent::Sleeping(sleeping) => Some(sleeping.url.clone()),
        }
    }

    fn is_loading(&self) -> bool {
        match &self.content {
            TabContent::Servo(view) => view.is_loading(),
            TabContent::ServoRemote(view) => view.is_loading(),
            TabContent::Cef(view) => view.is_loading(),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => false,
        }
    }

    fn load(&self, url: Url) {
        match &self.content {
            TabContent::Servo(view) => view.load(url),
            TabContent::ServoRemote(view) => view.load(url),
            TabContent::Cef(view) => view.load(url),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => {},
        }
    }

    fn reload(&self) {
        match &self.content {
            TabContent::Servo(view) => view.reload(),
            TabContent::ServoRemote(view) => view.reload(),
            TabContent::Cef(view) => view.reload(),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => {},
        }
    }

    /// Zastavení načítání – Servo ho ve svém API zatím nemá.
    fn can_stop(&self) -> bool {
        matches!(self.content, TabContent::Cef(_))
    }

    fn stop(&self) {
        if let TabContent::Cef(view) = &self.content {
            view.stop();
        }
    }

    fn can_go_back(&self) -> bool {
        match &self.content {
            TabContent::Servo(view) => view.can_go_back(),
            TabContent::ServoRemote(view) => view.can_go_back(),
            TabContent::Cef(view) => view.can_go_back(),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => false,
        }
    }

    fn can_go_forward(&self) -> bool {
        match &self.content {
            TabContent::Servo(view) => view.can_go_forward(),
            TabContent::ServoRemote(view) => view.can_go_forward(),
            TabContent::Cef(view) => view.can_go_forward(),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => false,
        }
    }

    fn go_back(&self) {
        self.go_back_by(1);
    }

    fn go_forward(&self) {
        self.go_forward_by(1);
    }

    /// Zpět / vpřed o víc stránek (na začátek / na konec historie).
    fn go_back_by(&self, steps: usize) {
        match &self.content {
            TabContent::Servo(view) => view.go_back(steps),
            TabContent::ServoRemote(view) => view.go_back(steps),
            TabContent::Cef(view) => view.go_back(steps),
            _ => {},
        }
    }

    fn go_forward_by(&self, steps: usize) {
        match &self.content {
            TabContent::Servo(view) => view.go_forward(steps),
            TabContent::ServoRemote(view) => view.go_forward(steps),
            TabContent::Cef(view) => view.go_forward(steps),
            _ => {},
        }
    }

    /// Posun a velikost stránky v Servu (Servo posuvníky nekreslí, kreslí je Telson).
    /// Blink si posuvníky kreslí sám.
    fn servo_scroll(&self) -> Option<audio::ScrollInfo> {
        match &self.content {
            TabContent::Servo(view) => view.scroll_info(),
            TabContent::ServoRemote(view) => view.scroll_info(),
            _ => None,
        }
    }

    /// Zprávy skriptu hesel ze stránky tabu (krok89).
    fn take_password_messages(&self) -> Vec<String> {
        match &self.content {
            TabContent::Servo(view) => view.take_password_messages(),
            TabContent::ServoRemote(view) => view.take_password_messages(),
            TabContent::Cef(view) => view.take_password_messages(),
            _ => Vec::new(),
        }
    }

    /// Spustí skript ve stránce tabu (vyplnění hesla).
    fn run_script(&self, code: String) {
        match &self.content {
            TabContent::Servo(view) => view.run_script(code),
            TabContent::ServoRemote(view) => view.run_script(code),
            TabContent::Cef(view) => view.run_script(code),
            _ => {},
        }
    }

    /// Hledání na stránce (Ctrl+F) v jádru tabu.
    fn find(&self, text: &str, forward: bool, match_case: bool, next: bool) {
        match &self.content {
            TabContent::Servo(view) => view.find(text, forward, match_case, next),
            TabContent::ServoRemote(view) => view.find(text, forward, match_case, next),
            TabContent::Cef(view) => view.find(text, forward, match_case, next),
            _ => {},
        }
    }

    fn stop_find(&self) {
        match &self.content {
            TabContent::Servo(view) => view.stop_find(),
            TabContent::ServoRemote(view) => view.stop_find(),
            TabContent::Cef(view) => view.stop_find(),
            _ => {},
        }
    }

    /// Výsledek hledání: (počet nálezů, aktivní od 1).
    fn find_result(&self) -> Option<(usize, usize)> {
        match &self.content {
            TabContent::Servo(view) => view.find_result(),
            TabContent::ServoRemote(view) => view.find_result(),
            TabContent::Cef(view) => view.find_result(),
            _ => None,
        }
    }

    /// Tab se stránkou (ne startovací stránka, nastavení, uspaný tab).
    fn has_page(&self) -> bool {
        matches!(
            self.content,
            TabContent::Servo(_) | TabContent::ServoRemote(_) | TabContent::Cef(_)
        )
    }

    fn scroll_to(&self, x: f32, y: f32) {
        match &self.content {
            TabContent::Servo(view) => view.scroll_to(x, y),
            TabContent::ServoRemote(view) => view.scroll_to(x, y),
            _ => {},
        }
    }

    /// Kolik stránek je v historii tabu před a za aktuální.
    fn history_steps(&self) -> (usize, usize) {
        match &self.content {
            TabContent::Servo(view) => view.history_steps(),
            TabContent::ServoRemote(view) => view.history_steps(),
            TabContent::Cef(view) => view.history_steps(),
            _ => (0, 0),
        }
    }

    fn set_active(&self, active: bool) {
        match &self.content {
            TabContent::Servo(view) => view.set_active(active),
            TabContent::ServoRemote(view) => view.set_active(active),
            TabContent::Cef(view) => view.set_active(active),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => {},
        }
    }

    fn cursor_icon(&self) -> egui::CursorIcon {
        match &self.content {
            TabContent::Servo(view) => view.cursor_icon(),
            TabContent::ServoRemote(view) => view.cursor_icon(),
            TabContent::Cef(view) => view.cursor_icon(),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => egui::CursorIcon::Default,
        }
    }

    fn mouse_move(&mut self, position: PhysicalPosition<f64>, origin: (f32, f32)) {
        match &mut self.content {
            TabContent::Servo(view) => view.mouse_move(position, origin),
            TabContent::ServoRemote(view) => view.mouse_move(position, origin),
            TabContent::Cef(view) => view.mouse_move(position, origin),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => {},
        }
    }

    fn mouse_button(&mut self, button: MouseButton, state: ElementState) {
        match &mut self.content {
            TabContent::Servo(view) => view.mouse_button(button, state),
            TabContent::ServoRemote(view) => view.mouse_button(button, state),
            TabContent::Cef(view) => view.mouse_button(button, state),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => {},
        }
    }

    fn key_event(&self, event: &KeyEvent, modifiers: ModifiersState) {
        match &self.content {
            TabContent::Servo(view) => view.key_event(event, modifiers),
            TabContent::ServoRemote(view) => view.key_event(event, modifiers),
            TabContent::Cef(view) => view.key_event(event, modifiers),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => {},
        }
    }

    fn mouse_wheel(&self, delta: MouseScrollDelta) {
        match &self.content {
            TabContent::Servo(view) => view.mouse_wheel(delta),
            TabContent::ServoRemote(view) => view.mouse_wheel(delta),
            TabContent::Cef(view) => view.mouse_wheel(delta),
            TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => {},
        }
    }
}

/// Navigace v aktivním tabu (tlačítka v nástrojové liště).
enum NavAction {
    Back,
    Forward,
    /// Na začátek / na konec historie tabu.
    Rewind,
    FastForward,
    Reload,
    Stop,
    Home,
    /// Otevřít stejnou stránku v tomto tabu v druhém jádře.
    SwitchEngine,
}

/// Co uživatel v liště tabů udělal – provede se až po vykreslení GUI.
enum TabAction {
    Activate(usize),
    Close(usize),
    /// Přesunout tab `from` před tab `to` (`to` = počet tabů → na konec).
    Move { from: usize, to: usize },
    /// Zavřít ostatní taby pohledu / taby vpravo od tabu.
    CloseOthers(usize),
    CloseRight(usize),
    Duplicate(usize),
    Reload(usize),
    /// Otevřít tab v druhém jádře / v jiném profilu.
    SwitchEngine(usize),
    SwitchProfile(usize, u64),
    /// Znovu otevřít naposledy zavřený tab.
    ReopenClosed,
    TogglePin(usize),
    Sleep(usize),
    ToggleMute(usize),
    /// Přidat tab do stohu s tabem `target` (když nemá stoh, vznikne nový).
    AddToStack { tab: usize, target: usize },
    RemoveFromStack(usize),
    /// Rozložit stoh / zavřít všechny jeho taby / přesunout celý stoh před tab `to`.
    Unstack(u64),
    CloseStack(u64),
    MoveStack { stack: u64, to: usize },
    /// Seskupit taby pohledu do stohů podle domény.
    StackByHost,
    New(Engine, u64),
}

// ---- Aplikace -----------------------------------------------------------------------------

/// Paměť v popiscích tabů (měření procesů i stránek Serva) – zatím vypnuté.
/// 3. 12. 2026: na Windows měření paměti Serva shazovalo Telson (najetí na tab),
/// na Linuxu dělalo potíže taky (přetečení v Servu). Odloženo do NAPADY.md.
const MEMORY_IN_TAB_TIPS: bool = false;

struct Running {
    window: Rc<Window>,
    window_ctx: Rc<WindowRenderingContext>,
    offscreen_ctx: Rc<OffscreenRenderingContext>,
    egui: EguiGlow,
    /// Úvodní okno s logem. Dokud je otevřené, hlavní okno se nevykresluje
    /// (na Waylandu se tak ukáže až po něm).
    splash: Option<splash::SplashWindow>,
    /// Zapamatovaná velikost a maximalizace hlavního okna.
    window_state: window_state::WindowState,
    servo: ServoEngine,
    /// Procesy se Servem pro ostatní profily.
    servo_hosts: ServoHosts,
    /// `None`, pokud se CEF nepodařilo spustit – pak jsou k dispozici jen taby se Servem.
    cef: Option<CefEngine>,
    tabs: Vec<Tab>,
    active: usize,
    next_tab_id: u64,
    /// Levý horní roh plochy stránky v okně (fyzické pixely), z posledního snímku.
    webview_origin_px: (f32, f32),
    /// Aktuálně stisknuté modifikátory (Shift, Ctrl, Alt, Super).
    modifiers: ModifiersState,
    /// Zapnuté experimentální funkce Serva.
    /// Stav baňky v instanci Serva výchozího profilu (v tomto procesu).
    local_experimental: bool,
    /// Nativní profily.
    profiles: Profiles,
    /// Pohled okna: taby všech profilů, jednoho profilu, nebo skupiny profilů.
    view: View,
    /// Naposledy uložená relace (ukládáme jen při změně).
    saved_session: Option<Session>,
    /// Nastavení Telsonu (otevírá se v tabu).
    settings: Settings,
    /// Okna (záložky) otevřená v minulém snímku.
    last_panels: Vec<Panel>,
    /// Startovací stránky (každý pohled má svou).
    start_pages: StartPages,
    /// Ikony stránek pro záložky a zkratky.
    favicons: FaviconCache,
    /// Ikona Telsonu pro menu aplikace.
    app_icon: Option<egui::TextureHandle>,
    /// Okno „O Telsonu“ a jeho velké logo (načte se, až je potřeba).
    show_about: bool,
    /// „Uložit jako…“ – okno výběru, kam soubor uložit.
    save_as: Option<SaveAs>,
    about_logo: Option<egui::TextureHandle>,
    /// Otevřený panel boční lišty.
    sidebar_panel: Option<SidebarPanel>,
    /// Naposledy zavřené taby (pro „Znovu otevřít zavřený tab“) a jejich pozice.
    closed_tabs: Vec<(SessionTab, usize)>,
    /// Obsah zavřených / vyměněných tabů, který se zahodí až na začátku dalšího snímku
    /// s aktivním GL kontextem (jako servoshell: zavření jen odebere a překreslí,
    /// uvolnění až v hlavní smyčce). Pády při zavření tabu se Servem.
    retired: Vec<TabContent>,
    /// Kdy jsme naposledy hledali taby k uspání.
    last_sleep_check: Instant,
    /// Paměť procesů Telsonu (pro popisky tabů) a kdy se naposledy měřila.
    memory: memory::MemoryInfo,
    memory_sampled: Option<Instant>,
    /// Kdy jsme naposledy požádali Servo o měření paměti stránek.
    servo_memory_requested: Option<Instant>,
    /// Byla myš v minulém snímku nad tabem (popisek s pamětí)?
    tab_hovered: bool,
    /// Tab, který je právě vidět (kvůli náhledům).
    shown_tab: Option<u64>,
    /// Stohy tabů.
    stacks: Vec<Stack>,
    next_stack_id: u64,
    /// Uživatel chce Telson ukončit (menu, Ctrl+Q, tlačítko zavřít).
    exit_requested: bool,
    /// Minuta na hodinách ve stavovém řádku (kvůli překreslení).
    /// Naposledy nakreslený text hodin ve stavovém řádku.
    clock_text: String,
    /// Záložky (s profilem a jádrem) a stav jejich oken.
    bookmarks: Bookmarks,
    /// Historie navštívených stránek (po profilech).
    history: history::History,
    /// Poznámky (po profilech) – panel v boční liště a karta na startovací stránce.
    notes: notes::Notes,
    /// Seznam stahování (obě jádra).
    downloads: downloads::Downloads,
    /// Zapamatované přiblížení webů (pro každý profil zvlášť).
    site_zoom: SiteZoom,
    bookmark_ui: BookmarkUi,
}

enum App {
    Initial {
        proxy: EventLoopProxy<UserEvent>,
        cef: Option<CefEngine>,
    },
    Running(Box<Running>),
    Finished,
}

fn main() {
    // `--version`: vypíše verzi a skončí bez okna – používá ho CI k ověření balíčků.
    if std::env::args().skip(1).any(|a| a == "--version" || a == "-V") {
        println!("Telson {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    #[cfg(windows)]
    windows_diagnostics();
    // CEF v podsložce cef\ (balíček pro Windows) – musí být před prvním voláním CEF.
    #[cfg(windows)]
    cef_tab::use_cef_dll_dir();

    // Telson spouští sám sebe jako proces se Servem pro jiný než výchozí profil.
    if servo_host::run_if_host() {
        return;
    }

    // CEF spouští naši binárku znovu jako své podprocesy (renderer, GPU…).
    // V takovém případě tady hned skončíme – nesmí se spustit Servo ani okno.
    let cef_startup = match cef_tab::start_subprocess_or_continue() {
        Ok(startup) => startup,
        Err(code) => std::process::exit(code),
    };
    // Pozor: nic (vlákna apod.) nespouštět před `start_subprocess_or_continue()` –
    // podprocesy CEF (zygote na Linuxu) musí zůstat jednovláknové.

    // Jen jeden Telson nad stejnými daty: další spuštění předá své adresy běžícímu
    // Telsonu (nové taby / okno do popředí) a skončí. Viz `instance.rs`.
    if !instance::acquire() {
        return;
    }

    // Soubor .desktop a ikony – podle nich panel (Wayland) ukáže ikonu okna.
    desktop::register();

    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .expect("Nepodařilo se nainstalovat kryptografického poskytovatele pro rustls");

    let cef = CefEngine::initialize(cef_startup);
    if cef.is_none() {
        eprintln!("Telson: CEF (Blink) se nespustil, poběží jen jádro Servo.");
    }

    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .expect("Nepodařilo se vytvořit EventLoop");
    let mut app = App::Initial {
        proxy: event_loop.create_proxy(),
        cef,
    };
    event_loop.run_app(&mut app).expect("Chyba ve smyčce událostí");
    // Trezor hesel se při zavření Telsonu vždy zamkne (klíče z paměti pryč).
    passwords::lock();

    // Aktualizace připravená k restartu (Nápověda › Zkontrolovat aktualizace).
    update::restart_if_pending();

    // Všechno se uklidí už v `exiting()`, dokud spojení s Waylandem/X11 ještě existuje.
    // Kdyby tu přesto něco zůstalo, raději to nerušíme – rušení GL ploch bez spojení
    // s displejem končí pádem (SIGSEGV).
    std::mem::forget(app);
}

impl Running {
    /// Úklid při ukončení, ve správném pořadí: stránky → jádra → GUI → GL kontexty → okno.
    /// Musí proběhnout, dokud běží smyčka událostí (je otevřené spojení s displejem).
    fn shutdown(mut self) {
        self.site_zoom.save_if_due(&self.profiles, true);
        self.history.save_if_due(&self.profiles, true);
        self.notes.save_if_due(&self.profiles, true);
        let Running {
            window,
            window_ctx,
            offscreen_ctx,
            mut egui,
            servo,
            servo_hosts,
            cef,
            tabs,
            retired,
            ..
        } = self;
        drop(retired);
        drop(tabs);
        // Procesy profilů se Servem ukončíme korektně (uloží cookies).
        drop(servo_hosts);
        // Servo výchozího profilu uloží cookies při svém ukončení.
        drop(servo);
        let _ = offscreen_ctx.make_current();
        egui.destroy();
        drop(egui);
        drop(offscreen_ctx);
        drop(window_ctx);
        drop(window);
        if let Some(cef) = cef {
            cef.shutdown();
        }
    }
}

/// Windows: vydání nemá konzoli, takže chyby nejsou nikde vidět.
/// * `telson.exe --console` (nebo proměnná `TELSON_CONSOLE`) otevře okno konzole
///   s výpisy (`eprintln!`, chyby Serva a CEF).
/// * Pád (panic) se vždy zapíše do `%APPDATA%\Telson\telson-pad.log`.
#[cfg(windows)]
fn windows_diagnostics() {
    unsafe extern "system" {
        fn AllocConsole() -> i32;
    }
    unsafe extern "system" {
        fn SetStdHandle(id: u32, handle: *mut std::ffi::c_void) -> i32;
    }
    // Podprocesy (CEF: --type=…, Servo profilů) vlastní konzoli ani log nedostanou –
    // výpisy procesů Serva přeposílá hlavní proces, CEF píše do cef.log.
    let child = std::env::args()
        .skip(1)
        .any(|a| a.starts_with("--type=") || a == servo_ipc::HOST_FLAG);
    let console = !child && std::env::args().skip(1).any(|a| a == "--console");
    // Podproces CEF (--type=gpu-process…): výpis do podproces-<typ>.log (kvůli pádům).
    let cef_type = std::env::args()
        .skip(1)
        .find_map(|a| a.strip_prefix("--type=").map(str::to_string));
    let log_name = match &cef_type {
        Some(kind) => Some(format!(
            "podproces-{}.log",
            kind.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>()
        )),
        None if !child => Some("telson.log".to_string()),
        None => None,
    };
    if console {
        unsafe {
            AllocConsole();
        }
    } else if let Some(log_name) = log_name {
        // Bez konzole: výpisy (stderr) do %APPDATA%\Telson\<log> (každé spuštění znovu).
        let dir = profiles::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(file) = std::fs::File::create(dir.join(log_name)) {
            use std::os::windows::io::IntoRawHandle;
            const STD_ERROR_HANDLE: u32 = -12_i32 as u32;
            unsafe {
                SetStdHandle(STD_ERROR_HANDLE, file.into_raw_handle());
            }
        }
    }
    // Tvrdé pády (např. přístup do neplatné paměti v Servu nebo CEF) – kód a adresa
    // do telson-pad.log, ať víme, že program spadl a ne že ho ukončil uživatel.
    unsafe extern "system" {
        fn SetUnhandledExceptionFilter(
            filter: Option<unsafe extern "system" fn(*const ExceptionPointers) -> i32>,
        ) -> *const std::ffi::c_void;
    }
    #[repr(C)]
    struct ExceptionRecord {
        code: u32,
        flags: u32,
        record: *const ExceptionRecord,
        address: *const std::ffi::c_void,
    }
    #[repr(C)]
    struct ExceptionPointers {
        record: *const ExceptionRecord,
        context: *const std::ffi::c_void,
    }
    unsafe extern "system" fn on_crash(info: *const ExceptionPointers) -> i32 {
        let (code, address) = unsafe {
            info.as_ref()
                .and_then(|i| i.record.as_ref())
                .map(|r| (r.code, r.address))
                .unwrap_or((0, std::ptr::null()))
        };
        let dir = profiles::data_dir();
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("telson-pad.log"))
        {
            use std::io::Write;
            let _ = writeln!(
                file,
                "--- Telson {} · pid {} · TVRDÝ PÁD: výjimka 0x{code:08X} na adrese {address:?} · {:?}\n{}",
                env!("CARGO_PKG_VERSION"),
                std::process::id(),
                std::env::args().skip(1).collect::<Vec<_>>(),
                std::backtrace::Backtrace::force_capture(),
            );
        }
        0 // EXCEPTION_CONTINUE_SEARCH – dál jako dřív (Windows proces ukončí)
    }
    unsafe {
        SetUnhandledExceptionFilter(Some(on_crash));
    }

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let dir = profiles::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("telson-pad.log"))
        {
            use std::io::Write;
            let args: Vec<String> = std::env::args().skip(1).collect();
            let _ = writeln!(
                file,
                "--- {} · Telson {} · pid {} · {:?}\n{info}\n{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
                env!("CARGO_PKG_VERSION"),
                std::process::id(),
                args,
                std::backtrace::Backtrace::force_capture(),
            );
        }
        default_hook(info);
    }));
}

fn load_icon() -> Option<Icon> {
    let image = image::load_from_memory(ICON_PNG).ok()?.into_rgba8();
    let (w, h) = image.dimensions();
    Icon::from_rgba(image.into_raw(), w, h).ok()
}

impl ApplicationHandler<UserEvent> for App {
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if let App::Running(mut running) = std::mem::replace(self, App::Finished) {
            if let Some(splash) = running.splash.take() {
                splash.close();
            }
            // Velikost a maximalizace okna pro příští spuštění.
            running.window_state.maximized = running.window.is_maximized();
            running.window_state.save();
            running.save_session_if_changed();
            (*running).shutdown();
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let App::Initial { proxy, cef } = self else {
            return;
        };
        let proxy = proxy.clone();
        let cef = cef.take();

        // Úvodní okno s logem – hned na začátku, ještě než vznikne hlavní okno.
        let settings = Settings::load();
        // Tichá kontrola aktualizací (dialog jen při nové verzi).
        if settings.update_check {
            update::start_check(false);
        }
        let mut splash = if settings.splash {
            splash::SplashWindow::new(event_loop, load_icon(), t("Spouštím Telson…"))
        } else {
            None
        };

        // Bez systémového rámečku – titulek okna tvoří lišta tabů (chrome.rs).
        // Velikost a maximalizace jako při posledním ukončení.
        let window_state = window_state::WindowState::load();
        let attributes = Window::default_attributes()
            .with_title("Telson")
            .with_decorations(false)
            .with_inner_size(window_state.size())
            .with_maximized(window_state.maximized)
            // Na X11 skryté, dokud je vidět úvodní okno (Wayland okno ukáže až s prvním snímkem).
            .with_visible(splash.is_none())
            .with_window_icon(load_icon());
        // Wayland ikonu okna nebere z programu, ale z `telson.desktop` podle app_id
        // (desktop.rs ho zaregistruje); X11 podle WM_CLASS.
        #[cfg(target_os = "linux")]
        let attributes = winit::platform::wayland::WindowAttributesExtWayland::with_name(
            attributes,
            desktop::APP_ID,
            desktop::APP_ID,
        );
        let window = Rc::new(
            event_loop
                .create_window(attributes)
                .expect("Nepodařilo se vytvořit okno"),
        );

        // GL kontext okna (surfman) – sdílí ho Servo i egui.
        let display_handle = event_loop.display_handle().expect("display handle");
        let window_handle = window.window_handle().expect("window handle");
        let window_ctx = Rc::new(
            WindowRenderingContext::new(display_handle, window_handle, window.inner_size())
                .expect("Nepodařilo se vytvořit WindowRenderingContext"),
        );
        window_ctx
            .make_current()
            .expect("Nepodařilo se aktivovat GL kontext okna");

        // Servo kreslí do offscreen FBO, egui ho pak vloží do své plochy.
        let offscreen_ctx = Rc::new(window_ctx.offscreen_context(window.inner_size()));
        offscreen_ctx
            .make_current()
            .expect("Nepodařilo se aktivovat offscreen GL kontext");

        let egui = EguiGlow::new(event_loop, offscreen_ctx.glow_gl_api(), None, None, false);
        // Ctrl+plus/minus přibližuje stránku, ne rozhraní Telsonu.
        egui.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        if let Some(splash) = &mut splash {
            splash.set_status(t("Spouštím Servo…"));
            offscreen_ctx
                .make_current()
                .expect("Nepodařilo se aktivovat offscreen GL kontext");
        }
        // Výchozí profil: Servo v tomto procesu, data v ~/.local/share/telson/servo/profily/0.
        let profiles = Profiles::load();
        let history = history::History::load(&profiles, settings.history_days);
        let notes = notes::Notes::load(&profiles);
        let default_dir = profiles
            .get(DEFAULT_PROFILE)
            .and_then(crate::profiles::servo_profile_dir);
        let servo = ServoEngine::new(proxy.clone(), offscreen_ctx.clone(), window.clone(), default_dir);
        // Stahovací vlákna (stahování za Servo) budí hlavní smyčku.
        {
            let proxy = proxy.clone();
            downloads::set_waker(move || {
                let _ = proxy.send_event(UserEvent::Downloads);
            });
        }
        // Windows: obsluha CEF běží na vlákně CEF a překreslení žádá přes smyčku událostí.
        {
            let proxy = proxy.clone();
            cef_tab::set_waker(move || {
                let _ = proxy.send_event(UserEvent::WakeCef);
            });
        }
        // Další spuštění Telsonu (odkaz z jiné aplikace, soubor, ikona).
        {
            let proxy = proxy.clone();
            instance::start_listening(move || {
                let _ = proxy.send_event(UserEvent::Instance);
            });
        }
        let servo_hosts = ServoHosts::new(proxy);

        let mut running = Running {
            window,
            window_ctx,
            offscreen_ctx,
            egui,
            splash,
            window_state,
            servo,
            servo_hosts,
            cef,
            tabs: Vec::new(),
            active: 0,
            next_tab_id: 0,
            webview_origin_px: (0.0, 0.0),
            modifiers: ModifiersState::empty(),
            local_experimental: false,
            profiles,
            view: View::All,
            saved_session: None,
            settings,
            last_panels: Vec::new(),
            start_pages: StartPages::load(),
            favicons: FaviconCache::default(),
            app_icon: None,
            show_about: false,
            save_as: None,
            about_logo: None,
            sidebar_panel: None,
            closed_tabs: Vec::new(),
            retired: Vec::new(),
            last_sleep_check: Instant::now(),
            memory: Default::default(),
            memory_sampled: None,
            servo_memory_requested: None,
            tab_hovered: false,
            shown_tab: None,
            stacks: Vec::new(),
            next_stack_id: 1,
            exit_requested: false,
            clock_text: String::new(),
            bookmarks: Bookmarks::load(),
            history,
            notes,
            downloads: downloads::Downloads::load(),
            site_zoom: SiteZoom::load(),
            bookmark_ui: BookmarkUi::default(),
        };
        // Zavřené taby z minula (když se mají pamatovat i po restartu).
        if running.settings.remember_closed {
            let path = crate::profiles::data_dir().join("zavrene-taby.json");
            if let Some(closed) = std::fs::read(path).ok().and_then(|d| serde_json::from_slice(&d).ok()) {
                running.closed_tabs = closed;
            }
        }
        if let Some(splash) = &mut running.splash {
            splash.set_status(t("Otevírám taby…"));
            running
                .offscreen_ctx
                .make_current()
                .expect("Nepodařilo se aktivovat offscreen GL kontext");
        }
        // Po spuštění podle nastavení: obnovit taby z minula, nebo otevřít pohled
        // s domovskými stránkami.
        let opened = match running.settings.startup {
            Startup::Restore => Session::load().is_some_and(|session| running.restore_session(session)),
            Startup::StartPage(view) => running.open_start_page(view),
            Startup::View(view) => running.open_start_view(view),
        };
        if !opened {
            let home = running.home_url(DEFAULT_PROFILE);
            running.open_tab(Engine::Servo, home, DEFAULT_PROFILE);
            running.activate(0);
        }
        // Adresy z příkazové řádky tohoto spuštění (odkaz, soubor HTML).
        running.handle_instance_requests();

        *self = App::Running(Box::new(running));
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        if let App::Running(state) = self {
            match event {
                UserEvent::WakeServo => {
                    state.servo.spin();
                },
                UserEvent::ServoHost => {
                    state.servo_hosts.process();
                    state.window.request_redraw();
                },
                UserEvent::Downloads | UserEvent::WakeCef => state.window.request_redraw(),
                UserEvent::Instance => state.handle_instance_requests(),
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let App::Running(state) = self {
            // CEF potřebuje pravidelně dostat čas na svou práci (Linux). Na Windows běží
            // na vlastním vlákně a o překreslení si řekne sám (`UserEvent::WakeCef`).
            let wait = match state.cef.as_ref() {
                Some(cef) if !cfg!(windows) => {
                    cef.pump();
                    CEF_PUMP_INTERVAL
                },
                _ => Duration::from_secs(1),
            };
            // Úvodní okno: doba se počítá od chvíle, kdy běží smyčka; pak ho zavřeme.
            if let Some(splash) = &mut state.splash {
                splash.start_timer();
            }
            state.close_splash_if_due();
            let wait = match &state.splash {
                Some(splash) => wait.min(splash.remaining().max(Duration::from_millis(10))),
                None => wait,
            };
            // Probudit se nejpozději na začátku další sekundy (hodiny se sekundami).
            let to_next_second =
                Duration::from_millis(1000 - u64::from(chrono::Local::now().timestamp_subsec_millis().min(999)) + 5);
            let wait = wait.min(to_next_second);
            event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + wait));
            // Zapamatované přiblížení webů (uloží se chvíli po poslední změně).
            state.site_zoom.save_if_due(&state.profiles, false);
            state.history.save_if_due(&state.profiles, false);
            state.notes.save_if_due(&state.profiles, false);
            // Uspávání neaktivních tabů – stačí kontrolovat jednou za čas.
            if state.last_sleep_check.elapsed() >= Duration::from_secs(20) {
                state.last_sleep_check = Instant::now();
                state.sleep_idle_tabs();
            }
            // Hodiny ve stavovém řádku: překreslit, když se změní jejich text.
            // Během úvodního okna ne: `clock_text` se nastavuje až v `redraw()`, který se
            // zatím nevolá – text by se lišil pořád a smyčka by se točila naprázdno.
            if state.splash.is_none()
                && state.settings.show_status_bar
                && state.clock_text != settings::clock_text(&state.settings)
            {
                state.window.request_redraw();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let App::Running(state) = self else {
            return;
        };
        // Úvodní okno jen překreslujeme, jiné události se ho netýkají.
        if let Some(splash) = state.splash.as_mut().filter(|s| s.id() == id) {
            if matches!(event, WindowEvent::RedrawRequested) {
                splash.draw();
                let _ = state.offscreen_ctx.make_current();
            }
            return;
        }
        // Hlavní okno během úvodního okna: překreslení zahodíme hned, bez `servo.spin()`.
        // Jinak vznikla smyčka naprázdno: spin → Servo hlásí nový snímek → request_redraw
        // → RedrawRequested → spin…, desítky tisíc kol za sekundu. Servo se mezitím
        // točí přes `UserEvent::WakeServo`; po zavření úvodního okna `close_splash_if_due`
        // samo požádá o překreslení.
        if state.splash.is_some() && matches!(event, WindowEvent::RedrawRequested) {
            state.close_splash_if_due();
            if state.splash.is_some() {
                return;
            }
        }
        state.servo.spin();

        match &event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
                return;
            },
            WindowEvent::Resized(size) => {
                // Při minimalizaci může přijít nulová velikost – tu Servo nepřijme.
                if size.width > 0 && size.height > 0 {
                    state.window_ctx.resize(*size);
                    state.window.request_redraw();
                    // Pamatujeme si jen velikost nemaximalizovaného okna.
                    if !state.window.is_maximized() && !state.window.is_minimized().unwrap_or(false) {
                        let logical = size.to_logical::<f64>(state.window.scale_factor());
                        state.window_state.remember_size(logical);
                    }
                }
            },
            WindowEvent::RedrawRequested => {
                // Hlavní okno se poprvé vykreslí až po zavření úvodního okna.
                state.close_splash_if_due();
                if state.splash.is_some() {
                    return;
                }
                state.redraw();
                if state.exit_requested {
                    event_loop.exit();
                }
                return;
            },
            _ => {},
        }

        if let WindowEvent::ModifiersChanged(modifiers) = &event {
            state.modifiers = modifiers.state();
        }

        // Nejdřív událost dostane egui (taby, adresní řádek…).
        let response = state.egui.on_window_event(&state.window, &event);
        if response.repaint {
            state.window.request_redraw();
        }

        // Myš posíláme do stránky v aktivním tabu. `response.consumed` tu nepoužíváme:
        // egui hlásí „spotřebováno“ pro celou svou plochu včetně CentralPanelu, ve kterém
        // je stránka. Zda je kurzor opravdu nad stránkou, hlídá každé jádro samo.
        let origin = state.webview_origin_px;
        // Klávesnice jde do stránky, jen když v egui nic nemá fokus (adresní řádek…).
        let egui_wants_keys = state.egui.egui_ctx.egui_wants_keyboard_input();
        let modifiers = state.modifiers;
        // Ctrl+kolečko přibližuje stránku (do stránky se kolečko nepošle).
        if let WindowEvent::MouseWheel { delta, .. } = &event {
            if modifiers.control_key() && !egui_wants_keys {
                let up = match delta {
                    MouseScrollDelta::LineDelta(_, y) => *y > 0.0,
                    MouseScrollDelta::PixelDelta(p) => p.y > 0.0,
                };
                state.zoom_active(if up { chrome::ZoomAction::In } else { chrome::ZoomAction::Out });
                return;
            }
        }
        if let Some(tab) = state.tabs.get_mut(state.active) {
            // Když je otevřené menu, seznam nebo dialog stránky, vstup patří jemu.
            // Puštění tlačítka myši ale stránka dostat musí, ať v ní „nevisí“.
            if tab.ui.is_some() {
                if let WindowEvent::MouseInput {
                    state: ElementState::Released,
                    button,
                    ..
                } = event
                {
                    tab.mouse_button(button, ElementState::Released);
                }
                return;
            }
            // Nabídka hesel u pole (krok89) leží nad stránkou – klik a kolečko nad ní do
            // stránky nepatří (jinak by se zaškrtlo, co je pod ní). Puštění tlačítka ano.
            let over_password_popup = state
                .egui
                .egui_ctx
                .pointer_latest_pos()
                .is_some_and(passwords::popup_contains);
            if over_password_popup {
                match event {
                    WindowEvent::MouseInput {
                        state: ElementState::Pressed,
                        ..
                    }
                    | WindowEvent::MouseWheel { .. } => return,
                    _ => {},
                }
            }
            match event {
                WindowEvent::CursorMoved { position, .. } => tab.mouse_move(position, origin),
                WindowEvent::MouseInput {
                    state: button_state,
                    button,
                    ..
                } => tab.mouse_button(button, button_state),
                WindowEvent::MouseWheel { delta, .. } => tab.mouse_wheel(delta),
                WindowEvent::KeyboardInput { event, .. } if !egui_wants_keys => {
                    tab.key_event(&event, modifiers)
                },
                _ => {},
            }
        }
    }
}

impl Running {
    /// Přepne na tab `index`. Stránky v ostatních tabech se skryjí.
    fn activate(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        // Tab, který přestává být aktivní, si pořídí náhled a zapamatuje čas (uspávání).
        // (Jen tab, který byl opravdu vidět – po zavření aktivního tabu ukazuje
        // `self.active` už na jiný.)
        if index != self.active && self.tabs.get(self.active).map(|t| t.id) == self.shown_tab {
            self.capture_thumbnail(self.active);
        }
        let now = Instant::now();
        if let Some(previous) = self.tabs.get_mut(self.active) {
            previous.last_active = now;
        }
        self.tabs[index].last_active = now;
        // Uspaný tab se probudí: stránka se znovu načte.
        if self.tabs[index].is_sleeping() {
            self.wake_tab(index);
        }
        self.active = index;
        self.shown_tab = Some(self.tabs[index].id);
        for (i, tab) in self.tabs.iter().enumerate() {
            tab.set_active(i == index);
        }
        // Baňka aktivního tabu platí pro jeho instanci Serva (další navigace v tabu).
        let (profile, engine, experimental) = {
            let tab = &self.tabs[index];
            (tab.profile, tab.engine(), tab.experimental)
        };
        if engine == Engine::Servo {
            self.set_servo_experimental(profile, experimental);
        }
        self.window.request_redraw();
    }

    /// Pořídí zmenšený náhled stránky tabu (pro popisek v liště tabů).
    fn capture_thumbnail(&mut self, index: usize) {
        if !self.settings.tab_previews {
            return;
        }
        let Some(tab) = self.tabs.get_mut(index) else { return };
        let frame = match &mut tab.content {
            TabContent::Servo(view) => view.snapshot(),
            TabContent::ServoRemote(view) => view.take_snapshot(),
            TabContent::Cef(view) => view.snapshot(),
            _ => None,
        };
        let Some((w, h, rgba)) = frame else { return };
        let Some(image) = image::RgbaImage::from_raw(w, h, rgba) else { return };
        // Šířka 320 px, výška podle poměru stran (nejvýš 240 px).
        let width = 320.min(w);
        let height = ((h as f32 * width as f32 / w as f32) as u32).clamp(1, 240);
        let small = image::imageops::thumbnail(&image, width, height);
        let size = [small.width() as usize, small.height() as usize];
        let color = egui::ColorImage::from_rgba_unmultiplied(size, small.as_raw());
        let name = format!("telson-tab-preview-{}", tab.id);
        tab.thumbnail = Some(self.egui.egui_ctx.load_texture(name, color, egui::TextureOptions::LINEAR));
    }

    /// Pozastavení / zrušení / odebrání stahování.
    fn download_action(&mut self, action: downloads::DownloadAction) {
        use downloads::DownloadAction;
        let command = |id: u64| {
            self.downloads
                .items
                .iter()
                .find(|d| d.id == id)
                .and_then(|d| d.cef_id.map(|c| (c, d.engine)))
        };
        match action {
            DownloadAction::Pause(id) | DownloadAction::Resume(id) | DownloadAction::Cancel(id) => {
                let Some((cef_id, engine)) = command(id) else { return };
                let (pause, cancel, cef_command) = match action {
                    DownloadAction::Pause(_) => (Some(true), false, cef_tab::DownloadCommand::Pause),
                    DownloadAction::Resume(_) => (Some(false), false, cef_tab::DownloadCommand::Resume),
                    _ => (None, true, cef_tab::DownloadCommand::Cancel),
                };
                match engine {
                    Engine::Blink => cef_tab::control_download(cef_id, cef_command),
                    Engine::Servo => downloads::control_http(cef_id, pause, cancel),
                }
            },
            DownloadAction::Remove(id) => {
                self.downloads.remove(id);
                self.downloads.save(&self.profiles);
            },
            DownloadAction::Retry(id) => {
                let Some(item) = self.downloads.items.iter().find(|d| d.id == id && !d.is_active()).cloned() else {
                    return;
                };
                // Blink: znovu přes tab stejného profilu s Blinkem (jeho přihlášení a cookies).
                let cef_view = (item.engine == Engine::Blink)
                    .then(|| {
                        self.tabs.iter().find_map(|t| match &t.content {
                            TabContent::Cef(view) if t.profile == item.profile => Some(view),
                            _ => None,
                        })
                    })
                    .flatten();
                // Nové stahování nahradí starou položku seznamu.
                self.downloads.remove(id);
                match (cef_view, Url::parse(&item.url)) {
                    (Some(view), Ok(url)) => view.start_download(&url),
                    _ => {
                        // Telson stahuje sám: do stejného souboru; nepovedené Servo naváže.
                        let known = !item.path.as_os_str().is_empty();
                        let target = known.then(|| item.path.clone());
                        let resume = if known
                            && item.engine == Engine::Servo
                            && item.state == downloads::DownloadState::Failed
                        {
                            std::fs::metadata(&item.path).map(|m| m.len()).unwrap_or(0)
                        } else {
                            0
                        };
                        downloads::retry_http(item.url.clone(), item.profile, target, resume);
                    },
                }
                self.downloads.save(&self.profiles);
            },
            DownloadAction::ClearFinished => {
                self.downloads.clear_finished();
                self.downloads.save(&self.profiles);
            },
        }
        self.window.request_redraw();
    }

    /// Přiblíží / oddálí stránku aktivního tabu.
    fn zoom_active(&mut self, action: chrome::ZoomAction) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if tab.content.is_internal() {
            return;
        }
        tab.zoom = match action {
            chrome::ZoomAction::In => settings::zoom_step(tab.zoom, true),
            chrome::ZoomAction::Out => settings::zoom_step(tab.zoom, false),
            chrome::ZoomAction::Reset => 1.0,
        };
        tab.sync_zoom();
        // Zapamatovat pro web (v profilu tabu).
        if let Some(host) = tab.url().and_then(|u| u.host_str().map(str::to_string)) {
            let (profile, zoom) = (tab.profile, tab.zoom);
            tab.zoom_host = Some(host.clone());
            let default = self.settings.default_zoom;
            self.site_zoom.set(profile, &host, zoom, default);
            if !self.profiles.get(profile).is_some_and(|p| p.temporary) {
                self.site_zoom.save_later();
            }
        }
        self.window.request_redraw();
    }

    /// Probudí uspaný tab – vytvoří stránku znovu ve stejném jádře a profilu.
    fn wake_tab(&mut self, index: usize) {
        let Some(tab) = self.tabs.get(index) else { return };
        let TabContent::Sleeping(sleeping) = &tab.content else { return };
        let (engine, url, profile, experimental) = (sleeping.engine, sleeping.url.clone(), tab.profile, tab.experimental);
        let engine = if engine == Engine::Blink && self.cef.is_none() { Engine::Servo } else { engine };
        match self.create_content(engine, url.clone(), profile, experimental) {
            Some(content) => {
                let tab = &mut self.tabs[index];
                tab.content = content;
                tab.last_url = None;
                tab.location_dirty = false;
                if tab.muted {
                    tab.set_muted(true);
                }
            },
            None => eprintln!("Telson: uspaný tab {url} se nepodařilo probudit."),
        }
    }

    /// Uspí tab: zavře stránku (uvolní paměť), zůstane adresa, titulek a jádro.
    fn sleep_tab(&mut self, index: usize) {
        if index == self.active {
            return;
        }
        let Some(tab) = self.tabs.get(index) else { return };
        if tab.is_sleeping() || tab.content.is_internal() {
            return;
        }
        let Some(url) = tab.url() else { return };
        let sleeping = SleepingTab {
            url,
            title: tab.title(),
            engine: tab.engine(),
        };
        let tab = &mut self.tabs[index];
        tab.ui = None;
        let old = std::mem::replace(&mut tab.content, TabContent::Sleeping(sleeping));
        self.retire(old);
        self.window.request_redraw();
    }

    /// Uspí taby, které dlouho nebyly aktivní (podle nastavení).
    fn sleep_idle_tabs(&mut self) {
        if !self.settings.sleep_tabs {
            return;
        }
        let limit = Duration::from_secs(u64::from(self.settings.sleep_minutes.max(1)) * 60);
        let idle: Vec<usize> = (0..self.tabs.len())
            .filter(|&i| {
                let tab = &self.tabs[i];
                i != self.active
                    && !tab.is_sleeping()
                    && !tab.content.is_internal()
                    && (self.settings.sleep_pinned || !tab.pinned)
                    && (self.settings.sleep_playing || !tab.audio_playing())
                    && tab.last_active.elapsed() >= limit
            })
            .collect();
        for index in idle {
            self.sleep_tab(index);
        }
    }

    // ---- Stohy tabů ----------------------------------------------------------------------

    /// Indexy tabů stohu (jdou za sebou).
    fn stack_members(&self, stack: u64) -> Vec<usize> {
        (0..self.tabs.len()).filter(|&i| self.tabs[i].stack == Some(stack)).collect()
    }

    /// Aktivuje tab podle ID (po přesunech se indexy mění).
    fn activate_id(&mut self, id: u64) {
        if let Some(index) = self.tabs.iter().position(|t| t.id == id) {
            self.activate(index);
        }
    }

    /// Stohy s méně než dvěma taby se rozpustí; zmizí i stohy bez tabů.
    fn normalize_stacks(&mut self) {
        let mut counts: std::collections::HashMap<u64, usize> = Default::default();
        for tab in &self.tabs {
            if let Some(stack) = tab.stack {
                *counts.entry(stack).or_default() += 1;
            }
        }
        for tab in &mut self.tabs {
            if tab.stack.is_some_and(|s| counts.get(&s).copied().unwrap_or(0) < 2) {
                tab.stack = None;
            }
        }
        self.stacks.retain(|stack| counts.get(&stack.id).copied().unwrap_or(0) >= 2);
    }

    /// Zařadí tab `index` do stohu `stack` (přesune ho za poslední tab stohu).
    fn join_stack(&mut self, index: usize, stack: u64) {
        let Some(tab) = self.tabs.get_mut(index) else { return };
        tab.pinned = false;
        tab.stack = Some(stack);
        let id = tab.id;
        let last = (0..self.tabs.len())
            .filter(|&i| i != index && self.tabs[i].stack == Some(stack))
            .max();
        if let Some(last) = last {
            self.move_tab(index, last + 1);
        }
        let _ = id;
    }

    fn add_to_stack(&mut self, tab: usize, target: usize) {
        if tab == target || tab >= self.tabs.len() || target >= self.tabs.len() {
            return;
        }
        let tab_id = self.tabs[tab].id;
        let stack = match self.tabs[target].stack {
            Some(stack) => stack,
            None => {
                let stack = self.next_stack_id;
                self.next_stack_id += 1;
                self.stacks.push(Stack {
                    id: stack,
                    name: String::new(),
                });
                self.tabs[target].pinned = false;
                self.tabs[target].stack = Some(stack);
                stack
            },
        };
        // Nejdřív ven z dosavadního stohu.
        self.tabs[tab].stack = None;
        self.join_stack(tab, stack);
        self.normalize_stacks();
        self.activate_id(tab_id);
    }

    fn remove_from_stack(&mut self, index: usize) {
        let Some(stack) = self.tabs.get(index).and_then(|t| t.stack) else { return };
        let id = self.tabs[index].id;
        self.tabs[index].stack = None;
        // Hned za stoh, ať zůstane pohromadě.
        if let Some(last) = self.stack_members(stack).into_iter().max() {
            self.move_tab(index, last + 1);
        }
        self.normalize_stacks();
        self.activate_id(id);
    }

    fn unstack(&mut self, stack: u64) {
        for tab in &mut self.tabs {
            if tab.stack == Some(stack) {
                tab.stack = None;
            }
        }
        self.normalize_stacks();
        self.window.request_redraw();
    }

    fn close_stack(&mut self, stack: u64) {
        let ids: Vec<u64> = self.tabs.iter().filter(|t| t.stack == Some(stack)).map(|t| t.id).collect();
        for id in ids {
            if let Some(index) = self.tabs.iter().position(|t| t.id == id) {
                self.close_tab(index);
            }
        }
    }

    /// Přesune celý stoh před tab `to` (`to == počet tabů` → na konec).
    fn move_stack(&mut self, stack: u64, to: usize) {
        let members = self.stack_members(stack);
        let (Some(&first), Some(&last)) = (members.first(), members.last()) else { return };
        let to = to.max(self.pinned_count()).min(self.tabs.len());
        if (first..=last + 1).contains(&to) {
            return;
        }
        let active_id = self.tabs[self.active].id;
        let block: Vec<Tab> = self.tabs.drain(first..=last).collect();
        let position = if to > last { to - block.len() } else { to };
        for (offset, tab) in block.into_iter().enumerate() {
            self.tabs.insert(position + offset, tab);
        }
        self.active = self.tabs.iter().position(|t| t.id == active_id).unwrap_or(0);
        self.window.request_redraw();
    }

    /// Seskupí taby aktuálního pohledu (ne připnuté a ne už ve stohu) podle domény.
    fn stack_by_host(&mut self) {
        let mut groups: Vec<(String, Vec<u64>)> = Vec::new();
        for (index, tab) in self.tabs.iter().enumerate() {
            if !self.is_visible(index) || tab.pinned || tab.stack.is_some() || tab.content.is_internal() {
                continue;
            }
            let Some(host) = tab.url().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
            else {
                continue;
            };
            match groups.iter_mut().find(|(h, _)| *h == host) {
                Some((_, ids)) => ids.push(tab.id),
                None => groups.push((host, vec![tab.id])),
            }
        }
        for (host, ids) in groups.into_iter().filter(|(_, ids)| ids.len() > 1) {
            let first = ids[0];
            for id in &ids[1..] {
                let (Some(tab), Some(target)) = (
                    self.tabs.iter().position(|t| t.id == *id),
                    self.tabs.iter().position(|t| t.id == first),
                ) else {
                    continue;
                };
                self.add_to_stack(tab, target);
            }
            // Stoh dostane název podle domény.
            if let Some(stack) = self.tabs.iter().find(|t| t.id == first).and_then(|t| t.stack) {
                if let Some(entry) = self.stacks.iter_mut().find(|s| s.id == stack) {
                    entry.name = host;
                }
            }
        }
    }

    /// Nově otevřený (poslední) tab přidá do stohu tabu, který ho otevřel – když je to
    /// zapnuté v nastavení.
    fn join_opener_stack(&mut self, opener_stack: Option<u64>) {
        let Some(stack) = opener_stack.filter(|_| self.settings.stack_new_tabs) else { return };
        if !self.stacks.iter().any(|s| s.id == stack) || self.tabs.is_empty() {
            return;
        }
        let index = self.tabs.len() - 1;
        let id = self.tabs[index].id;
        self.join_stack(index, stack);
        self.activate_id(id);
    }

    /// Tab vložený doprostřed stohu (znovu otevřený…) patří do toho stohu.
    fn fix_stack_at(&mut self, position: usize) {
        if position == 0 || position + 1 >= self.tabs.len() {
            return;
        }
        let left = self.tabs[position - 1].stack;
        if left.is_some() && left == self.tabs[position + 1].stack {
            self.tabs[position].stack = left;
            self.tabs[position].pinned = false;
        }
    }

    /// Počet připnutých tabů (jsou vždy na začátku seznamu).
    fn pinned_count(&self) -> usize {
        self.tabs.iter().filter(|t| t.pinned).count()
    }

    /// Připne / odepne tab a přesune ho na hranici připnutých tabů.
    fn toggle_pin(&mut self, index: usize) {
        let Some(tab) = self.tabs.get(index) else { return };
        let pin = !tab.pinned;
        let id = tab.id;
        // Připnutý tab nemůže být ve stohu.
        if pin && tab.stack.is_some() {
            self.remove_from_stack(index);
        }
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else { return };
        let boundary = self.pinned_count();
        self.tabs[index].pinned = pin;
        // Připnutý na konec připnutých, odepnutý hned za ně.
        // (`to` = vložit před tab na indexu – před první nepřipnutý.)
        let _ = pin;
        self.move_tab(index, boundary);
        if let Some(index) = self.tabs.iter().position(|t| t.id == id) {
            self.activate(index);
        }
        self.window.request_redraw();
    }

    /// Uloží zavřené taby (když se mají pamatovat i po restartu).
    fn save_closed_tabs(&self) {
        let path = crate::profiles::data_dir().join("zavrene-taby.json");
        if !self.settings.remember_closed {
            let _ = std::fs::remove_file(path);
            return;
        }
        let persistent: Vec<&(SessionTab, usize)> = self
            .closed_tabs
            .iter()
            .filter(|(tab, _)| self.profiles.get(tab.profile).is_some_and(|p| !p.temporary))
            .collect();
        if let Ok(data) = serde_json::to_vec_pretty(&persistent) {
            let _ = std::fs::write(path, data);
        }
    }

    /// Zapne/vypne experimentální funkce v instanci Serva profilu.
    fn set_servo_experimental(&mut self, profile: u64, enabled: bool) {
        if profile == DEFAULT_PROFILE {
            if self.local_experimental != enabled {
                self.local_experimental = enabled;
                self.servo.set_experimental(enabled);
            }
        } else {
            self.servo_hosts.set_experimental(profile, enabled);
        }
    }

    fn new_tab_id(&mut self) -> u64 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        id
    }

    fn push_tab(&mut self, content: TabContent, profile: u64, experimental: bool) {
        let id = self.new_tab_id();
        let mut tab = Tab::new(id, profile, content);
        tab.experimental = experimental;
        tab.zoom = self.settings.default_zoom;
        self.tabs.push(tab);
        // Tab v profilu mimo aktuální pohled (výjimka z „jiného profilu“) by nebyl vidět –
        // přepneme na všechny profily.
        if !self.profiles.view_contains(self.view, profile) {
            self.view = View::All;
        }
        self.activate(self.tabs.len() - 1);
    }

    /// Je tab vidět v aktuálním pohledu?
    fn is_visible(&self, index: usize) -> bool {
        self.tabs
            .get(index)
            .is_some_and(|tab| self.profiles.view_contains(self.view, tab.profile))
    }

    /// Přepne pohled (všechny profily / profil / skupina). Taby ostatních profilů běží
    /// dál na pozadí.
    fn set_view(&mut self, view: View) {
        self.view = if self.profiles.view_exists(view) { view } else { View::All };
        if self.is_visible(self.active) {
            self.window.request_redraw();
            return;
        }
        match (0..self.tabs.len()).find(|&i| self.is_visible(i)) {
            Some(index) => self.activate(index),
            // V pohledu zatím žádný tab není – otevřeme nový.
            None => {
                let profile = self.profiles.view_primary_profile(self.view);
                let home = self.home_url(profile);
                self.open_tab(Engine::Servo, home, profile);
            },
        }
    }

    /// Vytvoří stránku v daném jádře a profilu. U Serva nejdřív nastaví baňku –
    /// experimentální funkce se uplatní při načítání stránky.
    fn create_content(
        &mut self,
        engine: Engine,
        url: Url,
        profile: u64,
        experimental: bool,
    ) -> Option<TabContent> {
        if startpage::is_start_page(&url) {
            return Some(TabContent::Start(engine));
        }
        if let Some(page) = SettingsPage::from_url(&url) {
            return Some(TabContent::Settings(page));
        }
        if engine == Engine::Servo {
            self.set_servo_experimental(profile, experimental);
        }
        match engine {
            // Výchozí profil běží v tomto procesu, ostatní každý ve vlastním.
            Engine::Servo if profile == DEFAULT_PROFILE => {
                Some(TabContent::Servo(self.servo.open(url)))
            },
            Engine::Servo => {
                let profile = self.profiles.get(profile)?;
                let scale = self.window.scale_factor() as f32;
                self.servo_hosts
                    .open(profile, url, scale)
                    .map(TabContent::ServoRemote)
            },
            Engine::Blink => {
                let cef = self.cef.as_ref()?;
                let profile = self.profiles.get(profile)?;
                cef.open(&url, self.window.clone(), profile).map(TabContent::Cef)
            },
        }
    }

    /// Otevře nový tab se zvoleným jádrem a profilem a přepne na něj.
    // ---- Okna (profily, nastavení, záložky) -------------------------------------------------

    fn open_panels(&self) -> Vec<Panel> {
        let mut open = Vec::new();
        if self.bookmark_ui.editing.is_some() {
            open.push(Panel::BookmarkEdit);
        }
        if self.show_about {
            open.push(Panel::About);
        }
        open
    }

    fn close_panel(&mut self, panel: Panel) {
        match panel {
            Panel::BookmarkEdit => self.bookmark_ui.editing = None,
            Panel::About => self.show_about = false,
        }
    }

    /// Otevřené smí být jen jedno okno – nově otevřené zavře to předchozí.
    fn keep_one_panel_open(&mut self) {
        let open = self.open_panels();
        if open.len() > 1 {
            let keep = open
                .iter()
                .find(|panel| !self.last_panels.contains(panel))
                .or(open.last())
                .copied();
            for panel in open {
                if Some(panel) != keep {
                    self.close_panel(panel);
                }
            }
            self.window.request_redraw();
        }
        self.last_panels = self.open_panels();
    }

    /// Vyhledávač profilu (šablona s `%s`): vlastní, jinak z nastavení.
    fn search_template(&self, profile: u64) -> String {
        self.profiles
            .get(profile)
            .map(|p| p.search.trim().to_string())
            .filter(|search| !search.is_empty())
            .unwrap_or_else(|| self.settings.search.clone())
    }

    /// Domovská stránka profilu: vlastní, jinak z nastavení, jinak servo.org.
    fn home_url(&self, profile: u64) -> Url {
        let own = self
            .profiles
            .get(profile)
            .map(|p| p.home_page.trim())
            .filter(|page| !page.is_empty());
        let global = Some(self.settings.home_page.trim()).filter(|page| !page.is_empty());
        own.or(global)
            .and_then(parse_location)
            .unwrap_or_else(|| Url::parse(START_URL).expect("platná URL"))
    }

    /// Po spuštění: otevře startovací stránku pohledu a přepne na něj.
    fn open_start_page(&mut self, view: View) -> bool {
        if !self.profiles.view_exists(view) {
            return false;
        }
        let profile = self.profiles.view_primary_profile(view);
        let url = Url::parse(startpage::START_PAGE_URL).expect("platná URL");
        if !self.open_tab(Engine::Servo, url, profile) {
            return false;
        }
        self.set_view(view);
        true
    }

    /// Po spuštění: otevře domovské stránky profilů pohledu a přepne na něj.
    fn open_start_view(&mut self, view: View) -> bool {
        if !self.profiles.view_exists(view) {
            return false;
        }
        let members: Vec<u64> = match view {
            View::All => vec![DEFAULT_PROFILE],
            View::Profile(id) => vec![id],
            View::Group(id) => self.profiles.group(id).map(|g| g.members.clone()).unwrap_or_default(),
        };
        let mut start_page_open = false;
        for profile in members {
            let home = self.home_url(profile);
            // Startovací stránka je jedna pro celý pohled – stačí jednou.
            if startpage::is_start_page(&home) {
                if start_page_open {
                    continue;
                }
                start_page_open = true;
            }
            self.open_tab(Engine::Servo, home, profile);
        }
        if self.tabs.is_empty() {
            return false;
        }
        self.activate(0);
        self.set_view(view);
        true
    }

    /// Otevře nastavení na stránce `page` – v už otevřeném tabu s nastavením, jinak
    /// v novém (v profilu aktivního tabu).
    fn open_settings(&mut self, page: SettingsPage) {
        let active_profile = self.tabs.get(self.active).map(|t| t.profile).unwrap_or(DEFAULT_PROFILE);
        if let Some(index) = self
            .tabs
            .iter()
            .position(|tab| matches!(tab.content, TabContent::Settings(_)))
        {
            let tab = &mut self.tabs[index];
            tab.content = TabContent::Settings(page);
            // Tab mimo pohled „přestěhujeme“ do profilu aktivního tabu, ať je vidět.
            if !self.profiles.view_contains(self.view, tab.profile) {
                tab.profile = active_profile;
            }
            self.activate(index);
        } else {
            self.push_tab(TabContent::Settings(page), active_profile, false);
        }
    }

    /// Historie: nová adresa v tabu = návštěva; titulek se doplní, až se stránka načte.
    fn record_history(&mut self) {
        if !self.settings.history_enabled {
            return;
        }
        for tab in &mut self.tabs {
            if !matches!(
                tab.content,
                TabContent::Servo(_) | TabContent::ServoRemote(_) | TabContent::Cef(_)
            ) {
                continue;
            }
            let Some(url) = tab.url() else { continue };
            let loading = tab.is_loading();
            if tab.history_url.as_ref() != Some(&url) {
                let title = if loading { String::new() } else { tab.title() };
                self.history.visit(tab.profile, &url, &title, tab.engine());
                tab.history_url = Some(url);
            } else if !loading {
                self.history.update_title(tab.profile, &url, &tab.title());
            }
        }
    }

    /// Zavře úvodní okno, když uplynula jeho nejkratší doba, a vykreslí hlavní okno.
    /// Žádosti dalších spuštění Telsonu (a adresy z vlastní příkazové řádky): adresy
    /// otevře v nových tabech (Servo, profil aktivního tabu), bez adres jen vytáhne okno
    /// do popředí.
    fn handle_instance_requests(&mut self) {
        let requests = instance::take_pending();
        if requests.is_empty() {
            return;
        }
        let profile = self.tabs.get(self.active).map_or(DEFAULT_PROFILE, |tab| tab.profile);
        let mut from_other = false;
        let mut token = None;
        for request in requests {
            from_other |= request.urls.is_empty();
            token = request.activation_token.or(token);
            for url in &request.urls {
                if let Ok(url) = Url::parse(url) {
                    self.open_tab(Engine::Servo, url, profile);
                    from_other = true;
                }
            }
        }
        // Při vlastním spuštění se okno ukáže samo po úvodním okně.
        if from_other && self.splash.is_none() {
            self.window.set_minimized(false);
            self.window.set_visible(true);
            instance::activate(&self.window, token.as_deref());
        }
        self.window.request_redraw();
    }

    fn close_splash_if_due(&mut self) {
        if self.splash.as_ref().is_none_or(|s| !s.remaining().is_zero()) {
            return;
        }
        if let Some(splash) = self.splash.take() {
            splash.close();
            let _ = self.offscreen_ctx.make_current();
            self.window.set_visible(true);
            self.window.request_redraw();
            self.window.focus_window();
        }
    }

    /// Otevře nový tab (bez baňky). Vrací `false`, když se stránku nepodařilo vytvořit.
    fn open_tab(&mut self, engine: Engine, url: Url, profile: u64) -> bool {
        self.open_tab_ex(engine, url, profile, false)
    }

    /// Otevře nový tab s baňkou podle `experimental`.
    fn open_tab_ex(&mut self, engine: Engine, url: Url, profile: u64, experimental: bool) -> bool {
        match self.create_content(engine, url.clone(), profile, experimental) {
            Some(content) => {
                self.push_tab(content, profile, experimental);
                true
            },
            None => {
                eprintln!("Telson: tab {url} se nepodařilo otevřít.");
                false
            },
        }
    }

    // ---- Relace (obnova tabů po spuštění) -------------------------------------------------

    /// Současný stav tabů pro uložení. Taby dočasných profilů vynecháme.
    fn session_snapshot(&self) -> Session {
        let mut session = Session {
            view: Some(self.view),
            ..Default::default()
        };
        for (index, tab) in self.tabs.iter().enumerate() {
            let persistent = self.profiles.get(tab.profile).is_some_and(|p| !p.temporary);
            let url = tab
                .url()
                .map(|u| u.to_string())
                .unwrap_or_else(|| tab.location.clone());
            if !persistent || url.trim().is_empty() {
                continue;
            }
            if index == self.active {
                session.active = session.tabs.len();
            }
            session.tabs.push(SessionTab {
                url,
                profile: tab.profile,
                engine: tab.engine(),
                experimental: tab.experimental,
                pinned: tab.pinned,
                title: tab.title(),
                stack: tab.stack,
            });
        }
        session.stacks = self.stacks.iter().map(|s| (s.id, s.name.clone())).collect();
        session
    }

    /// Uloží relaci, pokud se od minula změnila.
    fn save_session_if_changed(&mut self) {
        let session = self.session_snapshot();
        if self.saved_session.as_ref() != Some(&session) {
            session.save();
            self.saved_session = Some(session);
        }
    }

    /// Otevře taby z uložené relace. Vrací `false`, když se žádný neotevřel.
    fn restore_session(&mut self, session: Session) -> bool {
        let mut active = None;
        for (index, saved) in session.tabs.iter().enumerate() {
            // Profil mezitím smazaný → tab vynecháme.
            if self.profiles.get(saved.profile).is_none() {
                continue;
            }
            let Ok(url) = Url::parse(&saved.url) else { continue };
            let engine = if saved.engine == Engine::Blink && self.cef.is_none() {
                Engine::Servo
            } else {
                saved.engine
            };
            // Postupné načítání: ostatní taby než aktivní se obnoví uspané a načtou se
            // až při přepnutí na ně.
            let lazy = self.settings.lazy_restore && index != session.active && !startpage::is_start_page(&url)
                && SettingsPage::from_url(&url).is_none();
            let opened = if lazy {
                let title = if saved.title.trim().is_empty() { saved.url.clone() } else { saved.title.clone() };
                let content = TabContent::Sleeping(SleepingTab { url, title, engine });
                let id = self.new_tab_id();
                let mut tab = Tab::new(id, saved.profile, content);
                tab.experimental = saved.experimental;
                self.tabs.push(tab);
                true
            } else {
                self.open_tab_ex(engine, url, saved.profile, saved.experimental)
            };
            if opened {
                if let Some(tab) = self.tabs.last_mut() {
                    tab.pinned = saved.pinned;
                    tab.stack = saved.stack;
                }
                if index == session.active {
                    active = Some(self.tabs.len() - 1);
                }
            }
        }
        if self.tabs.is_empty() {
            return false;
        }
        // Stohy z relace.
        self.stacks = session
            .stacks
            .iter()
            .map(|(id, name)| Stack {
                id: *id,
                name: name.clone(),
            })
            .collect();
        self.next_stack_id = self.stacks.iter().map(|s| s.id + 1).max().unwrap_or(1);
        self.normalize_stacks();
        self.activate(active.unwrap_or(0));
        self.set_view(session.view.unwrap_or(View::All));
        true
    }

    /// Přesune tab `from` před tab `to` (`to == počet tabů` → na konec). Aktivní tab
    /// zůstane aktivní.
    fn move_tab(&mut self, from: usize, to: usize) {
        if from >= self.tabs.len() || to > self.tabs.len() {
            return;
        }
        // Připnuté taby zůstávají vlevo, ostatní za nimi.
        let pinned_others = self.tabs.iter().enumerate().filter(|(i, t)| *i != from && t.pinned).count();
        let to = if self.tabs[from].pinned {
            // mezi připnutými (ty jsou na indexech 0..=pinned_others)
            to.min(pinned_others + 1)
        } else {
            to.max(pinned_others)
        };
        if to == from || to == from + 1 {
            return;
        }
        let active_id = self.tabs[self.active].id;
        let tab = self.tabs.remove(from);
        let position = if to > from { to - 1 } else { to };
        self.tabs.insert(position, tab);
        self.active = self.tabs.iter().position(|t| t.id == active_id).unwrap_or(0);
        self.window.request_redraw();
    }

    /// Zavře taby aktuálního pohledu, pro které `close(index, keep)` vrátí `true`
    /// (`keep` = tab, ze kterého se akce vyvolala). Ten se pak aktivuje.
    fn close_tabs_where(&mut self, keep: usize, close: impl Fn(usize, usize) -> bool) {
        let Some(keep_id) = self.tabs.get(keep).map(|t| t.id) else { return };
        let ids: Vec<u64> = (0..self.tabs.len())
            .filter(|&i| self.is_visible(i) && !self.tabs[i].pinned && close(i, keep))
            .map(|i| self.tabs[i].id)
            .collect();
        for id in ids {
            if let Some(index) = self.tabs.iter().position(|t| t.id == id) {
                self.close_tab(index);
            }
        }
        if let Some(index) = self.tabs.iter().position(|t| t.id == keep_id) {
            self.activate(index);
        }
    }

    /// Otevře stejnou stránku (profil, jádro, baňka) v novém tabu hned vedle.
    fn duplicate_tab(&mut self, index: usize) {
        let Some(tab) = self.tabs.get(index) else { return };
        let Some(url) = tab.url() else { return };
        let (engine, profile, experimental, stack) = (tab.engine(), tab.profile, tab.experimental, tab.stack);
        if self.open_tab_ex(engine, url, profile, experimental) {
            let new = self.tabs.len() - 1;
            self.move_tab(new, index + 1);
            // Duplikát zůstane ve stejném stohu.
            if let Some(tab) = self.tabs.get_mut(index + 1) {
                tab.stack = stack;
            }
        }
    }

    /// Znovu otevře naposledy zavřený tab na jeho původním místě.
    fn reopen_closed_tab(&mut self) {
        self.reopen_closed_tab_inner();
        self.save_closed_tabs();
    }

    fn reopen_closed_tab_inner(&mut self) {
        while let Some((saved, position)) = self.closed_tabs.pop() {
            // Profil mezitím smazaný → zkusíme další.
            if self.profiles.get(saved.profile).is_none() {
                continue;
            }
            let Ok(url) = Url::parse(&saved.url) else { continue };
            let engine = if saved.engine == Engine::Blink && self.cef.is_none() {
                Engine::Servo
            } else {
                saved.engine
            };
            if self.open_tab_ex(engine, url, saved.profile, saved.experimental) {
                let new = self.tabs.len() - 1;
                let id = self.tabs[new].id;
                self.move_tab(new, position.min(new));
                if let Some(index) = self.tabs.iter().position(|t| t.id == id) {
                    self.fix_stack_at(index);
                }
            }
            return;
        }
    }

    /// Odloží obsah tabu k zahození na začátek dalšího snímku a požádá o překreslení.
    fn retire(&mut self, content: TabContent) {
        self.retired.push(content);
        self.window.request_redraw();
    }

    /// Zahodí odložený obsah tabů – volat jen s aktivním GL kontextem Serva.
    fn drop_retired(&mut self) {
        if self.retired.is_empty() {
            return;
        }
        for content in std::mem::take(&mut self.retired) {
            for id in content.texture_ids() {
                self.egui.painter.free_texture(id);
            }
            let _ = self.offscreen_ctx.make_current();
            drop(content);
        }
        let _ = self.offscreen_ctx.make_current();
    }

    fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        // Zapamatujeme si ho pro „Znovu otevřít zavřený tab“.
        {
            let tab = &self.tabs[index];
            if let Some(url) = tab.url() {
                let saved = SessionTab {
                    url: url.to_string(),
                    profile: tab.profile,
                    engine: tab.engine(),
                    experimental: tab.experimental,
                    pinned: false,
                    title: tab.title(),
                    stack: None,
                };
                self.closed_tabs.push((saved, index));
                if self.closed_tabs.len() > MAX_CLOSED_TABS {
                    self.closed_tabs.remove(0);
                }
                self.save_closed_tabs();
            }
        }
        // Zahozením stránky ji jádro zavře (Servo: poslední WebView, CEF: close_browser).
        let tab = self.tabs.remove(index);
        passwords::forget_tab(tab.id);
        let was_active = index == self.active;
        // Stránku i její textury uvolníme až v příštím snímku (`drop_retired`).
        self.retire(tab.content);
        // Stoh, ve kterém zůstal jediný tab, se rozpustí.
        self.normalize_stacks();

        // Ať v pohledu zůstane aspoň jeden tab.
        if !(0..self.tabs.len()).any(|i| self.is_visible(i)) {
            let profile = self.profiles.view_primary_profile(self.view);
            let home = self.home_url(profile);
            self.open_tab(Engine::Servo, home, profile);
            return;
        }
        let new_active = if !was_active {
            if index < self.active { self.active - 1 } else { self.active }
        } else {
            // Další viditelný tab vpravo, jinak nejbližší vlevo.
            (index..self.tabs.len())
                .find(|&i| self.is_visible(i))
                .or_else(|| (0..index).rev().find(|&i| self.is_visible(i)))
                .unwrap_or(0)
        };
        self.activate(new_active);
    }

    /// Otevře stránku z tabu `index` v druhém jádře. Tab zůstane na svém místě,
    /// stránka se v novém jádře načte znovu (přihlášení ani stav stránky se nepřenáší).
    fn switch_engine(&mut self, index: usize) {
        let Some(tab) = self.tabs.get(index) else { return };
        let Some(url) = tab.url().or_else(|| Url::parse(START_URL).ok()) else {
            return;
        };
        let target = match tab.engine() {
            Engine::Servo => Engine::Blink,
            Engine::Blink => Engine::Servo,
        };
        self.replace_content(index, target, url);
    }

    /// Přepne tab do jiného profilu: stejná stránka, ale s přihlášením a daty profilu
    /// (stránka se znovu načte). Startovací stránka se jen „přestěhuje“.
    fn switch_profile(&mut self, index: usize, profile: u64) {
        let Some(tab) = self.tabs.get_mut(index) else { return };
        if tab.profile == profile || self.profiles.get(profile).is_none() {
            return;
        }
        let old_profile = std::mem::replace(&mut tab.profile, profile);
        if !tab.content.is_internal() {
            let url = tab.url().or_else(|| Url::parse(START_URL).ok());
            let engine = tab.engine();
            let replaced = url.is_some_and(|url| self.replace_content(index, engine, url));
            if !replaced {
                self.tabs[index].profile = old_profile;
                return;
            }
        }
        // Profil mimo aktuální pohled → všechny profily, ať tab nezmizí.
        if !self.profiles.view_contains(self.view, profile) {
            self.view = View::All;
        }
        self.activate(index);
    }

    /// Nahradí obsah tabu `index` novou stránkou (jiné jádro, startovací stránka ↔ web,
    /// jiný profil). Vrací `false`, když se novou stránku nepodařilo vytvořit.
    fn replace_content(&mut self, index: usize, engine: Engine, url: Url) -> bool {
        let Some(tab) = self.tabs.get(index) else { return false };
        let profile = tab.profile;
        let experimental = tab.experimental;
        let Some(new_content) = self.create_content(engine, url.clone(), profile, experimental) else {
            eprintln!("Telson: stránku {url} v tabu nejde otevřít.");
            return false;
        };

        let tab = &mut self.tabs[index];
        let old_content = std::mem::replace(&mut tab.content, new_content);
        if tab.muted {
            tab.set_muted(true);
        }
        tab.location_dirty = false;
        tab.last_url = None;
        tab.ui = None;
        // Stará stránka se zahozením zavře; u CEF uvolníme i její texturu.
        self.retire(old_content);
        self.activate(index);
        true
    }

    /// Převezme od jader nově otevřené a zavřené stránky.
    fn sync_with_engines(&mut self) {
        // Menu, seznamy a dialogy, které chtějí stránky Serva ve výchozím profilu.
        for (id, control) in self.servo.take_controls() {
            for tab in &mut self.tabs {
                if let TabContent::Servo(view) = &mut tab.content {
                    if view.id() == id {
                        view.show_control(control);
                        break;
                    }
                }
            }
        }
        for (id, control_id) in self.servo.take_hidden_controls() {
            for tab in &mut self.tabs {
                if let TabContent::Servo(view) = &mut tab.content {
                    if view.id() == id {
                        view.hide_control(control_id);
                    }
                }
            }
        }
        // Prvky ze všech jader převezmou taby.
        for tab in &mut self.tabs {
            for event in tab.take_control_events() {
                match event {
                    ControlEvent::Show(control) => tab.ui = Some(OpenControl::new(control)),
                    ControlEvent::Hide => tab.ui = None,
                }
            }
        }

        // Servo: odkazy do nového okna už mají hotový WebView.
        // Nový tab zdědí baňku aktivního tabu (stránka vznikla se stejným nastavením).
        let inherited = self.tabs.get(self.active).is_some_and(|tab| tab.experimental);
        // Stoh tabu, ze kterého stránka nový tab otevřela (nový tab se k němu přidá).
        let opener_stack = self.tabs.get(self.active).and_then(|tab| tab.stack);
        for view in self.servo.take_new_views() {
            self.push_tab(TabContent::Servo(view), DEFAULT_PROFILE, inherited);
            self.join_opener_stack(opener_stack);
        }
        // Servo v ostatních profilech: totéž od jejich procesů.
        for (profile, view) in self.servo_hosts.take_new_views() {
            self.push_tab(TabContent::ServoRemote(view), profile, inherited);
            self.join_opener_stack(opener_stack);
        }
        for (profile, id) in self.servo_hosts.take_closed() {
            if let Some(index) = self.tabs.iter().position(|tab| {
                matches!(&tab.content, TabContent::ServoRemote(view) if view.is(profile, id))
            }) {
                self.close_tab(index);
            }
        }
        for closed in self.servo.take_closed() {
            if let Some(index) = self.tabs.iter().position(|tab| {
                matches!(&tab.content, TabContent::Servo(view) if view.is(&closed))
            }) {
                self.close_tab(index);
            }
        }
        // CEF: odkazy do nového okna otevřeme jako nový tab s Blinkem.
        // Nový tab dostane stejný profil jako stránka, která ho otevřela.
        let popups: Vec<(String, u64)> = self
            .tabs
            .iter()
            .filter_map(|tab| match &tab.content {
                TabContent::Cef(view) => Some(
                    view.take_popups()
                        .into_iter()
                        .map(|url| (url, tab.profile))
                        .collect::<Vec<_>>(),
                ),
                _ => None,
            })
            .flatten()
            .collect();
        for (popup, profile) in popups {
            if let Ok(url) = Url::parse(&popup) {
                if self.open_tab(Engine::Blink, url, profile) {
                    self.join_opener_stack(opener_stack);
                }
            }
        }
    }

    fn redraw(&mut self) {
        self.sync_with_engines();
        self.record_history();

        // Ikony stránek (favicony) – Servo hlásí změny, CEF je stahuje sám.
        let ctx = self.egui.egui_ctx.clone();
        // Motiv (krok79): celý prohlížeč; zvýraznění případně barvou profilu aktivního tabu.
        let accent = self
            .settings
            .accent_from_profile
            .then(|| self.tabs.get(self.active).map(|t| t.profile))
            .flatten()
            .filter(|id| *id != profiles::DEFAULT_PROFILE)
            .and_then(|id| self.profiles.get(id))
            .map(|p| p.color32());
        theme::apply(&ctx, &self.settings, accent);
        // Hesla (krok89): zamčení trezoru po nečinnosti, mazání zkopírovaného hesla ze schránky.
        passwords::tick(&ctx, &self.settings);
        let changed = self.servo.take_favicon_changes();
        for tab in &mut self.tabs {
            match &mut tab.content {
                TabContent::Servo(view) if changed.contains(&view.id()) => {
                    view.reload_favicon(&ctx)
                },
                TabContent::ServoRemote(view) => view.update_favicon(&ctx),
                TabContent::Cef(view) => view.update_favicon(&ctx),
                _ => {},
            }
        }
        // Nové ikony stránek do mezipaměti (záložky, zkratky na startovací stránce).
        for tab in &mut self.tabs {
            let rgba = match &mut tab.content {
                TabContent::Servo(view) => view.take_favicon_rgba(),
                TabContent::ServoRemote(view) => view.take_favicon_rgba(),
                TabContent::Cef(view) => view.take_favicon_rgba(),
                TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => None,
            };
            if let (Some((w, h, rgba)), Some(url)) = (rgba, tab.url()) {
                self.favicons.store(&ctx, url.as_str(), w, h, &rgba);
            }
        }
        if self.app_icon.is_none() {
            self.app_icon = image::load_from_memory(ICON_PNG).ok().map(|image| {
                let image = image.into_rgba8();
                let size = [image.width() as usize, image.height() as usize];
                let color = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
                ctx.load_texture("telson-icon", color, Default::default())
            });
        }
        let app_icon_id = self.app_icon.as_ref().map(|t| t.id());
        if self.show_about && self.about_logo.is_none() {
            self.about_logo = splash::load_logo(&ctx);
        }
        let about_logo_id = self.about_logo.as_ref().map(|t| t.id());
        self.clock_text = settings::clock_text(&self.settings);
        let clock_text = self.clock_text.clone();

        self.offscreen_ctx
            .make_current()
            .expect("Nepodařilo se aktivovat GL kontext");
        self.drop_retired();

        // Údaje pro lištu tabů (titulky se čtou mimo egui, ať se nepere o výpůjčky).
        // Jen taby aktuálního pohledu.
        // (index, id, jádro, titulek, favicon, barva profilu – jen u jiného než výchozího,
        //  název profilu)
        #[allow(clippy::type_complexity)]
        let tab_labels: Vec<(usize, u64, Engine, String, Option<egui::TextureId>, Option<egui::Color32>, String)> =
            self.tabs
                .iter()
                .enumerate()
                .filter(|(_, tab)| self.profiles.view_contains(self.view, tab.profile))
                .map(|(index, tab)| {
                    let profile = self.profiles.get(tab.profile);
                    (
                        index,
                        tab.id,
                        tab.engine(),
                        tab.title(),
                        // Uspaný tab nemá stránku – ikonu vezmeme z mezipaměti ikon.
                        tab.favicon().or_else(|| {
                            if tab.is_sleeping() {
                                tab.url().and_then(|url| self.favicons.get(&ctx, url.as_str()))
                            } else {
                                None
                            }
                        }),
                        profile.filter(|p| !p.is_default()).map(|p| p.color32()),
                        profile.map(|p| p.name.clone()).unwrap_or_default(),
                    )
                })
                .collect();
        // Paměť procesů – měříme jen, když je vidět popisek tabu (myš nad tabem), a pak
        // nejvýš jednou za pár sekund. Jinak měření nic nestojí.
        if MEMORY_IN_TAB_TIPS && self.tab_hovered && self.memory_sampled.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
            let pids: Vec<u32> = self.servo_hosts.pids().into_iter().map(|(_, pid)| pid).collect();
            let mut renderers: Vec<u32> = self
                .tabs
                .iter()
                .filter_map(|tab| match &tab.content {
                    TabContent::Cef(view) => view.renderer_pid(),
                    _ => None,
                })
                .collect();
            renderers.sort_unstable();
            renderers.dedup();
            self.memory = memory::sample(&pids, &renderers);
            self.memory_sampled = Some(Instant::now());
            // Servo si paměť stránek změří samo (přibližně) – výsledek přijde později.
            if self.settings.servo_page_memory
                && self.servo_memory_requested.is_none_or(|t| t.elapsed() >= Duration::from_secs(15))
            {
                self.servo_memory_requested = Some(Instant::now());
                self.servo.request_memory();
                self.servo_hosts.request_memory();
            }
        }
        // Popisky tabů: profil, jádro, stav (uspaný / kdy se uspí) a paměť.
        let tab_tips: Vec<String> = {
            let host_pids: std::collections::HashMap<u64, u32> = self.servo_hosts.pids().into_iter().collect();
            let limit = Duration::from_secs(u64::from(self.settings.sleep_minutes.max(1)) * 60);
            tab_labels
                .iter()
                .map(|label| {
                    let index = label.0;
                    let tab = &self.tabs[index];
                    let engine_name = match tab.engine() {
                        Engine::Servo => "Servo",
                        Engine::Blink => "Blink",
                    };
                    let mut tip = tr!("{title}\nProfil: {profile}", title = label.3, profile = label.6);
                    if tab.content.is_internal() {
                        tip.push('\n');
                        tip.push_str(t("Stránka Telsonu"));
                        return tip;
                    }
                    tip.push_str(&tr!(" · Jádro: {engine}", engine = engine_name));
                    if tab.pinned {
                        tip.push('\n');
                        tip.push_str(t("Připnutý tab"));
                    }
                    let state = if tab.is_sleeping() {
                        t("uspaný – nezabírá paměť, načte se po přepnutí").to_string()
                    } else if index == self.active {
                        t("aktivní").to_string()
                    } else if !self.settings.sleep_tabs {
                        t("na pozadí (uspávání je vypnuté)").to_string()
                    } else if tab.pinned && !self.settings.sleep_pinned {
                        t("na pozadí – připnutý tab se neuspí").to_string()
                    } else if tab.audio_playing() && !self.settings.sleep_playing {
                        t("na pozadí – hraje zvuk, neuspí se").to_string()
                    } else {
                        let left = limit.saturating_sub(tab.last_active.elapsed()).as_secs();
                        if left < 60 {
                            t("na pozadí – uspí se za chvíli").to_string()
                        } else {
                            tr!("na pozadí – uspí se za {min} min", min = left.div_ceil(60))
                        }
                    };
                    tip.push('\n');
                    tip.push_str(&tr!("Stav: {state}", state = state));
                    if tab.is_sleeping() {
                        return tip;
                    }
                    match (tab.audio_playing(), tab.muted) {
                        (true, false) => tip.push_str(&format!("\n{}", t("Zvuk: hraje (kliknutím na reproduktor ztlumíš)"))),
                        (true, true) => tip.push_str(&format!("\n{}", t("Zvuk: hraje, ale je ztlumený"))),
                        (false, true) => tip.push_str(&format!("\n{}", t("Zvuk: ztlumený"))),
                        (false, false) => {},
                    }
                    if !MEMORY_IN_TAB_TIPS {
                        return tip;
                    }
                    let memory = &self.memory;
                    // Servo: přibližná paměť stránky z jeho vlastního měření.
                    let page_line = match (&tab.content, tab.url()) {
                        (TabContent::Servo(_), Some(url)) => self.servo.page_memory(&url),
                        (TabContent::ServoRemote(_), Some(url)) => self.servo_hosts.page_memory(tab.profile, &url),
                        _ => None,
                    }
                    .map(|bytes| {
                        tr!("Paměť stránky: ~{size} (JavaScript, DOM, rozložení)", size = memory::format_bytes(bytes))
                    });
                    if let Some(line) = page_line {
                        tip.push('\n');
                        tip.push_str(&line);
                    }
                    let line = match tab.engine() {
                        Engine::Servo if tab.profile == DEFAULT_PROFILE => (memory.main > 0).then(|| {
                            tr!(
                                "Paměť: hlavní proces Telsonu {size} (rozhraní a Servo výchozího profilu)",
                                size = memory::format_bytes(memory.main)
                            )
                        }),
                        Engine::Servo => host_pids
                            .get(&tab.profile)
                            .and_then(|pid| memory.servo_hosts.get(pid))
                            .map(|bytes| {
                                let tabs = self
                                    .tabs
                                    .iter()
                                    .filter(|t| t.profile == tab.profile && matches!(t.content, TabContent::ServoRemote(_)))
                                    .count();
                                tr!("Paměť: proces Serva profilu {size} · tabů v něm: {tabs}", size = memory::format_bytes(*bytes), tabs = tabs)
                            }),
                        Engine::Blink => {
                            // Vlastní proces stránky (jako ve Vivaldi / Chromu), jinak celý Blink.
                            let renderer = match &tab.content {
                                TabContent::Cef(view) => view.renderer_pid(),
                                _ => None,
                            };
                            match renderer.and_then(|pid| memory.renderers.get(&pid).map(|bytes| (pid, *bytes))) {
                                Some((pid, bytes)) => {
                                    let sharing = self
                                        .tabs
                                        .iter()
                                        .filter(|t| matches!(&t.content, TabContent::Cef(v) if v.renderer_pid() == Some(pid)))
                                        .count();
                                    let shared = if sharing > 1 {
                                        tr!(" · proces sdílí tabů: {sharing}", sharing = sharing)
                                    } else {
                                        String::new()
                                    };
                                    Some(tr!(
                                        "Paměť: {size} (proces stránky){shared}\nBlink celkem: {total} ({count} procesů)",
                                        size = memory::format_bytes(bytes),
                                        shared = shared,
                                        total = memory::format_bytes(memory.cef),
                                        count = memory.cef_processes
                                    ))
                                },
                                None => (memory.cef > 0).then(|| {
                                    tr!(
                                        "Paměť: Blink celkem {total} ({count} procesů, sdílí všechny taby Blinku)",
                                        total = memory::format_bytes(memory.cef),
                                        count = memory.cef_processes
                                    )
                                }),
                            }
                        },
                    };
                    if let Some(line) = line {
                        tip.push('\n');
                        tip.push_str(&line);
                    }
                    tip
                })
                .collect()
        };
        // (připnutý, uspaný) – ve stejném pořadí jako `tab_labels`.
        let tab_flags: Vec<(bool, bool)> = tab_labels
            .iter()
            .map(|label| (self.tabs[label.0].pinned, self.tabs[label.0].is_sleeping()))
            .collect();
        // Náhledy tabů (jen u neaktivních, když jsou zapnuté).
        let tab_thumbs: Vec<Option<(egui::TextureId, egui::Vec2)>> = tab_labels
            .iter()
            .map(|label| {
                let tab = &self.tabs[label.0];
                if !self.settings.tab_previews || label.0 == self.active {
                    return None;
                }
                tab.thumbnail.as_ref().map(|t| {
                    let [w, h] = t.size();
                    (t.id(), egui::vec2(w as f32, h as f32))
                })
            })
            .collect();
        // Zvuk tabu: `None` = ikonu neukazovat, `Some(ztlumeno)` = hraje nebo je ztlumený.
        let tab_audio: Vec<Option<bool>> = tab_labels
            .iter()
            .map(|label| {
                let tab = &self.tabs[label.0];
                (tab.muted || tab.audio_playing()).then_some(tab.muted)
            })
            .collect();
        // ---- Stohy tabů ----
        // Všechny taby pohledu (i ve stozích) – seznam tabů, klávesové zkratky, druhá řada.
        let all_labels = tab_labels.clone();
        let all_flags = tab_flags.clone();
        let all_tips = tab_tips.clone();
        let all_audio = tab_audio.clone();
        let all_thumbs = tab_thumbs.clone();
        let stack_of: Vec<Option<u64>> = all_labels.iter().map(|label| self.tabs[label.0].stack).collect();
        let stack_name = |stack: u64| {
            self.stacks
                .iter()
                .find(|s| s.id == stack)
                .map(|s| s.name.trim().to_string())
                .unwrap_or_default()
        };
        // Horní řada: stoh je jeden tab – zastupuje ho aktivní, jinak naposledy aktivní tab stohu.
        // (pozice v `all_*`, stoh a počet jeho tabů, index prvního a posledního tabu)
        let mut top: Vec<usize> = Vec::new();
        let mut top_stack: Vec<Option<(u64, usize)>> = Vec::new();
        let mut top_first: Vec<usize> = Vec::new();
        let mut top_last: Vec<usize> = Vec::new();
        let mut seen_stacks: Vec<u64> = Vec::new();
        for (p, label) in all_labels.iter().enumerate() {
            match stack_of[p] {
                None => {
                    top.push(p);
                    top_stack.push(None);
                    top_first.push(label.0);
                    top_last.push(label.0);
                },
                Some(stack) if !seen_stacks.contains(&stack) => {
                    seen_stacks.push(stack);
                    let members: Vec<usize> = (0..all_labels.len()).filter(|&q| stack_of[q] == Some(stack)).collect();
                    let representative = members
                        .iter()
                        .copied()
                        .max_by_key(|&q| {
                            let index = all_labels[q].0;
                            (index == self.active, self.tabs[index].last_active)
                        })
                        .unwrap_or(p);
                    top.push(representative);
                    top_stack.push(Some((stack, members.len())));
                    top_first.push(members.iter().map(|&q| all_labels[q].0).min().unwrap_or(label.0));
                    top_last.push(members.iter().map(|&q| all_labels[q].0).max().unwrap_or(label.0));
                },
                Some(_) => {},
            }
        }
        let tab_labels: Vec<_> = top
            .iter()
            .zip(&top_stack)
            .map(|(&p, stack)| {
                let mut label = all_labels[p].clone();
                // Stoh s vlastním názvem ukazuje název.
                if let Some((stack, _)) = stack {
                    let name = stack_name(*stack);
                    if !name.is_empty() {
                        label.3 = name;
                    }
                }
                label
            })
            .collect();
        let tab_flags: Vec<(bool, bool)> = top.iter().map(|&p| all_flags[p]).collect();
        let tab_tips: Vec<String> = top
            .iter()
            .zip(&top_stack)
            .map(|(&p, stack)| match stack {
                Some((stack, count)) => {
                    let name = stack_name(*stack);
                    let name = if name.is_empty() { String::new() } else { tr!(" „{name}“", name = name) };
                    format!("{}\n\n{}", tr!("Stoh tabů{name} – tabů: {count}", name = name, count = count), all_tips[p])
                },
                None => all_tips[p].clone(),
            })
            .collect();
        let tab_audio: Vec<Option<bool>> = top.iter().map(|&p| all_audio[p]).collect();
        let tab_thumbs: Vec<Option<(egui::TextureId, egui::Vec2)>> = top.iter().map(|&p| all_thumbs[p]).collect();
        // Druhá řada: taby stohu, ve kterém je aktivní tab.
        let active_stack = self.tabs.get(self.active).and_then(|t| t.stack);
        let stack_row: Vec<usize> = active_stack
            .map(|stack| (0..all_labels.len()).filter(|&q| stack_of[q] == Some(stack)).collect())
            .unwrap_or_default();
        // Kam jde tab přidat do stohu: ostatní položky horní řady (ne připnuté).
        let stack_targets: Vec<(usize, String)> = tab_labels
            .iter()
            .zip(&tab_flags)
            .zip(&top_stack)
            .filter(|((_, flags), _)| !flags.0)
            .map(|((label, _), stack)| {
                let title: String = label.3.chars().take(40).collect();
                match stack {
                    Some((_, count)) => (label.0, format!("{title} (stoh, {count})")),
                    None => (label.0, title),
                }
            })
            .collect();
        let mut stacks_snapshot: Vec<(u64, String)> = self.stacks.iter().map(|s| (s.id, s.name.clone())).collect();
        // Kolik tabů má který profil otevřených (profil s taby nejde smazat).
        let tabs_per_profile: std::collections::HashMap<u64, usize> =
            self.tabs.iter().fold(Default::default(), |mut map, tab| {
                *map.entry(tab.profile).or_default() += 1;
                map
            });
        let active_profile = self.tabs[self.active].profile;
        let current_view = self.view;
        // Vyhledávač profilu aktivního tabu (adresní řádek, startovací stránka).
        let search_template = self.search_template(active_profile);
        let search_label = settings::search_name(&search_template);
        let home_url = self.home_url(active_profile);
        let maximized = self.window.is_maximized();
        let mut menu_action: Option<MenuAction> = None;
        let mut window_action: Option<WindowAction> = None;
        let mut sidebar_click: Option<SidebarPanel> = None;
        let sidebar_open = self.sidebar_panel;
        let mut view_action: Option<View> = None;
        // Přepnout aktivní tab do jiného profilu (štítek profilu v nástrojové liště).
        let mut switch_profile: Option<u64> = None;
        let mut removed_group: Option<u64> = None;
        let active = self.active;
        let cef_available = self.cef.is_some();
        let mut tab_action: Option<TabAction> = None;
        let mut zoom_action: Option<chrome::ZoomAction> = None;
        let mut any_tab_hovered = false;
        let can_reopen = !self.closed_tabs.is_empty();
        // Profil každého tabu (kontextové menu tabu).
        let tab_profiles: std::collections::HashMap<usize, u64> =
            self.tabs.iter().enumerate().map(|(i, t)| (i, t.profile)).collect();
        // Profily pro přesun tabu do jiného profilu (id, název, barva).
        let profile_list: Vec<(u64, String, egui::Color32)> =
            self.profiles.all().iter().map(|p| (p.id, p.name.clone(), p.color32())).collect();

        // Stahování: zprávy od jader (průběh, dokončení).
        downloads::set_directory(self.settings.download_directory());
        // Odkazy ke stažení ze stránek v Servu – stahuje Telson (Servo to neumí).
        for tab in &self.tabs {
            let requests = match &tab.content {
                TabContent::Servo(view) => view.take_download_requests(),
                TabContent::ServoRemote(view) => view.take_download_requests(),
                _ => Vec::new(),
            };
            for url in requests {
                downloads::start_http(url, tab.url().map(|u| u.to_string()), tab.profile);
            }
        }
        // Hesla (krok89): zprávy skriptu ze stránek (fokus v poli, odeslání formuláře).
        for tab in &self.tabs {
            let messages = tab.take_password_messages();
            if !messages.is_empty() {
                let temporary = self.profiles.get(tab.profile).is_some_and(|p| p.temporary);
                passwords::page_messages(tab.id, tab.profile, temporary, tab.url().as_ref(), messages, &self.settings);
            }
        }
        let notify = self.settings.download_notify;
        let notify_on = notify != settings::DownloadNotify::Off;
        self.downloads.notify_start = notify_on && self.settings.download_notify_start;
        self.downloads.notify_done = notify_on && self.settings.download_notify_done;
        let (_, downloads_state_changed) = self.downloads.apply_events();
        if downloads_state_changed {
            self.downloads.save(&self.profiles);
        }
        // Systémová oznámení: vždy v režimu „Systémové“, jinak (volitelně) když okno nemá fokus.
        let system_notices = self.downloads.take_system_notices();
        if !system_notices.is_empty() {
            let send = notify == settings::DownloadNotify::System
                || (notify_on && self.settings.download_notify_system_unfocused && !self.window.has_focus());
            if send {
                for (kind, name) in system_notices {
                    downloads::system_notify(kind, &name);
                }
            }
        }
        let downloads_summary = self.downloads.active_summary();
        let downloads_done = self.downloads.unseen_done;
        let mut download_action: Option<downloads::DownloadAction> = None;
        let mut open_downloads = false;
        // Oznámení „Stahování“ – ukázat panel stahování (ne přepnout).
        let mut reveal_downloads = false;
        let Running {
            window,
            offscreen_ctx,
            egui,
            tabs,
            show_about,
            save_as,
            webview_origin_px,
            profiles,
            bookmarks,
            bookmark_ui,
            history,
            notes,
            settings,
            start_pages,
            favicons,
            stacks,
            downloads,
            site_zoom,
            ..
        } = self;
        let mut start_pages_changed = false;
        let mut start_action: Option<StartAction> = None;
        let mut settings_changed = false;
        let mut bookmarks_changed = false;
        let mut bookmark_action: Option<BookmarkAction> = None;
        let mut profiles_changed = false;
        let mut removed_profile: Option<u64> = None;
        // Otevřít nastavení (v tabu) na dané stránce.
        let mut open_settings: Option<SettingsPage> = None;
        let mut manage_profiles = false;
        let tab = &mut tabs[active];

        // Když stránka přešla na novou URL (odkaz, přesměrování, dokončená navigace),
        // zahodíme rozepsaný text. Jinak URL ze stránky ukazujeme jen, když uživatel needituje.
        let current_url = tab.url();
        if current_url != tab.last_url {
            tab.last_url = current_url.clone();
            tab.location_dirty = false;
        }
        if !tab.location_dirty {
            if let Some(url) = &current_url {
                tab.location = url.to_string();
            }
        }
        let loading = tab.is_loading();
        let can_back = tab.can_go_back();
        let can_forward = tab.can_go_forward();
        let (back_steps, forward_steps) = tab.history_steps();
        let can_stop = tab.can_stop();
        let is_servo_tab = tab.engine() == Engine::Servo;
        let is_start_tab = matches!(tab.content, TabContent::Start(_));
        let is_internal_tab = tab.content.is_internal();
        // Hledat a přibližovat (menu Telsonu) jde jen ve stránce.
        let menu_has_page = tab.has_page() && !is_internal_tab;
        let status_text = tab.status_text();
        // Přiblížení: na jiném webu jeho zapamatované přiblížení (v profilu tabu);
        // pak dorovnat v jádře. Stránky Telsonu a uspané taby přiblížení nemají.
        let host = tab.url().and_then(|u| u.host_str().map(str::to_string));
        if host.is_some() && host != tab.zoom_host {
            tab.zoom = host
                .as_deref()
                .and_then(|h| site_zoom.get(tab.profile, h))
                .unwrap_or(settings.default_zoom);
            tab.zoom_host = host;
        }
        tab.sync_zoom();
        let tab_zoom = (!tab.content.is_internal()).then_some(tab.zoom);
        // Přepnout na Blink jde jen tehdy, když CEF běží.
        let can_switch = !is_servo_tab || cef_available;
        let tab_engine = tab.engine();
        let tab_profile = tab.profile;
        let page_host = current_url
            .as_ref()
            .and_then(|url| url.host_str())
            .unwrap_or("")
            .to_string();
        let tab_title = tab.title();
        // Je stránka v záložkách (stejná adresa ve stejném profilu)?
        let bookmark_id = current_url
            .as_ref()
            .and_then(|url| bookmarks.find(url.as_str(), tab_profile));
        let mut control_outcome: Option<Outcome> = None;
        let mut tab_experimental = tab.experimental;
        let flask_before = tab.experimental;
        let flask_tab_id = tab.id;
        let mut nav_action: Option<NavAction> = None;
        // Hesla (krok89): skript k vyplnění z ikony klíče v adresním poli.
        let mut password_fill: Option<String> = None;
        // Nový snímek z CEF nahrajeme do GPU ještě před kreslením GUI.
        match &mut tab.content {
            TabContent::Cef(view) => view.upload(&mut egui.painter),
            TabContent::ServoRemote(view) => view.upload(&mut egui.painter),
            TabContent::Servo(_) | TabContent::Start(_) | TabContent::Settings(_) | TabContent::Sleeping(_) => {},
        }
        let mut navigate_to: Option<Url> = None;
        // Výsledek okna „Uložit jako…“: `Some(None)` = zrušeno.
        let mut save_as_result: Option<Option<std::path::PathBuf>> = None;

        egui.run(window, |ui| {
            // -- Lišta tabů = titulek okna: menu Telsonu, pohled, taby, tlačítka okna --
            egui::Panel::top("tabs").show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    // Lišta tabů je vysoká jako tlačítka boční lišty (a hlavní ikona).
                    ui.spacing_mut().interact_size.y = chrome::SIDEBAR_BUTTON;
                    let menu_context = chrome::MenuContext {
                        profiles,
                        view: current_view,
                        active_profile,
                        cef_available,
                        is_servo_tab,
                        experimental: tab_experimental,
                        show_sidebar: settings.show_sidebar,
                        show_bookmarks_bar: settings.show_bookmarks_bar,
                        show_status_bar: settings.show_status_bar,
                        maximized,
                        can_reopen,
                        has_page: menu_has_page,
                    };
                    if let Some(action) = chrome::app_menu(ui, app_icon_id, &menu_context) {
                        menu_action = Some(action);
                    }
                    // Přepínač pohledu: všechny profily / profil / skupina.
                    view_switcher(ui, profiles, current_view, &mut view_action, &mut manage_profiles);
                    ui.separator();

                    // Šířka tabů: aktivní tab má vždy plnou šířku, ostatní se při mnoha tabech
                    // zúží (až na ikonu). Když se nevejdou ani tak, pruh tabů se posouvá
                    // (šipky, kolečko myši, k aktivnímu tabu sám).
                    // Rezerva: 2 tlačítka nových tabů, seznam tabů, 3 tlačítka okna, kousek na přetažení okna.
                    let reserved = NEW_TAB_SERVO_WIDTH
                        + NEW_TAB_BLINK_WIDTH
                        + 3.0
                        + chrome::SIDEBAR_BUTTON
                        + 3.0 * chrome::WINDOW_BUTTON
                        + 2.0 * 4.0
                        + DRAG_AREA_MIN;
                    let n = tab_labels.len();
                    let gap = 3.0;
                    let active_pos = tab_labels.iter().position(|label| label.0 == active);
                    let is_pinned = |k: usize| tab_flags.get(k).is_some_and(|f| f.0);
                    let pinned_total: f32 = (0..n).filter(|&k| is_pinned(k)).count() as f32 * (TAB_MIN_WIDTH + gap);
                    // Aktivní tab má plnou šířku, jen když není připnutý.
                    let active_pos_full = active_pos.filter(|&k| !is_pinned(k));
                    let others_count = (0..n).filter(|&k| !is_pinned(k) && Some(k) != active_pos_full).count() as f32;
                    let mut visible_width = (ui.available_width() - reserved).max(TAB_MIN_WIDTH);
                    // Aktivní tab má vždy plnou šířku; nevejdou-li se vedle něj ostatní ani
                    // jako ikony → po stranách pruhu šipky na posouvání.
                    let full = if active_pos_full.is_some() { TAB_MAX_WIDTH.min(visible_width) + gap } else { 0.0 };
                    let needed = pinned_total + full + others_count * (TAB_MIN_WIDTH + gap) - gap;
                    let overflow = needed > visible_width;
                    if overflow {
                        visible_width = (visible_width - 2.0 * (chrome::SCROLL_ARROW + gap)).max(TAB_MIN_WIDTH);
                    }
                    let active_width = TAB_MAX_WIDTH.min((visible_width - pinned_total).max(TAB_MIN_WIDTH));
                    let other_width = if others_count > 0.0 {
                        let rest = visible_width
                            - pinned_total
                            - if active_pos_full.is_some() { active_width + gap } else { 0.0 };
                        ((rest + gap) / others_count - gap).clamp(TAB_MIN_WIDTH, TAB_MAX_WIDTH)
                    } else {
                        TAB_MAX_WIDTH
                    };
                    let width_of = |k: usize| {
                        if is_pinned(k) {
                            TAB_MIN_WIDTH
                        } else if Some(k) == active_pos_full {
                            active_width
                        } else {
                            other_width
                        }
                    };
                    // Taby leží v pruhu; každý má svou polohu, ke které plynule dojede.
                    // Přetahovaný tab jede s myší a ostatní mu uhýbají („čumefekt“).
                    let content_width = ((0..n).map(width_of).sum::<f32>() + gap * n.saturating_sub(1) as f32).max(0.0);
                    let strip_width = content_width.min(visible_width);
                    let scroll_id = egui::Id::new("telson_tab_scroll");
                    let mut scroll = ui.ctx().data(|d| d.get_temp::<f32>(scroll_id)).unwrap_or(0.0);
                    let max_scroll = (content_width - strip_width).max(0.0);
                    let jump = 3.0 * (other_width + gap);
                    // Šipka vlevo: najetím myší posouvá, kliknutím skočí o kus.
                    let arrow_speed = 600.0 * ui.input(|i| i.stable_dt).min(0.1);
                    if overflow {
                        let left = ui.add(chrome::scroll_arrow(true, scroll > 0.0));
                        if left.hovered() && scroll > 0.0 {
                            scroll -= arrow_speed;
                            ui.ctx().request_repaint();
                        }
                        if left.clicked() {
                            scroll -= jump;
                        }
                    }
                    let (strip, strip_response) = ui.allocate_exact_size(
                        egui::vec2(strip_width, chrome::SIDEBAR_BUTTON),
                        egui::Sense::hover(),
                    );
                    let ctx = ui.ctx().clone();
                    // Posun pruhu tabů (když se nevejdou).
                    let last_active_id = egui::Id::new("telson_tab_last_active");
                    if strip_response.hovered() || strip_response.contains_pointer() {
                        let delta = ui.input(|i| i.smooth_scroll_delta);
                        scroll -= delta.y + delta.x;
                    }
                    // Nově aktivní tab posuneme do viditelné části.
                    let active_tab_id = active_pos.map(|p| tab_labels[p].1);
                    if ctx.data(|d| d.get_temp::<u64>(last_active_id)) != active_tab_id {
                        if let Some(p) = active_pos {
                            let left = (0..p).map(width_of).sum::<f32>() + gap * p as f32;
                            let right = left + width_of(p);
                            if left < scroll {
                                scroll = left;
                            } else if right > scroll + strip_width {
                                scroll = right - strip_width;
                            }
                        }
                        if let Some(id) = active_tab_id {
                            ctx.data_mut(|d| d.insert_temp(last_active_id, id));
                        }
                    }
                    let grab_id = egui::Id::new("telson_tab_grab");
                    let slot_id = egui::Id::new("telson_tab_slot");
                    let pointer_x = ctx.pointer_interact_pos().map(|p| p.x);
                    // Pozice (v `tab_labels`) přetahovaného tabu.
                    let dragged = tab_labels.iter().position(|label| ctx.is_being_dragged(chrome::tab_id(label.1)));
                    let mut drag_x = 0.0;
                    let mut slot: Option<usize> = None;
                    if let (Some(d), Some(px)) = (dragged, pointer_x) {
                        // U okraje pruhu se při přetahování posouvá.
                        if max_scroll > 0.0 {
                            if px < strip.left() + 24.0 {
                                scroll -= 8.0;
                                ctx.request_repaint();
                            } else if px > strip.right() - 24.0 {
                                scroll += 8.0;
                                ctx.request_repaint();
                            }
                        }
                        scroll = scroll.clamp(0.0, max_scroll);
                        let dragged_width = width_of(d);
                        let grab = ctx
                            .data(|data| data.get_temp::<f32>(grab_id))
                            .unwrap_or(dragged_width / 2.0)
                            .min(dragged_width);
                        drag_x = (px - grab).clamp(strip.left(), (strip.right() - dragged_width).max(strip.left()));
                        // Místo: kolik ostatních tabů (srovnaných bez přetahovaného) má střed
                        // vlevo od středu přetahovaného.
                        let center = drag_x + scroll + dragged_width / 2.0 - strip.left();
                        let mut x = 0.0;
                        let mut s = 0;
                        for k in (0..n).filter(|k| *k != d) {
                            let w = width_of(k);
                            if x + w / 2.0 < center {
                                s += 1;
                            }
                            x += w + gap;
                        }
                        ctx.data_mut(|data| data.insert_temp(slot_id, s));
                        slot = Some(s);
                    }
                    scroll = scroll.clamp(0.0, max_scroll);
                    ctx.data_mut(|d| d.insert_temp(scroll_id, scroll));
                    // Pořadí na obrazovce: přetahovaný tab vložený na místo, kam míří.
                    let mut order: Vec<usize> = (0..n).filter(|k| Some(*k) != dragged).collect();
                    if let (Some(d), Some(s)) = (dragged, slot) {
                        order.insert(s.min(order.len()), d);
                    }
                    // Poloha každého tabu v pruhu podle pořadí.
                    let mut offsets = vec![0.0_f32; n];
                    let mut x = 0.0;
                    for &k in &order {
                        offsets[k] = x;
                        x += width_of(k) + gap;
                    }
                    // Přetahovaný tab kreslíme poslední (nahoře).
                    let mut draw: Vec<usize> = order.clone();
                    if let Some(pos) = draw.iter().position(|k| Some(*k) == dragged) {
                        let item = draw.remove(pos);
                        draw.push(item);
                    }
                    let mut released: Option<usize> = None;
                    for k in draw {
                        let (i, id, engine, title, favicon, profile_color, _profile_name) = &tab_labels[k];
                        let i = *i;
                        let target_x = strip.left() + offsets[k] - scroll;
                        let anim = egui::Id::new(("telson_tab_x", *id));
                        let x = if Some(k) == dragged {
                            // Jede přesně s myší; animace si polohu jen pamatuje, ať po puštění
                            // tab doklouže na své místo odsud.
                            ctx.animate_value_with_time(anim, drag_x, 0.001);
                            drag_x
                        } else {
                            ctx.animate_value_with_time(anim, target_x, 0.15)
                        };
                        // Šířka se mění plynule (aktivní tab se roztáhne, předchozí zúží).
                        let width = ctx.animate_value_with_time(egui::Id::new(("telson_tab_w", *id)), width_of(k), 0.15);
                        let rect = egui::Rect::from_min_size(
                            egui::pos2(x, strip.top()),
                            egui::vec2(width, strip.height()),
                        );
                        let look = chrome::TabLook {
                            id: *id,
                            title,
                            favicon: *favicon,
                            blink: *engine == Engine::Blink,
                            active: i == active,
                            profile_color: *profile_color,
                            pinned: tab_flags[k].0,
                            sleeping: tab_flags[k].1,
                            tooltip: &tab_tips[k],
                            audio: tab_audio[k],
                            thumbnail: tab_thumbs[k],
                            stack_count: top_stack[k].map(|(_, count)| count),
                            second_row: false,
                        };
                        // Tab úplně mimo viditelnou část pruhu nekreslíme.
                        if !rect.intersects(strip) && Some(k) != dragged {
                            continue;
                        }
                        let response = chrome::tab_button(ui, rect, strip, &look);
                        any_tab_hovered |= response.response.hovered();
                        if response.toggle_mute {
                            tab_action = Some(TabAction::ToggleMute(i));
                        } else if response.close {
                            tab_action = Some(TabAction::Close(i));
                        } else if response.middle_clicked && !tab_flags[k].0 {
                            // Prostřední tlačítko myši zavře tab, jako v jiných prohlížečích
                            // (připnutý ne – ten je chráněný).
                            tab_action = Some(TabAction::Close(i));
                        } else if response.clicked {
                            tab_action = Some(TabAction::Activate(i));
                        }
                        if response.drag_started {
                            if let Some(px) = pointer_x {
                                let grab = px - rect.left();
                                ctx.data_mut(|d| d.insert_temp(grab_id, grab));
                            }
                            // Přetahovaný tab se rovnou aktivuje (jako v jiných prohlížečích).
                            tab_action = Some(TabAction::Activate(i));
                        }
                        if response.drag_released {
                            released = Some(k);
                        }
                        let menu = TabMenu {
                            index: i,
                            active: i == active,
                            pinned: tab_flags[k].0,
                            sleeping: tab_flags[k].1,
                            muted: tab_audio[k] == Some(true),
                            engine: *engine,
                            profile: tab_profiles.get(&i).copied().unwrap_or(DEFAULT_PROFILE),
                            cef_available,
                            profiles: &profile_list,
                            can_close_others: all_labels.len() > 1,
                            has_right: all_labels.last().is_some_and(|last| last.0 > i),
                            can_reopen,
                            stack: top_stack[k].map(|(stack, _)| stack),
                            stack_targets: &stack_targets,
                        };
                        response.response.context_menu(|ui| {
                            if let Some(action) = tab_context_menu(ui, &menu, &mut stacks_snapshot) {
                                tab_action = Some(action);
                            }
                        });
                    }
                    // Puštěný tab: přesunout na místo, kam mířil.
                    if let Some(k) = released {
                        let s = ctx.data(|d| d.get_temp::<usize>(slot_id));
                        // Ostatní položky horní řady; stoh zabírá v seznamu tabů celý blok.
                        let others: Vec<usize> = (0..n).filter(|p| *p != k).collect();
                        if let Some(s) = s {
                            let to = match others.get(s) {
                                Some(&before) => top_first[before],
                                None => others.last().map(|&last| top_last[last] + 1).unwrap_or(top_first[k]),
                            };
                            tab_action = Some(match top_stack[k] {
                                Some((stack, _)) => TabAction::MoveStack { stack, to },
                                None => TabAction::Move { from: tab_labels[k].0, to },
                            });
                        }
                        ctx.data_mut(|d| d.remove::<usize>(slot_id));
                    }
                    // Šipka vpravo (posun se projeví v dalším snímku).
                    if overflow {
                        let right = ui.add(chrome::scroll_arrow(false, scroll < max_scroll));
                        let mut new_scroll = scroll;
                        if right.hovered() && scroll < max_scroll {
                            new_scroll += arrow_speed;
                            ctx.request_repaint();
                        }
                        if right.clicked() {
                            new_scroll += jump;
                        }
                        if new_scroll != scroll {
                            let new_scroll = new_scroll.clamp(0.0, max_scroll);
                            ctx.data_mut(|d| d.insert_temp(scroll_id, new_scroll));
                        }
                    } else if scroll != 0.0 {
                        ctx.data_mut(|d| d.insert_temp(scroll_id, 0.0_f32));
                    }
                    // Tlačítka nových tabů těsně za taby a těsně u sebe.
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(gap);
                    if ui
                        .add(new_tab_button(Engine::Servo, true))
                        .on_hover_text(t("Nový tab (Servo) ve stejném profilu"))
                        .clicked()
                    {
                        tab_action = Some(TabAction::New(Engine::Servo, active_profile));
                    }
                    ui.add_space(gap);
                    let blink = ui
                        .add_enabled(cef_available, new_tab_button(Engine::Blink, cef_available))
                        .on_hover_text(t("Nový tab s jádrem Blink (CEF) ve stejném profilu"))
                        .on_disabled_hover_text(t("CEF se nepodařilo spustit"));
                    if blink.clicked() {
                        tab_action = Some(TabAction::New(Engine::Blink, active_profile));
                    }

                    // Zprava: tlačítka okna, seznam tabů (ukotvený vpravo), zbytek lišty
                    // na přetažení okna.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        if let Some(action) = chrome::window_buttons(ui, maximized) {
                            window_action = Some(action);
                        }
                        ui.add_space(2.0);
                        // Seznam všech tabů pohledu (hodí se, když se do lišty nevejdou).
                        let list_button = egui::Button::new("").min_size(egui::Vec2::splat(chrome::SIDEBAR_BUTTON));
                        let (list, _) = egui::containers::menu::MenuButton::from_button(list_button).ui(ui, |ui| {
                            ui.set_min_width(320.0);
                            ui.weak(tr!("Taby v pohledu ({count})", count = all_labels.len()));
                            ui.separator();
                            egui::ScrollArea::vertical().max_height(520.0).show(ui, |ui| {
                                for (i, id, engine, title, favicon, profile_color, profile_name) in all_labels.iter() {
                                    let i = *i;
                                    ui.push_id(("tab_list", *id), |ui| {
                                        ui.horizontal(|ui| {
                                            favicon_icon(ui, *favicon);
                                            if let Some(color) = profile_color {
                                                profile_dot(ui, *color);
                                            }
                                            let short: String = if title.chars().count() > 48 {
                                                title.chars().take(47).chain(std::iter::once('…')).collect()
                                            } else {
                                                title.clone()
                                            };
                                            let row = ui
                                                .selectable_label(i == active, short)
                                                .on_hover_text(format!("{title}\nProfil: {profile_name}"));
                                            if row.clicked() {
                                                tab_action = Some(TabAction::Activate(i));
                                                ui.close();
                                            }
                                            if row.middle_clicked() {
                                                tab_action = Some(TabAction::Close(i));
                                            }
                                            if *engine == Engine::Blink {
                                                engine_icon(ui, Engine::Blink);
                                            }
                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                let close = chrome::small_icon_button_sized(
                                                    ui,
                                                    chrome::SmallIcon::Close,
                                                    egui::vec2(20.0, 18.0),
                                                    false,
                                                    true,
                                                );
                                                if close.on_hover_text(t("Zavřít tab")).clicked() {
                                                    tab_action = Some(TabAction::Close(i));
                                                }
                                            });
                                        });
                                    });
                                }
                            });
                        });
                        chrome::paint_chevron_down(ui, list.rect);
                        list.on_hover_text(t("Všechny taby"));
                        ui.add_space(4.0);
                        if let Some(action) = chrome::drag_area(ui) {
                            window_action = Some(action);
                        }
                    });
                });
            });

            // -- Druhá řada: taby stohu, ve kterém je aktivní tab (jako ve Vivaldi) --
            if stack_row.len() > 1 {
                egui::Panel::top("stack_row").show_inside(ui, |ui| {
                    let ctx = ui.ctx().clone();
                    let gap = 3.0;
                    let m = stack_row.len();
                    let count = m as f32;
                    let width = ((ui.available_width() - DRAG_AREA_MIN + gap) / count - gap)
                        .clamp(TAB_MIN_WIDTH, TAB_MAX_WIDTH);
                    let (row, _) = ui.allocate_exact_size(
                        egui::vec2((width + gap) * count - gap, STACK_ROW_HEIGHT),
                        egui::Sense::hover(),
                    );
                    // Přetahování tabů v řadě stohu (pořadí uvnitř stohu), stejně jako v horní řadě.
                    let grab_id = egui::Id::new("telson_stack_grab");
                    let slot_id = egui::Id::new("telson_stack_slot");
                    let pointer_x = ctx.pointer_interact_pos().map(|p| p.x);
                    let dragged = stack_row
                        .iter()
                        .position(|&q| ctx.is_being_dragged(chrome::tab_id(all_labels[q].1).with("stack_row")));
                    let mut drag_x = 0.0;
                    let mut slot: Option<usize> = None;
                    if let (Some(_), Some(px)) = (dragged, pointer_x) {
                        let grab = ctx.data(|d| d.get_temp::<f32>(grab_id)).unwrap_or(width / 2.0).min(width);
                        drag_x = (px - grab).clamp(row.left(), (row.right() - width).max(row.left()));
                        let center = drag_x + width / 2.0 - row.left();
                        let s = (0..m.saturating_sub(1))
                            .filter(|j| *j as f32 * (width + gap) + width / 2.0 < center)
                            .count();
                        ctx.data_mut(|d| d.insert_temp(slot_id, s));
                        slot = Some(s);
                    }
                    // Pořadí na obrazovce: přetahovaný tab vložený na místo, kam míří.
                    let mut order: Vec<usize> = (0..m).filter(|k| Some(*k) != dragged).collect();
                    if let (Some(d), Some(s)) = (dragged, slot) {
                        order.insert(s.min(order.len()), d);
                    }
                    let mut offsets = vec![0.0_f32; m];
                    for (position, &k) in order.iter().enumerate() {
                        offsets[k] = position as f32 * (width + gap);
                    }
                    let mut draw = order.clone();
                    if let Some(pos) = draw.iter().position(|k| Some(*k) == dragged) {
                        let item = draw.remove(pos);
                        draw.push(item);
                    }
                    let mut released: Option<usize> = None;
                    for k in draw {
                        let q = stack_row[k];
                        let (i, id, engine, title, favicon, profile_color, _) = &all_labels[q];
                        let i = *i;
                        let anim = egui::Id::new(("telson_stack_x", *id));
                        let x = if Some(k) == dragged {
                            ctx.animate_value_with_time(anim, drag_x, 0.001);
                            drag_x
                        } else {
                            ctx.animate_value_with_time(anim, row.left() + offsets[k], 0.15)
                        };
                        let rect = egui::Rect::from_min_size(egui::pos2(x, row.top()), egui::vec2(width, STACK_ROW_HEIGHT));
                        let look = chrome::TabLook {
                            id: *id,
                            title,
                            favicon: *favicon,
                            blink: *engine == Engine::Blink,
                            active: i == active,
                            profile_color: *profile_color,
                            pinned: false,
                            sleeping: all_flags[q].1,
                            tooltip: &all_tips[q],
                            audio: all_audio[q],
                            thumbnail: all_thumbs[q],
                            stack_count: None,
                            second_row: true,
                        };
                        let response = chrome::tab_button(ui, rect, row, &look);
                        if response.toggle_mute {
                            tab_action = Some(TabAction::ToggleMute(i));
                        } else if response.close || response.middle_clicked {
                            tab_action = Some(TabAction::Close(i));
                        } else if response.clicked {
                            tab_action = Some(TabAction::Activate(i));
                        }
                        if response.drag_started {
                            if let Some(px) = pointer_x {
                                ctx.data_mut(|d| d.insert_temp(grab_id, px - rect.left()));
                            }
                            tab_action = Some(TabAction::Activate(i));
                        }
                        if response.drag_released {
                            released = Some(k);
                        }
                        let menu = TabMenu {
                            index: i,
                            active: i == active,
                            pinned: false,
                            sleeping: all_flags[q].1,
                            muted: all_audio[q] == Some(true),
                            engine: *engine,
                            profile: tab_profiles.get(&i).copied().unwrap_or(DEFAULT_PROFILE),
                            cef_available,
                            profiles: &profile_list,
                            can_close_others: all_labels.len() > 1,
                            has_right: all_labels.last().is_some_and(|last| last.0 > i),
                            can_reopen,
                            stack: active_stack,
                            stack_targets: &stack_targets,
                        };
                        response.response.context_menu(|ui| {
                            if let Some(action) = tab_context_menu(ui, &menu, &mut stacks_snapshot) {
                                tab_action = Some(action);
                            }
                        });
                    }
                    // Puštěný tab: přesunout v seznamu tabů před tab, na jehož místo míří
                    // (taby stohu jsou v seznamu za sebou, takže zůstane ve stohu).
                    if let Some(k) = released {
                        if let Some(s) = ctx.data(|d| d.get_temp::<usize>(slot_id)) {
                            let others: Vec<usize> = (0..m).filter(|p| *p != k).collect();
                            let index_of = |p: usize| all_labels[stack_row[p]].0;
                            let to = match others.get(s) {
                                Some(&before) => Some(index_of(before)),
                                None => others.last().map(|&last| index_of(last) + 1),
                            };
                            if let Some(to) = to {
                                tab_action = Some(TabAction::Move { from: index_of(k), to });
                            }
                        }
                        ctx.data_mut(|d| d.remove::<usize>(slot_id));
                    }
                });
            }

            // -- Okno „O Telsonu“ (Nápověda v menu) --
            chrome::about_window(ui.ctx(), show_about, about_logo_id);

            // -- Aktualizace (dialog při nové verzi / z menu Nápověda) --
            if update::window(ui.ctx()) {
                window_action = Some(WindowAction::Close);
            }

            // -- „Uložit jako…“ --
            if let Some(save) = save_as.as_mut() {
                match save.picker.show(ui.ctx()) {
                    filepicker::PickerResult::Pending => {},
                    filepicker::PickerResult::Cancel => save_as_result = Some(None),
                    filepicker::PickerResult::Done(paths) => save_as_result = Some(paths.into_iter().next()),
                }
            }

            // -- Záložky: úprava jedné (správa všech je stránka nastavení) --
            bookmarks_changed |= bookmarks::edit_window(ui.ctx(), bookmarks, bookmark_ui, profiles);

            // -- Nástrojová lišta (oblast 2): boční lišta, navigace, adresa, nástroje --
            egui::Panel::top("toolbar").show_inside(ui, |ui| {
                // Rámeček adresního pole (než lištu „zploštíme“).
                let field_stroke = ui.visuals().widgets.inactive.bg_stroke;
                ui.horizontal(|ui| {
                    // Plochá lišta jako ve Vivaldi: tlačítka bez pozadí, to se ukáže jen pod myší.
                    ui.spacing_mut().interact_size.y = chrome::SIDEBAR_BUTTON;
                    ui.spacing_mut().item_spacing.x = 2.0;
                    {
                        let widgets = &mut ui.visuals_mut().widgets;
                        widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
                        widgets.inactive.bg_stroke = egui::Stroke::NONE;
                    }
                    let location_id = egui::Id::new("telson_location");
                    // Klávesové zkratky platí, jen když se nepíše do adresního řádku.
                    let typing = ui.ctx().memory(|m| m.focused().is_some());
                    let (alt_left, alt_right, f5, focus_location) = ui.input(|i| {
                        (
                            i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft),
                            i.modifiers.alt && i.key_pressed(egui::Key::ArrowRight),
                            i.key_pressed(egui::Key::F5),
                            // Ctrl+L, Alt+D, F6 = do adresního řádku (jako v jiných prohlížečích).
                            (i.modifiers.command && i.key_pressed(egui::Key::L))
                                || (i.modifiers.alt && i.key_pressed(egui::Key::D))
                                || i.key_pressed(egui::Key::F6),
                        )
                    });
                    if focus_location {
                        ui.memory_mut(|m| m.request_focus(location_id));
                    }

                    // Klávesové zkratky fungují, i když tlačítko v liště není.
                    if alt_left && !typing && can_back {
                        nav_action = Some(NavAction::Back);
                    }
                    if alt_right && !typing && can_forward {
                        nav_action = Some(NavAction::Forward);
                    }
                    if f5 {
                        nav_action = Some(NavAction::Reload);
                    }
                    // Ikony lišty podle nastavení (Nastavení › Nástrojová lišta).
                    let layout = settings.toolbar.clone();
                    let state = ToolbarState {
                        sidebar_visible: settings.show_sidebar,
                        loading,
                        can_stop,
                        can_back,
                        can_forward,
                        back_steps,
                        forward_steps,
                        flask: (is_servo_tab && !is_internal_tab).then_some(tab_experimental),
                        downloads: downloads_summary,
                        downloads_done,
                    };
                    let mut clicks: Vec<ToolbarClick> = Vec::new();
                    for item in &layout.left {
                        clicks.extend(toolbar_item(ui, *item, &state));
                    }
                    ui.add_space(6.0);

                    // Zprava (zprava doleva, proto pozpátku): ikony vpravo; zbytek je adresa.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        for item in layout.right.iter().rev() {
                            clicks.extend(toolbar_item(ui, *item, &state));
                        }
                        ui.add_space(6.0);

                        // -- Adresní pole: profil, zabezpečení, adresa, hvězdička --
                        let focused = ui.ctx().memory(|m| m.has_focus(location_id));
                        // Návrhy pod adresou (záložky a historie profilu tabu) při psaní.
                        // Seznam zůstane i chvíli po ztrátě fokusu, když je nad ním myš
                        // (kliknutí do něj adresní pole nejdřív „odfokusuje“).
                        let suggest_keep_id = egui::Id::new("telson_suggest_keep");
                        let suggest_sel_id = egui::Id::new("telson_suggest_sel");
                        let keep_popup = ui.ctx().data(|d| d.get_temp::<bool>(suggest_keep_id)).unwrap_or(false);
                        let suggestions: Vec<history::Suggestion> =
                            if (focused || keep_popup) && tab.location_dirty && !tab.location.trim().is_empty() {
                                history.suggestions(tab_profile, &tab.location, bookmarks).to_vec()
                            } else {
                                Vec::new()
                            };
                        let mut selected: Option<usize> = ui
                            .ctx()
                            .data(|d| d.get_temp::<Option<usize>>(suggest_sel_id))
                            .flatten()
                            .filter(|i| *i < suggestions.len());
                        if focused && !suggestions.is_empty() {
                            let (down, up) = ui.input_mut(|i| {
                                (
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                                )
                            });
                            if down {
                                selected = Some(selected.map_or(0, |i| (i + 1).min(suggestions.len() - 1)));
                            }
                            if up {
                                selected = selected.and_then(|i| i.checked_sub(1));
                            }
                        }
                        let accent = ui.visuals().selection.bg_fill;
                        let stroke = if focused {
                            egui::Stroke::new(1.5_f32, accent)
                        } else {
                            field_stroke
                        };
                        let field = egui::Frame::new()
                            .fill(ui.visuals().extreme_bg_color)
                            .stroke(stroke)
                            .corner_radius(6)
                            .inner_margin(egui::Margin::symmetric(6, 0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.set_height(chrome::SIDEBAR_BUTTON - 4.0);
                                ui.spacing_mut().interact_size.y = chrome::SIDEBAR_BUTTON - 6.0;
                                // (Lišta kolem je zprava doleva – uvnitř pole zase zleva.)
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                            if let Some(profile) = profiles.get(active_profile).filter(|_| layout.profile_badge) {
                                        let text = egui::RichText::new(format!(" {} ", profile.name))
                                            .color(egui::Color32::WHITE)
                                            .background_color(profile.color32());
                                        ui.menu_button(text, |ui| {
                                            ui.label(t("Tento tab v profilu:"));
                                            ui.separator();
                                            let (inside, outside): (Vec<&Profile>, Vec<&Profile>) = profiles
                                                .all()
                                                .iter()
                                                .partition(|p| profiles.view_contains(current_view, p.id));
                                            let mut row = |ui: &mut egui::Ui, profile: &Profile| {
                                                ui.horizontal(|ui| {
                                                    profile_dot(ui, profile.color32());
                                                    if ui
                                                        .selectable_label(profile.id == active_profile, &profile.name)
                                                        .clicked()
                                                    {
                                                        if profile.id != active_profile {
                                                            switch_profile = Some(profile.id);
                                                        }
                                                        ui.close();
                                                    }
                                                });
                                            };
                                            for profile in inside {
                                                row(ui, profile);
                                            }
                                            if !outside.is_empty() {
                                                ui.separator();
                                                ui.weak(t("Mimo pohled (přepne na všechny profily):"));
                                                for profile in outside {
                                                    row(ui, profile);
                                                }
                                            }
                                        })
                                        .response
                                        .on_hover_text(t("Profil tohoto tabu – kliknutím ho přepneš"));
                                    }

                                    // Zabezpečení / hledání.
                                    let (icon, color, hint) = if focused || tab.location_dirty || tab.location.is_empty() {
                                        (chrome::ToolIcon::Search, ui.visuals().weak_text_color(), t("Hledej nebo zadej adresu"))
                                    } else {
                                        match current_url.as_ref().map(|u| u.scheme()) {
                                            Some("https") => (
                                                chrome::ToolIcon::Lock,
                                                ui.visuals().weak_text_color(),
                                                t("Zabezpečené spojení (HTTPS)"),
                                            ),
                                            Some("http") => (
                                                chrome::ToolIcon::LockOpen,
                                                egui::Color32::from_rgb(0xe8, 0x9a, 0x2c),
                                                t("Nezabezpečené spojení (HTTP) – co sem napíšeš, může někdo cestou přečíst"),
                                            ),
                                            Some("telson") => (chrome::ToolIcon::Info, accent, t("Stránka Telsonu")),
                                            _ => (chrome::ToolIcon::Info, ui.visuals().weak_text_color(), t("Místní stránka")),
                                        }
                                    };
                                    if layout.security {
                                        let (icon_rect, icon_response) =
                                            ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                                        chrome::paint_tool_icon(ui.painter(), icon_rect.expand(6.0), icon, color);
                                        icon_response.on_hover_text(hint);
                                    }

                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        // Úplně vpravo přepnutí jádra, před ním hvězdička.
                                        let switch_hint = if is_servo_tab {
                                            t("Otevřít tuto stránku v jádře Blink (stránka se načte znovu)")
                                        } else {
                                            t("Otevřít tuto stránku v jádře Servo (stránka se načte znovu)")
                                        };
                                        if layout.engine_switch {
                                            let switch = ui
                                                .add_enabled(can_switch, chrome::field_button(chrome::ToolIcon::Swap))
                                                .on_hover_text(switch_hint)
                                                .on_disabled_hover_text(t("CEF se nepodařilo spustit"));
                                            if switch.clicked() {
                                                nav_action = Some(NavAction::SwitchEngine);
                                            }
                                        }
                                        // Hvězdička: přidat stránku do záložek / upravit záložku.
                                        let star = layout.star.then(|| {
                                            ui.add(bookmarks::star_button(bookmark_id.is_some()))
                                            .on_hover_text(if bookmark_id.is_some() {
                                                t("Upravit záložku")
                                            } else {
                                                t("Přidat stránku do záložek (i s profilem a jádrem)")
                                            })
                                        });
                                        // Hesla (krok89): klíč, když má web uložená hesla.
                                        let temporary = profiles.get(tab_profile).is_some_and(|p| p.temporary);
                                        match passwords::key_button(ui, tab_profile, temporary, current_url.as_ref()) {
                                            Some(passwords::PopupAction::Fill(script)) => password_fill = Some(script),
                                            Some(passwords::PopupAction::Manage) => {
                                                open_settings = Some(SettingsPage::Passwords);
                                            },
                                            None => {},
                                        }
                                        if star.is_some_and(|star| star.clicked()) {
                                            match bookmark_id {
                                                Some(id) => bookmark_ui.editing = Some(id),
                                                None => {
                                                    if let Some(url) = &current_url {
                                                        // Záložka patří profilu tabu.
                                                        let id = bookmarks.add(
                                                            tab_title.clone(),
                                                            url.to_string(),
                                                            tab_profile,
                                                            tab_engine,
                                                            tab_experimental,
                                                        );
                                                        bookmark_ui.editing = Some(id);
                                                        bookmarks_changed = true;
                                                    }
                                                },
                                            }
                                        }

                                        // Adresa. Bez kurzoru se kreslí sama se zvýrazněnou doménou.
                                        let highlight = !focused && !tab.location_dirty && !tab.location.is_empty();
                                        let mut edit_widget = egui::TextEdit::singleline(&mut tab.location)
                                            .id(location_id)
                                            .hint_text(tr!(
                                                "Hledejte pomocí {search} nebo zadejte adresu stránky",
                                                search = search_label
                                            ))
                                            .frame(egui::Frame::NONE)
                                            .margin(egui::Margin::ZERO)
                                            .desired_width(f32::INFINITY);
                                        if highlight {
                                            edit_widget = edit_widget.text_color(egui::Color32::TRANSPARENT);
                                        }
                                        let edit = ui.add(edit_widget);
                                        if highlight {
                                            paint_location(ui, edit.rect, &tab.location);
                                        }
                                        // Kliknutím do adresy se označí celá (jako v jiných prohlížečích).
                                        if edit.gained_focus() {
                                            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), location_id) {
                                                let len = tab.location.chars().count();
                                                state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                                                    egui::text::CCursor::new(0),
                                                    egui::text::CCursor::new(len),
                                                )));
                                                state.store(ui.ctx(), location_id);
                                            }
                                        }
                                        if edit.changed() {
                                            tab.location_dirty = true;
                                            selected = None;
                                        }
                                        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                            // Vybraný návrh (šipkami), jinak to, co je napsané.
                                            navigate_to = match selected.and_then(|i| suggestions.get(i)) {
                                                Some(suggestion) => Url::parse(&suggestion.url).ok(),
                                                None => parse_location_with(&tab.location, &search_template),
                                            };
                                            selected = None;
                                            if let Some(url) = &navigate_to {
                                                // Cílovou adresu ukazujeme hned; až stránka URL změní,
                                                // řádek se sám přepne na skutečnou adresu.
                                                tab.location = url.to_string();
                                            }
                                        }
                                        // Escape vrátí adresu na aktuální URL stránky.
                                        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                            tab.location_dirty = false;
                                        }
                                    });
                                });
                            });
                        // Seznam návrhů pod adresním polem.
                        let mut popup_hovered = false;
                        if !suggestions.is_empty() && tab.location_dirty {
                            let field_rect = field.response.rect;
                            let area = egui::Area::new(egui::Id::new("telson_suggestions"))
                                .order(egui::Order::Foreground)
                                .fixed_pos(field_rect.left_bottom() + egui::vec2(0.0, 4.0))
                                .show(ui.ctx(), |ui| {
                                    egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(4)).show(ui, |ui| {
                                        let width = field_rect.width() - 8.0;
                                        ui.set_width(width);
                                        ui.spacing_mut().item_spacing.y = 0.0;
                                        for (i, suggestion) in suggestions.iter().enumerate() {
                                            let (rect, response) = ui.allocate_exact_size(
                                                egui::vec2(width, 28.0),
                                                egui::Sense::click(),
                                            );
                                            if selected == Some(i) {
                                                ui.painter().rect_filled(rect, 4.0, ui.visuals().selection.bg_fill.gamma_multiply(0.5));
                                            } else if response.hovered() {
                                                ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
                                            }
                                            let mut row = ui.new_child(
                                                egui::UiBuilder::new()
                                                    .max_rect(rect.shrink2(egui::vec2(6.0, 0.0)))
                                                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                                            );
                                            row.spacing_mut().item_spacing.x = 8.0;
                                            let favicon = favicons.get_or_fetch(row.ctx(), &suggestion.url);
                                            favicon_icon(&mut row, favicon);
                                            row.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                if suggestion.bookmark {
                                                    ui.add(bookmarks::star_button(true)).on_hover_text(t("Záložka"));
                                                }
                                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                                    let title_width = (ui.available_width() * 0.45).max(80.0);
                                                    let title = if suggestion.title.is_empty() {
                                                        suggestion.url.as_str()
                                                    } else {
                                                        suggestion.title.as_str()
                                                    };
                                                    ui.allocate_ui_with_layout(
                                                        egui::vec2(title_width, 20.0),
                                                        egui::Layout::left_to_right(egui::Align::Center),
                                                        |ui| {
                                                            ui.set_width(title_width);
                                                            ui.add(egui::Label::new(title).truncate().selectable(false));
                                                        },
                                                    );
                                                    ui.add(
                                                        egui::Label::new(egui::RichText::new(&suggestion.url).weak())
                                                            .truncate()
                                                            .selectable(false),
                                                    );
                                                });
                                            });
                                            if response.clicked() {
                                                navigate_to = Url::parse(&suggestion.url).ok();
                                                if let Some(url) = &navigate_to {
                                                    tab.location = url.to_string();
                                                }
                                                selected = None;
                                                ui.ctx().memory_mut(|m| m.surrender_focus(location_id));
                                            }
                                        }
                                    });
                                });
                            popup_hovered = area.response.contains_pointer() && navigate_to.is_none();
                        }
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(suggest_keep_id, popup_hovered);
                            d.insert_temp(suggest_sel_id, selected);
                        });

                        // Načítání: běžící proužek dole v adresním poli.
                        if loading {
                            let rect = field.response.rect.shrink2(egui::vec2(6.0, 0.0));
                            let t = ui.input(|i| i.time) as f32;
                            let phase = (t * 0.8).fract();
                            let width = rect.width() * 0.3;
                            let x = rect.left() - width + (rect.width() + width) * phase;
                            let bar = egui::Rect::from_min_max(
                                egui::pos2(x.max(rect.left()), rect.bottom() - 2.5),
                                egui::pos2((x + width).min(rect.right()), rect.bottom() - 0.5),
                            );
                            ui.painter().rect_filled(bar, 1.0, accent);
                            ui.ctx().request_repaint();
                        }
                    });
                    for click in clicks {
                        match click {
                            ToolbarClick::Nav(action) => nav_action = Some(action),
                            ToolbarClick::ToggleSidebar => menu_action = Some(MenuAction::ToggleSidebar),
                            ToolbarClick::ToggleFlask => tab_experimental = !tab_experimental,
                            ToolbarClick::Downloads => open_downloads = true,
                        }
                    }
                });
            });

            // -- Lišta záložek --
            if settings.show_bookmarks_bar {
                egui::Panel::top("bookmarks").show_inside(ui, |ui| {
                    bookmarks_changed |= bookmarks::bar(
                        ui,
                        bookmarks,
                        bookmark_ui,
                        profiles,
                        current_view,
                        tab_profile,
                        cef_available,
                        favicons,
                        &mut bookmark_action,
                    );
                });
            }

            // -- Stavový řádek --
            if !settings.show_bookmarks_bar {
                bookmark_ui.hovered = None;
            }
            // Text pro stavový řádek: záložka nebo zkratka pod myší, jinak text ze stránky.
            let status_text = bookmark_ui
                .hovered
                .clone()
                .or_else(|| if is_start_tab { start_pages.hovered.clone() } else { None })
                .or_else(|| status_text.clone());
            if settings.show_status_bar {
                egui::Panel::bottom("status").show_inside(ui, |ui| {
                    let page_kind = if is_start_tab {
                        Some(t("Startovací stránka"))
                    } else if is_internal_tab {
                        Some(t("Nastavení"))
                    } else {
                        None
                    };
                    let info = chrome::StatusInfo {
                        engine: tab_engine,
                        page_kind,
                        profile: profiles.get(tab_profile),
                        experimental: tab_experimental,
                        loading,
                        status_text: status_text.as_deref(),
                        zoom: tab_zoom,
                        clock: &clock_text,
                    };
                    if let Some(action) = chrome::status_bar(ui, &info) {
                        zoom_action = Some(action);
                    }
                });
            }

            // -- Boční lišta (ikony) a její otevřený panel --
            if settings.show_sidebar {
                let side = |id: &'static str| {
                    if settings.sidebar.right_side { egui::Panel::right(id) } else { egui::Panel::left(id) }
                };
                side("sidebar_strip").resizable(false).exact_size(44.0).show_inside(ui, |ui| {
                    let (clicked, settings_clicked) = chrome::sidebar_strip(
                        ui,
                        &settings.sidebar.panels,
                        sidebar_open,
                        settings.sidebar.settings_button,
                    );
                    sidebar_click = clicked;
                    if settings_clicked {
                        open_settings = Some(SettingsPage::General);
                    }
                });
                if let Some(panel) = sidebar_open {
                    side("sidebar_panel").resizable(true).default_size(280.0).show_inside(ui, |ui| match panel {
                        chrome::SidebarPanel::Bookmarks => {
                            chrome::sidebar_panel_header(ui, panel);
                            bookmarks_changed |= bookmarks::panel(
                                ui,
                                bookmarks,
                                bookmark_ui,
                                profiles,
                                current_view,
                                active_profile,
                                cef_available,
                                favicons,
                                &mut bookmark_action,
                            );
                        },
                        chrome::SidebarPanel::Downloads => {
                            chrome::sidebar_panel_header(ui, panel);
                            // Panel je vidět – dokončená stahování uživatel viděl.
                            downloads.unseen_done = false;
                            if let Some(action) = downloads::panel(ui, downloads, profiles, current_view) {
                                download_action = Some(action);
                            }
                        },
                        chrome::SidebarPanel::History => {
                            chrome::sidebar_panel_header(ui, panel);
                            if let Some(history::HistoryAction::Open(action)) =
                                history::panel(ui, history, profiles, active_profile, cef_available, favicons)
                            {
                                bookmark_action = Some(action);
                            }
                        },
                        chrome::SidebarPanel::Notes => {
                            chrome::sidebar_panel_header(ui, panel);
                            if let Some(action) = notes::panel(ui, notes, profiles, active_profile) {
                                bookmark_action = Some(action);
                            }
                        },
                        chrome::SidebarPanel::Passwords => {
                            chrome::sidebar_panel_header(ui, panel);
                            match passwords::panel(ui, settings, profiles, active_profile) {
                                Some(passwords::PanelAction::Open(action)) => bookmark_action = Some(action),
                                Some(passwords::PanelAction::Manage) => {
                                    open_settings = Some(SettingsPage::Passwords);
                                },
                                None => {},
                            }
                        },
                    });
                }
            }

            // -- Oznámení o stahování (bublina pod tlačítkem / vpravo dole) --
            match settings.download_notify {
                settings::DownloadNotify::Bubble | settings::DownloadNotify::Corner => {
                    let ctx = ui.ctx().clone();
                    let pass = ctx.cumulative_pass_nr();
                    let button = ctx
                        .data(|d| d.get_temp::<(egui::Rect, u64)>(egui::Id::new("telson_download_button")))
                        .filter(|(_, p)| *p == pass)
                        .map(|(rect, _)| rect);
                    let place = match (settings.download_notify, button) {
                        (settings::DownloadNotify::Bubble, Some(rect)) => downloads::NoticePlace::Below(rect),
                        _ => downloads::NoticePlace::Corner,
                    };
                    let (show, action) = downloads::notices_ui(&ctx, downloads, place);
                    reveal_downloads |= show;
                    if action.is_some() {
                        download_action = action;
                    }
                },
                _ => downloads.clear_notices(),
            }

            // -- Servo: neplatný certifikát (náhradní řešení za Servo 0.8) --
            // Tlačítko „Allow certificate temporarily“ na chybové stránce Serva nefunguje
            // (fetch zahodí požadavek na `chrome:allowcert`). Nabídneme ruční přepnutí
            // do Blinku, který má vlastní varování a výjimku. Sledovat nové verze Serva.
            if is_servo_tab && !loading && tab_title == "Certificate error" {
                egui::Panel::top("servo_cert_bar").show_inside(ui, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        chrome::warning_icon(ui);
                        ui.strong(t("Certifikát webu není platný."));
                        ui.label(t("Servo zatím neumí povolit výjimku – v Blinku můžete pokračovat na vlastní riziko."));
                        if ui
                            .add_enabled(cef_available, egui::Button::new(t("Otevřít v Blinku")))
                            .on_disabled_hover_text(t("CEF se nepodařilo spustit"))
                            .clicked()
                        {
                            nav_action = Some(NavAction::SwitchEngine);
                        }
                        if ui.add_enabled(can_back, egui::Button::new(t("Zpět"))).clicked() {
                            nav_action = Some(NavAction::Back);
                        }
                    });
                    ui.add_space(4.0);
                });
            }

            // -- Hesla (krok89): lišta „Uložit heslo pro …?“ nad stránkou --
            passwords::save_bar(ui, tab.id, settings);

            // -- Hledání na stránce (Ctrl+F) – lišta nad stránkou --
            let mut find_command: Option<FindCommand> = None;
            let find_result = tab.find_result();
            let tab_has_page = tab.has_page();
            if let Some(bar) = tab.find_bar.as_mut().filter(|_| tab_has_page) {
                egui::Panel::top("find_bar").exact_size(34.0).show_inside(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.add_space(4.0);
                        let find_id = egui::Id::new("telson_find");
                        let before = (bar.text.clone(), bar.match_case);
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut bar.text)
                                .id(find_id)
                                .hint_text(t("Hledat na stránce"))
                                .desired_width(260.0),
                        );
                        if bar.focus {
                            bar.focus = false;
                            edit.request_focus();
                            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), find_id) {
                                let len = bar.text.chars().count();
                                state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                                    egui::text::CCursor::new(0),
                                    egui::text::CCursor::new(len),
                                )));
                                state.store(ui.ctx(), find_id);
                            }
                        }
                        let (enter, shift, escape) = ui.input(|i| {
                            (i.key_pressed(egui::Key::Enter), i.modifiers.shift, i.key_pressed(egui::Key::Escape))
                        });
                        // Enter = další nález, Shift+Enter = předchozí; pole zůstane aktivní.
                        if edit.lost_focus() && enter {
                            find_command = Some(FindCommand::Step(!shift));
                            edit.request_focus();
                        }
                        if escape && (edit.has_focus() || edit.lost_focus()) {
                            find_command = Some(FindCommand::Close);
                        }

                        // Počet nálezů.
                        if !bar.text.is_empty() {
                            match find_result {
                                Some((0, _)) => {
                                    ui.colored_label(ui.visuals().error_fg_color, "Nenalezeno");
                                },
                                Some((count, active)) => {
                                    ui.label(format!("{} z {count}", active.max(1)));
                                },
                                None => {
                                    ui.weak("…");
                                },
                            }
                        }
                        let found = find_result.is_some_and(|(count, _)| count > 0);
                        if chrome::small_icon_button(ui, chrome::SmallIcon::ArrowUp, false, found)
                            .on_hover_text(t("Předchozí nález (Shift+Enter, Shift+F3)"))
                            .clicked()
                        {
                            find_command = Some(FindCommand::Step(false));
                        }
                        if chrome::small_icon_button(ui, chrome::SmallIcon::ArrowDown, false, found)
                            .on_hover_text(t("Další nález (Enter, F3)"))
                            .clicked()
                        {
                            find_command = Some(FindCommand::Step(true));
                        }
                        ui.toggle_value(&mut bar.match_case, "Aa")
                            .on_hover_text(t("Rozlišovat velká a malá písmena"));
                        if (bar.text.clone(), bar.match_case) != before && find_command.is_none() {
                            find_command = Some(FindCommand::Search);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_space(4.0);
                            if chrome::small_icon_button(ui, chrome::SmallIcon::Close, false, true)
                                .on_hover_text(t("Zavřít hledání (Esc)"))
                                .clicked()
                            {
                                find_command = Some(FindCommand::Close);
                            }
                        });
                    });
                });
            }
            match find_command {
                Some(FindCommand::Search) => {
                    if let Some(bar) = &tab.find_bar {
                        tab.find(&bar.text, true, bar.match_case, false);
                    }
                },
                Some(FindCommand::Step(forward)) => {
                    if let Some(bar) = &tab.find_bar {
                        tab.find(&bar.text, forward, bar.match_case, true);
                    }
                },
                Some(FindCommand::Close) => {
                    tab.stop_find();
                    tab.find_bar = None;
                },
                None => {},
            }

            // -- Obsah tabu --
            egui::CentralPanel::no_frame().show_inside(ui, |ui| {
                let full = ui.available_rect_before_wrap();
                // Servo: místo pro posuvníky vpravo a dole (kreslí je Telson).
                let scroll = tab.servo_scroll();
                let (vertical, horizontal) = scroll.map(|s| (s.vertical(), s.horizontal())).unwrap_or((false, false));
                let mut rect = full;
                if vertical {
                    rect.max.x -= chrome::SCROLLBAR;
                }
                if horizontal {
                    rect.max.y -= chrome::SCROLLBAR;
                }
                if let Some(info) = scroll {
                    let mut target = None;
                    if vertical {
                        let track = egui::Rect::from_min_max(egui::pos2(rect.right(), full.top()), egui::pos2(full.right(), rect.bottom()));
                        if let Some(y) = chrome::page_scrollbar(
                            ui,
                            egui::Id::new(("page_scroll_v", tab.id)),
                            track,
                            true,
                            info.y,
                            info.height,
                            info.client_height,
                        ) {
                            target = Some((info.x, y));
                        }
                    }
                    if horizontal {
                        let track = egui::Rect::from_min_max(egui::pos2(full.left(), rect.bottom()), egui::pos2(rect.right(), full.bottom()));
                        if let Some(x) = chrome::page_scrollbar(
                            ui,
                            egui::Id::new(("page_scroll_h", tab.id)),
                            track,
                            false,
                            info.x,
                            info.width,
                            info.client_width,
                        ) {
                            target = Some((x, target.map(|t| t.1).unwrap_or(info.y)));
                        }
                    }
                    if vertical && horizontal {
                        let corner = egui::Rect::from_min_max(rect.max, full.max);
                        ui.painter().rect_filled(corner, 0.0, ui.visuals().extreme_bg_color);
                    }
                    if let Some((x, y)) = target {
                        tab.scroll_to(x, y);
                    }
                }
                // Nad stránkou ukazujeme kurzor, který chce stránka (ruka nad odkazem…).
                if ui.rect_contains_pointer(rect) {
                    ui.ctx().set_cursor_icon(tab.cursor_icon());
                }
                let ppp = ui.ctx().pixels_per_point();
                *webview_origin_px = (rect.min.x * ppp, rect.min.y * ppp);
                let size_px =
                    PhysicalSize::new((rect.width() * ppp) as u32, (rect.height() * ppp) as u32);

                match &mut tab.content {
                    TabContent::Servo(view) => {
                        view.resize_if_needed(size_px);
                        view.paint();
                        if let Some(callback) = view.egui_paint_callback(rect) {
                            ui.painter().add(callback);
                        }
                    },
                    TabContent::ServoRemote(view) => {
                        view.resize_if_needed(size_px, ppp);
                        view.paint(ui, rect);
                    },
                    TabContent::Cef(view) => {
                        view.resize_if_needed(size_px, ppp);
                        view.paint(ui, rect);
                    },
                    TabContent::Start(_) => {
                        start_action = startpage::show(
                            ui,
                            rect,
                            start_pages,
                            profiles,
                            favicons,
                            notes,
                            bookmarks,
                            history,
                            downloads,
                            current_view,
                            cef_available,
                            settings.start_search,
                            &search_label,
                            &search_template,
                            settings.start_tiles,
                            settings.start_content,
                            settings.start_card_transparency,
                            &mut start_pages_changed,
                        );
                    },
                    // Aktivní tab se při přepnutí probudí; sem se dostane jen na okamžik.
                    TabContent::Sleeping(_) => {
                        ui.centered_and_justified(|ui| ui.weak(t("Probouzím tab…")));
                    },
                    TabContent::Settings(page) => {
                        let mut bookmark_page = settings::BookmarkPage {
                            bookmarks: &mut *bookmarks,
                            state: &mut *bookmark_ui,
                            cef_available,
                            action: &mut bookmark_action,
                            changed: false,
                        };
                        let outcome =
                            settings::show(
                                ui,
                                settings,
                                page,
                                profiles,
                                &tabs_per_profile,
                                &mut bookmark_page,
                                history,
                                start_pages,
                            );
                        start_pages_changed |= outcome.start_pages_changed;
                        bookmarks_changed |= bookmark_page.changed;
                        settings_changed |= outcome.settings_changed;
                        profiles_changed |= outcome.profiles_changed;
                        if outcome.removed_profile.is_some() {
                            removed_profile = outcome.removed_profile;
                        }
                        if outcome.removed_group.is_some() {
                            removed_group = outcome.removed_group;
                        }
                    },
                }

                // Hesla (krok89): nabídka uložených účtů pod přihlašovacím polem.
                match passwords::field_popup(ui.ctx(), tab.id, rect, tab.zoom, current_url.as_ref(), settings) {
                    Some(passwords::PopupAction::Fill(script)) => tab.run_script(script),
                    Some(passwords::PopupAction::Manage) => open_settings = Some(SettingsPage::Passwords),
                    None => {},
                }

                // Menu, rozbalovací seznam nebo dialog stránky.
                if let Some(open) = &mut tab.ui {
                    let info = control_ui::TabInfo {
                        page_rect: rect,
                        pixels_per_point: ppp,
                        host: page_host.clone(),
                        page_url: current_url.clone(),
                        bookmarked: bookmark_id.is_some(),
                        profiles: profiles.all(),
                        profile: tab_profile,
                        engine: tab_engine,
                        cef_available,
                        can_go_back: can_back,
                        can_go_forward: can_forward,
                    };
                    control_outcome = control_ui::show(ui.ctx(), open, &info);
                }
            });

            // Okraje okna (změna velikosti) a klávesové zkratky aplikace.
            if let Some(action) = chrome::resize_edges(ui.ctx(), maximized) {
                window_action = Some(action);
            }
            // Klávesové zkratky tabů (platí i ve stránce).
            let mut open_find = false;
            let mut find_step: Option<bool> = None;
            ui.input_mut(|i| {
                use egui::{Key, Modifiers};
                let ctrl_shift = Modifiers::COMMAND | Modifiers::SHIFT;
                let visible: Vec<usize> = all_labels.iter().map(|label| label.0).collect();
                let position = visible.iter().position(|&index| index == active);
                if i.consume_key(ctrl_shift, Key::T) {
                    tab_action = Some(TabAction::ReopenClosed);
                } else if i.consume_key(Modifiers::COMMAND, Key::T) {
                    tab_action = Some(TabAction::New(Engine::Servo, active_profile));
                }
                // Přiblížení stránky: Ctrl+plus (i Ctrl+=), Ctrl+minus, Ctrl+0.
                if i.consume_key(Modifiers::COMMAND, Key::Plus) || i.consume_key(Modifiers::COMMAND, Key::Equals) {
                    zoom_action = Some(chrome::ZoomAction::In);
                }
                if i.consume_key(Modifiers::COMMAND, Key::Minus) {
                    zoom_action = Some(chrome::ZoomAction::Out);
                }
                if i.consume_key(Modifiers::COMMAND, Key::Num0) {
                    zoom_action = Some(chrome::ZoomAction::Reset);
                }
                if i.consume_key(Modifiers::COMMAND, Key::W) {
                    tab_action = Some(TabAction::Close(active));
                }
                // Hledání na stránce: Ctrl+F otevře lištu, F3 / Shift+F3 další / předchozí nález.
                if i.consume_key(Modifiers::COMMAND, Key::F) {
                    open_find = true;
                }
                if i.consume_key(Modifiers::SHIFT, Key::F3) {
                    find_step = Some(false);
                } else if i.consume_key(Modifiers::NONE, Key::F3) {
                    find_step = Some(true);
                }
                if !visible.is_empty() {
                    if i.consume_key(ctrl_shift, Key::Tab) {
                        let p = position.unwrap_or(0);
                        tab_action = Some(TabAction::Activate(visible[(p + visible.len() - 1) % visible.len()]));
                    } else if i.consume_key(Modifiers::COMMAND, Key::Tab) {
                        let p = position.unwrap_or(0);
                        tab_action = Some(TabAction::Activate(visible[(p + 1) % visible.len()]));
                    }
                    // Ctrl+1…8 = tab podle pořadí, Ctrl+9 = poslední tab.
                    let digits = [
                        Key::Num1,
                        Key::Num2,
                        Key::Num3,
                        Key::Num4,
                        Key::Num5,
                        Key::Num6,
                        Key::Num7,
                        Key::Num8,
                    ];
                    for (n, key) in digits.into_iter().enumerate() {
                        if i.consume_key(Modifiers::COMMAND, key) {
                            if let Some(&index) = visible.get(n) {
                                tab_action = Some(TabAction::Activate(index));
                            }
                        }
                    }
                    if i.consume_key(Modifiers::COMMAND, Key::Num9) {
                        tab_action = visible.last().map(|&index| TabAction::Activate(index));
                    }
                }
            });
            // Hledání z menu Telsonu (Upravit) – jako klávesy.
            match menu_action {
                Some(MenuAction::Find) => open_find = true,
                Some(MenuAction::FindNext | MenuAction::FindPrevious) => {
                    let forward = matches!(menu_action, Some(MenuAction::FindNext));
                    if tab.find_bar.as_ref().is_some_and(|bar| !bar.text.is_empty()) {
                        find_step = Some(forward);
                    } else {
                        open_find = true;
                    }
                },
                _ => {},
            }
            if open_find && tab.has_page() {
                tab.find_bar.get_or_insert_with(FindBar::default).focus = true;
                ui.ctx().request_repaint();
            }
            if let (Some(forward), Some(bar)) = (find_step, &tab.find_bar) {
                if !bar.text.is_empty() {
                    tab.find(&bar.text, forward, bar.match_case, true);
                }
            }
            let (quit, open_settings) = ui.input(|i| {
                (
                    i.modifiers.ctrl && i.key_pressed(egui::Key::Q),
                    i.modifiers.ctrl && i.key_pressed(egui::Key::F12),
                )
            });
            if quit {
                menu_action = Some(MenuAction::Quit);
            }
            if open_settings {
                menu_action = Some(MenuAction::Settings);
            }
        });

        // Přejmenované stohy (z menu tabu).
        for (id, name) in &stacks_snapshot {
            if let Some(stack) = stacks.iter_mut().find(|s| s.id == *id) {
                if stack.name != *name {
                    stack.name = name.clone();
                }
            }
        }
        // Volby z menu Telsonu, které jdou provést hned (zbytek až po vykreslení).
        let mut tab_from_menu: Option<(Engine, u64)> = None;
        let mut close_from_menu = false;
        let mut switch_view_from_menu: Option<View> = None;
        match menu_action.take() {
            Some(MenuAction::NewTab(engine, profile)) => tab_from_menu = Some((engine, profile)),
            Some(MenuAction::CloseTab) => close_from_menu = true,
            Some(MenuAction::ReopenClosedTab) => tab_action = Some(TabAction::ReopenClosed),
            Some(MenuAction::SetView(view)) => switch_view_from_menu = Some(view),
            Some(MenuAction::ShowProfiles) => open_settings = Some(SettingsPage::Profiles),
            Some(MenuAction::BookmarkPage) => match bookmark_id {
                Some(id) => bookmark_ui.editing = Some(id),
                None => {
                    if let Some(url) = &current_url {
                        let id = bookmarks.add(
                            tab_title.clone(),
                            url.to_string(),
                            tab_profile,
                            tab_engine,
                            tab_experimental,
                        );
                        bookmark_ui.editing = Some(id);
                        bookmarks_changed = true;
                    }
                },
            },
            Some(MenuAction::ShowBookmarks) => bookmark_ui.open_manager(tab_profile),
            Some(MenuAction::ToggleSidebar) => {
                settings.show_sidebar = !settings.show_sidebar;
                settings_changed = true;
            },
            Some(MenuAction::ToggleBookmarksBar) => {
                settings.show_bookmarks_bar = !settings.show_bookmarks_bar;
                settings_changed = true;
            },
            Some(MenuAction::ToggleStatusBar) => {
                settings.show_status_bar = !settings.show_status_bar;
                settings_changed = true;
            },
            Some(MenuAction::SwitchEngine) => nav_action = Some(NavAction::SwitchEngine),
            Some(MenuAction::ToggleExperimental) => tab_experimental = !tab_experimental,
            Some(MenuAction::Minimize) => window_action = Some(WindowAction::Minimize),
            Some(MenuAction::ToggleMaximize) => window_action = Some(WindowAction::ToggleMaximize),
            Some(MenuAction::Settings) => open_settings = Some(SettingsPage::General),
            Some(MenuAction::About) => *show_about = true,
            Some(MenuAction::CheckUpdates) => update::start_check(true),
            Some(MenuAction::Quit) => window_action = Some(WindowAction::Close),
            // Hledání se vyřídilo už u kláves (výše).
            Some(MenuAction::Find | MenuAction::FindNext | MenuAction::FindPrevious) => {},
            Some(MenuAction::ZoomIn) => zoom_action = Some(chrome::ZoomAction::In),
            Some(MenuAction::ZoomOut) => zoom_action = Some(chrome::ZoomAction::Out),
            Some(MenuAction::ZoomReset) => zoom_action = Some(chrome::ZoomAction::Reset),
            None => {},
        }
        if manage_profiles {
            open_settings = Some(SettingsPage::Profiles);
        }
        // Domovská stránka (🏠) – jako zadaná adresa.
        if matches!(nav_action, Some(NavAction::Home)) && navigate_to.is_none() {
            navigate_to = Some(home_url.clone());
        }

        // Výsledek z menu, seznamu nebo dialogu stránky.
        // (jádro, adresa, profil, baňka)
        let mut open_request: Option<(Engine, Url, u64, bool)> = None;
        // Odkaz otevřený ze stránky (do stohu tabu, ze kterého je).
        let mut open_from_page = false;
        // Nahradit obsah aktivního tabu (startovací stránka ↔ web).
        let mut replace_request: Option<(Engine, Url)> = None;
        // „Uložit jako…“ dokončené: Blink stáhne sám (s přihlášením stránky) do zvolené
        // cesty, jinak stáhne Telson.
        match save_as_result {
            Some(Some(path)) => {
                if let Some(save) = save_as.take() {
                    match &tab.content {
                        TabContent::Cef(view) if tab.id == save.tab_id => {
                            downloads::set_save_target(save.url.as_str(), path);
                            view.start_download(&save.url);
                        },
                        _ => downloads::start_http_to(save.url.to_string(), save.referer, save.profile, Some(path)),
                    }
                }
            },
            Some(None) => *save_as = None,
            None => {},
        }
        match control_outcome {
            Some(Outcome::Respond(response)) => tab.respond(response),
            Some(Outcome::Action(action)) => {
                if let Some(open) = tab.ui.take() {
                    tab.respond(ControlResponse::cancel(&open.control));
                }
                match action {
                    PageAction::Back => tab.go_back(),
                    PageAction::Forward => tab.go_forward(),
                    PageAction::Reload => tab.reload(),
                    PageAction::CopyText(text) => cef_tab::clipboard_set(&text),
                    PageAction::AddBookmark => match bookmark_id {
                        Some(id) => bookmark_ui.editing = Some(id),
                        None => {
                            if let Some(url) = &current_url {
                                let id = bookmarks.add(
                                        tab_title.clone(),
                                        url.to_string(),
                                        tab_profile,
                                        tab_engine,
                                        tab_experimental,
                                    );
                                bookmark_ui.editing = Some(id);
                                bookmarks_changed = true;
                            }
                        },
                    },
                    PageAction::Download(url) => match &tab.content {
                        TabContent::Cef(view) => view.start_download(&url),
                        _ => downloads::start_http(url.to_string(), tab.url().map(|u| u.to_string()), tab.profile),
                    },
                    PageAction::SaveAs(url) => {
                        let name = downloads::name_from_url(url.as_str());
                        let picker = filepicker::FilePicker::new(
                            filepicker::PickerMode::Save,
                            t("Uložit jako"),
                            Some(downloads::directory()),
                            Vec::new(),
                            &name,
                        );
                        *save_as = Some(SaveAs {
                            picker,
                            url,
                            tab_id: tab.id,
                            profile: tab.profile,
                            referer: tab.url().map(|u| u.to_string()),
                        });
                    },
                    PageAction::OpenTab {
                        engine,
                        url,
                        profile,
                    } => {
                        // Odkaz v novém tabu ve stejném jádře zdědí baňku tabu.
                        let experimental = engine == tab_engine && tab_experimental;
                        open_request = Some((engine, url, profile, experimental));
                        open_from_page = true;
                    },
                }
            },
            None => {},
        }

        // Otevření záložky: ve stejném profilu a jádru do aktuálního tabu, jinak do nového.
        if let Some(BookmarkAction::Open {
            url,
            profile,
            engine,
            experimental,
            new_tab,
        }) = bookmark_action
        {
            let same_tab = !new_tab && profile == tab.profile;
            if same_tab && engine == tab.engine() && experimental == tab.experimental && !is_internal_tab {
                tab.load(url);
            } else if same_tab {
                // Startovací stránka nebo jiná baňka: obsah tabu se vytvoří znovu.
                tab.experimental = experimental;
                replace_request = Some((engine, url));
            } else {
                open_request = Some((engine, url, profile, experimental));
            }
        }

        // Startovací stránka.
        let mut switch_view: Option<View> = None;
        match start_action {
            Some(StartAction::SwitchView(view)) => {
                // Startovací stránka nemá žádný stav – „přestěhujeme“ ji do pohledu,
                // ať po přepnutí zůstane vidět.
                if is_start_tab && !profiles.view_contains(view, tab.profile) {
                    tab.profile = profiles.view_primary_profile(view);
                }
                switch_view = Some(view);
            },
            Some(StartAction::Open {
                url,
                profile,
                engine,
                experimental,
                new_tab,
            }) => {
                if new_tab {
                    open_request = Some((engine, url, profile, experimental));
                } else {
                    // Startovací stránka se nahradí odkazem (v jeho profilu a s jeho baňkou).
                    tab.profile = profile;
                    tab.experimental = experimental;
                    replace_request = Some((engine, url));
                }
            },
            Some(StartAction::SearchWith(text, template)) => {
                if let Some(url) = parse_location_with(&text, &template) {
                    replace_request = Some((tab.engine(), url));
                }
            },
            Some(StartAction::Search(text)) => {
                if let Some(url) = parse_location_with(&text, &search_template) {
                    // Hledání v jádře, ve kterém byla startovací stránka otevřená.
                    replace_request = Some((tab.engine(), url));
                }
            },
            None => {},
        }

        let mut switch_engine = false;
        if let Some(url) = navigate_to {
            // Ze startovací stránky na web (a z webu na startovací stránku) se mění obsah
            // tabu; jinak běžná navigace v jádře.
            if is_internal_tab || startpage::is_start_page(&url) || SettingsPage::from_url(&url).is_some() {
                let engine = tab.engine();
                replace_request = Some((engine, url));
            } else {
                tab.load(url);
            }
        } else {
            if let Some(script) = password_fill.take() {
                tab.run_script(script);
            }
            match nav_action {
                Some(NavAction::Back) => tab.go_back(),
                Some(NavAction::Forward) => tab.go_forward(),
                Some(NavAction::Rewind) => tab.go_back_by(tab.history_steps().0),
                Some(NavAction::FastForward) => tab.go_forward_by(tab.history_steps().1),
                Some(NavAction::Reload) => tab.reload(),
                Some(NavAction::Stop) => tab.stop(),
                Some(NavAction::Home) => {},
                // Přepnutí potřebuje obě jádra – provede se až po vykreslení.
                Some(NavAction::SwitchEngine) => switch_engine = true,
                None => {},
            }
        }

        // Animace v egui (např. spinner při načítání) si žádají další snímek.
        if egui.egui_ctx.has_requested_repaint() {
            window.request_redraw();
        }

        // Vykreslení egui (včetně snímku stránky) do okna.
        offscreen_ctx
            .make_current()
            .expect("Nepodařilo se aktivovat GL kontext");
        offscreen_ctx.parent_context().prepare_for_rendering();
        // Okno má dva buffery, které se střídají. Bez vymazání by v místech, kam tento
        // snímek nic nenakreslí, zůstal obsah z předminulého snímku (např. starý tooltip)
        // a při střídání bufferů by blikal.
        let size = window.inner_size();
        let bg = egui
            .egui_ctx
            .global_style()
            .visuals
            .panel_fill
            .to_normalized_gamma_f32();
        egui.painter.clear([size.width, size.height], bg);
        egui.paint(window);
        offscreen_ctx.parent_context().present();

        self.keep_one_panel_open();

        // Správa záložek je stránka nastavení – žádost z lišty, panelu nebo menu vyřídíme tady.
        if self.bookmark_ui.show_manager {
            self.bookmark_ui.show_manager = false;
            self.open_settings(SettingsPage::Bookmarks);
            self.window.request_redraw();
        }

        // Okno: přetahování, změna velikosti, minimalizace, maximalizace, zavření.
        match window_action {
            Some(WindowAction::Drag) => {
                let _ = self.window.drag_window();
            },
            Some(WindowAction::Resize(direction)) => {
                let _ = self.window.drag_resize_window(direction);
            },
            Some(WindowAction::ToggleMaximize) => {
                self.window.set_maximized(!self.window.is_maximized());
            },
            Some(WindowAction::Minimize) => self.window.set_minimized(true),
            Some(WindowAction::Close) => self.exit_requested = true,
            None => {},
        }
        // Boční lišta: kliknutí na otevřený panel ho zavře.
        if let Some(panel) = sidebar_click {
            self.sidebar_panel = if self.sidebar_panel == Some(panel) { None } else { Some(panel) };
        }
        // Tlačítko stahování: otevře panel stahování v boční liště (i když je skrytá).
        if open_downloads {
            if self.sidebar_panel == Some(chrome::SidebarPanel::Downloads) && self.settings.show_sidebar {
                self.sidebar_panel = None;
            } else {
                self.sidebar_panel = Some(chrome::SidebarPanel::Downloads);
                if !self.settings.show_sidebar {
                    self.settings.show_sidebar = true;
                    self.settings.save();
                }
            }
        }
        if reveal_downloads {
            self.sidebar_panel = Some(chrome::SidebarPanel::Downloads);
            if !self.settings.show_sidebar {
                self.settings.show_sidebar = true;
                self.settings.save();
            }
        }
        if let Some(action) = download_action {
            self.download_action(action);
        }
        if let Some((engine, profile)) = tab_from_menu {
            let home = self.home_url(profile);
            self.open_tab(engine, home, profile);
        }
        if close_from_menu {
            self.close_tab(self.active);
        }
        if let Some(view) = switch_view_from_menu {
            self.set_view(view);
        }

        if let Some((engine, url)) = replace_request {
            self.replace_content(self.active, engine, url);
        }
        if let Some(view) = switch_view {
            self.set_view(view);
        }
        if start_pages_changed {
            self.start_pages.save(&self.profiles);
        }

        if profiles_changed {
            self.profiles.save();
        }
        if settings_changed {
            self.settings.save();
            // Kratší doba uchování historie platí hned.
            self.history.prune(self.settings.history_days);
        }
        if let Some(id) = removed_group {
            self.start_pages.remove_group(id);
            self.start_pages.save(&self.profiles);
            self.profiles.remove_group(id);
            if self.view == View::Group(id) {
                self.set_view(View::All);
            }
        }
        if let Some(view) = view_action {
            self.set_view(view);
        }
        if let Some(id) = removed_profile {
            // Se smazaným profilem zmizí i jeho záložky a startovací stránka.
            self.bookmarks.remove_profile(id);
            self.history.remove_profile(id);
            self.notes.remove_profile(id);
            passwords::remove_profile(id);
            self.start_pages.remove_profile(id);
            self.start_pages.save(&self.profiles);
            bookmarks_changed = true;
            self.profiles.remove(id);
            if let Some(cef) = &self.cef {
                cef.forget_profile(id);
            }
            self.servo_hosts.forget_profile(id);
            if self.view == View::Profile(id) {
                self.set_view(View::All);
            }
        }
        if bookmarks_changed {
            self.bookmarks.save(&self.profiles);
        }

        if switch_engine {
            self.switch_engine(self.active);
        }
        if let Some(profile) = switch_profile {
            self.switch_profile(self.active, profile);
        }

        // Baňka tabu: nastavit instanci Serva a stránku znovu načíst.
        // (Tab hledáme podle ID – aktivní tab se mezitím mohl změnit.)
        let flask_index = (tab_experimental != flask_before)
            .then(|| self.tabs.iter().position(|t| t.id == flask_tab_id))
            .flatten();
        if let Some(index) = flask_index {
            self.tabs[index].experimental = tab_experimental;
            let profile = self.tabs[index].profile;
            self.set_servo_experimental(profile, tab_experimental);
            self.tabs[index].reload();
        }

        // Akce z lišty tabů provedeme až po vykreslení (mění seznam tabů).
        if let Some(action) = zoom_action {
            self.zoom_active(action);
        }
        if any_tab_hovered && !self.tab_hovered {
            // Popisek se právě ukázal – změřit hned.
            self.memory_sampled = None;
            self.window.request_redraw();
        }
        self.tab_hovered = any_tab_hovered;
        match tab_action {
            Some(TabAction::Activate(i)) => self.activate(i),
            Some(TabAction::Close(i)) => self.close_tab(i),
            Some(TabAction::Move { from, to }) => self.move_tab(from, to),
            Some(TabAction::CloseOthers(i)) => self.close_tabs_where(i, |index, keep| index != keep),
            Some(TabAction::CloseRight(i)) => self.close_tabs_where(i, |index, keep| index > keep),
            Some(TabAction::Duplicate(i)) => self.duplicate_tab(i),
            Some(TabAction::Reload(i)) => {
                if let Some(tab) = self.tabs.get(i) {
                    tab.reload();
                }
            },
            Some(TabAction::SwitchEngine(i)) => self.switch_engine(i),
            Some(TabAction::SwitchProfile(i, profile)) => self.switch_profile(i, profile),
            Some(TabAction::ReopenClosed) => self.reopen_closed_tab(),
            Some(TabAction::TogglePin(i)) => self.toggle_pin(i),
            Some(TabAction::Sleep(i)) => self.sleep_tab(i),
            Some(TabAction::AddToStack { tab, target }) => self.add_to_stack(tab, target),
            Some(TabAction::RemoveFromStack(i)) => self.remove_from_stack(i),
            Some(TabAction::Unstack(stack)) => self.unstack(stack),
            Some(TabAction::CloseStack(stack)) => self.close_stack(stack),
            Some(TabAction::MoveStack { stack, to }) => self.move_stack(stack, to),
            Some(TabAction::StackByHost) => self.stack_by_host(),
            Some(TabAction::ToggleMute(i)) => {
                if let Some(tab) = self.tabs.get_mut(i) {
                    let muted = !tab.muted;
                    tab.set_muted(muted);
                }
            },
            Some(TabAction::New(engine, profile)) => {
                let home = self.home_url(profile);
                self.open_tab(engine, home, profile);
            },
            None => {},
        }
        if let Some((engine, url, profile, experimental)) = open_request {
            let opener_stack = self.tabs.get(self.active).and_then(|tab| tab.stack);
            if self.open_tab_ex(engine, url, profile, experimental) && open_from_page {
                self.join_opener_stack(opener_stack);
            }
        }
        if let Some(page) = open_settings {
            self.open_settings(page);
        }
        // Relaci průběžně ukládáme (i kdyby Telson spadl, taby se obnoví).
        self.save_session_if_changed();
    }
}

/// Převede text z adresního řádku na URL.
///
/// * plná URL (`https://…`, `file://…`, `about:…`) se použije tak, jak je,
/// * něco, co vypadá jako doména (`servo.org`, `localhost:8080`), dostane `https://`,
/// * cokoli jiného se vyhledá na DuckDuckGo.
/// Adresa z adresního řádku; co není adresa, se hledá výchozím vyhledávačem.
fn parse_location(input: &str) -> Option<Url> {
    parse_location_with(input, settings::SEARCH_ENGINES[0].1)
}

/// Adresa z adresního řádku; co není adresa, se hledá vyhledávačem `search`
/// (šablona s `%s`).
fn parse_location_with(input: &str, search: &str) -> Option<Url> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(url) = Url::parse(text) {
        if matches!(url.scheme(), "http" | "https" | "file" | "about" | "data" | "telson") {
            return Some(url);
        }
    }
    let looks_like_host = !text.contains(char::is_whitespace)
        && (text.contains('.') || text.starts_with("localhost"));
    if looks_like_host {
        if let Ok(url) = Url::parse(&format!("https://{text}")) {
            return Some(url);
        }
    }
    settings::search_url(search, text)
}

// ---- Ikony jader ---------------------------------------------------------------------------
//
// Vlastní jednoduché ikony kreslené vektorově přímo v egui (žádné obrázky ani loga):
// * Servo – ozubené kolo (servo = motorek, který něco pohání),
// * Blink – oko (blink = mrknutí).

const ICON_SIZE: f32 = 14.0;
/// Kolik zavřených tabů si pamatujeme.
const MAX_CLOSED_TABS: usize = 25;
/// Nejmenší šířka tabu – už jen ikona stránky.
const TAB_MIN_WIDTH: f32 = 34.0;
/// Výška tabů ve druhé řadě (taby stohu).
const STACK_ROW_HEIGHT: f32 = 26.0;
/// Nejmenší volné místo v liště tabů na chycení a přetažení okna.
const DRAG_AREA_MIN: f32 = 32.0;
/// Plná šířka tabu (aktivní tab ji má vždy).
const TAB_MAX_WIDTH: f32 = 220.0;
const SERVO_COLOR: egui::Color32 = egui::Color32::from_rgb(0x2f, 0xb8, 0xa6);
const BLINK_COLOR: egui::Color32 = egui::Color32::from_rgb(0x4a, 0x8c, 0xf0);

/// Nakreslí ikonu jádra do čtverce `rect`.
fn paint_engine_icon(painter: &egui::Painter, rect: egui::Rect, engine: Engine, enabled: bool) {
    use egui::{Color32, Pos2, Shape, Stroke};
    let c = rect.center();
    let r = rect.width().min(rect.height()) / 2.0;
    let fade = |color: Color32| if enabled { color } else { color.gamma_multiply(0.35) };

    match engine {
        Engine::Servo => paint_gear(painter, c, r, fade(SERVO_COLOR)),
        Engine::Blink => {
            let color = fade(BLINK_COLOR);
            // Obrys oka: mandle složená ze dvou oblouků.
            let steps = 16;
            let mut points = Vec::with_capacity(steps * 2);
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let x = c.x - r + 2.0 * r * t;
                let y = c.y - (std::f32::consts::PI * t).sin() * r * 0.62;
                points.push(Pos2::new(x, y));
            }
            for i in (1..steps).rev() {
                let t = i as f32 / steps as f32;
                let x = c.x - r + 2.0 * r * t;
                let y = c.y + (std::f32::consts::PI * t).sin() * r * 0.62;
                points.push(Pos2::new(x, y));
            }
            painter.add(Shape::closed_line(points, Stroke::new(r * 0.16, color)));
            // Duhovka a zornice.
            painter.circle_filled(c, r * 0.42, color);
            painter.circle_filled(c, r * 0.17, fade(Color32::from_rgb(0x10, 0x18, 0x28)));
        },
    }
}

/// Ikona jádra jako samostatný prvek v řádku (na tabu).
fn engine_icon(ui: &mut egui::Ui, engine: Engine) {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ICON_SIZE, ICON_SIZE), egui::Sense::hover());
    paint_engine_icon(ui.painter(), rect, engine, true);
    response.on_hover_text(match engine {
        Engine::Servo => t("Jádro Servo"),
        Engine::Blink => t("Jádro Blink (CEF)"),
    });
}

/// Šířka tlačítek nového tabu: „+“ a „+ oko Blinku“.
const NEW_TAB_SERVO_WIDTH: f32 = 30.0;
const NEW_TAB_BLINK_WIDTH: f32 = 30.0;

/// Tlačítko nového tabu: stejné „+“ u obou jader, u Blinku vedle něj oko.
fn new_tab_button(engine: Engine, enabled: bool) -> impl egui::Widget {
    move |ui: &mut egui::Ui| {
        let width = match engine {
            Engine::Servo => NEW_TAB_SERVO_WIDTH,
            Engine::Blink => NEW_TAB_BLINK_WIDTH,
        };
        let size = egui::vec2(width, chrome::SIDEBAR_BUTTON);
        let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
        let (rect, response) = ui.allocate_exact_size(size, sense);
        let visuals = if enabled {
            ui.style().interact(&response).clone()
        } else {
            ui.visuals().widgets.noninteractive.clone()
        };
        let painter = ui.painter();
        // Čtverec s pozadím jako ostatní tlačítka lišty (seznam tabů).
        painter.rect(rect, visuals.corner_radius, visuals.weak_bg_fill, visuals.bg_stroke, egui::StrokeKind::Inside);
        let mut color = visuals.fg_stroke.color;
        if !enabled {
            color = color.gamma_multiply(0.4);
        }
        // Stejně velké „+“ v obou tlačítkách.
        let arm = 5.0;
        let plus_center = match engine {
            Engine::Servo => rect.center(),
            Engine::Blink => egui::pos2(rect.left() + 9.5, rect.center().y),
        };
        let stroke = egui::Stroke::new(2.0_f32, color);
        painter.line_segment([plus_center - egui::vec2(arm, 0.0), plus_center + egui::vec2(arm, 0.0)], stroke);
        painter.line_segment([plus_center - egui::vec2(0.0, arm), plus_center + egui::vec2(0.0, arm)], stroke);
        if engine == Engine::Blink {
            let eye = egui::Rect::from_center_size(egui::pos2(rect.right() - 9.0, rect.center().y), egui::vec2(13.0, 13.0));
            paint_engine_icon(painter, eye, Engine::Blink, enabled);
        }
        response
    }
}

/// Ikona stránky (favicon) jako prvek v řádku; dokud ji stránka nemá, kreslíme glóbus.
fn favicon_icon(ui: &mut egui::Ui, favicon: Option<egui::TextureId>) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ICON_SIZE, ICON_SIZE), egui::Sense::hover());
    let color = ui.visuals().weak_text_color();
    paint_favicon(ui.painter(), rect, favicon, color, false);
}

/// Nakreslí ikonu stránky do `rect`; bez ikony jednoduchý glóbus barvy `color`.
/// `faded` = vybledlá (uspaný tab).
fn paint_favicon(
    painter: &egui::Painter,
    rect: egui::Rect,
    favicon: Option<egui::TextureId>,
    color: egui::Color32,
    faded: bool,
) {
    match favicon {
        Some(id) => {
            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            let tint = if faded { egui::Color32::from_white_alpha(110) } else { egui::Color32::WHITE };
            painter.image(id, rect, uv, tint);
        },
        None => {
            let stroke = egui::Stroke::new(1.0_f32, color);
            let c = rect.center();
            let r = rect.width().min(rect.height()) * 0.42;
            painter.circle_stroke(c, r, stroke);
            painter.line_segment([c - egui::vec2(r, 0.0), c + egui::vec2(r, 0.0)], stroke);
            painter.line_segment([c - egui::vec2(0.0, r), c + egui::vec2(0.0, r)], stroke);
        },
    }
}

/// Přepínač experimentálních funkcí Serva s ikonou baňky (emoji 🧪 v písmu egui chybí).
fn flask_toggle(selected: &mut bool) -> impl egui::Widget + '_ {
    move |ui: &mut egui::Ui| {
        let size = egui::vec2(ui.spacing().interact_size.y, ui.spacing().interact_size.y);
        let (rect, mut response) = ui.allocate_exact_size(size, egui::Sense::click());
        if response.clicked() {
            *selected = !*selected;
            response.mark_changed();
        }
        let visuals = ui.style().interact_selectable(&response, *selected);
        ui.painter()
            .rect(rect, visuals.corner_radius, visuals.weak_bg_fill, visuals.bg_stroke, egui::StrokeKind::Inside);
        // Baňka: hrdlo a trojúhelníkové tělo.
        let c = rect.center();
        let s = rect.height() * 0.32;
        let color = visuals.fg_stroke.color;
        let neck_top = c + egui::vec2(0.0, -s);
        let body = vec![
            c + egui::vec2(-s * 0.28, -s * 0.35),
            c + egui::vec2(s * 0.28, -s * 0.35),
            c + egui::vec2(s * 0.95, s),
            c + egui::vec2(-s * 0.95, s),
        ];
        ui.painter().line_segment(
            [neck_top + egui::vec2(-s * 0.28, 0.0), c + egui::vec2(-s * 0.28, -s * 0.35)],
            egui::Stroke::new(1.2_f32, color),
        );
        ui.painter().line_segment(
            [neck_top + egui::vec2(s * 0.28, 0.0), c + egui::vec2(s * 0.28, -s * 0.35)],
            egui::Stroke::new(1.2_f32, color),
        );
        ui.painter().add(egui::Shape::closed_line(body, egui::Stroke::new(1.2_f32, color)));
        if *selected {
            // „Tekutina“ v baňce, když je přepínač zapnutý.
            let liquid = vec![
                c + egui::vec2(-s * 0.55, s * 0.25),
                c + egui::vec2(s * 0.55, s * 0.25),
                c + egui::vec2(s * 0.85, s * 0.9),
                c + egui::vec2(-s * 0.85, s * 0.9),
            ];
            ui.painter().add(egui::Shape::convex_polygon(liquid, SERVO_COLOR, egui::Stroke::NONE));
        }
        response
    }
}

/// Ozubené kolo (Servo, nastavení).
fn paint_gear(painter: &egui::Painter, c: egui::Pos2, r: f32, color: egui::Color32) {
    use egui::{Pos2, Shape, Stroke, Vec2};
    // Zuby: 8 lichoběžníků po obvodu.
    let teeth = 8;
    for i in 0..teeth {
        let a = i as f32 / teeth as f32 * std::f32::consts::TAU;
        let dir = Vec2::angled(a);
        let side = Vec2::angled(a + std::f32::consts::FRAC_PI_2);
        let inner = c + dir * (r * 0.62);
        let outer = c + dir * (r * 0.98);
        let points: Vec<Pos2> = vec![
            inner - side * (r * 0.22),
            outer - side * (r * 0.15),
            outer + side * (r * 0.15),
            inner + side * (r * 0.22),
        ];
        painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
    }
    painter.circle_filled(c, r * 0.68, color);
    // Otvor uprostřed.
    painter.circle_filled(c, r * 0.28, painter.ctx().global_style().visuals.panel_fill);
}

/// Tlačítko nastavení (ozubené kolo v barvě textu).
fn settings_button() -> impl egui::Widget {
    |ui: &mut egui::Ui| {
        let size = egui::vec2(ui.spacing().interact_size.y, ui.spacing().interact_size.y);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        let visuals = ui.style().interact(&response);
        ui.painter().rect(
            rect,
            visuals.corner_radius,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
            egui::StrokeKind::Inside,
        );
        paint_gear(ui.painter(), rect.center(), rect.height() * 0.34, visuals.fg_stroke.color);
        response
    }
}

/// Zapamatované přiblížení webů: profil → web (doména) → přiblížení. Ukládá se do
/// `priblizeni.json` (s malým zpožděním, ať se při držení tlačítka nezapisuje pořád).
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct SiteZoom {
    #[serde(default)]
    profiles: std::collections::HashMap<u64, std::collections::HashMap<String, f32>>,
    #[serde(skip)]
    dirty_since: Option<Instant>,
}

impl SiteZoom {
    fn path() -> std::path::PathBuf {
        profiles::data_dir().join("priblizeni.json")
    }

    fn load() -> Self {
        std::fs::read(Self::path())
            .ok()
            .and_then(|d| serde_json::from_slice(&d).ok())
            .unwrap_or_default()
    }

    fn get(&self, profile: u64, host: &str) -> Option<f32> {
        self.profiles.get(&profile).and_then(|m| m.get(host)).copied()
    }

    /// Zapamatuje přiblížení webu; výchozí přiblížení se nepamatuje.
    fn set(&mut self, profile: u64, host: &str, zoom: f32, default: f32) {
        let sites = self.profiles.entry(profile).or_default();
        if (zoom - default).abs() < 0.001 {
            sites.remove(host);
        } else {
            sites.insert(host.to_string(), zoom);
        }
    }

    fn save_later(&mut self) {
        self.dirty_since.get_or_insert_with(Instant::now);
    }

    /// Uloží, když od změny uběhla chvíle (volat průběžně) nebo `force`.
    fn save_if_due(&mut self, profiles: &profiles::Profiles, force: bool) {
        let Some(since) = self.dirty_since else { return };
        if !force && since.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.dirty_since = None;
        // Dočasné a smazané profily se neukládají.
        let keep: std::collections::HashMap<u64, std::collections::HashMap<String, f32>> = self
            .profiles
            .iter()
            .filter(|(id, _)| profiles.get(**id).is_some_and(|p| !p.temporary))
            .map(|(id, sites)| (*id, sites.clone()))
            .collect();
        let data = SiteZoom {
            profiles: keep,
            dirty_since: None,
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&data) {
            let _ = std::fs::write(Self::path(), bytes);
        }
    }
}

/// Stav, podle kterého se kreslí ikony nástrojové lišty.
struct ToolbarState {
    sidebar_visible: bool,
    loading: bool,
    can_stop: bool,
    can_back: bool,
    can_forward: bool,
    back_steps: usize,
    forward_steps: usize,
    /// Baňka: `None` = v tomto tabu není (Blink, stránka Telsonu), jinak zapnutá?
    flask: Option<bool>,
    /// Běžící stahování a jejich průběh.
    downloads: (usize, Option<f32>),
    /// Dokončené stahování, které uživatel ještě neviděl v panelu.
    downloads_done: bool,
}

/// Co se v nástrojové liště kliklo (provede se po vykreslení lišty).
enum ToolbarClick {
    Nav(NavAction),
    ToggleSidebar,
    ToggleFlask,
    /// Otevřít panel stahování.
    Downloads,
}

/// Jedna ikona nástrojové lišty.
fn toolbar_item(ui: &mut egui::Ui, item: settings::ToolbarItem, state: &ToolbarState) -> Option<ToolbarClick> {
    use chrome::{ToolIcon, tool_button};
    use settings::ToolbarItem;
    let clicked = |response: egui::Response| response.clicked();
    match item {
        ToolbarItem::Sidebar => clicked(
            ui.add(chrome::sidebar_button(state.sidebar_visible))
                .on_hover_text(t("Zobrazit / skrýt boční lištu")),
        )
        .then_some(ToolbarClick::ToggleSidebar),
        ToolbarItem::Home => clicked(ui.add(tool_button(ToolIcon::Home, false)).on_hover_text(t("Domovská stránka profilu")))
            .then_some(ToolbarClick::Nav(NavAction::Home)),
        ToolbarItem::Reload => {
            // Během načítání je místo „Znovu načíst“ tlačítko „Zastavit“.
            if state.loading && state.can_stop {
                clicked(ui.add(tool_button(ToolIcon::Stop, false)).on_hover_text(t("Zastavit načítání")))
                    .then_some(ToolbarClick::Nav(NavAction::Stop))
            } else {
                clicked(ui.add(tool_button(ToolIcon::Reload, false)).on_hover_text(t("Znovu načíst (F5)")))
                    .then_some(ToolbarClick::Nav(NavAction::Reload))
            }
        },
        ToolbarItem::Rewind => clicked(
            ui.add_enabled(state.can_back, tool_button(ToolIcon::Rewind, false))
                .on_hover_text(tr!("Na začátek historie tabu (o {steps} zpět)", steps = state.back_steps)),
        )
        .then_some(ToolbarClick::Nav(NavAction::Rewind)),
        ToolbarItem::Back => clicked(
            ui.add_enabled(state.can_back, tool_button(ToolIcon::Back, false))
                .on_hover_text(t("Zpět (Alt+šipka vlevo)")),
        )
        .then_some(ToolbarClick::Nav(NavAction::Back)),
        ToolbarItem::Forward => clicked(
            ui.add_enabled(state.can_forward, tool_button(ToolIcon::Forward, false))
                .on_hover_text(t("Vpřed (Alt+šipka vpravo)")),
        )
        .then_some(ToolbarClick::Nav(NavAction::Forward)),
        ToolbarItem::FastForward => clicked(
            ui.add_enabled(state.can_forward, tool_button(ToolIcon::FastForward, false))
                .on_hover_text(tr!("Na konec historie tabu (o {steps} vpřed)", steps = state.forward_steps)),
        )
        .then_some(ToolbarClick::Nav(NavAction::FastForward)),
        ToolbarItem::Download => {
            let (active, progress) = state.downloads;
            let hint = match (active, progress) {
                (0, _) => t("Stahování").to_string(),
                (n, Some(p)) => tr!("Stahování – běží {n}, hotovo {percent} %", n = n, percent = format!("{:.0}", p * 100.0)),
                (n, None) => tr!("Stahování – běží {n}", n = n),
            };
            let hint = if active == 0 && state.downloads_done { t("Stahování – dokončeno").to_string() } else { hint };
            let response = ui.add(chrome::download_button(active, progress, state.downloads_done));
            // Poloha tlačítka pro bublinu s oznámením (platí jen v tomto snímku).
            let pass = ui.ctx().cumulative_pass_nr();
            ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("telson_download_button"), (response.rect, pass)));
            clicked(response.on_hover_text(hint)).then_some(ToolbarClick::Downloads)
        },
        ToolbarItem::Flask => {
            let mut on = state.flask?;
            let response = ui.add(flask_toggle(&mut on)).on_hover_text(t(
                "Experimentální funkce Serva (WebGL 2, WebGPU, IndexedDB, Intersection Observer…) \
                 pro tento tab. Stránka se znovu načte.",
            ));
            response.changed().then_some(ToolbarClick::ToggleFlask)
        },
        ToolbarItem::User => {
            ui.add_enabled(false, tool_button(ToolIcon::User, false))
                .on_disabled_hover_text(t("Účet a synchronizace – připravujeme"));
            None
        },
    }
}

/// Adresa v adresním poli (bez kurzoru): doména výrazně, zbytek adresy šedě.
fn paint_location(ui: &egui::Ui, rect: egui::Rect, location: &str) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let strong = ui.visuals().strong_text_color();
    let weak = ui.visuals().weak_text_color();
    let mut job = egui::text::LayoutJob::default();
    let mut push = |text: &str, color: egui::Color32| {
        job.append(text, 0.0, egui::TextFormat::simple(font.clone(), color));
    };
    let host = Url::parse(location).ok().and_then(|u| u.host_str().map(str::to_string));
    match host.and_then(|h| location.find(&h).map(|start| (start, h.len()))) {
        Some((start, len)) => {
            push(&location[..start], weak);
            push(&location[start..start + len], strong);
            push(&location[start + len..], weak);
        },
        None => push(location, ui.visuals().text_color()),
    }
    job.wrap.max_rows = 1;
    let galley = ui.painter().layout_job(job);
    let pos = egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    ui.painter().with_clip_rect(rect).galley(pos, galley, strong);
}

/// Okna Telsonu, ze kterých smí být otevřené jen jedno.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panel {
    BookmarkEdit,
    About,
}

/// Co potřebuje kontextové menu tabu.
struct TabMenu<'a> {
    index: usize,
    active: bool,
    pinned: bool,
    sleeping: bool,
    muted: bool,
    engine: Engine,
    profile: u64,
    cef_available: bool,
    profiles: &'a [(u64, String, egui::Color32)],
    can_close_others: bool,
    has_right: bool,
    can_reopen: bool,
    /// Stoh, do kterého tab patří.
    stack: Option<u64>,
    /// Kam jde tab přidat do stohu: (index tabu, popisek).
    stack_targets: &'a [(usize, String)],
}

/// Kontextové menu tabu (v liště tabů i ve druhé řadě stohu).
fn tab_context_menu(ui: &mut egui::Ui, m: &TabMenu, stacks: &mut [(u64, String)]) -> Option<TabAction> {
    let mut action: Option<TabAction> = None;
    let i = m.index;
    ui.set_min_width(240.0);
    let mut pick = |ui: &mut egui::Ui, a: TabAction| {
        action = Some(a);
        ui.close();
    };
    if ui.button(if m.pinned { t("Odepnout tab") } else { t("Připnout tab") }).clicked() {
        pick(ui, TabAction::TogglePin(i));
    }
    if ui.button(t("Znovu načíst")).clicked() {
        pick(ui, TabAction::Reload(i));
    }
    if ui.button(if m.muted { t("Zapnout zvuk tabu") } else { t("Ztlumit tab") }).clicked() {
        pick(ui, TabAction::ToggleMute(i));
    }
    if ui
        .add_enabled(!m.active && !m.sleeping, egui::Button::new(t("Uspat tab")))
        .on_disabled_hover_text(t("Aktivní ani už uspaný tab uspat nejde"))
        .clicked()
    {
        pick(ui, TabAction::Sleep(i));
    }
    if ui.button(t("Duplikovat tab")).clicked() {
        pick(ui, TabAction::Duplicate(i));
    }
    let other = match m.engine {
        Engine::Servo => t("Otevřít v jádře Blink"),
        Engine::Blink => t("Otevřít v jádře Servo"),
    };
    if ui
        .add_enabled(m.engine == Engine::Blink || m.cef_available, egui::Button::new(other))
        .clicked()
    {
        pick(ui, TabAction::SwitchEngine(i));
    }
    let mut chosen: Option<TabAction> = None;
    ui.menu_button(t("Přesunout do profilu"), |ui| {
        for (profile_id, name, color) in m.profiles {
            ui.horizontal(|ui| {
                profile_dot(ui, *color);
                let here = *profile_id == m.profile;
                if ui.add_enabled(!here, egui::Button::new(name).frame(false)).clicked() {
                    chosen = Some(TabAction::SwitchProfile(i, *profile_id));
                    ui.close();
                }
            });
        }
    });

    // -- Stohy --
    ui.separator();
    match m.stack {
        Some(stack) => {
            if let Some((_, name)) = stacks.iter_mut().find(|(id, _)| *id == stack) {
                ui.horizontal(|ui| {
                    ui.label(t("Název stohu:"));
                    ui.add(egui::TextEdit::singleline(name).hint_text(t("podle tabu")).desired_width(140.0));
                });
            }
            if ui.button(t("Vyjmout tab ze stohu")).clicked() {
                chosen = Some(TabAction::RemoveFromStack(i));
                ui.close();
            }
            if ui.button(t("Rozložit stoh")).clicked() {
                chosen = Some(TabAction::Unstack(stack));
                ui.close();
            }
            if ui.button(t("Zavřít celý stoh")).clicked() {
                chosen = Some(TabAction::CloseStack(stack));
                ui.close();
            }
        },
        None => {
            let targets: Vec<&(usize, String)> = m.stack_targets.iter().filter(|(index, _)| *index != i).collect();
            ui.add_enabled_ui(!m.pinned && !targets.is_empty(), |ui| {
                ui.menu_button(t("Přidat do stohu s…"), |ui| {
                    egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
                        for (target, label) in &targets {
                            if ui.button(label).clicked() {
                                chosen = Some(TabAction::AddToStack { tab: i, target: *target });
                                ui.close();
                            }
                        }
                    });
                });
            });
        },
    }
    if ui
        .button(t("Seskupit taby podle domény"))
        .on_hover_text(t("Taby ze stejného webu se spojí do stohů"))
        .clicked()
    {
        chosen = Some(TabAction::StackByHost);
        ui.close();
    }

    ui.separator();
    if ui.add(egui::Button::new(t("Zavřít tab")).shortcut_text("Ctrl+W")).clicked() {
        chosen = Some(TabAction::Close(i));
        ui.close();
    }
    if ui.add_enabled(m.can_close_others, egui::Button::new(t("Zavřít ostatní taby"))).clicked() {
        chosen = Some(TabAction::CloseOthers(i));
        ui.close();
    }
    if ui.add_enabled(m.has_right, egui::Button::new(t("Zavřít taby vpravo"))).clicked() {
        chosen = Some(TabAction::CloseRight(i));
        ui.close();
    }
    ui.separator();
    if ui
        .add_enabled(
            m.can_reopen,
            egui::Button::new(t("Znovu otevřít zavřený tab")).shortcut_text("Ctrl+Shift+T"),
        )
        .clicked()
    {
        chosen = Some(TabAction::ReopenClosed);
        ui.close();
    }
    chosen.or(action)
}

/// Přepínač pohledu vlevo v liště tabů: všechny profily, jeden profil, nebo skupina.
fn view_switcher(
    ui: &mut egui::Ui,
    profiles: &Profiles,
    current: View,
    action: &mut Option<View>,
    manage_profiles: &mut bool,
) {
    // U profilu a skupiny místo pro barevnou tečku (znak ● písmo egui nemá).
    let label = match profiles.view_color(current) {
        Some(_) => format!("     {}", profiles.view_name(current)),
        None => profiles.view_name(current),
    };
    let text = match profiles.view_color(current) {
        Some(color) => egui::RichText::new(label).color(color).strong(),
        None => egui::RichText::new(label).strong(),
    };
    let response = ui.menu_button(text, |ui| {
        if ui.selectable_label(current == View::All, t("Všechny profily")).clicked() {
            *action = Some(View::All);
            ui.close();
        }
        ui.separator();
        ui.weak(t("Profil"));
        for profile in profiles.all() {
            ui.horizontal(|ui| {
                profile_dot(ui, profile.color32());
                let view = View::Profile(profile.id);
                if ui.selectable_label(current == view, &profile.name).clicked() {
                    *action = Some(view);
                    ui.close();
                }
            });
        }
        if !profiles.groups().is_empty() {
            ui.separator();
            ui.weak(t("Skupina"));
            for group in profiles.groups() {
                ui.horizontal(|ui| {
                    profile_dot(ui, group.color32());
                    let view = View::Group(group.id);
                    let response = ui
                        .add_enabled_ui(!group.members.is_empty(), |ui| {
                            ui.selectable_label(current == view, &group.name)
                        })
                        .inner
                        .on_disabled_hover_text(t("Skupina zatím nemá žádné profily"));
                    if response.clicked() {
                        *action = Some(view);
                        ui.close();
                    }
                });
            }
        }
        ui.separator();
        if ui.button(t("Spravovat profily a skupiny…")).clicked() {
            *manage_profiles = true;
            ui.close();
        }
    });
    if let Some(color) = profiles.view_color(current) {
        let rect = response.response.rect;
        let center = egui::pos2(rect.left() + ui.spacing().button_padding.x + 5.0, rect.center().y);
        ui.painter().circle_filled(center, 5.0, color);
    }
    response
        .response
        .on_hover_text(t("Pohled: se kterými profily právě pracuješ"));
}

/// Malé barevné kolečko profilu (v nabídce profilů).
fn profile_dot(ui: &mut egui::Ui, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 5.0, color);
}
