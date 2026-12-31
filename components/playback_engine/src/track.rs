use crate::error::PlaybackError;
use audio_decoder::Source;
use audio_resampler::Resampler;
#[cfg(test)]
use audio_types::{AudioSegment, DecodedSegment, SegmentIndex, SEGMENT_SIZE};

use std::collections::VecDeque;
use std::num::NonZeroU32;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc;

use std::sync::Arc;

use ringbuf::HeapProducer;
#[cfg(test)]
use ringbuf::HeapRb;

/// Playback state for a track.
///
/// Represented as `AtomicU8` so it can be shared safely across threads without a mutex.
/// Two booleans (`playing`, `finished`) would create 4 combinations of which only 3 are
/// valid — the enum makes illegal states unrepresentable.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackState {
    Stopped = 0,
    Playing = 1,
    /// All samples have been handed to the mixer (EOF reached and the track ring
    /// is empty). This does NOT mean the audio has been heard; audibility is
    /// checked separately against the output.
    Finished = 2,
}

impl TrackState {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Playing,
            2 => Self::Finished,
            _ => Self::Stopped,
        }
    }
}

pub struct Track {
    state: Arc<AtomicU8>,
    command_tx: mpsc::SyncSender<TrackCommand>,
    decoder: Decoder,
    stop: Arc<AtomicBool>,
    /// Total track duration in milliseconds (0 if unknown).
    duration_ms: u64,
    /// Set (Release) once EOF was reached and everything pending has been
    /// pushed into the track ring. Reset by seek.
    input_complete: Arc<AtomicBool>,
}

/// What runs a track's decoder.
enum Decoder {
    /// A decoder thread, joined on drop (`None` once joined, or before spawn).
    Thread(Option<std::thread::JoinHandle<()>>),
    /// No thread: the owner runs the decoder step by step (see `Track::new_manual`).
    #[cfg(any(test, feature = "test-support"))]
    Manual(std::sync::Mutex<Box<dyn FnMut() -> Step + Send>>),
}

/// Commands to the decoder thread. A track is never moved once it exists: a
/// seek makes a new track that starts at the position (see `Track::new`), so
/// nothing can reset its state behind the caller's back.
pub enum TrackCommand {
    Shutdown,
}

/// Threshold: decode ahead until we have this many resampled samples pending.
/// At 192 kHz stereo this is ~170 ms of audio.
const DECODE_AHEAD: usize = 65_536;

/// Waits between decoder iterations that had nothing to do.
const STOPPED_WAIT: std::time::Duration = std::time::Duration::from_millis(10);
const RING_WAIT: std::time::Duration = std::time::Duration::from_micros(500);
const FINISHED_WAIT: std::time::Duration = std::time::Duration::from_millis(50);

/// What the decoder thread does after one iteration of its loop.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Stop or shutdown was requested: leave the loop.
    Exit,
    /// Made progress: go round again at once.
    Continue,
    /// Nothing to do for now: wait this long, then go round again.
    Idle(std::time::Duration),
}

/// The decoder thread's state. The thread only calls [`step`](Self::step) and
/// sleeps as it says, so tests drive every arm by stepping, with no thread.
struct DecoderLoop<S: Source> {
    source: S,
    output: HeapProducer<f32>,
    command_rx: mpsc::Receiver<TrackCommand>,
    state: Arc<AtomicU8>,
    resampler: Option<Resampler>,
    stop: Arc<AtomicBool>,
    input_complete: Arc<AtomicBool>,
    /// Resampled samples waiting to be written to the ring buffer
    pending: VecDeque<f32>,
    eof: bool,
}

impl<S: Source> DecoderLoop<S> {
    fn run(&mut self) {
        self.run_with(std::thread::sleep);
    }

    /// Step until told to exit, calling `sleep` for each wait.
    fn run_with(&mut self, mut sleep: impl FnMut(std::time::Duration)) {
        loop {
            match self.step() {
                Step::Exit => return,
                Step::Continue => {}
                Step::Idle(wait) => sleep(wait),
            }
        }
    }

