# Аудит docs/IDEAS.md проти коду

> **Оновлення 2026-12-18:** гілки `t3/engine-compare-prototype`, `t3/custom-printer-no-base`,
> `t3/ams-mapping-ciede2000-prototype`, `t3/slice-result-content-cache` і
> `t3/rtsps-transport-prototype` злито в `main`; згадки «у гілці» нижче — стан на 17.12.

Дата: 2026-12-17. Гілка `t3/ideas-audit-refresh` (worktree на коміті `2424aeb`,
код станом `main` без змін). Перевірка — лише читання коду (`rg`, `git log`), без збірок.

Метод: кожен пункт або підпункт IDEAS зіставлено з кодом і історією комітів
(`git log --grep`, `--diff-filter=A`, `-S`). Формулювання IDEAS не переглядалося:
взято текст пункту, потім пошук за суттєвими словами (українськими та англійськими).
Прототипи в окремих гілках перевірено через `git log main..<гілка> --oneline` і
`git show <гілка>:<шлях>` (гілки не зливались і не перемикались). Розділ
«Відкладене з 0.1.8 (ціль 0.1.9)» не аудитувався: усі його пункти вже закриті й
позначені в самому IDEAS, його веде інший процес.

Стани: **зроблено** (працює, є доказ `файл:рядок` або коміт), **частково**
(суттєва частина є, чітко бракує решти; прототип у гілці — «частково (гілка `t3/…`)»),
**не зроблено** (не знайдено), **не перевірено** (потребує живої машини/рушію).
Цінність і обсяг — лише для незробленого та часткового; дні — приблизна оцінка
одного розробника.

## Підсумок

| Розділ IDEAS | зроблено | частково | не зроблено | не перевірено |
|---|---:|---:|---:|---:|
| Порівняння рушіїв (4 пункти) | 0 | 2 | 2 | 0 |
| Майстер першого запуску (9) | 7 | 1 | 0 | 1 |
| Що перебрати з Mica (16) | 7 | 8 | 1 | 0 |
| UX Mica (10) | 2 | 6 | 2 | 0 |
| Інтеграція з SolidCraft (4) | 2 | 1 | 1 | 0 |
| **Разом (43)** | **18** | **18** | **6** | **1** |

Окремо поза таблицею: список «Не брати» у розділі Mica — це рішення, а не
пункти розробки; у коді вони не відображаються (рушій Mica, egui-UI,
PrusaLink / Prusa Connect, самооновлювач, Docker / Selkies
не знайдено, як і очікувалося).

## Таблиця аудиту

