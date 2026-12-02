//! Jádro Servo: jedna instance Serva (`ServoEngine`) a libovolný počet stránek (`ServoView`),
//! každá ve vlastním tabu.
//!
//! Servo kreslí do `OffscreenRenderingContext` (FBO ve stejném GL kontextu jako okno)
//! a egui ten snímek vloží do své plochy přes `PaintCallback`. Všechny stránky sdílejí
//! jeden offscreen kontext – vykresluje se vždy jen ta v aktivním tabu.
//! Postup je převzatý ze servoshell (Servo 0.8.0, ports/servoshell).
//!
//! Tahle instance běží v hlavním procesu a patří výchozímu profilu. Ostatní profily
//! mají Servo ve vlastním procesu (`servo_host.rs`, `servo_remote.rs`) – Servo má
//! nastavení (včetně složky s cookies) jedno pro celý proces.
//! Pomocné funkce dole (kurzor, favicon, události myši) sdílí obě varianty.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use euclid::{Point2D, Rect, Scale, Size2D};
use servo::{
    ContextMenuAction, ContextMenuItem, EmbedderControl, EmbedderControlId,
    SelectElementOptionOrOptgroup, SimpleDialog,
    CreateNewWebViewRequest, Cursor, DevicePixel, EventLoopWaker, Image, InputEvent, LoadStatus,
    MouseButton as ServoMouseButton, MouseButtonAction, MouseButtonEvent, MouseLeftViewportEvent,
    MouseMoveEvent, OffscreenRenderingContext, Opts, PixelFormat, PrefValue, RenderingContext,
    Servo, ServoBuilder, WebView, WebViewId,
    WebViewBuilder, WebViewDelegate, WheelDelta, WheelEvent, WheelMode,
};
use url::Url;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta};
use winit::keyboard::ModifiersState;
use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::UserEvent;
use crate::page_controls::{
    ContextInfo, ControlEvent, ControlResponse, DialogKind, EditCommand, PageControl, SelectRow,
};

/// Výška řádku pro kolečko myši (stejně jako servoshell).
const LINE_HEIGHT: f32 = 76.0;
const LINE_WIDTH: f32 = 76.0;

/// Probouzí winit smyčku, když Servo potřebuje zpracovat práci (volá se i z jiných vláken).
#[derive(Clone)]
pub struct Waker(pub EventLoopProxy<UserEvent>);

impl EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }

    fn wake(&self) {
    crate::trace::every("Servo wake", String::new);
        let _ = self.0.send_event(UserEvent::WakeServo);
    }
}

/// Společný delegát všech stránek Serva.
struct Delegate {
    window: Rc<Window>,
    rendering_context: Rc<OffscreenRenderingContext>,
    /// Stránky, které si vyžádal web (`target="_blank"`, `window.open`) a čekají na nový tab.
    new_webviews: RefCell<Vec<WebView>>,
    /// Stránky, které se samy zavřely (`window.close()`).
    closed_webviews: RefCell<Vec<WebView>>,
    /// Stránky, kterým se změnila ikona (favicon).
    favicon_changed: RefCell<Vec<WebViewId>>,
    /// Prvky, které chce stránka ukázat (menu, seznam, dialog), a ty, které skrývá.
    controls: RefCell<Vec<(WebViewId, EmbedderControl)>>,
    hidden_controls: RefCell<Vec<(WebViewId, EmbedderControlId)>>,
    /// Zvuk ve stránkách (hraje / ztlumeno).
    audio: crate::audio::ServoAudio,
    /// Historie stránek: (počet záznamů, index aktuálního).
    history: RefCell<std::collections::HashMap<WebViewId, (usize, usize)>>,
}

impl WebViewDelegate for Delegate {
    fn notify_new_frame_ready(&self, _webview: WebView) {
    crate::trace::every("Servo new_frame_ready", String::new);
        self.window.request_redraw();
    }

    // Při změnách stavu překreslíme GUI, aby lišta a taby ukazovaly aktuální údaje.
    fn notify_load_status_changed(&self, webview: WebView, status: LoadStatus) {
    crate::trace::mark(&format!("Servo load_status {status:?}"));
        self.audio.on_load_status(&webview, status);
        self.window.request_redraw();
    }

