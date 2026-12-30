//! Паузи, зміни філаменту й власний G-code на шарі: `Metadata/custom_gcode_per_layer.xml`.
//!
//! Формат спільний для Bambu Studio й OrcaSlicer: для кожної пластини — `plate_info id`, записи
//! `layer` (`top_z` — висота верху шару, мм) і `mode`. Файл правиться на місці: чужі записи,
//! невідомі вузли, атрибути й оголошення XML лишаються.
use crate::{Project, VolumeKind, XmlContent, XmlNode};
use anyhow::{Context, Result, ensure};

pub(crate) const CUSTOM_GCODE: &str = "Metadata/custom_gcode_per_layer.xml";

/// Висоти, ближчі за це, — той самий шар, мм: у G-code висота має до трьох десяткових.
pub const SAME_Z: f64 = 0.005;

/// Номер типу запису (`type`), як у рушіях.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayerEventKind {
    /// Зміна кольору на принтері з одним філаментом.
    ColorChange,
    Pause,
    /// Перехід на інший філамент проєкту.
    ToolChange,
    /// Шаблон із профілю принтера.
    Template,
    Custom,
    /// Запис, типу якого Slicenv не знає.
    Other,
}

impl LayerEventKind {
    fn number(self) -> Option<u8> {
        Some(match self {
            Self::ColorChange => 0,
            Self::Pause => 1,
            Self::ToolChange => 2,
            Self::Template => 3,
            Self::Custom => 4,
            Self::Other => return None,
        })
    }

    fn from_attr(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("0") => Self::ColorChange,
            Some("1") => Self::Pause,
            Some("2") => Self::ToolChange,
            Some("3") => Self::Template,
            Some("4") => Self::Custom,
            _ => Self::Other,
        }
    }
}

/// Запис файлу. Порядковий номер серед записів `layer` пластини — у [`Project::layer_events`].
#[derive(Clone, Debug, PartialEq)]
pub struct PlateLayerEvent {
    /// Верх шару, перед друком якого діє подія, мм.
    pub top_z: f64,
    pub kind: LayerEventKind,
    /// Номер філаменту з 1.
    pub extruder: u32,
    pub color: String,
    pub gcode: String,
}

impl PlateLayerEvent {
    pub fn at(&self, z: f64) -> bool {
        (self.top_z - z).abs() < SAME_Z
    }

    fn read(node: &XmlNode) -> Option<Self> {
        let text = |key: &str| node.attr(key).unwrap_or_default().to_owned();
        Some(Self {
            top_z: node.attr("top_z")?.trim().parse().ok().filter(|z: &f64| z.is_finite())?,
            kind: LayerEventKind::from_attr(node.attr("type")),
            extruder: node.attr("extruder").and_then(|v| v.trim().parse().ok()).unwrap_or(1),
            color: text("color"),
            gcode: text("gcode"),
        })
    }
}

fn parse(text: &str) -> Result<XmlNode> {
    XmlNode::parse(text.into()).context("custom_gcode_per_layer.xml не читається")
}

fn is(content: &XmlContent, name: &str) -> bool {
    matches!(content, XmlContent::Element(n) if n.local_name() == name)
}

fn is_plate(node: &XmlNode, plate: u32) -> bool {
    node.local_name() == "plate"
        && node.element("plate_info").and_then(|n| n.attr("id")).and_then(|v| v.trim().parse().ok()) == Some(plate)
}

fn plate_mut(root: &mut XmlNode, plate: u32) -> Option<&mut XmlNode> {
    root.children.iter_mut().find_map(|c| match c {
        XmlContent::Element(n) if is_plate(n, plate) => Some(n),
        _ => None,
    })
}

