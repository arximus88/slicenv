//! Чого рушій про пластину не каже або каже хибно: «порожня» й «не вміщується» в нього — один
//! код, а об’єкт за межами столу він мовчки не друкує. Те саме пояснення для вікна й агента.
use anyhow::{Result, bail, ensure};
use project::{BuildVolume, Fit, InstanceRef, Instability, NothingToPrint, Project};
use slicer::{NOTHING_TO_SLICE, PATH_CONFLICT, SliceFailure, SliceOutput, SliceWarning};

/// Скільки об’єктів назвати поіменно, перш ніж узагальнити.
const NAMED: usize = 5;

/// Параметри процесу, від яких залежить, що вміститься й чи встоїть: шари, підкладка, спідниця з
/// каймою, підтримки.
pub const PROCESS_KEYS: &[&str] = &[
    "layer_height",
    "initial_layer_print_height",
    "raft_layers",
    "raft_contact_distance",
    "skirt_loops",
    "skirt_distance",
    "initial_layer_line_width",
    "brim_type",
    "brim_width",
    "enable_support",
];

/// Робоча зона вибраного принтера з вибраним процесом; `overrides` — незбережені правки профілів.
pub fn build_volume(
    store: &slicer::PresetStore,
    selection: &slicer::Selection,
    overrides: &slicer::Overrides,
) -> Option<BuildVolume> {
    let area = crate::render::printable_area(&overrides.machine);
    let (lo, hi) = area.or_else(|| store.bed_bounds(&selection.machine))?;
    let mut machine = store.flatten(slicer::Kind::Machine, &selection.machine).unwrap_or_default();
    machine.extend(overrides.machine.clone());
    let mut process = store.flatten(slicer::Kind::Process, &selection.process).unwrap_or_default();
    process.extend(overrides.process.clone());
    Some(volume_of((lo, hi), &machine, &process))
}

type Config = serde_json::Map<String, serde_json::Value>;

/// Перше число значення: `"0.2"`, `0.2`, `["0.2", …]`. Відсотки — не міліметри.
fn number(config: &Config, key: &str) -> Option<f64> {
    let value = config.get(key)?;
    let value = value.as_array().map_or(Some(value), |a| a.first())?;
    let number = value.as_f64().or_else(|| value.as_str()?.trim().parse().ok())?;
    number.is_finite().then_some(number)
}

/// Значення текстом, як у налаштуваннях об’єкта: `"1"`, `true`, `["0.2", …]`.
fn text(config: &Config, key: &str) -> Option<String> {
    let value = config.get(key)?;
    let value = value.as_array().map_or(Some(value), |a| a.first())?;
    Some(value.as_str().map_or_else(|| value.to_string(), str::to_owned))
}

/// Точки полігонів ключа `key` по полігонах: рушії пишуть їх і окремими рядками, і одним через кому.
fn points(value: &serde_json::Value) -> Vec<[f64; 2]> {
    let texts = value.as_array().map_or_else(|| vec![value], |a| a.iter().collect());
    texts
        .iter()
        .filter_map(|v| v.as_str())
        .flat_map(|s| s.split(','))
        .filter_map(|p| {
            let (x, y) = p.trim().split_once('x')?;
            Some([x.trim().parse().ok()?, y.trim().parse().ok()?])
        })
        .collect()
}

fn bounding(points: &[[f64; 2]]) -> ([f64; 2], [f64; 2]) {
    points.iter().fold(([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]), |(lo, hi), p| {
        ([lo[0].min(p[0]), lo[1].min(p[1])], [hi[0].max(p[0]), hi[1].max(p[1])])
    })
}

