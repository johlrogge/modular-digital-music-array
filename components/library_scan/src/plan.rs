//! What an import would do with each file, from the hashes and the node's answer.

use crate::hash::{FileHash, HashFailure, Hashed, Hashes};
use crate::known::PlanError;
use crate::scan::{Scan, ScanFile};
use library_ipc_client::{ContentHash, FileIdentity, FileMatch, KnownTier, MatchTier, TrackState};
use std::collections::HashMap;

/// What an import would do with a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The node has nothing like it: it would be imported. The hashes it was asked about by
    /// are kept, for what imports it (the upload's checksum, the copy's content).
    New { hashes: Hashes },
    /// The node has this very file, or the original it was converted from.
    Have {
        converted: bool,
        entity: ContentHash,
    },
    /// The node has the same audio (under other tags).
    Retagged { by: MatchTier, entity: ContentHash },
    /// The node had it and it is deleted there: skipped.
    Deleted { entity: ContentHash },
    /// The node purged this very file's track from the bin (ADR-055): the file is sent and the
    /// ingest puts its audio back (the restore). Counted in `new` too, as it is sent.
    Restore { entity: ContentHash, hashes: Hashes },
    /// The node purged a track this file only stands behind (the original of a converted
    /// track, or the same audio under other bytes): skipped, a re-add does not restore it yet.
    Purged { entity: ContentHash },
    /// The node knows it in a way this build has no word for (a tier of a newer node): never
    /// uploaded, as it is surely there.
    KnownByNewer { entity: ContentHash },
    /// The same bytes as an earlier file of this scan, which stands for both.
    SameAsEarlier { first: String },
    /// The file could not be read.
    Unreadable(HashFailure),
    /// The hashing was cancelled before it came to the file.
    Cancelled,
}

impl Outcome {
    fn of(found: &FileMatch, hashes: Hashes) -> Self {
        match found {
            FileMatch::New => Self::New { hashes },
            FileMatch::Known {
                entity,
                // (a state of a newer node is skipped too: never uploaded blindly)
                state: TrackState::Deleted | TrackState::Unknown,
                ..
            } => Self::Deleted {
                entity: entity.clone(),
            },
            // Only the file's OWN bytes bring a purged track back. A Content-tier answer may
            // name another entity (a track a `Replaces` lineage leads to): the node would not
            // restore that one from this file, so none is promised.
            FileMatch::Known {
                entity,
                by: KnownTier::Content,
                state: TrackState::Purged,
                ..
            } if *entity == hashes.content => Self::Restore {
                entity: entity.clone(),
                hashes,
            },
            FileMatch::Known {
                entity,
                state: TrackState::Purged,
                ..
            } => Self::Purged {
                entity: entity.clone(),
            },
            FileMatch::Known {
                entity,
                by: KnownTier::Content,
                ..
            } => Self::Have {
                converted: false,
                entity: entity.clone(),
            },
            FileMatch::Known {
                entity,
                by: KnownTier::EncodedFrom,
                ..
            } => Self::Have {
                converted: true,
                entity: entity.clone(),
            },
            FileMatch::Known {
                entity,
                by: KnownTier::Audio,
                ..
            } => Self::Retagged {
                by: MatchTier::Audio,
                entity: entity.clone(),
            },
            FileMatch::Known {
                entity,
                by: KnownTier::Pcm,
                ..
            } => Self::Retagged {
                by: MatchTier::Pcm,
                entity: entity.clone(),
            },
            FileMatch::Known {
                entity,
                by: KnownTier::Unknown,
                ..
            } => Self::KnownByNewer {
                entity: entity.clone(),
            },
        }
    }
}

/// A file and what an import would do with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub file: ScanFile,
    pub outcome: Outcome,
}

/// For each file, the earlier file with the same ContentHash, if there is one. Such a
/// file is no news to the node: the earlier one stands for both.
fn earlier_twin(results: &[FileHash]) -> Vec<Option<usize>> {
    let mut first: HashMap<&str, usize> = HashMap::new();
    results
        .iter()
        .enumerate()
        .map(|(i, h)| match h {
            FileHash::Hashed(h) => {
                let twin = *first.entry(h.content.as_str()).or_insert(i);
                (twin != i).then_some(twin)
            }
            FileHash::Failed(_) | FileHash::Cancelled => None,
        })
        .collect()
}

