use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use pipewire as pw;
use pw::{properties::properties, spa};
use ringbuf::HeapConsumer;
use spa::pod::Pod;
use tracing::{info, warn};

pub const DEFAULT_CHANNELS: u32 = 2;
pub const CHAN_SIZE: usize = std::mem::size_of::<f32>();

#[derive(Debug)]
pub enum StreamCommand {
    /// Quit the PipeWire thread. The ring consumer comes home through the
    /// [`ConsumerHome`] guard, not through this command.
    Shutdown,
    /// Flush PipeWire's own in-flight buffers. The mixer ring is drained by the
    /// RT callback itself (see `PipewireOutput::flush`), not by this command.
    /// The main-loop handler signals the sender once `stream.flush(false)` has
    /// returned, so the caller can wait for the flush to be done.
    Flush(mpsc::SyncSender<()>),
}

/// Owns the mixer ring consumer on the PipeWire thread and sends it home when
/// dropped, on every exit path: a failed setup (any `?`), a normal shutdown, or
/// a startup timeout. Only a deliberate leak (`mem::forget`) keeps it.
struct ConsumerHome {
    consumer: Option<HeapConsumer<f32>>,
    home: mpsc::SyncSender<HeapConsumer<f32>>,
}

impl Drop for ConsumerHome {
    fn drop(&mut self) {
        if let Some(consumer) = self.consumer.take() {
            // Capacity 1 and a single send: never blocks.
            let _ = self.home.try_send(consumer);
        }
    }
}

/// A failed [`PipewireOutput::new`]: the error, plus the mixer ring consumer
/// when it could be recovered so the caller can try again.
pub struct StartError {
    pub error: crate::AudioOutputError,
    pub consumer: Option<HeapConsumer<f32>>,
}

impl std::fmt::Debug for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartError")
            .field("error", &self.error)
            .field("consumer", &self.consumer.is_some())
            .finish()
    }
}

/// Frames of scratch space for the RT callback at 48 kHz or below. A quantum
/// is a fixed time, so the frame count scales with the stream rate.
const SCRATCH_FRAMES_AT_48K: usize = 8192;

/// Frames of scratch space to preallocate for a stream at `rate`: larger than
/// any quantum PipeWire normally negotiates, so the callback never allocates.
fn scratch_frames(rate: u32) -> usize {
    SCRATCH_FRAMES_AT_48K * rate.div_ceil(48_000) as usize
}

/// Frames to fill in a callback, never more than the scratch buffer holds.
fn clamp_to_scratch(frames: usize, scratch_frames: usize) -> usize {
    frames.min(scratch_frames)
}

/// Things the RT callback counts instead of logging (logging may allocate or
/// block). [`PipewireOutput`] reports them off the RT thread.
#[derive(Debug, Default)]
struct RtEvents {
    /// Callbacks clamped to the scratch buffer.
    clamps: AtomicU64,
    /// Callbacks that PipeWire gave no buffer to.
    missing_buffers: AtomicU64,
    /// Mid-stream underruns the monitor judged worth reporting.
    underruns: AtomicU64,
}

/// A reading of [`RtEvents`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct RtEventCounts {
    clamps: u64,
    missing_buffers: u64,
    underruns: u64,
}

impl RtEventCounts {
    fn is_empty(self) -> bool {
        self == Self::default()
    }
}

impl RtEvents {
    /// What was counted since the last call; the counters start over.
    fn take(&self) -> RtEventCounts {
        RtEventCounts {
            clamps: self.clamps.swap(0, Ordering::Relaxed),
            missing_buffers: self.missing_buffers.swap(0, Ordering::Relaxed),
            underruns: self.underruns.swap(0, Ordering::Relaxed),
        }
    }
}

/// Properties of the output stream. Always sets `node.rate` so the graph runs
/// at the stream's rate instead of resampling; targets `device` when given.
fn stream_properties(rate: u32, device: Option<&str>) -> Vec<(&'static str, String)> {
    let mut props = vec![
        (*pw::keys::MEDIA_TYPE, "Audio".to_owned()),
        (*pw::keys::MEDIA_ROLE, "Music".to_owned()),
        (*pw::keys::MEDIA_CATEGORY, "Playback".to_owned()),
        (*pw::keys::AUDIO_CHANNELS, DEFAULT_CHANNELS.to_string()),
        (*pw::keys::NODE_RATE, format!("1/{rate}")),
    ];
    if let Some(name) = device {
        props.push(("target.object", name.to_owned()));
    }
    props
}

/// Consecutive fully silent callbacks required before the output is
/// considered drained.
///
/// The first silent callback proves the last real samples reached the graph;
/// the driver/ALSA buffer holds roughly 1-2 further quanta that must still be
/// played out. Requiring 2 silent callbacks gives that margin.
pub const DRAINED_AFTER_SILENT_CALLBACKS: u32 = 2;

/// Per-callback bookkeeping shared between the PipeWire RT callback and
/// [`PipewireOutput`]. Independent of PipeWire so it can be unit tested.
///
/// Only atomic loads/stores are used: safe to call from the RT thread
/// (no locks, no allocation).
///
/// # Drain semantics
///
/// A fully silent callback (`samples_read == 0`) means the *previous* callback
/// already handed the last real samples to the graph, so the in-flight
/// quantum is accounted for and the output has played everything it was given.
/// That alone does not mean the driver/ALSA buffer (~1-2 quanta) has played
/// it, so [`is_drained`](Self::is_drained) requires
/// [`DRAINED_AFTER_SILENT_CALLBACKS`] consecutive fully silent callbacks. A
/// fresh stream has recorded nothing and is NOT drained.
///
/// # Invariant
///
/// A *paused* stream (engine pause flag) does receive callbacks, but
/// [`render`] deliberately does not record them, so the counter freezes at its
/// last value rather than counting up. A serviced flush resets the counter.
#[derive(Debug, Default)]
pub struct PlayoutMonitor {
    silent_callbacks: AtomicU32,
    underrun_streak: AtomicU32,
    /// A partial fill awaits judgement by the next callback (see `record`).
    pending_underrun: AtomicBool,
    pending_provided: AtomicUsize,
    pending_requested: AtomicUsize,
    /// Snapshot of the underrun last returned as a warning.
    reported_streak: AtomicU32,
    reported_provided: AtomicUsize,
    reported_requested: AtomicUsize,
    /// Generation of the most recent flush request (caller side writes).
    flush_requested: AtomicU64,
    /// Generation of the most recent flush acknowledged (RT callback writes;
    /// the caller may also raise it to abandon a request).
    flush_completed: AtomicU64,
    /// Samples discarded by the most recently serviced flush.
    flush_drained: AtomicUsize,
}

