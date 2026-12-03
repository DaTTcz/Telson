//! Jádro Blink přes CEF (Chromium Embedded Framework, crate `cef` od Tauri).
//!
//! * CEF běží ve více procesech – renderer, GPU atd. jsou kopie naší binárky spuštěné
//!   s přepínačem `--type=…`. Proto `start_subprocess_or_continue()` musí být úplně
//!   první věc v `main()`.
//! * Stránky se vykreslují „windowless“ (off-screen): CEF nám v `on_paint` pošle obraz
//!   v paměti (BGRA). My si ho jen zkopírujeme a při kreslení nahrajeme do vlastní GL
//!   textury – jen změněnou oblast a bez převodu barev (BGRA→RGBA prohodí GPU swizzlem).
//! * Linux: smyčku CEF pumpujeme sami (`external_message_pump`) voláním `do_message_loop_work()`.
//! * Windows: CEF běží na vlastním vlákně (`multi_threaded_message_loop`) – pumpování
//!   z hlavního vlákna se na Windows zasekávalo. Obsluha CEF (handlery) pak běží na
//!   vlákně CEF, proto je stav stránek chráněný společným zámkem (`page_lock`), stránky
//!   a profily se zakládají na vlákně CEF (`run_on_ui`) a překreslení žádá `set_waker`.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::collections::HashMap;
use std::os::raw::c_int;

/// Typ nativního kurzoru v `on_cursor_change` (makra CEF neberou `#[cfg]` u parametrů).
#[cfg(not(windows))]
type CursorHandle = std::os::raw::c_ulong;
#[cfg(windows)]
type CursorHandle = cef::sys::HCURSOR;
use std::rc::Rc;
use std::sync::Arc;

use cef::args::Args;
use cef::*;
use glow::HasContext;
use url::Url;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent as WinitKeyEvent, MouseButton, MouseScrollDelta};
use winit::keyboard::{Key as WinitKey, KeyCode, ModifiersState, PhysicalKey};
use winit::platform::scancode::PhysicalKeyExtScancode;
use winit::window::Window;

use crate::page_controls::{
    ContextInfo, ControlEvent, ControlResponse, DialogKind, EditCommand, PageControl,
};

/// Pixely na jeden „řádek“ kolečka myši.
const WHEEL_LINE_PX: f32 = 100.0;
// Příznaky tlačítek myši pro CEF (cef_event_flags_t).
const FLAG_LEFT: u32 = 16;
const FLAG_MIDDLE: u32 = 32;
const FLAG_RIGHT: u32 = 64;
// Příznaky modifikátorů pro CEF.
const FLAG_SHIFT: u32 = 2;
const FLAG_CONTROL: u32 = 4;
const FLAG_ALT: u32 = 8;
const FLAG_COMMAND: u32 = 128;

// ---- Start procesu a inicializace ----------------------------------------------------------

/// Název zprávy, kterou proces se stránkou (renderer) pošle hlavnímu procesu svůj PID.
const PID_MESSAGE: &str = "telson_renderer_pid";

wrap_app! {
    struct TelsonCefApp;

    impl App {
        // Windows: hlavní smyčka se zasekla uvnitř prvního do_message_loop_work, zatímco
        // grafický proces Blinku visel při startu (ANGLE / Direct3D). Stránky Blinku
        // kreslíme stejně z obrazu v paměti (on_paint), GPU proces nepotřebujeme –
        // vypnout ho a kreslit softwarově.
        fn on_before_command_line_processing(
            &self,
            process_type: Option<&CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            #[cfg(not(windows))]
            let _ = (process_type, command_line);
            #[cfg(windows)]
            let kind = process_type.map(|t| t.to_string()).unwrap_or_default();
            #[cfg(windows)]
            if kind.is_empty()
                && let Some(command_line) = command_line
            {
                for switch in ["disable-gpu", "disable-gpu-compositing"] {
                    command_line.append_switch(Some(&CefString::from(switch)));
                }
            }
            #[cfg(not(windows))]
            let _ = command_line;
        }

        fn render_process_handler(&self) -> Option<RenderProcessHandler> {
            Some(TelsonRenderProcessHandler::new())
        }
    }
}

// Běží v procesu se stránkou (renderer). Po vytvoření JavaScriptu hlavního rámu
// pošle hlavnímu procesu svůj PID – podle něj pak měříme paměť tabu. Při přechodu
// na jiný web může stránka dostat nový proces, proto se posílá při každé navigaci.
wrap_render_process_handler! {
    struct TelsonRenderProcessHandler;

    impl RenderProcessHandler {
        fn on_context_created(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _context: Option<&mut V8Context>,
        ) {
            let Some(frame) = frame else { return };
            if frame.is_main() == 0 {
                return;
            }
            let Some(mut message) = process_message_create(Some(&CefString::from(PID_MESSAGE))) else {
                return;
            };
            if let Some(args) = message.argument_list() {
                args.set_int(0, std::process::id() as c_int);
            }
            frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
        }
    }
}

/// Co potřebujeme podržet mezi `execute_process` a `initialize`.
pub struct CefStartup {
    args: Args,
    app: cef::App,
}

/// Musí se zavolat jako první v `main()`.
///
/// * V podprocesu CEF (renderer, GPU…) vrátí `Err(kód)` – `main` má hned skončit s tímto kódem.
/// * V hlavním procesu vrátí `Ok(CefStartup)` pro pozdější `CefEngine::initialize`.
pub fn start_subprocess_or_continue() -> Result<CefStartup, i32> {
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);

    let args = Args::new();
    let mut app = TelsonCefApp::new();
    let code = execute_process(Some(args.as_main_args()), Some(&mut app), std::ptr::null_mut());
    if code >= 0 {
        // Jsme podproces CEF – ten si svou práci udělal v execute_process.
        return Err(code);
    }
    Ok(CefStartup { args, app })
}

/// Windows: složka s CEF (`<program>\cef`), když v ní je `libcef.dll`. V balíčku je CEF
/// v podsložce, protože má vlastní `libEGL.dll` / `libGLESv2.dll` (ANGLE) se stejným
/// názvem jako ty, které potřebuje Servo vedle `telson.exe`. Ve vývojovém sestavení
/// (cargo) leží CEF vedle programu → `None`.
#[cfg(windows)]
pub fn cef_dll_dir() -> Option<std::path::PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.join("cef");
    dir.join("libcef.dll").is_file().then_some(dir)
}

/// Windows: přidá složku CEF k hledání knihoven (`SetDllDirectoryW`). `libcef.dll` je
/// načítaná odloženě (`/DELAYLOAD` v build.rs), takže se najde až tady. Složka programu
/// má při hledání dál přednost – Servo tak dostane své `libEGL.dll`, CEF si svoje bere
/// ze své složky.
#[cfg(windows)]
pub fn use_cef_dll_dir() {
    unsafe extern "system" {
        fn SetDllDirectoryW(path: *const u16) -> i32;
    }
    if let Some(dir) = cef_dll_dir() {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        unsafe {
            SetDllDirectoryW(wide.as_ptr());
        }
    }
}

/// Běžící CEF v hlavním procesu.
pub struct CefEngine {
    _startup: CefStartup,
    /// Request context pro každý profil – vlastní cookies, cache, úložiště.
    contexts: RefCell<HashMap<u64, RequestContext>>,
}

impl CefEngine {
    /// Inicializuje CEF. Při chybě vrátí `None` (Telson pak poběží jen se Servem).
    pub fn initialize(mut startup: CefStartup) -> Option<Self> {
        // Všechny složky profilů musí ležet uvnitř root_cache_path (požadavek CEF).
        let cache_dir = crate::profiles::cef_root_dir();
        let _ = std::fs::create_dir_all(&cache_dir);

        let settings = Settings {
            windowless_rendering_enabled: 1,
            external_message_pump: if cfg!(windows) { 0 } else { 1 },
            multi_threaded_message_loop: if cfg!(windows) { 1 } else { 0 },
            // Sandbox na Linuxu vyžaduje setuid helper – pro vývoj ho vypínáme.
            no_sandbox: 1,
            root_cache_path: CefString::from(cache_dir.to_string_lossy().as_ref()),
            ..Default::default()
        };
        // Windows: výpis CEF do %APPDATA%\Telson\cef.log (vydání nemá konzoli).
        #[cfg(windows)]
        let settings = Settings {
            log_file: CefString::from(crate::profiles::data_dir().join("cef.log").to_string_lossy().as_ref()),
            ..settings
        };
        // Windows: CEF v podsložce cef\ – zdroje (.pak, icudtl.dat) a jazyky odtud.
        #[cfg(windows)]
        let settings = match cef_dll_dir() {
            Some(dir) => Settings {
                resources_dir_path: CefString::from(dir.to_string_lossy().as_ref()),
                locales_dir_path: CefString::from(dir.join("locales").to_string_lossy().as_ref()),
                ..settings
            },
            None => settings,
        };

        let ok = initialize(
            Some(startup.args.as_main_args()),
            Some(&settings),
            Some(&mut startup.app),
            std::ptr::null_mut(),
        );
        if ok != 1 {
            eprintln!(
                "Telson: CEF (Blink) se nepodařilo spustit (kód {ok}). Neběží ještě jiný Telson \
                 nebo zbytky jeho procesů? (ps aux | grep telson)"
            );
            return None;
        }
        Some(Self {
            _startup: startup,
            contexts: RefCell::new(HashMap::new()),
        })
    }

