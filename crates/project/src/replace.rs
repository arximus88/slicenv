//! Заміна деталей проєкту новою версією моделі: сітки стають на місце старих, а розташування,
//! налаштування людини й філамент лишаються. Нові деталі додаються, зниклі — лише перелічуються.
use crate::{
    ArrangeOptions, Bounds, Config, DAffine3, DVec3, ImportedModel, IndexedMesh, InstanceRef,
    LayerRange, Object, ObjectId, Project, SOURCE_FILE, SOURCE_OBJECT_ID, SOURCE_VOLUME_ID, Volume,
    VolumeKind,
};
use anyhow::{Context, Result, bail, ensure};
use std::collections::{BTreeMap, BTreeSet};

/// Допуск порівняння координат, мм: різниця запису чисел у файлі — не зміна форми.
const EPS: f64 = 1e-4;
/// Допуск «діапазон сягає верху деталі», мм: менший за найтонший шар.
const TOP_EPS: f64 = 0.05;

#[derive(Clone, Debug)]
pub struct ReplaceOptions {
    /// Які об’єкти проєкту можна оновлювати; `None` — усі.
    pub objects: Option<Vec<ObjectId>>,
    /// Явна відповідність: назва деталі у файлі (або `#N` — номер з 1) → об’єкти проєкту.
    pub mapping: BTreeMap<String, Vec<ObjectId>>,
    /// Пластина для нових деталей; `None` — та, де стоїть перша замінена.
    pub plate: Option<u32>,
    pub bed: ([f64; 2], [f64; 2]),
    pub arrange: ArrangeOptions,
    /// Нові деталі, що не вмістилися, — на інші пластини.
    pub overflow: bool,
}

/// Значення з файлу, яке не застосовано: у проєкті лишилося своє.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingDifference {
    /// Назва частини; `None` — налаштування всього об’єкта.
    pub part: Option<String>,
    pub key: String,
    pub project: Option<String>,
    pub file: String,
}

#[derive(Clone, Debug, Default)]
pub struct ReplacedObject {
    pub object: ObjectId,
    /// Назва деталі в новому файлі.
    pub file_name: String,
    /// `false` — форма та сама, об’єкт не змінено (і фарбування лишилося).
    pub changed: bool,
    pub added_parts: Vec<String>,
    pub missing_parts: Vec<String>,
    pub setting_differences: Vec<SettingDifference>,
    /// Діапазони висот з файлу, якщо вони інші, ніж у проєкті (там лишилися свої).
    pub file_layer_ranges: Option<Vec<LayerRange>>,
    /// Верхній діапазон покривав стару деталь до верху, тож подовжений до нового: (було, стало) `max_z`.
    pub extended_layer_range: Option<(f64, f64)>,
}

#[derive(Clone, Debug, Default)]
pub struct ModelReplacement {
    pub replaced: Vec<ReplacedObject>,
    pub added: Vec<InstanceRef>,
    /// Об’єкти проєкту, яких немає в новому файлі; вони лишилися як були.
    pub missing: Vec<ObjectId>,
    pub warnings: Vec<String>,
}

#[derive(Default)]
struct Matches {
    pairs: Vec<(usize, ObjectId)>,
    new: Vec<usize>,
    missing: Vec<ObjectId>,
    warnings: Vec<String>,
}

#[derive(Default)]
struct PartMatches {
    /// (частина проєкту, частина файлу)
    pairs: Vec<(usize, usize)>,
    new: Vec<usize>,
    missing: Vec<usize>,
    by_order: bool,
}

impl Project {
    /// Замінює деталі проєкту деталями `model`. Усе або нічого: помилка не змінює проєкт.
    pub fn replace_model(
        &mut self,
        model: &ImportedModel,
        options: &ReplaceOptions,
    ) -> Result<ModelReplacement> {
        let mut staged = self.clone();
        let out = staged.replace_model_inner(model, options)?;
        *self = staged;
        Ok(out)
    }

