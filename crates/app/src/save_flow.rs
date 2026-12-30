//! Що робить «Зберегти проєкт»: питає шлях чи мовчки пише туди, куди людина вже погодилась.
//!
//! Перше збереження відкритого проєкту завжди відкриває діалог: для безіменного — у теці
//! бібліотеки, для 3MF — з підставленим самим файлом (свідомий перезапис чи інше місце), для
//! STL/OBJ/STEP/G-code — з `<назва>.3mf` поруч. Після вдалого збереження через діалог шлях
//! стає підтвердженим, і Ctrl+S далі пише туди без питань. «Зберегти як…» питає завжди.
//! У діалозі поруч із проєктом є STL: це експорт моделі, а не збереження проєкту.
//! Логіка без GPUI, щоб її можна було перевірити тестами.
use std::path::{Path, PathBuf};

/// Як виконати збереження.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveAction {
    /// Шлях уже підтверджено: писати без діалогу.
    Silent(PathBuf),
    /// Відкрити діалог у `dir` із запропонованим ім’ям `name`.
    Dialog { dir: PathBuf, name: String },
}

/// Вибір між діалогом і тихим збереженням. `path` — відкритий файл (для безіменного — лише
/// запропоноване ім’я), `confirmed` — шлях, який людина вже підтвердила для цього проєкту.
/// `None` — немає що зберігати.
pub fn save_action(
    path: Option<&Path>,
    confirmed: Option<&Path>,
    library_dir: &Path,
    force_dialog: bool,
) -> Option<SaveAction> {
    let path = path?;
    if !force_dialog
        && let Some(confirmed) = confirmed.filter(|p| is_3mf(p))
    {
        return Some(SaveAction::Silent(confirmed.to_path_buf()));
    }
    // «Зберегти як…» після підтвердження пропонує останнє місце збереження, а не вихідну модель.
    let base = confirmed.filter(|p| is_3mf(p)).unwrap_or(path);
    let dir = base
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| library_dir.to_path_buf());
    let stem = base.file_stem().unwrap_or_default().to_string_lossy();
    Some(SaveAction::Dialog { dir, name: format!("{stem}.3mf") })
}

/// Тип файлу в системному діалозі збереження.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveType {
    Project,
    Stl,
    Preset,
    Image,
    /// Нарізана пластина: `.gcode.3mf`.
    Sliced,
    Gcode,
}

impl SaveType {
    /// Останнє розширення: за ним працює фільтр діалогу.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Project | Self::Sliced => "3mf",
            Self::Stl => "stl",
            Self::Preset => "json",
            Self::Image => "png",
            Self::Gcode => "gcode",
        }
    }

    /// Що дописати до імені без розширення.
    fn suffix(self) -> &'static str {
        if self == Self::Sliced { "gcode.3mf" } else { self.extension() }
    }
}

/// Шлях із діалогу → файл, у який справді пишемо, і його тип. `types` — типи діалогу, перший
/// типовий.
///
/// Діалог не каже, який фільтр вибрано, тож вирішує розширення в імені (Windows сам міняє його
/// разом із фільтром). Немає відомого розширення — типовий: `модель.stl` у діалозі самого
/// проєкту стає `модель.3mf` і не перезаписує вихідну модель, а `деталь 1.2` — `деталь 1.2.3mf`.
pub fn resolve_target(target: PathBuf, types: &[SaveType]) -> (PathBuf, SaveType) {
    let extension = target.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if let Some(&kind) = types.iter().find(|t| t.extension() == extension) {
        // Зміна фільтра у Windows міняє лише останнє розширення: `a.gcode.3mf` → `a.gcode.gcode`.
        let doubled = target.file_stem().map(Path::new).and_then(Path::extension);
        if kind == SaveType::Gcode && doubled.is_some_and(|e| e.eq_ignore_ascii_case("gcode")) {
            return (target.with_extension(""), kind);
        }
        return (target, kind);
    }
    let kind = types.first().copied().unwrap_or(SaveType::Project);
    let known = ["", "3mf", "stl", "obj", "step", "stp", "gcode", "json", "png"].contains(&extension.as_str());
    let name = if known { target.file_stem() } else { target.file_name() };
    let mut name = name.unwrap_or_default().to_os_string();
    name.push(".");
    name.push(kind.suffix());
    (target.with_file_name(name), kind)
}

/// Що потрапляє в STL активної пластини: лише об’єкти, доступні для друку.
pub fn printable_on_plate(project: &project::Project, plate: u32) -> Vec<project::InstanceRef> {
    project
        .objects
        .iter()
        .flat_map(|o| {
            o.instances
                .iter()
                .enumerate()
                .filter(move |(_, i)| i.printable && i.plate.unwrap_or(0) == plate)
                .map(move |(instance, _)| project::InstanceRef { object: o.id, instance })
        })
        .collect()
}

