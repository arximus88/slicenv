//! Чого рушій про пластину не каже або каже хибно: «порожня» й «не вміщується» в нього — один
//! код, а об’єкт за межами столу він мовчки не друкує. Те саме пояснення для вікна й агента.
use anyhow::{Result, bail, ensure};
use project::{BuildVolume, Fit, InstanceRef, NothingToPrint, Project};
use slicer::{NOTHING_TO_SLICE, PATH_CONFLICT, SliceFailure, SliceOutput, SliceWarning};

/// Скільки об’єктів назвати поіменно, перш ніж узагальнити.
const NAMED: usize = 5;

/// Робоча зона принтера `machine`; `overrides` — незбережені правки його профілю.
pub fn build_volume(
    store: &slicer::PresetStore,
    machine: &str,
    overrides: &serde_json::Map<String, serde_json::Value>,
) -> Option<BuildVolume> {
    let area = crate::render::printable_area(overrides);
    let height = overrides.get("printable_height").and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()));
    let (lo, hi) = area.or_else(|| store.bed_bounds(machine))?;
    Some(BuildVolume { lo, hi, height: height.or_else(|| store.printable_height(machine)) })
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
    let volume = BuildVolume { lo, hi, height: None };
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
    if let Some(failure) = err.downcast_mut::<SliceFailure>()
        && failure.code.is_some_and(|c| NOTHING_TO_SLICE.contains(&c))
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

fn name(project: &Project, key: InstanceRef) -> String {
    project.object(key.object).map_or_else(|_| key.object.to_string(), |o| {
        if o.instances.len() > 1 { format!("{} #{}", o.name, key.instance + 1) } else { o.name.clone() }
    })
}

/// Попередження про об’єкти, яких немає в G-code або які надрукуються один в одному.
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
    out
}

/// Додає до результату нарізки попередження про об’єкти, яких немає в G-code або які
/// надрукуються один в одному. Названі пари замінюють загальне «траєкторії перетинаються»: це те
/// саме, але без імен. Обходить трикутники: не для UI-потоку.
pub fn add_warnings(out: &mut SliceOutput, project: &Project, plate: u32, volume: Option<&BuildVolume>) {
    let overlaps = project.overlapping_instances(plate).unwrap_or_default();
    let own = warnings(project, plate, &overlaps, volume);
    if !overlaps.is_empty() {
        out.warnings.retain(|w| !matches!(w, SliceWarning::Engine(text) if text == PATH_CONFLICT));
    }
    out.warnings.splice(0..0, own.into_iter().map(SliceWarning::Engine));
}

#[cfg(test)]
mod tests {
    use super::*;
    use slicer::FailureKind;

    const VOLUME: BuildVolume = BuildVolume { lo: [0.0; 2], hi: [256.0; 2], height: Some(256.0) };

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
}
