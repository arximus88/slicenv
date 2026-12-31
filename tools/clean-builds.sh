#!/usr/bin/env bash
# Тримає проміжну збірку cargo в межах ліміту. Cargo не видаляє файлів старих ревізій, тож
# спільний build-dir росте з кожною зміною коду.
# Використання: bash tools/clean-builds.sh [--force]
#   SLICENV_BUILD_LIMIT_GB=20   ліміт, понад який починається чистка
#   --force                     чистити незалежно від розміру
# Спершу видаляє збірку крейтів Slicenv (вона збирається за хвилини), і лише коли цього
# замало — усе разом із залежностями. Поки працює будь-який cargo, нічого не робить.
set -u
cd "$(git rev-parse --show-toplevel)" || exit 1
limit=${SLICENV_BUILD_LIMIT_GB:-20} force=0
[ "${1:-}" = --force ] && force=1

meta=$(cargo metadata --no-deps --offline --format-version 1 2>/dev/null) || { echo "збірка: cargo metadata не відповів, чистку пропущено"; exit 0; }
{ read -r dir; read -r crates; } < <(python3 -I -c '
import json, sys
d = json.load(sys.stdin)
print(d.get("build_directory") or d["target_directory"])
print(*[p["name"] for p in d["packages"]])' <<<"$meta")

# Видаляти лише теку, яку справді створив cargo.
[ -n "$dir" ] && [ -d "$dir" ] && [ -f "$dir/CACHEDIR.TAG" ] || exit 0
size() { du -xsm "$dir" 2>/dev/null | cut -f1; }

before=$(size)
if [ $force = 0 ] && [ "$before" -le $((limit * 1024)) ]; then
  echo "збірка: $((before / 1024)) ГБ із $limit — $dir"; exit 0
fi
if pgrep -x cargo >/dev/null || pgrep -x rustc >/dev/null; then
  echo "збірка: $((before / 1024)) ГБ понад ліміт, але зараз працює cargo — чистку пропущено"; exit 0
fi
# Бінарник чи тест, запущений із цієї теки, теж означає, що нею користуються.
for exe in /proc/[0-9]*/exe; do
  case $(readlink "$exe" 2>/dev/null) in
    "$dir"/*) echo "збірка: з $dir запущено програму — чистку пропущено"; exit 0 ;;
  esac
done

for profile in "$dir"/*/; do
  rm -rf "${profile}incremental"
  for crate in $crates; do rm -rf "${profile}build/$crate"; done
done
after=$(size)
if [ "$after" -gt $((limit * 1024)) ]; then
  for profile in "$dir"/*/; do rm -rf "${profile}build" "${profile}deps" "${profile}.fingerprint"; done
  after=$(size)
fi
echo "збірка: було $((before / 1024)) ГБ, стало $((after / 1024)) ГБ — $dir"
