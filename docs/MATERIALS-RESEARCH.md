# Матеріали філаменту: що видно на фото

Довідка для пресетів Preview «Фото» (`crates/viewer/assets/photo-materials.toml`): як справді
виглядають надруковані пластики, які числа з фото взято за мету, звідки вони, що спрощено й
чого бракує. Як це реалізовано — [PHOTO-MODE.md](PHOTO-MODE.md); як підлаштовувати —
skill `material-tuning` (`.claude/skills/material-tuning/SKILL.md`).

Самих фото в репозиторії немає: вони чужі. Робочий набір лежить у
`dist/prototypes/material-refs/` (не в git) — опис кожного кадру (`SEEN*.md`, писали ті, хто
фото бачив), звіти з посиланнями (`REPORT.md`, `prior-art/PRIOR-ART.md`) і виміри
(`colors/measured.csv`). Тут — лише висновки, числа й посилання.

## Як міряли

- **Фото** — вирізка того самого масштабу, що й ракурс стенда (зразок FilamentColors —
  30 px/мм, ціла деталь — ≈ 5 px/мм), sRGB 0–255; медіана, процентилі, частки пікселів.
- **Рендер** — стенд матеріалів (`crates/viewer/examples/material_stand.rs`): ті самі тіла
  (куля, циліндр, куб із фасками, вежа з нішами, коробки 1/2/4 стінки, зразок FilamentColors,
  моделі власника), нарізані справжнім OrcaSlicer, шість ракурсів, числа на плитку в
  `metrics-<tag>.tsv`.
- **Освітлення інше.** Фото знято в лайтбоксі, на сонці, у студії продавця; рендер — одна
  студія для всіх. Тому мета — відношення (грань до світла / від світла, пік / медіана,
  контраст крізь пластину, насиченість), а не абсолютний тон. Абсолютні тони — лише з
  FilamentColors, де світло однакове для всіх зразків.

## PLA Basic і Matte

| Ознака | Фото | Звідки |
|---|---|---|
| Basic — легкий сатин: світліші гребені й вигини, ніколи не білі | капібара `#5498E8`: Basic світліший за Matte на > 12 рівнів на 28 % площі згори (рендер) | `pla/SEEN-basic-matte.md`, магазин Bambu |
| Matte — дифузний: найсвітліше лише ×1.1 до середнього | ×1.1 | `SEEN-basic-matte.md` |
| Чорний Basic, зразок згори | sRGB 25–37 | FilamentColors |
| Matte Charcoal проти Basic Black у тому самому світлі | 49–53 проти 25–37 (×1.5) | FilamentColors |
| Червоний `#C12E1F` на фото машинок | (218, 43, 40) — яскравіший і насиченіший за каталог | `SEEN-basic-matte.md` |
| Глибина западини (вежа: перекриття / дно ніші) | 3–4 | фото башточок Basic |

Спрощено: сатин Basic — слабка ізотропна пелюстка ключового світла кольору пластику
(`lobe` 0.35), а не мікрогеометрія шару. Немає: затінення западин у просторі екрана (ніші
мілкі, 1.9 замість 3–4), шарів на крутих боках, менших за піксель (потрібна статистична
модель без муару).

## Silk

| Ознака | Фото | Рендер тепер |
|---|---|---|
| Смуги блиску вздовж шарів і контурів, металево-перламутрові, кольору філаменту | дракон, візор, фенікс | `hl x/y` 1.33 / 1.89 |
| Silk Gold, зразок згори, медіана | (242, 190, 24) | (228, 163, 63) |
| Silk Copper | (200, 112, 46) — каталожний `#5E4B3C` хибний | (203, 100, 61) |
| Silk Blue | (26, 127, 232) | (45, 125, 219) |
| Пікова насиченість | 0.58 | 0.47 |

Механізм на фото — пласкі лусочки перламутру, вирівняні вздовж нитки: блиск анізотропний
(тягнеться вздовж лінії) і забарвлений. Спрощено: одна анізотропна пелюстка з порогом F0 і
приглушеним дифузом. Двоколірний Silk (Dual / Multi-Color) — з 2026-12-14: колір стінки від
азимуту її нормалі, другий колір з `filament_multi_colour` (Orca в G-code його не пише) або з
панелі; фото такої нитки в наборі немає.

## Ефектні PLA: Sparkle, Galaxy, Marble, Wood, Glow, Metal

