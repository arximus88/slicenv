//! «Головна»: ліворуч дерево тек з моделями (як панель проєкту Zed), по центру пошук і картки з прев’ю.
//!
//! Бібліотека — кілька закріплених тек (коренів), як бічна панель IDE чи Finder. Корені
//! зберігаються в налаштуваннях; вміст пересканується у фоні за кнопкою, F5 і подіями `notify`.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use gpui::{
    AnyElement, ClipboardItem, Context, MouseButton, MouseDownEvent, ObjectFit, Pixels, Point,
    SharedString, Window, anchored, deferred, div, img, prelude::*, px,
};
use gpui_component::input::Input;

use crate::ui::Raised as _;
use crate::file_menu::FileMenu as _;
use crate::{
    library::{self, Entry},
    theme::zed,
    ui::{self, IconName, Toggle as _},
    widgets::ToastKind,
    workspace::Workspace,
};

/// Скільки тек пам’ятає «Недавні теки».
const RECENT_LIMIT: usize = 8;
/// Скільки файлів пам’ятає «Нещодавні» і скільки показує: зниклі з диска не лишають дірок.
const RECENT_FILES: usize = 24;
const RECENT_SHOWN: usize = 12;
/// Пауза після події файлової системи: копіювання чи розпакування дає їх десятки.
const WATCH_DEBOUNCE: Duration = Duration::from_millis(500);

/// Що відкрило контекстне меню бібліотеки.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuTarget {
    /// Кнопка теки в заголовку: вибрати, додати, недавні.
    Header,
    /// Корінь бібліотеки за індексом.
    Root(usize),
    /// Підтека.
    Folder(PathBuf),
    /// Кнопка сортування над картками.
    Sort,
}

impl Workspace {
    /// Корені з налаштувань (або типова тека) плюс тека з аргументів на цей сеанс.
    pub(crate) fn init_library(
        &mut self,
        arg: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut roots = self
            .preferences
            .library_roots
            .clone()
            .unwrap_or_else(library::default_roots);
        if let Some(dir) = arg
            && !roots.contains(&dir)
        {
            roots.insert(0, dir.clone());
            self.library_session_root = Some(dir);
        }
        self.library_roots = roots;
        self.sync_library_dir();
        self.start_library_watch(window, cx);
        self.rescan_library(cx);
    }

    /// Тека з другого запуску програми — ще один корінь бібліотеки на цей сеанс.
    pub(crate) fn show_library(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if !self.library_roots.contains(&dir) {
            // Тека на сеанс одна: попередня поступається.
            if let Some(old) = self.library_session_root.take() {
                self.library_roots.retain(|r| *r != old);
            }
            self.library_roots.insert(0, dir.clone());
            self.library_session_root = Some(dir);
            self.sync_library_dir();
            self.rescan_library(cx);
        }
        self.enter_page(crate::workspace::Page::Home, cx);
        cx.notify();
    }

    fn sync_library_dir(&mut self) {
        self.library_dir = self
            .library_roots
            .first()
            .cloned()
            .unwrap_or_else(library::default_dir);
    }

