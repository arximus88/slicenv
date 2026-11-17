//! «Мої філаменти»: матеріали, якими людина справді друкує. Список філаменту на «Підготовці»
//! показує лише їхні профілі, сумісні з поточним принтером; порожній перелік — видно все.
//!
//! Одиниця вибору — [`slicer::filament_key`]: назва профілю без варіанта під принтер після `@`
//! («Bambu PLA Basic» замість «Bambu PLA Basic @BBL A1», «… @BBL X1C 0.2 nozzle»), тож
//! вибір переживає зміну принтера й сопла. Власні профілі (не системні) видно завжди: людина
//! створила їх сама.
//!
//! Той самий компонент [`FilamentPicker`] стоїть у діалозі «Мої філаменти» й на кроці
//! «Філаменти» майстра. Список віртуальний (`uniform_list`): рендеряться лише видимі рядки.

use std::{collections::HashSet, ops::Range, rc::Rc, sync::Arc};

use gpui::{
    AnyElement, Context, Entity, FontWeight, ScrollStrategy, SharedString, Subscription,
    UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
};
use slicer::{FilamentCatalog, filament_key};

use crate::{
    i18n::tr,
    theme::zed,
    ui::{self, IconName},
    widgets::{self, Dropdown, DropdownEvent, ToastKind},
    workspace::Workspace,
};

/// Які профілі філаменту показати у списку. `presets` — сумісні з принтером: (назва, системний).
/// `chosen` порожній — усі. Інакше — системні профілі вибраних філаментів, усі власні профілі
/// й `keep` (поточний, збережений у проєкті).
pub fn visible_filaments(presets: Vec<(String, bool)>, chosen: &[String], keep: &[&str]) -> Vec<String> {
    presets
        .into_iter()
        .filter(|(name, system)| {
            chosen.is_empty()
                || !system
                || keep.contains(&name.as_str())
                || chosen.iter().any(|k| k == filament_key(name))
        })
        .map(|(name, _)| name)
        .collect()
}

/// Філамент, яким замінити поточний, коли його немає серед вибраних: типовий для принтера,
/// якщо його вибрано, інакше перший вибраний у списку (за абеткою, як у випадному списку).
/// `None` — поточний підходить або заміни немає.
pub fn preferred_filament(names: &[String], default: Option<&str>, current: &str, chosen: &[String]) -> Option<String> {
    let picked = |name: &str| chosen.iter().any(|k| k == filament_key(name));
    if chosen.is_empty() || picked(current) {
        return None;
    }
    default
        .filter(|d| picked(d) && names.iter().any(|n| n == d))
        .map(str::to_owned)
        .or_else(|| names.iter().find(|n| picked(n)).cloned())
}

// ---- компонент вибору ----

const ROW_H: f32 = 28.;
const ALL_TYPES: &str = "Усі типи";
const ALL_VENDORS: &str = "Усі виробники";

/// Поточний філамент і з чого вибирати заміну (майстер показує, яким філамент стане).
pub struct CurrentFilament {
    pub name: String,
    pub default: Option<String>,
    /// Профілі, сумісні з поточним принтером, за абеткою.
    pub names: Vec<String>,
}

pub struct FilamentPicker {
    catalog: Arc<FilamentCatalog>,
    /// Вибрані ключі в порядку вибору (так і зберігаються).
    chosen: Vec<String>,
    /// Ключі, сумісні з цільовими принтерами («Мої принтери» або поточний).
    compatible: Arc<HashSet<String>>,
    /// Для кого `compatible`: «Bambu Lab A1, Bambu Lab P1S».
    target: SharedString,
    all_printers: bool,
    /// «Лише вибрані»: переглянути свій набір.
    only_chosen: bool,
    material: Option<SharedString>,
    vendor: Option<SharedString>,
    query: Entity<InputState>,
    material_select: Entity<Dropdown>,
    vendor_select: Entity<Dropdown>,
    /// Індекси `catalog.entries`, що пройшли фільтри.
    shown: Rc<Vec<usize>>,
    scroll: UniformListScrollHandle,
    height: f32,
    current: Option<CurrentFilament>,
    _subs: Vec<Subscription>,
}

