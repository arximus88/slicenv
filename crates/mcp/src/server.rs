//! Обгортка `rmcp`: кожен інструмент — один рядок над методом [`Session`].

use std::sync::{Arc, Mutex};

use anyhow::{Result, bail};
use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    RoleServer,
    model::{
        CallToolResult, Implementation, ProgressNotificationParam, ServerCapabilities,
        ServerConfig,
    },
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use serde_json::Value;

use crate::session::*;

#[derive(Clone)]
pub struct Server {
    host: Arc<dyn crate::host::Host>,
    pub(crate) tool_router: ToolRouter<Self>,
}

/// Як часто `slice_plate` перевіряє лог рушія для `notifications/progress`.
pub(crate) const PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

/// Прогрес нарізки для `notifications/progress`: відсоток і етап з логу рушія (`--debug 4`).
/// Значення за протоколом мусить зростати, тож новий етап без нового відсотка додає 0.01,
/// а сумісний режим, що починає рушій спочатку, не повертає відсоток назад.
#[derive(Default)]
pub(crate) struct SliceProgress {
    sent: Option<(f64, String)>,
}

impl SliceProgress {
    pub(crate) fn next(&mut self, cancellation: &slicer::SliceCancellation) -> Option<(f64, String)> {
        let message = match (cancellation.stage(), cancellation.layer()) {
            (Some(stage), Some(layer)) => format!("{stage}: layer {layer}"),
            (Some(stage), None) => stage,
            (None, _) => "starting the engine".into(),
        };
        let percent = f64::from(cancellation.progress().unwrap_or(0));
        let value = match &self.sent {
            None => percent,
            Some((last, _)) if percent > *last => percent,
            Some((last, text)) if *text != message && *last < 99.9 => r2(last + 0.01),
            Some(_) => return None,
        };
        self.sent = Some((value, message.clone()));
        Some((value, message))
    }
}

struct CancelOnDrop(slicer::SliceCancellation);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        // Нарізка вже завершилась — скасування нічого не зупиняє.
        self.0.cancel();
    }
}

fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Помилка інструмента — це результат із `isError`, а не збій протоколу: агент її бачить і виправляє.
fn reply(result: Result<Value>) -> CallToolResult {
    match result {
        Ok(value) => CallToolResult::structured(value),
        Err(err) => {
            CallToolResult::error(vec![rmcp::model::ContentBlock::text(crate::english::error(&err))])
        }
    }
}

/// Зображення з `image_base64` окремим блоком, решта полів — JSON.
fn image_reply(result: Result<Value>) -> CallToolResult {
    match result {
        Ok(mut value) => {
            let image = value
                .as_object()
                .and_then(|o| o.get("image_base64"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if let Some(o) = value.as_object_mut() {
                o.remove("image_base64");
            }
            if image.is_empty() {
                return reply(Err(anyhow::anyhow!("the renderer returned no image: try again")));
            }
            let mut out = CallToolResult::success(vec![
                rmcp::model::ContentBlock::image(image, "image/png"),
                rmcp::model::ContentBlock::text(value.to_string()),
            ]);
            out.structured_content = Some(value);
            out
        }
        Err(err) => reply(Err(err)),
    }
}

/// Спільна петля довгих нарізок (`slice_plate`, `compare_engines`): прогрес із логу
/// рушія кожні 250 мс, зупинка процесів на `notifications/cancelled` і на обриві
/// обробника (обрив HTTP-сесії, зупинка сервера).
async fn long_slice<T>(
    cancellation: slicer::SliceCancellation,
    mut job: tokio::task::JoinHandle<Result<T>>,
    context: RequestContext<RoleServer>,
) -> Result<T> {
    // Нарізка вже завершилась — скасування нічого не зупиняє.
    let _guard = CancelOnDrop(cancellation.clone());
    let progress_token = context.meta.get_progress_token();
    let mut progress = SliceProgress::default();
    let mut tick = tokio::time::interval(PROGRESS_INTERVAL);
    let mut cancelled = false;
    let result = loop {
        tokio::select! {
            result = &mut job => break result,
            // Рушій зупиняється одразу (kill за PID дочірнього процесу); відповідь — коли
            // робочий потік побачить скасування.
            _ = context.ct.cancelled(), if !cancelled => {
                cancelled = true;
                cancellation.cancel();
            }
            _ = tick.tick(), if progress_token.is_some() && !cancelled => {
                if let Some((value, message)) = progress.next(&cancellation) {
                    let param = ProgressNotificationParam::new(
                        progress_token.clone().expect("перевірено вище"),
                        value,
                    )
                    .with_total(100.0)
                    .with_message(message);
                    let _ = context.peer.notify_progress(param).await;
                }
            }
        }
    };
    if cancelled {
        bail!("slicing cancelled by the client (notifications/cancelled): the engine process was stopped, there is no result");
    }
    result.map_err(|e| anyhow::anyhow!("tool failure: {e}"))?
}

impl Server {
    /// Без `allow_edit` інструментів зміни немає в `tools/list`, а сесія відхиляє їх і напряму.
    pub fn new(allow_edit: bool) -> Self {
        Self::with_host(allow_edit, Arc::new(Mutex::new(Session::new(allow_edit))))
    }

    pub fn with_host(allow_edit: bool, host: Arc<dyn crate::host::Host>) -> Self {
        let mut tool_router = Self::tool_router();
        if !allow_edit {
            for name in EDIT_TOOLS {
                tool_router.remove_route(name);
            }
            if host.open_is_edit() {
                tool_router.remove_route("open_project");
            }
        }
        if !host.has_ui() {
            tool_router.remove_route("ui_state");
        }
        Self { host, tool_router }
    }

    /// Виконує синхронний інструмент поза асинхронним виконавцем.
    async fn run(
        &self,
        name: &'static str,
        f: impl FnOnce(&mut Session) -> Result<Value> + Send + 'static,
    ) -> CallToolResult {
        let host = self.host.clone();
        reply(
            tokio::task::spawn_blocking(move || host.call(name, Box::new(f)))
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("tool failure: {e}"))),
        )
    }
}

