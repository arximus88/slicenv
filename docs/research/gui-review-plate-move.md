# Огляд на екрані: пункти меню столу «Пересунути пластину ліворуч/праворуч»

Знімки зроблено 2026-12-17 через `tools/gui-shot.sh` (Xvfb, тимчасовий HOME/XDG,
`SLICENV_FAKE_PRINTER=1 SLICENV_CLOUD_OFF=1 SLICENV_LAN_OFF=1 SLICENV_OFFLINE=1`,
українська локаль, програмний показ кадру). Код застосунку й `tools/gui-shot.sh` не
змінювалися.

## Модель

Джерело (лише читання): `/home/arx/Documents/3d-models/arrow+Fidget+Clicker+Makerworld+.3mf`.
Копія для запуску: `/tmp/slicenv-plate-move.3mf`.

```bash
cp '/home/arx/Documents/3d-models/arrow+Fidget+Clicker+Makerworld+.3mf' /tmp/slicenv-plate-move.3mf
sha256sum /tmp/slicenv-plate-move.3mf
# 2c50eda0f8029f6347a07b87e3a2dfd36196bc122f800e6bd0879a375e950e55
```

У `Metadata/model_settings.config` три пластини з різними моделями:

1. `With key ring` — `arrow clicker final print with keyring.stl` (об’єкт 10);
2. `empty keycap` — чотири `empty keycap final print.stl` (об’єкти 2, 3, 4, 5);
3. `with slot` — `arrow clicker final print solid.stl` (об’єкт 8).

## Збірка

Перед збіркою `df -h /home` показав 37 ГБ вільно (поріг — 15 ГБ).

```bash
env -u LD_LIBRARY_PATH cargo build --release -p app
```

Результат: `Finished release profile [optimized] target(s) in 2m 27s`.

## Команди знімків

Кожен виклик `tools/gui-shot.sh` запускає застосунок заново, тому в кожній команді
перший крок `key:Escape` пропускає майстер першого запуску.

Правий клік у `gui-shot.sh` немає (крок `click:x,y` завжди шле кнопку 1), тож він
виконаний ланцюжком xdotool у кроці `key:` — `mousemove X Y click 3`. Кроки з
пробілами взяті в лапки, бо скрипт читає кожен аргумент як окремий крок.

Координати меню походять із `crates/app/src/menu.rs`: ширина кореня 248 px, рядок 24 px,
роздільник 9 px, відступ 4 px; меню відкривається в точці правого кліку. У меню столу
`crates/app/src/scene_menu.rs:1192-1197` пункти «Пересунути пластину ліворуч» і
«Пересунути пластину праворуч» — рядки 6 і 7 (центри `top + 160` і `top + 184`,
`x = left + 124`).

### 01 — до пересування

```bash
bash tools/gui-shot.sh dist/gui-review/plate-move/01-before.png /tmp/slicenv-plate-move.3mf -- key:Escape sleep:3
```

### 02 — відкрите контекстне меню столу

Правий клік по порожньому місцю пластини 1 у точці (520, 490); меню відкривається
там само.

```bash
bash tools/gui-shot.sh dist/gui-review/plate-move/02-menu.png /tmp/slicenv-plate-move.3mf -- key:Escape sleep:3 'key:mousemove 520 490 click 3' sleep:2
```

### 03 — після «Пересунути пластину праворуч»

Той самий правий клік (520, 490), потім лівий клік у рядок 7 «Пересунути пластину
праворуч» у точці (650, 676).

```bash
bash tools/gui-shot.sh dist/gui-review/plate-move/03-after-right.png /tmp/slicenv-plate-move.3mf -- key:Escape sleep:3 'key:mousemove 520 490 click 3' sleep:1 click:650,676 sleep:2
```

### 04 — після «Пересунути пластину ліворуч»

Після пересування праворуч активна пластина показується у слоті 2 (верх-праворуч),
тому другий правий клік — по порожньому місцю цієї пластини в (940, 460), а лівий — у
рядок 6 «Пересунути пластину ліворуч» у точці (1064, 620).

```bash
bash tools/gui-shot.sh dist/gui-review/plate-move/04-after-left.png /tmp/slicenv-plate-move.3mf -- key:Escape sleep:3 'key:mousemove 520 490 click 3' sleep:1 click:650,676 sleep:2 'key:mousemove 940 460 click 3' sleep:1 click:1064,620 sleep:2
```

### 05 — меню першої пластини, і 06 — після Ctrl+Z

Один прогін: праворуч (520, 490 → 650, 676), ліворуч (940, 460 → 1064, 620), правий
клік по першій пластині в (520, 490) і проміжний знімок `shot:`; далі `Escape` закриває
меню, `Ctrl+Z` скасовує останню операцію («Пересування пластини ліворуч»), і фінальний
знімок пише `06-undo.png`.

