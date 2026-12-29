//! Дії над пресетами процесу й філаменту поза редагуванням значень (#4, #5): «Зберегти» у
//! власний пресет, «Дублювати», експорт / імпорт одного JSON для OrcaSlicer і Bambu Studio,
//! порівняння двох пресетів. Файлова частина — `slicer::PresetStore` (`presets/user_io.rs`).

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use anyhow::Context as _;
use gpui::{Context, Entity, FontWeight, SharedString, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputEvent, InputState};
use serde_json::{Map, Value};
use settings::PresetType;
use slicer::{ImportProblem, Kind, PresetStore};

use crate::{
    preset_editor::{Lineage, PresetEditor},
    project_values::{TableRow, value_table},
    theme::zed,
    ui::{self, IconName, PrimaryAction as _},
    widgets::{Dropdown, DropdownEvent, ToastKind},
    workspace::Workspace,
};

/// Назва за замовчуванням для копії: «X (копія)», «X (копія 2)»…
pub(crate) fn copy_name(store: &PresetStore, kind: Kind, name: &str) -> String {
    let base = crate::tr_format!("{name} (копія)");
    if store.get(kind, &base).is_none() {
        return base;
    }
    (2..)
        .map(|n| crate::tr_format!("{name} (копія {n})"))
        .find(|candidate| store.get(kind, candidate).is_none())
        .unwrap_or(base)
}

/// Ключі, якими відрізняються два набори значень, з обома значеннями — рядки порівняння.
pub(crate) fn compare_rows(left: &Map<String, Value>, right: &Map<String, Value>) -> Vec<TableRow> {
    slicer::differing_keys(left, right)
        .into_iter()
        .map(|key| TableRow {
            left: left.get(&key).cloned(),
            right: right.get(&key).cloned(),
            key,
            badge: None,
        })
        .collect()
}

fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Process => "Процес",
        Kind::Filament => "Філамент",
        Kind::Machine => "Принтер",
    }
}