| № | Пункт (розділ IDEAS) | Стан | Доказ | Цінність | Обсяг |
|---|---|---|---|---|---|
| I.1 | Порівняння рушіїв: час і витрата (мм, г) поруч | частково (гілка `t3/engine-compare-prototype`) | `gcode_stats` є лише як MCP-інструмент (`crates/mcp/src/session.rs:743`), UI порівняння нема; у гілці `t3/engine-compare-prototype` — headless `slicer::compare` з метриками часу й філаменту (`crates/slicer/src/compare.rs:455`) і MCP `compare_engines` (`crates/mcp/src/session.rs:1219`), але без GUI | середня | 1–2 д (GUI після злиття гілки) |
| I.2 | Порівняння: траєкторії пошарово синхронно / накладання | не зроблено | не знайдено (один `toolpath` на документ, `crates/app/src/preview.rs:20`); у гілці `t3/engine-compare-prototype` траєкторій теж нема | середня | 5–8 д |
| I.3 | Порівняння: різниця підставлених значень між версіями | частково (гілка `t3/engine-compare-prototype`) | є порівняння двох пресетів у UI (`crates/app/src/preset_manage.rs:41`), але не результатів версій рушія; у гілці `t3/engine-compare-prototype` — `config_diff` між рушіями з фільтром шуму (`crates/slicer/src/compare.rs:237`) і `EngineOutcome.config_diff` (`crates/slicer/src/compare.rs:185`), без GUI | низька | 0,5–1 д (GUI після злиття гілки) |
| I.4 | Порівняння: фото/нотатки користувача до варіантів | не зроблено | не знайдено | низька | 2–3 д |
| — | «Що вже є»: менеджер рушіїв, профілі на версію, gcode_stats | зроблено | `engine_manager.rs`, `slicer/src/cli.rs`, `mcp/src/session.rs:743` | — | — |
| II.1 | Крок 1 принтери: сітка карток, групи, пошук | зроблено | `crates/app/src/my_printers.rs`, коміти `9c2053a` (2026-11-15), `03ade6f` (0.1.0, майстер `wizard.rs:37-56`); перемикача вигляду нема | — | — |
| II.2 | Крок 2 філаменти: фільтри, вибір показаних | зроблено | `crates/app/src/my_filaments.rs`, `5c1eb05` (2026-11-15) | — | — |
| II.3 | Крок 3 Stealth Mode («Повністю офлайн») | зроблено | `wizard.rs:51` `Step::Network`, `preferences.offline` (`wizard.rs:2097`), `cf0c9ff` (0.1.8), [OFFLINE.md](../OFFLINE.md) | — | — |
| II.4 | Крок 4 плагіни: установка Bambu за згодою | зроблено | крок хмари у `wizard.rs` (`CloudStage::Offline`, `wizard.rs:129,754-768`) | — | — |
| II.5 | «Створити принтер» | зроблено | `crates/app/src/create_printer.rs` (837 р.), `cf0c9ff` (0.1.8, 2026-12-14) | — | — |
| II.6 | Блок «Принтер» на Підготовці (модель, сопло, стіл) | зроблено | `crates/app/src/printer_block.rs` (363 р.), злиття `403b468` (2026-11-16) | — | — |
| II.7 | Власний принтер без бази (Custom: Klipper / Marlin / RRF) | частково (гілка `t3/custom-printer-no-base`) | у main `create_printer.rs` — лише системні бази (`inherits`, тест `create_printer.rs:670`); у гілці `t3/custom-printer-no-base` — група «Власний (без бази)» для OrcaSlicer (`crates/app/src/create_printer.rs:319` `custom_groups`, `:440-441,562-566`) і тест нарізки справжнім OrcaSlicer (`crates/slicer/tests/custom_base.rs`); GUI на екрані не перевірено, вимагає рішення про порожній `compatible_printers` | середня | 1–2 д після рішення |
| II.8 | `extruder_printable_area` для двосоплових (H2D) разом зі столом | зроблено | чиста функція `recalc_extruder_areas` (`crates/app/src/create_printer.rs:235`), підключена в «Створити принтер» (`create_printer.rs:331-338`), тести `create_printer.rs:720-805`; `9ff56cd` + `f74ee16`, злиття `14be4bd`; у редакторі пресетів свідомо ні (див. IDEAS) | — | — |
| II.9 | Orca 2.5 (лише `.opc`) у регресії власного принтера | не перевірено | потребує живого OrcaSlicer 2.5; у коді/CI є шлях `.opc` (`crates/slicer/tests/preset_export_engine.rs:39`), але регресії власного принтера нема | низька | 0,5 д |
| III.1 | Ліміти читання 3MF проти zip-бомб | зроблено | `crates/project/src/threemf.rs:135-136` (`MAX_ARCHIVE_BYTES` 2 GiB, `MAX_ARCHIVE_ENTRIES` 65 536), `read_limited` `:140`, перевірка й облік бюджету `:215-231` | — | — |
| III.2 | Фазинг парсера 3MF (cargo-fuzz) | частково | у main мутаційний фазинг на stable без нових toolchain: `crates/project/tests/threemf_fuzz.rs` (мутації zip, записів, XML і JSON; `catch_unwind` і таймаут на ітерацію; короткий прогін у звичайних тестах, довгий під `#[ignore]`), вхід — `Project::load_3mf_bytes` (`crates/project/src/threemf.rs:209`); cargo-fuzz на nightly і щотижневий CI — немає | середня | 2–3 д + CI |
| III.3 | AMS-мапінг (слот за матеріалом і кольором, CIEDE2000) | частково (гілка `t3/ams-mapping-ciede2000-prototype`) | у main `crates/app/src/device.rs:3131-3133` — досі `use_ams=false`, `ams_mapping=[-1,…]`; у гілці `t3/ams-mapping-ciede2000-prototype` — чиста функція `map_filaments` / `ams_mapping` (`crates/lan/src/ams_map.rs:198,266`) з CIEDE2000 (`:97`), у друк не підключено | висока | 2–4 д + принтер з AMS |
| III.4 | Синхронізація котушок AMS → філаменти | частково | стан слотів AMS читається зі статусу MQTT (`crates/cloud/src/status.rs:20,246-258`; джерело — `crates/lan/src/mqtt.rs`), синхронізації у філаменти та попереджень про розбіжність нема | середня | 2–3 д |
| III.5 | Preflight перед відправкою (тільки поради) | зроблено | чиста функція `preflight` (`crates/app/src/device/preflight.rs:53`), підключена в діалозі друку (`crates/app/src/device.rs:3495-3510`), демо `SLICENV_FAKE_PREFLIGHT` (`device.rs:2986`); раніше наявне `open_frame_warning` (`device.rs:2588`); `8034687` + `ea0fa3f`, злиття `63316ca` | — | — |
| III.6 | Камери: RTSPS + H.264 (X1/P2S/H2D), WebRTC для Klipper | частково | JPEG-камери A1/A1 mini/P1P/P1S (`crates/lan/src/camera.rs:1-6,25`, з 0.1.0; заголовок: RTSPS — «наступний крок»), MJPEG Klipper (`crates/app/src/device/klipper.rs:879`); RTSPS/H.264 і WebRTC нема (`crates/app/src/device/lan.rs:641`) | висока | 5–8 д |
| III.7 | Кеш нарізок за хешем входів | частково (гілка `t3/slice-result-content-cache`) | у main лише визначення застарілості `SliceStamp` (`crates/app/src/plate_strip.rs:29`) і скид попереднього G-code при відмові; у гілці `t3/slice-result-content-cache` — `crates/app/src/slice_cache.rs` (ключ `:192`, LRU 16 `:245-264`), у main не зливав | висока | 2–3 д |
| III.8 | Guard rails пресетів з виправленням в один клік | зроблено | `crates/app/src/guard_rails.rs` (780 р.), `settings::guard`, MCP `settings_check` (`crates/mcp/src/session.rs:464,664`), `575b586` (2026-11-15) | — | — |
| III.9 | Панорамування за схопленою точкою | зроблено | `crates/viewer/src/camera.rs:106` `pan_to_ray`, `5b95a6e` (2026-11-15) | — | — |
| III.10 | Підсумок проєкту по всіх пластинах | зроблено | `gcode::summarize` (`crates/gcode/src/summary.rs:63`), збір у `crates/app/src/plate_strip.rs:349-370`, секція «Усі пластини» з «Копіювати» (`crates/app/src/preview.rs:1614-1671`), розділ `slicing` у MCP `project_summary` (`crates/app/src/mcp.rs:452-467`); `70ba722` + `a2a6e63`, злиття `91e48a7` | — | — |
| III.11 | Розкладання NFP (PrusaSlicer arrange2) | частково | зроблено власне розкладання за контурами (`crates/project/src/arrange.rs:426`), режими Щільно/Розріджено/Швидкий друк/Менше переміщень — `b281fe0`, `23d6a90` (2026-11-28), [ARRANGE.md](../ARRANGE.md); NFP libnest2d не використано | низька | 5–8 д |
| III.12 | Повна авто-орієнтація (Tweaker-3, Orca Orient.cpp) | зроблено (спрощена) | `project::orient::best_rotation` (`crates/project/src/orient.rs:29`), з 0.1.0 (`03ade6f`), [AUTO-ORIENT.md](../AUTO-ORIENT.md): оцінка Orca `Orient.cpp` без повного `target_function` і оптимізації охолодження | середня | 3–5 д |
| III.13 | Фарбування поверхні (колір/підтримки/шов, TriangleSelector) | не зроблено | не знайдено; `cut.rs`/`support_fins.rs` — інше | середня | 10–15 д |
| III.14 | Вибір руху під курсором (ID-буфер); схеми прискорення | частково | схеми `Speed`, `Flow`, `Fan`, `Temperature`, `LayerTime` і `Acceleration` є (`crates/gcode/src/view.rs:7-18`), легенда й межі прискорення (`view.rs:48,61,81-83,330-344`); ID-буфера й вибору руху під курсором нема | середня | 1–3 д (ID-буфер) |
| III.15 | MCP `render_view` / `pick` (CPU-рендер для агента) | зроблено | CPU-растеризатор у крейті `mcp` (`crates/mcp/src/render.rs:1` та `:96,113`), інструменти `render_view`/`pick` у stdio й HTTP (`crates/mcp/src/server.rs:321,359`, `crates/mcp/src/session.rs:876`), тести `mcp/tests/render.rs`, [MCP.md](../MCP.md) (2026-12-17); `render_plate` (GPU, лише застосунок) лишився окремим (`2ad5703` + `293efba`, 2026-11-16) | — | — |
| III.16 | Monkey-тест GUI з інваріантами | частково | у main `crates/project/tests/edit_monkey.rs` — monkey-тест редагування проєкту без GUI: 16 операцій `edit.rs`, інваріанти пластин/трансформацій, undo/redo, round-trip 3MF (400 кроків у звичайних тестах, 20 тис. під `#[ignore]`); `3655251`, злиття `90f8834`; GUI-частини (жодних панік GUI, undo сцени) нема | середня | 2–4 д (GUI) |
| UX.1 | Банер «Using this project’s settings» → діалог значень | зроблено | `crates/app/src/project_values.rs` (1050 р.), `c2dbe11` (2026-11-16) | — | — |
| UX.2 | Блок принтера: бейдж «Orca rules», сопло, стіл | частково | блок принтера зроблено (див. II.6); бейджа правил рушія біля назви нема — попередження рушія йдуть у зауваження (`crates/app/src/engine_warnings.rs:1-20`) | низька | 1 д |
| UX.3 | Філаменти: F1→T1, тег «BBL A1», олівець, Mixed colors | не зроблено | не знайдено (`my_filaments.rs`, діалог друку `device.rs`) | середня | 3–5 д |
| UX.4 | Процес: іконки, «Settings for: All objects / об’єкт», вертикальні вкладки | не зроблено | не знайдено; область дії правок є лише у MCP `set_overrides(scope)` (`crates/mcp/src/session.rs:376-395`), не в UI | середня | 4–6 д |
| UX.5 | Вкладка Essentials: пошук, Changed, Notices, Show more, Show all | частково | пошук по всіх сторінках і «Лише змінені» (`crates/app/src/preset_editor.rs:114,815`), позначки зауважень guard rails біля параметрів, перемикач розширених (`preset_editor.rs:35,1315`); вертикальних вкладок і «Show more» нема | низька | 1–2 д |
| UX.6 | Меню «+»: Add model, Text and SVG, галерея Add shape | частково | у контекстному меню столу: «Додати моделі…» (`crates/app/src/scene_menu.rs:1214`), «Додати примітив» — куб, циліндр, сфера, конус, диск, тор (`scene_menu.rs:1208`), «Додати готову модель» — 3DBenchy, калібрувальні куб/циліндр, ступінчаста вежа (`scene_menu.rs:1140,1211`); «Text and SVG» нема, меню «+» на панелі інструментів нема | низька | 1–2 д |
| UX.7 | Панель пластин унизу: стан нарізки, меню «…» | частково | мініатюри й стан нарізки — `plate_strip.rs` (Перегляд); меню столу: «Змінити назву пластини», «Налаштування пластини…» (`scene_menu.rs:1232-1240`), «Розкласти», «Автоповорот», «Вибрати все», «Заблокувати», «Зробити копію» (`scene_menu.rs:1350`), «Пересунути пластину ліворуч/праворуч» (`scene_menu.rs:1192-1197`), «Видалити пластину» (`scene_menu.rs:1202`); обмін пластин — `Project::swap_plates` (`crates/project/src/edit.rs:479`) через `crates/app/src/plate_controls.rs:73`, застарілість нарізок — `SliceStamp` (`plate_strip.rs:29`); панелі пластин унизу й довільного «Reorder plates…» нема | низька | 1–2 д |
| UX.8 | Підпис на столі: бейдж-номер, іконки дій, назва з олівцем | частково | підпис пластини з перейменуванням на місці (`crates/app/src/plate_controls.rs:297-304`, `crates/app/src/bed_look.rs:195`, олівець `objects.rs:1219`); іконок дій біля підпису нема | низька | 1 д |
| UX.9 | Верхня панель: Split «Slice ▾», «Export ▾», «Print…», чип помилки, крапка незбереженого | частково | split-кнопка «Нарізати ▾» з вибором пластини (`crates/app/src/project_bar.rs:344-350`), «Експортувати…» G-code (`crates/app/src/preview.rs:1806`), друк; назва вікна ОС з крапкою незбереженого зроблена (`crates/app/src/tabs.rs:31,127-138` → `window_title`, `sync_window_title` у `Render for Workspace`); чипа помилки в заголовку нема (помилка — карткою в Перегляді, `crates/app/src/workspace.rs:79-80`) | низька | 1–2 д |
| UX.10 | Бібліотека: сітка/список, бічна панель, перетягування; зірка, теги, «Розташування» | зроблено (без дрібниць) | `home_panel.rs`, `library.rs`, `home.rs:315,333-346` (`library_view`, `library_sort`), перетягування `home_panel.rs:57-59,297` (`IDEAS` ✅ 2026-12-13); зірки, тегів і розташування нема — як і написано в IDEAS | низька | 1–2 д |
| SC.1 | «Редагувати в SolidCraft» + перезавантаження сітки | зроблено | злито в main: `1a7b2f7` (2026-12-13) → `3188de4` (2026-12-14); `solidcraft.rs`, `source_watch.rs`, пункт меню `scene_menu.rs:1447`, [SOLIDCRAFT.md](../SOLIDCRAFT.md). Лишається: перезавантаження через MCP (нема) і стеження у фонових вкладках (не знайдено) | середня | 2–3 д |
| SC.2 | Агентний конвеєр через два MCP | зроблено | перевірено наживо і задокументовано: `10062ae` (2026-12-13), злиття `ee75296` (2026-12-14), [MCP.md](../MCP.md), [MCP.en.md](../MCP.en.md). Демо-запису нема; `add_model`/`reload_mesh` нема (`docs/MCP.md:275-276` прямо) | середня | 1–2 д (демо) / 3–4 д (інструменти) |
| SC.3 | Workshop у бібліотеці | не зроблено | у коді нема; за IDEAS — спершу дозвіл Tangency Labs (зовнішня дія) | низька | 3–5 д після дозволу |
| SC.4 | Slicenv у списку «Send to Slicer» SolidCraft | частково | інструкція «Custom…» описана і перевірена за релізом 0.60.1 (`docs/SOLIDCRAFT.md:88-93`); PR у tangency-labs не відкрито (рішення користувача) | низька | 0,5 д (PR) |

