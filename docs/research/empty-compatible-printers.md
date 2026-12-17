# Порожній `compatible_printers`: що зміниться, якщо трактувати його як рушії

Дослідження без змін коду застосунку. Підрахунок — `python3 -I tools/research/compat_count.py`,
лише читання профілів, лише stdlib. Вивід скрипта нижче наведено дослівно.

Джерела профілів:

- OrcaSlicer 2.4.2 — `~/.local/share/slicenv/engines/orca/2.4.2/resources/profiles`;
- Bambu Studio — `/usr/bin/bambustudio` (AppImage) у системі відсутній, а профілі з AppImage без
  розпакування не дістати, тому за умовою взято
  `/home/arx/Projects/ref/BambuStudio/resources/profiles`.

## 1. Правило рушіїв

### OrcaSlicer

`is_compatible_with_printer` — `/home/arx/Projects/ref/OrcaSlicer/src/libslic3r/Preset.cpp:928-960`:

1. Перевірка вендора (рядки 930-933) закоментована — Orca дозволяє cross-vendor сумісність.
2. Для філаментів із вендора `OrcaFilamentLibrary` додатково перевіряється `m_excluded_from`
   (рядки 935-942): якщо активний принтер або його `inherits` у списку виключень — `false`.
   Сам список виводиться з однакових `alias` у `update_library_profile_excluded_from`
   (`Preset.cpp:4417-4451`).
3. `has_compatible_printers` = опція є і його `values` непорожній (рядки 944-946).
4. Якщо список **порожній** і `compatible_printers_condition` **непорожня** — обчислити
   `PlaceholderParser::evaluate_boolean_expression(condition, active_printer.preset.config, extra_config)`
   (рядки 947-949). Помилка розбору/обчислення умови повертає `true` (рядки 950-954).
5. Інакше (рядки 956-959) профіль сумісний, якщо: `preset.is_default`, або ім’я активного
   принтера порожнє, або `!has_compatible_printers` (**порожній список без умови — сумісний
   з усіма**), або ім’я активного принтера є в списку дослівно, або активний принтер
   несистемний і його `inherits` є в списку (`is_compatible_with_parent_printer`,
   рядки 918-926; перевіряється лише прямий батько, не дідусь).
6. Якщо список **непорожній**, `compatible_printers_condition` не перевіряється взагалі:
   рішення дає лише входження імені принтера (або батька для несистемного принтера).

### Bambu Studio

`is_compatible_with_printer` — `/home/arx/Projects/ref/BambuStudio/src/libslic3r/Preset.cpp:798-820`:

1. Вендор: якщо у пресета є вендор і він відрізняється від вендора активного принтера —
   одразу `false` (рядки 800-802). Це відмінність від Orca.
2. `has_compatible_printers` = опція є і `values` непорожній (рядки 803-805).
3. Порожній список + непорожня умова — обчислити умову (рядки 806-808); помилка розбору
   повертає `true` (рядки 809-813).
4. Інакше (рядки 815-819): `is_default`, порожнє ім’я активного принтера,
   `!has_compatible_printers` (порожній список без умови — сумісний з усіма), точне
   входження імені, або несистемний принтер із батьком у списку
   (`is_compatible_with_parent_printer`, рядки 788-796).
5. Виключень `m_excluded_from`, як у Orca, тут немає.

### `inherits` у рушіях

Обидва рушії збирають конфіг дитини **поверх повного ефективного конфіга батька**, а потім
накладають ключі дитини:

- Orca, системні вендорські профілі: пошук батька в тому самому бандлі, далі в базовому
  бандлі `OrcaFilamentLibrary` (`PresetBundle.cpp:7790-7798`); `out.config = *default_config`,
  шаблони `include`, потім `out.config.apply(entry.config_src)` (`PresetBundle.cpp:7821-7832`).
  Для користувацьких пресетів те саме в `Preset.cpp:1895-1919`.
- Bambu Studio: `config = *default_config`, шаблони `include`, потім
  `config.apply(config_src)` (`PresetBundle.cpp:4855-4911`); для користувацьких —
  `Preset.cpp:1453-1470`.

Наслідок: `compatible_printers` **успадковується** від батька, якщо ключа немає в дитині;
якщо дитина явно задала порожній масив `[]`, це перекриває список батька на порожній.
`compatible_printers_condition` успадковується так само за наявністю ключа.
`normalize_inherits` лише переписує ім’я батька на канонічне (`OrcaSlicer/src/libslic3r/Preset.hpp:366-373`).

