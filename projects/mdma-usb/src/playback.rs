//! Background work yields to playback (ADR-039 §5.7, slice 3b.4d).
//!
//! The import converts takes for hours while music may play. `flac -j N` and the parallel checks
//! must never disturb it, so the encoder asks, once per take at two points, how much of the machine
//! it may take (`CpuBudget`). The answer comes from the playback service: while a deck plays, the
//! import goes quiet (one thread, checks in turn); when playback is idle, it takes every core but
//! one.
//!
//! - Playing is any deck with `Transport::Playing`, a preview included.
//! - Paused counts as idle: nothing is audible, and the encode of a take is too short to be
//!   worth guessing at a resume.
//! - Playback that cannot say (unreachable, a timeout, an error reply) counts as playing: the
//!   import never speeds up on a guess.
//! - One connection, kept (a `ReqSlot`) and replaced after a failure (#165): NNG's dialer can stop
//!   for good when playback restarts. Nothing here dials and drops: a dial closed mid-handshake
//!   can stop an nng 1.4 listener for good, cutting playback off from new clients (#168).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lossless_encoder::CpuBudget;
use media_client::{
    into_transport, ClientError, Command, Deck, Response, Transport, TransportStatus,
};
use nng_transport::ReqSlot;

/// The playback service's socket on the node.
pub const PLAYBACK_SOCKET: &str = "ipc:///run/mdma/playback.sock";

/// How long one question to playback may take. The dial does not wait for the service, so with
/// playback down an ask costs twice this (the slot retries a failed send once, on a fresh
/// socket): about 2 s per take.
const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);

/// Playback could not say what its decks do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreachable;

/// What playback is doing, as far as the import is concerned.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    #[default]
    Idle,
    Playing,
    Unreachable,
    /// A capture session is recording: its real-time path is as much music as a deck's
    /// (ADR-044 §3), and a dropped frame cannot be got back.
    Capturing,
}

impl Verdict {
    /// How much the import may take.
    fn budget(self) -> CpuBudget {
        match self {
            Verdict::Idle => CpuBudget::full(),
            Verdict::Playing | Verdict::Unreachable | Verdict::Capturing => CpuBudget::Quiet,
        }
    }

