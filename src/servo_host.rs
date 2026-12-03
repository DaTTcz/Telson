//! Proces se Servem pro jeden nativní profil.
//!
//! Servo má nastavení, včetně složky s cookies, jedno pro celý proces (`servo_config::opts`
//! je globální a jde nastavit jen jednou). Každý profil kromě výchozího proto dostane
//! vlastní proces: hlavní okno spustí naši binárku znovu s přepínačem
//! `--telson-servo-host <socket / adresa#token> <složka dat | ->`.
//!
//! Proces si vytvoří skryté okno jen kvůli GL kontextu (GPU), Servo kreslí do offscreen
//! FBO, snímky se čtou zpět do paměti a předávají hlavnímu oknu přes sdílenou paměť
//! (`servo_ipc.rs`). Když se socket zavře (hlavní okno skončilo nebo spadlo), proces
//! korektně ukončí Servo, aby uložilo cookies, a skončí.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, channel};

use euclid::Scale;
use memmap2::MmapMut;
use servo::{
    EmbedderControl, EmbedderControlId,
    CreateNewWebViewRequest, Cursor, DeviceIntPoint, DeviceIntRect, EventLoopWaker, LoadStatus,
    OffscreenRenderingContext, RenderingContext, Servo, ServoBuilder, WebView, WebViewBuilder,
    WebViewDelegate, WebViewId, WindowRenderingContext,
};
use url::Url;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
#[cfg(target_os = "linux")]
use winit::platform::x11::EventLoopBuilderExtX11;
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::{Window, WindowId};

use crate::servo_ipc::{self, FromHost, HOST_FLAG, HOST_VIEW_ID_BASE, ToHost, ViewId};

/// Parametry procesu z příkazové řádky.
pub struct HostArgs {
    /// Kam se připojit (`servo_ipc::connect`).
    socket: std::ffi::OsString,
    /// `None` = dočasný profil (data jen v paměti).
    config_dir: Option<PathBuf>,
}

/// Vrátí parametry, pokud byla binárka spuštěna jako proces se Servem.
pub fn host_args() -> Option<HostArgs> {
    let args: Vec<String> = std::env::args().collect();
    let position = args.iter().position(|a| a == HOST_FLAG)?;
    let socket = std::ffi::OsString::from(args.get(position + 1)?);
    let config_dir = args
        .get(position + 2)
        .filter(|dir| dir.as_str() != "-")
        .map(PathBuf::from);
    Some(HostArgs { socket, config_dir })
}

#[derive(Debug)]
enum HostEvent {
    /// Servo má práci.
    WakeServo,
    /// Přišla zpráva z hlavního okna (je ve frontě `messages`).
    Message,
}

#[derive(Clone)]
struct HostWaker(EventLoopProxy<HostEvent>);

impl EventLoopWaker for HostWaker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }

    fn wake(&self) {
        let _ = self.0.send_event(HostEvent::WakeServo);
    }
}

/// Spustí proces se Servem. Vrací se až po jeho ukončení.
pub fn run(args: HostArgs) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let stream = match servo_ipc::connect(&args.socket) {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("Telson (Servo): nepřipojil jsem se k hlavnímu oknu: {error}");
            return;
        },
    };

    // Skryté okno jde opravdu skrýt jen v X11 (na Waylandu se okno ukáže v liště úloh,
    // i když nemá obsah). Proto proces se Servem běží přes X11 (XWayland); když X11
    // není k dispozici, zkusíme výchozí backend. Jinde (Windows) jen výchozí.
    #[cfg(target_os = "linux")]
    let event_loop = match EventLoop::<HostEvent>::with_user_event().with_x11().build() {
        Ok(event_loop) => event_loop,
        Err(error) => {
            eprintln!("Telson (Servo): X11 není k dispozici ({error}), zkouším Wayland.");
            EventLoop::<HostEvent>::with_user_event()
                .build()
                .expect("Nepodařilo se vytvořit EventLoop")
        },
    };
    #[cfg(not(target_os = "linux"))]
    let event_loop = EventLoop::<HostEvent>::with_user_event()
        .build()
        .expect("Nepodařilo se vytvořit EventLoop");
    let proxy = event_loop.create_proxy();

    // Čtení zpráv z hlavního okna ve vlastním vlákně.
    let (sender, receiver) = channel::<ToHost>();
    let reader = stream.try_clone().expect("socket");
    let reader_proxy = proxy.clone();
    std::thread::spawn(move || {
        servo_ipc::read_loop::<ToHost>(reader, |message| {
            let _ = sender.send(message);
            let _ = reader_proxy.send_event(HostEvent::Message);
        });
        // Socket zavřený = hlavní okno skončilo.
        let _ = sender.send(ToHost::Shutdown);
        let _ = reader_proxy.send_event(HostEvent::Message);
    });

    let mut app = HostApp {
        args,
        proxy,
        stream,
        messages: receiver,
        running: None,
    };
    event_loop.run_app(&mut app).expect("Chyba ve smyčce událostí");
    // Úklid proběhl v `exiting()`, dokud bylo otevřené spojení s displejem.
    std::mem::forget(app);
}

