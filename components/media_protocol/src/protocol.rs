use playback_primitives::{
    AudioOutputConfig, AudioSinkInfo, CanonicalHash, Click, ContentHash, Deck, OutputHealth,
    PlayRef, PositionMs, RecordingId, SourceName, Volume,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;

#[allow(dead_code)] // used by serde via string reference in #[serde(default = "...")]
fn default_audio_source() -> SourceName {
    SourceName::audio()
}

/// Where `QueueInsert` puts its entries in Up next. Playing next names a deck (ADR-017 §2.2); the
/// end of the shared queue has none (§2.3), so `Last` carries none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueuePlace {
    /// In front of Up next on `deck`: the first entry plays first.
    Next { deck: Deck },
    /// After Up next.
    Last,
}

impl QueuePlace {
    /// The one home of the placement rule: `entries` go into `queue` as one block in the order
    /// given, in front of what is queued (`Next`) or after it (`Last`).
    pub fn place<T>(self, queue: &mut VecDeque<T>, entries: Vec<T>) {
        match self {
            QueuePlace::Next { .. } => {
                for entry in entries.into_iter().rev() {
                    queue.push_front(entry);
                }
            }
            QueuePlace::Last => queue.extend(entries),
        }
    }
}

/// What `QueueNow` does with the Up next that was there (ADR-017 amendment 2026-12-17). A single
/// track slips in and keeps it; a set (playlist, album, several tracks) replaces it and starts a
/// new play session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpNext {
    /// The rest of Up next stays, behind the entries.
    #[default]
    Keep,
    /// Up next becomes the entries after the first, and a new play session starts.
    Replace,
}

impl UpNext {
    /// The one rule every client applies: more than one track is a set and replaces Up next.
    pub fn for_set_of(tracks: usize) -> Self {
        if tracks > 1 {
            UpNext::Replace
        } else {
            UpNext::Keep
        }
    }

