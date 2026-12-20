//! Why a profile is refused.

use crate::model::{
    ProfileId, MAX_BANDS, MAX_FREQUENCY_HZ, MAX_Q, MIN_BANDS, MIN_FREQUENCY_HZ, MIN_Q,
};

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ProfileError {
    #[error("a number must be finite and above zero, got {0}")]
    NotPositive(f64),
    #[error("a profile has {} to {} display bands, got {}", MIN_BANDS, MAX_BANDS, .0)]
    BandCount(usize),
    #[error(
        "band {band}: {hz} Hz is outside {} Hz to {} Hz",
        MIN_FREQUENCY_HZ,
        MAX_FREQUENCY_HZ
    )]
    FrequencyOutOfRange { band: usize, hz: f64 },
    #[error("band {band}: frequencies must ascend (within the band, then from band to band)")]
    NotAscending { band: usize },
    #[error("band {band}: another band already has this shape")]
    DuplicateBand { band: usize },
    #[error("band {band}: q {q} is outside {} to {}", MIN_Q, MAX_Q)]
    QOutOfRange { band: usize, q: f64 },
    #[error("band {band}: a display band needs a name")]
    EmptyBandName { band: usize },
    #[error("a profile id is a slug of a-z, 0-9 and '-', got {0:?}")]
    InvalidId(String),
    #[error("a profile needs a name")]
    EmptyName,
    #[error("a colour is #rrggbb, got {0:?}")]
    InvalidColour(String),
    #[error("two profiles share the id {0}")]
    DuplicateId(ProfileId),
}
