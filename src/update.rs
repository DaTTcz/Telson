//! Automatická aktualizace z GitHub Releases (stejný princip jako eR Commander / Term-IX).
//!
//! - Kontrola: `start_check(manual)` – vlákno se zeptá GitHub API na poslední release
//!   (`/repos/DaTTcz/Telson/releases/latest`). Při spuštění tiše (dialog jen při nové
//!   verzi), z menu Nápověda › Zkontrolovat aktualizace s dialogem i bez novinky.
//!   Automatickou kontrolu jde vypnout v Nastavení › Všeobecné (`Settings.update_check`).
//! - Verze: `CARGO_PKG_VERSION`; CI ji při tagu `vX.Y.Z` přepíše na verzi z tagu.
//! - Jak se aktualizuje, záleží na tom, jak je Telson „nainstalovaný“ (`InstallMode`):
//!   * **AppImage** (proměnná `APPIMAGE`) – stáhne nový `Telson-x86_64.AppImage`
//!     a přejmenováním nahradí ten původní.
//!   * **Přenosná složka** (tar.gz / zip) – Telson není jedna binárka, vedle ní leží
//!     soubory CEF; archiv obsahuje celou složku `Telson/`. Linux: rozbalí se do
//!     `.telson-update/` a soubory se přejmenováním přesunou na místo (běžící soubory
//!     si drží starou inode). Windows: soubory přesune skript až po ukončení Telsonu.
//!   * **Balíček** (.deb / .rpm – program v `/usr` nebo `/opt`) – soubory patří správci
//!     balíčků; otevře se stránka releasu.
//!   * **Instalátor na Windows** (vedle exe je `unins000.exe` z Inno Setup) – stáhne
//!     a spustí nový instalátor.
//!   * **Vývojová verze** (`…/target/…`) – jen oznámí novou verzi a nabídne stránku releasu.
//! - Restart: po přípravě aktualizace tlačítko „Restartovat“ ukončí Telson běžnou cestou
//!   (uloží relaci) a `restart_if_pending()` na konci `main()` spustí novou verzi.
//!
//! Názvy souborů v releasu (viz `.github/workflows/build.yml`) musí sedět s `asset_name()`.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::i18n::t;

const OWNER: &str = "DaTTcz";
const REPO: &str = "Telson";
const USER_AGENT: &str = concat!("Telson/", env!("CARGO_PKG_VERSION"), " (https://github.com/DaTTcz/Telson)");

/// Jak je Telson na tomhle počítači spuštěný – podle toho se liší aktualizace.
#[derive(Clone, Debug, PartialEq)]
pub enum InstallMode {
    /// Linux AppImage – cesta k souboru `.AppImage`.
    AppImage(PathBuf),
    /// Přenosná složka (rozbalený tar.gz / zip) – složka s programem.
    Portable(PathBuf),
    /// Balíček .deb / .rpm – soubory patří správci balíčků.
    Package,
    /// Windows, nainstalováno instalátorem.
    WindowsInstaller,
    /// Vývojové sestavení z `cargo run` – nic se nepřepisuje.
    Dev,
}

pub fn install_mode() -> InstallMode {
    let exe = std::env::current_exe().ok();
    let dir = exe.as_deref().and_then(Path::parent).map(Path::to_path_buf);
    if cfg!(target_os = "linux")
        && let Some(path) = std::env::var_os("APPIMAGE").filter(|p| !p.is_empty())
    {
        return InstallMode::AppImage(PathBuf::from(path));
    }
    let Some(dir) = dir else {
        return InstallMode::Dev;
    };
    if dir.components().any(|c| c.as_os_str() == "target") {
        return InstallMode::Dev;
    }
    if cfg!(target_os = "linux") && (dir.starts_with("/usr/") || dir.starts_with("/opt/")) {
        return InstallMode::Package;
    }
    if cfg!(windows) && dir.join("unins000.exe").is_file() {
        return InstallMode::WindowsInstaller;
    }
    InstallMode::Portable(dir)
}