    /// The line for the log when the verdict is decided: what playback does, and what the import
    /// takes because of it (`budget`, the one this verdict gave).
    fn announcement(self, budget: CpuBudget) -> String {
        let (threads, checks) = match budget {
            CpuBudget::Quiet => (1, "in turn"),
            CpuBudget::Full { threads } => (threads.get(), "in parallel"),
        };
        let (what, import) = match self {
            Verdict::Idle => ("idle", "import at full"),
            Verdict::Playing => ("playing", "import goes quiet"),
            Verdict::Unreachable => ("unreachable", "import goes quiet"),
            Verdict::Capturing => ("idle, a capture records", "import goes quiet"),
        };
        format!("playback {what}: {import} (flac -j{threads}, checks {checks})")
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

/// Tells when the verdict is worth a line in the log: the first one of a run, and every change
/// after it, so that the log has one line per change and not one per take.
#[derive(Debug, Default)]
struct Changes {
    /// `None`: nothing decided yet in this run.
    last: Option<Verdict>,
}

impl Changes {
    /// `verdict`, if it is the first or differs from the last one.
    fn observe(&mut self, verdict: Verdict) -> Option<Verdict> {
        (self.last.replace(verdict) != Some(verdict)).then_some(verdict)
    }
}

/// The budget of one import run: asks `verdict` per take, and logs the first answer of the run
/// and each change after it. A fresh one per run, so that every run's first decision is logged.
pub struct RunBudget {
    verdict: Box<dyn Fn() -> Verdict + Send + Sync>,
    changes: Mutex<Changes>,
}

impl RunBudget {
    fn new(verdict: impl Fn() -> Verdict + Send + Sync + 'static) -> Self {
        Self {
            verdict: Box::new(verdict),
            changes: Mutex::default(),
        }
    }

    /// A budget for one run, over the one shared `probe`.
    pub fn over(probe: Arc<PlaybackProbe>) -> Self {
        Self::new(move || probe.verdict())
    }

    /// Count a capture session that records in `spool` as playing: the budget is quiet while
    /// one does, whatever playback says (and playback is not asked).
    pub fn watching_capture(self, spool: PathBuf) -> Self {
        let playback = self.verdict;
        Self {
            verdict: Box::new(move || {
                if capture_recording(&spool) {
                    Verdict::Capturing
                } else {
                    playback()
                }
            }),
            changes: self.changes,
        }
    }

    /// The budget for the next piece of work, with the verdict if it is worth logging. Logs
    /// nothing itself.
    fn decide(&self) -> (CpuBudget, Option<Verdict>) {
        let verdict = (self.verdict)();
        let changed = self
            .changes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .observe(verdict);
        (verdict.budget(), changed)
    }

    /// The budget for the next piece of work, from what the decks do now. The first decision of
    /// the run and each change are logged: info, or warn when playback cannot be reached.
    pub fn budget(&self) -> CpuBudget {
        let (budget, changed) = self.decide();
        match changed {
            Some(v @ Verdict::Unreachable) => tracing::warn!("{}", v.announcement(budget)),
            Some(changed) => tracing::info!("{}", changed.announcement(budget)),
            None => {}
        }
        budget
    }
}

/// The playback service as the encoder's budget: asks every deck what it does.
pub struct PlaybackProbe {
    slot: ReqSlot,
}

impl PlaybackProbe {
    /// A probe of playback at `address`: dials once and keeps the connection. Playback need not
    /// be up: mdma-usb may start first, and an ask made before it is counts as playing.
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
    fn verdict(&self) -> Verdict {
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

/// Whether a session of `spool` is recording: one whose manifest says so. Cheap (a listing and a
/// few small files), and conservative: a session whose recorder died and was not repaired yet
/// counts too, which only keeps the import quiet.
fn capture_recording(spool: &std::path::Path) -> bool {
    let Ok(sessions) = std::fs::read_dir(spool) else {
        return false;
    };
    sessions.filter_map(Result::ok).any(|session| {
        wav_parts::SessionManifest::read(&session.path().join("manifest.json"))
            .is_ok_and(|manifest| manifest.state == wav_parts::SessionState::Recording)
    })
}

fn unreachable(error: &ClientError) -> Unreachable {
    tracing::debug!(%error, "cannot ask playback; counting it as playing");
    Unreachable
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::bounded;
    use media_client::{ContentHash, PreviewStatus, ResponseData};
    use rstest::rstest;
    use tempfile::TempDir;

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
            now: ContentHash::new("abc"),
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

    #[test]
    fn a_change_of_verdict_is_logged_once_and_not_per_take() {
        use Verdict::{Idle, Playing, Unreachable};
        let mut changes = Changes::default();
        let seen: Vec<Option<Verdict>> = [Idle, Idle, Playing, Playing, Unreachable, Idle, Idle]
            .into_iter()
            .map(|verdict| changes.observe(verdict))
            .collect();
        assert_eq!(
            seen,
            [
                Some(Idle),
                None,
                Some(Playing),
                None,
                Some(Unreachable),
                Some(Idle),
                None
            ]
        );
    }

    fn full_with(threads: usize) -> CpuBudget {
        CpuBudget::Full {
            threads: std::num::NonZeroUsize::new(threads).unwrap(),
        }
    }

    #[rstest]
    #[case::idle(
        Verdict::Idle,
        full_with(3),
        "playback idle: import at full (flac -j3, checks in parallel)"
    )]
    #[case::idle_two_threads(
        Verdict::Idle,
        full_with(2),
        "playback idle: import at full (flac -j2, checks in parallel)"
    )]
    #[case::playing(
        Verdict::Playing,
        CpuBudget::Quiet,
        "playback playing: import goes quiet (flac -j1, checks in turn)"
    )]
    #[case::unreachable(
        Verdict::Unreachable,
        CpuBudget::Quiet,
        "playback unreachable: import goes quiet (flac -j1, checks in turn)"
    )]
    fn the_announcements_say_what_was_decided_and_with_how_many_threads(
        #[case] verdict: Verdict,
        #[case] budget: CpuBudget,
        #[case] want: &str,
    ) {
        assert_eq!(verdict.announcement(budget), want);
    }

    fn run_over(verdicts: Vec<Verdict>) -> RunBudget {
        let verdicts = Mutex::new(verdicts.into_iter());
        RunBudget::new(move || verdicts.lock().unwrap().next().unwrap())
    }

    #[test]
    fn a_run_reports_its_first_decision_and_then_only_changes() {
        use Verdict::{Idle, Playing, Unreachable};
        let run = run_over(vec![Idle, Idle, Playing, Playing, Unreachable, Idle]);
        let decided: Vec<(CpuBudget, Option<Verdict>)> = (0..6).map(|_| run.decide()).collect();
        let full = CpuBudget::full();
        assert_eq!(
            decided,
            [
                (full, Some(Idle)),
                (full, None),
                (CpuBudget::Quiet, Some(Playing)),
                (CpuBudget::Quiet, None),
                (CpuBudget::Quiet, Some(Unreachable)),
                (full, Some(Idle)),
            ]
        );
    }

    #[test]
    fn every_run_reports_its_first_decision_again() {
        // Two runs over the same playback: each starts a RunBudget, and each logs its first.
        let first = run_over(vec![Verdict::Idle, Verdict::Idle]);
        let second = run_over(vec![Verdict::Idle]);
        assert_eq!(first.decide().1, Some(Verdict::Idle));
        assert_eq!(first.decide().1, None);
        assert_eq!(second.decide().1, Some(Verdict::Idle));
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
    fn a_recording_capture_session_counts_as_playing_and_a_finished_one_does_not() {
        use wav_parts::SessionState::{Finished, Interrupted, Recording};
        let spool = TempDir::new().unwrap();
        let manifest = spool.path().join("20261205T101500Z");
        std::fs::create_dir(&manifest).unwrap();
        let manifest = manifest.join("manifest.json");
        // Playback is idle throughout: only the capture speaks.
        let run =
            run_over(vec![Verdict::Idle, Verdict::Idle]).watching_capture(spool.path().into());

        session_manifest(Recording).write_atomic(&manifest).unwrap();
        assert_eq!(
            run.decide(),
            (CpuBudget::Quiet, Some(Verdict::Capturing)),
            "playback is not even asked"
        );
        session_manifest(Finished).write_atomic(&manifest).unwrap();
        assert_eq!(run.decide(), (CpuBudget::full(), Some(Verdict::Idle)));
        session_manifest(Interrupted)
            .write_atomic(&manifest)
            .unwrap();
        assert_eq!(run.decide(), (CpuBudget::full(), None));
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

    fn probe(dir: &TempDir, timeout: Duration) -> RunBudget {
        RunBudget::over(Arc::new(
            PlaybackProbe::with_timeout(&address(dir), timeout).unwrap(),
        ))
    }

    #[test]
    fn no_listener_counts_as_playing() {
        bounded(|| {
            let dir = TempDir::new().unwrap();
            assert_eq!(probe(&dir, IMPATIENT).budget(), CpuBudget::Quiet);
        });
    }

    #[test]
    fn an_idle_playback_gives_the_full_budget() {
        bounded(|| {
            let dir = TempDir::new().unwrap();
            let _playback = FakePlayback::listen(&address(&dir));
            assert_eq!(probe(&dir, PATIENT).budget(), CpuBudget::full());
        });
    }

    #[test]
    fn a_playback_that_restarts_is_asked_afresh_and_gives_the_full_budget_again() {
        // #165: the same probe reaches a restarted playback: either its dialer reconnects, or, if
        // the dialer died, the send times out and the slot retries on a fresh socket (proved in
        // nng_transport's dead-dialer test). Either way the answer is Full within PATIENT. The
        // impatient probe also gives the old pipe time to be gone, so no request goes out on it.
        bounded(|| {
            let dir = TempDir::new().unwrap();
            let patient = probe(&dir, PATIENT);
            let first = FakePlayback::listen(&address(&dir));
            assert_eq!(patient.budget(), CpuBudget::full());
            drop(first);
            assert_eq!(probe(&dir, IMPATIENT).budget(), CpuBudget::Quiet);
            let _second = FakePlayback::listen(&address(&dir));
            assert_eq!(patient.budget(), CpuBudget::full());
        });
    }
}
