#!/usr/bin/env python3
"""Printing a sliced `.gcode.3mf` that is not from the open project: layers, plates, facts and every refusal.

  SLICENV_READY_FILES=/tmp/ready cargo test -p mcp --test ready_file_engine -- --nocapture
  python3 -I crates/app/verification/ready_file.py --binary target/debug/slicenv --files /tmp/ready --output /tmp/ready-shots

Built on tabs.py from the same folder: own Xvfb, private D-Bus, temporary HOME/XDG_*, no network. The files come from the
real engines (`<engine>-one|three|mini|nozzle|colours.gcode.3mf`). The printer is the fake A1 with a 0.4 mm nozzle; with
SLICENV_FAKE_PRINT_ROUTE the main button only closes the dialog, so nothing is ever sent. Screenshots need a look by eye.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import sys
import time
import traceback
import zipfile

spec = importlib.util.spec_from_file_location('tabs', Path(__file__).with_name('tabs.py'))
tabs = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tabs)

SECOND_PLATE = (511, 205)


class App(tabs.App):
    def __init__(self, args, name, theme='dark', route='lan', language='uk', printer='idle', **env):
        super().__init__(args, name)
        self.args = args
        self.env.update(SLICENV_SKIN='zed', SLICENV_FAKE_PRINTER=printer, SLICENV_FAKE_PRINT_ROUTE=route, **env)
        if printer is None:
            del self.env['SLICENV_FAKE_PRINTER']
        folder = self.home / 'c/slicenv'
        folder.mkdir(parents=True)
        (folder / 'preferences.json').write_text(json.dumps({'wizard_done': True, 'language': language, 'theme': theme}))

    def show(self, source, name='Ваза.gcode.3mf'):
        """Opens a copy with a human name and waits for its layers."""
        self.path = self.models / name
        shutil.copy(source, self.path)
        self.start(self.path, tabs=0)
        self.wait(lambda s: s['shell']['file'], 'layers of the file', 60)
        assert self.state()['shell']['layers_from'] == 'file'
        # The state is ahead of the picture: the first frame of the layers takes a moment.
        self.settle()
        time.sleep(1.5)
        return self

    def look(self, name):
        self.xdotool('mousemove', 5, 5)
        time.sleep(.6)
        path = self.shots / f'{name}.png'
        subprocess.run(['import', '-window', self.window, str(path)], env=self.env, check=True)

    def dialog(self, name):
        self.key('ctrl+p')
        assert self.modal(), 'no print dialog'
        self.look(name)

    def ready_strip(self):
        return self.state()['shell']['ready']


def one(app):
    app.show(app.args.files / 'bambu-one.gcode.3mf')
    step, text, _, on = app.ready_strip()
    assert (step, on) == ('print', True) and 'PLA' in text and ' г' in text, app.ready_strip()
    app.look('1-one-plate')
    app.dialog('2-one-plate-dialog')


def light(app):
    app.show(app.args.files / 'orca-three.gcode.3mf')
    app.click(SECOND_PLATE)
    app.wait(lambda s: s['shell']['file'] == [2, 3], 'plate 2', 60)
    app.look('4-three-plates-light')
    app.dialog('5-three-plates-dialog-light')


def plates(app):
    app.show(app.args.files / 'bambu-three.gcode.3mf')
    assert app.state()['shell']['file'] == [1, 3]
    first = app.ready_strip()[1]
    app.click(SECOND_PLATE)
    app.wait(lambda s: s['shell']['file'] == [2, 3], 'plate 2', 60)
    assert app.ready_strip()[1] != first, 'the facts are of plate 1'
    app.look('3-three-plates')
    app.dialog('6-three-plates-dialog')


def connect(app):
    app.show(app.args.files / 'bambu-three.gcode.3mf')
    app.dialog('7-connect-plate-note')


def english(app):
    app.show(app.args.files / 'orca-colours.gcode.3mf', 'Vase.gcode.3mf')
    app.dialog('15-english')


def refusal(source, shot):
    def run(app):
        app.show(app.args.files / source)
        app.dialog(shot)
    return run


def unknown_model(app):
    """The same file whose description does not name the printer."""
    source = app.args.files / 'bambu-one.gcode.3mf'
    changed = app.models / 'changed.zip'
    with zipfile.ZipFile(source) as old, zipfile.ZipFile(changed, 'w', zipfile.ZIP_DEFLATED) as new:
        for item in old.namelist():
            data = old.read(item)
            if item == 'Metadata/project_settings.config':
                data = data.replace(b'"Bambu Lab A1"', b'"Custom printer"')
            new.writestr(item, data)
    app.show(changed)
    app.dialog('11-unknown-model')


def error(app, write, name, shot):
    path = app.models / name
    cube = app.models / 'cube.stl'
    tabs.cube(cube, 20)
    write(path)
    app.start(cube)
    app.open(path)
    app.wait(lambda s: s['shell']['toasts'], 'an explanation', 30)
    app.look(shot)


def no_gcode(app):
    def write(path):
        with zipfile.ZipFile(path, 'w') as out:
            out.writestr('Metadata/slice_info.config', '<config/>')
    error(app, write, 'Ваза.gcode.3mf', '12-no-gcode')


def broken(app):
    whole = (app.args.files / 'bambu-one.gcode.3mf').read_bytes()
    error(app, lambda path: path.write_bytes(whole[:len(whole) // 2]), 'Ваза.gcode.3mf', '13-broken')


def damaged_gcode(app):
    """The archive opens, but the G-code inside does not match its checksum."""
    def write(path):
        with zipfile.ZipFile(app.args.files / 'bambu-one.gcode.3mf') as old, zipfile.ZipFile(path, 'w', zipfile.ZIP_DEFLATED) as new:
            for item in old.namelist():
                data = old.read(item)
                new.writestr(item, data[:len(data) // 2] if item.endswith('.gcode') else data)
    error(app, write, 'Ваза.gcode.3mf', '14-damaged-gcode')
    assert not app.state()['shell']['file']


def no_printer(app):
    app.show(app.args.files / 'bambu-three.gcode.3mf')
    app.dialog('16-no-printer')


def over_project(app):
    """Dropped on a project: the project stays as it was, and the file is gone from the way when leaving the page."""
    cube, path = app.models / 'cube.stl', app.models / 'Ваза.gcode.3mf'
    tabs.cube(cube, 20)
    shutil.copy(app.args.files / 'orca-one.gcode.3mf', path)
    app.start(cube)
    app.drop(path, (780, 500))
    app.wait(lambda s: s['shell']['file'], 'layers of the dropped file', 60)
    assert app.ready_strip()[0] == 'print', app.ready_strip()
    app.look('17-dropped-on-project')
    app.key('ctrl+2')
    state = app.state()['shell']
    assert state['file'] is None and state['ready'][0] != 'print' and len(state['tabs']) == 1, state


SCENARIOS = {
    'one': (one, {}),
    'plates': (plates, {}),
    'light': (light, dict(theme='light')),
    'connect': (connect, dict(route='connect')),
    'model': (refusal('orca-mini.gcode.3mf', '8-other-model'), {}),
    'nozzle': (refusal('bambu-nozzle.gcode.3mf', '9-other-nozzle'), {}),
    'colours': (refusal('bambu-colours.gcode.3mf', '10-several-filaments'), {}),
    'unknown': (unknown_model, {}),
    'no-gcode': (no_gcode, {}),
    'broken': (broken, {}),
    'damaged': (damaged_gcode, {}),
    'english': (english, dict(language='en', theme='light')),
    'no-printer': (no_printer, dict(printer=None)),
    'project': (over_project, {}),
}


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--binary', type=Path, required=True)
    p.add_argument('--files', type=Path, required=True)
    p.add_argument('--output', type=Path, required=True)
    p.add_argument('--only', default='')
    p.add_argument('--jobs', type=int, default=3)
    args = p.parse_args()
    args.engine = None
    args.files, args.output = args.files.resolve(), args.output.resolve()
    args.output.mkdir(parents=True, exist_ok=True)

    def run(name):
        check, options = SCENARIOS[name]
        app = App(args, name, **options)
        try:
            check(app)
            return name, None
        except Exception:
            try:
                app.look(f'failed-{name}')
            except Exception:
                pass
            return name, traceback.format_exc()
        finally:
            app.stop()

    names = [n for n in SCENARIOS if not args.only or n in args.only.split(',')]
    with ThreadPoolExecutor(args.jobs) as pool:
        results = list(pool.map(run, names))
    for name, problem in results:
        print(f'{"FAIL" if problem else "ok":4} {name}' + (f'\n{problem}' if problem else ''))
    return int(any(problem for _, problem in results))


if __name__ == '__main__':
    sys.exit(main())
