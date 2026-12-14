# Режим «Повністю офлайн»

Аналог Stealth Mode в OrcaSlicer: один перемикач, після якого Slicenv **не звертається в
інтернет**. Принтери в локальній мережі — Bambu Lab по LAN і Klipper через Moonraker —
працюють далі: це не інтернет.

Де вмикається:
- майстер першого запуску, крок «Мережа» (одразу після «Вітання» — до кроку рушія, бо від
  режиму залежить, чи можна щось завантажувати);
- Налаштування редактора → «Плагіни й хмара» → «Повністю офлайн»;
- `SLICENV_OFFLINE=1` — без налаштувань (тести, дочірні процеси; `0` або порожньо — вимкнено).

Зберігається в `preferences.json` (`"offline": true`) і ставиться до старту потоку хмари
(`main.rs`), тож закритий плагін Bambu навіть не завантажується.

## Як влаштовано

`paths::offline` — один прапорець для всіх крейтів (`paths` є залежністю кожного).
Кожне місце, що ходить в інтернет, спершу кличе `paths::offline::ensure_online()` **до**
запуску `curl` чи плагіна й отримує помилку `paths::offline::Offline`
(«Вимкнено в режимі офлайн»). Інтерфейс не доводить до помилки: мережеві дії неактивні з
підказкою `ui::OFFLINE_TIP`, а на місці недоступного блоку — плашка `Workspace::offline_note`
з однією кнопкою «Вимкнути режим офлайн» (без глухих кутів).

| Мережеве місце | Що робить | Як вимкнено |
|---|---|---|
| `cloud::http::Curl` (`request`, `download`) | вхід Bambu, метадані й завантаження плагіна, `releases` GitHub (рушії, профілі, OBN) | `ensure_online()` перед `curl` |
| `cloud::cover::download_cover` | обкладинки завдань з хмари | `ensure_online()` |
| закритий плагін Bambu (потік хмари `device::worker`) | сесія Bambu Cloud, MQTT хмари | `setup_phase()` → `Phase::Offline` до завантаження плагіна; `setup_stamp()` = `offline`, тож вимкнення режиму саме відновлює сесію |
| `engine_manager::run` | список випусків, встановлення рушіїв з GitHub | `ensure_online()` для всього, крім `Remove`; «Пакети» неактивні, встановлені версії видно |
| `profile_fetch::{fetch, download, reachable}` | профілі з git-тегу GitHub | `ensure_online()`; панель «Друк» показує плашку замість «Спробувати знову» |
| `support_fins::install` | архів Support Fins з GitHub | `ensure_online()`; «Встановити / Оновити» неактивна |
| `open_plugin` (OBN) | реліз persano з GitHub | кнопки «Перевірити реліз» немає, плашка; уже встановлений в Orca / Studio плагін можна вибрати |
| майстер, крок хмари | перевірка плагіна, сесій, `fetch_remote` | `CloudStage::Offline`, плашка; LAN і Klipper — у тих самих вкладках |

Лишаються дозволеними (не інтернет або не Slicenv):
- LAN Bambu (`crates/lan`: MQTT/FTPS/камера, SSDP) і Klipper (`crates/moonraker`: HTTP, mDNS) —
  адреси в локальній мережі;
- MCP-сервер застосунку — слухає лише `127.0.0.1`;
- посилання (changelog, сторінки завантаження, HMS-wiki) відкриває **браузер** користувача
  через `open_url` — Slicenv сам запиту не робить;
- Bambu Connect і SolidCraft — окремі програми, які Slicenv лише запускає.

Що вже запущене, коли режим вмикають посеред роботи: потік хмари перепідключається
(`CloudCmd::Reconnect`) і зупиняється на `Phase::Offline`; завантаження, яке вже йде
(рушій, плагін), доходить до кінця або скасовується кнопкою — нові не стартують.

## Тести

- `paths::offline::tests` — перекриття для потоку (`force_for_thread`) і передача в дочірній процес.
- `cloud::http::tests::offline_mode_blocks_requests_before_curl` — `Curl` і обкладинки
  повертають `Offline`, не запускаючи `curl`.
- `app::profile_fetch::tests::offline_mode_fetches_nothing` — профілі, проба сервера,
  Support Fins, список випусків рушіїв.
- `app::device::flow_tests::idle_worker_answers_print_and_control_instead_of_dropping_them` —
  потік хмари зупиняється до плагіна й прокидається, щойно режим вимкнуть.

Глобальний прапорець у тестах не чіпати: `paths::offline::force_for_thread(true)` діє лише на
свій потік і повертає попередній стан, коли guard виходить з області.
