//! Preview «Фото»: реалістичний вигляд надрукованого виробу (docs/PHOTO-MODE.md).
//!
//! Стан режиму — матеріали слотів філаменту (автовибір із профілю + правки користувача),
//! сцена, підтримки — живе в `Preview` і переживає вимкнення режиму. GPU-частина (буфер
//! траєкторії «Фото», запечене IBL, тіні) існує лише, поки режим увімкнено.

use std::path::PathBuf;

use gpui::{Context, Entity, Hsla, SharedString, Subscription, Window, div, prelude::*, px};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use viewer::{MaterialTable, PhotoMaterial, PhotoSettings, Stage, SupportView, ToolpathGpuExt as _};

use crate::{
    filament_color::Picker,
    jobs::{JobKind, JobTarget},
    theme::zed,
    ui::{self, IconName},
    widgets::{Dropdown, DropdownEvent},
    workspace::Workspace,
};

/// Найдовша сторона збереженого зображення, px.
const EXPORT_LONG_SIDE: f32 = 3840.0;

/// Колір філаменту, про який не знає ні G-code, ні проєкт, sRGB.
pub(crate) const UNKNOWN_COLOUR: [f32; 3] = [0.85, 0.85, 0.85];

/// Другий колір двоколірної нитки: звідки його брати. Явний стан замість вгадування за
/// RGB, чи був колір запропонований перемикачем чи вибраний вручну: запропонований має
/// йти за основним кольором, вибраний — лишатися.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Color2 {
    /// Як у профілю G-code (`filament_multi_colour`); однобарвний, якщо профіль його не знає.
    Profile,
    /// «Два кольори» вимкнено: однобарвна нитка.
    Off,
    /// Пара від чинного основного кольору (`suggested_color2`): перераховується сама,
    /// коли основний колір змінюється.
    Auto,
    /// Вибраний вручну («Другий колір»).
    Picked([f32; 3]),
}

/// Матеріал одного слота філаменту.
#[derive(Clone, Debug, PartialEq)]
pub struct SlotMaterial {
    /// `filament_type` і назва профілю з G-code (для підпису й автовибору).
    pub kind: String,
    pub name: String,
    /// Колір філаменту слота, sRGB. «Фото» його лише показує: живе він у слоті
    /// (`filament_color`), сюди його ставить `PhotoState::set_colours`.
    pub color: [f32; 3],
    /// Другий колір двоколірної нитки з профілю (`filament_multi_colour`), sRGB.
    pub profile_color2: Option<[f32; 3]>,
    /// Пресет, визначений за профілем.
    pub auto: usize,
    pub preset: usize,
    /// Правки користувача; `None` — як у пресету й профілю.
    pub roughness: Option<f32>,
    pub gloss: Option<f32>,
    /// «Прозорість» прозорого пресету (`PhotoMaterial::clarity`).
    pub clarity: Option<f32>,
    /// Другий колір двоколірної нитки: стан «Два кольори» (`Color2`).
    pub color2: Color2,
}

impl SlotMaterial {
    fn from_slot(table: &MaterialTable, slot: &gcode::FilamentSlot) -> Self {
        let auto = table.select(&slot.kind, &slot.name);
        Self {
            kind: slot.kind.clone(),
            name: slot.name.clone(),
            color: slot.colour.unwrap_or(UNKNOWN_COLOUR),
            profile_color2: slot.colour2,
            auto,
            preset: auto,
            roughness: None,
            gloss: None,
            clarity: None,
            color2: Color2::Profile,
        }
    }

    /// Параметри для шейдера: пресет + колір + правки. «Блиск» — сила відблиску (specular).
    pub fn resolve(&self, table: &MaterialTable) -> PhotoMaterial {
        let mut m = table.resolve(self.preset, self.color);
        if let Some(r) = self.roughness {
            m.roughness = r;
        }
        if let Some(g) = self.gloss {
            m.specular = g;
        }
        if let Some(c) = self.clarity {
            m.clarity = c;
        }
        // «Авто»-пара йде за чинним основним кольором — тим самим, що бачить панель,
        // вже після таблиці (Silk Copper `#5E4B3C` → `#C06A34` у `catalog_fix`), тому
        // рахується тут, а не зберігається числом.
        m.color2 = match self.color2 {
            Color2::Profile => self.profile_color2,
            Color2::Off => None,
            Color2::Auto => Some(suggested_color2(m.color)),
            Color2::Picked(c) => Some(c),
        };
        m
    }

    /// Увімкнені «Два кольори» без ручного вибору: пара з профілю, якщо він її знає, інакше
    /// дібрана до основного кольору.
    fn default_color2(&self) -> Color2 {
        if self.profile_color2.is_some() { Color2::Profile } else { Color2::Auto }
    }

    fn reset(&mut self) {
        self.preset = self.auto;
        self.roughness = None;
        self.gloss = None;
        self.clarity = None;
        self.color2 = Color2::Profile;
    }
}

/// Слоти з конфігу G-code; без нього — один слот із типовим пресетом.
pub fn slots_of(table: &MaterialTable, toolpath: &gcode::Toolpath) -> Vec<SlotMaterial> {
    let slots = gcode::filament_slots(toolpath);
    if slots.is_empty() {
        return vec![SlotMaterial::from_slot(table, &gcode::FilamentSlot::default())];
    }
    slots.iter().map(|s| SlotMaterial::from_slot(table, s)).collect()
}

/// Слоти, якими друкується траєкторія (інструменти екструзії), за зростанням.
pub fn used_slots(toolpath: &gcode::Toolpath) -> Vec<usize> {
    let mut used = [false; 256];
    for s in toolpath.segments.iter().filter(|s| s.is_extrusion) {
        used[usize::from(s.tool)] = true;
    }
    (0..used.len()).filter(|&i| used[i]).collect()
}

/// Слот, який панель показує першим: перший, яким справді друкується пластина. Інакше
/// правка кольору могла йти в слот, якого на пластині немає (проєкт з кількома філаментами,
/// пластина друкується другим) — і модель не змінювалась.
pub fn initial_slot(used: &[usize], slots: usize) -> usize {
    used.iter().copied().find(|&i| i < slots).unwrap_or(0)
}

/// Що з «Фото» переживає заміну прев’ю (інша пластина, нова нарізка): правки матеріалів
/// слотів, сцена, підтримки, переміщення.
#[derive(Clone, Debug)]
pub struct PhotoMemory {
    pub slots: Vec<SlotMaterial>,
    pub supports: SupportView,
    pub stage: Stage,
    pub travel: bool,
    /// Увімкнути «Фото» знову, щойно з’явиться прев’ю (перемикання пластини).
    pub resume: bool,
}

