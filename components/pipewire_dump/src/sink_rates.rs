use std::collections::BTreeSet;
use std::num::NonZeroU32;

/// The sample rates a node accepts, as far as the device told us.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SinkRates {
    /// The device did not say.
    #[default]
    Unknown,
    /// Every rate from `min` to `max`, inclusive.
    Range { min: NonZeroU32, max: NonZeroU32 },
    /// Exactly these rates.
    Discrete(BTreeSet<NonZeroU32>),
}

impl SinkRates {
    /// True when the sink is known to accept `rate`. An unknown sink supports
    /// nothing: callers decide what to assume.
    pub fn supports(&self, rate: NonZeroU32) -> bool {
        match self {
            Self::Unknown => false,
            Self::Range { min, max } => *min <= rate && rate <= *max,
            Self::Discrete(rates) => rates.contains(&rate),
        }
    }

    /// The highest rate the sink accepts, if it said.
    pub fn max(&self) -> Option<NonZeroU32> {
        match self {
            Self::Unknown => None,
            Self::Range { max, .. } => Some(*max),
            Self::Discrete(rates) => rates.last().copied(),
        }
    }

    fn min(&self) -> Option<NonZeroU32> {
        match self {
            Self::Unknown => None,
            Self::Range { min, .. } => Some(*min),
            Self::Discrete(rates) => rates.first().copied(),
        }
    }

    /// What a sink that offers both `self` and `other` accepts: the union of
    /// two discrete sets, otherwise the span from the lowest minimum to the
    /// highest maximum.
    ///
    /// The span also covers any gap between two disjoint ranges (or a range
    /// and a discrete rate away from it), so a rate in such a gap is reported
    /// as supported. Real sinks list overlapping ranges, and a gap can only
    /// matter for a non-standard source rate, so the merge is not narrowed.
    pub fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown, rates) | (rates, Self::Unknown) => rates,
            (Self::Discrete(mut a), Self::Discrete(b)) => {
                a.extend(b);
                Self::Discrete(a)
            }
            (a, b) => match (a.min().min(b.min()), a.max().max(b.max())) {
                (Some(min), Some(max)) => Self::Range { min, max },
                _ => Self::Unknown,
            },
        }
    }
}

/// Constructors for tests, here and in the crates that plan with rates.
#[cfg(any(test, feature = "test-support"))]
use crate::test_support::hz;

#[cfg(any(test, feature = "test-support"))]
impl SinkRates {
    /// Exactly these rates. Panics on a zero rate.
    pub fn discrete(rates: &[u32]) -> Self {
        Self::Discrete(rates.iter().map(|r| hz(*r)).collect())
    }

    /// Every rate from `min` to `max`. Panics on a zero rate.
    pub fn range(min: u32, max: u32) -> Self {
        Self::Range {
            min: hz(min),
            max: hz(max),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_supports_inclusive_bounds() {
        let s = SinkRates::Range {
            min: hz(44_100),
            max: hz(96_000),
        };
        assert!(s.supports(hz(44_100)));
        assert!(s.supports(hz(96_000)));
        assert!(!s.supports(hz(32_000)));
        assert!(!s.supports(hz(192_000)));
    }

    #[test]
    fn discrete_supports_only_members() {
        let s = SinkRates::Discrete([hz(48_000)].into());
        assert!(s.supports(hz(48_000)));
        assert!(!s.supports(hz(44_100)));
    }

    #[test]
    fn unknown_supports_nothing() {
        assert!(!SinkRates::Unknown.supports(hz(48_000)));
    }

    #[test]
    fn max_is_the_highest_accepted_rate() {
        assert_eq!(SinkRates::Unknown.max(), None);
        assert_eq!(
            SinkRates::Range {
                min: hz(44_100),
                max: hz(96_000)
            }
            .max(),
            Some(hz(96_000))
        );
        assert_eq!(
            SinkRates::Discrete([hz(44_100), hz(48_000)].into()).max(),
            Some(hz(48_000))
        );
    }

    #[test]
    fn merging_a_range_with_a_discrete_set_spans_both() {
        let range = SinkRates::Range {
            min: hz(44_100),
            max: hz(96_000),
        };
        let set = SinkRates::Discrete([hz(48_000), hz(192_000)].into());
        assert_eq!(
            range.merge(set),
            SinkRates::Range {
                min: hz(44_100),
                max: hz(192_000)
            }
        );
    }

    #[test]
    fn merging_unknown_changes_nothing() {
        let set = SinkRates::Discrete([hz(48_000)].into());
        assert_eq!(SinkRates::Unknown.merge(set.clone()), set);
    }
}
