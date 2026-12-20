//! Tests of the builder on generated signals (fixed seeds, nothing from disk).

use super::*;
use crate::signals::pink;
use crate::test_support::{mono, rate, sine, stereo};

const BOTH: [BankKind; 2] = [BankKind::Plain, BankKind::Multirate];

fn build(samples: &[f32], channels: Channels, hz: u32, kind: BankKind) -> Spectrum {
    let mut builder = SpectrumBuilder::with_bank(channels, rate(hz), kind);
    builder.push(samples);
    builder.finish()
}

fn db(energy: f64) -> f64 {
    10.0 * energy.log10()
}

/// The mean linear energy of `band` over the entries `from..to`.
fn mean_energy(s: &Spectrum, band: Band, from: usize, to: usize) -> f64 {
    let sum: f64 = (from..to).map(|i| s.band(i, band).unwrap().energy()).sum();
    sum / (to - from) as f64
}

/// The entries after the filters' start-up and before the run-out.
fn settled(s: &Spectrum) -> (usize, usize) {
    (150, s.len() - 40)
}

fn levels_db(s: &Spectrum) -> Vec<f64> {
    let (from, to) = settled(s);
    Band::all()
        .map(|band| db(mean_energy(s, band, from, to)))
        .collect()
}

fn argmax(values: &[f64]) -> usize {
    values
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, _)| i)
        .unwrap()
}

#[test]
fn the_public_builder_uses_the_v1_bank() {
    let samples = pink(1.0, 44_100, 21);
    let default = spectrum(&samples, mono(), rate(44_100));
    assert_eq!(default, build(&samples, mono(), 44_100, V1_BANK));
}

#[test]
fn the_file_has_exactly_the_length_of_its_entry_count() {
    for kind in BOTH {
        for frames in [0usize, 1, 293, 294, 295, 44_100, 100_001] {
            let s = build(&vec![0.25; frames], mono(), 44_100, kind);
            let count = crate::entry_count(frames as u64, rate(44_100));
            assert_eq!(s.len(), count, "{frames}");
            let bytes = s.encode().unwrap();
            assert_eq!(bytes.len(), 28 + 29 * count, "{frames} {kind:?}");
            assert_eq!(Spectrum::decode(&bytes).unwrap(), s);
        }
    }
}

/// What a sine of `amplitude` 0.5 shows in its own band: the mean square 0.125.
fn assert_in_its_band(levels: &[f64], band: Band, what: &str) {
    let index = band.index();
    assert_eq!(argmax(levels), index, "{what} band {index}: {levels:?}");
    // The open bands' centres are near their edges, so only the inner bands are held to a level.
    if (1..BAND_COUNT - 1).contains(&band.index()) {
        let got = levels[band.index()];
        assert!(
            (got - db(0.125)).abs() < 1.0,
            "{what} band {index}: {got} dB"
        );
    }
}

/// The two banks agree within 1 dB for every band that matters (within 20 dB of the loudest):
/// the skirts are leakage, and they differ between the banks because the bilinear transform
/// warps a filter differently at each rate, by about 1.2 dB at 25 dB down and more further out.
///
/// The omitted skirts add up to the total energy over all bands, which must agree within
/// 0.2 dB (measured worst: 0.15 dB, a 100 Hz sine at 96 kHz): that is the claim behind ignoring
/// them (ADR-054 §1.2).
fn assert_banks_agree(plain: &[f64], multi: &[f64], what: &str) {
    let total = |levels: &[f64]| db(levels.iter().map(|l| 10f64.powf(l / 10.0)).sum::<f64>());
    let (total_plain, total_multi) = (total(plain), total(multi));
    assert!(
        (total_plain - total_multi).abs() < 0.2,
        "{what}: total plain {total_plain} dB, multirate {total_multi} dB"
    );
    let loudest = plain.iter().copied().fold(f64::MIN, f64::max);
    for (band, (p, m)) in plain.iter().zip(multi).enumerate() {
        if *p > loudest - 20.0 {
            assert!(
                (p - m).abs() <= 1.0,
                "{what} band {band}: plain {p} dB, multirate {m} dB"
            );
        }
    }
}

#[test]
fn a_sine_at_each_bands_centre_lands_in_that_band_in_both_banks_and_they_agree() {
    for hz in [44_100u32, 48_000, 96_000] {
        for band in Band::all() {
            let tone = sine(band.centre_hz(), hz, 2.0, 0.5);
            let plain = levels_db(&build(&tone, mono(), hz, BankKind::Plain));
            let multi = levels_db(&build(&tone, mono(), hz, BankKind::Multirate));
            assert_in_its_band(&plain, band, &format!("{hz} plain"));
            assert_in_its_band(&multi, band, &format!("{hz} multirate"));
            assert_banks_agree(
                &plain,
                &multi,
                &format!("{hz} sine {:.0} Hz", band.centre_hz()),
            );
        }
    }
}