/// Ім’я для пластини, збереженої окремо: `<проєкт> — <пластина>.3mf`, без символів, яких
/// не приймають файлові системи.
pub fn plate_file_name(project: &Path, plate: &str) -> String {
    let stem = project.file_stem().unwrap_or_default().to_string_lossy();
    let plate: String = plate
        .chars()
        .map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c })
        .collect();
    format!("{stem} — {}.3mf", plate.trim())
}

/// Чи це той самий файл (з урахуванням посилань і відносних шляхів).
pub fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn is_3mf(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("3mf"))
}

/// Позначки документа, що залежать від запису у файл.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SaveMarks {
    pub edited: bool,
    pub untitled: bool,
    pub save_target: Option<PathBuf>,
}

impl SaveMarks {
    /// Записано — змін немає і місце відоме. Не вдалося — зміни лишаються незбереженими, а
    /// наступний Ctrl+S знову спитає шлях.
    pub(crate) fn after_save(self, saved: bool, target: &Path) -> Self {
        if saved {
            Self { edited: false, untitled: false, save_target: Some(target.to_owned()) }
        } else {
            Self { save_target: None, ..self }
        }
    }
}

/// Записує в `target` лише пластину `plate`. Файл відкритого проєкту (`opened`) не чіпає: у
/// ньому загинули б інші пластини.
pub(crate) fn save_plate(
    project: &project::Project,
    plate: u32,
    opened: &Path,
    target: &Path,
    note: impl FnOnce(&project::Project) -> project::SideNote,
) -> anyhow::Result<()> {
    if same_file(opened, target) {
        anyhow::bail!("це файл відкритого проєкту: інші пластини було б втрачено");
    }
    let mut plate = project.extract_plate(plate)?;
    plate.note = note(&plate);
    plate.save_3mf(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib() -> PathBuf {
        PathBuf::from("/lib")
    }

    #[test]
    fn plate_name_is_a_valid_file_name() {
        assert_eq!(plate_file_name(Path::new("/m/keys.3mf"), "Пластина 2"), "keys — Пластина 2.3mf");
        assert_eq!(plate_file_name(Path::new("keys.3mf"), "a/b: c?"), "keys — a_b_ c_.3mf");
    }

    #[test]
    fn open_project_file_is_recognized() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p.3mf");
        std::fs::write(&file, b"x").unwrap();
        assert!(same_file(&file, &dir.path().join(".").join("p.3mf")));
        assert!(!same_file(&file, &dir.path().join("q.3mf")));
    }

    #[test]
    fn a_failed_save_keeps_the_changes_marked() {
        let target = Path::new("/m/a.3mf");
        let before = SaveMarks { edited: true, untitled: true, save_target: Some("/m/old.3mf".into()) };
        assert_eq!(before.clone().after_save(false, target), SaveMarks { save_target: None, ..before.clone() });
        assert_eq!(before.after_save(true, target), SaveMarks { edited: false, untitled: false, save_target: Some(target.into()) });
    }

    #[test]
    fn a_saved_plate_never_replaces_the_open_project() {
        let dir = tempfile::tempdir().unwrap();
        let (opened, other) = (dir.path().join("a.3mf"), dir.path().join("b.3mf"));
        let mut project = project::Project::default();
        for name in ["перша", "друга"] {
            let plate = project.add_plate(name).unwrap();
            let cube = project::Primitive::Cube.mesh();
            project.add_mesh_object(name, cube, plate, [128.0; 2], [0.0; 2], [256.0; 2]).unwrap();
        }
        project.save_3mf(&opened).unwrap();
        let bytes = std::fs::read(&opened).unwrap();
        assert!(save_plate(&project, 2, &opened, &dir.path().join(".").join("a.3mf"), |_| Default::default()).is_err());
        assert_eq!(std::fs::read(&opened).unwrap(), bytes);
        save_plate(&project, 2, &opened, &other, |_| Default::default()).unwrap();
        let saved = project::Project::load_3mf(&other).unwrap();
        assert_eq!(saved.objects.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), ["друга"]);
    }

    #[test]
    fn nothing_to_save_without_path() {
        assert_eq!(save_action(None, None, &lib(), false), None);
    }

    #[test]
    fn untitled_project_asks_in_library() {
        let path = PathBuf::from("/lib/Без назви.3mf");
        assert_eq!(
            save_action(Some(&path), None, &lib(), false),
            Some(SaveAction::Dialog { dir: lib(), name: "Без назви.3mf".into() })
        );
    }

    #[test]
    fn opened_3mf_asks_with_same_file_first_time() {
        let path = PathBuf::from("/m/box.3mf");
        assert_eq!(
            save_action(Some(&path), None, &lib(), false),
            Some(SaveAction::Dialog { dir: "/m".into(), name: "box.3mf".into() })
        );
    }

    #[test]
    fn opened_stl_suggests_3mf_next_to_it() {
        for model in ["/m/part.stl", "/m/part.STL", "/m/part.obj", "/m/part.step", "/m/part.gcode"] {
            let path = PathBuf::from(model);
            assert_eq!(
                save_action(Some(&path), None, &lib(), false),
                Some(SaveAction::Dialog { dir: "/m".into(), name: "part.3mf".into() }),
                "{model}"
            );
        }
    }

    #[test]
    fn confirmed_path_saves_silently() {
        let path = PathBuf::from("/m/part.stl");
        let confirmed = PathBuf::from("/out/part.3mf");
        assert_eq!(
            save_action(Some(&path), Some(&confirmed), &lib(), false),
            Some(SaveAction::Silent(confirmed))
        );
    }

    #[test]
    fn save_as_always_asks_starting_from_confirmed() {
        let path = PathBuf::from("/m/part.stl");
        let confirmed = PathBuf::from("/out/renamed.3mf");
        assert_eq!(
            save_action(Some(&path), Some(&confirmed), &lib(), true),
            Some(SaveAction::Dialog { dir: "/out".into(), name: "renamed.3mf".into() })
        );
    }

    #[test]
    fn never_silently_writes_non_3mf() {
        // Підтвердженим може бути лише 3MF; інакше — знову діалог.
        let path = PathBuf::from("/m/part.stl");
        assert_eq!(
            save_action(Some(&path), Some(&path), &lib(), false),
            Some(SaveAction::Dialog { dir: "/m".into(), name: "part.3mf".into() })
        );
    }

    fn resolved(target: &str, types: &[SaveType]) -> (String, SaveType) {
        let (path, kind) = resolve_target(target.into(), types);
        // Windows ставить перед назвою зворотну риску.
        (path.to_string_lossy().replace('\\', "/"), kind)
    }

    #[test]
    fn stl_target_is_not_overwritten_by_a_project() {
        for (from, to) in [
            ("/m/part.stl", "/m/part.3mf"),
            ("/m/part.STL", "/m/part.3mf"),
            ("/m/part", "/m/part.3mf"),
            ("/m/part.", "/m/part.3mf"),
            ("/m/part.3MF", "/m/part.3MF"),
            ("/m/part v1.2", "/m/part v1.2.3mf"),
        ] {
            assert_eq!(resolved(from, &[SaveType::Project]), (to.into(), SaveType::Project));
        }
    }

    #[test]
    fn save_as_chooses_the_format_by_extension() {
        let types = [SaveType::Project, SaveType::Stl];
        assert_eq!(resolved("/m/a.3mf", &types), ("/m/a.3mf".into(), SaveType::Project));
        assert_eq!(resolved("/m/a.stl", &types), ("/m/a.stl".into(), SaveType::Stl));
        assert_eq!(resolved("/m/a.STL", &types), ("/m/a.STL".into(), SaveType::Stl));
        assert_eq!(resolved("/m/a", &types), ("/m/a.3mf".into(), SaveType::Project));
        assert_eq!(resolved("/m/a.obj", &types), ("/m/a.3mf".into(), SaveType::Project));
        assert_eq!(resolved("/m/Без назви 0.2", &types), ("/m/Без назви 0.2.3mf".into(), SaveType::Project));
    }

    #[test]
    fn sliced_plate_is_3mf_or_plain_gcode() {
        let types = [SaveType::Sliced, SaveType::Gcode];
        assert_eq!(resolved("/m/a.gcode.3mf", &types), ("/m/a.gcode.3mf".into(), SaveType::Sliced));
        assert_eq!(resolved("/m/a.gcode", &types), ("/m/a.gcode".into(), SaveType::Gcode));
        assert_eq!(resolved("/m/a.gcode.gcode", &types), ("/m/a.gcode".into(), SaveType::Gcode));
        assert_eq!(resolved("/m/a", &types), ("/m/a.gcode.3mf".into(), SaveType::Sliced));
    }

    #[test]
    fn stl_of_a_plate_skips_other_plates_and_unprintable_objects() {
        let mut p = project::Project::default();
        p.add_plate("1").unwrap();
        p.add_plate("2").unwrap();
        let mut add = |plate| {
            p.add_mesh_object("a", project::IndexedMesh::cylinder(5., 5., 8), plate, [100.; 2], [0.; 2], [256.; 2]).unwrap()
        };
        let (first, hidden, other) = (add(1), add(1), add(2));
        p.objects.iter_mut().find(|o| o.id == hidden.object).unwrap().instances[0].printable = false;
        assert_eq!(printable_on_plate(&p, 1), [first]);
        assert_eq!(printable_on_plate(&p, 2), [other]);
    }
}
