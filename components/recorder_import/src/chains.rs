//! Joining the files a recorder split back into the takes they were (ADR-039 §6.4).
//!
//! A recorder that reaches its file size limit closes the file and opens the next sequence
//! number with no gap in the audio. Nothing on the card says so: the files are told apart from
//! separate recordings by what the split leaves behind. A file continues the one before it when
//! all of these hold:
//!
//! 1. its sequence number is the next one;
//! 2. the file before it is **full**: the size of its audio (the `data` chunk, not the file) is
//!    exactly the recorder's split size, because that is why the recorder opened this file;
//! 3. the audio format is the same;
//! 4. its name date is the same day as the file before it or the next: the date is the day a
//!    file was started, so a take that crosses midnight continues under the next date. A gap of
//!    more than a day is never a continuation;
//! 5. where both files' modification times are trustworthy, the file does not start before the
//!    one before it ended (the overlap veto, with a few seconds of slack for the two-second
//!    resolution of each time) and not more than the reuse guard after it (an hour).
//!
//! Rule 5 decides nothing positively: it only vetoes. Sequence, fullness, format and date
//! decide, because a final part's modification time can be late by any amount (one is 27 s
//! late on the measured card). Rule 5 is skipped for an **edited** file (one with chunks after
//! its audio): what edited it also changed its modification time, so the time says nothing about
//! the recording. The other rules still hold for it, which is how a take whose end was lost to an
//! edit is still joined to its continuation.
//!
//! All time arithmetic is on the recorder's naive wall clock ([`crate::time`]): it has no
//! daylight saving, so a recording across the night the clocks change joins like any other.
//!
//! **Inherent ambiguity.** A recording that stops exactly at the split size, followed within the
//! reuse guard by a separate recording that is the next number, looks like a split. Both are
//! near-impossible to make by hand (the split is a 62-minute take to the byte) and the manual
//! join and unjoin of a later slice covers it.

use crate::card::CardFile;
use crate::profile::ChainRules;
use chrono::Duration;
use serde::{Deserialize, Serialize};

/// One or more takes that are one continuous recording, in order. Never empty, also when read
/// from the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawChain")]
pub struct Chain {
    parts: Vec<CardFile>,
    /// The last part is full, so the recorder opened another file that is not on the card (a
    /// deleted take, or a card that ends there). The recording is cut short.
    continuation_missing: bool,
}

/// A chain as it is on the wire, before the check that it has a part.
#[derive(Deserialize)]
struct RawChain {
    parts: Vec<CardFile>,
    continuation_missing: bool,
}

impl TryFrom<RawChain> for Chain {
    type Error = &'static str;

    fn try_from(raw: RawChain) -> Result<Self, Self::Error> {
        if raw.parts.is_empty() {
            return Err("a chain has at least one part");
        }
        Ok(Self {
            parts: raw.parts,
            continuation_missing: raw.continuation_missing,
        })
    }
}

impl Chain {
    /// The takes, first to last. Never empty.
    pub fn parts(&self) -> &[CardFile] {
        &self.parts
    }

    pub fn first(&self) -> &CardFile {
        &self.parts[0]
    }

    pub fn last(&self) -> &CardFile {
        &self.parts[self.parts.len() - 1]
    }

    /// How long the whole recording plays.
    pub fn duration(&self) -> Duration {
        self.parts.iter().map(CardFile::duration).sum()
    }

    pub fn continuation_missing(&self) -> bool {
        self.continuation_missing
    }
}

/// Whether `next` continues `previous`.
fn continues(rules: &ChainRules, previous: &CardFile, next: &CardFile) -> bool {
    let follows = previous.name.sequence.next() == Some(next.name.sequence);
    let days = (next.name.date - previous.name.date).num_days();
    let times_allow = match (previous.ended(), next.started()) {
        (Some(ended), Some(started)) => {
            let gap = started.since(ended);
            gap >= -rules.max_overlap && gap <= rules.reuse_guard
        }
        // An edited file: no evidence either way.
        _ => true,
    };
    follows
        && previous.is_full(rules)
        && previous.format == next.format
        && (0..=1).contains(&days)
        && times_allow
}

