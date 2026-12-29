use event_protocol::PlaybackEvent;
use media_protocol::{CanonicalHash, Click, PlayRef, RecordingId, Transport, UpNext};
use music_facts::{MusicValue, StartReason, StopReason};
use playback_primitives::{Deck, PositionMs, SessionId, SourceName};

// Playback state and play facts hold only canonical hashes (ADR-026); events
// carry the wire `ContentHash`, converted from them at the point of emission.
// The one exception is the item a preview holds, a `PlayRef`: a recording is
// heard only as a held listen (ADR-065), so it can never be queued, held to go
// back to, or written as a play.

/// Why a transition did not happen. The caller answers the command with the
/// message; nothing else has happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A preview runs: `skip` and `play_queue` wait for Back (ADR-031).
    Previewing,
    /// The source did not say where the audible track is, so a preview could
    /// not hold it.
    PositionUnknown,
    /// `play_queue` with nothing queued.
    QueueEmpty,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Refusal::Previewing => "Previewing: go back first",
            Refusal::PositionUnknown => {
                "Cannot preview: the source does not say where the playing track is"
            }
            Refusal::QueueEmpty => "Queue is empty",
        })
    }
}

/// What the source said about its audible track: which, and where in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Observed {
    pub hash: CanonicalHash,
    pub at: PositionMs,
}

/// What a preview goes back to: a track, or nothing. It cannot hold a
/// preview, so a preview of a preview is not a state that can be built.
#[derive(Debug, Clone, PartialEq)]
pub enum BackTo {
    /// The preview started over nothing; going back stops.
    Nothing,
    /// The track that was audible: where it was and whether it played.
    Track {
        hash: CanonicalHash,
        at: PositionMs,
        transport: Transport,
    },
}

impl BackTo {
    pub fn hash(&self) -> Option<&CanonicalHash> {
        match self {
            BackTo::Nothing => None,
            BackTo::Track { hash, .. } => Some(hash),
        }
    }

    fn into_hash(self) -> Option<CanonicalHash> {
        match self {
            BackTo::Nothing => None,
            BackTo::Track { hash, .. } => Some(hash),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackState {
    Idle,
    Playing {
        hash: CanonicalHash,
    },
    Paused {
        hash: CanonicalHash,
    },
    /// `item` is audible as a preview over what `back_to` holds: a track, or a
    /// recording played as a held listen (ADR-065).
    Previewing {
        item: PlayRef,
        transport: Transport,
        back_to: BackTo,
    },
}

/// What a [`PlaybackEffect::LoadAt`] starts: a track, with the click it ticks
/// along, or a recording. A recording has no grid, so a click on one cannot be
/// built.
#[derive(Debug, Clone, PartialEq)]
pub enum LoadItem {
    Track {
        hash: CanonicalHash,
        /// `None` clears any earlier click.
        click: Option<Click>,
    },
    Recording(RecordingId),
}

impl LoadItem {
    /// `hash` with no click.
    pub fn track(hash: CanonicalHash) -> Self {
        LoadItem::Track { hash, click: None }
    }

    /// What is audible once it is loaded.
    pub fn play_ref(&self) -> PlayRef {
        match self {
            LoadItem::Track { hash, .. } => PlayRef::Track(hash.clone()),
            LoadItem::Recording(id) => PlayRef::Recording(*id),
        }
    }
}

impl PlaybackState {
    /// `hash` as the audible track with `transport`.
    fn track(hash: CanonicalHash, transport: Transport) -> Self {
        match transport {
            Transport::Playing => PlaybackState::Playing { hash },
            Transport::Paused => PlaybackState::Paused { hash },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackEffect {
    StopEngine,
    PauseEngine,
    PlayEngine,
    LoadAndPlay {
        hash: CanonicalHash,
        source: SourceName,
    },
    /// Start `item` at `at`, then play it if `then` says so: load, seek, play.
    /// The one way to start anything but a queued track at its start.
    LoadAt {
        item: LoadItem,
        at: PositionMs,
        then: Transport,
    },
    EmitEvent(PlaybackEvent),
    WriteFact {
        hash: CanonicalHash,
        value: MusicValue,
    },
}

pub struct PlaybackStateMachine {
    state: PlaybackState,
    session_id: Option<SessionId>,
    /// The deck this machine plays on: stamped on every deck-scoped event it emits.
    deck: Deck,
}

impl PlaybackStateMachine {
    /// A machine for deck A, the only deck played today.
    pub fn new() -> Self {
        Self::on_deck(Deck::A)
    }

    /// A machine whose events name `deck`.
    pub fn on_deck(deck: Deck) -> Self {
        Self {
            state: PlaybackState::Idle,
            session_id: None,
            deck,
        }
    }

    /// The deck this machine's events name.
    pub fn deck(&self) -> Deck {
        self.deck
    }

    pub fn state(&self) -> &PlaybackState {
        &self.state
    }

    /// What is audible: the preview while one runs.
    pub fn audible(&self) -> Option<PlayRef> {
        match &self.state {
            PlaybackState::Idle => None,
            PlaybackState::Playing { hash } | PlaybackState::Paused { hash } => {
                Some(PlayRef::Track(hash.clone()))
            }
            PlaybackState::Previewing { item, .. } => Some(item.clone()),
        }
    }

    /// Returns the current session ID, if a session is active.
    pub fn session_id(&self) -> Option<&SessionId> {
        self.session_id.as_ref()
    }

    #[allow(dead_code)]
    pub fn is_playing(&self) -> bool {
        matches!(self.state, PlaybackState::Playing { .. })
    }

    /// Start a new session if one is not already active.
    /// Returns a `SessionStarted` effect if a new session was created.
    fn maybe_start_session(&mut self, effects: &mut Vec<PlaybackEffect>) {
        if self.session_id.is_none() {
            let id = SessionId::now();
            self.session_id = Some(id.clone());
            effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::SessionStarted {
                id,
            }));
        }
    }

    /// End the active session if one exists.
    /// Returns a `SessionEnded` effect if a session was active.
    fn maybe_end_session(&mut self, effects: &mut Vec<PlaybackEffect>) {
        if let Some(id) = self.session_id.take() {
            effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::SessionEnded {
                id,
            }));
        }
    }

    /// Start playing a track popped from the queue. If a track is currently
    /// Playing or Paused, its stop is recorded and the new load cuts it off.
    ///
    /// `next` is the queue front. Refused while previewing (whatever the queue
    /// holds) and when there is none.
    pub fn play_queue(
        &mut self,
        next: Option<(CanonicalHash, SourceName)>,
    ) -> Result<Vec<PlaybackEffect>, Refusal> {
        let stopped = match self.state.clone() {
            PlaybackState::Previewing { .. } => return Err(Refusal::Previewing),
            PlaybackState::Playing { hash } | PlaybackState::Paused { hash } => Some(hash),
            PlaybackState::Idle => None,
        };
        let (hash, source) = next.ok_or(Refusal::QueueEmpty)?;
        let mut effects = Vec::new();
        self.cut_to(stopped, hash, source, &mut effects);
        Ok(effects)
    }

    /// Play `next` now, whatever is going on (a deliberate Play now): it cannot
    /// be refused. A preview ends without going back (`resumed: None`, the held
    /// track is never reloaded) and the track it held is stopped; a playing or
    /// paused track is stopped; idle starts a session. With `UpNext::Replace` the
    /// play session that was active ends and a new one starts, in this one call.
    pub fn play_now(
        &mut self,
        next: (CanonicalHash, SourceName),
        up_next: UpNext,
    ) -> Vec<PlaybackEffect> {
        let mut effects = Vec::new();
        let stopped = match self.state.clone() {
            PlaybackState::Idle => None,
            PlaybackState::Playing { hash } | PlaybackState::Paused { hash } => Some(hash),
            PlaybackState::Previewing { item, back_to, .. } => {
                effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::PreviewEnded {
                    hash: item,
                    resumed: None,
                    deck: self.deck,
                }));
                back_to.into_hash()
            }
        };
        let (hash, source) = next;
        if up_next == UpNext::Replace {
            self.cut_to_new_session(stopped, hash, source, &mut effects);
        } else {
            self.cut_to(stopped, hash, source, &mut effects);
        }
        effects
    }

    /// Like [`Self::cut_to`], but the session that was active ends first: the stop of the
    /// old track belongs to it, the start of the new one to the next.
    fn cut_to_new_session(
        &mut self,
        stopped: Option<CanonicalHash>,
        hash: CanonicalHash,
        source: SourceName,
        effects: &mut Vec<PlaybackEffect>,
    ) {
        self.record_stop(stopped, effects);
        self.maybe_end_session(effects);
        self.start(hash, source, effects);
    }

    /// Record the stop of `stopped`, then start `hash` from the queue: Playing,
    /// a session if there is none, load and the start's fact and event.
    fn cut_to(
        &mut self,
        stopped: Option<CanonicalHash>,
        hash: CanonicalHash,
        source: SourceName,
        effects: &mut Vec<PlaybackEffect>,
    ) {
        self.record_stop(stopped, effects);
        self.start(hash, source, effects);
    }

