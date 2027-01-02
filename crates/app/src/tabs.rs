//! Вкладки відкритих проєктів.
//!
//! `Workspace` тримає один активний документ у власних полях — на них спирається весь
//! інтерфейс. Решта відкритих проєктів «припарковані»: їхній стан ([`Doc`]) вийнято з
//! цих полів і складено у вкладку. Перемикання паркує активний документ і повертає в поля
//! стан іншого, тож редагування, історія скасування, вибрані профілі з правками, камера
//! й нарізки пластин переживають перехід між вкладками.
//!
//! Спільне для всіх вкладок: рушій, каталог профілів, принтери, бібліотека, налаштування.
//!
//! Нарізка йде лише в активному документі: рушій один, а її результат застосовується до
//! відкритого документа. Тому, поки триває нарізка, перейти на іншу вкладку чи відкрити
//! ще один файл не можна — спершу її треба дочекатись або зупинити.

use std::path::{Path, PathBuf};

use gpui::{Context, SharedString, Window, div, prelude::*, px};
use crate::ui::Tooltip;

use crate::{
    background::host::ChatDoc,
    plate_slice::ChatSlice,
    jobs::JobKind,
    leave::Unsaved,
    preset_editor::PresetEditor,
    theme::zed,
    ui::{self, IconName, NoWindowDrag as _, Toggle as _},
    widgets::ToastKind,
    workspace::{Page, Workspace},
};

/// Заголовок вікна ОС за підписом активної вкладки: `• ім’я — Slicenv` для незбережених
/// змін, `ім’я — Slicenv` для збереженого файлу, `Slicenv` — на «Головній» чи без проєкту.
pub(crate) fn window_title(name: Option<&str>, edited: bool) -> String {
    let Some(name) = name else {
        return "Slicenv".to_owned();
    };
    if edited {
        format!("• {name} — Slicenv")
    } else {
        format!("{name} — Slicenv")
    }
}

/// Звідки проєкт і чи є в нього чернетка на диску (`crate::background`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Origin {
    /// Створив чат claude.ai: коли вікно закриється, чат працюватиме з ним далі.
    pub chat: bool,
    /// Ім’я теки чернетки.
    pub draft: Option<String>,
}

/// Стан припаркованого документа: усе, що `Workspace` тримає про відкритий проєкт.
pub(crate) struct Doc {
    pub origin: Origin,
    chat_changes: mcp::changes::Ledger,
    /// Правки профілів, які ще треба внести в редактори: проєкт повернувся від чату чи з чернетки.
    waiting: Option<slicer::Overrides>,
    /// Нарізки, зроблені чатом без вікна, і каталог профілів, з яким їх отримано: стануть
    /// нарізками пластин, коли документ покажуть, якщо каталог той самий.
    chat_slices: Option<(std::sync::Arc<slicer::PresetStore>, Vec<ChatSlice>)>,
    /// Проєкт ще не показували: камеру навести на пластини.
    fit: bool,
    path: PathBuf,
    name: SharedString,
    project: Option<project::Project>,
    plates: Vec<viewer::Plate>,
    history: project::history::History,
    pub edited: bool,
    untitled: bool,
    save_target: Option<PathBuf>,
    active_plate: usize,
    camera: viewer::Camera,
    /// Сторінка проєкту, з якої пішли (`Page::PROJECT_TABS`).
    page: Page,
    selection: slicer::Selection,
    editors: [Option<PresetEditor>; 3],
    /// Нарізки пластин. Чинні, поки той самий `epoch` документа й вхід нарізки.
    plate_slicing: crate::plate_strip::PlateSlicing,
    epoch: u64,
    selected: Option<project::InstanceRef>,
    selected_instances: Vec<project::InstanceRef>,
    collapsed_objects: std::collections::BTreeSet<project::InstanceRef>,
    photo_memory: Option<crate::photo_mode::PhotoMemory>,
    /// Банер «Проєкт має власні налаштування»: сховано, розгорнуто, що повернути.
    project_banner: crate::project_values::ProjectBanner,
}

impl Doc {
    /// Правки профілів — як `Workspace::preset_overrides`.
    fn overrides(&self) -> slicer::Overrides {
        if let Some(waiting) = &self.waiting {
            return waiting.clone();
        }
        let [machine, process, filament] = &self.editors;
        let of = |e: &Option<PresetEditor>| e.as_ref().map(PresetEditor::overrides).unwrap_or_default();
        slicer::Overrides { machine: of(machine), process: of(process), filament: of(filament) }
    }

    /// Вибір профілів, якщо він справді діє: без рушія правок із файлу ще ніхто не прочитав.
    fn known_selection(&self) -> Option<slicer::Selection> {
        let known = self.waiting.is_some() || self.editors.iter().any(Option::is_some);
        known.then(|| self.selection.clone())
    }

    /// Закриття без запису втратило б зміни цього проєкту.
    fn loses_changes(&self) -> bool {
        self.edited && self.project.is_some()
    }

    fn drop_draft(&mut self) {
        if let Some(draft) = self.origin.draft.take() {
            crate::background::drafts::discard(&draft);
        }
    }

    /// Запис припаркованого проєкту — те саме, що `Workspace::write_project` для активного.
    fn save(&mut self, store: Option<&slicer::PresetStore>, target: &Path) -> anyhow::Result<()> {
        self.save_target = None;
        let Some(mut project) = self.project.clone() else {
            anyhow::bail!("проєкт не відкрито");
        };
        let [machine, process, filament] = &self.editors;
        project.config = crate::objects::file_config(
            store,
            project.config,
            &self.selection,
            [machine.as_ref(), process.as_ref(), filament.as_ref()],
        );
        if let Some(waiting) = &self.waiting {
            for values in [&waiting.machine, &waiting.process, &waiting.filament] {
                project.config.extend(values.clone());
            }
        }
        project.note =
            crate::chat_changes::note(&self.chat_changes, &project, self.known_selection(), self.overrides(), store);
        project.save_3mf(target)?;
        self.project = Some(project);
        self.name = target.file_name().unwrap_or_default().to_string_lossy().into_owned().into();
        self.path = target.to_path_buf();
        self.save_target = Some(target.to_path_buf());
        self.edited = false;
        self.untitled = false;
        self.drop_draft();
        Ok(())
    }