/// Název souboru v releasu pro tento způsob instalace (`None` = nic se nestahuje).
fn asset_name(mode: &InstallMode) -> Option<&'static str> {
    match mode {
        InstallMode::AppImage(_) => Some("Telson-x86_64.AppImage"),
        InstallMode::Portable(_) if cfg!(windows) => Some("Telson-x86_64-pc-windows-msvc.zip"),
        InstallMode::Portable(_) => Some("Telson-x86_64-unknown-linux-gnu.tar.gz"),
        InstallMode::WindowsInstaller => Some("Telson-setup-x86_64.exe"),
        InstallMode::Package | InstallMode::Dev => None,
    }
}

#[derive(Clone, Debug)]
pub struct Release {
    /// Verze bez „v“ (`0.2.0`).
    pub version: String,
    /// Stránka releasu na GitHubu (poznámky k vydání).
    pub page: String,
    /// Adresa souboru pro tento způsob instalace (pokud existuje).
    pub asset: Option<(String, u64)>,
}

#[derive(Clone, Debug)]
enum State {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading { version: String, done: u64, total: u64 },
    /// Aktualizace je na disku, stačí restartovat.
    Ready(String),
    Failed(String),
}

struct Shared {
    state: State,
    /// Dialog se ukazuje (ruční kontrola, nebo se našla nová verze).
    visible: bool,
    /// Uživatel chce restartovat – `restart_if_pending()` spustí tohle.
    restart: Option<Restart>,
}

#[derive(Clone, Debug)]
enum Restart {
    /// Spustit program (nová AppImage / binárka).
    Run(PathBuf),
    /// Windows: skript, který po ukončení Telsonu přesune soubory a spustí ho znovu.
    #[allow(dead_code)]
    Script(PathBuf),
}

static SHARED: Mutex<Shared> = Mutex::new(Shared { state: State::Idle, visible: false, restart: None });

fn with<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
    let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut shared)
}

/// Verze tohoto sestavení.
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Je `remote` novější než `local`? (čísla oddělená tečkou, chybějící = 0)
pub fn is_newer(remote: &str, local: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.trim_start_matches('v')
            .split(['.', '-', '+'])
            .take(3)
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    let (mut r, mut l) = (parse(remote), parse(local));
    r.resize(3, 0);
    l.resize(3, 0);
    r > l
}

/// Spustí kontrolu ve vlákně. `manual` = z menu (dialog se ukáže i bez novinky).
pub fn start_check(manual: bool) {
    let busy = with(|s| {
        if matches!(s.state, State::Checking | State::Downloading { .. }) {
            s.visible |= manual;
            return true;
        }
        if let State::Ready(_) = s.state {
            s.visible |= manual;
            return true;
        }
        s.state = State::Checking;
        s.visible = manual;
        false
    });
    if busy {
        return;
    }
    std::thread::spawn(move || {
        let result = fetch_latest(&install_mode());
        with(|s| match result {
            Ok(release) if is_newer(&release.version, current_version()) => {
                s.state = State::Available(release);
                s.visible = true;
            },
            Ok(_) => s.state = State::UpToDate,
            Err(error) => {
                eprintln!("Telson: kontrola aktualizací: {error}");
                s.state = State::Failed(error);
            },
        });
    });
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .build()
        .into()
}

fn fetch_latest(mode: &InstallMode) -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{OWNER}/{REPO}/releases/latest");
    let mut response = agent()
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| tr!("GitHub nejde zastihnout: {error}", error = e))?;
    let status = response.status().as_u16();
    if status == 404 {
        return Err(t("Na GitHubu zatím není žádné vydání.").to_string());
    }
    if status >= 400 {
        return Err(tr!("GitHub odpověděl chybou {status}", status = status));
    }
    let body = response.body_mut().read_to_string().map_err(|e| e.to_string())?;
    let json: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let tag = json["tag_name"].as_str().ok_or_else(|| t("Odpověď GitHubu nemá verzi.").to_string())?;
    let page = json["html_url"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| format!("https://github.com/{OWNER}/{REPO}/releases/latest"));
    let asset = asset_name(mode).and_then(|name| {
        json["assets"].as_array()?.iter().find(|a| a["name"].as_str() == Some(name)).and_then(|a| {
            Some((a["browser_download_url"].as_str()?.to_string(), a["size"].as_u64().unwrap_or(0)))
        })
    });
    Ok(Release { version: tag.trim_start_matches('v').to_string(), page, asset })
}