#[tool_router]
impl Server {
    /// Open a .3mf or .stl project; returns the same data as project_summary. Resets undo history.
    #[tool(annotations(destructive_hint = false))]
    async fn open_project(&self, Parameters(a): Parameters<OpenArgs>) -> CallToolResult {
        self.run("open_project", move |s| s.open_project(a)).await
    }

    /// Start an empty project with one plate and the current profiles; returns the same data as
    /// project_summary. The app opens it in a new tab: the project the person had open stays in its
    /// own tab, unchanged. Use it before add_model when the open project is about something else;
    /// add_model alone creates a project when none is open. An open empty project is reused.
    #[tool(annotations(destructive_hint = false))]
    async fn new_project(&self) -> CallToolResult {
        self.run("new_project", |s| s.new_project()).await
    }

    /// Plates (name, lock, bed type), objects, sizes (mm), transforms and height ranges of the open
    /// project, plus profile names saved in the file (`profiles`) and selected now (`selected_profiles`)
    /// and `settings_check`: obviously wrong setting combinations (severity, message, suggested fix).
    #[tool(annotations(read_only_hint = true))]
    async fn project_summary(&self) -> CallToolResult {
        self.run("project_summary", |s| s.project_summary()).await
    }

    /// List preset names of a kind (machine/process/filament) compatible with a printer.
    #[tool(annotations(read_only_hint = true))]
    async fn list_profiles(&self, Parameters(a): Parameters<ListProfilesArgs>) -> CallToolResult {
        self.run("list_profiles", move |s| s.list_profiles(a)).await
    }

    /// Fully flattened preset (inherits resolved). Filter with `keys` / `contains` to keep output small.
    #[tool(annotations(read_only_hint = true))]
    async fn get_profile(&self, Parameters(a): Parameters<GetProfileArgs>) -> CallToolResult {
        self.run("get_profile", move |s| s.get_profile(a)).await
    }

    /// Explain a slicer setting key: label, description (en/uk), type, range, default, enum values, docs URL.
    #[tool(annotations(read_only_hint = true))]
    async fn explain_setting(&self, Parameters(a): Parameters<ExplainArgs>) -> CallToolResult {
        self.run("explain_setting", move |s| s.explain_setting(a))
            .await
    }

    /// Statistics of a .gcode / .gcode.3mf: layers, time, filament, bounds, extrusion length per role.
    #[tool(annotations(read_only_hint = true))]
    async fn gcode_stats(&self, Parameters(a): Parameters<GcodeArgs>) -> CallToolResult {
        self.run("gcode_stats", move |s| s.gcode_stats(a)).await
    }

    /// Installed slicing engines: managed and system Bambu Studio / OrcaSlicer versions and Slicenv's own
    /// Rattle and Blood. `id` goes to `engine` of slice_plate and render_layers and to compare_engines;
    /// `active` is the engine selected in Slicenv, used when no engine is passed.
    #[tool(annotations(read_only_hint = true))]
    async fn list_engines(&self) -> CallToolResult {
        self.run("list_engines", |s| s.list_engines()).await
    }

