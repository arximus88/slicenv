//! Теки з моделями: сканування коренів бібліотеки, стеження за змінами й прев’ю.
//!
//! Сканування й стеження не залежать від gpui: `scan` виконується у фоні, а `Watch` лише
//! сигналізує в канал, що щось змінилось, — дебаунс і пересканування робить UI (`home.rs`).

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

use gpui::{Image, ImageFormat, SharedString};

/// Розширення, які показує бібліотека (порівняння без урахування регістру: `.STL`, `.3MF`).
/// 3MF/STL/OBJ відкриваються як проєкт, G-code — одразу в «Перегляді».
pub const EXTENSIONS: &[&str] = &["3mf", "stl", "obj", "gcode"];
/// Глибина підтек від кореня. Корінь — часто домашня тека, а моделі лежать у
/// `Downloads/<архів>/<модель>/files/…`, тож трьох рівнів (як було) замало.
pub const MAX_DEPTH: usize = 6;
/// Запобіжники від кореня на весь диск: решту просто не показуємо.
const MAX_ENTRIES: usize = 20_000;
const MAX_DIRS: usize = 5_000;
/// Теки, де моделей не буває, а файлів — тисячі (і на Windows вони ще й змінюються щосекунди).
const SKIPPED_DIRS: &[&str] = &[
    "appdata",
    "node_modules",
    "$recycle.bin",
    "system volume information",
    "__pycache__",
];
/// Виконувані файли рушіїв: тека з таким файлом — розпаковане встановлення (portable-архів
/// Orca/Bambu, `bin/` linux-збірки, `Contents/MacOS` бандла). Її STL — столи принтерів і
/// калібрувальні моделі, а не моделі користувача. AppImage сюди навмисно не входить:
/// це один самодостатній файл, і його часто кладуть просто в `Downloads` поруч зі
/// справжніми моделями. Розпакований AppImage (`squashfs-root`) ловить `resources/profiles`.
const ENGINE_EXECUTABLES: &[&str] = &[
    "orca-slicer.exe",
    "orcaslicer.exe",
    "bambu-studio.exe",
    "bambustudio.exe",
    "orca-slicer",
    "bambu-studio",
    "orcaslicer",
    "bambustudio",
];

/// `~/Documents/3d-models`, якщо така тека є. На macOS не перевіряється: сам погляд у
/// `Documents` викликає системний запит на доступ до теки.
fn models_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return None;
    }
    let models = paths::home_dir().join("Documents/3d-models");
    models.is_dir().then_some(models)
}

/// Тека, з якої починаються діалоги відкриття й збереження, доки бібліотека порожня.
pub fn default_dir() -> PathBuf {
    models_dir().unwrap_or_else(paths::home_dir)
}

/// Корені бібліотеки, доки користувач не вибрав своїх. Домашня тека сюди не входить:
/// її обхід — це хвилини читання чужих файлів, а на macOS ще й запити на доступ до
/// музики, фото й робочого столу. Без теки з моделями бібліотека порожня й пропонує вибрати.
pub fn default_roots() -> Vec<PathBuf> {
    models_dir().into_iter().collect()
}

/// Назва теки для заголовка: остання складова шляху (`C:\` і `/` — як є).
pub fn dir_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

pub struct Entry {
    pub path: PathBuf,
    /// Індекс кореня в `Workspace::library_roots`.
    pub root: usize,
    pub name: SharedString,
    pub details: SharedString,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub thumbnail: Option<Arc<Image>>,
}

impl Entry {
    /// Той самий файл без змін: прев’ю можна взяти зі старого запису.
    pub fn same_file(&self, other: &Entry) -> bool {
        self.path == other.path && self.size == other.size && self.modified == other.modified
    }
}

/// Нещодавні файли для «Головної»: ті, що є на диску, у тому самому порядку, з прев’ю.
/// Видалені чи недоступні (від’єднаний диск) просто не показуються.
pub fn recent_entries(paths: &[PathBuf], limit: usize) -> Vec<Entry> {
    paths
        .iter()
        .filter_map(|path| {
            let meta = fs::metadata(path).ok().filter(fs::Metadata::is_file)?;
            Some(Entry {
                path: path.clone(),
                root: usize::MAX,
                name: display_name(path).into(),
                details: path.parent().map(dir_name).unwrap_or_default().into(),
                size: meta.len(),
                modified: meta.modified().ok(),
                thumbnail: load_thumbnail(path),
            })
        })
        .take(limit)
        .collect()
}

/// Результат сканування всіх коренів.
#[derive(Default)]
pub struct Scan {
    pub entries: Vec<Entry>,
    /// Усі пройдені теки (з коренями) — для стеження на Linux і фільтра подій.
    pub dirs: Vec<PathBuf>,
    /// Спрацював запобіжник `MAX_ENTRIES`/`MAX_DIRS`.
    pub truncated: bool,
    /// Пропущені встановлення рушіїв під коренями — щоб watcher не реагував на зміни в них.
    pub skipped: Vec<PathBuf>,
}

/// Файл, який показує бібліотека.
pub fn is_library_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| {
        let e = e.to_string_lossy();
        EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x))
    })
}

/// Тека, яку сканування оминає: приховані (`.git`, `.cache`) і службові.
fn skipped_name(name: &str) -> bool {
    name.starts_with('.') || SKIPPED_DIRS.iter().any(|s| name.eq_ignore_ascii_case(s))
}

/// Windows: приховані й системні теки (`AppData`, з’єднання «Мои документы» в старих профілях).
#[cfg(windows)]
fn hidden_by_attributes(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    meta.file_attributes() & (HIDDEN | SYSTEM) != 0
}
#[cfg(not(windows))]
fn hidden_by_attributes(_: &fs::Metadata) -> bool {
    false
}

