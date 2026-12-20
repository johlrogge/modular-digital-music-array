//! Pioneer CDJ stick export (ADR-045): MDMA's playlists to a USB stick a CDJ-2000/NXS plays
//! without rekordbox.
//!
//! The writing side of `cdj-media` (`pioneer_import` is the reading side, ADR-057). It holds the mapping of a track to cdj-media's
//! `NewTrack` ([`map_track`]), the reader of the written AIFF's properties ([`AiffAudio`]) and
//! the pipeline: [`plan`] (preflight and its warnings, before anything is downloaded), then
//! [`build_stick`]. How the audio gets to the stick is the caller's: a function argument, not
//! a trait.

mod aiff_pcm;
mod analysis;
mod artwork;
mod key;
mod mapping;
mod model;
mod pipeline;
mod tags;

pub use aiff_pcm::{AiffAudio, AiffError};
pub use artwork::{artwork_jpeg, ArtworkError, ARTWORK_SIDE};
pub use key::{key_text, KeyNotation};
pub use mapping::{map_track, Mapped, MappingNotes};
pub use model::{Day, SkipReason, Skipped, StickPlaylist, StickTrack};
pub use pipeline::{
    build_stick, plan, ArtworkFailure, ArtworkSummary, FsKind, FsPolicy, Placed, Plan, Probes,
    StageError, StageFailure, StickError, StickOptions, StickReport, WaveformFailure,
    WaveformSummary, INCOMPLETE_MARKER, STAGING_DIR,
};
pub use tags::{export_tags, stick_tags, ExportTags, StickTags};
