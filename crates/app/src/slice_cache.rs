//! Кеш результатів нарізки за хешем входів ([docs/IDEAS.md](../../docs/IDEAS.md) п. III.7):
//! після undo, повернення повзунка налаштувань чи перемикання назад на ту саму пластину
//! повторна нарізка з тими самими входами не запускає рушій, а миттєво бере готовий G-code.
//!
//! Ключ — стабільний хеш справжніх входів нарізки, а не штамп застарілості `SliceStamp`
//! (`plate_strip.rs`): там `settings` і `engine` — лічильники змін, які після undo
//! не повертаються, хоч вміст — той самий. Тут кожен вхід хешується за вмістом:
//! - геометрія й конфіг пластини — байти сіток (правка сітки «на місці» не змінює
//!   ані вказівника `Arc`, ані довжини), трансформації, налаштування об’єктів і частин,
//!   конфіг проєкту (рушій бере його за основу, наші JSON лише перекривають ключі) та
//!   початковий архів 3MF — незмінений після завантаження проєкт іде рушію дослівно;
//! - налаштування — розгорнуті значення профілів (machine/process/filament) разом
//!   з правками редакторів: це те саме, що пишеться в JSON для рушія (`cli.rs`);
//! - рушій — рядок тотожності «вид:шлях:версія:розмір:час зміни» (`EngineInfo::identity`),
//!   поточні розмір і час зміни бінарника та стадія сумісного режиму.
//!
//! Будь-який сумнів у входах (невідома версія рушія, не читаються профілі чи бінарник,
//! не знайти файл проєкту) — `None`, тобто промах: зайва нарізка краща за чужий G-code.
//! Невдалі нарізки не кешуються: запис робиться лише після успіху; скасовані — теж.
//! Кеш живе в пам’яті процеса на сесію (без кешу на диску між запусками), на кожен
//! відкритий файл — LRU з [`CAPACITY`] записів. Запис тримає шляхи у теці нарізки
//! (`~/.cache/slicenv/sliced/…`, унікальна підтека на кожен запуск рушія), ці файли
//! наступні нарізки не перезаписують; зниклий файл — промах, а не помилка.

