//! The fold of the recordings layer (ADR-039 §6.1, ADR-035 §4.1).
//!
//! The layer's log holds `recordings.*` service facts, which the library stores and never
//! reads. This is where their meaning is folded, once: the library service, its stub and
//! anything that reads the layer offline all answer from a [`RecordingsProjection`], and no
//! client counts facts itself.
//!
//! ## Sorting lines
//! A line is sorted by its entity ([`Subject::parse_entity`]): a `sha256:` entity is a take,
//! a `recording:` entity is a recording. A line that is not a service fact, names another
//! entity, states a key the entity's kind has no use for, or holds a value that does not fit
//! its key is counted in [`unreadable`](RecordingsProjection::unreadable) and skipped, never
//! fatal: a newer writer's facts are facts this reader does not see.
//!
//! ## Meaning
//! Latest wins per (subject, key, source identity), ADR-035 §2.4. Each entity keeps its
//! current values in stream order, one per key and source identity for `recordings.take`,
//! `parts`, `origin`, `recorded`, `measurements` and the metadata (`title`, `artist`, `genre`,
//! `date`, `description`, `cover`) and the generic `library.lifecycle` (a recording's state,
//! see below):
//! - an assert replaces the current value of its key and source identity;
//! - a retract equal to a current value clears it ([`remove_cancelled`], the owned fold's
//!   retract rule: an equal value from the same source identity), and nothing comes back:
//!   the value it replaced is gone for good;
//! - a reader takes the latest current value across source identities, by stream order.
//!
//! `recordings.imported` is a set: an assert adds a record, a retract removes an equal one.
//! An entity with nothing current is forgotten.
//!
//! ## The bin (ADR-039 §11)
//! A recording's state is its latest current `library.lifecycle` value across sources, in stream
//! order (`Binned`, `Restored`, `Purged`; none is the same as `Restored`). `recordings()` lists
//! the active ones and `binned_recordings()` the binned and purged ones; `recording(id)` answers
//! for any. Nothing else changes: the parts, the takes and their import records and owners stay,
//! so `takes()` still says what an import already holds, which is what stops a re-import.
//!
//! The fold is pure: no I/O and no clock. Entities are folded apart from each other, so lines
//! of different subjects can arrive in any interleaving.

use crate::{push_unique, remove_cancelled};
use library_ipc_protocol::{PartInfo, RecordingInfo, RecordingState, TakeRow};
use music_facts::{ContentHash, FactSource, Lifecycle, ServiceValue, Subject};
use music_primitives::{CanonicalHash, CoverHash, RecordingId};
use recordings_facts::{
    ImportRecord, RecordedReading, RecordingArtist, RecordingCover, RecordingDate,
    RecordingDescription, RecordingGenre, RecordingMeasurements, RecordingMetadata,
    RecordingOrigin, RecordingParts, RecordingTitle, RecordingsFact, SourceDevice, TakeInfo,
};
use stainless_facts::{Fact, Operation};
use std::collections::HashMap;
use std::hash::Hash;

/// A `recordings.*` value, typed. What an entity keeps live.
#[derive(Debug, Clone, PartialEq)]
enum Held {
    Take(TakeInfo),
    Imported(ImportRecord),
    Parts(RecordingParts),
    Origin(RecordingOrigin),
    Recorded(RecordedReading),
    Title(RecordingTitle),
    Artist(RecordingArtist),
    Genre(RecordingGenre),
    Date(RecordingDate),
    Description(RecordingDescription),
    Cover(RecordingCover),
    Measurements(RecordingMeasurements),
    Lifecycle(Lifecycle),
}

impl Held {
    /// Whether this value is one of a set (`recordings.imported`): an assert adds, it
    /// replaces nothing.
    fn is_set_member(&self) -> bool {
        matches!(self, Held::Imported(_))
    }
}

/// The current values of one entity: value and the source that stated it, in stream order.
type Live = Vec<(Held, FactSource)>;

/// The typed value of `value` if it is a well-formed fact that `subject`'s kind can hold: a
/// take holds `take` and `imported`, a recording `parts`, `origin`, `recorded`, the metadata
/// (`title`, `artist`, `genre`, `date`, `description`, `cover`) and `measurements`.
fn decode_for(subject: &Subject, value: &ServiceValue) -> Option<Held> {
    fn typed<T: RecordingsFact>(value: &ServiceValue, wrap: fn(T) -> Held) -> Option<Held> {
        T::decode(value)?.ok().map(wrap)
    }
    match subject {
        Subject::Content(_) => typed(value, Held::Take).or_else(|| typed(value, Held::Imported)),
        Subject::Recording(_) => typed(value, Held::Parts)
            .or_else(|| typed(value, Held::Origin))
            .or_else(|| typed(value, Held::Recorded))
            .or_else(|| typed(value, Held::Title))
            .or_else(|| typed(value, Held::Artist))
            .or_else(|| typed(value, Held::Genre))
            .or_else(|| typed(value, Held::Date))
            .or_else(|| typed(value, Held::Description))
            .or_else(|| typed(value, Held::Cover))
            .or_else(|| typed(value, Held::Measurements))
            .or_else(|| lifecycle(value)),
    }
}

/// The `library.lifecycle` value, if `value` is a well-formed one. A recording's only: the
/// generic key is stated about subjects whose owner gives it meaning, and a take has none.
fn lifecycle(value: &ServiceValue) -> Option<Held> {
    Lifecycle::decode(value)?.ok().map(Held::Lifecycle)
}

/// Where a recording is in its life: the latest current `library.lifecycle` value across source
/// identities, by stream order. None (never stated, or all retracted) and `Restored` are active.
fn state_of(live: &Live) -> RecordingState {
    match last_of(live, |h| match h {
        Held::Lifecycle(state) => Some(state),
        _ => None,
    }) {
        Some(Lifecycle::Binned) => RecordingState::Binned,
        Some(Lifecycle::Purged) => RecordingState::Purged,
        Some(Lifecycle::Restored) | None => RecordingState::Active,
    }
}

/// Apply one assert or retract to the entity `key`. A retract never creates an entity, and an
/// entity left with nothing live is dropped, so the fold has no ghosts (ADR-004).
fn apply_to<K: Eq + Hash>(
    entities: &mut HashMap<K, Live>,
    key: K,
    held: Held,
    source: &FactSource,
    operation: Operation,
) {
    match operation {
        Operation::Assert => {
            let live = entities.entry(key).or_default();
            if !held.is_set_member() {
                // Latest wins per key and source identity: this replaces that source's value.
                live.retain(|(current, by)| {
                    std::mem::discriminant(current) != std::mem::discriminant(&held)
                        || !by.same_source(source)
                });
            }
            live.push((held, source.clone()));
        }
        Operation::Retract => {
            if let Some(live) = entities.get_mut(&key) {
                remove_cancelled(live, &held, source, |(v, s)| (v, s));
                if live.is_empty() {
                    entities.remove(&key);
                }
            }
        }
    }
}

/// The latest current value that `pick` accepts, across source identities, by stream order.
fn last_of<'a, T>(live: &'a Live, pick: impl Fn(&'a Held) -> Option<&'a T>) -> Option<&'a T> {
    live.iter().rev().find_map(|(held, _)| pick(held))
}

fn live_take(live: &Live) -> Option<&TakeInfo> {
    last_of(live, |h| match h {
        Held::Take(info) => Some(info),
        _ => None,
    })
}

/// The parts a recording's latest current `parts` value names, in chain order.
fn parts_of(live: &Live) -> &[CanonicalHash] {
    last_of(live, |h| match h {
        Held::Parts(parts) => Some(parts),
        _ => None,
    })
    .map_or(&[], |parts| parts.0.as_slice())
}