    /// Request context profilu (vytvoří se při prvním použití a pak se sdílí mezi taby).
    fn context_for(&self, profile: &crate::profiles::Profile) -> Option<RequestContext> {
        if let Some(context) = self.contexts.borrow().get(&profile.id) {
            return Some(context.clone());
        }
        let cache_path = match crate::profiles::cef_profile_dir(profile) {
            Some(dir) => {
                let _ = std::fs::create_dir_all(&dir);
                CefString::from(dir.to_string_lossy().as_ref())
            },
            // Dočasný profil: prázdná cesta = data jen v paměti (jako anonymní okno).
            None => CefString::default(),
        };
        let settings = RequestContextSettings {
            cache_path,
            persist_session_cookies: 1,
            ..Default::default()
        };
        // Chromium zakládá profil na disku asynchronně a stránku (synchronně) lze
        // vytvořit až nad hotovým profilem – počkáme na `on_request_context_initialized`.
        let ready = Arc::new(AtomicBool::new(false));
        let mut handler = TelsonRequestContextHandler::new(ready.clone());
        // Windows: zakládá se na vlákně CEF (multi_threaded_message_loop).
        let context = if cfg!(windows) {
            run_on_ui(move || request_context_create_context(Some(&settings), Some(&mut handler)).map(SendBox))
                .flatten()
                .map(|b| b.0)?
        } else {
            request_context_create_context(Some(&settings), Some(&mut handler))?
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !ready.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
            if !cfg!(windows) {
                do_message_loop_work();
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if !ready.load(Ordering::Acquire) {
            eprintln!("Telson: CEF – profil {} se nepřipravil včas.", profile.id);
            return None;
        }
        self.contexts
            .borrow_mut()
            .insert(profile.id, context.clone());
        Some(context)
    }

    /// Zapomene request context smazaného profilu.
    pub fn forget_profile(&self, profile_id: u64) {
        self.contexts.borrow_mut().remove(&profile_id);
    }

    /// Nechá CEF zpracovat čekající práci. Volat pravidelně (cca 100× za sekundu).
    pub fn pump(&self) {
        // Windows: CEF má vlastní vlákno se smyčkou, nepumpuje se.
        if cfg!(windows) {
            return;
        }
        do_message_loop_work();
    }

    /// Otevře novou stránku v jádru Blink v daném profilu.
    pub fn open(
        &self,
        url: &Url,
        window: Rc<Window>,
        profile: &crate::profiles::Profile,
    ) -> Option<CefView> {
        let context = self.context_for(profile);
        if context.is_none() {
            eprintln!("Telson: CEF – data profilu {} se nepodařilo otevřít.", profile.id);
        }
        CefView::new(url, window, context, profile.id)
    }

    /// Ukončení CEF – volat až po zavření všech stránek, těsně před koncem programu.
    pub fn shutdown(self) {
        // Necháme CEF dokončit zavírání prohlížečů.
        for _ in 0..20 {
            if !cfg!(windows) {
                do_message_loop_work();
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        shutdown();
    }
}

// Dá vědět, že je profil (request context) připravený.
wrap_request_context_handler! {
    struct TelsonRequestContextHandler {
        ready: Arc<AtomicBool>,
    }

    impl RequestContextHandler {
        fn on_request_context_initialized(&self, _request_context: Option<&mut RequestContext>) {
            self.ready.store(true, Ordering::Release);
        }
    }
}

// ---- Stav jedné stránky, sdílený s handlery CEF --------------------------------------------

#[derive(Default)]
struct PageState {
    window: Option<Rc<Window>>,
    /// Velikost plochy ve fyzických pixelech.
    size_px: (u32, u32),
    scale: f32,
    /// Poslední snímek od CEF (BGRA, šířka × výška).
    buffer: Vec<u8>,
    buffer_size: (i32, i32),
    /// Oblast, která se od posledního nahrání do GPU změnila (x, y, šířka, výška).
    dirty: Option<(i32, i32, i32, i32)>,
    /// Změnila se velikost snímku – texturu je potřeba založit znovu.
    resized: bool,
    title: Option<String>,
    url: Option<String>,
    /// Text pro stavový řádek (adresa odkazu pod myší).
    status: Option<String>,
    /// Zvuk: které rámy stránky (podle adresy) právě hrají, a ztlumení.
    audio_frames: std::collections::HashMap<String, bool>,
    /// PID procesu se stránkou (renderer) – pro paměť tabu.
    renderer_pid: Option<u32>,
    /// Kolik stránek je v historii před a za aktuální.
    history_steps: (usize, usize),
    /// Profil stránky (stahování patří profilu).
    profile: u64,
    loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
    cursor: Option<CursorType>,
    /// Adresy, které chtěla stránka otevřít v novém okně – otevřeme je jako nové taby.
    popups: Vec<String>,
    /// Zprávy skriptu hesel (JSON, jen z hlavního rámu) – krok89.
    password_messages: Vec<String>,
    /// Text, který je ve stránce právě označený (pro Ctrl+C/X).
    selection: String,
    /// Stažená ikona stránky (RGBA, šířka, výška) a příznak, že je nová.
    favicon: Option<(usize, usize, Vec<u8>)>,
    favicon_dirty: bool,
    /// Rozbalovací seznam (`<select>`) – Blink ho kreslí sám jako samostatný snímek.
    /// Poloha v bodech (DIP) relativně ke stránce.
    popup_rect: Option<(i32, i32, i32, i32)>,
    popup_buffer: Vec<u8>,
    popup_size: (i32, i32),
    popup_dirty: bool,
    /// Kontextové menu a dialogy pro tab.
    control_events: Vec<ControlEvent>,
    /// Text označený v okamžiku otevření kontextového menu.
    menu_selection: String,
    /// Dialog JavaScriptu, na jehož výsledek stránka čeká.
    dialog_callback: Option<JsdialogCallback>,
    /// Výsledek hledání na stránce: (počet nálezů, aktivní od 1).
    find_result: Option<(usize, usize)>,
    /// Výběr souborů (`<input type=file>`), na jehož výsledek stránka čeká.
    file_callback: Option<FileDialogCallback>,
    /// Windows: poslední známé přiblížení (úroveň CEF). `zoom_level()` vrací správnou
    /// hodnotu jen na vlákně CEF – čte se při změně stavu načítání a při nastavení.
    zoom_level: f64,
}

thread_local! {
    /// Systémová schránka. Chromium v režimu bez okna píše do schránky X11, kterou
    /// Wayland bez okna s fokusem nepřevezme – proto kopírujeme a vkládáme sami.
    /// Instance musí žít po celou dobu běhu, jinak by obsah schránky zmizel.
    static CLIPBOARD: RefCell<Option<arboard::Clipboard>> =
        RefCell::new(arboard::Clipboard::new().ok());
}

pub fn clipboard_set(text: &str) {
    CLIPBOARD.with_borrow_mut(|clipboard| {
        if let Some(clipboard) = clipboard {
            if let Err(error) = clipboard.set_text(text) {
                log::warn!("Zápis do schránky selhal: {error}");
            }
        }
    });
}

fn clipboard_get() -> Option<String> {
    CLIPBOARD.with_borrow_mut(|clipboard| clipboard.as_mut()?.get_text().ok())
}

// ---- Vlákna (Windows: CEF na vlastním vlákně) --------------------------------------------

/// Společný zámek stavu všech stránek CEF. Je **vícenásobný** pro stejné vlákno (jako
/// dřívější `RefCell` – vnořené čtení projde), mezi vlákny (hlavní × CEF) se čeká.
/// Na Linuxu běží všechno v hlavním vlákně a zámek nic nestojí.
struct PageLock {
    owner: Mutex<(Option<std::thread::ThreadId>, usize)>,
    free: Condvar,
}

static PAGE_LOCK: PageLock = PageLock {
    owner: Mutex::new((None, 0)),
    free: Condvar::new(),
};

/// Držení zámku `PAGE_LOCK`; uvolní se zahozením.
struct PageLockToken;

fn page_lock() -> PageLockToken {
    let me = std::thread::current().id();
    let mut owner = PAGE_LOCK.owner.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        match owner.0 {
            None => {
                *owner = (Some(me), 1);
                break;
            },
            Some(thread) if thread == me => {
                owner.1 += 1;
                break;
            },
            Some(_) => owner = PAGE_LOCK.free.wait(owner).unwrap_or_else(|e| e.into_inner()),
        }
    }
    PageLockToken
}

impl Drop for PageLockToken {
    fn drop(&mut self) {
        let mut owner = PAGE_LOCK.owner.lock().unwrap_or_else(|e| e.into_inner());
        owner.1 = owner.1.saturating_sub(1);
        if owner.1 == 0 {
            owner.0 = None;
            PAGE_LOCK.free.notify_all();
        }
    }
}

/// `RefCell` chráněný zámkem `PAGE_LOCK` – lze sdílet mezi hlavním vláknem a vláknem CEF.
/// Typy CEF jsou počítané odkazy bezpečné pro vlákna; přístup k obsahu hlídá zámek.
struct LockedCell<T> {
    cell: RefCell<T>,
}

unsafe impl<T> Send for LockedCell<T> {}
unsafe impl<T> Sync for LockedCell<T> {}

/// Výpůjčka obsahu `LockedCell`. Pořadí polí: nejdřív se vrátí výpůjčka, pak zámek.
struct Locked<R> {
    value: R,
    _lock: PageLockToken,
}

impl<R: std::ops::Deref> std::ops::Deref for Locked<R> {
    type Target = R::Target;
    fn deref(&self) -> &R::Target {
        &self.value
    }
}

impl<R: std::ops::DerefMut> std::ops::DerefMut for Locked<R> {
    fn deref_mut(&mut self) -> &mut R::Target {
        &mut self.value
    }
}

impl<T> LockedCell<T> {
    fn new(value: T) -> Self {
        Self { cell: RefCell::new(value) }
    }

    fn borrow(&self) -> Locked<std::cell::Ref<'_, T>> {
        let lock = page_lock();
        Locked { value: self.cell.borrow(), _lock: lock }
    }

    fn borrow_mut(&self) -> Locked<std::cell::RefMut<'_, T>> {
        let lock = page_lock();
        Locked { value: self.cell.borrow_mut(), _lock: lock }
    }
}

/// Globální proměnná chráněná zámkem (náhrada `thread_local!`, které by na Windows
/// mělo pro vlákno CEF jinou kopii než pro hlavní vlákno).
struct GlobalCell<T> {
    cell: std::sync::LazyLock<RefCell<T>>,
}

unsafe impl<T> Sync for GlobalCell<T> {}

impl<T> GlobalCell<T> {
    const fn new(init: fn() -> RefCell<T>) -> Self {
        Self { cell: std::sync::LazyLock::new(init) }
    }

