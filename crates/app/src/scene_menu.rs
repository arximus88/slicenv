//! Контекстне меню 3D-сцени «Підготовки» (правий клік без перетягування), як у Bambu Studio /
//! OrcaSlicer: на порожньому місці — меню столу, на об’єкті — меню об’єкта. Тут же дії
//! мультивибору (вибрати все, видалити, розкласти) і додавання / заміна / перезавантаження моделей.

use std::{collections::BTreeMap, path::PathBuf};

use gpui::{AnyElement, Context, PathPromptOptions, Pixels, Point, Window};
use project::{Handy, InstanceRef, Primitive, Project, VolumeKind};

use crate::{
    jobs::JobKind,
    menu::{Entry, Item},
    ui::IconName,
    widgets::ToastKind,
    save_flow::SaveType,
    workspace::{Page, Workspace},
};

/// Відстань між об’єктами при розкладанні, мм (як у кнопки «Розкласти»).
pub(crate) const SPACING: f64 = 6.0;

/// Що саме під курсором, коли відкрито меню.
#[derive(Clone, Debug)]
pub enum SceneMenuKind {
    /// Стіл: пластина (номер) і точка кліку в координатах пластини.
    Bed {
        plate: Option<u32>,
        at: Option<[f64; 2]>,
    },
    /// Об’єкт; дії діють на весь вибір, до якого він входить.
    Object(InstanceRef),
    /// Виділений у списку діапазон висот.
    Range,
}

pub struct SceneMenu {
    pub position: Point<Pixels>,
    pub kind: SceneMenuKind,
    /// Відкриті підменю: індекси рядків від кореня.
    pub open_sub: Vec<usize>,
}

/// Точка розширення меню об’єкта: кожна функція повертає свої пункти (порожній список — нічого).
/// Нова дія («Опорні ребра…» тощо) додає сюди свою функцію, не чіпаючи решту меню.
pub(crate) const OBJECT_MENU_EXTENSIONS: &[fn(&Workspace, InstanceRef) -> Vec<Entry>] =
    &[crate::support_fins::object_menu];

fn mm(value: f32) -> f64 {
    f64::from(value)
}

impl Workspace {
    // ---- відкриття й закриття ----

