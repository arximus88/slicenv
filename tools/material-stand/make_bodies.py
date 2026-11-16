#!/usr/bin/env python3
"""Пробні тіла стенда матеріалів «Фото» (docs/PHOTO-MODE.md, «Стенд матеріалів»).

    python3 -I tools/material-stand/make_bodies.py <тека>

Пише двійкові STL (мм, Z — угору, низ на z = 0). Лише стандартна бібліотека. Кожне тіло —
одна або кілька замкнених оболонок; накладені оболонки (рельєф поверх плити) рушій
об’єднує під час нарізки. Список тіл і що кожне перевіряє — BODIES унизу й README.md.
"""

import math
import struct
import sys
from pathlib import Path


class Mesh:
    def __init__(self):
        self.tris = []

    def tri(self, a, b, c):
        self.tris.append((a, b, c))

    def extend(self, other):
        self.tris.extend(other.tris)
        return self

    def volume(self):
        v = 0.0
        for a, b, c in self.tris:
            v += (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                  + a[2] * (b[0] * c[1] - b[1] * c[0])) / 6.0
        return v

    def write(self, path):
        with open(path, "wb") as f:
            f.write(b"slicenv material stand".ljust(80, b" "))
            f.write(struct.pack("<I", len(self.tris)))
            for a, b, c in self.tris:
                u = [b[i] - a[i] for i in range(3)]
                w = [c[i] - a[i] for i in range(3)]
                n = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]]
                ln = math.sqrt(sum(x * x for x in n)) or 1.0
                f.write(struct.pack("<12fH", *(x / ln for x in n), *a, *b, *c, 0))


def loft(rings):
    """Оболонка між кільцями [(z, [(x, y), …])] знизу вгору; кожне кільце — проти
    годинникової стрілки згори, однакова кількість вершин. Низ і верх закриті віялом із
    центроїда (контури зіркові відносно нього)."""
    m = Mesh()
    pts = [[(x, y, z) for x, y in ring] for z, ring in rings]
    n = len(pts[0])
    for lo, hi in zip(pts, pts[1:]):
        for j in range(n):
            k = (j + 1) % n
            m.tri(lo[j], lo[k], hi[k])
            m.tri(lo[j], hi[k], hi[j])
    for ring, up in ((pts[0], False), (pts[-1], True)):
        c = (sum(p[0] for p in ring) / n, sum(p[1] for p in ring) / n, ring[0][2])
        for j in range(n):
            k = (j + 1) % n
            if up:
                m.tri(c, ring[j], ring[k])
            else:
                m.tri(c, ring[k], ring[j])
    assert m.volume() > 0, "оболонка вивернута"
    return m


def circle(cx, cy, r, n):
    return [(cx + r * math.cos(2 * math.pi * i / n), cy + r * math.sin(2 * math.pi * i / n)) for i in range(n)]


def box(x0, y0, z0, x1, y1, z1):
    rect = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
    return loft([(z0, rect), (z1, rect)])


def revolve(profile, n=128, cx=0.0, cy=0.0):
    """Тіло обертання: profile — [(r, z)] знизу вгору."""
    return loft([(z, circle(cx, cy, max(r, 0.05), n)) for r, z in profile])


def sphere():
    # Куля r 12 мм, зрізана знизу на 2 мм (стоїть на столі без підтримок) і на маківці.
    r, cz = 12.0, 10.0
    prof = []
    for i in range(61):
        z = -0.0 + (2 * r - 2.0 - 0.15) * i / 60
        dz = z - cz
        prof.append((math.sqrt(max(r * r - dz * dz, 0.0)), z))
    return revolve(prof)


def cylinder():
    return revolve([(10.0, 0.0), (10.0, 25.0)])


def chamfer_cube():
    # Куб 22 мм із фасками 3 мм на вертикальних і верхніх ребрах (опукла призма).
    s, c, h = 11.0, 3.0, 22.0

    def octa(inset):
        a, b = s - inset, s - c - inset
        return [(a, -b), (a, b), (b, a), (-b, a), (-a, b), (-a, -b), (-b, -a), (b, -a)]

    return loft([(0.0, octa(0.0)), (h - c, octa(0.0)), (h, octa(c))])


def slopes():
    # Три клини поруч уздовж X: верхня грань під 30°, 45° і 60° до столу, похилом до −Y.
    m = Mesh()
    x = 0.0
    for deg in (30, 45, 60):
        h = 16.0
        depth = h / math.tan(math.radians(deg))
        w = 12.0
        rings = []
        for i in range(2):
            z = h * i if i == 0 else h
            y0 = -depth if i == 0 else -0.25
            rings.append((z, [(x, y0), (x + w, y0), (x + w, 0.0), (x, 0.0)]))
        m.extend(loft(rings))
        x += w + 4.0
    return m


def overhang():
    # Ніжка r 6, конус 45° до r 16 (нависання), полиця 3 мм.
    return revolve([(6.0, 0.0), (6.0, 10.0), (16.0, 20.0), (16.0, 23.0)])


