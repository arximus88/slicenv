#!/usr/bin/env python3
"""Вшиті переклади параметрів рушія мовами, яких немає в schema/options.json.

    python3 -I crates/settings/tools/engine_i18n.py <OrcaSlicer-src> <BambuStudio-src>

З .po обох проєктів (AGPL-3.0) бере лише рядки, які є в schema/ і schema-orca/, і пише
schema/engine-i18n/<код>.json.gz: {англійський текст: переклад}. Переклад OrcaSlicer має
перевагу, прогалини — з Bambu Studio. source.json — коміти, хеші й покриття.
"""
import argparse, gzip, hashlib, importlib.util, json, re, subprocess
from pathlib import Path

CRATE = Path(__file__).resolve().parents[1]
OUT = CRATE / 'schema/engine-i18n'
LANGUAGES = {'de': 'de', 'es': 'es', 'fr': 'fr', 'pt-BR': 'pt_BR', 'zh-CN': 'zh_CN'}


def parse_po(text):
    """Парсер generate.py (у французькому .po є байти NUL); запис без контексту має перевагу, як у settings::mo::Catalog."""
    spec = importlib.util.spec_from_file_location('generate', CRATE / 'tools/generate.py')
    generate = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(generate)
    out = {}
    for (context, english), translated in sorted(generate.parse_po(text.replace('\0', '')).items()):
        out.setdefault(english, translated)
    return out


def schema_strings():
    """Кожен англійський текст, який показує вікно налаштувань."""
    found = set()
    for schema in ('schema', 'schema-orca'):
        options = json.loads((CRATE / schema / 'options.json').read_text(encoding='utf-8'))
        layout = json.loads((CRATE / schema / 'layout.json').read_text(encoding='utf-8'))
        for option in options.values():
            found.update(option[f] for f in ('label', 'full_label', 'tooltip', 'sidetext', 'category'))
            found.update(option['enum_labels'])
        for page in (p for pages in layout.values() for p in pages):
            found.add(page['title'])
            found.update(group['title'] for group in page['groups'])
    return {s for s in found if re.search(r'[A-Za-z]', s)}


def commit(root):
    return subprocess.run(['git', '-C', root, 'rev-parse', 'HEAD'], check=True, capture_output=True, text=True).stdout.strip()


def main():
    args = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    args.add_argument('orca', type=Path)
    args.add_argument('bambu', type=Path)
    args = args.parse_args()
    wanted = schema_strings()
    OUT.mkdir(exist_ok=True)
    report = {'orca_commit': commit(args.orca), 'bambu_commit': commit(args.bambu), 'strings': len(wanted), 'languages': {}}
    for code, engine in LANGUAGES.items():
        files = [args.orca / f'localization/i18n/{engine}/OrcaSlicer_{engine}.po',
                 args.bambu / f'bbl/i18n/{engine}/BambuStudio_{engine}.po']
        catalog = {}
        for file in files:
            for english, translated in parse_po(file.read_text(encoding='utf-8')).items():
                if english in wanted:
                    catalog.setdefault(english, translated)
        data = json.dumps(dict(sorted(catalog.items())), ensure_ascii=False, separators=(',', ':')).encode()
        (OUT / f'{code}.json.gz').write_bytes(gzip.compress(data, 9, mtime=0))
        report['languages'][code] = {
            'translated': len(catalog),
            'sha256': {file.name: hashlib.sha256(file.read_bytes()).hexdigest() for file in files},
        }
        print(f'{code}: {len(catalog)}/{len(wanted)}')
    (OUT / 'source.json').write_text(json.dumps(report, indent=2) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
