# Документація Slicenv

Почати варто з [README.md](../README.md).

## Розробка

| Документ | Про що |
|---|---|
| [TESTING.md](TESTING.md) | Тести, CI, бюджети продуктивності |
| [READY-STRIP.md](READY-STRIP.md) | Смуга «Готово до друку»: порядок перешкод, ширини, куди переїхали прибрані кнопки |
| [BENCHMARK.md](BENCHMARK.md) | Порівняння ресурсів із Bambu Studio й OrcaSlicer, як відтворити |
| [PORTING.md](PORTING.md) | macOS і Windows: каталоги, матриця можливостей, що перевірено |
| [UPSTREAM.md](UPSTREAM.md) | Порядок оновлення каталогу параметрів під нову версію Bambu Studio / Orca |
| [UI-PERFORMANCE.md](UI-PERFORMANCE.md) | Профілювання інтерфейсу (`SLICENV_PROFILE=1`) |
| [research/v020-perf.md](research/v020-perf.md) | Швидкість 0.2.0: що ввійшло, числа й умови, що відхилено |
| [research/v020-code.md](research/v020-code.md) | Огляд коду перед 0.2.0: повтори, баги; нагорі — що зроблено, а що ні |
| [PREVIEW_ORBIT.md](PREVIEW_ORBIT.md), [PREVIEW_STATS.md](PREVIEW_STATS.md) | Продуктивність Preview |
| [PHOTO-MODE.md](PHOTO-MODE.md) | Preview «Фото»: PBR-валики, матеріали філаменту, студійне світло, етапи 2–3 |
| [MATERIALS-RESEARCH.md](MATERIALS-RESEARCH.md) | Як виглядають філаменти на фото: числа за сімействами, джерела, чого бракує |
| [WINDOW-FRAME.md](WINDOW-FRAME.md) | Рамка вікна, клієнтські декорації |
| [IDEAS.md](IDEAS.md) | Ідеї на майбутнє; зроблене позначено ✅ |
| [PLAN-0.3.0.md](PLAN-0.3.0.md) | План 0.3.0: склад, стан кожного пункту, чого не порушувати, проби на принтері |
| [PLAN-0.4.0.md](PLAN-0.4.0.md) | План 0.4.0: простий режим, порівняння готових нарізок, кут для куба, пропуск невдалої деталі |
| [../packaging/README.md](../packaging/README.md) | Пакування для Linux, Windows, macOS |
| [PUBLISHING.md](PUBLISHING.md) | Публікація у Flathub і AUR, перший реліз, оновлення версій |
| [research/release-0-3-0-prep.md](research/release-0-3-0-prep.md) | Випуск 0.3.0: порядок для людини, сервер і Google, що має оновити сайт |
| [research/release-0-2-0-prep.md](research/release-0-2-0-prep.md) | Випуск 0.2.0: порядок для людини, що має оновити сайт |
| [research/winget-validation.md](research/winget-validation.md) | winget: чому exe не стартували без VC++ runtime, що зроблено для 0.3.0, що робити із запитом |
| [research/orca-plugins-100.md](research/orca-plugins-100.md) | 106 плагінів OrcaSlicer з Orca Cloud: що варто зробити своє (29.12.2026) |

## Крейти

| Документ | Про що |
|---|---|
| [crates/cloud/README.md](../crates/cloud/README.md) | Обгортка над закритим плагіном Bambu |
| [crates/geometry/README.md](../crates/geometry/README.md) | CSG через `manifold-csg` |
| [crates/project/README.md](../crates/project/README.md) | Редагування 3MF-проєктів |
| [crates/settings/README.md](../crates/settings/README.md) | Метадані опцій, сторінки налаштувань, локалізація |

## Рушії, профілі, нарізка

| Документ | Про що |
|---|---|
| [ENGINE-COMPATIBILITY.md](ENGINE-COMPATIBILITY.md) | Сумісність Bambu Studio і Orca: схеми, CLI |
| [ENGINE-PACKAGES.md](ENGINE-PACKAGES.md) | Менеджер рушіїв |
| [OWN-ENGINE.md](OWN-ENGINE.md) | Нарізка власним рушієм Slicenv: звідки профілі, чого не вміє, перевірка G-code, порівняння з OrcaSlicer |
| [PROFILE-LIBRARY.md](PROFILE-LIBRARY.md) | Бібліотека профілів |
| [MIGRATION.md](MIGRATION.md) | Перенесення налаштувань між рушіями |
| [AUTO-ORIENT.md](AUTO-ORIENT.md) | Автоорієнтація (Q) |
| [ARRANGE.md](ARRANGE.md) | Контурне розкладання (A), режими та додаткові пластини |
| [SOLIDCRAFT.md](SOLIDCRAFT.md) | «Редагувати в SolidCraft», стеження за вихідними файлами, Slicenv у «Send to Slicer» |
| [support-fins.md](support-fins.md) | Зовнішній інструмент Support Fins |

## Принтер

