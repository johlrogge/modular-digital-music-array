//! Waveform display profiles (ADR-054 §3): how the 28 narrow bands of a track's spectrum are
//! mapped onto 2-4 coloured display bands, like the EQ of a mixer.
//!
//! Pure: no I/O. A profile is a *definition* (shapes, frequencies, colours); the weights that
//! map narrow bands onto display bands are always computed from it, never stored.
//!
//! Profile facts (the codec for storing custom profiles on a node, ADR-054 W5) are deferred by
//! the ADR's 2026-12-16 amendment and are not part of this component yet.

mod builtin;
mod error;
mod model;
mod response;
mod weights;

pub use builtin::{builtin, builtins, default_profile, resolve, DEFAULT_ID};
pub use error::ProfileError;
pub use model::{
    Colour, Core, Curve, DisplayBand, Hz, Normalise, Profile, ProfileId, QFactor, Shape, Slope,
    MAX_BANDS, MAX_FREQUENCY_HZ, MAX_Q, MIN_BANDS, MIN_FREQUENCY_HZ, MIN_Q, SILENCE_FLOOR,
    ZOOM_HEADROOM,
};
pub use weights::{Weights, POINTS_PER_BAND};

/// Checks that no two profiles share an id (ADR-054 §3.2: unique ids), e.g. a custom profile
/// against the built-ins.
pub fn ensure_unique_ids(profiles: &[Profile]) -> Result<(), ProfileError> {
    for (i, profile) in profiles.iter().enumerate() {
        if profiles[..i].iter().any(|p| p.id() == profile.id()) {
            return Err(ProfileError::DuplicateId(profile.id().clone()));
        }
    }
    Ok(())
}
