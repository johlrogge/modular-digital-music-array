//! What a recorder import states about takes and recordings, and where it keeps them
//! (ADR-039 §5.2, §6.1).
//!
//! Pure: no I/O, no USB, no audio. The `recordings.*` service facts with their typed values
//! ([`facts`]), the recorder's naive clock ([`time`]) and the take store's paths ([`layout`]).
//! The library stores the facts without reading them (ADR-035); readers decode them here.

pub mod download_name;
pub mod facts;
pub mod layout;
pub mod render_key;
pub mod take_name;
pub mod time;

pub use download_name::download_file_name;
pub use facts::{
    DateError, DecodeError, ImportRecord, PeakError, RecordedReading, RecordingArtist,
    RecordingCover, RecordingDate, RecordingDescription, RecordingGenre, RecordingMeasurements,
    RecordingMetadata, RecordingOrigin, RecordingParts, RecordingTitle, RecordingsFact, SamplePeak,
    SourceDevice, StoredAs, TakeFormat, TakeInfo, TextError,
};
pub use layout::{CoverKind, TakeLayout};
pub use render_key::{ExportKey, MasterKey, PartsKey};
pub use take_name::{InvalidTakeName, Sequence, TakeName};
pub use time::RecorderTime;
