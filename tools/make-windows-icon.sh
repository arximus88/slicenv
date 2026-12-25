#!/usr/bin/env bash
# slicenv.svg (+ slicenv-small.svg до 32 px) → slicenv.ico (16…256 px) для ресурсів slicenv.exe / slicenv-mcp.exe і Inno Setup.
# Готовий .ico лежить у репозиторії, тож збірка цих інструментів не потребує; запускати
# лише після зміни SVG. Потрібні rsvg-convert (librsvg) і ImageMagick 7 (`magick`).
# У SVG навколо малюнка поле 16 з 256 (12,5 % на обидва боки): його чекають Linux і macOS. На панелі
# завдань Windows сусідні іконки займають клітинку цілком, тож тут полотно обрізано до малюнка —
# і краї плитки збігаються з межами пікселів на кожному розмірі.
# Кожен розмір рендериться з SVG окремо (без масштабування растру), 256 px — PNG усередині ICO.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
svg=$root/crates/app/assets/app/slicenv.svg
small=$root/crates/app/assets/app/slicenv-small.svg
ico=$root/crates/app/assets/app/slicenv.ico
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
pngs=()
for size in 16 20 24 32 40 48 64 256; do
    src=$svg; ((size <= 32)) && src=$small
    sed 's/viewBox="0 0 256 256" width="256" height="256"/viewBox="16 16 224 224" width="224" height="224"/' "$src" >"$tmp/tile.svg"
    grep -q 'viewBox="16 16 224 224"' "$tmp/tile.svg" || { echo "$src: інше полотно, перевірте обрізання" >&2; exit 1; }
    rsvg-convert --width "$size" --height "$size" --keep-aspect-ratio "$tmp/tile.svg" -o "$tmp/$size.png"
    pngs+=("$tmp/$size.png")
done
# 16…64 — BMP-записи (так їх читає будь-який завантажувач), 256 — PNG як є (Vista+).
# -define icon:auto-resize не вживаємо: він перемасштабував би один растр.
magick "${pngs[@]:0:7}" "$tmp/small.ico"
python3 -I - "$tmp/small.ico" "$tmp/256.png" "$ico" <<'PY'
import struct, sys
small, png, out = (open(sys.argv[1], "rb").read(), open(sys.argv[2], "rb").read(), sys.argv[3])
count = struct.unpack_from("<HHH", small)[2]
entries = []
for i in range(count):
    w, h, colors, _, planes, bits, size, offset = struct.unpack_from("<BBBBHHII", small, 6 + 16 * i)
    entries.append((w, h, colors, planes, bits, small[offset:offset + size]))
entries.append((0, 0, 0, 1, 32, png))  # 0 у каталозі ICO означає 256
offset = 6 + 16 * len(entries)
head, body = struct.pack("<HHH", 0, 1, len(entries)), b""
for w, h, colors, planes, bits, data in entries:
    head += struct.pack("<BBBBHHII", w, h, colors, 0, planes, bits, len(data), offset)
    offset += len(data)
    body += data
open(out, "wb").write(head + body)
PY
magick identify "$ico"
