#!/usr/bin/env python3
"""Check Ukrainian source keys in implementation Rust files, and every translation catalog.

  python3 -I crates/app/tools/check_translations.py [catalog.json …]

Without arguments: every crates/app/locales/*.json. en.json is the reference and must be complete
and free of dead keys. In the other catalogs a missing key falls back to English, so it only lowers
the printed coverage; an unknown key, an empty value and other placeholders are errors everywhere.
"""
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
CATALOG = ROOT / "crates/app/locales/en.json"
APP = ROOT / "crates/app/src"
# Interface texts kept outside of Rust code: the labels of the «Фото» presets.
MATERIALS = ROOT / "crates/viewer/assets/photo-materials.toml"
# Read by i18n::languages(), not a text of the interface.
LANGUAGE_NAME = "_language_name"
# Crates whose text never reaches the interface: perf prints benchmark tables to the console.
SKIPPED_CRATES = {"perf"}
# Every crate: errors of the headless crates are shown through tr_error()/tr_rendered(),
# LanError::key()/detail() and MoonrakerError::key().
SOURCES = [
    p for p in sorted((ROOT / "crates").glob("*/src/**/*.rs"))
    if p.relative_to(ROOT).parts[1] not in SKIPPED_CRATES and p != APP / "i18n.rs"
]
CYRILLIC = re.compile(r"[А-Яа-яІіЇїЄєҐґ]")
RAW = re.compile(r'b?r(#*)"')
CHAR = re.compile(r"'(\\.[^']*|[^\\'])'")
ESCAPE = re.compile(r'\\(\n\s*|u\{([0-9A-Fa-f_]+)\}|x([0-9A-Fa-f]{2})|.)', re.S)
SIMPLE_ESCAPES = {"n": "\n", "r": "\r", "t": "\t", "0": "\0"}


def unescape(value: str) -> str:
    """Runtime value of a plain (not raw) Rust string literal: the catalog key is the text the
    program builds, so `\\n`, `\\"` and a line continuation must not stay as written."""
    def replace(match: re.Match) -> str:
        whole, code_point, byte = match.groups()
        if whole[0] == "\n": return ""
        if code_point: return chr(int(code_point.replace("_", ""), 16))
        if byte: return chr(int(byte, 16))
        return SIMPLE_ESCAPES.get(whole, whole)
    return ESCAPE.sub(replace, value)


def literals(text: str) -> list[tuple[int, int, str]]:
    """String literals of Rust source as (start, end, value), outside comments and
    `#[cfg(test)] mod` blocks. A real lexer: `"//"` inside a string, `'"'` char literals
    and raw strings `r#"…"#` must not desynchronise the quotes for the rest of the file."""
    out: list[tuple[int, int, str]] = []
    code = list(text)
    n, i = len(text), 0

    def blank(a: int, b: int) -> None:
        for k in range(a, b):
            if code[k] != "\n":
                code[k] = " "

    while i < n:
        if text.startswith("//", i):
            j = text.find("\n", i)
            j = n if j < 0 else j
            blank(i, j); i = j
        elif text.startswith("/*", i):
            j, depth = i + 2, 1
            while j < n and depth:
                if text.startswith("/*", j): depth += 1; j += 2
                elif text.startswith("*/", j): depth -= 1; j += 2
                else: j += 1
            blank(i, j); i = j
        elif (raw := RAW.match(text, i)) and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            close = '"' + raw.group(1)
            j = text.find(close, raw.end())
            j = n if j < 0 else j
            out.append((i, j + len(close), text[raw.end():j]))
            blank(i, j + len(close)); i = j + len(close)
        elif text[i] == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            out.append((i, j + 1, unescape(text[i + 1:j])))
            blank(i, j + 1); i = j + 1
        elif char := CHAR.match(text, i):
            blank(i, char.end()); i = char.end()
        else:
            i += 1
    clean = "".join(code)
    tests = []
    # Only a module that exists in tests alone: `cfg(not(test))` and `cfg(any(test, …))` ship.
    for match in re.finditer(r"#\s*\[\s*cfg\s*\(\s*(?:test|all\s*\(\s*test\s*,[^\]]*\))\s*\)\s*\]\s*mod\b", clean):
        opening = clean.find("{", match.end())
        if opening < 0: continue
        depth, j = 1, opening + 1
        while j < len(clean) and depth:
            if clean[j] == "{": depth += 1
            elif clean[j] == "}": depth -= 1
            j += 1
        tests.append((match.start(), j))
    return [lit for lit in out if not any(a <= lit[0] < b for a, b in tests)]


