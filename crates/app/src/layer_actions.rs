//! Паузи й зміни філаменту на шарі: стан проєкту для смуги «Перегляду» й дії її меню.
//!
//! Подія тримається за висоту (`top_z`), не за номер шару: після зміни висоти шару номер належав би
//! іншому місцю деталі. Правка не чіпає геометрії, тож показані шари лишаються, а нарізка
//! застаріває. Те, що рушій справді вставив подію, звіряє `mcp::plate_fit::add_warnings`.

use std::{cell::RefCell, collections::HashMap, hash::{Hash, Hasher}, sync::Arc};

use gpui::{Context, SharedString};
use project::{LayerEventKind, PlateLayerEvent, Project, SAME_Z};

use crate::{
    preview::Preview,
    widgets::ToastKind,
    workspace::{Page, Workspace},
};

/// Події пластини з номерами записів у файлі.
pub(crate) type PlateEvents = Arc<Vec<(usize, PlateLayerEvent)>>;

/// Розібрані події, доки файл проєкту той самий: штамп нарізки питають щокадру.
#[derive(Default)]
pub(crate) struct EventMemo(RefCell<(Option<Arc<[u8]>>, HashMap<u32, (PlateEvents, u64)>)>);

impl EventMemo {
    fn of(&self, project: &Project, plate: u32) -> (PlateEvents, u64) {
        let mut memo = self.0.borrow_mut();
        let source = project.layer_events_source();
        let same = match (&memo.0, source) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            *memo = (source.cloned(), HashMap::new());
        }
        memo.1
            .entry(plate)
            .or_insert_with(|| {
                let events = project.layer_events(plate);
                let mut h = std::collections::hash_map::DefaultHasher::new();
                format!("{events:?}").hash(&mut h);
                (Arc::new(events), h.finish())
            })
            .clone()
    }
}

/// Подія на смузі: шар, біля якого вона стоїть, і чи є в показаних шарах саме її висота.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ShownEvent {
    pub index: usize,
    pub layer: usize,
    pub exact: bool,
    pub event: PlateLayerEvent,
}

/// Найближчий за висотою шар; `true` — висота та сама.
fn layer_at(heights: impl Iterator<Item = f32>, z: f64) -> Option<(usize, bool)> {
    let (layer, off) = heights
        .enumerate()
        .map(|(i, h)| (i, (f64::from(h) - z).abs()))
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    Some((layer, off < SAME_Z))
}

/// Філамент (з 1), яким друкується шар `z`, за подіями проєкту; `first` — яким починається друк.
fn filament_at(events: &[(usize, PlateLayerEvent)], z: f64, first: u32) -> u32 {
    events
        .iter()
        .map(|(_, e)| e)
        .filter(|e| e.kind == LayerEventKind::ToolChange && e.top_z < z + SAME_Z)
        .max_by(|a, b| a.top_z.total_cmp(&b.top_z))
        .map_or(first, |e| e.extruder)
}

/// Дія меню для вибраного шару.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum LayerAction {
    Pause,
    /// Перейти на філамент із цим номером (з 1).
    Filament(u32),
    /// Прибрати запис файлу з цим номером.
    Remove(usize, LayerEventKind),
}

/// Рядок меню; `refused` — чому дія недоступна.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayerRow {
    pub action: LayerAction,
    pub refused: Option<&'static str>,
}

const NO_COMMAND: &str = "У профілі принтера немає команди паузи.";
const ONE_FILAMENT: &str = "Для зміни філаменту в проєкті має бути щонайменше два філаменти.";
const BY_OBJECT: &str = "З порядком друку «По об’єктах» рушій не додає пауз і змін філаменту.";
const FIRST_LAYER: &str = "Змінити філамент можна, починаючи з другого шару.";
const MANY_FILAMENTS: &str = "Модель на цій пластині вже друкується кількома філаментами, тому рушій не додає зміну на шарі.";

/// Що відомо про пластину для дій над шаром.
struct Situation {
    /// Події, що стоять на вибраному шарі.
    here: Vec<(usize, LayerEventKind)>,
    pause_command: bool,
    slots: u32,
    current: u32,
    first_layer: bool,
    /// Модель без подій шарів друкується кількома філаментами.
    mixed: bool,
    /// Порядок друку «По об’єктах», з яким рушій подій не додає.
    by_object: bool,
}