    fn show_console_message(&self, webview: WebView, _level: servo::ConsoleLogLevel, message: String) {
    crate::trace::every("Servo console", || message.chars().take(200).collect());
        if self.audio.on_console_message(&webview, &message) {
            self.window.request_redraw();
        }
    }

    fn notify_url_changed(&self, _webview: WebView, _url: Url) {
        self.window.request_redraw();
    }

    fn notify_page_title_changed(&self, _webview: WebView, _title: Option<String>) {
        self.window.request_redraw();
    }

    fn notify_cursor_changed(&self, _webview: WebView, _cursor: Cursor) {
        self.window.request_redraw();
    }

    // Text do stavového řádku (adresa odkazu pod myší).
    fn notify_status_text_changed(&self, _webview: WebView, _status: Option<String>) {
        self.window.request_redraw();
    }

    // Změna historie → aktualizovat tlačítka Zpět/Vpřed.
    fn notify_history_changed(&self, webview: WebView, entries: Vec<Url>, current: usize) {
        self.history.borrow_mut().insert(webview.id(), (entries.len(), current));
        self.window.request_redraw();
    }

    fn notify_favicon_changed(&self, webview: WebView) {
        self.favicon_changed.borrow_mut().push(webview.id());
        self.window.request_redraw();
    }

    fn notify_closed(&self, webview: WebView) {
        self.closed_webviews.borrow_mut().push(webview);
        self.window.request_redraw();
    }

    fn notify_crashed(&self, webview: WebView, reason: String, _backtrace: Option<String>) {
    crate::trace::mark(&format!("Servo crashed: {reason}"));
        let url = webview.url().map(|u| u.to_string()).unwrap_or_else(|| "(bez adresy)".into());
        eprintln!("Telson (Servo): stránka {url} spadla: {reason}");
    }

    fn show_embedder_control(&self, webview: WebView, control: EmbedderControl) {
        self.controls.borrow_mut().push((webview.id(), control));
        self.window.request_redraw();
    }

    fn hide_embedder_control(&self, webview: WebView, control_id: EmbedderControlId) {
        self.hidden_controls.borrow_mut().push((webview.id(), control_id));
        self.window.request_redraw();
    }

    fn request_create_new(&self, parent_webview: WebView, request: CreateNewWebViewRequest) {
        // Nový WebView musíme hned vytvořit a držet, jinak ho Servo zahodí.
        let webview = request
            .builder(self.rendering_context.clone())
            .hidpi_scale_factor(Scale::new(self.window.scale_factor() as f32))
            .delegate(parent_webview.delegate())
            .build();
        self.new_webviews.borrow_mut().push(webview);
        self.window.request_redraw();
    }
}

/// Funkce webové platformy, které má Servo hotové jen částečně, a proto je ve výchozím
/// stavu vypíná. Stejný seznam zapíná servoshell přepínačem
/// `--enable-experimental-web-platform-features` (Servo 0.8.0, ports/servoshell/prefs.rs).
pub const EXPERIMENTAL_PREFS: &[&str] = &[
    "dom_async_clipboard_enabled",
    "dom_exec_command_enabled",
    "dom_fontface_enabled",
    "dom_indexeddb_enabled",
    "dom_intersection_observer_enabled",
    "dom_navigator_protocol_handlers_enabled",
    "dom_notification_enabled",
    "dom_offscreen_canvas_enabled",
    "dom_permissions_enabled",
    "dom_sanitizer_enabled",
    "dom_storage_manager_api_enabled",
    "dom_webgl2_enabled",
    "dom_webgpu_enabled",
    "layout_css_backdrop_filter_enabled",
    "layout_css_columns_enabled",
    "layout_css_container_queries_enabled",
    "layout_css_ellipse_corners_enabled",
    "layout_css_font_variations_enabled",
];

/// Zapne/vypne experimentální funkce v dané instanci Serva.
pub fn set_experimental_prefs(servo: &Servo, enabled: bool) {
    for pref in EXPERIMENTAL_PREFS {
        servo.set_preference(pref, PrefValue::Bool(enabled));
    }
}

/// Nastavení Serva pro jeden profil. `config_dir` = složka s cookies a úložištěm stránek;
/// `None` = dočasný profil, data zůstanou jen v paměti.
pub fn servo_opts(config_dir: Option<PathBuf>) -> Opts {
    let mut opts = Opts::default();
    if let Some(dir) = &config_dir {
        if let Err(error) = std::fs::create_dir_all(dir) {
            eprintln!("Telson: složku dat Serva {} nejde vytvořit: {error}", dir.display());
        }
    }
    opts.temporary_storage = config_dir.is_none();
    opts.config_dir = config_dir;
    opts
}

