//! Нарізка через консольний Bambu Studio з установленими Bambu Studio / OrcaSlicer профілями.

mod cli;
pub mod compare;
pub mod condition;
mod enclosure;
mod engine;
pub mod installed;
mod layer_ranges;
mod orca_compat;
pub mod own_engine;
pub mod opc;
mod recolour;
mod guide;
pub use guide::{BAMBU, Glue, GuideColor, GuideFilament, filament_guide};
mod presets;
mod safe_mode;
mod studio_mark;

pub use cli::{
    Cancelled, SliceCancellation, cancel_active_slice, slice_with_engine,
    slice_with_engine_cancellable,
};
pub use cli::{FailureKind, NOTHING_TO_SLICE, PATH_CONFLICT, SAFE_MODE_FAILED_HINT, SliceFailure, explain_failure};
pub mod object_ids;
pub mod sliced;
pub use safe_mode::{
    COMPATIBLE_NOTE, EngineCompat, NO_PROJECT_SETTINGS_NOTE, PlateAssets, Stage, attach_plate_assets,
    engine_compat, engine_crashes_in_safe_mode,
    is_slicenv_package,
};
pub use cli::{Overrides, SliceOutput, SliceWarning, SliceRequest, cache_dir};
pub use engine::{Engine, EngineInfo, EngineKind, version_number};
pub use recolour::recolour;
pub use orca_compat::{ORCA_LEGACY_FILAMENT_KEYS, normalize_orca_config};
pub use presets::{
    BED_TYPES, BedResources, FilamentCatalog, FilamentEntry, ImportCheck, ImportProblem, Kind,
    META_KEYS, PresetInfo, PresetStore, differing_keys, is_meta_key,
    Nozzle, PrinterCatalog, PrinterModel, ProfileCatalogMissing, Selection, bed_image_files,
    bed_type_key, filament_key, nozzle_variants,
    project_selection,
};

pub use paths as product;
