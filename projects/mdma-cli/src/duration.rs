//! How a length of time is written, once, for every command that shows one.

/// How much of a long time is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Precision {
    /// Whole seconds in every unit: `1h02m06s`, `8m19s`, `42s`.
    Seconds,
    /// Seconds only while the time is under an hour: `1h02m`, `8m19s`, `42s`. For lengths and
    /// times left, where the seconds of an hour or more are noise.
    Minutes,
}

/// `seconds` in the largest units that matter.
pub(crate) fn duration_text(seconds: u64, precision: Precision) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match (hours, minutes, precision) {
        (0, 0, _) => format!("{seconds}s"),
        (0, _, _) => format!("{minutes}m{seconds:02}s"),
        (_, _, Precision::Seconds) => format!("{hours}h{minutes:02}m{seconds:02}s"),
        (_, _, Precision::Minutes) => format!("{hours}h{minutes:02}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn under_an_hour_both_precisions_say_the_same() {
        for (seconds, text) in [(0, "0s"), (42, "42s"), (499, "8m19s"), (725, "12m05s")] {
            assert_eq!(duration_text(seconds, Precision::Seconds), text);
            assert_eq!(duration_text(seconds, Precision::Minutes), text);
        }
    }

    #[test]
    fn from_an_hour_up_seconds_are_kept_or_dropped_as_asked() {
        for (seconds, whole, short) in [
            (3_600, "1h00m00s", "1h00m"),
            (3_726, "1h02m06s", "1h02m"),
            (4_241, "1h10m41s", "1h10m"),
            (7_090, "1h58m10s", "1h58m"),
        ] {
            assert_eq!(duration_text(seconds, Precision::Seconds), whole);
            assert_eq!(duration_text(seconds, Precision::Minutes), short);
        }
    }
}