/// Те саме сховище, а не рівне: поки хтось тримає попереднє, будь-яка зміна дає нову копію.
pub(crate) fn is_same_store(a: Option<&Arc<PresetStore>>, b: Option<&Arc<PresetStore>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

impl Workspace {
    fn editor_slot(&mut self, kind: PresetType) -> &mut Option<PresetEditor> {
        match kind {
            PresetType::Process => &mut self.process_editor,
            PresetType::Filament => &mut self.filament_editor,
            PresetType::Machine => &mut self.machine_editor,
        }
    }

    fn select_preset(&mut self, kind: PresetType, name: &str, cx: &mut Context<Self>) {
        let mut selection = self.selection.clone();
        match kind {
            PresetType::Process => selection.process = name.to_owned(),
            PresetType::Filament => selection.filament = name.to_owned(),
            PresetType::Machine => selection.machine = name.to_owned(),
        }
        self.set_selection(selection, cx);
    }

    /// Змінює власні пресети: файл і сховище — одразу, решта каталогу перечитується у фоні.
    pub(crate) fn with_store<T>(
        &mut self,
        change: impl FnOnce(&mut PresetStore) -> anyhow::Result<T>,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<T> {
        let mut store = PresetStore::clone(self.presets.as_ref().context("Профілі ще не завантажені")?);
        let out = change(&mut store)?;
        // Завжди нова адреса: за нею `printer_catalog` впізнає, що профілі змінились.
        self.presets = Some(Arc::new(store));
        self.reload_presets(cx);
        Ok(out)
    }

    /// Повне перечитування профілів (в Orca — 12 тисяч файлів) у фоні: підхоплює те, що змінили
    /// інші програми. Власні зміни у сховищі вже є, тож зазвичай нічого не міняється. Поки воно
    /// йшло, сховище могли змінити чи замінити (нове збереження, інший рушій) — тоді прочитане
    /// застаріло й відкидається; нова зміна запустила власне перечитування.
    fn reload_presets(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.presets.clone() else { return };
        let read = cx.background_executor().spawn(async move {
            let fresh = current.reload().map(|fresh| (!fresh.same_presets(&current)).then_some(fresh));
            (current, fresh)
        });
        // Попереднє перечитування замінюється: воно почалось до цієї зміни.
        self.presets_reload = Some(cx.spawn(async move |this, cx| {
            let (started_from, fresh) = read.await;
            this.update(cx, |this, cx| {
                if !is_same_store(this.presets.as_ref(), Some(&started_from)) {
                    return;
                }
                match fresh {
                    Ok(None) => {}
                    Ok(Some(fresh)) => {
                        this.presets = Some(Arc::new(fresh));
                        this.set_selection(this.selection.clone(), cx);
                    }
                    Err(err) => this.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx),
                }
            })
            .ok();
        }));
    }

    /// «Зберегти» у власний пресет: підтвердження перезапису.
    pub(crate) fn open_overwrite_preset(
        &mut self,
        kind: PresetType,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.editor(kind) else {
            return;
        };
        let name = editor.preset.parent().to_owned();
        let count = editor.preset.dirty_keys().count();
        self.open_modal(
            Rc::new(move |_, _, cx| {
                let z = zed();
                let name = name.clone();
                crate::widgets::modal(
                    "Перезаписати пресет",
                    460.,
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p(px(12.))
                        .text_sm()
                        .child(
                            div()
                                .min_w_0()
                                .whitespace_normal()
                                .text_color(z.text)
                                .child(crate::tr_format!("Незбережені правки ({count}) запишуться у власний пресет «{name}».")),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .whitespace_normal()
                                .text_color(z.text_muted)
                                .child(crate::i18n::tr(
                                    "Попередня версія пресета зникне. Щоб лишити її, виберіть «Зберегти як…».",
                                )),
                        ),
                    Some(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                ui::ghost_button("overwrite-cancel", None, "Скасувати").h(px(28.))
                                    .on_primary(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                            )
                            .child(
                                ui::accent_button("overwrite-ok", IconName::Save, "Перезаписати", true)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        match this.overwrite_preset(kind, cx) {
                                            Ok(name) => {
                                                this.close_modal(cx);
                                                this.toast(
                                                    ToastKind::Success,
                                                    crate::tr_format!("Збережено пресет «{name}»"),
                                                    cx,
                                                );
                                            }
                                            Err(err) => this.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx),
                                        }
                                    })),
                            )
                            .into_any_element(),
                    ),
                )
            }),
            window,
            cx,
        );
    }

    /// Записує незбережені правки у власний пресет і будує редактор заново від збереженого.
    fn overwrite_preset(&mut self, kind: PresetType, cx: &mut Context<Self>) -> anyhow::Result<String> {
        let editor = self.editor(kind).context("немає редактора")?;
        let name = editor.preset.parent().to_owned();
        let edits = editor.preset.file_edits()?;
        self.with_store(|store| store.update_user(kind.into(), &name, &edits), cx)?;
        let store = self.presets.clone().context("Профілі ще не завантажені")?;
        let mut fresh = PresetEditor::new(self.settings_schema, &store, kind, &name)?;
        fresh.lineage = Lineage::load(&store, kind, &name);
        if let Some(old) = self.editor_slot(kind).take() {
            fresh.page = old.page;
            fresh.advanced = old.advanced;
            fresh.filter = old.filter;
        }
        *self.editor_slot(kind) = Some(fresh);
        self.set_selection(self.selection.clone(), cx);
        Ok(name)
    }

    /// «Дублювати»: нова назва, ті самі збережені значення й той самий батько.
    pub(crate) fn open_duplicate_preset(
        &mut self,
        kind: PresetType,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(editor), Some(store)) = (self.editor(kind), self.presets.clone()) else {
            return;
        };
        let source = editor.preset.parent().to_owned();
        let suggested = copy_name(&store, kind.into(), &source);
        let name = cx.new(|cx| InputState::new(window, cx).default_value(suggested));
        let run = {
            let name = name.clone();
            let source = source.clone();
            Rc::new(move |ws: &mut Workspace, cx: &mut Context<Workspace>| {
                let new = name.read(cx).value().trim().to_owned();
                match ws.with_store(|store| store.duplicate(kind.into(), &source, &new), cx) {
                    Ok(()) => {
                        ws.close_modal(cx);
                        ws.select_preset(kind, &new, cx);
                        ws.toast(ToastKind::Success, crate::tr_format!("Створено копію «{new}»"), cx);
                    }
                    Err(err) => ws.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx),
                }
            })
        };
        let field = name.clone();
        self.open_modal(
            Rc::new(move |_, window, cx| {
                let z = zed();
                let run = run.clone();
                crate::widgets::modal(
                    "Дублювати пресет",
                    460.,
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p(px(12.))
                        .child(
                            div()
                                .min_w_0()
                                .whitespace_normal()
                                .text_sm()
                                .text_color(z.text_muted)
                                .child(crate::tr_format!("Копія «{source}» з тими самими значеннями й батьківським профілем.")),
                        )
                        .child(div().pt(px(4.)).text_xs().text_color(z.text_muted).child(crate::i18n::tr("Назва")))
                        .child(crate::widgets::field(&name, Input::new(&name), window, cx)),
                    Some(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                ui::ghost_button("duplicate-cancel", None, "Скасувати").h(px(28.))
                                    .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                            )
                            .child(
                                ui::accent_button("duplicate-ok", IconName::Copy, "Створити копію", true)
                                    .on_primary(cx.listener(move |this, _, _, cx| run(this, cx))),
                            )
                            .into_any_element(),
                    ),
                )
            }),
            window,
            cx,
        );
        crate::widgets::focus_selected(&field, window, cx);
    }

    /// Експорт власного пресета в JSON, який імпортують OrcaSlicer і Bambu Studio.
    pub(crate) fn export_preset(&mut self, kind: PresetType, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(editor), Some(store)) = (self.editor(kind), self.presets.clone()) else {
            return;
        };
        let name = editor.preset.parent().to_owned();
        let json = match store.export_user(kind.into(), &name) {
            Ok(json) => json,
            Err(err) => {
                self.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx);
                return;
            }
        };
        let file = format!("{}.json", name.replace(['/', '\\', ':'], "_"));
        let target = crate::file_menu::prompt_save(
            window,
            "Експорт пресета",
            &paths::home_dir(),
            &file,
            &[crate::save_flow::SaveType::Preset],
        );
        cx.spawn_in(window, async move |this, cx| {
            let Some((target, _)) = target.await else {
                return;
            };
            let result = serde_json::to_vec_pretty(&json)
                .map_err(anyhow::Error::from)
                .and_then(|mut bytes| {
                    bytes.push(b'\n');
                    std::fs::write(&target, bytes).map_err(anyhow::Error::from)
                });
            this.update_in(cx, |this, _, cx| match result {
                Ok(()) => this.toast(
                    ToastKind::Success,
                    crate::tr_format!("Пресет експортовано: {}", crate::shorten_home(&target)),
                    cx,
                ),
                Err(err) => this.toast(ToastKind::Error, crate::tr_format!("Не експортовано: {err:#}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Імпорт: вибір JSON, далі діалог із перевіркою типу, батька й назви.
    pub(crate) fn import_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = crate::file_menu::prompt_open(
            window,
            crate::file_menu::OpenKind::Preset,
            "Імпорт пресета",
            false,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = picked.await.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| match read_preset_file(&path) {
                Ok(json) => this.open_import_dialog(path, json, window, cx),
                Err(err) => this.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx),
            })
            .ok();
        })
        .detach();
    }

    fn open_import_dialog(
        &mut self,
        path: PathBuf,
        json: Map<String, Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.presets.clone() else {
            return;
        };
        let check = store.inspect_import(&json);
        let name = cx.new(|cx| InputState::new(window, cx).default_value(check.name.clone()));
        // Назва перевіряється під час введення: діалог перемальовується з кожною зміною.
        let sub = cx.subscribe_in(&name, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self._subscriptions.push(sub);
        let json = Rc::new(json);
        let file = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.open_modal(
            Rc::new(move |ws, window, cx| import_dialog(ws, &file, &json, &name, window, cx)),
            window,
            cx,
        );
    }

    fn finish_import(&mut self, json: &Map<String, Value>, name: &str, cx: &mut Context<Self>) {
        let parent = json.get("inherits").and_then(Value::as_str).unwrap_or_default().to_owned();
        match self.with_store(|store| store.import_user(json, name), cx) {
            Ok(kind) => {
                self.close_modal(cx);
                let machine = self.selection.machine.clone();
                let fits = self
                    .presets
                    .as_ref()
                    .is_some_and(|s| s.compatible(kind, &machine).iter().any(|p| p.name == name));
                let kind = match kind {
                    Kind::Process => PresetType::Process,
                    Kind::Filament => PresetType::Filament,
                    Kind::Machine => PresetType::Machine,
                };
                if fits {
                    self.select_preset(kind, name, cx);
                    self.toast(ToastKind::Success, crate::tr_format!("Імпортовано пресет «{name}»"), cx);
                } else {
                    // Інший принтер: пресет є, але в списку цього принтера його не видно.
                    self.set_selection(self.selection.clone(), cx);
                    self.toast(
                        ToastKind::Info,
                        crate::tr_format!("Імпортовано «{name}». Він з’явиться для принтерів, сумісних з «{parent}»."),
                        cx,
                    );
                }
            }
            Err(err) => self.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx),
        }
    }

    /// Порівняння двох пресетів одного типу: таблиця ключів, що відрізняються.
    pub(crate) fn open_compare_presets(&mut self, kind: PresetType, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(editor), Some(store)) = (self.editor(kind), self.presets.clone()) else {
            return;
        };
        let current = editor.preset.parent().to_owned();
        let store_kind = Kind::from(kind);
        // Спершу батько: «що цей пресет змінює», далі решта пресетів цього принтера.
        let mut candidates: Vec<String> = store.parent_name(store_kind, &current).into_iter().collect();
        for preset in store.compatible(store_kind, &self.selection.machine) {
            if preset.name != current && !candidates.contains(&preset.name) {
                candidates.push(preset.name.clone());
            }
        }
        if candidates.is_empty() {
            self.toast(ToastKind::Info, crate::i18n::tr("Немає іншого пресета для порівняння"), cx);
            return;
        }
        let items: Vec<SharedString> = candidates.iter().map(|n| SharedString::from(n.clone())).collect();
        let picker = cx.new(|cx| {
            let mut dropdown = Dropdown::new(Vec::new(), None, cx).searchable("Пошук…", window, cx);
            dropdown.set_presets(items, cx);
            dropdown.set_selected_index(Some(0), cx);
            dropdown
        });
        let sub = cx.subscribe_in(&picker, window, |_, _, _: &DropdownEvent, _, cx| cx.notify());
        self._subscriptions.push(sub);
        // Розгортання профілю читає файли — кешуємо рядки для вибраного пресета.
        let cache: Rc<RefCell<Option<(usize, anyhow::Result<Vec<TableRow>>)>>> = Rc::default();
        self.open_modal(
            Rc::new(move |ws, _, cx| {
                let index = picker.read(cx).selected_index().unwrap_or(0);
                let other = candidates.get(index).cloned().unwrap_or_default();
                let stale = cache.borrow().as_ref().is_none_or(|(i, _)| *i != index);
                if stale {
                    let rows = ws.compare_with(kind, &other);
                    *cache.borrow_mut() = Some((index, rows));
                }
                let cached = cache.borrow();
                let rows = cached.as_ref().map(|(_, rows)| rows);
                compare_dialog(ws, kind, &picker, &other, rows, cx)
            }),
            window,
            cx,
        );
    }

    /// Рядки порівняння поточного пресета (зі незбереженими правками) з пресетом `other`.
    fn compare_with(&self, kind: PresetType, other: &str) -> anyhow::Result<Vec<TableRow>> {
        let store = self.presets.as_ref().context("Профілі ще не завантажені")?;
        let editor = self.editor(kind).context("немає редактора")?;
        let right = store.flatten(kind.into(), other)?;
        Ok(compare_rows(&editor.preset.flattened(), &right))
    }
}

