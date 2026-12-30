//! Друк наживо в 3D: модель, яку зараз друкує вибраний принтер, росте за його номером шару.
//!
//! З’являється лише тоді, коли журнал (`journal`) однозначно назвав файл і має його копію; інакше
//! сторінка така, як без цього модуля. Рендерер, камера й траєкторія тут власні: `enter_page`
//! скидає сцену «Перегляду», а ця від неї не залежить. Опис — docs/LIVE-PRINT.md.
mod model;
mod progress;

pub(super) use model::read_gcode;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use glam::Vec3;
use gpui::{
    AnyElement, Bounds, Context, Corners, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point,
    RenderImage, ScrollEvent, Window, canvas, div, prelude::*, px,
};

use super::*;
use crate::{
    jobs::{JobKind, JobTarget},
    navigation::{Ray, bed_point, choose_pivot},
    ui::Toggle as _,
    workspace::Page,
};
use model::{Loaded, Model};
use progress::{Phase, Progress};

/// Як часто модель просувається в межах шару.
const STEP: Duration = Duration::from_secs(1);
/// Скільки сцена чекає в пам’яті, коли її не видно (інша сторінка, збіг файлу зник).
const KEEP_HIDDEN: Duration = Duration::from_secs(180);

/// Який файл на якому принтері: той самий вміст, надісланий ще раз, — та сама модель.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Key {
    dev: DeviceId,
    md5: String,
    plate: u32,
}

#[derive(Default)]
enum Scene {
    #[default]
    Empty,
    Reading(Key),
    /// Файл великий: байти G-code. Читаємо лише на прохання.
    Large(Key, u64),
    Ready(Key, Box<Model>),
    /// Не прочитався чи не той: модель не пропонуємо, доки друкується цей файл.
    Failed(Key),
}

impl Scene {
    fn key(&self) -> Option<&Key> {
        match self {
            Self::Empty => None,
            Self::Reading(k) | Self::Large(k, _) | Self::Ready(k, _) | Self::Failed(k) => Some(k),
        }
    }
}

enum Drag {
    Orbit { last: Point<Pixels>, pivot: Vec3 },
    Pan { last: Point<Pixels>, grabbed: Option<Vec3> },
}

#[derive(Default)]
pub struct Live {
    /// Що друкується за журналом; `None` — невідомо, і моделі немає.
    job: Option<Key>,
    progress: Option<(Key, Progress)>,
    scene: Scene,
    /// У спільній картці вибрано модель, а не камеру (`Preferences::device_model`).
    model_tab: bool,
    ticking: bool,
    /// Відлік до звільнення сцени: номер чинного й чи він іде.
    release: (u64, bool),
    gpu_wait: bool,
    frame: Option<Arc<RenderImage>>,
    frame_size: (u32, u32),
    area: Option<Bounds<Pixels>>,
    look: Option<(bool, Option<[f32; 3]>)>,
    drag: Option<Drag>,
}

impl Live {
    fn progress(&self) -> Option<&Progress> {
        let job = self.job.as_ref()?;
        self.progress.as_ref().filter(|(key, _)| key == job).map(|(_, p)| p)
    }

    /// Номер шару від принтера, якщо модель є що й де показувати.
    fn offered(&self) -> Option<u32> {
        let job = self.job.as_ref()?;
        if matches!(&self.scene, Scene::Failed(key) if key == job) {
            return None;
        }
        self.progress()?.layer()
    }

    fn model(&self) -> Option<&Model> {
        match &self.scene {
            Scene::Ready(key, model) if Some(key) == self.job.as_ref() => Some(model),
            _ => None,
        }
    }

    fn model_mut(&mut self) -> Option<&mut Model> {
        match &mut self.scene {
            Scene::Ready(key, model) if Some(&*key) == self.job.as_ref() => Some(model),
            _ => None,
        }
    }

