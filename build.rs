//! Build skript Telsonu.
//!
//! Na Linuxu přidá do binárky RPATH `$ORIGIN`, aby se knihovna CEF (`libcef.so`),
//! kterou build skript crate `cef-dll-sys` kopíruje vedle binárky (target/debug,
//! target/release), našla i bez nastavování `LD_LIBRARY_PATH`.
//! (Přes `rustc-link-arg-bins` to ovlivní jen finální linkování, ne kompilaci závislostí.)
//!
//! Na Windows vloží do `telson.exe` ikonu (`assets/icon/telson.ico` – Průzkumník,
//! zástupci, připnutí na hlavní panel) a údaje o programu (název, verze, autor –
//! Vlastnosti souboru, Správce úloh) a `libcef.dll` načítá odloženě (`/DELAYLOAD`).

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "linux" {
        println!("cargo::rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
    }
    if target_os == "windows" {
        windows_resources();
        // libcef.dll se načte až při prvním volání (ne při startu programu), aby ji
        // main.rs stihl najít v podsložce cef\ (SetDllDirectory) – viz `cef_dll_dir()`.
        println!("cargo::rustc-link-arg-bins=/DELAYLOAD:libcef.dll");
        println!("cargo::rustc-link-arg-bins=delayimp.lib");
    }
}

fn windows_resources() {
    let manifest_dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let icon = manifest_dir.join("assets").join("icon").join("telson.ico");
    println!("cargo::rerun-if-changed={}", icon.display());

    // Verze "0.1.2" → 0,1,2,0 (číselná část pro VERSIONINFO).
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let mut numbers: Vec<u16> = version
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse().ok())
        .take(4)
        .collect();
    numbers.resize(4, 0);
    let numeric = numbers.iter().map(u16::to_string).collect::<Vec<_>>().join(",");

    // V .rc se cesta píše v uvozovkách; lomítka dopředu rc.exe bere.
    let icon_path = icon.display().to_string().replace('\\', "/");
    let rc = format!(
        r#"#pragma code_page(65001)
1 ICON "{icon_path}"

1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "David Trubka (DaTT.cz)"
      VALUE "FileDescription", "Telson"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "telson"
      VALUE "LegalCopyright", "© David Trubka · PolyForm Noncommercial 1.0.0"
      VALUE "OriginalFilename", "telson.exe"
      VALUE "ProductName", "Telson"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("telson.rc");
    std::fs::write(&out, rc).expect("nelze zapsat telson.rc");
    embed_resource::compile(&out, embed_resource::NONE)
        .manifest_optional()
        .expect("nelze vložit ikonu do telson.exe");
}