impl Hashed {
    /// The identities to ask the node about: those of the files that could be read, each
    /// content once.
    pub fn identities(&self) -> Vec<FileIdentity> {
        self.to_ask()
            .map(|h| FileIdentity {
                content: h.content.clone(),
                audio: h.audio.clone(),
                pcm: h.pcm.clone(),
            })
            .collect()
    }

    /// The hashes of the files the node is asked about: readable, each content once.
    fn to_ask(&self) -> impl Iterator<Item = &Hashes> {
        self.results
            .iter()
            .zip(earlier_twin(&self.results))
            .filter(|(_, twin)| twin.is_none())
            .filter_map(|(h, _)| match h {
                FileHash::Hashed(h) => Some(h),
                FileHash::Failed(_) | FileHash::Cancelled => None,
            })
    }
}

/// What to do with each file, from the hashes and the node's answer for the identities
/// asked ([`Hashed::identities`], in order): exactly one answer for each.
pub fn plan(hashed: Hashed, matches: Vec<FileMatch>) -> Result<Vec<Planned>, PlanError> {
    let asked = hashed.to_ask().count();
    if matches.len() != asked {
        return Err(PlanError::AnswerLength {
            answered: matches.len(),
            asked,
        });
    }
    let twins = earlier_twin(&hashed.results);
    let names: Vec<String> = hashed.files.iter().map(|f| f.name.clone()).collect();
    let mut matches = matches.into_iter();
    hashed
        .files
        .into_iter()
        .zip(hashed.results)
        .zip(twins)
        .map(|((file, result), twin)| {
            let outcome = match (result, twin) {
                (FileHash::Failed(failure), _) => Outcome::Unreadable(failure),
                (FileHash::Cancelled, _) => Outcome::Cancelled,
                (FileHash::Hashed(_), Some(first)) => Outcome::SameAsEarlier {
                    first: names[first].clone(),
                },
                (FileHash::Hashed(hashes), None) => {
                    let found = matches.next().ok_or(PlanError::AnswerLength {
                        answered: asked,
                        asked: asked + 1,
                    })?;
                    Outcome::of(&found, hashes)
                }
            };
            Ok(Planned { file, outcome })
        })
        .collect()
}

/// How many files, and how many bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub files: usize,
    pub bytes: u64,
}

impl Tally {
    fn add(&mut self, file: &ScanFile) {
        self.files += 1;
        self.bytes += file.size;
    }
}

/// The plan in numbers.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub total: Tally,
    pub new: Tally,
    pub by_content: usize,
    pub converted: usize,
    pub retagged: usize,
    pub deleted: usize,
    /// Files that stand behind a track the node purged and cannot bring back: skipped.
    pub purged: usize,
    /// Files whose purged track is brought back by sending them (also counted in `new`).
    pub restored: usize,
    /// Files with the same bytes as an earlier one of the scan.
    pub twins: usize,
    /// Files and folders that could not be read (in the walk, or when hashing), and
    /// empty files.
    pub unreadable: usize,
    /// What the library cannot hold: names, links, and formats it does not take.
    pub unsupported: usize,
    /// Files the hashing did not come to.
    pub cancelled: usize,
}

