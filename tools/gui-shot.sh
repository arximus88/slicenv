#!/usr/bin/env bash
# Знімок вікна Slicenv без дисплея: Xvfb + тимчасовий HOME/XDG, мережа й принтери вимкнені
# (SLICENV_FAKE_PRINTER, SLICENV_CLOUD_OFF, SLICENV_LAN_OFF, SLICENV_OFFLINE). Справжні конфіги
# не зачіпаються. Рендер — програмний (у Xvfb нема DRI3), тож кадр повільний, але повний.
#
#   bash tools/gui-shot.sh <вихід.png> [файл-моделі] [-- кроки…]
#
# Кроки виконуються по черзі після старту:
#   key:<клавіші xdotool>   напр. key:Escape, key:ctrl+s
#   click:<x>,<y>           клік лівою в координатах екрана
#   type:<текст>            набір тексту
#   sleep:<с>               пауза
#   shot:<файл.png>         проміжний знімок
# Змінні: SLICENV_BIN (типово target/release/slicenv), GUI_LANG (типово uk_UA.UTF-8),
# GUI_SIZE (1600x1000), GUI_WAIT (с до першого кроку, типово 15), GUI_PREFS (файл preferences.json
# для тимчасового HOME), GUI_LOCALES (тека мовних пакетів <код>.json), GUI_OFFLINE=0 — без режиму офлайн; тоді запит про нову версію вимкнено, якщо
# SLICENV_UPDATE_CHECK не вказує на файл із відповіддю.
# Назва вікна пишеться в <вихід.png>.title — для перевірки `set_window_title`.
set -euo pipefail
OUT=$(realpath -m "${1:?вихідний PNG}"); shift
MODEL=""
if [ $# -gt 0 ] && [ "$1" != "--" ]; then MODEL=$(realpath "$1"); shift; fi
[ "${1:-}" = "--" ] && shift
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${SLICENV_BIN:-$ROOT/target/release/slicenv}
[ -x "$BIN" ] || { echo "немає $BIN — cargo build --release -p app" >&2; exit 1; }
T=$(mktemp -d /tmp/slicenv-gui.XXXXXX)
trap 'rm -rf "$T"' EXIT
mkdir -p "$T/r" "$T/c/slicenv" && chmod 700 "$T/r"
[ -z "${GUI_PREFS:-}" ] || cp "$GUI_PREFS" "$T/c/slicenv/preferences.json"
[ -z "${GUI_LOCALES:-}" ] || cp -r "$GUI_LOCALES" "$T/c/slicenv/locales"
export SLICENV_UPDATE_CHECK=${SLICENV_UPDATE_CHECK:-off}
STEPS="$T/steps"
printf '%s\n' "$@" >"$STEPS"
cat >"$T/run.sh" <<EOF
#!/usr/bin/env bash
set -u
env -u WAYLAND_DISPLAY HOME=$T XDG_CONFIG_HOME=$T/c XDG_DATA_HOME=$T/d XDG_CACHE_HOME=$T/k \\
  XDG_STATE_HOME=$T/s XDG_RUNTIME_DIR=$T/r LANG=${GUI_LANG:-uk_UA.UTF-8} LC_ALL=${GUI_LANG:-uk_UA.UTF-8} \\
  SLICENV_FAKE_PRINTER=1 SLICENV_CLOUD_OFF=1 SLICENV_LAN_OFF=1 SLICENV_OFFLINE=${GUI_OFFLINE:-1} \\
  "$BIN" ${MODEL:+"$MODEL"} >"$T/app.log" 2>&1 &
P=\$!
sleep ${GUI_WAIT:-15}
while IFS= read -r step; do
  case "\$step" in
    key:*) xdotool key --delay 80 \${step#key:} ;;
    click:*) xy=\${step#click:}; xdotool mousemove \${xy%,*} \${xy#*,} click 1 ;;
    type:*) xdotool type --delay 40 "\${step#type:}" ;;
    sleep:*) sleep \${step#sleep:} ;;
    shot:*) import -window root "\${step#shot:}" ;;
    "") ;;
    *) echo "невідомий крок: \$step" >&2 ;;
  esac
  sleep 1
done <"$STEPS"
sleep 2
import -window root "$OUT"
xdotool search --pid \$P --name . getwindowname 2>/dev/null | head -1 >"$OUT.title" || true
kill \$P 2>/dev/null
wait \$P 2>/dev/null
EOF
chmod +x "$T/run.sh"
xvfb-run -a -s "-screen 0 ${GUI_SIZE:-1600x1000}x24" "$T/run.sh"
grep -v -e DRI3 -e 'enable DRI3' "$T/app.log" | tail -5 >&2 || true
echo "$OUT"