fn read_preset_file(path: &Path) -> anyhow::Result<Map<String, Value>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| crate::tr_format!("Не читається {}", crate::shorten_home(path)))?;
    let value: Value = serde_json::from_str(&text).context(crate::i18n::tr("Файл не є JSON"))?;
    match value {
        Value::Object(map) => Ok(map),
        _ => anyhow::bail!(crate::i18n::tr("Файл не є пресетом OrcaSlicer чи Bambu Studio")),
    }
}

/// Рядок «підпис · значення» в діалозі імпорту.
fn fact(label: &str, value: impl IntoElement) -> gpui::Div {
    let z = zed();
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .min_w_0()
        .child(div().w(px(150.)).flex_none().text_xs().text_color(z.text_muted).child(crate::i18n::tr(label)))
        .child(div().flex_1().min_w_0().child(value))
}

fn import_dialog(
    ws: &Workspace,
    file: &str,
    json: &Rc<Map<String, Value>>,
    name: &Entity<InputState>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> gpui::AnyElement {
    let z = zed();
    let Some(store) = ws.presets.clone() else {
        return div().into_any_element();
    };
    let check = store.inspect_import(json);
    let typed = name.read(cx).value().trim().to_owned();
    let problem = store.import_problem(json, &typed);
    let name_problem = matches!(problem, Some(ImportProblem::NameTaken(_) | ImportProblem::BadName));
    let status = |ok: bool, text: String| {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .child(
                ui::icon(if ok { IconName::CircleCheck } else { IconName::CircleX })
                    .size(px(14.))
                    .flex_none()
                    .text_color(if ok { z.success } else { z.error }),
            )
            // Довгі назви профілів переносяться, а не обрізаються.
            .child(div().flex_1().min_w_0().whitespace_normal().text_color(z.text).child(text))
    };
    let kind_text = match check.kind {
        Some(kind) => status(kind != Kind::Machine, crate::i18n::tr(kind_label(kind))),
        None => status(false, crate::i18n::tr("невідомий")),
    };
    let parent_text = match &check.parent {
        Some(parent) if check.parent_found => status(true, parent.clone()),
        // Що його немає, кажуть червона іконка й банер нижче.
        Some(parent) => status(false, parent.clone()),
        None => status(false, crate::i18n::tr("немає (повний профіль)")),
    };
    let blocker = problem.as_ref().filter(|_| !name_problem).map(|problem| {
        let hint = match problem {
            ImportProblem::ParentMissing(_) => Some(crate::i18n::tr(
                "Пресет створено для принтера чи рушія, профілів якого тут немає. Виберіть той рушій і повторіть імпорт.",
            )),
            _ => None,
        };
        div()
            .flex()
            .gap(px(8.))
            .px(px(8.))
            .py(px(6.))
            .rounded(px(4.))
            .bg(z.warning.opacity(0.12))
            .border_1()
            .border_color(z.warning.opacity(0.35))
            .child(ui::icon(IconName::TriangleAlert).size(px(14.)).flex_none().text_color(z.warning))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .min_w_0()
                    .flex_1()
                    .child(div().min_w_0().whitespace_normal().text_color(z.text).child(crate::i18n::tr_rendered(&problem.to_string())))
                    .children(hint.map(|h| div().min_w_0().whitespace_normal().text_color(z.text_muted).child(h)))
                    // Одна дія, що це виправляє: вибрати інший рушій (потім — імпорт знову).
                    .when(matches!(problem, ImportProblem::ParentMissing(_)), |d| {
                        d.child(
                            div().flex().child(
                                ui::ghost_button("import-change-engine", Some(IconName::Cpu), "Змінити рушій…")
                                    .border_1()
                                    .border_color(z.border_variant)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_modal(cx);
                                        this.open_engine_setup(window, cx);
                                    })),
                            ),
                        )
                    }),
            )
    });
    let body = div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(12.))
        .text_sm()
        .child(fact("Файл", div().truncate().text_color(z.text).child(file.to_owned())))
        .child(fact("Тип", kind_text))
        .child(fact("Батьківський профіль", parent_text))
        .children(blocker);
    // Без батька імпортувати нічого — поле назви з’явиться, коли профіль знайдеться.
    let parent_missing = check.parent.is_some() && !check.parent_found;
    if parent_missing {
        return import_footer(body, problem.is_none(), json, typed, cx);
    }
    let body = body
        .child(div().pt(px(4.)).text_xs().text_color(z.text_muted).child(crate::i18n::tr("Назва в Slicenv")))
        .child(crate::widgets::field(name, Input::new(name), window, cx))
        .children(problem.as_ref().filter(|_| name_problem).map(|p| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_xs()
                .text_color(z.warning)
                .child(ui::icon(IconName::TriangleAlert).size(px(12.)).flex_none())
                .child(div().min_w_0().whitespace_normal().child(crate::i18n::tr_rendered(&p.to_string())))
        }))
        // Пояснення — лише поки назва вільна; зайнята — його замінює помилка вище.
        .when(!name_problem, |d| {
            d.child(
                div()
                    .text_xs()
                    .text_color(z.text_placeholder)
                    .whitespace_normal()
                    .child(crate::i18n::tr("Наявні пресети не перезаписуються: для зайнятої назви введіть іншу.")),
            )
        });
    import_footer(body, problem.is_none(), json, typed, cx)
}