impl PhotoMemory {
    /// Переносить правки на слоти нової траєкторії: лише той самий філамент (тип і профіль)
    /// у тому самому слоті. Основного кольору серед них немає — він один на філамент. Другий
    /// колір — явний стан (`Color2`): «авто»-пара завжди йде за чинним кольором у `resolve`,
    /// вибраний вручну — лишається, тож у `apply` його перераховувати нічого.
    /// Профіль без назви (`filament_type`/`filament_settings_id` немає) у будь-яких двох
    /// файлах однаковий — такий розпізнаємо ще й за кольором.
    pub fn apply(&self, slots: &mut [SlotMaterial]) {
        for (slot, old) in slots.iter_mut().zip(&self.slots) {
            if (&slot.kind, &slot.name) != (&old.kind, &old.name) {
                continue;
            }
            if slot.name.is_empty() && slot.color != old.color {
                continue;
            }
            slot.preset = old.preset;
            slot.roughness = old.roughness;
            slot.gloss = old.gloss;
            slot.clarity = old.clarity;
            slot.color2 = old.color2;
        }
    }
}

const SCENES: [&str; 2] = ["Стіл пластини", "Нейтральна підлога"];
const SUPPORTS: [&str; 3] = ["Як модель", "Приглушено", "Сховати"];

pub struct PhotoState {
    /// Режим увімкнено (вигляд «Фото» замість «Шари»).
    pub on: bool,
    /// Траєкторія «Фото» на GPU; `None`, доки будується або режим вимкнено.
    pub built: Option<viewer::BuiltToolpath>,
    table: MaterialTable,
    pub slots: Vec<SlotMaterial>,
    /// Слот, який редагує панель.
    pub slot: usize,
    pub supports: SupportView,
    pub stage: Stage,
    pub travel: bool,
    slot_picker: Entity<Dropdown>,
    preset_picker: Entity<Dropdown>,
    scene_picker: Entity<Dropdown>,
    support_picker: Entity<Dropdown>,
    roughness: Entity<SliderState>,
    gloss: Entity<SliderState>,
    clarity: Entity<SliderState>,
    _subscriptions: Vec<Subscription>,
}

impl PhotoState {
    pub fn settings(&self) -> PhotoSettings {
        PhotoSettings {
            materials: self.slots.iter().map(|s| s.resolve(&self.table)).collect(),
            supports: self.supports,
            stage: self.stage,
            travel: self.travel,
            ..Default::default()
        }
    }

    /// Чинні кольори слотів (`Workspace::preview_filaments`).
    pub(crate) fn set_colours(&mut self, colours: &[[f32; 3]]) {
        for (slot, colour) in self.slots.iter_mut().zip(colours) {
            slot.color = *colour;
        }
    }

    /// Другий колір слота, який малюється зараз.
    pub(crate) fn second_colour(&self, slot: usize) -> Option<[f32; 3]> {
        self.slots.get(slot)?.resolve(&self.table).color2
    }

    /// Другий колір, який був би без ручного вибору, і чи вибрано його вручну.
    pub(crate) fn second_default(&self, slot: usize) -> Option<([f32; 3], bool)> {
        let slot = self.slots.get(slot)?;
        let auto = SlotMaterial { color2: slot.default_color2(), ..slot.clone() };
        Some((auto.resolve(&self.table).color2?, matches!(slot.color2, Color2::Picked(_))))
    }

    fn current(&self) -> Option<&SlotMaterial> {
        self.slots.get(self.slot)
    }

    pub fn memory(&self, resume: bool) -> PhotoMemory {
        PhotoMemory {
            slots: self.slots.clone(),
            supports: self.supports,
            stage: self.stage,
            travel: self.travel,
            resume: resume && self.on,
        }
    }
}

fn to_hsla([r, g, b]: [f32; 3]) -> Hsla {
    gpui::Rgba { r, g, b, a: 1.0 }.into()
}

/// Крок світлоти «авто»-пари в HSL: темний основний — світліший другий, світлий — темніший.
/// Без нього пара різниться лише відтінком: на темній сцені темний другий колір у тіні
/// ключового світла майже чорний і зливається з основним. 0.28 HSL-L — ≈ двічі більша
/// яскравість (sRGB) між половинами пари на освітленій грані.
const DUAL_PAIR_L_STEP: f32 = 0.28;
/// Другий колір до ахроматичного основного (чорний, білий, сірий): зсув відтінку нічого не
/// дає, пара — насичений червоний (типове дублювання чорного й білого).
const DUAL_PAIR_SAT: f32 = 0.85;
/// Основний колір з насиченістю нижче цієї — ахроматичний: його відтінок чисельно випадковий.
const DUAL_PAIR_ACHROMATIC: f32 = 0.12;

/// Другий колір, який пропонує перемикач «Два кольори», коли профіль його не знає:
/// відтінок, зсунутий на 60° (синій → пурпуровий, червоний → жовтий — типові пари Dual
/// Silk), плюс мінімальний контраст світлоти — темний основний дає світліший другий,
/// світлий — темніший. Ахроматичний основний дає насичений червоний.
fn suggested_color2(color: [f32; 3]) -> [f32; 3] {
    let mut c = to_hsla(color);
    if c.s < DUAL_PAIR_ACHROMATIC {
        c.h = 0.0;
        c.s = DUAL_PAIR_SAT;
    } else {
        c.h = (c.h + 1.0 / 6.0).fract();
    }
    c.l = if c.l < 0.5 { c.l + DUAL_PAIR_L_STEP } else { c.l - DUAL_PAIR_L_STEP };
    from_hsla(c)
}

fn from_hsla(c: Hsla) -> [f32; 3] {
    let rgb = c.to_rgb();
    [rgb.r, rgb.g, rgb.b]
}

fn slot_label(i: usize, slot: &SlotMaterial, used: bool) -> SharedString {
    let name = slot
        .name
        .split('@')
        .next()
        .unwrap_or("")
        .trim()
        .to_owned();
    let name = if name.is_empty() { slot.kind.clone() } else { name };
    let label = if name.is_empty() {
        crate::tr_format!("Філамент {}", i + 1)
    } else {
        format!("{} · {name}", i + 1)
    };
    if used {
        label.into()
    } else {
        crate::tr_format!("{label} — не на цій пластині").into()
    }
}

impl Workspace {
    /// Вигляд Preview: `true` — «Фото», `false` — «Шари».
    pub fn set_photo_mode(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if on {
            self.enter_photo(None, window, cx);
        } else {
            self.leave_photo(cx);
        }
    }

