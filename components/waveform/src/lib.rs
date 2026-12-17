//! Waveform envelopes: the peak of a track in 150 entries per second, full band and split into
//! low, mid and high bands, plus the RMS (the input of cdj-media's `Waveform::Envelope`,
//! ADR-036 as amended by ADR-045).
//!
//! Pure: samples in, numbers out. No file I/O and no decoder.
//!
//! - Entry `i` covers frames `[floor(i*rate/150), floor((i+1)*rate/150))`.
//! - The number of entries is `ceil(frames*150/rate)`, in integer arithmetic.
//! - Each frame is first averaged over its channels, (L+R)/2 (the mid, which is what
//!   rekordbox draws and cdj-media 0.2.0 is calibrated on).
//! - `peak[i]` is the largest `|mean|` of the window, linear, 1.0 at full scale. `low`, `mid`
//!   and `high` are the same measure after splitting the mean into bands.
//! - `rms[i]` is `sqrt(mean(x^2))` over every sample of every channel in the window, 0 for an
//!   empty window.
//! - Values are clamped to `0.0..=1.0` (a filter can overshoot full scale).

mod filter;
#[doc(hidden)]
pub mod signals;
pub mod spectrum;

use filter::Biquad;

/// Entries per second.
pub const PER_SECOND: u32 = 150;
/// The low band ends here (Hz): a 2nd-order Butterworth low-pass.
pub const LOW_CROSSOVER_HZ: u32 = 200;
/// The high band starts here (Hz): a 2nd-order Butterworth high-pass. The mid band is
/// [`LOW_CROSSOVER_HZ`] to this.
pub const HIGH_CROSSOVER_HZ: u32 = 2500;

/// Samples per second of one channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleRate(std::num::NonZeroU32);

impl SampleRate {
    pub fn new(hz: u32) -> Option<Self> {
        std::num::NonZeroU32::new(hz).map(Self)
    }

    pub fn get(self) -> u32 {
        self.0.get()
    }
}

/// Channels per frame, at least one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Channels(std::num::NonZeroU8);

impl Channels {
    pub fn new(count: u8) -> Option<Self> {
        std::num::NonZeroU8::new(count).map(Self)
    }

    pub fn get(self) -> usize {
        usize::from(self.0.get())
    }
}

/// The envelope of a track: five planes of the same length.
#[derive(Debug, Clone, PartialEq)]
pub struct Envelope {
    peak: Vec<f32>,
    low: Vec<f32>,
    mid: Vec<f32>,
    high: Vec<f32>,
    rms: Vec<f32>,
}

impl Envelope {
    /// The largest `|mid|` of each window (the mean of the channels).
    pub fn peak(&self) -> &[f32] {
        &self.peak
    }

    /// The same peak after a low-pass at [`LOW_CROSSOVER_HZ`].
    pub fn low(&self) -> &[f32] {
        &self.low
    }

    /// The same peak after a band-pass from [`LOW_CROSSOVER_HZ`] to [`HIGH_CROSSOVER_HZ`].
    pub fn mid(&self) -> &[f32] {
        &self.mid
    }

    /// The same peak after a high-pass at [`HIGH_CROSSOVER_HZ`].
    pub fn high(&self) -> &[f32] {
        &self.high
    }

    /// The RMS of each window over every sample of every channel.
    pub fn rms(&self) -> &[f32] {
        &self.rms
    }

    pub fn len(&self) -> usize {
        self.peak.len()
    }

    pub fn is_empty(&self) -> bool {
        self.peak.is_empty()
    }
}

/// `ceil(frames * 150 / rate)`: how many entries a track of `frames` frames has.
pub fn entry_count(frames: u64, rate: SampleRate) -> usize {
    (frames * u64::from(PER_SECOND)).div_ceil(u64::from(rate.get())) as usize
}

/// The first frame of entry `index`: `floor(index * rate / 150)`.
pub fn window_start(index: u64, rate: SampleRate) -> u64 {
    index * u64::from(rate.get()) / u64::from(PER_SECOND)
}

