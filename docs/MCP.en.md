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
`slice_plate` takes a snapshot from the GUI, then prepares and runs slicing on a worker thread.

The native cloud plugin in the stdio process does not write to the protocol stdout: `main.rs` keeps a private
copy of fd 1 and redirects the plugin's output to `/dev/null`.

### Security

* HTTP listens on `127.0.0.1` only. Every request (including initialize and GET) needs `Authorization: Bearer TOKEN`.
  Any Origin other than an http(s) loopback IP / localhost gets 403; no token gets 401.
* A 256-bit random token is stored in `$XDG_CONFIG_HOME/slicenv/mcp-token` (by default `~/.config/slicenv/mcp-token`)
  with mode 0600. Regenerating it replaces the file atomically and restarts the server, closing old MCP sessions.
* HTTP and editing are off by default. In the GUI `open_project` also needs edit permission,
  because it replaces the open project; headless, it is the initial load of the server's own copy.
* **Read-only by default.** Without `--allow-edit` the editing tools are absent from `tools/list`, and `Session` rejects them even when called directly.
* There are no printer control tools. `printer_status` is read-only (Bambu Studio session → one telemetry snapshot;
  `allow_control` stays `false`). Without a saved session it returns a clear error.
* `open_project` accepts only `.3mf`/`.stl`, `gcode_stats` only `.gcode`/`.3mf`, `save_project` only `.3mf` and only an explicit path
  (the original is never overwritten silently).

## Tools

Lengths are in mm, time in seconds. A tool error is a result with `isError: true` and a message (currently in Ukrainian), not a protocol failure.

| Tool | Arguments | Result |
|---|---|---|
| `open_project` | `path` (`.3mf`/`.stl`) | same as `project_summary`; resets undo |
| `project_summary` | — | plates, objects (`position`, `rotation_deg`, `scale`, `bounds_min/max`, `size_mm`, `triangles`), project profiles, `unsaved_changes`, `can_undo/can_redo` |
| `list_profiles` | `kind`: `machine`\|`process`\|`filament`; `machine?`; `contains?` | `names` of compatible profiles (the project's printer by default) |
| `get_profile` | `kind`, `name`, `keys?: string[]`, `contains?` | the fully resolved profile (`inherits` expanded); filter by keys |
| `explain_setting` | `key` | label, description (en/uk), type, limits, default, enum, `documentation_url`; similar keys for a typo |
| `gcode_stats` | `path` (`.gcode`/`.gcode.3mf`) | layers, time, filament (g/m/cm³), bounds, extrusion length by role |
| `slice_plate` | `plate`, `machine?`, `process?`, `filament?` | time, grams of filament, layers, layer height, `warnings`, path to the `.gcode.3mf` |
| `printer_status` | `printer?` | state, progress, temperatures, layers (needs a Bambu Studio session) |
| `ui_state` | — | app only (not `slicenv-mcp`): a snapshot of the window state — page, camera, viewport rectangle, selection and its bounds, Preview sliders, settings; the same JSON as `SLICENV_UI_TRACE` (see `docs/TESTING.md`) |
| `transform_object` ✎ | `object`, `instance?`, `scale?[3]`, `rotate_deg?[3]`, `translate?[3]`, `center_on_plate?`, `drop_to_bed?` | the updated object; operations are relative and applied in this order |
| `arrange_plate` ✎ | `plate`, `spacing_mm?` (5) | the plate's objects after arranging (bed size from the printer profile) |
| `orient_plate` ✎ | `plate` | the plate's objects after auto-orient (`project::orient`, the Orca algorithm); rejects a locked plate |
| `undo` / `redo` ✎ | — | `{applied, label}` |
| `save_project` ✎ | `path` (`.3mf`) | `{saved}` |

✎ — only with `--allow-edit`. `tools/list` returns the JSON schemas of the arguments (generated from the Rust structs in `session.rs`).
`orient_plate` uses the same `Project::orient_instance` as the Q key in the app; on Phone Stand it gives 95.23 × 80.75 × 98 mm, the same as `orca-slicer --orient 1`.

## Connecting to the open window

Ctrl+, → **MCP (AI agents)** → turn the server on. The status shows the actual port (7357 by default, 0 means random).
A separate switch allows editing; changing the port, the permission or the token restarts the HTTP sessions.
The token is masked; buttons copy the full token, the Claude Code command and the JSON with the authorization header.

```sh
claude mcp add --transport http slicenv http://127.0.0.1:7357/mcp --header "Authorization: Bearer TOKEN"
```

```json
{"mcpServers":{"slicenv":{"type":"http","url":"http://127.0.0.1:7357/mcp","headers":{"Authorization":"Bearer TOKEN"}}}}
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

## Tests

`cargo test -p mcp`: `tests/tools.rs` covers the tool layer on a 3MF with two cubes (edits, undo/redo, atomicity,
arranging, saving, profiles from a fake directory, G-code); `tests/stdio.rs` runs the real process:
initialize → tools/list → tools/call (including the absence of editing tools without `--allow-edit`, a clean stdout, and the real
`~/Downloads/Phone+Stand+v3.3mf` if present).

`tests/http.rs` checks the host interface and real HTTP on a random port: initialize → tools/list → project_summary, 401 without a token and 403 for a foreign Origin. A unit test of the HTTP server checks token regeneration and mode 0600.

## Next (by priority)

2. **`lay_on_face`** as a tool (auto-orient already exists: `orient_plate`).
3. **Editing settings:** `set_overrides` (per object / per plate / process) validated through `settings::Schema`, with undo and passed on to `slice_plate`.
4. **MCP resources:** `bambu://project`, `bambu://profile/{kind}/{name}`, `bambu://setting/{key}` — a client can attach them without a tool call.
5. **Path restriction** (`--root DIR`) and confirmation for writes outside the root; a call log.
6. **Progress and cancellation for `slice_plate`** (`notifications/progress`, `notifications/cancelled`) — slicing can take minutes.
7. **Printer:** cache the `cloud` client between calls (today every `printer_status` loads the plugin), then control, but only behind a
   separate flag and with a confirmation (elicitation) for each action.
8. A viewport snapshot as `image` content (`render_plate`), so the agent "sees" the layout.

## GUI check on Xvfb

In an isolated `XDG_CONFIG_HOME` (only a copy of `engines.json`, `SLICENV_CLOUD_OFF=1`), display `:94`:

```text
Preferences → MCP → turn the server on: Listening on 127.0.0.1:7357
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
