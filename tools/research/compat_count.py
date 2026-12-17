#!/usr/bin/env python3
"""Підрахунок профілів рушіїв за правилом порожнього compatible_printers.

Лише читання, лише stdlib. Запуск: python3 -I tools/research/compat_count.py

Що рахується:
- (a) instantiable-профілі з непорожнім effective compatible_printers (після inherits);
- (b) instantiable-профілі з порожнім списком і непорожнім compatible_printers_condition;
- (c) instantiable-профілі з порожнім списком і без умови.
Наше правило (PresetStore::compatible) дивиться лише на непорожній список,
який scan()+resolve_compatibility() беруть із власного JSON або найближчого
предка з непорожнім списком, і зіставляє з принтером та його предками.
Правило рушія (is_compatible_with_printer): непорожній список зіставляється з
точним іменем активного системного принтера (Bambu Studio ще й відкидає інший
вендор); порожній список з умовою — обчислення умови (тут дві межі: false/true);
порожній без умови — сумісний з усіма.
"""

from __future__ import annotations

import collections
import json
import os
import re
from pathlib import Path

ORCA_ROOT = Path.home() / ".local/share/slicenv/engines/orca/2.4.2/resources/profiles"
BAMBU_REF = Path("/home/arx/Projects/ref/BambuStudio/resources/profiles")
BAMBU_APPIMAGE = Path("/usr/bin/bambustudio")
PRINTERS = [
    "Bambu Lab A1 0.4 nozzle",
    "MyKlipper 0.4 nozzle",
    "Creality Ender-3 V3 SE 0.4 nozzle",
]
KINDS = ("machine", "process", "filament")


def load_engine(root: Path):
    """Прочитати вендорські профілі так, як їх сканує наш scan_root/scan."""
    profiles = {}
    vendors = sorted(
        d.name
        for d in root.iterdir()
        if d.is_dir() and (root / (d.name + ".json")).is_file()
    )
    for vendor in vendors:
        for kind in KINDS:
            base = root / vendor / kind
            if not base.is_dir():
                continue
            for dirpath, dirnames, filenames in os.walk(base):
                dirnames[:] = sorted(d for d in dirnames if not d.startswith("."))
                for filename in sorted(filenames):
                    if not filename.endswith(".json"):
                        continue
                    path = Path(dirpath) / filename
                    try:
                        data = json.loads(path.read_text(encoding="utf-8"))
                    except (OSError, ValueError):
                        continue
                    if not isinstance(data, dict):
                        continue
                    name = data.get("name")
                    if not isinstance(name, str) or not name:
                        continue
                    if data.get("type") == "machine_model":
                        continue
                    profiles[(vendor, kind, name)] = {"path": path, "json": data}
    return profiles, vendors


def instantiable(data) -> bool:
    inst = data.get("instantiation")
    return inst != "false" and inst is not False


def own_cp(data):
    value = data.get("compatible_printers")
    if isinstance(value, list):
        return [item for item in value if isinstance(item, str)]
    return []


def parent_vendor(profiles, vendor, kind, parent):
    if (vendor, kind, parent) in profiles:
        return vendor
    if ("OrcaFilamentLibrary", kind, parent) in profiles:
        return "OrcaFilamentLibrary"
    return None


def engine_effective(profiles, key, memo, visiting=None):
    """Ефективні compatible_printers/condition за злиттям ключів рушія."""
    if key in memo:
        return memo[key]
    if visiting is None:
        visiting = set()
    if key in visiting:
        return {"cp": [], "cond": ""}
    visiting.add(key)
    data = profiles[key]["json"]
    inherits = data.get("inherits")
    base = {"cp": [], "cond": ""}
    if isinstance(inherits, str) and inherits:
        pv = parent_vendor(profiles, key[0], key[1], inherits)
        if pv is not None:
            base = engine_effective(
                profiles, (pv, key[1], inherits), memo, visiting
            )
    visiting.discard(key)
    if "compatible_printers" in data:
        cp = own_cp(data)
    else:
        cp = list(base["cp"])
    if "compatible_printers_condition" in data:
        cond = data.get("compatible_printers_condition")
        if not isinstance(cond, str):
            cond = ""
    else:
        cond = base["cond"]
    result = {"cp": cp, "cond": cond}
    memo[key] = result
    return result


