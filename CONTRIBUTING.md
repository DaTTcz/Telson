# Contributing to Telson

<p><img src="assets/flags/gb.svg" height="14" alt="GB"> <b>English</b> · <img src="assets/flags/cz.svg" height="14" alt="CZ"> <a href="#cs">Čeština</a></p>

Thank you for wanting to contribute!

Telson is licensed under **PolyForm Noncommercial 1.0.0** (see [LICENSE.md](LICENSE.md)).
By submitting a contribution (pull request, patch) you agree that:

1. your contribution is provided under the same license as the project (PolyForm Noncommercial 1.0.0),
2. the project author (DaTTcz) may relicense your contribution together with the project in the future.

## Translations

The key of every translation is the **Czech text in the source code**:

```rust
ui.button(t("Zavřít"));                                   // fixed text
ui.label(tr!("Verze {version}", version = VERSION));      // text with named values
ui.weak(i18n::tn(count, ["{n} záznam", "{n} záznamy", "{n} záznamů"])); // plural forms
```

Translations are in `lang/<code>.toml`, one entry per line:

```toml
"Zavřít" = "Close"
"Verze {version}" = "Version {version}"
"{n} záznam" = ["{n} entry", "{n} entries"]
```

- Keep the named values (`{version}`, `{n}`…); their order may change.
- Plural forms: the key is the first Czech form, the value is a list of the language's forms.
- Check for missing and unused entries: `python3 tools/i18n_check.py`.
- A new language: add a variant to `Lang` in `src/i18n.rs` (code, native name, plural rule)
  and a new file `lang/<code>.toml` – it then appears in Settings › General › Language.

<a name="cs"></a>

---

# Přispívání do Telsonu

<p><img src="assets/flags/cz.svg" height="14" alt="CZ"> <b>Čeština</b> · <img src="assets/flags/gb.svg" height="14" alt="GB"> <a href="#contributing-to-telson">English</a></p>

Díky, že chceš přispět!

Telson je licencován pod **PolyForm Noncommercial 1.0.0** (viz [LICENSE.md](LICENSE.md)).
Odesláním příspěvku (pull request, patch) souhlasíš s tím, že:

1. příspěvek je poskytnut pod stejnou licencí jako projekt (PolyForm Noncommercial 1.0.0),
2. autor projektu (DaTTcz) smí příspěvek v budoucnu použít i pod jinou licencí projektu.

## Překlady

Klíčem každého překladu je **český text ve zdrojovém kódu** (`t("Zavřít")`, `tr!("Verze {version}", …)`,
`i18n::tn(…)` – viz příklady výše). Překlady jsou v `lang/<kód>.toml`, jeden řádek na text.

- Pojmenované hodnoty (`{version}`, `{n}`…) zachovej, jejich pořadí se smí změnit.
- Tvary podle počtu: klíčem je první český tvar, hodnotou seznam tvarů daného jazyka.
- Chybějící a nepoužité texty vypíše `python3 tools/i18n_check.py`.
- Nový jazyk: varianta v `Lang` v `src/i18n.rs` (kód, název, pravidlo tvarů) a nový soubor
  `lang/<kód>.toml` – pak se ukáže v Nastavení › Všeobecné › Jazyk.