/// Whether an entity is a recording to list: one that states more than a name, a cover or a life
/// state. Facts of a title or a bin state alone (about an id nobody imported, or whose facts were
/// all retracted) make no recording, so they are listed by neither list; `recording(id)` still
/// answers with them.
fn is_listed(live: &Live) -> bool {
    live.iter().any(|(held, _)| {
        !matches!(
            held,
            Held::Title(_)
                | Held::Artist(_)
                | Held::Genre(_)
                | Held::Date(_)
                | Held::Description(_)
                | Held::Cover(_)
                | Held::Lifecycle(_)
        )
    })
}

/// What a recording's latest current metadata facts state, each field on its own.
fn metadata_of(live: &Live) -> RecordingMetadata {
    macro_rules! latest {
        ($variant:ident) => {
            last_of(live, |h| match h {
                Held::$variant(value) => Some(value),
                _ => None,
            })
            .cloned()
        };
    }
    RecordingMetadata {
        title: latest!(Title),
        artist: latest!(Artist),
        genre: latest!(Genre),
        date: latest!(Date),
        description: latest!(Description),
        cover: latest!(Cover),
    }
}

/// The imports of a take, each once, in the order they were first asserted.
fn imports(live: &Live) -> Vec<&ImportRecord> {
    let mut out = Vec::new();
    for (held, _) in live {
        if let Held::Imported(record) = held {
            push_unique(&mut out, record);
        }
    }
    out
}

/// The duration of a take: its frames over its sample rate; `None` for a rate of 0, or for a
/// take whose audio was not identified (no frames or no format).
fn duration_ms(info: &TakeInfo) -> Option<u64> {
    let rate = u128::from(info.format?.sample_rate);
    let frames = u128::from(info.frames?);
    (rate != 0).then(|| (frames * 1000 / rate) as u64)
}

/// The recordings layer as a projection: takes and recordings with their facts folded.
#[derive(Debug, Default, PartialEq)]
pub struct RecordingsProjection {
    takes: HashMap<CanonicalHash, Live>,
    recordings: HashMap<RecordingId, Live>,
    unreadable: usize,
    /// Lines that state a recording's cover in a form this fold cannot read. They are part of
    /// `unreadable`; what they name may still be in use, so the cover sweep reads them apart.
    unreadable_covers: Vec<RecordingId>,
}

impl RecordingsProjection {
    /// The fold of the lines of a log, in stream order.
    pub fn project<'a>(lines: impl IntoIterator<Item = &'a str>) -> Self {
        let mut projection = Self::default();
        for line in lines {
            projection.apply_line(line);
        }
        projection
    }

    /// Fold one more line of the stream. The incremental half of [`project`](Self::project):
    /// the fold of a log equals applying its lines one by one, in any chunking.
    pub fn apply_line(&mut self, line: &str) {
        if !self.try_apply(line) {
            self.unreadable += 1;
        }
    }

    fn try_apply(&mut self, line: &str) -> bool {
        let Ok(fact) = serde_json::from_str::<Fact<ContentHash, ServiceValue, FactSource>>(line)
        else {
            return false;
        };
        let Some(subject) = Subject::parse_entity(fact.entity().as_str()) else {
            return false;
        };
        let Some(held) = decode_for(&subject, fact.value()) else {
            if let Subject::Recording(id) = subject {
                if fact.value().key.as_str() == RecordingCover::KEY {
                    self.unreadable_covers.push(id);
                }
            }
            return false;
        };
        let (source, operation) = (fact.source(), fact.operation());
        match subject {
            Subject::Content(hash) => apply_to(&mut self.takes, hash, held, source, operation),
            Subject::Recording(id) => apply_to(&mut self.recordings, id, held, source, operation),
        }
        true
    }

    /// How many lines were not read: not service facts, or of an entity, key or value this
    /// fold does not know.
    pub fn unreadable(&self) -> usize {
        self.unreadable
    }

    /// The recordings that have a `recordings.cover` line that was not read (a value that is
    /// not a cover hash), each once, in id order. Each may name an image that is in use, so
    /// whoever decides which covers are unused must not decide while this is not empty. A
    /// line that is not even valid JSON cannot be told to be a cover line, and is not here.
    pub fn unreadable_covers(&self) -> Vec<RecordingId> {
        let mut ids = self.unreadable_covers.clone();
        ids.sort();
        ids.dedup();
        ids
    }

    /// The latest cover of every recording, in ANY state (active, binned or purged): the
    /// images the layer refers to, each once, in hash order. A recording that states nothing
    /// but a cover is included (it is not listed, but it refers to the image all the same).
    pub fn referenced_covers(&self) -> Vec<CoverHash> {
        let mut covers: Vec<CoverHash> = self
            .recordings
            .values()
            .filter_map(|live| metadata_of(live).cover)
            .map(|RecordingCover(hash)| hash)
            .collect();
        covers.sort();
        covers.dedup();
        covers
    }

    /// Every active recording (not binned, not purged), the one recorded last first, then by id.
    /// A recording with no stated time comes after the ones that have one.
    pub fn recordings(&self) -> Vec<RecordingInfo> {
        self.recordings_where(RecordingState::is_active)
    }

    /// The recordings `recordings` hides: the binned and the purged, in the same order, each
    /// with its `state`.
    pub fn binned_recordings(&self) -> Vec<RecordingInfo> {
        self.recordings_where(|state| !state.is_active())
    }

    fn recordings_where(&self, wanted: impl Fn(&RecordingState) -> bool) -> Vec<RecordingInfo> {
        let mut all: Vec<RecordingInfo> = self
            .recordings
            .iter()
            .filter(|(_, live)| is_listed(live) && wanted(&state_of(live)))
            .map(|(id, live)| self.recording_info(*id, live))
            .collect();
        all.sort_by(|a, b| {
            recorded_key(b)
                .cmp(&recorded_key(a))
                .then_with(|| a.id.cmp(&b.id))
        });
        all
    }

    /// The recording `id`, whatever its state, if the layer holds a live fact about it.
    pub fn recording(&self, id: &RecordingId) -> Option<RecordingInfo> {
        self.recordings
            .get(id)
            .map(|live| self.recording_info(*id, live))
    }

    /// The takes by hash, each with its imports. With a `device`, only the takes that device
    /// imported, each with that device's imports.
    pub fn takes(&self, device: Option<&SourceDevice>) -> Vec<TakeRow> {
        // The recordings each take belongs to, by id (the importer reads two as a conflict).
        let mut owners: HashMap<&CanonicalHash, Vec<RecordingId>> = HashMap::new();
        let mut ids: Vec<&RecordingId> = self.recordings.keys().collect();
        ids.sort();
        for id in ids {
            for hash in parts_of(&self.recordings[id]) {
                let owned = owners.entry(hash).or_default();
                if !owned.contains(id) {
                    owned.push(*id);
                }
            }
        }

        let mut rows: Vec<TakeRow> = self
            .takes
            .iter()
            .filter_map(|(hash, live)| {
                let imports: Vec<ImportRecord> = imports(live)
                    .into_iter()
                    .filter(|record| device.is_none_or(|d| record.device == *d))
                    .cloned()
                    .collect();
                if device.is_some() && imports.is_empty() {
                    return None;
                }
                let info = live_take(live);
                Some(TakeRow {
                    take: hash.clone(),
                    stored: info.map(|i| i.stored),
                    encoded_from: info.and_then(|i| i.encoded_from.clone()),
                    imports,
                    recordings: owners.get(hash).cloned().unwrap_or_default(),
                })
            })
            .collect();
        rows.sort_by(|a, b| a.take.as_str().cmp(b.take.as_str()));
        rows
    }

    fn recording_info(&self, id: RecordingId, live: &Live) -> RecordingInfo {
        let parts: Vec<PartInfo> = parts_of(live)
            .iter()
            .map(|hash| self.part_info(hash))
            .collect();
        let origin = last_of(live, |h| match h {
            Held::Origin(origin) => Some(origin),
            _ => None,
        })
        .cloned();
        let recorded = last_of(live, |h| match h {
            Held::Recorded(reading) => Some(reading),
            _ => None,
        })
        .copied();
        let duration_ms = parts
            .iter()
            .map(|p| p.duration_ms)
            .sum::<Option<u64>>()
            .filter(|_| !parts.is_empty());
        RecordingInfo {
            id,
            recorded,
            continuation_missing: origin.as_ref().is_some_and(|o| o.continuation_missing),
            origin,
            parts,
            duration_ms,
            metadata: metadata_of(live),
            measurements: last_of(live, |h| match h {
                Held::Measurements(measurements) => Some(measurements),
                _ => None,
            })
            .cloned(),
            state: state_of(live),
        }
    }

    fn part_info(&self, hash: &CanonicalHash) -> PartInfo {
        let live = self.takes.get(hash);
        let info = live.and_then(live_take);
        PartInfo {
            take: hash.clone(),
            original_name: live.and_then(|l| {
                imports(l)
                    .first()
                    .map(|record| record.original_name.clone())
            }),
            duration_ms: info.and_then(duration_ms),
            stored: info.map(|i| i.stored),
            stored_bytes: info.map(|i| i.stored_bytes),
            format: info.and_then(|i| i.format),
            pcm_hash: info.and_then(|i| i.pcm_hash.clone()),
        }
    }
}

