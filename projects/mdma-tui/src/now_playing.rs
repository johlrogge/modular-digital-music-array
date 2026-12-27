use event_protocol::PlaybackEvent;
use mdma_client::{ContentHash, Deck, PlayRef, PositionMs, Transport, TransportStatus};

/// Represents the current playback state as a proper enum,
/// eliminating the illegal state of (None, is_paused=true).
#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackStatus {
    Stopped,
    Playing {
        track: PlayRef,
        position_ms: u64,
        duration_ms: u64,
    },
    Paused {
        track: PlayRef,
        position_ms: u64,
        duration_ms: u64,
    },
}

impl PlaybackStatus {
    /// What is shown, if anything: a track, or a recording held as a listen.
    pub fn track(&self) -> Option<&PlayRef> {
        match self {
            PlaybackStatus::Stopped => None,
            PlaybackStatus::Playing { track, .. } | PlaybackStatus::Paused { track, .. } => {
                Some(track)
            }
        }
    }
}

/// State reducer over PlaybackEvents.
///
/// NOT a poller — call `apply` each time an event arrives from the subscriber
/// thread. Returns true if the change warrants a redraw.
pub struct NowPlaying {
    pub status: PlaybackStatus,
    pub queue_length: usize,
    pub title: Option<String>,
    pub artist: Option<String>,
    /// The deck shown; events for other decks are ignored.
    deck: Deck,
}

impl Default for NowPlaying {
    fn default() -> Self {
        Self::new()
    }
}

impl NowPlaying {
    pub fn new() -> Self {
        Self {
            status: PlaybackStatus::Stopped,
            queue_length: 0,
            title: None,
            artist: None,
            deck: Deck::A,
        }
    }

    /// The deck shown: the one source for which deck the TUI follows.
    pub fn deck(&self) -> Deck {
        self.deck
    }

    pub fn set_track_metadata(&mut self, title: Option<String>, artist: Option<String>) {
        self.title = title;
        self.artist = artist;
    }

    /// Take the state from what the node says it is (`GetTransport`): the
    /// source of truth when the audible track changes without a `TrackStarted`
    /// (a preview starting or ending, ADR-031). Returns `true`: redraw.
    pub fn apply_transport(&mut self, status: &TransportStatus) -> bool {
        self.status = match status {
            TransportStatus::Idle => PlaybackStatus::Stopped,
            TransportStatus::Loaded {
                transport,
                now,
                position_ms,
                duration_ms,
                ..
            } => {
                let track = now.clone();
                let position_ms = position_ms.map_or(0, PositionMs::as_millis);
                let duration_ms = duration_ms.map_or(0, PositionMs::as_millis);
                match transport {
                    Transport::Playing => PlaybackStatus::Playing {
                        track,
                        position_ms,
                        duration_ms,
                    },
                    Transport::Paused => PlaybackStatus::Paused {
                        track,
                        position_ms,
                        duration_ms,
                    },
                }
            }
        };
        true
    }

    /// Whether an event names a track other than the one shown. Such an
    /// event is about something that is not audible (the held track while a
    /// preview plays), so it must not change what is shown.
    fn names_other_track(&self, item: &PlayRef) -> bool {
        self.status.track().is_some_and(|shown| shown != item)
    }

    /// [`Self::names_other_track`] for an event that names a track by its
    /// hash: a hash that is not a full one is no track playback plays.
    fn names_other_hash(&self, hash: &ContentHash) -> bool {
        match played(hash) {
            Some(item) => self.names_other_track(&item),
            None => self.status.track().is_some(),
        }
    }

    /// Whether the event is about the deck shown: deckless (node-scoped) events
    /// are about every deck. Events for another deck must not change what is shown.
    pub fn shows(&self, event: &PlaybackEvent) -> bool {
        event.deck().is_none_or(|deck| deck == self.deck)
    }