def wedge():
    # Стінка змінної товщини: 0.4 мм ліворуч → 4 мм праворуч, довжина 40, висота 20.
    pts = [(0.0, -0.2), (40.0, -2.0), (40.0, 2.0), (0.0, 0.2)]
    return loft([(0.0, pts), (20.0, pts)])


def cube18():
    # Однакові коробочки: нарізаються з 1 / 2 / 4 стінками (slice.sh).
    return box(-9, -9, 0, 9, 9, 18)


def vase():
    # Скручена ваза з шістьма пелюстками (як ваза Bambu PLA Basic) — режим вази, одна стінка.
    rings = []
    for i in range(81):
        z = 32.0 * i / 80
        t = z / 32.0
        bulge = 10.0 + 4.5 * math.sin(math.pi * min(t * 1.1, 1.0))
        twist = 1.2 * t
        ring = []
        for k in range(180):
            a = 2 * math.pi * k / 180
            r = bulge + 1.6 * math.cos(6 * (a - twist))
            ring.append((r * math.cos(a), r * math.sin(a)))
        rings.append((z, ring))
    return loft(rings)


FONT = {
    "S": ["01111", "10000", "10000", "01110", "00001", "00001", "11110"],
    "L": ["10000", "10000", "10000", "10000", "10000", "10000", "11111"],
    "I": ["11111", "00100", "00100", "00100", "00100", "00100", "11111"],
    "C": ["01111", "10000", "10000", "10000", "10000", "10000", "01111"],
    "E": ["11111", "10000", "10000", "11110", "10000", "10000", "11111"],
    "N": ["10001", "11001", "10101", "10011", "10001", "10001", "10001"],
    "V": ["10001", "10001", "10001", "10001", "01010", "01010", "00100"],
}


def relief():
    # Плита 44×22×3 з дрібним рельєфом: напис піксельним шрифтом (піксель 0.8 мм, 0.6 мм
    # заввишки) і ряд ребер 0.5 / 1 / 2 мм завширшки.
    m = box(0, 0, 0, 44, 22, 3)
    px = 0.8
    x = 2.0
    for ch in "SLICENV":
        rows = FONT[ch]
        for r, row in enumerate(rows):
            for c, bit in enumerate(row):
                if bit == "1":
                    x0 = x + c * px
                    y0 = 20.0 - (r + 1) * px
                    m.extend(box(x0, y0, 2.95, x0 + px, y0 + px, 3.6))
        x += 6 * px
    for i, w in enumerate((0.5, 0.5, 1.0, 1.0, 2.0, 2.0)):
        x0 = 3.0 + i * 6.5
        m.extend(box(x0, 2.0, 2.95, x0 + w, 9.0, 3.0 + 0.4 + 0.2 * i))
    return m


def tower():
    # Вежа 14×14×30 з вікнами-нішами 2×3 мм завглибшки 1 мм (об’єм через западини): ядро,
    # поверхи й простінки поверх нього.
    m = box(-6, -6, 0, 6, 6, 30)
    m.extend(box(-7, -7, 0, 7, 7, 2.0))
    for f in range(6):
        z = 2.0 + f * 4.5 + 3.0
        m.extend(box(-7, -7, z, 7, 7, z + 1.5))
    for i in range(5):
        u = -7 + i * 3.25
        for x0, y0, x1, y1 in ((u, -7, u + 1.0, -6), (u, 6, u + 1.0, 7), (-7, u, -6, u + 1.0), (6, u, 7, u + 1.0)):
            m.extend(box(x0, y0, 0, x1, y1, 30.0))
    m.extend(box(-7, -7, 29.0, 7, 7, 30.0))
    return m


def swatch():
    # Зразок як у FilamentColors: плита 75×20, ліва частина суцільна 3 мм, праворуч три
    # кишені-сходинки 1.6 / 1.0 / 0.6 мм у рамці 3 мм.
    m = box(0, 0, 0, 75, 20, 0.6)
    m.extend(box(0, 0, 0, 25, 20, 3.0))
    m.extend(box(25, 0, 0, 75, 1.6, 3.0))
    m.extend(box(25, 18.4, 0, 75, 20, 3.0))
    m.extend(box(73.4, 0, 0, 75, 20, 3.0))
    for i, (t, x0) in enumerate(((1.6, 25.0), (1.0, 41.5), (0.6, 58.0))):
        m.extend(box(x0, 1.0, 0, x0 + 15.4, 19.0, t))
        if i:
            m.extend(box(x0 - 0.6, 1.0, 0, x0 + 0.6, 19.0, 3.0))
    return m


BODIES = {
    "sphere": sphere,
    "cylinder": cylinder,
    "cube": chamfer_cube,
    "slopes": slopes,
    "overhang": overhang,
    "wedge": wedge,
    "box": cube18,
    "vase": vase,
    "relief": relief,
    "tower": tower,
    "swatch": swatch,
}


def main():
    out = Path(sys.argv[1] if len(sys.argv) > 1 else "material-stand-stl")
    out.mkdir(parents=True, exist_ok=True)
    for name, make in BODIES.items():
        mesh = make()
        mesh.write(out / f"{name}.stl")
        print(f"{name}.stl\t{len(mesh.tris)} трикутників\t{mesh.volume() / 1000:.1f} см³")


if __name__ == "__main__":
    main()