impl Summary {
    /// The numbers of `planned`, and of what the walk of `scan` left out.
    pub fn of(planned: &[Planned], scan: &Scan) -> Self {
        let mut summary = Self {
            unreadable: scan.unreadable.len(),
            unsupported: scan.unsupported.len(),
            ..Self::default()
        };
        for Planned { file, outcome } in planned {
            summary.total.add(file);
            match outcome {
                Outcome::New { .. } => summary.new.add(file),
                Outcome::Have {
                    converted: false, ..
                } => summary.by_content += 1,
                Outcome::Have {
                    converted: true, ..
                } => summary.converted += 1,
                Outcome::Retagged { .. } => summary.retagged += 1,
                Outcome::Deleted { .. } => summary.deleted += 1,
                Outcome::Purged { .. } => summary.purged += 1,
                Outcome::Restore { .. } => {
                    summary.new.add(file);
                    summary.restored += 1;
                }
                // (counted with what this build cannot take in: the wire summary has no
                // place of its own for it)
                Outcome::KnownByNewer { .. } => summary.unsupported += 1,
                Outcome::SameAsEarlier { .. } => summary.twins += 1,
                Outcome::Unreadable(_) => summary.unreadable += 1,
                Outcome::Cancelled => summary.cancelled += 1,
            }
        }
        summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::hashes;
    use library_ipc_client::CanonicalHash;
    use pretty_assertions::assert_eq;
    use std::io::ErrorKind;
    use std::path::PathBuf;

    fn planned_file(name: &str, size: u64) -> ScanFile {
        ScanFile {
            path: PathBuf::from(format!("/m/{name}")),
            name: name.to_string(),
            size,
            mtime_ns: Some(1),
            dev: 0,
            ino: 0,
        }
    }

    fn entity(n: u8) -> ContentHash {
        ContentHash::from(CanonicalHash::from_sha256([n; 32]))
    }

    fn known(by: MatchTier, state: TrackState) -> FileMatch {
        FileMatch::Known {
            entity: entity(7),
            by: by.into(),
            state,
            others: 0,
        }
    }

    #[test]
    fn a_tier_of_a_newer_node_is_skipped_never_uploaded_and_counted_apart() {
        let newer = FileMatch::Known {
            entity: entity(7),
            by: KnownTier::Unknown,
            state: TrackState::Live,
            others: 0,
        };
        assert_eq!(
            Outcome::of(&newer, hashes(1)),
            Outcome::KnownByNewer { entity: entity(7) }
        );
        let planned = planned_from(vec![newer, FileMatch::New], &[Some(5), Some(6)]);
        let summary = Summary::of(&planned, &Scan::default());
        assert_eq!(
            (summary.unsupported, summary.new.files, summary.new.bytes),
            (1, 1, 6)
        );
        // (a deleted or purged track stays so, whatever the tier is called)
        for (state, want) in [
            (TrackState::Deleted, "deleted"),
            (TrackState::Purged, "purged"),
        ] {
            let m = FileMatch::Known {
                entity: entity(7),
                by: KnownTier::Unknown,
                state,
                others: 0,
            };
            let got = format!("{:?}", Outcome::of(&m, hashes(1))).to_lowercase();
            assert!(got.starts_with(want), "{got}");
        }
    }

    fn failure() -> HashFailure {
        HashFailure {
            kind: ErrorKind::PermissionDenied,
            reason: "permission denied".to_string(),
        }
    }

    fn hashed_of(results: Vec<FileHash>) -> Hashed {
        let files = (0..results.len())
            .map(|i| planned_file(&format!("f{i}.flac"), 1))
            .collect();
        Hashed { files, results }
    }

    /// A fake answer of the node, one per readable file, and the plan made of it.
    fn planned_from(answer: Vec<FileMatch>, sizes: &[Option<u64>]) -> Vec<Planned> {
        let files: Vec<ScanFile> = sizes
            .iter()
            .enumerate()
            .map(|(i, size)| planned_file(&format!("f{i}.flac"), size.unwrap_or(1)))
            .collect();
        let results = sizes
            .iter()
            .enumerate()
            .map(|(i, size)| match size {
                Some(_) => FileHash::Hashed(hashes(i as u8)),
                None => FileHash::Failed(failure()),
            })
            .collect();
        plan(Hashed { files, results }, answer).unwrap()
    }

    #[test]
    fn a_purged_tracks_own_file_is_sent_to_restore_it_and_other_matches_are_skipped() {
        let purged = |entity: ContentHash, by: MatchTier| FileMatch::Known {
            entity,
            by: by.into(),
            state: TrackState::Purged,
            others: 0,
        };
        let own = hashes(3).content;
        // the file's own bytes
        assert!(matches!(
            Outcome::of(&purged(own.clone(), MatchTier::Content), hashes(3)),
            Outcome::Restore { .. }
        ));
        // a Content-tier answer that names another entity (a `Replaces` alias): not promised
        assert!(matches!(
            Outcome::of(&purged(entity(7), MatchTier::Content), hashes(3)),
            Outcome::Purged { .. }
        ));
        // the original of a converted track, and the same audio under other bytes
        for by in [MatchTier::EncodedFrom, MatchTier::Audio, MatchTier::Pcm] {
            assert!(matches!(
                Outcome::of(&purged(own.clone(), by), hashes(3)),
                Outcome::Purged { .. }
            ));
        }
        let planned = vec![
            Planned {
                file: planned_file("a.flac", 10),
                outcome: Outcome::of(&purged(own, MatchTier::Content), hashes(3)),
            },
            Planned {
                file: planned_file("b.flac", 10),
                outcome: Outcome::of(&purged(entity(7), MatchTier::Content), hashes(3)),
            },
        ];
        let summary = Summary::of(&planned, &Scan::default());
        assert_eq!(
            (
                summary.restored,
                summary.new.files,
                summary.purged,
                summary.deleted
            ),
            (1, 1, 1, 0)
        );
    }

    #[test]
    fn every_kind_of_answer_has_its_place_in_the_summary() {
        let answer = vec![
            FileMatch::New,
            FileMatch::New,
            known(MatchTier::Content, TrackState::Live),
            known(MatchTier::EncodedFrom, TrackState::Live),
            known(MatchTier::Audio, TrackState::Live),
            known(MatchTier::Pcm, TrackState::Live),
            known(MatchTier::Content, TrackState::Deleted),
            known(MatchTier::Audio, TrackState::Deleted),
        ];
        let sizes = [
            Some(1_000_000_000),
            Some(500_000_000),
            Some(10),
            Some(10),
            Some(10),
            Some(10),
            Some(10),
            Some(10),
            None,
        ];
        let planned = planned_from(answer, &sizes);
        // the walk left out one name it cannot hold and one folder it could not read
        let scan = Scan {
            unsupported: vec![("a".into(), "b".into())],
            unreadable: vec![("c".into(), "d".into())],
            ..Scan::default()
        };
        assert_eq!(
            Summary::of(&planned, &scan),
            Summary {
                total: Tally {
                    files: 9,
                    bytes: 1_500_000_061
                },
                new: Tally {
                    files: 2,
                    bytes: 1_500_000_000
                },
                by_content: 1,
                converted: 1,
                retagged: 2,
                deleted: 2,
                purged: 0,
                restored: 0,
                twins: 0,
                unreadable: 2,
                unsupported: 1,
                cancelled: 0,
            }
        );
    }

    #[test]
    fn the_unreadable_file_takes_no_answer_and_keeps_why() {
        let planned = planned_from(vec![FileMatch::New], &[None, Some(5), None]);
        assert_eq!(planned[0].outcome, Outcome::Unreadable(failure()));
        assert_eq!(planned[1].outcome, Outcome::New { hashes: hashes(1) });
        assert_eq!(planned[2].outcome, Outcome::Unreadable(failure()));
    }

    #[test]
    fn a_cancelled_file_takes_no_answer_and_is_counted_apart() {
        let hashed = hashed_of(vec![FileHash::Hashed(hashes(1)), FileHash::Cancelled]);
        let planned = plan(hashed, vec![FileMatch::New]).unwrap();
        assert_eq!(planned[1].outcome, Outcome::Cancelled);
        let summary = Summary::of(&planned, &Scan::default());
        assert_eq!((summary.new.files, summary.cancelled), (1, 1));
        assert_eq!(summary.unreadable, 0);
    }

    #[test]
    fn too_few_or_too_many_answers_is_an_error() {
        let hashed = || {
            hashed_of(vec![
                FileHash::Hashed(hashes(1)),
                FileHash::Hashed(hashes(2)),
            ])
        };
        for answers in [vec![], vec![FileMatch::New], vec![FileMatch::New; 3]] {
            let n = answers.len();
            let err = plan(hashed(), answers).unwrap_err().to_string();
            assert!(
                err.contains(&format!("answered {n} files for 2 asked")),
                "{err}"
            );
        }
    }

    #[test]
    fn only_readable_files_are_asked_about() {
        let hashed = hashed_of(vec![
            FileHash::Hashed(hashes(1)),
            FileHash::Failed(failure()),
            FileHash::Hashed(hashes(2)),
            FileHash::Cancelled,
        ]);
        let asked = hashed.identities();
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[0].content, hashes(1).content);
        assert_eq!(asked[0].audio, hashes(1).audio);
        assert_eq!(asked[1].content, hashes(2).content);
        assert_eq!(asked[0].pcm, hashes(1).pcm);
        assert_eq!(asked[1].pcm, hashes(2).pcm);
    }