/// Jedna instance Serva pro celé okno (výchozí profil).
pub struct ServoEngine {
    servo: Servo,
    rendering_context: Rc<OffscreenRenderingContext>,
    delegate: Rc<Delegate>,
    window: Rc<Window>,
    /// Měření paměti stránek: čekající výsledek a poslední hotový.
    memory: crate::servo_memory::Pending,
    memory_per_url: RefCell<crate::servo_memory::PerUrl>,
}

impl ServoEngine {
    pub fn new(
        proxy: EventLoopProxy<UserEvent>,
        rendering_context: Rc<OffscreenRenderingContext>,
        window: Rc<Window>,
        config_dir: Option<PathBuf>,
    ) -> Self {
        crate::trace::mark("ServoEngine::new…");
        let servo = ServoBuilder::default()
            .opts(servo_opts(config_dir))
            .event_loop_waker(Box::new(Waker(proxy)))
            .build();
        servo.setup_logging();

        let delegate = Rc::new(Delegate {
            window: window.clone(),
            rendering_context: rendering_context.clone(),
            new_webviews: RefCell::new(Vec::new()),
            closed_webviews: RefCell::new(Vec::new()),
            favicon_changed: RefCell::new(Vec::new()),
            controls: RefCell::new(Vec::new()),
            hidden_controls: RefCell::new(Vec::new()),
            audio: Default::default(),
            history: RefCell::new(Default::default()),
        });

        Self {
            servo,
            rendering_context,
            delegate,
            window,
            memory: Default::default(),
            memory_per_url: RefCell::new(Default::default()),
        }
    }

    /// Zapne/vypne experimentální funkce (WebGL 2, WebGPU, IndexedDB, Intersection
    /// Observer…). Projeví se u nově načtených stránek – aktuální je potřeba znovu načíst.
    pub fn set_experimental(&self, enabled: bool) {
        set_experimental_prefs(&self.servo, enabled);
    }

    /// Požádá Servo o měření paměti stránek (výsledek si vyzvedne `page_memory`).
    pub fn request_memory(&self) {
        self.memory.request(&self.servo, || {});
    }

    /// Přibližná paměť stránky `url` z posledního měření.
    pub fn page_memory(&self, url: &Url) -> Option<u64> {
        if let Some(fresh) = self.memory.take() {
            *self.memory_per_url.borrow_mut() = fresh;
        }
        crate::servo_memory::lookup(&self.memory_per_url.borrow(), url)
    }

    /// Nechá Servo zpracovat čekající práci. Volat při každé události smyčky.
    pub fn spin(&self) {
    crate::trace::every("Servo spin_event_loop", String::new);
        self.servo.spin_event_loop();
    }

    /// Otevře novou stránku.
    pub fn open(&self, url: Url) -> ServoView {
    crate::trace::mark(&format!("Servo open {url}"));
        let webview = WebViewBuilder::new(&self.servo, self.rendering_context.clone())
            .url(url)
            .hidpi_scale_factor(Scale::new(self.window.scale_factor() as f32))
            .delegate(self.delegate.clone())
            .build();
        ServoView::new(webview, self.rendering_context.clone(), self.delegate.clone())
    }

    /// Stránky, které si mezitím vyžádal web – každá patří do nového tabu.
    pub fn take_new_views(&self) -> Vec<ServoView> {
        self.delegate
            .new_webviews
            .borrow_mut()
            .drain(..)
            .map(|webview| ServoView::new(webview, self.rendering_context.clone(), self.delegate.clone()))
            .collect()
    }

    /// Stránky, kterým se od minula změnila ikona.
    pub fn take_favicon_changes(&self) -> Vec<WebViewId> {
        self.delegate.favicon_changed.borrow_mut().drain(..).collect()
    }

    /// Prvky (menu, seznam, dialog), které chtějí stránky ukázat.
    pub fn take_controls(&self) -> Vec<(WebViewId, EmbedderControl)> {
        self.delegate.controls.borrow_mut().drain(..).collect()
    }

