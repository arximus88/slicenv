//! Тестовий seam: знімок стану UI одним JSON-об’єктом.
//!
//! Два споживачі, один формат:
//! * `SLICENV_UI_TRACE=1` — рядок `UI_TRACE {json}` у stderr, лише коли стан змінився
//!   (приймальні скрипти `crates/app/verification/*.py` читають останній рядок);
//! * MCP-інструмент `ui_state` (read-only) — той самий об’єкт на запит.
//!
//! Без `SLICENV_UI_TRACE` цикл кадру платить одне читання статичного прапорця.
use std::{cell::RefCell, sync::OnceLock};

use gpui::App;
use serde_json::{Value, json};

use crate::workspace::{Page, Workspace};

pub(crate) fn trace_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| paths::env("SLICENV_UI_TRACE").is_some())
}

thread_local! {
    /// Останній надрукований знімок: GPUI-стан живе на одному потоці.
    static LAST_TRACE: RefCell<String> = const { RefCell::new(String::new()) };
}

impl Workspace {
    pub(crate) fn ui_state(&self, cx: &App) -> Value {
        let layers = self.preview.as_ref().map(|p| p.layers.read(cx).values());
        let moves = self.preview.as_ref().map(|p| p.moves.read(cx).values().1);
        let viewport = self.viewport_bounds.map(|b| {
            [
                f32::from(b.origin.x),
                f32::from(b.origin.y),
                f32::from(b.size.width),
                f32::from(b.size.height),
            ]
        });
        let mut state = json!({
            "page": match self.page { Page::Prepare => "prepare", Page::Preview => "preview", _ => "other" },
            "language": self.preferences.language,
            "shown_language": crate::i18n::language(),
            "process_dirty": self.process_editor.as_ref().is_some_and(|e| e.is_dirty()),
            "preferences_light": crate::theme::is_light(),
            "preferences_theme": self.preferences.theme,
            "theme_background": crate::theme::zed_hex_background(),
            "zoom_to_cursor": self.preferences.zoom_to_cursor,
            "reverse_zoom": self.preferences.reverse_zoom,
            "left_drag_moves": self.preferences.left_drag_moves,
            "navigation_cube": self.preferences.navigation_cube,
            "engine": self.engine.as_ref().map(|e| e.kind.name()),
            "engine_label": self.engine_label,
            "engine_loading": self.engine_loading,
            "schema_options": self.settings_schema.options.len(),
            "camera": [self.camera.yaw, self.camera.pitch, self.camera.distance, self.camera.target.x, self.camera.target.y, self.camera.target.z],
            "viewport": viewport,
            "preview_scheme": self.preview.as_ref().map(|p| p.options.scheme.name_uk()),
            "layers": layers,
            "moves": moves,
            "selected": self.selected.map(|k| [k.object as usize, k.instance]),
            "volume": self.selected_volume,
            "gizmo": self.gizmo_drag.is_some(),
            "selected_bounds": self.selected_bounds().map(|b| [b.min.to_array(), b.max.to_array()]),
            "object_bounds": self.selected.and_then(|k| self.project.as_ref()?.instance_bounds(k).ok()?).map(|b| [b.min.to_array(), b.max.to_array()]),
            "active_plate": self.plates.get(self.active_plate).map(|p| p.number),
            "plate_offsets": self.plates.iter().map(|p| (p.number, self.plate_offset(p.number).to_array())).collect::<Vec<_>>(),
            "object_count": self.project.as_ref().map(|p| p.objects.len()),
            "selection_count": self.selected_instances.len(),
            "volume_count": self.selected.and_then(|k| self.project.as_ref()?.object(k.object).ok()).map(|o| o.volumes.len()),
            "edited": self.edited,
            "save_confirmed": self.save_target.is_some(),
            "boolean_ready": !self.boolean.is_empty() && self.project.as_ref().is_some_and(|p| self.boolean.is_current(p.objects.iter())),
            "xray": self.xray,
            "orthographic": self.camera.orthographic,
            "section": self.cut_enabled,
            "section_axis": self.cut_axis,
            "section_position": self.cut_position.read(cx).values().1,
            "section_ghost": self.cut_ghost,
            "navigation_drag": self.navigation_dragging(),
            "navigation_tween": self.navigation_animating(),
        });
        // Ряд біля куба, меню «Вигляд»; `nav` — верх, правий відступ і висота куба з рядом.
        state["view"] = self.view_state();
        // Накладки сцени: що ввімкнено, рамки підписів `[x, y, w, h]` і їхні деталі.
        state["overlays"] = json!({
            "labels": self.preferences.object_labels,
            "balance": self.preferences.balance_marks,
            "label_frames": self.label_frames(),
        });
        // Окремим об’єктом: `json!` вичерпує ліміт рекурсії макросів на довгому переліку.
        state["shell"] = json!({
            "mode": match self.page {
                Page::Home => "home",
                Page::Prepare => "prepare",
                Page::Preview => "preview",
                Page::Device => "device",
            },
            "project_bar": self.project_bar.shown().map(|d| d.name()),
            // Рамка панелі й ширина центру, в якому вона стоїть.
            "project_bar_bounds": self.project_bar.geometry().map(|(b, _)| b),
            "project_bar_room": self.project_bar.geometry().map(|(_, w)| w),
            "project": self.model_name,
            // Вкладки по порядку: назва, чи активна, чи є незбережені зміни.
            "tabs": self.tab_infos().iter().map(|t| json!([t.name, t.active, t.edited])).collect::<Vec<_>>(),
            "docks": [self.left_dock_shown(), self.right_dock_shown()],
            "dock_widths": json!([self.dock_fit().left.map(|d| d.width), self.dock_fit().right.map(|d| d.width)]),
            // Смуга під сценою: крок, текст, підпис кнопки, чи вона активна.
            "ready": self.shows_ready_strip().then(|| {
                let (text, button, on) = self.ready_words();
                json!([self.ready_step().name(), text, button, on])
            }),
            "toasts": self.toasts.iter().map(|t| t.text.to_string()).collect::<Vec<_>>(),
            "slicing": self.slicing(),
            "can_slice": self.can_slice(),
            "can_print": self.can_send_print(),
            // Що на «Перегляді»: шари нарізки, файлу чи швидкого перегляду; скільки шарів.
            "layers_from": self.preview.as_ref().map(|p| match (p.contours, p.foreign) {
                (true, _) => "instant",
                (_, true) => "file",
                _ => "slice",
            }),
            // Готовий `.gcode.3mf`: показана пластина й скільки їх у файлі.
            "file": self.shown_file().map(|(_, plate)| json!([plate.number, self.file_plate_count()])),
            "layer_count": self.preview.as_ref().map(|p| p.toolpath.layer_count()),
            "instant_drawing": self.instant.drawing(),
            // Смуги шарів і ходів: чи розгорнуто, рядок меню, закріплені смуги.
            "strips": self.strips.state(),
            "layer_events": self.layer_events_state(),
            "warnings": self.after_slice_messages(),
            "pinned_strips": self.preferences.pinned_strips,
            "live": self.cloud.live.state(),
            "photo": self.preview.as_ref().is_some_and(|p| p.photo_on()),
            "sliced": matches!(self.slice_state, crate::workspace::SliceState::Done(_)),
            "modal": self.modal.is_some(),
            "update": self.update_notice_version(),
            "wizard": self.wizard.is_some(),
            // Інструмент сцени й чи є в нього панель параметрів.
            "tool": self.tool.map(|t| t.key()),
            "tool_panel": self.tool.is_some() && self.tool_panel.is_some(),
            "bed_type": self.selection.bed_type,
            // Скільки пластин мають готову мініатюру.
            "plate_thumbs": self.plate_slicing.thumbs_ready(),
        });
        state
    }

    /// Друкує `UI_TRACE` лише при зміні стану. Викликати тільки під `trace_enabled()`.
    pub(crate) fn trace_ui_state(&self, cx: &App) {
        let state = self.ui_state(cx).to_string();
        LAST_TRACE.with_borrow_mut(|last| {
            if *last != state {
                eprintln!("UI_TRACE {state}");
                *last = state;
            }
        });
    }
}
