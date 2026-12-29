#!/usr/bin/env python3
"""Стенд знімків: Slicenv — нативний Wayland-клієнт приватного `mutter --headless` на справжньому GPU.

Введення й кадр ідуть через сам mutter (org.gnome.Mutter.RemoteDesktop / ScreenCast на приватній
шині), а не через xdotool: з Xwayland 26.1 клавіші XTEST приходять без модифікаторів. Знімок — кадр
монітора від композитора, тож видно справжню рамку, тінь і закруглені кути, і він не відстає.
DISPLAY застосунок не отримує. Нічого не з’являється на робочому столі.

  stand.py serve <тека> [WxH]            сесія (типово 1600x900), працює до `stop`; HOME — <тека>/home
  stand.py do <тека> run <slicenv> [файл…]   запустити (змінні SLICENV_* беруться з оточення serve)
  stand.py do <тека> move X Y | click X Y [right] | dclick X Y | drag X0 Y0 X1 Y1 [right|middle]
  stand.py do <тека> scroll X Y N        коліщатко: N > 0 — вниз
  stand.py do <тека> key ctrl+r …        комбінації по черзі
  stand.py do <тека> type 'текст'
  stand.py do <тека> state               останній UI_TRACE (JSON)
  stand.py do <тека> shot out.png [x,y,w,h]
  stand.py do <тека> quit | stop         зупинити застосунок | сесію

Хмара, LAN і Klipper вимкнені завжди. Потрібні: mutter, PipeWire, gst-launch-1.0 з pipewiresrc,
python-gobject, ImageMagick.
"""
import json
import os
import signal
import socket
import subprocess
import sys
import threading
import time

BUTTONS = {'left': 0x110, 'right': 0x111, 'middle': 0x112}
KEYSYMS = {'ctrl': 0xffe3, 'shift': 0xffe1, 'alt': 0xffe9, 'super': 0xffeb, 'esc': 0xff1b, 'enter': 0xff0d,
           'tab': 0xff09, 'delete': 0xffff, 'backspace': 0xff08, 'up': 0xff52, 'down': 0xff54,
           **{f'f{n}': 0xffbd + n for n in range(1, 13)}, 'left': 0xff51, 'right': 0xff53, 'home': 0xff50, 'end': 0xff57, 'space': 0x20, 'comma': 0x2c}
RD, SC = 'org.gnome.Mutter.RemoteDesktop', 'org.gnome.Mutter.ScreenCast'


