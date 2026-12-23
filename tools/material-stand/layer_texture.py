#!/usr/bin/env python3
"""Фактура шарів на гладкій грані вази каталогу: фото проти рендера.

python3 -I layer_texture.py фото:<файл>… рендер:<файл>…

Обидва зводяться до 325 px (вирізки фото магазину). V — СКВ (рівні sRGB) високих частот по
вертикалі після усереднення 9 px по горизонталі: лінії шарів тривалі вбік, зерно — ні.
H — те саме, повернуте на 90°: шум стиснення й залишок світлотіні. Амплітуда — √(V² − H²),
% — від яскравості грані; ac — автокореляція сусідніх рядків (≤ 0 — шари незалежні).
"""
import sys

import numpy as np
from PIL import Image

SIZE = 325
# Прямокутники на середній грані, поза ребрами: ваза на фото повернута інакше, ніж наша.
FACES = {
    "фото": [(168, 116, 232, 142), (150, 147, 200, 172), (135, 178, 168, 208)],
    "рендер": [(132, 112, 218, 142), (132, 147, 200, 170), (128, 175, 165, 200)],
}
PAD = 8


def high_pass(a):
    k = np.exp(-0.5 * (np.arange(-PAD, PAD + 1) / 2.5) ** 2)
    k /= k.sum()
    for _ in range(2):
        p = np.pad(a, ((PAD, PAD), (0, 0)), "reflect")
        a = a - np.stack([np.convolve(p[:, i], k, "valid") for i in range(a.shape[1])], 1)
    return a


def lines(a, n=9):
    a = high_pass(a)[PAD:-PAD, PAD:-PAD]
    c = np.cumsum(np.pad(a, ((0, 0), (1, 0))), 1)
    return (c[:, n:] - c[:, :-n]) / n


print(f"{'':32}{'V':>6}{'H':>6}{'ампл':>6}{'%':>6}{'ac':>7}")
for arg in sys.argv[1:]:
    kind, path = arg.split(":", 1)
    img = np.asarray(Image.open(path).convert("L").resize((SIZE, SIZE), Image.BOX), float)
    rows = []
    for x0, y0, x1, y1 in FACES[kind]:
        g = img[y0 - PAD : y1 + PAD, x0 - PAD : x1 + PAD]
        v, h = lines(g), lines(g.T)
        rows.append([(v * v).mean(), (h * h).mean(), img[y0:y1, x0:x1].mean(), (v[:-1] * v[1:]).mean() / (v * v).mean()])
    v, h, mean, ac = np.mean(rows, 0)
    amp = max(v - h, 0) ** 0.5
    print(f"{kind + ' ' + path[-24:]:32}{v**.5:6.2f}{h**.5:6.2f}{amp:6.2f}{100 * amp / mean:6.2f}{ac:+7.2f}")