struct HostApp {
    args: HostArgs,
    proxy: EventLoopProxy<HostEvent>,
    stream: servo_ipc::Stream,
    messages: Receiver<ToHost>,
    running: Option<HostRunning>,
}

/// Sdílená paměť pro snímky.
struct Shm {
    path: PathBuf,
    map: MmapMut,
}

struct HostRunning {
    // Pořadí polí = pořadí rušení: stránky před Servem, Servo před GL kontextem.
    views: HashMap<ViewId, WebView>,
    /// Prvky (menu, seznam, dialog), na jejichž výsledek Servo čeká.
    controls: HashMap<ViewId, EmbedderControl>,
    servo: Servo,
    delegate: Rc<HostDelegate>,
    offscreen_ctx: Rc<OffscreenRenderingContext>,
    _window_ctx: Rc<WindowRenderingContext>,
    _window: Window,
    stream: servo_ipc::Stream,
    active: Option<ViewId>,
    /// Hlavní okno ještě nepotvrdilo poslední snímek.
    awaiting_ack: bool,
    shm: Option<Shm>,
    shm_generation: u64,
    next_view: ViewId,
    /// Měření paměti stránek (výsledek přijde z jiného vlákna).
    memory: crate::servo_memory::Pending,
    proxy: EventLoopProxy<HostEvent>,
}

/// Delegát všech stránek procesu – jen si poznamená, co se změnilo.
struct HostDelegate {
    offscreen_ctx: Rc<OffscreenRenderingContext>,
    scale: Cell<f32>,
    new_frame: Cell<bool>,
    changed: RefCell<Vec<WebViewId>>,
    favicon_changed: RefCell<Vec<WebViewId>>,
    closed: RefCell<Vec<WebViewId>>,
    new_webviews: RefCell<Vec<WebView>>,
    controls: RefCell<Vec<(WebViewId, EmbedderControl)>>,
    hidden_controls: RefCell<Vec<(WebViewId, EmbedderControlId)>>,
    audio: crate::audio::ServoAudio,
    /// Historie stránek: (počet záznamů, index aktuálního).
    history: RefCell<HashMap<WebViewId, (usize, usize)>>,
}

impl HostDelegate {
    fn mark_changed(&self, webview: &WebView) {
        self.changed.borrow_mut().push(webview.id());
    }
}

impl WebViewDelegate for HostDelegate {
    fn notify_new_frame_ready(&self, _webview: WebView) {
        self.new_frame.set(true);
    }

    fn notify_load_status_changed(&self, webview: WebView, status: LoadStatus) {
        self.audio.on_load_status(&webview, status);
        self.mark_changed(&webview);
    }

    fn show_console_message(&self, webview: WebView, _level: servo::ConsoleLogLevel, message: String) {
        if self.audio.on_console_message(&webview, &message) {
            self.mark_changed(&webview);
        }
    }

    fn notify_url_changed(&self, webview: WebView, _url: Url) {
        self.mark_changed(&webview);
    }

    fn notify_page_title_changed(&self, webview: WebView, _title: Option<String>) {
        self.mark_changed(&webview);
    }

    fn notify_cursor_changed(&self, webview: WebView, _cursor: Cursor) {
        self.mark_changed(&webview);
    }

    fn notify_status_text_changed(&self, webview: WebView, _status: Option<String>) {
        self.mark_changed(&webview);
    }

    fn notify_history_changed(&self, webview: WebView, entries: Vec<Url>, current: usize) {
        self.history.borrow_mut().insert(webview.id(), (entries.len(), current));
        self.mark_changed(&webview);
    }

