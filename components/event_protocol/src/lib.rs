use acid_protocol::LogName;
use playback_primitives::{ContentHash, Deck, OutputHealth, PlayRef, SessionId};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use thiserror::Error;

/// Topic prefix for all playback events.
pub const TOPIC_PLAYBACK: &str = "playback/";

/// Topic prefix for all ACID events.
pub const TOPIC_ACID: &str = "acid/";

/// Topic for facts-asserted notifications.
pub const TOPIC_ACID_FACTS_ASSERTED: &str = "acid/facts/asserted";

/// Topic for facts-retracted notifications.
pub const TOPIC_ACID_FACTS_RETRACTED: &str = "acid/facts/retracted";

/// Topic for track started events.
pub const TOPIC_TRACK_STARTED: &str = "playback/track_started";

/// Topic for track ended events.
pub const TOPIC_TRACK_ENDED: &str = "playback/track_ended";

/// Topic for track stopped events.
pub const TOPIC_TRACK_STOPPED: &str = "playback/track_stopped";

/// Topic for track paused events.
pub const TOPIC_TRACK_PAUSED: &str = "playback/track_paused";

/// Topic for track resumed events.
pub const TOPIC_TRACK_RESUMED: &str = "playback/track_resumed";

/// Topic for queue changed events.
pub const TOPIC_QUEUE_CHANGED: &str = "playback/queue_changed";

/// Topic for position update events.
pub const TOPIC_POSITION_UPDATE: &str = "playback/position";

/// Topic for session started events.
pub const TOPIC_SESSION_STARTED: &str = "playback/session_started";

/// Topic for session ended events.
pub const TOPIC_SESSION_ENDED: &str = "playback/session_ended";

/// Topic for audio output health changes (see ADR-028).
pub const TOPIC_OUTPUT: &str = "playback/output";

/// Topic for mute changes of the node's output (ADR-064).
pub const TOPIC_MUTE: &str = "playback/mute";

/// Topic for preview started events (ADR-031).
pub const TOPIC_PREVIEW_STARTED: &str = "playback/preview_started";

/// Topic for preview ended events (ADR-031).
pub const TOPIC_PREVIEW_ENDED: &str = "playback/preview_ended";

/// Events emitted by the playback service.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type")]
///
/// Deck-scoped variants name their `deck` (ADR-017 section 3.13); a message from a
/// playback that predates decks has none and reads as [`Deck::legacy`]. `QueueChanged`
/// (a shared queue), `OutputChanged` and `Session*` (per node) are deckless.
pub enum PlaybackEvent {
    TrackStarted {
        hash: ContentHash,
        #[serde(default = "Deck::legacy")]
        deck: Deck,
    },
    TrackEnded {
        hash: ContentHash,
        #[serde(default = "Deck::legacy")]
        deck: Deck,
    },
    TrackStopped {
        hash: ContentHash,
        #[serde(default = "Deck::legacy")]
        deck: Deck,
    },
    /// `hash` is what is audible: a track, or a recording held as a listen.
    TrackPaused {
        hash: PlayRef,
        #[serde(default = "Deck::legacy")]
        deck: Deck,
    },
    /// `hash` is what is audible: a track, or a recording held as a listen.
    TrackResumed {
        hash: PlayRef,
        #[serde(default = "Deck::legacy")]
        deck: Deck,
    },
    QueueChanged {
        length: usize,
    },
    /// `hash` is what is audible: a track, or a recording held as a listen.
    PositionUpdate {
        hash: PlayRef,
        position_ms: u64,
        duration_ms: u64,
        #[serde(default = "Deck::legacy")]
        deck: Deck,
    },
    SessionStarted {
        id: SessionId,
    },
    SessionEnded {
        id: SessionId,
    },
    /// The audio output's health changed (deckless: see ADR-028).
    OutputChanged {
        health: OutputHealth,
    },
    /// The node's output was muted or unmuted (deckless, like
    /// `OutputChanged`; ADR-064). A consumer that predates it fails to decode
    /// it and carries on with the next message.
    MuteChanged {
        muted: bool,
    },
    /// `hash` is now previewed, over `back_to` (the track held to return to,
    /// `None` when nothing was playing). A preview is not a play: no
    /// `TrackStarted` follows, and `PositionUpdate` names `hash` while it plays.
    /// A recording played as a held listen is a preview of it (ADR-065).
    PreviewStarted {
        hash: PlayRef,
        back_to: Option<ContentHash>,
        #[serde(default = "Deck::legacy")]
        deck: Deck,
    },
    /// The preview of `hash` is over, by itself or on request. `resumed` is the
    /// track that is audible again (`None`: nothing, playback is idle).
    PreviewEnded {
        hash: PlayRef,
        resumed: Option<ContentHash>,
        #[serde(default = "Deck::legacy")]
        deck: Deck,
    },
    /// An event of a newer playback than this decoder knows (any other
    /// `type`). Consumers ignore it; playback never publishes it. A decoder
    /// that predates this variant fails on such an event instead (ADR-028).
    #[serde(other)]
    Unknown,
}