/// Бандл рушія на macOS: `OrcaSlicer.app`, `BambuStudio.app`.
fn engine_bundle_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".app") && (name.contains("orca") || name.contains("bambu"))
}

/// Тека — встановлення рушія: поруч виконуваний файл рушія або `resources/profiles`.
/// Імена й тип беремо з уже прочитаних записів теки (без stat на Linux і Windows);
/// додатковий stat — лише для `resources/profiles`, коли поруч є `resources`.
fn is_engine_install(items: &[fs::DirEntry]) -> bool {
    items.iter().any(|item| {
        let name = item.file_name();
        let name = name.to_string_lossy();
        if ENGINE_EXECUTABLES
            .iter()
            .any(|e| name.eq_ignore_ascii_case(e))
        {
            return item.file_type().is_ok_and(|t| !t.is_dir());
        }
        name.eq_ignore_ascii_case("resources") && item.path().join("profiles").is_dir()
    })
}

/// Підтримувані моделі в усіх `roots` (до `MAX_DEPTH` рівнів), за абеткою.
pub fn scan(roots: &[PathBuf]) -> Scan {
    scan_with(roots, &crate::engine_manager::engines_dir())
}

/// `scan` з явною текою рушіїв менеджера (у тестах — тимчасова).
fn scan_with(roots: &[PathBuf], engines: &Path) -> Scan {
    let mut out = Scan::default();
    for (index, root) in roots.iter().enumerate() {
        out.dirs.push(root.clone());
        // Корінь, який вибрав користувач, не перевіряємо: навіть усередині теки рушія.
        walk(index, root, root, engines, 0, &mut out);
    }
    out.entries.sort_by_cached_key(|e| e.name.to_lowercase());
    out
}

fn walk(index: usize, root: &Path, dir: &Path, engines: &Path, depth: usize, out: &mut Scan) {
    let Ok(read) = fs::read_dir(dir) else { return };
    let items: Vec<fs::DirEntry> = read.flatten().collect();
    if depth > 0 {
        if is_engine_install(&items) {
            out.skipped.push(dir.to_path_buf());
            return;
        }
        out.dirs.push(dir.to_path_buf());
    }
    let mut subdirs = Vec::new();
    for item in items {
        let path = item.path();
        // Без переходу за посиланнями: символьні посилання й з’єднання могли б зациклити обхід.
        let Ok(meta) = item.metadata() else { continue };
        if meta.is_dir() {
            let name = item.file_name();
            let name = name.to_string_lossy();
            if depth >= MAX_DEPTH || skipped_name(&name) || hidden_by_attributes(&meta) {
                continue;
            }
            if path == engines || engine_bundle_name(&name) {
                out.skipped.push(path);
            } else {
                subdirs.push(path);
            }
            continue;
        }
        if !meta.is_file() || !is_library_file(&path) {
            continue;
        }
        if out.entries.len() >= MAX_ENTRIES {
            out.truncated = true;
            return;
        }
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_uppercase())
            .unwrap_or_default();
        // Тека відносно кореня — у підписі картки й для пошуку за текою.
        let folder = path
            .parent()
            .and_then(|p| p.strip_prefix(root).ok())
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| format!(" · {}", p.display()))
            .unwrap_or_default();
        out.entries.push(Entry {
            name: display_name(&path).into(),
            details: format!("{ext} · {}{folder}", human_size(meta.len())).into(),
            root: index,
            size: meta.len(),
            modified: meta.modified().ok(),
            path,
            thumbnail: None,
        });
    }
    for sub in subdirs {
        if out.dirs.len() >= MAX_DIRS {
            out.truncated = true;
            return;
        }
        walk(index, root, &sub, engines, depth + 1, out);
    }
}

/// Чи стосується зміна `path` бібліотеки: файл моделі, відома або нова тека в межах
/// глибини, не в прихованій/службовій теці й не в пропущеному встановленні рушія (`skipped`).
/// Решта (кеші браузера, `.crdownload`, AppData, столи принтерів Orca) пересканування не
/// викликає.
pub fn is_relevant(
    roots: &[PathBuf],
    known_dirs: &HashSet<PathBuf>,
    skipped: &[PathBuf],
    path: &Path,
) -> bool {
    roots
        .iter()
        .any(|root| relevant_under(root, known_dirs, skipped, path))
}

fn relevant_under(
    root: &Path,
    known_dirs: &HashSet<PathBuf>,
    skipped: &[PathBuf],
    path: &Path,
) -> bool {
    let Ok(rest) = path.strip_prefix(root) else {
        return false;
    };
    // Лише вкладені в корінь: корінь усередині теки рушія користувач вибрав сам.
    if skipped
        .iter()
        .any(|s| s.as_path() != root && s.starts_with(root) && path.starts_with(s))
    {
        return false;
    }
    let parts: Vec<_> = rest.components().collect();
    if parts.is_empty() {
        return true;
    }
    // Усі теки на шляху (без останньої складової) мають пройти той самий фільтр, що й `walk`.
    if parts.len() > MAX_DEPTH + 1
        || parts[..parts.len() - 1]
            .iter()
            .any(|c| skipped_name(&c.as_os_str().to_string_lossy()))
    {
        return false;
    }
    let last = parts[parts.len() - 1].as_os_str().to_string_lossy();
    if is_library_file(path) {
        return true;
    }
    // Тека: відома (видалили чи перейменували) або нова.
    !skipped_name(&last) && (known_dirs.contains(path) || path.is_dir())
}

/// MakerWorld зберігає пробіли як `+`: «Sazanami+I+·+250mm» → «Sazanami I · 250mm».
fn display_name(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    stem.replace('+', " ")
}