impl PlayoutMonitor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ask the RT callback to discard everything in its ring consumer.
    /// Returns the generation to pass to [`flush_acked`](Self::flush_acked).
    /// Callable from any thread; atomics only.
    pub fn request_flush(&self) -> u64 {
        self.flush_requested.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// True once the callback has serviced (or the caller abandoned) request
    /// `generation`.
    pub fn flush_acked(&self, generation: u64) -> bool {
        self.flush_completed.load(Ordering::Acquire) >= generation
    }

    /// Give up on request `generation` so a stalled stream does not
    /// later discard audio produced after the caller stopped waiting.
    pub fn abandon_flush(&self, generation: u64) {
        self.flush_completed.fetch_max(generation, Ordering::AcqRel);
    }

    /// Samples discarded by the most recently serviced flush. Meaningful after
    /// [`flush_acked`](Self::flush_acked) returned true.
    pub fn last_flush_drained(&self) -> usize {
        self.flush_drained.load(Ordering::Acquire)
    }

    /// RT side: if a flush is pending, discard everything in `consumer`,
    /// record the count and acknowledge. No allocation, no locks.
    /// Returns the number of samples discarded (0 if no flush was pending).
    fn service_flush(&self, consumer: &mut HeapConsumer<f32>) -> usize {
        let requested = self.flush_requested.load(Ordering::Acquire);
        if self.flush_completed.load(Ordering::Acquire) >= requested {
            return 0;
        }
        let drained = consumer.clear();
        // The ring was emptied by a flush, not played out: restart drain and
        // underrun tracking. RT thread is the single writer of both counters.
        self.silent_callbacks.store(0, Ordering::Relaxed);
        self.underrun_streak.store(0, Ordering::Relaxed);
        self.pending_underrun.store(false, Ordering::Relaxed);
        self.flush_drained.store(drained, Ordering::Release);
        self.flush_completed.fetch_max(requested, Ordering::AcqRel);
        drained
    }

    /// Record one callback. Returns `true` if a mid-stream underrun warning
    /// should be logged; the details are then in
    /// [`last_underrun`](Self::last_underrun).
    ///
    /// A *partial* fill (`0 < samples_read < samples_requested`) is only a
    /// real underrun if audio keeps coming afterwards. At the end of a track
    /// the last buffer is always partial and is followed by silence, which is
    /// expected. So a partial fill is held as pending and survives any number
    /// of fully silent callbacks. It is settled by the next data-delivering
    /// callback (full or partial) => a real underrun, reported now; or by a
    /// flush (every new load flushes) => end of stream, no warning.
    /// Reports fire for the first underrun after a clean run, then every
    /// 100th, to stay readable during a sustained dropout.
    pub fn record(&self, samples_read: usize, samples_requested: usize) -> bool {
        if samples_read == 0 {
            // Saturate at the threshold: no wraparound, no further increments.
            // Single writer (RT thread), so load/store is race-free.
            let silent = self.silent_callbacks.load(Ordering::Relaxed);
            if silent < DRAINED_AFTER_SILENT_CALLBACKS {
                self.silent_callbacks.store(silent + 1, Ordering::Relaxed);
            }
            // A pending partial fill stays pending: a mid-track stall is
            // partial, silence, then data and must still be reported.
            self.underrun_streak.store(0, Ordering::Relaxed);
            return false;
        }
        self.silent_callbacks.store(0, Ordering::Relaxed);

        // Data arrived: a pending partial fill was a real underrun.
        let mut warn = false;
        if self.pending_underrun.swap(false, Ordering::Relaxed) {
            let streak = self.underrun_streak.fetch_add(1, Ordering::Relaxed) + 1;
            if streak == 1 || streak.is_multiple_of(100) {
                self.reported_streak.store(streak, Ordering::Relaxed);
                self.reported_provided.store(
                    self.pending_provided.load(Ordering::Relaxed),
                    Ordering::Relaxed,
                );
                self.reported_requested.store(
                    self.pending_requested.load(Ordering::Relaxed),
                    Ordering::Relaxed,
                );
                warn = true;
            }
        }

        if samples_read < samples_requested {
            self.pending_provided.store(samples_read, Ordering::Relaxed);
            self.pending_requested
                .store(samples_requested, Ordering::Relaxed);
            self.pending_underrun.store(true, Ordering::Relaxed);
        } else {
            self.underrun_streak.store(0, Ordering::Relaxed);
        }
        warn
    }

    /// True once [`DRAINED_AFTER_SILENT_CALLBACKS`] consecutive fully silent
    /// callbacks were recorded.
    pub fn is_drained(&self) -> bool {
        self.silent_callbacks.load(Ordering::Relaxed) >= DRAINED_AFTER_SILENT_CALLBACKS
    }

    /// Details of the most recent underrun for which [`record`](Self::record)
    /// returned `true`.
    pub fn last_underrun(&self) -> UnderrunReport {
        UnderrunReport {
            streak: self.reported_streak.load(Ordering::Relaxed),
            samples_provided: self.reported_provided.load(Ordering::Relaxed),
            samples_requested: self.reported_requested.load(Ordering::Relaxed),
        }
    }
}

/// A real mid-stream underrun: a partial fill that was followed by more audio.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct UnderrunReport {
    /// Consecutive underruns up to and including this one.
    pub streak: u32,
    /// Samples the ring could provide in the starved callback.
    pub samples_provided: usize,
    /// Samples the callback asked for.
    pub samples_requested: usize,
}

/// Engine-owned state shared with the RT callback. Owned by the engine (not
/// the output) so it survives output recreation on sample-rate change.
#[derive(Debug, Clone)]
pub struct OutputShared {
    /// While set the callback emits silence and leaves the ring untouched.
    pub paused: Arc<AtomicBool>,
    /// Monotonic count of samples consumed from the ring: played + flushed.
    /// See [`render`].
    pub consumed_total: Arc<AtomicU64>,
    /// Linear gain as `f32::to_bits`. Applied in the callback with a ramp.
    pub gain: Arc<AtomicU32>,
    /// While set the callback renders silence in place of what it pops: the
    /// gain goes to 0 (ramped over one callback, then exact zeros). Samples
    /// are still consumed, so the position, heartbeat and drain tracking run
    /// on unchanged. Node-wide: it survives track changes and output
    /// re-creation.
    pub muted: Arc<AtomicBool>,
    /// Heartbeat: how many times the RT callback has run (paused or not,
    /// starved or not). The engine's liveness signal for the output; see
    /// [`render`].
    pub callbacks: Arc<AtomicU64>,
}

impl OutputShared {
    /// Fresh shared state around `paused`: zero consumed, unity gain, not
    /// muted.
    pub fn new(paused: Arc<AtomicBool>) -> Self {
        Self {
            paused,
            consumed_total: Arc::new(AtomicU64::new(0)),
            gain: Arc::new(AtomicU32::new(1.0f32.to_bits())),
            muted: Arc::new(AtomicBool::new(false)),
            callbacks: Arc::new(AtomicU64::new(0)),
        }
    }
}

/// Multiply interleaved `samples` by a gain ramping linearly per frame from
/// `from` to `to` (last frame lands exactly on `to`). Both 1.0 => untouched;
/// both 0.0 => exact zeros (never `-0.0`).
fn apply_gain(samples: &mut [f32], from: f32, to: f32) {
    if from == 1.0 && to == 1.0 {
        return;
    }
    if from == 0.0 && to == 0.0 {
        samples.fill(0.0);
        return;
    }
    let ch = DEFAULT_CHANNELS as usize;
    let frames = samples.len().div_ceil(ch);
    if from == to {
        for s in samples.iter_mut() {
            // `+ 0.0` turns a `-0.0` into `+0.0` and leaves every other value as it is.
            *s = *s * to + 0.0;
        }
        return;
    }
    let step = (to - from) / frames as f32;
    for (i, frame) in samples.chunks_mut(ch).enumerate() {
        let g = if i + 1 == frames {
            to
        } else {
            from + step * (i + 1) as f32
        };
        for s in frame {
            // A ramp to 0 ends on exact zeros (`+0.0`, never `-0.0`).
            *s = *s * g + 0.0;
        }
    }
}

/// The gain the ramp of a new output's first callback starts from: where it
/// heads already, so an output created while muted is silent from its first
/// callback and one created unmuted starts at the volume.
pub fn initial_gain(shared: &OutputShared) -> f32 {
    effective_gain(shared)
}

/// The gain the callback heads for: 0 while muted, the volume otherwise.
pub fn effective_gain(shared: &OutputShared) -> f32 {
    if shared.muted.load(Ordering::Acquire) {
        0.0
    } else {
        f32::from_bits(shared.gain.load(Ordering::Acquire))
    }
}

/// Frames to fill in a callback: what PipeWire requested, clamped to the
/// mapped buffer capacity; falls back to the full capacity when it reports 0.
fn frames_to_fill(requested: u64, capacity_frames: usize) -> usize {
    if requested == 0 {
        capacity_frames
    } else {
        usize::try_from(requested).map_or(capacity_frames, |r| r.min(capacity_frames))
    }
}

/// Outcome of one [`render`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rendered {
    /// Paused: `out` is zeroed, the ring untouched, the monitor not updated.
    Paused,
    /// Played: `samples` were popped into `out` (the rest is for the caller to
    /// treat as silence). `underrun_warn` is the monitor's verdict for this
    /// callback.
    Played { samples: usize, underrun_warn: bool },
}