impl PlaybackEvent {
    /// The deck this event is about; `None` for node-scoped events (queue, output, session).
    pub fn deck(&self) -> Option<Deck> {
        match self {
            PlaybackEvent::TrackStarted { deck, .. }
            | PlaybackEvent::TrackEnded { deck, .. }
            | PlaybackEvent::TrackStopped { deck, .. }
            | PlaybackEvent::TrackPaused { deck, .. }
            | PlaybackEvent::TrackResumed { deck, .. }
            | PlaybackEvent::PositionUpdate { deck, .. }
            | PlaybackEvent::PreviewStarted { deck, .. }
            | PlaybackEvent::PreviewEnded { deck, .. } => Some(*deck),
            PlaybackEvent::QueueChanged { .. }
            | PlaybackEvent::OutputChanged { .. }
            | PlaybackEvent::MuteChanged { .. }
            | PlaybackEvent::Unknown
            | PlaybackEvent::SessionStarted { .. }
            | PlaybackEvent::SessionEnded { .. } => None,
        }
    }

    /// Returns the topic string for this event.
    fn topic(&self) -> &'static str {
        match self {
            PlaybackEvent::TrackStarted { .. } => TOPIC_TRACK_STARTED,
            PlaybackEvent::TrackEnded { .. } => TOPIC_TRACK_ENDED,
            PlaybackEvent::TrackStopped { .. } => TOPIC_TRACK_STOPPED,
            PlaybackEvent::TrackPaused { .. } => TOPIC_TRACK_PAUSED,
            PlaybackEvent::TrackResumed { .. } => TOPIC_TRACK_RESUMED,
            PlaybackEvent::QueueChanged { .. } => TOPIC_QUEUE_CHANGED,
            PlaybackEvent::PositionUpdate { .. } => TOPIC_POSITION_UPDATE,
            PlaybackEvent::SessionStarted { .. } => TOPIC_SESSION_STARTED,
            PlaybackEvent::SessionEnded { .. } => TOPIC_SESSION_ENDED,
            PlaybackEvent::OutputChanged { .. } => TOPIC_OUTPUT,
            PlaybackEvent::MuteChanged { .. } => TOPIC_MUTE,
            // Never published; the group topic if it ever is.
            PlaybackEvent::Unknown => TOPIC_PLAYBACK,
            PlaybackEvent::PreviewStarted { .. } => TOPIC_PREVIEW_STARTED,
            PlaybackEvent::PreviewEnded { .. } => TOPIC_PREVIEW_ENDED,
        }
    }
}

// ============================================================================
// ACID Events
// ============================================================================

/// Events emitted by the ACID service.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum AcidEvent {
    /// New facts have been asserted for an entity (via `WriteFacts`).
    ///
    /// This is a lightweight notification — it does NOT contain the fact data.
    /// Subscribers should issue a `ReadStream` request with the provided cursor
    /// to fetch the new facts.
    ///
    /// `log` names the log written, and `cursor` is a cursor of that log. Absent
    /// means the owned `library` log.
    FactsAsserted {
        #[serde(default, skip_serializing_if = "LogName::is_library")]
        log: LogName,
        entity: String,
        count: usize,
        cursor: String,
    },
    /// Facts have been retracted for an entity (via `RetractFacts`).
    ///
    /// Same lightweight notification pattern as `FactsAsserted`.
    /// Subscribers should issue a `ReadStream` request with the provided cursor
    /// to fetch the retraction records.
    FactsRetracted {
        #[serde(default, skip_serializing_if = "LogName::is_library")]
        log: LogName,
        entity: String,
        count: usize,
        cursor: String,
    },
}