fn volume_of((lo, hi): ([f64; 2], [f64; 2]), machine: &Config, process: &Config) -> BuildVolume {
    let mut volume = BuildVolume {
        lo,
        hi,
        height: number(machine, "printable_height").filter(|h| *h > 0.0),
        ..Default::default()
    };
    // Рушій читає зони по чотири точки; прямокутник на весь стіл — помилка профілю, а не зона.
    let mut zone = |key: &str| {
        let points = machine.get(key).map(points).unwrap_or_default();
        for corners in points.as_chunks::<4>().0 {
            let (from, to) = bounding(corners);
            let half = (hi[0] - lo[0]) * (hi[1] - lo[1]) / 2.0;
            if (to[0] - from[0]) * (to[1] - from[1]) < half {
                volume.zones.push(from, to);
            }
        }
    };
    zone("bed_exclude_area");
    if number(process, "enable_wrapping_detection") == Some(1.0) {
        zone("wrapping_exclude_area");
    }
    // Зона екструдера, що дорівнює столу, нічого не обмежує.
    if let Some(areas) = machine.get("extruder_printable_area").and_then(|v| v.as_array()) {
        let areas: Vec<_> = areas.iter().map(points).filter(|p| p.len() >= 4).map(|p| bounding(&p)).collect();
        if let [a, b] = areas[..]
            && a != (lo, hi)
            && b != (lo, hi)
        {
            volume.reach = [Some(a), Some(b)];
        }
    }
    let layer = number(process, "layer_height").filter(|h| *h > 0.0);
    if let Some(height) = layer {
        let first = number(process, "initial_layer_print_height").filter(|h| *h > 0.0).unwrap_or(height);
        let raft = number(process, "raft_layers").filter(|n| *n > 0.0).map_or(0.0, |n| {
            n * height.max(first) + number(process, "raft_contact_distance").unwrap_or(0.1).max(0.0)
        });
        volume.layers = Some(project::Layers { first, height, raft });
    }
    let loops = number(process, "skirt_loops").unwrap_or(0.0);
    if loops > 0.0 {
        let line = number(process, "initial_layer_line_width").filter(|w| *w > 0.0).unwrap_or(0.5);
        let brim = match process.get("brim_type").and_then(|v| v.as_str()) {
            Some("no_brim") => 0.0,
            _ => number(process, "brim_width").unwrap_or(0.0).max(0.0),
        };
        volume.margin = number(process, "skirt_distance").unwrap_or(0.0).max(0.0) + loops * line + brim;
    }
    volume.grip = project::Grip::read(|key| text(process, key));
    volume
}

/// «64», «0.5»: масштаб без зайвого нуля.
pub fn percent_text(percent: f64) -> String {
    format!("{percent}")
}

/// Чому на пластині немає чого різати; це видно без розмірів столу й моделей.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoWork {
    Empty,
    AllDisabled,
}

impl NoWork {
    pub fn of(project: &Project, plate: u32) -> Option<Self> {
        let mut on_plate =
            project.objects.iter().flat_map(|o| &o.instances).filter(|i| i.plate == Some(plate)).peekable();
        if on_plate.peek().is_none() {
            return Some(Self::Empty);
        }
        (!on_plate.any(|i| i.printable)).then_some(Self::AllDisabled)
    }
}

/// Чи є на пластині що різати: рушій про порожню каже лише «файл не прочитано».
pub fn check_plate(project: &Project, plate: u32) -> Result<()> {
    ensure!(project.plates.iter().any(|p| p.index == plate), "немає пластини {plate}");
    match NoWork::of(project, plate) {
        Some(NoWork::Empty) => bail!("пластина {plate} порожня: спершу add_model"),
        Some(NoWork::AllDisabled) => bail!("на пластині {plate} друк вимкнено для всіх об’єктів"),
        None => Ok(()),
    }
}

/// «Не вмістилося» для моделі, більшої за сам стіл, — зі справжньою причиною й масштабом.
pub fn explain_no_room(err: anyhow::Error, model: &project::ImportedModel, (lo, hi): ([f64; 2], [f64; 2])) -> anyhow::Error {
    if !err.is::<project::ArrangeCapacity>() {
        return err;
    }
    let mut alone = Project::default();
    let volume = BuildVolume { lo, hi, ..Default::default() };
    let reason = alone.add_plate("").and_then(|plate| {
        alone.add_model(model.clone(), plate, [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0], lo, hi)?;
        Ok(alone.left_out(plate, &volume)?.into_iter().find_map(|(key, fit)| match (fit, alone.instance(key)) {
            (Fit::TooBig(factor), Ok(i)) => Some((name(&alone, key), project::fitting_percent(i, factor))),
            _ => None,
        }))
    });
    match reason {
        Ok(Some((name, percent))) => anyhow::anyhow!(
            "модель «{name}» не вміщується на стіл; найбільший масштаб, з яким влізе, — {} %",
            percent_text(percent)
        ),
        _ => err,
    }
}