/// The envelope of interleaved `samples` (a trailing partial frame is ignored). Peak and bands
/// are of the mid (the mean of the channels); the RMS is over every sample of every channel.
pub fn envelope(samples: &[f32], channels: Channels, rate: SampleRate) -> Envelope {
    let mut builder = EnvelopeBuilder::new(channels, rate);
    builder.push(samples);
    builder.finish()
}

/// Cuts chunks of interleaved samples into frames. A chunk may end in the middle of a frame; the
/// rest of it is kept for the next chunk. A trailing partial frame is never delivered.
#[derive(Debug, Default)]
pub(crate) struct Interleaved {
    channels: usize,
    /// The samples of a frame that a chunk ended in the middle of.
    partial: Vec<f32>,
}

impl Interleaved {
    pub(crate) fn new(channels: Channels) -> Self {
        Self {
            channels: channels.get(),
            partial: Vec::new(),
        }
    }

    /// Call `on_frame` with each whole frame of `samples`, in order.
    pub(crate) fn push(&mut self, samples: &[f32], mut on_frame: impl FnMut(&[f32])) {
        let mut samples = samples;
        if !self.partial.is_empty() {
            let missing = self.channels - self.partial.len();
            let (head, rest) = samples.split_at(missing.min(samples.len()));
            self.partial.extend_from_slice(head);
            samples = rest;
            if self.partial.len() < self.channels {
                return;
            }
            let frame = std::mem::take(&mut self.partial);
            on_frame(&frame);
        }
        let mut frames = samples.chunks_exact(self.channels);
        for frame in frames.by_ref() {
            on_frame(frame);
        }
        self.partial.extend_from_slice(frames.remainder());
    }
}

/// The mid of a frame: the mean of its channels, as f32 (the precision the mono file of the same
/// mean would have). Shared by the envelope and the spectrum. A mean that is not finite (a
/// sample that is NaN or infinite) is silence, 0.0, so it cannot poison the filters.
pub(crate) fn mid(frame: &[f32]) -> f32 {
    finite_mid(frame).unwrap_or(0.0)
}

/// The mid of a frame, or `None` when the frame is silence because its mean is not finite.
/// The one place that decides that.
pub(crate) fn finite_mid(frame: &[f32]) -> Option<f32> {
    let mean = (frame.iter().map(|s| f64::from(*s)).sum::<f64>() / frame.len() as f64) as f32;
    mean.is_finite().then_some(mean)
}

/// Where the entries' windows end: entry `i` is open until the frame [`window_start`]`(i + 1)`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WindowClock {
    rate: SampleRate,
    /// Entries closed so far.
    closed: usize,
    /// The frame the open entry ends at (exclusive).
    open_end: u64,
}

impl WindowClock {
    pub(crate) fn new(rate: SampleRate) -> Self {
        Self {
            rate,
            closed: 0,
            open_end: window_start(1, rate),
        }
    }

    /// Whether the open entry ends at or before frame `next` (the frame about to be fed).
    pub(crate) fn due(&self, next: u64) -> bool {
        next >= self.open_end
    }

    /// The open entry is closed: the next one opens.
    pub(crate) fn advance(&mut self) {
        self.closed += 1;
        self.open_end = window_start(self.closed as u64 + 1, self.rate);
    }

    /// Entries closed so far, which is also the index of the open one.
    pub(crate) fn closed(&self) -> usize {
        self.closed
    }
}

/// Builds an [`Envelope`] from chunks of interleaved samples, so a whole track need not be in
/// memory. A chunk may end in the middle of a frame.
pub struct EnvelopeBuilder {
    input: Interleaved,
    rate: SampleRate,
    channels: usize,
    /// The band filters, run once on the mid.
    filters: BandFilters,
    /// Frames fed so far.
    frames: u64,
    /// The entry being filled.
    open: Window,
    clock: WindowClock,
    done: Envelope,
}