    fn with<R>(&self, f: impl FnOnce(&RefCell<T>) -> R) -> R {
        let _lock = page_lock();
        f(&self.cell)
    }
}

/// Obal hodnoty, kterou posíláme mezi vlákny (typy CEF nejsou v Rustu označené `Send`).
struct SendBox<T>(T);
unsafe impl<T> Send for SendBox<T> {}

/// Práce pro vlákno CEF.
struct UiJob(Box<dyn FnOnce()>);
unsafe impl Send for UiJob {}

wrap_task! {
    struct TelsonUiTask {
        job: Arc<Mutex<Option<UiJob>>>,
    }

    impl Task {
        fn execute(&self) {
            let job = self.job.lock().ok().and_then(|mut job| job.take());
            if let Some(job) = job {
                (job.0)();
            }
        }
    }
}

/// Spustí `f` na vlákně CEF (UI) a počká na výsledek (nejvýš 10 s).
/// Volat jen bez držení zámku stránek (obsluha CEF ho může potřebovat).
fn run_on_ui<T: 'static>(f: impl FnOnce() -> T + 'static) -> Option<T> {
    let (sender, receiver) = std::sync::mpsc::channel::<SendBox<T>>();
    let job = UiJob(Box::new(move || {
        let _ = sender.send(SendBox(f()));
    }));
    let mut task = TelsonUiTask::new(Arc::new(Mutex::new(Some(job))));
    if post_task(ThreadId::UI, Some(&mut task)) != 1 {
        eprintln!("Telson: CEF – úlohu pro vlákno CEF se nepodařilo zařadit.");
        return None;
    }
    match receiver.recv_timeout(std::time::Duration::from_secs(10)) {
        Ok(value) => Some(value.0),
        Err(_) => {
            eprintln!("Telson: CEF – vlákno CEF neodpovědělo do 10 s.");
            None
        },
    }
}

/// Jak probudit hlavní smyčku z vlákna CEF (Windows). Nastaví `main` při spuštění.
static WAKER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

pub fn set_waker(wake: impl Fn() + Send + Sync + 'static) {
    let _ = WAKER.set(Box::new(wake));
}

type Shared = Arc<LockedCell<PageState>>;

impl PageState {
    fn request_redraw(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        } else if let Some(wake) = WAKER.get() {
            wake();
        }
    }
}

#[derive(Clone)]
struct Handlers {
    state: Shared,
}

wrap_render_handler! {
    struct TelsonRenderHandler {
        h: Handlers,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            let Some(rect) = rect else { return };
            let state = self.h.state.borrow();
            let scale = if state.scale > 0.0 { state.scale } else { 1.0 };
            // CEF chce velikost v logických bodech (DIP), nesmí být nulová.
            rect.x = 0;
            rect.y = 0;
            rect.width = ((state.size_px.0 as f32 / scale) as c_int).max(1);
            rect.height = ((state.size_px.1 as f32 / scale) as c_int).max(1);
        }

        fn screen_info(
            &self,
            _browser: Option<&mut Browser>,
            screen_info: Option<&mut ScreenInfo>,
        ) -> c_int {
            let Some(screen_info) = screen_info else { return 0 };
            let scale = self.h.state.borrow().scale;
            screen_info.device_scale_factor = if scale > 0.0 { scale } else { 1.0 };
            1
        }

        fn on_popup_show(&self, _browser: Option<&mut Browser>, show: c_int) {
            let mut state = self.h.state.borrow_mut();
            if show == 0 {
                state.popup_rect = None;
                state.popup_buffer.clear();
                state.popup_size = (0, 0);
            }
            state.request_redraw();
        }

        fn on_popup_size(&self, _browser: Option<&mut Browser>, rect: Option<&Rect>) {
            let Some(rect) = rect else { return };
            let mut state = self.h.state.borrow_mut();
            state.popup_rect = Some((rect.x, rect.y, rect.width, rect.height));
            state.request_redraw();
        }

        fn on_text_selection_changed(
            &self,
            _browser: Option<&mut Browser>,
            selected_text: Option<&CefString>,
            _selected_range: Option<&Range>,
        ) {
            self.h.state.borrow_mut().selection =
                selected_text.map(|t| t.to_string()).unwrap_or_default();
        }

        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            dirty_rects: Option<&[Rect]>,
            buffer: *const u8,
            width: c_int,
            height: c_int,
        ) {
            if buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            let len = width as usize * height as usize * 4;
            // SAFETY: CEF garantuje platnost bufferu BGRA width*height*4 po dobu volání.
            let bgra = unsafe { std::slice::from_raw_parts(buffer, len) };

            let mut state = self.h.state.borrow_mut();
            // Rozbalovací seznam: celý snímek zvlášť, kreslíme ho přes stránku.
            if type_ == PaintElementType::POPUP {
                state.popup_buffer.clear();
                state.popup_buffer.extend_from_slice(bgra);
                state.popup_size = (width, height);
                state.popup_dirty = true;
                state.request_redraw();
                return;
            }
            if type_ != PaintElementType::VIEW {
                return;
            }
            if state.buffer_size != (width, height) || state.buffer.len() != len {
                state.buffer_size = (width, height);
                state.buffer = bgra.to_vec();
                state.resized = true;
                state.dirty = Some((0, 0, width, height));
            } else {
                // Jen kopie paměti (memcpy) – žádné zpracování pixel po pixelu.
                state.buffer.copy_from_slice(bgra);
                // Sjednotíme změněné oblasti s těmi, které ještě nejsou nahrané v GPU.
                let mut area = state.dirty;
                for r in dirty_rects.unwrap_or(&[]) {
                    let r = (r.x, r.y, r.width, r.height);
                    area = Some(match area {
                        None => r,
                        Some(a) => {
                            let x0 = a.0.min(r.0);
                            let y0 = a.1.min(r.1);
                            let x1 = (a.0 + a.2).max(r.0 + r.2);
                            let y1 = (a.1 + a.3).max(r.1 + r.3);
                            (x0, y0, x1 - x0, y1 - y0)
                        },
                    });
                }
                // Bez informace o změněné oblasti nahrajeme celý snímek.
                state.dirty = Some(area.unwrap_or((0, 0, width, height)));
            }
            state.request_redraw();
        }
    }
}

wrap_display_handler! {
    struct TelsonDisplayHandler {
        h: Handlers,
    }

    impl DisplayHandler {
        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            // Zajímá nás jen hlavní rám stránky, ne iframy.
            if frame.is_some_and(|f| f.is_main() != 1) {
                return;
            }
            let mut state = self.h.state.borrow_mut();
            state.url = url.map(|u| u.to_string());
            state.request_redraw();
        }

        fn on_favicon_urlchange(
            &self,
            browser: Option<&mut Browser>,
            icon_urls: Option<&mut CefStringList>,
        ) {
            let (Some(browser), Some(urls)) = (browser, icon_urls) else { return };
            let urls: Vec<String> = std::mem::take(urls).into_iter().collect();
            let Some(url) = urls.into_iter().next() else { return };
            let Some(host) = browser.host() else { return };
            // CEF ikonu stáhne a zmenší na nejvýš 32 px; výsledek přijde do callbacku.
            let mut callback = TelsonFaviconCallback::new(self.h.clone());
            host.download_image(Some(&CefString::from(url.as_str())), 1, 32, 0, Some(&mut callback));
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            let mut state = self.h.state.borrow_mut();
            state.title = title.map(|t| t.to_string());
            state.request_redraw();
        }

        fn on_console_message(
            &self,
            _browser: Option<&mut Browser>,
            _level: LogSeverity,
            message: Option<&CefString>,
            source: Option<&CefString>,
            _line: c_int,
        ) -> c_int {
            let Some(message) = message.map(|m| m.to_string()) else { return 0 };
            if let Some(json) = message.trim().strip_prefix(crate::audio::PASSWORD_MARKER) {
                let mut state = self.h.state.borrow_mut();
                state.password_messages.push(json.to_string());
                state.request_redraw();
                return 1;
            }
            match crate::audio::parse(&message) {
                Some(playing) => {
                    let source = source.map(|s| s.to_string()).unwrap_or_default();
                    let mut state = self.h.state.borrow_mut();
                    state.audio_frames.insert(source, playing);
                    state.request_redraw();
                    // 1 = zprávu jsme zpracovali, do konzole nepatří.
                    1
                },
                None => 0,
            }
        }

        fn on_status_message(&self, _browser: Option<&mut Browser>, value: Option<&CefString>) {
            let mut state = self.h.state.borrow_mut();
            state.status = value.map(|v| v.to_string()).filter(|v| !v.is_empty());
            state.request_redraw();
        }

        fn on_cursor_change(
            &self,
            _browser: Option<&mut Browser>,
            _cursor: CursorHandle,
            type_: CursorType,
            _custom_cursor_info: Option<&CursorInfo>,
        ) -> c_int {
            let mut state = self.h.state.borrow_mut();
            state.cursor = Some(type_);
            state.request_redraw();
            // 1 = kurzor nastavíme sami (CEF nemá vlastní okno).
            1
        }
    }
}