| Ознака | Фото | Рендер |
|---|---|---|
| Sparkle Alpine Green: лусочок на 10⁴ px / діаметр px / площа | 37 / 4.2 / 7.3 % | 34 / 3.9 / 5.7 % |
| Galaxy Purple: те саме | 42 / 3.6 / 6.1 % | 56 / 3.0 / 6.0 % |
| Блискітки здалеку (≈ 5 px/мм) | окремі іскри | рідкі іскри (капібара: 38 плям, було 2) |
| Marble: видовженість вкраплень White / Red Granite | 3.5 / 1.7 | 3.6 / 1.8 |
| Wood Rosewood: волокон на 10⁴ px / видовженість | 4.8 / 2.2 | 4.1 / 6.5 |
| Metal Cobalt Blue / Iron Gray, зразок згори | `#3F6DA6` / `#2C2C2F` | `#3F6895` / `#494744` |

Колір лусочок: Sparkle — золото-помаранчеві на теплій основі, срібло-шампань на холодній;
Galaxy — за каталогом Bambu зсунутий відтінок (Purple → бірюзово-блакитний шимер).
Metal — рівний «анодований» сатин без іскор. Glow удень — блідий, просвічує найсильніше з
непрозорих. Немає: світіння в темряві (сцена денна), крупніших лусочок Panchroma Galaxy,
інших кольорів Wood (придатних фото мало).

## Прозорі: PLA / PETG Translucent

| Ознака | Фото / графік | Рендер |
|---|---|---|
| Колір за кількістю стінок (графік Bambu «Wall Loops», 1→4): Blue | `#9EDCFF` … `#1342D7` | `#A0C4EC` … `#284FC5` |
| Orange, 4 стінки | `#FD4B01` | `#FF5627` |
| Контраст напису крізь пластину 1 / 2 / 3 мм | 0.47 / 0.49 / 0.39 | 0.29 / 0.26 / 0.16 |
| Кишеня зразка FilamentColors 1.2 мм, Light Blue | `#B0DDFF` | ≈ `#B0DDFF` |

Каталожний колір прозорого — колір товстого шару (4 стінки). Шлях нелінійний: одна стінка —
0.12 густини чотирьох на графіку (межі валиків розсіюють, частина світла проходить без
кольору). «Матове скло» — від порожнин між валиками й межами треків (CNC Kitchen 2022;
Vochozka et al. 2024): при > 100 % потоку й 0 % обдуву друк майже скляний. Спрощено: одна
каламуть на матеріал, без залежності від потоку й висоти шару. Немає: каустик, заломлення
крізь товстий об’єм; контраст крізь пластину нижчий за фото (у рендері відбиття стельової
панелі студії).

## Інженерні: CF, GF, ABS / ASA / PC, PA, PETG, TPU

| Ознака | Фото | Рендер |
|---|---|---|
| Чорний CF: куб, грань до світла / від світла | PPA-CF 57 / 25, PA12-CF 99 / 45 (2.2–2.4) | 71 / 26 (2.75) |
| Чорний CF, зразок згори (FilamentColors) | PETG-CF 29, PLA-CF 35, PET-CF 61, PAHT-CF 64 | 75 (Basic Black на стенді — 46) |
| CF: p95/p5 деталі | 2.9 (PET-CF), 4.3 (PPA-CF) | 8.6 (середнє плиток), куб 4.3 |
| ABS-GF: p95/p5 | 6.3 | — |
| PETG HF Black проти PLA Basic Black, те саме світло | 28 проти 33 (темніший, хоча блищить) | — |
| TPU 95A HF Black | 29–39, як Basic | правило Basic |
| Натуральний PA11 | сітка заповнення видно крізь шестерню | не показується |

CF — графіт, не чорний: волокна дають м’який сірий розсіяний полиск (PA12-CF — «анодований»
сатин, PPA-CF — оксамит зі світлими ребрами); окремих волокон на фото PLA-CF не видно, лише
рідкі світлі кінчики по контуру. Кольоровий CF насичений (PETG-CF Violet, PLA-CF Burgundy).
GF — зернистий мат зі світлою «сіллю» кінчиків волокон, вугільний. ABS / ASA — сатин,
матовіший за PLA (блоки нависань Prusa); фото саме ABS немає, виведено з ASA. Нейлон —
восковий: світло заходить у пластик, білий не «паперовий». Немає: сітки заповнення крізь
стінку нейлону й Glow (потрібен прохід товщини, +40 % кадру), фото кольорового GF і
чорного PA6-GF.

## Сусідні проєкти й статті

Повний огляд — `dist/prototypes/material-refs/prior-art/PRIOR-ART.md`.

**Дані:**