def our_resolved_cp(profiles, key):
    """Наше scan()+resolve_compatibility(): власний або найближчий непорожній предок."""
    data = profiles[key]["json"]
    cp = own_cp(data)
    if cp:
        return cp
    inherits = data.get("inherits")
    if not (isinstance(inherits, str) and inherits):
        return []
    current = key
    seen = set()
    for _ in range(32):
        if current in seen:
            break
        seen.add(current)
        cur_data = profiles[current]["json"]
        parent = cur_data.get("inherits")
        if not (isinstance(parent, str) and parent):
            break
        pv = parent_vendor(profiles, current[0], current[1], parent)
        if pv is None:
            break
        current = (pv, current[1], parent)
        parent_cp = own_cp(profiles[current]["json"])
        if parent_cp:
            return parent_cp
    return []


def machine_chain(profiles, key):
    names = []
    current = key
    seen = set()
    for _ in range(32):
        if current in seen:
            break
        seen.add(current)
        names.append(current[2])
        data = profiles[current]["json"]
        parent = data.get("inherits")
        if not (isinstance(parent, str) and parent):
            break
        pv = parent_vendor(profiles, current[0], "machine", parent)
        if pv is None:
            break
        current = (pv, "machine", parent)
    return names


_EXCLUDED = {}


def alias_of(data):
    """Alias як у PresetBundle.cpp Orca: поле `alias`, інакше ім’я до «@»."""
    alias = data.get("alias")
    if isinstance(alias, str) and alias:
        return alias
    name = data.get("name", "")
    return name.split("@", 1)[0].rstrip() if "@" in name else ""


def library_excluded(profiles, memo):
    """`update_library_profile_excluded_from` Orca (Preset.cpp): generic-філамент
    OrcaFilamentLibrary з порожнім списком ховається для принтерів, у яких є
    вендорський профіль із тим самим alias і непорожнім compatible_printers."""
    cached = _EXCLUDED.get(id(profiles))
    if cached is not None:
        return cached
    excluded = {}
    for key, entry in profiles.items():
        if key[1] != "filament":
            continue
        cp = engine_effective(profiles, key, memo)["cp"]
        if not cp:
            continue
        alias = alias_of(entry["json"])
        if alias:
            excluded.setdefault(alias, set()).update(cp)
    _EXCLUDED[id(profiles)] = excluded
    return excluded


def engine_bounds(profiles, engine, key, printer_name, printer_vendor, memo):
    vendor, _, _ = key
    if (
        engine != "Bambu"
        and vendor == "OrcaFilamentLibrary"
        and key[1] == "filament"
        and not engine_effective(profiles, key, memo)["cp"]
        and printer_name
        in library_excluded(profiles, memo).get(alias_of(profiles[key]["json"]), ())
    ):
        return 0, 0
    # Bambu Studio: is_compatible_with_printer відкидає інший вендор до перевірки списку.
    # В Orca ця перевірка закоментована (cross-vendor).
    if engine == "Bambu" and vendor != printer_vendor:
        return 0, 0
    effective = engine_effective(profiles, key, memo)
    if effective["cp"]:
        # Активний принтер системний, тому рушій зіставляє точне ім'я
        # (is_compatible_with_parent_printer лише для несистемних принтерів).
        if printer_name in effective["cp"]:
            return 1, 1
        return 0, 0
    if effective["cond"] != "":
        # Умова не обчислюється: нижня межа false, верхня true.
        return 0, 1
    # Порожній список і немає умови — сумісний з усіма.
    return 1, 1


FIELD_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
REGEX_LITERAL_RE = re.compile(r"[=!]~\s*/[^/\n]*/")
STOP_WORDS = {"and", "or", "not", "true", "false"}


