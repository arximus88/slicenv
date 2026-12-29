#!/usr/bin/env python3
"""Layer and move sliders of «Перегляд»: what they show at rest, under the pointer and always.

  python3 -I crates/app/verification/strips.py --binary target/release/slicenv --gcode plate_1.gcode --output /tmp/strips

Built on tabs.py from the same folder: own Xvfb, private D-Bus, temporary HOME/XDG_*, no network, no printers. The G-code
is any sliced plate with `; layer num` marks and at least 60 layers; two filament changes are written into a copy.
Every scenario leaves screenshots to look at; the checks cover the state of the sliders and that nothing under them moves.
About a minute.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import importlib.util
import json
from pathlib import Path
import re
import sys
import time
import traceback

spec = importlib.util.spec_from_file_location('tabs', Path(__file__).with_name('tabs.py'))
tabs = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tabs)

ALL = ['layer_value', 'layer_times', 'layer_marks', 'slow_layers', 'move_value', 'line_types', 'speed']


def two_colours(source, target):
    """A copy that changes the filament at 40 % and back at 70 % of the layers."""
    lines = source.read_text(errors='replace').splitlines(keepends=True)
    starts = [i for i, line in enumerate(lines) if line.startswith('; layer num')]
    assert len(starts) >= 60, 'too few layers'
    for share, tool in ((.7, 0), (.4, 1)):
        at = starts[int(len(starts) * share)]
        lines[at + 1:at + 1] = [f'T{tool}\n']
    text = [('; filament_colour = #E8702A;#2F7DD1\n' if line.startswith('; filament_colour =') else line) for line in lines]
    target.write_text(''.join(text))


class App(tabs.App):
    def __init__(self, args, name, size=(1560, 940), skin='zed', **preferences):
        super().__init__(args, name)
        self.size = size
        self.screen = '{}x{}'.format(max(1600, size[0] + 80), max(1000, size[1] + 60))
        self.env.update(SLICENV_SKIN=skin, SLICENV_FAKE_PRINTER='1', SLICENV_PROFILE='1', SLICENV_PROFILE_ALL='1')
        folder = self.home / 'c/slicenv'
        folder.mkdir(parents=True)
        self.preferences = folder / 'preferences.json'
        self.preferences.write_text(json.dumps({'wizard_done': True, 'language': 'uk', 'theme': 'dark', **preferences}))
        self.gcode = args.gcode
        self.shift = 0

    def begin(self, *files):
        self.start(*files, tabs=0)
        self.xdotool('windowsize', '--sync', self.window, *self.size)
        self.xdotool('windowmove', self.window, 0, 0)
        self.wait(lambda s: s['shell']['layers_from'], 'layers')
        self.settle(.5)
        return self

    def point(self, x, y, settle=.6):
        """The pointer at a point of the window; it cannot go past x=1279, so the window moves."""
        shift = min(0, 1200 - int(x))
        if shift != self.shift:
            self.xdotool('windowmove', self.window, shift, 0)
            self.shift = shift
        self.xdotool('mousemove', int(x) + shift, int(y))
        self.settle(settle)

    def scene_box(self):
        return self.state()['viewport']

    def layer_x(self):
        x, _, w, _ = self.scene_box()
        return x + w - 26

    def layer_y(self, share):
        """0 is the lowest layer."""
        _, y, _, h = self.scene_box()
        top, bottom = y + 56 + 15, y + h - 132 - 15
        return bottom + (top - bottom) * share

    def move_y(self):
        _, y, _, h = self.scene_box()
        return y + h - 12 - 19

    def move_x(self, share):
        x, _, w, _ = self.scene_box()
        left, right = x + 12 + 9 + 38, x + w - 48 - 9 - 142
        return left + (right - left) * share

    def drag(self, start, end, release=True):
        self.point(*start, .1)
        self.xdotool('mousedown', 1)
        steps = 12
        for i in range(1, steps + 1):
            x, y = (a + (b - a) * i / steps for a, b in zip(start, end))
            self.xdotool('mousemove', int(x) + self.shift, int(y))
            time.sleep(.03)
        if release:
            self.xdotool('mouseup', 1)
        self.settle(.3)

    def away(self):
        x, y, w, h = self.scene_box()
        self.point(x + w * .4, y + h * .5, .8)

    def strips(self):
        return self.state()['shell']['strips']

    def look(self, name):
        self.xdotool('windowmove', self.window, 0, 0)
        self.shift = 0
        path = self.shots / f'{self.name}-{name}.png'
        tabs.subprocess.run(['import', '-window', self.window, str(path)], env=self.env, check=True)
        return path

    def saved(self):
        return json.loads(self.preferences.read_text()).get('strip_blocks', [])


def rest_and_hover(app):
    """The pointer opens a slider after a moment and closes it later; dragging keeps it open anywhere."""
    app.begin(app.gcode)
    app.away()
    assert app.strips()['open'] == [False, False]
    app.look('rest')
    app.point(app.layer_x(), app.layer_y(.5))
    assert app.strips()['open'] == [True, False]
    app.look('hover-top')
    app.drag((app.layer_x(), app.layer_y(1)), (app.layer_x() - 300, app.layer_y(.62)), release=False)
    layers = app.state()['layers']
    assert app.strips()['open'][0], 'closed while dragged'
    app.settle(.8)
    assert app.strips()['open'][0], 'closed while dragged and still'
    app.look('drag-layers')
    app.xdotool('mouseup', 1)
    app.settle(.8)
    assert not app.strips()['open'][0], 'open after the drag ended elsewhere'
    app.drag((app.move_x(1), app.move_y()), (app.move_x(.55), app.move_y()), release=False)
    assert app.strips()['open'] == [False, True] and app.state()['layers'] == layers
    app.look('drag-moves')
    app.xdotool('mouseup', 1)
    app.away()
    assert app.strips()['open'] == [False, False]
    app.look('rest-inside-layer')
    # A pointer that only crosses the slider opens nothing.
    seen = len(app.log.read_text(errors='replace'))
    app.point(app.layer_x(), app.layer_y(.3), 0)
    app.away()
    assert '"open":[true' not in app.log.read_text(errors='replace')[seen:], 'blinked'


def menu(app):
    """The menu works with the mouse and with the keyboard, and its choice survives a restart."""
    app.begin(app.gcode)
    app.away()
    app.key('m')
    assert app.strips()['menu'] == 0
    app.look('open')
    layers = app.state()['layers']
    app.key('Return', 'Down', 'space')
    assert app.state()['layers'] == layers, 'the arrow went to the layers'
    assert app.saved() == ALL[:2], app.saved()
    app.key('Up', 'Up')
    app.look('keyboard')
    app.key('Return')
    assert app.saved() == [] and app.strips()['menu'] == 7
    app.key('Escape')
    assert app.strips()['menu'] is None
    app.key('Up', 'Down')
    # The same by the mouse: the button opens, a row toggles without closing, the button closes.
    x, _, w, _ = app.scene_box()
    button = (x + w - 48 - 9 - 12, app.move_y())

    def press(at):
        app.point(*at, .3)
        app.xdotool('click', 1)
        app.settle(.4)
    press(button)
    app.look('mouse')
    for up in (57, 83, 109):
        press((button[0] - 150, button[1] - 18 - up))
    assert app.strips()['open'] == [False, False] and len(app.saved()) == 3, app.saved()
    chosen = app.saved()
    press(button)
    assert not app.settle()['shell']['strips']['menu'], 'the button did not close the menu'
    app.away()
    app.look('pinned')
    app.xdotool('key', 'ctrl+q')
    app.exits()
    app.launch(app.gcode)
    app.wait(lambda s: s['shell']['layers_from'], 'layers', 60)
    app.focus()
    assert app.state()['shell']['strip_blocks'] == chosen


def everything(app):
    """All blocks always on."""
    app.begin(app.gcode)
    app.away()
    app.look('top')
    app.drag((app.layer_x(), app.layer_y(1)), (app.layer_x(), app.layer_y(.55)))
    app.drag((app.move_x(1), app.move_y()), (app.move_x(.4), app.move_y()))
    app.away()
    app.look('middle')


def keyboard(app):
    """Arrows show the values for a moment."""
    app.begin(app.gcode)
    app.away()
    seen = len(app.log.read_text(errors='replace'))
    app.key('shift+Down')
    # From the log: on a busy machine the moment is over before the state settles.
    assert '"open":[true,false]' in app.log.read_text(errors='replace')[seen:], 'the arrow showed nothing'
    app.key('shift+Left')
    app.look('arrows')
    app.settle(2.)
    assert app.strips()['open'] == [False, False]


def photo(app):
    """The same sliders over the rendered picture."""
    app.begin(app.gcode)
    x, y, w, _ = app.scene_box()
    app.point(x + w * .5 - 95, y + 71, .3)
    app.xdotool('click', 1)
    app.wait(lambda s: s['shell']['photo'], 'photo')
    app.drag((app.layer_x(), app.layer_y(1)), (app.layer_x(), app.layer_y(.6)), release=False)
    app.settle(2.)
    app.look('drag')
    app.xdotool('mouseup', 1)


def dragging_speed(app):
    """Time of a frame while the layers are dragged with every block on."""
    app.begin(app.gcode)
    seen = len(app.log.read_text(errors='replace'))
    for end in (.1, .9, .3):
        app.drag((app.layer_x(), app.layer_y(1 if end == .1 else .5)), (app.layer_x(), app.layer_y(end)))
    text = app.log.read_text(errors='replace')[seen:]
    for name in ('Workspace::render', 'viewport::frame', 'preview::strips', 'preview::strip_histogram', 'preview::layer_makeup'):
        found = sorted(float(m) for m in re.findall(rf'SLICENV_PROFILE {name} ([\d.]+)ms', text))
        if found:
            print(f'{app.name}: {name}: n {len(found)}, median {found[len(found) // 2]:.2f} ms, max {found[-1]:.2f} ms')


def scenarios(args):
    every = {'strip_blocks': ALL}
    out = [
        (rest_and_hover, 'hover-1280', dict(size=(1280, 800))),
        (rest_and_hover, 'hover-1920', dict(size=(1920, 1080), skin='gnome')),
        (rest_and_hover, 'hover-light', dict(size=(1280, 800), theme='light', skin='gnome')),
        (rest_and_hover, 'narrow', dict(size=(960, 700))),
        (menu, 'menu', dict(size=(1280, 800))),
        (everything, 'all-1280', dict(size=(1280, 800), **every)),
        (everything, 'all-1920', dict(size=(1920, 1080), skin='gnome', **every)),
        (everything, 'all-light-en', dict(size=(1280, 800), theme='light', language='en', **every)),
        (everything, 'all-narrow', dict(size=(960, 700), skin='gnome', **every)),
        (photo, 'photo', dict(size=(1280, 800))),
        (keyboard, 'keyboard', dict(size=(1280, 800), language='en')),
        (dragging_speed, 'speed', dict(size=(1280, 800), **every)),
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
    p.add_argument('--gcode', type=Path, required=True)
    p.add_argument('--output', type=Path, required=True)
    p.add_argument('--only', default='')
    p.add_argument('--raw', action='store_true', help='open the G-code as it is, without filament changes')
    p.add_argument('--jobs', type=int, default=4)
    args = p.parse_args()
    args.engine = None
    args.output = args.output.resolve()
    args.output.mkdir(parents=True, exist_ok=True)
    if not args.raw:
        copy = args.output / 'plate_1.gcode'
        two_colours(args.gcode, copy)
        args.gcode = copy
    args.gcode = args.gcode.resolve()
    with ThreadPoolExecutor(args.jobs) as pool:
        results = list(pool.map(lambda s: run(s, args), scenarios(args)))
    for name, error in results:
        print(f'{"FAIL" if error else "ok  "} {name}' + (f': {error}' if error else ''))
    failed = sum(1 for _, error in results if error)
    print(f'passed {len(results) - failed}, failed {failed}')
    return 1 if failed else 0


if __name__ == '__main__':
    sys.exit(main())