impl FilamentPicker {
    pub fn new(
        catalog: Arc<FilamentCatalog>,
        chosen: Vec<String>,
        compatible: Arc<HashSet<String>>,
        target: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Пошук: PLA Basic, PETG HF…")));
        let material_select = cx.new(|cx| Dropdown::new(vec![ALL_TYPES.into()], Some(0), cx).searchable("Пошук…", window, cx));
        let vendor_select = cx.new(|cx| Dropdown::new(vec![ALL_VENDORS.into()], Some(0), cx).searchable("Пошук…", window, cx));
        let subs = vec![
            cx.subscribe(&query, |this: &mut Self, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    this.refilter(cx);
                }
            }),
            cx.subscribe(&material_select, |this: &mut Self, _, e: &DropdownEvent, cx| {
                let DropdownEvent::Confirm(value) = e;
                this.material = (value.as_ref() != ALL_TYPES).then(|| value.clone());
                this.refilter(cx);
            }),
            cx.subscribe(&vendor_select, |this: &mut Self, _, e: &DropdownEvent, cx| {
                let DropdownEvent::Confirm(value) = e;
                this.vendor = (value.as_ref() != ALL_VENDORS).then(|| value.clone());
                this.refilter(cx);
            }),
        ];
        let mut this = Self {
            all_printers: compatible.is_empty(),
            only_chosen: false,
            catalog,
            chosen,
            compatible,
            target,
            material: None,
            vendor: None,
            query,
            material_select,
            vendor_select,
            shown: Rc::default(),
            scroll: UniformListScrollHandle::new(),
            height: 420.,
            current: None,
            _subs: subs,
        };
        this.rebuild_filters(cx);
        this.refilter(cx);
        this
    }

    pub fn with_current(mut self, current: CurrentFilament) -> Self {
        self.current = Some(current);
        self
    }

    pub fn chosen(&self) -> &[String] {
        &self.chosen
    }

    /// Яким буде поточний філамент після збереження вибору: (назва, чи це заміна).
    pub fn next_current(&self) -> Option<(String, bool)> {
        let current = self.current.as_ref()?;
        if self.chosen.is_empty() {
            return None;
        }
        match preferred_filament(&current.names, current.default.as_deref(), &current.name, &self.chosen) {
            Some(name) => Some((name, true)),
            None => Some((current.name.clone(), false)),
        }
    }

    pub fn set_height(&mut self, height: f32) {
        self.height = height;
    }

    fn in_pool(&self, key: &str) -> bool {
        self.all_printers || self.compatible.contains(key)
    }

    /// Пункти фільтрів типу й виробника — з філаментів, доступних для поточних принтерів.
    fn rebuild_filters(&mut self, cx: &mut Context<Self>) {
        let mut materials: Vec<(usize, &str)> = Vec::new();
        let mut vendors: Vec<&str> = Vec::new();
        for entry in self.catalog.entries.iter().filter(|e| self.in_pool(&e.key)) {
            if !entry.material.is_empty() {
                match materials.iter_mut().find(|(_, m)| *m == entry.material) {
                    Some((count, _)) => *count += 1,
                    None => materials.push((1, &entry.material)),
                }
            }
            if !vendors.contains(&entry.vendor.as_str()) {
                vendors.push(&entry.vendor);
            }
        }
        // Найпоширеніші типи першими: PLA, PETG, ABS, TPU…
        materials.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        let items = |first: &'static str, rest: Vec<&str>| -> Vec<SharedString> {
            std::iter::once(SharedString::from(first)).chain(rest.into_iter().map(|s| SharedString::from(s.to_owned()))).collect()
        };
        let materials = items(ALL_TYPES, materials.into_iter().map(|(_, m)| m).collect());
        let vendors = items(ALL_VENDORS, vendors);
        for (select, items, value) in [
            (&self.material_select, materials, &mut self.material),
            (&self.vendor_select, vendors, &mut self.vendor),
        ] {
            let index = value.as_ref().and_then(|v| items.iter().position(|i| i == v));
            if index.is_none() {
                *value = None;
            }
            select.update(cx, |s, cx| {
                s.set_items(items, cx);
                s.set_selected_index(Some(index.unwrap_or(0)), cx);
            });
        }
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value().trim().to_lowercase();
        let chosen: HashSet<&str> = self.chosen.iter().map(String::as_str).collect();
        let shown: Vec<usize> = self
            .catalog
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                self.in_pool(&e.key)
                    && (!self.only_chosen || chosen.contains(e.key.as_str()))
                    && self.material.as_ref().is_none_or(|m| e.material == m.as_ref())
                    && self.vendor.as_ref().is_none_or(|v| e.vendor == v.as_ref())
                    && (query.is_empty() || e.key.to_lowercase().contains(&query) || e.vendor.to_lowercase().contains(&query))
            })
            .map(|(i, _)| i)
            .collect();
        self.shown = Rc::new(shown);
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn set_all_printers(&mut self, all: bool, cx: &mut Context<Self>) {
        self.all_printers = all || self.compatible.is_empty();
        self.rebuild_filters(cx);
        self.refilter(cx);
    }

    fn set_only_chosen(&mut self, only: bool, cx: &mut Context<Self>) {
        self.only_chosen = only;
        self.refilter(cx);
    }

    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.catalog.entries.get(index) else { return };
        match self.chosen.iter().position(|k| *k == entry.key) {
            Some(pos) => {
                self.chosen.remove(pos);
            }
            None => self.chosen.push(entry.key.clone()),
        }
        cx.notify();
    }

    /// «Вибрати показані» / «Зняти показані».
    fn set_shown(&mut self, on: bool, cx: &mut Context<Self>) {
        let keys: HashSet<&str> = self.shown.iter().map(|&i| self.catalog.entries[i].key.as_str()).collect();
        if on {
            for &i in self.shown.iter() {
                let key = &self.catalog.entries[i].key;
                if !self.chosen.contains(key) {
                    self.chosen.push(key.clone());
                }
            }
        } else {
            self.chosen.retain(|k| !keys.contains(k.as_str()));
        }
        cx.notify();
    }

    fn render_rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let z = zed();
        let chosen: HashSet<&str> = self.chosen.iter().map(String::as_str).collect();
        range
            .filter_map(|ix| {
                let i = *self.shown.get(ix)?;
                let entry = &self.catalog.entries[i];
                let on = chosen.contains(entry.key.as_str());
                let full: SharedString = entry.key.clone().into();
                Some(
                    div()
                        .id(("filament-row", i))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .h(px(ROW_H))
                        .px(px(8.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(on, |d| d.bg(z.accent_bg))
                        .hover(|s| s.bg(z.element_hover))
                        .child(widgets::checkbox(("filament-check", i), on, false))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .text_color(if on { z.text } else { z.text_muted })
                                .child(entry.key.clone()),
                        )
                        .child(
                            div().w(px(96.)).flex_none().flex().child(
                                div()
                                    .flex_none()
                                    .max_w(px(96.))
                                    .px(px(6.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(z.border_variant)
                                    .text_xs()
                                    .text_color(z.text_muted)
                                    .truncate()
                                    .child(if entry.material.is_empty() { "—".to_owned() } else { entry.material.clone() }),
                            ),
                        )
                        .child(
                            div()
                                .w(px(130.))
                                .flex_none()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(z.text_muted)
                                .child(entry.vendor.clone()),
                        )
                        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(full.clone()).build(window, cx))
                        .on_click(cx.listener(move |p, _, _, cx| p.toggle(i, cx)))
                        .into_any_element(),
                )
            })
            .collect()
    }
}

