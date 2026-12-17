#!/usr/bin/env python3 -I
"""Заготовка українських перекладів параметрів рушіїв (uk-todo.json).

Виписує всі видимі в інтерфейсі параметри — ключі з layout.json обох схем і ключі,
що трапляються в порівнянні пресетів (системні пресети встановлених рушіїв), —
у яких після накладання схеми й каталогів `.mo` установлених рушіїв лишається
англійський label / tooltip / sidetext / enum_labels.

Порядок українських джерел — як у застосунку (crates/settings/src/schema.rs,
`Schema::build`, і crates/settings/src/mo.rs, `fill_ukrainian`/`fill_ukrainian_from`):
1. вивірений `uk` схеми (BambuStudio_uk.po, tools/generate.py);
2. каталог `.mo` установлених рушіїв (~/.local/share/slicenv/engines та
   /usr/bin/bambustudio, ЛИШЕ ЧИТАННЯ);
3. власний файл Slicenv schema/uk-slicenv.json;
4. англійська (це й потрапляє в заготовку).

Запуск: python3 -I crates/settings/tools/uk_todo.py [вихідний-файл]
За замовчуванням пише crates/settings/tools/uk-todo.json та короткий підсумок.
"""

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]  # crates/settings
ENGINES = Path.home() / ".local/share/slicenv/engines"
SYSTEM_BAMBU = Path("/usr/bin/bambustudio")
FIELDS = ("label", "full_label", "tooltip", "sidetext", "category")
KINDS = ("bambu", "orca")


def parse_mo(data: bytes) -> dict:
    """Розбирає бінарний `.mo`, як `settings::mo::Catalog::parse`: множина → перша
    форма; `контекст\\x04текст` доступний і за самим текстом, безконтекстний запис
    має пріоритет."""
    if len(data) < 20:
        raise ValueError("закороткий файл перекладу")
    if data[:4] == b"\xde\x12\x04\x95":
        little = True
    elif data[:4] == b"\x95\x04\x12\xde":
        little = False
    else:
        raise ValueError("це не каталог gettext")

    def word(at):
        raw = data[at : at + 4]
        if len(raw) < 4:
            raise ValueError("обрізаний каталог перекладу")
        return int.from_bytes(raw, "little" if little else "big")

    def text(table, index):
        entry = table + index * 8
        length, offset = word(entry), word(entry + 4)
        raw = data[offset : offset + length]
        if len(raw) < length:
            raise ValueError("рядок поза межами каталогу")
        return raw.decode("utf-8", "replace")

    count, originals, translations = word(8), word(12), word(16)
    if count >= 1_000_000:
        raise ValueError("завеликий каталог перекладу")
    strings, contextual = {}, []
    for i in range(count):
        msgid = text(originals, i).split("\0")[0]
        msgstr = text(translations, i).split("\0")[0]
        if not msgid or not msgstr:
            continue
        if "\x04" in msgid:
            contextual.append((msgid.split("\x04", 1)[1], msgstr))
        else:
            strings[msgid] = msgstr
    for bare, msgstr in contextual:
        strings.setdefault(bare, msgstr)
    return strings


def mo_union(version_dir: Path, warnings: list) -> dict:
    """Об’єднання `.mo` однієї версії рушія: усі `i18n/uk/*.mo` усередину
    `resources`/`Resources`, як їх шукає `mo::engine_catalog`. Перша версія
    (за назвою) виграє в об’єднанні, як `Catalog::merge`."""
    union: dict = {}
    if not version_dir.is_dir():
        return union
    for path in sorted(version_dir.rglob("*.mo")):
        if not ("i18n" in path.parts and "uk" in path.parts):
            continue
        try:
            catalog = parse_mo(path.read_bytes())
        except OSError as e:
            warnings.append(f"не читається {path}: {e}")
            continue
        except ValueError as e:
            warnings.append(f"{path}: {e}")
            continue
        for key, value in catalog.items():
            union.setdefault(key, value)
    return union