fn human_size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 => crate::tr_format!("{:.1} МБ", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => crate::tr_format!("{} КБ", b >> 10),
        b => crate::tr_format!("{b} Б"),
    }
}

/// Швидке читання готового або кешованого PNG-прев’ю (без важкого рендеру).
pub fn load_thumbnail_fast(path: &Path) -> Option<Arc<Image>> {
    viewer::thumbnail_cached(path).map(|png| Arc::new(Image::from_bytes(ImageFormat::Png, png)))
}

/// Читає PNG-прев’ю або генерує його у фоні через wgpu-рендерер. Для G-code й OBJ
/// рендерера немає — лише сусідній PNG.
pub fn load_thumbnail(path: &Path) -> Option<Arc<Image>> {
    let renderable = path.extension().is_some_and(|e| {
        viewer::SUPPORTED_EXTENSIONS
            .iter()
            .any(|x| e.eq_ignore_ascii_case(x))
    });
    if !renderable {
        return load_thumbnail_fast(path);
    }
    viewer::thumbnail(path).map(|png| Arc::new(Image::from_bytes(ImageFormat::Png, png)))
}

/// Відкрити теку в системному файловому менеджері.
pub fn open_folder(path: &Path) -> anyhow::Result<()> {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    paths::host::command(program)
        .arg(path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(())
}

/// Вигляд бібліотеки на «Головній»; запам’ятовується в налаштуваннях.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    #[default]
    Grid,
    List,
}

/// Порядок карток бібліотеки; запам’ятовується в налаштуваннях.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    /// За абеткою, без урахування регістру.
    #[default]
    Name,
    /// Найновіші зверху; файли без дати — наприкінці.
    Modified,
    /// Найбільші зверху.
    Size,
}

impl Sort {
    pub const ALL: [Sort; 3] = [Sort::Name, Sort::Modified, Sort::Size];

    pub fn label(self) -> &'static str {
        match self {
            Sort::Name => "Назва",
            Sort::Modified => "Дата зміни",
            Sort::Size => "Розмір",
        }
    }
}

/// Сортує записи бібліотеки; за однакового ключа — за назвою, потім за шляхом (порядок сталий).
pub fn sort_entries(items: &mut [(usize, &Entry)], sort: Sort) {
    use std::cmp::Reverse;
    let name = |e: &Entry| (e.name.to_lowercase(), e.path.clone());
    match sort {
        Sort::Name => items.sort_by_cached_key(|(_, e)| name(e)),
        Sort::Modified => {
            items.sort_by_cached_key(|(_, e)| (e.modified.is_none(), Reverse(e.modified), name(e)))
        }
        Sort::Size => items.sort_by_cached_key(|(_, e)| (Reverse(e.size), name(e))),
    }
}

/// Пластина моделі в бічній панелі.
#[derive(Default)]
pub struct PlateDetails {
    /// Номер пластини в 3MF (з 1); 0 — модель без пластин (STL, OBJ).
    pub number: u32,
    pub name: String,
    /// Габарити X × Y × Z, мм (за частинами, без модифікаторів).
    pub size: Option<[f64; 3]>,
    pub triangles: usize,
    pub objects: usize,
    /// Мініатюра пластини з 3MF (`Metadata/plate_N.png`).
    pub image: Option<Arc<Image>>,
}

/// Філамент проєкту 3MF: назва профілю й колір.
#[derive(Clone, Debug, PartialEq)]
pub struct Filament {
    pub name: String,
    pub color: Option<[u8; 3]>,
}

/// Те, що бічна панель показує про вибрану модель. Рахується у фоні (`read_details`).
#[derive(Default)]
pub struct Details {
    pub plates: Vec<PlateDetails>,
    /// Усього об’єктів у файлі.
    pub objects: usize,
    pub printer: Option<String>,
    pub process: Option<String>,
    pub filaments: Vec<Filament>,
    /// Геометрію прочитати не вдалося (деталі з метаданих усе одно показуються).
    pub error: Option<String>,
}