    /// Apply a playback event, returning `true` if a redraw is warranted.
    pub fn apply(&mut self, event: &PlaybackEvent) -> bool {
        if !self.shows(event) {
            return false;
        }
        match event {
            PlaybackEvent::TrackEnded { hash, .. } | PlaybackEvent::TrackStopped { hash, .. }
                if self.names_other_hash(hash) =>
            {
                false
            }
            PlaybackEvent::TrackPaused { hash, .. }
            | PlaybackEvent::TrackResumed { hash, .. }
            | PlaybackEvent::PositionUpdate { hash, .. }
                if self.names_other_track(hash) =>
            {
                false
            }
            PlaybackEvent::TrackStarted { hash, .. } => {
                let Some(track) = played(hash) else {
                    return false;
                };
                self.status = PlaybackStatus::Playing {
                    track,
                    position_ms: 0,
                    duration_ms: 0,
                };
                true
            }
            PlaybackEvent::TrackEnded { .. } | PlaybackEvent::TrackStopped { .. } => {
                self.status = PlaybackStatus::Stopped;
                self.title = None;
                self.artist = None;
                true
            }
            PlaybackEvent::TrackPaused { .. } => {
                if let PlaybackStatus::Playing {
                    track,
                    position_ms,
                    duration_ms,
                } = self.status.clone()
                {
                    self.status = PlaybackStatus::Paused {
                        track,
                        position_ms,
                        duration_ms,
                    };
                }
                true
            }
            PlaybackEvent::TrackResumed { .. } => {
                if let PlaybackStatus::Paused {
                    track,
                    position_ms,
                    duration_ms,
                } = self.status.clone()
                {
                    self.status = PlaybackStatus::Playing {
                        track,
                        position_ms,
                        duration_ms,
                    };
                }
                true
            }
            PlaybackEvent::PositionUpdate {
                position_ms,
                duration_ms,
                ..
            } => {
                match &mut self.status {
                    PlaybackStatus::Playing {
                        position_ms: p,
                        duration_ms: d,
                        ..
                    }
                    | PlaybackStatus::Paused {
                        position_ms: p,
                        duration_ms: d,
                        ..
                    } => {
                        *p = *position_ms;
                        *d = *duration_ms;
                    }
                    PlaybackStatus::Stopped => {}
                }
                // No redraw needed on every position tick — avoids excessive rendering.
                false
            }
            PlaybackEvent::QueueChanged { length } => {
                self.queue_length = *length;
                true
            }
            PlaybackEvent::SessionStarted { .. }
            | PlaybackEvent::SessionEnded { .. }
            | PlaybackEvent::OutputChanged { .. }
            | PlaybackEvent::MuteChanged { .. }
            | PlaybackEvent::Unknown => false,
            // The audible track changes without a TrackStarted: the caller
            // re-reads the transport (`apply_transport`), which says what is
            // audible and whether it plays, as these events do not.
            PlaybackEvent::PreviewStarted { .. } | PlaybackEvent::PreviewEnded { .. } => false,
        }
    }

    /// Progress as a fraction in [0.0, 1.0], safe against division by zero.
    #[allow(dead_code)]
    pub fn progress_ratio(&self) -> f64 {
        let (position_ms, duration_ms) = match &self.status {
            PlaybackStatus::Playing {
                position_ms,
                duration_ms,
                ..
            }
            | PlaybackStatus::Paused {
                position_ms,
                duration_ms,
                ..
            } => (*position_ms, *duration_ms),
            PlaybackStatus::Stopped => return 0.0,
        };
        if duration_ms == 0 {
            return 0.0;
        }
        (position_ms as f64 / duration_ms as f64).clamp(0.0, 1.0)
    }
}