    /// Prvky, které stránky samy zavřely.
    pub fn take_hidden_controls(&self) -> Vec<(WebViewId, EmbedderControlId)> {
        self.delegate.hidden_controls.borrow_mut().drain(..).collect()
    }

    /// Stránky, které se samy zavřely – jejich taby je potřeba odebrat.
    pub fn take_closed(&self) -> Vec<WebView> {
        self.delegate.closed_webviews.borrow_mut().drain(..).collect()
    }
}

/// Jedna stránka Serva (obsah jednoho tabu).
pub struct ServoView {
    webview: WebView,
    rendering_context: Rc<OffscreenRenderingContext>,
    /// Poslední pozice myši relativně k levému hornímu rohu stránky (fyzické pixely).
    mouse_point: Point2D<f32, DevicePixel>,
    /// Ikona stránky (favicon) nahraná v egui.
    favicon: Option<egui::TextureHandle>,
    /// Nová ikona pro mezipaměť favikon (záložky, rychlé volby).
    favicon_rgba: Option<(u32, u32, Vec<u8>)>,
    /// Prvek (menu, seznam, dialog), na jehož výsledek Servo čeká.
    control: Option<EmbedderControl>,
    control_events: Vec<ControlEvent>,
    delegate: Rc<Delegate>,
}

impl Drop for ServoView {
    fn drop(&mut self) {
        self.delegate.audio.forget(self.webview.id());
    }
}

impl ServoView {
    fn new(webview: WebView, rendering_context: Rc<OffscreenRenderingContext>, delegate: Rc<Delegate>) -> Self {
        Self {
            delegate,
            webview,
            rendering_context,
            mouse_point: Point2D::new(-1.0, -1.0),
            favicon: None,
            favicon_rgba: None,
            control: None,
            control_events: Vec::new(),
        }
    }

    /// Stránka chce ukázat menu, seznam nebo dialog.
    pub fn show_control(&mut self, control: EmbedderControl) {
        // Prvky, které zatím neumíme (výběr souboru, barvy…), zahodíme – Servo
        // pak dostane odpověď „zrušeno“.
        if let Some(page) = servo_control_to_page(&control) {
            self.control = Some(control);
            self.control_events.push(ControlEvent::Show(page));
        }
    }

    /// Servo prvek zavřelo samo.
    pub fn hide_control(&mut self, id: EmbedderControlId) {
        if self.control.as_ref().is_some_and(|control| control.id() == id) {
            self.control = None;
            self.control_events.push(ControlEvent::Hide);
        }
    }

    pub fn take_control_events(&mut self) -> Vec<ControlEvent> {
        std::mem::take(&mut self.control_events)
    }

    /// Výsledek z menu, seznamu nebo dialogu.
    pub fn respond(&mut self, response: ControlResponse) {
        if let Some(control) = self.control.take() {
            respond_servo_control(control, response);
        }
    }

    pub fn id(&self) -> WebViewId {
        self.webview.id()
    }

    /// Načte aktuální ikonu stránky do egui (volat po `take_favicon_changes`).
    pub fn reload_favicon(&mut self, ctx: &egui::Context) {
        let rgba = self.webview.favicon().and_then(|image| servo_image_to_rgba(&image));
        self.favicon = rgba.as_ref().map(|(w, h, rgba)| {
            let image = egui::ColorImage::from_rgba_unmultiplied([*w as usize, *h as usize], rgba);
            ctx.load_texture("servo-favicon", image, Default::default())
        });
        self.favicon_rgba = rgba;
    }

    /// Nová ikona stránky (RGBA) pro mezipaměť favikon – vrátí ji jen jednou.
    pub fn take_favicon_rgba(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        self.favicon_rgba.take()
    }

    pub fn favicon(&self) -> Option<egui::TextureId> {
        self.favicon.as_ref().map(|t| t.id())
    }

    pub fn is(&self, webview: &WebView) -> bool {
        self.webview.id() == webview.id()
    }

    /// Zobrazí stránku (aktivní tab) nebo ji skryje (ostatní taby – Servo je pak šetří).
    pub fn set_active(&self, active: bool) {
        if active {
            self.webview.show();
            self.webview.set_focused(true);
        } else {
            self.webview.set_focused(false);
            self.webview.hide();
        }
    }

    pub fn url(&self) -> Option<Url> {
        self.webview.url()
    }

