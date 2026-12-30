//! Додавання моделей у відкритий проєкт (файли, примітиви), заміна сіток, перезавантаження
//! з диска, дзеркало й експорт у STL. Читання файлів відокремлене від зміни проєкту, щоб
//! його можна було виконувати у фоні.

use crate::{
    DAffine3, DMat3, DVec3, IndexedMesh, Instance, InstanceRef, Object, Project, Volume, VolumeKind, clean_name,
    fit::BRIM,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    path::{Path, PathBuf},
};

/// Ключ метаданих частини, який Bambu Studio використовує для шляху до вихідного файлу.
pub const SOURCE_FILE: &str = "source_file";
/// Для джерела-3MF: позиція об’єкта у файлі й частини в об’єкті (ключі Bambu Studio / Orca).
pub const SOURCE_OBJECT_ID: &str = "source_object_id";
pub const SOURCE_VOLUME_ID: &str = "source_volume_id";

/// Розширення, які вміє читати `read_model`.
pub const IMPORT_EXTENSIONS: &[&str] = &["stl", "3mf", "obj"];
/// Розширення з однією сіткою — для «Перезавантажити» й «Замінити».
pub const MESH_EXTENSIONS: &[&str] = &["stl", "obj"];

impl Volume {
    /// Шлях до вихідного файлу сітки, якщо відомий.
    pub fn source_file(&self) -> Option<PathBuf> {
        self.config
            .get(SOURCE_FILE)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    }

    /// Новий файл-джерело; позиції в 3MF лишаються, лише якщо файл той самий.
    pub fn set_source_file(&mut self, path: &Path) {
        if self.source_file().as_deref() == Some(path) {
            return;
        }
        self.config
            .insert(SOURCE_FILE.into(), path.display().to_string());
        self.config.remove(SOURCE_OBJECT_ID);
        self.config.remove(SOURCE_VOLUME_ID);
    }

    /// Джерело — частина `volume` об’єкта `object` (позиції з 0) у файлі 3MF `path`.
    pub fn set_source_3mf(&mut self, path: &Path, object: usize, volume: usize) {
        self.config
            .insert(SOURCE_FILE.into(), path.display().to_string());
        self.config.insert(SOURCE_OBJECT_ID.into(), object.to_string());
        self.config.insert(SOURCE_VOLUME_ID.into(), volume.to_string());
    }

    /// Позиції об’єкта й частини в джерелі-3MF, якщо записані.
    fn source_ids(&self) -> Option<(usize, usize)> {
        let id = |key| self.config.get(key)?.trim().parse().ok();
        Some((id(SOURCE_OBJECT_ID)?, id(SOURCE_VOLUME_ID)?))
    }

    /// Чи можна перечитати частину з її джерела (сам файл не перевіряється).
    fn reloadable_source(&self) -> Option<PathBuf> {
        let path = self.source_file()?;
        let ext = extension(&path);
        (MESH_EXTENSIONS.contains(&ext.as_str()) || (ext == "3mf" && self.source_ids().is_some()))
            .then_some(path)
    }
}

/// Читає сітки частин із джерел; кожен 3MF відкривається один раз.
fn read_sources(
    list: Vec<(u32, usize, PathBuf, Option<(usize, usize)>)>,
) -> Vec<(u32, usize, Result<IndexedMesh>, PathBuf)> {
    let mut archives: std::collections::HashMap<PathBuf, std::result::Result<Project, String>> =
        Default::default();
    list.into_iter()
        .map(|(object, volume, path, ids)| {
            let mesh = match ids.filter(|_| extension(&path) == "3mf") {
                None => read_mesh_file(&path),
                Some((o, v)) => {
                    let loaded = archives
                        .entry(path.clone())
                        .or_insert_with(|| Project::load_3mf(&path).map_err(|e| format!("{e:#}")));
                    match loaded {
                        Err(e) => Err(anyhow::anyhow!("{e}")),
                        Ok(source) => source
                            .objects
                            .get(o)
                            .and_then(|obj| obj.volumes.get(v))
                            .map(|part| (*part.mesh).clone())
                            .ok_or_else(|| {
                                anyhow::anyhow!(
                                    "у {} немає об’єкта {} / частини {}",
                                    path.display(),
                                    o + 1,
                                    v + 1
                                )
                            }),
                    }
                }
            };
            (object, volume, mesh, path)
        })
        .collect()
}