fn rows(s: &Situation) -> Vec<LayerRow> {
    let mut out: Vec<LayerRow> =
        s.here.iter().map(|(i, kind)| LayerRow { action: LayerAction::Remove(*i, *kind), refused: None }).collect();
    if s.by_object {
        out.push(LayerRow { action: LayerAction::Pause, refused: Some(BY_OBJECT) });
        return out;
    }
    let has = |kind| s.here.iter().any(|(_, k)| *k == kind);
    if !has(LayerEventKind::Pause) {
        out.push(LayerRow { action: LayerAction::Pause, refused: (!s.pause_command).then_some(NO_COMMAND) });
    }
    if !has(LayerEventKind::ToolChange) {
        let refused = if s.slots < 2 {
            Some(ONE_FILAMENT)
        } else if s.mixed {
            Some(MANY_FILAMENTS)
        } else if s.first_layer {
            Some(FIRST_LAYER)
        } else {
            None
        };
        if refused.is_some() {
            out.push(LayerRow { action: LayerAction::Filament(0), refused });
        } else {
            let others = (1..=s.slots).filter(|n| *n != s.current);
            out.extend(others.map(|n| LayerRow { action: LayerAction::Filament(n), refused: None }));
        }
    }
    out
}

pub(crate) fn removal_title(kind: LayerEventKind) -> &'static str {
    match kind {
        LayerEventKind::Pause => "Прибрати паузу",
        LayerEventKind::ToolChange | LayerEventKind::ColorChange => "Прибрати зміну філаменту",
        LayerEventKind::Template | LayerEventKind::Custom => "Прибрати власний G-code",
        LayerEventKind::Other => "Прибрати невідому подію",
    }
}

impl Workspace {
    /// Події пластини в проєкті.
    pub(crate) fn plate_events(&self, plate: u32) -> PlateEvents {
        self.project.as_ref().map(|p| self.plate_slicing.events.of(p, plate).0).unwrap_or_default()
    }

    /// Відбиток подій пластини для штампа нарізки.
    pub(crate) fn plate_events_stamp(&self, plate: u32) -> u64 {
        self.project.as_ref().map_or(0, |p| self.plate_slicing.events.of(p, plate).1)
    }

    /// Події проєкту на показаних шарах; для чужого G-code — жодної.
    pub(crate) fn shown_events(&self, preview: &Preview) -> Vec<ShownEvent> {
        let Some(plate) = self.plate_to_slice().filter(|_| !preview.foreign) else { return Vec::new() };
        self.plate_events(plate)
            .iter()
            .filter_map(|(index, event)| {
                let (layer, exact) = layer_at(preview.toolpath.layers.iter().map(|l| l.z), event.top_z)?;
                // Висоти до нарізки приблизні: про зниклий шар вони нічого не кажуть.
                Some(ShownEvent { index: *index, layer, exact: exact || preview.contours, event: event.clone() })
            })
            .collect()
    }

    fn pause_command(&self) -> Option<String> {
        let own = self.machine_editor.as_ref().and_then(|e| e.preset.value("machine_pause_gcode").cloned());
        let value = own.or_else(|| {
            let store = self.presets.as_ref()?;
            store.flatten(slicer::Kind::Machine, &self.selection.machine).ok()?.remove("machine_pause_gcode")
        })?;
        let text = value.as_array().map_or(Some(&value), |a| a.first())?.as_str()?.trim().to_owned();
        (!text.is_empty()).then_some(text)
    }

    /// Вибраний шар і дії над ним; `None` — показано готовий G-code з файлу або шарів немає.
    pub(crate) fn layer_rows(&self, cx: &gpui::App) -> Option<(usize, f64, Vec<LayerRow>)> {
        let preview = self.preview.as_ref().filter(|p| !p.foreign)?;
        let plate = self.plate_to_slice()?;
        let layer = preview.range(cx).1.checked_sub(1)?;
        let z = f64::from(preview.toolpath.layers.get(layer)?.z);
        let here = self.shown_events(preview).into_iter().filter(|e| e.layer == layer).map(|e| (e.index, e.event.kind)).collect();
        let events = self.plate_events(plate);
        let tools = self.plate_filaments(plate);
        let first = tools.first().copied().unwrap_or(1);
        let situation = Situation {
            here,
            pause_command: self.pause_command().is_some(),
            slots: self.slot_colours().len() as u32,
            current: filament_at(&events, z, first),
            first_layer: layer == 0,
            mixed: tools.len() > 1,
            by_object: self.prints_by_object(plate),
        };
        Some((layer, z, rows(&situation)))
    }

