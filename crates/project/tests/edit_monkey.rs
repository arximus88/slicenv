//! Monkey-тест редагування проєкту без GUI (docs/TESTING.md).
//!
//! Детермінований xorshift64* із фіксованим seed без нових залежностей: випадкові
//! послідовності операцій із `edit.rs` (з неіснуючими індексами й ключами — `Err`
//! нормальний результат) і перевірка інваріантів після кожного кроку:
//! пластини й призначення інстансів, скінченність трансформацій, атомарність `Err`,
//! повний цикл undo/redo через `history::History` і round-trip `save_3mf`/`load_3mf`
//! кожні 25 кроків. Короткий прогін іде у звичайних тестах, довгий — під `#[ignore]`.

use project::history::{Entry, History, Selection};
use project::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

const SHORT_SEED: u64 = 0x005F_ED17_0000_0001;
const LONG_SEED: u64 = 0x005F_ED17_0000_0002;
const HISTORY_LIMIT: usize = 10_000;
const ROUNDTRIP_EVERY: usize = 25;
const LONG_ROUND_STEPS: usize = 500;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: usize) -> usize {
        assert!(n > 0, "Rng::below(0)");
        (self.next() % n as u64) as usize
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1_u64 << 53) as f64
    }
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
    fn signed(&mut self, limit: f64) -> f64 {
        self.range(-limit, limit)
    }
}

struct Temp3mf {
    path: PathBuf,
}

