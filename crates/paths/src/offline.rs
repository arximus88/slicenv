//! Режим «Повністю офлайн» (Stealth Mode в OrcaSlicer): застосунок не звертається в інтернет —
//! ні до Bambu Cloud, ні до GitHub (рушії, профілі, плагін), ні по обкладинки завдань.
//! Принтери в локальній мережі (LAN Bambu, Klipper/Moonraker) — не інтернет і лишаються.
//!
//! Перемикач живе в налаштуваннях застосунку і ставиться [`set`] при запуску та зміні;
//! `SLICENV_OFFLINE=1` вмикає режим без налаштувань (тести, дочірні процеси). Кожне місце, що
//! ходить у мережу, спершу кличе [`ensure_online`] — до запуску `curl` чи плагіна.
use std::{cell::Cell, process::Command, sync::atomic::{AtomicBool, Ordering}};

static OFFLINE: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Перекриття для тестів у межах потоку: глобальний прапорець не зачіпає сусідні тести.
    static FORCED: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Змінна середовища, якою режим передається дочірнім процесам.
pub const ENV: &str = "SLICENV_OFFLINE";

pub fn set(on: bool) {
    OFFLINE.store(on, Ordering::Release);
}

/// Чи вимкнено мережу: перекриття потоку, налаштування або `SLICENV_OFFLINE` (не `0`).
pub fn active() -> bool {
    if let Some(forced) = FORCED.with(Cell::get) {
        return forced;
    }
    OFFLINE.load(Ordering::Acquire)
        || crate::env(ENV).is_some_and(|v| !v.is_empty() && v != "0")
}

/// Помилка мережевої дії в режимі офлайн. Розпізнається через `downcast_ref::<Offline>()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offline;

impl std::fmt::Display for Offline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Вимкнено в режимі офлайн")
    }
}

impl std::error::Error for Offline {}

/// Викликати перед будь-яким зверненням в інтернет.
pub fn ensure_online() -> Result<(), Offline> {
    if active() { Err(Offline) } else { Ok(()) }
}

/// Дочірній процес застосунку успадковує режим (налаштування живуть лише в батьківському).
pub fn pass_to(command: &mut Command) -> &mut Command {
    if active() {
        command.env(ENV, "1");
    }
    command
}

/// Тести: режим лише для поточного потоку, поки живе guard.
#[doc(hidden)]
pub fn force_for_thread(on: bool) -> ThreadGuard {
    let previous = FORCED.with(|f| f.replace(Some(on)));
    ThreadGuard(previous)
}

#[doc(hidden)]
pub struct ThreadGuard(Option<bool>);

impl Drop for ThreadGuard {
    fn drop(&mut self) {
        FORCED.with(|f| f.set(self.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_override_wins_and_restores() {
        let before = active();
        {
            let _g = force_for_thread(true);
            assert!(active());
            assert_eq!(ensure_online(), Err(Offline));
            let mut cmd = Command::new("true");
            pass_to(&mut cmd);
            assert!(cmd.get_envs().any(|(k, v)| k == ENV && v == Some("1".as_ref())));
        }
        assert_eq!(active(), before);
        let _g = force_for_thread(false);
        assert!(ensure_online().is_ok());
    }
}