    fn start_library_watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (watch, events) = match library::Watch::new() {
            Ok(v) => v,
            Err(err) => {
                eprintln!("Slicenv: library watch: {err}");
                return;
            }
        };
        self.library_watch = Some(Arc::new(Mutex::new(watch)));
        cx.spawn_in(window, async move |this, cx| {
            while events.recv().await.is_ok() {
                cx.background_executor().timer(WATCH_DEBOUNCE).await;
                while events.try_recv().is_ok() {}
                if this.update(cx, |ws, cx| ws.rescan_library(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Пересканувати всі корені у фоні. Новий виклик скасовує незавершений.
    pub fn rescan_library(&mut self, cx: &mut Context<Self>) {
        self.refresh_recent(cx);
        let roots = self.library_roots.clone();
        let watch = self.library_watch.clone();
        self.library_scanning = true;
        self.library_scan = Some(cx.spawn(async move |this, cx| {
            let scan_roots = roots.clone();
            let scan = cx
                .background_executor()
                .spawn(async move {
                    let scan = library::scan(&scan_roots);
                    // На Linux це тисячі inotify_add_watch — не в потоці UI.
                    if let Some(watch) = watch
                        && let Ok(mut watch) = watch.lock()
                    {
                        watch.sync(&scan_roots, &scan);
                    }
                    scan
                })
                .await;
            this.update(cx, |ws, cx| {
                if ws.library_roots == roots {
                    ws.apply_library_scan(scan, cx);
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn apply_library_scan(&mut self, mut scan: library::Scan, cx: &mut Context<Self>) {
        let mut old: HashMap<PathBuf, Entry> = std::mem::take(&mut self.library)
            .into_iter()
            .map(|e| (e.path.clone(), e))
            .collect();
        for entry in &mut scan.entries {
            if let Some(prev) = old.remove(&entry.path)
                && prev.same_file(entry)
            {
                entry.thumbnail = prev.thumbnail;
            }
        }
        if scan.truncated {
            eprintln!(
                "Slicenv: library scan truncated at {} files / {} folders",
                scan.entries.len(),
                scan.dirs.len()
            );
        }
        self.library = scan.entries;
        self.library_scanning = false;
        self.load_thumbnails(cx);
        cx.notify();
    }

    /// Замінити всі корені (меню «Вибрати теку…», «Недавні теки»).
    pub fn set_library_roots(&mut self, roots: Vec<PathBuf>, cx: &mut Context<Self>) {
        for root in &roots {
            self.remember_recent(root.clone());
        }
        if self
            .library_session_root
            .as_ref()
            .is_some_and(|s| !roots.contains(s))
        {
            self.library_session_root = None;
        }
        self.library_roots = roots;
        self.library_changed(cx);
    }

    pub fn add_library_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.remember_recent(root.clone());
        if self.library_roots.contains(&root) {
            // Тека з аргументів, яку тепер додали явно, — уже не тимчасова.
            if self.library_session_root.as_ref() == Some(&root) {
                self.library_session_root = None;
                self.persist_library(cx);
            }
            return;
        }
        self.library_roots.push(root);
        self.library_changed(cx);
    }

    pub fn remove_library_root(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.library_roots.len() {
            return;
        }
        let root = self.library_roots.remove(index);
        if self.library_session_root.as_ref() == Some(&root) {
            self.library_session_root = None;
        }
        // Прибрану теку легко повернути з «Недавніх».
        self.remember_recent(root);
        self.library_changed(cx);
    }

    fn library_changed(&mut self, cx: &mut Context<Self>) {
        self.sync_library_dir();
        self.library.clear();
        self.persist_library(cx);
        self.rescan_library(cx);
    }

    /// Модель чи проєкт відкрили або зберегли: перша в «Нещодавніх».
    pub(crate) fn remember_file(&mut self, path: &Path, cx: &mut Context<Self>) {
        // Файли чату й передачі друку живуть у кеші й зникають самі.
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        if path.starts_with(paths::cache_dir()) || path.starts_with(std::env::temp_dir()) {
            return;
        }
        if push_recent(&mut self.preferences.recent_files, path, RECENT_FILES) {
            self.save_preferences(cx);
        }
        self.refresh_recent(cx);
    }

    /// Перевірити на диску й перечитати прев’ю — у фоні: тека може бути мережевою.
    fn refresh_recent(&mut self, cx: &mut Context<Self>) {
        let paths = self.preferences.recent_files.clone();
        if paths.is_empty() {
            self.recent.clear();
            return;
        }
        cx.spawn(async move |this, cx| {
            let wanted = paths.clone();
            let entries = cx
                .background_executor()
                .spawn(async move { library::recent_entries(&paths, RECENT_SHOWN) })
                .await;
            this.update(cx, |ws, cx| {
                if ws.preferences.recent_files == wanted {
                    ws.recent = entries;
                    // Щойно відкритий файл — перший: показати початок стрічки.
                    ws.recent_scroll.set_offset(gpui::Point::default());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Файл могли видалити вже після перевірки списку: сказати про це й прибрати картку.
    fn open_recent(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(path.try_exists(), Ok(false)) {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            self.toast(
                ToastKind::Error,
                crate::tr_format!("Файлу «{}» уже немає: його видалили або перемістили.", name),
                cx,
            );
            self.refresh_recent(cx);
            return;
        }
        self.open(path, window, cx);
    }

    fn clear_recent(&mut self, cx: &mut Context<Self>) {
        self.preferences.recent_files.clear();
        self.recent.clear();
        self.save_preferences(cx);
        cx.notify();
    }

    fn remember_recent(&mut self, path: PathBuf) {
        let recent = &mut self.preferences.library_recent;
        recent.retain(|p| p != &path);
        recent.insert(0, path);
        recent.truncate(RECENT_LIMIT);
    }

    fn persist_library(&mut self, cx: &mut Context<Self>) {
        let session = self.library_session_root.clone();
        self.preferences.library_roots = Some(
            self.library_roots
                .iter()
                .filter(|r| Some(*r) != session.as_ref())
                .cloned()
                .collect(),
        );
        self.save_preferences(cx);
    }

    /// Системний діалог вибору теки: замінює корені або додає ще один.
    pub fn prompt_library_folder(
        &mut self,
        add: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = if add {
            "Додати теку до бібліотеки"
        } else {
            "Вибрати теку бібліотеки"
        };
        let dialog = rfd::AsyncFileDialog::new()
            .set_title(crate::i18n::tr(title))
            .set_directory(&self.library_dir)
            .set_parent(window);
        cx.spawn_in(window, async move |this, cx| {
            let Some(folder) = dialog.pick_folder().await else {
                return;
            };
            let path = folder.path().to_path_buf();
            this.update(cx, |ws, cx| {
                if add {
                    ws.add_library_root(path, cx);
                } else {
                    ws.set_library_roots(vec![path], cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn open_library_menu(
        &mut self,
        position: Point<Pixels>,
        target: MenuTarget,
        cx: &mut Context<Self>,
    ) {
        self.file_menu = None;
        self.library_menu = Some((position, target));
        cx.notify();
    }

    fn close_library_menu(&mut self, cx: &mut Context<Self>) {
        if self.library_menu.take().is_some() {
            cx.notify();
        }
    }

    fn toggle_library_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.library_collapsed.remove(&path) {
            self.library_collapsed.insert(path);
        }
        cx.notify();
    }
}

/// Ставить `path` першим без повторів; `false` — він уже був першим.
fn push_recent(list: &mut Vec<PathBuf>, path: PathBuf, limit: usize) -> bool {
    if list.first() == Some(&path) {
        return false;
    }
    list.retain(|p| *p != path);
    list.insert(0, path);
    list.truncate(limit);
    true
}

fn file_icon(path: &Path) -> IconName {
    match path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .as_deref()
    {
        Some("3mf") => IconName::FileBox,
        Some("stl" | "obj") => IconName::Box,
        Some("step" | "stp") => IconName::Cuboid,
        Some("gcode") => IconName::FileCode,
        _ => IconName::File,
    }
}

/// Записи, що підходять під пошук (без урахування регістру; збіг у назві або теці).
fn matching<'a>(ws: &'a Workspace, query: &str) -> Vec<(usize, &'a Entry)> {
    let query = query.trim().to_lowercase();
    ws.library
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            query.is_empty()
                || e.name.to_lowercase().contains(&query)
                || e.details.to_lowercase().contains(&query)
        })
        .collect()
}

/// Записи для сітки чи списку: пошук і вибраний порядок.
fn sorted<'a>(ws: &'a Workspace, query: &str) -> Vec<(usize, &'a Entry)> {
    let mut items = matching(ws, query);
    library::sort_entries(&mut items, ws.preferences.library_sort);
    items
}

pub fn render(
    ws: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    let query = ws.library_search.read(cx).value().to_string();
    // Бібліотеки ще немає: дерево й деталі моделі нічого не показали б, лишається центр.
    let bare = ws.library_roots.is_empty();
    let left = (!bare).then(|| tree(ws, &query, cx));
    let center = grid(ws, &query, window, cx);
    // Нічого не вибрано — права панель не забирає місце.
    let right = ws.library_panel.then(|| crate::home_panel::panel(ws, cx)).flatten();
    // Кількість панелей різна — і стан їхніх ширин окремий.
    let id = match (bare, right.is_some()) {
        (true, _) => "home-bare",
        (false, false) => "home-tree",
        (false, true) => "home-docks",
    };
    crate::prepare::docked(id, ws, left, center, right, cx)
}

impl Workspace {
    /// Вигляд «сітка / список»; запам’ятовується в налаштуваннях.
    fn set_library_view(&mut self, view: library::View, cx: &mut Context<Self>) {
        if self.preferences.library_view == view {
            return;
        }
        self.preferences.library_view = view;
        self.save_preferences(cx);
        cx.notify();
    }

    /// Порядок карток; запам’ятовується в налаштуваннях.
    fn set_library_sort(&mut self, sort: library::Sort, cx: &mut Context<Self>) {
        self.library_menu = None;
        if self.preferences.library_sort != sort {
            self.preferences.library_sort = sort;
            self.save_preferences(cx);
        }
        cx.notify();
    }

    /// Клік по картці чи рядку: один — вибрати (деталі в бічній панелі), подвійний — відкрити.
    fn click_library(
        &mut self,
        path: PathBuf,
        event: &gpui::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_library(path.clone(), cx);
        if event.click_count() >= 2 {
            self.open(path, window, cx);
        }
    }
}

/// Тека дерева: підтеки за абеткою (ключ — назва в нижньому регістрі) і файли.
#[derive(Default)]
struct Node<'a> {
    dirs: BTreeMap<String, (String, PathBuf, Node<'a>)>,
    files: Vec<(usize, &'a Entry)>,
}

impl<'a> Node<'a> {
    fn insert(&mut self, root: &Path, index: usize, entry: &'a Entry) {
        let rel = entry
            .path
            .parent()
            .and_then(|p| p.strip_prefix(root).ok())
            .unwrap_or(Path::new(""));
        let mut node = self;
        let mut path = root.to_path_buf();
        for part in rel.components() {
            let name = part.as_os_str().to_string_lossy().into_owned();
            path.push(&name);
            node = &mut node
                .dirs
                .entry(name.to_lowercase())
                .or_insert_with(|| (name, path.clone(), Node::default()))
                .2;
        }
        node.files.push((index, entry));
    }
}

/// Рядки дерева для `node` на глибині `depth`: спершу теки, потім файли (як в IDE).
fn tree_rows(
    ws: &Workspace,
    node: &Node,
    depth: usize,
    expand_all: bool,
    rows: &mut Vec<AnyElement>,
    cx: &mut Context<Workspace>,
) {
    let z = zed();
    for (name, path, child) in node.dirs.values() {
        // Ланцюжок тек без файлів — одним рядком «Downloads/Fidget Spider Web», як у Zed.
        let (mut label, mut path, mut child) = (name.clone(), path, child);
        while child.files.is_empty() && child.dirs.len() == 1 {
            let (next_name, next_path, next) =
                child.dirs.values().next().expect("single subfolder");
            label = format!("{label}/{next_name}");
            path = next_path;
            child = next;
        }
        let collapsed = !expand_all && ws.library_collapsed.contains(path);
        let (toggle, menu_path) = (path.clone(), path.clone());
        rows.push(
            ui::list_item(
                SharedString::from(format!("dir-{}", path.display())),
                depth,
                false,
            )
            .text_color(z.text_muted)
            .child(
                ui::icon(if collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .text_color(z.text_placeholder),
            )
            .child(
                ui::icon(if collapsed {
                    IconName::Folder
                } else {
                    IconName::FolderOpen
                })
                .text_color(z.text_muted),
            )
            .child(div().flex_1().min_w_0().truncate().child(label))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_library_menu(e.position, MenuTarget::Folder(menu_path.clone()), cx);
                }),
            )
            .on_click(
                cx.listener(move |this, _, _, cx| this.toggle_library_folder(toggle.clone(), cx)),
            )
            .into_any_element(),
        );
        if !collapsed {
            tree_rows(ws, child, depth + 1, expand_all, rows, cx);
        }
    }
    for &(i, entry) in &node.files {
        let selected = ws.library_selected.as_deref() == Some(entry.path.as_path());
        let loading = ws.jobs.subject(crate::jobs::JobKind::Open) == Some(entry.path.as_path());
        let path = entry.path.clone();
        rows.push(
            ui::list_item(("lib-row", i), depth, selected)
                .child(ui::icon(file_icon(&entry.path)).text_color(if selected {
                    z.accent
                } else {
                    z.text_muted
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(entry.name.clone()),
                )
                .when(loading, |d| d.child(ui::spinner(("lib-spin", i))))
                .file_menu(entry.path.clone(), cx)
                .on_drag(
                    crate::home_panel::LibraryDrag::new(ws, entry),
                    |drag, grab, _, cx| drag.ghost(grab, cx),
                )
                .on_click(cx.listener(move |this, e, window, cx| {
                    this.click_library(path.clone(), e, window, cx)
                }))
                .into_any_element(),
        );
    }
}

/// Пояснення під коренем без моделей: теки немає, або в ній порожньо.
fn empty_root_note(root: &Path, depth: usize) -> AnyElement {
    let z = zed();
    let text = if root.is_dir() {
        "Моделей не знайдено"
    } else {
        "Теку не знайдено"
    };
    div()
        .pl(px(10. + depth as f32 * 14. + 20.))
        .pr(px(8.))
        .py(px(2.))
        .text_xs()
        .text_color(z.text_placeholder)
        .child(crate::i18n::tr(text))
        .into_any_element()
}

/// Дерево: корені бібліотеки, теки з відступами, файли з іконкою за типом; клік відкриває модель.
fn tree(ws: &Workspace, query: &str, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let entries = matching(ws, query);
    let searching = !query.trim().is_empty();
    let single = ws.library_roots.len() == 1;
    let mut rows: Vec<AnyElement> = Vec::new();
    for (r, root) in ws.library_roots.iter().enumerate() {
        let mut node = Node::default();
        for &(i, entry) in entries.iter().filter(|(_, e)| e.root == r) {
            node.insert(root, i, entry);
        }
        let depth = usize::from(!single);
        let collapsed = !single && !searching && ws.library_collapsed.contains(root);
        if !single {
            let toggle = root.clone();
            rows.push(
                ui::list_item(("lib-root", r), 0, false)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(
                        ui::icon(if collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .text_color(z.text_placeholder),
                    )
                    .child(ui::icon(IconName::FolderRoot).text_color(z.text_muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(library::dir_name(root)),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.open_library_menu(e.position, MenuTarget::Root(r), cx);
                        }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_library_folder(toggle.clone(), cx)
                    }))
                    .into_any_element(),
            );
        }
        if collapsed {
            continue;
        }
        if node.dirs.is_empty() && node.files.is_empty() {
            if !searching && !ws.library_scanning {
                rows.push(empty_root_note(root, depth));
            }
            continue;
        }
        tree_rows(ws, &node, depth, searching, &mut rows, cx);
    }

    // Справжня назва теки (не перекладається: тека «Головна» лишилась би «Головна»).
    let title: SharedString = match ws.library_roots.as_slice() {
        [root] => library::dir_name(root).into(),
        _ => crate::i18n::tr("Бібліотека").into(),
    };
    let header = ui::panel_header_text(
        title,
        vec![
            if ws.library_scanning {
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(24.))
                    .child(ui::spinner("lib-scan"))
                    .into_any_element()
            } else {
                ui::icon_button("lib-refresh", IconName::RefreshCw, "Оновити (F5)")
                    .on_click(cx.listener(|this, _, _, cx| this.rescan_library(cx)))
                    .into_any_element()
            },
            ui::icon_button("lib-folders", IconName::FolderOpen, "Теки бібліотеки…")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, e: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.open_library_menu(e.position, MenuTarget::Header, cx);
                    }),
                )
                .into_any_element(),
        ],
    )
    .when(single, |d| {
        d.on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, e: &MouseDownEvent, _, cx| {
                this.open_library_menu(e.position, MenuTarget::Root(0), cx);
            }),
        )
    });

    let body = div()
        .id("library-tree")
        .flex_1()
        .min_h_0()
        .py(px(4.))
        .overflow_y_scroll()
        .children(rows);
    ui::dock().child(header).child(body).into_any_element()
}

/// Контекстне меню бібліотеки: тека в заголовку, корінь чи підтека.
pub fn library_menu(
    ws: &Workspace,
    _window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<AnyElement> {
    let (position, target) = ws.library_menu.clone()?;
    let z = zed();
    let item = |id: SharedString, icon: IconName, label: &'static str| {
        ui::ghost_button(id, Some(icon), label).w_full()
    };
    let separator = || div().my(px(3.)).h(px(1.)).bg(z.border_variant);
    let mut items: Vec<AnyElement> = Vec::new();
    match &target {
        MenuTarget::Header => {
            items.push(
                item(
                    "lib-menu-pick".into(),
                    IconName::FolderOpen,
                    "Вибрати теку…",
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_library_menu(cx);
                    this.prompt_library_folder(false, window, cx);
                }))
                .into_any_element(),
            );
            items.push(
                item("lib-menu-add".into(), IconName::FolderPlus, "Додати теку…")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_library_menu(cx);
                        this.prompt_library_folder(true, window, cx);
                    }))
                    .into_any_element(),
            );
            items.push(
                item(
                    "lib-menu-refresh".into(),
                    IconName::RefreshCw,
                    "Оновити (F5)",
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_library_menu(cx);
                    this.rescan_library(cx);
                }))
                .into_any_element(),
            );
            let recent: Vec<&PathBuf> = ws
                .preferences
                .library_recent
                .iter()
                // Видалені чи відключені теки не пропонуємо (stat лише поки меню відкрите).
                .filter(|p| !ws.library_roots.contains(p) && p.is_dir())
                .collect();
            if !recent.is_empty() {
                items.push(separator().into_any_element());
                items.push(
                    div()
                        .px(px(8.))
                        .py(px(2.))
                        .text_xs()
                        .text_color(z.text_placeholder)
                        .child(crate::i18n::tr("Недавні теки"))
                        .into_any_element(),
                );
                for (i, path) in recent.into_iter().enumerate() {
                    let pick = path.clone();
                    items.push(
                        div()
                            .id(("lib-menu-recent", i))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .h(px(24.))
                            .px(px(8.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_sm()
                            .hover(|s| s.bg(z.element_hover))
                            .child(ui::icon(IconName::FolderClock).text_color(z.text_muted))
                            .child(div().flex_none().child(library::dir_name(path)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(z.text_placeholder)
                                    .child(crate::shorten_home(path)),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_library_menu(cx);
                                this.set_library_roots(vec![pick.clone()], cx);
                            }))
                            .into_any_element(),
                    );
                }
            }
        }
        MenuTarget::Sort => {
            items.push(
                div()
                    .px(px(8.))
                    .py(px(2.))
                    .text_xs()
                    .text_color(z.text_placeholder)
                    .child(crate::i18n::tr("Сортування"))
                    .into_any_element(),
            );
            let current = ws.preferences.library_sort;
            for (i, sort) in library::Sort::ALL.into_iter().enumerate() {
                let checked = sort == current;
                items.push(
                    div()
                        .id(("lib-menu-sort", i))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(24.))
                        .px(px(8.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_sm()
                        .hover(|s| s.bg(z.element_hover))
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .size(px(16.))
                                .items_center()
                                .justify_center()
                                .when(checked, |d| {
                                    d.child(ui::icon(IconName::Check).text_color(z.accent))
                                }),
                        )
                        .child(crate::i18n::tr(sort.label()))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_library_sort(sort, cx)))
                        .into_any_element(),
                );
            }
        }
        MenuTarget::Root(_) | MenuTarget::Folder(_) => {
            let path = match &target {
                MenuTarget::Root(r) => ws.library_roots.get(*r)?.clone(),
                MenuTarget::Folder(p) => p.clone(),
                MenuTarget::Header | MenuTarget::Sort => unreachable!(),
            };
            let (open, reveal, copy) = (path.clone(), path.clone(), path.clone());
            items.push(
                item("lib-menu-open".into(), IconName::FolderOpen, "Відкрити")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_library_menu(cx);
                        if let Err(err) = library::open_folder(&open) {
                            this.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx);
                        }
                    }))
                    .into_any_element(),
            );
            items.push(
                item(
                    "lib-menu-reveal".into(),
                    IconName::Folder,
                    "Відкрити розташування",
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_library_menu(cx);
                    if let Err(err) = crate::file_menu::reveal(&reveal) {
                        this.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx);
                    }
                }))
                .into_any_element(),
            );
            items.push(
                item("lib-menu-copy".into(), IconName::Copy, "Копіювати шлях")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_library_menu(cx);
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            copy.display().to_string(),
                        ));
                    }))
                    .into_any_element(),
            );
            items.push(
                item(
                    "lib-menu-refresh".into(),
                    IconName::RefreshCw,
                    "Оновити (F5)",
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_library_menu(cx);
                    this.rescan_library(cx);
                }))
                .into_any_element(),
            );
            if let MenuTarget::Root(r) = target {
                items.push(separator().into_any_element());
                items.push(
                    item(
                        "lib-menu-remove".into(),
                        IconName::FolderMinus,
                        "Прибрати з бібліотеки",
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_library_menu(cx);
                        this.remove_library_root(r, cx);
                    }))
                    .into_any_element(),
                );
            }
        }
    }
    let menu = div()
        .id("library-menu")
        .occlude()
        .relative()
        .child(ui::menu_area())
        .min_w(px(240.))
        .max_w(px(420.))
        .flex()
        .flex_col()
        .p(px(4.))
        .gap(px(1.))
        .rounded(px(6.))
        .border_1()
        .border_color(z.border)
        .raised(ui::Layer::Menu)
        .text_color(z.text)
        .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_library_menu(cx)))
        .children(items);
    Some(
        deferred(anchored().position(position).snap_to_window().child(menu))
            .with_priority(3)
            .into_any_element(),
    )
}