wrap_download_image_callback! {
    struct TelsonFaviconCallback {
        h: Handlers,
    }

    impl DownloadImageCallback {
        fn on_download_image_finished(
            &self,
            _image_url: Option<&CefString>,
            _http_status_code: c_int,
            image: Option<&mut Image>,
        ) {
            let Some(image) = image else { return };
            let (mut w, mut h) = (0, 0);
            let Some(bitmap) = image.as_bitmap(
                1.0,
                ColorType::RGBA_8888,
                AlphaType::POSTMULTIPLIED,
                Some(&mut w),
                Some(&mut h),
            ) else {
                return;
            };
            if w <= 0 || h <= 0 {
                return;
            }
            let mut data = vec![0u8; bitmap.size()];
            bitmap.data(Some(&mut data), 0);
            if data.len() < (w * h * 4) as usize {
                return;
            }
            let mut state = self.h.state.borrow_mut();
            state.favicon = Some((w as usize, h as usize, data));
            state.favicon_dirty = true;
            state.request_redraw();
        }
    }
}

// ---- Stahování ------------------------------------------------------------------------------

/// Ovládání běžících stahování (pozastavit / pokračovat / zrušit) podle ID v CEF.
static DOWNLOAD_CALLBACKS: GlobalCell<HashMap<u32, DownloadItemCallback>> =
    GlobalCell::new(|| RefCell::new(HashMap::new()));
/// Stahování, která uživatel zrušil – zrušíme je při další zprávě od CEF.
static DOWNLOAD_COMMANDS: GlobalCell<HashMap<u32, DownloadCommand>> =
    GlobalCell::new(|| RefCell::new(HashMap::new()));

/// Co udělat s běžícím stahováním.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadCommand {
    Pause,
    Resume,
    Cancel,
}

/// Pozastaví / obnoví / zruší stahování v CEF.
pub fn control_download(cef_id: u32, command: DownloadCommand) {
    let done = DOWNLOAD_CALLBACKS.with(|callbacks| {
        let callbacks = callbacks.borrow();
        let Some(callback) = callbacks.get(&cef_id) else { return false };
        match command {
            DownloadCommand::Pause => callback.pause(),
            DownloadCommand::Resume => callback.resume(),
            DownloadCommand::Cancel => callback.cancel(),
        }
        true
    });
    if !done {
        DOWNLOAD_COMMANDS.with(|c| c.borrow_mut().insert(cef_id, command));
    }
}

fn download_event(h: &Handlers, item: &DownloadItem) -> crate::downloads::DownloadEvent {
    use crate::downloads::DownloadState;
    let state = if item.is_complete() != 0 {
        DownloadState::Done
    } else if item.is_canceled() != 0 {
        DownloadState::Canceled
    } else if item.is_interrupted() != 0 {
        DownloadState::Failed
    } else if item.is_paused() != 0 {
        DownloadState::Paused
    } else {
        DownloadState::Running
    };
    let path = std::path::PathBuf::from(CefString::from(&item.full_path()).to_string());
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| CefString::from(&item.suggested_file_name()).to_string());
    let total = item.total_bytes();
    crate::downloads::DownloadEvent {
        cef_id: item.id(),
        url: CefString::from(&item.url()).to_string(),
        path,
        file_name,
        profile: h.state.borrow().profile,
        engine: crate::Engine::Blink,
        received: item.received_bytes().max(0) as u64,
        total: (total > 0).then_some(total as u64),
        speed: item.current_speed().max(0) as u64,
        state,
    }
}

// Stahování v Blinku: soubor rovnou do složky pro stahování (bez dialogu), průběh
// hlásíme seznamu stahování Telsonu.
wrap_download_handler! {
    struct TelsonDownloadHandler {
        h: Handlers,
    }

    impl DownloadHandler {
        fn can_download(
            &self,
            _browser: Option<&mut Browser>,
            _url: Option<&CefString>,
            _request_method: Option<&CefString>,
        ) -> c_int {
            1
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> c_int {
            let Some(callback) = callback else { return 0 };
            let name = suggested_name.map(|n| n.to_string()).unwrap_or_default();
            // „Uložit jako“ určilo cestu předem, jinak do složky pro stahování.
            let target = download_item
                .as_ref()
                .and_then(|item| {
                    crate::downloads::take_save_target(&CefString::from(&item.original_url()).to_string())
                        .or_else(|| crate::downloads::take_save_target(&CefString::from(&item.url()).to_string()))
                });
            let path = match target {
                Some(path) => {
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    path
                },
                None => {
                    let directory = crate::downloads::directory();
                    let _ = std::fs::create_dir_all(&directory);
                    crate::downloads::unique_path(&directory, &name)
                },
            };
            callback.cont(Some(&CefString::from(path.to_string_lossy().as_ref())), 0);
            if let Some(item) = download_item {
                let mut event = download_event(&self.h, item);
                event.path = path.clone();
                event.file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name);
                crate::downloads::push_event(event);
                self.h.state.borrow().request_redraw();
            }
            1
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            callback: Option<&mut DownloadItemCallback>,
        ) {
            let Some(item) = download_item else { return };
            let id = item.id();
            let finished = item.is_complete() != 0 || item.is_canceled() != 0 || item.is_interrupted() != 0;
            if let Some(callback) = callback {
                // Příkaz, který přišel dřív, než CEF dal ovládání.
                if let Some(command) = DOWNLOAD_COMMANDS.with(|c| c.borrow_mut().remove(&id)) {
                    match command {
                        DownloadCommand::Pause => callback.pause(),
                        DownloadCommand::Resume => callback.resume(),
                        DownloadCommand::Cancel => callback.cancel(),
                    }
                }
                DOWNLOAD_CALLBACKS.with(|callbacks| {
                    let mut callbacks = callbacks.borrow_mut();
                    if finished {
                        callbacks.remove(&id);
                    } else {
                        callbacks.insert(id, callback.clone());
                    }
                });
            }
            crate::downloads::push_event(download_event(&self.h, item));
            self.h.state.borrow().request_redraw();
        }
    }
}

// Projde historii stránky a zapamatuje si, kolik stránek je před a za aktuální.
wrap_dialog_handler! {
    struct TelsonDialogHandler {
        h: Handlers,
    }

    impl DialogHandler {
        fn on_file_dialog(
            &self,
            _browser: Option<&mut Browser>,
            mode: FileDialogMode,
            _title: Option<&CefString>,
            default_file_path: Option<&CefString>,
            accept_filters: Option<&mut CefStringList>,
            _accept_extensions: Option<&mut CefStringList>,
            _accept_descriptions: Option<&mut CefStringList>,
            callback: Option<&mut FileDialogCallback>,
        ) -> c_int {
            let Some(callback) = callback else { return 0 };
            // Ukládání (`showSaveFilePicker`) zatím necháme na Chromiu – zruší se.
            if mode == FileDialogMode::SAVE {
                callback.cancel();
                return 1;
            }
            let filters: Vec<String> = accept_filters.map(|list| std::mem::take(list).into_iter().collect()).unwrap_or_default();
            let start = default_file_path.map(|p| p.to_string()).filter(|p| !p.is_empty());
            let previous = {
                let mut state = self.h.state.borrow_mut();
                let previous = state.file_callback.replace(callback.clone());
                state.control_events.push(ControlEvent::Show(PageControl::FilePicker {
                    multiple: mode == FileDialogMode::OPEN_MULTIPLE,
                    folder: mode == FileDialogMode::OPEN_FOLDER,
                    filters: crate::filepicker::extensions_from_accept(filters.iter().map(String::as_str)),
                    start,
                }));
                state.request_redraw();
                previous
            };
            if let Some(previous) = previous {
                previous.cancel();
            }
            1
        }
    }
}

wrap_find_handler! {
    struct TelsonFindHandler {
        h: Handlers,
    }

    impl FindHandler {
        fn on_find_result(
            &self,
            _browser: Option<&mut Browser>,
            _identifier: c_int,
            count: c_int,
            _selection_rect: Option<&Rect>,
            active_match_ordinal: c_int,
            _final_update: c_int,
        ) {
            let mut state = self.h.state.borrow_mut();
            state.find_result = Some((count.max(0) as usize, active_match_ordinal.max(0) as usize));
            state.request_redraw();
        }
    }
}

wrap_navigation_entry_visitor! {
    struct TelsonHistoryVisitor {
        h: Handlers,
    }

    impl NavigationEntryVisitor {
        fn visit(
            &self,
            _entry: Option<&mut NavigationEntry>,
            current: c_int,
            index: c_int,
            total: c_int,
        ) -> c_int {
            if current != 0 {
                let back = index.max(0) as usize;
                let forward = (total - index - 1).max(0) as usize;
                self.h.state.borrow_mut().history_steps = (back, forward);
            }
            1
        }
    }
}

wrap_load_handler! {
    struct TelsonLoadHandler {
        h: Handlers,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            browser: Option<&mut Browser>,
            is_loading: c_int,
            can_go_back: c_int,
            can_go_forward: c_int,
        ) {
            {
                let mut state = self.h.state.borrow_mut();
                state.loading = is_loading != 0;
                state.can_go_back = can_go_back != 0;
                state.can_go_forward = can_go_forward != 0;
                state.request_redraw();
            }
            // Kolik je v historii stránek před a za aktuální (pro „na začátek / na konec“).
            if let Some(host) = browser.and_then(|b| b.host()) {
                // Tady jsme na vlákně CEF – přiblížení je správné (nová stránka ho může vrátit).
                self.h.state.borrow_mut().zoom_level = host.zoom_level();
                let mut visitor = TelsonHistoryVisitor::new(self.h.clone());
                host.navigation_entries(Some(&mut visitor), 0);
            }
        }

        fn on_load_start(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _transition_type: TransitionType,
        ) {
            // Nová stránka v hlavním rámu: zvuk z té staré už nehraje.
            if frame.is_some_and(|f| f.is_main() != 0) {
                self.h.state.borrow_mut().audio_frames.clear();
            }
        }

        fn on_load_end(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, _status: c_int) {
            // Skript, který hlídá přehrávání zvuku (v každém rámu – i ve vložených videích).
            if let Some(frame) = frame {
                let code = CefString::from(crate::audio::DETECT_JS);
                // Adresa rámu jako „zdroj“ skriptu – podle ní pak rozlišíme zprávy
                // z jednotlivých rámů.
                let source = CefString::from(&frame.url());
                frame.execute_java_script(Some(&code), Some(&source), 0);
                // Hesla (krok89): jen hlavní rám – do cizích iframe se nevyplňuje.
                if frame.is_main() != 0 {
                    let code = CefString::from(crate::audio::PASSWORD_JS);
                    frame.execute_java_script(Some(&code), Some(&source), 0);
                }
            }
        }

        fn on_load_error(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            error_code: Errorcode,
            error_text: Option<&CefString>,
            failed_url: Option<&CefString>,
        ) {
            // Zrušené načítání (nová navigace, stažení souboru) není chyba.
            if error_code == Errorcode::ABORTED {
                return;
            }
            let main = frame.is_some_and(|f| f.is_main() != 0);
            let url = failed_url.map(|u| u.to_string()).unwrap_or_default();
            let text = error_text.map(|t| t.to_string()).unwrap_or_default();
            let part = if main { "stránku" } else { "část stránky" };
            eprintln!(
                "Telson (Blink): {part} {url} se nepodařilo načíst: {text} (kód {})",
                error_code.get_raw()
            );
        }
    }
}