/// Otevře adresu v prohlížeči systému.
fn open_url(url: &str) {
    #[cfg(windows)]
    let result = std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn();
    #[cfg(not(windows))]
    let result = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(error) = result {
        eprintln!("Telson: adresu {url} nejde otevřít: {error}");
    }
}

/// Stáhne a připraví aktualizaci ve vlákně.
fn start_install(release: Release) {
    let mode = install_mode();
    let Some((url, size)) = release.asset.clone() else {
        open_url(&release.page);
        with(|s| s.visible = false);
        return;
    };
    with(|s| s.state = State::Downloading { version: release.version.clone(), done: 0, total: size });
    std::thread::spawn(move || {
        let result = download(&url, &release.version).and_then(|file| apply(&mode, &file));
        with(|s| match result {
            Ok(restart) => {
                s.state = State::Ready(release.version.clone());
                // Restart se spustí, až na něj uživatel klikne (viz `window`).
                s.restart = Some(restart);
            },
            Err(error) => {
                eprintln!("Telson: aktualizace: {error}");
                s.state = State::Failed(error);
                s.visible = true;
            },
        });
    });
}

/// Složka na stažené soubory aktualizace.
fn update_dir() -> PathBuf {
    crate::profiles::data_dir().join("aktualizace")
}

fn download(url: &str, version: &str) -> Result<PathBuf, String> {
    let dir = update_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = url.rsplit('/').next().unwrap_or("telson-update");
    let path = dir.join(name);
    let mut response = agent().get(url).call().map_err(|e| tr!("Stahování se nepovedlo: {error}", error = e))?;
    let status = response.status().as_u16();
    if status >= 400 {
        return Err(tr!("Server odpověděl chybou {status}", status = status));
    }
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0_u64);
    let mut reader = response.body_mut().as_reader();
    let mut file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let mut buffer = vec![0_u8; 256 * 1024];
    let mut done = 0_u64;
    loop {
        let n = reader.read(&mut buffer).map_err(|e| tr!("Stahování se nepovedlo: {error}", error = e))?;
        if n == 0 {
            break;
        }
        file.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        with(|s| {
            if let State::Downloading { done: d, total: tt, .. } = &mut s.state {
                *d = done;
                if total > 0 {
                    *tt = total;
                }
            }
        });
    }
    file.flush().map_err(|e| e.to_string())?;
    if total > 0 && done != total {
        return Err(t("Stažený soubor je neúplný.").to_string());
    }
    eprintln!("Telson: staženo {} ({done} B) pro verzi {version}", path.display());
    Ok(path)
}

/// Nahradí program staženou verzí. Vrací, co spustit po restartu.
fn apply(mode: &InstallMode, file: &Path) -> Result<Restart, String> {
    match mode {
        InstallMode::AppImage(appimage) => {
            let new = appimage.with_extension("AppImage.new");
            std::fs::copy(file, &new).map_err(|e| tr!("Novou AppImage nejde zapsat: {error}", error = e))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755));
            }
            std::fs::rename(&new, appimage).map_err(|e| tr!("AppImage nejde nahradit: {error}", error = e))?;
            let _ = std::fs::remove_file(file);
            Ok(Restart::Run(appimage.clone()))
        },
        InstallMode::Portable(dir) => apply_portable(dir, file),
        InstallMode::WindowsInstaller => Ok(Restart::Run(file.to_path_buf())),
        InstallMode::Package | InstallMode::Dev => Err(t("Tuhle instalaci Telson sám neaktualizuje.").to_string()),
    }
}