use std::{
    collections::{BTreeMap, HashMap, VecDeque, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use serde_json::{Map, Value};

/// Ключ кешу нарізки: хеші входів, від яких залежить G-code пластини.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct SliceCacheKey {
    /// Номер пластини з 1: він записаний у метаданих і файлі G-code цієї пластини,
    /// тому однаковий вміст різних пластин не ділить запис.
    plate: u32,
    /// Відбиток геометрії пластини і конфігу проєкту — [`geometry_fingerprint`].
    geometry: u64,
    /// Відбиток значень налаштувань, що йдуть рушію — [`settings_fingerprint`].
    settings: u64,
    /// Відбиток рушія: тотожність, бінарник, стадія сумісного режиму —
    /// [`engine_fingerprint`].
    engine: u64,
}

/// Рядок JSON карти: `serde_json` тут з `preserve_order`, тож порядок вставлення
/// стабільний для того самого стану в пам’яті; інший порядок — інший ключ, тобто
/// безпечний напрямок — промах, зайва нарізка.
fn hash_json(h: &mut impl Hasher, map: &Map<String, Value>) {
    serde_json::to_string(map).expect("карта JSON").hash(h);
}

/// Один архів на вкладку. Клони Arc ділять байти зі знімком та змушують
/// Arc::make_mut відокремити змінений буфер. Адреси не потрапляють у ключ.
#[derive(Default)]
struct ArchiveMemo {
    entries: BTreeMap<String, Arc<[u8]>>,
    digest: Option<u64>,
}

impl ArchiveMemo {
    fn fingerprint(&mut self, archive: &BTreeMap<String, Arc<[u8]>>) -> u64 {
        if let Some(digest) = self.digest
            && self.entries.len() == archive.len()
            && self.entries.iter().zip(archive).all(|((a, x), (b, y))| a == b && Arc::ptr_eq(x, y))
        {
            return digest;
        }
        let mut h = DefaultHasher::new();
        archive.hash(&mut h);
        let digest = h.finish();
        self.entries.clone_from(archive);
        self.digest = Some(digest);
        digest
    }
}

#[cfg(test)]
fn plate_fingerprint(project: &project::Project, plate: u32) -> u64 {
    geometry_fingerprint(project, plate, ArchiveMemo::default().fingerprint(&project.archive))
}

/// Відбиток усього, що рушій отримує з боку проєкту: вміст пластини `plate`
/// (сітки — байтами, а не вказівником `Arc` і довжиною: `Arc::make_mut` міняє
/// вміст на місці, і після undo відновлюються інші `Arc` з тим самим вмістом),
/// конфіг проєкту, кореневі метадані та початковий архів 3MF. XML-вузли об’єктів
/// (`model`, `metadata`) не хешуємо окремо: вони походять із завантаженого архіву,
/// який уже в ключі, а редагування в застосунку міняє конфіги та геометрію, що
/// хешуються явно. Відбиток залежить лише від вмісту, тож undo повертає той самий
/// ключ, хоч лічильник правок пластини (`PlateSlicing::edits`) уже не спаде.
fn geometry_fingerprint(project: &project::Project, plate: u32, archive: u64) -> u64 {
    fn affine(a: &project::DAffine3, h: &mut impl Hasher) {
        for v in a.to_cols_array() {
            v.to_bits().hash(h);
        }
    }
    let mut h = DefaultHasher::new();
    plate.hash(&mut h);
    // Кількість пластин і стан цієї: вони записуються у вхідний 3MF рушія.
    project.plates.len().hash(&mut h);
    if let Some(entry) = project.plates.iter().find(|p| p.index == plate) {
        entry.name.hash(&mut h);
        entry.bed_type.hash(&mut h);
        format!("{:?}", entry.metadata).hash(&mut h);
    }
    project.metadata.hash(&mut h);
    hash_json(&mut h, &project.config);
    archive.hash(&mut h);
    for object in &project.objects {
        let mut on = object
            .instances
            .iter()
            .enumerate()
            .filter(|(_, i)| i.plate == Some(plate))
            .peekable();
        if on.peek().is_none() {
            continue;
        }
        object.id.hash(&mut h);
        object.name.hash(&mut h);
        object.config.hash(&mut h);
        format!("{:?}", project.layer_ranges_for_object(object.id)).hash(&mut h);
        for (index, instance) in on {
            index.hash(&mut h);
            affine(&instance.transform, &mut h);
            instance.printable.hash(&mut h);
        }
        for volume in &object.volumes {
            volume.name.hash(&mut h);
            volume.config.hash(&mut h);
            format!("{:?}", volume.kind).hash(&mut h);
            affine(&volume.transform, &mut h);
            for p in &volume.mesh.positions {
                for v in p {
                    v.to_bits().hash(&mut h);
                }
            }
            volume.mesh.triangles.hash(&mut h);
            volume.mesh.triangle_attributes.hash(&mut h);
        }
    }
    h.finish()
}

/// Проєкт не розібрано (наприклад STL): рушій отримує початковий файл дослівно,
/// тож ключ — хеш його байтів. Не читається — промах.
pub(crate) fn file_fingerprint(path: &Path) -> Option<u64> {
    let bytes = std::fs::read(path).ok()?;
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    Some(h.finish())
}

/// Відбиток значень налаштувань, що йдуть рушію. У ключі:
/// - вибрані профілі й тип столу: від них залежать похідні поля конфігів рушія
///   (`inherits` системного предка, `curr_bed_type`) і підстановки міграції;
/// - розгорнуті machine/process/filament — те, що `cli.rs` пише у JSON для рушія,
///   тож зміна значення в профілі на диску теж змінює ключ (не лічильник епохи!);
/// - правки редакторів (`overrides`) — накладаються поверх профілів у нарізці;
/// - `allow_newer_file` — допуск новішого формату файла змінює набір допустимих
///   входів, а отже і результат.
pub(crate) fn settings_fingerprint(
    selection: &slicer::Selection,
    overrides: &slicer::Overrides,
    machine: &Map<String, Value>,
    process: &Map<String, Value>,
    filament: &Map<String, Value>,
    ancestor: Option<&str>,
    allow_newer_file: bool,
) -> u64 {
    let mut h = DefaultHasher::new();
    selection.machine.hash(&mut h);
    selection.process.hash(&mut h);
    selection.filament.hash(&mut h);
    selection.bed_type.hash(&mut h);
    ancestor.hash(&mut h);
    allow_newer_file.hash(&mut h);
    hash_json(&mut h, machine);
    hash_json(&mut h, process);
    hash_json(&mut h, filament);
    hash_json(&mut h, &overrides.machine);
    hash_json(&mut h, &overrides.process);
    hash_json(&mut h, &overrides.filament);
    h.finish()
}

/// Відбиток рушія. `identity` з розвідки — «вид:шлях:версія:розмір:час зміни»
/// (`EngineInfo::identity`); розмір і час зміни бінарника звіряємо ще раз — на випадок,
/// коли файл змінили після завантаження рушія в застосунку. Стадія сумісного режиму
/// змінює спосіб нарізки (наприклад, `NoProjectSettings` прибирає конфіг проєкту
/// з входу), тому вона й прапорець «падає і в сумісному» теж у ключі.
pub(crate) fn engine_fingerprint(
    kind: slicer::EngineKind,
    identity: &str,
    binary: &Path,
    size: u64,
    modified: SystemTime,
    stage: Option<slicer::Stage>,
    crashes_in_safe_mode: bool,
) -> u64 {
    let mut h = DefaultHasher::new();
    kind.name().hash(&mut h);
    identity.hash(&mut h);
    binary.hash(&mut h);
    size.hash(&mut h);
    modified.hash(&mut h);
    stage.map(|s| format!("{s:?}")).hash(&mut h);
    crashes_in_safe_mode.hash(&mut h);
    h.finish()
}

/// Ключ кешу для нарізки `request` рушієм `engine` із знімка `project`/`path`
/// (той самий знімок, що піде в нарізку). `None` — промах: сумнів у будь-якому
/// вході означає, що кеш не пробуємо, а помилки (нема якогось профілю, не читається
/// бінарник) і так панікуватиме сам запуск рушія.
pub(crate) fn key(
    cache: &std::sync::Mutex<SliceCache>,
    project: Option<&project::Project>,
    path: Option<&Path>,
    store: &slicer::PresetStore,
    request: &slicer::SliceRequest,
    engine: &slicer::Engine,
    identity: Option<&str>,
) -> Option<SliceCacheKey> {
    let geometry = match project {
        Some(project) => {
            let archive = cache.lock().unwrap().archive.fingerprint(&project.archive);
            geometry_fingerprint(project, request.plate, archive)
        }
        None => file_fingerprint(path?)?,
    };
    let selection = &request.selection;
    let machine = store.flatten(slicer::Kind::Machine, &selection.machine).ok()?;
    let process = store.flatten(slicer::Kind::Process, &selection.process).ok()?;
    let filament = store.flatten(slicer::Kind::Filament, &selection.filament).ok()?;
    let settings = settings_fingerprint(
        selection,
        &request.overrides,
        &machine,
        &process,
        &filament,
        store
            .system_ancestor(slicer::Kind::Machine, &selection.machine)
            .as_deref(),
        request.allow_newer_file,
    );
    // Без версії рушія (ще не розвіданий) кешувати не можна: інша збірка — інший G-code.
    let identity = identity?;
    let meta = std::fs::metadata(&engine.path).ok()?;
    let compat = slicer::engine_compat(identity);
    Some(SliceCacheKey {
        plate: request.plate,
        geometry,
        settings,
        engine: engine_fingerprint(
            engine.kind,
            identity,
            &engine.path,
            meta.len(),
            meta.modified().ok()?,
            compat.stage,
            compat.crashes_in_safe_mode,
        ),
    })
}

/// Унікальна тека успішного запуску GUI. Проміжні копії 3MF потрібні лише
/// під час роботи CLI. Пакет, G-code, конфіги та журнали живуть довше за LRU.
pub(crate) fn discard_input_copies(output: &Path, input: &Path) {
    let (Some(work), Some(name)) = (output.parent(), input.file_name()) else {
        return;
    };
    for subdir in ["input", "input-ranges", "input-marked", "input-safe", "input-bare"] {
        let dir = work.join(subdir);
        if dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            let _ = std::fs::remove_file(dir.join(name));
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// `plate_N.gcode` поруч із `*.gcode.3mf` — як `Workspace::plate_gcode`.
fn plate_gcode_of(gcode_3mf: &Path, plate: u32) -> PathBuf {
    gcode_3mf.with_file_name(format!("plate_{plate}.gcode"))
}

/// Записів нарізок на один проєкт: кілька пластин × кілька наборів налаштувань.
const CAPACITY: usize = 16;

/// Кеш нарізок на сесію: на кожен відкритий файл — свій LRU, ізольовані один
/// від одного. Карта проєктів маленька (стільки, скільки файлів відкривали за сесію).
#[derive(Default)]
pub(crate) struct SliceCache {
    archive: ArchiveMemo,
    projects: HashMap<PathBuf, ProjectCache>,
}

#[derive(Default)]
struct ProjectCache {
    /// Порядок звернення: спереду — найсвіжіший, ззаду — кандидат на витіснення.
    order: VecDeque<SliceCacheKey>,
    entries: HashMap<SliceCacheKey, slicer::SliceOutput>,
}

impl SliceCache {
    /// Готовий результат для `key` або промах. звернення підіймає запис; запис
    /// із зниклими файлами (очищена тека нарізки) — промах, і він видаляється.
    pub(crate) fn lookup(&mut self, project: &Path, key: SliceCacheKey) -> Option<slicer::SliceOutput> {
        let cache = self.projects.get_mut(project)?;
        if !cache.order.contains(&key) {
            return None;
        }
        cache.order.retain(|k| *k != key);
        let out = cache.entries.get(&key).cloned()?;
        if !(out.gcode_3mf.is_file() && plate_gcode_of(&out.gcode_3mf, key.plate).is_file()) {
            cache.entries.remove(&key);
            return None;
        }
        cache.order.push_front(key);
        Some(out)
    }

    /// Додає нарізки проєкту `from` з іншого кешу (фон) до свого `project`: ключ — вміст, не шлях.
    pub(crate) fn adopt(&mut self, project: &Path, other: &Self, from: &Path) {
        let Some(cache) = other.projects.get(from) else { return };
        for key in cache.order.iter().rev() {
            if let Some(output) = cache.entries.get(key) {
                self.store(project, *key, output.clone());
            }
        }
    }

    /// Записати вдалу нарізку; понад [`CAPACITY`] витісняється найдавніший.
    pub(crate) fn store(&mut self, project: &Path, key: SliceCacheKey, output: slicer::SliceOutput) {
        let cache = self.projects.entry(project.to_path_buf()).or_default();
        if !cache.entries.contains_key(&key) && cache.entries.len() >= CAPACITY {
            if let Some(oldest) = cache.order.pop_back() {
                cache.entries.remove(&oldest);
            }
        }
        cache.order.retain(|k| *k != key);
        cache.order.push_front(key);
        cache.entries.insert(key, output);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use project::{DAffine3, DVec3, IndexedMesh, Instance, Object, Plate, Project, Volume};
    use std::time::Duration;

    /// Пластина з одним тетраедром на інстансі: незалежні виклики дають інші
    /// вказівники `Arc`, але той самий вміст — як проєкт після undo.
    fn model() -> Project {
        let mut p = Project::default();
        p.plates.push(Plate {
            index: 1,
            name: "Основна".into(),
            bed_type: Some("Textured PEI Plate".into()),
            ..Default::default()
        });
        p.config.insert("layer_height".into(), serde_json::json!(0.2));
        p.metadata.insert("Application".into(), "Slicenv".into());
        p.archive.insert("3D/3dmodel.model".into(), b"<model/>".to_vec().into());
        p.objects.push(Object {
            id: 7,
            name: "Куб".into(),
            volumes: vec![Volume {
                name: "Частина".into(),
                mesh: Arc::new(IndexedMesh {
                    positions: vec![[0., 0., 0.], [10., 0., 0.], [10., 10., 0.], [0., 10., 10.]],
                    triangles: vec![[0, 1, 2], [0, 2, 3]],
                    triangle_attributes: Default::default(),
                }),
                ..Default::default()
            }],
            instances: vec![Instance { plate: Some(1), ..Default::default() }],
            ..Default::default()
        });
        p
    }

    fn moved() -> Project {
        let mut p = model();
        p.objects[0].instances[0].transform =
            DAffine3::from_translation(DVec3::new(30., 0., 0.));
        p
    }

    fn json_map(pairs: &[(&str, i64)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), serde_json::json!(v)))
            .collect()
    }

    /// Одна правка моделі, від якої залежить G-code.
    fn edited(edit: impl FnOnce(&mut Project)) -> u64 {
        let mut p = model();
        edit(&mut p);
        plate_fingerprint(&p, 1)
    }

    fn settings(machine: &[(&str, i64)], process: &[(&str, i64)], filament: &[(&str, i64)], selection_bed: &str, ancestor: Option<&str>, allow: bool) -> u64 {
        settings_fingerprint(
            &slicer::Selection {
                machine: "Bambu Lab A1 0.4 nozzle".into(),
                process: "0.20mm Standard @BBL A1".into(),
                filament: "Bambu PLA Basic @BBL A1".into(),
                bed_type: selection_bed.into(),
            },
            &slicer::Overrides::default(),
            &json_map(machine),
            &json_map(process),
            &json_map(filament),
            ancestor,
            allow,
        )
    }

    fn engine(identity: &str, size: u64, stage: Option<slicer::Stage>) -> u64 {
        engine_fingerprint(
            slicer::EngineKind::Bambu,
            identity,
            Path::new("/usr/bin/bambustudio"),
            size,
            SystemTime::UNIX_EPOCH + Duration::from_secs(1000),
            stage,
            false,
        )
    }

    /// Ключ із заданими компонентами для тестів LRU.
    fn key_with(geometry: u64) -> SliceCacheKey {
        SliceCacheKey { plate: 1, geometry, settings: 7, engine: 9 }
    }

    /// Результат нарізки з файлами в теці `dir`: `write = false` — файлів нема.
    fn output_at(dir: &Path, n: u64, write: bool) -> slicer::SliceOutput {
        let gcode_3mf = dir.join(format!("run-{n}.gcode.3mf"));
        if write {
            std::fs::write(&gcode_3mf, b"3mf").unwrap();
            std::fs::write(plate_gcode_of(&gcode_3mf, 1), b"gcode").unwrap();
        }
        slicer::SliceOutput {
            gcode_3mf,
            print_time: Duration::from_secs(n),
            filament_grams: n as f64,
            layer_height: 0.2,
            elapsed: Duration::ZERO,
            warnings: Vec::new(),
            compatibility_note: None,
        }
    }

    #[test]
    fn discard_only_intermediate_copies() {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("model.3mf");
        let work = temp.path().join("run");
        let output = work.join("model.gcode.3mf");
        std::fs::create_dir(&work).unwrap();
        let log = work.join("input-safe/keep.log");
        for subdir in ["input", "input-ranges", "input-marked", "input-safe", "input-bare"] {
            let dir = work.join(subdir);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("model.3mf"), []).unwrap();
        }
        let gcode = work.join("plate_1.gcode");
        let keep = [&input, &output, &gcode, &log];
        for file in keep {
            std::fs::write(file, []).unwrap();
        }
        discard_input_copies(&output, &input);
        assert!(keep.iter().all(|file| file.is_file()));
        assert!(!work.join("input").exists());
        assert!(!work.join("input-bare").exists());
        assert!(!work.join("input-safe/model.3mf").exists());
    }

    #[test]
    fn archive_memo_tracks_content_and_names() {
        let mut memo = ArchiveMemo::default();
        let mut archive = model().archive;
        let original = memo.fingerprint(&archive);
        assert_eq!(original, memo.fingerprint(&archive.clone()));
        Arc::make_mut(archive.values_mut().next().unwrap())[0] = b'!';
        assert_ne!(original, memo.fingerprint(&archive));
        let mut restored = model().archive;
        assert_eq!(original, memo.fingerprint(&restored));
        let (_, bytes) = restored.pop_first().unwrap();
        restored.insert("other".into(), bytes);
        assert_ne!(original, memo.fingerprint(&restored));
        assert_eq!(original, memo.fingerprint(&model().archive));
    }

    #[test]
    fn однакові_входи_той_самий_ключ() {
        // Незалежні побудови: інші вказівники, той самий вміст — як після undo.
        assert_eq!(plate_fingerprint(&model(), 1), plate_fingerprint(&model(), 1));
        let s = settings(&[("a", 1)], &[("b", 2)], &[("c", 3)], "Textured PEI Plate", Some("BBL A1"), false);
        assert_eq!(
            s,
            settings(&[("a", 1)], &[("b", 2)], &[("c", 3)], "Textured PEI Plate", Some("BBL A1"), false)
        );
        assert_eq!(engine("bambu:1.2", 10, Some(slicer::Stage::Normal)), engine("bambu:1.2", 10, Some(slicer::Stage::Normal)));
    }

    #[test]
    fn undo_повертає_той_самий_ключ() {
        let before = plate_fingerprint(&model(), 1);
        let during = plate_fingerprint(&moved(), 1);
        let after = plate_fingerprint(&model(), 1);
        assert_ne!(before, during);
        assert_eq!(before, after);
    }

    #[test]
    fn зміна_геометрії_інший_ключ() {
        let base = plate_fingerprint(&model(), 1);
        assert_ne!(base, plate_fingerprint(&moved(), 1));
        // Правка сітки на місці: довжини ті самі, інша одна вершина або один трикутник.
        assert_ne!(base, edited(|p| Arc::make_mut(&mut p.objects[0].volumes[0].mesh).positions[0][0] = 5.));
        assert_ne!(base, edited(|p| Arc::make_mut(&mut p.objects[0].volumes[0].mesh).triangles[1] = [0, 3, 2]));
        // Частина: місце в об’єкті й тип.
        assert_ne!(base, edited(|p| p.objects[0].volumes[0].transform = DAffine3::from_translation(DVec3::X)));
        assert_ne!(base, edited(|p| p.objects[0].volumes[0].kind = project::VolumeKind::NegativeVolume));
        // Діапазон висот: межі й налаштування. Порівнюємо проєкти, які вже мають діапазон: перший
        // додає в архів файл діапазонів, і ключ змінився б уже від цього.
        let ranged = |max_z: f64, loops: &str| {
            let config = [("wall_loops".to_owned(), loops.into())].into_iter().collect();
            let range = project::LayerRange { source_object_id: 7, min_z: 1., max_z, config, ..Default::default() };
            edited(|p| p.replace_layer_ranges(7, vec![range]).unwrap())
        };
        assert_ne!(ranged(2., "2"), ranged(2., "5"));
        assert_ne!(ranged(2., "2"), ranged(3., "2"));
        // Не для друку.
        let mut p = model();
        p.objects[0].instances[0].printable = false;
        assert_ne!(base, plate_fingerprint(&p, 1));
        // Налаштування об’єкта й частини.
        let mut p = model();
        p.objects[0].config.insert("wall_loops".into(), "2".into());
        assert_ne!(base, plate_fingerprint(&p, 1));
        let mut p = model();
        p.objects[0].volumes[0].config.insert("infill".into(), "10".into());
        assert_ne!(base, plate_fingerprint(&p, 1));
        // Об’єкт переїхав на іншу пластину.
        let mut p = model();
        p.objects[0].instances[0].plate = Some(2);
        assert_ne!(base, plate_fingerprint(&p, 1));
        // Номер пластини, тип столу й метадані пластини.
        assert_ne!(base, plate_fingerprint(&model(), 2));
        let mut p = model();
        p.plates[0].bed_type = Some("Cool Plate".into());
        assert_ne!(base, plate_fingerprint(&p, 1));
        // Конфіг проєкту (основа налаштувань рушія) і архів 3MF.
        let mut p = model();
        p.config.insert("layer_height".into(), serde_json::json!(0.28));
        assert_ne!(base, plate_fingerprint(&p, 1));
        let mut p = model();
        p.archive.insert("3D/3dmodel.model".into(), b"<other/>".to_vec().into());
        assert_ne!(base, plate_fingerprint(&p, 1));
    }

    #[test]
    fn зміна_налаштувань_інший_ключ() {
        let base = settings(&[("a", 1)], &[("b", 2)], &[("c", 3)], "Textured PEI Plate", Some("BBL A1"), false);
        assert_ne!(base, settings(&[("a", 2)], &[("b", 2)], &[("c", 3)], "Textured PEI Plate", Some("BBL A1"), false));
        assert_ne!(base, settings(&[("a", 1)], &[("b", 5)], &[("c", 3)], "Textured PEI Plate", Some("BBL A1"), false));
        assert_ne!(base, settings(&[("a", 1)], &[("b", 2)], &[("c", 9)], "Textured PEI Plate", Some("BBL A1"), false));
        assert_ne!(base, settings(&[("a", 1)], &[("b", 2)], &[("c", 3)], "Cool Plate", Some("BBL A1"), false));
        assert_ne!(base, settings(&[("a", 1)], &[("b", 2)], &[("c", 3)], "Textured PEI Plate", None, false));
        assert_ne!(base, settings(&[("a", 1)], &[("b", 2)], &[("c", 3)], "Textured PEI Plate", Some("BBL A1"), true));
        // Правки редакторів поверх профілів.
        type Slot = fn(&mut slicer::Overrides) -> &mut Map<String, Value>;
        let slots: [Slot; 3] = [|o| &mut o.machine, |o| &mut o.process, |o| &mut o.filament];
        let with_override = |slot: Slot| {
            let mut overrides = slicer::Overrides::default();
            slot(&mut overrides).insert("nozzle_temperature".into(), serde_json::json!(["235"]));
            settings_fingerprint(
                &slicer::Selection {
                    machine: "Bambu Lab A1 0.4 nozzle".into(),
                    process: "0.20mm Standard @BBL A1".into(),
                    filament: "Bambu PLA Basic @BBL A1".into(),
                    bed_type: "Textured PEI Plate".into(),
                },
                &overrides,
                &json_map(&[("a", 1)]),
                &json_map(&[("b", 2)]),
                &json_map(&[("c", 3)]),
                Some("BBL A1"),
                false,
            )
        };
        for (i, slot) in slots.into_iter().enumerate() {
            assert_ne!(base, with_override(slot), "{i}");
        }
    }

    #[test]
    fn зміна_рушія_інший_ключ() {
        let base = engine("bambu:1.2", 10, Some(slicer::Stage::Normal));
        assert_ne!(base, engine("bambu:1.3", 10, Some(slicer::Stage::Normal)));
        assert_ne!(base, engine("bambu:1.2", 11, Some(slicer::Stage::Normal)));
        assert_ne!(base, engine("bambu:1.2", 10, Some(slicer::Stage::GcodeOnly)));
        assert_ne!(base, engine("bambu:1.2", 10, None));
        let with_kind = engine_fingerprint(
            slicer::EngineKind::Orca,
            "bambu:1.2",
            Path::new("/usr/bin/bambustudio"),
            10,
            SystemTime::UNIX_EPOCH + Duration::from_secs(1000),
            Some(slicer::Stage::Normal),
            false,
        );
        assert_ne!(base, with_kind);
        let other_path = engine_fingerprint(
            slicer::EngineKind::Bambu,
            "bambu:1.2",
            Path::new("/opt/other/bambustudio"),
            10,
            SystemTime::UNIX_EPOCH + Duration::from_secs(1000),
            Some(slicer::Stage::Normal),
            false,
        );
        assert_ne!(base, other_path);
        let other_time = engine_fingerprint(
            slicer::EngineKind::Bambu,
            "bambu:1.2",
            Path::new("/usr/bin/bambustudio"),
            10,
            SystemTime::UNIX_EPOCH + Duration::from_secs(2000),
            Some(slicer::Stage::Normal),
            false,
        );
        assert_ne!(base, other_time);
        let crashed = engine_fingerprint(
            slicer::EngineKind::Bambu,
            "bambu:1.2",
            Path::new("/usr/bin/bambustudio"),
            10,
            SystemTime::UNIX_EPOCH + Duration::from_secs(1000),
            Some(slicer::Stage::Normal),
            true,
        );
        assert_ne!(base, crashed);
    }

    #[test]
    fn lru_витісняє_найдавніший() {
        let mut cache = SliceCache::default();
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("p.3mf");
        let keys: Vec<SliceCacheKey> = (0..CAPACITY as u64 + 1).map(key_with).collect();
        for (n, key) in keys.iter().enumerate() {
            cache.store(&project, *key, output_at(dir.path(), n as u64, true));
        }
        // Найстаріший витіснений, найсвіжіший живий.
        assert!(cache.lookup(&project, keys[0]).is_none());
        let newest = cache.lookup(&project, keys[CAPACITY]);
        assert_eq!(newest.map(|o| o.print_time), Some(Duration::from_secs(CAPACITY as u64)));
        // Промах для неіснуючого ключа.
        assert!(cache.lookup(&project, key_with(999)).is_none());
    }

    #[test]
    fn lru_оновлює_свіжість() {
        let mut cache = SliceCache::default();
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("p.3mf");
        let keys: Vec<SliceCacheKey> = (0..CAPACITY as u64).map(key_with).collect();
        for (n, key) in keys.iter().enumerate() {
            cache.store(&project, *key, output_at(dir.path(), n as u64, true));
        }
        // Торкнутись найстарішого: він більше не кандидат на витіснення.
        assert!(cache.lookup(&project, keys[0]).is_some());
        cache.store(&project, key_with(99), output_at(dir.path(), 99, true));
        assert!(cache.lookup(&project, keys[0]).is_some());
        assert!(cache.lookup(&project, keys[1]).is_none());
        assert!(cache.lookup(&project, key_with(99)).is_some());
    }

    #[test]
    fn кеш_окремий_для_кожного_проєкту() {
        let mut cache = SliceCache::default();
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.3mf");
        let b = dir.path().join("b.3mf");
        let key = key_with(1);
        cache.store(&a, key, output_at(dir.path(), 1, true));
        // Той самий вміст в іншому файлі — інший проєкт, промах.
        assert!(cache.lookup(&b, key).is_none());
        assert!(cache.lookup(&a, key).is_some());
    }

    #[test]
    fn нарізка_фону_переходить_у_проєкт_вікна() {
        let dir = tempfile::tempdir().unwrap();
        let (background, window) = (dir.path().join("a.3mf"), dir.path().join("b.3mf"));
        let mut other = SliceCache::default();
        other.store(&background, key_with(1), output_at(dir.path(), 1, true));
        let mut cache = SliceCache::default();
        cache.store(&window, key_with(2), output_at(dir.path(), 2, true));
        cache.adopt(&window, &other, &background);
        assert!(cache.lookup(&window, key_with(1)).is_some() && cache.lookup(&window, key_with(2)).is_some());
        assert!(cache.lookup(&background, key_with(1)).is_none());
    }

    #[test]
    fn запис_без_файлів_промах() {
        let mut cache = SliceCache::default();
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("p.3mf");
        let key = key_with(1);
        cache.store(&project, key, output_at(dir.path(), 1, false));
        assert!(cache.lookup(&project, key).is_none());
        // Запис видаляється: свіжий файл на тому ж місці — знову промах.
        let _ = std::fs::write(dir.path().join("run-1.gcode.3mf"), b"3mf");
        let _ = std::fs::write(dir.path().join("plate_1.gcode"), b"gcode");
        assert!(cache.lookup(&project, key).is_none());
    }
}