## Топ-5 на 0.2

1. **AMS-мапінг (III.3).** У гілці `t3/ams-mapping-ciede2000-prototype` уже є чиста
   функція підбору лотків за типом матеріалу й кольором (CIEDE2000), але в `main`
   усі LAN-друки Bambu досі йдуть із `use_ams=false` (`device.rs:3131-3133`):
   користувачеві з AMS доводиться вручну вибирати котушку на принтері. Лишилось
   злити/перевірити прототип, підключити його до друку й приєднати до даних слотів
   з MQTT-статусу. Залежність: принтер з AMS і людина біля нього. 2–4 дні.
2. **RTSPS-камери X1/P2S/H2D (III.6, залишок).** JPEG-канал A1/P1 працює з 0.1.0,
   але наймасовіші закриті принтери (X1C, P2S) лишаються без картинки — у коді це
   прямо позначено «наступний крок» (`camera.rs:5`). Потрібні системні H.264-декодери
   (VideoToolbox / Media Foundation / GStreamer) і RTSPS-клієнт. 5–8 днів.
3. **Кеш нарізок за хешем входів (III.7).** У гілці
   `t3/slice-result-content-cache` уже є прототип (`slice_cache.rs`, LRU на 16
   записів): повторна нарізка з тими самими входами бере готовий G-code без рушія.
   Лишилось злити в `main` і перевірити на живому GUI. Найкращий виграш у відчутті
   швидкості за мінімального ризику. 2–3 дні.
