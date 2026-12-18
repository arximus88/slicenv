# «Надіслати на друк» з п’ятьма порадами

Перевірка в Xvfb з фіктивним A1 і маршрутом LAN. Справжній принтер, обліковий запис і мережа не потрібні. Друк не підтверджувався.

## Як повторити

Самостійний файл G-code відкривається через `load_preview` у `Workspace::open`. Для `can_send_print` потрібен `SliceState::Done`, а для діалогу ще й пластина проєкту. Тому замість встановлення рушія використано імітатор CLI за зразком `crates/slicer/tests/safe_mode.rs`. STL створює проєкт, а імітатор повертає заздалегідь нарізаний куб незалежно від моделі. Це перевірка інтерфейсу. Такий файл не слід надсилати на принтер.

Команди з кореня репозиторію після збірки `env -u LD_LIBRARY_PATH cargo build --release -p app`. Для копіювання потрібен локальний G-code зі стенда матеріалів.

```bash
D=$(mktemp -d)
O=dist/gui-review/print-dialog
mkdir -p "$O"
cp dist/prototypes/material-stand/gcode/cube-020.gcode "$D/cube.gcode"
python3 -I tools/profile-ui-fixture.py "$D/Test.stl"
cat > "$D/orca-slicer" <<'EOF'
#!/bin/sh
if [ "$1" = --export-settings ]; then echo "{}" > "$2"; exit 0; fi
if [ "$1" = --help ]; then
  echo 'OrcaSlicer-01.10.01.50
 --export-settings --slice --outputdir --load-settings --load-filaments --load-defaultfila --orient --arrange --debug --allow-newer-file'
  exit 0
fi
cp "$(dirname "$0")/cube.gcode" plate_1.gcode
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
    if kind != 'machine':
        data.update(compatible_printers=[machine], name=name+' @BBL A1')
    (path / 'test.json').write_text(json.dumps(data))
(root / 'BBL.json').write_text('{}')
PY

capture_dialog() {
  env -u LD_LIBRARY_PATH ORCA_SLICER="$D/orca-slicer" SLICENV_FAKE_PREFLIGHT=1 \
    SLICENV_FAKE_PRINT_ROUTE=lan GUI_WAIT=6 GUI_LANG="$1" GUI_SIZE="$2" \
    bash tools/gui-shot.sh "$O/$3-bottom.png" "$D/Test.stl" -- \
    key:Escape sleep:2 key:ctrl+r sleep:3 "click:$4" sleep:1 \
    "shot:$O/$3-top.png" 'key:mousemove 740 500 click --repeat 12 5'
}
capture_dialog uk_UA.UTF-8 1600x1000 uk 1015,100
capture_dialog en 1600x1000 english 400,920
capture_dialog uk_UA.UTF-8 1280x800 narrow 750,70
```

Для знімків до правки перший виклик виконувався з назвою `before` замість `uk`. Скрипт успадковує додаткові змінні, сам задає фіктивний принтер, тимчасові HOME/XDG та вимикає мережу. Після запису PNG скрипт повертав 143 під час завершення GUI через SIGTERM. Обидва PNG кожної пари відкрито й перевірено.

## Результати

Знімки збережено локально в `dist/gui-review/print-dialog/`. У кожній парі `-top` означає щойно відкритий діалог, `-bottom` — стан після прокручування вниз.

| Перевірка | Результат | Знімки |
|---|---|---|
| Початковий стан | Фраза «Друк не заблоковано» повторювалася п’ять разів. Колесо вже працювало. | `before-top.png`, `before-bottom.png` |
| Українська, 1600×1000 | Усі п’ять порад переносяться повністю. Під ними один рядок «Ці поради не блокують друк». Унизу доступні всі чотири перемикачі. | `uk-top.png`, `uk-bottom.png` |
| Англійська, 1600×1000 | Перекладено поради, підсумок, одиниці, маршрут і дії. Назви профілів і завдання збережено. | `english-top.png`, `english-bottom.png` |
| Українська, 1280×800 | Заголовок і три кнопки дій видно в обох положеннях. Нижні параметри повністю відкриваються колесом. | `narrow-top.png`, `narrow-bottom.png` |

Спільний підсумок з’являється за наявності порад або попередження про відкритий корпус. Він стосується лише рекомендацій. Доступність маршрутів і логіка надсилання не змінювалися.

Опис LAN обіцяв негайний початок друку навіть для зайнятого принтера. Український та англійський тексти тепер описують дії застосунку. Після завантаження файла надсилається команда друку (див. `crates/lan/src/lib.rs`). Обіцянку негайного старту прибрано і з варіанта для відкритого плагіна. Фактичну поведінку прошивки не перевіряли.

Огляд обмежено типовою темною темою, фіктивним зайнятим A1 та доступним LAN. Варіант з відкритим плагіном, інші теми, блокування маршрутів, довгі назви й окремий сценарій ABS на екрані не перевірено.
