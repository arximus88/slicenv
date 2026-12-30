use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

use prints::{Current, Journal, Limits, NewJob, Route, Seen, State, job_name, prepare};

const SERIAL: &str = "SYNTHETIC0000001";
const T0: u64 = 1_800_000_000;
const HOUR: u64 = 3_600;

/// Друк на дві години.
fn gcode(layers: u32, body: &str) -> String {
    format!("; HEADER_BLOCK_START\n; model printing time: 1h 55m 0s; total estimated time: 2h 0m 0s\n; total layer number: {layers}\n; HEADER_BLOCK_END\n{body}\n")
}

struct Bench {
    dir: tempfile::TempDir,
    limits: Limits,
}

impl Bench {
    fn new() -> Self {
        Self { dir: tempfile::tempdir().unwrap(), limits: Limits { reserve: 0, ..Limits::default() } }
    }
    fn root(&self) -> PathBuf {
        self.dir.path().join("state/prints")
    }
    /// Новий журнал на тій самій теці — це й є перезапуск програми.
    fn open(&self) -> Journal {
        Journal::open(&self.root(), self.limits)
    }
    fn archive(&self, plate: u32, layers: u32, body: &str) -> PathBuf {
        let path = self.dir.path().join("sliced.gcode.3mf");
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        zip.start_file(format!("Metadata/plate_{plate}.gcode"), zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(gcode(layers, body).as_bytes()).unwrap();
        zip.finish().unwrap();
        path
    }
    fn send_to(&self, printer: &str, route: Route, name: &str, plate: u32, source: &Path, at: u64) {
        let job = NewJob { printer, route, name, project: "Door", plate, source };
        prepare(&self.root(), &job, &self.limits).unwrap().finish(None, at).unwrap();
    }
    fn send(&self, name: &str, plate: u32, layers: u32, body: &str, at: u64) {
        let source = self.archive(plate, layers, body);
        self.send_to(SERIAL, Route::Lan, name, plate, &source, at);
        fs::remove_file(source).unwrap();
    }
    fn records(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<_> = fs::read_dir(self.root())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        dirs
    }
}

fn printing(name: &str, layers: u32, left: u64) -> Seen<'_> {
    Seen {
        printer: SERIAL,
        state: State::Active,
        name,
        gcode_file: None,
        layers: Some(layers),
        remaining_secs: Some(left),
        task: Some("0"),
    }
}

fn plate(found: Option<Current>) -> Option<u32> {
    found.map(|c| c.record.plate)
}

#[test]
fn a_restart_in_the_middle_of_a_print_still_finds_the_file() {
    let bench = Bench::new();
    bench.send("Door", 1, 80, "G1 X1", T0);
    assert!(bench.open().observe(&printing("Door", 80, 2 * HOUR), T0 + 60).unwrap().strict);
    let mut journal = bench.open();
    let current = journal.observe(&printing("Door", 80, HOUR), T0 + HOUR).unwrap();
    assert!(current.strict);
    assert_eq!((current.record.plate, current.record.layers, current.record.project.as_str()), (1, Some(80), "Door"));
    // Нарізку вже видалено, а власна копія ціла.
    let copy = current.verified_copy().unwrap();
    assert!(copy.starts_with(bench.root()) && copy.ends_with("file.gcode.3mf"));
    // Підмінена копія того самого розміру: суворий збіг лишається, але перевірка вмісту її не пропускає.
    let mut bytes = fs::read(&copy).unwrap();
    bytes[0] ^= 1;
    fs::write(&copy, &bytes).unwrap();
    assert_eq!(current.verified_copy(), None);
    fs::remove_file(&copy).unwrap();
    assert!(!journal.observe(&printing("Door", 80, HOUR), T0 + HOUR).unwrap().strict);
}

#[test]
fn two_plates_of_one_project_are_told_apart() {
    let bench = Bench::new();
    let names = [1, 2].map(|n| job_name("Дверцята", n, true));
    bench.send(&names[0], 1, 80, "one", T0);
    bench.send(&names[1], 2, 80, "two", T0 + 60);
    let mut journal = bench.open();
    assert_eq!(plate(journal.observe(&printing(&names[1], 80, 2 * HOUR), T0 + 120)), Some(2));
    assert_eq!(plate(bench.open().observe(&printing(&names[0], 80, 2 * HOUR), T0 + 120)), Some(1));
    // Принтер називає іншу пластину: збіг лишається лише для показу.
    let other = Seen { gcode_file: Some("/data/Metadata/plate_1.gcode"), ..printing(&names[1], 80, 2 * HOUR) };
    let bench = Bench::new();
    bench.send(&names[1], 2, 80, "two", T0);
    assert!(!bench.open().observe(&other, T0 + 60).unwrap().strict);
}

