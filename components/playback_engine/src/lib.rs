pub mod audio_config;
mod click;
mod error;
mod mixer;
mod output_watch;
mod playhead;
pub mod stream_rate;
mod track;

use std::{
    collections::HashMap,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc,
    },
    time::Instant,
};

pub use audio_config::{load_audio_config, save_audio_config, AudioOutputConfig};
pub use audio_decoder::{AudioSource, DecoderError, Source};
pub use audio_output::pipewire_devices::{self, AudioSink};
use audio_output::pipewire_output::{OutputShared, DEFAULT_CHANNELS};
pub use audio_output::{AudioOutputError, PipewireOutput};
use audio_output::{Output, SilentOutput, StartError};
pub use audio_types::{AudioSegment, DecodedSegment, SegmentIndex, SEGMENT_SIZE};
use click::ClickTrack;
pub use error::PlaybackError;
use mixer::{Mixer, MixerSnapshot, MixerStatus, Slot};
use output_watch::OutputWatch;
use playback_primitives::Db;
pub use playback_primitives::{Click, OutputHealth, PositionMs, Volume};
use playhead::{Playhead, Segment};
use ringbuf::{HeapConsumer, HeapRb};
pub use stream_rate::Conversion;
use stream_rate::{plan_stream, SinkRates, StreamPlan};
use tracing::info;
pub use track::Track;

use audio_output::pipewire_devices::list_sinks;

/// Track ring buffer size in f32 samples. Stereo: divide by 2 for frames;
/// divide by sample_rate for seconds of pre-decoded audio.
/// 131_072 = ~1.49 s at 44.1 kHz stereo, ~0.34 s at 192 kHz stereo.
const TRACK_BUFFER_SAMPLES: usize = 131_072;

/// Mixer ring buffer size in f32 samples.
/// 262_144 = ~2.97 s at 44.1 kHz stereo, ~0.68 s at 192 kHz stereo.
const MIXER_BUFFER_SAMPLES: usize = 262_144;

/// Engine-assigned track identifier (non-zero; 0 means "none" in the mixer).
pub type TrackId = u64;

/// How a source's samples are laid out: the one place milliseconds and
/// interleaved sample indexes (at the source rate) convert into each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SourceFormat {
    /// Channel count of the source (interleaving of its samples).
    channels: NonZeroU32,
    /// Native sample rate (frames per second) of the source.
    rate: NonZeroU32,
}

impl SourceFormat {
    fn new(channels: NonZeroU32, rate: NonZeroU32) -> Self {
        Self { channels, rate }
    }

    /// The layout of a source from what it reports. A source with no channels
    /// has no samples to index, nor has one with no rate (the decoder already
    /// defaults a rate the container omits, ADR-036 section 7).
    fn of_source(channels: u32, source_rate: u32) -> Result<Self, PlaybackError> {
        let channels = NonZeroU32::new(channels).ok_or(PlaybackError::NoFormat("channels"))?;
        let rate = NonZeroU32::new(source_rate).ok_or(PlaybackError::NoFormat("sample rate"))?;
        Ok(Self::new(channels, rate))
    }

    /// Interleaved sample index at `position` (saturating for absurd times).
    fn sample_index(self, position: PositionMs) -> usize {
        let frames = u128::from(position.as_millis()) * u128::from(self.rate.get()) / 1000;
        usize::try_from(frames * u128::from(self.channels.get())).unwrap_or(usize::MAX)
    }

    /// Position of the interleaved sample `index`.
    fn position(self, index: usize) -> PositionMs {
        let frames = index as u64 / u64::from(self.channels.get());
        PositionMs::new(frames * 1000 / u64::from(self.rate.get()))
    }
}

/// A track owned by the engine plus what is needed to account its position.
struct TrackEntry {
    track: Track,
    path: PathBuf,
    /// The stream rate the track is decoded to, and how the source gets there.
    plan: StreamPlan,
    /// Layout of the source's samples, for seeking by time.
    format: SourceFormat,
    /// The grid this track ticks along with while it plays (the editor's metronome); a track
    /// started afresh from it (a seek, an output switch) ticks the same.
    click: Option<Click>,
}

/// Which output plays: a speaker, or nothing (ADR-064 §6).
#[derive(Debug, Clone, PartialEq, Eq)]
enum OutputKind {
    /// The PipeWire stream to this device (`None` is PipeWire's default).
    Device(Option<String>),
    /// The silent output, which keeps time and throws the audio away.
    Silent,
}

/// What an output stream was opened with: which output and the rate samples
/// are fed at.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OutputSpec {
    kind: OutputKind,
    rate: NonZeroU32,
}

/// Opens the output `spec` asks for. The mixer consumer is in `consumer`:
/// `Ok(Some)` took it, `Ok(None)` opened nothing (an engine without outputs
/// records the spec and leaves the consumer to its caller), and an error
/// leaves it there when it could be recovered.
type OutputOpener = Box<
    dyn Fn(
            &mut Option<HeapConsumer<f32>>,
            &OutputShared,
            &OutputSpec,
        ) -> Result<Option<Output>, AudioOutputError>
        + Send,
>;

/// The opener of production: PipeWire for a device (on `remote`, `None` is the
/// default one), the silent output otherwise.
fn real_opener(remote: Option<String>) -> OutputOpener {
    Box::new(move |slot, shared, spec| {
        let Some(consumer) = slot.take() else {
            return Err(AudioOutputError::AudioDevice(
                "no mixer consumer to open an output with".to_string(),
            ));
        };
        let started = match &spec.kind {
            OutputKind::Device(device) => PipewireOutput::new_with_remote(
                consumer,
                shared.clone(),
                spec.rate.get(),
                device.as_deref(),
                remote.as_deref(),
            )
            .map(Output::Device),
            OutputKind::Silent => {
                SilentOutput::new(consumer, shared.clone(), spec.rate).map(Output::Silent)
            }
        };
        started.map(Some).map_err(|StartError { error, consumer }| {
            *slot = consumer;
            error
        })
    })
}

/// The opener of an engine without outputs: every output opens and nothing
/// runs.
#[cfg(any(test, feature = "test-support"))]
fn headless_opener() -> OutputOpener {
    Box::new(|_, _, _| Ok(None))
}

/// Where a preloaded track's audio currently is.
enum PreloadSlot {
    /// Registered with the mixer as its next track.
    Registered,
    /// Decoded at a rate other than the output's, so not registered with the
    /// mixer; the consumer waits here until the track is loaded
    /// (drain-then-reopen).
    Parked(HeapConsumer<f32>),
}

/// The track queued to follow the audible one.
struct Preload {
    id: TrackId,
    slot: PreloadSlot,
}

impl Preload {
    fn is_parked(&self) -> bool {
        matches!(self.slot, PreloadSlot::Parked(_))
    }
}

/// What moves the engine's background work (decoding, mixing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drive {
    /// A decoder thread per track and one mix thread: what runs in production.
    Threads,
    /// Nothing runs by itself: the engine steps decoders and the mixer when it
    /// waits for the mixer and when asked to ([`PlaybackEngine::settle_for_test`],
    /// [`PlaybackEngine::pull_for_test`]), so the work happens at known moments.
    /// Such an engine is headless: its opener runs no output (see
    /// [`headless_opener`]), as a real output callback would drain rings only
    /// the engine refills.
    #[cfg(any(test, feature = "test-support"))]
    Manual,
}

/// What runs the mixer: its thread, or (in tests) the caller.
enum MixRunner {
    /// The mix thread, joined on shutdown (`None` once joined).
    Thread(Option<std::thread::JoinHandle<()>>),
    /// No thread: the engine runs the mixer when it settles.
    #[cfg(any(test, feature = "test-support"))]
    Manual(std::sync::Mutex<ManualMix>),
}

impl MixRunner {
    fn drive(&self) -> Drive {
        match self {
            MixRunner::Thread(_) => Drive::Threads,
            #[cfg(any(test, feature = "test-support"))]
            MixRunner::Manual(_) => Drive::Manual,
        }
    }
}

/// The mixer, its commands and scratch buffer, in an engine driven by hand.
#[cfg(any(test, feature = "test-support"))]
struct ManualMix {
    mixer: Mixer,
    commands: mpsc::Receiver<MixerCommand>,
    scratch: Vec<f32>,
}

/// A track opened for decoding together with the consumer of its ring.
struct OpenedTrack {
    track: Track,
    consumer: HeapConsumer<f32>,
    format: SourceFormat,
    /// The stream rate the track is decoded to (the output rate it needs).
    plan: StreamPlan,
}

/// Open `path` and start its (stopped) decoder, decoded at the stream rate
/// [`plan_stream`] picks for `sink`: the source's own rate when the sink
/// supports it, otherwise a rate it does (the decoder resamples).
///
/// With `start` (interleaved sample index at the source rate) the source is
/// moved there before the decoder thread exists. A track is never seeked once
/// it is running: that was asynchronous, and reset the state a `play()` had
/// just set, leaving the track silently stopped.
fn open_track(
    path: &Path,
    sink: &SinkRates,
    start: Option<usize>,
    drive: Drive,
) -> Result<OpenedTrack, PlaybackError> {
    let source = AudioSource::new(path)?;
    if let Some(position) = start {
        source.seek(position)?;
    }
    let source_rate = source.sample_rate();
    let format = SourceFormat::of_source(u32::from(source.audio_channels()), source_rate)?;
    let plan = plan_stream(format.rate, sink);
    let (producer, consumer) = HeapRb::<f32>::new(TRACK_BUFFER_SAMPLES).split();
    // The decoder resamples source_rate -> plan.rate if they differ.
    let track = match drive {
        Drive::Threads => Track::new(source, producer, format.rate, plan.rate)?,
        #[cfg(any(test, feature = "test-support"))]
        Drive::Manual => Track::new_manual(source, producer, format.rate, plan.rate)?,
    };
    Ok(OpenedTrack {
        track,
        consumer,
        format,
        plan,
    })
}

/// The mixer slot for `track`, whose ring `consumer` is given, ticking along `click` if any.
fn make_slot(
    id: TrackId,
    consumer: HeapConsumer<f32>,
    track: &Track,
    click: Option<ClickTrack>,
) -> Slot {
    Slot {
        id,
        consumer,
        input_complete: track.input_complete(),
        click,
    }
}

/// One consistent reading of the engine's observable state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineStatus {
    /// The track being heard right now (switches at the exact output sample
    /// of a gapless boundary).
    pub audible: Option<TrackId>,
    /// The track that will play next: the one the mixer already promoted but
    /// that is not audible yet if any (committed, can no longer be
    /// replaced), otherwise the registered or parked preload.
    pub next: Option<TrackId>,
    /// The audible track was fully played out and nothing follows it
    /// gaplessly; see [`PlaybackEngine::status`].
    pub finished: bool,
    /// Audible position (from samples the output consumed), `None` if
    /// nothing is loaded.
    pub position_ms: Option<u64>,
    /// Duration of the audible track; `Some(0)` if unknown, `None` if
    /// nothing is loaded.
    pub duration_ms: Option<u64>,
    /// The output is emitting silence instead of consuming the mixer ring.
    pub paused: bool,
    /// Whether the output is pulling samples as of the last
    /// [`PlaybackEngine::reconcile`]. Independent of `paused`/transport state.
    pub output: OutputHealth,
    /// The rate the output stream was opened at, `None` while there is no
    /// output.
    pub output_rate: Option<u32>,
    /// The output renders silence (ADR-064); independent of transport and
    /// health: the track plays on and the position advances.
    pub muted: bool,
    /// How the audible track's source reaches the stream; `None` if nothing
    /// is loaded.
    pub conversion: Option<Conversion>,
    /// The node plays on the silent output because there is no usable speaker
    /// (ADR-064 §6). Not on the wire: it is for logs and tests, the node shows
    /// as muted and its speaker as absent.
    pub silent: bool,
}

/// What a reader saw in one go: playhead (with mixer promotions folded in and
/// the audible switch applied), the consumed counter used for that, and the
/// mixer snapshot used for that.
struct Observed {
    playhead: Playhead,
    consumed: u64,
    mixer: MixerSnapshot,
}

pub struct PlaybackEngine {
    /// Every live track (audible, pending, preload, and ones the mixer still
    /// references), keyed by id. Pruned by [`PlaybackEngine::reconcile`]. The
    /// engine is the single owner of track lifetime: see
    /// [`PlaybackEngine::is_live`].
    tracks: HashMap<TrackId, TrackEntry>,
    playhead: Playhead,
    preload: Option<Preload>,
    next_track_id: TrackId,
    mixer_status: Arc<MixerStatus>,
    audio_output: Option<Output>,
    /// Judges the output's callback heartbeat; `None` while there is no
    /// output, and for the silent one (which has no speaker to judge).
    output_watch: Option<OutputWatch>,
    /// The silent output is the one that plays (ADR-064 §6): the speaker could
    /// not be used. Stays until the node is unmuted, a speaker is chosen, or
    /// the engine restarts; never leaves by itself.
    silent: bool,
    mixer_consumer: Option<HeapConsumer<f32>>,
    /// What the live output stream was opened with; `None` while there is none.
    /// A headless engine records what it would have opened.
    current_output: Option<OutputSpec>,
    /// What is known of the rates the selected sink accepts, which
    /// [`plan_stream`] plans for.
    sinks: SinkKnowledge,
    /// Asks PipeWire about a sink; replaced in a headless engine, which never
    /// talks to PipeWire.
    lookup: SinkLookup,
    /// Opens the outputs; replaced in tests, which fail or skip the opening.
    opener: OutputOpener,
    command_sender: mpsc::Sender<MixerCommand>,
    /// What runs the mixer; decoders follow its [`Drive`].
    mix: MixRunner,
    /// Engine-owned state shared with the output callback; survives output
    /// re-creation. `paused`: while set the callback emits silence and keeps
    /// the mixer ring untouched (but still services flushes). `consumed_total`
    /// drives position accounting; `gain` is the linear volume.
    shared: OutputShared,
    mix_thread_running: Arc<AtomicBool>,
    config_path: Option<PathBuf>,
    audio_config: AudioOutputConfig,
}

enum MixerCommand {
    /// Replace the current track (drops any pending next).
    RegisterTrack { slot: Slot },
    /// Preload the track that follows the current one gaplessly.
    RegisterNext { slot: Slot },
    /// Drop the pending next if it still has this id (ignored if already promoted).
    ClearNext { id: u64 },
    /// Drop current and next without replacing them.
    /// After this, the mixer stops pulling samples until a RegisterTrack arrives.
    ///
    /// The mix thread clears both slots and then signals `done`, so
    /// the sender knows no further track samples will reach the mixer ring.
    ClearTrack { done: mpsc::SyncSender<()> },
    /// Drop only the current track while the pending next is `keep`, which
    /// stays (and is not promoted). Answers whether it dropped it: not when
    /// the mixer promoted `keep` on its own first.
    DetachCurrent {
        keep: u64,
        done: mpsc::SyncSender<bool>,
    },
    /// Make the pending next (if it has this id) the current track. Replies
    /// with the mixer's `produced_total` at that instant, or `None` if the id
    /// is not the pending next.
    PromoteNext {
        id: u64,
        done: mpsc::SyncSender<Option<u64>>,
    },
}

/// One iteration of the mix thread: apply pending commands, then mix.
/// Non-blocking (the mixer only moves what fits in the output ring).
fn mix_step(mixer: &mut Mixer, temp_buffer: &mut [f32], commands: &mpsc::Receiver<MixerCommand>) {
    while let Ok(cmd) = commands.try_recv() {
        match cmd {
            MixerCommand::RegisterTrack { slot } => {
                tracing::debug!("MIX THREAD: Registering new track");
                mixer.register_current(slot);
            }
            MixerCommand::RegisterNext { slot } => {
                tracing::debug!("MIX THREAD: Registering next track");
                mixer.register_next(slot);
            }
            MixerCommand::ClearNext { id } => {
                mixer.clear_next(id);
            }
            MixerCommand::ClearTrack { done } => {
                tracing::debug!("MIX THREAD: Clearing track slots");
                mixer.clear_all();
                let _ = done.send(());
            }
            MixerCommand::DetachCurrent { keep, done } => {
                tracing::debug!("MIX THREAD: Detaching current track before {keep}");
                let _ = done.send(mixer.clear_current_before(keep));
            }
            MixerCommand::PromoteNext { id, done } => {
                tracing::info!("MIX THREAD: Promoting preloaded track {id}");
                let _ = done.send(mixer.promote_next(id));
            }
        }
    }
    let l = temp_buffer.len();
    if let Err(e) = mixer.mix(temp_buffer, l) {
        tracing::error!("MIX THREAD: Error mixing: {}", e);
    }
}

/// Mix-thread body: step, sleep, until `running` is cleared.
fn run_mix_loop(
    mut mixer: Mixer,
    commands: mpsc::Receiver<MixerCommand>,
    running: Arc<AtomicBool>,
) {
    let mut temp_buffer = vec![0.0f32; MIX_BLOCK_SAMPLES];
    while running.load(Ordering::Acquire) {
        mix_step(&mut mixer, &mut temp_buffer, &commands);
        std::thread::sleep(std::time::Duration::from_micros(500));
    }
}

/// How many samples one [`PlaybackEngine::pull_until_for_test`] pull takes, and
/// how many pulls it makes at most (the longest fixture needs a few thousand).
#[cfg(any(test, feature = "test-support"))]
pub const PULL_BLOCK_SAMPLES: usize = 2_048;
#[cfg(any(test, feature = "test-support"))]
pub const PULL_LIMIT: usize = 100_000;

/// Samples the mixer moves per step.
const MIX_BLOCK_SAMPLES: usize = 1920 * 2;

/// How long to wait for the mix thread to acknowledge a command.
const MIX_ACK_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(50);

/// What the engine knows of the rates of the sink it plays to.
enum SinkKnowledge {
    /// Not asked yet, or the sink could not be seen: PipeWire was not up, or
    /// the device does not exist yet (a USB sink at boot). Asked again before
    /// the next track is planned.
    Unresolved,
    /// The sink was seen. Its rates may still be [`SinkRates::Unknown`] when it
    /// listed none. Forgotten (back to `Unresolved`) when the output is
    /// re-created because it stalled or failed to open: the sink may be gone
    /// or changed.
    Resolved(SinkRates),
}

impl SinkKnowledge {
    /// What to plan with: nothing is assumed of a sink that was not seen.
    fn rates(&self) -> SinkRates {
        match self {
            Self::Unresolved => SinkRates::Unknown,
            Self::Resolved(rates) => rates.clone(),
        }
    }
}

/// Looks up the sink named by the argument, or PipeWire's default sink for
/// `None`. `Ok(None)` when there is no such sink (yet).
type SinkLookup = Box<dyn Fn(Option<&str>) -> Result<Option<AudioSink>, AudioOutputError> + Send>;

impl PlaybackEngine {
    pub fn new(config_path: PathBuf) -> Result<Self, PlaybackError> {
        let audio_config = load_audio_config(&config_path)?;
        Ok(Self::build(
            Some(config_path),
            audio_config,
            Box::new(pipewire_devices::lookup_sink),
            real_opener(None),
            Drive::Threads,
        ))
    }

    /// `config_path` is where a chosen output is saved; `None` keeps the
    /// config in memory only.
    fn build(
        config_path: Option<PathBuf>,
        audio_config: AudioOutputConfig,
        lookup: SinkLookup,
        opener: OutputOpener,
        drive: Drive,
    ) -> Self {
        let (command_sender, command_receiver) = std::sync::mpsc::channel();

        // Create ringbuffer for mixer output.
        let mixer_rb = HeapRb::<f32>::new(MIXER_BUFFER_SAMPLES);
        let (mixer_producer, mixer_consumer) = mixer_rb.split();

        let mixer = Mixer::new(mixer_producer);
        let mixer_status = mixer.status();

        let mix_thread_running = Arc::new(AtomicBool::new(true));
        let running = Arc::clone(&mix_thread_running);

        let mix = match drive {
            // Start the mix thread with command receiver
            Drive::Threads => MixRunner::Thread(Some(std::thread::spawn(move || {
                tracing::info!("MIX THREAD: Started, will process audio");
                run_mix_loop(mixer, command_receiver, running);
                tracing::info!("MIX THREAD: Exiting cleanly");
            }))),
            #[cfg(any(test, feature = "test-support"))]
            Drive::Manual => MixRunner::Manual(std::sync::Mutex::new(ManualMix {
                mixer,
                commands: command_receiver,
                scratch: vec![0.0f32; MIX_BLOCK_SAMPLES],
            })),
        };

        Self {
            tracks: HashMap::new(),
            playhead: Playhead::default(),
            preload: None,
            next_track_id: 1,
            mixer_status,
            audio_output: None,
            output_watch: None,
            silent: false,
            mixer_consumer: Some(mixer_consumer),
            current_output: None,
            sinks: SinkKnowledge::Unresolved,
            lookup,
            opener,
            command_sender,
            mix,
            shared: {
                let shared = OutputShared::new(Arc::new(AtomicBool::new(true)));
                shared.muted.store(audio_config.muted, Ordering::Release);
                shared
            },
            mix_thread_running,
            config_path,
            audio_config,
        }
    }

