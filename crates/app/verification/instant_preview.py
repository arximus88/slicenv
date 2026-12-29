#!/usr/bin/env python3
"""Layers shown before slicing («Швидкий перегляд»): never stale, never taken for a slice.

  python3 -I crates/app/verification/instant_preview.py --binary target/release/slicenv \
      --engine <Bambu Studio AppRun> --preview <folder with slicenv-engine and slicenv-preview> --output /tmp/instant

Built on tabs.py from the same folder: own Xvfb, private D-Bus, temporary HOME/XDG_*, generated models, a fake printer,
no network. slicenv-engine is copied behind a wrapper that counts its runs and can be slowed down. After every scenario
the whole UI trace is checked: while the layers are not from a slice, the plate cannot be printed. About a minute.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import importlib.util
import json
import math
from pathlib import Path
import re
import shutil
import struct
import sys
import time
import traceback
import zipfile

spec = importlib.util.spec_from_file_location('tabs', Path(__file__).with_name('tabs.py'))
tabs = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tabs)

# Inside the 1560x940 window.
PLATE = {1: (504, 141), 2: (504, 215)}
PHOTO = (719, 117)
SLICE_ALL = (1211, 917)
PREFERENCES_SLICING, SWITCH = (428, 228), (1140, 388)


def cubes(path, sizes):
    """3MF with one cube on each plate; size 0 leaves the plate empty."""
    objects = items = plates = ''
    for i, size in enumerate(sizes, 1):
        instance = ''
        if size:
            v = [(x, y, z) for z in (0, size) for y in (0, size) for x in (0, size)]
            quads = [(0, 2, 3, 1), (4, 5, 7, 6), (0, 1, 5, 4), (2, 6, 7, 3), (0, 4, 6, 2), (1, 3, 7, 5)]
            points = ''.join('<vertex x="{}" y="{}" z="{}"/>'.format(*p) for p in v)
            faces = ''.join(f'<triangle v1="{a}" v2="{b}" v3="{c}"/><triangle v1="{a}" v2="{c}" v3="{d}"/>'
                            for a, b, c, d in quads)
            objects += (f'<object id="{i}" type="model"><mesh><vertices>{points}</vertices>'
                        f'<triangles>{faces}</triangles></mesh></object>')
            items += f'<item objectid="{i}" transform="1 0 0 0 1 0 0 0 1 {110 + 307.2 * (i - 1)} 110 0"/>'
            instance = (f'<model_instance><metadata key="object_id" value="{i}"/>'
                        '<metadata key="instance_id" value="0"/></model_instance>')
        plates += f'<plate><metadata key="plater_id" value="{i}"/>{instance}</plate>'
    with zipfile.ZipFile(path, 'w', zipfile.ZIP_DEFLATED) as out:
        out.writestr('[Content_Types].xml', '<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/'
                     'package/2006/content-types"><Default Extension="model" ContentType="application/'
                     'vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>')
        out.writestr('3D/3dmodel.model', '<?xml version="1.0" encoding="UTF-8"?><model unit="millimeter" '
                     'xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>'
                     f'{objects}</resources><build>{items}</build></model>')
        out.writestr('Metadata/model_settings.config', f'<?xml version="1.0"?><config>{plates}</config>')
    return path


def sphere(path, rings):
    """Binary STL of a 100 mm sphere: 4 * rings² triangles."""
    def at(i, j):
        a, b = math.pi * i / rings, math.pi * j / rings
        return 50 * math.sin(a) * math.cos(b), 50 * math.sin(a) * math.sin(b), 50 - 50 * math.cos(a)
    rows = [[struct.pack('<3f', *at(i, j)) for j in range(2 * rings + 1)] for i in range(rings + 1)]
    head, tail = bytes(12), bytes(2)
    with path.open('wb') as out:
        out.write(bytes(80) + struct.pack('<I', 4 * rings * rings))
        for a, b in zip(rows, rows[1:]):
            out.write(b''.join(head + a[j] + b[j + 1] + b[j] + tail + head + a[j] + a[j + 1] + b[j + 1] + tail
                               for j in range(2 * rings)))
    return path


class App(tabs.App):
    def __init__(self, args, scenario):
        super().__init__(args, scenario.__name__)
        self.env.update(SLICENV_FAKE_PRINTER='1', SLICENV_PROFILE='1', SLICENV_PROFILE_ALL='1')
        config = self.home / 'c/slicenv'
        config.mkdir(parents=True)
        (config / 'preferences.json').write_text(json.dumps({'fast_preview': scenario is not switched_off}))
        self.runs_log, self.slow = self.home / 'runs', self.home / 'slow'
        # The engine from a folder of links: its AppRun can be told to fail.
        self.broken = self.home / 'broken'
        app_dir = self.home / 'engine'
        app_dir.mkdir()
        for item in args.engine.resolve().parent.iterdir():
            if item.name != 'AppRun':
                (app_dir / item.name).symlink_to(item)
        run_engine = app_dir / 'AppRun'
        run_engine.write_text(f'#!/bin/sh\n[ -e "{self.slow}" ] && sleep 4\n[ -e "{self.broken}" ] && {{ sleep 1; exit 1; }}\nexec "{args.engine.resolve()}" "$@"\n')
        run_engine.chmod(0o755)
        self.env['BAMBU_STUDIO'] = str(run_engine)
        folder = self.home / 'd/slicenv/engines/slicenv/9.9.9'
        folder.mkdir(parents=True)
        (folder / 'manifest.json').write_text(json.dumps({
            'managed': True, 'family': 'slicenv', 'version': '9.9.9', 'executable_path': str(folder / 'slicenv-engine')}))
        for name in ('slicenv-engine', 'slicenv-preview'):
            if name == 'slicenv-preview' and scenario is outlines_only:
                continue
            shutil.copy2(args.preview / name, folder / f'{name}.real')
            (folder / name).write_text(f'#!/bin/sh\necho "$@" >>"{self.runs_log}"\n[ -e "{self.slow}" ] && sleep 4\n'
                                       f'exec "$0.real" "$@"\n')
            (folder / name).chmod(0o755)

    def runs(self):
        return len(self.runs_log.read_text().splitlines()) if self.runs_log.exists() else 0

    def rows(self):
        return [json.loads(row[9:])['shell'] for row in self.log.read_text(errors='replace').split('\n')[:-1]
                if row.startswith('UI_TRACE ')]

    def instant(self, what='layers before slicing', **expected):
        return self.wait(lambda s: s['shell']['layers_from'] == 'instant' and not s['shell']['instant_drawing']
                         and all(s['shell'][k] == v for k, v in expected.items()), what)['shell']

    def sliced(self):
        return self.wait(lambda s: s['shell']['layers_from'] == 'slice' and s['shell']['sliced']
                         and not s['shell']['slicing'], 'the slice', 60)['shell']

    def spans(self, name):
        return [float(ms) for ms in re.findall(rf'SLICENV_PROFILE {re.escape(name)} ([\d.]+)ms', self.log.read_text(errors='replace'))]

    def check_trace(self):
        for shell in self.rows():
            if shell['layers_from'] == 'instant':
                assert not shell['photo'], 'Photo of layers that are not sliced'
                if not shell['sliced']:
                    assert not shell['can_print'], 'unsliced layers can be printed'
                    assert not shell['ready'] or shell['ready'][0] != 'print', shell['ready']


# ---- scenarios ----

def typing(app):
    """A number is applied once, when the field is left; the next field keeps the focus while the layers change."""
    app.start(cubes(app.models / 'a.3mf', [20]))
    app.key('ctrl+3')
    app.instant(layer_count=100)
    app.shot('shells')
    app.click(tabs.LAYER_HEIGHT)
    before = app.runs()
    app.type('0,1')
    app.settle(1.)
    assert app.runs() == before, 'layers are drawn while the number is typed'
    app.key('Tab')
    app.instant(layer_count=199)
    assert app.runs() == before + 1, f'{app.runs() - before} drawings for one change'
    app.type('0,3')  # no click: the next field, the height of the first layer, must have the focus
    app.key('Return')
    app.instant(layer_count=198)
    assert app.runs() == before + 2, f'{app.runs() - before} drawings for two changes'


def plates(app):
    """Each plate shows its own layers; Photo is only for a sliced plate and comes back to it."""
    app.start(cubes(app.models / 'a.3mf', [20, 10]))
    app.key('ctrl+3')
    app.instant(layer_count=100)
    app.click(PHOTO)
    assert not app.settle()['shell']['photo'], 'Photo of unsliced layers'
    app.click(PLATE[2])
    app.instant(layer_count=50)
    app.key('ctrl+r')
    app.sliced()
    app.shot('sliced')
    app.click(PHOTO)
    app.wait(lambda s: s['shell']['photo'], 'Photo of the slice')
    app.click(PLATE[1])
    app.instant(layer_count=100)
    app.shot('unsliced-after-photo')
    app.click(PLATE[2])
    app.wait(lambda s: s['shell']['photo'] and s['shell']['layers_from'] == 'slice', 'Photo again')


def changed_while_drawing(app):
    """Only the newest state reaches the screen, also when it equals the one whose drawing was stopped."""
    app.start(cubes(app.models / 'a.3mf', [20]))
    app.key('ctrl+3')
    app.instant(layer_count=100)
    app.slow.touch()
    start = len(app.rows())
    for height in ('0,1', '0,25', '0,1'):
        app.click(tabs.LAYER_HEIGHT)
        app.type(height)
        app.xdotool('key', 'Return')
        app.wait(lambda s: s['shell']['instant_drawing'], 'drawing')
    app.shot('drawing')
    app.instant(layer_count=199)
    app.settle(5.)
    counts = {r['layer_count'] for r in app.rows()[start:]}
    assert counts == {100, 199}, f'layers of a stopped drawing were shown: {counts}'


def model_changed(app):
    """Layers of the previous model are gone as soon as the page opens again."""
    app.start(cubes(app.models / 'a.3mf', [20]))
    app.key('ctrl+3')
    app.instant()
    app.slow.touch()
    app.key('ctrl+2', 'ctrl+a', 'ctrl+d')
    start = len(app.rows())
    app.key('ctrl+3')
    assert app.state()['shell']['instant_drawing'], 'no drawing of the new model'
    app.shot('drawing')
    app.instant()
    rows = [r for r in app.rows()[start:] if r['mode'] == 'preview']
    assert not any(r['layers_from'] for r in rows if r['instant_drawing']), 'layers of the previous model'


def leaving_and_coming_back(app):
    """Leaving the page in the middle of a drawing neither hangs it nor loses the layers."""
    app.start(cubes(app.models / 'a.3mf', [20]))
    app.slow.touch()
    app.key('ctrl+3', 'ctrl+2')
    assert not app.settle(1.)['shell']['instant_drawing'], 'drawing goes on for a hidden page'
    app.key('ctrl+3')
    app.shot('drawing')
    app.instant(layer_count=100)


def empty_plate(app):
    """Nothing to draw: no layers, no engine runs, no loading note."""
    app.start(cubes(app.models / 'a.3mf', [20]))
    app.key('ctrl+3')
    app.instant()
    app.key('ctrl+2', 'ctrl+a', 'Delete')
    runs = app.runs()
    app.key('ctrl+3')
    shell = app.settle(1.)['shell']
    assert shell['layers_from'] is None and not shell['instant_drawing'] and app.runs() == runs, shell
    app.shot('empty')
    app.key('ctrl+2', 'ctrl+z', 'ctrl+3')
    app.instant(layer_count=100)


def sliders(app):
    """Blocks that need time stay away before slicing though they are always on; the slice brings them."""
    folder = app.home / 'c/slicenv'
    prefs = json.loads((folder / 'preferences.json').read_text())
    prefs['strip_blocks'] = ['layer_value', 'layer_times', 'layer_marks', 'slow_layers', 'move_value', 'line_types', 'speed']
    (folder / 'preferences.json').write_text(json.dumps(prefs))
    app.start(cubes(app.models / 'a.3mf', [20]))
    app.key('ctrl+3')
    app.instant(layer_count=100)
    app.key('shift+Down', 'shift+Left')
    app.shot('before')
    app.key('ctrl+r')
    app.sliced()
    app.key('shift+Left')
    app.shot('after')


def slice_replaces(app):
    """Slicing replaces the layers; a change that moves them goes back to a drawing, undo brings the slice back."""
    app.start(cubes(app.models / 'a.3mf', [20]))
    app.key('ctrl+3')
    app.instant()
    app.key('ctrl+r')
    assert app.sliced()['can_print'], 'a sliced plate cannot be printed'
    app.click(tabs.LAYER_HEIGHT)
    app.type('0,1')
    app.key('Return')
    app.instant(layer_count=199)


def another_plate_sliced(app):
    """While the engine works on plate 1, plate 2 still shows its own layers; each plate ends with its slice."""
    app.start(cubes(app.models / 'a.3mf', [20, 10]))
    app.key('ctrl+3')
    app.instant(layer_count=100)
    app.slow.touch()
    app.click(SLICE_ALL)
    app.wait(lambda s: s['shell']['slicing'], 'slicing')
    app.slow.unlink()
    app.click(PLATE[2])
    assert app.instant(layer_count=50)['slicing'], 'the layers waited for the slice of another plate'
    app.wait(lambda s: s['shell']['layers_from'] == 'slice' and s['shell']['layer_count'] == 50, 'slice of plate 2', 60)
    app.click(PLATE[1])
    app.wait(lambda s: s['shell']['layers_from'] == 'slice' and s['shell']['layer_count'] == 100, 'slice of plate 1')


def failed_slice(app):
    """The card with the reason of a failed slice is not covered by layers; the next change brings them back."""
    app.start(cubes(app.models / 'a.3mf', [20]))
    app.key('ctrl+3')
    app.instant()
    app.broken.touch()
    app.key('ctrl+r')
    app.wait(lambda s: s['shell']['ready'][0] == 'failed', 'failure', 60)
    assert app.settle(1.)['shell']['layers_from'] is None, 'layers instead of the reason'
    app.shot('card')
    app.key('ctrl+2')
    app.click(tabs.LAYER_HEIGHT)
    app.type('0,1')
    app.key('Return', 'ctrl+3')
    app.instant(layer_count=199)


def turned_off(app):
    """The switch in the preferences takes the shown layers away and brings them back."""
    app.start(cubes(app.models / 'a.3mf', [20]))
    app.key('ctrl+3')
    app.instant()
    app.key('ctrl+comma')
    app.click(PREFERENCES_SLICING)
    app.shot('preferences')
    app.click(SWITCH)
    app.wait(lambda s: s['shell']['layers_from'] is None, 'no layers')
    app.shot('off')
    app.click(SWITCH)
    app.instant(layer_count=100)
    app.key('Escape')


def outlines_only(app):
    """The released engine alone draws outer walls only, and the panel says so."""
    app.start(cubes(app.models / 'a.3mf', [20]))
    app.key('ctrl+3')
    app.instant(layer_count=100)
    app.shot('outlines')


def switched_off(app):
    """Off: the page shows the model until it is sliced, as before."""
    app.start(cubes(app.models / 'a.3mf', [20]))
    app.key('ctrl+3')
    shell = app.settle(1.)['shell']
    assert shell['layers_from'] is None and app.runs() == 0, shell
    app.shot('off')
    app.key('ctrl+r')
    app.sliced()


def heavy_model(app):
    """A million triangles: the window keeps drawing frames."""
    app.start(sphere(app.models / 'big.stl', 500))
    began = time.monotonic()
    app.key('ctrl+3')
    app.instant()
    print(f'heavy: layers after {time.monotonic() - began:.1f} s;',
          *(f'{n}: {max(app.spans(n), default=0):.0f} ms;' for n in ('Workspace::render', 'preview::show', 'preview::instant')))
    app.shot('heavy')


SCENARIOS = [heavy_model, typing, plates, changed_while_drawing, model_changed, leaving_and_coming_back, empty_plate, sliders, slice_replaces, another_plate_sliced, failed_slice, turned_off,
             outlines_only, switched_off]


def run(scenario, args):
    app = App(args, scenario)
    try:
        scenario(app)
        app.check_trace()
        return scenario.__name__, None
    except Exception as error:  # noqa: BLE001 — one broken scenario must not hide the others
        app.shot()
        return scenario.__name__, str(error) if isinstance(error, AssertionError) and str(error) else traceback.format_exc()
    finally:
        app.stop()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--binary', type=Path, required=True)
    p.add_argument('--engine', type=Path, required=True)
    p.add_argument('--preview', type=Path, required=True)
    p.add_argument('--output', type=Path, required=True)
    p.add_argument('--only', default='')
    p.add_argument('--jobs', type=int, default=4)
    args = p.parse_args()
    args.output = args.output.resolve()
    args.output.mkdir(parents=True, exist_ok=True)
    only = set(filter(None, args.only.split(',')))
    assert only <= {s.__name__ for s in SCENARIOS}, 'unknown scenario'
    chosen = [s for s in SCENARIOS if not only or s.__name__ in only]
    with ThreadPoolExecutor(args.jobs) as pool:
        results = dict(pool.map(lambda s: run(s, args), chosen))
    for name, error in results.items():
        print(f'{"FAIL" if error else "ok  "} {name}' + (f': {error}' if error else ''))
    failed = sum(1 for error in results.values() if error)
    print(f'passed {len(results) - failed}, failed {failed}')
    return 1 if failed else 0


if __name__ == '__main__':
    sys.exit(main())
