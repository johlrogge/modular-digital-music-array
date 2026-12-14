//! The fact clock of a log (ADR-001 amendment 2026-12-11 (b)): the stamps of a log
//! never go backwards, whatever the wall clock does.
//!
//! One rule, here, for every `fact-store` implementation: a batch is stamped
//! `max(now, last + 1 ns)`, where `last` is the stamp of the log's last complete
//! line. So the stamps of different batches are strictly increasing, and one
//! batch shares one stamp. A Pi that writes before its clock is set (or has it
//! stepped) no longer puts 1970 after 2026. A stamp further up the log that is
//! ahead of the last line (a legacy backwards line) is not looked for.

use chrono::{DateTime, Duration, Utc};
use std::sync::Arc;

/// Where "now" comes from. Production uses [`system_clock`]; a test injects its own.
pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// The wall clock.
pub fn system_clock() -> Clock {
    Arc::new(Utc::now)
}

/// The stamp of one batch, and how far the wall clock was behind the log when it
/// is (`Some(gap)`), so the caller can warn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamped {
    pub at: DateTime<Utc>,
    pub behind: Option<Duration>,
}

/// The stamp for a batch written when the wall clock says `now` to a log whose
/// last complete line is stamped `last` (`None` for a log without lines or whose
/// last line has no stamp).
pub fn next_stamp(last: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Stamped {
    match last {
        Some(last) if now <= last => Stamped {
            at: last + Duration::nanoseconds(1),
            behind: (now < last).then(|| last - now),
        },
        _ => Stamped {
            at: now,
            behind: None,
        },
    }
}

/// The stamp of a log line (`[entity, value, at, source, operation]`), or `None`
/// for a line that does not have one.
pub fn line_stamp(line: &str) -> Option<DateTime<Utc>> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    DateTime::parse_from_rfc3339(value.get(2)?.as_str()?)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(secs, 0).unwrap()
    }

    #[test]
    fn a_clock_ahead_of_the_log_is_used_as_it_is() {
        let s = next_stamp(Some(t(10)), t(20));
        assert_eq!(
            s,
            Stamped {
                at: t(20),
                behind: None
            }
        );
        assert_eq!(next_stamp(None, t(5)).at, t(5));
    }

    #[test]
    fn a_clock_behind_the_log_continues_one_nanosecond_after_it() {
        let s = next_stamp(Some(t(100)), t(40));
        assert_eq!(s.at, t(100) + Duration::nanoseconds(1));
        assert_eq!(s.behind, Some(Duration::seconds(60)));
    }

    #[test]
    fn a_clock_that_ties_the_log_is_not_behind_but_still_moves_on() {
        let s = next_stamp(Some(t(100)), t(100));
        assert_eq!(s.at, t(100) + Duration::nanoseconds(1));
        assert_eq!(s.behind, None);
    }

    #[test]
    fn a_line_has_its_stamp() {
        let a = r#"["e","v","2026-03-06T10:00:00Z","s","Assert"]"#;
        assert_eq!(line_stamp(a), Some(t(1_772_791_200)));
        assert_eq!(line_stamp("not json"), None);
        assert_eq!(line_stamp(r#"["e"]"#), None);
    }
}