    /// Poslední vykreslený snímek stránky (RGBA) pro náhled tabu. Volat, dokud je
    /// tab ještě aktivní – všechny stránky výchozího profilu kreslí do stejné plochy.
    pub fn snapshot(&self) -> Option<(u32, u32, Vec<u8>)> {
        let size = self.webview.size();
        let (w, h) = (size.width as i32, size.height as i32);
        if w <= 0 || h <= 0 {
            return None;
        }
        let _ = self.rendering_context.make_current();
        let rect = servo::DeviceIntRect::new(servo::DeviceIntPoint::new(0, 0), servo::DeviceIntPoint::new(w, h));
        let image = self.rendering_context.read_to_image(rect)?;
        let (width, height) = (image.width(), image.height());
        Some((width, height, image.into_raw()))
    }

    /// Přehrává stránka zvuk? / Je ztlumená?
    pub fn audio_playing(&self) -> bool {
        self.delegate.audio.is_playing(self.webview.id())
    }

    pub fn set_muted(&self, muted: bool) {
        self.delegate.audio.set_muted(&self.webview, muted);
    }

    /// Text pro stavový řádek (např. adresa odkazu pod myší).
    pub fn status_text(&self) -> Option<String> {
        self.webview.status_text()
    }

    /// Text pro tab: titulek stránky, případně URL.
    pub fn title(&self) -> String {
        self.webview
            .page_title()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| self.webview.url().map(|u| u.to_string()))
            .unwrap_or_else(|| crate::i18n::t("Nový tab").to_string())
    }

    pub fn load(&self, url: Url) {
        self.webview.load(url);
    }

    pub fn reload(&self) {
        self.webview.reload();
    }

    pub fn can_go_back(&self) -> bool {
        self.webview.can_go_back()
    }

    pub fn can_go_forward(&self) -> bool {
        self.webview.can_go_forward()
    }

    pub fn go_back(&self, steps: usize) {
        self.webview.go_back(steps.max(1));
    }

    pub fn go_forward(&self, steps: usize) {
        self.webview.go_forward(steps.max(1));
    }

    /// Odkazy ke stažení, na které uživatel ve stránce klikl (stáhne je Telson).
    pub fn take_download_requests(&self) -> Vec<String> {
        self.delegate.audio.take_downloads(self.webview.id())
    }

    /// Posun a velikost stránky (pro posuvníky – Servo je nekreslí).
    pub fn scroll_info(&self) -> Option<crate::audio::ScrollInfo> {
        self.delegate.audio.scroll(self.webview.id())
    }

    pub fn scroll_to(&self, x: f32, y: f32) {
        self.delegate.audio.scroll_to(&self.webview, x, y);
    }

    /// Hledání na stránce (Ctrl+F) – vloženým skriptem, Servo 0.8 ho v API nemá.
    pub fn find(&self, text: &str, forward: bool, match_case: bool, next: bool) {
        self.delegate.audio.find(&self.webview, text, forward, match_case, next);
    }

    pub fn stop_find(&self) {
        self.delegate.audio.stop_find(&self.webview);
    }

    /// Výsledek hledání: (počet nálezů, aktivní od 1).
    pub fn find_result(&self) -> Option<(usize, usize)> {
        self.delegate.audio.find_result(self.webview.id())
    }

    /// Přiblížení stránky (1.0 = 100 %).
    pub fn zoom(&self) -> f32 {
        self.webview.page_zoom()
    }

    pub fn set_zoom(&self, zoom: f32) {
        self.webview.set_page_zoom(zoom);
    }

    /// Kolik stránek je v historii před a za aktuální.
    pub fn history_steps(&self) -> (usize, usize) {
        match self.delegate.history.borrow().get(&self.webview.id()) {
            Some(&(len, current)) => (current, len.saturating_sub(current + 1)),
            None => (usize::from(self.can_go_back()), usize::from(self.can_go_forward())),
        }
    }

    /// `true`, dokud se stránka načítá.
    pub fn is_loading(&self) -> bool {
        self.webview.load_status() != LoadStatus::Complete
    }

    /// Kurzor požadovaný stránkou, převedený na kurzor egui.
    pub fn cursor_icon(&self) -> egui::CursorIcon {
        cursor_to_egui(self.webview.cursor())
    }

    /// Změní velikost stránky, pokud se plocha v okně změnila (fyzické pixely).
    pub fn resize_if_needed(&self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return;
        }
        let current = self.webview.size();
        if current.width as u32 != size.width || current.height as u32 != size.height {
            self.webview.resize(size);
        }
    }

    /// Nechá Servo vykreslit aktuální snímek do offscreen kontextu.
    pub fn paint(&self) {
        let _ = self.rendering_context.make_current();
        self.webview.paint();
        self.rendering_context.present();
    }

    /// Callback pro egui: zkopíruje snímek Serva do plochy egui.
    pub fn egui_paint_callback(&self, rect: egui::Rect) -> Option<egui::PaintCallback> {
        let render_to_parent = self.rendering_context.render_to_parent_callback()?;
        Some(egui::PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
                let clip = info.viewport_in_pixels();
                let rect_in_parent = Rect::new(
                    Point2D::new(clip.left_px, clip.from_bottom_px),
                    Size2D::new(clip.width_px, clip.height_px),
                );
                render_to_parent(painter.gl(), rect_in_parent)
            })),
        })
    }

    // ---- Vstup z myši -------------------------------------------------------------------

    /// `origin` = levý horní roh stránky v okně (fyzické pixely).
    pub fn mouse_move(&mut self, position: PhysicalPosition<f64>, origin: (f32, f32)) {
        let point = Point2D::new(position.x as f32 - origin.0, position.y as f32 - origin.1);
        let was_inside = self.contains(self.mouse_point);
        self.mouse_point = point;

        if !self.contains(point) {
            if was_inside {
                self.webview.notify_input_event(mouse_left_event());
            }
            return;
        }
        self.webview.notify_input_event(mouse_move_event(point));
    }

    pub fn mouse_button(&self, button: MouseButton, state: ElementState) {
        if !self.contains(self.mouse_point) {
            return;
        }
        self.webview
            .notify_input_event(mouse_button_event(button, state, self.mouse_point));
    }

    pub fn mouse_wheel(&self, delta: MouseScrollDelta) {
        if !self.contains(self.mouse_point) {
            return;
        }
        self.webview
            .notify_input_event(wheel_event(delta, self.mouse_point));
    }

    // ---- Klávesnice ----------------------------------------------------------------------

    /// Pošle klávesu do stránky. Zkratky jako Ctrl+C/V/A obslouží Servo samo
    /// (včetně systémové schránky).
    pub fn key_event(&self, event: &KeyEvent, modifiers: ModifiersState) {
        let event = crate::keyutils::keyboard_event_from_winit(event, modifiers);
        self.webview.notify_input_event(InputEvent::Keyboard(event));
    }

    fn contains(&self, point: Point2D<f32, DevicePixel>) -> bool {
        let size = self.webview.size();
        point.x >= 0.0 && point.y >= 0.0 && point.x < size.width && point.y < size.height
    }
}