    /// Slice one plate of the current (even unsaved) project with the engine selected in Slicenv, or with
    /// another installed one: `engine`, an id from list_engines. To compare engines, slice the plate with
    /// each of them; the selected engine and the settings stay as they are. An engine without the
    /// selected profiles is an error; settings that it does not have are listed in `warnings`.
    /// Writes only to the app cache; takes seconds to minutes. Returns time, filament, layers, warnings.
    /// Pass a progressToken to get notifications/progress (percent + engine stage); a
    /// notifications/cancelled stops the engine process.
    #[tool(annotations(read_only_hint = true))]
    async fn slice_plate(
        &self,
        Parameters(a): Parameters<SliceArgs>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let host = self.host.clone();
        let cancellation = slicer::SliceCancellation::default();
        let token = cancellation.clone();
        let job = tokio::task::spawn_blocking(move || host.slice(a, token));
        reply(long_slice(cancellation, job, context).await)
    }

    /// Slice one model with 2–N installed engines (ids from list_engines, one after another)
    /// and compare. Without `path` it is a plate of the open project, even unsaved. Result: per-engine metrics (time, filament mm/g incl. per-slot, layers,
    /// filament changes), relative deltas vs the first engine and a structured CONFIG_BLOCK
    /// diff (paths, dates, versions and identifiers filtered out as noise). One engine's
    /// failure is a row with an error, not a failed run. `align`: asis (default) — each
    /// engine's own profile defaults; aligned — keys present in both engines forced to the
    /// first engine's values (unaligned keys listed with reasons). Writes only to the app
    /// cache; the engines run with `--arrange 0 --orient 0`. Pass a progressToken for
    /// progress; notifications/cancelled stops the whole run.
    #[tool(annotations(read_only_hint = true))]
    async fn compare_engines(
        &self,
        Parameters(a): Parameters<CompareEnginesArgs>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let host = self.host.clone();
        let cancellation = slicer::SliceCancellation::default();
        let token = cancellation.clone();
        let job = tokio::task::spawn_blocking(move || {
            if a.path.is_some() {
                return crate::session::compare_engines(a, &token);
            }
            // Хост лише готує порівняння: рушії працюють поза блокуванням сесії.
            let (tx, rx) = std::sync::mpsc::channel();
            host.call("compare_engines", Box::new(move |s| {
                let _ = tx.send(s.prepare_compare(a)?);
                Ok(Value::Null)
            }))?;
            rx.recv()?.run(&token)
        });
        reply(long_slice(cancellation, job, context).await)
    }

    /// Read-only snapshot of a Bambu printer via the cloud (needs a Bambu Studio login on this machine).
    #[tool(annotations(read_only_hint = true, open_world_hint = true))]
    async fn printer_status(&self, Parameters(a): Parameters<PrinterArgs>) -> CallToolResult {
        self.run("printer_status", move |s| s.printer_status(a))
            .await
    }

    /// Add a model (STL, 3MF or OBJ) to a plate of the open project, or to a new project when none
    /// is open. Pass exactly one of `path`, `url` (public https) or `data_base64` (file content).
    /// Existing objects stay put; new ones go into free space. `count` adds copies;
    /// `overflow: true` continues on further plates. A 3MF brings its objects, not its printer
    /// profiles (use open_project for those). Undoable.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = true))]
    async fn add_model(&self, Parameters(a): Parameters<AddModelArgs>) -> CallToolResult {
        let host = self.host.clone();
        reply(
            tokio::task::spawn_blocking(move || {
                let model = a.read()?;
                host.call("add_model", Box::new(move |s| s.add_model(model, a)))
            })
            .await
            .unwrap_or_else(|e| Err(anyhow::anyhow!("tool failure: {e}"))),
        )
    }

