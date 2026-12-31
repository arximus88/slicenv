#!/usr/bin/env python3
"""Вшитий каталог українських філаментів з бази github.com/arximus88/3d-filament.

  python3 -I crates/slicer/tools/ua_filaments.py <тека data/filaments>  → assets/filament-ua.json

Беруться лінійки, для яких рушії мають загальний профіль (`GENERIC`), і кольори з виміряним
відтінком. Фото й адреси магазинів не переносяться.
"""
import glob
import json
import os
import sys

# Матеріал бази → (група каталогу, загальний профіль рушія).
GENERIC = {'PLA': ('PLA', 'Generic PLA'), 'PLA-CF': ('PLA', 'Generic PLA-CF'),
           'PETG': ('PETG', 'Generic PETG'), 'PETG-CF': ('PETG', 'Generic PETG-CF'), 'PCTG': ('PETG', 'Generic PCTG'),
           'ABS': ('ABS', 'Generic ABS'), 'ABS+': ('ABS', 'Generic ABS'), 'ASA': ('ASA', 'Generic ASA'),
           'TPU': ('TPU', 'Generic TPU'), 'HIPS': ('ABS', 'Generic HIPS'),
           'Nylon': ('PA', 'Generic PA'), 'Nylon-CF': ('PA', 'Generic PA-CF')}
ORDER = list(GENERIC)  # лінійки виробника — у порядку матеріалів
GLASS_OR_CARBON = (' CF', ' GF')


def span(v):
    return None if v is None else [v[0], v[1] if v[1] is not None else v[0]]


def color(c):
    clear = c.get('finish') == 'translucent' or c.get('clear')
    name = c['name'].replace("'", '’')
    out = [name[:1].upper() + name[1:]] + [h.upper() + ('80' if clear else '') for h in c['hex']]
    if c.get('finish') and not clear:
        out.append('@' + c['finish'])
    return out


def main(src):
    out, skipped = [], []
    for path in sorted(glob.glob(os.path.join(src, '*.json'))):
        d = json.load(open(path))
        for l in sorted(d['lines'], key=lambda l: ORDER.index(l['material']) if l['material'] in ORDER else 99):
            colors = [color(c) for c in l['colors'] if c['hex']]
            name = l['name']
            if l['material'] not in GENERIC or not colors or (l['material'] == 'Nylon' and name.endswith(GLASS_OR_CARBON)):
                skipped.append(f"{d['brand']} {name}")
                continue
            group, generic = GENERIC[l['material']]
            if l['series'] == 'Silk':
                generic = 'Generic PLA Silk'
            s = l.get('specs') or {}
            dry = s.get('drying')
            f = {'brand': d['brand'], 'name': name, 'material': group, 'generic': generic,
                 'nozzle_temp': span(s.get('nozzleTemp')), 'fan': span(s.get('fan')),
                 'plates': [['', *span(s['bedTemp'])]] if s.get('bedTemp') else [],
                 'max_speed': s['speed'][1] if s.get('speed') else None,
                 'drying': span(dry['temp']) + span(dry['hours']) if dry else None,
                 'enclosure': {'required': True, 'recommended': True, 'no': False}.get(s.get('enclosure')),
                 'hardened_nozzle': s.get('hardenedNozzle'), 'min_nozzle': s.get('minNozzle'), 'shore': s.get('shore'),
                 'colors': colors}
            out.append({k: v for k, v in f.items() if v not in (None, [])})
    dst = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'assets', 'filament-ua.json')
    with open(dst, 'w') as f:
        f.write('[\n' + ',\n'.join(json.dumps(x, ensure_ascii=False) for x in out) + '\n]\n')
    print(f"{len(out)} лінійок, {sum(len(x['colors']) for x in out)} кольорів; пропущено {len(skipped)}: {', '.join(skipped)}")


main(sys.argv[1])