/// Число без зайвих нулів: з повзунка приходить `f32`, і 3,2 не має стати 3,2000000477.
fn z_text(z: f64) -> String {
    let text = format!("{z:.5}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

impl Project {
    /// Записи пластини в порядку файлу. Запис без читної висоти пропущено; номер — місце серед
    /// усіх записів `layer`, його приймає [`Self::remove_layer_event`].
    pub fn layer_events(&self, plate: u32) -> Vec<(usize, PlateLayerEvent)> {
        let Some(root) = self
            .archive
            .get(CUSTOM_GCODE)
            .and_then(|b| std::str::from_utf8(b).ok())
            .and_then(|text| parse(text).ok())
        else {
            return Vec::new();
        };
        root.elements()
            .filter(|n| is_plate(n, plate))
            .take(1)
            .flat_map(|n| n.elements().filter(|c| c.local_name() == "layer").enumerate())
            .filter_map(|(i, n)| Some((i, PlateLayerEvent::read(n)?)))
            .collect()
    }

    /// Додає запис на пластину; порядок за висотою зберігається.
    pub fn add_layer_event(&mut self, plate: u32, event: &PlateLayerEvent) -> Result<()> {
        ensure!(self.plates.iter().any(|p| p.index == plate), "немає пластини {plate}");
        ensure!(event.top_z.is_finite() && event.top_z > 0.0, "висота шару має бути більшою за нуль");
        let kind = event.kind.number().context("невідомий тип події шару")?;
        self.edit_custom_gcode(|root| {
            if plate_mut(root, plate).is_none() {
                let mut info = XmlNode::new("plate_info");
                info.set("id", plate);
                let mut node = XmlNode::new("plate");
                node.push(info);
                root.push(node);
            }
            let node = plate_mut(root, plate).expect("пластину щойно додано");
            let mut layer = XmlNode::new("layer");
            layer.set("top_z", z_text(event.top_z));
            layer.set("type", kind);
            layer.set("extruder", event.extruder);
            layer.set("color", &event.color);
            layer.set("extra", "");
            layer.set("gcode", &event.gcode);
            let above = |c: &XmlContent| match c {
                XmlContent::Element(n) if n.local_name() == "layer" => {
                    n.attr("top_z").and_then(|v| v.trim().parse::<f64>().ok()).is_some_and(|z| z > event.top_z)
                }
                _ => false,
            };
            let after = |name| node.children.iter().rposition(|c| is(c, name)).map(|i| i + 1);
            let at = node.children.iter().position(above).or_else(|| after("layer")).or_else(|| after("plate_info"));
            node.children.insert(at.unwrap_or(0), XmlContent::Element(layer));
            // Без режиму рушій не знає, для якого набору філаментів зроблено записи.
            if node.element("mode").is_none() {
                let mut mode = XmlNode::new("mode");
                mode.set("value", if event.kind == LayerEventKind::ToolChange { "MultiAsSingle" } else { "SingleExtruder" });
                node.push(mode);
            }
            Ok(())
        })
    }

    /// Прибирає запис `layer` за його номером на пластині.
    pub fn remove_layer_event(&mut self, plate: u32, index: usize) -> Result<()> {
        self.edit_custom_gcode(|root| {
            let node = plate_mut(root, plate).context("на пластині немає подій шарів")?;
            let at = node
                .children
                .iter()
                .enumerate()
                .filter(|(_, c)| is(c, "layer"))
                .map(|(i, _)| i)
                .nth(index)
                .context("події шару вже немає")?;
            node.children.remove(at);
            Ok(())
        })
    }

    /// Філаменти (з 1), якими друкуються моделі пластини за своїми налаштуваннями, діапазонами висот
    /// і розфарбуванням; події шарів не рахуються. Розфарбована модель дає щонайменше два номери.
    pub fn plate_filaments(&self, plate: u32) -> Vec<u32> {
        let own = |c: &crate::Config| c.get("extruder").and_then(|v| v.trim().parse::<u32>().ok()).filter(|n| *n > 0);
        let mut out = Vec::new();
        for object in self.objects.iter().filter(|o| o.instances.iter().any(|i| i.plate == Some(plate))) {
            let common = own(&object.config).unwrap_or(1);
            for volume in object.volumes.iter().filter(|v| matches!(v.kind, VolumeKind::Part | VolumeKind::Modifier)) {
                let n = own(&volume.config);
                // Модифікатор без власного філаменту нічого не міняє.
                out.extend(if volume.kind == VolumeKind::Part { Some(n.unwrap_or(common)) } else { n });
                let paint = |key: &String| key.ends_with("paint_color") || key.ends_with("mmu_segmentation");
                if volume.mesh.triangle_attributes.values().any(|a| a.keys().any(paint)) {
                    out.extend([common, common + 1]);
                }
            }
            out.extend(self.layer_ranges_for_object(object.id).iter().flatten().filter_map(|r| own(&r.config)));
        }
        let mut seen = std::collections::BTreeSet::new();
        out.retain(|n| seen.insert(*n));
        out
    }

    /// Чи відрізняються проєкти лише подіями шарів: геометрія й налаштування ті самі.
    pub fn differs_only_in_layer_events(&self, other: &Project) -> bool {
        if self.archive.get(CUSTOM_GCODE) == other.archive.get(CUSTOM_GCODE) {
            return false;
        }
        let mut same = other.clone();
        match self.archive.get(CUSTOM_GCODE) {
            Some(bytes) => same.archive.insert(CUSTOM_GCODE.into(), bytes.clone()),
            None => same.archive.remove(CUSTOM_GCODE),
        };
        same == *self
    }

    /// Байти файлу подій: однаковий `Arc` — той самий вміст.
    pub fn layer_events_source(&self) -> Option<&std::sync::Arc<[u8]>> {
        self.archive.get(CUSTOM_GCODE)
    }

    fn edit_custom_gcode(&mut self, edit: impl FnOnce(&mut XmlNode) -> Result<()>) -> Result<()> {
        const NEW: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<custom_gcodes_per_layer/>\n";
        let text = match self.archive.get(CUSTOM_GCODE) {
            Some(bytes) => std::str::from_utf8(bytes).context("custom_gcode_per_layer.xml не в UTF-8")?,
            None => NEW,
        };
        let mut root = parse(text)?;
        // `XmlNode` починається з кореня; усе до нього (оголошення, коментарі) — дослівно.
        let head = text.find(&format!("<{}", root.name)).map_or("", |i| &text[..i]).to_owned();
        edit(&mut root)?;
        self.archive.insert(CUSTOM_GCODE.into(), (head + &root.to_xml()).into_bytes().into());
        Ok(())
    }
}