# Ukrainian literal that becomes a UI string without tr(): `"…".into()`, `.to_string()`,
# `.to_owned()`, `String::from("…")`, `SharedString::from("…")`, `.child("…")`, `format!("…")`.
# The key exists, so the old check passed, yet the English UI showed Ukrainian text.
BYPASS_AFTER = re.compile(r"\s*\.\s*(into|to_string|to_owned)\s*\(\s*\)")
BYPASS_BEFORE = re.compile(r"(\.child|(?<![\w:])(String|SharedString)\s*::\s*from|(?<!\w)format!)\s*\(\s*$")
TRANSLATED_BEFORE = re.compile(r"(\btr|\btranslated|\btr_format!)\s*\(\s*$")
# Messages of a panic: an invariant of the code, never shown as interface text.
PANIC_BEFORE = re.compile(r"(\.expect|\bunreachable!|\bpanic!)\s*\(\s*$")
# Source keys translated where they are shown, or texts that are not UI.
BYPASS_ALLOWED = {
    # packages.status — shown as tr(&status).
    "Скасовано",
    # migration Config::label — shown as scope_label() = tr(label).
    "Проєкт",
    # Error detail inside an anyhow! message and a log line.
    "unsquashfs недоступний", "тему не знайдено",
    # Contexts of anyhow errors — shown through tr_error().
    "невідома родина рушія «{family}»", "пошкоджений список рушіїв: {}", "не завантажено {}", "{} не JSON",
    # Answer of an MCP tool, not the interface.
    "у Slicenv уже йде нарізка пластини {other}: дочекайтеся її та повторіть slice_plate",
    # The theme in log lines.
    "системна, {label}", ", акцент {}", "«{}», фон {}, акцент {}",
}
# Log lines, test notices (`SKIP`) and a comment written into obn.conf.
NOT_SHOWN = ("[cloud]", "[lan]", "[klipper]", "[slice]", "[presets]", "SKIP ", "# obn.conf")

# The interface says «ви», never «ти»: singular imperatives, «ти» and its forms, and verbs in the second
# person singular. Whole words only; «зміни», «заміни» and «постав» are also nouns, so INFORMAL_PHRASES
# catches them only before an object.
INFORMAL = frozenset("""
ти тебе тобі тобою твій твоя твоє твої твого твоєї твоїх твоєму твоїй твоїм твою твоїми
бери введи ввімкни вважай вибери видали використай використовуй вимкни виправ виклич візьми вийди
вкажи вставь встав встанови глянь дай дивись дозволь додай дочекайся задай завантаж заверши
закрий запам’ятай запитай запусти застосуй зачекай збережи збільш звузь звір звільни згорни
зменш зніми знайди зорієнтуй зроби зупини імпортуй клацай клацни копіюй нажми нанеси наріж нарізай
натискай натисни обери об’єднай онови очисти очікуй передай передавай перевір
повтори перезавантаж перезапусти перезбережи перейди перейменуй перемкни перенеси перетягни переконайся
пересунь підключи підключись під’єднай подивись подивися поверни поклади покрути попроси порівняй
почекай починай почни пошукай приєднай прибери пропусти прочитай рознеси розкрий розсунь розстав
скасуй скинь скопіюй скористайся спробуй спрости створи тисни торкнись тягни увійди увімкни
відкрий відміни відпусти відсунь відчини встигни звернись зверни знизь підніми підтверди
обирай вибирай експортуй надішли надрукуй друкуй розклади вирішуй виріши дізнайся тримай
можеш хочеш бачиш маєш будеш ріжеш друкуєш натиснеш вибереш відкриєш скинеш зможеш закриєш
""".split())
WORD = re.compile(r"[А-Яа-яІіЇїЄєҐґ’ʼ']+")
INFORMAL_PHRASES = re.compile(
    r"\b(?:зміни|заміни|постав) (?:тип|значення|їх|його|її|вказаний|указаний|філамент|профіль|принтер|стінки|порт|назву|інший|інше|загартоване|сопло)\b",
    re.I,
)


def informal(text: str) -> list[str]:
    """Words of the text that address the reader as «ти»."""
    found = [w for w in WORD.findall(text) if w.lower().replace("ʼ", "’").replace("'", "’") in INFORMAL]
    return found + [m.group(0) for m in INFORMAL_PHRASES.finditer(text)]


def ukrainian_texts() -> list[tuple[str, str]]:
    """Everything a person or the chat reads outside of Rust code, as (place, text): the catalog
    keys and Slicenv's own setting texts. Engine catalogs are not ours."""
    out = [("crates/app/locales/en.json", key) for key in json.loads(CATALOG.read_text(encoding="utf-8"))]
    for name in ("uk-slicenv.json", "plain.json"):
        path = ROOT / "crates/settings/schema" / name

        def walk(value: object) -> None:
            if isinstance(value, dict):
                for item in value.values(): walk(item)
            elif isinstance(value, list):
                for item in value: walk(item)
            elif isinstance(value, str) and CYRILLIC.search(value):
                out.append((str(path.relative_to(ROOT)), value))
        walk(json.loads(path.read_text(encoding="utf-8")))
    return out


def bypasses(text: str, values: list[tuple[int, int, str]]) -> list[tuple[int, str]]:
    found = []
    for start, end, value in values:
        if not CYRILLIC.search(value) or value in BYPASS_ALLOWED or value.startswith(NOT_SHOWN):
            continue
        before = text[max(0, start - 80):start]
        if TRANSLATED_BEFORE.search(before):
            continue
        if BYPASS_AFTER.match(text, end) or BYPASS_BEFORE.search(before):
            found.append((text.count("\n", 0, start) + 1, value))
    return found


