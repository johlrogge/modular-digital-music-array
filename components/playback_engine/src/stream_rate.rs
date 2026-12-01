//! Choosing the rate of the output stream for a source at a given rate.
//!
//! Policy: listening is bit-perfect at the track's rate when the sink supports
//! it. Otherwise our engine resamples to a rate the sink does support. Samples
//! are never fed to a stream at a rate other than the one it was opened with.

use std::num::NonZeroU32;

pub use audio_output::SinkRates;

/// Rates tried, in ascending order, when a range sink needs a different rate.
pub const STANDARD_RATES: [u32; 10] = [
    44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000, 705_600, 768_000,
];

/// How the source reaches the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conversion {
    /// The sink supports the source rate: samples pass through untouched.
    BitPerfect,
    /// The engine resamples `from` the source rate `to` the stream rate.
    Resampled { from: NonZeroU32, to: NonZeroU32 },
    /// The sink's rates are unknown: the source rate is used as is, unchecked.
    Unchecked,
}

/// The stream rate to open and how the source gets there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamPlan {
    pub rate: NonZeroU32,
    pub conversion: Conversion,
}

/// Plan the stream for a source at `source_rate` playing to `sink`.
pub fn plan_stream(source_rate: NonZeroU32, sink: &SinkRates) -> StreamPlan {
    if sink.supports(source_rate) {
        return StreamPlan {
            rate: source_rate,
            conversion: Conversion::BitPerfect,
        };
    }
    match nearest_supported(source_rate, sink) {
        Some(to) => StreamPlan {
            rate: to,
            conversion: Conversion::Resampled {
                from: source_rate,
                to,
            },
        },
        // A sink that lists no rate at all (`Unknown`) tells us nothing.
        None => StreamPlan {
            rate: source_rate,
            conversion: Conversion::Unchecked,
        },
    }
}

/// The rate to resample to when the sink does not support `source`: the
/// smallest supported rate above it, else the largest supported rate.
fn nearest_supported(source: NonZeroU32, sink: &SinkRates) -> Option<NonZeroU32> {
    match sink {
        SinkRates::Unknown => None,
        SinkRates::Discrete(rates) => rates
            .range(source..)
            .next()
            .or_else(|| rates.last())
            .copied(),
        SinkRates::Range { min, max } => {
            let standard = || {
                STANDARD_RATES
                    .iter()
                    .filter_map(|r| NonZeroU32::new(*r))
                    .filter(|r| min <= r && r <= max)
            };
            Some(
                standard()
                    .find(|r| *r >= source)
                    .or_else(|| standard().next_back())
                    .unwrap_or(*max),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_output::test_support::hz;

    #[test]
    fn source_rate_inside_a_wide_range_is_bit_perfect_not_max() {
        let plan = plan_stream(hz(44_100), &SinkRates::range(44_100, 768_000));
        assert_eq!(plan.rate, hz(44_100));
        assert_eq!(plan.conversion, Conversion::BitPerfect);
    }

    #[test]
    fn forty_eight_k_in_a_wide_range_is_bit_perfect() {
        let plan = plan_stream(hz(48_000), &SinkRates::range(44_100, 768_000));
        assert_eq!(plan.rate, hz(48_000));
        assert_eq!(plan.conversion, Conversion::BitPerfect);
    }

    #[test]
    fn unsupported_source_in_discrete_set_is_resampled_up() {
        let plan = plan_stream(hz(44_100), &SinkRates::discrete(&[48_000]));
        assert_eq!(plan.rate, hz(48_000));
        assert_eq!(
            plan.conversion,
            Conversion::Resampled {
                from: hz(44_100),
                to: hz(48_000)
            }
        );
    }

    #[test]
    fn source_above_range_gets_the_largest_standard_rate_in_range() {
        let plan = plan_stream(hz(192_000), &SinkRates::range(44_100, 96_000));
        assert_eq!(plan.rate, hz(96_000));
        assert_eq!(
            plan.conversion,
            Conversion::Resampled {
                from: hz(192_000),
                to: hz(96_000)
            }
        );
    }

    #[test]
    fn source_below_range_gets_the_smallest_standard_rate_in_range() {
        let plan = plan_stream(hz(32_000), &SinkRates::range(44_100, 96_000));
        assert_eq!(plan.rate, hz(44_100));
    }

    #[test]
    fn discrete_set_picks_smallest_rate_above_source() {
        let plan = plan_stream(hz(88_200), &SinkRates::discrete(&[44_100, 48_000, 96_000]));
        assert_eq!(plan.rate, hz(96_000));
    }

    #[test]
    fn discrete_set_without_higher_rate_picks_the_largest() {
        let plan = plan_stream(hz(192_000), &SinkRates::discrete(&[44_100, 48_000, 96_000]));
        assert_eq!(plan.rate, hz(96_000));
    }

    #[test]
    fn range_without_standard_rate_falls_back_to_max() {
        let plan = plan_stream(hz(30_000), &SinkRates::range(31_000, 33_000));
        assert_eq!(plan.rate, hz(33_000));
    }

    #[test]
    fn unknown_sink_uses_the_source_rate_unchecked() {
        let plan = plan_stream(hz(44_100), &SinkRates::Unknown);
        assert_eq!(plan.rate, hz(44_100));
        assert_eq!(plan.conversion, Conversion::Unchecked);
    }
}
