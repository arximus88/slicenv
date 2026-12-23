//! Файли 3MF, прив’язані до номера пластини чи порядкового номера об’єкта: мініатюри, паузи й
//! зміни кольору, змінна висота шару, вушка країв, розрізи. Проєкт їх не розбирає, тож зміна
//! складу пластин чи об’єктів мусить перенумерувати й ці записи.
use crate::{ObjectId, Plate, Project, XmlContent, XmlNode};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, sync::Arc};

type Archive = BTreeMap<String, Arc<[u8]>>;

const CUSTOM_GCODE: &str = "Metadata/custom_gcode_per_layer.xml";
const SLICE_INFO: &str = "Metadata/slice_info.config";
const FILAMENT_SEQUENCE: &str = "Metadata/filament_sequence.json";
const CUT_INFO: &str = "Metadata/cut_information.xml";
/// Рядки `object_id=<номер з 1>|…`.
pub(crate) const OBJECT_LINES: &[&str] = &["Metadata/layer_heights_profile.txt", "Metadata/brim_ear_points.txt"];

fn parse(bytes: &[u8]) -> Option<XmlNode> {
    XmlNode::parse(std::str::from_utf8(bytes).ok()?.into()).ok()
}

fn retain_elements(node: &mut XmlNode, mut keep: impl FnMut(&mut XmlNode) -> bool) {
    node.children.retain_mut(|c| match c {
        XmlContent::Element(n) => keep(n),
        _ => true,
    });
}

/// `Metadata/plate_2_small.png` → (`Metadata/plate_`, 2, `_small.png`).
fn plate_file(name: &str) -> Option<(&str, u32, &str)> {
    let base = name.strip_prefix("Metadata/")?;
    let prefix = ["plate_no_light_", "plate_", "top_", "pick_"].into_iter().find(|p| {
        base.strip_prefix(p).is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    })?;
    let start = "Metadata/".len() + prefix.len();
    let digits = name[start..].bytes().take_while(u8::is_ascii_digit).count();
    let number = name[start..start + digits].parse().ok()?;
    let suffix = &name[start + digits..];
    ["_small.png", ".png", ".json", ".gcode", ".gcode.md5"]
        .contains(&suffix)
        .then_some((&name[..start], number, suffix))
}

impl Project {
    /// Нова нумерація пластин у файлах архіву й конфігу; `None` — пластини більше немає.
    /// Викликати, коли `plates` уже нові, а їхні метадані ще посилаються на старі номери.
    pub(crate) fn renumber_plate_files(&mut self, map: impl Fn(u32) -> Option<u32>) {
        let rename = |name: &str| -> Option<String> {
            match plate_file(name) {
                Some((prefix, n, suffix)) => map(n).map(|n| format!("{prefix}{n}{suffix}")),
                None => Some(name.to_owned()),
            }
        };
        self.archive = std::mem::take(&mut self.archive)
            .into_iter()
            .filter_map(|(name, bytes)| Some((rename(&name)?, bytes)))
            .collect();
        for (file, tag) in [(CUSTOM_GCODE, "plate_info"), (SLICE_INFO, "metadata")] {
            let Some(mut xml) = self.archive.get(file).and_then(|b| parse(b)) else { continue };
            retain_elements(&mut xml, |plate| {
                if plate.local_name() != "plate" {
                    return true;
                }
                let attr = if tag == "plate_info" { "id" } else { "value" };
                let node = plate.children.iter_mut().find_map(|c| match c {
                    XmlContent::Element(n)
                        if n.local_name() == tag
                            && (attr == "id" || n.attr("key") == Some("index")) => Some(n),
                    _ => None,
                });
                let Some(node) = node else { return true };
                match node.attr(attr).and_then(|v| v.parse().ok()).map(&map) {
                    Some(Some(n)) => {
                        node.set(attr, n);
                        true
                    }
                    Some(None) => false,
                    None => true,
                }
            });
            self.archive.insert(file.into(), xml.to_xml().into_bytes().into());
        }
        if let Some(serde_json::Value::Object(old)) =
            self.archive.get(FILAMENT_SEQUENCE).and_then(|b| serde_json::from_slice(b).ok())
        {
            let new: serde_json::Map<_, _> = old
                .into_iter()
                .filter_map(|(key, value)| match key.strip_prefix("plate_").map(str::parse) {
                    Some(Ok(n)) => map(n).map(|n| (format!("plate_{n}"), value)),
                    _ => Some((key, value)),
                })
                .collect();
            let bytes = serde_json::Value::Object(new).to_string().into_bytes();
            self.archive.insert(FILAMENT_SEQUENCE.into(), bytes.into());
        }
        // Місце вежі очищення — масив за пластинами.
        for key in ["wipe_tower_x", "wipe_tower_y"] {
            let Some(serde_json::Value::Array(values)) = self.config.get_mut(key) else { continue };
            if values.len() < 2 {
                continue;
            }
            let mut moved: Vec<_> = std::mem::take(values)
                .into_iter()
                .zip(1..)
                .filter_map(|(v, n)| Some((map(n)?, v)))
                .collect();
            moved.sort_by_key(|(n, _)| *n);
            values.extend(moved.into_iter().map(|(_, v)| v));
        }
        let archive = &self.archive;
        let exists = |target: &str| archive.contains_key(target.trim_start_matches('/'));
        for metadata in self.plates.iter_mut().filter_map(|p| p.metadata.as_mut()) {
            retain_elements(metadata, |n| {
                let Some(value) = n.attr("value").filter(|v| plate_file(v).is_some()) else {
                    return true;
                };
                match rename(value).filter(|new| exists(new)) {
                    Some(new) => {
                        n.set("value", new);
                        true
                    }
                    None => false,
                }
            });
        }
        // Обкладинка файлу й зв’язки не мають вказувати на записи, яких уже немає.
        self.metadata
            .retain(|_, v| plate_file(v.trim_start_matches('/')).is_none() || exists(v));
        let rels: Vec<_> = archive
            .iter()
            .filter(|(name, _)| name.ends_with(".rels"))
            .filter_map(|(name, bytes)| {
                let mut xml = parse(bytes)?;
                let before = xml.children.len();
                retain_elements(&mut xml, |n| {
                    n.attr("Target").is_none_or(|t| {
                        plate_file(t.trim_start_matches('/')).is_none() || exists(t)
                    })
                });
                (xml.children.len() != before)
                    .then(|| (name.clone(), Arc::from(xml.to_xml().into_bytes())))
            })
            .collect();
        self.archive.extend(rels);
    }

