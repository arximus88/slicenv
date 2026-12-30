//! Редагування проєкту на «Підготовці»: список об’єктів, вибір (кліком у сцені або в
//! списку), переміщення / поворот / масштаб, пластини, розкладання й збереження 3MF.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use gpui::{Context, Entity, SharedString, Window, div, prelude::*, px};
use gpui_component::{
    input::{Input, InputEvent, InputState},
};
use project::{DQuat, DVec3, InstanceRef, Project};
use viewer::Plate;

use crate::{
    save_flow::SaveType,
    theme::zed,
    ui::{self, IconName, PrimaryAction as _, Toggle as _, Tooltip},
    widgets::ToastKind,
    workspace::Workspace,
};

/// Поля трансформації вибраного об’єкта; живуть увесь час, значення оновлюються з вибору.
pub struct TransformInputs {
    x: Entity<InputState>,
    y: Entity<InputState>,
    z_rot: Entity<InputState>,
    scale: Entity<InputState>,
}

#[derive(Clone, Copy)]
enum Field {
    X,
    Y,
    Rotate,
    Scale,
}

/// Поле `input` у фокусі: повідомляє, що з нього йдуть, — підписник запише значення.
pub(crate) fn leave_input(input: &Entity<InputState>, window: &Window, cx: &mut Context<Workspace>) -> bool {
    let focused = gpui::Focusable::focus_handle(input.read(cx), cx).is_focused(window);
    if focused {
        input.update(cx, |_, cx| cx.emit(InputEvent::Blur));
    }
    focused
}

/// Пластини й GPU-сітки частин будуються у `viewer` — там їх міряють бенчмарки без вікна.
pub use viewer::{local_mesh, plates_of};

pub fn load_project(path: &Path) -> anyhow::Result<(Project, Vec<Plate>)> {
    let project = Project::load(path)?;
    let plates = plates_of(&project)?;
    Ok((project, plates))
}

fn plate_key(number: u32) -> Option<u32> {
    (number > 0).then_some(number)
}

impl TransformInputs {
    /// Див. `Workspace::after_field`.
    pub(crate) fn leave_field(&self, window: &Window, cx: &mut Context<Workspace>) -> bool {
        [&self.x, &self.y, &self.z_rot, &self.scale].into_iter().any(|input| leave_input(input, window, cx))
    }

    pub fn new(
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> (Self, Vec<gpui::Subscription>) {
        let mut subs = Vec::new();
        let mut make = |field: Field, window: &mut Window, cx: &mut Context<Workspace>| {
            let input = cx.new(|cx| InputState::new(window, cx));
            subs.push(cx.subscribe_in(
                &input,
                window,
                move |this, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        let text = input.read(cx).value().trim().replace(',', ".");
                        if let Ok(value) = text.trim_end_matches(['%', '°']).parse::<f64>() {
                            this.apply_field(field, value, window, cx);
                        }
                        // Відхилене чи нечислове не лишається в полі: інакше Blur після Enter
                        // повторив би ту саму помилку.
                        this.sync_transform_inputs(window, cx);
                    }
                },
            ));
            input
        };
        let inputs = Self {
            x: make(Field::X, window, cx),
            y: make(Field::Y, window, cx),
            z_rot: make(Field::Rotate, window, cx),
            scale: make(Field::Scale, window, cx),
        };
        (inputs, subs)
    }
}