    pub fn open_scene_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Prepare
            || self.project.is_none()
            || self.modal.is_some()
            || self.jobs.is_running(JobKind::Open)
        {
            return;
        }
        self.file_menu = None;
        let kind = if let Some(key) = self.hit_test(position) {
            // Правий клік на об’єкті з поточного вибору діє на весь вибір, інакше вибирає його.
            if !self.selected_instances.contains(&key) || self.selected_volume.is_some() || self.selected_range().is_some() {
                self.select_instance(Some(key), window, cx);
            }
            SceneMenuKind::Object(key)
        } else {
            let index = self.plate_at(position);
            if let Some(index) = index.filter(|i| *i != self.active_plate) {
                self.show_plate(index);
            }
            let plate = self
                .plates
                .get(self.active_plate)
                .map(|p| p.number)
                .filter(|n| *n > 0);
            let at = index
                .and(plate)
                .zip(self.bed_point(position))
                .map(|(n, p)| {
                    let local = p - self.plate_offset(n);
                    [mm(local.x), mm(local.y)]
                });
            // Порожнє місце знімає вибір: «Розкласти» й «Автоорієнтація» діють на всю пластину.
            if !self.selected_instances.is_empty() {
                self.select_instance(None, window, cx);
            }
            SceneMenuKind::Bed { plate, at }
        };
        self.scene_menu = Some(SceneMenu {
            position,
            kind,
            open_sub: Vec::new(),
        });
        cx.notify();
    }

    pub fn close_scene_menu(&mut self, cx: &mut Context<Self>) {
        if self.scene_menu.take().is_some() {
            cx.notify();
        }
    }

    fn set_scene_menu_sub(&mut self, depth: usize, row: Option<usize>, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.scene_menu {
            let path = crate::menu::hover_path(&menu.open_sub, depth, row);
            if menu.open_sub != path {
                menu.open_sub = path;
                cx.notify();
            }
        }
    }

    /// Шар меню для `Workspace::overlays`.
    pub fn scene_menu_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(menu) = &self.scene_menu else {
            return Vec::new();
        };
        let (position, kind, open_sub) = (menu.position, menu.kind.clone(), menu.open_sub.clone());
        let entries = match kind {
            SceneMenuKind::Bed { plate, at } => self.bed_entries(plate, at),
            SceneMenuKind::Object(key) => self.object_entries(key),
            SceneMenuKind::Range => range_menu(),
        };
        crate::menu::render(
            "scene-menu",
            position,
            &entries,
            &open_sub,
            |ws, cx| ws.close_scene_menu(cx),
            |ws, depth, row, cx| ws.set_scene_menu_sub(depth, row, cx),
            window,
            cx,
        )
    }

    // ---- пункти ----

    pub(crate) fn active_plate_number(&self) -> Option<u32> {
        self.plates
            .get(self.active_plate)
            .map(|p| p.number)
            .filter(|n| *n > 0)
    }

    /// Стан меню столу / пластини для чистої побудови пунктів.
    fn bed_menu_state(&self, plate: Option<u32>, at: Option<[f64; 2]>) -> BedMenuState {
        let project = self.project.as_ref();
        // Додавати можна лише на справжню пластину.
        let target = plate.or_else(|| self.plates.iter().map(|p| p.number).find(|n| *n > 0));
        let real_numbers: Vec<u32> = self
            .plates
            .iter()
            .map(|p| p.number)
            .filter(|n| *n > 0)
            .collect();
        let real_plates = real_numbers.len();
        let active_number = self
            .plates
            .get(self.active_plate)
            .map(|p| p.number)
            .filter(|n| *n > 0);
        let plate_position =
            active_number.and_then(|n| real_numbers.iter().position(|x| *x == n));
        BedMenuState {
            plate,
            at,
            index: self.active_plate,
            locked: plate.is_some_and(|n| project.is_some_and(|p| p.plate_locked(n))),
            target,
            target_locked: target.is_some_and(|n| project.is_some_and(|p| p.plate_locked(n))),
            has_objects: project.is_some_and(|p| !p.objects.is_empty()),
            plate_has_objects: plate.is_some_and(|n| {
                project.is_some_and(|p| {
                    p.plates.iter().any(|pl| pl.index == n && !pl.objects.is_empty())
                })
            }),
            reloadable: self.has_reloadable(None),
            labels: self.preferences.object_labels,
            balance: self.preferences.balance_marks,
            can_move_left: plate_position.is_some_and(|i| i > 0),
            can_move_right: plate_position.is_some_and(|i| i + 1 < real_plates),
        }
    }

    fn bed_entries(&self, plate: Option<u32>, at: Option<[f64; 2]>) -> Vec<Entry> {
        bed_menu(&self.bed_menu_state(plate, at))
    }

    fn object_menu_state(&self, key: InstanceRef) -> ObjectMenuState {
        let keys = self.selection_keys();
        let project = self.project.as_ref();
        let object = project.and_then(|p| p.object(key.object).ok());
        let current = project
            .and_then(|p| p.instance(key).ok())
            .and_then(|i| i.plate);
        let parts = object.map_or(0, |o| {
            o.volumes
                .iter()
                .filter(|v| v.kind == project::VolumeKind::Part)
                .count()
        });
        let all_parts = object.is_some_and(|o| {
            o.volumes
                .iter()
                .all(|v| v.kind == project::VolumeKind::Part)
        });
        ObjectMenuState {
            count: keys.len(),
            locked: self.selection_on_locked_plate(),
            on_plate: current.is_some(),
            plates: self
                .plates
                .iter()
                .filter(|p| p.number > 0 && Some(p.number) != current)
                .map(|p| {
                    (
                        p.number,
                        crate::i18n::plate_title(p),
                        project.is_some_and(|pr| pr.plate_locked(p.number)),
                    )
                })
                .collect(),
            printable: project.is_some_and(|p| {
                keys.iter()
                    .all(|k| p.instance(*k).is_ok_and(|i| i.printable))
            }),
            reloadable: self.has_reloadable(Some(&keys)),
            cad_edit: if self.cad_source(key.object).is_none() {
                CadEdit::NoSource
            } else if crate::solidcraft::find().is_none() {
                CadEdit::Missing
            } else {
                CadEdit::Ready
            },
            parts,
            all_parts,
            layer_range: project.is_some_and(|p| p.can_add_layer_range(key.object)),
        }
    }

    fn object_entries(&self, key: InstanceRef) -> Vec<Entry> {
        let mut entries = object_menu(&self.object_menu_state(key));
        let extras: Vec<Entry> = OBJECT_MENU_EXTENSIONS
            .iter()
            .flat_map(|extension| extension(self, key))
            .collect();
        if !extras.is_empty() {
            // «Видалити» з роздільником над ним лишається останнім.
            let delete = entries.split_off(entries.len() - 2);
            entries.push(Entry::Separator);
            entries.extend(extras);
            entries.extend(delete);
        }
        entries
    }

    /// Правий клік на рядку об’єкта в дереві «Об’єкти»: те саме меню, що й у сцені.
    pub fn open_object_menu(
        &mut self,
        key: InstanceRef,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project.is_none() || self.modal.is_some() || self.jobs.is_running(JobKind::Open) {
            return;
        }
        self.file_menu = None;
        if !self.selected_instances.contains(&key) || self.selected_volume.is_some() || self.selected_range().is_some() {
            self.select_instance(Some(key), window, cx);
        }
        self.scene_menu = Some(SceneMenu {
            position,
            kind: SceneMenuKind::Object(key),
            open_sub: Vec::new(),
        });
        cx.notify();
    }

    /// Правий клік на рядку діапазону висот: рядок виділяється, як від звичайного кліку.
    pub(crate) fn open_range_menu(
        &mut self,
        key: InstanceRef,
        index: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project.is_none() || self.modal.is_some() || self.jobs.is_running(JobKind::Open) {
            return;
        }
        self.file_menu = None;
        self.select_range(key, index, window, cx);
        self.scene_menu = Some(SceneMenu { position, kind: SceneMenuKind::Range, open_sub: Vec::new() });
        cx.notify();
    }

    /// Правий клік на рядку пластини: меню пластини (як на порожньому столі).
    pub fn open_plate_menu(
        &mut self,
        index: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project.is_none() || self.modal.is_some() || self.jobs.is_running(JobKind::Open) {
            return;
        }
        self.file_menu = None;
        if index != self.active_plate {
            self.show_plate(index);
        }
        if !self.selected_instances.is_empty() {
            self.select_instance(None, window, cx);
        }
        let plate = self.active_plate_number();
        self.scene_menu = Some(SceneMenu {
            position,
            kind: SceneMenuKind::Bed { plate, at: None },
            open_sub: Vec::new(),
        });
        cx.notify();
    }

    /// Клавіші сцени без модифікаторів: «A» — розкласти, Enter — налаштування виділеного діапазону.
    pub fn scene_action_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match key {
            "a" if self.project.is_some() => {
                self.arrange_selection_or_plate(window, cx);
                true
            }
            "enter" => self.open_range_settings(window, cx),
            _ => false,
        }
    }

    // ---- вибір ----

    /// Вибрані інстанси (первинний — якщо список порожній).
    pub fn selection_keys(&self) -> Vec<InstanceRef> {
        if self.selected_instances.is_empty() {
            self.selected.into_iter().collect()
        } else {
            self.selected_instances.clone()
        }
    }

    fn selection_on_locked_plate(&self) -> bool {
        let Some(project) = &self.project else {
            return false;
        };
        self.selection_keys().iter().any(|k| {
            project
                .instance(*k)
                .ok()
                .and_then(|i| i.plate)
                .is_some_and(|n| project.plate_locked(n))
        })
    }

    fn set_selection_keys(&mut self, keys: Vec<InstanceRef>) {
        self.selected = keys.last().copied();
        self.selected_volume = None;
        self.selected_layer_range = None;
        self.selected_instances = keys;
    }

    /// Ctrl+A: усі інстанси показаної пластини; `all_plates` — усі пластини проєкту.
    pub fn select_all(&mut self, all_plates: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let number = self.plates.get(self.active_plate).map(|p| p.number);
        let keys: Vec<InstanceRef> = project
            .objects
            .iter()
            .flat_map(|o| {
                o.instances
                    .iter()
                    .enumerate()
                    .filter(move |(_, i)| all_plates || Some(i.plate.unwrap_or(0)) == number)
                    .map(move |(instance, _)| InstanceRef {
                        object: o.id,
                        instance,
                    })
            })
            .collect();
        self.set_selection_keys(keys);
        self.refresh_modifiers();
        self.sync_selection(window, cx);
        cx.notify();
    }

    // ---- спільна обгортка редагування ----

    /// Контрольна точка → зміна проєкту → перебудова змінених пластин. Помилка повертає
    /// проєкт у стан до зміни й показує сповіщення. `Some(keys)` — новий вибір.
    pub(crate) fn mutate(
        &mut self,
        label: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Project) -> anyhow::Result<Option<Vec<InstanceRef>>>,
    ) -> bool {
        if self.project.is_none() {
            return false;
        }
        self.checkpoint(label);
        let Some(project) = self.project.as_mut() else {
            return false;
        };
        let backup = project.clone();
        match edit(project) {
            Ok(selection) => {
                if let Some(keys) = selection {
                    self.set_selection_keys(keys);
                }
                self.project_changed(window, cx);
                true
            }
            Err(err) => {
                *project = backup;
                self.history_pending = None;
                self.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx);
                false
            }
        }
    }

    // ---- дії над вибором ----

    pub fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Виділено частину чи діапазон висот, а не об’єкт: Delete не має видалити його цілком.
        if self.selected_volume.is_some() || self.selected_range().is_some() {
            return;
        }
        let keys = self.selection_keys();
        if keys.is_empty() {
            return;
        }
        self.mutate("Видалення", window, cx, move |p| {
            p.delete_instances(&keys)?;
            Ok(Some(Vec::new()))
        });
    }

    pub fn duplicate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_volume.is_some() {
            return;
        }
        let keys = self.selection_keys();
        if keys.is_empty() {
            return;
        }
        let sites = self.sites();
        let mut placed = Ok(());
        if self.mutate("Дублювання", window, cx, |p| {
            let mut copies = Vec::new();
            // Копії вибору лишаються групою — окремою на кожній пластині.
            let mut groups: BTreeMap<u32, Vec<InstanceRef>> = BTreeMap::new();
            for key in keys {
                let copy = p.duplicate_instance(key)?;
                match p.instance(copy)?.plate {
                    Some(plate) => groups.entry(plate).or_default().push(copy),
                    None => p.translate(copy, project::DVec3::new(10.0, 10.0, 0.0))?,
                }
                copies.push(copy);
            }
            for (plate, group) in groups {
                if !sites.place(p, &[group], plate)? {
                    placed = Err(plate);
                }
            }
            Ok(Some(copies))
        }) && let Err(plate) = placed
        {
            self.tell_no_room(plate, cx);
        }
    }

    /// Центр групи вибраних — у центр столу.
    pub fn center_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keys = self.selection_keys();
        let (lo, hi) = self.bed_bounds();
        if keys.is_empty() {
            return;
        }
        self.mutate("Центрування", window, cx, move |p| {
            let (mut min, mut max) = (project::DVec3::MAX, project::DVec3::MIN);
            for key in &keys {
                anyhow::ensure!(p.instance(*key)?.plate.is_some(), "інстанс поза пластиною");
                if let Some(b) = p.instance_bounds(*key)? {
                    min = min.min(b.min);
                    max = max.max(b.max);
                }
            }
            anyhow::ensure!(min.is_finite(), "порожня сітка");
            let shift = project::DVec3::new(
                (lo[0] + hi[0] - min.x - max.x) / 2.0,
                (lo[1] + hi[1] - min.y - max.y) / 2.0,
                0.0,
            );
            for key in &keys {
                p.translate(*key, shift)?;
            }
            Ok(Some(keys))
        });
    }

    pub fn mirror_selected(&mut self, axis: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Від більших індексів до менших: дзеркальний інстанс може піти в окремий об’єкт.
        let mut keys = self.selection_keys();
        keys.sort();
        keys.reverse();
        if keys.is_empty() {
            return;
        }
        self.mutate("Дзеркало", window, cx, move |p| {
            let mirrored = keys
                .into_iter()
                .map(|key| p.mirror_instance(key, axis))
                .collect::<anyhow::Result<Vec<_>>>()?;
            Ok(Some(mirrored))
        });
    }

    /// «A»: з вибором із двох і більше об’єктів — лише їх, інакше всю пластину. Вибрано всю
    /// пластину (Ctrl+A) — це теж уся пластина: якщо місця бракує, решта йде на нові.
    pub fn arrange_selection_or_plate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selection = match (&self.project, self.active_plate_number()) {
            (Some(project), Some(plate)) => arranged_selection(project, plate, self.selection_keys()),
            _ => None,
        };
        self.arrange_objects(selection, window, cx);
    }

    pub fn delete_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.as_ref().is_none_or(|p| p.objects.is_empty()) {
            return;
        }
        if self.mutate("Видалення всього", window, cx, |p| {
            p.delete_all_objects();
            Ok(Some(Vec::new()))
        }) {
            let action = crate::widgets::ToastAction::UndoDeleteAll {
                epoch: self.project_epoch,
                revision: self.geometry_revision,
            };
            self.toast_with_action(ToastKind::Info, crate::i18n::tr("Усі об’єкти видалено"), action, cx);
        }
    }

    // ---- додавання ----

    fn placement(&self, at: Option<[f64; 2]>) -> ([f64; 2], [f64; 2], [f64; 2]) {
        let (lo, hi) = self.bed_bounds();
        let center = at.unwrap_or([(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]);
        (center, lo, hi)
    }

    fn show_plate_number(&mut self, number: u32) {
        if let Some(index) = self.plates.iter().position(|p| p.number == number) {
            self.show_plate(index);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_shape(
        &mut self,
        label: &'static str,
        name: &str,
        mesh: project::IndexedMesh,
        plate: u32,
        at: Option<[f64; 2]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (center, lo, hi) = self.placement(at);
        let name = crate::i18n::tr(name);
        let sites = self.sites();
        let mut placed = true;
        if self.mutate(label, window, cx, |p| {
            let key = p.add_mesh_object(&name, mesh, plate, center, lo, hi)?;
            placed = sites.place(p, &[vec![key]], plate)?;
            Ok(Some(vec![key]))
        }) {
            self.show_plate_number(plate);
            self.bring_selection_into_view();
            if !placed {
                self.tell_no_room(plate, cx);
            }
        }
    }

    pub fn add_primitive(
        &mut self,
        shape: Primitive,
        name: &'static str,
        plate: u32,
        at: Option<[f64; 2]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_shape(
            "Додавання примітива",
            name,
            shape.mesh(),
            plate,
            at,
            window,
            cx,
        );
    }

    pub fn add_handy(
        &mut self,
        model: Handy,
        name: &'static str,
        plate: u32,
        at: Option<[f64; 2]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_shape(
            "Додавання моделі",
            name,
            model.mesh(),
            plate,
            at,
            window,
            cx,
        );
    }

    /// «Додати моделі…»: вибір файлів STL / 3MF / OBJ, читання у фоні, одна зміна проєкту.
    pub fn prompt_add_models(
        &mut self,
        plate: u32,
        at: Option<[f64; 2]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Знімок до діалогу: результат належить цьому проєкту, геометрії й пластині.
        let origin = self.job_target().geometry().plate_exists(plate);
        let paths = crate::file_menu::prompt_open(
            window,
            crate::file_menu::OpenKind::Models,
            "Додати моделі (STL, 3MF, OBJ)",
            true,
        );
        cx.spawn_in(window, async move |this, cx| {
            let paths = paths.await;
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
                            .map(|p| (p.clone(), project::read_model(&p)))
                            .collect::<Vec<_>>()
                    },
                    move |this, models, window, cx| {
                        this.add_read_models(models, plate, at, window, cx)
                    },
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    /// Модель з бібліотеки «Головної» на пластину `plate`: читання у фоні, одна зміна
    /// проєкту. Без точки `at` (кинули на вкладку, кнопка в бічній панелі) модель лягає поруч
    /// з наявними на пластині, а не поверх них.
    pub fn add_library_model(
        &mut self,
        path: PathBuf,
        plate: u32,
        at: Option<[f64; 2]>,
        cx: &mut Context<Self>,
    ) {
        let origin = self.job_target().geometry().plate_exists(plate);
        self.spawn_job(
            JobKind::Import,
            origin,
            move || {
                let model = project::read_model(&path);
                vec![(path, model)]
            },
            move |this, models, window, cx| {
                this.add_read_models(models, plate, at, window, cx)
            },
            cx,
        );
    }

    /// Кожна модель стає в точку `at` (без неї — у центр столу), а якщо там зайнято — на
    /// найближче вільне місце; наявні на пластині об’єкти не рухаються.
    pub(crate) fn add_read_models(
        &mut self,
        models: Vec<(PathBuf, anyhow::Result<project::ImportedModel>)>,
        plate: u32,
        at: Option<[f64; 2]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut ready = Vec::new();
        for (path, model) in models {
            match model {
                Ok(model) => ready.push(model),
                Err(err) => self.toast(ToastKind::Error, crate::library::open_error(&path, &err), cx),
            }
        }
        if ready.is_empty() {
            return;
        }
        let (center, lo, hi) = self.placement(at);
        let sites = self.sites();
        let mut placed = true;
        if self.mutate("Додавання моделей", window, cx, |p| {
            let mut groups = Vec::new();
            for model in ready {
                groups.push(p.add_model(model, plate, center, lo, hi)?);
            }
            // Модель із кількох об’єктів (3MF) лишається групою; розклад із кількох пластин, що
            // цілим не влазить, `place_beside` розбирає.
            placed = sites.place(p, &groups, plate)?;
            Ok(Some(groups.concat()))
        }) {
            self.show_plate_number(plate);
            self.bring_selection_into_view();
            if !placed {
                self.tell_no_room(plate, cx);
            }
        }
    }

    /// Щойно додане, що не вміщується в кадр, показує цілком разом зі столом. Кут огляду
    /// лишається; модель, яку й так видно, камеру не рухає.
    fn bring_selection_into_view(&mut self) {
        let Some(aspect) = self.viewport_bounds.map(|b| f32::from(b.size.width) / f32::from(b.size.height).max(1.)) else {
            return;
        };
        let (Some(project), Some(plate)) = (&self.project, self.plates.get(self.active_plate)) else { return };
        let offset = self.scene_offset(plate.number);
        let hidden = self
            .selection_keys()
            .into_iter()
            .filter_map(|key| project.instance_bounds(key).ok().flatten())
            .any(|b| !self.camera.sees(b.min.as_vec3() + offset, b.max.as_vec3() + offset, aspect));
        if !hidden {
            return;
        }
        let (lo, hi) = self.bed_bounds();
        let (lo, hi) = (
            glam::Vec3::new(lo[0] as f32, lo[1] as f32, 0.),
            glam::Vec3::new(hi[0] as f32, hi[1] as f32, 0.),
        );
        let (lo, hi) = self.plate_mesh_bounds(self.active_plate).map_or((lo, hi), |(a, b)| (lo.min(a), hi.max(b)));
        self.camera.frame_scene(lo + offset, hi + offset, aspect);
        self.dirty = true;
    }

    /// Файли, кинуті з файлового менеджера на «Підготовку» (`position` — де саме) чи «Перегляд»:
    /// моделі стають на пластину, G-code відкривається.
    pub(crate) fn drop_model_files(
        &mut self,
        paths: Vec<PathBuf>,
        position: Option<gpui::Point<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let known: Vec<_> = paths.into_iter().filter(|p| crate::library::is_library_file(p)).collect();
        let (gcode, paths): (Vec<_>, Vec<_>) =
            known.iter().cloned().partition(|p| crate::workspace::is_gcode(p) || crate::ready_file::is_sliced_name(p));
        if known.is_empty() {
            self.toast(ToastKind::Warning, crate::i18n::tr("Slicenv відкриває STL, OBJ, 3MF і G-code"), cx);
            return;
        }
        if self.project.is_none() || paths.is_empty() {
            self.open_many(known, window, cx);
            return;
        }
        if !gcode.is_empty() {
            self.toast(ToastKind::Info, crate::i18n::tr("G-code не додається до проєкту. Перетягніть його окремо, щоб переглянути"), cx);
        }
        if self.page != Page::Prepare {
            self.enter_page(Page::Prepare, cx);
        }
        let target = match position {
            Some(position) => self.drop_target(position),
            None => self.target_plate().map(|plate| (plate, None)),
        };
        let Some((plate, at)) = target else {
            self.toast(ToastKind::Error, crate::i18n::tr("У проєкті немає пластини"), cx);
            return;
        };
        let origin = self.job_target().geometry().plate_exists(plate);
        self.spawn_job(
            JobKind::Import,
            origin,
            move || paths.into_iter().map(|p| (p.clone(), project::read_model(&p))).collect::<Vec<_>>(),
            move |this, models, window, cx| this.add_read_models(models, plate, at, window, cx),
            cx,
        );
        cx.notify();
    }

    /// Стіл і сусідні пластини, серед яких шукають місце новим об’єктам.
    pub(crate) fn sites(&self) -> Sites {
        Sites {
            bed: self.bed_bounds(),
            zones: self.build_volume().zones,
            offsets: self
                .plates
                .iter()
                .filter(|p| p.number > 0)
                .map(|p| (p.number, self.plate_offset(p.number)))
                .collect(),
        }
    }

    /// Нові об’єкти стоять поруч зі столом. Про завелику модель скаже картка «не вміщується».
    pub(crate) fn tell_no_room(&mut self, plate: u32, cx: &mut Context<Self>) {
        let volume = self.build_volume();
        let too_big = self.project.as_ref().is_some_and(|p| {
            self.selection_keys().iter().any(|k| {
                matches!(p.fit(*k, &volume), Ok(Some(project::Fit::TooBig(_))))
            })
        });
        if !too_big {
            self.toast_with_action(
                ToastKind::Warning,
                crate::i18n::tr("На столі немає вільного місця: нове стоїть поруч і не надрукується"),
                crate::widgets::ToastAction::Arrange { epoch: self.project_epoch, plate },
                cx,
            );
        }
    }

    // ---- перезавантаження й заміна ----

    /// Чи є в `keys` (або в усьому проєкті) частини з відомим існуючим файлом-джерелом.
    fn has_reloadable(&self, keys: Option<&[InstanceRef]>) -> bool {
        let Some(project) = &self.project else {
            return false;
        };
        let ids = self.reload_targets(keys);
        ids.into_iter()
            .any(|id| !project.reloadable_sources(id).is_empty())
    }

    fn reload_targets(&self, keys: Option<&[InstanceRef]>) -> Vec<u32> {
        let mut ids: Vec<u32> = match (keys, &self.project) {
            (Some(keys), _) => keys.iter().map(|k| k.object).collect(),
            (None, Some(p)) => p.objects.iter().map(|o| o.id).collect(),
            (None, None) => Vec::new(),
        };
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Перечитує з диска файли-джерела вибраних об’єктів (`selection`) чи всіх.
    pub fn reload_from_disk(
        &mut self,
        selection: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let keys = self.selection_keys();
        let ids = self.reload_targets(selection.then_some(keys.as_slice()));
        if !ids
            .iter()
            .any(|id| !project.reloadable_sources(*id).is_empty())
        {
            self.toast(
                ToastKind::Info,
                crate::i18n::tr("Немає відомих файлів для перезавантаження"),
                cx,
            );
            return;
        }
        self.spawn_job(
            JobKind::Replace,
            self.job_target().geometry(),
            move || project.read_reload_sources(&ids),
            |this, loaded, window, cx| {
                this.apply_replacements(
                    "Перезавантаження з диска",
                    window,
                    cx,
                    move |p| p.apply_reloaded(loaded),
                )
            },
            cx,
        );
    }

    /// Файл-джерело об’єкта, що існує на диску (мережевий — без перевірки): перша деталь, інакше
    /// будь-яка частина.
    pub(crate) fn cad_source(&self, object: u32) -> Option<PathBuf> {
        let object = self.project.as_ref()?.object(object).ok()?;
        let mut volumes: Vec<_> = object.volumes.iter().collect();
        volumes.sort_by_key(|v| v.kind != project::VolumeKind::Part);
        volumes
            .into_iter()
            .filter_map(|v| v.source_file())
            .find(|p| project::is_network_path(p) || p.is_file())
    }

    /// «Редагувати в SolidCraft»: відкриває `.sc` поруч або сам файл-джерело окремим процесом
    /// і вмикає для цього джерела перезавантаження без питання.
    pub fn edit_in_solidcraft(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.selected else {
            return;
        };
        let Some(source) = self.cad_source(key.object) else {
            self.toast(
                ToastKind::Info,
                crate::i18n::tr("Немає відомих файлів для перезавантаження"),
                cx,
            );
            return;
        };
        let Some(launcher) = crate::solidcraft::find() else {
            self.toast(
                ToastKind::Error,
                crate::i18n::tr("SolidCraft не знайдено. Це безкоштовний CAD: встановіть його з solidcraft.io"),
                cx,
            );
            return;
        };
        let target = crate::solidcraft::edit_target(&source);
        // Запуск (fork/exec) — у фоні, щоб повільний диск чи Flatpak не гальмували UI.
        let name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let task = cx.background_executor().spawn({
            let target = target.clone();
            async move { crate::solidcraft::launch(&launcher, &target) }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |ws, cx| match result {
                Ok(()) => {
                    ws.watch_edited_source(source, cx);
                    ws.toast(
                        ToastKind::Info,
                        crate::tr_format!(
                            "Відкриваю «{}» у SolidCraft. Експортуйте модель у той самий файл — Slicenv оновить її тут",
                            name
                        ),
                        cx,
                    );
                }
                Err(err) => ws.toast(
                    ToastKind::Error,
                    crate::tr_format!("Не вдалося запустити SolidCraft: {}", err),
                    cx,
                ),
            })
            .ok();
        })
        .detach();
    }

    /// «Замінити всі файлами 3D…»: тека, об’єкти зіставляються з файлами за назвою.
    pub fn prompt_replace_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        // Знімок і ревізії — разом, до діалогу вибору теки (зіставлення йде за цим знімком).
        let target = self.job_target().geometry();
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::i18n::tr("Тека з файлами для заміни").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            this.update(cx, |this, cx| {
                this.spawn_job(
                    JobKind::Replace,
                    target,
                    move || {
                        let files = Project::scan_replacement_folder(&dir)?;
                        let (matches, unmatched) = project.replacement_matches(&files);
                        let meshes = matches
                            .into_iter()
                            .map(|(object, volume, path)| {
                                let mesh = project::read_mesh_file(&path);
                                (object, volume, path, mesh)
                            })
                            .collect::<Vec<_>>();
                        anyhow::Ok((meshes, unmatched))
                    },
                    |this, prepared, window, cx| match prepared {
                        Ok((meshes, unmatched)) => this.apply_replacements(
                            "Заміна файлами",
                            window,
                            cx,
                            move |p| {
                                let mut report = project::ReplaceReport {
                                    replaced: 0,
                                    skipped: unmatched,
                                };
                                for (object, volume, path, mesh) in meshes {
                                    match mesh.and_then(|m| {
                                        p.replace_volume_mesh(object, volume, m, Some(&path))
                                    }) {
                                        Ok(()) => report.replaced += 1,
                                        Err(_) => report.skipped += 1,
                                    }
                                }
                                Ok(report)
                            },
                        ),
                        Err(err) => this.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx),
                    },
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    /// Застосовує заміну сіток як одну зміну; якщо нічого не замінено — проєкт не чіпається.
    fn apply_replacements(
        &mut self,
        label: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Project) -> anyhow::Result<project::ReplaceReport>,
    ) {
        let Some(project) = self.project.as_mut() else {
            return;
        };
        let mut staged = project.clone();
        let report = match apply(&mut staged) {
            Ok(report) => report,
            Err(err) => {
                self.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx);
                return;
            }
        };
        if report.replaced == 0 {
            self.toast(
                ToastKind::Info,
                crate::tr_format!("Нічого не замінено (пропущено: {})", report.skipped),
                cx,
            );
            return;
        }
        self.checkpoint(label);
        if let Some(project) = self.project.as_mut() {
            *project = staged;
        }
        self.project_changed(window, cx);
        self.toast(
            ToastKind::Success,
            crate::tr_format!(
                "Замінено: {}, пропущено: {}",
                report.replaced,
                report.skipped
            ),
            cx,
        );
    }

    // ---- експорт ----

    pub fn prompt_export_stl(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keys = self.selection_keys();
        // Знімок до діалогу: експортується те, що було вибрано, навіть якщо показано вже інше.
        let Some(project) = self.project.clone() else { return };
        if keys.is_empty() {
            return;
        }
        let name = match keys.as_slice() {
            [key] => project
                .object(key.object)
                .map(|o| o.name.clone())
                .unwrap_or_default(),
            _ => self.model_name.trim_end_matches(".3mf").to_owned(),
        };
        let name = format!("{}.stl", if name.is_empty() { "model" } else { &name });
        let dir = self
            .path
            .as_deref()
            .and_then(|p| p.parent())
            .map_or_else(|| self.library_dir.clone(), PathBuf::from);
        let target = crate::file_menu::prompt_save(window, "Експорт моделі STL", &dir, &name, &[SaveType::Stl]);
        cx.spawn_in(window, async move |this, cx| {
            let Some((target, _)) = target.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.write_stl(project, keys, target, cx, |count, target| {
                    crate::tr_format!(
                        "Експортовано {} трикутників: {}",
                        crate::group_digits(count),
                        crate::shorten_home(target)
                    )
                })
            })
            .ok();
        })
        .detach();
    }

    /// Пише STL у фоні; `done` — текст сповіщення за кількістю трикутників і шляхом.
    pub(crate) fn write_stl(
        &mut self,
        project: Project,
        keys: Vec<InstanceRef>,
        target: PathBuf,
        cx: &mut Context<Self>,
        done: impl FnOnce(usize, &std::path::Path) -> String + 'static,
    ) {
        let file = target.clone();
        let write = cx.background_executor().spawn(async move { project.export_stl(&keys, &file) });
        cx.spawn(async move |this, cx| {
            let result = write.await;
            this.update(cx, |this, cx| match result {
                Ok(count) => this.toast(ToastKind::Success, done(count, &target), cx),
                Err(err) => {
                    let err = crate::i18n::tr_error(&err);
                    this.toast(ToastKind::Error, crate::tr_format!("Не експортовано: {err:#}"), cx)
                }
            })
            .ok();
        })
        .detach();
    }
}

// ---- побудова пунктів (чиста логіка, без `Workspace`) ----

/// Що потрібно знати меню столу / пластини.
#[derive(Clone, Debug, Default)]
pub(crate) struct BedMenuState {
    /// Пластина під курсором (`None` — «поза пластинами»).
    pub plate: Option<u32>,
    pub at: Option<[f64; 2]>,
    /// Індекс показаної пластини у `Workspace::plates`.
    pub index: usize,
    pub locked: bool,
    /// Куди додавати нові об’єкти.
    pub target: Option<u32>,
    pub target_locked: bool,
    pub has_objects: bool,
    /// На пластині під курсором є об’єкти.
    pub plate_has_objects: bool,
    pub reloadable: bool,
    /// Активна пластина не перша / не остання серед справжніх пластин.
    pub can_move_left: bool,
    pub can_move_right: bool,
    /// Увімкнені накладки сцени (`scene_labels`).
    pub labels: bool,
    pub balance: bool,
}

/// Що потрібно знати меню об’єкта.
#[derive(Clone, Debug, Default)]
pub(crate) struct ObjectMenuState {
    /// Скільки інстансів вибрано (дії діють на всі).
    pub count: usize,
    /// Хоч один вибраний — на заблокованій пластині.
    pub locked: bool,
    /// Об’єкт під курсором стоїть на пластині.
    pub on_plate: bool,
    /// Інші пластини: номер, назва, заблокована.
    pub plates: Vec<(u32, String, bool)>,
    /// Усі вибрані друкуються.
    pub printable: bool,
    pub reloadable: bool,
    pub cad_edit: CadEdit,
    /// Деталей (роль «Деталь») в об’єкті під курсором.
    pub parts: usize,
    /// Усі частини — деталі (без модифікаторів тощо).
    pub all_parts: bool,
    pub layer_range: bool,
}

/// Чи можна відкрити об’єкт у SolidCraft.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CadEdit {
    /// Файл-джерело невідомий або зник.
    #[default]
    NoSource,
    /// SolidCraft не встановлено.
    Missing,
    Ready,
}

fn primitive_label(shape: Primitive) -> (&'static str, IconName) {
    match shape {
        Primitive::Cube => ("Куб", IconName::Box),
        Primitive::Cylinder => ("Циліндр", IconName::Cylinder),
        Primitive::Sphere => ("Сфера", IconName::Circle),
        Primitive::Cone => ("Конус", IconName::Cone),
        Primitive::Disc => ("Диск", IconName::Disc),
        Primitive::Torus => ("Тор", IconName::Torus),
    }
}

/// Ролі частин, які можна додати з меню об’єкта.
const ADD_VOLUMES: [(VolumeKind, &str, IconName); 5] = [
    (VolumeKind::Part, "Елемент", IconName::SquarePlus),
    (
        VolumeKind::NegativeVolume,
        "Об’єм для віднімання",
        IconName::SquareMinus,
    ),
    (
        VolumeKind::Modifier,
        "Модифікатор",
        IconName::SquareAsterisk,
    ),
    (
        VolumeKind::SupportBlocker,
        "Блокувальник підтримок",
        IconName::SquareX,
    ),
    (
        VolumeKind::SupportEnforcer,
        "Примусові підтримки",
        IconName::SquareCheck,
    ),
];

pub(crate) fn bed_menu(s: &BedMenuState) -> Vec<Entry> {
    let (plate, at, index, locked, target) = (s.plate, s.at, s.index, s.locked, s.target);
    let target_locked = s.target_locked;
    let add = move |item: Item| -> Entry {
        match target {
            None => item.disabled("Немає пластини").entry(),
            Some(_) if target_locked => item.disabled("Пластина заблокована").entry(),
            Some(_) => item.entry(),
        }
    };
    let on_plate = |item: Item| -> Entry {
        match plate {
            None => item.disabled("Немає пластини").entry(),
            Some(_) if locked => item.disabled("Пластина заблокована").entry(),
            Some(_) => item.entry(),
        }
    };

    let primitives: Vec<Entry> = Primitive::ALL
        .into_iter()
        .map(|shape| {
            let (label, icon) = primitive_label(shape);
            add(Item::new(label).icon(icon).on(move |ws, window, cx| {
                if let Some(n) = target {
                    ws.add_primitive(shape, label, n, at, window, cx);
                }
            }))
        })
        .collect();
    let handy: Vec<Entry> = Handy::ALL
        .into_iter()
        .map(|model| {
            let (label, icon) = match model {
                Handy::Benchy => ("3DBenchy", IconName::Ship),
                Handy::CalibrationCube => ("Калібрувальний куб 20 мм", IconName::Box),
                Handy::CalibrationCylinder => ("Калібрувальний циліндр Ø20 мм", IconName::Cylinder),
                Handy::StepTower => ("Ступінчаста вежа", IconName::Layers),
            };
            add(Item::new(label).icon(icon).on(move |ws, window, cx| {
                if let Some(n) = target {
                    ws.add_handy(model, label, n, at, window, cx);
                }
            }))
        })
        .collect();

    vec![
        Item::new("Вибрати все")
            .icon(IconName::ListChecks)
            .shortcut("Ctrl+A")
            .enabled(s.has_objects)
            .on(|ws, window, cx| ws.select_all(false, window, cx))
            .entry(),
        Item::new("Вибрати всі пластини")
            .icon(IconName::ListChecks)
            .enabled(s.has_objects)
            .on(|ws, window, cx| ws.select_all(true, window, cx))
            .entry(),
        on_plate(
            Item::new("Розкласти")
                .icon(IconName::LayoutGrid)
                .shortcut("A")
                .on(|ws, window, cx| ws.arrange_plate(window, cx)),
        ),
        {
            let item = Item::new("Перезавантажити все")
                .icon(IconName::RefreshCw)
                .on(|ws, window, cx| ws.reload_from_disk(false, window, cx));
            if s.reloadable {
                item.entry()
            } else {
                item.disabled("Файл-джерело невідомий або зник").entry()
            }
        },
        on_plate(
            Item::new("Автоорієнтація")
                .icon(IconName::WandSparkles)
                .on(move |ws, _, cx| ws.orient_plate(index, cx)),
        ),
        Item::new("Пересунути пластину ліворуч")
            .icon(IconName::ArrowLeft)
            .enabled(s.can_move_left)
            .on(|ws, window, cx| ws.move_active_plate(-1, window, cx))
            .entry(),
        Item::new("Пересунути пластину праворуч")
            .icon(IconName::ArrowRight)
            .enabled(s.can_move_right)
            .on(|ws, window, cx| ws.move_active_plate(1, window, cx))
            .entry(),
        Item::new("Видалити пластину")
            .icon(IconName::Minus)
            .enabled(plate.is_some())
            .on(|ws, window, cx| ws.delete_plate(window, cx))
            .entry(),
        Entry::Separator,
        add(Item::new("Додати примітив")
            .icon(IconName::Shapes)
            .submenu(primitives)),
        add(Item::new("Додати готову модель")
            .icon(IconName::Package)
            .submenu(handy)),
        add(Item::new("Додати моделі…")
            .icon(IconName::FilePlus)
            .on(move |ws, window, cx| {
                if let Some(n) = target {
                    ws.prompt_add_models(n, at, window, cx);
                }
            })),
        Item::new("Замінити всі файлами 3D…")
            .icon(IconName::ReplaceAll)
            .enabled(s.has_objects)
            .on(|ws, window, cx| ws.prompt_replace_folder(window, cx))
            .entry(),
        Entry::Separator,
        Item::new("Заблокувати")
            .checked(locked)
            .enabled(plate.is_some())
            .on(move |ws, window, cx| ws.toggle_plate_lock(index, window, cx))
            .entry(),
        Item::new("Змінити назву пластини")
            .icon(IconName::Pencil)
            .enabled(plate.is_some())
            .on(|ws, window, cx| ws.prompt_rename_plate(window, cx))
            .entry(),
        Item::new("Зберегти пластину як проєкт…")
            .icon(IconName::FileOutput)
            .enabled(s.plate_has_objects)
            .on(move |ws, window, cx| ws.prompt_save_plate(index, window, cx))
            .entry(),
        Item::new("Налаштування пластини…")
            .icon(IconName::SlidersHorizontal)
            .enabled(plate.is_some())
            .on(move |ws, window, cx| ws.plate_settings(index, window, cx))
            .entry(),
        Entry::Separator,
        Item::new("Назви деталей")
            .checked(s.labels)
            .on(|ws, _, cx| ws.toggle_object_labels(cx))
            .entry(),
        Item::new("Центр мас і опора")
            .checked(s.balance)
            .on(|ws, _, cx| ws.toggle_balance_marks(cx))
            .entry(),
        // Окремо й останнім: поруч із «Вибрати все» його натискали помилково.
        Entry::Separator,
        Item::new("Видалити все")
            .icon(IconName::Trash)
            .shortcut("Ctrl+Shift+D")
            .enabled(s.has_objects)
            .on(|ws, window, cx| ws.delete_all(window, cx))
            .entry(),
    ]
}

pub(crate) fn object_menu(s: &ObjectMenuState) -> Vec<Entry> {
    let locked = s.locked;
    let single = s.count == 1;
    // Редагування: недоступне на заблокованій пластині.
    let guard = move |item: Item| -> Entry {
        if locked {
            item.disabled("Пластина заблокована").entry()
        } else {
            item.entry()
        }
    };
    // Редагування одного об’єкта.
    let one = move |item: Item| -> Entry {
        if !single {
            item.disabled("Лише для одного об’єкта").entry()
        } else if locked {
            item.disabled("Пластина заблокована").entry()
        } else {
            item.entry()
        }
    };
    let mirror = |axis: usize, label: &'static str| -> Entry {
        Item::new(label)
            .icon(if axis == 2 {
                IconName::FlipVertical2
            } else {
                IconName::FlipHorizontal2
            })
            .on(move |ws, window, cx| ws.mirror_selected(axis, window, cx))
            .entry()
    };

    let mut move_to: Vec<Entry> = s
        .plates
        .iter()
        .map(|(n, title, plate_locked)| {
            let n = *n;
            let item = Item::raw(title.clone())
                .icon(IconName::Layers2)
                .on(move |ws, window, cx| ws.move_selection_to_plate(Some(n), window, cx));
            if *plate_locked {
                item.disabled("Пластина заблокована").entry()
            } else {
                item.entry()
            }
        })
        .collect();
    if !move_to.is_empty() {
        move_to.push(Entry::Separator);
    }
    move_to.push(
        Item::new("Нова пластина")
            .icon(IconName::Plus)
            .on(|ws, window, cx| ws.move_selection_to_plate(None, window, cx))
            .entry(),
    );

    let split = {
        let to_objects = Item::new("На об’єкти")
            .icon(IconName::Boxes)
            .on(|ws, window, cx| ws.split_to_objects(window, cx));
        let to_objects = if s.all_parts {
            to_objects.entry()
        } else {
            to_objects
                .disabled("Спершу приберіть модифікатори й інші не-деталі")
                .entry()
        };
        let to_parts = Item::new("На частини")
            .icon(IconName::Box)
            .on(|ws, window, cx| ws.split_to_parts(window, cx));
        let to_parts = if s.parts > 0 {
            to_parts.entry()
        } else {
            to_parts.disabled("Немає деталей").entry()
        };
        vec![to_objects, to_parts]
    };

    let mut add_part: Vec<Entry> = ADD_VOLUMES.into_iter().map(|(kind, label, icon)| {
        let shapes = Primitive::ALL
            .into_iter()
            .map(|shape| {
                let (name, icon) = primitive_label(shape);
                Item::new(name)
                    .icon(icon)
                    .on(move |ws, window, cx| ws.add_volume_primitive(kind, shape, name, window, cx))
                    .entry()
            })
            .collect();
        Item::new(label).icon(icon).submenu(shapes).entry()
    }).collect();

    let mut entries = vec![
        {
            let item = Item::new("Заповнити пластину копіями")
                .icon(IconName::LayoutGrid)
                .on(|ws, window, cx| ws.fill_plate_with_copies(window, cx));
            if s.on_plate {
                one(item)
            } else {
                item.disabled("Об’єкт поза пластиною").entry()
            }
        },
        guard(
            Item::new("Зробити копію")
                .icon(IconName::Copy)
                .shortcut("Ctrl+D")
                .on(|ws, window, cx| ws.duplicate_selected(window, cx)),
        ),
    ];
    if s.count >= 2 {
        entries.push(
            Item::new("Об’єднати в збірку")
                .icon(IconName::Combine)
                .shortcut("Ctrl+G")
                .on(|ws, window, cx| ws.merge_selection(window, cx))
                .entry(),
        );
    }
    entries.extend([
        Entry::Separator,
        guard(
            Item::new("По центру пластини")
                .icon(IconName::Crosshair)
                .on(|ws, window, cx| ws.center_selected(window, cx)),
        ),
        guard(
            Item::new("Покласти на стіл")
                .icon(IconName::ArrowDownToLine)
                .on(|ws, window, cx| ws.drop_selected(window, cx)),
        ),
        guard(
            Item::new("Автоорієнтація")
                .icon(IconName::WandSparkles)
                .shortcut("Q")
                .on(|ws, _, cx| ws.orient_selection(cx)),
        ),
        one(Item::new("Розділити").icon(IconName::Split).submenu(split)),
        guard(
            Item::new("Дзеркально")
                .icon(IconName::FlipHorizontal2)
                .submenu(vec![
                    mirror(0, "Вздовж X"),
                    mirror(1, "Вздовж Y"),
                    mirror(2, "Вздовж Z"),
                ]),
        ),
        guard(
            Item::new("Перенести на пластину")
                .icon(IconName::Layers2)
                .submenu(move_to),
        ),
        Entry::Separator,
    ]);
    add_part.push(Entry::Separator);
    add_part.push({
        let item = Item::new("Діапазон висот…")
            .icon(IconName::Layers)
            .on(|ws, window, cx| ws.add_layer_range_selected(window, cx));
        if s.layer_range { item.entry() } else { item.disabled("Недоступно для цього об’єкта").entry() }
    });
    entries.extend([
        one(Item::new("Додати частину").icon(IconName::SquarePlus).submenu(add_part)),
        Item::new("Доступно для друку")
            .checked(s.printable)
            .on({
                let printable = s.printable;
                move |ws, window, cx| ws.set_selection_printable(!printable, window, cx)
            })
            .entry(),
        {
            let item = Item::new("Налаштування об’єкта…")
                .icon(IconName::SlidersHorizontal)
                .on(|ws, window, cx| ws.open_scoped_settings(None, window, cx));
            if single {
                item.entry()
            } else {
                item.disabled("Лише для одного об’єкта").entry()
            }
        },
        Item::new("Файл").icon(IconName::FileBox).submenu(object_file_menu(s, one, guard)).entry(),
        Entry::Separator,
        Item::new("Видалити")
            .icon(IconName::Trash)
            .shortcut("Delete")
            .on(|ws, window, cx| ws.delete_selected(window, cx))
            .entry(),
    ]);
    entries
}