    /// Вікно зникає: віджети й фонові задачі належали йому.
    pub fn leave_window(&mut self) {
        self.editors.iter_mut().flatten().for_each(PresetEditor::clear_controls);
        self.plate_slicing.drop_tasks();
    }

    /// Чернетка для запису; документ без редагованого проєкту її не має.
    pub fn draft(&mut self) -> Option<(String, crate::background::drafts::Snapshot)> {
        let mut project = self.project.clone()?;
        project.note =
            crate::chat_changes::note(&self.chat_changes, &project, self.known_selection(), self.overrides(), None);
        let id = self.origin.draft.get_or_insert_with(crate::background::drafts::new_id).clone();
        let snapshot = crate::background::drafts::Snapshot {
            project,
            name: Some(self.name.to_string()),
            path: self.path.clone(),
            untitled: self.untitled,
            save_target: self.save_target.clone(),
            chat: self.origin.chat,
            selection: Some(self.selection.clone()),
            overrides: self.overrides(),
        };
        Some((id, snapshot))
    }

    /// Передає проєкт фоновому хостові, якщо його створив чат. Решта лишається тут.
    pub fn lend_to_chat(&mut self, tab: usize, sliced: Vec<ChatSlice>) -> Option<ChatDoc> {
        if !self.origin.chat {
            return None;
        }
        let mut doc = ChatDoc::new(self.project.take()?);
        doc.draft = self.origin.draft.get_or_insert_with(|| doc.draft.clone()).clone();
        doc.tab = Some(tab);
        doc.history = std::mem::take(&mut self.history);
        doc.path = self.path.clone();
        doc.untitled = self.untitled;
        doc.save_target = self.save_target.clone();
        doc.selection = Some(self.selection.clone());
        doc.overrides = self.overrides();
        doc.edited = self.edited;
        doc.changes = self.chat_changes.clone();
        doc.sliced = sliced;
        doc.changed = false;
        doc.saved = true;
        Some(doc)
    }

    /// Проєкт повернувся від чату. Незмінений лишається з усіма нарізками й редакторами.
    pub fn take_from_chat(&mut self, doc: ChatDoc, store: Option<std::sync::Arc<slicer::PresetStore>>) {
        self.chat_slices = store.map(|store| (store, doc.sliced));
        self.chat_changes = doc.changes;
        if doc.changed {
            if let Ok(plates) = crate::objects::plates_of(&doc.project) {
                self.plates = plates;
            }
            self.selection = doc.selection.unwrap_or_else(|| self.selection.clone());
            self.waiting = Some(doc.overrides);
            self.editors = [None, None, None];
            self.plate_slicing = Default::default();
            self.selected = None;
            self.selected_instances.clear();
            self.edited = doc.edited;
        }
        self.project = Some(doc.project);
        self.history = doc.history;
    }
}

/// Вкладка: активний документ живе в полях `Workspace`, решта — припарковані.
pub(crate) enum Tab {
    Active,
    Parked(Box<Doc>),
}

/// Що показати на вкладці.
pub(crate) struct TabInfo {
    pub name: SharedString,
    pub path: PathBuf,
    pub edited: bool,
    pub untitled: bool,
    pub active: bool,
}

impl Workspace {
    /// Новий номер документа. Номери не повторюються між вкладками: за ним нарізки й
    /// фонові задачі впізнають свій документ.
    pub(crate) fn fresh_epoch(&mut self) {
        self.epoch_counter += 1;
        self.enter_document(self.epoch_counter);
    }

    /// Активним стає документ `epoch`. Усе відкладене, що стосувалося попереднього, тут
    /// закінчується: його діалог, наміри щодо рушія, фонові задачі пластин.
    fn enter_document(&mut self, epoch: u64) {
        self.project_epoch = epoch;
        self.plate_slicing.drop_tasks();
        if self.modal_document.is_some_and(|document| document != epoch) {
            self.modal = None;
            self.modal_document = None;
        }
        self.slice_after_engine_switch = None;
        // Перенесені на новий рушій зміни пресетів були з іншого документа: спитати знову.
        self.recovery_carry = None;
        self.fields_stale = true;
    }

    /// Те, що на екрані стосується саме показаного документа: вибір, інструмент, наведення,
    /// меню. Панель інструмента (`tool_panel`) одна на вікно й лишається.
    pub(crate) fn clear_document_ui(&mut self) {
        self.history_pending = None;
        self.selected = None;
        self.selected_volume = None;
        self.selected_layer_range = None;
        self.selected_instances.clear();
        self.collapsed_objects.clear();
        self.tool = None;
        self.measure = None;
        self.cut_enabled = false;
        self.gizmo_hot = None;
        self.face_hover = None;
        self.hull_hover = None;
        self.hovered = None;
        self.hover_on_selected = false;
        self.plate_hover = None;
        self.plate_press = None;
        self.context_press = None;
        self.file_menu = None;
        self.scene_menu = None;
        self.preset_menu = None;
        self.guard.popover = false;
        self.colour_ui.open = None;
        self.error = None;
        self.renderer.set_highlight(None);
    }

