#!/usr/bin/env python3
"""Пакує бінарний STL у компактну вбудовану сітку (`crates/project/assets/*.mesh.zip`).

    python3 -I crates/project/tools/pack_mesh.py <вхід.stl> <вихід.mesh.zip>

Вершини зварюються, центруються (основа на z = 0, центр у (0, 0)) і квантуються до u16
на кожній осі (для 60 мм це крок < 1 мкм). Формат запису `mesh` в архіві, little-endian:
  "SNVM1", u32 вершин, u32 трикутників, f32×3 мінімум, f32×3 крок,
  u16 x[], u16 y[], u16 z[], потім індекси: zigzag-varint різниці з попереднім індексом.
Читає `project::primitives::unpack_mesh`.
"""
import struct
import sys
import zipfile


def main(src, dst):
    data = open(src, "rb").read()
    (count,) = struct.unpack_from("<I", data, 80)
    assert len(data) == 84 + count * 50, "очікується бінарний STL"
    raw = [struct.unpack_from("<9f", data, 84 + i * 50 + 12) for i in range(count)]
    lo = [min(min(t[a], t[a + 3], t[a + 6]) for t in raw) for a in range(3)]
    hi = [max(max(t[a], t[a + 3], t[a + 6]) for t in raw) for a in range(3)]
    step = [(hi[a] - lo[a]) / 65535.0 for a in range(3)]
    index, verts, tris = {}, [], []
    for t in raw:
        tri = []
        for k in range(3):
            q = tuple(round((t[k * 3 + a] - lo[a]) / step[a]) for a in range(3))
            i = index.get(q)
            if i is None:
                i = index[q] = len(verts)
                verts.append(q)
            tri.append(i)
        if len(set(tri)) == 3:
            tris.append(tri)
    # Основа на z = 0, центр габариту в (0, 0).
    origin = [-(hi[0] - lo[0]) / 2.0, -(hi[1] - lo[1]) / 2.0, 0.0]
    out = bytearray(b"SNVM1")
    out += struct.pack("<II", len(verts), len(tris))
    out += struct.pack("<3f", *origin) + struct.pack("<3f", *step)
    for a in range(3):
        out += struct.pack(f"<{len(verts)}H", *(v[a] for v in verts))
    prev = 0
    for tri in tris:
        for i in tri:
            d = i - prev
            prev = i
            z = (d << 1) ^ (d >> 63)
            while z >= 0x80:
                out.append((z & 0x7F) | 0x80)
                z >>= 7
            out.append(z)
    info = zipfile.ZipInfo("mesh", date_time=(1980, 1, 1, 0, 0, 0))
    info.compress_type = zipfile.ZIP_DEFLATED
    with zipfile.ZipFile(dst, "w") as z:
        z.writestr(info, bytes(out), compresslevel=9)
    print(f"{len(verts)} вершин, {len(tris)} трикутників, {len(out)} → архів", file=sys.stderr)


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
