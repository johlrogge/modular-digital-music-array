//! Waveform envelopes: the peak of a track in 150 entries per second, full band and split into
//! low, mid and high bands, plus the RMS (the input of cdj-media's `Waveform::Envelope`,
//! ADR-036 as amended by ADR-045).
//!
//! Pure: samples in, numbers out. No file I/O and no decoder.
//!
//! - Entry `i` covers frames `[floor(i*rate/150), floor((i+1)*rate/150))`.
//! - The number of entries is `ceil(frames*150/rate)`, in integer arithmetic.
//! - `peak[i]` is the largest `|sample|` of the window over all channels, linear, 1.0 at full
//!   scale. `low`, `mid` and `high` are the same measure after splitting each channel into bands,
//!   the largest over the channels.
//! - `rms[i]` is `sqrt(mean(x^2))` over every sample of every channel in the window, 0 for an
//!   empty window.
//! - Values are clamped to `0.0..=1.0` (a filter can overshoot full scale).

mod filter;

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
    /// The largest `|sample|` of each window, over all channels.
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

/// Which samples feed the peak and the band filters. The RMS is over every sample of every
/// channel in both modes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mix {
    /// Peak and bands are the largest over the channels, each channel filtered on its own.
    #[default]
    LoudestChannel,
    /// Each frame is averaged over its channels ((L+R)/2) before the peak and the filters, which
    /// then run once, on the mono signal. This is what rekordbox draws.
    MonoSum,
}

impl Mix {
    /// The name written in JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Mix::LoudestChannel => "loudest-channel",
            Mix::MonoSum => "mono-sum",
        }
    }
}

/// The envelope of interleaved `samples` (a trailing partial frame is ignored), taking the
/// loudest channel.
pub fn envelope(samples: &[f32], channels: Channels, rate: SampleRate) -> Envelope {
    envelope_mixed(samples, channels, rate, Mix::LoudestChannel)
}

/// [`envelope`] with a choice of [`Mix`].
pub fn envelope_mixed(samples: &[f32], channels: Channels, rate: SampleRate, mix: Mix) -> Envelope {
    let mut builder = EnvelopeBuilder::with_mix(channels, rate, mix);
    builder.push(samples);
    builder.finish()
}

/// Builds an [`Envelope`] from chunks of interleaved samples, so a whole track need not be in
/// memory. A chunk may end in the middle of a frame.
pub struct EnvelopeBuilder {
    channels: usize,
    mix: Mix,
    rate: SampleRate,
    filters: Vec<ChannelFilters>,
    /// The samples of a frame that a chunk ended in the middle of.
    partial: Vec<f32>,
    /// Frames fed so far.
    frames: u64,
    /// The entry being filled, and the frame it ends at (exclusive).
    open: Window,
    open_end: u64,
    done: Envelope,
}

/// The band filters of one channel.
struct ChannelFilters {
    low: Biquad,
    mid: [Biquad; 2],
    high: Biquad,
}

impl ChannelFilters {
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
    /// A builder that takes the loudest channel ([`Mix::LoudestChannel`]).
    pub fn new(channels: Channels, rate: SampleRate) -> Self {
        Self::with_mix(channels, rate, Mix::LoudestChannel)
    }

    pub fn with_mix(channels: Channels, rate: SampleRate, mix: Mix) -> Self {
        let chains = match mix {
            Mix::LoudestChannel => channels.get(),
            Mix::MonoSum => 1,
        };
        Self {
            channels: channels.get(),
            mix,
            rate,
            filters: (0..chains).map(|_| ChannelFilters::new(rate)).collect(),
            partial: Vec::new(),
            frames: 0,
            open: Window::default(),
            open_end: window_start(1, rate),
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
            self.frame(&frame);
        }
        let mut frames = samples.chunks_exact(self.channels);
        for frame in frames.by_ref() {
            self.frame(frame);
        }
        self.partial.extend_from_slice(frames.remainder());
    }