    fn step(&mut self) -> Step {
        // Check stop flag first — set by Drop before join
        if self.stop.load(Ordering::Acquire) {
            tracing::debug!("Decoder thread stopping (stop flag set)");
            return Step::Exit;
        }

        // Handle commands (shutdown) — checked every iteration
        if let Ok(TrackCommand::Shutdown) = self.command_rx.try_recv() {
            tracing::debug!("Decoder thread shutting down");
            return Step::Exit;
        }

        // Decode more audio when the pending buffer runs low
        if !self.eof && self.pending.len() < DECODE_AHEAD {
            self.decode_more();
        }

        match TrackState::from_u8(self.state.load(Ordering::Acquire)) {
            // Paused: keep decoding ahead for instant resume, but don't write
            TrackState::Stopped => Step::Idle(STOPPED_WAIT),
            TrackState::Playing if !self.pending.is_empty() => {
                // Write as much as the ring buffer will accept
                let (front, _) = self.pending.as_slices();
                let written = self.output.push_slice(front);
                self.pending.drain(..written);

                if written == 0 {
                    // Ring buffer full — yield so the mixer can consume
                    Step::Idle(RING_WAIT)
                } else {
                    Step::Continue
                }
            }
            TrackState::Playing if self.eof => {
                // Every sample is now in the ring: the mixer may switch to
                // the next track once it has drained this one.
                self.input_complete.store(true, Ordering::Release);
                if self.output.is_empty() {
                    // All samples handed to the mixer (ring consumed) — track is done
                    self.state
                        .store(TrackState::Finished as u8, Ordering::Release);
                    // The mixer's ring still holds ~3 s that are not yet audible;
                    // the audible end is reported by mdma-playback.
                    tracing::debug!("Decoder done: all samples handed to mixer");
                    Step::Idle(FINISHED_WAIT)
                } else {
                    // Ring still holds unconsumed samples — wait for the mixer.
                    // Loop top keeps honouring stop/seek/shutdown.
                    Step::Idle(RING_WAIT)
                }
            }
            TrackState::Playing => Step::Idle(RING_WAIT),
            // Nothing to do — wait for a seek command to reset or shutdown
            TrackState::Finished => Step::Idle(FINISHED_WAIT),
        }
    }

    fn decode_more(&mut self) {
        match self.source.decode_next_frame() {
            Ok(segments) if segments.is_empty() => {
                tracing::debug!("Decoder reached EOF");
                self.eof = true;
                // The resampler holds the last partial chunk and its filter's tail.
                if let Some(ref mut r) = self.resampler {
                    match r.flush() {
                        Ok(tail) => self.pending.extend(tail),
                        Err(e) => tracing::error!("Resampler error at the end of the track: {e}"),
                    }
                }
            }
            Ok(segments) => {
                for seg in segments {
                    let valid = &seg.segment.samples[..seg.valid_samples];
                    let samples = if let Some(ref mut r) = self.resampler {
                        match r.process(valid) {
                            Ok(s) => s,
                            Err(e) => {
                                tracing::error!("Resampler error: {e}");
                                continue;
                            }
                        }
                    } else {
                        valid.to_vec()
                    };
                    self.pending.extend(samples);
                }
            }
            Err(e) => {
                tracing::error!("Decode error: {e}");
            }
        }
    }
}

/// The resampler taking `source_rate` to `target_rate`, or none when they
/// match. Failing to make one is an error: samples must never reach a stream
/// at a rate other than the one it was opened with.
fn make_resampler(
    source_rate: NonZeroU32,
    target_rate: NonZeroU32,
    channels: usize,
) -> Result<Option<Resampler>, PlaybackError> {
    if source_rate == target_rate {
        tracing::info!(
            "Source rate matches target ({}Hz), no resampling needed",
            source_rate
        );
        return Ok(None);
    }
    let resampler = Resampler::new(source_rate, target_rate, channels)?;
    tracing::info!(
        "Resampling {}Hz → {}Hz ({}ch)",
        source_rate,
        target_rate,
        channels
    );
    Ok(Some(resampler))
}

