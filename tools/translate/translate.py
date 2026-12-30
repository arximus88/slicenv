#!/usr/bin/env python3
"""Переклад Slicenv партіями: експорт того, чого в мові ще немає, і імпорт назад із перевіркою.

    python3 -I tools/translate/translate.py status
    python3 -I tools/translate/translate.py export de --out <тека> [--what settings] [--size 150]
    python3 -I tools/translate/translate.py import de <файл.json>… [--what settings]
    python3 -I tools/translate/translate.py check [de…]
    python3 -I tools/translate/translate.py pseudo <тека>/xx.json    — несправжня мова для перевірки розмітки

--what app (типово) — crates/app/locales/<мова>.json: ключ — український текст, порядок як у en.json.
--what settings — crates/settings/schema/locales/<мова>.json: підписи й підказки параметрів, яких немає у
перекладах рушіїв, і пояснення «на що впливає».

Партія — {"language", "what", "glossary", "strings": [{"key", "en", "files", "text": ""}]}. Перекладач
заповнює "text"; порожні рядки імпорт пропускає. У "glossary" — лише терміни, які є в цій партії. Імпорт
або бере файл цілком, або не міняє нічого й друкує, що не так.
"""
import argparse, gzip, json, re, sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LOCALES = ROOT / 'crates/app/locales'
SETTINGS = ROOT / 'crates/settings/schema'
LANGUAGES = {'de': 'Deutsch', 'es': 'Español', 'fr': 'Français', 'pt-BR': 'Português (Brasil)', 'zh-CN': '简体中文'}
NAME = '_language_name'
# Коментарі й символьні літерали — щоб лапки в них не збивали пошук рядків.
LEXEMES = re.compile(r'''//[^\n]*|/\*.*?\*/|'(?:\\.[^']*|[^'\\])'|b?r(#*)"(.*?)"\1|"((?:[^"\\]|\\.)*)"''', re.S)


def load(path):
    return json.loads(path.read_text(encoding='utf-8'))