    fn record_stop(&self, stopped: Option<CanonicalHash>, effects: &mut Vec<PlaybackEffect>) {
        if let Some(h) = stopped {
            // No StopEngine: LoadAndPlay below cuts immediately, and an
            // explicit stop would discard the preloaded next track.
            effects.push(PlaybackEffect::WriteFact {
                hash: h.clone(),
                value: MusicValue::TrackStopped(StopReason::OnRequest),
            });
            effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::TrackStopped {
                hash: h.into(),
                deck: self.deck,
            }));
        }
    }

    fn start(
        &mut self,
        hash: CanonicalHash,
        source: SourceName,
        effects: &mut Vec<PlaybackEffect>,
    ) {
        self.state = PlaybackState::Playing { hash: hash.clone() };
        self.maybe_start_session(effects);

        effects.push(PlaybackEffect::LoadAndPlay {
            hash: hash.clone(),
            source,
        });
        effects.push(PlaybackEffect::WriteFact {
            hash: hash.clone(),
            value: MusicValue::TrackStarted(StartReason::ByQueue),
        });
        effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::TrackStarted {
            hash: hash.into(),
            deck: self.deck,
        }));
    }

    /// Stop everything explicitly (user request). While previewing that drops
    /// the hold: the held track's play is what ends, the preview was never one.
    pub fn stop(&mut self) -> Vec<PlaybackEffect> {
        let (played, preview) = match std::mem::replace(&mut self.state, PlaybackState::Idle) {
            PlaybackState::Idle => return vec![],
            PlaybackState::Playing { hash } | PlaybackState::Paused { hash } => (Some(hash), None),
            PlaybackState::Previewing { item, back_to, .. } => (back_to.into_hash(), Some(item)),
        };
        let mut effects = vec![PlaybackEffect::StopEngine];
        if let Some(hash) = played {
            effects.push(PlaybackEffect::WriteFact {
                hash: hash.clone(),
                value: MusicValue::TrackStopped(StopReason::OnRequest),
            });
            effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::TrackStopped {
                hash: hash.into(),
                deck: self.deck,
            }));
        }
        if let Some(item) = preview {
            effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::PreviewEnded {
                hash: item,
                resumed: None,
                deck: self.deck,
            }));
        }
        self.maybe_end_session(&mut effects);
        effects
    }

    /// Preview `item` over what is audible, without losing it. `observed` is
    /// what the source says about its audible track. A playing or paused
    /// track is held only if `observed` is about that very track, otherwise
    /// the preview is refused: going back would not know where to go. Idle
    /// and a running preview ignore it (nothing to hold, and a second preview
    /// replaces the first and keeps what the first held). A preview is not a
    /// play: no facts, no play events, no session.
    ///
    /// It starts `from` a position (`None`: the start): a load, a seek and
    /// then play, so no audio is heard from before `from`. That is the one way
    /// a preview starts, with or without a click (the editor's metronome: it
    /// rides a track's load and ticks along that grid while the preview plays).
    /// Going back reloads the held track with no click.
    ///
    /// A recording is previewed the same way (ADR-065): held, back at its end
    /// or on Back, and never a play.
    pub fn preview_at(
        &mut self,
        item: LoadItem,
        observed: Option<Observed>,
        from: Option<PositionMs>,
    ) -> Result<Vec<PlaybackEffect>, Refusal> {
        let hold = |held: CanonicalHash, transport| match &observed {
            Some(o) if o.hash == held => Ok(BackTo::Track {
                hash: held,
                at: o.at,
                transport,
            }),
            _ => Err(Refusal::PositionUnknown),
        };
        let back_to = match self.state.clone() {
            PlaybackState::Idle => BackTo::Nothing,
            PlaybackState::Playing { hash } => hold(hash, Transport::Playing)?,
            PlaybackState::Paused { hash } => hold(hash, Transport::Paused)?,
            PlaybackState::Previewing { back_to, .. } => back_to,
        };
        let held = back_to.hash().map(Into::into);
        let audible = item.play_ref();
        self.state = PlaybackState::Previewing {
            item: audible.clone(),
            transport: Transport::Playing,
            back_to,
        };
        let start = PlaybackEffect::LoadAt {
            item,
            at: from.unwrap_or(PositionMs::START),
            then: Transport::Playing,
        };
        Ok(vec![
            start,
            PlaybackEffect::EmitEvent(PlaybackEvent::PreviewStarted {
                hash: audible,
                back_to: held,
                deck: self.deck,
            }),
        ])
    }

    /// End the preview and restore what it held: the track at its position and
    /// transport, or a stop. Nothing happens when no preview runs.
    pub fn end_preview(&mut self) -> Vec<PlaybackEffect> {
        let PlaybackState::Previewing { item, back_to, .. } = self.state.clone() else {
            return vec![];
        };
        let (resumed, mut effects) = self.go_back(back_to);
        effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::PreviewEnded {
            hash: item,
            resumed,
            deck: self.deck,
        }));
        effects
    }

    /// The source refused to load `item`, previewed from `before`. A source
    /// refuses before it cuts anything (#294), so it plays on what it played:
    /// the held track, a preview this one was to replace, or nothing. The
    /// state goes back to `before`, and nothing is sent or announced (the
    /// refused preview never was). Nothing happens if playback has moved on
    /// from `item` in the meantime.
    pub fn preview_refused(&mut self, item: &PlayRef, before: PlaybackState) {
        if self.previews(item).is_some() {
            self.state = before;
        }
    }

    /// The preview of `item` failed other than by a refused load: a seek or
    /// play after the load went through, or no telling (a timeout, a garbled
    /// answer). Nothing is tried again. The source holds `item` as far as
    /// playback can tell, and a load leaves it paused, so the preview stands,
    /// paused, and is announced as such; Back goes back as ever. Nothing
    /// happens if playback has moved on from `item`.
    pub fn preview_failed(&mut self, item: &PlayRef) -> Vec<PlaybackEvent> {
        let Some(back_to) = self.previews(item) else {
            return vec![];
        };
        let held = back_to.hash().map(Into::into);
        self.state = PlaybackState::Previewing {
            item: item.clone(),
            transport: Transport::Paused,
            back_to,
        };
        vec![
            PlaybackEvent::PreviewStarted {
                hash: item.clone(),
                back_to: held,
                deck: self.deck,
            },
            PlaybackEvent::TrackPaused {
                hash: item.clone(),
                deck: self.deck,
            },
        ]
    }

    /// What the preview holds, if `item` is what it previews.
    fn previews(&self, item: &PlayRef) -> Option<BackTo> {
        match &self.state {
            PlaybackState::Previewing {
                item: audible,
                back_to,
                ..
            } if audible == item => Some(back_to.clone()),
            _ => None,
        }
    }

    /// Restore what a preview held: the track at its position and transport,
    /// or a stop. Returns what is audible afterwards with the effects.
    fn go_back(
        &mut self,
        back_to: BackTo,
    ) -> (Option<media_protocol::ContentHash>, Vec<PlaybackEffect>) {
        match back_to {
            BackTo::Nothing => {
                self.state = PlaybackState::Idle;
                (None, vec![PlaybackEffect::StopEngine])
            }
            BackTo::Track {
                hash: held,
                at,
                transport,
            } => {
                self.state = PlaybackState::track(held.clone(), transport);
                (
                    Some(held.clone().into()),
                    vec![PlaybackEffect::LoadAt {
                        item: LoadItem::track(held),
                        at,
                        then: transport,
                    }],
                )
            }
        }
    }

    /// Called when the engine reports the preview played to its end: playback
    /// goes back by itself.
    ///
    /// `finished` is what the caller observed as finished. If the preview
    /// moved on in the meantime (replaced, ended), this is a no-op.
    pub fn preview_finished(&mut self, finished: &PlayRef) -> Vec<PlaybackEffect> {
        match &self.state {
            PlaybackState::Previewing { item, .. } if item == finished => self.end_preview(),
            _ => vec![],
        }
    }

    /// Skip the current track and optionally start the next. Refused while
    /// previewing.
    pub fn skip(
        &mut self,
        next: Option<(CanonicalHash, SourceName)>,
    ) -> Result<Vec<PlaybackEffect>, Refusal> {
        let mut effects = Vec::new();

        match self.state.clone() {
            PlaybackState::Previewing { .. } => return Err(Refusal::Previewing),
            PlaybackState::Playing { hash: h } | PlaybackState::Paused { hash: h } => {
                // With a next track, LoadAndPlay cuts immediately and StopEngine
                // would discard the preload; only stop when nothing follows.
                if next.is_none() {
                    effects.push(PlaybackEffect::StopEngine);
                }
                effects.push(PlaybackEffect::WriteFact {
                    hash: h.clone(),
                    value: MusicValue::TrackStopped(StopReason::OnSkip),
                });
                effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::TrackStopped {
                    hash: h.into(),
                    deck: self.deck,
                }));

                match next {
                    Some((next_hash, next_source)) => {
                        self.state = PlaybackState::Playing {
                            hash: next_hash.clone(),
                        };
                        // Session continues — Playing -> Playing, no new session start.
                        effects.push(PlaybackEffect::LoadAndPlay {
                            hash: next_hash.clone(),
                            source: next_source,
                        });
                        effects.push(PlaybackEffect::WriteFact {
                            hash: next_hash.clone(),
                            value: MusicValue::TrackStarted(StartReason::ByQueue),
                        });
                        effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::TrackStarted {
                            hash: next_hash.into(),
                            deck: self.deck,
                        }));
                    }
                    None => {
                        self.state = PlaybackState::Idle;
                        self.maybe_end_session(&mut effects);
                    }
                }
            }
            PlaybackState::Idle => {
                if let Some((next_hash, next_source)) = next {
                    self.state = PlaybackState::Playing {
                        hash: next_hash.clone(),
                    };
                    self.maybe_start_session(&mut effects);
                    effects.push(PlaybackEffect::LoadAndPlay {
                        hash: next_hash.clone(),
                        source: next_source,
                    });
                    effects.push(PlaybackEffect::WriteFact {
                        hash: next_hash.clone(),
                        value: MusicValue::TrackStarted(StartReason::ByQueue),
                    });
                    effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::TrackStarted {
                        hash: next_hash.into(),
                        deck: self.deck,
                    }));
                }
                // Idle + None => no-op
            }
        }

        Ok(effects)
    }

    /// Pause a playing track, or the preview.
    pub fn pause(&mut self) -> Vec<PlaybackEffect> {
        match self.state.clone() {
            PlaybackState::Playing { hash } => {
                self.state = PlaybackState::Paused { hash: hash.clone() };
                vec![
                    PlaybackEffect::PauseEngine,
                    PlaybackEffect::EmitEvent(PlaybackEvent::TrackPaused {
                        hash: hash.into(),
                        deck: self.deck,
                    }),
                ]
            }
            PlaybackState::Previewing {
                item,
                transport: Transport::Playing,
                back_to,
            } => {
                self.state = PlaybackState::Previewing {
                    item: item.clone(),
                    transport: Transport::Paused,
                    back_to,
                };
                vec![
                    PlaybackEffect::PauseEngine,
                    PlaybackEffect::EmitEvent(PlaybackEvent::TrackPaused {
                        hash: item,
                        deck: self.deck,
                    }),
                ]
            }
            PlaybackState::Paused { .. }
            | PlaybackState::Previewing { .. }
            | PlaybackState::Idle => vec![],
        }
    }

    /// Resume a paused track, or the preview.
    pub fn resume(&mut self) -> Vec<PlaybackEffect> {
        match self.state.clone() {
            PlaybackState::Paused { hash } => {
                self.state = PlaybackState::Playing { hash: hash.clone() };
                vec![
                    PlaybackEffect::PlayEngine,
                    PlaybackEffect::EmitEvent(PlaybackEvent::TrackResumed {
                        hash: hash.into(),
                        deck: self.deck,
                    }),
                ]
            }
            PlaybackState::Previewing {
                item,
                transport: Transport::Paused,
                back_to,
            } => {
                self.state = PlaybackState::Previewing {
                    item: item.clone(),
                    transport: Transport::Playing,
                    back_to,
                };
                vec![
                    PlaybackEffect::PlayEngine,
                    PlaybackEffect::EmitEvent(PlaybackEvent::TrackResumed {
                        hash: item,
                        deck: self.deck,
                    }),
                ]
            }
            PlaybackState::Playing { .. }
            | PlaybackState::Previewing { .. }
            | PlaybackState::Idle => vec![],
        }
    }

    /// The source refused to play what [`Self::resume`] resumed, `item`: it
    /// is paused as before. Nothing is announced, since the resume never was.
    /// Nothing happens if playback has moved on from `item`.
    pub fn resume_refused(&mut self, item: &PlayRef) {
        match &mut self.state {
            PlaybackState::Playing { hash } if PlayRef::Track(hash.clone()) == *item => {
                self.state = PlaybackState::Paused { hash: hash.clone() };
            }
            PlaybackState::Previewing {
                item: audible,
                transport,
                ..
            } if audible == item => *transport = Transport::Paused,
            _ => {}
        }
    }

    /// The source lost `hash`, which it held (it restarted, #310): load it
    /// again at `at`, paused. Paused is playback's state from now on, and a
    /// playing track is announced as paused. Nothing happens unless `hash` is
    /// the playing or paused track.
    pub fn reload_paused(&mut self, hash: &CanonicalHash, at: PositionMs) -> Vec<PlaybackEffect> {
        let was_playing = match &self.state {
            PlaybackState::Playing { hash: h } if h == hash => true,
            PlaybackState::Paused { hash: h } if h == hash => false,
            _ => return vec![],
        };
        self.state = PlaybackState::Paused { hash: hash.clone() };
        let mut effects = vec![PlaybackEffect::LoadAt {
            item: LoadItem::track(hash.clone()),
            at,
            then: Transport::Paused,
        }];
        if was_playing {
            effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::TrackPaused {
                hash: hash.clone().into(),
                deck: self.deck,
            }));
        }
        effects
    }

    /// The source lost `hash` and did not take it back: playback is idle and
    /// announces the track's end and the session's. No stop fact is written:
    /// nobody asked for the stop, and the track did not end. Nothing is sent
    /// to the source, which holds nothing. Nothing happens unless `hash` is the
    /// playing or paused track.
    pub fn track_lost(&mut self, hash: &CanonicalHash) -> Vec<PlaybackEffect> {
        if !matches!(
            &self.state,
            PlaybackState::Playing { hash: h } | PlaybackState::Paused { hash: h } if h == hash
        ) {
            return vec![];
        }
        self.state = PlaybackState::Idle;
        let mut effects = vec![PlaybackEffect::EmitEvent(PlaybackEvent::TrackStopped {
            hash: hash.clone().into(),
            deck: self.deck,
        })];
        self.maybe_end_session(&mut effects);
        effects
    }

    /// Called when the engine switched to the preloaded next track on its own
    /// (gapless advance). Emits the same facts/events as `track_ended` with a
    /// next track, but no engine effect: the engine is already playing `next`.
    ///
    /// `from` is the track the caller observed as current. If the state moved
    /// on in the meantime (e.g. a skip), this is a no-op.
    pub fn track_advanced(
        &mut self,
        from: &CanonicalHash,
        next: CanonicalHash,
    ) -> Vec<PlaybackEffect> {
        let mut effects = Vec::new();

        if let PlaybackState::Playing { hash } = self.state.clone() {
            if hash != *from {
                return effects;
            }
            effects.push(PlaybackEffect::WriteFact {
                hash: hash.clone(),
                value: MusicValue::TrackStopped(StopReason::OnCompletion),
            });
            effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::TrackStopped {
                hash: hash.into(),
                deck: self.deck,
            }));
            self.state = PlaybackState::Playing { hash: next.clone() };
            // Session continues.
            effects.push(PlaybackEffect::WriteFact {
                hash: next.clone(),
                value: MusicValue::TrackStarted(StartReason::ByQueue),
            });
            effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::TrackStarted {
                hash: next.into(),
                deck: self.deck,
            }));
        }

        effects
    }

    /// Called when the engine reports a track has played to completion.
    ///
    /// `finished` is the track the caller observed as finished. If the state
    /// moved on in the meantime (e.g. a skip), this is a no-op.
    pub fn track_ended(
        &mut self,
        finished: &CanonicalHash,
        next: Option<(CanonicalHash, SourceName)>,
    ) -> Vec<PlaybackEffect> {
        let mut effects = Vec::new();

        match self.state.clone() {
            PlaybackState::Playing { hash } if hash == *finished => {
                effects.push(PlaybackEffect::WriteFact {
                    hash: hash.clone(),
                    value: MusicValue::TrackStopped(StopReason::OnCompletion),
                });
                effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::TrackStopped {
                    hash: hash.into(),
                    deck: self.deck,
                }));

                match next {
                    Some((next_hash, next_source)) => {
                        self.state = PlaybackState::Playing {
                            hash: next_hash.clone(),
                        };
                        // Session continues — auto-advance does not create a new session.
                        effects.push(PlaybackEffect::LoadAndPlay {
                            hash: next_hash.clone(),
                            source: next_source,
                        });
                        effects.push(PlaybackEffect::WriteFact {
                            hash: next_hash.clone(),
                            value: MusicValue::TrackStarted(StartReason::ByQueue),
                        });
                        effects.push(PlaybackEffect::EmitEvent(PlaybackEvent::TrackStarted {
                            hash: next_hash.into(),
                            deck: self.deck,
                        }));
                    }
                    None => {
                        self.state = PlaybackState::Idle;
                        self.maybe_end_session(&mut effects);
                    }
                }
            }
            // Stale observation, paused or idle: safe no-op.
            _ => {}
        }

        effects
    }
}

