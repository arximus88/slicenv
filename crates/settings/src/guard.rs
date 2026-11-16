//! Запобіжники налаштувань: очевидно помилкові поєднання значень принтера, філаменту й
//! процесу до нарізки, з виправленням там, де воно однозначне.
//!
//! Межі взято з того, що самі рушії вважають помилкою (`Print::validate` у Bambu Studio /
//! OrcaSlicer: шар не товщий за сопло, ширина лінії більша за висоту шару, стіл з
//! температурою 0 для філаменту) і що їхній GUI виправляє діалогом (`ConfigManipulation`:
//! режим вази, нульовий перший шар, температура поза діапазоном філаменту). CLI цих
//! діалогів не має, тож без нас людина дізнається про них лише з невдалої нарізки.
//!
//! Правило, яке не може прочитати значення (ключа немає, `nil`, інший тип), мовчить.
//! Перевірка — чиста функція без GUI: нею користуються і док «Друк», і MCP.

use serde_json::{Map, Value};

use crate::{EditablePreset, PresetType, Schema, TypedValue};

/// Звідки брати значення одного профілю.
pub trait Lookup {
    fn lookup(&self, key: &str) -> Option<&Value>;
    /// Значення змінене людиною чи проєктом, а не взяте з системного профілю як є.
    fn is_edited(&self, _key: &str) -> bool {
        true
    }
}

impl Lookup for Map<String, Value> {
    fn lookup(&self, key: &str) -> Option<&Value> {
        self.get(key)
    }
}

/// Значення профілю з правками, без типових значень схеми: ключа, якого профіль не задає,
/// для перевірок немає (типове «0.07 мм» схеми — не межа конкретного принтера).
impl Lookup for EditablePreset<'_> {
    fn lookup(&self, key: &str) -> Option<&Value> {
        self.value(key)
    }
    fn is_edited(&self, key: &str) -> bool {
        self.is_dirty(key)
    }
}

/// Фактичні значення для перевірки.
pub struct Inputs<'a> {
    pub schema: &'a Schema,
    pub machine: &'a dyn Lookup,
    pub filament: &'a dyn Lookup,
    pub process: &'a dyn Lookup,
    /// Тип пластини (`curr_bed_type`), вибраний для нарізки.
    pub bed_type: Option<&'a str>,
    /// Рушій перевіряє стіл для цього принтера: Bambu Studio — завжди, OrcaSlicer — для
    /// принтерів Bambu Lab (решту видно з `support_multi_bed_types` у профілі).
    pub checks_bed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Рушій відмовить або друк майже напевно невдалий.
    Error,
    /// Ризиковано, але буває свідомим вибором.
    Warning,
}

/// Що саме не так; числа — у [`Issue`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    LayerZero,
    LayerAboveNozzle,
    LayerAboveMax,
    LayerBelowMin,
    FirstLayerZero,
    FirstLayerAboveNozzle,
    /// Ширина лінії не більша за висоту шару (рушій: «Too small line width»).
    LineNotWiderThanLayer,
    LineNarrow,
    LineWide,
    NoWalls,
    NoTopLayers,
    NoBottomLayers,
    NozzleTempOutOfRange,
    FirstLayerTempOutOfRange,
    /// Для вибраного столу філамент має температуру 0 — рушій каже «does not support filament».
    BedNotSupported,
    /// Режим вази з налаштуваннями, які GUI рушія сам виправив би діалогом.
    SpiralConflicts,
}

/// Одна зміна значення.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Change {
    pub kind: PresetType,
    pub key: String,
    pub value: Value,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Issue {
    pub rule: Rule,
    pub severity: Severity,
    /// Профіль і параметр, до якого вести «Показати».
    pub kind: PresetType,
    pub key: String,
    /// Інші параметри, яких стосується зауваження (режим вази — усі конфліктні).
    pub related: Vec<String>,
    /// Поточне значення (мм, °C, % — за правилом).
    pub value: f64,
    /// Межа, яку порушено; для діапазону температур — нижня.
    pub limit: f64,
    /// Верхня межа діапазону температур.
    pub high: f64,
    pub nozzle: f64,
    /// Тип столу для [`Rule::BedNotSupported`].
    pub bed: Option<String>,
    /// Що поставити кнопкою «Виправити»; порожньо — однозначного виправлення немає.
    pub fix: Vec<Change>,
}

impl Issue {
    fn new(rule: Rule, severity: Severity, kind: PresetType, key: &str) -> Self {
        Self {
            rule,
            severity,
            kind,
            key: key.to_owned(),
            related: Vec::new(),
            value: 0.,
            limit: 0.,
            high: 0.,
            nozzle: 0.,
            bed: None,
            fix: Vec::new(),
        }
    }

    fn numbers(mut self, value: f64, limit: f64, nozzle: f64) -> Self {
        self.value = value;
        self.limit = limit;
        self.nozzle = nozzle;
        self
    }