    /// Перший кадр після зміни документа чи сторінки: поля сцени показують його числа, а фокус — на сцені.
    /// Інакше поле, яке втратить фокус, записало б число з попереднього проєкту в цей.
    pub(crate) fn show_document_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entered = std::mem::take(&mut self.page_entered);
        let stale = std::mem::take(&mut self.fields_stale);
        if stale {
            if let Some(panel) = &self.tool_panel {
                panel.clear_fields(window, cx);
            }
            self.sync_selection(window, cx);
        }
        if (stale || entered) && !self.covered() {
            cx.defer_in(window, |this, window, cx| {
                if !this.covered() {
                    window.focus(&this.focus, cx);
                }
            });
        }
    }

    /// Дія, після якої активним може стати інший документ, — з клавіатури. Поле, у якому ще
    /// набирають, спершу віддає значення своєму проєкту, як після кліку повз нього.
    pub(crate) fn after_field(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.leave_field(window, cx) {
            // Подія поля вже в черзі: дія виконається після неї.
            cx.defer_in(window, then);
        } else {
            then(self, window, cx);
        }
    }

    /// `true` — фокус був у полі параметра, сцени чи інструмента, і поле віддає своє значення.
    fn leave_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        [&self.machine_editor, &self.process_editor, &self.filament_editor]
            .into_iter()
            .flatten()
            .any(|editor| editor.leave_field(window, cx))
            || self.tool_panel.as_ref().is_some_and(|panel| panel.leave_field(window, cx))
            || self.transform_inputs.as_ref().is_some_and(|inputs| inputs.leave_field(window, cx))
            || self.section.leave_field(window, cx)
    }

    /// Enter у полі з числом: значення записано, клавіші знову діють на сцену. Пошук та інші
    /// поля тримають фокус: там Enter не означає «готово».
    pub(crate) fn finish_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.leave_field(window, cx) {
            window.focus(&self.focus, cx);
        } else {
            cx.propagate();
        }
    }

    /// Сторінка за клавішею (Ctrl+1…5): фокус переходить на неї з будь-якого поля.
    pub(crate) fn go_to_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.after_field(window, cx, move |this, window, cx| {
            this.enter_page(page, cx);
            window.focus(&this.focus, cx);
            cx.notify();
        });
    }

    pub(crate) fn tab_infos(&self) -> Vec<TabInfo> {
        self.tabs
            .iter()
            .filter_map(|tab| match tab {
                Tab::Active => Some(TabInfo {
                    name: self.model_name.clone(),
                    path: self.path.clone()?,
                    edited: self.edited,
                    untitled: self.untitled,
                    active: true,
                }),
                Tab::Parked(doc) => Some(TabInfo {
                    name: doc.name.clone(),
                    path: doc.path.clone(),
                    edited: doc.edited,
                    untitled: doc.untitled,
                    active: false,
                }),
            })
            .collect()
    }

    pub(crate) fn active_tab(&self) -> Option<usize> {
        self.tabs.iter().position(|t| matches!(t, Tab::Active))
    }

    /// Підпис і ознака змін активної вкладки — ті самі, що їх бачить людина на вкладці.
    /// `None`, якщо активного документа немає (демо-кубик, «Головна»).
    pub(crate) fn active_tab_label(&self) -> Option<(&str, bool)> {
        self.tabs.iter().find(|t| matches!(t, Tab::Active))?;
        self.path.as_ref()?;
        Some((self.model_name.as_ref(), self.edited))
    }

    /// Оновлює назву вікна ОС, лише коли змінився рядок (не щокадру).
    pub(crate) fn sync_window_title(&mut self, window: &mut Window) {
        let title = if self.page == Page::Home {
            window_title(None, false)
        } else {
            match self.active_tab_label() {
                Some((name, edited)) => window_title(Some(name), edited),
                None => window_title(None, false),
            }
        };
        if self.last_window_title != title {
            window.set_window_title(&title);
            self.last_window_title = title;
        }
    }

    /// Документ `epoch` записано в `target`. Вкладка, чий файл це був, лишається єдиним місцем,
    /// де її вміст ще є: позначаємо її незбереженою, і Ctrl+S знову спитає шлях.
    pub(crate) fn file_replaced(&mut self, epoch: u64, target: &Path) {
        if self.project_epoch != epoch
            && self.path.as_deref().is_some_and(|p| crate::save_flow::same_file(p, target))
        {
            self.edited = true;
            self.save_target = None;
        }
        for tab in &mut self.tabs {
            if let Tab::Parked(doc) = tab
                && doc.epoch != epoch
                && crate::save_flow::same_file(&doc.path, target)
            {
                doc.edited = true;
                doc.save_target = None;
            }
        }
    }

    /// Вкладка припаркованого документа з цим файлом. Безіменні проєкти файлу не мають.
    pub(crate) fn parked_tab(&self, path: &Path) -> Option<usize> {
        self.tabs
            .iter()
            .position(|t| matches!(t, Tab::Parked(doc) if !doc.untitled && doc.path == path))
    }

    /// Чи можна зараз піти з активного документа; якщо ні — пояснює чому.
    pub(crate) fn can_leave_document(&mut self, cx: &mut Context<Self>) -> bool {
        // Нарізка, яку почав агент, людини не тримає: вона дійде до кінця для нього (`stop_slice`).
        let own = self.plate_slicing.run.as_ref().is_none_or(|r| r.by == crate::plate_slice::SliceBy::Person);
        if self.path.is_some() && self.slicing() && own {
            self.toast(
                ToastKind::Warning,
                "Іде нарізка цього проєкту. Дочекайтеся її або зупиніть, щоб перейти до іншого",
                cx,
            );
            return false;
        }
        true
    }

    /// Після зміни активного документа: рівно одна активна вкладка, якщо документ є, і
    /// жодної, якщо його немає. Нова вкладка стає праворуч від останньої активної.
    pub(crate) fn sync_active_tab(&mut self) {
        match (self.active_tab(), self.path.is_some()) {
            (None, true) => {
                let at = self.tab_cursor.min(self.tabs.len());
                self.tabs.insert(at, Tab::Active);
            }
            (Some(index), false) => {
                self.tabs.remove(index);
                self.tab_cursor = index;
            }
            _ => {}
        }
    }

    /// Виймає активний документ із полів `Workspace` у вкладку. Після цього документа в
    /// полях немає: далі або встановлюється новий, або повертається припаркований.
    pub(crate) fn park_active(&mut self) {
        let Some(path) = self.path.take() else {
            return;
        };
        self.finish_scene_gesture();
        // Нарізку сюди не пускає `can_leave_document`; гонка з відкриттям файлу — зупиняємо.
        if self.slicing() {
            self.stop_slice();
        }
        for kind in [JobKind::GcodePreview, JobKind::ToolpathBuild, JobKind::BooleanPreview] {
            self.jobs.cancel(kind);
        }
        self.remember_photo(true);
        let waiting = self.waiting_settings.take();
        let selection = waiting.as_ref().map_or_else(|| self.selection.clone(), |(s, _)| s.clone());
        // Вибір профілів лишається у вікні для наступного документа.
        let carried = self.chat_changes.carried();
        let doc = Doc {
            origin: std::mem::take(&mut self.origin),
            chat_changes: std::mem::replace(&mut self.chat_changes, carried),
            waiting: waiting.map(|(_, overrides)| overrides),
            chat_slices: None,
            fit: false,
            path,
            name: self.model_name.clone(),
            project: self.project.take(),
            plates: std::mem::take(&mut self.plates),
            history: std::mem::take(&mut self.history),
            edited: self.edited,
            untitled: self.untitled,
            save_target: self.save_target.take(),
            active_plate: self.active_plate,
            camera: self.camera.clone(),
            page: if Page::PROJECT_TABS.contains(&self.page) { self.page } else { Page::Prepare },
            selection,
            editors: [
                self.machine_editor.take(),
                self.process_editor.take(),
                self.filament_editor.take(),
            ],
            plate_slicing: std::mem::take(&mut self.plate_slicing),
            epoch: self.project_epoch,
            selected: self.selected.take(),
            selected_instances: std::mem::take(&mut self.selected_instances),
            collapsed_objects: std::mem::take(&mut self.collapsed_objects),
            photo_memory: self.photo_memory.take(),
            project_banner: std::mem::take(&mut self.project_banner),
        };
        self.clear_document_ui();
        self.edited = false;
        self.untitled = false;
        self.preview = None;
        self.preview_shelf.clear();
        self.early_preview = None;
        match self.active_tab() {
            Some(index) => {
                self.tabs[index] = Tab::Parked(Box::new(doc));
                self.tab_cursor = index + 1;
            }
            None => {
                self.tabs.push(Tab::Parked(Box::new(doc)));
                self.tab_cursor = self.tabs.len();
            }
        }
    }

    /// Повертає припаркований документ у поля `Workspace` і показує його сторінку.
    fn unpark(&mut self, index: usize, cx: &mut Context<Self>) {
        let Tab::Parked(doc) = std::mem::replace(&mut self.tabs[index], Tab::Active) else {
            return;
        };
        let doc = *doc;
        if self.presets.is_none() {
            // Рушій ще не завантажився: вибір і правки застосує `apply_waiting_settings`.
            self.waiting_settings = Some((doc.selection.clone(), doc.overrides()));
        }
        self.clear_document_ui();
        self.origin = doc.origin;
        self.chat_changes = doc.chat_changes;
        self.enter_document(doc.epoch);
        // Кеші, прив’язані до ревізії геометрії, належали іншому документу.
        self.geometry_revision = self.geometry_revision.wrapping_add(1);
        self.project = doc.project;
        self.history = doc.history;
        self.rebuild_instance_bounds();
        self.model_name = doc.name;
        self.path = Some(doc.path);
        self.untitled = doc.untitled;
        self.save_target = doc.save_target;
        self.plates = doc.plates;
        self.invalidate_plate_bounds();
        // Профілі: спершу вибір (списки сумісних), потім редактори з незбереженими правками.
        self.machine_editor = None;
        self.process_editor = None;
        self.filament_editor = None;
        self.set_selection(doc.selection, cx);
        let [machine, process, filament] = doc.editors;
        let keep = |parked: Option<PresetEditor>, rebuilt: &mut Option<PresetEditor>, name: &str| {
            // Профіль міг зникнути з каталогу (інший рушій): тоді лишається перебудований.
            if let Some(editor) = crate::preset_editor::keep_parked(parked, name) {
                *rebuilt = Some(editor);
            }
        };
        self.rebuild_editors();
        let selection = self.selection.clone();
        keep(machine, &mut self.machine_editor, &selection.machine);
        keep(process, &mut self.process_editor, &selection.process);
        keep(filament, &mut self.filament_editor, &selection.filament);
        // Перемикачі редактора спільні для всіх вкладок.
        for editor in [&mut self.machine_editor, &mut self.process_editor, &mut self.filament_editor].into_iter().flatten() {
            editor.apply_switches(&self.preferences);
        }
        // Правка, рівна значенню профілю, з редактора зникає, тож нарізки чату звіряються з
        // правками до застосування.
        let mut overrides = None;
        if let Some(waiting) = doc.waiting.filter(|_| self.presets.is_some()) {
            match self.apply_mcp_overrides(waiting.clone(), cx) {
                Ok(_) => overrides = Some(waiting),
                Err(err) => self.toast(ToastKind::Warning, crate::i18n::tr_error(&err), cx),
            }
        }
        self.sync_model_color();
        // Нарізки — після профілів: зміна вибору вище не повинна їх зістарити.
        self.plate_slicing = doc.plate_slicing;
        self.plate_slicing.drop_tasks();
        self.preview = None;
        self.early_preview = None;
        self.photo_memory = doc.photo_memory;
        self.project_banner = doc.project_banner;
        self.collapsed_objects = doc.collapsed_objects;
        self.active_plate = usize::MAX;
        self.show_plate(doc.active_plate.min(self.plates.len().saturating_sub(1)));
        self.selected = doc.selected;
        self.selected_layer_range = None;
        self.selected_instances = doc.selected_instances;
        self.edited = doc.edited;
        // Сторінку ставимо до `enter_page`: камера збережена в координатах саме цієї
        // сторінки («Перегляд» тримає пластину в початку координат).
        self.page = doc.page;
        self.enter_page(doc.page, cx);
        self.camera = doc.camera;
        if doc.fit {
            self.fit_all_plates();
        }
        if let Some((_, slices)) = doc
            .chat_slices
            .filter(|(store, _)| self.presets.as_ref().is_some_and(|now| std::sync::Arc::ptr_eq(now, store)))
        {
            let overrides = overrides.unwrap_or_else(|| self.preset_overrides());
            self.install_chat_slices(slices, &overrides, cx);
        }
        self.update_highlight();
        self.dirty = true;
        cx.notify();
    }

    /// Перехід на вкладку. Клік по активній вкладці з «Головної» чи «Пристрою» повертає
    /// до проєкту.
    pub(crate) fn switch_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        match self.tabs.get(index) {
            Some(Tab::Active) => {
                if !Page::PROJECT_TABS.contains(&self.page) {
                    self.enter_page(Page::Prepare, cx);
                }
                cx.notify();
            }
            Some(Tab::Parked(_)) => {
                if !self.can_leave_document(cx) {
                    return;
                }
                self.park_active();
                self.unpark(index, cx);
            }
            None => {}
        }
    }

    /// Наступна (`forward`) чи попередня вкладка по колу.
    pub(crate) fn cycle_tab(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.tabs.len();
        let Some(active) = self.active_tab() else { return };
        if count < 2 {
            return;
        }
        let next = if forward { (active + 1) % count } else { (active + count - 1) % count };
        self.switch_tab(next, cx);
    }

    /// Закриває вкладку. Про незбережені зміни питає діалог «Закрити файл» — для цього
    /// вкладка спершу стає активною.
    pub(crate) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.tabs.get(index) {
            Some(Tab::Active) => self.close_file(window, cx),
            Some(Tab::Parked(doc)) if doc.edited => {
                self.switch_tab(index, cx);
                if matches!(self.tabs.get(index), Some(Tab::Active)) {
                    self.close_file(window, cx);
                }
            }
            Some(Tab::Parked(_)) => self.drop_parked(index, cx),
            None => {}
        }
    }

    /// Прибирає припарковану вкладку без запитань.
    fn drop_parked(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Tab::Parked(mut doc) = self.tabs.remove(index) {
            doc.drop_draft();
        }
        if let Some(active) = self.active_tab() {
            self.tab_cursor = active + 1;
        }
        cx.notify();
    }

    /// Записує документ `document` у файл, який людина щойно вибрала для нього в діалозі, — і
    /// тоді, коли показано вже інший. `close` — закрити його після вдалого запису. `true` — записано.
    pub(crate) fn save_document(&mut self, document: u64, target: PathBuf, close: bool, cx: &mut Context<Self>) -> bool {
        if document == self.project_epoch && self.project.is_some() {
            let saved = self.write_project(target, cx);
            if saved && close {
                self.reset_document(cx);
            }
            return saved;
        }
        let store = self.presets.clone();
        let parked = self.tabs.iter_mut().enumerate().find_map(|(index, tab)| match tab {
            Tab::Parked(doc) if doc.epoch == document => Some((index, doc)),
            _ => None,
        });
        let Some((index, doc)) = parked else {
            // Його закрили, поки діалог був відкритий.
            self.toast(ToastKind::Warning, crate::i18n::tr("Проєкт уже закрито. Файл не записано"), cx);
            return false;
        };
        let result = doc.save(store.as_deref(), &target);
        if result.is_ok() {
            self.file_replaced(document, &target);
        }
        let saved = result.is_ok();
        self.report_saved(&target, result, cx);
        if saved && close {
            self.drop_parked(index, cx);
        }
        saved
    }

    /// Активний документ закрито (`reset_document`): його вкладка зникає, а сусідня, якщо
    /// є, стає активною — «Головна» лишається тільки після останньої.
    pub(crate) fn after_document_closed(&mut self, cx: &mut Context<Self>) {
        self.sync_active_tab();
        if self.tabs.is_empty() {
            return;
        }
        let next = self.tab_cursor.min(self.tabs.len() - 1);
        self.unpark(next, cx);
    }

    /// Документ вкладки з проєкту, якого це вікно ще не бачило: чат створив його без вікна або
    /// він лишився чернеткою.
    pub(crate) fn untitled_doc(&mut self, doc: ChatDoc, name: Option<String>, origin: Origin) -> Option<Doc> {
        let plates = crate::objects::plates_of(&doc.project)
            .inspect_err(|err| eprintln!("[background] draft {}: {err:#}", doc.draft))
            .ok()?;
        let (path, name) = if doc.path.as_os_str().is_empty() {
            crate::file_menu::untitled(&self.library_dir)
        } else {
            let name = name.unwrap_or_else(|| {
                if doc.untitled {
                    crate::i18n::tr("Без назви")
                } else {
                    doc.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
                }
            });
            (doc.path, name)
        };
        self.epoch_counter += 1;
        // Чат міг скласти все на іншу пластину — показати ту, де є що бачити.
        let active_plate = plates.iter().position(|p| !p.mesh.positions.is_empty()).unwrap_or(0);
        Some(Doc {
            origin,
            chat_changes: doc.changes,
            waiting: Some(doc.overrides),
            chat_slices: self.presets.clone().map(|store| (store, doc.sliced)),
            fit: true,
            path,
            name: name.into(),
            project: Some(doc.project),
            plates,
            history: doc.history,
            edited: doc.edited,
            untitled: doc.untitled,
            save_target: doc.save_target,
            active_plate,
            camera: Default::default(),
            page: Page::Prepare,
            selection: doc.selection.unwrap_or_else(|| self.selection.clone()),
            editors: [None, None, None],
            plate_slicing: Default::default(),
            epoch: self.epoch_counter,
            selected: None,
            selected_instances: Vec::new(),
            collapsed_objects: Default::default(),
            photo_memory: None,
            project_banner: Default::default(),
        })
    }

    /// Вкладки з минулого вікна стають перед теперішніми. `front` показується, якщо людина ще
    /// нічого не відкрила.
    pub(crate) fn adopt_tabs(&mut self, tabs: Vec<Tab>, front: Option<usize>, cx: &mut Context<Self>) {
        self.tab_cursor += tabs.len();
        self.tabs.splice(0..0, tabs);
        if self.active_tab().is_none() && let Some(front) = front.filter(|i| *i < self.tabs.len()) {
            self.unpark(front, cx);
        }
        cx.notify();
    }

    /// Вікно закривається: усі вкладки припарковано й вийнято.
    pub(crate) fn release(&mut self) -> crate::background::Released {
        self.jobs.cancel_all();
        let sliced = if self.origin.chat { self.slices_for_chat() } else { Vec::new() };
        let active = self.active_tab().is_some();
        self.park_active();
        let active = (active && self.path.is_none()).then(|| self.tab_cursor.saturating_sub(1));
        let mut tabs = std::mem::take(&mut self.tabs);
        for tab in &mut tabs {
            if let Tab::Parked(doc) = tab {
                doc.leave_window();
            }
        }
        let known = self.presets.is_some();
        crate::background::Released {
            kept: crate::background::Kept { tabs, active, epoch: self.epoch_counter },
            sliced,
            selection: known.then(|| (self.selection.clone(), self.chat_changes.carried())),
            background: self.preferences.background,
        }
    }

    /// Проєкти, зміни в яких зникнуть разом із вікном, у порядку вкладок.
    pub(crate) fn unsaved(&self) -> Vec<Unsaved> {
        let of = |document, name: &SharedString, path: Option<&Path>, target: Option<&Path>| {
            let save = crate::save_flow::save_action(path, target, &self.library_dir, false)?;
            Some(Unsaved { document, name: name.clone(), save })
        };
        self.tabs
            .iter()
            .filter_map(|tab| match tab {
                Tab::Active if self.edited && self.project.is_some() => {
                    of(self.project_epoch, &self.model_name, self.path.as_deref(), self.save_target.as_deref())
                }
                Tab::Parked(doc) if doc.loses_changes() => {
                    of(doc.epoch, &doc.name, Some(&doc.path), doc.save_target.as_deref())
                }
                _ => None,
            })
            .collect()
    }

    /// Людина відмовилася зберігати: зміни й чернетки більше не потрібні.
    pub(crate) fn discard_unsaved(&mut self) {
        if self.edited {
            self.edited = false;
            self.drop_draft();
        }
        for tab in &mut self.tabs {
            if let Tab::Parked(doc) = tab
                && doc.edited
            {
                doc.edited = false;
                doc.drop_draft();
            }
        }
    }

    /// Перед виходом: усе незбережене — чернетками. `true` — записано, тож удруге їх писати нема чого.
    pub(crate) fn move_to_drafts(&mut self) -> bool {
        let mut drafts: Vec<_> = self.edited.then(|| self.draft()).flatten().into_iter().collect();
        for tab in &mut self.tabs {
            if let Tab::Parked(doc) = tab
                && doc.edited
            {
                drafts.extend(doc.draft());
            }
        }
        if crate::background::save_all(drafts) {
            return false;
        }
        self.edited = false;
        for tab in &mut self.tabs {
            if let Tab::Parked(doc) = tab {
                doc.edited = false;
            }
        }
        true
    }

    /// Чернетка активного проєкту чату, якщо він змінився з минулого разу.
    pub(crate) fn draft_to_save(&mut self) -> Option<(String, crate::background::drafts::Snapshot)> {
        let wanted = self.origin.draft.is_some() || (self.origin.chat && self.preferences.background);
        let stamp = (self.project_epoch, self.geometry_revision, self.slice_revision);
        if !wanted || !self.edited || self.draft_stamp == Some(stamp) {
            return None;
        }
        let draft = self.draft()?;
        self.draft_stamp = Some(stamp);
        Some(draft)
    }

    /// Активний проєкт чернеткою — як `Doc::draft` для припаркованого.
    fn draft(&mut self) -> Option<(String, crate::background::drafts::Snapshot)> {
        let mut project = self.project.clone()?;
        project.note = self.chat_note();
        let (selection, overrides) = match &self.waiting_settings {
            Some((selection, overrides)) => (Some(selection.clone()), overrides.clone()),
            None => (self.presets.is_some().then(|| self.selection.clone()), self.preset_overrides()),
        };
        let id = self.origin.draft.get_or_insert_with(crate::background::drafts::new_id).clone();
        let snapshot = crate::background::drafts::Snapshot {
            project,
            name: Some(self.model_name.to_string()),
            path: self.path.clone().unwrap_or_default(),
            untitled: self.untitled,
            save_target: self.save_target.clone(),
            chat: self.origin.chat,
            selection,
            overrides,
        };
        Some((id, snapshot))
    }

    /// Проєкт збережено або закрито без збереження: чернетка більше не потрібна.
    pub(crate) fn drop_draft(&mut self) {
        if let Some(draft) = self.origin.draft.take() {
            crate::background::drafts::discard(&draft);
        }
    }

    /// Профілі завантажилися після того, як проєкт із вибором і правками вже відкрито.
    pub(crate) fn apply_waiting_settings(&mut self, cx: &mut Context<Self>) {
        let Some((selection, overrides)) = self.waiting_settings.take() else { return };
        let edited = self.edited;
        self.set_selection(selection, cx);
        if let Err(err) = self.apply_mcp_overrides(overrides, cx) {
            self.toast(ToastKind::Warning, crate::i18n::tr_error(&err), cx);
        }
        self.edited = edited;
    }

    /// Вкладки відкритих проєктів у заголовку вікна.
    pub(crate) fn tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let z = zed();
        // GNOME: вкладки як у AdwTabBar — вищі, заокруглені, назва по центру, хрестик у колі.
        let gnome = crate::theme::gnome();
        let on_project = Page::PROJECT_TABS.contains(&self.page);
        let tabs = self.tab_infos();
        // Однакові назви розрізняє тека файлу.
        let duplicate = |name: &SharedString| tabs.iter().filter(|t| &t.name == name).count() > 1;
        let elements: Vec<_> = tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let shown = tab.active && on_project;
                let folder = (duplicate(&tab.name) && !tab.untitled)
                    .then(|| tab.path.parent().and_then(|p| p.file_name()))
                    .flatten()
                    .map(|f| SharedString::from(f.to_string_lossy().into_owned()));
                let tip: SharedString = if tab.untitled {
                    crate::i18n::tr("Новий проєкт, ще не збережено")
                } else {
                    tab.path.display().to_string()
                }
                .into();
                let close_tip: SharedString = crate::i18n::tr("Закрити (Ctrl+W)").into();
                let path = tab.path.clone();
                let group: SharedString = format!("project-tab-{index}").into();
                ui::ghost_button_bare(("project-tab", index), IconName::FileBox)
                    .group(group.clone())
                    .no_window_drag()
                    .flex_shrink(1.)
                    .min_w(px(72.))
                    .max_w(px(220.))
                    .overflow_hidden()
                    .pr(px(2.))
                    .when(gnome, |d| {
                        d.flex_1()
                            // Та сама висота, що й у кнопок заголовка (34 px у libadwaita).
                            .h(px(34.))
                            .min_w(px(96.))
                            .max_w(px(240.))
                            .pl(px(10.))
                            .pr(px(6.))
                            .rounded(px(9.))
                            .when(shown, |d| d.font_weight(gpui::FontWeight::MEDIUM))
                    })
                    .role(gpui::Role::Tab)
                    .aria_label(tab.name.clone())
                    .aria_selected(shown)
                    .toggled(shown)
                    .when(!shown, |d| d.text_color(z.text_muted))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(gnome, |d| d.flex_1().text_center())
                            .child(tab.name.clone()),
                    )
                    .children(folder.map(|f| {
                        div()
                            .flex_shrink(1.)
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(z.text_placeholder)
                            .child(f)
                    }))
                    // Позначка змін і хрестик ділять одне місце: хрестик — під курсором.
                    .child(
                        div()
                            .id(("project-tab-close", index))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(16.))
                            .rounded(px(3.))
                            .when(gnome, |d| d.size(px(22.)).rounded_full())
                            .text_color(z.text_muted)
                            .hover(|s| s.bg(z.element_hover).text_color(z.text))
                            .child(
                                div()
                                    .when(!tab.edited, |d| d.invisible())
                                    .group_hover(group.clone(), |s| s.invisible())
                                    .text_xs()
                                    .child("●"),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .invisible()
                                    .group_hover(group, |s| s.visible())
                                    .child(ui::icon(IconName::X).size(px(12.))),
                            )
                            .tooltip(move |window, cx| Tooltip::new(close_tip.clone()).build(window, cx))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(index, window, cx);
                            })),
                    )
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    // Картка з бібліотеки «Головної»: підсвітка, кидок — на пластину цього
                    // проєкту, а якщо потримати — вкладка відкривається (кинути на стіл).
                    .drag_over::<crate::home_panel::LibraryDrag>(|s, _, _, _| {
                        crate::home_panel::drop_highlight(s)
                    })
                    .on_drag_move(cx.listener(
                        move |this, e: &gpui::DragMoveEvent<crate::home_panel::LibraryDrag>, _, cx| {
                            this.library_drag_over_tab(index, e, cx)
                        },
                    ))
                    .on_drop(cx.listener(
                        move |this, drag: &crate::home_panel::LibraryDrag, window, cx| {
                            this.drop_library_model(
                                drag.path.clone(),
                                crate::home_panel::DropTarget::Tab(index),
                                window,
                                cx,
                            )
                        },
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| this.switch_tab(index, cx)))
                    .on_mouse_down(
                        gpui::MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(index, window, cx);
                        }),
                    )
                    .on_mouse_down(
                        gpui::MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            // Меню файлу діє на активний документ: спершу показуємо вкладку.
                            this.switch_tab(index, cx);
                            if this.path.as_deref() == Some(path.as_path()) {
                                this.open_file_menu(event.position, path.clone(), cx);
                            }
                        }),
                    )
            })
            .collect();
        div()
            .id("project-tabs")
            .role(gpui::Role::TabList)
            .flex()
            .flex_shrink(1.)
            .min_w_0()
            .items_center()
            .gap(px(2.))
            .when(gnome, |d| d.flex_1().gap(px(4.)))
            .overflow_hidden()
            .children(elements)
            // «+» одразу за останньою вкладкою, як у браузері: новий проєкт у новій вкладці.
            .child(
                ui::icon_button("new-tab", IconName::Plus, "Новий проєкт (Ctrl+N)")
                    .no_window_drag()
                    .flex_none()
                    .when(gnome, |d| d.size(px(34.)).rounded(px(9.)))
                    .on_click(cx.listener(|this, _, window, cx| this.new_project(window, cx))),
            )
    }
}