impl Temp3mf {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // Windows не приймає в назві файлу «:» та інші службові знаки.
        let tag: String = tag.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
        let path = std::env::temp_dir().join(format!(
            "slicenv-edit-monkey-{}-{}-{}.3mf",
            std::process::id(),
            tag,
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        Self { path }
    }
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Temp3mf {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn fixture() -> Project {
    Project::load_3mf(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cat_frame_all.3mf"),
    )
    .expect("фікстура cat_frame_all.3mf")
}

fn start_project() -> Project {
    let mut p = fixture();
    // Трохи примітивів, щоб у сцені були й прості однорідні об’єкти.
    p.add_mesh_object("куб", Primitive::Cube.mesh(), 1, [40.0, 40.0], [0.0; 2], [256.0; 2])
        .unwrap();
    p.add_mesh_object("тор", Primitive::Torus.mesh(), 1, [200.0, 200.0], [0.0; 2], [256.0; 2])
        .unwrap();
    p
}

fn existing_keys(p: &Project) -> Vec<InstanceRef> {
    p.objects
        .iter()
        .flat_map(|o| {
            (0..o.instances.len()).map(move |instance| InstanceRef {
                object: o.id,
                instance,
            })
        })
        .collect()
}

fn existing_ids(p: &Project) -> Vec<ObjectId> {
    p.objects.iter().map(|o| o.id).collect()
}

fn existing_plates(p: &Project) -> Vec<u32> {
    p.plates.iter().map(|plate| plate.index).collect()
}

fn random_key(rng: &mut Rng, keys: &[InstanceRef], ids: &[ObjectId]) -> InstanceRef {
    if !keys.is_empty() && rng.below(10) < 7 {
        return *rng.pick(keys);
    }
    let object = if !ids.is_empty() && rng.below(2) == 0 {
        *rng.pick(ids)
    } else {
        rng.below(12) as u32
    };
    InstanceRef {
        object,
        instance: rng.below(4),
    }
}

fn random_object_id(rng: &mut Rng, ids: &[ObjectId]) -> ObjectId {
    if !ids.is_empty() && rng.below(10) < 7 {
        return *rng.pick(ids);
    }
    let max = ids.iter().copied().max().unwrap_or(8);
    rng.below(max as usize + 4) as u32
}

fn random_plate_index(rng: &mut Rng, plates: &[u32]) -> u32 {
    if !plates.is_empty() && rng.below(10) < 7 {
        return *rng.pick(plates);
    }
    let max = plates.iter().copied().max().unwrap_or(0);
    rng.below(max as usize + 4) as u32
}

fn random_vector(rng: &mut Rng) -> DVec3 {
    match rng.below(24) {
        0 => DVec3::new(f64::NAN, 1.0, 2.0),
        1 => DVec3::new(f64::INFINITY, 0.0, 0.0),
        2 => DVec3::new(1e250, 0.0, 0.0),
        _ => DVec3::new(
            rng.signed(80.0),
            rng.signed(80.0),
            rng.signed(80.0),
        ),
    }
}

fn random_factor(rng: &mut Rng) -> f64 {
    match rng.below(24) {
        0 => 0.0,
        1 => f64::NAN,
        2 => 1e-15,
        3 => f64::INFINITY,
        4 => -rng.range(0.2, 2.0),
        _ => rng.range(0.4, 2.0),
    }
}

fn random_rotation(rng: &mut Rng) -> DQuat {
    match rng.below(24) {
        0 => DQuat::from_xyzw(0.0, 0.0, 0.0, 0.0),
        1 => DQuat::from_xyzw(f64::NAN, 0.0, 0.0, 1.0),
        2 => DQuat::IDENTITY,
        _ => {
            let axis = match rng.below(4) {
                0 => DVec3::X,
                1 => DVec3::Y,
                2 => DVec3::Z,
                _ => {
                    let v = DVec3::new(rng.signed(1.0), rng.signed(1.0), rng.signed(1.0));
                    if v.length() < 1e-3 { DVec3::X } else { v.normalize() }
                }
            };
            DQuat::from_axis_angle(axis, rng.range(-std::f64::consts::PI, std::f64::consts::PI))
        }
    }
}

fn random_name(rng: &mut Rng) -> String {
    const NAMES: &[&str] = &["", "Пластина", "plate", "Пластина ’", "довга назва з пробілами", "2"];
    (*rng.pick(NAMES)).to_owned()
}

const ALL_BASIC_OPS: [&str; 16] = [
    "translate",
    "rotate",
    "scale",
    "drop_to_bed",
    "center_on_plate",
    "duplicate_instance",
    "delete_instance",
    "duplicate_object",
    "delete_object",
    "move_to_plate",
    "add_plate",
    "delete_plate",
    "swap_plates",
    "rename_plate",
    "set_plate_locked",
    "arrange",
];

/// Виконує одну випадкову операцію; повертає опис для відтворення й результат.
fn apply(p: &mut Project, rng: &mut Rng) -> (String, anyhow::Result<()>) {
    let keys = existing_keys(p);
    let ids = existing_ids(p);
    let plates = existing_plates(p);
    match rng.below(ALL_BASIC_OPS.len()) {
        0 => {
            let (key, delta) = (random_key(rng, &keys, &ids), random_vector(rng));
            (
                format!("translate({key:?}, {delta:?})"),
                p.translate(key, delta),
            )
        }
        1 => {
            let (key, rotation) = (random_key(rng, &keys, &ids), random_rotation(rng));
            (format!("rotate({key:?}, {rotation:?})"), p.rotate(key, rotation))
        }
        2 => {
            let key = random_key(rng, &keys, &ids);
            let factors = DVec3::new(
                random_factor(rng),
                random_factor(rng),
                random_factor(rng),
            );
            (format!("scale({key:?}, {factors:?})"), p.scale(key, factors))
        }
        3 => {
            let key = random_key(rng, &keys, &ids);
            (format!("drop_to_bed({key:?})"), p.drop_to_bed(key))
        }
        4 => {
            let key = random_key(rng, &keys, &ids);
            (format!("center_on_plate({key:?})"), p.center_on_plate(key))
        }
        5 => {
            let key = random_key(rng, &keys, &ids);
            (format!("duplicate_instance({key:?})"), p.duplicate_instance(key).map(|_| ()))
        }
        6 => {
            let key = random_key(rng, &keys, &ids);
            (format!("delete_instance({key:?})"), p.delete_instance(key))
        }
        7 => {
            let id = random_object_id(rng, &ids);
            (format!("duplicate_object({id})"), p.duplicate_object(id).map(|_| ()))
        }
        8 => {
            let id = random_object_id(rng, &ids);
            (format!("delete_object({id})"), p.delete_object(id))
        }
        9 => {
            let key = random_key(rng, &keys, &ids);
            let plate = match rng.below(10) {
                0 => None,
                1 => Some(0),
                _ => Some(random_plate_index(rng, &plates)),
            };
            (format!("move_to_plate({key:?}, {plate:?})"), p.move_to_plate(key, plate))
        }
        10 => {
            let name = random_name(rng);
            (format!("add_plate({name:?})"), p.add_plate(name).map(|_| ()))
        }
        11 => {
            let index = random_plate_index(rng, &plates);
            (format!("delete_plate({index})"), p.delete_plate(index))
        }
        12 => {
            let (a, b) = (
                random_plate_index(rng, &plates),
                random_plate_index(rng, &plates),
            );
            (format!("swap_plates({a}, {b})"), p.swap_plates(a, b))
        }
        13 => {
            let (index, name) = (random_plate_index(rng, &plates), random_name(rng));
            (format!("rename_plate({index}, {name:?})"), p.rename_plate(index, name))
        }
        14 => {
            let (index, locked) = (random_plate_index(rng, &plates), rng.below(2) == 1);
            (format!("set_plate_locked({index}, {locked})"), p.set_plate_locked(index, locked))
        }
        _ => {
            let plate = random_plate_index(rng, &plates);
            const SPACINGS: [f64; 9] = [-1.0, 0.0, 0.5, 1.0, 3.0, 10.0, f64::NAN, 1e9, 1000.0];
            let spacing = *rng.pick(&SPACINGS);
            (format!("arrange({plate}, {spacing})"), p.arrange(plate, spacing))
        }
    }
}

fn check_invariants(p: &Project, context: &str) {
    assert!(!p.plates.is_empty(), "{context}: немає жодної пластини");
    let mut plate_ids = BTreeSet::new();
    for (i, plate) in p.plates.iter().enumerate() {
        assert_eq!(plate.index, i as u32 + 1, "{context}: індекси пластин не послідовні");
        assert!(plate_ids.insert(plate.index), "{context}: повторений індекс пластини");
    }
    for object in &p.objects {
        for (vi, volume) in object.volumes.iter().enumerate() {
            assert!(
                volume.transform.is_finite(),
                "{context}: об’єкт {} частина {vi}: трансформа не скінченна",
                object.id
            );
        }
        for (ii, instance) in object.instances.iter().enumerate() {
            assert!(
                instance.transform.is_finite(),
                "{context}: інстанс ({}, {ii}): трансформа не скінченна",
                object.id
            );
            if let Some(plate) = instance.plate {
                assert!(
                    plate_ids.contains(&plate),
                    "{context}: інстанс ({}, {ii}) вказує на відсутню пластину {plate}",
                    object.id
                );
            }
        }
    }
}

fn close_transform(a: DAffine3, b: DAffine3, context: &str) {
    for (i, (x, y)) in a
        .to_cols_array()
        .iter()
        .zip(b.to_cols_array().iter())
        .enumerate()
    {
        assert!(
            (x - y).abs() <= 1e-6,
            "{context}: елемент {i} трансформи {x} != {y}"
        );
    }
}

fn check_roundtrip(p: &Project, context: &str) {
    let tmp = Temp3mf::new(context);
    p.save_3mf(tmp.path())
        .unwrap_or_else(|e| panic!("{context}: save_3mf: {e:#}"));
    let loaded = Project::load_3mf(tmp.path())
        .unwrap_or_else(|e| panic!("{context}: load_3mf: {e:#}"));

    assert_eq!(
        loaded.plates.len(),
        p.plates.len(),
        "{context}: кількість пластин після round-trip"
    );
    let loaded_plate_ids: Vec<u32> = loaded.plates.iter().map(|plate| plate.index).collect();
    let plate_ids: Vec<u32> = p.plates.iter().map(|plate| plate.index).collect();
    assert_eq!(loaded_plate_ids, plate_ids, "{context}: індекси пластин після round-trip");

    assert_eq!(
        loaded.objects.len(),
        p.objects.len(),
        "{context}: кількість об’єктів після round-trip"
    );
    let total_instances = |project: &Project| -> usize {
        project.objects.iter().map(|o| o.instances.len()).sum()
    };
    assert_eq!(
        total_instances(&loaded),
        total_instances(p),
        "{context}: кількість інстансів після round-trip"
    );

    for object in &p.objects {
        let other = loaded
            .object(object.id)
            .unwrap_or_else(|e| panic!("{context}: після round-trip немає об’єкта {}: {e:#}", object.id));
        assert_eq!(
            other.instances.len(),
            object.instances.len(),
            "{context}: об’єкт {}: кількість інстансів",
            object.id
        );
        for (i, (a, b)) in object.instances.iter().zip(&other.instances).enumerate() {
            assert_eq!(
                b.plate, a.plate,
                "{context}: об’єкт {} інстанс {i}: пластина",
                object.id
            );
            close_transform(a.transform, b.transform, context);
        }
        assert_eq!(
            other.volumes.len(),
            object.volumes.len(),
            "{context}: об’єкт {}: кількість частин",
            object.id
        );
        for (vi, (a, b)) in object.volumes.iter().zip(&other.volumes).enumerate() {
            close_transform(
                a.transform,
                b.transform,
                &format!("{context}: об’єкт {} частина {vi}", object.id),
            );
        }
    }
}

#[derive(Default)]
struct Stats {
    ok: BTreeMap<&'static str, usize>,
    err: BTreeMap<&'static str, usize>,
    entries: usize,
    roundtrips: usize,
    max_objects: usize,
    max_instances: usize,
}

fn run_round(seed: u64, steps: usize) -> Stats {
    let mut rng = Rng::new(seed);
    let mut p = start_project();
    let start = p.clone();
    let mut history = History::new(HISTORY_LIMIT);
    let mut stats = Stats::default();
    stats.max_objects = p.objects.len();
    stats.max_instances = p.objects.iter().map(|o| o.instances.len()).sum();
    let mut selection = Selection {
        primary: existing_keys(&p).first().copied(),
        instances: Vec::new(),
        volume: None,
        plate: Some(1),
    };

    for step in 0..steps {
        let context = format!("seed {seed:#x}, крок {step}");
        let keys = existing_keys(&p);
        selection.primary = if keys.is_empty() {
            None
        } else {
            Some(*rng.pick(&keys))
        };
        selection.instances = selection.primary.into_iter().collect();
        let before = Entry {
            label: "edit".into(),
            project: p.clone(),
            selection: selection.clone(),
        };
        let (op, result) = apply(&mut p, &mut rng);
        let context = format!("{context}, {op}");
        match result {
            Ok(()) => {
                let label = op.split('(').next().unwrap_or(&op);
                *stats.ok.entry(op_label(label)).or_default() += 1;
                if history.record(before, &p) {
                    stats.entries += 1;
                }
            }
            Err(error) => {
                let label = op.split('(').next().unwrap_or(&op);
                *stats.err.entry(op_label(label)).or_default() += 1;
                assert_eq!(
                    p, before.project,
                    "{context}: помилка «{error:#}» змінила проєкт"
                );
            }
        }
        check_invariants(&p, &context);
        stats.max_objects = stats.max_objects.max(p.objects.len());
        stats.max_instances = stats
            .max_instances
            .max(p.objects.iter().map(|o| o.instances.len()).sum::<usize>());
        if (step + 1) % ROUNDTRIP_EVERY == 0 {
            check_roundtrip(&p, &context);
            stats.roundtrips += 1;
        }
    }

    let final_project = p.clone();
    // Undo до кінця: у межах ліміту історії маємо повернутися до стартового проєкту.
    let mut undone = 0;
    while history.undo(&mut p, Selection::default()).is_some() {
        undone += 1;
        assert!(undone <= stats.entries, "seed {seed:#x}: undo більше за записані зміни");
    }
    if stats.entries <= HISTORY_LIMIT {
        assert_eq!(p, start, "seed {seed:#x}: undo до кінця не дав стартовий проєкт");
    } else {
        assert_eq!(undone, HISTORY_LIMIT, "seed {seed:#x}: undo має спинитися на ліміті");
    }
    let mut redone = 0;
    while history.redo(&mut p, Selection::default()).is_some() {
        redone += 1;
        assert!(redone <= undone, "seed {seed:#x}: redo більше за undo");
    }
    assert_eq!(redone, undone, "seed {seed:#x}: redo не доходить до кінця");
    assert_eq!(p, final_project, "seed {seed:#x}: redo до кінця не дав кінцевий проєкт");
    stats
}

fn op_label(label: &str) -> &'static str {
    let found = ALL_BASIC_OPS.iter().find(|&&op| op == label);
    match found {
        Some(&op) => op,
        None => "невідома",
    }
}

#[test]
fn edit_monkey_short() {
    let stats = run_round(SHORT_SEED, 400);
    for op in ALL_BASIC_OPS {
        assert!(
            stats.ok.contains_key(op) || stats.err.contains_key(op),
            "операцію {op} не виконано жодного разу"
        );
    }
    assert!(stats.roundtrips > 0);
}

#[test]
#[ignore = "довгий monkey-прогін; SLICENV_EDIT_MONKEY_STEPS задає кількість кроків"]
fn edit_monkey_long() {
    let steps: usize = std::env::var("SLICENV_EDIT_MONKEY_STEPS")
        .ok()
        .map(|v| v.parse().expect("SLICENV_EDIT_MONKEY_STEPS: ціле число"))
        .unwrap_or(20_000);
    let seed = std::env::var("SLICENV_EDIT_MONKEY_SEED")
        .ok()
        .map(|v| v.parse().expect("SLICENV_EDIT_MONKEY_SEED: ціле число u64"))
        .unwrap_or(LONG_SEED);
    let started = Instant::now();
    let mut total = Stats::default();
    let rounds = steps.div_ceil(LONG_ROUND_STEPS);
    for round in 0..rounds {
        let round_steps = (steps - round * LONG_ROUND_STEPS).min(LONG_ROUND_STEPS);
        let round_seed = seed.wrapping_add(round as u64);
        let stats = run_round(round_seed, round_steps);
        for (op, count) in stats.ok {
            *total.ok.entry(op).or_default() += count;
        }
        for (op, count) in stats.err {
            *total.err.entry(op).or_default() += count;
        }
        total.entries += stats.entries;
        total.roundtrips += stats.roundtrips;
        total.max_objects = total.max_objects.max(stats.max_objects);
        total.max_instances = total.max_instances.max(stats.max_instances);
    }
    let elapsed = started.elapsed();
    println!(
        "edit_monkey: {:?}, кроків {steps}, раундів {rounds}, roundtrip-перевірок {}, записів історії {}, макс об’єктів {}, макс інстансів {}",
        elapsed, total.roundtrips, total.entries, total.max_objects, total.max_instances
    );
    for op in ALL_BASIC_OPS {
        let ok = total.ok.get(op).copied().unwrap_or(0);
        let err = total.err.get(op).copied().unwrap_or(0);
        println!("  {op:20} ok {ok:6} err {err:6}");
    }
    for op in ALL_BASIC_OPS {
        assert!(
            total.ok.contains_key(op) || total.err.contains_key(op),
            "операцію {op} не виконано жодного разу"
        );
    }
}
