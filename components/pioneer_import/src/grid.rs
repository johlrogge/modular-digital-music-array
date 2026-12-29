//! PQTZ beats as the rekordbox model's grid evidence.

use cdj_media::anlz::Beat;
use rekordbox_xml::xml::{GridEvidence, StickBeat};

/// The `PQTZ` beats as [`GridEvidence::Beats`]: every beat as the stick lists it (whole ms, bar
/// position 1 to 4, hundredths of a BPM), nothing rebuilt and nothing left out. What they say
/// about the grid is decided by the one exact rule, [`GridEvidence::classify`] (ADR-069 §4).
pub(crate) fn stick_beats(beats: &[Beat]) -> GridEvidence {
    GridEvidence::Beats(
        beats
            .iter()
            .map(|beat| StickBeat {
                time_ms: beat.time().get(),
                // A bar position is 1 to 4; the decoder does not allow another.
                bar_position: u8::try_from(beat.bar_position().number()).unwrap_or(1),
                tempo_centi: beat.tempo().centi(),
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cdj_media::encoding::{BeatInBar, Bpm, Millis};
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;
    use rekordbox_xml::xml::{DeviationCause, TempoKind};
    use rstest::rstest;

    /// `(time_ms, bar_position, tempo_centi)` as beats.
    fn beats(spec: &[(u32, u16, u32)]) -> Vec<Beat> {
        spec.iter()
            .map(|&(ms, bar, centi)| {
                Beat::new(
                    BeatInBar::new(bar).unwrap(),
                    Bpm::from_centi(centi),
                    Millis::new(ms),
                )
            })
            .collect()
    }

    /// "Understanding (Original Mix)" as rekordbox analysed it, from a real stick's `.DAT`:
    /// 363 beats at a stated 81.22 BPM, the first (520 ms) on bar position 3, the last at
    /// 267 953 ms (362 intervals). Rekordbox's real period is 738.765 ms (81.2166 BPM); 81.22
    /// drifts 11.2 ms by the end.
    const UNDERSTANDING_MS: &str = include_str!("../tests/fixtures/understanding_beat_ms.txt");

    fn understanding() -> Vec<(u32, u16, u32)> {
        UNDERSTANDING_MS
            .split_whitespace()
            .enumerate()
            .map(|(n, ms)| (ms.parse().unwrap(), (n as u16 + 2) % 4 + 1, 8_122))
            .collect()
    }

    #[test]
    fn the_understanding_fixture_is_the_363_beats_of_the_real_file() {
        let spec = understanding();
        assert_eq!(spec.len(), 363);
        assert_eq!((spec[0], spec[362].0), ((520, 3, 8_122), 267_953));
        // Opt in to check it against the real file: MDMA_UNDERSTANDING_DAT is its ANLZ0000.DAT.
        let Ok(path) = std::env::var("MDMA_UNDERSTANDING_DAT") else {
            return;
        };
        let bytes = std::fs::read(path).unwrap();
        let file = cdj_media::anlz::AnlzFile::from_bytes(&bytes).unwrap();
        let real = file.beat_grid().unwrap().beats();
        assert_eq!(stick_beats(real), stick_beats(&beats(&spec)));
    }

    /// The case that started it: every beat of Understanding is on the ms rekordbox has it,
    /// at a tempo that is 81.22 to its stated hundredths and not 81.22 itself.
    #[test]
    fn understanding_is_constant_and_every_beat_is_reproduced() {
        let spec = understanding();
        let TempoKind::Constant(constant) = classify(&spec) else {
            panic!("constant expected");
        };
        let lattice = constant.lattice;
        assert_eq!(lattice.bpm().as_hundredths(), 8_122);
        assert_ne!(lattice.nano_bpm().get(), 81_220_000_000);
        // The downbeat is the third beat (bar position 1), index 0 of the lattice.
        for (n, beat) in spec[2..].iter().enumerate() {
            assert_eq!(lattice.beat_ms(n as i64), i64::from(beat.0), "beat {n}");
        }
        // At the stated 81.22 the same beats are 11 ms off by the end (0.031 ms a beat).
        let stated = music_primitives::BeatGrid::new(
            1_998,
            music_primitives::Bpm::try_from(8_122).unwrap(),
            std::num::NonZeroU8::new(4).unwrap(),
        );
        let drift = spec[2..]
            .iter()
            .enumerate()
            .map(|(n, b)| (stated.beat_ms(n as i64) - i64::from(b.0)).abs())
            .max()
            .unwrap();
        assert!(drift >= 10, "81.22 drifts {drift} ms");
    }

    /// Fed back in, the canonical lattice gives the same lattice (a re-run is idempotent): its
    /// beats from the first in the track, each on its place in the bar from beat 1.
    #[test]
    fn understandings_canonical_form_is_stable_when_fed_back_in() {
        let spec = understanding();
        let TempoKind::Constant(first) = classify(&spec) else {
            panic!("constant expected");
        };
        // Bar 1 is the bar of the first listed beat (520 ms, bar position 3), #250.
        assert_eq!(first.lattice.beat_one(), -4);
        let one = i64::from(first.lattice.beat_one());
        let again: Vec<(u32, u16, u32)> = (-2..360)
            .map(|n: i64| {
                let place = (n - one).rem_euclid(4) as u16 + 1;
                (first.lattice.beat_ms(n) as u32, place, 8_122)
            })
            .collect();
        let TempoKind::Constant(second) = classify(&again) else {
            panic!("constant expected");
        };
        assert_eq!(first.lattice, second.lattice);
    }

    fn classify(spec: &[(u32, u16, u32)]) -> TempoKind {
        stick_beats(&beats(spec)).classify(None)
    }

    #[test]
    fn every_beat_is_kept_as_the_stick_lists_it() {
        let evidence = stick_beats(&beats(&[(0, 1, 0), (500, 2, 12_000)]));
        assert_eq!(
            evidence,
            GridEvidence::Beats(vec![
                StickBeat {
                    time_ms: 0,
                    bar_position: 1,
                    tempo_centi: 0
                },
                StickBeat {
                    time_ms: 500,
                    bar_position: 2,
                    tempo_centi: 12_000
                },
            ])
        );
        assert_eq!(evidence.beats_without_tempo(), 1);
        assert!(stick_beats(&[]).is_empty());
        assert_eq!(stick_beats(&[]).classify(None), TempoKind::Absent);
    }

    /// The constant-tempo cases of the old anchor reader stay constant, now as one lattice
    /// that has every listed beat on its very millisecond.
    #[rstest]
    #[case::constant_tempo(&[(100, 1, 12_000), (600, 2, 12_000), (1_100, 3, 12_000), (1_600, 4, 12_000), (2_100, 1, 12_000)], 100, 0)]
    #[case::first_beat_on_beat_two(&[(250, 2, 12_800), (719, 3, 12_800), (1_188, 4, 12_800), (1_656, 1, 12_800)], 1_656, -4)]
    #[case::beats_before_the_downbeat_are_not_the_grid(&[(0, 3, 12_000), (500, 4, 12_000), (1_000, 1, 12_000), (1_500, 2, 12_000)], 1_000, -4)]
    #[case::no_downbeat_starts_at_the_first_beat(&[(0, 3, 12_000), (500, 4, 12_000)], 0, -2)]
    fn constant_beats_are_one_lattice(
        #[case] spec: &[(u32, u16, u32)],
        #[case] anchor_ms: i64,
        #[case] beat_one: i32,
    ) {
        let TempoKind::Constant(constant) = classify(spec) else {
            panic!("constant expected");
        };
        let from = spec.iter().position(|b| b.1 == 1).unwrap_or(0);
        assert_eq!(constant.lattice.first_beat_ms(), anchor_ms as i32);
        assert_eq!(constant.lattice.beat_one(), beat_one);
        assert!(constant.exact);
        for (n, beat) in spec[from..].iter().enumerate() {
            assert_eq!(constant.lattice.beat_ms(n as i64), i64::from(beat.0));
        }
    }

    #[rstest]
    #[case::tempo_change(&[(0, 1, 12_000), (500, 2, 12_000), (1_000, 3, 12_000), (1_450, 4, 13_333), (1_900, 1, 13_333)], 3, DeviationCause::Bpm)]
    #[case::bar_position_break(&[(0, 1, 12_000), (500, 2, 12_000), (1_000, 1, 12_000)], 2, DeviationCause::BarPosition)]
    #[case::three_ms_of_drift(&[(0, 1, 12_000), (500, 2, 12_000), (1_000, 3, 12_000), (1_503, 4, 12_000), (2_003, 1, 12_000)], 4, DeviationCause::OffGrid)]
    #[case::one_ms_either_way_is_not_the_same_ms(&[(0, 1, 12_000), (501, 2, 12_000), (999, 3, 12_000)], 1, DeviationCause::OffGrid)]
    fn beats_off_the_lattice_are_variable(
        #[case] spec: &[(u32, u16, u32)],
        #[case] _beat: usize,
        #[case] cause: DeviationCause,
    ) {
        let TempoKind::Variable(deviation) = classify(spec) else {
            panic!("variable expected");
        };
        assert_eq!(deviation.cause, cause);
    }

    #[test]
    fn a_tempo_change_names_the_first_beat_of_the_new_tempo() {
        let TempoKind::Variable(d) = classify(&[
            (0, 1, 12_000),
            (500, 2, 12_000),
            (1_000, 3, 12_000),
            (1_450, 4, 13_333),
        ]) else {
            panic!("variable expected");
        };
        assert_eq!((d.anchor, d.cause), (3, DeviationCause::Bpm));
    }

    #[test]
    fn beats_with_no_tempo_are_left_out_of_the_grid() {
        let evidence = stick_beats(&beats(&[
            (0, 1, 0),
            (500, 2, 12_000),
            (1_000, 3, 12_000),
            (1_500, 4, 12_000),
        ]));
        assert_eq!(evidence.beats_without_tempo(), 1);
        let TempoKind::Constant(constant) = evidence.classify(None) else {
            panic!("constant expected");
        };
        // The run starts at its first beat (no downbeat), on bar position 2: bar 1 starts a beat
        // before it (#250).
        assert_eq!(constant.lattice.first_beat_ms(), 500);
        assert_eq!(constant.lattice.beat_one(), -1);
    }

    #[test]
    fn the_first_beat_before_a_later_downbeat_is_remembered_for_the_legacy_rebuild() {
        let TempoKind::Constant(constant) = classify(&[
            (250, 2, 12_800),
            (719, 3, 12_800),
            (1_188, 4, 12_800),
            (1_656, 1, 12_800),
        ]) else {
            panic!("constant expected");
        };
        let earlier = constant.earlier_beat.expect("the beat before the downbeat");
        assert_eq!((earlier.inizio_seconds, earlier.battito), (0.25, 2));
    }

    /// `(time, bar position)` of beats of a track at `centi` hundredths: a lattice of a real
    /// tempo `drift` billionths off the stated one, at `first_ns`, each beat either rounded or
    /// floored to a whole ms as rekordbox may.
    fn rekordbox_beats(
        first_ns: i64,
        centi: u32,
        drift: i64,
        count: u32,
        floored: bool,
    ) -> Vec<(u32, u16, u32)> {
        let nano = u64::try_from(i64::from(centi) * 10_000_000 + drift).unwrap();
        let nano = music_primitives::NanoBpm::new(nano).unwrap();
        // Floor is round half up of the lattice moved back half a ms.
        let anchor = if floored {
            first_ns - 500_000
        } else {
            first_ns
        };
        let lattice = music_primitives::BeatGrid::from_fine(
            anchor,
            nano,
            std::num::NonZeroU8::new(4).unwrap(),
        );
        (0..count)
            .map(|n| {
                (
                    u32::try_from(lattice.beat_ms(i64::from(n))).unwrap(),
                    (n % 4 + 1) as u16,
                    centi,
                )
            })
            .collect()
    }

    proptest! {
        /// Whatever tempo rekordbox really used (within its stated hundredth) and however it
        /// rounds, a track is constant and the grid has every beat on rekordbox's millisecond.
        /// The stated tempo is the grid's when it is feasible, and the beats' own where it is
        /// not (within a hundredth of the stated one: the real tempo is within its hundredth).
        #[test]
        fn a_track_rekordbox_beat_by_beat_is_constant_and_reproduced(
            first_ns in 0i64..3_000_000_000,
            centi in 6_000u32..=20_000,
            drift in -4_999_999i64..=4_999_999,
            count in 8u32..=500,
            floored in any::<bool>(),
        ) {
            let spec = rekordbox_beats(first_ns, centi, drift, count, floored);
            let TempoKind::Constant(constant) = classify(&spec) else {
                return Err(TestCaseError::fail(format!(
                    "not constant: {first_ns} {centi} {drift} {count} {floored}"
                )));
            };
            // Every beat on rekordbox's very ms: exact-on-the-ms always wins.
            for (n, beat) in spec.iter().enumerate() {
                prop_assert_eq!(constant.lattice.beat_ms(n as i64), i64::from(beat.0));
            }
            // The stated tempo when it fits on the ms (see `fit_beats_stated`); else the beats'
            // own: for a short list that is anywhere they allow (the stated BPM stays the label
            // through the BPM fact), for a long one within a hundredth of the real tempo.
            if count >= 300 {
                prop_assert!(constant.lattice.bpm().as_hundredths().abs_diff(centi) <= 1);
            }
        }

        /// Noise of up to ±0.25 ms around the rounding (rekordbox's PQTZ is not a clean
        /// rounding of one lattice) is still one constant grid, every beat within 0.75 ms.
        #[test]
        fn a_track_with_noise_around_the_rounding_is_constant_within_the_tolerance(
            first_ns in 0i64..3_000_000_000,
            centi in 6_000u32..=20_000,
            drift in -4_999_999i64..=4_999_999,
            noise in prop::collection::vec(-250_000i64..=250_000, 8..500),
        ) {
            let nano = u64::try_from(i64::from(centi) * 10_000_000 + drift).unwrap();
            let lattice = music_primitives::BeatGrid::from_fine(
                first_ns,
                music_primitives::NanoBpm::new(nano).unwrap(),
                std::num::NonZeroU8::new(4).unwrap(),
            );
            // Beat n, moved by its noise, rounded half up to whole ms.
            let spec: Vec<(u32, u16, u32)> = noise
                .iter()
                .enumerate()
                .map(|(n, d)| {
                    let at = i128::from(lattice.first_beat_ns())
                        + (n as i128) * 60_000_000_000_000_000_000 / i128::from(nano)
                        + i128::from(*d);
                    (u32::try_from((at + 500_000).div_euclid(1_000_000)).unwrap(), (n % 4 + 1) as u16, centi)
                })
                .collect();
            let TempoKind::Constant(constant) = classify(&spec) else {
                return Err(TestCaseError::fail(format!("not constant: {first_ns} {centi} {drift}")));
            };
            let times: Vec<i64> = spec.iter().map(|b| i64::from(b.0)).collect();
            prop_assert!(constant
                .lattice
                .reproduces_within(&times, music_primitives::BEAT_TOLERANCE_NS));
        }

        /// A beat moved 2 ms or more off its place is not constant.
        #[test]
        fn a_beat_two_ms_off_makes_it_variable(
            first_ns in 0i64..3_000_000_000,
            centi in 6_000u32..=20_000,
            count in 16u32..=200,
            at in 2usize..14,
            jump in prop_oneof![2i64..30, -30i64..=-2],
        ) {
            let mut spec = rekordbox_beats(first_ns, centi, 0, count, false);
            for beat in spec.iter_mut().skip(at) {
                beat.0 = u32::try_from((i64::from(beat.0) + jump).max(0)).unwrap();
            }
            prop_assert!(matches!(classify(&spec), TempoKind::Variable(_)));
        }
    }
}