def installed_mo(warnings: list) -> dict:
    """Каталоги всіх установлених рушіїв за видом: bambu ∪ /usr/bin/bambustudio, orca."""
    found = {kind: {} for kind in KINDS}
    if ENGINES.is_dir():
        for kind_dir in sorted(ENGINES.iterdir()):
            if kind_dir.name not in found or not kind_dir.is_dir():
                continue
            for version_dir in sorted(kind_dir.iterdir()):
                for key, value in mo_union(version_dir, warnings).items():
                    found[kind_dir.name].setdefault(key, value)
    if SYSTEM_BAMBU.exists():
        for key, value in mo_union(SYSTEM_BAMBU.parent, warnings).items():
            found["bambu"].setdefault(key, value)
    return found


def load_schema(kind: str) -> tuple[dict, dict]:
    base = ROOT / "schema" if kind == "bambu" else ROOT / "schema-orca"
    options = json.loads((base / "options.json").read_text())
    layout = json.loads((base / "layout.json").read_text())
    return options, layout


def own_uk() -> dict:
    return json.loads((ROOT / "schema" / "uk-slicenv.json").read_text())


def layout_keys(layout: dict) -> set:
    keys = set()
    for pages in layout.values():
        for page in pages:
            for group in page["groups"]:
                for line in group["lines"]:
                    keys.update(line["options"])
    return keys


def preset_keys(version_dir: Path, options: dict) -> set:
    """Ключі системних пресетів рушія — те, що трапляється в порівнянні пресетів.
    JSON-файли з описом пресета в resources/profiles і resources/printers, ЛИШЕ ЧИТАННЯ."""
    keys = set()
    for sub in ("profiles", "printers"):
        base = version_dir / "resources" / sub
        if not base.is_dir():
            continue
        for path in sorted(base.rglob("*.json")):
            try:
                data = json.loads(path.read_text())
            except (OSError, ValueError):
                continue
            if not isinstance(data, dict):
                continue
            looks_like_preset = any(
                marker in data
                for marker in (
                    "type",
                    "inherits",
                    "setting_id",
                    "print_settings_id",
                    "filament_settings_id",
                    "printer_settings_id",
                )
            )
            if looks_like_preset:
                keys.update(k for k in data if k in options)
    return keys


def fill_from_mo(defn: dict, uk: dict, catalog: dict) -> None:
    """Дзеркало `Schema::fill_ukrainian`: каталог заповнює лише порожні поля."""
    for field in FIELDS:
        english = defn.get(field, "")
        if not uk.get(field) and english and catalog.get(english):
            uk[field] = catalog[english]
    labels = defn.get("enum_labels", [])
    enum = uk.setdefault("enum_labels", [])
    enum += [""] * (len(labels) - len(enum))
    for i, english in enumerate(labels):
        if not enum[i] and english and catalog.get(english):
            enum[i] = catalog[english]


def fill_from_bambu(defn: dict, uk: dict, bambu: dict) -> None:
    """Дзеркало `Schema::fill_ukrainian_from`: підпис — завжди за ключем,
    підказка, одиниці та варіанти — лише при збігу англійського тексту.
    Джерело — лише вивірений `uk` схеми Bambu, без нашого файла й `.mo`."""
    src = bambu.get("uk", {})
    for field in ("label", "full_label"):
        if not uk.get(field) and src.get(field) and defn.get(field):
            uk[field] = src[field]
    for field in ("tooltip", "sidetext", "category"):
        if not uk.get(field) and src.get(field) and defn.get(field) == bambu.get(field):
            uk[field] = src[field]
    if defn.get("enum_values") == bambu.get("enum_values"):
        labels = defn.get("enum_labels", [])
        src_enum = src.get("enum_labels", [])
        src_labels = bambu.get("enum_labels", [])
        enum = uk.setdefault("enum_labels", [])
        enum += [""] * (len(labels) - len(enum))
        for i, english in enumerate(labels):
            translated = src_enum[i] if i < len(src_enum) else ""
            if (
                not enum[i]
                and translated
                and i < len(src_labels)
                and english == src_labels[i]
            ):
                enum[i] = translated


