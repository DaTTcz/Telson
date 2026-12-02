//! Úvodní okno s logem při spuštění Telsonu.
//!
//! Samostatné malé okno bez rámečku se stejným obsahem jako okno „O Telsonu“
//! (logo, název, verze, jádra, autor, licence) a textem o tom, co se právě děje. Ukáže se hned
//! na začátku, ještě než se spustí Servo a obnoví taby. Hlavní okno se vykreslí
//! (a tím na Waylandu teprve objeví), až úvodní okno zmizí – to je vidět aspoň
//! `MIN_SHOWN` od chvíle, kdy běží smyčka událostí (dřív ho kompozitor nemusí ukázat).
//! Vypnout jde v Nastavení › Všeobecné.

use std::time::{Duration, Instant};

use egui_glow::EguiGlow;
use servo::{RenderingContext, WindowRenderingContext};
use winit::dpi::LogicalSize;
use winit::event_loop::ActiveEventLoop;
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::{Window, WindowId};

use crate::i18n::t;

const LOGO_PNG: &[u8] = include_bytes!("../assets/icon/telson-256.png");

/// Nejkratší doba, po kterou je úvodní okno vidět.
pub const MIN_SHOWN: Duration = Duration::from_millis(1600);
/// Velikost okna (logické body).
const WIDTH: f64 = 400.0;
const HEIGHT: f64 = 400.0;
/// Velikost loga v bodech.
const LOGO_SIZE: f32 = 144.0;

pub struct SplashWindow {
    window: Window,
    ctx: WindowRenderingContext,
    egui: EguiGlow,
    logo: Option<egui::TextureHandle>,
    /// Od kdy je okno opravdu vidět (běží smyčka událostí); `None` = ještě ne.
    shown: Option<Instant>,
    status: String,
}

impl SplashWindow {
    /// Vytvoří a hned vykreslí úvodní okno. `None`, když se okno nepodaří vytvořit
    /// (Telson se pak spustí bez něj).
    pub fn new(event_loop: &ActiveEventLoop, icon: Option<winit::window::Icon>, status: &str) -> Option<Self> {
        let attributes = Window::default_attributes()
            .with_title("Telson")
            .with_decorations(false)
            .with_resizable(false)
            .with_inner_size(LogicalSize::new(WIDTH, HEIGHT))
            .with_window_icon(icon);
        #[cfg(target_os = "linux")]
        let attributes = winit::platform::wayland::WindowAttributesExtWayland::with_name(
            attributes,
            crate::desktop::APP_ID,
            crate::desktop::APP_ID,
        );
        let window = event_loop.create_window(attributes).ok()?;
        // Na X11 jde okno umístit doprostřed obrazovky; na Waylandu rozhoduje kompozitor.
        if let Some(monitor) = window.current_monitor().or_else(|| event_loop.primary_monitor()) {
            let screen = monitor.size();
            let size = window.outer_size();
            let origin = monitor.position();
            window.set_outer_position(winit::dpi::PhysicalPosition::new(
                origin.x + (screen.width as i32 - size.width as i32) / 2,
                origin.y + (screen.height as i32 - size.height as i32) / 2,
            ));
        }
        let ctx = WindowRenderingContext::new(
            event_loop.display_handle().ok()?,
            window.window_handle().ok()?,
            window.inner_size(),
        )
        .ok()?;
        ctx.make_current().ok()?;
        let egui = EguiGlow::new(event_loop, ctx.glow_gl_api(), None, None, false);
        let logo = load_logo(&egui.egui_ctx);
        let mut splash = Self {
            window,
            ctx,
            egui,
            logo,
            shown: None,
            status: status.to_string(),
        };
        splash.draw();
        Some(splash)
    }

    pub fn id(&self) -> WindowId {
        self.window.id()
    }

    /// Smyčka událostí běží – od teď se počítá doba, po kterou je okno vidět.
    /// Běží už odpočet (`start_timer`)?
    pub fn timer_started(&self) -> bool {
        self.shown.is_some()
    }

    pub fn start_timer(&mut self) {
        if self.shown.is_none() {
            self.shown = Some(Instant::now());
            self.window.request_redraw();
        }
    }

    /// Za jak dlouho smí okno zmizet (nula = už teď).
    pub fn remaining(&self) -> Duration {
        match self.shown {
            Some(shown) => MIN_SHOWN.saturating_sub(shown.elapsed()),
            None => MIN_SHOWN,
        }
    }