    #[test]
    fn the_pcm_hash_is_sent_for_aiff_and_wav_and_not_for_mp3_or_flac() {
        use audio_fixtures::testkit::{AiffBuilder, WavBuilder};
        let dir = tempfile::tempdir().unwrap();
        let mp3 = std::iter::repeat_n([0xFF, 0xFB, 0x90, 0x04], 8)
            .flat_map(|h| h.into_iter().chain([7u8; 96]))
            .collect::<Vec<u8>>();
        let files: Vec<ScanFile> = [
            ("a.aiff", AiffBuilder::new().frames(500).build()),
            ("b.wav", WavBuilder::new().frames(500).build()),
            ("c.mp3", mp3),
            ("d.flac", b"fLaC not decoded here".to_vec()),
        ]
        .into_iter()
        .map(|(name, bytes)| crate::test_support::scan_file(dir.path(), name, &bytes))
        .collect();
        let mut cache = crate::cache::HashCache::load(None, crate::cache::KeyScheme::path());
        let hashed = crate::hash::hash_all(
            files,
            &mut cache,
            2,
            &std::sync::atomic::AtomicBool::new(false),
            &crate::hash::hash_file,
            |_| {},
        )
        .unwrap();
        let asked = hashed.identities();
        let sent: Vec<bool> = asked.iter().map(|a| a.pcm.is_some()).collect();
        assert_eq!(sent, vec![true, true, false, false]);
    }