/// Мініатюра або іконка типу файлу в рамці `size`.
fn thumb(entry: &Entry, icon_size: f32) -> gpui::Div {
    let z = zed();
    div()
        .flex()
        .items_center()
        .justify_center()
        .bg(z.editor)
        .overflow_hidden()
        .map(|d| match &entry.thumbnail {
            Some(thumb) => d.child(
                img(thumb.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            ),
            None => d.child(
                gpui_component::Icon::new(file_icon(&entry.path))
                    .size(px(icon_size))
                    .text_color(z.text_placeholder),
            ),
        })
}

/// Картка сітки; вибрана — з акцентною рамкою. Клік вибирає, подвійний — відкриває.
fn card(ws: &Workspace, i: usize, entry: &Entry, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let selected = ws.library_selected.as_deref() == Some(entry.path.as_path());
    let loading = ws.jobs.subject(crate::jobs::JobKind::Open) == Some(entry.path.as_path());
    let path = entry.path.clone();
    div()
        .id(("model-card", i))
        .w(px(188.))
        .flex()
        .flex_col()
        .rounded(px(6.))
        .overflow_hidden()
        .bg(z.panel)
        .border_1()
        .border_color(if selected { z.accent } else { z.border_variant })
        .cursor_pointer()
        .hover(|s| {
            s.border_color(if selected { z.accent } else { z.border })
                .bg(z.element_hover)
        })
        .file_menu(entry.path.clone(), cx)
        .on_drag(
            crate::home_panel::LibraryDrag::new(ws, entry),
            |drag, grab, _, cx| drag.ghost(grab, cx),
        )
        .on_click(cx.listener(move |this, e, window, cx| {
            this.click_library(path.clone(), e, window, cx)
        }))
        .child(
            thumb(entry, 28.)
                .h(px(140.))
                .border_b_1()
                .border_color(z.border_variant),
        )
        .child(
            div()
                .px(px(8.))
                .py(px(6.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(div().text_sm().truncate().child(entry.name.clone()))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_xs()
                        .text_color(if loading {
                            z.accent
                        } else {
                            z.text_placeholder
                        })
                        .when(loading, |d| d.child(ui::spinner(("card-spin", i))))
                        .child(div().min_w_0().truncate().child(if loading {
                            crate::i18n::tr("відкриваю…").into()
                        } else {
                            entry.details.clone()
                        })),
                ),
        )
        .into_any_element()
}

/// Ширини колонок списку: дата зміни й розмір (шрифти Windows ширші — із запасом).
const LIST_DATE_W: f32 = 96.;
const LIST_SIZE_W: f32 = 80.;

/// Заголовок списку: клік по колонці сортує за нею.
fn list_header(ws: &Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let current = ws.preferences.library_sort;
    let column = |id: &'static str, sort: library::Sort, cx: &mut Context<Workspace>| {
        let active = sort == current;
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(4.))
            .min_w_0()
            .cursor_pointer()
            .text_color(if active { z.text } else { z.text_muted })
            .hover(|s| s.text_color(z.text))
            .child(div().min_w_0().truncate().child(crate::i18n::tr(sort.label())))
            .when(active, |d| {
                d.child(ui::icon(IconName::ArrowDownWideNarrow).size(px(12.)).flex_none())
            })
            .on_click(cx.listener(move |this, _, _, cx| this.set_library_sort(sort, cx)))
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(12.))
        .h(px(28.))
        .px(px(8.))
        .text_xs()
        .border_b_1()
        .border_color(z.border_variant)
        .child(div().w(px(32.)).flex_none())
        .child(column("lib-col-name", library::Sort::Name, cx).flex_1())
        .child(
            column("lib-col-date", library::Sort::Modified, cx)
                .w(px(LIST_DATE_W))
                .flex_none(),
        )
        .child(
            column("lib-col-size", library::Sort::Size, cx)
                .w(px(LIST_SIZE_W))
                .flex_none()
                .justify_end(),
        )
        .into_any_element()
}

