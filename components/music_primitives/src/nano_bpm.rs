use serde::{Deserialize, Serialize};
use std::fmt;
use std::num::NonZeroU64;

use crate::{Bpm, BpmError};

/// The tempo of an exact beat grid, in billionths of a BPM (ADR-069).
///
/// A [`Bpm`] is hundredths, which is what the library shows and filters by; a grid's own tempo
/// is this finer one, so a grid can name rekordbox's real period (81.2166 BPM, not 81.22) even
/// over a mix of tens of thousands of beats, where the tempos that reproduce every beat are a
/// strip a few nBPM wide. The range is that of [`Bpm`] after rounding: every `NanoBpm` rounds
/// to a valid [`Bpm`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub struct NanoBpm(NonZeroU64);

/// 20.00 BPM rounded up from 19.995 BPM.
pub(crate) const MIN_NANO: u64 = 19_995_000_000;
/// 999.99 BPM rounded down from 999.994999999 BPM.
pub(crate) const MAX_NANO: u64 = 999_994_999_999;
/// Billionths per hundredth of a BPM.
const NANO_PER_HUNDREDTH: u64 = 10_000_000;

impl NanoBpm {
    /// A tempo of `nano` billionths of a BPM.
    pub fn new(nano: u64) -> Result<Self, BpmError> {
        if !(MIN_NANO..=MAX_NANO).contains(&nano) {
            return Err(BpmError::OutOfRange(nano as f32 / 1_000_000_000.0));
        }
        NonZeroU64::new(nano)
            .map(Self)
            .ok_or(BpmError::OutOfRange(0.0))
    }

    /// Billionths of a BPM.
    pub fn get(self) -> u64 {
        self.0.get()
    }

    /// Whether this tempo is a whole number of hundredths of a BPM: a legacy tempo, exactly.
    pub fn is_hundredths(self) -> bool {
        self.get().is_multiple_of(NANO_PER_HUNDREDTH)
    }

    /// The same tempo in hundredths, rounded to the nearest (halves round up): what the library
    /// shows and the legacy wire field holds.
    pub fn to_bpm(self) -> Bpm {
        let hundredths = (self.get() + NANO_PER_HUNDREDTH / 2) / NANO_PER_HUNDREDTH;
        // In range by construction.
        let hundredths = u32::try_from(hundredths).unwrap_or(u32::MAX);
        Bpm::try_from(hundredths).unwrap_or_else(|_| unreachable!("NanoBpm is in Bpm range"))
    }
}

impl From<Bpm> for NanoBpm {
    /// Exact: hundredths times 10 000 000.
    fn from(bpm: Bpm) -> Self {
        let nano = u64::from(bpm.as_hundredths()) * NANO_PER_HUNDREDTH;
        Self(NonZeroU64::new(nano).unwrap_or_else(|| unreachable!("a Bpm is not 0")))
    }
}

impl TryFrom<u64> for NanoBpm {
    type Error = BpmError;

    fn try_from(nano: u64) -> Result<Self, Self::Error> {
        Self::new(nano)
    }
}

impl From<NanoBpm> for u64 {
    fn from(b: NanoBpm) -> u64 {
        b.get()
    }
}

impl fmt::Display for NanoBpm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.6}", self.get() as f64 / 1_000_000_000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;

    #[test]
    fn a_legacy_tempo_converts_exactly() {
        let bpm = Bpm::try_from(8122).unwrap();
        assert_eq!(NanoBpm::from(bpm).get(), 81_220_000_000);
        assert_eq!(NanoBpm::from(bpm).to_bpm(), bpm);
        assert!(NanoBpm::from(bpm).is_hundredths());
        assert!(!NanoBpm::new(81_216_600_000).unwrap().is_hundredths());
    }

    #[test]
    fn rounding_to_hundredths_halves_round_up() {
        let hundredths = |n| NanoBpm::new(n).unwrap().to_bpm().as_hundredths();
        assert_eq!(hundredths(81_216_600_000), 8122);
        assert_eq!(hundredths(81_215_000_000), 8122);
        assert_eq!(hundredths(81_214_999_999), 8121);
    }

    #[test]
    fn the_range_is_the_bpm_range_after_rounding() {
        assert!(NanoBpm::new(0).is_err());
        assert!(NanoBpm::new(MIN_NANO - 1).is_err());
        assert_eq!(
            NanoBpm::new(MIN_NANO).unwrap().to_bpm().as_hundredths(),
            2000
        );
        assert_eq!(
            NanoBpm::new(MAX_NANO).unwrap().to_bpm().as_hundredths(),
            99_999
        );
        assert!(NanoBpm::new(MAX_NANO + 1).is_err());
    }

    #[test]
    fn it_is_a_plain_number_on_the_wire() {
        let m = NanoBpm::new(81_216_600_000).unwrap();
        assert_eq!(serde_json::to_string(&m).unwrap(), "81216600000");
        assert_eq!(serde_json::from_str::<NanoBpm>("81216600000").unwrap(), m);
        assert!(serde_json::from_str::<NanoBpm>("5").is_err());
        assert_eq!(m.to_string(), "81.216600");
    }

    proptest! {
        #[test]
        fn every_hundredth_round_trips(h in 2_000u32..=99_999) {
            let bpm = Bpm::try_from(h).unwrap();
            prop_assert_eq!(NanoBpm::from(bpm).to_bpm(), bpm);
        }

        #[test]
        fn rounding_is_within_half_a_hundredth(n in MIN_NANO..=MAX_NANO) {
            let nano = NanoBpm::new(n).unwrap();
            let back = i128::from(nano.to_bpm().as_hundredths()) * 10_000_000;
            prop_assert!((back - i128::from(n)).abs() <= 5_000_000);
        }
    }
}