    fn notify_favicon_changed(&self, webview: WebView) {
        self.favicon_changed.borrow_mut().push(webview.id());
    }

    fn notify_closed(&self, webview: WebView) {
        self.closed.borrow_mut().push(webview.id());
    }

    fn notify_crashed(&self, webview: WebView, reason: String, _backtrace: Option<String>) {
        let url = webview.url().map(|u| u.to_string()).unwrap_or_else(|| "(bez adresy)".into());
        eprintln!("Telson (Servo): stránka {url} spadla: {reason}");
    }

    fn show_embedder_control(&self, webview: WebView, control: EmbedderControl) {
        self.controls.borrow_mut().push((webview.id(), control));
    }

    fn hide_embedder_control(&self, webview: WebView, control_id: EmbedderControlId) {
        self.hidden_controls.borrow_mut().push((webview.id(), control_id));
    }

    fn request_create_new(&self, parent_webview: WebView, request: CreateNewWebViewRequest) {
        let webview = request
            .builder(self.offscreen_ctx.clone())
            .hidpi_scale_factor(Scale::new(self.scale.get()))
            .delegate(parent_webview.delegate())
            .build();
        self.new_webviews.borrow_mut().push(webview);
    }
}

impl ApplicationHandler<HostEvent> for HostApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.running.is_some() {
            return;
        }
        // Skryté okno bez rámečku – potřebujeme jen jeho GL kontext.
        let attributes = Window::default_attributes()
            .with_title("Telson – Servo")
            .with_visible(false)
            .with_decorations(false)
            .with_inner_size(PhysicalSize::new(16, 16));
        let window = event_loop
            .create_window(attributes)
            .expect("Nepodařilo se vytvořit skryté okno");
        let display_handle = event_loop.display_handle().expect("display handle");
        let window_handle = window.window_handle().expect("window handle");
        let window_ctx = Rc::new(
            WindowRenderingContext::new(display_handle, window_handle, PhysicalSize::new(16, 16))
                .expect("Nepodařilo se vytvořit WindowRenderingContext"),
        );
        window_ctx
            .make_current()
            .expect("Nepodařilo se aktivovat GL kontext");
        let offscreen_ctx = Rc::new(window_ctx.offscreen_context(PhysicalSize::new(800, 600)));
        offscreen_ctx
            .make_current()
            .expect("Nepodařilo se aktivovat offscreen GL kontext");

        let servo = ServoBuilder::default()
            .opts(crate::servo_tab::servo_opts(self.args.config_dir.clone()))
            .event_loop_waker(Box::new(HostWaker(self.proxy.clone())))
            .build();
        servo.setup_logging();

        let delegate = Rc::new(HostDelegate {
            offscreen_ctx: offscreen_ctx.clone(),
            scale: Cell::new(1.0),
            new_frame: Cell::new(false),
            changed: RefCell::new(Vec::new()),
            favicon_changed: RefCell::new(Vec::new()),
            closed: RefCell::new(Vec::new()),
            new_webviews: RefCell::new(Vec::new()),
            controls: RefCell::new(Vec::new()),
            hidden_controls: RefCell::new(Vec::new()),
            audio: Default::default(),
            history: RefCell::new(HashMap::new()),
        });

        self.running = Some(HostRunning {
            views: HashMap::new(),
            controls: HashMap::new(),
            servo,
            delegate,
            offscreen_ctx,
            _window_ctx: window_ctx,
            _window: window,
            stream: self.stream.try_clone().expect("socket"),
            active: None,
            awaiting_ack: false,
            shm: None,
            shm_generation: 0,
            next_view: HOST_VIEW_ID_BASE,
            memory: Default::default(),
            proxy: self.proxy.clone(),
        });

        // Zprávy, které přišly před spuštěním Serva.
        self.handle_messages(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: HostEvent) {
        match event {
            HostEvent::WakeServo => {},
            HostEvent::Message => self.handle_messages(event_loop),
        }
        if let Some(running) = &mut self.running {
            running.servo.spin_event_loop();
            running.process();
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // Nejdřív zavřít stránky, pak Servo (uloží cookies do složky profilu), pak GL
        // kontexty a okno – pořadí polí `HostRunning`.
        if let Some(mut running) = self.running.take() {
            running.controls.clear();
            running.views.clear();
            let shm = running.shm.take();
            drop(running);
            if let Some(shm) = shm {
                let _ = std::fs::remove_file(&shm.path);
            }
        }
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, _event: WindowEvent) {
        // Okno je skryté, jeho události nás nezajímají.
    }
}