    /// Новий знімок принтера. `job` — що друкується за журналом, `phase` — `None`, коли друк не йде.
    fn observe(&mut self, job: Option<Key>, phase: Option<Phase>, layer: Option<u32>, speed: f32, now: Instant) {
        if let (Some(key), Some(phase)) = (&job, phase) {
            if self.progress.as_ref().is_none_or(|(of, _)| of != key) {
                self.progress = Some((key.clone(), Progress::new(now)));
            }
            if let Some((_, progress)) = &mut self.progress {
                progress.report(phase, layer, speed, now);
            }
        } else if phase.is_none() {
            self.progress = None;
        }
        self.job = job;
    }

    /// Сцена вже точно не знадобиться: друк скінчився або друкується щось інше.
    fn is_stale(&self, dev: Option<&DeviceId>, printing: bool) -> bool {
        self.scene.key().is_some_and(|key| {
            !printing || Some(&key.dev) != dev || self.job.as_ref().is_some_and(|job| job != key)
        })
    }

    /// Звільняє модель; кадр повертається вікну.
    pub fn clear(&mut self) -> Option<Arc<RenderImage>> {
        self.scene = Scene::Empty;
        self.release = (self.release.0 + 1, false);
        self.frame_size = (0, 0);
        self.look = None;
        self.drag = None;
        self.frame.take()
    }

    /// Ставить модель на місце друку. `steady` — лише якщо змінився шар: рух усередині нього йде
    /// власним кроком, а не з кожним повідомленням принтера.
    fn advance(&mut self, now: Instant, steady: bool) -> bool {
        let Some((layer, inside)) = self.progress().and_then(|p| Some((p.layer()?, p.inside(now)))) else {
            return false;
        };
        self.model_mut().is_some_and(|m| !(steady && m.shows_layer(layer)) && m.place(layer, inside))
    }

    /// Чи є куди рухатися в межах шару.
    fn is_moving(&self) -> bool {
        let Some(progress) = self.progress().filter(|p| p.is_moving()) else { return false };
        let layer = progress.layer().unwrap_or(0);
        self.model().is_some_and(|m| m.until() < m.track.end_of(layer))
    }

