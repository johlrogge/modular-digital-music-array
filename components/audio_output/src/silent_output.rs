//! An output that plays to nobody (ADR-064 §6).
//!
//! The node still plays when its speaker cannot be used: this output pulls the
//! mixer ring through the same [`render`] the PipeWire callback runs, at the
//! pace of a monotonic clock, and throws the result away. Pause, flush, drain,
//! `consumed_total`, the heartbeat and mute therefore behave as they do on a
//! device, and the position advances in real time.
//!
//! Catch-up only consumes what is in the ring, so after a long suspend the
//! position does not catch up to wall time; `is_drained` may be briefly true
//! mid-track (harmless: the engine's `finished` also needs the track finished).

use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use ringbuf::HeapConsumer;
use tracing::info;

use crate::pipewire_output::{
    flush_ring, initial_gain, render, FlushOutcome, OutputShared, PlayoutMonitor, StartError,
    DEFAULT_CHANNELS,
};

/// Frames rendered per step, at most.
const QUANTUM_FRAMES: u64 = 1024;
/// Steps per second at the least, so a step is never longer than 20 ms and a
/// flush is answered within one, whatever the rate.
const MIN_STEPS_PER_SECOND: u64 = 50;

/// Frames per step at `rate`.
fn quantum_frames(rate: u32) -> u64 {
    QUANTUM_FRAMES
        .min(u64::from(rate) / MIN_STEPS_PER_SECOND)
        .max(1)
}

/// How far behind the clock the output may fall and still catch up by
/// rendering faster than real time: one second. Further behind (the process
/// was suspended) the lost time is forgotten.
const CATCH_UP: Duration = Duration::from_secs(1);

/// What the clock says is owed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Due {
    /// Frames to render now (never more than the cap).
    pub frames: u64,
    /// More than the cap was owed: the time beyond it is to be forgotten.
    pub rebase: bool,
}

/// Frames the clock owes at `now`: those that fit between `start` and `now` at
/// `rate`, less `rendered`. Deadline based, so rounding never accumulates: the
/// frame count comes from the elapsed time, not from summed sleeps. At most
/// `cap` frames are owed at once; more is a `rebase`.
pub fn frames_due(start: Instant, now: Instant, rate: u32, rendered: u64, cap: u64) -> Due {
    let elapsed = now.saturating_duration_since(start).as_nanos();
    let elapsed_frames = elapsed * u128::from(rate) / 1_000_000_000;
    let owed = u64::try_from(elapsed_frames)
        .unwrap_or(u64::MAX)
        .saturating_sub(rendered);
    Due {
        frames: owed.min(cap),
        rebase: owed > cap,
    }
}