/// `#RRGGBB` або `#RRGGBBAA` → RGB.
fn parse_hex_color(text: &str) -> Option<[u8; 3]> {
    let hex = text.trim().strip_prefix('#')?;
    if hex.len() != 6 && hex.len() != 8 {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// Рядок або перший елемент масиву з `project_settings.config`.
fn config_text(config: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<String> {
    let value = config.get(key)?;
    let text = match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(a) => a.first()?.as_str()?.to_owned(),
        _ => return None,
    };
    let text = text.trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn config_list(config: &serde_json::Map<String, serde_json::Value>, key: &str) -> Vec<String> {
    match config.get(key) {
        Some(serde_json::Value::Array(a)) => a
            .iter()
            .map(|v| v.as_str().unwrap_or_default().trim().to_owned())
            .collect(),
        Some(serde_json::Value::String(s)) => s.split(';').map(|s| s.trim().to_owned()).collect(),
        _ => Vec::new(),
    }
}

/// Філаменти з налаштувань проєкту: назва профілю (або тип) і колір слота.
fn filaments_from(config: &serde_json::Map<String, serde_json::Value>) -> Vec<Filament> {
    let names = config_list(config, "filament_settings_id");
    let types = config_list(config, "filament_type");
    let colors = config_list(config, "filament_colour");
    let count = names.len().max(colors.len()).max(types.len());
    (0..count)
        .map(|i| Filament {
            name: names
                .get(i)
                .filter(|n| !n.is_empty())
                .or_else(|| types.get(i))
                .cloned()
                .unwrap_or_default(),
            color: colors.get(i).and_then(|c| parse_hex_color(c)),
        })
        .filter(|f| !f.name.is_empty() || f.color.is_some())
        .collect()
}

/// Рамка й кількість трикутників набору точок трикутників (по три на трикутник).
fn soup_stats(positions: &[[f32; 3]]) -> (Option<[f64; 3]>, usize) {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in positions {
        for axis in 0..3 {
            lo[axis] = lo[axis].min(f64::from(p[axis]));
            hi[axis] = hi[axis].max(f64::from(p[axis]));
        }
    }
    let size = lo
        .iter()
        .all(|v| v.is_finite())
        .then(|| [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]]);
    (size, positions.len() / 3)
}

/// Номер із `Metadata/plate_N.png` (без `_small`, `no_light` тощо).
fn plate_png_number(name: &str) -> Option<u32> {
    name.strip_prefix("Metadata/plate_")?
        .strip_suffix(".png")?
        .parse()
        .ok()
}

/// Мініатюри пластин і `project_settings.config` прямо з ZIP — без розбору сіток.
fn read_3mf_meta(
    path: &Path,
) -> anyhow::Result<(
    serde_json::Map<String, serde_json::Value>,
    std::collections::BTreeMap<u32, Vec<u8>>,
)> {
    use std::io::Read as _;
    let file = fs::File::open(path)?;
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(file))?;
    let mut images = std::collections::BTreeMap::new();
    let mut config = serde_json::Map::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.name().map(|n| n.into_owned()).unwrap_or_default();
        let wanted = plate_png_number(&name).map(Some).or_else(|| {
            (name == "Metadata/project_settings.config").then_some(None)
        });
        let Some(plate) = wanted else { continue };
        // Захист від «ZIP-бомби»: мініатюри й налаштування — мегабайти, не сотні.
        if entry.size() > 64 << 20 {
            continue;
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut bytes)?;
        match plate {
            Some(n) => {
                images.insert(n, bytes);
            }
            None => {
                if let Ok(serde_json::Value::Object(map)) = serde_json::from_slice(&bytes) {
                    config = map;
                }
            }
        }
    }
    Ok((config, images))
}

/// Деталі моделі для бічної панелі: пластини з габаритами й трикутниками, об’єкти, принтер,
/// профіль і філаменти 3MF. Важке (читання сіток) — лише тут, у фоні.
pub fn read_details(path: &Path) -> Details {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let image = |bytes: Vec<u8>| Arc::new(Image::from_bytes(ImageFormat::Png, bytes));
    let mut details = Details::default();
    match ext.as_str() {
        "stl" | "obj" => match project::read_mesh_file(path) {
            Ok(mesh) => {
                let positions: Vec<[f32; 3]> = mesh
                    .positions
                    .iter()
                    .map(|p| p.map(|v| v as f32))
                    .collect();
                let (size, _) = soup_stats(&positions);
                details.objects = 1;
                details.plates.push(PlateDetails {
                    size,
                    triangles: mesh.triangles.len(),
                    objects: 1,
                    ..Default::default()
                });
            }
            Err(err) => details.error = Some(open_error(path, &err)),
        },
        "3mf" => {
            let (config, mut images) = match read_3mf_meta(path) {
                Ok(v) => v,
                Err(err) => {
                    details.error = Some(open_error(path, &err));
                    return details;
                }
            };
            details.printer =
                config_text(&config, "printer_settings_id").or_else(|| config_text(&config, "printer_model"));
            details.process = config_text(&config, "print_settings_id");
            details.filaments = filaments_from(&config);
            match project::Project::load_3mf(path) {
                Ok(project) => {
                    details.objects = project.objects.len();
                    for plate in &project.plates {
                        let (size, triangles) = project
                            .plate_mesh_with_kinds(Some(plate.index), &[project::VolumeKind::Part])
                            .map(|soup| soup_stats(&soup.positions))
                            .unwrap_or((None, 0));
                        details.plates.push(PlateDetails {
                            number: plate.index,
                            name: plate.name.clone(),
                            size,
                            triangles,
                            objects: plate.objects.len(),
                            image: images.remove(&plate.index).map(image),
                        });
                    }
                    // 3MF без пластин (з іншої програми): уся модель однією «пластиною».
                    if details.plates.is_empty() {
                        let (size, triangles) = project
                            .plate_mesh_with_kinds(None, &[project::VolumeKind::Part])
                            .map(|soup| soup_stats(&soup.positions))
                            .unwrap_or((None, 0));
                        details.plates.push(PlateDetails {
                            size,
                            triangles,
                            objects: project.objects.len(),
                            ..Default::default()
                        });
                    }
                }
                Err(err) => {
                    // Нарізаний `.gcode.3mf` чи невідомий формат: лише мініатюри й метадані.
                    details.error = Some(open_error(path, &err));
                    details.plates = images
                        .into_iter()
                        .map(|(number, bytes)| PlateDetails {
                            number,
                            image: Some(image(bytes)),
                            ..Default::default()
                        })
                        .collect();
                }
            }
        }
        _ => {}
    }
    details
}

/// Додатне число з профілю: `"250"`, `["250"]` або `250`.
pub fn config_number(value: &serde_json::Value) -> Option<f64> {
    let number = match value {
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok()?,
        serde_json::Value::Array(a) => return a.first().and_then(config_number),
        other => other.as_f64()?,
    };
    (number.is_finite() && number > 0.0).then_some(number)
}

/// Чи вміщується рамка `size` (X × Y × Z) у стіл `bed` (X × Y) з висотою `height`.
/// Поворот на 90° навколо Z дозволено: розкладання й так його робить.
pub fn fits_bed(size: [f64; 3], bed: [f64; 2], height: Option<f64>) -> bool {
    const EPS: f64 = 0.01;
    let flat = |a: f64, b: f64| a <= bed[0] + EPS && b <= bed[1] + EPS;
    (flat(size[0], size[1]) || flat(size[1], size[0]))
        && height.is_none_or(|h| size[2] <= h + EPS)
}