/// Заголовок і порада для пластини, на якій немає чого різати.
pub fn explain(reason: &NothingToPrint) -> (&'static str, String) {
    match reason {
        NothingToPrint::Empty => {
            ("На пластині немає що друкувати", "Додайте об’єкти або увімкніть друк для наявних.".into())
        }
        NothingToPrint::AllDisabled => {
            ("Друк вимкнено для всіх об’єктів", "Увімкніть друк хоча б для одного об’єкта пластини.".into())
        }
        NothingToPrint::TooBig { name, percent, .. } => (
            "Модель не вміщується на стіл",
            format!("Зменште «{name}» до {} % або виберіть більший принтер.", percent_text(*percent)),
        ),
        NothingToPrint::Outside => {
            ("Об’єкти стоять поза столом", "Натисніть «Розкласти», щоб повернути їх на пластину.".into())
        }
    }
}

/// Відмова «немає що різати» зі справжньою причиною; решта помилок — як були.
pub fn explain_error(
    mut err: anyhow::Error,
    project: &Project,
    plate: u32,
    volume: Option<&BuildVolume>,
) -> anyhow::Error {
    let Some(failure) = err.downcast_mut::<SliceFailure>() else { return err };
    if failure.code.is_some_and(|c| OUT_OF_REACH.contains(&c)) || too_tall(failure) {
        let left = volume.and_then(|v| project.left_out(plate, v).ok()).unwrap_or_default();
        if let Some((title, hint)) = out_of_reach(failure, project, &left) {
            failure.title = title;
            failure.hint = hint.into();
        }
    } else if failure.code.is_some_and(|c| NOTHING_TO_SLICE.contains(&c))
        && let Some(volume) = volume
        && let Ok(Some(reason)) = project.nothing_to_print(plate, volume)
    {
        let (title, hint) = explain(&reason);
        failure.title = title;
        failure.hint = hint.into();
        if reason != NothingToPrint::Empty {
            // «One of the plate is empty» про пластину з моделлю — неправда.
            failure.reason.clear();
        }
    }
    err
}

/// Коди рушія «друк виходить за дозволене»: який саме край — він каже лише в журналі.
const OUT_OF_REACH: &[i32] = &[-52, -64, -66, -102, -104];

/// Причина — висота: Orca каже це текстом, Bambu Studio — бітом 3 у журналі.
fn too_tall(failure: &SliceFailure) -> bool {
    let texts = || failure.details.iter().chain([&failure.reason]);
    texts().any(|t| t.contains("maximum build volume height"))
        || failure.code == Some(-104)
            && texts().any(|t| {
                t.rsplit_once("error_code = ").is_some_and(|(_, bits)| {
                    let digits: String = bits.trim().chars().take_while(char::is_ascii_digit).collect();
                    digits.parse::<u32>().is_ok_and(|bits| bits & 0b1100 == 0b1000)
                })
            })
}

