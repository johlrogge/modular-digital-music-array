//! What the library's `ListTakes` says, as the maps the import planner and the dedup step use
//! (ADR-039 §6.5, brief §1.5 and §1.5a).
//!
//! Two questions, answered from different asks. *Was this card file imported already?* is asked of
//! `ListTakes { device: Some(card) }`: [`known_takes`]. *Is this WAV already stored, from any card?*
//! is asked of `ListTakes { device: None }`: [`known_wavs`]. The device filter of the first must
//! not leak into the second, or a take imported from one card would be copied again from another.
//!
//! These live here and not in `recorder_import` because that crate does not know the library's
//! wire types, and not in `library_ipc_protocol` because the wire does not know the planner.

use library_ipc_protocol::TakeRow;
use music_primitives::CanonicalHash;
use recorder_import::{KnownTake, RecorderProfile, TakeKey};
use recordings_facts::{SourceDevice, StoredAs};
use std::collections::{HashMap, HashSet};

/// The imports of `device` in `rows`, keyed as the planner asks: a file of the card is known when
/// the library has an import record with its name, length and modification time. An import whose
/// name is no recorder's take name is skipped: the planner would never ask for it. If two takes
/// claim one key, the later row wins.
pub fn known_takes(rows: &[TakeRow], device: &SourceDevice) -> HashMap<TakeKey, KnownTake> {
    let mut known = HashMap::new();
    for row in rows {
        for import in row.imports.iter().filter(|i| &i.device == device) {
            let Some(name) = RecorderProfile::ALL
                .iter()
                .find_map(|profile| profile.parse_take_name(&import.original_name))
            else {
                continue;
            };
            known.insert(
                TakeKey {
                    name,
                    file_len: import.file_len,
                    modified: import.modified,
                },
                KnownTake {
                    take: row.take.clone(),
                    recordings: row.recordings.clone(),
                },
            );
        }
    }
    known
}

/// Every WAV the library holds a take of, whatever card it came from: the hash of the WAV, to the
/// take that has its audio. A take that was encoded holds the WAV's hash as `encoded_from`; a take
/// kept as a WAV is its own WAV. `rows` must be the answer to `ListTakes { device: None }`.
pub fn known_wavs(rows: &[TakeRow]) -> HashMap<CanonicalHash, CanonicalHash> {
    let mut wavs = HashMap::new();
    for row in rows {
        match (&row.encoded_from, row.stored) {
            (Some(wav), _) => {
                wavs.insert(wav.clone(), row.take.clone());
            }
            (None, Some(StoredAs::Wav)) => {
                wavs.insert(row.take.clone(), row.take.clone());
            }
            (None, Some(StoredAs::Flac) | None) => {}
        }
    }
    wavs
}