impl Default for PlaybackStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn hash_a() -> CanonicalHash {
        CanonicalHash::try_from(media_protocol::ContentHash::new(format!(
            "sha256:{}",
            "a".repeat(64)
        )))
        .unwrap()
    }

    fn hash_b() -> CanonicalHash {
        CanonicalHash::try_from(media_protocol::ContentHash::new(format!(
            "sha256:{}",
            "b".repeat(64)
        )))
        .unwrap()
    }

    fn hash_c() -> CanonicalHash {
        CanonicalHash::try_from(media_protocol::ContentHash::new(format!(
            "sha256:{}",
            "c".repeat(64)
        )))
        .unwrap()
    }

    fn queued(hash: CanonicalHash) -> Option<(CanonicalHash, SourceName)> {
        Some((hash, source_a()))
    }

    fn source_a() -> SourceName {
        SourceName::audio()
    }

    #[test]
    fn a_machine_on_deck_b_stamps_deck_b_on_every_deck_event() {
        let mut m = PlaybackStateMachine::on_deck(Deck::B);
        let mut effects = m.play_queue(queued(hash_a())).unwrap();
        effects.extend(m.pause());
        effects.extend(m.resume());
        effects.extend(m.skip(queued(hash_b())).unwrap());
        effects.extend(m.track_advanced(&hash_b(), hash_c()));
        effects.extend(
            m.preview_at(
                LoadItem::track(hash_a()),
                Some(Observed {
                    hash: hash_c(),
                    at: PositionMs::new(5),
                }),
                None,
            )
            .unwrap(),
        );
        effects.extend(m.end_preview());
        effects.extend(m.stop());
        let decks: Vec<Option<Deck>> = effects
            .iter()
            .filter_map(|e| match e {
                PlaybackEffect::EmitEvent(ev) => Some(ev.deck()),
                _ => None,
            })
            .collect();
        assert!(decks.contains(&None), "session events are deckless");
        assert!(
            decks.iter().flatten().count() >= 8,
            "deck events were emitted: {decks:?}"
        );
        assert!(decks.iter().flatten().all(|d| *d == Deck::B), "{decks:?}");
        assert_eq!(m.deck(), Deck::B);
    }

    #[test]
    fn a_default_machine_is_on_deck_a() {
        assert_eq!(PlaybackStateMachine::new().deck(), Deck::A);
    }

    fn source_b() -> SourceName {
        SourceName::audio()
    }

    // -------------------------------------------------------------------------
    // Initial state
    // -------------------------------------------------------------------------

    #[test]
    fn initial_state_is_idle() {
        let sm = PlaybackStateMachine::new();
        assert_eq!(sm.state(), &PlaybackState::Idle);
        assert_eq!(sm.audible(), None);
        assert!(!sm.is_playing());
        assert_eq!(sm.session_id(), None);
    }

    // -------------------------------------------------------------------------
    // play_queue transitions
    // -------------------------------------------------------------------------

    #[test]
    fn play_queue_from_idle_transitions_to_playing() {
        let mut sm = PlaybackStateMachine::new();
        let effects = sm.play_queue(queued(hash_a())).unwrap();

        assert!(matches!(sm.state(), PlaybackState::Playing { hash } if *hash == hash_a()));
        assert_eq!(sm.audible(), Some(PlayRef::Track(hash_a())));
        assert!(sm.is_playing());

        // No StopEngine since we were Idle.
        assert!(!effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::StopEngine)));
        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::LoadAndPlay { hash, .. } if *hash == hash_a())));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::WriteFact { hash, value: MusicValue::TrackStarted(StartReason::ByQueue) }
            if *hash == hash_a()
        )));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::EmitEvent(PlaybackEvent::TrackStarted { hash, .. })
            if *hash == hash_a()
        )));
    }

    #[test]
    fn play_queue_from_playing_records_stop_and_loads_new() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        let effects = sm.play_queue(queued(hash_b())).unwrap();

        assert!(matches!(sm.state(), PlaybackState::Playing { hash } if *hash == hash_b()));

        // No StopEngine: it would discard the preload; load cuts immediately.
        assert!(!effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::StopEngine)));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::WriteFact { hash, value: MusicValue::TrackStopped(StopReason::OnRequest) }
            if *hash == hash_a()
        )));
        // Then load the new one.
        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::LoadAndPlay { hash, .. } if *hash == hash_b())));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::WriteFact { hash, value: MusicValue::TrackStarted(StartReason::ByQueue) }
            if *hash == hash_b()
        )));
    }

    #[test]
    fn play_queue_from_paused_records_stop_and_loads_new() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm.pause();

        assert!(matches!(sm.state(), PlaybackState::Paused { .. }));

        let effects = sm.play_queue(queued(hash_b())).unwrap();

        assert!(matches!(sm.state(), PlaybackState::Playing { hash } if *hash == hash_b()));
        assert!(!effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::StopEngine)));
        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::LoadAndPlay { hash, .. } if *hash == hash_b())));
    }

    // -------------------------------------------------------------------------
    // play_now transitions
    // -------------------------------------------------------------------------

    fn stopped_by_request(hash: CanonicalHash) -> [PlaybackEffect; 2] {
        [
            PlaybackEffect::WriteFact {
                hash: hash.clone(),
                value: MusicValue::TrackStopped(StopReason::OnRequest),
            },
            PlaybackEffect::EmitEvent(PlaybackEvent::TrackStopped {
                hash: hash.into(),
                deck: Deck::A,
            }),
        ]
    }

    /// What starting `hash` from the queue does after the stop and the session.
    fn started_by_queue(hash: CanonicalHash, source: SourceName) -> [PlaybackEffect; 3] {
        [
            PlaybackEffect::LoadAndPlay {
                hash: hash.clone(),
                source,
            },
            PlaybackEffect::WriteFact {
                hash: hash.clone(),
                value: MusicValue::TrackStarted(StartReason::ByQueue),
            },
            PlaybackEffect::EmitEvent(PlaybackEvent::TrackStarted {
                hash: hash.into(),
                deck: Deck::A,
            }),
        ]
    }

    fn without_session_events(effects: Vec<PlaybackEffect>) -> Vec<PlaybackEffect> {
        effects
            .into_iter()
            .filter(|e| {
                !matches!(
                    e,
                    PlaybackEffect::EmitEvent(
                        PlaybackEvent::SessionStarted { .. } | PlaybackEvent::SessionEnded { .. }
                    )
                )
            })
            .collect()
    }

    fn has_session_started(effects: &[PlaybackEffect]) -> bool {
        effects.iter().any(|e| {
            matches!(
                e,
                PlaybackEffect::EmitEvent(PlaybackEvent::SessionStarted { .. })
            )
        })
    }

    #[test]
    fn play_now_from_idle_starts_a_session_and_loads() {
        let mut sm = PlaybackStateMachine::new();

        let effects = sm.play_now(queued(hash_b()).unwrap(), UpNext::Keep);

        assert!(has_session_started(&effects));
        assert!(sm.session_id().is_some());
        assert_eq!(sm.state(), &PlaybackState::Playing { hash: hash_b() });
        assert_eq!(
            without_session_events(effects),
            started_by_queue(hash_b(), source_b()).to_vec()
        );
    }

    #[test]
    fn play_now_from_playing_or_paused_stops_the_track_on_request_and_loads() {
        for pause in [false, true] {
            let mut sm = PlaybackStateMachine::new();
            sm.play_queue(queued(hash_a())).unwrap();
            if pause {
                sm.pause();
            }

            let effects = sm.play_now(queued(hash_b()).unwrap(), UpNext::Keep);

            assert!(!has_session_started(&effects), "the session goes on");
            assert_eq!(sm.state(), &PlaybackState::Playing { hash: hash_b() });
            let expected: Vec<_> = stopped_by_request(hash_a())
                .into_iter()
                .chain(started_by_queue(hash_b(), source_b()))
                .collect();
            assert_eq!(effects, expected, "paused: {pause}");
        }
    }

    #[test]
    fn play_now_over_a_preview_of_a_held_track_ends_it_without_going_back() {
        let mut sm = previewing_over_a(Transport::Playing);

        let effects = sm.play_now(queued(hash_c()).unwrap(), UpNext::Keep);

        assert_eq!(sm.state(), &PlaybackState::Playing { hash: hash_c() });
        let expected: Vec<_> = [ended(hash_b(), None)]
            .into_iter()
            .chain(stopped_by_request(hash_a()))
            .chain(started_by_queue(hash_c(), source_b()))
            .collect();
        assert_eq!(effects, expected);
        assert!(
            !effects.iter().any(|e| matches!(
                e,
                PlaybackEffect::LoadAt { .. } | PlaybackEffect::StopEngine
            )),
            "the held track is never reloaded"
        );
    }

    #[test]
    fn play_now_over_a_preview_of_nothing_ends_it_and_starts_a_session() {
        let mut sm = PlaybackStateMachine::new();
        sm.preview_at(LoadItem::track(hash_b()), None, None)
            .unwrap();
        assert_eq!(sm.session_id(), None);

        let effects = sm.play_now(queued(hash_c()).unwrap(), UpNext::Keep);

        assert!(has_session_started(&effects));
        assert!(sm.session_id().is_some());
        assert_eq!(sm.state(), &PlaybackState::Playing { hash: hash_c() });
        let expected: Vec<_> = [ended(hash_b(), None)]
            .into_iter()
            .chain(started_by_queue(hash_c(), source_b()))
            .collect();
        assert_eq!(without_session_events(effects), expected);
    }

    fn count_session_events(effects: &[PlaybackEffect]) -> (usize, usize) {
        let count = |wanted_start: bool| {
            effects
                .iter()
                .filter(|e| match e {
                    PlaybackEffect::EmitEvent(PlaybackEvent::SessionStarted { .. }) => wanted_start,
                    PlaybackEffect::EmitEvent(PlaybackEvent::SessionEnded { .. }) => !wanted_start,
                    _ => false,
                })
                .count()
        };
        (count(true), count(false))
    }

    /// The machine in each state a play now can find it, with a session where there is one.
    fn machines_with_a_session() -> Vec<(&'static str, PlaybackStateMachine)> {
        let playing = {
            let mut sm = PlaybackStateMachine::new();
            sm.play_queue(queued(hash_a())).unwrap();
            sm
        };
        let paused = {
            let mut sm = playing_machine();
            sm.pause();
            sm
        };
        vec![
            ("playing", playing),
            ("paused", paused),
            ("previewing", previewing_over_a(Transport::Playing)),
        ]
    }

    fn playing_machine() -> PlaybackStateMachine {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm
    }

    #[test]
    fn replace_ends_the_session_and_starts_a_new_one_from_every_state_with_one() {
        for (label, mut sm) in machines_with_a_session() {
            let before = sm.session_id().cloned();
            assert!(before.is_some(), "{label}: a session was active");

            let effects = sm.play_now(queued(hash_c()).unwrap(), UpNext::Replace);

            assert_eq!(count_session_events(&effects), (1, 1), "{label}");
            let at = |f: fn(&PlaybackEffect) -> bool| effects.iter().position(f).unwrap();
            let stopped = at(|e| {
                matches!(
                    e,
                    PlaybackEffect::EmitEvent(PlaybackEvent::TrackStopped { .. })
                )
            });
            let ended = at(|e| {
                matches!(
                    e,
                    PlaybackEffect::EmitEvent(PlaybackEvent::SessionEnded { .. })
                )
            });
            let started = at(|e| {
                matches!(
                    e,
                    PlaybackEffect::EmitEvent(PlaybackEvent::SessionStarted { .. })
                )
            });
            let track_started = at(|e| {
                matches!(
                    e,
                    PlaybackEffect::EmitEvent(PlaybackEvent::TrackStarted { .. })
                )
            });
            assert!(
                stopped < ended && ended < started && started < track_started,
                "{label}: stop, session end, session start, track start in that order"
            );
            let ended = effects.iter().find_map(|e| match e {
                PlaybackEffect::EmitEvent(PlaybackEvent::SessionEnded { id }) => Some(id.clone()),
                _ => None,
            });
            assert_eq!(
                ended, before,
                "{label}: the old session is the one that ended"
            );
            assert_eq!(sm.state(), &PlaybackState::Playing { hash: hash_c() });
        }
    }

    #[test]
    fn replace_from_idle_only_starts_a_session() {
        let mut sm = PlaybackStateMachine::new();

        let effects = sm.play_now(queued(hash_c()).unwrap(), UpNext::Replace);

        assert_eq!(count_session_events(&effects), (1, 0));
        assert!(sm.session_id().is_some());
    }

    #[test]
    fn replace_over_a_preview_of_nothing_only_starts_a_session() {
        let mut sm = PlaybackStateMachine::new();
        sm.preview_at(LoadItem::track(hash_b()), None, None)
            .unwrap();

        let effects = sm.play_now(queued(hash_c()).unwrap(), UpNext::Replace);

        assert_eq!(count_session_events(&effects), (1, 0));
    }

    #[test]
    fn replace_leaves_the_same_play_facts_as_keep() {
        for (label, replacing) in machines_with_a_session() {
            let mut replacing = replacing;
            let mut keeping = machines_with_a_session()
                .into_iter()
                .find(|(l, _)| *l == label)
                .unwrap()
                .1;

            let replaced = replacing.play_now(queued(hash_c()).unwrap(), UpNext::Replace);
            let kept = keeping.play_now(queued(hash_c()).unwrap(), UpNext::Keep);

            assert_eq!(
                without_session_events(replaced),
                without_session_events(kept),
                "{label}"
            );
        }
    }

    // -------------------------------------------------------------------------
    // stop transitions
    // -------------------------------------------------------------------------

    #[test]
    fn stop_from_playing_transitions_to_idle() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        let effects = sm.stop();

        assert_eq!(sm.state(), &PlaybackState::Idle);
        assert_eq!(sm.audible(), None);
        assert!(!sm.is_playing());

        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::StopEngine)));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::WriteFact { hash, value: MusicValue::TrackStopped(StopReason::OnRequest) }
            if *hash == hash_a()
        )));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::EmitEvent(PlaybackEvent::TrackStopped { hash, .. })
            if *hash == hash_a()
        )));
    }

    #[test]
    fn stop_from_paused_transitions_to_idle() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm.pause();

        let effects = sm.stop();

        assert_eq!(sm.state(), &PlaybackState::Idle);
        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::StopEngine)));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::WriteFact { hash, value: MusicValue::TrackStopped(StopReason::OnRequest) }
            if *hash == hash_a()
        )));
    }

    #[test]
    fn stop_from_idle_is_noop() {
        let mut sm = PlaybackStateMachine::new();
        let effects = sm.stop();
        assert_eq!(sm.state(), &PlaybackState::Idle);
        assert_eq!(effects, vec![]);
    }

    // -------------------------------------------------------------------------
    // skip transitions
    // -------------------------------------------------------------------------

    #[test]
    fn skip_from_playing_with_next_transitions_to_playing_next() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        let effects = sm.skip(Some((hash_b(), source_b()))).unwrap();

        assert!(matches!(sm.state(), PlaybackState::Playing { hash } if *hash == hash_b()));
        // No StopEngine when a next track follows (would discard the preload).
        assert!(!effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::StopEngine)));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::WriteFact { hash, value: MusicValue::TrackStopped(StopReason::OnSkip) }
            if *hash == hash_a()
        )));
        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::LoadAndPlay { hash, .. } if *hash == hash_b())));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::WriteFact { hash, value: MusicValue::TrackStarted(StartReason::ByQueue) }
            if *hash == hash_b()
        )));
    }

    #[test]
    fn skip_from_playing_empty_queue_transitions_to_idle() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        let effects = sm.skip(None).unwrap();

        assert_eq!(sm.state(), &PlaybackState::Idle);
        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::StopEngine)));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::WriteFact { hash, value: MusicValue::TrackStopped(StopReason::OnSkip) }
            if *hash == hash_a()
        )));
        assert!(!effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::LoadAndPlay { .. })));
    }

    #[test]
    fn skip_from_paused_with_next_track() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm.pause();

        let effects = sm.skip(Some((hash_b(), source_b()))).unwrap();

        assert!(matches!(sm.state(), PlaybackState::Playing { hash } if *hash == hash_b()));
        assert!(!effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::StopEngine)));
        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::LoadAndPlay { .. })));
        // Must use OnSkip, not OnRequest.
        assert!(effects.iter().any(|e| matches!(
            e,
            PlaybackEffect::WriteFact {
                value: MusicValue::TrackStopped(StopReason::OnSkip),
                ..
            }
        )));
    }

    #[test]
    fn skip_from_paused_empty_queue() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm.pause();

        let effects = sm.skip(None).unwrap();

        assert_eq!(sm.state(), &PlaybackState::Idle);
        // Still emits stop effects.
        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::StopEngine)));
        assert!(!effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::LoadAndPlay { .. })));
    }

    #[test]
    fn skip_from_idle_with_next_starts_playing() {
        let mut sm = PlaybackStateMachine::new();

        let effects = sm.skip(Some((hash_a(), source_a()))).unwrap();

        assert!(matches!(sm.state(), PlaybackState::Playing { hash } if *hash == hash_a()));
        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::LoadAndPlay { .. })));
    }

    #[test]
    fn skip_from_idle_no_next_is_noop() {
        let mut sm = PlaybackStateMachine::new();

        let effects = sm.skip(None).unwrap();

        assert_eq!(sm.state(), &PlaybackState::Idle);
        assert_eq!(effects, vec![]);
    }

    // -------------------------------------------------------------------------
    // pause transitions
    // -------------------------------------------------------------------------

    #[test]
    fn pause_from_playing_transitions_to_paused() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        let effects = sm.pause();

        assert!(matches!(sm.state(), PlaybackState::Paused { hash } if *hash == hash_a()));
        assert!(!sm.is_playing());
        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::PauseEngine)));
        assert!(!effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::StopEngine)));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::EmitEvent(PlaybackEvent::TrackPaused { hash, .. })
            if *hash == PlayRef::Track(hash_a())
        )));
    }

    #[test]
    fn pause_from_paused_is_noop() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm.pause();

        let effects = sm.pause();

        assert!(matches!(sm.state(), PlaybackState::Paused { .. }));
        assert_eq!(effects, vec![]);
    }

    #[test]
    fn pause_from_idle_is_noop() {
        let mut sm = PlaybackStateMachine::new();

        let effects = sm.pause();

        assert_eq!(sm.state(), &PlaybackState::Idle);
        assert_eq!(effects, vec![]);
    }

    // -------------------------------------------------------------------------
    // resume transitions
    // -------------------------------------------------------------------------

    #[test]
    fn resume_from_paused_transitions_to_playing() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm.pause();

        let effects = sm.resume();

        assert!(matches!(sm.state(), PlaybackState::Playing { hash } if *hash == hash_a()));
        assert!(sm.is_playing());
        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::PlayEngine)));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::EmitEvent(PlaybackEvent::TrackResumed { hash, .. })
            if *hash == PlayRef::Track(hash_a())
        )));
    }

    #[test]
    fn resume_from_playing_is_noop() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        let effects = sm.resume();

        assert!(matches!(sm.state(), PlaybackState::Playing { .. }));
        assert_eq!(effects, vec![]);
    }

    #[test]
    fn resume_from_idle_is_noop() {
        let mut sm = PlaybackStateMachine::new();

        let effects = sm.resume();

        assert_eq!(sm.state(), &PlaybackState::Idle);
        assert_eq!(effects, vec![]);
    }

    // -------------------------------------------------------------------------
    // track_ended transitions
    // -------------------------------------------------------------------------

    #[test]
    fn track_ended_from_playing_with_next_advances_queue() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        let effects = sm.track_ended(&hash_a(), Some((hash_b(), source_b())));

        assert!(matches!(sm.state(), PlaybackState::Playing { hash } if *hash == hash_b()));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::WriteFact { hash, value: MusicValue::TrackStopped(StopReason::OnCompletion) }
            if *hash == hash_a()
        )));
        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::LoadAndPlay { hash, .. } if *hash == hash_b())));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::WriteFact { hash, value: MusicValue::TrackStarted(StartReason::ByQueue) }
            if *hash == hash_b()
        )));
    }

    #[test]
    fn track_ended_from_playing_no_next_transitions_to_idle() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        let effects = sm.track_ended(&hash_a(), None);

        assert_eq!(sm.state(), &PlaybackState::Idle);
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::WriteFact { hash, value: MusicValue::TrackStopped(StopReason::OnCompletion) }
            if *hash == hash_a()
        )));
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::EmitEvent(PlaybackEvent::TrackStopped { hash, .. })
            if *hash == hash_a()
        )));
    }

    #[test]
    fn track_ended_from_paused_is_noop() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm.pause();

        let effects = sm.track_ended(&hash_a(), None);

        // Safe no-op — should not happen but handled gracefully.
        assert!(matches!(sm.state(), PlaybackState::Paused { .. }));
        assert_eq!(effects, vec![]);
    }

    #[test]
    fn track_ended_from_idle_is_noop() {
        let mut sm = PlaybackStateMachine::new();

        let effects = sm.track_ended(&hash_a(), None);

        assert_eq!(sm.state(), &PlaybackState::Idle);
        assert_eq!(effects, vec![]);
    }

    #[test]
    fn track_ended_for_a_track_that_is_no_longer_current_is_noop() {
        // A poll observed A finishing, but a skip moved us to B meanwhile.
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm.skip(Some((hash_b(), source_b()))).unwrap();

        let effects = sm.track_ended(&hash_a(), None);

        assert_eq!(effects, vec![]);
        assert!(matches!(sm.state(), PlaybackState::Playing { hash } if *hash == hash_b()));
    }

    // -------------------------------------------------------------------------
    // track_advanced (gapless) transitions
    // -------------------------------------------------------------------------

    #[test]
    fn track_advanced_emits_same_facts_and_events_as_track_ended_without_engine_effect() {
        let mut gapless = PlaybackStateMachine::new();
        gapless.play_queue(queued(hash_a())).unwrap();
        let mut ended = PlaybackStateMachine::new();
        ended.play_queue(queued(hash_a())).unwrap();

        let advanced_effects = gapless.track_advanced(&hash_a(), hash_b());
        let ended_effects = ended.track_ended(&hash_a(), Some((hash_b(), source_b())));

        assert!(matches!(gapless.state(), PlaybackState::Playing { hash } if *hash == hash_b()));
        // No engine effects at all: the engine already switched.
        assert!(!advanced_effects.iter().any(|e| matches!(
            e,
            PlaybackEffect::LoadAndPlay { .. }
                | PlaybackEffect::StopEngine
                | PlaybackEffect::PauseEngine
                | PlaybackEffect::PlayEngine
        )));
        // Same as track_ended minus the LoadAndPlay.
        let ended_without_load: Vec<_> = ended_effects
            .into_iter()
            .filter(|e| !matches!(e, PlaybackEffect::LoadAndPlay { .. }))
            .collect();
        assert_eq!(advanced_effects, ended_without_load);
        assert!(advanced_effects.iter().any(|e| matches!(e,
            PlaybackEffect::WriteFact { hash, value: MusicValue::TrackStopped(StopReason::OnCompletion) }
            if *hash == hash_a()
        )));
        assert!(advanced_effects.iter().any(|e| matches!(e,
            PlaybackEffect::WriteFact { hash, value: MusicValue::TrackStarted(StartReason::ByQueue) }
            if *hash == hash_b()
        )));
    }

    #[test]
    fn track_advanced_keeps_session() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        let session = sm.session_id().cloned();

        let effects = sm.track_advanced(&hash_a(), hash_b());

        assert_eq!(sm.session_id(), session.as_ref());
        assert!(!effects.iter().any(|e| matches!(
            e,
            PlaybackEffect::EmitEvent(PlaybackEvent::SessionStarted { .. })
                | PlaybackEffect::EmitEvent(PlaybackEvent::SessionEnded { .. })
        )));
    }

    #[test]
    fn track_advanced_from_paused_or_idle_is_noop() {
        let mut sm = PlaybackStateMachine::new();
        assert_eq!(sm.track_advanced(&hash_a(), hash_b()), vec![]);
        assert_eq!(sm.state(), &PlaybackState::Idle);

        sm.play_queue(queued(hash_a())).unwrap();
        sm.pause();
        assert_eq!(sm.track_advanced(&hash_a(), hash_b()), vec![]);
        assert!(matches!(sm.state(), PlaybackState::Paused { hash } if *hash == hash_a()));
    }

    #[test]
    fn track_advanced_from_a_track_that_is_no_longer_current_is_noop() {
        // A stale poll saw B audible, but a skip already moved us to B:
        // no bogus TrackStopped(B)/TrackStarted(B).
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm.skip(Some((hash_b(), source_b()))).unwrap();

        let effects = sm.track_advanced(&hash_a(), hash_b());

        assert_eq!(effects, vec![]);
        assert!(matches!(sm.state(), PlaybackState::Playing { hash } if *hash == hash_b()));
    }

    // -------------------------------------------------------------------------
    // Compound scenarios
    // -------------------------------------------------------------------------

    #[test]
    fn pause_resume_cycle_stays_on_same_track() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm.pause();
        sm.resume();

        assert!(matches!(sm.state(), PlaybackState::Playing { hash } if *hash == hash_a()));
        assert_eq!(sm.audible(), Some(PlayRef::Track(hash_a())));
    }

    #[test]
    fn stop_from_playing_clears_current_hash() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm.stop();

        assert_eq!(sm.audible(), None);
    }

    #[test]
    fn skip_from_paused_clears_paused_state() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm.pause();

        // After skip with no next, must be Idle — not Paused.
        sm.skip(None).unwrap();

        assert_eq!(sm.state(), &PlaybackState::Idle);
        // Auto-advance (track_ended) should now be a no-op.
        let effects = sm.track_ended(&hash_a(), None);
        assert_eq!(effects, vec![]);
    }

    #[test]
    fn play_queue_stop_fact_uses_on_request_reason() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        let effects = sm.play_queue(queued(hash_b())).unwrap();

        // The stop fact for track A must use OnRequest (interrupted by new track).
        assert!(effects.iter().any(|e| matches!(e,
            PlaybackEffect::WriteFact { hash, value: MusicValue::TrackStopped(StopReason::OnRequest) }
            if *hash == hash_a()
        )));
    }

    // -------------------------------------------------------------------------
    // Session tests
    // -------------------------------------------------------------------------

    #[test]
    fn session_starts_on_first_play_queue_from_idle() {
        let mut sm = PlaybackStateMachine::new();
        assert_eq!(sm.session_id(), None);

        let effects = sm.play_queue(queued(hash_a())).unwrap();

        // Session is now set.
        assert!(sm.session_id().is_some());

        // SessionStarted event emitted.
        assert!(effects.iter().any(|e| matches!(
            e,
            PlaybackEffect::EmitEvent(PlaybackEvent::SessionStarted { .. })
        )));
    }

    #[test]
    fn session_does_not_restart_on_skip_to_next() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        let first_session = sm.session_id().cloned().expect("session must be active");

        let effects = sm.skip(Some((hash_b(), source_b()))).unwrap();

        // Same session ID — not restarted.
        assert_eq!(sm.session_id(), Some(&first_session));

        // No SessionStarted emitted.
        assert!(!effects.iter().any(|e| matches!(
            e,
            PlaybackEffect::EmitEvent(PlaybackEvent::SessionStarted { .. })
        )));
        // No SessionEnded emitted.
        assert!(!effects.iter().any(|e| matches!(
            e,
            PlaybackEffect::EmitEvent(PlaybackEvent::SessionEnded { .. })
        )));
    }

    #[test]
    fn session_ends_on_stop_from_playing() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        assert!(sm.session_id().is_some());

        let effects = sm.stop();

        // Session cleared.
        assert_eq!(sm.session_id(), None);

        // SessionEnded emitted.
        assert!(effects.iter().any(|e| matches!(
            e,
            PlaybackEffect::EmitEvent(PlaybackEvent::SessionEnded { .. })
        )));
    }

    #[test]
    fn session_ends_when_queue_empties_on_track_ended() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        assert!(sm.session_id().is_some());

        let effects = sm.track_ended(&hash_a(), None);

        // Session cleared.
        assert_eq!(sm.session_id(), None);
        assert_eq!(sm.state(), &PlaybackState::Idle);

        // SessionEnded emitted.
        assert!(effects.iter().any(|e| matches!(
            e,
            PlaybackEffect::EmitEvent(PlaybackEvent::SessionEnded { .. })
        )));
    }

    #[test]
    fn session_persists_across_pause_and_resume() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        let session_before = sm.session_id().cloned().expect("session must be active");

        sm.pause();
        assert_eq!(sm.session_id(), Some(&session_before));

        sm.resume();
        assert_eq!(sm.session_id(), Some(&session_before));
    }

    #[test]
    fn session_ends_on_skip_with_empty_queue() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        assert!(sm.session_id().is_some());

        let effects = sm.skip(None).unwrap();

        assert_eq!(sm.session_id(), None);
        assert_eq!(sm.state(), &PlaybackState::Idle);

        assert!(effects.iter().any(|e| matches!(
            e,
            PlaybackEffect::EmitEvent(PlaybackEvent::SessionEnded { .. })
        )));
    }

    #[test]
    fn new_session_starts_after_previous_ended() {
        let mut sm = PlaybackStateMachine::new();

        // First session.
        sm.play_queue(queued(hash_a())).unwrap();
        let first_id = sm.session_id().cloned().expect("session active");
        sm.stop();
        assert_eq!(sm.session_id(), None);

        // Second session.
        let effects = sm.play_queue(queued(hash_b())).unwrap();
        let second_id = sm.session_id().cloned().expect("new session active");

        // The IDs must differ (different timestamps).
        assert_ne!(first_id.as_str(), second_id.as_str());

        assert!(effects.iter().any(|e| matches!(
            e,
            PlaybackEffect::EmitEvent(PlaybackEvent::SessionStarted { .. })
        )));
    }

    #[test]
    fn session_id_emitted_in_session_started_event_matches_accessor() {
        let mut sm = PlaybackStateMachine::new();
        let effects = sm.play_queue(queued(hash_a())).unwrap();

        let session_id = sm.session_id().expect("session active");

        // The event must carry the same ID that the accessor returns.
        let event_id = effects.iter().find_map(|e| {
            if let PlaybackEffect::EmitEvent(PlaybackEvent::SessionStarted { id }) = e {
                Some(id.clone())
            } else {
                None
            }
        });

        assert_eq!(event_id, Some(session_id.clone()));
    }

    // -------------------------------------------------------------------------
    // Preview hold (ADR-031)
    // -------------------------------------------------------------------------

    fn at(ms: u64) -> PositionMs {
        PositionMs::new(ms)
    }

    fn held(hash: CanonicalHash, ms: u64, transport: Transport) -> BackTo {
        BackTo::Track {
            hash,
            at: at(ms),
            transport,
        }
    }

    fn started(hash: CanonicalHash, back_to: Option<CanonicalHash>) -> PlaybackEffect {
        PlaybackEffect::EmitEvent(PlaybackEvent::PreviewStarted {
            hash: hash.into(),
            back_to: back_to.map(Into::into),
            deck: Deck::A,
        })
    }

    fn ended(hash: CanonicalHash, resumed: Option<CanonicalHash>) -> PlaybackEffect {
        PlaybackEffect::EmitEvent(PlaybackEvent::PreviewEnded {
            hash: hash.into(),
            resumed: resumed.map(Into::into),
            deck: Deck::A,
        })
    }

    /// `a` is audible at 1:30 and `b` is previewed over it.
    fn previewing_over_a(transport: Transport) -> PlaybackStateMachine {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        if transport == Transport::Paused {
            sm.pause();
        }
        sm.preview_at(LoadItem::track(hash_b()), seen(hash_a(), 90_000), None)
            .unwrap();
        sm
    }

    /// What the source says: `hash` is audible at `ms`.
    fn seen(hash: CanonicalHash, ms: u64) -> Option<Observed> {
        Some(Observed { hash, at: at(ms) })
    }

    #[test]
    fn preview_from_idle_holds_nothing() {
        let mut sm = PlaybackStateMachine::new();

        let effects = sm
            .preview_at(LoadItem::track(hash_b()), None, None)
            .unwrap();

        assert_eq!(
            sm.state(),
            &PlaybackState::Previewing {
                item: PlayRef::Track(hash_b()),
                transport: Transport::Playing,
                back_to: BackTo::Nothing,
            }
        );
        assert_eq!(
            effects,
            vec![
                PlaybackEffect::LoadAt {
                    item: LoadItem::Track {
                        hash: hash_b(),
                        click: None
                    },
                    at: PositionMs::START,
                    then: Transport::Playing
                },
                started(hash_b(), None),
            ]
        );
    }

    #[test]
    fn preview_at_a_position_loads_seeks_then_plays_and_holds_what_a_plain_preview_holds() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        let effects = sm
            .preview_at(
                LoadItem::track(hash_b()),
                seen(hash_a(), 90_000),
                Some(at(30_000)),
            )
            .unwrap();

        assert_eq!(
            sm.state(),
            &PlaybackState::Previewing {
                item: PlayRef::Track(hash_b()),
                transport: Transport::Playing,
                back_to: held(hash_a(), 90_000, Transport::Playing),
            }
        );
        assert_eq!(
            effects,
            vec![
                PlaybackEffect::LoadAt {
                    item: LoadItem::Track {
                        hash: hash_b(),
                        click: None
                    },
                    at: at(30_000),
                    then: Transport::Playing
                },
                started(hash_b(), Some(hash_a())),
            ]
        );
    }

    fn click() -> Click {
        Click::try_new(250, 12_800, 4).unwrap()
    }

    #[test]
    fn a_preview_with_a_click_carries_it_to_the_load_at_the_position() {
        let mut sm = PlaybackStateMachine::new();
        let effects = sm
            .preview_at(
                LoadItem::Track {
                    hash: hash_b(),
                    click: Some(click()),
                },
                None,
                Some(at(30_000)),
            )
            .unwrap();
        assert_eq!(
            effects[0],
            PlaybackEffect::LoadAt {
                item: LoadItem::Track {
                    hash: hash_b(),
                    click: Some(click())
                },
                at: at(30_000),
                then: Transport::Playing
            }
        );
    }

    #[test]
    fn a_preview_with_a_click_and_no_position_starts_at_the_start() {
        let mut sm = PlaybackStateMachine::new();
        let effects = sm
            .preview_at(
                LoadItem::Track {
                    hash: hash_b(),
                    click: Some(click()),
                },
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            effects[0],
            PlaybackEffect::LoadAt {
                item: LoadItem::Track {
                    hash: hash_b(),
                    click: Some(click())
                },
                at: PositionMs::START,
                then: Transport::Playing
            }
        );
    }

    #[test]
    fn going_back_from_a_clicking_preview_reloads_the_held_track_without_a_click() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm.preview_at(
            LoadItem::Track {
                hash: hash_b(),
                click: Some(click()),
            },
            seen(hash_a(), 90_000),
            Some(at(1_000)),
        )
        .unwrap();
        let effects = sm.end_preview();
        assert!(
            effects.iter().any(|e| matches!(
                e,
                PlaybackEffect::LoadAt { item: LoadItem::Track { hash, click: None }, .. } if *hash == hash_a()
            )),
            "{effects:?}"
        );
    }

    #[test]
    fn preview_from_playing_holds_the_track_its_position_and_that_it_played() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        let effects = sm
            .preview_at(LoadItem::track(hash_b()), seen(hash_a(), 90_000), None)
            .unwrap();

        assert_eq!(
            sm.state(),
            &PlaybackState::Previewing {
                item: PlayRef::Track(hash_b()),
                transport: Transport::Playing,
                back_to: held(hash_a(), 90_000, Transport::Playing),
            }
        );
        assert_eq!(
            effects,
            vec![
                PlaybackEffect::LoadAt {
                    item: LoadItem::Track {
                        hash: hash_b(),
                        click: None
                    },
                    at: PositionMs::START,
                    then: Transport::Playing
                },
                started(hash_b(), Some(hash_a())),
            ]
        );
    }

    #[test]
    fn preview_from_paused_holds_that_it_was_paused() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        sm.pause();

        sm.preview_at(LoadItem::track(hash_b()), seen(hash_a(), 12_000), None)
            .unwrap();

        assert_eq!(
            sm.state(),
            &PlaybackState::Previewing {
                item: PlayRef::Track(hash_b()),
                transport: Transport::Playing,
                back_to: held(hash_a(), 12_000, Transport::Paused),
            }
        );
    }

    #[test]
    fn previewing_again_replaces_the_preview_and_keeps_what_is_held() {
        let mut sm = previewing_over_a(Transport::Playing);

        // What is observed now is the first preview's, not the held track's.
        let effects = sm
            .preview_at(LoadItem::track(hash_c()), seen(hash_b(), 5_000), None)
            .unwrap();

        assert_eq!(
            sm.state(),
            &PlaybackState::Previewing {
                item: PlayRef::Track(hash_c()),
                transport: Transport::Playing,
                back_to: held(hash_a(), 90_000, Transport::Playing),
            }
        );
        assert_eq!(
            effects,
            vec![
                PlaybackEffect::LoadAt {
                    item: LoadItem::Track {
                        hash: hash_c(),
                        click: None
                    },
                    at: PositionMs::START,
                    then: Transport::Playing
                },
                started(hash_c(), Some(hash_a())),
            ]
        );
    }

    #[test]
    fn previewing_again_over_nothing_still_holds_nothing() {
        let mut sm = PlaybackStateMachine::new();
        sm.preview_at(LoadItem::track(hash_b()), None, None)
            .unwrap();

        sm.preview_at(LoadItem::track(hash_c()), seen(hash_b(), 7_000), None)
            .unwrap();

        assert!(matches!(
            sm.state(),
            PlaybackState::Previewing {
                back_to: BackTo::Nothing,
                ..
            }
        ));
    }

    #[test]
    fn back_restores_the_held_position_and_a_playing_transport() {
        let mut sm = previewing_over_a(Transport::Playing);

        let effects = sm.end_preview();

        assert_eq!(sm.state(), &PlaybackState::Playing { hash: hash_a() });
        assert_eq!(
            effects,
            vec![
                PlaybackEffect::LoadAt {
                    item: LoadItem::Track {
                        hash: hash_a(),
                        click: None
                    },
                    at: at(90_000),
                    then: Transport::Playing
                },
                ended(hash_b(), Some(hash_a())),
            ]
        );
    }

    #[test]
    fn back_restores_a_paused_transport() {
        let mut sm = previewing_over_a(Transport::Paused);

        let effects = sm.end_preview();

        assert_eq!(sm.state(), &PlaybackState::Paused { hash: hash_a() });
        assert!(effects.contains(&PlaybackEffect::LoadAt {
            item: LoadItem::Track {
                hash: hash_a(),
                click: None
            },
            at: at(90_000),
            then: Transport::Paused
        }));
    }

    #[test]
    fn back_from_a_preview_over_nothing_stops() {
        let mut sm = PlaybackStateMachine::new();
        sm.preview_at(LoadItem::track(hash_b()), None, None)
            .unwrap();

        let effects = sm.end_preview();

        assert_eq!(sm.state(), &PlaybackState::Idle);
        assert_eq!(
            effects,
            vec![PlaybackEffect::StopEngine, ended(hash_b(), None)]
        );
    }

    #[test]
    fn ending_a_preview_when_none_runs_is_a_noop() {
        let mut idle = PlaybackStateMachine::new();
        assert_eq!(idle.end_preview(), vec![]);
        assert_eq!(idle.state(), &PlaybackState::Idle);

        let mut playing = PlaybackStateMachine::new();
        playing.play_queue(queued(hash_a())).unwrap();
        assert_eq!(playing.end_preview(), vec![]);
        assert_eq!(playing.state(), &PlaybackState::Playing { hash: hash_a() });
    }

    #[test]
    fn the_natural_end_of_the_preview_goes_back_by_itself() {
        let mut natural = previewing_over_a(Transport::Playing);
        let mut by_hand = previewing_over_a(Transport::Playing);

        let effects = natural.preview_finished(&PlayRef::Track(hash_b()));

        assert_eq!(effects, by_hand.end_preview());
        assert_eq!(natural.state(), &PlaybackState::Playing { hash: hash_a() });
    }

    #[test]
    fn a_stale_end_of_a_replaced_preview_does_nothing() {
        let mut sm = previewing_over_a(Transport::Playing);
        sm.preview_at(LoadItem::track(hash_c()), None, None)
            .unwrap();

        // The poll saw `b` finish, but `c` is the preview now.
        let effects = sm.preview_finished(&PlayRef::Track(hash_b()));

        assert_eq!(effects, vec![]);
        assert!(matches!(
            sm.state(),
            PlaybackState::Previewing { item, .. } if *item == PlayRef::Track(hash_c())
        ));
    }

    #[test]
    fn stop_while_previewing_drops_the_hold_and_stops_the_held_track() {
        let mut sm = previewing_over_a(Transport::Playing);

        let effects = sm.stop();

        assert_eq!(sm.state(), &PlaybackState::Idle);
        assert_eq!(sm.session_id(), None);
        assert!(effects.contains(&PlaybackEffect::StopEngine));
        assert!(effects.contains(&PlaybackEffect::WriteFact {
            hash: hash_a(),
            value: MusicValue::TrackStopped(StopReason::OnRequest),
        }));
        assert!(
            effects.contains(&PlaybackEffect::EmitEvent(PlaybackEvent::TrackStopped {
                hash: hash_a().into(),
                deck: Deck::A,
            }))
        );
        assert!(effects.contains(&ended(hash_b(), None)));
        // Nothing is said about the preview as a played track.
        assert!(!effects.iter().any(|e| matches!(
            e,
            PlaybackEffect::WriteFact { hash, .. } if *hash == hash_b()
        )));
    }

    #[test]
    fn stop_while_previewing_over_nothing_writes_no_facts() {
        let mut sm = PlaybackStateMachine::new();
        sm.preview_at(LoadItem::track(hash_b()), None, None)
            .unwrap();

        let effects = sm.stop();

        assert_eq!(sm.state(), &PlaybackState::Idle);
        assert!(!effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::WriteFact { .. })));
    }

    #[test]
    fn skip_while_previewing_is_refused_and_changes_nothing() {
        let mut sm = previewing_over_a(Transport::Playing);
        let before = sm.state().clone();

        let with_next = sm.skip(Some((hash_c(), source_a())));
        let without_next = sm.skip(None);

        assert_eq!(with_next, Err(Refusal::Previewing));
        assert_eq!(without_next, Err(Refusal::Previewing));
        assert_eq!(sm.state(), &before);
    }

    #[test]
    fn play_queue_while_previewing_is_refused_whatever_the_queue_holds() {
        let mut sm = previewing_over_a(Transport::Playing);
        let before = sm.state().clone();

        assert_eq!(sm.play_queue(queued(hash_c())), Err(Refusal::Previewing));
        assert_eq!(sm.play_queue(None), Err(Refusal::Previewing));
        assert_eq!(sm.state(), &before);
    }

    #[test]
    fn play_queue_with_nothing_queued_is_refused_as_empty() {
        let mut idle = PlaybackStateMachine::new();
        assert_eq!(idle.play_queue(None), Err(Refusal::QueueEmpty));
        assert_eq!(idle.state(), &PlaybackState::Idle);

        let mut playing = PlaybackStateMachine::new();
        playing.play_queue(queued(hash_a())).unwrap();
        assert_eq!(playing.play_queue(None), Err(Refusal::QueueEmpty));
        assert_eq!(playing.state(), &PlaybackState::Playing { hash: hash_a() });
    }

    #[test]
    fn the_refusals_say_what_to_do() {
        assert_eq!(Refusal::Previewing.to_string(), "Previewing: go back first");
        assert_eq!(Refusal::QueueEmpty.to_string(), "Queue is empty");
        assert_eq!(
            Refusal::PositionUnknown.to_string(),
            "Cannot preview: the source does not say where the playing track is"
        );
    }

    #[test]
    fn a_preview_over_a_track_the_source_does_not_place_is_refused_and_changes_nothing() {
        for transport in [Transport::Playing, Transport::Paused] {
            let mut sm = PlaybackStateMachine::new();
            sm.play_queue(queued(hash_a())).unwrap();
            if transport == Transport::Paused {
                sm.pause();
            }
            let before = sm.state().clone();

            assert_eq!(
                sm.preview_at(LoadItem::track(hash_b()), None, None),
                Err(Refusal::PositionUnknown)
            );
            assert_eq!(sm.state(), &before);
        }
    }

    /// The source answered about another track than the one playback has as
    /// audible: a gapless switch landed between asking and previewing.
    #[test]
    fn a_preview_on_an_observation_of_another_track_is_refused_and_changes_nothing() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        let before = sm.state().clone();

        assert_eq!(
            sm.preview_at(LoadItem::track(hash_c()), seen(hash_b(), 5_000), None),
            Err(Refusal::PositionUnknown)
        );
        assert_eq!(sm.state(), &before);
    }

    #[test]
    fn a_preview_over_idle_or_a_preview_needs_no_observation() {
        let mut idle = PlaybackStateMachine::new();
        assert!(idle
            .preview_at(LoadItem::track(hash_b()), None, None)
            .is_ok());
        assert!(
            idle.preview_at(LoadItem::track(hash_c()), None, None)
                .is_ok(),
            "a preview over a preview"
        );
    }

    #[test]
    fn previews_write_no_play_facts_and_no_play_events() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        let mut effects = sm
            .preview_at(LoadItem::track(hash_b()), seen(hash_a(), 90_000), None)
            .unwrap();
        effects.extend(
            sm.preview_at(LoadItem::track(hash_c()), None, None)
                .unwrap(),
        );
        effects.extend(sm.pause());
        effects.extend(sm.resume());
        effects.extend(sm.end_preview());

        assert!(!effects.iter().any(|e| matches!(
            e,
            PlaybackEffect::WriteFact { .. }
                | PlaybackEffect::EmitEvent(
                    PlaybackEvent::TrackStarted { .. }
                        | PlaybackEvent::TrackStopped { .. }
                        | PlaybackEvent::SessionStarted { .. }
                        | PlaybackEvent::SessionEnded { .. }
                )
        )));
    }

    #[test]
    fn a_preview_from_idle_starts_no_session() {
        let mut sm = PlaybackStateMachine::new();

        sm.preview_at(LoadItem::track(hash_b()), None, None)
            .unwrap();

        assert_eq!(sm.session_id(), None);
    }

    #[test]
    fn the_session_of_the_held_track_survives_a_preview_and_the_way_back() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        let session = sm.session_id().cloned();

        sm.preview_at(LoadItem::track(hash_b()), seen(hash_a(), 1_000), None)
            .unwrap();
        assert_eq!(sm.session_id(), session.as_ref());
        sm.end_preview();
        assert_eq!(sm.session_id(), session.as_ref());
    }

    #[test]
    fn pause_and_resume_act_on_the_preview_and_keep_what_is_held() {
        let mut sm = previewing_over_a(Transport::Playing);

        let paused = sm.pause();
        assert_eq!(
            sm.state(),
            &PlaybackState::Previewing {
                item: PlayRef::Track(hash_b()),
                transport: Transport::Paused,
                back_to: held(hash_a(), 90_000, Transport::Playing),
            }
        );
        assert!(paused.contains(&PlaybackEffect::PauseEngine));

        let resumed = sm.resume();
        assert!(matches!(
            sm.state(),
            PlaybackState::Previewing {
                transport: Transport::Playing,
                ..
            }
        ));
        assert!(resumed.contains(&PlaybackEffect::PlayEngine));
    }

    #[test]
    fn a_refused_resume_of_the_preview_leaves_it_paused_and_what_it_holds() {
        let mut sm = previewing_over_a(Transport::Playing);
        sm.pause();
        sm.resume();

        sm.resume_refused(&PlayRef::Track(hash_a()));
        assert!(
            matches!(
                sm.state(),
                PlaybackState::Previewing {
                    transport: Transport::Playing,
                    ..
                }
            ),
            "a refusal about another item changes nothing"
        );

        sm.resume_refused(&PlayRef::Track(hash_b()));
        assert_eq!(
            sm.state(),
            &PlaybackState::Previewing {
                item: PlayRef::Track(hash_b()),
                transport: Transport::Paused,
                back_to: held(hash_a(), 90_000, Transport::Playing),
            }
        );
    }

    #[test]
    fn a_track_lost_while_previewing_is_not_the_preview_and_changes_nothing() {
        let mut sm = previewing_over_a(Transport::Playing);
        let before = sm.state().clone();

        assert_eq!(sm.reload_paused(&hash_a(), PositionMs::new(5)), vec![]);
        assert_eq!(sm.track_lost(&hash_a()), vec![]);
        assert_eq!(sm.state(), &before);
    }

    #[test]
    fn a_paused_preview_that_is_previewed_again_plays() {
        let mut sm = previewing_over_a(Transport::Playing);
        sm.pause();

        sm.preview_at(LoadItem::track(hash_c()), None, None)
            .unwrap();

        assert!(matches!(
            sm.state(),
            PlaybackState::Previewing {
                transport: Transport::Playing,
                ..
            }
        ));
    }

    #[test]
    fn the_audible_track_is_the_preview() {
        let sm = previewing_over_a(Transport::Playing);
        assert_eq!(sm.audible(), Some(PlayRef::Track(hash_b())));
    }

    #[test]
    fn the_queue_cannot_advance_a_preview() {
        let mut sm = previewing_over_a(Transport::Playing);

        assert_eq!(
            sm.track_ended(&hash_b(), Some((hash_c(), source_a()))),
            vec![]
        );
        assert_eq!(sm.track_advanced(&hash_b(), hash_c()), vec![]);
        assert!(matches!(sm.state(), PlaybackState::Previewing { .. }));
    }

    // -------------------------------------------------------------------------
    // A recording as a held listen (ADR-065)
    // -------------------------------------------------------------------------

    fn rec_id() -> RecordingId {
        "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap()
    }

    fn rec() -> PlayRef {
        PlayRef::Recording(rec_id())
    }

    /// `a` is audible at 1:30 (playing or paused) and the recording plays over it.
    fn recording_over_a(transport: Transport) -> PlaybackStateMachine {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();
        if transport == Transport::Paused {
            sm.pause();
        }
        sm.preview_at(LoadItem::Recording(rec_id()), seen(hash_a(), 90_000), None)
            .unwrap();
        sm
    }

    fn writes_a_fact(effects: &[PlaybackEffect]) -> bool {
        effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::WriteFact { .. }))
    }

    #[test]
    fn a_recording_is_held_like_a_preview_starts_at_its_start_and_is_no_play() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(queued(hash_a())).unwrap();

        let effects = sm
            .preview_at(LoadItem::Recording(rec_id()), seen(hash_a(), 90_000), None)
            .unwrap();

        assert_eq!(
            sm.state(),
            &PlaybackState::Previewing {
                item: rec(),
                transport: Transport::Playing,
                back_to: held(hash_a(), 90_000, Transport::Playing),
            }
        );
        assert_eq!(
            effects,
            vec![
                PlaybackEffect::LoadAt {
                    item: LoadItem::Recording(rec_id()),
                    at: PositionMs::START,
                    then: Transport::Playing,
                },
                PlaybackEffect::EmitEvent(PlaybackEvent::PreviewStarted {
                    hash: rec(),
                    back_to: Some(hash_a().into()),
                    deck: Deck::A,
                }),
            ]
        );
        assert_eq!(sm.audible(), Some(rec()));
    }

    #[test]
    fn the_end_of_a_recording_goes_back_to_the_held_track_where_it_was() {
        for transport in [Transport::Playing, Transport::Paused] {
            let mut natural = recording_over_a(transport);
            let mut by_hand = recording_over_a(transport);

            let effects = natural.preview_finished(&rec());

            assert_eq!(effects, by_hand.end_preview(), "{transport:?}");
            assert_eq!(
                effects,
                vec![
                    PlaybackEffect::LoadAt {
                        item: LoadItem::track(hash_a()),
                        at: at(90_000),
                        then: transport,
                    },
                    PlaybackEffect::EmitEvent(PlaybackEvent::PreviewEnded {
                        hash: rec(),
                        resumed: Some(hash_a().into()),
                        deck: Deck::A,
                    }),
                ]
            );
            assert_eq!(natural.state(), &PlaybackState::track(hash_a(), transport));
            assert!(!writes_a_fact(&effects));
        }
    }

    #[test]
    fn play_now_ends_a_recording_without_going_back_and_writes_no_fact_for_it() {
        let mut sm = recording_over_a(Transport::Playing);

        let effects = sm.play_now((hash_c(), source_a()), UpNext::Keep);

        assert_eq!(
            effects[0],
            PlaybackEffect::EmitEvent(PlaybackEvent::PreviewEnded {
                hash: rec(),
                resumed: None,
                deck: Deck::A,
            })
        );
        // The facts are the held track's stop and the new track's start: none
        // names the recording, which cannot be a fact's hash at all.
        let facts: Vec<&CanonicalHash> = effects
            .iter()
            .filter_map(|e| match e {
                PlaybackEffect::WriteFact { hash, .. } => Some(hash),
                _ => None,
            })
            .collect();
        assert_eq!(facts, vec![&hash_a(), &hash_c()]);
        assert!(!effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::LoadAt { .. })));
        assert_eq!(sm.state(), &PlaybackState::Playing { hash: hash_c() });
    }

    #[test]
    fn skip_and_play_queue_are_refused_during_a_recording_and_change_nothing() {
        let mut sm = recording_over_a(Transport::Playing);
        let before = sm.state().clone();

        assert_eq!(sm.skip(queued(hash_c())), Err(Refusal::Previewing));
        assert_eq!(sm.play_queue(queued(hash_c())), Err(Refusal::Previewing));
        assert_eq!(sm.state(), &before);
    }

    #[test]
    fn a_track_preview_replaces_the_recording_and_keeps_what_is_held() {
        let mut sm = recording_over_a(Transport::Paused);

        // What is observed now is the recording, which holds nothing to go back to.
        let effects = sm
            .preview_at(LoadItem::track(hash_b()), None, None)
            .unwrap();

        assert_eq!(
            sm.state(),
            &PlaybackState::Previewing {
                item: PlayRef::Track(hash_b()),
                transport: Transport::Playing,
                back_to: held(hash_a(), 90_000, Transport::Paused),
            }
        );
        assert_eq!(effects[1], started(hash_b(), Some(hash_a())));
    }

    #[test]
    fn a_recording_replaces_a_track_preview_and_keeps_what_is_held() {
        let mut sm = previewing_over_a(Transport::Playing);

        sm.preview_at(LoadItem::Recording(rec_id()), None, None)
            .unwrap();

        assert_eq!(
            sm.state(),
            &PlaybackState::Previewing {
                item: rec(),
                transport: Transport::Playing,
                back_to: held(hash_a(), 90_000, Transport::Playing),
            }
        );
    }

    #[test]
    fn a_stale_finished_does_nothing_to_a_recording_or_to_what_replaced_it() {
        let mut sm = recording_over_a(Transport::Playing);
        // The track preview that ran before is reported finished late.
        assert_eq!(sm.preview_finished(&PlayRef::Track(hash_b())), vec![]);
        assert_eq!(sm.audible(), Some(rec()));

        sm.preview_at(LoadItem::track(hash_c()), None, None)
            .unwrap();
        // The recording is reported finished after a track replaced it.
        assert_eq!(sm.preview_finished(&rec()), vec![]);
        assert_eq!(sm.audible(), Some(PlayRef::Track(hash_c())));
    }

    #[test]
    fn pause_and_resume_act_on_the_recording_and_name_it() {
        let mut sm = recording_over_a(Transport::Playing);

        assert_eq!(
            sm.pause(),
            vec![
                PlaybackEffect::PauseEngine,
                PlaybackEffect::EmitEvent(PlaybackEvent::TrackPaused {
                    hash: rec(),
                    deck: Deck::A,
                }),
            ]
        );
        assert_eq!(
            sm.resume(),
            vec![
                PlaybackEffect::PlayEngine,
                PlaybackEffect::EmitEvent(PlaybackEvent::TrackResumed {
                    hash: rec(),
                    deck: Deck::A,
                }),
            ]
        );
    }

    #[test]
    fn stop_during_a_recording_stops_the_held_track_and_ends_the_recording() {
        let mut sm = recording_over_a(Transport::Playing);

        let effects = sm.stop();

        assert!(
            effects.contains(&PlaybackEffect::EmitEvent(PlaybackEvent::PreviewEnded {
                hash: rec(),
                resumed: None,
                deck: Deck::A,
            }))
        );
        assert!(effects.contains(&stopped_by_request(hash_a())[0]));
        assert_eq!(sm.state(), &PlaybackState::Idle);
    }

    // -------------------------------------------------------------------------
    // A preview whose load the source refuses (#294): it changed nothing
    // -------------------------------------------------------------------------

    #[test]
    fn a_refused_preview_goes_back_to_the_held_track() {
        for transport in [Transport::Playing, Transport::Paused] {
            let mut sm = previewing_over_a(transport);
            let before = PlaybackState::track(hash_a(), transport);

            sm.preview_refused(&PlayRef::Track(hash_b()), before.clone());

            assert_eq!(sm.state(), &before, "{transport:?}");
        }
    }

    #[test]
    fn a_refused_recording_goes_back_to_the_held_track() {
        let mut sm = recording_over_a(Transport::Playing);
        let before = PlaybackState::Playing { hash: hash_a() };

        sm.preview_refused(&rec(), before.clone());

        assert_eq!(sm.state(), &before);
    }

    #[test]
    fn a_refused_preview_over_nothing_leaves_playback_idle() {
        let mut sm = PlaybackStateMachine::new();
        sm.preview_at(LoadItem::track(hash_b()), None, None)
            .unwrap();

        sm.preview_refused(&PlayRef::Track(hash_b()), PlaybackState::Idle);

        assert_eq!(sm.state(), &PlaybackState::Idle);
        assert_eq!(sm.session_id(), None);
    }

    /// The source still plays the first preview, so that is what playback
    /// previews again, over what it held.
    #[test]
    fn a_refused_preview_that_was_to_replace_one_goes_back_to_that_one() {
        let mut sm = previewing_over_a(Transport::Playing);
        let before = sm.state().clone();
        sm.preview_at(LoadItem::Recording(rec_id()), seen(hash_b(), 5_000), None)
            .unwrap();

        sm.preview_refused(&rec(), before.clone());

        assert_eq!(sm.state(), &before);
    }

    // -------------------------------------------------------------------------
    // A preview that fails other than by a refused load: it stands, paused
    // -------------------------------------------------------------------------

    #[test]
    fn a_failed_preview_stands_paused_over_what_it_holds_and_is_announced() {
        for transport in [Transport::Playing, Transport::Paused] {
            let mut sm = previewing_over_a(transport);

            let events = sm.preview_failed(&PlayRef::Track(hash_b()));

            assert_eq!(
                sm.state(),
                &PlaybackState::Previewing {
                    item: PlayRef::Track(hash_b()),
                    transport: Transport::Paused,
                    back_to: held(hash_a(), 90_000, transport),
                },
                "{transport:?}"
            );
            assert_eq!(
                events,
                vec![
                    PlaybackEvent::PreviewStarted {
                        hash: PlayRef::Track(hash_b()),
                        back_to: Some(hash_a().into()),
                        deck: Deck::A,
                    },
                    PlaybackEvent::TrackPaused {
                        hash: PlayRef::Track(hash_b()),
                        deck: Deck::A,
                    },
                ]
            );
        }
    }

    /// Back still goes back to what it held.
    #[test]
    fn back_from_a_failed_preview_reloads_what_it_held() {
        let mut sm = previewing_over_a(Transport::Playing);
        sm.preview_failed(&PlayRef::Track(hash_b()));

        let effects = sm.end_preview();

        assert_eq!(sm.state(), &PlaybackState::Playing { hash: hash_a() });
        assert!(effects.contains(&PlaybackEffect::LoadAt {
            item: LoadItem::track(hash_a()),
            at: at(90_000),
            then: Transport::Playing,
        }));
    }

    #[test]
    fn a_failure_of_a_preview_playback_moved_on_from_does_nothing() {
        let mut sm = previewing_over_a(Transport::Playing);
        sm.preview_at(LoadItem::track(hash_c()), seen(hash_b(), 5_000), None)
            .unwrap();
        let now = sm.state().clone();

        sm.preview_refused(&PlayRef::Track(hash_b()), PlaybackState::Idle);
        assert_eq!(sm.state(), &now);
        assert_eq!(sm.preview_failed(&PlayRef::Track(hash_b())), vec![]);
        assert_eq!(sm.state(), &now);

        let mut playing = PlaybackStateMachine::new();
        playing.play_queue(queued(hash_a())).unwrap();
        assert_eq!(playing.preview_failed(&rec()), vec![]);
        assert_eq!(playing.state(), &PlaybackState::Playing { hash: hash_a() });
    }
}