    fn replace_model_inner(
        &mut self,
        model: &ImportedModel,
        options: &ReplaceOptions,
    ) -> Result<ModelReplacement> {
        let matches = self.match_details(model, options)?;
        let mut out = ModelReplacement {
            missing: matches.missing,
            warnings: matches.warnings,
            ..Default::default()
        };
        for &(detail, id) in &matches.pairs {
            let detail = &model.objects[detail];
            let ranges: Vec<_> =
                model.layer_ranges.iter().filter(|r| r.source_object_id == detail.id).collect();
            let replaced = self.replace_object(id, detail, &ranges, &mut out.warnings)?;
            out.replaced.push(replaced);
        }
        if !matches.new.is_empty() {
            let plate = options
                .plate
                .or_else(|| {
                    let objects = matches.pairs.iter().filter_map(|(_, id)| self.object(*id).ok());
                    objects.flat_map(|o| &o.instances).find_map(|i| i.plate)
                })
                .unwrap_or(1);
            let new = ImportedModel {
                name: model.name.clone(),
                objects: matches.new.iter().map(|&i| model.objects[i].clone()).collect(),
                layer_ranges: model.layer_ranges.clone(),
            };
            out.added = self
                .place_model(&new, 1, plate, options.bed, options.arrange, options.overflow)
                .context("could not add the objects that are new in the file")?;
            if !out.missing.is_empty() {
                out.warnings.push(
                    "some objects are new and some are missing from the file: if they were renamed, undo this replacement and pass mapping"
                        .into(),
                );
            }
        }
        self.sync_plates();
        self.check_placement(&out.replaced, options.bed, &mut out.warnings)?;
        Ok(out)
    }

    fn match_details(&self, model: &ImportedModel, options: &ReplaceOptions) -> Result<Matches> {
        ensure!(!model.objects.is_empty(), "empty model");
        let selected: Vec<ObjectId> = match &options.objects {
            None => self.objects.iter().map(|o| o.id).collect(),
            Some(ids) => {
                ensure!(!ids.is_empty(), "objects is empty: pass object ids or omit it");
                for id in ids {
                    self.object(*id)?;
                }
                let ids: BTreeSet<_> = ids.iter().copied().collect();
                ids.into_iter().collect()
            }
        };
        ensure!(!selected.is_empty(), "the project has no objects to replace: add the model with add_model");
        let mut out = Matches::default();
        let mut used = BTreeSet::new();
        let mut mapped = BTreeSet::new();
        for (name, ids) in &options.mapping {
            let detail = self.mapped_detail(model, name, &selected)?;
            ensure!(mapped.insert(detail), "mapping: the file object “{name}” is given twice");
            ensure!(!ids.is_empty(), "mapping: no project object is given for “{name}”");
            for id in ids {
                self.object(*id)?;
                ensure!(selected.contains(id), "mapping: object {id} is not in objects");
                ensure!(used.insert(*id), "mapping: object {id} is given twice");
                out.pairs.push((detail, *id));
            }
        }
        if options.mapping.is_empty()
            && let ([_], [id]) = (model.objects.as_slice(), selected.as_slice())
        {
            out.pairs.push((0, *id));
            return Ok(out);
        }
        let rest: Vec<usize> = (0..model.objects.len()).filter(|i| !mapped.contains(i)).collect();
        for &detail in &rest {
            let name = &model.objects[detail].name;
            let twins = rest.iter().filter(|&&i| model.objects[i].name == *name).count();
            ensure!(
                !name.trim().is_empty() && twins == 1,
                "object names in the file are empty or repeated: pass mapping {{name or #number: object id}}. {}",
                self.candidates(model, &selected)
            );
            let same: Vec<_> =
                self.objects.iter().filter(|o| o.name == *name && !used.contains(&o.id)).collect();
            let hits: Vec<_> = same.iter().filter(|o| selected.contains(&o.id)).collect();
            match hits.as_slice() {
                [object] => out.pairs.push((detail, object.id)),
                [] if same.is_empty() => out.new.push(detail),
                [] => out.warnings.push(format!("“{name}” from the file was skipped: the matching project object is not in objects")),
                _ => bail!(
                    "several project objects are named “{name}”: pass mapping {{name: id or [id, …]}} or objects. {}",
                    self.candidates(model, &selected)
                ),
            }
        }
        used.extend(out.pairs.iter().map(|(_, id)| *id));
        ensure!(
            !out.pairs.is_empty(),
            "no object in the file matches a project object by name: pass mapping {{name: object id}} or add the model with add_model. {}",
            self.candidates(model, &selected)
        );
        for id in selected.iter().filter(|id| !used.contains(id)) {
            let name = &self.object(*id)?.name;
            ensure!(
                out.new.is_empty() || !name.trim().is_empty(),
                "object {id} has no name and some objects in the file have no match: pass mapping {{name: object id}}. {}",
                self.candidates(model, &selected)
            );
            if !name.trim().is_empty() && model.objects.iter().any(|o| o.name == *name) {
                out.warnings
                    .push(format!("object {id} “{name}” was not updated: mapping assigns the file object with this name to another one"));
            } else {
                out.missing.push(*id);
            }
        }
        Ok(out)
    }