fn range_menu() -> Vec<Entry> {
    vec![
        Item::new("Налаштування діапазону…")
            .icon(IconName::SlidersHorizontal)
            .shortcut("Enter")
            .on(|ws, window, cx| {
                ws.open_range_settings(window, cx);
            })
            .entry(),
    ]
}

/// Підменю «Файл» об’єкта: джерело на диску, заміна, експорт, одиниці файлу.
fn object_file_menu(s: &ObjectMenuState, one: impl Fn(Item) -> Entry, guard: impl Fn(Item) -> Entry) -> Vec<Entry> {
    let single = s.count == 1;
    vec![
        {
            let item = Item::new("Перезавантажити з диска")
                .icon(IconName::RefreshCw)
                .on(|ws, window, cx| ws.reload_from_disk(true, window, cx));
            if s.reloadable {
                item.entry()
            } else {
                item.disabled("Файл-джерело невідомий або зник").entry()
            }
        },
        {
            let item = Item::new("Редагувати в SolidCraft")
                .icon(IconName::Pencil)
                .on(|ws, _, cx| ws.edit_in_solidcraft(cx));
            match s.cad_edit {
                _ if !single => item.disabled("Лише для одного об’єкта").entry(),
                CadEdit::Ready => item.entry(),
                CadEdit::NoSource => item.disabled("Файл-джерело невідомий або зник").entry(),
                CadEdit::Missing => item
                    .disabled("SolidCraft не знайдено. Це безкоштовний CAD: встановіть його з solidcraft.io")
                    .link("solidcraft.io", crate::solidcraft::WEBSITE)
                    .entry(),
            }
        },
        {
            let item = Item::new("Замінити на STL…")
                .icon(IconName::Replace)
                .on(|ws, window, cx| ws.prompt_replace_stl(window, cx));
            if single && s.parts != 1 {
                item.disabled("Лише для об’єкта з однією деталлю").entry()
            } else {
                one(item)
            }
        },
        Item::new("Експортувати як один STL…")
            .icon(IconName::Download)
            .on(|ws, window, cx| ws.prompt_export_stl(window, cx))
            .entry(),
        guard(
            Item::new("Перетворити з дюймів")
                .icon(IconName::Ruler)
                .shortcut("×25.4")
                .on(|ws, window, cx| {
                    ws.convert_selection_units(project::INCH, "Перетворення з дюймів", window, cx)
                }),
        ),
        guard(
            Item::new("Перетворити з метричної")
                .icon(IconName::Ruler)
                .shortcut("÷25.4")
                .on(|ws, window, cx| {
                    ws.convert_selection_units(
                        1.0 / project::INCH,
                        "Перетворення з метричної",
                        window,
                        cx,
                    )
                }),
        ),
    ]
}

