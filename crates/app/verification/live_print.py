#!/usr/bin/env python3
"""The model of the current print on «Пристрій»: grows with the layer, waits on pause, disappears at the end.

  python3 -I crates/app/verification/live_print.py --binary target/release/slicenv --seed target/release/examples/seed \
      --file plate.gcode.3mf --output /tmp/live

Built on tabs.py from the same folder: own Xvfb, private D-Bus, temporary HOME/XDG_*, no network. The printer is the fake one
(SLICENV_FAKE_PRINTER=print): it "prints" the file that `seed` put in the temporary journal. --file is any sliced
`.gcode.3mf` with plate 1 and at least 40 layers. Scenarios run side by side, about a minute in total; every one leaves
screenshots. --measure adds CPU, memory and frame counts of --file (alone, on a quiet machine).
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import traceback

spec = importlib.util.spec_from_file_location('tabs', Path(__file__).with_name('tabs.py'))
tabs = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tabs)


class App(tabs.App):
    def __init__(self, args, name, script='speed=1', size=(1560, 940), skin='zed', printer='print', **preferences):
        super().__init__(args, name)
        self.size, self.args = size, args
        self.screen = '{}x{}'.format(max(1600, size[0] + 80), max(1000, size[1] + 60))
        self.env.update(SLICENV_SKIN=skin, SLICENV_FAKE_PRINTER=printer, SLICENV_FAKE_PRINT=script,
                        SLICENV_PROFILE='1', SLICENV_PROFILE_ALL='1')
        folder = self.home / 'c/slicenv'
        folder.mkdir(parents=True)
        (folder / 'preferences.json').write_text(
            json.dumps({'wizard_done': True, 'language': 'uk', 'theme': 'dark', 'device_model': True, **preferences}))

    def begin(self):
        subprocess.run([str(self.args.seed.resolve()), 'TEST00000000', 'Wave_plate_1', 'Wave', '1',
                        str(self.args.file.resolve())], env=self.env, check=True, stdout=subprocess.DEVNULL)
        self.cube = self.models / 'cube.stl'
        tabs.cube(self.cube, 20)
        self.start(self.cube)
        self.xdotool('windowsize', '--sync', self.window, *self.size)
        self.xdotool('windowmove', self.window, 0, 0)
        self.key('ctrl+4')
        return self

    def settle(self, quiet=.35):
        """The model moves every second, so the state never stops changing: a plain wait."""
        time.sleep(quiet * 1.5)
        return self.state()

    def live(self):
        return self.state()['shell']['live']

    def ready(self, timeout=60):
        self.wait(lambda s: s['shell']['live']['scene'] == 'ready' and s['shell']['live']['until'] is not None, 'model', timeout)
        time.sleep(1)

    def until_live(self, check, what, timeout=30):
        self.wait(lambda s: check(s['shell']['live']), what, timeout)

    def look(self, name):
        self.xdotool('mousemove', 5, 5)
        time.sleep(.4)
        path = self.shots / f'{self.name}-{name}.png'
        subprocess.run(['import', '-window', self.window, str(path)], env=self.env, check=True)

    def frames(self):
        return self.log.read_text(errors='replace').count('SLICENV_PROFILE live::frame ')

    def scene_centre(self):
        x, y, w, h = self.live()['area']
        return x + w / 2, y + h / 2


def growth(app):
    """Empty bed, then layers; inside a layer it moves forward only and never past the printer."""
    app.begin()
    app.until_live(lambda l: l['layer'] == 0 and l['scene'] == 'ready', 'empty bed')
    app.look('0-before-first-layer')
    app.until_live(lambda l: (l['layer'] or 0) >= 1, 'first layer')
    seen = []
    for _ in range(12):
        seen.append((app.live()['layer'], app.live()['until']))
        time.sleep(1)
    assert seen == sorted(seen), seen
    assert len({u for _, u in seen}) > 4, seen
    app.look('1-growing')


def pause(app):
    app.begin()
    app.ready()
    app.until_live(lambda l: l['layer'] == 23, 'pause layer', 40)
    time.sleep(1.5)
    held, frames = app.live()['until'], app.frames()
    time.sleep(4)
    assert app.live()['until'] == held and app.frames() == frames, 'moved on pause'
    app.look('paused')


def finish(app):
    app.begin()
    app.ready()
    app.until_live(lambda l: not l['offered'] and l['scene'] == 'none', 'model gone after the end', 60)
    app.look('gone')


def failure(app):
    finish(app)


def restart(app):
    """A second start in the middle of the print: the right layer at once."""
    app.begin()
    app.ready()
    layer = app.live()['layer']
    assert layer >= 30, layer
    app.look('model')


def foreign(app):
    """A print Slicenv knows nothing about: the page has no model at all."""
    app.begin()
    time.sleep(4)
    live = app.live()
    assert not live['offered'] and live['scene'] == 'none', live
    app.look('page')


def other_layers(app):
    foreign(app)


def pages(app):
    """Preview and the device page do not touch each other; another page draws no frames."""
    app.begin()
    app.ready()
    x, y = app.scene_centre()
    before = app.live()['camera']
    app.xdotool('mousemove', int(x), int(y), 'mousedown', 1)
    for i in range(1, 9):
        app.xdotool('mousemove', int(x) + i * 12, int(y) + i * 4)
        time.sleep(.03)
    app.xdotool('mouseup', 1)
    time.sleep(.5)
    turned = app.live()['camera']
    assert turned[0] != before[0] and abs(turned[2] - before[2]) < 30, (before, turned)
    app.xdotool('click', 4, 'click', 4, 'click', 4)
    time.sleep(.5)
    closer = app.live()['camera']
    assert closer[2] < turned[2], (turned, closer)
    app.look('1-turned')
    app.key('ctrl+3')
    time.sleep(1)
    frames = app.frames()
    time.sleep(4)
    assert app.frames() == frames, 'frames on another page'
    app.look('2-preview')
    app.key('ctrl+2')
    time.sleep(1)
    main = app.state()['camera']
    app.key('ctrl+4')
    time.sleep(1.5)
    live = app.live()
    assert live['scene'] == 'ready' and live['camera'] == closer, live
    assert app.state()['camera'] == main, 'the device page moved the main camera'
    app.look('3-back')


def switch(app):
    """One card with two tabs; the camera is first and nothing is read until the model is chosen."""
    app.begin()
    app.until_live(lambda l: l['offered'], 'offer')
    time.sleep(1.5)
    live = app.live()
    assert not live['model_tab'] and live['scene'] == 'none', live
    app.look('1-camera')
    app.click(app.args.switch)
    app.ready()
    app.look('2-model')


SCENARIOS = {
    'growth': (growth, dict(script='speed=2')),
    'pause': (pause, dict(script='speed=40,from=20,pause=23')),
    'finish': (finish, dict(script='speed=100')),
    'failure': (failure, dict(script='speed=30,from=20,fail=40')),
    'restart': (restart, dict(script='from=30')),
    'foreign': (foreign, dict(printer='1')),
    'other-layers': (other_layers, dict(script='from=30,layers=9999')),
    'pages': (pages, dict(script='from=40')),
    'switch': (switch, dict(script='from=40', size=(1080, 760), device_model=False)),
    'light': (restart, dict(script='from=60', theme='light')),
    'gnome-dark': (restart, dict(script='from=60', skin='gnome')),
    'gnome-light': (restart, dict(script='from=60', skin='gnome', theme='light')),
    'english': (restart, dict(script='from=60', language='en')),
}


def cpu(pid):
    fields = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf('SC_CLK_TCK')


def memory(pid):
    """Resident memory and GPU buffers of the process, MB."""
    rss = next(int(l.split()[1]) for l in Path(f'/proc/{pid}/status').read_text().splitlines() if l.startswith('VmRSS'))
    clients = {}
    for info in Path(f'/proc/{pid}/fdinfo').iterdir():
        try:
            lines = dict(l.split(':', 1) for l in info.read_text().splitlines() if ':' in l)
        except OSError:
            continue
        if 'drm-client-id' in lines:
            clients[lines['drm-client-id']] = sum(
                int(v.split()[0]) for k, v in lines.items() if k in ('drm-memory-vram', 'drm-memory-gtt'))
    return rss // 1024, sum(clients.values()) // 1024


def gpu_busy(pid):
    """GPU time of the process, s."""
    clients = {}
    for info in Path(f'/proc/{pid}/fdinfo').iterdir():
        try:
            lines = dict(l.split(':', 1) for l in info.read_text().splitlines() if ':' in l)
        except OSError:
            continue
        if 'drm-client-id' in lines:
            clients[lines['drm-client-id']] = sum(int(v.split()[0]) for k, v in lines.items() if k.startswith('drm-engine-') and 'ns' in v)
    return sum(clients.values()) / 1e9


def peak(pid):
    """The largest resident memory of the process so far, MB."""
    return next(int(l.split()[1]) for l in Path(f'/proc/{pid}/status').read_text().splitlines() if l.startswith('VmHWM')) // 1024


def without_model(args):
    """The same page and window without a model: the cost that is not the model's."""
    app = App(args, 'measure-base', printer='1')
    try:
        app.begin()
        time.sleep(4)
        pid = app.app.pid
        start, at, before = memory(pid), time.monotonic(), cpu(pid)
        time.sleep(8)
        return start, peak(pid), round((cpu(pid) - before) / (time.monotonic() - at) * 100, 1)
    finally:
        app.stop()


