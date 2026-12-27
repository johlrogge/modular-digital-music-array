//! The identity lane (ADR-013 amendment 2026-12-07 §1; ADR-054 §2.3): the one long-lived
//! background thread that does the library's slow, per-blob work, one item at a time, out of
//! the way of music and of imports.
//!
//! [`Lane`] is generic over its items so that its queue and pacing can be tested without a
//! library. It holds two queues: `priority` items (the lane's own work: one per stored ingest),
//! which no cancel touches, and at most one open backfill run (an
//! `IdentityBackfill` request) with its own cancelled flag. [`Lane::work`] is the one loop
//! that runs on the lane's thread; per item it
//!
//! 1. waits while the conversion worker holds a job ([`ConversionGate`]);
//! 2. drops the item if its run was cancelled meanwhile;
//! 3. hands it to the caller's closure and times that;
//! 4. sleeps in proportion to the work time, longer while a deck plays, a capture records or
//!    playback cannot be asked ([`IdentityPacing::duty_sleep`]).
//!
//! What the lane depends on from the outside (the playback verdict, the clock) is part of its
//! [`IdentityLaneConfig`], so that a test needs no real sleeping and no real playback.

use playback_probe::{PlaybackProbe, Verdict};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// After an item the lane sleeps at least as long as the item took (never less than this,
/// so a very quick item still yields), times the factor of the verdict.
pub(super) const MIN_DUTY_SLEEP: Duration = Duration::from_millis(20);
/// Granularity at which a sleeping or waiting lane notices a cancel request.
pub(super) const INTERRUPT_POLL: Duration = Duration::from_millis(100);
/// Playback idle: the lane may use about half a core. A starting point, tuned on the nodes
/// (ADR-013 amendment 2026-12-07 §1); a factor below 1 is the operator's choice.
pub const DEFAULT_IDLE_DUTY_FACTOR: f64 = 1.0;
/// A deck plays, or playback cannot say: the lane sleeps three times the work time, so it
/// uses about a quarter of a core. A starting point, like the idle factor.
pub const DEFAULT_PLAYBACK_DUTY_FACTOR: f64 = 3.0;
/// No sleep after an item is longer than this, whatever the factor.
const MAX_DUTY_SLEEP: Duration = Duration::from_secs(3600);
/// The playback service's socket on the node.
pub const DEFAULT_PLAYBACK_SOCKET: &str = playback_probe::PLAYBACK_SOCKET;
/// Where mdma-capture records its sessions: one that records counts as playing.
pub use playback_probe::DEFAULT_CAPTURE_SPOOL;

/// How many times the work time the lane sleeps after an item: finite and not negative.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DutyFactor(f64);

/// A duty factor that is not a finite, non-negative number.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("a duty factor must be a finite number, 0 or more (got {0})")]
pub struct InvalidDutyFactor(String);

impl DutyFactor {
    pub fn new(factor: f64) -> Result<Self, InvalidDutyFactor> {
        if factor.is_finite() && factor >= 0.0 {
            Ok(Self(factor))
        } else {
            Err(InvalidDutyFactor(factor.to_string()))
        }
    }

    pub fn get(self) -> f64 {
        self.0
    }
}

impl std::str::FromStr for DutyFactor {
    type Err = InvalidDutyFactor;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.trim()
            .parse::<f64>()
            .map_err(|_| InvalidDutyFactor(s.to_string()))
            .and_then(Self::new)
    }
}

impl std::fmt::Display for DutyFactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// How the lane paces itself: a factor per kind of verdict.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IdentityPacing {
    /// Playback idle.
    pub idle: DutyFactor,
    /// A deck plays, or playback does not answer.
    pub playing: DutyFactor,
}

impl Default for IdentityPacing {
    fn default() -> Self {
        Self {
            idle: DutyFactor(DEFAULT_IDLE_DUTY_FACTOR),
            playing: DutyFactor(DEFAULT_PLAYBACK_DUTY_FACTOR),
        }
    }
}

impl IdentityPacing {
    /// How long to sleep after an item that took `work`, given what playback does.
    pub(super) fn duty_sleep(&self, work: Duration, verdict: Verdict) -> Duration {
        let factor = match verdict {
            Verdict::Idle => self.idle,
            Verdict::Playing | Verdict::Unreachable => self.playing,
        };
        let seconds = work.max(MIN_DUTY_SLEEP).as_secs_f64() * factor.get();
        Duration::try_from_secs_f64(seconds)
            .unwrap_or(MAX_DUTY_SLEEP)
            .min(MAX_DUTY_SLEEP)
    }
}

/// What playback does, as far as the lane is concerned.
pub(super) trait PlaybackVerdicts: Send + Sync {
    fn verdict(&self) -> Verdict;
}