/// The time at which `frames` frames have been due since `start`.
fn deadline_of(start: Instant, frames: u64, rate: u32) -> Instant {
    let nanos = u128::from(frames) * 1_000_000_000 / u128::from(rate);
    start + Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

/// Keeps time: how many frames have been rendered since the clock started.
#[derive(Debug)]
struct PaceClock {
    start: Instant,
    rate: u32,
    rendered: u64,
}

impl PaceClock {
    fn new(start: Instant, rate: u32) -> Self {
        Self {
            start,
            rate,
            rendered: 0,
        }
    }

    /// Frames to render at `now`. Falling more than [`CATCH_UP`] behind starts
    /// the clock over, so exactly the catch-up is owed.
    fn due(&mut self, now: Instant) -> u64 {
        let cap = u64::try_from(CATCH_UP.as_nanos() * u128::from(self.rate) / 1_000_000_000)
            .unwrap_or(u64::MAX);
        let due = frames_due(self.start, now, self.rate, self.rendered, cap);
        if due.rebase {
            // Count the catch-up as the time just gone by.
            self.start = now.checked_sub(CATCH_UP).unwrap_or(now);
            self.rendered = 0;
            return frames_due(self.start, now, self.rate, 0, cap).frames;
        }
        due.frames
    }

    fn advance(&mut self, frames: u64) {
        self.rendered += frames;
    }

    /// When `frames` more frames are due.
    fn when_due(&self, frames: u64) -> Instant {
        deadline_of(self.start, self.rendered + frames, self.rate)
    }
}

/// Renders what is due, a step at a time. Owns everything the thread needs, so
/// tests drive it with synthetic instants.
struct Renderer {
    consumer: HeapConsumer<f32>,
    monitor: Arc<PlayoutMonitor>,
    shared: OutputShared,
    prev_gain: f32,
    scratch: Vec<f32>,
    clock: PaceClock,
    quantum: u64,
}

impl Renderer {
    fn new(
        consumer: HeapConsumer<f32>,
        monitor: Arc<PlayoutMonitor>,
        shared: OutputShared,
        rate: u32,
        start: Instant,
    ) -> Self {
        let quantum = quantum_frames(rate);
        Self {
            consumer,
            monitor,
            prev_gain: initial_gain(&shared),
            shared,
            scratch: vec![0.0; quantum as usize * DEFAULT_CHANNELS as usize],
            clock: PaceClock::new(start, rate),
            quantum,
        }
    }

    /// Render every whole step that is due at `now`; returns how many.
    fn run_due(&mut self, now: Instant) -> u64 {
        let mut due = self.clock.due(now);
        let mut steps = 0;
        while due >= self.quantum {
            // What was rendered is the point of `render` and is thrown away.
            let _ = render(
                &mut self.consumer,
                &mut self.scratch,
                &self.monitor,
                &self.shared,
                &mut self.prev_gain,
            );
            self.clock.advance(self.quantum);
            due -= self.quantum;
            steps += 1;
        }
        steps
    }

    /// When the next step is due.
    fn next_step_at(&self) -> Instant {
        self.clock.when_due(self.quantum)
    }
}

/// The output that plays to nobody. Same surface as `PipewireOutput`.
pub struct SilentOutput {
    monitor: Arc<PlayoutMonitor>,
    stop: Arc<AtomicBool>,
    /// Returns the ring consumer when the thread ends.
    thread: Option<thread::JoinHandle<Option<HeapConsumer<f32>>>>,
}

impl SilentOutput {
    /// Start rendering `consumer` at `rate` frames per second.
    pub fn new(
        consumer: HeapConsumer<f32>,
        shared: OutputShared,
        rate: NonZeroU32,
    ) -> Result<Self, StartError> {
        let rate = rate.get();
        let monitor = Arc::new(PlayoutMonitor::new());
        let stop = Arc::new(AtomicBool::new(false));
        let stop_for_thread = stop.clone();
        // The renderer (and with it the consumer) is sent once the thread
        // exists, so a failed spawn still has the consumer to hand back.
        let (renderer_tx, renderer_rx) = mpsc::sync_channel::<Renderer>(1);
        let spawned = thread::Builder::new()
            .name("mdma-silent-output".to_string())
            .spawn(move || {
                let mut renderer = renderer_rx.recv().ok()?;
                while !stop_for_thread.load(Ordering::Acquire) {
                    let now = Instant::now();
                    renderer.run_due(now);
                    thread::park_timeout(renderer.next_step_at().saturating_duration_since(now));
                }
                Some(renderer.consumer)
            });
        match spawned {
            Ok(handle) => {
                let renderer =
                    Renderer::new(consumer, monitor.clone(), shared, rate, Instant::now());
                // Capacity 1 and a single send: never blocks. A thread that
                // is already gone shows as a missing consumer at shutdown.
                let _ = renderer_tx.send(renderer);
                info!("Silent output started at {rate} Hz");
                Ok(Self {
                    monitor,
                    stop,
                    thread: Some(handle),
                })
            }
            Err(e) => Err(StartError {
                error: crate::AudioOutputError::AudioDevice(format!(
                    "the silent output thread did not start: {e}"
                )),
                consumer: Some(consumer),
            }),
        }
    }

    /// Drain the mixer ring, as [`PipewireOutput::flush`](crate::PipewireOutput::flush)
    /// does, with the same request and acknowledge protocol. There is no
    /// stream of buffers in flight to flush besides.
    pub fn flush(&self) {
        let alive = || self.thread.as_ref().is_some_and(|t| !t.is_finished());
        // A thread that has ended or a flush that timed out is logged by `flush_ring`.
        let _: FlushOutcome = flush_ring(&self.monitor, alive);
    }

    /// True when everything it was given has been played out; see
    /// [`PlayoutMonitor`].
    pub fn is_drained(&self) -> bool {
        self.monitor.is_drained()
    }

    /// Stop and take the ring consumer back. `None` if the thread panicked.
    pub fn shutdown(mut self) -> Option<HeapConsumer<f32>> {
        self.stop_thread()
    }

    fn stop_thread(&mut self) -> Option<HeapConsumer<f32>> {
        self.stop.store(true, Ordering::Release);
        let handle = self.thread.take()?;
        handle.thread().unpark();
        handle.join().ok().flatten()
    }
}

impl Drop for SilentOutput {
    fn drop(&mut self) {
        let _ = self.stop_thread();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ringbuf::{HeapProducer, HeapRb};

    const RATE: u32 = 48_000;

    fn hz(rate: u32) -> NonZeroU32 {
        crate::test_support::hz(rate)
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn shared() -> OutputShared {
        OutputShared::new(Arc::new(AtomicBool::new(false)))
    }

    fn ring(samples: usize, value: f32) -> (HeapProducer<f32>, HeapConsumer<f32>) {
        let (mut producer, consumer) = HeapRb::<f32>::new(samples.max(1) + 4096).split();
        for _ in 0..samples {
            producer.push(value).unwrap();
        }
        (producer, consumer)
    }

    fn renderer(consumer: HeapConsumer<f32>, shared: &OutputShared, start: Instant) -> Renderer {
        Renderer::new(
            consumer,
            Arc::new(PlayoutMonitor::new()),
            shared.clone(),
            RATE,
            start,
        )
    }

    #[test]
    fn frames_are_due_by_the_clock() {
        let t0 = Instant::now();
        let due = |after: Duration| frames_due(t0, t0 + after, RATE, 0, RATE.into());
        assert_eq!(due(Duration::ZERO).frames, 0);
        assert_eq!(due(ms(21)).frames, 1_008);
        assert_eq!(due(ms(1_000)).frames, 48_000);
        assert!(
            !due(ms(1_000)).rebase,
            "owing exactly the cap is not behind"
        );
    }

    #[test]
    fn what_was_rendered_is_not_due_again() {
        let t0 = Instant::now();
        let due = frames_due(t0, t0 + ms(100), RATE, 4_000, 48_000);
        assert_eq!(due.frames, 800);
    }

    #[test]
    fn more_than_the_cap_is_capped_and_rebased() {
        let t0 = Instant::now();
        let due = frames_due(t0, t0 + ms(3_000), RATE, 0, 48_000);
        assert_eq!(
            due,
            Due {
                frames: 48_000,
                rebase: true
            }
        );
    }

    #[test]
    fn a_clock_that_went_backwards_owes_nothing() {
        let t0 = Instant::now();
        assert_eq!(frames_due(t0 + ms(5), t0, RATE, 0, 48_000).frames, 0);
    }

    #[test]
    fn the_clock_does_not_drift_over_a_long_run() {
        let t0 = Instant::now();
        let mut clock = PaceClock::new(t0, 44_100);
        let quantum = quantum_frames(44_100);
        // Seven hours in uneven 7 ms steps: summed sleeps would drift here.
        let steps: u64 = 7 * 3_600 * 1_000 / 7;
        for i in 1..=steps {
            let now = t0 + ms(i * 7);
            let mut due = clock.due(now);
            while due >= quantum {
                clock.advance(quantum);
                due -= quantum;
            }
        }
        let elapsed_frames = steps * 7 * 44_100 / 1_000;
        let expected = elapsed_frames / quantum * quantum;
        assert_eq!(clock.rendered, expected);
    }

    #[test]
    fn a_suspended_process_catches_up_a_second_and_forgets_the_rest() {
        let t0 = Instant::now();
        let mut clock = PaceClock::new(t0, RATE);
        assert_eq!(clock.due(t0 + ms(600)), 28_800);
        clock.advance(28_800);
        let later = t0 + ms(3_600_000);
        assert_eq!(clock.due(later), 48_000, "one second of catching up");
        clock.advance(48_000);
        assert_eq!(clock.due(later), 0, "the lost time is forgotten");
        assert_eq!(clock.due(later + ms(100)), 4_800, "and time goes on");
    }

    #[test]
    fn the_next_step_is_due_at_its_deadline() {
        let t0 = Instant::now();
        let (_p, c) = ring(0, 0.0);
        let mut r = renderer(c, &shared(), t0);
        assert_eq!(r.quantum, 960, "20 ms at 48 kHz");
        assert_eq!(r.next_step_at(), t0 + ms(20));
        assert_eq!(r.run_due(t0 + ms(19)), 0);
        assert_eq!(r.run_due(t0 + ms(20)), 1);
        assert_eq!(r.next_step_at(), t0 + ms(40));
    }

    #[test]
    fn a_step_is_at_most_1024_frames() {
        assert_eq!(quantum_frames(96_000), 1_024);
        assert_eq!(quantum_frames(192_000), 1_024);
        assert_eq!(quantum_frames(8_000), 160);
        assert_eq!(quantum_frames(1), 1);
    }

    #[test]
    fn rendering_consumes_the_ring_counts_and_beats() {
        let t0 = Instant::now();
        let s = shared();
        let (_p, c) = ring(4 * 960 * 2, 0.5);
        let mut r = renderer(c, &s, t0);
        assert_eq!(r.run_due(t0 + ms(80)), 4);
        assert_eq!(s.consumed_total.load(Ordering::Acquire), 4 * 960 * 2);
        assert_eq!(s.callbacks.load(Ordering::Acquire), 4);
        assert!(r.consumer.is_empty());
    }

    #[test]
    fn paused_consumes_nothing_but_beats() {
        let t0 = Instant::now();
        let s = shared();
        s.paused.store(true, Ordering::Release);
        let (_p, c) = ring(2_000, 0.5);
        let mut r = renderer(c, &s, t0);
        r.run_due(t0 + ms(100));
        assert_eq!(s.consumed_total.load(Ordering::Acquire), 0);
        assert_eq!(s.callbacks.load(Ordering::Acquire), 5);
        assert_eq!(r.consumer.len(), 2_000);
        assert!(!r.monitor.is_drained(), "a paused output never drains");
    }

    #[test]
    fn muted_renders_zeros_and_still_consumes() {
        let t0 = Instant::now();
        let s = shared();
        s.muted.store(true, Ordering::Release);
        let (_p, c) = ring(960 * 2, 0.5);
        let mut r = renderer(c, &s, t0);
        r.prev_gain = initial_gain(&s);
        r.run_due(t0 + ms(20));
        assert!(r.scratch.iter().all(|v| v.to_bits() == 0));
        assert_eq!(s.consumed_total.load(Ordering::Acquire), 960 * 2);
    }

    #[test]
    fn a_flush_is_serviced_and_acknowledged_by_the_next_step() {
        let t0 = Instant::now();
        let s = shared();
        let (_p, c) = ring(5_000, 0.5);
        let mut r = renderer(c, &s, t0);
        let generation = r.monitor.request_flush();
        assert!(!r.monitor.flush_acked(generation));
        r.run_due(t0 + ms(20));
        assert!(r.monitor.flush_acked(generation));
        assert_eq!(r.monitor.last_flush_drained(), 5_000);
        assert_eq!(s.consumed_total.load(Ordering::Acquire), 5_000);
    }

    #[test]
    fn an_empty_ring_drains_after_the_silent_steps() {
        let t0 = Instant::now();
        let (_p, c) = ring(0, 0.0);
        let mut r = renderer(c, &shared(), t0);
        assert!(!r.monitor.is_drained(), "a fresh output is not drained");
        r.run_due(t0 + ms(40));
        assert!(r.monitor.is_drained());
    }

    /// Wait for `done`, up to a generous deadline that only a broken thread
    /// reaches.
    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "never reached {what}");
            thread::sleep(ms(1));
        }
    }

    #[test]
    fn the_thread_plays_the_ring_out_and_is_then_drained() {
        let s = shared();
        let (_p, c) = ring(2 * 1_024 * 2, 0.5);
        let output = SilentOutput::new(c, s.clone(), hz(96_000)).expect("start");
        wait_for("the ring consumed", || {
            s.consumed_total.load(Ordering::Acquire) == 2 * 1_024 * 2
        });
        wait_for("drained", || output.is_drained());
        assert!(s.callbacks.load(Ordering::Acquire) >= 2);
    }

    #[test]
    fn flushing_a_paused_thread_empties_the_ring() {
        let s = shared();
        s.paused.store(true, Ordering::Release);
        let (_p, c) = ring(3_000, 0.5);
        let output = SilentOutput::new(c, s.clone(), hz(96_000)).expect("start");
        // The request and the wait are `flush` without its 100 ms give-up, so
        // the test does not depend on how soon the thread is scheduled.
        let generation = output.monitor.request_flush();
        wait_for("the flush acknowledged", || {
            output.monitor.flush_acked(generation)
        });
        assert_eq!(s.consumed_total.load(Ordering::Acquire), 3_000);
        let consumer = output.shutdown().expect("the consumer comes home");
        assert!(consumer.is_empty());
    }

    #[test]
    fn shutdown_returns_the_consumer_with_what_was_not_played() {
        let s = shared();
        s.paused.store(true, Ordering::Release);
        let (_p, c) = ring(100, 0.5);
        let output = SilentOutput::new(c, s, hz(48_000)).expect("start");
        let consumer = output.shutdown().expect("the consumer comes home");
        assert_eq!(consumer.len(), 100);
    }
}