/// Рядок списку: мініатюра, назва з текою, дата, розмір.
fn list_row(ws: &Workspace, i: usize, entry: &Entry, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let selected = ws.library_selected.as_deref() == Some(entry.path.as_path());
    let loading = ws.jobs.subject(crate::jobs::JobKind::Open) == Some(entry.path.as_path());
    let path = entry.path.clone();
    let date = entry.modified.map(library::format_date).unwrap_or_default();
    div()
        .id(("model-row", i))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(12.))
        .h(px(44.))
        .px(px(8.))
        .rounded(px(4.))
        .cursor_pointer()
        .border_1()
        .map(|d| {
            if selected {
                d.bg(z.element_selected).border_color(z.border_focused)
            } else {
                d.border_color(gpui::transparent_black())
                    .hover(|s| s.bg(z.element_hover))
            }
        })
        .file_menu(entry.path.clone(), cx)
        .on_drag(
            crate::home_panel::LibraryDrag::new(ws, entry),
            |drag, grab, _, cx| drag.ghost(grab, cx),
        )
        .on_click(cx.listener(move |this, e, window, cx| {
            this.click_library(path.clone(), e, window, cx)
        }))
        .child(thumb(entry, 16.).flex_none().size(px(32.)).rounded(px(4.)))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(div().text_sm().truncate().child(entry.name.clone()))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_xs()
                        .text_color(if loading { z.accent } else { z.text_placeholder })
                        .when(loading, |d| d.child(ui::spinner(("row-spin", i))))
                        .child(div().min_w_0().truncate().child(if loading {
                            crate::i18n::tr("відкриваю…").into()
                        } else {
                            entry.details.clone()
                        })),
                ),
        )
        .child(
            div()
                .w(px(LIST_DATE_W))
                .flex_none()
                .truncate()
                .text_xs()
                .text_color(z.text_muted)
                .child(date),
        )
        .child(
            div()
                .w(px(LIST_SIZE_W))
                .flex_none()
                .flex()
                .justify_end()
                .text_xs()
                .text_color(z.text_muted)
                .child(library::format_size(entry.size)),
        )
        .into_any_element()
}

