//! The one recorder of an encode's phases: what each took, on a clock the caller gives, and the
//! budget the encoder was given at each of its two points, with what asking for it took (a probe
//! of a playback service that is down waits about 2 s for its answer). The take store and the library's
//! ingest worker both time their encodes with it (#289).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use retry::Clock;

use crate::{BudgetPoint, CpuBudget, EncodeObserver, Phase};

/// Times the encoder's phases on `clock`. The encoder's checks run in parallel, so phases
/// overlap: each phase's start is kept on its own, and each is timed from its own start to its
/// own end.
pub struct PhaseRecorder<'a> {
    clock: &'a (dyn Clock + Send + Sync),
    started: Mutex<HashMap<Phase, Duration>>,
    done: Mutex<Vec<(Phase, Duration)>>,
    /// The ask for the budget of the encode ([`BudgetPoint::Encode`]).
    encode_budget: Mutex<Ask>,
    /// The ask for the budget of the checks ([`BudgetPoint::Checks`]).
    checks_budget: Mutex<Ask>,
}

/// One ask for a budget: when it began, and its answer with what it took.
#[derive(Default)]
struct Ask {
    began: Option<Duration>,
    answer: Option<(CpuBudget, Duration)>,
}

impl<'a> PhaseRecorder<'a> {
    pub fn new(clock: &'a (dyn Clock + Send + Sync)) -> Self {
        Self {
            clock,
            started: Mutex::new(HashMap::new()),
            done: Mutex::new(Vec::new()),
            encode_budget: Mutex::default(),
            checks_budget: Mutex::default(),
        }
    }

    /// The budget the encoder was given at `at`; `None` when it never asked there (a file
    /// refused before, or an environment error).
    pub fn budget_at(&self, at: BudgetPoint) -> Option<CpuBudget> {
        locked(self.budget_slot(at))
            .answer
            .map(|(budget, _)| budget)
    }

    /// What asking for the budget at `at` took; `None` when it was never asked there.
    pub fn budget_took(&self, at: BudgetPoint) -> Option<Duration> {
        locked(self.budget_slot(at)).answer.map(|(_, took)| took)
    }

    /// The phases that finished, with what each took, in the order of [`Phase`] (that of the
    /// parallel ones finishing is not fixed).
    pub fn phases(&self) -> Vec<(Phase, Duration)> {
        let mut done = locked(&self.done).clone();
        done.sort_by_key(|&(phase, _)| phase);
        done
    }

    fn budget_slot(&self, at: BudgetPoint) -> &Mutex<Ask> {
        match at {
            BudgetPoint::Encode => &self.encode_budget,
            BudgetPoint::Checks => &self.checks_budget,
        }
    }
}

/// The data of a mutex whose holder panicked: a timing is still a timing.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl EncodeObserver for PhaseRecorder<'_> {
    fn started(&self, phase: Phase) {
        let now = self.clock.elapsed();
        locked(&self.started).insert(phase, now);
    }

    fn finished(&self, phase: Phase, _: Option<&Path>) {
        let now = self.clock.elapsed();
        let started = locked(&self.started).remove(&phase).unwrap_or(now);
        locked(&self.done).push((phase, now.saturating_sub(started)));
    }

    fn asking(&self, at: BudgetPoint) {
        let now = self.clock.elapsed();
        locked(self.budget_slot(at)).began = Some(now);
    }

    fn budget(&self, at: BudgetPoint, budget: CpuBudget) {
        let now = self.clock.elapsed();
        let mut ask = locked(self.budget_slot(at));
        let took = now.saturating_sub(ask.began.take().unwrap_or(now));
        ask.answer = Some((budget, took));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use retry::FakeClock;
    use std::num::NonZeroUsize;

    fn seconds(phases: &[(Phase, Duration)]) -> Vec<(Phase, u64)> {
        phases.iter().map(|&(p, d)| (p, d.as_secs())).collect()
    }

    #[test]
    fn phases_in_turn_are_reported_in_their_order_each_timed_on_the_clock() {
        // A clock that moves a second at every read.
        let clock = FakeClock::ticking(Duration::from_secs(1));
        let recorder = PhaseRecorder::new(&clock);
        recorder.started(Phase::ReadSource); // 0
        recorder.finished(Phase::ReadSource, None); // 1
        recorder.started(Phase::Encode); // 2
        recorder.finished(Phase::Encode, None); // 3
        recorder.started(Phase::Tag); // 4
        recorder.finished(Phase::Tag, None); // 5
        assert_eq!(
            seconds(&recorder.phases()),
            [(Phase::ReadSource, 1), (Phase::Encode, 1), (Phase::Tag, 1)]
        );
    }

    #[test]
    fn overlapping_phases_are_each_timed_from_their_own_start_to_their_own_end() {
        let clock = FakeClock::ticking(Duration::from_secs(1));
        let recorder = PhaseRecorder::new(&clock);
        recorder.started(Phase::PcmHashFlac); // 0
        recorder.started(Phase::Rebuild); // 1
        recorder.finished(Phase::Rebuild, None); // 2
        recorder.started(Phase::HashRebuilt); // 3
        recorder.started(Phase::HashFlac); // 4
        recorder.finished(Phase::PcmHashFlac, None); // 5
        recorder.finished(Phase::HashFlac, None); // 6
        recorder.finished(Phase::HashRebuilt, None); // 7
                                                     // In the order of `Phase`, whatever the order they ended in.
        assert_eq!(
            seconds(&recorder.phases()),
            [
                (Phase::PcmHashFlac, 5),
                (Phase::Rebuild, 1),
                (Phase::HashRebuilt, 4),
                (Phase::HashFlac, 2),
            ]
        );
    }

    #[test]
    fn the_budget_is_kept_for_each_point_and_none_where_it_was_not_asked() {
        let clock = FakeClock::default();
        let recorder = PhaseRecorder::new(&clock);
        assert_eq!(recorder.budget_at(BudgetPoint::Encode), None);
        let full = CpuBudget::Full {
            threads: NonZeroUsize::new(3).unwrap(),
        };
        recorder.budget(BudgetPoint::Encode, full);
        assert_eq!(recorder.budget_at(BudgetPoint::Encode), Some(full));
        assert_eq!(recorder.budget_at(BudgetPoint::Checks), None);
        recorder.budget(BudgetPoint::Checks, CpuBudget::Quiet);
        assert_eq!(
            recorder.budget_at(BudgetPoint::Checks),
            Some(CpuBudget::Quiet)
        );
        assert_eq!(recorder.budget_at(BudgetPoint::Encode), Some(full));
    }

    #[test]
    fn a_slow_ask_for_the_budget_is_timed_at_its_point() {
        let clock = FakeClock::default();
        let recorder = PhaseRecorder::new(&clock);
        recorder.asking(BudgetPoint::Encode);
        // Playback is down: the probe waits for its timeouts.
        clock.advance(Duration::from_secs(2));
        recorder.budget(BudgetPoint::Encode, CpuBudget::Quiet);
        recorder.asking(BudgetPoint::Checks);
        recorder.budget(BudgetPoint::Checks, CpuBudget::Quiet);
        assert_eq!(
            recorder.budget_took(BudgetPoint::Encode),
            Some(Duration::from_secs(2))
        );
        assert_eq!(
            recorder.budget_took(BudgetPoint::Checks),
            Some(Duration::ZERO)
        );
        // No phase holds the ask.
        assert_eq!(recorder.phases(), []);
    }
}