impl Workspace {
    /// Після будь-якої зміни проєкту: перебудувати сітки, рамку вибору й скинути нарізку.
    pub(crate) fn project_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _profile = settings::profile::Span::new("project_changed");
        let before = self.finish_checkpoint();
        self.project_changed_since(before, window, cx);
    }

    /// `before` — проєкт до зміни: з ним чинними лишаються нарізки пластин, яких вона не торкнулась.
    pub(crate) fn project_changed_since(
        &mut self,
        before: Option<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edited = true;
        match &before {
            Some(before) => self.invalidate_changed(before),
            None => self.invalidate_geometry(),
        }
        self.preview = None;
        if let Some(project) = &self.project {
            match plates_of(project) {
                Ok(plates) => {
                    let number = self.plates.get(self.active_plate).map(|p| p.number);
                    self.plates = plates;
                    self.invalidate_plate_bounds();
                    self.active_plate = number
                        .and_then(|n| self.plates.iter().position(|p| p.number == n))
                        .unwrap_or(0)
                        .min(self.plates.len().saturating_sub(1));
                    self.forget_gone_plates(before.as_ref());
                    self.restore_slice_state();
                    self.sync_plate_scene();
                }
                Err(err) => self.error = Some(crate::i18n::tr_error(&err).into()),
            }
        }
        if self.selected.is_some_and(|key| {
            self.project
                .as_ref()
                .is_none_or(|p| p.instance(key).is_err())
        }) {
            self.selected = None;
        }
        self.selected_volume = self.selected_volume.filter(|&i| {
            self.selected
                .and_then(|k| self.project.as_ref()?.object(k.object).ok())
                .is_some_and(|o| i < o.volumes.len())
        });
        self.selected_instances.retain(|k| {
            self.project
                .as_ref()
                .is_some_and(|p| p.instance(*k).is_ok())
        });
        self.refresh_modifiers();
        self.sync_selection(window, cx);
        cx.notify();
    }

    /// Рамки вибраних об’єктів показаної пластини (мультивибір) на «Підготовці».
    pub fn update_highlight(&mut self) {
        self.sync_tool();
        let number = self.plates.get(self.active_plate).map(|p| p.number);
        let mut boxes = Vec::new();
        if self.page == crate::workspace::Page::Prepare
            && let Some(project) = self.project.as_ref()
        {
            // Первинний — з урахуванням живого перетягування й вибраної частини.
            if let Some(key) = self.selected
                && project
                    .instance(key)
                    .is_ok_and(|i| Some(i.plate.unwrap_or(0)) == number)
                && let Some(b) = self.scene_selected_bounds()
            {
                boxes.push((b.min.as_vec3(), b.max.as_vec3()));
            }
            for key in &self.selected_instances {
                if Some(*key) == self.selected {
                    continue;
                }
                let Ok(instance) = project.instance(*key) else {
                    continue;
                };
                if Some(instance.plate.unwrap_or(0)) != number {
                    continue;
                }
                if let Some(mut b) = self.cached_instance_bounds(*key) {
                    let offset = self.plate_offset(instance.plate.unwrap_or(0)).as_dvec3();
                    b.min += offset;
                    b.max += offset;
                    boxes.push((b.min.as_vec3(), b.max.as_vec3()));
                }
            }
        }
        self.renderer.set_highlights(boxes);
        self.sync_warning_boxes();
        // Наведення перерахується з наступним рухом миші.
        self.hovered = None;
        self.renderer.set_hover(None);
        self.dirty = true;
    }

    /// Бліда рамка під курсором; кадр перерендерюється лише коли обʼєкт під курсором змінився.
    pub fn update_hover(&mut self, position: Option<gpui::Point<gpui::Pixels>>) -> bool {
        let position = position.filter(|_| self.page == crate::workspace::Page::Prepare);
        let label = position.and_then(|p| self.label_at(p));
        let hit = match position {
            Some(_) if label.is_some() => label,
            Some(position) => match self.hover_test(position) {
                viewer::pick::Pick::Hit(key) => Some(key),
                viewer::pick::Pick::Miss => None,
                // Структуру великої сітки ще будує фон: наведення лишається як було.
                viewer::pick::Pick::Pending => return false,
            },
            None => None,
        };
        let on_selected = hit.is_some() && hit == self.selected;
        let changed = on_selected != self.hover_on_selected;
        self.hover_on_selected = on_selected;
        self.set_hovered(hit) | changed
    }

    /// Наведення з будь-якого боку — зі сцени чи з дерева; вибраний обʼєкт уже має свою рамку.
    pub fn set_hovered(&mut self, key: Option<InstanceRef>) -> bool {
        let key =
            key.filter(|key| !self.selected_instances.contains(key) && Some(*key) != self.selected);
        if key == self.hovered {
            return false;
        }
        self.hovered = key;
        let bounds = key.and_then(|key| {
            let mut b = self.cached_instance_bounds(key)?;
            let offset = self.instance_offset(key).as_dvec3();
            b.min += offset;
            b.max += offset;
            Some(b)
        });
        self.renderer
            .set_hover(bounds.map(|b| (b.min.as_vec3(), b.max.as_vec3())));
        self.dirty = true;
        true
    }

    /// Рамка в сцені й значення в полях — з поточного вибору.
    pub fn sync_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_highlight();
        self.refresh_tool_panel(window, cx);
        self.sync_transform_inputs(window, cx);
    }

    /// Поля трансформації — зі справжнього стану вибраного об’єкта.
    fn sync_transform_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.selected_bounds();
        if let (Some(b), Some(inputs)) = (bounds, &self.transform_inputs) {
            let center = b.center();
            let scale = self
                .selected
                .and_then(|key| self.project.as_ref()?.instance(key).ok())
                .map(|i| i.transform.matrix3.x_axis.length() * 100.0)
                .unwrap_or(100.0);
            let values = [
                (&inputs.x, format!("{:.2}", center.x)),
                (&inputs.y, format!("{:.2}", center.y)),
                (&inputs.z_rot, "0".to_string()),
                (&inputs.scale, format!("{scale:.1}")),
            ];
            for (input, value) in values {
                input.update(cx, |state, cx| state.set_value(value, window, cx));
            }
        }
    }

    pub fn select_instance(
        &mut self,
        key: Option<InstanceRef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(key) = key {
            let number = self
                .project
                .as_ref()
                .and_then(|p| p.instance(key).ok())
                .map(|i| i.plate.unwrap_or(0));
            if let Some(index) = self.plates.iter().position(|p| Some(p.number) == number) {
                self.show_plate(index);
            }
        }
        self.selected = key;
        self.selected_volume = None;
        self.selected_layer_range = None;
        self.selected_instances = key.into_iter().collect();
        self.refresh_modifiers();
        self.sync_selection(window, cx);
        cx.notify();
    }

    /// Виконує редагування вибраного інстансу й показує помилку сповіщенням.
    pub(crate) fn edit_selected(
        &mut self,
        label: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Project, InstanceRef) -> anyhow::Result<Option<InstanceRef>>,
    ) {
        self.checkpoint(label);
        let (Some(project), Some(key)) = (self.project.as_mut(), self.selected) else {
            return;
        };
        match edit(project, key) {
            Ok(next) => {
                if self.selected != next {
                    self.selected_volume = None;
                    self.selected_instances = next.into_iter().collect();
                }
                self.selected = next;
                self.project_changed(window, cx);
            }
            Err(err) => self.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx),
        }
    }

    pub(crate) fn transform_scrub_binding(
        &self,
        id: gpui::EntityId,
    ) -> Option<crate::scrub::Binding> {
        use crate::scrub::*;
        let inputs = self.transform_inputs.as_ref()?;
        let (target, step) = if id == inputs.x.entity_id() {
            (Transform::Position(0), 0.1)
        } else if id == inputs.y.entity_id() {
            (Transform::Position(1), 0.1)
        } else if id == inputs.z_rot.entity_id() {
            (Transform::Rotate(2), 1.0)
        } else if id == inputs.scale.entity_id() {
            (Transform::UniformPercent, 1.0)
        } else {
            return None;
        };
        let mut spec = Spec::unit(step);
        if matches!(target, Transform::UniformPercent) {
            spec.min = 0.1;
            spec.max = 10000.;
        }
        Some(Binding {
            spec,
            target: Target::Transform(target),
        })
    }

    fn apply_field(
        &mut self,
        field: Field,
        value: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !value.is_finite() {
            return;
        }
        // Values shown with two/one decimals must not mutate on an unchanged blur.
        if let Some(bounds) = self.selected_bounds() {
            let unchanged = match field {
                Field::X => (value - bounds.center().x).abs() < 0.0051,
                Field::Y => (value - bounds.center().y).abs() < 0.0051,
                Field::Rotate => value.abs() < 1e-10,
                Field::Scale => self
                    .selected
                    .and_then(|k| self.project.as_ref()?.instance(k).ok())
                    .is_some_and(|i| {
                        (value - i.transform.matrix3.x_axis.length() * 100.0).abs() < 0.051
                    }),
            };
            if unchanged {
                return;
            }
        }
        let label = match field {
            Field::X | Field::Y => "Переміщення",
            Field::Rotate => "Поворот",
            Field::Scale => "Масштабування",
        };
        self.edit_selected(label, window, cx, |project, key| {
            let bounds = project.instance_bounds(key)?.context("порожній об’єкт")?;
            match field {
                Field::X => {
                    project.translate(key, DVec3::new(value - bounds.center().x, 0.0, 0.0))?
                }
                Field::Y => {
                    project.translate(key, DVec3::new(0.0, value - bounds.center().y, 0.0))?
                }
                Field::Rotate => {
                    project.rotate(key, DQuat::from_rotation_z(value.to_radians()))?;
                    project.drop_to_bed(key)?;
                }
                Field::Scale => {
                    anyhow::ensure!(
                        (0.1..=10_000.0).contains(&value),
                        "Масштаб має бути від 0,1 до 10000 %"
                    );
                    let current = project.instance(key)?.transform.matrix3.x_axis.length();
                    let factor = value / 100.0 / current;
                    project.scale(key, DVec3::splat(factor))?;
                    project.drop_to_bed(key)?;
                }
            }
            Ok(Some(key))
        });
    }

    fn rotate_selected(&mut self, axis: DVec3, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_selected("Поворот", window, cx, |project, key| {
            project.rotate(
                key,
                DQuat::from_axis_angle(axis, std::f64::consts::FRAC_PI_2),
            )?;
            project.drop_to_bed(key)?;
            Ok(Some(key))
        });
    }

    pub(crate) fn arrange_plate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.arrange_objects(None, window, cx);
    }

    pub(crate) fn arrange_objects(
        &mut self,
        keys: Option<Vec<InstanceRef>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(number) = self.active_plate_number() else {
            return;
        };
        let (lo, hi) = self.bed_bounds();
        let volume = self.build_volume();
        let options = project::ArrangeOptions::new(self.preferences.arrange_preset);
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let mut arranged = project.clone();
        let report = arranged.arrange_in(number, keys.as_deref(), &volume, options, true);
        let report = match report {
            Ok(report) => report,
            Err(err) => {
                let message = if let Some(capacity) = err.downcast_ref::<project::ArrangeCapacity>() {
                    let (fitted, total) = (capacity.fitted, capacity.total);
                    crate::tr_format!("Не вдалося розкласти всі об’єкти. На поточній пластині вміщується {fitted} з {total}.")
                } else {
                    crate::tr_format!("Розкласти не вдалося: {err:#}")
                };
                self.toast(ToastKind::Error, message, cx);
                return;
            }
        };
        if report.new_plates == 0 {
            self.apply_arrangement(arranged, window, cx);
            return;
        }

        let before = std::rc::Rc::new(project.clone());
        let arranged = std::rc::Rc::new(arranged);
        let (fitted, total, plates) = (report.on_first, report.total, report.new_plates);
        self.open_modal(
            std::rc::Rc::new(move |_, _, cx| {
                let before = before.clone();
                let arranged = arranged.clone();
                let z = zed();
                let body = div().p(px(12.)).max_w(px(420.)).whitespace_normal().text_sm()
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(crate::tr_format!("На поточній пластині вміщується {fitted} з {total}.")))
                    .child(div().mt(px(4.)).text_color(z.text_muted)
                        .child(crate::tr_format!("Додаткових пластин для решти: {plates}.")));
                let cancel = ui::ghost_button("arrange-cancel", None, "Скасувати").h(px(28.))
                    .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx)));
                let confirm = ui::accent_button("arrange-overflow", IconName::LayoutGrid, "Додати пластини", true)
                    .on_primary(cx.listener(move |this, _, window, cx| {
                        this.close_modal(cx);
                        if this.project.as_ref() == Some(before.as_ref())
                            && this.active_plate_number() == Some(number)
                            && this.bed_bounds() == (lo, hi)
                        {
                            this.apply_arrangement(arranged.as_ref().clone(), window, cx);
                        } else {
                            this.toast(
                                ToastKind::Error,
                                crate::i18n::tr("Проєкт змінився. Розкладіть ще раз."),
                                cx,
                            );
                        }
                    }));
                crate::widgets::modal(
                    "Розкласти на кількох пластинах",
                    440.,
                    body,
                    Some(div().flex().gap(px(6.)).child(cancel).child(confirm).into_any_element()),
                )
            }),
            window,
            cx,
        );
    }

    fn apply_arrangement(&mut self, arranged: Project, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.as_ref() != Some(&arranged) {
            self.checkpoint("Розкладання");
            self.project = Some(arranged);
            self.project_changed(window, cx);
        }
    }

    pub fn add_plate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.checkpoint("Додавання пластини");
        let Some(project) = self.project.as_mut() else {
            return;
        };
        match project.add_plate("") {
            Ok(index) => {
                self.project_changed(window, cx);
                if let Some(i) = self.plates.iter().position(|p| p.number == index) {
                    self.show_plate(i);
                    self.reveal_active_plate();
                }
            }
            Err(err) => self.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx),
        }
    }

    pub(crate) fn delete_plate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(number) = self
            .plates
            .get(self.active_plate)
            .and_then(|p| plate_key(p.number))
        else {
            return;
        };
        // Як у Bambu Studio й Orca: пластина зникає разом зі своїми об’єктами. Якщо лишити
        // їх «поза пластиною», вони стоять на місці видаленої, а наступні пластини зсуваються
        // на її слот поверх них — і здається, що видалено останню пластину.
        let deleted = self.mutate("Видалення пластини", window, cx, move |p| {
            let members: Vec<_> = p
                .objects
                .iter()
                .flat_map(|o| {
                    o.instances.iter().enumerate().filter_map(move |(instance, i)| {
                        (i.plate == Some(number)).then_some(InstanceRef { object: o.id, instance })
                    })
                })
                .collect();
            p.delete_instances(&members)?;
            p.delete_plate(number)?;
            Ok(Some(Vec::new()))
        });
        if deleted {
            self.reveal_active_plate();
        }
    }

    /// 3MF збережено в Bambu Studio: Orca порівнює його версію зі своєю, хоча це різні програми.
    pub fn project_from_bambu_studio(&self) -> bool {
        self.project.as_ref().is_some_and(project::Project::from_bambu_studio)
    }

    /// «Зберегти проєкт» (Ctrl+S): перший раз — діалог, після підтвердження — мовчки туди ж.
    pub fn prompt_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_with(false, false, window, cx);
    }

    /// «Зберегти як…» (Ctrl+Shift+S): завжди діалог; новий шлях стає підтвердженим.
    pub fn prompt_save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_with(true, false, window, cx);
    }

    /// Зберегти (діалог чи мовчки — `save_flow::save_action`) і, якщо збережено, закрити.
    pub fn prompt_save_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_with(false, true, window, cx);
    }

    fn save_with(
        &mut self,
        force_dialog: bool,
        close: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project.is_none() {
            return;
        }
        let document = self.project_epoch;
        let action = crate::save_flow::save_action(
            self.path.as_deref(),
            self.save_target.as_deref(),
            &self.library_dir,
            force_dialog,
        );
        let (dir, name) = match action {
            None => return,
            Some(crate::save_flow::SaveAction::Silent(target)) => {
                self.save_document(document, target, close, cx);
                return;
            }
            Some(crate::save_flow::SaveAction::Dialog { dir, name }) => (dir, name),
        };
        // Перед закриттям — лише проєкт: STL не зберіг би того, що інакше зникне.
        let types: &[SaveType] = if close { &[SaveType::Project] } else { &[SaveType::Project, SaveType::Stl] };
        let title = if force_dialog { "Зберегти як" } else { "Зберегти проєкт" };
        // Знімок для STL до діалогу: експортується пластина, яку людина бачила.
        let model = self.project.clone().zip(self.plates.get(self.active_plate).map(|p| p.number));
        let unsaved = self.edited || self.untitled;
        let target = crate::file_menu::prompt_save(window, title, &dir, &name, types);
        cx.spawn_in(window, async move |this, cx| {
            let Some((target, kind)) = target.await else {
                return;
            };
            this.update(cx, |this, cx| match (kind, model) {
                (SaveType::Stl, Some((project, plate))) => {
                    this.save_plate_as_stl(project, plate, target, unsaved, cx)
                }
                // Поки діалог був відкритий, могли показати інший проєкт.
                _ => {
                    this.save_document(document, target, close, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// «Зберегти як» із типом STL: друковані об’єкти пластини. Проєкт лишається як був: зі своїм
    /// шляхом і позначкою незбережених змін.
    fn save_plate_as_stl(&mut self, project: Project, plate: u32, target: PathBuf, unsaved: bool, cx: &mut Context<Self>) {
        let keys = crate::save_flow::printable_on_plate(&project, plate);
        if keys.is_empty() {
            self.toast(
                ToastKind::Warning,
                crate::i18n::tr("На активній пластині немає об’єктів, доступних для друку. Файл STL не записано."),
                cx,
            );
            return;
        }
        self.write_stl(project, keys, target, cx, move |_, target| {
            let path = crate::shorten_home(target);
            if unsaved {
                crate::tr_format!("Об’єкти активної пластини експортовано у файл STL: {path}. Проєкт не збережено.")
            } else {
                crate::tr_format!("Об’єкти активної пластини експортовано у файл STL: {path}")
            }
        });
    }

    /// Записати проєкт у `target`. Успіх — шлях підтверджено, крапка змін знімається;
    /// помилка — повідомлення, і наступний Ctrl+S знову спитає шлях. `true` — записано.
    pub(crate) fn write_project(&mut self, target: PathBuf, cx: &mut Context<Self>) -> bool {
        let Some(mut project) = self.project.clone() else {
            return false;
        };
        project.config = self.effective_project_config();
        project.note = self.chat_note();
        let result = project.save_3mf(&target);
        let saved = result.is_ok();
        match &result {
            Ok(()) => {
                self.model_name = target
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
                    .into();
                self.project = Some(project);
                self.path = Some(target.clone());
                self.save_target = Some(target.clone());
                self.edited = false;
                self.untitled = false;
                self.drop_draft();
                self.file_replaced(self.project_epoch, &target);
            }
            Err(_) => self.save_target = None,
        }
        self.report_saved(&target, result, cx);
        saved
    }

    pub(crate) fn report_saved(&mut self, target: &Path, result: anyhow::Result<()>, cx: &mut Context<Self>) {
        match result {
            Ok(()) => {
                self.remember_file(target, cx);
                self.toast(
                    ToastKind::Success,
                    crate::tr_format!("Збережено {}", crate::shorten_home(target)),
                    cx,
                );
            }
            Err(err) => self.toast(
                ToastKind::Error,
                crate::tr_format!(
                    "Не вдалося зберегти {path}: {err:#}",
                    path = crate::shorten_home(target)
                ),
                cx,
            ),
        }
        cx.notify();
    }

    /// «Зберегти пластину як проєкт…»: окремий 3MF лише з цією пластиною. Відкритий проєкт,
    /// його шлях і позначка змін лишаються як були.
    pub fn prompt_save_plate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(plate), Some(path)) =
            (self.plates.get(index).filter(|p| p.number > 0), self.path.clone())
        else {
            return;
        };
        let number = plate.number;
        let name = crate::save_flow::plate_file_name(&path, &crate::i18n::plate_title(plate));
        let dir = path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .map_or_else(|| self.library_dir.clone(), PathBuf::from);
        // Знімок до діалогу: зберігається те, що людина бачила, коли вибрала пункт.
        let Some(mut project) = self.project.clone() else {
            return;
        };
        project.config = self.effective_project_config();
        let (changes, state, store) = (self.chat_changes.clone(), self.chat_state(), self.presets.clone());
        let target =
            crate::file_menu::prompt_save(window, "Зберегти пластину як проєкт", &dir, &name, &[SaveType::Project]);
        cx.spawn_in(window, async move |this, cx| {
            let Some((target, _)) = target.await else {
                return;
            };
            let file = target.clone();
            let result = if crate::save_flow::same_file(&path, &target) {
                Err(anyhow::anyhow!(
                    "це файл відкритого проєкту: інші пластини було б втрачено"
                ))
            } else {
                cx.background_executor()
                    .spawn(async move {
                        let mut plate = project.extract_plate(number)?;
                        plate.note =
                            crate::chat_changes::note(&changes, &plate, state.selection, state.overrides, store.as_deref());
                        plate.save_3mf(&file)
                    })
                    .await
            };
            this.update(cx, |this, cx| match result {
                Ok(()) => this.toast(
                    ToastKind::Success,
                    crate::tr_format!("Збережено {}", crate::shorten_home(&target)),
                    cx,
                ),
                Err(err) => {
                    let err = crate::i18n::tr_error(&err);
                    this.toast(
                        ToastKind::Error,
                        crate::tr_format!(
                            "Не вдалося зберегти {path}: {err:#}",
                            path = crate::shorten_home(&target)
                        ),
                        cx,
                    )
                }
            })
            .ok();
        })
        .detach();
    }

    /// Об’єкти, під якими в списку є що згортати: кілька частин або діапазони шарів.
    fn expandable_objects(&self) -> Vec<InstanceRef> {
        let Some(project) = &self.project else {
            return Vec::new();
        };
        project
            .objects
            .iter()
            .filter(|o| {
                o.volumes.len() > 1
                    || project.object_layer_ranges(o.id).is_some_and(|r| !r.is_empty())
            })
            .flat_map(|o| {
                (0..o.instances.len()).map(|instance| InstanceRef { object: o.id, instance })
            })
            .collect()
    }

    /// Згорнути все в списку об’єктів; коли все вже згорнуто — розгорнути.
    pub fn toggle_collapse_all(&mut self, cx: &mut Context<Self>) {
        let keys = self.expandable_objects();
        if keys.is_empty() {
            return;
        }
        if keys.iter().all(|k| self.collapsed_objects.contains(k)) {
            self.collapsed_objects.clear();
        } else {
            self.collapsed_objects.extend(keys);
        }
        cx.notify();
    }

    pub fn ray_at(&self, position: gpui::Point<gpui::Pixels>) -> Option<(glam::Vec3, glam::Vec3)> {
        let bounds = self.viewport_bounds?;
        let local = position - bounds.origin;
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let ndc = glam::Vec2::new(
            f32::from(local.x) / w * 2.0 - 1.0,
            1.0 - f32::from(local.y) / h * 2.0,
        );
        Some(self.camera.ray(ndc, w / h))
    }

    /// Точка на площині столу (Z=0) під курсором.
    pub fn bed_point(&self, position: gpui::Point<gpui::Pixels>) -> Option<glam::Vec3> {
        let (origin, dir) = self.ray_at(position)?;
        if dir.z.abs() < 1e-4 {
            return None;
        }
        let t = -origin.z / dir.z;
        (t > 0.0).then(|| origin + dir * t)
    }

    /// Натискання лівої кнопки в сцені «Підготовки»: на об’єкті — вибір і початок перетягування.
    pub fn begin_pointer(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        modifiers: gpui::Modifiers,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.click_collapse = None;
        self.moving_group.clear();
        let Some(key) = self.hit_test(position) else {
            if let Some(index) = self.plate_at(position) {
                self.show_plate(index);
                self.drag_from = Some(position);
                cx.notify();
            }
            return false;
        };
        // Клік на об’єкт у сцені знімає виділення з рядка його діапазону.
        self.selected_layer_range = None;
        // Shift+клік додає чи прибирає об’єкт із вибору, не починаючи перетягування.
        if modifiers.shift {
            self.toggle_instance(key, window, cx);
            self.drag_from = Some(position);
            self.moving = None;
            return false;
        }
        // Ctrl+клік або подвійний клік «заходить усередину», як вибір вкладеного шару у Figma:
        // частина під курсором, і далі перетягування рухає саме її.
        let inner = (modifiers.control || click_count >= 2)
            .then(|| self.volume_at(key, position))
            .flatten();
        // Натискання на об’єкт множинного вибору не скидає вибір: потягнули — рухається
        // вся група, простий клік згортає вибір до цього об’єкта на відпусканні (`end_drag`).
        let group = inner.is_none() && crate::group_drag::keeps_group(&self.selected_instances, key);
        if let Some(index) = inner {
            if self.selected_volume != Some(index) || self.selected != Some(key) {
                self.choose_volume(key, index, window, cx);
            }
        } else if group {
            self.click_collapse = Some(key);
        } else if self.selected != Some(key) {
            self.select_instance(Some(key), window, cx);
        }
        self.drag_from = Some(position);
        if group {
            // Об’єкти заблокованих пластин лишаються на місці, решта групи рухається.
            self.moving_group = self
                .project
                .as_ref()
                .map(|p| crate::group_drag::movable(p, &self.selected_instances))
                .unwrap_or_default();
            self.moving = if self.preferences.left_drag_moves && !self.moving_group.is_empty() {
                self.bed_point(position).map(|p| (key, p))
            } else {
                None
            };
            if self.moving.is_some() {
                self.checkpoint("Переміщення");
            } else {
                self.moving_group.clear();
            }
            return self.moving.is_some();
        }
        // Площина різання рухається незалежно від об’єкта.
        // Об’єкти заблокованої пластини лише вибираються, як у Bambu Studio.
        let locked = self.project.as_ref().is_some_and(|p| {
            p.instance(key)
                .ok()
                .and_then(|i| i.plate)
                .is_some_and(|n| p.plate_locked(n))
        });
        self.moving = if self.preferences.left_drag_moves
            && !locked
            && self.tool != Some(crate::tools::Tool::Cut)
        {
            self.bed_point(position).map(|p| (key, p))
        } else {
            None
        };
        if self.moving.is_some() {
            self.checkpoint("Переміщення");
        }
        self.moving.is_some()
    }

    /// Рух перетягуваного об’єкта: зсуваємо по площині столу й оновлюємо лише сітку пластини.
    pub fn drag_selected(&mut self, position: gpui::Point<gpui::Pixels>) {
        let (Some((key, from)), Some(to)) = (self.moving, self.bed_point(position)) else {
            return;
        };
        if !self.moving_group.is_empty() {
            return self.drag_group(key, to - from, to);
        }
        self.ensure_live_drag(key);
        let Some(project) = self.project.as_mut() else {
            return;
        };
        let delta = to - from;
        let shift =
            project::DAffine3::from_translation(DVec3::new(delta.x as f64, delta.y as f64, 0.0));
        if let Some(index) = self.selected_volume {
            let Ok(instance) = project.instance(key) else {
                return;
            };
            let transform = instance.transform;
            let Some(volume) = project
                .objects
                .iter_mut()
                .find(|o| o.id == key.object)
                .and_then(|o| o.volumes.get_mut(index))
            else {
                return;
            };
            volume.transform = transform.inverse() * shift * transform * volume.transform;
        } else if project.translate(key, shift.translation).is_err() {
            return;
        }
        self.moving = Some((key, to));
        self.edited = true;
        self.live_drag_moved(key);
    }

    /// Груповий рух: той самий зсув усім рухомим об’єктам вибору. Кожен інстанс — окремий
    /// елемент сцени з матрицею, тож оновлюються лише матриці й рамки, без перебудови пластини.
    fn drag_group(&mut self, key: project::InstanceRef, delta: glam::Vec3, to: glam::Vec3) {
        let Some(project) = self.project.as_mut() else {
            return;
        };
        let shift = DVec3::new(f64::from(delta.x), f64::from(delta.y), 0.0);
        crate::group_drag::translate_all(project, &self.moving_group, shift);
        // Привиди негативних частин і модифікаторів їдуть разом, якщо їх показано.
        let ghosts = self.show_modifiers
            && self.moving_group.iter().any(|k| {
                project
                    .object(k.object)
                    .is_ok_and(|o| o.volumes.iter().any(|v| v.kind != project::VolumeKind::Part))
            });
        self.moving = Some((key, to));
        self.edited = true;
        self.sync_scene_items();
        if ghosts {
            self.refresh_modifiers();
        }
        // Рамки з кешу без зсуву інстанса: перенесення їх не перераховує.
        self.update_highlight();
        self.cancel_slice();
        self.preview = None;
        self.invalidate_geometry_live();
        self.dirty = true;
    }

    /// Розкладка пластин сцени для перенесення об’єктів між ними (`group_drag::settle`).
    fn plate_layout(&self) -> crate::group_drag::Layout {
        let (lo, hi) = self.bed_bounds();
        crate::group_drag::Layout {
            plates: self
                .plates
                .iter()
                .filter(|p| p.number > 0)
                .map(|p| (p.number, self.plate_offset(p.number)))
                .collect(),
            lo,
            hi,
        }
    }

    /// Перед першою зміною перетягування: рухомий інстанс — окрема GPU-сітка,
    /// решта пластини — без нього. Далі кожен рух міняє лише матрицю.
    pub(crate) fn ensure_live_drag(&mut self, key: project::InstanceRef) {
        if self.live_drag.as_ref().is_some_and(|d| d.key == key) {
            return;
        }
        let _profile = settings::profile::Span::new("live_drag_begin");
        // Булеве прев’ю — елемент сцени з матрицею інстансу (`boolean_cache.rs`): під час
        // жесту воно рухається разом з об’єктом, перемикатися на невирізані частини не треба.
        // Негативні частини й модифікатори теж тягнуться наживо: їхній об’єм-привид
        // оновлює `live_drag_moved`, а не повна перебудова сцени на кожен рух миші.
        let Some(project) = &self.project else { return };
        let Ok(instance) = project.instance(key) else {
            return;
        };
        let number = instance.plate.unwrap_or(0);
        let Some(bounds) = self.selected_bounds() else {
            return;
        };
        let start = instance.transform
            * self
                .selected_volume
                .and_then(|i| {
                    project
                        .object(key.object)
                        .ok()?
                        .volumes
                        .get(i)
                        .map(|v| v.transform)
                })
                .unwrap_or(project::DAffine3::IDENTITY);
        let offset = self.plate_offset(number);
        let object_bounds = self.cached_instance_bounds(key);
        self.live_drag = Some(LiveDrag {
            key,
            volume: self.selected_volume,
            start,
            offset,
            bounds,
            object_bounds,
        });
        self.sync_warning_boxes();
    }

    /// Після зміни трансформації під час перетягування: лише матриця й рамка.
    pub(crate) fn live_drag_moved(&mut self, key: project::InstanceRef) {
        let Some(drag) = self.live_drag.as_ref().filter(|d| d.key == key) else {
            self.refresh_plate_mesh();
            return;
        };
        let Some(current) = self
            .project
            .as_ref()
            .and_then(|p| p.instance(key).ok())
            .and_then(|i| {
                Some(
                    i.transform
                        * match drag.volume {
                            Some(index) => {
                                self.project
                                    .as_ref()?
                                    .object(key.object)
                                    .ok()?
                                    .volumes
                                    .get(index)?
                                    .transform
                            }
                            None => project::DAffine3::IDENTITY,
                        },
                )
            })
        else {
            return;
        };
        let delta = current * drag.start.inverse();
        // Рамка — з кутів стартової, без обходу вершин.
        let (lo, hi) = (drag.bounds.min, drag.bounds.max);
        let (mut min, mut max) = (DVec3::MAX, DVec3::MIN);
        for i in 0..8 {
            let corner = DVec3::new(
                if i & 1 == 0 { lo.x } else { hi.x },
                if i & 2 == 0 { lo.y } else { hi.y },
                if i & 4 == 0 { lo.z } else { hi.z },
            );
            let p = delta.transform_point3(corner);
            min = min.min(p);
            max = max.max(p);
        }
        let offset = drag.offset;
        // Привид їде за курсором: коли тягнуть саму негативну частину чи модифікатор, і коли
        // тягнуть увесь об’єкт, а показ таких частин увімкнено.
        let object = self.project.as_ref().and_then(|p| p.object(key.object).ok());
        let ghost = match drag.volume {
            Some(index) => object
                .and_then(|o| o.volumes.get(index))
                .is_some_and(|v| v.kind != project::VolumeKind::Part),
            None => {
                self.show_modifiers
                    && object.is_some_and(|o| {
                        o.volumes.iter().any(|v| v.kind != project::VolumeKind::Part)
                    })
            }
        };
        // Частини малюються окремими сітками: рух — лише нові матриці елементів сцени.
        self.sync_scene_items();
        if ghost {
            // Об’єм-привид негативної частини чи модифікатора йде за курсором.
            self.refresh_modifiers();
        }
        self.renderer
            .set_highlight(Some((min.as_vec3() + offset, max.as_vec3() + offset)));
        self.cancel_slice();
        self.preview = None;
        self.invalidate_geometry_live();
        self.dirty = true;
    }

    /// Кінець або переривання перетягування: одна повна перебудова сітки.
    pub(crate) fn finish_live_drag(&mut self) {
        if self.live_drag.is_some() {
            self.refresh_plate_mesh();
        }
    }

    /// Після живої зміни трансформації: нова сітка показаної пластини й рамка вибору.
    pub fn refresh_plate_mesh(&mut self) {
        let _profile = settings::profile::Span::new("refresh_plate_mesh");
        if self.live_drag.take().is_some() {
            self.renderer.remove_scene_mesh(viewer::DRAG_MESH);
        }

        // Invalidate immediately: releasing outside the window or changing pages
        // must never leave printable G-code from before a live geometry edit.
        self.cancel_slice();
        self.preview = None;
        self.invalidate_geometry();
        self.sync_plate_scene();
        self.refresh_modifiers();
        self.update_highlight();
    }

    pub fn end_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_live_drag();
        let collapse = self.click_collapse.take();
        let group = std::mem::take(&mut self.moving_group);
        let moving = self.moving.take();
        if !self.drag_moved {
            if moving.is_some() {
                self.finish_checkpoint();
            }
            // Простий клік по члену множинного вибору згортає вибір до нього.
            if let Some(key) = collapse {
                let next = crate::group_drag::after_release(&self.selected_instances, Some(key), false);
                self.select_instance(next.first().copied(), window, cx);
            }
            return;
        }
        let Some((key, _)) = moving else {
            return;
        };
        let layout = self.plate_layout();
        if !group.is_empty() {
            // Кожен об’єкт групи — на пластину під своїм центром, за тим самим правилом.
            if let Some(project) = &mut self.project {
                for key in &group {
                    crate::group_drag::settle(project, *key, &layout);
                }
            }
            // Вибір лишається (`project_changed` звіряє його); показуємо пластину схопленого.
            self.project_changed(window, cx);
            let number = self
                .project
                .as_ref()
                .and_then(|p| p.instance(key).ok())
                .map(|i| i.plate.unwrap_or(0));
            if let Some(index) = self.plates.iter().position(|p| Some(p.number) == number) {
                self.show_plate(index);
            }
            self.sync_selection(window, cx);
            cx.notify();
            return;
        }
        // Preserve the world position when changing the local plate coordinate system.
        if self.selected_volume.is_none()
            && let Some(project) = &mut self.project
        {
            crate::group_drag::settle(project, key, &layout);
        }
        self.project_changed(window, cx);
        // Тягнули частину — вона й лишається вибраною (`project_changed` уже звірив вибір).
        // Цілий об’єкт міг перейти на іншу пластину: `select_instance` показує її.
        if self.selected_volume.is_none() {
            self.select_instance(Some(key), window, cx);
        }
    }
}

/// Стан живого перетягування: стартова трансформація, зсув пластини й рамка (у координатах пластини).
pub struct LiveDrag {
    pub(crate) volume: Option<usize>,
    pub key: project::InstanceRef,
    pub(crate) start: project::DAffine3,
    offset: glam::Vec3,
    pub(crate) bounds: project::Bounds,
    /// Рамка цілого об’єкта на початку жесту — для розміру в дереві, поки тягнуть частину
    /// (кеш рамок на час жесту скинуто).
    pub(crate) object_bounds: Option<project::Bounds>,
}

/// Відстань уздовж променя до перетину з рамкою (slab test).
pub fn ray_box(origin: glam::Vec3, dir: glam::Vec3, lo: glam::Vec3, hi: glam::Vec3) -> Option<f32> {
    let inv = dir.recip();
    let t1 = (lo - origin) * inv;
    let t2 = (hi - origin) * inv;
    let near = t1.min(t2).max_element();
    let far = t1.max(t2).min_element();
    (far >= near.max(0.0)).then_some(near.max(0.0))
}

/// Перемикачі видимості в заголовку «Об’єктів»: з’являються, лише коли в проєкті є
/// частини, яких вони стосуються (без них кнопки нічого б не змінили).
fn visibility_toggles(ws: &Workspace, cx: &mut Context<Workspace>) -> Vec<gpui::AnyElement> {
    let volumes = || {
        ws.project
            .iter()
            .flat_map(|p| &p.objects)
            .flat_map(|o| &o.volumes)
    };
    let mut out = Vec::new();
    if volumes().any(|v| v.kind != project::VolumeKind::Part) {
        out.push(
            ui::icon_button(
                "objects-show-modifiers",
                IconName::Layers,
                "Показати негативні частини й модифікатори",
            )
            .toggled(ws.show_modifiers)
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_modifiers = !this.show_modifiers;
                this.refresh_modifiers();
                this.dirty = true;
                cx.notify();
            }))
            .into_any_element(),
        );
    }
    if volumes().any(|v| v.kind == project::VolumeKind::NegativeVolume) {
        out.push(
            ui::icon_button(
                "objects-boolean",
                IconName::ScissorsLineDashed,
                "Віднімання негативних частин перед нарізкою",
            )
            .toggled(ws.boolean_preview)
            .on_click(cx.listener(|this, _, _, cx| {
                this.boolean_preview = !this.boolean_preview;
                this.geometry_error = None;
                this.refresh_prepare_mesh();
                cx.notify();
            }))
            .into_any_element(),
        );
    }
    out
}