    fn frame(&mut self, frame: &[f32]) {
        // Close the entries that end at or before this frame (more than one only when
        // the rate is below 150 Hz, when a window can be empty).
        while self.frames >= self.open_end {
            self.close();
        }
        let open = &mut self.open;
        // The stream that feeds the peak and the filters: every channel, or their mean.
        let mean = [(frame.iter().map(|s| f64::from(*s)).sum::<f64>() / frame.len() as f64) as f32];
        let signal: &[f32] = match self.mix {
            Mix::LoudestChannel => frame,
            Mix::MonoSum => &mean,
        };
        for (filters, sample) in self.filters.iter_mut().zip(signal) {
            let x = f64::from(*sample);
            open.peak = open.peak.max(x.abs());
            open.low = open.low.max(filters.low.process(x).abs());
            let band = filters.mid[0].process(x);
            open.mid = open.mid.max(filters.mid[1].process(band).abs());
            open.high = open.high.max(filters.high.process(x).abs());
        }
        // The RMS is over every sample of every channel in both modes.
        for sample in frame {
            let x = f64::from(*sample);
            open.sum_sq += x * x;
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
        let next = done.peak.len() as u64 + 1;
        self.open_end = window_start(next, self.rate);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn rate(hz: u32) -> SampleRate {
        SampleRate::new(hz).unwrap()
    }

    fn mono() -> Channels {
        Channels::new(1).unwrap()
    }

    fn stereo() -> Channels {
        Channels::new(2).unwrap()
    }

    /// A sine of `amplitude`, computed in f64 and then cast.
    fn sine(hz: f64, rate_hz: u32, seconds: u32, amplitude: f64) -> Vec<f32> {
        (0..rate_hz * seconds)
            .map(|n| {
                let phase = std::f64::consts::TAU * hz * f64::from(n) / f64::from(rate_hz);
                (amplitude * phase.sin()) as f32
            })
            .collect()
    }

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
                assert_eq!(
                    count,
                    (frames * 150).div_ceil(u64::from(r)),
                    "{frames} @ {r}"
                );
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
    fn stereo_takes_the_louder_channel() {
        // L silent, R loud: the peak is R's, not a mean.
        let samples: Vec<f32> = (0..44_100)
            .flat_map(|n| [0.0, if n % 2 == 0 { 0.8 } else { -0.8 }])
            .collect();
        let e = envelope(&samples, stereo(), rate(44_100));
        assert!(e.peak().iter().all(|v| *v == 0.8));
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
            assert!(
                (rms - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.005,
                "{rms}"
            );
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

    fn mixed(samples: &[f32], mix: Mix) -> Envelope {
        envelope_mixed(samples, stereo(), rate(44_100), mix)
    }

    #[test]
    fn mono_sum_halves_a_one_sided_signal() {
        let r = sine(1000.0, 44_100, 1, 0.5);
        let samples = interleave(&vec![0.0; r.len()], &r);
        let loudest = mixed(&samples, Mix::LoudestChannel);
        let sum = mixed(&samples, Mix::MonoSum);
        assert!((settled_max(loudest.peak()) - 0.5).abs() < 0.01);
        assert!((settled_max(sum.peak()) - 0.25).abs() < 0.01);
    }

    #[test]
    fn antiphase_channels_cancel_in_mono_sum() {
        let l = sine(1000.0, 44_100, 1, 0.8);
        let r: Vec<f32> = l.iter().map(|v| -v).collect();
        let e = mixed(&interleave(&l, &r), Mix::MonoSum);
        for plane in [e.peak(), e.low(), e.mid(), e.high()] {
            assert!(plane.iter().all(|v| v.abs() < 1e-6));
        }
    }

    #[test]
    fn identical_channels_are_the_same_in_both_modes() {
        let l = sine(1000.0, 44_100, 1, 0.7);
        let samples = interleave(&l, &l);
        assert_eq!(
            mixed(&samples, Mix::LoudestChannel),
            mixed(&samples, Mix::MonoSum)
        );
    }

    #[test]
    fn the_rms_is_the_same_in_both_modes() {
        let l = sine(440.0, 44_100, 1, 0.9);
        let r = sine(5000.0, 44_100, 1, 0.3);
        let samples = interleave(&l, &r);
        assert_eq!(
            mixed(&samples, Mix::LoudestChannel).rms(),
            mixed(&samples, Mix::MonoSum).rms()
        );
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
        let sum = mixed(&interleave(&l, &r), Mix::MonoSum);
        let want = envelope(&mean, mono(), rate(44_100));
        assert_eq!(sum.peak(), want.peak());
        assert_eq!(sum.low(), want.low());
        assert_eq!(sum.mid(), want.mid());
        assert_eq!(sum.high(), want.high());
    }

    #[test]
    fn a_mono_file_is_the_same_in_both_modes() {
        let samples = sine(1000.0, 44_100, 1, 0.6);
        let loudest = envelope_mixed(&samples, mono(), rate(44_100), Mix::LoudestChannel);
        let sum = envelope_mixed(&samples, mono(), rate(44_100), Mix::MonoSum);
        assert_eq!(loudest, sum);
    }

    #[test]
    fn the_mix_names_are_stable() {
        assert_eq!(Mix::default(), Mix::LoudestChannel);
        assert_eq!(Mix::LoudestChannel.as_str(), "loudest-channel");
        assert_eq!(Mix::MonoSum.as_str(), "mono-sum");
    }

    #[test]
    fn the_newtypes_refuse_zero() {
        assert!(SampleRate::new(0).is_none());
        assert!(Channels::new(0).is_none());
    }
}