/// Převede prvek ze Serva na společnou podobu, kterou kreslí hlavní okno.
/// `None` = prvek zatím neumíme ukázat.
pub fn servo_control_to_page(control: &EmbedderControl) -> Option<PageControl> {
    match control {
        EmbedderControl::ContextMenu(menu) => {
            let info = menu.element_info();
            let has = |wanted: ContextMenuAction| {
                menu.items().iter().any(|item| {
                    matches!(item, ContextMenuItem::Item { action, enabled: true, .. } if *action == wanted)
                })
            };
            let position = menu.position();
            Some(PageControl::ContextMenu(ContextInfo {
                x: position.min.x as f32,
                y: position.min.y as f32,
                link_url: info.link_url.as_ref().map(|url| url.to_string()),
                image_url: info.image_url.as_ref().map(|url| url.to_string()),
                can_cut: has(ContextMenuAction::Cut),
                can_copy: has(ContextMenuAction::Copy),
                can_paste: has(ContextMenuAction::Paste),
                can_select_all: has(ContextMenuAction::SelectAll),
            }))
        },
        EmbedderControl::SelectElement(select) => {
            let mut rows = Vec::new();
            for entry in select.options() {
                match entry {
                    SelectElementOptionOrOptgroup::Option(option) => rows.push(SelectRow::Option {
                        id: option.id,
                        label: option.label.clone(),
                        disabled: option.is_disabled,
                    }),
                    SelectElementOptionOrOptgroup::Optgroup { label, options } => {
                        rows.push(SelectRow::Group(label.clone()));
                        for option in options {
                            rows.push(SelectRow::Option {
                                id: option.id,
                                label: option.label.clone(),
                                disabled: option.is_disabled,
                            });
                        }
                    },
                }
            }
            let position = select.position();
            Some(PageControl::Select {
                x: position.min.x as f32,
                y: position.max.y as f32,
                rows,
                selected: select.selected_options(),
                multiple: select.allow_select_multiple(),
            })
        },
        EmbedderControl::FilePicker(picker) => Some(PageControl::FilePicker {
            multiple: picker.allow_select_multiple(),
            folder: false,
            filters: crate::filepicker::extensions_from_accept(picker.filter_patterns().iter().map(|p| p.0.as_str())),
            start: picker.current_paths().first().map(|p| p.to_string_lossy().into_owned()),
        }),
        EmbedderControl::SimpleDialog(dialog) => {
            let (kind, default_text) = match dialog {
                SimpleDialog::Alert(_) => (DialogKind::Alert, String::new()),
                SimpleDialog::Confirm(_) => (DialogKind::Confirm, String::new()),
                SimpleDialog::Prompt(prompt) => (DialogKind::Prompt, prompt.current_value().to_string()),
            };
            Some(PageControl::Dialog {
                kind,
                message: dialog.message().to_string(),
                default_text,
            })
        },
        _ => None,
    }
}

