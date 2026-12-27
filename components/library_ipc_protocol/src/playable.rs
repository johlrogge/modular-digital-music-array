//! Whether a recording can be heard, and what to play if so: the one rule for the node and the
//! browser (ADR-065 §3, amended by the #237 build plan).

use crate::{RecordingId, RecordingInfo, RecordingState};
use music_primitives::CanonicalHash;
use recordings_facts::StoredAs;
use thiserror::Error;

/// A recording that can be heard: its parts in chain order, each stored with a known length.
/// Never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayablePlan {
    pub id: RecordingId,
    pub parts: Vec<PlayablePart>,
}

/// One part of a [`PlayablePlan`]: the take, how it is stored, and how long it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayablePart {
    pub take: CanonicalHash,
    pub stored: StoredAs,
    /// More than 0: a length of 0 is no length (as the engine reads it).
    pub duration_ms: u64,
}

/// Why a recording cannot be heard. The words are the listen route's, which the node repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum NotPlayable {
    /// Purged, or a state this client does not know: its audio is gone.
    #[error("the audio of that recording is no longer on the node")]
    Gone,
    /// No parts, or a part whose take is not stored. Playing only some parts would mislead, so
    /// one missing part is no listening at all.
    #[error("the audio of that recording is not on the node")]
    NotStored,
    /// A part whose length the library does not know: the parts could not be joined into one
    /// clock.
    #[error("the length of a part of that recording is not known")]
    LengthUnknown,
}

impl RecordingState {
    /// Whether a recording in this state still holds its audio: active and binned ones do; a
    /// purged one, or a state this client does not know, does not.
    pub fn holds_audio(&self) -> bool {
        matches!(self, RecordingState::Active | RecordingState::Binned)
    }
}

impl RecordingInfo {
    /// What to play of this recording, or why it cannot be heard. It can when it is active or
    /// binned, has at least one part, and every part is stored with a known length.
    pub fn playable(&self) -> Result<PlayablePlan, NotPlayable> {
        if !self.state.holds_audio() {
            return Err(NotPlayable::Gone);
        }
        if self.parts.is_empty() {
            return Err(NotPlayable::NotStored);
        }
        let parts = self
            .parts
            .iter()
            .map(|part| {
                let stored = part.stored.ok_or(NotPlayable::NotStored)?;
                Ok((part.take.clone(), stored, part.duration_ms))
            })
            .collect::<Result<Vec<_>, NotPlayable>>()?;
        let parts = parts
            .into_iter()
            .map(|(take, stored, duration_ms)| match duration_ms {
                Some(duration_ms) if duration_ms > 0 => Ok(PlayablePart {
                    take,
                    stored,
                    duration_ms,
                }),
                _ => Err(NotPlayable::LengthUnknown),
            })
            .collect::<Result<Vec<_>, NotPlayable>>()?;
        Ok(PlayablePlan { id: self.id, parts })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PartInfo, RecordingMetadata};
    use music_primitives::ContentHash;
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    fn take(byte: &str) -> CanonicalHash {
        CanonicalHash::try_from(ContentHash::new(format!("sha256:{}", byte.repeat(32)))).unwrap()
    }

    fn part(byte: &str, stored: Option<StoredAs>, duration_ms: Option<u64>) -> PartInfo {
        PartInfo {
            take: take(byte),
            original_name: None,
            duration_ms,
            stored,
            stored_bytes: None,
            format: None,
            pcm_hash: None,
        }
    }

    fn recording(state: RecordingState, parts: Vec<PartInfo>) -> RecordingInfo {
        RecordingInfo {
            id: "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap(),
            recorded: None,
            origin: None,
            parts,
            duration_ms: None,
            continuation_missing: false,
            metadata: RecordingMetadata::default(),
            measurements: None,
            state,
        }
    }

    fn two_stored() -> Vec<PartInfo> {
        vec![
            part("ab", Some(StoredAs::Flac), Some(1_000)),
            part("cd", Some(StoredAs::Wav), Some(2_500)),
        ]
    }

    #[rstest]
    #[case::active(RecordingState::Active)]
    #[case::binned(RecordingState::Binned)]
    fn an_active_or_binned_recording_with_every_part_stored_and_known_plays_all_of_them(
        #[case] state: RecordingState,
    ) {
        let info = recording(state, two_stored());
        assert_eq!(
            info.playable(),
            Ok(PlayablePlan {
                id: info.id,
                parts: vec![
                    PlayablePart {
                        take: take("ab"),
                        stored: StoredAs::Flac,
                        duration_ms: 1_000,
                    },
                    PlayablePart {
                        take: take("cd"),
                        stored: StoredAs::Wav,
                        duration_ms: 2_500,
                    },
                ],
            })
        );
    }

    #[rstest]
    #[case::purged(RecordingState::Purged, two_stored(), NotPlayable::Gone)]
    #[case::unknown_state(RecordingState::Unknown, two_stored(), NotPlayable::Gone)]
    #[case::no_parts(RecordingState::Active, vec![], NotPlayable::NotStored)]
    #[case::a_part_not_stored(
        RecordingState::Active,
        vec![part("ab", Some(StoredAs::Flac), Some(1_000)), part("cd", None, Some(2_500))],
        NotPlayable::NotStored
    )]
    #[case::a_length_unknown(
        RecordingState::Binned,
        vec![part("ab", Some(StoredAs::Flac), None), part("cd", Some(StoredAs::Wav), Some(2_500))],
        NotPlayable::LengthUnknown
    )]
    #[case::a_length_of_nothing(
        RecordingState::Active,
        vec![part("ab", Some(StoredAs::Flac), Some(0))],
        NotPlayable::LengthUnknown
    )]
    #[case::not_stored_wins_over_a_length_unknown(
        RecordingState::Active,
        vec![part("ab", Some(StoredAs::Flac), None), part("cd", None, Some(2_500))],
        NotPlayable::NotStored
    )]
    #[case::gone_wins_over_everything(RecordingState::Purged, vec![], NotPlayable::Gone)]
    fn a_recording_that_cannot_be_heard_says_why(
        #[case] state: RecordingState,
        #[case] parts: Vec<PartInfo>,
        #[case] why: NotPlayable,
    ) {
        assert_eq!(recording(state, parts).playable(), Err(why));
    }

    #[test]
    fn the_words_are_the_listen_routes() {
        assert_eq!(
            NotPlayable::Gone.to_string(),
            "the audio of that recording is no longer on the node"
        );
        assert_eq!(
            NotPlayable::NotStored.to_string(),
            "the audio of that recording is not on the node"
        );
    }

    #[rstest]
    #[case(RecordingState::Active, true)]
    #[case(RecordingState::Binned, true)]
    #[case(RecordingState::Purged, false)]
    #[case(RecordingState::Unknown, false)]
    fn only_active_and_binned_recordings_hold_their_audio(
        #[case] state: RecordingState,
        #[case] holds: bool,
    ) {
        assert_eq!(state.holds_audio(), holds);
    }
}
