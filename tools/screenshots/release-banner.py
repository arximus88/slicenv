#!/usr/bin/env python3
"""Банер релізу 1600×900 зі справжніх знімків Slicenv: головний кадр + три вставки з підписами.

Запуск (Pillow, ImageMagick для іконки SVG; бажано oxipng):
  python3 -I tools/screenshots/release-banner.py <тека зі знімками> docs/releases/v0.1.8.png \
      --version 0.1.8 --tagline "Model library · Fully offline · Custom printers · Preset tools · Dual-color Silk"

У теці — PNG 1600×900 знятого вікна (tools/screenshots/headless.sh shot, шкіра GNOME, світла тема,
англійська мова, тимчасовий HOME — див. packaging/screenshots/README.md):
  home.png    головний кадр (типово «Home» з бічною панеллю моделі);
  inset1.png, inset2.png, inset3.png — кадри для вставок.
Ділянки вставок і підписи задає INSETS нижче: (файл, (x0, y0, x1, y1) у пікселях кадру, підпис).
Для наступного релізу — нові знімки, новий --tagline і, за потреби, нові ділянки й підписи.

Як знято 0.1.8 (нативна release-збірка, `SLICENV_SKIN=gnome`, хмара й LAN вимкнені, без фіктивного
принтера — інакше в кадрі «A1 · Printing 45%»):
  home   — «Home», бібліотека з моделей tools/screenshots/models.py, вибрано torus-knot;
  inset1 — Prepare, панель процесу, відкрите меню «⋯» пресету;
  inset2 — Preview → Photo, пресет Silk, «Two colors», нитка червона (#C12D1E) → друге — золото;
  inset3 — майстер першого запуску, крок «Network», «Fully offline» увімкнено.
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

# Головний кадр: масштаб і позиція (лівий верхній кут).
MAIN_SCALE = 0.6
MAIN_POS = (584, 40)

# Вставки в нижньому ряду: (файл, ділянка кадру, підпис). Кожна ділянка зводиться до INSET;
# ділянка 480×200 іде 1:1 (текст інтерфейсу найчіткіший), більша тих самих пропорцій — зменшується.
INSETS = [
    ('inset1.png', (1120, 331, 1600, 531), 'Preset menu: save as, duplicate, compare, JSON'),
    ('inset2.png', (600, 340, 1080, 540), 'Dual-color Silk in the Photo view'),
    ('inset3.png', (575, 196, 1235, 471), 'Fully offline mode, right in the setup wizard'),
]
INSET = (480, 200)
ROW_Y = 628
GAP = 32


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


def wrap(draw, text, fnt, width):
    lines, line = [], ''
    for word in text.split(' '):
        probe = f'{line} {word}'.strip()
        if draw.textlength(probe, font=fnt) <= width:
            line = probe
        else:
            lines.append(line)
            line = word
    return lines + [line]


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('shots')
    p.add_argument('out')
    p.add_argument('--version', required=True)
    p.add_argument('--tagline', required=True, help='можливості через « · »')
    a = p.parse_args()

    canvas = Image.new('RGBA', (W, H), BG + (255,))
    draw = ImageDraw.Draw(canvas)

    # Ліва колонка: іконка, назва з версією, список нового.
    left = 56
    canvas.alpha_composite(icon(88), (left, 52))
    draw.text((left, 168), 'Slicenv', font=font('IBMPlexSans-SemiBold.ttf', 60), fill=TEXT)
    draw.text((left, 240), a.version, font=font('IBMPlexSans-SemiBold.ttf', 60), fill=ACCENT)
    draw.text((left, 336), "What's new", font=font('IBMPlexSans-Medium.ttf', 20), fill=MUTED)
    item = font('IBMPlexSans-Regular.ttf', 26)
    y = 374
    for feature in (s.strip() for s in a.tagline.split('·')):
        draw.ellipse((left, y + 13, left + 8, y + 21), fill=ACCENT)
        draw.text((left + 22, y), feature, font=item, fill=TEXT)
        y += 44

    main_img = Image.open(os.path.join(a.shots, 'home.png')).convert('RGB')
    mw, mh = round(main_img.width * MAIN_SCALE), round(main_img.height * MAIN_SCALE)
    card(canvas, main_img.resize((mw, mh), Image.LANCZOS), MAIN_POS)

    caption = font('IBMPlexSans-Medium.ttf', 18)
    w, h = INSET
    x = (W - len(INSETS) * w - GAP * (len(INSETS) - 1)) // 2
    for name, box, text in INSETS:
        crop = Image.open(os.path.join(a.shots, name)).convert('RGB').crop(box)
        if crop.size != INSET:
            crop = crop.resize(INSET, Image.LANCZOS)
        card(canvas, crop, (x, ROW_Y), radius=8)
        lines = wrap(draw, text, caption, w)
        for i, line in enumerate(lines):
            draw.text((x + 2, ROW_Y + h + 12 + i * 24), line, font=caption, fill=MUTED)
        x += w + GAP

    os.makedirs(os.path.dirname(os.path.abspath(a.out)), exist_ok=True)
    canvas.convert('RGB').save(a.out, optimize=True)
    if shutil.which('oxipng'):
        subprocess.run(['oxipng', '-o', '4', '--strip', 'safe', '-q', a.out], check=True)
    else:
        subprocess.run(['magick', a.out, '-strip', '-define', 'png:compression-level=9', a.out], check=True)
    print(f'{a.out}: {os.path.getsize(a.out) // 1024} КБ')


if __name__ == '__main__':
    sys.exit(main())