    /// Replace objects of the open project with a new version of the model (STL, 3MF or OBJ), in
    /// place: position, rotation, scale, setting overrides, layer ranges and filament stay. Meant for a
    /// changed design, where add_model would add a second copy. Pass exactly one of `path`, `url` (public https)
    /// or `data_base64`. Objects in the file match project objects by exact name (when there is one of
    /// each, they always match); for empty, repeated or changed names pass `mapping`. Objects new to the
    /// project are added in free space; objects absent from the file are kept and listed in `missing`.
    /// A height range that covered the old object to its top is extended to the new height.
    /// Settings in the file that differ are not applied but listed. `warnings` names lost painting,
    /// layer ranges below the new height, overlaps with neighbours. All or nothing; one undo step.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = true))]
    async fn replace_model(&self, Parameters(a): Parameters<ReplaceModelArgs>) -> CallToolResult {
        let host = self.host.clone();
        reply(
            tokio::task::spawn_blocking(move || {
                let model = a.read()?;
                host.call("replace_model", Box::new(move |s| s.replace_model(model, a)))
            })
            .await
            .unwrap_or_else(|e| Err(anyhow::anyhow!("tool failure: {e}"))),
        )
    }

    /// Add plates, rename them, set bed type, lock/unlock and reorder — any combination in one call
    /// (applied in the order update, add, order). Objects travel with their plate. A locked plate
    /// only accepts `locked: false`, optionally with other changes. All or nothing; one undo step.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false))]
    async fn update_plates(&self, Parameters(a): Parameters<UpdatePlatesArgs>) -> CallToolResult {
        self.run("update_plates", move |s| s.update_plates(a)).await
    }

    /// Delete a plate; later plates are renumbered. A plate with objects needs `objects`: "delete"
    /// them or "move" them to `to_plate` (free space, residents stay). The last plate is replaced
    /// by an empty one. A locked plate is refused. Undoable.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false))]
    async fn delete_plate(&self, Parameters(a): Parameters<DeletePlateArgs>) -> CallToolResult {
        self.run("delete_plate", move |s| s.delete_plate(a)).await
    }

    /// Move objects or single instances to other plates in one batch, e.g. to split a project over
    /// 3 plates: `moves: [{object, plate}, …]` with `create_plates: true`. They go into free space
    /// (a single one on an empty plate is centered; may turn by 90° to fit); objects already there
    /// stay put. If anything does not fit, nothing changes and the error lists it. One undo step.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true))]
    async fn move_to_plate(&self, Parameters(a): Parameters<MoveToPlateArgs>) -> CallToolResult {
        self.run("move_to_plate", move |s| s.move_to_plate(a)).await
    }

    /// Copy an object instance into free space of its plate or of `plate`. By default the copies
    /// share the object's settings; `separate: true` makes independent objects (own id, overrides
    /// and height ranges). Fails without changes when there is no room. Undoable.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false))]
    async fn duplicate_object(&self, Parameters(a): Parameters<DuplicateArgs>) -> CallToolResult {
        self.run("duplicate_object", move |s| s.duplicate_object(a)).await
    }

    /// Delete objects (all copies) or single instances. Plates stay. All or nothing; one undo step.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false))]
    async fn delete_objects(&self, Parameters(a): Parameters<DeleteObjectsArgs>) -> CallToolResult {
        self.run("delete_objects", move |s| s.delete_objects(a)).await
    }

    /// Rename an object. replace_model finds objects by this name. Undoable.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true))]
    async fn rename_object(&self, Parameters(a): Parameters<RenameObjectArgs>) -> CallToolResult {
        self.run("rename_object", move |s| s.rename_object(a)).await
    }

    /// Replace all height ranges of an object (walls, infill, layer height… between min_z and max_z);
    /// `ranges: []` removes them. Read the current ones in project_summary `layer_ranges`. Keys and
    /// values are validated like in set_overrides; overlapping ranges are refused. The engine needs a
    /// layer height in every range, so the current one is written when `layer_height` is absent. Undoable.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true))]
    async fn set_layer_ranges(&self, Parameters(a): Parameters<SetLayerRangesArgs>) -> CallToolResult {
        self.run("set_layer_ranges", move |s| s.set_layer_ranges(a)).await
    }

    /// Select the printer, process and filament profiles used for slicing: in the app window (same
    /// as picking them in the Print panel) or for this stdio session. Only names from list_profiles
    /// compatible with the printer. A new printer brings its default process and filament. Unsaved
    /// edits of a replaced profile are not dropped silently: the call fails and lists them unless
    /// `discard_edits: true`. Not undoable; `previous` tells what to select to go back.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true))]
    async fn select_profiles(&self, Parameters(a): Parameters<SelectProfilesArgs>) -> CallToolResult {
        self.run("select_profiles", move |s| s.select_profiles(a)).await
    }

    /// Scale / rotate / translate / center / drop an object instance (applied in that order). Undoable.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false))]
    async fn transform_object(&self, Parameters(a): Parameters<TransformArgs>) -> CallToolResult {
        self.run("transform_object", move |s| s.transform_object(a))
            .await
    }