/// Time as the lane sees it. Not `retry::Clock`: the lane's sleep must end early when a
/// cancel is requested, which that one cannot do.
pub(super) trait LaneClock: Send + Sync {
    /// Monotonic time since some fixed start.
    fn now(&self) -> Duration;
    /// Sleep `d`, returning early when `interrupted` turns true.
    fn sleep(&self, d: Duration, interrupted: &dyn Fn() -> bool);
}

/// Whether the conversion worker holds a job.
pub(super) trait ConversionGate: Send + Sync {
    /// Return once the conversion worker holds no job, or when `interrupted` turns true.
    /// Blocks on a condition, it does not spin.
    fn wait_idle(&self, interrupted: &dyn Fn() -> bool);
}

/// The playback service as the lane's source of verdicts, over one connection made when the
/// config is built (the dial does not wait: playback may come up after the library). A
/// capture session that records counts as playing, whatever playback says.
pub(super) struct ProbedPlayback {
    /// `None` when the address could not be dialled at all: every ask is then unreachable.
    probe: Option<PlaybackProbe>,
    capture_spool: PathBuf,
}

impl ProbedPlayback {
    pub(super) fn connect(address: &str, capture_spool: PathBuf) -> Self {
        let probe = PlaybackProbe::connect(address)
            .inspect_err(|e| {
                tracing::warn!(error = %e, address, "Cannot dial playback; the identity lane counts it as playing");
            })
            .ok();
        Self {
            probe,
            capture_spool,
        }
    }
}

impl PlaybackVerdicts for ProbedPlayback {
    fn verdict(&self) -> Verdict {
        if playback_probe::capture_recording(&self.capture_spool) {
            return Verdict::Playing;
        }
        self.probe
            .as_ref()
            .map_or(Verdict::Unreachable, PlaybackProbe::verdict)
    }
}

/// The wall clock.
struct SystemClock {
    start: std::time::Instant,
}

impl LaneClock for SystemClock {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }

    fn sleep(&self, d: Duration, interrupted: &dyn Fn() -> bool) {
        let end = std::time::Instant::now() + d;
        while !interrupted() {
            let left = end.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return;
            }
            std::thread::sleep(left.min(INTERRUPT_POLL));
        }
    }
}

/// Who starts the lane's thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LaneStart {
    /// The service starts it when work arrives (an ingest, a backfill run): the node.
    OnDemand,
    /// Nobody spawns it: the caller drives the lane on its own thread (a test, which then
    /// has nothing to race with).
    #[cfg_attr(not(test), allow(dead_code))]
    Driven,
}

/// What the lane and the runs on it are built from: how it paces, where it asks what playback
/// does, and how it asks the disk for room.
/// There is no default: building one dials the playback socket, so the node's `main` does it
/// explicitly, and a test or harness names a socket of its own or fakes it.
#[derive(Clone)]
pub struct IdentityLaneConfig {
    pub pacing: IdentityPacing,
    verdicts: Arc<dyn PlaybackVerdicts>,
    clock: Arc<dyn LaneClock>,
    /// How much room the disk the lane's spectra go to has.
    pub(super) free_space: storage_primitives::fs::FreeSpace,
    /// Who starts the lane's thread.
    pub(super) start: LaneStart,
}

impl IdentityLaneConfig {
    /// Pace by `pacing`, asking the playback service at `playback_socket` and counting a
    /// session recording in `capture_spool` as playing.
    pub fn new(
        pacing: IdentityPacing,
        playback_socket: &str,
        capture_spool: impl Into<PathBuf>,
    ) -> Self {
        Self {
            pacing,
            verdicts: Arc::new(ProbedPlayback::connect(
                playback_socket,
                capture_spool.into(),
            )),
            clock: Arc::new(SystemClock {
                start: std::time::Instant::now(),
            }),
            free_space: Arc::new(storage_primitives::fs::available_bytes),
            start: LaneStart::OnDemand,
        }
    }

    /// The library's one playback verdict: the lane paces by it, and the ingest worker's encoder
    /// takes its budget from it (ADR-037 amendment 2026-12-27).
    pub(super) fn verdicts(&self) -> Arc<dyn PlaybackVerdicts> {
        Arc::clone(&self.verdicts)
    }

    /// Test-only: who starts the lane's thread.
    #[cfg(test)]
    pub(super) fn with_start(mut self, start: LaneStart) -> Self {
        self.start = start;
        self
    }

    /// Test-only: the disk says how much is free as `free_space` answers.
    #[cfg(test)]
    pub(super) fn with_free_space(mut self, free_space: storage_primitives::fs::FreeSpace) -> Self {
        self.free_space = free_space;
        self
    }

    /// Test-only: playback idle and no real sleeping.
    #[cfg(test)]
    pub(super) fn for_tests() -> Self {
        Self::fake(
            Arc::new(test_support::FixedVerdict::new(Verdict::Idle)),
            Arc::new(test_support::VirtualClock::default()),
        )
    }

