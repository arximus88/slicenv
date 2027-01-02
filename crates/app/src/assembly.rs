//! Assembly selection, non-destructive inspection, and scoped process settings.
use crate::{
    jobs::JobKind,
    theme::zed,
    ui::{self, IconName, PrimaryAction as _, Toggle as _},
    widgets::ToastKind,
    workspace::{Page, Workspace},
};
use gpui::{Context, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState};
use project::{Bounds, InstanceRef, VolumeKind};
use std::rc::Rc;

/// Іконка ролі частини: одна родина (квадрат) зі знаком — «+» деталь, «−» віднімання,
/// «*» модифікатор, «×» блокувальник підтримки, «✓» примусові підтримки.
pub fn role_icon(kind: project::VolumeKind) -> crate::ui::IconName {
    use crate::ui::IconName;
    use project::VolumeKind::*;
    match kind {
        Part => IconName::SquarePlus,
        NegativeVolume => IconName::SquareMinus,
        Modifier => IconName::SquareAsterisk,
        SupportBlocker => IconName::SquareX,
        SupportEnforcer => IconName::SquareCheck,
    }
}

pub fn role_name(kind: VolumeKind) -> &'static str {
    match kind {
        VolumeKind::Part => "Деталь",
        VolumeKind::NegativeVolume => "Віднімання",
        VolumeKind::Modifier => "Модифікатор",
        VolumeKind::SupportBlocker => "Блокування підтримки",
        VolumeKind::SupportEnforcer => "Примусова підтримка",
    }
}

/// Рядок діапазону висот у списку об’єктів. Межі замість номера: після скасування дії чи правки
/// з чату виділення не перескакує на інший діапазон, а зникає.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RangeRow {
    pub key: InstanceRef,
    pub min_z: f64,
    pub max_z: f64,
}

impl RangeRow {
    fn index(&self, project: &project::Project) -> Option<usize> {
        project
            .object_layer_ranges(self.key.object)?
            .iter()
            .position(|r| r.min_z == self.min_z && r.max_z == self.max_z)
    }
}

impl Workspace {
    /// Номер виділеного діапазону серед діапазонів вибраного об’єкта.
    pub(crate) fn selected_range(&self) -> Option<usize> {
        let row = self.selected_layer_range?;
        if self.selected != Some(row.key) || self.selected_volume.is_some() || self.selected_instances.len() > 1 {
            return None;
        }
        row.index(self.project.as_ref()?)
    }

    /// Виділяє рядок діапазону. У сцені вибраним стає сам об’єкт.
    pub(crate) fn select_range(&mut self, key: InstanceRef, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.select_instance(Some(key), window, cx);
        self.selected_layer_range = self
            .project
            .as_ref()
            .and_then(|p| p.object_layer_ranges(key.object))
            .and_then(|ranges| ranges.get(index).map(|r| RangeRow { key, min_z: r.min_z, max_z: r.max_z }));
    }

