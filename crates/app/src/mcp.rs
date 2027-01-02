//! GPUI owns the project. HTTP workers only send jobs and await replies.
//!
//! Легкі інструменти виконуються на UI-потоці. Важкі ([`BACKGROUND_TOOLS`],
//! `slice_plate`) — фоновими задачами реєстру [`crate::jobs`]: на UI-потоці лише знімок
//! і застосування з тією ж перевіркою застарілості, що й у GUI; відповідь чекає завершення.
use crate::{
    jobs::JobKind,
    workspace::Workspace,
};
use anyhow::{Result, bail, ensure};
use gpui::{Context, Window};
use mcp::{
    host::{Host, Operation},
    session::{RenderArgs, RenderView, Session, SliceArgs, SliceJob},
};
use serde_json::Value;
use std::sync::{Arc, mpsc};

pub(crate) enum Job {
    Call(&'static str, Operation, mpsc::Sender<Result<Value>>),
    /// Редагування над знімком у фоні.
    Background(&'static str, Operation, mpsc::Sender<Result<Value>>),
    Slice(SliceArgs, slicer::SliceCancellation, mpsc::Sender<Result<Value>>),
    Snapshot(mpsc::Sender<Result<Session>>),
    /// Знімок для `render_plate`: проєкт, стіл (мм) і колір моделі.
    Render(mpsc::Sender<Result<RenderInput>>),
    UiState(mpsc::Sender<Value>),
}
impl Job {
    /// Назва інструмента; для знімків, які лише читають проєкт, — порожня.
    fn tool(&self) -> &'static str {
        match self {
            Job::Call(name, ..) | Job::Background(name, ..) => name,
            Job::Slice(..) => "slice_plate",
            Job::Snapshot(_) | Job::Render(_) | Job::UiState(_) => "",
        }
    }
}
pub(crate) struct RenderInput {
    pub session: Session,
    pub bed: ([f32; 2], [f32; 2]),
    pub color: [f32; 3],
}
/// Сітка й рендер пластини; блокує, тож лише в потоці HTTP.
pub(crate) fn render_image(input: RenderInput, args: RenderArgs) -> Result<(Vec<u8>, Value)> {
    let size = args.size_px()?;
    let view = args.view.unwrap_or_default();
    let objects = input.session.plate_objects(args.plate)?;
    let project = input.session.project().ok_or_else(|| anyhow::anyhow!("no project is open"))?;
    let soup = project.plate_mesh(Some(args.plate))?;
    let mesh = viewer::Mesh {
        positions: soup.positions,
        normals: soup.normals,
    };
    let png = viewer::plate_snapshot(&mesh, input.bed, size, view == RenderView::Top, Some(input.color))
        .ok_or_else(|| anyhow::anyhow!("could not render the plate: no graphics adapter. render_view works without one"))?;
    let (lo, hi) = input.bed;
    let meta = serde_json::json!({
        "plate": args.plate, "size_px": size,
        "view": if view == RenderView::Top { "top" } else { "iso" },
        "bed_mm": {"min": lo, "max": hi}, "objects": objects,
    });
    Ok((png, meta))
}
/// Редагувальні інструменти, що рахують усю пластину: не блокують UI.
const BACKGROUND_TOOLS: &[&str] = &[
    "add_model",
    "replace_model",
    "move_to_plate",
    "duplicate_object",
    "delete_plate",
    "orient_plate",
    "arrange_plate",
    "lay_on_face",
];

/// Відповідь UI-потоку. Закритий канал — задачу скасовано, замінено або її результат
/// застарів (проєкт змінився під час роботи) і не застосовувався.
fn wait(rx: mpsc::Receiver<Result<Value>>) -> Result<Value> {
    rx.recv().unwrap_or_else(|_| {
        bail!("nothing was changed: the project changed while the tool was running, or the operation was cancelled. Repeat the call if it is still needed")
    })
}
/// Права клієнта цього мосту: локальний агент і чат claude.ai мають окремі дозволи.
#[derive(Clone, Copy)]
pub(crate) struct Access {
    pub edit: bool,
    /// Віддалений клієнт: лише інструменти з [`mcp::remote`], хоч би що просив сервер.
    pub remote: bool,
}
impl Access {
    pub fn allows(self, name: &str) -> bool {
        !self.remote || mcp::remote::allows(name, self.edit)
    }