wrap_request_handler! {
    struct TelsonRequestHandler {
        h: Handlers,
    }

    impl RequestHandler {
        fn on_render_process_terminated(
            &self,
            _browser: Option<&mut Browser>,
            _status: TerminationStatus,
            error_code: c_int,
            error_string: Option<&CefString>,
        ) {
            let url = self.h.state.borrow().url.clone().unwrap_or_else(|| "(bez adresy)".into());
            let reason = error_string.map(|t| t.to_string()).unwrap_or_default();
            eprintln!("Telson (Blink): stránka {url} spadla: {reason} (kód {error_code})");
        }
    }
}

wrap_life_span_handler! {
    struct TelsonLifeSpanHandler {
        h: Handlers,
    }

    impl LifeSpanHandler {
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: c_int,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: c_int,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut c_int>,
        ) -> c_int {
            // Nové okno CEF nevytvoří (1 = zrušit); adresu otevřeme v novém tabu sami.
            if let Some(url) = target_url {
                let mut state = self.h.state.borrow_mut();
                state.popups.push(url.to_string());
                state.request_redraw();
            }
            1
        }
    }
}

fn cef_text(text: CefStringUserfree) -> String {
    CefString::from(&text).to_string()
}

wrap_context_menu_handler! {
    struct TelsonContextMenuHandler {
        h: Handlers,
    }

    impl ContextMenuHandler {
        fn run_context_menu(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            _model: Option<&mut MenuModel>,
            callback: Option<&mut RunContextMenuCallback>,
        ) -> c_int {
            // Menu CEF bez okna neukáže – kreslíme vlastní (stejné jako u Serva).
            // CEF menu hned zavřeme a příkazy pak provedeme sami.
            if let Some(callback) = callback {
                callback.cancel();
            }
            let Some(params) = params else { return 1 };
            let link = cef_text(params.link_url());
            let selection = cef_text(params.selection_text());
            let image = if params.has_image_contents() != 0 {
                cef_text(params.source_url())
            } else {
                String::new()
            };
            let editable = params.is_editable() != 0;
            let (x, y) = (params.xcoord(), params.ycoord());

            let mut state = self.h.state.borrow_mut();
            let scale = if state.scale > 0.0 { state.scale } else { 1.0 };
            let info = ContextInfo {
                x: x as f32 * scale,
                y: y as f32 * scale,
                link_url: (!link.is_empty()).then_some(link),
                image_url: (!image.is_empty()).then_some(image),
                can_cut: editable && !selection.is_empty(),
                can_copy: !selection.is_empty(),
                can_paste: editable,
                can_select_all: true,
            };
            state.menu_selection = selection;
            state.control_events.push(ControlEvent::Show(PageControl::ContextMenu(info)));
            state.request_redraw();
            1
        }
    }
}

impl Handlers {
    /// Stránka chce dialog – zapamatujeme si callback a dialog ukáže hlavní okno.
    fn show_dialog(&self, kind: DialogKind, message: String, default_text: String, callback: JsdialogCallback) {
        let previous = {
            let mut state = self.state.borrow_mut();
            let previous = state.dialog_callback.replace(callback);
            state.control_events.push(ControlEvent::Show(PageControl::Dialog {
                kind,
                message,
                default_text,
            }));
            state.request_redraw();
            previous
        };
        // Předchozí nevyřízený dialog zrušíme (mimo výpůjčku stavu).
        if let Some(previous) = previous {
            previous.cont(0, None);
        }
    }
}

wrap_jsdialog_handler! {
    struct TelsonJsdialogHandler {
        h: Handlers,
    }

    impl JsdialogHandler {
        fn on_jsdialog(
            &self,
            _browser: Option<&mut Browser>,
            _origin_url: Option<&CefString>,
            dialog_type: JsdialogType,
            message_text: Option<&CefString>,
            default_prompt_text: Option<&CefString>,
            callback: Option<&mut JsdialogCallback>,
            _suppress_message: Option<&mut c_int>,
        ) -> c_int {
            let Some(callback) = callback else { return 0 };
            let kind = if dialog_type == JsdialogType::CONFIRM {
                DialogKind::Confirm
            } else if dialog_type == JsdialogType::PROMPT {
                DialogKind::Prompt
            } else {
                DialogKind::Alert
            };
            self.h.show_dialog(
                kind,
                message_text.map(|t| t.to_string()).unwrap_or_default(),
                default_prompt_text.map(|t| t.to_string()).unwrap_or_default(),
                callback.clone(),
            );
            1
        }

        fn on_before_unload_dialog(
            &self,
            _browser: Option<&mut Browser>,
            _message_text: Option<&CefString>,
            _is_reload: c_int,
            callback: Option<&mut JsdialogCallback>,
        ) -> c_int {
            let Some(callback) = callback else { return 0 };
            self.h.show_dialog(
                DialogKind::Confirm,
                crate::i18n::t("Opravdu chceš stránku opustit? Neuložené změny se mohou ztratit.").to_string(),
                String::new(),
                callback.clone(),
            );
            1
        }

        fn on_reset_dialog_state(&self, _browser: Option<&mut Browser>) {
            let mut state = self.h.state.borrow_mut();
            if state.dialog_callback.take().is_some() {
                state.control_events.push(ControlEvent::Hide);
                state.request_redraw();
            }
        }
    }
}

wrap_client! {
    struct TelsonClient {
        render: RenderHandler,
        display: DisplayHandler,
        load: LoadHandler,
        life_span: LifeSpanHandler,
        context_menu: ContextMenuHandler,
        jsdialog: JsdialogHandler,
        request: RequestHandler,
        download: DownloadHandler,
        find: FindHandler,
        dialog: DialogHandler,
        h: Handlers,
    }

    impl Client {
        fn dialog_handler(&self) -> Option<DialogHandler> {
            Some(self.dialog.clone())
        }

        fn find_handler(&self) -> Option<FindHandler> {
            Some(self.find.clone())
        }

        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(self.download.clone())
        }

        fn on_process_message_received(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _source_process: ProcessId,
            message: Option<&mut ProcessMessage>,
        ) -> c_int {
            let Some(message) = message else { return 0 };
            if CefString::from(&message.name()).to_string() != PID_MESSAGE {
                return 0;
            }
            if let Some(args) = message.argument_list() {
                let pid = args.int(0);
                if pid > 0 {
                    self.h.state.borrow_mut().renderer_pid = Some(pid as u32);
                }
            }
            1
        }

        fn request_handler(&self) -> Option<RequestHandler> {
            Some(self.request.clone())
        }

        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(self.context_menu.clone())
        }

        fn jsdialog_handler(&self) -> Option<JsdialogHandler> {
            Some(self.jsdialog.clone())
        }

        fn render_handler(&self) -> Option<RenderHandler> {
            Some(self.render.clone())
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(self.display.clone())
        }

        fn load_handler(&self) -> Option<LoadHandler> {
            Some(self.load.clone())
        }

        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.life_span.clone())
        }
    }
}

// ---- Stránka v tabu -------------------------------------------------------------------------

/// Jedna stránka v jádru Blink (obsah jednoho tabu).
pub struct CefView {
    browser: Browser,
    state: Shared,
    /// GL textura se snímkem stránky a její ID v egui.
    texture: Option<(glow::Texture, egui::TextureId)>,
    /// GL textura rozbalovacího seznamu.
    popup_texture: Option<(glow::Texture, egui::TextureId)>,
    /// Ikona stránky (favicon) nahraná v egui.
    favicon: Option<egui::TextureHandle>,
    /// Nová ikona pro mezipaměť favikon (záložky, rychlé volby).
    favicon_rgba: Option<(u32, u32, Vec<u8>)>,
    /// Poslední pozice myši relativně k levému hornímu rohu stránky (fyzické pixely).
    mouse_px: (f32, f32),
    /// Právě stisknutá tlačítka myši (příznaky pro CEF).
    buttons: u32,
}

