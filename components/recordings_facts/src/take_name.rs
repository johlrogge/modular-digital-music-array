//! The name of a take file on a recorder's card: `YYMMDD_NNNN.wav` (ADR-039 §2.3, §6.4).
//!
//! Here, with the facts, because the names travel: the importer's protocol carries them as the
//! file names a person types. Which names a recorder writes is the recorder's profile's to say
//! (`RecorderProfile::parse_take_name`); this is only what a name is.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use thiserror::Error;

/// A recorder's running take number. It never resets, so it orders every take on every card the
/// recorder has written, and a continuation is the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Sequence(u32);

impl Sequence {
    pub const fn new(number: u32) -> Self {
        Self(number)
    }

    pub const fn get(self) -> u32 {
        self.0
    }

    /// The take that follows this one, if the counter has one.
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

impl fmt::Display for Sequence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}", self.0)
    }
}

/// The name of a take file: `YYMMDD_NNNN.wav`. The date is the day the take was **started**, and
/// a continuation is named with the day it began, so a take that crosses midnight continues
/// under the next day's date (measured on a DR-40X card).
///
/// Takes are ordered by sequence number first (the derived order follows the field order, so
/// `sequence` stays the first field): the dates of two takes can be out of step with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TakeName {
    pub sequence: Sequence,
    pub date: NaiveDate,
}

impl TakeName {
    /// The file name this take has on the card.
    pub fn file_name(&self) -> String {
        format!("{}_{}.wav", self.date.format("%y%m%d"), self.sequence)
    }

    /// The take a file name names: exactly `YYMMDD_NNNN.wav`, a real date, nothing else.
    pub fn from_file_name(name: &str) -> Option<Self> {
        let stem = name.strip_suffix(".wav")?;
        let (date, sequence) = stem.split_once('_')?;
        let all_digits =
            |text: &str, len: usize| text.len() == len && text.bytes().all(|b| b.is_ascii_digit());
        if !all_digits(date, 6) || !all_digits(sequence, 4) {
            return None;
        }
        let number = |range: std::ops::Range<usize>| date[range].parse::<u32>().ok();
        let date =
            NaiveDate::from_ymd_opt(2000 + number(0..2)? as i32, number(2..4)?, number(4..6)?)?;
        Some(Self {
            date,
            sequence: Sequence::new(sequence.parse().ok()?),
        })
    }
}

impl fmt::Display for TakeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.file_name())
    }
}

/// Why a string is not the name of a take.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error(
    "{0:?} is not a take name; use the file name of a take, like 260302_0090 or 260302_0090.wav"
)]
pub struct InvalidTakeName(String);

impl FromStr for TakeName {
    type Err = InvalidTakeName;

    /// A take's file name, with or without `.wav`: what a person reads off the card.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let stem = s.strip_suffix(".wav").unwrap_or(s);
        Self::from_file_name(&format!("{stem}.wav")).ok_or_else(|| InvalidTakeName(s.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn name(file_name: &str) -> Option<TakeName> {
        TakeName::from_file_name(file_name)
    }

    #[test]
    fn a_take_name_is_the_start_date_and_the_sequence() {
        let take = name("260314_0099.wav").unwrap();
        assert_eq!(take.date, NaiveDate::from_ymd_opt(2026, 3, 14).unwrap());
        assert_eq!(take.sequence, Sequence::new(99));
        assert_eq!(take.file_name(), "260314_0099.wav");
    }

    #[test]
    fn what_is_not_a_take_name_is_not_one() {
        for not in [
            "dr-1.sys",
            "260314_99.wav",
            "260314_00999.wav",
            "260314_0099.WAV",
            "260314_0099.wav.bak",
            "261314_0099.wav",
            "260231_0099.wav",
            "26031a_0099.wav",
            "260314-0099.wav",
            ".260314_0099.wav",
            "",
        ] {
            assert_eq!(name(not), None, "{not}");
        }
    }

    #[test]
    fn a_take_is_named_by_its_file_name_with_or_without_the_extension() {
        let expected = name("260302_0090.wav").unwrap();
        for text in ["260302_0090", "260302_0090.wav"] {
            assert_eq!(text.parse::<TakeName>(), Ok(expected), "{text}");
        }
        assert_eq!(expected.to_string().parse(), Ok(expected));
    }

    #[test]
    fn what_is_not_a_take_name_does_not_parse_with_or_without_the_extension() {
        for not in [
            "",
            ".wav",
            "0090",
            "260302_90",
            "260302_0090.WAV",
            "260302_0090.wav.wav",
            "260302_0090.flac",
            "261302_0090",
            "260302-0090",
            "MUSIC/260302_0090.wav",
            " 260302_0090",
        ] {
            let error = not.parse::<TakeName>().unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "{not:?} is not a take name; use the file name of a take, like 260302_0090 or 260302_0090.wav"
                )
            );
        }
    }

    #[test]
    fn takes_are_ordered_by_sequence_not_by_date() {
        // 260309_0094 is dated before 260308_0095 would be: a later number, an earlier date.
        let later_number = name("260301_0095.wav").unwrap();
        let later_date = name("260309_0094.wav").unwrap();
        assert!(later_date < later_number);
    }

    #[test]
    fn the_sequence_that_follows_is_one_more() {
        assert_eq!(Sequence::new(99).next(), Some(Sequence::new(100)));
        assert_eq!(Sequence::new(u32::MAX).next(), None);
    }
}
