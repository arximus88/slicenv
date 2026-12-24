#!/usr/bin/env python3
"""Розв’язати конфлікт злиття crates/app/locales/en.json об’єднанням ключів.

Порядок: усі ключі ours (стадія :2:) у їхньому порядку, далі нові ключі theirs
(стадія :3:) у порядку theirs. Нічого не сортується. Ключ, який одна зі сторін
видалила (стадія :1: — спільний предок), зникає. Різні правки того самого ключа друкуються,
лишається ours (вихід 3, перевірити вручну). Після злиття — check_translations.py: видалений
рядок міг знадобитися коду іншої сторони.
Запуск з кореня репозиторію під час злиття: python3 -I <цей файл>
"""
import json
import subprocess
import sys

PATH = "crates/app/locales/en.json"


def stage(n: int) -> dict:
    text = subprocess.run(
        ["git", "show", f":{n}:{PATH}"], check=True, capture_output=True, text=True, encoding="utf-8"
    ).stdout
    return json.loads(text)


def merge(base: dict, ours: dict, theirs: dict) -> tuple[dict, list, int, int]:
    """Тристороннє об’єднання: (результат, розбіжності, додано, прибрано)."""
    merged, differ, added, removed = {}, [], 0, 0
    for key, value in ours.items():
        if key not in theirs and key in base:
            # theirs видалили рядок, якого вже немає в їхньому коді; змінений нами — лишаємо.
            if base[key] == value:
                removed += 1
                continue
            differ.append((key, value, None))
        elif key in theirs and theirs[key] != value:
            if base.get(key) == value:
                value = theirs[key]
            elif base.get(key) != theirs[key]:
                differ.append((key, value, theirs[key]))
        merged[key] = value
    for key, value in theirs.items():
        if key in ours:
            continue
        if key in base:
            # ours видалили; theirs змінили переклад — рядок їм ще потрібен.
            if base[key] == value:
                continue
            differ.append((key, None, value))
        merged[key] = value
        added += 1
    return merged, differ, added, removed


def main() -> int:
    base, ours, theirs = stage(1), stage(2), stage(3)
    merged, differ, added, removed = merge(base, ours, theirs)
    for key, a, b in differ:
        print(f"розбіжність, перевірити вручну: {key!r}: ours {a!r}, theirs {b!r}")
    with open(PATH, "w", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(merged, ensure_ascii=False, indent=2) + "\n")
    print(f"{PATH}: ours {len(ours)}, додано з theirs {added}, прибрано {removed}, разом {len(merged)}")
    return 3 if differ else 0


if __name__ == "__main__":
    sys.exit(main())
