//! PQTZ beats to `<TEMPO>` anchors.

use std::num::NonZeroU8;

use cdj_media::anlz::Beat;
use rekordbox_xml::xml::{EarlierBeat, TempoAnchor, TempoSet};

/// How far a rebuilt beat may sit from the stored one, in milliseconds: the stick's own
/// resolution.
const REBUILD_TOLERANCE_MS: f64 = 1.0;

/// The `PQTZ` beats as a [`TempoSet`], and how many beats were left out.
///
/// There is an anchor at the first beat, and at every beat that the anchors before it do not
/// rebuild: a change of tempo, a bar position that is not the one after the previous beat's,
/// or a time more than 1 ms from where the last anchor's tempo puts it. So every beat that
/// is kept is rebuilt from the set within 1 ms. Beats with a tempo of 0 have no beat length
/// and are left out (the count is the second value).
///
/// The first anchor is at the stick's own first downbeat (the first beat in bar position 1),
/// at the exact millisecond the stick gives it: the beats before it (at most three, the rest
/// of the first bar) are not described. The stick holds every beat in whole ms, and a downbeat
/// rebuilt from an earlier beat can be 1 ms from the one the stick has; the downbeat is what
/// an import compares and writes (the bar phase), so it is taken as the stick says it. A stick
/// with no downbeat at all starts at its first beat. Those beats before the first downbeat
/// are not counted as left out.
///
/// A stick has beat in bar 1 to 4 and no other meter, so `Metro` is always 4/4. An anchor
/// holds the beat's millisecond as seconds (`f64`) and its hundredths of a BPM as `f32`,
/// without loss.
pub(crate) fn tempo_set(beats: &[Beat]) -> (TempoSet, usize) {
    let mut anchors = Vec::new();
    let mut skipped = 0;
    let start = beats
        .iter()
        .position(|b| b.tempo().centi() != 0 && b.bar_position().number() == 1)
        .unwrap_or(0);
    skipped += beats[..start]
        .iter()
        .filter(|b| b.tempo().centi() == 0)
        .count();
    // The beat the last anchor was made at, and how many beats from it the previous beat was.
    let mut last: Option<(&Beat, u32)> = None;
    for beat in &beats[start..] {
        if beat.tempo().centi() == 0 {
            skipped += 1;
            continue;
        }
        match last {
            Some((anchor, since)) if rebuilds(anchor, since + 1, beat) => {
                last = Some((anchor, since + 1));
            }
            _ => {
                anchors.push(TempoAnchor {
                    inizio_seconds: f64::from(beat.time().get()) / 1000.0,
                    bpm: Some(beat.tempo().centi() as f32 / 100.0),
                    metro_numerator: NonZeroU8::new(4),
                    battito: Some(beat.bar_position().number() as u8),
                });
                last = Some((beat, 0));
            }
        }
    }
    // The first beat the stick listed, when the anchor is a later downbeat.
    let earlier = beats[..start]
        .iter()
        .find(|b| b.tempo().centi() != 0)
        .map(|b| EarlierBeat {
            inizio_seconds: f64::from(b.time().get()) / 1000.0,
            battito: b.bar_position().number() as u8,
        });
    (TempoSet::new(anchors).with_earlier_beat(earlier), skipped)
}

/// Whether `beat`, `beats_on` beats after `anchor`, is where the anchor's grid puts it. The
/// anchor's tempo is not 0.
fn rebuilds(anchor: &Beat, beats_on: u32, beat: &Beat) -> bool {
    if beat.tempo() != anchor.tempo() {
        return false;
    }
    let position = (u32::from(anchor.bar_position().number()) - 1 + beats_on) % 4 + 1;
    if u32::from(beat.bar_position().number()) != position {
        return false;
    }
    let beat_ms = 6_000_000.0 / f64::from(anchor.tempo().centi());
    let expected = f64::from(anchor.time().get()) + f64::from(beats_on) * beat_ms;
    (expected - f64::from(beat.time().get())).abs() <= REBUILD_TOLERANCE_MS
}

#[cfg(test)]
mod tests {
    use super::*;
    use cdj_media::encoding::{BeatInBar, Bpm, Millis};
    use proptest::prelude::*;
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