    /// Чи дозволено інструмент; `true` — він редагує. Однаково у вікні й без нього.
    pub fn check(self, name: &str) -> Result<bool> {
        let edit = mcp::session::EDIT_TOOLS.contains(&name) || name == "open_project";
        ensure!(!edit || self.edit, "editing is off: the user can allow it in Slicenv, Settings → “Claude and MCP”");
        ensure!(self.allows(name), "the tool is not available");
        Ok(edit)
    }
}
pub(crate) type Request = (Access, Job);
pub(crate) struct Bridge(pub async_channel::Sender<Request>, pub Access);
impl Bridge {
    fn send(&self, job: Job) -> Result<()> {
        self.0
            .send_blocking((self.1, job))
            .map_err(|_| anyhow::anyhow!("Slicenv stopped its server for AI: the user can turn it on in Settings → “Claude and MCP”"))
    }
}
impl Host for Bridge {
    fn open_is_edit(&self) -> bool {
        true
    }
    fn has_ui(&self) -> bool {
        true
    }
    fn ui_state(&self) -> Result<Value> {
        let (tx, rx) = mpsc::channel();
        ensure!(!self.1.remote, "the tool is not available");
        self.send(Job::UiState(tx))?;
        Ok(rx.recv()?)
    }
    fn call(&self, name: &'static str, op: Operation) -> Result<Value> {
        ensure!(self.1.allows(name), "the tool is not available");
        if [
            "list_engines",
            "compare_engines",
            "list_profiles",
            "get_profile",
            "explain_setting",
            "gcode_stats",
            "printer_status",
            "get_overrides",
            "list_faces",
            "render_view",
            "render_layers",
            "pick",
        ]
        .contains(&name)
        {
            let (tx, rx) = mpsc::channel();
            self.send(Job::Snapshot(tx))?;
            let mut snapshot = rx.recv()??;
            return op(&mut snapshot);
        }
        let (tx, rx) = mpsc::channel();
        self.send(if BACKGROUND_TOOLS.contains(&name) {
            Job::Background(name, op, tx)
        } else {
            Job::Call(name, op, tx)
        })?;
        wait(rx)
    }
    /// На UI-потоці лише знімок (меші спільні через `Arc`); сітка й рендер — у потоці HTTP.
    fn render_plate(&self, args: RenderArgs) -> Result<(Vec<u8>, Value)> {
        args.size_px()?;
        let (tx, rx) = mpsc::channel();
        self.send(Job::Render(tx))?;
        let input = rx.recv().map_err(|_| anyhow::anyhow!("Slicenv stopped its server for AI: the user can turn it on in Settings → “Claude and MCP”"))??;
        render_image(input, args)
    }
    fn slice(&self, mut args: SliceArgs, cancellation: slicer::SliceCancellation) -> Result<Value> {
        // Версії рушіїв питають у них самих, тож тут, а не на UI-потоці. Названий активний — це нарізка вікна.
        if let Some(id) = &args.engine {
            let (tx, rx) = mpsc::channel();
            self.send(Job::Snapshot(tx))?;
            if rx.recv()??.other_engine(id)?.is_none() {
                args.engine = None;
            }
        }
        let (tx, rx) = mpsc::channel();
        self.send(Job::Slice(args, cancellation.clone(), tx))?;
        crate::mcp_slice::wait(rx, &cancellation)
    }
    fn prepare_slice(&self, args: SliceArgs) -> Result<SliceJob> {
        let (tx, rx) = mpsc::channel();
        self.send(Job::Snapshot(tx))?;
        rx.recv()??.prepare_slice(args)
    }
}
#[derive(Default)]
pub struct State {
    pub server: Option<mcp::http::HttpServer>,
    pub task: Option<gpui::Task<()>>,
    pub token: String,
    pub error: Option<String>,
    /// Помилка саме в порту: допоможе «Узяти вільний порт».
    pub port_error: bool,
    /// Порт, який уже могли записати собі інші програми.
    known_port: Option<u16>,
    /// Порт змінився, а команду підключення відтоді не копіювали.
    pub reconnect: bool,
    /// Виклики чату claude.ai, які передає фоновий хост (`crate::background`).
    pub chat: Option<gpui::Task<()>>,
}
impl Workspace {
    pub(crate) fn restart_mcp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Drop the receiver too: queued callers receive an error on shutdown.
        self.mcp.server = None;
        self.mcp.task = None;
        self.mcp.error = None;
        self.mcp.port_error = false;
        let path = crate::preferences::Preferences::path().with_file_name("mcp-token");
        match mcp::http::token(&path, false) {
            Ok(token) => self.mcp.token = token,
            Err(err) => {
                self.mcp.error = Some(crate::i18n::tr_rendered(&err.to_string()));
                cx.notify();
                return;
            }
        }
        if !self.preferences.mcp_enabled {
            cx.notify();
            return;
        }
        let (tx, rx) = async_channel::bounded(32);
        let access = Access { edit: self.preferences.mcp_allow_edit, remote: false };
        match mcp::http::start(
            self.preferences.mcp_port,
            self.mcp.token.clone(),
            self.preferences.mcp_allow_edit,
            Arc::new(Bridge(tx, access)),
        ) {
            Ok(server) => {
                let before = self.mcp.known_port.replace(server.port);
                self.mcp.reconnect |= before.is_some_and(|port| port != server.port);
                self.mcp.server = Some(server);
            }
            Err(err) => {
                self.mcp.port_error = err.is::<mcp::http::PortError>();
                self.mcp.error = Some(crate::i18n::tr_rendered(&err.to_string()));
                cx.notify();
                return;
            }
        }
        self.mcp.task = Some(Self::serve_mcp(rx, window, cx));
        cx.notify();
    }

