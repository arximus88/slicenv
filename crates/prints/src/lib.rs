//! Журнал надісланих на друк файлів: запис і власна копія файлу на диску, щоб і після
//! перезапуску знати, який файл Slicenv зараз друкується. Опис для людей — docs/CURRENT-PRINT.md.
//!
//! Порядок: [`prepare`] до надсилання (копія, MD5, шари) → [`Draft::finish`] після успіху →
//! [`Journal::refresh`] (прибирання) → [`Journal::observe`] на кожен знімок стану принтера.
//! Сумнів завжди означає «не знаю»: кілька різних файлів або жодного — `None`.
mod facts;
mod journal;
mod store;

pub use journal::{Current, Journal, Seen, State};
pub use store::{Draft, Limits, NewJob, Record, Route, prepare};

/// Найдовша назва завдання з номером пластини, у символах.
const MAX_NAME: usize = 100;

/// Назва завдання на принтері. Одна пластина — назва проєкту без змін; кілька — з номером
/// (`Door_plate_2`), інакше їх не розрізнити. Довга назва скорочується, номер лишається.
pub fn job_name(project: &str, plate: u32, several: bool) -> String {
    if !several {
        return project.to_owned();
    }
    let suffix = format!("_plate_{plate}");
    let stem: String = project.chars().take(MAX_NAME - suffix.len()).collect();
    format!("{}{suffix}", stem.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_names_tell_plates_apart_and_single_plates_stay_as_they_were() {
        let long = "Дуже довга назва ".repeat(20);
        assert_eq!(job_name("Дверцята D", 1, false), "Дверцята D");
        assert_eq!(job_name(&long, 1, false), long);
        assert_eq!(job_name("Дверцята D", 2, true), "Дверцята D_plate_2");
        for plate in [1, 12] {
            let name = job_name(&long, plate, true);
            assert!(name.chars().count() <= MAX_NAME, "{name}");
            assert!(name.ends_with(&format!("_plate_{plate}")), "{name}");
        }
    }
}
