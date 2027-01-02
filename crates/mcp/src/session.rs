//! Шар інструментів: уся логіка без залежності від MCP-транспорту.
//!
//! `Session` тримає відкритий проєкт, історію undo і (ліниво) каталог профілів. Сервер лише
//! розкладає виклики `tools/call` на методи цього типу, тож той самий шар можна підключити
//! до іншого транспорту або до запущеного GUI.

use std::sync::{Arc, OnceLock};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, bail, ensure};
use crate::{layers, render};
use glam::{DQuat, DVec3, EulerRot};
use project::{
    InstanceRef, Project,
    history::{Entry, History, Selection},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use settings::{Locale, OptionDef, OptionType, PresetType, Schema};
use slicer::{Engine, Kind, Overrides, PresetStore, SliceRequest};

/// Інструменти, що змінюють проєкт або пишуть файл; без `--allow-edit` їх немає в `tools/list`.
pub const EDIT_TOOLS: &[&str] = &[
    "new_project",
    "add_model",
    "replace_model",
    "update_plates",
    "delete_plate",
    "move_to_plate",
    "duplicate_object",
    "delete_objects",
    "rename_object",
    "set_layer_ranges",
    "select_profiles",
    "transform_object",
    "arrange_plate",
    "orient_plate",
    "lay_on_face",
    "set_overrides",
    "undo",
    "redo",
    "save_project",
];

#[derive(Deserialize, JsonSchema)]
pub struct OpenArgs {
    /// Path to a `.3mf` (Bambu/Orca) or `.stl` file.
    pub path: String,
}

#[derive(Default, Deserialize, JsonSchema)]
pub struct AddModelArgs {
    /// Path to a `.stl`, `.3mf` or `.obj` file on the machine where the server runs. Pass exactly one
    /// of `path`, `url`, `data_base64`.
    pub path: Option<String>,
    /// Public `https://` URL of the model file (up to 256 MB). Local network addresses are refused.
    pub url: Option<String>,
    /// Content of an STL, 3MF or OBJ file in base64 (up to 64 MB); the format is detected from the
    /// content.
    pub data_base64: Option<String>,
    /// Object name. Default: the file name; `model` for `data_base64`.
    pub name: Option<String>,
    /// Plate number, from 1 (default 1).
    pub plate: Option<u32>,
    /// How many copies to add (1–500, default 1).
    pub count: Option<u32>,
    /// Gap between objects in mm (default 5).
    pub spacing_mm: Option<f64>,
    /// When the model does not fit on the plate, continue on the next plates and add new ones. Without
    /// it the call fails.
    pub overflow: Option<bool>,
}

/// One object, or several (copies of the same part).
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ObjectIds {
    One(u32),
    Many(Vec<u32>),
}

#[derive(Default, Deserialize, JsonSchema)]
pub struct ReplaceModelArgs {
    /// Path to a `.stl`, `.3mf` or `.obj` file on the machine where the server runs. Pass exactly one
    /// of `path`, `url`, `data_base64`.
    pub path: Option<String>,
    /// Public `https://` URL of the model file (up to 256 MB). Local network addresses are refused.
    pub url: Option<String>,
    /// Content of an STL, 3MF or OBJ file in base64 (up to 64 MB); the format is detected from the
    /// content.
    pub data_base64: Option<String>,
    /// Name of the only object in the file, used to find it in the project. Default: as in `add_model`.
    pub name: Option<String>,
    /// `id`s of the project objects that may be updated (default: all).
    pub objects: Option<Vec<u32>>,
    /// Explicit matches `{object name in the new file: project object id or [id, …]}`, for names that
    /// are empty, repeated or changed. `#N` can replace the name: the number of the object in the file,
    /// from 1.
    #[serde(default)]
    pub mapping: BTreeMap<String, ObjectIds>,
    /// Plate for objects that are new in the file (default: the plate of the first replaced object).
    pub plate: Option<u32>,
    /// When the new objects do not fit, continue on the next plates and add new ones. Without it the
    /// call fails.
    pub overflow: Option<bool>,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProfileKind {
    Machine,
    Process,
    Filament,
}

impl ProfileKind {
    fn kind(self) -> Kind {
        match self {
            Self::Machine => Kind::Machine,
            Self::Process => Kind::Process,
            Self::Filament => Kind::Filament,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct ListProfilesArgs {
    pub kind: ProfileKind,
    /// Printer the profile must be compatible with. Default: the printer of the open project.
    pub machine: Option<String>,
    /// Part of the name (case-insensitive).
    pub contains: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct GetProfileArgs {
    pub kind: ProfileKind,
    pub name: String,
    /// Exact keys to return, e.g. `["layer_height", "wall_loops"]`.
    pub keys: Option<Vec<String>>,
    /// Part of the key. Without `keys` and `contains` the whole profile is returned.
    pub contains: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ExplainArgs {
    /// Setting key, e.g. `sparse_infill_density`.
    pub key: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct GcodeArgs {
    /// A `.gcode` or `.gcode.3mf` file (its first `Metadata/plate_N.gcode` is read).
    pub path: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct SliceArgs {
    /// Plate number, from 1.
    pub plate: u32,
    /// Profile names; missing ones come from the project, then from Bambu Studio.
    pub machine: Option<String>,
    pub process: Option<String>,
    pub filament: Option<String>,
    /// Slice with another installed engine: an `id` from `list_engines`, e.g. `slicenv:rattle`. Default:
    /// the engine selected in Slicenv. The selected engine and the settings do not change. The engine
    /// must have profiles with the same names.
    pub engine: Option<String>,
}

/// How `compare_engines` aligns the settings.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CompareAlign {
    /// Every engine uses its own profile defaults: the real difference between versions, including
    /// changed defaults.
    AsIs,
    /// Keys that the engines share get the values of the first engine: the difference between the
    /// slicing algorithms alone. Keys that were not carried over are listed in `aligned.unaligned`.
    Aligned,
}

impl From<CompareAlign> for slicer::compare::AlignMode {
    fn from(value: CompareAlign) -> Self {
        match value {
            CompareAlign::AsIs => Self::AsIs,
            CompareAlign::Aligned => Self::Aligned,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct CompareEnginesArgs {
    /// Path to a `.3mf` (Bambu/Orca) or `.stl` file: every engine gets the same file, without arranging
    /// or orienting. Without it, the open project in its current state, even unsaved, with the selected
    /// profiles and changed settings.
    pub path: Option<String>,
    /// Plate number, from 1.
    pub plate: u32,
    /// Two or more engines; the first is the baseline for deltas, the config diff and aligned values.
    /// Ids from `list_engines`: `orca:2.4.2`, `bambu:02.07.01.62-…`, `slicenv:rattle`, `slicenv:blood`;
    /// `<bambu|orca>:<path to the binary>`: an explicit binary.
    pub engines: Vec<String>,
    /// Profiles, with the same names in the catalog of every engine. Default: from
    /// `Metadata/project_settings.config`; an STL needs them explicitly.
    pub machine: Option<String>,
    pub process: Option<String>,
    pub filament: Option<String>,
    /// Bed type. Default: from the project, or `Textured PEI Plate`.
    pub bed_type: Option<String>,
    /// `asis` (default) or `aligned`.
    pub align: Option<CompareAlign>,
    /// Whether to slice a 3MF saved by a version newer than the engine. Default: allowed only for
    /// OrcaSlicer with files from Bambu Studio (otherwise the engine fails with code −24).
    pub allow_newer_file: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct TransformArgs {
    /// Object `id` from `project_summary`.
    pub object: u32,
    /// Instance (copy) number, from 0 (default 0).
    pub instance: Option<usize>,
    /// Scale along the world axes around the center of the bounding box.
    pub scale: Option<[f64; 3]>,
    /// Rotation in degrees (Euler XYZ) around the center of the bounding box.
    pub rotate_deg: Option<[f64; 3]>,
    /// Shift in mm, in plate coordinates.
    pub translate: Option<[f64; 3]>,
    /// Center on the bed in XY (not together with an XY `translate`).
    pub center_on_plate: Option<bool>,
    /// Put the lowest point on the bed (Z = 0).
    pub drop_to_bed: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct FacesArgs {
    /// Object `id` from `project_summary`.
    pub object: u32,
    /// Instance (copy) number, from 0 (default 0).
    pub instance: Option<usize>,
    /// How many of the largest faces to return (default 8, at most 50).
    pub limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
pub struct LayOnFaceArgs {
    /// Object `id` from `project_summary`.
    pub object: u32,
    /// Instance (copy) number, from 0 (default 0).
    pub instance: Option<usize>,
    /// Face number from `list_faces` (for the current orientation of the object).
    pub face: Option<usize>,
    /// Or the outward normal, in plate coordinates, of the face to put on the bed: `[0, 0, 1]` turns
    /// the object upside down, `[1, 0, 0]` lays it on its +X side.
    pub normal: Option<[f64; 3]>,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ArrangePresetArg {
    Dense,
    Loose,
    QuickPrint,
    LessMovement,
}

impl From<ArrangePresetArg> for project::ArrangePreset {
    fn from(value: ArrangePresetArg) -> Self {
        match value {
            ArrangePresetArg::Dense => Self::Dense,
            ArrangePresetArg::Loose => Self::Loose,
            ArrangePresetArg::QuickPrint => Self::QuickPrint,
            ArrangePresetArg::LessMovement => Self::LessMovement,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct ArrangeArgs {
    /// Plate number, from 1.
    pub plate: u32,
    /// Gap between objects in mm (default 5).
    pub spacing_mm: Option<f64>,
    /// Arrangement mode. Without it the gap is 5 mm.
    pub preset: Option<ArrangePresetArg>,
}

impl ArrangeArgs {
    fn options(&self) -> project::ArrangeOptions {
        let mut options = project::ArrangeOptions::new(self.preset.map(Into::into).unwrap_or_default());
        if self.preset.is_none() {
            options.spacing = 5.0;
        }
        options.spacing = self.spacing_mm.unwrap_or(options.spacing);
        options
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RenderView {
    /// The view of a plate thumbnail: from the side and above.
    #[default]
    Iso,
    /// From above: shows the XY layout.
    Top,
}

#[derive(Deserialize, JsonSchema)]
pub struct RenderArgs {
    /// Plate number, from 1.
    pub plate: u32,
    /// Side of the square PNG in pixels, 128–2048 (default 768).
    pub size: Option<u32>,
    /// `iso` (default) or `top`.
    pub view: Option<RenderView>,
}

impl RenderArgs {
    pub const DEFAULT_SIZE: u32 = 768;

    pub fn size_px(&self) -> Result<u32> {
        let size = self.size.unwrap_or(Self::DEFAULT_SIZE);
        ensure!((128..=2048).contains(&size), "size must be 128 to 2048 pixels (got {size})");
        Ok(size)
    }
}

/// Named views of `render_view`, `render_layers` and `pick`.
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NamedView {
    /// The view of a plate thumbnail (the default camera of the app).
    #[default]
    Iso,
    /// From above: shows the XY layout.
    Top,
    /// From the front (from −Y): X to the right, Z up.
    Front,
    /// From the left (from −X).
    Left,
    /// From the right (from +X).
    Right,
}

impl NamedView {
    fn spec(self) -> render::ViewSpec {
        match self {
            // Ракурс в’юпорта застосунку: yaw −100°, pitch 35° (`viewer::Camera::default`).
            Self::Iso => render::ViewSpec { azimuth_deg: -100.0, elevation_deg: 35.0 },
            Self::Top => render::ViewSpec { azimuth_deg: 0.0, elevation_deg: 90.0 },
            Self::Front => render::ViewSpec { azimuth_deg: -90.0, elevation_deg: 0.0 },
            Self::Left => render::ViewSpec { azimuth_deg: 180.0, elevation_deg: 0.0 },
            Self::Right => render::ViewSpec { azimuth_deg: 0.0, elevation_deg: 0.0 },
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Iso => "iso",
            Self::Top => "top",
            Self::Front => "front",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// Загальні параметри кадру `render_view` і `pick` — однакові, тож `pick` бачить той самий
/// піксель, що й зображення.
fn frame_params(
    plate: Option<u32>,
    view: Option<NamedView>,
    azimuth_deg: Option<f64>,
    elevation_deg: Option<f64>,
    size: Option<u32>,
) -> Result<(u32, render::ViewSpec, String, u32)> {
    let size = size.unwrap_or(RenderArgs::DEFAULT_SIZE);
    ensure!(
        (render::MIN_SIZE..=render::MAX_SIZE).contains(&size),
        "size must be {} to {} pixels (got {size})",
        render::MIN_SIZE,
        render::MAX_SIZE
    );
    let (spec, name) = match (view, azimuth_deg, elevation_deg) {
        (Some(_), Some(_), _) | (Some(_), _, Some(_)) => {
            bail!("pass either view or azimuth_deg/elevation_deg, not both")
        }
        (Some(named), None, None) => (named.spec(), named.name().into()),
        (None, Some(azimuth), elevation) => (
            render::ViewSpec { azimuth_deg: azimuth, elevation_deg: elevation.unwrap_or(0.0) },
            "free".into(),
        ),
        (None, None, Some(elevation)) => (
            render::ViewSpec { azimuth_deg: 0.0, elevation_deg: elevation },
            "free".into(),
        ),
        (None, None, None) => (NamedView::Iso.spec(), "iso".into()),
    };
    Ok((plate.unwrap_or(1), spec.validate()?, name, size))
}

#[derive(Deserialize, JsonSchema)]
pub struct RenderViewArgs {
    /// Path to a `.3mf`/`.stl` file to render; without it, the open project. Read only: the open
    /// project and its undo history do not change.
    pub path: Option<String>,
    /// Plate number, from 1 (default 1).
    pub plate: Option<u32>,
    /// View: `iso` (default), `top`, `front`, `left` or `right`.
    pub view: Option<NamedView>,
    /// Free view instead of `view`: azimuth in degrees around Z (0: from +X, −90: from the front, 180:
    /// from the left).
    pub azimuth_deg: Option<f64>,
    /// Elevation in degrees (0: from the side, 90: from above; −90 to 90). Default 0.
    pub elevation_deg: Option<f64>,
    /// Side of the square PNG in pixels, 64–1024 (default 768).
    pub size: Option<u32>,
}

#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenderLayersArgs {
    /// Plate number, from 1 (default 1).
    pub plate: Option<u32>,
    /// Layer number, from 1. Default: 1 for `view: top`, the last layer for the other views.
    pub layer: Option<u32>,
    /// Height in mm instead of `layer`: selects the layer that contains it.
    pub z_mm: Option<f64>,
    /// First layer of the range `layer_from`…`layer`. Default: `top` draws one layer, the other views
    /// start from the first.
    pub layer_from: Option<u32>,
    /// `top` (default): exact view from above; `iso`, `front`, `left`, `right`: the model up to
    /// `layer`.
    pub view: Option<NamedView>,
    /// Frame one object: its `id` from `project_summary` (all its copies on the plate).
    pub object: Option<u32>,
    /// Frame a region of the bed in mm: `[x0, y0, x1, y1]`. Views other than `top` show the model cut
    /// at the region borders.
    pub region: Option<[f64; 4]>,
    /// Side of the square PNG in pixels, 64–1024 (default 768). An image that is too large for the chat
    /// is reduced: `size_px` has the real size.
    pub size: Option<u32>,
    /// Show the slice that `slice_plate` made with this engine: the same `id` from `list_engines`.
    /// Default: the slice of the engine selected in Slicenv.
    pub engine: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct PickArgs {
    /// X of the pixel in the `render_view` image (0 is the left edge).
    pub x: u32,
    /// Y of the pixel in the image (0 is the top edge).
    pub y: u32,
    /// Path to a `.3mf`/`.stl` file; without it, the open project. Use the same frame parameters as in
    /// `render_view`: the ray is built from them.
    pub path: Option<String>,
    /// Plate number, from 1 (default 1).
    pub plate: Option<u32>,
    /// View of the image: `iso` (default), `top`, `front`, `left` or `right`.
    pub view: Option<NamedView>,
    /// Azimuth of a free view in degrees (instead of `view`).
    pub azimuth_deg: Option<f64>,
    /// Elevation of a free view in degrees (instead of `view`).
    pub elevation_deg: Option<f64>,
    /// Side of the image in pixels, 64–1024 (default 768), as in `render_view`.
    pub size: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SaveArgs {
    /// Where to write the `.3mf`. Required, so the original file is never overwritten silently.
    pub path: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct PrinterArgs {
    /// Printer name from the Bambu account. Default: the first one online.
    pub printer: Option<String>,
}

/// Where the override lives: on top of the selected profiles, or in the 3MF itself (object, plate).
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OverrideScope {
    Process,
    Filament,
    Machine,
    Object,
    Plate,
}

impl OverrideScope {
    fn name(self) -> &'static str {
        match self {
            Self::Process => "process",
            Self::Filament => "filament",
            Self::Machine => "machine",
            Self::Object => "object",
            Self::Plate => "plate",
        }
    }

    fn preset(self) -> Option<PresetType> {
        match self {
            Self::Process => Some(PresetType::Process),
            Self::Filament => Some(PresetType::Filament),
            Self::Machine => Some(PresetType::Machine),
            Self::Object | Self::Plate => None,
        }
    }
}

/// Налаштування пластини в `model_settings.config`, які CLI рушія справді застосовує
/// (перевірено на OrcaSlicer 2.4.2). `spiral_mode` пластини CLI ігнорує — лише `process`.
pub const PLATE_KEYS: &[&str] = &["curr_bed_type", "print_sequence"];

/// Ключі об’єкта, які `clear` лишає: призначення філаменту — не перевизначення налаштувань.
fn keeps_on_clear(key: &str) -> bool {
    settings::is_metadata_key(key) || key == "extruder"
}

#[derive(Deserialize, JsonSchema)]
pub struct SetOverridesArgs {
    /// `process` / `filament` / `machine`: on top of the selected profiles, like edits in the app
    /// Settings (no undo); `object`: settings of one object in the 3MF; `plate`: settings of a plate
    /// (`curr_bed_type`, `print_sequence`). `object` and `plate` can be undone.
    pub scope: OverrideScope,
    /// Object `id` from `project_summary` (for `scope: object`).
    pub object: Option<u32>,
    /// Plate number, from 1 (for `scope: plate`).
    pub plate: Option<u32>,
    /// `{key: value}`. Strings as in Bambu profiles (`"0.2"`, `"15%"`), numbers and `true`/`false`; a
    /// vector key takes an array or a single value. `null` resets the key.
    #[serde(default)]
    pub values: BTreeMap<String, Value>,
    /// First reset all overrides of this scope (an object keeps its `extruder`).
    pub clear: Option<bool>,
}

#[derive(Default, Deserialize, JsonSchema)]
pub struct GetOverridesArgs {
    /// Only one scope; without it, all of them.
    pub scope: Option<OverrideScope>,
    /// For `scope: object`: only this object.
    pub object: Option<u32>,
    /// For `scope: plate`: only this plate.
    pub plate: Option<u32>,
}

/// `null` і відсутній ключ — різне: перше скидає значення, друге лишає як є.
fn nullable<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

#[derive(Default, Deserialize, JsonSchema)]
pub struct NewPlateArg {
    /// Plate name.
    pub name: Option<String>,
    /// Bed type, e.g. `Textured PEI Plate`; without it, the one from the printer settings.
    pub bed_type: Option<String>,
    pub locked: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct PlateChangeArg {
    /// Plate number, from 1 (before `order` is applied).
    pub plate: u32,
    /// New name; an empty string removes it.
    pub name: Option<String>,
    /// Bed type; `null` means the one from the printer settings.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<String>")]
    pub bed_type: Option<Option<String>>,
    /// A locked plate accepts no changes; `false` together with `name` or `bed_type` unlocks and
    /// changes it.
    pub locked: Option<bool>,
}

#[derive(Default, Deserialize, JsonSchema)]
pub struct UpdatePlatesArgs {
    /// Plates to add; they are numbered after the existing ones, in this order.
    #[serde(default)]
    pub add: Vec<NewPlateArg>,
    /// Changes to the name, bed type or lock of existing plates.
    #[serde(default)]
    pub update: Vec<PlateChangeArg>,
    /// New order: the numbers of all plates, including added ones, e.g. `[3, 1, 2]` puts the third
    /// plate first. Objects move with their plate.
    pub order: Option<Vec<u32>>,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PlateObjects {
    /// Delete them with the plate.
    Delete,
    /// Move them to free space on `to_plate`.
    Move,
}

#[derive(Deserialize, JsonSchema)]
pub struct DeletePlateArgs {
    /// Plate number, from 1. The numbers of the plates after it decrease by one.
    pub plate: u32,
    /// What to do with the objects of the plate: `delete` or `move`. Required for a plate that is not
    /// empty.
    pub objects: Option<PlateObjects>,
    /// For `objects: move`: the target plate (its number before the deletion).
    pub to_plate: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct MoveArg {
    /// Object `id` from `project_summary`.
    pub object: u32,
    /// Instance (copy) number, from 0; without it, all copies of the object.
    pub instance: Option<usize>,
    /// Number of the target plate, from 1.
    pub plate: u32,
}

#[derive(Deserialize, JsonSchema)]
pub struct MoveToPlateArgs {
    /// What to move where, e.g. `[{"object": 2, "plate": 2}, {"object": 3, "plate": 3}]`.
    pub moves: Vec<MoveArg>,
    /// Add the plates that are missing (numbered right after the existing ones). Without it the call
    /// fails.
    pub create_plates: Option<bool>,
    /// Gap between objects in mm (default 5).
    pub spacing_mm: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DuplicateArgs {
    /// Object `id` from `project_summary`.
    pub object: u32,
    /// Number of the instance to copy, from 0 (default 0).
    pub instance: Option<usize>,
    /// How many copies to add (1–500, default 1).
    pub count: Option<u32>,
    /// Plate for the copies (default: the same plate).
    pub plate: Option<u32>,
    /// `true`: separate objects with their own settings; otherwise copies of the same object that share
    /// its settings.
    pub separate: Option<bool>,
    /// Gap between objects in mm (default 5).
    pub spacing_mm: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ObjectArg {
    /// Object `id` from `project_summary`.
    pub object: u32,
    /// Instance (copy) number, from 0; without it, the object with all its copies.
    pub instance: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DeleteObjectsArgs {
    /// What to delete. After a copy is deleted, the numbers of the later copies of the object shift.
    pub objects: Vec<ObjectArg>,
}

#[derive(Deserialize, JsonSchema)]
pub struct RenameObjectArgs {
    /// Object `id` from `project_summary`.
    pub object: u32,
    pub name: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct LayerRangeArg {
    /// Lower limit, in mm from the bottom of the object.
    pub min_z: f64,
    /// Upper limit in mm.
    pub max_z: f64,
    /// `{key: value}` as in `set_overrides`; only keys that work for a part of the height, e.g.
    /// `wall_loops`, `sparse_infill_density`, `layer_height`. Without `layer_height` the current layer
    /// height of the object is written: the engine requires it in every range.
    pub values: BTreeMap<String, Value>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetLayerRangesArgs {
    /// Object `id` from `project_summary`; all copies of the object share its ranges.
    pub object: u32,
    /// The full new list, replacing the current one; `[]` removes all ranges. Ranges must not overlap.
    pub ranges: Vec<LayerRangeArg>,
}

#[derive(Default, Deserialize, JsonSchema)]
pub struct SelectProfilesArgs {
    /// Printer profile from `list_profiles`. A new printer brings its default process and filament.
    pub machine: Option<String>,
    /// Process profile compatible with the printer.
    pub process: Option<String>,
    /// Filament profile compatible with the printer.
    pub filament: Option<String>,
    /// Discard unsaved edits of the profiles being replaced. Without it the call fails when there are
    /// such edits.
    pub discard_edits: Option<bool>,
}

struct Loaded {
    project: Project,
    path: PathBuf,
    dirty: bool,
}

struct Presets {
    engine: Option<Engine>,
    store: Arc<PresetStore>,
}

/// Нарізка пластини, з якої малює `render_layers`.
pub enum SlicedPlate {
    /// G-code поточного стану (хост сам стежить за змінами).
    Fresh(PathBuf),
    /// Пластину нарізано, але відтоді щось змінилося.
    Stale,
    /// Нарізка цієї сесії: чинна, доки проєкт і налаштування ті самі.
    Of(Box<SliceBasis>, PathBuf),
}

/// Стан сесії, з якого зроблено нарізку.
#[derive(Clone, PartialEq)]
pub struct SliceBasis {
    project: Project,
    selection: Option<slicer::Selection>,
    overrides: Overrides,
}

impl SliceBasis {
    pub fn new(project: Project, selection: Option<slicer::Selection>, overrides: Overrides) -> Self {
        Self { project, selection, overrides }
    }

    /// Чи дав би цей стан той самий G-code.
    pub fn matches(&self, project: &Project, selection: &slicer::Selection, overrides: &Overrides) -> bool {
        self.selection.as_ref() == Some(selection) && self.overrides == *overrides && self.project == *project
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    pub fn selection(&self) -> Option<&slicer::Selection> {
        self.selection.as_ref()
    }

    pub fn overrides(&self) -> &Overrides {
        &self.overrides
    }
}

/// Принтер → профілі, які вибираються разом із ним.
pub type MachineDefaults = Box<dyn Fn(&str) -> slicer::Selection + Send>;

pub struct Session {
    allow_edit: bool,
    loaded: Option<Loaded>,
    history: History,
    presets: Option<Presets>,
    /// Схема параметрів хоста (застосунок знає свою); інакше — за рушієм каталогу профілів.
    schema: Option<&'static Schema>,
    /// Вибір профілів хоста; без нього — з проєкту, далі з Bambu Studio.
    selection: Option<slicer::Selection>,
    /// Вибір, який приносить новий принтер; у застосунку — ще й «Мої філаменти».
    machine_defaults: Option<MachineDefaults>,
    /// Правки поверх профілів (`set_overrides` з `process`/`filament`/`machine`); ідуть у нарізку.
    overrides: Overrides,
    /// Нарізані пластини за номером.
    sliced: BTreeMap<u32, SlicedPlate>,
    /// Журнал змін чату самостійної сесії (`slicenv-mcp`); у застосунку його веде хост.
    changes: Option<crate::changes::Ledger>,
}

fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn vec3(v: DVec3) -> Value {
    json!([r2(v.x), r2(v.y), r2(v.z)])
}

pub(crate) fn check_ext(path: &str, allowed: &[&str]) -> Result<PathBuf> {
    let p = PathBuf::from(path);
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    ensure!(
        allowed.contains(&ext.as_str()),
        "expected a {} file (got “{path}”)",
        allowed.join("/")
    );
    Ok(p)
}

fn duration_json(d: Option<std::time::Duration>) -> Value {
    d.map_or(Value::Null, |d| json!(d.as_secs()))
}

pub(crate) fn schemas() -> &'static [(&'static str, Schema)] {
    static SCHEMAS: OnceLock<Vec<(&'static str, Schema)>> = OnceLock::new();
    SCHEMAS.get_or_init(|| {
        [("bambu", Schema::load()), ("orca", Schema::load_orca()), ("blood", Schema::load_blood())]
            .into_iter()
            .filter_map(|(name, schema)| Some((name, schema.ok()?)))
            .collect()
    })
}

/// Запобіжники налаштувань (`settings::guard`) на конфігу проєкту 3MF: той самий перелік, що
/// й блок «Зауваження» в доці «Друк», лише читання. Конфіг 3MF плаский (принтер, філаменти й
/// процес разом), філамент — перший. Схема OrcaSlicer: ширини ліній там і числа, і відсотки.
/// Без конфігу (STL) — порожньо.
fn settings_check(config: &serde_json::Map<String, Value>) -> Value {
    let Some((_, schema)) = schemas().iter().find(|(name, _)| *name == "orca") else {
        return json!([]);
    };
    let bed = config.get("curr_bed_type").and_then(Value::as_str);
    let checks_bed = config
        .get("printer_model")
        .and_then(Value::as_str)
        .is_some_and(|m| m.starts_with("Bambu Lab"));
    let issues = settings::guard::check(&settings::guard::Inputs {
        schema,
        machine: config,
        filament: config,
        process: config,
        bed_type: bed,
        checks_bed,
    });
    Value::Array(
        issues
            .iter()
            .map(|issue| {
                let mut v = serde_json::to_value(issue).unwrap_or_default();
                if let Some(o) = v.as_object_mut() {
                    o.insert("message".into(), json!(issue.message()));
                }
                v
            })
            .collect(),
    )
}

/// Схожі ключі для підказки, коли ключ не знайдено.
fn similar_keys(key: &str) -> Vec<&'static str> {
    let mut out: Vec<&str> = schemas()
        .iter()
        .flat_map(|(_, s)| s.options.keys())
        .map(String::as_str)
        .filter(|k| k.contains(key) || key.contains(*k))
        .collect();
    out.sort_unstable();
    out.dedup();
    out.truncate(10);
    out
}

impl Session {
    pub fn new(allow_edit: bool) -> Self {
        Self {
            allow_edit,
            loaded: None,
            history: History::default(),
            presets: None,
            schema: None,
            selection: None,
            machine_defaults: None,
            overrides: Overrides::default(),
            sliced: BTreeMap::new(),
            changes: None,
        }
    }

    /// Snapshot of the host project; shared mesh data stays Arc-backed.
    pub fn from_project(project: Project, path: PathBuf, dirty: bool, allow_edit: bool) -> Self {
        let mut session = Self::new(allow_edit);
        session.loaded = Some(Loaded {
            project,
            path,
            dirty,
        });
        session
    }

    pub fn into_project(self) -> Option<(Project, PathBuf, bool)> {
        self.loaded.map(|l| (l.project, l.path, l.dirty))
    }

    /// Історія проєкту хоста: сесія, що переживає виклики, скасовує й давніші правки.
    pub fn with_history(mut self, history: History) -> Self {
        self.history = history;
        self
    }

    /// Забирає історію назад у хост (перед [`Self::into_project`]).
    pub fn take_history(&mut self) -> History {
        std::mem::take(&mut self.history)
    }

    /// Підставляє готовий каталог профілів (тести, нестандартні встановлення).
    pub fn with_store(mut self, store: PresetStore) -> Self {
        self.presets = Some(Presets {
            engine: None,
            store: Arc::new(store),
        });
        self
    }

    /// Рушій і каталог хоста: застосунок не шукає їх заново на кожен виклик.
    pub fn with_presets(mut self, engine: Option<Engine>, store: Arc<PresetStore>) -> Self {
        self.presets = Some(Presets { engine, store });
        self
    }

    /// Стан налаштувань хоста: схема, вибрані профілі та правки поверх них.
    pub fn with_settings(
        mut self,
        schema: &'static Schema,
        selection: Option<slicer::Selection>,
        overrides: Overrides,
    ) -> Self {
        self.schema = Some(schema);
        self.selection = selection;
        self.overrides = overrides;
        self
    }

    /// Нарізки хоста: з них малює `render_layers`.
    pub fn with_sliced(mut self, plates: impl IntoIterator<Item = (u32, SlicedPlate)>) -> Self {
        self.sliced = plates.into_iter().collect();
        self
    }

    pub fn slice_basis(&self) -> Result<SliceBasis> {
        Ok(SliceBasis {
            project: self.loaded()?.project.clone(),
            selection: self.selection.clone(),
            overrides: self.overrides.clone(),
        })
    }

    /// Запам’ятовує нарізку сесії; `value` — відповідь `slice_plate`.
    pub(crate) fn record_slice(&mut self, basis: SliceBasis, value: &Value) {
        let plate = value["plate"].as_u64().and_then(|n| u32::try_from(n).ok());
        if let (Some(plate), Some(archive)) = (plate, value["gcode_3mf"].as_str()) {
            let gcode = Path::new(archive).with_file_name(format!("plate_{plate}.gcode"));
            self.sliced.insert(plate, SlicedPlate::Of(Box::new(basis), gcode));
        }
    }

    /// Рушій, яким ріже `slice_plate` без `engine`.
    pub fn active_engine(&self) -> Option<Engine> {
        match &self.presets {
            Some(presets) => presets.engine.clone(),
            None => Engine::startup().ok(),
        }
    }

    /// Установлені рушії без шляхів.
    pub fn list_engines(&self) -> Result<Value> {
        let active = self.active_engine();
        Ok(crate::engines::list_json(&slicer::installed::list(active.as_ref()), active.as_ref()))
    }

    /// Рушій за `id` зі списку; `None` — це і є активний. Питає версії в рушіїв: не на UI-потоці.
    pub fn other_engine(&self, id: &str) -> Result<Option<Engine>> {
        let active = self.active_engine();
        let list = slicer::installed::list(active.as_ref());
        let found = &slicer::installed::find(&list, id)?.engine;
        Ok((!active.is_some_and(|a| slicer::installed::same_engine(&a, found))).then(|| found.clone()))
    }

    /// G-code нарізки, яку показує `render_layers`, і `id` її рушія.
    fn shown_gcode(&self, plate: u32, engine: Option<&str>) -> Result<(PathBuf, Option<String>)> {
        if let Some(id) = engine
            && let Some(other) = self.other_engine(id)?
        {
            let project = &self.loaded()?.project;
            ensure!(project.plates.iter().any(|p| p.index == plate), "no plate {plate}");
            return Ok((crate::engines::sliced(&other, id, plate, &self.slice_basis()?)?, Some(id.to_owned())));
        }
        let gcode = self.sliced_gcode(plate).map_err(|err| {
            let others = self.slice_basis().map(|basis| crate::engines::others(plate, &basis)).unwrap_or_default();
            if others.is_empty() {
                return err;
            }
            anyhow::anyhow!("{err}. It is sliced with other engines: pass engine “{}” to see that slice", others.join("” or “"))
        })?;
        Ok((gcode, self.active_engine().map(|e| slicer::installed::id_of(&e))))
    }

    /// G-code чинної нарізки пластини активним рушієм.
    fn sliced_gcode(&self, plate: u32) -> Result<PathBuf> {
        let project = &self.loaded()?.project;
        ensure!(project.plates.iter().any(|p| p.index == plate), "no plate {plate}");
        let fresh = match self.sliced.get(&plate) {
            None => bail!("plate {plate} is not sliced: call slice_plate first"),
            Some(SlicedPlate::Fresh(gcode)) => Some(gcode),
            Some(SlicedPlate::Of(basis, gcode)) if **basis == self.slice_basis()? => Some(gcode),
            Some(_) => None,
        };
        fresh.cloned().with_context(|| {
            format!("the slice of plate {plate} is out of date: the project or settings changed. Call slice_plate first")
        })
    }

    /// Виконує інструмент і записує, що він змінив у налаштуваннях друку.
    pub(crate) fn run_tracked(
        &mut self,
        name: &str,
        operation: crate::host::Operation,
    ) -> Result<Value> {
        // `open_project` і `new_project` починають інший проєкт: порівнювати нема з чим.
        let fresh = ["open_project", "new_project"].contains(&name);
        if !fresh && !EDIT_TOOLS.contains(&name) {
            return operation(self);
        }
        let mut before = self.settings_state();
        let base = match name {
            "select_profiles" => self.base_selection().ok().flatten(),
            _ => None,
        };
        let result = operation(self);
        if fresh {
            let value = result?;
            // Вибір профілів сесії лишається, а з ним і записи про нього.
            let carried = self.changes.take().unwrap_or_default().carried();
            let mut changes = self.project().map(crate::changes::Ledger::read).unwrap_or_default();
            changes.inherit(carried, |_| false);
            self.changes = Some(changes);
            return Ok(value);
        }
        // Інструмент міг упасти, вже щось змінивши: записується й тоді.
        let after = self.settings_state();
        if before.selection.is_none() && after.selection.is_some() {
            before.selection = base;
        }
        let mut changes = self.changes.take().unwrap_or_default();
        changes.record(&before, &after, &self.bases());
        self.changes = Some(changes);
        result
    }

    fn settings_state(&self) -> crate::changes::Settings {
        crate::changes::Settings {
            project: self.project().cloned(),
            selection: self.selection.clone(),
            overrides: self.overrides.clone(),
            from_file: true,
        }
    }

    fn bases(&self) -> crate::changes::Bases<'_> {
        crate::changes::Bases::new(self.presets.as_ref().map(|p| &*p.store))
    }

    pub fn with_machine_defaults(mut self, defaults: MachineDefaults) -> Self {
        self.machine_defaults = Some(defaults);
        self
    }

    /// Вибрані профілі: хоста або `select_profiles`; `None` — діють профілі проєкту.
    pub fn selection(&self) -> Option<&slicer::Selection> {
        self.selection.as_ref()
    }

    /// Відкритий проєкт (знімок хоста), якщо є.
    pub fn project(&self) -> Option<&Project> {
        self.loaded.as_ref().map(|l| &l.project)
    }

    /// Об’єкти пластини в тому ж форматі, що `project_summary`; немає пластини — помилка.
    pub fn plate_objects(&self, plate: u32) -> Result<Value> {
        let p = &self.loaded()?.project;
        let pl = p
            .plates
            .iter()
            .find(|pl| pl.index == plate)
            .with_context(|| format!("no plate {plate}"))?;
        pl.objects
            .iter()
            .map(|k| instance_info(p, *k))
            .collect::<Result<Vec<_>>>()
            .map(Value::from)
    }

    /// Правки поверх профілів, які піде в `slice_plate`.
    pub fn preset_overrides(&self) -> &Overrides {
        &self.overrides
    }

    fn loaded(&self) -> Result<&Loaded> {
        self.loaded
            .as_ref()
            .context("no project is open: call open_project first")
    }

    fn presets(&mut self) -> Result<&Presets> {
        if self.presets.is_none() {
            // Той самий рушій, що й у застосунку: активний з engines.json, системний,
            // а потім встановлений менеджером Slicenv (профілі — з його бібліотеки).
            let engine = Engine::startup().ok();
            let store = match &engine {
                Some(e) => PresetStore::open_for_engine(e).or_else(|_| PresetStore::open_default()),
                None => PresetStore::open_default(),
            }
            .context("could not open the profile directory")?;
            self.presets = Some(Presets {
                engine,
                store: Arc::new(store),
            });
        }
        Ok(self.presets.as_ref().unwrap())
    }

    // ---------- читання ----------

    pub fn open_project(&mut self, args: OpenArgs) -> Result<Value> {
        let path = check_ext(&args.path, &["3mf", "stl"])?;
        let project = Project::load(&path)
            .with_context(|| format!("could not open {}", path.display()))?;
        self.loaded = Some(Loaded {
            project,
            path,
            dirty: false,
        });
        self.history.clear();
        // Новий файл приносить свої профілі, як у застосунку.
        self.selection = None;
        self.project_summary()
    }

    /// Порожній проєкт з однією пластиною. Застосунок ставить його в нову вкладку; тут він заміняє
    /// відкритий, тому незбережених змін не відкидає.
    pub fn new_project(&mut self) -> Result<Value> {
        ensure!(self.allow_edit, "editing is disabled: start the server with --allow-edit");
        ensure!(
            !self.loaded.as_ref().is_some_and(|l| l.dirty),
            "the open project has unsaved changes: call save_project first"
        );
        let mut project = Project::default();
        project.add_plate("")?;
        self.loaded = Some(Loaded { project, path: PathBuf::new(), dirty: false });
        self.history.clear();
        self.project_summary()
    }

    pub fn project_summary(&self) -> Result<Value> {
        let l = self.loaded()?;
        let p = &l.project;
        let mut plates = Vec::new();
        for plate in &p.plates {
            let objects = plate
                .objects
                .iter()
                .map(|k| instance_info(p, *k))
                .collect::<Result<Vec<_>>>()?;
            plates.push(json!({
                "index": plate.index, "name": plate.name, "locked": plate.locked,
                "bed_type": plate.bed_type, "objects": objects,
            }));
        }
        let mut unplaced = Vec::new();
        for o in &p.objects {
            for (instance, i) in o.instances.iter().enumerate() {
                if i.plate.is_none() {
                    unplaced.push(instance_info(
                        p,
                        InstanceRef {
                            object: o.id,
                            instance,
                        },
                    )?);
                }
            }
        }
        let profiles = slicer::project_selection(&l.path).map(|s| selection_json(&s));
        let layer_ranges: Vec<_> = p
            .objects
            .iter()
            .filter(|o| p.object_layer_ranges(o.id).is_some_and(|r| !r.is_empty()))
            .map(|o| layer_ranges_info(p, o.id))
            .collect::<Result<_>>()?;
        Ok(json!({
            "path": l.path, "unsaved_changes": l.dirty, "plates": plates, "unplaced": unplaced,
            "layer_ranges": layer_ranges, "profiles": profiles,
            "selected_profiles": self.selection.as_ref().map(selection_json), 
            "can_undo": self.history.undo_label().map(crate::english::text), "can_redo": self.history.redo_label().map(crate::english::text),
            "settings_check": settings_check(&p.config),
        }))
    }

    pub fn list_profiles(&mut self, args: ListProfilesArgs) -> Result<Value> {
        let machine = match args.machine {
            Some(m) => m,
            None => self.machine().unwrap_or_default(),
        };
        let kind = args.kind.kind();
        ensure!(
            kind == Kind::Machine || !machine.is_empty(),
            "pass machine or open a project with a printer"
        );
        let needle = args.contains.map(|s| s.to_lowercase());
        let store = &self.presets()?.store;
        let names: Vec<&str> = store
            .compatible(kind, &machine)
            .into_iter()
            .map(|p| p.name.as_str())
            .filter(|n| needle.as_ref().is_none_or(|s| n.to_lowercase().contains(s)))
            .collect();
        Ok(json!({"kind": kind.dir(), "machine": machine, "count": names.len(), "names": names}))
    }

    pub fn get_profile(&mut self, args: GetProfileArgs) -> Result<Value> {
        let mut values = self
            .presets()?
            .store
            .flatten(args.kind.kind(), &args.name)?;
        let total = values.len();
        let needle = args.contains.map(|s| s.to_lowercase());
        if args.keys.is_some() || needle.is_some() {
            values.retain(|k, _| {
                args.keys.as_ref().is_some_and(|keys| keys.contains(k))
                    || needle
                        .as_ref()
                        .is_some_and(|s| k.to_lowercase().contains(s))
            });
        }
        Ok(
            json!({"name": args.name, "total_keys": total, "returned": values.len(), "values": values}),
        )
    }

    pub fn explain_setting(&self, args: ExplainArgs) -> Result<Value> {
        for (source, schema) in schemas() {
            let Some(o) = schema.options.get(&args.key) else {
                continue;
            };
            let text = |t: &str| t.replace("%%", "%");
            let label = |locale| match o.full_label(locale) {
                "" => o.label(locale),
                full => full,
            };
            return Ok(json!({
                "key": args.key, "source": source,
                "label": label(Locale::En), "label_uk": label(Locale::Uk),
                "description": text(o.description(Locale::En)), "description_uk": text(o.description(Locale::Uk)),
                "category": o.category(Locale::En), "type": format!("{:?}", o.kind),
                "unit": o.sidetext(Locale::En), "min": o.min, "max": o.max, "default": o.default,
                "enum_values": o.enum_values, "enum_labels": o.enum_labels(Locale::En).collect::<Vec<_>>(),
                "mode": format!("{:?}", o.mode),
                "can_override_per_object": o.can_override_object(),
                "documentation_url": o.documentation_url(),
            }));
        }
        bail!(
            "unknown key “{}”; similar keys: {:?}",
            args.key,
            similar_keys(&args.key)
        )
    }

    pub fn gcode_stats(&self, args: GcodeArgs) -> Result<Value> {
        let path = check_ext(&args.path, &["gcode", "3mf"])?;
        gcode_stats_value(&path)
    }

    /// Готує нарізку під блокуванням сесії; сам запуск (`SliceJob::run`) можна робити поза нею.
    pub fn prepare_slice(&mut self, args: SliceArgs) -> Result<SliceJob> {
        crate::plate_fit::check_plate(&self.loaded()?.project, args.plate)?;
        if let Some(id) = args.engine.clone()
            && let Some(engine) = self.other_engine(&id)?
        {
            return self.prepare_other(args, id, engine);
        }
        let base = self.base_selection()?;
        let overrides = self.overrides.clone();
        let presets = self.presets()?;
        let engine = presets
            .engine
            .clone()
            .context("no slicing engine found: install Bambu Studio or OrcaSlicer, or set BAMBU_STUDIO / ORCA_SLICER")?;
        let store = presets.store.clone();
        let mut sel = base.unwrap_or_else(|| slicer::Selection {
            machine: String::new(),
            process: String::new(),
            filament: String::new(),
            bed_type: slicer::BED_TYPES[0].into(),
        });
        for (slot, kind, value) in [
            (&mut sel.machine, Kind::Machine, args.machine),
            (&mut sel.process, Kind::Process, args.process),
            (&mut sel.filament, Kind::Filament, args.filament),
        ] {
            if let Some(name) = value {
                ensure!(
                    store.get(kind, &name).is_some(),
                    "no {} profile “{name}”",
                    kind.dir()
                );
                *slot = name;
            }
            ensure!(
                !slot.is_empty(),
                "no {} profile is selected: pass it explicitly",
                kind.dir()
            );
        }
        // Нарізаємо поточний (можливо, відредагований) стан, а не файл на диску.
        let project = &self.loaded()?.project;
        let input = engine_input(project)?;
        let volume = crate::plate_fit::build_volume(&store, &sel, &overrides);
        // Як у GUI (Workspace::start_slice): 3MF з Bambu Studio в Orca інакше падає з −24.
        let allow_newer_file =
            engine.kind == slicer::EngineKind::Orca && project.from_bambu_studio();
        Ok(SliceJob {
            engine,
            store,
            plate: args.plate,
            input,
            selection: sel,
            overrides,
            allow_newer_file,
            project: project.clone(),
            volume,
            other: None,
        })
    }

    /// Профілі, вибрані для нарізки, під своїми назвами: чи є вони в іншому рушії, каже
    /// [`crate::engines::check_profiles`], а [`Self::base_selection`] підставив би схожі.
    fn named_selection(&mut self, machine: Option<String>, process: Option<String>, filament: Option<String>) -> slicer::Selection {
        let file = || self.loaded.as_ref().and_then(|l| slicer::project_selection(&l.path));
        let named = self.selection.clone().or_else(file);
        let mut sel = named.or_else(|| self.presets().ok()?.store.studio_selection()).unwrap_or_else(|| slicer::Selection {
            machine: String::new(),
            process: String::new(),
            filament: String::new(),
            bed_type: slicer::BED_TYPES[0].into(),
        });
        for (slot, value) in [(&mut sel.machine, machine), (&mut sel.process, process), (&mut sel.filament, filament)] {
            if let Some(name) = value {
                *slot = name;
            }
        }
        sel
    }

    /// Нарізка рушієм, якого не вибрано: його каталог профілів і лише ті правки, які він приймає.
    fn prepare_other(&mut self, args: SliceArgs, id: String, engine: Engine) -> Result<SliceJob> {
        let selection = self.named_selection(args.machine, args.process, args.filament);
        let store = crate::engines::store(&engine, &id)?;
        crate::engines::check_profiles(&store, &id, &selection)?;
        let basis = self.slice_basis()?;
        let fitted = crate::engines::fit(&engine, &id, &self.loaded()?.project, &self.overrides)?;
        let input = engine_input(&fitted.project)?;
        let volume = crate::plate_fit::build_volume(&store, &selection, &fitted.overrides);
        Ok(SliceJob {
            allow_newer_file: engine.kind == slicer::EngineKind::Orca && fitted.project.from_bambu_studio(),
            engine,
            store: Arc::new(store),
            plate: args.plate,
            input,
            selection,
            overrides: fitted.overrides,
            project: fitted.project,
            volume,
            other: Some(OtherEngine { id, notes: fitted.notes, basis }),
        })
    }

    /// `compare_engines` без `path`: поточна пластина, вибрані профілі й правки, пристосовані до
    /// кожного рушія так само, як у `slice_plate` з `engine`.
    pub fn prepare_compare(&mut self, args: CompareEnginesArgs) -> Result<CompareJob> {
        enough_engines(&args)?;
        crate::plate_fit::check_plate(&self.loaded()?.project, args.plate)?;
        let mut selection = self.named_selection(args.machine, args.process, args.filament);
        set_bed_type(&mut selection, args.bed_type.as_deref())?;
        for (kind, name) in [("machine", &selection.machine), ("process", &selection.process), ("filament", &selection.filament)] {
            ensure!(!name.is_empty(), "no {kind} profile is selected: pass it explicitly");
        }
        let mut engines = slicer::compare::resolve_engines(&args.engines)?;
        let project = &self.loaded()?.project;
        let (mut inputs, mut notes) = (Vec::new(), Vec::new());
        for chosen in &mut engines {
            let fitted = crate::engines::fit(&chosen.engine, &chosen.spec, project, &self.overrides)?;
            let input = engine_input(&fitted.project)?;
            chosen.input = Some(input.to_path_buf());
            chosen.overrides = fitted.overrides;
            inputs.push(input);
            notes.push(fitted.notes);
        }
        let request = slicer::compare::CompareRequest {
            input: inputs[0].to_path_buf(),
            plate: args.plate,
            engines,
            selection,
            align: args.align.map(Into::into).unwrap_or_default(),
            allow_newer_file: args.allow_newer_file,
        };
        Ok(CompareJob { request, notes, _inputs: inputs })
    }

    pub fn printer_status(&self, args: PrinterArgs) -> Result<Value> {
        crate::status::printer_status(args.printer.as_deref())
    }

    // ---------- CPU-рендер (render_view / pick, IDEAS п. 15) ----------

    /// Стіл для кадру: вибраного принтера, для файлу `path` — принтера з нього, інакше
    /// `printable_area` конфігу проєкту, інакше 256 мм.
    fn bed_for_view(
        &mut self,
        path: Option<&Path>,
        printable: Option<([f64; 2], [f64; 2])>,
    ) -> Result<([f64; 2], [f64; 2])> {
        let machine = match path {
            Some(path) => slicer::project_selection(path).map(|s| s.machine),
            None => self.machine(),
        };
        if let Some(machine) = machine {
            if let Some(bed) = self.presets().ok().and_then(|p| p.store.bed_bounds(&machine)) {
                return Ok(bed);
            }
        }
        Ok(printable.unwrap_or(([0.0; 2], [project::BED_SIZE; 2])))
    }

    /// Растеризує пластину для render_view/pick: проєкт із шляху (лише читання) або відкритий.
    /// Позичка проєкту живе в поверненому кадрі, тож стіл шукається до неї.
    fn view_frame(
        &mut self,
        path: Option<&str>,
        plate: u32,
        spec: render::ViewSpec,
        size: u32,
    ) -> Result<RenderFrame<'_>> {
        let (loaded, printable, file) = match path {
            Some(p) => {
                let file = check_ext(p, &["3mf", "stl"])?;
                let project = Project::load(&file)
                    .with_context(|| format!("could not open {}", file.display()))?;
                let printable = render::printable_area(&project.config);
                (Some(project), printable, file)
            }
            None => {
                let l = self.loaded()?;
                (
                    None,
                    render::printable_area(&l.project.config),
                    l.path.clone(),
                )
            }
        };
        let bed = self.bed_for_view(loaded.is_some().then_some(file.as_path()), printable)?;
        let project = match loaded {
            Some(p) => RenderProject::Loaded(Box::new(p)),
            None => RenderProject::Open(&self.loaded()?.project),
        };
        let rendered = render::render_plate(project.get(), plate, bed, spec, size)?;
        Ok(RenderFrame {
            project,
            rendered,
            bed,
            file,
        })
    }

    /// Кадр пластини на CPU: PNG (у `image_base64`, з нього сервер робить image-контент) і
    /// JSON із камерою, щоб `pick` — чи сам агент — відтворив промінь будь-якого пікселя.
    pub fn render_view(&mut self, args: RenderViewArgs) -> Result<Value> {
        let (plate, spec, view, size) = frame_params(
            args.plate,
            args.view,
            args.azimuth_deg,
            args.elevation_deg,
            args.size,
        )?;
        let started = std::time::Instant::now();
        let frame = self.view_frame(args.path.as_deref(), plate, spec, size)?;
        let RenderFrame { project, rendered, bed, file } = frame;
        let png = render::png_bytes(&rendered.frame)?;
        let mut objects = Vec::new();
        for (n, key) in rendered.instances.iter().enumerate() {
            let mut info = instance_info(project.get(), *key)?;
            info["color"] = json!(rendered.colors[n]);
            objects.push(info);
        }
        use base64::Engine as _;
        Ok(json!({
            "image_base64": base64::engine::general_purpose::STANDARD.encode(png),
            "plate": plate, "size_px": size, "view": view,
            "azimuth_deg": spec.azimuth_deg, "elevation_deg": spec.elevation_deg,
            "camera": rendered.camera.json(),
            "bed_mm": {"min": bed.0, "max": bed.1},
            "objects": objects, "triangles": rendered.triangles,
            "render_ms": started.elapsed().as_millis() as u64,
            "source": file,
        }))
    }

    /// Шари чинної нарізки: PNG (у `image_base64`) і JSON з типами ліній. `max_base64` — скільки символів
    /// може займати зображення: кадр втрачає затінення, далі зменшується.
    pub fn render_layers(&mut self, args: RenderLayersArgs, max_base64: Option<usize>) -> Result<Value> {
        let started = std::time::Instant::now();
        let plate = args.plate.unwrap_or(1);
        let mut size = args.size.unwrap_or(RenderArgs::DEFAULT_SIZE);
        ensure!(
            (render::MIN_SIZE..=render::MAX_SIZE).contains(&size),
            "size must be {} to {} pixels (got {size})",
            render::MIN_SIZE,
            render::MAX_SIZE
        );
        ensure!(args.layer.is_none() || args.z_mm.is_none(), "pass either layer or z_mm, not both");
        ensure!(args.object.is_none() || args.region.is_none(), "pass either object or region, not both");
        if let Some(r) = args.region {
            ensure!(
                r.iter().all(|v| v.is_finite() && v.abs() <= 10_000.0) && r[2] - r[0] >= 0.1 && r[3] - r[1] >= 0.1,
                "region is [x0, y0, x1, y1] in mm, with x1 > x0 and y1 > y0 by at least 0.1"
            );
        }
        let (gcode, engine_id) = self.shown_gcode(plate, args.engine.as_deref())?;
        let region = match args.object {
            Some(id) => Some(self.object_region(plate, id)?),
            None => args.region,
        };
        let printable = render::printable_area(&self.loaded()?.project.config);
        let bed = self.bed_for_view(None, printable)?;
        let parsed = layers::load(&gcode)?;
        let count = parsed.count();
        ensure!(count > 0, "the slice has no layers");
        let known = |n: u32| -> Result<usize> {
            let n = n as usize;
            ensure!((1..=count).contains(&n), "the slice has {count} layers, the number must be from 1 to {count} (got {n})");
            Ok(n)
        };
        let view = args.view.unwrap_or(NamedView::Top);
        let top = view == NamedView::Top;
        let last = match (args.layer, args.z_mm) {
            (Some(n), _) => known(n)?,
            (None, Some(z)) => parsed.at_height(z)?,
            (None, None) => if top { 1 } else { count },
        };
        let first = match args.layer_from {
            Some(n) => known(n)?,
            None => if top { last } else { 1 },
        };
        ensure!(first <= last, "layer_from ({first}) is above the last layer ({last})");
        let mut shot = layers::Shot {
            layers: first..=last,
            region,
            side: (!top).then(|| view.spec()),
            bed,
            size,
            shaded: true,
        };
        use base64::Engine as _;
        let (picture, png) = loop {
            let picture = parsed.draw(&shot)?;
            let png = base64::engine::general_purpose::STANDARD.encode(&picture.png);
            if max_base64.is_none_or(|max| png.len() <= max) || size <= 256 {
                break (picture, png);
            }
            if shot.shaded && top {
                shot.shaded = false;
            } else {
                size = (size * 3 / 4).max(256);
                shot.size = size;
            }
        };
        let r3 = |v: f64| (v * 1000.0).round() / 1000.0;
        let [x0, y0, x1, y1] = picture.region.map(r3);
        let mut out = json!({
            "image_base64": png,
            "plate": plate, "engine_id": engine_id, "view": view.name(), "size_px": size,
            "layers_total": count, "layer": parsed.layer_json(last),
            "frame_mm": {"min": [x0, y0], "max": [x1, y1]},
            "mm_per_px": 1.0 / picture.px_per_mm, "grid_mm": picture.grid,
            "line_types": parsed.legend(&shot.layers, region.map(|_| picture.region)),
            "whole_plate": parsed.facts(),
            "objects": self.plate_outlines(plate)?,
            "render_ms": started.elapsed().as_millis() as u64,
        });
        out["mm_per_px"] = json!((1e5 / picture.px_per_mm).round() / 1e5);
        if first != last {
            out["layer_from"] = parsed.layer_json(first);
        }
        if picture.px_per_mm < 10.0 {
            out["note"] = json!(format!(
                "one pixel is {:.2} mm: gaps and thin walls below {:.1} mm cannot be told apart here. Narrow the frame with object or region",
                1.0 / picture.px_per_mm,
                3.0 / picture.px_per_mm
            ));
        }
        Ok(out)
    }

    /// Назви й межі об’єктів пластини: щоб вибрати `object` чи `region`.
    fn plate_outlines(&self, plate: u32) -> Result<Value> {
        let objects = self.plate_objects(plate)?;
        let fields = ["object", "instance", "name", "bounds_min", "bounds_max"];
        let short = |o: &Value| -> Value {
            fields.iter().map(|f| ((*f).to_owned(), o[*f].clone())).collect::<Map<_, _>>().into()
        };
        // Довгий перелік копій чату не допоможе, а місце займе.
        Ok(objects.as_array().into_iter().flatten().take(60).map(short).collect::<Vec<_>>().into())
    }

    /// Межі об’єкта на пластині з полями 5 % (не менше 1 мм).
    fn object_region(&self, plate: u32, id: u32) -> Result<layers::Region> {
        let p = &self.loaded()?.project;
        let mut region: Option<layers::Region> = None;
        for (key, b) in p.plate_bounds(Some(plate))? {
            if key.object == id {
                let r = region.get_or_insert([f64::MAX, f64::MAX, f64::MIN, f64::MIN]);
                *r = [r[0].min(b.min.x), r[1].min(b.min.y), r[2].max(b.max.x), r[3].max(b.max.y)];
            }
        }
        let [x0, y0, x1, y1] = region.with_context(|| format!("there is no object {id} on plate {plate}"))?;
        let pad = (0.05 * (x1 - x0).max(y1 - y0)).max(1.0);
        Ok([x0 - pad, y0 - pad, x1 + pad, y1 + pad])
    }

    /// Що під пікселем кадру `render_view`: об’єкт/частина й точка в мм на видимій
    /// поверхні (той самий растеризатор, буфер ID), або «порожньо».
    pub fn pick(&mut self, args: PickArgs) -> Result<Value> {
        let (plate, spec, view, size) = frame_params(
            args.plate,
            args.view,
            args.azimuth_deg,
            args.elevation_deg,
            args.size,
        )?;
        ensure!(
            args.x < size && args.y < size,
            "pixel ({}, {}) is outside the {size}×{size} frame",
            args.x,
            args.y
        );
        let frame = self.view_frame(args.path.as_deref(), plate, spec, size)?;
        let RenderFrame { project, rendered, bed, .. } = frame;
        let p = project.get();
        let (origin, dir) = rendered.camera.pixel_ray(args.x, args.y);
        let mut out = json!({
            "x": args.x, "y": args.y, "plate": plate, "size_px": size, "view": view,
            "camera": rendered.camera.json(),
        });
        let id = rendered.frame.id[(args.y * size + args.x) as usize];
        // Буфер ID каже, який інстанс під пікселем; перетин променя з ним — точку в мм.
        let hit = (id > 0)
            .then(|| rendered.instances[id as usize - 1])
            .and_then(|key| {
                p.raycast(key, origin, dir)
                    .ok()
                    .flatten()
                    .map(|(t, volume, triangle)| (key, t, volume, triangle))
            });
        let Some((key, t, volume, triangle)) = hit else {
            // Порожньо або сітка не перетнулась (відкрита поверхня): підказка про стіл.
            if dir.z.abs() > 1e-9 && -origin.z / dir.z > 0.0 {
                let hit = origin + dir * (-origin.z / dir.z);
                if (bed.0[0]..=bed.1[0].max(bed.0[0])).contains(&hit.x)
                    && (bed.0[1]..=bed.1[1].max(bed.0[1])).contains(&hit.y)
                {
                    out["bed_point_mm"] = vec3_precise(hit);
                }
            }
            out["hit"] = json!(false);
            return Ok(out);
        };
        let object = p.object(key.object)?;
        let instance = p.instance(key)?;
        let vol = &object.volumes[volume];
        let tr = vol.mesh.triangles[triangle];
        let transform = instance.transform * vol.transform;
        let point = |i: u32| {
            vol.mesh
                .positions
                .get(i as usize)
                .map(|q| transform.transform_point3(DVec3::from(*q)))
        };
        let (Some(a), Some(b), Some(c)) = (point(tr[0]), point(tr[1]), point(tr[2])) else {
            bail!("broken mesh: a vertex index is outside the mesh");
        };
        let normal = (b - a).cross(c - a).normalize_or_zero();
        out["hit"] = json!(true);
        out["object"] = json!(key.object);
        out["instance"] = json!(key.instance);
        out["name"] = json!(object.name);
        if !vol.name.is_empty() {
            out["part"] = json!(vol.name);
        }
        out["part_index"] = json!(volume);
        out["triangle"] = json!(triangle);
        out["point_mm"] = vec3_precise(origin + dir * t);
        out["normal"] = vec3_precise(normal);
        Ok(out)
    }

    /// Схема параметрів: хоста, інакше — рушія каталогу профілів (OrcaSlicer має свої ключі).
    fn settings_schema(&mut self) -> Result<&'static Schema> {
        if let Some(schema) = self.schema {
            return Ok(schema);
        }
        let blood = self.presets().ok().and_then(|p| p.engine.as_ref()).is_some_and(|e| {
            e.kind == slicer::EngineKind::Slicenv && slicer::own_engine::Program::of(&e.path) == slicer::own_engine::Program::Blood
        });
        let orca = self.presets().ok().is_some_and(|p| {
            p.engine.as_ref().map(|e| e.kind.profiles()).or(p.store.engine_kind())
                == Some(slicer::EngineKind::Orca)
        });
        let name = if blood { "blood" } else if orca { "orca" } else { "bambu" };
        schemas()
            .iter()
            .find(|(n, _)| *n == name)
            .or(schemas().first())
            .map(|(_, s)| s)
            .context("could not load the settings schema")
    }

    fn preset_values(&self, kind: PresetType) -> &Map<String, Value> {
        match kind {
            PresetType::Process => &self.overrides.process,
            PresetType::Filament => &self.overrides.filament,
            PresetType::Machine => &self.overrides.machine,
        }
    }

    fn preset_values_mut(&mut self, kind: PresetType) -> &mut Map<String, Value> {
        match kind {
            PresetType::Process => &mut self.overrides.process,
            PresetType::Filament => &mut self.overrides.filament,
            PresetType::Machine => &mut self.overrides.machine,
        }
    }

    /// Чинні перевизначення: поверх профілів, об’єктів і пластин.
    pub fn get_overrides(&self, args: GetOverridesArgs) -> Result<Value> {
        let objects = |only: Option<u32>| -> Result<Vec<Value>> {
            let p = &self.loaded()?.project;
            if let Some(id) = only {
                p.object(id)?;
            }
            Ok(p.objects
                .iter()
                .filter(|o| only.is_none_or(|id| id == o.id))
                .map(|o| (o, object_values(&o.config)))
                .filter(|(_, values)| only.is_some() || !values.is_empty())
                .map(|(o, values)| json!({"object": o.id, "name": o.name, "values": values}))
                .collect())
        };
        let plates = |only: Option<u32>| -> Result<Vec<Value>> {
            let p = &self.loaded()?.project;
            if let Some(index) = only {
                ensure!(p.plates.iter().any(|pl| pl.index == index), "no plate {index}");
            }
            Ok(p.plates
                .iter()
                .filter(|pl| only.is_none_or(|i| i == pl.index))
                .map(|pl| (pl.index, plate_values(pl)))
                .filter(|(_, values)| only.is_some() || !values.is_empty())
                .map(|(index, values)| json!({"plate": index, "values": values}))
                .collect())
        };
        Ok(match args.scope {
            None => json!({
                "process": self.overrides.process, "filament": self.overrides.filament,
                "machine": self.overrides.machine,
                "objects": objects(None)?, "plates": plates(None)?,
            }),
            Some(scope @ OverrideScope::Object) => match args.object {
                Some(id) => objects(Some(id))?.remove(0),
                None => json!({"scope": scope.name(), "objects": objects(None)?}),
            },
            Some(scope @ OverrideScope::Plate) => match args.plate {
                Some(index) => plates(Some(index))?.remove(0),
                None => json!({"scope": scope.name(), "plates": plates(None)?}),
            },
            Some(scope) => {
                let kind = scope.preset().expect("область профілю");
                json!({"scope": scope.name(), "values": self.preset_values(kind)})
            }
        })
    }

    /// Плоскі грані опуклого корпуса інстанса, на які він може лягти, від найбільшої.
    pub fn list_faces(&self, args: FacesArgs) -> Result<Value> {
        let key = InstanceRef {
            object: args.object,
            instance: args.instance.unwrap_or(0),
        };
        let p = &self.loaded()?.project;
        let faces = hull_faces(p, key)?;
        let limit = args.limit.unwrap_or(8).clamp(1, 50);
        Ok(json!({
            "object": key.object, "instance": key.instance, "total": faces.len(),
            "faces": faces.iter().take(limit).enumerate().map(|(i, f)| face_json(i, f)).collect::<Vec<_>>(),
        }))
    }

    // ---------- зміни (undo-чекпоінт на кожну) ----------

    /// Застосовує зміну до копії: невдала операція не лишає частково зміненого проєкту.
    fn edit<T>(
        &mut self,
        label: &str,
        change: impl FnOnce(&mut Project) -> Result<T>,
    ) -> Result<T> {
        ensure!(
            self.allow_edit,
            "editing is disabled: start the server with --allow-edit"
        );
        let l = self
            .loaded
            .as_mut()
            .context("no project is open: call open_project first")?;
        let mut next = l.project.clone();
        let out = change(&mut next)?;
        let before = Entry {
            label: label.into(),
            project: std::mem::replace(&mut l.project, next),
            selection: Selection::default(),
        };
        l.dirty |= self.history.record(before, &l.project);
        Ok(out)
    }

    /// Додає прочитану модель ([`AddModelArgs::read`]) поряд з наявними об’єктами, які лишаються
    /// на місці. Без відкритого проєкту створює новий з однією порожньою пластиною.
    pub fn add_model(&mut self, model: project::ImportedModel, args: AddModelArgs) -> Result<Value> {
        ensure!(
            self.allow_edit,
            "editing is disabled: start the server with --allow-edit"
        );
        let count = args.count.unwrap_or(1);
        ensure!((1..=500).contains(&count), "count must be 1 to 500");
        let plate = args.plate.unwrap_or(1);
        let mut options = project::ArrangeOptions::new(Default::default());
        options.spacing = args.spacing_mm.unwrap_or(5.0);
        options.margin = 0.0;
        let (lo, hi) = self.bed_for_new_model();
        let created = self.loaded.is_none();
        if created {
            let mut project = Project::default();
            project.add_plate("")?;
            self.loaded = Some(Loaded { project, path: PathBuf::new(), dirty: false });
            self.history.clear();
        }
        let plates_before = self.loaded()?.project.plates.len();
        let result = self.edit("Додавання моделі (MCP)", |p| {
            p.place_model(&model, count, plate, (lo, hi), options, args.overflow == Some(true))
        });
        let keys = match result {
            Ok(keys) => keys,
            Err(err) => {
                // Невдала модель не лишає по собі порожнього проєкту.
                if created {
                    self.loaded = None;
                }
                return Err(crate::plate_fit::explain_no_room(err, &model, (lo, hi)));
            }
        };
        let p = &self.loaded()?.project;
        let added = keys.iter().map(|k| instance_info(p, *k)).collect::<Result<Vec<_>>>()?;
        Ok(json!({
            "added": added,
            "new_plates": p.plates.len() - plates_before,
            "new_project": created,
        }))
    }

    /// Ставить нову версію моделі ([`ReplaceModelArgs::read`]) на місце наявних об’єктів:
    /// розташування й налаштування лишаються. Логіка — [`Project::replace_model`].
    pub fn replace_model(&mut self, model: project::ImportedModel, args: ReplaceModelArgs) -> Result<Value> {
        let mut arrange = project::ArrangeOptions::new(Default::default());
        arrange.spacing = 5.0;
        arrange.margin = 0.0;
        let options = project::ReplaceOptions {
            objects: args.objects,
            mapping: args
                .mapping
                .into_iter()
                .map(|(name, ids)| {
                    (name, match ids {
                        ObjectIds::One(id) => vec![id],
                        ObjectIds::Many(ids) => ids,
                    })
                })
                .collect(),
            plate: args.plate,
            bed: self.bed_for_new_model(),
            arrange,
            overflow: args.overflow == Some(true),
        };
        let out = self.edit("Заміна моделі (MCP)", |p| p.replace_model(&model, &options))?;
        let p = &self.loaded()?.project;
        let replaced = out.replaced.iter().map(|r| replaced_info(p, r)).collect::<Result<Vec<_>>>()?;
        let added = out.added.iter().map(|k| instance_info(p, *k)).collect::<Result<Vec<_>>>()?;
        let missing = out
            .missing
            .iter()
            .map(|id| Ok(json!({"object": id, "name": p.object(*id)?.name})))
            .collect::<Result<Vec<_>>>()?;
        Ok(json!({"replaced": replaced, "added": added, "missing": missing, "warnings": out.warnings}))
    }

    // ---------- пластини й об’єкти ----------

    /// Стіл і проміжок для деталей, які стають у вільне місце.
    fn placing(&mut self, spacing_mm: Option<f64>) -> project::Placing {
        let mut arrange = project::ArrangeOptions::new(Default::default());
        arrange.spacing = spacing_mm.unwrap_or(5.0);
        arrange.margin = 0.0;
        project::Placing { bed: self.bed_for_new_model(), arrange }
    }

    /// Без `instance` — усі копії об’єкта.
    fn instances(&self, object: u32, instance: Option<usize>) -> Result<Vec<InstanceRef>> {
        let p = &self.loaded()?.project;
        let all = 0..p.object(object)?.instances.len();
        let keys: Vec<_> = match instance {
            Some(i) => vec![i],
            None => all.collect(),
        };
        keys.into_iter()
            .map(|instance| {
                let key = InstanceRef { object, instance };
                p.instance(key).map(|_| key)
            })
            .collect()
    }

    fn instance_infos(&self, keys: &[InstanceRef]) -> Result<Vec<Value>> {
        let p = &self.loaded()?.project;
        keys.iter().map(|k| instance_info(p, *k)).collect()
    }

    /// Пластини без подробиць об’єктів: повний опис — у `project_summary`.
    fn plates_info(&self) -> Result<Vec<Value>> {
        let plates = &self.loaded()?.project.plates;
        Ok(plates
            .iter()
            .map(|pl| {
                json!({"index": pl.index, "name": pl.name, "locked": pl.locked,
                       "bed_type": pl.bed_type, "objects": pl.objects.len()})
            })
            .collect())
    }

    pub fn update_plates(&mut self, args: UpdatePlatesArgs) -> Result<Value> {
        ensure!(
            !args.add.is_empty() || !args.update.is_empty() || args.order.is_some(),
            "pass add, update or order"
        );
        let beds = args.add.iter().filter_map(|a| a.bed_type.as_deref());
        for bed in beds.chain(args.update.iter().filter_map(|u| u.bed_type.as_ref()?.as_deref())) {
            check_bed_type(bed)?;
        }
        let add: Vec<_> = args
            .add
            .into_iter()
            .map(|a| project::NewPlate {
                name: a.name.unwrap_or_default(),
                bed_type: a.bed_type,
                locked: a.locked == Some(true),
            })
            .collect();
        let update: Vec<_> = args
            .update
            .into_iter()
            .map(|u| project::PlateChange {
                plate: u.plate,
                name: u.name,
                bed_type: u.bed_type,
                locked: u.locked,
            })
            .collect();
        self.edit("Зміна пластин (MCP)", |p| p.update_plates(&add, &update, args.order.as_deref()))?;
        Ok(json!({"plates": self.plates_info()?}))
    }

    pub fn delete_plate(&mut self, args: DeletePlateArgs) -> Result<Value> {
        let contents = match (args.objects, args.to_plate) {
            (None, None) => project::PlateContents::Refuse,
            (Some(PlateObjects::Delete), None) => project::PlateContents::Delete,
            (Some(PlateObjects::Move), Some(to)) => project::PlateContents::MoveTo(to),
            (Some(PlateObjects::Move), None) => bail!("objects: move requires to_plate"),
            (_, Some(_)) => bail!("to_plate is only for objects: move"),
        };
        let placing = self.placing(None);
        self.edit("Видалення пластини (MCP)", |p| {
            let result = p.remove_plate(args.plate, contents, placing);
            match contents {
                project::PlateContents::Refuse => {
                    result.context("the plate was not deleted (for a non-empty one: objects: delete, or objects: move with to_plate)")
                }
                _ => result,
            }
        })?;
        Ok(json!({"plates": self.plates_info()?}))
    }

    pub fn move_to_plate(&mut self, args: MoveToPlateArgs) -> Result<Value> {
        ensure!(!args.moves.is_empty(), "pass moves: [{{object, instance?, plate}}]");
        let mut moves = Vec::new();
        for m in &args.moves {
            moves.extend(self.instances(m.object, m.instance)?.into_iter().map(|k| (k, m.plate)));
        }
        let placing = self.placing(args.spacing_mm);
        let added = self.edit("Перенесення на пластини (MCP)", |p| {
            p.move_to_plates(&moves, args.create_plates == Some(true), placing)
        })?;
        let mut keys: Vec<_> = moves.iter().map(|(k, _)| *k).collect();
        keys.sort();
        keys.dedup();
        Ok(json!({"objects": self.instance_infos(&keys)?, "new_plates": added}))
    }

    pub fn duplicate_object(&mut self, args: DuplicateArgs) -> Result<Value> {
        let count = args.count.unwrap_or(1);
        ensure!((1..=500).contains(&count), "count must be 1 to 500");
        let key = InstanceRef { object: args.object, instance: args.instance.unwrap_or(0) };
        let placing = self.placing(args.spacing_mm);
        let keys = self.edit("Дублювання об’єкта (MCP)", |p| {
            p.duplicate_to_plate(key, count, args.plate, args.separate == Some(true), placing)
        })?;
        Ok(json!({"added": self.instance_infos(&keys)?}))
    }

    pub fn delete_objects(&mut self, args: DeleteObjectsArgs) -> Result<Value> {
        ensure!(!args.objects.is_empty(), "pass objects: [{{object, instance?}}]");
        let mut keys = Vec::new();
        for o in &args.objects {
            keys.extend(self.instances(o.object, o.instance)?);
        }
        keys.sort();
        keys.dedup();
        let deleted = keys
            .iter()
            .map(|k| {
                let name = &self.loaded()?.project.object(k.object)?.name;
                Ok(json!({"object": k.object, "instance": k.instance, "name": name}))
            })
            .collect::<Result<Vec<_>>>()?;
        self.edit("Видалення об’єктів (MCP)", |p| p.remove_instances(&keys))?;
        Ok(json!({"deleted": deleted, "plates": self.plates_info()?}))
    }

    pub fn rename_object(&mut self, args: RenameObjectArgs) -> Result<Value> {
        self.edit("Перейменування об’єкта (MCP)", |p| {
            p.rename_object(args.object, &args.name)?;
            Ok(json!({"object": args.object, "name": p.object(args.object)?.name}))
        })
    }

    /// Висота шару, з якою об’єкт нарізався б зараз.
    fn object_layer_height(&mut self, id: u32) -> Result<String> {
        const KEY: &str = "layer_height";
        let l = self.loaded()?;
        let own = l.project.object(id)?.config.get(KEY).cloned();
        let saved = l.project.config.get(KEY).cloned();
        let known = self.selection.is_some() || slicer::project_selection(&l.path).is_some();
        if let Some(height) = own {
            return Ok(height);
        }
        let value = match self.overrides.process.get(KEY) {
            Some(value) => Some(value.clone()),
            None if known => self.base_selection().ok().flatten().and_then(|s| {
                self.presets().ok()?.store.flatten(Kind::Process, &s.process).ok()?.remove(KEY)
            }),
            None => None,
        };
        Ok(match value.or(saved) {
            Some(Value::String(s)) => s,
            Some(Value::Number(n)) => n.to_string(),
            _ => "0.2".into(),
        })
    }

    /// Замінює діапазони висот об’єкта; ключі й значення — за схемою, як у `set_overrides`.
    pub fn set_layer_ranges(&mut self, args: SetLayerRangesArgs) -> Result<Value> {
        let schema = self.settings_schema()?;
        let layer_height = self.object_layer_height(args.object)?;
        let mut ranges = Vec::new();
        for r in &args.ranges {
            ensure!(!r.values.is_empty(), "range {}–{} mm has no settings", r.min_z, r.max_z);
            let mut config = project::Config::new();
            for (key, value) in &r.values {
                config.insert(key.clone(), range_wire(schema, key, value)?);
            }
            // Без висоти шару в діапазоні рушії (Orca 2.4–2.5, Bambu 2.7) аварійно завершуються (сигнал 11).
            // Перед нарізкою її дописує `slicer`, але збережений файл відкривають і без Slicenv.
            config.entry("layer_height".into()).or_insert_with(|| layer_height.clone());
            ranges.push(project::LayerRange {
                min_z: r.min_z,
                max_z: r.max_z,
                config,
                ..Default::default()
            });
        }
        self.edit("Діапазони висот (MCP)", |p| p.replace_layer_ranges(args.object, ranges))?;
        let p = &self.loaded()?.project;
        let mut out = layer_ranges_info(p, args.object)?;
        let height = (0..p.object(args.object)?.instances.len())
            .filter_map(|instance| p.instance_bounds(InstanceRef { object: args.object, instance }).ok()?)
            .map(|b| b.size().z)
            .fold(0.0, f64::max);
        if p.object_layer_ranges(args.object).unwrap_or_default().iter().any(|r| r.min_z >= height) {
            out["warning"] = json!(format!("some ranges are above the object ({height:.2} mm) and have no effect"));
        }
        Ok(out)
    }

    // ---------- вибір профілів ----------

    /// Чинний вибір: хоста чи `select_profiles`, інакше — проєкту, далі Bambu Studio.
    fn base_selection(&mut self) -> Result<Option<slicer::Selection>> {
        let selection = self.selection.clone().or_else(|| {
            self.loaded.as_ref().and_then(|l| slicer::project_selection(&l.path))
        });
        let store = &self.presets()?.store;
        Ok(selection.or_else(|| store.studio_selection()).map(|s| store.sanitize(s)))
    }

    /// Вибирає профілі для сесії (у застосунку — для вікна) так, як людина в панелі «Друк»:
    /// новий принтер приносить типові процес і філамент, правки замінених профілів зникають.
    pub fn select_profiles(&mut self, args: SelectProfilesArgs) -> Result<Value> {
        ensure!(
            self.allow_edit,
            "editing is disabled: start the server with --allow-edit"
        );
        ensure!(
            args.machine.is_some() || args.process.is_some() || args.filament.is_some(),
            "pass machine, process or filament"
        );
        let current = self.base_selection()?;
        let store = self.presets()?.store.clone();
        let mut next = match (&current, &args.machine) {
            (Some(s), None) => s.clone(),
            (Some(s), Some(m)) if s.machine == *m => s.clone(),
            (None, None) => bail!("no printer selected: pass machine"),
            (_, Some(machine)) => {
                check_compatible(&store, Kind::Machine, "", machine)?;
                match &self.machine_defaults {
                    Some(defaults) => defaults(machine),
                    None => machine_defaults(&store, machine, current.as_ref()),
                }
            }
        };
        for (kind, slot, name) in [
            (Kind::Process, &mut next.process, args.process),
            (Kind::Filament, &mut next.filament, args.filament),
        ] {
            if let Some(name) = name {
                check_compatible(&store, kind, &next.machine, &name)?;
                *slot = name;
            }
        }
        let old = current.clone().unwrap_or_else(|| slicer::Selection {
            machine: String::new(),
            process: String::new(),
            filament: String::new(),
            bed_type: String::new(),
        });
        let mut discarded = Vec::new();
        let mut replaced = Vec::new();
        for (kind, before, after) in [
            (PresetType::Machine, &old.machine, &next.machine),
            (PresetType::Process, &old.process, &next.process),
            (PresetType::Filament, &old.filament, &next.filament),
        ] {
            if before == after {
                continue;
            }
            replaced.push(kind);
            // Колір філаменту переходить на новий профіль, як у вікні.
            let keys = self.preset_values(kind).keys().filter(|k| *k != FILAMENT_COLOUR);
            discarded.extend(keys.map(|k| format!("{}.{k}", kind.directory())));
        }
        ensure!(
            discarded.is_empty() || args.discard_edits == Some(true),
            "selecting the profile would discard unsaved edits: {}. To discard them, pass discard_edits: true",
            discarded.join(", ")
        );
        for kind in replaced {
            self.preset_values_mut(kind).retain(|k, _| k == FILAMENT_COLOUR);
        }
        if let Some(l) = self.loaded.as_mut() {
            l.dirty |= current.as_ref() != Some(&next);
        }
        let out = json!({
            "selected": selection_json(&next), "previous": current.as_ref().map(selection_json),
            "discarded_edits": discarded, "undoable": false,
        });
        self.selection = Some(next);
        Ok(out)
    }

    /// Значення вибраних у сесії профілів для `project_settings.config`: лише ті профілі, що
    /// відрізняються від записаних у проєкті. Застосунок пише свій конфіг сам.
    fn selected_config(&mut self) -> Result<Map<String, Value>> {
        let mut out = Map::new();
        let Some(sel) = self.selection.clone() else { return Ok(out) };
        let config = self.loaded()?.project.config.clone();
        let store = self.presets()?.store.clone();
        // Порядок позначок у `different_settings_to_system`: процес, філаменти, принтер.
        let mut marks: Vec<Value> = config
            .get("different_settings_to_system")
            .and_then(Value::as_array)
            .filter(|a| a.len() >= 3)
            .cloned()
            .unwrap_or_else(|| vec![json!(""); 3]);
        let last = marks.len() - 1;
        for (kind, id, name, mark) in [
            (PresetType::Machine, "printer_settings_id", &sel.machine, last),
            (PresetType::Process, "print_settings_id", &sel.process, 0),
            (PresetType::Filament, "filament_settings_id", &sel.filament, 1),
        ] {
            let saved = match config.get(id) {
                Some(Value::Array(a)) => a.first(),
                other => other,
            };
            if name.is_empty() || saved.and_then(Value::as_str) == Some(name) {
                continue;
            }
            out.extend(store.flatten(kind.into(), name)?);
            let filament = kind == PresetType::Filament;
            out.insert(id.into(), if filament { json!([name]) } else { json!(name) });
            let keys: Vec<_> = self.preset_values(kind).keys().map(String::as_str).collect();
            marks[mark] = json!(keys.join(";"));
        }
        if !out.is_empty() {
            out.insert("different_settings_to_system".into(), json!(marks));
            out.insert("curr_bed_type".into(), json!(sel.bed_type));
        }
        Ok(out)
    }

    /// Стіл вибраного в застосунку принтера, інакше — принтера проєкту, інакше 256 мм.
    fn bed_for_new_model(&mut self) -> ([f64; 2], [f64; 2]) {
        let printable = self.loaded.as_ref().and_then(|l| render::printable_area(&l.project.config));
        self.bed_for_project()
            .or(printable)
            .unwrap_or(([0.0; 2], [project::BED_SIZE; 2]))
    }

    pub fn transform_object(&mut self, args: TransformArgs) -> Result<Value> {
        let key = InstanceRef {
            object: args.object,
            instance: args.instance.unwrap_or(0),
        };
        ensure!(
            !(args.center_on_plate == Some(true)
                && args.translate.is_some_and(|t| t[0] != 0.0 || t[1] != 0.0)),
            "center_on_plate cannot be combined with an XY translate"
        );
        self.edit("Перетворення об’єкта (MCP)", |p| {
            if let Some(plate) = p.instance(key)?.plate {
                ensure!(!p.plate_locked(plate), "plate {plate} is locked");
            }
            if let Some(s) = args.scale {
                p.scale(key, s.into())?;
            }
            if let Some(r) = args.rotate_deg {
                let [x, y, z] = r.map(f64::to_radians);
                p.rotate(key, DQuat::from_euler(EulerRot::XYZ, x, y, z))?;
            }
            if args.center_on_plate == Some(true) {
                p.center_on_plate(key)?;
            }
            if let Some(t) = args.translate {
                p.translate(key, t.into())?;
            }
            if args.drop_to_bed == Some(true) {
                p.drop_to_bed(key)?;
            }
            instance_info(p, key)
        })
    }

    pub fn arrange_plate(&mut self, args: ArrangeArgs) -> Result<Value> {
        let volume = self.volume_for_project();
        let options = args.options();
        self.edit("Розкладання пластини (MCP)", |p| {
            // З відступом від краю деталі стають посередині столу; без нього вміщується трохи більше.
            match p.arrange_in(args.plate, None, &volume, options, false) {
                Err(err) if err.is::<project::ArrangeCapacity>() => {
                    p.arrange_in(args.plate, None, &volume, project::ArrangeOptions { margin: 0.0, ..options }, false)?
                }
                other => other?,
            };
            Ok(())
        })?;
        let p = &self.loaded()?.project;
        let objects = p
            .plates
            .iter()
            .find(|pl| pl.index == args.plate)
            .map(|pl| pl.objects.iter().map(|k| instance_info(p, *k)).collect())
            .unwrap_or_else(|| Ok(Vec::new()))?;
        Ok(json!({"plate": args.plate, "objects": objects}))
    }

    /// Автоорієнтація всіх об’єктів пластини (алгоритм Orca), потім опускання на стіл.
    /// Повернуті деталі, що зіткнулися з сусідами чи вийшли за стіл, стають на вільне місце.
    pub fn orient_plate(&mut self, args: ArrangeArgs) -> Result<Value> {
        let (lo, hi) = self.bed_for_project().unwrap_or(([0.0; 2], [project::BED_SIZE; 2]));
        let mut options = args.options();
        if args.preset.is_none() {
            options.margin = 0.0;
        }
        let report = self.edit("Автоорієнтація пластини (MCP)", |p| {
            let plate = p
                .plates
                .iter()
                .find(|pl| pl.index == args.plate)
                .with_context(|| format!("no plate {}", args.plate))?;
            ensure!(!plate.locked, "plate {} is locked", args.plate);
            let keys = plate.objects.clone();
            p.orient_instances(&keys, lo, hi, options)
        })?;
        let p = &self.loaded()?.project;
        let objects = p
            .plates
            .iter()
            .find(|pl| pl.index == args.plate)
            .map(|pl| pl.objects.iter().map(|k| instance_info(p, *k)).collect())
            .unwrap_or_else(|| Ok(Vec::new()))?;
        let refs = |keys: &[InstanceRef]| -> Vec<Value> {
            keys.iter().map(|k| json!({"object": k.object, "instance": k.instance})).collect()
        };
        let mut out = json!({
            "plate": args.plate, "objects": objects,
            "moved": refs(&report.moved), "unplaced": refs(&report.unplaced),
        });
        if !report.unplaced.is_empty() {
            out["warning"] = json!(
                "The objects were turned, but the plate has no room for all of them: those in unplaced overlap others or stick out of the bed"
            );
        }
        Ok(out)
    }

    /// Кладе інстанс гранню на стіл: номер з `list_faces` або зовнішня нормаль грані.
    pub fn lay_on_face(&mut self, args: LayOnFaceArgs) -> Result<Value> {
        let key = InstanceRef {
            object: args.object,
            instance: args.instance.unwrap_or(0),
        };
        let (index, normal) = match (args.face, args.normal) {
            (Some(_), Some(_)) => bail!("pass either face or normal"),
            (None, None) => bail!("pass face (a number from list_faces) or normal"),
            (Some(index), None) => (Some(index), None),
            (None, Some(n)) => {
                let n = DVec3::from(n);
                ensure!(
                    n.is_finite() && n.length() > 1e-9,
                    "normal must be a non-zero vector"
                );
                (None, Some(n.normalize()))
            }
        };
        let face = self.edit("Покласти на грань (MCP)", |p| {
            if let Some(plate) = p.instance(key)?.plate {
                ensure!(!p.plate_locked(plate), "plate {plate} is locked");
            }
            let (normal, face) = match (index, normal) {
                (Some(i), _) => {
                    let faces = hull_faces(p, key)?;
                    let f = faces.get(i).with_context(|| {
                        format!("no face {i}: list_faces has {}", faces.len())
                    })?;
                    (f.normal, Some(face_json(i, f)))
                }
                (None, Some(n)) => (n, None),
                (None, None) => unreachable!("перевірено вище"),
            };
            p.lay_on_normal(key, normal)?;
            Ok(face.unwrap_or_else(|| json!({"normal": vec3_precise(normal)})))
        })?;
        let mut out = instance_info(&self.loaded()?.project, key)?;
        out["laid_on"] = face;
        Ok(out)
    }

    /// Вибраний принтер, інакше — принтер файлу проєкту.
    fn machine(&self) -> Option<String> {
        match &self.selection {
            Some(s) => Some(s.machine.clone()),
            None => Some(slicer::project_selection(&self.loaded.as_ref()?.path)?.machine),
        }
        .filter(|m| !m.is_empty())
    }

    /// Робоча зона принтера й процесу; без профілів — стіл 256 мм.
    fn volume_for_project(&mut self) -> project::BuildVolume {
        let selection = self.base_selection().ok().flatten();
        let overrides = self.overrides.clone();
        let bed = self.bed_for_project();
        selection
            .and_then(|sel| crate::plate_fit::build_volume(&self.presets().ok()?.store, &sel, &overrides))
            .unwrap_or_else(|| {
                let (lo, hi) = bed.unwrap_or(([0.0; 2], [project::BED_SIZE; 2]));
                project::BuildVolume { lo, hi, ..Default::default() }
            })
    }

    /// Стіл принтера, якщо каталог профілів уже доступний.
    fn bed_for_project(&mut self) -> Option<([f64; 2], [f64; 2])> {
        let machine = self.machine()?;
        self.presets().ok()?.store.bed_bounds(&machine)
    }

    /// Змінює чи скидає перевизначення. Ключ і значення перевіряються за `settings::Schema`;
    /// невдалий ключ не змінює нічого (навіть з `clear`).
    pub fn set_overrides(&mut self, args: SetOverridesArgs) -> Result<Value> {
        ensure!(
            self.allow_edit,
            "editing is disabled: start the server with --allow-edit"
        );
        ensure!(
            !args.values.is_empty() || args.clear == Some(true),
            "pass values (null resets a key) or clear: true"
        );
        let schema = self.settings_schema()?;
        let clear = args.clear == Some(true);
        match args.scope {
            OverrideScope::Object => {
                ensure!(args.plate.is_none(), "plate does not apply to scope: object");
                let id = args.object.context("scope: object needs object (an id from project_summary)")?;
                let mut checked = Vec::new();
                for (key, value) in &args.values {
                    checked.push((key.clone(), object_wire(schema, key, value)?));
                }
                self.edit("Налаштування об’єкта (MCP)", |p| {
                    let mut config = p.object(id)?.config.clone();
                    if clear {
                        config.retain(|k, _| keeps_on_clear(k));
                    }
                    for (key, value) in checked {
                        match value {
                            Some(v) => config.insert(key, v),
                            None => config.remove(&key),
                        };
                    }
                    p.set_object_config(id, config)
                })?;
                let mut out = self.get_overrides(GetOverridesArgs {
                    scope: Some(OverrideScope::Object),
                    object: Some(id),
                    plate: None,
                })?;
                out["undoable"] = json!(true);
                Ok(out)
            }
            OverrideScope::Plate => {
                ensure!(args.object.is_none(), "object does not apply to scope: plate");
                let index = args.plate.context("scope: plate needs plate (a number from 1)")?;
                let mut checked = Vec::new();
                for (key, value) in &args.values {
                    checked.push((key.clone(), plate_wire(schema, key, value)?));
                }
                self.edit("Налаштування пластини (MCP)", |p| {
                    let plate = p
                        .plates
                        .iter_mut()
                        .find(|pl| pl.index == index)
                        .with_context(|| format!("no plate {index}"))?;
                    if clear {
                        for key in PLATE_KEYS {
                            set_plate_value(plate, key, None);
                        }
                    }
                    for (key, value) in checked {
                        set_plate_value(plate, &key, value);
                    }
                    Ok(())
                })?;
                let mut out = self.get_overrides(GetOverridesArgs {
                    scope: Some(OverrideScope::Plate),
                    object: None,
                    plate: Some(index),
                })?;
                out["undoable"] = json!(true);
                Ok(out)
            }
            scope => {
                ensure!(
                    args.object.is_none() && args.plate.is_none(),
                    "object and plate are needed only for scope: object / plate"
                );
                let kind = scope.preset().expect("область профілю");
                let mut checked = Vec::new();
                for (key, value) in &args.values {
                    checked.push((key.clone(), preset_wire(schema, kind, key, value)?));
                }
                let l = self
                    .loaded
                    .as_mut()
                    .context("no project is open: call open_project first")?;
                l.dirty = true;
                let values = self.preset_values_mut(kind);
                if clear {
                    values.clear();
                }
                for (key, value) in checked {
                    match value {
                        Some(v) => values.insert(key, v),
                        None => values.remove(&key),
                    };
                }
                Ok(json!({
                    "scope": scope.name(), "values": self.preset_values(kind), "undoable": false,
                }))
            }
        }
    }

    pub fn undo(&mut self) -> Result<Value> {
        self.restore(false)
    }

    pub fn redo(&mut self) -> Result<Value> {
        self.restore(true)
    }

    fn restore(&mut self, redo: bool) -> Result<Value> {
        ensure!(
            self.allow_edit,
            "editing is disabled: start the server with --allow-edit"
        );
        let label = if redo {
            self.history.redo_label()
        } else {
            self.history.undo_label()
        }
        .map(str::to_owned)
        .context(if redo {
            "nothing to redo"
        } else {
            "nothing to undo"
        })?;
        let l = self.loaded.as_mut().context("no project is open")?;
        if redo {
            self.history.redo(&mut l.project, Selection::default());
        } else {
            self.history.undo(&mut l.project, Selection::default());
        }
        l.dirty = true;
        Ok(json!({"applied": if redo { "redo" } else { "undo" }, "label": crate::english::text(&label)}))
    }

    pub fn save_project(&mut self, args: SaveArgs) -> Result<Value> {
        ensure!(
            self.allow_edit,
            "editing is disabled: start the server with --allow-edit"
        );
        let path = check_ext(&args.path, &["3mf"])?;
        self.loaded()?;
        let selected = self.selected_config()?;
        if let Some(changes) = &self.changes {
            let note = changes.note(&self.settings_state(), &self.bases());
            self.loaded.as_mut().context("no project is open")?.project.note = note;
        }
        let o = &self.overrides;
        let l = self.loaded.as_mut().context("no project is open")?;
        // Правки поверх профілів — у project_settings, як зберігає застосунок.
        let mut project = Cow::Borrowed(&l.project);
        if !selected.is_empty() {
            project.to_mut().config.extend(selected);
        }
        if [&o.machine, &o.process, &o.filament].iter().any(|m| !m.is_empty()) {
            let config = &mut project.to_mut().config;
            for values in [&o.machine, &o.process, &o.filament] {
                config.extend(values.clone());
            }
        }
        project.save_3mf(&path)?;
        l.path = path.clone();
        l.dirty = false;
        Ok(json!({"saved": path}))
    }
}

/// Проєкт кадру `render_view`/`pick`: відкритий (позичка) або завантажений із шляху.
enum RenderProject<'a> {
    Open(&'a Project),
    Loaded(Box<Project>),
}

impl RenderProject<'_> {
    fn get(&self) -> &Project {
        match self {
            Self::Open(p) => p,
            Self::Loaded(p) => p,
        }
    }
}

/// Растеризований кадр із проєктом для мети/pick і стіл, з якого кадр будувався.
struct RenderFrame<'a> {
    project: RenderProject<'a>,
    rendered: render::RenderedPlate,
    bed: ([f64; 2], [f64; 2]),
    file: PathBuf,
}

pub struct SliceJob {
    engine: Engine,
    store: Arc<PresetStore>,
    plate: u32,
    input: tempfile::TempPath,
    selection: slicer::Selection,
    overrides: Overrides,
    allow_newer_file: bool,
    /// Той самий стан, що у `input`: причина відмови й попередження — за ним.
    project: Project,
    volume: Option<project::BuildVolume>,
    /// Рушій вибрав чат (`engine`), і це не активний.
    other: Option<OtherEngine>,
}

struct OtherEngine {
    id: String,
    notes: Vec<String>,
    /// Стан, з якого ріже: з ним `render_layers` знайде нарізку.
    basis: SliceBasis,
}

/// Копія проєкту для рушія в теці кешу.
fn engine_input(project: &Project) -> Result<tempfile::TempPath> {
    let dir = slicer::cache_dir().join("mcp");
    std::fs::create_dir_all(&dir)?;
    let input = tempfile::Builder::new().prefix("mcp-").suffix(".3mf").tempfile_in(&dir)?.into_temp_path();
    project.save_3mf_for_engine(&input)?;
    Ok(input)
}

impl SliceJob {
    /// Чи ріже активний рушій: лише така нарізка — нарізка сесії.
    pub(crate) fn is_active_engine(&self) -> bool {
        self.other.is_none()
    }

    /// Блокує потік на час роботи слайсера.
    pub fn run(self) -> Result<Value> {
        self.run_cancellable(&slicer::SliceCancellation::default())
    }

    pub fn run_cancellable(self, cancellation: &slicer::SliceCancellation) -> Result<Value> {
        let volume = self.volume.as_ref();
        let mut out = slicer::slice_with_engine_cancellable(
            &self.engine,
            &self.store,
            &SliceRequest {
                input: self.input.to_path_buf(),
                plate: self.plate,
                allow_newer_file: self.allow_newer_file,
                selection: self.selection.clone(),
                overrides: self.overrides.clone(),
            },
            cancellation,
        )
        .map_err(|err| crate::plate_fit::explain_error(err, &self.project, self.plate, volume))?;
        crate::plate_fit::add_warnings(&mut out, &self.project, self.plate, volume);
        crate::part_ids::attach(&out, &self.project, self.plate, volume);
        let mut value = slice_value(self.plate, &self.engine, &self.selection, &out);
        if let Some(other) = self.other {
            value["engine_id"] = other.id.into();
            if let Some(warnings) = value["warnings"].as_array_mut() {
                warnings.splice(0..0, other.notes.into_iter().map(Value::from));
            }
            let gcode = out.gcode_3mf.with_file_name(format!("plate_{}.gcode", self.plate));
            crate::engines::remember(&self.engine, self.plate, other.basis, gcode);
        }
        Ok(value)
    }
}

/// Відповідь `slice_plate`. Читає G-code, щоб порахувати шари: не для UI-потоку.
pub fn slice_value(
    plate: u32,
    engine: &Engine,
    selection: &slicer::Selection,
    out: &slicer::SliceOutput,
) -> Value {
    let mut warnings: Vec<String> = out.warnings.iter().map(|w| crate::english::text(&w.to_string())).collect();
    let layers = match gcode_stats_value(&out.gcode_3mf) {
        Ok(stats) => stats["layers"].clone(),
        Err(err) => {
            warnings.push(format!("could not parse the G-code: {}", crate::english::error(&err)));
            Value::Null
        }
    };
    let s = selection;
    json!({
        "plate": plate, "engine": engine.kind.name(), "engine_id": slicer::installed::id_of(engine),
        "profiles": {"machine": s.machine, "process": s.process, "filament": s.filament, "bed_type": s.bed_type},
        "print_time_s": out.print_time.as_secs(), "filament_g": (out.filament_grams * 100.0).round() / 100.0,
        "layer_height_mm": r2(out.layer_height), "layers": layers, "warnings": warnings,
        "elapsed_s": out.elapsed.as_secs(), "gcode_3mf": out.gcode_3mf,
        "compatibility_mode": out.compatibility_note.map(crate::english::text),
    })
}

/// Порівняння рушіїв нарізки (R1, крок 2): один `.3mf`/`.stl` нарізають 2–N рушіїв
/// послідовно, кожен зі своїм каталогом профілів. Таблиця метрик — з дельтами до
/// першого рушія й дифом фактично підставлених налаштувань; падіння одного рушія —
/// рядок з помилкою. Пише лише в кеш нарізок Slicenv: проєкт і конфіги рушіїв не
/// чіпає, тож не потребує `--allow-edit` (як `slice_plate`). Пакет іде з одним
/// спільним токеном скасування: `notifications/cancelled` зупиняє все.
pub fn compare_engines(args: CompareEnginesArgs, cancellation: &slicer::SliceCancellation) -> Result<Value> {
    let path = args.path.as_deref().context("pass path, or open a project to compare its plate")?;
    let input = check_ext(path, &["3mf", "stl"])?;
    enough_engines(&args)?;
    let mut selection = slicer::project_selection(&input).unwrap_or_else(|| slicer::Selection {
        machine: String::new(),
        process: String::new(),
        filament: String::new(),
        bed_type: slicer::BED_TYPES[0].into(),
    });
    for (kind, slot, name) in [
        ("machine", &mut selection.machine, &args.machine),
        ("process", &mut selection.process, &args.process),
        ("filament", &mut selection.filament, &args.filament),
    ] {
        if let Some(name) = name {
            *slot = name.clone();
        }
        ensure!(
            !slot.is_empty(),
            "the {kind} profile is not set: pass it explicitly (the model has none)"
        );
    }
    set_bed_type(&mut selection, args.bed_type.as_deref())?;
    let engines = slicer::compare::resolve_engines(&args.engines)?;
    let request = slicer::compare::CompareRequest {
        input,
        plate: args.plate,
        engines,
        selection,
        align: args.align.map(Into::into).unwrap_or_default(),
        allow_newer_file: args.allow_newer_file,
    };
    let options = slicer::compare::CompareOptions { validate: Some(compare_schema_check()) };
    let rows = slicer::compare::compare(&request, &options, cancellation);
    Ok(compare_value(&request, &rows))
}

fn enough_engines(args: &CompareEnginesArgs) -> Result<()> {
    ensure!(
        args.engines.len() >= 2,
        "comparison needs at least 2 engines (got {}): pass ids from list_engines, e.g. “orca:2.4.2”, “slicenv:rattle”",
        args.engines.len()
    );
    Ok(())
}

fn set_bed_type(selection: &mut slicer::Selection, bed: Option<&str>) -> Result<()> {
    if let Some(bed) = bed {
        ensure!(
            slicer::BED_TYPES.contains(&bed),
            "unknown bed type {bed}; allowed: {}",
            slicer::BED_TYPES.join(", ")
        );
        selection.bed_type = bed.to_owned();
    }
    Ok(())
}

/// Порівняння поточної пластини, готове до запуску поза сесією.
pub struct CompareJob {
    request: slicer::compare::CompareRequest,
    /// Що відкинуто для кожного рушія.
    notes: Vec<Vec<String>>,
    /// Копії моделі живуть, доки йде порівняння.
    _inputs: Vec<tempfile::TempPath>,
}

impl CompareJob {
    pub fn run(self, cancellation: &slicer::SliceCancellation) -> Result<Value> {
        let options = slicer::compare::CompareOptions { validate: Some(compare_schema_check()) };
        let rows = slicer::compare::compare(&self.request, &options, cancellation);
        let mut value = compare_value(&self.request, &rows);
        // Файл тимчасовий: його шлях нікому не потрібен.
        value["input"] = Value::Null;
        for (row, notes) in value["engines"].as_array_mut().into_iter().flatten().zip(self.notes) {
            if let Some(warnings) = row["warnings"].as_array_mut() {
                warnings.splice(0..0, notes.into_iter().map(Value::from));
            }
        }
        Ok(value)
    }
}

/// Перевірка значення перед примусовим вирівнюванням — за схемою налаштувань родини
/// цільного рушія (Bambu й Orca розходяться enum/bool, R1, ризик 2: `1 ↔ enabled`).
/// Схема цієї родини не завантажилась — без перевірки (рушій сам відповість кодом −18).
fn compare_schema_check()
-> Arc<dyn Fn(&slicer::EngineKind, &str, &Value) -> Result<(), String> + Send + Sync> {
    Arc::new(|kind, key, value| {
        let name = match kind {
            slicer::EngineKind::Orca | slicer::EngineKind::Slicenv => "orca",
            slicer::EngineKind::Bambu => "bambu",
        };
        let Some((_, schema)) = schemas().iter().find(|(source, _)| *source == name) else {
            return Ok(());
        };
        if !schema.options.contains_key(key) {
            return Err(format!("“{key}” is not in the {name} settings schema"));
        }
        schema.validate(key, value).map(|_| ()).map_err(|e| e.message)
    })
}

/// Вихід `compare_engines`: один рядок на рушій — метрики, дельти до базового,
/// диф конфігів і помилка, якщо цей рушій не нарізав.
fn compare_value(request: &slicer::compare::CompareRequest, rows: &[slicer::compare::EngineOutcome]) -> Value {
    json!({
        "input": request.input, "plate": request.plate, "align": request.align.as_str(),
        "engines": rows.iter().map(compare_row_value).collect::<Vec<_>>(),
    })
}

/// Гранична довжина значення в дифі: довші (шаблони G-code до 12 КБ) обрізаються
/// з «…», щоб відповідь лишалася читацькою.
const DIFF_VALUE_LIMIT: usize = 200;

fn short_value(text: &str) -> String {
    if text.chars().count() > DIFF_VALUE_LIMIT {
        let cut: String = text.chars().take(DIFF_VALUE_LIMIT).collect();
        format!("{cut}…")
    } else {
        text.to_owned()
    }
}

fn compare_row_value(row: &slicer::compare::EngineOutcome) -> Value {
    let metrics = row.metrics.as_ref().map(|m| {
        let slots = |v: &[f64]| v.iter().map(|x| r2(*x)).collect::<Vec<_>>();
        json!({
            "elapsed_s": r2(m.elapsed_s),
            "total_time_s": r2(m.total_time_s),
            "model_time_s": r2(m.model_time_s),
            "layers": m.layers,
            "max_z_mm": m.max_z_mm,
            "filament_mm": m.filament_mm.map(r2),
            "filament_g": m.filament_g.map(r2),
            // По слотах — лише Orca пише `; filament used [mm|cm3|g] =` (Bambu — порожньо).
            "filament_used_mm": slots(&m.filament_used_mm),
            "filament_used_cm3": slots(&m.filament_used_cm3),
            "filament_used_g": slots(&m.filament_used_g),
            "filament_changes": m.filament_changes,
            "config_keys": m.config.len(),
        })
    });
    json!({
        "engine": row.spec, "label": row.label, "ok": row.metrics.is_some(),
        "error": row.error.as_deref().map(crate::english::error), "gcode_3mf": row.gcode_3mf, "warnings": row.warnings.iter().map(|w| crate::english::text(&w.to_string())).collect::<Vec<_>>(),
        "metrics": metrics,
        "deltas": row.deltas.as_ref().map(deltas_value),
        "config_diff": row.config_diff.as_ref().map(diff_value),
        "aligned": row.aligned.as_ref().map(aligned_value),
    })
}

fn deltas_value(d: &slicer::compare::Deltas) -> Value {
    json!({
        "total_time_pct": d.total_time_pct.map(r2),
        "model_time_pct": d.model_time_pct.map(r2),
        "filament_mm_pct": d.filament_mm_pct.map(r2),
        "filament_g_pct": d.filament_g_pct.map(r2),
        "elapsed_pct": d.elapsed_pct.map(r2),
        "layers": d.layers,
        "filament_changes": d.filament_changes,
    })
}

fn diff_entry_value(e: &slicer::compare::ConfigEntry) -> Value {
    json!({
        "key": e.key,
        "base": e.base.as_deref().map(short_value),
        "other": e.other.as_deref().map(short_value),
    })
}

fn diff_value(diff: &slicer::compare::ConfigDiff) -> Value {
    json!({
        "changed": diff.changed.iter().map(diff_entry_value).collect::<Vec<_>>(),
        "added": diff.added.iter().map(diff_entry_value).collect::<Vec<_>>(),
        "removed": diff.removed.iter().map(diff_entry_value).collect::<Vec<_>>(),
        "noise_filtered": diff.noise_filtered,
    })
}

fn aligned_value(a: &slicer::compare::AlignmentReport) -> Value {
    json!({
        "aligned": a.aligned, "forced": a.forced,
        "unaligned": a.unaligned.iter().map(|k| json!({"key": k.key, "reason": k.reason})).collect::<Vec<_>>(),
    })
}

/// Колір слота філаменту: властивість котушки, а не профілю.
const FILAMENT_COLOUR: &str = "filament_colour";

fn selection_json(s: &slicer::Selection) -> Value {
    json!({"machine": s.machine, "process": s.process, "filament": s.filament, "bed_type": s.bed_type})
}

/// Типові профілі принтера; без них — поточні, замінені сумісними.
pub fn machine_defaults(
    store: &PresetStore,
    machine: &str,
    current: Option<&slicer::Selection>,
) -> slicer::Selection {
    store.defaults_for_machine(machine).unwrap_or_else(|| {
        store.sanitize(slicer::Selection {
            machine: machine.to_owned(),
            process: current.map(|s| s.process.clone()).unwrap_or_default(),
            filament: current.map(|s| s.filament.clone()).unwrap_or_default(),
            bed_type: current.map(|s| s.bed_type.clone()).unwrap_or_default(),
        })
    })
}

/// Лише те, що показує `list_profiles`.
fn check_compatible(store: &PresetStore, kind: Kind, machine: &str, name: &str) -> Result<()> {
    if store.compatible(kind, machine).iter().any(|p| p.name == name) {
        return Ok(());
    }
    if kind != Kind::Machine && store.get(kind, name).is_some() {
        bail!("profile “{name}” is not compatible with printer “{machine}”: pick one from list_profiles");
    }
    bail!("no {} profile “{name}”: pick one from list_profiles", kind.dir())
}

fn check_bed_type(bed: &str) -> Result<()> {
    ensure!(
        slicer::BED_TYPES.contains(&bed),
        "unknown bed type {bed}; allowed: {}",
        slicer::BED_TYPES.join(", ")
    );
    Ok(())
}

fn layer_ranges_info(p: &Project, id: u32) -> Result<Value> {
    let ranges: Vec<_> = p
        .object_layer_ranges(id)
        .unwrap_or_default()
        .iter()
        .map(|r| json!({"min_z": r.min_z, "max_z": r.max_z, "values": r.config}))
        .collect();
    Ok(json!({"object": id, "name": p.object(id)?.name, "ranges": ranges}))
}

/// Значення діапазону висот. Рушій застосовує в діапазоні лише налаштування рівня частини, висоту
/// шару й філамент; решту мовчки пропускає — тому помилка.
fn range_wire(schema: &Schema, key: &str, value: &Value) -> Result<String> {
    ensure!(!value.is_null(), "“{key}”: null has no meaning in a height range, drop the key");
    let def = option_def(schema, key)?;
    if key == "extruder" {
        return Ok(to_wire(schema, key, value)?.as_str().unwrap_or_default().to_owned());
    }
    ensure!(
        def.can_override_part() || key == "layer_height",
        "“{key}” has no effect in a height range: set it for the object with set_overrides (scope: object)"
    );
    object_wire(schema, key, value)?.with_context(|| format!("“{key}”: the value is empty"))
}

/// Налаштування об’єкта без службових ключів (`name`, `extruder` тощо).
fn object_values(config: &project::Config) -> Map<String, Value> {
    config
        .iter()
        .filter(|(k, _)| !keeps_on_clear(k))
        .map(|(k, v)| (k.clone(), json!(v)))
        .collect()
}

pub(crate) fn plate_values(plate: &project::Plate) -> Map<String, Value> {
    let mut values = Map::new();
    if let Some(bed) = &plate.bed_type {
        values.insert("curr_bed_type".into(), json!(bed));
    }
    let meta = plate.metadata.as_ref().map(|m| m.metadata()).unwrap_or_default();
    for key in &PLATE_KEYS[1..] {
        if let Some(v) = meta.get(*key) {
            values.insert((*key).into(), json!(v));
        }
    }
    values
}

pub(crate) fn set_plate_value(plate: &mut project::Plate, key: &str, value: Option<String>) {
    if key == "curr_bed_type" {
        plate.bed_type = value;
        return;
    }
    let meta = plate
        .metadata
        .get_or_insert_with(|| project::XmlNode::new("plate"));
    match value {
        Some(v) => meta.set_metadata(key, v),
        None => meta.children.retain(|c| {
            !matches!(c, project::XmlContent::Element(n)
                if n.local_name() == "metadata" && n.attr("key") == Some(key))
        }),
    }
}

/// Опис ключа для підказки в помилці: тип, межі, перелік.
fn option_hint(def: &OptionDef) -> String {
    let mut hint = format!("type {:?}", def.kind);
    if def.vector {
        hint.push_str(" (vector: an array or a single value)");
    }
    match (def.min, def.max) {
        (Some(lo), Some(hi)) => hint.push_str(&format!(", range {lo}…{hi}")),
        (Some(lo), None) => hint.push_str(&format!(", at least {lo}")),
        (None, Some(hi)) => hint.push_str(&format!(", at most {hi}")),
        (None, None) => {}
    }
    if !def.enum_values.is_empty() {
        hint.push_str(&format!(", allowed: {}", def.enum_values.join(", ")));
    }
    hint
}

fn option_def<'a>(schema: &'a Schema, key: &str) -> Result<&'a OptionDef> {
    ensure!(
        !settings::is_metadata_key(key),
        "“{key}” is an internal profile key, not a setting"
    );
    schema.options.get(key).with_context(|| {
        format!(
            "unknown key “{key}”; similar keys: {:?}. explain_setting describes a key",
            similar_keys(key)
        )
    })
}

/// Значення агента → запис Bambu: числа й bool стають рядками, відсотки отримують `%`,
/// векторний ключ — масив. Потім `Schema::validate` (тип, межі, перелік).
fn to_wire(schema: &Schema, key: &str, value: &Value) -> Result<Value> {
    let def = option_def(schema, key)?;
    let atom = |v: &Value| -> Result<String, String> {
        Ok(match v {
            Value::String(s) => s.clone(),
            Value::Bool(b) => if *b { "1" } else { "0" }.into(),
            Value::Number(n) if def.kind.scalar() == OptionType::Percent => format!("{n}%"),
            Value::Number(n) => n.to_string(),
            _ => return Err("expected a string, a number or true/false".into()),
        })
    };
    let wire = match value {
        Value::Array(items) if def.vector => items
            .iter()
            .map(|v| atom(v).map(Value::String))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Array(_) => Err("the key is not a vector: pass a single value, not an array".into()),
        other => atom(other).map(|s| {
            if def.vector {
                json!([s])
            } else {
                Value::String(s)
            }
        }),
    };
    let checked = wire.and_then(|w| schema.validate(key, &w).map(|_| w).map_err(|e| e.message));
    checked.map_err(|message| {
        anyhow::anyhow!(
            "value {value} does not fit “{key}”: {message}; {}",
            option_hint(def)
        )
    })
}

/// До якого профілю належить ключ (за розкладкою сторінок налаштувань).
fn preset_kinds(schema: &Schema, key: &str) -> Vec<PresetType> {
    schema
        .layout
        .iter()
        .filter(|(_, pages)| {
            pages
                .iter()
                .flat_map(|p| &p.groups)
                .flat_map(|g| &g.lines)
                .any(|l| l.options.iter().any(|o| o == key))
        })
        .map(|(kind, _)| *kind)
        .collect()
}

fn preset_wire(schema: &Schema, kind: PresetType, key: &str, value: &Value) -> Result<Option<Value>> {
    if value.is_null() {
        return Ok(None);
    }
    option_def(schema, key)?;
    let kinds = preset_kinds(schema, key);
    if !kinds.is_empty() && !kinds.contains(&kind) {
        bail!(
            "“{key}” is a {} setting, not {}: pass scope: {}",
            kinds[0].directory(),
            kind.directory(),
            kinds[0].directory()
        );
    }
    to_wire(schema, key, value).map(Some)
}

fn object_wire(schema: &Schema, key: &str, value: &Value) -> Result<Option<String>> {
    if value.is_null() {
        return Ok(None);
    }
    let def = option_def(schema, key)?;
    ensure!(
        def.can_override_object(),
        "“{key}” cannot be overridden for a single object: pass scope: process"
    );
    Ok(Some(match to_wire(schema, key, value)? {
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(","),
        Value::String(s) => s,
        other => other.to_string(),
    }))
}

fn plate_wire(schema: &Schema, key: &str, value: &Value) -> Result<Option<String>> {
    ensure!(
        PLATE_KEYS.contains(&key),
        "“{key}” cannot be set for a plate; for a plate: {}. Everything else — scope: process or object",
        PLATE_KEYS.join(", ")
    );
    if value.is_null() {
        return Ok(None);
    }
    if key == "curr_bed_type" {
        let bed = value.as_str().unwrap_or_default();
        check_bed_type(bed)?;
        return Ok(Some(bed.into()));
    }
    match to_wire(schema, key, value)? {
        Value::String(s) => Ok(Some(s)),
        other => Ok(Some(other.to_string())),
    }
}

/// Грань опуклого корпуса для агента: стабільний порядок — за площею, потім за нормаллю.
struct HullFace {
    normal: DVec3,
    area: f64,
    center: DVec3,
}

fn hull_faces(p: &Project, key: InstanceRef) -> Result<Vec<HullFace>> {
    let mut faces: Vec<HullFace> = p
        .convex_hull_planes(key)?
        .into_iter()
        .map(|plane| {
            let (mut sum, mut weight) = (DVec3::ZERO, 0.0);
            for [a, b, c] in &plane.triangles {
                let w = (*b - *a).cross(*c - *a).length() * 0.5;
                sum += (*a + *b + *c) / 3.0 * w;
                weight += w;
            }
            HullFace {
                normal: plane.normal,
                area: plane.area,
                center: if weight > 0.0 { sum / weight } else { DVec3::ZERO },
            }
        })
        .collect();
    faces.sort_by(|a, b| {
        b.area
            .total_cmp(&a.area)
            .then(a.normal.to_array().partial_cmp(&b.normal.to_array()).unwrap_or(std::cmp::Ordering::Equal))
    });
    Ok(faces)
}

fn vec3_precise(v: DVec3) -> Value {
    let r = |x: f64| (x * 1e4).round() / 1e4;
    json!([r(v.x), r(v.y), r(v.z)])
}

fn face_json(index: usize, f: &HullFace) -> Value {
    json!({
        "face": index, "normal": vec3_precise(f.normal), "area_mm2": r2(f.area),
        "center": vec3(f.center), "on_bed": f.normal.z < -0.9999,
    })
}

fn replaced_info(p: &Project, r: &project::ReplacedObject) -> Result<Value> {
    let object = p.object(r.object)?;
    let instances = (0..object.instances.len())
        .map(|instance| instance_info(p, InstanceRef { object: r.object, instance }))
        .collect::<Result<Vec<_>>>()?;
    let differences: Vec<_> = r
        .setting_differences
        .iter()
        .map(|d| json!({"part": d.part, "key": d.key, "project": d.project, "file": d.file}))
        .collect();
    let ranges = r.file_layer_ranges.as_ref().map(|list| {
        list.iter()
            .map(|r| json!({"min_z": r2(r.min_z), "max_z": r2(r.max_z), "values": r.config}))
            .collect::<Vec<_>>()
    });
    Ok(json!({
        "object": r.object, "name": object.name, "file_name": r.file_name, "changed": r.changed,
        "added_parts": r.added_parts, "missing_parts": r.missing_parts,
        "setting_differences": differences, "file_layer_ranges": ranges,
        "extended_layer_range": r.extended_layer_range.map(|(from, to)| json!({"from": r2(from), "to": r2(to)})),
        "instances": instances,
    }))
}

fn instance_info(p: &Project, key: InstanceRef) -> Result<Value> {
    let object = p.object(key.object)?;
    let instance = p.instance(key)?;
    let (scale, rotation, position) = instance.transform.to_scale_rotation_translation();
    let (rx, ry, rz) = rotation.to_euler(EulerRot::XYZ);
    let parts: Vec<_> = object
        .volumes
        .iter()
        .filter(|v| v.kind == project::VolumeKind::Part)
        .collect();
    let bounds = p.instance_bounds(key)?;
    // Файли, з яких додано частини (STL / OBJ / 3MF): їх можна змінити в CAD і перечитати.
    let mut source_files: Vec<String> = object
        .volumes
        .iter()
        .filter_map(|v| v.source_file())
        .map(|f| f.display().to_string())
        .collect();
    source_files.sort();
    source_files.dedup();
    Ok(json!({
        "object": object.id, "instance": key.instance, "name": object.name,
        "printable": instance.printable, "plate": instance.plate,
        "parts": parts.len(), "triangles": parts.iter().map(|v| v.mesh.triangles.len()).sum::<usize>(),
        "position": vec3(position), "rotation_deg": vec3(DVec3::new(rx, ry, rz).map(f64::to_degrees)),
        "scale": vec3(scale),
        "bounds_min": bounds.map(|b| vec3(b.min)), "bounds_max": bounds.map(|b| vec3(b.max)),
        "size_mm": bounds.map(|b| vec3(b.size())),
        "source_files": source_files,
    }))
}

/// `.gcode` читається напряму, `.gcode.3mf` — через першу `Metadata/plate_N.gcode`.
fn read_toolpath(path: &Path) -> Result<gcode::Toolpath> {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("gcode"))
    {
        return gcode::parse_file(path);
    }
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(path)?))?;
    let name = (0..zip.len())
        .filter_map(|i| zip.name_for_index(i)?.ok())
        .filter(|n| n.starts_with("Metadata/plate_") && n.ends_with(".gcode"))
        .min()
        .map(Cow::into_owned)
        .context("the 3MF has no Metadata/plate_N.gcode: the file is not sliced")?;
    let bytes = project::read_limited(&mut zip.by_name(&name)?, project::MAX_ARCHIVE_BYTES)?;
    let text = String::from_utf8(bytes).context("G-code in the 3MF is not UTF-8")?;
    gcode::parse(&text)
}

fn gcode_stats_value(path: &Path) -> Result<Value> {
    let tp =
        read_toolpath(path).with_context(|| format!("could not parse {}", path.display()))?;
    let s = &tp.stats;
    let mut roles: Map<String, Value> = Map::new();
    for seg in tp.segments.iter().filter(|s| s.is_extrusion) {
        let slot = roles
            .entry(crate::english::text(seg.role.name_uk()))
            .or_insert(json!(0.0));
        *slot = json!(slot.as_f64().unwrap_or(0.0) + f64::from(seg.length()));
    }
    for v in roles.values_mut() {
        *v = json!(r2(v.as_f64().unwrap_or(0.0)));
    }
    let point = |v: glam::Vec3| v.to_array().map(|c| r2(f64::from(c)));
    let bounds = tp
        .bounds()
        .map(|(min, max)| json!({"min": point(min), "max": point(max)}));
    let mut out = json!({
        "layers": tp.layer_count(), "segments": tp.segment_count(),
        "print_time_s": duration_json(s.total_estimated_time), "model_time_s": duration_json(s.model_printing_time),
        "filament_g": s.total_filament_weight_g, "filament_m": s.total_filament_length_mm.map(|mm| r2(mm / 1000.0)),
        "filament_cm3": s.total_filament_volume_cm3, "max_z_mm": s.max_z_height,
        "filament_changes": s.total_filament_changes,
        "extrusion_bounds_mm": bounds, "extrusion_mm_by_role": roles,
    });
    // По слотах — лише для формату OrcaSlicer (`; filament used [mm] = a, b, …`).
    if !s.filament_used_mm.is_empty() {
        let r2s = |v: &[f64]| json!(v.iter().map(|x| r2(*x)).collect::<Vec<_>>());
        out["filament_used_mm"] = r2s(&s.filament_used_mm);
        out["filament_used_cm3"] = r2s(&s.filament_used_cm3);
        out["filament_used_g"] = r2s(&s.filament_used_g);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_lists_settings_check_from_project_config() {
        let config = json!({
            "printer_model": "Bambu Lab A1", "nozzle_diameter": ["0.4"], "max_layer_height": ["0.28"],
            "layer_height": "0.6", "wall_loops": "2", "curr_bed_type": "Textured PEI Plate",
            "textured_plate_temp": ["65"],
        });
        let issues = settings_check(config.as_object().unwrap());
        let issues = issues.as_array().unwrap();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0]["rule"], "layer_above_nozzle");
        assert_eq!(issues[0]["severity"], "error");
        assert_eq!(issues[0]["fix"][0]["value"], "0.28");
        assert!(issues[0]["message"].as_str().unwrap().contains("0.6 mm"));
        assert_eq!(settings_check(&Map::new()), json!([]));
    }
}