    fn leave_photo(&mut self, cx: &mut Context<Self>) {
        if !self.preview.as_ref().is_some_and(|p| p.photo_on()) {
            return;
        }
        self.stop_playback();
        self.close_colour_popover(cx);
        let Some(preview) = &mut self.preview else { return };
        if let Some(photo) = &mut preview.photo {
            photo.on = false;
            // Буфер «Фото» й ресурси рендерера звільняються: звичайний Preview — як був.
            photo.built = None;
        }
        self.renderer.set_photo(None);
        self.renderer.set_toolpath(&preview.built.gpu);
        self.apply_preview_view(cx);
        cx.notify();
    }

    /// Вмикає «Фото»; `ready` — буфер, уже зібраний разом із прев’ю, інакше він збирається у фоні.
    pub(crate) fn enter_photo(&mut self, ready: Option<viewer::BuiltToolpath>, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview.as_ref().is_none_or(|p| p.photo_on() || p.contours) {
            return;
        }
        self.stop_playback();
        self.close_colour_popover(cx);
        let Some(preview) = &self.preview else {
            return;
        };
        if preview.photo.is_none() {
            let memory = self.photo_memory.take();
            let toolpath = preview.toolpath.clone();
            let colours = preview.options.filaments.clone();
            let state = new_state(&toolpath, &colours, memory.as_ref(), window, cx);
            if let Some(preview) = &mut self.preview {
                preview.photo = Some(state);
            }
        }
        if let Some(photo) = self.preview.as_mut().and_then(|p| p.photo.as_mut()) {
            photo.on = true;
            photo.built = ready;
        }
        if self.preview.as_ref().and_then(|p| p.photo.as_ref()).is_some_and(|p| p.built.is_some()) {
            self.sync_photo(cx);
        } else {
            self.build_photo_toolpath(cx);
        }
        cx.notify();
    }

    /// Запам’ятовує «Фото» прев’ю, яке зараз зміниться; `resume` — увімкнути режим знову
    /// на новому прев’ю (перемикання пластини).
    pub fn remember_photo(&mut self, resume: bool) {
        if let Some(photo) = self.preview.as_ref().and_then(|p| p.photo.as_ref()) {
            self.photo_memory = Some(photo.memory(resume));
        }
    }

    /// Прибирає «Фото» зі сцени. Якщо режим зараз увімкнеться знову на іншій пластині, студія
    /// лишається напоготові, інакше її ресурси звільняються.
    pub(crate) fn rest_photo(&mut self) {
        let back = self.page == crate::workspace::Page::Preview && self.photo_memory.as_ref().is_some_and(|m| m.resume);
        if back {
            self.renderer.park_photo();
        } else {
            self.renderer.set_photo(None);
        }
    }

    /// Буфер «Фото» будується у фоні; до готовності в’юпорт показує звичайні шари.
    fn build_photo_toolpath(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = &self.preview else { return };
        let toolpath = preview.toolpath.clone();
        let device = self.renderer.device().clone();
        let data = toolpath.clone();
        self.spawn_job(
            JobKind::ToolpathBuild,
            JobTarget::any(),
            move || {
                let _s = paths::profile::Span::new("preview::build_photo");
                data.build_photo(&device)
            },
            move |this, built, _, cx| {
                let Some(preview) = &mut this.preview else { return };
                if !std::sync::Arc::ptr_eq(&preview.toolpath, &toolpath) {
                    return;
                }
                let Some(photo) = &mut preview.photo else { return };
                if !photo.on {
                    return;
                }
                photo.built = Some(built);
                this.sync_photo(cx);
            },
            cx,
        );
    }

    /// Передає рендереру траєкторію й налаштування «Фото» (якщо режим увімкнено й готовий).
    pub fn sync_photo(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = &self.preview else { return };
        let Some(photo) = preview.photo.as_ref().filter(|p| p.on) else {
            return;
        };
        let Some(built) = &photo.built else { return };
        if self.page != crate::workspace::Page::Preview {
            return;
        }
        self.renderer.set_toolpath(&built.gpu);
        self.renderer.set_photo(Some(photo.settings()));
        self.apply_preview_view(cx);
        cx.notify();
    }

    /// Оновлює поля панелі (повзунки, пресет) під вибраний слот.
    fn refresh_photo_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(photo) = self.preview.as_ref().and_then(|p| p.photo.as_ref()) else {
            return;
        };
        let Some(slot) = photo.current() else { return };
        let m = slot.resolve(&photo.table);
        let (preset, roughness, gloss, clarity) = (slot.preset, m.roughness, m.specular, m.clarity);
        let (preset_picker, rough_state, gloss_state, clarity_state) = (
            photo.preset_picker.clone(),
            photo.roughness.clone(),
            photo.gloss.clone(),
            photo.clarity.clone(),
        );
        preset_picker.update(cx, |d, cx| d.set_selected_index(Some(preset), cx));
        rough_state.update(cx, |s, cx| s.set_value(roughness, window, cx));
        gloss_state.update(cx, |s, cx| s.set_value(gloss, window, cx));
        clarity_state.update(cx, |s, cx| s.set_value(clarity, window, cx));
    }

    pub(crate) fn set_photo_second(&mut self, slot: usize, color2: Color2, cx: &mut Context<Self>) {
        if let Some(slot) = self.photo_slot_mut(slot) {
            slot.color2 = color2;
        }
        self.sync_photo(cx);
    }

    pub(crate) fn reset_photo_second(&mut self, slot: usize, cx: &mut Context<Self>) {
        if let Some(slot) = self.photo_slot_mut(slot) {
            slot.color2 = slot.default_color2();
        }
        self.sync_photo(cx);
    }

    fn photo_slot_mut(&mut self, slot: usize) -> Option<&mut SlotMaterial> {
        self.preview.as_mut()?.photo.as_mut()?.slots.get_mut(slot)
    }

    fn edit_photo_slot(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut SlotMaterial)) {
        let Some(photo) = self.preview.as_mut().and_then(|p| p.photo.as_mut()) else {
            return;
        };
        let index = photo.slot;
        if let Some(slot) = photo.slots.get_mut(index) {
            edit(slot);
        }
        self.sync_photo(cx);
    }

    /// «Зберегти зображення…»: PNG поза екраном, найдовша сторона 3840 px, пропорції в’юпорта.
    pub fn prompt_save_photo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.renderer.photo_active() {
            self.toast(crate::widgets::ToastKind::Warning, "Режим «Фото» ще готується", cx);
            return;
        }
        let dir = self
            .path
            .as_ref()
            .and_then(|p| p.parent())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.library_dir.clone());
        let stem = self
            .path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().trim_end_matches(".gcode").to_owned())
            .unwrap_or_else(|| "slicenv".into());
        let name = format!("{stem}-photo.png");
        // Знімається показана сцена: вона має лишитися тією самою.
        let shown = self.job_target().active_plate();
        let target = crate::file_menu::prompt_save(
            window,
            "Експорт зображення",
            &dir,
            &name,
            &[crate::save_flow::SaveType::Image],
        );
        cx.spawn_in(window, async move |this, cx| {
            let Some((target, _)) = target.await else {
                return;
            };
            this.update(cx, |this, cx| {
                use crate::widgets::ToastKind;
                if !shown.is_current(this) || !this.renderer.photo_active() {
                    this.toast(
                        ToastKind::Warning,
                        crate::i18n::tr("Відкрито іншу пластину або проєкт. Зображення не збережено"),
                        cx,
                    );
                    return;
                }
                let (w, h) = this
                    .viewport_bounds
                    .map(|b| (f32::from(b.size.width), f32::from(b.size.height)))
                    .filter(|(w, h)| *w > 1.0 && *h > 1.0)
                    .unwrap_or((16.0, 10.0));
                let k = EXPORT_LONG_SIDE / w.max(h);
                let (w, h) = ((w * k).round() as u32, (h * k).round() as u32);
                let camera = this.camera.clone();
                let result = this
                    .renderer
                    .render_photo_png(w, h, &camera)
                    .and_then(|png| Ok(std::fs::write(&target, png)?));
                this.dirty = true;
                match result {
                    Ok(()) => this.toast(
                        ToastKind::Success,
                        crate::tr_format!("Збережено {}", crate::shorten_home(&target)),
                        cx,
                    ),
                    Err(err) => this.toast(
                        ToastKind::Error,
                        crate::tr_format!("Зображення не збережено: {err:#}"),
                        cx,
                    ),
                }
            })
            .ok();
        })
        .detach();
    }
}