/// Прочитана з диска модель: об’єкти з тимчасовими ID, ще не прив’язані до пластини.
#[derive(Clone, Debug)]
pub struct ImportedModel {
    pub name: String,
    pub objects: Vec<Object>,
    pub layer_ranges: Vec<crate::LayerRange>,
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn stem(path: &Path) -> String {
    clean_name(&path.file_stem().unwrap_or_default().to_string_lossy())
}

pub fn read_stl(path: &Path) -> Result<IndexedMesh> {
    let file = std::fs::File::open(path).with_context(|| format!("{}", path.display()))?;
    let stl = stl_io::read_stl(&mut std::io::BufReader::new(file))
        .with_context(|| format!("{}", path.display()))?;
    Ok(IndexedMesh {
        positions: stl
            .vertices
            .iter()
            .map(|v| <[f32; 3]>::from(*v).map(f64::from))
            .collect(),
        triangles: stl
            .faces
            .iter()
            .map(|f| f.vertices.map(|i| i as u32))
            .collect(),
        ..IndexedMesh::default()
    })
}

/// Мінімальний Wavefront OBJ: `v` і `f` (багатокутники розбиваються віялом).
pub fn parse_obj(text: &str) -> Result<IndexedMesh> {
    let mut mesh = IndexedMesh::default();
    for (number, line) in text.lines().enumerate() {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("v") => {
                let coords = words
                    .take(3)
                    .map(|w| w.parse::<f64>())
                    .collect::<Result<Vec<_>, _>>()
                    .with_context(|| format!("рядок {}: некоректна вершина", number + 1))?;
                ensure!(
                    coords.len() == 3,
                    "рядок {}: вершина без 3 координат",
                    number + 1
                );
                ensure!(coords.iter().all(|c| c.is_finite()), "нескінченна вершина");
                mesh.positions.push([coords[0], coords[1], coords[2]]);
            }
            Some("f") => {
                let count = mesh.positions.len() as i64;
                let face = words
                    .map(|w| {
                        let raw: i64 = w.split('/').next().unwrap_or("").parse()?;
                        let index = if raw < 0 { count + raw } else { raw - 1 };
                        ensure!((0..count).contains(&index), "індекс вершини поза межами");
                        Ok(index as u32)
                    })
                    .collect::<Result<Vec<_>>>()
                    .with_context(|| format!("рядок {}: некоректна грань", number + 1))?;
                ensure!(
                    face.len() >= 3,
                    "рядок {}: грань має < 3 вершин",
                    number + 1
                );
                for i in 1..face.len() - 1 {
                    mesh.triangles.push([face[0], face[i], face[i + 1]]);
                }
            }
            _ => {}
        }
    }
    ensure!(!mesh.triangles.is_empty(), "OBJ без граней");
    Ok(mesh)
}

/// Сітка з STL або OBJ як є (без нормалізації положення).
pub fn read_mesh_file(path: &Path) -> Result<IndexedMesh> {
    match extension(path).as_str() {
        "stl" => read_stl(path),
        "obj" => parse_obj(
            &std::fs::read_to_string(path).with_context(|| format!("{}", path.display()))?,
        ),
        _ => bail!("потрібен STL або OBJ"),
    }
}

impl ImportedModel {
    /// Сітка з файлу: центр основи в (0, 0), низ на z = 0, шлях запам’ятовується в частині.
    pub fn from_mesh(name: String, mut mesh: IndexedMesh, source: Option<&Path>) -> Self {
        let name = clean_name(&name);
        if let Some(b) = mesh.bounds() {
            let shift = DVec3::new(-b.center().x, -b.center().y, -b.min.z);
            for p in &mut mesh.positions {
                *p = (DVec3::from(*p) + shift).to_array();
            }
        }
        let mut volume = Volume {
            name: name.clone(),
            mesh: mesh.into(),
            ..Volume::default()
        };
        if let Some(path) = source {
            volume.set_source_file(path);
        }
        Self {
            name: name.clone(),
            layer_ranges: Vec::new(),
            objects: vec![Object {
                name,
                volumes: vec![volume],
                instances: vec![Instance::default()],
                ..Object::default()
            }],
        }
    }
}

/// STL / OBJ / 3MF з диска. 3MF додає всі свої об’єкти зі збереженим взаємним розташуванням.
pub fn read_model(path: &Path) -> Result<ImportedModel> {
    match extension(path).as_str() {
        "stl" | "obj" => Ok(ImportedModel::from_mesh(
            stem(path),
            read_mesh_file(path)?,
            std::fs::canonicalize(path).ok().as_deref().or(Some(path)),
        )),
        "3mf" => {
            let origin = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
            from_project(Project::load_3mf(path)?, stem(path), Some(&origin))
        }
        other => bail!("формат .{other} не підтримується (потрібен STL, 3MF або OBJ)"),
    }
}

