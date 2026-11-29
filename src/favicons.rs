//! Mezipaměť ikon stránek (favicon) podle domény – pro lištu záložek a rychlé volby
//! na startovací stránce. Ikony se berou z otevřených tabů (obě jádra je stahují samy)
//! a ukládají do `~/.local/share/telson/favicony/<doména>.png`, takže jsou vidět i po
//! restartu, než stránku zase otevřeš.

use std::collections::HashMap;
use std::path::PathBuf;

use url::Url;

#[derive(Default)]
pub struct FaviconCache {
    /// Doména → textura (`None` = ikonu nemáme, ať ji nehledáme na disku pořád dokola).
    textures: HashMap<String, Option<egui::TextureHandle>>,
}

fn dir() -> PathBuf {
    crate::profiles::data_dir().join("favicony")
}

/// Klíč mezipaměti: doména bez „www.“.
fn key(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    let host = url.host_str()?.trim_start_matches("www.");
    Some(host.to_lowercase())
}

/// Bezpečný název souboru pro doménu.
fn file_for(key: &str) -> PathBuf {
    let name: String = key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
        .collect();
    dir().join(format!("{name}.png"))
}

impl FaviconCache {
    /// Uloží ikonu stránky `url` (RGBA, šířka × výška).
    pub fn store(&mut self, ctx: &egui::Context, url: &str, width: u32, height: u32, rgba: &[u8]) {
        let Some(key) = key(url) else { return };
        let len = width as usize * height as usize * 4;
        if width == 0 || height == 0 || rgba.len() < len {
            return;
        }
        let image = egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba[..len]);
        let texture = ctx.load_texture(format!("favicon-{key}"), image, Default::default());
        self.textures.insert(key.clone(), Some(texture));

        let _ = std::fs::create_dir_all(dir());
        if let Some(buffer) = image::RgbaImage::from_raw(width, height, rgba[..len].to_vec()) {
            if let Err(error) = buffer.save(file_for(&key)) {
                log::warn!("Telson: ikonu {key} nejde uložit: {error}");
            }
        }
    }

    /// Ikona pro adresu `url` – z paměti, jinak z disku.
    pub fn get(&mut self, ctx: &egui::Context, url: &str) -> Option<egui::TextureId> {
        let key = key(url)?;
        if let Some(entry) = self.textures.get(&key) {
            return entry.as_ref().map(|t| t.id());
        }
        let texture = image::open(file_for(&key)).ok().map(|image| {
            let image = image.into_rgba8();
            let size = [image.width() as usize, image.height() as usize];
            let color = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
            ctx.load_texture(format!("favicon-{key}"), color, Default::default())
        });
        let id = texture.as_ref().map(|t| t.id());
        self.textures.insert(key, texture);
        id
    }

    /// Ikona, a když chybí, jednou ji stáhnout na pozadí (ikonová služba DuckDuckGo,
    /// bez klíče). Pro vyhledávače, které uživatel ještě nenavštívil.
    pub fn get_or_fetch(&mut self, ctx: &egui::Context, url: &str) -> Option<egui::TextureId> {
        if let Some(id) = self.get(ctx, url) {
            return Some(id);
        }
        let key = key(url)?;
        let mut fetched = None;
        if let Ok(mut jobs) = fetch_jobs().lock() {
            match jobs.get_mut(&key) {
                None => {
                    jobs.insert(key.clone(), Fetch::Running);
                    let thread_key = key.clone();
                    let ctx = ctx.clone();
                    std::thread::spawn(move || {
                        let result = download_icon(&thread_key);
                        if let Ok(mut jobs) = fetch_jobs().lock() {
                            jobs.insert(
                                thread_key,
                                match result {
                                    Some(icon) => Fetch::Done(icon),
                                    None => Fetch::Failed,
                                },
                            );
                        }
                        ctx.request_repaint();
                    });
                },
                Some(job @ Fetch::Done(_)) => {
                    if let Fetch::Done(icon) = std::mem::replace(job, Fetch::Failed) {
                        fetched = Some(icon);
                    }
                },
                Some(_) => {},
            }
        }
        let (width, height, rgba) = fetched?;
        self.store(ctx, url, width, height, &rgba);
        self.get(ctx, url)
    }
}

enum Fetch {
    Running,
    Done((u32, u32, Vec<u8>)),
    /// Nepovedlo se (nebo už převzato) – nezkoušet znovu do restartu.
    Failed,
}

fn fetch_jobs() -> &'static std::sync::Mutex<HashMap<String, Fetch>> {
    static JOBS: std::sync::OnceLock<std::sync::Mutex<HashMap<String, Fetch>>> = std::sync::OnceLock::new();
    JOBS.get_or_init(Default::default)
}

/// Stáhne ikonu domény a převede ji na RGBA (nejvýš 64 × 64).
fn download_icon(host: &str) -> Option<(u32, u32, Vec<u8>)> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent("Telson/0.0.1 (https://github.com/DaTTcz/Telson)")
        .timeout_global(Some(std::time::Duration::from_secs(15)))
        .build()
        .into();
    let url = format!("https://icons.duckduckgo.com/ip3/{host}.ico");
    let mut response = agent.get(&url).call().ok()?;
    let bytes = response.body_mut().read_to_vec().ok()?;
    let mut image = image::load_from_memory(&bytes).ok()?;
    if image.width() > 64 || image.height() > 64 {
        image = image.thumbnail(64, 64);
    }
    let rgba = image.into_rgba8();
    Some((rgba.width(), rgba.height(), rgba.into_raw()))
}
