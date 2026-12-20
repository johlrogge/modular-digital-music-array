//! The rekordbox import policy (ADR-057), shared by every input and every host: the CLI
//! (`mdma rekordbox import`) and the node (`mdma-usb`).
//!
//! An input stage (a rekordbox XML file, a rekordbox USB stick) hands over a
//! [`Collection`]: the playlists, the match result of each track, and how the input
//! states its facts ([`ImportInput`]). [`import_collection`] does everything after matching:
//! summary, report, playlists, enrichment and energy ([`EnergySync`]), and returns what it
//! did as data (`rekordbox_import_report::ImportReport`). [`words`] is the one wording of
//! that data; [`apply_import`] is `import_collection` followed by printing those lines.
//!
//! - [`stick`]: reading a stick below its canonical root, and resolving its tracks by
//!   file first, then by the metadata ladder.
//! - [`host`]: what the CLI and the node do the same around the per-track [`job`]: identify a
//!   stick file, follow it through the library's conversions, name it in the inbox, apply and
//!   write playlists; the transport (an HTTP put, a local copy) is the host's.
//! - `report`: the missing-tracks report (`--report`) and the shared views of the match
//!   results.
//! - `energy`: the merge of ratings into energy against the last exchanged [`Bases`];
//!   where the bases are kept is the caller's.

mod apply;
mod backfill;
mod energy;
mod enrich;
mod file_read;
mod grid;
pub mod host;
pub mod job;
pub mod ladder;
mod metadata;
mod origin;
pub mod pcm_header;
mod precision;
mod report;
mod selection;
pub mod stick;
pub mod tag_size;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod words;

pub use apply::{
    apply_import, import_collection, match_tracks, no_progress, plan_report, plan_resolved,
    playlist_lines, with_metadata_matcher, Collection, ImportOptions, ImportRun, Phase,
    PlanOptions, Progress,
};
pub use energy::{Bases, EnergyReport, EnergySync};
pub use enrich::{apply_entity, EnrichReport};
pub use origin::Origin;
pub use precision::ImportInput;
pub use report::{grid_report_tsv, track_ref, Entry as PlaylistEntry};
pub use selection::{resolve_playlist_names, NameError};

use std::path::PathBuf;

/// Why an import stopped. The messages are the ones the CLI has always printed.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// Writing to `out` or `err` failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("Failed to write report {}: {error}", path.display())]
    Report {
        path: PathBuf,
        error: std::io::Error,
    },
    #[error("Failed to write playlist: {0}")]
    Playlist(library_ipc_client::ClientError),
    /// A file of the stick (or its root) could not be read.
    #[error("cannot read {}: {error}", path.display())]
    Read {
        path: PathBuf,
        error: std::io::Error,
    },
    /// The stick's `export.pdb` could not be read as a rekordbox database.
    #[error("{}: {error}", path.display())]
    Stick {
        path: PathBuf,
        error: pioneer_import::ReadError,
    },
}