def fields(template: str) -> set[str] | None:
    """Names of the `{…}` placeholders as `tokens()` of i18n.rs reads them: an empty name is numbered
    in order of appearance, the format after «:» does not matter (Rust has already formatted the
    value), `{{` and `}}` are text. `None` — unbalanced braces, i18n.rs drops such a translation."""
    found: set[str] = set()
    index = i = 0
    while i < len(template):
        if template.startswith(("{{", "}}"), i):
            i += 2
        elif template[i] == "}":
            return None
        elif template[i] == "{":
            end = i + 1
            while end < len(template) and template[end] not in "{}": end += 1
            if end == len(template) or template[end] == "{": return None
            name = template[i + 1:end].split(":")[0]
            if not name:
                name = str(index)
                index += 1
            found.add(name)
            i = end + 1
        else:
            i += 1
    return found


def catalog_errors(catalog: dict, known: set[str], unknown: str) -> list[str]:
    """What is wrong with a catalog of any language; `unknown` says what a key outside of `known` is."""
    out = []
    for key, value in catalog.items():
        if key not in known and key != LANGUAGE_NAME:
            out.append(f"{unknown}: {key}")
        if not isinstance(value, str) or not value.strip():
            out.append(f"empty translation: {key}")
        # A source with unbalanced braces is not a template: i18n.rs shows the value as it is.
        elif key != LANGUAGE_NAME and (source := fields(key)) is not None and (target := fields(value)) != source:
            shown = "unbalanced braces" if target is None else ", ".join(sorted(target)) or "none"
            out.append(f"placeholders differ ({', '.join(sorted(source)) or 'none'} → {shown}): {key}")
    return out


def used_texts(literal_values: set[str]) -> set[str]:
    """Every text that can be a key: literals of the shipped code and the labels of the materials."""
    labels = re.findall(r'^label\s*=\s*"([^"]*)"', MATERIALS.read_text(encoding="utf-8"), re.M)
    return literal_values | set(labels)


def main(paths: list[str]) -> int:
    english = json.loads(CATALOG.read_text(encoding="utf-8"))
    missing: set[tuple[Path, str]] = set()
    untranslated: set[tuple[Path, str]] = set()
    # i18n.rs is not in SOURCES (its tests and examples are not interface texts), but uses keys itself.
    seen = {value for _, _, value in literals((APP / "i18n.rs").read_text(encoding="utf-8"))}
    for source in SOURCES:
        text = source.read_text(encoding="utf-8")
        values = literals(text)
        seen.update(value for _, _, value in values)
        if source.is_relative_to(APP):
            for line, key in bypasses(text, values):
                untranslated.add((source.relative_to(ROOT), f"{line}: {key}"))
        for start, _, key in values:
            # Logger payloads and interpolation arguments are not displayed as
            # independently translated text.
            if key.startswith(NOT_SHOWN) or key in {
                "сопла", "столу",
                "Потік хмари завершився з помилкою під час закриття",
                "не стартував потік хмари",
            }:
                continue
            if PANIC_BEFORE.search(text[max(0, start - 80):start]):
                continue
            if CYRILLIC.search(key) and key not in english:
                line = text.count("\n", 0, start) + 1
                missing.add((source.relative_to(ROOT), f"{line}: {key}"))
    rude = [
        (place, words, text) for place, text in ukrainian_texts()
        if (words := informal(text))
    ]
    for place, words, text in rude:
        print(f"{place}: «{', '.join(words)}» — {text}")
    if rude:
        print(f"{len(rude)} text(s) address the reader as «ти»: use «ви» (skill add-ui-string)")
    if untranslated:
        for source, entry in sorted(untranslated):
            print(f"{source}:{entry}")
        print(f"{len(untranslated)} Ukrainian literal(s) reach the UI without tr()/tr_format!")
    if missing:
        for source, entry in sorted(missing):
            print(f"{source}:{entry}")
        print(f"Missing {len(missing)} literal(s) from {CATALOG.relative_to(ROOT)}")

    catalogs = [Path(p).resolve() for p in paths] or sorted(CATALOG.parent.glob("*.json"))
    broken = 0
    for path in catalogs:
        name = path.relative_to(ROOT) if path.is_relative_to(ROOT) else path
        if path == CATALOG:
            catalog, errors = english, catalog_errors(english, used_texts(seen), "dead key, no code uses it")
        else:
            catalog = json.loads(path.read_text(encoding="utf-8"))
            errors = catalog_errors(catalog, set(english), "key is not in en.json")
        for error in errors:
            print(f"{name}: {error}")
        broken += len(errors)
        covered = sum(key in catalog for key in english)
        print(f"{name}: {covered} of {len(english)} keys, {len(errors)} error(s)")
    if missing or untranslated or rude or broken:
        return 1
    print(f"All scanned Cyrillic literals are present in {CATALOG.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