    /// Вікно налаштувань виділеного діапазону. `false` — діапазон не виділено.
    pub(crate) fn open_range_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let range = self.selected_range();
        if range.is_some() {
            self.open_scoped_settings(range, window, cx);
        }
        range.is_some()
    }

    pub fn selected_bounds(&self) -> Option<Bounds> {
        let _profile = paths::profile::Span::new("selected_bounds");
        let key = self.selected?;
        let project = self.project.as_ref()?;
        if let Some(drag) = self.live_drag.as_ref().filter(|d| d.key == key) {
            let local = match drag.volume {
                Some(index) => {
                    project
                        .object(key.object)
                        .ok()?
                        .volumes
                        .get(index)?
                        .transform
                }
                None => project::DAffine3::IDENTITY,
            };
            let delta = project.instance(key).ok()?.transform * local * drag.start.inverse();
            let mut min = project::DVec3::MAX;
            let mut max = project::DVec3::MIN;
            for i in 0..8 {
                let lo = drag.bounds.min;
                let hi = drag.bounds.max;
                let p = delta.transform_point3(project::DVec3::new(
                    if i & 1 == 0 { lo.x } else { hi.x },
                    if i & 2 == 0 { lo.y } else { hi.y },
                    if i & 4 == 0 { lo.z } else { hi.z },
                ));
                min = min.min(p);
                max = max.max(p);
            }
            return Some(Bounds { min, max });
        }
        match self.selected_volume {
            None => self.cached_instance_bounds(key),
            Some(index) => self.cached_volume_bounds(key, index),
        }
    }

    pub fn choose_volume(
        &mut self,
        key: InstanceRef,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = Some(key);
        self.selected_instances = vec![key];
        self.selected_volume = Some(index);
        self.refresh_modifiers();
        self.sync_selection(window, cx);
        cx.notify();
    }

    pub fn toggle_instance(
        &mut self,
        key: InstanceRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_volume = None;
        self.selected_layer_range = None;
        if let Some(i) = self.selected_instances.iter().position(|k| *k == key) {
            self.selected_instances.remove(i);
        } else {
            self.selected_instances.push(key);
        }
        self.selected = self.selected_instances.last().copied();
        self.refresh_modifiers();
        self.dirty = true;
        self.sync_selection(window, cx);
        cx.notify();
    }

    pub fn merge_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keys = self.selected_instances.clone();
        self.checkpoint("Об’єднання");
        let Some(project) = &mut self.project else {
            return;
        };
        match project.merge_instances(&keys) {
            Ok(key) => {
                self.selected = Some(key);
                self.selected_volume = None;
                self.selected_instances = vec![key];
                self.project_changed(window, cx);
            }
            Err(err) => self.toast(
                ToastKind::Error,
                crate::tr_format!("Об’єднання: {err:#}"),
                cx,
            ),
        }
    }

    pub fn can_split_selection(&self) -> bool {
        self.selected_volume.is_none()
            && self
                .selected
                .and_then(|key| self.project.as_ref()?.object(key.object).ok())
                .is_some_and(|o| {
                    o.volumes.len() > 1 && o.volumes.iter().all(|v| v.kind == VolumeKind::Part)
                })
    }

    pub fn split_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_split_selection() {
            return;
        }
        let Some(key) = self.selected else { return };
        self.checkpoint("Розділення");
        let Some(project) = &mut self.project else {
            return;
        };
        match project.split_instance(key) {
            Ok(keys) => {
                self.selected = keys.first().copied();
                self.selected_volume = None;
                self.selected_instances = keys;
                self.project_changed(window, cx);
            }
            Err(err) => self.toast(
                ToastKind::Error,
                crate::tr_format!("Розділення: {err:#}"),
                cx,
            ),
        }
    }

    pub fn refresh_modifiers(&mut self) {
        let mut mesh = if self.page == Page::Prepare && self.show_modifiers {
            self.project
                .as_ref()
                .zip(self.plates.get(self.active_plate))
                .and_then(|(p, plate)| {
                    p.plate_mesh_with_kinds(
                        (plate.number > 0).then_some(plate.number),
                        &[
                            VolumeKind::NegativeVolume,
                            VolumeKind::Modifier,
                            VolumeKind::SupportBlocker,
                            VolumeKind::SupportEnforcer,
                        ],
                    )
                    .ok()
                })
                .map(|s| viewer::Mesh {
                    positions: s.positions,
                    normals: s.normals,
                })
                .unwrap_or_default()
        } else if self.page == Page::Prepare {
            self.selected_volume_mesh().unwrap_or_default()
        } else {
            viewer::Mesh::default()
        };
        // Вибрана негативна частина чи модифікатор видні завжди, навіть цілком усередині
        // моделі: перемикач «Показати…» керує лише невибраними.
        let mut xray = if self.page == Page::Prepare {
            self.selected_volume_mesh().unwrap_or_default()
        } else {
            viewer::Mesh::default()
        };
        if self.page == Page::Prepare {
            let offset = self
                .plates
                .get(self.active_plate)
                .map_or(glam::Vec3::ZERO, |p| self.plate_offset(p.number));
            for p in mesh.positions.iter_mut().chain(xray.positions.iter_mut()) {
                *p = (glam::Vec3::from(*p) + offset).to_array();
            }
        }
        self.renderer.set_modifiers(&mesh);
        self.renderer.set_modifier_xray(&xray);
    }

    fn selected_volume_mesh(&self) -> Option<viewer::Mesh> {
        let key = self.selected?;
        let index = self.selected_volume?;
        let project = self.project.as_ref()?;
        let volume = project.object(key.object).ok()?.volumes.get(index)?;
        if volume.kind == VolumeKind::Part {
            return None;
        }
        let instance = project.instance(key).ok()?;
        if instance.plate.unwrap_or(0) != self.plates.get(self.active_plate)?.number {
            return None;
        }
        let transform = instance.transform * volume.transform;
        let mut mesh = viewer::Mesh::default();
        for triangle in &volume.mesh.triangles {
            let points = triangle.map(|i| {
                transform.transform_point3(project::DVec3::from(volume.mesh.positions[i as usize]))
            });
            let normal = (points[1] - points[0])
                .cross(points[2] - points[0])
                .normalize_or_zero()
                .as_vec3()
                .to_array();
            for point in points {
                mesh.positions.push(point.as_vec3().to_array());
                mesh.normals.push(normal);
            }
        }
        Some(mesh)
    }

    pub(crate) fn has_objects(&self) -> bool {
        self.project.as_ref().is_some_and(|p| !p.objects.is_empty())
    }

    /// Вигляд у розрізі: лише показ, модель не змінюється.
    pub(crate) fn set_section(&mut self, on: bool, cx: &mut Context<Self>) {
        self.cut_enabled = on;
        if on {
            // На самому краю розрізу не видно, і здається, що кнопка нічого не робить.
            self.cut_position.update(cx, |slider, cx| {
                let (at, max) = (slider.values().1, slider.max());
                if at == 0 || at == max {
                    slider.set(0, max / 2, cx);
                }
            });
        }
        self.dirty = true;
        cx.notify();
    }

    pub fn apply_prepare_clip(&mut self, cx: &gpui::App) {
        // Інструмент «Різання»: напівпрозора площина й блакитно-пурпурне прев’ю частин замість перерізу.
        if let Some((plane, bounds)) = self.cut_preview() {
            self.renderer.set_clip_plane(None);
            self.renderer.set_section_plane(Some((plane, bounds)));
            self.renderer.set_cut_tint(Some((plane, bounds)));
            return;
        }
        self.renderer.set_cut_tint(None);
        let section = self.cut_enabled.then(|| self.section_bounds()).flatten().map(|bounds| {
            let mut p = [0.0; 4];
            p[self.cut_axis] = 1.0;
            p[3] = -self.section_height(bounds, cx);
            (p, bounds)
        });
        self.renderer.set_clip_plane(section.map(|(plane, _)| plane));
        if section.is_some() {
            self.renderer.set_section_cap(self.section_solids());
        }
        self.renderer.set_section_guide(section.filter(|_| self.cut_ghost));
    }

    /// Межі «Вигляду у розрізі»: моделі активної пластини, а коли вона порожня — усі моделі.
    fn section_bounds(&self) -> Option<(glam::Vec3, glam::Vec3)> {
        let of = |index: usize| {
            let offset = self.scene_offset(self.plates.get(index)?.number);
            self.plate_mesh_bounds(index).map(|(lo, hi)| (lo + offset, hi + offset))
        };
        of(self.active_plate).or_else(|| {
            (0..self.plates.len()).filter_map(of).reduce(|(a, b), (lo, hi)| (a.min(lo), b.max(hi)))
        })
    }

    /// Координата площини розрізу на вибраній осі.
    fn section_height(&self, (lo, hi): (glam::Vec3, glam::Vec3), cx: &gpui::App) -> f32 {
        let t = self.cut_position.read(cx).values().1 as f32 / 1000.0;
        lo[self.cut_axis] + (hi[self.cut_axis] - lo[self.cut_axis]) * t
    }

    pub fn open_part_kind(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(key), Some(index)) = (self.selected, self.selected_volume) else {
            return;
        };
        self.open_modal(
            Rc::new(move |ws, _, cx| {
                let body = div().flex().flex_col().p(px(12.)).gap(px(6.)).children(
                    [
                        VolumeKind::Part,
                        VolumeKind::NegativeVolume,
                        VolumeKind::Modifier,
                        VolumeKind::SupportBlocker,
                        VolumeKind::SupportEnforcer,
                    ]
                    .into_iter()
                    .map(|kind| {
                        ui::ghost_button(
                            gpui::SharedString::from(format!("part-kind-{kind:?}")),
                            Some(IconName::Box),
                            role_name(kind),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.checkpoint("Роль частини");
                                let result = this
                                    .project
                                    .as_mut()
                                    .map(|p| p.set_volume_kind(key.object, index, kind));
                                match result {
                                    Some(Ok(())) => {
                                        this.close_modal(cx);
                                        this.project_changed(window, cx);
                                    }
                                    Some(Err(err)) => {
                                        this.toast(ToastKind::Error, crate::i18n::tr_rendered(&err.to_string()), cx)
                                    }
                                    None => {}
                                }
                            },
                        ))
                    }),
                );
                let _ = ws;
                crate::widgets::modal("Роль частини", 360., body, None)
            }),
            window,
            cx,
        );
    }

    /// `range` targets one height-range override; None targets the selected object/part.
    pub fn open_scoped_settings(
        &mut self,
        range: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.selected else { return };
        let volume = self.selected_volume.filter(|_| range.is_none());
        let Some(project) = &self.project else { return };
        let Ok(object) = project.object(key.object) else {
            return;
        };
        let ranges = project.object_layer_ranges(key.object).unwrap_or_default();
        let config = if let Some(i) = range {
            ranges.get(i).map(|r| &r.config)
        } else if let Some(i) = volume {
            object.volumes.get(i).map(|v| &v.config)
        } else {
            Some(&object.config)
        };
        let Some(config) = config else { return };
        let keys = [
            ("layer_height", "Висота шару, мм"),
            ("sparse_infill_density", "Заповнення, %"),
            ("wall_loops", "Периметрів"),
        ];
        let fields: Vec<_> = keys
            .into_iter()
            .map(|(key, label)| {
                let initial = config.get(key).cloned().unwrap_or_default();
                let input = cx.new(|cx| {
                    InputState::new(window, cx).placeholder(crate::i18n::tr("Успадковано"))
                });
                input.update(cx, |s, cx| s.set_value(initial, window, cx));
                (key, label, input)
            })
            .collect();
        for (key, _, input) in &fields {
            if let Some(def) = crate::preset_editor::schema().options.get(*key)
                && let Some(spec) = crate::scrub::Spec::option(
                    def,
                    input
                        .read(cx)
                        .value()
                        .trim_end_matches('%')
                        .parse()
                        .unwrap_or(0.0),
                )
            {
                self.bind_scrub(input, spec, crate::scrub::Target::Text);
            }
        }
        let title = if range.is_some() {
            "Налаштування діапазону"
        } else if volume.is_some() {
            "Налаштування частини"
        } else {
            "Налаштування об’єкта"
        };
        let first = fields.first().map(|(_, _, input)| input.clone());
        self.open_modal(
            Rc::new(move |_, window, cx| {
                let mut body = div()
                    .flex()
                    .flex_col()
                    .p(px(12.))
                    .gap(px(8.))
                    .child(div().text_sm().text_color(zed().text_muted).child(crate::i18n::tr(
                    "Порожнє поле успадковує значення. Зміни стосуються всіх копій цього об’єкта.",
                )));
                for (_, label, input) in &fields {
                    body = body.child(ui::prop_row(
                        *label,
                        crate::scrub::field(input, Input::new(input), window, cx),
                    ));
                }
                let save_fields = fields.clone();
                let footer = ui::accent_button("scoped-save", IconName::Save, "Застосувати", true)
                    .on_primary(cx.listener(move |this, _, window, cx| {
                        let Some(p) = &this.project else { return };
                        let Ok(o) = p.object(key.object) else { return };
                        let mut ranges = p
                            .object_layer_ranges(key.object)
                            .unwrap_or_default()
                            .into_iter()
                            .cloned()
                            .collect::<Vec<_>>();
                        let mut config = if let Some(i) = range {
                            ranges.get(i).map(|r| r.config.clone())
                        } else if let Some(i) = volume {
                            o.volumes.get(i).map(|v| v.config.clone())
                        } else {
                            Some(o.config.clone())
                        };
                        let Some(config) = &mut config else { return };
                        for (key, _, input) in &save_fields {
                            let text = input.read(cx).value().trim().replace(',', ".");
                            if text.is_empty() {
                                config.remove(*key);
                                continue;
                            }
                            let json = serde_json::Value::String(text.clone());
                            if this.settings_schema.validate(key, &json).is_err() {
                                this.toast(ToastKind::Error, crate::preset_editor::refusal(this.settings_schema, key, &text), cx);
                                crate::widgets::focus_selected(input, window, cx);
                                return;
                            }
                            config.insert(key.to_string(), text);
                        }
                        let config = config.clone();
                        this.checkpoint("Налаштування об’єкта / частини");
                        let Some(p) = &mut this.project else { return };
                        let result = if let Some(i) = range {
                            ranges[i].config = config;
                            p.set_layer_ranges(key.object, ranges)
                        } else if let Some(i) = volume {
                            p.set_volume_config(key.object, i, config)
                        } else {
                            p.set_object_config(key.object, config)
                        };
                        match result {
                            Ok(()) => {
                                this.close_modal(cx);
                                this.finish_checkpoint();
                                // Config overrides do not change triangles, transforms,
                                // selection, or the boolean preview. Invalidate slicing
                                // without regenerating every plate and uploading meshes.
                                this.edited = true;
                                this.cancel_slice();
                                this.preview = None;
                                cx.notify();
                            }
                            Err(err) => this.toast(ToastKind::Error, crate::i18n::tr_rendered(&err.to_string()), cx),
                        }
                    }));
                let footer = div()
                    .flex()
                    .gap(px(6.))
                    .child(ui::ghost_button("scoped-cancel", None, "Скасувати").on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))))
                    .child(footer)
                    .into_any_element();
                crate::widgets::modal(title, 540., body, Some(footer))
            }),
            window,
            cx,
        );
        if let Some(first) = first {
            crate::widgets::focus_selected(&first, window, cx);
        }
    }
}