/// «Bambu Lab A1 0.4 nozzle» → «Bambu Lab A1»: для бейджа досить моделі принтера.
pub fn printer_short_name(machine: &str) -> &str {
    let name = machine.trim();
    if let Some(rest) = name.strip_suffix("nozzle") {
        let rest = rest.trim_end();
        if let Some((model, size)) = rest.rsplit_once(' ')
            && size.parse::<f64>().is_ok()
        {
            return model.trim_end();
        }
    }
    name
}

/// Дата зміни файлу у форматі `2026-12-13` (UTC; без залежності від chrono).
pub fn format_date(time: SystemTime) -> String {
    let Ok(since) = time.duration_since(std::time::UNIX_EPOCH) else {
        return String::new();
    };
    let days = (since.as_secs() / 86_400) as i64;
    // Алгоритм civil_from_days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Розмір файлу для людини: «1.4 МБ», «12 КБ».
pub fn format_size(bytes: u64) -> String {
    human_size(bytes)
}

/// Стеження за коренями через `notify`. Подія лише будить канал (місткість 1 — події
/// зливаються); дебаунс і пересканування — на боці UI.
///
/// Windows і macOS стежать рекурсивно за кожним коренем (ReadDirectoryChangesW і FSEvents
/// дешеві). На Linux рекурсивний inotify обійшов би всю домашню теку з `.cache` і
/// `node_modules`, тож стежимо нерекурсивно лише за теками, які пройшло сканування.
#[derive(Default)]
struct Filter {
    roots: Vec<PathBuf>,
    dirs: HashSet<PathBuf>,
    skipped: Vec<PathBuf>,
}

pub struct Watch {
    watcher: notify::RecommendedWatcher,
    watched: HashSet<PathBuf>,
    /// Корені, відомі й пропущені теки для фільтра подій у потоці notify.
    filter: Arc<Mutex<Filter>>,
}

impl Watch {
    pub fn new() -> notify::Result<(Self, async_channel::Receiver<()>)> {
        use notify::{
            EventKind,
            event::{AccessKind, AccessMode},
        };
        let (tx, rx) = async_channel::bounded(1);
        let filter: Arc<Mutex<Filter>> = Arc::default();
        let shared = filter.clone();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else {
                // Переповнення черги чи помилка — краще зайве пересканування.
                let _ = tx.try_send(());
                return;
            };
            match event.kind {
                // Відкриття/читання файлу нічого не змінює; закриття після запису — так.
                EventKind::Access(AccessKind::Close(AccessMode::Write)) => {}
                EventKind::Access(_) => return,
                _ => {}
            }
            let relevant = {
                let Ok(guard) = shared.lock() else { return };
                let f = &*guard;
                event.need_rescan()
                    || event
                        .paths
                        .iter()
                        .any(|p| is_relevant(&f.roots, &f.dirs, &f.skipped, p))
            };
            if relevant {
                let _ = tx.try_send(());
            }
        })?;
        Ok((
            Self {
                watcher,
                watched: HashSet::new(),
                filter,
            },
            rx,
        ))
    }

    /// Привести набір стежень до коренів і тек останнього сканування.
    pub fn sync(&mut self, roots: &[PathBuf], scan: &Scan) {
        use notify::{RecursiveMode, Watcher as _};
        let (wanted, mode): (HashSet<PathBuf>, _) = if cfg!(target_os = "linux") {
            (
                scan.dirs.iter().cloned().collect(),
                RecursiveMode::NonRecursive,
            )
        } else {
            (roots.iter().cloned().collect(), RecursiveMode::Recursive)
        };
        if let Ok(mut guard) = self.filter.lock() {
            *guard = Filter {
                roots: roots.to_vec(),
                dirs: scan.dirs.iter().cloned().collect(),
                skipped: scan.skipped.clone(),
            };
        }
        for gone in self
            .watched
            .difference(&wanted)
            .cloned()
            .collect::<Vec<_>>()
        {
            let _ = self.watcher.unwatch(&gone);
            self.watched.remove(&gone);
        }
        for path in wanted {
            if !self.watched.contains(&path) && self.watcher.watch(&path, mode).is_ok() {
                self.watched.insert(path);
            }
        }
    }
}

/// Чому файл не відкрився — словами для людини; технічний ланцюжок іде лише в журнал.
pub(crate) fn open_error(path: &Path, err: &anyhow::Error) -> String {
    use std::io::ErrorKind;
    eprintln!("файл {}: {err:#}", path.display());
    let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
    let io = err.chain().find_map(|link| link.downcast_ref::<std::io::Error>()).map(|e| e.kind());
    match io {
        Some(ErrorKind::NotFound) => {
            crate::tr_format!("Файлу «{name}» немає: його перенесли, перейменували або видалили.")
        }
        Some(ErrorKind::PermissionDenied) => {
            crate::tr_format!("Немає дозволу читати «{name}». Перевірте права доступу до файлу.")
        }
        Some(kind) if !matches!(kind, ErrorKind::InvalidData | ErrorKind::InvalidInput | ErrorKind::UnexpectedEof) => {
            crate::tr_format!("Не вдалося прочитати «{name}» з диска. Спробуйте ще раз.")
        }
        _ if !is_supported(path) && !is_library_file(path) => {
            crate::tr_format!("Slicenv не відкриває файли такого типу: «{name}». Підходять 3MF, STL, OBJ і G-code.")
        }
        _ => crate::tr_format!("«{name}» пошкоджено або збережено в незнайомому форматі."),
    }
}