    /// Стан для `ui_state`: перевірки інтерфейсу.
    pub fn state(&self) -> serde_json::Value {
        let scene = match &self.scene {
            Scene::Empty => "none",
            Scene::Reading(_) => "reading",
            Scene::Large(..) => "large",
            Scene::Ready(..) => "ready",
            Scene::Failed(_) => "failed",
        };
        serde_json::json!({
            "scene": scene,
            "offered": self.offered().is_some(),
            "model_tab": self.model_tab,
            "layer": self.offered(),
            "until": self.model().map(Model::until),
            "area": self.area.map(|b| [
                f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height),
            ]),
            "camera": self.model().map(|m| [m.camera.yaw, m.camera.pitch, m.camera.distance]),
        })
    }

    /// Промінь зі сцени через точку вікна.
    fn ray(&self, position: Point<Pixels>) -> Option<Ray> {
        let area = self.area?;
        let (w, h) = (f32::from(area.size.width), f32::from(area.size.height));
        if w <= 0. || h <= 0. {
            return None;
        }
        let at = position - area.origin;
        let ndc = glam::Vec2::new(f32::from(at.x) / w * 2. - 1., 1. - f32::from(at.y) / h * 2.);
        Some(self.model()?.camera.ray(ndc, w / h))
    }

    /// Те, що видно на промені: надруковане (за рамкою), інакше стіл.
    fn seen(&self, ray: Ray) -> Option<Vec3> {
        let model = self.model()?;
        printed_point(model, ray).or_else(|| bed_point(ray, &[model.bed]))
    }

    fn begin_orbit(&mut self, at: Point<Pixels>) {
        let Some(model) = self.model() else { return };
        let center = self.area.map(|a| a.center());
        let rays: Vec<Ray> = [Some(at), center].into_iter().flatten().filter_map(|p| self.ray(p)).collect();
        let home = (model.bounds.0 + model.bounds.1) / 2.;
        let pivot =
            choose_pivot(&rays, |r| printed_point(model, r), Some(home), |r| bed_point(r, &[model.bed]), home);
        self.drag = Some(Drag::Orbit { last: at, pivot });
    }

    fn begin_pan(&mut self, at: Point<Pixels>) {
        let grabbed = self.ray(at).and_then(|ray| self.seen(ray));
        self.drag = Some(Drag::Pan { last: at, grabbed });
    }

    /// Рух миші з натиснутою кнопкою; `true` — камера змінилася.
    fn drag_to(&mut self, at: Point<Pixels>, button: Option<MouseButton>) -> bool {
        let ray = self.ray(at);
        let Some(mut drag) = self.drag.take() else { return false };
        let held = match drag {
            Drag::Orbit { .. } => button == Some(MouseButton::Left),
            Drag::Pan { .. } => matches!(button, Some(MouseButton::Right | MouseButton::Middle)),
        };
        let Some(model) = self.model_mut().filter(|_| held) else { return false };
        match &mut drag {
            Drag::Orbit { last, pivot } => {
                let delta = at - *last;
                model.camera.orbit_around(*pivot, f32::from(delta.x), f32::from(delta.y));
                *last = at;
            }
            Drag::Pan { last, grabbed } => {
                match (*grabbed, ray) {
                    (Some(point), Some((origin, dir))) => model.camera.pan_to_ray(point, origin, dir),
                    _ => {
                        let delta = at - *last;
                        model.camera.pan(f32::from(delta.x), f32::from(delta.y));
                    }
                }
                *last = at;
            }
        }
        model.camera_moved = true;
        model.dirty = true;
        self.drag = Some(drag);
        true
    }

    fn zoom(&mut self, at: Point<Pixels>, amount: f32, to_cursor: bool) {
        let center = self.area.map(|a| a.center());
        let point = [to_cursor.then_some(at), center]
            .into_iter()
            .flatten()
            .find_map(|p| self.ray(p).and_then(|ray| self.seen(ray)));
        let Some(model) = self.model_mut() else { return };
        match point {
            Some(point) => model.camera.zoom_toward(point, amount),
            None => model.camera.zoom_past((model.bounds.0 + model.bounds.1) / 2., amount),
        }
        model.camera_moved = true;
        model.dirty = true;
    }
}

/// Де промінь входить у рамку вже надрукованого. Самих ліній у пам’яті немає, а для обертання й
/// масштабу рамки досить.
fn printed_point(model: &Model, ray: Ray) -> Option<Vec3> {
    let (lo, hi) = model.bounds;
    box_entry(ray, lo, hi.with_z(model.height().min(hi.z)))
}

fn box_entry((origin, dir): Ray, lo: Vec3, hi: Vec3) -> Option<Vec3> {
    let (a, b) = ((lo - origin) / dir, (hi - origin) / dir);
    let (enter, leave) = (a.min(b).max_element(), a.max(b).min_element());
    (enter.is_finite() && enter > 0. && enter <= leave).then(|| origin + dir * enter)
}

impl CloudState {
    /// Звіряє сцену з новим станом принтера. Повертає кадр, який вікно має звільнити.
    pub(super) fn observe_live(&mut self, now: Instant) -> Option<Arc<RenderImage>> {
        let phase = Phase::of(self.status.as_ref().and_then(|s| s.gcode_state.as_deref()));
        let job = self.current_print().filter(|c| phase.is_some() && c.record.copy_path().is_some()).map(|c| Key {
            dev: self.selected.clone().unwrap_or_else(|| DeviceId::new("")),
            md5: c.record.md5.clone(),
            plate: c.record.plate,
        });
        let status = self.status.as_ref();
        let speed = progress::speed_factor(status.and_then(|s| s.spd_lvl)) * super::fake::time_scale();
        self.live.observe(job, phase, status.and_then(|s| s.layer_num), speed, now);
        if self.live.is_stale(self.selected.as_ref(), phase.is_some()) { self.live.clear() } else { None }
    }

