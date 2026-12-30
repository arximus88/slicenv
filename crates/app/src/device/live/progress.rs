//! Де зараз друк: шар повідомляє принтер, місце всередині шару — оцінка за часом.
use std::time::{Duration, Instant};

/// Менший номер шару стає чинним, лише коли тримається стільки: запізніле повідомлення (хмара й
/// мережа можуть приходити впереміш) не відкочує модель.
const LOWER_HOLD: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Принтер готується: номер шару ще може бути від попереднього друку.
    Preparing,
    Printing,
    Paused,
}

impl Phase {
    pub fn of(state: Option<&str>) -> Option<Self> {
        Some(match state? {
            "PREPARE" | "SLICING" => Self::Preparing,
            "RUNNING" => Self::Printing,
            "PAUSE" => Self::Paused,
            _ => return None,
        })
    }
}

/// Швидкість друку відносно G-code за рівнем принтера Bambu (тихо, стандарт, спорт, шалено).
pub fn speed_factor(level: Option<u32>) -> f32 {
    match level {
        Some(1) => 0.5,
        Some(3) => 1.24,
        Some(4) => 1.66,
        _ => 1.0,
    }
}

#[derive(Clone, Debug)]
pub struct Progress {
    /// Номер шару від принтера, з одиниці; 0 — перший шар ще не почався, `None` — невідомо.
    layer: Option<u32>,
    /// Скільки секунд G-code цього шару вже надруковано на мить `at`.
    inside: f32,
    at: Instant,
    /// Секунд G-code за секунду; 0 — друк стоїть.
    rate: f32,
    lower_since: Option<Instant>,
}

impl Progress {
    pub fn new(now: Instant) -> Self {
        Self { layer: None, inside: 0.0, at: now, rate: 0.0, lower_since: None }
    }

    /// Черговий стан принтера; `speed` — множник швидкості.
    pub fn report(&mut self, phase: Phase, layer: Option<u32>, speed: f32, now: Instant) {
        self.inside = self.inside(now);
        self.at = now;
        self.rate = if phase == Phase::Printing { speed } else { 0.0 };
        let layer = if phase == Phase::Preparing { Some(0) } else { layer };
        let Some(layer) = layer else { return };
        if phase != Phase::Preparing && self.layer.is_some_and(|known| layer < known) {
            let since = *self.lower_since.get_or_insert(now);
            if now.duration_since(since) < LOWER_HOLD {
                return;
            }
        }
        self.lower_since = None;
        if self.layer != Some(layer) {
            self.layer = Some(layer);
            self.inside = 0.0;
        }
    }

    pub fn layer(&self) -> Option<u32> {
        self.layer
    }

    /// Секунди від початку шару. Меж шару тут не знають: понад його час — шар завершено, але
    /// наступний починається, лише коли про нього скаже принтер.
    pub fn inside(&self, now: Instant) -> f32 {
        self.inside + now.saturating_duration_since(self.at).as_secs_f32() * self.rate
    }