/// The low, mid and high band filters, which run on the mid.
struct BandFilters {
    low: Biquad,
    mid: [Biquad; 2],
    high: Biquad,
}

impl BandFilters {
    fn new(rate: SampleRate) -> Self {
        let hz = f64::from(rate.get());
        let low = f64::from(LOW_CROSSOVER_HZ);
        let high = f64::from(HIGH_CROSSOVER_HZ);
        Self {
            low: Biquad::low_pass(low, hz),
            mid: [Biquad::high_pass(low, hz), Biquad::low_pass(high, hz)],
            high: Biquad::high_pass(high, hz),
        }
    }
}

/// What an entry has seen so far.
#[derive(Debug, Clone, Copy, Default)]
struct Window {
    peak: f64,
    low: f64,
    mid: f64,
    high: f64,
    /// The sum of the squares of every sample of every channel.
    sum_sq: f64,
    frames: u64,
}

impl EnvelopeBuilder {
    pub fn new(channels: Channels, rate: SampleRate) -> Self {
        Self {
            input: Interleaved::new(channels),
            rate,
            channels: channels.get(),
            filters: BandFilters::new(rate),
            frames: 0,
            open: Window::default(),
            clock: WindowClock::new(rate),
            done: Envelope {
                peak: Vec::new(),
                low: Vec::new(),
                mid: Vec::new(),
                high: Vec::new(),
                rms: Vec::new(),
            },
        }
    }

    /// Feed the next interleaved samples.
    pub fn push(&mut self, samples: &[f32]) {
        // The input holds the partial frame while `self` takes the whole ones.
        let mut input = std::mem::take(&mut self.input);
        input.push(samples, |frame| self.frame(frame));
        self.input = input;
    }

    fn frame(&mut self, frame: &[f32]) {
        // Close the entries that end at or before this frame (more than one only when
        // the rate is below 150 Hz, when a window can be empty).
        while self.clock.due(self.frames) {
            self.close();
        }
        let open = &mut self.open;
        // The signal that feeds the peak and the filters: the mid.
        let mid = finite_mid(frame);
        let x = f64::from(mid.unwrap_or(0.0));
        let filters = &mut self.filters;
        open.peak = open.peak.max(x.abs());
        open.low = open.low.max(filters.low.process(x).abs());
        let band = filters.mid[0].process(x);
        open.mid = open.mid.max(filters.mid[1].process(band).abs());
        open.high = open.high.max(filters.high.process(x).abs());
        // The RMS is over every sample of every channel; a silent frame adds 0 but is counted.
        if mid.is_some() {
            for sample in frame {
                let x = f64::from(*sample);
                open.sum_sq += x * x;
            }
        }
        open.frames += 1;
        self.frames += 1;
    }

    /// Store the open entry and start the next one.
    fn close(&mut self) {
        let window = std::mem::take(&mut self.open);
        let samples = window.frames * self.channels as u64;
        let rms = if samples == 0 {
            0.0
        } else {
            (window.sum_sq / samples as f64).sqrt()
        };
        let done = &mut self.done;
        done.peak.push(unit(window.peak));
        done.low.push(unit(window.low));
        done.mid.push(unit(window.mid));
        done.high.push(unit(window.high));
        done.rms.push(unit(rms));
        self.clock.advance();
    }

    /// Frames fed so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn finish(mut self) -> Envelope {
        // The entry being filled holds the last frames, and is the last entry that has any.
        let count = entry_count(self.frames, self.rate);
        while self.done.len() < count {
            self.close();
        }
        self.done
    }
}

/// A value as it is stored: 0 to 1.
fn unit(value: f64) -> f32 {
    value.clamp(0.0, 1.0) as f32
}

/// Helpers shared by the tests of this crate.
#[cfg(test)]
pub(crate) mod test_support {
    use super::{Channels, SampleRate};

    pub(crate) fn rate(hz: u32) -> SampleRate {
        SampleRate::new(hz).unwrap()
    }

    pub(crate) fn mono() -> Channels {
        Channels::new(1).unwrap()
    }

