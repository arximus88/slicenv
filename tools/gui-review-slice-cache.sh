#!/usr/bin/env bash
# Запускати з кореня репозиторію. Фіктивний G-code лише для перевірки GUI.
set -euo pipefail
D=$(mktemp -d)
trap 'rm -rf "$D"' EXIT
O=dist/gui-review/slice-cache
mkdir -p "$O"
cp "${1:-dist/prototypes/material-stand/gcode/cube-020.gcode}" "$D/cube.gcode"
cat > "$D/orca-slicer" <<'EOF'
#!/bin/sh
if [ "$1" = --export-settings ]; then echo '{"layer_height":"0.2","wall_loops":"2","enable_support":"0"}' > "$2"; exit 0; fi
if [ "$1" = --help ]; then
  echo 'OrcaSlicer-01.10.01.50
 --export-settings --slice --outputdir --load-settings --load-filaments --load-defaultfila --orient --arrange --debug --allow-newer-file'
  exit 0
fi
d=$(dirname "$0")
echo call >> "$d/calls"
sleep 0.6
while [ "$1" != --slice ] && [ "$#" -gt 0 ]; do shift; done
cp "$d/cube.gcode" "plate_${2:-1}.gcode"
EOF
chmod +x "$D/orca-slicer"
python3 -I - "$D" <<'PY'
import json, pathlib, sys
root = pathlib.Path(sys.argv[1]) / 'resources/profiles'
machine = 'Bambu Lab A1 0.4 nozzle'
for kind, name in [('machine', machine), ('process', '0.20mm Standard'), ('filament', 'Generic PLA')]:
    path = root / 'BBL' / kind
    path.mkdir(parents=True)
    data = dict(name=name, type=kind, instantiation='true', printer_model='Bambu Lab A1',
                nozzle_diameter=['0.4'], filament_settings_id=[name], filament_type=['PLA'])
    if kind == "process":
        data.update(layer_height="0.2", enable_support="0", wall_loops="2")
    if kind != 'machine':
        data.update(compatible_printers=[machine], name=name+' @BBL A1')
    (path / 'test.json').write_text(json.dumps(data))
(root / 'BBL.json').write_text('{}')
PY
python3 -I - "$D/Test.3mf" <<'PY'
from zipfile import ZipFile
import sys
with ZipFile(sys.argv[1],'w') as z:
    v=''.join(f'<vertex x="{x}" y="{y}" z="{a}"/>' for x,y,a in [(0,0,0),(40,0,0),(0,40,0),(0,0,40)])
    t=''.join(f'<triangle v1="{a}" v2="{b}" v3="{c}"/>' for a,b,c in [(0,2,1),(0,1,3),(1,2,3),(2,0,3)])
    items=''.join(f'<item objectid="1" transform="1 0 0 0 1 0 0 0 1 {x} 110 0"/>' for x in [110,422])
    z.writestr('3D/3dmodel.model',f'<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><object id="1" type="model"><mesh><vertices>{v}</vertices><triangles>{t}</triangles></mesh></object></resources><build>{items}</build></model>')
    plates=''.join(f'<plate><metadata key="plater_id" value="{i+1}"/><model_instance><metadata key="object_id" value="1"/><metadata key="instance_id" value="{i}"/></model_instance></plate>' for i in range(2))
    z.writestr('Metadata/model_settings.config',f'<config>{plates}</config>')
PY
cat > "$D/wrap" <<'EOF'
#!/bin/bash
exec "$PWD/target/release/slicenv" "$@" >"$(dirname "$0")/log" 2>&1
EOF
chmod +x "$D/wrap"
# gui-shot завершує GUI через SIGTERM, тому можливий статус 143.
env -u LD_LIBRARY_PATH SLICENV_PROFILE=1 SLICENV_PROFILE_ALL=1 SLICENV_BIN="$D/wrap" \
  ORCA_SLICER="$D/orca-slicer" GUI_WAIT=5 GUI_SIZE=1600x1000 GUI_LANG=uk_UA.UTF-8 \
  bash tools/gui-shot.sh "$O/07-reset.png" "$D/Test.3mf" -- key:Escape sleep:1 \
  key:ctrl+r sleep:1 "shot:$O/01-first.png" \
  click:600,101 click:66,148 click:197,922 "shot:$O/rotation.png" \
  key:ctrl+r sleep:1 "shot:$O/02-changed.png" \
  click:600,101 key:ctrl+z "shot:$O/undo.png" key:ctrl+r sleep:1 "shot:$O/03-undo.png" \
  click:600,101 click:103,172 key:ctrl+r sleep:1 "shot:$O/04-second.png" \
  click:600,101 click:101,124 key:ctrl+r sleep:1 "shot:$O/05-back.png" \
  click:600,101 click:1450,486 key:ctrl+a type:0.16 key:Return click:530,255 \
  key:ctrl+r sleep:1 "shot:$O/06-layer.png" \
  click:600,101 click:1361,354 key:ctrl+r sleep:1 || { status=$?; [[ $status == 143 ]] || exit "$status"; }
rg 'кеш нарізки|slice::(background|cache_key)' "$D/log" | tee "$O/times.log"
wc -l < "$D/calls"
test "$(wc -l < "$D/calls")" -eq 4
test "$(awk '/кеш нарізки/ {print $4, $NF}' "$D/log")" = 'запис 1)
запис 1)
хіт 1)
запис 2)
хіт 1)
запис 1)
хіт 1)'
