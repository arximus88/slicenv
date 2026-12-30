//! «Що зараз друкується»: записи журналу проти знімка стану принтера.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use crate::store::{self, Limits, Record, Route};

const MINUTE: u64 = 60;
const HOUR: u64 = 3_600;
/// Стільки надіслане завдання може не з’являтися на принтері (передача, підготовка).
const START_WAIT: u64 = 30 * MINUTE;
/// Відмова принтера стосується щойно надісланого завдання.
const REJECT_WAIT: u64 = MINUTE;
/// Перерва між знімками, після якої безперервність друку вже не доведена.
const GAP: u64 = 10 * MINUTE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Друкує, на паузі або готується.
    Active,
    /// Завдання завершено, скасовано або його немає.
    Over,
    /// Стан невідомий: висновків не робимо.
    Unknown,
}

/// Знімок стану принтера. `None` — принтер цього не повідомив.
#[derive(Clone, Copy, Debug)]
pub struct Seen<'a> {
    pub printer: &'a str,
    pub state: State,
    /// Назва завдання; для Klipper — шлях файлу на принтері.
    pub name: &'a str,
    pub gcode_file: Option<&'a str>,
    pub layers: Option<u32>,
    pub remaining_secs: Option<u64>,
    /// Ідентифікатор хмарного завдання; `"0"` — локальний друк.
    pub task: Option<&'a str>,
}

/// Файл Slicenv, який зараз друкується.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Current {
    pub record: Record,
    /// Суворий збіг: усі ознаки відомі й збіглися, копія на місці. Лише такий придатний для
    /// пропуску об’єктів — перед командою ще звірити [`Current::verified_copy`].
    pub strict: bool,
}

impl Current {
    /// Копія надісланого файлу, якщо її MD5 і досі той самий. Читає весь файл.
    pub fn verified_copy(&self) -> Option<PathBuf> {
        let path = self.record.copy_path()?;
        (store::md5_file(&path).ok()? == self.record.md5).then_some(path)
    }
}

pub struct Journal {
    root: PathBuf,
    limits: Limits,
    salt: Option<Vec<u8>>,
    records: Vec<Record>,
    /// Коли принтер востаннє відмовив.
    rejected: HashMap<String, u64>,
    /// Суворий збіг, який видно безперервно: запис і час останнього знімка.
    held: HashMap<String, (PathBuf, u64)>,
}