4. **Порівняння рушіїв у GUI (I.1 / I.3).** У гілці `t3/engine-compare-prototype`
   є headless `slicer::compare` (метрики часу й філаменту, `config_diff`) і MCP
   `compare_engines`; бракує лише кроку в Preview — таблиці метрик і дифу
   підставлених значень. 3–5 днів після злиття прототипу.
5. **Власний принтер без системної бази (II.7).** У гілці
   `t3/custom-printer-no-base` уже є група «Власний (без бази)» для OrcaSlicer і
   тест нарізки справжнім рушієм; лишилось рішення власника про порожній
   `compatible_printers` (`docs/research/empty-compatible-printers.md`), після
   якого інтеграція займе 1–2 дні.

Кандидати поза топом: cargo-fuzz для парсера 3MF (III.2, 2–3 д + CI),
ID-буфер вибору руху (III.14, 1–3 д), GUI-частина monkey-тесту (III.16, 2–4 д).

## Найважливіші розбіжності IDEAS з кодом

1. Вступ IDEAS «Не реалізовано» застарів: станом на цей аудит 18 позицій зроблено
   (майстер, офлайн, власні принтери, банер значень, бібліотека, SolidCraft обидва
   напрями, preflight, підсумок по всіх пластинах, схема прискорення, MCP render_view/pick).