/// The takes the library states as stored whose file is not in the store: purged (ADR-039 §11),
/// or lost. `holds` says whether the store has the file of a take stored `as`. A take whose
/// storage is not stated is not counted: nothing says there is a file to miss.
///
/// A take without its blob is still *known* (its import record stays: that is what keeps a card
/// from being imported again), but it is not stored: the dedup of a WAV by its hash never points
/// at it, and a restore copies it again.
pub fn missing_blobs(
    rows: &[TakeRow],
    holds: impl Fn(&CanonicalHash, StoredAs) -> bool,
) -> HashSet<CanonicalHash> {
    rows.iter()
        .filter(|row| row.stored.is_some_and(|stored| !holds(&row.take, stored)))
        .map(|row| row.take.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, NaiveDateTime};
    use music_primitives::{ContentHash, RecordingId};
    use pretty_assertions::assert_eq;
    use recorder_import::RecorderTime;
    use recordings_facts::ImportRecord;
    use uuid::Uuid;

    fn hash(n: u8) -> CanonicalHash {
        CanonicalHash::try_from(ContentHash::new(format!(
            "sha256:{n:02x}{}",
            "0".repeat(62)
        )))
        .unwrap()
    }

    fn device(n: u128) -> SourceDevice {
        SourceDevice::new(Uuid::from_u128(n))
    }

    fn time(text: &str) -> RecorderTime {
        RecorderTime::new(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").unwrap())
    }

    fn import(device: SourceDevice, name: &str, file_len: u64) -> ImportRecord {
        ImportRecord {
            device,
            original_name: name.to_string(),
            file_len,
            data_size: file_len - 44,
            modified: time("2026-03-14 23:11:37"),
            edited: false,
            head_sha256: "aa".repeat(32),
            tail_sha256: "bb".repeat(32),
            imported_at: DateTime::from_timestamp(1_780_000_000, 0).unwrap(),
        }
    }

    fn row(take: u8, imports: Vec<ImportRecord>) -> TakeRow {
        TakeRow {
            take: hash(take),
            stored: Some(StoredAs::Flac),
            encoded_from: Some(hash(take + 100)),
            imports,
            recordings: Vec::new(),
        }
    }

    fn key(name: &str, file_len: u64) -> TakeKey {
        TakeKey {
            name: RecorderProfile::Dr40x.parse_take_name(name).unwrap(),
            file_len,
            modified: time("2026-03-14 23:11:37"),
        }
    }

    #[test]
    fn only_the_imports_from_this_card_are_known() {
        let (card, other) = (device(1), device(2));
        let mut shared = row(2, vec![import(other, "260314_0100.wav", 2000)]);
        shared.imports.push(import(card, "260314_0100.wav", 2000));
        let rows = [
            row(1, vec![import(card, "260314_0099.wav", 1000)]),
            shared,
            row(3, vec![import(other, "260314_0101.wav", 3000)]),
        ];
        let known = known_takes(&rows, &card);
        assert_eq!(known.len(), 2);
        assert_eq!(known[&key("260314_0099.wav", 1000)].take, hash(1));
        assert_eq!(known[&key("260314_0100.wav", 2000)].take, hash(2));
        assert!(!known.contains_key(&key("260314_0101.wav", 3000)));
        assert_eq!(known_takes(&rows, &device(9)), HashMap::new());
    }

    #[test]
    fn a_known_take_carries_every_recording_that_holds_it() {
        let card = device(1);
        let mut one = row(1, vec![import(card, "260314_0099.wav", 1000)]);
        let (a, b) = (
            RecordingId::new(Uuid::from_u128(10)),
            RecordingId::new(Uuid::from_u128(11)),
        );
        one.recordings = vec![a, b];
        let known = known_takes(&[one], &card);
        assert_eq!(known[&key("260314_0099.wav", 1000)].recordings, [a, b]);
    }

    #[test]
    fn length_and_time_tell_two_files_of_one_name_apart() {
        let card = device(1);
        let mut later = import(card, "260314_0099.wav", 1000);
        later.modified = time("2026-03-15 08:00:00");
        let rows = [
            row(1, vec![import(card, "260314_0099.wav", 1000)]),
            row(2, vec![later]),
        ];
        let known = known_takes(&rows, &card);
        assert_eq!(known.len(), 2);
    }

    #[test]
    fn an_import_under_a_name_that_is_no_take_name_is_skipped() {
        let card = device(1);
        let rows = [row(1, vec![import(card, "holiday.wav", 1000)])];
        assert_eq!(known_takes(&rows, &card), HashMap::new());
    }

    #[test]
    fn a_take_whose_file_the_store_does_not_hold_is_missing_and_one_without_storage_is_not() {
        let kept = row(1, vec![]);
        let gone = row(2, vec![]);
        let gone_wav = TakeRow {
            stored: Some(StoredAs::Wav),
            ..row(3, vec![])
        };
        let unstated = TakeRow {
            stored: None,
            ..row(4, vec![])
        };
        // The store holds take 1 (as a FLAC) and a WAV of take 2 only: take 2 is stated as a
        // FLAC, so that WAV is not its file.
        let holds = |take: &CanonicalHash, stored: StoredAs| {
            (*take == hash(1) && stored == StoredAs::Flac)
                || (*take == hash(2) && stored == StoredAs::Wav)
        };
        assert_eq!(
            missing_blobs(&[kept, gone, gone_wav, unstated], holds),
            HashSet::from([hash(2), hash(3)])
        );
        assert_eq!(missing_blobs(&[], holds), HashSet::new());
    }

    #[test]
    fn the_wav_index_spans_every_device_and_both_ways_a_wav_is_stored() {
        let (card, other) = (device(1), device(2));
        let encoded = row(1, vec![import(card, "260314_0099.wav", 1000)]);
        let encoded_elsewhere = row(2, vec![import(other, "260314_0100.wav", 2000)]);
        let kept = TakeRow {
            take: hash(3),
            stored: Some(StoredAs::Wav),
            encoded_from: None,
            imports: vec![import(other, "260314_0101.wav", 3000)],
            recordings: Vec::new(),
        };
        let bare = TakeRow {
            take: hash(4),
            stored: None,
            encoded_from: None,
            imports: Vec::new(),
            recordings: Vec::new(),
        };
        let flac_without_source = TakeRow {
            take: hash(5),
            stored: Some(StoredAs::Flac),
            encoded_from: None,
            imports: Vec::new(),
            recordings: Vec::new(),
        };
        let wavs = known_wavs(&[encoded, encoded_elsewhere, kept, bare, flac_without_source]);
        assert_eq!(
            wavs,
            HashMap::from([
                (hash(101), hash(1)),
                (hash(102), hash(2)),
                (hash(3), hash(3)),
            ])
        );
    }
}