    /// Test-only: the lane's outside world as the test gives it.
    #[cfg(test)]
    pub(super) fn fake(verdicts: Arc<dyn PlaybackVerdicts>, clock: Arc<dyn LaneClock>) -> Self {
        Self {
            pacing: IdentityPacing::default(),
            verdicts,
            clock,
            // A roomy disk, whatever the machine the test runs on has.
            free_space: Arc::new(|_| Ok(storage_primitives::ByteSize::from_tb(1))),
            start: LaneStart::Driven,
        }
    }
}

/// How a backfill run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RunEnd {
    /// Every item was worked.
    Finished,
    /// A request cancelled it.
    Cancelled,
    /// The work itself stopped it: an error every further item would meet (the disk is full).
    Stopped,
}

/// What the lane hands to its caller.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Item<W> {
    /// The lane's own work: never cancelled by a request.
    Priority(W),
    /// An item of the open backfill run.
    Backfill(W),
}

/// What comes next in the lane.
enum Step<W> {
    Item(Item<W>),
    /// The open run has no items left, and ended this way.
    RunEnded(RunEnd),
}

struct LaneState<W> {
    priority: VecDeque<W>,
    /// The open backfill run's queued items; `None` when no run is open.
    run: Option<VecDeque<W>>,
    /// Why the open run was cut short, if it was (the first stop wins over a cancel).
    cut_short: Option<RunEnd>,
    /// A thread has been claimed to work the lane.
    thread_claimed: bool,
    /// A step was taken and is not done yet (its work and pacing, or the end of a run).
    in_hand: bool,
}

/// A backfill run is open already: the lane takes one at a time.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct RunAlreadyOpen;

/// The queues of the lane and what it paces by.
pub(super) struct Lane<W> {
    state: Mutex<LaneState<W>>,
    /// Notified when work arrives, on shutdown and when the thread claim is released.
    wake: Condvar,
    /// The lane is to end (the service is going away). An atomic, and part of every
    /// interrupt, so that a gate wait or a pacing sleep ends with it.
    shutdown: AtomicBool,
    /// The open run's cancelled flag: the one source of truth for cancelling, and an atomic so
    /// that the interrupts of waits and sleeps read it without taking any lock.
    run_cancelled: AtomicBool,
    pacing: IdentityPacing,
    verdicts: Arc<dyn PlaybackVerdicts>,
    clock: Arc<dyn LaneClock>,
    gate: Arc<dyn ConversionGate>,
}

/// The right to run the lane's thread. Dropping it, as a thread that ended or panicked does,
/// gives the right up, so that the next request starts a new thread.
pub(super) struct ThreadClaim<W>(Arc<Lane<W>>);

impl<W> Drop for ThreadClaim<W> {
    fn drop(&mut self) {
        self.0.lock().thread_claimed = false;
        self.0.wake.notify_all();
    }
}

impl<W> Lane<W> {
    pub(super) fn new(config: IdentityLaneConfig, gate: Arc<dyn ConversionGate>) -> Self {
        Self {
            state: Mutex::new(LaneState {
                priority: VecDeque::new(),
                run: None,
                cut_short: None,
                thread_claimed: false,
                in_hand: false,
            }),
            wake: Condvar::new(),
            shutdown: AtomicBool::new(false),
            run_cancelled: AtomicBool::new(false),
            pacing: config.pacing,
            verdicts: config.verdicts,
            clock: config.clock,
            gate,
        }
    }

