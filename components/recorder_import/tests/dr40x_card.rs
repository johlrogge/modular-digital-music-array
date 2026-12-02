//! `group_chains` over a real card: the DR-40X listing of 2026-12-01 (read on stage2, read-only).
//!
//! The fixture is the listing as the spike wrote it: name, size, modification time, duration.
//! Each `CardFile` is built from it the way a scan builds it from the card. The audio is the
//! listed duration at 576 bytes a millisecond (96 kHz, 6-byte frames: a whole number of frames
//! for a whole number of milliseconds); the file is that and the 44-byte header, unless it is
//! bigger, in which case the rest is chunks after the audio (260309_0094.wav's `cue ` chunk) and
//! the file was edited.

use chrono::Duration;
use pretty_assertions::assert_eq;
use recorder_import::riff::testing::DR40X_FORMAT as FORMAT;
use recorder_import::{group_chains, CardFile, Chain, ChainRules, RecorderProfile, RecorderTime};
use std::time::{Duration as StdDuration, UNIX_EPOCH};

const PROFILE: RecorderProfile = RecorderProfile::Dr40x;

/// The DR-40X's own rules, from its profile.
fn rules() -> ChainRules {
    PROFILE.rules()
}
const HEADER: u64 = 44;
const BYTES_PER_MILLISECOND: u64 = 576;

struct Listed {
    file: CardFile,
    listed_duration: Duration,
}

fn listing() -> Vec<Listed> {
    include_str!("fixtures/dr40x-card-listing-2026-12-01.txt")
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| {
            let fields: Vec<&str> = line.split('|').collect();
            let [name, size, epoch, _utc, seconds] = fields[..] else {
                panic!("not a listing line: {line}");
            };
            let size: u64 = size.parse().unwrap();
            let milliseconds = (seconds.parse::<f64>().unwrap() * 1000.0).round() as u64;
            let data_size = milliseconds * BYTES_PER_MILLISECOND;
            assert!(
                size - HEADER >= data_size,
                "{name}: the audio is bigger than the file"
            );
            let modified = RecorderTime::from_system_time(
                UNIX_EPOCH + StdDuration::from_secs(epoch.parse().unwrap()),
            )
            .unwrap();
            let file = CardFile {
                name: PROFILE.parse_take_name(name).expect(name),
                format: FORMAT,
                data_size,
                file_len: size,
                modified,
                edited: size - HEADER != data_size,
            };
            Listed {
                file,
                listed_duration: Duration::milliseconds(milliseconds as i64),
            }
        })
        .collect()
}

