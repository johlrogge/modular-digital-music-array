//! What an import has to do, worked out from the card and from what the library already knows
//! (ADR-039 §6.5, brief §1.4). Pure: nothing is read, copied or written here.
//!
//! The importer asks the library which takes it has (`ListTakes`) and hands the answer in as
//! `known`. A take is **known** when an import record of it exists for this card's file: the
//! same name, length and modification time. A known take is never copied again. A chain's
//! recording is found from its known parts, and a chain none of whose parts is in any recording
//! is a new recording; the importer mints its id when the first part is stored.
//!
//! **Recordings only grow.** After a part is stored the importer writes the chain's parts, in
//! order, if that extends what the recording has ([`PlannedChain::parts_to_write`]). Nothing is
//! ever removed from a recording here: joining and unjoining are a person's decision. A part
//! that fails stops its chain for the run, so the parts written never have a gap; the other
//! chains go on.

use crate::card::CardFile;
use crate::chains::group_chains;
use crate::profile::{ChainRules, TakeName};
use music_primitives::{CanonicalHash, RecordingId};
use recordings_facts::RecorderTime;
use std::collections::{BTreeSet, HashMap};
use storage_primitives::ByteSize;
use thiserror::Error;

/// What identifies one file of a card from one import to the next: its name, its length and when
/// it was last written. Not its content: telling a known take needs no read of the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TakeKey {
    pub name: TakeName,
    pub file_len: u64,
    pub modified: RecorderTime,
}

impl TakeKey {
    pub fn of(file: &CardFile) -> Self {
        Self {
            name: file.name,
            file_len: file.file_len,
            modified: file.modified,
        }
    }
}

/// A take the library has an import of, and the recordings that hold it. More than one recording
/// is a conflict for a person to resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownTake {
    pub take: CanonicalHash,
    pub recordings: Vec<RecordingId>,
}