    /// Модель зараз на екрані: сторінка «Статус» і в картці вибрано її.
    fn shows_live(&self) -> bool {
        self.tab == DeviceTab::Status && self.live.offered().is_some() && self.live.model_tab
    }
}

impl Workspace {
    /// Перед малюванням сторінки: читає модель, коли її видно, рухає й звільняє.
    pub(super) fn sync_live(&mut self, cx: &mut Context<Self>) {
        self.cloud.live.model_tab = self.preferences.device_model;
        if matches!(self.cloud.live.scene, Scene::Reading(_)) && !self.jobs.is_running(JobKind::LivePrint) {
            self.cloud.live.scene = Scene::Empty;
        }
        if !self.cloud.shows_live() {
            self.release_live_later(cx);
            return;
        }
        let live = &mut self.cloud.live;
        live.release = (live.release.0 + 1, false);
        if live.scene.key() != live.job.as_ref() {
            self.read_live(false, cx);
        }
        self.cloud.live.advance(Instant::now(), true);
        self.tick_live(cx);
    }

    fn read_live(&mut self, any_size: bool, cx: &mut Context<Self>) {
        let Some(current) = self.cloud.current_print().cloned() else { return };
        let Some(key) = self.cloud.live.job.clone() else { return };
        let reported = self.cloud.status.as_ref().and_then(|s| s.total_layer_num).filter(|n| *n > 0);
        let layers = reported.or(current.record.layers);
        let presets = self.presets.clone();
        let cancel = gcode::Cancel::default();
        let stop = cancel.clone();
        self.cloud.live.scene = Scene::Reading(key.clone());
        let job = self.spawn_job(
            JobKind::LivePrint,
            JobTarget::any(),
            move || model::load(&current, layers, any_size, presets, &cancel),
            move |this, loaded, _, cx| {
                let live = &mut this.cloud.live;
                if live.scene.key() != Some(&key) {
                    return;
                }
                live.scene = match loaded {
                    Ok(Loaded::Ready(model)) => Scene::Ready(key, model),
                    Ok(Loaded::Large(bytes)) => Scene::Large(key, bytes),
                    Err(e) => {
                        eprintln!("[live] the model is not shown: {e:#}");
                        Scene::Failed(key)
                    }
                };
                // Розібраний текст і сегменти вже звільнено: повертаємо їх системі.
                crate::background::trim_memory_soon(cx);
            },
            cx,
        );
        if let Some(job) = job {
            self.jobs.on_cancel(job, move || stop.cancel());
        }
    }