fn out_of_reach(failure: &SliceFailure, project: &Project, left: &[(InstanceRef, Fit)]) -> Option<(&'static str, String)> {
    let big = left.iter().find_map(|(key, fit)| match (fit, project.instance(*key)) {
        (Fit::TooBig(factor), Ok(i)) => Some((key, project::fitting_percent(i, *factor))),
        _ => None,
    });
    if let Some((key, percent)) = big {
        return Some((
            "Модель не вміщується на стіл",
            format!("Зменште «{}» до {} % або виберіть більший принтер.", name(project, *key), percent_text(percent)),
        ));
    }
    if too_tall(failure) {
        return Some((
            "Друк вищий за принтер",
            "Останній шар виходить за найбільшу висоту. Зменште модель на 1 % або вимкніть підкладку.".into(),
        ));
    }
    let (key, fit) = left.first()?;
    let name = name(project, *key);
    Some(match fit {
        Fit::Excluded => (
            "Модель у зоні, де принтер не друкує",
            format!("Натисніть «Розкласти», щоб пересунути «{name}»."),
        ),
        _ => ("Модель за краєм столу", format!("Натисніть «Розкласти», щоб повернути «{name}» на пластину.")),
    })
}

fn name(project: &Project, key: InstanceRef) -> String {
    project.object(key.object).map_or_else(|_| key.object.to_string(), |o| {
        let name = match project.objects.iter().position(|x| x.id == o.id) {
            Some(i) if o.name.trim().is_empty() => format!("Об’єкт {}", i + 1),
            _ => o.name.clone(),
        };
        if o.instances.len() > 1 { format!("{name} #{}", key.instance + 1) } else { name }
    })
}

/// Попередження про об’єкти, яких немає в G-code, які надрукуються один в одному або можуть упасти.
fn warnings(project: &Project, plate: u32, overlaps: &[(InstanceRef, InstanceRef)], volume: Option<&BuildVolume>) -> Vec<String> {
    let mut out = Vec::new();
    let left = volume.and_then(|v| project.left_out(plate, v).ok()).unwrap_or_default();
    for (key, fit) in left.iter().take(NAMED) {
        let name = name(project, *key);
        out.push(match (fit, project.instance(*key)) {
            (Fit::TooBig(factor), Ok(instance)) => {
                let percent = percent_text(project::fitting_percent(instance, *factor));
                format!("«{name}» не надрукується: не вміщується на стіл. Зменште до {percent} %.")
            }
            (Fit::Excluded, _) => {
                format!("«{name}» стоїть у зоні, де принтер не друкує. Натисніть «Розкласти».")
            }
            _ => format!("«{name}» може не надрукуватися: стоїть за краєм столу. Натисніть «Розкласти»."),
        });
    }
    if left.len() > NAMED {
        out.push(format!("За краєм столу ще об’єктів: {}. Натисніть «Розкласти».", left.len() - NAMED));
    }
    for (a, b) in overlaps.iter().take(NAMED) {
        out.push(format!(
            "«{}» і «{}» займають одне місце й надрукуються один в одному. Натисніть «Розкласти».",
            name(project, *a),
            name(project, *b)
        ));
    }
    if overlaps.len() > NAMED {
        out.push(format!("Ще пар об’єктів, що перетинаються: {}. Натисніть «Розкласти».", overlaps.len() - NAMED));
    }
    let unstable = volume
        .and_then(|v| v.grip)
        .map(|grip| project.unstable(plate, &grip, &mut Default::default()))
        .unwrap_or_default();
    for (key, why) in unstable.iter().take(NAMED) {
        let name = name(project, *key);
        out.push(match why {
            Instability::Tips => format!(
                "«{name}» може перекинутися: центр мас суцільної деталі за межами опори. Покладіть деталь на іншу грань, додайте кайму або підтримки."
            ),
            Instability::Narrow => format!(
                "«{name}» має малу опору для своєї висоти: сопло може відірвати деталь від столу. Покладіть деталь на іншу грань, додайте кайму або підтримки."
            ),
        });
    }
    if unstable.len() > NAMED {
        out.push(format!("Ще нестійких об’єктів: {}. Додайте кайму або підтримки.", unstable.len() - NAMED));
    }
    out
}