/// 3MF із чужого вмісту (URL, base64, віддалений чат). Шляхи з файлу не перевіряються: джерела
/// прибираються до будь-якого звернення до диска, а з ними й непрозорі метадані частин.
pub fn read_3mf_bytes(bytes: &[u8], name: &str, limits: crate::LoadLimits) -> Result<ImportedModel> {
    from_project(Project::load_3mf_limited(bytes, limits)?, clean_name(name), None)
}

/// Об’єкти проєкту для додавання в інший. `origin` — файл, з якого його прочитано; `None` — чужий
/// вміст без файлу на цій машині.
fn from_project(source: Project, name: String, origin: Option<&Path>) -> Result<ImportedModel> {
    let offsets = source
        .plates
        .iter()
        .map(|p| Ok((p.index, source.plate_offset(p.index)?)))
        .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
    let mut objects = source.objects;
    let mut layer_ranges = source.layer_ranges;
    for (index, object) in objects.iter_mut().enumerate() {
        for instance in &mut object.instances {
            if let Some(offset) = instance.plate.and_then(|p| offsets.get(&p)) {
                instance.transform = DAffine3::from_translation(*offset) * instance.transform;
            }
        }
        object.model = None;
        object.metadata = None;
        for (part, volume) in object.volumes.iter_mut().enumerate() {
            volume.source = None;
            let Some(origin) = origin else {
                for key in [SOURCE_FILE, SOURCE_OBJECT_ID, SOURCE_VOLUME_ID] {
                    volume.config.remove(key);
                }
                volume.metadata = None;
                continue;
            };
            // Уже відомий існуючий STL/OBJ (проєкт Bambu Studio) — первинніший за сам 3MF.
            let known = volume
                .reloadable_source()
                .filter(|p| extension(p) != "3mf" && !is_network_path(p) && p.is_file());
            if known.is_none() {
                volume.set_source_3mf(origin, index, part);
            }
        }
        object.instances.iter_mut().for_each(|i| i.metadata = None);
    }
    if origin.is_none() {
        layer_ranges.iter_mut().for_each(|r| r.metadata = None);
    }
    objects.retain(|o| !o.instances.is_empty());
    ensure!(!objects.is_empty(), "у файлі немає розміщених об’єктів");
    Ok(ImportedModel { name, objects, layer_ranges })
}

/// Шлях на інший комп’ютер (`\\host\share`, `\\?\UNC\…`, пристрій `\\.\…`). Сама перевірка, чи є там
/// файл, змушує Windows з’єднатися з `host` і надіслати йому хеш пароля, а шлях задає автор 3MF.
/// Тому такі джерела читаються лише за явною дією людини.
pub fn is_network_path(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('/', "\\");
    let device = text.starts_with("\\??\\");
    if !text.starts_with("\\\\") && !device {
        return false;
    }
    // `\\?\C:\…` — звичайний локальний шлях після `canonicalize`.
    let local = text.strip_prefix("\\\\?\\").or_else(|| text.strip_prefix("\\??\\"));
    !local.is_some_and(|rest| {
        let mut chars = rest.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next() == Some(':')
    })
}

/// Результат масового перезавантаження чи заміни.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReplaceReport {
    pub replaced: usize,
    pub skipped: usize,
}

impl Project {
    /// Найбільший зайнятий ID. ID видалених об’єктів файлу теж зайняті: до них прив’язані
    /// записи архіву (`side_files`), і новий об’єкт не має їх успадкувати.
    pub(crate) fn last_object_id(&self) -> u32 {
        self.objects
            .iter()
            .map(|o| o.id)
            .chain(self.source_order.iter().copied())
            .max()
            .unwrap_or(0)
    }

