# Скриншоти для Flathub / AppStream

PNG 1600×900 (16:9), світла тема, шкіра GNOME, англійський інтерфейс. На них посилається
`<screenshots>` у `crates/app/assets/app/app.borys.slicenv.metainfo.xml` за URL
`https://raw.githubusercontent.com/arximus88/slicenv/v<версія>/packaging/screenshots/<файл>` —
тож після зміни файлів потрібен новий тег, а URL у metainfo — на нього.

| Файл | Що | Підпис у metainfo |
|---|---|---|
| `01-home.png` | Головна: «Recent files», бібліотека, панель вибраної моделі | Home: recent files… |
| `02-prepare.png` | Підготовка: дві пластини, вибраний об’єкт, смуга з «Slice plate 1» | Prepare: models on plates… |
| `03-preview-layers.png` | Preview «Шари», повзунок на шарі 125 із 402, закріплена смуга шарів із часом кожного шару | Preview: sliced layers… |
| `04-preview-photo.png` | Preview «Фото»: нейтральна підлога, Basic PLA, панель «Print» схована | Photo view… |
| `05-filament-catalog.png` | Каталог філаментів: вибір виробника, вибрано PLA Silk | Filament catalog… |
| `06-engines.png` | Вікно «Рушій нарізки»: OrcaSlicer 2.5.0, Bambu Studio 02.07.01.62, Rattle і Blood 0.5.22 | Slicing engine menu… |
| `07-device.png` | «Пристрій» з фіктивним принтером: модель поточного друку (`SLICENV_FAKE_PRINTER=print`) | Device: print progress… |

Сторінку «Claude and MCP» не знято: без справжнього воркера це самі вимкнені перемикачі.

## Як знято (2027-01-02, для 0.3.0)

Справжній застосунок — release-збірка гілки `t3/v030-release-prep` (код як у c570a1c), шкіра GNOME, Radeon 780M (Vulkan), нативний
Wayland у приватному headless mutter, тимчасовий HOME. Введення й кадр ідуть через сам mutter
(`tools/screenshots/stand.py`), тож кадр не відстає і працюють комбінації з Ctrl. Рушії — копії
керованих у тимчасовій теці даних. Жодних особистих даних: моделі згенеровані, принтер фіктивний,
хмара, LAN і Klipper вимкнені; «Bambu Cloud connected» — `SLICENV_FAKE_CLOUD=connected`, без мережі.

Моделі власні, процедурні (без сторонніх ліцензій):
```sh
S=~/.cache/slicenv-tests/shots; H=$S/home; E=~/.local/share/slicenv; mkdir -p $H/.local/share/slicenv/engines/{orca,bambu,slicenv/0.5.22}
python3 -I tools/screenshots/models.py $H/Models
python3 -I tools/screenshots/project.py $H/Models $H/Models/chess-and-bowl.3mf \
  --profiles $E/engines/orca/2.4.2/resources/profiles --values <тека пробної нарізки в 2.5.0>
cp -r --reflink=auto $E/engines/orca/2.5.0 $H/.local/share/slicenv/engines/orca/
cp -r --reflink=auto $E/engines/bambu/02.07* $H/.local/share/slicenv/engines/bambu/
cp -r --reflink=auto $E/profiles $H/.local/share/slicenv/       # профілі OrcaSlicer 2.5 без мережі
sed -i "s#$E#$H/.local/share/slicenv#g" $H/.local/share/slicenv/engines/*/*/manifest.json
tar -xzf slicenv-engine-0.5.22-linux-x86_64.tar.gz -C $H/.local/share/slicenv/engines/slicenv/0.5.22   # випуск slicenv-engine
cat >$H/.local/share/slicenv/engines/slicenv/0.5.22/manifest.json <<JSON
{"family": "slicenv", "version": "0.5.22", "managed": true, "channel": "stable",
 "executable_path": "$H/.local/share/slicenv/engines/slicenv/0.5.22/slicenv-engine"}
JSON
cargo build --release -p app && cargo build --release -p prints --example seed
```
`--values` потребує однієї пробної нарізки **самої моделі** (наприклад, `chess-pawn.stl`, а не цього проєкту) у 2.5.0:
тека `~/.cache/slicenv/sliced/orca/…` тимчасового HOME з `machine.json`, `process.json`, `filament.json`. Без нього кадр матиме плашку «Project settings».

Усі сім кадрів, близько хвилини; тема й мова — останні аргументи. Без `SEED` «Пристрій» покаже лише камеру:
```sh
SEED=target/release/examples/seed tools/screenshots/store.sh target/release/slicenv $S out/light-en
SEED=target/release/examples/seed tools/screenshots/store.sh target/release/slicenv $S out/dark-uk dark uk
```
Окремий кадр руками — `stand.py serve` і `stand.py do … shot` (довідка в самому файлі). Старіший шлях
через Flatpak і Xwayland — `tools/screenshots/headless.sh`; клавіші з Ctrl там не працюють з Xwayland 26.1.

Банер релізу `docs/releases/v<версія>.png` — `tools/screenshots/release-banner.py`.

Для банера ще два кадри з вікна 1280×720, їх описано на початку того самого файла.

Оптимізація: `oxipng -o 4 --strip safe *.png`; `stand.py` уже зберігає без метаданих через ImageMagick.
Кожен файл ≤ 500 КБ.