def measure(args):
    base = without_model(args)
    print(f'without a model    RSS, GPU MB {base[0]}, peak RSS {base[1]}, CPU {base[2]} %')
    app = App(args, 'measure', f'from={args.measure}')
    try:
        app.begin()
        pid = app.app.pid
        if app.live()['scene'] in ('none', 'reading'):
            app.until_live(lambda l: l['scene'] in ('ready', 'large'), 'model', 180)
        if app.live()['scene'] == 'large':
            app.look('large')
            app.click(args.show)
        app.ready(180)
        time.sleep(4)
        rows = {'model': f'RSS, GPU MB {memory(pid)}, peak RSS {peak(pid)}'}

        def span(name, seconds=8):
            c, g, f, at = cpu(pid), gpu_busy(pid), app.frames(), time.monotonic()
            time.sleep(seconds)
            took = time.monotonic() - at
            rows[name] = dict(cpu_percent=round((cpu(pid) - c) / took * 100, 1), gpu_percent=round((gpu_busy(pid) - g) / took * 100, 1),
                              frames_per_s=round((app.frames() - f) / took, 2))
        span('printing')
        app.look('model')
        x, y = map(int, app.scene_centre())
        app.xdotool('mousemove', x, y, 'mousedown', 1)
        c, g, f, at = cpu(pid), gpu_busy(pid), app.frames(), time.monotonic()
        for i in range(150):
            app.xdotool('mousemove', x + i % 100, y + i % 30)
            time.sleep(.016)
        took = time.monotonic() - at
        app.xdotool('mouseup', 1)
        rows['orbit'] = dict(cpu_percent=round((cpu(pid) - c) / took * 100, 1), gpu_percent=round((gpu_busy(pid) - g) / took * 100, 1),
                             frames_per_s=round((app.frames() - f) / took, 1))
        app.key('ctrl+2')
        time.sleep(1)
        span('other page')
        if args.released:
            time.sleep(185)
            rows['3 minutes later'] = f'RSS, GPU MB {memory(pid)}, scene {app.live()["scene"]}'
        text = app.log.read_text(errors='replace').splitlines()
        for name in ('live::load', 'viewer::gpu_frame'):
            values = sorted(float(l.split()[2][:-2]) for l in text if l.startswith(f'SLICENV_PROFILE {name} '))
            rows[name] = f'n={len(values)} p50={values[len(values) // 2]:.1f} max={values[-1]:.1f} ms' if values else None
        for name, row in rows.items():
            print(f'{name:18} {row}')
    finally:
        app.stop()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--binary', type=Path, required=True)
    p.add_argument('--seed', type=Path, required=True)
    p.add_argument('--file', type=Path, required=True)
    p.add_argument('--output', type=Path, required=True)
    p.add_argument('--only', default='')
    p.add_argument('--jobs', type=int, default=4)
    p.add_argument('--measure', type=int, metavar='LAYER', help='measure from this layer instead of the scenarios')
    p.add_argument('--released', action='store_true', help='with --measure: also wait 3 minutes for the memory to be released')
    p.add_argument('--switch', default=(425, 280),
                   type=lambda v: tuple(map(int, v.split(','))), help='x,y of «Модель» in the narrow window')
    p.add_argument('--show', default=(970, 540), type=lambda v: tuple(map(int, v.split(','))), help='x,y of «Показати модель» for a large file')
    args = p.parse_args()
    args.engine = None
    args.output = args.output.resolve()
    args.output.mkdir(parents=True, exist_ok=True)
    if args.measure is not None:
        return measure(args)
    names = [n for n in SCENARIOS if not args.only or n in args.only.split(',')]

    def run(name):
        check, options = SCENARIOS[name]
        app = App(args, name, **options)
        try:
            check(app)
            return name, None
        except Exception:
            return name, traceback.format_exc()[-900:]
        finally:
            app.stop()
    with ThreadPoolExecutor(args.jobs) as pool:
        results = list(pool.map(run, names))
    for name, error in results:
        print(f'{"FAIL" if error else "ok  "} {name}')
        if error:
            print(error)
    sys.exit(any(e for _, e in results))


if __name__ == '__main__':
    main()