fn is_supported(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| viewer::SUPPORTED_EXTENSIONS.iter().any(|s| e.eq_ignore_ascii_case(s)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Причина — зрозумілими словами, без «os error 2» і англійських слів бібліотек.
    #[test]
    fn open_errors_speak_human() {
        let dir = tempfile::tempdir().unwrap();
        let load = |name: &str, bytes: Option<&[u8]>| {
            let path = dir.path().join(name);
            if let Some(bytes) = bytes {
                std::fs::write(&path, bytes).unwrap();
            }
            match viewer::load_model(&path) {
                Ok(_) => panic!("{name} відкрився"),
                Err(err) => open_error(&path, &err),
            }
        };
        let missing = [load("a.3mf", None), load("a.stl", None)];
        let broken = load("b.3mf", Some(b"not a zip"));
        let foreign = load("c.step", Some(b"ISO-10303-21"));
        let expect = |text: &str| crate::i18n::tr(text);
        for text in &missing {
            assert!(!text.contains("os error"), "{text}");
        }
        assert_ne!(missing[0], broken);
        assert_eq!(broken, expect("«{name}» пошкоджено або збережено в незнайомому форматі.").replace("{name}", "b.3mf"));
        assert_eq!(missing[1], expect("Файлу «{name}» немає: його перенесли, перейменували або видалили.").replace("{name}", "a.stl"));
        assert!(foreign.contains("c.step") && foreign.contains("STL"), "{foreign}");
    }

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"solid x\nendsolid x\n").unwrap();
    }

    fn names(scan: &Scan) -> Vec<String> {
        scan.entries.iter().map(|e| e.name.to_string()).collect()
    }

    #[test]
    fn scan_finds_upper_case_and_all_formats() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        touch(&root.join("A.STL"));
        touch(&root.join("b.3MF"));
        touch(&root.join("c.obj"));
        touch(&root.join("d.gcode"));
        touch(&root.join("e.gcode.3mf"));
        touch(&root.join("ignored.txt"));
        touch(&root.join("half.3mf.crdownload"));
        let scan = scan(std::slice::from_ref(&root));
        assert_eq!(names(&scan), ["A", "b", "c", "d", "e.gcode"]);
    }

    #[test]
    fn scan_goes_deep_but_skips_hidden_and_service_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        // Downloads/Fidget Spider Web/files/stl/v2/deep.stl — 5 рівнів тек.
        touch(&root.join("Downloads/Fidget Spider Web/files/stl/v2/deep.stl"));
        touch(&root.join(".cache/hidden.stl"));
        touch(&root.join("AppData/Local/app.stl"));
        touch(&root.join("node_modules/pkg/x.stl"));
        let too_deep: PathBuf = (0..=MAX_DEPTH).map(|i| format!("d{i}")).collect();
        touch(&root.join(too_deep).join("lost.stl"));
        let scan = scan(std::slice::from_ref(&root));
        assert_eq!(names(&scan), ["deep"]);
        assert!(
            scan.dirs
                .contains(&root.join("Downloads/Fidget Spider Web/files/stl/v2"))
        );
        assert!(!scan.dirs.iter().any(|d| d.ends_with(".cache")));
    }

    #[test]
    fn scan_skips_engine_installs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        // Розпакований portable Orca: exe поруч із resources/profiles.
        let orca = root.join("Downloads/OrcaSlicer_Windows_V2.5.0");
        touch(&orca.join("orca-slicer.exe"));
        touch(&orca.join("resources/profiles/Anycubic/plate.stl"));
        touch(&orca.join("resources/calib/filament_flow/flow.3mf"));
        touch(&orca.join("resources/printers/ams_load.gcode"));
        // Лише resources/profiles, без виконуваного файлу.
        touch(&root.join("Downloads/engine-copy/resources/profiles/BBL/bed.stl"));
        // Виконуваний файл без resources (bin/ linux-збірки).
        touch(&root.join("Downloads/Bambu/bin/bambu-studio"));
        touch(&root.join("Downloads/Bambu/bin/handy.stl"));
        // Бандл macOS і тека менеджера рушіїв Slicenv.
        touch(&root.join("Apps/OrcaSlicer.app/Contents/Resources/handy_models/cube.stl"));
        let engines = root.join("data/engines");
        touch(&engines.join("orca/2.4.2/handy_models/benchy.stl"));
        // Справжні моделі, зокрема з «Orca» в назві й тека з назвою як у виконуваного файлу.
        touch(&root.join("Downloads/Fidget_Spider_Web/Fidget_Spider_Web_A.stl"));
        touch(&root.join("Downloads/Fidget_Spider_Web/Fidget_Spider_Web_B.3mf"));
        touch(&root.join("Downloads/Orca models/vase.stl"));
        touch(&root.join("Projects/orca-slicer/part.stl"));
        touch(&root.join("Projects/resources/textures/rock.stl"));

        let scan = scan_with(std::slice::from_ref(&root), &engines);
        assert_eq!(
            names(&scan),
            [
                "Fidget_Spider_Web_A",
                "Fidget_Spider_Web_B",
                "part",
                "rock",
                "vase"
            ]
        );
        for skipped in [
            orca.clone(),
            root.join("Downloads/engine-copy"),
            root.join("Downloads/Bambu/bin"),
            root.join("Apps/OrcaSlicer.app"),
            engines.clone(),
        ] {
            assert!(scan.skipped.contains(&skipped), "{}", skipped.display());
            assert!(!scan.dirs.iter().any(|d| d.starts_with(&skipped)));
        }
    }

    #[test]
    fn explicit_root_inside_engine_install_is_scanned() {
        let dir = tempfile::tempdir().unwrap();
        let orca = dir.path().join("OrcaSlicer");
        touch(&orca.join("orca-slicer.exe"));
        touch(&orca.join("resources/profiles/plate.stl"));
        touch(&orca.join("my.stl"));
        // Корінь — сама тека рушія: її файли видно, а вкладене встановлення
        // (resources з profiles не є встановленням) обходимо як звичайно.
        let scan = scan_with(std::slice::from_ref(&orca), Path::new("/nonexistent"));
        assert_eq!(names(&scan), ["my", "plate"]);
    }

    #[test]
    fn scan_tags_entries_with_root_index() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        touch(&a.path().join("one.stl"));
        touch(&b.path().join("two.3mf"));
        let scan = scan(&[a.path().to_path_buf(), b.path().to_path_buf()]);
        let roots: Vec<_> = scan
            .entries
            .iter()
            .map(|e| (e.name.to_string(), e.root))
            .collect();
        assert_eq!(roots, [("one".to_string(), 0), ("two".to_string(), 1)]);
    }

    #[test]
    fn missing_root_is_empty_not_an_error() {
        let scan = scan(&[PathBuf::from("/definitely/not/here")]);
        assert!(scan.entries.is_empty());
    }

    #[test]
    fn relevant_events() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let roots = vec![root.clone()];
        fs::create_dir_all(root.join("new")).unwrap();
        let known: HashSet<PathBuf> = [root.join("old")].into();
        let skipped = vec![root.join("Downloads/OrcaSlicer")];
        let yes = |p: &str| is_relevant(&roots, &known, &skipped, &root.join(p));
        assert!(yes("model.3mf"));
        assert!(yes("sub/Model.STL"));
        assert!(yes("old"), "видалена відома тека");
        assert!(yes("new"), "нова тека");
        assert!(!yes("model.3mf.part"));
        assert!(!yes("notes.txt"));
        assert!(!yes(".cache/x.stl"));
        assert!(!yes("AppData/Local/x.3mf"));
        assert!(!yes("Downloads/OrcaSlicer/resources/profiles/plate.stl"));
        assert!(yes("Downloads/OrcaSlicerModels/x.stl"));
        assert!(!is_relevant(
            &roots,
            &known,
            &skipped,
            Path::new("/elsewhere/x.stl")
        ));
        // Корінь усередині пропущеної теки вибрав користувач — події з нього враховуємо.
        let inner = vec![root.join("Downloads/OrcaSlicer")];
        let plate = root.join("Downloads/OrcaSlicer/resources/profiles/plate.stl");
        assert!(is_relevant(&inner, &known, &skipped, &plate));
    }

    fn entry(name: &str, size: u64, modified: Option<u64>) -> Entry {
        Entry {
            path: PathBuf::from(format!("/m/{name}.stl")),
            root: 0,
            name: name.to_owned().into(),
            details: SharedString::default(),
            size,
            modified: modified
                .map(|s| std::time::UNIX_EPOCH + std::time::Duration::from_secs(s)),
            thumbnail: None,
        }
    }

    fn order(entries: &[Entry], sort: Sort) -> Vec<String> {
        let mut items: Vec<(usize, &Entry)> = entries.iter().enumerate().collect();
        sort_entries(&mut items, sort);
        items.iter().map(|(_, e)| e.name.to_string()).collect()
    }

    #[test]
    fn sorting_by_name_date_and_size() {
        let entries = [
            entry("benchy", 300, Some(100)),
            entry("Angel", 100, Some(300)),
            entry("cube", 300, None),
            entry("bracket", 200, Some(200)),
        ];
        assert_eq!(order(&entries, Sort::Name), ["Angel", "benchy", "bracket", "cube"]);
        // Найновіші зверху, без дати — наприкінці.
        assert_eq!(order(&entries, Sort::Modified), ["Angel", "bracket", "benchy", "cube"]);
        // Найбільші зверху; однаковий розмір — за назвою.
        assert_eq!(order(&entries, Sort::Size), ["benchy", "cube", "bracket", "Angel"]);
    }

    #[test]
    fn view_and_sort_are_stored_lowercase() {
        assert_eq!(serde_json::to_string(&View::List).unwrap(), "\"list\"");
        assert_eq!(serde_json::to_string(&Sort::Modified).unwrap(), "\"modified\"");
        assert_eq!(serde_json::from_str::<Sort>("\"size\"").unwrap(), Sort::Size);
    }

    #[test]
    fn fits_bed_allows_rotation_and_checks_height() {
        let bed = [256.0, 256.0];
        assert!(fits_bed([256.0, 100.0, 10.0], bed, Some(256.0)));
        assert!(!fits_bed([257.0, 100.0, 10.0], bed, Some(256.0)));
        // Стіл 180 × 250: деталь 240 × 170 влазить, повернута на 90°.
        assert!(fits_bed([240.0, 170.0, 10.0], [180.0, 250.0], None));
        assert!(!fits_bed([100.0, 100.0, 300.0], bed, Some(256.0)));
        // Висота невідома — перевіряється лише стіл.
        assert!(fits_bed([100.0, 100.0, 300.0], bed, None));
    }

    #[test]
    fn config_number_reads_profile_values() {
        use serde_json::json;
        assert_eq!(config_number(&json!("250")), Some(250.0));
        assert_eq!(config_number(&json!(["256"])), Some(256.0));
        assert_eq!(config_number(&json!(180)), Some(180.0));
        assert_eq!(config_number(&json!("0")), None);
        assert_eq!(config_number(&json!("nope")), None);
    }

    #[test]
    fn printer_short_name_drops_nozzle() {
        assert_eq!(printer_short_name("Bambu Lab A1 0.4 nozzle"), "Bambu Lab A1");
        assert_eq!(printer_short_name("Bambu Lab H2D 0.6 nozzle"), "Bambu Lab H2D");
        assert_eq!(printer_short_name("Voron 2.4 350"), "Voron 2.4 350");
        assert_eq!(printer_short_name("My nozzle"), "My nozzle");
    }

    #[test]
    fn recent_entries_skip_files_that_are_gone() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let path = dir.path().join(name);
            fs::write(&path, b"x").unwrap();
            path
        };
        let (a, b, c) = (file("a.gcode"), file("b.gcode"), file("c.gcode"));
        fs::remove_file(&b).unwrap();
        let folder = dir.path().to_path_buf();
        let names = |limit| -> Vec<String> {
            let paths = [folder.clone(), c.clone(), b.clone(), a.clone()];
            recent_entries(&paths, limit).iter().map(|e| e.name.to_string()).collect()
        };
        assert_eq!(names(8).len(), 2);
        assert!(names(8)[0].starts_with('c') && names(8)[1].starts_with('a'));
        assert_eq!(names(1).len(), 1);
    }

    #[test]
    fn format_date_is_iso() {
        let at = |s: u64| std::time::UNIX_EPOCH + std::time::Duration::from_secs(s);
        assert_eq!(format_date(at(0)), "1970-01-01");
        assert_eq!(format_date(at(951_782_400)), "2000-02-29");
        assert_eq!(format_date(at(1_797_120_000)), "2026-12-13");
    }

    #[test]
    fn filaments_and_colors_from_project_settings() {
        let config: serde_json::Map<String, serde_json::Value> = serde_json::from_str(
            r##"{"filament_settings_id": ["Bambu PLA Basic @BBL A1", ""],
                 "filament_type": ["PLA", "PETG"],
                 "filament_colour": ["#FF8000", "#00AE42FF"]}"##,
        )
        .unwrap();
        assert_eq!(
            filaments_from(&config),
            [
                Filament {
                    name: "Bambu PLA Basic @BBL A1".into(),
                    color: Some([255, 128, 0])
                },
                Filament {
                    name: "PETG".into(),
                    color: Some([0, 174, 66])
                },
            ]
        );
        assert_eq!(parse_hex_color("#12345"), None);
    }

    /// 3MF з двома пластинами, мініатюрою першої й налаштуваннями проєкту.
    fn write_3mf(path: &Path) {
        let cube = |size: f64| project::IndexedMesh {
            positions: vec![
                [0.0, 0.0, 0.0],
                [size, 0.0, 0.0],
                [0.0, size / 2.0, 0.0],
                [0.0, 0.0, size / 4.0],
            ],
            triangles: vec![[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]],
            ..Default::default()
        };
        let mut project = project::Project::default();
        project.add_plate("first").unwrap();
        project.add_plate("second").unwrap();
        project
            .add_mesh_object("a", cube(20.0), 1, [100.0, 100.0], [0.0, 0.0], [256.0, 256.0])
            .unwrap();
        project
            .add_mesh_object("b", cube(40.0), 2, [100.0, 100.0], [0.0, 0.0], [256.0, 256.0])
            .unwrap();
        project
            .add_mesh_object("c", cube(10.0), 2, [30.0, 30.0], [0.0, 0.0], [256.0, 256.0])
            .unwrap();
        // Мініатюра й налаштування, як їх пише Bambu Studio.
        project.config = serde_json::from_str(
            r##"{"printer_settings_id": "Bambu Lab A1 0.4 nozzle",
                 "print_settings_id": "0.20mm Standard @BBL A1",
                 "filament_settings_id": ["Bambu PLA Basic @BBL A1"],
                 "filament_colour": ["#FFFFFF"]}"##,
        )
        .unwrap();
        project.archive.insert(
            "Metadata/plate_1.png".into(),
            std::sync::Arc::from(b"\x89PNG fake".as_slice()),
        );
        project.save_3mf(path).unwrap();
    }

    #[test]
    fn details_of_multi_plate_3mf() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("two.3mf");
        write_3mf(&path);
        let details = read_details(&path);
        assert_eq!(details.error, None);
        assert_eq!(details.objects, 3);
        assert_eq!(details.printer.as_deref(), Some("Bambu Lab A1 0.4 nozzle"));
        assert_eq!(details.process.as_deref(), Some("0.20mm Standard @BBL A1"));
        assert_eq!(details.filaments.len(), 1);
        assert_eq!(details.filaments[0].color, Some([255, 255, 255]));
        let plates: Vec<_> = details
            .plates
            .iter()
            .map(|p| (p.number, p.name.as_str(), p.objects, p.triangles, p.image.is_some()))
            .collect();
        assert_eq!(
            plates,
            [(1, "first", 1, 4, true), (2, "second", 2, 8, false)]
        );
        let size = details.plates[0].size.unwrap();
        for (got, want) in size.iter().zip([20.0, 10.0, 5.0]) {
            assert!((got - want).abs() < 1e-3, "{size:?}");
        }
    }

    #[test]
    fn details_of_stl() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tri.stl");
        fs::write(
            &path,
            "solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 30 0 0\nvertex 0 12 5\nendloop\nendfacet\nendsolid t\n",
        )
        .unwrap();
        let details = read_details(&path);
        assert_eq!(details.error, None);
        assert_eq!(details.plates.len(), 1);
        assert_eq!(details.plates[0].number, 0);
        assert_eq!(details.plates[0].triangles, 1);
        assert_eq!(details.plates[0].size, Some([30.0, 12.0, 5.0]));
        assert!(details.printer.is_none());
    }

    #[test]
    fn broken_3mf_reports_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.3mf");
        fs::write(&path, b"not a zip").unwrap();
        let details = read_details(&path);
        assert!(details.error.is_some());
        assert!(details.plates.is_empty());
    }

    #[test]
    fn dir_name_is_the_real_folder_name() {
        assert_eq!(dir_name(Path::new("/home/user/Models")), "Models");
        assert_eq!(dir_name(Path::new("/")), "/");
    }
}