#[test]
fn very_high_rates_work_too() {
    for hz in [192_000u32, 384_000] {
        for index in [3usize, 15, 26] {
            let band = Band::new(index).unwrap();
            for kind in BOTH {
                let s = build(&sine(band.centre_hz(), hz, 1.5, 0.5), mono(), hz, kind);
                let levels = levels_db(&s);
                assert!(levels[index].is_finite(), "{hz} {kind:?} band {index}");
                assert_eq!(argmax(&levels), index, "{hz} {kind:?} band {index}");
            }
        }
    }
}

#[test]
fn pink_noise_is_roughly_flat_across_the_inner_bands() {
    let s = build(&pink(6.0, 44_100, 1), mono(), 44_100, BankKind::Plain);
    let levels = levels_db(&s);
    let inner = &levels[1..BAND_COUNT - 1];
    let mut sorted = inner.to_vec();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2];
    for (i, level) in inner.iter().enumerate() {
        let band = i + 1;
        assert!(
            (level - median).abs() < 2.0,
            "band {band}: {level} dB, median {median} dB"
        );
    }
}

#[test]
fn the_multirate_bank_matches_the_plain_bank_on_pink_noise() {
    for (hz, seconds, seed) in [(44_100u32, 6.0, 7u64), (96_000, 4.0, 9), (48_000, 4.0, 3)] {
        let noise = pink(seconds, hz, seed);
        let plain = levels_db(&build(&noise, mono(), hz, BankKind::Plain));
        let multi = levels_db(&build(&noise, mono(), hz, BankKind::Multirate));
        assert_banks_agree(&plain, &multi, &format!("pink {hz}"));
    }
}

#[test]
fn the_spectrum_is_of_the_mid_so_one_sided_stereo_is_a_quarter_of_the_energy() {
    let tone = sine(1000.0, 44_100, 2.0, 0.5);
    let on_mono = levels_db(&build(&tone, mono(), 44_100, BankKind::Plain));
    let band = Band::new(15).unwrap().index();
    // L silent, R the tone: the mid is half the tone, a quarter of the energy (-6 dB).
    let one_sided: Vec<f32> = tone.iter().flat_map(|r| [0.0, *r]).collect();
    for kind in BOTH {
        let s = levels_db(&build(&one_sided, stereo(), 44_100, kind));
        assert!((s[band] - (on_mono[band] - 6.02)).abs() < 0.2, "{kind:?}");
    }
}

#[test]
fn antiphase_channels_cancel_in_the_mid() {
    let tone = sine(1000.0, 44_100, 2.0, 0.5);
    let antiphase: Vec<f32> = tone.iter().flat_map(|v| [*v, -*v]).collect();
    for kind in BOTH {
        let s = build(&antiphase, stereo(), 44_100, kind);
        for i in 0..s.len() {
            assert!(s.entry(i).unwrap().iter().all(|b| *b == 0), "{kind:?}");
        }
    }
}

#[test]
fn a_mono_file_and_the_same_audio_in_both_channels_give_the_same_spectrum() {
    let noise = pink(2.0, 44_100, 11);
    let doubled: Vec<f32> = noise.iter().flat_map(|v| [*v, *v]).collect();
    for kind in BOTH {
        assert_eq!(
            build(&noise, mono(), 44_100, kind),
            build(&doubled, stereo(), 44_100, kind),
            "{kind:?}"
        );
    }
}

#[test]
fn the_peak_is_the_largest_mid_sample_scaled_to_255() {
    let peaks = |samples: &[f32], channels| {
        let s = build(samples, channels, 44_100, BankKind::Plain);
        (0..s.len()).map(|i| s.peak(i).unwrap()).collect::<Vec<_>>()
    };
    assert!(peaks(&vec![0.5; 4410], mono()).iter().all(|p| *p == 128));
    assert!(peaks(&vec![3.0; 4410], mono()).iter().all(|p| *p == 255));
    assert!(peaks(&vec![0.0; 4410], mono()).iter().all(|p| *p == 0));
    // Antiphase 0.8: the mean is zero, so is the peak.
    let antiphase: Vec<f32> = (0..4410).flat_map(|_| [0.8, -0.8]).collect();
    assert!(peaks(&antiphase, stereo()).iter().all(|p| *p == 0));
    // 0.8 and 0.4: the mean is 0.6, 0.6 * 255 = 153.
    let uneven: Vec<f32> = (0..4410).flat_map(|_| [0.8, 0.4]).collect();
    assert!(peaks(&uneven, stereo()).iter().all(|p| *p == 153));
    // A click lands in the window that starts at or before it. At 44.1 kHz the windows start
    // at 0, 294, 588.
    let mut click = vec![0.0f32; 640];
    click[293] = 0.5;
    click[294] = 1.0;
    let p = peaks(&click, mono());
    assert_eq!(p.len(), 3);
    assert_eq!(p[0], 128);
    assert_eq!(p[1], 255);
    assert_eq!(p[2], 0);
}