#[cfg(not(windows))]
fn apply_portable(dir: &Path, file: &Path) -> Result<Restart, String> {
    // Rozbalit vedle programu (stejný disk → přesun přejmenováním).
    let staging = dir.join(".telson-update");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| tr!("Složku pro aktualizaci nejde vytvořit: {error}", error = e))?;
    let archive = std::fs::File::open(file).map_err(|e| e.to_string())?;
    tar::Archive::new(flate2::read::GzDecoder::new(archive))
        .unpack(&staging)
        .map_err(|e| tr!("Archiv nejde rozbalit: {error}", error = e))?;
    // Archiv obsahuje složku Telson/ – vezmeme její obsah (nebo rovnou kořen).
    let root = if staging.join("Telson").is_dir() { staging.join("Telson") } else { staging.clone() };
    let exe_name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_os_string()))
        .unwrap_or_else(|| "telson".into());
    if !root.join(&exe_name).is_file() {
        return Err(t("V archivu chybí program Telson.").to_string());
    }
    move_tree(&root, dir)?;
    let _ = std::fs::remove_dir_all(&staging);
    let _ = std::fs::remove_file(file);
    Ok(Restart::Run(launcher(dir, &exe_name)))
}

/// Co spustit: v balících je program `telson.bin` a vedle něj spouštěč `telson`
/// (skript, který při chybějících knihovnách přidá `lib-fallback/`).
#[cfg(not(windows))]
fn launcher(dir: &Path, exe_name: &std::ffi::OsStr) -> PathBuf {
    let script = dir.join("telson");
    if exe_name == "telson.bin" && script.is_file() { script } else { dir.join(exe_name) }
}