fn import_footer(
    body: gpui::Div,
    can_import: bool,
    json: &Rc<Map<String, Value>>,
    typed: String,
    cx: &mut Context<Workspace>,
) -> gpui::AnyElement {
    let json = json.clone();
    let footer = div()
        .flex()
        .gap(px(6.))
        .child(ui::ghost_button("import-cancel", None, "Скасувати").h(px(28.)).on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))))
        .child(
            ui::accent_button("import-ok", IconName::Import, "Імпортувати", can_import).when(can_import, |d| {
                d.on_primary(cx.listener(move |this, _, _, cx| this.finish_import(&json, &typed, cx)))
            }),
        );
    crate::widgets::modal("Імпорт пресета", 520., body, Some(footer.into_any_element()))
}

fn compare_dialog(
    ws: &Workspace,
    kind: PresetType,
    picker: &Entity<Dropdown>,
    other: &str,
    rows: Option<&anyhow::Result<Vec<TableRow>>>,
    cx: &mut Context<Workspace>,
) -> gpui::AnyElement {
    let z = zed();
    let current = ws.editor(kind).map(|e| e.preset.parent().to_owned()).unwrap_or_default();
    let is_parent = ws
        .presets
        .as_ref()
        .and_then(|s| s.parent_name(kind.into(), &current))
        .is_some_and(|p| p == other);
    let dirty = ws.editor(kind).is_some_and(PresetEditor::is_dirty);
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(12.))
        .text_sm()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().flex_none().text_xs().text_color(z.text_muted).child(crate::i18n::tr("Порівняти з")))
                .child(div().flex_1().min_w_0().child(picker.clone())),
        );
    let summary = match rows {
        Some(Ok(rows)) if rows.is_empty() => crate::i18n::tr("Значення однакові — пресети нічим не відрізняються."),
        Some(Ok(rows)) if is_parent => crate::tr_format!("Пресет змінює параметрів відносно батьківського: {}", rows.len()),
        Some(Ok(rows)) => crate::tr_format!("Відрізняється параметрів: {}", rows.len()),
        Some(Err(err)) => crate::i18n::tr_error(err),
        None => String::new(),
    };
    body = body.child(
        div()
            .min_w_0()
            .whitespace_normal()
            .text_color(z.text_muted)
            .child(summary)
            .when(dirty, |d| {
                d.child(div().text_xs().pt(px(2.)).child(crate::i18n::tr("Ліва колонка враховує незбережені зміни.")))
            }),
    );
    if let Some(Ok(rows)) = rows
        && !rows.is_empty()
    {
        let rows = rows
            .iter()
            .map(|r| TableRow { key: r.key.clone(), left: r.left.clone(), right: r.right.clone(), badge: None })
            .collect();
        // Колонки — назви самих пресетів (коротко, без спільного хвоста «@принтер»).
        let titles = crate::widgets::short_preset_labels(&[current.clone().into(), other.to_owned().into()]);
        body = body.child(value_table(ws, "preset-compare", [titles[0].clone(), titles[1].clone()], vec![(None, rows)]));
    }
    let header = div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .px(px(12.))
        .pt(px(10.))
        .child(div().text_xs().text_color(z.text_muted).child(crate::i18n::tr("Цей пресет")))
        .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).text_color(z.text).child(current));
    crate::widgets::modal(
        "Порівняння пресетів",
        720.,
        div().flex().flex_col().child(header).child(body),
        Some(
            ui::ghost_button("compare-close", None, "Закрити")
                .on_primary(cx.listener(|this, _, _, cx| this.close_modal(cx)))
                .into_any_element(),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;

    /// Порівняння власного пресета з батьком і фільтр «Лише змінені» дають рівно ключі, які
    /// перевизначає файл пресета.
    #[test]
    fn compare_with_parent_and_changed_filter_show_file_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for kind in ["machine", "process", "filament"] {
            std::fs::create_dir_all(root.join("system/BBL").join(kind)).unwrap();
        }
        std::fs::write(root.join("system/BBL.json"), r#"{"name":"BBL","version":"02.01.00.01"}"#).unwrap();
        std::fs::write(
            root.join("system/BBL/process/0.20mm Standard @BBL A1.json"),
            json!({"name": "0.20mm Standard @BBL A1", "instantiation": "true", "version": "02.01.00.01",
                   "layer_height": "0.2", "wall_loops": "2", "sparse_infill_density": "15%",
                   "print_settings_id": "0.20mm Standard @BBL A1"})
            .to_string(),
        )
        .unwrap();
        let own = root.join("own/process");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(
            own.join("Міцний.json"),
            json!({"name": "Міцний", "inherits": "0.20mm Standard @BBL A1", "from": "User",
                   "version": "02.01.00.01", "print_settings_id": "Міцний",
                   "wall_loops": "4", "sparse_infill_density": "25%"})
            .to_string(),
        )
        .unwrap();
        let store = PresetStore::open_with_own_root(root, &root.join("own")).unwrap();
        let schema = crate::preset_editor::schema();
        let mut editor = PresetEditor::new(schema, &store, PresetType::Process, "Міцний").unwrap();
        editor.lineage = Lineage::load(&store, PresetType::Process, "Міцний");

        let file_keys: BTreeSet<String> = ["sparse_infill_density", "wall_loops"].map(String::from).into();
        let parent = store.flatten(Kind::Process, "0.20mm Standard @BBL A1").unwrap();
        let compared: BTreeSet<String> =
            compare_rows(&editor.preset.flattened(), &parent).into_iter().map(|r| r.key).collect();
        assert_eq!(compared, file_keys);
        assert_eq!(editor.changed_keys(), file_keys);
        assert!(store.is_own(Kind::Process, "Міцний"));
        assert_eq!(editor.lineage.chain, ["Міцний", "0.20mm Standard @BBL A1"]);

        // Незбережена правка додається і до фільтра, і до порівняння.
        editor.preset.set("layer_height", json!("0.16")).unwrap();
        let compared: BTreeSet<String> =
            compare_rows(&editor.preset.flattened(), &parent).into_iter().map(|r| r.key).collect();
        assert_eq!(compared, editor.changed_keys());
        assert!(compared.contains("layer_height"));

        // Перемикачі — з налаштувань і лише для свого виду профілю.
        let mut prefs = crate::preferences::Preferences::default();
        prefs.editor_advanced.insert(PresetType::Process);
        prefs.editor_changed_only.insert(PresetType::Filament);
        editor.apply_switches(&prefs);
        assert!(editor.advanced && !editor.filter.changed_only);
    }

    #[test]
    fn search_matches_key_or_label_without_case() {
        use crate::preset_editor::matches_query;
        assert!(matches_query("WALL", "wall_loops", "Стінки"));
        assert!(matches_query("стін", "wall_loops", "Стінки"));
        assert!(matches_query("  ", "wall_loops", "Стінки"));
        assert!(!matches_query("infill", "wall_loops", "Стінки"));
    }
}