| Документ | Про що |
|---|---|
| [LAN.md](LAN.md) | Bambu Lab у локальній мережі без плагіна: протоколи, TLS |
| [research/bambuddy-live-check.md](research/bambuddy-live-check.md) | Віртуальний принтер Bambuddy наживо: `lan-ca.pem`, пошук, надсилання файлу, знахідки |
| [research/skip-objects.md](research/skip-objects.md) | Пропуск об’єктів під час друку: протокол, вади номерів у файлах, план |
| [CLOUD.md](CLOUD.md) | Bambu Cloud: плагін за згодою, сесії, вхід через браузер |
| [CURRENT-PRINT.md](CURRENT-PRINT.md) | Журнал надісланих файлів: як Slicenv знає, що зараз друкується, де лежать записи й копії, як їх видалити |
| [READY-FILE.md](READY-FILE.md) | Друк готового `.gcode.3mf`: що читається з файлу, як передається пластина, що зупиняє друк |
| [LIVE-PRINT.md](LIVE-PRINT.md) | Друк наживо в 3D на «Пристрої»: коли з’являється, що точне, а що оцінка, пам’ять і кадри |
| [OFFLINE.md](OFFLINE.md) | Режим «Повністю офлайн»: що вимикається, де перевірки, що лишається (LAN, Klipper); `curl` і проксі |
| [LINUX-CLOUD-PRINT.md](LINUX-CLOUD-PRINT.md) | Друк через інтернет на Linux: Bambu Studio, відкритий плагін, LAN — заміри |
| [OPEN-PLUGIN.md](OPEN-PLUGIN.md) | Linux: відкритий плагін Open Bamboo Networking (persano) за вибором користувача — як друкує без Developer Mode, установка, `obn.conf`, чек-лист |
| [reviews/cloud-connection-flow.md](reviews/cloud-connection-flow.md) | Аудит і виправлення підключення принтерів: стан Bambu Cloud, вхід, «Додати принтер», док |
| [KLIPPER.md](KLIPPER.md) | Принтери Klipper через Moonraker: пошук mDNS, додавання, стан, камера MJPEG, керування (температури, Home, джог, вентилятор, консоль, аварійна зупинка), друк; перевірено лише проти емулятора |

## MCP

| Документ | Про що |
|---|---|
| [MCP.md](MCP.md) | Сервер `slicenv-mcp` (stdio) і HTTP-сервер у застосунку; англійською — [MCP.en.md](MCP.en.md) |
| [RELAY.md](RELAY.md) | Зв’язок із чатом claude.ai через спільний або власний воркер Cloudflare: вхід, віддалені інструменти, загрози, викладання, ціна |
| [ACCOUNT.md](ACCOUNT.md) | Вхід через Google: другий комп’ютер без коду в чаті, межі довіри, кадри, реєстрація в Google Cloud і секрети |
| [CLAUDE-DIRECTORY.md](CLAUDE-DIRECTORY.md) | Чернетка подання в каталог Claude: тексти, доступ для перевіряльника, політика приватності, питання до Anthropic |

## Інтерфейс і переклади

| Документ | Про що |
|---|---|
| [research/v020-onboarding-design.md](research/v020-onboarding-design.md), [research/v020-onboarding-newcomer.md](research/v020-onboarding-newcomer.md) | Перший запуск перед 0.2.0: аудит дизайнера (22 знахідки, цільовий сценарій, тексти) і щоденник новачка |
| [research/v020-ux.md](research/v020-ux.md) | UX перед 0.2.0: 50 знахідок; нагорі — що зроблено, а що ні |
| [research/v020-final-qa.md](research/v020-final-qa.md) | Фінальна перевірка 0.2.0: новачок «було / стало», 12 знахідок з кроками й вагою |
| [research/preview-sliders.md](research/preview-sliders.md) | Смуги шарів і ходів: що показують інші програми, три макети; у 0.3.0 їх поєднано |
| [LANGUAGES.md](LANGUAGES.md) | Мови інтерфейсу, переклад партіями, шрифт для китайської |
| [TRANSLATION-COVERAGE.md](TRANSLATION-COVERAGE.md) | Покриття перекладів |
| [SETTING-HELP.md](SETTING-HELP.md) | Довідка параметрів |
| [ILLUSTRATED-HELP.md](ILLUSTRATED-HELP.md) | Ілюстровані підказки й іконки шаблонів: перший проєкт рішення, у кінці — що зроблено |

## Архів досліджень

| Документ | Про що |
|---|---|
| [research/skip-objects.md](research/skip-objects.md) | Пропуск об’єктів під час друку: протокол, план, що перевірити на принтері |
| [research/custom-panels.md](research/custom-panels.md) | Панелі під себе: три рівні налаштування, рекомендація |
| [research/orca-cloud-2-5.md](research/orca-cloud-2-5.md) | Orca Cloud, набори профілів, неплощинний друк: що брати, а що ні |
| [research/rtsps-cameras.md](research/rtsps-cameras.md) | Камери X1 / P2S / H2D: RTSPS і H.264 |
| [research/empty-compatible-printers.md](research/empty-compatible-printers.md) | Філаменти для власного принтера: порожній `compatible_printers` |
| [research/engine-compare.md](research/engine-compare.md) | Порівняння рушіїв: метрики, вирівнювання налаштувань, фільтр шуму |

## Походження ресурсів

[THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md) і README у теках `crates/app/assets/*`.