    /// Pack the objects of a plate on the printer bed. Undoable.
    #[tool(annotations(destructive_hint = false))]
    async fn arrange_plate(&self, Parameters(a): Parameters<ArrangeArgs>) -> CallToolResult {
        self.run("arrange_plate", move |s| s.arrange_plate(a)).await
    }

    /// Auto-orient every object on a plate for printing (minimal overhang, OrcaSlicer algorithm), then drop to bed. Turned objects that would overlap others or leave the bed move to a free place (`moved`; gap from `spacing_mm`/`preset` as in arrange_plate); otherwise positions stay. `unplaced` + `warning`: no room, those still overlap or stick out. Undoable.
    #[tool(annotations(destructive_hint = false))]
    async fn orient_plate(&self, Parameters(a): Parameters<ArrangeArgs>) -> CallToolResult {
        self.run("orient_plate", move |s| s.orient_plate(a)).await
    }

    /// Flat faces of an object's convex hull it can rest on, largest first: index, outward
    /// normal (plate coordinates), area, center, on_bed. Indices are for the current orientation.
    #[tool(annotations(read_only_hint = true))]
    async fn list_faces(&self, Parameters(a): Parameters<FacesArgs>) -> CallToolResult {
        self.run("list_faces", move |s| s.list_faces(a)).await
    }

    /// Lay an object instance on the bed by a face: `face` index from list_faces, or `normal`
    /// (outward normal of the face to put down, plate coordinates; [0,0,1] flips it upside down).
    /// Rotates around the bounding box center, then drops to the bed. Undoable.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false))]
    async fn lay_on_face(&self, Parameters(a): Parameters<LayOnFaceArgs>) -> CallToolResult {
        self.run("lay_on_face", move |s| s.lay_on_face(a)).await
    }

    /// Current setting overrides: on top of the selected profiles (process/filament/machine),
    /// per object and per plate. Filter with `scope` (+ `object` / `plate`).
    #[tool(annotations(read_only_hint = true))]
    async fn get_overrides(&self, Parameters(a): Parameters<GetOverridesArgs>) -> CallToolResult {
        self.run("get_overrides", move |s| s.get_overrides(a)).await
    }

    /// Change or reset setting overrides used by slice_plate. scope: process/filament/machine
    /// (on top of the selected profiles, like edits in the app Settings; not undoable), object
    /// (one object's settings in the 3MF) or plate (curr_bed_type, print_sequence);
    /// object/plate are undoable. Keys and values are validated against the slicer schema;
    /// `null` resets a key, `clear: true` resets the whole scope first.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true))]
    async fn set_overrides(&self, Parameters(a): Parameters<SetOverridesArgs>) -> CallToolResult {
        self.run("set_overrides", move |s| s.set_overrides(a)).await
    }

    /// Undo the last project change in the host history.
    #[tool(annotations(destructive_hint = false))]
    async fn undo(&self) -> CallToolResult {
        self.run("undo", |s| s.undo()).await
    }

    /// Redo the change that was undone.
    #[tool(annotations(destructive_hint = false))]
    async fn redo(&self) -> CallToolResult {
        self.run("redo", |s| s.redo()).await
    }