    /// Деталь файлу за точною назвою або `#N`.
    fn mapped_detail(&self, model: &ImportedModel, name: &str, selected: &[ObjectId]) -> Result<usize> {
        let hits: Vec<_> = (0..model.objects.len()).filter(|&i| model.objects[i].name == name).collect();
        match hits.as_slice() {
            [index] => return Ok(*index),
            [] => {
                let number = name.strip_prefix('#').and_then(|n| n.parse::<usize>().ok());
                if let Some(index) =
                    number.and_then(|n| n.checked_sub(1)).filter(|i| *i < model.objects.len())
                {
                    return Ok(index);
                }
            }
            _ => {}
        }
        bail!(
            "mapping: the file does not have exactly one object “{name}”; for repeated names pass #number. {}",
            self.candidates(model, selected)
        )
    }

    fn candidates(&self, model: &ImportedModel, selected: &[ObjectId]) -> String {
        let file: Vec<_> =
            model.objects.iter().zip(1..).map(|(o, n)| format!("#{n} “{}”", o.name)).collect();
        let project: Vec<_> = self
            .objects
            .iter()
            .filter(|o| selected.contains(&o.id))
            .map(|o| format!("{} “{}”", o.id, o.name))
            .collect();
        format!("In the file: {}. In the project: {}", file.join(", "), project.join(", "))
    }