impl Journal {
    /// Відсутня чи недоступна тека — порожній журнал.
    pub fn open(root: &Path, limits: Limits) -> Self {
        let mut journal = Self {
            root: root.to_owned(),
            limits,
            salt: None,
            records: Vec::new(),
            rejected: HashMap::new(),
            held: HashMap::new(),
        };
        journal.load();
        journal
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Найновіший запис: для фіктивного друку, яким перевіряють інтерфейс.
    pub fn newest(&self) -> Option<&Record> {
        self.records.first()
    }

    fn load(&mut self) -> Vec<PathBuf> {
        self.salt = store::salt(&self.root);
        let (records, broken) = store::load(&self.root);
        self.records = records;
        broken
    }

    /// Після нового запису: перечитати теку, прибрати пошкоджене, старе й зайве.
    pub fn refresh(&mut self, now: u64) {
        for dir in self.load() {
            let _ = std::fs::remove_dir_all(dir);
        }
        store::prune(&mut self.records, &self.limits, now);
        self.drop_rejected();
    }

    /// Принтер відхилив команду: щойно надіслане завдання не друкується. Відмова може прийти
    /// раніше, ніж запис потрапить на диск, тому запам’ятовується.
    pub fn reject(&mut self, printer: &str, now: u64) {
        // Перше надсилання: сіль уже на диску, а запису ще немає.
        self.salt = self.salt.take().or_else(|| store::salt(&self.root));
        let Some(salt) = &self.salt else { return };
        self.rejected.insert(store::hash(salt, "printer", printer), now);
        self.drop_rejected();
    }

    fn drop_rejected(&mut self) {
        for record in &mut self.records {
            let hit = self.rejected.get(&record.printer).is_some_and(|at| {
                (record.sent_at.saturating_sub(10)..=record.sent_at + REJECT_WAIT).contains(at)
            });
            if hit && !record.started && !record.ended {
                end(record);
            }
        }
    }

    /// Який запис друкується зараз. Заодно позначає розпочаті й завершені завдання: після
    /// завершення той самий запис більше не збігається.
    pub fn observe(&mut self, seen: &Seen, now: u64) -> Option<Current> {
        let salt = self.salt.as_ref()?;
        let printer = store::hash(salt, "printer", seen.printer);
        if seen.state == State::Unknown {
            return None;
        }
        let name = seen.name.trim();
        if seen.state == State::Active && name.is_empty() {
            return None;
        }
        let task = seen.task.filter(|t| !t.is_empty());
        let task_hash = task.filter(|t| *t != "0").map(|t| store::hash(salt, "task", t));

        let mut found: Vec<usize> = Vec::new();
        for (index, record) in self.records.iter_mut().enumerate() {
            if record.printer != printer || record.ended {
                continue;
            }
            let same_name = seen.state == State::Active && record.name.trim() == name;
            // Побачене в друці завдання має інший номер у хмарі — це вже інший друк.
            let other_task = record.task.is_some() && task.is_some() && record.task != task_hash;
            if !same_name || other_task {
                if record.started || now.saturating_sub(record.sent_at) > START_WAIT {
                    end(record);
                }
                continue;
            }
            if layers(record, seen).is_some_and(|same| same) && age(record, seen, now) != Age::Wrong {
                found.push(index);
            }
        }
        // Повторно надіслано той самий файл: котрий із записів — байдуже, вміст один.
        let newest = *found.first()?;
        let same = |i: &usize| {
            let (a, b) = (&self.records[newest], &self.records[*i]);
            a.md5 == b.md5 && a.plate == b.plate
        };
        if !found.iter().all(same) {
            self.held.remove(&printer);
            return None;
        }

        let held = self
            .held
            .get(&printer)
            .is_some_and(|(dir, at)| *dir == self.records[newest].dir && now.saturating_sub(*at) <= GAP);
        let record = &mut self.records[newest];
        if !record.started || (record.task.is_none() && task_hash.is_some()) {
            record.started = true;
            record.task = record.task.take().or(task_hash);
            // Не записалося — наступний запуск звірить завдання заново.
            let _ = record.save();
        }
        let strict = record.verified
            && record.copy_intact()
            && matches!(layer_counts(record, seen), (Some(ours), Some(theirs)) if ours == theirs)
            && plate_agrees(record, seen)
            && match record.route {
                Route::Lan => task.is_none_or(|t| t == "0"),
                Route::Cloud => task.is_some_and(|t| t != "0"),
                Route::Klipper => true,
            }
            && match age(record, seen, now) {
                Age::Exact => true,
                Age::Late => held,
                Age::Unknown | Age::Wrong => false,
            };
        let current = Current { record: record.clone(), strict };
        if strict {
            self.held.insert(printer, (current.record.dir.clone(), now));
        } else {
            self.held.remove(&printer);
        }
        Some(current)
    }
}

fn end(record: &mut Record) {
    record.ended = true;
    let _ = record.save();
}

/// Кількість шарів у записі й на принтері; нуль нічого не каже, як і відсутня.
fn layer_counts(record: &Record, seen: &Seen) -> (Option<u32>, Option<u32>) {
    (record.layers.filter(|n| *n > 0), seen.layers.filter(|n| *n > 0))
}

/// `Some(true)` — кількість шарів не заперечує збігу. Bambu завжди її повідомляє, тож без неї
/// висновку немає; Klipper — лише з `SET_PRINT_STATS_INFO`, зате там назва є шляхом файлу.
fn layers(record: &Record, seen: &Seen) -> Option<bool> {
    match layer_counts(record, seen) {
        (Some(ours), Some(theirs)) => Some(ours == theirs),
        _ => (record.route == Route::Klipper).then_some(true),
    }
}

/// `…/plate_2.gcode` у стані принтера має назвати ту саму пластину; інші назви нічого не кажуть.
fn plate_agrees(record: &Record, seen: &Seen) -> bool {
    seen.gcode_file
        .and_then(|f| f.rsplit('/').next())
        .and_then(|f| f.strip_prefix("plate_")?.strip_suffix(".gcode")?.parse::<u32>().ok())
        .is_none_or(|plate| plate == record.plate)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Age {
    /// Від надсилання минуло стільки, скільки принтер уже друкує.
    Exact,
    /// Минуло помітно більше: можлива довга пауза.
    Late,
    /// Принтер не повідомив, скільки лишилося.
    Unknown,
    /// Друк почався раніше, ніж надіслано файл, або файл надіслано надто давно.
    Wrong,
}

fn age(record: &Record, seen: &Seen, now: u64) -> Age {
    // Годинник перевели назад.
    if record.sent_at > now + 5 * MINUTE {
        return Age::Wrong;
    }
    let age = now.saturating_sub(record.sent_at);
    // Нуль приходить під час підготовки, до першої оцінки принтера.
    let (Some(total), Some(left)) = (record.print_secs, seen.remaining_secs.filter(|s| *s > 0)) else {
        return if age <= 7 * 24 * HOUR { Age::Unknown } else { Age::Wrong };
    };
    let done = total.saturating_sub(left);
    if age + 10 * MINUTE + total / 4 < done || age > done + total / 2 + 48 * HOUR {
        Age::Wrong
    } else if age + 5 * MINUTE + total / 10 < done {
        Age::Unknown
    } else if age <= done + total / 4 + 2 * HOUR {
        Age::Exact
    } else {
        Age::Late
    }
}