    pub(crate) fn next_object_id(&self) -> Result<u32> {
        self.last_object_id()
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("вичерпано ID"))
    }

    /// Додає модель на пластину: група центрується в `center` (у межах столу, якщо вміщується)
    /// й опускається на стіл. Повертає нові інстанси.
    pub fn add_model(
        &mut self,
        model: ImportedModel,
        plate: u32,
        center: [f64; 2],
        lo: [f64; 2],
        hi: [f64; 2],
    ) -> Result<Vec<InstanceRef>> {
        let mut staged = self.clone();
        let keys = staged.add_model_inner(model, plate, center, lo, hi)?;
        *self = staged;
        Ok(keys)
    }

    fn add_model_inner(
        &mut self,
        model: ImportedModel,
        plate: u32,
        center: [f64; 2],
        lo: [f64; 2],
        hi: [f64; 2],
    ) -> Result<Vec<InstanceRef>> {
        ensure!(
            self.plates.iter().any(|p| p.index == plate),
            "немає пластини"
        );
        ensure!(!self.plate_locked(plate), "пластина заблокована");
        ensure!(!model.objects.is_empty(), "порожня модель");
        if !model.layer_ranges.is_empty() {
            self.archive
                .entry("Metadata/layer_config_ranges.xml".into())
                .or_insert_with(|| std::sync::Arc::from(b"<objects/>".as_slice()));
        }
        let mut keys = Vec::new();
        for mut object in model.objects {
            let old_id = object.id;
            object.id = self.next_object_id()?;
            self.layer_ranges.extend(
                model
                    .layer_ranges
                    .iter()
                    .filter(|r| r.source_object_id == old_id)
                    .cloned()
                    .map(|mut r| {
                        r.source_object_id = object.id;
                        r
                    }),
            );
            ensure!(
                object
                    .volumes
                    .iter()
                    .any(|v| v.kind == VolumeKind::Part && !v.mesh.triangles.is_empty()),
                "модель без геометрії"
            );
            for (index, instance) in object.instances.iter_mut().enumerate() {
                instance.plate = Some(plate);
                keys.push(InstanceRef {
                    object: object.id,
                    instance: index,
                });
            }
            self.objects.push(object);
        }
        let (mut lo_b, mut hi_b) = (DVec3::MAX, DVec3::MIN);
        for key in &keys {
            if let Some(b) = self.instance_bounds(*key)? {
                lo_b = lo_b.min(b.min);
                hi_b = hi_b.max(b.max);
            }
        }
        ensure!(lo_b.is_finite() && hi_b.is_finite(), "порожня сітка");
        let size = hi_b - lo_b;
        let fit = |c: f64, half: f64, lo: f64, hi: f64| {
            if half * 2.0 <= hi - lo {
                c.clamp(lo + half, hi - half)
            } else {
                (lo + hi) / 2.0
            }
        };
        let target = DVec3::new(
            fit(center[0], size.x / 2.0, lo[0], hi[0]),
            fit(center[1], size.y / 2.0, lo[1], hi[1]),
            0.0,
        );
        let delta = DVec3::new(
            target.x - (lo_b.x + hi_b.x) / 2.0,
            target.y - (lo_b.y + hi_b.y) / 2.0,
            -lo_b.z,
        );
        for key in &keys {
            self.translate(*key, delta)?;
        }
        self.sync_plates();
        Ok(keys)
    }

    /// Кладе `count` копій моделі на пластину; з `overflow` — на перші незаблоковані пластини після
    /// неї, де є місце, а решту на нові.
    pub fn place_model(
        &mut self,
        model: &ImportedModel,
        count: u32,
        plate: u32,
        (lo, hi): ([f64; 2], [f64; 2]),
        options: crate::ArrangeOptions,
        overflow: bool,
    ) -> Result<Vec<InstanceRef>> {
        let center = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
        let start = self.plates.iter().position(|pl| pl.index == plate).context("немає пластини")?;
        let targets: Vec<u32> = if overflow {
            self.plates[start..].iter().filter(|pl| !pl.locked).map(|pl| pl.index).collect()
        } else {
            vec![plate]
        };
        let place = |target: u32, overflow: bool| -> Result<(Project, Vec<InstanceRef>)> {
            let mut next = self.clone();
            let empty = self.plates.iter().any(|pl| pl.index == target && pl.objects.is_empty());
            let mut keys = Vec::new();
            for _ in 0..count {
                keys.extend(next.add_model(model.clone(), target, center, lo, hi)?);
            }
            // Сама на порожній пластині модель лишається в центрі, а 3MF — зі своїм розкладом.
            let mut size = DVec3::ZERO;
            if empty && count == 1 {
                let (mut min, mut max) = (DVec3::MAX, DVec3::MIN);
                for key in &keys {
                    if let Some(b) = next.instance_bounds(*key)? {
                        (min, max) = (min.min(b.min), max.max(b.max));
                    }
                }
                size = max - min;
            }
            if !empty || count > 1 || size.x > hi[0] - lo[0] || size.y > hi[1] - lo[1] {
                // Кілька копій — щільно. Одну модель ставимо як є, з місцем під brim біля краю
                // столу, а повертаємо чи притискаємо до краю, лише коли інакше не вміщується.
                let tight = [(options.margin, options.rotate)];
                // На порожній пластині копії стають посередині столу, доки їм вистачає місця: без відступу
                // розкладка тисне їх у кут.
                let centered = [(options.margin.max(0.5), options.rotate), tight[0]];
                let gentle = [(BRIM, false), (BRIM, options.rotate), (options.margin, false), tight[0]];
                let attempts = match (count, empty) {
                    (1, _) => &gentle[..],
                    (_, true) => &centered[..],
                    _ => &tight[..],
                };
                for (i, &(margin, rotate)) in attempts.iter().enumerate() {
                    let room = (hi[0] - lo[0]).min(hi[1] - lo[1]) / 4.0;
                    let margin = margin.min(room).max(options.margin);
                    let mut trial = next.clone();
                    let options = crate::ArrangeOptions { margin, rotate, ..options };
                    // На нові пластини — лише останньою спробою: спершу шукаємо місце на цій.
                    let whole = empty && count > 1;
                    let spill = overflow && (!whole || i + 1 == attempts.len());
                    match trial.arrange_contours(target, (!whole).then_some(&keys[..]), lo, hi, options, spill) {
                        Ok(_) => {
                            next = trial;
                            break;
                        }
                        Err(err) if i + 1 < attempts.len() && err.is::<crate::ArrangeCapacity>() => {}
                        Err(err) => return Err(err),
                    }
                }
            }
            Ok((next, keys))
        };
        let mut last = None;
        for &target in &targets {
            match place(target, false) {
                Ok((next, keys)) => {
                    *self = next;
                    return Ok(keys);
                }
                Err(err) if err.is::<crate::ArrangeCapacity>() => last = Some(err),
                Err(err) => return Err(err),
            }
        }
        let Some(err) = last else { bail!("пластина заблокована") };
        if !overflow {
            return Err(err.context("немає місця: передайте overflow: true, іншу plate або менший count"));
        }
        // Жодна наявна не вмістила всього: заповнюємо останню, решту — на нові.
        let (next, keys) = place(targets[targets.len() - 1], true)?;
        *self = next;
        Ok(keys)
    }

    /// Додає одну сітку (примітив, «зручна» модель) як новий об’єкт.
    pub fn add_mesh_object(
        &mut self,
        name: &str,
        mesh: IndexedMesh,
        plate: u32,
        center: [f64; 2],
        lo: [f64; 2],
        hi: [f64; 2],
    ) -> Result<InstanceRef> {
        let model = ImportedModel::from_mesh(name.to_owned(), mesh, None);
        Ok(self.add_model(model, plate, center, lo, hi)?[0])
    }

    /// Видаляє кілька інстансів; індекси в межах об’єкта не зсуваються між видаленнями.
    pub fn delete_instances(&mut self, keys: &[InstanceRef]) -> Result<()> {
        let mut keys = keys.to_vec();
        keys.sort();
        keys.dedup();
        for key in &keys {
            self.instance(*key)?;
        }
        for key in keys.into_iter().rev() {
            self.delete_instance(key)?;
        }
        Ok(())
    }

    /// Прибирає всі об’єкти (пластини лишаються).
    pub fn delete_all_objects(&mut self) {
        self.objects.clear();
        self.layer_ranges.clear();
        self.sync_plates();
    }

    /// Нова сітка частини: зберігає трансформації інстансів і частини; центр у XY і низ
    /// сітки лишаються на місці старої, тож перезавантаження незміненого файлу нічого не зсуває.
    pub fn replace_volume_mesh(
        &mut self,
        object: u32,
        volume: usize,
        mut mesh: IndexedMesh,
        source: Option<&Path>,
    ) -> Result<()> {
        ensure!(!mesh.triangles.is_empty(), "порожня сітка");
        let target = self.object_mut(object)?;
        let part = target
            .volumes
            .get_mut(volume)
            .ok_or_else(|| anyhow::anyhow!("немає частини {volume}"))?;
        if let (Some(old), Some(new)) = (part.mesh.bounds(), mesh.bounds()) {
            let shift = DVec3::new(
                old.center().x - new.center().x,
                old.center().y - new.center().y,
                old.min.z - new.min.z,
            );
            for p in &mut mesh.positions {
                *p = (DVec3::from(*p) + shift).to_array();
            }
        }
        part.mesh = mesh.into();
        part.source = None;
        if let Some(path) = source {
            part.set_source_file(path);
        }
        Ok(())
    }

    pub(crate) fn object_mut(&mut self, id: u32) -> Result<&mut Object> {
        self.objects
            .iter_mut()
            .find(|o| o.id == id)
            .ok_or_else(|| anyhow::anyhow!("немає об’єкта {id}"))
    }

    /// Частини об’єкта з відомим існуючим файлом STL/OBJ: (індекс частини, шлях). Мережевий шлях
    /// береться без перевірки: її робить лише читання, якого попросила людина.
    pub fn reloadable_sources(&self, object: u32) -> Vec<(usize, PathBuf)> {
        let Ok(object) = self.object(object) else {
            return Vec::new();
        };
        object
            .volumes
            .iter()
            .enumerate()
            .filter_map(|(i, v)| {
                let path = v.reloadable_source()?;
                (is_network_path(&path) || path.is_file()).then_some((i, path))
            })
            .collect()
    }

    /// Усі відомі файли-джерела частин, які вміємо перечитати (існують вони чи ні). Для стеження,
    /// тож без мережевих шляхів ([`is_network_path`]).
    pub fn source_files(&self) -> std::collections::BTreeSet<PathBuf> {
        self.objects
            .iter()
            .flat_map(|o| &o.volumes)
            .filter_map(Volume::reloadable_source)
            .filter(|p| !is_network_path(p))
            .collect()
    }

    /// Читає з диска частини, джерело яких серед `changed` (для стеження за файлами).
    pub fn read_changed_sources(
        &self,
        changed: &std::collections::BTreeSet<PathBuf>,
    ) -> Vec<(u32, usize, Result<IndexedMesh>, PathBuf)> {
        let list = self
            .objects
            .iter()
            .flat_map(|o| {
                o.volumes.iter().enumerate().filter_map(move |(i, v)| {
                    let path = v.reloadable_source()?;
                    changed
                        .contains(&path)
                        .then(|| (o.id, i, path, v.source_ids()))
                })
            })
            .collect();
        read_sources(list)
    }

    /// Читає ті самі шляхи з диска без зміни проєкту (для фонового потоку).
    pub fn read_reload_sources(
        &self,
        objects: &[u32],
    ) -> Vec<(u32, usize, Result<IndexedMesh>, PathBuf)> {
        let list = objects
            .iter()
            .flat_map(|&id| {
                self.reloadable_sources(id)
                    .into_iter()
                    .map(move |(volume, path)| (id, volume, path))
            })
            .map(|(id, volume, path)| {
                let ids = self
                    .object(id)
                    .ok()
                    .and_then(|o| o.volumes.get(volume))
                    .and_then(Volume::source_ids);
                (id, volume, path, ids)
            })
            .collect();
        read_sources(list)
    }

    /// Застосовує прочитані сітки; помилки читання рахуються як пропущені.
    pub fn apply_reloaded(
        &mut self,
        loaded: Vec<(u32, usize, Result<IndexedMesh>, PathBuf)>,
    ) -> Result<ReplaceReport> {
        let mut staged = self.clone();
        let mut report = ReplaceReport::default();
        for (object, volume, mesh, path) in loaded {
            match mesh {
                Ok(mesh) => {
                    staged.replace_volume_mesh(object, volume, mesh, Some(&path))?;
                    report.replaced += 1;
                }
                Err(_) => report.skipped += 1,
            }
        }
        *self = staged;
        Ok(report)
    }

    /// Файли STL/OBJ теки (без підтек), що збігаються з іменами об’єктів, у нижньому регістрі.
    pub fn scan_replacement_folder(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).with_context(|| format!("{}", dir.display()))? {
            let path = entry?.path();
            if path.is_file() && MESH_EXTENSIONS.contains(&extension(&path).as_str()) {
                found.push((stem(&path).to_lowercase(), path));
            }
        }
        found.sort();
        Ok(found)
    }

    /// Об’єкти з одною деталлю, назва яких збігається з файлом теки: (об’єкт, деталь, файл).
    pub fn replacement_matches(
        &self,
        files: &[(String, PathBuf)],
    ) -> (Vec<(u32, usize, PathBuf)>, usize) {
        let mut matches = Vec::new();
        let mut skipped = 0;
        for object in &self.objects {
            let parts: Vec<usize> = object
                .volumes
                .iter()
                .enumerate()
                .filter(|(_, v)| v.kind == VolumeKind::Part)
                .map(|(i, _)| i)
                .collect();
            let name = object.name.to_lowercase();
            let name = name
                .rsplit_once('.')
                .filter(|(_, ext)| MESH_EXTENSIONS.contains(ext))
                .map_or(name.as_str(), |(base, _)| base);
            let file = files.iter().find(|(stem, _)| stem == name);
            match (parts.as_slice(), file) {
                ([part], Some((_, path))) => matches.push((object.id, *part, path.clone())),
                _ => skipped += 1,
            }
        }
        (matches, skipped)
    }

    /// Дзеркало інстансу відносно площини через центр його рамки, перпендикулярної осі
    /// (0 = X, 1 = Y, 2 = Z) у світових координатах. Відбиття вписується в сітки (з
    /// перевертанням обходу граней), тож нормалі лишаються зовнішніми. Якщо об’єкт має кілька
    /// інстансів, дзеркальний стає окремим об’єктом. Повертає новий ключ.
    pub fn mirror_instance(&mut self, key: InstanceRef, axis: usize) -> Result<InstanceRef> {
        ensure!(axis < 3, "вісь має бути 0, 1 чи 2");
        let mut staged = self.clone();
        let mirrored = staged.mirror_instance_inner(key, axis)?;
        *self = staged;
        Ok(mirrored)
    }

    fn mirror_instance_inner(&mut self, key: InstanceRef, axis: usize) -> Result<InstanceRef> {
        let center = self
            .instance_bounds(key)?
            .context("порожня сітка")?
            .center();
        let mut key = key;
        if self.object(key.object)?.instances.len() > 1 {
            let copy = self.duplicate_object(key.object)?;
            let instance = self.instance(key)?.clone();
            self.object_mut(copy)?.instances = vec![instance];
            self.object_mut(key.object)?.instances.remove(key.instance);
            key = InstanceRef {
                object: copy,
                instance: 0,
            };
        }
        let transform = self.instance(key)?.transform;
        let mut normal = DVec3::ZERO;
        normal[axis] = 1.0;
        let reflection = DAffine3::from_translation(center)
            * DAffine3::from_mat3(DMat3::IDENTITY - 2.0 * outer(normal, normal))
            * DAffine3::from_translation(-center);
        // Те саме відбиття в системі координат об’єкта: T⁻¹ · M · T.
        let local = transform.inverse() * reflection * transform;
        for volume in &mut self.object_mut(key.object)?.volumes {
            let full = local * volume.transform;
            let mut mesh = (*volume.mesh).clone();
            for p in &mut mesh.positions {
                *p = full.transform_point3(DVec3::from(*p)).to_array();
            }
            mesh.flip_winding();
            volume.mesh = mesh.into();
            volume.transform = DAffine3::IDENTITY;
            volume.source = None;
        }
        self.sync_plates();
        Ok(key)
    }

    /// Бінарний STL із деталей інстансів у координатах пластини.
    pub fn export_stl(&self, keys: &[InstanceRef], path: &Path) -> Result<usize> {
        let mut triangles = Vec::new();
        for key in keys {
            for (_, _, [a, b, c]) in self.world_triangles(*key)? {
                let normal = (b - a).cross(c - a).normalize_or_zero();
                let vertex = |v: DVec3| stl_io::Vertex::new([v.x as f32, v.y as f32, v.z as f32]);
                triangles.push(stl_io::Triangle {
                    normal: stl_io::Normal::new([
                        normal.x as f32,
                        normal.y as f32,
                        normal.z as f32,
                    ]),
                    vertices: [vertex(a), vertex(b), vertex(c)],
                });
            }
        }
        ensure!(!triangles.is_empty(), "немає геометрії для експорту");
        let mut file = std::io::BufWriter::new(
            std::fs::File::create(path).with_context(|| format!("{}", path.display()))?,
        );
        stl_io::write_stl(&mut file, triangles.iter())?;
        Ok(triangles.len())
    }

    /// Розкладає лише вибрані інстанси: решта пластини лишається на місці й обходиться.
    pub fn arrange_instances_on_bed(
        &mut self,
        plate: u32,
        keys: &[InstanceRef],
        spacing: f64,
        lo: [f64; 2],
        hi: [f64; 2],
    ) -> Result<()> {
        self.arrange_contours(
            plate, Some(keys), lo, hi,
            crate::ArrangeOptions { preset: crate::ArrangePreset::Dense, spacing, margin: 0.0, rotate: true, zones: Default::default() },
            false,
        ).map(|_| ())
    }
}

