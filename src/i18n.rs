//! Překlady rozhraní Telsonu.
//!
//! Klíčem překladu je **český text** přímo v kódu: `t("Zavřít")`. Překlady do
//! ostatních jazyků jsou v `lang/<kód>.toml` (zabalené do programu), řádek
//! `"Zavřít" = "Close"`. Chybějící překlad = český text (ve vývojovém sestavení
//! se jednou vypíše do konzole). Kontrola chybějících a nepoužitých překladů:
//! `python3 tools/i18n_check.py`.
//!
//! - `t("…")` – pevný text (`&'static str`).
//! - `tr!("Stahování – běží {n}", n = počet)` – text s pojmenovanými hodnotami
//!   (`String`); jiný jazyk může hodnoty přeházet.
//! - `tn(n, ["{n} tab", "{n} taby", "{n} tabů"])` – tvary podle počtu
//!   (čeština 1 / 2–4 / 5+). V souboru jazyka je klíčem první český tvar
//!   a hodnotou pole tvarů toho jazyka: `"{n} tab" = ["{n} tab", "{n} tabs"]`.
//!
//! Jazyk se zatím volí podle systému (čeština pro `cs*`, jinak angličtina);
//! zkoušet jde proměnnou `TELSON_LANG=en` / `TELSON_LANG=cs`. Volba v Nastavení
//! přijde později – `set_lang()` je pro ni připravené (platí pro celý prohlížeč).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

/// Jazyk rozhraní.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
    Cs,
    En,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::Cs, Lang::En];

    /// Kód jazyka (BCP 47) – i pro `Accept-Language` a služby z internetu.
    pub fn code(self) -> &'static str {
        match self {
            Lang::Cs => "cs",
            Lang::En => "en",
        }
    }

    /// Jazyk podle přesného kódu uloženého v nastavení (`"cs"`, `"en"`); jiný = `None`
    /// (tedy podle systému, i když uložený jazyk už není k dispozici).
    pub fn parse(code: &str) -> Option<Lang> {
        Lang::ALL.into_iter().find(|lang| lang.code() == code)
    }

    /// Název jazyka v tom jazyce (do nabídky v Nastavení).
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::Cs => "Čeština",
            Lang::En => "English",
        }
    }

    /// Jazyk podle kódu z prostředí (`cs_CZ.UTF-8`, `cs-CZ`, `en`…).
    /// Neznámý jazyk = angličtina.
    pub fn from_code(code: &str) -> Lang {
        let code = code.trim().to_ascii_lowercase();
        let main = code.split(['_', '-', '.', '@']).next().unwrap_or("");
        match main {
            "cs" => Lang::Cs,
            _ => Lang::En,
        }
    }

    /// Obsah souboru s překlady (čeština žádný nemá – je zdrojem klíčů).
    fn source(self) -> Option<&'static str> {
        match self {
            Lang::Cs => None,
            Lang::En => Some(include_str!("../lang/en.toml")),
        }
    }

    fn index(self) -> u8 {
        match self {
            Lang::Cs => 1,
            Lang::En => 2,
        }
    }

    fn from_index(index: u8) -> Option<Lang> {
        match index {
            1 => Some(Lang::Cs),
            2 => Some(Lang::En),
            _ => None,
        }
    }
}

/// 0 = ještě nezvoleno (zjistí se ze systému při prvním použití).
static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Aktuální jazyk rozhraní.
pub fn lang() -> Lang {
    if let Some(lang) = Lang::from_index(CURRENT.load(Ordering::Relaxed)) {
        return lang;
    }
    let lang = system_lang();
    CURRENT.store(lang.index(), Ordering::Relaxed);
    lang
}

/// Nastaví jazyk rozhraní (`None` = podle systému). Projeví se od dalšího snímku.
pub fn set_lang(lang: Option<Lang>) {
    let lang = lang.unwrap_or_else(system_lang);
    CURRENT.store(lang.index(), Ordering::Relaxed);
}

/// Jazyk systému: `TELSON_LANG`, jinak `LC_ALL` / `LC_MESSAGES` / `LANG`
/// (na Windows a macOS nastavení systému) přes `sys-locale`.
pub fn system_lang() -> Lang {
    if let Ok(code) = std::env::var("TELSON_LANG") {
        if !code.trim().is_empty() {
            return Lang::from_code(&code);
        }
    }
    sys_locale::get_locale()
        .map(|code| Lang::from_code(&code))
        .unwrap_or(Lang::En)
}

/// Překlad jednoho jazyka: pevné texty a tvary podle počtu.
#[derive(Default)]
struct Table {
    text: HashMap<String, &'static str>,
    plural: HashMap<String, Vec<&'static str>>,
}

fn table(lang: Lang) -> Option<&'static Table> {
    static TABLES: OnceLock<HashMap<Lang, Table>> = OnceLock::new();
    TABLES
        .get_or_init(|| {
            Lang::ALL
                .iter()
                .filter_map(|lang| Some((*lang, parse(lang.source()?, *lang))))
                .collect()
        })
        .get(&lang)
}

/// Ve vývojovém sestavení vypíše chybějící překlad (každý jen jednou).
fn report_missing(lang: Lang, key: &str) {
    if !cfg!(debug_assertions) {
        return;
    }
    static SEEN: Mutex<Option<HashSet<(Lang, String)>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.get_or_insert_with(HashSet::new).insert((lang, key.to_string())) {
        eprintln!("Telson: chybí překlad ({}): {key:?}", lang.code());
    }
}

