---
name: verify
description: Повна перевірка Slicenv перед комітом, злиттям чи звітом «готово» — переклади, clippy з allow-списком CI, тести workspace з тимчасовим HOME. Запускай після будь-якої зміни коду, en.json чи Cargo.toml; коли людина просить «перевір», «прожени тести», «чи пройде CI».
---

# verify

1. З кореня репозиторію (будь-який worktree):
   ```bash
   bash .claude/skills/verify/verify.sh
   ```
   Холодна збірка — кілька хвилин; запускай у фоні й чекай завершення, не опитуй.
   Прапорці: `--no-clippy`, `--no-tests` (наприклад, коли змінено лише en.json), `--relay` — перевірити воркер, навіть якщо `relay/` не змінено.
2. Скрипт робить по черзі, кожен крок з окремим логом у `/tmp/slicenv-verify.*/`:
   | Крок | Що |
   |---|---|
   | `translations` | `python3 -I crates/app/tools/check_translations.py` |
   | `hygiene` | `hygiene.sh`, той самий, що в job `headless` у CI: крейти без GUI не тягнуть wgpu/GPUI; збій `cargo tree` — теж провал |
   | `clippy` | `cargo clippy --locked --workspace --all-targets -- -D warnings` + `-A` для кожного `clippy::…` з `.github/workflows/ci.yml` |
   | `tests` | `cargo test --locked --workspace` з тимчасовими `HOME`, `XDG_{CONFIG,DATA,CACHE,STATE}_HOME`; `RUSTUP_HOME`/`CARGO_HOME` зі справжнього HOME. Є `/dev/dri/renderD*` — GPU-тести обов’язкові (`SLICENV_REQUIRE_GPU=0` дозволяє пропуск). Менше ніж 1000 виконаних — провал |
   | `relay` | `bun install --frozen-lockfile`, `bun run check`, `bun test` — коли гілка змінила `relay/` від спільного з `main` коміту, або з `--relay` |
3. Останні рядки — підсумок по кроках, кількість тестів (`passed N, failed M, ignored K`) і `VERIFY: passed` або `VERIFY: failed`. Вихід 0/1.
4. Упало:
   - `translations` — skill `add-ui-string`;
   - `hygiene` — прибрати залежність від wgpu/GPUI з названого крейта;
   - `--locked` («the lock file needs to be updated») — змінено `Cargo.toml` без `Cargo.lock`: `cargo check`, закомітити обидва;
   - `relay` — порти 18787–18790 зайняті іншим прогоном або помилка у воркері;
   - `clippy` — виправити код; не додавати лінт у `CLIPPY_ALLOW`, не запускати `cargo fmt --all`;
   - `tests` — `rg -n "panicked|FAILED" /tmp/slicenv-verify.*/tests.log`.
5. Попередження про версію rustc ≠ `rust-toolchain.toml` означає, що clippy може розходитися з CI.
6. Якщо встановлено forge (`~/.forge`), тести збирає він; перший рядок кроку каже, хто збирає. Перед релізом — `--cargo`.
7. Наприкінці `tools/clean-builds.sh` прибирає збірку понад 20 ГБ; логи видаляються, якщо все пройшло. Правила про місце — розділ «Місце на диску» в [docs/TESTING.md](../../../docs/TESTING.md).
8. У звіті людині — фактичні рядки підсумку, не переказ.

Не входять (див. [docs/TESTING.md](../../../docs/TESTING.md)): `perf` проти baseline, GUI-бенч, `crates/app/verification/*.py`, тести `#[ignore]` зі справжніми рушіями (skill `real-engine-test`).
