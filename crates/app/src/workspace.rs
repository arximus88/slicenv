//! Головне вікно: стан проєкту, вкладки верхнього рівня (як в Orca) і фонові задачі.

use std::{path::PathBuf, sync::Arc};

use crate::ui::NoWindowDrag as _;
use gpui::{
    Context, Entity, Pixels, Point, RenderImage, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use gpui_component::TitleBar;
use slicer::{BED_TYPES, Kind, PresetStore, Selection, SliceOutput};
use viewer::{Camera, Mesh, Plate, Renderer, load_model};

use crate::{
    device::CloudState,
    jobs::{JobKind, JobTarget},
    library,
    preset_editor::PresetEditor,
    preview::Preview,
    ready_file::ReadyFile,
    theme::zed,
    ui::{self, IconName, Toggle as _, Tooltip},
    widgets::{Dropdown, DropdownEvent},
};

pub type PresetSelect = Entity<Dropdown>;
/// Рамка меша пластини (min, max).
pub type PlateBounds = (glam::Vec3, glam::Vec3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Home,
    Prepare,
    Preview,
    Device,
}

impl Page {
    /// Режими поточного проєкту в порядку панелі (`project_bar`).
    pub const PROJECT_TABS: [Page; 2] = [Page::Prepare, Page::Preview];

    pub(crate) fn icon(self) -> IconName {
        match self {
            Page::Home => IconName::House,
            Page::Prepare => IconName::Box,
            Page::Preview => IconName::Layers,
            Page::Device => IconName::Printer,
        }
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Page::Home => "Головна",
            Page::Prepare => "Підготовка",
            Page::Preview => "Перегляд",
            Page::Device => "Пристрій",
        }
    }

    /// Підказка кнопки режиму: назва й клавіші.
    pub(crate) fn hint(self) -> &'static str {
        match self {
            Page::Home => "Головна (Ctrl+1)",
            Page::Prepare => "Підготовка (Ctrl+2)",
            Page::Preview => "Перегляд (Ctrl+3)",
            Page::Device => "Пристрій (Ctrl+4)",
        }
    }
}

/// Результат останньої нарізки. «Іде нарізка» — це `jobs.is_running(JobKind::Slice)`.
#[derive(Clone)]
pub enum SliceState {
    Idle,
    Done(SliceOutput),
    /// Текст помилки й, якщо рушій відмовив, її розбір для картки в Preview.
    Failed(SharedString, Option<std::sync::Arc<slicer::SliceFailure>>),
}

pub struct Workspace {
    /// Фонові задачі документа (нарізка, орієнтація, плавці, імпорт, MCP…).
    pub jobs: crate::jobs::Jobs,
    pub scrub: Option<crate::scrub::Gesture>,
    pub scrub_bindings: std::collections::HashMap<gpui::EntityId, crate::scrub::Binding>,
    pub mcp: crate::mcp::State,
    /// Запит чату claude.ai на доступ.
    pub access: crate::claude_access::State,
    /// Проєкти закритого вікна вже забрано (`background::join_background`).
    pub(crate) joined: bool,
    /// Походження активного проєкту й чернетка.
    pub(crate) origin: crate::tabs::Origin,
    /// Що в налаштуваннях активного проєкту змінив чат ([`crate::chat_changes`]).
    pub(crate) chat_changes: mcp::changes::Ledger,
    /// «Показати всі» в діалозі друку.
    pub(crate) chat_changes_all: bool,
    /// Стан, у якому чернетку писали востаннє.
    pub(crate) draft_stamp: Option<(u64, u64, u64)>,
    /// Вибір і правки профілів, які чекають на завантаження рушія.
    pub(crate) waiting_settings: Option<(Selection, slicer::Overrides)>,
    pub preferences: crate::preferences::Preferences,
    pub arrange_select: Entity<Dropdown>,
    pub page: Page,
    pub renderer: Renderer,
    pub camera: Camera,
    pub navigation: crate::navigation::Navigation,

    /// Перший корінь бібліотеки (або типова тека) — стартова тека діалогів.
    pub library_dir: PathBuf,
    /// Корені бібліотеки, закріплені теки (див. `home.rs`).
    pub library_roots: Vec<PathBuf>,
    /// Тека з аргументу командного рядка: показується лише в цьому сеансі.
    pub library_session_root: Option<PathBuf>,
    pub library: Vec<library::Entry>,
    /// Згорнуті теки дерева.
    pub library_collapsed: std::collections::HashSet<PathBuf>,
    pub library_menu: Option<(Point<Pixels>, crate::home::MenuTarget)>,
    /// Фонове сканування; нове замінює (скасовує) попереднє.
    pub library_scan: Option<gpui::Task<()>>,
    pub library_scanning: bool,
    /// Під м’ютексом: набір стежень оновлюється у фоні після сканування.
    pub library_watch: Option<Arc<std::sync::Mutex<library::Watch>>>,
    /// Стеження за вихідними файлами об’єктів відкритого проєкту.
    pub(crate) source_watch: crate::source_watch::SourceWatch,
    pub library_search: Entity<gpui_component::input::InputState>,
    /// Вибрана картка бібліотеки — її показує бічна панель (`home.rs`).
    pub library_selected: Option<PathBuf>,
    /// Показана пластина в бічній панелі (індекс у `Details::plates`).
    pub library_plate: usize,
    /// Панель вибраної моделі на «Головній» показано (`Workspace::select_library`).
    pub library_panel: bool,
    /// Нещодавні файли, що є на диску: для «Головної» (`crate::home`).
    pub recent: Vec<crate::library::Entry>,
    pub recent_scroll: gpui::ScrollHandle,
    /// Кеш деталей за шляхом; запис чинний, доки розмір і дата файлу ті самі.
    pub library_details: std::collections::HashMap<PathBuf, crate::home_panel::DetailsSlot>,
    /// Фонове читання деталей вибраної моделі; новий вибір замінює (скасовує) попереднє.
    pub library_details_task: Option<gpui::Task<()>>,
    /// Розмір столу поточного принтера: (профіль, X × Y, висота) — рахується раз на профіль.
    pub library_bed: Option<(String, [f64; 2], Option<f64>)>,
    /// Вкладка проєкту, над якою зараз тримають картку бібліотеки (відкриття із затримкою).
    pub library_hover_tab: Option<usize>,

    /// Відкритий файл; `None` — демо-кубик.
    pub path: Option<PathBuf>,
    pub model_name: SharedString,
    /// Рамки мешів пластин (обхід усіх вершин — мілісекунди на важкій моделі).
    /// Скидається `invalidate_plate_bounds` скрізь, де змінюються меші пластин.
    pub plate_bounds: std::cell::RefCell<Option<Vec<Option<PlateBounds>>>>,
    pub plates: Vec<Plate>,
    /// Вікно цього Workspace — для застосування результатів фонових задач.
    pub window_handle: gpui::AnyWindowHandle,
    pub active_plate: usize,
    pub error: Option<SharedString>,

    pub engine: Option<slicer::Engine>,
    pub engine_label: SharedString,
    /// `EngineInfo::identity` активного рушія — ключ пам’яті сумісного режиму (`slicer::engine_compat`).
    pub engine_identity: Option<String>,
    pub packages: crate::packages::Packages,
    /// Триває завантаження рушія швидкого перегляду (`fast_preview`).
    pub(crate) fast_preview_installing: bool,
    /// Сповіщення про нову версію Slicenv.
    pub(crate) updates: crate::updates::Updates,
    /// Швидкий перегляд ненарізаної пластини.
    pub(crate) instant: crate::fast_preview::InstantPreview,
    pub engine_loading: bool,
    pub profile_recovery: Option<(slicer::Engine, String, String)>,
    pub allow_newer_file: bool,
    pub engine_revision: u64,
    pub settings_schema: &'static settings::Schema,
    pub presets: Option<Arc<PresetStore>>,
    /// Фонове перечитування каталогу після зміни пресета (`reload_presets`).
    pub(crate) presets_reload: Option<gpui::Task<()>>,
    /// Моделі принтерів поточного сховища (ключ — адреса `presets`), для «Моїх принтерів».
    pub(crate) printer_catalog: Option<(usize, Arc<slicer::PrinterCatalog>)>,
    /// Для якого сховища каталог уже будується у фоні.
    pub(crate) printer_catalog_for: usize,
    /// Профіль принтера, з яким збережено відкритий 3MF: у списку видно завжди.
    /// Банер «Проєкт має власні налаштування» активного документа (`project_values`).
    pub(crate) project_banner: crate::project_values::ProjectBanner,
    /// Спливне вікно кольору філаменту (`filament_color`).
    pub(crate) colour_ui: crate::filament_color::ColourUi,
    /// Запобіжники налаштувань у доці «Друк» (`guard_rails`).
    pub(crate) guard: crate::guard_rails::GuardState,
    pub(crate) project_machine: Option<String>,
    /// Філаменти поточного сховища (ключ — адреса `presets`), для «Моїх філаментів».
    pub(crate) filament_catalog: Option<(usize, Arc<slicer::FilamentCatalog>)>,
    pub(crate) filament_catalog_for: usize,
    /// Філамент, з яким збережено відкритий 3MF: у списку видно завжди.
    pub(crate) project_filament: Option<String>,
    pub selection: Selection,
    pub machine_select: PresetSelect,
    /// Діаметр сопла моделі поруч зі списком моделей (`printer_block`).
    pub nozzle_select: PresetSelect,
    /// Профілі за пунктами `machine_select` і `nozzle_select`.
    pub(crate) machine_entries: Vec<crate::printer_block::MachineEntry>,
    pub(crate) nozzle_machines: Vec<String>,
    pub bed_select: PresetSelect,
    pub process_select: PresetSelect,
    /// Каталог профілів, принтер і процеси, для яких пораховано пояснення (`process_hints`).
    process_hints_for: (usize, String, Vec<SharedString>),
    /// Матеріал, вибраний у каталозі філаментів (індекс): загальний профіль не каже, чий він.
    pub(crate) guide_pick: Option<usize>,
    pub filament_select: PresetSelect,
    pub process_editor: Option<PresetEditor>,
    /// Рушій, виділений у вікні рушіїв, але ще не активний.
    pub(crate) engine_choice: Option<crate::engines::EngineChoice>,
    /// Лише остання перевірка виділеного рушія має значення.
    pub(crate) engine_choice_revision: u64,
    /// Рушій, яким нарізати, щойно він активується («Нарізати в …» з картки невдалої нарізки).
    pub(crate) slice_after_engine_switch: Option<slicer::Engine>,
    /// Нарізка впала на всіх стадіях сумісного режиму: «Нарізати знову» не допоможе.
    pub(crate) slice_exhausted: bool,
    /// Головна дія картки в такому разі (інший рушій або менеджер рушіїв).
    pub(crate) slice_fallback: Option<crate::engines::SliceFallback>,
    /// Чого власний рушій не вміє для показаної пластини.
    pub(crate) own_review: crate::own_engine::OwnReview,
    pub(crate) claude: crate::claude_indicator::State,
    /// Що робити зі змінами пресетів, коли профілі рушія довантажаться.
    pub(crate) recovery_carry: Option<crate::engines::Carry>,
    pub(crate) profile_fetch: crate::engines::ProfileFetch,
    pub filament_editor: Option<PresetEditor>,
    pub machine_editor: Option<PresetEditor>,
    pub slice_state: SliceState,
    /// Preview, відкритий з G-code ще до кінця нарізки (`load_early_preview`).
    pub(crate) early_preview: Option<crate::preview::EarlyPreview>,
    /// Який стіл уже має `renderer` (принтер, тип пластини, рушій): файли читаємо лише при зміні.
    /// Поруч із рендерером, бо вікно з фону отримує новий.
    pub(crate) bed_look: String,
    /// Файли, що чекають, доки відкриється попередній ([`Workspace::open_many`]).
    open_queue: std::collections::VecDeque<PathBuf>,
    /// Готовий нарізаний файл, відкритий останнім; чи його видно — [`Workspace::shown_file`].
    pub(crate) ready_file: Option<ReadyFile>,
    /// Ревізія входу нарізки: зростає з кожною зміною, після якої G-code застарілий
    /// (значення редакторів, профілі, конфіг об’єктів, пластина, геометрія).
    pub slice_revision: u64,
    /// Нарізки кожної пластини, черга «Нарізати всі», мініатюри (`plate_strip`).
    pub(crate) plate_slicing: crate::plate_strip::PlateSlicing,
    pub(crate) checks: crate::plate_checks::PlateChecks,
    pub(crate) scene_labels: crate::scene_labels::SceneLabels,