/// Назва об’єкта для людини. У чужих 3MF об’єкти бувають без назви — тоді «Об’єкт 1» за порядком.
pub(crate) fn object_name(project: &Project, object: &project::Object) -> String {
    if !object.name.trim().is_empty() {
        return object.name.clone();
    }
    let n = project.objects.iter().position(|o| o.id == object.id).map_or(1, |i| i + 1);
    crate::tr_format!("Об’єкт {n}", n = n)
}

/// Секція «Об’єкти» лівої панелі.
/// Лівий док «Об’єкти»: дерево пластин і об’єктів (як панель проєкту Zed) і трансформація вибраного.
pub fn panel(
    ws: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> gpui::AnyElement {
    let _profile = settings::profile::Span::new("objects::panel");
    let z = zed();
    let number = ws.plates.get(ws.active_plate).map_or(0, |p| p.number);
    let on_plate = number > 0 && ws.project.is_some();
    let mut trailing = visibility_toggles(ws, cx);
    let expandable = ws.expandable_objects();
    if !expandable.is_empty() {
        let all = expandable.iter().all(|k| ws.collapsed_objects.contains(k));
        trailing.push(
            ui::icon_button(
                "objects-collapse",
                if all { IconName::ListChevronsUpDown } else { IconName::ListChevronsDownUp },
                if all { "Розгорнути все (Alt+L)" } else { "Згорнути все (Alt+L)" },
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_collapse_all(cx)))
            .into_any_element(),
        );
    }
    let target = ws.active_plate_number().filter(|_| ws.project.is_some());
    trailing.push(
        ui::icon_button("object-add", IconName::Plus, "Додати модель")
            .inert(target.is_none())
            .when_some(target, |d, plate| {
                d.on_click(cx.listener(move |this, _, window, cx| this.prompt_add_models(plate, None, window, cx)))
            })
            .into_any_element(),
    );
    trailing.push(
            ui::icon_button("plate-add", IconName::LayersPlus, "Додати пластину")
            .inert(ws.project.is_none())
            .when(ws.project.is_some(), |d| {
                d.on_click(cx.listener(|this, _, window, cx| this.add_plate(window, cx)))
            })
            .into_any_element(),
    );
    let header = ui::panel_header("Об’єкти", trailing);
    let Some(project) = &ws.project else {
        let hint = if ws.path.is_some() {
            "Цей файл відкрито лише для перегляду — редагування розміщення недоступне."
        } else {
            "Відкрийте STL або 3MF — тут з’являться пластини й об’єкти."
        };
        return ui::dock()
            .child(header)
            .child(
                div()
                    .p(px(10.))
                    .text_sm()
                    .text_color(z.text_muted)
                    .child(hint),
            )
            .into_any_element();
    };

    let mut rows: Vec<gpui::AnyElement> = Vec::new();
    for (plate_index, plate) in ws.plates.iter().enumerate() {
        let active = plate_index == ws.active_plate;
        let members: Vec<(InstanceRef, String, bool)> = project
            .objects
            .iter()
            .flat_map(|object| {
                object
                    .instances
                    .iter()
                    .enumerate()
                    .filter(move |(_, instance)| instance.plate.unwrap_or(0) == plate.number)
                    .map(move |(index, instance)| {
                        let name = if object.instances.len() > 1 {
                            format!("{} #{}", object_name(project, object), index + 1)
                        } else {
                            object_name(project, object)
                        };
                        (
                            InstanceRef {
                                object: object.id,
                                instance: index,
                            },
                            name,
                            instance.printable,
                        )
                    })
            })
            .collect();
        rows.push(
            ui::tree_row(("plate-row", plate_index), 0, false, active)
                .text_color(if active { z.text } else { z.text_muted })
                .child(
                    ui::icon(if plate.number > 0 {
                        IconName::Layers2
                    } else {
                        IconName::Boxes
                    })
                    .text_color(if active { z.accent } else { z.text_muted }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(SharedString::from(crate::i18n::plate_title(plate))),
                )
                // Дії з пластиною — лише під курсором, щоб не захаращувати дерево.
                .when(plate.number > 0, |d| {
                    let group = SharedString::from(format!("plate-row-{plate_index}"));
                    d.group(group.clone()).child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .opacity(0.)
                            .group_hover(group, |s| s.opacity(1.))
                            .child(
                                ui::icon_button(("plate-arrange", plate_index), IconName::LayoutGrid, "Розкласти пластину")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.show_plate(plate_index);
                                        this.arrange_plate(window, cx);
                                    })),
                            )
                            .child(
                                ui::icon_button(("plate-rename", plate_index), IconName::Pencil, "Перейменувати пластину")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.show_plate(plate_index);
                                        this.prompt_rename_plate(window, cx);
                                    })),
                            )
                            .child(
                                ui::icon_button(("plate-del", plate_index), IconName::Minus, "Видалити пластину")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.show_plate(plate_index);
                                        this.delete_plate(window, cx);
                                    })),
                            ),
                    )
                })
                .child(
                    div()
                        .text_xs()
                        .text_color(z.text_placeholder)
                        .child(members.len().to_string()),
                )
                .when(plate.number > 0, |d| {
                    d.on_mouse_up(
                        gpui::MouseButton::Right,
                        cx.listener(move |this, e: &gpui::MouseUpEvent, window, cx| {
                            this.open_plate_menu(plate_index, e.position, window, cx);
                            cx.stop_propagation();
                        }),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.show_plate(plate_index);
                    cx.notify();
                }))
                .into_any_element(),
        );
        for (key, name, printable) in members {
            // Жива рамка — лише коли тягнуть цілий об’єкт; при перетягуванні частини
            // `selected_bounds` — рамка частини, а не об’єкта.
            let live = ws.live_drag.as_ref().filter(|d| d.key == key);
            let size = match live {
                Some(drag) if drag.volume.is_none() => ws.selected_bounds(),
                Some(drag) => drag.object_bounds,
                None => ws.cached_instance_bounds(key),
            }
            .map(|b| b.size())
            .unwrap_or_default();
            // Виділено рядок частини чи діапазону: рядок об’єкта другої рамки не має.
            let range_selected = ws.selected_range().filter(|_| ws.selected == Some(key));
            let selected = ws.selected_instances.contains(&key)
                && ws.selected_volume.is_none()
                && range_selected.is_none();
            let object = project.object(key.object).ok();
            let ranges = project.object_layer_ranges(key.object).unwrap_or_default();
            let has_children = object.is_some_and(|o| o.volumes.len() > 1) || !ranges.is_empty();
            let collapsed = ws.collapsed_objects.contains(&key);
            let hovered = ws.hovered == Some(key);
            let on_active = plate_index == ws.active_plate;
            rows.push(
                ui::tree_row(
                    SharedString::from(format!("obj-{}-{}", key.object, key.instance)),
                    0,
                    selected,
                    on_active,
                )
                .when(hovered, |d| d.bg(z.element_hover))
                .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                    let changed = if *inside && on_active {
                        this.set_hovered(Some(key))
                    } else if !*inside && this.hovered == Some(key) {
                        this.set_hovered(None)
                    } else {
                        false
                    };
                    if changed {
                        cx.notify();
                    }
                }))
                .child({
                    // Стрілка лише в об’єкта з частинами; поле лишається й без неї.
                    let slot = ui::tree_slot()
                        .id(SharedString::from(format!("expand-{}-{}", key.object, key.instance)));
                    if has_children {
                        let tip: SharedString = crate::i18n::tr("Частини та діапазони").into();
                        slot.rounded(px(3.))
                            .text_color(z.text_muted)
                            .hover(|s| s.bg(z.element_hover).text_color(z.text))
                            .child(
                                ui::icon(if collapsed {
                                    IconName::ChevronRight
                                } else {
                                    IconName::ChevronDown
                                })
                                .size(px(12.)),
                            )
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.collapsed_objects.remove(&key) {
                                    this.collapsed_objects.insert(key);
                                }
                                cx.stop_propagation();
                                cx.notify();
                            }))
                    } else {
                        slot
                    }
                })
                .child(
                    ui::icon(if has_children {
                        IconName::Boxes
                    } else {
                        IconName::Box
                    })
                    .text_color(if selected {
                        z.accent
                    } else {
                        z.text_muted
                    }),
                )
                .child(div().flex_1().min_w_0().truncate().child(name))
                .when(!printable, |d| {
                    d.child(ui::icon(IconName::EyeOff).text_color(z.warning))
                        .tooltip(|window, cx| Tooltip::new("Не друкується").build(window, cx))
                })
                .when_some(ws.instance_problem(key, plate.number), |d, why| {
                    let why = SharedString::from(why);
                    d.child(
                        div()
                            .id(SharedString::from(format!("obj-problem-{}-{}", key.object, key.instance)))
                            .flex_none()
                            .child(ui::icon(IconName::TriangleAlert).text_color(z.warning))
                            .tooltip(move |window, cx| Tooltip::new(why.clone()).build(window, cx)),
                    )
                })
                .child(
                    div()
                        .font_family(crate::theme::MONO_FONT)
                        .text_xs()
                        .text_color(z.text_placeholder)
                        .child(format!("{:.0}×{:.0}×{:.0}", size.x, size.y, size.z)),
                )
                .on_mouse_up(
                    gpui::MouseButton::Right,
                    cx.listener(move |this, e: &gpui::MouseUpEvent, window, cx| {
                        if this.active_plate != plate_index {
                            this.show_plate(plate_index);
                        }
                        this.open_object_menu(key, e.position, window, cx);
                        cx.stop_propagation();
                    }),
                )
                .on_click(
                    cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        if this.active_plate != plate_index {
                            this.show_plate(plate_index);
                        }
                        if event.modifiers().control || event.modifiers().shift {
                            this.toggle_instance(key, window, cx);
                        } else {
                            this.select_instance(Some(key), window, cx);
                        }
                    }),
                )
                .into_any_element(),
            );
            if has_children && !collapsed {
                if let Some(object) = object {
                    for (index, volume) in object.volumes.iter().enumerate() {
                        let part_selected =
                            ws.selected == Some(key) && ws.selected_volume == Some(index);
                        let hint: SharedString = format!(
                            "{} · {}",
                            volume.name,
                            crate::i18n::tr(crate::assembly::role_name(volume.kind)),
                        )
                        .into();
                        // Підказка про жест — другорядним кольором: вона не про цей рядок.
                        let gesture: SharedString =
                            crate::i18n::tr("У сцені: Ctrl+клік вибирає частину").into();
                        rows.push(
                            ui::tree_row(
                                SharedString::from(format!(
                                    "part-{}-{}-{index}",
                                    key.object, key.instance
                                )),
                                1,
                                part_selected,
                                on_active,
                            )
                            .child(ui::tree_slot())
                            .child(
                                ui::icon(crate::assembly::role_icon(volume.kind))
                                .text_color(
                                    if volume.kind == project::VolumeKind::NegativeVolume {
                                        z.warning
                                    } else {
                                        z.accent
                                    },
                                ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(volume.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(z.text_muted)
                                    .child(crate::i18n::tr(crate::assembly::role_name(
                                        volume.kind,
                                    ))),
                            )
                            .tooltip(move |window, cx| {
                                let (hint, gesture) = (hint.clone(), gesture.clone());
                                Tooltip::element(move |_, _| {
                                    div()
                                        .flex()
                                        .flex_col()
                                        .child(hint.clone())
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(zed().text_placeholder)
                                                .child(gesture.clone()),
                                        )
                                })
                                .build(window, cx)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.active_plate != plate_index {
                                    this.show_plate(plate_index);
                                }
                                this.choose_volume(key, index, window, cx);
                            }))
                            .into_any_element(),
                        );
                    }
                }
                for (index, range) in ranges.iter().enumerate() {
                    let label = crate::tr_format!("{:.2}–{:.2} мм", range.min_z, range.max_z);
                    let height = range
                        .config
                        .get("layer_height")
                        .map(|s| format!("h {s}"))
                        .unwrap_or_default();
                    let row_selected = range_selected == Some(index);
                    let id = format!("range-{}-{}-{index}", key.object, key.instance);
                    let group = SharedString::from(id.clone());
                    rows.push(
                        ui::tree_row(group.clone(), 1, row_selected, on_active)
                        .group(group.clone())
                        .child(ui::tree_slot())
                        .child(ui::icon(IconName::Layers).text_color(z.accent))
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .child(
                            div()
                                .flex_none()
                                .when(!row_selected, |d| d.opacity(0.).group_hover(group, |s| s.opacity(1.)))
                                .child(
                                    ui::icon_button(
                                        SharedString::from(format!("{id}-settings")),
                                        IconName::SlidersHorizontal,
                                        "Налаштування діапазону",
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.select_range(key, index, window, cx);
                                        this.open_range_settings(window, cx);
                                    })),
                                ),
                        )
                        .child(div().flex_none().text_xs().text_color(z.text_muted).child(height))
                        .on_mouse_up(
                            gpui::MouseButton::Right,
                            cx.listener(move |this, e: &gpui::MouseUpEvent, window, cx| {
                                this.open_range_menu(key, index, e.position, window, cx);
                                cx.stop_propagation();
                            }),
                        )
                        .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                            this.select_range(key, index, window, cx);
                            if event.click_count() == 2 {
                                this.open_range_settings(window, cx);
                            }
                        }))
                        .into_any_element(),
                    );
                }
            }
        }
    }

    let mut dock = ui::dock().child(header).child(
        div()
            .id("objects-tree")
            .flex_1()
            .min_h_0()
            .py(px(4.))
            .overflow_y_scroll()
            .children(rows),
    );

    if ws.selected.is_some()
        && ws.selected_volume.is_none()
        && ws.selected_instances.len() <= 1
        && let Some(inputs) = &ws.transform_inputs
    {
        let field = |label: &'static str, input: &Entity<InputState>, suffix: &'static str| {
            crate::scrub::zone(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .w(px(14.))
                            .text_xs()
                            .text_color(z.text_muted)
                            .child(label),
                    )
                    .child(crate::scrub::field(
                        input,
                        Input::new(input).suffix(
                            div()
                                .text_xs()
                                .text_color(z.text_placeholder)
                                .child(crate::i18n::tr(suffix)),
                        ),
                        window,
                        cx,
                    )),
                input,
                window,
                cx,
            )
        };
        let rotate =
            |id: &'static str, axis: DVec3, label: &'static str, cx: &mut Context<Workspace>| {
                ui::ghost_button(id, Some(IconName::RotateCw), label)
                    .text_xs()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.rotate_selected(axis, window, cx)
                    }))
            };
        dock = dock.child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .pb(px(8.))
                .border_t_1()
                .border_color(z.border_variant)
                .child(
                    ui::group_title("Трансформація")
                        .child(div().flex_1())
                        .child(
                            ui::icon_button("drop", IconName::ArrowDownToLine, "Покласти на стіл")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.edit_selected(
                                        "Покласти на стіл",
                                        window,
                                        cx,
                                        |p, k| p.drop_to_bed(k).map(|_| Some(k)),
                                    )
                                })),
                        )
                        .child(
                            ui::icon_button("center", IconName::Crosshair, "По центру пластини")
                                .inert(!on_plate)
                                .when(on_plate, |d| {
                                    d.on_click(cx.listener(|this, _, window, cx| {
                                        let (lo, hi) = this.bed_bounds();
                                        this.edit_selected(
                                            "Центрування",
                                            window,
                                            cx,
                                            |p, k| p.center_on_bed(k, lo, hi).map(|_| Some(k)),
                                        )
                                    }))
                                }),
                        ),
                )
                .child(
                    div()
                        .grid()
                        .grid_cols(2)
                        .gap(px(8.))
                        .px(px(10.))
                        .child(field("X", &inputs.x, "мм"))
                        .child(field("Y", &inputs.y, "мм"))
                        .child(field("↻", &inputs.z_rot, "°"))
                        .child(field("⤢", &inputs.scale, "%")),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(2.))
                        .px(px(6.))
                        .pt(px(6.))
                        .child(rotate("rot-x", DVec3::X, "X 90°", cx))
                        .child(rotate("rot-y", DVec3::Y, "Y 90°", cx))
                        .child(rotate("rot-z", DVec3::Z, "Z 90°", cx)),
                )
        );
    }
    dock.into_any_element()
}

