#!/usr/bin/env bash
# Аркуші стенда матеріалів з плиток `material_stand` (ImageMagick `magick montage`).
#
#   bash tools/material-stand/sheets.sh <тека стенда> <tag> [пресет…]
#
# Для кожного пресета: <tag>-<пресет>-grid.png (тіла × ракурси) і, якщо є плитки
# кольорів, <tag>-<пресет>-colors.png; сцени прозорих (`--clear`) — <tag>-<пресет>-clear.png;
# пари фото/рендер — <tag>-refs.png; ракурси власника — <tag>-owner.png; зведення чисел —
# <tag>-summary.png.
set -euo pipefail
DIR=$1
TAG=$2
shift 2
SRC=$DIR/$TAG
SHEETS=$DIR/sheets
mkdir -p "$SHEETS"
VIEWS=(top side three close grazing back)
presets=("$@")
[ ${#presets[@]} -gt 0 ] || mapfile -t presets < <(find "$SRC" -mindepth 1 -maxdepth 1 -type d ! -name refs ! -name owner ! -name clear -printf '%f\n' | sort)
FONT=(-font DejaVu-Sans -pointsize 13)
for p in "${presets[@]}"; do
    d=$SRC/$p
    [ -d "$d" ] || continue
    bodies=$(find "$d" -name '*-top.png' -printf '%f\n' | sed 's/-top\.png$//' | sort)
    if [ -n "$bodies" ]; then
        files=()
        for b in $bodies; do
            for v in "${VIEWS[@]}"; do
                [ -f "$d/$b-$v.png" ] && files+=(-label "$b · $v" "$d/$b-$v.png")
            done
        done
        magick montage "${FONT[@]}" "${files[@]}" -tile 6x -geometry 320x240+3+3 \
            -title "$TAG · $p" "$SHEETS/$TAG-$p-grid.png"
    fi
    if compgen -G "$d/color-*.png" >/dev/null; then
        files=()
        for f in "$d"/color-*.png; do
            n=$(basename "$f" .png)
            files+=(-label "${n#color-}" "$f")
        done
        magick montage "${FONT[@]}" "${files[@]}" -tile 8x -geometry 240x180+3+3 \
            -title "$TAG · $p · кольори каталогу" "$SHEETS/$TAG-$p-colors.png"
    fi
done
# Сцени прозорих (`--clear`): пластини, коробки, циліндри «Wall Loops», плити 1/2/3 мм.
for d in "$SRC"/clear/*/; do
    [ -d "$d" ] || continue
    p=$(basename "$d")
    files=()
    for f in "$d"*.png; do files+=(-label "$(basename "$f" .png)" "$f"); done
    magick montage "${FONT[@]}" "${files[@]}" -tile 6x -geometry 320x240+3+3 \
        -title "$TAG · $p · крізь прозоре" "$SHEETS/$TAG-$p-clear.png"
done
if compgen -G "$SRC/refs/*.png" >/dev/null; then
    magick montage "${FONT[@]}" "$SRC"/refs/*.png -tile 1x -geometry +0+6 -title "$TAG · фото (ліворуч) — рендер (праворуч)" "$SHEETS/$TAG-refs.png"
fi
if compgen -G "$SRC/owner/*.png" >/dev/null; then
    files=()
    for f in "$SRC"/owner/*.png; do files+=(-label "$(basename "$f" .png)" "$f"); done
    magick montage "${FONT[@]}" "${files[@]}" -tile 2x -geometry 640x480+3+3 -title "$TAG · моделі власника" "$SHEETS/$TAG-owner.png"
fi
if [ -f "$DIR/summary-$TAG.tsv" ]; then
    column -t -s $'\t' "$DIR/summary-$TAG.tsv" >"$DIR/summary-$TAG.txt"
    magick -background white -fill black -font DejaVu-Sans-Mono -pointsize 14 \
        label:@"$DIR/summary-$TAG.txt" -bordercolor white -border 12 "$SHEETS/$TAG-summary.png"
fi
echo "аркуші: $SHEETS"
