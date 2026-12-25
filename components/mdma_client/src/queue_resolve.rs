//! Resolving hashes against the playback queue.
//!
//! Adding to the queue resolves against the library's visible tracks
//! ([`crate::LibraryBackend::resolve_for_playback`]). Removing resolves against
//! what the queue holds, so an entry whose track has left the library can still
//! be named, even by a prefix. Both use the library's own prefix matcher: the queue
//! is indexed once ([`library_projection::PrefixIndex`]), as the library indexes its
//! catalogue for a batch, so resolving every row of a queue costs one pass over it.

use library_ipc_client::{
    resolved_entry, CanonicalHash, ClientError, ContentHash, NotCanonical, PlaylistEntry,
    ProtocolError, ResolveError, MAX_RESOLVE_TRACKS,
};
use library_projection::{HashedTrack, PrefixIndex, Unresolved};

/// A queue entry as a record the library's prefix matcher can resolve against.
/// It has no title, and a queue entry is never hidden.
pub(crate) struct QueueEntry<'a>(&'a ContentHash);

impl HashedTrack for QueueEntry<'_> {
    fn content_hash(&self) -> &str {
        self.0.as_str()
    }

    fn title(&self) -> Option<&str> {
        None
    }

    fn is_hidden(&self) -> bool {
        false
    }
}

pub(crate) fn queue_entries(queue: &[ContentHash]) -> Vec<QueueEntry<'_>> {
    queue.iter().map(QueueEntry).collect()
}

/// The canonical hash of the one entry of the indexed queue that `hash` names.
pub(crate) fn resolve_queue_entry(
    queue: &PrefixIndex<'_, QueueEntry<'_>>,
    hash: &ContentHash,
) -> Result<CanonicalHash, ResolveError> {
    let entry = queue
        .resolve(hash.as_str())
        .map_err(|unresolved| match unresolved {
            Unresolved::NotFound => ResolveError::NotInQueue { hash: hash.clone() },
            Unresolved::Ambiguous(_) => ResolveError::AmbiguousInQueue { hash: hash.clone() },
        })?;
    CanonicalHash::try_from(entry.0.clone()).map_err(|NotCanonical(returned)| {
        ResolveError::NotCanonical {
            hash: hash.clone(),
            returned,
        }
    })
}

/// The canonical hash of each of `hashes`, resolved against the entries of the
/// playback `queue` (as `QueueList` returns them), for removing. A hash that
/// names no entry, or several, fails the batch naming it.
pub fn resolve_in_queue(
    queue: &[ContentHash],
    hashes: &[ContentHash],
) -> Result<Vec<CanonicalHash>, ResolveError> {
    let entries = queue_entries(queue);
    let index = PrefixIndex::new(&entries);
    hashes
        .iter()
        .map(|hash| resolve_queue_entry(&index, hash))
        .collect()
}

/// How resolving one hash went against one set of tracks (the queue, or the
/// library).
pub(crate) enum Outcome {
    /// The set names one track.
    Found(CanonicalHash),
    /// The set has no such track, which says nothing against the other set. Holds
    /// the error to give if no set has it.
    Absent(ResolveError),
    /// The set could not say: ambiguous, not full, or the library failed.
    Refused(ResolveError),
}

impl Outcome {
    /// `result` as an outcome: an error `is_absent` accepts means the set has no
    /// such track; any other error refuses.
    pub(crate) fn classify(
        result: Result<CanonicalHash, ResolveError>,
        is_absent: impl FnOnce(&ResolveError) -> bool,
    ) -> Self {
        match result {
            Ok(found) => Outcome::Found(found),
            Err(e) if is_absent(&e) => Outcome::Absent(e),
            Err(e) => Outcome::Refused(e),
        }
    }

    /// The outcome of resolving against the queue: only `NotInQueue` is absent.
    pub(crate) fn of_queue(result: Result<CanonicalHash, ResolveError>) -> Self {
        Self::classify(result, |e| matches!(e, ResolveError::NotInQueue { .. }))
    }

    /// The outcome of resolving against the library: only `TrackNotFound` is
    /// absent (a hidden track is not found). Every other failure refuses.
    pub(crate) fn of_library(result: Result<CanonicalHash, ResolveError>) -> Self {
        Self::classify(result, |e| {
            matches!(
                e,
                ResolveError::Lookup {
                    source: ClientError::Protocol(ProtocolError::TrackNotFound { .. }),
                    ..
                }
            )
        })
    }
}