pub fn cut_card(ws: &Workspace, cx: &mut Context<Workspace>) -> Option<gpui::AnyElement> {
    if !ws.cut_enabled {
        return None;
    }
    let mut row = ui::scene_control("prepare-section-card")
        .absolute()
        .top(px(174.))
        .right(px(12.))
        .w(px(260.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(zed().panel.opacity(0.96))
        .border_1()
        .border_color(zed().border);
    let mut axes = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(div().flex_1().text_xs().text_color(zed().text_muted).child(crate::i18n::tr("Напрямок")));
    for (axis, label) in ["X", "Y", "Z"].into_iter().enumerate() {
        axes = axes.child(
            ui::ghost_button(("section-axis", axis), None, label)
                .toggled(axis == ws.cut_axis)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.cut_axis = axis;
                    this.dirty = true;
                    cx.notify();
                })),
        );
    }
    row = row
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(crate::i18n::tr("Вигляд у розрізі")),
                )
                .child(
                    ui::icon_button("section-close", IconName::X, "Вийти з розрізу (Esc)")
                        .on_click(cx.listener(|this, _, _, cx| this.set_section(false, cx))),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(zed().text_muted)
                .whitespace_normal()
                .child(crate::i18n::tr("Показує, що всередині. Сама модель не змінюється.")),
        )
        .child(axes)
        .child(ws.cut_position.clone())
        .child(
            div()
                .flex()
                .items_center()
                .child(div().flex_1().min_w_0().text_sm().child(crate::i18n::tr("Показувати площину")))
                .child(crate::widgets::switch("section-ghost", ws.cut_ghost).on_click(cx.listener(|this, _, _, cx| {
                    this.cut_ghost = !this.cut_ghost;
                    this.preferences.section_plane = this.cut_ghost;
                    this.save_preferences(cx);
                    this.dirty = true;
                    cx.notify();
                }))),
        )
        .child(div().text_xs().text_color(zed().text_muted).child({
            let height = ws.section_bounds().map_or(0.0, |bounds| ws.section_height(bounds, cx));
            crate::tr_format!(
                "{} = {height:.2} мм",
                ["X", "Y", "Z"][ws.cut_axis]
            )
        }));
    Some(row.into_any_element())
}

