//! What `mdma playback preview` takes and says (ADR-031, ADR-065).
//!
//! The hold itself (what is audible, where, whether it played, and going back
//! to it) lives in playback; this module parses the command line, resolves the
//! hash to a full one through the library (playback holds only full hashes,
//! ADR-026), or a recording's id among the library's recordings, and says what
//! happened. The command is in the `playback` group.

use bpaf::Parser;
use color_eyre::eyre::eyre;
use color_eyre::Result;
use hicli::Arg;
use mdma_client::{Deck, LibraryBackend, NodeError, PlayRef, PlaybackBackend};
use track_formatter::short_hash;

use crate::args::TrackArg;
use crate::output::display_error;
use crate::queue::resolve_for_playback;
use crate::recording_bin::everything;
use crate::recording_set::{resolve, RecordingIdPrefix};
use recordings_view::recording_name;

/// A recording to play as a held listen: its id from `mdma recordings list` or `bin`, or enough of its start to be unique
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "recording", metavar = "ID")]
pub(crate) struct RecordingFlag(pub RecordingIdPrefix);

/// What to do: preview a track, play a recording as a held listen, or go
/// back. Exactly one of the three, decided at parse time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PreviewTarget {
    /// `HASH`: play it over what is audible, holding that to go back to.
    Track(TrackArg),
    /// `--recording ID`: play the recording the same way (ADR-065).
    Recording(RecordingFlag),
    /// `--back`: end the preview and restore what it held.
    Back,
}

impl Arg for PreviewTarget {
    /// `HASH`, `--recording ID` or `--back`.
    fn parser() -> impl Parser<Self> {
        let track = <TrackArg as Arg>::parser().map(Self::Track);
        let recording = <RecordingFlag as Arg>::parser().map(Self::Recording);
        let back = bpaf::long("back")
            .help("Go back to what was playing before the preview")
            .req_flag(Self::Back);
        bpaf::construct!([track, recording, back])
    }
}