#[test]
fn the_same_name_twice_is_never_guessed() {
    let bench = Bench::new();
    bench.send("Door", 1, 80, "first", T0);
    bench.send("Door", 1, 80, "second", T0 + 60);
    assert_eq!(bench.open().observe(&printing("Door", 80, 2 * HOUR), T0 + 120), None);
    // Інша кількість шарів розрізняє файли.
    let bench = Bench::new();
    bench.send("Door", 1, 80, "first", T0);
    bench.send("Door", 1, 90, "second", T0 + 60);
    let current = bench.open().observe(&printing("Door", 80, 2 * HOUR), T0 + 120).unwrap();
    assert_eq!(current.record.sent_at, T0);
    // Той самий файл двічі — вміст один, відповідь однозначна.
    let bench = Bench::new();
    bench.send("Door", 1, 80, "first", T0);
    bench.send("Door", 1, 80, "first", T0 + 60);
    let current = bench.open().observe(&printing("Door", 80, 2 * HOUR), T0 + 120).unwrap();
    assert!(current.strict);
    assert_eq!(current.record.sent_at, T0 + 60);
}

#[test]
fn another_printer_and_a_foreign_file_do_not_match() {
    let bench = Bench::new();
    bench.send("Door", 1, 80, "G1 X1", T0);
    let mut journal = bench.open();
    let elsewhere = Seen { printer: "SYNTHETIC0000002", ..printing("Door", 80, 2 * HOUR) };
    assert_eq!(journal.observe(&elsewhere, T0 + 60), None);
    assert_eq!(journal.observe(&printing("Window", 80, 2 * HOUR), T0 + 60), None);
    assert_eq!(journal.observe(&printing("Door", 81, 2 * HOUR), T0 + 60), None);
    // Шарів ще не повідомлено — висновку немає.
    assert_eq!(journal.observe(&Seen { layers: None, ..printing("Door", 80, 2 * HOUR) }, T0 + 60), None);
    // Друк іде вже годину, а файл надіслано хвилину тому: це не він.
    assert_eq!(journal.observe(&printing("Door", 80, HOUR), T0 + 60), None);
    // Надіслано так давно, що завдання мало б закінчитися.
    assert_eq!(bench.open().observe(&printing("Door", 80, HOUR), T0 + 100 * HOUR), None);
    // Хмарне завдання з тією самою назвою замість нашого LAN-друку — щонайбільше для показу.
    let cloud = Seen { task: Some("77"), ..printing("Door", 80, 2 * HOUR) };
    assert!(!bench.open().observe(&cloud, T0 + 60).unwrap().strict);
}

#[test]
fn a_finished_print_is_not_current_even_when_the_file_is_started_again() {
    let bench = Bench::new();
    bench.send("Door", 1, 80, "G1 X1", T0);
    let mut journal = bench.open();
    // Попередній друк ще показано як завершений: надіслане завдання не втрачається.
    let over = Seen { state: State::Over, ..printing("Door", 80, 0) };
    assert_eq!(journal.observe(&over, T0 + 5), None);
    assert!(journal.observe(&printing("Door", 80, 2 * HOUR), T0 + 60).is_some());
    assert_eq!(journal.observe(&Seen { state: State::Unknown, ..over }, T0 + 90), None);
    assert!(journal.observe(&printing("Door", 80, 2 * HOUR), T0 + 90).is_some());
    assert_eq!(journal.observe(&over, T0 + 2 * HOUR), None);
    let again = printing("Door", 80, 2 * HOUR);
    assert_eq!(journal.observe(&again, T0 + 2 * HOUR + 60), None);
    assert_eq!(bench.open().observe(&again, T0 + 2 * HOUR + 60), None);
}

#[test]
fn a_long_pause_keeps_a_strict_match_only_while_it_is_watched() {
    let bench = Bench::new();
    bench.send("Door", 1, 80, "G1 X1", T0);
    let mut journal = bench.open();
    let paused = printing("Door", 80, HOUR);
    for minutes in (60..=600).step_by(5) {
        assert!(journal.observe(&paused, T0 + minutes * 60).unwrap().strict, "{minutes}");
    }
    let late = T0 + 10 * HOUR;
    assert!(!bench.open().observe(&paused, late).unwrap().strict);
    assert!(!journal.observe(&paused, late + HOUR).unwrap().strict);
}

