//! Asks the playback service what its decks do, so that background work can yield to music
//! (ADR-039 §5.7; ADR-013 amendment 2026-12-07 §1, "Pacing follows playback").
//!
//! Background work (an import's encoder, the library's scans) asks [`PlaybackProbe::verdict`]
//! and takes [`Verdict::budget`] of the machine accordingly: while a deck plays, work goes quiet;
//! when playback is idle, it takes every core but one.
//!
//! - Playing is any deck with `Transport::Playing`, a preview included.
//! - Paused counts as idle: nothing is audible, and a short piece of work is not worth guessing
//!   at a resume.
//! - Playback that cannot say (unreachable, a timeout, an error reply) counts as playing: work
//!   never speeds up on a guess.
//! - One connection, kept (a `ReqSlot`) and replaced after a failure (#165): NNG's dialer can stop
//!   for good when playback restarts. Nothing here dials and drops: a dial closed mid-handshake
//!   can stop an nng 1.4 listener for good, cutting playback off from new clients (#168).

use std::time::Duration;

use lossless_encoder::CpuBudget;
use media_client::{
    into_transport, ClientError, Command, Deck, Response, Transport, TransportStatus,
};
use nng_transport::ReqSlot;

/// The playback service's socket on the node.
pub const PLAYBACK_SOCKET: &str = "ipc:///run/mdma/playback.sock";

/// Where mdma-capture records its sessions on the node (see [`capture_recording`]).
pub const DEFAULT_CAPTURE_SPOOL: &str = "/music/capture";

/// How long one question to playback may take. The dial does not wait for the service, so with
/// playback down an ask costs twice this (the slot retries a failed send once, on a fresh
/// socket): about 2 s per ask.
const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);

/// Playback could not say what its decks do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreachable;

/// What playback is doing, as far as background work is concerned.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// No deck plays (paused counts).
    #[default]
    Idle,
    /// At least one deck plays, a preview included.
    Playing,
    /// Playback could not be asked: treated as playing.
    Unreachable,
}

impl Verdict {
    /// How much of the machine background work may take: all but one core when idle, quiet
    /// otherwise.
    pub fn budget(self) -> CpuBudget {
        match self {
            Verdict::Idle => CpuBudget::full(),
            Verdict::Playing | Verdict::Unreachable => CpuBudget::Quiet,
        }
    }
}

/// What every deck answered, as a verdict.
fn verdict_for(answers: Result<Vec<TransportStatus>, Unreachable>) -> Verdict {
    let playing = |status: &TransportStatus| {
        matches!(
            status,
            TransportStatus::Loaded {
                transport: Transport::Playing,
                ..
            }
        )
    };
    match answers {
        Ok(decks) if decks.iter().any(playing) => Verdict::Playing,
        Ok(_) => Verdict::Idle,
        Err(Unreachable) => Verdict::Unreachable,
    }
}

/// The playback service as a source of verdicts: asks every deck what it does, over one kept
/// connection. Share it (`Arc`) between everything that paces by playback.
pub struct PlaybackProbe {
    slot: ReqSlot,
}

impl PlaybackProbe {
    /// A probe of playback at `address`: dials once and keeps the connection. Playback need not
    /// be up: the caller may start first, and an ask made before it is counts as playing.
    pub fn connect(address: &str) -> Result<Self, ClientError> {
        Self::with_timeout(address, REQUEST_TIMEOUT)
    }

    /// [`connect`](Self::connect) with `timeout` for each question (a test that waits for an
    /// answer gives a long one, so that a loaded machine cannot turn it into "unreachable").
    fn with_timeout(address: &str, timeout: Duration) -> Result<Self, ClientError> {
        let slot = ReqSlot::new(address, timeout, timeout);
        slot.connect()?;
        Ok(Self { slot })
    }

    /// What the decks do now.
    pub fn verdict(&self) -> Verdict {
        verdict_for(self.answers())
    }

    /// What every deck answers, over the one connection; the first that cannot answer is the
    /// answer (playback is down for all of them, and each ask would wait for its timeout).
    fn answers(&self) -> Result<Vec<TransportStatus>, Unreachable> {
        Deck::ALL
            .into_iter()
            .map(|deck| {
                self.slot
                    .request_response::<_, Response>(&Command::GetTransport { deck })
                    .and_then(|response| media_client::answer(response, into_transport))
                    .map_err(|e| unreachable(&e))
            })
            .collect()
    }
}

