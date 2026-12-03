//! Jeden Telson nad stejnými daty.
//!
//! První Telson zamkne `telson.lock` v datové složce a naslouchá (Linux: unixový socket,
//! Windows: TCP 127.0.0.1 + token – `servo_ipc::Listener`). Adresu zapíše do
//! `telson.instance`. Další spuštění zámek nedostane, pošle běžícímu Telsonu své adresy
//! (odkazy, soubory) a skončí. Běžící Telson je otevře v nových tabech, bez adres jen
//! vytáhne okno do popředí.
//!
//! Proč: druhá instance by sdílela složku CEF (root_cache_path) – CEF pak v běžícím
//! Telsonu otevřel vlastní okno Chromia „Nová karta“.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::servo_ipc;

/// Zpráva od dalšího spuštění Telsonu.
#[derive(Serialize, Deserialize, Debug, Default)]
pub struct Request {
    /// Adresy k otevření v nových tabech (soubory už jako `file://`). Prázdné = jen popředí.
    pub urls: Vec<String>,
    /// Wayland: aktivační token od aplikace, která Telson spustila (`XDG_ACTIVATION_TOKEN`)
    /// – bez něj KWin okno do popředí nepustí, jen ho zvýrazní v panelu.
    #[serde(default)]
    pub activation_token: Option<String>,
}

/// Žádosti, které čekají na zpracování v hlavní smyčce.
static PENDING: Mutex<Vec<Request>> = Mutex::new(Vec::new());
/// Naslouchání první instance (založené v `acquire`, vlákno až v `start_listening`).
static LISTENER: Mutex<Option<servo_ipc::Listener>> = Mutex::new(None);

fn lock_path() -> PathBuf {
    crate::profiles::data_dir().join("telson.lock")
}

fn address_path() -> PathBuf {
    crate::profiles::data_dir().join("telson.instance")
}

/// Adresy z příkazové řádky (přepínače `--…` se přeskočí). Relativní cesty k souborům se
/// převedou na absolutní `file://` – běžící Telson má jinou pracovní složku.
pub fn args_urls() -> Vec<String> {
    std::env::args()
        .skip(1)
        .filter(|arg| !arg.starts_with("--") && !arg.is_empty())
        .filter_map(|arg| to_url(&arg))
        .collect()
}

fn to_url(arg: &str) -> Option<String> {
    // Cesta, která na disku existuje, má přednost (i „C:\…“ by jinak prošlo jako adresa).
    let path = std::path::Path::new(arg);
    if path.exists() {
        let absolute = std::fs::canonicalize(path).ok()?;
        return Url::from_file_path(absolute).ok().map(|u| u.to_string());
    }
    match Url::parse(arg) {
        Ok(url) => Some(url.to_string()),
        // „example.com“ bez schématu – jako z adresního řádku.
        Err(_) if arg.contains('.') && !arg.contains(char::is_whitespace) => {
            Url::parse(&format!("https://{arg}")).ok().map(|u| u.to_string())
        },
        Err(_) => None,
    }
}

/// Zjistí, jestli jsme první Telson. `true` = pokračovat (a naslouchat), `false` = žádost
/// předaná běžícímu Telsonu, skončit. Volat před spuštěním CEF a bez dalších vláken.
pub fn acquire() -> bool {
    let dir = crate::profiles::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_path())
    else {
        return true; // zámek nejde vytvořit – raději spustit
    };
    let request = Request {
        urls: args_urls(),
        activation_token: std::env::var("XDG_ACTIVATION_TOKEN").ok().filter(|t| !t.is_empty()),
    };
    // Pár sekund zkoušet: po „Restartovat“ (aktualizace) se nový Telson spustí dřív,
    // než starý doběhne a zámek pustí – starý už pak zprávu nepřijme.
    for _ in 0..50 {
        match file.try_lock() {
            Ok(()) => {
                // Soubor musí zůstat otevřený po celý běh.
                std::mem::forget(file);
                listen();
                PENDING.lock().unwrap_or_else(|e| e.into_inner()).push(request);
                return true;
            },
            Err(std::fs::TryLockError::WouldBlock) => {
                if send_to_running(&request) {
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            },
            Err(_) => return true,
        }
    }
    eprintln!("Telson už běží, ale neodpovídá.");
    false
}

