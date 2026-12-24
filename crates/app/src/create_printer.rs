//! «Створити принтер» — власний профіль принтера на основі системного, як «Create printer»
//! в OrcaSlicer: назва, розмір столу (`printable_area`), висота (`printable_height`) і діаметр
//! сопла. Решта (start/end G-code, швидкості, обмеження) успадковується від базового профілю.
//! Для двосоплових баз (H2D, H2C, X2D) зони сопел (`extruder_printable_area`) обрізаються до
//! нового столу — `recalc_extruder_areas`.
//!
//! Зберігається так само, як «Зберегти як…» в OrcaSlicer / Bambu Studio і в редакторі
//! пресетів: дельта з `inherits` і `from: User` плюс `.info` у теці власних профілів Slicenv
//! (`EditablePreset::save_user`). Тож профіль бачать список принтера, «Мої принтери» й рушій.

use std::{cell::{Cell, RefCell}, rc::Rc, sync::Arc};

use anyhow::{Context as _, Result, bail};
use gpui::{App, Context, Entity, Focusable as _, SharedString, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputEvent, InputState};
use serde_json::{Map, Value};
use settings::{EditablePreset, PresetType, Schema, UserPresetInfo};
use slicer::{EngineKind, Kind, PresetStore};

use crate::{
    i18n::tr,
    theme::zed,
    ui::{self, IconName},
    widgets::{self, Dropdown, DropdownEvent, ToastKind},
    workspace::Workspace,
};

/// Що задає людина. Числа — у мм.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PrinterSpec {
    pub base: String,
    pub name: String,
    pub width: f64,
    pub depth: f64,
    pub height: f64,
    pub nozzle: f64,
}

/// Габарити базового профілю: стіл (рамка `printable_area`), висота, перше сопло.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Dimensions {
    pub min: [f64; 2],
    pub width: f64,
    pub depth: f64,
    pub height: f64,
    pub nozzle: f64,
}

/// Перше значення ключа: рядок або перший елемент масиву.
fn first_str(value: Option<&Value>) -> Option<&str> {
    match value? {
        Value::String(s) => Some(s.as_str()),
        Value::Array(items) => items.first()?.as_str(),
        _ => None,
    }
}

fn number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        other => first_str(Some(other))?.trim().parse().ok(),
    }
}

/// Вершини `printable_area`: `["0x0","256x0",…]` або один рядок `"0x0,256x0,…"`.
fn points(value: Option<&Value>) -> Vec<[f64; 2]> {
    let parts: Vec<String> = match value {
        Some(Value::Array(items)) => items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        Some(Value::String(s)) => s.split(',').map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    parts
        .iter()
        .filter_map(|p| {
            let (x, y) = p.trim().split_once('x')?;
            Some([x.trim().parse().ok()?, y.trim().parse().ok()?])
        })
        .collect()
}

fn same_point(a: [f64; 2], b: [f64; 2]) -> bool {
    !differs(a[0], b[0]) && !differs(a[1], b[1])
}

/// Рамка полігону: (мін, макс) по обох осях; `None` — вершин нема.
fn bounds_of(polygon: &[[f64; 2]]) -> Option<([f64; 2], [f64; 2])> {
    let mut min = [f64::INFINITY, f64::INFINITY];
    let mut max = [f64::NEG_INFINITY, f64::NEG_INFINITY];
    for p in polygon {
        for axis in 0..2 {
            min[axis] = min[axis].min(p[axis]);
            max[axis] = max[axis].max(p[axis]);
        }
    }
    (min[0].is_finite() && max[0].is_finite()).then_some((min, max))
}

/// Полігони `extruder_printable_area`, по одному на сопло: `["0x0,1x0",…]`, у старих
/// профілях — один рядок, де полігони розділені `#` (таку ж форму розбирає й схема).
fn zone_polygons(value: Option<&Value>) -> Vec<Vec<[f64; 2]>> {
    let groups: Vec<String> = match value {
        Some(Value::Array(items)) => items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        Some(Value::String(s)) => s.split('#').map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    groups
        .iter()
        .map(|group| points(Some(&Value::String(group.clone()))))
        .collect()
}

/// Значення зон у тій самій формі, що й базове: масив по соплах, у старих — рядок з `#`.
fn zones_value(base: Option<&Value>, zones: &[Vec<[f64; 2]>]) -> Value {
    let polygons: Vec<String> = zones
        .iter()
        .map(|zone| {
            zone.iter()
                .map(|p| format!("{}x{}", num(p[0]), num(p[1])))
                .collect::<Vec<_>>()
                .join(",")
        })
        .collect();
    match base {
        Some(Value::String(_)) => Value::String(polygons.join("#")),
        _ => Value::Array(polygons.into_iter().map(Value::String).collect()),
    }
}

/// Перетин полігону з прямокутною рамкою (столом): Сазерленд—Ходжман по чотирьох
/// крайових площинах. Порядок вершин зберігається, дублікати на краях прибираємо.
fn clip_to_bounds(polygon: &[[f64; 2]], min: [f64; 2], max: [f64; 2]) -> Vec<[f64; 2]> {
    let mut clipped = polygon.to_vec();
    for (axis, limit, lower_bound) in [(0, min[0], true), (0, max[0], false), (1, min[1], true), (1, max[1], false)] {
        let inside = |p: &[f64; 2]| if lower_bound { p[axis] >= limit } else { p[axis] <= limit };
        // Точка виходу відрізка за крайову площину.
        let cross = |s: [f64; 2], e: [f64; 2]| {
            let t = ((limit - s[axis]) / (e[axis] - s[axis])).clamp(0., 1.);
            [s[0] + t * (e[0] - s[0]), s[1] + t * (e[1] - s[1])]
        };
        let mut next: Vec<[f64; 2]> = Vec::with_capacity(clipped.len() + 1);
        for i in 0..clipped.len() {
            let (s, e) = (clipped[(i + clipped.len() - 1) % clipped.len()], clipped[i]);
            match (inside(&s), inside(&e)) {
                (true, true) => next.push(e),
                (true, false) => next.push(cross(s, e)),
                (false, true) => {
                    next.push(cross(s, e));
                    next.push(e);
                }
                (false, false) => {}
            }
        }
        clipped = next;
        if clipped.is_empty() {
            break;
        }
    }
    let mut unique: Vec<[f64; 2]> = Vec::with_capacity(clipped.len());
    for p in clipped {
        if !unique.last().is_some_and(|q| same_point(*q, p)) {
            unique.push(p);
        }
    }
    if unique.len() > 1 && same_point(unique[0], unique[unique.len() - 1]) {
        unique.pop();
    }
    unique
}

pub(crate) fn dimensions(config: &Map<String, Value>) -> Option<Dimensions> {
    let pts = points(config.get("printable_area"));
    ensure_some(!pts.is_empty())?;
    let min = [
        pts.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min),
        pts.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min),
    ];
    let max = [
        pts.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max),
        pts.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max),
    ];
    Some(Dimensions {
        min,
        width: max[0] - min[0],
        depth: max[1] - min[1],
        height: number(config.get("printable_height")).unwrap_or(250.),
        nozzle: number(config.get("nozzle_diameter")).unwrap_or(0.4),
    })
}