### `instantiation` у рушіях

- Orca: `preset.is_visible = instantiation != "false"` (`Preset.cpp:1892-1893`). Профіль із
  `"instantiation": "false"` і вендором не `Template` не стає вибираним пресетом:
  зберігається лише як база/шаблон (`PresetBundle.cpp:7849-7854`). Якщо `instantiation`
  відсутнє, файл із порожнім іменем або `gcode` у назві трактується як шаблон з `false`
  (`PresetBundle.cpp:8437-8442`); відсутнє або не `"false"`/`"true"` — помилка валідації
  (`PresetBundle.cpp:8443-8447`).
- Bambu Studio: `preset.is_visible = instantiation != "false"` (`Preset.cpp:1450-1451`).
  Профілі з `"instantiation": "false"` кладуться в `config_maps` як батьки/шаблони й не
  додаються в колекцію (`PresetBundle.cpp:4911-4923`); порожнє `instantiation` для
  gcode/без імені — чистий include-шаблон (`PresetBundle.cpp:4924-4928`).

## 2. Наше правило

- `scan()` (`crates/slicer/src/presets.rs:1490-1534`) читає **лише власний** JSON профілю:
  `compatible_printers` береться з власного масиву профілю (`1499-1507`), `inherits` —
  з власного поля (`1508-1512`), `include` — з власного поля (`1513-1520`).
  `instantiable` = `instantiation` не `"false"` і не `false` (`1497-1498`).
- `resolve_compatibility()` (`596-624`) для кожного профілю з порожнім списком і наявним
  `inherits` іде ланцюжком батьків (до 32) і копіює **найближчий непорожній** список
  предка (`614-620`). Порожній список у проміжного батька просто пропускається далі.
  У `PresetInfo` немає поля `compatible_printers_condition` (структура `57-70`), і воно
  ніде не читається в `compatible()`.
- `compatible()` (`903-928`) будує ланцюжок `machine` + усіх її `inherits` (`905-914`) і
  лишає instantiable-профілі потрібного виду, чий `compatible_printers` містить будь-яке
  ім’я з ланцюжка (`918-923`). Порожній список не збігається ні з чим → «несумісний».
- `flatten()` (`1338-1382`) зливає батька → шаблони `include` → власні ключі й видаляє
  `inherits`/`include`. Для `compatible_printers` він дає змогу відрізнити явний `[]`
  (ключ дитини перекриває батька) від відсутнього ключа, але `compatible()` користується
  не `flatten()`, а `PresetInfo.compatible_printers` після `resolve_compatibility()`.
  Через це наше правило не бачить різниці між відсутнім ключем і явним `[]` та не
  зупиняється на порожньому списку предка. Скрипт показує, у скількох instantiable-профілях
  наш список відрізняється від effective-списку рушія.

## 3. Підрахунки

Категорії (a)/(b)/(c) пораховано після успадкування **за семантикою рушія** (ключ дитини
перекриває батька, відсутній ключ успадковується): (a) непорожній список, (b) порожній
список і непорожня умова, (c) порожній список без умови. Для принтерів «наше» — поточний
`PresetStore::compatible`; «рушій min/max» — дві межі для умов: min = умова завжди `false`,
max = умова завжди `true`; умови не обчислювалися.

### Категорії instantiable-профілів

| Рушій | Вид | Instantiable | (a) непорожній | (b) порожній + умова | (c) порожній без умови |
|---|---|---:|---:|---:|---:|
| Orca 2.4.2 | filament | 5952 | 5669 | 0 | 283 |
| Orca 2.4.2 | process | 2881 | 2710 | 171 | 0 |
| Bambu Studio (ref) | filament | 2237 | 2237 | 0 | 0 |
| Bambu Studio (ref) | process | 596 | 596 | 0 | 0 |

### Три принтери

> **Уточнення рецензента (Opus).** Перша версія скрипта не враховувала
> `update_library_profile_excluded_from` Orca (`Preset.cpp:4417-4451`): generic-філамент
> `OrcaFilamentLibrary` з порожнім списком ховається для принтера, у вендора якого є профіль із
> тим самим alias (поле `alias` або ім’я до «@», `PresetBundle.cpp:7926-7933`) і непорожнім
> `compatible_printers`. Тепер скрипт це моделює: для A1 у Orca — 367, а не 481 (114
> бібліотечних дублікатів на кшталт `Generic PLA` ховаються за `Generic PLA @BBL A1`). Для
> MyKlipper і Ender-3 V3 SE числа не змінились. Нижче в тексті «+283» — оцінка без цього
> правила; для A1 справжній приріст +169.