    /// The one placement rule of a play now: `rest` (the set after its first track) goes into
    /// `queue` in front of Up next (`Keep`, see [`QueuePlace::place`]) or becomes all of it (`Replace`).
    pub fn place<T>(self, deck: Deck, queue: &mut VecDeque<T>, rest: Vec<T>) {
        match self {
            UpNext::Keep => QueuePlace::Next { deck }.place(queue, rest),
            UpNext::Replace => {
                queue.clear();
                queue.extend(rest);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    LoadTrack {
        path: PathBuf,
        deck: Deck,
    },
    /// Resume a paused track or preview; a no-op otherwise.
    Play {
        deck: Deck,
    },
    Stop {
        deck: Deck,
    },
    /// Pause playback without clearing the current track.
    Pause {
        deck: Deck,
    },
    /// Resume playback after a pause.
    Resume {
        deck: Deck,
    },
    SetVolume {
        deck: Deck,
        volume: Volume,
    },
    Unload {
        deck: Deck,
    },
    /// Move the audible track to `position_ms` (kept within the track).
    /// Playing stays playing and paused stays paused; Idle is refused. The
    /// audio source drops its preload, which playback re-sends. Answers
    /// `ResponseData::Transport` with where the track actually is.
    Seek {
        deck: Deck,
        position_ms: PositionMs,
    },
    /// Where the deck is: transport state, audible track, position, duration.
    GetTransport {
        deck: Deck,
    },
    /// Play `hash` at once without losing what is audible (ADR-031): playback
    /// holds that track, its position and its transport, and goes back to it
    /// when the preview ends by itself or on `EndPreview`. Previewing again
    /// replaces the preview and keeps the hold. A preview is not a play.
    /// `from_ms` starts it there (a seek applied before any audio; kept within
    /// the track like `Seek`); absent, it starts at the start.
    /// `click` makes it tick along the track's beat grid (the editor's
    /// metronome): a click on every beat, an accented one on each bar's first.
    /// Only a preview ever clicks; absent, there is none.
    Preview {
        deck: Deck,
        hash: ContentHash,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_ms: Option<PositionMs>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        click: Option<Click>,
    },
    /// Play `recording` at once as a held listen (ADR-065): exactly like
    /// `Preview`, it holds what is audible and goes back to it when the
    /// recording ends or on `EndPreview`; never queued, never a play. It starts
    /// at its start, with no click (a recording has no grid).
    PreviewRecording {
        deck: Deck,
        recording: RecordingId,
    },
    /// End the preview and restore what was held. A no-op when nothing is
    /// previewing. Answers `ResponseData::NowPlaying` with the track that is
    /// audible afterwards (`None`: nothing).
    EndPreview {
        deck: Deck,
    },
    GetLength {
        deck: Deck,
    },
    // Queue management — queue feeds deck A only
    /// Deprecated: old clients only, see ADR-017 amendment (2026-12-17). Use `QueueInsert`.
    QueueNext {
        hash: ContentHash,
        #[serde(default = "default_audio_source")]
        source: SourceName,
    },
    /// Deprecated: old clients only, see ADR-017 amendment (2026-12-17). Use `QueueInsert`.
    QueueAppend {
        hash: ContentHash,
        #[serde(default = "default_audio_source")]
        source: SourceName,
    },
    /// Put `entries` into Up next as one block, in the order given, in one
    /// atomic request (see [`QueuePlace`]). All or nothing: a refused entry
    /// (a prefix) changes nothing, and so does an empty set, which is refused.
    /// Supersedes `QueueNext`/`QueueAppend`.
    QueueInsert {
        at: QueuePlace,
        entries: Vec<(ContentHash, SourceName)>,
    },
    QueueList,
    QueueClear,
    QueueRemove {
        hashes: Vec<ContentHash>,
    },
    /// Atomically replace the entire queue with a new ordered list.
    QueueReplace {
        entries: Vec<(ContentHash, SourceName)>,
    },
    /// Play `entries` now on `deck`, in the order given, in one atomic request.
    /// The deliberate exception that ends a preview (without going back); the
    /// first entry cuts off whatever is loaded, or starts playback when idle,
    /// and the rest go in front of Up next, which `up_next` keeps or replaces
    /// (a replace also starts a new play session). An empty set is refused
    /// before anything changes.
    QueueNow {
        deck: Deck,
        entries: Vec<(ContentHash, SourceName)>,
        /// Absent from old clients: they keep Up next, as play now always did.
        #[serde(default)]
        up_next: UpNext,
    },
    /// Pop from queue head, load on deck A, and start playing. Resumes a
    /// paused track instead; refused while previewing, whatever the queue
    /// holds ("Previewing: go back first").
    PlayQueue,
    /// What is audible on deck A: a track, or a recording played as a held
    /// listen (None if nothing is playing).
    NowPlaying,
    /// Stop the current track and advance to the next track in the queue atomically.
    Skip,
    /// Return the current session ID (None if no session is active).
    GetSession,
    /// List available audio output devices.
    ListAudioOutputs,
    /// Select an audio output device by name.
    SetAudioOutput {
        device_name: String,
    },
    /// Get the currently selected audio output.
    GetAudioOutput,
    /// Ask whether the audio output is pulling samples. Deckless: output
    /// commands are exempt from naming a deck (ADR-017 section 2.5).
    GetOutputStatus,
    /// Mute or unmute the node (ADR-064): it keeps playing on its output, with
    /// its clock, health and plays unchanged, and renders silence. Deckless,
    /// like every output command (ADR-017 section 2.5). Answers `Muted`.
    SetMute {
        muted: bool,
    },
    /// Ask whether the node is muted. Answers `Muted`.
    GetMute,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Response {
    Ok { data: Option<ResponseData> },
    Err { message: String },
}

impl Command {
    /// The content hashes this command carries, for the queue commands and
    /// `Preview`.
    pub fn hashes_held(&self) -> Vec<&ContentHash> {
        match self {
            Command::Preview { hash, .. } => vec![hash],
            Command::QueueAppend { hash, .. } | Command::QueueNext { hash, .. } => vec![hash],
            Command::QueueRemove { hashes } => hashes.iter().collect(),
            Command::QueueReplace { entries }
            | Command::QueueNow { entries, .. }
            | Command::QueueInsert { entries, .. } => entries.iter().map(|(h, _)| h).collect(),
            _ => Vec::new(),
        }
    }

    /// Refuse the whole command if any hash it carries is not a full one.
    pub fn check_canonical(&self) -> Result<(), Response> {
        self.hashes_held()
            .into_iter()
            .try_for_each(|hash| require_canonical(hash.clone()).map(drop))
    }
}

/// The one place a hash received from a client becomes a [`CanonicalHash`]
/// (playback holds only full hashes, ADR-026). A prefix is refused with the
/// error response to send back, which tells the client what to do.
pub fn require_canonical(hash: ContentHash) -> Result<CanonicalHash, Response> {
    CanonicalHash::try_from(hash).map_err(|e| Response::Err {
        message: format!("{e}; resolve it through the library"),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type", content = "value")]
pub enum ResponseData {
    Position(usize),
    Length(usize),
    Queue(Vec<ContentHash>),
    /// What is audible (ADR-065 §4): a track is its bare hash, as before.
    NowPlaying(Option<PlayRef>),
    Count(usize),
    Session(Option<String>),
    AudioOutputs(Vec<AudioSinkInfo>),
    AudioOutput(AudioOutputConfig),
    /// `None` until the source has reported its output health (see ADR-028).
    OutputStatus(Option<OutputHealth>),
    /// `None` until the source has reported whether it is muted (ADR-064).
    Muted(Option<bool>),
    Transport(TransportStatus),
}

/// Whether what is loaded is playing or paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Playing,
    Paused,
}

/// The track a preview goes back to: which, where in it, and whether it played.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub hash: ContentHash,
    pub at: PositionMs,
    pub transport: Transport,
}

/// What a running preview goes back to (ADR-031). `back_to` is `None` when the
/// preview started over nothing: going back stops.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewStatus {
    pub back_to: Option<Held>,
}

/// The answer to `GetTransport`, and to a successful `Seek`. An idle deck has
/// no track, so it has no position either: the track and its transport exist
/// together or not at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TransportStatus {
    Idle,
    Loaded {
        transport: Transport,
        /// What is audible: a track, or a recording held as a listen.
        now: PlayRef,
        /// `None` when the source cannot say (an old source, or a failed poll).
        position_ms: Option<PositionMs>,
        duration_ms: Option<PositionMs>,
        /// `Some` while the audible track (`now`) is a preview.
        #[serde(default)]
        preview: Option<PreviewStatus>,
    },
}

impl TransportStatus {
    /// The audible position, when a track is loaded and the source said where.
    pub fn position(&self) -> Option<PositionMs> {
        match self {
            TransportStatus::Loaded { position_ms, .. } => *position_ms,
            TransportStatus::Idle => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use playback_primitives::SourceName;
    use pretty_assertions::assert_eq;

    #[test]
    fn require_canonical_refusal_names_the_hash_and_the_remedy() {
        let Err(Response::Err { message }) = require_canonical(ContentHash::new("9fb4105e")) else {
            panic!("expected a refusal");
        };
        assert_eq!(
            message,
            "not a full content hash: 9fb4105e; resolve it through the library"
        );
    }

    #[test]
    fn hashes_held_lists_every_hash_of_queue_commands() {
        let a = ContentHash::new("a");
        let b = ContentHash::new("b");
        let replace = Command::QueueReplace {
            entries: vec![
                (a.clone(), SourceName::audio()),
                (b.clone(), SourceName::audio()),
            ],
        };
        assert_eq!(replace.hashes_held(), vec![&a, &b]);
        let remove = Command::QueueRemove {
            hashes: vec![a.clone()],
        };
        assert_eq!(remove.hashes_held(), vec![&a]);
        assert!(Command::QueueList.hashes_held().is_empty());
        assert!(Command::QueueClear.check_canonical().is_ok());
        assert!(remove.check_canonical().is_err());
        assert!(Command::GetOutputStatus.hashes_held().is_empty());
        let now = Command::QueueNow {
            deck: Deck::A,
            entries: vec![(a.clone(), SourceName::audio())],
            up_next: UpNext::Keep,
        };
        assert_eq!(now.hashes_held(), vec![&a]);
        assert!(now.check_canonical().is_err());
    }

    #[test]
    fn queue_now_roundtrips() {
        let now = Command::QueueNow {
            deck: Deck::B,
            entries: vec![(ContentHash::new("a"), SourceName::audio())],
            up_next: UpNext::Replace,
        };
        let json = serde_json::to_string(&now).unwrap();
        let decoded: Command = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            decoded,
            Command::QueueNow { deck: Deck::B, entries, up_next: UpNext::Replace } if entries.len() == 1
        ));
    }

    #[test]
    fn queue_now_from_an_old_client_keeps_up_next() {
        let old = r#"{"queue_now":{"deck":"A","entries":[]}}"#;
        assert!(matches!(
            serde_json::from_str::<Command>(old).unwrap(),
            Command::QueueNow {
                up_next: UpNext::Keep,
                ..
            }
        ));
    }

    #[test]
    fn up_next_places_the_rest_in_front_or_instead() {
        let queue = || VecDeque::from(vec![9, 8]);
        let mut kept = queue();
        UpNext::Keep.place(Deck::A, &mut kept, vec![1, 2]);
        assert_eq!(kept, VecDeque::from(vec![1, 2, 9, 8]));
        let mut replaced = queue();
        UpNext::Replace.place(Deck::A, &mut replaced, vec![1, 2]);
        assert_eq!(replaced, VecDeque::from(vec![1, 2]));
    }

    #[test]
    fn only_a_set_of_several_tracks_replaces_up_next() {
        assert_eq!(UpNext::for_set_of(0), UpNext::Keep);
        assert_eq!(UpNext::for_set_of(1), UpNext::Keep);
        assert_eq!(UpNext::for_set_of(2), UpNext::Replace);
    }

    #[test]
    fn queue_insert_roundtrips_and_check_canonical_covers_it() {
        let a = ContentHash::new("a");
        let insert = Command::QueueInsert {
            at: QueuePlace::Next { deck: Deck::A },
            entries: vec![(a.clone(), SourceName::audio())],
        };
        let json = serde_json::to_string(&insert).unwrap();
        assert!(json.contains(r#""at":{"next":{"deck":"A"}}"#), "{json}");
        assert!(matches!(
            serde_json::from_str::<Command>(&json).unwrap(),
            Command::QueueInsert { at: QueuePlace::Next { deck: Deck::A }, entries } if entries.len() == 1
        ));
        assert_eq!(insert.hashes_held(), vec![&a]);
        assert!(insert.check_canonical().is_err());
        let last = r#"{"queue_insert":{"at":"last","entries":[]}}"#;
        assert!(matches!(
            serde_json::from_str::<Command>(last).unwrap(),
            Command::QueueInsert {
                at: QueuePlace::Last,
                ..
            }
        ));
        // Playing next names a deck.
        assert!(serde_json::from_str::<Command>(
            r#"{"queue_insert":{"at":{"next":{}},"entries":[]}}"#
        )
        .is_err());
    }

    #[test]
    fn placing_next_puts_the_block_in_front_in_order_and_last_after() {
        let queue = || VecDeque::from(vec!["z"]);
        let mut next = queue();
        QueuePlace::Next { deck: Deck::A }.place(&mut next, vec!["x", "y"]);
        assert_eq!(next, VecDeque::from(vec!["x", "y", "z"]));
        let mut last = queue();
        QueuePlace::Last.place(&mut last, vec!["x", "y"]);
        assert_eq!(last, VecDeque::from(vec!["z", "x", "y"]));
    }

    #[test]
    fn get_output_status_roundtrips_without_a_deck() {
        let json = serde_json::to_string(&Command::GetOutputStatus).unwrap();
        assert_eq!(json, r#""get_output_status""#);
        let decoded: Command = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, Command::GetOutputStatus));
    }

    #[test]
    fn seek_carries_a_deck_and_milliseconds() {
        let cmd = Command::Seek {
            deck: Deck::A,
            position_ms: PositionMs::new(90_000),
        };
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(json, r#"{"seek":{"deck":"A","position_ms":90000}}"#);
        let decoded: Command = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            decoded,
            Command::Seek {
                deck: Deck::A,
                position_ms
            } if position_ms == PositionMs::new(90_000)
        ));
    }

    #[test]
    fn the_old_seek_form_no_longer_parses() {
        let old = r#"{"seek":{"deck":"A","position":441000}}"#;
        assert!(serde_json::from_str::<Command>(old).is_err());
    }

    #[test]
    fn get_transport_requires_a_deck() {
        let json = serde_json::to_string(&Command::GetTransport { deck: Deck::B }).unwrap();
        assert_eq!(json, r#"{"get_transport":{"deck":"B"}}"#);
        assert!(serde_json::from_str::<Command>(r#""get_transport""#).is_err());
        assert!(Command::GetTransport { deck: Deck::A }
            .hashes_held()
            .is_empty());
    }

    #[test]
    fn preview_carries_a_deck_and_a_hash_that_check_canonical_covers() {
        let hash = ContentHash::new("9fb4105e");
        let preview = Command::Preview {
            deck: Deck::A,
            hash: hash.clone(),
            from_ms: None,
            click: None,
        };
        let json = serde_json::to_string(&preview).unwrap();
        // Absent start: the wire form of every older client, unchanged.
        assert_eq!(json, r#"{"preview":{"deck":"A","hash":"9fb4105e"}}"#);
        assert!(matches!(
            serde_json::from_str::<Command>(&json).unwrap(),
            Command::Preview { deck: Deck::A, hash: h, from_ms: None, click: None } if h == hash
        ));
        let from = Command::Preview {
            deck: Deck::A,
            hash: hash.clone(),
            from_ms: Some(PositionMs::new(30_000)),
            click: None,
        };
        let json = serde_json::to_string(&from).unwrap();
        assert_eq!(
            json,
            r#"{"preview":{"deck":"A","hash":"9fb4105e","from_ms":30000}}"#
        );
        assert!(matches!(
            serde_json::from_str::<Command>(&json).unwrap(),
            Command::Preview { from_ms: Some(p), .. } if p == PositionMs::new(30_000)
        ));
        assert_eq!(preview.hashes_held(), vec![&hash]);
        assert!(preview.check_canonical().is_err(), "a prefix is refused");
        assert!(serde_json::from_str::<Command>(r#"{"preview":{"hash":"abc"}}"#).is_err());
    }

    #[test]
    fn a_preview_with_a_click_carries_the_grid_and_an_older_one_has_none() {
        let click = Click::try_new(250, 12_800, 4).unwrap();
        let preview = Command::Preview {
            deck: Deck::A,
            hash: ContentHash::new("9fb4105e"),
            from_ms: Some(PositionMs::new(30_000)),
            click: Some(click),
        };
        let json = serde_json::to_string(&preview).unwrap();
        assert_eq!(
            json,
            r#"{"preview":{"deck":"A","hash":"9fb4105e","from_ms":30000,"click":{"first_beat_ms":250,"bpm_hundredths":12800,"beats_per_bar":4}}}"#
        );
        assert!(matches!(
            serde_json::from_str::<Command>(&json).unwrap(),
            Command::Preview { click: Some(c), .. } if c == click
        ));
        // The wire form of a client that predates the click.
        assert!(matches!(
            serde_json::from_str::<Command>(
                r#"{"preview":{"deck":"A","hash":"9fb4105e","from_ms":30000}}"#
            )
            .unwrap(),
            Command::Preview { click: None, .. }
        ));
        // A click that is no grid is refused when read, not clamped later.
        assert!(serde_json::from_str::<Command>(
            r#"{"preview":{"deck":"A","hash":"9fb4105e","click":{"first_beat_ms":0,"bpm_hundredths":0,"beats_per_bar":4}}}"#
        )
        .is_err());
    }

    #[test]
    fn end_preview_requires_a_deck_and_holds_no_hash() {
        let json = serde_json::to_string(&Command::EndPreview { deck: Deck::B }).unwrap();
        assert_eq!(json, r#"{"end_preview":{"deck":"B"}}"#);
        assert!(serde_json::from_str::<Command>(r#""end_preview""#).is_err());
        assert!(Command::EndPreview { deck: Deck::A }
            .hashes_held()
            .is_empty());
    }

    const FULL: &str = "sha256:9fb4105e0a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5";
    const RECORDING: &str = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";

    fn track() -> PlayRef {
        PlayRef::Track(CanonicalHash::try_from(ContentHash::new(FULL)).unwrap())
    }

    fn recording() -> PlayRef {
        PlayRef::Recording(RECORDING.parse().unwrap())
    }

    #[test]
    fn a_previewing_transport_names_what_it_goes_back_to() {
        let status = TransportStatus::Loaded {
            transport: Transport::Playing,
            now: track(),
            position_ms: Some(PositionMs::new(1_000)),
            duration_ms: None,
            preview: Some(PreviewStatus {
                back_to: Some(Held {
                    hash: ContentHash::new("held"),
                    at: PositionMs::new(90_000),
                    transport: Transport::Paused,
                }),
            }),
        };
        let json = serde_json::to_string(&status).unwrap();
        assert!(
            json.contains(
                r#""preview":{"back_to":{"hash":"held","at":90000,"transport":"paused"}}"#
            ),
            "{json}"
        );
        assert_eq!(
            serde_json::from_str::<TransportStatus>(&json).unwrap(),
            status
        );
    }

    /// Golden: the transport of a track is byte for byte what it was before
    /// recordings could play (ADR-065 §4).
    #[test]
    fn transport_response_roundtrips_and_tolerates_a_missing_preview() {
        let status = TransportStatus::Loaded {
            transport: Transport::Paused,
            now: track(),
            position_ms: Some(PositionMs::new(1_500)),
            duration_ms: Some(PositionMs::new(240_000)),
            preview: None,
        };
        let json = serde_json::to_string(&ResponseData::Transport(status.clone())).unwrap();
        assert_eq!(
            json,
            format!(
                r#"{{"type":"transport","value":{{"state":"loaded","transport":"paused","now":"{FULL}","position_ms":1500,"duration_ms":240000,"preview":null}}}}"#
            )
        );
        let ResponseData::Transport(back) = serde_json::from_str(&json).unwrap() else {
            panic!("expected Transport");
        };
        assert_eq!(back, status);

        let no_preview = format!(
            r#"{{"type":"transport","value":{{"state":"loaded","transport":"playing","now":"{FULL}","position_ms":null,"duration_ms":null}}}}"#
        );
        let ResponseData::Transport(loaded) = serde_json::from_str(&no_preview).unwrap() else {
            panic!("expected Transport");
        };
        assert!(matches!(
            loaded,
            TransportStatus::Loaded {
                transport: Transport::Playing,
                preview: None,
                ..
            }
        ));
    }

    /// Golden: a recording held as a listen is `now` as an object naming it.
    #[test]
    fn the_transport_of_a_recording_names_it_and_what_it_goes_back_to() {
        let status = TransportStatus::Loaded {
            transport: Transport::Playing,
            now: recording(),
            position_ms: Some(PositionMs::new(61_000)),
            duration_ms: Some(PositionMs::new(3_600_000)),
            preview: Some(PreviewStatus { back_to: None }),
        };
        let json = serde_json::to_string(&status).unwrap();
        assert_eq!(
            json,
            format!(
                r#"{{"state":"loaded","transport":"playing","now":{{"recording":"{RECORDING}"}},"position_ms":61000,"duration_ms":3600000,"preview":{{"back_to":null}}}}"#
            )
        );
        assert_eq!(
            serde_json::from_str::<TransportStatus>(&json).unwrap(),
            status
        );
    }

    /// Golden: `NowPlaying` of a track is the bare hash, as before; of a
    /// recording, the object naming it.
    #[test]
    fn now_playing_is_a_bare_hash_for_a_track_and_names_a_recording() {
        let json = serde_json::to_string(&ResponseData::NowPlaying(Some(track()))).unwrap();
        assert_eq!(
            json,
            format!(r#"{{"type":"now_playing","value":"{FULL}"}}"#)
        );
        let json = serde_json::to_string(&ResponseData::NowPlaying(Some(recording()))).unwrap();
        assert_eq!(
            json,
            format!(r#"{{"type":"now_playing","value":{{"recording":"{RECORDING}"}}}}"#)
        );
        assert!(matches!(
            serde_json::from_str::<ResponseData>(&json).unwrap(),
            ResponseData::NowPlaying(Some(r)) if r == recording()
        ));
        let json = serde_json::to_string(&ResponseData::NowPlaying(None)).unwrap();
        assert_eq!(json, r#"{"type":"now_playing","value":null}"#);
    }

    #[test]
    fn preview_recording_carries_a_deck_and_a_recording_id_and_no_hash() {
        let command = Command::PreviewRecording {
            deck: Deck::A,
            recording: RECORDING.parse().unwrap(),
        };
        let json = serde_json::to_string(&command).unwrap();
        assert_eq!(
            json,
            format!(r#"{{"preview_recording":{{"deck":"A","recording":"{RECORDING}"}}}}"#)
        );
        assert!(matches!(
            serde_json::from_str::<Command>(&json).unwrap(),
            Command::PreviewRecording { deck: Deck::A, recording } if recording.to_string() == RECORDING
        ));
        assert!(command.hashes_held().is_empty());
        assert!(command.check_canonical().is_ok());
        assert!(serde_json::from_str::<Command>(
            r#"{"preview_recording":{"deck":"A","recording":"nope"}}"#
        )
        .is_err());
    }

    #[test]
    fn an_idle_transport_has_no_track_to_put_a_position_on() {
        let json = serde_json::to_string(&TransportStatus::Idle).unwrap();
        assert_eq!(json, r#"{"state":"idle"}"#);
        assert_eq!(TransportStatus::Idle.position(), None);
    }

    #[test]
    fn output_status_response_roundtrips() {
        for health in [None, Some(OutputHealth::Stalled)] {
            let json = serde_json::to_string(&ResponseData::OutputStatus(health)).unwrap();
            let decoded: ResponseData = serde_json::from_str(&json).unwrap();
            assert!(matches!(decoded, ResponseData::OutputStatus(h) if h == health));
        }
    }

    #[test]
    fn queue_append_without_source_defaults_to_audio() {
        let json = r#"{"queue_append":{"hash":"abc123def456abc123def456abc123def456abc123def456abc123def456abc1"}}"#;
        let decoded: Command = serde_json::from_str(json).unwrap();
        if let Command::QueueAppend { source, .. } = decoded {
            assert_eq!(source, SourceName::audio());
        } else {
            panic!("expected QueueAppend variant");
        }
    }

    #[test]
    fn queue_next_without_source_defaults_to_audio() {
        let json = r#"{"queue_next":{"hash":"abc123def456abc123def456abc123def456abc123def456abc123def456abc1"}}"#;
        let decoded: Command = serde_json::from_str(json).unwrap();
        if let Command::QueueNext { source, .. } = decoded {
            assert_eq!(source, SourceName::audio());
        } else {
            panic!("expected QueueNext variant");
        }
    }

    #[test]
    fn response_ok_serialization() {
        let resp = Response::Ok { data: None };
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: Response = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, Response::Ok { data: None }));
    }

    #[test]
    fn response_err_serialization() {
        let resp = Response::Err {
            message: "something went wrong".to_string(),
        };
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: Response = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, Response::Err { .. }));
        if let Response::Err { message } = decoded {
            assert_eq!(message, "something went wrong");
        }
    }

    #[test]
    fn response_ok_with_data_serialization() {
        let resp = Response::Ok {
            data: Some(ResponseData::Position(42)),
        };
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: Response = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            decoded,
            Response::Ok {
                data: Some(ResponseData::Position(42))
            }
        ));
    }

    #[test]
    fn set_volume_command_serialization() {
        use playback_primitives::Volume;
        let vol = Volume::new(-6.0).unwrap();
        let cmd = Command::SetVolume {
            deck: Deck::A,
            volume: vol,
        };
        let json = serde_json::to_string(&cmd).unwrap();
        let decoded: Command = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            decoded,
            Command::SetVolume {
                deck: Deck::A,
                volume: _
            }
        ));
    }

    #[test]
    fn play_command_serialization() {
        let cmd = Command::Play { deck: Deck::A };
        let json = serde_json::to_string(&cmd).unwrap();
        let decoded: Command = serde_json::from_str(&json).unwrap();

        assert!(matches!(decoded, Command::Play { deck: Deck::A }));
    }

    #[test]
    fn skip_command_serialization() {
        let cmd = Command::Skip;
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(json, r#""skip""#);
        let decoded: Command = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, Command::Skip));
    }

    #[test]
    fn get_session_command_serialization() {
        let cmd = Command::GetSession;
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(json, r#""get_session""#);
        let decoded: Command = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, Command::GetSession));
    }

    #[test]
    fn pause_command_serialization() {
        let cmd = Command::Pause { deck: Deck::A };
        let json = serde_json::to_string(&cmd).unwrap();
        let decoded: Command = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, Command::Pause { deck: Deck::A }));
    }

    #[test]
    fn resume_command_serialization() {
        let cmd = Command::Resume { deck: Deck::A };
        let json = serde_json::to_string(&cmd).unwrap();
        let decoded: Command = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, Command::Resume { deck: Deck::A }));
    }

    #[test]
    fn list_audio_outputs_command_serialization() {
        let cmd = Command::ListAudioOutputs;
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(json, r#""list_audio_outputs""#);
        let decoded: Command = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, Command::ListAudioOutputs));
    }

    #[test]
    fn mute_commands_and_answer_round_trip() {
        let json = serde_json::to_string(&Command::SetMute { muted: true }).unwrap();
        assert_eq!(json, r#"{"set_mute":{"muted":true}}"#);
        assert!(matches!(
            serde_json::from_str::<Command>(&json).unwrap(),
            Command::SetMute { muted: true }
        ));
        let json = serde_json::to_string(&Command::GetMute).unwrap();
        assert!(matches!(
            serde_json::from_str::<Command>(&json).unwrap(),
            Command::GetMute
        ));
        assert!(Command::SetMute { muted: false }.hashes_held().is_empty());
        let json = serde_json::to_string(&ResponseData::Muted(Some(true))).unwrap();
        assert_eq!(json, r#"{"type":"muted","value":true}"#);
        assert!(matches!(
            serde_json::from_str::<ResponseData>(&json).unwrap(),
            ResponseData::Muted(Some(true))
        ));
    }

    #[test]
    fn set_audio_output_command_serialization() {
        let cmd = Command::SetAudioOutput {
            device_name: "alsa_output.pci-0000_00_1f.3.analog-stereo".to_string(),
        };
        let json = serde_json::to_string(&cmd).unwrap();
        let decoded: Command = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, Command::SetAudioOutput { .. }));
        if let Command::SetAudioOutput { device_name } = decoded {
            assert_eq!(device_name, "alsa_output.pci-0000_00_1f.3.analog-stereo");
        }
    }

    #[test]
    fn get_audio_output_command_serialization() {
        let cmd = Command::GetAudioOutput;
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(json, r#""get_audio_output""#);
        let decoded: Command = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, Command::GetAudioOutput));
    }

    #[test]
    fn audio_outputs_response_data_serialization() {
        let sinks = vec![AudioSinkInfo {
            name: "alsa_output.pci-0000_00_1f.3.analog-stereo".to_string(),
            description: Some("Built-in Audio Analog Stereo".to_string()),
            max_sample_rate: Some(48000),
        }];
        let data = ResponseData::AudioOutputs(sinks);
        let json = serde_json::to_string(&data).unwrap();
        let decoded: ResponseData = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, ResponseData::AudioOutputs(_)));
        if let ResponseData::AudioOutputs(sinks) = decoded {
            assert_eq!(sinks.len(), 1);
            assert_eq!(sinks[0].name, "alsa_output.pci-0000_00_1f.3.analog-stereo");
            assert_eq!(
                sinks[0].description.as_deref(),
                Some("Built-in Audio Analog Stereo")
            );
            assert_eq!(sinks[0].max_sample_rate, Some(48000));
        }
    }

    #[test]
    fn audio_output_response_data_serialization() {
        let config = AudioOutputConfig {
            device_name: Some("alsa_output.pci-0000_00_1f.3.analog-stereo".to_string()),
            sample_rate: Some(44100),
            channels: None,
            conversion: None,
        };
        let data = ResponseData::AudioOutput(config);
        let json = serde_json::to_string(&data).unwrap();
        let decoded: ResponseData = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, ResponseData::AudioOutput(_)));
        if let ResponseData::AudioOutput(cfg) = decoded {
            assert_eq!(
                cfg.device_name.as_deref(),
                Some("alsa_output.pci-0000_00_1f.3.analog-stereo")
            );
            assert_eq!(cfg.sample_rate, Some(44100));
        }

        let none_config = AudioOutputConfig {
            device_name: None,
            sample_rate: Some(48000),
            channels: None,
            conversion: None,
        };
        let data2 = ResponseData::AudioOutput(none_config);
        let json2 = serde_json::to_string(&data2).unwrap();
        let decoded2: ResponseData = serde_json::from_str(&json2).unwrap();
        assert!(matches!(decoded2, ResponseData::AudioOutput(_)));
        if let ResponseData::AudioOutput(cfg) = decoded2 {
            assert!(cfg.device_name.is_none());
            assert_eq!(cfg.sample_rate, Some(48000));
        }
    }

    #[test]
    fn session_response_data_serialization() {
        let data = ResponseData::Session(Some("2026-02-24T12:00:00+00:00".to_string()));
        let json = serde_json::to_string(&data).unwrap();
        let decoded: ResponseData = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, ResponseData::Session(Some(_))));

        let none_data = ResponseData::Session(None);
        let json2 = serde_json::to_string(&none_data).unwrap();
        let decoded2: ResponseData = serde_json::from_str(&json2).unwrap();
        assert!(matches!(decoded2, ResponseData::Session(None)));
    }
}