2. Майстер описано як ідею, а він працює з 0.1.0 (`wizard.rs`, 7 кроків).
3. Авто-орієнтація (III.12) не позначена, хоча існує з 0.1.0.
4. `render_plate` у MCP (III.15) існує з 2026-11-16; з 2026-12-17 IDEAS п. 15 знає і про нього,
   і про закриті `render_view`/`pick`.
5. Камери A1/P1 (III.6) працюють з 0.1.0, IDEAS подає пункт як повністю відкритий.
6. Розкладання (III.11) закрито власним контурним алгоритмом (0.1.8), не NFP —
   формулювання пункту подає роботу як майбутню.
7. Розділ SolidCraft каже «зроблено у гілці», а гілки злито в main
   (`3188de4`, `ee75296`); «Custom…» для Send to Slicer уже описано в SOLIDCRAFT.md.
8. Прототипи в гілках (`t3/slice-result-content-cache`, `t3/ams-mapping-ciede2000-prototype`,
   `t3/custom-printer-no-base`, `t3/engine-compare-prototype`) не в `main`: IDEAS
   має позначати їх як часткові саме з посиланням на гілку.

## Зміни з попереднього аудиту

Перераховано рядки, де змінився стан (було → стало). Підсумкові числа перераховано
за рядками таблиці: попередній підсумок мав розбіжність на один пункт
(14 зроблено / 14 частково проти 15 / 13 за фактичними рядками).

