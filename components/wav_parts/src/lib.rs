//! One continuous PCM stream as WAV parts, each capped in size, and the repair of a part a
//! crash interrupted. Pure: the parts go wherever the `SinkFactory` puts them.
//!
//! Every part is a complete WAV (`fmt `, a `bext` whose TimeReference is the frame offset of
//! the part's first frame, then `data`), so each is playable alone and the sequence is
//! continuous by TimeReference (ADR-039 section 6.4).

mod error;
mod format;
mod header;
mod manifest;
mod repair;
mod writer;

pub use error::WavPartsError;
pub use format::{PartCap, PcmFormat, DEFAULT_PART_CAP};
pub use manifest::{SessionManifest, SessionState};
pub use repair::{repair, Repaired};
pub use writer::{DirSinks, Finished, PartInfo, PartSink, PartWriter, SinkFactory};