#[test]
fn silence_is_zero_in_every_plane() {
    for kind in BOTH {
        let s = build(&vec![0.0; 44_100 * 2], stereo(), 44_100, kind);
        assert_eq!(s.len(), 150);
        for i in 0..s.len() {
            assert!(s.entry(i).unwrap().iter().all(|b| *b == 0), "{kind:?}");
        }
    }
}

#[test]
fn samples_that_are_not_finite_are_silence_and_do_not_poison_the_filters() {
    for kind in BOTH {
        let mut samples = sine(1000.0, 44_100, 1.0, 0.5);
        samples[1000] = f32::NAN;
        samples[2000] = f32::INFINITY;
        samples[3000] = f32::NEG_INFINITY;
        let s = build(&samples, mono(), 44_100, kind);
        let bytes = s.encode().unwrap();
        assert!(Spectrum::decode(&bytes).is_ok());
        // The tone is still there at the end.
        let tail = mean_energy(&s, Band::new(15).unwrap(), 100, 140);
        assert!(db(tail) > -12.0 && db(tail) < -6.0, "{kind:?} {}", db(tail));
    }
}

#[test]
fn a_stereo_frame_with_a_sample_that_is_not_finite_is_silence() {
    // Not 0.25, the mean of the finite sample and silence.
    let samples: Vec<f32> = (0..4410)
        .flat_map(|n| [if n % 2 == 0 { f32::NAN } else { f32::INFINITY }, 0.5])
        .collect();
    for kind in BOTH {
        let s = build(&samples, stereo(), 44_100, kind);
        for i in 0..s.len() {
            assert!(s.entry(i).unwrap().iter().all(|b| *b == 0), "{kind:?}");
        }
    }
}

#[test]
fn the_peak_is_exactly_the_envelopes_peak() {
    // Uneven stereo: the channels are different noise at different levels.
    let left = pink(3.0, 44_100, 31);
    let right = pink(3.0, 44_100, 32);
    let samples: Vec<f32> = left
        .iter()
        .zip(&right)
        .flat_map(|(l, r)| [*l, r * 0.3])
        .collect();
    let s = build(&samples, stereo(), 44_100, BankKind::Multirate);
    let e = crate::envelope(&samples, stereo(), rate(44_100));
    assert_eq!(s.len(), e.len());
    for i in 0..s.len() {
        assert_eq!(s.peak(i), Some(peak_code(e.peak()[i])), "entry {i}");
    }
}

#[test]
fn a_chunk_of_any_size_makes_the_same_file() {
    let samples: Vec<f32> = sine(440.0, 32_000, 0.5, 0.9)
        .into_iter()
        .zip(sine(5000.0, 32_000, 0.5, 0.4))
        .flat_map(|(l, r)| [l, r])
        .collect();
    for kind in BOTH {
        let whole = build(&samples, stereo(), 32_000, kind);
        for size in [1, 3, 7, 213, 1000, samples.len()] {
            let mut builder = SpectrumBuilder::with_bank(stereo(), rate(32_000), kind);
            for chunk in samples.chunks(size) {
                builder.push(chunk);
            }
            assert_eq!(builder.frames(), 16_000, "size {size}");
            assert_eq!(builder.finish(), whole, "size {size} {kind:?}");
        }
    }
}

#[test]
fn a_trailing_partial_frame_is_ignored() {
    let s = build(&[0.5, 0.5, 0.5], stereo(), 44_100, BankKind::Plain);
    assert_eq!(s.len(), 1);
    assert_eq!(s.frames(), 1);
}

#[test]
fn the_same_input_gives_the_same_bytes() {
    let samples = pink(1.0, 44_100, 5);
    for kind in BOTH {
        let a = build(&samples, mono(), 44_100, kind).encode().unwrap();
        let b = build(&samples, mono(), 44_100, kind).encode().unwrap();
        assert_eq!(a, b);
    }
}

#[test]
fn bands_at_or_above_0_45_of_the_rate_are_zero() {
    // 8 kHz: the limit is 3600 Hz, bands 22 and up (from 4.4 kHz) are silent; the rest is alive.
    for kind in BOTH {
        let s = build(&pink(3.0, 8000, 2), mono(), 8000, kind);
        for i in 0..s.len() {
            for band in Band::all().skip(22) {
                assert_eq!(s.band(i, band), Some(EnergyCode::SILENCE), "{kind:?}");
            }
        }
        let levels = levels_db(&s);
        for (band, level) in levels.iter().enumerate().take(21).skip(1) {
            assert!(*level > -60.0, "{kind:?} band {band}: {level}");
        }
    }
}