/// Стан режиму з віджетами панелі; матеріали — з конфігу G-code.
fn new_state(
    toolpath: &gcode::Toolpath,
    colours: &[[f32; 3]],
    memory: Option<&PhotoMemory>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> PhotoState {
    let table = MaterialTable::builtin();
    let mut slots = slots_of(&table, toolpath);
    for (slot, colour) in slots.iter_mut().zip(colours) {
        slot.color = *colour;
    }
    if let Some(memory) = memory {
        memory.apply(&mut slots);
    }
    let used = used_slots(toolpath);
    let slot = initial_slot(&used, slots.len());
    let first = slots[slot].resolve(&table);
    let slot_picker = cx.new(|cx| {
        Dropdown::new(
            slots
                .iter()
                .enumerate()
                .map(|(i, s)| slot_label(i, s, used.is_empty() || used.contains(&i)))
                .collect(),
            Some(slot),
            cx,
        )
    });
    let preset_picker = cx.new(|cx| {
        Dropdown::new(
            table.presets.iter().map(|p| SharedString::from(p.label.clone())).collect(),
            Some(slots[slot].preset),
            cx,
        )
    });
    let stage = memory.map_or(Stage::Bed, |m| m.stage);
    // «Фото» показує готову деталь, а підтримки з неї знімають.
    let supports = memory.map_or(SupportView::Hidden, |m| m.supports);
    let scene = usize::from(stage == Stage::Floor);
    let support = match supports {
        SupportView::Shown => 0,
        SupportView::Dimmed => 1,
        SupportView::Hidden => 2,
    };
    let scene_picker = cx.new(|cx| Dropdown::new(SCENES.map(SharedString::from).to_vec(), Some(scene), cx));
    let support_picker = cx.new(|cx| Dropdown::new(SUPPORTS.map(SharedString::from).to_vec(), Some(support), cx));
    let slider = |value: f32| SliderState::new().min(0.0).max(1.0).step(0.01).default_value(value);
    let roughness = cx.new(|_| slider(first.roughness));
    let gloss = cx.new(|_| slider(first.specular));
    let clarity = cx.new(|_| slider(first.clarity));

    let subscriptions = vec![
        cx.subscribe_in(&slot_picker, window, |this, picker, _: &DropdownEvent, window, cx| {
            let index = picker.read(cx).selected_index().unwrap_or(0);
            if let Some(photo) = this.preview.as_mut().and_then(|p| p.photo.as_mut()) {
                photo.slot = index.min(photo.slots.len().saturating_sub(1));
            }
            // Вибирач був для попереднього філаменту.
            this.close_colour_popover(cx);
            this.refresh_photo_controls(window, cx);
            cx.notify();
        }),
        cx.subscribe_in(&preset_picker, window, |this, picker, _: &DropdownEvent, window, cx| {
            let Some(index) = picker.read(cx).selected_index() else { return };
            // Новий пресет — зі своєю шорсткістю, блиском і прозорістю; колір лишається.
            this.edit_photo_slot(cx, |s| {
                s.preset = index;
                s.roughness = None;
                s.gloss = None;
                s.clarity = None;
            });
            this.refresh_photo_controls(window, cx);
        }),
        cx.subscribe_in(&scene_picker, window, |this, picker, _: &DropdownEvent, _, cx| {
            let index = picker.read(cx).selected_index().unwrap_or(0);
            if let Some(photo) = this.preview.as_mut().and_then(|p| p.photo.as_mut()) {
                photo.stage = if index == 1 { Stage::Floor } else { Stage::Bed };
            }
            this.sync_photo(cx);
        }),
        cx.subscribe_in(&support_picker, window, |this, picker, _: &DropdownEvent, _, cx| {
            let index = picker.read(cx).selected_index().unwrap_or(1);
            if let Some(photo) = this.preview.as_mut().and_then(|p| p.photo.as_mut()) {
                photo.supports = match index {
                    0 => SupportView::Shown,
                    2 => SupportView::Hidden,
                    _ => SupportView::Dimmed,
                };
            }
            this.sync_photo(cx);
        }),
        cx.subscribe_in(&roughness, window, |this, _, event: &SliderEvent, _, cx| {
            let (SliderEvent::Change(v) | SliderEvent::Release(v)) = event;
            let v = v.end();
            this.edit_photo_slot(cx, |s| s.roughness = Some(v));
        }),
        cx.subscribe_in(&gloss, window, |this, _, event: &SliderEvent, _, cx| {
            let (SliderEvent::Change(v) | SliderEvent::Release(v)) = event;
            let v = v.end();
            this.edit_photo_slot(cx, |s| s.gloss = Some(v));
        }),
        cx.subscribe_in(&clarity, window, |this, _, event: &SliderEvent, _, cx| {
            let (SliderEvent::Change(v) | SliderEvent::Release(v)) = event;
            let v = v.end();
            this.edit_photo_slot(cx, |s| s.clarity = Some(v));
        }),
    ];
    PhotoState {
        on: false,
        built: None,
        table,
        slots,
        slot,
        supports,
        stage,
        travel: memory.is_some_and(|m| m.travel),
        slot_picker,
        preset_picker,
        scene_picker,
        support_picker,
        roughness,
        gloss,
        clarity,
        _subscriptions: subscriptions,
    }
}

/// Перемикач вигляду в тулбарі Preview: «Шари / Фото»; без `labels` — лише іконки з підказками.
/// Власної рамки не має: край смуги, у якій він лежить, уже є, друга поруч — зайвий контур.
pub fn mode_switch(ws: &Workspace, labels: bool, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let z = zed();
    let on = ws
        .preview
        .as_ref()
        .and_then(|p| p.photo.as_ref())
        .is_some_and(|p| p.on);
    // Попередні шари — не те, що надрукується: фотографувати ще нічого.
    let unsliced = ws.preview.as_ref().is_some_and(|p| p.contours);
    let segment = |id: &'static str, icon: IconName, label: &'static str, active: bool, photo: bool| {
        let blocked = photo && unsliced;
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(4.))
            .h(px(22.))
            .px(px(8.))
            .rounded(px(4.))
            .text_sm()
            .text_color(if blocked { z.text_placeholder } else if active { z.text } else { z.text_muted })
            .when(!blocked, |d| d.cursor_pointer())
            .when(active, |d| d.bg(z.element_selected))
            .when(!active && !blocked, |d| d.hover(|s| s.bg(z.element_hover)))
            .child(gpui_component::Icon::new(icon).size(px(14.)))
            .aria_label(crate::i18n::tr(label))
            .map(|d| {
                let d = if labels { d.child(crate::i18n::tr(label)) } else { d };
                let tip = if blocked { "Режим «Фото» стане доступним після нарізки." } else { label };
                d.when(!labels || blocked, |d| {
                    d.tooltip(move |window, cx| crate::ui::Tooltip::new(crate::i18n::tr(tip)).build(window, cx))
                })
            })
            .on_click(cx.listener(move |this, _, window, cx| this.set_photo_mode(photo, window, cx)))
    };
    div()
        .flex()
        .items_center()
        .gap(px(2.))
        .child(segment("preview-mode-layers", IconName::Layers, "Шари", !on, false))
        .child(segment("preview-mode-photo", IconName::Camera, "Фото", on, true))
        .into_any_element()
}

