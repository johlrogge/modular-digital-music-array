//! Reads a rekordbox USB stick (ADR-057): the bytes of `export.pdb` and of the analysis files
//! it names, as the source-neutral rekordbox model (`rekordbox_xml`'s `RekordboxTrack` and
//! `RekordboxPlaylist`) that the XML import already applies.
//!
//! Pure: no filesystem access. The caller passes the `export.pdb` bytes and a function that
//! fetches an analysis file by its stick path ([`read_stick`]).
//!
//! Nothing is rounded below what the stick holds: a beat's millisecond goes into
//! `inizio_seconds` (`f64`), hundredths of a BPM into `bpm` (`f32`) and a cue's millisecond
//! into `start_seconds` (`f64`), all without loss. Every PQTZ beat is rebuilt from the
//! track's `TempoSet` within 1 ms, the stick's own resolution.

mod grid;
mod model;
mod reader;

pub use model::{StickCollection, StickTrack, StickWarning};
pub use reader::{read_stick, ReadError};
