//! The ADR-055 contract for the track bin, stated once for every library service (the real
//! one and the stub), next to the playlist contract it shares a harness with.
//!
//! Each function is one scenario. A service's tests call it with a [`Setup`] that builds a
//! service holding the live tracks [`one`] and [`two`] (artist "Artist", titles "One" and
//! "Two", each with a stored file of [`BLOB_BYTES`] bytes) and answers requests for it.
//! Facts that must survive a purge, and what is on disk, are checked by each service's own
//! tests: this module states only what a client can see through the protocol.

use crate::contract::Handler;
use library_ipc_protocol::{
    BinTotals, ContentHash, EntryError, FileIdentity, FileMatch, LibraryRequest, LibraryResponse,
    MatchTier, PlaylistEntry, PlaylistName, ProtocolError, TrackInfo, TrackState,
};

/// The size of the stored file of each track the setup builds.
pub const BLOB_BYTES: u64 = 1000;

/// Builds a service holding [`one`] and [`two`], both live.
pub type Setup<'a> = &'a dyn Fn() -> Handler;

/// Generates one `#[test]` per scenario, each run against the service `$setup` builds.
#[macro_export]
macro_rules! track_bin_contract_tests {
    ($setup:expr) => {
        $crate::track_bin_contract_tests!(
            @scenarios $setup;
            a_binned_track_is_listed_with_its_size_and_playlist_refs_and_restores,
            purging_frees_the_file_hides_the_track_and_refuses_a_restore,
            a_purged_track_is_known_as_purged,
            a_purged_tracks_playlist_line_reads_purged_and_the_file_is_untouched,
            a_purge_of_a_live_track_is_not_binned_and_of_an_unknown_one_not_found,
            a_second_purge_frees_nothing,
            empty_purges_every_binned_track_and_nothing_else,
            a_purged_track_is_absent_from_the_views,
            a_short_playlist_line_reads_purged_under_the_token_it_was_written_with,
            restoring_a_live_track_is_not_binned,
            binning_a_binned_track_again_changes_nothing_and_one_restore_brings_it_back,
        );
    };
    (@scenarios $setup:expr; $($scenario:ident),* $(,)?) => {
        $(
            #[test]
            fn $scenario() {
                $crate::track_bin_contract::$scenario(&$setup);
            }
        )*
    };
}

pub fn one() -> ContentHash {
    ContentHash::new(crate::contract::full_hash("c0de", '1'))
}

pub fn two() -> ContentHash {
    ContentHash::new(crate::contract::full_hash("c0de", '2'))
}

fn bin(handler: &Handler, hash: &ContentHash) {
    let resp = handler(LibraryRequest::TrackDelete { hash: hash.clone() });
    assert!(matches!(resp, LibraryResponse::TrackDeleted), "{resp:?}");
}

fn listed(handler: &Handler) -> Vec<library_ipc_protocol::BinnedTrack> {
    match handler(LibraryRequest::TrackBinList) {
        LibraryResponse::BinnedTracks(rows) => rows,
        other => panic!("expected BinnedTracks, got {other:?}"),
    }
}

fn purge(handler: &Handler, hash: &ContentHash) -> LibraryResponse {
    handler(LibraryRequest::TrackPurge { hash: hash.clone() })
}

fn purged_totals(resp: LibraryResponse) -> BinTotals {
    match resp {
        LibraryResponse::TrackPurged { totals } => totals,
        other => panic!("expected TrackPurged, got {other:?}"),
    }
}