    /// An engine that never opens an audio output, so the real decoder, mixer
    /// and seek path run on a machine without a sound server (CI). Nothing is
    /// heard and positions do not advance, as no output consumes samples. It
    /// never asks PipeWire about sinks either: every sink is unknown until
    /// [`apply_output_for_test`](Self::apply_output_for_test) says otherwise.
    ///
    /// Nothing runs in the background either: decoders and the mixer move only
    /// when [`settle_for_test`](Self::settle_for_test), an operation that waits
    /// for the mixer, or [`pull_for_test`](Self::pull_for_test) runs them, so a
    /// test sees exactly the state it caused.
    #[cfg(any(test, feature = "test-support"))]
    pub fn new_headless(config_path: PathBuf) -> Result<Self, PlaybackError> {
        let audio_config = load_audio_config(&config_path)?;
        Ok(Self::build(
            Some(config_path),
            audio_config,
            Box::new(|_| Ok(None)),
            headless_opener(),
            Drive::Manual,
        ))
    }

    /// [`new_headless`](Self::new_headless) with the config given as a value:
    /// nothing is read from or saved to disk.
    #[cfg(any(test, feature = "test-support"))]
    pub fn new_headless_with_config(config: AudioOutputConfig) -> Self {
        Self::build(
            None,
            config,
            Box::new(|_| Ok(None)),
            headless_opener(),
            Drive::Manual,
        )
    }

    /// Make the speaker of a headless engine fail to open while `broken` is
    /// set, so the fall back to the silent output (ADR-064 §6) can be shown
    /// without a sound server. The silent output always opens.
    #[cfg(any(test, feature = "test-support"))]
    pub fn break_speaker_for_test(&mut self, broken: Arc<AtomicBool>) {
        self.opener = Box::new(move |_, _, spec| {
            let is_device = matches!(spec.kind, OutputKind::Device(_));
            if is_device && broken.load(Ordering::Acquire) {
                return Err(AudioOutputError::AudioDevice("no speaker".to_string()));
            }
            Ok(None)
        });
    }

