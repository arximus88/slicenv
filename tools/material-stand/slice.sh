#!/usr/bin/env bash
# Нарізка тіл стенда матеріалів справжнім рушієм (OrcaSlicer / Bambu Studio; skill real-engine-test): копія
# керованого рушія й тимчасовий HOME/XDG — справжні конфіги не зачіпаються.
#
#   [ENGINE=orca|bambu] [MACHINE=…] [PROCESS_S=…] [PROCESS_F=…] [FILAMENT=…] \
#       bash tools/material-stand/slice.sh [тека-виводу] [версія-рушія]
#
# Типово: ENGINE=orca, MACHINE="Bambu Lab A1 0.4 nozzle", PROCESS_S="0.20mm Standard @BBL A1",
# PROCESS_F="0.08mm Extra Fine @BBL A1", FILAMENT="Bambu PLA Basic @BBL A1",
# dist/prototypes/material-stand/gcode, Orca 2.4.2 з ~/.local/share/slicenv/engines.
# Вивід для Bambu — окрема тека, напр. gcode-bambu; для Klipper —
# MACHINE="MyKlipper 0.4 nozzle" PROCESS_S="0.20mm Standard @MyKlipper"
# PROCESS_F="0.08mm Extra Fine @MyKlipper" FILAMENT="Generic PLA @System" … gcode-klipper.
# Кроки для відсутнього профілю (PROCESS_S/PROCESS_F порожні чи немає в рушії) пропускаються.
# Пише <тіло>-<шар>[-<варіант>].gcode (витягнутий з .gcode.3mf) і slice.log. Без кайми:
# рамка G-code — саме тіло (стенд міряє грані за нею).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
OUT=${1:-$ROOT/dist/prototypes/material-stand/gcode}
ENGINE=${ENGINE:-orca}
MACHINE=${MACHINE:-"Bambu Lab A1 0.4 nozzle"}
PROCESS_S=${PROCESS_S:-"0.20mm Standard @BBL A1"}
PROCESS_F=${PROCESS_F:-"0.08mm Extra Fine @BBL A1"}
FILAMENT=${FILAMENT:-"Bambu PLA Basic @BBL A1"}
R=$HOME
case $ENGINE in
    orca)
        VER=${2:-2.4.2}
        SRC="$R/.local/share/slicenv/engines/orca/$VER"
        ENGINE_VAR=ORCA_SLICER
        ;;
    bambu)
        if [ -n "${2:-}" ]; then
            VER=$2
            SRC="$R/.local/share/slicenv/engines/bambu/$VER"
        else
            SRC=$(ls -d "$R"/.local/share/slicenv/engines/bambu/02.07.01.62-* 2>/dev/null | sort | tail -1 || true)
            VER=${SRC##*/}
        fi
        ENGINE_VAR=BAMBU_STUDIO
        ;;
    *) echo "невідомий рушій ENGINE=$ENGINE (очікується orca|bambu)" >&2; exit 1 ;;