fn slider_row(label: &str, state: &Entity<SliderState>, cx: &gpui::App) -> gpui::Div {
    let value = state.read(cx).value().end();
    ui::prop_row(
        label.to_owned(),
        div()
            .flex()
            .flex_1()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().child(Slider::new(state)))
            .child(
                div()
                    .w(px(32.))
                    .text_xs()
                    .font_family(crate::theme::MONO_FONT)
                    .text_color(zed().text_muted)
                    .child(crate::i18n::decimal(&format!("{value:.2}"))),
            ),
    )
}

/// Права панель у режимі «Фото»: матеріал, сцена, збереження.
pub fn panel(ws: &Workspace, cx: &mut Context<Workspace>) -> Vec<gpui::AnyElement> {
    let z = zed();
    let Some(photo) = ws.preview.as_ref().and_then(|p| p.photo.as_ref()) else {
        return Vec::new();
    };
    let mut rows: Vec<gpui::AnyElement> = Vec::new();
    rows.push(
        div()
            .px(px(10.))
            .pt(px(8.))
            .pb(px(2.))
            .text_xs()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(z.text_muted)
            .child(crate::i18n::tr("Матеріал"))
            .into_any_element(),
    );
    if photo.slots.len() > 1 {
        rows.push(ui::prop_row("Філамент", photo.slot_picker.clone()).into_any_element());
    }
    if let Some(slot) = photo.current() {
        let profile = if slot.name.is_empty() { slot.kind.clone() } else { slot.name.clone() };
        if !profile.is_empty() {
            rows.push(
                div()
                    .px(px(10.))
                    .text_xs()
                    .text_color(z.text_placeholder)
                    .truncate()
                    .child(crate::tr_format!("Профіль: {profile}"))
                    .into_any_element(),
            );
        }
    }
    rows.push(ui::prop_row("Пресет", photo.preset_picker.clone()).into_any_element());
    let colour = crate::filament_color::colour_field(ws, Picker::Photo(photo.slot), cx);
    rows.push(ui::prop_row("Колір", colour).into_any_element());
    // Двоколірна нитка (Dual / Multi-Color Silk): колір стінки — від того, куди вона дивиться.
    // Перемикач — для пресетів, що знають другий колір, і для будь-якого слота, де він уже є.
    if let Some(slot) = photo.current() {
        let m = slot.resolve(&photo.table);
        let dual = m.color2.is_some() && !m.is_transparent();
        if dual || (photo.table.presets[slot.preset].dual_color && !m.is_transparent()) {
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(32.))
                    .px(px(10.))
                    .child(div().text_sm().child(crate::i18n::tr("Два кольори")))
                    .child(crate::widgets::switch("photo-dual", dual).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.close_colour_popover(cx);
                            this.edit_photo_slot(cx, |s| {
                                s.color2 = if dual { Color2::Off } else { s.default_color2() };
                            });
                        },
                    )))
                    .into_any_element(),
            );
            if dual {
                let colour = crate::filament_color::colour_field(ws, Picker::PhotoSecond(photo.slot), cx);
                rows.push(ui::prop_row("Другий колір", colour).into_any_element());
            }
        }
    }
    rows.push(slider_row("Шорсткість", &photo.roughness, cx).into_any_element());
    rows.push(slider_row("Блиск", &photo.gloss, cx).into_any_element());
    // Лише прозорим: частка чіткого зображення крізь стінку (0 — матове скло, 1 — скло).
    if photo.current().is_some_and(|s| s.resolve(&photo.table).is_transparent()) {
        rows.push(slider_row("Прозорість", &photo.clarity, cx).into_any_element());
    }
    let edited = photo.current().is_some_and(|s| {
        s.preset != s.auto
            || s.roughness.is_some()
            || s.gloss.is_some()
            || s.clarity.is_some()
            || !matches!(s.color2, Color2::Profile)
    });
    rows.push(
        ui::ghost_button("photo-reset", Some(IconName::Undo), "Скинути до профілю")
            .mx(px(4.))
            .when(!edited, |d| d.opacity(0.5))
            .on_click(cx.listener(|this, _, window, cx| {
                this.edit_photo_slot(cx, SlotMaterial::reset);
                this.refresh_photo_controls(window, cx);
            }))
            .into_any_element(),
    );
    rows.push(ui::divider().mt(px(6.)).into_any_element());
    rows.push(ui::prop_row("Сцена", photo.scene_picker.clone()).into_any_element());
    rows.push(ui::prop_row("Підтримки", photo.support_picker.clone()).into_any_element());
    let travel = photo.travel;
    rows.push(
        div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(32.))
            .px(px(10.))
            .child(div().text_sm().child(crate::i18n::tr("Холостий хід")))
            .child(crate::widgets::switch("photo-travel", travel).on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(photo) = this.preview.as_mut().and_then(|p| p.photo.as_mut()) {
                        photo.travel = !travel;
                    }
                    this.sync_photo(cx);
                },
            )))
            .into_any_element(),
    );
    if photo.built.is_none() {
        rows.push(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .text_xs()
                .text_color(z.text_muted)
                .child(ui::spinner("photo-building"))
                .child(crate::i18n::tr("Готую валики…"))
                .into_any_element(),
        );
    }
    rows
}