    /// Make a headless engine's PipeWire list a sink accepting any rate while
    /// `listed` is set, and none otherwise: the speaker being plugged in or
    /// switched off, whether or not it then opens (`break_speaker_for_test`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn list_speaker_for_test(&mut self, listed: Arc<AtomicBool>) {
        self.lookup = Box::new(move |_| {
            Ok(listed.load(Ordering::Acquire).then(|| AudioSink {
                id: 1,
                name: "test-speaker".to_string(),
                description: String::new(),
                max_sample_rate: 48_000,
                rates: SinkRates::Unknown,
            }))
        });
    }

    /// Run the work the threads would have done, until there is nothing left
    /// that can move: every track's decoder, then the mixer, again and again
    /// until neither changes anything (the rings are full, the tracks idle).
    /// A threaded engine has nothing to run by hand and ignores this.
    #[cfg(any(test, feature = "test-support"))]
    pub fn settle_for_test(&self) {
        let MixRunner::Manual(manual) = &self.mix else {
            return;
        };
        // Bounded, though a full settle takes far fewer rounds.
        for _ in 0..1_000_000 {
            let mut changed = false;
            for entry in self.tracks.values() {
                changed |= entry.track.pump();
            }
            let before = self.mixer_status.produced_total();
            let mut guard = manual.lock().unwrap();
            let ManualMix {
                mixer,
                commands,
                scratch,
            } = &mut *guard;
            mix_step(mixer, scratch, commands);
            changed |= self.mixer_status.produced_total() != before;
            drop(guard);
            if !changed {
                return;
            }
        }
        panic!("the engine did not settle");
    }

    /// Wait for the answer to a command sent to the mixer: for a mix thread,
    /// up to [`MIX_ACK_TIMEOUT`]; for a mixer driven by hand, run it first and
    /// then see whether it answered.
    fn await_ack<T>(&self, answers: &mpsc::Receiver<T>) -> Result<T, mpsc::RecvTimeoutError> {
        #[cfg(any(test, feature = "test-support"))]
        if matches!(self.mix, MixRunner::Manual(_)) {
            self.settle_for_test();
            return answers
                .try_recv()
                .map_err(|_| mpsc::RecvTimeoutError::Timeout);
        }
        answers.recv_timeout(MIX_ACK_TIMEOUT)
    }

    /// Stand in for the output callback of a headless engine: unless paused,
    /// pop up to `max_samples` from the mixer ring and count them as consumed
    /// (which is what moves the playhead). Returns how many were consumed.
    /// The samples go through the output's own render (gain, mute): see
    /// [`pull_samples_for_test`](Self::pull_samples_for_test).
    ///
    /// On an engine driven by hand the decoders and the mixer are settled
    /// before and after, so what the output would have found is in the ring,
    /// and what it frees is refilled.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pull_for_test(&mut self, max_samples: usize) -> usize {
        self.pull_samples_for_test(max_samples).len()
    }

    /// Pull [`PULL_BLOCK_SAMPLES`] at a time, as the output would, until `done`
    /// holds of the engine's status. Nothing runs in the background, so this
    /// counts pulls ([`PULL_LIMIT`]) instead of waiting; it panics if `done`
    /// never holds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pull_until_for_test(&mut self, what: &str, done: impl Fn(&EngineStatus) -> bool) {
        for _ in 0..PULL_LIMIT {
            self.pull_for_test(PULL_BLOCK_SAMPLES);
            if done(&self.status()) {
                return;
            }
        }
        panic!("never reached {what}; status: {:?}", self.status());
    }

    /// [`pull_for_test`](Self::pull_for_test) that returns what the output
    /// would have played: up to `max_samples`, rendered as the output
    /// callback renders them (volume, mute). Empty while paused.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pull_samples_for_test(&mut self, max_samples: usize) -> Vec<f32> {
        self.settle_for_test();
        let samples = self.pull_ring(max_samples);
        self.settle_for_test();
        samples
    }

    /// One output callback's worth of up to `max_samples`, through the
    /// output's render. The gain starts where it is heading (no ramp across
    /// pulls), so a mute shows at once.
    #[cfg(any(test, feature = "test-support"))]
    fn pull_ring(&mut self, max_samples: usize) -> Vec<f32> {
        use audio_output::pipewire_output::{initial_gain, render, PlayoutMonitor, Rendered};
        let Some(consumer) = self.mixer_consumer.as_mut() else {
            return Vec::new();
        };
        let mut out = vec![0.0f32; max_samples];
        let mut prev_gain = initial_gain(&self.shared);
        match render(
            consumer,
            &mut out,
            &PlayoutMonitor::new(),
            &self.shared,
            &mut prev_gain,
        ) {
            Rendered::Paused => Vec::new(),
            Rendered::Played { samples, .. } => {
                out.truncate(samples);
                out
            }
        }
    }

    /// Signal the mix thread to stop and wait for it to join.
    pub fn shutdown(&mut self) {
        self.mix_thread_running.store(false, Ordering::Release);
        self.join_mix_thread();
    }

    fn join_mix_thread(&mut self) {
        match &mut self.mix {
            MixRunner::Thread(handle) => {
                if let Some(handle) = handle.take() {
                    let _ = handle.join();
                }
            }
            #[cfg(any(test, feature = "test-support"))]
            MixRunner::Manual(_) => {}
        }
    }

    /// Enumerate available audio output sinks via pw-dump.
    pub fn list_outputs(&self) -> Result<Vec<AudioSink>, PlaybackError> {
        list_sinks().map_err(PlaybackError::AudioOutput)
    }

    /// Return the current audio output configuration.
    pub fn get_output(&self) -> &AudioOutputConfig {
        &self.audio_config
    }

    /// Select a named audio output device.
    ///
    /// Looks up the device in PipeWire to learn the rates it accepts, persists
    /// the device, then moves playback onto it (`apply_output`). A track that
    /// is audible restarts from where it is heard, a playing one keeps
    /// playing and a paused one stays paused; the caller only has to carry
    /// its own per-track data over to the track's new id.
    pub fn set_output(&mut self, device_name: String) -> Result<AudioOutputConfig, PlaybackError> {
        let rates = self.find_speaker(Some(&device_name))?.rates;

        let new_config = AudioOutputConfig {
            device_name: Some(device_name.clone()),
            sample_rate: None,
            muted: self.audio_config.muted,
        };
        if let Some(path) = &self.config_path {
            save_audio_config(path, &new_config)?;
        }

        self.apply_output(device_name, rates)?;
        Ok(self.audio_config.clone())
    }

    /// Mute or unmute the node (ADR-064): the output keeps running and
    /// consuming, so the position, health and plays are unchanged, and it
    /// renders silence instead of the music. Takes effect on the next output
    /// callback (ramped over it, so no click) and holds across track changes,
    /// gapless switches, previews and output re-creation. Persisted with the
    /// audio config, so it survives a restart.
    ///
    /// Unmuting a node that plays silently needs its speaker back: with the
    /// sink missing it is refused ([`PlaybackError::NoSpeaker`]) before
    /// anything changes, so the node stays silent and muted, saved as such.
    pub fn set_muted(&mut self, muted: bool) -> Result<AudioOutputConfig, PlaybackError> {
        let speaker = if !muted && self.silent {
            Some(self.find_speaker(self.audio_config.device_name.as_deref())?)
        } else {
            None
        };
        let new_config = AudioOutputConfig {
            muted,
            ..self.audio_config.clone()
        };
        if let Some(path) = &self.config_path {
            save_audio_config(path, &new_config)?;
        }
        self.audio_config = new_config;
        self.shared.muted.store(muted, Ordering::Release);
        info!("Output {}", if muted { "muted" } else { "unmuted" });
        if let Some(speaker) = speaker {
            // The node plays silently because the speaker failed (ADR-064 §6):
            // unmuting is a request to hear it, so the device is tried again.
            // Should it fail again the engine falls back and mutes once more.
            self.back_to_speaker(speaker.rates)?;
        }
        Ok(self.audio_config.clone())
    }

    /// The sink named `device`, or PipeWire's default one, as PipeWire says
    /// now. `None` when it is not listed or PipeWire cannot be asked; the log
    /// says which. What that means is up to the caller.
    fn look_up_sink(&self, device: Option<&str>) -> Option<AudioSink> {
        match (self.lookup)(device) {
            Ok(Some(sink)) => Some(sink),
            Ok(None) => {
                tracing::warn!("Output sink {device:?} not found");
                None
            }
            Err(e) => {
                tracing::warn!("Could not look up the output sink: {e}");
                None
            }
        }
    }

    /// The sink the node would play on, which an explicit request to hear the
    /// speaker needs: not listed, or not to be asked about, is no speaker.
    fn find_speaker(&self, device: Option<&str>) -> Result<AudioSink, PlaybackError> {
        self.look_up_sink(device).ok_or(PlaybackError::NoSpeaker)
    }

    /// Whether the output renders silence; see [`set_muted`](Self::set_muted).
    pub fn is_muted(&self) -> bool {
        self.shared.muted.load(Ordering::Acquire)
    }

    /// [`apply_output`](Self::apply_output) for tests, which have no
    /// PipeWire to look the sink up in.
    #[cfg(any(test, feature = "test-support"))]
    pub fn apply_output_for_test(
        &mut self,
        device_name: String,
        rates: SinkRates,
    ) -> Result<(), PlaybackError> {
        self.apply_output(device_name, rates)
    }

    /// Make `device_name`, which accepts `rates`, the output.
    ///
    /// A track that is audible restarts from where it is heard, through the
    /// normal seek path: it is planned again for the new sink, and the output
    /// is re-created on the new device at the planned rate. This owns the
    /// transport state: a track that was playing keeps playing, a paused one
    /// stays paused. The preload is gone (the seek path drops it). With
    /// nothing loaded the output is just closed; the next track opens it.
    ///
    /// Choosing a speaker while the node plays silently (ADR-064 §6) tries the
    /// device again; the mute stays as it is. If the device cannot be opened
    /// the engine falls back to the silent output and mutes.
    fn apply_output(&mut self, device_name: String, rates: SinkRates) -> Result<(), PlaybackError> {
        self.reconcile();
        info!("Switching output to {device_name:?}, which accepts {rates:?}");
        self.audio_config.device_name = Some(device_name);
        self.back_to_speaker(rates)
    }

    /// Move the audible track onto the output as it now should be (device or
    /// silent), through the seek path: it restarts from where it is heard, a
    /// playing track keeps playing and a paused one stays paused. With nothing
    /// loaded the output is just closed; the next track opens it.
    ///
    /// If the replay fails the output is closed too: the flags (`silent`,
    /// the mute) were already changed, so no output may keep running that
    /// disagrees with them. The next load opens whatever `silent` says.
    fn replay_on_output(&mut self) -> Result<(), PlaybackError> {
        let replayed = self.replay_audible();
        if replayed.is_err() {
            self.close_output();
        }
        replayed
    }

    fn replay_audible(&mut self) -> Result<(), PlaybackError> {
        let Some(position) = self.status().position_ms else {
            self.close_output();
            return Ok(());
        };
        let was_playing = !self.is_paused();
        self.seek_ms(PositionMs::new(position))?;
        if was_playing {
            self.play()?;
        }
        Ok(())
    }

    /// Play on the silent output from now on, and mute (ADR-064 §6). The mute
    /// is the node's ordinary, persisted one; nothing remembers who set it.
    /// Persisting is best effort here: the fallback must not fail on a full
    /// disk, and it only matters across a restart.
    fn enter_silent(&mut self) {
        info!("No usable speaker: switching to the silent output and muting");
        self.silent = true;
        self.audio_config.muted = true;
        self.shared.muted.store(true, Ordering::Release);
        if let Some(path) = &self.config_path {
            if let Err(e) = save_audio_config(path, &self.audio_config) {
                tracing::warn!("Could not save the mute after falling back to silent: {e}");
            }
        }
    }

    /// Stop playing on the silent output, if it does, and play on the speaker,
    /// whose sink was just seen accepting `rates`: the audible track moves
    /// there through the seek path (`replay_on_output`).
    fn back_to_speaker(&mut self, rates: SinkRates) -> Result<(), PlaybackError> {
        if self.silent {
            info!("Leaving the silent output: trying the speaker again");
            self.silent = false;
        }
        self.sinks = SinkKnowledge::Resolved(rates);
        self.replay_on_output()
    }

    /// Fall back to the silent output if the speaker stopped pulling samples
    /// while something is loaded (ADR-028 `Stalled`). The audible track
    /// restarts on the silent output through the output-switch seek path, so
    /// it carries on where it was heard and keeps playing or paused; the node
    /// is muted. Returns whether it fell back, in which case the audible track
    /// has a new id. Call it where the output is polled; it is not part of
    /// [`reconcile`](Self::reconcile).
    pub fn silence_if_stalled(&mut self) -> Result<bool, PlaybackError> {
        self.silence_if_stalled_at(Instant::now())
    }

    /// [`silence_if_stalled`](Self::silence_if_stalled) with an explicit
    /// clock, so it is testable without sleeping.
    fn silence_if_stalled_at(&mut self, now: Instant) -> Result<bool, PlaybackError> {
        self.reconcile_at(now);
        if self.silent
            || self.output_verdict() != Some(OutputHealth::Stalled)
            || self.audible_track_id().is_none()
        {
            return Ok(false);
        }
        tracing::warn!("The output stalled with a track loaded");
        self.enter_silent();
        self.replay_on_output()?;
        Ok(true)
    }

    /// The rates to plan the next track with. A sink not seen yet is looked
    /// up now, so a sink that appears after the engine started (a USB DAC at
    /// boot) or a PipeWire that was not up yet is picked up by the next
    /// track. With no device selected that is PipeWire's default sink.
    ///
    /// While the node plays silently there is no sink to plan for: the silent
    /// output takes every rate, so a track plays at its own.
    fn sink_rates(&mut self) -> SinkRates {
        if self.silent {
            return SinkRates::Unknown;
        }
        if matches!(self.sinks, SinkKnowledge::Unresolved) {
            // Not seeing the sink leaves its rates unchecked; the device is
            // opened all the same (it may come up before the next track).
            if let Some(sink) = self.look_up_sink(self.audio_config.device_name.as_deref()) {
                info!("Output sink {:?} accepts {:?}", sink.name, sink.rates);
                self.sinks = SinkKnowledge::Resolved(sink.rates);
            }
        }
        self.sinks.rates()
    }

    fn alloc_track_id(&mut self) -> TrackId {
        let id = self.next_track_id;
        self.next_track_id += 1;
        id
    }

    /// The output the engine wants at `rate`: the silent one while the node
    /// plays silently, otherwise the selected device.
    fn output_spec(&self, rate: NonZeroU32) -> OutputSpec {
        OutputSpec {
            kind: if self.silent {
                OutputKind::Silent
            } else {
                OutputKind::Device(self.audio_config.device_name.clone())
            },
            rate,
        }
    }

    /// Make sure an output exists at `target_rate`, re-creating it (and
    /// recovering the mixer consumer from the old one) when the rate differs.
    /// A headless engine records the output it would have opened.
    ///
    /// Never returns `Ok` without an output. A device that cannot be opened
    /// is not an error: the engine falls back to the silent output and mutes
    /// (ADR-064 §6), so the node still plays. Only the silent output failing
    /// is, which leaves the consumer in `mixer_consumer` and the output
    /// absent, so the next call tries again.
    ///
    /// A switch runs it before the cut, while the old track still plays: a
    /// new output starts paused, so the old track is not heard at the new
    /// rate. If none can be opened the output before is opened again, with
    /// the pause, silence and mute as they were, so the old track plays on;
    /// if that fails too the error is [`PlaybackError::OutputGone`].
    fn ensure_output(&mut self, target_rate: NonZeroU32) -> Result<(), PlaybackError> {
        let verdict = self.output_verdict();
        let target = self.output_spec(target_rate);
        if !needs_new_output(self.current_output.as_ref(), &target, verdict) {
            return Ok(());
        }
        let previous = self.current_output.clone();
        let (was_silent, was_muted) = (self.silent, self.audio_config.muted);
        let was_paused = self.shared.paused.swap(true, Ordering::AcqRel);
        let Err(error) = self.replace_output(target, verdict) else {
            return Ok(());
        };
        self.shared.paused.store(was_paused, Ordering::Release);
        match previous.map(|old| self.open_output(&old)) {
            Some(Ok(())) => {
                self.silent = was_silent;
                if self.audio_config.muted != was_muted {
                    self.keep_mute(was_muted);
                }
                Err(error)
            }
            _ => Err(PlaybackError::OutputGone(Box::new(error))),
        }
    }

    /// Set the mute back to `muted` after a fall back to silent that was
    /// undone. Persisting is best effort, as in [`Self::enter_silent`].
    fn keep_mute(&mut self, muted: bool) {
        self.audio_config.muted = muted;
        self.shared.muted.store(muted, Ordering::Release);
        if let Some(path) = &self.config_path {
            if let Err(e) = save_audio_config(path, &self.audio_config) {
                tracing::warn!("Could not save the mute: {e}");
            }
        }
    }

    /// Close the output and open `target` instead (see [`Self::ensure_output`]).
    fn replace_output(
        &mut self,
        target: OutputSpec,
        verdict: Option<OutputHealth>,
    ) -> Result<(), PlaybackError> {
        if verdict == Some(OutputHealth::Stalled) {
            tracing::warn!("ensure_output: output stalled, re-creating the PipeWire stream");
            // The sink may be gone or changed (a default sink that moved, a
            // DAC plugged back in with other rates): see it again.
            self.sinks = SinkKnowledge::Unresolved;
        }

        // Recover the consumer from the old output (if any) so we can hand it
        // to the new one without touching the mix thread. Audio left in the
        // ring belongs to the old stream and must not reach the new one.
        self.close_output();
        info!("Creating {:?} output at {}Hz", target.kind, target.rate);
        let Err(error) = self.open_output(&target) else {
            return Ok(());
        };
        if target.kind == OutputKind::Silent {
            return Err(error);
        }
        tracing::warn!("The output device cannot be opened, playing silently: {error}");
        // The sink the rate was planned for may not be there any more.
        self.sinks = SinkKnowledge::Unresolved;
        self.enter_silent();
        let silent = self.output_spec(target.rate);
        self.open_output(&silent)
    }

    /// The output watch's verdict, `None` while there is no output.
    fn output_verdict(&self) -> Option<OutputHealth> {
        self.output_watch.as_ref().map(OutputWatch::verdict)
    }

    /// Shut the output down (if any) and take its mixer consumer back. Always
    /// leaves the engine without an output: no watch, no output spec. Audio
    /// still in the mixer ring belongs to the old stream (a stalled one never
    /// played it) and is discarded.
    fn close_output(&mut self) {
        if let Some(old_output) = self.audio_output.take() {
            match old_output.shutdown() {
                Some(consumer) => self.mixer_consumer = Some(consumer),
                None => tracing::error!(
                    "close_output: could not recover the mixer consumer from the old PipeWire output"
                ),
            }
        }
        if let Some(consumer) = self.mixer_consumer.as_mut() {
            discard_residue(consumer, &self.shared.consumed_total);
        }
        self.output_watch = None;
        self.current_output = None;
    }

    /// Create the output `spec` asks for from the engine's mixer consumer. On
    /// failure the consumer goes back into `mixer_consumer` (when it could be
    /// recovered) and the output stays absent.
    fn open_output(&mut self, spec: &OutputSpec) -> Result<(), PlaybackError> {
        if self.mixer_consumer.is_none() {
            tracing::error!("open_output: no mixer consumer available — audio would be silent");
            return Err(PlaybackError::NoAudioOutput(AudioOutputError::AudioDevice(
                "the mixer consumer was lost by an earlier failed output start".to_string(),
            )));
        }
        let opened = (self.opener)(&mut self.mixer_consumer, &self.shared, spec);
        match opened {
            Ok(output) => {
                // Only a speaker is watched: the silent output has none to judge.
                // Seeded with the live count: the heartbeat survives output
                // re-creation, only a callback from now on proves the new one.
                self.output_watch = matches!(output, Some(Output::Device(_))).then(|| {
                    OutputWatch::new(
                        self.shared.callbacks.load(Ordering::Acquire),
                        Instant::now(),
                    )
                });
                self.audio_output = output;
                self.current_output = Some(spec.clone());
                Ok(())
            }
            Err(error) => Err(PlaybackError::NoAudioOutput(error)),
        }
    }

    /// Observe the engine as of now: the consumed counter is read first, then
    /// one mixer snapshot; promotions in it are folded into a copy of the
    /// playhead and the audible switch applied against the consumed count.
    ///
    /// Reading `consumed_total` before the mixer snapshot matters: samples
    /// past a promotion boundary are pushed to the output ring only after the
    /// promotion record was published, so a boundary the output has already
    /// consumed is always visible in the snapshot taken afterwards.
    fn observe(&self) -> Observed {
        let consumed = self.shared.consumed_total.load(Ordering::Acquire);
        let mixer = self.mixer_status.snapshot();
        let mut ph = self.playhead.clone();
        if let Some(p) = mixer.last_promotion {
            if p.promoted_id != ph.last_promotion_id() {
                ph.note_promotion_seen(p.promoted_id);
                if let Some(e) = self.tracks.get(&p.promoted_id) {
                    ph.schedule(Segment {
                        id: p.promoted_id,
                        start_sample: p.boundary_sample,
                        base_ms: 0,
                        output_channels: DEFAULT_CHANNELS,
                        rate: e.plan.rate.get(),
                    });
                }
            }
        }
        ph.resolve(consumed);
        Observed {
            playhead: ph,
            consumed,
            mixer,
        }
    }

    /// Start the playhead on a new segment of the output stream, recording
    /// the mixer's current promotion as already seen (see
    /// [`Playhead::start`]).
    fn start_playhead(&mut self, id: TrackId, start_sample: u64, base_ms: u64, rate: u32) {
        let seen = self
            .mixer_status
            .last_promotion()
            .map_or(0, |p| p.promoted_id);
        self.playhead.start(
            Segment {
                id,
                start_sample,
                base_ms,
                output_channels: DEFAULT_CHANNELS,
                rate,
            },
            seen,
        );
    }

    /// The track that plays after the audible one: the pending (promoted,
    /// not yet audible) track if there is one, else the registered/parked
    /// preload.
    fn next_of(&self, obs: &Observed) -> Option<TrackId> {
        obs.playhead.pending_id().or_else(|| {
            self.preload
                .as_ref()
                .map(|p| p.id)
                .filter(|id| !obs.playhead.references(*id))
        })
    }

    /// Fold mixer state into the engine: observe gapless promotions, switch
    /// the audible track at its boundary, and drop tracks nothing references
    /// any more. Call periodically (e.g. from the Loaded poll); every mutating
    /// method calls it first.
    ///
    /// A track is only dropped once neither the playhead, the preload slot
    /// nor the mixer (current/next) references it, so a `ClearNext` that lost
    /// the race against a promotion never kills the track now playing.
    pub fn reconcile(&mut self) {
        self.reconcile_at(Instant::now());
    }

    /// [`reconcile`](Self::reconcile) with an explicit clock, so the output
    /// watch is testable without sleeping.
    fn reconcile_at(&mut self, now: Instant) {
        if let Some(watch) = self.output_watch.as_mut() {
            watch.observe(self.shared.callbacks.load(Ordering::Acquire), now);
        }
        let obs = self.observe();
        self.playhead = obs.playhead;
        if self
            .preload
            .as_ref()
            .is_some_and(|p| self.playhead.references(p.id))
        {
            // Promoted: it is the playing track now, not a preload.
            self.preload = None;
        }
        let preload_id = self.preload.as_ref().map(|p| p.id);
        let ph = &self.playhead;
        self.tracks.retain(|id, _| {
            ph.references(*id) || Some(*id) == preload_id || obs.mixer.references(*id)
        });
    }

    /// Drop every track and everything buffered (mixer slots, mixer ring,
    /// in-flight output). Includes any preload.
    fn drop_everything(&mut self) -> Result<(), PlaybackError> {
        self.tracks.clear();
        self.preload = None;
        self.playhead.clear();
        // Note: this blocks the calling thread for the ClearTrack ack (<= 50 ms)
        // and the output flush (ring flush <= 100 ms plus PipeWire flush
        // <= 100 ms, normally ~1 quantum each). Acceptable
        // because the mdma-audio server handles requests sequentially.
        self.discard_buffered_audio()
    }

    /// Open and probe `path` (from `seek_to`, see [`open_track`]) and make
    /// sure the output runs at its rate: every step of a switch that can
    /// fail, done before anything is cut. On an error nothing changed: the
    /// audible track plays on and its preload stays (#294).
    fn open_or_refuse(
        &mut self,
        path: &Path,
        seek_to: Option<usize>,
    ) -> Result<OpenedTrack, PlaybackError> {
        let sink = self.sink_rates();
        open_track(path, &sink, seek_to, self.mix.drive())
            .and_then(|opened| self.ensure_output(opened.plan.rate).map(|()| opened))
            .inspect_err(|e| refused(path, e))
    }

    /// Cut to `opened`, the track at `path` (see [`Self::open_or_refuse`]):
    /// drop all previous tracks and any preload and register the new track
    /// as the mixer's current track. Nothing here refuses: a mixer that does
    /// not acknowledge the cut is logged (see [`Self::ask_mixer`]); only a
    /// mix thread that is gone is an error. With `seek_to` (interleaved
    /// sample index at the source rate, as it was opened) the track starts
    /// there. With `click` it ticks along that grid for as long as it is this
    /// track (the click is the track's own, [`TrackEntry::click`]).
    fn cut_to(
        &mut self,
        path: &Path,
        opened: OpenedTrack,
        seek_to: Option<usize>,
        click: Option<Click>,
    ) -> Result<(), PlaybackError> {
        self.drop_everything()?;

        let OpenedTrack {
            track,
            consumer,
            format,
            plan,
        } = opened;

        let base_ms = seek_to.map_or(0, |position| format.position(position).as_millis());
        tracing::info!("Track is ready for playback");

        let id = self.alloc_track_id();
        // The click's first frame is the track's own, at the stream rate: where the seek put it.
        let click_track = click.map(|click| {
            let source_frame =
                seek_to.map_or(0, |index| index as u64 / u64::from(format.channels.get()));
            let frame = u128::from(source_frame) * u128::from(plan.rate.get())
                / u128::from(format.rate.get());
            ClickTrack::new(
                click,
                plan.rate.get(),
                u64::try_from(frame).unwrap_or(u64::MAX),
            )
        });
        let slot = make_slot(id, consumer, &track, click_track);
        // The mixer is cleared and idle, so `produced_total` is exactly where
        // this track's audio will start in the output stream.
        let start_sample = self.mixer_status.produced_total();
        self.tracks.insert(
            id,
            TrackEntry {
                track,
                path: path.to_path_buf(),
                plan,
                format,
                click,
            },
        );
        self.start_playhead(id, start_sample, base_ms, plan.rate.get());
        self.command_sender
            .send(MixerCommand::RegisterTrack { slot })
            .map_err(|_| PlaybackError::TaskCancelled)?;
        Ok(())
    }

    /// Load `path` as the current track, immediately (any buffered audio and
    /// any preload are cut). If `path` is the preloaded track, its already
    /// filled buffer is reused (instant skip). The track starts paused;
    /// `play()` unpauses.
    ///
    /// Everything that can fail is done before anything is cut: the load
    /// either switches, or is an error with the audible track and its preload
    /// exactly as they were, still playing (#294).
    ///
    /// With `click` the track ticks along that grid while it plays (the editor's metronome).
    /// The click belongs to the track: it survives a seek or an output switch of this track and
    /// nothing else (a preloaded track that takes over is plain). A track with a click is always
    /// loaded afresh, never cut to a preload, which has none.
    pub async fn load_track(
        &mut self,
        path: &Path,
        click: Option<Click>,
    ) -> Result<(), PlaybackError> {
        tracing::info!("Starting track load");
        self.reconcile();

        if click.is_none() && self.try_cut_to_preload(path)? {
            tracing::info!("Loaded preloaded track {:?}", path);
            return Ok(());
        }
        let opened = self.open_or_refuse(path, None)?;
        self.cut_to(path, opened, None, click)?;
        // A newly loaded track starts stopped; `play()` unpauses. Its decoder
        // is stopped and the mixer never pads, so nothing was heard of it yet.
        self.shared.paused.store(true, Ordering::Release);
        tracing::info!("Loaded track from {:?}", path);
        Ok(())
    }

    /// Make the preloaded track current if `path` is that track. `Ok(false)`
    /// means "not applicable, load normally", and that nothing was cut; an
    /// error too leaves everything as it was.
    fn try_cut_to_preload(&mut self, path: &Path) -> Result<bool, PlaybackError> {
        let Some(id) = self.preload.as_ref().map(|p| p.id) else {
            return Ok(false);
        };
        let Some(rate) = self
            .tracks
            .get(&id)
            .filter(|e| e.path == path)
            .map(|e| e.plan.rate)
        else {
            return Ok(false);
        };

        let start_sample = match self.preload.take() {
            Some(Preload {
                slot: PreloadSlot::Parked(consumer),
                ..
            }) => {
                // Rate differs from the output: re-open the output at the
                // track's rate (before the cut, as it can fail, keeping the
                // preload), then cut everything and register its consumer.
                if let Err(e) = self.ensure_output(rate) {
                    self.preload = Some(Preload {
                        id,
                        slot: PreloadSlot::Parked(consumer),
                    });
                    refused(path, &e);
                    return Err(e);
                }
                self.shared.paused.store(true, Ordering::Release);
                self.discard_buffered_audio()?;
                let slot = make_slot(id, consumer, &self.tracks[&id].track, None);
                let start = self.mixer_status.produced_total();
                self.command_sender
                    .send(MixerCommand::RegisterTrack { slot })
                    .map_err(|_| PlaybackError::TaskCancelled)?;
                start
            }
            registered => {
                self.preload = registered;
                // A registered preload plays through the existing output; if
                // that is stalled (or gone) load afresh, which re-creates it.
                let target = self.output_spec(rate);
                if needs_new_output(self.current_output.as_ref(), &target, self.output_verdict()) {
                    return Ok(false);
                }
                // Registered as the mixer's next: cut the current track, but
                // only while the preload is still next (the mixer may have
                // promoted it on its own since the last reconcile; then
                // nothing is cut and it loads afresh). A late answer (logged)
                // goes on: the commands stay in order. Then flush what was
                // mixed and promote it. Nothing is produced between the
                // detach and the promote, and the flushes are complete before
                // it, so they cannot eat the new track's audio.
                let detach = |done| MixerCommand::DetachCurrent { keep: id, done };
                if self.ask_mixer(detach)? == Some(false) {
                    tracing::warn!("load_track: the preload is no longer next, loading normally");
                    return Ok(false);
                }
                self.shared.paused.store(true, Ordering::Release);
                self.flush_mixed();
                match self.ask_mixer(|done| MixerCommand::PromoteNext { id, done })? {
                    Some(Some(start)) => start,
                    _ => return Err(PlaybackError::NotPromoted),
                }
            }
        };

        self.preload = None;
        self.start_playhead(id, start_sample, 0, rate.get());
        self.reconcile();
        Ok(true)
    }

    /// Decode `path` ahead of time so it can follow the audible track
    /// gaplessly. It is decoded at the stream rate planned for the selected
    /// sink (see [`plan_stream`]) and fills its own ring (~1.5 s). If that
    /// rate equals the output's it is registered with the mixer
    /// (sample-accurate switch); otherwise it is *parked* and the caller
    /// falls back to drain-then-`load_track`. Replaces any existing preload.
    /// Requires a loaded track.
    pub fn preload_track(&mut self, path: &Path) -> Result<TrackId, PlaybackError> {
        self.reconcile();
        if self.playhead.audible().is_none() {
            return Err(PlaybackError::NoTrackLoaded);
        }
        self.clear_preload();

        let sink = self.sink_rates();
        let OpenedTrack {
            mut track,
            consumer,
            format,
            plan,
        } = open_track(path, &sink, None, self.mix.drive())?;
        // Fill the ring now; the decoder blocks when it is full. Independent
        // of the pause flag.
        track.play();

        let id = self.alloc_track_id();
        self.tracks.insert(
            id,
            TrackEntry {
                track,
                path: path.to_path_buf(),
                plan,
                format,
                click: None,
            },
        );

        let slot = if preload_is_registered(self.current_output.as_ref(), plan.rate) {
            let slot = make_slot(id, consumer, &self.tracks[&id].track, None);
            self.command_sender
                .send(MixerCommand::RegisterNext { slot })
                .map_err(|_| PlaybackError::TaskCancelled)?;
            PreloadSlot::Registered
        } else {
            tracing::info!(
                "Preload at {}Hz differs from output {:?}: parked",
                plan.rate,
                self.current_output
            );
            PreloadSlot::Parked(consumer)
        };
        self.preload = Some(Preload { id, slot });
        Ok(id)
    }

    /// Drop the preload, if any. If the mixer promoted it first it is the
    /// playing track and is left alone (see [`PlaybackEngine::reconcile`]).
    ///
    /// Known, accepted residual race: if the mix thread has not yet processed
    /// `RegisterNext(B)` when this reconciles, B is in no keep-set and its
    /// decoder is dropped. If the mixer then promotes B before it handles
    /// `ClearNext`, B plays from a dead decoder. This needs a stall of the
    /// 0.5 ms mix loop plus a queue edit at the exact track end. A structural
    /// fix would keep ids with in-flight commands alive until acked.
    pub fn clear_preload(&mut self) {
        self.reconcile();
        if let Some(pre) = self.preload.take() {
            if !pre.is_parked() {
                let _ = self
                    .command_sender
                    .send(MixerCommand::ClearNext { id: pre.id });
            }
            // The Track itself is dropped by `reconcile` once the mixer no
            // longer references it.
            self.reconcile();
        }
    }

    /// Set the output gain. Applied (ramped) in the output callback.
    pub fn set_volume(&mut self, volume: Volume) -> Result<(), PlaybackError> {
        tracing::debug!("Setting volume to {}dB", volume.raw());
        self.shared
            .gain
            .store(volume.to_linear().to_bits(), Ordering::Release);
        Ok(())
    }

    pub fn play(&mut self) -> Result<(), PlaybackError> {
        let id = self.audible_track_id().ok_or_else(|| {
            tracing::error!("No track loaded");
            PlaybackError::NoTrackLoaded
        })?;
        if let Some(e) = self.tracks.get_mut(&id) {
            tracing::debug!("Setting track to playing state");
            e.track.play();
        }
        self.shared.paused.store(false, Ordering::Release);
        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), PlaybackError> {
        let id = self.audible_track_id().ok_or_else(|| {
            tracing::error!("No track loaded");
            PlaybackError::NoTrackLoaded
        })?;
        if let Some(e) = self.tracks.get_mut(&id) {
            tracing::info!("Stopping track");
            e.track.stop();
        }
        self.shared.paused.store(true, Ordering::Release);
        Ok(())
    }

    pub fn unload_track(&mut self) -> Result<(), PlaybackError> {
        if self.tracks.is_empty() {
            tracing::info!("No track to unload");
            return Ok(());
        }
        self.shared.paused.store(true, Ordering::Release);
        self.drop_everything()?;
        tracing::info!("Unloaded track");
        Ok(())
    }

    /// Whether the output callback is currently emitting silence instead of
    /// consuming the mixer ring.
    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::Acquire)
    }

    /// Clear the mixer's track consumer so no old samples are produced, wait
    /// for the mix thread to acknowledge (so nothing more can reach the mixer
    /// ring), then flush the mixer output ring and PipeWire's in-flight
    /// buffers, returning only once both flushes completed (so a track
    /// registered/promoted afterwards cannot lose its first quantum to a late
    /// flush). The output callback keeps running while paused, so the flush
    /// is acknowledged promptly (normally ~1 quantum, bounded at 100 ms each).
    /// This reduces skip latency from ~3 s (full ring drain) to ~50 ms.
    ///
    /// ClearTrack is sent even without an output; only the flush needs one.
    fn discard_buffered_audio(&mut self) -> Result<(), PlaybackError> {
        self.ask_mixer(|done| MixerCommand::ClearTrack { done })?;
        self.flush_mixed();
        Ok(())
    }

    /// Send the mixer a command and wait for its answer. A mixer that does not
    /// answer in time is logged and answers `None`, which is no failure: the
    /// command is still queued. Only a mix thread that is gone is an error.
    fn ask_mixer<T>(
        &self,
        make: impl FnOnce(mpsc::SyncSender<T>) -> MixerCommand,
    ) -> Result<Option<T>, PlaybackError> {
        let (done_tx, done_rx) = mpsc::sync_channel::<T>(1);
        self.command_sender
            .send(make(done_tx))
            .map_err(|_| PlaybackError::TaskCancelled)?;
        let answer = self.await_ack(&done_rx).ok();
        if answer.is_none() {
            tracing::warn!("The mix thread did not answer within {:?}", MIX_ACK_TIMEOUT);
        }
        Ok(answer)
    }

    /// Flush what was already mixed: through the output when there is one,
    /// otherwise (a headless engine, or between outputs) from the ring the
    /// engine itself holds, as [`Self::close_output`] does.
    fn flush_mixed(&mut self) {
        match &self.audio_output {
            Some(output) => output.flush(),
            None => {
                if let Some(consumer) = self.mixer_consumer.as_mut() {
                    discard_residue(consumer, &self.shared.consumed_total);
                }
            }
        }
    }

    /// Id of the track currently being heard (switches at the exact output
    /// sample of a gapless boundary), or `None` if nothing is loaded.
    pub fn audible_track_id(&self) -> Option<TrackId> {
        self.observe().playhead.audible().map(|s| s.id)
    }

    /// Id of the track that plays after the audible one: the promoted (mixer
    /// switched to it, boundary not yet heard) track if any, else the
    /// registered or parked preload. See [`EngineStatus::next`].
    pub fn next_track_id(&self) -> Option<TrackId> {
        self.next_of(&self.observe())
    }

    /// Whether the engine still owns `id` (audible, promoted, preloaded, or
    /// still referenced by the mixer). The engine is the single owner of track
    /// lifetime: callers keeping per-track data must drop it exactly when this
    /// turns false, never based on `audible`/`next` alone (a track is live
    /// but neither of those for a moment around a commit).
    pub fn is_live(&self, id: TrackId) -> bool {
        self.tracks.contains_key(&id)
    }

    /// Everything about the engine's current state from ONE observation
    /// (one consumed-counter read and one mixer snapshot), so the fields are
    /// mutually consistent. Call [`PlaybackEngine::reconcile`] first to also
    /// drop dead tracks.
    ///
    /// `finished` is true only when the audible track has been fully *played
    /// out* and nothing follows it gaplessly:
    /// - the audible track is `Finished`: the decoder hit EOF and every
    ///   sample has been handed to the mixer (the track ring is empty),
    /// - no promotion is awaiting its boundary and no next is registered with
    ///   the mixer, and
    /// - the audio output is drained: the mixer ring and the in-flight
    ///   PipeWire quantum have been played.
    ///
    /// A *parked* preload is not registered, so it does not hold this back:
    /// the caller then `load_track`s it (drain-then-reopen).
    ///
    /// Note: the drained signal is produced by the output's process
    /// callback, so a paused stream freezes it; while frozen
    /// the result keeps its last value. With no output (PipeWire failed to
    /// start, already logged as an error) the output is treated as drained.
    ///
    /// `position_ms` is derived from samples the output has consumed, so it
    /// does not run ahead by the buffer and freezes while paused.
    pub fn status(&self) -> EngineStatus {
        let obs = self.observe();
        let audible_segment = obs.playhead.audible();
        let entry = audible_segment.and_then(|s| self.tracks.get(&s.id));
        let track_finished = entry.is_some_and(|e| e.track.is_finished());
        let drained = self.audio_output.as_ref().map(|o| o.is_drained());
        EngineStatus {
            audible: audible_segment.map(|s| s.id),
            next: self.next_of(&obs),
            finished: finished_decision(
                track_finished,
                obs.playhead.has_pending(),
                obs.mixer.next_id != 0,
                drained,
            ),
            position_ms: audible_segment.map(|s| s.position_ms(obs.consumed)),
            duration_ms: entry.map(|e| e.track.duration_ms()),
            paused: self.is_paused(),
            output: self
                .output_watch
                .as_ref()
                .map_or(OutputHealth::Absent, OutputWatch::verdict),
            output_rate: self.current_output.as_ref().map(|o| o.rate.get()),
            muted: self.is_muted(),
            conversion: entry.map(|e| e.plan.conversion),
            silent: self.silent,
        }
    }

    /// Seek the audible track to `position` (interleaved sample index at the
    /// track's source rate). Stale audio is cut, so nothing from before the
    /// seek is heard; the track is left stopped (call `play()`), and any
    /// preload is dropped (re-issue `preload_track` afterwards).
    pub fn seek(&mut self, position: usize) -> Result<(), PlaybackError> {
        self.reconcile();
        let (path, click) = self
            .audible_track_id()
            .and_then(|id| self.tracks.get(&id))
            .map(|e| (e.path.clone(), e.click))
            .ok_or_else(|| {
                tracing::error!("No track loaded");
                PlaybackError::NoTrackLoaded
            })?;
        tracing::info!("Seeking to position {}", position);
        let opened = self.open_or_refuse(&path, Some(position))?;
        self.cut_to(&path, opened, Some(position), click)
    }

    /// [`seek`](Self::seek) by time: converts `position` to an interleaved
    /// sample index here, where the audible track's channel count and source
    /// rate are known. Same contract: the track is left stopped and the
    /// preload is dropped. A position past the end of the track is kept to the
    /// track's duration (the one rule for every client); returns the position
    /// seeked to.
    pub fn seek_ms(&mut self, position: PositionMs) -> Result<PositionMs, PlaybackError> {
        self.reconcile();
        let (format, duration_ms) = self
            .audible_track_id()
            .and_then(|id| self.tracks.get(&id))
            .map(|e| (e.format, e.track.duration_ms()))
            .ok_or(PlaybackError::NoTrackLoaded)?;
        let position = within_track(position, duration_ms);
        self.seek(format.sample_index(position))?;
        Ok(position)
    }
}