/// Fill `out` from `consumer` for one callback and update `monitor`.
///
/// A pending flush is always serviced first, even while paused. If `paused`
/// is set, `out` is zeroed, the consumer is left untouched and
/// [`PlayoutMonitor::record`] is NOT called, so the silence counter stays
/// frozen and a paused track never counts as drained. Otherwise the callback
/// is recorded against `out.len()` requested samples.
///
/// PipeWire-independent and RT-safe (no allocation, no locks).
///
/// # Counters and gain
///
/// `shared.consumed_total` grows by every sample popped for playback AND by
/// every sample discarded by a serviced flush: the engine keeps the invariant
/// `produced_total == consumed_total + ring_len`, and a flush throws away
/// samples the mixer already produced, so they must count as consumed. Paused
/// renders add nothing.
///
/// `shared.gain` (linear, f32 bits), or 0 while `shared.muted` is set, is
/// applied to the popped samples. The gain
/// ramps linearly per frame from `*prev_gain` (the gain used by the previous
/// callback) to the current value, ending exactly on it, and `*prev_gain` is
/// updated. A gain of exactly 1.0 (both ends) is a bit-exact passthrough.
pub fn render(
    consumer: &mut HeapConsumer<f32>,
    out: &mut [f32],
    monitor: &PlayoutMonitor,
    shared: &OutputShared,
    prev_gain: &mut f32,
) -> Rendered {
    // Heartbeat first: every callback counts, even a paused or starved one.
    shared.callbacks.fetch_add(1, Ordering::Release);
    let flushed = monitor.service_flush(consumer);
    if flushed > 0 {
        shared
            .consumed_total
            .fetch_add(flushed as u64, Ordering::Release);
    }
    if shared.paused.load(Ordering::Acquire) {
        out.fill(0.0);
        // Paused renders nothing, so nothing is left to ramp: a mute or a
        // volume change made while paused holds from the first sample after
        // the resume.
        *prev_gain = effective_gain(shared);
        return Rendered::Paused;
    }
    let samples = consumer.pop_slice(out);
    if samples > 0 {
        shared
            .consumed_total
            .fetch_add(samples as u64, Ordering::Release);
    }
    let target = effective_gain(shared);
    apply_gain(&mut out[..samples], *prev_gain, target);
    *prev_gain = target;
    let underrun_warn = monitor.record(samples, out.len());
    Rendered::Played {
        samples,
        underrun_warn,
    }
}

/// How long [`PipewireOutput::flush`] waits for the callback to acknowledge.
const FLUSH_TIMEOUT: Duration = Duration::from_millis(100);
const FLUSH_POLL: Duration = Duration::from_millis(1);
/// How long [`PipewireOutput::new`] waits for the PipeWire thread to report
/// that its stream is connected.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(1);
/// How long [`PipewireOutput::shutdown`] waits for the consumer to come home.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);
const SHUTDOWN_POLL: Duration = Duration::from_millis(20);
/// How long [`PipewireOutput::flush`] waits for the PipeWire main loop to
/// acknowledge its own buffer flush.
const PW_FLUSH_TIMEOUT: Duration = Duration::from_millis(100);

/// How a ring flush request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlushOutcome {
    /// The callback discarded the ring and acknowledged.
    Acked,
    /// No acknowledgement in [`FLUSH_TIMEOUT`]; the request was abandoned.
    TimedOut,
    /// The thread that runs the callback has ended; the request was abandoned.
    ThreadGone,
}

/// Ask the callback to discard everything in its ring and wait (sleep-polling
/// on the caller's thread, up to [`FLUSH_TIMEOUT`]) until it acknowledges.
/// `thread_alive` tells whether the callback can still run at all. A request
/// that is not answered is abandoned (leaving it pending would discard audio
/// produced after the caller stopped waiting). Shared by every output.
pub(crate) fn flush_ring(
    monitor: &PlayoutMonitor,
    thread_alive: impl Fn() -> bool,
) -> FlushOutcome {
    let generation = monitor.request_flush();
    let deadline = Instant::now() + FLUSH_TIMEOUT;
    while !monitor.flush_acked(generation) {
        if !thread_alive() {
            monitor.abandon_flush(generation);
            tracing::warn!("Flush: the output thread has exited; mixer ring not drained");
            return FlushOutcome::ThreadGone;
        }
        if Instant::now() >= deadline {
            monitor.abandon_flush(generation);
            tracing::warn!(
                "Flush: no callback acknowledged within {:?}; mixer ring not drained",
                FLUSH_TIMEOUT
            );
            return FlushOutcome::TimedOut;
        }
        thread::sleep(FLUSH_POLL);
    }
    tracing::info!(
        "Flush: drained {} samples from mixer ring",
        monitor.last_flush_drained()
    );
    FlushOutcome::Acked
}

pub struct PipewireOutput {
    // Thread handle to keep the PipeWire thread alive
    pw_thread: Option<thread::JoinHandle<Result<(), pw::Error>>>,
    command_sender: pw::channel::Sender<StreamCommand>,
    monitor: Arc<PlayoutMonitor>,
    /// Where the PipeWire thread's [`ConsumerHome`] guard sends the consumer.
    home_rx: mpsc::Receiver<HeapConsumer<f32>>,
    /// What the RT callback counted; logged on flush and when the output closes.
    rt_events: Arc<RtEvents>,
}

impl PipewireOutput {
    pub fn new(
        sample_consumer: HeapConsumer<f32>,
        shared: OutputShared,
        sample_rate: u32,
        target_device: Option<&str>,
    ) -> Result<Self, StartError> {
        Self::new_with_remote(sample_consumer, shared, sample_rate, target_device, None)
    }

    /// As [`new`](Self::new), connecting to the named PipeWire remote
    /// (`None` = the default). Lets tests exercise the real failure path
    /// without touching process-wide environment variables.
    pub fn new_with_remote(
        sample_consumer: HeapConsumer<f32>,
        shared: OutputShared,
        sample_rate: u32,
        target_device: Option<&str>,
        remote: Option<&str>,
    ) -> Result<Self, StartError> {
        let (cmd_sender, cmd_receiver) = pw::channel::channel::<StreamCommand>();
        let monitor = Arc::new(PlayoutMonitor::new());
        let monitor_for_cb = monitor.clone();
        let rt_events = Arc::new(RtEvents::default());
        let rt_events_for_cb = rt_events.clone();
        let (home_tx, home_rx) = mpsc::sync_channel::<HeapConsumer<f32>>(1);

        // Clone target_device into an owned String so it can move into the thread.
        let target_device: Option<String> = target_device.map(|s| s.to_owned());
        let remote: Option<String> = remote.map(|s| s.to_owned());

        // Startup handshake: the thread reports whether setup got as far as
        // connecting the stream, so a missing daemon is an error here instead
        // of a silent dead thread.
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);
        let ready_tx_for_err = ready_tx.clone();

