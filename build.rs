//! Build skript Telsonu.
//!
//! Na Linuxu přidá do binárky RPATH `$ORIGIN`, aby se knihovna CEF (`libcef.so`),
//! kterou build skript crate `cef-dll-sys` kopíruje vedle binárky (target/debug,
//! target/release), našla i bez nastavování `LD_LIBRARY_PATH`.
//! (Přes `rustc-link-arg-bins` to ovlivní jen finální linkování, ne kompilaci závislostí.)

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo::rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
    }
}