#[test]
fn cloud_jobs_are_bound_to_the_first_task_seen() {
    let bench = Bench::new();
    let source = bench.archive(1, 80, "G1 X1");
    bench.send_to(SERIAL, Route::Cloud, "Door", 1, &source, T0);
    let seen = |task| Seen { task, ..printing("Door", 80, 2 * HOUR) };
    assert!(!bench.open().observe(&seen(None), T0 + 30).unwrap().strict);
    assert!(bench.open().observe(&seen(Some("77")), T0 + 60).unwrap().strict);
    assert!(bench.open().observe(&seen(Some("77")), T0 + 90).unwrap().strict);
    assert_eq!(bench.open().observe(&seen(Some("78")), T0 + 120), None);
}

#[test]
fn a_rejected_job_is_forgotten() {
    // Відмова приходить і після запису, і до нього.
    for before in [false, true] {
        let bench = Bench::new();
        let source = bench.archive(1, 80, "G1 X1");
        let mut journal = bench.open();
        let job = NewJob { printer: SERIAL, route: Route::Lan, name: "Door", project: "Door", plate: 1, source: &source };
        let draft = prepare(&bench.root(), &job, &bench.limits).unwrap();
        if before {
            journal.reject(SERIAL, T0);
        }
        draft.finish(None, T0 + 1).unwrap();
        journal.refresh(T0 + 1);
        if !before {
            journal.reject(SERIAL, T0 + 2);
        }
        assert_eq!(journal.observe(&printing("Door", 80, 2 * HOUR), T0 + 60), None, "{before}");
        assert_eq!(bench.open().observe(&printing("Door", 80, 2 * HOUR), T0 + 60), None, "{before}");
    }
}

#[test]
fn klipper_matches_the_file_path_even_without_layers() {
    let bench = Bench::new();
    let source = bench.dir.path().join("plate_1.gcode");
    fs::write(&source, "G1 X1\n; total layers count = 80\n; estimated printing time (normal mode) = 2h 0m 0s\n").unwrap();
    bench.send_to("klipper:host", Route::Klipper, "Куб_plate1.gcode", 1, &source, T0);
    let seen = Seen { printer: "klipper:host", task: None, ..printing("Куб_plate1.gcode", 80, 2 * HOUR) };
    let current = bench.open().observe(&seen, T0 + 60).unwrap();
    assert!(current.strict && current.verified_copy().unwrap().ends_with("file.gcode"));
    // Нуль шарів — те саме невідоме, що й відсутнє число: збіг лишається, але не суворий.
    for layers in [None, Some(0)] {
        assert!(!bench.open().observe(&Seen { layers, ..seen }, T0 + 60).unwrap().strict, "{layers:?}");
    }
    assert_eq!(bench.open().observe(&Seen { name: "sub/Куб_plate1.gcode", ..seen }, T0 + 60), None);
}

#[test]
fn a_file_changed_while_sending_leaves_no_record() {
    let bench = Bench::new();
    let source = bench.archive(1, 80, "G1 X1");
    let job = NewJob { printer: SERIAL, route: Route::Lan, name: "Door", project: "Door", plate: 1, source: &source };
    let draft = || prepare(&bench.root(), &job, &bench.limits).unwrap();
    let (changed, other_md5, dropped) = (draft(), draft(), draft());
    assert!(other_md5.finish(Some("00000000000000000000000000000000"), T0).is_err());
    drop(dropped);
    fs::write(&source, "recoloured").unwrap();
    assert!(changed.finish(None, T0).is_err());
    assert!(bench.records().is_empty());
    // Тека нарізки зникла під час надсилання: запис є, але не для пропуску об’єктів.
    let source = bench.archive(1, 80, "G1 X1");
    let gone = prepare(&bench.root(), &job, &bench.limits).unwrap();
    fs::remove_file(source).unwrap();
    gone.finish(None, T0).unwrap();
    assert!(!bench.open().observe(&printing("Door", 80, 2 * HOUR), T0 + 60).unwrap().strict);
}