        // Create a ring buffer for audio samples
        info!("create pipe wire thread");
        // The PipeWire thread body. Any `?` before the handshake send is
        // reported to `new()` by the wrapper below.
        let run = move || -> Result<(), pw::Error> {
            // First statement: from here on every exit path hands the
            // consumer back (see `ConsumerHome`).
            let home = ConsumerHome {
                consumer: Some(sample_consumer),
                home: home_tx,
            };
            pw::init();
            let mainloop = pw::main_loop::MainLoop::new(None)?;
            let context = pw::context::Context::new(&mainloop)?;
            let core = match remote {
                Some(ref name) => context.connect(Some(properties! {
                    *pw::keys::REMOTE_NAME => name.as_str(),
                }))?,
                None => context.connect(None)?,
            };

            // The consumer is owned exclusively by the RT callback's user data.
            // On drop (after the stream is disconnected, so the callback can no
            // longer run) the guard sends it home.
            struct UserData {
                home: ConsumerHome,
                /// Drain / underrun / flush bookkeeping shared with `PipewireOutput`.
                monitor: Arc<PlayoutMonitor>,
                /// Engine-owned pause flag, consumed counter and gain.
                shared: OutputShared,
                /// Gain used by the previous callback (ramp start).
                prev_gain: f32,
                /// Read buffer allocated once at stream creation, never resized.
                scratch: Vec<f32>,
                /// Clamps, missing buffers and underruns, counted not logged.
                rt_events: Arc<RtEvents>,
            }

            let user_data = UserData {
                home,
                monitor: monitor_for_cb,
                prev_gain: initial_gain(&shared),
                shared,
                scratch: vec![0.0f32; scratch_frames(sample_rate) * DEFAULT_CHANNELS as usize],
                rt_events: rt_events_for_cb,
            };

            let mut stream_props = pw::properties::Properties::new();
            for (key, value) in stream_properties(sample_rate, target_device.as_deref()) {
                stream_props.insert(key, value);
            }
            let stream = Rc::new(pw::stream::Stream::new(
                &core,
                "mdma-audio-output",
                stream_props,
            )?);

            // Held alive until the mainloop exits; dropping it would detach the process callback.
            let listener = stream
                .add_local_listener_with_user_data(user_data)
                .state_changed(|_, _, old, new| {
                    // Log only: liveness is decided by the callback heartbeat.
                    // The user data is deliberately not touched here: it is
                    // `&mut` on the RT thread in `process`.
                    match &new {
                        pw::stream::StreamState::Error(msg) => {
                            warn!(?old, error = %msg, "pw stream entered error state");
                        }
                        _ => info!(?old, ?new, "pw stream state changed"),
                    }
                })
                .process(|stream, user_data| match stream.dequeue_buffer() {
                    None => {
                        // Counted, not logged: this is the RT thread.
                        user_data
                            .rt_events
                            .missing_buffers
                            .fetch_add(1, Ordering::Relaxed);
                    }
                    Some(mut buffer) => {
                        let buffer_requested = buffer.requested();
                        let datas = buffer.datas_mut();
                        let stride = CHAN_SIZE * DEFAULT_CHANNELS as usize;
                        let data = &mut datas[0];

                        let requested_frames = buffer_requested;
                        let n_frames = if let Some(slice) = data.data() {
                            let wanted = frames_to_fill(requested_frames, slice.len() / stride);
                            // Never grow or log here: clamp and count; the
                            // count is logged off the RT thread (see `Drop`).
                            let n_frames = clamp_to_scratch(
                                wanted,
                                user_data.scratch.len() / DEFAULT_CHANNELS as usize,
                            );
                            if n_frames < wanted {
                                user_data.rt_events.clamps.fetch_add(1, Ordering::Relaxed);
                            }

                            let requested = n_frames * DEFAULT_CHANNELS as usize;
                            let f32_buffer = &mut user_data.scratch[..requested];

                            // Services any pending flush, pops, and records on the
                            // monitor (paused callbacks are not recorded).
                            let rendered = match user_data.home.consumer.as_mut() {
                                Some(consumer) => render(
                                    consumer,
                                    f32_buffer,
                                    &user_data.monitor,
                                    &user_data.shared,
                                    &mut user_data.prev_gain,
                                ),
                                None => Rendered::Paused,
                            };
                            let samples_read = match rendered {
                                Rendered::Paused => 0,
                                Rendered::Played { samples, .. } => samples,
                            };

                            // Write f32 samples directly to output buffer
                            for i in 0..n_frames {
                                for c in 0..DEFAULT_CHANNELS {
                                    let f32_idx = i * DEFAULT_CHANNELS as usize + c as usize;

                                    let f32_sample = if f32_idx < samples_read {
                                        f32_buffer[f32_idx]
                                    } else {
                                        0.0
                                    };

                                    let start = i * stride + (c as usize * CHAN_SIZE);
                                    let end = start + CHAN_SIZE;
                                    let chan = &mut slice[start..end];
                                    chan.copy_from_slice(&f32_sample.to_le_bytes());
                                }
                            }

                            if matches!(
                                rendered,
                                Rendered::Played {
                                    underrun_warn: true,
                                    ..
                                }
                            ) {
                                // The monitor keeps the details of the earlier
                                // starved callback; the count is logged off the
                                // RT thread (see `report_rt_events`).
                                user_data
                                    .rt_events
                                    .underruns
                                    .fetch_add(1, Ordering::Relaxed);
                            }

                            n_frames
                        } else {
                            0
                        };

                        let chunk = data.chunk_mut();
                        *chunk.offset_mut() = 0;
                        *chunk.stride_mut() = stride as _;
                        *chunk.size_mut() = (stride * n_frames) as _;
                    }
                })
                .register()?;

            let mut audio_info = spa::param::audio::AudioInfoRaw::new();
            audio_info.set_format(spa::param::audio::AudioFormat::F32LE);
            audio_info.set_rate(sample_rate);
            audio_info.set_channels(DEFAULT_CHANNELS);
            let mut position = [0; spa::param::audio::MAX_CHANNELS];
            position[0] = spa_sys::SPA_AUDIO_CHANNEL_FL;
            position[1] = spa_sys::SPA_AUDIO_CHANNEL_FR;
            audio_info.set_position(position);

            let values: Vec<u8> = pw::spa::pod::serialize::PodSerializer::serialize(
                std::io::Cursor::new(Vec::new()),
                &pw::spa::pod::Value::Object(pw::spa::pod::Object {
                    type_: spa_sys::SPA_TYPE_OBJECT_Format,
                    id: spa_sys::SPA_PARAM_EnumFormat,
                    properties: audio_info.into(),
                }),
            )
            .unwrap()
            .0
            .into_inner();

            let mut params = [Pod::from_bytes(&values).unwrap()];

            let stream_flags = pw::stream::StreamFlags::AUTOCONNECT
                | pw::stream::StreamFlags::MAP_BUFFERS
                | pw::stream::StreamFlags::RT_PROCESS;

            stream.connect(
                spa::utils::Direction::Output,
                None,
                stream_flags,
                &mut params,
            )?;
            // Setup got as far as connecting; whether samples flow is judged
            // by the callback heartbeat.
            let _ = ready_tx.try_send(Ok(()));

            // Attach command receiver to the mainloop. The stream is shared via Rc.
            // Held alive until the mainloop exits; dropping it would detach the channel listener.
            let stream_for_cmd = stream.clone();
            let mainloop_for_cmd = mainloop.clone();
            // Set if disconnect failed: the RT callback may still be running.
            let disconnect_failed = Rc::new(Cell::new(false));
            let disconnect_failed_for_cmd = disconnect_failed.clone();
            let cmd_attached = cmd_receiver.attach(mainloop.loop_(), move |cmd| match cmd {
                StreamCommand::Shutdown => {
                    // Disconnect first: this removes the stream from the data
                    // loop, so the RT callback can no longer run once we drop
                    // its user data (and thus recover the consumer) below.
                    if let Err(e) = stream_for_cmd.disconnect() {
                        tracing::error!("Shutdown: stream.disconnect() failed: {}", e);
                        disconnect_failed_for_cmd.set(true);
                    }
                    mainloop_for_cmd.quit();
                }
                StreamCommand::Flush(done) => {
                    // The mixer ring itself is drained by the RT callback (it owns
                    // the consumer); see `PipewireOutput::flush`. Here we only
                    // tell PipeWire to drop its own in-flight buffers
                    // (drain=false = discard).
                    if let Err(e) = stream_for_cmd.flush(false) {
                        tracing::warn!("Flush: stream.flush(false) failed: {}", e);
                    }
                    // Acknowledge (also after a failure: the caller must not
                    // wait for something that will never happen). The caller
                    // may have given up; a dropped receiver is fine.
                    let _ = done.send(());
                }
            });

            mainloop.run();

            // Stream is disconnected on Shutdown; dropping the listener drops the
            // user data, whose guard sends the consumer home.
            if disconnect_failed.get() {
                // The callback may still be running; dropping its user data
                // would be a use-after-free. Leak it, so no consumer goes home
                // (`shutdown()` then returns None). Also leak everything the
                // callback or the command closure (which holds stream/mainloop
                // clones) may touch.
                tracing::error!("Shutdown: leaking stream state (disconnect failed)");
                std::mem::forget(listener);
                std::mem::forget(cmd_attached);
                std::mem::forget(stream);
                std::mem::forget(core);
                std::mem::forget(context);
                std::mem::forget(mainloop);
                return Ok(());
            }
            drop(listener);
            Ok(())
        };
        let pw_thread = thread::spawn(move || {
            let result = run();
            if let Err(e) = &result {
                tracing::error!("PipeWire thread failed: {}", e);
                // No-op if the handshake already succeeded (channel is full).
                let _ = ready_tx_for_err.try_send(Err(e.to_string()));
            }
            result
        });