| Рушій | Принтер | Вид | Зараз (наше) | Рушій min | Рушій max |
|---|---|---|---:|---:|---:|
| Orca 2.4.2 | Bambu Lab A1 0.4 nozzle | filament | 198 | 367 | 367 |
| Orca 2.4.2 | Bambu Lab A1 0.4 nozzle | process | 10 | 10 | 181 |
| Orca 2.4.2 | MyKlipper 0.4 nozzle | filament | 0 | 283 | 283 |
| Orca 2.4.2 | MyKlipper 0.4 nozzle | process | 8 | 8 | 179 |
| Orca 2.4.2 | Creality Ender-3 V3 SE 0.4 nozzle | filament | 8 | 291 | 291 |
| Orca 2.4.2 | Creality Ender-3 V3 SE 0.4 nozzle | process | 4 | 4 | 175 |
| Bambu Studio (ref) | Bambu Lab A1 0.4 nozzle | filament | 86 | 86 | 86 |
| Bambu Studio (ref) | Bambu Lab A1 0.4 nozzle | process | 10 | 10 | 10 |
| Bambu Studio (ref) | MyKlipper 0.4 nozzle | — | відсутній у профілях | — | — |
| Bambu Studio (ref) | Creality Ender-3 V3 SE 0.4 nozzle | — | відсутній у профілях | — | — |

### Топ-10 умов (Orca 2.4.2, process, категорія b)

| № | Частота | Умова |
|---:|---:|---|
| 1 | 8 | `printer_notes=~/.*PRINTER_VENDOR_PRUSA3D.*/ and printer_notes=~/.*PRINTER_MODEL_MK3.*/ and nozzle_diameter[0]==0.4` |
| 2 | 6 | `printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.25` |
| 3 | 6 | `printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.6 and printer_notes=~/.*HF_NOZZLE.*/` |
| 4 | 6 | `printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.8 and printer_notes=~/.*HF_NOZZLE.*/` |
| 5 | 6 | `printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.25` |
| 6 | 6 | `printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.6 and printer_notes=~/.*HF_NOZZLE.*/` |
| 7 | 6 | `printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.25` |
| 8 | 6 | `printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.6 and printer_notes=~/.*HF_NOZZLE.*/` |
| 9 | 5 | `printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.3` |
| 10 | 5 | `printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.4 and printer_notes=~/.*HF_NOZZLE.*/` |

Для Orca filament і для обох видів Bambu Studio категорія (b) порожня, тому умов немає.

### Дослівний вивід скрипта