    fn replace_object(
        &mut self,
        id: ObjectId,
        detail: &Object,
        file_ranges: &[&LayerRange],
        warnings: &mut Vec<String>,
    ) -> Result<ReplacedObject> {
        let old = self.object(id)?.clone();
        let label = format!("{id} “{}”", old.name);
        for plate in old.instances.iter().filter_map(|i| i.plate) {
            ensure!(!self.plate_locked(plate), "plate {plate} is locked");
        }
        let parts = match_parts(&old, detail).with_context(|| format!("object {label}"))?;
        if parts.by_order {
            warnings.push(format!(
                "{label}: part names are empty or repeated, parts were matched by order — check them"
            ));
        }
        let part_name = |volume: &Volume, index: usize| match volume.name.trim() {
            "" => format!("#{}", index + 1),
            name => name.to_owned(),
        };
        let mut out = ReplacedObject {
            object: id,
            file_name: detail.name.clone(),
            added_parts: parts.new.iter().map(|&i| part_name(&detail.volumes[i], i)).collect(),
            missing_parts: parts.missing.iter().map(|&i| part_name(&old.volumes[i], i)).collect(),
            ..Default::default()
        };
        config_differences(None, &old.config, &detail.config, &mut out.setting_differences);
        for &(o, n) in &parts.pairs {
            let name = part_name(&old.volumes[o], o);
            let (old, new) = (&old.volumes[o].config, &detail.volumes[n].config);
            config_differences(Some(name), old, new, &mut out.setting_differences);
        }
        if !out.missing_parts.is_empty() {
            warnings.push(format!(
                "{label}: parts absent from the new file were kept: {}",
                out.missing_parts.join(", ")
            ));
        }
        if detail.instances.len() > old.instances.len() {
            warnings.push(format!(
                "{label}: the file has {} copies, the project still has {}",
                detail.instances.len(),
                old.instances.len()
            ));
        }
        if let (Some(own), Some(file)) = (old.instances.first(), detail.instances.first())
            && !same_linear(file.transform, DAffine3::IDENTITY)
            && !same_linear(file.transform, own.transform)
        {
            warnings.push(format!("{label}: rotation or scale differs in the file, the project’s was kept"));
        }

        // Джерело — завжди нове (або ніяке): інакше стеження за файлами повернуло б стару сітку.
        let target = self.object_mut(id)?;
        for &(o, n) in &parts.pairs {
            for key in [SOURCE_FILE, SOURCE_OBJECT_ID, SOURCE_VOLUME_ID] {
                match detail.volumes[n].config.get(key) {
                    Some(value) => target.volumes[o].config.insert(key.into(), value.clone()),
                    None => target.volumes[o].config.remove(key),
                };
            }
        }
        out.changed = !parts.new.is_empty() || !same_shape(&old, detail, &parts.pairs);
        if !out.changed {
            self.report_differences(&mut out, file_ranges, &label, warnings);
            return Ok(out);
        }
        self.replace_volumes(&old, detail, &parts, &label, warnings)?;

        let (mut old_height, mut height) = (0.0_f64, 0.0_f64);
        for (instance, placement) in old.instances.iter().enumerate() {
            let key = InstanceRef { object: id, instance };
            let bounds = self.instance_bounds(key)?.context("empty mesh")?;
            height = height.max(bounds.size().z);
            let before = bounds_of(old.volumes.iter().filter(|v| v.kind == VolumeKind::Part).map(
                |v| (&*v.mesh, placement.transform * v.transform),
            ));
            old_height = old_height.max(before.map_or(0.0, |b| b.size().z));
            if placement.plate.is_none() {
                continue;
            }
            if before.is_some_and(|b| b.min.z.abs() > 0.05) {
                warnings.push(format!("{label}: was not on the bed, dropped to it after the replacement"));
            }
            self.drop_to_bed(key)?;
        }
        out.extended_layer_range = self.extend_top_range(id, old_height, height);
        if let Some((from, to)) = out.extended_layer_range {
            warnings.push(format!(
                "{label}: the top height range was extended from {from:.2} to {to:.2} mm — it covered the object to its top"
            ));
        }
        self.report_differences(&mut out, file_ranges, &label, warnings);
        let own_ranges = self.object_layer_ranges(id).unwrap_or_default();
        if let Some(top) = own_ranges.iter().map(|r| r.max_z).reduce(f64::max)
            && top + 0.01 < height
        {
            warnings.push(format!(
                "{label}: height ranges end at {top:.2} mm but the object is now {height:.2} mm high — the general settings apply above"
            ));
        }
        if own_ranges.iter().any(|r| r.min_z >= height) {
            warnings.push(format!("{label}: some height ranges are above the object ({height:.2} mm) and have no effect"));
        }
        if self.has_shape_bound_files(id) {
            warnings.push(format!(
                "{label}: variable layer height or brim ears were set for the old shape — check them"
            ));
        }
        Ok(out)
    }

    /// Діапазон до самого верху означає «вся деталь»: вища деталь не має лишитися вгорі без нього.
    fn extend_top_range(&mut self, id: ObjectId, old_height: f64, height: f64) -> Option<(f64, f64)> {
        let top = self
            .layer_ranges
            .iter_mut()
            .filter(|r| r.source_object_id == id)
            .max_by(|a, b| a.max_z.total_cmp(&b.max_z))?;
        // Без похибки обчислень у файлі: 25, а не 25.000000000000004.
        let to = (height * 1e6).round() / 1e6;
        if top.max_z < old_height - TOP_EPS || top.max_z + EPS >= to {
            return None;
        }
        Some((std::mem::replace(&mut top.max_z, to), to))
    }