/// Додає до результату нарізки попередження про об’єкти, яких немає в G-code або які
/// надрукуються один в одному, і про паузи, яких рушій не вставив. Названі пари замінюють загальне «траєкторії перетинаються»: це те
/// саме, але без імен. Обходить трикутники: не для UI-потоку.
pub fn add_warnings(out: &mut SliceOutput, project: &Project, plate: u32, volume: Option<&BuildVolume>) {
    let overlaps = project.overlapping_instances(plate).unwrap_or_default();
    let mut own = warnings(project, plate, &overlaps, volume);
    let events: Vec<_> = project.layer_events(plate).into_iter().map(|(_, event)| event).collect();
    own.extend(crate::layer_events::warnings(&events, project.plate_filaments(plate).len() > 1, &out.gcode_3mf.with_file_name(format!("plate_{plate}.gcode"))));
    if !overlaps.is_empty() {
        out.warnings.retain(|w| !matches!(w, SliceWarning::Engine(text) if text == PATH_CONFLICT));
    }
    out.warnings.splice(0..0, own.into_iter().map(SliceWarning::Engine));
}

#[cfg(test)]
mod tests {
    use super::*;
    use slicer::FailureKind;

    static VOLUME: std::sync::LazyLock<BuildVolume> = std::sync::LazyLock::new(|| BuildVolume {
        hi: [256.0; 2],
        height: Some(256.0),
        ..Default::default()
    });

    fn cube(project: &mut Project, name: &str, size: f64, at: [f64; 2]) -> InstanceRef {
        let key = project.add_mesh_object(name, project::Primitive::Cube.mesh(), 1, at, VOLUME.lo, VOLUME.hi).unwrap();
        let now = project.instance_bounds(key).unwrap().unwrap().size().x;
        project.scale(key, project::DVec3::splat(size / now)).unwrap();
        key
    }

    fn refusal(project: &Project) -> SliceFailure {
        let failure = SliceFailure {
            kind: FailureKind::Model,
            code: Some(NOTHING_TO_SLICE[0]),
            title: "На пластині немає що друкувати",
            hint: "".into(),
            reason: "One of the plate is empty".into(),
            ..blank()
        };
        explain_error(failure.into(), project, 1, Some(&VOLUME)).downcast().unwrap()
    }

    fn blank() -> SliceFailure {
        SliceFailure {
            kind: FailureKind::Model,
            code: None,
            signal: None,
            title: "",
            hint: "".into(),
            reason: String::new(),
            details: Vec::new(),
            log: Default::default(),
            engine: String::new(),
            crashed: false,
            safe_mode_exhausted: false,
        }
    }

    /// Рушій на обидві пластини каже «plate is empty» з одним кодом.
    #[test]
    fn an_empty_plate_and_a_model_too_big_get_different_reasons() {
        let mut project = Project::default();
        project.add_plate("").unwrap();
        assert_eq!(refusal(&project).title, "На пластині немає що друкувати");
        assert_eq!(refusal(&project).reason, "One of the plate is empty");
        cube(&mut project, "плита", 400.0, [128.0; 2]);
        let big = refusal(&project);
        assert_eq!(big.title, "Модель не вміщується на стіл");
        assert!(big.hint.contains("«плита»") && big.hint.contains(" % "), "{}", big.hint);
        assert!(big.reason.is_empty(), "{}", big.reason);
    }

    #[test]
    fn what_the_engine_drops_or_merges_is_named() {
        let mut project = Project::default();
        project.add_plate("").unwrap();
        cube(&mut project, "підставка", 40.0, [60.0; 2]);
        let mut out = SliceOutput {
            gcode_3mf: Default::default(),
            print_time: Default::default(),
            filament_grams: 0.0,
            layer_height: 0.2,
            warnings: vec![SliceWarning::Engine(PATH_CONFLICT.into())],
            elapsed: Default::default(),
            compatibility_note: None,
        };
        let engine_only = out.clone();
        add_warnings(&mut out, &project, 1, Some(&VOLUME));
        assert_eq!(out.warnings, engine_only.warnings, "добре розкладена пластина нічого не додає");
        cube(&mut project, "бирка", 20.0, [60.0; 2]);
        cube(&mut project, "плита", 400.0, [128.0; 2]);
        let off = cube(&mut project, "вимкнений", 20.0, [60.0; 2]);
        project.set_printable(off, false).unwrap();
        add_warnings(&mut out, &project, 1, Some(&VOLUME));
        let text: Vec<String> = out.warnings.iter().map(ToString::to_string).collect();
        assert!(text[0].contains("«плита» не надрукується"), "{text:?}");
        assert!(text.iter().any(|t| t.contains("«підставка» і «бирка»")), "{text:?}");
        assert!(!text.iter().any(|t| t.contains("вимкнений") || t == PATH_CONFLICT), "{text:?}");
    }

