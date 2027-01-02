//! Налаштування проєкту під іншу схему: що рушій не прийме і чим це замінити. Сторінка сумісності
//! застосунку й нарізка беруть звідси той самий звіт.
use std::collections::HashSet;

use anyhow::Result;
use project::{LayerRange, Object, Project, Volume};
use serde_json::{Map, Value};
use settings::{ConfigSet, MigrationReport, MigrationStatus, Schema, Scope};
use slicer::SliceWarning;

#[derive(Clone, Debug, PartialEq)]
enum Target {
    Global,
    Object(u32),
    Volume(u32, usize),
    Range(u32, usize),
}
#[derive(Clone)]
pub struct Config {
    target: Target,
    label: String,
    values: Map<String, Value>,
    scope: Scope,
}
fn scoped(config: &project::Config) -> Map<String, Value> {
    config
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect()
}
/// Де в проєкті лежить набір налаштувань — щоб назвати його мовою того, хто читає.
pub enum Place<'a> {
    Project,
    Object(&'a Object),
    Part(&'a Object, usize, &'a Volume),
    Range(&'a Object, usize, &'a LayerRange),
}

fn configs(project: &Project, label: impl Fn(Place<'_>) -> String) -> Vec<Config> {
    let mut configs = vec![Config {
        target: Target::Global,
        label: label(Place::Project),
        values: project.config.clone(),
        scope: Scope::Global,
    }];
    for object in &project.objects {
        configs.push(Config {
            target: Target::Object(object.id),
            label: label(Place::Object(object)),
            values: scoped(&object.config),
            scope: Scope::Object,
        });
        for (index, volume) in object.volumes.iter().enumerate() {
            configs.push(Config {
                target: Target::Volume(object.id, index),
                label: label(Place::Part(object, index, volume)),
                values: scoped(&volume.config),
                scope: Scope::Region,
            });
        }
        for (index, range) in project.object_layer_ranges(object.id).unwrap_or_default().into_iter().enumerate() {
            configs.push(Config {
                target: Target::Range(object.id, index),
                label: label(Place::Range(object, index, range)),
                values: scoped(&range.config),
                scope: Scope::Region,
            });
        }
    }
    for config in &mut configs {
        config.values.retain(|key, _| !settings::is_metadata_key(key));
    }
    configs
}

/// Що в налаштуваннях проєкту не підходить схемі; назви місць — з `label`.
pub fn report(project: &Project, schema: &Schema, label: impl Fn(Place<'_>) -> String) -> (Vec<Config>, MigrationReport) {
    let configs = configs(project, label);
    let references = configs
        .iter()
        .map(|c| ConfigSet { label: &c.label, scope: c.scope, values: &c.values })
        .collect::<Vec<_>>();
    let defaults = schema.options.iter().map(|(k, v)| (k.clone(), v.default.clone())).collect();
    let report = settings::preview_migration(&references, schema, &defaults);
    (configs, report)
}

pub fn apply(
    project: &Project,
    configs: &[Config],
    report: &MigrationReport,
    selected: &HashSet<usize>,
) -> Result<Project> {
    let mut next = project.clone();
    for &index in selected {
        let entry = report
            .entries
            .get(index)
            .ok_or_else(|| anyhow::anyhow!("невідомий пункт міграції"))?;
        let value = entry
            .proposed_value
            .clone()
            .ok_or_else(|| anyhow::anyhow!("немає безпечної заміни"))?;
        let config = configs
            .iter()
            .find(|c| c.label == entry.label)
            .ok_or_else(|| anyhow::anyhow!("не знайдено область налаштування"))?;
        let current = match config.target {
            Target::Global => project.config.get(&entry.key).cloned(),
            Target::Object(id) => project
                .object(id)
                .ok()
                .and_then(|o| o.config.get(&entry.key))
                .cloned()
                .map(Value::String),
            Target::Volume(id, i) => project
                .object(id)
                .ok()
                .and_then(|o| o.volumes.get(i))
                .and_then(|v| v.config.get(&entry.key))
                .cloned()
                .map(Value::String),
            Target::Range(id, i) => project
                .object_layer_ranges(id)
                .and_then(|r| r.get(i).and_then(|r| r.config.get(&entry.key)).cloned())
                .map(Value::String),
        };
        anyhow::ensure!(
            current.as_ref() == Some(&entry.old_value),
            "Проєкт змінився після аналізу: {}",
            entry.key
        );
        let text = match &value {
            Value::String(v) => v.clone(),
            _ => value.to_string(),
        };
        match config.target {
            Target::Global => {
                next.config.insert(entry.key.clone(), value);
            }
            Target::Object(id) => {
                let mut values = next.object(id)?.config.clone();
                values.insert(entry.key.clone(), text);
                next.set_object_config(id, values)?;
            }
            Target::Volume(id, i) => {
                let mut values = next.object(id)?.volumes[i].config.clone();
                values.insert(entry.key.clone(), text);
                next.set_volume_config(id, i, values)?;
            }
            Target::Range(id, i) => {
                let mut ranges = next
                    .object_layer_ranges(id)
                    .unwrap_or_default()
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>();
                ranges[i].config.insert(entry.key.clone(), text);
                next.set_layer_ranges(id, ranges)?;
            }
        }
    }
    Ok(next)
}

/// Назва місця, яка лише відрізняє його від інших.
fn key(place: Place<'_>) -> String {
    match place {
        Place::Project => "project".into(),
        Place::Object(o) => format!("object {}", o.id),
        Place::Part(o, index, _) => format!("object {} part {}", o.id, index + 1),
        Place::Range(o, index, _) => format!("object {} height range {}", o.id, index + 1),
    }
}

/// Копія проєкту для рушія з цією схемою: значення, які він відхилить (наприклад `-1` з Bambu у
/// полях Orca з межею від 0), замінено його типовими. `None` — замінювати нічого.
pub fn for_engine(project: &Project, schema: &Schema) -> Result<Option<(Project, Vec<SliceWarning>)>> {
    let (configs, report) = report(project, schema, key);
    let selected: HashSet<usize> = report
        .entries
        .iter()
        .enumerate()
        // Лише числові поля поза межами: їх рушій відхиляє. Переліки й прапорці
        // Orca перекладає сама за змістом (`1` → `enabled`, `enabled` → `ensure_all`),
        // а типове значення замість них змінило б поведінку (дуги → вимкнено).
        .filter(|(_, e)| {
            use settings::OptionType::*;
            e.status == MigrationStatus::Invalid
                && e.proposed_value.is_some()
                && schema.options.get(&e.key).is_some_and(|d| {
                    matches!(d.kind, Float | Floats | Int | Ints | Percent | Percents | FloatOrPercent | FloatsOrPercents)
                })
        })
        .map(|(i, _)| i)
        .collect();
    if selected.is_empty() {
        return Ok(None);
    }
    let migrated = apply(project, &configs, &report, &selected)?;
    // Масиви значень (на кожен філамент) — через кому, як у конфігах рушія.
    let show = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            items.iter().map(|i| i.as_str().map_or_else(|| i.to_string(), str::to_owned)).collect::<Vec<_>>().join(",")
        }
        other => other.to_string(),
    };
    let mut changes: Vec<SliceWarning> = selected
        .iter()
        .filter_map(|&i| report.entries.get(i))
        .map(|e| SliceWarning::Substitution {
            key: e.key.clone(),
            old: show(&e.old_value),
            new: e.proposed_value.as_ref().map(show).unwrap_or_default(),
        })
        .collect();
    changes.sort_by_key(|a| a.to_string());
    changes.dedup();
    Ok(Some((migrated, changes)))
}

/// Параметри об’єктів, частин і діапазонів висот, яких рушій не знає. Конфіг проєкту не
/// розглядається: у файлі чужого рушія таких там завжди багато.
pub(crate) fn unknown_in_parts(project: &Project, schema: &Schema) -> Vec<String> {
    let (_, report) = report(project, schema, key);
    let unknown = report.entries.into_iter().filter(|e| {
        e.status == MigrationStatus::Unsupported
            && e.label != key(Place::Project)
            // Решта ключів частин (`source_file`, `matrix`…) — не налаштування.
            && crate::session::schemas().iter().any(|(_, known)| known.options.contains_key(&e.key))
    });
    let unknown: std::collections::BTreeSet<_> = unknown.map(|e| e.key).collect();
    unknown.into_iter().collect()
}