impl Workspace {
    /// Add STL geometry to the current project; opening a 3MF still preserves its full archive.
    pub fn prompt_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.is_none() {
            self.prompt_open(window, cx);
            return;
        }
        // Знімок до діалогу: результат належить цьому проєкту, геометрії й пластині.
        let mut origin = self.job_target().geometry().active_plate();
        if let Some(plate) = self.plates.get(self.active_plate).map(|p| p.number) {
            origin = origin.plate_exists(plate);
        }
        let prompt = crate::file_menu::prompt_open(
            window,
            crate::file_menu::OpenKind::Stl,
            "Додати STL",
            true,
        );
        cx.spawn_in(window, async move |this, cx| {
            let paths = prompt.await;
            if paths.is_empty() {
                return;
            }
            this.update(cx, |this, cx| {
                this.spawn_job(
                    JobKind::Import,
                    origin,
                    move || {
                        paths
                            .into_iter()
                            .map(|path| {
                                anyhow::ensure!(
                                    path.extension()
                                        .is_some_and(|e| e.eq_ignore_ascii_case("stl")),
                                    "Додати на пластину можна STL. Проєкт 3MF відкрийте на «Головній»."
                                );
                                project::Project::load_stl(&path)
                            })
                            .collect::<anyhow::Result<Vec<_>>>()
                    },
                    |this, loaded, window, cx| this.add_imported_stl(loaded, window, cx),
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    fn add_imported_stl(
        &mut self,
        loaded: anyhow::Result<Vec<project::Project>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let imported = match loaded {
            Ok(v) => v,
            Err(err) => {
                self.toast(ToastKind::Error, crate::i18n::tr_rendered(&err.to_string()), cx);
                return;
            }
        };
        let Some(number) = self
            .plates
            .get(self.active_plate)
            .and_then(|p| (p.number > 0).then_some(p.number))
        else {
            return;
        };
        let Some(project) = &self.project else {
            return;
        };
        let mut staged = project.clone();
        let (lo, hi) = self.bed_bounds();
        let mut groups = Vec::new();
        let mut next = staged.objects.iter().map(|o| o.id).max().unwrap_or(0);
        for p in imported {
            for mut object in p.objects {
                let Some(id) = next.checked_add(1) else {
                    self.toast(ToastKind::Error, "Вичерпано ID об’єктів", cx);
                    return;
                };
                next = id;
                object.id = id;
                for instance in &mut object.instances {
                    instance.plate = Some(number);
                }
                staged.objects.push(object);
                groups.push(vec![InstanceRef { object: id, instance: 0 }]);
            }
        }
        staged.sync_plates();
        // Координати STL — система CAD, а не місце на столі: центр, а як зайнято — поруч.
        let placed = groups
            .iter()
            .try_for_each(|g| staged.center_on_bed(g[0], lo, hi))
            .and_then(|()| self.sites().place(&mut staged, &groups, number));
        let placed = match placed {
            Ok(placed) => placed,
            Err(err) => {
                self.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx);
                return;
            }
        };
        self.checkpoint("Імпорт моделей");
        self.project = Some(staged);
        self.selected_volume = None;
        self.selected = Some(InstanceRef {
            object: next,
            instance: 0,
        });
        self.selected_instances = self.selected.into_iter().collect();
        self.project_changed(window, cx);
        if !placed {
            self.tell_no_room(number, cx);
        }
    }
}

impl Workspace {
    pub fn invalidate_geometry(&mut self) {
        self.invalidate_geometry_live();
        self.rebuild_instance_bounds();
    }

    /// Як `invalidate_geometry`, але відомо, яким проєкт був до зміни: застарівають лише пластини,
    /// чий вміст справді інший, а нарізка решти триває.
    pub(crate) fn invalidate_changed(&mut self, before: &project::Project) {
        let changed = self.project.as_ref().map_or_else(Vec::new, |p| crate::plate_strip::changed_plates(before, p));
        self.note_plate_edits(changed.iter().copied());
        if self.slicing_any_of(&changed) {
            self.stop_slice();
        } else {
            // Шари показаної пластини прочитаються заново: нарізка, що йде, про них не знає.
            self.jobs.cancel(JobKind::GcodePreview);
            self.early_preview = None;
        }
        self.reset_geometry_caches();
        self.rebuild_instance_bounds();
    }

    /// Як `invalidate_geometry`, але без точних рамок: під час живого жесту (Move/Rotate/
    /// Scale) рамка вибраного береться з кутів стартової, точні — після відпускання.
    pub fn invalidate_geometry_live(&mut self) {
        // Нарізки інших пластин чинні: їхній вміст звіряється відбитком (`plate_strip`).
        self.note_plate_edit();
        self.stop_slice();
        self.reset_geometry_caches();
    }

    /// Кеші, що залежать від геометрії сцени, без зупинки нарізки (зміна показаної пластини).
    pub(crate) fn reset_geometry_caches(&mut self) {
        self.geometry_revision = self.geometry_revision.wrapping_add(1);
        self.invalidate_plate_bounds();
        // Булеве прев’ю тут не скидається: результати прив’язані до відбитків частин
        // кожного об’єкта (`boolean_cache.rs`), рух усього об’єкта їх не робить застарілими.
    }

    pub fn refresh_prepare_mesh(&mut self) {
        let _profile = paths::profile::Span::new("refresh_prepare_mesh");
        self.sync_plate_scene();
    }

    /// Фонове віднімання для об’єктів показаних пластин, чий результат застарів. Працює й
    /// під час жесту: поки тягнуть негативну частину, кожен готовий результат одразу
    /// запускає наступний (пропуск кадрів замість черги), а на екрані — останній готовий.
    pub fn ensure_geometry_preview(&mut self, cx: &mut Context<Self>) {
        if !self.boolean_preview || self.jobs.is_running(JobKind::BooleanPreview) {
            return;
        }
        let Some(project) = &self.project else { return };
        self.boolean.reset_for(self.project_epoch);
        let solo = self.solo_plate();
        let shown: Vec<Option<u32>> = self
            .plates
            .iter()
            .filter(|p| solo.is_none_or(|s| s == p.number))
            .map(|p| (p.number > 0).then_some(p.number))
            .collect();
        let active = self
            .plates
            .get(self.active_plate)
            .map(|p| (p.number > 0).then_some(p.number));
        let on = |object: &project::Object, plates: &dyn Fn(Option<u32>) -> bool| {
            object.instances.iter().any(|i| plates(i.plate))
        };
        let visible: Vec<&project::Object> = project
            .objects
            .iter()
            .filter(|o| on(o, &|plate| shown.contains(&plate)))
            .collect();
        if !visible.iter().any(|o| self.boolean.failed_now(o)) {
            self.geometry_error = None;
        }
        // Спершу показана пластина: її чекають, решта — у наступних задачах.
        let mut stale: Vec<&project::Object> = visible
            .iter()
            .copied()
            .filter(|o| self.boolean.needs(o) && on(o, &|plate| Some(plate) == active))
            .collect();
        if stale.is_empty() {
            stale = visible.into_iter().filter(|o| self.boolean.needs(o)).collect();
        }
        if stale.is_empty() {
            return;
        }
        // Лише те, що бере участь у відніманні: без інстансів, конфігу й метаданих об’єкта.
        let work: Vec<_> = stale
            .into_iter()
            .map(|o| {
                let print = crate::boolean_cache::fingerprint(o);
                let object = project::Object {
                    id: o.id,
                    name: o.name.clone(),
                    volumes: o.volumes.clone(),
                    ..project::Object::default()
                };
                (o.id, print, object)
            })
            .collect();
        // Лише документ: зміни геометрії перевіряють відбитки при показі, а не відкидають задачу.
        self.spawn_job(
            JobKind::BooleanPreview,
            self.job_target(),
            move || {
                work.into_iter()
                    .map(|(id, print, object)| {
                        let result =
                            geometry::object_preview(&object).map_err(|err| format!("{err:#}"));
                        (id, print, result)
                    })
                    .collect::<Vec<_>>()
            },
            move |this, results, _, cx| {
                let mut first_error = None;
                for (id, print, result) in results {
                    if let Err(err) = this.boolean.store(id, print, result) {
                        first_error.get_or_insert(err);
                    }
                }
                if let Some(err) = first_error {
                    let err = crate::i18n::tr_rendered(&err);
                    let error = crate::tr_format!("Попередній вигляд віднімання: {err:#}");
                    // Під час жесту кожен кадр — новий стан: сповіщення лише про першу помилку.
                    let gesture = this.moving.is_some() || this.gizmo_drag.is_some();
                    if this.geometry_error.is_none() && !gesture {
                        this.toast(ToastKind::Error, error.clone(), cx);
                    }
                    this.geometry_error = Some(error.into());
                }
                if this.page == Page::Prepare {
                    this.sync_scene_items();
                    this.dirty = true;
                }
                cx.notify();
            },
            cx,
        );
    }
}

impl Workspace {
    /// Flush live edits before navigation, even if a platform mouse-up was lost.
    pub fn finish_scene_gesture(&mut self) {
        // A navigation/tool change can end a gesture without a mouse-up event.
        self.finish_live_drag();
        if let Some(drag) = &self.gizmo_drag
            && drag.readout.is_some()
            && self.selected_volume.is_none()
            && !matches!(drag.handle, viewer::Handle::Move(_))
            && let Some(project) = self.project.as_mut()
        {
            let _ = project.drop_to_bed(drag.key);
        }
        self.finish_checkpoint();
        if self.edited && (self.moving.is_some() || self.gizmo_drag.is_some()) {
            let number = self.plates.get(self.active_plate).map(|p| p.number);
            if let Some(project) = &self.project {
                match crate::objects::plates_of(project) {
                    Ok(plates) => {
                        self.plates = plates;
                        self.invalidate_plate_bounds();
                        self.active_plate = number
                            .and_then(|n| self.plates.iter().position(|p| p.number == n))
                            .unwrap_or(0);
                    }
                    Err(err) => self.error = Some(crate::i18n::tr_error(&err).into()),
                }
            }
        }
        self.moving = None;
        self.moving_group.clear();
        self.click_collapse = None;
        self.gizmo_drag = None;
        self.drag_from = None;
        self.drag_moved = false;
        self.panning = None;
    }
}

#[cfg(test)]
mod range_row_tests {
    use super::*;

    #[test]
    fn selected_range_follows_its_heights_not_its_number() {
        let mut p = project::Project::default();
        p.add_plate("1").unwrap();
        let key = p
            .add_mesh_object("a", project::IndexedMesh::cylinder(5., 20., 8), 1, [100.; 2], [0.; 2], [256.; 2])
            .unwrap();
        p.add_layer_range(key.object).unwrap();
        p.add_layer_range(key.object).unwrap();
        let mut ranges: Vec<_> = p.object_layer_ranges(key.object).unwrap().into_iter().cloned().collect();
        let row = RangeRow { key, min_z: ranges[1].min_z, max_z: ranges[1].max_z };
        assert_eq!(row.index(&p), Some(1));
        ranges.remove(0);
        p.replace_layer_ranges(key.object, ranges).unwrap();
        assert_eq!(row.index(&p), Some(0));
        p.replace_layer_ranges(key.object, Vec::new()).unwrap();
        assert_eq!(row.index(&p), None);
    }
}
