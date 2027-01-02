# Тестування й бюджети продуктивності

Як перевірити, що зміна нічого не зламала й не сповільнила. Усе потрібне перед комітом — одна команда:
`bash .claude/skills/verify/verify.sh` (переклади, гігієна крейтів, clippy, тести з тимчасовим HOME, воркер, якщо його
змінено). Окремі тести теж запускати з тимчасовими `HOME` і `XDG_*`, як показано в [CLAUDE.md](../CLAUDE.md#перевірка).

Збирати в окремий каталог цілей, щоб не заважати іншим збіркам: `export CARGO_TARGET_DIR=~/.cache/slicenv-target-ci`.

| Що | Команда | Потрібно | Час |
|---|---|---|---|
| Усе перед комітом | `bash .claude/skills/verify/verify.sh` | — | холодна збірка — кілька хвилин |
| Unit- та інтеграційні тести | `cargo test --workspace` | — (GPU-тести без адаптера пропускаються) | ~2 хв збірки, секунди прогону |
| Те саме, GPU обов’язковий | `SLICENV_REQUIRE_GPU=1 cargo test --workspace` | wgpu-адаптер | |
| Воркер claude.ai | `cd relay && bun install && bun run check && bun test` ([RELAY.md](RELAY.md)) | bun, node | ~60 с |
| Переклади | `python3 -I crates/app/tools/check_translations.py` | python3 | <1 с |
| Clippy, як у CI | див. [CI](#ci) | | |
| Бюджети без вікна | `cargo run --release -p perf` | для GPU-частини — адаптер | ~10 с |
| Стенди завантаження | [нижче](#стенди-завантаження) | свій G-code чи 3MF; `load_bench` — адаптер | секунди |
| GUI-бенч | `tools/bench/gui-bench.sh` | Xvfb, xdotool, release-збірка | ~1 хв |
| Порівняння з Bambu Studio / OrcaSlicer | `tools/bench/compare.sh` ([BENCHMARK.md](BENCHMARK.md)) | mutter, xdotool, xprop, рушії в `~/.local/share/slicenv/engines` | ~30–40 хв |
| Приймальні сценарії UI | `crates/app/verification/*.py` | Xvfb, xdotool, фікстури з docstring | різний |
| G-code Slicenv проти Bambu Studio / OrcaSlicer | `python3 -I tools/gcode-diff.py A B` ([нижче](#порівняння-g-code-з-оригінальним-рушієм)) | python3 | секунди |

## Unit- і GPU-тести

`cargo test --workspace` — усі крейти. Тести, яким потрібен wgpu-адаптер (рендер у
`crates/viewer`), беруть рендерер через `viewer::test_renderer(name)`: без адаптера він
друкує `SKIP <name>: немає wgpu-адаптера …` у stderr і тест проходить. Побачити пропуски:
`cargo test -p viewer -- --nocapture 2>&1 | grep SKIP`. На машині, де GPU є обов’язково,
`SLICENV_REQUIRE_GPU=1` робить пропуск провалом; `verify.sh` ставить його сам, якщо є `/dev/dri/renderD*`
(дозволити пропуск — `SLICENV_REQUIRE_GPU=0`). Відтворити CI без GPU локально:
`WGPU_BACKEND=metal cargo test --workspace` (на Linux такого бекенду немає → адаптера немає).

Новий GPU-тест пиши так:

```rust
let Some(mut renderer) = viewer::test_renderer("my_test") else {
    return;
};
```

`#[ignore]` мають тести з зовнішніми фікстурами або вимірами часу:
`project::orient` (release-вимір), `geometry/tests/boolean.rs` (`GEOMETRY_ANGEL_FIXTURE`),
`app/src/migration.rs` (`ANGEL_MIGRATION_FIXTURE` + Orca CLI),
`settings/tests/guard_profiles.rs` (`SLICENV_GUARD_PROFILES='bambu=<…/resources/profiles>;orca=<…>'`
— запобіжники на копіях системних профілів, без хибних тривог),
`slicer/tests/preset_export_engine.rs` (експортований власний пресет ріже справжній
OrcaSlicer ≥ 2.5 CLI; `SLICENV_TEST_ENGINE=<AppRun>` або керований рушій, див.
[PROFILE-LIBRARY.md](PROFILE-LIBRARY.md#engine-check)), а також довгий мутаційний
фазинг парсера 3MF — `project/tests/threemf_fuzz.rs`
(`threemf_parser_survives_long_mutation_fuzz`; короткий прогін іде у звичайних тестах),
а також довгий monkey-прогін редагування проєкту — `project/tests/edit_monkey.rs`
(`edit_monkey_long`; короткий `edit_monkey_short` іде у звичайних тестах).
Запуск: `cargo test -p <crate> -- --ignored` з відповідною змінною.

Довгий фазинг 3MF (кількість ітерацій — `SLICENV_3MF_FUZZ_ITERATIONS`, типово
1 000 000 ≈ дві хвилини; seed генератора — `SLICENV_3MF_FUZZ_SEED`):

```bash
SLICENV_3MF_FUZZ_ITERATIONS=4000000 cargo test -p project --test threemf_fuzz -- --ignored --nocapture
```

Monkey-тест редагування проєкту (випадкові операції `edit.rs`, інваріанти після кожного
кроку, undo/redo й round-trip 3MF кожні 25 кроків): кількість кроків —
`SLICENV_EDIT_MONKEY_STEPS` (типово 20 000), seed — `SLICENV_EDIT_MONKEY_SEED`.

```bash
SLICENV_EDIT_MONKEY_STEPS=20000 cargo test -p project --test edit_monkey -- --ignored --nocapture
```

Режим «Повністю офлайн» у тестах — лише `paths::offline::force_for_thread(true)` (діє на свій
потік), не глобальний `paths::offline::set`: інакше паралельні тести побачать вимкнену мережу.
`SLICENV_OFFLINE=1` вмикає режим для запуску застосунку без зміни налаштувань ([OFFLINE.md](OFFLINE.md)).

Тести зі справжнім рушієм (`*_engine.rs`, `engine_presets.rs`, `custom_base.rs`, `compare_real.rs`,
`condition_on_profiles.rs`) — `#[ignore]`: `verify` і CI їх не виконують, запуск — `-- --ignored`. Без рушія вони падають,
а не проходять мовчки. Проганяти після змін у нарізці й перед релізом.

`crates/slicer/tests/engine_presets.rs` (skill `real-engine-test`) ще й ріже власним
принтером («Створити принтер»: дельта `inherits` + `from: User` з іншим столом і висотою) —
`printer_settings_id`, `printable_area`, `printable_height` у CONFIG_BLOCK, G-code від бази.

`crates/slicer/tests/layer_ranges_engine.rs` (ті самі `SLICENV_REGRESSION_ENGINES`) — діапазон висот без
`layer_height`, на якому самі рушії падають із сигналом 11: нарізається, стінки й заповнення діють до верху деталі.

<a id="object-ids"></a>
`crates/mcp/tests/object_ids_engine.rs` (ті самі `SLICENV_REGRESSION_ENGINES`; типово — найновіший керований
рушій кожного виду) — номер деталі однаковий у мітках G-code, `slice_info.config` і `pick_N.png` та належить
деталі, яка стоїть на цьому місці в проєкті: копії, дві пластини, 64 деталі, налаштування об’єкта, друк по
об’єктах, сумісний режим. Номери веде рушій, а чиї вони — `mcp::part_ids` дізнається з місця зовнішніх стінок.
Якщо певності немає (деталі одна над одною, понад 64), `slicer::object_ids::skippable_ids` порожній. Тут же —
що всі копії об’єкта дістають його налаштування й у проєкті, створеному в Slicenv (`copy_settings.rs`).
OrcaSlicer малює `pick_N.png` лише з дисплеєм; без вікна на робочому столі —
`WLR_BACKENDS=headless cage -- <команда>` із власним `XDG_RUNTIME_DIR`.

`crates/mcp/tests/fit_engine.rs` (ті самі `SLICENV_REGRESSION_ENGINES`) — чи ріже рушій модель, яку зменшила порада
«Зменшити до N %»: шари 0.08–0.28, X/Y і Z, підкладка, спідниця, заборонені зони. Довго, тож ділиться на
окремі процеси: `SLICENV_FIT_SHARD=1/4` … `4/4`.

`crates/mcp/tests/ready_file_engine.rs` (ті самі `SLICENV_REGRESSION_ENGINES`) — чи читаються готові `.gcode.3mf` обох
рушіїв: одна й три пластини, A1 mini, сопло 0.6, два філаменти. `SLICENV_READY_FILES=<тека>` лишає ці файли для
сценаріїв вікна («Готовий файл» нижче).

`crates/mcp/tests/gcode_injection_engine.rs` (ті самі `SLICENV_REGRESSION_ENGINES`) — чи стає назва або рядковий
параметр із переведенням рядка командою в G-code. Через Slicenv — ні. Для порівняння друкує й поведінку самих
рушіїв: назва об’єкта з чужого 3MF (Orca) і `filament_type` (обидва) потрапляють у виконувані рядки.

`crates/mcp/tests/own_engine.rs` — нарізка власним рушієм поруч з OrcaSlicer: `SLICENV_OWN_ENGINE=<slicenv-engine>
SLICENV_REGRESSION_ENGINES="orca=<AppRun>"`. Дві пластини: межі, нагрів, пластик, час; відмови й
попередження до нарізки. Що й чому порівнюється — [OWN-ENGINE.md](OWN-ENGINE.md).

## Місце на диску

Заміри 31.12.2026, `cargo test --workspace --no-run` з нуля, 8 потоків:

| Налагоджувальні дані | Збірка на диску | З нуля | Після правки в `settings` |
|---|---|---|---|
| повні (типово в cargo) | 27,5 ГБ | 516 с | 14 с |
| лише номери рядків свого коду (`[profile.dev]` у `Cargo.toml`) | 8,2 ГБ | 444 с | 9 с |

- forge 0.3.0 (необов’язковий, `~/.forge`; плагіни для Rust 1.101.0, 1.100.1, 1.99.1) збирає тести для `verify`. 31.12.2026, 8 потоків: з нуля
  198 с проти 313 с у cargo, другий worktree 61 с і +1,9 ГБ, усі тести проходять. Програма з нього місцями повільніша
  (`pick: line point` удвічі), тому `perf`, пакети й перевірка перед релізом (`verify.sh --cargo`) — лише звичайний cargo.
  Ліміт кешу: `forge store config set --max-size 15G`.
- Для gdb чи lldb повні дані вмикаються разово: `CARGO_PROFILE_DEV_DEBUG=full cargo build`. Повертати їх у `Cargo.toml` не слід.
- Cargo не видаляє збірку старих ревізій. Це робить `tools/clean-builds.sh`: `verify` запускає його наприкінці, і понад 20 ГБ
  (`SLICENV_BUILD_LIMIT_GB`) він прибирає спершу збірку крейтів Slicenv, потім решту. Поки працює cargo, скрипт нічого не чіпає.
- Окремий `CARGO_BUILD_BUILD_DIR` для паралельної перевірки — щонайбільше один на завдання; після завдання його видаляють.
- `/tmp` може лежати в RAM. Нарізки, G-code, пакети й копії бінарників — у `~/.cache/slicenv-tests/<завдання>`, після роботи видалити.
- `dist/<хеш>` пробних пакетів: лишаються встановлений і найновіший; `stage/`, `src/` і `pkg/` після збірки не потрібні.

## Бюджети без вікна: `perf`

```bash
cargo run --release -p perf                      # порівняти з bench/baselines.json
cargo run --release -p perf -- --update-baseline # переписати розділ headless
cargo run --release -p perf -- --no-gpu --only bounds
cargo run --release -p perf -- --invariants-only # як у CI
```

Сцена — процедурна UV-сфера 1 000 000 △ (1000 × 501, радіус 40 мм) на одній пластині.
Метрика — медіана N ітерацій (p95 для довідки). Провал (вихід 1), якщо медіана
більша за `max(tolerance × baseline, baseline + floor_ms)` (зараз 2× і 0.05 мс; поріг
`floor` гасить шум мікросекундних метрик) **або** порушено інваріант. Метрика без
baseline позначається «нова» і не валить. Debug-збірка друкує попередження: числа
непорівнянні.

Інваріанти не залежать від машини, тож CI перевіряє лише їх (`--invariants-only`):

- рамка інстанса з `project::bounds_cache` після перенесення точна (дорівнює
  `Project::instance_bounds`);
- `bounds_cache::refresh` після перенесення ≤ max(1 % холодного, 0.05 мс) — записи
  перевикористовуються, вершини не перебираються;
- `Project::translate` ≤ 0.05 мс — не залежить від розміру меша;
- `pick: hover …` ≤ 1 мс — вибір під курсором (`viewer::pick`) на торі з 1 М △: влучання,
  просвіт і край просвіту, де шукається дрібна деталь за кілька пікселів;
- `pick: line point …` ≤ 15 мс — точка обертання й зуму «Перегляду» (`viewer::line_pick`): промінь
  крізь понад мільйон сегментів, раз на жест.

GPU-сценарії (без адаптера — «пропущено»): офскрін-кадр 1300 × 900 з
`set_volume_mesh` + `set_scene_items`, як у застосунку; камера трохи обертається щокадру.

### Бюджети на цій машині

Ryzen 7 7840HS / Radeon 780M (RADV), 2026-11-04, `bench/baselines.json`:

| Метрика (1 М △) | baseline p50, мс | межа, мс | Де в застосунку |
|---|---:|---:|---|
| GPU-кадр: encode+submit (CPU) | 0.095 | 0.19 | кожен кадр в’юпорта (`viewer::encode_submit`) |
| GPU-кадр: encode+submit+readback | 2.33 | 4.66 | кадр орбіти без GPUI |
| Кадр перетягування: `set_scene_items(1)` + кадр | 2.18 | 4.37 | кадр живого перетягування |
| `Renderer::set_scene_items(1)` / `(1000)` | 0.0006 / 0.009 | 0.05 / 0.06 | кожен кадр перетягування |
| `Renderer::set_volume_mesh` (завантаження 72 МБ) | 29.2 | 58.5 | відкриття, зміна меша |
| `viewer::local_mesh` | 30.4 | 60.7 | відкриття, зміна меша |
| `viewer::plates_of` | <0.001 | 0.05 | `project_changed` |
| `bounds_cache::refresh` холодний | 3.14 | 6.29 | зміна форми (поворот, масштаб, меш) |
| `bounds_cache::refresh` після перенесення | 0.0002 | 0.05 | кожна правка, перетягування |
| `Project::translate` | <0.0001 | 0.05 | кожна правка |
| `Project::plate_bounds` (hit-test) | 0.78 | 1.56 | mouse-move над сценою |
| правка + undo-знімок (клон, translate, `History::record`) | 0.57 | 1.14 | кожна правка (переважно `Project ==`) |
| `History::undo` | <0.0001 | 0.05 | Ctrl+Z |

## Стенди завантаження

Порівнюють дві збірки на справжніх файлах, без порогів і baseline. Потоків менше — `taskset -c 0-3 …`
(кількість ядер програма бере з дозволених процесу). «До» й «після» запускати поперемінно й брати
медіану: чуже навантаження псує паралельні варіанти сильніше.

```bash
cargo build --release -p gcode --example parse_bench -p viewer --example load_bench \
  -p project --example load_3mf -p slicer --example store_bench
B=target/release/examples
$B/parse_bench plate.gcode 7            # читання й розбір, мс
$B/parse_bench hash a.gcode b.gcode     # контрольні суми траєкторій: дві збірки мають збігтися
$B/load_bench plate.gcode 7             # розбір, звичайні шари, «Фото», обидва буфери разом, мс
$B/load_bench plate.gcode peak both     # найбільша пам’ять (або peak one — буфери по черзі)
$B/load_bench plate.gcode frames photo slider   # час кадру: повзунок шарів у «Фото»
$B/load_3mf model.3mf 7                 # відкриття 3MF, мс, і контрольна сума сіток
# лише з тимчасовими HOME/XDG_* (skill real-engine-test):
$B/store_bench orca=/шлях/AppRun 7 hash # каталог профілів: reload у фоні, rescan_own у вікні
```

Останні числа — [research/v020-perf.md](research/v020-perf.md).

## GUI-бенч: `tools/bench/gui-bench.sh`

```bash
cargo build --release -p app
tools/bench/gui-bench.sh                   # виміряти й порівняти
tools/bench/gui-bench.sh --update-baseline # переписати розділ gui
tools/bench/gui-bench.sh --keep            # лишити тимчасову теку (логи, знімки)
tools/bench/gui-bench.sh --binary PATH     # інший бінарник (типово $CARGO_TARGET_DIR/release/slicenv)
```

Що робить:

1. Генерує STL сфери 1 М △ (`tools/bench/sphere_stl.py`, 50 МБ) у тимчасовій теці.
2. Ізолює **всі чотири** `XDG_CONFIG_HOME` / `XDG_DATA_HOME` / `XDG_CACHE_HOME` /
   `XDG_STATE_HOME` у тимчасових теках. Конфіг користувача (`~/.config/slicenv`, інакше
   `~/.config/bambu-lab`) копіюється одразу в тимчасовий `config/slicenv` без `mcp-token`,
   з `left_drag_moves=true` і `mcp_enabled=false`. Міграція `bambu-lab → slicenv` тому
   ніколи не бачить справжніх тек; наприкінці скрипт звіряє список справжніх тек продукту
   до й після і повертає 3, якщо щось змінилось.
3. Піднімає власний Xvfb 1600 × 1000 на першому вільному дисплеї від `:93`, запускає
   застосунок із `SLICENV_PROFILE=1 SLICENV_PROFILE_ALL=1 SLICENV_CLOUD_OFF=1`, чекає
   першого кадру й тиші в лозі.
4. Перетягування: натискання на сфері (`DRAG_XY`, типово `790 540`), 80 кроків по (3, 1)
   через 30 мс. Орбіта: з порожнього місця над столом (`ORBIT_XY`, типово `450 300`),
   120 кроків по (4, 1) через 25 мс. Спершу перетягування — сфера ще там, де її
   поставило відкриття.
5. `tools/bench/stats.py` бере лише spans між початком і кінцем жесту, друкує
   n/avg/p50/p95/max для кожного й порівнює бюджетовані з розділом `gui`.
6. Зупиняє тільки свої процеси за PID (ні `pkill -f`, ні чужі `slicenv`/`Xvfb`).

Прогін недійсний (вихід 2), якщо жест не зробив свого: в орбіті менше 30 кадрів або
є `live_drag_begin` (натиснули на об’єкт); у перетягуванні немає `live_drag_begin`
чи `project_changed`. Змінилась розкладка — перевір точки знімками з `--keep`
(`out/start.png`, `out/drag.png`, `out/orbit.png`) і задай `DRAG_XY`/`ORBIT_XY`.

Межа: `min(budget_ms, max(2 × baseline, baseline + 0.05))`. Spans з менш ніж 5
зразками за прогін (відпускання після перетягування, `live_drag_begin`) порівнюються
лише з абсолютним `budget_ms` — для одного зразка 2× — це шум.

| Фаза / span | baseline avg, мс | межа, мс | Абсолютний бюджет |
|---|---:|---:|---|
| орбіта `viewport::frame` | 3.0 | 6.0 | 16.7 (60 к/с) |
| орбіта `Workspace::render` | 0.28 | 0.57 | 8 |
| перетягування `viewport::frame` | 2.9 | 5.8 | 16.7 |
| перетягування `Workspace::render` | 0.28 | 0.56 | 8 |
| `live_drag_begin` | ≈0.01 | 1.0 | 1.0 |
| відпускання: `refresh_plate_mesh` | ≈0.06 | 2.0 | 2.0 |
| відпускання: `project_changed` | ≈0.8 | 2.0 | 2.0 |

Xvfb не має DRI3, але wgpu рендерить поза екраном через Vulkan напряму, тож це
справжній GPU-час. Числа чутливі до навантаження хоста: при load ≈ 25 орбіта давала
4.7 мс замість 3.0. Baseline записуй на спокійній машині.

## Орбіта Preview (G-code)

```bash
# Без зовнішніх фікстур: 636 шарів синтетичної ажурної оболонки.
cargo run --release -p perf -- --only Preview
# Справжня нарізана angel_medium; baseline синтетики тут не порівнюємо.
SLICENV_PERF_GCODE=/tmp/pp/angel.gcode cargo run --release -p perf -- --only Preview --invariants-only
# Повний шлях UI → GPU → readback, зі знімками й ізольованим конфігом.
tools/bench/gui-bench.sh --preview /tmp/pp/angel.gcode --keep
```

`perf` окремо міряє одноразову побудову/завантаження, орбіту з LOD, без LOD і після
25 мс простою (зміна частоти iGPU). Для стандартної орбіти й кадру після простою
абсолютний бюджет — 16.7 мс, разом із відносним 2× від baseline. Оновлення baseline
зберігає `budget_ms`. Ціль на ненавантаженій Radeon 780M — близько 3 мс.

У GUI фаза `preview_orbit`: ≥30 `viewport::frame`, ≥20 `viewer::gpu_frame`, без
`live_drag_begin`. `viewer::gpu_frame` — час від подання до обробки готового readback;
включає затримку опитування UI, а не лише виконання шейдера. CPU-span `viewport::frame`
сам по собі не показує затримки асинхронного GPU. Бюджети: кадр і GPU — 16.7 мс,
`Workspace::render` — 8 мс, також діє відносний поріг 2×.
Для повільного початкового рендерера збільшуй тривалість жесту через
`PREVIEW_ORBIT_DELAY=0.1` (ті самі 120 позицій, довший інтервал); обидві версії порівнюй
з однаковим інтервалом. Недостатня кількість кадрів — недійсний прогін, а не успіх.

PNG без вікна: `cargo run --release -p viewer --example gcode_preview -- FILE OUT.png`.
`CAM="yaw,pitch,distance[,x,y,z]"` задає однаковий крупний план; `NO_LOD=1` вимикає
спрощення, `FLAT_LINES=1` дає неосвітлену схему кольорів. LOD має допуск 0.05 мм,
працює лише на дальньому плані; краї діапазонів шарів/рухів завжди у повній деталізації.

## Тестовий seam: стан UI

`Workspace::ui_state` (`crates/app/src/ui_state.rs`) збирає один JSON: сторінка, мова,
камера `[yaw, pitch, distance, tx, ty, tz]`, прямокутник в’юпорта, вибір і його
рамки, повзунки Preview, перетин, налаштування, рушій. Окремий об’єкт `shell` — оболонка:
режим (`home/prepare/preview/device`), стиснення панелі режимів (`project_bar`: `full` або `icons`,
`null` поза сторінками проєкту), її рамка й ширина центру, доки, смуга під сценою
(`ready`: `[крок, текст, підпис кнопки, чи активна]`), тексти сповіщень (`toasts`), стан нарізки й
друку, відкрита модалка. Два споживачі:

- `SLICENV_UI_TRACE=1` — рядок `UI_TRACE {json}` у stderr **лише коли стан змінився**
  (перевірка на кінці малювання в’юпорта й кадру вікна). Без змінної цикл кадру платить одне читання
  статичного прапорця. Скрипти `crates/app/verification/*.py` беруть останній рядок,
  тож формат лишився той самий. Пакунки окремо пишуть `PACKAGE_TRACE`.
- MCP-інструмент `ui_state` (read-only) — той самий об’єкт на запит. Є лише в
  застосунку з увімкненим MCP (Налаштування → «Claude і MCP»); `slicenv-mcp` без вікна його не
  показує ([MCP.md](MCP.md)). Скрипту не треба парсити лог: `tools/call ui_state`.

## Приймальні сценарії UI

⚠️ У Xvfb 26.1 вказівник не заходить далі x = 1279, хоч би яким широким був екран: клік праворуч потрапляє в x = 1279, і здається,
ніби поля в широкому вікні не працюють. Для кліків беріть вікно завширшки до 1280 px, а ширші — лише для знімків.

`crates/app/verification/*.py` — xdotool-сценарії на ізольованому Xvfb. Аргументи,
фікстури й розмір вікна описано в docstring кожного (`python3 -I <script> --help`).
Вони не входять у CI: потрібні справжні рушії або моделі й фіксовані піксельні координати.

`project_bar.py` — панель режимів (`crates/app/src/project_bar.rs`) і смуга «Готово до друку»
([READY-STRIP.md](READY-STRIP.md)): перемикання Підготовка/Перегляд кліком і клавішами, відсутність панелі на «Головній» і
«Пристрої», жести на панелі не рухають камеру, доки й режими не зсувають панель з осі
вікна, ширини вікна 1560 → 960 (панель ціла, в межах центру, поверх верху сцени),
`--scale` для `GPUI_X11_SCALE_FACTOR=1.25/1.5`. Моделі досить
будь-якої (кубик STL); з рушієм у тимчасовому `XDG_DATA_HOME` сценарій ще нарізає кнопкою смуги й
відкриває діалог друку фіктивного принтера, не підтверджуючи його.

`tabs.py` — вкладки, діалоги й кілька проєктів: діалог, «Зберегти як», число в полі, мініатюри
й панель інструмента лишаються у своєму проєкті, а клавіші сцени не діють під діалогом; з діалогу
виводять хрестик, Escape і Tab + Enter, Enter — головна дія (а незворотну лише скасовує), клавіші
діють одразу після зміни сторінки й після поля з числом; закриття вікна й вихід не гублять
незбережене. G-code, яким запустили програму, показано; «Перегляд» приймає перетягнуті файли;
стіл після роботи у фоні той самий. Сам
запускає Xvfb, приватну шину D-Bus з підставним порталом файлів і застосунок із тимчасовим HOME,
сам робить моделі; `--engine <AppRun>` додає сценарії з профілями. Близько пів хвилини:
`python3 -I crates/app/verification/tabs.py --binary target/debug/slicenv --output /tmp/tabs`.

`tools/gui-shot.sh <вихід.png> [модель] [-- кроки…]` — довільний знімок без сценарію: Xvfb,
тимчасові HOME/XDG, `SLICENV_FAKE_PRINTER`, мережа вимкнена, українська локаль. Кроки —
`key:Escape`, `click:x,y`, `type:…`, `sleep:с`, `shot:файл.png`; назва вікна — у
`<вихід.png>.title`. 3D малюється (RADV офскрін), Xvfb лише без DRI3 для показу. Рушія в
тимчасовому HOME нема — нарізки не буде.

Фіктивні дані для «Пристрою» й майстра — без мережі, плагіна й принтерів (лише разом із
`SLICENV_CLOUD_OFF=1` / `SLICENV_LAN_OFF=1`):

| Змінна | Що дає |
|---|---|
| `SLICENV_FAKE_PRINTER=1` (`=idle`) | один хмарний принтер зі статусом, історією, мініатюрою |
| `SLICENV_FAKE_PRINTER=print`, `SLICENV_FAKE_PRINT=…` | фіктивний друк найновішого запису журналу, [нижче](#друк-наживо-в-3d) |
| `SLICENV_FAKE_PRINT_MODEL=<код>` | разом із `SLICENV_FAKE_PRINTER`: діалог друку вважає, що файл нарізано для цієї моделі (`N7`, `C12`…) — попередження про іншу модель |
| `SLICENV_FAKE_PRINTERS=N` | ще N−1 фіктивних принтерів (масштаб списку доку) |
| `SLICENV_FAKE_FOUND=N` | N «знайдених у мережі» Bambu (LAN вимкнено) |
| `SLICENV_FAKE_CLOUD=cloud-off\|login\|no-server\|connecting` | стан рядка Bambu Cloud |
| `SLICENV_FAKE_CLAUDE=asks\|slicing\|editing\|ready\|connecting\|lost\|paused` | Claude у заголовку вікна в заданому стані, без сервера (`claude_indicator.rs`) |
| `SLICENV_FAKE_ACCOUNT=none\|out\|browser\|finishing\|denied\|account-full\|loading\|empty\|one\|list\|adding\|full` | вхід через Google у «Claude і MCP» → «Claude вже працює з іншим комп’ютером» у заданому стані, без сервера й без запису в `mcp-claude.json` (`claude_account::demo_view`); `+claude` наприкінці — Claude уже підключено до цього комп’ютера. Потрібне `"mcp_relay_enabled": true` у тимчасовому `preferences.json`. Кнопки звертання до сервера відповідають «Немає зв’язку» |
| `SLICENV_FAKE_PRINT_ROUTE=<стан>[+abs]` | діалог «Надіслати на друк» фіктивного принтера в заданому стані маршрутів (`print_paths::demo`: `connect`, `lan`, `lan-offline`, `lan-found`, `cloud`, `cloud-setup`, `cloud-connecting`, `cloud-offline`, `open-plugin`, `none`, `none-download`); `+abs` — ще й попередження про матеріал. Головна кнопка лише закриває діалог, а в `cloud` — ще й показує «Хмарний друк недоступний» |
| `SLICENV_FAKE_PREFLIGHT=1` | разом із `SLICENV_FAKE_PRINTER`: діалог друку з усіма порадами перед відправкою (`device/preflight.rs`) на вигаданих даних — сопло 0.6 проти 0.4, Cool Plate 65 °C проти вибраного Textured PEI, PETG проти котушки PLA; зайнятий принтер — зі стану фіктивного |
| `SLICENV_WIZARD_DEMO=login\|session\|plugin` | стани форми входу в майстрі |
| `SLICENV_NO_SYSTEM_THEME=1` | не стежити за темою системи (портал, Omarchy) |
| `SLICENV_THEME_POLL_MS=<мс>` | як часто звіряти тему Omarchy, типово 2000 |
| `SLICENV_CLOUD_ONLY=1` | діагностика без вікна: лише потік хмари, повідомлення — у stderr. **Звертається до Bambu Cloud**, запускає тільки людина |
| `SLICENV_CAMERA_TEST=1` | разом із `SLICENV_CLOUD_ONLY`: через 15 с сам вмикає камеру **справжнього** принтера |
| `SLICENV_CLOUD_PRINT=1` | відкриває в діалозі хмарний маршрут друку, який закритий плагін відхиляє з кодом −26. Лише для людини |
| `SLICENV_SKIN=gnome\|zed` | форми й палітра незалежно від середовища: `gnome` — заголовок, вкладки й плаваючі панелі як у libadwaita з палітрою Adwaita (типово лише коли `XDG_CURRENT_DESKTOP` містить `GNOME`), `zed` — щільний вигляд Zed |

## Сповіщення про нову версію

Автотести (`cargo test -p app --bin slicenv updates::`) у мережу не ходять: транспорт вигаданий. Для застосунку:

| Змінна | Що дає |
|---|---|
| `SLICENV_UPDATE_CHECK=off` | жодних запитів про нову версію; «Перевірити зараз» пояснює, що перевірку вимкнено |
| `SLICENV_UPDATE_CHECK=<файл>` | замість запиту — відповідь GitHub `releases/latest` із файлу (`tag_name`, `body`, `assets[].name`); файлу немає — як без зв’язку. Добова пауза, перемикач і режим офлайн діють |
| `SLICENV_UPDATE_INSTALL=aur\|deb\|rpm\|flatpak\|snap\|nix\|other\|direct` | вигаданий спосіб встановлення — підказка замість кнопки завантаження |

Debug-збірка без `SLICENV_UPDATE_CHECK` сама на GitHub не звертається, release — звертається, тож сценарії й
знімки ставлять `off`. Знімок смуги (потрібні пройдений майстер і вимкнений офлайн):

```bash
echo '{"tag_name":"v9.0.0","body":"## What'"'"'s new\n- **One.** Text."}' > /tmp/new.json
echo '{"wizard_done":true,"language":"uk","theme":"light"}' > /tmp/prefs.json
GUI_PREFS=/tmp/prefs.json GUI_OFFLINE=0 SLICENV_UPDATE_CHECK=/tmp/new.json SLICENV_UPDATE_INSTALL=aur \
  bash tools/gui-shot.sh /tmp/home.png
```

## Швидкий перегляд шарів

`crates/app/src/fast_preview.rs` запускає окремий рушій [slicenv-engine](https://github.com/arximus88/slicenv-engine)
(Linux і Windows x86-64). Справжній рушій: `SLICENV_FAST_PREVIEW_ENGINE=<slicenv-engine> cargo test -p app
--bin slicenv real_engine_gives_layers -- --ignored`; встановлення з GitHub —
`SLICENV_LIVE_INSTALL=slicenv:v0.1.0 cargo test -p app --bin slicenv live_install -- --ignored --nocapture`.
Час у застосунку — `SLICENV_PROFILE=1`: `slice::fast_preview` під час нарізки, `preview::instant` до неї.

### Шари до нарізки

З увімкненим «Швидким переглядом» сторінка «Перегляд» сама малює шари ненарізаної пластини
(`Workspace::ensure_instant_preview`, викликається щокадру й доводить показане до потрібного стану).

- **Коли малює.** Після зміни моделі чи параметрів, від яких залежать самі шари: висоти, ширина лінії, кількість
  периметрів і суцільних шарів. Число з поля діє, коли поле втрачає фокус або натиснуто Enter, тож набір
  нічого не перемальовує. Нове креслення зупиняє попереднє, і його результат відкидається.
- **Коли не малює.** Нарізка чинна; зміна шарів не торкається (температура): лишається G-code рушія; пластина порожня;
  нарізка не вдалася: видно картку з причиною; відкрито «Фото» нарізаної пластини або готовий G-code з файлу.
- **Чим відрізняється від нарізки.** Панель ліворуч зветься «Попередній вигляд»; часу, ваги, швидкостей і
  температур немає, «Фото» недоступне, у смузі під сценою — «Нарізати». Друк і експорт беруть лише `SliceState::Done`.
- **Що саме видно.** Поруч із рушієм є `slicenv-preview` (випуски slicenv-engine від 0.3.0) — периметри
  й суцільні шари; немає — лише зовнішні периметри, і панель про це каже. Заповнення, підтримок, параметрів окремих
  об’єктів і діапазонів висот у цьому вигляді немає.
- **Поки малює.** Шари зміненої моделі зникають одразу. Після зміни параметра попередні шари лишаються до появи нових,
  а в рядку шару крутиться спінер. Креслення, довше за 10 с, скасовується, і видно силует моделі.

Перевірка у вікні — `crates/app/verification/instant_preview.py` (фіктивний принтер, тимчасовий HOME, справжній Bambu
Studio, близько пів хвилини). Після кожного сценарію весь `UI_TRACE` перевіряється: доки шари не з нарізки, друк недоступний.

```bash
python3 -I crates/app/verification/instant_preview.py --binary target/release/slicenv \
  --engine <AppRun Bambu Studio> --preview <тека з slicenv-engine і slicenv-preview> --output /tmp/instant
```

## Порівняння G-code з оригінальним рушієм

`tools/gcode-diff.py` перевіряє, що Slicenv дає той самий G-code, що й GUI Bambu Studio чи
OrcaSlicer. Вхід — `.gcode` або `.gcode.3mf` (з архіву береться `Metadata/plate_N.gcode`,
кілька пластин — `--plate N`). Лише стандартна бібліотека Python.

1. У Bambu Studio (OrcaSlicer) відкрити проєкт, нарізати пластину, «Файл → Експорт →
   Export plate sliced file» → `orig.gcode.3mf`.
2. Той самий проєкт з тим самим принтером, філаментом і процесом нарізати в Slicenv:
   «Перегляд» → «Експортувати…» → `slicenv.gcode.3mf`.
3. Порівняти:

```bash
python3 -I tools/gcode-diff.py orig.gcode.3mf slicenv.gcode.3mf          # звіт
python3 -I tools/gcode-diff.py orig.gcode.3mf slicenv.gcode.3mf --json   # для скриптів
python3 -I tools/gcode-diff.py A B --ignore-key 'filament_settings_id' --all
```

Що відкидається як шум: заголовок з версією й датою, мініатюри (`THUMBNAIL_BLOCK`,
`thumbnail_* begin/end`), абсолютні шляхи Unix і Windows, дати й час у коментарях,
службові коментарі поза блоками, маркери прогресу `M73` (`--keep-m73` — лишити).
Порівнюються:

- **CONFIG_BLOCK** — параметри, з якими різав рушій. Друкується першим: різні параметри —
  головна причина різного G-code (інший пресет, перевизначення в 3MF, версія рушія).
- **Підсумки** — шари, оцінка часу, довжина й вага філаменту (заголовок Bambu або
  підсумки Orca наприкінці файлу), Z кожного шару.
- **Траєкторії** — пошарово (`; CHANGE_LAYER`), перший різний шар і рядки в обох файлах,
  кількість різних рядків і шарів.

Вердикт (код виходу 0 / 1, помилка входу — 2): `identical` — ідентичні після
нормалізації; `config_differs` — список різних параметрів; `trajectory_differs` —
параметри однакові, траєкторії ні.

**Рушії не однаково детерміновані.** Перевірено 2026-11-09 на тому самому 3MF (A1,
0.20mm Standard, 200 шарів) з тимчасовим HOME:

| Рушій | Два прогони CLI | Результат |
|---|---|---|
| OrcaSlicer 2.4.2 | `identical` | 49 241 рядок однаковий |
| Bambu Studio 02.07.01.62 (3 прогони попарно) | `trajectory_differs` | 162–224 рядки з ~43 000 (0.4–0.5 %) у 14–23 верхніх шарах: інша точка старту шва чи дуги, `F` того самого руху; оцінка часу ±3 с; шари, Z і філамент однакові |

Тож для Bambu Studio «ідентичні» недосяжне навіть проти самого себе. Збіг означає:
CONFIG_BLOCK однаковий, шари, Z і філамент однакові, різних рядків менше 1 % — скрипт
тоді додає примітку. Більша частка чи різні шари або філамент — справжня розбіжність.

Тест на синтетичних файлах (`tools/fixtures/gcode-diff/`, у CI не входить):
`python3 -I tools/test_gcode_diff.py`.

## CI

`.github/workflows/ci.yml` (ubuntu-latest, кеш `Swatinem/rust-cache`) запускається на push у `main`, на pull request і
вручну (`gh workflow run ci.yml --ref <тег чи гілка>`). Репозиторій публічний, тож хвилини стандартних раннерів Actions
безплатні. Ті самі перевірки проганяє локально `bash .claude/skills/verify/verify.sh`; CI додає чисту збірку на чужій машині.

| Job | Кроки |
|---|---|
| `translations` | `check_translations.py`: усі каталоги `crates/app/locales/*.json` |
| `changes`, `relay` | воркер (`bun run check`, `bun test`) — лише коли змінено `relay/` чи сам `ci.yml`, вручну — завжди |
| `headless` | `.claude/skills/verify/hygiene.sh`: крейти без GUI не тягнуть `wgpu`/`gpui`, а збій `cargo tree` — помилка; потім `cargo test` цих крейтів без GUI-бібліотек |
| `workspace` | системні бібліотеки GPUI → `cargo clippy --workspace --all-targets -- -D warnings` з поіменним allow-списком → `cargo test --workspace` (GPU-тести — SKIP) → `cargo run --release -p perf -- --invariants-only` |

Свідомо пропущено:

- **`cargo fmt --check`** — дерево не відформатоване (170 фрагментів у 26 файлах на
  2026-11-04). Масове `cargo fmt` — окремим комітом, тоді додати крок.
- **Clippy `-D warnings` без винятків** — наявні попередження дозволені поіменно в
  `CLIPPY_ALLOW` (`ci.yml`); справжніх багів серед них немає (`suspicious_assignment_formatting`
  у `preferences.rs` — навмисне `*field=!*field`). Усе нове — помилка. Прибрав лінт — прибери
  його зі списку.
- **Числа perf проти baseline і GUI-бенч** — baseline машинозалежний, а на раннері
  немає GPU й Xvfb-сценарію. Запускати локально перед злиттям змін рендеру чи правок.
- **`verification/*.py`** — див. вище.

Перевірити clippy локально, як у CI (bash — zsh не розбиває змінну на слова):

```bash
bash -c 'cargo clippy --workspace --all-targets -- -D warnings \
  $(sed -n "/CLIPPY_ALLOW: >-/,/^$/p" .github/workflows/ci.yml | grep -o -- "-A clippy::[a-z_]*" | tr "\n" " ")'
```

### Бюджет парсингу G-code

`cargo run --release -p perf -- --no-gpu --only gcode` вимірює 800 тис. G1
у пам’яті, без I/O та знищення Toolpath. Для великої локальної нарізки:

```sh
GCODE_PERF_REFERENCE=~/.cache/slicenv/sliced/angel_medium-plate1/plate_1.gcode \
cargo run --release -p perf -- --no-gpu --only gcode
```

Окремі метрики `gcode::parse 800k` та `gcode::parse reference` мають абсолютний
бюджет p50 `max_ms` у bench/baselines.json (125 і 160 мс). Значення max_ms
має пріоритет над глобальним tolerance і зберігається при --update-baseline.
Межі машинозалежні; подробиці звірки — PREVIEW_STATS.md.

## Смуги шарів і ходів

`crates/app/src/strips.rs` — вигляд, розгортання й меню; `crates/gcode/src/rhythm.rs` — час шарів, позначки,
склад шару і `LayerClock` (час усередині шару, розтягнутий до часу шару).

```bash
python3 -I crates/app/verification/strips.py --binary target/release/slicenv --gcode plate_1.gcode --output /tmp/strips
cargo run --release -p gcode --example rhythm -- plate_1.gcode   # скільки коштують проходи по сегментах
```

Сценарій сам вставляє в копію G-code дві заміни філаменту, перевіряє появу й зникнення подробиць, шпильки та
збереження вибору, лишає знімки (1280×800, 1920×1080, 960×700, обидві шкіри, світла тема, англійська, «Фото»)
і друкує час кадру під час перетягування. Запускати й з debug-збіркою: частину помилок розмітки GPUI ловить лише вона.
Блоки до нарізки — `instant_preview.py --only sliders`.

- **Типи ліній уздовж доріжки** — тип, що триває найдовше в комірці 6 px; відрізки, коротші за дві комірки, приєднано до
  сусіднього. Доріжка — за номером ходу, а час у підписах — справжній, тож довжини відрізків йому не пропорційні.
- **Гістограма**: найдовший шар рядка, шкала — 99-й процентиль без першого шару й замін філаменту.
- **Час від початку** приведено до повного часу з нарізки, щоб останній шар збігався зі статистикою.
- `ui_state`: `shell.strips` (`open` — смуги шарів і ходів, `menu` — рядок меню дій), `shell.pinned_strips`.

### Паузи на шарі

`crates/project/src/layer_events.rs` — запис у `Metadata/custom_gcode_per_layer.xml`, `crates/app/src/layer_actions.rs` — дії
кнопки «+» біля вибраного шару (також клавіша M, правий клік по смузі, клік по позначці), `crates/mcp/src/layer_events.rs` — звірка з готовим G-code, `crates/slicer/src/studio_mark.rs` — позначка Bambu Studio в копії для рушія (вона ж зберігає налаштування копій об’єкта).

```bash
# Справжні рушії (близько 10 с на рушій): SLICENV_REGRESSION_ENGINES="bambu=<AppRun>;orca=<AppRun>"
cargo test -p mcp --test layer_events_engine -- --ignored --nocapture
python3 -I crates/app/verification/layer_events.py --binary target/debug/slicenv --engine <Bambu AppRun> --orca <Orca AppRun> \
    --preview <тека з slicenv-engine і slicenv-preview> --output /tmp/events
```

Перевірено 30.12.2026 на Bambu Studio 02.07.01.62, OrcaSlicer 2.4.2 і 2.5.0 (Linux):

- **Пауза** стоїть на початку шару з цією висотою; команду рушій бере з `machine_pause_gcode` профілю, а не з файлу
  (A1 — `M400 U1`, Voron — `PAUSE`). Те саме — на всіх стадіях сумісного режиму.
- **Зміна філаменту** (`type="2"`) працює, коли в проєкті є щонайменше два філаменти, а моделі пластини друкуються одним.
  Зміна кольору (`type="0"`) лишає в G-code порожню позначку, тому в меню її немає, а після нарізки є попередження.
- **Висоти немає серед шарів** — рушій бере сусідній шар. Подію вище за модель OrcaSlicer ставить на останній шар, Bambu
  Studio пропускає. Обидва випадки називає попередження після нарізки.
- **Порядок «По об’єктах»** — OrcaSlicer подій не додає взагалі, Bambu Studio — коли моделей кілька; меню пояснює це замість дії.
- **Bambu Studio** читає файл лише з 3MF із `Application` «BambuStudio-…»; копія для рушія отримує цю позначку.

## Підписи й стійкість

`crates/project/src/balance.rs` — центр мас, опора й підстави для попередження; `crates/app/src/scene_labels.rs` — назви
деталей, позначка центру мас і контур опори; попередження — `plate_checks.rs` (смуга, список об’єктів, рамки) і
`mcp::plate_fit` («Після нарізки», чат).

```bash
cargo test -p project --test balance
cargo test --release -p project --test balance -- --ignored --nocapture timing
SLICENV_BALANCE_MODELS=<тека з STL і 3MF> cargo test --release -p project --test balance -- --ignored --nocapture real_models
python3 -I crates/app/verification/scene_labels.py --binary target/release/slicenv --engine <Bambu AppRun> --output /tmp/labels
```

- **Центр мас** — точний інтеграл за замкненою сіткою; накладання частин і віднімання враховує різниця на сітці 128 × 128
  колонок. Незамкнена сітка чи деталь над столом — «не визначено», без попередження.
- **Опора** — переріз на середині першого шару. Попередження вимагає того самого й на другому шарі: ніжка, коротша на десяту
  міліметра, однаково ляже на стіл.
- **«Може перекинутися»** — центр мас за опорою далі, ніж 1 мм і 10° перехилу, причому і в суцільної деталі, і в самої
  оболонки: заповнення невідоме, а справжній центр лежить між ними.
- **«Мала опора»** — `H²·W/I ≥ 48` 1/мм: за цим правилом автокайму ставлять самі Bambu Studio й OrcaSlicer (5 мм кайми за
  200 мм/с). Стрижень заввишки 100 мм — тонший за Ø16 мм. Сценарій `brim` звіряє правило зі справжньою автокаймою.
- **Мовчить**: підтримки, підкладка, вушка й розфарбована кайма, вимкнений друк, деталь нижча за 10 мм; автокайма — про малу
  опору. Звичайна кайма розширює опору на свою ширину. Немає в профілі `brim_type` — рушій бере автокайму (так у A1).
- **Час** (30.12.2026, машина завантажена іншими збірками): сітка на 998 тис. трикутників — 61 мс у фоні; 512 копій — 80 мс,
  з кешу 18 мс. Кадр із 256 деталями: назви 1 мс, позначки 1,5 мс і їх малювання 3 мс; сцена від них не дорожчає.
- **Знімок стану**: `ui_state` → `overlays` (`labels`, `balance`, `label_frames`).

## Друк наживо в 3D

Що це й межі — [LIVE-PRINT.md](LIVE-PRINT.md). Фіктивний принтер (`crates/app/src/device/fake.rs`) «друкує» файл із журналу за
часом його шарів. Лише з тимчасовими HOME/XDG:

```bash
cargo run -p prints --example seed -- TEST00000000 Wave_plate_1 Wave 1 file.gcode.3mf
SLICENV_FAKE_PRINTER=print SLICENV_FAKE_PRINT=speed=60,pause=20 SLICENV_CLOUD_OFF=1 SLICENV_LAN_OFF=1 \
  SLICENV_UPDATE_CHECK=off cargo run -p app
```

| `SLICENV_FAKE_PRINT` (через кому) | Що робить |
|---|---|
| `speed=60` | друк у 60 разів швидший; прискорюється й оцінка місця в шарі |
| `from=100` | починає з шару 100, як після перезапуску програми посеред друку |
| `pause=20` | пауза на початку шару 20 |
| `fail=50` | друк зупиняється з помилкою на шарі 50 |
| `layers=12` | принтер називає іншу кількість шарів: файл не збігається, моделі немає |

Із `speed` чи `from` час, що лишився, не повідомляється: журнал відкинув би друк, який триває довше, ніж минуло від
надсилання. «Пауза», «Продовжити» й «Зупинити» діють. Після завершення чи відмови запис журналу закрито: для нового запуску — знову
`seed`. `SLICENV_FAKE_PRINTER=1` показує друк, якого в журналі немає.

```bash
python3 -I crates/app/verification/live_print.py --binary target/release/slicenv --seed target/release/examples/seed \
  --file file.gcode.3mf --output /tmp/live            # сценарії й знімки
#   … --measure 100                                   # натомість CPU, GPU, пам’ять і кадри
```

## Готовий файл

Що це й що зупиняє друк — [READY-FILE.md](READY-FILE.md). Файли бере з рушіїв, принтер фіктивний, головна кнопка діалогу лише
закриває його, тож нічого не надсилається:

```bash
SLICENV_READY_FILES=/tmp/ready cargo test -p mcp --test ready_file_engine -- --ignored --nocapture
python3 -I crates/app/verification/ready_file.py --binary target/debug/slicenv --files /tmp/ready --output /tmp/ready-shots
```

`ui_state`: `shell.file` — `[пластина, скільки їх]`, `null` — готового файлу не відкрито.

## Режими вигляду

`crates/app/src/view_modes.rs` — ряд під кубом навігації й меню «Вигляд»; `section_view.rs` — картка розрізу, коліщатко й
клавіші; місце куба й ряду — `navigation::place`. Кожна сторінка показує лише режими, що на ній діють: «Підготовка» — усі
п’ять, «Перегляд» шарів — рентген і вигляд без перспективи, «Фото» — жодного, тому й меню там немає.

- **Шпильки** (`pinned_views` у налаштуваннях): типово розріз і рентген. Крапка на кнопці меню — увімкнено режим без кнопки.
- **Куб** стоїть біля верху сцени, доки панель режимів (у «Перегляді» ще й рядок шару) не підходить до його колонки ближче
  ніж на 12 px; далі він ковзає під неї по 2 px на кожен px зближення. Ширини беруться найповніші, тож стиснення підписів
  і зміна шару куба не зсувають. Якщо куб вимкнено в налаштуваннях, ряд стоїть на його місці.
- `ui_state`: `view` — меню, рамка його кнопки, шпильки, штриховка, сторона розрізу, `nav` — верх, правий відступ і висота
  куба з рядом.

| Клавіша чи жест | Дія |
|---|---|
| V | увімкнути або вимкнути розріз («Підготовка») |
| Alt + коліщатко над сценою; коліщатко над карткою | рухати площину: 1 % діапазону, із Shift — 0,1 % |
| Коліщатко над кнопкою розрізу | те саме; вимкнений розріз спершу вмикається |
| `[` і `]` | крок площини, доки розріз увімкнено |
| Правий клік на кнопці розрізу | увімкнути або вимкнути |
| X, P | рентген, вигляд без перспективи |
| Esc | меню «Вигляд», далі інструмент, далі розріз, далі вибір |

### Вигляд у розрізі

Ховається половина, ближча до камери: сторону вибирає `Workspace::face_section`, коли вмикають розріз або вибирають вісь.
Обертання її не міняє, повторне натискання на вісь — міняє. Число в картці — координата площини. Під час «Різання» розріз
і його клавіші не діють. Площину вимикає «Налаштування» → «Показувати площину перерізу».

Тести: `section_view.rs`, `navigation.rs`, `view_modes.rs`, `crates/viewer/tests/section_cap.rs` (зокрема перевернута площина
з рентгеном і штриховкою), `crates/viewer/src/pick.rs`; сценарії `controls` і `controls-light` у `views.py`. Для сценаріїв
`preview-xray` потрібен G-code того самого зразка: на дрібному кубі змінених пікселів замало.

### Рентген

Клавіша X. Діє до закриття вікна. Моделі, стінки, верх, низ і заповнення напівпрозорі; порожнини, модифікатори, від’ємні
об’єми, підтримки й шви видно крізь них. Bambu Studio, OrcaSlicer і PrusaSlicer такого режиму не мають: у «Перегляді» там
ховають типи ліній і вмикають оболонку моделі.

- **Прозорість без сортування** (`crates/viewer/src/xray.rs`, `xray.wgsl`): кожна поверхня додає свою щільність у ціль
  `Rg16Float`, далі `1 − exp(−сума)` накладається на сцену. Сума не залежить від порядку, тож кадр не мерехтить.
- **Моделі:** стала щільність на поверхню, більша для поверхонь ребром до погляду, і контур на перепадах суми. Товщина за
  глибиною не підходить: незамкнена сітка дала б нескінченну.
- **Лінії:** справжня товщина пластику вздовж погляду (хорда еліпса валика), тому сусідні лінії складаються без смуг. Підтримки,
  шви й витирання непрозорі. Заповнення має свій доданок і завжди колір свого типу лінії, хоч би яка схема кольорів.
- **Вимкнений рентген** не має ні пайплайнів, ні цілей; `shader.wgsl` через нього не змінився.

```bash
cargo build --release -p viewer --example views -p perf
target/release/examples/views plate_1.gcode > після.txt     # хеші кадрів звичайного вигляду
cmp до.txt після.txt                                        # «до» — той самий стенд на попередній збірці
target/release/examples/views shots /tmp/shots plate_1.gcode
target/release/perf --only X-ray --invariants-only          # SLICENV_PERF_GCODE — свій файл
target/release/examples/views sample /tmp/sample.3mf        # порожнина, модифікатор, накладені частини
python3 -I crates/app/verification/views.py --binary target/release/slicenv --model /tmp/sample.3mf \
    --gcode plate_1.gcode --output /tmp/views
```

Кадр 1300×900 на Radeon 780M, медіана, мс (30.12.2026, поруч ішли інші збірки, тож абсолютні числа коливаються):

| Сцена | Без рентгену | З рентгеном |
|---|---|---|
| Модель 1 М △ | 2.3 | 2.8 |
| Шари, синтетична оболонка, загальний план | 3.6 | 1.7 |
| Та сама оболонка впритул | 6.2 | 5.0 |
| Шари, 7.2 М рухів з екструзією, загальний план | 30–35 | 25–30 |
| Ті самі шари впритул | 18–22 | 43–53 |

Впритул рентген великої моделі у 2,4 раза дорожчий, бо рання перевірка глибини вже нічого не відкидає: видно всю товщу.
Увімкнення — близько 3 мс, пам’ять — 31 МБ на кадр 1300×900, після вимкнення вона звільняється.

### Без перспективи

Клавіша P або «Налаштування» → «Вигляд без перспективи»; вибір зберігається (`orthographic` у налаштуваннях), типово —
перспектива. «Фото» завжди має перспективу, після повернення до шарів вибір діє знову.

- **Масштаб** (`crates/viewer/src/camera.rs`): `Camera::distance` лишається відстанню до точки огляду, а розмір кадру — той,
  що в перспективі має площина цієї точки. `set_orthographic` спершу переносить точку огляду на глибину точки обертання, тож
  там перемикання не міняє ні місця, ні розміру.
- **Глибина** — ±5000 мм від точки огляду, зворотна, як і в перспективі: 0,1 мм розрізняється впритул і на краю сцени.
- **`view_point()` замість `eye()`** усюди, де важить напрямок погляду (світло, розворот ліній, маніпулятори): без перспективи
  це точка за 1 км уздовж погляду, тому шейдери не змінилися. Новий код бере саме її.
- **«Згори» і «Знизу»** — 89,98°, а не 89,4°: бік високої деталі не видно.

Тести: `camera.rs` (промінь, масштаб до курсора, обертання, перемикання, глибина — для обох камер),
`crates/viewer/tests/orthographic.rs` (кадри: розмір не залежить від глибини, перекриття поблизу й удалині, спрощені лінії,
«Фото»), `views.py` (`prepare-flat`, `zoom-flat`, `preview-flat`).
