//! The editor's metronome: a short click mixed into a track's own samples at the frames its beat
//! grid names.
//!
//! Where the clicks fall is `BeatGrid::beats_in_frames` (pure, in `music_primitives`); this module
//! is what they sound like and the mixing. Nothing here allocates or locks, so it runs inside
//! the mix thread.
//!
//! The click is aligned to the track's own samples, counted from where the track started. That
//! is sample-exact only when the track is not resampled: a resampler delays the music by about
//! 128 frames that are not trimmed, so a resampled track's clicks lead the music by that much.
//! Not corrected yet.

use playback_primitives::{BeatGrid, Click};

/// Interleaved channels of the stream the mixer produces.
const CHANNELS: u64 = 2;

/// How long a click lasts, in milliseconds.
const CLICK_MS: u64 = 10;

/// Pitch and level of an ordinary beat and of the first beat of a bar (higher and louder). The
/// levels leave headroom under a loud master: the sum is kept to full scale, so the click never
/// adds overs of its own; a hot track still clips under its clicks.
const BEAT_HZ: f64 = 1_000.0;
const BEAT_LEVEL: f32 = 0.25;
const ACCENT_HZ: f64 = 1_600.0;
const ACCENT_LEVEL: f32 = 0.4;

/// Frames a click lasts at `rate`.
fn click_frames(rate: u32) -> u64 {
    (u64::from(rate) * CLICK_MS / 1000).max(1)
}

/// Sample `i` (a frame counted from the click's onset) of a click: a sine that dies away
/// quadratically, so it neither starts nor ends with a jump.
fn click_sample(rate: u32, accent: bool, i: u64) -> f32 {
    let (hz, level) = if accent {
        (ACCENT_HZ, ACCENT_LEVEL)
    } else {
        (BEAT_HZ, BEAT_LEVEL)
    };
    let length = click_frames(rate);
    let left = 1.0 - i as f64 / length as f64;
    let phase = std::f64::consts::TAU * hz * i as f64 / f64::from(rate);
    (f64::from(level) * left * left * phase.sin()) as f32
}

/// A grid being clicked along with one track: where in the track's samples the next buffer starts.
pub struct ClickTrack {
    grid: BeatGrid,
    /// The rate the track's samples are at (the stream rate).
    rate: u32,
    /// Interleaved index, from the start of the track, of the next sample to mix.
    next_sample: u64,
}

impl ClickTrack {
    /// Clicks along `click` for a track at `rate` whose first sample is frame `start_frame` of
    /// the track (a track started by a seek does not start at its beginning).
    pub fn new(click: Click, rate: u32, start_frame: u64) -> Self {
        Self {
            grid: click.grid(),
            rate,
            next_sample: start_frame.saturating_mul(CHANNELS),
        }
    }

