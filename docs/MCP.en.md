# MCP: driving the slicer from AI agents

**English** · [Українська](MCP.md)

The `crates/mcp` crate is a [Model Context Protocol](https://modelcontextprotocol.io) server (stdio) built on the official
Rust SDK `rmcp 3.8`. Claude Code, Claude Desktop and other clients can open a 3MF, read profiles and settings,
edit the layout, slice a plate and read G-code statistics.

## Architecture

Two transports share one tool layer, `Session`, through `host::Host`:

```text
stdio → Server → Host (Mutex<Session>) → own project and History
HTTP  → Server → Host (GUI Bridge) → async_channel → GPUI Workspace
```

`Server` runs the synchronous host calls with `spawn_blocking`. The GUI bridge sends jobs over a bounded
async channel; `cx.spawn_in` picks them up on the main thread. The server thread holds no reference to the
Workspace. Tools work on a short-lived Session snapshot (meshes are Arc-shared), and successful changes
come back through `Workspace::checkpoint` and `project_changed`: meshes, Preview and the viewport update,
and Ctrl+Z and MCP undo/redo share one history.
`open_project` finishes through `install_open_project`, shared with the UI: it resets history, selection and camera and applies the new file's profiles. A failed change is not applied.
`slice_plate` takes a snapshot from the GUI, then prepares and runs slicing on a worker thread. The snapshot carries the engine, the profile directory,
the selected profiles and the window's edits: the agent slices what the person sees in the Print panel (previously, the profiles saved in the file).
`render_plate` takes only the project snapshot, the printer bed and the filament colour on the UI thread; the mesh and the offscreen render
(`viewer::plate_snapshot`, the same background renderer as thumbnails) run on the HTTP thread. The `mcp` crate does not depend
on wgpu/GPUI (CI checks `cargo tree`), so `slicenv-mcp` has no renderer and no proxy to the window: the tool is listed
in `tools/list` of both servers, but stdio returns an error advising to connect to the app over HTTP.
`render_view` and `pick` (IDEAS item 15) close this gap: a CPU rasterizer right inside the `mcp` crate
(the `render.rs` module: an orthographic camera, a z-buffer, an ID buffer), with no GPU dependencies at all —
they work the same over stdio and in the app, so the agent sees the picture and "what is under the pixel" even headless.

The native cloud plugin in the stdio process does not write to the protocol stdout: `main.rs` keeps a private
copy of fd 1 and redirects the plugin's output to `/dev/null`.

A third way in is the claude.ai chat through a relay worker: a separate, narrower tool list with its own permission ([RELAY.md](RELAY.md), Ukrainian).

When the window is closed and background mode is on, the same windowless `Session` serves the claude.ai chat
(`crates/app/src/background/host.rs`, [RELAY.md](RELAY.md#робота-у-фоні), Ukrainian); the local HTTP server closes with the window.

### Security

* HTTP listens on `127.0.0.1` only. Every request (including initialize and GET) needs `Authorization: Bearer TOKEN`.
  Any Origin other than an http(s) loopback IP / localhost gets 403; no token gets 401.
* A 256-bit random token is stored in `$XDG_CONFIG_HOME/slicenv/mcp-token` (by default `~/.config/slicenv/mcp-token`)
  with mode 0600. Regenerating it replaces the file atomically and restarts the server, closing old MCP sessions.
* HTTP and editing are off by default. In the GUI `open_project` also needs edit permission,
  because it replaces the open project; headless, it is the initial load of the server's own copy.
* **Read-only by default.** Without `--allow-edit` the editing tools are absent from `tools/list`, and `Session` rejects them even when called directly.
* Before printing and exporting, the app shows which settings the agent changed and what they were before ([RELAY.md](RELAY.md#що-змінив-чат), Ukrainian). The records
  are also kept in the saved 3MF; `slicenv-mcp` writes them too.
* There are no printer control tools. `printer_status` is read-only (Bambu Studio session → one telemetry snapshot;
  `allow_control` stays `false`). Without a saved session it returns a clear error.
* `open_project` accepts only `.3mf`/`.stl`, `gcode_stats` only `.gcode`/`.3mf`, `save_project` only `.3mf` and only an explicit path
  (the original is never overwritten silently).

## Tools

Lengths are in mm, time in seconds. A tool error is a result with `isError: true` and a message in English, not a protocol failure. Names of models, files and profiles and the `label_uk` / `description_uk` fields are returned as they are.

| Tool | Arguments | Result |
|---|---|---|
| `open_project` | `path` (`.3mf`/`.stl`) | same as `project_summary`; resets undo. `slicenv-mcp` **silently drops unsaved changes** of the open project: call `save_project` first |
| `new_project` ✎ | — | an empty project with one plate, same data as `project_summary`. The app opens it in a new tab (an empty untitled one is reused); `slicenv-mcp` replaces the open project and refuses if it has unsaved changes |
| `project_summary` | — | plates, objects (`position`, `rotation_deg`, `scale`, `bounds_min/max`, `size_mm`, `triangles`, `source_files` — the STL / OBJ / 3MF files the parts were added from), profiles in the file (`profiles`) and selected ones (`selected_profiles`), height ranges (`layer_ranges`), `unsaved_changes`, `can_undo/can_redo`, `settings_check` — remarks on the 3MF config settings (`severity`, `rule`, `key`, `message`, `fix`; same as the Remarks block in the Print dock); in the app only, `slicing` (as "All plates" in Preview): time (`time_s`) and weight (`filament_g`) of every sliced plate, totals of `time_s` and of filament per slot (`tools`: `slot`, `m`, `g`, `cost`), `unsliced` — plates without a current slice, `filament_pending` — the filament is still being computed |
| `list_profiles` | `kind`: `machine`\|`process`\|`filament`; `machine?`; `contains?` | `names` of compatible profiles (by default for the selected printer, else the project's) |
| `get_profile` | `kind`, `name`, `keys?: string[]`, `contains?` | the fully resolved profile (`inherits` expanded); filter by keys |
| `explain_setting` | `key` | label, description (en/uk), type, limits, default, enum, `documentation_url`; similar keys for a typo |
| `gcode_stats` | `path` (`.gcode`/`.gcode.3mf`) | layers, time, filament (g/m/cm³), bounds, extrusion length by role |
| `list_engines` | — | `engines: [{id, name, version, active, experimental}]` — installed engines, without paths ([below](#slicing-with-another-engine-engine)) |
| `slice_plate` | `plate`, `machine?`, `process?`, `filament?`, `engine?` | full print time (preparation included), grams of filament, layers, layer height, `warnings` (including objects that overlap, stand off the bed or do not fit it), path to the `.gcode.3mf`; in the app also `window` and `reused` ([whose slice it is](#an-agents-slice-is-the-windows-slice)); slices with the `set_overrides` edits; with a `progressToken` — `notifications/progress`, and `notifications/cancelled` stops the engine ([below](#slice_plate-progress-and-cancellation)); `engine_id` — which engine sliced |
| `compare_engines` | `path?` (`.3mf`/`.stl`; without it, the open project), `plate`, `engines: ["orca:2.4.2", "slicenv:rattle", …]` (2–N, the first is the baseline), `machine?`/`process?`/`filament?`/`bed_type?`, `align?: asis\|aligned`, `allow_newer_file?` | a metrics row per engine (total/model time, filament mm/g overall and per slot, layers, filament changes), relative deltas vs the first engine, a `CONFIG_BLOCK` diff (changed/added/removed, `noise_filtered`) and, in `aligned` mode, what was carried over and why the rest was not; one engine's failure is a row with an error ([below](#comparing-engines-compare_engines)) |
| `list_faces` | `object`, `instance?`, `limit?` (8, ≤ 50) | `{total, faces: [{face, normal, area_mm2, center, on_bed}]}` — flat faces of the convex hull (`Project::convex_hull_planes`, the "Convex hull" mode), largest first; numbers refer to the current orientation |
| `get_overrides` | `scope?`, `object?`, `plate?` | without `scope`: `{process, filament, machine, objects: [{object, name, values}], plates: [{plate, values}]}` (non-empty only); with `scope` — one scope |
| `printer_status` | `printer?` | state, progress, temperatures, layers (needs a Bambu Studio session) |
| `render_plate` | `plate`, `size?` (128–2048, 768), `view?`: `iso`\|`top` | app only: a PNG of the plate with the bed (`image` content) + JSON `{plate, size_px, view, bed_mm, objects}` (objects as in `project_summary`); `slicenv-mcp` answers with an "app only" error |
| `render_view` | `path?` (`.3mf`/`.stl`, read-only), `plate?` (1), `view?`: `iso`\\|`top`\\|`front`\\|`left`\\|`right` or `azimuth_deg?`/`elevation_deg?`, `size?` (64–1024, 768) | a PNG of the frame (`image` content) + JSON: `camera`, `bed_mm`, `objects` (with `color`), `triangles`, `render_ms`; CPU rendering, works over stdio too ([below](#cpu-rendering-render_view-and-pick)) |
| `pick` | `x`, `y` + the same frame parameters as `render_view` | what is under a pixel of the frame: `{hit, object, instance, name, part, part_index, triangle, point_mm, normal}` or `hit: false` (+ `bed_point_mm` when the ray crosses the bed) |
| `render_layers` | `plate?` (1), `layer?` \| `z_mm?`, `layer_from?`, `view?`: `top`\|`iso`\|`front`\|`left`\|`right`, `object?` \| `region?: [x0, y0, x1, y1]` mm, `size?` (64–1024, 768), `engine?` | a PNG of the layers of the current slice (`image` content) + JSON: layer, frame in mm, `mm_per_px`, `line_types`, `whole_plate` ([below](#sliced-layers-render_layers)); `engine_id` — whose slice it is |
| `ui_state` | — | app only (not `slicenv-mcp`): a snapshot of the window state — page, camera, viewport rectangle, selection and its bounds, Preview sliders, settings; the same JSON as `SLICENV_UI_TRACE` (see `docs/TESTING.md`) |
| `add_model` ✎ | exactly one of `path` (`.stl`/`.3mf`/`.obj`) \| `url` (public https) \| `data_base64`; `name?`, `plate?` (1), `count?` (1–500), `spacing_mm?` (5), `overflow?` | `{added: [objects], new_plates, new_project}` ([below](#add-a-model-add_model)) |
| `replace_model` ✎ | the same single source as `add_model`; `name?`, `objects?: id[]` (all), `mapping?: {name or "#N": id \| id[]}`, `plate?`, `overflow?` | `{replaced, added, missing, warnings}` ([below](#update-a-model-replace_model)) |
| `update_plates` ✎ | `add?: [{name?, bed_type?, locked?}]`, `update?: [{plate, name?, bed_type?: string\|null, locked?}]`, `order?: numbers[]` | `{plates: [{index, name, locked, bed_type, objects}]}` ([below](#plates-objects-and-height-ranges)) |
| `delete_plate` ✎ | `plate`, `objects?`: `delete`\|`move`, `to_plate?` (for `move`) | `{plates}`; a plate with objects and no `objects` argument is an error |
| `move_to_plate` ✎ | `moves: [{object, instance?, plate}]`, `create_plates?`, `spacing_mm?` (5) | `{objects, new_plates}`; if something does not fit, an error lists it and nothing changes |
| `duplicate_object` ✎ | `object`, `instance?` (0), `count?` (1–500), `plate?` (the same one), `separate?`, `spacing_mm?` (5) | `{added: [objects]}` |
| `delete_objects` ✎ | `objects: [{object, instance?}]` | `{deleted, plates}` |
| `rename_object` ✎ | `object`, `name` | `{object, name}` |
| `set_layer_ranges` ✎ | `object`, `ranges: [{min_z, max_z, values}]` (`[]` removes them) | `{object, name, ranges, warning?}` |
| `select_profiles` ✎ | `machine?`, `process?`, `filament?`, `discard_edits?` | `{selected, previous, discarded_edits, undoable: false}` ([below](#selecting-profiles-select_profiles)) |
| `transform_object` ✎ | `object`, `instance?`, `scale?[3]`, `rotate_deg?[3]`, `translate?[3]`, `center_on_plate?`, `drop_to_bed?` | the updated object; operations are relative and applied in this order |
| `arrange_plate` ✎ | `plate`, `spacing_mm?`, `preset?` | the plate’s objects after contour nesting (bed size from the printer profile) |
| `orient_plate` ✎ | `plate`, `spacing_mm?`, `preset?` | `{plate, objects, moved, unplaced, warning?}` after auto-orient (`project::orient`, the Orca algorithm); `moved` / `unplaced` are `[{object, instance}]`; rejects a locked plate |
| `lay_on_face` ✎ | `object`, `instance?`, `face?` (number from `list_faces`) \| `normal?[3]` | the updated object + `laid_on`; rotates around the bounding box centre and drops onto the bed (`Project::lay_on_normal`, like "lay on face" in the app); rejects a locked plate |
| `set_overrides` ✎ | `scope`: `process`\|`filament`\|`machine`\|`object`\|`plate`; `object?` / `plate?`; `values: {key: value\|null}`; `clear?` | the scope's effective values and `undoable` |
| `undo` / `redo` ✎ | — | `{applied, label}` |
| `save_project` ✎ | `path` (`.3mf`) | `{saved}` |

`arrange_plate` accepts `dense`, `loose`, `quick_print`, and `less_movement`.
Without `preset`, it uses `dense`, 5 mm spacing and zero bed margin.
With an explicit preset, the default spacing is 3, 12, 3 or 2 mm, respectively, and the bed margin is 0.5 mm.
An explicit `spacing_mm` takes precedence. If the layout does not fit, the error reports the number
that could be placed and the project stays unchanged. See [ARRANGE.md](ARRANGE.md) (Ukrainian).

✎ — only with `--allow-edit`. `tools/list` returns the JSON schemas of the arguments (generated from the Rust structs in `session.rs`).
`orient_plate` uses the same `Project::orient_instance` as the Q key in the app; on Phone Stand it gives 95.23 × 80.75 × 98 mm, the same as `orca-slicer --orient 1`.
Turned parts that overlap others or leave the bed move to a free place (`moved`) with the same spacing as `arrange_plate`;
without collisions positions stay. Lack of room is not an error: parts are turned, `unplaced` lists those that still
overlap or stick out, and `warning` explains it ([AUTO-ORIENT.md](AUTO-ORIENT.md), Ukrainian).

### Add a model (`add_model`)

* **Placement.** Existing objects stay where they are and new ones go into free space; a single model on an
  empty plate is centered. If it does not fit, the call fails without changes; with `overflow: true` the model
  goes to the next unlocked plates, then to new ones. With no open project a new one is created (an untitled
  tab in the app).
* **Format** of `url` and `data_base64` is detected from the content, not the extension; `url` up to 256 MB, `data_base64` up to 64 MB. For
  `path` and `url` the name comes from the file name. Only models added by `path` have `source_files`.
* **3MF** brings its objects with their settings, but not the printer profiles: use `open_project` for those.
* **`url` safety.** https and public addresses only: loopback, the local network (printers), link-local and
  Tailscale addresses are refused, also after every redirect, and the connection is pinned to the checked IP.
  Downloads use the system `curl` without `~/.curlrc`. For a file on this machine pass `path`.

### Update a model (`replace_model`)

For the "change the shape in CAD, print again" loop: the new version of the file takes the place of the old one and whatever
the person set up in Slicenv stays. The logic is `Project::replace_model` (`crates/project/src/replace.rs`).

* **Matching** is by the exact name of the detail (3MF object). One detail on each side is a pair whatever the names.
  Empty or repeated names, or no match at all, give an error listing the candidates; then pass
  `mapping: {"bracket": 3, "#2": [4, 5]}`: the key is the detail's name in the file or `#N` (its number from 1), the value
  is an object `id` or several (copies made by `add_model count`). `objects` limits which objects may be updated; a detail
  whose object is not listed is skipped with a warning, while a detail the project does not have at all is still added.
* **Kept:** position, rotation, scale, copies, name, object and part overrides, height ranges, filament and the person's
  modifiers. The mesh centre stays in place in XY and the detail stands on the bed afterwards. Parts of one object are
  matched by name and placed relative to each other as in the new file.
* **Settings from the file are not applied** to existing objects: differences are in `replaced[].setting_differences`
  (`part`, `key`, `project`, `file`; `project: null` means the project has no such key) and `replaced[].file_layer_ranges`.
  Object keys can be applied with `set_overrides`, height ranges with `set_layer_ranges`.
* **A height range that reaches the top grows with the detail.** If the top range reached the top of the old detail
  (0.05 mm tolerance) and the new one is taller, its `max_z` is extended to the new height: see
  `replaced[].extended_layer_range {from, to}` and a line in `warnings`. Values and other ranges do not change. A range
  that ended below the top stays, with a warning; ranges are not trimmed for a shorter detail. The height includes
  rotation and scale and is the largest among the copies.
* **Painting** (supports, seam, colour) is bound to triangles: it is lost on a changed mesh and `warnings` names what was
  lost. A detail whose shape did not change (`changed: false`) is left as it was, painting included.
* **New details** go into free space on `plate` (default: the plate of the first replaced one) with their own settings; if
  they do not fit, the call fails or, with `overflow: true`, uses other plates. Details **absent from the file** are not
  deleted but listed in `missing`.
* **`warnings`** also cover overlaps with a neighbour or leaving the bed (nothing is moved apart), a different rotation in
  the file, and variable layer height or brim ears made for the old shape.
* All or nothing, one undo step. A locked plate is an error. A mirror baked into the old mesh is not carried over.

### Plates, objects and height ranges

The logic is in `crates/project/src/plates.rs`. Every call is all or nothing and one undo step. These tools refuse changes on
a locked plate; `update_plates` unlocks it (`locked: false`), also together with another change. Read the state in
`project_summary`: `plates[]` (`name`, `locked`, `bed_type`) and `layer_ranges: [{object, name, ranges}]`.

Splitting a 3MF with three details over three plates:

```json
{"name": "move_to_plate", "arguments": {"create_plates": true, "moves": [{"object": 2, "plate": 2}, {"object": 3, "plate": 3}]}}
```

* **`update_plates`** applies `update`, then `add` (numbered after the existing ones), then `order` — all plate numbers in
  the new order: `[3, 1, 2]` puts the third plate first. Objects, name, bed type and lock travel together.
* **`delete_plate`**: later plates are renumbered down by one; the last plate is replaced by an empty one.
* **`move_to_plate`**: without `instance` all copies of the object move. A detail goes into free space (it may turn by 90°
  to fit), a single one on an empty plate is centered; objects already there, listed or not, stay put. `create_plates`
  adds plates right after the existing ones; a number with a gap is an error.
* **`duplicate_object`**: copies share settings; `separate: true` makes independent objects with their own `id`, overrides
  and ranges. They keep the same name: before `replace_model` rename them with `rename_object` or pass `mapping`.
* **`delete_objects`**: without `instance` the object goes with all its copies. Numbers of later copies shift.
* **`set_layer_ranges`** replaces all ranges of the object, shared by its copies. Keys and values are checked with the same
  schema as in `set_overrides`; only part-level keys (`wall_loops`, `sparse_infill_density`…), `layer_height` and
  `extruder` are accepted, because the engine ignores the others in a range. Ranges may touch but not overlap. `warning`
  means a range lies above the object. Without `layer_height` the object's current layer height is written into the range:
  OrcaSlicer 2.4.2 and 2.5.0 and Bambu Studio 02.07.01 crash (signal 11) without it, so the saved file needs it too.
  After changing the layer height in the process update the ranges too. Ranges without a height in imported 3MF files get
  the current one only in the copy sent to the engine: the project is unchanged and such a range follows the process.

### Selecting profiles (`select_profiles`)

In the app this is the same action as picking in the Print panel: a new printer brings its default process and filament
(respecting «My filaments»), and the lists, bed and slicing update. Over stdio the selection lasts for the session: it is used
by `slice_plate`, `list_profiles`, `arrange_plate`, `add_model` and `render_view`, and `save_project` writes the profiles to
the file; `open_project` resets it.

* Only names from `list_profiles`: a profile incompatible with the printer is an error.
* Edits on top of a profile being replaced (the person's, from `set_overrides`, or values brought by the project file) are
  not lost silently: the error lists them and `discard_edits: true` drops them. Edits of profiles that stay and the chosen
  filament colour are kept.
* There is no undo, same as for the person; to go back select `previous`. The current selection is
  `project_summary.selected_profiles` (`null` over stdio until something is selected); `profiles` is what the file says.

### Lay on face (`list_faces` → `lay_on_face`)

The agent cannot see the mesh, so it picks a face from a list of candidates: `list_faces` returns flat faces of the convex hull
(small fillet faces are dropped, as in the app) with area, outward normal and centre in plate coordinates;
`on_bed: true` marks the face already on the bed. `lay_on_face {face: N}` lays the object on the N-th face of that list (ordered by area,
so the number is stable until the orientation changes); `lay_on_face {normal: [x, y, z]}` lays it on the face with that outward
normal (`[0, 0, 1]` — upside down; it does not have to be a unit vector). In the app the hull is computed as a background job, like
`orient_plate`. Live (Phone Stand, app): `list_faces` → 6 faces, the largest 5954.7 mm² with normal
`[0, −0.99, 0.16]`; `lay_on_face {face: 0}` → 95.23 × 80.75 × 98 mm — the same result as `orient_plate`.

### CPU rendering: `render_view` and `pick`

`render_plate` needs the running app (the wgpu offscreen renderer), so headless `slicenv-mcp` has none.
`render_view` draws by itself, on the CPU (`crates/mcp/src/render.rs`, IDEAS item 15): an orthographic camera,
a z-buffer, an ID buffer and flat Lambert shading (ambient + diffuse), a 10 mm bed grid and the printable_area
outline. No GPU dependencies, so the tool works identically over stdio and over HTTP in the app; stdio is where
it is meant for.

* **Frame.** Parameters: `path` (`.3mf`/`.stl`; without it — the open project; the file is only read, the session
  and undo are untouched), `plate` (default 1), `view` — `iso` (the viewport's angle: azimuth −100°, elevation
  35°), `top`, `front` (from −Y), `left`, `right` — or free `azimuth_deg` (0 — from +X, −90 — from the front,
  180 — from the left) and `elevation_deg` (−90…90; 0 — from the side, 90 — from above), `size` 64–1024 (768).
  The frame fits the bed together with the objects; the bed comes from the project's printer profile, else from
  the project config's `printable_area`, else 256 mm.
* **Result.** `image` content PNG + JSON: `camera` (orthographic: `target_mm`, `eye_mm`, `forward`, `right`,
  `up`, `px_per_mm`), `bed_mm`, `objects` (as in `project_summary`, plus `color` — the object's extruder
  filament colour from `filament_colour`, or the default `#00AE42`), `triangles`, `render_ms`.
  Projection: `px = (p − target)·right·px_per_mm + size/2`, `py = size/2 − (p − target)·up·px_per_mm`;
  a pixel's ray starts at `eye_mm` in the `forward` direction (orthographic — the rays are parallel).
* **`pick`.** The same frame parameters plus `x`, `y` (0 — top left). The same rasterizer builds the ID buffer
  and the ray through the pixel centre: `hit: true` with `object`, `instance`, `name`, `part` (the part's name),
  `part_index`, `triangle`, the surface `point_mm` and `normal` — or `hit: false` (empty; `bed_point_mm` —
  where the ray crosses the bed plane, if it does). The ID buffer guarantees the answer matches the picture:
  the nearer object overshadows the farther one.
* **Limits and safety.** `size` 64–1024; at most 1 000 000 triangles per plate (a clear error instead of
  hanging); `.3mf`/`.stl` only; read-only — the tool does not need `--allow-edit` and writes nothing.
* **Speed** (release, this machine): a 100 000 △ sphere in a 768 px frame — ≈15 ms; the real Capybara
  (42 496 △) — 56 ms including PNG and base64.

Live (the real `slicenv-mcp` stdio process, `~/Documents/3d-models/Easier_Supports_Sleepy_Fat_Capybara.3mf`,
read-only): `render_view {plate: 1, view: "iso"}` → a 768×768 PNG, 42 496 △, 56 ms (the model's colours — grey
and white, from the 3MF's own `filament_colour`); `pick` at the centre of the top view → `hit: true`,
`sleepy_fat_capybara.stl`, `point_mm [90.14, 89.86, 23.75]`. Artifacts: `/tmp/render-capybara-iso.png`,
`/tmp/render-capybara-top.png`.

### Sliced layers: `render_layers`

Draws the layers from the G-code of the plate's current slice: on the CPU, no GPU or window (`crates/mcp/src/layers.rs`), so it
works over stdio too. No slice, or anything changed since — an error asking for `slice_plate` first. The answer has neither the
G-code path nor its text.

* **From above** (`top`, default) it draws one layer: `layer` from 1 (numbered as in Preview), or `z_mm` — the layer that contains
  this height — or the first one. With `layer_from` it draws several, upper over lower. Lines have their real width from the
  G-code, so a 0.3 mm gap is 0.3 mm in the frame.
* **The frame** is what is printed in these layers, or `object` (all its copies on the plate), or `region`. `mm_per_px` tells what can
  be seen at all: above 0.1 mm per pixel the answer has a `note` advising a narrower frame. For a hinge gap use a 5–20 mm region.
* **`iso`, `front`, `left`, `right`** show the print up to `layer` (all of it by default). There `region` cuts the model: the ends of
  the lines are visible on the cut, for example a hinge pin inside its hole.
* **`line_types`** — line types of the chosen layers with the engine's names, Preview colours, length on the plate and in the frame,
  smallest and largest width. **`whole_plate`** answers without the picture: on which layers there is brim, skirt, support, support
  interface, bridge, overhang wall, prime tower, ironing; `false` means nowhere. At most 24 ranges: closer neighbours are merged,
  `layer_count` is exact.
* **Limits.** G-code up to 400 MB; side views up to 3 million lines; drawing up to 20 s; coordinates beyond 10 m are dropped. The
  parsed file stays in memory for 5 minutes after the last frame, so the next frames do not read it again.

Example — two 20 × 20 mm parts with a 0.3 mm gap, `{"layer": 5, "region": [135.15, 125, 141.15, 131]}` (shortened):

```json
{"plate": 1, "view": "top", "size_px": 768, "layers_total": 33,
 "layer": {"number": 5, "z_mm": 0.68, "height_mm": 0.12},
 "frame_mm": {"min": [135.15, 125.0], "max": [141.15, 131.0]}, "mm_per_px": 0.00781, "grid_mm": 1.0,
 "line_types": [
   {"line_type": "Internal solid infill", "color": "#9654CC", "length_mm": 1715, "in_frame_mm": 62, "width_mm": [0.42, 0.567]},
   {"line_type": "Outer wall", "color": "#FF7D38", "length_mm": 157, "in_frame_mm": 12, "width_mm": [0.42, 0.42]}],
 "whole_plate": {"brim": {"layers": [[1, 1]], "layer_count": 1}, "support": false, "bridge": false, "overhang_wall": false},
 "objects": [{"object": 1, "name": "a", "bounds_min": [118, 118, 0], "bounds_max": [138, 138, 4]}]}
```

Speed (release, this machine): a 53 MB G-code (1043 layers, 1.7 million lines) parses in 0.4 s, then a layer takes 26 ms, all
layers from above 1.5 s, isometric 2.3 s, memory 78 MB (192 MB peak while parsing). An artificial 354 MB file (11.9 million lines):
parsing 2.8 s, a layer 28 ms, all layers from above 10 s, 426 MB (1.2 GB peak).

### Setting overrides (`set_overrides`)

| `scope` | Where it lives | Undo | Slicing |
|---|---|---|---|
| `process` / `filament` / `machine` | on top of the selected profiles; in the app these are the same edits as in Settings (visible to the person, with the "modified" mark). `save_project` writes them to `project_settings.config` | no (same as manual profile edits) | `--load-settings` / `--load-filaments` |
| `object` (+ `object`) | object settings in the 3MF (`model_settings.config`) | yes | the engine reads them from the 3MF |
| `plate` (+ `plate`) | `curr_bed_type` (= the plate's bed type), `print_sequence` | yes | the engine reads them from the 3MF |

* Keys are checked against the engine's `settings::Schema` (Bambu Studio or OrcaSlicer): an unknown key is an error with similar
  keys; a value of the wrong type, out of range or not in the list is an error with the type, limits and allowed values; a key of another
  profile (`nozzle_temperature` in `process`) gets a hint `scope: filament`; for `object`, only keys the schema allows
  to override per object. An error in one key changes nothing.
* Values: Bambu strings (`"0.2"`, `"15%"`), numbers (`40` for a percentage becomes `"40%"`), `true`/`false` (→ `"1"`/`"0"`);
  a vector key takes an array or a single value (`205` → `["205"]`). `null` resets a key, `clear: true` resets the whole scope
  (the object's filament assignment `extruder` stays).
* Plate `spiral_mode` is not supported: the OrcaSlicer 2.4.2 CLI ignores the value written to the 3MF — set `spiral_mode` in `process`.
* Live (OrcaSlicer 2.4.2, Phone Stand, A1 / `0.20mm Standard @BBL A1`): no edits 50.59 g; `process`
  `sparse_infill_density: 60` → 71.08 g; `object` `wall_loops: 6` → 88.99 g; `plate` `print_sequence: by object`,
  `curr_bed_type: High Temp Plate` → the G-code config has `print_sequence = by object`, `curr_bed_type = High Temp Plate`.

### An agent's slice is the window's slice

In the app `slice_plate` takes the same path as the Slice button (`crates/app/src/plate_slice.rs`): afterwards the plate is
sliced, Print, Preview and export are available, `project_summary` shows `slicing`, and Ctrl+R without changes does not run the
engine. The person's page does not switch: a notification with a View button appears. Only the person prints.

| What happened | The agent gets | The window |
|---|---|---|
| Same profiles, nothing changed | the result, `window: {sliced: true}` | sliced |
| A current slice already exists | that slice at once, `reused: true`, no engine | unchanged |
| The same slice is already running (started by the person or another agent) | its result | sliced |
| `machine` / `process` / `filament` differ from the window | its own result, `window: {sliced: false, reason}` | not sliced |
| `engine` is not the engine selected in the window | its own result, `window: {sliced: false, reason}` | unchanged: a current slice stays |
| The project, profiles or edits changed while slicing | the result for the old state, `window: {sliced: false, reason}` | not sliced |
| The person is slicing something else | an error: wait and repeat | the person's slice goes on |
| The person pressed Cancel or Esc, or started a slice | an error: slicing was stopped in Slicenv | as the person decided |

"The same" is decided by a stamp of the inputs (`SliceStamp`: document, engine, settings change counter, plate contents) taken
at the start and at the end. When in doubt the window does not take the result: an extra slice beats printing the wrong G-code.

With the window closed ([background mode](RELAY.md#робота-у-фоні), Ukrainian) the rules are the same: with the selected profiles
the background slices from the same inputs (`ChatSlice::plan`), keeps the slice together with the project state, and the window,
once opened, shows the plate as sliced if the engine, project, profiles and edits have not changed. `render_layers` works in both
modes, also after the window is closed.

### Slicing with another engine: `engine`

`list_engines` lists the same engines as the Slicing engine window (shared code: `crates/slicer/src/installed.rs`), and `slice_plate`
and `render_layers` accept an `id` from it. The selected engine, `engines.json` and the window's settings do not change.

* **`id`**: `orca:2.5.5`, `bambu:02.07.01.62-…`, `slicenv:rattle`, `slicenv:blood` (the newest version; an older one is
  `slicenv:rattle-0.5.9`). The same number in two places gives `orca:2.5.5#2`; the one without a mark comes from the engine manager.
* **Only an exact `id`.** A path, a part of a version or an unknown name is an error listing the installed ones, locally too. The call
  never downloads an engine.
* **Profiles** come from that engine's catalog, by the same names. A missing printer, process or filament is an error that names it
  and a few existing ones; a similar profile is never used instead.
* **Changed settings** behave as when the engine is switched in the window: a setting the engine does not know (`roof_span` exists
  only in Blood) or a value it does not accept is not carried over, and out-of-range numbers in the 3MF are replaced in the copy for
  slicing. All of it is listed in `warnings`.
* **Whose slice.** `engine_id` is in the answers of `slice_plate` and `render_layers`. A slice by another engine does not become the
  window's slice and does not replace it: `render_layers` without `engine` shows the selected engine's slice, with `engine` the named
  one. It is current while the project, profiles and edits are the same; slices are kept only for the latest state.
* `engine` with the `id` of the selected engine is the same as no `engine`.

Live (30 × 30 × 20 mm, A1, `0.20mm Standard @BBL A1`, 100 layers): OrcaSlicer 2.5.5 — 1307 s, 7.16 g; Rattle 0.5.19 — 1425 s, 7.10 g;
Blood 0.5.19 — 1392 s, 6.75 g. The slicing itself takes 0.1–0.4 s.

### `slice_plate` progress and cancellation

* If the client passes `_meta.progressToken`, the server reads the engine log every 250 ms (`--debug 4`, `crates/slicer/src/cli.rs`)
  and sends `notifications/progress`: `progress` is the engine's percentage, `total: 100`, `message` is the engine stage in English
  (`Generating perimeters`, `Generating G-code: layer 305`; before the first log line, "starting the engine"). The protocol requires
  `progress` to increase: a new stage without a new percentage adds 0.01 (80 → 80.01 → 80.02), and compatibility mode, which
  restarts the engine, does not take the percentage back. Without a `progressToken` there are no notifications.
* `notifications/cancelled` stops the engine process (`Child::kill` by PID through `slicer::SliceCancellation`, no `pkill`),
  and the slicing work directory is deleted. Per the MCP specification there is no response to a cancelled request — rmcp drops it; the client
  can make the next calls right away. The engine is also stopped when the handler is dropped without `cancelled` (a broken
  HTTP session, server shutdown). In the app the person stops an agent's slice too: Cancel, Esc or their own
  slice; a project edit does not (see above).
* Live (OrcaSlicer 2.4.2, Phone Stand): `0 "starting the engine"` → `80 "Generating G-code: layer 74"` → `80.01 "… layer 305"`
  → `80.02 "… layer 382"` → result in 2 s; cancelling at 1.2 s (layer 74) — no response, no engine process,
  the slicing directory deleted, the server keeps answering.

### Comparing engines (`compare_engines`)

Slices one model with 2–N engines **sequentially** and returns a metrics table with deltas
vs the first engine. Without `path` it is a plate of the open project, even unsaved: the selected profiles and changed settings,
fitted to each engine as in `slice_plate` with `engine`; what was dropped is in the row's `warnings`. With `path` it is a `.3mf` or
`.stl` file without the changed settings. Writes only to the slicing cache; does not need `--allow-edit`. Engines are
given by an `id` from `list_engines` or as `orca:2.4.2` / `bambu:02.07.01.62-…` (managed versions from `<data>/engines/<family>/`) or
`orca:/path/to/binary`; the first one is the baseline. Profiles are resolved by the same names in
each engine's own version catalog (without arguments — from `project_settings.config`; for STL,
explicitly). The geometry is fixed: `--arrange 0 --orient 0`, as in slicing.

The run is sequential on purpose: the global `ACTIVE_SLICE` in the slicing layer cancels the
previous run whenever a new one starts with a new token, so the whole batch shares one
`SliceCancellation` — the engines do not kill each other, while `notifications/cancelled` or an
outside slice stops the whole batch. Progress works as in `slice_plate`.

Two alignment modes (`align`):

* `asis` (default) — each engine with its own profile defaults: the real difference between
  versions, including default drift (Orca 2.4.2 → 2.5.0: `enable_arc_fitting: 1 ↔ enabled`,
  `bed_temperature_formula`).
* `aligned` — keys shared by both engines forced equal (values from the first engine, checked
  against the target family's `settings::Schema`), so the diff shows the slicing algorithms
  themselves. Keys missing from the target engine or rejected by it are listed with reasons in
  `aligned.unaligned`.

The `CONFIG_BLOCK` diff (the settings each engine actually applied, from its G-code) filters noise —
identifiers, dates, versions and paths (`filament_ids`, `upward_compatible_machine`, `from`,
`version`, `thumbnails`…; hidden differing keys are counted in `noise_filtered`). Values longer
than 200 characters (G-code templates up to 12 KB) are cut with "…". Metrics come from each
engine's G-code: total and model time, layers, `max_z`, filament mm/g overall and per slot (Orca
writes `; filament used [mm|cm3|g] =`, Bambu only totals), filament changes.

Live (managed engines, a synthetic sphere from `tools/bench/fixture_3mf.py`, A1, temporary HOME):
pair orca:2.4.2 → orca:2.5.0-beta — as-is time −9.3 %, 12 changed keys (`sparse_infill_pattern:
crosshatch → grid` among them); aligned −0.6 %, 294 keys carried over (10 forced), 62 not present
in the target, 6 changed keys left. Without the config diff, such a time gap is easy to mistake for
a faster engine.

## Connecting to the open window

Ctrl+, → **Claude and MCP** → the **Local MCP server** card → turn the server on. The status shows the
actual port. (The **Claude 3D Builds** card is the connection to claude.ai, [RELAY.md](RELAY.md).) A separate
switch allows editing; changing the port, the permission or the token restarts the HTTP sessions. Under
**Connect a program**, pick a program and the button copies its command or config fragment with the token; the port (0 means random) and the token itself are under
the collapsed **Port and token**.

New installations use port 17357 by default: it is outside the ranges from which Windows with Hyper-V
(1024–15000 or 49152–65535) and Linux (32768–60999) hand out ports. A port saved earlier (before 0.2.0
the default was 7357) is kept. If the port is busy or reserved by the system, the page says so and offers **Use a free
port**; Slicenv never changes the port by itself, because other apps may already have the address. After the
port changes, copy the connection command again.

URL is `http://127.0.0.1:17357/mcp`.

| Program | What the button copies |
|---|---|
| Claude Code | `claude mcp add --scope user --transport http slicenv URL --header "Authorization: Bearer TOKEN"` |
| Antigravity | `agy mcp add --type http --header "Authorization: Bearer TOKEN" slicenv URL` |
| OpenCode 2 | `opencode mcp add slicenv --global --url URL --header "Authorization=Bearer TOKEN"` |
| VS Code (Linux, macOS) | `code --add-mcp '{"name":"slicenv","type":"http","url":"URL","headers":{"Authorization":"Bearer TOKEN"}}'` |
| VS Code (Windows) | **MCP: Open User Configuration** → `{"servers":{"slicenv":{…}}}` |
| Codex | `~/.codex/config.toml`: `[mcp_servers.slicenv]`, `url = "URL"`, `http_headers = { Authorization = "Bearer TOKEN" }` |
| Cursor (Grok Build) | `~/.cursor/mcp.json` → `{"mcpServers":{"slicenv":{"url":"URL","headers":{…}}}}` |

```json
{"mcpServers":{"slicenv":{"type":"http","url":"http://127.0.0.1:17357/mcp","headers":{"Authorization":"Bearer TOKEN"}}}}
```

The JSON works for `.mcp.json` and clients that support Streamable HTTP. For Claude Desktop without support for
remote HTTP servers, use the stdio config below (the tab copies it too, with the path to the binary
if it is found next to the app or in PATH). HTTP sees the open project; stdio has its own copy.

## Headless connection

```bash
cargo install --path crates/mcp --locked                  # puts slicenv-mcp in ~/.cargo/bin
claude mcp add slicenv -- slicenv-mcp                     # read-only
claude mcp add slicenv-edit -- slicenv-mcp --allow-edit   # with editing
```

Or by hand: `.mcp.json` in the repository root (not in git; Claude Code asks for permission on first start):

```json
{ "mcpServers": { "slicenv": { "command": "slicenv-mcp", "args": ["--allow-edit"] } } }
```

During development you can use `target/release/slicenv-mcp` instead of `slicenv-mcp`, a path relative to the repository root. For Claude Desktop, put the same
`mcpServers` block in `claude_desktop_config.json`. The slicer is taken from `PATH`/`/opt` or from the `BAMBU_STUDIO`, `ORCA_SLICER` variables.

### Example (a real Claude Code run, `--allow-edit`)

```
> Open Phone+Stand+v3.3mf, tell me object size, scale to 50% (drop to bed, center), explain sparse_infill_density.
CALL mcp__slicenv__open_project      {"path": "~/Downloads/Phone+Stand+v3.3mf"}
CALL mcp__slicenv__explain_setting   {"key": "sparse_infill_density"}
CALL mcp__slicenv__transform_object  {"object": 2, "scale": [0.5,0.5,0.5], "drop_to_bed": true, "center_on_plate": true}
Claude: The object "Iphone Stand v3.stl" was 95.23 × 106.64 × 79.8 mm … now it is 47.62 × 53.32 × 39.9 mm, sits on the bed
        (Z = 0) and is centered on plate 1. The changes are not saved to the file yet.
```

`slice_plate` on the same file (Bambu Studio 02.08, X1C, `0.20mm Standard`): 4845 s, 49.88 g, 399 layers; after scaling to 50% and `0.12mm Fine`: 2243 s, 11.51 g, 332 layers.

## SolidCraft + Slicenv: agent pipeline

Two local stdio servers close the "parametric CAD → slice → check print time and filament → tweak CAD parameter" loop without a GUI: [SolidCraft](https://docs.solidcraft.io/guide/mcp.html) (`solidcraft-cli mcp --headless`) builds and exports `.3mf`/`.stl`, and `slicenv-mcp` opens the model and slices it.

### Connecting both servers

**Claude Code** (`uvx solidcraft` can replace `solidcraft-cli` without installing the binary first):

```bash
mkdir -p "$PWD/work"
claude mcp add solidcraft -- solidcraft-cli mcp --headless --allow-path "$PWD/work" --require-allow-path
claude mcp add slicenv -- slicenv-mcp --allow-edit
```

**Generic JSON** (`.mcp.json` or `claude_desktop_config.json`):

```json
{
  "mcpServers": {
    "solidcraft": {
      "command": "solidcraft-cli",
      "args": ["mcp", "--headless", "--allow-path", "/abs/path/to/work", "--require-allow-path"]
    },
    "slicenv": {
      "command": "slicenv-mcp",
      "args": ["--allow-edit"]
    }
  }
}
```

### Allowed directories

* **SolidCraft** restricts file access by default to the open design's folder, recovery, and a private scratch folder. `--allow-path DIR` (repeatable; the directory must already exist) opens a shared exchange folder for `export` and `save`. `--require-allow-path` restricts access strictly to the listed `--allow-path` directories.
* **`slicenv-mcp`** only opens `.3mf`/`.stl` (`open_project`), and `slice_plate` writes only to Slicenv's cache directory. It does not have a `--root` path restriction yet.
* By default `solidcraft-cli mcp` advertises nine core tools in `tools/list` (`find_commands`, `call_command`, `batch`, `measure`, `inspect_design`, `body_topology`, `screenshot`, `skill_reference`, `pending`). The `export` tool still answers when called by name (or via `call_command` with `file.export_3mf`); pass `--all-tools` to include all tools in `tools/list`.

### Step-by-step scenario (live: SolidCraft v0.63.0 + OrcaSlicer 2.4.2)

1. **Model a parametric part** (`solidcraft` → `batch`):
   * `parameters.add`: `length = 60 mm`, `width = 40 mm`, `height = 20 mm`, `wall = 3 mm`;
   * `solid.box {length: "length", width: "width", height: "height"}`;
   * `solid.shell {faces: [[30, 20, 20]], thickness: "wall"}`.
2. **Export to the shared folder** (`solidcraft` → `export`):
   * `{"path": "/abs/path/to/work/tray_v1.3mf"}` → 18,732 B (`ThreeMf`).
3. **Open and slice** (`slicenv` → `open_project`, optionally `list_profiles`, then `slice_plate`):
   * `open_project {"path": "/abs/path/to/work/tray_v1.3mf"}` → `Body1`, `60 × 40 × 20 mm`, `288` triangles, `profiles: null`;
   * `slice_plate {"plate": 1, "machine": "Bambu Lab A1 0.4 nozzle", "process": "0.20mm Standard @BBL A1", "filament": "Bambu PLA Basic @BBL A1"}` → **`1883 s` (31m 23s), `14.34 g`, `100` layers**.
4. **Update CAD parameters and re-export** (`solidcraft` → `batch`, `export`):
   * `parameters.change`: `wall = 1.6 mm`, `height = 14 mm`;
   * `export {"path": "/abs/path/to/work/tray_v2.3mf"}` → 20,942 B.
5. **Re-slice** (`slicenv` → `open_project`, `slice_plate`):
   * `open_project` → `60 × 40 × 14 mm`, `582` triangles;
   * `slice_plate` with the same profiles → **`1246 s` (20m 46s), `9.46 g`, `70` layers** (−34% time and filament).

### Limits

* **After a CAD change use `replace_model`, not `open_project`:** calling `open_project` on an updated export resets transforms (`transform_object`, `orient_plate`, `lay_on_face`), undo history, and `object`/`plate` overrides (`process`/`filament`/`machine` overrides stay in the session). The Slicenv window also has «Edit in SolidCraft» and file watching ([SOLIDCRAFT.md](SOLIDCRAFT.md)).
* **No slicer profiles in CAD exports:** a `.3mf`/`.stl` from SolidCraft has `profiles: null`, so in headless mode without a Bambu Studio config pass `machine`, `process`, and `filament` explicitly to `slice_plate` (discover names with `list_profiles`).
* **STEP** is not read by `slicenv-mcp`, and `open_project` does not take OBJ either (`add_model` does); the GPU plate render (`render_plate`)
  requires connecting over HTTP to the Slicenv desktop window — `render_view`, in contrast, renders on the CPU, headless.

## Tests

`cargo test -p mcp`: `tests/plates.rs` covers plates, objects, height ranges, profile selection and the whole path "3MF with three details → 3 plates → settings → `replace_model` → save"; `tests/tools.rs` covers the tool layer on a 3MF with two cubes (edits, undo/redo, atomicity,
arranging, saving, profiles from a fake directory, G-code, validation and reset of `set_overrides`, `list_faces` / `lay_on_face` with undo);
`tests/render.rs` covers the `render_view`/`pick` CPU render without a GPU: a cube at a known position (a coverage
pixel, the green model against the dark background), `pick` at the centre returns the top face in mm, an empty
corner is empty with a bed hint, of two objects the nearer one overshadows (from above and from the front), the
top/front/left/right views give the expected faces, free azimuth/elevation, rendering by path leaves the session
untouched, size/triangle/extension limits, and a 100 000 △ sphere (a timing measurement);
`src/layers.rs` covers `render_layers`: choice by z, types and lengths, gap width in pixels, overlap, cuts, junk coordinates, time;
`tests/slice_mock.rs` covers `render_layers` after a slice call (current, stale, after undo) and `slice_plate` with a fake engine: `set_overrides` edits reach `process.json`,
`filament.json` and the 3MF the engine slices; `tests/engines.rs` has several fake engines: the list, `engine`, dropped settings, a missing
profile, comparing a plate, and the same from the chat (only an `id`, no paths); `tests/stdio.rs` runs the real process:
initialize → tools/list → tools/call (including the absence of editing tools without `--allow-edit`, a clean stdout, and the real
`~/Downloads/Phone+Stand+v3.3mf` if present; on Linux, `notifications/progress` from a fake managed OrcaSlicer that writes
its log like `--debug 4`, and `notifications/cancelled`, after which the engine process is gone).

`tests/http.rs` checks the host interface and real HTTP on a random port: initialize → tools/list → project_summary, 401 without a token and 403 for a foreign Origin; `render_plate` — `image/png` from the GUI host and an error from the stdio host.
`crates/viewer/tests/plate_snapshot.rs` (GPU; without an adapter — SKIP) checks the PNG size, the model centred in the top view, an opaque background with the bed. A unit test of the HTTP server checks token regeneration and mode 0600.

## Next (by priority)

1. **MCP resources:** `bambu://project`, `bambu://profile/{kind}/{name}`, `bambu://setting/{key}` — a client can attach them without a tool call.
2. **Path restriction** (`--root DIR`) and confirmation for writes outside the root; a call log.
3. **Printer:** cache the `cloud` client between calls (today every `printer_status` loads the plugin), then control, but only behind a
   separate flag and with a confirmation (elicitation) for each action.

## GUI check on Xvfb

### `set_overrides`, `render_plate`, progress (2026-11-16)

The app on Xvfb with a temporary HOME (managed OrcaSlicer 2.4.2 via `engines.json`), Phone Stand, HTTP:
`render_plate {plate:1}` → PNG 768×768 (isometric: the model on the bed grid), `{view:"top", size:512}` → the layout from above;
`plate:7` and `size:5000` — clear errors. `set_overrides process sparse_infill_density 60` — the "modified" mark appears next to Process,
`get_overrides` shows the edit; `object wall_loops 6` → `undo` removes it (shared history), the process edit
stays. `slice_plate` with a `progressToken` sends progress; in a fresh HOME the window picked A1 / BETA ABS / Cool Plate, and
the engine refused (−61, ABS on Cool Plate) — just as it would refuse the Slice button; with explicit X1C profiles — 70.77 g.

### HTTP, authorization and shared undo

In an isolated `XDG_CONFIG_HOME` (only a copy of `engines.json`, `SLICENV_CLOUD_OFF=1`), display `:94`:

```text
Settings → “Claude and MCP” → turn the server on: Listening on 127.0.0.1:17357
curl without Authorization → HTTP 401
initialize → notifications/initialized → tools/call project_summary
object 2 size_mm: [95.23, 106.64, 79.8]
Preferences → allow editing (sessions restart)
tools/call transform_object {"object":2,"scale":[0.5,0.5,0.5]}
object 2 size_mm: [47.62, 53.32, 39.9]; the viewport shows the smaller model
Ctrl+Z → project_summary: [95.23, 106.64, 79.8]; viewport restored
```

Check artifacts: `/tmp/mcp-prefs.png`, `/tmp/mcp-viewport-before.png`,
`/tmp/mcp-viewport-scaled.png`, `/tmp/mcp-viewport-undo.png`, `/tmp/mcp-curl-transcript.txt`
(the token replaced with `TOKEN`). `cargo test --workspace`: 224 passed, 3 ignored, 0 failed.