def language_summary(conditions):
    unique = sorted(set(conditions))
    fields = collections.Counter()
    operators = collections.Counter()
    for expr in unique:
        cleaned = REGEX_LITERAL_RE.sub(" ", expr)
        for token in set(FIELD_RE.findall(cleaned)):
            if token not in STOP_WORDS:
                fields[token] += 1
        for op in ("=~", "!~", "==", "!=", "and", "or", "(", ")"):
            if op in expr:
                operators[op] += 1
    return unique, fields, operators


def format_counter(counter, fmt):
    if not counter:
        return "    (немає)"
    return "\n".join(
        fmt.format(value=value, text=text)
        for text, value in sorted(counter.items(), key=lambda kv: (-kv[1], kv[0]))
    )


def analyze(label: str, root: Path, engine: str):
    print()
    print(f"== {label} ==")
    print(f"Каталог: {root}")
    profiles, _ = load_engine(root)
    memo = {}
    for kind in ("filament", "process"):
        keys = sorted(
            key
            for key, entry in profiles.items()
            if key[1] == kind and instantiable(entry["json"])
        )
        a = b = c = 0
        conditions = []
        resolve_diff = 0
        for key in keys:
            effective = engine_effective(profiles, key, memo)
            if our_resolved_cp(profiles, key) != effective["cp"]:
                resolve_diff += 1
            if effective["cp"]:
                a += 1
            elif effective["cond"] != "":
                b += 1
                conditions.append(effective["cond"])
            else:
                c += 1
        print(f"[{kind}] instantiable={len(keys)}")
        print(f"  (a) непорожній compatible_printers={a}")
        print(f"  (b) порожній + умова={b}")
        print(f"  (c) порожній без умови={c}")
        print(f"  розбіжностей нашого списку й effective рушія={resolve_diff}")
        counts = collections.Counter(conditions)
        top = sorted(counts.items(), key=lambda kv: (-kv[1], kv[0]))[:10]
        if top:
            print("  топ-10 умов:")
            for rank, (text, value) in enumerate(top, 1):
                print(f"    {rank}. {value}× {text}")
        else:
            print("  топ-10 умов: (немає)")
        unique, fields, operators = language_summary(conditions)
        print(f"  унікальних виразів умов: {len(unique)}")
        print("  поля в унікальних виразах:")
        print(format_counter(fields, "    {text}: {value} вираз(ів)"))
        print("  оператори в унікальних виразах:")
        print(format_counter(operators, "    {text}: {value} вираз(ів)"))

    print("  принтери:")
    for printer in PRINTERS:
        machine_key = None
        for key in sorted(profiles):
            if key[1] == "machine" and key[2] == printer:
                machine_key = key
                break
        if machine_key is None:
            print(f"    {printer}: відсутній у профілях")
            continue
        printer_vendor = machine_key[0]
        chain = machine_chain(profiles, machine_key)
        print(f"    {printer} (вендор {printer_vendor})")
        print(f"      ланцюжок inherits: {' -> '.join(chain)}")
        for kind in ("filament", "process"):
            keys = sorted(
                key
                for key, entry in profiles.items()
                if key[1] == kind and instantiable(entry["json"])
            )
            our = low = high = 0
            for key in keys:
                cp = our_resolved_cp(profiles, key)
                if any(name in chain for name in cp):
                    our += 1
                lo, hi = engine_bounds(
                    profiles, engine, key, printer, printer_vendor, memo
                )
                low += lo
                high += hi
            print(
                f"      {kind}: наше={our}, рушій min={low} max={high}"
            )


def main():
    print("# Порожній compatible_printers: підрахунок на профілях рушіїв")
    print(f"Orca 2.4.2: {ORCA_ROOT} (є: {ORCA_ROOT.is_dir()})")
    print(f"Bambu: {BAMBU_REF} (є: {BAMBU_REF.is_dir()})")
    print(
        f"Bambu AppImage {BAMBU_APPIMAGE}: є: {BAMBU_APPIMAGE.exists()}; "
        "профілі взято з ref (AppImage без розпакування не читається)"
    )
    analyze("Orca 2.4.2", ORCA_ROOT, "Orca")
    analyze("Bambu Studio (ref)", BAMBU_REF, "Bambu")


if __name__ == "__main__":
    main()
