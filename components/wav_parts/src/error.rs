use std::io;
use thiserror::Error;

/// Why a part could not be written, repaired or described.
#[derive(Debug, Error)]
pub enum WavPartsError {
    #[error("i/o failed: {0}")]
    Io(#[from] io::Error),
    #[error("invalid PCM format: {0}")]
    InvalidFormat(String),
    #[error("part cap of {cap} bytes does not fit one {frame_bytes}-byte frame")]
    CapTooSmall { cap: u64, frame_bytes: u64 },
    #[error("part cap of {0} bytes is too large for a WAV part")]
    CapTooLarge(u64),
    #[error("invalid session name {0:?}: use letters, digits, '-', '_' and '.'")]
    InvalidSession(String),
    #[error("not a part written by wav_parts: {0}")]
    NotAPart(&'static str),
    #[error("the part is {len} bytes, short of its header: a crash right after it was created")]
    IncompleteHeader { len: u64 },
    #[error("an earlier write failed; repair the last part and start a new session")]
    Failed,
    #[error("the writer is finished")]
    Closed,
    #[error("manifest is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
}