/// Přeloží pevný text. Klíčem je český text.
pub fn t(cs: &'static str) -> &'static str {
    let lang = lang();
    let Some(table) = table(lang) else {
        return cs;
    };
    match table.text.get(cs) {
        Some(text) => text,
        None => {
            report_missing(lang, cs);
            cs
        },
    }
}

/// Doplní do textu pojmenované hodnoty `{název}` (pro makro `tr!`).
pub fn fill(text: &str, values: &[(&str, String)]) -> String {
    let mut out = text.to_string();
    for (name, value) in values {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}

/// Tvar podle počtu. `cs` jsou české tvary pro 1 / 2–4 / 5+ (a 0);
/// `{n}` v textu se nahradí počtem.
#[allow(dead_code)]
pub fn tn(n: u64, cs: [&'static str; 3]) -> String {
    let lang = lang();
    let text = match lang {
        Lang::Cs => cs[cs_plural(n)],
        _ => match table(lang).and_then(|t| t.plural.get(cs[0])) {
            Some(forms) => forms[plural_index(lang, n).min(forms.len() - 1)],
            None => {
                report_missing(lang, cs[0]);
                cs[cs_plural(n)]
            },
        },
    };
    text.replace("{n}", &n.to_string())
}

fn cs_plural(n: u64) -> usize {
    match n {
        1 => 0,
        2..=4 => 1,
        _ => 2,
    }
}

/// Který tvar z pole jazyka (pořadí tvarů v souboru jazyka).
fn plural_index(lang: Lang, n: u64) -> usize {
    match lang {
        Lang::Cs => cs_plural(n),
        Lang::En => usize::from(n != 1),
    }
}

/// Přeloží text s pojmenovanými hodnotami:
/// `tr!("Stahování – běží {n}", n = active)`.
#[macro_export]
macro_rules! tr {
    ($key:literal $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::i18n::fill(
            $crate::i18n::t($key),
            &[$((stringify!($name), ($value).to_string())),*],
        )
    };
}

// ---- Čtení souboru jazyka --------------------------------------------------------------
//
// Jednoduchá podmnožina TOML: komentáře `#`, prázdné řádky a řádky
// `"klíč" = "hodnota"` nebo `"klíč" = ["tvar", "tvar"]` (na jednom řádku).
// Řetězce v uvozovkách s escapy \" \\ \n \t \uXXXX.

fn parse(source: &'static str, lang: Lang) -> Table {
    let mut table = Table::default();
    for (number, line) in source.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match parse_line(line) {
            Some((key, Value::Text(text))) => {
                table.text.insert(key, leak(text));
            },
            Some((key, Value::Forms(forms))) if !forms.is_empty() => {
                table.plural.insert(key, forms.into_iter().map(leak).collect());
            },
            _ => eprintln!(
                "Telson: lang/{}.toml, řádek {}: nerozumím mu",
                lang.code(),
                number + 1
            ),
        }
    }
    table
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

enum Value {
    Text(String),
    Forms(Vec<String>),
}

fn parse_line(line: &str) -> Option<(String, Value)> {
    let (key, rest) = parse_string(line)?;
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    if let Some(mut rest) = rest.strip_prefix('[') {
        let mut forms = Vec::new();
        loop {
            rest = rest.trim_start();
            if let Some(after) = rest.strip_prefix(']') {
                return only_comment(after).then_some((key, Value::Forms(forms)));
            }
            let (form, after) = parse_string(rest)?;
            forms.push(form);
            rest = after.trim_start();
            rest = rest.strip_prefix(',').unwrap_or(rest);
        }
    }
    let (text, after) = parse_string(rest)?;
    only_comment(after).then_some((key, Value::Text(text)))
}

fn only_comment(rest: &str) -> bool {
    let rest = rest.trim();
    rest.is_empty() || rest.starts_with('#')
}

/// Řetězec v uvozovkách na začátku `input`; vrací ho a zbytek řádku.
fn parse_string(input: &str) -> Option<(String, &str)> {
    let mut chars = input.strip_prefix('"')?.char_indices();
    let body = &input[1..];
    let mut out = String::new();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, &body[i + 1..])),
            '\\' => match chars.next()?.1 {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).map(|(_, c)| c).collect();
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                },
                _ => return None,
            },
            c => out.push(c),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lines() {
        let Some((k, Value::Text(v))) = parse_line(r#""Zavřít \"tab\"" = "Close \"tab\"" # x"#)
        else {
            panic!()
        };
        assert_eq!(k, "Zavřít \"tab\"");
        assert_eq!(v, "Close \"tab\"");
        let Some((_, Value::Forms(f))) = parse_line(r#""{n} tab" = ["{n} tab", "{n} tabs"]"#) else {
            panic!()
        };
        assert_eq!(f, ["{n} tab", "{n} tabs"]);
    }

    #[test]
    fn english_file_is_valid() {
        let source = Lang::En.source().unwrap();
        for (number, line) in source.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            assert!(parse_line(line).is_some(), "lang/en.toml řádek {}", number + 1);
        }
    }

    #[test]
    fn codes() {
        assert_eq!(Lang::from_code("cs_CZ.UTF-8"), Lang::Cs);
        assert_eq!(Lang::from_code("cs-CZ"), Lang::Cs);
        assert_eq!(Lang::from_code("en_US.UTF-8"), Lang::En);
        assert_eq!(Lang::from_code("C"), Lang::En);
        assert_eq!(Lang::from_code("sk_SK"), Lang::En);
    }
}