/// The files of one card as the recordings they are: split chains joined, every other file a
/// chain of one. Ordered by sequence number, whatever the order of `files`; every file is in
/// exactly one chain.
pub fn group_chains(rules: &ChainRules, files: &[CardFile]) -> Vec<Chain> {
    let mut ordered: Vec<&CardFile> = files.iter().collect();
    ordered.sort_by_key(|file| file.name);
    let mut chains: Vec<Vec<CardFile>> = Vec::new();
    for file in ordered {
        match chains.last_mut() {
            Some(chain)
                if chain
                    .last()
                    .is_some_and(|last| continues(rules, last, file)) =>
            {
                chain.push(file.clone())
            }
            _ => chains.push(vec![file.clone()]),
        }
    }
    chains
        .into_iter()
        .map(|parts| Chain {
            continuation_missing: parts.last().is_some_and(|last| last.is_full(rules)),
            parts,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{RecorderProfile, Sequence, TakeName};
    use crate::riff::testing::DR40X_FORMAT as FORMAT;
    use crate::time::RecorderTime;
    use chrono::{NaiveDate, NaiveDateTime};
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;

    const PROFILE: RecorderProfile = RecorderProfile::Dr40x;
    const BYTES_PER_SECOND: u64 = 576_000;

    /// The grouping under a recorder's own rules, as the tests below (which build files of the
    /// recorder's real split size) mean it. The small-rules tests call the real one.
    fn group_chains(profile: RecorderProfile, files: &[CardFile]) -> Vec<Chain> {
        super::group_chains(&profile.rules(), files)
    }

    fn plus(time: RecorderTime, duration: Duration) -> RecorderTime {
        time.checked_add(duration).expect("in range")
    }

    /// A take of `audio_seconds`' audio (the split size when `full`) that started at `started`
    /// on the recorder's clock; its name carries the start date.
    fn take(sequence: u32, started: RecorderTime, full: bool, audio_seconds: i64) -> CardFile {
        let data_size = if full {
            PROFILE.rules().split_data_size
        } else {
            audio_seconds as u64 * BYTES_PER_SECOND
        };
        let mut file = CardFile {
            name: TakeName {
                sequence: Sequence::new(sequence),
                date: started.date(),
            },
            format: FORMAT,
            data_size,
            file_len: data_size + 44,
            modified: started,
            edited: false,
        };
        file.modified = plus(started, file.duration());
        file
    }

    fn on(date: (i32, u32, u32), hour: u32, minute: u32) -> RecorderTime {
        let (year, month, day) = date;
        RecorderTime::new(
            NaiveDate::from_ymd_opt(year, month, day)
                .unwrap()
                .and_hms_opt(hour, minute, 0)
                .unwrap(),
        )
    }

    fn at(day: u32, hour: u32, minute: u32) -> RecorderTime {
        on((2026, 3, day), hour, minute)
    }

    fn sequences(chains: &[Chain]) -> Vec<Vec<u32>> {
        chains
            .iter()
            .map(|chain| {
                chain
                    .parts()
                    .iter()
                    .map(|p| p.name.sequence.get())
                    .collect()
            })
            .collect()
    }

    /// The part after `previous`, started when `previous` ended.
    fn next_of(previous: &CardFile, full: bool, audio_seconds: i64) -> CardFile {
        take(
            previous.name.sequence.get() + 1,
            previous.modified,
            full,
            audio_seconds,
        )
    }

    fn starting_at(sequence: u32, started: RecorderTime, audio_seconds: i64) -> CardFile {
        take(sequence, started, false, audio_seconds)
    }

    #[test]
    fn a_full_file_and_the_next_that_starts_where_it_ended_are_one_recording() {
        let first = take(90, at(2, 22, 15), true, 0);
        let second = next_of(&first, false, 515);
        let chains = group_chains(PROFILE, &[second, first]);
        assert_eq!(sequences(&chains), [[90, 91]]);
        assert!(!chains[0].continuation_missing());
        assert_eq!(chains[0].first().name.sequence, Sequence::new(90));
        assert_eq!(chains[0].last().name.sequence, Sequence::new(91));
        assert_eq!(
            chains[0].duration(),
            Duration::milliseconds(3_726_396 + 515_000)
        );
    }

    #[test]
    fn a_take_that_ends_short_is_not_continued_by_the_next_number() {
        let first = take(88, at(2, 22, 0), false, 499);
        let second = take(89, first.modified, false, 8);
        assert_eq!(
            sequences(&group_chains(PROFILE, &[first, second])),
            [[88], [89]]
        );
    }

    #[test]
    fn a_gap_in_the_numbers_ends_a_chain_and_marks_it_cut_short() {
        let first = take(118, at(29, 11, 0), true, 0);
        let after_gap = take(212, at(8, 23, 0), false, 60);
        let chains = group_chains(PROFILE, &[first, after_gap]);
        assert_eq!(sequences(&chains), [[118], [212]]);
        assert!(chains[0].continuation_missing());
        assert!(!chains[1].continuation_missing());
    }

    #[test]
    fn a_different_format_is_not_a_continuation() {
        let first = take(1, at(2, 22, 0), true, 0);
        let mut second = next_of(&first, false, 60);
        second.format.sample_rate = 48_000;
        assert_eq!(
            sequences(&group_chains(PROFILE, &[first, second])),
            [[1], [2]]
        );
    }

    #[test]
    fn a_file_that_starts_before_the_one_before_it_ended_is_not_its_continuation() {
        let first = take(1, at(2, 22, 0), true, 0);
        for early in [Duration::seconds(5), Duration::minutes(5)] {
            let second = take(2, plus(first.modified, -early), false, 60);
            assert_eq!(
                sequences(&group_chains(PROFILE, &[first.clone(), second])),
                [[1], [2]],
                "{early}"
            );
        }
    }

    #[test]
    fn the_resolution_of_two_clocks_is_four_seconds_of_slack_either_way() {
        let first = take(1, at(2, 22, 0), true, 0);
        for slop in [-4, -2, 0, 2, 4, 27] {
            let second = take(2, plus(first.modified, Duration::seconds(slop)), false, 60);
            assert_eq!(
                sequences(&group_chains(PROFILE, &[first.clone(), second])),
                [[1, 2]],
                "{slop}"
            );
        }
    }

    #[test]
    fn a_late_final_part_is_still_a_continuation_until_the_reuse_guard() {
        // The last file of a set can be stamped late (the measured card has +26.8 s).
        let first = take(1, at(2, 22, 0), true, 0);
        for late in [Duration::seconds(27), Duration::minutes(30)] {
            let second = take(2, plus(first.modified, late), false, 60);
            assert_eq!(
                sequences(&group_chains(PROFILE, &[first.clone(), second])),
                [[1, 2]],
                "{late}"
            );
        }
        let reused = take(2, plus(first.modified, Duration::minutes(61)), false, 60);
        assert_eq!(
            sequences(&group_chains(PROFILE, &[first, reused])),
            [[1], [2]]
        );
    }

    #[test]
    fn the_continuation_may_be_dated_the_next_day_but_not_later() {
        // Started 23:20 on the 2nd: the continuation starts after midnight, dated the 3rd.
        let first = take(1, at(2, 23, 20), true, 0);
        let second = next_of(&first, false, 60);
        assert_eq!(
            second.name.date,
            NaiveDate::from_ymd_opt(2026, 3, 3).unwrap()
        );
        assert_eq!(
            sequences(&group_chains(PROFILE, &[first.clone(), second.clone()])),
            [[1, 2]]
        );
        // Two days after: never, whatever the clocks say.
        let mut later = second;
        later.name.date = NaiveDate::from_ymd_opt(2026, 3, 4).unwrap();
        assert_eq!(
            sequences(&group_chains(PROFILE, &[first, later])),
            [[1], [2]]
        );
    }

    #[test]
    fn a_continuation_dated_before_its_predecessor_is_not_one() {
        let first = take(1, at(3, 22, 0), true, 0);
        let mut second = next_of(&first, false, 60);
        second.name.date = NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
        assert_eq!(
            sequences(&group_chains(PROFILE, &[first, second])),
            [[1], [2]]
        );
    }

    #[test]
    fn an_edited_file_is_joined_without_its_modification_time() {
        // The first file was edited long after the recording (its cue chunk): its time is days
        // late, which would split it from its continuation if it were believed.
        let mut first = take(94, at(9, 23, 4), true, 0);
        let second = next_of(&first, false, 768);
        first.edited = true;
        first.modified = plus(first.modified, Duration::days(2));
        first.file_len += 4424;
        assert_eq!(
            sequences(&group_chains(PROFILE, &[first.clone(), second.clone()])),
            [[94, 95]]
        );

        // The same, edited the other way round.
        let mut edited_second = second;
        edited_second.edited = true;
        edited_second.modified = plus(edited_second.modified, Duration::days(2));
        let intact_first = take(94, at(9, 23, 4), true, 0);
        assert_eq!(
            sequences(&group_chains(PROFILE, &[intact_first, edited_second])),
            [[94, 95]]
        );
    }

    #[test]
    fn an_edited_file_still_has_to_be_full_numbered_and_dated_to_continue() {
        let mut first = take(94, at(9, 23, 4), false, 3000);
        first.edited = true;
        let second = take(95, at(10, 0, 6), false, 768);
        assert_eq!(
            sequences(&group_chains(PROFILE, &[first, second])),
            [[94], [95]]
        );
    }

    #[test]
    fn the_order_of_the_input_does_not_matter_and_nothing_is_lost() {
        let a = take(1, at(2, 22, 0), true, 0);
        let b = next_of(&a, true, 0);
        let c = next_of(&b, false, 60);
        let d = take(9, at(5, 12, 0), false, 60);
        let forward = group_chains(PROFILE, &[a.clone(), b.clone(), c.clone(), d.clone()]);
        let shuffled = group_chains(PROFILE, &[d, c, a, b]);
        assert_eq!(forward, shuffled);
        assert_eq!(sequences(&forward), [vec![1, 2, 3], vec![9]]);
    }

    #[test]
    fn no_files_are_no_chains() {
        assert_eq!(group_chains(PROFILE, &[]), []);
    }

    // The nights the clocks change in 2026 (Sweden: 29 March at 02:00 and 25 October at 03:00).
    // The recorder's clock has no daylight saving, so its readings run straight through them:
    // a take across the night joins like any other, and no hour is lost or gained.

    #[test]
    fn a_recording_across_the_spring_forward_night_is_joined() {
        // Started 01:30 on 29 March, ran to 02:32 (an hour the Swedish wall clock skips) and
        // continued into 03:34.
        let first = take(117, on((2026, 3, 29), 1, 30), true, 0);
        let second = next_of(&first, true, 0);
        let third = next_of(&second, false, 600);
        assert_eq!(
            first.modified.naive().to_string(),
            "2026-03-29 02:32:06.396"
        );
        let chains = group_chains(PROFILE, &[first, second, third]);
        assert_eq!(sequences(&chains), [[117, 118, 119]]);
    }

    #[test]
    fn a_recording_across_the_fall_back_night_is_joined() {
        // The 25 October hour that happens twice: 02:00 to 03:00 CEST then again CET.
        let first = take(228, on((2026, 10, 25), 1, 30), true, 0);
        let second = next_of(&first, true, 0);
        let third = next_of(&second, false, 600);
        assert_eq!(
            second.modified.naive().to_string(),
            "2026-10-25 03:34:12.792"
        );
        let chains = group_chains(PROFILE, &[first, second, third]);
        assert_eq!(sequences(&chains), [[228, 229, 230]]);
    }

    #[test]
    fn the_nights_the_clocks_change_do_not_make_a_false_gap_or_overlap() {
        // Joined at the 2 s jitter limit on both nights: the veto and the guard see wall-clock
        // differences only.
        for date in [(2026, 3, 29), (2026, 10, 25)] {
            let first = take(1, on(date, 1, 59), true, 0);
            let before = RecorderTime::new(
                NaiveDateTime::parse_from_str(
                    &format!("{}-{:02}-{:02} 03:01:06", date.0, date.1, date.2),
                    "%Y-%m-%d %H:%M:%S",
                )
                .unwrap(),
            );
            // `first` ends about 03:01:06.4; the next starts at that wall-clock reading.
            let second = starting_at(2, before, 60);
            assert_eq!(
                sequences(&group_chains(PROFILE, &[first, second])),
                [[1, 2]],
                "{date:?}"
            );
        }
    }

    // The property: the grouping recovers exactly the takes a recorder would have written.

    #[derive(Debug, Clone)]
    struct Recording {
        /// Sequence numbers skipped before this recording (deleted takes).
        skipped: u32,
        /// Full parts before the last one.
        full_parts: usize,
        last_seconds: i64,
        /// The recording stopped exactly at the split size: its last part is full too.
        exact_split_last: bool,
        /// Minutes after the previous recording ended.
        pause_minutes: i64,
        /// Per part: edited afterwards, so its time is days late.
        edited: Vec<bool>,
        /// Per part: seconds the stamp is off, within the two-second resolution.
        jitter: Vec<i64>,
        /// Seconds the last part's stamp is late.
        late_final: i64,
    }

    fn recording() -> impl Strategy<Value = Recording> {
        (
            0u32..3,
            0usize..4,
            1i64..3600,
            any::<bool>(),
            10i64..2000,
            proptest::collection::vec(any::<bool>(), 6),
            proptest::collection::vec(-2i64..=2, 6),
            0i64..1800,
        )
            .prop_map(
                |(
                    skipped,
                    full_parts,
                    last_seconds,
                    exact_split_last,
                    pause_minutes,
                    edited,
                    jitter,
                    late_final,
                )| Recording {
                    skipped,
                    full_parts,
                    last_seconds,
                    exact_split_last,
                    pause_minutes,
                    edited,
                    jitter,
                    late_final,
                },
            )
    }

    /// The files such recordings leave on a card, and the sequences each recording has.
    fn card_of(recordings: &[Recording]) -> (Vec<CardFile>, Vec<Vec<u32>>) {
        let mut files = Vec::new();
        let mut expected = Vec::new();
        let mut sequence = 1;
        let mut clock = at(1, 12, 0);
        // Whether the previous recording stopped at the split, and was edited at its end.
        let mut open_end: Option<bool> = None;
        for recording in recordings {
            sequence += recording.skipped;
            let consecutive = recording.skipped == 0;
            let mut pause = recording.pause_minutes;
            if let (Some(previous_edited), true) = (open_end, consecutive) {
                // A recording that stopped exactly at the split, then the next number: the
                // reuse guard separates them if both times can be trusted, the date if not.
                // The pause must beat the guard (an hour) even after the late stamps of a
                // final part (up to half an hour on each side).
                let edited_involved = previous_edited || recording.edited[0];
                pause = pause.max(if edited_involved { 3 * 24 * 60 } else { 95 });
            }
            clock = plus(clock, Duration::minutes(pause));
            let part_count = recording.full_parts + 1;
            let mut parts = Vec::new();
            for index in 0..part_count {
                let last = index + 1 == part_count;
                let full = !last || recording.exact_split_last;
                let mut part = take(sequence, clock, full, recording.last_seconds);
                clock = part.modified;
                if recording.edited[index] {
                    part.edited = true;
                    part.file_len += 4424;
                    part.modified = plus(part.modified, Duration::days(2));
                } else {
                    part.modified = plus(part.modified, Duration::seconds(recording.jitter[index]));
                    if last {
                        part.modified =
                            plus(part.modified, Duration::seconds(recording.late_final));
                    }
                }
                parts.push(part);
                sequence += 1;
            }
            open_end = recording
                .exact_split_last
                .then(|| recording.edited[part_count - 1]);
            expected.push(parts.iter().map(|p| p.name.sequence.get()).collect());
            files.extend(parts);
        }
        (files, expected)
    }

    proptest! {
        #[test]
        fn the_takes_a_recorder_wrote_are_recovered_exactly(
            recordings in proptest::collection::vec(recording(), 0..8),
            seed in any::<u64>(),
        ) {
            let (mut files, expected) = card_of(&recordings);
            // The order the card lists them in is not the sequence order.
            let len = files.len().max(1) as u64;
            files.rotate_left((seed % len) as usize);
            prop_assert_eq!(sequences(&group_chains(PROFILE, &files)), expected);
        }

        #[test]
        fn every_file_is_in_exactly_one_chain_and_each_chain_is_consecutive_and_full(
            recordings in proptest::collection::vec(recording(), 0..8),
        ) {
            let (files, _) = card_of(&recordings);
            let chains = group_chains(PROFILE, &files);
            let total: usize = chains.iter().map(|c| c.parts().len()).sum();
            prop_assert_eq!(total, files.len());
            for chain in &chains {
                for pair in chain.parts().windows(2) {
                    prop_assert_eq!(pair[0].name.sequence.next(), Some(pair[1].name.sequence));
                    prop_assert!(pair[0].is_full(&PROFILE.rules()));
                }
                prop_assert!(!chain.parts().is_empty());
            }
        }

        #[test]
        fn a_chain_is_cut_short_exactly_when_its_last_part_is_full(
            recordings in proptest::collection::vec(recording(), 1..8),
        ) {
            let (files, _) = card_of(&recordings);
            for chain in group_chains(PROFILE, &files) {
                prop_assert_eq!(chain.continuation_missing(), chain.last().is_full(&PROFILE.rules()));
            }
        }
    }

    // Small rules and small files: real WAV files on a card, scanned and grouped under rules of a
    // few kilobytes, so no test needs a 2 GB file.

    const SMALL_SPLIT: usize = 28_800;
    /// 2026-03-14 12:00:00 on the recorder's clock.
    const NOON: u64 = 1_773_489_600;

    fn small_rules() -> ChainRules {
        ChainRules {
            split_data_size: SMALL_SPLIT as u64,
            ..PROFILE.rules()
        }
    }

    /// A card with one file per `(sequence, audio bytes, seconds after noon it was last written)`.
    fn small_card(files: &[(u32, usize, i64)]) -> Vec<CardFile> {
        use crate::card::scan_card;
        use crate::riff::testing::take as wav;
        use std::time::{Duration as StdDuration, UNIX_EPOCH};
        let card = tempfile::tempdir().unwrap();
        std::fs::create_dir(card.path().join("MUSIC")).unwrap();
        for (sequence, audio, seconds) in files {
            let path = card.path().join(format!("MUSIC/260314_{sequence:04}.wav"));
            std::fs::write(&path, wav(FORMAT, *audio).build()).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(UNIX_EPOCH + StdDuration::from_secs((NOON as i64 + seconds) as u64))
                .unwrap();
        }
        scan_card(card.path(), PROFILE).unwrap().files
    }

    #[test]
    fn two_full_files_and_a_tail_are_one_chain_under_small_rules() {
        let files = small_card(&[
            (1, SMALL_SPLIT, 0),
            (2, SMALL_SPLIT, 0),
            (3, SMALL_SPLIT / 2, 0),
        ]);
        let chains = super::group_chains(&small_rules(), &files);
        assert_eq!(sequences(&chains), [[1, 2, 3]]);
        assert!(!chains[0].continuation_missing());
        // Under the recorder's own rules the same files are not full: three recordings.
        assert_eq!(
            sequences(&super::group_chains(&PROFILE.rules(), &files)),
            [[1], [2], [3]]
        );
    }

    #[test]
    fn a_file_that_is_not_full_ends_a_chain_under_small_rules() {
        let files = small_card(&[
            (1, SMALL_SPLIT, 0),
            (2, SMALL_SPLIT - 6, 0),
            (3, SMALL_SPLIT / 2, 0),
        ]);
        assert_eq!(
            sequences(&super::group_chains(&small_rules(), &files)),
            [vec![1, 2], vec![3]]
        );
    }

    #[test]
    fn a_full_last_file_is_cut_short_under_small_rules() {
        let files = small_card(&[(1, SMALL_SPLIT, 0), (2, SMALL_SPLIT, 0)]);
        let chains = super::group_chains(&small_rules(), &files);
        assert_eq!(sequences(&chains), [[1, 2]]);
        assert!(chains[0].continuation_missing());
    }

    #[test]
    fn the_overlap_veto_and_the_reuse_guard_still_apply_under_small_rules() {
        let rules = small_rules();
        let overlap = small_card(&[(1, SMALL_SPLIT, 0), (2, SMALL_SPLIT / 2, -60)]);
        assert_eq!(
            sequences(&super::group_chains(&rules, &overlap)),
            [[1], [2]]
        );
        let reused = small_card(&[(1, SMALL_SPLIT, 0), (2, SMALL_SPLIT / 2, 2 * 3600)]);
        assert_eq!(sequences(&super::group_chains(&rules, &reused)), [[1], [2]]);
        // The rules are the ones that are given: a wider guard joins what the default would not.
        let wide = ChainRules {
            reuse_guard: Duration::hours(3),
            ..rules
        };
        assert_eq!(sequences(&super::group_chains(&wide, &reused)), [[1, 2]]);
    }

    #[test]
    fn a_chain_read_from_the_wire_has_a_part() {
        let first = take(1, at(2, 22, 0), true, 0);
        let chains = group_chains(PROFILE, &[first]);
        let json = serde_json::to_string(&chains[0]).unwrap();
        assert_eq!(serde_json::from_str::<Chain>(&json).unwrap(), chains[0]);
        let empty = r#"{"parts":[],"continuation_missing":false}"#;
        assert!(serde_json::from_str::<Chain>(empty).is_err());
    }
}