    pub preview: Option<Preview>,
    /// Прочитані «Перегляди» пластин, з яких щойно пішли.
    pub(crate) preview_shelf: crate::preview::PreviewShelf,
    /// Правки «Фото» попереднього прев’ю (інша пластина, нова нарізка), див. `PhotoMemory`.
    pub photo_memory: Option<crate::photo_mode::PhotoMemory>,
    pub cloud: CloudState,
    /// Модалка «Відкритий плагін (Open Bamboo Networking)».
    pub open_plugin: crate::open_plugin::OpenPluginUi,
    /// Відкрита модалка (будується заново щокадру — бачить поточний стан).
    pub modal: Option<crate::widgets::ModalBuilder>,
    /// Документ, про який відкрита модалка; `None` — вона про застосунок (`open_app_modal`).
    /// Сторінку змінено: наступний кадр повертає клавіші їй — поле, де набирали, вже не її.
    pub(crate) page_entered: bool,
    pub(crate) modal_document: Option<u64>,
    /// Фокус діалогу: клавіші йдуть йому, а не полю чи сцені під ним.
    pub(crate) modal_focus: gpui::FocusHandle,
    /// Головна дія відкритого діалогу (Enter) — з останнього кадру.
    pub(crate) modal_primary: Option<ui::Click>,
    /// Котрий це діалог: Enter, натиснутий для попереднього, на новий не діє.
    pub(crate) modal_serial: u64,
    /// Відкрито питання про незбережене перед закриттям вікна (`leave`).
    pub(crate) leaving: Option<crate::leave::Leaving>,
    /// Документ щойно змінився: поля сцени ще показують числа попереднього.
    pub(crate) fields_stale: bool,
    /// Майстер налаштування (перший запуск або з налаштувань); малюється під модалками.
    pub wizard: Option<crate::wizard::Wizard>,
    pub toasts: Vec<crate::widgets::Toast>,
    pub next_toast: usize,

    /// Редагована модель; `plates` — її сітки для показу.
    pub project: Option<project::Project>,
    pub history: project::history::History,
    pub history_pending: Option<project::history::Entry>,
    pub selected: Option<project::InstanceRef>,
    pub selected_volume: Option<usize>,
    /// Виділений рядок діапазону висот; чинність перевіряє `selected_range`.
    pub(crate) selected_layer_range: Option<crate::assembly::RangeRow>,
    pub selected_instances: Vec<project::InstanceRef>,
    pub collapsed_objects: std::collections::BTreeSet<project::InstanceRef>,
    pub show_modifiers: bool,
    pub boolean_preview: bool,
    pub geometry_revision: u64,
    pub project_epoch: u64,
    /// Останній виданий номер документа (`fresh_epoch`).
    pub(crate) epoch_counter: u64,
    /// Вкладки відкритих проєктів (`tabs.rs`): активний документ і припарковані.
    pub(crate) tabs: Vec<crate::tabs::Tab>,
    /// Де в рядку вкладок з’явиться наступний відкритий документ.
    pub(crate) tab_cursor: usize,
    /// Рамки частин і інстансів без зсуву інстанса (див. `project::bounds_cache`).
    pub volume_bounds_cache: project::bounds_cache::VolumeBoundsCache,
    pub instance_bounds_cache: project::bounds_cache::InstanceBoundsCache,
    /// Булеве прев’ю по об’єктах (`boolean_cache.rs`).
    pub boolean: crate::boolean_cache::BooleanCache,
    /// Сітки частин, завантажені в GPU, за ідентичністю `Arc` меша. Клон `Arc` тримає
    /// адресу зайнятою, тож ключ не може перейти до іншого меша.
    pub gpu_meshes: std::collections::HashMap<u64, (std::sync::Arc<project::IndexedMesh>, glam::DVec3)>,
    /// Структури вибору під курсором за ідентичністю сітки (`pick.rs`).
    pub pick_meshes: viewer::pick::PickCache,
    /// Локальні рамки частин для Scale-гізмо (ключ — меш і трансформація частини).
    pub local_box_cache: std::cell::RefCell<std::collections::HashMap<u64, (glam::DVec3, glam::DVec3)>>,
    pub geometry_error: Option<SharedString>,
    pub cut_enabled: bool,
    /// Рентген сцени (`crate::view_modes`): діє до закриття вікна.
    pub(crate) xray: bool,
    pub cut_ghost: bool,
    pub cut_axis: usize,
    /// Розріз ховає бік із меншою координатою, а не з більшою (`Workspace::face_section`).
    pub(crate) cut_below: bool,
    pub cut_position: Entity<crate::widgets::Slider>,
    pub(crate) section: crate::section_view::SectionView,
    pub(crate) view_menu: crate::view_modes::ViewMenu,
    /// Об’єкт під курсором у сцені (бліда рамка).
    pub hovered: Option<project::InstanceRef>,
    /// Курсор над вибраним обʼєктом (для курсора «схопити»).
    pub hover_on_selected: bool,
    /// Кнопка пластини в сцені під курсором і де курсор (для підказки).
    pub plate_hover: Option<(viewer::PlateButton, gpui::Point<gpui::Pixels>)>,
    /// Кнопка пластини, на якій натиснули ліву кнопку миші.
    pub plate_press: Option<viewer::PlateButton>,
    /// Є незбережені зміни розміщення.
    pub edited: bool,
    /// Останній рядок, виставлений у заголовок вікна ОС (`tabs::sync_window_title`).
    pub(crate) last_window_title: String,
    /// Новий проєкт «Без назви»: `path` — лише запропоноване ім’я в теці бібліотеки, файлу
    /// ще немає. Перше збереження питає шлях.
    pub untitled: bool,
    /// Шлях, який людина підтвердила в діалозі збереження для цього відкритого проєкту:
    /// Ctrl+S пише туди без питань. Скидається при відкритті й закритті файлу (`save_flow`).
    pub save_target: Option<PathBuf>,
    pub transform_inputs: Option<crate::objects::TransformInputs>,
    pub viewport_bounds: Option<gpui::Bounds<Pixels>>,
    /// Миша рушила після натискання — це обертання камери, а не клік-вибір.
    pub drag_moved: bool,
    /// Перетягування об’єкта мишею: інстанс і остання точка на площині столу.
    pub moving: Option<(project::InstanceRef, glam::Vec3)>,
    /// Груповий рух: усі рухомі об’єкти множинного вибору (порожньо — рухається лише `moving`).
    pub moving_group: Vec<project::InstanceRef>,
    /// Натиснули на член множинного вибору: простий клік без руху згорне вибір до нього.
    pub click_collapse: Option<project::InstanceRef>,
    pub panning: Option<Point<Pixels>>,
    /// Точка сцени, схоплена на початку панорамування: вона лишається під курсором.
    pub pan_grab: Option<glam::Vec3>,
    pub focus: gpui::FocusHandle,
    /// Інструмент сцени «Підготовки» та стан гізмо.
    pub tool: Option<crate::tools::Tool>,
    /// Поля й режими панелі параметрів активного інструмента.
    pub tool_panel: Option<crate::tool_panels::ToolPanel>,
    /// Стан інструмента «Різання» (площина, вибір «після різання», поля панелі).
    pub cut: Option<crate::cut_tool::CutState>,
    /// Відкритий інструмент «Вимірювання»: сітка ознак і вибір.
    pub measure: Option<crate::measure_tool::MeasureState>,
    /// Грані опуклого корпусу вибраного інстансу (кеш за ревізією геометрії) і грань під курсором.
    pub hull: Option<(project::InstanceRef, u64, Vec<project::HullPlane>)>,
    pub hull_hover: Option<usize>,
    pub gizmo_hot: Option<viewer::Handle>,
    pub gizmo_drag: Option<crate::tools::GizmoDrag>,
    /// Об’єкт під час перетягування малюється окремою GPU-сіткою з матрицею.
    pub live_drag: Option<crate::objects::LiveDrag>,
    /// Відкрите контекстне меню файлу: позиція й шлях.
    pub file_menu: Option<(gpui::Point<Pixels>, PathBuf)>,
    /// Смуги шарів і ходів «Перегляду»: розгорнуте й меню.
    pub(crate) strips: crate::strips::Strips,
    /// Контекстне меню 3D-сцени (правий клік без перетягування).
    pub scene_menu: Option<crate::scene_menu::SceneMenu>,
    /// Меню «⋯» панелі пресету: де відкрито й для якого пресету.
    pub preset_menu: Option<(gpui::Point<Pixels>, settings::PresetType)>,
    /// Правий клік у сцені: де натиснуто і чи курсор вийшов за поріг кліку.
    pub context_press: Option<(Point<Pixels>, bool)>,
    /// Грань під курсором для «покласти на грань»: інстанс, частина, трикутник.
    pub face_hover: Option<(project::InstanceRef, usize, usize)>,

    /// Ширина й видимість бічних панелей (Ctrl+B / Ctrl+Alt+B, як у Zed).
    pub(crate) docks: crate::panels::Docks,
    /// Панель режимів і дій проєкту над центром сторінки: виміряна ширина, стиснення.
    pub(crate) project_bar: crate::project_bar::BarState,

    pub frame: Option<Arc<RenderImage>>,
    pub frame_size: (u32, u32),
    pub viewport_failed: bool,
    pub dirty: bool,
    /// Кешовані панелі доків і види в’юпорта (`panel_cache`).
    pub panels: crate::panel_cache::PanelCache,
    /// Фонове очікування кадру GPU (readback), див. `viewport::await_gpu_frame`.
    pub gpu_wait: Option<gpui::Task<()>>,
    pub drag_from: Option<Point<Pixels>>,
    pub _subscriptions: Vec<Subscription>,
}

/// Профілі, які стають вибраними разом із принтером `machine`: його типові, а філамент — з
/// «Моїх філаментів», якщо типового серед них немає.
pub(crate) fn machine_selection(
    store: &PresetStore,
    my_filaments: &[String],
    machine: &str,
    current: &Selection,
) -> Selection {
    let mut selection = mcp::session::machine_defaults(store, machine, Some(current));
    let names: Vec<String> =
        store.compatible(Kind::Filament, machine).into_iter().map(|p| p.name.clone()).collect();
    let default = selection.filament.clone();
    if let Some(filament) =
        crate::my_filaments::preferred_filament(&names, Some(&default), &default, my_filaments)
    {
        selection.filament = filament;
    }
    selection
}

/// Скільки проєктів відкривати за раз: кожен — вкладка з усіма сітками в пам’яті.
const OPEN_AT_ONCE: usize = 20;

pub(crate) fn is_gcode(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gcode"))
}

/// Що виявилося у файлі, який відкривають як проєкт.
enum Opened {
    Model {
        project: Option<Box<project::Project>>,
        plates: Vec<Plate>,
        /// Файл названо нарізаним, а G-code в ньому немає.
        no_gcode: bool,
    },
    /// Готовий нарізаний файл.
    Ready(Box<ReadyFile>),
}

/// Що відкрити з файлу. Нарізаний файл (`.gcode.3mf`) показує свої шари; `as_project` — людина
/// просить саме моделі з нього.
fn open_document(path: &std::path::Path, as_project: bool) -> Result<Opened, String> {
    use slicer::sliced::Unreadable;
    let named_sliced = crate::ready_file::is_sliced_name(path);
    let mut no_gcode = false;
    if named_sliced && !as_project {
        match ReadyFile::open(path) {
            Ok(file) => return Ok(Opened::Ready(Box::new(file))),
            Err(Unreadable::NoGcode { has_models: true }) => no_gcode = true,
            Err(err) => return Err(crate::ready_file::unreadable_text(path, &err)),
        }
    }
    // Редагований проєкт; якщо його формат ще не підтримується — лише перегляд.
    match crate::objects::load_project(path) {
        // Нарізана пластина під звичайною назвою: редагувати нічого, тож показуємо шари, а не порожній стіл.
        Ok((project, plates)) if project.objects.is_empty() && !named_sliced => match ReadyFile::open(path) {
            Ok(file) => Ok(Opened::Ready(Box::new(file))),
            Err(_) => Ok(Opened::Model { project: Some(Box::new(project)), plates, no_gcode }),
        },
        Ok((project, plates)) => Ok(Opened::Model { project: Some(Box::new(project)), plates, no_gcode }),
        Err(err) => {
            eprintln!("проєкт {}: {err:#}; відкриваю лише для перегляду", path.display());
            let plates = load_model(path).map_err(|err| crate::library::open_error(path, &err))?;
            Ok(Opened::Model { project: None, plates, no_gcode })
        }
    }
}