```text
# Порожній compatible_printers: підрахунок на профілях рушіїв
Orca 2.4.2: /home/arx/.local/share/slicenv/engines/orca/2.4.2/resources/profiles (є: True)
Bambu: /home/arx/Projects/ref/BambuStudio/resources/profiles (є: True)
Bambu AppImage /usr/bin/bambustudio: є: False; профілі взято з ref (AppImage без розпакування не читається)

== Orca 2.4.2 ==
Каталог: /home/arx/.local/share/slicenv/engines/orca/2.4.2/resources/profiles
[filament] instantiable=5952
  (a) непорожній compatible_printers=5669
  (b) порожній + умова=0
  (c) порожній без умови=283
  розбіжностей нашого списку й effective рушія=1
  топ-10 умов: (немає)
  унікальних виразів умов: 0
  поля в унікальних виразах:
    (немає)
  оператори в унікальних виразах:
    (немає)
[process] instantiable=2881
  (a) непорожній compatible_printers=2710
  (b) порожній + умова=171
  (c) порожній без умови=0
  розбіжностей нашого списку й effective рушія=0
  топ-10 умов:
    1. 8× printer_notes=~/.*PRINTER_VENDOR_PRUSA3D.*/ and printer_notes=~/.*PRINTER_MODEL_MK3.*/ and nozzle_diameter[0]==0.4
    2. 6× printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.25
    3. 6× printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.6 and printer_notes=~/.*HF_NOZZLE.*/
    4. 6× printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.8 and printer_notes=~/.*HF_NOZZLE.*/
    5. 6× printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.25
    6. 6× printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.6 and printer_notes=~/.*HF_NOZZLE.*/
    7. 6× printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.25
    8. 6× printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.6 and printer_notes=~/.*HF_NOZZLE.*/
    9. 5× printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.3
    10. 5× printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.4 and printer_notes=~/.*HF_NOZZLE.*/
  унікальних виразів умов: 41
  поля в унікальних виразах:
    nozzle_diameter: 41 вираз(ів)
    printer_notes: 41 вираз(ів)
    single_extruder_multi_material: 1 вираз(ів)
  оператори в унікальних виразах:
    ==: 41 вираз(ів)
    =~: 41 вираз(ів)
    and: 41 вираз(ів)
    !~: 12 вираз(ів)
  принтери:
    Bambu Lab A1 0.4 nozzle (вендор BBL)
      ланцюжок inherits: Bambu Lab A1 0.4 nozzle -> fdm_bbl_3dp_001_common -> fdm_machine_common
      filament: наше=198, рушій min=367 max=367
      process: наше=10, рушій min=10 max=181
    MyKlipper 0.4 nozzle (вендор Custom)
      ланцюжок inherits: MyKlipper 0.4 nozzle -> fdm_klipper_common -> fdm_machine_common
      filament: наше=0, рушій min=283 max=283
      process: наше=8, рушій min=8 max=179
    Creality Ender-3 V3 SE 0.4 nozzle (вендор Creality)
      ланцюжок inherits: Creality Ender-3 V3 SE 0.4 nozzle -> fdm_creality_common -> fdm_machine_common
      filament: наше=8, рушій min=291 max=291
      process: наше=4, рушій min=4 max=175

== Bambu Studio (ref) ==
Каталог: /home/arx/Projects/ref/BambuStudio/resources/profiles
[filament] instantiable=2237
  (a) непорожній compatible_printers=2237
  (b) порожній + умова=0
  (c) порожній без умови=0
  розбіжностей нашого списку й effective рушія=0
  топ-10 умов: (немає)
  унікальних виразів умов: 0
  поля в унікальних виразах:
    (немає)
  оператори в унікальних виразах:
    (немає)
[process] instantiable=596
  (a) непорожній compatible_printers=596
  (b) порожній + умова=0
  (c) порожній без умови=0
  розбіжностей нашого списку й effective рушія=0
  топ-10 умов: (немає)
  унікальних виразів умов: 0
  поля в унікальних виразах:
    (немає)
  оператори в унікальних виразах:
    (немає)
  принтери:
    Bambu Lab A1 0.4 nozzle (вендор BBL)
      ланцюжок inherits: Bambu Lab A1 0.4 nozzle -> fdm_bbl_3dp_001_common -> fdm_machine_common
      filament: наше=86, рушій min=86 max=86
      process: наше=10, рушій min=10 max=10
    MyKlipper 0.4 nozzle: відсутній у профілях
    Creality Ender-3 V3 SE 0.4 nozzle: відсутній у профілях
```

## 4. Мови умов

Скрипт знайшов в Orca 2.4.2 у категорії (b) 41 унікальний вираз умови (усі — process;
у filament — 0, у Bambu Studio ref — 0 в обох видах). Поля в унікальних виразах:

- `nozzle_diameter` — 41 вираз;
- `printer_notes` — 41 вираз;
- `single_extruder_multi_material` — 1 вираз (як голий булевий прапорець у виразі
  `printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.4 and single_extruder_multi_material`).

Оператори в унікальних виразах: `==` — 41, `=~` — 41, `and` — 41, `!~` — 12.
`or`, `not` і дужок у поточному наборі немає (їх немає серед знайдених операторів).
Приклади з топ-10: regex-порівняння `printer_notes=~/.../` і `printer_notes!~/.../`,
числова рівність `nozzle_diameter[0]==0.4` тощо, кон’юнкція `and`.

Висновок: для **поточного** корпусу 41 виразу достатньо простого інтерпретатора кількох
шаблонів — regex-матч `=~`/`!~` для `printer_notes`, числова рівність для
`nozzle_diameter[0]`, булеве значення `single_extruder_multi_material` і `and`. Але
`PlaceholderParser` рушіїв загальніший: майбутні профілі можуть принести `or`, `not`,
дужки, інші поля й вирази. Тому потрібна політика для невідомого виразу: рушій при помилці
розбору повертає `true` (тобто «сумісний з усіма»), що для UI небезпечно роздуванням списків.

