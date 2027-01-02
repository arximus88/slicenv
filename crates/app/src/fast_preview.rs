//! «Швидкий перегляд шарів»: власний рушій Slicenv (`slicenv-engine`, окремий репозиторій)
//! малює стінки й суцільні шари за мілісекунди: у «Перегляді» — одразу, без «Нарізати», а під час
//! нарізки — поки Bambu Studio чи OrcaSlicer ще ріже.
//!
//! Рушій — окремий процес: на вході бінарний STL пластини, на виході G-code з коментарями Bambu
//! лише для показу. Друк і збереження з нього неможливі: вони чекають на справжню нарізку.
//! Немає рушія, він упав чи не встиг — «Перегляд» працює, як без нього.
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail, ensure};
use gpui::Context;
use slicer::own_engine::Program;

use crate::{
    engine_manager,
    jobs::JobKind,
    plate_strip::PlateStatus,
    widgets::ToastKind,
    workspace::{Page, Workspace},
};

/// Системи, для яких є збірка рушія.
pub(crate) const SUPPORTED: bool = cfg!(all(any(target_os = "linux", windows), target_arch = "x86_64"));
/// Родина в менеджері рушіїв; у списках рушіїв нарізки її немає.
pub(crate) const FAMILY: &str = "slicenv";
/// Версія командного рядка й виводу, яку розуміє цей Slicenv.
const PROTOCOL: &str = "protocol 1";
/// Довше чекати немає сенсу: справжня нарізка вже близько.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Більше стінок чи суцільних шарів рушій не приймає.
const MOST: u32 = 100;

/// Висоти й ширина лінії — мкм; решта — кількість стінок і суцільних шарів.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Settings {
    pub first_layer: u32,
    pub layer: u32,
    pub width: u32,
    pub walls: u32,
    pub top: u32,
    pub bottom: u32,
}

/// Вхід швидкого перегляду, знятий у мить запуску нарізки.
pub(crate) struct Input {
    pub executable: PathBuf,
    pub project: project::Project,
    pub plate: u32,
    pub settings: Settings,
}

/// Готовий G-code; тимчасова тека живе, доки живе це значення.
pub(crate) struct Output {
    pub gcode: PathBuf,
    /// Намальовано й внутрішні периметри та суцільні шари, а не лише зовнішній периметр.
    pub shells: bool,
    _dir: tempfile::TempDir,
}

/// Програма лише для перегляду, яку новіші випуски кладуть поруч із рушієм: швидша й малює ще
/// внутрішні стінки та суцільні шари. Без неї перегляд малює сам рушій — лише зовнішню стінку.
fn viewer(engine: &Path) -> Option<PathBuf> {
    Some(Program::Blood.beside(engine)).filter(|path| path.is_file())
}

/// Найновіша встановлена версія рушія.
pub(crate) fn executable() -> Option<PathBuf> {
    executable_in(&engine_manager::Dirs::default())
}

/// Найновіша встановлена версія: номер і виконуваний файл.
pub(crate) fn newest() -> Option<(String, PathBuf)> {
    newest_in(&engine_manager::Dirs::default())
}

fn executable_in(dirs: &engine_manager::Dirs) -> Option<PathBuf> {
    newest_in(dirs).map(|(_, path)| path)
}

fn newest_in(dirs: &engine_manager::Dirs) -> Option<(String, PathBuf)> {
    if !SUPPORTED {
        return None;
    }
    engine_manager::installed(dirs, FAMILY)
        .into_iter()
        .max_by_key(|(version, _)| crate::packages::version_key_numbers(version))
}

