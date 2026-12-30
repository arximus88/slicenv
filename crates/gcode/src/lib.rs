//! Швидкий потоковий парсер G-code Bambu Studio / OrcaSlicer.

mod arc;
mod layer_events;
mod model;
mod parser;
mod report;
mod rhythm;
mod summary;
mod time;
mod view;

pub use arc::tessellate_arc;
pub use layer_events::{FoundAt, FoundEvent, LayerEventScan};
pub use model::{FilamentUse, GcodeStats, Layer, Marker, Role, Segment, Toolpath};
pub use parser::{Cancel, parse, parse_cancellable, parse_file, parse_file_cancellable};
pub use report::{EngineReport, LineRow, Report, Source, ToolRow};
pub use rhythm::{Band, LayerClock, LayerEvent, LayerMakeup, LayerMark, LayerRhythm};
pub use summary::{ProjectSummary, SlicedPlate, summarize};
pub use time::{MoveKind, TimeTotals};
pub use view::{
    ColorScheme, FilamentSlot, RANGE_COLORS, ViewOptions, filament_colors, filament_slots, gradient,
};
