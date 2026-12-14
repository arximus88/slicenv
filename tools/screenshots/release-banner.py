#!/usr/bin/env python3
"""Банер релізу 1600×900 зі справжніх знімків Slicenv: головний кадр + три вставки з підписами.

Запуск (Pillow, ImageMagick для іконки SVG; бажано oxipng):
  python3 -I tools/screenshots/release-banner.py <тека зі знімками> docs/releases/v0.1.8.png \
      --version 0.1.8 --tagline "Model library · Fully offline · Custom printers · Preset tools · Dual-color Silk"

Композиція:
  ліва колонка — іконка, «Slicenv <версія>», список нового з --tagline і під ним вставка PHOTO;
  праворуч угорі — головний кадр MAIN (усе вікно, масштаб MAIN_SCALE);
  під головним кадром — ряд BOTTOM: вставки однакової висоти, ширина — за пропорціями ділянки.
Ділянки вставок — (x0, y0, x1, y1) у пікселях знімка. Межі ділянок — по краях панелей і елементів,
щоб на банері не було слів, обрізаних посередині; текст інтерфейсу — масштаб близько 1:1.

У теці — PNG знятого вікна (tools/screenshots/headless.sh shot, шкіра GNOME, світла тема, англійська,
тимчасовий HOME — див. packaging/screenshots/README.md):
  home.png         головний кадр, вікно 1280×720 (сесія `headless.sh start <тека> 1280x720`):
                   при меншому вікні інтерфейс на банері крупніший, а сітка бібліотеки — без порожнечі;
  photo.png        Preview → Photo, 1280×720;
  menu.png         Prepare, панель процесу, відкрите меню «⋯» пресету, 1280×720;
  network.png      майстер першого запуску, крок «Network», 1600×900.

Як знято 0.1.8 (нативна release-збірка, `SLICENV_SKIN=gnome`, хмара й LAN вимкнені, без фіктивного
принтера — інакше в кадрі «A1 · Printing 45%»; рушій — копія керованого OrcaSlicer 2.5.0 у тимчасовій
теці даних і `engines.json` у тимчасовому конфігу):
  home    — «Home», бібліотека з моделей tools/screenshots/models.py, вибрано torus-knot;
  photo   — octo-planter.stl нарізано, права панель схована, Photo, пресет Silk, «Two colors»:
            колір #E03699, другий #5CF5E6, камера між «Front» і «Left» (видно грані обох кольорів
            і внутрішні стінки). Другий колір — на гранях, повернутих до +X+Y (DUAL_AXIS у photo.wgsl),
            а вони завжди в тіні від основного світла: світлий колір туди, насичений — у перший;
  menu    — той самий проєкт до нарізки, клік по «⋯» праворуч від «Advanced»;
  network — крок «Network» майстра, «Fully offline» увімкнено.
Перемальовка в headless відстає на крок: після дії — ще одна дрібна дія (рух миші, Shift, Esc).
"""
import argparse
import os
import shutil
import subprocess
import sys
import tempfile

from PIL import Image, ImageDraw, ImageFilter, ImageFont

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', '..')
FONTS = os.path.join(ROOT, 'crates', 'app', 'assets', 'fonts')
ICON = os.path.join(ROOT, 'crates', 'app', 'assets', 'app', 'slicenv.svg')

W, H = 1600, 900
BG = (243, 244, 246)
TEXT = (24, 26, 30)
MUTED = (88, 94, 104)
ACCENT = (37, 99, 235)
MARGIN = 40

# Головний кадр: файл, масштаб, лівий верхній кут.
MAIN = ('home.png', 0.81, (523, 36))

# Вставка в лівій колонці під списком: файл, ділянка, ширина, підпис; низ — урівень із нижнім рядом.
PHOTO = ('photo.png', (650, 230, 1050, 600), 430, 'Dual-color Silk in the Photo view')

# Нижній ряд під головним кадром: однакова висота ROW_H, мінімальний проміжок GAP.
BOTTOM = [
    # Лише рамка меню «⋯»: воно відкривається поверх свого рядка кнопок (Save as… / Reset /
    # Advanced), тож ширша ділянка показала б напівприкриті слова.
    ('menu.png', (1028, 324, 1276, 511), 'Preset tools: compare, JSON'),
    ('network.png', (563, 112, 1247, 302), 'Fully offline mode, right in the setup wizard'),
]
ROW_H = 190
GAP = 24


def font(name, size):
    return ImageFont.truetype(os.path.join(FONTS, name), size)