/// Підтвердження перед відкриттям іншого файлу, якщо є незбережені зміни.
pub fn confirm_discard(
    ws: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
    then: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> bool {
    if !ws.edited {
        return true;
    }
    ws.confirm(
        "Незбережені зміни",
        "Незбережені зміни проєкту буде втрачено.",
        "Відкинути",
        then,
        window,
        cx,
    );
    false
}

impl Workspace {
    /// Рамка інстанса з кешу. Кеш зберігає рамку без зсуву інстанса, тож перенесення
    /// (найчастіша правка й живе перетягування) нічого не перераховує.
    pub(crate) fn cached_instance_bounds(&self, key: InstanceRef) -> Option<project::Bounds> {
        let project = self.project.as_ref()?;
        project::bounds_cache::cached_instance(project, &self.instance_bounds_cache, key)
    }

    pub(crate) fn cached_volume_bounds(&self, key: InstanceRef, index: usize) -> Option<project::Bounds> {
        let project = self.project.as_ref()?;
        project::bounds_cache::cached_volume(project, &self.volume_bounds_cache, key, index)
    }

    /// Оновлює лише записи, чия форма змінилась (меш, трансформації частин, поворот чи
    /// масштаб інстанса); зниклі інстанси й частини прибирає.
    pub(crate) fn rebuild_instance_bounds(&mut self) {
        let Some(project) = &self.project else {
            self.instance_bounds_cache.clear();
            self.volume_bounds_cache.clear();
            return;
        };
        let (instances, volumes) = project::bounds_cache::refresh(
            project,
            std::mem::take(&mut self.instance_bounds_cache),
            std::mem::take(&mut self.volume_bounds_cache),
        );
        self.instance_bounds_cache = instances;
        self.volume_bounds_cache = volumes;
    }

    /// `printable_area` вибраного принтера (з правками в редакторі). Bambu розставляє
    /// пластини у файлі з кроком «стіл × 1.2» саме цього принтера, тож проєкт перед
    /// записом має знати його стіл, а не стіл, з яким файл колись відкрили.
    fn machine_printable_area(&self) -> Option<serde_json::Value> {
        let overrides = self.machine_editor.as_ref().map(|e| e.overrides()).unwrap_or_default();
        printable_area(self.presets.as_deref(), &self.selection.machine, &overrides)
    }

    /// Копія проєкту для запису у файл: стіл — поточного принтера.
    pub(crate) fn project_for_write(&self, mut project: project::Project) -> project::Project {
        if let Some(area) = self.machine_printable_area() {
            project.config.insert("printable_area".into(), area);
        }
        project
    }

    pub(crate) fn effective_project_config(&self) -> serde_json::Map<String, serde_json::Value> {
        file_config(
            self.presets.as_deref(),
            self.project
                .as_ref()
                .map(|p| p.config.clone())
                .unwrap_or_default(),
            &self.selection,
            [
                self.machine_editor.as_ref(),
                self.process_editor.as_ref(),
                self.filament_editor.as_ref(),
            ],
        )
    }
}

/// Конфіг 3MF документа: його власний, вибрані профілі й правки в редакторах
/// `[принтер, процес, філамент]`. Однаково для активного й припаркованого документа.
pub(crate) fn file_config(
    store: Option<&slicer::PresetStore>,
    config: serde_json::Map<String, serde_json::Value>,
    selection: &slicer::Selection,
    editors: [Option<&crate::preset_editor::PresetEditor>; 3],
) -> serde_json::Map<String, serde_json::Value> {
    let mut config = effective_project_config(
        config,
        selection,
        editors.into_iter().flatten().map(|editor| (&editor.preset, editor.overrides())),
    );
    let machine_edits = editors[0].map(|e| e.overrides()).unwrap_or_default();
    if let Some(area) = printable_area(store, &selection.machine, &machine_edits) {
        config.insert("printable_area".into(), area);
    }
    // Що змінено свідомо, як у Bambu Studio: `[процес, філамент, принтер]`. Без цього
    // наступне відкриття не відрізнило б правки від різниці профілів між рушіями.
    if let [Some(machine), Some(process), Some(filament)] = editors {
        config.insert(
            "different_settings_to_system".into(),
            serde_json::json!([process.marked_keys(), filament.marked_keys(), machine.marked_keys()]),
        );
    }
    config
}

fn effective_project_config<'a>(
    mut config: serde_json::Map<String, serde_json::Value>,
    selection: &slicer::Selection,
    editors: impl IntoIterator<
        Item = (
            &'a settings::EditablePreset<'static>,
            serde_json::Map<String, serde_json::Value>,
        ),
    >,
) -> serde_json::Map<String, serde_json::Value> {
    let colours = config.get(crate::filament_color::KEY).cloned();
    let mut slot1 = None;
    for (preset, overrides) in editors {
        config.extend(preset.base().clone());
        config.extend(overrides);
        if preset.kind() == settings::PresetType::Filament {
            slot1 = preset.effective_value(crate::filament_color::KEY).and_then(crate::filament_color::first_hex);
        }
    }
    crate::filament_color::write_slots(&mut config, colours, slot1);
    config.insert(
        "printer_settings_id".into(),
        serde_json::json!(selection.machine),
    );
    config.insert(
        "print_settings_id".into(),
        serde_json::json!(selection.process),
    );
    config.insert(
        "filament_settings_id".into(),
        serde_json::json!([selection.filament]),
    );
    config.insert(
        "curr_bed_type".into(),
        serde_json::json!(selection.bed_type),
    );
    config
}