impl HostApp {
    fn handle_messages(&mut self, event_loop: &ActiveEventLoop) {
        // Před vytvořením Serva necháme zprávy čekat ve frontě.
        let Some(running) = &mut self.running else {
            return;
        };
        while let Ok(message) = self.messages.try_recv() {
            if matches!(message, ToHost::Shutdown) {
                event_loop.exit();
                return;
            }
            running.handle(message);
        }
    }
}

impl HostRunning {
    fn send(&mut self, message: &FromHost) {
        if let Err(error) = servo_ipc::send(&mut self.stream, message) {
            log::warn!("Telson (Servo): zprávu hlavnímu oknu nejde poslat: {error}");
        }
    }

    fn view_id_of(&self, webview: WebViewId) -> Option<ViewId> {
        self.views
            .iter()
            .find(|(_, view)| view.id() == webview)
            .map(|(id, _)| *id)
    }

    fn handle(&mut self, message: ToHost) {
        match message {
            ToHost::Open { view, url, scale } => {
                let Ok(url) = Url::parse(&url) else { return };
                self.delegate.scale.set(scale);
                let webview = WebViewBuilder::new(&self.servo, self.offscreen_ctx.clone())
                    .url(url)
                    .hidpi_scale_factor(Scale::new(scale))
                    .delegate(self.delegate.clone())
                    .build();
                // Nová stránka je skrytá, dokud ji hlavní okno neaktivuje.
                webview.set_focused(false);
                webview.hide();
                self.views.insert(view, webview);
            },
            ToHost::Close { view } => {
                self.controls.remove(&view);
                if let Some(webview) = self.views.remove(&view) {
                    self.delegate.audio.forget(webview.id());
                }
                if self.active == Some(view) {
                    self.active = None;
                }
            },
            ToHost::Load { view, url } => {
                if let (Some(webview), Ok(url)) = (self.views.get(&view), Url::parse(&url)) {
                    webview.load(url);
                }
            },
            ToHost::Reload { view } => {
                if let Some(webview) = self.views.get(&view) {
                    webview.reload();
                }
            },
            ToHost::Back { view, steps } => {
                if let Some(webview) = self.views.get(&view) {
                    webview.go_back(steps.max(1));
                }
            },
            ToHost::Forward { view, steps } => {
                if let Some(webview) = self.views.get(&view) {
                    webview.go_forward(steps.max(1));
                }
            },
            ToHost::SetActive { view, active } => {
                let Some(webview) = self.views.get(&view) else { return };
                if active {
                    webview.show();
                    webview.set_focused(true);
                    self.active = Some(view);
                    // Nově aktivní stránka potřebuje snímek hned.
                    self.delegate.new_frame.set(true);
                } else {
                    webview.set_focused(false);
                    webview.hide();
                    if self.active == Some(view) {
                        self.active = None;
                    }
                }
            },
            ToHost::Resize {
                view,
                width,
                height,
                scale,
            } => {
                let Some(webview) = self.views.get(&view) else { return };
                self.delegate.scale.set(scale);
                webview.set_hidpi_scale_factor(Scale::new(scale));
                let size = webview.size();
                if size.width as u32 != width || size.height as u32 != height {
                    webview.resize(PhysicalSize::new(width.max(1), height.max(1)));
                }
                self.delegate.new_frame.set(true);
            },
            ToHost::Input { view, event } => {
                if let Some(webview) = self.views.get(&view) {
                    webview.notify_input_event(event);
                }
            },
            ToHost::MemoryReport => {
                let proxy = self.proxy.clone();
                self.memory.request(&self.servo, move || {
                    let _ = proxy.send_event(HostEvent::WakeServo);
                });
            },
            ToHost::Find {
                view,
                text,
                forward,
                match_case,
                next,
            } => {
                if let Some(webview) = self.views.get(&view) {
                    self.delegate.audio.find(webview, &text, forward, match_case, next);
                }
            },
            ToHost::RunScript { view, code } => {
                if let Some(webview) = self.views.get(&view) {
                    webview.evaluate_javascript(code, |_| {});
                }
            },
            ToHost::StopFind { view } => {
                if let Some(webview) = self.views.get(&view) {
                    self.delegate.audio.stop_find(webview);
                }
            },
            ToHost::ScrollTo { view, x, y } => {
                if let Some(webview) = self.views.get(&view) {
                    self.delegate.audio.scroll_to(webview, x, y);
                }
            },
            ToHost::SetZoom { view, zoom } => {
                if let Some(webview) = self.views.get(&view) {
                    webview.set_page_zoom(zoom);
                }
            },
            ToHost::SetMuted { view, muted } => {
                if let Some(webview) = self.views.get(&view) {
                    self.delegate.audio.set_muted(webview, muted);
                }
            },
            ToHost::Experimental(enabled) => {
                crate::servo_tab::set_experimental_prefs(&self.servo, enabled);
            },
            ToHost::ControlResponse { view, response } => {
                if let Some(control) = self.controls.remove(&view) {
                    crate::servo_tab::respond_servo_control(control, response);
                }
            },
            ToHost::FrameAck => self.awaiting_ack = false,
            ToHost::Shutdown => {},
        }
    }