#[test]
fn rates_too_low_for_the_layout_do_not_panic_and_keep_the_length() {
    for hz in [1u32, 50, 100, 149, 150, 151, 400, 1000] {
        for kind in BOTH {
            let samples = pink(2.0, hz, 4);
            let s = build(&samples, mono(), hz, kind);
            assert_eq!(
                s.len(),
                crate::entry_count(samples.len() as u64, rate(hz)),
                "{hz}"
            );
            assert!(Spectrum::decode(&s.encode().unwrap()).is_ok());
        }
    }
}

/// The centre of mass of a band's energy, in entries.
fn centroid(s: &Spectrum, band: Band) -> f64 {
    let (mut weighted, mut total) = (0.0, 0.0);
    for i in 0..s.len() {
        let e = s.band(i, band).unwrap().energy();
        weighted += i as f64 * e;
        total += e;
    }
    weighted / total
}

#[test]
fn the_low_bands_are_shifted_earlier_by_their_group_delay() {
    // A Hann-windowed burst a second long, centred at 2 s (entry 300), in the 63 Hz band
    // (group delay about 31 ms, 5 entries) and in the 125 Hz band (about 15 ms, 2 entries).
    for index in [3usize, 6] {
        let band = Band::new(index).unwrap();
        let tone = sine(band.centre_hz(), 44_100, 4.0, 0.8);
        let burst: Vec<f32> = tone
            .iter()
            .enumerate()
            .map(|(n, v)| {
                let t = n as f64 / 44_100.0 - 1.5;
                let hann = if (0.0..1.0).contains(&t) {
                    0.5 - 0.5 * (std::f64::consts::TAU * t).cos()
                } else {
                    0.0
                };
                (f64::from(*v) * hann) as f32
            })
            .collect();
        for kind in BOTH {
            let s = build(&burst, mono(), 44_100, kind);
            // The burst's amplitude is Hann, so its energy is Hann squared, centred at 2.0 s.
            let c = centroid(&s, band);
            let shift = band.shift_entries();
            assert!(
                (c - 300.0).abs() < 1.5,
                "band {index} {kind:?}: centroid {c} entries, shift {shift}"
            );
        }
    }
}

/// The mean of two neighbouring entries of `band`. A 37.5 Hz tone has a whole period of its
/// square (75 Hz) in two windows, so this is free of the tone's ripple.
fn pair_db(s: &Spectrum, band: Band, first: usize) -> f64 {
    db(mean_energy(s, band, first, first + 2))
}

#[test]
fn a_tone_that_runs_to_the_end_is_not_cut_off_by_the_shift() {
    // Band 1 (40 Hz) is shifted by 7 entries, the most of any band: the last 7 entries are made
    // of what the filter does after the input has ended. The tone is 37.5 Hz (150 / 4), so a
    // window is a quarter of a period.
    let band = Band::new(1).unwrap();
    assert_eq!(band.shift_entries(), 7);
    let tone = sine(37.5, 44_100, 4.0, 0.5);
    for kind in BOTH {
        let s = build(&tone, mono(), 44_100, kind);
        assert_eq!(s.len(), 600);
        let steady = pair_db(&s, band, 300);
        // Up to 7 entries before the end the output has not yet seen the end.
        assert!(
            (pair_db(&s, band, s.len() - 10) - steady).abs() < 1.0,
            "{kind:?}"
        );
        assert!(
            (pair_db(&s, band, s.len() - 9) - steady).abs() < 1.0,
            "{kind:?}"
        );
        // The last entries ring down: below the steady level, but there, not silence.
        let last = pair_db(&s, band, s.len() - 2);
        assert!(
            last < steady && last > steady - 15.0,
            "{kind:?}: {last} vs {steady}"
        );
        assert!(
            s.band(s.len() - 1, band).unwrap() > EnergyCode::SILENCE,
            "{kind:?}"
        );
    }
}

#[test]
fn a_track_that_ends_mid_window_has_its_entry_and_counts_only_the_frames_it_has() {
    // 1 kHz is band 15 (no shift). 44.1k * 2 s + 150 frames ends half way into a window.
    for kind in BOTH {
        let tone = sine(1000.0, 44_100, 2.0, 0.5);
        let mut samples = tone.clone();
        samples.extend(sine(1000.0, 44_100, 2.0, 0.5).into_iter().take(150));
        let s = build(&samples, mono(), 44_100, kind);
        assert_eq!(
            s.len(),
            crate::entry_count(samples.len() as u64, rate(44_100))
        );
        assert_eq!(s.len(), 301);
        let band = Band::new(15).unwrap();
        // The partial window is a mean over its 150 frames, not diluted by the 144 it lacks.
        let last = db(s.band(300, band).unwrap().energy());
        assert!((last - db(0.125)).abs() < 1.5, "{kind:?}: {last}");
    }
}
