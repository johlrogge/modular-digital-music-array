//! What a recording and its export look like, in words and as JSON, for the CLI and the console
//! alike (ADR-040: presentation both share is native code, served as view-models).
//!
//! Pure: the views are built from the library's and the recordings source's answers, and are
//! `Serialize`, so the console sends them as they are. The CLI prints the same text.

mod capture;
pub mod duration;
mod export;
mod import;
mod purge;
mod render;
mod row;
mod text;

pub use capture::{capture_lines, input_lines, session_lines, CaptureState, CaptureView};
pub use export::{
    clamped_warning, export_options, format_text, found_note, level_choices, level_text,
    normalize_text, normalize_wire, parse_normalize, preset, preset_for, presets, ExportOptions,
    ExportPreset, LevelChoice,
};
pub use import::{
    copying_take, failed_lines, has_plan, header_line, new_takes_line, rate_text, status_lines,
    stopped_lines, stored_line, summary_lines, take_line, Estimator, Eta, ImportCommand,
    ImportState, ImportView, LiveKey, Rate, Speeds,
};
pub use purge::freed_text;
pub use render::{percent, phase_word, progress_text, PhaseEta, RenderState, RenderView};
pub use row::{
    clock_text, length_text, recorded_text, recording_name, short_id, PartRow, RecordingRow,
    SHORT_ID_LEN,
};
pub use text::plural;