fn files() -> Vec<CardFile> {
    listing().into_iter().map(|listed| listed.file).collect()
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

#[test]
fn the_listing_is_read_as_the_card_says() {
    let listing = listing();
    assert_eq!(listing.len(), 63);
    for Listed {
        file,
        listed_duration,
    } in &listing
    {
        assert_eq!(file.duration(), *listed_duration, "{}", file.name);
    }
    // The one edited file: more file than audio, and the audio is the split size.
    let edited: Vec<_> = listing.iter().filter(|l| l.file.edited).collect();
    assert_eq!(edited.len(), 1);
    assert_eq!(edited[0].file.name.file_name(), "260309_0094.wav");
    assert_eq!(edited[0].file.data_size, 2_146_404_096);
    assert_eq!(edited[0].file.file_len, 2_146_408_520);
}

#[test]
fn a_file_is_full_when_its_audio_is_the_split_size() {
    let full: Vec<u32> = files()
        .iter()
        .filter(|file| file.is_full(&rules()))
        .map(|file| file.name.sequence.get())
        .collect();
    assert_eq!(
        full,
        [
            90, 92, 94, 96, 98, 99, 100, 101, 102, 103, 104, 109, 114, 115, 118, 212, 213, 217,
            219, 220, 223, 225, 226, 227, 228, 230, 232, 236, 243, 250
        ]
    );
}

#[test]
fn the_name_date_is_the_start_date_for_every_file_whose_time_can_be_trusted() {
    for file in files().iter().filter(|file| !file.edited) {
        assert_eq!(
            file.started().unwrap().date(),
            file.name.date,
            "{}",
            file.name
        );
    }
}

#[test]
fn the_card_groups_into_the_recordings_it_holds() {
    let chains = group_chains(&rules(), &files());
    assert_eq!(
        sequences(&chains),
        [
            vec![88],
            vec![89],
            vec![90, 91],
            vec![92, 93],
            vec![94, 95],
            vec![96, 97],
            vec![98, 99, 100, 101, 102, 103, 104, 105],
            vec![106],
            vec![107],
            vec![108],
            vec![109, 110],
            vec![111],
            vec![114, 115, 116],
            vec![117],
            vec![118],
            vec![212, 213, 214],
            vec![215],
            vec![216],
            vec![217, 218],
            vec![219, 220, 221],
            vec![222],
            vec![223, 224],
            vec![225, 226, 227, 228, 229],
            vec![230, 231],
            vec![232, 233],
            vec![234],
            vec![235],
            vec![236, 237],
            vec![243, 244],
            vec![245],
            vec![248],
            vec![249],
            vec![250, 251],
            vec![252],
        ]
    );
}

#[test]
fn the_chains_that_cross_midnight_are_joined() {
    let chains = group_chains(&rules(), &files());
    let chain_of = |sequence: u32| -> &Chain {
        chains
            .iter()
            .find(|chain| {
                chain
                    .parts()
                    .iter()
                    .any(|p| p.name.sequence.get() == sequence)
            })
            .unwrap()
    };
    // 260314_0099 ends at 00:13:44 on the 15th and 260315_0100 continues it, under the next date.
    let eight = chain_of(99);
    assert_eq!(eight.first().name.file_name(), "260314_0098.wav");
    assert_eq!(eight.last().name.file_name(), "260315_0105.wav");
    // 0092 → 0093 crosses midnight too, 0228 → 0229 as well (the night the clocks went back).
    assert_eq!(chain_of(93).first().name.file_name(), "260308_0092.wav");
    assert_eq!(chain_of(229).first().name.file_name(), "261024_0225.wav");
}

#[test]
fn only_the_chain_whose_next_take_was_deleted_is_cut_short() {
    let cut_short: Vec<Vec<u32>> = group_chains(&rules(), &files())
        .iter()
        .filter(|chain| chain.continuation_missing())
        .map(|chain| {
            chain
                .parts()
                .iter()
                .map(|p| p.name.sequence.get())
                .collect()
        })
        .collect();
    // 0118 is full and 0119 is among the deleted takes (0119 to 0211 are not on the card).
    assert_eq!(cut_short, [vec![118]]);
}

/// 260309_0094.wav and 260310_0095.wav: the split is proved by everything but the time.
///
/// 0094 is full, 0095 is the next number, and its name date is the day after 0094's. By 0095's
/// own time it started at 00:06:47 on the 10th, so 0094 started at 23:04:40 on the 9th: the date
/// in its name. But a `cue ` chunk was written to 0094 on the 11th, which moved its modification
/// time to 22:23 that evening, two days after the recording ended. Believing that time would
/// say 0094 ended after 0095 started, so the time is not believed for an edited file.
#[test]
fn the_edited_take_is_joined_to_its_continuation_by_everything_but_its_time() {
    let all = files();
    let at = |name: &str| -> CardFile {
        all.iter()
            .find(|file| file.name.file_name() == name)
            .unwrap()
            .clone()
    };
    let edited = at("260309_0094.wav");
    let continuation = at("260310_0095.wav");
    assert!(edited.edited && !continuation.edited);

    // The recording it was: started where its continuation says it ended.
    let started = continuation
        .started()
        .unwrap()
        .checked_sub(edited.duration())
        .unwrap();
    assert_eq!(
        started.naive().format("%Y-%m-%d %H:%M:%S").to_string(),
        "2026-03-09 23:04:40"
    );
    assert_eq!(
        started.date(),
        edited.name.date,
        "the name date is the start date"
    );

    let joined = group_chains(&rules(), &[edited.clone(), continuation.clone()]);
    assert_eq!(sequences(&joined), [[94, 95]]);

    // Had the edited time been believed, the pair would be told apart (the veto sees an
    // overlap of two days).
    let believed = CardFile {
        edited: false,
        ..edited
    };
    assert_eq!(
        sequences(&group_chains(&rules(), &[believed, continuation])),
        [[94], [95]]
    );
}

/// The gaps of every join with trustworthy times: within a couple of seconds either way, except
/// one that is 26.8 s late, the last file of the eight. That is why a late stamp is not evidence
/// against a join and the rule only vetoes overlaps and a number reused an hour later.
#[test]
fn the_gaps_inside_the_chains_pass_the_veto_and_the_guard() {
    let mut gaps = Vec::new();
    for chain in group_chains(&rules(), &files()) {
        for pair in chain.parts().windows(2) {
            if let (Some(ended), Some(started)) = (pair[0].ended(), pair[1].started()) {
                gaps.push((pair[1].name.file_name(), started.since(ended)));
            }
        }
    }
    assert_eq!(gaps.len(), 28, "joins whose times can be trusted");
    let (worst_name, worst) = gaps.iter().max_by_key(|(_, gap)| *gap).unwrap();
    assert_eq!(worst_name, "260315_0105.wav");
    assert!(
        *worst > Duration::seconds(26) && *worst < Duration::seconds(27),
        "{worst}"
    );
    for (name, gap) in &gaps {
        assert!(*gap >= -rules().max_overlap, "{name}: {gap}");
        assert!(*gap <= rules().reuse_guard, "{name}: {gap}");
        if name != "260315_0105.wav" {
            assert!(gap.abs() < Duration::milliseconds(2000), "{name}: {gap}");
        }
    }
}