    #[test]
    fn an_empty_plate_and_disabled_objects_are_different_reasons() {
        let mut project = project::Project::default();
        let plate = project.add_plate("").unwrap();
        assert_eq!(NoWork::of(&project, plate), Some(NoWork::Empty));
        let mesh = project::Primitive::Cube.mesh();
        let cube = project.add_mesh_object("куб", mesh, plate, [128.0; 2], [0.0; 2], [256.0; 2]).unwrap();
        assert_eq!(NoWork::of(&project, plate), None);
        project.set_printable(cube, false).unwrap();
        assert_eq!(NoWork::of(&project, plate), Some(NoWork::AllDisabled));
        assert_eq!(NoWork::of(&project, plate + 1), Some(NoWork::Empty));
    }

    #[test]
    fn a_model_larger_than_the_bed_is_not_a_full_plate() {
        let mut source = Project::default();
        source.add_plate("").unwrap();
        cube(&mut source, "плита", 400.0, [128.0; 2]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("плита.3mf");
        source.save_3mf(&path).unwrap();
        let model = project::read_model(&path).unwrap();
        let capacity = || anyhow::Error::new(project::ArrangeCapacity { fitted: 0, total: 1 });
        let bed = (VOLUME.lo, VOLUME.hi);
        let text = explain_no_room(capacity(), &model, bed).to_string();
        assert!(text.contains("не вміщується на стіл") && text.contains(" %"), "{text}");
        let roomy = explain_no_room(capacity(), &model, ([0.0; 2], [500.0; 2]));
        assert!(roomy.is::<project::ArrangeCapacity>(), "{roomy}");
    }

    fn config(value: serde_json::Value) -> Config {
        value.as_object().unwrap().clone()
    }

    /// Ті самі ключі рушії пишуть по-різному: окремими точками, одним рядком, числом чи масивом.
    #[test]
    fn the_volume_reads_zones_layers_and_skirt_from_the_profiles() {
        let bed = ([0.0; 2], [256.0; 2]);
        let process = config(serde_json::json!({
            "layer_height": "0.24", "initial_layer_print_height": 0.2, "raft_layers": "0",
            "skirt_loops": "2", "skirt_distance": "3", "initial_layer_line_width": "0.5", "brim_type": "no_brim",
            "brim_width": "5",
        }));
        for area in [serde_json::json!(["0x0", "18x0", "18x28", "0x28"]), serde_json::json!(["0x0,18x0,18x28,0x28"])] {
            let machine = config(serde_json::json!({"printable_height": ["250"], "bed_exclude_area": area}));
            let volume = volume_of(bed, &machine, &process);
            assert_eq!(volume.zones.iter().collect::<Vec<_>>(), [([0.0; 2], [18.0, 28.0])]);
            assert_eq!(volume.height, Some(250.0));
            assert_eq!(volume.layers, Some(project::Layers { first: 0.2, height: 0.24, raft: 0.0 }));
            assert_eq!(volume.margin, 4.0);
        }
        // «Без зон» і зона на весь стіл (профіль Anycubic Kobra 3) не забороняють нічого.
        for area in [serde_json::json!(["0x0"]), serde_json::json!(["0x0", "255x0", "255x255", "0x255"])] {
            let volume = volume_of(bed, &config(serde_json::json!({"bed_exclude_area": area})), &Config::new());
            assert!(volume.zones.is_empty());
            assert_eq!((volume.layers, volume.margin), (None, 0.0));
        }
        let areas = serde_json::json!({"extruder_printable_area": ["0x0,325x0,325x320,0x320", "25x0,350x0,350x320,25x320"]});
        let volume = volume_of(([0.0; 2], [350.0, 320.0]), &config(areas), &Config::new());
        assert_eq!(volume.reach[1], Some(([25.0, 0.0], [350.0, 320.0])));
    }

    /// «Пересуньте об’єкт» не допоможе, коли причина — висота.
    #[test]
    fn a_print_outside_the_printer_gets_its_real_reason() {
        let explain = |project: &Project, code: i32, detail: &str, volume: &BuildVolume| -> SliceFailure {
            let failure = SliceFailure { code: Some(code), title: "старий", details: vec![detail.into()], ..blank() };
            explain_error(failure.into(), project, 1, Some(volume)).downcast().unwrap()
        };
        let draft = BuildVolume { layers: Some(project::Layers { first: 0.2, height: 0.24, raft: 0.0 }), ..*VOLUME };
        let mut project = Project::default();
        project.add_plate("").unwrap();
        cube(&mut project, "ваза", 256.0, [128.0; 2]);
        let bambu = "plate 1: found gcode unprintable! gcode_result->gcode_check_result.error_code = 8";
        let orca = "While the object m itself fits the build volume, its last layer exceeds the maximum build volume height.";
        for (code, detail) in [(-104, bambu), (-51, orca)] {
            let named = explain(&project, code, detail, &draft);
            assert_eq!(named.title, "Модель не вміщується на стіл");
            assert!(named.hint.contains("«ваза» до "), "{}", named.hint);
            // Своїми перевірками причини не знайшли — лишається те, що сказав рушій.
            assert_eq!(explain(&project, code, detail, &VOLUME).title, "Друк вищий за принтер");
        }
        assert_eq!(explain(&project, -104, "error_code = 4", &VOLUME).title, "старий");
        assert_eq!(explain(&project, -51, "інший параметр", &draft).title, "старий");

        let mut zoned = *VOLUME;
        zoned.zones.push([0.0; 2], [18.0, 28.0]);
        let mut project = Project::default();
        project.add_plate("").unwrap();
        cube(&mut project, "куб", 20.0, [15.0; 2]);
        let excluded = explain(&project, -64, "m is too close to exclusion area", &zoned);
        assert_eq!(excluded.title, "Модель у зоні, де принтер не друкує");
        assert!(excluded.hint.contains("«Розкласти»"));
    }

    /// Про падіння — лише коли процес нічим деталь не тримає; налаштування об’єкта важливіші.
    #[test]
    fn an_unstable_part_is_warned_about_unless_the_process_holds_it() {
        let config = |v: serde_json::Value| v.as_object().unwrap().clone();
        let volume = |brim: &str, support: &str| {
            let process = config(serde_json::json!({
                "layer_height": "0.2", "initial_layer_print_height": "0.2", "brim_type": brim, "brim_width": "5",
                "enable_support": support, "raft_layers": "0",
            }));
            volume_of((VOLUME.lo, VOLUME.hi), &Config::new(), &process)
        };
        let mut project = Project::default();
        project.add_plate("").unwrap();
        let rod = project::IndexedMesh::cylinder(4.0, 100.0, 64);
        project.add_mesh_object("щогла", rod, 1, [100.0; 2], VOLUME.lo, VOLUME.hi).unwrap();
        let told = |project: &Project, volume: &BuildVolume| warnings(project, 1, &[], Some(volume));
        let texts = told(&project, &volume("no_brim", "0"));
        assert!(matches!(&texts[..], [text] if text.starts_with("«щогла» має малу опору")), "{texts:?}");
        for held in [volume("auto_brim", "0"), volume("outer_only", "0"), volume("no_brim", "1"), volume("brim_ears", "0"), *VOLUME] {
            assert_eq!(told(&project, &held), Vec::<String>::new());
        }
        project.objects[0].config.insert("brim_type".into(), "no_brim".into());
        assert_eq!(told(&project, &volume("outer_only", "0")).len(), 1);
    }
}
