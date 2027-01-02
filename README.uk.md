# <img src="crates/app/assets/app/slicenv.svg" width="36" height="36" align="top" alt="" /> Slicenv

[![CI](https://github.com/arximus88/slicenv/actions/workflows/ci.yml/badge.svg)](https://github.com/arximus88/slicenv/actions/workflows/ci.yml)
[![License: AGPL-3.0-or-later](https://img.shields.io/badge/license-AGPL--3.0--or--later-blue.svg)](LICENSE)
![Платформи](https://img.shields.io/badge/platform-Linux%20%7C%20Windows%20%7C%20macOS-lightgrey.svg)

[English](README.md) · **Українська** · Сайт: [slicenv.borys.app](https://slicenv.borys.app/uk/)

Slicenv — швидкий нативний застосунок для 3D-друку на Rust, GPUI і wgpu. У ньому готують моделі на пластинах, переглядають G-code і надсилають завдання на принтер. Ріже рушій, якому ви вже довіряєте: **OrcaSlicer** або **Bambu Studio** через їхній CLI. G-code той самий, а застосунок значно легший.

Slicenv — незалежний проєкт, не пов’язаний з Bambu Lab чи командою OrcaSlicer і не схвалений ними.

![Підготовка пластин у Slicenv](packaging/screenshots/02-prepare.png)

| | |
|---|---|
| ![Шари](packaging/screenshots/03-preview-layers.png) **Перегляд:** шари, типи ліній, час і філамент | ![Фото](packaging/screenshots/04-preview-photo.png) **«Фото»:** нарізана пластина у вашому філаменті |
| ![Каталог філаментів](packaging/screenshots/05-filament-catalog.png) **Каталог філаментів:** матеріали Bambu Lab і українських виробників з кольорами й властивостями | ![Головна](packaging/screenshots/01-home.png) **Головна:** нещодавні файли й бібліотека моделей |
| ![Рушії](packaging/screenshots/06-engines.png) **Рушії:** кілька версій OrcaSlicer і Bambu Studio поруч | ![Пристрій](packaging/screenshots/07-device.png) **Принтер:** стан, керування й поточний друк у 3D |

## Можливості

- **Підготовка**
  - Пластини з назвами, об’єкти, частини, збірки, модифікатори й негативні об’єми.
  - Переміщення, поворот, масштаб; автоорієнтація (`Q`) і розкладання.
  - Вимірювання (`U`) з масштабуванням під відстань, переріз, навігаційний куб, undo/redo.
  - Рентген (`X`), вигляд без перспективи (`P`), назви деталей і центр мас із попередженням, коли деталь може перекинутися.
  - Повні контекстні меню об’єкта й пластини.
  - **Редагувати в SolidCraft:** вихідний файл об’єкта відкривається в безкоштовному CAD [SolidCraft](https://solidcraft.io/); коли файл змінюється на диску, сітка замінюється на місці зі збереженням положення, налаштувань і модифікаторів ([docs/SOLIDCRAFT.md](docs/SOLIDCRAFT.md)).
- **Рушії нарізки**
  - OrcaSlicer і Bambu Studio. Встановлені рушії Slicenv знаходить сам.
  - Вбудований менеджер завантажує офіційні збірки з GitHub, перевіряє SHA-256 і тримає кілька версій поруч.
  - Якщо рушій падає на проєкті, Slicenv повторює нарізку в сумісному режимі й пропонує інший рушій.
  - Налаштування можна перенести з одного рушія на інший.
  - Експериментально: власні рушії Slicenv, Rattle і Blood ([slicenv-engine](https://github.com/arximus88/slicenv-engine), Linux x86_64 і Windows x64). Їх вибирають лише вручну. Вони друкують одним філаментом, беруть профілі з установленого OrcaSlicer і на справжньому принтері ще не перевірені ([docs/OWN-ENGINE.md](docs/OWN-ENGINE.md)).
- **Профілі**
  - Принтер, процес і філамент беруться з профілів рушія.
  - Їх можна редагувати: перевизначення філаменту, багаторядковий G-code, ілюстрована довідка до кожного параметра.
  - Інтерфейс українською, англійською, німецькою, іспанською, французькою, бразильською португальською та спрощеною китайською; мова перемикається без перезапуску. Останні п’ять переклав ШІ, носії мов їх не вичитували; виправлення вітаються. Підписи налаштувань — з перекладів рушія, а де їх немає — від Slicenv.
- **Перегляд**
  - За бажанням шари видно ще до нарізки, і вони змінюються разом із моделлю та налаштуваннями.
  - Пауза або заміна філаменту на вибраному шарі (на справжньому принтері ще не перевірено).
  - Шари й траєкторії, повзунки шарів і рухів із часом кожного шару, схеми кольорів (тип лінії, швидкість, прискорення, потік, вентилятор, температура та інші), час і витрата філаменту.
  - Режим **«Фото»** показує нарізану пластину як готовий виріб. Матеріал береться з профілю філаменту: Matte, Silk, PETG, Marble, CF тощо. Студійне світло, видимі лінії шарів, збереження PNG до 3840 px ([docs/PHOTO-MODE.md](docs/PHOTO-MODE.md)).
- **Принтер (Bambu Lab)**
  - **Локальна мережа:** пошук, стан, камера й друк на чистому Rust, без плагіна Bambu й акаунта ([docs/LAN.md](docs/LAN.md)). Працює з віртуальними принтерами [Bambuddy](https://github.com/maziggy/bambuddy), якщо [додати їхній сертифікат CA](docs/LAN.md#bambuddy).
  - **Готові файли:** `.gcode.3mf`, нарізаний раніше або в іншій програмі, можна відкрити, вибрати пластину й надрукувати.
  - **Поточний друк у 3D:** модель друку, надісланого зі Slicenv, росте разом зі справжньою. Як і готові файли, на справжньому принтері ще не перевірено ([docs/LIVE-PRINT.md](docs/LIVE-PRINT.md)).
  - **Bambu Connect:** нарізаний файл в один клік передається в офіційний Bambu Connect.
  - **Bambu Cloud:** стан, температури, історія друку й камера. Вхід через браузер або з наявною сесією Bambu Studio.
    - Працює лише на Linux x86_64 і Windows x64.
    - Потрібен закритий мережевий плагін Bambu Lab. У Slicenv його немає, він завантажується лише за вашою згодою ([docs/CLOUD.md](docs/CLOUD.md)).
- **Принтер (Klipper)**
  - **Moonraker:** пошук принтерів Klipper у мережі (mDNS) або додавання за адресою (і API-ключем, якщо Moonraker його вимагає); стан, камера MJPEG, температури, рух осей, вентилятор, консоль G-code, аварійна зупинка, пауза, продовження й скасування, завантаження G-code з друком або без.
    - Поки перевірено лише проти емулятора Moonraker, не на справжньому принтері ([docs/KLIPPER.md](docs/KLIPPER.md)).
- **Бібліотека моделей:** мініатюри STL, 3MF, OBJ і G-code з вибраних тек, пошук і стеження за змінами.
- **MCP для AI-агентів:**
  - сервер `slicenv-mcp` (stdio);
  - HTTP-сервер у самому застосунку, що редагує відкритий проєкт наживо зі спільним undo ([docs/MCP.md](docs/MCP.md)).
- **Працює з Claude 3D Builds (Experimental):** Claude проєктує модель, Slicenv готує її до друку. Чат може розкладати деталі по пластинах, змінювати параметри друку, запускати нарізку й переглядати шари, зокрема коли Slicenv працює в системному треї (Linux і Windows). Для входу потрібен код зі Slicenv. Один конектор може працювати з кількома вашими комп’ютерами. Замість спільного сервера можна використовувати власний воркер Cloudflare. Розпочати друк із чату неможливо ([docs/RELAY.md](docs/RELAY.md)).

## Навіщо Slicenv

OrcaSlicer і Bambu Studio — чудові слайсери, але з важким інтерфейсом. Обидва побудовані на wxWidgets з вбудованим WebKit і тримають у пам’яті всі вендорні профілі. Slicenv лишає їхні рушії нарізки й замінює лише інтерфейс.

Slicenv 0.2.0, виміри 24 грудня 2026 року на Ryzen 7 7840HS / Radeon 780M без іншого навантаження; по 3–5 прогонів, медіана (мінімум–максимум). Методика й повні таблиці — у [docs/BENCHMARK.md](docs/BENCHMARK.md):

| | Slicenv | Bambu Studio 2.7 | OrcaSlicer 2.4–2.5 |
|---|---:|---:|---:|
| Головне вікно після запуску | **0,2 с** | 1,4 с (1,3–1,4) | 0,8–4,0 с |
| Пам’ять у простої (PSS) | **94–115 МБ** | 968 МБ (965–968) | 753–876 МБ |
| Відкриття 3MF на 1 млн трикутників, 4 пластини | **0,6 с** (0,5–0,7), **340 МБ** (336–346) | 9,8 с (9,5–9,9), 1298 МБ (1295–1311) | — |

Чим за це платите:
- **Нарізка повільніша.** Рушій запускається окремим процесом, тому нарізка довша, ніж усередині самого Bambu Studio: 0,7 с проти 0,5 с на малій пластині й 2,7 с проти 0,8 с на важкій.
- **Обертання камери навантажує відеокарту більше.** Кадр 3D читається назад з відеокарти, тому обертання бере приблизно втричі більше GPU, ніж у Bambu Studio.
- **Великі моделі беруть більше пам’яті, ніж раніше.** Проєкт на 1 млн трикутників з таблиці займає 340 МБ у 0.2.0 проти 285 МБ у 0.1.8.

## Часті питання

**Чому Slicenv не друкує через Bambu Cloud?**
Мережевий плагін Bambu Lab приймає хмарні завдання лише від програм, підписаних Bambu Lab; решта отримує помилку `-26`. Чесно це не обійти. Для друку через інтернет Slicenv передає файл у Bambu Connect, у локальній мережі друкує напряму. Стан і камера через хмару працюють.

На Linux, де Bambu Connect немає, можна самому вибрати сторонній відкритий плагін Open Bamboo Networking (збірка persano). Він друкує без Developer Mode, але містить ключ, витягнутий із програми Bambu, тож лише на ваш розсуд. Slicenv його не постачає: копіює вже встановлений в OrcaSlicer або за згодою завантажує реліз persano з GitHub ([docs/OPEN-PLUGIN.md](docs/OPEN-PLUGIN.md)).

**Чи потрібен встановлений OrcaSlicer або Bambu Studio?**
Так, нарізає один із них, а експериментальному рушію Slicenv потрібні профілі OrcaSlicer. Якщо жодного немає, майстер першого запуску завантажить офіційну збірку.

**Чи входять у Slicenv рушії або плагін Bambu?**
Ні. Рушії (обидва під AGPL-3.0) і необов’язковий закритий плагін Bambu завантажуються лише за вашою дією.

## Платформи

| ОС | Стан |
|---|---|
| **Linux x86_64** (Wayland/X11) | Основна платформа. Пакети перевірено на Arch, Fedora, Ubuntu, Debian, openSUSE і NixOS. |
| **Windows 10/11 x64** | Працює, перевірено на справжній машині. Інсталятор або портативний zip. |
| **macOS** (Apple Silicon) | Експериментально: код портовано, але на справжньому Mac ще не запускався. Для Mac з Intel — лише збірка з коду. Без Bambu Cloud ([docs/PORTING.md](docs/PORTING.md)). |

## Встановлення

Останній реліз — на [slicenv.borys.app](https://slicenv.borys.app/uk/) або в [GitHub Releases](https://github.com/arximus88/slicenv/releases/latest).

| Канал | Як |
|---|---|
| Linux: AppImage, tar.gz, .deb, .rpm | [Releases](https://github.com/arximus88/slicenv/releases/latest) |
| Arch Linux (AUR) | `yay -S slicenv-bin` (готова збірка) або `yay -S slicenv-git` (збирається з `main`) |
| Nix | `nix run github:arximus88/slicenv` |
| Windows 10/11 | інсталятор `-windows-setup.exe` або портативний `.zip` з [Releases](https://github.com/arximus88/slicenv/releases/latest) |
| macOS | `.dmg` / `.zip` з [Releases](https://github.com/arximus88/slicenv/releases/latest), без підпису: перший запуск описано в нотатках релізу |
| Flathub (`app.borys.slicenv`) | ще недоступний |

Пакування — у [packaging/](packaging/README.md), хід публікації — у [docs/PUBLISHING.md](docs/PUBLISHING.md).

## Збірка з вихідного коду

Потрібні:
- Rust 1.101.0 (зафіксовано в `rust-toolchain.toml`; rustup сам поставить його при першому `cargo`);
- CMake 3.18+, компілятор C++17 і git. Перша збірка завантажує й компілює геометричне ядро Manifold, тому потрібна мережа;
- системні бібліотеки на Linux:
  - **Debian/Ubuntu:**
    ```sh
    sudo apt-get install pkg-config cmake clang libzstd-dev libfontconfig-dev \
      libfreetype-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev
    ```
  - **Arch:**
    ```sh
    sudo pacman -S --needed base-devel cmake clang fontconfig freetype2 wayland libxkbcommon libx11 libxcb vulkan-icd-loader
    ```

```sh
cargo run --release                 # застосунок (crates/app — default member)
cargo run --release -- model.3mf    # одразу відкрити файл
cargo build --release -p mcp        # сервер slicenv-mcp
```

Пакети збирають `tools/package.sh` на Linux, `tools/package-windows.ps1` на Windows і `tools/package-macos.sh` на macOS.

## Внесок

Issues і pull requests вітаються. Перед PR запустіть `bash .claude/skills/verify/verify.sh`: перевірка перекладів, clippy з allow-списком CI і тести з тимчасовим HOME. Деталі — у [docs/TESTING.md](docs/TESTING.md).

- Новий український рядок інтерфейсу потребує англійського ключа в кінці `crates/app/locales/en.json`.
- Не запускайте `cargo fmt --all` на все дерево.
- Інструкції для AI-агентів — [AGENTS.md](AGENTS.md).
- Уся документація — [docs/INDEX.md](docs/INDEX.md).

## Ліцензія

Slicenv поширюється під ліцензією [AGPL-3.0-or-later](LICENSE). Сторонні компоненти перелічено в [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

Bambu Lab, Bambu Studio і Bambu Connect — торгові марки їхніх власників, OrcaSlicer — проєкт власної команди. Назви вживаються лише для позначення сумісного ПЗ та обладнання.