    /// Зберігає вибраний людиною порт (0 — випадковий) і перезапускає сервер.
    pub(crate) fn set_mcp_port(&mut self, port: u16, window: &mut Window, cx: &mut Context<Self>) {
        let old = self.preferences.mcp_port;
        if self.mcp.known_port.is_none() && old != 0 {
            self.mcp.known_port = Some(old);
        }
        self.preferences.mcp_port = port;
        self.save_preferences(cx);
        self.restart_mcp(window, cx);
    }

    /// Виконує запити мосту на UI-потоці, доки живий відправник.
    pub(crate) fn serve_mcp(
        rx: async_channel::Receiver<Request>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            while let Ok((access, job)) = rx.recv().await {
                if access.remote {
                    let tool = job.tool();
                    let _ = this.update(cx, |ws, cx| {
                        ws.relay_used(cx);
                        ws.claude_called(tool, cx);
                    });
                }
                if this
                    .update_in(cx, |ws, window, cx| match job {
                        Job::Call(name, op, reply) => {
                            let _ = reply.send(ws.mcp_call(name, op, access, window, cx));
                        }
                        Job::Background(name, op, reply) => ws.mcp_background(name, op, access, reply, cx),
                        Job::Slice(args, cancellation, reply) => {
                            ws.mcp_slice(args, cancellation, access, reply, cx)
                        }
                        Job::Snapshot(reply) => {
                            let _ = reply.send(ws.mcp_snapshot(access));
                        }
                        Job::Render(reply) => {
                            let input = ws.mcp_snapshot(access).map(|session| {
                                let (lo, hi) = ws.bed_bounds();
                                RenderInput {
                                    session,
                                    bed: (lo.map(|v| v as f32), hi.map(|v| v as f32)),
                                    color: ws.model_color(),
                                }
                            });
                            let _ = reply.send(input);
                        }
                        Job::UiState(reply) => {
                            let _ = reply.send(ws.ui_state(cx));
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
    }
    pub(crate) fn mcp_snapshot(&self, access: Access) -> Result<Session> {
        let session = match self.project.clone() {
            Some(project) => Session::from_project(
                project,
                self.path.clone().unwrap_or_default(),
                self.edited,
                access.edit,
            ),
            None => Session::new(access.edit),
        };
        Ok(self.mcp_settings(session).with_sliced(self.sliced_plates()))
    }

    /// Схема, профілі й правки вікна: агент бачить і нарізає те саме, що людина.
    fn mcp_settings(&self, mut session: Session) -> Session {
        if let (Some(store), Some(engine)) = (
            self.presets.clone(),
            self.engine.clone().filter(|_| !self.engine_loading),
        ) {
            let my_filaments = self.preferences.my_filaments.clone();
            let current = self.selection.clone();
            session = session.with_presets(Some(engine), store.clone()).with_machine_defaults(Box::new(
                move |machine| crate::workspace::machine_selection(&store, &my_filaments, machine, &current),
            ));
        }
        let selection = self.presets.is_some().then(|| self.selection.clone());
        session.with_settings(self.settings_schema, selection, self.preset_overrides())
    }

    /// Правки агента поверх профілів — у редактори «Налаштувань», як ручні.
    pub(crate) fn apply_mcp_overrides(&mut self, overrides: slicer::Overrides, cx: &mut Context<Self>) -> Result<()> {
        if overrides == self.preset_overrides() {
            return Ok(());
        }
        for (editor, values) in [
            (&mut self.machine_editor, overrides.machine),
            (&mut self.process_editor, overrides.process),
            (&mut self.filament_editor, overrides.filament),
        ] {
            let Some(editor) = editor.as_mut() else {
                ensure!(values.is_empty(), "profiles are still loading: retry in a few seconds");
                continue;
            };
            if editor.overrides() == values {
                continue;
            }
            editor.preset.reset_all();
            for (key, value) in values {
                editor.preset.set(&key, value).map_err(|e| anyhow::anyhow!("{e}"))?;
            }
            editor.clear_controls();
        }
        self.edited = true;
        self.cancel_slice();
        // `filament_colour` через `set_overrides` фарбує модель так само, як вибір у панелі.
        self.sync_model_color();
        cx.notify();
        Ok(())
    }
    /// Вибір профілів агентом — та сама дія, що вибір людини в панелі «Друк», але принтером
    /// нових проєктів наступного запуску він не стає: там його вже ніщо не пояснило б.
    fn apply_mcp_selection(&mut self, selection: slicer::Selection, cx: &mut Context<Self>) {
        if selection == self.selection {
            return;
        }
        self.set_selection(selection, cx);
    }

    /// Після видалення копії номери наступних зсуваються: вибір не має перескочити на сусідню.
    fn drop_shifted_selection(&mut self, after: &project::Project) {
        let Some(before) = &self.project else { return };
        let count = |p: &project::Project, id| p.object(id).map_or(0, |o| o.instances.len());
        let kept = |k: &project::InstanceRef| count(after, k.object) >= count(before, k.object);
        self.selected = self.selected.filter(kept);
        self.selected_instances.retain(kept);
    }

    /// Чи можна зараз виконати інструмент `name` (для редагувальних — без жестів у сцені).
    fn mcp_check(&self, name: &str, access: Access) -> Result<bool> {
        let edit = access.check(name)?;
        ensure!(
            !edit
                || (!self.jobs.is_running(JobKind::Open)
                    && self.scrub.is_none()
                    && self.gizmo_drag.is_none()
                    && self.live_drag.is_none()),
            "the user is in the middle of an action in the Slicenv window: repeat the call when it is finished"
        );
        Ok(edit)
    }

    /// Важке редагування: знімок → `op` у фоні → застосування, якщо документ не змінився.
    /// Клон на UI-потоці один (меші спільні через `Arc`); порівняння «до/після» — у фоні.
    fn mcp_background(
        &mut self,
        name: &'static str,
        op: Operation,
        access: Access,
        reply: mpsc::Sender<Result<Value>>,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = self.mcp_check(name, access) {
            let _ = reply.send(Err(err));
            return;
        }
        let mut session = match self.mcp_snapshot(access) {
            Ok(session) => session,
            Err(err) => {
                let _ = reply.send(Err(err));
                return;
            }
        };
        // Без відкритого проєкту `add_model` створює новий.
        let created = self.project.is_none();
        let target = self.job_target().geometry().idle_scene();
        self.spawn_job(
            JobKind::McpEdit,
            target,
            move || {
                let before = session.project().cloned();
                let value = op(&mut session)?;
                let Some((after, _, dirty)) = session.into_project() else {
                    bail!("no project is open");
                };
                let changed = (before.as_ref() != Some(&after)).then_some(after);
                anyhow::Ok((value, changed, dirty))
            },
            move |this, result, window, cx| {
                let state = this.chat_state();
                let out = result.and_then(|(value, changed, dirty)| {
                    if let Some(project) = changed.as_ref().filter(|_| created) {
                        this.install_untitled(project.clone(), cx)?;
                        this.origin.chat = access.remote;
                    } else if let Some(project) = changed {
                        this.checkpoint("Редагування AI-агентом");
                        this.drop_shifted_selection(&project);
                        this.project = Some(project);
                        this.project_changed(window, cx);
                    }
                    this.edited = dirty;
                    Ok(value)
                });
                this.track_chat(&state);
                let _ = reply.send(out);
            },
            cx,
        );
    }

    /// Виконує інструмент і записує, що він змінив у налаштуваннях друку, — і після помилки теж.
    fn mcp_call(
        &mut self,
        name: &str,
        op: Operation,
        access: Access,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value> {
        // `open_project` і `new_project` показують інший документ: порівнювати нема з чим.
        let tracked = mcp::session::EDIT_TOOLS.contains(&name) && name != "new_project";
        let before = tracked.then(|| self.chat_state());
        let result = self.mcp_apply(name, op, access, window, cx);
        if let Some(before) = before {
            self.track_chat(&before);
        }
        result
    }

    fn mcp_apply(
        &mut self,
        name: &str,
        op: Operation,
        access: Access,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value> {
        let edit = self.mcp_check(name, access)?;
        if name == "undo" || name == "redo" {
            ensure!(
                self.modal.is_none() && self.page == crate::workspace::Page::Prepare,
                "this works only on the Prepare page with no dialog open: the user has to close the dialog or open Prepare"
            );
            let redo = name == "redo";
            let label = if redo {
                self.history.redo_label()
            } else {
                self.history.undo_label()
            }
            .map(str::to_owned);
            let Some(label) = label else {
                bail!("nothing to {name}");
            };
            self.restore_history(redo, window, cx);
            return Ok(serde_json::json!({"applied": name, "label": mcp::english::text(&label)}));
        }
        if name == "new_project" {
            return self.mcp_new_project(access, cx);
        }
        let mut session = if name == "open_project" {
            Session::new(true)
        } else {
            self.mcp_snapshot(access)?
        };
        if name == "save_project"
            && let Some(mut project) = self.project.clone()
        {
            project.config = self.effective_project_config();
            project.note = self.chat_note();
            session = Session::from_project(
                project,
                self.path.clone().unwrap_or_default(),
                self.edited,
                access.edit,
            );
        }
        if name == "set_overrides" || name == "select_profiles" {
            ensure!(
                self.presets.is_some() && !self.engine_loading,
                "profiles are still loading: retry in a few seconds"
            );
        }
        let mut result = op(&mut session)?;
        let overrides = (name == "set_overrides").then(|| session.preset_overrides().clone());
        let selection = (name == "select_profiles").then(|| session.selection().cloned()).flatten();
        if edit && let Some((project, path, dirty)) = session.into_project() {
            if name == "open_project" {
                let plates = crate::objects::plates_of(&project)?;
                self.install_open_project(Some(project), plates, path, cx);
                return Ok(result);
            }
            if self.project.as_ref() != Some(&project) {
                self.checkpoint("Редагування AI-агентом");
                self.drop_shifted_selection(&project);
                self.project = Some(project);
                self.project_changed(window, cx);
            }
            if name == "save_project" {
                self.model_name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
                    .into();
                // Агент зберіг в інше місце — людина цей шлях не підтверджувала.
                if self.save_target.as_ref() != Some(&path) {
                    self.save_target = None;
                }
                self.path = Some(path);
                // Файл тепер на диску, навіть якщо проєкт був «Без назви».
                self.untitled = false;
                self.drop_draft();
            }
            self.edited = dirty;
            cx.notify();
        }
        if let Some(overrides) = overrides {
            self.apply_mcp_overrides(overrides, cx)?;
        }
        if let Some(selection) = selection {
            self.apply_mcp_selection(selection, cx);
            // Тип столу, якого новий принтер не має, вікно замінило.
            result["selected"]["bed_type"] = serde_json::json!(self.selection.bed_type);
        }
        if name == "project_summary" {
            result["can_undo"] = serde_json::json!(self.history.undo_label().map(mcp::english::text));
            result["can_redo"] = serde_json::json!(self.history.redo_label().map(mcp::english::text));
            // Зведення нарізок — ті самі числа, що в «Усіх пластинах» Перегляду:
            // філамент по слотах, час кожної пластини і ненарізані. Розбір G-code
            // фоновий: `filament_pending` каже агенту перепитати пізніше.
            self.ensure_plate_stats(cx);
            result["slicing"] = self.slicing_summary_value();
        }
        Ok(result)
    }

    /// Порожній проєкт у новій вкладці, як Ctrl+N; відкритий лишається у своїй. Порожній «Без назви»
    /// береться той самий, щоб повторні виклики не плодили вкладок.
    fn mcp_new_project(&mut self, access: Access, cx: &mut Context<Self>) -> Result<Value> {
        let empty = self.untitled && self.project.as_ref().is_some_and(|p| p.objects.is_empty());
        if !empty {
            ensure!(self.can_leave_document(cx), "the open project is being sliced: wait for it to finish");
            let mut project = project::Project::default();
            project.add_plate("")?;
            self.install_untitled(project, cx)?;
            self.origin.chat = access.remote;
        }
        self.mcp_snapshot(access)?.project_summary()
    }

    /// Розділ `slicing` для `project_summary` (застосунок; stdio-сесія проєкт лише
    /// читає з диску, нарізок у неї нема).
    fn slicing_summary_value(&self) -> Value {
        let summary = self.project_summary();
        serde_json::json!({
            "plates": summary.plates.iter().map(|p| serde_json::json!({
                "plate": p.plate,
                "time_s": p.time_s,
                "filament_g": p.total_g(),
            })).collect::<Vec<_>>(),
            "time_s": summary.time_s,
            "tools": summary.tools.iter().map(|t| serde_json::json!({
                "slot": t.tool, "m": t.m, "g": t.g, "cost": t.cost,
            })).collect::<Vec<_>>(),
            "cost": summary.cost(),
            "filament_pending": summary.filament_pending,
            "unsliced": summary.unsliced,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Міст віддаленого клієнта сам відкидає все, чого немає в його переліку.
    #[test]
    fn the_remote_bridge_checks_every_tool() {
        let (tx, rx) = async_channel::bounded(1);
        // Вікна немає: дозволений виклик дістає іншу помилку, а не чекає відповіді вічно.
        rx.close();
        let remote = |edit| Bridge(tx.clone(), Access { edit, remote: true });
        let answer = |edit, name| remote(edit).call(name, Box::new(|_| Ok(Value::Null))).unwrap_err().to_string();
        for name in ["open_project", "save_project", "gcode_stats", "compare_engines", "printer_status", "майбутній"] {
            assert_eq!(answer(true, name), "the tool is not available", "{name}");
        }
        // Перелік навмисно не з `allows`: саме її тут перевіряють.
        const EDIT: [&str; 19] = [
            "add_model", "arrange_plate", "create_upload", "delete_objects", "delete_plate", "duplicate_object",
            "lay_on_face", "move_to_plate", "new_project", "orient_plate", "redo", "rename_object", "replace_model",
            "select_profiles", "set_layer_ranges", "set_overrides", "transform_object", "undo", "update_plates",
        ];
        for name in EDIT {
            assert_eq!(answer(false, name), "the tool is not available", "{name}");
            assert_eq!(answer(true, name), "Slicenv stopped its server for AI: the user can turn it on in Settings → “Claude and MCP”", "{name}");
        }
        assert_eq!(remote(true).ui_state().unwrap_err().to_string(), "the tool is not available");
        assert_eq!(answer(false, "pick"), "Slicenv stopped its server for AI: the user can turn it on in Settings → “Claude and MCP”");
        assert!(Access { edit: false, remote: false }.allows("printer_status"));
    }
}