    /// Pošle hlavnímu oknu všechno, co se od minula změnilo.
    fn process(&mut self) {
        // Odkazy ke stažení – stahuje hlavní okno.
        let requests: Vec<(ViewId, String)> = self
            .views
            .iter()
            .flat_map(|(view, webview)| {
                self.delegate
                    .audio
                    .take_downloads(webview.id())
                    .into_iter()
                    .map(move |url| (*view, url))
            })
            .collect();
        for (view, url) in requests {
            self.send(&FromHost::DownloadRequest { view, url });
        }
        // Zprávy skriptu hesel – vyřizuje hlavní okno (trezor je tam).
        let messages: Vec<(ViewId, String)> = self
            .views
            .iter()
            .flat_map(|(view, webview)| {
                self.delegate
                    .audio
                    .take_password_messages(webview.id())
                    .into_iter()
                    .map(move |message| (*view, message))
            })
            .collect();
        for (view, message) in messages {
            self.send(&FromHost::PasswordMessage { view, message });
        }
        // Hotové měření paměti pošleme hlavnímu oknu.
        if let Some(per_url) = self.memory.take() {
            self.send(&FromHost::Memory {
                per_url: per_url.into_iter().collect(),
            });
        }
        // Stránky otevřené webem do nového okna.
        let new_webviews: Vec<WebView> = self.delegate.new_webviews.borrow_mut().drain(..).collect();
        for webview in new_webviews {
            let view = self.next_view;
            self.next_view += 1;
            webview.set_focused(false);
            webview.hide();
            self.views.insert(view, webview);
            self.send(&FromHost::NewView { view });
        }

        let closed: Vec<WebViewId> = self.delegate.closed.borrow_mut().drain(..).collect();
        for webview in closed {
            if let Some(view) = self.view_id_of(webview) {
                self.views.remove(&view);
                if self.active == Some(view) {
                    self.active = None;
                }
                self.send(&FromHost::Closed { view });
            }
        }

        // Menu, seznamy a dialogy – ukáže je hlavní okno.
        let controls: Vec<(WebViewId, EmbedderControl)> =
            self.delegate.controls.borrow_mut().drain(..).collect();
        for (webview, control) in controls {
            let Some(view) = self.view_id_of(webview) else { continue };
            if let Some(page) = crate::servo_tab::servo_control_to_page(&control) {
                self.controls.insert(view, control);
                self.send(&FromHost::Control {
                    view,
                    control: page,
                });
            }
        }
        let hidden: Vec<(WebViewId, EmbedderControlId)> =
            self.delegate.hidden_controls.borrow_mut().drain(..).collect();
        for (webview, id) in hidden {
            let Some(view) = self.view_id_of(webview) else { continue };
            if self.controls.get(&view).is_some_and(|control| control.id() == id) {
                self.controls.remove(&view);
                self.send(&FromHost::HideControl { view });
            }
        }

        let mut changed: Vec<WebViewId> = self.delegate.changed.borrow_mut().drain(..).collect();
        changed.dedup();
        for webview in changed {
            let Some(view) = self.view_id_of(webview) else { continue };
            let webview = &self.views[&view];
            let message = FromHost::State {
                view,
                url: webview.url().map(|u| u.to_string()),
                title: webview.page_title(),
                loading: webview.load_status() != LoadStatus::Complete,
                can_go_back: webview.can_go_back(),
                can_go_forward: webview.can_go_forward(),
                back_steps: self.delegate.history.borrow().get(&webview.id()).map(|&(_, c)| c).unwrap_or(0),
                forward_steps: self
                    .delegate
                    .history
                    .borrow()
                    .get(&webview.id())
                    .map(|&(len, c)| len.saturating_sub(c + 1))
                    .unwrap_or(0),
                cursor: webview.cursor(),
                status: webview.status_text(),
                audio_playing: self.delegate.audio.is_playing(webview.id()),
                scroll: self.delegate.audio.scroll(webview.id()),
                find: self.delegate.audio.find_result(webview.id()),
            };
            self.send(&message);
        }

        let mut favicons: Vec<WebViewId> =
            self.delegate.favicon_changed.borrow_mut().drain(..).collect();
        favicons.dedup();
        for webview in favicons {
            let Some(view) = self.view_id_of(webview) else { continue };
            let icon = self.views[&view]
                .favicon()
                .and_then(|image| crate::servo_tab::servo_image_to_rgba(&image));
            self.send(&FromHost::Favicon { view, icon });
        }

        if self.delegate.new_frame.get() && !self.awaiting_ack {
            self.send_frame();
        }
    }

