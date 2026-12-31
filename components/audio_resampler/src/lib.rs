use rubato::{
    Resampler as RubatoResampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};

use audio_types::SEGMENT_SIZE;
use std::num::NonZeroU32;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum ResamplerError {
    #[error("resampler error: {0}")]
    Resample(String),
}

/// A count of frames (one sample per channel).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Frames(usize);

impl Frames {
    /// As many frames at `to` Hz as these last at `from` Hz, to the nearest frame.
    fn at_rate(self, from: NonZeroU32, to: NonZeroU32) -> Frames {
        let (from, to) = (u64::from(from.get()), u64::from(to.get()));
        Frames(((self.0 as u64 * to + from / 2) / from) as usize)
    }
}

impl std::ops::Add for Frames {
    type Output = Frames;
    fn add(self, other: Frames) -> Frames {
        Frames(self.0 + other.0)
    }
}

impl std::ops::Sub for Frames {
    type Output = Frames;
    fn sub(self, other: Frames) -> Frames {
        Frames(self.0 - other.0)
    }
}

/// Resamples an interleaved audio stream to a fixed target rate using a sinc
/// resampler.
///
/// Feed it slices of any length with [`process`](Self::process): samples are
/// buffered until a whole chunk (`SEGMENT_SIZE / channels` frames) is there,
/// and only whole chunks are resampled, so a short slice (the last segment of
/// a decoded packet) is carried over to the next call, never padded. At the
/// end of the stream [`flush`](Self::flush) resamples the rest.
///
/// The output is in time with the input: rubato's `SincFixedIn` places each
/// output frame at its instant (within a frame) and holds back the last half
/// filter of each chunk until more input comes, so nothing is dropped from
/// the start. (Its `output_delay()` says 139 frames at 44.1 → 48 kHz, but an
/// impulse comes out where it went in: dropping those frames cut 2.9 ms of
/// every track.) After the flush exactly `frames_in * target / source` frames
/// (to the nearest frame) have come out, so no audio is lost or invented. A
/// resampler serves one stream: a seek opens a new track, and so a new
/// resampler.
pub struct Resampler {
    inner: SincFixedIn<f32>,
    channels: usize,
    source_rate: NonZeroU32,
    target_rate: NonZeroU32,
    /// frames per input chunk (= SEGMENT_SIZE / channels)
    chunk_frames: usize,
    /// Interleaved input not yet resampled: less than a chunk between calls.
    queued: Vec<f32>,
    /// One chunk, deinterleaved, handed to rubato.
    input_bufs: Vec<Vec<f32>>,
    output_bufs: Vec<Vec<f32>>,
    /// Whole input frames taken in since the stream started.
    frames_in: Frames,
    /// Output frames handed out since the stream started.
    frames_out: Frames,
}

impl Resampler {
    pub fn new(
        source_rate: NonZeroU32,
        target_rate: NonZeroU32,
        channels: usize,
    ) -> Result<Self, ResamplerError> {
        let chunk_frames = SEGMENT_SIZE / channels;
        let ratio = f64::from(target_rate.get()) / f64::from(source_rate.get());

        let params = SincInterpolationParameters {
            sinc_len: 256,
            f_cutoff: 0.95,
            oversampling_factor: 256,
            interpolation: SincInterpolationType::Linear,
            window: WindowFunction::BlackmanHarris2,
        };

        let inner = SincFixedIn::<f32>::new(ratio, 2.0, params, chunk_frames, channels)
            .map_err(|e| ResamplerError::Resample(e.to_string()))?;

        tracing::debug!(
            "Resampler created: {}Hz → {}Hz, channels={}, chunk_frames={}",
            source_rate,
            target_rate,
            channels,
            chunk_frames
        );

        let output_bufs = inner.output_buffer_allocate(true);
        Ok(Self {
            inner,
            channels,
            source_rate,
            target_rate,
            chunk_frames,
            queued: Vec::with_capacity(chunk_frames * channels),
            input_bufs: vec![vec![0.0f32; chunk_frames]; channels],
            output_bufs,
            frames_in: Frames::default(),
            frames_out: Frames::default(),
        })
    }

