# Profile library

JSON catalogs live at `$XDG_DATA_HOME/slicenv/profiles/<family>/<version>/`
(default `~/.local/share`). Families (`bambu`, `orca`) never share templates.
A catalog has `BBL.json`, `BBL/{machine,process,filament}/` and `catalog.json`:
`family`, `version`, `source` (`engine-package`, `git-tag`, reserved `bambu-config`),
`source_ref`, UTC `fetched_at`, and `vendors`.

Resolution: `SLICENV_PROFILE_ROOT` / `ORCA_PROFILE_ROOT`, package JSON tree,
family library (exact version, newest <= engine version, otherwise newest),
then existing system fallbacks. A cover-only `BBL/` directory is insufficient.
OrcaSlicer 2.5 ships system profiles only as `.opc` vendor caches. Slicenv decodes
them (`crates/slicer/src/opc.rs`, cache format version 2) into the same JSON tree,
recorded as `source: engine-cache`: no network is needed and the engine is usable at
once. A cache holds what OrcaSlicer itself understands: keys it does not define are
absent and values are already normalised to its types (`"0"` → `"0%"`, legacy names),
and the printer model has no `default_bed_type` (Slicenv falls back to the first
standard plate, which is what every Bambu Lab model declares). An unknown cache
version or a damaged file is rejected; the official git-tag JSON is then fetched.

```sh
python3 crates/slicer/tools/manage_engines.py profiles fetch --family orca --ref v2.5.0-beta --vendor BBL
python3 crates/slicer/tools/manage_engines.py profiles import --family bambu --version 02.08.02.61 --package /path/to/resources/profiles
```

Repeat `--vendor` to include another selected printer's vendor; BBL is the default.
`--data-home` overrides XDG data home for isolated automation. Fetch uses official
repositories, the git trees API and vendor JSON blobs only (no cover PNGs), with
HTTPS/redirect restrictions and Git blob hash verification. Downloads validate
JSON and stage beside the destination before rename, with rollback on failure.
Existing vendors in the same catalog are preserved. Profile catalog removal is
independent of engine removal.

The desktop package installer imports JSON or fetches the matching release tag.
A catalog failure leaves the installed engine intact and reports a warning.
Activation errors offer a Ukrainian download action in the settings panel;
a successful fetch retries activation and reloads profiles. Nightlies require a
published tag containing profiles; no cross-family substitution is attempted.

## Custom printers

“Create printer…” (printer list footer, “My printers”, editor settings) writes a user
machine preset next to the other application-owned presets
(`$XDG_DATA_HOME/slicenv/presets[/orca]/machine/<name>.json` + `.info`), in the same
format as “Save as…” in OrcaSlicer / Bambu Studio: `inherits` = the system base,
`from: User`, `printer_settings_id`, and only the changed keys (`printable_area`,
`printable_height`, `nozzle_diameter`). Start/end G-code and everything else stay inherited.
The preset joins its base model (`printer_model`), so it shows up in the printer list and on
the model card in “My printers” (`PrinterModel::custom`).
When slicing, `cli.rs` restores `inherits` (nearest system ancestor) in the flattened
`machine.json`: without it Bambu Studio rejects a `from: User` printer with “The selected
printer is not compatible with the 3mf” (−16). Checked with Bambu Studio 02.07.01.62 and
OrcaSlicer 2.4.2 in `crates/slicer/tests/engine_presets.rs`.

## Acceptance check

```sh
CARGO_TARGET_DIR=~/.cache/bambu-target-profiles cargo run -p slicer --example profiles -- "$HOME/.local/share/slicenv/engines/orca/2.5.0-beta/AppRun" --verify-a1
```

The real `v2.5.0-beta` BBL fetch produced 2497 JSON files. Loading through
`PresetStore::open_for_engine` selected the independent Orca catalog and found
`Bambu Lab A1 0.4 nozzle`, 10 compatible processes and 86 filaments. Flattening
resolved `include` templates to 12310 bytes of `machine_start_gcode`.

## Custom presets (process and filament)

Custom presets live in `$XDG_DATA_HOME/slicenv/presets/` (`orca/` for OrcaSlicer) as
`<kind>/<name>.json` plus an `.info` sidecar — the same delta format OrcaSlicer and Bambu
Studio write for user presets (`Preset::save`): `inherits`, `from: "User"`, `version`,
`name`, `<kind>_settings_id` and only the keys that differ. System presets of the engine
are never written. File operations: `crates/slicer/src/presets/user_io.rs`; UI:
`crates/app/src/preset_editor.rs` (filter, lineage) and `crates/app/src/preset_manage.rs`
(dialogs).

| Action | What happens |
|---|---|
| **Save** (custom preset, unsaved changes) | Confirmation, then the changed keys are written into the existing file (`PresetStore::update_user`, atomic rename). `inherits` and the identity keys stay. System presets offer only **Save as…**. |
| **Duplicate** | New name, same saved values and the same parent. A custom preset is copied file to file; a system preset becomes an empty delta inheriting from it. |
| **Export** | One custom preset → one JSON for OrcaSlicer / Bambu Studio *Import configs*. A chain of custom presets is folded into one delta against the nearest system ancestor, so the other slicer only needs its own system profiles. Adds `type` (OrcaSlicer CLI needs it, the GUI ignores it). |
| **Import** | A single preset JSON. The kind comes from `*_settings_id` (process or filament; printer presets are refused). The parent named by `inherits` must exist in the active engine's profiles, otherwise the dialog explains and import is disabled. The name is editable and checked live; a taken name (system or custom) blocks import — nothing is overwritten. |
| **Compare** | Table of keys whose values differ between the current preset (including unsaved edits) and another preset of the same kind; the parent is offered first. |
| **Changed only** / search | Changed only = keys the saved custom preset overrides relative to its parent plus unsaved edits — the same function (`slicer::differing_keys`) as the comparison, so comparing a custom preset with its parent lists exactly these keys. For a system preset it shows only unsaved edits. Search matches the setting label or key; both search all pages. |
| **Inherited from** | The row tooltip says whether the value is set in this preset or inherited from which profile of the `inherits` chain; the chain itself is shown under the actions. |

Not yet: importing bundles (`.orca_printer`, `.bbscfg`), reading the user folder of an
installed slicer, saving project overrides into a preset (planned for 0.1.9).

### Engine check

`crates/slicer/tests/preset_export_engine.rs` (opt-in, needs a real OrcaSlicer):

```sh
cargo test -p slicer --test preset_export_engine -- --ignored --nocapture
```

The test creates custom presets, exports them, places the JSON where OrcaSlicer's own import
puts it (`<datadir>/user/default/<kind>/`) and slices with the engine CLI directly
(`--datadir`); the overridden values reach the G-code and the rest comes from the parent.
The same file imported back into Slicenv slices with the same values. Checked on
OrcaSlicer 2.5.0. OrcaSlicer 2.4.2 CLI does not resolve `inherits` of a user preset given
on the command line (it reports the process as incompatible, code −17); its GUI import is
the supported path there.