    fn lock(&self) -> MutexGuard<'_, LaneState<W>> {
        self.state.lock().unwrap()
    }

    /// Open the backfill run of `items`, unless one is open (the backfill status says
    /// whether one is, so that is a fault of the caller, which must not go unseen).
    pub(super) fn open_run(&self, items: Vec<W>) -> Result<(), RunAlreadyOpen> {
        let mut state = self.lock();
        if state.run.is_some() {
            return Err(RunAlreadyOpen);
        }
        self.run_cancelled.store(false, Ordering::Relaxed);
        state.cut_short = None;
        state.run = Some(items.into());
        self.wake.notify_all();
        Ok(())
    }

    /// Queue an item of the lane's own work (an ingest's), behind the priority items there
    /// already and before every item of the open run.
    pub(super) fn enqueue_priority(&self, item: W) {
        self.lock().priority.push_back(item);
        self.wake.notify_all();
    }

    /// Cancel the open run: its queued items are dropped, the item in hand ends at its
    /// boundary, and priority items are left alone.
    pub(super) fn cancel_run(&self) {
        self.cut_run_short(RunEnd::Cancelled);
    }

    /// Stop the open run because of what its own work met (as [`cancel_run`](Self::cancel_run),
    /// but the run ends [`RunEnd::Stopped`], and a cancel that follows does not change that).
    pub(super) fn stop_run(&self) {
        self.cut_run_short(RunEnd::Stopped);
    }

    fn cut_run_short(&self, reason: RunEnd) {
        let mut state = self.lock();
        self.run_cancelled.store(true, Ordering::Relaxed);
        if state.cut_short != Some(RunEnd::Stopped) {
            state.cut_short = Some(reason);
        }
        if let Some(items) = state.run.as_mut() {
            items.clear();
        }
        self.wake.notify_all();
    }

    /// Whether the open run was cancelled.
    pub(super) fn run_cancelled(&self) -> bool {
        self.run_cancelled.load(Ordering::Relaxed)
    }

    /// Claim the right to start the lane's thread: `None` when a thread holds it.
    pub(super) fn claim_thread(self: &Arc<Self>) -> Option<ThreadClaim<W>> {
        let mut state = self.lock();
        if std::mem::replace(&mut state.thread_claimed, true) {
            return None;
        }
        Some(ThreadClaim(Arc::clone(self)))
    }

    /// End the lane's thread (the service is going away).
    pub(super) fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Relaxed);
        // Under the lock, so that a lane about to wait sees the flag or is woken.
        let _state = self.lock();
        self.wake.notify_all();
    }

    fn is_shut_down(&self) -> bool {
        self.shutdown.load(Ordering::Relaxed)
    }

    /// Test-only: block until no thread holds the claim.
    #[cfg(test)]
    pub(super) fn wait_for_thread_to_end(&self) {
        let mut state = self.lock();
        while state.thread_claimed {
            state = self.wake.wait(state).unwrap();
        }
    }

    /// The next step: a priority item first, then the open run's. Blocks while there is none;
    /// `None` once shut down.
    /// With `block` false, `None` also when there is nothing to do right now (a test drives
    /// the lane on its own thread to the end of its queues).
    fn next_step_or(&self, block: bool) -> Option<Step<W>> {
        let mut state = self.lock();
        loop {
            if self.is_shut_down() {
                return None;
            }
            if let Some(item) = state.priority.pop_front() {
                state.in_hand = true;
                return Some(Step::Item(Item::Priority(item)));
            }
            match state.run.as_mut().map(VecDeque::pop_front) {
                Some(Some(item)) => {
                    state.in_hand = true;
                    return Some(Step::Item(Item::Backfill(item)));
                }
                Some(None) => {
                    state.run = None;
                    state.in_hand = true;
                    let end = state.cut_short.take().unwrap_or(RunEnd::Finished);
                    return Some(Step::RunEnded(end));
                }
                None if !block => return None,
                None => state = self.wake.wait(state).unwrap(),
            }
        }
    }

    /// The lane's loop, on the lane's thread until [`shutdown`](Self::shutdown): `each` does
    /// the work of an item, `run_ended` is told (how it ended) when a run has no items left,
    /// which is after the last item's pacing.
    pub(super) fn work(&self, each: impl FnMut(Item<W>), run_ended: impl FnMut(RunEnd)) {
        self.work_with(true, each, run_ended);
    }

    /// Test-only: [`work`](Self::work) on the calling thread until the queues are empty,
    /// so that a test needs no thread of the lane and no waiting.
    #[cfg(test)]
    pub(super) fn work_until_idle(&self, each: impl FnMut(Item<W>), run_ended: impl FnMut(RunEnd)) {
        self.work_with(false, each, run_ended);
    }

    fn work_with(
        &self,
        block: bool,
        mut each: impl FnMut(Item<W>),
        mut run_ended: impl FnMut(RunEnd),
    ) {
        while let Some(step) = self.next_step_or(block) {
            match step {
                Step::Item(item) => self.work_item(item, &mut each),
                Step::RunEnded(end) => run_ended(end),
            }
            self.lock().in_hand = false;
            self.wake.notify_all();
        }
    }

    /// Test-only: block until the queues are empty, no run is open and no step is in hand
    /// (a condition, not a sleep): what a test waits for when a thread works the lane.
    #[cfg(test)]
    pub(super) fn wait_until_drained(&self) {
        let mut state = self.lock();
        while !(state.priority.is_empty() && state.run.is_none() && !state.in_hand) {
            state = self.wake.wait(state).unwrap();
        }
    }

    fn work_item(&self, item: Item<W>, each: &mut impl FnMut(Item<W>)) {
        // A cancel reaches the waits and sleeps of the run's items only; the end of the
        // lane reaches all of them.
        let cancellable = matches!(item, Item::Backfill(_));
        let interrupted = || self.is_shut_down() || (cancellable && self.run_cancelled());

        self.gate.wait_idle(&interrupted);
        if interrupted() {
            // Cancelled (or the lane ended) while it waited: it was not started, so it is
            // not done.
            return;
        }
        let started = self.clock.now();
        each(item);
        let work = self.clock.now().saturating_sub(started);
        let sleep = self.pacing.duty_sleep(work, self.verdicts.verdict());
        self.clock.sleep(sleep, &interrupted);
    }
}