impl Render for FilamentPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let z = zed();
        let shown = self.shown.len();
        let chosen: HashSet<&str> = self.chosen.iter().map(String::as_str).collect();
        let selected = self.shown.iter().filter(|&&i| chosen.contains(self.catalog.entries[i].key.as_str())).count();
        let total = self.chosen.len();
        let all_printers = self.all_printers;
        let only_chosen = self.only_chosen;
        let can_filter = !self.compatible.is_empty();
        let target = self.target.clone();

        let filters = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().min_w(px(160.)).child(widgets::field(&self.query, Input::new(&self.query), window, cx).h(px(28.))))
            .child(div().w(px(130.)).flex_none().child(self.material_select.clone()))
            .child(div().w(px(160.)).flex_none().child(self.vendor_select.clone()));

        let scope = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .min_w_0()
            .child(
                widgets::checkbox("filament-all-printers", all_printers, !can_filter)
                    .child(tr("Усі принтери"))
                    .when(can_filter, |d| d.on_click(cx.listener(move |p, _, _, cx| p.set_all_printers(!all_printers, cx)))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(z.text_muted)
                    .child(if all_printers {
                        tr("Показано філаменти для всіх принтерів рушія.")
                    } else {
                        crate::tr_format!("Сумісні з: {target}")
                    }),
            )
            .child(
                widgets::checkbox("filament-only-chosen", only_chosen, false)
                    .child(tr("Лише вибрані"))
                    .on_click(cx.listener(move |p, _, _, cx| p.set_only_chosen(!only_chosen, cx))),
            );

        let list = uniform_list("filament-list", shown, cx.processor(Self::render_rows))
            .track_scroll(&self.scroll)
            .size_full();
        let body = if shown == 0 {
            div()
                .p(px(12.))
                .text_sm()
                .text_color(z.text_muted)
                .child(tr("Нічого не знайдено"))
                .into_any_element()
        } else {
            list.into_any_element()
        };

        let summary = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if selected > 0 { z.text } else { z.text_muted })
                    .child(crate::tr_format!("Вибрано {selected} / показано {shown}")),
            )
            .when(total > selected, |d| {
                d.child(div().text_xs().text_color(z.text_muted).child(crate::tr_format!("усього вибрано: {total}")))
            })
            .child(div().flex_1())
            .child(
                ui::ghost_button("filament-select-shown", Some(IconName::ListChecks), "Вибрати показані")
                    .border_1()
                    .border_color(z.border_variant)
                    .on_click(cx.listener(|p, _, _, cx| p.set_shown(true, cx))),
            )
            .child(
                ui::ghost_button("filament-clear-shown", None, "Зняти показані")
                    .text_color(z.text_muted)
                    .on_click(cx.listener(|p, _, _, cx| p.set_shown(false, cx))),
            );

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .w_full()
            .h(px(self.height))
            .child(filters)
            .child(scope)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(z.border_variant)
                    .bg(z.editor)
                    .p(px(4.))
                    .child(body)
                    // Смуга прокрутки віртуального списку: видно, скільки ще нижче.
                    .relative()
                    .vertical_scrollbar(&self.scroll),
            )
            .child(summary)
            .when(total == 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(z.text_muted)
                        .whitespace_normal()
                        .child(tr("Нічого не вибрано — у списку філаменту видно всі сумісні профілі.")),
                )
            })
    }
}

