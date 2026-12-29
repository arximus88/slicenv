# Дослідження OrcaSlicer 2.4–2.5: Orca Cloud, плагіни, Fleet Wrap і вигляд

Перевірено 2026-12-29 за публічним кодом [OrcaSlicer](https://github.com/OrcaSlicer/OrcaSlicer) (актуальний реліз **v2.5.5** від 2026-12-27), документацією `orcaslicer.com` / `cloud.orcaslicer.com` і репозиторіями плагінів. Доповнює [docs/IDEAS.md](../IDEAS.md) (SolidCraft Workshop / `robots.txt` та плагін Bambu не повторюємо).

## 1. Orca Cloud (API, умови, локальні профілі)
- **API і клієнт:** документованого публічного API для сторонніх програм **не знайдено**. Клієнт відкритий в `OrcaSlicer/OrcaSlicer` (v2.4.0+): [`src/slic3r/Utils/OrcaCloudServiceAgent.hpp`](https://github.com/OrcaSlicer/OrcaSlicer/blob/main/src/slic3r/Utils/OrcaCloudServiceAgent.hpp) та `.cpp`. Сервери: `https://api.orcaslicer.com`, `https://auth.orcaslicer.com`, `https://cloud.orcaslicer.com`; синхронізація: `/api/v1/sync/pull`, `/api/v1/sync/push`, `/api/v1/sync/profiles`.
- **Автентифікація:** OAuth 2.0 PKCE (`S256`) через **Supabase Auth** (`/auth/v1/token`, `/auth/v1/logout`, локальний loopback `127.0.0.1:41172/callback`); у коді фігурує `apikey` Supabase (`auth_headers`), окремого публічного `client_id` для сторонніх клієнтів не знайдено.
- **Умови й приватність:** оператор — **OrcaSlicer Pte. Ltd.** (Сінгапур, UEN `202546300C`). Політика [`orcaslicer.com/privacy-policy`](https://www.orcaslicer.com/privacy-policy) (v1.0, 2026-06-12) стосується лише десктопної програми (AGPL-3.0). Для хмари діють окремі «Orca Cloud Terms of Service & Privacy Policy», але `cloud.orcaslicer.com/terms` і `/privacy` віддаються як клієнтський JS SPA без SSR — **перевірити, чи дозволено вхід стороннім клієнтам, не вдалося**.
- **Локальні профілі:** за [`src/libslic3r/PresetBundle.cpp`](https://github.com/OrcaSlicer/OrcaSlicer/blob/main/src/libslic3r/PresetBundle.cpp) профілі зберігаються в `<data_dir>/user/<user_id>/` (без входу — `user/default/`, ключ `preset_folder`), а також у `local/<bundle_id>` і `subscribed/`. **Висновок:** сторонній слайсер може напряму читати вже синхронізовані профілі з диска без власного входу в хмару.

## 2. Bundles (`.orca_bundle`)
- **Формат і структура:** за [`ExportPresetBundleDialog.cpp`](https://github.com/OrcaSlicer/OrcaSlicer/blob/main/src/slic3r/GUI/ExportPresetBundleDialog.cpp) `.orca_bundle` — звичайний ZIP-архів із маніфестом `bundle_structure.json` (`version`, `bundle_id`, `bundle_type`, `printer_preset_name`, масиви `printer_config`, `filament_config`, `process_config`) та JSON-файлами у `printer/`, `filament/`, `process/`. Підтримуються також `.orca_printer`, `.orca_filament`, `.zip`.
- **Доступ і ліцензія:** у `cloud.orcaslicer.com` перегляд і завантаження бандлів вимагають входу (автори й виробники часто дзеркалять `.orca_bundle` на GitHub). Вміст — користувацькі конфіги (авторство зберігається за авторами), технічного DRM на локальний імпорт немає; умови перерозповсюдження з `cloud.orcaslicer.com/terms` не перевірені через SPA.

## 3. Плагіни Python (`.py` / `.whl`)
- **Формати і типи (Orca 2.5.0+):** одиночний `.py` (метадані PEP 723 `# /// script`) або `.whl` у `<data_dir>/orca_plugins/` та `_subscribed/<user_id>/`. Типи за [`capability-types.md`](https://github.com/OrcaSlicer/OrcaSlicer/blob/main/.claude/skills/orca-plugins/references/capability-types.md): `Script`, `Pages` (HTML + `window.orca.postMessage`), `SlicingPipeline` (хуки `posSlice`, `posIroning`, `posSupportMaterial`, `posSimplifyPath`, `psGCodePostProcess` тощо), `ResourceTexture`, `ResourcePrinterAsset`, `PrinterConnection`.
- **CLI / headless:** **не працюють у CLI.** `PluginManager` і `PythonInterpreter` ініціалізуються лише в [`src/slic3r/GUI/GUI_App.cpp`](https://github.com/OrcaSlicer/OrcaSlicer/blob/main/src/slic3r/GUI/GUI_App.cpp) (`libslic3r_gui`); у [`src/OrcaSlicer.cpp`](https://github.com/OrcaSlicer/OrcaSlicer/blob/main/src/OrcaSlicer.cpp) для CLI їх немає.
- **Безпека і ліцензія:** за [`plugin-permissions.md`](https://github.com/OrcaSlicer/OrcaSlicer/blob/main/docs/HLSD/plugin-permissions.md) це CPython audit hook, **а не OS-пісочниця** (плагін має права процесу користувача; гранти `fs_*`, `network_*`, `process`, `threading`, `full_access` підтверджує користувач; `orca_refresh_token.sec` у списку заборонених файлів). Рушій плагінів — AGPL-3.0; окремі плагіни мають власні ліцензії.
- **Support Fins / Non-Planar без GUI:** через CLI Orca — **ні**, бо обидва використовують `SlicingPipeline` у `libslic3r_gui`. [`gittrahan/support-fins`](https://github.com/gittrahan/support-fins) (ліцензія **MIT**) спирається на внутрішній API `orca.slicing`, хоча має окремий веб-генератор на `printfins.com`.

## 4. `AnteDfff5/Non-Planar-OrcaSlicer-Plugin`
- **Джерело і ліцензія:** [`AnteDfff5/Non-Planar-OrcaSlicer-Plugin`](https://github.com/AnteDfff5/Non-Planar-OrcaSlicer-Plugin) (v0.1.0, оновлено 2026-12-25), **AGPL-3.0-or-later**.
- **Механіка:** це **не** чиста постобробка G-code. У `nonplanar_orca/adapter.py` плагін втручається у `posSlice`, `posIroning`, `posSupportMaterial`, `posSimplifyPath` (перебудовує шари через `numpy` і `shapely`) і лише наприкінці переписує G-code у `psGCodePostProcess`. Отже, **викликати його з нашого CLI-конвеєра як зовнішній скрипт постобробки не можна**.
- **Вимоги, A1 і ризики ([`A1-GUIDE.txt`](https://github.com/AnteDfff5/Non-Planar-OrcaSlicer-Plugin/blob/main/A1-GUIDE.txt)):** перевірено автором на Bambu Lab A1 в Orca 2.5.1/2.5.3. Стокова A1 має зазор голови лише ~10° з боків/спереду й 8° ззаду (безпечно до ~5.5–9°, лише легкі *Curved tops* і *Flat + extras*); без вентилятора, повітроводу й силіконового чохла — 45°/38° (до ~31–44°). Сопла 0.2/0.4/0.6/0.8 мм (на 0.2 мм частіше впирається у ліміт потоку; для 0.8 мм з підтримками потрібен Tip diameter ≥ 1 мм). Є перевірка зіткнень голови (`Warn`/`Avoid`), але макроси (`PAUSE`, `M600`, таймлапс) плагін не бачить і підіймає сопло над усім друком.

## 5. Рейтинги (Community Reviews)
- Сторінки [`cloud.orcaslicer.com/reviews`](https://cloud.orcaslicer.com/reviews) є в `sitemap.xml` і дозволені в `robots.txt` (`Allow: /`), але рендеряться клієнтським JS (SPA). Прямий запит до `https://api.orcaslicer.com/api/v1/reviews` повертає `{"error":"missing_authorization"}`. Дозвіл показувати ці рейтинги в сторонніх застосунках **не знайдено** (умови на `/terms` не прочитані через SPA).

## 6. «Fleet Wrap» і 3D-прогрес друку
- **Fleet Wrap:** плагін Red Beard Custom Printing для Orca 2.5 (вкладка моніторингу мультипринтерної ферми з камерами, температурами й прогресом). Чи малює він 3D-модель за ходом друку і звідки бере дані — **не знайдено** (на `redbeardcustomprinting.com` сторінки плагіна немає).
- **Інші програми:** **OctoPrint PrettyGCode** і **Mainsail** (Klipper/Moonraker) рендерять G-code у WebGL і відстежують прогрес за `file_position` (позиція читання файлу хостом + оцінка руху голови). **Bambu Studio / Bambu Handy** показують лише відсоток і лічильник шарів (`Layer X of Y`), без живого 3D-G-code. **Bambuddy** показує живий статус, шари, ETA і виключення об’єктів (окремого живого 3D-рендера шарів не знайдено).
- **Для Bambu (здогад):** оскільки Bambu MQTT дає лише номер шару й загальний `mc_percent`, точну позицію всередині шару без доступу до буфера планувальника можна лише приблизно інтерполювати за часом/відсотком, або оновлювати 3D-прев’ю пошарово.

## 7. Нове в меню вигляду OrcaSlicer 2.5
За [`GLCanvas3D.cpp`](https://github.com/OrcaSlicer/OrcaSlicer/blob/main/src/slic3r/GUI/GLCanvas3D.cpp) та [`focus-mode.md`](https://github.com/OrcaSlicer/OrcaSlicer/blob/main/docs/HLSD/focus-mode.md):
- **Центр мас (Center of Mass):** у Preview показує суцільний маркер центру мас до вибраного шару й напівпрозорий — для всього об’єкта; клік відкриває вагу й об’єм.
- **Підписи (Labels):** `GLCanvas3D::Labels::render` малює підписи/порядок друку над об’єктами активної пластини (ховаються під час роботи гизмо).
- **Рентген (X-Ray):** у Prepare вмикає напівпрозорий рендер (`xray.vs`/`.fs`) для огляду внутрішніх порожнин і посадки деталей.
- **Реалістичний вигляд (Realistic View):** Phong-шейдер, env-map, текстурований стіл, самозатінення/тіні між деталями та глянець прозорих філаментів.
- **Режим фокусу (Focus Mode):** у Prepare (`focus_mode`) ховає неактивні пластини, лишаючи поточну й панель мініатюр зліва для перемикання.

## Підсумок: що брати в Slicenv

| Ідея | Користь для людини | Чи дозволено | Складність | Порада |
|---|---|---|---|---|
| Читання профілів із `user/<id>/` і `.orca_bundle` | Підхоплює налаштовані профілі Orca без логіну | Так (локальні файли й ZIP/JSON користувача) | S | **робити** |
| Меню вигляду: X-Ray, Focus Mode, Center of Mass | Швидка перевірка збірок, багатопластинних проєктів і балансу | Так (власна реалізація в `viewer` без копіювання коду) | M | **пізніше** |
| Живий 3D-прогрес по шарах у Device | Наочний хід друку поверх уже завантаженого G-code | Так (для Moonraker через `file_position`, для Bambu — пошарово) | M | **пізніше** |
| Support Fins (як нативний інструмент/пресет) | Зручні відламні ребра для друку під кутом | Так (MIT у `gittrahan/support-fins`, власна реалізація) | L | **пізніше** |
| Клієнт Orca Cloud sync / API відгуків | Хмарний бекенд синхронізації й оцінок | Не підтверджено (немає публічного API, SPA-умови) | L | **ні** |
| Запуск Python-плагінів Orca 2.5 у CLI (Non-Planar) | Непланарний друк без форку | Технічно неможливо через CLI Orca (потрібен `libslic3r_gui`) | L | **ні** |

**Три перші кроки:**
1. Додати в `slicer` сканування `<orca_data>/user/<id>/` (читання локально синхронізованих профілів користувача) та імпорт `.orca_bundle` (ZIP + `bundle_structure.json`).
2. Запланувати в `viewer` режим **Focus Mode** (ізоляція активної пластини) і **Center of Mass** (індикатор центру ваги до вибраного шару в Preview).
3. Для Klipper/Moonraker дослідити прив’язку `virtual_sdcard.file_position` до нашого парсера `gcode` для пошарового 3D-прогресу на вкладці Device.