/// The refusal a response is; anything else fails the scenario.
fn refusal(resp: LibraryResponse) -> ProtocolError {
    match resp {
        LibraryResponse::Error(e) => e,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// What `TrackBinEmpty` reports: the tracks purged and what that freed.
fn emptied(handler: &Handler) -> (usize, BinTotals) {
    match handler(LibraryRequest::TrackBinEmpty) {
        LibraryResponse::TrackBinEmptied { tracks, totals } => (tracks, totals),
        other => panic!("expected TrackBinEmptied, got {other:?}"),
    }
}

fn entries_of(handler: &Handler, name: &PlaylistName) -> Vec<PlaylistEntry> {
    match handler(LibraryRequest::PlaylistEntries { name: name.clone() }) {
        LibraryResponse::PlaylistEntries(entries) => entries,
        other => panic!("expected PlaylistEntries, got {other:?}"),
    }
}

fn content_of(handler: &Handler, name: &PlaylistName) -> String {
    match handler(LibraryRequest::PlaylistGet { name: name.clone() }) {
        LibraryResponse::PlaylistContent(content) => content,
        other => panic!("expected PlaylistContent, got {other:?}"),
    }
}

fn visible(handler: &Handler) -> Vec<TrackInfo> {
    match handler(LibraryRequest::ListTracks { limit: None }) {
        LibraryResponse::Tracks(tracks) => tracks,
        other => panic!("expected Tracks, got {other:?}"),
    }
}

fn known(handler: &Handler, hash: &ContentHash) -> FileMatch {
    let files = vec![FileIdentity {
        content: hash.clone(),
        audio: None,
        pcm: None,
    }];
    match handler(LibraryRequest::KnownFiles { files }) {
        LibraryResponse::KnownFilesResult(mut found) => found.remove(0),
        other => panic!("expected KnownFilesResult, got {other:?}"),
    }
}

fn set_playlist(handler: &Handler, content: &str) -> PlaylistName {
    let name = PlaylistName::new("set").unwrap();
    let resp = handler(LibraryRequest::PlaylistNew {
        name: name.clone(),
        content: content.to_owned(),
    });
    assert!(!matches!(resp, LibraryResponse::Error(_)), "{resp:?}");
    name
}

fn playlist_text(hash: &ContentHash) -> String {
    format!("# a set\n{}  Artist - One\n", hash.as_str())
}

pub fn a_binned_track_is_listed_with_its_size_and_playlist_refs_and_restores(setup: Setup) {
    let handler = setup();
    set_playlist(&handler, &playlist_text(&one()));
    assert!(
        listed(&handler).is_empty(),
        "a live track is not in the bin"
    );
    bin(&handler, &one());
    let rows = listed(&handler);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].hash, one());
    assert_eq!(rows[0].artist.as_deref(), Some("Artist"));
    assert_eq!(rows[0].title.as_deref(), Some("One"));
    assert_eq!(rows[0].bytes, BLOB_BYTES);
    assert_eq!(rows[0].playlist_refs, 1);
    assert!(!rows[0].binned_at.is_empty());
    assert_eq!(visible(&handler).len(), 1, "only the other track is shown");

    let resp = handler(LibraryRequest::TrackRestore { hash: one() });
    assert!(matches!(resp, LibraryResponse::TrackRestored), "{resp:?}");
    assert!(listed(&handler).is_empty());
    assert_eq!(visible(&handler).len(), 2);
}

/// Binning is idempotent (a double click, or a retry, must not need two Undos): the second answer
/// is success, writes nothing (the bin row keeps its time), and one restore brings the track back.
pub fn binning_a_binned_track_again_changes_nothing_and_one_restore_brings_it_back(setup: Setup) {
    let handler = setup();
    bin(&handler, &one());
    let before = listed(&handler);
    bin(&handler, &one());
    let after = listed(&handler);
    assert_eq!(after.len(), 1);
    assert_eq!(
        after[0].binned_at, before[0].binned_at,
        "a second bin writes nothing"
    );

    let resp = handler(LibraryRequest::TrackRestore { hash: one() });
    assert!(matches!(resp, LibraryResponse::TrackRestored), "{resp:?}");
    assert!(listed(&handler).is_empty(), "one restore is enough");
    assert_eq!(visible(&handler).len(), 2);
    assert!(matches!(
        handler(LibraryRequest::TrackRestore { hash: one() }),
        LibraryResponse::Error(ProtocolError::TrackNotBinned { .. })
    ));
}

pub fn purging_frees_the_file_hides_the_track_and_refuses_a_restore(setup: Setup) {
    let handler = setup();
    bin(&handler, &one());
    let totals = purged_totals(purge(&handler, &one()));
    assert_eq!(totals.freed.bytes(), BLOB_BYTES);
    assert_eq!(totals.deleted, 1);
    assert!(
        listed(&handler).is_empty(),
        "a purged track leaves the bin list"
    );
    let e = refusal(handler(LibraryRequest::TrackRestore { hash: one() }));
    assert!(matches!(e, ProtocolError::TrackPurged { .. }), "{e:?}");
    assert!(e.to_string().contains("same file again"), "{e}");
}

pub fn a_purged_track_is_known_as_purged(setup: Setup) {
    let handler = setup();
    assert!(matches!(
        known(&handler, &one()),
        FileMatch::Known {
            state: TrackState::Live,
            ..
        }
    ));
    bin(&handler, &one());
    assert!(matches!(
        known(&handler, &one()),
        FileMatch::Known {
            state: TrackState::Deleted,
            ..
        }
    ));
    purge(&handler, &one());
    assert_eq!(
        known(&handler, &one()),
        FileMatch::Known {
            entity: one(),
            by: MatchTier::Content,
            state: TrackState::Purged,
            others: 0,
        }
    );
}

pub fn a_purged_tracks_playlist_line_reads_purged_and_the_file_is_untouched(setup: Setup) {
    let handler = setup();
    let text = playlist_text(&one());
    let name = set_playlist(&handler, &text);
    bin(&handler, &one());
    purge(&handler, &one());
    assert_eq!(
        entries_of(&handler, &name),
        vec![PlaylistEntry::Unresolved {
            error: EntryError::Purged { hash: one() }
        }]
    );
    assert_eq!(content_of(&handler, &name), text);
}