impl CefView {
    fn new(url: &Url, window: Rc<Window>, mut context: Option<RequestContext>, profile: u64) -> Option<Self> {
        let size = window.inner_size();
        let state: Shared = Arc::new(LockedCell::new(PageState {
            profile,
            scale: window.scale_factor() as f32,
            size_px: (size.width.max(1), size.height.max(1)),
            // Windows: okno (`Rc`) nesmí do vlákna CEF – překreslení přes `set_waker`.
            window: if cfg!(windows) { None } else { Some(window) },
            loading: true,
            ..Default::default()
        }));
        let handlers = Handlers {
            state: state.clone(),
        };

        let mut client = TelsonClient::new(
            TelsonRenderHandler::new(handlers.clone()),
            TelsonDisplayHandler::new(handlers.clone()),
            TelsonLoadHandler::new(handlers.clone()),
            TelsonLifeSpanHandler::new(handlers.clone()),
            TelsonContextMenuHandler::new(handlers.clone()),
            TelsonJsdialogHandler::new(handlers.clone()),
            TelsonRequestHandler::new(handlers.clone()),
            TelsonDownloadHandler::new(handlers.clone()),
            TelsonFindHandler::new(handlers.clone()),
            TelsonDialogHandler::new(handlers.clone()),
            handlers,
        );

        let window_info = WindowInfo {
            windowless_rendering_enabled: 1,
            ..Default::default()
        };
        let browser_settings = BrowserSettings {
            windowless_frame_rate: 60,
            // Ve windowless režimu je výchozí pozadí stránky PRŮHLEDNÉ – stránky bez vlastního
            // pozadí by pak měly tmavou plochu Telsonu pod tmavým textem. Bílá jako v jiných
            // prohlížečích (ARGB).
            background_color: 0xFFFF_FFFF,
            ..Default::default()
        };

        let url_text = CefString::from(url.as_str());
        let browser = if cfg!(windows) {
            // Synchronně lze stránku vytvořit jen na vlákně CEF (multi_threaded_message_loop).
            run_on_ui(move || {
                browser_host_create_browser_sync(
                    Some(&window_info),
                    Some(&mut client),
                    Some(&url_text),
                    Some(&browser_settings),
                    None,
                    context.as_mut(),
                )
                .map(SendBox)
            })
            .flatten()
            .map(|b| b.0)
        } else {
            browser_host_create_browser_sync(
                Some(&window_info),
                Some(&mut client),
                Some(&url_text),
                Some(&browser_settings),
                None,
                context.as_mut(),
            )
        };
        let Some(browser) = browser else {
            eprintln!("Telson: CEF stránku {url} nevytvořil.");
            return None;
        };

        Some(Self {
            browser,
            state,
            texture: None,
            popup_texture: None,
            favicon: None,
            favicon_rgba: None,
            mouse_px: (-1.0, -1.0),
            buttons: 0,
        })
    }

    fn host(&self) -> Option<BrowserHost> {
        self.browser.host()
    }

    /// Aktivní tab dostane fokus, ostatní CEF „uspí“ (nekreslí je).
    pub fn set_active(&self, active: bool) {
        if let Some(host) = self.host() {
            host.was_hidden(if active { 0 } else { 1 });
            host.set_focus(if active { 1 } else { 0 });
        }
    }

    pub fn url(&self) -> Option<Url> {
        let text = self.state.borrow().url.clone().or_else(|| {
            self.browser
                .main_frame()
                .map(|frame| CefString::from(&frame.url()).to_string())
        })?;
        Url::parse(&text).ok()
    }

    /// Text pro stavový řádek (adresa odkazu pod myší).
    pub fn status_text(&self) -> Option<String> {
        self.state.borrow().status.clone()
    }

    /// Poslední snímek stránky (RGBA) pro náhled tabu.
    pub fn snapshot(&self) -> Option<(u32, u32, Vec<u8>)> {
        let state = self.state.borrow();
        let (w, h) = state.buffer_size;
        if w <= 0 || h <= 0 || state.buffer.len() < (w * h * 4) as usize {
            return None;
        }
        let rgba = state.buffer.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        Some((w as u32, h as u32, rgba))
    }

    /// Stáhne soubor (z menu „Stáhnout odkaz“) – CEF ho stáhne jako každé jiné.
    pub fn start_download(&self, url: &Url) {
        if let Some(host) = self.host() {
            host.start_download(Some(&CefString::from(url.as_str())));
        }
    }

    /// PID procesu, ve kterém stránka běží (pošle ho sám po načtení).
    pub fn renderer_pid(&self) -> Option<u32> {
        self.state.borrow().renderer_pid
    }

    /// Přehrává stránka (některý její rám) zvuk?
    pub fn audio_playing(&self) -> bool {
        self.state.borrow().audio_frames.values().any(|&playing| playing)
    }

    /// Blink umí ztlumit celou stránku sám.
    pub fn set_muted(&self, muted: bool) {
        if let Some(host) = self.host() {
            host.set_audio_muted(c_int::from(muted));
        }
    }