    /// Крок усередині шару раз на [`STEP`], лише поки модель на екрані й справді рухається.
    fn tick_live(&mut self, cx: &mut Context<Self>) {
        if self.cloud.live.ticking || !self.cloud.live.is_moving() {
            return;
        }
        self.cloud.live.ticking = true;
        let window = self.window_handle;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(STEP).await;
                let go = cx.update_window(window, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        let live = &mut this.cloud.live;
                        live.ticking = false;
                        // Сховане вікно й інша сторінка кадрів не просять; малювання запустить знову.
                        if this.page != Page::Device || !window.is_visible() || !this.cloud.shows_live() {
                            return false;
                        }
                        if this.cloud.live.advance(Instant::now(), false) {
                            cx.notify();
                        }
                        this.cloud.live.ticking = this.cloud.live.is_moving();
                        this.cloud.live.ticking
                    })
                });
                if !matches!(go, Ok(Ok(true))) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Модель не на екрані: якщо за [`KEEP_HIDDEN`] вона не знадобиться, пам’ять звільняється.
    pub(crate) fn release_live_later(&mut self, cx: &mut Context<Self>) {
        let live = &mut self.cloud.live;
        if live.release.1 || matches!(live.scene, Scene::Empty | Scene::Failed(_)) {
            return;
        }
        let number = live.release.0 + 1;
        live.release = (number, true);
        let window = self.window_handle;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(KEEP_HIDDEN).await;
            cx.update_window(window, |_, window, cx| {
                this.update(cx, |this, cx| {
                    if this.cloud.live.release == (number, true) {
                        this.jobs.cancel(JobKind::LivePrint);
                        this.drop_live(window, cx);
                    }
                })
            })
            .ok();
        })
        .detach();
    }

    fn drop_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(frame) = self.cloud.live.clear() {
            window.drop_image(frame).ok();
        }
        crate::background::trim_memory_soon(cx);
    }

    /// Після повідомлення принтера, на будь-якій сторінці.
    pub(super) fn observe_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had = matches!(self.cloud.live.scene, Scene::Ready(..));
        if let Some(frame) = self.cloud.observe_live(Instant::now()) {
            window.drop_image(frame).ok();
        }
        if matches!(self.cloud.live.scene, Scene::Empty) {
            self.jobs.cancel(JobKind::LivePrint);
            if had {
                crate::background::trim_memory_soon(cx);
            }
        }
    }

    fn paint_live(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let scale = window.scale_factor();
        let size = [bounds.size.width, bounds.size.height].map(|v| (f32::from(v) * scale).round() as u32);
        let live = &mut self.cloud.live;
        let resized = live.area.map(|a| a.size) != Some(bounds.size);
        live.area = Some(bounds);
        if size.contains(&0) {
            return;
        }
        let look = (crate::theme::is_light(), crate::theme::scene_background().map(|c| c.linear()));
        let repaint = live.look != Some(look);
        live.look = Some(look);
        let (shown, first) = (live.frame_size, live.frame.is_none());
        let paused = live.progress().is_some_and(|p| !p.is_moving());
        let Some(model) = live.model_mut() else { return };
        if repaint {
            model.renderer.set_light_theme(look.0);
            model.renderer.set_scene_background(look.1);
            model.dirty = true;
        }
        if model.paused != paused {
            model.paused = paused;
            model.dirty = true;
        }
        if (resized || first) && !model.camera_moved {
            model.frame(size[0] as f32 / size[1] as f32);
        }
        let mut ready = model.renderer.poll_frame();
        let wanted = model.dirty || first || shown != (size[0], size[1]);
        if matches!(ready, Ok(None)) && wanted && !model.renderer.has_pending_frame() {
            let _span = paths::profile::Span::new("live::frame");
            model.mark_head((size[0], size[1]), scale);
            ready = model.renderer.submit_frame(size[0], size[1], &model.camera).and_then(|sent| {
                model.dirty &= !sent;
                model.renderer.wait_frame(Duration::from_millis(8))
            });
        }
        // Кадр ще на GPU або вже застарів, поки його чекали.
        let waiting = model.renderer.has_pending_frame() || (model.dirty && matches!(ready, Ok(Some(_))));
        let waiter = waiting.then(|| model.renderer.gpu_waiter());
        match ready {
            Ok(Some(done)) => {
                model.renderer.release_ready();
                let (w, h) = (done.width, done.height);
                let pixels = Arc::try_unwrap(done).map_or_else(|shared| shared.pixels.clone(), |f| f.pixels);
                if let Some(buffer) = image::RgbaImage::from_raw(w, h, pixels) {
                    let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
                    if let Some(old) = live.frame.replace(image) {
                        window.drop_image(old).ok();
                    }
                    live.frame_size = (w, h);
                }
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("[live] the model is not shown: {e:#}");
                let key = live.scene.key().cloned();
                if let Some(frame) = live.clear() {
                    window.drop_image(frame).ok();
                }
                live.scene = key.map_or(Scene::Empty, Scene::Failed);
                cx.notify();
                return;
            }
        }
        if let Some(frame) = live.frame.clone() {
            window.paint_image(bounds, bounds, Corners::default(), frame, 0, false).ok();
        }
        if let Some(wait) = waiter.filter(|_| !live.gpu_wait) {
            live.gpu_wait = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().spawn(async move { wait(Duration::from_millis(250)) }).await;
                this.update(cx, |this, cx| {
                    this.cloud.live.gpu_wait = false;
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }
}

/// Одна картка з вкладками «Камера» й «Модель». Без моделі — лише камера, без вкладок.
pub(super) fn media_panel(cloud: &CloudState, cx: &mut Context<Workspace>) -> gpui::Div {
    let live = &cloud.live;
    if live.offered().is_none() {
        return camera_panel(cloud, None, cx);
    }
    let choice = |id: &'static str, icon: IconName, label: &'static str, model: bool, cx: &mut Context<Workspace>| {
        ui::ghost_button(id, Some(icon), label).toggled(live.model_tab == model).on_click(cx.listener(
            move |this, _, _, cx| {
                this.preferences.device_model = model;
                this.save_preferences(cx);
                cx.notify();
            },
        ))
    };
    let switch = div()
        .flex()
        .flex_1()
        .gap(px(2.))
        .child(choice("device-show-camera", IconName::Camera, "Камера", false, cx))
        .child(choice("device-show-model", IconName::Box, "Модель", true, cx))
        .into_any_element();
    if live.model_tab { model_panel(cloud, switch, cx) } else { camera_panel(cloud, Some(switch), cx) }
}

fn model_panel(cloud: &CloudState, switch: AnyElement, cx: &mut Context<Workspace>) -> gpui::Div {
    let z = zed();
    let live = &cloud.live;
    let ready = live.model().is_some();
    let reset = ready.then(|| {
        ui::icon_button("live-reset-view", IconName::Focus, "Повернути початковий вигляд")
            .on_click(cx.listener(|this, _, _, cx| {
                let live = &mut this.cloud.live;
                let aspect = live.area.map_or(1., |a| f32::from(a.size.width) / f32::from(a.size.height).max(1.));
                if let Some(model) = live.model_mut() {
                    model.frame(aspect);
                }
                cx.notify();
            }))
            .into_any_element()
    });
    let body = div().relative().w_full().h(px(CAMERA_HEIGHT)).bg(z.editor);
    let body = match &live.scene {
        Scene::Large(_, bytes) => body.child(large_note(*bytes, cx)),
        _ if ready => body.child(scene(cx)).children(caption(live)),
        _ => body.child(centered().child(ui::spinner("live-spin")).child(tr("Завантаження моделі…"))),
    };
    card_with(switch, reset.into_iter().collect())
        .flex_1()
        .min_w(px(360.))
        .child(body)
}

fn centered() -> gpui::Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .text_sm()
        .text_color(zed().text_muted)
}

fn large_note(bytes: u64, cx: &mut Context<Workspace>) -> gpui::Div {
    let size = bytes as f64 / f64::from(1 << 20);
    let memory = bytes as f64 * model::MEMORY_PER_BYTE / f64::from(1 << 30);
    centered()
        .child(div().max_w(px(420.)).px(px(16.)).text_center().whitespace_normal().child(crate::tr_format!(
            "G-code цього друку займає {size:.0} МБ. Для показу моделі потрібно приблизно {memory:.1} ГБ пам’яті."
        )))
        .child(
            ui::accent_button("live-show-large", IconName::Box, "Показати модель", true)
                .on_click(cx.listener(|this, _, _, cx| this.read_live(true, cx))),
        )
}

/// Підпис над сценою: шар — від принтера, місце в ньому — оцінка.
fn caption(live: &Live) -> Option<AnyElement> {
    let (layer, total) = (live.offered()?, live.model()?.track.layer_count());
    let text = if layer == 0 {
        tr("Перший шар ще не почався")
    } else {
        crate::tr_format!("Шар {layer} з {total} · місце в шарі приблизне")
    };
    let tip = "Номер шару повідомляє принтер. Місце всередині шару Slicenv обчислює за часом із G-code, тому воно приблизне. Рамка показує розмір готової моделі.";
    Some(
        div()
            .id("live-caption")
            .absolute()
            .top(px(8.))
            .left(px(8.))
            .px(px(6.))
            .py(px(2.))
            .rounded(px(4.))
            .bg(gpui::black().opacity(0.55))
            .text_xs()
            .text_color(gpui::white())
            .tooltip(move |window, cx| crate::ui::Tooltip::new(tr(tip)).build(window, cx))
            .child(text)
            .into_any_element(),
    )
}

/// Сцена з тими самими жестами, що й у «Перегляді»: ліва кнопка обертає, права чи середня
/// зсуває, колесо масштабує.
fn scene(cx: &mut Context<Workspace>) -> impl IntoElement + use<> {
    let this = cx.entity();
    let stop = |this: &mut Workspace, cx: &mut Context<Workspace>| {
        if this.cloud.live.drag.take().is_some() {
            cx.notify();
        }
    };
    let pan = |this: &mut Workspace, e: &MouseDownEvent, _: &mut Window, _: &mut Context<Workspace>| {
        this.cloud.live.begin_pan(e.position);
    };
    div()
        .id("live-scene")
        .size_full()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, e: &MouseDownEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.cloud.live.begin_orbit(e.position);
            }),
        )
        .on_mouse_down(MouseButton::Right, cx.listener(pan))
        .on_mouse_down(MouseButton::Middle, cx.listener(pan))
        .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| stop(this, cx)))
        .on_mouse_up(MouseButton::Right, cx.listener(move |this, _, _, cx| stop(this, cx)))
        .on_mouse_up(MouseButton::Middle, cx.listener(move |this, _, _, cx| stop(this, cx)))
        .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
            if this.cloud.live.drag_to(e.position, e.pressed_button) {
                cx.notify();
            }
        }))
        .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
            let delta = f32::from(e.delta.pixel_delta(px(20.)).y);
            let amount = if this.preferences.reverse_zoom { -delta } else { delta };
            this.cloud.live.zoom(e.position, amount, this.preferences.zoom_to_cursor);
            // Інакше разом із масштабом гортається сторінка.
            cx.stop_propagation();
            cx.notify();
        }))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    this.update(cx, |this, cx| this.paint_live(bounds, window, cx));
                },
            )
            .size_full(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(dev: &str, md5: &str) -> Key {
        Key { dev: DeviceId::new(dev), md5: md5.into(), plate: 1 }
    }

    /// Файл, який за журналом зараз друкує принтер «A».
    pub(super) fn printed(dir: &std::path::Path, gcode: &str) -> prints::Current {
        let (source, root) = (dir.join("plate_1.gcode"), dir.join("prints"));
        std::fs::write(&source, gcode).unwrap();
        let job = prints::NewJob { printer: "A", route: prints::Route::Klipper, name: "a.gcode", project: "a", plate: 1, source: &source };
        prints::prepare(&root, &job, &prints::Limits::default()).unwrap().finish(None, 1000).unwrap();
        let seen = prints::Seen { printer: "A", state: prints::State::Active, name: "a.gcode", gcode_file: None, layers: None, remaining_secs: None, task: None };
        prints::Journal::open(&root, prints::Limits::default()).observe(&seen, 1010).unwrap()
    }

    /// Журнал ще пам’ятає файл, а друк уже не йде: моделі не пропонуємо.
    #[test]
    fn the_model_is_offered_only_while_the_print_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let dev = DeviceId::new("A");
        let mut state = CloudState { selected: Some(dev.clone()), ..Default::default() };
        state.current = Some((dev, Box::new(printed(dir.path(), "G28\n"))));
        for (gcode, offered) in [(Some("RUNNING"), Some(5)), (Some("FINISH"), None), (Some("PAUSE"), Some(5)), (Some("IDLE"), None), (None, None)] {
            state.status = Some(PrinterStatus { gcode_state: gcode.map(str::to_owned), layer_num: Some(5), ..Default::default() });
            state.observe_live(Instant::now());
            assert_eq!(state.live.offered(), offered, "{gcode:?}");
        }
    }

    #[test]
    fn nothing_is_offered_without_a_matched_file_or_a_layer() {
        let now = Instant::now();
        let mut live = Live::default();
        live.observe(None, Some(Phase::Printing), Some(12), 1.0, now);
        assert_eq!(live.offered(), None);
        live.observe(Some(key("A", "1")), Some(Phase::Printing), None, 1.0, now);
        assert_eq!(live.offered(), None);
        live.observe(Some(key("A", "1")), Some(Phase::Printing), Some(12), 1.0, now);
        assert_eq!(live.offered(), Some(12));
        // Файл не прочитався: сторінка як раніше, доки не почнеться інший друк.
        live.scene = Scene::Failed(key("A", "1"));
        assert_eq!(live.offered(), None);
        live.observe(Some(key("A", "2")), Some(Phase::Printing), Some(1), 1.0, now);
        assert_eq!(live.offered(), Some(1));
    }

    #[test]
    fn another_file_or_printer_starts_its_own_count() {
        let now = Instant::now();
        let mut live = Live::default();
        live.observe(Some(key("A", "1")), Some(Phase::Printing), Some(200), 1.0, now);
        // Менший шар іншого файлу — не запізніле повідомлення.
        live.observe(Some(key("A", "2")), Some(Phase::Printing), Some(3), 1.0, now);
        assert_eq!(live.offered(), Some(3));
        live.observe(Some(key("B", "2")), Some(Phase::Printing), Some(1), 1.0, now);
        assert_eq!(live.offered(), Some(1));
        // Збіг ненадовго зник і повернувся: місце в шарі збережено.
        let later = now + Duration::from_secs(10);
        live.observe(None, Some(Phase::Printing), Some(1), 1.0, later);
        assert_eq!(live.offered(), None);
        live.observe(Some(key("B", "2")), Some(Phase::Printing), Some(1), 1.0, later);
        assert_eq!(live.progress().unwrap().inside(later), 10.0);
    }

    #[test]
    fn the_scene_goes_when_the_print_ends_or_changes_but_survives_a_lost_match() {
        let now = Instant::now();
        let a = DeviceId::new("A");
        let mut live = Live { scene: Scene::Large(key("A", "1"), 1), ..Default::default() };
        live.observe(Some(key("A", "1")), Some(Phase::Printing), Some(5), 1.0, now);
        assert!(!live.is_stale(Some(&a), true));
        live.observe(None, Some(Phase::Printing), Some(5), 1.0, now);
        assert!(!live.is_stale(Some(&a), true), "збіг міг зникнути ненадовго");
        assert!(live.is_stale(Some(&DeviceId::new("B")), true), "вибрано інший принтер");
        live.observe(Some(key("A", "2")), Some(Phase::Printing), Some(1), 1.0, now);
        assert!(live.is_stale(Some(&a), true), "друкується інший файл");
        live.observe(None, None, Some(5), 1.0, now);
        assert!(live.is_stale(Some(&a), false), "друк скінчився");
        live.clear();
        assert!(!live.is_stale(Some(&a), false));
    }

    #[test]
    fn a_ray_meets_the_printed_box() {
        let (lo, hi) = (Vec3::ZERO, Vec3::splat(10.));
        let down = (Vec3::new(5., 5., 50.), Vec3::NEG_Z);
        assert_eq!(box_entry(down, lo, hi), Some(Vec3::new(5., 5., 10.)));
        assert_eq!(box_entry((Vec3::new(50., 5., 50.), Vec3::NEG_Z), lo, hi), None);
        assert_eq!(box_entry((Vec3::new(5., 5., -50.), Vec3::NEG_Z), lo, hi), None);
    }
}