#[cfg(test)]
mod slice_input_tests {
    use super::*;

    #[test]
    fn slice_snapshot_keeps_only_the_sliced_plate() {
        const LO: [f64; 2] = [0.0, 0.0];
        const HI: [f64; 2] = [256.0, 256.0];
        let mut project = Project::default();
        project.add_plate("1").unwrap();
        project.add_plate("2").unwrap();
        let cube = || project::IndexedMesh::cylinder(10.0, 10.0, 8);
        let a = project.add_mesh_object("a", cube(), 1, [50.0; 2], LO, HI).unwrap();
        project.add_mesh_object("b", cube(), 2, [50.0; 2], LO, HI).unwrap();
        // Об’єкт із копіями на обох пластинах: лишається копія пластини 2.
        let copy = project.duplicate_instance(a).unwrap();
        project.move_to_plate(copy, Some(2)).unwrap();
        let schema = crate::preset_editor::schema();
        let mut input = SliceInput {
            project: Some(project.clone()),
            path: Some("p.3mf".into()),
            settings_schema: schema,
        };
        input.keep_only_plate(2);
        let kept = input.project.as_ref().unwrap();
        assert_eq!(kept.plates.len(), 2, "пластини й нумерація ті самі");
        let names: Vec<_> = kept.objects.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
        assert!(kept.objects.iter().all(|o| o.instances.iter().all(|i| i.plate == Some(2))));
        assert_eq!(kept.objects[0].instances.len(), 1);
        // Збережений вхід рушія читається назад з тими самими пластинами.
        let dir = tempfile::tempdir().unwrap();
        let path = input.slice_input(dir.path()).unwrap();
        let loaded = Project::load_3mf(&path).unwrap();
        assert_eq!(loaded.plates.len(), 2);
        assert_eq!(loaded.objects.len(), 2);
        // Оригінал не зачеплено.
        assert_eq!(project.objects.iter().map(|o| o.instances.len()).sum::<usize>(), 3);
        // ID для skip-object у копії пластини ті самі, що дав би повний проєкт.
        let identify = |p: &Project| -> Vec<(String, Option<u32>, String)> {
            p.objects
                .iter()
                .flat_map(|o| {
                    o.instances.iter().filter(|i| i.plate == Some(2)).map(|i| {
                        let id = i.metadata.as_ref().and_then(|m| m.metadata().get("identify_id")?.parse().ok());
                        (o.name.clone(), id, format!("{:?}", i.transform.translation))
                    })
                })
                .collect()
        };
        let full_path = dir.path().join("full.3mf");
        project.save_3mf(&full_path).unwrap();
        let full = identify(&Project::load_3mf(&full_path).unwrap());
        assert!(full.iter().all(|(_, id, _)| id.is_some()), "{full:?}");
        assert_eq!(identify(&loaded), full);
    }
}

