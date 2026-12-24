#!/usr/bin/env bash
# Сім кадрів для магазинів і README одним прогоном (packaging/screenshots/README.md).
#
#   tools/screenshots/store.sh <slicenv> <тека сесії> <тека PNG> [light|dark] [en|uk]
#
# У <тека сесії>/home мають уже лежати: Models/*.stl, Models/chess-and-bowl.3mf (models.py, project.py)
# і .local/share/slicenv/engines/{orca/2.5.0,bambu/02.07…} — копії керованих рушіїв.
# Координати — для розгорнутого вікна 1600×900, шкіра GNOME. Сесії в різних теках можна вести паралельно.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BIN=$(realpath "$1") S=$(realpath "$2") OUT=$(realpath -m "$3") THEME=${4:-light} LANG_=${5:-en}
H=$S/home; mkdir -p "$OUT" "$H/.config/slicenv"
d() { python3 -I "$ROOT/tools/screenshots/stand.py" do "$S" "$@"; }
until_() { for _ in $(seq 120); do d state | grep -qE "$1" && return; sleep .25; done; echo "не дочекались: $1" >&2; exit 1; }
start() { # чистий запуск: свіжі налаштування, без чернеток відновлення
  d quit >/dev/null; rm -rf "$H/.local/share/slicenv/drafts"
  python3 -I - "$H" "$THEME" "$LANG_" <<'PY'
import glob, json, sys
h, theme, lang = sys.argv[1:]
e, m = h + '/.local/share/slicenv/engines', h + '/Models/'
orca = {'kind': 'orca', 'path': e + '/orca/2.5.0/AppRun', 'version': 'OrcaSlicer 2.5.0'}
bambu = {'kind': 'bambu', 'path': glob.glob(e + '/bambu/*/AppRun')[0], 'version': '02.07.01.62'}
json.dump({'active': orca, 'installed': [orca, bambu]}, open(h + '/.config/slicenv/engines.json', 'w'))
json.dump({'wizard_done': True, 'mcp_enabled': False, 'language': lang, 'theme': theme, 'open_3mf': 'project',
           'printer': 'Bambu Lab A1 0.4 nozzle', 'library_roots': [h + '/Models'],
           'recent_files': [m + f for f in ('chess-and-bowl.3mf', 'bud-vase.stl', 'chess-queen.stl', 'twist-vase.stl')]},
          open(h + '/.config/slicenv/preferences.json', 'w'))
PY
  d run SLICENV_FAKE_PRINTER=1 SLICENV_FAKE_CLOUD=connected "$BIN" "$@" >/dev/null
  until_ '"engine_loading":false'
  if [[ $# -gt 0 ]]; then until_ '"object_count":[1-9]'; fi
  sleep 1; d key super+up; sleep 1.5
}
shot() { sleep "${2:-1}"; d shot "$OUT/$1"; }

[[ -S $S/ctl ]] || { SLICENV_SKIN=gnome setsid python3 -I "$ROOT/tools/screenshots/stand.py" serve "$S" >"$S/serve.log" 2>&1 &
  for _ in $(seq 60); do [[ -S $S/ctl ]] && break; sleep .25; done; }

start                                   # Home: недавні файли, уся бібліотека, панель вибраної моделі
d click 1459 22; sleep .5; d click 900 330; sleep 1; d move 700 890; shot 01-home.png 1.5

start "$H/Models/chess-and-bowl.3mf"
d scroll 760 480 -3; d drag 900 700 890 630 middle; d click 90 166; d move 760 720; shot 02-prepare.png
d click 1400 91; d move 800 860; shot 06-engines.png; d key esc; sleep .4
d click 1400 231; sleep .8; d click 1350 678; sleep 2; d click 915 240; d move 640 860; shot 05-filament-catalog.png 1.5
d key esc; sleep .4; d click 1350 22; d move 800 895; shot 07-device.png 1.5
d click 162 22; sleep .5; d key ctrl+r; until_ '"layers":\[?[0-9]'; until_ '"can_print":true'
d drag 1182 134 1182 560; d drag 1000 760 985 735 middle; d move 850 300; shot 03-preview-layers.png
d click 696 109; sleep 1.5; d drag 1182 560 1182 120; d click 1497 22; sleep .8  # «Фото», усі шари, без панелі «Друк»
d click 290 283; sleep .4; d click 185 339; sleep .4                             # нейтральна підлога
d scroll 930 500 -5; d drag 900 740 915 745 middle; d drag 1000 760 1050 740; d move 850 790; shot 04-preview-photo.png 2
d quit >/dev/null; d stop