/// Do it on deck A and say what happened. Going back never asks the library.
pub(crate) fn run(
    playback: &PlaybackBackend,
    library: impl FnOnce() -> Result<LibraryBackend, NodeError>,
    target: PreviewTarget,
) -> Result<String> {
    match target {
        PreviewTarget::Track(TrackArg(hash)) => {
            let library = library().map_err(display_error)?;
            let full = resolve_for_playback(&library, std::slice::from_ref(&hash))?
                .into_iter()
                .next()
                .ok_or_else(|| eyre!("the library did not resolve {}", hash.as_str()))?;
            let said = format!("Previewing {}", short_hash(&hash));
            playback
                .preview(Deck::A, full.into())
                .map_err(display_error)?;
            Ok(said)
        }
        PreviewTarget::Recording(RecordingFlag(prefix)) => {
            let library = library().map_err(display_error)?;
            let all = everything(&library)?;
            let recording = resolve(&all, &prefix)?;
            // The one rule of what can be heard, asked before anything is sent.
            recording
                .playable()
                .map_err(|why| eyre!("Cannot play {}: {why}", recording_name(recording)))?;
            playback
                .preview_recording(Deck::A, recording.id)
                .map_err(display_error)?;
            Ok(format!("Playing recording {}", recording_name(recording)))
        }
        PreviewTarget::Back => {
            let said = match playback.end_preview(Deck::A).map_err(display_error)? {
                Some(PlayRef::Track(resumed)) => {
                    format!("Back to {}", short_hash(resumed.as_content_hash()))
                }
                Some(PlayRef::Recording(id)) => format!("Back to recording {id}"),
                None => "Back (nothing was playing)".to_string(),
            };
            Ok(said)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{failure_text, parses, recorded, usage_error, FakeServices, Setup};
    use library_ipc_client::{
        CanonicalHash, LibraryRequest, LibraryResponse, PartInfo, RecordingInfo, RecordingMetadata,
        RecordingState, StoredAs,
    };
    use mdma_client::{Command, ContentHash};
    use pretty_assertions::assert_eq;

    const A: &str = "sha256:9fb4105e0a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5";

    #[test]
    fn the_command_line_takes_a_hash_or_back_under_playback() {
        let path = ["playback", "preview"];
        assert_eq!(parses(&["playback", "preview", "9fb4105e"]), path);
        assert_eq!(parses(&["playback", "preview", "--back"]), path);
    }

    #[test]
    fn the_command_line_needs_one_of_the_two_and_not_both() {
        usage_error(&["playback", "preview"]);
        usage_error(&["playback", "preview", "9fb4105e", "--back"]);
    }

    #[test]
    fn the_command_line_takes_a_recording_instead_and_never_with_the_others() {
        assert_eq!(
            parses(&["playback", "preview", "--recording", "1b2c3d4e"]),
            ["playback", "preview"]
        );
        usage_error(&["playback", "preview", "--recording", "1b2c3d4e", "--back"]);
        usage_error(&["playback", "preview", "--recording", "1b2c3d4e", "9fb4105e"]);
        let text = usage_error(&["playback", "preview", "--recording", "zz"]);
        assert!(text.contains("--recording"), "{text}");
    }

    #[test]
    fn there_is_no_top_level_preview() {
        usage_error(&["preview", "9fb4105e"]);
    }

    #[test]
    fn a_hash_is_resolved_through_the_library_and_previewed_on_deck_a() {
        let fake = FakeServices::new(&[A]);

        let said = run(
            &fake.playback,
            || Ok(fake.library.clone()),
            PreviewTarget::Track(TrackArg(ContentHash::new("9fb4105e"))),
        )
        .unwrap();

        assert_eq!(
            fake.sent(),
            vec![recorded(&Command::Preview {
                deck: Deck::A,
                hash: ContentHash::new(A),
                from_ms: None,
                click: None,
            })]
        );
        assert_eq!(
            said,
            format!("Previewing {}", short_hash(&ContentHash::new("9fb4105e")))
        );
    }

    #[test]
    fn an_unknown_hash_is_refused_and_nothing_is_sent() {
        let fake = FakeServices::new(&[A]);

        let err = run(
            &fake.playback,
            || Ok(fake.library.clone()),
            PreviewTarget::Track(TrackArg(ContentHash::new("deadbeef"))),
        )
        .unwrap_err();

        assert!(err.to_string().contains("deadbeef"), "{err}");
        assert_eq!(fake.sent(), Vec::<serde_json::Value>::new());
    }

    #[test]
    fn back_ends_the_preview_says_where_it_went_and_never_asks_the_library() {
        let fake = FakeServices::start(Setup {
            resumed: Some(PlayRef::Track(
                CanonicalHash::try_from(ContentHash::new(A)).unwrap(),
            )),
            ..Setup::default()
        });

        let said = run(
            &fake.playback,
            || panic!("going back needs no library"),
            PreviewTarget::Back,
        )
        .unwrap();

        assert_eq!(
            said,
            format!("Back to {}", short_hash(&ContentHash::new(A)))
        );
        assert_eq!(
            fake.sent(),
            vec![recorded(&Command::EndPreview { deck: Deck::A })]
        );
    }

    #[test]
    fn back_over_nothing_says_nothing_was_playing() {
        let fake = FakeServices::new(&[]);

        let said = run(
            &fake.playback,
            || panic!("going back needs no library"),
            PreviewTarget::Back,
        )
        .unwrap();

        assert_eq!(said, "Back (nothing was playing)");
    }

    const REC: &str = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";

    fn a_recording(state: RecordingState, stored: Option<StoredAs>) -> RecordingInfo {
        RecordingInfo {
            id: REC.parse().unwrap(),
            recorded: None,
            origin: None,
            parts: vec![PartInfo {
                take: CanonicalHash::try_from(ContentHash::new(format!(
                    "sha256:{}",
                    "ab".repeat(32)
                )))
                .unwrap(),
                original_name: None,
                duration_ms: Some(60_000),
                stored,
                stored_bytes: None,
                format: None,
                pcm_hash: None,
            }],
            duration_ms: Some(60_000),
            continuation_missing: false,
            metadata: RecordingMetadata::default(),
            measurements: None,
            state,
        }
    }

    /// Fake services whose library lists `recording` (as active or binned, by its state).
    fn knowing(recording: RecordingInfo) -> FakeServices {
        FakeServices::start(Setup {
            library: Some(Box::new(move |request| match request {
                LibraryRequest::ListBinnedRecordings => LibraryResponse::Recordings {
                    recordings: [recording.clone()]
                        .into_iter()
                        .filter(|r| r.state != RecordingState::Active)
                        .collect(),
                },
                LibraryRequest::ListRecordings => LibraryResponse::Recordings {
                    recordings: [recording.clone()]
                        .into_iter()
                        .filter(|r| r.state == RecordingState::Active)
                        .collect(),
                },
                other => panic!("the fake library was asked {other:?}"),
            })),
            ..Setup::default()
        })
    }

    #[test]
    fn a_recording_is_found_by_the_start_of_its_id_and_played_on_deck_a() {
        for state in [RecordingState::Active, RecordingState::Binned] {
            let fake = knowing(a_recording(state, Some(StoredAs::Flac)));

            let said = run(
                &fake.playback,
                || Ok(fake.library.clone()),
                PreviewTarget::Recording(RecordingFlag("1b2c3d4e".parse().unwrap())),
            )
            .unwrap();

            assert_eq!(
                fake.sent(),
                vec![recorded(&Command::PreviewRecording {
                    deck: Deck::A,
                    recording: REC.parse().unwrap(),
                })],
                "{state:?}"
            );
            assert_eq!(said, "Playing recording 1b2c3d4e");
        }
    }

    #[test]
    fn a_recording_that_cannot_be_heard_is_refused_with_why_and_nothing_is_sent() {
        let fake = knowing(a_recording(RecordingState::Active, None));

        let err = run(
            &fake.playback,
            || Ok(fake.library.clone()),
            PreviewTarget::Recording(RecordingFlag("1b2c".parse().unwrap())),
        );

        assert_eq!(
            failure_text(err),
            "Cannot play 1b2c3d4e: the audio of that recording is not on the node"
        );
        assert_eq!(fake.sent(), Vec::<serde_json::Value>::new());
    }

    /// Going back names what is audible afterwards in the words for it, a recording too (a
    /// node that answered one: going back today always lands on a track or on nothing).
    #[test]
    fn back_names_a_recording_it_landed_on_by_its_id() {
        let fake = FakeServices::start(Setup {
            resumed: Some(PlayRef::Recording(REC.parse().unwrap())),
            ..Setup::default()
        });
        let said = run(&fake.playback, || panic!("no library"), PreviewTarget::Back).unwrap();
        assert_eq!(said, format!("Back to recording {REC}"));
    }
}
