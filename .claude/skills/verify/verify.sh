#!/usr/bin/env bash
# Повна перевірка Slicenv перед комітом або злиттям: переклади, clippy як у CI,
# тести workspace з тимчасовим HOME/XDG, воркер relay/. Вихід 0 — усе пройшло, 1 — щось упало.
# Використання: bash .claude/skills/verify/verify.sh [--no-clippy] [--no-tests] [--relay] [--cargo]
#   --cargo    тести збирає звичайний cargo, навіть якщо встановлено forge; обов’язково перед релізом
#   --relay    перевірити воркер, навіть якщо relay/ не змінено (без прапорця — лише коли змінено)
#   SLICENV_REQUIRE_GPU=0    дозволити GPU-тестам пропуск на машині з відеокартою
set -u
cd "$(git rev-parse --show-toplevel)" || exit 1

run_clippy=1 run_tests=1 run_relay=0 use_forge=1
# Менше виконаних тестів — ознака, що запустився не весь workspace (30.12.2026 їх 1383).
MIN_TESTS=1000
for arg in "$@"; do
  case $arg in
    --no-clippy) run_clippy=0 ;;
    --no-tests) run_tests=0 ;;
    --relay) run_relay=1 ;;
    --cargo) use_forge=0 ;;
    *) echo "невідомий аргумент: $arg" >&2; exit 2 ;;
  esac
done

LOG=$(mktemp -d -t slicenv-verify.XXXXXX)
# Справжні шляхи тулчейну — ДО підміни HOME, інакше cargo/rustup шукатимуть у тимчасовій теці.
REAL_HOME=$HOME
RUSTUP=${RUSTUP_HOME:-$REAL_HOME/.rustup}
CARGO_H=${CARGO_HOME:-$REAL_HOME/.cargo}
declare -A result
status=0

step() {
  local name=$1; shift
  echo "==> $name (лог: $LOG/$name.log)"
  if "$@" >"$LOG/$name.log" 2>&1; then
    result[$name]=passed
  else
    result[$name]=failed; status=1
    tail -40 "$LOG/$name.log"
  fi
}

# Версія CI — з rust-toolchain.toml; rustup бере її сама, розбіжність — лише при перевизначенні
# (RUSTUP_TOOLCHAIN, `cargo +…`, rustc не від rustup).
ci=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
rust=$(rustc --version 2>/dev/null)
case $rust in
  "rustc $ci "*) ;;
  *) echo "увага: $rust, а CI — $ci; інша версія може дати інші лінти clippy" ;;
esac

step translations python3 -I crates/app/tools/check_translations.py

# Той самий скрипт, що й у job headless.
step hygiene bash .claude/skills/verify/hygiene.sh

if [ $run_clippy = 1 ]; then
  # Той самий список дозволів, що й CLIPPY_ALLOW у CI.
  allow=()
  for lint in $(grep -oE 'clippy::[a-z_]+' .github/workflows/ci.yml | sort -u); do
    allow+=(-A "$lint")
  done
  step clippy cargo clippy --locked --workspace --all-targets -- -D warnings "${allow[@]}"
fi

if [ $run_tests = 1 ]; then
  # Є відеокарта — пропуск GPU-тестів («SKIP», який cargo test ховає) стає провалом.
  if [ -z "${SLICENV_REQUIRE_GPU:-}" ] && compgen -G '/dev/dri/renderD*' >/dev/null; then
    export SLICENV_REQUIRE_GPU=1
    echo "    GPU-тести обов’язкові; дозволити пропуск — SLICENV_REQUIRE_GPU=0"
  fi
  # forge (github.com/0xtlt/forge) збирає тести швидше й ділить кеш між worktree. Необов’язковий:
  # немає його або плагіна для цієї версії Rust — збирає cargo. Пакети й реліз — завжди cargo.
  build=(cargo)
  FORGE=${FORGE_HOME:-$REAL_HOME/.forge}
  if [ $use_forge = 1 ] && [ -x "$FORGE/bin/forge" ] \
    && "$FORGE/bin/forge" doctor 2>/dev/null | grep -q "^pass  toolchain  $ci "; then
    export FORGE_HOME=$FORGE
    build=(env "CARGO_BUILD_BUILD_DIR=${CARGO_BUILD_BUILD_DIR:-$REAL_HOME/.cache/cargo-build/slicenv-forge}" "$FORGE/bin/forge")
  fi
  echo "    тести збирає ${build[-1]##*/}"
  T=$(mktemp -d -t slicenv-home.XXXXXX)
  step tests env HOME="$T" XDG_CONFIG_HOME="$T/c" XDG_DATA_HOME="$T/d" \
    XDG_CACHE_HOME="$T/k" XDG_STATE_HOME="$T/s" \
    RUSTUP_HOME="$RUSTUP" CARGO_HOME="$CARGO_H" \
    "${build[@]}" test --locked --workspace
  read -r passed failed ignored < <(grep '^test result' "$LOG/tests.log" | awk '{p+=$4; f+=$6; i+=$8} END {print p+0, f+0, i+0}')
  echo "    тестів: passed $passed, failed $failed, ignored $ignored"
  if [ "${result[tests]}" = passed ] && [ "$passed" -lt $MIN_TESTS ]; then
    echo "    виконано лише $passed тестів, очікувалося щонайменше $MIN_TESTS"
    result[tests]=failed; status=1
  fi
  rm -rf "$T"

  # Воркер перевіряється, коли гілка змінила relay/ від спільного з main коміту (разом із незакоміченим).
  # Немає main — порівняти ні з чим, тож перевіряється теж.
  base=$(git merge-base HEAD main 2>/dev/null || git merge-base HEAD origin/main 2>/dev/null)
  if [ -z "$base" ] || ! git diff --quiet "$base" -- relay || [ -n "$(git status --porcelain -- relay)" ]; then
    run_relay=1
  fi
fi

relay() {
  (cd relay && bun install --frozen-lockfile && bun run check && bun test)
}
if [ $run_relay = 1 ]; then step relay relay; else echo "==> relay: пропущено, relay/ не змінено (--relay — перевірити)"; fi

# Стара збірка сама не зникає; понад ліміт — прибрати (на результат перевірки не впливає).
bash tools/clean-builds.sh || true
if [ -d "$REAL_HOME/.cache/cargo-build/slicenv-forge" ]; then
  CARGO_BUILD_BUILD_DIR=$REAL_HOME/.cache/cargo-build/slicenv-forge bash tools/clean-builds.sh || true
fi

echo
echo "Підсумок:"
for name in translations hygiene clippy tests relay; do
  [ -n "${result[$name]:-}" ] && printf '  %-12s %s\n' "$name" "${result[$name]}"
done
# /tmp часто лежить у RAM: логи потрібні лише після провалу.
if [ $status = 0 ]; then rm -rf "$LOG"; echo "VERIFY: passed"; else echo "VERIFY: failed (логи: $LOG)"; fi
exit $status