impl Track {
    pub fn new<S: Source + Send + Sync + 'static>(
        source: S,
        output_producer: HeapProducer<f32>,
        source_rate: NonZeroU32,
        target_rate: NonZeroU32,
    ) -> Result<Self, PlaybackError> {
        let (mut track, mut decoder) =
            Self::assemble(source, output_producer, source_rate, target_rate)?;
        track.decoder = Decoder::Thread(Some(std::thread::spawn(move || decoder.run())));
        Ok(track)
    }

    /// A track with no decoder thread: its decoder moves only when
    /// [`pump`](Self::pump) is called, so a test decides exactly when decoding
    /// happens. Otherwise it behaves like [`Track::new`].
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn new_manual<S: Source + Send + Sync + 'static>(
        source: S,
        output_producer: HeapProducer<f32>,
        source_rate: NonZeroU32,
        target_rate: NonZeroU32,
    ) -> Result<Self, PlaybackError> {
        let (mut track, mut decoder) =
            Self::assemble(source, output_producer, source_rate, target_rate)?;
        track.decoder = Decoder::Manual(std::sync::Mutex::new(Box::new(move || decoder.step())));
        Ok(track)
    }

    /// Run a manual track's decoder until it has nothing to do. Answers whether
    /// anything changed: samples were written, or the track's state or
    /// completion flag moved. A threaded track answers `false`.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn pump(&self) -> bool {
        let Decoder::Manual(step) = &self.decoder else {
            return false;
        };
        let before = (
            self.state.load(Ordering::Acquire),
            self.input_complete.load(Ordering::Acquire),
        );
        let mut step = step.lock().unwrap();
        let mut wrote = false;
        while step() == Step::Continue {
            wrote = true;
        }
        let after = (
            self.state.load(Ordering::Acquire),
            self.input_complete.load(Ordering::Acquire),
        );
        wrote || before != after
    }

    fn assemble<S: Source + Send + Sync + 'static>(
        source: S,
        output_producer: HeapProducer<f32>,
        source_rate: NonZeroU32,
        target_rate: NonZeroU32,
    ) -> Result<(Self, DecoderLoop<S>), PlaybackError> {
        let channels = source.audio_channels() as usize;
        let resampler = make_resampler(source_rate, target_rate, channels)?;
        let state = Arc::new(AtomicU8::new(TrackState::Stopped as u8));
        let stop = Arc::new(AtomicBool::new(false));
        let duration_ms = source.duration_ms().unwrap_or(0);

        let (command_tx, command_rx) = mpsc::sync_channel(32);

        let state_clone = state.clone();
        let stop_clone = stop.clone();
        let input_complete = Arc::new(AtomicBool::new(false));
        let input_complete_clone = input_complete.clone();
        let decoder = DecoderLoop {
            source,
            output: output_producer,
            command_rx,
            state: state_clone,
            resampler,
            stop: stop_clone,
            input_complete: input_complete_clone,
            pending: VecDeque::new(),
            eof: false,
        };

        let track = Self {
            state,
            command_tx,
            decoder: Decoder::Thread(None),
            stop,
            duration_ms,
            input_complete,
        };
        Ok((track, decoder))
    }

    pub fn play(&mut self) {
        self.state
            .store(TrackState::Playing as u8, Ordering::Release);
        tracing::debug!("Track set to playing state");
    }

    pub fn stop(&mut self) {
        self.state
            .store(TrackState::Stopped as u8, Ordering::Release);
    }

    pub fn is_playing(&self) -> bool {
        TrackState::from_u8(self.state.load(Ordering::Acquire)) == TrackState::Playing
    }

    /// True once all samples have been handed to the mixer (EOF and track ring
    /// empty). Not "audible": output latency is checked separately.
    pub fn is_finished(&self) -> bool {
        TrackState::from_u8(self.state.load(Ordering::Acquire)) == TrackState::Finished
    }

    /// Shared flag: true once EOF was reached and every sample has been pushed
    /// into the track ring (set Release; reset by seek).
    pub fn input_complete(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.input_complete)
    }

    /// Total track duration in milliseconds (0 if unknown).
    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }
}

impl Drop for Track {
    fn drop(&mut self) {
        // 1. Set stop flag so the loop exits even if the command channel is full
        self.stop.store(true, Ordering::Release);

        // 2. Best-effort shutdown command — ignore channel-full errors
        let _ = self.command_tx.try_send(TrackCommand::Shutdown);

        // 3. Join the decoder thread — deterministic shutdown
        match &mut self.decoder {
            Decoder::Thread(handle) => {
                if let Some(handle) = handle.take() {
                    handle.join().ok();
                }
            }
            #[cfg(any(test, feature = "test-support"))]
            Decoder::Manual(_) => {}
        }

        tracing::debug!("Track dropped: decoder stopped and joined");
    }
}