class Stand:
    def __init__(self, work, size):
        self.work, self.home, self.app, self.state = work, os.path.join(work, 'home'), None, ''
        os.makedirs(self.home, exist_ok=True)
        self.display = f'slicenv-stand-{os.getpid()}'
        info, conf = os.path.join(work, 'info'), os.path.join(work, 'bus.conf')
        if os.path.exists(info):
            os.unlink(info)
        with open(conf, 'w') as f:  # без служб: портали й сховища секретів справжньої сесії не вмикаються
            f.write('<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" '
                    '"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">\n<busconfig><type>session</type>'
                    '<listen>unix:tmpdir=/tmp</listen><auth>EXTERNAL</auth><policy context="default">'
                    '<allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/>'
                    '</policy></busconfig>\n')
        self.env = {'PATH': '/usr/bin:/bin', 'HOME': self.home, 'LANG': 'en_US.UTF-8', 'TZ': 'UTC',
                    'XDG_RUNTIME_DIR': os.environ['XDG_RUNTIME_DIR'],
                    'XDG_CONFIG_HOME': self.home + '/.config', 'XDG_DATA_HOME': self.home + '/.local/share',
                    'XDG_CACHE_HOME': self.home + '/.cache', 'XDG_STATE_HOME': self.home + '/.local/state'}
        self.proc = subprocess.Popen(
            ['dbus-run-session', f'--config-file={conf}', '--', 'mutter', '--headless', '--wayland', '--no-x11',
             f'--wayland-display={self.display}', '--virtual-monitor', size, '--', 'sh', '-c',
             f'echo "$DBUS_SESSION_BUS_ADDRESS" >{info}.tmp && mv {info}.tmp {info}; exec sleep infinity'],
            env=self.env, stdout=open(os.path.join(work, 'mutter.log'), 'w'), stderr=subprocess.STDOUT,
            start_new_session=True)
        for _ in range(100):
            if os.path.exists(info):
                break
            if self.proc.poll() is not None:
                raise SystemExit('mutter не стартував, див. mutter.log')
            time.sleep(0.1)
        self.connect(open(info).read().strip())

    def connect(self, address):
        from gi.repository import Gio, GLib
        self.V = GLib.Variant
        flags = Gio.DBusConnectionFlags
        self.bus = Gio.DBusConnection.new_for_address_sync(
            address, flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION, None, None)
        for _ in range(50):
            try:
                self.remote = self.call(RD, '/org/gnome/Mutter/RemoteDesktop', RD, 'CreateSession')[0]
                break
            except GLib.Error:
                time.sleep(0.1)
        sid = self.call(RD, self.remote, 'org.freedesktop.DBus.Properties', 'Get',
                        self.V('(ss)', (RD + '.Session', 'SessionId')))[0]
        cast = self.call(SC, '/org/gnome/Mutter/ScreenCast', SC, 'CreateSession',
                         self.V('(a{sv})', ({'remote-desktop-session-id': self.V('s', sid)},)))[0]
        self.stream = self.call(SC, cast, SC + '.Session', 'RecordMonitor',
                                self.V('(sa{sv})', ('Meta-0', {'cursor-mode': self.V('u', 0)})))[0]
        self.node, loop = None, GLib.MainLoop()

        def added(_c, _s, _p, _i, _n, params):
            self.node = params.unpack()[0]
            loop.quit()
        self.bus.signal_subscribe(None, SC + '.Stream', 'PipeWireStreamAdded', self.stream, None, 0, added)
        self.rd('Start')
        GLib.timeout_add_seconds(5, loop.quit)
        loop.run()
        if self.node is None:
            raise SystemExit('немає потоку PipeWire від mutter')
        for _ in range(2):  # перші натискання губляться, поки створюється пристрій
            self.key('shift')
            self.move(5, 5)
            time.sleep(0.3)

    def call(self, name, path, iface, method, args=None):
        return self.bus.call_sync(name, path, iface, method, args, None, 0, 5000, None).unpack()

    def rd(self, method, sig=None, *args):
        return self.call(RD, self.remote, RD + '.Session', method, self.V(sig, args) if sig else None)

    def move(self, x, y):
        self.rd('NotifyPointerMotionAbsolute', '(sdd)', self.stream, float(x), float(y))

    def button(self, name, down):
        self.rd('NotifyPointerButton', '(ib)', BUTTONS[name], down)

    def click(self, x, y, name='left', times=1):
        self.move(float(x) - 3, float(y) - 2)
        time.sleep(0.08)
        self.move(x, y)
        time.sleep(0.12)
        for _ in range(times):
            self.button(name, True)
            time.sleep(0.05)
            self.button(name, False)
            time.sleep(0.07)

    def drag(self, x0, y0, x1, y1, name='left', steps=30):
        x0, y0, x1, y1 = map(float, (x0, y0, x1, y1))
        self.move(x0, y0)
        time.sleep(0.1)
        self.button(name, True)
        for i in range(1, steps + 1):
            self.move(x0 + (x1 - x0) * i / steps, y0 + (y1 - y0) * i / steps)
            time.sleep(0.016)
        time.sleep(0.1)
        self.button(name, False)

    def scroll(self, x, y, n):
        self.move(x, y)
        time.sleep(0.1)
        n = int(n)
        for _ in range(abs(n)):
            self.rd('NotifyPointerAxisDiscrete', '(ui)', 0, 1 if n > 0 else -1)
            time.sleep(0.03)

    def sym(self, code, down):
        self.rd('NotifyKeyboardKeysym', '(ub)', code, down)

    def key(self, *combos):
        for combo in combos:
            codes = [KEYSYMS.get(k.lower()) or ord(k) for k in combo.split('+')]
            for c in codes:
                self.sym(c, True)
            for c in reversed(codes):
                self.sym(c, False)
            time.sleep(0.1)

    def type(self, text):
        for ch in text:
            code = ord(ch) if ord(ch) < 0x100 else 0x01000000 | ord(ch)
            self.sym(code, True)
            self.sym(code, False)
            time.sleep(0.02)

    def run(self, *argv):
        self.quit()
        env = {**self.env, 'WAYLAND_DISPLAY': self.display, 'SLICENV_CLOUD_OFF': '1', 'SLICENV_UPDATE_CHECK': 'off', 'SLICENV_LAN_OFF': '1',
               'SLICENV_KLIPPER_OFF': '1', 'SLICENV_UI_TRACE': '1',
               'DBUS_SESSION_BUS_ADDRESS': open(os.path.join(self.work, 'info')).read().strip()}
        env.update({k: v for k, v in os.environ.items() if k.startswith('SLICENV_')})
        # Аргументи NAME=значення на початку — додаткові змінні саме цього запуску.
        argv = list(argv)
        while argv and '=' in argv[0] and not argv[0].startswith('/'):
            k, v = argv.pop(0).split('=', 1)
            env[k] = v
        self.app = subprocess.Popen(argv, env=env, cwd=self.home, stdin=subprocess.DEVNULL,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True)
        threading.Thread(target=self.read, args=(self.app,), daemon=True).start()
        return f'PID {self.app.pid}'

    def read(self, app):
        with open(os.path.join(self.work, 'app.log'), 'w') as log:
            for raw in app.stdout:
                line = raw.decode('utf-8', 'replace')
                if line.startswith('UI_TRACE '):
                    self.state = line[9:].strip()
                else:
                    log.write(line)
                    log.flush()

    def quit(self):
        if self.app and self.app.poll() is None:
            os.killpg(self.app.pid, signal.SIGTERM)
            try:
                self.app.wait(5)
            except subprocess.TimeoutExpired:
                os.killpg(self.app.pid, signal.SIGKILL)
        code, self.app = (self.app.poll() if self.app else None), None
        return f'код {code}'

    def shot(self, out, box=None):
        raw = os.path.join(self.work, 'frame.png')
        if os.path.exists(raw):
            os.unlink(raw)
        subprocess.run(['timeout', '10', 'gst-launch-1.0', '-q', 'pipewiresrc', f'path={self.node}',
                        'num-buffers=1', 'always-copy=true', '!', 'videoconvert', '!', 'video/x-raw,format=RGB',
                        '!', 'pngenc', '!', 'filesink', f'location={raw}'], check=True, capture_output=True)
        crop = []
        if box:
            x, y, w, h = box.split(',')
            crop = ['-crop', f'{w}x{h}+{x}+{y}', '+repage']
        subprocess.run(['magick', raw, *crop, '-strip', '-define', 'png:compression-level=9', out], check=True)
        return f'{out}: {os.path.getsize(out) // 1024} КБ'

    def do(self, cmd, *a):
        if cmd == 'state':
            return self.state
        if cmd == 'alive':
            return str(bool(self.app) and self.app.poll() is None)
        if cmd == 'dclick':
            return self.click(*a, times=2)
        if cmd in ('move', 'click', 'drag', 'scroll', 'key', 'type', 'run', 'quit', 'shot'):
            return getattr(self, cmd)(*a)
        raise ValueError(f'невідома команда {cmd}')


