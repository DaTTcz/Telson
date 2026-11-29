#!/usr/bin/env python3
"""Kontrola překladů Telsonu.

Najde v src/*.rs všechny texty k překladu – t("…"), tr!("…") a první tvar
z tn(n, ["…", …]) – a porovná je se soubory lang/<kód>.toml:
  * chybějící překlady (text v kódu, v souboru jazyka není),
  * nepoužité překlady (v souboru jazyka, v kódu už není).

Použití:  python3 tools/i18n_check.py            # všechny jazyky
          python3 tools/i18n_check.py --missing  # chybějící vypsat jako řádky TOML k doplnění
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
STR = r'"((?:[^"\\]|\\.)*)"'
# t("…") jen s jediným argumentem (jiné lokální funkce `t(…, …)` se přeskočí); tr!("…", jméno = …).
CALL = re.compile(r'(?<![A-Za-z0-9_])(?:t\(\s*' + STR + r'\s*,?\s*\)|tr!\(\s*' + STR + r')', re.S)
PLURAL = re.compile(r'(?<![A-Za-z0-9_])tn\([^,]+,\s*\[\s*' + STR, re.S)


def rust_unescape(s):
    s = re.sub(r'\\\n\s*', '', s)  # pokračování řádku
    out, i = [], 0
    while i < len(s):
        c = s[i]
        if c == '\\':
            n = s[i + 1]
            if n == 'u':
                j = s.index('}', i)
                out.append(chr(int(s[i + 3:j], 16)))
                i = j + 1
                continue
            out.append({'n': '\n', 't': '\t', 'r': '\r', '"': '"', '\\': '\\', '0': '\0', "'": "'"}[n])
            i += 2
            continue
        out.append(c)
        i += 1
    return ''.join(out)


def toml_unescape(s):
    return re.sub(r'\\(u[0-9a-fA-F]{4}|.)', lambda m: chr(int(m.group(1)[1:], 16)) if m.group(1)[0] == 'u'
                  else {'n': '\n', 't': '\t', '"': '"', '\\': '\\'}[m.group(1)], s)


def toml_escape(s):
    return s.replace('\\', '\\\\').replace('"', '\\"').replace('\n', '\\n').replace('\t', '\\t')


def keys_in_code():
    keys = {}
    for path in sorted((ROOT / 'src').glob('*.rs')):
        # Komentáře pryč (čísla řádků zůstanou).
        text = '\n'.join('' if l.lstrip().startswith('//') else l
                         for l in path.read_text(encoding='utf-8').split('\n'))
        for regex, kind in ((CALL, 'text'), (PLURAL, 'plural')):
            for m in regex.finditer(text):
                line = text.count('\n', 0, m.start()) + 1
                literal = next(g for g in m.groups() if g is not None)
                keys.setdefault(rust_unescape(literal), (kind, f'{path.name}:{line}'))
    return keys


def keys_in_lang(path):
    keys = {}
    for line in path.read_text(encoding='utf-8').splitlines():
        line = line.strip()
        if not line or line.startswith('#'):
            continue
        m = re.match(STR + r'\s*=\s*(\[)?', line)
        if m:
            keys[toml_unescape(m.group(1))] = 'plural' if m.group(2) else 'text'
    return keys


def main():
    code = keys_in_code()
    as_toml = '--missing' in sys.argv
    problems = 0
    for path in sorted((ROOT / 'lang').glob('*.toml')):
        lang = keys_in_lang(path)
        missing = [k for k in code if k not in lang]
        unused = [k for k in lang if k not in code]
        print(f'== {path.name}: {len(code)} textů v kódu, chybí {len(missing)}, nepoužito {len(unused)}')
        for k in missing:
            kind, where = code[k]
            if as_toml:
                value = f'["{toml_escape(k)}", ""]' if kind == 'plural' else '""'
                print(f'"{toml_escape(k)}" = {value}  # {where}')
            else:
                print(f'  chybí   {where}: {k!r}')
        for k in unused:
            print(f'  navíc   {k!r}')
        problems += len(missing)
    sys.exit(1 if problems else 0)


if __name__ == '__main__':
    main()