        match ready_rx.recv_timeout(STARTUP_TIMEOUT) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                // The thread has finished `run`, so its guard already sent the
                // consumer home.
                let _ = pw_thread.join();
                return Err(StartError {
                    error: crate::AudioOutputError::AudioDevice(format!(
                        "PipeWire failed to start: {e}"
                    )),
                    consumer: home_rx.try_recv().ok(),
                });
            }
            Err(e) => {
                // Ask the thread to quit once its main loop runs. Not joined:
                // it may be stuck connecting, and `new()` must not hang too.
                let _ = cmd_sender.send(StreamCommand::Shutdown);
                let consumer = home_rx.recv_timeout(STARTUP_TIMEOUT).ok();
                if consumer.is_none() {
                    tracing::error!(
                        "PipeWire thread did not return the mixer consumer after a startup timeout"
                    );
                }
                return Err(StartError {
                    error: crate::AudioOutputError::AudioDevice(format!(
                        "PipeWire did not start within {STARTUP_TIMEOUT:?}: {e}"
                    )),
                    consumer,
                });
            }
        }

        Ok(Self {
            pw_thread: Some(pw_thread),
            command_sender: cmd_sender,
            monitor,
            home_rx,
            rt_events,
        })
    }

    /// Log what the RT callback counted since the last report. Called off the
    /// RT thread: on every flush (each skip or load) and when the output closes.
    fn report_rt_events(&self) {
        let counts = self.rt_events.take();
        if counts.is_empty() {
            return;
        }
        let last = self.monitor.last_underrun();
        warn!(
            clamps = counts.clamps,
            missing_buffers = counts.missing_buffers,
            underruns = counts.underruns,
            last_underrun_samples_provided = last.samples_provided,
            last_underrun_samples_requested = last.samples_requested,
            last_underrun_streak = last.streak,
            "pw callback problems since the last report (clamped to the scratch \
             buffer, no buffer received, ring buffer starved)"
        );
    }

    /// True when the output has played everything it was given: the last
    /// callback(s) found the ring buffer completely empty. A fresh stream is
    /// not drained. See [`PlayoutMonitor`] for semantics.
    pub fn is_drained(&self) -> bool {
        self.monitor.is_drained()
    }

    /// Drain the mixer output ring buffer and flush PipeWire's in-flight buffers.
    ///
    /// Should be called after `MixerCommand::ClearTrack` and before registering the
    /// next track's consumer so that no old-track audio leaks into the new track's
    /// playback window.
    ///
    /// # Protocol
    ///
    /// The RT callback exclusively owns the ring consumer, so it (not this
    /// thread) discards the samples: `flush` bumps a flush generation in the
    /// [`PlayoutMonitor`], sleep-polls on the *caller* thread (up to 100 ms,
    /// roughly two quanta) until the callback acknowledges, and only then asks
    /// the PW main loop to flush PipeWire's own buffers (so that flush cannot
    /// run before the last old quantum has been queued). The PipeWire flush is
    /// sent even on timeout, and `flush` then waits (up to
    /// [`PW_FLUSH_TIMEOUT`]) for the main loop to acknowledge it, so it has
    /// completed when `flush` returns: otherwise it could run after the caller
    /// registered the next track and drop that track's first quantum. The
    /// drained count is logged here, off the RT thread.
    ///
    /// Pausing is done with the engine-owned `paused` flag (the callback keeps
    /// running and emits silence), so flushes are serviced even while paused.
    ///
    /// If the PipeWire thread has already exited there are no callbacks at
    /// all: the flush returns immediately with a warning. If callbacks stall
    /// for another reason we time out, log a warning, and abandon the request
    /// (leaving it pending would discard audio produced *after* this flush).
    pub fn flush(&self) {
        self.report_rt_events();
        let alive = || self.pw_thread.as_ref().is_some_and(|t| !t.is_finished());
        if flush_ring(&self.monitor, alive) == FlushOutcome::ThreadGone {
            return;
        }

        let (done_tx, done_rx) = mpsc::sync_channel::<()>(1);
        if let Err(e) = self.command_sender.send(StreamCommand::Flush(done_tx)) {
            tracing::warn!("Failed to send Flush to PW thread: {:?}", e);
            return;
        }
        if done_rx.recv_timeout(PW_FLUSH_TIMEOUT).is_err() {
            tracing::warn!(
                "Flush: PipeWire main loop did not acknowledge within {:?}",
                PW_FLUSH_TIMEOUT
            );
        }
    }

    /// Shut down the PipeWire thread and recover the ring-buffer consumer.
    ///
    /// Sends `Shutdown` to the PW thread which quits the mainloop; the thread's
    /// [`ConsumerHome`] guard then sends the `HeapConsumer` back. Returns
    /// `Some(consumer)` on success, `None` if the thread leaked its state or
    /// does not respond within 1 second.
    pub fn shutdown(mut self) -> Option<HeapConsumer<f32>> {
        if let Err(e) = self.command_sender.send(StreamCommand::Shutdown) {
            // The thread is gone; its guard may already have sent the consumer.
            tracing::warn!("Failed to send Shutdown to PW thread: {:?}", e);
        }

        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        let mut consumer = None;
        loop {
            match self.home_rx.recv_timeout(SHUTDOWN_POLL) {
                Ok(c) => {
                    consumer = Some(c);
                    break;
                }
                Err(_) => {
                    let finished = self.pw_thread.as_ref().is_none_or(|t| t.is_finished());
                    if finished {
                        // Nothing more can arrive (the guard sends before the
                        // thread ends); a last look covers the race.
                        consumer = self.home_rx.try_recv().ok();
                        break;
                    }
                    if Instant::now() >= deadline {
                        tracing::warn!("Timeout waiting for PW thread to shut down");
                        break;
                    }
                }
            }
        }

        // Join only a thread that is finishing; a stuck one must not hang us.
        if let Some(handle) = self.pw_thread.take() {
            if consumer.is_some() || handle.is_finished() {
                let _ = handle.join();
            }
        }

        consumer
    }
}

/// Safety-net `Drop`: if a `PipewireOutput` is dropped without an explicit
/// `shutdown()` call, send a `Shutdown` without expecting the consumer back
/// (the channel sender is discarded immediately) and join the thread so the
/// PW mainloop exits cleanly rather than being orphaned.
impl Drop for PipewireOutput {
    fn drop(&mut self) {
        if let Some(handle) = self.pw_thread.take() {
            // The consumer goes home into `home_rx`, which is dropped with
            // `self`: there is nobody left to hand it to.
            let _ = self.command_sender.send(StreamCommand::Shutdown);
            let _ = handle.join();
        }
        self.report_rt_events();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ringbuf::HeapRb;

    static PLAYING: AtomicBool = AtomicBool::new(false);

    fn ring_with(n: usize) -> (ringbuf::HeapProducer<f32>, HeapConsumer<f32>) {
        let (mut p, c) = HeapRb::<f32>::new(1024).split();
        for i in 0..n {
            p.push(i as f32).unwrap();
        }
        (p, c)
    }

    /// Shim for the pre-gain tests: unity gain, fresh counters, pause state
    /// read from `paused` on every call. Wraps `super::render`.
    fn render_unity(
        c: &mut HeapConsumer<f32>,
        out: &mut [f32],
        m: &PlayoutMonitor,
        paused: &AtomicBool,
    ) -> Rendered {
        let shared = OutputShared::new(Arc::new(AtomicBool::new(paused.load(Ordering::Acquire))));
        super::render(c, out, m, &shared, &mut 1.0)
    }

    fn shared() -> OutputShared {
        OutputShared::new(Arc::new(AtomicBool::new(false)))
    }

    #[test]
    fn render_counts_callbacks_while_paused() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(10);
        let s = shared();
        s.paused.store(true, Ordering::Release);
        let mut out = [0.0f32; 4];
        super::render(&mut c, &mut out, &m, &s, &mut 1.0);
        super::render(&mut c, &mut out, &m, &s, &mut 1.0);
        assert_eq!(s.callbacks.load(Ordering::Acquire), 2);
        assert_eq!(s.consumed_total.load(Ordering::Acquire), 0);
    }

