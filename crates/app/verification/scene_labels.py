#!/usr/bin/env python3
"""Part names and centers of mass over the «Підготовка» scene, and the warning about parts that may fall.

  python3 -I crates/app/verification/scene_labels.py --binary target/release/slicenv --engine <AppRun> --output /tmp/labels

Built on strips.py and tabs.py from the same folder: own Xvfb, private D-Bus, temporary HOME/XDG_*, generated models, no
network, no printers. The checks cover the switches, the choice of a part by its name, that names never overlap, what the
strip says, and that the automatic brim of the engine goes to the same parts Slicenv warns about; every scenario leaves
screenshots to look at. `speed` prints the time of a frame with and without the marks. About a minute.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import importlib.util
import json
import math
from pathlib import Path
import re
import sys
import time
import traceback
import zipfile

spec = importlib.util.spec_from_file_location('strips', Path(__file__).with_name('strips.py'))
strips = importlib.util.module_from_spec(spec)
spec.loader.exec_module(strips)


def box(size, at=(0, 0, 0)):
    x, y, z = size
    v = [(at[0] + a * x / 2, at[1] + b * y / 2, at[2] + c * z) for c in (0, 1) for b in (-1, 1) for a in (-1, 1)]
    quads = [(0, 2, 3, 1), (4, 5, 7, 6), (0, 1, 5, 4), (2, 6, 7, 3), (0, 4, 6, 2), (1, 3, 7, 5)]
    return v, [t for a, b, c, d in quads for t in ((a, b, c), (a, c, d))]


def rod(radius, height, at=(0, 0, 0), n=48):
    v = [(at[0], at[1], at[2]), (at[0], at[1], at[2] + height)]
    for z in (0, height):
        v += [(at[0] + radius * math.cos(i * math.tau / n), at[1] + radius * math.sin(i * math.tau / n), at[2] + z) for i in range(n)]
    t = []
    for i in range(n):
        j = (i + 1) % n
        a, b, c, d = 2 + i, 2 + j, 2 + n + i, 2 + n + j
        t += [(0, b, a), (1, c, d), (a, b, d), (a, d, c)]
    return v, t


def joined(*shapes):
    v, t = [], []
    for points, faces in shapes:
        t += [tuple(i + len(v) for i in f) for f in faces]
        v += points
    return v, t


def project(path, objects, config=None):
    """3MF of one plate: `objects` are (name, shape, places, settings)."""
    resources = items = settings = instances = ''
    for i, (name, (points, faces), places, own) in enumerate(objects, 1):
        vertices = ''.join('<vertex x="{:.4f}" y="{:.4f}" z="{:.4f}"/>'.format(*p) for p in points)
        triangles = ''.join('<triangle v1="{}" v2="{}" v3="{}"/>'.format(*f) for f in faces)
        resources += (f'<object id="{i}" type="model"><mesh><vertices>{vertices}</vertices><triangles>{triangles}'
                      '</triangles></mesh></object>')
        own = ''.join(f'<metadata key="{k}" value="{v}"/>' for k, v in {'name': name, **own}.items())
        settings += f'<object id="{i}">{own}</object>'
        for n, (x, y) in enumerate(places):
            items += f'<item objectid="{i}" transform="1 0 0 0 1 0 0 0 1 {x} {y} 0"/>'
            instances += (f'<model_instance><metadata key="object_id" value="{i}"/><metadata key="instance_id" value="{n}"/>'
                          '</model_instance>')
    with zipfile.ZipFile(path, 'w', zipfile.ZIP_DEFLATED) as out:
        out.writestr('[Content_Types].xml', '<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/'
                     'package/2006/content-types"><Default Extension="model" ContentType="application/'
                     'vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>')
        out.writestr('3D/3dmodel.model', '<?xml version="1.0" encoding="UTF-8"?><model unit="millimeter" '
                     'xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>'
                     f'{resources}</resources><build>{items}</build></model>')
        out.writestr('Metadata/model_settings.config', f'<?xml version="1.0"?><config>{settings}<plate>'
                     f'<metadata key="plater_id" value="1"/>{instances}</plate></config>')
        if config:
            out.writestr('Metadata/project_settings.config', json.dumps(config))
    return path


GALLOWS = joined(box((20, 20, 60)), box((100, 20, 20), (60, 0, 40)))
FIGURE = joined(rod(15, 4), rod(4, 40, (-6, 0, 3)), rod(4, 40, (6, 0, 3)), box((26, 18, 26), (0, 0, 42)))
OWN = {'brim_type': 'no_brim'}


def crowd(n):
    side = math.ceil(math.sqrt(n))
    step = 230 / side
    return [(13 + step * (i % side + .5), 13 + step * (i // side + .5)) for i in range(n)]


class App(strips.App):
    def begin(self, path):
        self.start(path)
        self.xdotool('windowsize', '--sync', self.window, *self.size)
        self.xdotool('windowmove', self.window, 0, 0)
        self.key('ctrl+2')
        self.wait(lambda s: s['page'] == 'prepare' and s['viewport'], 'the scene')
        self.key('z')
        self.settle(1.)
        return self

    def overlays(self):
        return self.settle(.4)['overlays']

    def mode(self, index):
        """A line of the «Вигляд» menu by the cube: 3 — names, 4 — center of mass."""
        x, y, w, h = self.settle(.3)['view']['menu_button']
        self.press((x + w / 2, y + h / 2))
        self.press((x + w - 90, y + h + 10 + 26 * index + 13))
        self.key('Escape')

    def press(self, at):
        self.point(*at, .3)
        self.xdotool('click', 1)
        self.settle(.5)

    def label(self, key):
        x, y, _, _ = self.scene_box()
        (a, b, w, h), = [frame for frame, k in self.overlays()['label_frames'] if k == key]
        return x + a + w / 2, y + b + h / 2

    def check_apart(self):
        frames = [f for f, _ in self.overlays()['label_frames']]
        for i, (x, y, w, h) in enumerate(frames):
            for a, b, c, d in frames[i + 1:]:
                assert x + w <= a or a + c <= x or y + h <= b or b + d <= y, 'names overlap'
        return len(frames)


def names(app):
    """The buttons, the choice by a click on a name, dragging from it, and the saved choice."""
    path = project(app.models / 'a.3mf', [
        ('Кронштейн для дуже довгої полиці', box((40, 20, 15)), [(70, 70), (190, 70)], {}),
        ('Фігурка', FIGURE, [(128, 150)], {}),
        ('Втулка', rod(8, 12), [(60, 190), (128, 60), (200, 190)], {}),
    ])
    app.begin(path)
    app.away()
    assert app.overlays() == {'labels': False, 'balance': False, 'label_frames': []}
    app.mode(3)
    app.away()
    assert app.check_apart() >= 5
    app.look('all')
    target = [2, 0]
    app.press(app.label(target))
    assert app.state()['selected'] == target, app.state()['selected']
    app.look('selected')
    # Dragging from a name turns the camera and moves nothing.
    before, bounds = app.state()['camera'], app.state()['selected_bounds']
    at = app.label([3, 0])
    app.drag(at, (at[0] + 60, at[1] + 10))
    after = app.state()
    assert after['camera'] != before and after['selected'] == target and after['selected_bounds'] == bounds
    app.check_apart()
    app.look('turned')
    saved = json.loads(app.preferences.read_text())
    assert saved['object_labels'] and not saved['balance_marks'], saved


def many(app):
    """64 copies: the selected and the nearest names are shown, the rest hide."""
    app.begin(project(app.models / 'a.3mf', [('Гвинт М6', rod(6, 25), crowd(64), {})]))
    app.away()
    shown = app.check_apart()
    assert 10 < shown <= 64, shown
    app.look('all')
    app.press(app.label(app.overlays()['label_frames'][-1][1]))
    assert app.state()['selected']
    app.check_apart()
    app.look('selected')


def falls(app):
    """The strip names the part that tips, then the narrow one; «Лишити так» goes on to the next."""
    app.begin(project(app.models / 'a.3mf', [
        ('Консоль', GALLOWS, [(90, 60)], OWN), ('Щогла', rod(5, 100), [(60, 170)], OWN),
        ('Куб', box((30, 30, 30)), [(130, 170)], OWN), ('Фігурка', FIGURE, [(200, 170)], OWN),
    ]))
    app.away()
    state = app.wait(lambda s: s['shell']['ready'][0] == 'tips', 'the warning about tipping')
    print(f"{app.name}: {state['shell']['ready'][1:3]}")
    app.look('tips')
    _, y, _, h = app.scene_box()
    app.press(app.label([1, 0]))
    app.look('tips-selected')
    app.press(app.label([4, 0]))
    app.look('stable-selected')
    # The main button of the strip selects the part and turns the tool on.
    app.press((app.size[0] - 46 - 60, y + h + 23))
    assert app.state()['selected'] == [1, 0] and app.state()['shell']['tool'] == 'f', app.state()['shell']['tool']
    app.look('lay-on-face')
    app.key('Escape')


def brim(app):
    """The process without a brim: the button turns the automatic one on, and the warning is gone."""
    # The profile of the engine for the A1 has no key of the brim, and values of a project go over the keys of the profile
    # only: the brim is off in the user's own process.
    own = app.home / 'd/slicenv/presets/process'
    own.mkdir(parents=True)
    (own / 'Без кайми.json').write_text(json.dumps({
        'name': 'Без кайми', 'inherits': '0.20mm Standard @BBL A1', 'from': 'User', 'print_settings_id': 'Без кайми', **OWN}))
    app.begin(project(app.models / 'a.3mf', [
        ('Щогла', rod(5, 100), [(60, 128), (110, 128)], {}), ('Колона', rod(11, 100), [(180, 128)], {}),
    ], {
        'print_settings_id': 'Без кайми', 'printer_settings_id': 'Bambu Lab A1 0.4 nozzle',
        'filament_settings_id': ['Bambu PLA Basic @BBL A1'], **OWN,
    }))
    app.away()
    state = app.wait(lambda s: s['shell']['ready'][0] == 'narrow', 'the warning about a small support area')
    print(f"{app.name}: {state['shell']['ready'][1:3]}")
    app.look('narrow')
    _, y, _, h = app.scene_box()
    app.press((app.size[0] - 46 - 50, y + h + 23))
    app.wait(lambda s: s['shell']['ready'][0] == 'slice', 'no warning after the brim')
    app.look('with-brim')
    # The engine puts its automatic brim around the masts and not around the column: the same rule.
    app.key('ctrl+r')
    app.wait(lambda s: s['shell']['sliced'] and not s['shell']['slicing'], 'slice', 90)
    path = max(app.home.glob('k/slicenv/sliced/**/plate_1.gcode'), key=lambda f: f.stat().st_mtime)
    feature, around = '', set()
    for line in path.read_text(errors='replace').splitlines():
        if line.startswith('; FEATURE:'):
            feature = line[10:].strip()
        elif feature == 'Brim' and (move := re.match(r'G1 X([\d.]+) Y[\d.]+ E', line)):
            around.add(min((60, 110, 180), key=lambda x: abs(x - float(move[1]))))
    assert around == {60, 110}, f'brim around {around}'


def speed(app):
    """Time of a frame while the camera turns over 256 copies, without and with both marks."""
    app.begin(project(app.models / 'a.3mf', [('Гвинт М6', rod(4, 25), crowd(256), {})]))
    for turned_on in (False, True):
        if turned_on:
            app.mode(3)
            app.mode(4)
        x, y, w, h = app.scene_box()
        seen = len(app.log.read_text(errors='replace'))
        for _ in range(3):
            app.drag((x + 60, y + h * .3), (x + 160, y + h * .3 + 10))
            app.drag((x + 160, y + h * .3), (x + 60, y + h * .3 - 10))
        text = app.log.read_text(errors='replace')[seen:]
        for name in ('Workspace::render', 'viewport::frame', 'scene_labels', 'balance_marks', 'balance_paint'):
            found = sorted(float(m) for m in re.findall(rf'SLICENV_PROFILE {name} ([\d.]+)ms', text))
            if found:
                print(f'{app.name} {"on " if turned_on else "off"}: {name}: n {len(found)}, '
                      f'median {found[len(found) // 2]:.2f} ms, max {found[-1]:.2f} ms')
    app.look('marks')


def scenarios(args):
    both = {'object_labels': True, 'balance_marks': True}
    small = dict(size=(1280, 800))
    out = [
        (names, 'names-dark', small),
        (names, 'names-light', dict(small, theme='light', skin='gnome')),
        (many, 'many-dark', dict(small, object_labels=True)),
        (many, 'many-light', dict(small, object_labels=True, theme='light')),
        (falls, 'falls-dark', dict(small, **both)),
        (falls, 'falls-light', dict(small, theme='light', skin='gnome', **both)),
        (falls, 'falls-en', dict(small, language='en', **both)),
        (brim, 'brim-dark', dict(small, **both)),
        (speed, 'speed', small),
    ]
    only = set(filter(None, args.only.split(',')))
    return [s for s in out if not only or s[1] in only]


def run(item, args):
    scenario, name, options = item
    app = App(args, name, **options)
    try:
        scenario(app)
        return name, None
    except Exception as error:  # noqa: BLE001 — one broken scenario must not hide the others
        app.shot()
        return name, str(error) if isinstance(error, AssertionError) and str(error) else traceback.format_exc()
    finally:
        app.stop()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--binary', type=Path, required=True)
    p.add_argument('--engine', type=Path, required=True)
    p.add_argument('--output', type=Path, required=True)
    p.add_argument('--only', default='')
    p.add_argument('--jobs', type=int, default=3)
    args = p.parse_args()
    args.gcode = None
    args.output = args.output.resolve()
    args.output.mkdir(parents=True, exist_ok=True)
    started = time.time()
    with ThreadPoolExecutor(args.jobs) as pool:
        results = list(pool.map(lambda s: run(s, args), scenarios(args)))
    for name, error in results:
        print(f'{"FAIL" if error else "ok  "} {name}' + (f': {error}' if error else ''))
    failed = sum(1 for _, error in results if error)
    print(f'passed {len(results) - failed}, failed {failed}, {time.time() - started:.0f} s')
    return 1 if failed else 0


if __name__ == '__main__':
    sys.exit(main())
