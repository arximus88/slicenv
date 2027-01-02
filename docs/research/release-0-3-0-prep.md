# Підготовка Slicenv 0.3.0

Номер, нотатки, README, знімки й банер готові в гілці `t3/v030-release-prep`. Тегу, релізу, пушу, AUR і викладення сервера тут немає.
Випуску 0.2.1 не було, тож нотатки охоплюють усе `v0.2.0..`. Пропуску об’єктів у 0.3.0 немає, і ніде він не обіцяний.

## Порядок випуску для людини

### До тегу

1. **Злиття.** Ця гілка → `t3/v030`, де вже є `t3/v030-mcp-engines` (`c7ea8c1`). У [нотатках](../releases/v0.3.0.md) замінити `<!-- MCP-ENGINES -->` одним
   пунктом про вибір рушія через MCP або прибрати. Далі `t3/v030` → `main` і push (лише з дозволу).
2. **Сервер** — [порядок викладання](../RELAY.md#спільний-сервер-викладання), спершу **без** налаштувань Google. Міграція `v3`
   незворотна: `wrangler rollback` після неї не спрацює. У команді щоразу називати `SHARED`, `ALLOWED_DEVICES` і домен, інакше
   Cloudflare їх зітре. Перевірити старий конектор і Slicenv 0.2.0.
3. **Google** — [реєстрація](../ACCOUNT.md#як-зареєструвати-slicenv-у-google), секрети `GOOGLE_CLIENT_SECRET` і `ACCOUNT_KEY`,
   `GOOGLE_CLIENT_ID` у `wrangler.jsonc`, викласти вдруге. До цього оновити сторінку приватності: що зберігає вхід і як це видалити.
4. **Проба двома комп’ютерами** з claude.ai: код у чаті, вхід через Google, «Прибрати», «Видалити дані із сервера».
   Пройшла — у нотатках прибрати пункт «Several computers in Claude were tested with a local copy…».
   Сервер не викладено — див. [нижче](#якщо-випускати-без-сервера).
5. **A1.** П’ять [проб](../PLAN-0.3.0.md#проби-на-a1-лише-разом-із-користувачем) з принтером. Що перевірено, прибрати з першого
   пункту «Known limits» і з README (там три згадки «not yet tried on a real printer»).
6. **Дата.** Скрізь стоїть 03.01.2027, неділя. У день випуску звірити `<release version="0.3.0" date="…">` у metainfo і
   `Sun Jan 03 2027` у `packaging/rpm/slicenv.spec` (разом із днем тижня). Більше дати випуску ніде немає.
7. `tools/translate/translate.py status` — 100 % для всіх мов. `verify.sh --cargo --relay`, тести зі справжніми рушіями (`-- --ignored`,
   [TESTING.md](../TESTING.md)).
8. **CI.** `ci.yml` запускається сам на push у `main`. Окремо, **ще до тегу**: `gh workflow run package-cross.yml --ref main`. Новий стек
   (Rust 1.101, GPUI 0.3, wgpu 31, Manifold 4.0) у GitHub Actions ще не збирали; два останні запуски для 0.2.0 було скасовано,
   останній повністю зелений — 15.12.2026.

### Тег і збірки

9. Тег `v0.3.0` на погодженому коміті → `package.yml` (Linux, AUR, Flatpak). На тому самому тегу: `gh workflow run package-cross.yml --ref v0.3.0`
   (Windows x64, macOS arm64). Дочекатися зеленого.
10. Перевірити файли за [packaging/README.md](../../packaging/README.md): вісім і `SHA256SUMS`, як у 0.2.0.
    `slicenv --version` має казати 0.3.0. Скласти суми:
    ```sh
    cd <тека з файлами> && rm -f *.sha256 && sha256sum * > /tmp/SHA256SUMS && mv /tmp/SHA256SUMS .
    ```
11. Руками на Windows: запуск у Windows Sandbox без VC++ Redistributable ([winget-validation.md](winget-validation.md)), перше вікно, нові смуги, «Швидкий перегляд шарів», нарізка Rattle і Blood, закриття в трей. На Mac — хоч один запуск,
    якщо є де.
12. Чернетка: `gh release create v0.3.0 --draft --title 'Slicenv 0.3.0' --notes-file docs/releases/v0.3.0.md <файли>`. Перевірити банер
    і посилання, що в тексті не лишилося заглушок. Опублікувати.

### Після публікації

13. **AUR `slicenv-bin`** — [PUBLISHING.md](../PUBLISHING.md#5-aur). У PKGBUILD і `.SRCINFO` зараз **64 нулі**: взяти суму
    `slicenv-0.3.0-x86_64-linux.tar.gz` із `SHA256SUMS`, звірити із завантаженим файлом, прибрати TODO, `tools/package.sh srcinfo`, перевірка в
    контейнері, push. Ті самі файли закомітити сюди. `slicenv-git`: після 0.2.0 змінилися `PKGBUILD` і `.SRCINFO`, оновити теж.
14. **Чи дійшло до AUR** — обидва рядки мають бути однакові:
    ```sh
    gh release view -R arximus88/slicenv --json tagName -q '.tagName | ltrimstr("v")'
    curl -s 'https://aur.archlinux.org/cgit/aur.git/plain/.SRCINFO?h=slicenv-bin' | awk '$1=="pkgver"{print $3}'
    ```
15. **Flathub** — лише людина, власноруч: [правила про ШІ](../PUBLISHING.md#4-pr-у-flathubflathub).
16. **Сайт** перезбирає `site.yml` після публікації. Перевірити номер 0.3.0 і посилання.
17. Подання в [каталог Claude](../CLAUDE-DIRECTORY.md) — після кроків 2–4 і оновленої сторінки приватності.

## Якщо випускати без сервера

Прибрати згадки про кілька комп’ютерів і вхід через Google:

- `docs/releases/v0.3.0.md` — три блоки `<!-- SERVER -->…<!-- /SERVER -->`. Пункт «Claude in the title bar» тоді перенести в «Also new»;
- `README.md` і `README.uk.md` — одне речення про кілька комп’ютерів у пункті Claude 3D Builds;
- metainfo й журнал у `slicenv.spec` — «several computers in one Claude connector».

Зі старим сервером Slicenv 0.3.0 працює як 0.2.0: один комп’ютер на конектор.

## Що оновити на сайті

Версію, дату й посилання на файли сайт бере сам. Решта — руками, у треді «Slice Site». Сценарії знімків, що клікають за координатами,
зламалися: перемикачі бічних панелей переїхали в нижні кути вікна. Чинні координати — у `tools/screenshots/store.sh`.

| Місце | Що змінилося після 0.2.0 | Знімок |
|---|---|---|
| Home | Нещодавні файли в один рядок, сповіщення про нову версію | `01-home.png` |
| Prepare | Куб із ребрами й кутами, під ним рентген, вигляд без перспективи, назви, центр мас | `02-prepare.png` |
| Preview | Шари до нарізки, нові смуги, пауза й заміна філаменту на шарі | `03-preview-layers.png` |
| Photo | Шов, прозорі, Silk, Marble; підтримки типово сховано | `04-preview-photo.png` |
| Каталог філаментів | Вибір виробника: Bambu Lab і десять українських | `05-filament-catalog.png` |
| Рушії | Rattle і Blood: експериментальні, вибирають вручну | `06-engines.png` |
| Device | Поточний друк у 3D, вкладки «Камера» й «Модель», друк готового `.gcode.3mf` | `07-device.png` |
| Мови | Сім замість двох; сказати, що п’ять переклав ШІ | — |
| Claude | Кілька комп’ютерів, вхід через Google — лише після кроків 2–4 | новий |
| Приватність | Що зберігає вхід через Google, як видалити, запит до GitHub про нову версію раз на добу | — |
| Ліцензії | Slicenv — AGPL-3.0-or-later, slicenv-engine — теж (до 0.5.22 — Apache-2.0) | — |

- **Числа швидкості** в README і на сайті — з 0.2.0 і так підписані. Для 0.3.0 їх не міряли: або лишити, або прогнати
  `tools/bench/compare.sh` на спокійній машині й оновити [BENCHMARK.md](../BENCHMARK.md), README і сайт разом.
- **Не обіцяти:** пропуск об’єктів, наскрізне шифрування, AMS-мапінг, перевірену macOS, Klipper на справжньому принтері, друк через Bambu Cloud.

## Що перевірено під час підготовки

- Версія Rust: 1.101.0 у `rust-toolchain.toml`, `ci.yml`, `package.yml`, `package-cross.yml` і snap; `rust-version` 1.100. Manifold 4.0 у
  Flatpak і flake збігається з `manifold3d-sys` 4.0.1, йому досить CMake 3.18 (в Ubuntu 22.04 — 3.22). `resvg` 0.49.0 у
  `package-cross.yml` — та сама, що в `Cargo.lock`. Прямі бібліотеки бінарника (`readelf`) є в залежностях .deb і AUR.
- Не збирали: Flatpak, snap, Nix, пакети macOS і Windows з цього коміту.