#[cfg(test)]
#[allow(dead_code)]
pub struct TestSource {
    position: AtomicUsize, // Track which frame we're on
    samples: Vec<Vec<DecodedSegment>>,
    current_sample_position: AtomicUsize, // Track current sample position
}

#[cfg(test)]
#[allow(dead_code)]
impl TestSource {
    pub fn new_from_samples(samples: Vec<f32>) -> Self {
        let segments = Self::create_segments_from_samples(samples);
        Self {
            position: AtomicUsize::new(0),
            samples: vec![segments], // Wrap in vector to simulate frames
            current_sample_position: AtomicUsize::new(0), // Initialize to 0
        }
    }

    // Create decoded segments from a flat vector of samples
    fn create_segments_from_samples(samples: Vec<f32>) -> Vec<DecodedSegment> {
        let mut segments = Vec::new();
        let mut start_pos = 0;

        // Process complete segments (of SEGMENT_SIZE)
        for chunk_idx in 0..(samples.len() / SEGMENT_SIZE) {
            let segment_index = SegmentIndex::from_sample_position(start_pos);

            // Create segment data
            let mut segment_samples = [0.0; SEGMENT_SIZE];
            let start = chunk_idx * SEGMENT_SIZE;
            let end = start + SEGMENT_SIZE;

            segment_samples.copy_from_slice(&samples[start..end]);

            // Add segment
            segments.push(DecodedSegment {
                index: segment_index,
                segment: AudioSegment {
                    samples: segment_samples,
                },
                valid_samples: SEGMENT_SIZE,
            });

            start_pos += SEGMENT_SIZE;
        }

        // Handle any remaining samples (partial segment)
        let remaining = samples.len() % SEGMENT_SIZE;
        if remaining > 0 {
            let segment_index = SegmentIndex::from_sample_position(start_pos);

            // Create segment data
            let mut segment_samples = [0.0; SEGMENT_SIZE];
            let start = samples.len() - remaining;

            // Copy remaining samples and leave the rest as zeros
            segment_samples[..remaining].copy_from_slice(&samples[start..]);

            // Add segment
            segments.push(DecodedSegment {
                index: segment_index,
                segment: AudioSegment {
                    samples: segment_samples,
                },
                valid_samples: remaining,
            });
        }

        segments
    }
    fn adjust_segment_indices(&self, segments: Vec<DecodedSegment>) -> Vec<DecodedSegment> {
        let seek_pos = self.current_sample_position.load(Ordering::Relaxed);
        if seek_pos == 0 {
            return segments; // No adjustment needed
        }

        // Create base segment index from seek position
        let base_index = SegmentIndex::from_sample_position(seek_pos);

        // Adjust each segment's index
        segments
            .into_iter()
            .enumerate()
            .map(|(i, mut segment)| {
                segment.index = SegmentIndex(base_index.0 + i);
                segment
            })
            .collect()
    }
    // Convenience method to generate various test patterns
    pub fn new_with_pattern(pattern: &str, seconds: f32) -> Self {
        let sample_rate = 48000;
        let channels = 2;
        let total_samples = (seconds * sample_rate as f32 * channels as f32) as usize;

        let samples = match pattern {
            "sine" => {
                // Generate sine wave at 440Hz
                let mut data = Vec::with_capacity(total_samples);
                let frequency = 440.0;

                for i in 0..total_samples {
                    let t = i as f32 / (sample_rate as f32 * channels as f32);
                    let sample = (2.0 * std::f32::consts::PI * frequency * t).sin() * 0.5;
                    data.push(sample);
                }
                data
            }
            "ascending" => {
                // Generate ascending ramp from -0.9 to 0.9
                let mut data = Vec::with_capacity(total_samples);
                for i in 0..total_samples {
                    let sample = -0.9 + (1.8 * i as f32 / total_samples as f32);
                    data.push(sample);
                }
                data
            }
            "alternating" => {
                // Generate alternating pattern (high, zero, low)
                let mut data = Vec::with_capacity(total_samples);
                for i in 0..total_samples {
                    let sample = match i % 3 {
                        0 => 0.9,
                        1 => 0.0,
                        _ => -0.9,
                    };
                    data.push(sample);
                }
                data
            }
            "silence" => {
                // All zeros
                vec![0.0; total_samples]
            }
            "impulses" => {
                // Periodic impulses
                let mut data = Vec::with_capacity(total_samples);
                for i in 0..total_samples {
                    let sample = if i % 100 == 0 { 0.9 } else { 0.0 };
                    data.push(sample);
                }
                data
            }
            _ => {
                // Default to silence if pattern unknown
                vec![0.0; total_samples]
            }
        };

        Self::new_from_samples(samples)
    }
}