pub fn a_short_playlist_line_reads_purged_under_the_token_it_was_written_with(setup: Setup) {
    let handler = setup();
    let name = set_playlist(&handler, "c0de1111  Artist - One\n");
    bin(&handler, &one());
    purge(&handler, &one());
    assert_eq!(
        entries_of(&handler, &name),
        vec![PlaylistEntry::Unresolved {
            error: EntryError::Purged {
                hash: ContentHash::new("c0de1111")
            }
        }]
    );
}

pub fn restoring_a_live_track_is_not_binned(setup: Setup) {
    let handler = setup();
    assert!(matches!(
        handler(LibraryRequest::TrackRestore { hash: one() }),
        LibraryResponse::Error(ProtocolError::TrackNotBinned { .. })
    ));
}

pub fn a_purge_of_a_live_track_is_not_binned_and_of_an_unknown_one_not_found(setup: Setup) {
    let handler = setup();
    assert!(matches!(
        purge(&handler, &one()),
        LibraryResponse::Error(ProtocolError::TrackNotBinned { .. })
    ));
    assert_eq!(visible(&handler).len(), 2, "nothing was binned or deleted");
    let nothing = ContentHash::new(crate::contract::full_hash("ffff", 'f'));
    assert!(matches!(
        purge(&handler, &nothing),
        LibraryResponse::Error(ProtocolError::TrackNotFound { .. })
    ));
}

pub fn a_second_purge_frees_nothing(setup: Setup) {
    let handler = setup();
    bin(&handler, &one());
    assert_eq!(purged_totals(purge(&handler, &one())).deleted, 1);
    let again = purged_totals(purge(&handler, &one()));
    assert_eq!(again, BinTotals::none());
}

pub fn empty_purges_every_binned_track_and_nothing_else(setup: Setup) {
    let handler = setup();
    bin(&handler, &one());
    bin(&handler, &two());
    let (tracks, totals) = emptied(&handler);
    assert_eq!(tracks, 2);
    assert_eq!(totals.freed.bytes(), 2 * BLOB_BYTES);
    assert_eq!(totals.deleted, 2);
    assert!(listed(&handler).is_empty());
    assert_eq!(emptied(&handler), (0, BinTotals::none()));
}

pub fn a_purged_track_is_absent_from_the_views(setup: Setup) {
    let handler = setup();
    bin(&handler, &one());
    purge(&handler, &one());
    let shown: Vec<_> = visible(&handler)
        .into_iter()
        .map(|t| t.content_hash)
        .collect();
    assert_eq!(shown, vec![two()]);
    let e = refusal(handler(LibraryRequest::GetTrack { hash: one() }));
    assert!(
        matches!(e, ProtocolError::TrackNotFound { .. }),
        "a binned track is not got: {e:?}"
    );
}

/// The contract's own failure paths: a service that answers every request with the wrong
/// kind of response fails a scenario with a message naming what was expected, rather than
/// passing or failing obscurely. No service is needed, so no disk either.
#[cfg(test)]
mod tests {
    use super::*;

    fn wrong() -> Handler {
        Box::new(|_| LibraryResponse::TrackDeleted)
    }

    #[test]
    #[should_panic(expected = "expected BinnedTracks")]
    fn listing_fails_on_another_response() {
        listed(&wrong());
    }

    #[test]
    #[should_panic(expected = "expected TrackPurged")]
    fn purging_fails_on_another_response() {
        purged_totals(LibraryResponse::TrackDeleted);
    }

    #[test]
    #[should_panic(expected = "expected a refusal")]
    fn a_refusal_is_required() {
        refusal(LibraryResponse::TrackDeleted);
    }

    #[test]
    #[should_panic(expected = "expected TrackBinEmptied")]
    fn emptying_fails_on_another_response() {
        emptied(&wrong());
    }

    #[test]
    #[should_panic(expected = "expected PlaylistEntries")]
    fn entries_fail_on_another_response() {
        entries_of(&wrong(), &PlaylistName::new("set").unwrap());
    }

    #[test]
    #[should_panic(expected = "expected PlaylistContent")]
    fn content_fails_on_another_response() {
        content_of(&wrong(), &PlaylistName::new("set").unwrap());
    }

    #[test]
    #[should_panic(expected = "expected Tracks")]
    fn visible_fails_on_another_response() {
        visible(&wrong());
    }

    #[test]
    #[should_panic(expected = "expected KnownFilesResult")]
    fn known_fails_on_another_response() {
        known(&wrong(), &one());
    }

    #[test]
    fn the_two_tracks_differ() {
        assert_ne!(one(), two());
    }
}