    pub fn title(&self) -> String {
        let state = self.state.borrow();
        state
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| state.url.clone())
            .unwrap_or_else(|| crate::i18n::t("Nový tab").to_string())
    }

    pub fn load(&self, url: Url) {
        if let Some(frame) = self.browser.main_frame() {
            frame.load_url(Some(&CefString::from(url.as_str())));
        }
    }

    pub fn reload(&self) {
        self.browser.reload();
    }

    pub fn stop(&self) {
        self.browser.stop_load();
    }

    pub fn can_go_back(&self) -> bool {
        self.state.borrow().can_go_back
    }

    pub fn can_go_forward(&self) -> bool {
        self.state.borrow().can_go_forward
    }

    /// Zpět o `steps` stránek. CEF umí jen o jednu, víc stránek najednou přes
    /// `history.go()` ve stránce.
    pub fn go_back(&self, steps: usize) {
        if steps <= 1 {
            self.browser.go_back();
        } else {
            self.history_go(-(steps as i64));
        }
    }

    pub fn go_forward(&self, steps: usize) {
        if steps <= 1 {
            self.browser.go_forward();
        } else {
            self.history_go(steps as i64);
        }
    }

    fn history_go(&self, delta: i64) {
        if let Some(frame) = self.browser.main_frame() {
            let code = CefString::from(format!("history.go({delta});").as_str());
            frame.execute_java_script(Some(&code), None, 0);
        }
    }

    /// Přiblížení stránky (1.0 = 100 %). CEF počítá „úroveň“: přiblížení = 1,2^úroveň.
    pub fn zoom(&self) -> f32 {
        // Windows: CEF na vlastním vlákně – `zoom_level()` z hlavního vlákna neplatí,
        // bereme poslední hodnotu zjištěnou na vlákně CEF / nastavenou Telsonem.
        if cfg!(windows) {
            return 1.2_f64.powf(self.state.borrow().zoom_level) as f32;
        }
        self.host().map(|host| 1.2_f64.powf(host.zoom_level()) as f32).unwrap_or(1.0)
    }

    /// Hledání na stránce (Ctrl+F); `next` = další/předchozí nález téhož textu.
    pub fn find(&self, text: &str, forward: bool, match_case: bool, next: bool) {
        let Some(host) = self.host() else { return };
        if text.is_empty() {
            self.stop_find();
            return;
        }
        host.find(
            Some(&CefString::from(text)),
            c_int::from(forward),
            c_int::from(match_case),
            c_int::from(next),
        );
    }

    pub fn stop_find(&self) {
        self.state.borrow_mut().find_result = None;
        if let Some(host) = self.host() {
            host.stop_finding(1);
        }
    }

    /// Výsledek hledání: (počet nálezů, aktivní od 1).
    pub fn find_result(&self) -> Option<(usize, usize)> {
        self.state.borrow().find_result
    }

    pub fn set_zoom(&self, zoom: f32) {
        let level = (zoom.max(0.1) as f64).ln() / 1.2_f64.ln();
        self.state.borrow_mut().zoom_level = level;
        if let Some(host) = self.host() {
            host.set_zoom_level(level);
        }
    }

    /// Kolik stránek je v historii před a za aktuální.
    pub fn history_steps(&self) -> (usize, usize) {
        let state = self.state.borrow();
        let (back, forward) = state.history_steps;
        // Dokud CEF historii nevypsal, aspoň podle tlačítek Zpět/Vpřed.
        (
            back.max(usize::from(state.can_go_back)),
            forward.max(usize::from(state.can_go_forward)),
        )
    }

    pub fn is_loading(&self) -> bool {
        self.state.borrow().loading
    }

    /// Nahraje do egui novou ikonu stránky, pokud ji CEF mezitím stáhl.
    pub fn update_favicon(&mut self, ctx: &egui::Context) {
        let mut state = self.state.borrow_mut();
        if !state.favicon_dirty {
            return;
        }
        state.favicon_dirty = false;
        if let Some((w, h, data)) = &state.favicon {
            let image = egui::ColorImage::from_rgba_unmultiplied([*w, *h], &data[..w * h * 4]);
            self.favicon = Some(ctx.load_texture("cef-favicon", image, Default::default()));
            self.favicon_rgba = Some((*w as u32, *h as u32, data[..w * h * 4].to_vec()));
        }
    }

    /// Nová ikona stránky (RGBA) pro mezipaměť favikon – vrátí ji jen jednou.
    pub fn take_favicon_rgba(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        self.favicon_rgba.take()
    }

    pub fn favicon(&self) -> Option<egui::TextureId> {
        self.favicon.as_ref().map(|t| t.id())
    }

    /// Zprávy skriptu hesel (krok89).
    pub fn take_password_messages(&self) -> Vec<String> {
        std::mem::take(&mut self.state.borrow_mut().password_messages)
    }

    /// Spustí skript v hlavním rámu stránky (vyplnění hesla).
    pub fn run_script(&self, code: String) {
        if let Some(frame) = self.browser.main_frame() {
            let code = CefString::from(code.as_str());
            frame.execute_java_script(Some(&code), None, 0);
        }
    }

    /// Adresy, které stránka chtěla otevřít v novém okně.
    pub fn take_popups(&self) -> Vec<String> {
        std::mem::take(&mut self.state.borrow_mut().popups)
    }

    pub fn cursor_icon(&self) -> egui::CursorIcon {
        use egui::CursorIcon as C;
        match self.state.borrow().cursor {
            Some(c) if c == CursorType::HAND => C::PointingHand,
            Some(c) if c == CursorType::IBEAM => C::Text,
            Some(c) if c == CursorType::CROSS => C::Crosshair,
            Some(c) if c == CursorType::WAIT => C::Wait,
            Some(c) if c == CursorType::HELP => C::Help,
            Some(c) if c == CursorType::EASTRESIZE => C::ResizeEast,
            Some(c) if c == CursorType::NORTHRESIZE => C::ResizeNorth,
            Some(c) if c == CursorType::SOUTHRESIZE => C::ResizeSouth,
            _ => C::Default,
        }
    }

    /// Změní velikost stránky, pokud se plocha v okně změnila (fyzické pixely).
    pub fn resize_if_needed(&self, size: PhysicalSize<u32>, scale: f32) {
        if size.width == 0 || size.height == 0 {
            return;
        }
        let changed = {
            let mut state = self.state.borrow_mut();
            let changed = state.size_px != (size.width, size.height) || state.scale != scale;
            state.size_px = (size.width, size.height);
            state.scale = scale;
            changed
        };
        if changed {
            if let Some(host) = self.host() {
                host.notify_screen_info_changed();
                host.was_resized();
            }
        }
    }

    /// Nahraje změněnou část snímku do GL textury. Volat před `egui.run` (GL kontext
    /// musí být aktivní).
    pub fn upload(&mut self, painter: &mut egui_glow::Painter) {
        self.upload_view(painter);
        self.upload_popup(painter);
    }

    /// Nahraje rozbalovací seznam (vždy celý – je malý).
    fn upload_popup(&mut self, painter: &mut egui_glow::Painter) {
        let mut state = self.state.borrow_mut();
        if !state.popup_dirty {
            return;
        }
        state.popup_dirty = false;
        let (w, h) = state.popup_size;
        if w <= 0 || h <= 0 || state.popup_buffer.len() < (w * h * 4) as usize {
            return;
        }
        let gl: Arc<glow::Context> = painter.gl().clone();
        // SAFETY: běžné volání OpenGL v aktivním kontextu; data mají velikost w*h*4.
        unsafe {
            let texture = match self.popup_texture {
                Some((texture, _)) => texture,
                None => {
                    let Ok(texture) = new_bgra_texture(&gl) else {
                        return;
                    };
                    let id = painter.register_native_texture(texture);
                    self.popup_texture = Some((texture, id));
                    texture
                },
            };
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                w,
                h,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&state.popup_buffer)),
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
    }

    fn upload_view(&mut self, painter: &mut egui_glow::Painter) {
        let mut state = self.state.borrow_mut();
        let Some((dx, dy, dw, dh)) = state.dirty.take() else {
            return;
        };
        let (w, h) = state.buffer_size;
        if w <= 0 || h <= 0 {
            return;
        }
        let gl: Arc<glow::Context> = painter.gl().clone();

        // SAFETY: běžné volání OpenGL v aktivním kontextu; data mají velikost w*h*4.
        unsafe {
            let texture = match self.texture {
                Some((texture, _)) => texture,
                None => {
                    let Ok(texture) = new_bgra_texture(&gl) else {
                        return;
                    };
                    let id = painter.register_native_texture(texture);
                    self.texture = Some((texture, id));
                    state.resized = true;
                    texture
                },
            };

            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            if state.resized {
                state.resized = false;
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    w,
                    h,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(&state.buffer)),
                );
            } else {
                // Jen změněná oblast: řádek v bufferu má šířku celého snímku.
                let x = dx.clamp(0, w);
                let y = dy.clamp(0, h);
                let rw = dw.min(w - x);
                let rh = dh.min(h - y);
                if rw > 0 && rh > 0 {
                    let offset = (y as usize * w as usize + x as usize) * 4;
                    gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, w);
                    gl.tex_sub_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        x,
                        y,
                        rw,
                        rh,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelUnpackData::Slice(Some(&state.buffer[offset..])),
                    );
                    gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
                }
            }
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
    }

    /// ID textur v egui – po zavření tabu je potřeba je uvolnit.
    pub fn texture_ids(&self) -> Vec<egui::TextureId> {
        self.texture
            .iter()
            .chain(self.popup_texture.iter())
            .map(|(_, id)| *id)
            .collect()
    }

    /// Vykreslí poslední nahraný snímek stránky do `rect`.
    pub fn paint(&self, ui: &egui::Ui, rect: egui::Rect) {
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        if let Some((_, id)) = self.texture {
            ui.painter().image(id, rect, uv, egui::Color32::WHITE);
        } else {
            ui.painter().rect_filled(rect, 0.0, egui::Color32::WHITE);
        }

        // Rozbalovací seznam přes stránku. Poloha je v bodech CEF (DIP).
        let state = self.state.borrow();
        if let (Some((x, y, w, h)), Some((_, id))) = (state.popup_rect, self.popup_texture) {
            if state.popup_size.0 > 0 {
                let scale = if state.scale > 0.0 { state.scale } else { 1.0 };
                let k = scale / ui.ctx().pixels_per_point();
                let popup = egui::Rect::from_min_size(
                    rect.min + egui::vec2(x as f32 * k, y as f32 * k),
                    egui::vec2(w as f32 * k, h as f32 * k),
                );
                ui.painter().with_clip_rect(rect).image(id, popup, uv, egui::Color32::WHITE);
            }
        }
    }

    // ---- Menu a dialogy ------------------------------------------------------------------

    pub fn take_control_events(&mut self) -> Vec<ControlEvent> {
        std::mem::take(&mut self.state.borrow_mut().control_events)
    }

    /// Výsledek z kontextového menu nebo dialogu.
    pub fn respond(&mut self, response: ControlResponse) {
        match response {
            ControlResponse::Menu(Some(command)) => self.edit(command),
            ControlResponse::Dialog { ok, text } => {
                let callback = self.state.borrow_mut().dialog_callback.take();
                if let Some(callback) = callback {
                    callback.cont(if ok { 1 } else { 0 }, Some(&CefString::from(text.as_str())));
                }
            },
            ControlResponse::Files(files) => {
                let callback = self.state.borrow_mut().file_callback.take();
                if let Some(callback) = callback {
                    match files {
                        Some(files) if !files.is_empty() => {
                            let mut list = CefStringList::new();
                            for file in &files {
                                list.append(file);
                            }
                            callback.cont(Some(&mut list));
                        },
                        _ => callback.cancel(),
                    }
                }
            },
            _ => {},
        }
    }

    /// Editační příkaz z kontextového menu.
    fn edit(&self, command: EditCommand) {
        let Some(frame) = self
            .browser
            .focused_frame()
            .or_else(|| self.browser.main_frame())
        else {
            return;
        };
        let selection = {
            let state = self.state.borrow();
            if state.menu_selection.is_empty() {
                state.selection.clone()
            } else {
                state.menu_selection.clone()
            }
        };
        match command {
            EditCommand::Copy => {
                if !selection.is_empty() {
                    clipboard_set(&selection);
                }
            },
            EditCommand::Cut => {
                if !selection.is_empty() {
                    clipboard_set(&selection);
                    frame.del();
                }
            },
            EditCommand::Paste => match (clipboard_get(), self.host()) {
                (Some(text), Some(host)) => {
                    let keep_selection = Range {
                        from: u32::MAX,
                        to: u32::MAX,
                    };
                    host.ime_commit_text(
                        Some(&CefString::from(text.as_str())),
                        Some(&keep_selection),
                        0,
                    );
                },
                _ => frame.paste(),
            },
            EditCommand::SelectAll => frame.select_all(),
        }
    }

    // ---- Vstup z myši -------------------------------------------------------------------

    fn mouse_event(&self) -> MouseEvent {
        let scale = self.state.borrow().scale.max(0.1);
        MouseEvent {
            x: (self.mouse_px.0 / scale) as c_int,
            y: (self.mouse_px.1 / scale) as c_int,
            modifiers: self.buttons,
        }
    }

    fn contains(&self, point: (f32, f32)) -> bool {
        let (w, h) = self.state.borrow().size_px;
        point.0 >= 0.0 && point.1 >= 0.0 && point.0 < w as f32 && point.1 < h as f32
    }

    /// `origin` = levý horní roh stránky v okně (fyzické pixely).
    pub fn mouse_move(&mut self, position: PhysicalPosition<f64>, origin: (f32, f32)) {
        let point = (position.x as f32 - origin.0, position.y as f32 - origin.1);
        let was_inside = self.contains(self.mouse_px);
        self.mouse_px = point;
        let Some(host) = self.host() else { return };

        if self.contains(point) {
            host.send_mouse_move_event(Some(&self.mouse_event()), 0);
        } else if was_inside {
            host.send_mouse_move_event(Some(&self.mouse_event()), 1);
        }
    }

    pub fn mouse_button(&mut self, button: MouseButton, state: ElementState) {
        let (cef_button, flag) = match button {
            MouseButton::Left => (MouseButtonType::LEFT, FLAG_LEFT),
            MouseButton::Middle => (MouseButtonType::MIDDLE, FLAG_MIDDLE),
            MouseButton::Right => (MouseButtonType::RIGHT, FLAG_RIGHT),
            _ => return,
        };
        let pressed = state == ElementState::Pressed;
        // Puštění tlačítka posíláme i mimo stránku, ať v ní „nezůstane viset“.
        if pressed && !self.contains(self.mouse_px) {
            return;
        }
        if !pressed && self.buttons & flag == 0 {
            return;
        }
        let Some(host) = self.host() else { return };
        if pressed {
            host.set_focus(1);
        }
        let event = self.mouse_event();
        host.send_mouse_click_event(Some(&event), cef_button, if pressed { 0 } else { 1 }, 1);
        if pressed {
            self.buttons |= flag;
        } else {
            self.buttons &= !flag;
        }
    }

    pub fn mouse_wheel(&self, delta: MouseScrollDelta) {
        if !self.contains(self.mouse_px) {
            return;
        }
        let scale = self.state.borrow().scale.max(0.1);
        let (dx, dy) = match delta {
            MouseScrollDelta::LineDelta(x, y) => (x * WHEEL_LINE_PX, y * WHEEL_LINE_PX),
            MouseScrollDelta::PixelDelta(d) => (d.x as f32 / scale, d.y as f32 / scale),
        };
        if let Some(host) = self.host() {
            host.send_mouse_wheel_event(Some(&self.mouse_event()), dx as c_int, dy as c_int);
        }
    }
}