/// Діаметр першого сопла сплощеного профілю принтера як напис варіанта: «0.4», «0.25».
pub(crate) fn nozzle_variant(config: &Map<String, Value>) -> Option<String> {
    number(config.get("nozzle_diameter")).filter(|d| *d > 0.).map(num)
}

fn ensure_some(ok: bool) -> Option<()> {
    ok.then_some(())
}

/// Число без хвостових нулів, як у профілях рушіїв: 256, 0.4, 180.5.
fn num(v: f64) -> String {
    let rounded = (v * 1000.).round() / 1000.;
    format!("{rounded}")
}

/// Те саме значення у формі базового: масив (по елементу на екструдер) чи рядок.
fn shaped(base: Option<&Value>, text: String) -> Value {
    match base {
        Some(Value::Array(items)) => Value::Array(vec![Value::String(text); items.len().max(1)]),
        _ => Value::String(text),
    }
}

fn differs(a: f64, b: f64) -> bool {
    (a - b).abs() > 1e-6
}

/// Перерахунок `extruder_printable_area` разом зі зміною `printable_area` — обрізання до
/// нового столу, а не масштабування. Зона сопла — це фізична досяжність сопла, від розміру
/// столу вона не залежить; рушій під час нарізки сам бере перетин зони зі столом
/// (`TimelapsePosPicker.cpp:113` у Bambu Studio, `:129` в OrcaSlicer:
/// `printable_area = intersection_ex(printable_area, Polygons{extruder_printable_area})`),
/// а спільну для двох сопел область — перетин усіх зон (`Print.cpp:3322`
/// `get_extruder_shared_printable_polygon`; `BuildVolume.cpp:83` обмежує рамку столу
/// рамками зон). Профілі Bambu зберігають зони так само — вже обрізаними до столу моделі:
/// у `fdm_bbl_3dp_002_common` права зона сягає x=350, а в «Bambu Lab H2C 0.4 nozzle»
/// (стіл 330) вона ж записана як `25x0,330x0,330x320,25x320`.
/// Тому менший стіл обрізає зони, більший лишає їх, як є: зайвий простір двом соплам усе
/// одно недосяжний, і рушій зі старими зонами дав би той самий результат. Зона, що потрапляє
/// повністю поза новий стіл, дає порожній перетин; рушій для порожньої зони прирівнює сопло
/// до всього столу (`BuildVolume.cpp:93`: `extruder_shape.empty()` → усі зони `same_with_bed`),
/// тоді пишемо весь стіл.
///
/// `None` — зони не міняти: ключа в базі нема або він порожній, стіл не змінився або
/// обрізання нічого не змінило.
pub(crate) fn recalc_extruder_areas(
    old_area: Option<&Value>,
    new_area: Option<&Value>,
    zones: Option<&Value>,
) -> Option<Value> {
    let polygons = zone_polygons(zones);
    if polygons.is_empty() {
        return None;
    }
    let (old_min, old_max) = bounds_of(&points(old_area))?;
    let (new_min, new_max) = bounds_of(&points(new_area))?;
    // Той самий стіл — ті самі зони.
    if !differs(old_min[0], new_min[0])
        && !differs(old_min[1], new_min[1])
        && !differs(old_max[0], new_max[0])
        && !differs(old_max[1], new_max[1])
    {
        return None;
    }
    // Прямокутник нового столу як полігон — запасний варіант для зони поза столом.
    let bed = [new_min, [new_max[0], new_min[1]], new_max, [new_min[0], new_max[1]]];
    let mut changed = false;
    let clipped: Vec<Vec<[f64; 2]>> = polygons
        .iter()
        .map(|zone| match bounds_of(zone) {
            // Порожня зона — дані без змісту, лишаємо як є.
            None => zone.clone(),
            Some((zone_min, zone_max)) => {
                let fits = new_min[0] <= zone_min[0] + 1e-6
                    && new_min[1] <= zone_min[1] + 1e-6
                    && new_max[0] >= zone_max[0] - 1e-6
                    && new_max[1] >= zone_max[1] - 1e-6;
                if fits {
                    zone.clone()
                } else {
                    changed = true;
                    let area = clip_to_bounds(zone, new_min, new_max);
                    if area.len() >= 3 { area } else { bed.to_vec() }
                }
            }
        })
        .collect();
    if !changed {
        return None;
    }
    Some(zones_value(zones, &clipped))
}

/// Варіант «власного принтера без бази вендора»: загальні машини OrcaSlicer з вендора
/// `Custom` («Generic Klipper Printer» → `MyKlipper 0.2/0.4/0.6/0.8 nozzle`, «Generic Marlin
/// Printer» → `MyMarlin 0.4 nozzle`…). У OrcaSlicer цей вендор — спосіб завести принтер,
/// якого немає в бібліотеці: стартові G-code, `gcode_flavor` і сумісні процеси
/// (`0.20mm Standard @MyKlipper`) дає сам рушій, а стіл і сопло задає людина. Ми беремо ці
/// профілі як базу для наявного `create()` — власних шаблонів G-code не вигадуємо.
///
/// У Bambu Studio вендора `Custom` нема (`resources/profiles` там лише з виробниками),
/// тож група показується лише для OrcaSlicer — подвійний фільтр: за рушієм у
/// [`Workspace::open_create_printer`] і за вендором тут.
pub(crate) struct CustomBase {
    /// Коротка назва варіанта: «Klipper», «Marlin», «RRF» — з моделі рушія.
    pub label: String,
    /// Системні профілі групи за зростанням сопла: (діаметр, назва).
    pub nozzles: Vec<(f64, String)>,
}

impl CustomBase {
    /// Профіль з найближчим до `nozzle` соплом; за однакової відстані — менший діаметр.
    /// Сопло в формі довільне, а варіанти бази — лише ті, що постачає рушій.
    pub(crate) fn closest(&self, nozzle: f64) -> &str {
        self.nozzles
            .iter()
            .min_by(|a, b| {
                ((a.0 - nozzle).abs())
                    .total_cmp(&(b.0 - nozzle).abs())
                    .then(a.0.total_cmp(&b.0))
            })
            .map(|(_, name)| name.as_str())
            .unwrap_or_default()
    }
}