// ---- діалог і фільтрація списку в робочому просторі ----

impl Workspace {
    /// Каталог філаментів поточного сховища: готовий — одразу, інакше будується у фоні.
    pub(crate) fn filament_catalog(&mut self, cx: &mut Context<Self>) -> Option<Arc<FilamentCatalog>> {
        let store = self.presets.clone()?;
        let key = Arc::as_ptr(&store) as usize;
        match &self.filament_catalog {
            Some((k, catalog)) if *k == key => return Some(catalog.clone()),
            _ if self.filament_catalog_for == key => return None,
            _ => {}
        }
        self.filament_catalog_for = key;
        cx.spawn(async move |this, cx| {
            let catalog = cx.background_executor().spawn(async move { Arc::new(store.filament_catalog()) }).await;
            this.update(cx, |this, cx| {
                if this.filament_catalog_for == key {
                    this.filament_catalog = Some((key, catalog));
                    // Майстер чекає на каталог, щоб показати список.
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        None
    }

    /// Профілі філаменту для випадного списку: «Мої філаменти» + поточний і проєктний.
    pub(crate) fn filament_names(&self, machine: &str) -> Vec<SharedString> {
        let Some(store) = &self.presets else { return Vec::new() };
        let presets = store.compatible(slicer::Kind::Filament, machine).into_iter().map(|p| (p.name.clone(), p.is_system())).collect();
        let project = self.project_filament.clone().unwrap_or_default();
        let keep = [self.selection.filament.as_str(), project.as_str()];
        visible_filaments(presets, &self.preferences.my_filaments, &keep).into_iter().map(SharedString::from).collect()
    }

    /// Перебудовує лише список філаменту (вибір і нарізка не чіпаються).
    pub(crate) fn refresh_filament_list(&mut self, cx: &mut Context<Self>) {
        let items = self.filament_names(&self.selection.machine);
        if items.is_empty() {
            return;
        }
        let current = self.selection.filament.clone();
        let index = items.iter().position(|n| n.as_ref() == current).unwrap_or(0);
        self.filament_select.update(cx, |state, cx| {
            state.set_presets(items, cx);
            state.set_selected_index(Some(index), cx);
        });
    }

    /// Заміна для поточного філаменту на принтері `machine`, якщо його немає серед вибраних.
    pub(crate) fn chosen_filament_for(&self, machine: &str, current: &str, default: Option<&str>) -> Option<String> {
        let store = self.presets.as_ref()?;
        let names: Vec<String> = store.compatible(slicer::Kind::Filament, machine).into_iter().map(|p| p.name.clone()).collect();
        preferred_filament(&names, default, current, &self.preferences.my_filaments)
    }

    /// Для кого показувати сумісні філаменти: усі профілі «Моїх принтерів», інакше поточний.
    fn filament_targets(&mut self, cx: &mut Context<Self>) -> (Vec<String>, SharedString) {
        let machine = self.selection.machine.clone();
        if !self.preferences.my_printers.is_empty() {
            let catalog = self.printer_catalog(cx).or_else(|| {
                let store = self.presets.clone()?;
                let catalog = Arc::new(store.printer_catalog());
                self.printer_catalog = Some((Arc::as_ptr(&store) as usize, catalog.clone()));
                Some(catalog)
            });
            if let Some(catalog) = catalog {
                let models: Vec<_> = catalog
                    .models
                    .iter()
                    .filter(|m| self.preferences.my_printers.iter().any(|k| *k == crate::my_printers::PrinterKey::of(m)))
                    .collect();
                if !models.is_empty() {
                    let mut machines: Vec<String> = models.iter().flat_map(|m| m.machines.iter().cloned()).collect();
                    // Поточний профіль може бути з іншої моделі (видно завжди).
                    if !machine.is_empty() && !machines.contains(&machine) {
                        machines.push(machine);
                    }
                    let label = models.iter().map(|m| m.model.as_str()).collect::<Vec<_>>().join(", ");
                    return (machines, label.into());
                }
            }
        }
        let label = machine.clone().into();
        (vec![machine].into_iter().filter(|m| !m.is_empty()).collect(), label)
    }

    /// Компонент вибору для поточного каталогу; `None` — каталог ще будується.
    pub(crate) fn new_filament_picker(
        &mut self,
        chosen: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<FilamentPicker>> {
        let catalog = self.filament_catalog(cx)?;
        let store = self.presets.clone()?;
        let (machines, target) = self.filament_targets(cx);
        let compatible = Arc::new(store.compatible_filament_keys(machines.iter().map(String::as_str)));
        let machine = self.selection.machine.clone();
        let current = CurrentFilament {
            name: self.selection.filament.clone(),
            default: store.defaults_for_machine(&machine).map(|s| s.filament),
            names: store.compatible(slicer::Kind::Filament, &machine).into_iter().map(|p| p.name.clone()).collect(),
        };
        Some(cx.new(|cx| FilamentPicker::new(catalog, chosen, compatible, target, window, cx).with_current(current)))
    }

    /// Діалог «Мої філаменти» (пункт «Вибрати філаменти…» у списку філаменту й налаштування).
    pub(crate) fn open_my_filaments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.presets.is_none() {
            self.toast(ToastKind::Warning, tr("Профілі філаментів беруться з рушія нарізки. Спершу виберіть або встановіть рушій."), cx);
            return;
        }
        if self.filament_catalog(cx).is_none() {
            // Рідко: діалог відкрили, поки каталог ще будується у фоні (~20 мс на OrcaSlicer).
            let Some(store) = self.presets.clone() else { return };
            let catalog = Arc::new(store.filament_catalog());
            self.filament_catalog = Some((Arc::as_ptr(&store) as usize, catalog));
        }
        let chosen = self.preferences.my_filaments.clone();
        let Some(picker) = self.new_filament_picker(chosen, window, cx) else { return };
        self.open_modal(
            Rc::new(move |_, window, cx| {
                let viewport = window.viewport_size();
                let width = (f32::from(viewport.width) - 80.).clamp(520., 760.);
                let height = (f32::from(viewport.height) - 220.).clamp(320., 560.);
                picker.update(cx, |p, _| p.set_height(height));
                let save = picker.clone();
                widgets::modal(
                    "Мої філаменти",
                    width,
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .p(px(12.))
                        .child(
                            div()
                                .max_w(px(width - 24.))
                                .text_sm()
                                .text_color(zed().text_muted)
                                .whitespace_normal()
                                .child(tr("Позначте філаменти, якими друкуєте. У списку філаменту на «Підготовці» лишаться лише вони — у варіанті під поточний принтер. Власні профілі видно завжди.")),
                        )
                        .child(picker.clone()),
                    Some(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                ui::ghost_button("my-filaments-cancel", None, "Скасувати")
                                    .on_click(cx.listener(|ws, _, _, cx| ws.close_modal(cx))),
                            )
                            .child(
                                ui::accent_button("my-filaments-save", IconName::Check, "Зберегти вибір", true)
                                    .on_click(cx.listener(move |ws, _, _, cx| {
                                        let chosen = save.read(cx).chosen().to_vec();
                                        ws.set_my_filaments(chosen, cx);
                                        ws.close_modal(cx);
                                    })),
                            )
                            .into_any_element(),
                    ),
                )
            }),
            window,
            cx,
        );
    }

    /// Новий перелік «Мої філаменти»: зберегти й оновити список філаменту.
    pub(crate) fn set_my_filaments(&mut self, chosen: Vec<String>, cx: &mut Context<Self>) {
        if self.preferences.my_filaments != chosen {
            self.preferences.my_filaments = chosen;
            self.save_preferences(cx);
        }
        self.refresh_filament_list(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn presets() -> Vec<(String, bool)> {
        [
            ("Bambu PETG HF @BBL A1", true),
            ("Bambu PLA Basic @BBL A1", true),
            ("Generic PLA @BBL A1", true),
            ("My silk PLA", false),
        ]
        .map(|(n, s)| (n.to_owned(), s))
        .to_vec()
    }

    fn names(list: &[(String, bool)]) -> Vec<String> {
        list.iter().map(|(n, _)| n.clone()).collect()
    }

    #[test]
    fn empty_choice_shows_everything() {
        assert_eq!(visible_filaments(presets(), &[], &[]), names(&presets()));
    }

    #[test]
    fn choice_survives_printer_change() {
        let chosen = ["Bambu PLA Basic".to_owned()];
        // Ті самі ключі, інший принтер: видно варіант під X1C.
        let x1c = vec![
            ("Bambu PLA Basic @BBL X1C".to_owned(), true),
            ("Bambu PLA Basic @BBL X1C 0.2 nozzle".to_owned(), true),
            ("Generic PLA @BBL X1C".to_owned(), true),
        ];
        assert_eq!(visible_filaments(presets(), &chosen, &[]), ["Bambu PLA Basic @BBL A1", "My silk PLA"]);
        assert_eq!(visible_filaments(x1c, &chosen, &[]), ["Bambu PLA Basic @BBL X1C", "Bambu PLA Basic @BBL X1C 0.2 nozzle"]);
    }

    #[test]
    fn current_and_project_filaments_stay_visible() {
        let chosen = ["Bambu PLA Basic".to_owned()];
        let shown = visible_filaments(presets(), &chosen, &["Generic PLA @BBL A1", "Bambu PETG HF @BBL A1", ""]);
        assert_eq!(shown, names(&presets()));
    }

    #[test]
    fn incompatible_choice_is_not_added() {
        // Вибрано лише те, чого немає для цього принтера: лишаються власні й поточний.
        let chosen = ["Bambu PLA Silk".to_owned()];
        assert_eq!(visible_filaments(presets(), &chosen, &["Generic PLA @BBL A1"]), ["Generic PLA @BBL A1", "My silk PLA"]);
    }

    #[test]
    fn replacement_prefers_printer_default_then_alphabet() {
        let list = names(&presets());
        let chosen = ["Generic PLA".to_owned(), "Bambu PETG HF".to_owned()];
        // Поточний вибраний — без заміни.
        assert_eq!(preferred_filament(&list, None, "Generic PLA @BBL A1", &chosen), None);
        // Типовий для принтера вибрано — він.
        assert_eq!(
            preferred_filament(&list, Some("Generic PLA @BBL A1"), "Bambu PLA Basic @BBL A1", &chosen).as_deref(),
            Some("Generic PLA @BBL A1")
        );
        // Інакше перший за абеткою, а не за порядком вибору.
        assert_eq!(
            preferred_filament(&list, Some("Bambu PLA Basic @BBL A1"), "Bambu PLA Basic @BBL A1", &chosen).as_deref(),
            Some("Bambu PETG HF @BBL A1")
        );
        assert_eq!(preferred_filament(&list, None, "x", &[]), None);
        assert_eq!(preferred_filament(&list, None, "x", &["Absent".to_owned()]), None);
    }
}
