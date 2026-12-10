//! The rekordbox import policy (ADR-057), shared by every input and every host: the CLI
//! (`mdma rekordbox import`) and the node (`mdma-usb`).
//!
//! An input stage (a rekordbox XML file, a rekordbox USB stick) hands over a
//! [`Collection`]: the playlists, the match result of each track, and how the input
//! states its facts ([`ImportInput`]). [`apply_import`] does everything after matching:
//! summary, report, playlists, enrichment ([`EnrichReport`]) and energy ([`EnergySync`]).
//!
//! - [`stick`]: reading a stick below its canonical root, and resolving its tracks by
//!   file first, then by the metadata ladder.
//! - `report`: the missing-tracks report (`--report`) and the shared views of the match
//!   results.
//! - `energy`: the merge of ratings into energy against the last exchanged [`Bases`];
//!   where the bases are kept is the caller's.

mod apply;
mod energy;
mod enrich;
mod grid;
mod precision;
mod report;
pub mod stick;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

pub use apply::{
    apply_import, apply_resolved, match_tracks, with_metadata_matcher, Collection, ImportOptions,
};
pub use energy::{Bases, Conflict, EnergyReport, EnergySync};
pub use precision::ImportInput;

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