/// Předá Servu výsledek z menu, seznamu nebo dialogu.
pub fn respond_servo_control(control: EmbedderControl, response: ControlResponse) {
    match (control, response) {
        (EmbedderControl::ContextMenu(menu), ControlResponse::Menu(Some(command))) => {
            let action = match command {
                EditCommand::Cut => ContextMenuAction::Cut,
                EditCommand::Copy => ContextMenuAction::Copy,
                EditCommand::Paste => ContextMenuAction::Paste,
                EditCommand::SelectAll => ContextMenuAction::SelectAll,
            };
            menu.select(action);
        },
        (EmbedderControl::ContextMenu(menu), _) => menu.dismiss(),
        (EmbedderControl::SelectElement(mut select), ControlResponse::Select(Some(ids))) => {
            select.select(ids);
            select.submit();
        },
        (EmbedderControl::SelectElement(select), _) => select.submit(),
        (EmbedderControl::SimpleDialog(dialog), ControlResponse::Dialog { ok, text }) => match dialog {
            SimpleDialog::Alert(alert) => alert.confirm(),
            SimpleDialog::Confirm(confirm) => {
                if ok {
                    confirm.confirm()
                } else {
                    confirm.dismiss()
                }
            },
            SimpleDialog::Prompt(mut prompt) => {
                if ok {
                    prompt.set_current_value(&text);
                    prompt.confirm()
                } else {
                    prompt.dismiss()
                }
            },
        },
        (EmbedderControl::SimpleDialog(dialog), _) => dialog.dismiss(),
        (EmbedderControl::FilePicker(mut picker), ControlResponse::Files(Some(paths))) => {
            let paths: Vec<std::path::PathBuf> = paths.into_iter().map(std::path::PathBuf::from).collect();
            picker.select(&paths);
            picker.submit();
        },
        (EmbedderControl::FilePicker(picker), _) => picker.dismiss(),
        // Ostatní prvky odpoví „zrušeno“ samy, když je zahodíme.
        (other, _) => drop(other),
    }
}