// ---- Klávesnice ---------------------------------------------------------------------------

impl CefView {
    /// Pošle klávesu do stránky.
    ///
    /// CEF chce události ve stylu Windows: `RAWKEYDOWN`/`KEYUP` s kódem klávesy (VK_*)
    /// a zvlášť `CHAR` s napsaným znakem. Schránku (Ctrl+C/X/V/A, Ctrl+Z/Y) voláme
    /// přímo na rámu stránky – v režimu bez okna to je spolehlivější.
    pub fn key_event(&self, event: &WinitKeyEvent, mods: ModifiersState) {
        let Some(host) = self.host() else { return };
        let pressed = event.state == ElementState::Pressed;

        let mut modifiers = self.buttons;
        if mods.shift_key() {
            modifiers |= FLAG_SHIFT;
        }
        if mods.control_key() {
            modifiers |= FLAG_CONTROL;
        }
        if mods.alt_key() {
            modifiers |= FLAG_ALT;
        }
        if mods.super_key() {
            modifiers |= FLAG_COMMAND;
        }

        // Editační zkratky.
        if pressed && mods.control_key() && !mods.alt_key() {
            // Rám s fokusem, jinak hlavní rám stránky (když fokus není v žádném poli).
            let frame = self
                .browser
                .focused_frame()
                .or_else(|| self.browser.main_frame());
            if let (WinitKey::Character(ch), Some(frame)) = (&event.logical_key, frame)
            {
                let selection = self.state.borrow().selection.clone();
                let handled = match ch.to_lowercase().as_str() {
                    "c" => {
                        if !selection.is_empty() {
                            clipboard_set(&selection);
                        }
                        true
                    },
                    "x" => {
                        if !selection.is_empty() {
                            clipboard_set(&selection);
                            frame.del();
                        }
                        true
                    },
                    "v" => {
                        // Vložíme text ze systémové schránky na místo kurzoru / výběru.
                        match clipboard_get() {
                            Some(text) => {
                                let keep_selection = Range {
                                    from: u32::MAX,
                                    to: u32::MAX,
                                };
                                host.ime_commit_text(
                                    Some(&CefString::from(text.as_str())),
                                    Some(&keep_selection),
                                    0,
                                );
                            },
                            None => frame.paste(),
                        }
                        true
                    },
                    "a" => {
                        frame.select_all();
                        true
                    },
                    "z" if mods.shift_key() => {
                        frame.redo();
                        true
                    },
                    "z" => {
                        frame.undo();
                        true
                    },
                    "y" => {
                        frame.redo();
                        true
                    },
                    _ => false,
                };
                if handled {
                    return;
                }
            }
        }

        let windows_key_code = match event.physical_key {
            PhysicalKey::Code(code) => windows_key_code(code),
            PhysicalKey::Unidentified(_) => 0,
        };
        // Na Linuxu CEF čeká jako nativní kód X11 keycode (= evdev scancode + 8).
        #[cfg(not(windows))]
        let native_key_code = event
            .physical_key
            .to_scancode()
            .map(|code| code as c_int + 8)
            .unwrap_or(0);
        // Na Windows `lParam` zprávy WM_KEYDOWN/UP: počet opakování 1, scancode v bitech
        // 16–23, rozšířená klávesa (0xE0..) bit 24, uvolnění bity 30–31.
        #[cfg(windows)]
        let native_key_code = event
            .physical_key
            .to_scancode()
            .map(|code| {
                let mut lparam: u32 = 1 | ((code & 0xFF) << 16);
                if code & 0xFF00 != 0 {
                    lparam |= 1 << 24;
                }
                if !pressed {
                    lparam |= (1 << 30) | (1 << 31);
                }
                lparam as c_int
            })
            .unwrap_or(0);

        let key = KeyEvent {
            type_: if pressed {
                KeyEventType::RAWKEYDOWN
            } else {
                KeyEventType::KEYUP
            },
            modifiers,
            windows_key_code,
            native_key_code,
            is_system_key: 0,
            ..Default::default()
        };
        host.send_key_event(Some(&key));

        // Napsaný text pošleme jako znaky (UTF-16). Řídicí znaky kromě Enteru vynecháme –
        // Backspace, Tab, Delete… už obslouží RAWKEYDOWN.
        if pressed && !mods.control_key() {
            if let Some(text) = &event.text {
                for unit in text.encode_utf16() {
                    if (unit < 0x20 && unit != 0x0D) || unit == 0x7F {
                        continue;
                    }
                    let ch = KeyEvent {
                        type_: KeyEventType::CHAR,
                        modifiers,
                        windows_key_code: unit as c_int,
                        native_key_code,
                        character: unit,
                        unmodified_character: unit,
                        ..Default::default()
                    };
                    host.send_key_event(Some(&ch));
                }
            }
        }
    }
}

/// Nová GL textura pro snímek z CEF (BGRA – červenou a modrou prohodí GPU swizzlem).
///
/// # Safety
/// Volat jen s aktivním GL kontextem.
unsafe fn new_bgra_texture(gl: &glow::Context) -> Result<glow::Texture, String> {
    // SAFETY: běžné volání OpenGL v aktivním kontextu (zaručuje volající).
    unsafe {
        let texture = gl.create_texture().inspect_err(|error| {
            log::error!("Nepodařilo se vytvořit GL texturu pro CEF: {error}");
        })?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        for (param, value) in [
            (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
            (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
            (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
            (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            (glow::TEXTURE_SWIZZLE_R, glow::BLUE),
            (glow::TEXTURE_SWIZZLE_B, glow::RED),
        ] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, param, value as i32);
        }
        Ok(texture)
    }
}

/// Kód klávesy ve stylu Windows (VK_*), který CEF/Chromium očekává.
fn windows_key_code(code: KeyCode) -> c_int {
    use KeyCode as K;
    let vk: u32 = match code {
        K::KeyA => 0x41,
        K::KeyB => 0x42,
        K::KeyC => 0x43,
        K::KeyD => 0x44,
        K::KeyE => 0x45,
        K::KeyF => 0x46,
        K::KeyG => 0x47,
        K::KeyH => 0x48,
        K::KeyI => 0x49,
        K::KeyJ => 0x4A,
        K::KeyK => 0x4B,
        K::KeyL => 0x4C,
        K::KeyM => 0x4D,
        K::KeyN => 0x4E,
        K::KeyO => 0x4F,
        K::KeyP => 0x50,
        K::KeyQ => 0x51,
        K::KeyR => 0x52,
        K::KeyS => 0x53,
        K::KeyT => 0x54,
        K::KeyU => 0x55,
        K::KeyV => 0x56,
        K::KeyW => 0x57,
        K::KeyX => 0x58,
        K::KeyY => 0x59,
        K::KeyZ => 0x5A,
        K::Digit0 => 0x30,
        K::Digit1 => 0x31,
        K::Digit2 => 0x32,
        K::Digit3 => 0x33,
        K::Digit4 => 0x34,
        K::Digit5 => 0x35,
        K::Digit6 => 0x36,
        K::Digit7 => 0x37,
        K::Digit8 => 0x38,
        K::Digit9 => 0x39,
        K::Numpad0 => 0x60,
        K::Numpad1 => 0x61,
        K::Numpad2 => 0x62,
        K::Numpad3 => 0x63,
        K::Numpad4 => 0x64,
        K::Numpad5 => 0x65,
        K::Numpad6 => 0x66,
        K::Numpad7 => 0x67,
        K::Numpad8 => 0x68,
        K::Numpad9 => 0x69,
        K::NumpadMultiply => 0x6A,
        K::NumpadAdd => 0x6B,
        K::NumpadSubtract => 0x6D,
        K::NumpadDecimal => 0x6E,
        K::NumpadDivide => 0x6F,
        K::NumpadEnter | K::Enter => 0x0D,
        K::F1 => 0x70,
        K::F2 => 0x71,
        K::F3 => 0x72,
        K::F4 => 0x73,
        K::F5 => 0x74,
        K::F6 => 0x75,
        K::F7 => 0x76,
        K::F8 => 0x77,
        K::F9 => 0x78,
        K::F10 => 0x79,
        K::F11 => 0x7A,
        K::F12 => 0x7B,
        K::Escape => 0x1B,
        K::Backspace => 0x08,
        K::Tab => 0x09,
        K::Space => 0x20,
        K::PageUp => 0x21,
        K::PageDown => 0x22,
        K::End => 0x23,
        K::Home => 0x24,
        K::ArrowLeft => 0x25,
        K::ArrowUp => 0x26,
        K::ArrowRight => 0x27,
        K::ArrowDown => 0x28,
        K::PrintScreen => 0x2C,
        K::Insert => 0x2D,
        K::Delete => 0x2E,
        K::ShiftLeft | K::ShiftRight => 0x10,
        K::ControlLeft | K::ControlRight => 0x11,
        K::AltLeft | K::AltRight => 0x12,
        K::Pause => 0x13,
        K::CapsLock => 0x14,
        K::SuperLeft => 0x5B,
        K::SuperRight => 0x5C,
        K::ContextMenu => 0x5D,
        K::NumLock => 0x90,
        K::ScrollLock => 0x91,
        K::Semicolon => 0xBA,
        K::Equal => 0xBB,
        K::Comma => 0xBC,
        K::Minus => 0xBD,
        K::Period => 0xBE,
        K::Slash => 0xBF,
        K::Backquote => 0xC0,
        K::BracketLeft => 0xDB,
        K::Backslash => 0xDC,
        K::BracketRight => 0xDD,
        K::Quote => 0xDE,
        K::IntlBackslash => 0xE2,
        _ => 0,
    };
    vk as c_int
}

impl Drop for CefView {
    fn drop(&mut self) {
        if let Some(host) = self.host() {
            host.close_browser(1);
        }
    }
}