#[cfg(test)]
impl Source for TestSource {
    fn decode_next_frame(&self) -> Result<Vec<DecodedSegment>, audio_decoder::DecoderError> {
        // Get current position
        let pos = self.position.load(Ordering::Relaxed);

        // Check if we have any more frames
        if pos >= self.samples.len() {
            return Ok(Vec::new()); // EOF
        }

        // Get the current frame's segments
        let segments = self.samples[pos].clone();

        // Calculate how many samples this represents
        let sample_count: usize = segments.iter().map(|s| s.segment.samples.len()).sum();

        // Adjust segment indices based on seek position
        let adjusted_segments = self.adjust_segment_indices(segments);

        // Move to next frame
        self.position.store(pos + 1, Ordering::Relaxed);

        // Update current sample position
        let current_pos = self.current_sample_position.load(Ordering::Relaxed);
        self.current_sample_position
            .store(current_pos + sample_count, Ordering::Relaxed);

        Ok(adjusted_segments)
    }

    fn seek(&self, position: usize) -> Result<(), audio_decoder::DecoderError> {
        // Store the target sample position
        self.current_sample_position
            .store(position, Ordering::Relaxed);

        // Reset frame position to beginning
        self.position.store(0, Ordering::Relaxed);

        Ok(())
    }

    fn sample_rate(&self) -> u32 {
        48000
    }

    fn audio_channels(&self) -> u16 {
        2
    }

    fn current_position(&self) -> usize {
        self.current_sample_position.load(Ordering::Relaxed)
    }

    fn duration_ms(&self) -> Option<u64> {
        // TestSource duration is not meaningful; return None
        None
    }
}

#[cfg(test)]
impl Track {
    pub(crate) fn new_test() -> Result<Self, PlaybackError> {
        // Generate 1 second of 440Hz test tone
        let sample_rate = 48000;
        let frequency = 440.0; // A4 note
        let mut samples = Vec::with_capacity(sample_rate);

        for i in 0..sample_rate {
            let t = i as f32 / sample_rate as f32;
            let sample = (2.0 * std::f32::consts::PI * frequency * t).sin() * 0.1;
            samples.push(sample);
        }
        let buffer = HeapRb::new(1024 * 8);
        let (prod, _cons) = buffer.split();
        // Tests use same source and target rate to skip resampling
        let rate = test_rate(48_000);
        Self::new_manual(TestSource::new_from_samples(samples), prod, rate, rate)
    }
}