/// Kurzor Serva převedený na kurzor egui.
pub fn cursor_to_egui(cursor: Cursor) -> egui::CursorIcon {
    use egui::CursorIcon as C;
    match cursor {
        Cursor::None => C::None,
        Cursor::Default => C::Default,
        Cursor::Pointer => C::PointingHand,
        Cursor::ContextMenu => C::ContextMenu,
        Cursor::Help => C::Help,
        Cursor::Progress => C::Progress,
        Cursor::Wait => C::Wait,
        Cursor::Cell => C::Cell,
        Cursor::Crosshair => C::Crosshair,
        Cursor::Text => C::Text,
        Cursor::VerticalText => C::VerticalText,
        Cursor::Alias => C::Alias,
        Cursor::Copy => C::Copy,
        Cursor::Move => C::Move,
        Cursor::NoDrop => C::NoDrop,
        Cursor::NotAllowed => C::NotAllowed,
        Cursor::Grab => C::Grab,
        Cursor::Grabbing => C::Grabbing,
        Cursor::EResize => C::ResizeEast,
        Cursor::NResize => C::ResizeNorth,
        Cursor::NeResize => C::ResizeNorthEast,
        Cursor::NwResize => C::ResizeNorthWest,
        Cursor::SResize => C::ResizeSouth,
        Cursor::SeResize => C::ResizeSouthEast,
        Cursor::SwResize => C::ResizeSouthWest,
        Cursor::WResize => C::ResizeWest,
        Cursor::EwResize => C::ResizeHorizontal,
        Cursor::NsResize => C::ResizeVertical,
        Cursor::NeswResize => C::ResizeNeSw,
        Cursor::NwseResize => C::ResizeNwSe,
        Cursor::ColResize => C::ResizeColumn,
        Cursor::RowResize => C::ResizeRow,
        Cursor::AllScroll => C::AllScroll,
        Cursor::ZoomIn => C::ZoomIn,
        Cursor::ZoomOut => C::ZoomOut,
    }
}

/// Událost tlačítka myši pro Servo. `point` = pozice ve stránce (fyzické pixely).
pub fn mouse_button_event(
    button: MouseButton,
    state: ElementState,
    point: Point2D<f32, DevicePixel>,
) -> InputEvent {
    let button = match button {
        MouseButton::Left => ServoMouseButton::Primary,
        MouseButton::Right => ServoMouseButton::Secondary,
        MouseButton::Middle => ServoMouseButton::Auxiliary,
        MouseButton::Back => ServoMouseButton::Back,
        MouseButton::Forward => ServoMouseButton::Forward,
        MouseButton::Other(value) => ServoMouseButton::Other(value),
    };
    let action = match state {
        ElementState::Pressed => MouseButtonAction::Down,
        ElementState::Released => MouseButtonAction::Up,
    };
    InputEvent::MouseButton(MouseButtonEvent::new(action, button, point.into()))
}

/// Událost kolečka myši pro Servo.
pub fn wheel_event(delta: MouseScrollDelta, point: Point2D<f32, DevicePixel>) -> InputEvent {
    let (x, y) = match delta {
        MouseScrollDelta::LineDelta(dx, dy) => ((dx * LINE_WIDTH) as f64, (dy * LINE_HEIGHT) as f64),
        MouseScrollDelta::PixelDelta(d) => (d.x, d.y),
    };
    let delta = WheelDelta {
        x,
        y,
        z: 0.0,
        mode: WheelMode::DeltaPixel,
    };
    InputEvent::Wheel(WheelEvent::new(delta, point.into()))
}

/// Události pohybu myši: pohyb, případně „myš opustila stránku“.
pub fn mouse_move_event(point: Point2D<f32, DevicePixel>) -> InputEvent {
    InputEvent::MouseMove(MouseMoveEvent::new(point.into()))
}

pub fn mouse_left_event() -> InputEvent {
    InputEvent::MouseLeftViewport(MouseLeftViewportEvent::default())
}

/// Převod obrázku ze Serva (favicon) na RGBA. Podle servoshell
/// (`embedder_image_to_egui_image` v ports/servoshell/desktop/gui.rs).
/// Prázdnou nebo úplně průhlednou ikonu nevrací – tab pak ukáže výchozí glóbus.
pub fn servo_image_to_rgba(image: &Image) -> Option<(u32, u32, Vec<u8>)> {
    if image.width == 0 || image.height == 0 {
        return None;
    }
    let data = image.data();
    let rgba: Vec<u8> = match image.format {
        PixelFormat::K8 => data.iter().flat_map(|&k| [k, k, k, 255]).collect(),
        PixelFormat::KA8 => data
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        PixelFormat::RGB8 => data
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        PixelFormat::RGBA8 => data.to_vec(),
        PixelFormat::BGRA8 => data
            .chunks_exact(4)
            .flat_map(|p| [p[2], p[1], p[0], p[3]])
            .collect(),
    };
    let expected = image.width as usize * image.height as usize * 4;
    if rgba.len() < expected || rgba.chunks_exact(4).all(|p| p[3] == 0) {
        return None;
    }
    Some((image.width, image.height, rgba))
}
