//! Tests of `KnownFiles` through the service, against an in-process ACID server. The
//! tiers, the lineage and the group rules are tested on the read itself, in
//! `library_projection`.

use super::tests::make_empty_service;
use super::*;
use library_ipc_protocol::{
    AudioHash, FileIdentity, FileMatch, MatchTier, TrackState, MAX_KNOWN_FILES,
};
use music_facts::{FactSource, MusicValue};
use pretty_assertions::assert_eq;

fn source() -> FactSource {
    FactSource::new("test-client", "test", "Client")
}

fn hash(name: &str) -> ContentHash {
    ContentHash::new(format!("sha256:{name}"))
}

fn audio(n: u8) -> AudioHash {
    AudioHash::from_sha256_v1([n; 32])
}

fn seed(service: &LibraryService, name: &str, audio_n: u8, extra: Vec<MusicValue>) -> ContentHash {
    let h = hash(name);
    let mut facts = vec![(MusicValue::AudioHash(audio(audio_n)), source())];
    facts.extend(extra.into_iter().map(|v| (v, source())));
    service.acid_client.write_music_facts(&h, &facts).unwrap();
    service.catch_up().unwrap();
    h
}

/// `winner` replaces `loser`: the loser is retired (an unfinished merge).
fn replaces(service: &LibraryService, winner: &ContentHash, loser: &ContentHash) {
    let fact = (MusicValue::Replaces(loser.clone()), source());
    service
        .acid_client
        .write_music_facts(winner, &[fact])
        .unwrap();
    service.catch_up().unwrap();
}

/// What `KnownFiles` says the entity of `hash` is, after checking it is what ingest
/// dedup (`known_entity`) says.
fn entity_of(service: &LibraryService, hash: &ContentHash) -> Option<ContentHash> {
    let found = match matches(service, vec![file_of(hash)]).remove(0) {
        FileMatch::Known { entity, .. } => Some(entity),
        FileMatch::New => None,
    };
    assert_eq!(found, service.known_entity(hash), "{hash}");
    found
}

fn file_of(hash: &ContentHash) -> FileIdentity {
    FileIdentity {
        content: hash.clone(),
        audio: None,
        pcm: None,
    }
}

#[test]
fn ingest_dedup_and_known_files_give_the_same_answer_for_a_retired_loser() {
    let (service, _d, _acid) = make_empty_service();
    let loser = seed(&service, "loser", 1, vec![]);
    let winner = seed(&service, "winner", 2, vec![]);
    replaces(&service, &winner, &loser);
    assert_eq!(entity_of(&service, &loser), Some(winner.clone()));
    assert_eq!(entity_of(&service, &winner), Some(winner));
}

#[test]
fn ingest_dedup_and_known_files_give_the_same_answer_along_a_chain() {
    let (service, _d, _acid) = make_empty_service();
    let loser = seed(&service, "loser", 1, vec![]);
    let middle = seed(&service, "middle", 2, vec![]);
    // (an alias on a retired track is skipped: a merge carries it to the winner)
    let winner = seed(
        &service,
        "winner",
        3,
        vec![MusicValue::EncodedFrom(hash("aiff"))],
    );
    replaces(&service, &middle, &loser);
    replaces(&service, &winner, &middle);
    for asked in [&loser, &middle, &winner, &hash("aiff")] {
        assert_eq!(entity_of(&service, asked), Some(winner.clone()), "{asked}");
    }
}

#[test]
fn ingest_dedup_and_known_files_give_the_same_answer_for_a_broken_chain() {
    let (service, _d, _acid) = make_empty_service();
    let loser = seed(&service, "loser", 1, vec![]);
    service
        .tracks
        .lock()
        .unwrap()
        .iter_mut()
        .find(|t| t.content_hash == loser)
        .unwrap()
        .retired_by = Some("sha256:ghost".to_string());
    // the first tier that hits answers: the loser itself, not a later tier
    assert_eq!(entity_of(&service, &loser), Some(loser));
}

fn file(content: &str, audio_n: Option<u8>) -> FileIdentity {
    FileIdentity {
        content: hash(content),
        audio: audio_n.map(audio),
        pcm: None,
    }
}

fn ask(service: &LibraryService, files: Vec<FileIdentity>) -> LibraryResponse {
    service.handle_request(LibraryRequest::KnownFiles { files })
}

fn matches(service: &LibraryService, files: Vec<FileIdentity>) -> Vec<FileMatch> {
    match ask(service, files) {
        LibraryResponse::KnownFilesResult(m) => m,
        other => panic!("expected KnownFilesResult, got {other:?}"),
    }
}

fn known(entity: &ContentHash, by: MatchTier, state: TrackState) -> FileMatch {
    FileMatch::Known {
        entity: entity.clone(),
        by: by.into(),
        state,
        others: 0,
    }
}

#[test]
fn every_tier_is_answered_in_the_order_asked() {
    let (service, _d, _acid) = make_empty_service();
    let flac = seed(
        &service,
        "flac",
        1,
        vec![MusicValue::EncodedFrom(hash("aiff"))],
    );
    let gone = seed(
        &service,
        "gone",
        2,
        vec![MusicValue::Deleted {
            timestamp: chrono::Utc::now(),
        }],
    );
    assert_eq!(
        matches(
            &service,
            vec![
                file("nothing", Some(9)),
                file("gone", None),
                file("retagged", Some(1)),
                file("aiff", None),
                file("flac", Some(2)),
            ]
        ),
        vec![
            FileMatch::New,
            known(&gone, MatchTier::Content, TrackState::Deleted),
            known(&flac, MatchTier::Audio, TrackState::Live),
            known(&flac, MatchTier::EncodedFrom, TrackState::Live),
            known(&flac, MatchTier::Content, TrackState::Live),
        ]
    );
}

#[test]
fn an_empty_library_knows_nothing() {
    let (service, _d, _acid) = make_empty_service();
    assert_eq!(
        matches(&service, vec![file("x", Some(1))]),
        vec![FileMatch::New]
    );
}

#[test]
fn the_batch_limit_is_kept_and_a_larger_or_empty_batch_is_refused_clearly() {
    let (service, _d, _acid) = make_empty_service();
    let many = |n: usize| (0..n).map(|i| file(&format!("f{i}"), None)).collect();
    assert_eq!(
        matches(&service, many(MAX_KNOWN_FILES)).len(),
        MAX_KNOWN_FILES
    );
    for (n, text) in [
        (MAX_KNOWN_FILES + 1, "1 to 1000 files, got 1001"),
        (0, "1 to 1000 files, got 0"),
    ] {
        match ask(&service, many(n)) {
            LibraryResponse::Error(ProtocolError::InvalidRequest { message }) => {
                assert!(message.contains(text), "{message}");
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }
}