/// Групи «власний (без бази)» з каталогу рушія: усі системні принтери вендора `Custom`,
/// згруповані за `printer_model`. Назва групи — «Generic Klipper Printer» → «Klipper»;
/// невідома модель лишається з повною назвою.
pub(crate) fn custom_groups(store: &PresetStore) -> Vec<CustomBase> {
    let mut groups: Vec<CustomBase> = Vec::new();
    for info in store.compatible(Kind::Machine, "") {
        if !info.is_system() || store.vendor_for_machine(&info.name).as_deref() != Some("Custom") {
            continue;
        }
        let Ok(config) = store.flatten(Kind::Machine, &info.name) else { continue };
        let Some(model) = config
            .get("printer_model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty())
        else {
            continue;
        };
        let nozzle = number(config.get("nozzle_diameter")).filter(|d| *d > 0.).unwrap_or(0.4);
        let label = model
            .strip_prefix("Generic ")
            .unwrap_or(model)
            .strip_suffix(" Printer")
            .unwrap_or(model);
        let label = if label.is_empty() { model } else { label };
        match groups.iter_mut().find(|g| g.label == label) {
            Some(group) => group.nozzles.push((nozzle, info.name.clone())),
            None => groups.push(CustomBase {
                label: label.to_owned(),
                nozzles: vec![(nozzle, info.name.clone())],
            }),
        }
    }
    for group in &mut groups {
        group.nozzles.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    }
    groups.sort_by(|a, b| a.label.cmp(&b.label));
    groups
}

/// Перевірка форми до запису: зрозумілі повідомлення замість помилок схеми.
pub(crate) fn validate(store: &PresetStore, spec: &PrinterSpec) -> Result<()> {
    let name = spec.name.trim();
    if name.is_empty() {
        bail!("{}", tr("Вкажіть назву принтера"));
    }
    if name.contains(['/', '\\', '\0', '\n', '\r']) || name == "." || name == ".." {
        bail!("{}", tr("Назва не може містити / чи \\"));
    }
    if store.get(Kind::Machine, name).is_some() {
        bail!("{}", crate::tr_format!("Принтер «{name}» уже є — оберіть іншу назву"));
    }
    if !store.get(Kind::Machine, &spec.base).is_some_and(|p| p.is_system() && p.instantiable) {
        bail!("{}", tr("Виберіть системний принтер, на основі якого створити власний"));
    }
    for (value, min, max) in [(spec.width, 10., 2000.), (spec.depth, 10., 2000.), (spec.height, 10., 2000.)] {
        if !(min..=max).contains(&value) {
            bail!("{}", tr("Розміри столу й висота — від 10 до 2000 мм"));
        }
    }
    if !(0.1..=2.0).contains(&spec.nozzle) {
        bail!("{}", tr("Діаметр сопла — від 0.1 до 2 мм"));
    }
    Ok(())
}

/// Записує власний профіль принтера й повертає шлях до JSON. Незмінені значення в дельту
/// не потрапляють — вони й далі йдуть від базового профілю.
pub(crate) fn create(schema: &Schema, store: &PresetStore, spec: &PrinterSpec) -> Result<std::path::PathBuf> {
    validate(store, spec)?;
    let mut preset = EditablePreset::from_system(schema, store, PresetType::Machine, &spec.base)?;
    let base = preset.base().clone();
    let dims = dimensions(&base).context("у базового профілю немає printable_area")?;
    if differs(spec.width, dims.width) || differs(spec.depth, dims.depth) {
        let [x, y] = dims.min;
        let (x2, y2) = (x + spec.width, y + spec.depth);
        let area: Vec<Value> = [(x, y), (x2, y), (x2, y2), (x, y2)]
            .iter()
            .map(|(a, b)| Value::String(format!("{}x{}", num(*a), num(*b))))
            .collect();
        let area = match base.get("printable_area") {
            Some(Value::String(_)) => Value::String(
                area.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(","),
            ),
            _ => Value::Array(area),
        };
        // Двосоплові (H2D/H2C/X2D): зони сопел ідуть за столом, інакше профіль суперечивий —
        // рушій перетинає зони зі столом лише під час нарізки.
        let extruder_areas = recalc_extruder_areas(
            base.get("printable_area"),
            Some(&area),
            base.get("extruder_printable_area"),
        );
        preset.set("printable_area", area).map_err(|e| anyhow::anyhow!("printable_area: {e}"))?;
        if let Some(areas) = extruder_areas {
            preset.set("extruder_printable_area", areas).map_err(|e| anyhow::anyhow!("extruder_printable_area: {e}"))?;
        }
    }
    if differs(spec.height, dims.height) {
        let value = shaped(base.get("printable_height"), num(spec.height));
        preset.set("printable_height", value).map_err(|e| anyhow::anyhow!("printable_height: {e}"))?;
    }
    if differs(spec.nozzle, dims.nozzle) {
        let value = shaped(base.get("nozzle_diameter"), num(spec.nozzle));
        preset.set("nozzle_diameter", value).map_err(|e| anyhow::anyhow!("nozzle_diameter: {e}"))?;
    }
    let info = UserPresetInfo {
        version: base
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| store.profile_version()),
        ..Default::default()
    };
    let dir = store.user_root().join(Kind::Machine.dir());
    Ok(preset.save_user(&dir, spec.name.trim(), &info)?.json)
}

/// Поля форми.
struct Form {
    base: Entity<Dropdown>,
    bases: Vec<String>,
    /// Сховище, з якого побудовано форму: вибір бази читає розміри профілю.
    store: Arc<PresetStore>,
    /// Групи «Власний (без бази)» — лише для OrcaSlicer з вендором Custom (`custom_groups`).
    custom: Vec<CustomBase>,
    /// Вибрана група: індекс у `custom`, `None` — база обрана зі списку «На основі».
    custom_choice: Cell<Option<usize>>,
    name: Entity<InputState>,
    suggestion: RefCell<String>,
    /// Принтера немає в списку: основу людина вибирає сама, з поясненням, на що це впливає.
    missing: bool,
    width: Entity<InputState>,
    depth: Entity<InputState>,
    height: Entity<InputState>,
    nozzle: Entity<InputState>,
    error: RefCell<Option<SharedString>>,
}

/// Вибір бази `machine` у формі: розміри й сопло — з профілю, назва — якщо поточну ще не
/// правили. Викликається зі списку «На основі» й груп «Власний (без бази)».
fn pick_base(form: &Rc<Form>, machine: &str, window: &mut Window, cx: &mut App) {
    let store = form.store.clone();
    let Some(dims) = store
        .flatten(Kind::Machine, machine)
        .ok()
        .and_then(|c| dimensions(&c))
    else {
        return;
    };
    for (state, value) in [
        (&form.width, dims.width),
        (&form.depth, dims.depth),
        (&form.height, dims.height),
        (&form.nozzle, dims.nozzle),
    ] {
        state.update(cx, |s, cx| s.set_value(num(value), window, cx));
    }
    let name = form.name.read(cx).value().to_string();
    switch_base(form, machine, cx);
    let group = form.custom_choice.get().map(|i| &form.custom[i]);
    let fresh = suggested_name(&store, machine, group);
    if name.trim().is_empty() || name == *form.suggestion.borrow() {
        form.name.update(cx, |s, cx| s.set_value(fresh.clone(), window, cx));
    }
    form.suggestion.replace(fresh);
}