| № | Було | Стало | Доказ |
|---|---|---|---|
| I.1 | не зроблено | частково (гілка `t3/engine-compare-prototype`) | `crates/slicer/src/compare.rs:455` (у гілці), MCP `compare_engines` (`crates/mcp/src/session.rs:1219` у гілці); у main — лише `gcode_stats` (`crates/mcp/src/session.rs:743`) |
| I.3 | не зроблено | частково (гілка `t3/engine-compare-prototype`) | `config_diff` (`crates/slicer/src/compare.rs:237` у гілці); є порівняння пресетів (`crates/app/src/preset_manage.rs:41`) |
| II.7 | не зроблено | частково (гілка `t3/custom-printer-no-base`) | `crates/app/src/create_printer.rs:319,440-441,562-566` (у гілці), тест `crates/slicer/tests/custom_base.rs`; у main — лише `inherits` |
| II.8 | не зроблено | зроблено | `recalc_extruder_areas` (`crates/app/src/create_printer.rs:235`), підключено `:331-338`, тести `:720-805` |
| III.2 | не зроблено | частково | `crates/project/tests/threemf_fuzz.rs`, `Project::load_3mf_bytes` (`crates/project/src/threemf.rs:209`); cargo-fuzz немає |
| III.3 | не зроблено | частково (гілка `t3/ams-mapping-ciede2000-prototype`) | `crates/lan/src/ams_map.rs:97,198,266` (у гілці); у main `crates/app/src/device.rs:3131-3133` досі `use_ams=false` |
| III.5 | частково | зроблено | `crates/app/src/device/preflight.rs:53`, підключено `crates/app/src/device.rs:3495-3510`, `SLICENV_FAKE_PREFLIGHT` `device.rs:2986` |
| III.7 | не зроблено | частково (гілка `t3/slice-result-content-cache`) | `crates/app/src/slice_cache.rs:192,245-264` (у гілці); у main лише `SliceStamp` (`crates/app/src/plate_strip.rs:29`) |
| III.10 | частково | зроблено | `gcode::summarize` (`crates/gcode/src/summary.rs:63`), `plate_strip.rs:349-370`, `preview.rs:1614-1671`, MCP `crates/app/src/mcp.rs:452-467` |
| III.16 | не зроблено | частково | `crates/project/tests/edit_monkey.rs` (без GUI), злиття `90f8834` |

Стан не змінився, але доказ оновлено: III.14 — додано схему прискорення
(`crates/gcode/src/view.rs:7-18,81-83,330-344`), ID-буфера досі нема; UX.9 —
свіжі рядки для наявних split-кнопки, експорту й назви вікна (`tabs.rs:31,127-138`).
