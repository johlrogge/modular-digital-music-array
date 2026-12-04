//! The recordings view's routes (ADR-039): reads (`list`), the file of a finished render
//! (`render`), and the writes that state facts about a recording (`metadata`, `cover`).

mod cover;
mod export;
mod list;
mod metadata;
mod render;
#[cfg(test)]
mod test_data;

pub use cover::{put_cover, put_recording_cover, COVER_MAX_BYTES};
pub use export::{start as start_export, status as export_status};
pub use list::{bin, list, presets};
pub use metadata::patch;
pub use render::download_render;

use super::fail;
use axum::{http::StatusCode, response::Response};
use library_ipc_client::RecordingId;

/// The recording a path names, or the 400 response for an id that is not one.
#[allow(clippy::result_large_err)]
fn parse_recording_id(id: &str) -> Result<RecordingId, Response> {
    id.parse::<RecordingId>().map_err(|_| {
        fail(
            StatusCode::BAD_REQUEST,
            format!("{id:?} is not a recording id"),
        )
    })
}
