//! The recorder's clock.
//!
//! A recorder stamps its files with wall-clock time and knows no time zone and no daylight saving.
//! Every reading is therefore kept as what it is, a naive wall-clock time ([`RecorderTime`]), and
//! all arithmetic between readings (how long, which day, does one start where another ended) is
//! done on naive time, where an hour never repeats or goes missing. A reading becomes an instant
//! only at the edge, with a zone that is passed in ([`RecorderTime::to_instant`]).
//!
//! The card's filesystem stores the wall-clock reading and the kernel hands it over as seconds
//! since the epoch. The node mounts the card with `time_offset=0`, so those seconds are the
//! reading read as UTC whatever the node's own zone is, and [`RecorderTime::from_system_time`]
//! reads them back as a wall clock.

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

/// A wall-clock reading of the recorder's clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RecorderTime(NaiveDateTime);

impl RecorderTime {
    pub const fn new(reading: NaiveDateTime) -> Self {
        Self(reading)
    }

    pub fn naive(self) -> NaiveDateTime {
        self.0
    }

    /// The day of the reading.
    pub fn date(self) -> NaiveDate {
        self.0.date()
    }

    /// This reading `duration` later; `None` if that is out of range, never a wrong time.
    pub fn checked_add(self, duration: Duration) -> Option<Self> {
        self.0.checked_add_signed(duration).map(Self)
    }

    /// This reading `duration` earlier; `None` if that is out of range.
    pub fn checked_sub(self, duration: Duration) -> Option<Self> {
        self.0.checked_sub_signed(duration).map(Self)
    }

    /// The reading a filesystem timestamp stands for (see the module docs): its seconds since
    /// the epoch, read as the wall clock they were written as.
    pub fn from_system_time(timestamp: SystemTime) -> Option<Self> {
        let seconds = timestamp.duration_since(UNIX_EPOCH).ok()?.as_secs();
        DateTime::from_timestamp(i64::try_from(seconds).ok()?, 0).map(|time| Self(time.naive_utc()))
    }

    /// How long after `earlier` this reading is (negative when it is before).
    pub fn since(self, earlier: Self) -> Duration {
        self.0 - earlier.0
    }

    /// The instant this reading is in the zone `tz`, for every reading:
    ///
    /// - a reading that happened twice (the clock went back) is the first time;
    /// - a reading that never happened (the clock went forward) is taken at the offset the zone
    ///   had just before the gap, so it falls where the missing hour would have put it;
    /// - a zone that cannot place a reading at all reads it as UTC.
    pub fn to_instant<Tz: TimeZone>(self, tz: &Tz) -> DateTime<Utc> {
        let reading = self.0;
        if let Some(time) = tz.from_local_datetime(&reading).earliest() {
            return time.with_timezone(&Utc);
        }
        // Inside a gap of g hours: the reading g hours later exists, and at the offset after the
        // gap it is the same instant as this reading at the offset before it.
        [1, 2, 3]
            .into_iter()
            .find_map(|hours| {
                let later = self.checked_add(Duration::hours(hours))?.0;
                let placed = tz.from_local_datetime(&later).earliest()?;
                Some(placed.with_timezone(&Utc))
            })
            .unwrap_or_else(|| Utc.from_utc_datetime(&reading))
    }
}

impl fmt::Display for RecorderTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.format("%Y-%m-%d %H:%M:%S"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::Europe::Stockholm;
    use pretty_assertions::assert_eq;
    use std::time::Duration as StdDuration;

    fn reading(text: &str) -> RecorderTime {
        RecorderTime::new(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").unwrap())
    }

    fn utc(time: RecorderTime) -> String {
        time.to_instant(&Stockholm)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    }

    #[test]
    fn a_filesystem_timestamp_is_a_wall_clock_reading() {
        // 2026-03-15 00:13:44, as the card stores it.
        let stamp = UNIX_EPOCH + StdDuration::from_secs(1_773_533_624);
        assert_eq!(
            RecorderTime::from_system_time(stamp),
            Some(reading("2026-03-15 00:13:44"))
        );
        assert_eq!(
            RecorderTime::from_system_time(UNIX_EPOCH - StdDuration::from_secs(1)),
            None
        );
    }

    #[test]
    fn readings_are_added_and_compared_on_the_naive_clock() {
        let start = reading("2026-03-14 23:11:37");
        let end = start.checked_add(Duration::seconds(3726)).unwrap();
        assert_eq!(end, reading("2026-03-15 00:13:43"));
        assert_eq!(end.since(start), Duration::seconds(3726));
        assert_eq!(start.since(end), Duration::seconds(-3726));
        assert_eq!(end.checked_sub(Duration::seconds(3726)), Some(start));
        // Out of range is no reading, not a wrong one.
        assert_eq!(end.checked_add(Duration::days(365_000_000)), None);
        assert_eq!(end.checked_sub(Duration::days(365_000_000)), None);
        assert_eq!(end.date(), NaiveDate::from_ymd_opt(2026, 3, 15).unwrap());
    }

    #[test]
    fn an_ordinary_reading_is_the_instant_the_zone_says() {
        assert_eq!(utc(reading("2026-03-14 23:13:44")), "2026-03-14 22:13:44");
        assert_eq!(utc(reading("2026-07-01 12:00:00")), "2026-07-01 10:00:00");
    }

    #[test]
    fn the_spring_forward_gap_has_no_reading_but_every_reading_has_an_instant() {
        // 2026-03-29: at 02:00 the clock jumps to 03:00, so 02:30 never happened.
        assert_eq!(utc(reading("2026-03-29 01:59:59")), "2026-03-29 00:59:59");
        assert_eq!(utc(reading("2026-03-29 02:00:00")), "2026-03-29 01:00:00");
        // Taken at the offset before the gap (+01:00): 02:30 is 01:30 UTC.
        assert_eq!(utc(reading("2026-03-29 02:30:00")), "2026-03-29 01:30:00");
        assert_eq!(utc(reading("2026-03-29 03:00:00")), "2026-03-29 01:00:00");
    }

    #[test]
    fn the_fall_back_hour_is_read_as_its_first_pass() {
        // 2026-10-25: at 03:00 the clock goes back to 02:00, so 02:30 happened twice.
        assert_eq!(utc(reading("2026-10-25 02:30:00")), "2026-10-25 00:30:00");
        assert_eq!(utc(reading("2026-10-25 01:59:59")), "2026-10-24 23:59:59");
        assert_eq!(utc(reading("2026-10-25 03:00:00")), "2026-10-25 02:00:00");
    }

    #[test]
    fn a_zone_that_cannot_place_a_reading_still_gives_an_instant() {
        // No zone has a gap this long; the rule still has an answer.
        #[derive(Clone)]
        struct Never;
        impl TimeZone for Never {
            type Offset = chrono::Utc;
            fn from_offset(_: &Utc) -> Self {
                Never
            }
            fn offset_from_local_date(&self, _: &NaiveDate) -> chrono::LocalResult<Utc> {
                chrono::LocalResult::None
            }
            fn offset_from_local_datetime(&self, _: &NaiveDateTime) -> chrono::LocalResult<Utc> {
                chrono::LocalResult::None
            }
            fn offset_from_utc_date(&self, _: &NaiveDate) -> Utc {
                Utc
            }
            fn offset_from_utc_datetime(&self, _: &NaiveDateTime) -> Utc {
                Utc
            }
        }
        let time = reading("2026-03-29 02:30:00");
        assert_eq!(
            time.to_instant(&Never)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
            "2026-03-29 02:30:00"
        );
    }
}