```bash
bash tools/gui-shot.sh dist/gui-review/plate-move/06-undo.png /tmp/slicenv-plate-move.3mf -- key:Escape sleep:3 'key:mousemove 520 490 click 3' sleep:1 click:650,676 sleep:2 'key:mousemove 940 460 click 3' sleep:1 click:1064,620 sleep:2 'key:mousemove 520 490 click 3' sleep:1 'shot:$PWD/dist/gui-review/plate-move/05-menu-first-plate.png' key:Escape sleep:1 key:ctrl+z sleep:2
```

## Файли знімків

Усі PNG — 1600×1000, тека `dist/gui-review/plate-move/` (ігнорується git).

| Файл | Розмір, байт | SHA-256 |
|---|---:|---|
| `01-before.png` | 148163 | `6c04280c73fe496fdaed2e381cd2afc1d5646b0166bc73a7a1409b5a11cd8114` |
| `02-menu.png` | 170017 | `1eaa527608c8c65e74b485ec682bf7d2d70deca2ce8b55f3d5b7ec8b0d03623d` |
| `03-after-right.png` | 148540 | `d9280ac28355784769f357447e1ea6049433b5353056bedadc83a85bc3474a04` |
| `04-after-left.png` | 148312 | `7c016c0de01f8a539824b6c33a715114b35ddd654e48bcbc6ee9fa198447fda5` |
| `05-menu-first-plate.png` | 170135 | `fe670e0d5801a19aefa2df854e102d48046aef0303f9efcebb6cd644eae6fa80` |
| `06-undo.png` | 148416 | `e8bcc30d104710a1f4eb6f0a2245a90d28077102fe8927f87336f6893b0083fc` |

Попарна перевірка зміни пікселів (PIL, різниця RGB) — об’єктивне підтвердження, що
знімки різняться саме там, де очікувано за кроками: `01` проти `04` — 173 px (0,01 %),
`02` проти `05` — 136 px (0,01 %), `03` проти `06` — 149 px (0,01 %), `01` проти `02` —
118 188 px (7,39 %), `01` проти `03` — 72 938 px (4,56 %).

## Що вдалося / не вдалося

- Збірка release пройшла за 2 хв 27 с; модель із трьома різними пластинами знайдено
  в `~/Documents/3d-models` і скопійована в `/tmp` без зміни джерела.
- Усі шість знімків створено лише через `tools/gui-shot.sh`; тимчасові HOME/XDG, фіктивний
  принтер і вимкнена мережа — як задає скрипт; процеси завершує сам скрипт за PID.
- Правий клік вдалося зробити без змін скрипта: крок `key:` з ланцюжком xdotool
  `mousemove … click 3`.
- Перший прогін `02-menu.png` був невдалим через мою помилку цитування кроку з пробілами
  (скрипт розбив його на окремі кроки); файл перезаписано коректним прогоном, хеш у таблиці
  належить йому.
- Інших збоїв не було.

## Огляд знімків

Переглянув усі шість PNG сам (Opus 5.5); тут — лише те, що на них видно.

| Перевірка | Результат | Знімок |
|---|---|---|
| Пункти є в меню столу, українською | так, рядки 6–7 після «Автоповорот», з іконками-стрілками | `02-menu.png` |
| «Ліворуч» вимкнений на першій пластині | так, сірий; «праворуч» активний | `02-menu.png`, `05-menu-first-plate.png` |
| Після «праворуч» пластина 1 стала 2-ю разом з моделлю й назвою | так: на столі слот 01 — `empty keycap` (4 ковпачки), слот 02 — `With key ring`; у списку «1 · empty keycap», «2 · With key ring» | `03-after-right.png` |
| Активна пластина йде за пересунутою | так, підсвічена «2 · With key ring» у списку й рамка на столі | `03-after-right.png` |
| Третя пластина не зачеплена | так, `with slot` на 03 | `03`, `04` |
| «Ліворуч» повертає порядок | так, як на `01-before.png` | `04-after-left.png` |
| Крапка незбереженого на вкладці | з’являється після першого пересування | `03`–`06` |
| Ctrl+Z скасовує пересування | так: після «праворуч, ліворуч, Ctrl+Z» стан як після «праворуч», кнопка «Повторити» стала активною | `06-undo.png` |
| Підписи меню не обрізані | **ні**: «Пересунути пластину право…» обрізано трикрапкою | `02-menu.png` |

Не перевірено: меню на останній пластині («праворуч» має бути вимкнений — це покриває тест
`scene_menu.rs`, на екрані не знімав).

### Вада і виправлення

Корінне меню мало фіксовану ширину 248 px (`crates/app/src/menu.rs`, `ROOT_WIDTH`), і
«Пересунути пластину праворуч» з іконкою не вміщалося. Ширину піднято до 272 px (із запасом
під ширші шрифти Windows); повторний знімок тією самою командою 02 — підпис повний, інші
рядки й гарячі клавіші на місці.

«Заблокувати» без іконки — не вада: це пункт-перемикач, позначка з’являється, коли пластину
заблоковано (тест `scene_menu.rs`).