/// Черга відкриття без повторів: моделі, тоді один G-code. Друге — скільки файлів не взято.
fn open_order(paths: impl IntoIterator<Item = PathBuf>) -> (std::collections::VecDeque<PathBuf>, usize) {
    let mut seen = std::collections::HashSet::new();
    let (gcode, models): (Vec<_>, Vec<_>) =
        paths.into_iter().filter(|p| seen.insert(p.clone())).partition(|p| is_gcode(p));
    let skipped = models.len().saturating_sub(OPEN_AT_ONCE) + gcode.len().saturating_sub(1);
    (models.into_iter().take(OPEN_AT_ONCE).chain(gcode.into_iter().take(1)).collect(), skipped)
}

impl Workspace {
    pub fn new(
        renderer: Renderer,
        library_arg: Option<PathBuf>,
        cloud: crate::device::CloudLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let selection = Selection {
            machine: "Bambu Lab A1 0.4 nozzle".into(),
            process: "0.20mm Standard @BBL A1".into(),
            filament: "Bambu PLA Basic @BBL A1".into(),
            bed_type: BED_TYPES[0].into(),
        };
        let select = |items: Vec<SharedString>, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| Dropdown::new(items, Some(0), cx).searchable("Пошук…", window, cx))
        };
        let weak = cx.weak_entity();
        let machine_select = cx.new(|cx| {
            Dropdown::new(vec![selection.machine.clone().into()], Some(0), cx)
                .searchable("Пошук…", window, cx)
                .with_footer("Вибрати принтери…", crate::ui::IconName::ListChecks, {
                    let weak = weak.clone();
                    move |window, cx| {
                        weak.update(cx, |ws, cx| ws.open_my_printers(window, cx)).ok();
                    }
                })
                .with_footer("Створити принтер…", crate::ui::IconName::CirclePlus, move |window, cx| {
                    weak.update(cx, |ws, cx| ws.open_create_printer(window, cx)).ok();
                })
        });
        let nozzle_select = cx.new(|cx| Dropdown::new(vec!["—".into()], Some(0), cx)
            .menu_min_width(96.)
            .with_tooltip("Діаметр сопла"));
        let bed_select = cx.new(|cx| {
            Dropdown::new(
                BED_TYPES.iter().map(|s| SharedString::from(*s)).collect(),
                Some(0),
                cx,
            )
        });
        let process_select = select(vec![selection.process.clone().into()], window, cx);
        let weak = cx.weak_entity();
        let guide = weak.clone();
        let filament_select = cx.new(|cx| {
            Dropdown::new(vec![selection.filament.clone().into()], Some(0), cx)
                .searchable("Пошук…", window, cx)
                .with_footer("Вибрати філаменти…", crate::ui::IconName::Spool, move |window, cx| {
                    weak.update(cx, |ws, cx| ws.open_my_filaments(window, cx)).ok();
                })
                .with_footer("Каталог філаментів…", crate::ui::IconName::Palette, move |window, cx| {
                    guide.update(cx, |ws, cx| ws.open_filament_guide(window, cx)).ok();
                })
        });

        let preferences = crate::preferences::Preferences::load().unwrap_or_default();
        let arrange_index = crate::tools::ARRANGE_PRESETS.iter()
            .position(|(preset, _)| *preset == preferences.arrange_preset);
        let arrange_select = cx.new(|cx| {
            Dropdown::new(
                crate::tools::ARRANGE_PRESETS.iter().map(|(_, label)| (*label).into()).collect(),
                arrange_index,
                cx,
            )
            .menu_min_width(170.)
            .with_tooltip("Режим розкладання")
        });
        let subscriptions = vec![
            cx.subscribe_in(&arrange_select, window, |this, picker, _: &DropdownEvent, window, cx| {
                if let Some(i) = picker.read(cx).selected_index() {
                    this.preferences.arrange_preset = crate::tools::ARRANGE_PRESETS[i].0;
                    this.save_preferences(cx);
                    window.focus(&this.focus, cx);
                    cx.notify();
                }
            }),
            // Поле, список чи кнопка у фокусі зникли разом зі сторінкою або діалогом: без фокуса
            // не діє жодна клавіша.
            cx.on_focus_lost(window, |this, window, cx| {
                let focus = this.home_focus();
                window.focus(&focus, cx);
            }),
            cx.on_app_quit(|this, _| {
                this.cancel_slice();
                async {}
            }),
            // Модель і сопло — два способи вибрати той самий профіль принтера.
            cx.subscribe_in(&machine_select, window, |this, select, _: &DropdownEvent, window, cx| {
                let machine = select.read(cx).selected_index().and_then(|i| this.machine_for_entry(i));
                this.on_machine_control(machine, window, cx)
            }),
            cx.subscribe_in(&nozzle_select, window, |this, select, _: &DropdownEvent, window, cx| {
                let machine = select.read(cx).selected_index().and_then(|i| this.nozzle_machines.get(i).cloned());
                this.on_machine_control(machine, window, cx)
            }),
            cx.subscribe_in(&process_select, window, |this, _, e, window, cx| {
                this.on_preset_picked(Kind::Process, e, window, cx)
            }),
            cx.subscribe_in(&filament_select, window, |this, _, e, window, cx| {
                this.on_preset_picked(Kind::Filament, e, window, cx)
            }),
            cx.subscribe_in(&bed_select, window, |this, _, e: &DropdownEvent, _, cx| {
                let DropdownEvent::Confirm(value) = e;
                // Тип столу зберігається в проєкті (`curr_bed_type`).
                if this.selection.bed_type != *value && this.project.is_some() {
                    this.edited = true;
                }
                this.selection.bed_type = value.to_string();
                this.preview = None;
                this.cancel_slice();
                // Панель «Друк» є й на «Перегляді»: лишаємось там, сцена — знову моделі.
                if this.page == Page::Preview {
                    this.enter_page(Page::Preview, cx);
                }
                cx.notify();
            }),
        ];

        let library_search = cx.new(|cx| {
            gpui_component::input::InputState::new(window, cx)
                .placeholder(crate::i18n::tr("Пошук моделей…"))
        });
        let mut subscriptions = subscriptions;
        subscriptions.push(cx.subscribe(
            &library_search,
            |_, _, event: &gpui_component::input::InputEvent, cx| {
                if matches!(event, gpui_component::input::InputEvent::Change) {
                    cx.notify();
                }
            },
        ));

        let cut_position = cx.new(|_| crate::widgets::Slider::single(1000, false));
        subscriptions.push(cx.subscribe(
            &cut_position,
            |this, _, _: &crate::widgets::SliderEvent, cx| {
                this.dirty = true;
                cx.notify();
            },
        ));
        let (section, section_field) = crate::section_view::SectionView::new(window, cx);
        subscriptions.push(section_field);
        let docks = crate::panels::Docks::new(&preferences.panels);
        let mut this = Self {
            mcp: Default::default(),
            access: Default::default(),
            joined: false,
            origin: Default::default(),
            draft_stamp: None,
            waiting_settings: None,
            chat_changes: Default::default(),
            chat_changes_all: false,
            preferences,
            arrange_select,
            jobs: Default::default(),
            page: Page::Home,
            library_search,
            renderer,
            camera: Camera::default(),
            navigation: Default::default(),
            library: Vec::new(),
            library_dir: library::default_dir(),
            library_roots: Vec::new(),
            library_session_root: None,
            library_collapsed: Default::default(),
            library_menu: None,
            library_scan: None,
            library_scanning: false,
            library_watch: None,
            library_selected: None,
            library_plate: 0,
            library_panel: false,
            recent: Vec::new(),
            recent_scroll: gpui::ScrollHandle::new(),
            library_details: Default::default(),
            library_details_task: None,
            library_bed: None,
            library_hover_tab: None,
            source_watch: Default::default(),
            path: None,
            model_name: crate::i18n::tr("кубик 20 мм").into(),
            plate_bounds: Default::default(),
            plates: vec![Plate {
                number: 1,
                name: None,
                mesh: Mesh::calibration_cube(),
            }],
            active_plate: 0,
            error: None,
            engine: None,
            engine_label: crate::i18n::tr("Рушій…").into(),
            engine_identity: None,
            packages: Default::default(),
            fast_preview_installing: false,
            updates: Default::default(),
            instant: Default::default(),
            engine_loading: false,
            profile_recovery: None,
            allow_newer_file: false,
            engine_revision: 0,
            settings_schema: crate::preset_editor::schema(),
            presets: None,
            presets_reload: None,
            printer_catalog: None,
            printer_catalog_for: 0,
            project_banner: Default::default(),
            colour_ui: Default::default(),
            guard: Default::default(),
            project_machine: None,
            filament_catalog: None,
            filament_catalog_for: 0,
            project_filament: None,
            selection,
            machine_select,
            nozzle_select,
            machine_entries: Vec::new(),
            nozzle_machines: Vec::new(),
            bed_select,
            process_select,
            process_hints_for: Default::default(),
            guide_pick: None,
            filament_select,
            process_editor: None,
            engine_choice: None,
            engine_choice_revision: 0,
            slice_after_engine_switch: None,
            slice_exhausted: false,
            slice_fallback: None,
            own_review: Default::default(),
            claude: Default::default(),
            recovery_carry: None,
            profile_fetch: Default::default(),
            filament_editor: None,
            machine_editor: None,
            slice_state: SliceState::Idle,
            early_preview: None,
            open_queue: Default::default(),
            ready_file: None,
            bed_look: String::new(),
            slice_revision: 0,
            plate_slicing: Default::default(),
            checks: Default::default(),
            scene_labels: Default::default(),
            preview: None,
            preview_shelf: Default::default(),
            photo_memory: None,
            cloud: CloudState::default(),
            open_plugin: Default::default(),
            modal: None,
            page_entered: false,
            modal_document: None,
            modal_focus: cx.focus_handle(),
            modal_primary: None,
            modal_serial: 0,
            leaving: None,
            fields_stale: false,
            wizard: None,
            toasts: Vec::new(),
            next_toast: 0,
            project: None,
            history: Default::default(),
            history_pending: None,
            selected: None,
            selected_volume: None,
            selected_layer_range: None,
            selected_instances: Vec::new(),
            collapsed_objects: Default::default(),
            show_modifiers: true,
            boolean_preview: true,
            geometry_revision: 0,
            project_epoch: 0,
            // Номери вкладок закритого вікна ще чинні.
            epoch_counter: crate::background::agent(cx).read(cx).kept.epoch,
            tabs: Vec::new(),
            tab_cursor: 0,
            volume_bounds_cache: Default::default(),
            instance_bounds_cache: Default::default(),
            boolean: Default::default(),
            window_handle: window.window_handle(),
            gpu_meshes: Default::default(),
            pick_meshes: Default::default(),
            local_box_cache: Default::default(),
            geometry_error: None,
            cut_enabled: false,
            xray: false,
            cut_ghost: crate::preferences::Preferences::load()
                .unwrap_or_default()
                .section_plane,
            cut_axis: 2,
            cut_below: false,
            cut_position,
            section,
            view_menu: Default::default(),
            hovered: None,
            hover_on_selected: false,
            plate_hover: None,
            plate_press: None,
            edited: false,
            last_window_title: "Slicenv".to_owned(),
            untitled: false,
            save_target: None,
            transform_inputs: None,
            scrub: None,
            scrub_bindings: Default::default(),
            viewport_bounds: None,
            drag_moved: false,
            moving: None,
            moving_group: Vec::new(),
            click_collapse: None,
            panning: None,
            pan_grab: None,
            focus: cx.focus_handle(),
            docks,
            project_bar: Default::default(),
            frame: None,
            frame_size: (0, 0),
            viewport_failed: false,
            panels: Default::default(),
            gpu_wait: None,
            dirty: true,
            drag_from: None,
            tool: None,
            tool_panel: None,
            cut: None,
            measure: None,
            hull: None,
            hull_hover: None,
            gizmo_hot: None,
            gizmo_drag: None,
            live_drag: None,
            file_menu: None,
            strips: Default::default(),
            scene_menu: None,
            preset_menu: None,
            context_press: None,
            face_hover: None,
            _subscriptions: subscriptions,
        };
        let (inputs, subs) = crate::objects::TransformInputs::new(window, cx);
        this.transform_inputs = Some(inputs);
        this._subscriptions.extend(subs);
        let (panel, subs) = crate::tool_panels::ToolPanel::new(window, cx);
        this.tool_panel = Some(panel);
        this._subscriptions.extend(subs);
        let (cut, subs) = crate::cut_tool::CutState::new(window, cx);
        this.cut = Some(cut);
        this._subscriptions.extend(subs);
        this.show_plate(0);
        this.init_library(library_arg, window, cx);
        this.refresh_theme(cx);
        this.watch_system_theme(window, cx);
        this.load_presets(window, cx);
        this.start_cloud(cloud, window, cx);
        this.restart_mcp(window, cx);
        this.watch_background(window, cx);
        this.start_update_checks(cx);
        window.focus(&this.focus, cx);
        if !this.preferences.wizard_done && paths::env("SLICENV_NO_WIZARD").is_none() {
            this.open_wizard(window, cx);
        }
        this
    }

    /// Перемикає вкладку й те, що малює 3D-сцена: модель на «Підготовці», траєкторії на «Перегляді».
    pub fn enter_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.finish_scene_gesture();
        self.cancel_navigation();
        self.scene_menu = None;
        self.close_view_menu(cx);
        self.preset_menu = None;
        let previous = self.page;
        self.page_entered |= previous != page;
        // Камера (MJPEG-потік чи знімки) живе лише на сторінці «Пристрій».
        if page != Page::Device {
            self.cloud.hide_camera();
            self.release_live_later(cx);
        }
        self.page = page;
        // «Перегляд» малює активну пластину в початку координат (див. `solo_plate`): камера
        // переходить разом з нею, щоб на обох сторінках дивитися на ту саму пластину.
        if previous == Page::Preview && page != Page::Preview {
            let number = self.plates.get(self.active_plate).map_or(0, |p| p.number);
            self.camera.target += self.plate_offset(number);
        }
        self.drag_from = None;
        self.panning = None;
        self.moving = None;
        self.gizmo_drag = None;
        self.drag_moved = false;
        self.stop_playback();
        self.renderer.set_clip_plane(None);
        self.renderer.set_section_plane(None);
        self.renderer.set_cut_tint(None);
        if page == Page::Preview
            && let Some(preview) = &self.preview
        {
            self.renderer.set_mesh(&Mesh::default());
            self.renderer.set_toolpath(&preview.active_built().gpu);
            self.renderer.set_show_travel(preview.show_travel);
            self.renderer.set_show_bed(preview.show_bed);
            // «Фото» живе лише на цій сторінці: повернення відновлює його з того самого стану.
            let photo = preview
                .photo
                .as_ref()
                .filter(|p| p.on && p.built.is_some())
                .map(|p| p.settings());
            match photo {
                Some(photo) => self.renderer.set_photo(Some(photo)),
                None => self.rest_photo(),
            }
        } else {
            self.rest_photo();
            self.renderer.set_show_bed(true);
            self.renderer.clear_toolpath();
            self.renderer.set_overlay(&[]);
            self.sync_plate_scene();
        }
        // «Перегляд» до нарізки показує ту саму сцену, що й «Підготовка», але моделі —
        // напівпрозорим сірим силуетом, як у Bambu Studio.
        self.renderer
            .set_ghost_models(page == Page::Preview && self.preview.is_none());
        if page == Page::Prepare {
            self.refresh_prepare_mesh();
        }
        self.refresh_modifiers();
        self.update_highlight();
        if page == Page::Preview {
            // Пластина вже нарізана (зокрема чергою «Нарізати всі»): показуємо її G-code.
            if self.preview.as_ref().is_none_or(|p| p.contours)
                && !self.jobs.is_running(JobKind::GcodePreview)
                && let Some(number) = self.plate_to_slice()
                && self.plate_status(number) == crate::plate_strip::PlateStatus::Sliced
                && let Some(gcode) = self.plate_gcode(number)
            {
                self.load_preview(gcode, false, cx);
            }
            self.apply_preview_view(cx);
            if previous != Page::Preview {
                self.frame_active_plate();
            }
        }
        self.dirty = true;
    }

    /// Клавіші сцени, коли фокус на самій сцені (а не в полі вводу).
    fn scene_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.covered()
            || !self.focus.is_focused(window)
            || event.keystroke.modifiers.control
            || event.keystroke.modifiers.alt
        {
            return;
        }
        let key = event.keystroke.key.as_str();
        let handled = match self.page {
            Page::Preview if self.strips.menu_open() => self.strip_menu_key(key, cx),
            Page::Preview if key == "m" || key == "menu" => {
                self.toggle_strip_menu(None, true, window, cx);
                true
            }
            Page::Preview => {
                self.preview_key(key, event.keystroke.modifiers.shift, cx)
                    || self.camera_key(key)
                    || self.view_mode_key(key, event.keystroke.modifiers.shift, cx)
            }
            Page::Prepare => {
                self.camera_key(key)
                    || self.view_mode_key(key, event.keystroke.modifiers.shift, cx)
                    || self.tool_key(key, window, cx)
                    || (!event.keystroke.modifiers.shift && self.scene_action_key(key, window, cx))
            }
            _ => false,
        };
        if handled {
            if self.page == Page::Preview {
                self.apply_preview_view(cx);
            }
            cx.notify();
            cx.stop_propagation();
        }
    }

    // ---- модель ----

    pub(crate) fn load_thumbnails(&mut self, cx: &mut Context<Self>) {
        // Лише записи без прев’ю: після пересканування решта вже має своє.
        let paths: Vec<PathBuf> = self
            .library
            .iter()
            .filter(|e| e.thumbnail.is_none())
            .map(|e| e.path.clone())
            .collect();
        if paths.is_empty() {
            return;
        }
        // Багатоетапна задача: проміжні оновлення бібліотеки, `finish` — наприкінці.
        let job = self.jobs.begin(JobKind::Thumbnails);
        let task = cx.spawn(async move |this, cx| {
            // Етап 1: швидке читання наявних превʼю (3MF, сусідні PNG, диск-кеш)
            let (paths_back, cached) = cx
                .background_executor()
                .spawn(async move {
                    let cached = paths
                        .iter()
                        .map(|p| library::load_thumbnail_fast(p))
                        .collect::<Vec<_>>();
                    (paths, cached)
                })
                .await;

            let mut missing = Vec::new();
            this.update(cx, |this, cx| {
                // Бібліотеку могли пересканувати, поки читали диск: зіставляємо за шляхом.
                for (path, thumb) in paths_back.into_iter().zip(cached) {
                    let Some(i) = this.library.iter().position(|e| e.path == path) else {
                        continue;
                    };
                    if thumb.is_some() {
                        this.library[i].thumbnail = thumb;
                    } else {
                        missing.push((i, path));
                    }
                }
                cx.notify();
            })
            .ok();

            if !missing.is_empty() {
                // Етап 2: фонова генерація відсутніх превʼю з прогресивним оновленням
                for (index, path) in missing {
                    let load_path = path.clone();
                    let thumb = cx
                        .background_executor()
                        .spawn(async move { library::load_thumbnail(&load_path) })
                        .await;
                    if thumb.is_some() {
                        let _ = this.update(cx, |this, cx| {
                            let found = match this.library.get(index) {
                                Some(e) if e.path == path => Some(index),
                                _ => this.library.iter().position(|e| e.path == path),
                            };
                            if let Some(entry) = found.map(|i| &mut this.library[i]) {
                                entry.thumbnail = thumb;
                                cx.notify();
                            }
                        });
                    }
                }
            }
            let _ = this.update(cx, |this, _| this.jobs.finish(job));
        });
        self.jobs.attach(job, task);
    }

    /// Кілька файлів (командний рядок, файловий менеджер): кожен проєкт — у своїй вкладці, по
    /// черзі. G-code показує сама сторінка «Перегляд», тож із кількох лишився б останній: беремо
    /// перший і відкриваємо після проєктів.
    pub(crate) fn open_many(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.jobs.is_running(JobKind::Open) {
            self.open_queue.clear();
        }
        let (queue, skipped) = open_order(self.open_queue.drain(..).chain(paths));
        self.open_queue = queue;
        if skipped > 0 {
            self.toast(crate::widgets::ToastKind::Warning, crate::tr_format!("Не відкрито файлів: {n}. За раз — до {max} моделей і один G-code", n = skipped, max = OPEN_AT_ONCE), cx);
        }
        self.open_next(window, cx);
    }

    fn open_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while !self.jobs.is_running(JobKind::Open) {
            let Some(path) = self.open_queue.pop_front() else { return };
            self.open_file(path, window, cx);
        }
    }

    pub fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_queue.clear();
        self.open_file(path, window, cx);
    }

    fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // Готовий G-code — одразу «Перегляд» (GUI-бенч Preview, файли з інших слайсерів).
        // Проєкт не замінюється, тож і питати про незбережені зміни не треба: confirm_discard
        // скинув би `edited`, а зміни лишились би в пам’яті без захисту.
        if is_gcode(&path) {
            self.cancel_slice();
            self.load_foreign_preview(path, cx);
            return;
        }
        // Файл уже відкрито в іншій вкладці — переходимо на неї.
        if let Some(index) = self.parked_tab(&path) {
            self.switch_tab(index, cx);
            return;
        }
        if self.path.as_deref() == Some(path.as_path()) && !self.untitled {
            // Той самий файл ще раз — перечитати з диска; зміни в пам’яті буде втрачено.
            // `edited` лишається до самої заміни: файл може й не прочитатися.
            let retry = path.clone();
            if crate::objects::confirm_discard(self, window, cx, move |ws, _, cx| ws.reload(retry.clone(), cx)) {
                self.reload(path, cx);
            }
            return;
        }
        if !self.can_leave_document(cx) {
            // Інший файл відкривається в новій вкладці; поточний проєкт лишається у своїй.
            return;
        }
        // Нове відкриття замінює попереднє; документ воно й так замінює повністю.
        self.load(path, JobTarget::any(), false, cx);
    }

    /// Моделі з нарізаного файлу — як звичайний проєкт.
    pub(crate) fn open_models(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.parked_tab(&path) {
            self.switch_tab(index, cx);
        } else if self.path.as_deref() == Some(path.as_path()) && !self.untitled {
            self.enter_page(Page::Prepare, cx);
        } else if self.can_leave_document(cx) {
            self.load(path, JobTarget::any(), true, cx);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Перечитати відкритий файл. Перейшли на іншу вкладку, поки він читався, — документ
    /// лишається зі своїми змінами, а не з’являється другою вкладкою.
    fn reload(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.cancel_slice();
        let target = self.job_target();
        self.load(path, target, true, cx);
    }

    fn load(&mut self, path: PathBuf, target: JobTarget, as_project: bool, cx: &mut Context<Self>) {
        let load_path = path.clone();
        let subject = path.clone();
        let job = self.spawn_job(
            JobKind::Open,
            target,
            move || open_document(&load_path, as_project),
            move |this, result, window, cx| match result {
                Ok(Opened::Model { project, plates, no_gcode }) => {
                    this.install_with_open_mode(project.map(|p| *p), plates, path, window, cx);
                    if no_gcode {
                        let text = crate::i18n::tr("У файлі немає G-code, тому відкрито його моделі. Наріжте їх перед друком.");
                        this.toast(crate::widgets::ToastKind::Warning, text, cx);
                    }
                    crate::background::trim_memory_soon(cx);
                }
                Ok(Opened::Ready(file)) => this.show_ready_file(*file, cx),
                Err(text) => this.error = Some(text.into()),
            },
            cx,
        );
        if let Some(job) = job {
            let name = subject
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            self.jobs
                .set_label(job, crate::tr_format!("Відкриваю {name}…"));
            self.jobs.set_subject(job, subject);
        }
    }

    /// Common completion path for UI file loading and MCP open_project.
    pub(crate) fn install_open_project(
        &mut self,
        project: Option<project::Project>,
        plates: Vec<Plate>,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.finish_scene_gesture();
        let carried = self.chat_changes.carried();
        // Інший файл — нова вкладка: поточний документ паркується з усім своїм станом.
        // Той самий файл (перечитування) замінює документ у своїй вкладці.
        if self.untitled || self.path.as_deref() != Some(path.as_path()) {
            self.park_active();
        }
        // Той самий файл перечитано: незбережене людина щойно відкинула.
        self.drop_draft();
        self.origin = Default::default();
        self.waiting_settings = None;
        self.history.clear();
        self.clear_document_ui();
        self.cancel_slice();
        // MCP open_project замінює й незавершене відкриття з UI.
        self.jobs.cancel(JobKind::Open);
        self.fresh_epoch();
        self.project = project;
        self.rebuild_instance_bounds();
        self.sync_model_color();
        self.edited = false;
        self.untitled = false;
        self.save_target = None;
        self.remember_file(&path, cx);
        self.model_name = path
            .file_name()
            .map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            )
            .into();
        self.path = Some(path);
        self.sync_active_tab();
        self.plates = plates;
        self.invalidate_plate_bounds();
        self.active_plate = usize::MAX;
        self.show_plate(0);
        self.preview = None;
        self.enter_page(Page::Prepare, cx);
        self.machine_editor = None;
        self.process_editor = None;
        self.filament_editor = None;
        self.rebuild_editors();
        self.project_banner = Default::default();
        self.apply_project_presets(cx);
        self.open_chat_changes(carried);
        self.edited = false;
        // MCP open_project повертається одразу: без цього вікно лишається зі старим кадром.
        cx.notify();
    }

    pub fn show_plate(&mut self, index: usize) {
        if self.active_plate != index {
            self.finish_scene_gesture();
        }
        if index >= self.plates.len() {
            return;
        }
        if self.active_plate != index {
            // Геометрія не змінилась: нарізки пластин лишаються чинними, а нарізка іншої
            // пластини (зокрема черга «Нарізати всі») триває.
            self.reset_geometry_caches();
            self.rebuild_instance_bounds();
            self.remember_photo(true);
            if self.active_plate < self.plates.len() {
                self.shelve_preview(self.plates[index].number);
            } else {
                // Відкрито інший проєкт чи вкладку.
                self.preview = None;
                self.preview_shelf.clear();
            }
            self.early_preview = None;
            self.slice_revision = self.slice_revision.wrapping_add(1);
            self.jobs.cancel(JobKind::GcodePreview);
        }
        let initial = self.active_plate >= self.plates.len();
        self.active_plate = index;
        self.restore_slice_state();
        self.sync_plate_scene();
        if initial {
            self.fit_all_plates();
        }
        self.refresh_modifiers();
        self.update_highlight();
        self.dirty = true;
    }

    pub fn prompt_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = crate::file_menu::prompt_open(
            window,
            crate::file_menu::OpenKind::Project,
            "Відкрити модель",
            false,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = paths.await.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| this.open(path, window, cx))
                .ok();
        })
        .detach();
    }

    // ---- пресети ----

    fn load_presets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match crate::engines::startup_engine() {
            // Рушія немає: про це кажуть майстер, «Головна», кнопка «Встановити рушій» і панель.
            Err(e) => eprintln!("[engines] {e:#}"),
            engine => self.activate_engine(engine, window, cx),
        }
        // Інакше — коли рушій завантажиться (`switch_engine`).
        if !self.engine_loading {
            self.join_background(window, cx);
        }
    }

    /// Для 3MF беремо профілі, з якими проєкт збережений (якщо вони підходять до принтера).
    pub(crate) fn apply_project_presets(&mut self, cx: &mut Context<Self>) {
        let edited = self.edited;
        let Some(path) = &self.path else {
            self.project_machine = None;
            self.project_filament = None;
            return;
        };
        let project = slicer::project_selection(path);
        self.project_machine = project.as_ref().map(|p| p.machine.clone()).filter(|m| !m.is_empty());
        self.project_filament = project.as_ref().map(|p| p.filament.clone()).filter(|f| !f.is_empty());
        if let Some(project) = project {
            let machine = self.selection.machine.clone();
            self.set_selection(
                Selection {
                    machine,
                    ..project.clone()
                },
                cx,
            );
            if let Some(config) = self.project.as_ref().map(|p| p.config.clone()) {
                for (kind, editor, saved_for) in [
                    (Kind::Machine, &mut self.machine_editor, &project.machine),
                    (Kind::Process, &mut self.process_editor, &project.process),
                    (Kind::Filament, &mut self.filament_editor, &project.filament),
                ] {
                    let Some(editor) = editor.as_mut() else { continue };
                    // Що з цього автор змінив свідомо — каже сам файл; діалог відмінностей ділить за цим.
                    let intended = crate::project_values::intended_keys(&config, kind.into())
                        .unwrap_or_default();
                    crate::project_values::apply_saved_project(
                        editor,
                        self.presets.as_deref(),
                        saved_for,
                        &config,
                        &intended,
                    );
                }
                self.project_banner.undo.clear();
                // Колір філаменту з проєкту — у редакторі лише тепер (`model_color`).
                self.sync_model_color();
            }
        }
        self.edited = edited;
    }

    /// Нормалізує вибір і синхронізує з ним усі списки.
    pub fn set_selection(&mut self, selection: Selection, cx: &mut Context<Self>) {
        if selection != self.selection && self.project.is_some() {
            self.edited = true;
        }
        let Some(store) = self.presets.clone() else {
            return;
        };
        self.selection = store.sanitize(selection);
        // Тип столу, якого нова модель не підтримує (`not_support_bed_type`), — на перший її.
        if let (_, Some(bed)) = self.bed_types() {
            self.selection.bed_type = bed;
        }

        let names = |kind: Kind, machine: &str| -> Vec<SharedString> {
            store
                .compatible(kind, machine)
                .into_iter()
                .map(|p| SharedString::from(p.name.clone()))
                .collect()
        };
        let machine = self.selection.machine.clone();
        // Принтер (модель · сопло · стіл) — лише «Мої принтери», див. `printer_block`.
        self.sync_printer_controls(cx);
        let lists = [
            (
                &self.process_select,
                names(Kind::Process, &machine),
                self.selection.process.clone(),
            ),
            // Філамент — лише «Мої філаменти» (порожній перелік — усі), див. `my_filaments`.
            (
                &self.filament_select,
                self.filament_names(&machine),
                self.selection.filament.clone(),
            ),
        ];
        for (select, items, current) in lists {
            let index = items
                .iter()
                .position(|n| n.as_ref() == current)
                .unwrap_or(0);
            select.update(cx, |state, cx| {
                state.set_presets(items, cx);
                state.set_selected_index(Some(index), cx);
            });
        }
        // Читає файли профілів принтера: лише коли змінився принтер або самі профілі.
        let processes = names(Kind::Process, &machine);
        let hints_for = (std::sync::Arc::as_ptr(&store) as usize, machine.clone(), processes.clone());
        if self.process_hints_for != hints_for {
            let notes = crate::process_hints::notes(&store, &machine, &processes);
            self.process_select.update(cx, |state, cx| state.set_notes(notes, cx));
            self.process_hints_for = hints_for;
        }
        self.rebuild_editors();
        let (lo, hi) = self.bed_bounds();
        self.renderer
            .set_bed_bounds(lo.map(|v| v as f32), hi.map(|v| v as f32));
        // Готовий G-code з файлу лишається: під час запуску профілі завантажуються вже після нього.
        self.preview.take_if(|p| !p.foreign);
        if self.page == Page::Preview {
            // Сцену без G-code він складає сам; поверх шарів відкритого файлу моделям не місце.
            self.enter_page(Page::Preview, cx);
        } else {
            self.sync_plate_scene();
        }
        self.dirty = true;
        self.cancel_slice();
        cx.notify();
    }

    pub(crate) fn on_preset_picked(
        &mut self,
        kind: Kind,
        event: &DropdownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let DropdownEvent::Confirm(value) = event;
        let mut selection = self.selection.clone();
        match kind {
            Kind::Machine => {
                selection.machine = value.to_string();
                // Вибір принтера переживає перезапуск і для керованих рушіїв (без BambuStudio.conf).
                self.preferences.printer = value.to_string();
                self.save_preferences(cx);
                if let Some(store) = &self.presets {
                    selection = machine_selection(store, &self.preferences.my_filaments, value, &self.selection);
                }
            }
            Kind::Process => selection.process = value.to_string(),
            Kind::Filament => selection.filament = value.to_string(),
        }
        self.set_selection(selection, cx);
    }

    // ---- нарізка ----

    pub fn plate_to_slice(&self) -> Option<u32> {
        self.path.as_ref()?;
        let number = self.plates.get(self.active_plate)?.number;
        (number > 0).then_some(number)
    }

    /// Нарізати показану пластину (окрема нарізка зупиняє чергу «Нарізати всі»).
    pub fn start_slice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plate) = self.plate_to_slice() else {
            return;
        };
        self.abort_slice();
        self.start_plate_slice(plate, window, cx);
    }

    /// Незбережені правки поверх вибраних профілів — те, що йде в нарізку.
    pub(crate) fn preset_overrides(&self) -> slicer::Overrides {
        let of = |editor: &Option<crate::preset_editor::PresetEditor>| {
            editor.as_ref().map(|e| e.overrides()).unwrap_or_default()
        };
        slicer::Overrides {
            machine: of(&self.machine_editor),
            process: of(&self.process_editor),
            filament: of(&self.filament_editor),
        }
    }

    /// Чекає на G-code пластини `plate`, поки рушій ще працює (далі він пише `.gcode.3mf`:
    /// 0,1–0,25 с на малій пластині, 0,6–0,9 с на 250 тис. △), і відкриває з нього Preview,
    /// коли пластину вибрано в «Перегляді» (зокрема вибрано вже під час нарізки). Живе, поки
    /// триває задача `job`; зупинену нарізку замінює попередньою (`release_stopped_early_preview`).
    /// `fast` — контури швидкого перегляду: показуються першими, G-code рушія їх замінює.
    pub(crate) fn watch_early_gcode(
        &mut self,
        plate: u32,
        job: crate::jobs::JobId,
        token: slicer::SliceCancellation,
        fast: Option<crate::fast_preview::Slot>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            // G-code, з якого цей спостерігач відкрив ранній Preview.
            let mut shown: Option<PathBuf> = None;
            // Тека швидкого перегляду живе, доки триває нарізка.
            let mut contours: Option<crate::fast_preview::Output> = None;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(20))
                    .await;
                let ready = token.gcode_ready();
                if contours.is_none() {
                    contours = fast.as_ref().and_then(|slot| slot.lock().unwrap().take());
                }
                let stop = this
                    .update(cx, |this, cx| {
                        if this.jobs.current(JobKind::Slice) != Some(job) {
                            if let Some(gcode) = &shown {
                                this.release_stopped_early_preview(plate, gcode, cx);
                            }
                            return true;
                        }
                        if this.plate_to_slice() != Some(plate) {
                            return false;
                        }
                        if let Some(gcode) = ready {
                            if this.early_preview.as_ref().is_none_or(|e| e.contours) {
                                shown = Some(gcode.clone());
                                this.load_early_preview(plate, gcode, false, cx);
                            }
                        } else if let Some(output) = &contours
                            && this.early_preview.is_none()
                        {
                            shown = Some(output.gcode.clone());
                            this.load_early_preview(plate, output.gcode.clone(), true, cx);
                        }
                        false
                    })
                    .unwrap_or(true);
                if stop {
                    break;
                }
            }
        })
        .detach();
    }

    /// Іде нарізка з UI.
    pub fn slicing(&self) -> bool {
        self.jobs.is_running(JobKind::Slice)
    }

    /// Змінився вхід нарізки, спільний для всіх пластин (профілі, значення редакторів,
    /// рушій): нарізки всіх пластин застаріли, нарізка й черга зупиняються.
    pub(crate) fn cancel_slice(&mut self) {
        self.bump_slice_settings();
        self.stop_slice();
    }

    /// Вхід нарізки змінився: зупиняє нарізку, чергу «Нарізати всі» й завантаження прев’ю та
    /// підвищує ревізію, тож запізнілі результати відкидаються. Готові нарізки інших пластин
    /// лишаються чинними. Нарізка, на яку чекає AI-агент, доходить до кінця вже лише для нього
    /// (`plate_slice`); спинити й її — [`Self::abort_slice`].
    pub(crate) fn stop_slice(&mut self) {
        let awaited = self.release_slice_run();
        self.clear_slice_queue();
        self.slice_revision = self.slice_revision.wrapping_add(1);
        if awaited {
            self.jobs.rekind(JobKind::Slice, JobKind::McpSlice);
        }
        for kind in [JobKind::Slice, JobKind::GcodePreview] {
            // Готовий G-code з файлу від профілів і моделі не залежить.
            if kind != JobKind::GcodePreview || !self.reading_foreign_preview() {
                self.jobs.cancel(kind);
            }
        }
        // Рушій спільний для GUI і MCP-сесій поза цим вікном.
        if !self.jobs.is_running(JobKind::McpSlice) {
            slicer::cancel_active_slice();
        }
        // Ранній Preview спостерігач нарізки замінить попередньою нарізкою (див.
        // `release_stopped_early_preview`): тут немає `cx`.
        if let Some(early) = &mut self.early_preview {
            early.stopped = true;
        }
        self.restore_slice_state();
    }

    // ---- оболонка ----

    pub fn bed_bounds(&self) -> ([f64; 2], [f64; 2]) {
        self.presets
            .as_ref()
            .and_then(|s| s.bed_bounds(&self.selection.machine))
            .unwrap_or(([0.0, 0.0], [project::BED_SIZE, project::BED_SIZE]))
    }

    /// Рушія нарізки немає й він не завантажується: нарізати нічим, наступний крок —
    /// встановити його. Смуга під сценою й панель профілів кажуть це однаково.
    pub fn engine_missing(&self) -> bool {
        self.engine.is_none() && !self.engine_loading
    }

    /// Показану пластину можна нарізати просто зараз.
    pub fn can_slice(&self) -> bool {
        self.slicing_ready() && self.slice_blocker().is_none()
    }

    /// Є рушій і профілі, і рушій вільний; чи є що різати на самій пластині — `slice_blocker`.
    pub(crate) fn slicing_ready(&self) -> bool {
        self.plate_to_slice().is_some()
            && !self.selection.process.is_empty()
            && !self.selection.filament.is_empty()
            && self.engine.is_some()
            && !self.engine_loading
            && self.presets.is_some()
            && !self.slicing()
    }

    /// Заголовок як у Zed: «Головна» й вкладка проєкту ліворуч, глобальний стан принтера й
    /// налаштування праворуч. Режими й дії проєкту — у панелі над центром (`project_bar`).
    fn title_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let z = zed();
        let gnome = crate::theme::gnome();
        // GNOME: кнопки заголовка 34 px із заокругленням 9 px, як у header bar libadwaita.
        let roomy = move |d: gpui::Stateful<gpui::Div>| {
            if gnome { d.size(px(34.)).rounded(px(9.)) } else { d }
        };
        let (printer, printer_color, live) = self.cloud.summary();
        let separator = || {
            div()
                .flex_none()
                .w(px(1.))
                .h(px(16.))
                .mx(px(4.))
                .bg(z.border)
        };

        let content =
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(if gnome { 4. } else { 2. }))
                .h_full()
                .pr(px(6.))
                .child(
                    roomy(ui::icon_button("home-page", Page::Home.icon(), Page::Home.hint()))
                        .no_window_drag()
                        .toggled(self.page == Page::Home)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.enter_page(Page::Home, cx);
                            cx.notify();
                        })),
                )
                .when(!gnome, |d| d.child(separator()))
                // Вкладки відкритих проєктів; без жодного — «Відкрити модель…» і той самий «+»,
                // що стоїть за останньою вкладкою: новий проєкт доступний і без вкладок.
                .child(if self.tabs.is_empty() {
                    let tip: SharedString = crate::i18n::tr("Відкрити 3MF, STL чи G-code (Ctrl+O)").into();
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(2.))
                        .when(gnome, |d| d.gap(px(4.)))
                        .child(
                            ui::ghost_button("project-name", Some(IconName::FileBox), "Відкрити модель…")
                                .no_window_drag()
                                // GNOME: та сама висота й заокруглення, що в кнопок заголовка й вкладок.
                                .when(gnome, |d| d.h(px(34.)).px(px(10.)).rounded(px(9.)))
                                .text_color(z.text_muted)
                                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                                // Без проєктів картку з бібліотеки кидають сюди — вона відкривається.
                                .drag_over::<crate::home_panel::LibraryDrag>(|s, _, _, _| {
                                    crate::home_panel::drop_highlight(s)
                                })
                                .on_drop(cx.listener(|this, drag: &crate::home_panel::LibraryDrag, window, cx| {
                                    this.drop_library_model(
                                        drag.path.clone(),
                                        crate::home_panel::DropTarget::Open,
                                        window,
                                        cx,
                                    )
                                }))
                                .on_click(cx.listener(|this, _, window, cx| this.prompt_open(window, cx))),
                        )
                        .child(
                            ui::icon_button("new-tab", IconName::Plus, "Новий проєкт (Ctrl+N)")
                                .no_window_drag()
                                .flex_none()
                                .when(gnome, |d| d.size(px(34.)).rounded(px(9.)))
                                .on_click(cx.listener(|this, _, window, cx| this.new_project(window, cx))),
                        )
                        .into_any_element()
                } else {
                    self.tab_strip(cx).into_any_element()
                })
                .when(!gnome || self.tabs.is_empty(), |d| d.child(div().flex_1()))
                .children(self.claude_button(window, cx))
                .child(
                    div()
                        .id("printer-pill")
                        .no_window_drag()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(6.))
                        .h(px(24.))
                        .px(px(8.))
                        .rounded(px(4.))
                        .when(gnome, |d| d.h(px(34.)).px(px(10.)).rounded(px(9.)))
                        .cursor_pointer()
                        .text_sm()
                        .text_color(z.text_muted)
                        .hover(|s| s.bg(z.element_hover).text_color(z.text))
                        .child(ui::icon(IconName::Printer))
                        .child(self.cloud.indicator("titlebar-cloud", printer_color, live))
                        .child(printer)
                        .tooltip({
                            let machine = self.selection.machine.clone();
                            move |window, cx| {
                                Tooltip::new(crate::tr_format!("Пристрої · профіль: {machine}"))
                                    .build(window, cx)
                            }
                        })
                        .when(self.page == Page::Device, |d| d.bg(z.element_selected))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.enter_page(Page::Device, cx);
                            cx.notify();
                        })),
                )
                .child(
                    roomy(ui::icon_button(
                        "open-preferences",
                        IconName::Settings,
                        "Налаштування (Ctrl+,)",
                    ))
                    .no_window_drag()
                    .on_click(cx.listener(|this, _, window, cx| this.open_preferences(window, cx))),
                );
        if gnome {
            gnome_title_bar(content, window)
        } else {
            TitleBar::new()
                .h(px(TITLE_BAR_HEIGHT))
                .on_close_window(|_, window, cx| crate::background::close_window(window, cx))
                .child(content)
                .into_any_element()
        }
    }

    /// Чи є на сторінці лівий і правий доки, які можна сховати.
    pub(crate) fn docks_here(&self) -> (bool, bool) {
        match self.page {
            // Без бібліотеки й без вибраної моделі бічних панелей на «Головній» немає (`home::render`).
            Page::Home => (!self.library_roots.is_empty(), self.library_panel),
            Page::Prepare => (true, true),
            Page::Preview => (self.preview_framed(), true),
            Page::Device => (true, false),
        }
    }

    /// Кнопка бічної панелі. На всіх сторінках на тому самому місці; відкриту панель показує
    /// зафарбована частина іконки, сховану — сам контур.
    pub(crate) fn dock_toggle(&self, right: bool, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let gnome = crate::theme::gnome();
        let (has_left, has_right) = self.docks_here();
        let (id, outline, filled, tip) = if right {
            ("toggle-right", IconName::PanelRight, "window/panel-right-open.svg", "Права панель (Ctrl+Alt+B)")
        } else {
            ("toggle-left", IconName::PanelLeft, "window/panel-left-open.svg", "Ліва панель (Ctrl+B)")
        };
        let here = if right { has_right } else { has_left };
        let open = here && if right { self.right_dock_shown() } else { self.left_dock_shown() };
        let icon = if open { ui::icon_file(filled) } else { ui::icon(outline) };
        ui::icon_button_content(id, icon.size(px(16.)), tip)
            .no_window_drag()
            .when(gnome, |d| d.size(px(34.)).rounded(px(9.)))
            .inert(!here)
            .when(here, |d| d.on_click(cx.listener(move |this, _, _, cx| this.toggle_dock(right, cx))))
    }

    /// Нижня смуга сторінок без «Готово до друку» — лише кнопки панелей (варіант `Bottom`).
    fn dock_bar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let z = zed();
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(34.))
            .px(px(8.))
            .bg(z.panel)
            .border_t_1()
            .border_color(z.border_variant)
            .child(self.dock_toggle(false, cx))
            .child(self.dock_toggle(true, cx));
        crate::theme::window_bottom(bar)
    }

    /// Помилка фонової роботи (файл не відкрився, 3D не малюється) — сповіщення, що чекає на людину.
    fn show_error(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.error.take()
            && !self.toasts.iter().any(|t| t.text == text)
        {
            self.toast_until_closed(crate::widgets::ToastKind::Error, text, cx);
        }
    }
}