def serve(work, size='1600x900'):
    os.makedirs(work, exist_ok=True)
    stand = Stand(work, size)
    path = os.path.join(work, 'ctl')
    if os.path.exists(path):
        os.unlink(path)
    with socket.socket(socket.AF_UNIX) as srv:
        srv.bind(path)
        srv.listen()
        print('готово', flush=True)
        stop = False
        while not stop:
            conn, _ = srv.accept()
            with conn, conn.makefile('rw') as f:
                args = json.loads(f.readline())
                stop = args == ['stop']
                try:
                    out = 'зупинено' if stop else stand.do(*args)
                except Exception as e:  # сесія має пережити хибну команду
                    out = f'ПОМИЛКА: {e}'
                f.write((out or '') + '\n')
    stand.quit()
    os.killpg(stand.proc.pid, signal.SIGTERM)
    os.unlink(path)


def main():
    if len(sys.argv) < 3 or sys.argv[1] not in ('serve', 'do'):
        raise SystemExit(__doc__)
    work = os.path.abspath(sys.argv[2])
    if sys.argv[1] == 'serve':
        return serve(work, *sys.argv[3:4])
    with socket.socket(socket.AF_UNIX) as c:
        c.connect(os.path.join(work, 'ctl'))
        with c.makefile('rw') as f:
            f.write(json.dumps(sys.argv[3:]) + '\n')
            f.flush()
            out = f.read().strip()
    if out:
        print(out)
    return 1 if out.startswith('ПОМИЛКА') else 0


if __name__ == '__main__':
    sys.exit(main())
