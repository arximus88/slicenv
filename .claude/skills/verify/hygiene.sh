#!/usr/bin/env bash
# Крейти без GUI не тягнуть wgpu/GPUI. Спільне для verify.sh і job headless у ci.yml.
# Збій cargo tree або відповідь без самого крейта — теж помилка: інакше «нічого не знайдено»
# означало б «чисто». Використання: bash .claude/skills/verify/hygiene.sh
set -u
cd "$(git rev-parse --show-toplevel)" || exit 1

bad=0
for crate in paths project settings slicer gcode geometry mcp cloud lan moonraker prints; do
  if ! tree=$(cargo tree --locked -p "$crate" -e normal --prefix none); then
    echo "$crate: cargo tree не спрацював, залежності не перевірено" >&2; bad=1
  elif ! grep -q "^$crate v" <<<"$tree"; then
    echo "$crate: cargo tree не показав самого крейта, залежності не перевірено" >&2; bad=1
  elif grep -E '^(wgpu|gpui|gpui_[a-z_]+|gpui-component) ' <<<"$tree"; then
    echo "$crate тягне wgpu/GPUI" >&2; bad=1
  fi
done
[ $bad = 0 ] && echo "Крейти без GUI не тягнуть wgpu/GPUI."
exit $bad