    pub fn is_moving(&self) -> bool {
        self.rate > 0.0 && self.layer.is_some_and(|l| l > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, secs: f32) -> Instant {
        start + Duration::from_secs_f32(secs)
    }

    #[test]
    fn time_moves_within_the_layer_and_a_new_layer_starts_from_zero() {
        let t = Instant::now();
        let mut p = Progress::new(t);
        assert_eq!((p.layer(), p.is_moving()), (None, false));
        p.report(Phase::Printing, Some(3), 1.0, t);
        assert_eq!((p.layer(), p.inside(at(t, 10.0))), (Some(3), 10.0));
        // Повторний знімок того самого шару часу не скидає.
        p.report(Phase::Printing, Some(3), 1.0, at(t, 10.0));
        assert_eq!(p.inside(at(t, 12.0)), 12.0);
        // Скільки б не минуло, шар змінює лише принтер.
        assert_eq!((p.layer(), p.inside(at(t, 9_000.0))), (Some(3), 9_000.0));
        p.report(Phase::Printing, Some(4), 1.0, at(t, 20.0));
        assert_eq!((p.layer(), p.inside(at(t, 21.0))), (Some(4), 1.0));
        // Стрибок через кілька шарів.
        p.report(Phase::Printing, Some(40), 1.0, at(t, 22.0));
        assert_eq!((p.layer(), p.inside(at(t, 22.0))), (Some(40), 0.0));
    }

    #[test]
    fn pause_holds_the_place_and_resume_continues_from_it() {
        let t = Instant::now();
        let mut p = Progress::new(t);
        p.report(Phase::Printing, Some(7), 1.0, t);
        p.report(Phase::Paused, Some(7), 1.0, at(t, 5.0));
        assert!(!p.is_moving());
        assert_eq!(p.inside(at(t, 500.0)), 5.0);
        p.report(Phase::Paused, Some(7), 1.0, at(t, 500.0));
        p.report(Phase::Printing, Some(7), 1.0, at(t, 600.0));
        assert_eq!((p.layer(), p.inside(at(t, 602.0))), (Some(7), 7.0));
    }

    #[test]
    fn a_late_message_does_not_roll_the_print_back_but_a_lasting_one_does() {
        let t = Instant::now();
        let mut p = Progress::new(t);
        p.report(Phase::Printing, Some(20), 1.0, t);
        p.report(Phase::Printing, Some(19), 1.0, at(t, 1.0));
        assert_eq!((p.layer(), p.inside(at(t, 1.0))), (Some(20), 1.0));
        // Правильний номер повернувся — відлік починається знову.
        p.report(Phase::Printing, Some(20), 1.0, at(t, 2.0));
        p.report(Phase::Printing, Some(19), 1.0, at(t, 6.5));
        assert_eq!(p.layer(), Some(20));
        p.report(Phase::Printing, Some(19), 1.0, at(t, 12.0));
        assert_eq!((p.layer(), p.inside(at(t, 12.0))), (Some(19), 0.0));
    }

    #[test]
    fn preparation_shows_nothing_whatever_layer_the_printer_still_remembers() {
        let t = Instant::now();
        let mut p = Progress::new(t);
        p.report(Phase::Preparing, Some(248), 1.0, t);
        assert_eq!((p.layer(), p.is_moving()), (Some(0), false));
        p.report(Phase::Printing, Some(0), 1.0, at(t, 60.0));
        assert_eq!((p.layer(), p.is_moving()), (Some(0), false));
        p.report(Phase::Printing, Some(1), 1.0, at(t, 90.0));
        assert_eq!((p.layer(), p.inside(at(t, 91.0))), (Some(1), 1.0));
    }

    #[test]
    fn restart_in_the_middle_takes_the_printers_layer_at_once() {
        let t = Instant::now();
        let mut p = Progress::new(t);
        p.report(Phase::Paused, Some(112), 1.0, t);
        assert_eq!((p.layer(), p.inside(at(t, 30.0))), (Some(112), 0.0));
        // Принтер не повідомив шару: про нього нічого не відомо, вигадувати не можна.
        let mut p = Progress::new(t);
        p.report(Phase::Printing, None, 1.0, t);
        assert_eq!((p.layer(), p.is_moving()), (None, false));
    }

    #[test]
    fn printer_speed_scales_the_estimate() {
        let t = Instant::now();
        let mut p = Progress::new(t);
        p.report(Phase::Printing, Some(2), speed_factor(Some(1)), t);
        assert_eq!(p.inside(at(t, 10.0)), 5.0);
        p.report(Phase::Printing, Some(2), speed_factor(None), at(t, 10.0));
        assert_eq!(p.inside(at(t, 11.0)), 6.0);
        assert_eq!(Phase::of(Some("FINISH")), None);
        assert_eq!(Phase::of(None), None);
    }
}