    #[test]
    fn a_folder_that_is_all_new_has_nothing_else() {
        let planned = planned_from(vec![FileMatch::New, FileMatch::New], &[Some(3), Some(4)]);
        let summary = Summary::of(&planned, &Scan::default());
        assert_eq!((summary.new.files, summary.new.bytes), (2, 7));
        assert_eq!(
            (
                summary.by_content,
                summary.converted,
                summary.retagged,
                summary.deleted,
                summary.unreadable,
                summary.unsupported
            ),
            (0, 0, 0, 0, 0, 0)
        );
    }

    #[test]
    fn a_file_twice_in_a_scan_is_asked_about_and_counted_once() {
        let files = vec![
            planned_file("a.flac", 10),
            planned_file("b.flac", 20),
            planned_file("copy-of-a.flac", 10),
        ];
        // a and its copy have the same hashes
        let results = vec![
            FileHash::Hashed(hashes(1)),
            FileHash::Hashed(hashes(2)),
            FileHash::Hashed(hashes(1)),
        ];
        let hashed = Hashed { files, results };
        let asked = hashed.identities();
        assert_eq!(asked.len(), 2, "the copy is not asked");
        assert_eq!(asked[0].content, hashes(1).content);
        assert_eq!(asked[1].content, hashes(2).content);

        let planned = plan(hashed, vec![FileMatch::New, FileMatch::New]).unwrap();
        assert_eq!(
            planned[2].outcome,
            Outcome::SameAsEarlier {
                first: "a.flac".to_string()
            }
        );
        let summary = Summary::of(&planned, &Scan::default());
        assert_eq!(
            (summary.new.files, summary.new.bytes),
            (2, 30),
            "{summary:?}"
        );
        assert_eq!(summary.twins, 1);
    }

    #[test]
    fn a_twin_of_a_file_that_cannot_be_read_is_not_a_twin() {
        let results = vec![
            FileHash::Failed(failure()),
            FileHash::Hashed(hashes(1)),
            FileHash::Hashed(hashes(1)),
        ];
        assert_eq!(earlier_twin(&results), vec![None, None, Some(1)]);
    }
}
