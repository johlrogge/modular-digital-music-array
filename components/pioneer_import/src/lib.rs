//! Reads a rekordbox USB stick (ADR-057) as the source-neutral rekordbox model
//! (`rekordbox_xml`'s `RekordboxTrack` and `RekordboxPlaylist`) that the XML import already
//! applies.
//!
//! The stick is read through cdj-media's music-level reader (its ADR-024): this crate maps
//! what it answers and words what it leaves out. It opens no file itself: the host hands
//! [`read_stick`] a [`StickSource`], its own file access to the stick.
//!
//! Nothing is rounded below what the stick holds: a beat's millisecond goes into
//! `inizio_seconds` (`f64`), hundredths of a BPM into `bpm` (`f32`) and a cue's millisecond
//! into `start_seconds` (`f64`), all without loss. Every PQTZ beat from the first downbeat on is
//! rebuilt from the track's `TempoSet` within 1 ms, the stick's own resolution; the first
//! anchor is the first downbeat at the exact ms the stick gives it (the beats before it are
//! not described), so what an import compares, the bar phase, is the stick's own.

mod grid;
mod model;
mod reader;

/// The path of a file on a stick, as [`StickSource::read`] is asked for it
/// (`/PIONEER/rekordbox/export.pdb`).
pub use cdj_media::layout::StickPath as SourcePath;
/// Where the reader gets a stick's files (cdj-media's transport boundary): a host implements
/// it over its own file access. Only `PIONEER/` files are read through it, never audio.
pub use cdj_media::stick::StickSource;
pub use model::{StickCollection, StickTrack, StickWarning};
pub use reader::{read_stick, ReadError};