fn outer(a: DVec3, b: DVec3) -> DMat3 {
    DMat3::from_cols(a * b.x, a * b.y, a * b.z)
}

#[cfg(test)]
mod audit_tests {
    use super::*;
    #[test]
    fn imported_3mf_preserves_ranges_and_plate_separation() {
        let mut source = Project::default();
        source.add_plate("first").unwrap();
        source
            .add_mesh_object(
                "test",
                crate::IndexedMesh {
                    positions: vec![[0., 0., 0.], [20., 0., 0.], [0., 10., 5.]],
                    triangles: vec![[0, 1, 2]],
                    ..Default::default()
                },
                1,
                [128., 128.],
                [0., 0.],
                [256., 256.],
            )
            .unwrap();
        let key = crate::InstanceRef {
            object: 1,
            instance: 0,
        };
        source.objects[0].instances[0].plate = Some(1);
        let second = source.add_plate("second").unwrap();
        let mut second_instance = source.instance(key).unwrap().clone();
        second_instance.plate = Some(second);
        source.objects[0].instances.push(second_instance);
        source.archive.insert(
            "Metadata/layer_config_ranges.xml".into(),
            std::sync::Arc::from(b"<objects/>".as_slice()),
        );
        source.layer_ranges.push(crate::LayerRange {
            source_object_id: 1,
            min_z: 0.2,
            max_z: 1.,
            ..Default::default()
        });
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("source.3mf");
        source.save_3mf(&file).unwrap();
        let model = read_model(&file).unwrap();
        let mut target = source.clone();
        target.archive.clear();
        target.layer_ranges.clear();
        let keys = target
            .add_model(model, 1, [128., 128.], [0., 0.], [256., 256.])
            .unwrap();
        assert_ne!(keys[0].object, 1);
        assert_eq!(target.object_layer_ranges(keys[0].object).unwrap().len(), 1);
        let a = target.instance_bounds(keys[0]).unwrap().unwrap();
        let b = target.instance_bounds(keys[1]).unwrap().unwrap();
        assert!((a.center() - b.center()).length() > 256.);
        let saved = dir.path().join("target.3mf");
        target.save_3mf(&saved).unwrap();
        let loaded = Project::load_3mf(&saved).unwrap();
        assert_eq!(loaded.object_layer_ranges(keys[0].object).unwrap().len(), 1);
    }