    /// Діапазони порівнюються після подовження: однакові з файлом — не розбіжність.
    fn report_differences(
        &self,
        out: &mut ReplacedObject,
        file_ranges: &[&LayerRange],
        label: &str,
        warnings: &mut Vec<String>,
    ) {
        let own = self.object_layer_ranges(out.object).unwrap_or_default();
        if !file_ranges.is_empty() && !same_ranges(&own, file_ranges) {
            out.file_layer_ranges = Some(file_ranges.iter().map(|r| (*r).clone()).collect());
        }
        if !out.setting_differences.is_empty() || out.file_layer_ranges.is_some() {
            warnings.push(format!(
                "{label}: the file has different settings, the project’s were kept (setting_differences, file_layer_ranges)"
            ));
        }
    }

    fn replace_volumes(
        &mut self,
        old: &Object,
        detail: &Object,
        parts: &PartMatches,
        label: &str,
        warnings: &mut Vec<String>,
    ) -> Result<()> {
        let is_part = |(o, _): &&(usize, usize)| old.volumes[*o].kind == VolumeKind::Part;
        let frame = |v: &Volume| (v.mesh.clone(), v.transform);
        let (before, after): (Vec<_>, Vec<_>) = parts
            .pairs
            .iter()
            .filter(is_part)
            .map(|&(o, n)| (frame(&old.volumes[o]), frame(&detail.volumes[n])))
            .unzip();
        let bounds = |list: &[(std::sync::Arc<IndexedMesh>, DAffine3)]| {
            bounds_of(list.iter().map(|(m, t)| (&**m, *t))).context("empty mesh")
        };
        let (before, after) = (bounds(&before)?, bounds(&after)?);
        // Один зсув на весь об’єкт: центр XY і низ — на місці старих, а частини одна
        // відносно одної стоять так, як у новому файлі.
        let shift = DAffine3::from_translation(DVec3::new(
            before.center().x - after.center().x,
            before.center().y - after.center().y,
            before.min.z - after.min.z,
        ));
        let from_file = parts
            .pairs
            .iter()
            .all(|&(o, n)| same_linear(old.volumes[o].transform, detail.volumes[n].transform));
        if !from_file {
            warnings.push(format!(
                "{label}: parts are rotated or scaled differently in the project than in the file; their project placement was kept"
            ));
        }
        let mut lost = BTreeSet::new();
        for &(o, n) in &parts.pairs {
            let (part, new) = (&old.volumes[o], &detail.volumes[n]);
            ensure!(!new.mesh.triangles.is_empty(), "empty mesh");
            // Незмінена частина лишає свою сітку разом із фарбуванням.
            let same = mesh_shift(&part.mesh, &new.mesh);
            if same.is_none() {
                lost.extend(part.mesh.triangle_attributes.values().flat_map(Config::keys).filter_map(|k| paint_kind(k)));
            }
            if !from_file {
                if same.is_none() {
                    self.replace_volume_mesh(old.id, o, (*new.mesh).clone(), None)?;
                }
                continue;
            }
            let volume = &mut self.object_mut(old.id)?.volumes[o];
            volume.transform = shift * new.transform;
            match same {
                Some(by) => volume.transform *= DAffine3::from_translation(by),
                None => {
                    volume.mesh = new.mesh.clone();
                    volume.source = None;
                }
            }
        }
        if !lost.is_empty() {
            warnings.push(format!(
                "{label}: the painting of the old mesh is lost ({}), it has to be painted again",
                lost.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
        let target = self.object_mut(old.id)?;
        for &n in &parts.new {
            let mut volume = detail.volumes[n].clone();
            volume.transform = shift * volume.transform;
            target.volumes.push(volume);
        }
        Ok(())
    }

    /// Чи є в архіві записи, прив’язані до форми об’єкта (змінна висота шару, вушка країв).
    fn has_shape_bound_files(&self, id: ObjectId) -> bool {
        let Some(position) = self.source_order.iter().position(|o| *o == id) else {
            return false;
        };
        let prefix = format!("object_id={}|", position + 1);
        crate::side_files::OBJECT_LINES.iter().any(|file| {
            let text = self.archive.get(*file).and_then(|b| std::str::from_utf8(b).ok());
            text.is_some_and(|t| t.lines().any(|l| l.starts_with(&prefix)))
        })
    }

    /// Попередження про змінені об’єкти, що вийшли за стіл або зачепили сусідів.
    fn check_placement(
        &self,
        replaced: &[ReplacedObject],
        (lo, hi): ([f64; 2], [f64; 2]),
        warnings: &mut Vec<String>,
    ) -> Result<()> {
        let changed: BTreeSet<_> = replaced.iter().filter(|r| r.changed).map(|r| r.object).collect();
        let label = |key: InstanceRef| -> Result<String> {
            Ok(format!("{} “{}”", key.object, self.object(key.object)?.name))
        };
        for plate in &self.plates {
            if !plate.objects.iter().any(|k| changed.contains(&k.object)) {
                continue;
            }
            let bounds = self.plate_bounds(Some(plate.index))?;
            for (i, (key, own)) in bounds.iter().enumerate() {
                if changed.contains(&key.object)
                    && (0..2).any(|a| own.min[a] < lo[a] - 0.01 || own.max[a] > hi[a] + 0.01)
                {
                    warnings.push(format!("{}: sticks out of the bed", label(*key)?));
                }
                for (other, theirs) in &bounds[i + 1..] {
                    if (changed.contains(&key.object) || changed.contains(&other.object))
                        && self.footprints_overlap((*key, *own), (*other, *theirs))?
                    {
                        warnings.push(format!(
                            "{} overlaps {} on plate {}: move them apart",
                            label(*key)?,
                            label(*other)?,
                            plate.index
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Пари частин: деталі — за унікальними назвами (або по одній з обох боків), модифікатори й
/// інші ролі — за роллю й назвою. Модифікатори, яких немає у файлі, належать людині.
fn match_parts(old: &Object, new: &Object) -> Result<PartMatches> {
    let parts = |o: &Object| -> Vec<usize> {
        (0..o.volumes.len()).filter(|&i| o.volumes[i].kind == VolumeKind::Part).collect()
    };
    let names = |o: &Object, list: &[usize]| -> Vec<String> {
        list.iter().map(|&i| o.volumes[i].name.clone()).collect()
    };
    let unique = |names: &[String]| {
        names.iter().all(|n| !n.trim().is_empty())
            && names.iter().collect::<BTreeSet<_>>().len() == names.len()
    };
    let (own, file) = (parts(old), parts(new));
    ensure!(
        file.iter().any(|&i| !new.volumes[i].mesh.triangles.is_empty()),
        "model without geometry"
    );
    let (own_names, file_names) = (names(old, &own), names(new, &file));
    let mut out = PartMatches::default();
    if own.len() == 1 && file.len() == 1 {
        out.pairs.push((own[0], file[0]));
    } else if unique(&own_names) && unique(&file_names) {
        for (&n, name) in file.iter().zip(&file_names) {
            match own_names.iter().position(|o| o == name) {
                Some(i) => out.pairs.push((own[i], n)),
                None => out.new.push(n),
            }
        }
        out.missing = own.iter().copied().filter(|o| !out.pairs.iter().any(|(p, _)| p == o)).collect();
    } else if own_names == file_names {
        out.pairs = own.iter().copied().zip(file.iter().copied()).collect();
        out.by_order = true;
    }
    ensure!(
        !out.pairs.is_empty(),
        "parts cannot be matched by name: in the file [{}], in the project [{}]. Give the parts the same unique names",
        file_names.join(", "),
        own_names.join(", ")
    );
    for (n, volume) in new.volumes.iter().enumerate().filter(|(_, v)| v.kind != VolumeKind::Part) {
        let twin = old.volumes.iter().enumerate().position(|(o, v)| {
            v.kind == volume.kind
                && v.name == volume.name
                && !out.pairs.iter().any(|(used, _)| *used == o)
        });
        match twin {
            Some(o) => out.pairs.push((o, n)),
            None => out.new.push(n),
        }
    }
    Ok(out)
}

fn bounds_of<'a>(list: impl Iterator<Item = (&'a IndexedMesh, DAffine3)>) -> Option<Bounds> {
    list.flat_map(|(mesh, t)| mesh.positions.iter().map(move |p| t.transform_point3(DVec3::from(*p))))
        .fold(None, |bounds: Option<Bounds>, p| {
            let b = bounds.unwrap_or(Bounds { min: p, max: p });
            Some(Bounds { min: b.min.min(p), max: b.max.max(p) })
        })
}

/// Та сама сітка, можливо зсунута: зсув від `old` до `new`.
fn mesh_shift(old: &IndexedMesh, new: &IndexedMesh) -> Option<DVec3> {
    if old.triangles != new.triangles || old.positions.len() != new.positions.len() {
        return None;
    }
    let by = DVec3::from(*new.positions.first()?) - DVec3::from(*old.positions.first()?);
    old.positions
        .iter()
        .zip(&new.positions)
        .all(|(o, n)| (DVec3::from(*n) - DVec3::from(*o) - by).abs().max_element() < EPS)
        .then_some(by)
}

/// Усі частини ті самі й так само стоять одна відносно одної.
fn same_shape(old: &Object, new: &Object, pairs: &[(usize, usize)]) -> bool {
    // Частину повернула чи змасштабувала людина: розташування лишається її, важить лише сітка.
    if pairs.iter().any(|&(o, n)| !same_linear(old.volumes[o].transform, new.volumes[n].transform)) {
        return pairs
            .iter()
            .all(|&(o, n)| mesh_shift(&old.volumes[o].mesh, &new.volumes[n].mesh).is_some());
    }
    let mut common: Option<DVec3> = None;
    pairs.iter().all(|&(o, n)| {
        let (o, n) = (&old.volumes[o], &new.volumes[n]);
        let Some(by) = mesh_shift(&o.mesh, &n.mesh) else { return false };
        let moved = n.transform.transform_point3(by) - o.transform.translation;
        (moved - *common.get_or_insert(moved)).abs().max_element() < EPS
    })
}

fn same_linear(a: DAffine3, b: DAffine3) -> bool {
    a.matrix3.abs_diff_eq(b.matrix3, 1e-6)
}

fn paint_kind(key: &str) -> Option<&'static str> {
    Some(match key.rsplit(':').next()? {
        "paint_supports" | "custom_supports" => "supports",
        "paint_seam" | "custom_seam" => "seam",
        "paint_color" | "mmu_segmentation" => "color",
        "paint_fuzzy_skin" | "fuzzy_skin" => "fuzzy skin",
        _ => return None,
    })
}

/// Службові ключі частини у 3MF, які не є налаштуваннями друку.
fn is_setting(key: &str) -> bool {
    !key.starts_with("source_") && !matches!(key, "matrix" | "part_type" | "volume_type" | "name")
}

fn config_differences(
    part: Option<String>,
    project: &Config,
    file: &Config,
    out: &mut Vec<SettingDifference>,
) {
    out.extend(file.iter().filter(|(k, v)| is_setting(k) && project.get(*k) != Some(*v)).map(
        |(key, value)| SettingDifference {
            part: part.clone(),
            key: key.clone(),
            project: project.get(key).cloned(),
            file: value.clone(),
        },
    ));
}

fn same_ranges(a: &[&LayerRange], b: &[&LayerRange]) -> bool {
    a.len() == b.len()
        && a.iter().all(|a| {
            b.iter().any(|b| {
                (a.min_z - b.min_z).abs() < EPS && (a.max_z - b.max_z).abs() < EPS && a.config == b.config
            })
        })
}
