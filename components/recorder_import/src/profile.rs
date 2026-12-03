//! What is known about one kind of recorder: how it names takes, where it writes them, where it
//! splits them and how far its clock can be trusted. A closed list; built in (ADR-039 §2.3).

use chrono::Duration;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::Path;
use std::str::FromStr;
use thiserror::Error;

/// The take names live with the facts, which carry them; re-exported so the paths of this
/// crate's callers are unchanged.
pub use recordings_facts::{InvalidTakeName, Sequence, TakeName};

/// Why a string is not a recorder profile.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown recorder profile {0:?}; known: dr-40x")]
pub struct UnknownProfile(String);

/// What decides whether a file continues the one before it (ADR-039 §6.4). Injected into the
/// grouping, so a test can use a split size of a few kilobytes; the recorder's own values live
/// in [`RecorderProfile::rules`] only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChainRules {
    /// The size of the `data` chunk at which the recorder splits a take into the next file. Not
    /// the file size: a file edited afterwards (a trailing `cue ` chunk) grows, its audio does not.
    pub split_data_size: u64,
    /// How far before the end of a take the next file may start and still be its continuation:
    /// the modification times have two seconds' resolution each, so two files that meet exactly
    /// can read four seconds apart. Starting earlier than that means the files overlap in time,
    /// so one cannot continue the other. An overlap veto, not a tolerance: on the measured card
    /// the gaps are within -1.5 s and +1.6 s, except +26.8 s at the end of a chain of eight (the
    /// last file of a set is stamped late), so lateness is not evidence against a join.
    pub max_overlap: Duration,
    /// How long after the end of a take the next file may start and still be its continuation.
    /// Not a tolerance (a final part's stamp can be late by any amount): a guard against reusing
    /// a number, where a recording that stopped exactly at the split size is followed, an hour or
    /// more later, by a recording that happens to be the next number. Closer than this the two
    /// cannot be told apart, which is inherent: the recorder leaves no other trace of a split.
    pub reuse_guard: Duration,
}

/// A kind of recorder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RecorderProfile {
    /// The Tascam DR-40X in storage mode.
    #[serde(rename = "dr-40x")]
    Dr40x,
}

impl RecorderProfile {
    pub const ALL: [RecorderProfile; 1] = [RecorderProfile::Dr40x];

    /// The profile's name as typed and stored.
    pub fn id(self) -> &'static str {
        match self {
            RecorderProfile::Dr40x => "dr-40x",
        }
    }

    /// The volume label the recorder writes when it formats a card.
    pub fn label(self) -> &'static str {
        match self {
            RecorderProfile::Dr40x => "DR-40X",
        }
    }

    /// The directory of the card the takes are in.
    pub fn audio_dir(self) -> &'static str {
        match self {
            RecorderProfile::Dr40x => "MUSIC",
        }
    }

    /// How this recorder splits a take into files, as the rules that join the files again.
    pub fn rules(self) -> ChainRules {
        match self {
            RecorderProfile::Dr40x => ChainRules {
                split_data_size: 2_146_404_096,
                max_overlap: Duration::seconds(4),
                reuse_guard: Duration::hours(1),
            },
        }
    }

    /// The take a file name on the card names, if it is one of this recorder's.
    pub fn parse_take_name(self, file_name: &str) -> Option<TakeName> {
        match self {
            RecorderProfile::Dr40x => TakeName::from_file_name(file_name),
        }
    }

    /// Whether a medium with `label` and the card layout under `root` looks like this recorder's.
    pub fn matches(self, label: Option<&str>, root: &Path) -> bool {
        label.is_some_and(|label| label.eq_ignore_ascii_case(self.label()))
            && root.join(self.audio_dir()).is_dir()
    }

    /// The profile that matches a medium: only ever a suggestion, never an identity.
    pub fn suggest(label: Option<&str>, root: &Path) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|profile| profile.matches(label, root))
    }
}

impl FromStr for RecorderProfile {
    type Err = UnknownProfile;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|profile| profile.id().eq_ignore_ascii_case(s))
            .ok_or_else(|| UnknownProfile(s.to_string()))
    }
}

impl fmt::Display for RecorderProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use pretty_assertions::assert_eq;

    fn dr40x(name: &str) -> Option<TakeName> {
        RecorderProfile::Dr40x.parse_take_name(name)
    }

    #[test]
    fn the_dr40x_names_its_takes_by_start_date_and_sequence() {
        let name = dr40x("260314_0099.wav").unwrap();
        assert_eq!(name.date, NaiveDate::from_ymd_opt(2026, 3, 14).unwrap());
        assert_eq!(name.sequence, Sequence::new(99));
        for not in [
            "dr-1.sys",
            "260314_0099.WAV",
            "260314_0099",
            "260231_0099.wav",
        ] {
            assert_eq!(dr40x(not), None, "{not}");
        }
    }

    #[test]
    fn profiles_are_known_by_id() {
        assert_eq!("dr-40x".parse(), Ok(RecorderProfile::Dr40x));
        assert_eq!("DR-40X".parse(), Ok(RecorderProfile::Dr40x));
        assert!("dr-1".parse::<RecorderProfile>().is_err());
        assert_eq!(RecorderProfile::Dr40x.to_string(), "dr-40x");
        assert_eq!(
            serde_json::to_string(&RecorderProfile::Dr40x).unwrap(),
            "\"dr-40x\""
        );
    }

    #[test]
    fn the_dr40x_rules_are_the_measured_ones() {
        let rules = RecorderProfile::Dr40x.rules();
        assert_eq!(rules.split_data_size, 2_146_404_096);
        assert_eq!(rules.max_overlap, Duration::seconds(4));
        assert_eq!(rules.reuse_guard, Duration::hours(1));
    }

    #[test]
    fn a_card_matches_by_label_and_layout_together() {
        let card = tempfile::tempdir().unwrap();
        let root = card.path();
        assert_eq!(
            RecorderProfile::suggest(Some("DR-40X"), root),
            None,
            "no MUSIC"
        );
        std::fs::create_dir(root.join("MUSIC")).unwrap();
        assert_eq!(
            RecorderProfile::suggest(Some("DR-40X"), root),
            Some(RecorderProfile::Dr40x)
        );
        assert_eq!(
            RecorderProfile::suggest(Some("dr-40x"), root),
            Some(RecorderProfile::Dr40x)
        );
        assert_eq!(
            RecorderProfile::suggest(Some("USB"), root),
            None,
            "other label"
        );
        assert_eq!(RecorderProfile::suggest(None, root), None, "no label");
    }

    #[test]
    fn a_music_file_is_not_a_music_directory() {
        let card = tempfile::tempdir().unwrap();
        std::fs::write(card.path().join("MUSIC"), b"").unwrap();
        assert_eq!(RecorderProfile::suggest(Some("DR-40X"), card.path()), None);
    }
}