/// Синхронізує базу форми з `machine` — список «На основі» і підсвітку групи «без бази» —
/// не чіпаючи розмірів і назви. Так працює зміна сопла в межах групи: база йде за соплом.
fn switch_base(form: &Rc<Form>, machine: &str, cx: &mut App) {
    if let Some(index) = form.bases.iter().position(|b| b == machine) {
        form.base.update(cx, |d, cx| d.set_selected_index(Some(index), cx));
    }
    form.custom_choice.set(
        form.custom
            .iter()
            .position(|g| g.nozzles.iter().any(|(_, name)| name == machine)),
    );
    form.error.replace(None);
}

impl Form {
    fn spec(&self, cx: &gpui::App) -> Result<PrinterSpec> {
        let text = |e: &Entity<InputState>| e.read(cx).value().trim().replace(',', ".");
        let parse = |e: &Entity<InputState>| -> Result<f64> {
            text(e).parse::<f64>().map_err(|_| anyhow::anyhow!("{}", tr("Розміри й сопло — числа в мм, напр. 256 чи 0.4")))
        };
        let base = self
            .base
            .read(cx)
            .selected_index()
            .and_then(|i| self.bases.get(i))
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("{}", tr("Виберіть принтер, на основі якого створити профіль")))?;
        Ok(PrinterSpec {
            base,
            name: self.name.read(cx).value().trim().to_owned(),
            width: parse(&self.width)?,
            depth: parse(&self.depth)?,
            height: parse(&self.height)?,
            nozzle: parse(&self.nozzle)?,
        })
    }
}

/// Для Custom назва не містить діаметра бази, бо фактичне сопло може бути іншим.
fn suggested_name(store: &PresetStore, base: &str, group: Option<&CustomBase>) -> String {
    let stem = match group {
        Some(group) => crate::tr_format!("Мій {}", group.label),
        None => crate::tr_format!("{} (мій)", base),
    };
    if store.get(Kind::Machine, &stem).is_none() {
        return stem;
    }
    (2..100)
        .map(|n| format!("{stem} {n}"))
        .find(|name| store.get(Kind::Machine, name).is_none())
        .unwrap_or(stem)
}

impl Workspace {
    /// Діалог «Створити принтер» (пункт під списком принтера, «Мої принтери», налаштування).
    pub(crate) fn open_create_printer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.create_printer_dialog(None, window, cx);
    }

    /// «Мого принтера немає»: та сама форма без підставленої основи — чужий стартовий G-code
    /// (типово A1) на принтері з Klipper небезпечний. `name` — що людина шукала.
    pub(crate) fn open_create_missing_printer(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.create_printer_dialog(Some(name), window, cx);
    }

    fn create_printer_dialog(&mut self, missing: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = self.presets.clone() else {
            self.toast(ToastKind::Warning, tr("Профілі принтерів беруться з рушія нарізки. Спершу виберіть або встановіть рушій."), cx);
            return;
        };
        let bases: Vec<String> = store
            .compatible(Kind::Machine, "")
            .into_iter()
            .filter(|p| p.is_system())
            .map(|p| p.name.clone())
            .collect();
        if bases.is_empty() {
            self.toast(ToastKind::Warning, tr("У рушія немає системних профілів принтерів"), cx);
            return;
        }
        let current = match &missing {
            Some(_) => String::new(),
            None => store
                .system_ancestor(Kind::Machine, &self.selection.machine)
                .unwrap_or_else(|| bases[0].clone()),
        };
        let selected = match &missing {
            Some(_) => None,
            None => Some(bases.iter().position(|b| *b == current).unwrap_or(0)),
        };
        let dims = selected
            .and_then(|i| store.flatten(Kind::Machine, &bases[i]).ok())
            .and_then(|c| dimensions(&c));
        let input = |value: String, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(value))
        };
        let (w, d, h, n) = dims.map_or((256., 256., 250., 0.4), |d| (d.width, d.depth, d.height, d.nozzle));
        // Основи ще немає — розміри невідомі: підставлені числа здалися б справжніми.
        let size = |value: f64| if missing.is_some() { String::new() } else { num(value) };
        let base = cx.new(|cx| {
            Dropdown::new(bases.iter().cloned().map(SharedString::from).collect(), selected, cx)
                .searchable("Пошук…", window, cx)
        });
        // «Власний (без бази)» — загальні машини OrcaSlicer (вендор Custom: MyKlipper,
        // MyMarlin, MyRRF…). У Bambu Studio такого вендора нема — групи порожні й блок
        // не показується, поточний шлях «системна база від виробника» не змінюється.
        let custom = if store.engine_kind() == Some(EngineKind::Orca) {
            custom_groups(&store)
        } else {
            Vec::new()
        };
        // Група, до якої належить поточна база, одразу підсвічена.
        let custom_choice = custom
            .iter()
            .position(|g| g.nozzles.iter().any(|(_, name)| name == &current));
        let suggestion = match &missing {
            Some(name) => name.clone(),
            None => suggested_name(&store, &current, custom_choice.map(|i| &custom[i])),
        };
        let form = Rc::new(Form {
            base: base.clone(),
            bases,
            store: store.clone(),
            custom,
            custom_choice: Cell::new(custom_choice),
            name: input(suggestion.clone(), window, cx),
            // Назву з пошуку людина ввела сама: вибір основи її не змінює.
            suggestion: RefCell::new(if missing.is_some() { String::new() } else { suggestion }),
            missing: missing.is_some(),
            width: input(size(w), window, cx),
            depth: input(size(d), window, cx),
            height: input(size(h), window, cx),
            nozzle: input(size(n), window, cx),
            error: RefCell::new(None),
        });
        // Інша база — нові початкові значення й назва (якщо назву ще не правили).
        {
            let form = form.clone();
            self._subscriptions.push(cx.subscribe_in(&base, window, move |_, _, event: &DropdownEvent, window, cx| {
                let DropdownEvent::Confirm(chosen) = event;
                pick_base(&form, chosen, window, cx);
                cx.notify();
            }));
        }
        // Сопло в межах групи «без бази» перемикає базу на найближчий варіант рушія
        // (MyKlipper 0.2/0.4/0.6/0.8 nozzle); розміри й назву користувача не чіпаємо.
        {
            let form = form.clone();
            let nozzle = form.nozzle.clone();
            self._subscriptions.push(cx.subscribe_in(&nozzle, window, move |_, _, event: &InputEvent, _, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                let Some(index) = form.custom_choice.get() else { return };
                let Some(group) = form.custom.get(index) else { return };
                let Ok(nozzle) = form.nozzle.read(cx).value().trim().replace(',', ".").parse::<f64>() else { return };
                let machine = group.closest(nozzle);
                if form.base.read(cx).selected_index().and_then(|i| form.bases.get(i)).map(String::as_str) != Some(machine) {
                    switch_base(&form, machine, cx);
                    cx.notify();
                }
            }));
        }
        for field in [&form.name, &form.width, &form.depth, &form.height, &form.nozzle] {
            let form = form.clone();
            self._subscriptions.push(cx.subscribe_in(field, window, move |ws, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    ws.create_printer_from(&form, window, cx);
                }
            }));
        }
        let focus = form.name.focus_handle(cx);
        self.open_app_modal(
            Rc::new(move |ws, window, cx| create_printer_modal(ws, &form, window, cx)),
            window,
            cx,
        );
        window.focus(&focus, cx);
    }

    fn create_printer_from(&mut self, form: &Rc<Form>, window: &mut Window, cx: &mut Context<Self>) {
        let result = (|| -> Result<String> {
            let store = self.presets.clone().context("профілі ще не завантажені")?;
            let spec = form.spec(cx)?;
            create(self.settings_schema, &store, &spec)?;
            Ok(spec.name)
        })();
        match result {
            Ok(name) => {
                form.error.replace(None);
                self.close_modal(cx);
                self.created_printer(&name, window, cx);
            }
            Err(e) => {
                form.error.replace(Some(crate::i18n::tr_error(&e).into()));
                cx.notify();
            }
        }
    }

    /// Після запису: перечитати профілі, показати модель у «Моїх принтерах» і вибрати принтер.
    fn created_printer(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let added = self.with_store(
            |store| {
                store.rescan_own(Kind::Machine);
                Ok(())
            },
            cx,
        );
        if let Err(e) = added {
            self.toast(ToastKind::Error, crate::i18n::tr_error(&e), cx);
            return;
        }
        let Some(store) = self.presets.clone() else { return };
        let model = store
            .flatten(Kind::Machine, name)
            .ok()
            .and_then(|c| c.get("printer_model")?.as_str().map(str::to_owned));
        let key = store
            .vendor_for_machine(name)
            .zip(model)
            .map(|(vendor, model)| crate::my_printers::PrinterKey { vendor, model });
        // «Мої принтери» фільтрують за моделлю: модель бази має бути серед вибраних, інакше
        // новий принтер зникне зі списку, щойно виберуть інший.
        if let Some(key) = &key
            && !self.preferences.my_printers.is_empty()
            && !self.preferences.my_printers.contains(key)
        {
            self.preferences.my_printers.push(key.clone());
            self.save_preferences(cx);
        }
        self.on_preset_picked(Kind::Machine, &DropdownEvent::Confirm(name.to_owned().into()), window, cx);
        self.refresh_machine_list(cx);
        if let Some(key) = key {
            self.wizard_printer_created(key, window, cx);
        }
        self.toast(ToastKind::Success, crate::tr_format!("Створено принтер «{name}»"), cx);
        cx.notify();
    }
}