    /// Опис англійською для агентів (MCP); GUI пише власний, перекладний.
    pub fn message(&self) -> String {
        let (v, l, h, d) = (num(self.value), num(self.limit), num(self.high), num(self.nozzle));
        match self.rule {
            Rule::LayerZero => "Layer height is 0 mm: nothing can be sliced.".into(),
            Rule::LayerAboveNozzle => format!(
                "Layer height {v} mm exceeds the {d} mm nozzle diameter: the engine refuses to slice."
            ),
            Rule::LayerAboveMax => format!(
                "Layer height {v} mm is above {l} mm, the maximum for the {d} mm nozzle: layers bond poorly."
            ),
            Rule::LayerBelowMin => format!(
                "Layer height {v} mm is below {l} mm, the minimum for the {d} mm nozzle: extrusion gets uneven."
            ),
            Rule::FirstLayerZero => "First layer height is 0 mm: nothing can be sliced.".into(),
            Rule::FirstLayerAboveNozzle => format!(
                "First layer height {v} mm exceeds the {d} mm nozzle diameter: the engine refuses to slice."
            ),
            Rule::LineNotWiderThanLayer => format!(
                "Line width {v} mm ({keys}) is not wider than the {l} mm layer height: the engine refuses to slice.",
                keys = self.related.join(", ")
            ),
            Rule::LineNarrow => format!(
                "Line width {v} mm ({keys}) is under 60 % of the {d} mm nozzle: lines come out thin and weak.",
                keys = self.related.join(", ")
            ),
            Rule::LineWide => format!(
                "Line width {v} mm ({keys}) is over 2 × the {d} mm nozzle: the nozzle cannot press such a line evenly.",
                keys = self.related.join(", ")
            ),
            Rule::NoWalls => "0 walls: the part has no outer surface, only infill.".into(),
            Rule::NoTopLayers => format!(
                "0 top shell layers with {v} % infill: the top surface stays open."
            ),
            Rule::NoBottomLayers => format!(
                "0 bottom shell layers with {v} % infill: the first layer is sparse and will not hold on the bed."
            ),
            Rule::NozzleTempOutOfRange => format!(
                "Nozzle temperature {v} °C is outside the filament range {l}–{h} °C."
            ),
            Rule::FirstLayerTempOutOfRange => format!(
                "First layer nozzle temperature {v} °C is outside the filament range {l}–{h} °C."
            ),
            Rule::BedNotSupported => format!(
                "The filament does not support the {} (bed temperature 0 °C): the engine refuses to slice.",
                self.bed.as_deref().unwrap_or("selected plate")
            ),
            Rule::SpiralConflicts => format!(
                "Spiral vase needs 1 wall, 0 top layers, 0 % infill, no support and a traditional timelapse; conflicting: {}.",
                self.related.join(", ")
            ),
        }
    }
}

/// Число без хвоста нулів: 0.2, 0.28, 220.
pub fn num(n: f64) -> String {
    let s = format!("{:.3}", n);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

fn round(n: f64, step: f64) -> f64 {
    (n / step).round() * step
}

/// Ключ температури філаменту для типу столу, як `get_bed_temp_key` рушія.
pub fn bed_temp_key(bed_type: &str) -> Option<&'static str> {
    Some(match bed_type {
        "Cool Plate" => "cool_plate_temp",
        "Engineering Plate" => "eng_plate_temp",
        "High Temp Plate" => "hot_plate_temp",
        "Textured PEI Plate" => "textured_plate_temp",
        "Textured Cool Plate" => "textured_cool_plate_temp",
        "Supertack Plate" => "supertack_plate_temp",
        _ => return None,
    })
}

/// Ширини ліній, які перевіряє сам рушій.
pub const LINE_WIDTH_KEYS: &[&str] = &[
    "line_width",
    "outer_wall_line_width",
    "inner_wall_line_width",
    "sparse_infill_line_width",
    "internal_solid_infill_line_width",
    "top_surface_line_width",
    "initial_layer_line_width",
    "support_line_width",
];

struct Reader<'a> {
    inputs: &'a Inputs<'a>,
}