/// Přesune obsah `from` do `to` (podsložky rekurzivně, soubory přejmenováním).
#[cfg(not(windows))]
fn move_tree(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(from).map_err(|e| e.to_string())?.flatten() {
        let target = to.join(entry.file_name());
        let path = entry.path();
        if path.is_dir() {
            move_tree(&path, &target)?;
        } else {
            std::fs::rename(&path, &target)
                .map_err(|e| tr!("Soubor {file} nejde nahradit: {error}", file = target.display(), error = e))?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn apply_portable(dir: &Path, file: &Path) -> Result<Restart, String> {
    // Běžící soubory na Windows přepsat nejde – zip se rozbalí a soubory přesune
    // skript, až Telson skončí.
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let staging = update_dir().join("rozbaleno");
    let script = update_dir().join("telson-update.cmd");
    let content = format!(
        "@echo off\r\n\
         timeout /t 2 /nobreak >nul\r\n\
         if exist \"{staging}\" rmdir /s /q \"{staging}\"\r\n\
         powershell -NoProfile -Command \"Expand-Archive -LiteralPath '{zip}' -DestinationPath '{staging}' -Force\"\r\n\
         if exist \"{staging}\\Telson\" (set SRC={staging}\\Telson) else (set SRC={staging})\r\n\
         robocopy \"%SRC%\" \"{dir}\" /E /MOVE /NFL /NDL /NJH /NJS >nul\r\n\
         del \"{zip}\"\r\n\
         start \"\" \"{exe}\"\r\n\
         del \"%~f0\"\r\n",
        staging = staging.display(),
        zip = file.display(),
        dir = dir.display(),
        exe = exe.display(),
    );
    std::fs::write(&script, content).map_err(|e| e.to_string())?;
    Ok(Restart::Script(script))
}

/// Na konci `main()`: spustí novou verzi, pokud uživatel klikl na Restartovat.
pub fn restart_if_pending() {
    let Some(restart) = with(|s| s.restart.take().filter(|_| matches!(s.state, State::Idle))) else {
        return;
    };
    let result = match &restart {
        Restart::Run(path) => std::process::Command::new(path).spawn(),
        Restart::Script(script) => std::process::Command::new("cmd").arg("/C").arg(script).spawn(),
    };
    if let Err(error) = result {
        eprintln!("Telson: novou verzi nejde spustit: {error}");
    }
}

/// Dialog aktualizace uprostřed okna. Vrací `true`, když má Telson skončit (restart).
pub fn window(ctx: &egui::Context) -> bool {
    let (state, visible) = with(|s| (s.state.clone(), s.visible));
    if matches!(state, State::Downloading { .. } | State::Checking) {
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
    }
    if !visible || matches!(state, State::Idle) {
        return false;
    }
    let mut close = false;
    let mut quit = false;
    let mut install: Option<Release> = None;
    egui::Window::new(t("Aktualizace Telsonu"))
        .id(egui::Id::new("telson_update"))
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .collapsible(false)
        .resizable(false)
        .min_width(380.0)
        .max_width(420.0)
        .show(ctx, |ui| {
            ui.add_space(4.0);
            match &state {
                State::Idle => {},
                State::Checking => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(t("Hledám novou verzi…"));
                    });
                },
                State::UpToDate => {
                    ui.label(tr!("Máš nejnovější verzi {version}.", version = current_version()));
                },
                State::Available(release) => {
                    ui.label(
                        egui::RichText::new(tr!("Je k dispozici Telson {version}.", version = release.version))
                            .strong()
                            .size(16.0),
                    );
                    ui.weak(tr!("Teď máš verzi {version}.", version = current_version()));
                    ui.add_space(6.0);
                    let mode = install_mode();
                    match mode {
                        InstallMode::Package => {
                            ui.label(t("Telson je nainstalovaný balíčkem – stáhni nový .deb / .rpm ze stránky vydání."));
                        },
                        InstallMode::Dev => {
                            ui.label(t("Tohle je vývojové sestavení – aktualizuj zdrojové kódy (git pull)."));
                        },
                        _ if release.asset.is_none() => {
                            ui.label(t("Vydání zatím neobsahuje soubor pro tuhle instalaci."));
                        },
                        _ => {},
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let can_install = release.asset.is_some()
                            && !matches!(mode, InstallMode::Package | InstallMode::Dev);
                        if can_install {
                            if ui.button(t("Aktualizovat")).clicked() {
                                install = Some(release.clone());
                            }
                        } else if ui.button(t("Otevřít stránku vydání")).clicked() {
                            open_url(&release.page);
                            close = true;
                        }
                        if can_install && ui.button(t("Co je nového")).clicked() {
                            open_url(&release.page);
                        }
                        if ui.button(t("Později")).clicked() {
                            close = true;
                        }
                    });
                },
                State::Downloading { version, done, total } => {
                    ui.label(tr!("Stahuji Telson {version}…", version = version));
                    let progress = if *total > 0 { *done as f32 / *total as f32 } else { 0.0 };
                    ui.add(egui::ProgressBar::new(progress).show_percentage().desired_width(360.0));
                    ui.weak(crate::downloads::format_size(*done));
                    ui.weak(t("Okno můžeš zavřít, stahování poběží dál."));
                    if ui.button(t("Skrýt")).clicked() {
                        close = true;
                    }
                },
                State::Ready(version) => {
                    ui.label(tr!("Telson {version} je připravený.", version = version));
                    ui.weak(t("Nová verze se spustí po restartu (taby se obnoví)."));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button(t("Restartovat")).clicked() {
                            quit = true;
                        }
                        if ui.button(t("Později")).clicked() {
                            close = true;
                        }
                    });
                },
                State::Failed(error) => {
                    ui.label(egui::RichText::new(t("Aktualizace se nepovedla.")).color(ui.visuals().error_fg_color));
                    ui.add(egui::Label::new(egui::RichText::new(error).weak()).wrap());
                },
            }
            if matches!(state, State::UpToDate | State::Failed(_) | State::Checking) {
                ui.add_space(8.0);
                if ui.button(t("Zavřít")).clicked() {
                    close = true;
                }
            }
        });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        close = true;
    }
    if let Some(release) = install {
        start_install(release);
    }
    with(|s| {
        if close {
            s.visible = false;
            // Po zavření hotových stavů se vrátit do klidu (Ready zůstane – restart
            // se nabídne znovu z menu).
            if matches!(s.state, State::UpToDate | State::Failed(_) | State::Available(_)) {
                s.state = State::Idle;
            }
        }
        if quit {
            s.visible = false;
            s.state = State::Idle;
        }
    });
    quit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(is_newer("0.2", "0.1.5"));
    }
}
