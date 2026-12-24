#!/usr/bin/env python3
"""Check Ukrainian source keys in implementation Rust files."""
import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
CATALOG = ROOT / "crates/app/locales/en.json"
APP = ROOT / "crates/app/src"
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
    for match in re.finditer(r"#\s*\[\s*cfg\s*\((?:[^\]]*\W)?test\b[^\]]*\)\s*\]\s*mod\b", clean):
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
# `.to_owned()`, `String::from("…")`, `SharedString::from("…")`, `.child("…")`. The key
# exists, so the old check passed, yet the English UI showed Ukrainian text.
BYPASS_AFTER = re.compile(r"\s*\.\s*(into|to_string|to_owned)\s*\(\s*\)")
BYPASS_BEFORE = re.compile(r"(\.child|(?<![\w:])(String|SharedString)\s*::\s*from)\s*\(\s*$")
TRANSLATED_BEFORE = re.compile(r"(\btr|\btranslated|\btr_format!)\s*\(\s*$")
# Messages of a panic: an invariant of the code, never shown as interface text.
PANIC_BEFORE = re.compile(r"(\.expect|\bunreachable!|\bpanic!)\s*\(\s*$")
# Source keys translated where they are shown, or texts that are not UI.
BYPASS_ALLOWED = {
    # CloudState::phase stores the Ukrainian source; every view shows tr(&phase).
    "Підключення до Bambu Cloud…", "Підключено", "Хмару вимкнено (SLICENV_CLOUD_OFF)",
    "Запуск…", "Хмара недоступна",
    "Відкритий плагін: хмару вимкнено, друк — по локальній мережі",
    # packages.status — shown as tr(&status).
    "Операцію не завершено",
    "Скасовано",
    # migration Config::label — shown as scope_label() = tr(label).
    "Проєкт",
    # SliceJob label — shown as tr(&title).
    "Нарізка…",
    # ui::ghost_button / accent_button translate their label.
    "Нарізати",
    # Error detail inside an anyhow! message and a log line.
    "unsquashfs недоступний", "тему не знайдено",
}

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
        if not CYRILLIC.search(value) or value in BYPASS_ALLOWED:
            continue
        before = text[max(0, start - 80):start]
        if TRANSLATED_BEFORE.search(before):
            continue
        if BYPASS_AFTER.match(text, end) or BYPASS_BEFORE.search(before):
            found.append((text.count("\n", 0, start) + 1, value))
    return found


def main() -> int:
    catalog = json.loads(CATALOG.read_text(encoding="utf-8"))
    missing: set[tuple[Path, str]] = set()
    untranslated: set[tuple[Path, str]] = set()
    for source in SOURCES:
        text = source.read_text(encoding="utf-8")
        values = literals(text)
        if source.is_relative_to(APP):
            for line, key in bypasses(text, values):
                untranslated.add((source.relative_to(ROOT), f"{line}: {key}"))
        for start, _, key in values:
            # These are logger payloads, test-fixture labels, or interpolation
            # arguments; they are not displayed as independently translated text.
            # `SKIP` is the notice of a GPU test without an adapter, `# obn.conf` a comment
            # written into that file.
            if key.startswith((
                "[cloud]", "[lan]", "[klipper]", "[slice]", "[presets]", "SKIP ", "# obn.conf",
            )) or key in {
                "сопла", "столу", "Тестовий A1 (фіктивний)",
                "Потік хмари завершився з помилкою під час закриття",
                "не стартував потік хмари",
            }:
                continue
            if PANIC_BEFORE.search(text[max(0, start - 80):start]):
                continue
            if CYRILLIC.search(key) and key not in catalog:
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
    if missing or untranslated or rude:
        return 1
    print(f"All scanned Cyrillic literals are present in {CATALOG.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