/// Which recording a chain belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Assignment {
    /// None of its parts is in a recording: one is made when the first part is stored.
    New,
    Existing(RecordingId),
    /// Its parts are in several recordings: the takes are still copied, no recording is touched,
    /// and the conflict is reported.
    Conflict(Vec<RecordingId>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartAction {
    /// Not imported before: copy, encode and store it.
    Copy,
    /// Already stored as this take: nothing to copy.
    Known(CanonicalHash),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedPart {
    pub file: CardFile,
    pub action: PartAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedChain {
    pub assignment: Assignment,
    /// The files of the chain, first to last.
    pub parts: Vec<PlannedPart>,
    /// The last part is full and no file continues it: the recording is cut short.
    pub continuation_missing: bool,
    /// The parts the recording has now (`Existing` only; empty otherwise).
    pub current_parts: Vec<CanonicalHash>,
}

impl PlannedChain {
    /// What to do about `recordings.parts` once `done`, the takes of the chain's first parts in
    /// order, are stored: see [`decide_parts`], which this is for the plan's own assignment.
    pub fn decide_parts(&self, done: &[CanonicalHash]) -> PartsDecision {
        decide_parts(&self.assignment, &self.current_parts, done)
    }

    /// The parts to write, if the decision is to write: `None` for nothing to add and for a
    /// chain that has diverged.
    pub fn parts_to_write(&self, done: &[CanonicalHash]) -> Option<Vec<CanonicalHash>> {
        match self.decide_parts(done) {
            PartsDecision::Write(parts) => Some(parts),
            PartsDecision::Nothing | PartsDecision::Diverged => None,
        }
    }
}

/// What a chain's stored parts say about its recording's `recordings.parts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartsDecision {
    /// State these parts: they extend the recording (or make it).
    Write(Vec<CanonicalHash>),
    /// Nothing to add yet (the recording has all of them, or the chain has none stored, or the
    /// chain is in conflict already and touches nothing).
    Nothing,
    /// The chain contradicts the recording: a take twice in the chain, or parts that are not the
    /// recording's first parts in order. A conflict for a person; the chain writes no more.
    Diverged,
}

/// The one rule for `recordings.parts`, for an assignment and current parts that are not the
/// plan's: the importer re-decides them while it runs, when a part turns out to be a take that a
/// recording holds already. A recording only grows, and never lists a take twice.
pub fn decide_parts(
    assignment: &Assignment,
    current: &[CanonicalHash],
    done: &[CanonicalHash],
) -> PartsDecision {
    if matches!(assignment, Assignment::Conflict(_)) {
        return PartsDecision::Nothing;
    }
    let mut seen = std::collections::HashSet::new();
    if !done.iter().all(|take| seen.insert(take)) {
        return PartsDecision::Diverged;
    }
    match assignment {
        Assignment::Conflict(_) => PartsDecision::Nothing,
        Assignment::New if done.is_empty() => PartsDecision::Nothing,
        Assignment::New => PartsDecision::Write(done.to_vec()),
        Assignment::Existing(_) if done.len() > current.len() && done.starts_with(current) => {
            PartsDecision::Write(done.to_vec())
        }
        Assignment::Existing(_) if current.starts_with(done) => PartsDecision::Nothing,
        Assignment::Existing(_) => PartsDecision::Diverged,
    }
}

/// The chains of a card, in sequence order, each with what is to be done to it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportPlan {
    pub chains: Vec<PlannedChain>,
}

impl ImportPlan {
    /// The parts to copy, in the order they are copied.
    pub fn copies(&self) -> impl Iterator<Item = &CardFile> {
        self.chains
            .iter()
            .flat_map(|chain| &chain.parts)
            .filter(|part| part.action == PartAction::Copy)
            .map(|part| &part.file)
    }
}

/// Plan the import of `files` under `rules`. `known` is what the library holds of this card's
/// imports; `recordings` is every recording's parts as the library has them.
pub fn plan_import(
    rules: &ChainRules,
    files: &[CardFile],
    known: &HashMap<TakeKey, KnownTake>,
    recordings: &HashMap<RecordingId, Vec<CanonicalHash>>,
) -> ImportPlan {
    let chains = group_chains(rules, files)
        .into_iter()
        .map(|chain| {
            let parts: Vec<PlannedPart> = chain
                .parts()
                .iter()
                .map(|file| PlannedPart {
                    action: match known.get(&TakeKey::of(file)) {
                        Some(known) => PartAction::Known(known.take.clone()),
                        None => PartAction::Copy,
                    },
                    file: file.clone(),
                })
                .collect();
            let owners: BTreeSet<RecordingId> = chain
                .parts()
                .iter()
                .filter_map(|file| known.get(&TakeKey::of(file)))
                .flat_map(|known| known.recordings.iter().copied())
                .collect();
            let assignment = match owners.len() {
                0 => Assignment::New,
                1 => Assignment::Existing(owners.iter().copied().next().expect("one owner")),
                _ => Assignment::Conflict(owners.into_iter().collect()),
            };
            let current_parts = match &assignment {
                Assignment::Existing(id) => recordings.get(id).cloned().unwrap_or_default(),
                Assignment::New | Assignment::Conflict(_) => Vec::new(),
            };
            PlannedChain {
                assignment,
                parts,
                continuation_missing: chain.continuation_missing(),
                current_parts,
            }
        })
        .collect();
    ImportPlan { chains }
}

/// No take of the card has this name: a selection of one recording found nothing.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("no take named {take} on the card")]
pub struct TakeNotOnCard {
    pub take: TakeName,
}

/// Keep only the chain that has `take` among its parts, whichever part it is: the recording the
/// take belongs to, every part of it in plan order. The chains are the planner's, so what joins
/// files into a recording is unchanged. A take no chain has is [`TakeNotOnCard`], never an empty
/// plan: a plan that copies nothing is what a recording that is imported already makes.
pub fn select_recording(plan: ImportPlan, take: &TakeName) -> Result<ImportPlan, TakeNotOnCard> {
    plan.chains
        .into_iter()
        .find(|chain| chain.parts.iter().any(|part| part.file.name == *take))
        .map(|chain| ImportPlan {
            chains: vec![chain],
        })
        .ok_or(TakeNotOnCard { take: *take })
}

/// Spare room on top of what the copies and the encode of the largest need.
const SPARE: u64 = 1 << 30;

/// The space an import needs, for the whole run to be refused up front when it is not there.
///
/// Each copy ends up as a FLAC of about three quarters of its size (per file, rounded down); the
/// import is two stages with a rendezvous between them, so staging holds at most the take being
/// finished (its WAV, its FLAC and its rebuilt WAV at once: 2.75 times its length) and one more
/// copy of 1 times (taken as four times the largest file in all); and a GiB is kept spare. An
/// import that copies nothing needs nothing.
pub fn space_needed(plan: &ImportPlan) -> ByteSize {
    let mut flacs: u128 = 0;
    let mut largest: Option<u64> = None;
    for file in plan.copies() {
        flacs += u128::from(file.file_len) * 3 / 4;
        largest = largest.max(Some(file.file_len));
    }
    let Some(largest) = largest else {
        return ByteSize::new(0);
    };
    ByteSize::new(u64::try_from(flacs).unwrap_or(u64::MAX))
        .saturating_add(ByteSize::new(largest).saturating_mul(4))
        .saturating_add(ByteSize::new(SPARE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Sequence;
    use crate::riff::testing::DR40X_FORMAT as FORMAT;
    use chrono::NaiveDate;
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;
    use uuid::Uuid;

    const SPLIT: u64 = 28_800;

    fn rules() -> ChainRules {
        ChainRules {
            split_data_size: SPLIT,
            ..crate::RecorderProfile::Dr40x.rules()
        }
    }

    fn date() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 3, 14).unwrap()
    }

    /// An edited file, so that only numbers, fullness, format and date join files (the stamps say
    /// nothing): the plan is about what is known, and the grouping has its own tests.
    fn file(sequence: u32, full: bool) -> CardFile {
        let data_size = if full { SPLIT } else { 1_000 };
        CardFile {
            name: TakeName {
                sequence: Sequence::new(sequence),
                date: date(),
            },
            format: FORMAT,
            data_size,
            file_len: data_size + 44,
            modified: RecorderTime::new(date().and_hms_opt(12, 0, 0).unwrap())
                .checked_add(chrono::Duration::seconds(i64::from(sequence)))
                .unwrap(),
            edited: true,
        }
    }

    fn hash_of(file: &CardFile) -> CanonicalHash {
        let n = u64::from(file.name.sequence.get()) * 1_000_000 + file.file_len;
        CanonicalHash::try_from(music_primitives::ContentHash::new(format!(
            "sha256:{n:064x}"
        )))
        .unwrap()
    }

    fn recording(n: u128) -> RecordingId {
        RecordingId::new(Uuid::from_u128(n))
    }

    fn known_of(file: &CardFile, recordings: &[RecordingId]) -> (TakeKey, KnownTake) {
        (
            TakeKey::of(file),
            KnownTake {
                take: hash_of(file),
                recordings: recordings.to_vec(),
            },
        )
    }

    /// The files of a card: per file, whether the recorder skipped a number before it and whether
    /// it is full.
    fn card(shape: &[(bool, bool)]) -> Vec<CardFile> {
        let mut sequence = 0;
        shape
            .iter()
            .map(|(skip, full)| {
                sequence += if *skip { 2 } else { 1 };
                file(sequence, *full)
            })
            .collect()
    }

    fn shape() -> impl Strategy<Value = Vec<(bool, bool)>> {
        proptest::collection::vec((any::<bool>(), any::<bool>()), 0..12)
    }

    /// The library, as the importer leaves it: what a run does, in the model.
    #[derive(Default)]
    struct World {
        known: HashMap<TakeKey, KnownTake>,
        recordings: HashMap<RecordingId, Vec<CanonicalHash>>,
        minted: u128,
        copies: Vec<TakeKey>,
        writes: usize,
    }

    impl World {
        fn plan(&self, files: &[CardFile]) -> ImportPlan {
            plan_import(&rules(), files, &self.known, &self.recordings)
        }

        /// Carry out `plan`. Part number `fail_at` (counted across chains) fails: its chain stops,
        /// the other chains go on.
        fn run(&mut self, plan: &ImportPlan, fail_at: Option<usize>) {
            let mut base = 0;
            for chain in &plan.chains {
                let mut done: Vec<CanonicalHash> = Vec::new();
                let mut id = match chain.assignment {
                    Assignment::Existing(id) => Some(id),
                    _ => None,
                };
                let first = base;
                base += chain.parts.len();
                for (n, part) in chain.parts.iter().enumerate() {
                    if fail_at == Some(first + n) {
                        break;
                    }
                    let hash = match &part.action {
                        PartAction::Known(hash) => hash.clone(),
                        PartAction::Copy => {
                            let key = TakeKey::of(&part.file);
                            self.copies.push(key);
                            self.known.insert(
                                key,
                                KnownTake {
                                    take: hash_of(&part.file),
                                    recordings: Vec::new(),
                                },
                            );
                            hash_of(&part.file)
                        }
                    };
                    done.push(hash);
                    if let Some(parts) = chain.parts_to_write(&done) {
                        let id = *id.get_or_insert_with(|| {
                            self.minted += 1;
                            recording(0x1000 + self.minted)
                        });
                        self.writes += 1;
                        self.recordings.insert(id, parts.clone());
                        for part in &chain.parts[..parts.len()] {
                            let known = self.known.get_mut(&TakeKey::of(&part.file)).unwrap();
                            if !known.recordings.contains(&id) {
                                known.recordings.push(id);
                            }
                        }
                    }
                }
            }
        }
    }

    fn sequences(plan: &ImportPlan) -> Vec<Vec<u32>> {
        plan.chains
            .iter()
            .map(|chain| {
                chain
                    .parts
                    .iter()
                    .map(|p| p.file.name.sequence.get())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_card_with_nothing_known_copies_everything_into_new_recordings() {
        let files = card(&[(false, true), (false, true), (false, false), (false, false)]);
        let plan = plan_import(&rules(), &files, &HashMap::new(), &HashMap::new());
        assert_eq!(sequences(&plan), [vec![1, 2, 3], vec![4]]);
        for chain in &plan.chains {
            assert_eq!(chain.assignment, Assignment::New);
            assert!(chain.current_parts.is_empty());
            assert!(chain.parts.iter().all(|p| p.action == PartAction::Copy));
            assert!(!chain.continuation_missing);
        }
        assert_eq!(plan.copies().count(), 4);
    }

    #[test]
    fn a_chain_cut_short_says_so() {
        let files = card(&[(false, true)]);
        let plan = plan_import(&rules(), &files, &HashMap::new(), &HashMap::new());
        assert!(plan.chains[0].continuation_missing);
    }

    #[test]
    fn a_known_part_is_not_copied_and_names_its_recording() {
        let files = card(&[(false, true), (false, false)]);
        let id = recording(7);
        let known = HashMap::from([known_of(&files[0], &[id])]);
        let recordings = HashMap::from([(id, vec![hash_of(&files[0])])]);
        let plan = plan_import(&rules(), &files, &known, &recordings);
        let chain = &plan.chains[0];
        assert_eq!(chain.assignment, Assignment::Existing(id));
        assert_eq!(chain.parts[0].action, PartAction::Known(hash_of(&files[0])));
        assert_eq!(chain.parts[1].action, PartAction::Copy);
        assert_eq!(chain.current_parts, [hash_of(&files[0])]);
        assert_eq!(plan.copies().count(), 1);
    }

    #[test]
    fn a_known_take_is_told_by_name_length_and_time_not_by_name_alone() {
        let files = card(&[(false, false)]);
        let mut changed = files[0].clone();
        changed.file_len += 1;
        let known = HashMap::from([known_of(&changed, &[])]);
        let plan = plan_import(&rules(), &files, &known, &HashMap::new());
        assert_eq!(plan.chains[0].parts[0].action, PartAction::Copy);
        let mut later = files[0].clone();
        later.modified = later
            .modified
            .checked_add(chrono::Duration::seconds(2))
            .unwrap();
        let known = HashMap::from([known_of(&later, &[])]);
        let plan = plan_import(&rules(), &files, &known, &HashMap::new());
        assert_eq!(plan.chains[0].parts[0].action, PartAction::Copy);
    }

    #[test]
    fn known_takes_that_are_in_no_recording_make_a_new_one() {
        // A crash between the take facts and the recording facts: the planner heals it.
        let files = card(&[(false, false)]);
        let known = HashMap::from([known_of(&files[0], &[])]);
        let plan = plan_import(&rules(), &files, &known, &HashMap::new());
        assert_eq!(plan.chains[0].assignment, Assignment::New);
        assert_eq!(
            plan.chains[0].parts[0].action,
            PartAction::Known(hash_of(&files[0]))
        );
        assert_eq!(plan.copies().count(), 0);
        assert_eq!(
            plan.chains[0].parts_to_write(&[hash_of(&files[0])]),
            Some(vec![hash_of(&files[0])])
        );
    }

    #[test]
    fn parts_in_two_recordings_are_a_conflict_and_nothing_is_written() {
        let files = card(&[(false, true), (false, false)]);
        let (a, b) = (recording(1), recording(2));
        let known = HashMap::from([known_of(&files[0], &[b]), known_of(&files[1], &[a, b])]);
        let plan = plan_import(&rules(), &files, &known, &HashMap::new());
        assert_eq!(plan.chains[0].assignment, Assignment::Conflict(vec![a, b]));
        let all = [hash_of(&files[0]), hash_of(&files[1])];
        assert_eq!(plan.chains[0].parts_to_write(&all), None);
        // A take with two owners is a conflict by itself.
        let one = card(&[(false, false)]);
        let known = HashMap::from([known_of(&one[0], &[b, a])]);
        let plan = plan_import(&rules(), &one, &known, &HashMap::new());
        assert_eq!(plan.chains[0].assignment, Assignment::Conflict(vec![a, b]));
    }

    #[test]
    fn a_recording_is_only_written_when_the_parts_extend_it() {
        let files = card(&[(false, true), (false, true), (false, false)]);
        let id = recording(3);
        let h: Vec<_> = files.iter().map(hash_of).collect();
        let known = HashMap::from([known_of(&files[0], &[id])]);
        let recordings = HashMap::from([(id, vec![h[0].clone()])]);
        let plan = plan_import(&rules(), &files, &known, &recordings);
        let chain = &plan.chains[0];
        assert_eq!(chain.parts_to_write(&h[..1]), None, "nothing new");
        assert_eq!(chain.parts_to_write(&h[..2]), Some(h[..2].to_vec()));
        assert_eq!(chain.parts_to_write(&h), Some(h.clone()));
        // Not a continuation of what the recording has: left alone.
        assert_eq!(chain.parts_to_write(&[h[1].clone(), h[2].clone()]), None);
        assert_eq!(chain.parts_to_write(&[]), None);
    }

    #[test]
    fn the_chains_are_in_sequence_order_whatever_the_order_of_the_files() {
        let mut files = card(&[(false, false), (true, false), (false, false)]);
        files.reverse();
        let plan = plan_import(&rules(), &files, &HashMap::new(), &HashMap::new());
        assert_eq!(sequences(&plan), [vec![1], vec![3], vec![4]]);
    }

    #[test]
    fn space_is_three_quarters_of_each_copy_four_times_the_largest_and_a_gib() {
        let mut files = card(&[(false, false), (false, false)]);
        files[0].file_len = 400;
        files[1].file_len = 100;
        let plan = plan_import(&rules(), &files, &HashMap::new(), &HashMap::new());
        assert_eq!(
            space_needed(&plan),
            ByteSize::new(300 + 75 + 4 * 400 + (1 << 30))
        );
        // What is known is not copied, so it is not counted.
        let known = HashMap::from([known_of(&files[0], &[])]);
        let plan = plan_import(&rules(), &files, &known, &HashMap::new());
        assert_eq!(space_needed(&plan), ByteSize::new(75 + 4 * 100 + (1 << 30)));
        // Rounded down per file.
        files[1].file_len = 7;
        let plan = plan_import(&rules(), &files[1..], &HashMap::new(), &HashMap::new());
        assert_eq!(space_needed(&plan), ByteSize::new(5 + 28 + (1 << 30)));
    }

    #[test]
    fn an_import_that_copies_nothing_needs_no_space() {
        assert_eq!(space_needed(&ImportPlan::default()), ByteSize::new(0));
        let files = card(&[(false, false)]);
        let known = HashMap::from([known_of(&files[0], &[])]);
        let plan = plan_import(&rules(), &files, &known, &HashMap::new());
        assert_eq!(space_needed(&plan), ByteSize::new(0));
    }

    #[test]
    fn a_card_of_enormous_files_saturates_instead_of_wrapping() {
        let mut files = card(&[(false, false), (true, false)]);
        for f in &mut files {
            f.file_len = u64::MAX;
        }
        let plan = plan_import(&rules(), &files, &HashMap::new(), &HashMap::new());
        assert_eq!(space_needed(&plan), ByteSize::new(u64::MAX));
    }

    // ---- select_recording: one recording of the card

    fn name_of(sequence: u32) -> TakeName {
        file(sequence, false).name
    }

    /// Three parts (1, 2, 3), a take of its own (4, which the recorder restarted at once after the
    /// short 3: nothing says it continues it), a full file and its tail (5, 6), and a lone take (8).
    fn busy_card() -> Vec<CardFile> {
        card(&[
            (false, true),
            (false, true),
            (false, false),
            (false, false),
            (false, true),
            (false, false),
            (true, false),
        ])
    }

    #[test]
    fn the_middle_part_of_a_chain_selects_the_whole_recording() {
        let plan = plan_import(&rules(), &busy_card(), &HashMap::new(), &HashMap::new());
        let selected = select_recording(plan, &name_of(2)).unwrap();
        assert_eq!(sequences(&selected), [vec![1, 2, 3]]);
        assert_eq!(selected.copies().count(), 3);
    }

    #[test]
    fn any_part_of_a_chain_selects_it_and_a_single_take_only_itself() {
        let plan = plan_import(&rules(), &busy_card(), &HashMap::new(), &HashMap::new());
        for part in [1, 2, 3] {
            let selected = select_recording(plan.clone(), &name_of(part)).unwrap();
            assert_eq!(sequences(&selected), [vec![1, 2, 3]], "part {part}");
        }
        let selected = select_recording(plan.clone(), &name_of(8)).unwrap();
        assert_eq!(sequences(&selected), [vec![8]]);
        let selected = select_recording(plan, &name_of(4)).unwrap();
        assert_eq!(sequences(&selected), [vec![4]]);
    }

    #[test]
    fn a_take_restarted_after_a_short_one_is_not_part_of_its_recording() {
        // 3 is short, so the recorder did not split it: 4 is another recording, however soon it
        // started. The selection leaves the chain rules as they are.
        let plan = plan_import(&rules(), &busy_card(), &HashMap::new(), &HashMap::new());
        assert_eq!(
            sequences(&plan),
            [vec![1, 2, 3], vec![4], vec![5, 6], vec![8]]
        );
        let selected = select_recording(plan, &name_of(3)).unwrap();
        assert_eq!(sequences(&selected), [vec![1, 2, 3]]);
    }

    #[test]
    fn a_take_that_is_not_on_the_card_is_an_error_that_names_it() {
        let plan = plan_import(&rules(), &busy_card(), &HashMap::new(), &HashMap::new());
        for missing in [7, 9, 100] {
            let error = select_recording(plan.clone(), &name_of(missing)).unwrap_err();
            assert_eq!(
                error,
                TakeNotOnCard {
                    take: name_of(missing)
                }
            );
        }
        assert_eq!(
            select_recording(ImportPlan::default(), &name_of(1)).unwrap_err(),
            TakeNotOnCard { take: name_of(1) }
        );
        // The date is part of the name: the same number on another day is another take.
        let mut other_day = name_of(1);
        other_day.date = other_day.date.succ_opt().unwrap();
        assert_eq!(
            select_recording(plan, &other_day).unwrap_err().to_string(),
            "no take named 260315_0001.wav on the card"
        );
    }

    #[test]
    fn a_recording_that_is_imported_already_selects_nothing_to_copy_and_needs_no_space() {
        let files = busy_card();
        let id = recording(5);
        let known: HashMap<_, _> = files[..3].iter().map(|f| known_of(f, &[id])).collect();
        let recordings = HashMap::from([(id, files[..3].iter().map(hash_of).collect())]);
        let plan = plan_import(&rules(), &files, &known, &recordings);
        assert!(plan.copies().count() > 0, "the rest of the card is new");
        let selected = select_recording(plan, &name_of(2)).unwrap();
        assert_eq!(sequences(&selected), [vec![1, 2, 3]]);
        assert!(selected.chains[0]
            .parts
            .iter()
            .all(|part| matches!(part.action, PartAction::Known(_))));
        assert_eq!(selected.copies().count(), 0);
        assert_eq!(space_needed(&selected), ByteSize::new(0));
    }

    #[test]
    fn the_space_of_a_selection_is_that_of_its_recording_alone() {
        let mut files = busy_card();
        files[6].file_len = 10_000_000; // the lone take 8: the largest on the card
        let plan = plan_import(&rules(), &files, &HashMap::new(), &HashMap::new());
        let everything = space_needed(&plan);
        let selected = select_recording(plan, &name_of(5)).unwrap();
        let (a, b) = (&files[4], &files[5]);
        assert_eq!(
            space_needed(&selected),
            ByteSize::new(
                a.file_len * 3 / 4
                    + b.file_len * 3 / 4
                    + 4 * a.file_len.max(b.file_len)
                    + (1 << 30)
            )
        );
        assert!(space_needed(&selected) < everything);
    }

    #[test]
    fn a_name_with_or_without_wav_selects_the_same_recording() {
        let plan = plan_import(&rules(), &busy_card(), &HashMap::new(), &HashMap::new());
        let with: TakeName = "260314_0002.wav".parse().unwrap();
        let without: TakeName = "260314_0002".parse().unwrap();
        assert_eq!(with, without);
        assert_eq!(
            select_recording(plan.clone(), &with).unwrap(),
            select_recording(plan, &without).unwrap()
        );
    }

    proptest! {
        #[test]
        fn a_selection_is_exactly_the_one_chain_that_holds_the_take(
            shape in shape(),
            pick in 0usize..12,
        ) {
            let files = card(&shape);
            prop_assume!(!files.is_empty());
            let take = files[pick % files.len()].name;
            let plan = plan_import(&rules(), &files, &HashMap::new(), &HashMap::new());
            let selected = select_recording(plan.clone(), &take).unwrap();
            prop_assert_eq!(selected.chains.len(), 1);
            let holding: Vec<_> = plan
                .chains
                .iter()
                .filter(|chain| chain.parts.iter().any(|part| part.file.name == take))
                .collect();
            prop_assert_eq!(holding.len(), 1);
            prop_assert_eq!(&selected.chains[0], holding[0]);
        }

        #[test]
        fn applying_a_plan_and_planning_again_has_nothing_to_copy_or_write(shape in shape()) {
            let files = card(&shape);
            let mut world = World::default();
            let plan = world.plan(&files);
            world.run(&plan, None);
            prop_assert_eq!(world.copies.len(), files.len());

            let (copies, writes) = (world.copies.len(), world.writes);
            let again = world.plan(&files);
            prop_assert_eq!(again.copies().count(), 0);
            prop_assert_eq!(space_needed(&again), ByteSize::new(0));
            world.run(&again, None);
            prop_assert_eq!((world.copies.len(), world.writes), (copies, writes));
            // And one recording per chain.
            prop_assert_eq!(world.recordings.len(), again.chains.len());
        }

        #[test]
        fn a_known_take_is_never_copied(
            shape in shape(),
            known_mask in proptest::collection::vec(any::<bool>(), 12),
        ) {
            let files = card(&shape);
            let known: HashMap<_, _> = files
                .iter()
                .zip(&known_mask)
                .filter(|(_, known)| **known)
                .map(|(file, _)| known_of(file, &[]))
                .collect();
            let plan = plan_import(&rules(), &files, &known, &HashMap::new());
            for part in plan.chains.iter().flat_map(|c| &c.parts) {
                let is_known = known.contains_key(&TakeKey::of(&part.file));
                prop_assert_eq!(part.action == PartAction::Copy, !is_known);
            }
            prop_assert_eq!(plan.copies().count(), files.len() - known.len());
        }

        #[test]
        fn the_assignment_is_none_one_or_many_owners_of_the_known_parts(
            shape in shape(),
            owners in proptest::collection::vec(proptest::collection::vec(1u128..4, 0..3), 12),
        ) {
            let files = card(&shape);
            let known: HashMap<_, _> = files
                .iter()
                .zip(&owners)
                .map(|(file, ids)| {
                    let ids: Vec<_> = ids.iter().map(|n| recording(*n)).collect();
                    known_of(file, &ids)
                })
                .collect();
            let plan = plan_import(&rules(), &files, &known, &HashMap::new());
            for chain in &plan.chains {
                let mut expected: Vec<RecordingId> = chain
                    .parts
                    .iter()
                    .flat_map(|p| known[&TakeKey::of(&p.file)].recordings.clone())
                    .collect();
                expected.sort();
                expected.dedup();
                match (&chain.assignment, expected.as_slice()) {
                    (Assignment::New, []) => {}
                    (Assignment::Existing(id), [only]) => prop_assert_eq!(id, only),
                    (Assignment::Conflict(ids), many) if many.len() > 1 => {
                        prop_assert_eq!(ids.as_slice(), many)
                    }
                    (got, want) => prop_assert!(false, "{got:?} for owners {want:?}"),
                }
            }
        }

        #[test]
        fn a_recording_only_ever_grows(
            shape in shape(),
            // Per file: in a recording of the three (0 none), and the order the recording lists
            // it in, which need not be the chain's.
            held in proptest::collection::vec((0u128..4, any::<u8>()), 12),
        ) {
            let files = card(&shape);
            let mut world = World::default();
            for (file, (owner, _)) in files.iter().zip(&held) {
                let owners: Vec<_> = (*owner > 0).then(|| recording(*owner)).into_iter().collect();
                let (key, known) = known_of(file, &owners);
                world.known.insert(key, known);
            }
            for owner in 1..4u128 {
                let mut listed: Vec<(u8, CanonicalHash)> = files
                    .iter()
                    .zip(&held)
                    .filter(|(_, (o, _))| *o == owner)
                    .map(|(file, (_, order))| (*order, hash_of(file)))
                    .collect();
                listed.sort_by_key(|(order, _)| *order);
                if !listed.is_empty() {
                    world.recordings.insert(recording(owner), listed.into_iter().map(|(_, h)| h).collect());
                }
            }
            let before = world.recordings.clone();
            let plan = world.plan(&files);
            world.run(&plan, None);
            for (id, old) in before {
                let new = &world.recordings[&id];
                prop_assert!(new.starts_with(&old), "{id}: {old:?} became {new:?}");
            }
        }

        #[test]
        fn a_failed_part_stops_its_chain_and_leaves_no_gap(
            shape in shape(),
            fail_at in 0usize..12,
        ) {
            let files = card(&shape);
            let mut world = World::default();
            let plan = world.plan(&files);
            world.run(&plan, Some(fail_at));

            let mut base = 0;
            for chain in &plan.chains {
                let failed_at = fail_at
                    .checked_sub(base)
                    .filter(|n| *n < chain.parts.len());
                base += chain.parts.len();
                // Parts of this chain that were copied: exactly those before the failure.
                let copied: Vec<_> = chain
                    .parts
                    .iter()
                    .filter(|p| world.known.contains_key(&TakeKey::of(&p.file)))
                    .map(|p| p.file.name.sequence.get())
                    .collect();
                let attempted = failed_at.unwrap_or(chain.parts.len());
                let expected: Vec<_> = chain.parts[..attempted]
                    .iter()
                    .map(|p| p.file.name.sequence.get())
                    .collect();
                prop_assert_eq!(&copied, &expected);
                // Its recording, if it has one, lists a prefix of the chain and nothing after the gap.
                let all: Vec<_> = chain.parts.iter().map(|p| hash_of(&p.file)).collect();
                for parts in world.recordings.values().filter(|parts| parts.iter().any(|h| all.contains(h))) {
                    prop_assert_eq!(parts.as_slice(), &all[..attempted]);
                }
            }
        }

        #[test]
        fn space_is_the_formula_for_any_copies(
            lens in proptest::collection::vec(1u64..10_000_000_000, 1..8),
        ) {
            let mut files = card(&vec![(false, false); lens.len()]);
            for (file, len) in files.iter_mut().zip(&lens) {
                file.file_len = *len;
            }
            // Distinct, non-adjoining numbers: each file is a chain of its own.
            let plan = plan_import(&rules(), &files, &HashMap::new(), &HashMap::new());
            let expected: u128 = lens.iter().map(|l| u128::from(*l) * 3 / 4).sum::<u128>()
                + 4 * u128::from(*lens.iter().max().unwrap())
                + (1u128 << 30);
            prop_assert_eq!(u128::from(space_needed(&plan).bytes()), expected);
        }
    }

    // ---- decide_parts: the one rule for what a recording's parts become

    fn take(n: u8) -> CanonicalHash {
        CanonicalHash::try_from(music_primitives::ContentHash::new(format!(
            "sha256:{:064x}",
            u64::from(n)
        )))
        .unwrap()
    }

    fn takes(ns: &[u8]) -> Vec<CanonicalHash> {
        ns.iter().map(|n| take(*n)).collect()
    }

    fn existing() -> Assignment {
        Assignment::Existing(recording(1))
    }

    #[test]
    fn a_chain_in_conflict_touches_nothing() {
        let conflict = Assignment::Conflict(vec![recording(1), recording(2)]);
        assert_eq!(
            decide_parts(&conflict, &[], &takes(&[1, 2])),
            PartsDecision::Nothing
        );
        // Not even a take twice: it is in conflict already and was said.
        assert_eq!(
            decide_parts(&conflict, &[], &takes(&[1, 1])),
            PartsDecision::Nothing
        );
    }

    #[test]
    fn a_new_chain_writes_what_it_has_stored_and_nothing_before_that() {
        assert_eq!(
            decide_parts(&Assignment::New, &[], &[]),
            PartsDecision::Nothing
        );
        assert_eq!(
            decide_parts(&Assignment::New, &[], &takes(&[1, 2])),
            PartsDecision::Write(takes(&[1, 2]))
        );
    }

    #[test]
    fn an_existing_recording_only_grows_by_what_continues_it() {
        let current = takes(&[1, 2]);
        // Strictly more, starting with what it has: written.
        assert_eq!(
            decide_parts(&existing(), &current, &takes(&[1, 2, 3])),
            PartsDecision::Write(takes(&[1, 2, 3]))
        );
        // Equal, a prefix or nothing yet: nothing to add.
        for done in [&[1, 2][..], &[1], &[]] {
            assert_eq!(
                decide_parts(&existing(), &current, &takes(done)),
                PartsDecision::Nothing,
                "{done:?}"
            );
        }
        // An empty recording is grown from nothing.
        assert_eq!(
            decide_parts(&existing(), &[], &takes(&[1])),
            PartsDecision::Write(takes(&[1]))
        );
    }

    #[test]
    fn a_chain_that_is_not_the_recordings_parts_in_order_has_diverged() {
        let current = takes(&[1, 2]);
        for done in [
            &[2][..],   // starts at the recording's second take
            &[2, 3],    // so does this, and goes on
            &[1, 3],    // leaves the recording's second part out
            &[3, 1, 2], // something before it
            &[1, 2, 1], // a take twice, though it extends
            &[1, 1],    // a take twice, though a "prefix" by length
        ] {
            assert_eq!(
                decide_parts(&existing(), &current, &takes(done)),
                PartsDecision::Diverged,
                "{done:?}"
            );
        }
        // A new chain with a take twice cannot be written either.
        assert_eq!(
            decide_parts(&Assignment::New, &[], &takes(&[1, 2, 1])),
            PartsDecision::Diverged
        );
    }

    #[test]
    fn the_chain_delegates_to_the_rule() {
        let plan = plan_import(
            &rules(),
            &[file(1, false)],
            &HashMap::new(),
            &HashMap::new(),
        );
        let chain = &plan.chains[0];
        assert_eq!(chain.decide_parts(&[]), PartsDecision::Nothing);
        assert_eq!(
            chain.decide_parts(&takes(&[1])),
            PartsDecision::Write(takes(&[1]))
        );
        assert_eq!(chain.parts_to_write(&takes(&[1])), Some(takes(&[1])));
        assert_eq!(chain.parts_to_write(&takes(&[1, 1])), None);
    }

    proptest! {
        /// Whatever the chain has stored, a write never lists a take twice, always starts with
        /// what the recording has, and always adds something.
        #[test]
        fn a_write_never_has_a_take_twice_and_always_extends_the_recording(
            current_len in 0usize..4,
            done in proptest::collection::vec(0u8..6, 0..8),
            kind in 0u8..3,
        ) {
            let current: Vec<CanonicalHash> = (0..current_len as u8).map(take).collect();
            let assignment = match kind {
                0 => Assignment::New,
                1 => existing(),
                _ => Assignment::Conflict(vec![recording(1), recording(2)]),
            };
            let current = if kind == 1 { current } else { Vec::new() };
            let done: Vec<CanonicalHash> = done.into_iter().map(take).collect();
            if let PartsDecision::Write(parts) = decide_parts(&assignment, &current, &done) {
                let mut sorted: Vec<&str> = parts.iter().map(CanonicalHash::as_str).collect();
                sorted.sort_unstable();
                sorted.dedup();
                prop_assert_eq!(sorted.len(), parts.len(), "a take twice");
                prop_assert!(parts.starts_with(&current));
                prop_assert!(parts.len() > current.len());
                prop_assert_eq!(parts, done);
                prop_assert!(!matches!(assignment, Assignment::Conflict(_)));
            }
        }
    }
}
