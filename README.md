<p align="center">
  <img src="assets/logo/telson-logo-256.png" width="200" alt="Telson">
</p>

<p align="center">
  <a href="https://www.paypal.com/paypalme/DaTTcz">
    <img src="https://img.shields.io/badge/%E2%9D%A4%EF%B8%8F_Podpo%C5%99_projekt-PayPal-ffc439?style=for-the-badge&logo=paypal&logoColor=ffc439&labelColor=003087" alt="Podpořit přes PayPal">
  </a>
  &nbsp;&nbsp;
  <a href="https://ko-fi.com/dattcz">
    <img src="https://img.shields.io/badge/%E2%98%95_Ko--fi-dattcz-ff5e5b?style=for-the-badge&logo=ko-fi&logoColor=white" alt="Podpořit na Ko-fi">
  </a>
</p>

<p align="center"><img src="assets/flags/gb.svg" height="14" alt="GB"> <b>English</b> · <img src="assets/flags/cz.svg" height="14" alt="CZ"> <a href="#cs">Čeština</a></p>

<a name="en"></a>

<p align="center">A web browser with two engines – <a href="https://servo.org/">Servo</a> first, Blink (CEF) as a fallback for pages Servo can't handle yet. Written in Rust with an <a href="https://github.com/emilk/egui">egui</a> interface.</p>

## Features

- **Two engines per tab** – every tab runs in Servo; switch a single tab to Blink with one click when a page needs it
- **Native profiles** – separate logins, cookies and data; profile groups and views (work with several profiles at once), temporary profiles
- **Tabs** – pinning, tab stacks (two rows, like Vivaldi), sleeping inactive tabs, previews, sound indicator and muting, memory usage in the tooltip
- **Start page** – shortcuts and cards: date and calendar, quick notes, weather (MET.no), currency rates (CNB / ECB), bookmarks, history, downloads
- **Backgrounds** – color, gradient, your own image, a gallery from a folder or an image of the day (Bing, Wikimedia, NASA, ESO…) with an archive
- **Sidebar** – bookmarks with folders, history, downloads and Markdown notes, per profile
- **Downloads** – panel, notifications (bubble, corner or system), retry with resume
- **Appearance** – light / dark / system themes, custom themes, profile color as accent, customizable toolbar and sidebar
- **Languages** – English and Czech, chosen by the system or in Settings
- Only services that need no API keys or registration

## Status

Early development. Builds and runs from source on Linux; no packages yet.

## Building (Linux / Kubuntu)

### 1. System packages

Servo needs a C/C++ compiler, clang and development libraries for graphics and fonts:

```bash
sudo apt install build-essential ca-certificates clang cmake curl g++ git gperf \
  libdbus-1-dev libfreetype6-dev libgl1-mesa-dri libgles2-mesa-dev libglib2.0-dev \
  libharfbuzz-dev liblzma-dev libudev-dev libunwind-dev libvulkan1 libx11-dev \
  libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxmu-dev libxmu6 \
  libegl1-mesa-dev llvm-dev m4 xorg-dev libxkbcommon0 libxkbcommon-x11-0 \
  python3 pkg-config ninja-build
```

(`cmake` and `ninja-build` are also needed by CEF – the build script compiles `libcef_dll_wrapper` with them.)

Video and audio in Servo (the `media-gstreamer` feature) need GStreamer:

```bash
sudo apt install libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  libgstreamer-plugins-bad1.0-dev libgstreamer-plugins-extra1.0-dev \
  libgstrtspserver-1.0-dev libges-1.0-dev \
  gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad \
  gstreamer1.0-plugins-ugly gstreamer1.0-libav gstreamer1.0-tools
```

(On Ubuntu 26.04 / Kubuntu 26.04 the package `libgstreamer-plugins-good1.0-dev` is called
`libgstreamer-plugins-extra1.0-dev`; on older releases use the original name.)

(The list is based on `python/servo/platform/linux_packages/apt` in the Servo repository.)

### 2. Rust

Stable Rust 1.88 or newer (`rustup update stable`).

### 3. Build and run

```bash
cargo run
```

The first build takes long (Servo and the SpiderMonkey JS engine, tens of minutes) and needs
internet access – dependencies, prebuilt SpiderMonkey and CEF binaries (hundreds of MB) are
downloaded. The build copies the CEF files (`libcef.so`, `*.pak`, `locales/`…) next to the binary
in `target/debug` (`target/release`), and the binary finds them there thanks to RPATH.

For a faster browser:

```bash
cargo run --release
```

#### Optional: shared CEF binaries

To avoid downloading CEF again on every clean build, unpack it once into a shared folder:

```bash
cargo install export-cef-dir --version "=156.7.0"
export-cef-dir --force $HOME/.local/share/cef
export CEF_PATH="$HOME/.local/share/cef"   # e.g. in ~/.bashrc
```

## Translations

The interface language follows the system (Czech for `cs`, English otherwise) and can be changed
in Settings › General. Texts live in `lang/<code>.toml`; `python3 tools/i18n_check.py` lists
missing and unused ones. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

The source code is available under the [PolyForm Noncommercial 1.0.0](LICENSE.md) license:
free to use, modify and share for **noncommercial** purposes.

Bundled components have their own licenses (Servo – MPL-2.0, CEF/Chromium – BSD and others).
The file `src/keyutils.rs` is taken from servoshell (the Servo project) and remains under MPL-2.0.