#[cfg(test)]
mod parked_tests {
    use super::*;
    use serde_json::json;

    /// Припаркований змінений проєкт із вибраними профілями й двома правками.
    fn doc(path: &Path, editors: [Option<PresetEditor>; 3], waiting: Option<slicer::Overrides>) -> Doc {
        let mut project = project::Project::default();
        let plate = project.add_plate("").unwrap();
        project.add_mesh_object("куб", project::Primitive::Cube.mesh(), plate, [128.0; 2], [0.0; 2], [256.0; 2]).unwrap();
        Doc {
            origin: Origin::default(),
            chat_changes: Default::default(),
            waiting,
            chat_slices: None,
            fit: false,
            path: path.to_owned(),
            name: "a".into(),
            project: Some(project),
            plates: Vec::new(),
            history: Default::default(),
            edited: true,
            untitled: true,
            save_target: Some(path.to_owned()),
            active_plate: 0,
            camera: Default::default(),
            page: Page::Prepare,
            selection: slicer::Selection {
                machine: "Принтер".into(),
                process: "Процес".into(),
                filament: "Філамент".into(),
                bed_type: "Cool Plate".into(),
            },
            editors,
            plate_slicing: Default::default(),
            epoch: 1,
            selected: None,
            selected_instances: Vec::new(),
            collapsed_objects: Default::default(),
            photo_memory: None,
            project_banner: Default::default(),
        }
    }

