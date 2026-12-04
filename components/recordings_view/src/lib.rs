//! What a recording and its export look like, in words and as JSON, for the CLI and the console
//! alike (ADR-040: presentation both share is native code, served as view-models).
//!
//! Pure: the views are built from the library's and the recordings source's answers, and are
//! `Serialize`, so the console sends them as they are. The CLI prints the same text.

pub mod duration;
mod export;
mod render;
mod row;

pub use export::{
    clamped_warning, format_text, found_note, level_text, normalize_text, preset, preset_for,
    presets, ExportPreset,
};
pub use render::{percent, phase_word, progress_text, PhaseEta, RenderState, RenderView};
pub use row::{
    clock_text, length_text, recorded_text, short_id, PartRow, RecordingRow, SHORT_ID_LEN,
};