#[cfg(test)]
fn test_rate(hz: u32) -> NonZeroU32 {
    NonZeroU32::new(hz).expect("a non-zero test rate")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ringbuf::HeapRb;

    /// Verify that Track::new does not require a tokio runtime.
    /// The decoder must run on a dedicated std::thread, not a tokio task.
    #[test]
    fn track_new_does_not_require_tokio_runtime() {
        let sample_rate = 48_000u32;
        let samples: Vec<f32> = (0..sample_rate as usize)
            .map(|i| (i as f32 / sample_rate as f32).sin() * 0.1)
            .collect();
        let source = TestSource::new_from_samples(samples);
        let buffer = HeapRb::new(1024 * 8);
        let (prod, _cons) = buffer.split();
        // This must compile and succeed without a tokio runtime on the current thread
        let rate = test_rate(sample_rate);
        let _track = Track::new(source, prod, rate, rate)
            .expect("Track::new should succeed without tokio runtime");
    }

    /// Verify that dropping a Track joins the decoder thread deterministically.
    #[test]
    fn track_drop_joins_decoder_thread() {
        let sample_rate = 48_000u32;
        let samples: Vec<f32> = vec![0.0f32; 1024];
        let source = TestSource::new_from_samples(samples);
        let buffer = HeapRb::new(1024 * 8);
        let (prod, _cons) = buffer.split();
        let rate = test_rate(sample_rate);
        let track = Track::new(source, prod, rate, rate).expect("Track::new should succeed");
        // Dropping the track should not panic or deadlock
        drop(track);
    }

    // --- the decoder loop, stepped on the test thread: no thread, no timing ---

    use audio_decoder::DecoderError;
    use std::collections::VecDeque as Script;
    use std::sync::Mutex;

    /// A source that answers from a script, then reports EOF. When the script
    /// runs out it also raises `stop_at_eof`, if given, so `run` can be driven
    /// to its end on the test thread.
    struct ScriptedSource {
        script: Mutex<Script<Result<Vec<DecodedSegment>, DecoderError>>>,
        stop_at_eof: Option<Arc<AtomicBool>>,
    }

    impl ScriptedSource {
        fn new(script: Vec<Result<Vec<DecodedSegment>, DecoderError>>) -> Self {
            Self {
                script: Mutex::new(script.into()),
                stop_at_eof: None,
            }
        }

        fn samples(count: usize) -> Result<Vec<DecodedSegment>, DecoderError> {
            Ok(TestSource::create_segments_from_samples(vec![0.25; count]))
        }
    }

    impl Source for ScriptedSource {
        fn decode_next_frame(&self) -> Result<Vec<DecodedSegment>, DecoderError> {
            match self.script.lock().unwrap().pop_front() {
                Some(next) => next,
                None => {
                    if let Some(stop) = &self.stop_at_eof {
                        stop.store(true, Ordering::Release);
                    }
                    Ok(Vec::new())
                }
            }
        }
        fn seek(&self, _position: usize) -> Result<(), DecoderError> {
            Ok(())
        }
        fn sample_rate(&self) -> u32 {
            48_000
        }
        fn audio_channels(&self) -> u16 {
            2
        }
        fn current_position(&self) -> usize {
            0
        }
        fn duration_ms(&self) -> Option<u64> {
            None
        }
    }

    struct Rig<S: Source> {
        decoder: DecoderLoop<S>,
        consumer: ringbuf::HeapConsumer<f32>,
        command_tx: mpsc::SyncSender<TrackCommand>,
    }

    impl<S: Source> Rig<S> {
        fn new(source: S, ring: usize, state: TrackState, stop: Arc<AtomicBool>) -> Self {
            let (output, consumer) = HeapRb::new(ring).split();
            let (command_tx, command_rx) = mpsc::sync_channel(32);
            let decoder = DecoderLoop {
                source,
                output,
                command_rx,
                state: Arc::new(AtomicU8::new(state as u8)),
                resampler: None,
                stop,
                input_complete: Arc::new(AtomicBool::new(false)),
                pending: VecDeque::new(),
                eof: false,
            };
            Self {
                decoder,
                consumer,
                command_tx,
            }
        }

        fn state(&self) -> TrackState {
            TrackState::from_u8(self.decoder.state.load(Ordering::Acquire))
        }

        fn input_complete(&self) -> bool {
            self.decoder.input_complete.load(Ordering::Acquire)
        }
    }

    fn rig(source: ScriptedSource, ring: usize, state: TrackState) -> Rig<ScriptedSource> {
        Rig::new(source, ring, state, Arc::new(AtomicBool::new(false)))
    }

    #[test]
    fn a_stopped_track_decodes_ahead_but_writes_nothing() {
        let mut r = rig(
            ScriptedSource::new(vec![ScriptedSource::samples(512)]),
            1024,
            TrackState::Stopped,
        );
        assert_eq!(r.decoder.step(), Step::Idle(STOPPED_WAIT));
        assert_eq!(r.decoder.pending.len(), 512);
        assert!(r.consumer.is_empty());
    }

    #[test]
    fn a_playing_track_writes_what_the_ring_accepts_then_waits_while_it_is_full() {
        let mut r = rig(
            ScriptedSource::new(vec![ScriptedSource::samples(4096)]),
            1024,
            TrackState::Playing,
        );
        assert_eq!(r.decoder.step(), Step::Continue);
        assert_eq!(r.consumer.len(), 1024);
        assert_eq!(r.decoder.pending.len(), 3072);
        // The ring is full: nothing is written and the decoder waits.
        assert_eq!(r.decoder.step(), Step::Idle(RING_WAIT));
        assert_eq!(r.consumer.len(), 1024);
        assert!(!r.input_complete(), "samples are still pending");
        // Room again: it goes on.
        while r.consumer.pop().is_some() {}
        assert_eq!(r.decoder.step(), Step::Continue);
        assert_eq!(r.consumer.len(), 1024);
    }

    #[test]
    fn input_is_complete_only_after_eof_and_the_last_push() {
        let mut r = rig(
            ScriptedSource::new(vec![ScriptedSource::samples(2048)]),
            4096,
            TrackState::Playing,
        );
        assert_eq!(r.decoder.step(), Step::Continue);
        assert_eq!(r.consumer.len(), 2048);
        assert!(!r.input_complete(), "EOF is not seen yet");
        // EOF is seen and nothing is pending: input is complete, the ring is not drained.
        assert_eq!(r.decoder.step(), Step::Idle(RING_WAIT));
        assert!(r.input_complete());
        assert_eq!(
            r.state(),
            TrackState::Playing,
            "the ring still holds samples"
        );
    }

    #[test]
    fn a_track_finishes_once_the_ring_is_drained_and_then_stays_finished() {
        let mut r = rig(
            ScriptedSource::new(vec![ScriptedSource::samples(2048)]),
            4096,
            TrackState::Playing,
        );
        assert_eq!(r.decoder.step(), Step::Continue);
        assert_eq!(r.decoder.step(), Step::Idle(RING_WAIT));
        while r.consumer.pop().is_some() {}
        assert_eq!(r.decoder.step(), Step::Idle(FINISHED_WAIT));
        assert_eq!(r.state(), TrackState::Finished);
        assert_eq!(r.decoder.step(), Step::Idle(FINISHED_WAIT));
        assert_eq!(r.state(), TrackState::Finished);
    }

    #[test]
    fn a_decode_error_is_skipped_and_the_track_waits_for_more() {
        let mut r = rig(
            ScriptedSource::new(vec![
                Err(DecoderError::Decode("bad frame".into())),
                ScriptedSource::samples(512),
            ]),
            1024,
            TrackState::Playing,
        );
        // Nothing decoded, nothing pending, not at EOF: wait.
        assert_eq!(r.decoder.step(), Step::Idle(RING_WAIT));
        assert!(r.consumer.is_empty());
        // The next frame decodes fine.
        assert_eq!(r.decoder.step(), Step::Continue);
        assert_eq!(r.consumer.len(), 512);
    }

    #[test]
    fn the_stop_flag_ends_the_loop() {
        let stop = Arc::new(AtomicBool::new(true));
        let mut r = Rig::new(ScriptedSource::new(vec![]), 16, TrackState::Playing, stop);
        assert_eq!(r.decoder.step(), Step::Exit);
    }

    #[test]
    fn a_shutdown_command_ends_the_loop() {
        let mut r = rig(ScriptedSource::new(vec![]), 16, TrackState::Playing);
        r.command_tx
            .try_send(TrackCommand::Shutdown)
            .expect("room in the channel");
        assert_eq!(r.decoder.step(), Step::Exit);
    }

    #[test]
    fn run_steps_and_waits_as_each_step_says_until_stopped() {
        let stop = Arc::new(AtomicBool::new(false));
        let mut source = ScriptedSource::new(vec![ScriptedSource::samples(512)]);
        source.stop_at_eof = Some(Arc::clone(&stop));
        let mut r = Rig::new(source, 1024, TrackState::Playing, stop);
        // Step 1 writes (Continue), step 2 sees EOF and waits (Idle), step 3 exits.
        let mut waits = Vec::new();
        r.decoder.run_with(|wait| waits.push(wait));
        assert_eq!(waits, [RING_WAIT]);
        assert_eq!(r.consumer.len(), 512);
        assert!(r.input_complete());
    }

    /// A seek makes a track that starts at the position: the source is moved
    /// before the decoder exists, so a late seek command cannot undo `play()`.
    #[test]
    fn a_track_created_at_a_position_delivers_from_there() {
        let source = TestSource::new_from_samples(vec![0.25f32; 96_000]);
        source.seek(48_000).expect("seek the source");
        let mut r = Rig::new(
            source,
            200_000,
            TrackState::Playing,
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(r.decoder.step(), Step::Continue);
        assert_eq!(r.consumer.len(), 96_000);
    }

    // --- resampling a source decoded in MP3-sized packets (#315) ---

    const MP3_PACKET_FRAMES: usize = 1152;
    const PACKETS: usize = 100;
    const SOURCE_HZ: u32 = 44_100;
    const OUTPUT_HZ: u32 = 48_000;
    const TONE_HZ: f64 = 1_000.0;

    /// A stereo sine at `rate` (left and right a quarter turn apart), `frames` long.
    fn stereo_sine(frames: usize, rate: u32) -> Vec<f32> {
        let w = 2.0 * std::f64::consts::PI * TONE_HZ / f64::from(rate);
        (0..frames)
            .flat_map(|i| {
                let phase = w * i as f64;
                [(0.5 * phase.sin()) as f32, (0.5 * phase.cos()) as f32]
            })
            .collect()
    }

    /// Every sample the decoder loop delivers for a 44.1 kHz stereo sine decoded
    /// in 1152-frame packets (each cut 1024 + 1024 + 256 samples, as
    /// `audio_decoder` cuts them) and resampled to 48 kHz.
    fn resampled_mp3_packets() -> Vec<f32> {
        let sine = stereo_sine(MP3_PACKET_FRAMES * PACKETS, SOURCE_HZ);
        let script = sine
            .chunks(MP3_PACKET_FRAMES * 2)
            .map(|packet| Ok(TestSource::create_segments_from_samples(packet.to_vec())))
            .collect();
        let mut r = rig(ScriptedSource::new(script), 1 << 20, TrackState::Playing);
        r.decoder.resampler =
            make_resampler(test_rate(SOURCE_HZ), test_rate(OUTPUT_HZ), 2).expect("resampler");
        // One step per packet and per ring write is a few hundred: a decoder
        // that stalls fails here instead of spinning.
        let mut steps = 0;
        while !r.input_complete() {
            steps += 1;
            assert!(steps <= 10_000, "no complete input after {steps} steps");
            assert_ne!(r.decoder.step(), Step::Exit);
        }
        let mut out = Vec::new();
        while let Some(s) = r.consumer.pop() {
            out.push(s);
        }
        out
    }

    /// Frames of `frames` at `from` Hz, at `to` Hz, to the nearest frame.
    fn frames_at(frames: usize, from: u32, to: u32) -> usize {
        let (frames, from, to) = (frames as u64, u64::from(from), u64::from(to));
        ((frames * to + from / 2) / from) as usize
    }

    #[test]
    fn a_resampled_track_decoded_in_mp3_packets_keeps_its_length() {
        let out = resampled_mp3_packets();
        assert_eq!(
            out.len() / 2,
            frames_at(MP3_PACKET_FRAMES * PACKETS, SOURCE_HZ, OUTPUT_HZ),
            "48 kHz frames for {} frames at 44.1 kHz",
            MP3_PACKET_FRAMES * PACKETS
        );
    }

    /// A clean sine x satisfies x[n-1] + x[n+1] = 2·cos(w)·x[n]. Frames left
    /// over from an earlier chunk break that wherever they are spliced in.
    #[test]
    fn a_resampled_track_decoded_in_mp3_packets_stays_a_clean_sine() {
        let out = resampled_mp3_packets();
        let two_cos_w = 2.0 * (2.0 * std::f64::consts::PI * TONE_HZ / f64::from(OUTPUT_HZ)).cos();
        // The ends hold the sine's switch-on and switch-off, spread by the
        // sinc filter (256 taps): only the frames between are a steady tone.
        let edge = 512;
        let frames = out.len() / 2;
        for ch in 0..2 {
            let x = |n: usize| f64::from(out[n * 2 + ch]);
            let worst = (edge..frames - edge)
                .map(|n| (x(n - 1) + x(n + 1) - two_cos_w * x(n)).abs())
                .fold(0.0, f64::max);
            assert!(
                worst < 1e-5,
                "channel {ch}: the sine deviates by {worst} from a clean one"
            );
        }
    }

    /// A (manual) `Track` follows `play` and `stop` through its public surface:
    /// state changes are plain stores.
    #[test]
    fn track_state_follows_play_and_stop() {
        let mut track = Track::new_test().expect("Track::new_test");
        assert!(!track.is_playing());
        track.play();
        assert!(track.is_playing());
        track.stop();
        assert!(!track.is_playing());
        assert!(!track.is_finished());
        assert_eq!(track.duration_ms(), 0);
        assert!(!track.input_complete().load(Ordering::Acquire));
    }
}