    #[test]
    fn network_paths_are_recognised() {
        for path in [
            r"\\host\share\a.stl",
            "//host/share/a.stl",
            r"\/host\share\a.stl",
            r"\\?\UNC\host\share\a.stl",
            r"\??\UNC\host\share\a.stl",
            r"\\.\UNC\host\share\a.stl",
            r"\\host@SSL@443\DavWWWRoot\a.stl",
        ] {
            assert!(is_network_path(Path::new(path)), "{path}");
        }
        for path in ["/home/a/b.stl", r"C:\a\b.stl", r"\\?\C:\a\b.stl", "a.stl", r"\a\b.stl"] {
            assert!(!is_network_path(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn foreign_bytes_keep_no_sources_or_metadata() {
        let node = || Some(crate::XmlNode { name: "metadata".into(), attributes: Default::default(), children: vec![] });
        let mesh = crate::IndexedMesh {
            positions: vec![[0., 0., 0.], [20., 0., 0.], [0., 10., 5.]],
            triangles: vec![[0, 1, 2]],
            ..Default::default()
        };
        // Файл справді існує: без очищення джерело лишилося б.
        let dir = tempfile::tempdir().unwrap();
        let stl = dir.path().join("part.stl");
        std::fs::write(&stl, b"solid\nendsolid\n").unwrap();
        let mut source = Project::default();
        source.add_plate("one").unwrap();
        source.add_mesh_object("a", mesh, 1, [128.; 2], [0.; 2], [256.; 2]).unwrap();
        let volume = &mut source.objects[0].volumes[0];
        volume.config.insert(SOURCE_FILE.into(), stl.to_string_lossy().into_owned());
        volume.config.insert(SOURCE_OBJECT_ID.into(), "0".into());
        volume.config.insert(SOURCE_VOLUME_ID.into(), "0".into());
        volume.metadata = node();
        let range = crate::LayerRange {
            metadata: node(),
            max_z: 1.,
            config: [("wall_loops".to_owned(), "3".to_owned())].into(),
            ..Default::default()
        };
        source.replace_layer_ranges(source.objects[0].id, vec![range]).unwrap();
        let path = dir.path().join("a.3mf");
        source.save_3mf(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();

        let model = read_3mf_bytes(&bytes, "a\nM104 S300", crate::LoadLimits::UPLOAD).unwrap();
        assert!(!model.name.contains('\n'));
        let volume = &model.objects[0].volumes[0];
        assert!([SOURCE_FILE, SOURCE_OBJECT_ID, SOURCE_VOLUME_ID].iter().all(|k| !volume.config.contains_key(*k)));
        assert!(volume.metadata.is_none() && volume.source.is_none());
        assert_eq!(model.layer_ranges.len(), 1);
        assert!(model.layer_ranges.iter().all(|r| r.metadata.is_none()));
        // Той самий файл, відкритий із диска, джерело зберігає.
        let local = read_model(&path).unwrap();
        assert!(local.objects[0].volumes[0].config.contains_key(SOURCE_FILE));
    }
}