/// Рушія немає: одна дія, що це виправляє. Більше на «Головній» про це не сказано ніде.
fn engine_row(cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .px(px(16.))
        .py(px(8.))
        .border_b_1()
        .border_color(z.border_variant)
        .bg(z.warning.opacity(0.08))
        .text_sm()
        .child(ui::icon(IconName::TriangleAlert).flex_none().text_color(z.warning))
        .child(div().flex_1().min_w_0().whitespace_normal().child(crate::i18n::tr(
            "Рушій нарізки не встановлено — нарізка недоступна.",
        )))
        .child(
            ui::ghost_button("home-engine", Some(IconName::Download), "Встановити рушій")
                .border_1()
                .border_color(z.border)
                .on_click(cx.listener(|this, _, window, cx| this.open_engine_setup(window, cx))),
        )
        .into_any_element()
}

/// «Нещодавні»: один рядок вузьких плиток, що гортається вбік; клік відкриває файл. Лише те, що є на диску.
fn recent(ws: &Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let tiles = ws.recent.iter().enumerate().map(|(i, entry)| {
        let loading = ws.jobs.subject(crate::jobs::JobKind::Open) == Some(entry.path.as_path());
        let path = entry.path.clone();
        let tip: SharedString = crate::shorten_home(&entry.path).to_string().into();
        let date = entry.modified.map(library::format_date).unwrap_or_default();
        div()
            .id(("home-recent", i))
            .flex()
            .items_center()
            .gap(px(8.))
            .flex_none()
            .w(px(224.))
            .p(px(6.))
            .rounded(px(6.))
            .border_1()
            .border_color(z.border_variant)
            .bg(z.panel)
            .cursor_pointer()
            .hover(|s| s.bg(z.element_hover))
            .child(thumb(entry, 16.).flex_none().size(px(36.)).rounded(px(4.)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().truncate().child(entry.name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(z.text_placeholder)
                            .truncate()
                            .child(format!("{date} · {}", entry.details)),
                    ),
            )
            .when(loading, |d| d.child(ui::spinner(("home-recent-spin", i))))
            .file_menu(entry.path.clone(), cx)
            .tooltip(move |window, cx| crate::ui::Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| this.open_recent(path.clone(), window, cx)))
    });
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(6.))
        .pb(px(16.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().text_xs().text_color(z.text_muted).child(crate::i18n::tr("Нещодавні файли")))
                .child(
                    ui::ghost_button("home-recent-clear", None, "Очистити")
                        .text_xs()
                        .text_color(z.text_placeholder)
                        .on_click(cx.listener(|this, _, _, cx| this.clear_recent(cx))),
                ),
        )
        .child(crate::widgets::side_scroll("home-recent-strip", &ws.recent_scroll, div().flex().gap(px(8.)).children(tiles)))
        .into_any_element()
}