#[cfg(test)]
mod open_tests {
    use super::*;

    fn pack(path: &std::path::Path, files: &[(&str, &str)]) {
        use std::io::Write as _;
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    const EMPTY: &str = r#"<?xml version="1.0"?><model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources/><build/></model>"#;
    const CUBE: &str = r#"<?xml version="1.0"?><model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><object id="1" type="model"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="9" y="0" z="0"/><vertex x="0" y="9" z="0"/><vertex x="0" y="0" z="9"/></vertices><triangles><triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="1" v3="3"/><triangle v1="1" v2="2" v3="3"/><triangle v1="2" v2="0" v3="3"/></triangles></mesh></object></resources><build><item objectid="1"/></build></model>"#;

    /// Нарізаний файл відкривається шарами, навіть якщо в ньому є моделі; без моделей — і під
    /// звичайною назвою (раніше це був порожній стіл).
    #[test]
    fn a_sliced_file_opens_as_layers() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let gcode = ("Metadata/plate_2.gcode", "G1 X1");
        for (name, model) in [("ваза.gcode.3mf", EMPTY), ("ваза.GCODE.3MF", CUBE), ("ваза.3mf", EMPTY)] {
            pack(&at(name), &[("3D/3dmodel.model", model), gcode]);
            let Ok(Opened::Ready(file)) = open_document(&at(name), false) else { panic!("{name}") };
            assert_eq!((file.title.as_str(), file.first_plate()), ("ваза", 2));
        }
        // Проєкт із нарізкою всередині лишається проєктом; моделі нарізаного файлу — на прохання.
        pack(&at("проєкт.3mf"), &[("3D/3dmodel.model", CUBE), gcode]);
        for (name, as_project) in [("проєкт.3mf", false), ("ваза.GCODE.3MF", true)] {
            let opened = open_document(&at(name), as_project);
            assert!(matches!(opened, Ok(Opened::Model { project: Some(p), no_gcode: false, .. }) if p.objects.len() == 1), "{name}");
        }
    }