/// Де стоять пластини сцени: новий об’єкт, якому на столі немає місця, не має лягти на сусідню.
pub(crate) struct Sites {
    bed: ([f64; 2], [f64; 2]),
    zones: project::Zones,
    offsets: Vec<(u32, glam::Vec3)>,
}

impl Sites {
    /// Знаходить місце групам на пластині `plate`; `false` — комусь довелося стати поруч зі столом.
    pub(crate) fn place(&self, p: &mut Project, groups: &[Vec<InstanceRef>], plate: u32) -> anyhow::Result<bool> {
        let offset = |n| self.offsets.iter().find(|(p, _)| *p == n).map_or(glam::Vec3::ZERO, |(_, o)| *o);
        let own = offset(plate);
        let (lo, hi) = self.bed;
        let avoid: Vec<_> = self
            .offsets
            .iter()
            .filter(|(n, _)| *n != plate)
            .map(|(_, o)| {
                let d = [f64::from(o.x - own.x), f64::from(o.y - own.y)];
                ([lo[0] + d[0], lo[1] + d[1]], [hi[0] + d[0], hi[1] + d[1]])
            })
            .collect();
        p.place_beside(groups, plate, self.bed, SPACING, &avoid, self.zones)
    }
}

/// Кого розкладати за «A»: `None` — усю пластину.
fn arranged_selection(project: &Project, plate: u32, keys: Vec<InstanceRef>) -> Option<Vec<InstanceRef>> {
    let whole = project.objects.iter().all(|o| {
        o.instances.iter().enumerate().all(|(instance, i)| {
            i.plate != Some(plate) || keys.contains(&InstanceRef { object: o.id, instance })
        })
    });
    (keys.len() >= 2 && !whole).then_some(keys)
}