    /// Změní text o tom, co se právě děje, a hned okno překreslí.
    pub fn set_status(&mut self, status: &str) {
        self.status = status.to_string();
        self.draw();
    }

    /// Vykreslí okno (také při `RedrawRequested` od systému).
    pub fn draw(&mut self) {
        if self.ctx.make_current().is_err() {
            return;
        }
        self.ctx.prepare_for_rendering();
        let logo = self.logo.as_ref().map(|t| t.id());
        let status = self.status.clone();
        self.egui.run(&self.window, |ui| paint(ui, logo, &status));
        let size = self.window.inner_size();
        let bg = self
            .egui
            .egui_ctx
            .global_style()
            .visuals
            .panel_fill
            .to_normalized_gamma_f32();
        self.egui.painter.clear([size.width, size.height], bg);
        self.egui.paint(&self.window);
        self.ctx.present();
    }

    /// Zavře okno – GUI a GL kontext uklidí dřív než okno samotné.
    pub fn close(mut self) {
        let _ = self.ctx.make_current();
        self.egui.destroy();
        let SplashWindow { window, ctx, egui, logo, .. } = self;
        drop(logo);
        drop(egui);
        drop(ctx);
        drop(window);
    }
}

/// Velké logo Telsonu jako textura (úvodní okno, okno „O Telsonu“).
pub fn load_logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let image = image::load_from_memory(LOGO_PNG).ok()?.into_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Some(ctx.load_texture("telson-logo", color, egui::TextureOptions::LINEAR))
}

fn paint(ui: &mut egui::Ui, logo: Option<egui::TextureId>, status: &str) {
    let ctx = ui.ctx().clone();
    let painter = ctx.layer_painter(egui::LayerId::background());
    let screen = ctx.content_rect();
    let style = ctx.global_style();
    let visuals = style.visuals.clone();
    painter.rect_filled(screen, 0.0, visuals.panel_fill);
    // Okno nemá rámeček – tenký okraj, ať nesplývá s pozadím.
    painter.rect_stroke(
        screen.shrink(0.5),
        0.0,
        visuals.widgets.noninteractive.bg_stroke,
        egui::StrokeKind::Inside,
    );

    // Stejný obsah a rozestupy jako okno „O Telsonu“ (chrome::about_window), jen bez
    // tlačítka Zavřít – dole je místo něj text o tom, co se právě děje.
    let body = style
        .text_styles
        .get(&egui::TextStyle::Body)
        .map(|f| f.size)
        .unwrap_or(14.0);
    let gap = style.spacing.item_spacing.y;
    let center_x = screen.center().x;
    let mut y = screen.top() + 18.0;
    let line = |y: &mut f32, text: String, size: f32, color: egui::Color32| {
        let galley = painter.layout_no_wrap(text, egui::FontId::proportional(size), color);
        let height = galley.size().y;
        painter.galley(
            egui::pos2(center_x - galley.size().x / 2.0, *y),
            galley,
            color,
        );
        *y += height + gap;
    };
    if let Some(logo) = logo {
        let rect = egui::Rect::from_min_size(
            egui::pos2(center_x - LOGO_SIZE / 2.0, y),
            egui::vec2(LOGO_SIZE, LOGO_SIZE),
        );
        painter.image(
            logo,
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        y += LOGO_SIZE + gap;
    }
    y += 10.0;
    line(&mut y, "Telson".to_string(), 30.0, visuals.strong_text_color());
    line(&mut y, t("Webový prohlížeč").to_string(), body, visuals.text_color());
    y += 6.0;
    line(
        &mut y,
        tr!("Verze {version}", version = env!("CARGO_PKG_VERSION")),
        15.0,
        visuals.text_color(),
    );
    y += 12.0;
    line(
        &mut y,
        t("Jádra: Servo 0.8 · Blink (CEF 156)").to_string(),
        body,
        visuals.weak_text_color(),
    );
    y += 12.0;
    line(&mut y, t("Autor: David Trubka").to_string(), body, visuals.text_color());
    line(
        &mut y,
        "© David Trubka · PolyForm Noncommercial 1.0.0".to_string(),
        body,
        visuals.weak_text_color(),
    );
    painter.text(
        egui::pos2(center_x, screen.bottom() - 14.0),
        egui::Align2::CENTER_BOTTOM,
        status,
        egui::FontId::proportional(12.5),
        visuals.weak_text_color(),
    );
}