impl Reader<'_> {
    fn source(&self, kind: PresetType) -> &dyn Lookup {
        match kind {
            PresetType::Machine => self.inputs.machine,
            PresetType::Filament => self.inputs.filament,
            PresetType::Process => self.inputs.process,
        }
    }

    fn wire(&self, kind: PresetType, key: &str) -> Option<&Value> {
        self.source(kind).lookup(key)
    }

    /// Значення першого екструдера / філаменту, розібране схемою.
    fn typed(&self, kind: PresetType, key: &str) -> Option<TypedValue> {
        let wire = self.wire(kind, key)?;
        match self.inputs.schema.parse(key, wire).ok()?.typed().clone() {
            TypedValue::Vector(items) => items.into_iter().next(),
            other => Some(other),
        }
        .filter(|v| *v != TypedValue::Nil)
    }

    /// Усі значення вектора (діаметри сопел кількох екструдерів).
    fn all(&self, kind: PresetType, key: &str) -> Vec<f64> {
        let Some(wire) = self.wire(kind, key) else { return Vec::new() };
        match self.inputs.schema.parse(key, wire).map(|p| p.typed().clone()) {
            Ok(TypedValue::Vector(items)) => items.iter().filter_map(number).collect(),
            Ok(other) => number(&other).into_iter().collect(),
            Err(_) => Vec::new(),
        }
    }

    fn number(&self, kind: PresetType, key: &str) -> Option<f64> {
        self.typed(kind, key).as_ref().and_then(number)
    }

    fn int(&self, kind: PresetType, key: &str) -> Option<i64> {
        match self.typed(kind, key)? {
            TypedValue::Integer(n) => Some(n),
            _ => None,
        }
    }

    fn flag(&self, kind: PresetType, key: &str) -> Option<bool> {
        match self.typed(kind, key)? {
            TypedValue::Bool(b) => Some(b),
            _ => None,
        }
    }

    fn percent(&self, kind: PresetType, key: &str) -> Option<f64> {
        match self.typed(kind, key)? {
            TypedValue::Percent(n) => Some(n),
            _ => None,
        }
    }

    /// Ширина в мм: відсоток — від діаметра сопла (OrcaSlicer), 0 — автоматично (`None`).
    fn width(&self, key: &str, nozzle: f64) -> Option<f64> {
        match self.typed(PresetType::Process, key)? {
            TypedValue::Float(n) => Some(n),
            TypedValue::Percent(p) => Some(p / 100. * nozzle),
            _ => None,
        }
        .filter(|w| *w > 0.)
    }

    /// Значення для запису: вектор — лише перший елемент, решта лишається.
    fn change(&self, kind: PresetType, key: &str, value: TypedValue) -> Option<Change> {
        let schema = self.inputs.schema;
        let def = schema.options.get(key)?;
        let typed = match (self.wire(kind, key), def.vector) {
            (Some(wire), true) => match schema.parse(key, wire).ok()?.typed().clone() {
                TypedValue::Vector(mut items) if !items.is_empty() => {
                    items[0] = value;
                    TypedValue::Vector(items)
                }
                _ => TypedValue::Vector(vec![value]),
            },
            _ => value,
        };
        let value = schema.format(key, &typed).ok()?;
        Some(Change { kind, key: key.to_owned(), value })
    }

    fn float_change(&self, kind: PresetType, key: &str, n: f64) -> Option<Change> {
        let atom = match self.inputs.schema.options.get(key)?.kind.scalar() {
            crate::OptionType::Int => TypedValue::Integer(n.round() as i64),
            crate::OptionType::Percent => TypedValue::Percent(n),
            // Через текст: 280 × 0.001 у f64 — не рівно 0.28.
            _ => TypedValue::Float(num(n).parse().ok()?),
        };
        self.change(kind, key, atom)
    }
}

fn number(v: &TypedValue) -> Option<f64> {
    match v {
        TypedValue::Float(n) | TypedValue::Percent(n) => Some(*n),
        TypedValue::Integer(n) => Some(*n as f64),
        _ => None,
    }
}

const EPS: f64 = 1e-6;