/// Fakes for the tests of the lane and of the services that run one.
#[cfg(test)]
pub(super) mod test_support {
    use super::*;

    /// Always the same verdict.
    pub(in crate::service) struct FixedVerdict(Mutex<Verdict>);

    impl FixedVerdict {
        pub(in crate::service) fn new(verdict: Verdict) -> Self {
            Self(Mutex::new(verdict))
        }
    }

    impl PlaybackVerdicts for FixedVerdict {
        fn verdict(&self) -> Verdict {
            *self.0.lock().unwrap()
        }
    }

    /// Time that only moves when someone sleeps or says so; remembers every sleep.
    #[derive(Default)]
    pub(in crate::service) struct VirtualClock {
        now: Mutex<Duration>,
        sleeps: Mutex<Vec<Duration>>,
    }

    impl VirtualClock {
        pub(in crate::service) fn sleeps(&self) -> Vec<Duration> {
            self.sleeps.lock().unwrap().clone()
        }

        /// Time passes, as it does while an item is worked.
        pub(in crate::service) fn advance(&self, d: Duration) {
            *self.now.lock().unwrap() += d;
        }
    }

    impl LaneClock for VirtualClock {
        fn now(&self) -> Duration {
            *self.now.lock().unwrap()
        }

        fn sleep(&self, d: Duration, _interrupted: &dyn Fn() -> bool) {
            self.sleeps.lock().unwrap().push(d);
            self.advance(d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use rstest::rstest;

    /// Run `body` on a thread of its own and fail if it has not finished in two minutes: no
    /// test blocks without bound. A hang guard, never a measure of time.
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

    /// A gate that logs that it was asked (into the log the items go to).
    struct LoggedGate(Arc<Mutex<Vec<String>>>);

    impl ConversionGate for LoggedGate {
        fn wait_idle(&self, _interrupted: &dyn Fn() -> bool) {
            self.0.lock().unwrap().push("gate".into());
        }
    }

    struct OpenGate;

    impl ConversionGate for OpenGate {
        fn wait_idle(&self, _interrupted: &dyn Fn() -> bool) {}
    }

    type TestLane = Lane<&'static str>;

    fn lane_over(
        verdict: Verdict,
        gate: Arc<dyn ConversionGate>,
    ) -> (Arc<TestLane>, Arc<VirtualClock>) {
        let clock = Arc::new(VirtualClock::default());
        let config = IdentityLaneConfig::fake(
            Arc::new(FixedVerdict::new(verdict)),
            Arc::<VirtualClock>::clone(&clock),
        );
        (Arc::new(Lane::new(config, gate)), clock)
    }

    fn lane() -> Arc<TestLane> {
        lane_over(Verdict::Idle, Arc::new(OpenGate)).0
    }

    /// What `work` handed out, in order, and how each run ended.
    #[derive(Debug, Default, PartialEq)]
    struct Seen {
        items: Vec<Item<&'static str>>,
        ended: Vec<RunEnd>,
    }

    /// Drive the lane's loop. `each` may act on the lane (cancel, enqueue); `after_run` may
    /// open another run, and shuts the lane down when it has nothing more to do.
    fn drive(
        lane: &Arc<TestLane>,
        mut each: impl FnMut(&Item<&'static str>),
        mut after_run: impl FnMut(&TestLane, usize),
    ) -> Seen {
        let seen = Mutex::new(Seen::default());
        lane.work(
            |item| {
                each(&item);
                seen.lock().unwrap().items.push(item);
            },
            |cancelled| {
                let mut seen = seen.lock().unwrap();
                seen.ended.push(cancelled);
                after_run(lane, seen.ended.len());
            },
        );
        seen.into_inner().unwrap()
    }

    fn shut_down_after(runs: usize) -> impl FnMut(&TestLane, usize) {
        move |lane, ended| {
            if ended == runs {
                lane.shutdown();
            }
        }
    }

    #[test]
    fn items_come_out_in_arrival_order_across_runs() {
        let lane = lane();
        lane.open_run(vec!["a1", "a2"]).unwrap();
        let seen = drive(
            &lane,
            |_| {},
            |lane, ended| {
                if ended == 1 {
                    lane.open_run(vec!["b1"]).unwrap();
                } else {
                    lane.shutdown();
                }
            },
        );
        assert_eq!(
            seen.items,
            vec![
                Item::Backfill("a1"),
                Item::Backfill("a2"),
                Item::Backfill("b1")
            ]
        );
        assert_eq!(seen.ended, vec![RunEnd::Finished, RunEnd::Finished]);
    }

    #[test]
    fn a_run_without_items_ends_at_once() {
        let lane = lane();
        lane.open_run(vec![]).unwrap();
        let seen = drive(&lane, |_| {}, shut_down_after(1));
        assert_eq!(
            seen,
            Seen {
                items: vec![],
                ended: vec![RunEnd::Finished]
            }
        );
    }

    #[test]
    fn a_stopped_run_ends_stopped_and_a_cancel_after_the_stop_does_not_change_that() {
        let lane = lane();
        lane.open_run(vec!["a1", "a2"]).unwrap();
        let seen = drive(
            &lane,
            |item| {
                if *item == Item::Backfill("a1") {
                    lane.stop_run();
                    lane.cancel_run();
                }
            },
            shut_down_after(1),
        );
        assert_eq!(seen.items, vec![Item::Backfill("a1")]);
        assert_eq!(seen.ended, vec![RunEnd::Stopped]);
    }

    #[test]
    fn a_stop_does_not_carry_over_to_the_next_run() {
        let lane = lane();
        lane.open_run(vec!["a1"]).unwrap();
        let seen = drive(
            &lane,
            |item| {
                if *item == Item::Backfill("a1") {
                    lane.stop_run();
                }
            },
            |lane, ended| {
                if ended == 1 {
                    lane.open_run(vec!["b1"]).unwrap();
                } else {
                    lane.shutdown();
                }
            },
        );
        assert_eq!(seen.ended, vec![RunEnd::Stopped, RunEnd::Finished]);
    }

    #[test]
    fn cancelling_drops_the_runs_queued_items_and_the_run_ends_cancelled() {
        let lane = lane();
        lane.open_run(vec!["a1", "a2", "a3"]).unwrap();
        let seen = drive(
            &lane,
            |item| {
                if *item == Item::Backfill("a1") {
                    lane.cancel_run();
                }
            },
            shut_down_after(1),
        );
        assert_eq!(seen.items, vec![Item::Backfill("a1")]);
        assert_eq!(seen.ended, vec![RunEnd::Cancelled]);
    }

    #[test]
    fn a_cancel_does_not_carry_over_to_the_next_run() {
        let lane = lane();
        lane.open_run(vec!["a1", "a2"]).unwrap();
        let seen = drive(
            &lane,
            |item| {
                if *item == Item::Backfill("a1") {
                    lane.cancel_run();
                }
            },
            |lane, ended| {
                if ended == 1 {
                    lane.open_run(vec!["b1"]).unwrap();
                } else {
                    lane.shutdown();
                }
            },
        );
        assert_eq!(seen.items, vec![Item::Backfill("a1"), Item::Backfill("b1")]);
        assert_eq!(seen.ended, vec![RunEnd::Cancelled, RunEnd::Finished]);
    }

    #[test]
    fn a_priority_item_queued_mid_run_comes_before_the_runs_next_item() {
        let lane = lane();
        lane.open_run(vec!["a1", "a2"]).unwrap();
        let seen = drive(
            &lane,
            |item| {
                if *item == Item::Backfill("a1") {
                    lane.enqueue_priority("p1");
                }
            },
            shut_down_after(1),
        );
        assert_eq!(
            seen.items,
            vec![
                Item::Backfill("a1"),
                Item::Priority("p1"),
                Item::Backfill("a2")
            ]
        );
    }

    #[test]
    fn a_priority_item_survives_a_cancel_of_the_run() {
        let lane = lane();
        lane.open_run(vec!["a1", "a2"]).unwrap();
        let seen = drive(
            &lane,
            |item| {
                if *item == Item::Backfill("a1") {
                    lane.enqueue_priority("p1");
                    lane.cancel_run();
                }
            },
            shut_down_after(1),
        );
        assert_eq!(seen.items, vec![Item::Backfill("a1"), Item::Priority("p1")]);
        assert_eq!(seen.ended, vec![RunEnd::Cancelled]);
    }

    #[test]
    fn priority_items_work_with_no_run_open() {
        let lane = lane();
        lane.enqueue_priority("p1");
        let seen = drive(&lane, |_| lane.shutdown(), |_, _| {});
        assert_eq!(seen.items, vec![Item::Priority("p1")]);
        assert!(seen.ended.is_empty());
    }

    #[test]
    fn the_gate_is_asked_before_each_item_and_not_for_the_end_of_a_run() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let (lane, _) = lane_over(Verdict::Idle, Arc::new(LoggedGate(Arc::clone(&log))));
        lane.open_run(vec!["a1", "a2"]).unwrap();
        drive(
            &lane,
            |item| {
                if let Item::Backfill(name) = item {
                    log.lock().unwrap().push((*name).into());
                }
            },
            |lane, _| {
                log.lock().unwrap().push("ended".into());
                lane.shutdown();
            },
        );
        assert_eq!(
            *log.lock().unwrap(),
            vec!["gate", "a1", "gate", "a2", "ended"]
        );
    }

    /// A gate that cancels the run while the lane waits at it.
    struct CancellingGate(Mutex<Option<Arc<TestLane>>>);

    impl ConversionGate for CancellingGate {
        fn wait_idle(&self, _interrupted: &dyn Fn() -> bool) {
            if let Some(lane) = self.0.lock().unwrap().as_ref() {
                lane.cancel_run();
            }
        }
    }

    #[test]
    fn an_item_whose_run_is_cancelled_while_it_waits_is_dropped_not_worked() {
        let gate = Arc::new(CancellingGate(Mutex::new(None)));
        let (lane, _) = lane_over(Verdict::Idle, gate.clone());
        *gate.0.lock().unwrap() = Some(Arc::clone(&lane));
        lane.open_run(vec!["a1"]).unwrap();
        let seen = drive(&lane, |_| {}, shut_down_after(1));
        assert_eq!(
            seen,
            Seen {
                items: vec![],
                ended: vec![RunEnd::Cancelled]
            }
        );
        // Not a cycle that keeps the lane alive past the test.
        *gate.0.lock().unwrap() = None;
    }

    #[rstest]
    #[case::idle(Verdict::Idle, 1)]
    #[case::playing(Verdict::Playing, 3)]
    #[case::no_answer(Verdict::Unreachable, 3)]
    fn the_sleep_after_an_item_is_the_work_time_times_the_factor_of_the_verdict(
        #[case] verdict: Verdict,
        #[case] factor: u32,
    ) {
        let (lane, clock) = lane_over(verdict, Arc::new(OpenGate));
        let work = Duration::from_millis(200);
        lane.open_run(vec!["a1", "a2"]).unwrap();

        drive(&lane, |_| clock.advance(work), shut_down_after(1));

        // The clock moves on by the sleep: the second item's work time is its own.
        assert_eq!(clock.sleeps(), vec![work * factor, work * factor]);
    }

    #[rstest]
    #[case::idle(Verdict::Idle, 500)]
    #[case::playing(Verdict::Playing, 100)]
    #[case::no_answer(Verdict::Unreachable, 100)]
    fn configured_factors_reach_the_pacing(#[case] verdict: Verdict, #[case] want_ms: u64) {
        let clock = Arc::new(VirtualClock::default());
        let mut config = IdentityLaneConfig::fake(
            Arc::new(FixedVerdict::new(verdict)),
            Arc::<VirtualClock>::clone(&clock),
        );
        config.pacing = IdentityPacing {
            idle: "2.5".parse().unwrap(),
            playing: "0.5".parse().unwrap(),
        };
        let lane = Arc::new(Lane::<&str>::new(config, Arc::new(OpenGate)));
        lane.open_run(vec!["a1"]).unwrap();

        drive(
            &lane,
            |_| clock.advance(Duration::from_millis(200)),
            shut_down_after(1),
        );

        assert_eq!(clock.sleeps(), vec![Duration::from_millis(want_ms)]);
    }

    #[test]
    fn a_very_quick_item_still_sleeps_the_minimum() {
        let (lane, clock) = lane_over(Verdict::Idle, Arc::new(OpenGate));
        lane.open_run(vec!["a1"]).unwrap();
        drive(&lane, |_| {}, shut_down_after(1));
        assert_eq!(clock.sleeps(), vec![MIN_DUTY_SLEEP]);
    }

    #[test]
    fn the_default_factors_are_the_named_constants() {
        let pacing = IdentityPacing::default();
        assert_eq!(pacing.idle.get(), DEFAULT_IDLE_DUTY_FACTOR);
        assert_eq!(pacing.playing.get(), DEFAULT_PLAYBACK_DUTY_FACTOR);
    }

    #[rstest]
    #[case::negative("-1")]
    #[case::not_a_number("NaN")]
    #[case::infinite("inf")]
    #[case::text("fast")]
    #[case::empty("")]
    fn a_factor_that_is_not_finite_and_non_negative_is_refused(#[case] text: &str) {
        let error = text.parse::<DutyFactor>().unwrap_err();
        assert!(
            error.to_string().contains("finite number, 0 or more"),
            "{error}"
        );
    }

    #[test]
    fn zero_is_a_valid_factor_and_an_enormous_one_is_capped() {
        assert_eq!("0".parse::<DutyFactor>().unwrap().get(), 0.0);
        let pacing = IdentityPacing {
            idle: "1e300".parse().unwrap(),
            playing: DutyFactor::new(0.0).unwrap(),
        };
        assert_eq!(
            pacing.duty_sleep(Duration::from_secs(1), Verdict::Idle),
            MAX_DUTY_SLEEP
        );
        assert_eq!(
            pacing.duty_sleep(Duration::from_secs(1), Verdict::Playing),
            Duration::ZERO
        );
    }

    #[test]
    fn a_duty_factor_prints_as_the_number_it_holds() {
        assert_eq!(DutyFactor::new(2.5).unwrap().to_string(), "2.5");
        assert_eq!(" 3 ".parse::<DutyFactor>().unwrap().get(), 3.0);
    }

    #[test]
    fn a_sleep_is_cut_short_by_an_interrupt() {
        bounded(|| {
            let clock = SystemClock {
                start: std::time::Instant::now(),
            };
            // Returning at all is the assertion: the hang guard fails it otherwise.
            clock.sleep(Duration::from_secs(3600), &|| true);
            clock.sleep(Duration::ZERO, &|| false);
        });
    }

    /// Records what the interrupt said at the time of each sleep.
    struct InterruptSpy(Mutex<Vec<bool>>);

    impl LaneClock for InterruptSpy {
        fn now(&self) -> Duration {
            Duration::ZERO
        }

        fn sleep(&self, _d: Duration, interrupted: &dyn Fn() -> bool) {
            self.0.lock().unwrap().push(interrupted());
        }
    }

    #[test]
    fn the_end_of_the_lane_interrupts_the_pacing_sleep() {
        let spy = Arc::new(InterruptSpy(Mutex::new(Vec::new())));
        let config = IdentityLaneConfig::fake(
            Arc::new(FixedVerdict::new(Verdict::Idle)),
            Arc::<InterruptSpy>::clone(&spy),
        );
        let lane = Arc::new(Lane::<&str>::new(config, Arc::new(OpenGate)));
        lane.open_run(vec!["a1"]).unwrap();

        drive(&lane, |_| lane.shutdown(), |_, _| {});

        assert_eq!(*spy.0.lock().unwrap(), vec![true]);
    }

    #[test]
    fn a_second_run_cannot_open_while_one_is_open() {
        let lane = lane();
        lane.open_run(vec!["a1"]).unwrap();
        assert_eq!(lane.open_run(vec!["b1"]), Err(RunAlreadyOpen));
        // The open run is untouched.
        let seen = drive(&lane, |_| {}, shut_down_after(1));
        assert_eq!(seen.items, vec![Item::Backfill("a1")]);
    }

    #[test]
    fn only_one_thread_holds_the_claim_until_it_is_dropped() {
        let lane = lane();
        let claim = lane.claim_thread().expect("the first claim");
        assert!(lane.claim_thread().is_none());
        drop(claim);
        assert!(lane.claim_thread().is_some());
    }

    #[test]
    fn a_thread_that_panics_gives_up_its_claim() {
        bounded(|| {
            let lane = lane();
            let claim = lane.claim_thread().unwrap();
            let thread = std::thread::spawn(move || {
                let _claim = claim;
                panic!("the lane thread died");
            });
            assert!(thread.join().is_err());
            lane.wait_for_thread_to_end();
            assert!(lane.claim_thread().is_some(), "a new thread may start");
        });
    }

    #[test]
    fn shutting_down_ends_a_lane_that_waits_for_work() {
        bounded(|| {
            let lane = lane();
            let claim = lane.claim_thread().unwrap();
            let thread = {
                let lane = Arc::clone(&lane);
                std::thread::spawn(move || {
                    let _claim = claim;
                    lane.work(|_| {}, |_| {});
                })
            };
            lane.shutdown();
            thread.join().unwrap();
            lane.wait_for_thread_to_end();
        });
    }

    #[test]
    fn a_probe_of_a_playback_that_is_not_there_says_unreachable() {
        bounded(|| {
            let dir = tempfile::tempdir().unwrap();
            let address = format!("ipc://{}", dir.path().join("no-playback.sock").display());
            let probed = ProbedPlayback::connect(&address, dir.path().join("no-spool"));
            assert_eq!(probed.verdict(), Verdict::Unreachable);
        });
    }

    #[test]
    fn a_recording_capture_counts_as_playing_without_asking_playback() {
        bounded(|| {
            let dir = tempfile::tempdir().unwrap();
            let session = dir.path().join("spool").join("20261205T101500Z");
            std::fs::create_dir_all(&session).unwrap();
            wav_parts::SessionManifest {
                format: wav_parts::PcmFormat::new(48_000, 2, 24).unwrap(),
                cap: wav_parts::PartCap::default(),
                parts: vec![],
                state: wav_parts::SessionState::Recording,
                started_at: None,
            }
            .write_atomic(&session.join("manifest.json"))
            .unwrap();
            let address = format!("ipc://{}", dir.path().join("no-playback.sock").display());
            let probed = ProbedPlayback::connect(&address, dir.path().join("spool"));
            // Playback is not there, which alone would say `Unreachable`.
            assert_eq!(probed.verdict(), Verdict::Playing);
        });
    }
}