#[test]
fn a_broken_record_does_not_hide_the_others_and_is_removed_later() {
    let bench = Bench::new();
    bench.send("Broken", 1, 80, "a", T0);
    bench.send("Door", 1, 80, "b", T0 + 1);
    let broken = bench.records()[0].join("job.json");
    let text = fs::read_to_string(&broken).unwrap();
    fs::write(&broken, &text[..text.len() / 2]).unwrap();
    let mut journal = bench.open();
    assert!(journal.observe(&printing("Door", 80, 2 * HOUR), T0 + 60).is_some());
    assert_eq!(bench.records().len(), 2);
    journal.refresh(T0 + 60);
    assert_eq!(bench.records().len(), 1);
    // Чужа назва копії не виводить за межі теки запису.
    let meta = bench.records()[0].join("job.json");
    fs::write(&meta, fs::read_to_string(&meta).unwrap().replace("file.gcode.3mf", "../../sliced.gcode.3mf")).unwrap();
    assert_eq!(bench.open().observe(&printing("Door", 80, 2 * HOUR), T0 + 60), None);
}

#[test]
fn old_records_make_room_for_new_ones() {
    let mut bench = Bench::new();
    bench.limits.records = 3;
    for n in 0..5 {
        bench.send(&format!("Job {n}"), 1, 80, "x", T0 + n);
    }
    let mut journal = bench.open();
    // Завершене прибирається раніше за старіше, але ще чинне.
    journal.observe(&Seen { state: State::Over, ..printing("", 0, 0) }, T0 + 60);
    journal.refresh(T0 + 60);
    assert_eq!(bench.records().len(), 3);
    assert!(journal.observe(&printing("Job 4", 80, 2 * HOUR), T0 + 60).is_some());
    assert_eq!(bench.open().observe(&printing("Job 1", 80, 2 * HOUR), T0 + 60), None);

    // Обсяг: лишається найновіше.
    let size = fs::metadata(bench.records()[0].join("file.gcode.3mf")).unwrap().len();
    bench.limits.bytes = size + size / 2;
    bench.open().refresh(T0 + 60);
    assert_eq!(bench.records().len(), 1);
    // Вік.
    bench.send("Fresh", 1, 80, "y", T0 + 40 * 24 * HOUR);
    bench.limits.bytes = 1 << 20;
    bench.open().refresh(T0 + 40 * 24 * HOUR);
    assert_eq!(bench.records().len(), 1);
}

#[test]
fn no_room_for_a_copy_still_records_the_job() {
    for limits in [Limits { file: 10, reserve: 0, ..Limits::default() }, Limits { reserve: u64::MAX, ..Limits::default() }] {
        if limits.reserve > 0 && cfg!(not(unix)) {
            continue;
        }
        let bench = Bench { limits, ..Bench::new() };
        bench.send("Door", 1, 80, "G1 X1", T0);
        let current = bench.open().observe(&printing("Door", 80, 2 * HOUR), T0 + 60).unwrap();
        assert!(!current.strict && current.record.copy_path().is_none() && current.verified_copy().is_none());
    }
    // Тека недоступна: помилка, а не паніка; порожній журнал мовчить.
    let bench = Bench::new();
    let source = bench.archive(1, 80, "G1 X1");
    fs::write(bench.dir.path().join("state"), "a file instead of a directory").unwrap();
    let job = NewJob { printer: SERIAL, route: Route::Lan, name: "Door", project: "Door", plate: 1, source: &source };
    assert!(prepare(&bench.root(), &job, &bench.limits).is_err());
    assert_eq!(bench.open().observe(&printing("Door", 80, 2 * HOUR), T0), None);
}

#[test]
fn neither_the_serial_number_nor_the_task_id_reaches_the_disk() {
    let bench = Bench::new();
    let source = bench.archive(1, 80, "G1 X1");
    bench.send_to(SERIAL, Route::Cloud, "Door", 1, &source, T0);
    bench.open().observe(&Seen { task: Some("CLOUDTASK77"), ..printing("Door", 80, 2 * HOUR) }, T0 + 60).unwrap();
    let dir = &bench.records()[0];
    let text = fs::read_to_string(dir.join("job.json")).unwrap();
    assert!(!text.contains(SERIAL) && !text.contains("CLOUDTASK77"), "{text}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&bench.root()), mode(dir)), (0o700, 0o700));
        for file in ["job.json", "file.gcode.3mf"] {
            assert_eq!(mode(&dir.join(file)), 0o600, "{file}");
        }
    }
}