fn create_printer_modal(ws: &mut Workspace, form: &Rc<Form>, window: &mut Window, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let z = zed();
    let label = |text: &str| div().text_xs().text_color(z.text_muted).child(tr(text));
    let number = |id: &'static str, title: &str, state: &Entity<InputState>, window: &mut Window, cx: &mut Context<Workspace>| {
        div()
            .id(id)
            .flex()
            .flex_col()
            .gap(px(4.))
            .flex_1()
            .min_w_0()
            .child(label(title))
            .child(widgets::field(state, Input::new(state), window, cx))
    };
    let error = form.error.borrow().clone();
    // «Власний (без бази)» — загальні машини OrcaSlicer (Klipper, Marlin, RRF…), що не
    // належать жодному виробнику. Вибір варіанта — база з найближчим до поля сопла
    // діаметром; далі сопло в межах групи само перемикає базу (MyKlipper 0.2/0.4/…).
    let custom_section = (!form.custom.is_empty()).then(|| {
        let mut choices = div().flex().flex_col().gap(px(4.));
        for (index, group) in form.custom.iter().enumerate() {
            let picked = form.clone();
            let selected = form.custom_choice.get() == Some(index);
            let nozzles = group
                .nozzles
                .iter()
                .map(|(diameter, _)| num(*diameter))
                .collect::<Vec<_>>()
                .join(" · ");
            choices = choices.child(
                widgets::radio(("create-printer-custom", index), selected, false)
                    .w_full()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .border_1()
                    .map(move |d| {
                        if selected {
                            d.bg(z.accent_bg).border_color(z.accent_border)
                        } else {
                            d.border_color(z.border_variant).hover(|d| d.bg(z.element_hover))
                        }
                    })
                    .child(div().flex_1().min_w_0().text_sm().child(group.label.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(z.text_muted)
                            .child(nozzles),
                    )
                    .on_click(cx.listener(move |_, _, window, cx| {
                        if picked.custom_choice.get() == Some(index) {
                            return;
                        }
                        let group = &picked.custom[index];
                        let nozzle = picked
                            .nozzle
                            .read(cx)
                            .value()
                            .trim()
                            .replace(',', ".")
                            .parse::<f64>()
                            .unwrap_or(0.4);
                        let machine = group.closest(nozzle).to_owned();
                        pick_base(&picked, &machine, window, cx);
                        cx.notify();
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(label("Власний (без бази)"))
            .child(choices)
            .child(
                div()
                    .max_w(px(496.))
                    .text_xs()
                    .text_color(z.text_muted)
                    .whitespace_normal()
                    .child(tr("Виберіть тип принтера. Праворуч — діаметри сопел у мм. За введеним діаметром форма підбере найближчий профіль OrcaSlicer.")),
            )
    });
    let body = div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(12.))
        .child(
            div()
                .max_w(px(496.))
                .text_sm()
                .text_color(z.text_muted)
                .whitespace_normal()
                .child(tr(if form.missing {
                    "Виберіть принтер зі схожою прошивкою й кінематикою: з нього візьметься стартовий G-code."
                } else {
                    "Профіль у полі «На основі» задає початковий і кінцевий G-code, швидкості та інші параметри."
                })),
        )
        .children(custom_section)
        .child(label("На основі"))
        .child(form.base.clone())
        .child(label("Назва"))
        .child(widgets::field_sm(&form.name, Input::new(&form.name), window, cx))
        .child(
            div()
                .flex()
                .w_full()
                .gap(px(10.))
                .child(number("create-printer-width", "Стіл X, мм", &form.width, window, cx))
                .child(number("create-printer-depth", "Стіл Y, мм", &form.depth, window, cx))
                .child(number("create-printer-height", "Висота Z, мм", &form.height, window, cx))
                .child(number("create-printer-nozzle", "Сопло, мм", &form.nozzle, window, cx)),
        )
        .child(
            div()
                .max_w(px(496.))
                .text_xs()
                .text_color(z.text_placeholder)
                .whitespace_normal()
                .child(tr("Після збереження інші параметри можна змінити в налаштуваннях біля списку принтерів.")),
        )
        .children(error.map(|e| {
            div()
                .flex()
                .items_start()
                .gap(px(6.))
                .max_w(px(496.))
                .child(ui::icon(IconName::CircleX).text_color(z.error))
                .child(div().flex_1().min_w_0().text_sm().text_color(z.error).whitespace_normal().child(e))
        }));
    let create = form.clone();
    let footer = div()
        .flex()
        .gap(px(6.))
        .child(ui::ghost_button("create-printer-cancel", None, "Скасувати").on_click(cx.listener(|ws, _, _, cx| ws.close_modal(cx))))
        .child(
            ui::accent_button("create-printer-ok", IconName::CirclePlus, "Створити принтер", true)
                .on_click(cx.listener(move |ws, _, window, cx| ws.create_printer_from(&create, window, cx))),
        )
        .into_any_element();
    let _ = ws;
    widgets::modal("Створити принтер", 520., body, Some(footer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store() -> (tempfile::TempDir, PresetStore) {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("system/BBL/machine");
        std::fs::create_dir_all(&machine).unwrap();
        let write = |name: &str, value: Value| {
            std::fs::write(machine.join(format!("{name}.json")), value.to_string()).unwrap();
        };
        write(
            "fdm_bbl_3dp_001_common",
            json!({"name": "fdm_bbl_3dp_001_common", "type": "machine", "instantiation": "false", "version": "02.00.00.01",
                   "printable_area": ["0x0", "256x0", "256x256", "0x256"], "printable_height": "256",
                   "machine_start_gcode": "G28 ; base start", "printer_model": "Bambu Lab A1"}),
        );
        write(
            "Bambu Lab A1 0.4 nozzle",
            json!({"name": "Bambu Lab A1 0.4 nozzle", "type": "machine", "instantiation": "true",
                   "inherits": "fdm_bbl_3dp_001_common", "nozzle_diameter": ["0.4"], "printer_variant": "0.4"}),
        );
        let store = PresetStore::open_with_own_root(dir.path(), &dir.path().join("own")).unwrap();
        (dir, store)
    }

    fn spec(name: &str) -> PrinterSpec {
        PrinterSpec {
            base: "Bambu Lab A1 0.4 nozzle".into(),
            name: name.into(),
            width: 220.,
            depth: 200.5,
            height: 180.,
            nozzle: 0.6,
        }
    }

    #[test]
    fn dimensions_come_from_the_inherited_bed() {
        let (_dir, store) = store();
        let config = store.flatten(Kind::Machine, "Bambu Lab A1 0.4 nozzle").unwrap();
        let d = dimensions(&config).unwrap();
        assert_eq!((d.min, d.width, d.depth, d.height, d.nozzle), ([0., 0.], 256., 256., 256., 0.4));
        let offset = dimensions(&serde_json::from_value(json!({"printable_area": "-5x-5,200x-5,200x210,-5x210"})).unwrap()).unwrap();
        assert_eq!((offset.min, offset.width, offset.depth), ([-5., -5.], 205., 215.));
    }

    /// Як «Зберегти як…» в OrcaSlicer: дельта з `inherits` і `from: User`, лише змінені ключі;
    /// G-code та решта — від бази. Профіль з’являється в сховищі, моделі й списку принтерів.
    #[test]
    fn created_printer_is_a_user_delta_of_the_system_base() {
        let (_dir, store) = store();
        let schema = Schema::load().unwrap();
        let path = create(&schema, &store, &spec("My A1 big")).unwrap();
        let json: Map<String, Value> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["inherits"], "Bambu Lab A1 0.4 nozzle");
        assert_eq!(json["from"], "User");
        assert_eq!(json["name"], "My A1 big");
        assert_eq!(json["printer_settings_id"], "My A1 big");
        assert_eq!(json["printable_area"], json!(["0x0", "220x0", "220x200.5", "0x200.5"]));
        assert_eq!(json["printable_height"], "180");
        assert_eq!(json["nozzle_diameter"], json!(["0.6"]));
        assert!(!json.contains_key("machine_start_gcode"), "G-code успадковується");
        assert!(path.with_extension("info").is_file());

        let store = store.reload().unwrap();
        let info = store.get(Kind::Machine, "My A1 big").unwrap();
        assert!(info.own && !info.is_system());
        let flat = store.flatten(Kind::Machine, "My A1 big").unwrap();
        assert_eq!(flat["machine_start_gcode"], "G28 ; base start");
        assert_eq!(flat["printer_model"], "Bambu Lab A1");
        // Список сопел власного принтера показує діаметр, який отримає рушій.
        assert_eq!(nozzle_variant(&flat).as_deref(), Some("0.6"));
        assert!(store.compatible(Kind::Machine, "").iter().any(|p| p.name == "My A1 big"));
        assert_eq!(store.system_ancestor(Kind::Machine, "My A1 big").as_deref(), Some("Bambu Lab A1 0.4 nozzle"));

        // Друга з такою назвою — зрозуміла відмова, файл не перезаписано.
        assert!(create(&schema, &store, &spec("My A1 big")).is_err());
    }

    #[test]
    fn unchanged_values_stay_inherited() {
        let (_dir, store) = store();
        let schema = Schema::load().unwrap();
        let same = PrinterSpec { width: 256., depth: 256., height: 256., nozzle: 0.4, ..spec("Same") };
        let path = create(&schema, &store, &same).unwrap();
        let json: Map<String, Value> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for key in ["printable_area", "printable_height", "nozzle_diameter"] {
            assert!(!json.contains_key(key), "{key}");
        }
    }

    /// Сховище з двосопловим принтером, як H2D: стіл у профілі сопла (350×320), зони — у
    /// спільному предку, у справжніх профілях BBL 02.07 вони саме такі (до 325 і 25–350).
    fn store_h2d() -> (tempfile::TempDir, PresetStore) {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("system/BBL/machine");
        std::fs::create_dir_all(&machine).unwrap();
        let write = |name: &str, value: Value| {
            std::fs::write(machine.join(format!("{name}.json")), value.to_string()).unwrap();
        };
        write(
            "fdm_bbl_3dp_002_common",
            json!({"name": "fdm_bbl_3dp_002_common", "type": "machine", "instantiation": "false", "version": "02.07.00.01",
                   "printable_area": ["0x0", "345x0", "345x320", "0x320"], "printable_height": "325",
                   "extruder_printable_area": ["0x0,325x0,325x320,0x320", "25x0,350x0,350x320,25x320"],
                   "nozzle_diameter": ["0.4", "0.4"]}),
        );
        write(
            "Bambu Lab H2D 0.4 nozzle",
            json!({"name": "Bambu Lab H2D 0.4 nozzle", "type": "machine", "instantiation": "true",
                   "inherits": "fdm_bbl_3dp_002_common", "printable_area": ["0x0", "350x0", "350x320", "0x320"],
                   "printer_model": "Bambu Lab H2D", "printer_variant": "0.4"}),
        );
        let store = PresetStore::open_with_own_root(dir.path(), &dir.path().join("own")).unwrap();
        (dir, store)
    }

    fn spec_h2d(name: &str, width: f64, depth: f64) -> PrinterSpec {
        PrinterSpec {
            base: "Bambu Lab H2D 0.4 nozzle".into(),
            name: name.into(),
            width,
            depth,
            height: 325.,
            nozzle: 0.4,
        }
    }

    fn saved(path: &std::path::Path) -> Map<String, Value> {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    /// Стіл 0×0–w×d як значення `printable_area`.
    fn bed(w: f64, d: f64) -> Value {
        json!(["0x0", format!("{w}x0"), format!("{w}x{d}"), format!("0x{d}")])
    }

    /// Менший стіл обрізає зони сопел до перетину з ним — так їх бачить рушій. 330 — це
    /// стіл H2C: результат збігається із зонами справжнього профілю H2C, де та сама зона
    /// з `fdm_bbl_3dp_002_common` записана вже обрізаною до 330.
    #[test]
    fn smaller_bed_clips_extruder_areas() {
        let (_dir, store) = store_h2d();
        let schema = Schema::load().unwrap();
        let json = saved(&create(&schema, &store, &spec_h2d("My H2D 330", 330., 320.)).unwrap());
        assert_eq!(
            json["extruder_printable_area"],
            json!(["0x0,325x0,325x320,0x320", "25x0,330x0,330x320,25x320"])
        );
        // Менший по обох осях: обидві зони обрізані (порядок вершин — як у базовій зоні).
        let json = saved(&create(&schema, &store, &spec_h2d("My H2D 300", 300., 300.)).unwrap());
        assert_eq!(
            json["extruder_printable_area"],
            json!(["0x300,0x0,300x0,300x300", "25x300,25x0,300x0,300x300"])
        );
    }

    /// Більший стіл зони не розтягує: досяжність сопел не зростає зі столом, рушій дав би
    /// той самий результат, тож зони лишаються успадкованими. Незмінний стіл — ті самі зони.
    #[test]
    fn bigger_or_unchanged_bed_keeps_inherited_zones() {
        let (_dir, store) = store_h2d();
        let schema = Schema::load().unwrap();
        let json = saved(&create(&schema, &store, &spec_h2d("My H2D 400", 400., 320.)).unwrap());
        assert_eq!(json["printable_area"], json!(["0x0", "400x0", "400x320", "0x320"]));
        assert!(!json.contains_key("extruder_printable_area"), "зони в межах столу — успадковуються");
        let json = saved(&create(&schema, &store, &spec_h2d("My H2D same", 350., 320.)).unwrap());
        assert!(!json.contains_key("printable_area"));
        assert!(!json.contains_key("extruder_printable_area"));
    }

    /// База без `extruder_printable_area` (односоплові, як A1): ключ не з’являється з нізвідки.
    #[test]
    fn printer_without_extruder_areas_stays_without_them() {
        let (_dir, store) = store();
        let schema = Schema::load().unwrap();
        let json = saved(&create(&schema, &store, &spec("My A1 big")).unwrap());
        assert!(!json.contains_key("extruder_printable_area"));
    }

    /// Крайові випадки перерахунку: порожній ключ (SeeMeCNC в Orca несе `[]`), той самий
    /// стіл, зона цілком поза новим столом і старий рядковий формат із `#`.
    #[test]
    fn recalc_extruder_areas_edge_cases() {
        let zones = json!(["0x0,325x0,325x320,0x320", "25x0,350x0,350x320,25x320"]);
        // Порожній або відсутній ключ — нічого не міняти.
        assert_eq!(recalc_extruder_areas(Some(&bed(330., 320.)), Some(&bed(300., 300.)), Some(&json!([]))), None);
        assert_eq!(recalc_extruder_areas(Some(&bed(330., 320.)), Some(&bed(300., 300.)), None), None);
        // Той самий стіл — ті самі зони.
        assert_eq!(recalc_extruder_areas(Some(&bed(350., 320.)), Some(&bed(350., 320.)), Some(&zones)), None);
        // Зона цілком поза новим столом: перетин порожній, рушій би прирівняв сопло до
        // столу (`BuildVolume.cpp`: порожня зона → same_with_bed) — пишемо весь стіл.
        let far = json!(["500x0,600x0,600x100,500x100"]);
        assert_eq!(
            recalc_extruder_areas(Some(&bed(600., 100.)), Some(&bed(100., 100.)), Some(&far)),
            Some(json!(["0x0,100x0,100x100,0x100"]))
        );
        // Старий рядковий формат (`#` між полігонами) лишається рядком.
        let legacy = json!("0x0,150x0,150x100,0x100#25x0,150x0,150x100,25x100");
        assert_eq!(
            recalc_extruder_areas(Some(&bed(150., 100.)), Some(&bed(120., 100.)), Some(&legacy)),
            Some(json!("0x0,120x0,120x100,0x100#25x0,120x0,120x100,25x100"))
        );
    }

    #[test]
    fn invalid_forms_are_refused_before_writing() {
        let (dir, store) = store();
        for bad in [
            spec(""),
            spec("a/b"),
            spec("Bambu Lab A1 0.4 nozzle"),
            PrinterSpec { base: "fdm_bbl_3dp_001_common".into(), ..spec("x") },
            PrinterSpec { width: 5., ..spec("x") },
            PrinterSpec { nozzle: 3., ..spec("x") },
        ] {
            assert!(validate(&store, &bad).is_err(), "{bad:?}");
        }
        assert!(!dir.path().join("own/machine").exists());
        assert_eq!(suggested_name(&store, "Bambu Lab A1 0.4 nozzle", None), "Bambu Lab A1 0.4 nozzle (мій)");
    }

    /// Каталог, як у OrcaSlicer: вендор `Custom` із загальними машинами (Klipper, Marlin)
    /// і процесом під них. `BBL` порожній — сховище вимагає каталог BBL.
    fn store_custom() -> (tempfile::TempDir, PresetStore) {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("system/Custom/machine");
        let process = dir.path().join("system/Custom/process");
        std::fs::create_dir_all(&machine).unwrap();
        std::fs::create_dir_all(&process).unwrap();
        std::fs::create_dir_all(dir.path().join("system/BBL/machine")).unwrap();
        std::fs::write(dir.path().join("system/Custom.json"), "{}").unwrap();
        // `profile_version()` читає звідси, як версію каталогу OrcaSlicer.
        std::fs::write(
            dir.path().join("system/BBL.json"),
            json!({"version": "02.01.00.19"}).to_string(),
        )
        .unwrap();
        let write = |name: &str, value: Value| {
            std::fs::write(machine.join(format!("{name}.json")), value.to_string()).unwrap();
        };
        write(
            "MyKlipper",
            json!({"type": "machine_model", "name": "Generic Klipper Printer", "model_id": "my_klipper_01",
                   "nozzle_diameter": "0.4;0.2;0.6;0.8"}),
        );
        write(
            "fdm_klipper_common",
            json!({"name": "fdm_klipper_common", "type": "machine", "instantiation": "false",
                   "gcode_flavor": "klipper", "printable_area": ["0x0", "250x0", "250x250", "0x250"],
                   "printable_height": "250", "machine_start_gcode": "PRINT_START"}),
        );
        for nozzle in ["0.2", "0.4", "0.6", "0.8"] {
            write(
                &format!("MyKlipper {nozzle} nozzle"),
                json!({"name": format!("MyKlipper {nozzle} nozzle"), "type": "machine", "instantiation": "true",
                       "inherits": "fdm_klipper_common", "printer_model": "Generic Klipper Printer",
                       "nozzle_diameter": [nozzle], "printer_variant": nozzle}),
            );
        }
        write("MyMarlin", json!({"type": "machine_model", "name": "Generic Marlin Printer"}));
        write(
            "fdm_machine_common",
            json!({"name": "fdm_machine_common", "type": "machine", "instantiation": "false",
                   "gcode_flavor": "marlin", "printable_area": ["0x0", "220x0", "220x220", "0x220"],
                   "printable_height": "250"}),
        );
        write(
            "MyMarlin 0.4 nozzle",
            json!({"name": "MyMarlin 0.4 nozzle", "type": "machine", "instantiation": "true",
                   "inherits": "fdm_machine_common", "printer_model": "Generic Marlin Printer",
                   "nozzle_diameter": ["0.4"]}),
        );
        // Службовий шаблон без моделі: базою бути не може.
        write(
            "fdm_rrf_common",
            json!({"name": "fdm_rrf_common", "type": "machine", "instantiation": "false",
                   "gcode_flavor": "reprapfirmware"}),
        );
        std::fs::write(
            process.join("0.20mm Standard @MyKlipper.json"),
            json!({"name": "0.20mm Standard @MyKlipper", "type": "process", "instantiation": "true",
                   "layer_height": "0.2", "compatible_printers": ["MyKlipper 0.4 nozzle", "MyKlipper 0.6 nozzle"]})
                .to_string(),
        )
        .unwrap();
        let store = PresetStore::open_with_own_root(dir.path(), &dir.path().join("own")).unwrap();
        (dir, store)
    }

    /// Групи «без бази» з вендора Custom OrcaSlicer: модель «Generic Klipper Printer»
    /// стає варіантом «Klipper», профілі — його соплами; службові шаблони не входять.
    #[test]
    fn custom_groups_come_from_the_custom_vendor_models() {
        let (_dir, catalog) = store_custom();
        let groups = custom_groups(&catalog);
        let labels: Vec<&str> = groups.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(labels, ["Klipper", "Marlin"]);
        let klipper = &groups[0];
        let nozzles: Vec<(f64, &str)> = klipper
            .nozzles
            .iter()
            .map(|(d, n)| (*d, n.as_str()))
            .collect();
        assert_eq!(
            nozzles,
            [
                (0.2, "MyKlipper 0.2 nozzle"),
                (0.4, "MyKlipper 0.4 nozzle"),
                (0.6, "MyKlipper 0.6 nozzle"),
                (0.8, "MyKlipper 0.8 nozzle")
            ]
        );
        let name = suggested_name(&catalog, klipper.closest(0.4), Some(klipper));
        assert!(name.contains("Klipper") && !name.contains("0.4"));
        assert_eq!(name, suggested_name(&catalog, klipper.closest(0.65), Some(klipper)));
        // Найближче сопло бази; при однаковій відстані — менший діаметр.
        assert_eq!(klipper.closest(0.4), "MyKlipper 0.4 nozzle");
        assert_eq!(klipper.closest(0.5), "MyKlipper 0.4 nozzle");
        assert_eq!(klipper.closest(0.55), "MyKlipper 0.6 nozzle");
        assert_eq!(klipper.closest(1.0), "MyKlipper 0.8 nozzle");
        // Каталог без вендора Custom (як Bambu Studio) груп не дає.
        let (_bbl, plain) = store();
        assert!(custom_groups(&plain).is_empty());
    }

    /// «Створити принтер» на базі Custom: дельта від `MyKlipper 0.4 nozzle`, стіл і
    /// висота — з форми, `gcode_flavor`, стартовий G-code і модель — від рушія.
    #[test]
    fn create_on_custom_base_keeps_klipper_gcode_flavor() {
        let (_dir, store) = store_custom();
        let schema = Schema::load().unwrap();
        let spec = PrinterSpec {
            base: "MyKlipper 0.4 nozzle".into(),
            name: "Мій Klipper 300×300".into(),
            width: 300.,
            depth: 300.,
            height: 300.,
            nozzle: 0.4,
        };
        assert!(validate(&store, &spec).is_ok(), "системна база Custom інстансується");
        // Службовий шаблон без instantiation базою не проходить.
        assert!(validate(&store, &PrinterSpec { base: "fdm_klipper_common".into(), ..spec.clone() }).is_err());
        let path = create(&schema, &store, &spec).unwrap();
        let json = saved(&path);
        assert_eq!(json["inherits"], "MyKlipper 0.4 nozzle");
        assert_eq!(json["printable_area"], json!(["0x0", "300x0", "300x300", "0x300"]));
        assert_eq!(json["printable_height"], "300");
        // Сопло не змінилося — успадковується від бази.
        assert!(!json.contains_key("nozzle_diameter"));
        let store = store.reload().unwrap();
        let flat = store.flatten(Kind::Machine, "Мій Klipper 300×300").unwrap();
        assert_eq!(flat["gcode_flavor"], "klipper");
        assert_eq!(flat["printer_model"], "Generic Klipper Printer");
        assert_eq!(flat["machine_start_gcode"], "PRINT_START");
        assert_eq!(flat["nozzle_diameter"], json!(["0.4"]));
        assert_eq!(store.vendor_for_machine("Мій Klipper 300×300").as_deref(), Some("Custom"));
        // Процес, написаний під базу, сумісний із власним принтером (ланцюжок `inherits`).
        assert!(
            store
                .compatible(Kind::Process, "Мій Klipper 300×300")
                .iter()
                .any(|p| p.name == "0.20mm Standard @MyKlipper")
        );
        assert_eq!(store.system_ancestor(Kind::Machine, "Мій Klipper 300×300").as_deref(), Some("MyKlipper 0.4 nozzle"));
    }
}