impl AcidEvent {
    /// The log the event is about.
    pub fn log(&self) -> &LogName {
        match self {
            AcidEvent::FactsAsserted { log, .. } | AcidEvent::FactsRetracted { log, .. } => log,
        }
    }

    /// Returns the topic string for this event.
    fn topic(&self) -> &'static str {
        match self {
            AcidEvent::FactsAsserted { .. } => TOPIC_ACID_FACTS_ASSERTED,
            AcidEvent::FactsRetracted { .. } => TOPIC_ACID_FACTS_RETRACTED,
        }
    }
}

// ============================================================================
// Generic topic-message encoding/decoding
// ============================================================================

/// Trait for events that carry a topic string used in nng Pub/Sub routing.
pub trait TopicEvent {
    /// Returns the nng topic string for this event variant.
    fn topic(&self) -> &'static str;
}

impl TopicEvent for PlaybackEvent {
    fn topic(&self) -> &'static str {
        PlaybackEvent::topic(self)
    }
}

impl TopicEvent for AcidEvent {
    fn topic(&self) -> &'static str {
        AcidEvent::topic(self)
    }
}

/// Encode any `TopicEvent + Serialize` as a topic-prefixed message for nng Pub/Sub.
///
/// Wire format: `{topic}\0{json}`
///
/// The null byte separates the topic from the JSON body so that nng's
/// topic-based subscription filtering works (subscribers match on prefix).
pub fn encode_topic_message<T: TopicEvent + Serialize>(event: &T) -> Vec<u8> {
    let topic = event.topic();
    let json = serde_json::to_string(event).expect("TopicEvent serialization is infallible");
    let mut buf = Vec::with_capacity(topic.len() + 1 + json.len());
    buf.extend_from_slice(topic.as_bytes());
    buf.push(0);
    buf.extend_from_slice(json.as_bytes());
    buf
}

/// Decode a topic-prefixed message back into any `TopicEvent + DeserializeOwned`.
///
/// Returns `(topic, event)` on success.
pub fn decode_topic_message<T: DeserializeOwned>(bytes: &[u8]) -> Result<(&str, T), ParseError> {
    let sep = bytes
        .iter()
        .position(|&b| b == 0)
        .ok_or(ParseError::MissingSeparator)?;
    let topic = std::str::from_utf8(&bytes[..sep]).map_err(|_| ParseError::InvalidTopic)?;
    let event: T = serde_json::from_slice(&bytes[sep + 1..]).map_err(ParseError::Json)?;
    Ok((topic, event))
}

// ============================================================================
// Backward-compatible thin wrappers
// ============================================================================

/// Encode a `PlaybackEvent` as a topic-prefixed message for nng Pub/Sub.
#[inline]
pub fn to_topic_message(event: &PlaybackEvent) -> Vec<u8> {
    encode_topic_message(event)
}

/// Decode a topic-prefixed message back into a `PlaybackEvent`.
#[inline]
pub fn from_topic_message(bytes: &[u8]) -> Result<(&str, PlaybackEvent), ParseError> {
    decode_topic_message(bytes)
}

/// Encode an `AcidEvent` as a topic-prefixed message for nng Pub/Sub.
#[inline]
pub fn acid_event_to_topic_message(event: &AcidEvent) -> Vec<u8> {
    encode_topic_message(event)
}

/// Decode a topic-prefixed message back into an `AcidEvent`.
#[inline]
pub fn acid_event_from_topic_message(bytes: &[u8]) -> Result<(&str, AcidEvent), ParseError> {
    decode_topic_message(bytes)
}