    #[test]
    fn a_sliced_file_without_gcode_or_broken_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ваза.gcode.3mf");
        pack(&path, &[("3D/3dmodel.model", CUBE)]);
        assert!(matches!(open_document(&path, false), Ok(Opened::Model { no_gcode: true, .. })));
        let text = |path: &std::path::Path| open_document(path, false).err().unwrap();
        pack(&path, &[("3D/3dmodel.model", EMPTY)]);
        let empty = text(&path);
        assert!(empty.contains("G-code") && empty.contains("ваза.gcode.3mf"), "{empty}");
        std::fs::write(&path, b"PK\x03\x04 broken").unwrap();
        assert_ne!(text(&path), empty);
    }

    /// Моделі відкриваються всі, G-code — останнім (він показується поверх), повтори й
    /// зайві файли не відкриваються, а рахуються.
    #[test]
    fn many_files_open_models_first_then_one_gcode() {
        let paths = |names: &[&str]| -> Vec<PathBuf> { names.iter().map(PathBuf::from).collect() };
        let (queue, skipped) = open_order(paths(&["a.gcode", "b.stl", "b.stl", "c.gcode.3mf", "d.GCODE"]));
        assert_eq!(Vec::from(queue), paths(&["b.stl", "c.gcode.3mf", "a.gcode"]));
        assert_eq!(skipped, 1);
        let (queue, skipped) = open_order((0..25).map(|n| PathBuf::from(format!("{n}.stl"))));
        assert_eq!((queue.len(), skipped), (OPEN_AT_ONCE, 5));
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ui::forget_menus();
        // Діалог закрився раніше, ніж кадр побачив у ньому фокус: `on_focus_lost` тоді мовчить.
        if self.modal.is_none() && self.modal_focus.is_focused(window) {
            window.focus(&self.home_focus(), cx);
        }
        let _profile = paths::profile::Span::new("Workspace::render");
        let z = zed();
        self.project_bar.window.set(f32::from(window.viewport_size().width));
        self.measure_docks(f32::from(window.viewport_size().width), cx);
        self.sync_source_watch(cx);
        self.show_document_fields(window, cx);
        self.sync_window_title(window);
        self.sync_slot_colours(cx);
        // Попередній файл прочитано — черга наступного.
        self.open_next(window, cx);
        self.ensure_plate_checks(cx);
        self.ensure_fresh_slices(cx);
        self.ensure_own_review(cx);
        self.ensure_instant_preview(cx);
        self.show_error(cx);
        let content = match self.page {
            Page::Home => crate::home::render(self, window, cx).into_any_element(),
            Page::Prepare => crate::prepare::render(self, window, cx).into_any_element(),
            Page::Preview => crate::preview::page(self, cx).into_any_element(),
            Page::Device => crate::device::render(self, window, cx).into_any_element(),
        };
        if !self.shows_project_bar() {
            self.project_bar.hide();
        }
        // «Головна» й «Пристрій» не мають в’юпорта, який друкує знімок стану щокадру.
        if crate::ui_state::trace_enabled() {
            self.trace_ui_state(cx);
        }

        crate::theme::sync_bottom_corners(window);
        let overlays = self.overlays(window, cx);
        let bottom = if self.shows_ready_strip() {
            let strip = self.viewport_view("ready-strip", crate::ready::strip, cx);
            div().flex_none().w_full().child(strip)
        } else {
            self.dock_bar(cx)
        };
        // Рамку вікна (тінь, смуга зміни розміру) малює `Root` gpui-component 0.8 — один раз.
        // Друга рамка тут із іншою тінню (0 замість 20 px) щокадру перемикала
        // `set_client_inset` 20 ↔ 0: на X11 це `_GTK_FRAME_EXTENTS`, mutter двічі
        // переконфігуровував вікно, а GPUI на кожен ConfigureNotify робив `refresh()` і малював
        // усе вікно наново без кешу — 1,5–12 с перемальовок на ≈50 % ядра після будь-якого кадру.
        div().size_full().child(
            div()
                .child(crate::scrub::capture(cx))
                .when(self.scrub.is_some(), |d| d.cursor_ew_resize())
                .capture_any_mouse_up(cx.listener(
                    |this, event: &gpui::MouseUpEvent, window, cx| {
                        if event.button == gpui::MouseButton::Left {
                            this.scrub_release(event, window, cx);
                        }
                    },
                ))
                .capture_any_mouse_down(cx.listener(
                    |this, event: &gpui::MouseDownEvent, window, cx| {
                        ui::hush_tooltips(event.position);
                        if event.button == gpui::MouseButton::Right && this.scrub.is_some() {
                            this.scrub_end(true, window, cx);
                        }
                    },
                ))
                .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        // Під діалогом Escape закриває діалог, а не зупиняє нарізку.
                        if this.slicing() && !this.covered() && !this.strips.menu_open() && !this.view_menu_open() {
                            this.abort_slice();
                            cx.notify();
                            cx.stop_propagation();
                        } else if this.scrub.is_some() {
                            this.scrub_end(true, window, cx);
                        }
                    }
                }))
                .track_focus(&self.focus)
                .key_context(self.key_context())
                .on_key_down(cx.listener(Self::scene_key))
                .relative()
                .on_action(cx.listener(|_, _: &crate::QuitApplication, _, cx| crate::background::quit(cx)))
                .on_action(cx.listener(|this, _: &crate::OpenPreferences, window, cx| {
                    this.open_preferences(window, cx)
                }))
                .on_action(cx.listener(|this, _: &crate::GoHome, window, cx| {
                    this.go_to_page(Page::Home, window, cx);
                }))
                .on_action(cx.listener(|this, _: &crate::GoPrepare, window, cx| {
                    if this.path.is_some() {
                        this.go_to_page(Page::Prepare, window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &crate::GoPreview, window, cx| {
                    if this.path.is_some() {
                        this.go_to_page(Page::Preview, window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &crate::GoDevices, window, cx| {
                    this.go_to_page(Page::Device, window, cx);
                }))
                .on_action(cx.listener(|this, _: &crate::RefreshLibrary, _, cx| {
                    if this.page == Page::Home {
                        this.rescan_library(cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &crate::SaveProject, window, cx| {
                    this.prompt_save(window, cx)
                }))
                .on_action(cx.listener(|this, _: &crate::SaveProjectAs, window, cx| {
                    this.prompt_save_as(window, cx)
                }))
                .on_action(cx.listener(|this, _: &crate::CloseFile, window, cx| {
                    this.after_field(window, cx, |this, window, cx| this.close_file(window, cx))
                }))
                .on_action(cx.listener(|this, _: &crate::NextTab, window, cx| {
                    this.after_field(window, cx, |this, _, cx| this.cycle_tab(true, cx))
                }))
                .on_action(cx.listener(|this, _: &crate::PreviousTab, window, cx| {
                    this.after_field(window, cx, |this, _, cx| this.cycle_tab(false, cx))
                }))
                .on_action(cx.listener(|this, _: &crate::NewProject, window, cx| {
                    this.after_field(window, cx, |this, window, cx| this.new_project(window, cx))
                }))
                .on_action(
                    cx.listener(|this, _: &crate::OpenFile, window, cx| {
                        this.prompt_open(window, cx)
                    }),
                )
                .on_action(cx.listener(|this, _: &crate::UndoProject, window, cx| {
                    if this.slicing() {
                        this.stop_slice();
                        cx.notify();
                    } else if this.scrub.is_some() {
                        this.scrub_end(true, window, cx);
                    }
                    this.restore_history(false, window, cx);
                }))
                .on_action(cx.listener(|this, _: &crate::RedoProject, window, cx| {
                    if this.scrub.is_some() {
                        this.scrub_end(true, window, cx);
                    }
                    this.restore_history(true, window, cx);
                }))
                .on_action(cx.listener(|this, _: &crate::DeleteSelected, window, cx| {
                    if this.page == Page::Prepare {
                        this.delete_selected(window, cx)
                    }
                }))
                .on_action(
                    cx.listener(|this, _: &crate::DuplicateSelected, window, cx| {
                        if this.page == Page::Prepare {
                            this.duplicate_selected(window, cx)
                        }
                    }),
                )
                .on_action(cx.listener(|this, _: &crate::SelectAll, window, cx| {
                    if this.page == Page::Prepare {
                        this.select_all(false, window, cx)
                    }
                }))
                .on_action(cx.listener(|this, _: &crate::DeleteAll, window, cx| {
                    if this.page == Page::Prepare {
                        this.delete_all(window, cx)
                    }
                }))
                .on_action(cx.listener(|this, _: &crate::MergeAssembly, window, cx| {
                    if this.page == Page::Prepare && this.selected_instances.len() >= 2 {
                        this.merge_selection(window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &crate::SplitAssembly, window, cx| {
                    if this.page == Page::Prepare {
                        this.split_selection(window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &crate::AutoOrient, _, cx| {
                    this.orient_selection(cx);
                }))
                .on_action(cx.listener(|this, _: &crate::ToggleCollapseAll, _, cx| {
                    if this.page == Page::Prepare {
                        this.toggle_collapse_all(cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &crate::SliceNow, window, cx| {
                    if this.can_slice() || this.agent_slicing_other_plate() {
                        this.start_slice(window, cx)
                    } else if let Some(why) = this.slice_blocker().filter(|_| !this.slicing()) {
                        this.toast(crate::widgets::ToastKind::Info, why, cx)
                    } else {
                        this.reveal_agent_slice(cx)
                    }
                }))
                .on_action(cx.listener(|this, _: &crate::PrintPlate, window, cx| this.print_shortcut(window, cx)))
                .on_action(cx.listener(|this, _: &crate::CloseModal, window, cx| {
                    if this.scrub.is_some() {
                        this.scrub_end(true, window, cx);
                    } else if this.modal.is_some() {
                        this.dismiss_modal(cx)
                    } else if this.close_claude_card(cx) {
                    } else if this.guard.popover {
                        this.close_guard_popover(cx);
                    } else if this.colour_ui.open.is_some() {
                        this.close_colour_popover(cx);
                    } else if this.wizard.is_some() {
                        this.close_wizard(window, cx)
                    } else if this.close_strip_menu(cx) || this.close_view_menu(cx) {
                    } else if this.scene_menu.is_some() {
                        this.close_scene_menu(cx)
                    } else if this.preset_menu.is_some() {
                        this.close_preset_menu(cx)
                    } else if !this.escape_scene(window, cx) {
                        cx.propagate()
                    }
                }))
                .on_action(cx.listener(|this, _: &crate::DialogAccept, window, cx| this.accept_dialog(window, cx)))
                .on_action(cx.listener(|this, _: &crate::DialogNext, window, cx| {
                    this.cycle_dialog_focus(true, window, cx)
                }))
                .on_action(cx.listener(|this, _: &crate::DialogPrevious, window, cx| {
                    this.cycle_dialog_focus(false, window, cx)
                }))
                .on_action(cx.listener(|this, _: &crate::LeaveField, window, cx| {
                    if !this.strip_menu_key("enter", cx) {
                        this.finish_field(window, cx)
                    }
                }))
                .on_action(cx.listener(|this, _: &crate::WizardNext, window, cx| {
                    if this.modal.is_none() {
                        this.wizard_next(window, cx)
                    }
                }))
                .on_action(cx.listener(|this, _: &crate::WizardBack, window, cx| {
                    if this.modal.is_none() {
                        this.wizard_back(window, cx)
                    }
                }))
                .on_action(cx.listener(|this, _: &crate::ToggleLeftDock, _, cx| this.toggle_dock(false, cx)))
                .on_action(cx.listener(|this, _: &crate::ToggleRightDock, _, cx| this.toggle_dock(true, cx)))
                .size_full()
                .flex()
                .flex_col()
                .bg(z.background)
                .map(|d| crate::theme::window_corners(d, window, true, true))
                .text_color(z.text)
                .text_sm()
                .font(crate::i18n::ui_font())
                .child(self.title_bar(window, cx))
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .child(content)
                        .children(self.activity_pill(cx)),
                )
                .child(bottom)
                .children(overlays)
                .when(self.scrub.is_some(), |d| {
                    d.child(div().absolute().inset_0().cursor_ew_resize())
                }),
        )
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        // `Jobs` скасовує свої задачі сам (kill рушія GUI й MCP); тут — чужі сесії рушія.
        self.jobs.cancel_all();
        slicer::cancel_active_slice();
    }
}

/// Мініатюри й `plate_N.json` для `.gcode.3mf`, який Slicenv зібрав сам.
pub(crate) fn attach_thumbnails(
    input: &std::path::Path,
    archive: &std::path::Path,
    plate: u32,
    bed_type: &str,
) -> anyhow::Result<()> {
    // Колір — з налаштувань, з якими нарізано (пакет несе їх цілком, разом із вибраним
    // кольором філаменту), інакше з вхідного проєкту.
    let colour_of = |path: &std::path::Path| {
        use std::io::Read as _;
        let mut zip = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
        let mut text = String::new();
        zip.by_name("Metadata/project_settings.config").ok()?.read_to_string(&mut text).ok()?;
        let json: serde_json::Value = serde_json::from_str(&text).ok()?;
        crate::filament_color::first_rgb(&json["filament_colour"])
    };
    let color = colour_of(archive).or_else(|| colour_of(input));
    let images = viewer::plate_images(input, plate, color)
        .ok_or_else(|| anyhow::anyhow!("не вдалося відрендерити пластину {plate}"))?;
    let (lo, hi) = images.bounds;
    let json = serde_json::json!({
        "bbox_all": [lo.x, lo.y, hi.x, hi.y],
        "bed_type": crate::device::bed_code(bed_type),
        "is_seq_print": false,
        "version": 2,
    });
    slicer::attach_plate_assets(
        archive,
        plate,
        &slicer::PlateAssets {
            no_light: Some(images.plate.clone()),
            plate: Some(images.plate),
            small: Some(images.small),
            pick: pick_image(input, archive, plate, images.bounds)
                .inspect_err(|e| eprintln!("[slice] картинка номерів деталей: {e:#}"))
                .unwrap_or_default(),
            top: Some(images.top),
            json: Some(serde_json::to_vec(&json)?),
        },
    )
}

/// `pick_N.png` до пакета, зібраного Slicenv: той самий ракурс, що й `top_N.png`
/// (`viewer::plate_images`), кольори — номери зі списку деталей. `None` — списку немає.
fn pick_image(
    input: &std::path::Path,
    archive: &std::path::Path,
    plate: u32,
    (lo, hi): (glam::Vec3, glam::Vec3),
) -> anyhow::Result<Option<Vec<u8>>> {
    use slicer::object_ids::{PICK_SIZE, labelled_ids, pick_png};
    let labelled = labelled_ids(archive, plate)?;
    if labelled.is_empty() {
        return Ok(None);
    }
    let project = project::Project::load(input)?;
    // Поле навколо деталей: стінка біля самого краю кадру не має випасти з нього.
    let [from, to] = [(lo, -5.0), (hi, 5.0)].map(|(p, edge)| [f64::from(p.x) + edge, f64::from(p.y) + edge]);
    let Some((ids, _)) = mcp::part_ids::find(archive, &project, plate, from, to)?
        .filter(|(ids, _)| ids.keys().eq(&labelled))
    else {
        anyhow::bail!("номери деталей не з цього проєкту");
    };
    let mut camera = viewer::Camera { pitch: 89f32.to_radians(), yaw: -90f32.to_radians(), ..Default::default() };
    camera.frame_tight(lo, hi);
    let matrix = camera.view_proj(1.0).as_dmat4();
    let half = f64::from(PICK_SIZE) / 2.0;
    // Глибина рендерера зворотна: ближче — більше.
    let map = project.plate_id_map(&ids, PICK_SIZE, &|p: project::DVec3| {
        let clip = matrix * p.extend(1.0);
        (clip.w > 0.0).then(|| {
            project::DVec3::new(half + clip.x / clip.w * half, half - clip.y / clip.w * half, clip.z / clip.w)
        })
    })?;
    Ok(Some(pick_png(&map)?))
}

#[cfg(test)]
mod package_tests {
    /// Пакет, зібраний Slicenv: `pick_N.png` має номери деталей на тих самих місцях, де їх видно
    /// на `top_N.png`; без списку деталей картинки номерів немає.
    #[test]
    fn package_picture_carries_part_numbers() {
        use slicer::object_ids::{PICK_SIZE, read_pick};
        use std::io::{Read as _, Write as _};
        if viewer::test_renderer("package_picture_carries_part_numbers").is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut project = project::Project::default();
        project.add_plate("").unwrap();
        project.add_plate("").unwrap();
        let (lo, hi) = ([0.0; 2], [256.0; 2]);
        // Кулі й висока деталь — на другій пластині, щоб перевірити її зсув.
        let ball = project.add_mesh_object("а", project::Primitive::Sphere.mesh(), 2, [60.0, 60.0], lo, hi).unwrap();
        let copy = project.duplicate_instance(ball).unwrap();
        project.instance_mut(copy).unwrap().transform.translation.x = 150.0;
        project.add_mesh_object("б", project::IndexedMesh::cylinder(8.0, 90.0, 48), 2, [90.0, 170.0], lo, hi).unwrap();
        let input = dir.path().join("in.3mf");
        project.save_3mf(&input).unwrap();
        let archive = dir.path().join("out.gcode.3mf");
        // Номери рушія випадкові: чия вони, каже лише місце стінок.
        let wall = |id: u32, x: f64, y: f64| {
            let (a, b, c, d) = (x - 5.0, y - 5.0, x + 5.0, y + 5.0);
            format!("; start printing object, unique label id: {id}\n; FEATURE: Outer wall\nG1 X{a} Y{b} E1\nG1 X{c} Y{b} E1\nG1 X{c} Y{d} E1\nG1 X{a} Y{d} E1\n; stop printing object, unique label id: {id}\n")
        };
        let gcode = format!("; model label id: 1,8,40\n{}{}{}", wall(40, 60.0, 60.0), wall(1, 150.0, 60.0), wall(8, 90.0, 170.0));
        let package = |label: &str| {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
            for (name, text) in [
                ("3D/3dmodel.model", r#"<model><metadata name="Slicenv">0</metadata></model>"#.to_owned()),
                ("Metadata/slice_info.config", format!(r#"<config><plate><metadata key="index" value="2"/>{label}</plate></config>"#)),
                ("Metadata/plate_2.gcode", gcode.clone()),
            ] {
                zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(text.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        };
        package(r#"<metadata key="label_object_enabled" value="true"/><object identify_id="1"/><object identify_id="8"/><object identify_id="40"/>"#);
        super::attach_thumbnails(&input, &archive, 2, "Engineering Plate").unwrap();
        let pick = read_pick(&archive, 2).unwrap();
        let mut png = Vec::new();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&archive).unwrap()).unwrap();
        zip.by_name("Metadata/top_2.png").unwrap().read_to_end(&mut png).unwrap();
        // Тип столу в описі пластини — код рушіїв, а не власний.
        let mut json = String::new();
        zip.by_name("Metadata/plate_2.json").unwrap().read_to_string(&mut json).unwrap();
        assert!(json.contains(r#""bed_type":"eng_plate""#), "{json}");
        let top = image::load_from_memory(&png).unwrap().to_rgba8();
        // Контури збігаються з точністю до згладженого краю.
        let differ = top.pixels().zip(&pick).filter(|(t, id)| (t.0[3] > 127) != (**id != 0)).count();
        let covered = pick.iter().filter(|id| **id != 0).count();
        assert!(covered > 3000 && differ * 50 < covered, "різняться {differ} з {covered}");
        // Ліва куля — 40, права — 1, циліндр угорі — 8.
        let center = |id: u32| {
            let at: Vec<_> = (0u32..).zip(&pick).filter(|(_, v)| **v == id).map(|(i, _)| (i % PICK_SIZE, i / PICK_SIZE)).collect();
            (at.iter().map(|p| p.0).sum::<u32>() / at.len() as u32, at.iter().map(|p| p.1).sum::<u32>() / at.len() as u32)
        };
        let (left, right, tall) = (center(40), center(1), center(8));
        assert!(left.0 + 50 < right.0 && left.1.abs_diff(right.1) < 5 && tall.1 + 50 < left.1, "{left:?} {right:?} {tall:?}");
        assert!(pick.iter().all(|id| [0, 1, 8, 40].contains(id)));

        package(r#"<metadata key="label_object_enabled" value="false"/>"#);
        super::attach_thumbnails(&input, &archive, 2, "").unwrap();
        assert!(read_pick(&archive, 2).is_err());
    }

    /// Наскрізно на справжньому рушії: `SLICENV_TEST_3MF=<проєкт> SLICENV_TEST_OUT=<файл>`
    /// `cargo test -p app -- --ignored compatibility_package`. Якщо рушій нарізав у сумісному
    /// режимі, пакет отримує мініатюри від нашого рендерера.
    #[test]
    #[ignore]
    fn compatibility_package_gets_thumbnails_end_to_end() {
        use std::io::Read as _;
        let input = std::path::PathBuf::from(std::env::var_os("SLICENV_TEST_3MF").unwrap());
        let plate: u32 = std::env::var("SLICENV_TEST_PLATE").ok().and_then(|p| p.parse().ok()).unwrap_or(1);
        let engine = slicer::Engine::discover(slicer::EngineKind::Orca).unwrap();
        let store = slicer::PresetStore::open_for_engine(&engine).unwrap();
        let request = slicer::SliceRequest {
            input: input.clone(),
            plate,
            allow_newer_file: true,
            selection: slicer::Selection {
                machine: "Bambu Lab A1 0.4 nozzle".into(),
                process: "0.20mm Standard @BBL A1".into(),
                filament: "Bambu PLA Basic @BBL A1".into(),
                bed_type: "Textured PEI Plate".into(),
            },
            overrides: Default::default(),
        };
        let out = slicer::slice_with_engine(&engine, &store, &request).unwrap();
        println!("compatibility: {:?}", out.compatibility_note);
        if slicer::is_slicenv_package(&out.gcode_3mf) {
            super::attach_thumbnails(&input, &out.gcode_3mf, plate, "Textured PEI Plate").unwrap();
        }
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&out.gcode_3mf).unwrap()).unwrap();
        let names: Vec<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
        println!("{names:#?}");
        for name in [format!("Metadata/plate_{plate}.png"), format!("Metadata/plate_{plate}.gcode"), "Metadata/slice_info.config".into()] {
            assert!(names.contains(&name), "немає {name}");
        }
        let mut info = String::new();
        zip.by_name("Metadata/slice_info.config").unwrap().read_to_string(&mut info).unwrap();
        println!("{info}");
        if let Some(target) = std::env::var_os("SLICENV_TEST_OUT") {
            std::fs::copy(&out.gcode_3mf, target).unwrap();
        }
    }
}

/// Висота заголовка поза GNOME: по 8 px над і під кнопками 24 px. Кнопки вікна бібліотека
/// розтягує на всю висоту, тож вони натискаються й біля самого верхнього краю.
const TITLE_BAR_HEIGHT: f32 = 40.;

/// Чи почато перетягування вікна за заголовок GNOME (між натисканням і першим рухом миші).
static TITLE_DRAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Заголовок вікна у формах libadwaita: 46 px, круглі кнопки керування за розкладкою з
/// налаштувань GNOME. `TitleBar` бібліотеки малює лише квадратні кнопки на всю висоту.
fn gnome_title_bar(content: gpui::Div, window: &mut Window) -> gpui::AnyElement {
    use crate::theme::{TitlebarAction, WindowButton};
    use std::sync::atomic::Ordering;
    let z = zed();
    // Із серверною рамкою кнопки вже малює композитор.
    let client = matches!(window.window_decorations(), gpui::Decorations::Client { .. });
    let bar = crate::theme::titlebar();
    let layout = bar.buttons;
    let (double_click, middle_click, right_click) =
        (bar.double_click, bar.middle_click, bar.right_click);
    // Дії кліків по заголовку — з налаштувань GNOME (Tweaks → Windows → Titlebar Actions).
    let perform = |action: TitlebarAction, at: gpui::Point<gpui::Pixels>, window: &mut Window| {
        match action {
            TitlebarAction::ToggleMaximize => window.zoom_window(),
            TitlebarAction::Minimize => window.minimize_window(),
            TitlebarAction::Menu => window.show_window_menu(at),
            TitlebarAction::None => {}
        }
    };
    let maximized = window.is_maximized();
    let control = move |button: WindowButton| {
        let (id, icon, tip) = match button {
            // Гліфи за сіткою символьних іконок Adwaita: 16 px, штрих 2 px.
            WindowButton::Minimize => ("window-minimize", "window/minimize.svg", "Згорнути"),
            WindowButton::Maximize if maximized => {
                ("window-maximize", "window/restore.svg", "Відновити розмір")
            }
            WindowButton::Maximize => ("window-maximize", "window/maximize.svg", "Розгорнути"),
            WindowButton::Close => ("window-close", "window/close.svg", "Закрити"),
        };
        let tip: SharedString = crate::i18n::tr(tip).into();
        div()
            .id(id)
            .no_window_drag()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(24.))
            .rounded_full()
            .bg(z.element_hover)
            .text_color(z.text)
            .hover(|s| s.bg(z.element_selected))
            .active(|s| s.bg(z.border))
            .child(gpui::svg().path(icon).flex_none().size(px(16.)).text_color(z.text))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                match button {
                    WindowButton::Minimize => window.minimize_window(),
                    WindowButton::Maximize => window.zoom_window(),
                    WindowButton::Close => crate::background::close_window(window, cx),
                }
            })
    };
    let group = |buttons: &[WindowButton]| {
        (client && !buttons.is_empty()).then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .px(px(6.))
                .children(buttons.iter().copied().map(control))
        })
    };
    div()
        .id("title-bar")
        .flex()
        .flex_none()
        .items_center()
        .h(px(46.))
        .px(px(6.))
        .bg(z.background)
        .map(|d| crate::theme::window_corners(d, window, true, false))
        .border_b_1()
        .border_color(z.border_variant)
        .on_mouse_down(gpui::MouseButton::Left, |_, _, _| {
            TITLE_DRAG.store(true, Ordering::Release);
        })
        .on_mouse_up(gpui::MouseButton::Left, |_, _, _| {
            TITLE_DRAG.store(false, Ordering::Release);
        })
        .on_mouse_down_out(|_, _, _| TITLE_DRAG.store(false, Ordering::Release))
        .on_mouse_move(|_, window, _| {
            if TITLE_DRAG.swap(false, Ordering::AcqRel) {
                window.start_window_move();
            }
        })
        .on_mouse_down(gpui::MouseButton::Right, move |event, window, _| {
            perform(right_click, event.position, window);
        })
        .on_mouse_down(gpui::MouseButton::Middle, move |event, window, _| {
            perform(middle_click, event.position, window);
        })
        .on_click(move |event, window, _| {
            if event.click_count() == 2 {
                perform(double_click, event.position(), window);
            }
        })
        .children(group(&layout.left))
        .child(content)
        .children(group(&layout.right))
        .into_any_element()
}