esac
[ -n "$SRC" ] && [ -x "$SRC/AppRun" ] || { echo "немає рушія $ENGINE ${SRC:-<порожньо>}" >&2; exit 1; }
T=$(mktemp -d /tmp/material-stand.XXXXXX)
trap 'rm -rf "$T"' EXIT
mkdir -p "$OUT" "$T/stl" "$T/engine"
cp -a "$SRC" "$T/engine/$ENGINE"
python3 -I "$ROOT/tools/material-stand/make_bodies.py" "$T/stl"
# Приклад збирається один раз зі справжнім CARGO_HOME, запускається під тимчасовим HOME.
(cd "$ROOT" && cargo build --release -q -p slicer --example slice)
BIN=$(cd "$ROOT" && cargo metadata --format-version 1 --no-deps | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/release/examples/slice
have_profile() { # назва профілю процесу — чи є в рушії
    [ -n "${1:-}" ] && rg -q --fixed-strings "\"name\": \"$1\"" "$SRC/resources/profiles" --glob '*.json'
}
run() { # тіло шар-профіль варіант [--set …]
    local body=$1 proc=$2 tag=$3; shift 3
    local name="$body-$tag"
    echo "== $name" | tee -a "$OUT/slice.log"
    env HOME=$T/h XDG_CONFIG_HOME=$T/c XDG_DATA_HOME=$T/d XDG_CACHE_HOME=$T/k XDG_STATE_HOME=$T/s \
    XDG_RUNTIME_DIR=$T/r "$ENGINE_VAR=$T/engine/$ENGINE/AppRun" SLICENV_CLOUD_OFF=1 SLICENV_LAN_OFF=1 \
        "$BIN" "$T/stl/$body.stl" 1 "$MACHINE" "$ENGINE" --process "$proc" --filament "$FILAMENT" \
        --set process.brim_type=no_brim "$@" \
        --out "$T/$name.gcode.3mf" >>"$OUT/slice.log" 2>&1 || { echo "   не нарізалось (slice.log)"; return 0; }
    unzip -p "$T/$name.gcode.3mf" Metadata/plate_1.gcode >"$OUT/$name.gcode"
    echo "   $(du -h "$OUT/$name.gcode" | cut -f1)"
}
mkdir -p "$T/h" "$T/c" "$T/d" "$T/k" "$T/s" "$T/r"
chmod 700 "$T/r"
: >"$OUT/slice.log"
S=$PROCESS_S
F=$PROCESS_F
HAVE_S=0 HAVE_F=0
if have_profile "$S"; then HAVE_S=1; else echo "-- немає профілю $S — кроки 0.20 пропущено" | tee -a "$OUT/slice.log"; fi
if have_profile "$F"; then HAVE_F=1; else echo "-- немає профілю $F — кроки 0.08 пропущено" | tee -a "$OUT/slice.log"; fi
for body in sphere cylinder cube slopes overhang wedge relief tower swatch; do
    if [ $HAVE_S = 1 ]; then run "$body" "$S" 020; fi
    if [ $HAVE_F = 1 ]; then run "$body" "$F" 008; fi
done
if [ $HAVE_S = 1 ]; then
    for walls in 1 2 4; do
        run box "$S" "020-w$walls" --set process.wall_loops=$walls --set process.sparse_infill_density=15%
    done
    run vase "$S" 020 --set process.spiral_mode=1
fi
if [ $HAVE_F = 1 ]; then
    run box "$F" 008-w2 --set process.wall_loops=2 --set process.sparse_infill_density=15%
    run vase "$F" 008 --set process.spiral_mode=1
fi
# Моделі власника (якщо є): копії 3MF у тимчасовій теці, оригінали лише читаються.
# Для Bambu й інших принтерів — лише синтетичні тіла.
if [ "$ENGINE" = orca ] && [ "$MACHINE" = "Bambu Lab A1 0.4 nozzle" ]; then
MODELS=${MATERIAL_STAND_MODELS:-$R/Documents/3d-models}
own() { # файл ім’я принтер процес філамент
    local src="$MODELS/$1" name=$2
    [ -f "$src" ] || { echo "-- немає $src"; return 0; }
    cp "$src" "$T/stl/$name.3mf"
    echo "== $name" | tee -a "$OUT/slice.log"
    env HOME=$T/h XDG_CONFIG_HOME=$T/c XDG_DATA_HOME=$T/d XDG_CACHE_HOME=$T/k XDG_STATE_HOME=$T/s \
    XDG_RUNTIME_DIR=$T/r "$ENGINE_VAR=$T/engine/$ENGINE/AppRun" SLICENV_CLOUD_OFF=1 SLICENV_LAN_OFF=1 \
        "$BIN" "$T/stl/$name.3mf" 1 "$3" "$ENGINE" --process "$4" --filament "$5" --allow-newer-file \
        --out "$T/$name.gcode.3mf" >>"$OUT/slice.log" 2>&1 || { echo "   не нарізалось (slice.log)"; return 0; }
    unzip -p "$T/$name.gcode.3mf" Metadata/plate_1.gcode >"$OUT/$name.gcode"
}
# Як на знімках власника: A1 0.4, шар 0.08, профіль ABS (у «Фото» вибрано Basic).
if [ $HAVE_F = 1 ]; then own Easier_Supports_Sleepy_Fat_Capybara.3mf owner-capybara-008 "$MACHINE" "$F" "Bambu ABS @BBL A1"; fi
if [ $HAVE_S = 1 ]; then own Easier_Supports_Sleepy_Fat_Capybara.3mf owner-capybara-020 "$MACHINE" "$S" "$FILAMENT"; fi
own 4+cm+version.3mf owner-fourcm-006 "Bambu Lab A1 0.2 nozzle" "0.06mm Fine @BBL A1 0.2 nozzle" \
    "Bambu PLA Silk @BBL A1 0.2 nozzle"
fi
echo "готово: $OUT"