#[cfg(test)]
mod settings_save_tests {
    use super::*;

    #[test]
    fn an_object_without_a_name_is_shown_by_its_number() {
        let mut p = Project::default();
        p.add_plate("1").unwrap();
        for name in ["Ваза", "ні"] {
            p.add_mesh_object(name, project::IndexedMesh::cylinder(5., 5., 8), 1, [100., 100.], [0.; 2], [256.; 2]).unwrap();
        }
        p.objects[1].name = " ".into();
        let names: Vec<_> = p.objects.iter().map(|o| object_name(&p, o)).collect();
        assert_eq!(names, ["Ваза", "Об’єкт 2"]);
    }
    #[test]
    fn effective_editor_value_survives_save_reload_and_changes_slice_snapshot() {
        let schema = crate::preset_editor::schema();
        let mut editor = settings::EditablePreset::new(
            schema,
            settings::PresetType::Process,
            "process",
            serde_json::from_value(serde_json::json!({"wall_loops":"2"})).unwrap(),
        );
        let selection = slicer::Selection {
            machine: "printer".into(),
            process: "process".into(),
            filament: "filament".into(),
            bed_type: "Textured PEI Plate".into(),
        };
        let build = |editor: &settings::EditablePreset<'static>| {
            let overrides = editor
                .dirty_keys()
                .map(|k| (k.to_owned(), editor.value(k).unwrap().clone()))
                .collect();
            effective_project_config(Default::default(), &selection, [(editor, overrides)])
        };
        let before = build(&editor);
        editor.set("wall_loops", serde_json::json!("5")).unwrap();
        let after = build(&editor);
        assert_ne!(before, after);
        let mut project = Project::default();
        project.add_plate("plate").unwrap();
        project.config = after;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.3mf");
        project.save_3mf(&file).unwrap();
        let loaded = Project::load_3mf(&file).unwrap();
        assert_eq!(loaded.config["wall_loops"], "5");
        assert_eq!(loaded.config["print_settings_id"], "process");
        assert_eq!(slicer::project_selection(&file).unwrap(), selection);
        editor.reset("wall_loops");
        assert_eq!(build(&editor), before);
    }

    /// Колір філаменту, вибраний у «Підготовці», зберігається в `project_settings.config` і
    /// після відкриття знову стоїть у редакторі (як значення проєкту, не як ручна правка).
    #[test]
    fn filament_colour_survives_save_and_reopen() {
        use crate::filament_color::{KEY, chosen, first_hex};
        let schema = crate::preset_editor::schema();
        let profile = || {
            settings::EditablePreset::new(
                schema,
                settings::PresetType::Filament,
                "Bambu PLA Basic @BBL A1",
                serde_json::from_value(serde_json::json!({KEY: ["#FFFFFF"], "filament_type": ["PLA"]})).unwrap(),
            )
        };
        let mut editor = crate::preset_editor::PresetEditor::from_preset(profile());
        editor.preset.set(KEY, serde_json::json!(["#FF6A13"])).unwrap();
        let selection = slicer::Selection {
            machine: "printer".into(),
            process: "process".into(),
            filament: "Bambu PLA Basic @BBL A1".into(),
            bed_type: "Textured PEI Plate".into(),
        };
        let mut project = Project::default();
        project.add_plate("plate").unwrap();
        project.config =
            effective_project_config(Default::default(), &selection, [(&editor.preset, editor.overrides())]);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("colour.3mf");
        project.save_3mf(&file).unwrap();
        let loaded = Project::load_3mf(&file).unwrap();
        assert_eq!(loaded.config[KEY], serde_json::json!(["#FF6A13"]));

        let mut reopened = crate::preset_editor::PresetEditor::from_preset(profile());
        reopened.apply_project(&loaded.config, &Default::default(), &Default::default());
        assert_eq!(reopened.preset.effective_value(KEY).and_then(first_hex).as_deref(), Some("#FF6A13"));
        // Іде в нарізку як перевизначення філаменту.
        assert_eq!(reopened.overrides().get(KEY), Some(&serde_json::json!(["#FF6A13"])));
        assert!(chosen(&reopened).is_none());

        // Профіль без власного кольору (усі профілі Bambu Lab) і проєкт з двома філаментами:
        // колір слота 1 після скидання до типового не лишає у файлі старого, слот 2 — свій.
        let bare = || {
            crate::preset_editor::PresetEditor::from_preset(settings::EditablePreset::new(
                schema,
                settings::PresetType::Filament,
                "Bambu PLA Basic @BBL A1",
                serde_json::from_value(serde_json::json!({"filament_type": ["PLA"]})).unwrap(),
            ))
        };
        let config: serde_json::Map<_, _> =
            serde_json::from_value(serde_json::json!({KEY: ["#F55A74", "#F6DA5A"]})).unwrap();
        let mut editor = bare();
        editor.apply_project(&config, &Default::default(), &Default::default());
        assert_eq!(editor.preset.effective_value(KEY).and_then(first_hex).as_deref(), Some("#F55A74"));
        let write = |editor: &crate::preset_editor::PresetEditor| {
            effective_project_config(config.clone(), &selection, [(&editor.preset, editor.overrides())])[KEY].clone()
        };
        assert_eq!(write(&editor), serde_json::json!(["#F55A74", "#F6DA5A"]));
        editor.preset.set(KEY, serde_json::json!(["#0A2989"])).unwrap();
        assert_eq!(write(&editor), serde_json::json!(["#0A2989", "#F6DA5A"]));
        editor.preset.reset(KEY);
        let default = editor.preset.effective_value(KEY).and_then(first_hex).unwrap();
        assert_eq!(write(&editor), serde_json::json!([default, "#F6DA5A"]));
    }
}