    /// `(inizio_seconds, bpm, battito)` of the anchors.
    fn anchors(set: &TempoSet) -> Vec<(f64, f32, u8)> {
        set.anchors()
            .iter()
            .map(|a| {
                assert_eq!(a.beats_per_bar(), 4);
                (a.inizio_seconds, a.bpm.unwrap(), a.beat_in_bar())
            })
            .collect()
    }

    #[rstest]
    #[case::constant_tempo(
        &[(100, 1, 12_000), (600, 2, 12_000), (1_100, 3, 12_000), (1_600, 4, 12_000), (2_100, 1, 12_000)],
        &[(0.1, 120.0, 1)]
    )]
    #[case::tempo_change(
        &[(0, 1, 12_000), (500, 2, 12_000), (1_000, 3, 12_000), (1_450, 4, 13_333), (1_900, 1, 13_333)],
        &[(0.0, 120.0, 1), (1.45, 133.33, 4)]
    )]
    #[case::first_beat_on_beat_two(
        &[(250, 2, 12_800), (719, 3, 12_800), (1_188, 4, 12_800), (1_656, 1, 12_800)],
        &[(1.656, 128.0, 1)]
    )]
    #[case::bar_position_break(
        &[(0, 1, 12_000), (500, 2, 12_000), (1_000, 1, 12_000)],
        &[(0.0, 120.0, 1), (1.0, 120.0, 1)]
    )]
    #[case::drift_over_a_millisecond(
        &[(0, 1, 12_000), (500, 2, 12_000), (1_000, 3, 12_000), (1_502, 4, 12_000), (2_002, 1, 12_000)],
        &[(0.0, 120.0, 1), (1.502, 120.0, 4)]
    )]
    #[case::one_millisecond_is_still_on_the_grid(
        &[(0, 1, 12_000), (501, 2, 12_000), (999, 3, 12_000)],
        &[(0.0, 120.0, 1)]
    )]
    fn pqtz_to_anchors(#[case] spec: &[(u32, u16, u32)], #[case] expected: &[(f64, f32, u8)]) {
        let (set, skipped) = tempo_set(&beats(spec));
        assert_eq!((anchors(&set), skipped), (expected.to_vec(), 0));
    }

    #[test]
    fn no_beats_no_anchors() {
        assert!(tempo_set(&[]).0.is_empty());
    }

    #[test]
    fn beats_with_no_tempo_are_left_out_and_counted() {
        let (set, skipped) = tempo_set(&beats(&[
            (0, 1, 0),
            (500, 2, 12_000),
            (1_000, 3, 12_000),
            (1_500, 4, 0),
        ]));
        assert_eq!((anchors(&set), skipped), (vec![(0.5, 120.0, 2)], 2));
    }

    #[test]
    fn hundredths_of_a_bpm_survive_f32() {
        for centi in 2_000..=99_999_u32 {
            let bpm = music_facts::Bpm::from_f32(centi as f32 / 100.0).unwrap();
            assert_eq!(bpm.as_hundredths(), centi);
        }
    }

    /// Rebuilds beat `time_ms` from the set, written apart from the reader: the last anchor at
    /// or before it, as many of its beats on as is nearest. `(error in ms, bar position)`.
    fn rebuilt(set: &TempoSet, time_ms: u32) -> (f64, u8) {
        let at_ms = |a: &TempoAnchor| (a.inizio_seconds * 1000.0).round();
        let t = f64::from(time_ms);
        let anchor = set
            .anchors()
            .iter()
            .rev()
            .find(|a| at_ms(a) <= t)
            .expect("an anchor at or before every beat");
        let centi = (anchor.bpm.unwrap() * 100.0).round();
        let beat_ms = 6_000_000.0 / f64::from(centi);
        let on = ((t - at_ms(anchor)) / beat_ms).round();
        let position = (i64::from(anchor.beat_in_bar()) - 1 + on as i64) % 4 + 1;
        ((at_ms(anchor) + on * beat_ms - t).abs(), position as u8)
    }

    /// How a generated grid differs from a perfect one.
    #[derive(Clone, Copy, Debug)]
    struct Wobble {
        /// Each beat's time is off by -1, 0 or +1 ms, as a whole-millisecond stick may be.
        jitter: bool,
        /// Now and then the bar position skips a beat.
        bar_breaks: bool,
        /// The beats are spaced by a tempo up to 0.4 hundredths of a BPM from the stored one.
        drift: bool,
    }

    /// `(centi, beats, noise per beat, drift in hundredths)` sections one after the other.
    type Sections = Vec<(u32, usize, Vec<u8>, f64)>;

    fn sections() -> impl Strategy<Value = Sections> {
        prop::collection::vec(
            (
                6_000u32..=20_000,
                1usize..40,
                prop::collection::vec(0u8..4, 40),
                -0.4f64..=0.4,
            ),
            1..5,
        )
    }

    fn make_beats(start: u32, first_bar: u16, sections: Sections, wobble: Wobble) -> Vec<Beat> {
        let mut out = Vec::new();
        let (mut exact, mut bar) = (f64::from(start), first_bar);
        for (centi, count, noise, drift) in sections {
            let spacing = 6_000_000.0 / (f64::from(centi) + if wobble.drift { drift } else { 0.0 });
            for &n in noise.iter().take(count) {
                let jitter = match n {
                    0 if wobble.jitter => -1.0,
                    1 if wobble.jitter => 1.0,
                    _ => 0.0,
                };
                if n == 2 && wobble.bar_breaks {
                    bar = bar % 4 + 1;
                }
                let time = (exact + jitter).round().max(0.0) as u32;
                out.push(Beat::new(
                    BeatInBar::new(bar).unwrap(),
                    Bpm::from_centi(centi),
                    Millis::new(time),
                ));
                exact += spacing;
                bar = bar % 4 + 1;
            }
        }
        out
    }

    fn assert_rebuilt(grid: &[Beat]) -> Result<(), TestCaseError> {
        let (set, skipped) = tempo_set(grid);
        prop_assert_eq!(skipped, 0);
        // The beats before the first downbeat are not described (see `tempo_set`).
        let from = grid
            .iter()
            .position(|b| b.bar_position().number() == 1)
            .unwrap_or(0);
        for beat in &grid[from..] {
            let (error, position) = rebuilt(&set, beat.time().get());
            prop_assert!(
                error <= 1.0,
                "beat at {} ms is {error} ms off",
                beat.time().get()
            );
            prop_assert_eq!(u16::from(position), beat.bar_position().number());
        }
        Ok(())
    }

    proptest! {
        /// Every beat is rebuilt from the TempoSet within 1 ms, on its bar position, however
        /// the grid wobbles: jitter, bar breaks and a tempo that is not the stored one.
        #[test]
        fn every_beat_is_rebuilt_within_a_millisecond(
            start in 0u32..5_000,
            first_bar in 1u16..=4,
            sections in sections(),
        ) {
            let wobble = Wobble { jitter: true, bar_breaks: true, drift: true };
            assert_rebuilt(&make_beats(start, first_bar, sections, wobble))?;
        }

        /// The same for a grid that only drifts, over long sections, where the 1 ms rule is
        /// what adds anchors.
        #[test]
        fn a_drifting_grid_is_rebuilt_within_a_millisecond(
            start in 0u32..5_000,
            sections in sections(),
        ) {
            let wobble = Wobble { jitter: false, bar_breaks: false, drift: true };
            assert_rebuilt(&make_beats(start, 1, sections, wobble))?;
        }

        /// With no jitter, no bar breaks and the stored tempo as the real one, a beat is at
        /// most half a millisecond from the perfect grid, so the first anchor of a section
        /// rebuilds all of it: one anchor per tempo section, never more.
        #[test]
        fn a_perfect_grid_has_one_anchor_per_tempo_section(
            start in 0u32..5_000,
            first_bar in 1u16..=4,
            sections in sections(),
        ) {
            prop_assume!(sections.windows(2).all(|pair| pair[0].0 != pair[1].0));
            // The first section keeps a beat after the beats before its first downbeat.
            prop_assume!(sections[0].1 >= 4);
            let count = sections.len();
            let wobble = Wobble { jitter: false, bar_breaks: false, drift: false };
            let (set, _) = tempo_set(&make_beats(start, first_bar, sections, wobble));
            prop_assert_eq!(set.anchors().len(), count);
        }
    }
}