/// Log, once, that `path` was refused before anything was cut (#294), or
/// that the output was lost on the way.
fn refused(path: &Path, error: &PlaybackError) {
    match error {
        PlaybackError::OutputGone(_) => tracing::error!("Load of {path:?} failed: {error}"),
        _ => tracing::warn!(
            "Load of {path:?} refused, nothing dropped and the audible track plays on: {error}"
        ),
    }
}

/// `position`, kept to a track of `duration_ms`. A duration of 0 is "unknown"
/// (see `Track::duration_ms`): nothing to keep it to.
fn within_track(position: PositionMs, duration_ms: u64) -> PositionMs {
    match duration_ms {
        0 => position,
        duration => position.min(PositionMs::new(duration)),
    }
}

/// Throw away everything in the mixer ring and count it as consumed, the same
/// accounting a serviced flush does, so `produced == consumed + ring_len`
/// still holds. Only call while no output callback can run. Returns the
/// number of samples discarded.
fn discard_residue(consumer: &mut HeapConsumer<f32>, consumed_total: &AtomicU64) -> usize {
    let discarded = consumer.clear();
    if discarded > 0 {
        consumed_total.fetch_add(discarded as u64, Ordering::Release);
    }
    discarded
}

/// Whether the output must be (re-)created before playing as `target`:
/// there is none, it runs on another device or at another rate, or it is
/// stalled.
fn needs_new_output(
    current: Option<&OutputSpec>,
    target: &OutputSpec,
    verdict: Option<OutputHealth>,
) -> bool {
    verdict == Some(OutputHealth::Stalled) || current != Some(target)
}

/// Whether a preloaded track decoded at `rate` can be registered with the
/// mixer: only when the live output runs at that rate. Otherwise it is parked
/// until the output is re-created for it.
fn preload_is_registered(current: Option<&OutputSpec>, rate: NonZeroU32) -> bool {
    current.is_some_and(|output| output.rate == rate)
}

/// Whether the engine may report the audible track as finished. `drained` is
/// `None` when there is no audio output, which counts as drained.
fn finished_decision(
    track_finished: bool,
    promotion_pending: bool,
    next_registered: bool,
    drained: Option<bool>,
) -> bool {
    track_finished && !promotion_pending && !next_registered && drained.unwrap_or(true)
}

