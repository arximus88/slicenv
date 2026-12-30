#!/usr/bin/env python3
"""View modes of the scene: x-ray and no perspective on «Підготовка» and «Перегляд».

  cargo run --release -p viewer --example views -- sample /tmp/sample.3mf
  python3 -I crates/app/verification/views.py --binary target/release/slicenv --model /tmp/sample.3mf \\
      --gcode plate_1.gcode --output /tmp/views

Built on strips.py from the same folder: own Xvfb, private D-Bus, temporary HOME/XDG_*, no network, no printers. The model
is the sample with a cavity, a modifier and overlapping parts; the G-code is the same sample sliced with supports.
Every scenario leaves screenshots to look at. About a minute.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import importlib.util
from pathlib import Path
import sys
import traceback

spec = importlib.util.spec_from_file_location('strips', Path(__file__).with_name('strips.py'))
strips = importlib.util.module_from_spec(spec)
spec.loader.exec_module(strips)
tabs = strips.tabs


class App(strips.App):
    def button(self, order):
        """A button under the navigation cube of «Підготовка», counted from the last one."""
        x, y, w, _ = self.scene_box()
        return x + w - 12 - 6 - 12 - order * 26, y + 48 + 154 - 12

    def press(self, order):
        self.point(*self.button(order))
        self.xdotool('click', 1)
        self.settle(.4)

    def model(self):
        self.start(self.args.model, tabs=0)
        self.xdotool('windowsize', '--sync', self.window, *self.size)
        self.xdotool('windowmove', self.window, 0, 0)
        self.wait(lambda s: s['page'] == 'prepare' and s['boolean_ready'], 'model')
        self.settle(.5)
        self.key('z')
        return self


def same(a, b):
    """Differing pixels of two screenshots."""
    out = tabs.subprocess.run(['compare', '-metric', 'AE', str(a), str(b), 'null:'], capture_output=True, text=True)
    return float(out.stderr.split()[0])


def prepare_xray(app):
    app.model()
    app.away()
    before = app.look('off')
    app.key('x')
    assert app.state()['xray'], 'X does not turn the x-ray on'
    on = app.look('on')
    assert same(before, on) > 2000, 'the x-ray changes nothing'
    app.press(3)
    assert not app.state()['xray'], 'the button does not turn the x-ray off'
    app.away()
    assert same(before, app.look('off-again')) < 50, 'the usual view did not come back'


def preview_xray(app):
    app.begin(app.gcode)
    app.key('z')
    app.away()
    before = app.look('off')
    app.key('x')
    assert app.state()['xray']
    on = app.look('on')
    assert same(before, on) > 2000, 'the x-ray changes nothing'
    x, y, w, _ = app.scene_box()
    app.point(x + w * .5 - 95, y + 71, .3)
    app.xdotool('click', 1)
    app.wait(lambda s: s['shell']['photo'], 'photo')
    app.settle(2.)
    app.away()
    app.look('photo')
    app.key('x')
    assert app.state()['xray'], 'X acts in «Фото»'


def flat(app):
    return app.state()['orthographic']


def prepare_flat(app):
    """The choice is kept, the scale at the point of rotation stays, standard views show one side."""
    app.model()
    app.away()
    before = app.look('perspective')
    app.key('p')
    assert flat(app), 'P does not turn the perspective off'
    assert app.preferences.exists() and strips.json.loads(app.preferences.read_text())['orthographic'], 'not saved'
    assert same(before, app.look('flat')) > 2000, 'the picture is the same'
    for key, name in (('3', 'front'), ('1', 'top')):
        app.key(key)
        app.settle(.5)
        app.look(name)
    # The part is picked where it is seen: the bottom of the scene shows its middle.
    x, y, w, h = app.scene_box()
    app.point(x + w * .5, y + h * .5)
    app.xdotool('click', 1)
    app.wait(lambda s: s['selected'], 'the part under the pointer')
    app.key('m')
    app.look('gizmo')
    app.key('Escape')
    app.key('0')
    app.press(2)
    assert not flat(app), 'the button does not bring the perspective back'


def zoom_flat(app):
    """The wheel keeps the point under the pointer: in and back out is the same picture."""
    app.model()
    app.key('p')
    x, y, w, h = app.scene_box()
    app.point(x + w * .45, y + h * .55)
    before = app.look('zoom-start')
    app.point(x + w * .45, y + h * .55)
    start = app.state()['camera'][2]
    for button in (4, 4, 4):
        app.xdotool('click', button)
    app.settle(.5)
    assert app.state()['camera'][2] < start * .9, 'the wheel does not zoom'
    app.look('zoom-in')
    app.point(x + w * .45, y + h * .55)
    for button in (5, 5, 5):
        app.xdotool('click', button)
    app.settle(.5)
    assert abs(app.state()['camera'][2] - start) < start * .01
    assert same(before, app.look('zoom-back')) < 1500, 'zooming in and out moved the scene'


def preview_flat(app):
    """«Фото» has perspective, and the choice returns after it."""
    app.begin(app.gcode)
    assert flat(app), 'the saved choice is not used'
    app.key('3')
    app.away()
    app.look('front')
    app.key('1')
    app.key('x')
    app.away()
    app.look('top-xray')
    x, y, w, _ = app.scene_box()
    app.point(x + w * .5 - 95, y + 71, .3)
    app.xdotool('click', 1)
    app.wait(lambda s: s['shell']['photo'] and not s['orthographic'], 'perspective in «Фото»')
    app.settle(2.)
    app.look('photo')
    app.point(x + w * .5 - 185, y + 71, .3)
    app.xdotool('click', 1)
    app.wait(lambda s: not s['shell']['photo'] and s['orthographic'], 'no perspective after «Фото»')


def scenarios(args):
    light = dict(theme='light', skin='gnome')
    out = [
        (prepare_xray, 'prepare-xray', {}),
        (prepare_xray, 'prepare-xray-light', light),
        (preview_xray, 'preview-xray', {}),
        (preview_xray, 'preview-xray-light', dict(language='en', **light)),
        (prepare_flat, 'prepare-flat', {}),
        (prepare_flat, 'prepare-flat-light', light),
        (zoom_flat, 'zoom-flat', {}),
        (preview_flat, 'preview-flat', dict(orthographic=True)),
    ]
    only = set(filter(None, args.only.split(',')))
    return [s for s in out if not only or s[1] in only]


def run(item, args):
    scenario, name, options = item
    app = App(args, name, size=(1280, 800), **options)
    app.args = args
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
    p.add_argument('--model', type=Path, required=True)
    p.add_argument('--gcode', type=Path, required=True)
    p.add_argument('--output', type=Path, required=True)
    p.add_argument('--only', default='')
    p.add_argument('--jobs', type=int, default=4)
    args = p.parse_args()
    args.engine = None
    args.output = args.output.resolve()
    args.output.mkdir(parents=True, exist_ok=True)
    args.gcode, args.model = args.gcode.resolve(), args.model.resolve()
    with ThreadPoolExecutor(args.jobs) as pool:
        results = list(pool.map(lambda s: run(s, args), scenarios(args)))
    for name, error in results:
        print(f'{"FAIL" if error else "ok  "} {name}' + (f': {error}' if error else ''))
    failed = sum(1 for _, error in results if error)
    print(f'passed {len(results) - failed}, failed {failed}')
    return 1 if failed else 0


if __name__ == '__main__':
    sys.exit(main())
