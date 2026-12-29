#!/usr/bin/env python3
"""Tabs, dialogs and several projects: nothing may land in, or be lost from, the wrong project.

  python3 -I crates/app/verification/tabs.py --binary target/debug/slicenv --output /tmp/tabs

Self-contained: every scenario starts its own Xvfb, private D-Bus and app with temporary
HOME/XDG_*, generates its models and stops only the processes it started. --engine <AppRun>
(Bambu Studio) adds the scenarios that need profiles; without it they are reported as skipped.
--only name,name runs some of them. The file dialog is answered by a fake
org.freedesktop.portal.Desktop from this same file, so "Save as" really goes through the portal.
A second launch of the binary with a file stands for "another project opened meanwhile" (file
manager, AI agent): it reaches the window through the single-instance socket.

Needs Xvfb, xdotool, dbus-daemon, ImageMagick, python3 with dbus, gi and Xlib. Coordinates are
for the 1560x940 window the app opens on the 1600x1000 screen the script creates. No printers, no cloud, no network.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time
import traceback
import zipfile

# Inside the 1560x940 window.
DISCARD, SAVE, CONFIRM = (826, 181), (945, 181), (943, 177)
CLOSE_CROSS = (996, 90)
EXIT_DISCARD, EXIT_SAVE = (826, 240), (945, 240)
TOOL_X, DOCK_X, DOCK_Y = (418, 183), (68, 811), (198, 811)
LAYER_HEIGHT, BED = (1428, 456), (1428, 174)

BUS_CONFIG = """<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:path={0}/bus</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/>
<allow own="*"/></policy></busconfig>"""


def portal(folder):
    """SaveFile answers with the path written to <folder>/answer (empty: cancelled); <folder>/asked marks the request."""
    import dbus
    import dbus.service
    from dbus.mainloop.glib import DBusGMainLoop
    from gi.repository import GLib
    DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()

    class Request(dbus.service.Object):
        @dbus.service.signal('org.freedesktop.portal.Request', signature='ua{sv}')
        def Response(self, code, results):
            pass

    class Desktop(dbus.service.Object):
        @dbus.service.method('org.freedesktop.portal.FileChooser', in_signature='ssa{sv}',
                             out_signature='o', sender_keyword='sender')
        def SaveFile(self, _parent, _title, options, sender=None):
            path = '/org/freedesktop/portal/desktop/request/{}/{}'.format(
                sender[1:].replace('.', '_'), options['handle_token'])
            request = Request(bus, path)

            def poll():
                answer = folder / 'answer'
                if not answer.exists():
                    return True
                path = answer.read_text()
                answer.unlink()
                if path:
                    request.Response(dbus.UInt32(0), {'uris': dbus.Array([Path(path).as_uri()], signature='s')})
                else:
                    request.Response(dbus.UInt32(1), dbus.Dictionary({}, signature='sv'))
                return False
            (folder / 'asked').touch()
            GLib.timeout_add(30, poll)
            return dbus.ObjectPath(path)

        @dbus.service.method('org.freedesktop.DBus.Properties', in_signature='ss', out_signature='v')
        def Get(self, _interface, name):
            if name != 'version':
                raise dbus.exceptions.DBusException('unknown property')
            return dbus.UInt32(4)

    name = dbus.service.BusName('org.freedesktop.portal.Desktop', bus)
    desktop = Desktop(bus, '/org/freedesktop/portal/desktop')
    (folder / 'ready').touch()
    GLib.MainLoop().run()
    del name, desktop


def cube(path, size):
    v = [(x, y, z) for z in (0, size) for y in (0, size) for x in (0, size)]
    quads = [(0, 2, 3, 1), (4, 5, 7, 6), (0, 1, 5, 4), (2, 6, 7, 3), (0, 4, 6, 2), (1, 3, 7, 5)]
    faces = [t for a, b, c, d in quads for t in ((a, b, c), (a, c, d))]
    with path.open('wb') as out:
        out.write(b'\0' * 80 + struct.pack('<I', len(faces)))
        for face in faces:
            out.write(struct.pack('<12fH', 0, 0, 0, *[k for i in face for k in v[i]], 0))


def two_plates(path, side):
    """3MF with a heavy sheet on each of two plates: thumbnails take long enough to walk away."""
    points = ''.join(f'<vertex x="{x * 80 / side:.3f}" y="{y * 80 / side:.3f}" z="{(x * y) % 7 / 2}"/>'
                     for y in range(side + 1) for x in range(side + 1))
    n = side + 1
    faces = ''.join(
        f'<triangle v1="{y * n + x}" v2="{y * n + x + 1}" v3="{y * n + n + x}"/>'
        f'<triangle v1="{y * n + x + 1}" v2="{y * n + n + x + 1}" v3="{y * n + n + x}"/>'
        for y in range(side) for x in range(side))
    mesh = f'<mesh><vertices>{points}</vertices><triangles>{faces}</triangles></mesh>'
    objects = ''.join(f'<object id="{i}" type="model">{mesh}</object>' for i in (1, 2))
    model = ('<?xml version="1.0" encoding="UTF-8"?><model unit="millimeter" '
             'xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>'
             f'{objects}</resources><build><item objectid="1" transform="1 0 0 0 1 0 0 0 1 80 80 0"/>'
             '<item objectid="2" transform="1 0 0 0 1 0 0 0 1 387 80 0"/></build></model>')
    plates = ''.join(
        f'<plate><metadata key="plater_id" value="{i}"/><model_instance>'
        f'<metadata key="object_id" value="{i}"/><metadata key="instance_id" value="0"/>'
        '</model_instance></plate>' for i in (1, 2))
    with zipfile.ZipFile(path, 'w', zipfile.ZIP_DEFLATED, compresslevel=1) as out:
        out.writestr('[Content_Types].xml', '<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/'
                     'package/2006/content-types"><Default Extension="model" ContentType="application/'
                     'vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>')
        out.writestr('3D/3dmodel.model', model)
        out.writestr('Metadata/model_settings.config', f'<?xml version="1.0"?><config>{plates}</config>')


class App:
    def __init__(self, args, name):
        self.shots = args.output
        self.name = name
        self.binary = str(args.binary.resolve())
        self.home = Path(tempfile.mkdtemp(prefix=f'slicenv-tabs-{name}.'))
        self.models = self.home / 'models'
        self.models.mkdir()
        (self.home / 'r').mkdir(mode=0o700)
        self.log = args.output / f'{name}.log'
        self.running = []
        self.compositor = False
        self.screen = '1600x1000'
        base = {k: v for k, v in os.environ.items()
                if k not in ('WAYLAND_DISPLAY', 'BAMBU_STUDIO', 'ORCA_SLICER') and not k.startswith('SLICENV_')}
        self.env = dict(
            base, HOME=str(self.home), LANG='uk_UA.UTF-8', LC_ALL='uk_UA.UTF-8',
            XDG_CONFIG_HOME=str(self.home / 'c'), XDG_DATA_HOME=str(self.home / 'd'),
            XDG_CACHE_HOME=str(self.home / 'k'), XDG_STATE_HOME=str(self.home / 's'),
            XDG_RUNTIME_DIR=str(self.home / 'r'), DBUS_SESSION_BUS_ADDRESS=f'unix:path={self.home}/bus',
            SLICENV_UI_TRACE='1', SLICENV_NO_WIZARD='1', SLICENV_CLOUD_OFF='1', SLICENV_UPDATE_CHECK='off', SLICENV_LAN_OFF='1',
            SLICENV_KLIPPER_OFF='1', SLICENV_OFFLINE='1')
        self.engine = args.engine
        if args.engine:
            self.env['BAMBU_STUDIO'] = str(args.engine)

    def spawn(self, *command, **options):
        process = subprocess.Popen(command, env=self.env, **options)
        self.running.append(process)
        return process

    def start(self, *files, tabs=1):
        read, write = os.pipe()
        self.spawn('Xvfb', '-displayfd', str(write), '-screen', '0', f'{self.screen}x24', '-nolisten', 'tcp',
                   pass_fds=[write], stderr=subprocess.DEVNULL)
        os.close(write)
        with os.fdopen(read) as pipe:
            self.env['DISPLAY'] = ':' + pipe.readline().strip()
        if self.compositor:
            from Xlib import X, Xatom, display
            self.server = display.Display(self.env['DISPLAY'])
            root = self.server.screen().root
            owner = root.create_window(0, 0, 1, 1, 0, X.CopyFromParent)
            for screen in (0, root.id):  # gpui looks for the id of the root window here
                owner.set_selection_owner(self.server.intern_atom(f'_NET_WM_CM_S{screen}'), X.CurrentTime)
            for name in ('_NET_WM_CM_OWNER', '_NET_SUPPORTING_WM_CHECK'):
                root.change_property(self.server.intern_atom(name), Xatom.WINDOW, 32, [owner.id])
            supported = [self.server.intern_atom('_GTK_FRAME_EXTENTS')]
            root.change_property(self.server.intern_atom('_NET_SUPPORTED'), Xatom.ATOM, 32, supported)
            self.server.sync()
        config = self.home / 'bus.conf'
        config.write_text(BUS_CONFIG.format(self.home))
        self.spawn('dbus-daemon', f'--config-file={config}', '--nofork', stderr=subprocess.DEVNULL)
        self.until(lambda: (self.home / 'bus').exists(), 'private bus')
        self.spawn(sys.executable, '-I', __file__, '--portal', str(self.home), stderr=subprocess.DEVNULL)
        self.until(lambda: (self.home / 'ready').exists(), 'fake portal')
        self.launch(files[0])
        self.tabs_are(tabs, timeout=60)
        self.wait(lambda s: not s['engine_loading'], 'engine profiles', 60)
        if self.engine:
            assert self.state()['engine'], 'engine was given but not loaded'
        for count, path in enumerate(files[1:], 2):
            self.open(path)
            self.tabs_are(count)
        self.focus()

    def launch(self, *files):
        with self.log.open('w') as log:
            self.app = self.spawn(self.binary, *map(str, files), stdout=log, stderr=log)

    def focus(self):
        self.window = self.xdotool('search', '--onlyvisible', '--name', 'Slicenv').splitlines()[0]
        self.xdotool('windowfocus', self.window)

    def relaunch(self, tabs):
        """A new process after a full quit; waits for `tabs` tabs from the drafts."""
        self.launch()
        self.tabs_are(tabs, timeout=60)
        self.focus()

    def exits(self):
        """The process is gone by itself, with exit code 0."""
        try:
            code = self.app.wait(timeout=20)
        except subprocess.TimeoutExpired:
            raise AssertionError('the app is still running') from None
        assert code == 0, f'exit code {code}'

    def drafts(self):
        return len(list(self.home.glob('d/slicenv/drafts/*/state.json')))

    def delete_window(self):
        from Xlib import X, display
        from Xlib.protocol import event
        server = display.Display(self.env['DISPLAY'])
        window = server.create_resource_object('window', int(self.window))
        data = (32, [server.intern_atom('WM_DELETE_WINDOW'), X.CurrentTime, 0, 0, 0])
        window.send_event(event.ClientMessage(window=window, client_type=server.intern_atom('WM_PROTOCOLS'), data=data))
        server.sync()
        server.close()

    def close_window(self):
        """What a window manager sends for its own close button."""
        self.delete_window()
        self.settle()

    def modal(self):
        assert self.app.poll() is None, 'the app has quit'
        return self.settle()['shell']['modal']

    def stop(self):
        for process in reversed(self.running):
            if process.poll() is None:
                process.send_signal(signal.SIGTERM)
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
        shutil.rmtree(self.home, ignore_errors=True)

    def open(self, path):
        """Another process hands the file over to this window."""
        subprocess.run([self.binary, str(path)], env=self.env, check=True, timeout=30,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def xdotool(self, *items):
        return subprocess.run(['xdotool', *map(str, items)], env=self.env, check=True,
                              capture_output=True, text=True).stdout

    def xdotool_finds_window(self):
        found = subprocess.run(['xdotool', 'search', '--onlyvisible', '--name', 'Slicenv'], env=self.env,
                               capture_output=True, text=True)
        return bool(found.stdout.strip())

    def key(self, *combos):
        for combo in combos:
            self.xdotool('key', combo)
            self.settle()

    def click(self, at):
        # The pointer first: a click in the same instant lands before the frame that hovers it.
        # The pointer stops at x=1279 in Xvfb whatever the screen size: the window moves instead.
        shift = -300 if at[0] > 1200 else 22
        self.xdotool('windowmove', self.window, shift, 30)
        self.settle()
        self.xdotool('mousemove', at[0] + shift, at[1] + 30)
        time.sleep(.2)
        self.xdotool('click', 1)
        self.settle()

    def type(self, text):
        """Replaces the text of the focused field without leaving it."""
        self.key('ctrl+a')
        self.xdotool('type', '--delay', 30, text)
        self.settle()

    def drop(self, path, at):
        """A file dragged from a file manager and dropped at `at` (XDND version 5)."""
        from Xlib import X, display
        from Xlib.protocol import event
        server = display.Display(self.env['DISPLAY'])
        atom = server.intern_atom
        source = server.screen().root.create_window(0, 0, 1, 1, 0, X.CopyFromParent)
        source.set_selection_owner(atom('XdndSelection'), X.CurrentTime)
        window = server.create_resource_object('window', int(self.window))
        text = (path.as_uri() + '\r\n').encode()

        def send(kind, *data):
            message = event.ClientMessage(window=window, client_type=atom(kind), data=(32, [source.id, *data]))
            window.send_event(message)
            server.sync()

        def answer(seconds):
            end = time.monotonic() + seconds
            while time.monotonic() < end:
                while server.pending_events():
                    e = server.next_event()
                    if e.type == X.SelectionRequest:
                        e.requestor.change_property(e.property, e.target, 8, text)
                        e.requestor.send_event(event.SelectionNotify(
                            time=e.time, requestor=e.requestor, selection=e.selection, target=e.target,
                            property=e.property))
                        server.sync()
                time.sleep(.01)
        x, y = at[0] + 22, at[1] + 30
        self.xdotool('windowmove', self.window, 22, 30)
        self.xdotool('mousemove', x, y)
        send('XdndEnter', 5 << 24, atom('text/uri-list'), 0, 0)
        for _ in range(3):
            send('XdndPosition', 0, x << 16 | y, X.CurrentTime, atom('XdndActionCopy'))
            answer(.2)
        send('XdndDrop', 0, X.CurrentTime, 0, 0)
        answer(1)
        server.close()
        self.settle()

    def scene(self, name):
        """The bed in the middle of the window, as an image."""
        path = self.home / f'{name}.png'
        self.xdotool('windowmove', self.window, 22, 30)
        self.settle(1.)
        subprocess.run(['import', '-window', 'root', '-crop', '700x480+350+250', '+repage', str(path)],
                       env=self.env, check=True)
        return path

    def state(self):
        rows = [row for row in self.log.read_text(errors='replace').split('\n')[:-1] if row.startswith('UI_TRACE ')]
        return json.loads(rows[-1][9:]) if rows else None

    def settle(self, quiet=.35):
        """Until the state stops changing; a busy machine answers later."""
        quiet *= max(1., 2 * os.getloadavg()[0] / os.cpu_count())
        seen, since = self.state(), time.monotonic()
        while time.monotonic() - since < quiet:
            time.sleep(.05)
            now = self.state()
            if now != seen:
                seen, since = now, time.monotonic()
        return seen

    def until(self, ready, what, timeout=20):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            if ready():
                return
            time.sleep(.05)
        raise AssertionError(f'timeout: {what}')

    def wait(self, predicate, what, timeout=20):
        found = []

        def ready():
            state = self.state()
            assert self.app.poll() is None, f'app exited with {self.app.returncode}'
            if state and predicate(state):
                found.append(state)
            return bool(found)
        try:
            self.until(ready, what, timeout)
        except AssertionError as error:
            shell = (self.state() or {}).get('shell')
            raise AssertionError(f'{error}; shell={shell}') from None
        return found[0]

    def tabs_are(self, count, timeout=20):
        return self.wait(lambda s: len(s['shell']['tabs']) == count, f'{count} tabs', timeout)

    def tabs(self):
        """{name: (active, edited)} in the order shown."""
        return {name: (active, edited) for name, active, edited in self.settle()['shell']['tabs']}

    def shot(self, suffix='failure'):
        subprocess.run(['import', '-window', 'root', str(self.shots / f'{self.name}-{suffix}.png')],
                       env=self.env, check=False)

    def center_x(self):
        lo, hi = self.settle()['object_bounds']
        return (lo[0] + hi[0]) / 2

    # Projects.

    def pair(self):
        """aaa.stl and bbb.stl in two tabs, both edited; aaa is shown."""
        paths = [self.models / 'aaa.stl', self.models / 'bbb.stl']
        for path, size in zip(paths, (20., 30.)):
            cube(path, size)
        self.start(*paths)
        for _ in paths:
            self.key('ctrl+a', 'ctrl+d', 'ctrl+Tab')
        self.wait(lambda s: s['shell']['tabs'] == [['aaa.stl', False, True], ['bbb.stl', True, True]], 'both edited')
        self.key('ctrl+Tab')
        self.wait(lambda s: s['shell']['tabs'] == [['aaa.stl', True, True], ['bbb.stl', False, True]], 'aaa shown')

    def clean_pair(self):
        """The same two files unedited, one object selected in each; aaa is shown."""
        paths = [self.models / 'aaa.stl', self.models / 'bbb.stl']
        for path, size in zip(paths, (20., 30.)):
            cube(path, size)
        self.start(*paths)
        self.key('ctrl+a', 'ctrl+Tab', 'ctrl+a')
        self.wait(lambda s: s['shell']['tabs'] == [['aaa.stl', True, False], ['bbb.stl', False, False]], 'aaa shown')

    def third(self):
        path = self.models / 'ccc.stl'
        cube(path, 40.)
        return path

    def ask_path(self, action):
        """Runs `action` and waits until the app asks the portal for a path."""
        (self.home / 'asked').unlink(missing_ok=True)
        action()
        self.until((self.home / 'asked').exists, 'file dialog')

    def answer(self, path):
        pending = self.home / 'answer.new'
        pending.write_text(str(path or ''))
        pending.rename(self.home / 'answer')


def saved_size(path):
    """Edge of the cube in a saved project: tells aaa (20 mm) from bbb (30 mm)."""
    with zipfile.ZipFile(path) as archive:
        text = ''.join(archive.read(n).decode() for n in archive.namelist() if n.endswith('.model'))
    xs = [float(part.split('"', 1)[0]) for part in text.split('<vertex x="')[1:]]
    return round(max(xs) - min(xs))


# ---- scenarios ----

def close_dialog(app):
    """Б1: Ctrl+W on aaa, Ctrl+Tab, «Не зберігати» must not close bbb."""
    app.pair()
    app.key('ctrl+w')
    assert app.state()['shell']['modal'], 'no close dialog'
    app.key('ctrl+Tab')
    app.click(DISCARD)
    assert app.tabs() == {'bbb.stl': (True, True)}, f'wrong project closed: {app.tabs()}'


def close_dialog_other_project(app):
    """Б1 without keys: a project opened meanwhile takes the dialog of aaa away with it."""
    app.pair()
    app.key('ctrl+w')
    app.open(app.third())
    app.tabs_are(3)
    app.click(DISCARD)
    tabs = app.tabs()
    assert tabs == {'aaa.stl': (False, True), 'ccc.stl': (True, False), 'bbb.stl': (False, True)}, tabs
    assert not app.state()['shell']['modal'], 'the dialog of another project is still open'


def app_dialog_stays(app):
    """Preferences are not about a project: they stay when another one opens."""
    app.pair()
    app.key('ctrl+comma')
    app.open(app.third())
    app.tabs_are(3)
    assert app.settle()['shell']['modal'], 'preferences closed'


def dialog_keys(app):
    """Б2: no project key works under a dialog, all of them work after it."""
    app.pair()
    app.key('ctrl+w')
    before = app.state()
    for combo in ('ctrl+a', 'Delete', 'ctrl+d', 'm', 'q', 'ctrl+n', 'ctrl+Tab', 'ctrl+z', 'ctrl+3', 'ctrl+b', 'Left'):
        app.key(combo)
        assert app.state() == before, f'{combo} worked under the dialog'
    app.key('Escape')
    assert not app.state()['shell']['modal']
    app.key('ctrl+a', 'Delete')
    assert app.state()['selected'] is None and not app.state()['object_count'], 'Delete is dead after the dialog'


def dialog_exits(app):
    """Every dialog can be left by its close button, by Escape, and by Tab to «Скасувати» and Enter."""
    app.pair()
    before = app.tabs()
    for leave in (lambda: app.click(CLOSE_CROSS), lambda: app.key('Escape'), lambda: app.key('Tab', 'Return')):
        app.key('ctrl+w')
        assert app.modal(), 'no close dialog'
        leave()
        assert not app.modal(), 'the dialog is still open'
        assert app.tabs() == before, app.tabs()
    # Shift+Tab goes round inside the dialog: the last stop is the close button.
    app.key('ctrl+w', 'shift+Tab', 'Return')
    assert not app.modal() and app.tabs() == before, 'Shift+Tab left the dialog'
    app.key('ctrl+a', 'Delete')
    assert not app.state()['object_count'], 'keys are dead after the dialog'


def dialog_enter(app):
    """Enter is the main action: «Зберегти» here. It never discards."""
    app.pair()
    app.key('ctrl+w')
    target = app.models / 'saved.3mf'
    app.ask_path(lambda: app.key('Return'))
    app.answer(target)
    app.until(target.exists, 'saved file')
    assert app.tabs() == {'bbb.stl': (True, True)}, app.tabs()


def enter_keeps(app):
    """Where the action cannot be undone, Enter only closes the question."""
    app.pair()
    path = app.models / 'aaa.stl'
    app.open(path)
    app.wait(lambda s: s['shell']['modal'], 'discard question')
    before = app.state()['object_count']
    app.key('Return')
    assert not app.modal(), 'Enter does nothing'
    assert app.tabs()['aaa.stl'] == (True, True) and app.state()['object_count'] == before, 'Enter discarded changes'


def page_keys(app):
    """Keys work right after a page switch and after a number field."""
    app.clean_pair()
    app.key('ctrl+1', 'ctrl+3')
    assert app.state()['page'] == 'preview', 'Ctrl+3 is dead on the home page'
    app.key('ctrl+2')
    assert app.state()['page'] == 'prepare', 'Ctrl+2 is dead in the preview'
    app.click(DOCK_X)
    app.type('60')
    app.key('Return')
    assert abs(app.center_x() - 60) < .01, 'the typed position is lost'
    app.key('ctrl+z')
    assert abs(app.center_x() - 60) > 1, 'Ctrl+Z is dead after a number field'
    app.key('ctrl+shift+z', 'ctrl+3', 'ctrl+z', 'ctrl+2')
    assert abs(app.center_x() - 60) < .01, 'Ctrl+Z in the preview changed the model behind it'
    app.key('Delete')
    assert not app.state()['object_count'], 'Delete is dead after a number field'


def tool_panel(app):
    """Б5: the tool panel is there in the second project and back in the first."""
    app.clean_pair()
    for name in ('aaa', 'bbb', 'aaa'):
        app.key('m')
        shell = app.state()['shell']
        assert shell['tool'] == 'm' and shell['tool_panel'], f'{name}: tool without its panel: {shell}'
        app.key('ctrl+Tab')


def thumbnails(app):
    """Б6: leaving while plate thumbnails are drawn does not lose them for good."""
    heavy, other = app.models / 'heavy.3mf', app.models / 'bbb.stl'
    two_plates(heavy, 260)
    cube(other, 30.)
    app.start(other, heavy)
    app.xdotool('key', 'ctrl+3')
    app.wait(lambda s: s['page'] == 'preview', 'preview')
    assert app.state()['shell']['plate_thumbs'] == 0, 'thumbnails were ready at once: nothing to interrupt'
    app.xdotool('key', 'ctrl+Tab')
    app.wait(lambda s: s['shell']['project'] == 'bbb.stl', 'other tab')
    time.sleep(6)
    app.key('ctrl+Tab')
    app.wait(lambda s: s['shell']['plate_thumbs'] == 2, 'plate thumbnails after coming back', 15)


def save_as(app):
    """Б3: the path chosen for aaa gets aaa, whatever tab is shown by then."""
    app.pair()
    target = app.models / 'saved.3mf'
    app.ask_path(lambda: app.key('ctrl+shift+s'))
    app.key('ctrl+Tab')
    assert app.state()['shell']['project'] == 'bbb.stl'
    app.answer(target)
    app.until(target.exists, 'saved file')
    tabs = app.tabs()
    assert saved_size(target) == 20, f'another project was written: {saved_size(target)} mm'
    assert tabs == {'saved.3mf': (False, False), 'bbb.stl': (True, True)}, tabs


def save_and_close(app):
    """The same through «Зберегти» of the close dialog: aaa is saved and closed, bbb stays."""
    app.pair()
    target = app.models / 'saved.3mf'
    app.key('ctrl+w')
    app.ask_path(lambda: app.click(SAVE))
    app.key('ctrl+Tab')
    app.answer(target)
    app.until(target.exists, 'saved file')
    tabs = app.tabs()
    assert saved_size(target) == 20, f'another project was written: {saved_size(target)} mm'
    assert tabs == {'bbb.stl': (True, True)}, tabs


def typed_position(app):
    """A number typed in a tool field belongs to the project it was typed in."""
    app.clean_pair()
    app.key('ctrl+Tab')
    other = app.center_x()
    app.key('ctrl+Tab', 'm')
    app.click(TOOL_X)
    app.type('60')
    app.key('ctrl+Tab')
    assert app.tabs()['bbb.stl'] == (True, False), 'bbb changed'
    assert app.center_x() == other, 'bbb moved'
    app.key('ctrl+Tab')
    assert abs(app.center_x() - 60) < .01, f'aaa lost the typed position: {app.center_x()}'


def dock_fields(app):
    """The dock shows the numbers of the shown project: passing through a field changes nothing."""
    app.clean_pair()
    app.click(DOCK_X)
    app.type('60')
    app.xdotool('key', 'Return')
    app.settle()
    assert abs(app.center_x() - 60) < .01, 'typing in the dock does not move aaa'
    app.key('ctrl+Tab')
    other = app.center_x()
    app.click(DOCK_X)
    app.click(DOCK_Y)
    assert app.center_x() == other, f'bbb took the position of aaa: {app.center_x()}'
    assert app.tabs()['bbb.stl'] == (True, False), 'bbb changed'


def failed_reload(app):
    """Discarding changes to re-read a file that is gone keeps the project marked as changed."""
    app.pair()
    path = app.models / 'aaa.stl'
    path.unlink()
    app.open(path)
    app.wait(lambda s: s['shell']['modal'], 'discard question')
    app.click(CONFIRM)
    assert not app.state()['shell']['modal'], 'the question is still open'
    app.settle(1.)
    assert app.tabs()['aaa.stl'] == (True, True), f'unsaved changes are no longer guarded: {app.tabs()}'


def typed_setting(app):
    """A profile value typed in aaa does not become an edit of bbb."""
    app.clean_pair()
    app.click(LAYER_HEIGHT)
    app.type('0.16')
    app.key('ctrl+Tab')
    state = app.state()
    assert not state['process_dirty'] and not state['edited'], 'bbb took the layer height of aaa'
    app.key('ctrl+Tab')
    assert app.state()['process_dirty'] and app.state()['edited'], 'aaa lost the typed layer height'


def bed_type(app):
    """Б7: the bed type is saved with the project, so choosing another one is a change."""
    app.clean_pair()
    before = app.state()['shell']['bed_type']
    app.click(BED)
    app.key('Down', 'Return')
    state = app.state()
    assert state['shell']['bed_type'] != before, 'bed type did not change'
    assert state['edited'], 'the project is not marked as changed'


def exit_asks(app):
    """Б9: every way out asks once about both projects; Escape keeps them; «Не зберігати» quits."""
    app.pair()
    before = app.tabs()
    ways = {'window manager': app.close_window, 'Ctrl+Q': lambda: app.key('ctrl+q')}
    for name, close in ways.items():
        close()
        assert app.modal(), f'{name}: no question'
        app.shot('asked')
        app.close_window()
        app.key('ctrl+q')
        assert app.modal(), f'{name}: the second request closed the question'
        app.key('Escape')
        assert not app.modal(), f'{name}: a second dialog was behind the first'
        assert app.tabs() == before, app.tabs()
    app.close_window()
    app.click(EXIT_DISCARD)
    app.exits()
    assert not app.drafts(), 'declined changes were kept as drafts'


def title_bar(app, skin, close):
    """The close button the app draws itself: only with a compositor, so the scenario pretends to be one."""
    app.compositor = True
    app.env['SLICENV_SKIN'] = skin
    app.pair()
    app.click(close)
    assert app.modal(), 'no question'
    app.shot('asked')
    # The shadow around the window moves everything down.
    app.click((EXIT_DISCARD[0], EXIT_DISCARD[1] + 20))
    app.exits()


def exit_title_bar(app):
    title_bar(app, 'gnome', (1515, 43))


def exit_title_bar_zed(app):
    title_bar(app, 'zed', (1523, 37))


def exit_saves(app):
    """«Зберегти» asks a place for each project, writes both and only then quits."""
    app.pair()
    targets = [app.models / 'one.3mf', app.models / 'two.3mf']
    app.close_window()
    app.ask_path(lambda: app.click(EXIT_SAVE))
    app.close_window()
    app.ask_path(lambda: app.answer(targets[0]))
    app.answer(targets[1])
    app.exits()
    assert [saved_size(t) for t in targets] == [20, 30]
    assert not app.drafts(), 'saved projects left drafts'


def exit_save_fails(app):
    """A cancelled file dialog or a failed write cancels the exit and loses nothing."""
    app.pair()
    app.close_window()
    app.ask_path(lambda: app.click(EXIT_SAVE))
    app.answer(None)
    app.wait(lambda s: not s['shell']['modal'], 'the question closes after a cancelled file dialog')
    assert app.tabs() == {'aaa.stl': (True, True), 'bbb.stl': (False, True)}, app.tabs()
    app.key('ctrl+q')
    app.ask_path(lambda: app.click(EXIT_SAVE))
    app.ask_path(lambda: app.answer(app.models / 'one.3mf'))
    app.answer(app.models / 'missing' / 'two.3mf')
    app.wait(lambda s: not s['shell']['modal'], 'the question closes after a failed write')
    assert app.tabs() == {'one.3mf': (True, False), 'bbb.stl': (False, True)}, app.tabs()


def exit_typed(app):
    """A number still being typed is a change: closing the window asks about it."""
    app.clean_pair()
    app.click(DOCK_X)
    app.type('60')
    app.close_window()
    assert app.modal(), 'the typed position was dropped without a question'


def exit_clean(app):
    """Nothing to lose: the window closes at once."""
    app.clean_pair()
    app.close_window()
    app.exits()


def session_ends(app):
    """SIGTERM (end of the session) asks nothing: unsaved projects come back as tabs."""
    app.pair()
    app.key('ctrl+w')
    app.app.send_signal(signal.SIGTERM)
    app.exits()
    app.relaunch(2)
    assert {n: e for n, (_, e) in app.tabs().items()} == {'aaa.stl': True, 'bbb.stl': True}, app.tabs()


def display_lost(app):
    """The display server is gone before the app: the same drafts."""
    app.pair()
    app.running[0].kill()
    try:
        app.app.wait(timeout=20)
    except subprocess.TimeoutExpired:
        app.app.send_signal(signal.SIGTERM)
        app.app.wait(timeout=20)
    assert app.drafts() == 2, f'{app.drafts()} drafts of 2'


def background_keeps(app):
    """With work in the background nobody asks, and drafts bring both projects back after a full quit."""
    (app.home / 'c/slicenv').mkdir(parents=True)
    (app.home / 'c/slicenv/preferences.json').write_text('{"background": true}')
    app.pair()
    app.key('ctrl+q')
    app.exits()
    app.relaunch(2)
    both = {'aaa.stl': True, 'bbb.stl': True}
    assert {n: e for n, (_, e) in app.tabs().items()} == both, app.tabs()
    app.delete_window()
    app.until(lambda: not app.xdotool_finds_window(), 'window closed to the background')
    time.sleep(1)
    assert app.app.poll() is None, 'the background process has quit'
    app.app.send_signal(signal.SIGTERM)
    app.exits()
    app.relaunch(2)
    assert {n: e for n, (_, e) in app.tabs().items()} == both, app.tabs()


def background_draft_fails(app):
    """Drafts cannot be written: a full quit asks instead of losing the projects."""
    (app.home / 'c/slicenv').mkdir(parents=True)
    (app.home / 'c/slicenv/preferences.json').write_text('{"background": true}')
    app.pair()
    shutil.rmtree(app.home / 'd/slicenv/drafts', ignore_errors=True)
    (app.home / 'd/slicenv').mkdir(parents=True, exist_ok=True)
    (app.home / 'd/slicenv/drafts').write_text('not a folder')
    app.key('ctrl+q')
    assert app.modal(), 'no question'


def gcode(path, layers=5):
    """G-code of a square wall, as another slicer would write it."""
    lines = ['; generated by OrcaSlicer', 'G90', 'M83', 'G28']
    for layer in range(1, layers + 1):
        z = f'{layer * .2:.2f}'
        lines += ['; CHANGE_LAYER', f'; Z_HEIGHT: {z}', '; LAYER_HEIGHT: 0.2', f'G1 Z{z} F600', '; FEATURE: Outer wall',
                  'G1 X100 Y100 F9000', *(f'G1 X{x} Y{y} E1.2 F3000' for x, y in ((140, 100), (140, 140), (100, 140), (100, 100)))]
    path.write_text('\n'.join(lines) + '\n')


def cold_gcode(app):
    """A G-code file that starts the app is shown, also after the engine profiles have loaded."""
    path = app.models / 'part.gcode'
    gcode(path)
    app.start(path, tabs=0)
    state = app.wait(lambda s: s['layers'], 'the layers of the file')
    app.settle(1.)
    state = app.state()
    assert (state['page'], state['layers']) == ('preview', [0, 4]), (state['page'], state['layers'])


def drop_on_preview(app):
    """Preview takes files: G-code is shown, a model goes to the plate, a text file is explained."""
    one, two, layers, text = (app.models / n for n in ('aaa.stl', 'bbb.stl', 'part.gcode', 'text.gcode'))
    cube(one, 20)
    cube(two, 30)
    gcode(layers)
    text.write_text('just text\n')
    app.start(one)
    app.key('ctrl+3')
    app.drop(two, (760, 480))
    app.wait(lambda s: s['page'] == 'prepare' and s['object_count'] == 2, 'the dropped model')
    app.key('ctrl+3')
    app.drop(text, (760, 480))
    app.wait(lambda s: any('text.gcode' in t for t in s['shell']['toasts']), 'a word about the text file')
    app.drop(layers, (760, 480))
    app.wait(lambda s: s['page'] == 'preview' and s['layers'] == [0, 4], 'the dropped G-code')


def background_bed(app):
    """The window comes back from the background with the same bed, not a bare grid."""
    (app.home / 'c/slicenv').mkdir(parents=True)
    (app.home / 'c/slicenv/preferences.json').write_text('{"background": true}')
    path = app.models / 'aaa.stl'
    cube(path, 20)
    app.start(path)
    before = app.scene('before')
    app.delete_window()
    app.until(lambda: not app.xdotool_finds_window(), 'window closed to the background')
    time.sleep(1)
    subprocess.run([app.binary], env=app.env, timeout=30, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    app.until(app.xdotool_finds_window, 'window back')
    app.focus()
    time.sleep(2)
    after = app.scene('after')
    said = subprocess.run(['compare', '-metric', 'AE', '-fuzz', '12%', before, after, 'null:'],
                          capture_output=True, text=True).stderr
    changed = float(said.split()[0])
    assert changed < 700 * 480 * .02, f'the bed looks different: {changed:.0f} pixels'


def dock_widths(app):
    """A dragged width and a hidden panel outlive the page and the process; the scene keeps 420 px."""
    app.clean_pair()
    docks = lambda: (lambda shell: (shell['docks'], shell['dock_widths']))(app.settle()['shell'])
    prefs = app.home / 'c/slicenv/preferences.json'

    def drag(start, end):
        app.xdotool('windowmove', app.window, 0, 30)
        app.xdotool('mousemove', start, 430)
        time.sleep(.2)
        app.xdotool('mousedown', 1)
        for step in range(1, 11):
            app.xdotool('mousemove', start + (end - start) * step // 10, 430)
            time.sleep(.02)
        app.settle()
        before = prefs.read_text() if prefs.exists() else ''
        app.xdotool('mouseup', 1)
        app.settle()
        return before
    assert docks() == ([True, True], [272, 380]), docks()
    assert '"panels"' not in drag(272, 440), 'written to disk while dragging'
    assert docks() == ([True, True], [440, 380]), docks()
    app.key('ctrl+3', 'ctrl+2')
    assert docks()[1] == [440, 380], f'the width is lost between pages: {docks()}'
    app.key('ctrl+b')
    drag(1, 300)
    app.key('ctrl+4')
    assert docks()[0] == [True, False], 'hidden objects hid the printers too'
    app.key('ctrl+2', 'ctrl+b')
    assert docks()[1] == [440, 380], f'the edge of a hidden panel moved: {docks()}'
    drag(1180, 100)
    app.xdotool('windowsize', app.window, 1280, 800)
    app.wait(lambda s: s['shell']['project_bar_room'] == 420, 'scene of 420 px')
    app.xdotool('windowsize', app.window, 960, 600)
    app.wait(lambda s: s['shell']['dock_widths'] == [240, 300], 'both panels narrowed')


def add_printer_enter(app):
    """Enter outside the fields must not close «Додати принтер» and lose what was typed."""
    app.clean_pair()
    app.key('ctrl+4')
    app.click((915, 563))
    assert app.settle()['shell']['wizard'], 'no dialog'
    app.click((780, 430))
    app.type('192.0.2.5')
    app.click((700, 690))
    app.key('Return')
    assert app.settle()['shell']['wizard'], 'Enter closed the dialog'
    app.key('Escape')
    assert not app.settle()['shell']['wizard'], 'Escape does nothing'
    app.click((915, 563))
    app.key('Return')
    assert not app.settle()['shell']['wizard'], 'nothing typed: Enter is «Готово»'


def decimal_comma(app):
    """«0,3» is 0.3; leaving the field again is not another edit."""
    app.clean_pair()
    app.click(LAYER_HEIGHT)
    app.type('0,3')
    app.key('Tab')
    state = app.settle()
    assert state['process_dirty'] and not state['shell']['toasts'], state['shell']['toasts']
    assert '0,3' in state['shell']['ready'][1], state['shell']['ready']


SCENARIOS = [dock_widths, add_printer_enter, cold_gcode, drop_on_preview, close_dialog, close_dialog_other_project, app_dialog_stays, dialog_keys, dialog_exits,
             dialog_enter, enter_keeps, page_keys, tool_panel, thumbnails,
             save_as, save_and_close, typed_position, dock_fields, failed_reload, exit_asks, exit_title_bar, exit_title_bar_zed, exit_saves, exit_save_fails, exit_typed,
             exit_clean, session_ends, display_lost, background_keeps, background_draft_fails]
WITH_ENGINE = [decimal_comma, typed_setting, bed_type, background_bed]


def run(scenario, args):
    app = App(args, scenario.__name__)
    try:
        scenario(app)
        return scenario.__name__, None
    except Exception as error:  # noqa: BLE001 — one broken scenario must not hide the others
        app.shot()
        text = str(error) if isinstance(error, AssertionError) else traceback.format_exc()
        return scenario.__name__, text or 'assertion failed'
    finally:
        app.stop()


def main():
    if sys.argv[1:2] == ['--portal']:
        return portal(Path(sys.argv[2]))
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--binary', type=Path, required=True)
    p.add_argument('--output', type=Path, required=True)
    p.add_argument('--engine', type=Path)
    p.add_argument('--only', default='')
    p.add_argument('--jobs', type=int, default=4)
    args = p.parse_args()
    args.output = args.output.resolve()
    args.output.mkdir(parents=True, exist_ok=True)
    only = set(filter(None, args.only.split(',')))
    known = {s.__name__ for s in SCENARIOS + WITH_ENGINE}
    assert only <= known, f'unknown scenarios: {only - known}'
    chosen = [s for s in SCENARIOS + (WITH_ENGINE if args.engine else []) if not only or s.__name__ in only]
    with ThreadPoolExecutor(args.jobs) as pool:
        results = dict(pool.map(lambda s: run(s, args), chosen))
    for name, error in results.items():
        print(f'{"FAIL" if error else "ok  "} {name}' + (f': {error}' if error else ''))
    if not args.engine:
        print('skipped (no --engine):', ', '.join(s.__name__ for s in WITH_ENGINE))
    failed = sum(1 for error in results.values() if error)
    print(f'passed {len(results) - failed}, failed {failed}')
    return 1 if failed else 0


if __name__ == '__main__':
    sys.exit(main())