impl Drop for PlaybackEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_output::test_support::hz;
    use std::time::{Duration, Instant};

    #[test]
    fn track_finished_requires_finished_and_drained() {
        assert!(!finished_decision(false, false, false, Some(false)));
        assert!(!finished_decision(false, false, false, Some(true)));
        assert!(!finished_decision(true, false, false, Some(false)));
        assert!(finished_decision(true, false, false, Some(true)));
    }

    #[test]
    fn track_finished_without_output_counts_as_drained() {
        assert!(finished_decision(true, false, false, None));
        assert!(!finished_decision(false, false, false, None));
    }

    #[test]
    fn track_not_finished_while_next_registered_or_promotion_pending() {
        assert!(!finished_decision(true, false, true, Some(true)));
        assert!(!finished_decision(true, true, false, Some(true)));
    }

    #[test]
    fn a_seek_past_the_end_is_kept_to_the_track() {
        let d = 240_000;
        assert_eq!(
            within_track(PositionMs::new(5_940_000), d),
            PositionMs::new(d)
        );
        assert_eq!(within_track(PositionMs::new(d), d), PositionMs::new(d));
        assert_eq!(
            within_track(PositionMs::new(90_000), d),
            PositionMs::new(90_000)
        );
    }

    #[test]
    fn an_unknown_duration_keeps_the_seek_as_asked() {
        assert_eq!(
            within_track(PositionMs::new(5_940_000), 0),
            PositionMs::new(5_940_000)
        );
    }

    #[test]
    fn absurd_times_saturate_instead_of_wrapping() {
        let f = fmt(2, 48_000);
        assert_eq!(f.sample_index(PositionMs::new(u64::MAX)), usize::MAX);
    }

    /// The layout of a source with `channels` and `rate`, as the engine reads it.
    fn fmt(channels: u32, rate: u32) -> SourceFormat {
        SourceFormat::of_source(channels, rate).unwrap()
    }

    #[test]
    fn a_source_with_no_channels_has_no_layout() {
        let err = SourceFormat::of_source(0, 48_000).unwrap_err();
        assert!(matches!(err, PlaybackError::NoFormat("channels")), "{err}");
    }

    #[test]
    fn a_source_with_no_rate_has_no_layout() {
        let err = SourceFormat::of_source(2, 0).unwrap_err();
        assert!(
            matches!(err, PlaybackError::NoFormat("sample rate")),
            "{err}"
        );
    }

    #[test]
    fn ms_to_sample_index_at_44100_stereo() {
        let f = fmt(2, 44_100);
        // 1 s = 44_100 frames = 88_200 interleaved samples.
        assert_eq!(f.sample_index(PositionMs::new(1_000)), 88_200);
        assert_eq!(f.sample_index(PositionMs::new(90_000)), 7_938_000);
        assert_eq!(f.sample_index(PositionMs::START), 0);
        // 1 ms = 44.1 frames, truncated to 44.
        assert_eq!(f.sample_index(PositionMs::new(1)), 88);
    }

    #[test]
    fn ms_to_sample_index_at_48000_stereo() {
        let f = fmt(2, 48_000);
        assert_eq!(f.sample_index(PositionMs::new(1_000)), 96_000);
        assert_eq!(f.sample_index(PositionMs::new(1)), 96);
    }

    #[test]
    fn ms_to_sample_index_respects_channel_count() {
        let mono = fmt(1, 48_000);
        assert_eq!(mono.sample_index(PositionMs::new(1_000)), 48_000);
    }

    #[test]
    fn sample_index_round_trips_to_position() {
        for rate in [44_100, 48_000] {
            let f = fmt(2, rate);
            for ms in [0, 1_000, 90_000, 359_999] {
                let back = f.position(f.sample_index(PositionMs::new(ms)));
                assert!(
                    back.as_millis() <= ms && ms - back.as_millis() <= 1,
                    "{ms} ms at {rate} Hz came back as {back}"
                );
            }
        }
    }

    #[test]
    fn seek_ms_with_no_track_returns_error() {
        let mut engine = headless_engine();
        assert!(matches!(
            engine.seek_ms(PositionMs::new(1_000)),
            Err(PlaybackError::NoTrackLoaded)
        ));
    }

    /// Run a future that never waits on anything (`load_track` has no real
    /// await points) to completion.
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut future = Box::pin(future);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut cx) {
                return value;
            }
        }
    }

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../audio_decoder/benches/test_data")
            .join(name)
    }

    /// A headless engine playing the 30 s fixture, as the output callback
    /// would consume it (see `pull_for_test`).
    fn headless_engine_playing_medium() -> PlaybackEngine {
        let mut engine = headless_engine();
        block_on(engine.load_track(&fixture("medium.flac"), None)).expect("load the fixture");
        engine.play().expect("play");
        engine
    }

    #[test]
    fn a_track_plays_on_after_a_seek_while_playing() {
        let mut engine = headless_engine_playing_medium();
        engine.pull_until_for_test("the start to play", |s| {
            s.position_ms.is_some_and(|p| p >= 500)
        });

        engine.seek_ms(PositionMs::new(10_000)).expect("seek");
        engine.play().expect("play after the seek");

        engine.pull_until_for_test("the position to pass the seek target", |s| {
            s.position_ms.is_some_and(|p| p >= 11_000)
        });
    }

    /// Restoring a held track: load it (stopped), seek while not playing, then play.
    #[test]
    fn a_track_loaded_then_seeked_while_stopped_plays_from_the_target() {
        let mut engine = headless_engine();
        block_on(engine.load_track(&fixture("medium.flac"), None)).expect("load the fixture");

        engine.seek_ms(PositionMs::new(10_000)).expect("seek");
        engine.play().expect("play");

        engine.pull_until_for_test("the position to pass the seek target", |s| {
            s.position_ms.is_some_and(|p| p >= 11_000)
        });
    }

    #[test]
    fn a_track_finishes_after_a_seek_near_its_end() {
        let mut engine = headless_engine_playing_medium();
        let duration = engine.status().duration_ms.expect("a duration");

        engine
            .seek_ms(PositionMs::new(duration - 300))
            .expect("seek");
        engine.play().expect("play after the seek");

        engine.pull_until_for_test("the track to finish", |s| s.finished);
    }

    /// #294: a load the engine cannot open leaves the audible track playing.
    mod refused_load {
        use super::*;

        /// A file that is there but no audio.
        fn not_audio(dir: &tempfile::TempDir) -> PathBuf {
            let path = dir.path().join("not-audio.flac");
            std::fs::write(&path, b"this is no flac").expect("write the file");
            path
        }

        /// The 30 s fixture, playing, with the 5 s one preloaded after it.
        fn playing_with_a_preload() -> PlaybackEngine {
            let mut engine = headless_engine_playing_medium();
            engine
                .preload_track(&fixture("short.flac"))
                .expect("preload");
            engine
        }

        fn refuses(path: &Path) {
            refuses_on(playing_with_a_preload(), path);
        }

        /// `engine`, playing with a preload, refuses `path`: the same track
        /// plays on from where it was, and the preload stays.
        fn refuses_on(mut engine: PlaybackEngine, path: &Path) {
            engine.pull_until_for_test("the track to play", |s| {
                s.position_ms.is_some_and(|p| p >= 1_000)
            });
            let before = engine.status();

            let result = block_on(engine.load_track(path, None));

            assert!(result.is_err(), "the load is refused, got {result:?}");
            let after = engine.status();
            assert_eq!(after.audible, before.audible, "the same track");
            assert_eq!(after.next, before.next, "the preload is kept");
            assert!(!after.paused, "still playing");
            assert_eq!(after.position_ms, before.position_ms, "not restarted");
            assert!(engine.is_live(before.audible.expect("an audible track")));
            let at = before.position_ms.expect("a position");
            engine.pull_until_for_test("the position to rise", |s| {
                s.position_ms.is_some_and(|p| p >= at + 1_000)
            });
            assert_eq!(engine.status().audible, before.audible);
        }

        #[test]
        fn a_missing_file_is_refused_and_the_track_plays_on() {
            let dir = tempfile::tempdir().expect("tempdir");
            refuses(&dir.path().join("gone.flac"));
        }

        #[test]
        fn a_file_that_is_no_audio_is_refused_and_the_track_plays_on() {
            let dir = tempfile::tempdir().expect("tempdir");
            refuses(&not_audio(&dir));
        }

        /// Not a sample is lost: what is heard across the refused load is what
        /// the track plays without one.
        #[test]
        fn a_refused_load_leaves_no_gap() {
            let dir = tempfile::tempdir().expect("tempdir");
            let mut refused = headless_engine_playing_medium();
            let (rate, mut heard) = pull_seconds(&mut refused, 1.0);
            block_on(refused.load_track(&dir.path().join("gone.flac"), None))
                .expect_err("the load is refused");
            heard.extend(pull_seconds(&mut refused, 1.0).1);

            let mut plain = headless_engine_playing_medium();
            let (plain_rate, expected) = pull_seconds(&mut plain, 2.0);

            assert_eq!(rate, plain_rate);
            assert!(heard == expected, "the refused load cut the audio");
        }

        #[test]
        fn a_refused_load_says_which_file_and_why() {
            let captured = Captured::default();
            let writer = captured.clone();
            let _logs = tracing::subscriber::set_default(
                tracing_subscriber::fmt()
                    .with_writer(move || writer.clone())
                    .with_ansi(false)
                    .finish(),
            );
            let dir = tempfile::tempdir().expect("tempdir");
            let gone = dir.path().join("gone.flac");
            let mut engine = headless_engine_playing_medium();

            block_on(engine.load_track(&gone, None)).expect_err("the load is refused");

            let logs = captured.text();
            let line = logs
                .lines()
                .find(|l| l.contains("WARN") && l.contains("refused"))
                .unwrap_or_else(|| panic!("no refusal logged: {logs}"));
            assert!(line.contains("gone.flac"), "{line}");
        }

        /// A preload the mixer no longer holds as its next (as when it
        /// promoted it on its own after the engine last looked) is not cut
        /// to: it is opened afresh before anything is cut, and its file being
        /// gone is a refusal that keeps the track playing.
        #[test]
        fn a_preload_that_falls_back_to_a_gone_file_is_refused_and_the_track_plays_on() {
            let dir = tempfile::tempdir().expect("tempdir");
            let copy = dir.path().join("short.flac");
            std::fs::copy(fixture("short.flac"), &copy).expect("copy the fixture");
            let mut engine = headless_engine_playing_medium();
            let preloaded = engine.preload_track(&copy).expect("preload");
            std::fs::remove_file(&copy).expect("remove the file");
            engine
                .command_sender
                .send(MixerCommand::ClearNext { id: preloaded })
                .expect("the mixer takes commands");
            engine.settle_for_test();
            assert_eq!(engine.mixer_status.snapshot().next_id, 0, "no longer next");

            refuses_on(engine, &copy);
        }

        /// No output opens at `rate`, not even the silent one, and the next
        /// tracks are planned at it.
        fn no_output_at(engine: &mut PlaybackEngine, rate: u32) {
            engine.sinks = SinkKnowledge::Resolved(SinkRates::discrete(&[rate]));
            engine.opener = Box::new(move |_, _, spec| {
                if spec.rate == hz(rate) {
                    Err(AudioOutputError::AudioDevice("no output".to_string()))
                } else {
                    Ok(None)
                }
            });
        }

        /// Refused because no output opens for it: the output before is
        /// opened again, and the old track plays on through it, unpaused,
        /// unmuted, with its preload.
        fn plays_on_through_the_old_output(mut engine: PlaybackEngine, path: &Path) {
            let before = engine.status();

            let result = block_on(engine.load_track(path, None));

            assert!(
                matches!(result, Err(PlaybackError::NoAudioOutput(_))),
                "the load is refused, got {result:?}"
            );
            let after = engine.status();
            assert_eq!(after.audible, before.audible, "the same track");
            assert_eq!(after.next, before.next, "the preload is kept");
            assert_eq!(after.output_rate, before.output_rate, "the output before");
            assert!(!after.paused, "the pause is as it was");
            assert!(!engine.is_muted(), "not muted");
            let at = before.position_ms.expect("a position");
            engine.pull_until_for_test("the position to rise", |s| {
                s.position_ms.is_some_and(|p| p >= at + 1_000)
            });
            assert_eq!(engine.status().audible, before.audible);
        }

        #[test]
        fn a_load_no_output_can_play_is_refused_and_the_track_plays_on() {
            let mut engine = playing_with_a_preload();
            no_output_at(&mut engine, 96_000);

            plays_on_through_the_old_output(engine, &fixture("long.flac"));
        }

        #[test]
        fn a_parked_preload_no_output_can_play_is_refused_and_the_track_plays_on() {
            let mut engine = headless_engine_playing_medium();
            no_output_at(&mut engine, 96_000);
            let short = fixture("short.flac");
            engine.preload_track(&short).expect("preload");
            assert!(engine.preload.as_ref().is_some_and(Preload::is_parked));

            plays_on_through_the_old_output(engine, &short);
        }

        /// No output opens at all, not even the one before: the error and the
        /// log say the output is gone, never that the track plays on.
        #[test]
        fn a_load_after_which_no_output_opens_says_the_output_is_gone() {
            let captured = Captured::default();
            let writer = captured.clone();
            let _logs = tracing::subscriber::set_default(
                tracing_subscriber::fmt()
                    .with_writer(move || writer.clone())
                    .with_ansi(false)
                    .finish(),
            );
            let mut engine = headless_engine_playing_medium();
            engine.sinks = SinkKnowledge::Resolved(SinkRates::discrete(&[96_000]));
            engine.opener =
                Box::new(|_, _, _| Err(AudioOutputError::AudioDevice("no output".to_string())));

            let result = block_on(engine.load_track(&fixture("long.flac"), None));

            let Err(error) = result else {
                panic!("expected an error, got {result:?}");
            };
            assert!(matches!(error, PlaybackError::OutputGone(_)), "{error:?}");
            assert!(error.to_string().contains("output is gone"), "{error}");
            let logs = captured.text();
            assert!(logs.contains("output is gone"), "{logs}");
            assert!(!logs.contains("plays on"), "{logs}");
        }

        /// A mixer that answers the cut late is logged, and is no failure of
        /// a load that was opened: its commands stay in order, and once
        /// delivered the new track is the mixer's and plays.
        #[test]
        fn a_cut_the_mixer_answers_late_still_switches() {
            let mut engine = headless_engine_playing_medium();
            let old = engine.audible_track_id().expect("an audible track");
            let (held, held_back) = mpsc::channel();
            let mixer = std::mem::replace(&mut engine.command_sender, held);

            block_on(engine.load_track(&fixture("long.flac"), None)).expect("load");

            let new = engine.audible_track_id().expect("a loaded track");
            assert_ne!(new, old);
            for command in held_back.try_iter() {
                mixer.send(command).expect("the mixer takes commands");
            }
            engine.command_sender = mixer;
            engine.settle_for_test();
            assert_eq!(engine.mixer_status.snapshot().current_id, new);
            engine.play().expect("play");
            engine.pull_until_for_test("the new track to play", |s| {
                s.audible == Some(new) && s.position_ms.is_some_and(|p| p >= 500)
            });
        }

        /// A good load still cuts to the new track, paused at its start.
        #[test]
        fn a_good_load_still_switches() {
            let mut engine = playing_with_a_preload();
            engine.pull_until_for_test("the track to play", |s| {
                s.position_ms.is_some_and(|p| p >= 1_000)
            });
            let old = engine.status().audible.expect("an audible track");

            block_on(engine.load_track(&fixture("long.flac"), None)).expect("load");

            let status = engine.status();
            assert_ne!(status.audible, Some(old));
            assert_eq!(status.position_ms, Some(0));
            assert_eq!(status.next, None, "the preload is dropped");
            assert!(status.paused);
            engine.reconcile();
            assert!(!engine.is_live(old), "the old track is dropped");
            engine.play().expect("play");
            engine.pull_until_for_test("the new track to play", |s| {
                s.position_ms.is_some_and(|p| p >= 500)
            });
        }

        /// A tracing writer that keeps what was logged.
        #[derive(Clone, Default)]
        struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

        impl Captured {
            fn text(&self) -> String {
                String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
            }
        }

        impl std::io::Write for Captured {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
    }

    fn headless_engine() -> PlaybackEngine {
        PlaybackEngine::new_headless_with_config(AudioOutputConfig::default())
    }

    fn a_click() -> Click {
        Click::try_new(100, 12_000, 4).unwrap()
    }

    /// The stream rate and the next `seconds` of what the playing `engine` would be heard to play.
    fn pull_seconds(engine: &mut PlaybackEngine, seconds: f64) -> (u32, Vec<f32>) {
        let rate = engine.status().output_rate.expect("an output rate");
        let wanted = (f64::from(rate) * seconds) as usize * 2;
        let mut samples = Vec::new();
        while samples.len() < wanted {
            // Never more than wanted: what is left stays in the ring for the next pull.
            let got = engine.pull_samples_for_test(PULL_BLOCK_SAMPLES.min(wanted - samples.len()));
            assert!(!got.is_empty(), "the track stopped after {}", samples.len());
            samples.extend(got);
        }
        (rate, samples)
    }

    /// The fixture loaded with `click` into `engine`, playing from `seek` when given.
    fn play_fixture(engine: &mut PlaybackEngine, click: Option<Click>, seek: Option<PositionMs>) {
        block_on(engine.load_track(&fixture("medium.flac"), click)).expect("load the fixture");
        if let Some(at) = seek {
            engine.seek_ms(at).expect("seek");
        }
        engine.play().expect("play");
    }

    /// The stream rate and the first `seconds` of what the fixture plays as the output would hear
    /// it, loaded with `click` and, with `seek`, started there.
    fn heard(click: Option<Click>, seek: Option<PositionMs>, seconds: f64) -> (u32, Vec<f32>) {
        let mut engine = headless_engine();
        play_fixture(&mut engine, click, seek);
        pull_seconds(&mut engine, seconds)
    }

    /// `plain` with the clicks of `a_click` added from frame `start_frame` of the track.
    fn with_clicks(plain: &[f32], rate: u32, start_frame: u64) -> Vec<f32> {
        let mut expected = plain.to_vec();
        ClickTrack::new(a_click(), rate, start_frame).mix_into(&mut expected);
        expected
    }

    #[test]
    fn a_seek_after_playing_is_heard_from_the_target_not_from_audio_buffered_before_it() {
        let at = PositionMs::new(10_000);
        let (_, fresh) = heard(None, Some(at), 1.2);

        let mut engine = headless_engine();
        play_fixture(&mut engine, None, None);
        pull_seconds(&mut engine, 0.5);
        engine.seek_ms(at).expect("seek");
        engine.play().expect("play after the seek");
        let (_, got) = pull_seconds(&mut engine, 1.2);
        assert!(got == fresh, "nothing from before the seek is heard");
    }

    #[test]
    fn a_track_loaded_with_a_click_ticks_along_and_a_plain_one_does_not() {
        let (rate, plain) = heard(None, None, 1.2);
        let (_, clicking) = heard(Some(a_click()), None, 1.2);

        assert!(
            clicking == with_clicks(&plain, rate, 0),
            "the track with the clicks added"
        );
        assert!(clicking != plain, "something was added");
    }

    #[test]
    fn loading_plain_after_a_click_clears_it() {
        let (_, plain) = heard(None, None, 1.2);
        let mut engine = headless_engine();
        play_fixture(&mut engine, Some(a_click()), None);
        play_fixture(&mut engine, None, None);
        let (_, got) = pull_seconds(&mut engine, 1.2);
        assert!(
            got == plain,
            "the click does not outlive the load it came with"
        );
    }

    /// What is heard after A (loaded with `click`, taken to its end) hands over gaplessly to the
    /// preloaded B and B is then seeked to 10 s: the next 1.2 s.
    fn seek_on_b_after_a(click_on_a: Option<Click>) -> Vec<f32> {
        let mut engine = headless_engine();
        block_on(engine.load_track(&fixture("medium.flac"), click_on_a)).expect("load A");
        let duration = engine.status().duration_ms.expect("a duration");
        engine
            .seek_ms(PositionMs::new(duration - 300))
            .expect("seek A near its end");
        let b = engine
            .preload_track(&fixture("medium.flac"))
            .expect("preload B");
        engine.play().expect("play");
        engine.pull_until_for_test("B to take over", |s| s.audible == Some(b));

        engine.seek_ms(PositionMs::new(10_000)).expect("seek B");
        engine.play().expect("play B");
        pull_seconds(&mut engine, 1.2).1
    }

    #[test]
    fn a_click_belongs_to_its_track_not_to_the_engine() {
        // A has a click and plays to its end; the preloaded B takes over gaplessly. A seek on B
        // then starts B afresh, and B was never given a click: it is heard plain.
        let (_, plain) = heard(None, Some(PositionMs::new(10_000)), 1.2);
        assert!(
            seek_on_b_after_a(Some(a_click())) == plain,
            "no click left over from A in B"
        );
    }

    #[test]
    fn a_click_survives_a_switch_of_output() {
        let (rate, plain) = heard(None, None, 1.2);
        let mut engine = headless_engine();
        play_fixture(&mut engine, Some(a_click()), None);
        engine
            .apply_output_for_test("dac".to_string(), SinkRates::discrete(&[rate]))
            .expect("switch output");
        let (_, got) = pull_seconds(&mut engine, 1.2);
        assert!(
            got == with_clicks(&plain, rate, 0),
            "the restarted track clicks as before"
        );
    }

    #[test]
    fn a_click_follows_a_track_started_by_a_seek() {
        let at = PositionMs::new(10_000);
        let (rate, plain) = heard(None, Some(at), 1.2);
        let (_, clicking) = heard(Some(a_click()), Some(at), 1.2);

        let start_frame = 10_000 * u64::from(rate) / 1000;
        assert!(
            clicking == with_clicks(&plain, rate, start_frame),
            "the beats of the grid, 10 s in"
        );
        assert!(clicking != plain, "something was added");
    }

    impl PlaybackEngine {
        /// Insert a test track (never registered with the mixer).
        fn insert_test_track(&mut self) -> TrackId {
            let id = self.alloc_track_id();
            self.tracks.insert(
                id,
                TrackEntry {
                    track: Track::new_test().expect("test track"),
                    path: PathBuf::from(format!("/test/{id}")),
                    plan: StreamPlan {
                        rate: hz(48_000),
                        conversion: Conversion::Unchecked,
                    },
                    format: fmt(2, 48_000),
                    click: None,
                },
            );
            id
        }

        /// Pretend an output was created at `t0` (no PipeWire involved).
        fn start_output_watch_at(&mut self, t0: Instant) {
            self.output_watch = Some(OutputWatch::new(
                self.shared.callbacks.load(Ordering::Acquire),
                t0,
            ));
        }

        /// A test track that is the audible one.
        fn insert_audible_test_track(&mut self) -> TrackId {
            let id = self.insert_test_track();
            self.start_playhead(id, 0, 0, 48_000);
            id
        }
    }

    /// A mixer slot pre-filled with `count` samples.
    fn filled_slot(id: u64, count: usize, complete: bool) -> Slot {
        let (mut producer, consumer) = HeapRb::<f32>::new(count + 64).split();
        for _ in 0..count {
            producer.push(0.5).ok();
        }
        Slot {
            id,
            consumer,
            input_complete: Arc::new(AtomicBool::new(complete)),
            click: None,
        }
    }

    /// A mixer stepped on the test thread by `mix_step`: no thread to race, so
    /// each command arm runs on every run.
    struct MixRig {
        mixer: Mixer,
        status: Arc<MixerStatus>,
        commands: mpsc::Sender<MixerCommand>,
        inbox: mpsc::Receiver<MixerCommand>,
        scratch: Vec<f32>,
        _output: HeapConsumer<f32>,
    }

    impl MixRig {
        fn new() -> Self {
            let (producer, output) = HeapRb::<f32>::new(4_096).split();
            let mixer = Mixer::new(producer);
            let (commands, inbox) = mpsc::channel();
            Self {
                status: mixer.status(),
                mixer,
                commands,
                inbox,
                scratch: vec![0.0f32; MIX_BLOCK_SAMPLES],
                _output: output,
            }
        }

        /// Send `command` and step the mixer once.
        fn run(&mut self, command: MixerCommand) {
            self.commands.send(command).unwrap();
            mix_step(&mut self.mixer, &mut self.scratch, &self.inbox);
        }

        /// The ids of the current and next track, 0 for none.
        fn ids(&self) -> (u64, u64) {
            (self.status.current_id(), self.status.next_id())
        }

        /// A rig holding track 1 as current and track 2 as next.
        fn with_current_and_next() -> Self {
            let mut rig = Self::new();
            rig.run(MixerCommand::RegisterTrack {
                slot: filled_slot(1, 8, false),
            });
            rig.run(MixerCommand::RegisterNext {
                slot: filled_slot(2, 8, false),
            });
            assert_eq!(rig.ids(), (1, 2), "precondition");
            rig
        }
    }

    #[test]
    fn mix_step_registers_the_current_track() {
        let mut rig = MixRig::new();
        assert_eq!(rig.ids(), (0, 0), "precondition");
        rig.run(MixerCommand::RegisterTrack {
            slot: filled_slot(1, 8, false),
        });
        assert_eq!(rig.ids(), (1, 0));
    }

    #[test]
    fn mix_step_registers_the_next_track() {
        let mut rig = MixRig::new();
        rig.run(MixerCommand::RegisterTrack {
            slot: filled_slot(1, 8, false),
        });
        rig.run(MixerCommand::RegisterNext {
            slot: filled_slot(2, 8, false),
        });
        assert_eq!(rig.ids(), (1, 2));
    }

    #[test]
    fn mix_step_clears_the_next_track() {
        let mut rig = MixRig::with_current_and_next();
        rig.run(MixerCommand::ClearNext { id: 2 });
        assert_eq!(rig.ids(), (1, 0));
    }

    #[test]
    fn mix_step_detaches_the_current_track_and_acknowledges() {
        let mut rig = MixRig::with_current_and_next();
        let (done, acked) = mpsc::sync_channel(1);
        rig.run(MixerCommand::DetachCurrent { keep: 2, done });
        assert_eq!(rig.ids(), (0, 2));
        assert!(acked.try_recv().expect("the detach is acknowledged"));
    }

    #[test]
    fn mix_step_keeps_the_current_track_when_the_next_is_another_and_says_so() {
        let mut rig = MixRig::with_current_and_next();
        let (done, acked) = mpsc::sync_channel(1);
        rig.run(MixerCommand::DetachCurrent { keep: 3, done });
        assert_eq!(rig.ids(), (1, 2));
        assert!(!acked.try_recv().expect("the detach is answered"));
    }

    #[test]
    fn mix_step_promotes_the_next_track_and_answers_where_it_starts() {
        let mut rig = MixRig::with_current_and_next();
        let (done, answer) = mpsc::sync_channel(1);
        rig.run(MixerCommand::PromoteNext { id: 2, done });
        assert_eq!(rig.ids(), (2, 0));
        assert!(answer
            .try_recv()
            .expect("the promote is answered")
            .is_some());
    }

    #[test]
    fn mix_step_clears_both_tracks_and_acknowledges() {
        let mut rig = MixRig::with_current_and_next();
        let (done, acked) = mpsc::sync_channel(1);
        rig.run(MixerCommand::ClearTrack { done });
        assert_eq!(rig.ids(), (0, 0));
        acked.try_recv().expect("the clear is acknowledged");
    }

    /// Verify that the mix thread stops cleanly when shutdown() is called.
    ///
    /// This is the one engine with a real mix thread. It waits for the thread's
    /// answer to a command (no timeout), so the thread has run a full loop
    /// iteration whatever the machine's speed, and asserts only the end state.
    #[test]
    fn shutdown_stops_mix_thread() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut engine =
            PlaybackEngine::new(tmp.path().join("audio_config.json")).expect("engine created");
        assert!(matches!(engine.mix, MixRunner::Thread(Some(_))));

        let (done, answered) = mpsc::sync_channel::<()>(1);
        engine
            .command_sender
            .send(MixerCommand::ClearTrack { done })
            .expect("the mix thread is listening");
        answered.recv().expect("the mix thread answers");

        engine.shutdown();
        assert!(matches!(engine.mix, MixRunner::Thread(None)));
    }

    /// Verify that a missing config file results in the default config being used.
    #[test]
    fn new_with_missing_config_uses_defaults() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let config_path = tmp.path().join("nonexistent.json");
        let engine = PlaybackEngine::new(config_path).expect("engine created");
        let config = engine.get_output();
        assert_eq!(config.device_name, None);
        assert_eq!(config.sample_rate, None);
    }

    /// Verify that a pre-existing config file is loaded on construction.
    #[test]
    fn new_loads_existing_config() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let config_path = tmp.path().join("audio_config.json");
        let saved = AudioOutputConfig {
            device_name: Some("test-device".to_string()),
            sample_rate: None,
            muted: false,
        };
        save_audio_config(&config_path, &saved).expect("save");

        let engine = PlaybackEngine::new(config_path).expect("engine created");
        assert_eq!(engine.get_output(), &saved);
    }

    /// Verify that when mixer_consumer is None and audio_output is None,
    /// the engine starts with a consumer available (the normal path), and that
    /// taking the consumer leaves it as None (simulating the post-hot-swap state
    /// where audio_output is Some and mixer_consumer is None).
    #[test]
    fn a_config_given_as_a_value_is_the_engines_output() {
        let config = AudioOutputConfig {
            device_name: Some("test-device".to_string()),
            sample_rate: None,
            muted: false,
        };
        let engine = PlaybackEngine::new_headless_with_config(config.clone());
        assert_eq!(engine.get_output(), &config);
    }

    #[test]
    fn mixer_consumer_is_some_after_new_and_none_after_take() {
        let mut engine = headless_engine();
        // Fresh engine: consumer present, no output yet
        assert!(
            engine.mixer_consumer.is_some(),
            "mixer_consumer should be Some after new()"
        );
        assert!(
            engine.audio_output.is_none(),
            "audio_output should be None after new()"
        );

        // Manually drain it to represent the post-spawn state.
        let _ = engine.mixer_consumer.take();
        assert!(
            engine.mixer_consumer.is_none(),
            "mixer_consumer should be None after take()"
        );
    }

    /// play() with no track loaded returns NoTrackLoaded error.
    #[test]
    fn play_with_no_track_returns_error() {
        let mut engine = headless_engine();
        let result = engine.play();
        assert!(
            matches!(result, Err(PlaybackError::NoTrackLoaded)),
            "expected NoTrackLoaded, got {:?}",
            result
        );
    }

    /// stop() with no track loaded returns NoTrackLoaded error.
    #[test]
    fn stop_with_no_track_returns_error() {
        let mut engine = headless_engine();
        let result = engine.stop();
        assert!(
            matches!(result, Err(PlaybackError::NoTrackLoaded)),
            "expected NoTrackLoaded, got {:?}",
            result
        );
    }

    /// unload_track() with no track loaded returns Ok (no-op).
    #[test]
    fn unload_track_with_no_track_is_ok() {
        let mut engine = headless_engine();
        let result = engine.unload_track();
        assert!(result.is_ok(), "expected Ok, got {:?}", result);
    }

    #[test]
    fn engine_starts_paused() {
        let engine = headless_engine();
        assert!(engine.is_paused());
    }

    #[test]
    fn play_clears_and_stop_sets_paused_flag() {
        let mut engine = headless_engine();
        engine.insert_audible_test_track();
        engine.play().unwrap();
        assert!(!engine.is_paused(), "play must unpause");
        engine.stop().unwrap();
        assert!(engine.is_paused(), "stop must pause");
    }

    #[test]
    fn unload_leaves_engine_paused() {
        let mut engine = headless_engine();
        engine.insert_audible_test_track();
        engine.play().unwrap();
        engine.unload_track().unwrap();
        assert!(engine.tracks.is_empty());
        assert!(engine.audible_track_id().is_none());
        assert!(engine.is_paused());
    }

    #[test]
    fn set_volume_stores_linear_gain() {
        let mut engine = headless_engine();
        engine.set_volume(Volume::new(-20.0).unwrap()).unwrap();
        let gain = f32::from_bits(engine.shared.gain.load(Ordering::Acquire));
        assert!((gain - 0.1).abs() < 1e-6, "gain {gain}");
        engine.set_volume(Volume::UNITY).unwrap();
        let gain = f32::from_bits(engine.shared.gain.load(Ordering::Acquire));
        assert!((gain - 1.0).abs() < 1e-6);
    }

    #[test]
    fn position_follows_consumed_samples_and_freezes_without_consumption() {
        let mut engine = headless_engine();
        engine.insert_audible_test_track();
        assert_eq!(engine.status().position_ms, Some(0));
        // 48 kHz stereo: 96_000 samples = 1 s.
        engine
            .shared
            .consumed_total
            .store(96_000, Ordering::Release);
        assert_eq!(engine.status().position_ms, Some(1000));
        assert_eq!(
            engine.status().position_ms,
            Some(1000),
            "frozen without consumption"
        );
    }

    #[test]
    fn preload_requires_a_loaded_track() {
        let mut engine = headless_engine();
        let r = engine.preload_track(Path::new("/nonexistent.flac"));
        assert!(matches!(r, Err(PlaybackError::NoTrackLoaded)));
    }

    #[test]
    fn replacing_a_parked_preload_drops_the_old_track() {
        let mut engine = headless_engine();
        engine.insert_audible_test_track();
        let old = engine.insert_test_track();
        engine.preload = Some(Preload {
            id: old,
            slot: PreloadSlot::Parked(HeapRb::<f32>::new(8).split().1),
        });
        assert_eq!(engine.next_track_id(), Some(old));

        engine.clear_preload();

        assert_eq!(engine.next_track_id(), None);
        assert!(!engine.tracks.contains_key(&old), "old preload dropped");
        assert_eq!(engine.tracks.len(), 1, "audible track untouched");
    }

    #[test]
    fn unload_drops_the_preload_too() {
        let mut engine = headless_engine();
        engine.insert_audible_test_track();
        let pre = engine.insert_test_track();
        engine.preload = Some(Preload {
            id: pre,
            slot: PreloadSlot::Parked(HeapRb::<f32>::new(8).split().1),
        });
        engine.unload_track().unwrap();
        assert!(engine.preload.is_none());
        assert!(engine.tracks.is_empty());
    }

    /// The mixer promotes the registered next; a ClearNext that arrives
    /// afterwards must not kill the track that is now playing, and the
    /// audible track switches exactly at the boundary.
    #[test]
    fn clear_next_after_promotion_is_harmless() {
        let mut engine = headless_engine();
        let a = engine.insert_audible_test_track();
        let b = engine.insert_test_track();
        // A: 100 samples, complete. B: 50 samples.
        engine
            .command_sender
            .send(MixerCommand::RegisterTrack {
                slot: filled_slot(a, 100, true),
            })
            .unwrap();
        engine
            .command_sender
            .send(MixerCommand::RegisterNext {
                slot: filled_slot(b, 50, false),
            })
            .unwrap();
        engine.preload = Some(Preload {
            id: b,
            slot: PreloadSlot::Registered,
        });

        // The mixer runs: it promotes B.
        let status = Arc::clone(&engine.mixer_status);
        engine.settle_for_test();
        assert_eq!(status.current_id(), b);
        assert_eq!(
            status.last_promotion().map(|p| p.boundary_sample),
            Some(100)
        );

        // Boundary not yet consumed: A still audible, nothing is finished.
        assert_eq!(engine.audible_track_id(), Some(a));
        assert!(!engine.status().finished);

        // The late ClearNext.
        engine.clear_preload();
        assert!(engine.tracks.contains_key(&b), "playing track must survive");
        assert_eq!(status.current_id(), b);
        assert_eq!(
            engine.next_track_id(),
            Some(b),
            "promoted B is committed: still the next track"
        );

        // Output consumes up to the boundary: B becomes audible, A is dropped.
        engine.shared.consumed_total.store(100, Ordering::Release);
        engine.reconcile();
        assert_eq!(engine.audible_track_id(), Some(b));
        assert!(!engine.tracks.contains_key(&a));
    }

    /// The other order: the output has already consumed past the boundary
    /// when the engine first looks at the mixer. The promotion is seen and
    /// the audible switch applied in the same observation, so B is audible at
    /// once, with nothing queued after it, and A is dropped.
    #[test]
    fn a_promotion_first_seen_after_its_boundary_was_consumed_switches_at_once() {
        let mut engine = headless_engine();
        let a = engine.insert_audible_test_track();
        let b = engine.insert_test_track();
        engine
            .command_sender
            .send(MixerCommand::RegisterTrack {
                slot: filled_slot(a, 100, true),
            })
            .unwrap();
        engine
            .command_sender
            .send(MixerCommand::RegisterNext {
                slot: filled_slot(b, 50, false),
            })
            .unwrap();
        engine.preload = Some(Preload {
            id: b,
            slot: PreloadSlot::Registered,
        });
        engine.settle_for_test();
        assert_eq!(engine.mixer_status.current_id(), b, "the mixer promoted B");

        // Nothing has looked at the mixer yet; the boundary is consumed.
        engine.shared.consumed_total.store(100, Ordering::Release);
        let st = engine.status();
        assert_eq!(st.audible, Some(b));
        assert_eq!(st.next, None);
        engine.reconcile();
        assert!(!engine.tracks.contains_key(&a), "A is dropped");
        assert!(
            engine.preload.is_none(),
            "the promoted preload is no preload"
        );
        assert!(engine.tracks.contains_key(&b));
    }

    /// B1: after the mixer promoted B, B is the track the source plays next
    /// and stays live (its metadata owner must not drop it) until it has
    /// become audible; only then is A dropped and `next` empty.
    #[test]
    fn promoted_track_is_reported_next_and_live_until_audible() {
        let mut engine = headless_engine();
        let a = engine.insert_audible_test_track();
        let b = engine.insert_test_track();
        engine
            .command_sender
            .send(MixerCommand::RegisterTrack {
                slot: filled_slot(a, 100, true),
            })
            .unwrap();
        engine
            .command_sender
            .send(MixerCommand::RegisterNext {
                slot: filled_slot(b, 50, false),
            })
            .unwrap();
        engine.preload = Some(Preload {
            id: b,
            slot: PreloadSlot::Registered,
        });
        assert_eq!(engine.next_track_id(), Some(b), "registered preload");

        engine.settle_for_test();
        assert_eq!(engine.mixer_status.snapshot().current_id, b);

        // The Loaded poll: reconcile, then read one status.
        engine.reconcile();
        let st = engine.status();
        assert_eq!(st.audible, Some(a));
        assert_eq!(st.next, Some(b), "committed track is the one played next");
        assert!(!st.finished);
        assert!(engine.is_live(a) && engine.is_live(b));

        // Boundary consumed: B audible, A gone, nothing next.
        engine.shared.consumed_total.store(100, Ordering::Release);
        engine.reconcile();
        let st = engine.status();
        assert_eq!(st.audible, Some(b));
        assert_eq!(st.next, None);
        assert!(!engine.is_live(a));
        assert!(engine.is_live(b));
    }

    #[test]
    fn status_is_one_consistent_read() {
        let mut engine = headless_engine();
        let a = engine.insert_audible_test_track();
        // 48 kHz stereo: 96_000 samples = 1 s.
        engine
            .shared
            .consumed_total
            .store(96_000, Ordering::Release);
        let st = engine.status();
        assert_eq!(st.audible, Some(a));
        assert_eq!(st.position_ms, Some(1000));
        assert_eq!(st.duration_ms, Some(0), "unknown duration is Some(0)");
        assert!(st.paused);
        assert_eq!(
            engine.status().position_ms,
            Some(1000),
            "frozen without consumption"
        );
    }

    /// The stage2 symptom: Play with no sink. The stream exists but PipeWire
    /// never runs the callback, so nothing is consumed.
    #[test]
    fn played_track_with_no_callbacks_reports_stalled() {
        let mut engine = headless_engine();
        let t0 = Instant::now();
        // A real track, so the fall back can restart it on the silent output.
        block_on(engine.load_track(&fixture("medium.flac"), None)).expect("load the fixture");
        engine.play().unwrap();
        engine.start_output_watch_at(t0);
        engine.reconcile_at(t0 + Duration::from_millis(1100));
        let st = engine.status();
        assert_eq!(st.output, OutputHealth::Stalled);
        assert_eq!(st.position_ms, Some(0));
        assert!(!st.paused, "transport stays playing; health is separate");
        assert!(!st.silent, "reconcile only judges; it never switches");

        // The poll that follows (ADR-064 §6) ends it: the node plays on
        // silently, muted, and its speaker is reported absent.
        assert!(engine
            .silence_if_stalled_at(t0 + Duration::from_millis(1100))
            .expect("fall back"));
        let st = engine.status();
        assert!(st.silent && st.muted);
        assert_eq!(st.output, OutputHealth::Absent);
    }

    #[test]
    fn output_is_starting_before_the_stall_threshold() {
        let mut engine = headless_engine();
        let t0 = Instant::now();
        engine.start_output_watch_at(t0);
        engine.reconcile_at(t0 + Duration::from_millis(500));
        assert_eq!(engine.status().output, OutputHealth::Starting);
    }

    #[test]
    fn advancing_callbacks_report_running() {
        let mut engine = headless_engine();
        let t0 = Instant::now();
        engine.start_output_watch_at(t0);
        engine.shared.callbacks.fetch_add(1, Ordering::Release);
        engine.reconcile_at(t0 + Duration::from_millis(100));
        assert_eq!(engine.status().output, OutputHealth::Running);
        engine.shared.callbacks.fetch_add(1, Ordering::Release);
        engine.reconcile_at(t0 + Duration::from_millis(5000));
        assert_eq!(engine.status().output, OutputHealth::Running);
    }

    #[test]
    fn no_output_created_reports_absent() {
        let mut engine = headless_engine();
        engine.reconcile_at(Instant::now() + Duration::from_secs(60));
        assert_eq!(engine.status().output, OutputHealth::Absent);
    }

    #[test]
    fn watch_after_recreation_is_starting_not_running() {
        let mut engine = headless_engine();
        let t0 = Instant::now();
        // The heartbeat survives output re-creation.
        engine.shared.callbacks.store(500, Ordering::Release);
        engine.start_output_watch_at(t0);
        engine.reconcile_at(t0 + Duration::from_millis(100));
        assert_eq!(engine.status().output, OutputHealth::Starting);
    }

    fn spec(device: Option<&str>, rate: u32) -> OutputSpec {
        OutputSpec {
            kind: OutputKind::Device(device.map(str::to_string)),
            rate: hz(rate),
        }
    }

    fn silent_spec(rate: u32) -> OutputSpec {
        OutputSpec {
            kind: OutputKind::Silent,
            rate: hz(rate),
        }
    }

    #[test]
    fn needs_new_output_table() {
        use OutputHealth::{Running, Stalled, Starting};
        let dac = spec(Some("dac"), 44_100);
        assert!(needs_new_output(Some(&dac), &dac, Some(Stalled)));
        assert!(!needs_new_output(Some(&dac), &dac, Some(Running)));
        assert!(!needs_new_output(Some(&dac), &dac, Some(Starting)));
        assert!(needs_new_output(None, &dac, None));
        assert!(needs_new_output(
            Some(&spec(Some("dac"), 48_000)),
            &dac,
            Some(Running)
        ));
    }

    #[test]
    fn the_same_rate_on_another_device_needs_a_new_output() {
        use OutputHealth::Running;
        assert!(needs_new_output(
            Some(&spec(Some("dac"), 44_100)),
            &spec(Some("headphones"), 44_100),
            Some(Running)
        ));
        assert!(needs_new_output(
            Some(&spec(None, 44_100)),
            &spec(Some("dac"), 44_100),
            Some(Running)
        ));
    }

    #[test]
    fn a_preload_is_registered_only_at_the_output_rate() {
        assert!(preload_is_registered(
            Some(&spec(Some("dac"), 48_000)),
            hz(48_000)
        ));
        assert!(!preload_is_registered(
            Some(&spec(Some("dac"), 44_100)),
            hz(48_000)
        ));
        assert!(!preload_is_registered(None, hz(48_000)));
    }

    /// The rate of the audible track's entry.
    fn audible_rate(engine: &PlaybackEngine) -> u32 {
        let id = engine.audible_track_id().expect("an audible track");
        engine.tracks[&id].plan.rate.get()
    }

    #[test]
    fn switching_output_mid_track_plans_the_rate_for_the_new_sink() {
        let mut engine = headless_engine_playing_medium();
        engine.pull_until_for_test("the start to play", |s| {
            s.position_ms.is_some_and(|p| p >= 1_000)
        });
        let before = engine.status().position_ms.expect("a position");
        assert_eq!(audible_rate(&engine), 48_000, "the fixture is 48 kHz");

        // The new sink takes only 96 kHz: the engine resamples to it.
        engine
            .apply_output("hi-res-dac".to_string(), SinkRates::discrete(&[96_000]))
            .expect("switch output");

        assert_eq!(audible_rate(&engine), 96_000);
        let status = engine.status();
        assert_eq!(
            status.output_rate,
            Some(audible_rate(&engine)),
            "the output runs at the rate the track is decoded to"
        );
        assert_ne!(status.output_rate, Some(768_000));
        assert_eq!(
            status.conversion,
            Some(Conversion::Resampled {
                from: hz(48_000),
                to: hz(96_000)
            })
        );
        let after = status.position_ms.expect("a position");
        assert!(
            after.abs_diff(before) <= 200,
            "continues from {before} ms, resumed at {after} ms"
        );
        assert!(!engine.is_paused(), "a playing track keeps playing");
        engine.pull_until_for_test("the track to play on", |s| {
            s.position_ms.is_some_and(|p| p >= before + 1_000)
        });
        assert_eq!(
            engine.get_output().device_name.as_deref(),
            Some("hi-res-dac")
        );
    }

    #[test]
    fn a_wide_range_sink_gets_the_track_rate_never_its_maximum() {
        let mut engine = headless_engine_playing_medium();
        engine
            .apply_output("fosi".to_string(), SinkRates::range(44_100, 768_000))
            .expect("switch output");

        assert_eq!(audible_rate(&engine), 48_000);
        let status = engine.status();
        assert_eq!(status.conversion, Some(Conversion::BitPerfect));
        assert_eq!(
            status.output_rate,
            Some(audible_rate(&engine)),
            "the stream is opened at the track rate"
        );
        assert_ne!(status.output_rate, Some(768_000));
        assert!(engine.tracks.values().all(|e| e.plan.rate != hz(768_000)));
    }

    /// A preload that was registered at the old output's rate is gone after
    /// an output switch; preloading again plans it for the new sink and
    /// registers it with the new output.
    #[test]
    fn gapless_preload_is_planned_again_after_an_output_switch() {
        let mut engine = headless_engine_playing_medium();
        let first = engine
            .preload_track(&fixture("short.flac"))
            .expect("preload");
        assert!(
            matches!(
                engine.preload,
                Some(Preload {
                    slot: PreloadSlot::Registered,
                    ..
                })
            ),
            "at the output's rate, so registered"
        );
        assert_eq!(engine.tracks[&first].plan.rate, hz(48_000));

        engine
            .apply_output("hi-res-dac".to_string(), SinkRates::discrete(&[96_000]))
            .expect("switch output");
        assert!(engine.preload.is_none(), "the switch drops the preload");
        assert_eq!(engine.next_track_id(), None);

        let second = engine
            .preload_track(&fixture("short.flac"))
            .expect("preload again");
        assert_eq!(engine.tracks[&second].plan.rate, hz(96_000));
        assert_eq!(engine.status().output_rate, Some(96_000));
        assert!(
            matches!(
                engine.preload,
                Some(Preload {
                    slot: PreloadSlot::Registered,
                    ..
                })
            ),
            "at the new output's rate, so registered again"
        );
        assert_eq!(engine.next_track_id(), Some(second));
    }

    /// A mixer that answers late (its commands are held back): the cut to
    /// the preload goes on in order, and with no promotion to start it from
    /// the load is an error, never a guess. Delivered late, the commands
    /// still make the preload the mixer's track. The engine is driven by
    /// hand, so a missing answer is certain and the test does not wait.
    #[test]
    fn a_preload_cut_the_mixer_does_not_promote_in_time_is_an_error() {
        let mut engine = headless_engine_playing_medium();
        let short = fixture("short.flac");
        let preloaded = engine.preload_track(&short).expect("preload");
        let (held, held_back) = mpsc::channel();
        let mixer = std::mem::replace(&mut engine.command_sender, held);

        let result = block_on(engine.load_track(&short, None));

        assert!(
            matches!(result, Err(PlaybackError::NotPromoted)),
            "{result:?}"
        );
        for command in held_back.try_iter() {
            mixer.send(command).expect("the mixer takes commands");
        }
        engine.command_sender = mixer;
        engine.settle_for_test();
        assert_eq!(engine.mixer_status.snapshot().current_id, preloaded);
    }

    /// What a test PipeWire answers when the engine asks for a sink.
    #[derive(Clone, Default)]
    struct FakePipewire {
        /// `pw-dump` works.
        up: Arc<AtomicBool>,
        /// The sink there is, if any.
        sink: Arc<std::sync::Mutex<Option<AudioSink>>>,
        /// The devices asked for so far.
        asked: Arc<std::sync::Mutex<Vec<Option<String>>>>,
    }

    impl FakePipewire {
        fn up_with(sink: Option<AudioSink>) -> Self {
            let pw = Self::default();
            pw.set(true, sink);
            pw
        }

        fn set(&self, up: bool, sink: Option<AudioSink>) {
            self.up.store(up, Ordering::Release);
            *self.sink.lock().unwrap() = sink;
        }

        fn asked(&self) -> Vec<Option<String>> {
            self.asked.lock().unwrap().clone()
        }

        fn lookup(&self) -> SinkLookup {
            let pw = self.clone();
            Box::new(move |device| {
                pw.asked.lock().unwrap().push(device.map(str::to_string));
                if !pw.up.load(Ordering::Acquire) {
                    return Err(AudioOutputError::AudioDevice("pw-dump failed".to_string()));
                }
                Ok(pw.sink.lock().unwrap().clone())
            })
        }
    }

    fn sink(name: &str, rates: SinkRates) -> AudioSink {
        AudioSink {
            id: 1,
            name: name.to_string(),
            description: String::new(),
            max_sample_rate: rates.max().map_or(48_000, NonZeroU32::get),
            rates,
        }
    }

    /// The sink a test PipeWire has: a USB DAC accepting `rates`.
    fn usb_dac(rates: SinkRates) -> Option<AudioSink> {
        Some(sink("usb-dac", rates))
    }

    /// A headless engine that asks `pw` about sinks.
    fn headless_engine_on(pw: &FakePipewire) -> PlaybackEngine {
        let mut engine = headless_engine();
        engine.lookup = pw.lookup();
        engine
    }

    fn load_medium(engine: &mut PlaybackEngine) {
        block_on(engine.load_track(&fixture("medium.flac"), None)).expect("load the fixture");
    }

    /// The boot race: PipeWire (or the USB sink) is not there when the engine
    /// starts. Asking once at construction left every track unchecked.
    #[test]
    fn a_sink_that_is_not_up_at_the_first_track_is_resolved_for_the_next() {
        let pw = FakePipewire::default();
        let mut engine = headless_engine_on(&pw);

        load_medium(&mut engine);
        assert_eq!(engine.status().conversion, Some(Conversion::Unchecked));

        pw.set(true, usb_dac(SinkRates::discrete(&[96_000])));
        load_medium(&mut engine);
        let status = engine.status();
        assert_eq!(
            status.conversion,
            Some(Conversion::Resampled {
                from: hz(48_000),
                to: hz(96_000)
            })
        );
        assert_eq!(status.output_rate, Some(96_000));
    }

    #[test]
    fn a_sink_that_does_not_exist_yet_stays_unresolved_and_is_asked_again() {
        let pw = FakePipewire::up_with(None);
        let mut engine = headless_engine_on(&pw);

        load_medium(&mut engine);
        load_medium(&mut engine);
        assert_eq!(pw.asked().len(), 2, "not found is asked about again");
        assert_eq!(engine.status().conversion, Some(Conversion::Unchecked));

        pw.set(true, usb_dac(SinkRates::range(44_100, 96_000)));
        load_medium(&mut engine);
        assert_eq!(engine.status().conversion, Some(Conversion::BitPerfect));
    }

    #[test]
    fn a_resolved_sink_is_not_asked_again() {
        let pw = FakePipewire::up_with(usb_dac(SinkRates::range(44_100, 96_000)));
        let mut engine = headless_engine_on(&pw);

        load_medium(&mut engine);
        load_medium(&mut engine);
        let short = fixture("short.flac");
        engine.preload_track(&short).expect("preload");

        assert_eq!(pw.asked().len(), 1);
    }

    /// With no device configured, a changed default sink (or a DAC plugged
    /// back in with other rates) is only seen if a resolved sink can expire:
    /// a stalled output being re-created is the moment it does.
    #[test]
    fn re_creating_a_stalled_output_asks_for_the_sink_again() {
        let pw = FakePipewire::up_with(usb_dac(SinkRates::range(44_100, 96_000)));
        let mut engine = headless_engine_on(&pw);
        load_medium(&mut engine);
        engine.play().expect("play");
        let t0 = Instant::now();
        engine.start_output_watch_at(t0);
        engine.reconcile_at(t0 + Duration::from_millis(1100));
        assert_eq!(engine.status().output, OutputHealth::Stalled);
        assert_eq!(pw.asked().len(), 1);

        pw.set(true, usb_dac(SinkRates::discrete(&[96_000])));
        load_medium(&mut engine);
        load_medium(&mut engine);

        assert_eq!(pw.asked().len(), 2, "asked again after the stall");
        assert_eq!(
            engine.status().conversion,
            Some(Conversion::Resampled {
                from: hz(48_000),
                to: hz(96_000)
            })
        );
    }

    #[test]
    fn a_sink_that_lists_no_rates_is_resolved_as_unknown_not_asked_again() {
        let pw = FakePipewire::up_with(usb_dac(SinkRates::Unknown));
        let mut engine = headless_engine_on(&pw);

        load_medium(&mut engine);
        load_medium(&mut engine);

        assert_eq!(pw.asked().len(), 1);
        assert_eq!(engine.status().conversion, Some(Conversion::Unchecked));
    }

    #[test]
    fn without_a_selected_device_the_default_sink_is_asked_for() {
        let pw = FakePipewire::up_with(usb_dac(SinkRates::discrete(&[96_000])));
        let mut engine = headless_engine_on(&pw);

        load_medium(&mut engine);

        assert_eq!(pw.asked(), vec![None]);
        assert_eq!(audible_rate(&engine), 96_000);
    }

    #[test]
    fn with_a_selected_device_that_device_is_asked_for() {
        let pw = FakePipewire::up_with(usb_dac(SinkRates::discrete(&[96_000])));
        let mut engine = headless_engine_on(&pw);
        engine.audio_config.device_name = Some("dac".to_string());

        load_medium(&mut engine);

        assert_eq!(pw.asked(), vec![Some("dac".to_string())]);
    }

    #[test]
    fn a_preload_is_planned_for_a_sink_resolved_by_then() {
        let pw = FakePipewire::default();
        let mut engine = headless_engine_on(&pw);
        load_medium(&mut engine);

        pw.set(true, usb_dac(SinkRates::discrete(&[96_000])));
        let short = fixture("short.flac");
        let id = engine.preload_track(&short).expect("preload");

        assert_eq!(engine.tracks[&id].plan.rate, hz(96_000));
        assert!(
            engine.preload.as_ref().is_some_and(Preload::is_parked),
            "96 kHz is not the 48 kHz output: parked"
        );
    }

    #[test]
    fn set_output_looks_the_sink_up_and_plays_on_at_its_rate() {
        let pw = FakePipewire::up_with(usb_dac(SinkRates::discrete(&[96_000])));
        let mut engine = headless_engine_on(&pw);
        load_medium(&mut engine);
        engine.play().expect("play");

        let config = engine.set_output("dac".to_string()).expect("set output");

        assert_eq!(config.device_name.as_deref(), Some("dac"));
        assert_eq!(audible_rate(&engine), 96_000);
        assert_eq!(engine.status().output_rate, Some(96_000));
        assert!(!engine.is_paused());
        assert_eq!(pw.asked().last(), Some(&Some("dac".to_string())));
    }

    /// The file shell: a chosen output is saved to the config path.
    #[test]
    fn set_output_saves_the_choice_to_the_config_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("audio_config.json");
        let pw = FakePipewire::up_with(usb_dac(SinkRates::discrete(&[96_000])));
        let mut engine = PlaybackEngine::new_headless(path.clone()).expect("engine");
        engine.lookup = pw.lookup();

        engine.set_output("dac".to_string()).expect("set output");

        let saved = load_audio_config(&path).expect("load");
        assert_eq!(saved.device_name.as_deref(), Some("dac"));
    }

    #[test]
    fn set_output_to_a_missing_sink_changes_nothing() {
        let pw = FakePipewire::up_with(None);
        let mut engine = headless_engine_on(&pw);
        load_medium(&mut engine);

        let result = engine.set_output("gone".to_string());

        assert!(
            matches!(result, Err(PlaybackError::NoSpeaker)),
            "{result:?}"
        );
        assert_eq!(engine.get_output().device_name, None);
        assert_eq!(audible_rate(&engine), 48_000);
    }

    #[test]
    fn switching_output_while_paused_stays_paused_at_the_same_place() {
        let mut engine = headless_engine_playing_medium();
        engine.pull_until_for_test("the start to play", |s| {
            s.position_ms.is_some_and(|p| p >= 1_000)
        });
        engine.stop().expect("pause");
        let before = engine.status().position_ms.expect("a position");

        engine
            .apply_output("dac".to_string(), SinkRates::Unknown)
            .expect("switch output");

        assert!(engine.is_paused());
        let after = engine.status().position_ms.expect("a position");
        assert!(
            after.abs_diff(before) <= 200,
            "{before} ms became {after} ms"
        );
    }

    #[test]
    fn switching_output_with_nothing_loaded_only_records_the_device() {
        let mut engine = headless_engine();
        engine
            .apply_output("dac".to_string(), SinkRates::Unknown)
            .expect("switch output");
        assert_eq!(engine.get_output().device_name.as_deref(), Some("dac"));
        assert!(engine.audible_track_id().is_none());
    }

    #[test]
    fn discarding_residue_counts_as_consumed() {
        let (mut producer, mut consumer) = HeapRb::<f32>::new(64).split();
        for _ in 0..10 {
            producer.push(0.5).unwrap();
        }
        let consumed = AtomicU64::new(100);
        assert_eq!(discard_residue(&mut consumer, &consumed), 10);
        assert_eq!(consumed.load(Ordering::Acquire), 110);
        assert!(consumer.is_empty());
    }

    #[test]
    fn closing_with_discard_empties_the_ring_and_counts_it() {
        let mut engine = headless_engine();
        // Stand in for a stalled output's full ring.
        let (mut producer, consumer) = HeapRb::<f32>::new(64).split();
        for _ in 0..10 {
            producer.push(0.5).unwrap();
        }
        engine.mixer_consumer = Some(consumer);
        engine.close_output();
        assert_eq!(engine.shared.consumed_total.load(Ordering::Acquire), 10);
        assert!(engine.mixer_consumer.as_ref().unwrap().is_empty());
    }

    /// The low level: opening the device really fails (PipeWire is not on that
    /// remote) and the engine keeps the consumer for another attempt. What the
    /// engine does about it is `mod silent_fallback`.
    #[test]
    fn failed_open_keeps_the_consumer_reports_absent_and_retries() {
        let mut engine = headless_engine();
        engine.opener = real_opener(Some("mdma-test-no-such-remote".to_string()));
        for _ in 0..2 {
            let r = engine.open_output(&spec(None, 44_100));
            assert!(
                matches!(r, Err(PlaybackError::NoAudioOutput(_))),
                "got {r:?}"
            );
            assert!(
                engine.mixer_consumer.is_some(),
                "the consumer is handed back for the next attempt"
            );
            assert!(engine.audio_output.is_none());
            assert_eq!(engine.current_output, None);
            engine.reconcile();
            assert_eq!(engine.status().output, OutputHealth::Absent);
        }
    }

    #[test]
    fn open_without_a_consumer_is_an_error_not_ok() {
        let mut engine = headless_engine();
        engine.mixer_consumer = None;
        let r = engine.open_output(&spec(None, 44_100));
        assert!(
            matches!(r, Err(PlaybackError::NoAudioOutput(_))),
            "got {r:?}"
        );
    }

    /// ADR-064 §6: with no usable speaker the node still plays, silently and
    /// muted. The engine is driven by hand; the opener stands in for the
    /// device and the silent output (whose own behaviour is `audio_output`'s).
    mod silent_fallback {
        use super::*;
        use output_watch::STALL_AFTER;

        /// A speaker that can be broken, and a record of what was opened.
        #[derive(Clone, Default)]
        struct FakeSpeaker {
            broken: Arc<AtomicBool>,
            tried: Arc<std::sync::Mutex<Vec<OutputSpec>>>,
        }

        impl FakeSpeaker {
            fn broken() -> Self {
                let speaker = Self::default();
                speaker.set_broken(true);
                speaker
            }

            fn set_broken(&self, broken: bool) {
                self.broken.store(broken, Ordering::Release);
            }

            fn tried(&self) -> Vec<OutputSpec> {
                self.tried.lock().unwrap().clone()
            }

            fn devices_tried(&self) -> usize {
                self.tried()
                    .iter()
                    .filter(|s| matches!(s.kind, OutputKind::Device(_)))
                    .count()
            }

            fn opener(&self) -> OutputOpener {
                let speaker = self.clone();
                Box::new(move |_, _, spec| {
                    speaker.tried.lock().unwrap().push(spec.clone());
                    let is_device = matches!(spec.kind, OutputKind::Device(_));
                    if is_device && speaker.broken.load(Ordering::Acquire) {
                        return Err(AudioOutputError::AudioDevice("no speaker".to_string()));
                    }
                    Ok(None)
                })
            }
        }

        fn engine_on(speaker: &FakeSpeaker) -> PlaybackEngine {
            let mut engine = headless_engine();
            engine.opener = speaker.opener();
            engine
        }

        fn playing(speaker: &FakeSpeaker) -> PlaybackEngine {
            let mut engine = engine_on(speaker);
            load_medium(&mut engine);
            engine.play().expect("play");
            engine
        }

        /// [`playing`], with PipeWire listing a sink that accepts 48 kHz: the
        /// speaker is there, whether or not it opens.
        fn playing_with_a_speaker_listed(speaker: &FakeSpeaker) -> PlaybackEngine {
            let pw = FakePipewire::up_with(Some(sink("dac", SinkRates::discrete(&[48_000]))));
            let mut engine = engine_on(speaker);
            engine.lookup = pw.lookup();
            load_medium(&mut engine);
            engine.play().expect("play");
            engine
        }

        fn position(engine: &PlaybackEngine) -> u64 {
            engine.status().position_ms.expect("a position")
        }

        fn advance_to(engine: &mut PlaybackEngine, ms: u64) {
            engine.pull_until_for_test("the position", |s| s.position_ms.is_some_and(|p| p >= ms));
        }

        /// A started output watch that nothing has fed for the stall time.
        fn stall(engine: &mut PlaybackEngine) -> Result<bool, PlaybackError> {
            let t0 = Instant::now();
            engine.start_output_watch_at(t0);
            engine.silence_if_stalled_at(t0 + STALL_AFTER)
        }

        #[test]
        fn a_device_that_cannot_open_lets_the_node_play_silently_and_muted() {
            let tmp = tempfile::tempdir().expect("tempdir");
            let path = tmp.path().join("audio_config.json");
            let speaker = FakeSpeaker::broken();
            let mut engine = PlaybackEngine::new_headless(path.clone()).expect("engine");
            engine.opener = speaker.opener();

            load_medium(&mut engine);
            engine.play().expect("play");

            let status = engine.status();
            assert!(status.silent);
            assert!(status.muted);
            assert_eq!(status.output, OutputHealth::Absent);
            assert_eq!(status.output_rate, Some(48_000));
            assert_eq!(engine.current_output, Some(silent_spec(48_000)));
            assert!(!engine.is_paused());
            assert!(load_audio_config(&path).expect("load").muted, "persisted");
            advance_to(&mut engine, 500);
            assert!(
                engine
                    .pull_samples_for_test(PULL_BLOCK_SAMPLES)
                    .iter()
                    .all(|s| s.to_bits() == 0),
                "nothing is heard"
            );
        }

        #[test]
        fn the_device_is_tried_first_and_the_silent_output_opens_at_the_same_rate() {
            let speaker = FakeSpeaker::broken();
            let mut engine = engine_on(&speaker);
            load_medium(&mut engine);
            assert_eq!(
                speaker.tried(),
                vec![spec(None, 48_000), silent_spec(48_000)]
            );
        }

        /// #291: a restart of mdma-audio, after an earlier fall back saved the
        /// mute, with the speaker plugged in all along. No output opens until
        /// the first track (so `Loaded` says absent until then); that track
        /// opens the saved speaker, with no set-output, and stays muted.
        #[test]
        fn a_restart_opens_the_saved_speaker_at_the_first_track() {
            let tmp = tempfile::tempdir().expect("tempdir");
            let path = tmp.path().join("audio_config.json");
            let saved = AudioOutputConfig {
                device_name: Some("dac".to_string()),
                muted: true,
                ..AudioOutputConfig::default()
            };
            save_audio_config(&path, &saved).expect("save");
            let speaker = FakeSpeaker::default();
            let pw = FakePipewire::up_with(Some(sink("dac", SinkRates::discrete(&[48_000]))));
            let mut engine = PlaybackEngine::new_headless(path).expect("engine");
            engine.opener = speaker.opener();
            engine.lookup = pw.lookup();

            assert_eq!(engine.current_output, None, "nothing opens before a track");
            assert_eq!(engine.status().output, OutputHealth::Absent);

            load_medium(&mut engine);
            engine.play().expect("play");

            assert_eq!(speaker.tried(), vec![spec(Some("dac"), 48_000)]);
            assert_eq!(pw.asked(), vec![Some("dac".to_string())]);
            let status = engine.status();
            assert!(!status.silent, "the speaker is used");
            assert!(status.muted, "the saved mute holds");
        }

        #[test]
        fn a_working_device_is_used_and_nothing_is_muted() {
            let speaker = FakeSpeaker::default();
            let mut engine = playing(&speaker);
            let status = engine.status();
            assert!(!status.silent && !status.muted);
            assert_eq!(engine.current_output, Some(spec(None, 48_000)));
            advance_to(&mut engine, 100);
        }

        #[test]
        fn a_stalled_output_with_a_track_playing_goes_silent_and_muted_where_it_was_heard() {
            let speaker = FakeSpeaker::default();
            let mut engine = playing(&speaker);
            advance_to(&mut engine, 1_000);
            let before = position(&engine);

            assert!(stall(&mut engine).expect("fall back"));

            let status = engine.status();
            assert!(status.silent && status.muted);
            assert_eq!(status.output, OutputHealth::Absent);
            assert_eq!(engine.current_output, Some(silent_spec(48_000)));
            assert!(!engine.is_paused(), "a playing track keeps playing");
            assert!(
                position(&engine).abs_diff(before) <= 200,
                "{before} ms became {}",
                position(&engine)
            );
            let resumed = position(&engine);
            advance_to(&mut engine, resumed + 1_000);
        }

        #[test]
        fn a_paused_track_stays_paused_through_the_fall_back() {
            let speaker = FakeSpeaker::default();
            let mut engine = playing(&speaker);
            advance_to(&mut engine, 500);
            engine.stop().expect("pause");

            assert!(stall(&mut engine).expect("fall back"));

            assert!(engine.is_paused());
            assert!(engine.status().silent);
        }

        #[test]
        fn a_stall_with_nothing_loaded_changes_nothing() {
            let speaker = FakeSpeaker::default();
            let mut engine = engine_on(&speaker);
            assert!(!stall(&mut engine).expect("no fall back"));
            assert!(!engine.status().silent && !engine.is_muted());
        }

        #[test]
        fn an_output_that_is_not_stalled_is_left_alone() {
            let speaker = FakeSpeaker::default();
            let mut engine = playing(&speaker);
            let t0 = Instant::now();
            engine.start_output_watch_at(t0);
            let early = t0 + STALL_AFTER - Duration::from_millis(1);
            assert!(!engine.silence_if_stalled_at(early).expect("check"));
            assert!(!engine.status().silent);
        }

        #[test]
        fn once_silent_a_fresh_load_does_not_try_the_device_and_keeps_its_own_rate() {
            let pw = FakePipewire::up_with(usb_dac(SinkRates::discrete(&[96_000])));
            let speaker = FakeSpeaker::broken();
            let mut engine = engine_on(&speaker);
            engine.lookup = pw.lookup();
            load_medium(&mut engine);
            assert_eq!(
                audible_rate(&engine),
                96_000,
                "planned for the sink at first"
            );
            speaker.set_broken(false);
            let asked = pw.asked().len();
            let tried = speaker.devices_tried();

            load_medium(&mut engine);

            assert_eq!(speaker.devices_tried(), tried, "the device is left alone");
            assert_eq!(pw.asked().len(), asked, "and so is the sink");
            assert_eq!(
                audible_rate(&engine),
                48_000,
                "the track plays at its own rate"
            );
            assert_eq!(engine.current_output, Some(silent_spec(48_000)));
            assert!(engine.status().silent && engine.status().muted);
        }

        #[test]
        fn a_rate_change_while_silent_reopens_the_silent_output_only() {
            let speaker = FakeSpeaker::broken();
            let mut engine = engine_on(&speaker);
            load_medium(&mut engine);
            let tried = speaker.devices_tried();
            // Whatever the output was, the next track needs another rate.
            engine.current_output = Some(silent_spec(44_100));

            load_medium(&mut engine);

            assert_eq!(speaker.devices_tried(), tried);
            assert_eq!(engine.current_output, Some(silent_spec(48_000)));
            assert_eq!(
                speaker.tried().last(),
                Some(&silent_spec(48_000)),
                "re-opened silent"
            );
        }

        #[test]
        fn a_gapless_pair_switches_at_the_exact_sample_while_silent_and_then_finishes() {
            let speaker = FakeSpeaker::broken();
            let mut engine = engine_on(&speaker);
            block_on(engine.load_track(&fixture("short.flac"), None)).expect("load");
            engine.play().expect("play");
            let second = engine
                .preload_track(&fixture("short.flac"))
                .expect("preload");
            assert!(
                matches!(
                    engine.preload,
                    Some(Preload {
                        slot: PreloadSlot::Registered,
                        ..
                    })
                ),
                "at the silent output's rate, so registered"
            );

            engine.pull_until_for_test("the second track", |s| s.audible == Some(second));
            engine.pull_until_for_test("the end", |s| s.finished);

            assert!(engine.status().silent);
        }

        #[test]
        fn unmuting_while_silent_tries_the_device_and_unmutes_where_it_works() {
            let speaker = FakeSpeaker::broken();
            let mut engine = playing_with_a_speaker_listed(&speaker);
            advance_to(&mut engine, 500);
            let before = position(&engine);
            speaker.set_broken(false);

            engine.set_muted(false).expect("unmute");

            let status = engine.status();
            assert!(!status.silent && !status.muted);
            assert_eq!(engine.current_output, Some(spec(None, 48_000)));
            assert!(!engine.is_paused());
            assert!(position(&engine).abs_diff(before) <= 200);
        }

        #[test]
        fn unmuting_while_the_device_still_fails_falls_back_and_mutes_again() {
            let tmp = tempfile::tempdir().expect("tempdir");
            let path = tmp.path().join("audio_config.json");
            let speaker = FakeSpeaker::broken();
            let mut engine = PlaybackEngine::new_headless(path.clone()).expect("engine");
            engine.opener = speaker.opener();
            engine.lookup =
                FakePipewire::up_with(Some(sink("dac", SinkRates::discrete(&[48_000])))).lookup();
            load_medium(&mut engine);
            engine.play().expect("play");
            let tried = speaker.devices_tried();

            let config = engine.set_muted(false).expect("unmute answers Ok");

            assert_eq!(speaker.devices_tried(), tried + 1, "the device was tried");
            assert!(config.muted, "and the node is muted again");
            let status = engine.status();
            assert!(status.silent && status.muted);
            assert!(load_audio_config(&path).expect("load").muted);
            assert!(!engine.is_paused());
        }

        #[test]
        fn choosing_a_speaker_while_silent_tries_it_and_keeps_the_mute() {
            let pw = FakePipewire::up_with(Some(sink("dac", SinkRates::discrete(&[48_000]))));
            let speaker = FakeSpeaker::broken();
            let mut engine = playing(&speaker);
            engine.lookup = pw.lookup();
            speaker.set_broken(false);

            engine.set_output("dac".to_string()).expect("set output");

            let status = engine.status();
            assert!(!status.silent, "the speaker is back");
            assert!(status.muted, "the mute stays as it was");
            assert_eq!(
                engine.current_output,
                Some(spec(Some("dac"), 48_000)),
                "on the chosen device"
            );
        }

        #[test]
        fn choosing_a_speaker_that_fails_goes_silent_and_muted() {
            let pw = FakePipewire::up_with(Some(sink("dac", SinkRates::discrete(&[48_000]))));
            let speaker = FakeSpeaker::default();
            let mut engine = playing(&speaker);
            engine.lookup = pw.lookup();
            speaker.set_broken(true);

            engine.set_output("dac".to_string()).expect("set output");

            let status = engine.status();
            assert!(status.silent && status.muted);
            assert_eq!(engine.get_output().device_name.as_deref(), Some("dac"));
        }

        #[test]
        fn a_user_mute_on_a_working_device_is_not_silent() {
            let speaker = FakeSpeaker::default();
            let mut engine = playing(&speaker);
            let tried = speaker.tried().len();

            engine.set_muted(true).expect("mute");
            engine.set_muted(true).expect("mute again");
            engine.set_muted(false).expect("unmute");

            assert!(!engine.status().silent);
            assert_eq!(speaker.tried().len(), tried, "no output was re-created");
        }

        #[test]
        fn muting_while_silent_changes_nothing() {
            let speaker = FakeSpeaker::broken();
            let mut engine = playing(&speaker);
            let tried = speaker.tried().len();

            engine.set_muted(true).expect("mute");

            assert!(engine.status().silent && engine.status().muted);
            assert_eq!(speaker.tried().len(), tried);
        }

        #[test]
        fn after_a_restart_the_persisted_mute_plays_muted_on_the_device() {
            let tmp = tempfile::tempdir().expect("tempdir");
            let path = tmp.path().join("audio_config.json");
            {
                let speaker = FakeSpeaker::broken();
                let mut engine = PlaybackEngine::new_headless(path.clone()).expect("engine");
                engine.opener = speaker.opener();
                load_medium(&mut engine);
            }
            let speaker = FakeSpeaker::default();
            let mut engine = PlaybackEngine::new_headless(path).expect("restarted engine");
            engine.opener = speaker.opener();

            load_medium(&mut engine);

            let status = engine.status();
            assert!(!status.silent, "the device is tried first on a restart");
            assert!(status.muted, "and plays muted");
            assert_eq!(engine.current_output, Some(spec(None, 48_000)));
        }

        /// A playing engine whose audible track now points at a file that is
        /// gone, so the next replay (which reopens from the entry's path)
        /// cannot reopen it.
        fn engine_whose_file_vanishes(speaker: &FakeSpeaker) -> PlaybackEngine {
            let mut engine = playing(speaker);
            let id = engine.audible_track_id().expect("a loaded track");
            engine.tracks.get_mut(&id).expect("its entry").path =
                PathBuf::from("/nonexistent/gone.flac");
            engine
        }

        #[test]
        fn a_failed_replay_after_a_stall_leaves_no_output_running() {
            let speaker = FakeSpeaker::default();
            let mut engine = engine_whose_file_vanishes(&speaker);

            let result = stall(&mut engine);

            assert!(result.is_err(), "{result:?}");
            assert!(engine.silent, "the flags say silent");
            assert_eq!(engine.current_output, None, "so no device output is left");
            assert!(engine.audio_output.is_none());
        }

        #[test]
        fn a_failed_replay_after_unmuting_leaves_no_output_running() {
            let speaker = FakeSpeaker::broken();
            let mut engine = engine_whose_file_vanishes(&speaker);
            engine.lookup =
                FakePipewire::up_with(Some(sink("dac", SinkRates::discrete(&[48_000])))).lookup();
            assert!(engine.status().silent);

            let result = engine.set_muted(false);

            assert!(result.is_err(), "{result:?}");
            assert!(!engine.silent, "the flags say device");
            assert_eq!(engine.current_output, None, "so no silent output is left");
            assert!(engine.audio_output.is_none());
        }

        #[test]
        fn nothing_loaded_when_unmuting_just_forgets_the_silence() {
            let speaker = FakeSpeaker::broken();
            let mut engine = engine_on(&speaker);
            load_medium(&mut engine);
            engine.unload_track().expect("unload");
            assert!(engine.status().silent);
            speaker.set_broken(false);
            engine.lookup =
                FakePipewire::up_with(Some(sink("dac", SinkRates::discrete(&[48_000])))).lookup();

            engine.set_muted(false).expect("unmute");

            assert!(!engine.status().silent && !engine.is_muted());
            assert_eq!(engine.current_output, None, "the next load opens it");
        }

        /// Why the speaker cannot be found.
        #[derive(Clone, Copy)]
        enum Missing {
            /// PipeWire answers, and does not list the sink.
            NotListed,
            /// PipeWire cannot be asked.
            Unreachable,
        }

        /// A node whose speaker is switched off: the device does not open and
        /// PipeWire does not list it (or cannot be asked).
        fn silent_without_a_speaker(path: PathBuf, missing: Missing) -> PlaybackEngine {
            let speaker = FakeSpeaker::broken();
            let mut engine = PlaybackEngine::new_headless(path).expect("engine");
            engine.opener = speaker.opener();
            load_medium(&mut engine);
            engine.play().expect("play");
            assert!(engine.status().silent);
            engine.lookup = match missing {
                Missing::NotListed => FakePipewire::up_with(None).lookup(),
                Missing::Unreachable => FakePipewire::default().lookup(),
            };
            engine
        }

        fn unmuting_is_refused_and_nothing_flashes_unmuted(missing: Missing) {
            let tmp = tempfile::tempdir().expect("tempdir");
            let path = tmp.path().join("audio_config.json");
            let mut engine = silent_without_a_speaker(path.clone(), missing);
            let tried = engine.current_output.clone();

            let result = engine.set_muted(false);

            assert!(
                matches!(result, Err(PlaybackError::NoSpeaker)),
                "{result:?}"
            );
            let status = engine.status();
            assert!(status.silent && status.muted);
            assert!(engine.is_muted() && engine.get_output().muted);
            assert!(load_audio_config(&path).expect("load").muted, "persisted");
            assert_eq!(engine.current_output, tried, "no output was re-created");
            assert!(!engine.is_paused());
        }

        fn choosing_is_refused_and_the_node_stays_silent_and_muted(missing: Missing) {
            let tmp = tempfile::tempdir().expect("tempdir");
            let path = tmp.path().join("audio_config.json");
            let mut engine = silent_without_a_speaker(path.clone(), missing);

            let result = engine.set_output("dac".to_string());

            assert!(
                matches!(result, Err(PlaybackError::NoSpeaker)),
                "{result:?}"
            );
            let status = engine.status();
            assert!(status.silent && status.muted);
            assert_eq!(
                load_audio_config(&path).expect("load").device_name,
                None,
                "the missing speaker is not saved"
            );
        }

        #[test]
        fn unmuting_while_the_sink_is_not_listed_is_refused() {
            unmuting_is_refused_and_nothing_flashes_unmuted(Missing::NotListed);
        }

        #[test]
        fn unmuting_while_pipewire_is_unreachable_is_refused() {
            unmuting_is_refused_and_nothing_flashes_unmuted(Missing::Unreachable);
        }

        #[test]
        fn choosing_a_sink_that_is_not_listed_while_silent_is_refused() {
            choosing_is_refused_and_the_node_stays_silent_and_muted(Missing::NotListed);
        }

        #[test]
        fn choosing_a_sink_while_pipewire_is_unreachable_is_refused() {
            choosing_is_refused_and_the_node_stays_silent_and_muted(Missing::Unreachable);
        }

        #[test]
        fn unmuting_a_node_that_is_not_silent_never_asks_pipewire() {
            let pw = FakePipewire::up_with(None);
            let speaker = FakeSpeaker::default();
            let mut engine = playing(&speaker);
            engine.lookup = pw.lookup();
            engine.set_muted(true).expect("mute");

            engine.set_muted(false).expect("unmute");

            assert!(!engine.status().silent && !engine.is_muted());
            assert!(pw.asked().is_empty(), "{:?}", pw.asked());
        }
    }

    #[test]
    fn status_without_track_is_empty() {
        let engine = headless_engine();
        let st = engine.status();
        assert_eq!(st.audible, None);
        assert_eq!(st.next, None);
        assert!(!st.finished);
        assert_eq!(st.position_ms, None);
        assert_eq!(st.duration_ms, None);
        assert!(st.paused);
    }

    /// The reuse path (cut to a preloaded track): after DetachCurrent is acked
    /// and the ring flushed, only the promoted track's samples reach the ring.
    #[test]
    fn detach_flush_promote_delivers_only_the_promoted_tracks_samples() {
        let (mixer_producer, mut mixer_output) = HeapRb::<f32>::new(4096).split();
        let mut mixer = mixer::Mixer::new(mixer_producer);
        let (cmd_tx, cmd_rx) = mpsc::channel::<MixerCommand>();
        let mut scratch = vec![0.0f32; MIX_BLOCK_SAMPLES];

        // A has plenty of audio (1.0); B (0.5) is registered as next.
        let (mut a_producer, a_consumer) = HeapRb::<f32>::new(8192).split();
        for _ in 0..2048 {
            a_producer.push(1.0).ok();
        }
        cmd_tx
            .send(MixerCommand::RegisterTrack {
                slot: Slot {
                    id: 1,
                    consumer: a_consumer,
                    input_complete: Arc::new(AtomicBool::new(false)),
                    click: None,
                },
            })
            .unwrap();
        cmd_tx
            .send(MixerCommand::RegisterNext {
                slot: filled_slot(2, 300, true),
            })
            .unwrap();
        // A's audio reaches the ring.
        mix_step(&mut mixer, &mut scratch, &cmd_rx);
        assert_eq!(mixer_output.len(), 2048);

        let (detach_tx, detach_rx) = mpsc::sync_channel::<bool>(1);
        cmd_tx
            .send(MixerCommand::DetachCurrent {
                keep: 2,
                done: detach_tx,
            })
            .unwrap();
        mix_step(&mut mixer, &mut scratch, &cmd_rx);
        assert!(detach_rx.try_recv().expect("the detach is acknowledged"));

        // The output flush: discard everything A produced.
        let mut sink = vec![0.0f32; 4096];
        mixer_output.pop_slice(&mut sink);
        mix_step(&mut mixer, &mut scratch, &cmd_rx);
        assert_eq!(
            mixer_output.len(),
            0,
            "nothing flows between detach and promote"
        );

        let (promote_tx, promote_rx) = mpsc::sync_channel::<Option<u64>>(1);
        cmd_tx
            .send(MixerCommand::PromoteNext {
                id: 2,
                done: promote_tx,
            })
            .unwrap();
        mix_step(&mut mixer, &mut scratch, &cmd_rx);
        let start = promote_rx
            .try_recv()
            .unwrap()
            .expect("B is the pending next");
        assert!(start > 0, "A's samples were produced before the cut");

        mix_step(&mut mixer, &mut scratch, &cmd_rx);
        let got = {
            let mut v = vec![0.0f32; mixer_output.len()];
            let n = mixer_output.pop_slice(&mut v);
            v.truncate(n);
            v
        };

        assert_eq!(got.len(), 300);
        assert!(
            got.iter().all(|s| *s == 0.5),
            "only B's samples (0.5) reach the ring"
        );
    }

    /// A source rate the sink supports is the stream rate, however high.
    #[test]
    fn open_track_plans_the_source_rate_when_the_sink_supports_it() {
        let sink = SinkRates::range(44_100, 768_000);
        let opened = open_track(&fixture("short.flac"), &sink, None, Drive::Manual).expect("open");
        assert_eq!(opened.plan.rate, hz(48_000));
        assert_eq!(opened.plan.conversion, Conversion::BitPerfect);
    }

    /// With a full mixer ring (the old blocking-push scenario), an acked
    /// ClearTrack followed by a drain leaves the ring empty: the mixer holds
    /// no already-popped samples that could land after the flush.
    #[test]
    fn full_ring_then_acked_clear_leaks_nothing() {
        use ringbuf::HeapRb;

        let (mixer_producer, mut mixer_output) = HeapRb::<f32>::new(256).split();
        let mut mixer = mixer::Mixer::new(mixer_producer);
        let (cmd_tx, cmd_rx) = mpsc::channel::<MixerCommand>();
        let mut scratch = vec![0.0f32; MIX_BLOCK_SAMPLES];

        let (mut track_producer, track_consumer) = HeapRb::<f32>::new(4096).split();
        for _ in 0..2048 {
            track_producer.push(1.0f32).ok();
        }
        cmd_tx
            .send(MixerCommand::RegisterTrack {
                slot: Slot {
                    id: 1,
                    consumer: track_consumer,
                    input_complete: Arc::new(AtomicBool::new(false)),
                    click: None,
                },
            })
            .unwrap();
        // The output ring fills up.
        mix_step(&mut mixer, &mut scratch, &cmd_rx);
        assert_eq!(mixer_output.len(), 256);

        let (done_tx, done_rx) = mpsc::sync_channel::<()>(1);
        cmd_tx
            .send(MixerCommand::ClearTrack { done: done_tx })
            .unwrap();
        mix_step(&mut mixer, &mut scratch, &cmd_rx);
        done_rx.try_recv().expect("the clear is acknowledged");

        // "Flush": discard everything in the ring.
        let mut drain = vec![0.0f32; 256];
        mixer_output.pop_slice(&mut drain);
        mix_step(&mut mixer, &mut scratch, &cmd_rx);
        let leaked = mixer_output.len();

        assert_eq!(leaked, 0, "no samples may reach the ring after the ack");
    }

    /// After ClearTrack, the mixer stops producing samples. We register a track
    /// with data, step the mixer, send ClearTrack, step again, and check the
    /// mixer output ring stays empty once drained.
    #[test]
    fn clear_track_command_stops_the_mixer_producing_samples() {
        use ringbuf::HeapRb;

        // The engine's real mix step, run on this thread so we can inspect the
        // mixer output consumer directly.
        let mixer_rb = HeapRb::<f32>::new(262_144);
        let (mixer_producer, mut mixer_output) = mixer_rb.split();
        let mut mixer = mixer::Mixer::new(mixer_producer);
        let mut scratch = vec![0.0f32; MIX_BLOCK_SAMPLES];

        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<MixerCommand>();

        // Push samples into a track ring buffer and register it
        let track_rb = HeapRb::<f32>::new(131_072);
        let (mut track_producer, track_consumer) = track_rb.split();
        for _ in 0..1024 {
            track_producer.push(1.0f32).ok();
        }
        cmd_tx
            .send(MixerCommand::RegisterTrack {
                slot: Slot {
                    id: 1,
                    consumer: track_consumer,
                    input_complete: Arc::new(AtomicBool::new(false)),
                    click: None,
                },
            })
            .unwrap();

        // The mixer starts consuming
        mix_step(&mut mixer, &mut scratch, &cmd_rx);
        assert_eq!(mixer_output.len(), 1024);

        // Now send ClearTrack and drain any samples that already landed
        let (done_tx, done_rx) = mpsc::sync_channel::<()>(1);
        cmd_tx
            .send(MixerCommand::ClearTrack { done: done_tx })
            .unwrap();
        mix_step(&mut mixer, &mut scratch, &cmd_rx);
        done_rx
            .try_recv()
            .expect("the mixer must acknowledge ClearTrack");

        let before_len = mixer_output.len();
        // After the ack nothing more may arrive: drain, then the ring stays empty.
        let mut drain = vec![0.0f32; 262_144];
        mixer_output.pop_slice(&mut drain);

        // Another round: the mixer must not produce any more samples
        mix_step(&mut mixer, &mut scratch, &cmd_rx);

        let after_len = mixer_output.len();

        assert_eq!(
            after_len, 0,
            "after ClearTrack, the mixer must produce 0 new samples (had {} before drain)",
            before_len
        );
    }

    /// Mute (ADR-064): the output keeps consuming at its pace and renders
    /// zeros. Pulls go through the output's render, as on a speaker.
    mod mute {
        use super::*;

        fn heard(engine: &mut PlaybackEngine) -> Vec<f32> {
            engine.pull_samples_for_test(PULL_BLOCK_SAMPLES)
        }

        fn silent(samples: &[f32]) -> bool {
            !samples.is_empty() && samples.iter().all(|s| s.to_bits() == 0)
        }

        fn audible(samples: &[f32]) -> bool {
            samples.iter().any(|s| *s != 0.0)
        }

        /// Pull until the fixture's tone is under way (it may start quiet).
        fn until_audible(engine: &mut PlaybackEngine) {
            for _ in 0..PULL_LIMIT {
                if audible(&heard(engine)) {
                    return;
                }
            }
            panic!("never heard anything");
        }

        #[test]
        fn a_muted_engine_renders_zeros_while_the_position_advances() {
            let mut engine = headless_engine_playing_medium();
            until_audible(&mut engine);
            engine.set_muted(true).expect("mute");
            let before = engine.status().position_ms.expect("a position");

            for _ in 0..50 {
                assert!(silent(&heard(&mut engine)), "muted output is zeros");
            }

            let after = engine.status().position_ms.expect("a position");
            assert!(after > before + 500, "{before} ms then {after} ms");
            assert!(engine.status().muted);
            assert!(!engine.status().paused, "muting is not pausing");
        }

        #[test]
        fn unmuting_brings_the_music_back() {
            let mut engine = headless_engine_playing_medium();
            engine.set_muted(true).expect("mute");
            assert!(silent(&heard(&mut engine)));
            engine.set_muted(false).expect("unmute");
            until_audible(&mut engine);
            assert!(!engine.status().muted);
        }

        #[test]
        fn mute_holds_across_a_new_track_and_a_seek() {
            let mut engine = headless_engine_playing_medium();
            engine.set_muted(true).expect("mute");
            block_on(engine.load_track(&fixture("short.flac"), None)).expect("load");
            engine.play().expect("play");
            assert!(silent(&heard(&mut engine)));
            engine.seek_ms(PositionMs::new(2_000)).expect("seek");
            engine.play().expect("play");
            assert!(silent(&heard(&mut engine)));
            assert!(engine.is_muted());
        }

        #[test]
        fn mute_holds_across_a_gapless_switch() {
            let mut engine = headless_engine();
            block_on(engine.load_track(&fixture("short.flac"), None)).expect("load");
            engine.play().expect("play");
            let next = engine
                .preload_track(&fixture("medium.flac"))
                .expect("preload");
            engine.set_muted(true).expect("mute");

            for _ in 0..PULL_LIMIT {
                assert!(
                    heard(&mut engine).iter().all(|s| s.to_bits() == 0),
                    "nothing is heard while muted"
                );
                if engine.status().audible == Some(next) {
                    break;
                }
            }
            assert_eq!(engine.status().audible, Some(next), "switched gaplessly");
            assert!(silent(&heard(&mut engine)));
        }

        #[test]
        fn switching_output_keeps_the_mute() {
            let mut engine = headless_engine_playing_medium();
            engine.set_muted(true).expect("mute");
            engine
                .apply_output_for_test("dac".to_string(), SinkRates::discrete(&[96_000]))
                .expect("switch output");
            assert!(silent(&heard(&mut engine)));
            assert!(engine.get_output().muted);
        }

        #[test]
        fn set_output_saves_the_mute_with_the_device() {
            let tmp = tempfile::tempdir().expect("tempdir");
            let path = tmp.path().join("audio_config.json");
            let pw = FakePipewire::up_with(Some(sink("dac", SinkRates::discrete(&[48_000]))));
            let mut engine = PlaybackEngine::new_headless(path.clone()).expect("engine");
            engine.lookup = pw.lookup();
            engine.set_muted(true).expect("mute");

            engine.set_output("dac".to_string()).expect("set output");

            let saved = load_audio_config(&path).expect("load");
            assert!(saved.muted);
            assert_eq!(saved.device_name.as_deref(), Some("dac"));
        }

        #[test]
        fn a_muted_node_is_still_muted_after_a_restart() {
            let tmp = tempfile::tempdir().expect("tempdir");
            let path = tmp.path().join("audio_config.json");
            let mut engine = PlaybackEngine::new_headless(path.clone()).expect("engine");
            engine.set_muted(true).expect("mute");
            drop(engine);

            let mut restarted = PlaybackEngine::new_headless(path).expect("engine");
            assert!(restarted.is_muted());
            block_on(restarted.load_track(&fixture("medium.flac"), None)).expect("load");
            restarted.play().expect("play");
            assert!(
                silent(&heard(&mut restarted)),
                "the flag reached the output"
            );
        }

        #[test]
        fn a_fresh_engine_is_not_muted() {
            assert!(!headless_engine().is_muted());
            assert!(!headless_engine().status().muted);
        }
    }
}