    /// Take in interleaved samples of any length and return what could be
    /// resampled so far: every whole chunk, the rest is kept for the next call
    /// (or the [`flush`](Self::flush)).
    pub fn process(&mut self, interleaved: &[f32]) -> Result<Vec<f32>, ResamplerError> {
        self.queued.extend_from_slice(interleaved);
        let chunk_samples = self.chunk_frames * self.channels;
        let mut result = Vec::new();
        let mut used = 0;
        while self.queued.len() - used >= chunk_samples {
            deinterleave(
                &self.queued[used..used + chunk_samples],
                &mut self.input_bufs,
            );
            used += chunk_samples;
            self.frames_in = self.frames_in + Frames(self.chunk_frames);
            self.resample_chunk(&mut result)?;
        }
        self.queued.drain(..used);
        Ok(result)
    }

    /// End the stream: resample what is still queued, padded with silence to
    /// a chunk, and push the filter's tail out, trimmed so the stream's output
    /// is exactly as long as its input at the target rate. The resampler is
    /// then ready for a new stream.
    pub fn flush(&mut self) -> Result<Vec<f32>, ResamplerError> {
        let queued_frames = self.queued.len() / self.channels;
        self.frames_in = self.frames_in + Frames(queued_frames);
        let total_out = self.frames_in.at_rate(self.source_rate, self.target_rate);
        let mut result = Vec::new();
        deinterleave(
            &self.queued[..queued_frames * self.channels],
            &mut self.input_bufs,
        );
        while self.frames_out < total_out {
            self.resample_chunk(&mut result)?;
            // Only silence follows the queued frames.
            deinterleave(&[], &mut self.input_bufs);
        }
        let excess = self.frames_out - total_out;
        result.truncate(result.len() - excess.0 * self.channels);
        self.restart();
        Ok(result)
    }

    /// Resample the loaded chunk and append its output, interleaved, to
    /// `result`.
    fn resample_chunk(&mut self, result: &mut Vec<f32>) -> Result<(), ResamplerError> {
        let (_, n_out_frames) = self
            .inner
            .process_into_buffer(&self.input_bufs, &mut self.output_bufs, None)
            .map_err(|e| ResamplerError::Resample(e.to_string()))?;
        result.reserve(n_out_frames * self.channels);
        for i in 0..n_out_frames {
            for channel in &self.output_bufs {
                result.push(channel[i]);
            }
        }
        self.frames_out = self.frames_out + Frames(n_out_frames);
        Ok(())
    }

    /// Forget the stream: nothing queued, rubato's history cleared.
    fn restart(&mut self) {
        self.inner.reset();
        self.queued.clear();
        self.frames_in = Frames::default();
        self.frames_out = Frames::default();
    }
}