def icon(size):
    with tempfile.TemporaryDirectory() as tmp:
        out = os.path.join(tmp, 'icon.png')
        subprocess.run(['magick', '-background', 'none', '-density', '600', ICON,
                        '-resize', f'{size}x{size}', out], check=True)
        return Image.open(out).convert('RGBA')


def card(canvas, img, pos, radius=10):
    """Знімок із заокругленими кутами, тонкою рамкою й м’якою тінню."""
    x, y = pos
    w, h = img.size
    shadow = Image.new('RGBA', (w + 60, h + 60), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle((30, 34, 30 + w, 34 + h), radius, fill=(0, 0, 0, 46))
    shadow = shadow.filter(ImageFilter.GaussianBlur(12))
    canvas.alpha_composite(shadow, (x - 30, y - 30))
    mask = Image.new('L', (w, h), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, w - 1, h - 1), radius, fill=255)
    canvas.paste(img.convert('RGBA'), (x, y), mask)
    ImageDraw.Draw(canvas).rounded_rectangle((x, y, x + w - 1, y + h - 1), radius,
                                             outline=(206, 210, 216), width=1)


def shot(shots, name, box=None):
    img = Image.open(os.path.join(shots, name)).convert('RGB')
    return img.crop(box) if box else img


def scaled(img, w=None, h=None):
    if w is None:
        w = round(img.width * h / img.height)
    if h is None:
        h = round(img.height * w / img.width)
    return img if img.size == (w, h) else img.resize((w, h), Image.LANCZOS)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('shots')
    p.add_argument('out')
    p.add_argument('--version', required=True)
    p.add_argument('--tagline', required=True, help='можливості через « · »')
    a = p.parse_args()

    canvas = Image.new('RGBA', (W, H), BG + (255,))
    draw = ImageDraw.Draw(canvas)
    caption = font('IBMPlexSans-Medium.ttf', 18)

    # Ліва колонка: іконка й назва в рядок, список нового.
    canvas.alpha_composite(icon(64), (MARGIN, 40))
    title = font('IBMPlexSans-SemiBold.ttf', 50)
    draw.text((MARGIN + 82, 38), 'Slicenv', font=title, fill=TEXT)
    draw.text((MARGIN + 82 + draw.textlength('Slicenv ', font=title), 38), a.version, font=title, fill=ACCENT)
    draw.text((MARGIN, 150), "What's new", font=font('IBMPlexSans-Medium.ttf', 20), fill=MUTED)
    item = font('IBMPlexSans-Regular.ttf', 26)
    y = 186
    for feature in (s.strip() for s in a.tagline.split('·')):
        draw.ellipse((MARGIN, y + 13, MARGIN + 8, y + 21), fill=ACCENT)
        draw.text((MARGIN + 22, y), feature, font=item, fill=TEXT)
        y += 42

    name, scale, pos = MAIN
    main_img = shot(a.shots, name)
    main_img = scaled(main_img, w=round(main_img.width * scale))
    card(canvas, main_img, pos)
    row_y = pos[1] + main_img.height + 30

    # Вставка «Фото» — низом урівень із нижнім рядом.
    name, box, w, text = PHOTO
    img = scaled(shot(a.shots, name, box), w=w)
    card(canvas, img, (MARGIN, row_y + ROW_H - img.height), radius=8)
    draw.text((MARGIN + 2, row_y + ROW_H + 12), text, font=caption, fill=MUTED)

    # Нижній ряд — на всю ширину головного кадру: крайні вставки по його краях, проміжки порівну.
    row = [(scaled(shot(a.shots, name, box), h=ROW_H), text) for name, box, text in BOTTOM]
    slots = [max(img.width, round(draw.textlength(text, font=caption))) for img, text in row]
    gap = (main_img.width - sum(slots)) / max(len(row) - 1, 1)
    if gap < GAP:
        sys.exit(f'нижній ряд не вміщується під головним кадром: проміжок {gap:.0f} px')
    x = pos[0]
    for (img, text), slot in zip(row, slots):
        card(canvas, img, (round(x), row_y), radius=8)
        draw.text((round(x) + 2, row_y + ROW_H + 12), text, font=caption, fill=MUTED)
        x += slot + gap

    os.makedirs(os.path.dirname(os.path.abspath(a.out)), exist_ok=True)
    canvas.convert('RGB').save(a.out, optimize=True)
    if shutil.which('oxipng'):
        subprocess.run(['oxipng', '-o', '4', '--strip', 'safe', '-q', a.out], check=True)
    else:
        subprocess.run(['magick', a.out, '-strip', '-define', 'png:compression-level=9', a.out], check=True)
    print(f'{a.out}: {os.path.getsize(a.out) // 1024} КБ')


if __name__ == '__main__':
    sys.exit(main())