def save(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


def unescape(text):
    text = re.sub(r'\\\n\s*', '', text)
    text = re.sub(r'\\u\{([0-9a-fA-F_]+)\}', lambda m: chr(int(m[1].replace('_', ''), 16)), text)
    return re.sub(r'\\(.)', lambda m: {'n': '\n', 't': '\t', 'r': '\r', '0': '\0'}.get(m[1], m[1]), text)


def places():
    """Текст → файли, у яких він стоїть літералом."""
    found = {}
    for path in sorted(ROOT.glob('crates/*/src/**/*.rs')):
        name = path.relative_to(ROOT).as_posix()
        for m in LEXEMES.finditer(path.read_text(encoding='utf-8')):
            text = m[2] if m[2] is not None else m[3] and unescape(m[3])
            if text and name not in found.setdefault(text, []):
                found[text].append(name)
    return found


def app_strings(_language):
    where = places()
    return [(key, en, where.get(key, [])) for key, en in load(LOCALES / 'en.json').items()]


def settings_strings(language):
    """Поля обох схем, яких немає у вшитих перекладах рушіїв; однаковий англійський текст — раз."""
    engine = json.loads(gzip.decompress((SETTINGS / f'engine-i18n/{language}.json.gz').read_bytes()))
    out, seen = [], set()

    def add(key, english):
        # Числа, одиниці й назви з самих великих літер перекладу не мають.
        if english.strip() and re.search(r'[a-z]{2}', english) and english not in engine and key not in seen:
            seen.add(key)
            out.append((key, english, ['crates/settings/schema']))

    for schema in (SETTINGS, SETTINGS.with_name('schema-orca')):
        for option, d in load(schema / 'options.json').items():
            for field in ('label', 'full_label', 'tooltip', 'sidetext', 'category'):
                add(f'options/{option}/{field}', d[field])
            # Варіанти — за англійським текстом: у Bambu Studio й OrcaSlicer вони в різному порядку. Назви серверів
            # друку (host_type) не перекладаються.
            for english in d['enum_labels'] if option != 'host_type' else ():
                add(f'titles/{english}', english)
        for page in (p for pages in load(schema / 'layout.json').values() for p in pages):
            for title in (page['title'], *(g['title'] for g in page['groups'])):
                add(f'titles/{title}', title)
    for option, d in load(SETTINGS / 'plain.json').items():
        if d.get('effect_en'):
            out.append((f'plain/{option}/effect', d['effect_en'], ['crates/settings/schema/plain.json']))
    return out


def read(language, what):
    """Переклад мови як плаский словник ключ → текст."""
    path = LOCALES / f'{language}.json' if what == 'app' else SETTINGS / f'locales/{language}.json'
    data = load(path)
    if what == 'app':
        return data
    flat = {f'titles/{k}': v for k, v in data['titles'].items()}
    for kind in ('options', 'plain'):
        for option, fields in data[kind].items():
            for field, value in fields.items():
                if isinstance(value, list):
                    flat.update({f'{kind}/{option}/{field}/{i}': v for i, v in enumerate(value) if v})
                else:
                    flat[f'{kind}/{option}/{field}'] = value
    return flat


def write(language, what, flat, order):
    flat = {k: flat[k] for k in [NAME, *order] if k in flat}
    if what == 'app':
        return save(LOCALES / f'{language}.json', flat)
    data = {'options': {}, 'plain': {}, 'titles': {}}
    for key, text in flat.items():
        kind, rest = key.split('/', 1)
        if kind == 'titles':
            data['titles'][rest] = text
            continue
        option, field, *index = rest.split('/')
        fields = data[kind].setdefault(option, {})
        if index:
            labels = fields.setdefault(field, [])
            labels.extend([''] * (int(index[0]) + 1 - len(labels)))
            labels[int(index[0])] = text
        else:
            fields[field] = text
    save(SETTINGS / f'locales/{language}.json', data)


def placeholders(text):
    """Підстановки `{…}` з номерами безіменних; None — дужки без пари."""
    text, found, index = text.replace('{{', '').replace('}}', ''), [], 0
    for field in re.findall(r'\{([^{}]*)\}', text):
        name, _, spec = field.partition(':')
        if not name:
            name, index = str(index), index + 1
        found.append((name, spec))
    return None if re.search(r'[{}]', re.sub(r'\{[^{}]*\}', '', text)) else Counter(found)


def problems(source, english, text, what):
    """Чому переклад не годиться. Англійською Slicenv має ті самі підстановки, що й ключ."""
    if not text.strip():
        return ['порожній переклад']
    out = []
    # Текст рушія дужки `{…}` показує як є — вони мусять лишитися дослівно.
    if what == 'app' and '{' in source or what == 'settings' and '{' in english:
        original = source if what == 'app' else english
        want, got = placeholders(original), placeholders(text)
        if want is not None and set(want) != set(got or ()):
            shown = lambda c: 'дужки без пари' if c is None else ' '.join(f'{{{n}{":" + s if s else ""}}}' for n, s in c) or 'немає'
            out.append(f'підстановки: має бути {shown(want)}, є {shown(got)}')
        if what == 'app' and re.search(r'\{[^{}]*\}\{[^{}]*\}', text.replace('{{', '').replace('}}', '')) and not re.search(r'\{[^{}]*\}\{[^{}]*\}', source):
            out.append('дві підстановки поспіль без тексту між ними')
    if re.search(r'[А-Яа-яІіЇїЄєҐґ]', text) and not re.search(r'[А-Яа-яІіЇїЄєҐґ]', english):
        out.append('кирилиця в перекладі')
    if (english[:1].isspace(), english[-1:].isspace()) != (text[:1].isspace(), text[-1:].isspace()):
        out.append('пробіл на краю не такий, як в англійському тексті')
    if english.count('\n') != text.count('\n'):
        out.append('інша кількість рядків')
    return out


def strings(language, what):
    return (app_strings if what == 'app' else settings_strings)(language)


def glossary(language, batch):
    text = ' '.join(en for _, en, _ in batch).lower()
    return [{'uk': t['uk'], 'en': t['en'], language: t[language], **({'note': t['note']} if 'note' in t else {})}
            for t in load(Path(__file__).with_name('glossary.json'))['terms'] if re.search(rf'\b{re.escape(t["en"].lower())}', text)]


def export(language, what, out, size):
    done = read(language, what)
    todo = [s for s in strings(language, what) if s[0] not in done]
    out.mkdir(parents=True, exist_ok=True)
    for n in range(0, len(todo), size):
        batch = todo[n:n + size]
        save(out / f'{language}-{what}-{n // size + 1:02}.json', {
            'language': language, 'what': what, 'glossary': glossary(language, batch),
            'strings': [{'key': k, 'en': en, 'files': files, 'text': ''} for k, en, files in batch],
        })
    print(f'{language} {what}: {len(todo)} рядків, партій {-(-len(todo) // size)} → {out}')
    return 0


def check_strings(flat, known, what):
    errors = []
    for key, text in flat.items():
        if key == NAME:
            continue
        if key not in known:
            errors.append(f'{key!r}: такого ключа немає')
        elif not isinstance(text, str):
            errors.append(f'{key!r}: не текст')
        else:
            errors += [f'{key!r}: {p}' for p in problems(key, known[key], text, what)]
    return errors


def import_(language, what, files):
    known = {key: en for key, en, _ in strings(language, what)}
    flat, errors, added = read(language, what), [], 0
    for file in files:
        batch = load(file)
        if (batch.get('language'), batch.get('what')) != (language, what):
            errors.append(f'{file}: партія для {batch.get("language")} {batch.get("what")}')
            continue
        new = {s['key']: s['text'] for s in batch['strings'] if s.get('text') != ''}
        errors += [f'{file}: {e}' for e in check_strings(new, known, what)]
        added += len(new)
        flat.update(new)
    if errors:
        print('\n'.join(errors), file=sys.stderr)
        print(f'{len(errors)} помилок, нічого не записано', file=sys.stderr)
        return 1
    write(language, what, flat, known)
    print(f'{language} {what}: записано {added}, перекладено {len([k for k in flat if k in known])} з {len(known)}')
    return 0


def check(languages, status_only=False):
    failed = 0
    for language in languages:
        for what in ('app', 'settings'):
            items = strings(language, what)
            known, flat = {key: en for key, en, _ in items}, read(language, what)
            order = [k for k in flat if k in known]
            print(f'{language} {what}: {len(order)}/{len(known)} ({len(order) * 100 // max(len(known), 1)} %)')
            if status_only:
                continue
            errors = check_strings(flat, known, what)
            if what == 'app' and flat.get(NAME) != LANGUAGES[language]:
                errors.append(f'{NAME}: має бути {LANGUAGES[language]}')
            if what == 'app' and order != [k for k in known if k in flat]:
                errors.append('порядок ключів не такий, як в en.json')
            failed += len(errors)
            print(''.join(f'  {e}\n' for e in errors), end='')
    return bool(failed)


def pseudo(path):
    """Англійська, довша на 35 %: пакет для `GUI_LOCALES` у tools/gui-shot.sh."""
    out = {NAME: 'Pseudo'}
    for key, en in load(LOCALES / 'en.json').items():
        extra = max(1, round(len(en) * .35) - 1)
        out[key] = en.rstrip() + ' ' + ('öße mü ' * (extra // 7 + 1))[:extra].strip() + en[len(en.rstrip()):]
    path.parent.mkdir(parents=True, exist_ok=True)
    save(path, out)
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    commands.add_parser('status')
    commands.add_parser('check').add_argument('languages', nargs='*', metavar='мова')
    commands.add_parser('pseudo').add_argument('path', type=Path)
    for name in ('export', 'import'):
        command = commands.add_parser(name)
        command.add_argument('language', choices=LANGUAGES)
        command.add_argument('--what', choices=('app', 'settings'), default='app')
        if name == 'export':
            command.add_argument('--out', type=Path, required=True)
            command.add_argument('--size', type=int, default=150)
        else:
            command.add_argument('files', type=Path, nargs='+')
    args = parser.parse_args()
    if args.command == 'export':
        return export(args.language, args.what, args.out, args.size)
    if args.command == 'import':
        return import_(args.language, args.what, args.files)
    if args.command == 'pseudo':
        return pseudo(args.path)
    if args.command == 'status':
        return check(LANGUAGES, status_only=True)
    if unknown := set(args.languages) - set(LANGUAGES):
        parser.error(f'невідомі мови: {", ".join(sorted(unknown))}')
    return check(args.languages or LANGUAGES)


if __name__ == '__main__':
    sys.exit(main())