/// Значення параметра профілю в мкм: `"0.2"`, `0.2` або `["0.2", …]`. Відсотки й нуль
/// («автоматично») — `None`.
fn micrometres(value: &serde_json::Value) -> Option<u32> {
    let mm = match value {
        serde_json::Value::Array(list) => return micrometres(list.first()?),
        serde_json::Value::Number(n) => n.as_f64()?,
        serde_json::Value::String(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    let um = (mm * 1000.0).round();
    (1.0..=10_000.0).contains(&um).then_some(um as u32)
}

/// Ціле невід’ємне число параметра профілю: `"3"`, `3` або `["3", …]`.
fn count(value: &serde_json::Value) -> Option<u32> {
    match value {
        serde_json::Value::Array(list) => count(list.first()?),
        serde_json::Value::Number(n) => n.as_u64()?.try_into().ok(),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Налаштування для рушія з ефективних значень процесу; без висоти шару — `None`.
pub(crate) fn settings(value: impl Fn(&str) -> Option<serde_json::Value>) -> Option<Settings> {
    let get = |key: &str| value(key).as_ref().and_then(micrometres);
    let layer = get("layer_height")?;
    let number = |key: &str| value(key).as_ref().and_then(count);
    // Ваза: одна стінка й лише дно.
    let vase = value("spiral_mode").as_ref().and_then(count) == Some(1);
    // Як у рушіях нарізки: шарів стільки, щоб набралася і їхня кількість, і товщина; нуль — без них.
    let shell = |layers: &str, thickness: &str, usual: u32| match number(layers).unwrap_or(usual) {
        0 => 0,
        n => n.max(get(thickness).unwrap_or(0).div_ceil(layer)).min(MOST),
    };
    Some(Settings {
        first_layer: get("initial_layer_print_height").unwrap_or(layer),
        layer,
        width: get("outer_wall_line_width").or_else(|| get("line_width")).unwrap_or(420),
        walls: if vase { 1 } else { number("wall_loops").unwrap_or(2).clamp(1, MOST) },
        top: if vase { 0 } else { shell("top_shell_layers", "top_shell_thickness", 4) },
        bottom: shell("bottom_shell_layers", "bottom_shell_thickness", 3),
    })
}

/// Малює шари пластини; `stop` перевіряється, поки рушій працює, і вбиває його.
pub(crate) fn draw(mut input: Input, stop: impl Fn() -> bool) -> Result<Output> {
    // Як у нарізці: екземпляри, вимкнені для друку, не показуються.
    for object in &mut input.project.objects {
        for instance in &mut object.instances {
            if !instance.printable {
                instance.plate = None;
            }
        }
    }
    let cancelled = || crate::i18n::tr("Скасовано");
    let mesh = input.project.plate_mesh(Some(input.plate))?;
    // Велика модель складається й пишеться довго: застаріле креслення до рушія не доходить.
    ensure!(!stop(), "{}", cancelled());
    ensure!(!mesh.positions.is_empty(), "пластина порожня");
    let dir = tempfile::tempdir()?;
    let (stl, gcode) = (dir.path().join("plate.stl"), dir.path().join("fast.gcode"));
    slicer::own_engine::write_stl(&mesh.positions, &[], &stl)?;
    drop(mesh);
    ensure!(!stop(), "{}", cancelled());
    let viewer = viewer(&input.executable);
    let mut command = paths::host::command(viewer.as_deref().unwrap_or(&input.executable));
    command
        .arg("preview")
        .arg(&stl)
        .arg(&gcode)
        .args(["--first-layer", &input.settings.first_layer.to_string()])
        .args(["--layer", &input.settings.layer.to_string()])
        .args(["--width", &input.settings.width.to_string()]);
    if viewer.is_some() {
        command
            .args(["--walls", &input.settings.walls.to_string()])
            .args(["--top", &input.settings.top.to_string()])
            .args(["--bottom", &input.settings.bottom.to_string()]);
    }
    let mut child = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("рушій швидкого перегляду не запустився")?;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if stop() || started.elapsed() > TIMEOUT {
            child.kill().ok();
            child.wait().ok();
            bail!("{}", cancelled());
        }
        std::thread::sleep(Duration::from_millis(3));
    };
    ensure!(status.success(), "рушій швидкого перегляду: {status}");
    std::fs::remove_file(&stl).ok();
    Ok(Output { gcode, shells: viewer.is_some(), _dir: dir })
}

/// Комірка, у яку фоновий потік кладе готовий G-code для спостерігача нарізки.
pub(crate) type Slot = Arc<Mutex<Option<Output>>>;

/// Малює у фоні. Помилка лише в журналі: користувач просто дочекається справжньої нарізки.
pub(crate) fn spawn(input: Input, stop: impl Fn() -> bool + Send + 'static) -> Slot {
    let slot = Slot::default();
    let result = slot.clone();
    std::thread::spawn(move || {
        let _span = paths::profile::Span::new("slice::fast_preview");
        match draw(input, &stop) {
            Ok(output) => *result.lock().unwrap() = Some(output),
            Err(_) if stop() => {}
            Err(e) => eprintln!("[preview] швидкий перегляд: {e:#}"),
        }
    });
    slot
}

/// Рушій запускається й говорить тією самою версією протоколу.
fn check(executable: &Path) -> Result<()> {
    let output = paths::host::command(executable).arg("--version").output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    ensure!(
        output.status.success() && text.trim_end().ends_with(PROTOCOL),
        "{}",
        crate::i18n::tr("Ця версія рушія швидкого перегляду не підходить до цього Slicenv")
    );
    Ok(())
}

/// Номер найновішого стабільного випуску зі збіркою для цієї системи.
pub(crate) fn latest() -> Result<Option<String>> {
    let releases = engine_manager::family_releases(FAMILY, "stable", 10)?;
    Ok(crate::packages::newest_stable(&releases, FAMILY)
        .filter(|r| crate::packages::recommended_asset(r).is_some())
        .and_then(|r| r["tag"].as_str())
        .map(|tag| engine_manager::clean_tag(tag).to_owned()))
}

/// Програма пакета `package`, якою нарізає `active`: вибір Rattle чи Blood переживає оновлення.
pub(crate) fn same_program(active: &Path, package: &Path) -> PathBuf {
    let path = Program::of(active).beside(package);
    if slicer::own_engine::can_slice(&path) { path } else { package.to_owned() }
}

/// Скільки версій власного рушія лишається після оновлення: нова й попередня, на випадок повернення.
const KEPT: usize = 2;

/// Версії, старші за дві найновіші. Активну не прибирає сам менеджер.
fn outdated(mut versions: Vec<String>) -> Vec<String> {
    versions.sort_by_key(|v| std::cmp::Reverse(crate::packages::version_key_numbers(v)));
    versions.split_off(KEPT.min(versions.len()))
}

fn remove_outdated(dirs: &engine_manager::Dirs) {
    let versions = engine_manager::installed(dirs, FAMILY).into_iter().map(|(version, _)| version).collect();
    for version in outdated(versions) {
        if let Err(e) = engine_manager::remove(dirs, FAMILY, &version) {
            eprintln!("[engines] old version {version} stays: {e:#}");
        }
    }
}

/// Завантажує найновіший стабільний випуск, якщо його ще немає.
fn install() -> Result<()> {
    paths::offline::ensure_online()?;
    let releases = engine_manager::family_releases(FAMILY, "stable", 10)?;
    let release = crate::packages::newest_stable(&releases, FAMILY)
        .with_context(|| crate::i18n::tr("GitHub не знайшов такого випуску"))?;
    let asset = crate::packages::recommended_asset(release)
        .with_context(|| crate::i18n::tr("Для цієї версії немає перевіреної збірки для цієї системи"))?;
    let tag = release["tag"].as_str().unwrap_or_default();
    let version = engine_manager::clean_tag(tag);
    let dirs = engine_manager::Dirs::default();
    if engine_manager::installed(&dirs, FAMILY).iter().any(|(v, _)| v == version) {
        return Ok(());
    }
    engine_manager::run(
        &engine_manager::Op::Install {
            family: FAMILY.into(),
            tag: tag.into(),
            asset_id: asset["id"].as_u64().unwrap_or_default(),
            vendors: Vec::new(),
        },
        &mut |_| {},
        &AtomicBool::new(false),
    )?;
    let fits = engine_manager::installed(&dirs, FAMILY)
        .iter()
        .find(|(v, _)| v == version)
        .context("рушій не встановлено")
        .and_then(|(_, path)| check(path));
    if fits.is_err() {
        engine_manager::remove(&dirs, FAMILY, version).ok();
    } else {
        remove_outdated(&dirs);
    }
    fits
}

impl Workspace {
    /// Перемикач «Швидкий перегляд шарів». Увімкнення завантажує рушій або його новішу версію;
    /// якщо не вдалося, а старої немає, перемикач вимикається.
    pub(crate) fn toggle_fast_preview(&mut self, cx: &mut Context<Self>) {
        if self.fast_preview_installing {
            return;
        }
        self.preferences.fast_preview = !self.fast_preview_on();
        self.save_preferences(cx);
        cx.notify();
        if !self.preferences.fast_preview {
            return;
        }
        self.fast_preview_installing = true;
        let work = cx.background_executor().spawn(async { install() });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                this.fast_preview_installing = false;
                // Новим рушієм — наново, зокрема після креслення, якому рушія бракувало.
                this.instant = Default::default();
                if let Err(e) = result
                    && executable().is_none()
                {
                    this.preferences.fast_preview = false;
                    this.save_preferences(cx);
                    this.toast(
                        ToastKind::Error,
                        crate::tr_format!("Швидкий перегляд не ввімкнено: {error}", error = crate::i18n::tr_error(&e)),
                        cx,
                    );
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// «Оновити» у списку версій: новіша версія рушія, перемикач перегляду лишається як був.
    /// Якщо нарізає стара версія власного рушія, вибір переходить на нову.
    pub(crate) fn update_own_engine(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if self.fast_preview_installing {
            return;
        }
        self.fast_preview_installing = true;
        cx.notify();
        let work = cx.background_executor().spawn(async { install() });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            this.update_in(cx, |this, window, cx| {
                this.fast_preview_installing = false;
                this.instant = Default::default();
                match result {
                    Err(e) => this.toast(ToastKind::Error, crate::i18n::tr_error(&e), cx),
                    Ok(()) => {
                        let old = this.engine.as_ref().filter(|e| e.kind == slicer::EngineKind::Slicenv);
                        if let (Some(old), Some(path)) = (old, executable())
                            && let path = same_program(&old.path, &path)
                            && old.path != path
                        {
                            this.use_engine(slicer::Engine { kind: old.kind, path }, window, cx);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Увімкнено, і рушій на місці (або саме завантажується).
    pub(crate) fn fast_preview_on(&self) -> bool {
        self.preferences.fast_preview && (self.fast_preview_installing || executable().is_some())
    }

    /// Налаштування швидкого перегляду з вибраного процесу й проєкту.
    fn fast_preview_settings(&self) -> Option<Settings> {
        let project = self.project.as_ref()?;
        settings(|key| {
            self.process_editor
                .as_ref()
                .and_then(|e| e.preset.effective_value(key).cloned())
                .or_else(|| project.config.get(key).cloned())
        })
    }

    /// Вхід швидкого перегляду пластини; `None` — вимкнено, немає рушія чи проєкту.
    pub(crate) fn fast_preview_input(&self, plate: u32) -> Option<Input> {
        if !self.preferences.fast_preview || self.plate_to_slice() != Some(plate) {
            return None;
        }
        let project = self.project.clone()?;
        Some(Input { executable: executable()?, project, plate, settings: self.fast_preview_settings()? })
    }

    fn instant_key(&self, plate: u32) -> Option<Key> {
        let stamp = self.slice_stamp(plate);
        Some(Key { plate, epoch: stamp.epoch, content: stamp.content, settings: self.fast_preview_settings()? })
    }

    /// Чи показано швидкий перегляд саме нинішньої пластини: малювати його ще раз ні до чого.
    pub(crate) fn instant_preview_current(&self, plate: u32) -> bool {
        self.instant_displayed() && self.instant.drawn.as_ref().map(|d| d.key) == self.instant_key(plate)
    }

    /// На екрані саме готове креслення, а не попереднє чи контури нарізки.
    fn instant_displayed(&self) -> bool {
        match (&self.preview, self.instant.ready()) {
            (Some(preview), Some(output)) => preview.contours && preview.is_from(&output.gcode),
            _ => false,
        }
    }

    /// Шари ще ненарізаної пластини малюються або читаються, а показати поки нічого.
    pub(crate) fn instant_preview_pending(&self) -> bool {
        self.page == Page::Preview && self.preview.is_none() && (self.instant.drawing() || self.instant.ready().is_some())
    }

    /// Прибирає швидкий перегляд: натомість — попередня нарізка пластини, якщо вона є. Контури, які
    /// показала сама нарізка, належать їй (`early_preview`).
    fn drop_instant_preview(&mut self, cx: &mut Context<Self>) {
        self.instant.drawn = None;
        if self.early_preview.is_none()
            && self.preview.as_ref().is_some_and(|p| p.contours)
            && let Some(plate) = self.plate_to_slice()
        {
            self.show_previous_slice(plate, cx);
        }
    }

    /// «Перегляд» ненарізаної пластини сам показує її шари й оновлює їх після кожної зміни моделі
    /// чи налаштувань. Готову нарізку не чіпає, доки зміни не торкнулися самих шарів. Викликається
    /// щокадру й лише доводить показане до потрібного стану, тож скасоване читання повторюється само.
    pub(crate) fn ensure_instant_preview(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Preview {
            self.instant.drawn.take_if(|d| matches!(d.state, State::Drawing(_)));
            return;
        }
        if !self.preferences.fast_preview {
            self.drop_instant_preview(cx);
            return;
        }
        if self.mid_gesture() || self.preview.as_ref().is_some_and(|p| p.foreign || p.photo_on()) || self.reading_foreign_preview() {
            return;
        }
        let Some(plate) = self.plate_to_slice() else { return };
        let Some(key) = self.instant_key(plate) else { return };
        let loading = self.jobs.is_running(JobKind::GcodePreview);
        let status = self.plate_status(plate);
        match status {
            // Шари показує нарізка (`watch_early_gcode`); готове креслення заповнює лише порожню сцену.
            PlateStatus::Slicing(_) => {
                if self.preview.is_none()
                    && self.early_preview.is_none()
                    && !loading
                    && let Some(output) = self.instant.ready_for(key)
                {
                    let (gcode, shells) = (output.gcode.clone(), output.shells);
                    self.show_instant_preview(gcode, shells, cx);
                }
                return;
            }
            PlateStatus::Sliced => {
                self.instant.sliced = Some(key);
                self.instant.drawn = None;
                return;
            }
            // Картку з причиною відмови шари не заступають.
            PlateStatus::Failed => return self.drop_instant_preview(cx),
            PlateStatus::Unsliced | PlateStatus::Queued | PlateStatus::Stale => {}
        }
        if self.preview.as_ref().is_some_and(|p| !p.contours) && self.instant.sliced == Some(key) {
            // Змінилося те, чого на шарах не видно (температура тощо): шари нарізки ще правдиві.
            return;
        }
        if self.plate_no_work(plate).is_some() {
            self.instant.drawn = None;
            // Сцену без шарів `preview::render` складе сам.
            self.preview.take_if(|p| p.contours);
            return;
        }
        match self.instant.drawn.as_ref().filter(|d| d.key == key).map(|d| &d.state) {
            Some(State::Drawing(_)) => {}
            Some(State::Ready(output)) => {
                let (gcode, shells) = (output.gcode.clone(), output.shells);
                if !loading && !self.instant_displayed() {
                    self.show_instant_preview(gcode, shells, cx);
                }
            }
            Some(State::Failed) => {
                // Старі шари вже не цієї пластини.
                if self.early_preview.is_none() {
                    self.preview.take_if(|p| p.contours);
                }
            }
            None => self.draw_instant_preview(plate, key, cx),
        }
    }

    fn show_instant_preview(&mut self, gcode: PathBuf, shells: bool, cx: &mut Context<Self>) {
        self.instant.shells = shells;
        self.load_instant_preview(gcode, cx);
    }

    fn draw_instant_preview(&mut self, plate: u32, key: Key, cx: &mut Context<Self>) {
        let Some(input) = self.fast_preview_input(plate) else {
            // Рушія немає: до нової зміни не шукати його щокадру.
            self.instant.drawn = Some(Drawn { key, state: State::Failed });
            return;
        };
        let stop = Stop::default();
        let stopped = stop.0.clone();
        // Попереднє креслення, якщо воно ще йде, зупиняється тут (`Stop`).
        self.instant.drawn = Some(Drawn { key, state: State::Drawing(stop) });
        let flag = stopped.clone();
        let work = cx.background_executor().spawn(async move {
            let _span = paths::profile::Span::new("preview::instant");
            draw(input, || flag.load(Ordering::Relaxed))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                // Зупинене креслення вже замінене новішим, навіть якщо стан пластини знову той самий.
                if stopped.load(Ordering::Relaxed) {
                    return;
                }
                let Some(drawn) = &mut this.instant.drawn else { return };
                drawn.state = match result {
                    Ok(output) => State::Ready(output),
                    Err(e) => {
                        eprintln!("[preview] швидкий перегляд: {e:#}");
                        State::Failed
                    }
                };
                // Далі — `ensure_instant_preview` наступного кадру.
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// Усе, від чого залежить швидкий перегляд пластини.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    plate: u32,
    epoch: u64,
    content: u64,
    settings: Settings,
}

/// Зупиняє рушій, щойно його креслення вже нікому не потрібне.
#[derive(Default)]
struct Stop(Arc<AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

enum State {
    /// `Stop` діє через свій `Drop`.
    Drawing(#[allow(dead_code)] Stop),
    Ready(Output),
    Failed,
}

struct Drawn {
    key: Key,
    state: State,
}

/// Перегляд без нарізки (`Workspace::ensure_instant_preview`).
#[derive(Default)]
pub(crate) struct InstantPreview {
    drawn: Option<Drawn>,
    /// Що саме нарізано в показаному G-code.
    sliced: Option<Key>,
    /// Показані шари мають і внутрішні периметри та суцільні шари (`Output::shells`).
    pub(crate) shells: bool,
}

impl InstantPreview {
    pub(crate) fn drawing(&self) -> bool {
        self.drawn.as_ref().is_some_and(|d| matches!(d.state, State::Drawing(_)))
    }

    fn ready(&self) -> Option<&Output> {
        match &self.drawn.as_ref()?.state {
            State::Ready(output) => Some(output),
            _ => None,
        }
    }

    fn ready_for(&self, key: Key) -> Option<&Output> {
        self.ready().filter(|_| self.drawn.as_ref().is_some_and(|d| d.key == key))
    }

    /// Готове креслення не прочиталося: не читати його знову щокадру.
    pub(crate) fn unreadable(&mut self) {
        if let Some(drawn) = self.drawn.as_mut().filter(|d| matches!(d.state, State::Ready(_))) {
            drawn.state = State::Failed;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn settings_come_from_profile_values() {
        let values = json!({"layer_height": "0.16", "initial_layer_print_height": 0.2, "outer_wall_line_width": ["0.42", "0.6"]});
        assert_eq!(
            settings(|k| values.get(k).cloned()),
            Some(Settings { first_layer: 200, layer: 160, width: 420, walls: 2, top: 4, bottom: 3 })
        );
        // Нуль і відсотки в ширині — «автоматично»; без висоти шару різати нічим.
        let values = json!({"layer_height": "0.2", "outer_wall_line_width": "0", "line_width": "105%"});
        assert_eq!(
            settings(|k| values.get(k).cloned()),
            Some(Settings { first_layer: 200, layer: 200, width: 420, walls: 2, top: 4, bottom: 3 })
        );
        assert_eq!(settings(|_| None), None);
        assert_eq!(settings(|k| (k == "layer_height").then(|| json!("nan"))), None);
    }

    #[test]
    fn shells_come_from_profile_values() {
        let shells = |values: serde_json::Value| settings(|k| values.get(k).cloned()).map(|s| (s.walls, s.top, s.bottom));
        // Товщина 1 мм вимагає більше шарів, ніж їхня кількість; нуль шарів — жодного.
        let values = json!({"layer_height": "0.2", "wall_loops": "3", "top_shell_layers": "4", "top_shell_thickness": "1",
            "bottom_shell_layers": 0, "bottom_shell_thickness": "2"});
        assert_eq!(shells(values), Some((3, 5, 0)));
        let values = json!({"layer_height": "0.2", "wall_loops": "0", "top_shell_layers": "9999", "bottom_shell_layers": ["2"]});
        assert_eq!(shells(values), Some((1, 100, 2)));
        let vase = json!({"layer_height": "0.2", "wall_loops": "3", "spiral_mode": "1"});
        assert_eq!(shells(vase), Some((1, 0, 3)));
    }

    fn cube() -> project::Project {
        let mut project = project::Project::default();
        project.add_plate("").unwrap();
        project
            .add_mesh_object("Куб", project::Primitive::Cube.mesh(), 1, [100., 100.], [0., 0.], [200., 200.])
            .unwrap();
        project
    }

    #[cfg(unix)]
    fn script(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("engine");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    fn input(executable: PathBuf, project: project::Project) -> Input {
        Input { executable, project, plate: 1, settings: Settings { first_layer: 250, layer: 200, width: 420, walls: 3, top: 5, bottom: 4 } }
    }

    #[cfg(unix)]
    #[test]
    fn engine_gets_the_plate_as_stl() {
        let dir = tempfile::tempdir().unwrap();
        let exe = script(dir.path(), r#"[ "$1" = preview ] && [ "$4 $5 $6 $7 $8 $9" = "--first-layer 250 --layer 200 --width 420" ] && cp "$2" "$3""#);
        let out = draw(input(exe, cube()), || false).unwrap();
        let copy = dir.path().join("copy.stl");
        std::fs::copy(&out.gcode, &copy).unwrap();
        let read = project::Project::load_stl(&copy).unwrap();
        assert_eq!(read.objects[0].volumes[0].mesh.triangles.len(), 12);
    }

    /// Програму перегляду поруч із рушієм запущено замість нього, і лише вона дістає нові параметри.
    #[cfg(unix)]
    #[test]
    fn viewer_next_to_the_engine_draws_shells() {
        let dir = tempfile::tempdir().unwrap();
        let viewer = script(
            dir.path(),
            r#"shift 3; [ "$*" = "--first-layer 250 --layer 200 --width 420 --walls 3 --top 5 --bottom 4" ]"#,
        );
        std::fs::rename(&viewer, dir.path().join("slicenv-preview")).unwrap();
        let engine = script(dir.path(), "exit 1");
        assert!(draw(input(engine.clone(), cube()), || false).unwrap().shells);
        // Без неї малює сам рушій: лише зовнішній периметр, про що й каже панель.
        std::fs::remove_file(dir.path().join("slicenv-preview")).unwrap();
        script(dir.path(), "exit 0");
        assert!(!draw(input(engine, cube()), || false).unwrap().shells);
    }

    #[test]
    fn an_update_keeps_the_previous_version_and_drops_older_ones() {
        let versions = |list: &[&str]| list.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
        assert_eq!(outdated(versions(&["0.5.9", "0.5.13", "0.5.10", "0.5.2"])), ["0.5.9", "0.5.2"]);
        assert!(outdated(versions(&["0.5.9", "0.5.13"])).is_empty() && outdated(Vec::new()).is_empty());
    }

    /// Застаріле креслення не запускає рушій узагалі.
    #[cfg(unix)]
    #[test]
    fn stopped_drawing_never_starts_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let ran = dir.path().join("ran");
        let exe = script(dir.path(), &format!("touch '{}'", ran.display()));
        assert!(draw(input(exe, cube()), || true).is_err());
        assert!(!ran.exists());
    }

    #[test]
    fn drawing_belongs_to_one_state_of_the_plate() {
        let settings = Settings { first_layer: 200, layer: 200, width: 420, walls: 2, top: 4, bottom: 3 };
        let key = Key { plate: 1, epoch: 1, content: 7, settings };
        let ready = || {
            let dir = tempfile::tempdir().unwrap();
            State::Ready(Output { gcode: dir.path().join("fast.gcode"), shells: true, _dir: dir })
        };
        let mut instant = InstantPreview { drawn: Some(Drawn { key, state: ready() }), ..Default::default() };
        assert!(instant.ready_for(key).is_some());
        for other in [
            Key { plate: 2, ..key },
            Key { epoch: 2, ..key },
            Key { content: 8, ..key },
            Key { settings: Settings { layer: 100, ..settings }, ..key },
        ] {
            assert!(instant.ready_for(other).is_none(), "{other:?}");
        }
        // Нечитний файл удруге не читається.
        instant.unreadable();
        assert!(instant.ready().is_none() && !instant.drawing());

        // Нове креслення зупиняє попереднє, навіть для того самого стану пластини.
        let stop = Stop::default();
        let stopped = stop.0.clone();
        instant.drawn = Some(Drawn { key, state: State::Drawing(stop) });
        assert!(instant.drawing() && !stopped.load(Ordering::Relaxed));
        instant.drawn = Some(Drawn { key, state: State::Drawing(Stop::default()) });
        assert!(stopped.load(Ordering::Relaxed));
    }

    #[cfg(unix)]
    #[test]
    fn failure_cancel_and_empty_plate_give_no_preview() {
        let dir = tempfile::tempdir().unwrap();
        assert!(draw(input(script(dir.path(), "exit 1"), cube()), || false).is_err());
        let started = Instant::now();
        assert!(draw(input(script(dir.path(), "exec sleep 30"), cube()), || true).is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
        // Вимкнене для друку не малюється.
        let mut hidden = cube();
        hidden.objects[0].instances[0].printable = false;
        assert!(draw(input(script(dir.path(), "exit 0"), hidden), || false).is_err());
        assert!(draw(input(dir.path().join("missing"), cube()), || false).is_err());
    }

    /// Справжній рушій: `SLICENV_FAST_PREVIEW_ENGINE=<slicenv-engine>`.
    #[test]
    #[ignore = "потрібен зібраний slicenv-engine"]
    fn real_engine_gives_layers() {
        let exe = PathBuf::from(std::env::var_os("SLICENV_FAST_PREVIEW_ENGINE").unwrap());
        check(&exe).unwrap();
        let project = cube();
        let height = project.plate_mesh(Some(1)).unwrap().positions.iter().map(|p| p[2]).fold(0., f32::max);
        let settings = Settings { first_layer: 200, layer: 200, width: 420, walls: 2, top: 4, bottom: 3 };
        let out = draw(Input { executable: exe, project, plate: 1, settings }, || false).unwrap();
        let toolpath = gcode::parse_file(&out.gcode).unwrap();
        assert_eq!(toolpath.layer_count(), (height / 0.2).round() as usize);
        assert!((toolpath.layers.last().unwrap().z - height).abs() < 1e-3);
        assert!(toolpath.segments.iter().any(|s| s.role == gcode::Role::ExternalPerimeter));
    }
}