fn unreachable(error: &ClientError) -> Unreachable {
    tracing::debug!(%error, "cannot ask playback; counting it as playing");
    Unreachable
}

/// Whether a session of `spool` is recording: one whose manifest says so. A capture session's
/// real-time path is as much music as a deck's (ADR-044 §3), so background work counts it as
/// playing. Cheap (a listing and a few small files), and conservative: a session whose recorder
/// died and was not repaired yet counts too, which only keeps background work quiet.
pub fn capture_recording(spool: &std::path::Path) -> bool {
    let Ok(sessions) = std::fs::read_dir(spool) else {
        return false;
    };
    sessions.filter_map(Result::ok).any(|session| {
        wav_parts::SessionManifest::read(&session.path().join("manifest.json"))
            .is_ok_and(|manifest| manifest.state == wav_parts::SessionState::Recording)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_client::{ContentHash, PreviewStatus, ResponseData};
    use rstest::rstest;
    use tempfile::TempDir;

    /// Run `body` on a thread of its own and fail if it has not finished in two minutes: no test
    /// blocks without bound. A hang guard, never a measure of time.
    fn bounded(body: impl FnOnce() + Send + 'static) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            body();
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(Duration::from_secs(120)).is_ok(),
            "the test body panicked or did not finish in two minutes"
        );
    }

    fn playing() -> TransportStatus {
        loaded(Transport::Playing, None)
    }

    fn paused() -> TransportStatus {
        loaded(Transport::Paused, None)
    }

    fn preview() -> TransportStatus {
        loaded(Transport::Playing, Some(PreviewStatus { back_to: None }))
    }

    fn loaded(transport: Transport, preview: Option<PreviewStatus>) -> TransportStatus {
        TransportStatus::Loaded {
            transport,
            now: media_client::PlayRef::Track(
                ContentHash::new(format!("sha256:{}", "ab".repeat(32)))
                    .try_into()
                    .unwrap(),
            ),
            position_ms: None,
            duration_ms: None,
            preview,
        }
    }

    fn idle() -> TransportStatus {
        TransportStatus::Idle
    }

    #[rstest]
    #[case::both_idle(Ok(vec![idle(), idle()]), Verdict::Idle)]
    #[case::deck_a_playing(Ok(vec![playing(), idle()]), Verdict::Playing)]
    #[case::deck_b_playing(Ok(vec![idle(), playing()]), Verdict::Playing)]
    #[case::both_playing(Ok(vec![playing(), playing()]), Verdict::Playing)]
    #[case::paused_is_idle(Ok(vec![paused(), idle()]), Verdict::Idle)]
    #[case::paused_beside_playing(Ok(vec![paused(), playing()]), Verdict::Playing)]
    #[case::a_playing_preview(Ok(vec![preview(), idle()]), Verdict::Playing)]
    #[case::unreachable(Err(Unreachable), Verdict::Unreachable)]
    fn the_verdict_follows_what_the_decks_do(
        #[case] answers: Result<Vec<TransportStatus>, Unreachable>,
        #[case] want: Verdict,
    ) {
        assert_eq!(verdict_for(answers), want);
    }

    #[test]
    fn only_an_idle_playback_gives_the_full_budget() {
        assert_eq!(Verdict::Idle.budget(), CpuBudget::full());
        assert_eq!(Verdict::Playing.budget(), CpuBudget::Quiet);
        assert_eq!(Verdict::Unreachable.budget(), CpuBudget::Quiet);
    }

    fn session_manifest(state: wav_parts::SessionState) -> wav_parts::SessionManifest {
        wav_parts::SessionManifest {
            format: wav_parts::PcmFormat::new(48_000, 2, 24).unwrap(),
            cap: wav_parts::PartCap::default(),
            parts: vec![],
            state,
            started_at: None,
        }
    }

    #[test]
    fn a_spool_with_a_recording_session_counts_and_one_without_does_not() {
        let spool = TempDir::new().unwrap();
        let finished = spool.path().join("a");
        std::fs::create_dir(&finished).unwrap();
        session_manifest(wav_parts::SessionState::Finished)
            .write_atomic(&finished.join("manifest.json"))
            .unwrap();
        assert!(!capture_recording(spool.path()));

        let recording = spool.path().join("b");
        std::fs::create_dir(&recording).unwrap();
        session_manifest(wav_parts::SessionState::Recording)
            .write_atomic(&recording.join("manifest.json"))
            .unwrap();
        assert!(capture_recording(spool.path()));
    }

    #[test]
    fn a_spool_that_is_missing_or_holds_no_manifest_does_not_count() {
        let spool = TempDir::new().unwrap();
        std::fs::create_dir(spool.path().join("junk")).unwrap();
        assert!(!capture_recording(spool.path()));
        assert!(!capture_recording(&spool.path().join("no-such-spool")));
    }

    #[test]
    fn deck_all_is_every_deck() {
        let decks: Vec<Deck> = (0..=u8::MAX).filter_map(|n| Deck::new(n).ok()).collect();
        assert_eq!(Deck::ALL.to_vec(), decks);
    }

    /// A playback service that answers every request with an idle transport, until dropped.
    struct FakePlayback {
        socket: nng::Socket,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl FakePlayback {
        fn listen(address: &str) -> Self {
            use nng::options::{Options, RecvTimeout};
            use std::sync::atomic::{AtomicBool, Ordering};
            let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
            // The loop looks at `stop` between requests, so that dropping never waits on a recv.
            socket
                .set_opt::<RecvTimeout>(Some(Duration::from_millis(20)))
                .unwrap();
            // Bound and listening when this returns: a dial after it finds the listener.
            socket.listen(address).unwrap();
            let stop = std::sync::Arc::new(AtomicBool::new(false));
            let (served, stopping) = (socket.clone(), std::sync::Arc::clone(&stop));
            let thread = std::thread::spawn(move || {
                let reply = serde_json::to_vec(&Response::Ok {
                    data: Some(ResponseData::Transport(TransportStatus::Idle)),
                })
                .unwrap();
                while !stopping.load(Ordering::SeqCst) {
                    match served.recv() {
                        // One reply per request, whichever pipe it came on. (A reply to a pipe
                        // that is gone is dropped silently by cooked Rep0, so this cannot fail
                        // because a client left.)
                        Ok(_) => served.send(nng::Message::from(&reply[..])).unwrap(),
                        Err(nng::Error::TimedOut) => {}
                        Err(e) => panic!("the fake playback cannot receive: {e}"),
                    }
                }
            });
            Self {
                socket,
                stop,
                thread: Some(thread),
            }
        }
    }

    impl Drop for FakePlayback {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(thread) = self.thread.take() {
                thread.join().unwrap();
            }
            self.socket.close();
        }
    }

    fn address(dir: &TempDir) -> String {
        format!("ipc://{}/playback.sock", dir.path().display())
    }

    /// Long enough for an answer that comes, on any machine.
    const PATIENT: Duration = Duration::from_secs(30);
    /// Short for an answer that never comes: the only wait a test cannot avoid.
    const IMPATIENT: Duration = Duration::from_millis(100);

    fn probe(dir: &TempDir, timeout: Duration) -> PlaybackProbe {
        PlaybackProbe::with_timeout(&address(dir), timeout).unwrap()
    }

    #[test]
    fn no_listener_counts_as_playing() {
        bounded(|| {
            let dir = nng_transport::test_support::socket_dir("probe");
            assert_eq!(probe(&dir, IMPATIENT).verdict(), Verdict::Unreachable);
        });
    }

    #[test]
    fn an_idle_playback_gives_an_idle_verdict() {
        bounded(|| {
            let dir = nng_transport::test_support::socket_dir("probe");
            let _playback = FakePlayback::listen(&address(&dir));
            assert_eq!(probe(&dir, PATIENT).verdict(), Verdict::Idle);
        });
    }

    #[test]
    fn a_playback_that_restarts_is_asked_afresh_and_gives_an_idle_verdict_again() {
        // #165: the same probe reaches a restarted playback: either its dialer reconnects, or, if
        // the dialer died, the send times out and the slot retries on a fresh socket (proved in
        // nng_transport's dead-dialer test). Either way the answer is Idle within PATIENT. The
        // impatient probe also gives the old pipe time to be gone, so no request goes out on it.
        bounded(|| {
            let dir = nng_transport::test_support::socket_dir("probe");
            let patient = probe(&dir, PATIENT);
            let first = FakePlayback::listen(&address(&dir));
            assert_eq!(patient.verdict(), Verdict::Idle);
            drop(first);
            assert_eq!(probe(&dir, IMPATIENT).verdict(), Verdict::Unreachable);
            let _second = FakePlayback::listen(&address(&dir));
            assert_eq!(patient.verdict(), Verdict::Idle);
        });
    }
}