    /// Add the clicks that fall in `out`, the next samples of the track, and move on past them.
    /// However the track's samples are cut into buffers the result is the same, a click that
    /// straddles two of them included.
    pub fn mix_into(&mut self, out: &mut [f32]) {
        let start = self.next_sample;
        let end = start + out.len() as u64;
        self.next_sample = end;

        let length = click_frames(self.rate);
        let first_frame = start / CHANNELS;
        let last_frame = end.div_ceil(CHANNELS);
        // A click that began up to its own length ago may still be sounding.
        let beats = self
            .grid
            .beats_in_frames(self.rate, first_frame.saturating_sub(length)..last_frame);
        for (onset, number) in beats {
            let accent = self.grid.is_bar_start(number);
            for frame in onset.max(first_frame)..(onset + length).min(last_frame) {
                let value = click_sample(self.rate, accent, frame - onset);
                for channel in 0..CHANNELS {
                    let index = frame * CHANNELS + channel;
                    if (start..end).contains(&index) {
                        let sample = &mut out[(index - start) as usize];
                        *sample = (*sample + value).clamp(-1.0, 1.0);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// 120 BPM in 4/4, the anchor at 100 ms: a beat every 500 ms, beat 1 of a bar every 2 s.
    fn click_120() -> Click {
        Click::try_new(100, 12_000, 4).unwrap()
    }

    /// `frames` frames of silence with the clicks mixed in, in one go.
    fn rendered(click: Click, rate: u32, start_frame: u64, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0f32; frames * 2];
        ClickTrack::new(click, rate, start_frame).mix_into(&mut out);
        out
    }

    #[test]
    fn a_click_sounds_from_each_beats_exact_frame_in_both_channels() {
        for rate in [44_100u32, 48_000, 96_000] {
            let ms = |ms: u64| (ms * u64::from(rate) / 1000) as usize;
            let out = rendered(click_120(), rate, 0, ms(1_200));
            let length = click_frames(rate) as usize;
            let onsets = [(ms(100), true), (ms(600), false), (ms(1_100), false)];

            let mut expected = vec![0.0f32; out.len()];
            for (onset, accent) in onsets {
                for i in 0..length {
                    let value = click_sample(rate, accent, i as u64);
                    expected[(onset + i) * 2] = value;
                    expected[(onset + i) * 2 + 1] = value;
                }
            }
            assert_eq!(out, expected, "rate {rate}");
            assert!(
                out[..ms(100) * 2].iter().all(|s| *s == 0.0),
                "silent until the first beat"
            );
            assert!(out[(ms(100) + 1) * 2] != 0.0, "and audible right after it");
        }
    }

    #[test]
    fn a_negative_anchor_clicks_only_the_beats_inside_the_track_with_the_bar_phase_kept() {
        let rate = 48_000u32;
        let ms = |ms: u64| (ms * u64::from(rate) / 1000) as usize;
        // Beat 0 at -300 ms (before the track): beats at 200 (beat 1), 700, 1200, and 1700 (beat 4, a bar start).
        let click = Click::try_new(-300, 12_000, 4).unwrap();
        let out = rendered(click, rate, 0, ms(2_000));
        let length = click_frames(rate) as usize;
        let mut expected = vec![0.0f32; out.len()];
        for (onset, accent) in [
            (ms(200), false),
            (ms(700), false),
            (ms(1_200), false),
            (ms(1_700), true),
        ] {
            for i in 0..length {
                let value = click_sample(rate, accent, i as u64);
                expected[(onset + i) * 2] = value;
                expected[(onset + i) * 2 + 1] = value;
            }
        }
        assert_eq!(out, expected);
    }

    #[test]
    fn the_first_beat_of_a_bar_is_higher_and_louder() {
        let rate = 48_000;
        let out = rendered(click_120(), rate, 0, 48_000);
        let peak = |from_ms: usize| {
            let from = from_ms * 48 * 2;
            out[from..from + click_frames(rate) as usize * 2]
                .iter()
                .fold(0.0f32, |m, s| m.max(s.abs()))
        };
        assert!(peak(100) > peak(600), "{} vs {}", peak(100), peak(600));
    }

    #[test]
    fn the_accent_is_on_beat_one_not_on_the_anchor() {
        let rate = 48_000;
        // Beat 1 on lattice index 1 (600 ms): the anchor's own click is a plain beat now.
        let click = Click::from(click_120().grid().with_beat_one(1));
        let out = rendered(click, rate, 0, 96_000);
        let peak = |from_ms: usize| {
            let from = from_ms * 48 * 2;
            out[from..from + click_frames(rate) as usize * 2]
                .iter()
                .fold(0.0f32, |m, s| m.max(s.abs()))
        };
        assert!(peak(600) > peak(100), "{} vs {}", peak(600), peak(100));
        assert!(peak(600) > peak(1_100));
    }

    #[test]
    fn the_cut_of_the_samples_into_buffers_changes_nothing() {
        for rate in [44_100u32, 48_000, 96_000] {
            let frames = rate as usize * 3;
            let whole = rendered(click_120(), rate, 0, frames);
            // Sizes that split frames, beats and the clicks themselves.
            for size in [1usize, 2, 3, 255, 1_000, 4_097, 100_000] {
                let mut track = ClickTrack::new(click_120(), rate, 0);
                let mut joined = vec![0.0f32; frames * 2];
                for chunk in joined.chunks_mut(size) {
                    track.mix_into(chunk);
                }
                assert!(joined == whole, "rate {rate}, buffers of {size}");
            }
        }
    }

    #[test]
    fn a_track_started_by_a_seek_clicks_where_the_grid_says() {
        // The track's first sample is at 1 000 ms: the beat at 1 100 ms is 100 ms in.
        let rate = 48_000;
        let out = rendered(click_120(), rate, 48_000, 6_000);
        let onset = 4_800;
        assert!(out[..onset * 2].iter().all(|s| *s == 0.0));
        assert_eq!(out[(onset + 1) * 2], click_sample(rate, false, 1));
    }

    #[test]
    fn a_click_already_sounding_when_the_track_starts_is_heard_from_there() {
        // The beat at 100 ms started 5 ms before this track's first sample (at 105 ms).
        let rate = 48_000;
        let start = 105 * 48;
        let out = rendered(click_120(), rate, start, 1_000);
        assert_eq!(out[0], click_sample(rate, true, 240));
        assert_eq!(out[2], click_sample(rate, true, 241));
    }

    #[test]
    fn clicks_add_to_the_track_and_never_pass_full_scale() {
        let rate = 48_000;
        let mut track = ClickTrack::new(click_120(), rate, 0);
        let mut out = vec![0.9f32; 12_000 * 2];
        track.mix_into(&mut out);
        assert!(out.iter().all(|s| (-1.0..=1.0).contains(s)));
        assert_eq!(out[0], 0.9, "before the first beat the track is untouched");
        let onset = 100 * 48;
        assert_eq!(
            out[(onset + 1) * 2],
            (0.9 + click_sample(rate, true, 1)).clamp(-1.0, 1.0)
        );
    }
}