    fn editors() -> [Option<PresetEditor>; 3] {
        use settings::PresetType::{Filament, Machine, Process};
        let editor = |kind, name: &str, base: serde_json::Value, key: &str, value: serde_json::Value| {
            let base = base.as_object().unwrap().clone();
            let mut preset = settings::EditablePreset::new(crate::preset_editor::schema(), kind, name, base);
            preset.set(key, value).unwrap();
            Some(PresetEditor::from_preset(preset))
        };
        [
            editor(Machine, "Принтер", json!({"printer_model": "Bambu Lab A1"}), "nozzle_diameter", json!(["0.6"])),
            editor(Process, "Процес", json!({"layer_height": "0.2"}), "wall_loops", json!("7")),
            editor(Filament, "Філамент", json!({"filament_type": ["PETG"]}), "nozzle_temperature", json!(["241"])),
        ]
    }

    /// Файл проєкту з іншої вкладки має ті самі профілі й правки, що мав би активний.
    #[test]
    fn a_parked_project_is_saved_with_its_profiles_and_edits() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.3mf");
        let mut waiting = slicer::Overrides::default();
        waiting.machine.insert("nozzle_diameter".into(), json!(["0.6"]));
        waiting.process.insert("wall_loops".into(), json!("7"));
        waiting.filament.insert("nozzle_temperature".into(), json!(["241"]));
        for (name, editors, waiting) in [("редактори", editors(), None), ("правки чекають рушія", [None, None, None], Some(waiting))] {
            let full = waiting.is_none();
            let mut doc = doc(&target, editors, waiting);
            doc.save(None, &target).unwrap();
            assert!(!doc.edited && !doc.untitled && !doc.loses_changes(), "{name}");
            let config = project::Project::load_3mf(&target).unwrap().config;
            assert_eq!(config["printer_settings_id"], json!("Принтер"), "{name}");
            assert_eq!(config["print_settings_id"], json!("Процес"), "{name}");
            assert!(config["filament_settings_id"].to_string().contains("Філамент"), "{name}");
            assert_eq!(config["curr_bed_type"], json!("Cool Plate"), "{name}");
            for (key, value) in [("nozzle_diameter", json!(["0.6"])), ("wall_loops", json!("7")), ("nozzle_temperature", json!(["241"]))] {
                assert_eq!(config[key], value, "{name}: {key}");
            }
            if full {
                assert_eq!((&config["layer_height"], &config["filament_type"]), (&json!("0.2"), &json!(["PETG"])));
            }
        }
    }

    #[test]
    fn a_failed_save_leaves_the_parked_project_unsaved() {
        let dir = tempfile::tempdir().unwrap();
        let mut doc = doc(&dir.path().join("a.3mf"), [None, None, None], None);
        assert!(doc.loses_changes());
        // Теки немає: записати нікуди.
        assert!(doc.save(None, &dir.path().join("missing/a.3mf")).is_err());
        assert!(doc.edited && doc.untitled && doc.loses_changes());
        assert_eq!((doc.save_target, doc.path), (None, dir.path().join("a.3mf")));
    }
}

#[cfg(test)]
mod window_title_tests {
    use super::window_title;

    #[test]
    fn home_or_no_project_is_plain_app_name() {
        assert_eq!(window_title(None, false), "Slicenv");
        assert_eq!(window_title(None, true), "Slicenv");
    }

    #[test]
    fn saved_file_shows_name_without_dot() {
        assert_eq!(window_title(Some("кубик.3mf"), false), "кубик.3mf — Slicenv");
    }

    #[test]
    fn edited_file_has_unsaved_dot() {
        assert_eq!(window_title(Some("кубик.3mf"), true), "• кубик.3mf — Slicenv");
    }

    #[test]
    fn untitled_project_uses_tab_name() {
        assert_eq!(window_title(Some("Без назви"), true), "• Без назви — Slicenv");
        assert_eq!(window_title(Some("Без назви"), false), "Без назви — Slicenv");
    }
}