/// The one answer for `hash` from what the queue and the library each made of it.
pub(crate) fn combine(
    hash: &ContentHash,
    queue: Outcome,
    library: Outcome,
) -> Result<CanonicalHash, ResolveError> {
    match (queue, library) {
        (Outcome::Refused(e), _) | (_, Outcome::Refused(e)) => Err(e),
        (Outcome::Found(queued), Outcome::Found(library)) if queued == library => Ok(queued),
        (Outcome::Found(queued), Outcome::Found(library)) => {
            Err(ResolveError::AmbiguousAcrossQueueAndLibrary {
                hash: hash.clone(),
                queued,
                library,
            })
        }
        (Outcome::Found(found), Outcome::Absent(_))
        | (Outcome::Absent(_), Outcome::Found(found)) => Ok(found),
        (Outcome::Absent(_), Outcome::Absent(not_found)) => Err(not_found),
    }
}

/// The hashes to make the whole queue, and how many library requests resolving them took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueReplaceResolution {
    /// The canonical hash of each hash asked about, in order.
    pub hashes: Vec<CanonicalHash>,
    /// How many `ResolveTracks` requests were sent: one per [`MAX_RESOLVE_TRACKS`] hashes.
    pub library_requests: usize,
}

/// The canonical hash of each of `hashes`, for making them the whole `queue`: each is resolved
/// against the queue and, through `resolve_tracks` (one `ResolveTracks` request per
/// [`MAX_RESOLVE_TRACKS`] hashes), against the library, and the two answers are [`combine`]d.
/// The first hash that does not resolve fails the lot, and no later batch is sent. A failed
/// request, or an answer without one entry per hash, fails the lot too
/// ([`ResolveError::BatchLookup`]): there is no per-row fallback.
pub(crate) fn resolve_queue_replace(
    queue: &[ContentHash],
    hashes: &[ContentHash],
    mut resolve_tracks: impl FnMut(&[ContentHash]) -> Result<Vec<PlaylistEntry>, ClientError>,
) -> Result<QueueReplaceResolution, ResolveError> {
    let entries = queue_entries(queue);
    let index = PrefixIndex::new(&entries);
    let mut resolved = Vec::with_capacity(hashes.len());
    let mut library_requests = 0;
    for batch in hashes.chunks(MAX_RESOLVE_TRACKS) {
        library_requests += 1;
        let failed = |source| ResolveError::BatchLookup {
            hashes: batch.len(),
            source,
        };
        let answers = resolve_tracks(batch).map_err(failed)?;
        if answers.len() != batch.len() {
            return Err(failed(ClientError::Protocol(ProtocolError::Internal {
                message: format!(
                    "ResolveTracks answered {} entries for {} hashes",
                    answers.len(),
                    batch.len()
                ),
            })));
        }
        for (hash, entry) in batch.iter().zip(answers) {
            resolved.push(combine(
                hash,
                Outcome::of_queue(resolve_queue_entry(&index, hash)),
                Outcome::of_library(resolved_entry(hash, entry)),
            )?);
        }
    }
    Ok(QueueReplaceResolution {
        hashes: resolved,
        library_requests,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full(tag: &str) -> ContentHash {
        ContentHash::new(format!("sha256:{}", tag.repeat(64)))
    }

    #[test]
    fn a_prefix_resolves_to_the_queue_entry_it_starts() {
        let queue = [full("a"), full("b")];
        let got = resolve_in_queue(&queue, &[ContentHash::new("bbbb")]).unwrap();
        assert_eq!(got, vec![full("b")]);
    }

    #[test]
    fn a_full_hash_resolves_to_itself_when_queued() {
        let queue = [full("a")];
        let got = resolve_in_queue(&queue, &[full("a")]).unwrap();
        assert_eq!(got, vec![full("a")]);
    }

    #[test]
    fn a_full_hash_that_is_not_queued_is_refused() {
        let queue = [full("a")];
        let err = resolve_in_queue(&queue, &[full("c")]).unwrap_err();
        assert!(matches!(err, ResolveError::NotInQueue { .. }), "{err}");
        assert_eq!(err.hash(), Some(&full("c")));
    }

    #[test]
    fn a_prefix_of_different_entries_is_ambiguous() {
        let queue = [
            ContentHash::new(format!("sha256:ab{}", "0".repeat(62))),
            ContentHash::new(format!("sha256:ab{}", "1".repeat(62))),
        ];
        let err = resolve_in_queue(&queue, &[ContentHash::new("ab")]).unwrap_err();
        assert!(
            matches!(err, ResolveError::AmbiguousInQueue { .. }),
            "{err}"
        );
    }

    #[test]
    fn a_track_queued_twice_is_not_ambiguous() {
        let queue = [full("a"), full("a")];
        let got = resolve_in_queue(&queue, &[ContentHash::new("aaaa")]).unwrap();
        assert_eq!(got, vec![full("a")]);
    }

    fn asked() -> ContentHash {
        ContentHash::new("aaaa")
    }

    fn not_in_queue() -> ResolveError {
        ResolveError::NotInQueue { hash: asked() }
    }

    fn library_not_found() -> ResolveError {
        ResolveError::Lookup {
            hash: asked(),
            source: ClientError::Protocol(ProtocolError::TrackNotFound {
                hash: "aaaa".to_string(),
            }),
        }
    }

    fn library_failed() -> ResolveError {
        ResolveError::Lookup {
            hash: asked(),
            source: ClientError::Protocol(ProtocolError::Internal {
                message: "boom".to_string(),
            }),
        }
    }

    fn canonical(tag: &str) -> CanonicalHash {
        CanonicalHash::try_from(full(tag)).unwrap()
    }

    fn combined(queue: Outcome, library: Outcome) -> Result<CanonicalHash, ResolveError> {
        combine(&asked(), queue, library)
    }

    #[test]
    fn both_sets_finding_the_same_track_resolve_to_it() {
        let got = combined(
            Outcome::Found(canonical("a")),
            Outcome::Found(canonical("a")),
        );
        assert_eq!(got.unwrap(), canonical("a"));
    }

    #[test]
    fn different_tracks_in_the_queue_and_the_library_are_ambiguous() {
        let err = combined(
            Outcome::Found(canonical("a")),
            Outcome::Found(canonical("b")),
        )
        .unwrap_err();
        match err {
            ResolveError::AmbiguousAcrossQueueAndLibrary {
                hash,
                queued,
                library,
            } => {
                assert_eq!(hash, asked());
                assert_eq!(queued, canonical("a"));
                assert_eq!(library, canonical("b"));
            }
            other => panic!("expected AmbiguousAcrossQueueAndLibrary, got {other}"),
        }
    }

    #[test]
    fn a_track_only_the_queue_has_resolves_to_the_queue_entry() {
        let got = combined(
            Outcome::Found(canonical("a")),
            Outcome::Absent(library_not_found()),
        );
        assert_eq!(got.unwrap(), canonical("a"));
    }

    #[test]
    fn a_track_only_the_library_has_resolves_to_the_library_track() {
        let got = combined(
            Outcome::Absent(not_in_queue()),
            Outcome::Found(canonical("b")),
        );
        assert_eq!(got.unwrap(), canonical("b"));
    }

    #[test]
    fn a_hash_neither_set_has_gives_the_librarys_not_found() {
        let err = combined(
            Outcome::Absent(not_in_queue()),
            Outcome::Absent(library_not_found()),
        )
        .unwrap_err();
        assert!(
            matches!(
                err,
                ResolveError::Lookup {
                    source: ClientError::Protocol(ProtocolError::TrackNotFound { .. }),
                    ..
                }
            ),
            "{err}"
        );
    }

    #[test]
    fn a_refusal_by_either_set_is_the_answer() {
        let queue_refused = combined(
            Outcome::Refused(ResolveError::AmbiguousInQueue { hash: asked() }),
            Outcome::Found(canonical("a")),
        )
        .unwrap_err();
        assert!(matches!(
            queue_refused,
            ResolveError::AmbiguousInQueue { .. }
        ));

        let library_refused = combined(
            Outcome::Found(canonical("a")),
            Outcome::Refused(library_failed()),
        )
        .unwrap_err();
        assert!(
            matches!(
                library_refused,
                ResolveError::Lookup {
                    source: ClientError::Protocol(ProtocolError::Internal { .. }),
                    ..
                }
            ),
            "{library_refused}"
        );

        let absent_queue = combined(
            Outcome::Absent(not_in_queue()),
            Outcome::Refused(library_failed()),
        );
        assert!(absent_queue.is_err());
    }

    #[test]
    fn a_stale_queue_entry_the_library_lacks_resolves_to_the_queue_entry() {
        let queue = [full("a")];
        let entries = queue_entries(&queue);
        let queue_side = Outcome::of_queue(resolve_queue_entry(
            &PrefixIndex::new(&entries),
            &ContentHash::new("aaaa"),
        ));
        let library_side = Outcome::of_library(Err(library_not_found()));
        let got = combine(&ContentHash::new("aaaa"), queue_side, library_side);
        assert_eq!(got.unwrap(), canonical("a"));
    }

    #[test]
    fn only_not_in_queue_is_absent_from_the_queue() {
        assert!(matches!(
            Outcome::of_queue(Err(not_in_queue())),
            Outcome::Absent(_)
        ));
        assert!(matches!(
            Outcome::of_queue(Err(ResolveError::AmbiguousInQueue { hash: asked() })),
            Outcome::Refused(_)
        ));
    }

    #[test]
    fn only_track_not_found_is_absent_from_the_library() {
        assert!(matches!(
            Outcome::of_library(Err(library_not_found())),
            Outcome::Absent(_)
        ));
        assert!(matches!(
            Outcome::of_library(Err(library_failed())),
            Outcome::Refused(_)
        ));
        let ambiguous = ResolveError::Lookup {
            hash: asked(),
            source: ClientError::Protocol(ProtocolError::AmbiguousHash {
                hash: "aaaa".to_string(),
                candidates: vec![],
            }),
        };
        assert!(matches!(
            Outcome::of_library(Err(ambiguous)),
            Outcome::Refused(_)
        ));
    }

    #[test]
    fn the_first_unresolvable_hash_fails_the_batch_naming_it() {
        let queue = [full("a")];
        let err = resolve_in_queue(&queue, &[full("a"), ContentHash::new("dead"), full("e")])
            .unwrap_err();
        assert_eq!(err.hash(), Some(&ContentHash::new("dead")));
    }

    // ---- resolving a whole queue in batches ----

    /// A library track as the resolver sees it: hidden when deleted or purged, as the
    /// library's own tracks are.
    struct LibraryTrack {
        hash: String,
        deleted: bool,
        purged: bool,
    }

    impl HashedTrack for LibraryTrack {
        fn content_hash(&self) -> &str {
            &self.hash
        }

        fn title(&self) -> Option<&str> {
            None
        }

        fn is_hidden(&self) -> bool {
            self.deleted || self.purged
        }

        fn is_purged(&self) -> bool {
            self.purged
        }
    }

    fn visible(hash: impl Into<String>) -> LibraryTrack {
        LibraryTrack {
            hash: hash.into(),
            deleted: false,
            purged: false,
        }
    }

    fn with_prefix(prefix: &str, fill: char) -> String {
        format!(
            "sha256:{prefix}{}",
            fill.to_string().repeat(64 - prefix.len())
        )
    }

    /// The library's `GetTrack` over `tracks` (as the service answers it): what each row
    /// asked before batches.
    fn get_track(
        tracks: &[LibraryTrack],
        hash: &ContentHash,
    ) -> Result<library_ipc_client::TrackInfo, ClientError> {
        library_projection::resolve_visible(tracks, hash.as_str())
            .map(|t| library_ipc_client::TrackInfo::new(ContentHash::new(t.content_hash())))
            .map_err(|u| {
                ClientError::Protocol(library_projection::unresolved_error(hash.as_str(), u))
            })
    }

    /// The library's `ResolveTracks` over `tracks`.
    fn resolve_tracks(
        tracks: &[LibraryTrack],
        batch: &[ContentHash],
    ) -> Result<Vec<PlaylistEntry>, ClientError> {
        library_projection::resolve_tracks(tracks, batch).map_err(ClientError::Protocol)
    }

    /// How a hash was resolved before batches: the queue, and one `GetTrack`, combined.
    fn per_row(
        queue: &[ContentHash],
        tracks: &[LibraryTrack],
        hash: &ContentHash,
    ) -> Result<CanonicalHash, ResolveError> {
        let entries = queue_entries(queue);
        combine(
            hash,
            Outcome::of_queue(resolve_queue_entry(&PrefixIndex::new(&entries), hash)),
            Outcome::of_library(library_ipc_client::resolve_full_hash(hash, |h| {
                get_track(tracks, h)
            })),
        )
    }

    fn batched(
        queue: &[ContentHash],
        tracks: &[LibraryTrack],
        hash: &ContentHash,
    ) -> Result<CanonicalHash, ResolveError> {
        resolve_queue_replace(queue, std::slice::from_ref(hash), |batch| {
            resolve_tracks(tracks, batch)
        })
        .map(|resolved| {
            assert_eq!(resolved.library_requests, 1);
            resolved.hashes[0].clone()
        })
    }

    #[test]
    fn a_batch_resolves_each_hash_as_a_lookup_per_row_did() {
        let tracks = [
            visible(full("a").as_str()),
            visible(with_prefix("ab", '1')),
            visible(with_prefix("ab", '2')),
            visible(with_prefix("c0", '0')),
            LibraryTrack {
                deleted: true,
                ..visible(full("d").as_str())
            },
            LibraryTrack {
                purged: true,
                ..visible(full("e").as_str())
            },
            // a legacy short-hash entity
            visible("9fb4105e"),
            // one hash hidden and visible, next to another under the prefix `cc`
            LibraryTrack {
                deleted: true,
                ..visible(full("c").as_str())
            },
            visible(full("c").as_str()),
            visible(with_prefix("cc", 'd')),
        ];
        let stale = ContentHash::new(with_prefix("c0", '1'));
        let queues: [Vec<ContentHash>; 3] =
            [vec![], vec![full("a"), full("f")], vec![stale, full("d")]];
        let cases = [
            ("found in full", full("a").as_str().to_owned()),
            ("found by prefix", "aaaa".to_owned()),
            ("missing", "sha256:dead".to_owned()),
            ("missing in full", full("b").as_str().to_owned()),
            ("ambiguous", "ab".to_owned()),
            ("one of a shared prefix, in full", with_prefix("ab", '2')),
            ("hidden", full("d").as_str().to_owned()),
            ("purged", "eeee".to_owned()),
            ("not canonical", "9fb4".to_owned()),
            ("only in the queue", full("f").as_str().to_owned()),
            ("different tracks in queue and library", "c0".to_owned()),
            ("one hash twice among the candidates", "cc".to_owned()),
        ];
        for queue in &queues {
            for (case, hash) in &cases {
                let hash = ContentHash::new(hash);
                assert_eq!(
                    format!("{:?}", batched(queue, &tracks, &hash)),
                    format!("{:?}", per_row(queue, &tracks, &hash)),
                    "{case} ({hash}) with queue {queue:?}"
                );
            }
        }
        // The cases cover what they say they do.
        let none: &[ContentHash] = &[];
        assert!(batched(none, &tracks, &ContentHash::new("aaaa")).is_ok());
        assert!(matches!(
            batched(none, &tracks, &ContentHash::new("ab")),
            Err(ResolveError::Lookup {
                source: ClientError::Protocol(ProtocolError::AmbiguousHash { .. }),
                ..
            })
        ));
        assert!(matches!(
            batched(none, &tracks, &ContentHash::new("eeee")),
            Err(ResolveError::Lookup {
                source: ClientError::Protocol(ProtocolError::TrackNotFound { .. }),
                ..
            })
        ));
        assert!(matches!(
            batched(none, &tracks, &ContentHash::new("9fb4")),
            Err(ResolveError::NotCanonical { .. })
        ));
        assert!(matches!(
            batched(&queues[2], &tracks, &ContentHash::new("c0")),
            Err(ResolveError::AmbiguousAcrossQueueAndLibrary { .. })
        ));
        assert!(batched(&queues[1], &tracks, &full("f")).is_ok());
        match batched(none, &tracks, &ContentHash::new("cc")) {
            Err(ResolveError::Lookup {
                source: ClientError::Protocol(ProtocolError::AmbiguousHash { candidates, .. }),
                ..
            }) => assert_eq!(
                candidates,
                [full("c").as_str().to_owned(), with_prefix("cc", 'd')]
            ),
            other => panic!("expected AmbiguousHash, got {other:?}"),
        }
    }

    /// `n` distinct full hashes.
    fn many(n: usize) -> Vec<ContentHash> {
        (0..n)
            .map(|i| ContentHash::new(format!("sha256:{i:064x}")))
            .collect()
    }

    /// Resolve `hashes` as the whole of `queue`, against a library holding all of `queue`;
    /// also the size of each batch the library was asked.
    fn batches_for(
        queue: &[ContentHash],
        hashes: &[ContentHash],
    ) -> (QueueReplaceResolution, Vec<usize>) {
        let tracks: Vec<LibraryTrack> = queue.iter().map(|h| visible(h.as_str())).collect();
        let mut sizes = Vec::new();
        let resolved = resolve_queue_replace(queue, hashes, |batch| {
            sizes.push(batch.len());
            resolve_tracks(&tracks, batch)
        })
        .unwrap();
        (resolved, sizes)
    }

    #[test]
    fn moving_one_row_of_967_asks_the_library_once() {
        let queue = many(967);
        let mut moved = queue.clone();
        let row = moved.remove(500);
        moved.insert(3, row);
        let (resolved, sizes) = batches_for(&queue, &moved);
        assert_eq!(sizes, [967]);
        assert_eq!(resolved.library_requests, 1);
        let expected: Vec<CanonicalHash> = moved
            .into_iter()
            .map(|h| CanonicalHash::try_from(h).unwrap())
            .collect();
        assert_eq!(resolved.hashes, expected);
    }

    #[test]
    fn ten_thousand_rows_ask_the_library_in_ten_batches_of_at_most_1000() {
        let queue = many(10_000);
        let (resolved, sizes) = batches_for(&queue, &queue);
        assert_eq!(sizes, [MAX_RESOLVE_TRACKS; 10]);
        assert_eq!(resolved.library_requests, 10);
        assert_eq!(resolved.hashes.len(), 10_000);
        let (_, sizes) = batches_for(&queue, &queue[..1001]);
        assert_eq!(sizes, [1000, 1]);
    }

    #[test]
    fn a_refused_batch_fails_the_edit_with_no_lookup_per_row() {
        let queue = many(3);
        let mut calls = 0;
        let err = resolve_queue_replace(&queue, &queue, |_| {
            calls += 1;
            Err(ClientError::Protocol(ProtocolError::InvalidRequest {
                message: "unknown variant `ResolveTracks`".to_string(),
            }))
        })
        .unwrap_err();
        assert_eq!(calls, 1);
        // The batch failed, not one of its tracks.
        assert_eq!(err.hash(), None);
        assert!(matches!(
            err,
            ResolveError::BatchLookup {
                hashes: 3,
                source: ClientError::Protocol(ProtocolError::InvalidRequest { .. }),
            }
        ));
        assert!(err.to_string().contains("3 hashes"), "{err}");
    }

    #[test]
    fn an_answer_without_an_entry_per_hash_fails_the_batch() {
        let queue = many(3);
        for answered in [2, 4] {
            let err = resolve_queue_replace(&queue, &queue, |_| {
                Ok(many(answered)
                    .into_iter()
                    .map(|h| PlaylistEntry::Track {
                        hash: CanonicalHash::try_from(h).unwrap(),
                    })
                    .collect())
            })
            .unwrap_err();
            assert!(
                matches!(
                    &err,
                    ResolveError::BatchLookup {
                        hashes: 3,
                        source: ClientError::Protocol(ProtocolError::Internal { .. }),
                    }
                ),
                "{answered}: {err}"
            );
        }
    }

    #[test]
    fn a_hash_that_does_not_resolve_sends_no_later_batch() {
        let queue = many(1500);
        let mut asked = queue.clone();
        asked[10] = ContentHash::new("sha256:dead");
        let tracks: Vec<LibraryTrack> = queue.iter().map(|h| visible(h.as_str())).collect();
        let mut calls = 0;
        let err = resolve_queue_replace(&queue, &asked, |batch| {
            calls += 1;
            resolve_tracks(&tracks, batch)
        })
        .unwrap_err();
        assert_eq!(calls, 1);
        assert_eq!(err.hash(), Some(&ContentHash::new("sha256:dead")));
    }
}