- [FilamentColors.xyz](https://filamentcolors.xyz) — стандартизовані зразки, колориметр
  CHNSpec DS-220 під світлом 95 CRI, Hex / CIE Lab / TD; код MIT, дані **CC BY 4.0**
  ([GitHub](https://github.com/itsthejoker/filamentcolors.xyz)). Звідси абсолютні тони чорного
  й білого (`material::color_rule`) і вирізки 30 px/мм.
- [Профілі філаментів Bambu Studio](https://github.com/bambulab/BambuStudio/tree/master/resources/profiles/BBL/filament)
  і [OrcaSlicer](https://github.com/OrcaSlicer/OrcaSlicer/tree/main/resources/profiles/BBL/filament)
  — назви й типи, за якими пресет вибирається з профілю.
- Сторінки продуктів Bambu Lab ([PLA Basic](https://us.store.bambulab.com/products/pla-basic-filament),
  [Matte](https://us.store.bambulab.com/products/pla-matte),
  [Silk+](https://us.store.bambulab.com/products/pla-silk-upgrade),
  [PLA-CF](https://us.store.bambulab.com/products/pla-cf),
  [PLA Translucent](https://us.store.bambulab.com/products/pla-translucent),
  [PETG Translucent](https://us.store.bambulab.com/products/petg-translucent)) — фото
  виробів і графік «Wall Loops».

**Статті:**

- Chermain X., Zanni C., Martínez J., Hugron P.-A., Lefebvre S. *Orientable Dense Cyclic
  Infill for Anisotropic Appearance Fabrication.* ACM TOG (SIGGRAPH) 2023,
  [10.1145/3592412](https://doi.org/10.1145/3592412),
  [сторінка проєкту](https://xavierchermain.github.io/fdm_aa/) — блиск FDM анізотропний
  уздовж траєкторії; звідси анізотропія вздовж лінії в Silk, Metal, ABS.
- Boc A. G. et al. *Anisotropic reflectance model for predictive rendering of FDM prints.*
  Магістерська робота, Любляна 2023, [RUL](https://hdl.handle.net/20.500.12556/RUL-152350).
- Ozdemir M. et al. *Speed-Modulated Ironing.* UIST 2024,
  [10.1145/3654777.3676456](https://doi.org/10.1145/3654777.3676456) — тон і блиск від
  швидкості прасування.
- Pranovich A. et al. *Digitizing the Appearance of 3D Printing Materials Using a
  Spectrophotometer.* Sensors 2024, [10.3390/s24217025](https://doi.org/10.3390/s24217025).
- Cheibas I. et al. *Light Distribution in 3D-Printed Thermoplastics.* 3D Printing and
  Additive Manufacturing 2023, [10.1089/3dp.2023.0050](https://doi.org/10.1089/3dp.2023.0050).
- Vochozka V. et al. *FFF 3D Printing Parameters Affecting the Translucency of PLA Parts.*
  Polymers 2024, [10.3390/polym16202862](https://doi.org/10.3390/polym16202862).
- Song T., Martinez J., Bedell A., Vennin N., Lefebvre S. *Colored fused filament
  fabrication.* ACM TOG 2019, [10.1145/3183793](https://doi.org/10.1145/3183793).
- CNC Kitchen, [Transparent FDM 3D prints are clearly stronger](https://www.cnckitchen.com/blog/transparent-fdm-3d-prints-are-clearly-stronger)
  (2022) — звідки «матове скло» прозорого друку.

**Сусідні рендери G-code:**

- [OrcaFS-NeotkoCM](https://github.com/sebsucmor-alt/OrcaFS-NeotkoCM) — форк Orca з RealColor
  (depth peeling, Beer–Lambert `10^(−d/TD)`) і Photo Mode з пресетами Matte / Metal / Silk;
  найближчий у реальному часі.
- [Printproof (3mf-to-glb)](https://github.com/SamiSalah221/3mf-to-glb) — sweep-меш валиків у
  браузері, реальні шари й шви, шейдер — звичайний glTF PBR.
- [Extrudio](https://extrudio.site) — хмарні рендери G-code у Blender Cycles (не реальний час).
- [VisiPrint](https://github.com/maxineAPS/VisiPrint) (CHI 2026) — прев’ю вигляду зі справжніх
  зразків матеріалу.
- [tinting-voxel](https://github.com/garnetlyx/tinting-voxel) — поканальний TD замість
  скалярного (для кольору прозорого це важливо).

## Чого бракує

- Фото в однаковому світлі для всіх сімейств (FilamentColors — лише плоскі зразки згори):
  відношення граней куба взято з випадкових фото деталей.
- Фото кольорового GF, чорного PA6-GF, саме ABS (лише ASA), Silk на циліндрі, чорного Silk,
  Wood інших кольорів, Glow у темряві.
- Вимірів блиску (GU) за сімействами: є лише для PLA залежно від висоти шару (53.9 GU при
  0.1 мм проти 25.3 при 0.3 мм, Coatings 2025).
- TD (пропускання) для непрозорих світлих кольорів, щоб моделювати просвічування тонких
  стінок білого й пастельного PLA.