    /// Окремий проєкт лише з пластиною `index`: її об’єкти на тих самих місцях, налаштування,
    /// паузи й мініатюри. Цей проєкт не змінюється.
    pub fn extract_plate(&self, index: u32) -> Result<Project> {
        let mut out = self.clone();
        let plate = out.plates.iter().find(|p| p.index == index).context("немає пластини")?;
        ensure!(!plate.objects.is_empty(), "на пластині немає об’єктів");
        let plate = plate.clone();
        for object in &mut out.objects {
            object.instances.retain(|i| i.plate == Some(index));
            for instance in &mut object.instances {
                instance.plate = Some(1);
            }
        }
        out.objects.retain(|o| !o.instances.is_empty());
        let kept: std::collections::BTreeSet<ObjectId> = out.objects.iter().map(|o| o.id).collect();
        out.layer_ranges.retain(|r| kept.contains(&r.source_object_id));
        out.plates = vec![Plate { index: 1, ..plate }];
        out.renumber_plate_files(|n| (n == index).then_some(1));
        out.sync_plates();
        Ok(out)
    }

    /// Номери об’єктів у файлах архіву — за поточним порядком: з вихідного файлу могли щось
    /// видалити чи переставити. Інакше змінна висота шару дістається сусідньому об’єкту.
    pub(crate) fn renumber_object_files(&self, entries: &mut Archive) {
        let order: Vec<Option<usize>> = self
            .source_order
            .iter()
            .map(|id| self.objects.iter().position(|o| o.id == *id).map(|i| i + 1))
            .collect();
        if order.iter().enumerate().all(|(i, new)| *new == Some(i + 1)) {
            return;
        }
        let map = |n: usize| n.checked_sub(1).and_then(|i| *order.get(i)?);
        for file in OBJECT_LINES {
            let Some(text) = entries.get(*file).and_then(|b| std::str::from_utf8(b).ok()) else {
                continue;
            };
            let mut out = String::with_capacity(text.len());
            for line in text.split_inclusive('\n') {
                let parsed = line
                    .strip_prefix("object_id=")
                    .and_then(|l| l.split_once('|'))
                    .and_then(|(n, rest)| Some((n.trim().parse::<usize>().ok()?, rest)));
                match parsed {
                    Some((n, rest)) => {
                        if let Some(n) = map(n) {
                            out += &format!("object_id={n}|{rest}");
                        }
                    }
                    None => out += line,
                }
            }
            entries.insert((*file).into(), out.into_bytes().into());
        }
        if let Some(mut xml) = entries.get(CUT_INFO).and_then(|b| parse(b)) {
            retain_elements(&mut xml, |n| {
                match n.attr("id").and_then(|v| v.parse().ok()).map(map) {
                    Some(Some(new)) if n.local_name() == "object" => {
                        n.set("id", new);
                        true
                    }
                    Some(None) if n.local_name() == "object" => false,
                    _ => true,
                }
            });
            entries.insert(CUT_INFO.into(), xml.to_xml().into_bytes().into());
        }
    }
}