<p align="center"><img src="assets/divider.svg" width="240" alt=""></p>

<a name="cs"></a>

<p align="center"><img src="assets/flags/cz.svg" height="14" alt="CZ"> <b>Čeština</b> · <img src="assets/flags/gb.svg" height="14" alt="GB"> <a href="#en">English</a></p>

<p align="center">Webový prohlížeč se dvěma jádry – hlavní je <a href="https://servo.org/">Servo</a>, Blink (CEF) slouží jako záloha pro stránky, které Servo zatím nezvládá. Napsaný v Rustu, rozhraní v <a href="https://github.com/emilk/egui">egui</a>.</p>

## Funkce

- **Dvě jádra v každém tabu** – každý tab běží v Servu; když stránka potřebuje, přepneš jen ten jeden tab jedním klikem do Blinku
- **Nativní profily** – oddělená přihlášení, cookies a data; skupiny profilů a pohledy (práce s několika profily najednou), dočasné profily
- **Taby** – připínání, stohy tabů (dvě řady jako ve Vivaldi), uspávání neaktivních tabů, náhledy, ukazatel a ztlumení zvuku, spotřeba paměti v popisku
- **Startovací stránka** – zkratky a karty: datum a kalendář, rychlé poznámky, počasí (MET.no), kurzy měn (ČNB / ECB), záložky, historie, stahování
- **Pozadí** – barva, přechod, vlastní obrázek, galerie ze složky nebo obrázek dne (Bing, Wikimedia, NASA, ESO…) s archivem
- **Boční lišta** – záložky se složkami, historie, stahování a poznámky v Markdownu, vše po profilech
- **Stahování** – panel, oznámení (bublina, roh nebo systémové), opakování s navázáním
- **Vzhled** – světlé / tmavé / systémové motivy, vlastní motivy, barva profilu jako zvýraznění, nastavitelná nástrojová i boční lišta
- **Jazyky** – čeština a angličtina, podle systému nebo v Nastavení
- Jen služby, které nepotřebují klíče ani registraci

## Stav

Raná fáze vývoje. Na Linuxu se sestaví a spustí ze zdrojových kódů, balíčky zatím nejsou.

## Sestavení (Linux / Kubuntu)

### 1. Systémové balíčky

Servo potřebuje kompilátor C/C++, clang a vývojové knihovny pro grafiku a fonty:

```bash
sudo apt install build-essential ca-certificates clang cmake curl g++ git gperf \
  libdbus-1-dev libfreetype6-dev libgl1-mesa-dri libgles2-mesa-dev libglib2.0-dev \
  libharfbuzz-dev liblzma-dev libudev-dev libunwind-dev libvulkan1 libx11-dev \
  libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxmu-dev libxmu6 \
  libegl1-mesa-dev llvm-dev m4 xorg-dev libxkbcommon0 libxkbcommon-x11-0 \
  python3 pkg-config ninja-build
```

(`cmake` a `ninja-build` potřebuje i CEF – build skript z nich kompiluje `libcef_dll_wrapper`.)

Video a zvuk v Servu (funkce `media-gstreamer`) potřebují GStreamer:

```bash
sudo apt install libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  libgstreamer-plugins-bad1.0-dev libgstreamer-plugins-extra1.0-dev \
  libgstrtspserver-1.0-dev libges-1.0-dev \
  gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad \
  gstreamer1.0-plugins-ugly gstreamer1.0-libav gstreamer1.0-tools
```

(Na Ubuntu 26.04 / Kubuntu 26.04 se balík `libgstreamer-plugins-good1.0-dev` jmenuje
`libgstreamer-plugins-extra1.0-dev`; na starších verzích použij původní název.)

(Seznam vychází z `python/servo/platform/linux_packages/apt` v repozitáři Serva.)

### 2. Rust

Stabilní Rust 1.88 nebo novější (`rustup update stable`).

### 3. Build a spuštění

```bash
cargo run
```

První build je dlouhý (Servo a JS engine SpiderMonkey, desítky minut) a potřebuje přístup
k internetu – stahují se závislosti, předkompilovaný SpiderMonkey a binárky CEF (stovky MB).
Soubory CEF (`libcef.so`, `*.pak`, `locales/`…) build zkopíruje vedle binárky do `target/debug`
(`target/release`) a binárka je tam díky RPATH najde sama.

Pro rychlejší běh:

```bash
cargo run --release
```

#### Volitelně: sdílené binárky CEF

Aby se CEF nestahoval znovu při každém čistém buildu, dá se rozbalit jednou do sdílené složky:

```bash
cargo install export-cef-dir --version "=156.7.0"
export-cef-dir --force $HOME/.local/share/cef
export CEF_PATH="$HOME/.local/share/cef"   # např. do ~/.bashrc
```

## Překlady

Jazyk rozhraní se řídí systémem (čeština pro `cs`, jinak angličtina) a změníš ho v Nastavení ›
Všeobecné. Texty jsou v `lang/<kód>.toml`; `python3 tools/i18n_check.py` vypíše chybějící
a nepoužité. Viz [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

Zdrojový kód je veřejný pod licencí [PolyForm Noncommercial 1.0.0](LICENSE.md):
volně k použití, úpravám a sdílení pro **nekomerční** účely.

Použité komponenty mají vlastní licence (Servo – MPL-2.0, CEF/Chromium – BSD a další).
Soubor `src/keyutils.rs` je převzatý ze servoshell (projekt Servo) a zůstává pod licencí MPL-2.0.