/// Кнопка внизу панелі.
pub fn save_button(ws: &Workspace, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let ready = ws.renderer.photo_active();
    ui::ghost_button("photo-save", Some(IconName::Download), "Зберегти зображення…")
        .border_1()
        .border_color(zed().border_variant)
        .when(!ready, |d| d.opacity(0.5))
        .on_click(cx.listener(|this, _, window, cx| this.prompt_save_photo(window, cx)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_follow_gcode_profiles_and_edits_reset() {
        let table = MaterialTable::builtin();
        let t = gcode::parse(concat!(
            "; CONFIG_BLOCK_START\n",
            "; filament_colour = #FF0000;#00FF00\n",
            "; filament_settings_id = \"Bambu PLA Silk+ @BBL A1\";\"Bambu PETG HF @BBL A1\"\n",
            "; filament_type = PLA;PETG\n",
            "; CONFIG_BLOCK_END\n",
            "G1 X1 E1\n",
        ))
        .unwrap();
        let mut slots = slots_of(&table, &t);
        assert_eq!(slots.len(), 2);
        assert_eq!(table.presets[slots[0].preset].id, "silk");
        assert_eq!(table.presets[slots[1].preset].id, "petg");
        assert_eq!(slots[0].resolve(&table).color, [1.0, 0.0, 0.0]);
        assert_eq!(slot_label(0, &slots[0], true).as_ref(), "1 · Bambu PLA Silk+");

        let slot = &mut slots[0];
        slot.preset = table.index_of("matte").unwrap();
        slot.color = [0.0, 0.0, 1.0];
        slot.roughness = Some(0.1);
        slot.gloss = Some(0.9);
        let m = slot.resolve(&table);
        assert_eq!((m.color, m.roughness, m.specular), ([0.0, 0.0, 1.0], 0.1, 0.9));
        // «Прозорість» — правка прозорого пресету; скидається разом з іншими.
        slot.preset = table.index_of("translucent").unwrap();
        assert_eq!(slot.resolve(&table).clarity, viewer::photo::material::CLARITY);
        slot.clarity = Some(0.8);
        assert_eq!(slot.resolve(&table).clarity, 0.8);
        // «Скинути до профілю» — про матеріал: колір філаменту один і тут не змінюється.
        slot.reset();
        assert_eq!(slot.clarity, None);
        assert_eq!(slot.preset, slot.auto);
        assert_eq!(slot.resolve(&table), table.resolve(slot.auto, [0.0, 0.0, 1.0]));

        // Двоколірна нитка: другий колір з профілю, перемикач вимикає, скидання повертає.
        let dual = gcode::parse(
            "; CONFIG_BLOCK_START\n; filament_colour = #1F4FBF\n; filament_multi_colour = #1F4FBFFF #B0258CFF\n; filament_settings_id = \"Bambu PLA Silk+ @BBL A1\"\n; filament_type = PLA\n; CONFIG_BLOCK_END\nG1 X1 E1\n",
        )
        .unwrap();
        let mut slot = slots_of(&table, &dual).remove(0);
        let purple = [0xB0 as f32 / 255.0, 0x25 as f32 / 255.0, 0x8C as f32 / 255.0];
        assert_eq!(slot.resolve(&table).color2, Some(purple));
        slot.color2 = Color2::Off;
        assert_eq!(slot.resolve(&table).color2, None);
        slot.reset();
        assert_eq!(slot.resolve(&table).color2, Some(purple));
        assert_eq!(slots[1].resolve(&table).color2, None);
        let s2 = suggested_color2([0.0, 0.0, 1.0]);
        assert!(s2[0] > 0.4 && s2[2] > 0.4 && s2[1] < 0.05, "синій → пурпуровий: {s2:?}");

        // Без конфігу — один слот із типовим пресетом.
        let plain = slots_of(&table, &gcode::parse("G1 X1 E1\n").unwrap());
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].preset, table.default);
    }

    /// Регрес: проєкт із двома філаментами «Bambu PLA Marble» (білий і жовтий), пластина
    /// друкується другим (`M620 S1A`). Панель відкривала слот 1 — правка кольору йшла в
    /// матеріал, якого на пластині немає, і модель лишалась жовтою.
    #[test]
    fn panel_edits_the_slot_the_plate_prints_with() {
        let table = MaterialTable::builtin();
        let t = gcode::parse(concat!(
            "; CONFIG_BLOCK_START\n",
            "; filament_colour = #FFFFFF;#F6DA5A\n",
            "; filament_settings_id = \"Bambu PLA Marble @BBL A1\";\"Bambu PLA Marble @BBL A1\"\n",
            "; filament_type = PLA;PLA\n",
            "; CONFIG_BLOCK_END\n",
            "M83\nM620 S1A\nT1\nM621 S1A\nG1 X10 E1\nG1 X20 E1\n",
        ))
        .unwrap();
        let mut slots = slots_of(&table, &t);
        let used = used_slots(&t);
        assert_eq!(used, [1]);
        let slot = initial_slot(&used, slots.len());
        assert_eq!(slot, 1);
        assert_eq!(slot_label(0, &slots[0], false).as_ref(), "1 · Bambu PLA Marble — не на цій пластині");

        // Те, що піде в GPU-буфер для інструмента сегментів, — тепер червоне.
        let red = [0xdb as f32 / 255.0, 0x26 as f32 / 255.0, 0x26 as f32 / 255.0];
        slots[slot].color = red;
        let materials: Vec<_> = slots.iter().map(|s| s.resolve(&table)).collect();
        for seg in t.segments.iter().filter(|s| s.is_extrusion) {
            assert_eq!(materials[usize::from(seg.tool)].color, red);
        }

        // Без екструзії (порожня траєкторія) — перший слот.
        assert_eq!(initial_slot(&[], 2), 0);
        assert_eq!(initial_slot(&[5], 2), 0);
    }

    /// Правки «Фото» переживають заміну прев’ю (інша пластина, нова нарізка) — лише для
    /// того самого філаменту в тому самому слоті.
    #[test]
    fn photo_memory_carries_edits_to_matching_slots() {
        let table = MaterialTable::builtin();
        let config = |colours: &str| {
            gcode::parse(&format!(
                "; CONFIG_BLOCK_START\n; filament_colour = {colours}\n; filament_settings_id = \"Bambu PLA Marble @BBL A1\";\"Bambu PLA Basic @BBL A1\"\n; filament_type = PLA;PLA\n; CONFIG_BLOCK_END\nG1 X1 E1\n"
            ))
            .unwrap()
        };
        let mut old = slots_of(&table, &config("#FFFFFF;#000000"));
        old[0].roughness = Some(0.3);
        old[1].preset = table.index_of("silk").unwrap();
        old[1].color2 = Color2::Off;
        let memory = PhotoMemory {
            slots: old.clone(),
            supports: SupportView::Hidden,
            stage: Stage::Floor,
            travel: false,
            resume: true,
        };
        let mut same = slots_of(&table, &config("#FFFFFF;#000000"));
        memory.apply(&mut same);
        assert_eq!(same, old);
        // Інший колір нитки: пресет, повзунки й другий колір (стан «Два кольори»)
        // переносяться, основний — завжди чинний колір філаменту, старого не повертаємо.
        let mut recolored = slots_of(&table, &config("#00FF00;#00FF00"));
        memory.apply(&mut recolored);
        assert_eq!(recolored[0].roughness, Some(0.3));
        assert_eq!(recolored[0].resolve(&table).color, [0.0, 1.0, 0.0]);
        assert_eq!(recolored[1].preset, table.index_of("silk").unwrap());
        assert_eq!(recolored[1].color2, Color2::Off);
        // Інший профіль у слоті 2 — це вже інший філамент: нічого не переноситься.
        let other_profile = gcode::parse(
            "; CONFIG_BLOCK_START\n; filament_colour = #FFFFFF;#000000\n; filament_settings_id = \"Bambu PLA Marble @BBL A1\";\"Bambu PETG HF @BBL A1\"\n; filament_type = PLA;PETG\n; CONFIG_BLOCK_END\nG1 X1 E1\n",
        )
        .unwrap();
        let mut other = slots_of(&table, &other_profile);
        let fresh = other.clone();
        memory.apply(&mut other);
        assert_eq!(other[0], old[0]);
        assert_eq!(other[1], fresh[1]);
    }

    /// Регрес: вибрали Silk замість автоматичного Basic PLA, увімкнули «Два кольори»,
    /// змінили колір нитки й перенарізали — пресет повертався на автоматичний, а «Два
    /// кольори» вимикались: правка відкидалась цілком, бо змінився колір профілю.
    #[test]
    fn photo_preset_and_dual_color_survive_filament_recolor() {
        let table = MaterialTable::builtin();
        let config = |colour: &str| {
            gcode::parse(&format!(
                "; CONFIG_BLOCK_START\n; filament_colour = {colour}\n; filament_settings_id = \"Bambu PLA Basic @BBL A1\"\n; filament_type = PLA\n; CONFIG_BLOCK_END\nG1 X1 E1\n"
            ))
            .unwrap()
        };
        let silk = table.index_of("silk").unwrap();
        let red = [1.0, 0.0, 0.0];
        let mut old = slots_of(&table, &config("#0000FF"));
        assert_ne!(old[0].auto, silk);
        old[0].preset = silk;
        // Перемикач «Два кольори» без ручного вибору в піпетці ставить «авто».
        old[0].color2 = Color2::Auto;
        let memory = |slots: &[SlotMaterial]| PhotoMemory {
            slots: slots.to_vec(),
            supports: SupportView::Dimmed,
            stage: Stage::Bed,
            travel: false,
            resume: false,
        };

        let mut new = slots_of(&table, &config("#FF0000"));
        memory(&old).apply(&mut new);
        assert_eq!(new[0].preset, silk);
        assert_eq!(new[0].color2, Color2::Auto);
        let m = new[0].resolve(&table);
        assert_eq!(m.color, red);
        // «Авто»-пара йде за новим основним: червоний → жовтий.
        assert_eq!(m.color2, Some(suggested_color2(red)));

        // Вибраний вручну другий колір лишається.
        let white = [1.0, 1.0, 1.0];
        old[0].color2 = Color2::Picked(white);
        let mut new = slots_of(&table, &config("#FF0000"));
        memory(&old).apply(&mut new);
        assert_eq!(new[0].resolve(&table).color2, Some(white));
        // Вимкнені «Два кольори» теж лишаються вимкненими.
        old[0].color2 = Color2::Off;
        let mut new = slots_of(&table, &config("#FF0000"));
        memory(&old).apply(&mut new);
        assert_eq!(new[0].color2, Color2::Off);
        assert_eq!(new[0].resolve(&table).color2, None);
    }

    /// Регрес: у G-code без `filament_type`/`filament_settings_id` пара (тип, профіль) —
    /// порожні рядки, однакові у будь-яких двох файлах. До розділення умови перенесення
    /// блокував різний колір профілю; тепер порожній профіль розпізнається ще й за кольором:
    /// чужий файл з іншим кольором нічого не отримує.
    #[test]
    fn photo_memory_empty_profile_needs_matching_color() {
        let table = MaterialTable::builtin();
        let config = |colour: &str| {
            gcode::parse(&format!(
                "; CONFIG_BLOCK_START\n; filament_colour = {colour}\n; CONFIG_BLOCK_END\nG1 X1 E1\n"
            ))
            .unwrap()
        };
        let mut old = slots_of(&table, &config("#0000FF"));
        assert_eq!((old[0].kind.as_str(), old[0].name.as_str()), ("", ""));
        let silk = table.index_of("silk").unwrap();
        old[0].preset = silk;
        old[0].roughness = Some(0.3);
        old[0].color2 = Color2::Auto;
        let memory = |slots: &[SlotMaterial]| PhotoMemory {
            slots: slots.to_vec(),
            supports: SupportView::Dimmed,
            stage: Stage::Bed,
            travel: false,
            resume: false,
        };

        // Інший колір у файлі з порожнім профілем — вже чужий філамент: нічого не
        // переноситься.
        let mut new = slots_of(&table, &config("#FF0000"));
        let fresh = new.clone();
        memory(&old).apply(&mut new);
        assert_eq!(new, fresh);

        // Той самий колір — правки переносяться і за порожнього профілю.
        let mut same = slots_of(&table, &config("#0000FF"));
        memory(&old).apply(&mut same);
        assert_eq!(same[0].preset, silk);
        assert_eq!(same[0].roughness, Some(0.3));
        assert_eq!(same[0].color2, Color2::Auto);
    }

    /// Регрес: вибір у піпетці, що збігся із запропонованим відтінком, евристика за RGB
    /// приймала за «авто» і після зміни кольору нитки замінювала. Явний `Picked` лишається,
    /// збіг із пропозицією нічого не міняє.
    #[test]
    fn photo_picked_second_color_equal_to_suggested_stays() {
        let table = MaterialTable::builtin();
        let config = |colour: &str| {
            gcode::parse(&format!(
                "; CONFIG_BLOCK_START\n; filament_colour = {colour}\n; filament_settings_id = \"Bambu PLA Basic @BBL A1\"\n; filament_type = PLA\n; CONFIG_BLOCK_END\nG1 X1 E1\n"
            ))
            .unwrap()
        };
        let blue = [0.0, 0.0, 1.0];
        let red = [1.0, 0.0, 0.0];
        // Ручний вибір піпетки — той самий відтінок, що й запропонований (з округленням
        // HSLA ↔ RGB).
        let picked = from_hsla(to_hsla(suggested_color2(blue)));
        let mut old = slots_of(&table, &config("#0000FF"));
        old[0].color2 = Color2::Picked(picked);
        let memory = |slots: &[SlotMaterial]| PhotoMemory {
            slots: slots.to_vec(),
            supports: SupportView::Dimmed,
            stage: Stage::Bed,
            travel: false,
            resume: false,
        };

        let mut new = slots_of(&table, &config("#FF0000"));
        memory(&old).apply(&mut new);
        let m = new[0].resolve(&table);
        assert_eq!(m.color, red);
        assert_eq!(m.color2, Some(picked));
        assert_ne!(m.color2, Some(suggested_color2(red)));
    }

    /// «Авто»-пара другого кольору йде за чинним основним кольором: змінили основний колір
    /// у «Фото» — другий перерахувався сам, без перенарізки.
    #[test]
    fn photo_auto_second_color_follows_edited_main_color() {
        let table = MaterialTable::builtin();
        let t = gcode::parse(
            "; CONFIG_BLOCK_START\n; filament_colour = #0000FF\n; filament_settings_id = \"Bambu PLA Basic @BBL A1\"\n; filament_type = PLA\n; CONFIG_BLOCK_END\nG1 X1 E1\n",
        )
        .unwrap();
        let mut slot = slots_of(&table, &t).remove(0);
        slot.color2 = Color2::Auto;
        // Basic не змінює колір: «авто»-пара від синього — пурпуровий.
        let m = slot.resolve(&table);
        assert_eq!(m.color, [0.0, 0.0, 1.0]);
        assert_eq!(m.color2, Some(suggested_color2([0.0, 0.0, 1.0])));
        // Змінили колір філаменту — пара йде вже від нового.
        slot.color = [1.0, 0.0, 0.0];
        assert_eq!(slot.resolve(&table).color2, Some(suggested_color2([1.0, 0.0, 0.0])));
    }

    /// Регрес: «авто»-пара рахувалась від сирового кольору профілю, а панель і шейдер
    /// бачать колір після `MaterialTable::resolve` (`catalog_fix`: Silk Copper
    /// `#5E4B3C` → `#C06A34`). Тепер пара — від того самого кольору, що й панель.
    #[test]
    fn photo_auto_second_color_follows_resolved_silk_copper() {
        let table = MaterialTable::builtin();
        let t = gcode::parse(
            "; CONFIG_BLOCK_START\n; filament_colour = #5E4B3C\n; filament_settings_id = \"Bambu PLA Silk Copper\"\n; filament_type = PLA\n; CONFIG_BLOCK_END\nG1 X1 E1\n",
        )
        .unwrap();
        let mut slot = slots_of(&table, &t).remove(0);
        assert_eq!(table.presets[slot.preset].id, "silk");
        slot.color2 = Color2::Auto;
        let m = slot.resolve(&table);
        let fixed = [0xC0 as f32 / 255.0, 0x6A as f32 / 255.0, 0x34 as f32 / 255.0];
        let raw = [0x5E as f32 / 255.0, 0x4B as f32 / 255.0, 0x3C as f32 / 255.0];
        assert_eq!(m.color, fixed);
        assert_eq!(m.color2, Some(suggested_color2(fixed)));
        assert_ne!(m.color2, Some(suggested_color2(raw)));
    }

    /// «Авто»-пара розрізняється зі своїм основним не лише відтінком, а й світлотою
    /// (мінімум 0.25 HSL-L): темний основний — світліший другий, світлий — темніший;
    /// ахроматичний основний (чорний, білий) — насичений червоний. Без контрасту світлоти
    /// темна пара на темній сцені зливається (docs/IDEAS.md, «Двоколірний Silk»).
    #[test]
    fn photo_suggested_pair_contrasts_in_lightness() {
        let hex = |s: &str| {
            let v = u32::from_str_radix(s, 16).unwrap();
            [(v >> 16) as f32 / 255.0, ((v >> 8) & 0xff) as f32 / 255.0, (v & 0xff) as f32 / 255.0]
        };
        for base in ["1F4FBF", "0A2989", "000000", "FFFFFF", "E5B03D", "C12E1F"] {
            let (b, p) = (to_hsla(hex(base)), to_hsla(suggested_color2(hex(base))));
            let dl = (p.l - b.l).abs();
            assert!(dl >= 0.25, "{base}: ΔL = {dl:.3}");
            assert_eq!(p.l > b.l, b.l < 0.5, "{base}: світлота пари має йти від основного");
            if b.s < DUAL_PAIR_ACHROMATIC {
                assert!(p.s > 0.7 && p.h < 0.02, "{base}: ахроматичний основний → червона пара");
            } else {
                let dh = (p.h - b.h).rem_euclid(1.0);
                assert!((dh - 1.0 / 6.0).abs() < 2e-3, "{base}: зсув відтінку {dh:.3}");
                assert!(p.s >= b.s - 1e-3, "{base}: насиченість пари не менша за основний");
            }
        }
    }
}