    /// Vykreslí aktivní stránku a pošle snímek přes sdílenou paměť.
    fn send_frame(&mut self) {
        let Some(view) = self.active else { return };
        let Some(webview) = self.views.get(&view) else { return };
        self.delegate.new_frame.set(false);

        let _ = self.offscreen_ctx.make_current();
        webview.paint();
        let size = self.offscreen_ctx.size();
        let (width, height) = (size.width, size.height);
        if width == 0 || height == 0 {
            return;
        }
        let rect = DeviceIntRect::new(
            DeviceIntPoint::new(0, 0),
            DeviceIntPoint::new(width as i32, height as i32),
        );
        let Some(image) = self.offscreen_ctx.read_to_image(rect) else {
            return;
        };
        let pixels = image.into_raw();
        let needed = width as usize * height as usize * 4;
        if pixels.len() < needed {
            return;
        }

        // Sdílená paměť: při zvětšení snímku založíme nový soubor (hlavní okno může
        // ještě číst ze starého, smazaný soubor zůstane namapovaný, dokud ho drží).
        let too_small = self.shm.as_ref().is_none_or(|shm| shm.map.len() < needed);
        if too_small {
            match self.create_shm(needed) {
                Some(shm) => {
                    if let Some(old) = self.shm.replace(shm) {
                        let _ = std::fs::remove_file(&old.path);
                    }
                },
                None => return,
            }
        }
        let Some(shm) = &mut self.shm else { return };
        shm.map[..needed].copy_from_slice(&pixels[..needed]);
        let path = shm.path.clone();

        self.awaiting_ack = true;
        self.send(&FromHost::Frame {
            view,
            width,
            height,
            shm: path,
        });
    }

    fn create_shm(&mut self, size: usize) -> Option<Shm> {
        self.shm_generation += 1;
        let path = servo_ipc::runtime_dir().join(format!(
            "telson-servo-{}-{}.shm",
            std::process::id(),
            self.shm_generation
        ));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .map_err(|error| eprintln!("Telson (Servo): sdílená paměť: {error}"))
            .ok()?;
        // Rezerva, ať se při každé drobné změně velikosti nezakládá nový soubor.
        let size = size + size / 4;
        file.set_len(size as u64).ok()?;
        // SAFETY: soubor patří jen nám a hlavnímu oknu, které z něj jen čte.
        let map = unsafe { MmapMut::map_mut(&file) }
            .map_err(|error| eprintln!("Telson (Servo): sdílená paměť: {error}"))
            .ok()?;
        Some(Shm { path, map })
    }
}

/// Vstupní bod z `main()`: pokud jde o proces se Servem, spustí ho a vrátí `true`.
pub fn run_if_host() -> bool {
    match host_args() {
        Some(args) => {
            run(args);
            true
        },
        None => false,
    }
}
