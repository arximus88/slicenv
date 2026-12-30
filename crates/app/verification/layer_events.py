#!/usr/bin/env python3
"""Pauses and filament changes on the layer slider: added, shown, undone, sliced, saved, and never lost silently.

  python3 -I crates/app/verification/layer_events.py --binary target/debug/slicenv --engine <AppRun> --output /tmp/events

Built on strips.py and tabs.py from the same folder: own Xvfb, private D-Bus, temporary HOME/XDG_*, generated models, no
network, no real printers. --orca <AppRun> repeats the slice with OrcaSlicer. --preview <folder with slicenv-engine and
slicenv-preview> adds the layers shown before slicing. Every scenario leaves screenshots to look at. About a minute.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import importlib.util
import json
from pathlib import Path
import shutil
import sys
import traceback
import zipfile


def sibling(name):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(f'{name}.py'))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


strips, instant = sibling('strips'), sibling('instant_preview')
EVENTS = 'Metadata/custom_gcode_per_layer.xml'


def project(path, layers='', colours=()):
    """A 20 mm cube; `layers` are ready records of the event file, `colours` are the filaments of the project."""
    instant.cubes(path, [20])
    with zipfile.ZipFile(path, 'a', zipfile.ZIP_DEFLATED) as out:
        if layers:
            out.writestr(EVENTS, '<?xml version="1.0" encoding="utf-8"?>\n<custom_gcodes_per_layer>\n<plate>\n<plate_info id="1"/>\n'
                         f'{layers}\n<mode value="SingleExtruder"/>\n</plate>\n</custom_gcodes_per_layer>\n')
        if colours:
            out.writestr('Metadata/project_settings.config', json.dumps(
                {'filament_colour': list(colours), 'filament_settings_id': ['Bambu PLA Basic @BBL A1'] * len(colours)}))
    return path


def record(z, kind, extruder=1, gcode='', more=''):
    return f'<layer top_z="{z}" type="{kind}" extruder="{extruder}" color="" extra="" gcode="{gcode}"{more}/>'


class App(strips.App):
    def __init__(self, args, name, engine=None, **options):
        super().__init__(args, name, **options)
        if engine:
            self.env.pop('BAMBU_STUDIO', None)
            self.env['ORCA_SLICER'] = str(engine)

    def begin(self, path, sliced=True):
        self.file = path
        self.start(path)
        self.xdotool('windowsize', '--sync', self.window, *self.size)
        self.xdotool('windowmove', self.window, 0, 0)
        self.key('ctrl+3')
        if sliced:
            self.slice()
            self.away()
        return self

    def slice(self):
        self.key('ctrl+r')
        self.wait(lambda s: s['shell']['sliced'] and s['shell']['layers_from'] == 'slice' and not s['shell']['slicing'], 'slice', 90)
        self.settle(.4)

    def shell(self):
        return self.settle()['shell']

    def events(self):
        return self.shell()['layer_events']

    def to_layer(self, share):
        self.drag((self.layer_x(), self.layer_y(1)), (self.layer_x(), self.layer_y(share)))
        self.away()

    def marks(self):
        """Marks of the newest sliced G-code with their heights."""
        path = max(self.home.glob('k/slicenv/sliced/**/plate_1.gcode'), key=lambda p: p.stat().st_mtime)
        z, out = 0, []
        for line in path.read_text(errors='replace').splitlines():
            if line.startswith('; Z_HEIGHT:'):
                z = float(line.split(':')[1])
            elif line.startswith('; PAUSE_PRINT') or z and line in ('T0', 'T1'):
                out.append((z, line))
        return out


def pause(app):
    """Add at the chosen layer, undo and redo in place, slice, save, remove."""
    app.begin(project(app.models / 'a.3mf'))
    app.to_layer(.5)
    # The button next to the chosen layer: visible under the pointer only.
    app.point(app.layer_x(), app.layer_y(.5))
    app.look('button')
    app.away()
    app.key('m')
    app.look('menu')
    app.key('Return')
    shell = app.shell()
    (kind, z, layer, exact), = shell['layer_events']
    assert (kind, exact) == ('Pause', True) and layer > 1
    assert not shell['sliced'], 'the slice is still current'
    app.away()
    app.look('stale-rest')
    app.key('ctrl+z')
    assert app.events() == []
    app.wait(lambda s: s['shell']['sliced'], 'the old slice is current again')
    app.key('ctrl+shift+z')
    assert app.events() == [[kind, z, layer, True]] and not app.shell()['sliced']
    app.slice()
    assert app.shell()['warnings'] == 0
    assert app.marks() == [(round(z, 3), '; PAUSE_PRINTING')], app.marks()
    app.away()
    app.look('sliced-rest')
    app.point(app.layer_x(), app.layer_y(.8))
    app.look('sliced-hover')
    app.away()
    target = app.models / 'saved.3mf'
    app.ask_path(lambda: app.key('ctrl+shift+s'))
    app.answer(target)
    app.until(target.exists, 'saved file')
    text = zipfile.ZipFile(target).read(EVENTS).decode()
    assert 'type="1"' in text and f'top_z="{round(z, 3):g}"' in text, text
    # A click on the mark selects its layer and offers to remove the event.
    app.to_layer(.9)
    app.point(app.layer_x() - 36, app.layer_y((layer - 1) / 99), .4)
    app.xdotool('click', 1)
    app.settle(.4)
    app.look('menu-remove')
    app.key('Down', 'Return')
    assert app.events() == [], app.events()
    app.key('ctrl+2', 'ctrl+z', 'ctrl+3')
    app.wait(lambda s: [e[1] for e in s['shell']['layer_events']] == [z] and s['shell']['sliced'], 'undo on the other page')


def warnings(app):
    """Records of an opened project: shown, kept, and a height that is gone is named after the slice."""
    layers = record('4', 4, gcode='M117 A&#10;M117 B', more=' new="x"') + record('7.07', 1) + record('30', 1)
    app.begin(project(app.models / 'a.3mf', layers))
    shell = app.shell()
    assert [e[0] for e in shell['layer_events']] == ['Custom', 'Pause', 'Pause'], shell['layer_events']
    assert [e[3] for e in shell['layer_events']] == [True, False, False]
    assert shell['warnings'] == 2, shell['warnings']
    app.point(app.layer_x(), app.layer_y(.9))
    app.look('hover')
    app.away()
    # The counter of warnings at the bottom.
    app.point(782, 777, .3)
    app.xdotool('click', 1)
    app.settle(.5)
    app.look('list')
    app.key('Escape')


def filament(app):
    """The second filament of the project from the chosen layer."""
    app.begin(project(app.models / 'a.3mf', colours=('#E8702A', '#2F7DD1')))
    app.to_layer(.4)
    app.key('m')
    app.look('menu')
    app.key('Down', 'Return')
    (kind, z, _, _), = app.events()
    assert kind == 'ToolChange'
    app.slice()
    assert (round(z, 3), 'T1') in app.marks(), app.marks()
    app.away()
    app.look('rest')
    app.point(app.layer_x(), app.layer_y(.8))
    app.look('hover')


def before_slicing(app):
    """The same by height while the layers are only outlines."""
    folder = app.home / 'd/slicenv/engines/slicenv/9.9.9'
    folder.mkdir(parents=True)
    (folder / 'manifest.json').write_text(json.dumps({
        'managed': True, 'family': 'slicenv', 'version': '9.9.9', 'executable_path': str(folder / 'slicenv-engine')}))
    for name in ('slicenv-engine', 'slicenv-preview'):
        shutil.copy2(app.preview / name, folder / name)
    app.begin(project(app.models / 'a.3mf'), sliced=False)
    app.wait(lambda s: s['shell']['layers_from'] == 'instant' and not s['shell']['instant_drawing'], 'layers before slicing')
    app.to_layer(.5)
    app.key('m')
    app.look('menu')
    app.key('Return')
    (_, z, _, _), = app.events()
    assert app.shell()['layers_from'] == 'instant'
    app.slice()
    assert app.shell()['warnings'] == 0 and app.marks() == [(round(z, 3), '; PAUSE_PRINTING')], app.marks()


def scenarios(args):
    out = [
        (pause, 'pause-dark', dict(size=(1280, 800))),
        (pause, 'pause-light', dict(size=(1280, 800), theme='light', skin='gnome')),
        (warnings, 'warnings-dark', dict(size=(1280, 800))),
        (warnings, 'warnings-light', dict(size=(1280, 800), theme='light', skin='gnome')),
        (filament, 'filament-dark', dict(size=(1280, 800))),
        (filament, 'filament-light-en', dict(size=(1280, 800), theme='light', language='en')),
    ]
    if args.orca:
        out += [(pause, 'pause-orca', dict(size=(1280, 800), engine=args.orca)),
                (filament, 'filament-orca', dict(size=(1280, 800), engine=args.orca))]
    if args.preview:
        out.append((before_slicing, 'before-slicing', dict(size=(1280, 800), fast_preview=True)))
    only = set(filter(None, args.only.split(',')))
    return [s for s in out if not only or s[1] in only]


def run(item, args):
    scenario, name, options = item
    app = App(args, name, **options)
    app.preview = args.preview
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
    p.add_argument('--orca', type=Path)
    p.add_argument('--preview', type=Path)
    p.add_argument('--output', type=Path, required=True)
    p.add_argument('--only', default='')
    p.add_argument('--jobs', type=int, default=4)
    args = p.parse_args()
    args.gcode = None
    args.output = args.output.resolve()
    args.output.mkdir(parents=True, exist_ok=True)
    with ThreadPoolExecutor(args.jobs) as pool:
        results = list(pool.map(lambda s: run(s, args), scenarios(args)))
    for name, error in results:
        print(f'{"FAIL" if error else "ok  "} {name}' + (f': {error}' if error else ''))
    failed = sum(1 for _, error in results if error)
    print(f'passed {len(results) - failed}, failed {failed}')
    return 1 if failed else 0


if __name__ == '__main__':
    sys.exit(main())
