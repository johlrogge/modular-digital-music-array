//! Background work yields to playback (ADR-039 §5.7, slice 3b.4d).
//!
//! The import converts takes for hours while music may play. `flac -j N` and the parallel checks
//! must never disturb it, so the encoder asks, once per take at two points, how much of the machine
//! it may take (`CpuBudget`). The answer comes from the playback service (the `playback_probe`
//! component): while a deck plays, the import goes quiet (one thread, checks in turn); when
//! playback is idle, it takes every core but one. A capture session that records counts as
//! playing too, which only this service knows how to see.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lossless_encoder::CpuBudget;
pub use playback_probe::{PlaybackProbe, PLAYBACK_SOCKET};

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

impl From<playback_probe::Verdict> for Verdict {
    fn from(verdict: playback_probe::Verdict) -> Self {
        match verdict {
            playback_probe::Verdict::Idle => Verdict::Idle,
            playback_probe::Verdict::Playing => Verdict::Playing,
            playback_probe::Verdict::Unreachable => Verdict::Unreachable,
        }
    }
}

impl Verdict {
    /// How much the import may take.
    fn budget(self) -> CpuBudget {
        match self {
            Verdict::Idle => playback_probe::Verdict::Idle.budget(),
            Verdict::Playing => playback_probe::Verdict::Playing.budget(),
            Verdict::Unreachable => playback_probe::Verdict::Unreachable.budget(),
            Verdict::Capturing => CpuBudget::Quiet,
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
        Self::new(move || probe.verdict().into())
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

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use tempfile::TempDir;

    #[test]
    fn only_an_idle_playback_gives_the_full_budget() {
        assert_eq!(Verdict::Idle.budget(), CpuBudget::full());
        assert_eq!(Verdict::Playing.budget(), CpuBudget::Quiet);
        assert_eq!(Verdict::Unreachable.budget(), CpuBudget::Quiet);
        assert_eq!(Verdict::Capturing.budget(), CpuBudget::Quiet);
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
    fn the_probe_verdicts_map_to_the_matching_import_verdicts() {
        assert_eq!(Verdict::from(playback_probe::Verdict::Idle), Verdict::Idle);
        assert_eq!(
            Verdict::from(playback_probe::Verdict::Playing),
            Verdict::Playing
        );
        assert_eq!(
            Verdict::from(playback_probe::Verdict::Unreachable),
            Verdict::Unreachable
        );
        assert_eq!(Verdict::default(), Verdict::Idle);
    }

    #[test]
    fn a_capture_announcement_says_a_capture_records_and_the_import_goes_quiet() {
        assert_eq!(
            Verdict::Capturing.announcement(CpuBudget::Quiet),
            "playback idle, a capture records: import goes quiet (flac -j1, checks in turn)"
        );
    }

    #[test]
    fn budget_answers_what_decide_does_for_every_verdict() {
        use Verdict::{Capturing, Idle, Playing, Unreachable};
        for (verdict, want) in [
            (Idle, CpuBudget::full()),
            (Playing, CpuBudget::Quiet),
            (Unreachable, CpuBudget::Quiet),
            (Capturing, CpuBudget::Quiet),
        ] {
            let run = run_over(vec![verdict, verdict]);
            assert_eq!(run.budget(), want);
            // The second ask is not a change: same budget, nothing new to log.
            assert_eq!(run.budget(), want);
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
    fn a_budget_over_a_probe_of_a_playback_that_is_not_there_is_quiet() {
        let dir = TempDir::new().unwrap();
        let address = format!("ipc://{}", dir.path().join("no-playback.sock").display());
        let probe = Arc::new(PlaybackProbe::connect(&address).unwrap());
        let run = RunBudget::over(probe);
        assert_eq!(
            run.decide(),
            (CpuBudget::Quiet, Some(Verdict::Unreachable)),
            "an unanswered playback counts as playing"
        );
        assert_eq!(run.budget(), CpuBudget::Quiet);
    }

    #[test]
    fn a_spool_that_is_missing_or_holds_no_manifest_does_not_count() {
        let spool = TempDir::new().unwrap();
        std::fs::create_dir(spool.path().join("junk")).unwrap();
        assert!(!capture_recording(spool.path()));
        assert!(!capture_recording(&spool.path().join("no-such-spool")));
    }
}