/// Pošle žádost běžícímu Telsonu. `false` = nepodařilo se (např. právě končí).
fn send_to_running(request: &Request) -> bool {
    let Ok(address) = std::fs::read_to_string(address_path()) else {
        return false;
    };
    let Ok(mut stream) = servo_ipc::connect(std::ffi::OsStr::new(address.trim())) else {
        return false;
    };
    servo_ipc::send(&mut stream, request).is_ok()
}

/// Založí naslouchání a zapíše jeho adresu (bez vlákna – to až `start_listening`).
fn listen() {
    match servo_ipc::Listener::bind("telson-instance") {
        Ok(listener) => {
            let address = listener.address().to_string_lossy().into_owned();
            if let Err(error) = std::fs::write(address_path(), address) {
                eprintln!("Telson: adresu pro další spuštění nejde zapsat: {error}");
            }
            *LISTENER.lock().unwrap_or_else(|e| e.into_inner()) = Some(listener);
        },
        Err(error) => eprintln!("Telson: naslouchání pro další spuštění selhalo: {error}"),
    }
}

/// Spustí vlákno, které přijímá žádosti dalších spuštění; `wake` probudí hlavní smyčku.
pub fn start_listening(wake: impl Fn() + Send + Sync + 'static) {
    let Some(listener) = LISTENER.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let wake = std::sync::Arc::new(wake);
    std::thread::spawn(move || {
        loop {
            match listener.accept() {
                Ok(stream) => {
                    let wake = wake.clone();
                    // Každé spojení zvlášť – pomalý klient nezdrží ostatní.
                    std::thread::spawn(move || {
                        servo_ipc::read_loop::<Request>(stream, |request| {
                            PENDING.lock().unwrap_or_else(|e| e.into_inner()).push(request);
                            wake();
                        });
                    });
                },
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(150)),
            }
        }
    });
}

/// Vybere čekající žádosti (hlavní smyčka).
pub fn take_pending() -> Vec<Request> {
    std::mem::take(&mut *PENDING.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Vytáhne okno do popředí. Na Waylandu s aktivačním tokenem přes `xdg_activation_v1`
/// (winit to pro už otevřené okno neumí), jinak (X11, Windows, bez tokenu) `focus_window`.
pub fn activate(window: &winit::window::Window, token: Option<&str>) {
    #[cfg(target_os = "linux")]
    if let Some(token) = token
        && wayland_activate(window, token)
    {
        return;
    }
    let _ = token;
    window.focus_window();
}

#[cfg(target_os = "linux")]
fn wayland_activate(window: &winit::window::Window, token: &str) -> bool {
    use wayland_client::backend::{Backend, ObjectId};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_registry, wl_surface::WlSurface};
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
    use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::{self, XdgActivationV1};
    use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};

    struct State;
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    impl Dispatch<XdgActivationV1, ()> for State {
        fn event(
            _: &mut Self,
            _: &XdgActivationV1,
            _: xdg_activation_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    let (Ok(display), Ok(handle)) = (window.display_handle(), window.window_handle()) else {
        return false;
    };
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(handle)) = (display.as_raw(), handle.as_raw())
    else {
        return false; // X11 – stačí focus_window
    };
    // Spojení s Waylandem sdílíme s winitem (stejný wl_display), vlastní fronta událostí.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);
    let Ok((globals, mut queue)) = registry_queue_init::<State>(&connection) else {
        return false;
    };
    let qh = queue.handle();
    let Ok(activation) = globals.bind::<XdgActivationV1, _, _>(&qh, 1..=1, ()) else {
        return false; // kompozitor protokol nemá
    };
    let Ok(id) = (unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) }) else {
        return false;
    };
    let Ok(surface) = WlSurface::from_id(&connection, id) else {
        return false;
    };
    activation.activate(token.to_string(), &surface);
    activation.destroy();
    let _ = queue.roundtrip(&mut State);
    true
}