/// Стіл принтера `machine` з правками `overrides`, як у профілі.
pub(crate) fn printable_area(
    store: Option<&slicer::PresetStore>,
    machine: &str,
    overrides: &serde_json::Map<String, serde_json::Value>,
) -> Option<serde_json::Value> {
    overrides.get("printable_area").cloned().or_else(|| {
        store?.flatten(slicer::Kind::Machine, machine).ok()?.remove("printable_area")
    })
}

/// Immutable UI snapshot. Migration and serialization only run on the worker.
pub(crate) struct SliceInput {
    pub project: Option<Project>,
    pub path: Option<PathBuf>,
    pub settings_schema: &'static settings::Schema,
}
impl SliceInput {
    /// Лишає в знімку для рушія лише інстанси пластини `plate`; інші пластини лишаються
    /// порожніми (нумерація й крок пластин у файлі ті самі). Рушій ріже одну пластину, але
    /// читав і готував сітки всіх: 4 пластини по 250 тис. △ — `slice::background` 4,6 с,
    /// лише пластина — 3,3 с. G-code той самий. Відкритий проєкт не змінюється.
    pub fn keep_only_plate(&mut self, plate: u32) {
        let Some(project) = &mut self.project else {
            return;
        };
        let others: Vec<project::InstanceRef> = project
            .objects
            .iter()
            .flat_map(|object| {
                object
                    .instances
                    .iter()
                    .enumerate()
                    .filter(|(_, placement)| placement.plate != Some(plate))
                    .map(|(instance, _)| project::InstanceRef {
                        object: object.id,
                        instance,
                    })
            })
            .collect();
        if others.is_empty() {
            return;
        }
        // ID об’єктів (мітки skip-object) — як у повного проєкту, а не перенумеровані.
        project.ensure_identify_ids();
        if let Err(e) = project.delete_instances(&others) {
            eprintln!("[slice] plate-only engine input (plate {plate}): {e:#}");
        }
    }