    /// Порядок друку «По об’єктах» (власний пластини або процесу), з яким рушій подій не додає: Bambu
    /// Studio — коли моделей кілька, OrcaSlicer — завжди.
    fn prints_by_object(&self, plate: u32) -> bool {
        let Some(project) = &self.project else { return false };
        let plate_node = project.plates.iter().find(|p| p.index == plate);
        let copies = plate_node.map_or(0, |p| p.objects.len());
        let own = plate_node.and_then(|p| p.metadata.as_ref()?.metadata().get("print_sequence").cloned());
        let process = || {
            let editor = self.process_editor.as_ref()?;
            editor.preset.effective_value("print_sequence")?.as_str().map(str::to_owned)
        };
        let least = if self.engine.as_ref().is_some_and(|e| e.kind == slicer::EngineKind::Orca) { 1 } else { 2 };
        copies >= least && own.filter(|v| v.starts_with("by ")).or_else(process).as_deref() == Some("by object")
    }

    /// Філаменти (з 1), які модель пластини бере сама, без подій шарів.
    fn plate_filaments(&self, plate: u32) -> Vec<u32> {
        self.project.as_ref().map(|p| p.plate_filaments(plate)).unwrap_or_default()
    }

    pub(crate) fn run_layer_action(&mut self, action: LayerAction, z: f64, cx: &mut Context<Self>) {
        let Some(plate) = self.plate_to_slice() else { return };
        let label = match &action {
            LayerAction::Pause => "Пауза на шарі",
            LayerAction::Filament(_) => "Зміна філаменту на шарі",
            LayerAction::Remove(_, kind) => removal_title(*kind),
        };
        let event = match &action {
            LayerAction::Pause => {
                let Some(gcode) = self.pause_command() else { return };
                Some(PlateLayerEvent { top_z: z, kind: LayerEventKind::Pause, extruder: 1, color: String::new(), gcode })
            }
            LayerAction::Filament(extruder) => Some(PlateLayerEvent {
                top_z: z,
                kind: LayerEventKind::ToolChange,
                extruder: *extruder,
                color: self.filament_slot_hex(extruder.saturating_sub(1) as usize).unwrap_or_default(),
                gcode: "tool_change".into(),
            }),
            LayerAction::Remove(..) => None,
        };
        self.checkpoint(label);
        let Some(project) = self.project.as_mut() else { return };
        let done = match (&event, &action) {
            (Some(event), _) => project.add_layer_event(plate, event),
            (None, LayerAction::Remove(index, _)) => project.remove_layer_event(plate, *index),
            _ => Ok(()),
        };
        if let Err(error) = done {
            self.history_pending = None;
            let text = crate::tr_format!("Подію шару не змінено: {error}", error = crate::i18n::tr_error(&error));
            self.toast(ToastKind::Error, text, cx);
            return;
        }
        self.finish_checkpoint();
        self.layer_events_changed(&[plate], cx);
    }

    /// Нарізка пластин застаріла, а показані шари — ті самі.
    fn layer_events_changed(&mut self, plates: &[u32], cx: &mut Context<Self>) {
        self.edited = true;
        if self.slicing() && self.slicing_any_of(plates) {
            self.stop_slice();
        } else {
            self.restore_slice_state();
        }
        cx.notify();
    }

    /// Скасування чи повтор, коли наступна зміна в історії — лише події шарів; `false` — вона не така.
    pub(crate) fn restore_layer_events(&mut self, redo: bool, cx: &mut Context<Self>) -> bool {
        self.finish_checkpoint();
        let selection = self.history_selection();
        let Some(project) = self.project.as_mut() else { return false };
        let next = if redo { self.history.redo_project() } else { self.history.undo_project() };
        if !next.is_some_and(|next| project.differs_only_in_layer_events(next)) {
            return false;
        }
        let before = project.clone();
        let restored = if redo { self.history.redo(project, selection) } else { self.history.undo(project, selection) };
        let changed: Vec<u32> = project
            .plates
            .iter()
            .map(|p| p.index)
            .filter(|n| before.layer_events(*n) != project.layer_events(*n))
            .collect();
        self.layer_events_changed(&changed, cx);
        // Зміну зроблено на іншій пластині: показуємо її, інакше нічого не видно.
        let shown = restored.and_then(|s| s.plate).filter(|n| changed.contains(n));
        if let Some(index) = shown.and_then(|n| self.plates.iter().position(|p| p.number == n)) {
            self.select_plate(index, cx);
        }
        true
    }

    /// Підпис рядка меню для дії.
    pub(crate) fn layer_action_title(&self, action: &LayerAction) -> SharedString {
        match action {
            LayerAction::Pause => crate::i18n::tr("Пауза на цьому шарі"),
            LayerAction::Filament(0) => crate::i18n::tr("Зміна філаменту на цьому шарі"),
            LayerAction::Filament(n) => crate::tr_format!("Зміна філаменту на цьому шарі: слот {n}", n = n),
            LayerAction::Remove(_, kind) => crate::i18n::tr(removal_title(*kind)),
        }
        .into()
    }