def effective_uk(defn: dict, uk: dict, own: dict) -> dict:
    """Остаточна українська: `uk` (схема + `.mo` + Bambu за ключем) → власний файл →
    порожньо (англійська). Порожнє англійське джерело не перекладається."""
    out = {}
    for field in FIELDS:
        if uk.get(field):
            out[field] = uk[field]
        elif defn.get(field) and own.get(field):
            out[field] = own[field]
        else:
            out[field] = ""
    labels = defn.get("enum_labels", [])
    enum = uk.get("enum_labels", [])
    own_enum = own.get("enum_labels", [])
    out["enum_labels"] = [
        enum[i]
        if i < len(enum) and enum[i]
        else (own_enum[i] if i < len(own_enum) and own_enum[i] and labels[i] else "")
        for i in range(len(labels))
    ]
    return out


def collect(kind, options, layout, catalog, bambu_options) -> tuple[dict, dict]:
    """Заготовка одного рушія: видимі ключі × поля, що лишилися англійськими."""
    keys = layout_keys(layout)
    if (ENGINES / kind).is_dir():
        for version_dir in sorted((ENGINES / kind).iterdir()):
            keys.update(preset_keys(version_dir, options))
    overlay = own_uk()
    todo, counts = {}, {"label": 0, "tooltip": 0, "sidetext": 0, "enum_labels": 0}
    for key in sorted(keys):
        defn = options.get(key)
        if defn is None:
            continue
        uk = dict(defn.get("uk", {}))
        uk["enum_labels"] = list(uk.get("enum_labels", []))
        fill_from_mo(defn, uk, catalog)
        if bambu_options is not None and key in bambu_options:
            fill_from_bambu(defn, uk, bambu_options[key])
        final = effective_uk(defn, uk, overlay.get(key, {}))
        entry = {}
        for field in ("label", "tooltip", "sidetext"):
            english = defn.get(field, "")
            if english and not final[field]:
                entry[field] = {"en": english, "uk": ""}
                counts[field] += 1
        enum_todo = []
        for english, translated in zip(defn.get("enum_labels", []), final["enum_labels"]):
            if english and not translated:
                enum_todo.append({"en": english, "uk": ""})
                counts["enum_labels"] += 1
        if enum_todo:
            entry["enum_labels"] = enum_todo
        if entry:
            todo[key] = entry
    return todo, counts


def main() -> int:
    out_path = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "tools" / "uk-todo.json"
    warnings: list = []
    catalogs = installed_mo(warnings)
    bambu_options, bambu_layout = load_schema("bambu")
    orca_options, orca_layout = load_schema("orca")
    bambu_todo, bambu_counts = collect("bambu", bambu_options, bambu_layout, catalogs["bambu"], None)
    orca_todo, orca_counts = collect("orca", orca_options, orca_layout, catalogs["orca"], bambu_options)
    out_path.write_text(
        json.dumps({"bambu": bambu_todo, "orca": orca_todo}, ensure_ascii=False, indent=2, sort_keys=True)
        + "\n"
    )
    print(f"Каталоги .mo: bambu {len(catalogs['bambu'])} рядків, orca {len(catalogs['orca'])} рядків")
    for warning in warnings:
        print(f"  попередження: {warning}")
    for name, todo, counts in (
        ("Bambu", bambu_todo, bambu_counts),
        ("Orca", orca_todo, orca_counts),
    ):
        print(
            f"{name}: ключів у заготовці {len(todo)}; без перекладу: "
            f"label {counts['label']}, tooltip {counts['tooltip']}, "
            f"sidetext {counts['sidetext']}, enum {counts['enum_labels']}"
        )
    print(
        "Разом без перекладу: "
        f"label {bambu_counts['label'] + orca_counts['label']}, "
        f"tooltip {bambu_counts['tooltip'] + orca_counts['tooltip']}, "
        f"sidetext {bambu_counts['sidetext'] + orca_counts['sidetext']}, "
        f"enum {bambu_counts['enum_labels'] + orca_counts['enum_labels']}"
    )
    print(f"Написано: {out_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
