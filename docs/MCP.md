# MCP: керування слайсером з AI-агентів

[English](MCP.en.md) · **Українська**

Крейт `crates/mcp` — сервер [Model Context Protocol](https://modelcontextprotocol.io) (stdio) на офіційному
Rust SDK `rmcp 3.8`. Claude Code, Claude Desktop та інші клієнти відкривають 3MF, читають профілі й налаштування,
редагують розкладку, нарізають пластину та читають статистику G-code.

## Архітектура

Два транспорти використовують спільний шар інструментів `Session` через `host::Host`:

```text
stdio → Server → Host (Mutex<Session>) → власний проєкт та History
HTTP  → Server → Host (GUI Bridge) → async_channel → GPUI Workspace
```

`Server` запускає синхронні host-виклики через `spawn_blocking`. GUI-міст надсилає завдання обмеженим
асинхронним каналом; `cx.spawn_in` приймає їх у головному потоці. Серверний потік не має посилання на
Workspace. Інструменти використовують короткоживучий знімок Session (сітки Arc-shared), а успішні зміни
повертаються через `Workspace::checkpoint` та `project_changed`: сітки, Preview і viewport оновлюються,
Ctrl+Z і MCP undo/redo використовують спільну історію.
`open_project` завершується через спільний з UI `install_open_project`: скидає історію, вибір, камеру та застосовує профілі нового файлу. Невдала зміна не застосовується.
`slice_plate` забирає знімок із GUI, готує й запускає нарізку в робочому потоці. Знімок несе рушій, каталог,
вибір профілів і правки вікна: агент нарізає те, що людина бачить на панелі «Друк» (раніше — профілі, збережені у файлі).
`render_plate` на UI-потоці бере лише знімок проєкту, стіл принтера й колір філаменту; сітку й офскрін-рендер
(`viewer::plate_snapshot`, той самий фоновий рендерер, що й мініатюри) робить потік HTTP. Крейт `mcp` не залежить
від wgpu/GPUI (CI перевіряє `cargo tree`), тож у `slicenv-mcp` рендерера немає, а проксі до вікна — теж: інструмент є
в `tools/list` обох серверів, але stdio повертає помилку з порадою підключитися до застосунку по HTTP.
`render_view` і `pick` (IDEAS п. 15) цю прогалину закривають: власний CPU-растеризатор прямо в крейті `mcp`
(модуль `render.rs`: ортографічна камера, z-буфер, буфер ID), без жодних GPU-залежностей — однаково працюють
у stdio й у застосунку, тож агент бачить картинку й «що під пікселем» навіть headless.

Нативний cloud-плагін у stdio-процесі не пише в протокольний stdout: `main.rs` використовує приватну
копію fd 1 і перенаправляє вивід плагіна до `/dev/null`.

Третій шлях — чат claude.ai через воркер: окремий, вужчий перелік інструментів і окремий дозвіл ([RELAY.md](RELAY.md)).

Коли вікно закрито, а робота у фоні ввімкнена, чат claude.ai обслуговує та сама `Session` без вікна
(`crates/app/src/background/host.rs`, [RELAY.md](RELAY.md#робота-у-фоні)); локальний HTTP-сервер закривається разом із вікном.

### Безпека

* HTTP слухає тільки `127.0.0.1`. Кожен запит (включно з initialize і GET) потребує `Authorization: Bearer TOKEN`.
  Будь-який Origin, крім http(s) loopback IP / localhost, повертає 403; без токена — 401.
* 256-бітний випадковий токен зберігається у `$XDG_CONFIG_HOME/slicenv/mcp-token` (типово `~/.config/slicenv/mcp-token`),
  права 0600. Регенерація атомарно замінює файл і перезапускає сервер, закриваючи старі MCP-сесії.
* HTTP і редагування вимкнені за замовчуванням. `open_project` у GUI теж потребує дозволу редагування,
  оскільки замінює відкритий проєкт; у headless це початкове завантаження власної копії.
* **Лише читання за замовчуванням.** Без `--allow-edit` інструментів зміни немає в `tools/list`, а `Session` відхиляє їх і при прямому виклику.
* Інструментів керування принтером немає. `printer_status` — тільки читання (сесія Bambu Studio → один знімок телеметрії;
  `allow_control` лишається `false`). Без збереженої сесії повертає зрозумілу помилку.
* `open_project` приймає лише `.3mf`/`.stl`, `gcode_stats` — `.gcode`/`.3mf`, `save_project` — лише `.3mf` і тільки явний шлях
  (оригінал не перезаписується мовчки).

## Інструменти

Довжини — мм, час — секунди. Помилка інструмента — результат із `isError: true` і текстом українською, не збій протоколу.

| Інструмент | Аргументи | Результат |
|---|---|---|
| `open_project` | `path` (`.3mf`/`.stl`) | як `project_summary`; скидає undo |
| `new_project` ✎ | — | порожній проєкт з однією пластиною, як `project_summary`. Застосунок відкриває його в новій вкладці (порожній «Без назви» бере той самий); `slicenv-mcp` заміняє відкритий і відмовляє, якщо в ньому є незбережені зміни |
| `project_summary` | — | пластини, об’єкти (`position`, `rotation_deg`, `scale`, `bounds_min/max`, `size_mm`, `triangles`, `source_files` — файли STL / OBJ / 3MF, з яких додано частини), профілі у файлі (`profiles`) і вибрані (`selected_profiles`), діапазони висот (`layer_ranges`), `unsaved_changes`, `can_undo/can_redo`, `settings_check` — зауваження до налаштувань конфігу 3MF (`severity`, `rule`, `key`, `message`, `fix`; як блок «Зауваження» в доці «Друк»); лише в застосунку — `slicing` (як «Усі пластини» Перегляду): по кожній нарізаній пластині час (`time_s`) і вага (`filament_g`), суми `time_s` і філаменту по слотах (`tools`: `slot`, `m`, `g`, `cost`), `unsliced` — пластини без чинної нарізки, `filament_pending` — філамент ще обчислюється |
| `list_profiles` | `kind`: `machine`\|`process`\|`filament`; `machine?`; `contains?` | `names` сумісних профілів (за замовчуванням — вибраний принтер, інакше принтер проєкту) |
| `get_profile` | `kind`, `name`, `keys?: string[]`, `contains?` | розгорнутий (`inherits` розкритий) профіль; фільтр за ключами |
| `explain_setting` | `key` | назва, опис (en/uk), тип, межі, типове, enum, `documentation_url`; для опечатки — схожі ключі |
| `gcode_stats` | `path` (`.gcode`/`.gcode.3mf`) | шари, час, філамент (г/м/см³), межі, довжина екструзії за ролями |
| `slice_plate` | `plate`, `machine?`, `process?`, `filament?` | час, г філаменту, шари, висота шару, `warnings`, шлях до `.gcode.3mf`; нарізає з перевизначеннями `set_overrides`; з `progressToken` — `notifications/progress`, `notifications/cancelled` зупиняє рушій ([нижче](#прогрес-і-скасування-slice_plate)) |
| `compare_engines` | `path` (`.3mf`/`.stl`), `plate`, `engines: ["orca:2.4.2", …]` (2–N, перший — базовий), `machine?`/`process?`/`filament?`/`bed_type?`, `align?: asis\|aligned`, `allow_newer_file?` | таблиця метрик на рушій (час повний/моделі, філамент мм/г загальний і по слотах, шари, зміни філаменту), дельти до першого, диф `CONFIG_BLOCK` (змінені/додані/прибрані, `noise_filtered`), `aligned` — що перенесено й чому решта ні; падіння одного рушія — рядок з помилкою ([нижче](#порівняння-рушіїв-compare_engines)) |
| `list_faces` | `object`, `instance?`, `limit?` (8, ≤ 50) | `{total, faces: [{face, normal, area_mm2, center, on_bed}]}` — плоскі грані опуклого корпуса (`Project::convex_hull_planes`, режим «Опуклий корпус»), від найбільшої; номери — для поточної орієнтації |
| `get_overrides` | `scope?`, `object?`, `plate?` | без `scope`: `{process, filament, machine, objects: [{object, name, values}], plates: [{plate, values}]}` (лише непорожні); з `scope` — одна область |
| `printer_status` | `printer?` | стан, прогрес, температури, шари (потрібна сесія Bambu Studio) |
| `render_plate` | `plate`, `size?` (128–2048, 768), `view?`: `iso`\|`top` | лише застосунок: PNG пластини зі столом (`image`-контент) + JSON `{plate, size_px, view, bed_mm, objects}` (об’єкти — як у `project_summary`); `slicenv-mcp` відповідає помилкою «лише в застосунку» |
| `render_view` | `path?` (`.3mf`/`.stl`, лише читання), `plate?` (1), `view?`: `iso`\\|`top`\\|`front`\\|`left`\\|`right` або `azimuth_deg?`/`elevation_deg?`, `size?` (64–1024, 768) | PNG кадру (`image`-контент) + JSON: `camera`, `bed_mm`, `objects` (з `color`), `triangles`, `render_ms`; CPU-рендер без GPU, працює і в stdio ([нижче](#cpu-рендер-render_view-і-pick)) |
| `pick` | `x`, `y` + ті самі параметри кадру, що `render_view` | що під пікселем кадру: `{hit, object, instance, name, part, part_index, triangle, point_mm, normal}` або `hit: false` (+ `bed_point_mm`, коли промінь перетинає стіл) |
| `ui_state` | — | лише застосунок (не `slicenv-mcp`): знімок стану вікна — сторінка, камера, прямокутник в’юпорта, вибір і його рамки, повзунки Preview, налаштування; той самий JSON, що `SLICENV_UI_TRACE` (див. `docs/TESTING.md`) |
| `add_model` ✎ | рівно одне з `path` (`.stl`/`.3mf`/`.obj`) \| `url` (публічний https) \| `data_base64`; `name?`, `plate?` (1), `count?` (1–500), `spacing_mm?` (5), `overflow?` | `{added: [об’єкти], new_plates, new_project}` ([нижче](#додати-модель-add_model)) |
| `replace_model` ✎ | те саме одне джерело, що в `add_model`; `name?`, `objects?: id[]` (усі), `mapping?: {назва або "#N": id \| id[]}`, `plate?`, `overflow?` | `{replaced, added, missing, warnings}` ([нижче](#оновити-модель-replace_model)) |
| `update_plates` ✎ | `add?: [{name?, bed_type?, locked?}]`, `update?: [{plate, name?, bed_type?: рядок\|null, locked?}]`, `order?: номери[]` | `{plates: [{index, name, locked, bed_type, objects}]}` ([нижче](#пластини-об’єкти-й-діапазони-висот)) |
| `delete_plate` ✎ | `plate`, `objects?`: `delete`\|`move`, `to_plate?` (для `move`) | `{plates}`; непорожня пластина без `objects` — помилка |
| `move_to_plate` ✎ | `moves: [{object, instance?, plate}]`, `create_plates?`, `spacing_mm?` (5) | `{objects, new_plates}`; не вміщується — помилка з переліком, без змін |
| `duplicate_object` ✎ | `object`, `instance?` (0), `count?` (1–500), `plate?` (та сама), `separate?`, `spacing_mm?` (5) | `{added: [об’єкти]}` |
| `delete_objects` ✎ | `objects: [{object, instance?}]` | `{deleted, plates}` |
| `rename_object` ✎ | `object`, `name` | `{object, name}` |
| `set_layer_ranges` ✎ | `object`, `ranges: [{min_z, max_z, values}]` (`[]` — прибрати) | `{object, name, ranges, warning?}` |
| `select_profiles` ✎ | `machine?`, `process?`, `filament?`, `discard_edits?` | `{selected, previous, discarded_edits, undoable: false}` ([нижче](#вибір-профілів-select_profiles)) |
| `transform_object` ✎ | `object`, `instance?`, `scale?[3]`, `rotate_deg?[3]`, `translate?[3]`, `center_on_plate?`, `drop_to_bed?` | оновлений об’єкт; операції — відносні, у цьому порядку |
| `arrange_plate` ✎ | `plate`, `spacing_mm?`, `preset?` | об’єкти пластини після контурного розкладання в межах столу з профілю принтера |
| `orient_plate` ✎ | `plate`, `spacing_mm?`, `preset?` | `{plate, objects, moved, unplaced, warning?}` після автоорієнтації (`project::orient`, алгоритм Orca); `moved` / `unplaced` — `[{object, instance}]`; заблоковану пластину відхиляє |
| `lay_on_face` ✎ | `object`, `instance?`, `face?` (номер з `list_faces`) \| `normal?[3]` | оновлений об’єкт + `laid_on`; поворот навколо центру рамки й опускання на стіл (`Project::lay_on_normal`, як «покласти на грань» у застосунку); заблоковану пластину відхиляє |
| `set_overrides` ✎ | `scope`: `process`\|`filament`\|`machine`\|`object`\|`plate`; `object?` / `plate?`; `values: {ключ: значення\|null}`; `clear?` | чинні значення області й `undoable` |
| `undo` / `redo` ✎ | — | `{applied, label}` |
| `save_project` ✎ | `path` (`.3mf`) | `{saved}` |

`arrange_plate` приймає режими `dense`, `loose`, `quick_print` і `less_movement`.
Без `preset` застосовує `dense`, проміжок 5 мм і нульовий відступ від краю.
З явним режимом проміжок за замовчуванням становить відповідно 3, 12, 3 або 2 мм, відступ — 0,5 мм.
`spacing_mm` має пріоритет. При нестачі місця помилка містить знайдену місткість,
а проєкт лишається без змін. Детальніше у [ARRANGE.md](ARRANGE.md).

✎ — лише з `--allow-edit`. JSON-схеми аргументів віддає `tools/list` (генеруються з Rust-структур у `session.rs`).
`orient_plate` використовує той самий `Project::orient_instance`, що й кнопка Q в апці; на Phone Stand дає 95.23 × 80.75 × 98 мм — як `orca-slicer --orient 1`.
Повернуті деталі, що перетнулися з іншими або вийшли за стіл, стають на вільне місце (`moved`) із проміжком, як в
`arrange_plate`; без зіткнень позиції не змінюються. Якщо місця бракує, виклик успішний: деталі повернуті, `unplaced`
називає ті, що досі перетинаються або виходять за стіл, а `warning` це пояснює ([AUTO-ORIENT.md](AUTO-ORIENT.md)).

### Додати модель (`add_model`)

* **Куди.** Наявні об’єкти лишаються на місці, нові лягають у вільне місце; на порожній пластині одна модель
  стає в центр. Не вміщується — помилка без змін; з `overflow: true` модель іде на наступні незаблоковані
  пластини, а потім на нові. Без відкритого проєкту створюється новий (у застосунку — вкладка «Без назви»).
* **Формат** `url` і `data_base64` визначається за вмістом, не за розширенням; `url` — до 256 МБ, `data_base64` — до 64 МБ. Для `path` і
  `url` назва — з імені файлу. `source_files` мають лише моделі з `path`.
* **3MF** приносить об’єкти з їхніми налаштуваннями, але не профілі принтера: для них є `open_project`.
* **Безпека `url`.** Лише https і лише публічні адреси: loopback, локальна мережа (принтери), link-local і
  Tailscale відхиляються, зокрема після кожного переспрямування; з’єднання прив’язане до перевіреного IP.
  Завантажує системний `curl` без `~/.curlrc`. Для файлу на цій машині — `path`.

### Оновити модель (`replace_model`)

Для кола «змінити форму в CAD → надрукувати знову»: нова версія файлу стає на місце старої, а те, що людина налаштувала в
Slicenv, лишається. Логіка — `Project::replace_model` (`crates/project/src/replace.rs`).

* **Зіставлення** — за точною назвою деталі (об’єкта 3MF). По одній деталі з обох боків — пара незалежно від назв.
  Порожні чи однакові назви, або жодного збігу — помилка зі списком кандидатів; тоді передай
  `mapping: {"скоба": 3, "#2": [4, 5]}`: ключ — назва деталі у файлі або `#N` (її номер з 1), значення — `id` об’єкта чи
  кілька (копії з `add_model count`). `objects` обмежує, які об’єкти можна оновлювати; деталь об’єкта поза списком
  пропускається з попередженням, а деталь, якої в проєкті немає зовсім, додається й тоді.
* **Лишаються** позиція, поворот, масштаб, копії, назва, перевизначення об’єкта й частин, діапазони висот, філамент,
  модифікатори людини. Центр сітки в XY — на місці старого, після заміни деталь стоїть на столі. Частини одного
  об’єкта зіставляються за назвами й стають одна відносно одної так, як у новому файлі.
* **Налаштування з файлу не застосовуються** до наявних об’єктів: розбіжності — у `replaced[].setting_differences`
  (`part`, `key`, `project`, `file`; `project: null` — у проєкті ключа немає) і `replaced[].file_layer_ranges`.
  Ключі об’єкта можна застосувати через `set_overrides`, діапазони висот — через `set_layer_ranges`.
* **Діапазон висот до верху росте з деталлю.** Якщо верхній діапазон сягав верху старої деталі (допуск 0,05 мм), а нова
  вища, його `max_z` подовжується до нової висоти: `replaced[].extended_layer_range {from, to}` і рядок у `warnings`.
  Значення й решта діапазонів не змінюються. Діапазон, що закінчувався нижче верху, лишається, з попередженням;
  для нижчої деталі діапазони не обрізаються. Висота — з поворотом і масштабом, найбільша серед копій.
* **Фарбування** (опори, шов, колір) прив’язане до трикутників: на зміненій сітці воно втрачається, `warnings` називає
  що саме. Деталь, форма якої не змінилася (`changed: false`), лишається як була, разом із фарбуванням.
* **Нові деталі** стають у вільне місце на `plate` (типово — пластина першої заміненої) зі своїми налаштуваннями; не
  вміщуються — помилка або, з `overflow: true`, інші пластини. **Відсутні у файлі** не видаляються, а перелічуються в `missing`.
* **`warnings`** також: перетин із сусідом або вихід за стіл (об’єкти не розсуваються), інший поворот у файлі,
  втрачена відповідність змінної висоти шару й вушок країв.
* Усе або нічого, одна дія undo. Заблокована пластина — помилка. Дзеркало, вписане у стару сітку, на нову не переноситься.

### Пластини, об’єкти й діапазони висот

Логіка — `crates/project/src/plates.rs`. Кожен виклик — усе або нічого й одна дія undo. Ці інструменти відхиляють зміни на
заблокованій пластині; розблокувати її можна в `update_plates` (`locked: false`), зокрема разом з іншою зміною. Стан
читається з `project_summary`: `plates[]` (`name`, `locked`, `bed_type`) і `layer_ranges: [{object, name, ranges}]`.

Розкласти 3MF із трьох деталей на три пластини:

```json
{"name": "move_to_plate", "arguments": {"create_plates": true, "moves": [{"object": 2, "plate": 2}, {"object": 3, "plate": 3}]}}
```

* **`update_plates`** виконує `update`, потім `add` (номери — після наявних), потім `order` — перелік усіх номерів у новому
  порядку: `[3, 1, 2]` ставить третю пластину першою. Об’єкти, назва, тип столу й блокування переїжджають разом.
* **`delete_plate`**: наступні пластини отримують номери на один менші; остання пластина замінюється порожньою.
* **`move_to_plate`**: без `instance` — усі копії об’єкта. Деталь стає у вільне місце (може повернутися на 90°, щоб
  уміститися), єдина на порожній пластині — у центр; об’єкти, що вже там, зокрема й передані, не рухаються.
  `create_plates` додає пластини підряд після наявних; номер із пропуском — помилка.
* **`duplicate_object`**: копії спільні за налаштуваннями; `separate: true` — окремі об’єкти зі своїми `id`,
  перевизначеннями й діапазонами. Назва в них та сама: перед `replace_model` дай іншу через `rename_object` або
  передай `mapping`.
* **`delete_objects`**: без `instance` — об’єкт з усіма копіями. Номери наступних копій зсуваються.
* **`set_layer_ranges`** замінює всі діапазони об’єкта, спільні для його копій. Ключі й значення перевіряє та сама схема,
  що в `set_overrides`; діють лише ключі рівня частини (`wall_loops`, `sparse_infill_density`…), `layer_height` і
  `extruder` — інші рушій у діапазоні пропускає, тому вони відхиляються. Діапазони можуть торкатися, але не
  перекриватися. `warning` — діапазон вищий за об’єкт. Без `layer_height` у діапазон записується чинна висота шару
  об’єкта: без неї OrcaSlicer 2.4.2 й 2.5.0 та Bambu Studio 02.07.01 аварійно завершуються (сигнал 11), тож і збережений
  файл мусить її мати. Після зміни висоти шару в процесі онови й діапазони. У діапазони без висоти з чужих 3MF Slicenv
  дописує чинну лише в копію для нарізки: проєкт не змінюється, і такий діапазон іде за процесом.

### Вибір профілів (`select_profiles`)

У застосунку — та сама дія, що вибір у панелі «Друк»: новий принтер приносить типові процес і філамент (з урахуванням
«Моїх філаментів»), списки, стіл і нарізка оновлюються. У stdio вибір діє для сесії: його беруть `slice_plate`,
`list_profiles`, `arrange_plate`, `add_model`, `render_view`, а `save_project` пише профілі у файл; `open_project` його скидає.

* Лише назви з `list_profiles`: несумісний із принтером профіль — помилка.
* Правки поверх профілю, який замінюється (людини чи `set_overrides`, а також значення, що їх приніс файл проєкту), без
  попередження не губляться: помилка перелічує їх, `discard_edits: true` відкидає. Правки профілів, які лишаються, і
  вибраний колір філаменту зберігаються.
* Undo немає, як і в людини; повернутися — вибрати `previous`. Чинний вибір — `project_summary.selected_profiles`
  (`null` у stdio, доки нічого не вибрано), а `profiles` — те, що записано у файлі.

### Покласти на грань (`list_faces` → `lay_on_face`)

Агент не бачить сітку, тож грань вибирається зі списку кандидатів: `list_faces` повертає плоскі грані опуклого корпуса
(дрібні грані заокруглень відкинуто, як у застосунку) з площею, зовнішньою нормаллю й центром у координатах пластини;
`on_bed: true` — грань, що вже лежить на столі. `lay_on_face {face: N}` кладе на N-ту з цього списку (порядок — за площею,
тож номер стабільний, доки орієнтація не змінилась), `lay_on_face {normal: [x, y, z]}` — на грань із такою зовнішньою
нормаллю (`[0, 0, 1]` — догори дном; не мусить бути одиничною). У застосунку обчислення корпусу йде фоновою задачею, як
`orient_plate`. Наживо (Phone Stand, застосунок): `list_faces` → 6 граней, найбільша 5954.7 мм² з нормаллю
`[0, −0.99, 0.16]`; `lay_on_face {face: 0}` → 95.23 × 80.75 × 98 мм — той самий результат, що `orient_plate`.

### CPU-рендер `render_view` і «що під пікселем» `pick`

`render_plate` потребує запущеного застосунку (wgpu-офскрін), тож у headless-`slicenv-mcp` рендерера немає.
`render_view` малює сам, на CPU (`crates/mcp/src/render.rs`, IDEAS п. 15): ортографічна камера, z-буфер,
буфер ID і плоский ламберт (амбієнт + дифуз), сітка столу через 10 мм і контур printable_area. Жодних
GPU-залежностей, тож інструмент однаково працює по stdio і в застосунку по HTTP; у stdio він і задуманий.

* **Кадр.** Параметри: `path` (`.3mf`/`.stl`; без нього — відкритий проєкт; файл лише читається, сесія й
  undo не змінюються), `plate` (за замовчуванням 1), `view` — `iso` (ракурс в’юпорта: азимут −100°,
  елевація 35°), `top`, `front` (з −Y), `left`, `right` — або довільні `azimuth_deg` (0 — збоку +X,
  −90 — спереду, 180 — зліва) та `elevation_deg` (від −90 до 90, 0 — збоку, 90 — згори), `size`
  64–1024 (768). Кадр вміщує стіл разом з об’єктами; стіл — з профілю принтера проєкту, інакше з
  `printable_area` конфігу, інакше 256 мм.
* **Результат.** `image`-контент PNG + JSON: `camera` (ортографічна: `target_mm`, `eye_mm`, `forward`,
  `right`, `up`, `px_per_mm`), `bed_mm`, `objects` (як у `project_summary`, плюс `color` — колір
  філаменту екструдера об’єкта з `filament_colour`, за відсутності типовий `#00AE42`), `triangles`,
  `render_ms`. Проекція: `px = (p − target)·right·px_per_mm + size/2`,
  `py = size/2 − (p − target)·up·px_per_mm`; промінь пікселя йде з `eye_mm` у напрямку `forward`
  (ортографічний — промені паралельні).
* **`pick`.** Ті самі параметри кадру плюс `x`, `y` (0 — лівий верхній кут). Той самий растеризатор
  будує буфер ID і промінь через центр пікселя: `hit: true` з `object`, `instance`, `name`, `part`
  (назва частини), `part_index`, `triangle`, `point_mm` і `normal` поверхні — або `hit: false`
  (порожньо; `bed_point_mm` — де промінь перетинає площину столу, якщо туди влучає). Буфер ID гарантує,
  що відповідь збігається з картинкою: ближчий об’єкт перекриває дальній.
* **Ліміти й безпека.** `size` 64–1024; не більш як 1 000 000 трикутників пластини (перевищення —
  зрозуміла помилка, а не виснення); лише `.3mf`/`.stl`; лише читання — інструмент не потребує
  `--allow-edit` і нічого не пише.
* **Швидкість** (release, ця машина): сфера 100 000 △ у кадрі 768 px — ≈15 мс; справжній
  Capybara (42 496 △) — 56 мс разом із PNG і base64.

Наживо (справжній `slicenv-mcp` stdio, `~/Documents/3d-models/Easier_Supports_Sleepy_Fat_Capybara.3mf`,
лише читання): `render_view {plate: 1, view: "iso"}` → PNG 768×768, 42 496 △, 56 мс (кольори моделі —
сірий і білий, з `filament_colour` самого 3MF); `pick` у центр кадру top → `hit: true`,
`sleepy_fat_capybara.stl`, `point_mm [90.14, 89.86, 23.75]`. Артефакти: `/tmp/render-capybara-iso.png`,
`/tmp/render-capybara-top.png`.

### Перевизначення налаштувань (`set_overrides`)

| `scope` | Де живе | Undo | Нарізка |
|---|---|---|---|
| `process` / `filament` / `machine` | поверх вибраних профілів; у застосунку — ті самі правки, що в «Налаштуваннях» (видно людині, позначка «змінено»). `save_project` пише їх у `project_settings.config` | ні (як і ручні правки профілів) | `--load-settings` / `--load-filaments` |
| `object` (+ `object`) | налаштування об’єкта в 3MF (`model_settings.config`) | так | рушій бере з 3MF |
| `plate` (+ `plate`) | `curr_bed_type` (= тип столу пластини), `print_sequence` | так | рушій бере з 3MF |

* Ключ перевіряється за `settings::Schema` рушія (Bambu Studio чи OrcaSlicer): невідомий ключ — помилка зі схожими
  ключами; значення не того типу, поза межами чи переліком — помилка з типом, межами й допустимими значеннями; ключ іншого
  профілю (`nozzle_temperature` у `process`) — підказка `scope: filament`; для `object` — лише ключі, які схема дозволяє
  перевизначати для об’єкта. Помилка в одному ключі не змінює нічого.
* Значення: рядки Bambu (`"0.2"`, `"15%"`), числа (`40` для відсотка стає `"40%"`), `true`/`false` (→ `"1"`/`"0"`);
  векторний ключ — масив або одне значення (`205` → `["205"]`). `null` скидає ключ, `clear: true` — усю область
  (призначення філаменту `extruder` в об’єкта лишається).
* `spiral_mode` пластини не підтримується: OrcaSlicer 2.4.2 CLI записане в 3MF значення ігнорує — став `spiral_mode` у `process`.
* Наживо (OrcaSlicer 2.4.2, Phone Stand, A1 / `0.20mm Standard @BBL A1`): без правок 50.59 г; `process`
  `sparse_infill_density: 60` → 71.08 г; `object` `wall_loops: 6` → 88.99 г; `plate` `print_sequence: by object`,
  `curr_bed_type: High Temp Plate` → у конфігу G-code `print_sequence = by object`, `curr_bed_type = High Temp Plate`.

### Прогрес і скасування `slice_plate`

* Якщо клієнт передав `_meta.progressToken`, сервер кожні 250 мс читає лог рушія (`--debug 4`, `crates/slicer/src/cli.rs`)
  і надсилає `notifications/progress`: `progress` — відсоток рушія, `total: 100`, `message` — етап рушія англійською
  (`Generating perimeters`, `Generating G-code: layer 305`; до першого рядка логу — «запуск рушія»). Протокол вимагає,
  щоб `progress` зростав: новий етап без нового відсотка додає 0.01 (80 → 80.01 → 80.02), сумісний режим, що
  перезапускає рушій, відсоток назад не повертає. Без `progressToken` сповіщень немає.
* `notifications/cancelled` зупиняє процес рушія (`Child::kill` за PID через `slicer::SliceCancellation`, без `pkill`),
  робоча тека нарізки видаляється. Відповіді на скасований запит за специфікацією MCP немає — rmcp її відкидає; клієнт
  може одразу робити наступні виклики. Рушій зупиняється й тоді, коли обробник кидається без `cancelled` (обрив
  HTTP-сесії, зупинка сервера). У застосунку той самий токен скасування в черзі фонових задач: нарізка людиною чи
  правка проєкту, як і раніше, зупиняють MCP-нарізку.
* Наживо (OrcaSlicer 2.4.2, Phone Stand): `0 «запуск рушія»` → `80 «Generating G-code: layer 74»` → `80.01 «… layer 305»`
  → `80.02 «… layer 382»` → результат за 2 с; скасування на 1.2 с (layer 74) — відповіді немає, процесу рушія немає,
  тека нарізки видалена, сервер далі відповідає.

### Порівняння рушіїв (`compare_engines`)

Нарізає один `.3mf` (Bambu/Orca) або `.stl` кількома рушіями **послідовно** і повертає таблицю
метрик з дельтами до першого. Пише лише в кеш нарізок, не потребує `--allow-edit`. Рушії задаються
як `orca:2.4.2` / `bambu:02.07.01.62-…` (керовані версії з `<data>/engines/<family>/`, тека версії
чи версія з `manifest.json`) або `orca:/шлях/до/бінарника`; перший — базовий. Профілі — тими самими
назвами в каталозі кожного рушія (без аргументів — з `project_settings.config`, для STL — лише
явно). Геометрія фіксована: `--arrange 0 --orient 0`, як у нарізці — інакше різні розкладачі
клали б на пластину різні набори об’єктів.

Послідовність не випадкова: глобальний `ACTIVE_SLICE` у нарізці скасовує попередній запуск при
кожному новому виклику з новим токеном, тож увесь пакет ділить один `SliceCancellation` — рушії
не вбивають один одного, а `notifications/cancelled` чи зовнішня нарізка зупиняють увесь пакет.
Прогрес — той самий механізм, що в `slice_plate`.

Два режими вирівнювання (`align`):

* `asis` (типове) — кожен рушій зі своїми рідними дефолтами профілю: реальна різниця версій,
  включно з дрейфом дефолтів (Orca 2.4.2 → 2.5.0: `enable_arc_fitting: 1 ↔ enabled`,
  `bed_temperature_formula: by_first_filament → by_highest_temp`).
* `aligned` — ключі, спільні для обох рушіїв, примусово однакові (значення першого, перевірка за
  `settings::Schema` цільної родини: несумісні enum/bool не переноситься). Ключі, яких у цільного
  немає або які він не приймає, перераховано з причинами в `aligned.unaligned` — так різниця самих
  алгоритмів відділяється від дрейфу налаштувань.

Диф `CONFIG_BLOCK` (фактично підставлені налаштування з G-code кожного рушія) фільтрує шум —
ідентифікатори, дати, версії й шляхи (`filament_ids`, `upward_compatible_machine`, `from`,
`version`, `thumbnails` тощо; лічильник прихованих різних ключів — `noise_filtered`). Значення
довші за 200 символів (шаблони G-code до 12 КБ) обрізаються з «…». Метрики — з G-code кожного
рушія: час повний і моделі, шари, `max_z`, філамент мм/г загальний і по слотах (Orca пише
`; filament used [mm|cm3|g] =`, Bambu — лише загальні підсумки), зміни філаменту
(`; total filament change =`, буває лише в багатокольорових).

Падіння одного рушія (немає профілю в його каталозі, код −18, аварія) — рядок з `error` і
`ok: false`, решта таблиці нарізається. Наскрізний приклад — справжні керовані рушії,
синтетична сфера з `tools/bench/fixture_3mf.py` (A1, `0.20mm Standard @BBL A1`, тимчасовий HOME):

```text
asis, базовий bambu:02.07.01.62:
  BambuStudio-02.07.01.62   2022 с, 200 шарів, 11.40 г, конфіг 553 ключів
  OrcaSlicer 2.4.2          2192 с (+8.4 %), 11.12 г (−2.46 %), диф: змін 27 / додано 218 / прибрано 148
  OrcaSlicer 2.5.0-beta     1989 с (−1.6 %), 11.30 г (−0.88 %), диф: змін 24 / додано 271 / прибрано 100
asis, пара orca:2.4.2 → orca:2.5.0-beta:
  час −9.3 %, філамент +1.6 %, диф: змін 12 / додано 102 / прибрано 1
aligned, та сама пара:
  вирівняно 294 ключі (форсовано 10), не перенесено 62 (немає в профілях 2.5.0-beta);
  час −0.6 %, філамент 0.0 %, диф звівся до 6 змінених ключів
```

Різницю часу −9.3 % у парі Orca майже повністю створив дрейф дефолтів профілів між версіями
(серед 12 змінених ключів — `sparse_infill_pattern: crosshatch → grid`, `enable_arc_fitting:
1 → enabled`, шаблони `machine_start_gcode`): після вирівнювання лишилося −0.6 % — це вже
самі алгоритми. Без дифу `CONFIG_BLOCK` таке легко сплутати з прискоренням рушія.

## Підключення до відкритого вікна

Ctrl+, → **MCP (AI-агенти)** → картка **Програми на цьому комп’ютері** → увімкни сервер. Статус показує
фактичний порт. (Картка **Claude у вебі** — зв’язок із claude.ai, [RELAY.md](RELAY.md).) Окремий перемикач
дозволяє редагування; зміни порту, дозволу й токена перезапускають HTTP-сесії. Кнопки копіюють команду
Claude Code та JSON із токеном; сам порт (0 — випадковий) і токен — у згорнутому «Порт і токен».

Типовий порт нових установок — 17357: він поза діапазонами, з яких порти роздають Windows із Hyper-V
(1024–15000 або 49152–65535) і Linux (32768–60999). Збережений раніше порт (до 0.1.9 типовим був 7357) не
змінюється. Якщо порт зайнятий або зарезервований системою, сторінка каже про це й пропонує «Узяти вільний
порт»; сам Slicenv порт не міняє, бо адресу вже можуть мати інші програми. Після зміни порту скопіюй команду
підключення наново.

```sh
claude mcp add --transport http slicenv http://127.0.0.1:17357/mcp --header "Authorization: Bearer TOKEN"
```

```json
{"mcpServers":{"slicenv":{"type":"http","url":"http://127.0.0.1:17357/mcp","headers":{"Authorization":"Bearer TOKEN"}}}}
```

JSON підходить `.mcp.json` та клієнтам із підтримкою Streamable HTTP. Для Claude Desktop без підтримки
віддалених HTTP-серверів використай stdio-конфіг нижче (вкладка також копіює його з шляхом до бінарника,
якщо він знайдений поряд із застосунком або у PATH). HTTP бачить відкритий проєкт; stdio має власну копію.

## Headless-підключення

```bash
cargo install --path crates/mcp --locked          # кладе slicenv-mcp у ~/.cargo/bin
claude mcp add slicenv -- slicenv-mcp                 # лише читання
claude mcp add slicenv-edit -- slicenv-mcp --allow-edit   # з редагуванням
```

Або вручну: `.mcp.json` у корені репозиторію (у git не входить, Claude Code запитає дозвіл при першому запуску):

```json
{ "mcpServers": { "slicenv": { "command": "slicenv-mcp", "args": ["--allow-edit"] } } }
```

Під час розробки замість `slicenv-mcp` можна вказати `target/release/slicenv-mcp` — шлях відносно кореня репозиторію. Для Claude Desktop — той самий блок
`mcpServers` у `claude_desktop_config.json`. Слайсер береться з `PATH`/`/opt` або змінних `BAMBU_STUDIO`, `ORCA_SLICER`.

### Приклад (реальний запуск Claude Code, `--allow-edit`)

```
> Open Phone+Stand+v3.3mf, tell me object size, scale to 50% (drop to bed, center), explain sparse_infill_density.
CALL mcp__slicenv__open_project      {"path": "~/Downloads/Phone+Stand+v3.3mf"}
CALL mcp__slicenv__explain_setting   {"key": "sparse_infill_density"}
CALL mcp__slicenv__transform_object  {"object": 2, "scale": [0.5,0.5,0.5], "drop_to_bed": true, "center_on_plate": true}
Claude: Об'єкт «Iphone Stand v3.stl» мав розмір 95.23 × 106.64 × 79.8 мм … тепер 47.62 × 53.32 × 39.9 мм, стоїть на столі
        (Z = 0) і відцентрований на пластині 1. Зміни поки не збережені у файл.
```

`slice_plate` на тому ж файлі (Bambu Studio 02.08, X1C, `0.20mm Standard`): 4845 с, 49.88 г, 399 шарів; після масштабу 50% і `0.12mm Fine`: 2243 с, 11.51 г, 332 шари.

## SolidCraft + Slicenv: агентний конвеєр

Два локальні stdio-сервери замикають цикл «параметричний CAD → нарізка → оцінка часу й філаменту → правка параметра в CAD» без GUI: [SolidCraft](https://docs.solidcraft.io/guide/mcp.html) (`solidcraft-cli mcp --headless`) будує й експортує `.3mf`/`.stl`, а `slicenv-mcp` відкриває модель і нарізає її.

### Підключення обох серверів

**Claude Code** (замість `solidcraft-cli` можна використати `uvx solidcraft` без окремого встановлення бінарника):

```bash
mkdir -p "$PWD/work"
claude mcp add solidcraft -- solidcraft-cli mcp --headless --allow-path "$PWD/work" --require-allow-path
claude mcp add slicenv -- slicenv-mcp --allow-edit
```

**Загальний JSON** (`.mcp.json` або `claude_desktop_config.json`):

```json
{
  "mcpServers": {
    "solidcraft": {
      "command": "solidcraft-cli",
      "args": ["mcp", "--headless", "--allow-path", "/abs/path/to/work", "--require-allow-path"]
    },
    "slicenv": {
      "command": "slicenv-mcp",
      "args": ["--allow-edit"]
    }
  }
}
```

### Дозволені теки

* **SolidCraft** за замовчуванням дозволяє читати й писати файли лише в теці відкритого дизайну, відновлення й тимчасовій теці. Прапорець `--allow-path DIR` (можна передавати кілька разів; тека мусить уже існувати) відкриває спільну теку обміну для `export` і `save`. `--require-allow-path` обмежує доступ виключно переліченими `--allow-path`.
* **`slicenv-mcp`** відкриває лише `.3mf`/`.stl` (`open_project`), а `slice_plate` пише тільки в кеш Slicenv. Власного обмеження кореневої теки (`--root`) поки немає.
* Типово `solidcraft-cli mcp` показує в `tools/list` дев’ять базових інструментів (`find_commands`, `call_command`, `batch`, `measure`, `inspect_design`, `body_topology`, `screenshot`, `skill_reference`, `pending`). Інструмент `export` відповідає за ім’ям і без переліку (або через `call_command` з `file.export_3mf`); прапорець `--all-tools` додає всі інструменти в `tools/list`.

### Приклад сценарію (наживо: SolidCraft v0.63.0 + OrcaSlicer 2.4.2)

1. **Побудувати параметричну деталь** (`solidcraft` → `batch`):
   * `parameters.add`: `length = 60 mm`, `width = 40 mm`, `height = 20 mm`, `wall = 3 mm`;
   * `solid.box {length: "length", width: "width", height: "height"}`;
   * `solid.shell {faces: [[30, 20, 20]], thickness: "wall"}`.
2. **Експортувати в спільну теку** (`solidcraft` → `export`):
   * `{"path": "/abs/path/to/work/tray_v1.3mf"}` → 18 732 Б (`ThreeMf`).
3. **Відкрити й нарізати** (`slicenv` → `open_project`, за потреби `list_profiles`, далі `slice_plate`):
   * `open_project {"path": "/abs/path/to/work/tray_v1.3mf"}` → `Body1`, `60 × 40 × 20 мм`, `288` трикутників, `profiles: null`;
   * `slice_plate {"plate": 1, "machine": "Bambu Lab A1 0.4 nozzle", "process": "0.20mm Standard @BBL A1", "filament": "Bambu PLA Basic @BBL A1"}` → **`1883 с` (31 хв 23 с), `14.34 г`, `100` шарів**.
4. **Змінити параметри в CAD і переекспортувати** (`solidcraft` → `batch`, `export`):
   * `parameters.change`: `wall = 1.6 mm`, `height = 14 mm`;
   * `export {"path": "/abs/path/to/work/tray_v2.3mf"}` → 20 942 Б.
5. **Повторити нарізку** (`slicenv` → `open_project`, `slice_plate`):
   * `open_project` → `60 × 40 × 14 мм`, `582` трикутники;
   * `slice_plate` з тими самими профілями → **`1246 с` (20 хв 46 с), `9.46 г`, `70` шарів** (−34 % часу й філаменту).

### Обмеження

* **Після зміни в CAD — `replace_model`, а не `open_project`:** повторний `open_project` скидає повороти/зсуви (`transform_object`, `orient_plate`, `lay_on_face`), історію undo та перевизначення `object`/`plate` (правки `process`/`filament`/`machine` у сесії лишаються). У вікні Slicenv є ще «Редагувати в SolidCraft» і стеження за файлами ([SOLIDCRAFT.md](SOLIDCRAFT.md)).
* **Профілі в CAD-експорті відсутні:** для `.3mf`/`.stl` із SolidCraft `profiles: null`, тож у headless-режимі без конфігу Bambu Studio передавайте `machine`, `process` і `filament` у `slice_plate` явно (назви дає `list_profiles`).
* **STEP** `slicenv-mcp` не читає, а `open_project` — ще й OBJ (його додає `add_model`); для рендера пластини GPU-шляхом (`render_plate`)
  потрібне HTTP-підключення до вікна Slicenv — натомість `render_view` рендерить на CPU і в headless.

## Тести

`cargo test -p mcp`: `tests/plates.rs` — пластини, об’єкти, діапазони висот, вибір профілів і наскрізний шлях «3MF із трьох деталей → 3 пластини → налаштування → `replace_model` → збереження»; `tests/tools.rs` — шар інструментів на 3MF із двох кубів (зміни, undo/redo, атомарність,
розкладання, збереження, профілі з фейкового каталогу, G-code, перевірка й скидання `set_overrides`, `list_faces` / `lay_on_face` з undo,
валідація аргументів `compare_engines` до запуску рушіїв);
`tests/render.rs` — CPU-рендер `render_view`/`pick` без GPU: куб у відомій позиції (піксель покриття, зелена
модель проти темного тла), `pick` у центрі повертає верхню грань у мм, порожній кут — порожньо з підказкою
про стіл, два об’єкти — ближчий перекриває (згори та спереду), види top/front/left/right дають очікувані
грані, довільний азимут/елевація, кадр за шляхом не чіпає сесію, ліміти розміру/трикутників/розширень,
сфера 100 000 △ (замір часу);
`tests/slice_mock.rs` — `slice_plate` із фіктивним рушієм: правки `set_overrides` доходять до `process.json`,
`filament.json` і 3MF, який нарізає рушій; `tests/stdio.rs` — справжній процес:
initialize → tools/list → tools/call (у т.ч. відсутність інструментів зміни без `--allow-edit`, чистота stdout, реальний
`~/Downloads/Phone+Stand+v3.3mf`, якщо є; на Linux — `notifications/progress` від фіктивного керованого OrcaSlicer, що пише
лог як `--debug 4`, і `notifications/cancelled`, після якого процесу рушія немає).

`tests/http.rs` перевіряє host-інтерфейс і справжній HTTP на випадковому порту: initialize → tools/list → project_summary, 401 без токена і 403 для зовнішнього Origin; `render_plate` — `image/png` від GUI-хоста й помилка від stdio-хоста.
`crates/viewer/tests/plate_snapshot.rs` (GPU, без адаптера — SKIP) — розмір PNG, модель у центрі кадру згори, непрозоре тло зі столом. Unit-тест HTTP перевіряє регенерацію токена й права 0600.

## Далі (за пріоритетом)

1. **Ресурси MCP:** `bambu://project`, `bambu://profile/{kind}/{name}`, `bambu://setting/{key}` — клієнт може прикріпити їх без виклику інструмента.
2. **Обмеження шляхів** (`--root DIR`) і підтвердження запису поза коренем; журнал викликів.
3. **Принтер:** кеш клієнта `cloud` між викликами (зараз кожен `printer_status` вантажить плагін), потім — керування, але лише за
   окремим прапорцем і з підтвердженням (elicitation) на кожну дію.

## Перевірка GUI на Xvfb

### `set_overrides`, `render_plate`, прогрес (2026-11-16)

Застосунок на Xvfb з тимчасовим HOME (керований OrcaSlicer 2.4.2 через `engines.json`), Phone Stand, HTTP:
`render_plate {plate:1}` → PNG 768×768 (ізометрія: модель на сітці столу), `{view:"top", size:512}` → розкладка згори;
`plate:7` і `size:5000` — зрозумілі помилки. `set_overrides process sparse_infill_density 60` — біля «Процес» з’являється
позначка зміни, `get_overrides` показує правку; `object wall_loops 6` → `undo` її знімає (спільна історія), правка процесу
лишається. `slice_plate` з `progressToken` надсилає прогрес; у свіжому HOME вікно вибрало A1 / BETA ABS / Cool Plate, і
рушій відмовив (−61, ABS на Cool Plate) — так само, як відмовив би кнопці «Нарізати»; з явними профілями X1C — 70.77 г.

### HTTP, авторизація й спільний undo

В ізольованому `XDG_CONFIG_HOME` (лише копія `engines.json`, `SLICENV_CLOUD_OFF=1`), дисплей `:94`:

```text
Preferences → MCP → увімкнути сервер: Слухає 127.0.0.1:17357
curl без Authorization → HTTP 401
initialize → notifications/initialized → tools/call project_summary
object 2 size_mm: [95.23, 106.64, 79.8]
Preferences → дозволити редагування (перезапуск сесій)
tools/call transform_object {"object":2,"scale":[0.5,0.5,0.5]}
object 2 size_mm: [47.62, 53.32, 39.9]; viewport показує меншу модель
Ctrl+Z → project_summary: [95.23, 106.64, 79.8]; viewport відновлено
```

Артефакти перевірки: `/tmp/mcp-prefs.png`, `/tmp/mcp-viewport-before.png`,
`/tmp/mcp-viewport-scaled.png`, `/tmp/mcp-viewport-undo.png`, `/tmp/mcp-curl-transcript.txt`
(токен замінено на `TOKEN`). `cargo test --workspace`: 224 passed, 3 ignored, 0 failed.
