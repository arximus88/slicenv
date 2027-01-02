#!/usr/bin/env bash
# Сім кадрів для магазинів і README одним прогоном (packaging/screenshots/README.md).
#
#   tools/screenshots/store.sh <slicenv> <тека сесії> <тека PNG> [light|dark] [en|uk]
#
# SEED=<бінарник прикладу seed крейта prints> — «Пристрій» показує модель поточного друку;
# без нього — фіктивний друк лише з камерою.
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
FAKE=(SLICENV_FAKE_PRINTER=1)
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
  d run "${FAKE[@]}" SLICENV_FAKE_CLOUD=connected "$BIN" "$@" >/dev/null
  until_ '"engine_loading":false'
  if [[ $# -gt 0 ]]; then until_ '"object_count":[1-9]'; fi
  sleep 1; d key super+up; sleep 1.5
}
shot() { sleep "${2:-1}"; d shot "$OUT/$1"; }

[[ -S $S/ctl ]] || { SLICENV_SKIN=gnome setsid python3 -I "$ROOT/tools/screenshots/stand.py" serve "$S" >"$S/serve.log" 2>&1 &
  for _ in $(seq 60); do [[ -S $S/ctl ]] && break; sleep .25; done; }

# Смуга внизу вікна: праву панель перемикає кнопка 1575,877 (на «Головній» і «Пристрої» — 1575,883).
start                                   # Home: недавні файли, уся бібліотека, панель вибраної моделі
d click 1575 883; sleep .5; d click 900 330; sleep 1; d move 700 850; shot 01-home.png 1.5

start "$H/Models/chess-and-bowl.3mf"
d scroll 760 480 -3; d drag 900 700 890 720 middle; d click 90 166; d move 760 760; shot 02-prepare.png
d click 1400 91; d move 800 800; shot 06-engines.png; d key esc; sleep .4
d click 1400 231; sleep .8; d click 1350 678; sleep 2; d click 915 240; d move 640 860; shot 05-filament-catalog.png 1.5
d key esc; sleep .4; d click 162 22; sleep .5; d key ctrl+r; until_ '"layers":\[?[0-9]'; until_ '"can_print":true'
d drag 1194 117 1194 506; d click 1194 706; d drag 900 760 850 735 middle; d move 850 300; shot 03-preview-layers.png
d click 1194 706; d drag 1194 506 1194 100; d click 764 117; sleep 1.5; d click 1575 877; sleep .8  # «Фото», усі шари, без панелі «Друк»
d click 290 283; sleep .4; d click 185 339; sleep .4                             # нейтральна підлога
d scroll 930 500 -5; d drag 900 740 915 745 middle; d drag 1000 760 1050 740; d move 850 790; shot 04-preview-photo.png 2

if [[ -n ${SEED:-} ]]; then             # запис журналу: друк нарізаної вище пластини 1, триває з шару 125
  sliced=$(find "$H/.cache/slicenv/sliced" -name 'chess-and-bowl-plate1.gcode.3mf' -printf '%T@ %p\n' | sort -n | tail -1 | cut -d' ' -f2-)
  rm -rf "$H/.local/state/slicenv/prints"
  env HOME="$H" XDG_STATE_HOME="$H/.local/state" "$SEED" TEST00000000 chess-and-bowl_plate_1 chess-and-bowl 1 "$sliced" >/dev/null
  FAKE=(SLICENV_FAKE_PRINTER=print SLICENV_FAKE_PRINT=from=125)
fi
start "$H/Models/chess-and-bowl.3mf"
d click 1430 22; sleep .8
if [[ -n ${SEED:-} ]]; then sleep 9; d click 420 286; sleep 3; fi
d move 800 875; shot 07-device.png 1.5
d quit >/dev/null; d stop