/// What orders recordings: when it was made on the recorder's clock; a day alone is its midnight.
fn recorded_key(recording: &RecordingInfo) -> Option<chrono::NaiveDateTime> {
    recording.recorded.map(|reading| match reading {
        RecordedReading::At(time) => time.naive(),
        RecordedReading::Date(date) => date.and_time(chrono::NaiveTime::MIN),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, NaiveDate, NaiveDateTime};
    use music_primitives::PcmHash;
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;
    use recordings_facts::{RecorderTime, StoredAs, TakeFormat};
    use stainless_facts::Operation::{Assert, Retract};
    use uuid::Uuid;

    fn hash(byte: &str) -> CanonicalHash {
        CanonicalHash::try_from(ContentHash::new(format!("sha256:{}", byte.repeat(32)))).unwrap()
    }

    fn recording(n: u128) -> RecordingId {
        RecordingId::new(Uuid::from_u128(n))
    }

    fn device(n: u128) -> SourceDevice {
        SourceDevice::new(Uuid::from_u128(n))
    }

    fn source(tool: &str) -> FactSource {
        FactSource::new(tool, "1.0.0", "Import")
    }

    fn mdma_usb() -> FactSource {
        source("mdma-usb")
    }

    fn reading(text: &str) -> RecorderTime {
        RecorderTime::new(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").unwrap())
    }

    fn take_info(frames: u64, sample_rate: u32) -> TakeInfo {
        TakeInfo {
            stored: StoredAs::Flac,
            stored_bytes: 1_400_000_000,
            encoded_from: Some(hash("ee")),
            pcm_hash: Some(PcmHash::from_sha256_v1([7; 32])),
            format: Some(TakeFormat {
                channels: 2,
                sample_rate,
                bits_per_sample: 24,
            }),
            frames: Some(frames),
            refusal: None,
        }
    }

    fn import_record(dev: u128, name: &str) -> ImportRecord {
        ImportRecord {
            device: device(dev),
            original_name: name.to_string(),
            file_len: 100,
            data_size: 56,
            modified: reading("2026-03-14 23:11:37"),
            edited: false,
            head_sha256: "aa".repeat(32),
            tail_sha256: "bb".repeat(32),
            imported_at: DateTime::from_timestamp(1_780_000_000, 0).unwrap(),
        }
    }

    fn origin(dev: u128, cut_short: bool) -> RecordingOrigin {
        RecordingOrigin {
            device: device(dev),
            device_name: "DR-40X".to_string(),
            profile: "dr-40x".to_string(),
            continuation_missing: cut_short,
        }
    }

    /// One log line: `fact` about the entity of `subject`, asserted or retracted by `by`.
    fn line<T: RecordingsFact>(
        subject: impl Into<Subject>,
        fact: &T,
        by: &FactSource,
        operation: Operation,
    ) -> String {
        let fact = Fact::new(
            ContentHash::new(subject.into().entity()),
            fact.encode().unwrap(),
            DateTime::from_timestamp(1_780_000_000, 0).unwrap(),
            by.clone(),
            operation,
        );
        serde_json::to_string(&fact).unwrap()
    }

    /// A line with a key and value of the caller's choosing, as a newer writer might send.
    fn raw(entity: &str, key: &str, value: serde_json::Value, operation: Operation) -> String {
        let value = ServiceValue::new(
            music_facts::ServiceKey::new(key).unwrap(),
            music_facts::OpaqueValue::new(value).unwrap(),
        );
        let fact = Fact::new(
            ContentHash::new(entity),
            value,
            DateTime::from_timestamp(1_780_000_000, 0).unwrap(),
            mdma_usb(),
            operation,
        );
        serde_json::to_string(&fact).unwrap()
    }

    fn project(lines: &[String]) -> RecordingsProjection {
        RecordingsProjection::project(lines.iter().map(String::as_str))
    }

    fn parts<const N: usize>(hashes: [CanonicalHash; N]) -> RecordingParts {
        RecordingParts(hashes.to_vec())
    }

    #[test]
    fn an_empty_log_folds_to_nothing() {
        let p = project(&[]);
        assert_eq!(p.recordings(), vec![]);
        assert_eq!(p.takes(None), vec![]);
        assert_eq!(p.recording(&recording(1)), None);
        assert_eq!(p.unreadable(), 0);
    }

    #[test]
    fn the_latest_parts_win() {
        let id = recording(1);
        let p = project(&[
            line(id, &parts([hash("01")]), &mdma_usb(), Assert),
            line(id, &parts([hash("01"), hash("02")]), &mdma_usb(), Assert),
        ]);
        let info = p.recording(&id).unwrap();
        let taken: Vec<_> = info.parts.iter().map(|p| p.take.clone()).collect();
        assert_eq!(taken, vec![hash("01"), hash("02")]);
    }

    #[test]
    fn a_retract_of_the_parts_clears_them() {
        let id = recording(1);
        let one = parts([hash("01")]);
        let p = project(&[
            line(id, &one, &mdma_usb(), Assert),
            line(id, &origin(1, false), &mdma_usb(), Assert),
            line(id, &one, &mdma_usb(), Retract),
        ]);
        let info = p.recording(&id).unwrap();
        assert_eq!(info.parts, vec![]);
        assert_eq!(info.duration_ms, None);
    }

    #[test]
    fn retracting_the_current_parts_clears_them_and_the_replaced_ones_do_not_come_back() {
        let id = recording(1);
        let (first, second) = (parts([hash("01")]), parts([hash("01"), hash("02")]));
        let p = project(&[
            line(id, &first, &mdma_usb(), Assert),
            line(id, &second, &mdma_usb(), Assert),
            line(id, &origin(1, false), &mdma_usb(), Assert),
            line(id, &second, &mdma_usb(), Retract),
        ]);
        assert_eq!(p.recording(&id).unwrap().parts, vec![]);
    }

    #[test]
    fn a_retract_of_a_replaced_value_clears_nothing() {
        let id = recording(1);
        let (first, second) = (parts([hash("01")]), parts([hash("01"), hash("02")]));
        let p = project(&[
            line(id, &first, &mdma_usb(), Assert),
            line(id, &second, &mdma_usb(), Assert),
            line(id, &first, &mdma_usb(), Retract),
        ]);
        assert_eq!(p.recording(&id).unwrap().parts.len(), 2);
    }

    #[test]
    fn sources_hold_their_own_current_values_and_a_reader_takes_the_latest() {
        let id = recording(1);
        let (a, b) = (parts([hash("01")]), parts([hash("02")]));
        let (usb, other) = (mdma_usb(), source("other"));
        let taken = |p: &RecordingsProjection| p.recording(&id).unwrap().parts[0].take.clone();
        let both = project(&[line(id, &a, &usb, Assert), line(id, &b, &other, Assert)]);
        assert_eq!(taken(&both), hash("02"), "the later assert, across sources");

        // The first source asserts again: its new current value is the latest.
        let again = project(&[
            line(id, &a, &usb, Assert),
            line(id, &b, &other, Assert),
            line(id, &a, &usb, Assert),
        ]);
        assert_eq!(taken(&again), hash("01"));

        // The latest source's value is cleared: the other source's current value shows.
        let cleared = project(&[
            line(id, &a, &usb, Assert),
            line(id, &b, &other, Assert),
            line(id, &b, &other, Retract),
        ]);
        assert_eq!(taken(&cleared), hash("01"));
    }

    #[test]
    fn a_retract_from_another_source_cancels_nothing() {
        let id = recording(1);
        let one = parts([hash("01")]);
        let p = project(&[
            line(id, &one, &mdma_usb(), Assert),
            line(id, &one, &source("someone-else"), Retract),
        ]);
        assert_eq!(p.recording(&id).unwrap().parts.len(), 1);
        assert_eq!(p.unreadable(), 0);
    }

    #[test]
    fn an_entity_that_empties_is_forgotten_and_a_retract_creates_none() {
        let id = recording(1);
        let one = parts([hash("01")]);
        let p = project(&[
            line(id, &one, &mdma_usb(), Assert),
            line(id, &one, &mdma_usb(), Retract),
            line(recording(2), &one, &mdma_usb(), Retract),
            line(hash("03"), &import_record(1, "a.wav"), &mdma_usb(), Retract),
        ]);
        assert_eq!(p, RecordingsProjection::default());
    }

    #[test]
    fn imported_is_a_set_an_assert_adds_and_a_retract_removes_an_equal_one() {
        let take = hash("0a");
        let (a, b) = (import_record(1, "a.wav"), import_record(1, "b.wav"));
        let p = project(&[
            line(take.clone(), &a, &mdma_usb(), Assert),
            line(take.clone(), &b, &mdma_usb(), Assert),
            line(take.clone(), &a, &mdma_usb(), Assert),
        ]);
        let rows = p.takes(None);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].imports, vec![a.clone(), b.clone()]);

        let p = project(&[
            line(take.clone(), &a, &mdma_usb(), Assert),
            line(take.clone(), &b, &mdma_usb(), Assert),
            line(take.clone(), &a, &mdma_usb(), Retract),
        ]);
        assert_eq!(p.takes(None)[0].imports, vec![b]);
    }

    #[test]
    fn a_take_row_says_how_it_is_stored_and_which_recording_holds_it() {
        let take = hash("0a");
        let p = project(&[
            line(
                take.clone(),
                &take_info(96_000, 96_000),
                &mdma_usb(),
                Assert,
            ),
            line(
                take.clone(),
                &import_record(1, "a.wav"),
                &mdma_usb(),
                Assert,
            ),
            line(recording(9), &parts([take.clone()]), &mdma_usb(), Assert),
            line(recording(4), &parts([take.clone()]), &mdma_usb(), Assert),
        ]);
        let rows = p.takes(None);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].take, take);
        assert_eq!(rows[0].stored, Some(StoredAs::Flac));
        assert_eq!(rows[0].encoded_from, Some(hash("ee")));
        assert_eq!(
            rows[0].recordings,
            vec![recording(4), recording(9)],
            "a take in two recordings is both, by id: a conflict the importer sees"
        );
    }

    #[test]
    fn a_take_in_no_recording_has_none_and_in_one_has_that_one() {
        let (alone, held) = (hash("0a"), hash("0b"));
        let p = project(&[
            line(
                alone.clone(),
                &import_record(1, "a.wav"),
                &mdma_usb(),
                Assert,
            ),
            line(
                held.clone(),
                &import_record(1, "b.wav"),
                &mdma_usb(),
                Assert,
            ),
            line(recording(3), &parts([held]), &mdma_usb(), Assert),
        ]);
        let rows = p.takes(None);
        assert_eq!(rows[0].take, alone);
        assert_eq!(rows[0].recordings, vec![]);
        assert_eq!(rows[1].recordings, vec![recording(3)]);
    }

    #[test]
    fn takes_by_device_keeps_that_devices_takes_and_imports() {
        let (mine, other) = (device(1), device(2));
        let p = project(&[
            line(hash("0a"), &import_record(1, "a.wav"), &mdma_usb(), Assert),
            line(hash("0b"), &import_record(2, "b.wav"), &mdma_usb(), Assert),
            line(hash("0c"), &import_record(1, "c.wav"), &mdma_usb(), Assert),
            line(hash("0c"), &import_record(2, "c2.wav"), &mdma_usb(), Assert),
            // Written but never imported (a torn batch): nobody's.
            line(hash("0d"), &take_info(1, 1), &mdma_usb(), Assert),
        ]);
        let names = |rows: Vec<TakeRow>| -> Vec<(String, Vec<String>)> {
            rows.into_iter()
                .map(|r| {
                    (
                        r.take.as_str()[7..9].to_string(),
                        r.imports.into_iter().map(|i| i.original_name).collect(),
                    )
                })
                .collect()
        };
        assert_eq!(
            names(p.takes(Some(&mine))),
            vec![
                ("0a".to_string(), vec!["a.wav".to_string()]),
                ("0c".to_string(), vec!["c.wav".to_string()]),
            ]
        );
        assert_eq!(
            names(p.takes(Some(&other))),
            vec![
                ("0b".to_string(), vec!["b.wav".to_string()]),
                ("0c".to_string(), vec!["c2.wav".to_string()]),
            ]
        );
        assert_eq!(p.takes(None).len(), 4, "all takes, even the torn one");
        assert_eq!(p.takes(Some(&device(3))), vec![]);
    }

    #[test]
    fn a_part_knows_its_duration_name_and_storage_and_a_recording_sums_them() {
        let (one, two) = (hash("01"), hash("02"));
        let id = recording(1);
        let p = project(&[
            line(
                one.clone(),
                &take_info(96_000 * 62, 96_000),
                &mdma_usb(),
                Assert,
            ),
            line(
                one.clone(),
                &import_record(1, "260314_0099.wav"),
                &mdma_usb(),
                Assert,
            ),
            line(two.clone(), &take_info(48_000, 48_000), &mdma_usb(), Assert),
            line(id, &parts([one, two]), &mdma_usb(), Assert),
            line(id, &origin(1, true), &mdma_usb(), Assert),
        ]);
        let info = p.recording(&id).unwrap();
        assert_eq!(info.parts[0].duration_ms, Some(62_000));
        assert_eq!(
            info.parts[0].original_name.as_deref(),
            Some("260314_0099.wav")
        );
        assert_eq!(info.parts[0].stored, Some(StoredAs::Flac));
        assert_eq!(info.parts[0].stored_bytes, Some(1_400_000_000));
        assert_eq!(info.parts[0].format.unwrap().sample_rate, 96_000);
        assert_eq!(
            info.parts[0].pcm_hash,
            Some(PcmHash::from_sha256_v1([7; 32])),
            "the audio hash the take store proved"
        );
        assert_eq!(info.parts[1].original_name, None);
        assert_eq!(info.duration_ms, Some(63_000));
        assert!(info.continuation_missing);
        assert_eq!(info.origin.unwrap().device_name, "DR-40X");
    }

    #[test]
    fn a_missing_take_gives_no_duration() {
        let (known, missing) = (hash("01"), hash("02"));
        let id = recording(1);
        let p = project(&[
            line(
                known.clone(),
                &take_info(96_000, 96_000),
                &mdma_usb(),
                Assert,
            ),
            line(id, &parts([known, missing]), &mdma_usb(), Assert),
        ]);
        let info = p.recording(&id).unwrap();
        assert_eq!(info.parts[0].duration_ms, Some(1_000));
        assert_eq!(info.parts[1].duration_ms, None);
        assert_eq!(info.parts[1].stored, None);
        assert_eq!(info.parts[1].pcm_hash, None, "no take, no audio hash");
        assert_eq!(info.duration_ms, None, "not a total of what is known");
    }

    #[test]
    fn a_take_with_unidentified_audio_still_lists_but_has_no_duration() {
        let (known, odd) = (hash("01"), hash("02"));
        let id = recording(1);
        let unidentified = TakeInfo {
            stored: StoredAs::Wav,
            encoded_from: None,
            pcm_hash: None,
            format: None,
            frames: None,
            refusal: Some("UnsupportedFormat: float; audio not identifiable: x".into()),
            ..take_info(0, 1)
        };
        let p = project(&[
            line(
                known.clone(),
                &take_info(96_000, 96_000),
                &mdma_usb(),
                Assert,
            ),
            line(odd.clone(), &unidentified, &mdma_usb(), Assert),
            line(id, &parts([known, odd]), &mdma_usb(), Assert),
        ]);
        let info = p.recording(&id).unwrap();
        assert_eq!(info.parts.len(), 2);
        assert_eq!(info.parts[0].duration_ms, Some(1_000));
        assert_eq!(info.parts[1].duration_ms, None);
        assert_eq!(info.parts[1].format, None);
        assert_eq!(info.parts[1].stored, Some(StoredAs::Wav));
        assert_eq!(info.duration_ms, None);
    }

    #[test]
    fn a_take_with_a_zero_sample_rate_has_no_duration() {
        let take = hash("01");
        let id = recording(1);
        let p = project(&[
            line(take.clone(), &take_info(10, 0), &mdma_usb(), Assert),
            line(id, &parts([take]), &mdma_usb(), Assert),
        ]);
        assert_eq!(p.recording(&id).unwrap().parts[0].duration_ms, None);
    }

    #[test]
    fn recordings_come_newest_first_then_by_id_and_undated_last() {
        let at = |text: &str| RecordedReading::At(reading(text));
        let day = |d: u32| RecordedReading::Date(NaiveDate::from_ymd_opt(2026, 3, d).unwrap());
        let p = project(&[
            line(
                recording(1),
                &at("2026-03-14 23:11:37"),
                &mdma_usb(),
                Assert,
            ),
            line(
                recording(2),
                &at("2026-03-15 08:00:00"),
                &mdma_usb(),
                Assert,
            ),
            line(recording(3), &day(14), &mdma_usb(), Assert),
            line(
                recording(5),
                &at("2026-03-14 23:11:37"),
                &mdma_usb(),
                Assert,
            ),
            line(recording(4), &parts([]), &mdma_usb(), Assert),
        ]);
        let ids: Vec<_> = p.recordings().iter().map(|r| r.id).collect();
        assert_eq!(
            ids,
            vec![
                recording(2),
                recording(1),
                recording(5),
                recording(3),
                recording(4)
            ]
        );
    }

    #[test]
    fn what_it_cannot_read_is_counted_and_never_fatal() {
        let id = recording(1);
        let entity = id.entity();
        let good = line(id, &parts([hash("01")]), &mdma_usb(), Assert);
        let list = serde_json::json!([hash("01").as_str()]);
        // A recording's key stated about a take, and a take's about a recording.
        let wrong_kind = line(hash("0a"), &parts([]), &mdma_usb(), Assert);
        let wrong_kind_too = line(id, &import_record(1, "a.wav"), &mdma_usb(), Assert);

        let p = project(&[
            raw("playlist:friday", "recordings.parts", list.clone(), Assert),
            wrong_kind,
            wrong_kind_too,
            raw(&entity, "recordings.future", list.clone(), Assert),
            raw(&entity, "recordings.future", list.clone(), Retract),
            raw(&entity, "bandcamp.link", list, Assert),
            raw(
                &entity,
                "recordings.parts",
                serde_json::json!({"no": 1}),
                Assert,
            ),
            "{not json".to_string(),
            good,
        ]);
        assert_eq!(p.unreadable(), 8);
        assert_eq!(
            p.recording(&id).unwrap().parts.len(),
            1,
            "the good line stands"
        );
        assert_eq!(p.takes(None), vec![]);
    }

    #[test]
    fn a_line_of_the_owned_vocabulary_is_unreadable_here() {
        let music = Fact::new(
            ContentHash::new(hash("0a").as_str()),
            music_facts::MusicValue::Source("somewhere".to_string()),
            DateTime::from_timestamp(1_780_000_000, 0).unwrap(),
            mdma_usb(),
            Assert,
        );
        let p = project(&[serde_json::to_string(&music).unwrap()]);
        assert_eq!(p.unreadable(), 1);
        assert_eq!(p.takes(None), vec![]);
    }

    // ---- metadata -----------------------------------------------------------------------

    fn title(text: &str) -> RecordingTitle {
        RecordingTitle::new(text).unwrap()
    }

    fn date(text: &str) -> RecordingDate {
        text.parse().unwrap()
    }

    #[test]
    fn a_recording_with_no_metadata_states_none() {
        let id = recording(1);
        let p = project(&[line(id, &parts([hash("01")]), &mdma_usb(), Assert)]);
        assert_eq!(
            p.recording(&id).unwrap().metadata,
            RecordingMetadata::default()
        );
    }

    #[test]
    fn every_metadata_fact_is_folded_and_the_latest_of_each_wins() {
        let id = recording(1);
        let cover = RecordingCover(hash("cd").into());
        let p = project(&[
            line(id, &title("First"), &mdma_usb(), Assert),
            line(id, &title("Friday night"), &mdma_usb(), Assert),
            line(
                id,
                &RecordingArtist::new("DJ Roger").unwrap(),
                &mdma_usb(),
                Assert,
            ),
            line(
                id,
                &RecordingGenre::new("Techno").unwrap(),
                &mdma_usb(),
                Assert,
            ),
            line(id, &date("2026-03-15"), &mdma_usb(), Assert),
            line(
                id,
                &RecordingDescription::new("Two hours\nlive").unwrap(),
                &mdma_usb(),
                Assert,
            ),
            line(id, &RecordingCover(hash("ab").into()), &mdma_usb(), Assert),
            line(id, &cover, &mdma_usb(), Assert),
        ]);
        assert_eq!(
            p.recording(&id).unwrap().metadata,
            RecordingMetadata {
                title: Some(title("Friday night")),
                artist: Some(RecordingArtist::new("DJ Roger").unwrap()),
                genre: Some(RecordingGenre::new("Techno").unwrap()),
                date: Some(date("2026-03-15")),
                description: Some(RecordingDescription::new("Two hours\nlive").unwrap()),
                cover: Some(cover),
            }
        );
        assert_eq!(p.unreadable(), 0);
    }

    #[test]
    fn metadata_alone_makes_a_recording_and_does_not_touch_its_parts() {
        let id = recording(1);
        let p = project(&[
            line(id, &parts([hash("01")]), &mdma_usb(), Assert),
            line(id, &title("Set"), &mdma_usb(), Assert),
        ]);
        let info = p.recording(&id).unwrap();
        assert_eq!(info.parts.len(), 1);
        assert_eq!(info.metadata.title, Some(title("Set")));
    }

    #[test]
    fn a_retract_clears_the_current_title_and_the_replaced_one_does_not_come_back() {
        let id = recording(1);
        let p = project(&[
            line(id, &parts([hash("01")]), &mdma_usb(), Assert),
            line(id, &title("First"), &mdma_usb(), Assert),
            line(id, &title("Second"), &mdma_usb(), Assert),
            line(id, &title("Second"), &mdma_usb(), Retract),
        ]);
        assert_eq!(p.recording(&id).unwrap().metadata.title, None);

        // A retract of a value that was replaced clears nothing.
        let p = project(&[
            line(id, &title("First"), &mdma_usb(), Assert),
            line(id, &title("Second"), &mdma_usb(), Assert),
            line(id, &title("First"), &mdma_usb(), Retract),
        ]);
        assert_eq!(
            p.recording(&id).unwrap().metadata.title,
            Some(title("Second"))
        );
    }

    #[test]
    fn an_unreadable_metadata_value_is_counted_and_the_last_good_one_stands() {
        let id = recording(1);
        let entity = id.entity();
        let p = project(&[
            line(id, &title("Good"), &mdma_usb(), Assert),
            raw(&entity, "recordings.title", serde_json::json!(""), Assert),
            raw(&entity, "recordings.title", serde_json::json!(7), Assert),
            raw(
                &entity,
                "recordings.date",
                serde_json::json!("2026-02-30"),
                Assert,
            ),
            raw(
                &entity,
                "recordings.cover",
                serde_json::json!("sha256:9fb4105e"),
                Assert,
            ),
        ]);
        assert_eq!(p.unreadable(), 4);
        let metadata = p.recording(&id).unwrap().metadata;
        assert_eq!(metadata.title, Some(title("Good")));
        assert_eq!(metadata.date, None);
        assert_eq!(metadata.cover, None);
    }

    fn cover_hash(byte: &str) -> CoverHash {
        hash(byte).into()
    }

    #[test]
    fn the_referenced_covers_are_the_latest_of_every_recording_in_any_state() {
        let (active, binned) = (recording(1), recording(2));
        let (purged, bare) = (recording(3), recording(4));
        let cover =
            |id, byte: &str| line(id, &RecordingCover(cover_hash(byte)), &mdma_usb(), Assert);
        let p = project(&[
            line(active, &parts([hash("01")]), &mdma_usb(), Assert),
            line(binned, &parts([hash("02")]), &mdma_usb(), Assert),
            line(purged, &parts([hash("03")]), &mdma_usb(), Assert),
            cover(active, "aa"),
            cover(binned, "bb"),
            cover(purged, "cc"),
            // The cover of an entity that states nothing else.
            cover(bare, "dd"),
            // A replaced cover is not referenced; the same cover twice counts once.
            cover(active, "ee"),
            cover(bare, "ee"),
            lifecycle_line(binned, Lifecycle::Binned, &user(), Assert),
            lifecycle_line(purged, Lifecycle::Purged, &user(), Assert),
        ]);
        assert_eq!(
            p.referenced_covers(),
            vec![cover_hash("bb"), cover_hash("cc"), cover_hash("ee")]
        );
    }

    #[test]
    fn a_retracted_cover_is_not_referenced() {
        let id = recording(1);
        let cover = RecordingCover(cover_hash("aa"));
        let p = project(&[
            line(id, &cover, &mdma_usb(), Assert),
            line(id, &cover, &mdma_usb(), Retract),
        ]);
        assert_eq!(p.referenced_covers(), vec![]);
    }

    #[test]
    fn an_unreadable_cover_of_a_recording_is_counted_apart() {
        let id = recording(1);
        let entity = id.entity();
        let p = project(&[
            raw(
                &entity,
                "recordings.cover",
                serde_json::json!("sha256:9fb4105e"),
                Assert,
            ),
            raw(&entity, "recordings.title", serde_json::json!(7), Assert),
            // Not a recording, and not a cover: neither is a recording's cover.
            raw(
                &Subject::from(hash("0a")).entity(),
                "recordings.cover",
                serde_json::json!("sha256:9fb4105e"),
                Assert,
            ),
            // Corrupt JSON cannot be told to be a cover line: unreadable, but not counted here.
            "{ \"entity\": \"recording:".to_owned(),
        ]);
        assert_eq!(p.unreadable(), 4);
        assert_eq!(p.unreadable_covers(), vec![id]);
        assert_eq!(project(&[]).unreadable_covers(), vec![]);
    }

    #[test]
    fn metadata_about_a_take_is_unreadable_there() {
        let p = project(&[line(hash("0a"), &title("Nope"), &mdma_usb(), Assert)]);
        assert_eq!(p.unreadable(), 1);
        assert_eq!(p.takes(None), vec![]);
    }

    #[test]
    fn the_date_is_the_stated_one_else_the_recorders_day() {
        let id = recording(1);
        let at = RecordedReading::At(reading("2026-03-14 23:11:37"));
        let recorded = project(&[line(id, &at, &mdma_usb(), Assert)]);
        assert_eq!(
            recorded.recording(&id).unwrap().date(),
            Some(date("2026-03-14"))
        );
        let stated = project(&[
            line(id, &at, &mdma_usb(), Assert),
            line(id, &date("2026-03-20"), &mdma_usb(), Assert),
        ]);
        assert_eq!(
            stated.recording(&id).unwrap().date(),
            Some(date("2026-03-20"))
        );
        let day_only = project(&[line(
            id,
            &RecordedReading::Date(NaiveDate::from_ymd_opt(2026, 3, 9).unwrap()),
            &mdma_usb(),
            Assert,
        )]);
        assert_eq!(
            day_only.recording(&id).unwrap().date(),
            Some(date("2026-03-09"))
        );
        let neither = project(&[line(id, &parts([]), &mdma_usb(), Assert)]);
        assert_eq!(neither.recording(&id).unwrap().date(), None);
        // A date that was retracted falls back to the recorder's.
        let cleared = project(&[
            line(id, &at, &mdma_usb(), Assert),
            line(id, &date("2026-03-20"), &mdma_usb(), Assert),
            line(id, &date("2026-03-20"), &mdma_usb(), Retract),
        ]);
        assert_eq!(
            cleared.recording(&id).unwrap().date(),
            Some(date("2026-03-14"))
        );
    }

    // ---- measurements -------------------------------------------------------------------

    fn measured(peak: f64, parts: &[CanonicalHash]) -> RecordingMeasurements {
        RecordingMeasurements {
            sample_peak: recordings_facts::SamplePeak::new(peak).unwrap(),
            parts_key: recordings_facts::PartsKey::of(parts),
        }
    }

    #[test]
    fn a_recording_nobody_measured_states_none() {
        let id = recording(1);
        let p = project(&[line(id, &parts([hash("01")]), &mdma_usb(), Assert)]);
        assert_eq!(p.recording(&id).unwrap().measurements, None);
    }

    #[test]
    fn the_latest_measurements_win_and_say_which_parts_they_are_of() {
        let id = recording(1);
        let (one, both) = (vec![hash("01")], vec![hash("01"), hash("02")]);
        let p = project(&[
            line(id, &parts([hash("01")]), &mdma_usb(), Assert),
            line(id, &measured(0.5, &one), &mdma_usb(), Assert),
            line(id, &parts([hash("01"), hash("02")]), &mdma_usb(), Assert),
            line(id, &measured(0.8, &both), &mdma_usb(), Assert),
        ]);
        let info = p.recording(&id).unwrap();
        assert_eq!(info.measurements, Some(measured(0.8, &both)));
        assert_eq!(info.parts.len(), 2, "the measurement touches no part");
        assert_eq!(p.unreadable(), 0);
    }

    #[test]
    fn measurements_of_other_parts_are_still_held_and_the_reader_compares_the_keys() {
        // The fold does not judge staleness: it holds what was stated, and the key says of what.
        let id = recording(1);
        let p = project(&[
            line(id, &parts([hash("01"), hash("02")]), &mdma_usb(), Assert),
            line(id, &measured(0.5, &[hash("01")]), &mdma_usb(), Assert),
        ]);
        let info = p.recording(&id).unwrap();
        let current = recordings_facts::PartsKey::of(&[hash("01"), hash("02")]);
        assert!(!info.measurements.unwrap().is_current(&current));
    }

    #[test]
    fn a_retract_clears_the_measurements_and_a_bad_peak_is_unreadable() {
        let id = recording(1);
        let one = [hash("01")];
        let p = project(&[
            line(id, &measured(0.5, &one), &mdma_usb(), Assert),
            line(id, &measured(0.5, &one), &mdma_usb(), Retract),
        ]);
        assert_eq!(p, RecordingsProjection::default());

        let entity = id.entity();
        let key = recordings_facts::PartsKey::of(&one);
        let p = project(&[
            line(id, &measured(0.5, &one), &mdma_usb(), Assert),
            raw(
                &entity,
                "recordings.measurements",
                serde_json::json!({"sample_peak": -1.0, "parts_key": key.hash().as_str()}),
                Assert,
            ),
        ]);
        assert_eq!(p.unreadable(), 1);
        assert_eq!(
            p.recording(&id).unwrap().measurements,
            Some(measured(0.5, &one))
        );
    }

    #[test]
    fn measurements_about_a_take_are_unreadable_there() {
        let p = project(&[line(
            hash("0a"),
            &measured(0.5, &[hash("01")]),
            &mdma_usb(),
            Assert,
        )]);
        assert_eq!(p.unreadable(), 1);
        assert_eq!(p.takes(None), vec![]);
    }

    // ---- lifecycle ----------------------------------------------------------------------

    /// A `library.lifecycle` line about the entity of `subject`.
    fn lifecycle_line(
        subject: impl Into<Subject>,
        state: Lifecycle,
        by: &FactSource,
        operation: Operation,
    ) -> String {
        let fact = Fact::new(
            ContentHash::new(subject.into().entity()),
            state.encode().unwrap(),
            DateTime::from_timestamp(1_780_000_000, 0).unwrap(),
            by.clone(),
            operation,
        );
        serde_json::to_string(&fact).unwrap()
    }

    fn user() -> FactSource {
        FactSource::new("mdma", "1.0.0", "User")
    }

    /// A recording with one take, as an import leaves it.
    fn imported(id: RecordingId, take: &CanonicalHash) -> Vec<String> {
        vec![
            line(
                take.clone(),
                &take_info(96_000, 96_000),
                &mdma_usb(),
                Assert,
            ),
            line(
                take.clone(),
                &import_record(1, "a.wav"),
                &mdma_usb(),
                Assert,
            ),
            line(id, &parts([take.clone()]), &mdma_usb(), Assert),
        ]
    }

    fn ids(recordings: Vec<RecordingInfo>) -> Vec<RecordingId> {
        recordings.iter().map(|r| r.id).collect()
    }

    #[test]
    fn a_recording_nobody_binned_is_active() {
        let id = recording(1);
        let p = project(&imported(id, &hash("01")));
        assert_eq!(p.recording(&id).unwrap().state, RecordingState::Active);
        assert_eq!(ids(p.recordings()), vec![id]);
        assert_eq!(p.binned_recordings(), vec![]);
    }

    #[test]
    fn bin_hides_a_recording_from_the_list_and_restore_shows_it_again() {
        let (id, other) = (recording(1), recording(2));
        let mut lines = imported(id, &hash("01"));
        lines.extend(imported(other, &hash("02")));
        lines.push(lifecycle_line(id, Lifecycle::Binned, &user(), Assert));
        let p = project(&lines);
        assert_eq!(ids(p.recordings()), vec![other], "binned is hidden");
        let binned = p.binned_recordings();
        assert_eq!(ids(binned.clone()), vec![id]);
        assert_eq!(binned[0].state, RecordingState::Binned);
        assert_eq!(binned[0].parts.len(), 1, "nothing of it is lost");
        assert_eq!(p.recording(&id).unwrap().state, RecordingState::Binned);

        lines.push(lifecycle_line(id, Lifecycle::Restored, &user(), Assert));
        let p = project(&lines);
        // Neither states a time, so they come by id.
        assert_eq!(ids(p.recordings()), vec![id, other]);
        assert_eq!(p.binned_recordings(), vec![]);
        assert_eq!(p.recording(&id).unwrap().state, RecordingState::Active);
    }

    #[test]
    fn purged_hides_a_recording_and_is_listed_with_the_binned_as_purged() {
        let id = recording(1);
        let mut lines = imported(id, &hash("01"));
        lines.push(lifecycle_line(id, Lifecycle::Binned, &user(), Assert));
        lines.push(lifecycle_line(id, Lifecycle::Purged, &user(), Assert));
        let p = project(&lines);
        assert_eq!(p.recordings(), vec![]);
        let binned = p.binned_recordings();
        assert_eq!(ids(binned.clone()), vec![id]);
        assert_eq!(binned[0].state, RecordingState::Purged);
        assert_eq!(p.recording(&id).unwrap().state, RecordingState::Purged);
    }

    #[test]
    fn the_latest_lifecycle_wins_across_sources_in_stream_order() {
        let id = recording(1);
        let (console, cli) = (FactSource::new("console", "1.0.0", "User"), user());
        let state = |extra: Vec<String>| {
            let mut lines = imported(id, &hash("01"));
            lines.extend(extra);
            project(&lines).recording(&id).unwrap().state
        };
        // One source binned, another restored later: restored.
        assert_eq!(
            state(vec![
                lifecycle_line(id, Lifecycle::Binned, &cli, Assert),
                lifecycle_line(id, Lifecycle::Restored, &console, Assert),
            ]),
            RecordingState::Active
        );
        // And the other way round: binned.
        assert_eq!(
            state(vec![
                lifecycle_line(id, Lifecycle::Restored, &console, Assert),
                lifecycle_line(id, Lifecycle::Binned, &cli, Assert),
            ]),
            RecordingState::Binned
        );
        // The same source asserting again replaces its own value.
        assert_eq!(
            state(vec![
                lifecycle_line(id, Lifecycle::Binned, &cli, Assert),
                lifecycle_line(id, Lifecycle::Restored, &cli, Assert),
                lifecycle_line(id, Lifecycle::Binned, &cli, Assert),
            ]),
            RecordingState::Binned
        );
        // Retracting the latest value shows the other source's value that is current.
        assert_eq!(
            state(vec![
                lifecycle_line(id, Lifecycle::Binned, &cli, Assert),
                lifecycle_line(id, Lifecycle::Binned, &console, Assert),
                lifecycle_line(id, Lifecycle::Binned, &console, Retract),
            ]),
            RecordingState::Binned
        );
        assert_eq!(
            state(vec![
                lifecycle_line(id, Lifecycle::Binned, &cli, Assert),
                lifecycle_line(id, Lifecycle::Binned, &cli, Retract),
            ]),
            RecordingState::Active
        );
    }

    #[test]
    fn a_binned_or_purged_recording_keeps_its_takes_and_their_owners_in_list_takes() {
        // This is what stops a re-import: the takes' import records and owners stay.
        let (binned, purged, active) = (recording(1), recording(2), recording(3));
        let (a, b, c) = (hash("0a"), hash("0b"), hash("0c"));
        let mut lines = imported(binned, &a);
        lines.extend(imported(purged, &b));
        lines.extend(imported(active, &c));
        lines.push(lifecycle_line(binned, Lifecycle::Binned, &user(), Assert));
        lines.push(lifecycle_line(purged, Lifecycle::Purged, &user(), Assert));
        let p = project(&lines);
        let rows = p.takes(None);
        assert_eq!(rows.len(), 3);
        for (row, owner) in rows.iter().zip([binned, purged, active]) {
            assert_eq!(row.recordings, vec![owner], "{}", row.take.as_str());
            assert_eq!(row.imports.len(), 1, "the import record stays");
        }
        let by_device = p.takes(Some(&device(1)));
        assert_eq!(by_device.len(), 3);
        assert_eq!(by_device[0].recordings, vec![binned]);
        assert_eq!(by_device[1].recordings, vec![purged]);
    }

    #[test]
    fn facts_of_a_name_or_a_life_state_alone_make_no_listed_recording() {
        let (named, binned, real) = (recording(1), recording(2), recording(3));
        let mut lines = vec![
            line(named, &title("Ghost"), &mdma_usb(), Assert),
            lifecycle_line(binned, Lifecycle::Binned, &user(), Assert),
        ];
        let p = project(&lines);
        assert_eq!(p.recordings(), vec![]);
        assert_eq!(p.binned_recordings(), vec![]);
        // The entity still answers by id, with what it states.
        assert_eq!(p.recording(&binned).unwrap().state, RecordingState::Binned);
        assert_eq!(
            p.recording(&named).unwrap().metadata.title,
            Some(title("Ghost"))
        );

        // Once it states a part (or an origin) it is a recording, listed by its state.
        lines.push(line(binned, &parts([hash("01")]), &mdma_usb(), Assert));
        lines.push(line(real, &origin(1, false), &mdma_usb(), Assert));
        let p = project(&lines);
        assert_eq!(ids(p.recordings()), vec![real]);
        assert_eq!(ids(p.binned_recordings()), vec![binned]);
    }

    #[test]
    fn a_lifecycle_about_a_take_is_unreadable_there() {
        let p = project(&[lifecycle_line(
            hash("0a"),
            Lifecycle::Binned,
            &user(),
            Assert,
        )]);
        assert_eq!(p.unreadable(), 1);
        assert_eq!(p.takes(None), vec![]);
    }

    #[test]
    fn a_malformed_lifecycle_is_counted_and_the_last_good_state_stands() {
        let id = recording(1);
        let mut lines = imported(id, &hash("01"));
        lines.push(lifecycle_line(id, Lifecycle::Binned, &user(), Assert));
        lines.push(raw(
            &id.entity(),
            "library.lifecycle",
            serde_json::json!("shredded"),
            Assert,
        ));
        let p = project(&lines);
        assert_eq!(p.unreadable(), 1);
        assert_eq!(p.recording(&id).unwrap().state, RecordingState::Binned);
    }

    // ---- properties ---------------------------------------------------------------------

    /// A pool of lines over two recordings and two takes: asserts, retracts (live and not),
    /// a second source, and lines that cannot be read.
    fn pool() -> Vec<String> {
        let (r1, r2) = (recording(1), recording(2));
        let (t1, t2) = (hash("01"), hash("02"));
        let other = source("other");
        let at = RecordedReading::At(reading("2026-03-14 23:11:37"));
        vec![
            line(r1, &parts([t1.clone()]), &mdma_usb(), Assert),
            line(r1, &parts([t1.clone(), t2.clone()]), &mdma_usb(), Assert),
            line(r1, &parts([t1.clone()]), &mdma_usb(), Retract),
            line(r1, &parts([t2.clone()]), &other, Assert),
            line(r1, &origin(1, true), &mdma_usb(), Assert),
            line(r1, &origin(1, true), &mdma_usb(), Retract),
            line(r2, &at, &mdma_usb(), Assert),
            line(r2, &at, &other, Retract),
            line(r2, &parts([t2.clone()]), &mdma_usb(), Assert),
            line(t1.clone(), &take_info(96_000, 96_000), &mdma_usb(), Assert),
            line(t1.clone(), &import_record(1, "a.wav"), &mdma_usb(), Assert),
            line(t1.clone(), &import_record(1, "a.wav"), &mdma_usb(), Retract),
            line(t2.clone(), &take_info(48_000, 48_000), &mdma_usb(), Assert),
            line(t2.clone(), &import_record(2, "b.wav"), &mdma_usb(), Assert),
            line(t2, &import_record(1, "c.wav"), &mdma_usb(), Assert),
            line(t1, &parts([]), &mdma_usb(), Assert),
            line(r1, &title("One"), &mdma_usb(), Assert),
            line(r1, &title("Two"), &other, Assert),
            line(r1, &title("One"), &mdma_usb(), Retract),
            line(r2, &date("2026-03-20"), &mdma_usb(), Assert),
            line(r2, &RecordingCover(hash("cd").into()), &mdma_usb(), Assert),
            line(r1, &measured(0.5, &[hash("01")]), &mdma_usb(), Assert),
            line(r1, &measured(0.5, &[hash("01")]), &mdma_usb(), Retract),
            line(r2, &measured(0.9, &[hash("02")]), &other, Assert),
            lifecycle_line(r1, Lifecycle::Binned, &mdma_usb(), Assert),
            lifecycle_line(r1, Lifecycle::Restored, &other, Assert),
            lifecycle_line(r2, Lifecycle::Purged, &other, Assert),
            lifecycle_line(r2, Lifecycle::Purged, &other, Retract),
            "{not json".to_string(),
        ]
    }

    /// What a reader sees of a projection, for comparing two that were built differently.
    fn view(
        p: &RecordingsProjection,
    ) -> (Vec<RecordingInfo>, Vec<RecordingInfo>, Vec<TakeRow>, usize) {
        (
            p.recordings(),
            p.binned_recordings(),
            p.takes(None),
            p.unreadable(),
        )
    }

    proptest! {
        /// The fold of a log equals applying its lines in chunks, reading in between.
        #[test]
        fn project_equals_incremental_application_over_any_chunking(
            picks in proptest::collection::vec(0..pool().len(), 0..40),
            cuts in proptest::collection::vec(0usize..40, 0..6),
        ) {
            let pool = pool();
            let lines: Vec<String> = picks.iter().map(|i| pool[*i].clone()).collect();
            let whole = project(&lines);

            let mut cuts = cuts;
            cuts.push(lines.len());
            cuts.sort_unstable();
            let mut incremental = RecordingsProjection::default();
            let mut from = 0;
            for cut in cuts {
                let cut = cut.min(lines.len());
                for line in &lines[from.min(cut)..cut] {
                    incremental.apply_line(line);
                }
                from = from.max(cut);
                let _ = view(&incremental);
            }
            prop_assert_eq!(&incremental, &whole);
            prop_assert_eq!(view(&incremental), view(&whole));
        }

        /// Interleaving the lines of different subjects changes nothing, as long as each
        /// subject's own lines keep their order.
        #[test]
        fn lines_of_different_subjects_commute(
            picks in proptest::collection::vec(0..pool().len(), 0..40),
            keys in proptest::collection::vec(any::<u8>(), 40),
        ) {
            let pool = pool();
            let lines: Vec<String> = picks.iter().map(|i| pool[*i].clone()).collect();
            let entity = |line: &String| -> String {
                serde_json::from_str::<serde_json::Value>(line)
                    .ok()
                    .and_then(|v| v["entity"].as_str().map(str::to_owned))
                    .unwrap_or_default()
            };
            // Move whole subjects around: stable-sort by a key chosen per subject.
            let mut shuffled = lines.clone();
            shuffled.sort_by_key(|l| {
                let e = entity(l);
                keys[e.bytes().map(usize::from).sum::<usize>() % keys.len()]
            });
            prop_assert_eq!(view(&project(&shuffled)), view(&project(&lines)));
        }
    }
}
