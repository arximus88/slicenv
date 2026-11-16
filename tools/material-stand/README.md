# Стенд матеріалів «Фото»

Перевірка правдоподібності пресетів режиму «Фото» (docs/PHOTO-MODE.md) на справжніх
нарізках, у кількох ракурсах, з числами, які можна порівняти з описами справжніх фото
(`dist/prototypes/material-refs/*/SEEN*.md`).

## 1. Тіла й нарізка (раз; G-code не в git)

```bash
bash tools/material-stand/slice.sh            # → dist/prototypes/material-stand/gcode/
```

`make_bodies.py` пише STL пробних тіл, `slice.sh` ріже їх копією керованого OrcaSlicer
(`~/.local/share/slicenv/engines/orca/2.4.2`) під тимчасовим HOME/XDG (skill
`real-engine-test`) через `cargo run -p slicer --example slice` з `--process`/`--set`.
Принтер — Bambu Lab A1 0.4, філамент Bambu PLA Basic, без кайми.

| Тіло | Що перевіряє |
|---|---|
| `sphere` | куля r 12: м’яка смуга відблиску на кривій, термінатор |
| `cylinder` | циліндр r 10: поздовжня смуга відблиску |
| `cube` | куб 22 мм із фасками 3 мм: тон граней до світла / від світла, верх |
| `slopes` | клини 30 / 45 / 60°: сходинки шарів на похилих |
| `overhang` | конус-нависання 45° і полиця |
| `wedge` | стінка 0.4 → 4 мм: одна лінія → суцільна |
| `box` | куб 18 мм з 1 / 2 / 4 стінками й заповненням 15 % (`box-020-w1`…): для прозорих |
| `vase` | скручена ваза в одну стінку (режим вази), як ваза Bambu PLA Basic |
| `relief` | плита з піксельним написом і ребрами 0.5–2 мм |
| `tower` | вежа з нішами вікон 2×3×1 мм: западини |
| `swatch` | зразок як у FilamentColors (суцільна частина, кишені 1.6 / 1.0 / 0.6 мм) |

Шари — `-020` (0.20 мм Standard) і `-008` (0.08 мм Extra Fine). Моделі власника (якщо є в
`~/Documents/3d-models` або `$MATERIAL_STAND_MODELS`) ріжуться з копій 3MF:
`owner-capybara-008.gcode` (A1 0.4, 0.08 мм, як на знімках власника),
`owner-capybara-020.gcode`, `owner-fourcm-006.gcode` (A1 0.2, 0.06 мм).

## 2. Рендер і числа

```bash
cargo build --release -p viewer --example material_stand
env -u WAYLAND_DISPLAY -u DISPLAY HOME=$(mktemp -d) \
  target/release/examples/material_stand dist/prototypes/material-stand/gcode \
  dist/prototypes/material-stand --presets all --tag before --owner --colors \
  --refs dist/prototypes/material-refs
bash tools/material-stand/sheets.sh dist/prototypes/material-stand before
```

- плитки — `<tag>/<пресет>/<тіло>-<ракурс>.png` (480×360, накопичення 8 кадрів, як
  «Зберегти зображення»), ракурси: `top`, `side` (низько збоку), `three` (три чверті:
  верх, освітлена грань −Y, грань +X від світла), `close` (крупний план освітленої стінки
  −X: шар 0.2 мм ≈ 6 px), `grazing` (ковзний кут уздовж тієї самої стінки), `back`
  (контрове: камера навпроти ключового світла);
- `--colors` — куб у трьох чвертях для палітри каталожних кольорів Bambu;
- `--refs` — пари «справжнє фото — рендер» найкращих референсів Basic і Matte;
- `--owner` — два ракурси капібари власника (стіл, Basic і Matte, #5498E8);
- `--set roughness=0.4,clearcoat=0` — правка параметрів пресета на прогін (для підбору);
- `metrics-<tag>.tsv` — рядок на плитку, `summary-<tag>.tsv` — середнє на пресет;
- `sheets.sh` — аркуші в `sheets/`: `<tag>-<пресет>-grid.png` (тіла × ракурси),
  `-colors.png`, `<tag>-refs.png`, `<tag>-owner.png`, `<tag>-summary.png`.

### Числа

Маска деталі — пікселі, що відрізняються між рендерами того самого кадру матовим білим і
матовим чорним, мінус 2 px по краю. Яскравість — sRGB 0–255,
`0.2126 R + 0.7152 G + 0.0722 B`, як у SEEN-описах.

| Стовпчик | Що це | Довідка (SEEN-basic-matte.md) |
|---|---|---|
| `peak/p50` | найяскравіші 0.1 % до медіани | Basic 2–2.5 (насичені), Matte ≈ 1.1 |
| `p95/p5` | розмах світлого й темного | — |
| `bright>1.5×` | частка пікселів, світліших за 1.5 медіани (площа відблиску) | Basic 0.15–0.25 на кривих, Matte 0 |
| `white>200`, `clip≥250` | частка «білих» (усі канали > 200) і вибитих | Basic 0 (не білого пластику) |
| `sat_peak` / `sat_med` | насиченість кольору піку й медіани | пік кольоровий, не 0 |
| `top/away`, `front/away` | куб у трьох чвертях: верх і грань −Y проти грані від світла | 2 (жорстке світло), 1.3 (м’яке); Matte 1.4–1.6 |
| `slab/niche` | вежа: перекриття поверху проти дна ніші | западини 3–4 (Basic), 2–2.5 (Matte) |
| `wall p95/p50` | крупний план стінки: гребені проти основи | Basic 1.8–2, Matte 1.1 |
| `wall p50/p5` | там само: основа проти канавок | — |

Довідкові числа зняті з фото з іншим світлом (лайтбокс, сонце, одне жорстке джерело), тож
порівнюються характер і порядок величин, а не точні значення.
