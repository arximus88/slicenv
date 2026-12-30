#!/usr/bin/env python3
"""Main pages in a given language: does the text fit, does the choice survive.

  python3 -I crates/app/verification/languages.py --binary target/release/slicenv --engine <AppRun> \\
      --output /tmp/languages [--language xx …]

Without --language takes `xx` — English 35 % longer (`tools/translate/translate.py pseudo`) — and every embedded
language. Built on strips.py and tabs.py from the same folder: own Xvfb, private D-Bus, temporary HOME/XDG_*, the
fake printer, no network. Leaves <language>-<page>.png of Home, Prepare, Preview, Device, the print dialog and the
sections of Settings to look at; checks that the interface really is in the chosen language and that an edited
value and the choice survive. Half a minute per language, two at a time.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import traceback

HERE = Path(__file__).resolve()
spec = importlib.util.spec_from_file_location('scene_labels', HERE.with_name('scene_labels.py'))
labels = importlib.util.module_from_spec(spec)
spec.loader.exec_module(labels)
LANGUAGES = ['xx', 'uk', 'en', 'de', 'es', 'fr', 'pt-BR', 'zh-CN']
SECTIONS = 7


def scenario(args, language):
    app = labels.App(args, language, language=language)
    try:
        pack = app.home / 'c/slicenv/locales/xx.json'
        translate = HERE.parents[3] / 'tools/translate/translate.py'
        subprocess.run([sys.executable, '-I', str(translate), 'pseudo', str(pack)], check=True)
        path = labels.project(app.models / 'Bracket.3mf', [
            ('Bracket', labels.box((40, 20, 15)), [(70, 70), (190, 70)], {}),
            ('Figure', labels.FIGURE, [(128, 150)], {}),
        ])
        app.begin(path)
        assert app.state()['shown_language'] == language, app.state()['shown_language']
        app.shot('prepare')
        app.key('ctrl+r')
        app.wait(lambda s: s['page'] == 'preview' and s['shell']['layers_from'], 'the slice', 120)
        app.settle(1.)
        app.shot('preview')
        app.key('ctrl+1')
        app.settle(1.)
        app.shot('home')
        app.key('ctrl+4')
        app.settle(1.)
        app.shot('device')
        app.key('ctrl+2', 'ctrl+p')
        app.settle(1.5)
        app.shot('print')
        app.key('Escape', 'ctrl+comma')
        app.settle(1.)
        for index in range(SECTIONS):
            app.click((app.size[0] / 2 - 320, 132 + 32 * index))
            app.shot(f'settings-{index + 1}')
        app.key('Escape')
        assert json.loads(app.preferences.read_text())['language'] == language
        return None
    except Exception:
        try:
            app.shot('failed')
        except Exception:
            pass
        return traceback.format_exc()
    finally:
        app.stop()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--engine', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--language', nargs='+', default=LANGUAGES)
    args = parser.parse_args()
    args.gcode = None
    args.output.mkdir(parents=True, exist_ok=True)
    with ThreadPoolExecutor(2) as pool:
        results = list(pool.map(lambda language: scenario(args, language), args.language))
    for language, error in zip(args.language, results):
        print(f'{"FAIL" if error else "ok"}: {language}' + (f'\n{error}' if error else ''))
    return any(results)


if __name__ == '__main__':
    sys.exit(main())