    pub(crate) fn stereo() -> Channels {
        Channels::new(2).unwrap()
    }

    /// A sine of `amplitude`, computed in f64 and then cast.
    pub(crate) fn sine(hz: f64, rate_hz: u32, seconds: impl Into<f64>, amplitude: f64) -> Vec<f32> {
        let frames = (f64::from(rate_hz) * seconds.into()) as u32;
        (0..frames)
            .map(|n| {
                let phase = std::f64::consts::TAU * hz * f64::from(n) / f64::from(rate_hz);
                (amplitude * phase.sin()) as f32
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{mono, rate, sine, stereo};
    use super::*;

    /// The largest value after the first half: past the filters' start-up.
    fn settled_max(plane: &[f32]) -> f32 {
        plane[plane.len() / 2..].iter().copied().fold(0.0, f32::max)
    }

    #[test]
    fn the_length_is_ceil_of_frames_times_150_over_rate() {
        let rates = [
            8_000u32, 22_050, 32_000, 44_100, 48_000, 88_200, 96_000, 192_000,
        ];
        for r in rates {
            let frames_list = [
                0u64,
                1,
                2,
                u64::from(r) / 150 - 1,
                u64::from(r) / 150,
                u64::from(r) / 150 + 1,
                u64::from(r) - 1,
                u64::from(r),
                u64::from(r) + 1,
                u64::from(r) * 180 + 17,
                12_345_678,
            ];
            for frames in frames_list {
                let count = entry_count(frames, rate(r)) as u64;
                // The formula, written out: the entries are as many as hold every frame.
                let written_out = (frames * 150).div_ceil(u64::from(r));
                assert_eq!(count, written_out, "{frames} @ {r}");
                // Cross-check against the window formula: the last entry has frames in it,
                // and the one after it starts at or past the end.
                if frames > 0 {
                    assert!(window_start(count - 1, rate(r)) < frames, "{frames} @ {r}");
                }
                assert!(window_start(count, rate(r)) >= frames, "{frames} @ {r}");
            }
        }
    }

    #[test]
    fn the_windows_are_floor_of_i_times_rate_over_150() {
        assert_eq!(window_start(0, rate(44_100)), 0);
        assert_eq!(window_start(1, rate(44_100)), 294);
        assert_eq!(window_start(1, rate(32_000)), 213);
        assert_eq!(window_start(2, rate(32_000)), 426);
        assert_eq!(window_start(3, rate(32_000)), 640);
    }

    #[test]
    fn an_envelope_has_the_counted_length_in_every_plane() {
        let cases = [
            (0usize, 44_100u32),
            (1, 44_100),
            (294, 44_100),
            (295, 44_100),
            (1000, 32_000),
        ];
        for (frames, r) in cases {
            let e = envelope(&vec![0.5; frames], mono(), rate(r));
            let want = entry_count(frames as u64, rate(r));
            let lens = [e.peak().len(), e.low().len(), e.mid().len(), e.high().len()];
            assert_eq!(lens, [want; 4], "{frames} @ {r}");
            assert_eq!(e.rms().len(), want, "{frames} @ {r}");
        }
    }

    #[test]
    fn a_sample_lands_in_the_window_that_starts_at_or_before_it() {
        // 32 kHz: windows start at 0, 213, 426. A click at frame 213 is in entry 1, 212 in entry 0.
        let mut samples = vec![0.0f32; 640];
        samples[212] = 0.25;
        samples[213] = 0.75;
        let e = envelope(&samples, mono(), rate(32_000));
        assert_eq!(e.peak(), [0.25, 0.75, 0.0]);
    }

    #[test]
    fn below_150_hz_some_windows_are_empty_and_are_zero() {
        // Rate 100: windows start at frames 0, 0, 1, 2, 2, 3. Entry 0 and entry 3 are empty.
        let e = envelope(&[0.5, 0.25, 0.75], mono(), rate(100));
        assert_eq!(e.len(), 5);
        assert_eq!(e.peak(), [0.0, 0.5, 0.25, 0.0, 0.75]);
        assert_eq!(e.rms(), [0.0, 0.5, 0.25, 0.0, 0.75]);
    }

    #[test]
    fn a_frame_that_is_not_finite_is_silence_and_does_not_poison_the_filters() {
        // 44.1 kHz: windows start at 0, 294, 588, 882. NaN is in entry 1, infinity in entry 3,
        // each in an otherwise silent window; a tone follows.
        let mut samples = vec![0.0f32; 44_100];
        samples[500] = f32::NAN;
        samples[1000] = f32::INFINITY;
        samples[1001] = f32::NEG_INFINITY;
        samples.extend(sine(1000.0, 44_100, 1, 0.5));
        let e = envelope(&samples, mono(), rate(44_100));
        assert_eq!(e.peak()[1], 0.0);
        assert_eq!(e.peak()[3], 0.0);
        for plane in [e.peak(), e.low(), e.mid(), e.high(), e.rms()] {
            assert!(plane.iter().all(|v| v.is_finite()));
        }
        assert_eq!(e.rms()[1], 0.0);
        assert_eq!(e.rms()[3], 0.0);
        // The tone is still there at the end.
        assert!(settled_max(e.mid()) > 0.4);
        // A stereo frame with one non-finite sample is silence too, not half of the other.
        let e = envelope(&[f32::NAN, 0.5, 0.25, 0.25], stereo(), rate(44_100));
        assert_eq!(e.peak(), [0.25]);
        // The silent frame is counted: the RMS is sqrt(0.125 / 4), over both frames' four samples.
        assert!((e.rms()[0] - (0.125f32 / 4.0).sqrt()).abs() < 1e-6);
    }

    #[test]
    fn a_cutoff_above_what_the_rate_allows_is_capped_and_stays_finite() {
        // 4 kHz: the 2.5 kHz crossover is above the Nyquist frequency.
        let e = envelope(&sine(1000.0, 4000, 2, 1.0), mono(), rate(4000));
        for plane in [e.peak(), e.low(), e.mid(), e.high(), e.rms()] {
            assert!(plane
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        }
    }

    #[test]
    fn a_full_scale_sine_at_1_khz_is_mostly_mid() {
        let e = envelope(&sine(1000.0, 44_100, 2, 1.0), mono(), rate(44_100));
        assert!(settled_max(e.peak()) > 0.99, "{}", settled_max(e.peak()));
        assert!(settled_max(e.mid()) > 0.8, "{}", settled_max(e.mid()));
        assert!(settled_max(e.low()) < 0.1, "{}", settled_max(e.low()));
        assert!(settled_max(e.high()) < 0.3, "{}", settled_max(e.high()));
    }

    #[test]
    fn a_60_hz_sine_is_mostly_low() {
        let e = envelope(&sine(60.0, 44_100, 2, 1.0), mono(), rate(44_100));
        assert!(settled_max(e.low()) > 0.9, "{}", settled_max(e.low()));
        assert!(settled_max(e.mid()) < 0.2, "{}", settled_max(e.mid()));
        assert!(settled_max(e.high()) < 0.01, "{}", settled_max(e.high()));
    }

    #[test]
    fn an_8_khz_sine_is_mostly_high() {
        let e = envelope(&sine(8000.0, 44_100, 2, 1.0), mono(), rate(44_100));
        assert!(settled_max(e.high()) > 0.9, "{}", settled_max(e.high()));
        assert!(settled_max(e.mid()) < 0.2, "{}", settled_max(e.mid()));
        assert!(settled_max(e.low()) < 0.01, "{}", settled_max(e.low()));
    }

    #[test]
    fn silence_is_zero_in_every_plane() {
        let e = envelope(&vec![0.0; 44_100 * 2], stereo(), rate(44_100));
        assert_eq!(e.len(), 150);
        for plane in [e.peak(), e.low(), e.mid(), e.high(), e.rms()] {
            assert!(plane.iter().all(|v| *v == 0.0));
        }
    }

    #[test]
    fn stereo_is_the_mean_of_the_channels() {
        // L silent, R loud: the peak is half of R's.
        let samples: Vec<f32> = (0..44_100)
            .flat_map(|n| [0.0, if n % 2 == 0 { 0.8 } else { -0.8 }])
            .collect();
        let e = envelope(&samples, stereo(), rate(44_100));
        assert!(e.peak().iter().all(|v| (*v - 0.4).abs() < 1e-6));
        // And the other way round.
        let swapped: Vec<f32> = samples.chunks(2).flat_map(|f| [f[1], f[0]]).collect();
        assert_eq!(envelope(&swapped, stereo(), rate(44_100)).peak(), e.peak());
    }

    /// 1.5 kHz at 44.1 kHz: a window of 294 frames holds exactly ten periods.
    fn whole_periods(amplitude: f64) -> Vec<f32> {
        sine(1500.0, 44_100, 1, amplitude)
    }

    #[test]
    fn the_rms_of_a_full_scale_sine_is_one_over_root_two() {
        let e = envelope(&whole_periods(1.0), mono(), rate(44_100));
        for rms in e.rms() {
            let off = (rms - std::f32::consts::FRAC_1_SQRT_2).abs();
            assert!(off < 0.005, "{rms}");
        }
    }

    #[test]
    fn the_rms_of_a_full_scale_square_is_one() {
        let square: Vec<f32> = (0..44_100)
            .map(|n| if n % 2 == 0 { 1.0 } else { -1.0 })
            .collect();
        let e = envelope(&square, mono(), rate(44_100));
        assert!(e.rms().iter().all(|rms| (rms - 1.0).abs() < 1e-6));
    }

    #[test]
    fn the_rms_counts_every_channel_so_a_silent_one_halves_the_power() {
        // L silent, R a full-scale sine: mean of squares is (0.5 + 0) / 2, so the RMS is 0.5.
        let samples: Vec<f32> = whole_periods(1.0)
            .into_iter()
            .flat_map(|r| [0.0, r])
            .collect();
        let e = envelope(&samples, stereo(), rate(44_100));
        for rms in e.rms() {
            assert!((rms - 0.5).abs() < 0.005, "{rms}");
        }
    }

    #[test]
    fn values_never_pass_full_scale() {
        let e = envelope(&vec![3.0; 4410], mono(), rate(44_100));
        for plane in [e.peak(), e.low(), e.mid(), e.high(), e.rms()] {
            assert!(plane.iter().all(|v| (0.0..=1.0).contains(v)));
        }
    }

    #[test]
    fn chunks_of_any_size_make_the_one_shot_envelope() {
        let samples: Vec<f32> = sine(440.0, 32_000, 1, 1.0)
            .into_iter()
            .zip(sine(5000.0, 32_000, 1, 1.0))
            .flat_map(|(l, r)| [l, r * 0.5])
            .collect();
        let whole = envelope(&samples, stereo(), rate(32_000));
        // Sizes that split frames (odd), windows and the whole.
        for size in [1, 3, 7, 213, 426, 1000, samples.len()] {
            let mut builder = EnvelopeBuilder::new(stereo(), rate(32_000));
            for chunk in samples.chunks(size) {
                builder.push(chunk);
            }
            assert_eq!(builder.frames(), 32_000, "size {size}");
            assert_eq!(builder.finish(), whole, "size {size}");
        }
    }

    #[test]
    fn a_trailing_partial_frame_is_ignored() {
        let e = envelope(&[0.5, 0.5, 0.5], stereo(), rate(44_100));
        assert_eq!(e.len(), 1);
        assert_eq!(e.peak(), [0.5]);
    }

    fn interleave(l: &[f32], r: &[f32]) -> Vec<f32> {
        l.iter().zip(r).flat_map(|(l, r)| [*l, *r]).collect()
    }

    fn stereo_envelope(samples: &[f32]) -> Envelope {
        envelope(samples, stereo(), rate(44_100))
    }

    #[test]
    fn mono_sum_halves_a_one_sided_signal() {
        let r = sine(1000.0, 44_100, 1, 0.5);
        let sum = stereo_envelope(&interleave(&vec![0.0; r.len()], &r));
        assert!((settled_max(sum.peak()) - 0.25).abs() < 0.01);
    }

    #[test]
    fn antiphase_channels_cancel_in_mono_sum() {
        let l = sine(1000.0, 44_100, 1, 0.8);
        let r: Vec<f32> = l.iter().map(|v| -v).collect();
        let e = stereo_envelope(&interleave(&l, &r));
        for plane in [e.peak(), e.low(), e.mid(), e.high()] {
            assert!(plane.iter().all(|v| v.abs() < 1e-6));
        }
    }

    #[test]
    fn identical_channels_are_the_same_as_the_mono_file() {
        let l = sine(1000.0, 44_100, 1, 0.7);
        assert_eq!(
            stereo_envelope(&interleave(&l, &l)),
            envelope(&l, mono(), rate(44_100))
        );
    }

    #[test]
    fn the_rms_is_over_every_sample_of_every_channel() {
        let l = sine(440.0, 44_100, 1, 0.9);
        let r = sine(5000.0, 44_100, 1, 0.3);
        let e = stereo_envelope(&interleave(&l, &r));
        let i = e.len() / 2;
        // Mean of the squares of both channels, not of their mean.
        let window = window_start(i as u64, rate(44_100))..window_start(i as u64 + 1, rate(44_100));
        let sum_sq: f64 = window
            .clone()
            .map(|n| f64::from(l[n as usize]).powi(2) + f64::from(r[n as usize]).powi(2))
            .sum();
        let want = (sum_sq / (2.0 * window.count() as f64)).sqrt() as f32;
        assert!((e.rms()[i] - want).abs() < 1e-5, "{} {want}", e.rms()[i]);
    }

    #[test]
    fn mono_sum_bands_are_the_bands_of_the_mean_as_a_mono_file() {
        let l = sine(150.0, 44_100, 1, 0.9);
        let r = sine(3000.0, 44_100, 1, 0.4);
        let mean: Vec<f32> = l
            .iter()
            .zip(&r)
            .map(|(l, r)| ((f64::from(*l) + f64::from(*r)) / 2.0) as f32)
            .collect();
        let sum = stereo_envelope(&interleave(&l, &r));
        let want = envelope(&mean, mono(), rate(44_100));
        assert_eq!(sum.peak(), want.peak());
        assert_eq!(sum.low(), want.low());
        assert_eq!(sum.mid(), want.mid());
        assert_eq!(sum.high(), want.high());
    }

    #[test]
    fn an_envelope_knows_whether_it_is_empty() {
        assert!(envelope(&[], mono(), rate(44_100)).is_empty());
        assert!(!envelope(&[0.5], mono(), rate(44_100)).is_empty());
    }

    #[test]
    fn the_window_clock_closes_entries_at_the_window_starts() {
        let mut clock = WindowClock::new(rate(44_100));
        assert!(!clock.due(293));
        assert!(clock.due(294));
        clock.advance();
        assert_eq!(clock.closed(), 1);
        assert!(!clock.due(587));
        assert!(clock.due(588));
    }

    #[test]
    fn the_interleaved_input_keeps_a_partial_frame_for_the_next_chunk() {
        let mut input = Interleaved::new(stereo());
        let mut frames = Vec::new();
        for chunk in [&[1.0f32][..], &[2.0, 3.0], &[4.0, 5.0, 6.0]] {
            input.push(chunk, |frame| frames.push(frame.to_vec()));
        }
        assert_eq!(frames, vec![vec![1.0, 2.0], vec![3.0, 4.0], vec![5.0, 6.0]]);
    }

    #[test]
    fn the_newtypes_refuse_zero() {
        assert!(SampleRate::new(0).is_none());
        assert!(Channels::new(0).is_none());
    }
}