/// Усі зауваження: спершу помилки, далі попередження, у порядку правил.
pub fn check(inputs: &Inputs<'_>) -> Vec<Issue> {
    let _profile = crate::profile::Span::new("settings::guard");
    let r = Reader { inputs };
    let mut out = Vec::new();
    use PresetType::{Filament, Machine, Process};

    // Найтонше сопло: шар і перший шар не можуть бути товщими за нього.
    let nozzle = r
        .all(Machine, "nozzle_diameter")
        .into_iter()
        .filter(|d| *d > 0.)
        .reduce(f64::min);
    let positive = |n: Option<f64>| n.filter(|n| *n > EPS);
    let max_layer = positive(r.number(Machine, "max_layer_height"));
    let min_layer = positive(r.number(Machine, "min_layer_height"));
    let layer = r.number(Process, "layer_height");
    let spiral = r.flag(Process, "spiral_mode").unwrap_or(false);

    if let (Some(h), Some(d)) = (layer, nozzle) {
        // Межа з профілю принтера; без неї — 80 % і 20 % діаметра (типові межі рушіїв).
        let max = max_layer.filter(|m| *m <= d + EPS).unwrap_or(round(d * 0.8, 0.01));
        let min = min_layer.unwrap_or(round(d * 0.2, 0.01)).min(max);
        let fix = |n: f64| r.float_change(Process, "layer_height", n);
        if h <= EPS {
            let mut issue = Issue::new(Rule::LayerZero, Severity::Error, Process, "layer_height")
                .numbers(h, min, d);
            issue.fix.extend(fix(round(d * 0.5, 0.01).clamp(min, max)));
            out.push(issue);
        } else if h > d + EPS {
            let mut issue = Issue::new(Rule::LayerAboveNozzle, Severity::Error, Process, "layer_height")
                .numbers(h, max, d);
            issue.fix.extend(fix(max));
            out.push(issue);
        } else if h > max + EPS {
            let mut issue = Issue::new(Rule::LayerAboveMax, Severity::Warning, Process, "layer_height")
                .numbers(h, max, d);
            issue.fix.extend(fix(max));
            out.push(issue);
        } else if h < min - EPS {
            let mut issue = Issue::new(Rule::LayerBelowMin, Severity::Warning, Process, "layer_height")
                .numbers(h, min, d);
            issue.fix.extend(fix(min));
            out.push(issue);
        }
    }

    if let (Some(h), Some(d)) = (r.number(Process, "initial_layer_print_height"), nozzle) {
        let fix = round(d * 0.5, 0.01);
        let rule = if h <= EPS {
            Some(Rule::FirstLayerZero)
        } else if h > d + EPS {
            Some(Rule::FirstLayerAboveNozzle)
        } else {
            None
        };
        if let Some(rule) = rule {
            let mut issue = Issue::new(rule, Severity::Error, Process, "initial_layer_print_height")
                .numbers(h, d, d);
            issue.fix.extend(r.float_change(Process, "initial_layer_print_height", fix));
            out.push(issue);
        }
    }

    if let Some(d) = nozzle {
        // Шар, який сам уже має зауваження, не множить їх на кожну ширину.
        let against = layer.filter(|h| *h > EPS && *h <= d + EPS);
        let supports = r.flag(Process, "enable_support") == Some(true)
            || r.int(Process, "raft_layers").is_some_and(|n| n > 0);
        // Одне зауваження на правило: ширини зазвичай хибні разом (профіль для іншого сопла).
        let mut groups: Vec<(Rule, Severity, f64, Vec<(&str, f64)>)> = Vec::new();
        for key in LINE_WIDTH_KEYS {
            // Ширину підтримок рушій перевіряє, лише коли підтримки є.
            if *key == "support_line_width" && !supports {
                continue;
            }
            let Some(w) = r.width(key, d) else { continue };
            // Рушій порівнює з висотою шару всі, крім ширини першого шару.
            let (rule, severity, limit) = if *key != "initial_layer_line_width"
                && against.is_some_and(|h| w <= h + EPS)
            {
                (Rule::LineNotWiderThanLayer, Severity::Error, against.unwrap_or_default())
            } else if w > d * 2. + EPS {
                (Rule::LineWide, Severity::Warning, d * 2.)
            } else if w < d * 0.6 - EPS {
                (Rule::LineNarrow, Severity::Warning, d * 0.6)
            } else {
                continue;
            };
            match groups.iter_mut().find(|g| g.0 == rule) {
                Some(group) => group.3.push((key, w)),
                None => groups.push((rule, severity, limit, vec![(key, w)])),
            }
        }
        for (rule, severity, limit, widths) in groups {
            let extreme = widths.iter().map(|(_, w)| *w);
            let value = if rule == Rule::LineWide {
                extreme.fold(f64::MIN, f64::max)
            } else {
                extreme.fold(f64::MAX, f64::min)
            };
            let mut issue = Issue::new(rule, severity, Process, widths[0].0).numbers(value, limit, d);
            issue.related = widths.iter().map(|(k, _)| (*k).to_owned()).collect();
            // 0 — «автоматично»: рушій бере ширину від сопла чи загальну `line_width`.
            issue.fix = widths.iter().filter_map(|(k, _)| r.float_change(Process, k, 0.)).collect();
            out.push(issue);
        }
    }

    let density = r.percent(Process, "sparse_infill_density");
    let lh = layer.filter(|h| *h > EPS);
    let shells = |thickness_key: &str, fallback: f64| {
        let thickness = positive(r.number(Process, thickness_key)).unwrap_or(fallback);
        lh.map_or(3., |h| ((thickness / h) - EPS).ceil().max(3.))
    };
    // Пелетні принтери (Ginger G1, сопла 1.2–8 мм) свідомо друкують без верху й низу.
    let pellet = r.flag(Machine, "pellet_modded_printer") == Some(true);
    if !spiral {
        if r.int(Process, "wall_loops") == Some(0) {
            let mut issue = Issue::new(Rule::NoWalls, Severity::Warning, Process, "wall_loops");
            issue.fix.extend(r.float_change(Process, "wall_loops", 2.));
            out.push(issue);
        }
        if let Some(p) = density.filter(|p| *p < 100. - EPS && !pellet) {
            if r.int(Process, "top_shell_layers") == Some(0) {
                let mut issue = Issue::new(Rule::NoTopLayers, Severity::Warning, Process, "top_shell_layers")
                    .numbers(p, 0., nozzle.unwrap_or_default());
                issue.fix.extend(r.float_change(Process, "top_shell_layers", shells("top_shell_thickness", 0.8)));
                out.push(issue);
            }
            if r.int(Process, "bottom_shell_layers") == Some(0) {
                let mut issue =
                    Issue::new(Rule::NoBottomLayers, Severity::Warning, Process, "bottom_shell_layers")
                        .numbers(p, 0., nozzle.unwrap_or_default());
                issue.fix.extend(r.float_change(
                    Process,
                    "bottom_shell_layers",
                    shells("bottom_shell_thickness", 0.6),
                ));
                out.push(issue);
            }
        }
    }

    // Діапазон філаменту: без обох меж або з переплутаними межами (сам рушій про це
    // попереджає окремо) правило мовчить.
    let low = positive(r.number(Filament, "nozzle_temperature_range_low"));
    let high = positive(r.number(Filament, "nozzle_temperature_range_high"));
    if let (Some(low), Some(high)) = (low, high)
        && low <= high
    {
        for (key, rule) in [
            ("nozzle_temperature", Rule::NozzleTempOutOfRange),
            ("nozzle_temperature_initial_layer", Rule::FirstLayerTempOutOfRange),
        ] {
            // Як Bambu Studio (`check_nozzle_temperature_range`): лише змінене значення.
            // Системні філаменти подекуди самі виходять за свій діапазон (addnorth PETG ESD
            // 290 °C при 255–270) — це вибір автора профілю, а не помилка людини.
            if !inputs.filament.is_edited(key) {
                continue;
            }
            let Some(t) = r.number(Filament, key).filter(|t| *t > 0.) else { continue };
            if t < low - EPS || t > high + EPS {
                let mut issue = Issue::new(rule, Severity::Warning, Filament, key).numbers(t, low, 0.);
                issue.high = high;
                issue.related = vec!["nozzle_temperature_range_low".into(), "nozzle_temperature_range_high".into()];
                issue.fix.extend(r.float_change(Filament, key, t.clamp(low, high)));
                out.push(issue);
            }
        }
    }

    // Принтер без вибору столу друкує на «Textured PEI Plate» лише за назвою: рушій тоді
    // температур столу не перевіряє.
    let checks_bed = inputs.checks_bed || r.flag(Machine, "support_multi_bed_types") == Some(true);
    if checks_bed
        && let Some(bed) = inputs.bed_type
        && let Some(key) = bed_temp_key(bed)
        && inputs.schema.options.contains_key(key)
        && r.int(Filament, key) == Some(0)
    {
        let mut issue = Issue::new(Rule::BedNotSupported, Severity::Error, Filament, key);
        issue.bed = Some(bed.to_owned());
        out.push(issue);
    }

    if spiral {
        // Те, що GUI рушія виправляє діалогом при ввімкненні вази (`ConfigManipulation`).
        let mut wanted: Vec<(&str, TypedValue)> = Vec::new();
        if r.int(Process, "wall_loops").is_some_and(|n| n != 1) {
            wanted.push(("wall_loops", TypedValue::Integer(1)));
        }
        if r.int(Process, "top_shell_layers").is_some_and(|n| n != 0) {
            wanted.push(("top_shell_layers", TypedValue::Integer(0)));
        }
        if density.is_some_and(|p| p > EPS) {
            wanted.push(("sparse_infill_density", TypedValue::Percent(0.)));
        }
        if r.flag(Process, "enable_support") == Some(true) {
            wanted.push(("enable_support", TypedValue::Bool(false)));
        }
        if matches!(r.typed(Process, "timelapse_type"), Some(TypedValue::Enum(t)) if t != "0") {
            wanted.push(("timelapse_type", TypedValue::Enum("0".into())));
        }
        if !wanted.is_empty() {
            let mut issue = Issue::new(Rule::SpiralConflicts, Severity::Warning, Process, "spiral_mode");
            issue.related = wanted.iter().map(|(k, _)| (*k).to_owned()).collect();
            issue.fix = wanted
                .into_iter()
                .filter_map(|(key, value)| r.change(Process, key, value))
                .collect();
            out.push(issue);
        }
    }

    out.sort_by_key(|i| i.severity);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Schema {
        Schema::load_orca().unwrap()
    }

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn a1_machine() -> Map<String, Value> {
        map(json!({"nozzle_diameter": ["0.4"], "min_layer_height": ["0.08"], "max_layer_height": ["0.28"]}))
    }

    fn pla() -> Map<String, Value> {
        map(json!({
            "nozzle_temperature": ["220"], "nozzle_temperature_initial_layer": ["220"],
            "nozzle_temperature_range_low": ["190"], "nozzle_temperature_range_high": ["240"],
            "cool_plate_temp": ["35"], "textured_plate_temp": ["55"], "hot_plate_temp": ["55"],
            "eng_plate_temp": ["0"],
        }))
    }

    fn standard() -> Map<String, Value> {
        map(json!({
            "layer_height": "0.2", "initial_layer_print_height": "0.2",
            "line_width": "0.42", "outer_wall_line_width": "0.42", "inner_wall_line_width": "0.45",
            "sparse_infill_line_width": "0.45", "internal_solid_infill_line_width": "0.42",
            "top_surface_line_width": "0.42", "initial_layer_line_width": "0.5", "support_line_width": "0.42",
            "wall_loops": "2", "top_shell_layers": "5", "bottom_shell_layers": "3",
            "top_shell_thickness": "1", "bottom_shell_thickness": "0",
            "sparse_infill_density": "15%", "spiral_mode": "0", "enable_support": "0", "timelapse_type": "0",
        }))
    }

    fn run(schema: &Schema, machine: &Map<String, Value>, filament: &Map<String, Value>, process: &Map<String, Value>, bed: &str) -> Vec<Issue> {
        check(&Inputs { schema, machine, filament, process, bed_type: Some(bed), checks_bed: true })
    }

    fn with(mut m: Map<String, Value>, key: &str, value: Value) -> Map<String, Value> {
        m.insert(key.into(), value);
        m
    }

    fn rules(issues: &[Issue]) -> Vec<Rule> {
        issues.iter().map(|i| i.rule).collect()
    }

    /// Застосовує виправлення й перевіряє, що зауваження зникло.
    fn fixed(schema: &Schema, process: &Map<String, Value>, filament: &Map<String, Value>, issue: &Issue) -> Vec<Issue> {
        assert!(!issue.fix.is_empty(), "{:?} без виправлення", issue.rule);
        let (mut process, mut filament) = (process.clone(), filament.clone());
        for c in &issue.fix {
            schema.validate(&c.key, &c.value).unwrap();
            match c.kind {
                PresetType::Process => process.insert(c.key.clone(), c.value.clone()),
                PresetType::Filament => filament.insert(c.key.clone(), c.value.clone()),
                PresetType::Machine => unreachable!(),
            };
        }
        run(schema, &a1_machine(), &filament, &process, "Textured PEI Plate")
    }

    #[test]
    fn typical_a1_profile_is_clean() {
        let s = schema();
        assert!(run(&s, &a1_machine(), &pla(), &standard(), "Textured PEI Plate").is_empty());
        // Bambu Studio: ті самі значення, ширини — числа.
        let b = Schema::load().unwrap();
        assert!(run(&b, &a1_machine(), &pla(), &standard(), "Textured PEI Plate").is_empty());
        // Нічого не відомо — нічого не кажемо.
        let empty = Map::new();
        assert!(run(&s, &empty, &empty, &empty, "Textured PEI Plate").is_empty());
    }

    #[test]
    fn layer_height_against_nozzle_and_printer_limits() {
        let s = schema();
        let check = |h: &str| run(&s, &a1_machine(), &pla(), &with(standard(), "layer_height", json!(h)), "Textured PEI Plate");
        let too_thick = check("0.6");
        assert_eq!(rules(&too_thick), [Rule::LayerAboveNozzle]);
        assert_eq!(too_thick[0].severity, Severity::Error);
        assert_eq!(too_thick[0].fix[0].value, json!("0.28"));
        assert!(fixed(&s, &with(standard(), "layer_height", json!("0.6")), &pla(), &too_thick[0]).is_empty());
        assert_eq!(rules(&check("0.32")), [Rule::LayerAboveMax]);
        assert_eq!(rules(&check("0.05")), [Rule::LayerBelowMin]);
        assert_eq!(check("0.05")[0].fix[0].value, json!("0.08"));
        assert_eq!(rules(&check("0")), [Rule::LayerZero]);
        // Межі профілю включно: 0.28 і 0.08 — системні профілі A1.
        assert!(check("0.28").is_empty() && check("0.08").is_empty());
    }

    #[test]
    fn without_printer_limits_uses_share_of_nozzle() {
        let s = schema();
        let machine = map(json!({"nozzle_diameter": ["0.4"]}));
        let check = |h: &str| run(&s, &machine, &pla(), &with(standard(), "layer_height", json!(h)), "Textured PEI Plate");
        assert!(check("0.3").is_empty());
        assert_eq!(rules(&check("0.34")), [Rule::LayerAboveMax]);
        assert_eq!(check("0.34")[0].limit, 0.32);
        assert!(check("0.08").is_empty());
        assert_eq!(rules(&check("0.06")), [Rule::LayerBelowMin]);
    }

    #[test]
    fn first_layer_height() {
        let s = schema();
        let check = |h: &str| run(&s, &a1_machine(), &pla(), &with(standard(), "initial_layer_print_height", json!(h)), "Textured PEI Plate");
        let issues = check("0.5");
        assert_eq!(rules(&issues), [Rule::FirstLayerAboveNozzle]);
        assert_eq!(issues[0].fix[0].value, json!("0.2"));
        assert_eq!(rules(&check("0")), [Rule::FirstLayerZero]);
        assert!(check("0.4").is_empty() && check("0.3").is_empty());
    }

    #[test]
    fn line_widths_relative_to_nozzle_and_layer() {
        let s = schema();
        let check = |key: &str, w: &str| run(&s, &a1_machine(), &pla(), &with(standard(), key, json!(w)), "Textured PEI Plate");
        assert_eq!(rules(&check("sparse_infill_line_width", "0.9")), [Rule::LineWide]);
        assert_eq!(rules(&check("top_surface_line_width", "0.2")), [Rule::LineNotWiderThanLayer]);
        assert_eq!(rules(&check("inner_wall_line_width", "0.22")), [Rule::LineNarrow]);
        // Відсоток — від діаметра сопла; 0 — автоматично.
        assert_eq!(rules(&check("line_width", "300%")), [Rule::LineWide]);
        assert!(check("line_width", "105%").is_empty());
        assert!(check("line_width", "0").is_empty());
        // Перший шар рушій з висотою шару не порівнює; підтримки — лише коли вони є.
        assert_eq!(rules(&check("initial_layer_line_width", "0.2")), [Rule::LineNarrow]);
        assert!(check("support_line_width", "0.1").is_empty());
        let supported = with(with(standard(), "enable_support", json!("1")), "support_line_width", json!("0.1"));
        assert_eq!(rules(&run(&s, &a1_machine(), &pla(), &supported, "Textured PEI Plate")), [Rule::LineNotWiderThanLayer]);
        let bad = with(standard(), "outer_wall_line_width", json!("1.1"));
        let issue = &run(&s, &a1_machine(), &pla(), &bad, "Textured PEI Plate")[0];
        assert_eq!(issue.fix[0].value, json!("0"));
        assert!(fixed(&s, &bad, &pla(), issue).is_empty());
        // У Bambu Studio ширини — числа: відсоток не читається, правило мовчить.
        let b = Schema::load().unwrap();
        assert!(run(&b, &a1_machine(), &pla(), &with(standard(), "line_width", json!("300%")), "Textured PEI Plate").is_empty());
    }

    /// Профіль для сопла 0.4 на соплі 0.8: одне зауваження на всі ширини, одне виправлення.
    #[test]
    fn line_widths_of_other_nozzle_are_one_issue() {
        let s = schema();
        let machine = map(json!({"nozzle_diameter": ["0.8"], "min_layer_height": ["0.16"], "max_layer_height": ["0.56"]}));
        let process = with(standard(), "layer_height", json!("0.2"));
        let issues = run(&s, &machine, &pla(), &process, "Textured PEI Plate");
        assert_eq!(rules(&issues), [Rule::LineNarrow]);
        assert_eq!(issues[0].related.len(), 6);
        assert_eq!(issues[0].value, 0.42);
        assert_eq!(issues[0].fix.len(), 6);
    }

    #[test]
    fn plate_check_follows_engine() {
        let s = schema();
        let issues = |checks_bed: bool, machine: &Map<String, Value>| {
            check(&Inputs { schema: &s, machine, filament: &pla(), process: &standard(), bed_type: Some("Engineering Plate"), checks_bed })
        };
        assert!(issues(false, &a1_machine()).is_empty());
        let multi = with(a1_machine(), "support_multi_bed_types", json!("1"));
        assert_eq!(rules(&issues(false, &multi)), [Rule::BedNotSupported]);
    }

    #[test]
    fn shells_and_walls() {
        let s = schema();
        let check = |p: Map<String, Value>| run(&s, &a1_machine(), &pla(), &p, "Textured PEI Plate");
        let walls = check(with(standard(), "wall_loops", json!("0")));
        assert_eq!(rules(&walls), [Rule::NoWalls]);
        assert_eq!(walls[0].fix[0].value, json!("2"));
        let top = check(with(standard(), "top_shell_layers", json!("0")));
        assert_eq!(rules(&top), [Rule::NoTopLayers]);
        // top_shell_thickness 1 мм при шарі 0.2 → 5 шарів.
        assert_eq!(top[0].fix[0].value, json!("5"));
        let bottom = check(with(standard(), "bottom_shell_layers", json!("0")));
        assert_eq!(rules(&bottom), [Rule::NoBottomLayers]);
        assert_eq!(bottom[0].fix[0].value, json!("3"));
        // Суцільне заповнення закриває верх і низ саме.
        let solid = with(with(with(standard(), "top_shell_layers", json!("0")), "bottom_shell_layers", json!("0")), "sparse_infill_density", json!("100%"));
        assert!(check(solid).is_empty());
    }

    #[test]
    fn nozzle_temperature_against_filament_range() {
        let s = schema();
        let check = |key: &str, t: &str| run(&s, &a1_machine(), &with(pla(), key, json!([t])), &standard(), "Textured PEI Plate");
        let hot = check("nozzle_temperature", "260");
        assert_eq!(rules(&hot), [Rule::NozzleTempOutOfRange]);
        assert_eq!((hot[0].limit, hot[0].high), (190., 240.));
        assert_eq!(hot[0].fix[0].value, json!(["240"]));
        assert_eq!(rules(&check("nozzle_temperature_initial_layer", "180")), [Rule::FirstLayerTempOutOfRange]);
        assert!(check("nozzle_temperature", "240").is_empty());
        // Межі переплутані чи відсутні — мовчимо.
        let odd = with(with(pla(), "nozzle_temperature", json!(["260"])), "nozzle_temperature_range_low", json!(["250"]));
        let odd = with(odd, "nozzle_temperature_range_high", json!(["200"]));
        assert!(run(&s, &a1_machine(), &odd, &standard(), "Textured PEI Plate").is_empty());
        // Вектор на кілька філаментів: міняється лише перший.
        let multi = with(pla(), "nozzle_temperature", json!(["260", "230"]));
        let issues = run(&s, &a1_machine(), &multi, &standard(), "Textured PEI Plate");
        assert_eq!(issues[0].fix[0].value, json!(["240", "230"]));
    }

    /// Температура з системного профілю — вибір його автора; правка людини — перевіряється.
    #[test]
    fn unedited_filament_temperature_is_trusted() {
        let s = schema();
        let base = with(pla(), "nozzle_temperature", json!(["290"]));
        let mut filament = EditablePreset::new(&s, PresetType::Filament, "PETG ESD", base);
        let check = |filament: &EditablePreset<'_>| {
            check(&Inputs { schema: &s, machine: &a1_machine(), filament, process: &standard(), bed_type: None, checks_bed: true })
        };
        assert!(check(&filament).is_empty());
        filament.set("nozzle_temperature", json!(["300"])).unwrap();
        assert_eq!(rules(&check(&filament)), [Rule::NozzleTempOutOfRange]);
        let fix = check(&filament)[0].fix[0].clone();
        filament.set(&fix.key, fix.value).unwrap();
        assert!(check(&filament).is_empty());
    }

    #[test]
    fn plate_without_filament_temperature() {
        let s = schema();
        let issues = run(&s, &a1_machine(), &pla(), &standard(), "Engineering Plate");
        assert_eq!(rules(&issues), [Rule::BedNotSupported]);
        assert!(issues[0].fix.is_empty());
        assert_eq!(issues[0].severity, Severity::Error);
        // Ключа немає (Bambu не знає Textured Cool Plate) — мовчимо.
        assert!(run(&s, &a1_machine(), &pla(), &standard(), "Textured Cool Plate").is_empty());
        assert!(run(&s, &a1_machine(), &pla(), &standard(), "Unknown Plate").is_empty());
    }

    #[test]
    fn spiral_vase_conflicts_fixed_in_one_click() {
        let s = schema();
        let vase = with(standard(), "spiral_mode", json!("1"));
        let issues = run(&s, &a1_machine(), &pla(), &vase, "Textured PEI Plate");
        assert_eq!(rules(&issues), [Rule::SpiralConflicts]);
        assert_eq!(issues[0].related, ["wall_loops", "top_shell_layers", "sparse_infill_density"]);
        assert!(fixed(&s, &vase, &pla(), &issues[0]).is_empty());
        // Ваза з нулем стінок не скаржиться ще й на «0 стінок».
        let clean = map(json!({"wall_loops": "1", "top_shell_layers": "0", "sparse_infill_density": "0%", "spiral_mode": "1", "bottom_shell_layers": "3"}));
        assert!(run(&s, &a1_machine(), &pla(), &clean, "Textured PEI Plate").is_empty());
    }

    #[test]
    fn errors_come_first_and_messages_carry_numbers() {
        let s = schema();
        let p = with(with(standard(), "wall_loops", json!("0")), "layer_height", json!("0.6"));
        let issues = run(&s, &a1_machine(), &pla(), &p, "Textured PEI Plate");
        assert_eq!(issues[0].severity, Severity::Error);
        assert!(issues.iter().any(|i| i.rule == Rule::NoWalls));
        assert!(issues[0].message().contains("0.6") && issues[0].message().contains("0.4"));
    }

    #[test]
    fn numbers_print_without_trailing_zeros() {
        assert_eq!(num(0.28), "0.28");
        assert_eq!(num(220.), "220");
        assert_eq!(num(0.30000000000000004), "0.3");
    }
}
