//! «Швидкий перегляд шарів»: власний рушій Slicenv (`slicenv-engine`, окремий репозиторій)
//! малює зовнішню стінку кожного шару за мілісекунди, поки Bambu Studio чи OrcaSlicer ще ріже.
//!
//! Рушій — окремий процес: на вході бінарний STL пластини, на виході G-code з коментарями Bambu
//! лише для показу. Друк і збереження з нього неможливі: вони чекають на справжню нарізку.
//! Немає рушія, він упав чи не встиг — «Перегляд» працює, як без нього.
use std::{
    io::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail, ensure};
use gpui::Context;

use crate::{engine_manager, widgets::ToastKind, workspace::Workspace};

/// Системи, для яких є збірка рушія.
pub(crate) const SUPPORTED: bool = cfg!(all(any(target_os = "linux", windows), target_arch = "x86_64"));
/// Родина в менеджері рушіїв; у списках рушіїв нарізки її немає.
pub(crate) const FAMILY: &str = "slicenv";
/// Версія командного рядка й виводу, яку розуміє цей Slicenv.
const PROTOCOL: &str = "protocol 1";
/// Довше чекати немає сенсу: справжня нарізка вже близько.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Висоти й ширина лінії, мкм.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Settings {
    pub first_layer: u32,
    pub layer: u32,
    pub width: u32,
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
    _dir: tempfile::TempDir,
}

/// Найновіша встановлена версія рушія.
pub(crate) fn executable() -> Option<PathBuf> {
    executable_in(&engine_manager::Dirs::default())
}

fn executable_in(dirs: &engine_manager::Dirs) -> Option<PathBuf> {
    if !SUPPORTED {
        return None;
    }
    engine_manager::installed(dirs, FAMILY)
        .into_iter()
        .max_by_key(|(version, _)| crate::packages::version_key_numbers(version))
        .map(|(_, path)| path)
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

/// Налаштування для рушія з ефективних значень процесу; без висоти шару — `None`.
pub(crate) fn settings(value: impl Fn(&str) -> Option<serde_json::Value>) -> Option<Settings> {
    let get = |key: &str| value(key).as_ref().and_then(micrometres);
    let layer = get("layer_height")?;
    Some(Settings {
        first_layer: get("initial_layer_print_height").unwrap_or(layer),
        layer,
        width: get("outer_wall_line_width").or_else(|| get("line_width")).unwrap_or(420),
    })
}

/// Бінарний STL трикутників у координатах пластини.
fn write_stl(mesh: &project::TriangleSoup, path: &Path) -> Result<()> {
    let count = u32::try_from(mesh.positions.len() / 3)?;
    let mut out = std::io::BufWriter::new(std::fs::File::create(path)?);
    out.write_all(&[0; 80])?;
    out.write_all(&count.to_le_bytes())?;
    for triangle in mesh.positions.as_chunks::<3>().0 {
        let mut record = [0u8; 50];
        for (slot, v) in record[12..48].as_chunks_mut::<4>().0.iter_mut().zip(triangle.iter().flatten()) {
            *slot = v.to_le_bytes();
        }
        out.write_all(&record)?;
    }
    out.flush()?;
    Ok(())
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
    let mesh = input.project.plate_mesh(Some(input.plate))?;
    ensure!(!mesh.positions.is_empty(), "пластина порожня");
    let dir = tempfile::tempdir()?;
    let (stl, gcode) = (dir.path().join("plate.stl"), dir.path().join("fast.gcode"));
    write_stl(&mesh, &stl)?;
    drop(mesh);
    let mut child = paths::host::command(&input.executable)
        .arg("preview")
        .arg(&stl)
        .arg(&gcode)
        .args(["--first-layer", &input.settings.first_layer.to_string()])
        .args(["--layer", &input.settings.layer.to_string()])
        .args(["--width", &input.settings.width.to_string()])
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
            bail!("{}", crate::i18n::tr("Скасовано"));
        }
        std::thread::sleep(Duration::from_millis(3));
    };
    ensure!(status.success(), "рушій швидкого перегляду: {status}");
    std::fs::remove_file(&stl).ok();
    Ok(Output { gcode, _dir: dir })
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

    /// Увімкнено, і рушій на місці (або саме завантажується).
    pub(crate) fn fast_preview_on(&self) -> bool {
        self.preferences.fast_preview && (self.fast_preview_installing || executable().is_some())
    }

    /// Вхід швидкого перегляду пластини; `None` — вимкнено, немає рушія чи проєкту.
    pub(crate) fn fast_preview_input(&self, plate: u32) -> Option<Input> {
        if !self.preferences.fast_preview || self.plate_to_slice() != Some(plate) {
            return None;
        }
        let project = self.project.clone()?;
        let settings = settings(|key| {
            self.process_editor
                .as_ref()
                .and_then(|e| e.preset.effective_value(key).cloned())
                .or_else(|| project.config.get(key).cloned())
        })?;
        Some(Input { executable: executable()?, project, plate, settings })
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
            Some(Settings { first_layer: 200, layer: 160, width: 420 })
        );
        // Нуль і відсотки в ширині — «автоматично»; без висоти шару різати нічим.
        let values = json!({"layer_height": "0.2", "outer_wall_line_width": "0", "line_width": "105%"});
        assert_eq!(
            settings(|k| values.get(k).cloned()),
            Some(Settings { first_layer: 200, layer: 200, width: 420 })
        );
        assert_eq!(settings(|_| None), None);
        assert_eq!(settings(|k| (k == "layer_height").then(|| json!("nan"))), None);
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
        Input { executable, project, plate: 1, settings: Settings { first_layer: 250, layer: 200, width: 420 } }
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
        let settings = Settings { first_layer: 200, layer: 200, width: 420 };
        let out = draw(Input { executable: exe, project, plate: 1, settings }, || false).unwrap();
        let toolpath = gcode::parse_file(&out.gcode).unwrap();
        assert_eq!(toolpath.layer_count(), (height / 0.2).round() as usize);
        assert!((toolpath.layers.last().unwrap().z - height).abs() < 1e-3);
        assert!(toolpath.segments.iter().any(|s| s.role == gcode::Role::ExternalPerimeter));
    }
}
