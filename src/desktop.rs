//! Registrace Telsonu v pracovním prostředí Linuxu (KDE, GNOME…).
//!
//! Na Waylandu si okno ikonu nenastavuje samo – panel ji najde v souboru
//! `telson.desktop` podle app_id okna. Při spuštění proto zapíšeme (jen když se liší)
//! `~/.local/share/applications/telson.desktop` a ikony do
//! `~/.local/share/icons/hicolor/<velikost>/apps/telson.png`.

/// app_id okna (Wayland) a WM_CLASS (X11) – musí odpovídat názvu souboru `.desktop`.
pub const APP_ID: &str = "telson";

#[cfg(target_os = "linux")]
const ICONS: &[(&str, &[u8])] = &[
    ("32x32", include_bytes!("../assets/icon/telson-32.png")),
    ("48x48", include_bytes!("../assets/icon/telson-48.png")),
    ("64x64", include_bytes!("../assets/icon/telson-64.png")),
    ("128x128", include_bytes!("../assets/icon/telson-128.png")),
    ("256x256", include_bytes!("../assets/icon/telson-256.png")),
    ("512x512", include_bytes!("../assets/icon/telson-512.png")),
];

/// Zapíše soubor, jen když neexistuje nebo má jiný obsah. Vrací `true` při zápisu.
#[cfg(target_os = "linux")]
fn write_if_changed(path: &std::path::Path, data: &[u8]) -> bool {
    if std::fs::read(path).is_ok_and(|old| old == data) {
        return false;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match std::fs::write(path, data) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("Telson: {} se nepodařilo zapsat: {error}", path.display());
            false
        },
    }
}

/// Spustí pomocný nástroj na pozadí (počká na něj ve vlákně, ať nezůstane „zombie“).
#[cfg(target_os = "linux")]
fn run_quietly(program: &'static str, args: Vec<std::ffi::OsString>) {
    std::thread::spawn(move || {
        let _ = std::process::Command::new(program)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    });
}

/// Zaregistruje Telson (soubor `.desktop` a ikony). Chyby jen vypíše.
#[cfg(target_os = "linux")]
pub fn register() {
    let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
        return;
    };
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));

    let mut icons_changed = false;
    for (size, png) in ICONS {
        let path = data.join("icons/hicolor").join(size).join("apps/telson.png");
        icons_changed |= write_if_changed(&path, png);
    }

    // V AppImage ukazuje `current_exe()` dovnitř dočasně připojeného obrazu (cesta se
    // při každém spuštění mění) – spouštět se má samotný soubor .AppImage.
    let exe = match std::env::var_os("APPIMAGE").filter(|p| !p.is_empty()) {
        Some(appimage) => std::path::PathBuf::from(appimage),
        None => match std::env::current_exe() {
            // V balících je program telson.bin a vedle něj spouštěč „telson“
            // (přidá přibalené knihovny, když systému chybí) – spouštět ten.
            Ok(exe) => match exe.parent().map(|d| d.join("telson")) {
                Some(script) if exe.file_name().is_some_and(|n| n == "telson.bin") && script.is_file() => script,
                _ => exe,
            },
            Err(_) => return,
        },
    };
    let desktop = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Telson\n\
         GenericName=Web Browser\n\
         GenericName[cs]=Webový prohlížeč\n\
         Comment=Web browser with the Servo and Blink engines and native profiles\n\
         Comment[cs]=Webový prohlížeč s jádry Servo a Blink a nativními profily\n\
         Exec=\"{exe}\" %u\n\
         Icon=telson\n\
         Terminal=false\n\
         Categories=Network;WebBrowser;\n\
         MimeType=text/html;x-scheme-handler/http;x-scheme-handler/https;\n\
         StartupWMClass={APP_ID}\n\
         StartupNotify=true\n",
        exe = exe.display()
    );
    let desktop_path = data.join("applications").join(format!("{APP_ID}.desktop"));
    let desktop_changed = write_if_changed(&desktop_path, desktop.as_bytes());

    // Ať si panel všimne nových ikon hned (když nástroje nejsou, nevadí).
    if icons_changed {
        run_quietly("gtk-update-icon-cache", vec!["-f".into(), "-t".into(), data.join("icons/hicolor").into()]);
    }
    if desktop_changed {
        run_quietly("update-desktop-database", vec![data.join("applications").into()]);
    }
}

#[cfg(not(target_os = "linux"))]
pub fn register() {}