    /// Read-only snapshot of the desktop app UI: page, camera, viewport rect, selection and its
    /// bounds, preview sliders, preferences. Same JSON as SLICENV_UI_TRACE. Desktop host only.
    #[tool(annotations(read_only_hint = true))]
    async fn ui_state(&self) -> CallToolResult {
        let host = self.host.clone();
        reply(
            tokio::task::spawn_blocking(move || host.ui_state())
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("tool failure: {e}"))),
        )
    }

    /// PNG snapshot of a plate with the bed, so the agent can see the layout (image content plus
    /// a JSON description of the frame and the plate objects). `view`: iso (default) or top.
    /// Desktop app only: slicenv-mcp (stdio) has no renderer and returns an error.
    #[tool(annotations(read_only_hint = true))]
    async fn render_plate(&self, Parameters(a): Parameters<RenderArgs>) -> CallToolResult {
        let host = self.host.clone();
        let result = tokio::task::spawn_blocking(move || host.render_plate(a))
            .await
            .unwrap_or_else(|e| Err(anyhow::anyhow!("tool failure: {e}")));
        match result {
            Ok((png, meta)) => {
                use base64::Engine as _;
                let data = base64::engine::general_purpose::STANDARD.encode(png);
                let mut out = CallToolResult::success(vec![
                    rmcp::model::ContentBlock::image(data, "image/png"),
                    rmcp::model::ContentBlock::text(meta.to_string()),
                ]);
                out.structured_content = Some(meta);
                out
            }
            Err(err) => reply(Err(err)),
        }
    }

    /// CPU-rendered PNG of a plate view, no GPU and no running app needed (works in slicenv-mcp
    /// stdio and over HTTP alike). Orthographic camera: iso/top/front/left/right or
    /// azimuth_deg/elevation_deg, bed grid included. Returns image content plus JSON:
    /// camera (rebuilds the ray of any pixel), bed, objects with filament colors, triangle
    /// count and render time. `path` renders a .3mf/.stl read-only without touching the
    /// open project.
    #[tool(annotations(read_only_hint = true))]
    async fn render_view(&self, Parameters(a): Parameters<RenderViewArgs>) -> CallToolResult {
        let host = self.host.clone();
        let result = tokio::task::spawn_blocking(move || {
            host.call("render_view", Box::new(move |s| s.render_view(a)))
        })
        .await
        .unwrap_or_else(|e| Err(anyhow::anyhow!("tool failure: {e}")));
        image_reply(result)
    }

    /// Picture of the sliced layers of a plate with real line widths, so gaps between parts are true.
    /// Needs a current slice_plate result; after any change slice again. `view: top` (default) shows one
    /// layer (`layer` number or `z_mm`, first layer by default) or `layer_from`…`layer` stacked; iso/front/left/right
    /// show the print up to `layer`. Narrow the frame with `object` (id) or `region` [x0, y0, x1, y1] in mm to
    /// see small gaps: `mm_per_px` tells what is visible; side views are cut by the region. `engine` shows the
    /// slice made by that engine, `engine_id` in the answer tells whose slice it is. JSON: `line_types`
    /// (engine names, colors as in the app Preview, lengths, widths), layer number, z, height, frame, and
    /// `whole_plate`: on which layers there is brim, skirt, support, bridge, overhang wall, prime tower, ironing.
    #[tool(annotations(read_only_hint = true))]
    async fn render_layers(&self, Parameters(a): Parameters<RenderLayersArgs>) -> CallToolResult {
        let host = self.host.clone();
        let result = tokio::task::spawn_blocking(move || {
            host.call("render_layers", Box::new(move |s| s.render_layers(a, None)))
        })
        .await
        .unwrap_or_else(|e| Err(anyhow::anyhow!("tool failure: {e}")));
        image_reply(result)
    }

    /// What is under a pixel of a render_view frame: the same CPU rasterizer (ID buffer) and
    /// the same camera, so the answer matches the picture. Returns the object, instance, part,
    /// triangle, surface point in mm and its normal, or hit:false for empty space (with
    /// bed_point_mm when the ray crosses the bed). Pass the same frame parameters as
    /// render_view (path, plate, view/azimuth_deg/elevation_deg, size).
    #[tool(annotations(read_only_hint = true))]
    async fn pick(&self, Parameters(a): Parameters<PickArgs>) -> CallToolResult {
        self.run("pick", move |s| s.pick(a)).await
    }

    /// Save the current project to a new .3mf path (writes a file).
    #[tool(annotations(destructive_hint = true))]
    async fn save_project(&self, Parameters(a): Parameters<SaveArgs>) -> CallToolResult {
        self.run("save_project", move |s| s.save_project(a)).await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut config = ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions(
                "Slicenv slicer. Start with open_project (or add_model for a new project), then project_summary. \
                 list_engines has the installed slicing engines; slice_plate accepts one as engine. \
                 Lengths are mm, times are seconds. Edit tools exist only when the host permits editing.",
            );
        config.server_info = Implementation::new("slicenv", env!("CARGO_PKG_VERSION"));
        config
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Увесь локальний перелік разом з інструментами редагування: описи й схеми на будь-якій глибині.
    #[test]
    fn every_local_tool_is_described_in_english() {
        let tools = Server::tool_router().list_all();
        assert!(tools.iter().any(|t| t.name == "save_project") && tools.iter().any(|t| t.name == "replace_model"));
        for tool in tools {
            assert!(tool.description.as_ref().is_some_and(|d| !d.is_empty()), "{}", tool.name);
            let text = serde_json::to_string(&tool).unwrap();
            assert!(!text.contains(|c| matches!(c, '\u{400}'..='\u{52f}')), "{text}");
        }
    }
}