## 5. Ризики

1. **Роздуті «Мої філаменти» для принтерів Bambu (і взагалі всіх).** В Orca 2.4.2 є 283
   instantiable-філаменти з порожнім списком без умови (це generic-профілі
   `OrcaFilamentLibrary`, назви на кшталт `Generic PLA @System`). За правилом рушія вони
   сумісні з усіма принтерами: для `Bambu Lab A1 0.4 nozzle` список філаментів зростає
   198 → 367 (min = max = 367), для `MyKlipper 0.4 nozzle` — 0 → 283, для
   `Creality Ender-3 V3 SE 0.4 nozzle` — 8 → 291. Це прямий приріст на 283 записи для
   будь-якого принтера, якщо не фільтрувати `@System`/generic-бібліотеку або не згортати їх.
2. **Умови process можуть додати ще більше, якщо невідому умову трактувати як `true`.**
   В Orca 2.4.2 171 instantiable-process мають порожній список і умову. Верхня межа:
   A1 10 → 181, MyKlipper 8 → 179, Ender-3 V3 SE 4 → 175. Нижня межа (умова завжди `false`)
   збігається з поточними числами. Без інтерпретатора умов верхня межа стає реальним списком.
3. **Bambu Studio ref у поточному зрізі не має (b)/(c):** усі 2237 filament і 596 process
   мають непорожній ефективний список, тому для A1 зміни 0 (86 filament, 10 process).
   Але в Bambu Studio є вендорний фільтр (`Preset.cpp:800-802`), якого немає в Orca; наше
   `compatible()` вендор не перевіряє. Якщо просто ввімкнути «порожній = всі» без вендорної
   політики, у майбутніх профілях Bambu (або при використанні Orca-профілів із Bambu-принтером)
   cross-vendor generic-профілі можуть протікати в список Bambu-принтера.
4. **Явний `[]` і `include`:** рушій перекриває список батька явним порожнім масивом дитини;
   наш `resolve_compatibility()` не відрізняє `[]` від відсутності ключа й іде до найближчого
   непорожнього предка. Скрипт фіксує 1 таку розбіжність в Orca filament (0 в інших
   категоріях). Якщо переходити на семантику рушія, варто зберігати прапорець наявності
   ключа в `PresetInfo`, а не лише `Vec<String>`.
5. **Помилка розбору умови → `true` у рушіях.** Для GUI це може несподівано показати
   несумісні профілі; краще мати явну політику (наприклад, невідому умову вважати `false`
   або показувати окремо), навіть якщо рушій поводиться інакше.

## 6. Рекомендації

1. **Мінімальний безпечний крок (рекомендовано першим):** не змінювати трактування
   порожнього списку без умови (лишити «несумісний»), але навчитися обчислювати
   `compatible_printers_condition` для профілів із порожнім списком. Для 41 поточного виразу
   достатньо простого інтерпретатора шаблонів; невідомий/помилковий вираз — `false` (або
   лог із `false`), щоб не роздувати списки. Це прибирає 171 process-профіль із «сірої зони»
   без +283 філаментів; ризик роздуття мінімальний, але семантика рушія для generic-філаментів
   лишається неповною.
2. **Повна семантика рушія одразу:** порожній список + умова — обчислювати; порожній без
   умови — сумісний з усіма. Обов’язково додати: інтерпретатор умов, вендорну політику
   (для Bambu Studio — фільтр вендора, для Orca — cross-vendor), збереження наявності ключа
   `compatible_printers`, а в UI — фільтр/згортання generic `OrcaFilamentLibrary` (`@System`),
   інакше «Мої філаменти» отримають +169 записів для A1 (198 → 367) та аналогічно для інших
   принтерів. Найточніше до рушіїв, але найбільше роботи й UX-ризиків.
3. **Гібрид: повна семантика для профілів з умовою + керований показ generic-філаментів.**
   Порожній список із умовою — за результатом інтерпретатора (як у рушіїв); порожній без
   умови — сумісний з усіма, але лише через явний перемикач/фільтр «показати generic @System»
   або з групуванням у списку філаментів. Так «Мої філаменти» не роздуваються за замовчуванням,
   а користувач за потреби бачить ті самі 283 generic-профілі, що й рушій.