#[derive(Debug, Error)]
pub enum ParseError {
    #[error("no null separator in topic message")]
    MissingSeparator,
    #[error("topic is not valid UTF-8")]
    InvalidTopic,
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    #[test]
    fn event_uses_content_hash_type() {
        let hash = playback_primitives::ContentHash::new("sha256:abc123");
        let event = PlaybackEvent::TrackStarted {
            hash: hash.clone(),
            deck: Deck::A,
        };
        let bytes = to_topic_message(&event);
        let (_, decoded) = from_topic_message(&bytes).unwrap();
        match decoded {
            PlaybackEvent::TrackStarted {
                hash: decoded_hash, ..
            } => assert_eq!(decoded_hash, hash),
            _ => panic!("wrong variant"),
        }
    }

    fn h(s: &str) -> ContentHash {
        ContentHash::new(s)
    }

    /// The track whose full hash is `letter` 64 times, as what is audible.
    fn p(letter: &str) -> PlayRef {
        PlayRef::Track(
            playback_primitives::CanonicalHash::try_from(ContentHash::new(format!(
                "sha256:{}",
                letter.repeat(64)
            )))
            .unwrap(),
        )
    }

    fn rec() -> PlayRef {
        PlayRef::Recording("1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap())
    }

    /// One of each variant, deck-scoped ones on deck B.
    fn every_event() -> Vec<PlaybackEvent> {
        let deck = Deck::B;
        vec![
            PlaybackEvent::TrackStarted { hash: h("a"), deck },
            PlaybackEvent::TrackEnded { hash: h("a"), deck },
            PlaybackEvent::TrackStopped { hash: h("a"), deck },
            PlaybackEvent::TrackPaused { hash: p("a"), deck },
            PlaybackEvent::TrackResumed { hash: p("a"), deck },
            PlaybackEvent::PositionUpdate {
                hash: p("a"),
                position_ms: 1,
                duration_ms: 2,
                deck,
            },
            PlaybackEvent::PreviewStarted {
                hash: p("a"),
                back_to: None,
                deck,
            },
            PlaybackEvent::PreviewEnded {
                hash: p("a"),
                resumed: None,
                deck,
            },
            PlaybackEvent::QueueChanged { length: 1 },
            PlaybackEvent::OutputChanged {
                health: OutputHealth::Running,
            },
            PlaybackEvent::MuteChanged { muted: true },
            PlaybackEvent::SessionStarted {
                id: SessionId::new("s"),
            },
            PlaybackEvent::SessionEnded {
                id: SessionId::new("s"),
            },
        ]
    }

    #[test]
    fn deck_scoped_events_name_their_deck_and_node_events_none() {
        let decks: Vec<Option<Deck>> = every_event().iter().map(PlaybackEvent::deck).collect();
        let b = Some(Deck::B);
        assert_eq!(
            decks,
            vec![b, b, b, b, b, b, b, b, None, None, None, None, None]
        );
    }

    #[test]
    fn every_event_roundtrips_with_its_deck() {
        for event in every_event() {
            let bytes = to_topic_message(&event);
            let (_, decoded) = from_topic_message(&bytes).unwrap();
            assert_eq!(decoded, event);
        }
    }

    #[test]
    fn deck_is_on_the_wire_as_a_field() {
        let bytes = to_topic_message(&PlaybackEvent::TrackStarted {
            hash: h("a"),
            deck: Deck::B,
        });
        let json = std::str::from_utf8(&bytes[TOPIC_TRACK_STARTED.len() + 1..]).unwrap();
        assert_eq!(json, r#"{"type":"TrackStarted","hash":"a","deck":"B"}"#);
    }

    /// Golden: an event from a playback that predates decks is deck A.
    #[rstest]
    #[case(r#"{"type":"TrackStarted","hash":"a"}"#, PlaybackEvent::TrackStarted { hash: h("a"), deck: Deck::A })]
    #[case(r#"{"type":"TrackEnded","hash":"a"}"#, PlaybackEvent::TrackEnded { hash: h("a"), deck: Deck::A })]
    #[case(r#"{"type":"TrackStopped","hash":"a"}"#, PlaybackEvent::TrackStopped { hash: h("a"), deck: Deck::A })]
    #[case(
        r#"{"type":"TrackPaused","hash":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#,
        PlaybackEvent::TrackPaused { hash: p("a"), deck: Deck::A }
    )]
    #[case(
        r#"{"type":"TrackResumed","hash":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#,
        PlaybackEvent::TrackResumed { hash: p("a"), deck: Deck::A }
    )]
    #[case(
        r#"{"type":"PositionUpdate","hash":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","position_ms":1,"duration_ms":2}"#,
        PlaybackEvent::PositionUpdate { hash: p("a"), position_ms: 1, duration_ms: 2, deck: Deck::A }
    )]
    #[case(
        r#"{"type":"PreviewStarted","hash":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","back_to":null}"#,
        PlaybackEvent::PreviewStarted { hash: p("a"), back_to: None, deck: Deck::A }
    )]
    #[case(
        r#"{"type":"PreviewEnded","hash":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","resumed":null}"#,
        PlaybackEvent::PreviewEnded { hash: p("a"), resumed: None, deck: Deck::A }
    )]
    fn legacy_event_without_deck_is_deck_a(#[case] json: &str, #[case] expected: PlaybackEvent) {
        assert_eq!(
            serde_json::from_str::<PlaybackEvent>(json).unwrap(),
            expected
        );
    }

    /// Golden: every event that now carries a `PlayRef` is, for a track, byte
    /// for byte what it was before recordings could play.
    #[test]
    fn every_event_of_a_track_is_byte_for_byte_what_it_was() {
        let a = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let json = |event: PlaybackEvent| serde_json::to_string(&event).unwrap();
        assert_eq!(
            json(PlaybackEvent::TrackResumed {
                hash: p("a"),
                deck: Deck::A,
            }),
            format!(r#"{{"type":"TrackResumed","hash":"{a}","deck":"A"}}"#)
        );
        assert_eq!(
            json(PlaybackEvent::PositionUpdate {
                hash: p("a"),
                position_ms: 12_345,
                duration_ms: 240_000,
                deck: Deck::B,
            }),
            format!(
                r#"{{"type":"PositionUpdate","hash":"{a}","position_ms":12345,"duration_ms":240000,"deck":"B"}}"#
            )
        );
        assert_eq!(
            json(PlaybackEvent::PreviewStarted {
                hash: p("a"),
                back_to: Some(h("sha256:held")),
                deck: Deck::A,
            }),
            format!(
                r#"{{"type":"PreviewStarted","hash":"{a}","back_to":"sha256:held","deck":"A"}}"#
            )
        );
        assert_eq!(
            json(PlaybackEvent::PreviewEnded {
                hash: p("a"),
                resumed: None,
                deck: Deck::A,
            }),
            format!(r#"{{"type":"PreviewEnded","hash":"{a}","resumed":null,"deck":"A"}}"#)
        );
    }

    /// Golden: the audible item of a track is its bare hash; of a recording,
    /// the object naming it.
    #[test]
    fn the_audible_item_is_a_bare_hash_for_a_track_and_names_a_recording() {
        let paused = |hash| {
            serde_json::to_string(&PlaybackEvent::TrackPaused {
                hash,
                deck: Deck::A,
            })
            .unwrap()
        };
        assert_eq!(
            paused(p("a")),
            format!(r#"{{"type":"TrackPaused","hash":"{}","deck":"A"}}"#, p("a"))
        );
        assert_eq!(
            paused(rec()),
            r#"{"type":"TrackPaused","hash":{"recording":"1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9"},"deck":"A"}"#
        );
        let ended = PlaybackEvent::PreviewEnded {
            hash: rec(),
            resumed: Some(h("sha256:held")),
            deck: Deck::A,
        };
        assert_eq!(
            serde_json::to_string(&ended).unwrap(),
            r#"{"type":"PreviewEnded","hash":{"recording":"1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9"},"resumed":"sha256:held","deck":"A"}"#
        );
        for event in [
            ended,
            PlaybackEvent::PreviewStarted {
                hash: rec(),
                back_to: None,
                deck: Deck::B,
            },
            PlaybackEvent::PositionUpdate {
                hash: rec(),
                position_ms: 61_000,
                duration_ms: 3_600_000,
                deck: Deck::A,
            },
            PlaybackEvent::TrackResumed {
                hash: rec(),
                deck: Deck::A,
            },
        ] {
            let (_, decoded) = from_topic_message(&to_topic_message(&event)).unwrap();
            assert_eq!(decoded, event);
        }
    }

    #[test]
    fn a_mute_change_is_on_its_own_topic() {
        let bytes = to_topic_message(&PlaybackEvent::MuteChanged { muted: true });
        assert_eq!(
            std::str::from_utf8(&bytes).unwrap(),
            "playback/mute\0{\"type\":\"MuteChanged\",\"muted\":true}"
        );
    }

    #[test]
    fn mute_changes_roundtrip_both_ways_and_name_no_deck() {
        for muted in [true, false] {
            let event = PlaybackEvent::MuteChanged { muted };
            assert_eq!(event.deck(), None);
            assert_eq!(event.topic(), TOPIC_MUTE);
            let (_, decoded) = from_topic_message(&to_topic_message(&event)).unwrap();
            assert_eq!(decoded, event);
        }
    }

    #[test]
    fn unknown_is_on_the_group_topic_and_names_no_deck() {
        assert_eq!(PlaybackEvent::Unknown.topic(), TOPIC_PLAYBACK);
        assert_eq!(PlaybackEvent::Unknown.deck(), None);
        let bytes = to_topic_message(&PlaybackEvent::Unknown);
        assert!(bytes.starts_with(TOPIC_PLAYBACK.as_bytes()));
    }

    #[test]
    fn an_event_of_a_newer_playback_decodes_as_unknown() {
        let event: PlaybackEvent =
            serde_json::from_str(r#"{"type":"SomethingNew","whatever":1}"#).unwrap();
        assert_eq!(event, PlaybackEvent::Unknown);
        assert_eq!(event.deck(), None);
        let (_, decoded) =
            from_topic_message(b"playback/new\0{\"type\":\"SomethingNew\"}").unwrap();
        assert_eq!(decoded, PlaybackEvent::Unknown);
    }

    /// An old consumer cannot misread a mute change as anything it knows: it
    /// gets a decode error, which every subscriber (console relay, TUI, CLI)
    /// drops or reports before reading the next message.
    #[test]
    fn an_old_consumer_fails_to_decode_a_mute_change_instead_of_misreading_it() {
        let json = serde_json::to_string(&PlaybackEvent::MuteChanged { muted: true }).unwrap();
        assert!(serde_json::from_str::<OldPlaybackEvent>(&json).is_err());
    }

    /// What an old consumer's enum looked like: no deck anywhere.
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(tag = "type")]
    enum OldPlaybackEvent {
        TrackStarted {
            hash: ContentHash,
        },
        PositionUpdate {
            hash: ContentHash,
            position_ms: u64,
            duration_ms: u64,
        },
    }

    #[test]
    fn an_old_consumer_ignores_the_deck() {
        let started = serde_json::to_string(&PlaybackEvent::TrackStarted {
            hash: h("a"),
            deck: Deck::B,
        })
        .unwrap();
        assert_eq!(
            serde_json::from_str::<OldPlaybackEvent>(&started).unwrap(),
            OldPlaybackEvent::TrackStarted { hash: h("a") }
        );
        let position = serde_json::to_string(&PlaybackEvent::PositionUpdate {
            hash: p("a"),
            position_ms: 1,
            duration_ms: 2,
            deck: Deck::B,
        })
        .unwrap();
        assert_eq!(
            serde_json::from_str::<OldPlaybackEvent>(&position).unwrap(),
            OldPlaybackEvent::PositionUpdate {
                hash: h(&p("a").to_string()),
                position_ms: 1,
                duration_ms: 2
            }
        );
    }

    #[test]
    fn topics_do_not_depend_on_the_deck() {
        for deck in Deck::ALL {
            let bytes = to_topic_message(&PlaybackEvent::TrackPaused { hash: p("a"), deck });
            assert!(bytes.starts_with(TOPIC_TRACK_PAUSED.as_bytes()));
            assert_eq!(bytes[TOPIC_TRACK_PAUSED.len()], 0);
        }
    }

    #[test]
    fn event_uses_session_id_type() {
        let id = playback_primitives::SessionId::new("2026-02-24T12:00:00+00:00");
        let event = PlaybackEvent::SessionStarted { id: id.clone() };
        let bytes = to_topic_message(&event);
        let (_, decoded) = from_topic_message(&bytes).unwrap();
        match decoded {
            PlaybackEvent::SessionStarted { id: decoded_id } => assert_eq!(decoded_id, id),
            _ => panic!("wrong variant"),
        }
    }

    #[rstest]
    #[case(
        PlaybackEvent::TrackStarted { hash: ContentHash::new("sha256:abc123"), deck: Deck::A },
        TOPIC_TRACK_STARTED
    )]
    #[case(
        PlaybackEvent::TrackEnded { hash: ContentHash::new("sha256:def456"), deck: Deck::B },
        TOPIC_TRACK_ENDED
    )]
    #[case(
        PlaybackEvent::TrackStopped { hash: ContentHash::new("sha256:789ghi"), deck: Deck::B },
        TOPIC_TRACK_STOPPED
    )]
    #[case(
        PlaybackEvent::TrackPaused { hash: p("a"), deck: Deck::B },
        TOPIC_TRACK_PAUSED
    )]
    #[case(
        PlaybackEvent::TrackResumed { hash: p("a"), deck: Deck::B },
        TOPIC_TRACK_RESUMED
    )]
    #[case(
        PlaybackEvent::QueueChanged { length: 42 },
        TOPIC_QUEUE_CHANGED
    )]
    #[case(
        PlaybackEvent::PositionUpdate { hash: p("a"), position_ms: 12_345, duration_ms: 240_000, deck: Deck::B },
        TOPIC_POSITION_UPDATE
    )]
    #[case(
        PlaybackEvent::SessionStarted { id: SessionId::new("2026-02-24T12:00:00+00:00") },
        TOPIC_SESSION_STARTED
    )]
    #[case(
        PlaybackEvent::SessionEnded { id: SessionId::new("2026-02-24T12:00:00+00:00") },
        TOPIC_SESSION_ENDED
    )]
    #[case(
        PlaybackEvent::OutputChanged { health: OutputHealth::Stalled },
        TOPIC_OUTPUT
    )]
    #[case(
        PlaybackEvent::PreviewStarted { hash: p("a"), back_to: Some(ContentHash::new("sha256:def456")), deck: Deck::B },
        TOPIC_PREVIEW_STARTED
    )]
    #[case(
        PlaybackEvent::PreviewStarted { hash: p("a"), back_to: None, deck: Deck::B },
        TOPIC_PREVIEW_STARTED
    )]
    #[case(
        PlaybackEvent::PreviewEnded { hash: p("a"), resumed: Some(ContentHash::new("sha256:def456")), deck: Deck::B },
        TOPIC_PREVIEW_ENDED
    )]
    #[case(
        PlaybackEvent::PreviewEnded { hash: p("a"), resumed: None, deck: Deck::B },
        TOPIC_PREVIEW_ENDED
    )]
    fn roundtrip(#[case] event: PlaybackEvent, #[case] expected_topic: &str) {
        let bytes = to_topic_message(&event);
        let (topic, decoded) = from_topic_message(&bytes).unwrap();
        assert_eq!(topic, expected_topic);
        assert_eq!(decoded, event);
    }

    #[test]
    fn wire_format_has_null_separator() {
        let event = PlaybackEvent::TrackStarted {
            hash: ContentHash::new("test"),
            deck: Deck::A,
        };
        let bytes = to_topic_message(&event);
        // Should start with topic, then null, then JSON
        assert!(bytes.starts_with(TOPIC_TRACK_STARTED.as_bytes()));
        assert_eq!(bytes[TOPIC_TRACK_STARTED.len()], 0);
    }

    #[test]
    fn parse_error_on_missing_separator() {
        let bytes = b"no separator here";
        assert!(from_topic_message(bytes).is_err());
    }

    #[test]
    fn parse_error_on_invalid_json() {
        let mut bytes = Vec::from(TOPIC_TRACK_STARTED.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(b"not json");
        assert!(from_topic_message(&bytes).is_err());
    }

    // ---- AcidEvent ----------------------------------------------------------

    #[rstest]
    #[case(
        AcidEvent::FactsAsserted {
            log: LogName::library(),
            entity: "sha256:abc123".to_string(),
            count: 5,
            cursor: "line:42".to_string(),
        },
        TOPIC_ACID_FACTS_ASSERTED
    )]
    #[case(
        AcidEvent::FactsAsserted {
            log: LogName::new("recordings").unwrap(),
            entity: "sha256:abc123".to_string(),
            count: 5,
            cursor: "line:42".to_string(),
        },
        TOPIC_ACID_FACTS_ASSERTED
    )]
    #[case(
        AcidEvent::FactsRetracted {
            log: LogName::library(),
            entity: "sha256:def456".to_string(),
            count: 2,
            cursor: "line:44".to_string(),
        },
        TOPIC_ACID_FACTS_RETRACTED
    )]
    fn acid_event_roundtrip(#[case] event: AcidEvent, #[case] expected_topic: &str) {
        let bytes = acid_event_to_topic_message(&event);
        let (topic, decoded) = acid_event_from_topic_message(&bytes).unwrap();
        assert_eq!(topic, expected_topic);
        assert_eq!(decoded, event);
    }

    #[rstest]
    #[case(
        AcidEvent::FactsAsserted {
            log: LogName::library(),
            entity: "sha256:abc".to_string(),
            count: 1,
            cursor: "line:0".to_string(),
        },
        TOPIC_ACID_FACTS_ASSERTED
    )]
    #[case(
        AcidEvent::FactsRetracted {
            log: LogName::library(),
            entity: "sha256:abc".to_string(),
            count: 1,
            cursor: "line:0".to_string(),
        },
        TOPIC_ACID_FACTS_RETRACTED
    )]
    fn acid_event_wire_format_has_null_separator(#[case] event: AcidEvent, #[case] topic: &str) {
        let bytes = acid_event_to_topic_message(&event);
        assert!(bytes.starts_with(topic.as_bytes()));
        assert_eq!(bytes[topic.len()], 0);
    }

    /// An event from an ACID that predates log names has no `log`: the owned log.
    #[test]
    fn acid_event_without_log_is_the_owned_log() {
        let mut bytes = Vec::from(TOPIC_ACID_FACTS_ASSERTED.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(
            br#"{"type":"FactsAsserted","entity":"e","count":1,"cursor":"line:1"}"#,
        );
        let (_, event) = acid_event_from_topic_message(&bytes).unwrap();
        assert_eq!(
            event,
            AcidEvent::FactsAsserted {
                log: LogName::library(),
                entity: "e".to_string(),
                count: 1,
                cursor: "line:1".to_string(),
            }
        );
        // And the owned log is not written, so the line is unchanged.
        assert_eq!(acid_event_to_topic_message(&event), bytes);
    }

    #[test]
    fn acid_event_names_its_log() {
        let event = |log: LogName| AcidEvent::FactsRetracted {
            log,
            entity: "e".to_string(),
            count: 1,
            cursor: "line:1".to_string(),
        };
        assert!(event(LogName::library()).log().is_library());
        assert!(!event(LogName::new("recordings").unwrap())
            .log()
            .is_library());
    }

    #[test]
    fn acid_prefix_matches_both_variants() {
        let asserted_topic = TOPIC_ACID_FACTS_ASSERTED;
        let retracted_topic = TOPIC_ACID_FACTS_RETRACTED;
        assert!(
            asserted_topic.starts_with(TOPIC_ACID),
            "FactsAsserted topic must start with TOPIC_ACID prefix"
        );
        assert!(
            retracted_topic.starts_with(TOPIC_ACID),
            "FactsRetracted topic must start with TOPIC_ACID prefix"
        );
    }
}