/// Моделей у бібліотеці немає: одна заглушка з головною дією.
fn no_models(ws: &Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let title = if ws.recent.is_empty() { "Відкрийте першу модель" } else { "Відкрийте модель" };
    div()
        .flex_1()
        .min_h(px(220.))
        .child(ui::empty_state(
            IconName::Box,
            title,
            "STL або 3MF: виберіть файл чи перетягніть його сюди. Можна додати теку з моделями — вони з’являться тут.",
            vec![
                ui::accent_button("home-empty-open", IconName::FolderOpen, "Відкрити модель…", true)
                    .on_click(cx.listener(|this, _, window, cx| this.prompt_open(window, cx)))
                    .into_any_element(),
                ui::ghost_button("home-empty-folder", Some(IconName::FolderPlus), "Додати теку з моделями…").h(px(28.))
                    .on_click(cx.listener(|this, _, window, cx| this.prompt_library_folder(true, window, cx)))
                    .into_any_element(),
            ],
        ))
        .into_any_element()
}

/// Центр «Головної»: пошук, сортування й вигляд, далі сітка карток або список.
fn grid(
    ws: &Workspace,
    query: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let z = zed();
    let items = sorted(ws, query);
    let count = items.len();
    let view = ws.preferences.library_view;
    let sort = ws.preferences.library_sort;
    let content: AnyElement = match view {
        library::View::Grid => div()
            .flex()
            .flex_wrap()
            .gap(px(12.))
            .children(items.into_iter().map(|(i, entry)| card(ws, i, entry, cx)))
            .into_any_element(),
        library::View::List => div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(items.into_iter().map(|(i, entry)| list_row(ws, i, entry, cx)))
            .into_any_element(),
    };
    let empty = ws.library.is_empty();
    // Поруч із бічними панелями підпис «Відкрити модель…» не вміщується — лишається значок.
    let narrow = window.viewport_size().width < px(if ws.library_panel { 1180. } else { 880. });
    let searching = !query.trim().is_empty();
    let sort_tip: SharedString =
        crate::tr_format!("Сортування: {}", crate::i18n::tr(sort.label())).into();

    div()
        .flex()
        .flex_col()
        .size_full()
        .min_w_0()
        .bg(z.editor)
        .drag_over::<gpui::ExternalPaths>(|s, _, _, _| s.bg(zed().accent.opacity(0.10)))
        .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
            crate::home_panel::drop_external(this, paths.paths(), window, cx)
        }))
        // Моделей немає: шукати й упорядковувати нічого, а відкрити можна із заглушки.
        .when(!empty, |d| d.child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .h(px(40.))
                .px(px(12.))
                .border_b_1()
                .border_color(z.border_variant)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(if narrow { 110. } else { 140. }))
                        .max_w(px(320.))
                        .child(crate::widgets::field(
                            &ws.library_search,
                            Input::new(&ws.library_search)
                                .cleanable(true)
                                .prefix(ui::icon(IconName::Search).text_color(z.text_placeholder)),
                            window,
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex_none()
                        .text_sm()
                        .text_color(z.text_muted)
                        .child(crate::tr_format!("{count} з {}", ws.library.len())),
                )
                .when(ws.library_roots.len() == 1, |d| {
                    d.child(
                        div()
                            .flex_shrink(1.)
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(z.text_placeholder)
                            .child(crate::shorten_home(&ws.library_dir)),
                    )
                })
                .child(div().flex_1())
                .child(
                    // Без підказки: вона налізала б на меню, а поточний порядок видно в підписі.
                    ui::ghost_button_bare("lib-sort", IconName::ArrowUpDown)
                        .aria_label(sort_tip)
                        .child(crate::i18n::tr(sort.label()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, e: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.open_library_menu(e.position, MenuTarget::Sort, cx);
                            }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(2.))
                        .child(
                            ui::icon_button("lib-view-grid", IconName::LayoutGrid, "Сітка")
                                .toggled(view == library::View::Grid)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_library_view(library::View::Grid, cx)
                                })),
                        )
                        .child(
                            ui::icon_button("lib-view-list", IconName::List, "Список")
                                .toggled(view == library::View::List)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_library_view(library::View::List, cx)
                                })),
                        ),
                )
                .child(
                    ui::icon_button("home-new", IconName::Plus, "Новий проєкт: порожня пластина з поточними профілями (Ctrl+N)")
                        .on_click(cx.listener(|this, _, window, cx| this.new_project(window, cx))),
                )
                .child(
                    if narrow {
                        ui::icon_button("home-open", IconName::FolderOpen, "Відкрити модель…")
                    } else {
                        ui::ghost_button("home-open", Some(IconName::FolderOpen), "Відкрити модель…")
                    }
                        .on_click(cx.listener(|this, _, window, cx| this.prompt_open(window, cx))),
                ),
        ))
        .when(ws.engine_missing(), |d| d.child(engine_row(cx)))
        .children(ws.update_notice(cx))
        .when(view == library::View::List && count > 0, |d| {
            d.child(div().px(px(16.)).child(list_header(ws, cx)))
        })
        .child(
            div()
                .id("home-grid")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(16.))
                .when(view == library::View::List, |d| d.pt(px(4.)))
                .when(!searching && !ws.recent.is_empty(), |d| d.child(recent(ws, cx)))
                .child(content)
                // Поки теки читаються, рано казати, що моделей немає.
                .when(empty && !ws.library_scanning, |d| d.child(no_models(ws, cx)))
                .when(!empty && count == 0, |d| {
                    d.child(ui::empty_state(
                        IconName::Search,
                        "Нічого не знайдено",
                        "Спробуйте іншу назву або теку.",
                        Vec::new(),
                    ))
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::push_recent;
    use std::path::PathBuf;

    #[test]
    fn recent_files_keep_the_newest_first_without_repeats() {
        let mut list = Vec::new();
        for name in ["a", "b", "c", "a"] {
            assert!(push_recent(&mut list, PathBuf::from(name), 3));
        }
        assert_eq!(list, ["a", "c", "b"].map(PathBuf::from));
        assert!(!push_recent(&mut list, PathBuf::from("a"), 3), "нічого не змінилося — не зберігати");
        push_recent(&mut list, PathBuf::from("d"), 3);
        assert_eq!(list, ["d", "a", "c"].map(PathBuf::from));
    }
}