    /// Стан подій для перевірок інтерфейсу.
    pub(crate) fn layer_events_state(&self) -> serde_json::Value {
        let shown = self.preview.as_ref().map(|p| self.shown_events(p)).unwrap_or_default();
        shown
            .iter()
            .map(|e| serde_json::json!([format!("{:?}", e.event.kind), e.event.top_z, e.layer + 1, e.exact]))
            .collect()
    }
}

/// Чи скасує Ctrl+Z на «Перегляді» подію шару, а не покаже пояснення.
pub(crate) fn undo_here(ws: &Workspace) -> bool {
    ws.page == Page::Preview && ws.preview.as_ref().is_some_and(|p| !p.foreign)
}

#[cfg(test)]
mod tests {
    use super::*;
    use LayerEventKind::{Custom, Pause, ToolChange};

    fn tool(top_z: f64, extruder: u32) -> (usize, PlateLayerEvent) {
        (0, PlateLayerEvent { top_z, kind: ToolChange, extruder, color: String::new(), gcode: String::new() })
    }

    #[test]
    fn an_event_stays_at_its_height_when_the_layers_change() {
        let layers = |step: f32| (1..=30).map(move |i| i as f32 * step);
        assert_eq!(layer_at(layers(0.2), 3.0), Some((14, true)));
        // Шар став тоншим: номер інший, висота та сама.
        assert_eq!(layer_at(layers(0.1), 3.0), Some((29, true)));
        // Такої висоти більше немає.
        assert_eq!(layer_at(layers(0.28), 3.0), Some((10, false)));
        assert_eq!(layer_at(layers(0.2), 9.0), Some((29, false)));
        assert_eq!(layer_at(std::iter::empty(), 3.0), None);
    }

    #[test]
    fn the_menu_offers_only_what_the_engine_does() {
        let s = |here: &[(usize, LayerEventKind)], slots, current| Situation {
            here: here.to_vec(), pause_command: true, slots, current, first_layer: false, mixed: false, by_object: false,
        };
        let actions = |s: &Situation| -> Vec<(LayerAction, bool)> {
            rows(s).into_iter().map(|r| (r.action, r.refused.is_none())).collect()
        };
        assert_eq!(actions(&s(&[], 1, 1)), [(LayerAction::Pause, true), (LayerAction::Filament(0), false)]);
        assert_eq!(
            actions(&s(&[(4, Pause), (5, Custom)], 3, 2)),
            [
                (LayerAction::Remove(4, Pause), true),
                (LayerAction::Remove(5, Custom), true),
                (LayerAction::Filament(1), true),
                (LayerAction::Filament(3), true),
            ]
        );
        let refused = |s: Situation| rows(&s).iter().filter_map(|r| r.refused).collect::<Vec<_>>();
        assert_eq!(refused(Situation { pause_command: false, ..s(&[], 2, 1) }), [NO_COMMAND]);
        assert_eq!(refused(Situation { first_layer: true, ..s(&[], 2, 1) }), [FIRST_LAYER]);
        assert_eq!(refused(Situation { mixed: true, ..s(&[], 2, 1) }), [MANY_FILAMENTS]);
        let by_object = Situation { by_object: true, ..s(&[(0, Pause)], 2, 1) };
        assert_eq!(actions(&by_object), [(LayerAction::Remove(0, Pause), true), (LayerAction::Pause, false)]);
    }

    #[test]
    fn the_filament_of_a_layer_follows_the_changes_below_it() {
        let events = [tool(3.0, 2), tool(5.0, 1)];
        assert_eq!([1.0, 3.0, 4.8, 5.0].map(|z| filament_at(&events, z, 1)), [1, 2, 2, 1]);
        assert_eq!(filament_at(&[], 3.0, 3), 3);
    }

    #[test]
    fn the_memo_follows_the_project() {
        let memo = EventMemo::default();
        let mut p = Project::default();
        p.add_plate("1").unwrap();
        let (none, empty) = memo.of(&p, 1);
        assert!(none.is_empty());
        let before = p.clone();
        p.add_layer_event(1, &tool(3.0, 2).1).unwrap();
        let (one, stamp) = memo.of(&p, 1);
        assert!(one.len() == 1 && stamp != empty);
        assert_eq!(memo.of(&before, 1).1, empty, "скасування повертає той самий штамп");
        assert_eq!(memo.of(&p, 1).1, stamp);
    }
}