// ---- дії меню об’єкта ----

/// Найбільше копій за одне «Заповнити пластину».
const FILL_LIMIT: usize = 200;

impl Workspace {
    /// Один вибраний інстанс (без вибраної частини).
    fn single_selection(&self) -> Option<InstanceRef> {
        match self.selection_keys().as_slice() {
            [key] if self.selected_volume.is_none() => Some(*key),
            _ => None,
        }
    }

    pub fn fill_plate_with_copies(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.single_selection() else {
            return;
        };
        let (lo, hi) = self.bed_bounds();
        let mut added = 0;
        if self.mutate("Заповнення пластини", window, cx, |p| {
            let keys = p.fill_plate_with_copies(key, SPACING, lo, hi, FILL_LIMIT)?;
            added = keys.len() - 1;
            Ok(Some(keys))
        }) {
            self.toast(
                ToastKind::Success,
                crate::tr_format!("Додано копій: {added}"),
                cx,
            );
        }
    }

    pub fn drop_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keys = self.selection_keys();
        if keys.is_empty() {
            return;
        }
        self.mutate("Покласти на стіл", window, cx, move |p| {
            for key in &keys {
                p.drop_to_bed(*key)?;
            }
            Ok(Some(keys))
        });
    }

    pub fn set_selection_printable(
        &mut self,
        printable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys = self.selection_keys();
        if keys.is_empty() {
            return;
        }
        self.mutate("Доступно для друку", window, cx, move |p| {
            for key in &keys {
                p.set_printable(*key, printable)?;
            }
            Ok(Some(keys))
        });
    }

    pub fn convert_selection_units(
        &mut self,
        factor: f64,
        label: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys = self.selection_keys();
        if keys.is_empty() {
            return;
        }
        self.mutate(label, window, cx, move |p| {
            for key in &keys {
                p.convert_units(*key, factor)?;
            }
            Ok(Some(keys))
        });
    }

    /// Переносить вибране на пластину `plate`; `None` — на нову пластину.
    pub fn move_selection_to_plate(
        &mut self,
        plate: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys = self.selection_keys();
        if keys.is_empty() {
            return;
        }
        let mut target = plate;
        if self.mutate("Перенесення на пластину", window, cx, |p| {
            let n = match plate {
                Some(n) => n,
                None => p.add_plate("")?,
            };
            anyhow::ensure!(!p.plate_locked(n), "пластина заблокована");
            for key in &keys {
                p.move_to_plate(*key, Some(n))?;
            }
            target = Some(n);
            Ok(Some(keys))
        }) && let Some(n) = target
        {
            self.show_plate_number(n);
        }
    }

    pub fn add_volume_primitive(
        &mut self,
        kind: VolumeKind,
        shape: Primitive,
        name: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.single_selection() else {
            return;
        };
        let name = crate::i18n::tr(name);
        let mut added = None;
        let done = self.mutate("Додавання частини", window, cx, |p| {
            added = Some(p.add_primitive_volume(key, kind, &name, shape.mesh())?);
            Ok(Some(vec![key]))
        });
        self.collapsed_objects.remove(&key);
        if done && let Some(index) = added {
            self.reveal_new_volume(key, index, window, cx);
        }
    }

    /// Щойно додана частина: вибрана в дереві й у сцені, з гізмо. Без активного
    /// інструмента вмикається «Перемістити» — видно, що це за об’єм і як його рухати.
    pub(crate) fn reveal_new_volume(
        &mut self,
        key: InstanceRef,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.collapsed_objects.remove(&key);
        self.choose_volume(key, index, window, cx);
        let tool = match self.tool {
            Some(tool) if self.tool_allowed(tool) => tool,
            _ => crate::tools::Tool::Move,
        };
        if self.tool != Some(tool) {
            self.set_tool(Some(tool), window, cx);
        }
    }

    pub fn split_to_parts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.single_selection() else {
            return;
        };
        self.mutate("Розділення на частини", window, cx, move |p| {
            p.split_into_parts(key.object)?;
            Ok(Some(vec![key]))
        });
        self.collapsed_objects.remove(&key);
    }

    /// «Розділити › На об’єкти»: збірку — по частинах, суцільну сітку — по шматках.
    pub fn split_to_objects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.single_selection() else {
            return;
        };
        self.mutate("Розділення", window, cx, move |p| {
            if p.object(key.object)?.volumes.len() < 2 {
                p.split_into_parts(key.object)?;
            }
            Ok(Some(p.split_instance(key)?))
        });
    }

    pub fn add_layer_range_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.single_selection() else {
            return;
        };
        let mut index = None;
        if self.mutate("Діапазон висот шарів", window, cx, |p| {
            index = Some(p.add_layer_range(key.object)?);
            Ok(Some(vec![key]))
        }) {
            self.collapsed_objects.remove(&key);
            if let Some(index) = index {
                self.select_range(key, index, window, cx);
            }
            self.open_range_settings(window, cx);
        }
    }

    /// «Замінити на STL…»: нова сітка єдиної деталі об’єкта, трансформації лишаються.
    pub fn prompt_replace_stl(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.single_selection() else {
            return;
        };
        let Some(volume) = self.project.as_ref().and_then(|p| {
            let object = p.object(key.object).ok()?;
            let mut parts = object
                .volumes
                .iter()
                .enumerate()
                .filter(|(_, v)| v.kind == VolumeKind::Part);
            match (parts.next(), parts.next()) {
                (Some((i, _)), None) => Some(i),
                _ => None,
            }
        }) else {
            return;
        };
        let target = self.job_target().geometry();
        let paths = crate::file_menu::prompt_open(
            window,
            crate::file_menu::OpenKind::Stl,
            "Замінити на STL",
            false,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = paths.await.into_iter().next() else {
                return;
            };
            this.update(cx, |this, cx| {
                this.spawn_job(
                    JobKind::Replace,
                    target,
                    move || {
                        let mesh = project::read_mesh_file(&path);
                        (path, mesh)
                    },
                    move |this, (path, mesh), window, cx| match mesh {
                        Ok(mesh) => this.apply_replacements("Заміна на STL", window, cx, move |p| {
                            p.replace_volume_mesh(key.object, volume, mesh, Some(&path))?;
                            Ok(project::ReplaceReport {
                                replaced: 1,
                                skipped: 0,
                            })
                        }),
                        Err(err) => this.toast(ToastKind::Error, crate::library::open_error(&path, &err), cx),
                    },
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find<'a>(entries: &'a [Entry], label: &str) -> Option<&'a Item> {
        let label = crate::i18n::tr(label);
        entries.iter().find_map(|e| match e {
            Entry::Item(item) if item.label.as_ref() == label => Some(item),
            Entry::Item(item) => find(&item.submenu, &label),
            Entry::Separator => None,
        })
    }

    fn item<'a>(entries: &'a [Entry], label: &str) -> &'a Item {
        find(entries, label).unwrap_or_else(|| panic!("немає пункту {label}"))
    }

    fn single() -> ObjectMenuState {
        ObjectMenuState {
            count: 1,
            on_plate: true,
            plates: vec![(2, "2 · Деталі".into(), false), (3, "Пластина 3".into(), true)],
            printable: true,
            parts: 1,
            all_parts: true,
            layer_range: true,
            ..Default::default()
        }
    }

    #[test]
    fn single_object_menu_enables_editing() {
        let menu = object_menu(&single());
        for label in [
            "Заповнити пластину копіями",
            "Зробити копію",
            "Розділити",
            "Дзеркально",
            "Модифікатор",
            "Діапазон висот…",
            "Замінити на STL…",
            "Перетворити з дюймів",
            "Налаштування об’єкта…",
        ] {
            assert!(item(&menu, label).enabled, "{label}");
        }
        assert!(!item(&menu, "Перезавантажити з диска").enabled);
        assert_eq!(item(&menu, "Доступно для друку").checked, Some(true));
        assert!(find(&menu, "Об’єднати в збірку").is_none());
        // П’ять ролей частин, у кожній — усі примітиви.
        for (_, label, _) in ADD_VOLUMES {
            assert_eq!(item(&menu, label).submenu.len(), Primitive::ALL.len());
        }
    }

    #[test]
    fn edit_in_solidcraft_needs_a_source_and_the_app() {
        let label = "Редагувати в SolidCraft";
        let menu = object_menu(&single());
        assert!(!item(&menu, label).enabled);
        assert!(item(&menu, label).link.is_none());
        let menu = object_menu(&ObjectMenuState { cad_edit: CadEdit::Missing, ..single() });
        let missing = item(&menu, label);
        assert!(!missing.enabled);
        assert_eq!(missing.link.map(|l| l.1), Some(crate::solidcraft::WEBSITE));
        let menu = object_menu(&ObjectMenuState { cad_edit: CadEdit::Ready, ..single() });
        assert!(item(&menu, label).enabled);
        let menu = object_menu(&ObjectMenuState { cad_edit: CadEdit::Ready, count: 2, ..single() });
        assert!(!item(&menu, label).enabled);
    }

    #[test]
    fn move_submenu_lists_other_plates_and_new_plate() {
        let menu = object_menu(&single());
        let sub = &item(&menu, "Перенести на пластину").submenu;
        let labels: Vec<_> = sub
            .iter()
            .filter_map(|e| match e {
                Entry::Item(i) => Some((i.label.to_string(), i.enabled)),
                Entry::Separator => None,
            })
            .collect();
        assert_eq!(
            labels,
            vec![
                ("2 · Деталі".to_owned(), true),
                ("Пластина 3".to_owned(), false),
                (crate::i18n::tr("Нова пластина"), true),
            ]
        );
        assert!(matches!(sub.last(), Some(Entry::Item(_))));
    }

    #[test]
    fn multi_selection_disables_single_object_actions() {
        let state = ObjectMenuState {
            count: 3,
            printable: false,
            ..single()
        };
        let menu = object_menu(&state);
        for label in [
            "Заповнити пластину копіями",
            "Розділити",
            "Додати частину",
            "Замінити на STL…",
            "Налаштування об’єкта…",
        ] {
            let it = item(&menu, label);
            assert!(!it.enabled && it.hint.is_some(), "{label}");
        }
        assert!(item(&menu, "Дзеркально").enabled);
        assert!(item(&menu, "Об’єднати в збірку").enabled);
        assert_eq!(item(&menu, "Доступно для друку").checked, Some(false));
    }

    #[test]
    fn locked_plate_disables_edits_but_not_delete_or_export() {
        let state = ObjectMenuState {
            locked: true,
            ..single()
        };
        let menu = object_menu(&state);
        for label in ["Дзеркально", "По центру пластини", "Перетворити з дюймів"] {
            assert!(!item(&menu, label).enabled, "{label}");
        }
        assert!(item(&menu, "Видалити").enabled);
        assert!(item(&menu, "Експортувати як один STL…").enabled);
    }

    #[test]
    fn assembly_with_modifiers_cannot_split_into_objects() {
        let state = ObjectMenuState {
            all_parts: false,
            parts: 2,
            ..single()
        };
        let menu = object_menu(&state);
        assert!(!item(&menu, "На об’єкти").enabled);
        assert!(item(&menu, "На частини").enabled);
        assert!(!item(&menu, "Замінити на STL…").enabled);
    }

    #[test]
    fn bed_menu_reflects_lock_and_target() {
        let state = BedMenuState {
            plate: Some(1),
            target: Some(1),
            has_objects: true,
            plate_has_objects: true,
            ..Default::default()
        };
        let menu = bed_menu(&state);
        assert!(item(&menu, "Зберегти пластину як проєкт…").enabled);
        assert!(item(&menu, "Розкласти").enabled);
        assert_eq!(item(&menu, "Заблокувати").checked, Some(false));
        assert_eq!(
            item(&menu, "Додати примітив").submenu.len(),
            Primitive::ALL.len()
        );
        let locked = bed_menu(&BedMenuState {
            locked: true,
            target_locked: true,
            ..state
        });
        assert!(!item(&locked, "Розкласти").enabled);
        assert!(!item(&locked, "Додати моделі…").enabled);
        assert_eq!(item(&locked, "Заблокувати").checked, Some(true));
        assert!(item(&locked, "Зберегти пластину як проєкт…").enabled);
        let empty = bed_menu(&BedMenuState::default());
        assert!(!item(&empty, "Зберегти пластину як проєкт…").enabled);
        assert!(!item(&empty, "Вибрати все").enabled);
        assert!(!item(&empty, "Додати примітив").enabled);
        assert!(!item(&empty, "Пересунути пластину ліворуч").enabled);
        assert!(!item(&empty, "Пересунути пластину праворуч").enabled);
        let first = bed_menu(&BedMenuState {
            can_move_left: false,
            can_move_right: true,
            ..state
        });
        assert!(!item(&first, "Пересунути пластину ліворуч").enabled);
        assert!(item(&first, "Пересунути пластину праворуч").enabled);
        let middle = bed_menu(&BedMenuState {
            can_move_left: true,
            can_move_right: true,
            ..state
        });
        assert!(item(&middle, "Пересунути пластину ліворуч").enabled);
        assert!(item(&middle, "Пересунути пластину праворуч").enabled);
        let last = bed_menu(&BedMenuState {
            can_move_left: true,
            can_move_right: false,
            ..state
        });
        assert!(item(&last, "Пересунути пластину ліворуч").enabled);
        assert!(!item(&last, "Пересунути пластину праворуч").enabled);
    }
}