/// Deinterleave whole frames of `samples` (LRLR…) into one buffer per channel,
/// padding each buffer with silence after them.
fn deinterleave(samples: &[f32], bufs: &mut [Vec<f32>]) {
    let channels = bufs.len();
    let frames = samples.len() / channels;
    for (frame_idx, frame) in samples.chunks_exact(channels).enumerate() {
        for (buf, &sample) in bufs.iter_mut().zip(frame) {
            buf[frame_idx] = sample;
        }
    }
    for buf in bufs.iter_mut() {
        buf[frames..].fill(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hz(rate: u32) -> NonZeroU32 {
        NonZeroU32::new(rate).expect("a non-zero test rate")
    }

    #[test]
    fn resampler_new_same_rate_succeeds() {
        let r = Resampler::new(hz(48_000), hz(48_000), 2);
        assert!(r.is_ok(), "expected Ok, got {:?}", r.err());
    }

    #[test]
    fn resampler_new_upsample_succeeds() {
        let r = Resampler::new(hz(44_100), hz(192_000), 2);
        assert!(r.is_ok(), "expected Ok for upsample, got {:?}", r.err());
    }

    #[test]
    fn process_returns_nonempty_output_for_a_whole_chunk() {
        let mut r = Resampler::new(hz(48_000), hz(96_000), 2).expect("resampler");
        let input = vec![0.0f32; SEGMENT_SIZE];
        let output = r.process(&input);
        assert!(output.is_ok(), "expected Ok, got {:?}", output.err());
        assert!(!output.unwrap().is_empty(), "expected non-empty output");
    }

    /// 100 Hz: one period is 480 frames at 48 kHz, so a lag of a few hundred
    /// frames cannot hide behind a whole number of periods.
    const TONE_HZ: f64 = 100.0;
    const AMPLITUDE: f64 = 0.5;

    /// A stereo sine (left sin, right cos) at `rate`, `frames` long.
    fn stereo_sine_at(frames: usize, rate: u32) -> Vec<f32> {
        let w = 2.0 * std::f64::consts::PI * TONE_HZ / f64::from(rate);
        (0..frames)
            .flat_map(|i| {
                let phase = w * i as f64;
                [
                    (AMPLITUDE * phase.sin()) as f32,
                    (AMPLITUDE * phase.cos()) as f32,
                ]
            })
            .collect()
    }

    /// A stereo sine at 44.1 kHz, `frames` long.
    fn stereo_sine(frames: usize) -> Vec<f32> {
        stereo_sine_at(frames, 44_100)
    }

    /// The largest difference between `out` and the same sine sampled at
    /// 48 kHz at the same instants, over output frames `from..to`.
    fn worst_deviation_from_the_48k_sine(out: &[f32], from: usize, to: usize) -> f64 {
        let ideal = stereo_sine_at(to, 48_000);
        (from * 2..to * 2)
            .map(|i| (f64::from(out[i]) - f64::from(ideal[i])).abs())
            .fold(0.0, f64::max)
    }

    /// How far the output may sit from the ideal sine: in time to within half
    /// an output frame (rubato lands within 0.1 of a frame), plus the
    /// filter's own error (about 3e-4). A sine of slope at most A·w per frame
    /// then differs by at most A·w/2; a frame of lag already exceeds it.
    fn half_a_frame_of_lag() -> f64 {
        AMPLITUDE * 2.0 * std::f64::consts::PI * TONE_HZ / 48_000.0 / 2.0
    }

    /// The sinc filter is 256 input taps: a sine that starts or stops
    /// abruptly rings within half of it, 128 input frames, about 140 output
    /// frames at 48 kHz. Outside that span the output is the steady tone.
    const SWITCH_SPAN: usize = 140;

    /// Nothing is dropped from the start or added before it: output frame n
    /// is the input at instant n / 48 kHz. Dropping rubato's reported
    /// `output_delay()` (139 frames) put it 139 frames early.
    #[test]
    fn the_output_is_in_time_with_the_input() {
        let out = resampled_in_slices(&stereo_sine(1152 * 40), &[SEGMENT_SIZE]);
        let frames = out.len() / 2;
        let worst = worst_deviation_from_the_48k_sine(&out, SWITCH_SPAN, frames - SWITCH_SPAN);
        assert!(
            worst < half_a_frame_of_lag(),
            "deviates by {worst} from the 48 kHz sine at the same instants"
        );
    }

    /// The last chunk is partial (400 of 512 frames): flush resamples those
    /// frames, so the tone goes on until the filter's switch-off.
    #[test]
    fn the_flush_resamples_the_last_partial_chunk() {
        let input_frames = 20 * (SEGMENT_SIZE / 2) + 400;
        let out = resampled_in_slices(&stereo_sine(input_frames), &[SEGMENT_SIZE]);
        let frames = out.len() / 2;
        // The 400 frames are about 435 at 48 kHz: check them up to the switch-off.
        let tail_from = frames - 435;
        let worst = worst_deviation_from_the_48k_sine(&out, tail_from, frames - SWITCH_SPAN);
        assert!(
            worst < half_a_frame_of_lag(),
            "the tail deviates by {worst} from the 48 kHz sine"
        );
    }

    /// The whole stream through a fresh 44.1 → 48 kHz resampler, handed over
    /// in slices of the given lengths, in turn.
    fn resampled_in_slices(input: &[f32], slice_lengths: &[usize]) -> Vec<f32> {
        let mut r = Resampler::new(hz(44_100), hz(48_000), 2).expect("resampler");
        let mut out = Vec::new();
        let mut rest = input;
        for &len in slice_lengths.iter().cycle() {
            if rest.is_empty() {
                break;
            }
            let (slice, tail) = rest.split_at(len.min(rest.len()));
            out.extend(r.process(slice).expect("process"));
            rest = tail;
        }
        out.extend(r.flush().expect("flush"));
        out
    }

    /// An MP3 packet of 1152 stereo frames reaches the resampler as segments
    /// of 1024, 1024 and 256 samples (#315): it must give what whole chunks give.
    #[test]
    fn mp3_sized_packets_resample_as_whole_chunks_do() {
        let input = stereo_sine(1152 * 40);
        let whole_chunks = resampled_in_slices(&input, &[SEGMENT_SIZE]);
        assert_eq!(
            resampled_in_slices(&input, &[1024, 1024, 256]),
            whole_chunks
        );
    }

    /// Slices that end inside a frame (an odd number of stereo samples) are
    /// carried over too.
    #[test]
    fn slices_ending_inside_a_frame_resample_as_whole_chunks_do() {
        let input = stereo_sine(1152 * 10);
        let whole_chunks = resampled_in_slices(&input, &[SEGMENT_SIZE]);
        assert_eq!(resampled_in_slices(&input, &[7, 1, 300]), whole_chunks);
    }

    #[test]
    fn a_short_slice_is_held_until_its_chunk_is_whole() {
        let mut r = Resampler::new(hz(44_100), hz(48_000), 2).expect("resampler");
        assert!(r.process(&[0.25; 256]).expect("process").is_empty());
        assert!(!r
            .process(&[0.25; SEGMENT_SIZE - 256])
            .expect("process")
            .is_empty());
    }

    /// After the flush the stream is exactly as long at the target rate as it
    /// was at the source rate, to the nearest frame: the filter's delay is not
    /// added and the last partial chunk is not lost.
    #[test]
    fn a_flushed_stream_is_its_input_length_at_the_target_rate() {
        for (source, target) in [(44_100u32, 48_000u32), (48_000, 44_100), (44_100, 192_000)] {
            for frames in [0usize, 1, 511, 512, 513, 1152, 44_100] {
                let mut r = Resampler::new(hz(source), hz(target), 2).expect("resampler");
                let mut out = r.process(&vec![0.25; frames * 2]).expect("process");
                out.extend(r.flush().expect("flush"));
                let expected =
                    (frames as u64 * u64::from(target) + u64::from(source) / 2) / u64::from(source);
                assert_eq!(
                    out.len() as u64,
                    expected * 2,
                    "{frames} frames, {source} → {target} Hz"
                );
            }
        }
    }

    /// A flush ends the stream: nothing of it is heard in the next one.
    #[test]
    fn after_a_flush_the_next_stream_starts_fresh() {
        let first = stereo_sine(1152 * 3 + 100);
        let second: Vec<f32> = stereo_sine(1152 * 5).iter().map(|s| -s).collect();
        let mut r = Resampler::new(hz(44_100), hz(48_000), 2).expect("resampler");
        r.process(&first).expect("process");
        r.flush().expect("flush");
        let mut out = r.process(&second).expect("process");
        out.extend(r.flush().expect("flush"));
        assert_eq!(out, resampled_in_slices(&second, &[SEGMENT_SIZE]));
    }
}