    #[test]
    fn render_counts_callbacks_with_empty_ring() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(0);
        let s = shared();
        let mut out = [0.0f32; 4];
        super::render(&mut c, &mut out, &m, &s, &mut 1.0);
        super::render(&mut c, &mut out, &m, &s, &mut 1.0);
        super::render(&mut c, &mut out, &m, &s, &mut 1.0);
        assert_eq!(s.callbacks.load(Ordering::Acquire), 3);
        assert_eq!(s.consumed_total.load(Ordering::Acquire), 0);
    }

    #[test]
    fn consumed_total_counts_popped_samples() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(10);
        let s = shared();
        let mut out = [0.0f32; 4];
        super::render(&mut c, &mut out, &m, &s, &mut 1.0);
        super::render(&mut c, &mut out, &m, &s, &mut 1.0);
        assert_eq!(s.consumed_total.load(Ordering::Acquire), 8);
    }

    #[test]
    fn consumed_total_counts_partial_pop() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(3);
        let s = shared();
        let mut out = [0.0f32; 4];
        super::render(&mut c, &mut out, &m, &s, &mut 1.0);
        assert_eq!(s.consumed_total.load(Ordering::Acquire), 3);
    }

    #[test]
    fn consumed_total_unchanged_when_paused() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(10);
        let s = shared();
        s.paused.store(true, Ordering::Release);
        let mut out = [0.0f32; 4];
        super::render(&mut c, &mut out, &m, &s, &mut 1.0);
        assert_eq!(s.consumed_total.load(Ordering::Acquire), 0);
    }

    #[test]
    fn flush_adds_cleared_count_to_consumed_total() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(10);
        let s = shared();
        m.request_flush();
        let mut out = [0.0f32; 4];
        super::render(&mut c, &mut out, &m, &s, &mut 1.0);
        assert_eq!(s.consumed_total.load(Ordering::Acquire), 10);
    }

    #[test]
    fn flush_while_paused_adds_cleared_count() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(10);
        let s = shared();
        s.paused.store(true, Ordering::Release);
        m.request_flush();
        let mut out = [0.0f32; 4];
        super::render(&mut c, &mut out, &m, &s, &mut 1.0);
        assert_eq!(s.consumed_total.load(Ordering::Acquire), 10);
    }

    #[test]
    fn unity_gain_is_bit_exact() {
        let m = PlayoutMonitor::new();
        let (mut p, mut c) = HeapRb::<f32>::new(16).split();
        let vals = [0.1f32, -0.3333333, 0.987654, f32::MIN_POSITIVE];
        for v in vals {
            p.push(v).unwrap();
        }
        let s = shared();
        let mut out = [0.0f32; 4];
        super::render(&mut c, &mut out, &m, &s, &mut 1.0);
        for (a, b) in out.iter().zip(vals) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
    }

    #[test]
    fn constant_gain_scales_samples() {
        let m = PlayoutMonitor::new();
        let (mut p, mut c) = HeapRb::<f32>::new(16).split();
        for _ in 0..8 {
            p.push(1.0).unwrap();
        }
        let s = shared();
        s.gain.store(0.5f32.to_bits(), Ordering::Release);
        let mut prev = 0.5;
        let mut out = [0.0f32; 8];
        super::render(&mut c, &mut out, &m, &s, &mut prev);
        assert!(out.iter().all(|v| (*v - 0.5).abs() < 1e-6));
        assert_eq!(prev, 0.5);
    }

    #[test]
    fn gain_ramps_from_previous_to_new_across_buffer() {
        let m = PlayoutMonitor::new();
        let (mut p, mut c) = HeapRb::<f32>::new(2048).split();
        for _ in 0..1000 {
            p.push(1.0).unwrap();
        }
        let s = shared();
        s.gain.store(0.0f32.to_bits(), Ordering::Release);
        let mut prev = 1.0;
        let mut out = [0.0f32; 1000];
        super::render(&mut c, &mut out, &m, &s, &mut prev);
        assert!(out[0] > 0.99, "first sample near old gain, got {}", out[0]);
        assert!(
            out[999] < 0.01,
            "last sample near new gain, got {}",
            out[999]
        );
        assert!(out.windows(2).all(|w| w[1] <= w[0] + 1e-6), "monotonic");
        assert_eq!(out[0], out[1], "both channels of a frame share gain");
        assert_eq!(prev, 0.0, "previous gain updated");
    }

    #[test]
    fn muting_ramps_down_over_one_callback_then_renders_exact_zeros() {
        let m = PlayoutMonitor::new();
        let (mut p, mut c) = HeapRb::<f32>::new(64).split();
        for _ in 0..24 {
            p.push(-0.5).unwrap();
        }
        let s = shared();
        let mut prev = 1.0;
        let mut out = [9.0f32; 8];
        super::render(&mut c, &mut out, &m, &s, &mut prev);
        assert_eq!(out, [-0.5; 8], "unmuted: untouched");

        s.muted.store(true, Ordering::Release);
        super::render(&mut c, &mut out, &m, &s, &mut prev);
        assert!(out[0] < -0.3, "ramping down: {out:?}");
        assert_eq!(
            out[6..].iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            [0, 0],
            "the ramp ends on +0.0: {out:?}"
        );
        super::render(&mut c, &mut out, &m, &s, &mut prev);
        assert!(
            out.iter().all(|v| v.to_bits() == 0),
            "exact zeros, not -0.0: {out:?}"
        );
        assert_eq!(
            s.consumed_total.load(Ordering::Acquire),
            24,
            "still consumed"
        );
        assert_eq!(s.callbacks.load(Ordering::Acquire), 3, "still beating");
        assert_eq!(
            f32::from_bits(s.gain.load(Ordering::Acquire)),
            1.0,
            "the volume is kept"
        );
    }

    #[test]
    fn unmuting_ramps_back_up_to_the_volume() {
        let m = PlayoutMonitor::new();
        let (mut p, mut c) = HeapRb::<f32>::new(64).split();
        for _ in 0..16 {
            p.push(1.0).unwrap();
        }
        let s = shared();
        s.muted.store(true, Ordering::Release);
        let mut prev = 0.0;
        let mut out = [0.0f32; 8];
        s.muted.store(false, Ordering::Release);
        super::render(&mut c, &mut out, &m, &s, &mut prev);
        assert!(out[0] < 0.3 && out[7] == 1.0, "ramped up: {out:?}");
        super::render(&mut c, &mut out, &m, &s, &mut prev);
        assert_eq!(out, [1.0; 8], "bit-exact again");
    }

    #[test]
    fn an_output_created_while_muted_is_silent_from_its_first_callback() {
        let m = PlayoutMonitor::new();
        let (mut p, mut c) = HeapRb::<f32>::new(64).split();
        for _ in 0..8 {
            p.push(-0.5).unwrap();
        }
        let s = shared();
        s.muted.store(true, Ordering::Release);
        let mut prev = initial_gain(&s);
        assert_eq!(prev, 0.0);
        let mut out = [9.0f32; 8];
        super::render(&mut c, &mut out, &m, &s, &mut prev);
        assert!(out.iter().all(|v| v.to_bits() == 0), "{out:?}");
    }

    #[test]
    fn an_output_created_unmuted_starts_at_the_volume() {
        let s = shared();
        s.gain.store(0.5f32.to_bits(), Ordering::Release);
        assert_eq!(initial_gain(&s), 0.5);
    }

    #[test]
    fn pause_then_mute_then_resume_renders_only_zeros() {
        let m = PlayoutMonitor::new();
        let (mut p, mut c) = HeapRb::<f32>::new(64).split();
        for _ in 0..16 {
            p.push(-0.5).unwrap();
        }
        let s = shared();
        let mut prev = 1.0;
        let mut out = [9.0f32; 8];
        s.paused.store(true, Ordering::Release);
        super::render(&mut c, &mut out, &m, &s, &mut prev);
        s.muted.store(true, Ordering::Release);
        super::render(&mut c, &mut out, &m, &s, &mut prev);
        s.paused.store(false, Ordering::Release);
        for _ in 0..2 {
            out = [9.0; 8];
            super::render(&mut c, &mut out, &m, &s, &mut prev);
            assert!(out.iter().all(|v| v.to_bits() == 0), "{out:?}");
        }
        assert_eq!(s.consumed_total.load(Ordering::Acquire), 16);
    }

    #[test]
    fn a_ramp_between_volumes_keeps_samples_as_they_are_but_signed_zeros() {
        let mut samples = [-0.0f32, 0.25, -0.25, 0.0];
        apply_gain(&mut samples, 0.5, 0.5);
        assert_eq!(
            samples.map(f32::to_bits),
            [0, 0.125f32.to_bits(), (-0.125f32).to_bits(), 0]
        );
    }

    #[test]
    fn effective_gain_is_zero_while_muted_and_the_volume_otherwise() {
        let s = shared();
        s.gain.store(0.5f32.to_bits(), Ordering::Release);
        assert_eq!(effective_gain(&s), 0.5);
        s.muted.store(true, Ordering::Release);
        assert_eq!(effective_gain(&s), 0.0);
    }

    #[test]
    fn frames_to_fill_uses_requested_when_nonzero_and_clamps() {
        assert_eq!(frames_to_fill(256, 1024), 256);
        assert_eq!(frames_to_fill(4096, 1024), 1024);
        assert_eq!(frames_to_fill(0, 1024), 1024);
        assert_eq!(frames_to_fill(1024, 1024), 1024);
    }

    /// Samples popped by a render, `None` if it was paused.
    fn popped(r: Rendered) -> Option<usize> {
        match r {
            Rendered::Paused => None,
            Rendered::Played { samples, .. } => Some(samples),
        }
    }

    #[test]
    fn render_without_flush_pops_normally() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(10);
        let mut out = [0.0f32; 4];
        assert_eq!(
            render_unity(&mut c, &mut out, &m, &PLAYING),
            Rendered::Played {
                samples: 4,
                underrun_warn: false
            }
        );
        assert_eq!(out, [0.0, 1.0, 2.0, 3.0]);
        assert_eq!(c.len(), 6);
    }

    #[test]
    fn paused_leaves_consumer_untouched_and_output_zeroed() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(10);
        let paused = AtomicBool::new(true);
        let mut out = [7.0f32; 4];
        assert_eq!(
            render_unity(&mut c, &mut out, &m, &paused),
            Rendered::Paused
        );
        assert_eq!(out, [0.0; 4]);
        assert_eq!(c.len(), 10);
    }

    #[test]
    fn paused_renders_do_not_count_as_drained() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(0);
        let paused = AtomicBool::new(true);
        let mut out = [0.0f32; 4];
        for _ in 0..(DRAINED_AFTER_SILENT_CALLBACKS * 2) {
            render_unity(&mut c, &mut out, &m, &paused);
        }
        assert!(!m.is_drained(), "paused callbacks must not be recorded");
    }

    #[test]
    fn silent_playing_renders_count_as_drained() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(0);
        let mut out = [0.0f32; 4];
        for _ in 0..DRAINED_AFTER_SILENT_CALLBACKS {
            render_unity(&mut c, &mut out, &m, &PLAYING);
        }
        assert!(m.is_drained());
    }

    #[test]
    fn serviced_flush_resets_drained() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(0);
        let mut out = [0.0f32; 4];
        for _ in 0..DRAINED_AFTER_SILENT_CALLBACKS {
            m.record(0, 4);
        }
        assert!(m.is_drained());
        m.request_flush();
        // Service the flush while paused so nothing is recorded afterwards.
        let paused = AtomicBool::new(true);
        render_unity(&mut c, &mut out, &m, &paused);
        assert!(!m.is_drained(), "flush must reset the drain tracking");
    }

    #[test]
    fn underrun_warn_is_reported_through_render_once_data_resumes() {
        let m = PlayoutMonitor::new();
        let (mut p, mut c) = ring_with(1);
        let mut out = [0.0f32; 4];
        assert_eq!(
            render_unity(&mut c, &mut out, &m, &PLAYING),
            Rendered::Played {
                samples: 1,
                underrun_warn: false
            }
        );
        for i in 0..4 {
            p.push(i as f32).unwrap();
        }
        assert_eq!(
            render_unity(&mut c, &mut out, &m, &PLAYING),
            Rendered::Played {
                samples: 4,
                underrun_warn: true
            }
        );
    }

    #[test]
    fn flush_is_serviced_while_paused() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(10);
        let paused = AtomicBool::new(true);
        let generation = m.request_flush();
        let mut out = [7.0f32; 4];
        assert_eq!(
            render_unity(&mut c, &mut out, &m, &paused),
            Rendered::Paused
        );
        assert!(c.is_empty());
        assert!(m.flush_acked(generation));
        assert_eq!(m.last_flush_drained(), 10);
    }

    #[test]
    fn unpausing_resumes_with_next_samples() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(10);
        let paused = AtomicBool::new(true);
        let mut out = [0.0f32; 4];
        render_unity(&mut c, &mut out, &m, &paused);
        paused.store(false, Ordering::Release);
        assert_eq!(popped(render_unity(&mut c, &mut out, &m, &paused)), Some(4));
        assert_eq!(out, [0.0, 1.0, 2.0, 3.0]);
    }

    #[test]
    fn flush_request_drains_on_next_render_and_acks() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(10);
        let generation = m.request_flush();
        assert!(!m.flush_acked(generation), "not acked before callback runs");
        let mut out = [0.0f32; 4];
        assert_eq!(
            popped(render_unity(&mut c, &mut out, &m, &PLAYING)),
            Some(0),
            "old audio must not be rendered"
        );
        assert!(c.is_empty());
        assert!(m.flush_acked(generation));
        assert_eq!(m.last_flush_drained(), 10);
    }

    #[test]
    fn flush_with_empty_ring_acks_with_zero() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(0);
        let generation = m.request_flush();
        let mut out = [0.0f32; 4];
        assert_eq!(
            popped(render_unity(&mut c, &mut out, &m, &PLAYING)),
            Some(0)
        );
        assert!(m.flush_acked(generation));
        assert_eq!(m.last_flush_drained(), 0);
    }

    #[test]
    fn flush_is_serviced_once() {
        let m = PlayoutMonitor::new();
        let (mut p, mut c) = ring_with(5);
        m.request_flush();
        let mut out = [0.0f32; 4];
        render_unity(&mut c, &mut out, &m, &PLAYING);
        p.push(9.0).unwrap();
        assert_eq!(
            popped(render_unity(&mut c, &mut out, &m, &PLAYING)),
            Some(1),
            "new audio after flush is kept"
        );
    }

    #[test]
    fn abandoned_flush_does_not_drain_later() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(5);
        let generation = m.request_flush();
        m.abandon_flush(generation);
        let mut out = [0.0f32; 4];
        assert_eq!(
            popped(render_unity(&mut c, &mut out, &m, &PLAYING)),
            Some(4)
        );
    }

    #[test]
    fn fresh_monitor_is_not_drained() {
        assert!(!PlayoutMonitor::new().is_drained());
    }

    #[test]
    fn partial_fill_is_not_drained() {
        let m = PlayoutMonitor::new();
        m.record(100, 512);
        assert!(!m.is_drained());
    }

    #[test]
    fn full_fill_is_not_drained() {
        let m = PlayoutMonitor::new();
        m.record(512, 512);
        assert!(!m.is_drained());
    }

    #[test]
    fn single_silent_callback_is_not_drained() {
        let m = PlayoutMonitor::new();
        m.record(512, 512);
        m.record(0, 512);
        assert!(!m.is_drained());
    }

    #[test]
    fn consecutive_silent_callbacks_are_drained() {
        let m = PlayoutMonitor::new();
        m.record(512, 512);
        for _ in 0..DRAINED_AFTER_SILENT_CALLBACKS {
            m.record(0, 512);
        }
        assert!(m.is_drained());
        m.record(0, 512);
        assert!(m.is_drained());
    }

    #[test]
    fn silent_counter_saturates_at_threshold() {
        let m = PlayoutMonitor::new();
        for _ in 0..(DRAINED_AFTER_SILENT_CALLBACKS * 10) {
            m.record(0, 512);
        }
        assert_eq!(
            m.silent_callbacks.load(Ordering::Relaxed),
            DRAINED_AFTER_SILENT_CALLBACKS
        );
    }

    #[test]
    fn data_after_silence_resets_drained() {
        let m = PlayoutMonitor::new();
        for _ in 0..DRAINED_AFTER_SILENT_CALLBACKS {
            m.record(0, 512);
        }
        assert!(m.is_drained());
        m.record(64, 512);
        assert!(!m.is_drained());
        m.record(0, 512);
        assert!(!m.is_drained(), "silence count restarts after data");
    }

    #[test]
    fn final_partial_fill_followed_by_silence_and_flush_does_not_warn() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(0);
        let mut out = [0.0f32; 4];
        assert!(!m.record(512, 512), "full fill must not warn");
        assert!(!m.record(10, 512), "partial fill is not judged yet");
        assert!(!m.record(0, 512), "silence does not settle it");
        // The next load flushes, which settles the pending fill as end of stream.
        m.request_flush();
        let paused = AtomicBool::new(true);
        render_unity(&mut c, &mut out, &m, &paused);
        assert!(
            !m.record(512, 512),
            "end-of-stream partial fill is expected"
        );
    }

    #[test]
    fn partial_fill_then_silence_then_data_warns_once() {
        let m = PlayoutMonitor::new();
        assert!(!m.record(10, 512));
        assert!(!m.record(0, 512));
        assert!(!m.record(0, 512));
        assert!(m.record(512, 512), "mid-track stall is a real underrun");
        assert!(!m.record(512, 512), "reported exactly once");
    }

    #[test]
    fn partial_fill_followed_by_data_warns_with_the_partial_fills_numbers() {
        let m = PlayoutMonitor::new();
        assert!(!m.record(10, 512));
        assert!(m.record(512, 512), "audio resumed: it was a real underrun");
        assert_eq!(
            m.last_underrun(),
            UnderrunReport {
                streak: 1,
                samples_provided: 10,
                samples_requested: 512
            }
        );
    }

    #[test]
    fn underrun_warning_throttled_to_first_and_every_hundredth() {
        let m = PlayoutMonitor::new();
        let warns = (0..200).filter(|_| m.record(10, 512)).count();
        assert_eq!(warns, 2, "199 partials judged so far: streaks 1 and 100");
        assert!(
            m.record(512, 512),
            "200th partial is judged by the next data"
        );
        assert_eq!(m.last_underrun().streak, 200);
    }

    #[test]
    fn silence_resets_underrun_streak() {
        let m = PlayoutMonitor::new();
        m.record(10, 512);
        assert!(m.record(10, 512));
        m.record(0, 512);
        assert!(m.record(512, 512), "pending fill survived the silence");
        assert_eq!(m.last_underrun().streak, 1, "streak restarts after silence");
    }

    #[test]
    fn flush_discards_pending_partial_fill() {
        let m = PlayoutMonitor::new();
        let (_p, mut c) = ring_with(0);
        let mut out = [0.0f32; 4];
        m.record(1, 4);
        m.request_flush();
        let paused = AtomicBool::new(true);
        render_unity(&mut c, &mut out, &m, &paused);
        assert!(!m.record(4, 4), "flushed partial fill must not be reported");
    }

    fn prop<'a>(props: &'a [(&'static str, String)], key: &str) -> Option<&'a str> {
        props
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn stream_properties_with_device_sets_node_rate_and_target() {
        let props = stream_properties(44_100, Some("dev"));
        assert_eq!(prop(&props, "node.rate"), Some("1/44100"));
        assert_eq!(prop(&props, "target.object"), Some("dev"));
        assert_eq!(prop(&props, "media.type"), Some("Audio"));
        assert_eq!(prop(&props, "audio.channels"), Some("2"));
    }

    #[test]
    fn stream_properties_without_device_has_no_target() {
        let props = stream_properties(96_000, None);
        assert_eq!(prop(&props, "node.rate"), Some("1/96000"));
        assert_eq!(prop(&props, "target.object"), None);
    }

    #[test]
    fn scratch_scales_with_rate() {
        assert_eq!(scratch_frames(44_100), 8192);
        assert_eq!(scratch_frames(48_000), 8192);
        assert_eq!(scratch_frames(96_000), 16_384);
        assert_eq!(scratch_frames(768_000), 131_072);
    }

    #[test]
    fn rt_events_are_counted_then_start_over_when_taken() {
        let events = RtEvents::default();
        assert!(events.take().is_empty());
        events.clamps.fetch_add(2, Ordering::Relaxed);
        events.missing_buffers.fetch_add(1, Ordering::Relaxed);
        events.underruns.fetch_add(3, Ordering::Relaxed);
        assert_eq!(
            events.take(),
            RtEventCounts {
                clamps: 2,
                missing_buffers: 1,
                underruns: 3
            }
        );
        assert!(events.take().is_empty(), "taking starts the count over");
    }

    #[test]
    fn clamp_to_scratch_never_exceeds_capacity() {
        assert_eq!(clamp_to_scratch(100, 8192), 100);
        assert_eq!(clamp_to_scratch(9000, 8192), 8192);
    }

    #[test]
    fn start_error_debug_shows_the_error_and_whether_the_consumer_is_home() {
        let (_p, c) = ring_with(1);
        let with = StartError {
            error: crate::AudioOutputError::AudioDevice("x".into()),
            consumer: Some(c),
        };
        let text = format!("{with:?}");
        assert!(text.contains("StartError") && text.contains("AudioDevice(\"x\")"));
        assert!(text.contains("consumer: true"), "{text}");
        let without = StartError {
            error: crate::AudioOutputError::AudioDevice("y".into()),
            consumer: None,
        };
        assert!(format!("{without:?}").contains("consumer: false"));
    }

    #[test]
    fn consumer_home_sends_the_consumer_home_once_when_dropped() {
        let (_p, c) = ring_with(4);
        let (home, arrived) = mpsc::sync_channel(1);
        let guard = ConsumerHome {
            consumer: Some(c),
            home,
        };
        assert!(
            arrived.try_recv().is_err(),
            "nothing is sent before the drop"
        );
        drop(guard);
        assert_eq!(arrived.try_recv().expect("home").len(), 4);
        assert!(arrived.try_recv().is_err());
    }

    #[test]
    fn consumer_home_without_a_consumer_sends_nothing() {
        let (home, arrived) = mpsc::sync_channel(1);
        drop(ConsumerHome {
            consumer: None,
            home,
        });
        assert!(arrived.try_recv().is_err());
    }

    #[test]
    fn fresh_output_shared_is_unpaused_unity_and_uncounted() {
        let s = OutputShared::new(Arc::new(AtomicBool::new(true)));
        assert!(s.paused.load(Ordering::Acquire));
        assert_eq!(s.consumed_total.load(Ordering::Acquire), 0);
        assert_eq!(f32::from_bits(s.gain.load(Ordering::Acquire)), 1.0);
        assert_eq!(s.callbacks.load(Ordering::Acquire), 0);
        assert!(!s.muted.load(Ordering::Acquire));
    }

    #[test]
    fn the_monitor_reports_the_numbers_of_the_underrun_it_warned_of() {
        let m = PlayoutMonitor::new();
        assert_eq!(m.last_underrun(), UnderrunReport::default());
        assert!(!m.record(3, 10));
        assert!(m.record(10, 10));
        assert_eq!(
            m.last_underrun(),
            UnderrunReport {
                streak: 1,
                samples_provided: 3,
                samples_requested: 10
            }
        );
    }

    #[test]
    fn a_flush_command_carries_its_acknowledgement_channel() {
        let (tx, rx) = mpsc::sync_channel(1);
        let StreamCommand::Flush(sender) = StreamCommand::Flush(tx) else {
            panic!("a flush");
        };
        sender.send(()).unwrap();
        assert!(rx.try_recv().is_ok());
        assert_eq!(format!("{:?}", StreamCommand::Shutdown), "Shutdown");
    }

    #[test]
    fn a_named_device_and_a_high_rate_still_fail_cleanly_without_a_daemon() {
        let (_p, c) = ring_with(2);
        let err = PipewireOutput::new_with_remote(
            c,
            shared(),
            384_000,
            Some("some.device"),
            Some("mdma-test-no-such-remote"),
        )
        .err()
        .expect("connecting to a missing remote must fail");
        assert!(matches!(
            err.error,
            crate::AudioOutputError::AudioDevice(ref m) if !m.is_empty()
        ));
        assert_eq!(err.consumer.expect("home").len(), 2);
    }

    #[test]
    fn new_without_daemon_returns_err_with_the_consumer() {
        let (_p, c) = ring_with(10);
        let err = PipewireOutput::new_with_remote(
            c,
            shared(),
            44_100,
            None,
            Some("mdma-test-no-such-remote"),
        )
        .err()
        .expect("connecting to a missing remote must fail");
        let consumer = err
            .consumer
            .expect("the mixer consumer must come home on a failed start");
        assert_eq!(consumer.len(), 10, "the ring content is intact");
    }
}