/// The track a play event's hash names: playback plays full hashes only.
fn played(hash: &ContentHash) -> Option<PlayRef> {
    mdma_client::CanonicalHash::try_from(hash.clone())
        .ok()
        .map(PlayRef::Track)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A full hash made of `s`, so that it is a track playback can play.
    fn make_hash(s: &str) -> ContentHash {
        let hex: String = s
            .bytes()
            .map(|b| format!("{:02x}", b))
            .collect::<String>()
            .chars()
            .cycle()
            .take(64)
            .collect();
        ContentHash::new(format!("sha256:{hex}"))
    }

    /// [`make_hash`] as what is audible.
    fn make_item(s: &str) -> PlayRef {
        played(&make_hash(s)).unwrap()
    }

    #[test]
    fn track_started_sets_playing() {
        let mut np = NowPlaying::new();
        let hash = make_hash("sha256:abc");
        let redraw = np.apply(&PlaybackEvent::TrackStarted {
            hash: hash.clone(),
            deck: Deck::A,
        });
        assert_eq!(
            np.status,
            PlaybackStatus::Playing {
                track: played(&hash).unwrap(),
                position_ms: 0,
                duration_ms: 0,
            }
        );
        assert!(redraw);
    }

    #[test]
    fn track_ended_sets_stopped() {
        let mut np = NowPlaying::new();
        let hash = make_hash("sha256:abc");
        np.apply(&PlaybackEvent::TrackStarted {
            hash: hash.clone(),
            deck: Deck::A,
        });
        let redraw = np.apply(&PlaybackEvent::TrackEnded {
            hash,
            deck: Deck::A,
        });
        assert_eq!(np.status, PlaybackStatus::Stopped);
        assert!(redraw);
    }

    #[test]
    fn track_stopped_sets_stopped() {
        let mut np = NowPlaying::new();
        let hash = make_hash("sha256:abc");
        np.apply(&PlaybackEvent::TrackStarted {
            hash: hash.clone(),
            deck: Deck::A,
        });
        let redraw = np.apply(&PlaybackEvent::TrackStopped {
            hash,
            deck: Deck::A,
        });
        assert_eq!(np.status, PlaybackStatus::Stopped);
        assert!(redraw);
    }

    #[test]
    fn paused_transitions_to_paused() {
        let mut np = NowPlaying::new();
        let hash = make_hash("sha256:abc");
        np.apply(&PlaybackEvent::TrackStarted {
            hash: hash.clone(),
            deck: Deck::A,
        });
        let redraw = np.apply(&PlaybackEvent::TrackPaused {
            hash: played(&hash).unwrap(),
            deck: Deck::A,
        });
        assert!(
            matches!(&np.status, PlaybackStatus::Paused { track, .. } if *track == played(&hash).unwrap())
        );
        assert!(redraw);
    }

    #[test]
    fn resumed_transitions_to_playing() {
        let mut np = NowPlaying::new();
        let hash = make_hash("sha256:abc");
        np.apply(&PlaybackEvent::TrackStarted {
            hash: hash.clone(),
            deck: Deck::A,
        });
        np.apply(&PlaybackEvent::TrackPaused {
            hash: played(&hash).unwrap(),
            deck: Deck::A,
        });
        let redraw = np.apply(&PlaybackEvent::TrackResumed {
            hash: played(&hash).unwrap(),
            deck: Deck::A,
        });
        assert!(
            matches!(&np.status, PlaybackStatus::Playing { track, .. } if *track == played(&hash).unwrap())
        );
        assert!(redraw);
    }

    #[test]
    fn position_update_returns_false() {
        let mut np = NowPlaying::new();
        let hash = make_hash("sha256:abc");
        np.apply(&PlaybackEvent::TrackStarted {
            hash: hash.clone(),
            deck: Deck::A,
        });
        let redraw = np.apply(&PlaybackEvent::PositionUpdate {
            hash: played(&hash).unwrap(),
            position_ms: 5000,
            duration_ms: 200_000,
            deck: Deck::A,
        });
        assert!(matches!(
            &np.status,
            PlaybackStatus::Playing {
                position_ms: 5000,
                duration_ms: 200_000,
                ..
            }
        ));
        assert!(!redraw);
    }

    #[test]
    fn events_about_another_track_do_not_change_what_is_shown() {
        let mut np = NowPlaying::new();
        let shown = make_hash("sha256:preview");
        let held = make_hash("sha256:held");
        let deck = Deck::A;
        np.apply(&PlaybackEvent::TrackStarted {
            hash: shown.clone(),
            deck,
        });

        for event in [
            PlaybackEvent::TrackPaused {
                hash: played(&held).unwrap(),
                deck,
            },
            PlaybackEvent::TrackResumed {
                hash: played(&held).unwrap(),
                deck,
            },
            PlaybackEvent::TrackStopped {
                hash: held.clone(),
                deck,
            },
            PlaybackEvent::TrackEnded {
                hash: held.clone(),
                deck,
            },
        ] {
            assert!(!np.apply(&event));
        }
        np.apply(&PlaybackEvent::PositionUpdate {
            hash: played(&held).unwrap(),
            position_ms: 9,
            duration_ms: 99,
            deck,
        });

        assert_eq!(
            np.status,
            PlaybackStatus::Playing {
                track: played(&shown).unwrap(),
                position_ms: 0,
                duration_ms: 0
            }
        );
    }

    #[test]
    fn the_shown_deck_is_what_events_are_matched_against() {
        let np = NowPlaying::new();
        let event = |deck| PlaybackEvent::TrackPaused {
            hash: make_item("sha256:abc"),
            deck,
        };
        assert!(np.shows(&event(np.deck())));
        assert!(Deck::ALL
            .into_iter()
            .filter(|d| *d != np.deck())
            .all(|d| !np.shows(&event(d))));
    }

    #[test]
    fn events_for_another_deck_are_ignored() {
        let mut np = NowPlaying::new();
        let mine = make_hash("sha256:mine");
        let other = make_hash("sha256:other");
        np.apply(&PlaybackEvent::TrackStarted {
            hash: mine.clone(),
            deck: Deck::A,
        });
        np.set_track_metadata(Some("Mine".into()), None);
        let shown = np.status.clone();

        for event in [
            PlaybackEvent::TrackStarted {
                hash: other.clone(),
                deck: Deck::B,
            },
            PlaybackEvent::TrackPaused {
                hash: played(&other).unwrap(),
                deck: Deck::B,
            },
            PlaybackEvent::TrackStopped {
                hash: mine.clone(),
                deck: Deck::B,
            },
            PlaybackEvent::TrackEnded {
                hash: mine.clone(),
                deck: Deck::B,
            },
            PlaybackEvent::PositionUpdate {
                hash: played(&mine).unwrap(),
                position_ms: 9,
                duration_ms: 99,
                deck: Deck::B,
            },
        ] {
            assert!(!np.shows(&event));
            assert!(!np.apply(&event), "{event:?}");
            assert_eq!(np.status, shown, "{event:?}");
        }
        assert_eq!(np.title.as_deref(), Some("Mine"));
        assert!(np.shows(&PlaybackEvent::QueueChanged { length: 1 }));
    }

    #[test]
    fn the_transport_the_node_reports_is_what_is_shown() {
        let mut np = NowPlaying::new();
        let loaded = |transport| TransportStatus::Loaded {
            transport,
            now: make_item("sha256:abc"),
            position_ms: Some(PositionMs::new(1_500)),
            duration_ms: None,
            preview: None,
        };

        assert!(np.apply_transport(&loaded(Transport::Paused)));
        assert_eq!(
            np.status,
            PlaybackStatus::Paused {
                track: make_item("sha256:abc"),
                position_ms: 1_500,
                duration_ms: 0
            }
        );
        np.apply_transport(&loaded(Transport::Playing));
        assert!(matches!(np.status, PlaybackStatus::Playing { .. }));
        np.apply_transport(&TransportStatus::Idle);
        assert_eq!(np.status, PlaybackStatus::Stopped);
    }

    #[test]
    fn set_track_metadata_stores_fields() {
        let mut np = NowPlaying::new();
        np.set_track_metadata(Some("Init".into()), Some("Carbon Based Lifeforms".into()));
        assert_eq!(np.title.as_deref(), Some("Init"));
        assert_eq!(np.artist.as_deref(), Some("Carbon Based Lifeforms"));
    }

    #[test]
    fn track_ended_clears_metadata() {
        let mut np = NowPlaying::new();
        let hash = make_hash("sha256:abc");
        np.set_track_metadata(Some("Init".into()), Some("CBL".into()));
        np.apply(&PlaybackEvent::TrackEnded {
            hash,
            deck: Deck::A,
        });
        assert!(np.title.is_none());
        assert!(np.artist.is_none());
    }

    #[test]
    fn track_stopped_clears_metadata() {
        let mut np = NowPlaying::new();
        let hash = make_hash("sha256:abc");
        np.set_track_metadata(Some("Init".into()), Some("CBL".into()));
        np.apply(&PlaybackEvent::TrackStopped {
            hash,
            deck: Deck::A,
        });
        assert!(np.title.is_none());
        assert!(np.artist.is_none());
    }

    #[test]
    fn progress_ratio_zero_when_stopped() {
        let np = NowPlaying::new();
        assert_eq!(np.progress_ratio(), 0.0);
    }

    #[test]
    fn progress_ratio_zero_when_no_duration() {
        let mut np = NowPlaying::new();
        let hash = make_hash("sha256:abc");
        np.apply(&PlaybackEvent::TrackStarted {
            hash,
            deck: Deck::A,
        });
        assert_eq!(np.progress_ratio(), 0.0);
    }

    #[test]
    fn progress_ratio_midpoint() {
        let mut np = NowPlaying::new();
        let hash = make_hash("sha256:abc");
        np.apply(&PlaybackEvent::TrackStarted {
            hash: hash.clone(),
            deck: Deck::A,
        });
        np.apply(&PlaybackEvent::PositionUpdate {
            hash: played(&hash).unwrap(),
            position_ms: 100,
            duration_ms: 200,
            deck: Deck::A,
        });
        assert!((np.progress_ratio() - 0.5).abs() < f64::EPSILON);
    }

    /// A recording held as a listen is shown from the transport, and its
    /// position updates move it; events about the held track do not.
    #[test]
    fn a_recording_the_node_reports_is_shown_and_follows_its_own_events() {
        let mut np = NowPlaying::new();
        let recording = PlayRef::Recording("1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap());
        np.apply_transport(&TransportStatus::Loaded {
            transport: Transport::Playing,
            now: recording.clone(),
            position_ms: Some(PositionMs::new(61_000)),
            duration_ms: Some(PositionMs::new(3_600_000)),
            preview: None,
        });
        assert!(!np.apply(&PlaybackEvent::TrackPaused {
            hash: make_item("sha256:held"),
            deck: Deck::A,
        }));
        np.apply(&PlaybackEvent::PositionUpdate {
            hash: recording.clone(),
            position_ms: 62_000,
            duration_ms: 3_600_000,
            deck: Deck::A,
        });
        assert_eq!(
            np.status,
            PlaybackStatus::Playing {
                track: recording,
                position_ms: 62_000,
                duration_ms: 3_600_000,
            }
        );
    }
}