    /// Serialize the captured project into the request's private directory.
    pub fn slice_input(&self, dir: &Path) -> anyhow::Result<PathBuf> {
        let path = self.path.clone().context("файл не відкрито")?;
        let Some(project) = self.project.as_ref() else {
            return Ok(path);
        };
        std::fs::create_dir_all(dir)?;
        let stem = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .replace(".gcode", "");
        let out = dir.join(format!("{stem}.3mf"));
        project.save_3mf_for_engine(&out)?;
        Ok(out)
    }

    /// Вхід для нарізки поточним рушієм. Значення, які рушій відхилить (наприклад `-1`
    /// з Bambu у полях Orca з межею від 0), у копії для нарізки замінюються його
    /// типовими; відкритий проєкт не змінюється, а заміни повертаються для показу.
    pub fn prepare(&self, dir: &Path) -> anyhow::Result<(PathBuf, Vec<slicer::SliceWarning>)> {
        let Some(project) = &self.project else {
            return Ok((self.slice_input(dir)?, Vec::new()));
        };
        let (configs, report) = crate::migration::report(project, self.settings_schema);
        let selected: std::collections::HashSet<usize> = report
            .entries
            .iter()
            .enumerate()
            // Лише числові поля поза межами: їх рушій відхиляє. Переліки й прапорці
            // Orca перекладає сама за змістом (`1` → `enabled`, `enabled` → `ensure_all`),
            // а типове значення замість них змінило б поведінку (дуги → вимкнено).
            .filter(|(_, e)| {
                use settings::OptionType::*;
                e.status == settings::MigrationStatus::Invalid
                    && e.proposed_value.is_some()
                    && self.settings_schema.options.get(&e.key).is_some_and(|d| {
                        matches!(
                            d.kind,
                            Float
                                | Floats
                                | Int
                                | Ints
                                | Percent
                                | Percents
                                | FloatOrPercent
                                | FloatsOrPercents
                        )
                    })
            })
            .map(|(i, _)| i)
            .collect();
        if selected.is_empty() {
            return Ok((self.slice_input(dir)?, Vec::new()));
        }
        let migrated = crate::migration::apply(project, &configs, &report, &selected)?;
        let path = self.path.clone().context("файл не відкрито")?;
        std::fs::create_dir_all(dir)?;
        let stem = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .replace(".gcode", "");
        let out = dir.join(format!("{stem}-compat.3mf"));
        migrated.save_3mf_for_engine(&out)?;
        // Масиви значень (на кожен філамент) — через кому, як у конфігах рушія.
        let show = |v: &serde_json::Value| match v {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Array(items) => items
                .iter()
                .map(|i| i.as_str().map(str::to_owned).unwrap_or_else(|| i.to_string()))
                .collect::<Vec<_>>()
                .join(","),
            other => other.to_string(),
        };
        let mut changes: Vec<slicer::SliceWarning> = selected
            .iter()
            .filter_map(|&i| report.entries.get(i))
            .map(|e| slicer::SliceWarning::Substitution {
                key: e.key.clone(),
                old: show(&e.old_value),
                new: e.proposed_value.as_ref().map(show).unwrap_or_default(),
            })
            .collect();
        changes.sort_by_key(|a| a.to_string());
        changes.dedup();
        Ok((out, changes))
    }
}
