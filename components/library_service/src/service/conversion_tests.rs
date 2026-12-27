//! The AIFF conversion worker against the real `flac` (devenv and CI provide it) and
//! generated AIFF files (`audio-fixtures`), through a service on an in-process ACID
//! server.

use super::conversion::{EncodeOutcome, Job, JobEnd, WorkerNote};
use super::tests::{new_acid, service_in, service_over, AcidAddrs, AcidGuard};
use super::*;
use audio_fixtures::testkit::id3::{self, Id3Version};
use audio_fixtures::testkit::{list_info_payload, AiffBuilder, Codec, WavBuilder, WavFormat};
use library_ipc_protocol::{ConversionState, IngestSettings, IngestWarning, LosslessStorage};
use lossless_encoder::{CpuBudget, Encoder};
use music_facts::{FactSource, MusicFormat, OpenMusicValue};
use playback_probe::Verdict;
use pretty_assertions::assert_eq;
use std::time::Duration;

fn fast_retry(max_attempts: u32) -> RetryPolicy {
    RetryPolicy {
        max_attempts,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(5),
    }
}

fn config() -> ConversionConfig {
    ConversionConfig::default().with_retry(fast_retry(3))
}

fn broken_flac() -> ConversionConfig {
    config().with_encoder(Encoder::with_flac_binary("/nonexistent/flac"))
}

fn client() -> FactSource {
    FactSource::new("a-client", "1.0", "Client")
}

struct Rig {
    service: Arc<LibraryService>,
    music: tempfile::TempDir,
    metadata: tempfile::TempDir,
    addrs: AcidAddrs,
    _acid: AcidGuard,
}

impl Rig {
    /// A node whose settings say FLAC: every lossless file is encoded, as before ADR-074.
    fn new(config: ConversionConfig) -> Rig {
        Self::with_lane(config, IdentityLaneConfig::for_tests())
    }

    /// [`Rig::new`] with the identity lane, and so the library's playback verdict, `lane`.
    fn with_lane(config: ConversionConfig, lane: IdentityLaneConfig) -> Rig {
        let rig = Self::unset(config, lane);
        rig.store_lossless(LosslessStorage::Flac);
        rig
    }

    /// A node that never chose how to store lossless files: no settings file.
    fn unset(config: ConversionConfig, lane: IdentityLaneConfig) -> Rig {
        let music = tempfile::tempdir().unwrap();
        let metadata = tempfile::tempdir().unwrap();
        let (acid, addrs) = new_acid();
        let service = service_in(music.path(), metadata.path(), &addrs, config, lane);
        Rig {
            service,
            music,
            metadata,
            addrs,
            _acid: acid,
        }
    }

    /// Set how the node stores lossless files, as the console does (`SetIngestSettings`).
    fn store_lossless(&self, lossless_storage: LosslessStorage) {
        let settings = IngestSettings { lossless_storage };
        match self
            .service
            .handle_request(LibraryRequest::SetIngestSettings { settings })
        {
            LibraryResponse::IngestSettings(kept) => assert_eq!(kept, settings),
            other => panic!("{other:?}"),
        }
    }

    /// A new service over this node's music, metadata and log: a restart.
    fn restart(&self, config: ConversionConfig) -> Arc<LibraryService> {
        service_in(
            self.music.path(),
            self.metadata.path(),
            &self.addrs,
            config,
            IdentityLaneConfig::for_tests(),
        )
    }

    fn inbox(&self) -> PathBuf {
        self.music.path().join("inbox")
    }

    fn staging(&self) -> PathBuf {
        self.music.path().join("staging")
    }

    fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.inbox().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// The inbox listing, as the relative paths clients see.
    fn listed(&self) -> Vec<String> {
        self.service
            .get_inbox_queue()
            .iter()
            .map(|p| p.as_str().to_string())
            .collect()
    }

    /// A small FLAC (which ingests at once, unlike a WAV or AIFF).
    fn put_flac(&self, name: &str, seed: i16) -> PathBuf {
        let path = self.inbox().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        super::tests::write_test_flac(&path, seed);
        path
    }

    fn ingest(&self, name: &str) -> IngestResult {
        self.ingest_with(name, Vec::new())
    }

    /// Ingest `name`, which the worker takes (every new file), and wait until it is stored.
    fn ingest_stored(&self, name: &str) {
        assert!(matches!(self.ingest(name), IngestResult::Pending { .. }));
        wait_for("the outcome to be recorded", || {
            done_hash(self, name).is_some()
        });
    }

    fn ingest_with(&self, name: &str, facts: Vec<OpenMusicValue>) -> IngestResult {
        match self.service.handle_request(LibraryRequest::IngestFile {
            path: InboxPath::new(name).unwrap(),
            source: None,
            writer: Some(client()),
            facts,
        }) {
            LibraryResponse::IngestResult(result) => result,
            other => panic!("{other:?}"),
        }
    }

    fn conversions(&self) -> Vec<(String, ConversionState)> {
        self.service
            .conversion_status()
            .into_iter()
            .map(|c| (c.path.as_str().to_string(), c.state))
            .collect()
    }

    fn blob_files(&self) -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for e in entries.map(|e| e.unwrap()) {
                if e.path().is_dir() {
                    walk(&e.path(), out);
                } else {
                    out.push(e.path());
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.music.path().join("blobs"), &mut out);
        out
    }
}

fn wait_for(what: &str, cond: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn hash_of(bytes: &[u8]) -> ContentHash {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x");
    std::fs::write(&path, bytes).unwrap();
    crate::pipeline::compute_hash(&path).unwrap()
}

fn tagged_aiff() -> Vec<u8> {
    AiffBuilder::new()
        .frames(20_000)
        .id3(id3::full_tag(Id3Version::V24))
        .build()
}

/// The track a finished job for `name` ended in, once the status says it is done.
fn done_hash(rig: &Rig, name: &str) -> Option<ContentHash> {
    rig.conversions()
        .into_iter()
        .find_map(|(path, state)| match state {
            ConversionState::Done { hash, .. } if path == name => Some(hash),
            _ => None,
        })
}

fn only_track(service: &LibraryService) -> IndexedTrackInfo {
    let tracks = service.tracks.lock().unwrap();
    assert_eq!(tracks.len(), 1);
    tracks[0].clone()
}

fn facts_of<'a>(
    track: &'a IndexedTrackInfo,
    wanted: impl Fn(&MusicValue) -> bool + 'a,
) -> impl Iterator<Item = &'a (MusicValue, FactSource)> {
    track.provenance.iter().filter(move |(v, _)| wanted(v))
}

// --- a verified conversion ---------------------------------------------------

#[test]
fn a_verified_conversion_stores_the_flac_with_the_facts_of_the_aiff_and_removes_it() {
    let rig = Rig::new(config());
    let bytes = tagged_aiff();
    let source = rig.put("Whatever Name.aiff", &bytes);

    assert!(matches!(
        rig.ingest("Whatever Name.aiff"),
        IngestResult::Pending { .. }
    ));
    // The source goes before the worker records the outcome (it is still the job in hand,
    // `Converting`, for a moment): the outcome is the completion signal, so wait for it.
    wait_for("the source to be removed", || !source.exists());
    wait_for("the outcome to be recorded", || {
        done_hash(&rig, "Whatever Name.aiff").is_some()
    });

    let track = only_track(&rig.service);
    // The blob is the FLAC.
    assert_eq!(track.blob_path.extension().unwrap(), "flac");
    let blob = rig.music.path().join(&track.blob_path);
    assert!(blob.exists());
    assert_eq!(rig.blob_files(), vec![blob.clone()]);
    assert_eq!(
        track.content_hash,
        crate::pipeline::compute_hash(&blob).unwrap()
    );

    // The tag facts of the AIFF carry the content source (the writer's), the file
    // facts are the FLAC's under the library's.
    let (title, source_of_title) = facts_of(&track, |v| matches!(v, MusicValue::Title(_)))
        .next()
        .expect("a Title from the tags");
    assert!(
        matches!(title, MusicValue::Title(t) if t.as_str() == id3_title()),
        "{title:?}"
    );
    assert!(source_of_title.same_source(&client()));
    let formats: Vec<_> = facts_of(&track, |v| matches!(v, MusicValue::Format(_))).collect();
    assert_eq!(formats.len(), 1, "{formats:?}");
    assert_eq!(formats[0].0, MusicValue::Format(MusicFormat::Flac));
    assert!(formats[0].1.same_source(&rig.service.sources.scan));
    // (FilePath is a scalar, not a provenance entry: the blob path above is its fold.)

    // PcmHash (of the AIFF, which the FLAC equals), EncodedFrom and AudioHash.
    let source_path = rig.music.path().join("copy.aiff");
    std::fs::write(&source_path, &bytes).unwrap();
    assert_eq!(
        facts_of(&track, |v| matches!(v, MusicValue::PcmHash(_)))
            .map(|(v, _)| v.clone())
            .collect::<Vec<_>>(),
        vec![MusicValue::PcmHash(
            audio_hash::pcm_hash(&source_path).unwrap()
        )]
    );
    assert_eq!(
        facts_of(&track, |v| matches!(v, MusicValue::EncodedFrom(_)))
            .map(|(v, _)| v.clone())
            .collect::<Vec<_>>(),
        vec![MusicValue::EncodedFrom(hash_of(&bytes))]
    );
    assert_eq!(
        facts_of(&track, |v| matches!(v, MusicValue::AudioHash(_))).count(),
        1
    );

    // The index of aliases answers for the AIFF, as the fold does.
    assert_eq!(
        rig.service.known_entity(&hash_of(&bytes)),
        Some(track.content_hash.clone())
    );
    // Nothing is left in staging, and nothing waits in the worker: it only
    // remembers how the job ended.
    assert_eq!(staged(&rig), Vec::<String>::new());
    assert_eq!(
        rig.conversions(),
        vec![(
            "Whatever Name.aiff".to_string(),
            ConversionState::Done {
                hash: track.content_hash.clone(),
                warnings: Vec::new(),
                already_in_library: false,
            }
        )]
    );
}

/// A stored conversion queues an identity item. The FLAC already carries the PcmHash (the
/// conversion wrote it), so the item banks the spectrum and writes no hash: nothing for the
/// self-heal to be triggered by.
#[test]
fn a_stored_conversion_queues_an_item_that_banks_only_the_spectrum() {
    let rig = Rig::new(config());
    let source = rig.put("a.aiff", &tagged_aiff());
    assert!(matches!(rig.ingest("a.aiff"), IngestResult::Pending { .. }));
    wait_for("the source to be removed", || !source.exists());
    let before = only_track(&rig.service);
    let hashes_of = |track: &IndexedTrackInfo| {
        facts_of(track, |v| {
            matches!(v, MusicValue::AudioHash(_) | MusicValue::PcmHash(_))
        })
        .map(|(v, _)| v.clone())
        .collect::<Vec<_>>()
    };
    let audio = before.audio_hash().cloned().expect("an AudioHash");
    assert!(!matches!(
        rig.service.spectrum_store().check(&audio).unwrap(),
        spectrum_store::Lookup::Found(_)
    ));

    let mut items = 0;
    let mut acid = None;
    rig.service.identity_lane.work_until_idle(
        |item| {
            items += 1;
            rig.service.work_item(item, &mut acid);
        },
        |_| {},
    );

    assert_eq!(items, 1);
    let after = only_track(&rig.service);
    assert_eq!(hashes_of(&after), hashes_of(&before), "no hash was written");
    assert!(matches!(
        rig.service.spectrum_store().check(&audio).unwrap(),
        spectrum_store::Lookup::Found(_)
    ));
}

fn id3_title() -> String {
    // The title of `id3::full_tag`, as lofty reads it back.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.aiff");
    std::fs::write(&path, tagged_aiff()).unwrap();
    let facts = crate::fact_generator::tag_facts(&path, &FactSource::new("t", "1", "T")).unwrap();
    facts
        .into_iter()
        .find_map(|(v, _)| match v {
            MusicValue::Title(t) => Some(t.as_str().to_string()),
            _ => None,
        })
        .expect("the fixture tag has a title")
}

/// The files in staging, bar the directories of the job contexts and of the identity lane's
/// ingest markers (a stored conversion queues one).
fn staged(rig: &Rig) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(rig.staging())
        .map(|dir| {
            dir.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name != "jobs" && name != "identity")
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[test]
fn the_name_facts_come_from_the_original_file_name() {
    let rig = Rig::new(config());
    // No tags: the title and artist come from the name the user supplied, not from
    // the hash-named file in staging.
    let bytes = AiffBuilder::new().frames(5_000).build();
    let source = rig.put("01 - Yagya - Empty Streets.aiff", &bytes);
    rig.ingest("01 - Yagya - Empty Streets.aiff");
    wait_for("the source to be removed", || !source.exists());

    let track = only_track(&rig.service);
    assert_eq!(track.blob_path.extension().unwrap(), "flac");
    for (wanted, what) in [
        (
            (|v: &MusicValue| matches!(v, MusicValue::Title(t) if t.as_str() == "Empty Streets"))
                as fn(&MusicValue) -> bool,
            "title",
        ),
        (
            |v| matches!(v, MusicValue::Artist(a) if a.as_str() == "Yagya"),
            "artist",
        ),
    ] {
        let fact = facts_of(&track, wanted)
            .next()
            .unwrap_or_else(|| panic!("a {what} fact from the file name: {:?}", track.provenance));
        assert!(fact.1.same_source(&client()), "{what}: {fact:?}");
    }
}

// --- dedup -------------------------------------------------------------------

#[test]
fn reingesting_a_converted_aiff_is_a_duplicate_through_the_encoded_from_index() {
    let rig = Rig::new(config());
    let bytes = tagged_aiff();
    let first = rig.put("a.aiff", &bytes);
    rig.ingest("a.aiff");
    wait_for("the source to be removed", || !first.exists());
    wait_for("the outcome to be recorded", || {
        done_hash(&rig, "a.aiff").is_some()
    });
    let track = only_track(&rig.service);

    // The same bytes again: accepted like any file, and the worker ends it as a duplicate
    // of the FLAC track before any encode (so nothing is decoded); the inbox file goes.
    let again = rig.put("b.aiff", &bytes);
    rig.ingest_stored("b.aiff");
    assert_eq!(done_hash(&rig, "b.aiff"), Some(track.content_hash.clone()));
    assert!(!again.exists());
    // Both outcomes are remembered, the second one as already in the library.
    assert_eq!(rig.conversions().len(), 2);
    assert_eq!(rig.service.tracks_count(), 1);
    assert_eq!(staged(&rig), Vec::<String>::new());
}

/// The one function answers for the AIFF after an ingest, after a restart, and no longer
/// after a retract of the fact.
#[test]
fn the_alias_is_answered_through_a_restart_and_a_retract() {
    let rig = Rig::new(config());
    let bytes = tagged_aiff();
    let source = rig.put("a.aiff", &bytes);
    rig.ingest("a.aiff");
    wait_for("the source to be removed", || !source.exists());
    let aiff_hash = hash_of(&bytes);
    let flac_hash = only_track(&rig.service).content_hash;

    let by_function = |service: &LibraryService| {
        library_projection::known_content(&service.tracks.lock().unwrap(), &aiff_hash)
            .map(|(t, tier)| (t.content_hash.clone(), tier))
    };
    let alias = Some((
        flac_hash.clone(),
        library_ipc_protocol::MatchTier::EncodedFrom,
    ));
    assert_eq!(by_function(&rig.service), alias);
    assert_eq!(
        rig.service.known_entity(&aiff_hash),
        Some(flac_hash.clone())
    );

    // A restart reads the same from the log.
    let restarted = rig.restart(config());
    assert_eq!(restarted.known_entity(&aiff_hash), Some(flac_hash.clone()));
    assert_eq!(by_function(&restarted), alias);

    rig.service
        .retract_and_project(
            &flac_hash,
            &[(
                MusicValue::EncodedFrom(aiff_hash.clone()),
                rig.service.sources.derived.clone(),
            )],
        )
        .unwrap();
    assert_eq!(by_function(&rig.service), None);
    assert_eq!(rig.service.known_entity(&aiff_hash), None);
}

#[test]
fn an_aiff_in_the_inbox_at_startup_is_deduped_before_any_encode() {
    // The first service converts; a restart finds the same AIFF in the inbox again
    // (a crash after the facts, before the source was removed). Its encoder is
    // broken: only the dedup before any work can clean the file up.
    let rig = Rig::new(config());
    let bytes = tagged_aiff();
    let first = rig.put("a.aiff", &bytes);
    rig.ingest("a.aiff");
    wait_for("the source to be removed", || !first.exists());

    let again = rig.put("a.aiff", &bytes);
    // The crash left the job's sidecar too (it goes when the job ends): the restart
    // resumes from it, as it does for every format.
    let jobs = rig.staging().join("jobs");
    std::fs::create_dir_all(&jobs).unwrap();
    let context = serde_json::json!({"path": again, "writer": null, "facts": []});
    std::fs::write(jobs.join("crashed.json"), context.to_string()).unwrap();
    let restarted = rig.restart(broken_flac());
    wait_for("the duplicate to be removed", || !again.exists());
    // The file goes while its job is still the one in hand, a moment before the
    // worker records the outcome. Shutting down waits for the job in hand (it was
    // taken: the file is gone), so the status is read once the job has ended.
    restarted.shutdown_conversions();
    // Nothing is held; the outcome of the clean-up itself is remembered.
    let states = restarted.conversion_status();
    assert_eq!(states.len(), 1, "{states:?}");
    assert!(
        matches!(states[0].state, ConversionState::Done { .. }),
        "{states:?}"
    );
}

// --- refusal and environment -------------------------------------------------

#[test]
fn a_refused_aifc_is_stored_as_an_aiff_blob() {
    let rig = Rig::new(config());
    // libFLAC 1.5.0 cannot round-trip AIFF-C (ADR-037 decision 5).
    let bytes = AiffBuilder::new().frames(3_000).aifc(Codec::Sowt).build();
    let source = rig.put("c.aiff", &bytes);
    assert!(matches!(rig.ingest("c.aiff"), IngestResult::Pending { .. }));
    wait_for("the AIFF to be stored", || {
        rig.service.tracks_count() == 1 && !source.exists()
    });

    let track = only_track(&rig.service);
    assert_eq!(track.blob_path.extension().unwrap(), "aiff");
    assert_eq!(
        std::fs::read(rig.music.path().join(&track.blob_path)).unwrap(),
        bytes,
        "the AIFF is stored unchanged"
    );
    assert_eq!(track.content_hash, hash_of(&bytes));
    assert_eq!(
        facts_of(&track, |v| matches!(v, MusicValue::EncodedFrom(_))).count(),
        0
    );
    assert_eq!(staged(&rig), Vec::<String>::new());
}

#[test]
fn a_refusal_ends_the_job_with_a_warning_naming_the_reason() {
    let rig = Rig::new(config());
    let bytes = AiffBuilder::new().frames(3_001).aifc(Codec::Fl32).build();
    let source = rig.put("f.aiff", &bytes);

    let end = rig
        .service
        .convert_job(&Job::new(source.clone(), Some(client()), Vec::new()));
    match end {
        JobEnd::Stored { hash, warnings } => {
            assert_eq!(hash, hash_of(&bytes));
            let wire = super::conversion::wire_warnings(&warnings);
            match wire.as_slice() {
                [IngestWarning::StoredAsAiff { reason }] => {
                    assert!(reason.contains("float or compressed"), "{reason}")
                }
                other => panic!("{other:?}"),
            }
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_stored_as_aiff_outcome_is_remembered_with_its_warning() {
    let rig = Rig::new(config());
    let bytes = AiffBuilder::new().frames(3_002).aifc(Codec::Fl32).build();
    rig.put("o.aiff", &bytes);
    rig.ingest("o.aiff");
    wait_for("the outcome", || done_hash(&rig, "o.aiff").is_some());
    match rig.conversions().as_slice() {
        [(path, ConversionState::Done { hash, warnings, .. })] => {
            assert_eq!(path, "o.aiff");
            assert_eq!(*hash, hash_of(&bytes));
            assert!(
                matches!(warnings.as_slice(), [IngestWarning::StoredAsAiff { .. }]),
                "{warnings:?}"
            );
        }
        other => panic!("{other:?}"),
    }
}

// --- self-heal ---------------------------------------------------------------------

/// The same audio under another tag: another file, the same AudioHash.
fn retagged_aiff(version: Id3Version) -> Vec<u8> {
    AiffBuilder::new()
        .frames(20_000)
        .id3(id3::full_tag(version))
        .build()
}

/// Bandcamp downloads a purchase again: the second copy of the same ItemId and audio
/// merges into the first after its conversion, as a FLAC re-download does on ingest.
#[test]
fn a_redownloaded_aiff_with_the_same_item_id_merges_after_its_conversion() {
    let rig = Rig::new(config());
    let item = || vec![MusicValue::ItemId("p1".into()).into()];

    rig.put("a.aiff", &retagged_aiff(Id3Version::V23));
    rig.ingest_with("a.aiff", item());
    wait_for("the first conversion", || {
        done_hash(&rig, "a.aiff").is_some()
    });
    let first = done_hash(&rig, "a.aiff").unwrap();

    rig.put("b.aiff", &retagged_aiff(Id3Version::V24));
    assert!(matches!(
        rig.ingest_with("b.aiff", item()),
        IngestResult::Pending { .. }
    ));
    wait_for("the second conversion", || {
        done_hash(&rig, "b.aiff").is_some()
    });
    let second = done_hash(&rig, "b.aiff").unwrap();

    // One live track: the newest copy, which holds the ItemId; the first is gone.
    assert_ne!(first, second);
    let track = only_track(&rig.service);
    assert_eq!(track.content_hash, second);
    assert_eq!(track.item_ids().collect::<Vec<_>>(), vec!["p1"]);
    assert!(is_gone(&rig.service, &first));
}

/// ADR-053 §6: a service's own fact of the request lands on the FLAC entity, in the one
/// ACID write that stores the converted track and the client's other facts.
#[test]
fn a_converted_aiff_gets_the_service_fact_on_the_flac_entity_in_one_write() {
    let rig = Rig::new(config());
    let take: OpenMusicValue =
        serde_json::from_str(r#"{"t":"recordings.take","v":{"n":1}}"#).unwrap();
    rig.put("s.aiff", &retagged_aiff(Id3Version::V23));
    let pending = rig.ingest_with(
        "s.aiff",
        vec![MusicValue::ItemId("p1".into()).into(), take.clone()],
    );
    assert!(
        matches!(pending, IngestResult::Pending { .. }),
        "{pending:?}"
    );
    wait_for("the conversion", || done_hash(&rig, "s.aiff").is_some());
    let flac = done_hash(&rig, "s.aiff").unwrap();

    let lines = rig.service.acid_client.read_entity(flac.as_str()).unwrap();
    let live = super::dedup::live_open_facts(&lines);
    let stored = live
        .iter()
        .find(|f| f.value == take)
        .expect("the service fact is on the FLAC entity");
    assert_eq!(stored.source, client());
    let stamp_of = |is: fn(&MusicValue) -> bool| {
        live.iter()
            .find(|f| matches!(&f.value, OpenMusicValue::Known(v) if is(v)))
            .map(|f| f.timestamp)
            .expect("the fact is live")
    };
    assert_eq!(
        stored.timestamp,
        stamp_of(|v| matches!(v, MusicValue::FilePath(_)))
    );
    assert_eq!(
        stored.timestamp,
        stamp_of(|v| matches!(v, MusicValue::ItemId(_)))
    );
}

/// The same, when the ItemId only arrives with a duplicate of the file's bytes: the
/// worker's duplicate answer gained it, and that is the last piece the merge waited for.
#[test]
fn an_item_id_gained_by_a_duplicate_job_completes_the_merge() {
    let rig = Rig::new(config());
    let bytes_a = retagged_aiff(Id3Version::V23);
    let bytes_b = retagged_aiff(Id3Version::V24);

    // Two copies of the audio, neither with an ItemId (so no automatic merge): they
    // land as two tracks.
    rig.put("a.aiff", &bytes_a);
    rig.ingest("a.aiff");
    wait_for("the first conversion", || {
        done_hash(&rig, "a.aiff").is_some()
    });
    rig.put("b.aiff", &bytes_b);
    rig.ingest("b.aiff");
    wait_for("the second conversion", || {
        done_hash(&rig, "b.aiff").is_some()
    });
    assert_eq!(rig.service.tracks_count(), 2);
    let second = done_hash(&rig, "b.aiff").unwrap();

    // The second file comes again, now with the ItemId: a duplicate (an `EncodedFrom`
    // alias), the ItemId lands on its track, and the group merges.
    rig.put("c.aiff", &bytes_b);
    let again = rig.service.convert_job(&Job::new(
        rig.inbox().join("c.aiff"),
        Some(client()),
        vec![MusicValue::ItemId("p1".into()).into()],
    ));
    match again {
        JobEnd::Duplicate { hash } => assert_eq!(hash, second),
        other => panic!("{other:?}"),
    }
    assert_eq!(rig.service.tracks_count(), 1);
    assert_eq!(only_track(&rig.service).content_hash, second);
}

#[test]
fn an_item_id_less_second_copy_is_not_merged() {
    let rig = Rig::new(config());
    rig.put("a.aiff", &retagged_aiff(Id3Version::V23));
    rig.ingest("a.aiff");
    wait_for("the first conversion", || {
        done_hash(&rig, "a.aiff").is_some()
    });
    rig.put("b.aiff", &retagged_aiff(Id3Version::V24));
    rig.ingest("b.aiff");
    wait_for("the second conversion", || {
        done_hash(&rig, "b.aiff").is_some()
    });
    // Without an ItemId the group needs a person's confirmation (as for FLAC).
    assert_eq!(rig.service.tracks_count(), 2);
}

#[test]
fn an_environment_error_leaves_the_file_retries_and_then_surfaces_the_error() {
    let rig = Rig::new(broken_flac());
    let bytes = AiffBuilder::new().frames(3_000).build();
    let source = rig.put("e.aiff", &bytes);
    assert!(matches!(rig.ingest("e.aiff"), IngestResult::Pending { .. }));

    wait_for("the job to give up", || {
        matches!(
            rig.conversions().as_slice(),
            [(_, ConversionState::Failed { .. })]
        )
    });
    match rig.conversions().as_slice() {
        [(path, ConversionState::Failed { message })] => {
            assert_eq!(path, "e.aiff");
            assert!(message.contains("flac"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    // Never an AIFF blob because of it: the file is still in the inbox.
    assert!(source.exists());
    assert_eq!(rig.service.tracks_count(), 0);
    assert_eq!(rig.blob_files(), Vec::<PathBuf>::new());

    // The failure shows in the status.
    match rig.service.handle_request(LibraryRequest::GetStatus) {
        LibraryResponse::Status(status) => {
            assert_eq!(status.conversions.len(), 1);
            assert_eq!(status.inbox_queue_size, 1);
        }
        other => panic!("{other:?}"),
    }

    // Ingesting it again starts over.
    assert!(matches!(rig.ingest("e.aiff"), IngestResult::Pending { .. }));
}

#[test]
fn aiff_is_ingested_as_flac_with_either_extension_when_the_node_says_flac() {
    // The default config, on a node whose settings say FLAC (`Rig::new`); the default
    // setting, as uploaded, is `a_node_without_a_settings_file_stores_an_aiff_as_uploaded`.
    let rig = Rig::new(ConversionConfig::default());
    let bytes = tagged_aiff();
    let source = rig.put("Artist - Title.AIF", &bytes);

    assert!(matches!(
        rig.ingest("Artist - Title.AIF"),
        IngestResult::Pending { .. }
    ));
    wait_for("the source to be removed", || !source.exists());

    let track = only_track(&rig.service);
    assert_eq!(track.blob_path.extension().unwrap(), "flac");
    assert_eq!(
        facts_of(&track, |v| matches!(v, MusicValue::EncodedFrom(_)))
            .map(|(v, _)| v.clone())
            .collect::<Vec<_>>(),
        vec![MusicValue::EncodedFrom(hash_of(&bytes))]
    );
    assert_eq!(
        facts_of(&track, |v| matches!(v, MusicValue::Format(_)))
            .map(|(v, _)| v.clone())
            .collect::<Vec<_>>(),
        vec![MusicValue::Format(MusicFormat::Flac)]
    );
    assert_eq!(
        facts_of(&track, |v| matches!(v, MusicValue::PcmHash(_))).count(),
        1
    );
}

// --- WAV: stored as FLAC like AIFF (`AudioFormat::stores_as_flac`) ---------------

/// `flac -d --keep-foreign-metadata`, run here independently of the encoder.
fn rebuilt_wav(flac: &Path) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out.wav");
    let status = std::process::Command::new("flac")
        .args(["-d", "-s", "--keep-foreign-metadata", "-o"])
        .arg(&out)
        .arg(flac)
        .status()
        .expect("flac runs");
    assert!(status.success());
    std::fs::read(out).unwrap()
}

#[rstest::rstest]
#[case::bits16(16)]
#[case::bits24(24)]
fn a_pcm_wav_is_ingested_as_a_flac_that_rebuilds_the_wav(#[case] bits: u16) {
    let rig = Rig::new(config());
    let bytes = WavBuilder::new()
        .bits(bits)
        .frames(20_000)
        .chunk(b"LIST", list_info_payload())
        .build();
    let source = rig.put("take.wav", &bytes);

    assert!(matches!(
        rig.ingest("take.wav"),
        IngestResult::Pending { .. }
    ));
    wait_for("the source to be removed", || !source.exists());

    let track = only_track(&rig.service);
    assert_eq!(track.blob_path.extension().unwrap(), "flac");
    let blob = rig.music.path().join(&track.blob_path);
    assert_eq!(rebuilt_wav(&blob), bytes, "the riff block rebuilds the WAV");
    assert_eq!(
        facts_of(&track, |v| matches!(v, MusicValue::EncodedFrom(_)))
            .map(|(v, _)| v.clone())
            .collect::<Vec<_>>(),
        vec![MusicValue::EncodedFrom(hash_of(&bytes))]
    );
    let source_copy = rig.music.path().join("copy.wav");
    std::fs::write(&source_copy, &bytes).unwrap();
    assert_eq!(
        facts_of(&track, |v| matches!(v, MusicValue::PcmHash(_)))
            .map(|(v, _)| v.clone())
            .collect::<Vec<_>>(),
        vec![MusicValue::PcmHash(
            audio_hash::pcm_hash(&source_copy).unwrap()
        )]
    );
    assert_eq!(
        facts_of(&track, |v| matches!(v, MusicValue::Format(_)))
            .map(|(v, _)| v.clone())
            .collect::<Vec<_>>(),
        vec![MusicValue::Format(MusicFormat::Flac)]
    );
    assert_eq!(staged(&rig), Vec::<String>::new());
}

#[test]
fn a_float_wav_is_stored_as_a_wav_with_the_refusal_reason() {
    let rig = Rig::new(config());
    let bytes = WavBuilder::new()
        .format(WavFormat::Float)
        .bits(32)
        .frames(3_000)
        .build();
    let source = rig.put("float.wav", &bytes);

    let end = rig
        .service
        .convert_job(&Job::new(source.clone(), Some(client()), Vec::new()));
    match end {
        JobEnd::Stored { hash, warnings } => {
            assert_eq!(hash, hash_of(&bytes));
            match super::conversion::wire_warnings(&warnings).as_slice() {
                [w @ IngestWarning::StoredAsAiff { reason }] => {
                    assert!(!reason.is_empty());
                    // What the user sees names no format: this is a WAV.
                    let text = w.to_string();
                    assert!(text.contains("kept in its original format"), "{text}");
                    assert!(!text.contains("AIFF"), "{text}");
                }
                other => panic!("{other:?}"),
            }
        }
        other => panic!("{other:?}"),
    }
    let track = only_track(&rig.service);
    assert_eq!(track.blob_path.extension().unwrap(), "wav");
    assert_eq!(
        std::fs::read(rig.music.path().join(&track.blob_path)).unwrap(),
        bytes
    );
}

// --- the worker ----------------------------------------------------------------

#[test]
fn the_worker_can_be_stopped_while_a_job_waits_to_retry() {
    let slow = RetryPolicy {
        max_attempts: 5,
        base_delay: Duration::from_secs(3600),
        max_delay: Duration::from_secs(3600),
    };
    let rig = Rig::new(broken_flac().with_retry(slow));
    rig.put("w.aiff", &AiffBuilder::new().frames(2_000).build());
    rig.ingest("w.aiff");

    wait_for("the job to wait for its retry", || {
        matches!(
            rig.conversions().as_slice(),
            [(_, ConversionState::Retrying { attempt: 1, .. })]
        )
    });

    let started = Instant::now();
    rig.service.shutdown_conversions();
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the worker ended promptly, not after the retry delay"
    );
    // It is not running: a new job is never taken.
    rig.put("x.aiff", &AiffBuilder::new().frames(2_100).build());
    rig.ingest("x.aiff");
    std::thread::sleep(Duration::from_millis(100));
    assert!(rig
        .conversions()
        .iter()
        .any(|(p, s)| p == "x.aiff" && *s == ConversionState::Queued));
}

#[test]
fn a_source_changed_after_verification_is_kept() {
    let mut config = config();
    config.before_source_removal = Some(Box::new(|path| {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(b"edited meanwhile").unwrap();
    }));
    let rig = Rig::new(config);
    let bytes = tagged_aiff();
    let source = rig.put("k.aiff", &bytes);
    rig.ingest("k.aiff");
    wait_for("the conversion to be stored", || {
        rig.service.tracks_count() == 1 && done_hash(&rig, "k.aiff").is_some()
    });

    assert!(source.exists(), "the changed file is not removed");
    assert_ne!(std::fs::read(&source).unwrap(), bytes);
    let track = only_track(&rig.service);
    assert_eq!(track.blob_path.extension().unwrap(), "flac");
}

// --- the retire gate -------------------------------------------------------------

/// A track with an AudioHash, an ItemId, a blob and `extra`, written through ACID.
fn seed_track(
    service: &LibraryService,
    name: &str,
    day: u32,
    extra: Vec<MusicValue>,
) -> ContentHash {
    use chrono::TimeZone;
    let hash = ContentHash::new(format!("sha256:{name}"));
    let mut facts = vec![
        MusicValue::AudioHash(music_primitives::AudioHash::from_sha256_v1([1; 32])),
        MusicValue::AddedAt(chrono::Utc.with_ymd_and_hms(2026, 1, day, 0, 0, 0).unwrap()),
        MusicValue::ItemId("p1".into()),
        MusicValue::FilePath("x.flac".into()),
    ];
    facts.extend(extra);
    let facts: Vec<_> = facts.into_iter().map(|v| (v, client())).collect();
    std::thread::sleep(Duration::from_millis(3));
    service
        .acid_client
        .write_music_facts(&hash, &facts)
        .unwrap();
    service.catch_up().unwrap();
    let blob = service
        .music_dir
        .join(blob_path_for(hash.as_str(), Path::new("x.flac")).unwrap());
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::write(blob, name.as_bytes()).unwrap();
    hash
}

fn is_gone(service: &LibraryService, hash: &ContentHash) -> bool {
    matches!(
        service.get_track(hash),
        Err(ProtocolError::TrackNotFound { .. })
    )
}

/// A merge that retires the entity a duplicate job found, between the lookup and the
/// write, must not be undone by the write: the loser stays retired and the facts land
/// on the winner.
#[test]
fn a_duplicate_job_does_not_resurrect_an_entity_a_merge_retired() {
    let rig = Rig::new(config());
    let bytes = tagged_aiff();
    let source = rig.put("d.aiff", &bytes);
    let loser = seed_track(
        &rig.service,
        "loser0000001",
        1,
        vec![MusicValue::EncodedFrom(hash_of(&bytes))],
    );
    let winner = seed_track(&rig.service, "winner000001", 2, Vec::new());
    assert_eq!(
        rig.service.known_entity(&hash_of(&bytes)),
        Some(loser.clone())
    );

    let (w, l) = (winner.clone(), loser.clone());
    *rig.service.duplicate_pre_write_hook.lock().unwrap() = Some(Box::new(move |service, _| {
        let report = service.merge_group(&w, std::slice::from_ref(&l));
        assert_eq!(report.merged, 1, "{report:?}");
    }));

    let other = FactSource::new("other-client", "1.0", "Client");
    let end = rig.service.convert_job(&Job::new(
        source.clone(),
        Some(other),
        vec![MusicValue::ItemId("p9".into()).into()],
    ));
    match end {
        JobEnd::Duplicate { hash } => assert_eq!(hash, winner),
        other => panic!("{other:?}"),
    }

    assert!(
        is_gone(&rig.service, &loser),
        "the write resurrected the loser"
    );
    let held: Vec<String> = rig
        .service
        .tracks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.content_hash == winner)
        .expect("the winner is live")
        .item_ids()
        .map(str::to_string)
        .collect();
    assert!(held.contains(&"p9".to_string()), "{held:?}");
    assert!(!source.exists());
}

/// A merge that wrote `Replaces` but failed to retract the loser leaves it live and
/// retired: a duplicate of its bytes writes to the winner, not to it.
#[test]
fn a_duplicate_of_a_retired_track_writes_to_its_winner() {
    let rig = Rig::new(config());
    let bytes = tagged_aiff();
    let source = rig.put("d.aiff", &bytes);
    let loser_hash = hash_of(&bytes);
    let loser = seed_track(
        &rig.service,
        loser_hash.as_str().strip_prefix("sha256:").unwrap(),
        1,
        Vec::new(),
    );
    let winner = seed_track(&rig.service, "winner000001", 2, Vec::new());
    rig.service
        .acid_client
        .write_music_facts(&winner, &[(MusicValue::Replaces(loser.clone()), client())])
        .unwrap();
    rig.service.catch_up().unwrap();
    let is_retired = |h: &ContentHash| {
        rig.service
            .tracks
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.content_hash == *h)
            .map(|t| t.is_retired())
    };
    assert_eq!(
        is_retired(&loser),
        Some(true),
        "the loser is live but retired"
    );

    let other = FactSource::new("other-client", "1.0", "Client");
    let end = rig.service.convert_job(&Job::new(
        source.clone(),
        Some(other),
        vec![MusicValue::ItemId("p9".into()).into()],
    ));
    match end {
        JobEnd::Duplicate { hash } => assert_eq!(hash, winner),
        other => panic!("{other:?}"),
    }
    let holds = |h: &ContentHash| {
        rig.service
            .tracks
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.content_hash == *h)
            .map(|t| t.item_ids().any(|i| i == "p9"))
    };
    assert_eq!(holds(&winner), Some(true));
    assert_eq!(
        holds(&loser),
        Some(false),
        "nothing is written to the retired track"
    );
}

// --- the context of a queued job ---------------------------------------------------

fn jobs_dir(music: &Path) -> PathBuf {
    music.join("staging").join("jobs")
}

fn job_files(music: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(jobs_dir(music))
        .map(|d| {
            d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[test]
fn the_writer_and_facts_of_a_queued_job_survive_a_restart() {
    let slow = RetryPolicy {
        max_attempts: 5,
        base_delay: Duration::from_secs(3600),
        max_delay: Duration::from_secs(3600),
    };
    let rig = Rig::new(broken_flac().with_retry(slow));
    let source = rig.put("r.aiff", &tagged_aiff());
    rig.ingest_with("r.aiff", vec![MusicValue::ItemId("p7".into()).into()]);
    wait_for("the job to wait for its retry", || {
        matches!(
            rig.conversions().as_slice(),
            [(_, ConversionState::Retrying { .. })]
        )
    });
    rig.service.shutdown_conversions();
    assert_eq!(job_files(rig.music.path()).len(), 1);

    // The restarted service converts it, with the request's writer and ItemId.
    let restarted = rig.restart(config());
    wait_for("the source to be removed", || !source.exists());
    let track = only_track(&restarted);
    let item = facts_of(&track, |v| matches!(v, MusicValue::ItemId(_)))
        .next()
        .expect("the ItemId of the request");
    assert_eq!(item.0, MusicValue::ItemId("p7".into()));
    assert!(item.1.same_source(&client()));
    wait_for("the context to be removed", || {
        job_files(rig.music.path()).is_empty()
    });
}

/// A second, anonymous request for a path that is queued (ingest-all, say) must not
/// replace the context the first request kept.
#[test]
fn a_second_request_for_a_queued_file_keeps_the_first_requests_context() {
    let slow = RetryPolicy {
        max_attempts: 5,
        base_delay: Duration::from_secs(3600),
        max_delay: Duration::from_secs(3600),
    };
    let rig = Rig::new(broken_flac().with_retry(slow));
    let source = rig.put("q.aiff", &tagged_aiff());
    rig.ingest_with("q.aiff", vec![MusicValue::ItemId("p5".into()).into()]);
    wait_for("the job to wait for its retry", || {
        matches!(
            rig.conversions().as_slice(),
            [(_, ConversionState::Retrying { .. })]
        )
    });
    let anonymous = rig.service.handle_request(LibraryRequest::IngestFile {
        path: InboxPath::new("q.aiff").unwrap(),
        source: None,
        writer: None,
        facts: Vec::new(),
    });
    assert!(matches!(
        anonymous,
        LibraryResponse::IngestResult(IngestResult::Pending { .. })
    ));
    rig.service.shutdown_conversions();

    let restarted = rig.restart(config());
    wait_for("the source to be removed", || !source.exists());
    let track = only_track(&restarted);
    let item = facts_of(&track, |v| matches!(v, MusicValue::ItemId(_)))
        .next()
        .expect("the ItemId of the first request");
    assert_eq!(item.0, MusicValue::ItemId("p5".into()));
    assert!(item.1.same_source(&client()));
}

#[test]
fn orphan_job_contexts_are_cleaned_and_the_sweep_leaves_the_directory() {
    let music = tempfile::tempdir().unwrap();
    let jobs = jobs_dir(music.path());
    std::fs::create_dir_all(&jobs).unwrap();
    let gone = music.path().join("inbox").join("gone.aiff");
    std::fs::write(
        jobs.join("0000000000000001.json"),
        serde_json::json!({"path": gone, "writer": null, "facts": []}).to_string(),
    )
    .unwrap();
    std::fs::write(jobs.join("0000000000000002.json"), b"not json").unwrap();

    let (_acid, addrs) = new_acid();
    let _service = service_over(music.path(), &addrs, config());
    assert_eq!(job_files(music.path()), Vec::<String>::new());
    assert!(jobs.is_dir());
}

#[test]
fn a_duplicate_job_does_not_restate_tags_the_track_already_has_for_its_writer() {
    let rig = Rig::new(config());
    let bytes = tagged_aiff();
    let first = rig.put("a.aiff", &bytes);
    rig.ingest("a.aiff");
    wait_for("the source to be removed", || !first.exists());

    let again = rig.put("b.aiff", &bytes);
    let other = FactSource::new("other-client", "1.0", "Client");
    let end = rig
        .service
        .convert_job(&Job::new(again.clone(), Some(other.clone()), Vec::new()));
    assert!(matches!(end, JobEnd::Duplicate { .. }), "{end:?}");
    assert!(!again.exists());

    // The tags only fill the attributes that have no live value from any source
    // (a user's edit wins over a file's tags): the track has its title already.
    let track = only_track(&rig.service);
    let restated =
        facts_of(&track, |v| matches!(v, MusicValue::Title(_))).any(|(_, s)| s.same_source(&other));
    assert!(
        !restated,
        "the title is not stated again by the job's writer"
    );
}

// --- deleting from the inbox -------------------------------------------------------

impl Rig {
    fn delete(&self, name: &str) -> IngestResult {
        match self
            .service
            .handle_request(LibraryRequest::DeleteInboxFile {
                path: InboxPath::new(name).unwrap(),
            }) {
            LibraryResponse::IngestResult(result) => result,
            other => panic!("{other:?}"),
        }
    }
}

fn refusal(result: IngestResult) -> String {
    match result {
        IngestResult::Failure { message } => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn deleting_an_inbox_file_removes_it() {
    let rig = Rig::new(config());
    let file = rig.put("song.mp3", b"mp3");
    assert!(matches!(
        rig.delete("song.mp3"),
        IngestResult::Success { .. }
    ));
    assert!(!file.exists());
}

#[test]
fn deleting_a_missing_inbox_file_fails() {
    let rig = Rig::new(config());
    std::fs::create_dir_all(rig.inbox()).unwrap();
    let message = refusal(rig.delete("nope.mp3"));
    assert!(message.contains("not found"), "{message}");
}

#[test]
fn deleting_a_nested_file_removes_its_emptied_folders_but_not_the_inbox() {
    let rig = Rig::new(config());
    let inner = rig.put("Artist/Album/a.mp3", b"mp3");
    assert!(matches!(
        rig.delete("Artist/Album/a.mp3"),
        IngestResult::Success { .. }
    ));
    assert!(!inner.exists());
    assert!(!rig.inbox().join("Artist").exists());
    assert!(rig.inbox().is_dir());
}

#[test]
fn deleting_a_nested_file_keeps_a_folder_that_still_holds_something() {
    let rig = Rig::new(config());
    rig.put("Artist/Album/a.mp3", b"mp3");
    let cover = rig.put("Artist/Album/cover.jpg", b"jpg");
    assert!(matches!(
        rig.delete("Artist/Album/a.mp3"),
        IngestResult::Success { .. }
    ));
    assert!(cover.exists());
}

#[test]
fn deleting_through_a_symlinked_folder_is_refused_and_leaves_the_target() {
    let rig = Rig::new(config());
    let outside = rig.music.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let victim = outside.join("a.mp3");
    std::fs::write(&victim, b"mp3").unwrap();
    std::fs::create_dir_all(rig.inbox()).unwrap();
    std::os::unix::fs::symlink(&outside, rig.inbox().join("Link")).unwrap();
    let message = refusal(rig.delete("Link/a.mp3"));
    assert!(message.contains("symlink"), "{message}");
    assert!(victim.exists());
}

#[test]
fn ingesting_through_a_symlinked_folder_is_refused() {
    let rig = Rig::new(config());
    let outside = rig.music.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let victim = outside.join("a.flac");
    super::tests::write_test_flac(&victim, 3);
    std::fs::create_dir_all(rig.inbox()).unwrap();
    std::os::unix::fs::symlink(&outside, rig.inbox().join("Link")).unwrap();
    let message = refusal(rig.ingest("Link/a.flac"));
    assert!(message.contains("symlink"), "{message}");
    assert!(victim.exists());
    assert_eq!(rig.service.tracks_count(), 0);
}

#[test]
fn deleting_refuses_a_directory() {
    let rig = Rig::new(config());
    let dir = rig.inbox().join("folder");
    std::fs::create_dir_all(&dir).unwrap();
    let message = refusal(rig.delete("folder"));
    assert!(message.contains("regular file"), "{message}");
    assert!(dir.is_dir());
}

#[test]
fn deleting_refuses_a_symlink_and_leaves_its_target() {
    let rig = Rig::new(config());
    let outside = rig.music.path().join("outside.mp3");
    std::fs::write(&outside, b"mp3").unwrap();
    std::fs::create_dir_all(rig.inbox()).unwrap();
    let link = rig.inbox().join("link.mp3");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let message = refusal(rig.delete("link.mp3"));
    assert!(message.contains("regular file"), "{message}");
    assert!(link.symlink_metadata().is_ok());
    assert!(outside.exists());
}

#[test]
fn deleting_refuses_a_file_waiting_to_convert_or_retrying() {
    let slow = RetryPolicy {
        max_attempts: 5,
        base_delay: Duration::from_secs(3600),
        max_delay: Duration::from_secs(3600),
    };
    let rig = Rig::new(broken_flac().with_retry(slow));
    let retrying = rig.put("r.aiff", &AiffBuilder::new().frames(2_000).build());
    rig.ingest("r.aiff");
    wait_for("the job to wait for its retry", || {
        matches!(
            rig.conversions().as_slice(),
            [(_, ConversionState::Retrying { .. })]
        )
    });
    let message = refusal(rig.delete("r.aiff"));
    assert!(
        message.contains("waiting to be ingested or ingesting"),
        "{message}"
    );
    assert!(retrying.exists());

    // Queued: the worker is stopped, so the job is never taken.
    rig.service.shutdown_conversions();
    let queued = rig.put("q.aiff", &AiffBuilder::new().frames(2_100).build());
    rig.ingest("q.aiff");
    let message = refusal(rig.delete("q.aiff"));
    assert!(message.contains("ingesting"), "{message}");
    assert!(queued.exists());
}

#[test]
fn deleting_a_file_the_conversion_gave_up_on_is_allowed() {
    let rig = Rig::new(broken_flac());
    let file = rig.put("e.aiff", &AiffBuilder::new().frames(3_000).build());
    rig.ingest("e.aiff");
    wait_for("the job to give up", || {
        matches!(
            rig.conversions().as_slice(),
            [(_, ConversionState::Failed { .. })]
        )
    });
    assert_eq!(job_files(rig.music.path()).len(), 1, "the job's sidecar");
    assert!(matches!(rig.delete("e.aiff"), IngestResult::Success { .. }));
    assert!(!file.exists());
    // A new file of the same name must not inherit the old job's writer and facts.
    assert_eq!(job_files(rig.music.path()), Vec::<String>::new());
}

#[test]
fn a_symlink_in_the_inbox_is_not_listed() {
    let rig = Rig::new(config());
    rig.put("real.mp3", b"mp3");
    std::os::unix::fs::symlink(rig.inbox().join("real.mp3"), rig.inbox().join("link.mp3")).unwrap();
    let listed: Vec<String> = rig
        .service
        .get_inbox_queue()
        .iter()
        .map(|p| p.as_str().to_string())
        .collect();
    assert_eq!(listed, ["real.mp3"]);
}

// --- subfolders of the inbox (#189) ----------------------------------------------

#[test]
fn the_inbox_lists_files_in_subfolders_by_relative_path() {
    let rig = Rig::new(config());
    rig.put("top.mp3", b"mp3");
    rig.put("Artist/Album/01 Track.flac", b"flac");
    rig.put("Artist/Album/02 Track.flac", b"flac");
    rig.put("Artist/single.wav", b"wav");
    assert_eq!(
        rig.listed(),
        [
            "Artist/Album/01 Track.flac",
            "Artist/Album/02 Track.flac",
            "Artist/single.wav",
            "top.mp3"
        ]
    );
}

#[test]
fn the_listing_skips_hidden_appledouble_links_and_what_is_not_audio() {
    let rig = Rig::new(config());
    rig.put("Album/01 Track.flac", b"flac");
    rig.put(".hidden/x.flac", b"flac");
    rig.put("Album/.secret.flac", b"flac");
    rig.put("Album/._01 Track.flac", b"apple");
    rig.put("Album/.DS_Store", b"ds");
    rig.put(".DS_Store", b"ds");
    rig.put("Album/cover.jpg", b"jpg");
    // A symlinked folder and a symlinked file, nested and not.
    let elsewhere = rig.music.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("far.flac"), b"flac").unwrap();
    std::os::unix::fs::symlink(&elsewhere, rig.inbox().join("LinkedDir")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, rig.inbox().join("Album/LinkedDir")).unwrap();
    std::os::unix::fs::symlink(
        rig.inbox().join("Album/01 Track.flac"),
        rig.inbox().join("Album/link.flac"),
    )
    .unwrap();
    assert_eq!(rig.listed(), ["Album/01 Track.flac"]);
}

#[test]
fn ingesting_a_nested_file_removes_its_emptied_folders_but_not_the_inbox() {
    let rig = Rig::new(config());
    let file = rig.put_flac("Artist/Album/a.flac", 3);
    rig.ingest_stored("Artist/Album/a.flac");
    assert!(!file.exists());
    assert!(!rig.inbox().join("Artist").exists());
    assert!(rig.inbox().is_dir());
    assert_eq!(rig.service.tracks_count(), 1);
}

#[test]
fn ingesting_a_nested_file_keeps_a_folder_that_still_holds_something() {
    let rig = Rig::new(config());
    rig.put_flac("Artist/Album/a.flac", 3);
    let cover = rig.put("Artist/Album/cover.jpg", b"jpg");
    rig.ingest_stored("Artist/Album/a.flac");
    assert!(cover.exists());
}

#[test]
fn a_nested_duplicate_is_removed_with_its_emptied_folder() {
    let rig = Rig::new(config());
    rig.put_flac("a.flac", 3);
    rig.ingest_stored("a.flac");
    let dup = rig.put_flac("Album/same.flac", 3);
    rig.ingest_stored("Album/same.flac");
    assert!(!dup.exists());
    assert!(!rig.inbox().join("Album").exists());
    assert_eq!(rig.service.tracks_count(), 1);
}

#[test]
fn files_of_the_same_name_in_different_folders_are_both_ingested() {
    let rig = Rig::new(config());
    rig.put_flac("Album A/01 Track.flac", 3);
    rig.put_flac("Album B/01 Track.flac", 5);
    assert_eq!(
        rig.listed(),
        ["Album A/01 Track.flac", "Album B/01 Track.flac"]
    );
    let items = rig.service.ingest_all();
    assert_eq!(items.len(), 2);
    for item in &items {
        assert!(
            matches!(item.result, IngestResult::Pending { .. }),
            "{item:?}"
        );
    }
    for item in &items {
        wait_for("the outcome to be recorded", || {
            done_hash(&rig, item.path.as_str()).is_some()
        });
    }
    assert_eq!(rig.service.tracks_count(), 2);
    assert_eq!(rig.listed(), Vec::<String>::new());
    assert!(rig.inbox().is_dir());
    assert_eq!(
        std::fs::read_dir(rig.inbox()).unwrap().count(),
        0,
        "the emptied folders are gone"
    );
}

#[test]
fn ingesting_a_symlink_is_refused_and_leaves_its_target() {
    let rig = Rig::new(config());
    let outside = rig.music.path().join("outside.mp3");
    std::fs::write(&outside, b"mp3").unwrap();
    std::fs::create_dir_all(rig.inbox()).unwrap();
    let link = rig.inbox().join("link.mp3");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let message = refusal(rig.ingest("link.mp3"));
    assert!(message.contains("regular file"), "{message}");
    assert!(link.symlink_metadata().is_ok(), "the link is left in place");
    assert!(outside.exists());
    assert_eq!(rig.service.tracks_count(), 0);
}

#[test]
fn a_nested_aiff_the_encoder_refuses_is_stored_and_its_folder_goes() {
    let rig = Rig::new(config());
    let bytes = AiffBuilder::new().frames(3_003).aifc(Codec::Fl32).build();
    let source = rig.put("Album/x.aiff", &bytes);
    let end = rig
        .service
        .convert_job(&Job::new(source.clone(), Some(client()), Vec::new()));
    assert!(matches!(end, JobEnd::Stored { .. }), "{end:?}");
    assert!(!source.exists());
    assert!(!rig.inbox().join("Album").exists());
    assert!(rig.inbox().is_dir());
}

#[test]
fn the_walk_stops_at_a_depth_cap() {
    let rig = Rig::new(config());
    let nest = |depth: usize| {
        let mut name = String::new();
        for i in 0..depth {
            name.push_str(&format!("d{i}/"));
        }
        name.push_str("deep.flac");
        name
    };
    let at_cap = nest(16);
    let too_deep = nest(17);
    rig.put(&at_cap, b"flac");
    rig.put(&too_deep, b"flac");
    assert_eq!(rig.listed(), [at_cap]);
}

#[test]
fn a_nested_aiff_is_converted_and_its_folders_go() {
    let rig = Rig::new(config());
    let source = rig.put("Artist/Album/a.aiff", &tagged_aiff());
    assert!(matches!(
        rig.ingest("Artist/Album/a.aiff"),
        IngestResult::Pending { .. }
    ));
    // The status names the file by its relative path while it waits or is done.
    wait_for("the conversion to be done", || {
        done_hash(&rig, "Artist/Album/a.aiff").is_some()
    });
    wait_for("the folders to go", || !rig.inbox().join("Artist").exists());
    assert!(!source.exists());
    assert!(rig.inbox().is_dir());
    assert_eq!(rig.service.tracks_count(), 1);
}

// --- every format is stored in the background (#241) -------------------------------

/// A config whose worker stops in front of each store: it says so on `reached` and goes on
/// when `go` is sent. No clock: the test decides when the store may finish.
fn gated_store() -> (
    ConversionConfig,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let (reached_tx, reached_rx) = std::sync::mpsc::channel::<()>();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
    let reached_tx = std::sync::Mutex::new(reached_tx);
    let go_rx = std::sync::Mutex::new(go_rx);
    let mut config = config();
    config.before_store = Some(Box::new(move |_| {
        reached_tx.lock().unwrap().send(()).unwrap();
        go_rx.lock().unwrap().recv().unwrap();
    }));
    (config, reached_rx, go_tx)
}

#[test]
fn a_flac_is_accepted_at_once_and_its_outcome_appears_in_the_listing_when_the_store_ends() {
    let (config, reached, go) = gated_store();
    let rig = Rig::new(config);
    let file = rig.put_flac("long recording.flac", 3);

    // The request answers while the store has not even begun.
    assert!(matches!(
        rig.ingest("long recording.flac"),
        IngestResult::Pending { .. }
    ));
    reached.recv().unwrap();
    assert!(
        file.exists(),
        "the file stays in the inbox until it is stored"
    );
    assert_eq!(rig.service.tracks_count(), 0);
    assert_eq!(
        rig.conversions(),
        vec![(
            "long recording.flac".to_string(),
            ConversionState::Converting
        )]
    );

    go.send(()).unwrap();
    wait_for("the outcome to be recorded", || {
        done_hash(&rig, "long recording.flac").is_some()
    });
    assert!(!file.exists());
    assert_eq!(rig.service.tracks_count(), 1);
    assert_eq!(
        done_hash(&rig, "long recording.flac"),
        Some(only_track(&rig.service).content_hash)
    );
}

#[test]
fn a_flac_that_cannot_be_stored_fails_in_the_listing_with_its_reason() {
    let rig = Rig::new(config());
    let file = rig.put("broken.flac", b"this is not audio");

    assert!(matches!(
        rig.ingest("broken.flac"),
        IngestResult::Pending { .. }
    ));
    wait_for("the job to fail", || {
        matches!(
            rig.conversions().as_slice(),
            [(_, ConversionState::Failed { .. })]
        )
    });
    match rig.conversions().as_slice() {
        [(name, ConversionState::Failed { message })] => {
            assert_eq!(name, "broken.flac");
            // The file's own fault, in the library's words: not the machine's.
            assert!(message.starts_with("Ingest error: "), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert!(file.exists(), "it stays in the inbox");
    assert_eq!(rig.service.tracks_count(), 0);
}

/// A file that is not audio is the file's fault: the job ends `Failed` at once, never
/// `Retry` (which would show as retrying, attempt 1, and wait for the machine to mend).
#[test]
fn a_file_that_is_not_audio_ends_its_job_failed_and_never_retries() {
    let rig = Rig::new(config());
    let file = rig.put("broken.flac", b"this is not audio");
    let end = rig
        .service
        .convert_job(&Job::new(file.clone(), Some(client()), Vec::new()));
    match end {
        JobEnd::Failed(message) => assert!(message.starts_with("Ingest error: "), "{message}"),
        other => panic!("{other:?}"),
    }
    assert!(file.exists());
}

/// The request does not hash or dedup (that is a whole-file read, and the request runs on
/// the one IPC thread): a file the library has already is answered `Pending` like any
/// other, and the worker ends it as `Done`, `already_in_library`, with the inbox copy gone.
#[test]
fn a_duplicate_is_accepted_like_any_file_and_ends_done_as_already_in_the_library() {
    let rig = Rig::new(config());
    rig.put_flac("a.flac", 3);
    rig.ingest_stored("a.flac");
    let copy = rig.put_flac("copy.flac", 3);

    assert!(matches!(
        rig.ingest("copy.flac"),
        IngestResult::Pending { .. }
    ));
    wait_for("the outcome to be recorded", || {
        done_hash(&rig, "copy.flac").is_some()
    });

    assert!(!copy.exists());
    assert_eq!(rig.service.tracks_count(), 1);
    let known = rig
        .service
        .conversion_status()
        .into_iter()
        .find_map(|c| match c.state {
            ConversionState::Done {
                already_in_library, ..
            } if c.path.as_str() == "copy.flac" => Some(already_in_library),
            _ => None,
        });
    assert_eq!(known, Some(true));
}

/// A request whose job cannot be recorded for a restart (the sidecar cannot be written) is
/// refused, so nothing accepted is lost by a restart.
#[test]
fn an_ingest_whose_sidecar_cannot_be_kept_is_refused_not_queued() {
    let rig = Rig::new(config());
    rig.put_flac("a.flac", 3);
    // `staging/jobs` is a file, so no sidecar can be made in it
    std::fs::create_dir_all(rig.staging()).unwrap();
    std::fs::write(rig.staging().join("jobs"), b"in the way").unwrap();

    let message = refusal(rig.ingest("a.flac"));

    assert!(message.contains("Cannot record"), "{message}");
    assert_eq!(rig.conversions(), Vec::new());
    assert!(!rig.service.conversions.holds(&rig.inbox().join("a.flac")));
}

#[test]
fn what_is_refused_up_front_is_still_answered_at_once_with_its_reason() {
    let (config, _reached, _go) = gated_store();
    let rig = Rig::new(config);
    rig.put("notes.txt", b"words");
    let message = refusal(rig.ingest("notes.txt"));
    assert!(!message.is_empty());
    assert_eq!(rig.conversions(), Vec::new());
}

// --- startup ---------------------------------------------------------------------

#[test]
fn the_startup_sweep_removes_leftovers_and_never_promotes_them() {
    let music = tempfile::tempdir().unwrap();
    let staging = music.path().join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    let hex = "ab".repeat(32);
    let leftovers = [
        format!("{hex}.1-0.encoding.flac"),
        format!("{hex}.1-0.rebuilt.aiff"),
        format!("{hex}.flac"),
    ];
    for name in &leftovers {
        // A verified-looking FLAC is still not promoted: its facts were never written.
        std::fs::write(staging.join(name), super::tests::FIXTURE_S16_L8).unwrap();
    }
    std::fs::write(staging.join("notes.txt"), b"not ours").unwrap();
    std::fs::write(staging.join("abc.flac"), b"not a hash name").unwrap();

    let (_acid, addrs) = new_acid();
    let service = service_over(music.path(), &addrs, config());

    let mut left: Vec<String> = std::fs::read_dir(&staging)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["abc.flac", "notes.txt"]);
    assert_eq!(service.tracks_count(), 0);
    assert!(!music.path().join("blobs").exists(), "nothing was imported");
}

/// One rule for every format: a file the library was asked to ingest (it has a sidecar)
/// resumes after a restart; a file that only sits in the inbox does not, AIFF or not.
#[test]
fn files_asked_to_ingest_resume_after_a_restart_and_the_rest_are_left_alone() {
    let music = tempfile::tempdir().unwrap();
    let inbox = music.path().join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let asked_aiff = inbox.join("asked.aiff");
    std::fs::write(&asked_aiff, tagged_aiff()).unwrap();
    let asked_flac = inbox.join("asked.flac");
    super::tests::write_test_flac(&asked_flac, 3);
    let idle_aiff = inbox.join("idle.aiff");
    std::fs::write(&idle_aiff, AiffBuilder::new().frames(2_000).build()).unwrap();
    std::fs::write(inbox.join("song.mp3"), b"not touched by the worker").unwrap();
    // The sidecars a request leaves (`JobContext`), written by hand.
    let jobs = music.path().join("staging/jobs");
    std::fs::create_dir_all(&jobs).unwrap();
    for (n, file) in [&asked_aiff, &asked_flac].into_iter().enumerate() {
        let context = serde_json::json!({"path": file, "writer": null, "facts": []});
        std::fs::write(jobs.join(format!("{n}.json")), context.to_string()).unwrap();
    }

    let (_acid, addrs) = new_acid();
    let service = service_over(music.path(), &addrs, config());
    wait_for("both sources to be removed", || {
        !asked_aiff.exists() && !asked_flac.exists()
    });
    wait_for("both to be tracks", || service.tracks_count() == 2);
    assert!(idle_aiff.exists(), "an AIFF nobody asked for is left");
    assert!(inbox.join("song.mp3").exists());
}

// --- the phase log and the budget of an ingest (#289) ----------------------------

/// A `flac` that writes down its arguments, one line per run, then is the real `flac`.
fn recording_flac(dir: &Path) -> (PathBuf, PathBuf) {
    let log = dir.join("argv.log");
    let script = lossless_encoder::testing::script(
        dir,
        &format!("echo \"$*\" >> '{}'\nexec flac \"$@\"", log.display()),
    );
    (script, log)
}

/// A rig whose library hears `verdict` from playback and whose `flac` writes down its arguments
/// (the path), with what the worker noted (the notes, in order).
struct Heard {
    rig: Rig,
    argv: PathBuf,
    notes: Arc<Mutex<Vec<WorkerNote>>>,
    _tools: tempfile::TempDir,
}

impl Heard {
    fn new(verdict: Verdict) -> Heard {
        use super::identity_lane::test_support::{FixedVerdict, VirtualClock};
        let tools = tempfile::tempdir().unwrap();
        let (flac, argv) = recording_flac(tools.path());
        let lane = IdentityLaneConfig::fake(
            Arc::new(FixedVerdict::new(verdict)),
            Arc::new(VirtualClock::default()),
        );
        let notes = Arc::new(Mutex::new(Vec::new()));
        let mut config = config().with_encoder(Encoder::with_flac_binary(flac));
        let heard = Arc::clone(&notes);
        config.notes = Some(Box::new(move |note: &WorkerNote| {
            heard.lock().unwrap().push(note.clone())
        }));
        Heard {
            rig: Rig::with_lane(config, lane),
            argv,
            notes,
            _tools: tools,
        }
    }

    /// Run `job` on this thread, as the worker does, and answer what it noted.
    fn run(&self, job: Job) -> Vec<WorkerNote> {
        self.rig.service.run_conversion_job(job);
        self.notes.lock().unwrap().clone()
    }

    fn job(&self, name: &str) -> Job {
        Job::new(self.rig.inbox().join(name), Some(client()), Vec::new())
    }

    /// The arguments of each `flac` encode (not the rebuilds); none when `flac` never ran.
    fn encodes(&self) -> Vec<String> {
        let runs = match std::fs::read_to_string(&self.argv) {
            Ok(runs) => runs,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => panic!("{e}"),
        };
        runs.lines()
            .filter(|l| l.starts_with("-8"))
            .map(str::to_owned)
            .collect()
    }
}

/// The phases of an `Encoded` note, by name.
fn phase_names(phases: &[(lossless_encoder::Phase, Duration)]) -> Vec<&'static str> {
    phases.iter().map(|(p, _)| p.name()).collect()
}

#[test]
fn the_worker_notes_when_a_job_starts_with_its_queue_wait_then_each_phase_of_its_encode() {
    let heard = Heard::new(Verdict::Idle);
    let source = heard.rig.put("a.aiff", &tagged_aiff());
    let queued_at = Instant::now() - Duration::from_secs(5);

    let notes = heard.run(heard.job("a.aiff").queued_at(queued_at));

    let [WorkerNote::JobStarted {
        file,
        queued,
        attempt,
    }, WorkerNote::Encoded {
        file: encoded_file,
        outcome,
        phases,
        ..
    }] = notes.as_slice()
    else {
        panic!("a start, then an encode: {notes:?}");
    };
    assert_eq!(file, &source);
    assert!(*queued >= Duration::from_secs(5), "{queued:?}");
    assert_eq!(*attempt, 1);
    assert_eq!(encoded_file, &source);
    assert_eq!(*outcome, EncodeOutcome::Verified);
    assert_eq!(
        phase_names(phases),
        lossless_encoder::Phase::ALL
            .iter()
            .map(|p| p.name())
            .collect::<Vec<_>>()
    );
    // It ran to the end: the job is stored.
    assert!(done_hash(&heard.rig, "a.aiff").is_some());
}

#[test]
fn a_refused_encode_notes_the_phases_it_got_to_and_no_budget() {
    let heard = Heard::new(Verdict::Idle);
    // Float audio: refused when its header is read, before the encoder asks for a budget.
    heard.rig.put(
        "f.aiff",
        &AiffBuilder::new().frames(2_000).aifc(Codec::Fl32).build(),
    );
    let notes = heard.run(heard.job("f.aiff"));
    let Some(WorkerNote::Encoded {
        outcome,
        encode_budget,
        encode_budget_took,
        checks_budget,
        checks_budget_took,
        phases,
        ..
    }) = notes.last()
    else {
        panic!("{notes:?}");
    };
    assert_eq!(*outcome, EncodeOutcome::Refused);
    assert_eq!(phase_names(phases), ["read_source"]);
    assert_eq!((*encode_budget, *checks_budget), (None, None));
    assert_eq!((*encode_budget_took, *checks_budget_took), (None, None));
    assert_eq!(heard.encodes(), Vec::<String>::new());
}

fn full(threads: usize) -> CpuBudget {
    CpuBudget::Full {
        threads: std::num::NonZeroUsize::new(threads).unwrap(),
    }
}

/// Every core but one, at least one: what an idle node gives an encode.
fn all_but_one_core() -> usize {
    std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .saturating_sub(1)
        .max(1)
}

#[rstest::rstest]
#[case::idle(Verdict::Idle, full(all_but_one_core()))]
#[case::playing(Verdict::Playing, full(all_but_one_core().min(2)))]
#[case::unreachable(Verdict::Unreachable, CpuBudget::Quiet)]
fn the_encode_and_the_checks_take_the_budget_of_the_playback_verdict(
    #[case] verdict: Verdict,
    #[case] budget: CpuBudget,
) {
    let heard = Heard::new(verdict);
    heard.rig.put("a.aiff", &tagged_aiff());
    let notes = heard.run(heard.job("a.aiff"));

    // What `flac` was run with.
    let encodes = heard.encodes();
    assert_eq!(encodes.len(), 1, "one encode: {encodes:?}");
    let threads = format!("-8 -j{} ", budget.threads());
    assert!(encodes[0].starts_with(&threads), "{threads}: {encodes:?}");
    // What the encoder was told at both points: the checks run in parallel when full.
    let Some(WorkerNote::Encoded {
        outcome,
        encode_budget,
        encode_budget_took,
        checks_budget,
        checks_budget_took,
        ..
    }) = notes.last()
    else {
        panic!("{notes:?}");
    };
    assert_eq!(*outcome, EncodeOutcome::Verified);
    assert_eq!(
        (*encode_budget, *checks_budget),
        (Some(budget), Some(budget))
    );
    // Both asks were timed (a fixed verdict answers at once; the encoder's tests time a slow one).
    assert!(
        encode_budget_took.is_some() && checks_budget_took.is_some(),
        "{notes:?}"
    );
}

// --- lossless storage is the node's choice (ADR-074) ------------------------------

fn tagged_wav() -> Vec<u8> {
    WavBuilder::new()
        .frames(20_000)
        .trailing_chunk(b"ID3 ", id3::full_tag(Id3Version::V24))
        .build()
}

/// The node's ingest settings, as a client reads them (`GetIngestSettings`).
fn ingest_settings(service: &LibraryService) -> IngestSettings {
    match service.handle_request(LibraryRequest::GetIngestSettings) {
        LibraryResponse::IngestSettings(settings) => settings,
        other => panic!("{other:?}"),
    }
}

fn storing(lossless_storage: LosslessStorage) -> IngestSettings {
    IngestSettings { lossless_storage }
}

fn track_of(service: &LibraryService, hash: &ContentHash) -> IndexedTrackInfo {
    service
        .tracks
        .lock()
        .unwrap()
        .iter()
        .find(|t| &t.content_hash == hash)
        .cloned()
        .expect("the track of the job")
}

#[rstest::rstest]
#[case::aiff("a.aiff", tagged_aiff(), MusicFormat::Aiff, "aiff")]
#[case::wav("a.wav", tagged_wav(), MusicFormat::Wav, "wav")]
fn as_uploaded_a_lossless_file_is_stored_as_it_is_with_its_identity_and_tags_and_no_encode(
    #[case] name: &str,
    #[case] bytes: Vec<u8>,
    #[case] format: MusicFormat,
    #[case] extension: &str,
) {
    let heard = Heard::new(Verdict::Idle);
    heard.rig.store_lossless(LosslessStorage::AsUploaded);
    let source = heard.rig.put(name, &bytes);

    let notes = heard.run(heard.job(name));

    // The new path ran: `flac` never started, and the worker says it stored the file as uploaded.
    assert_eq!(heard.encodes(), Vec::<String>::new());
    match notes.as_slice() {
        [WorkerNote::JobStarted { .. }, WorkerNote::StoredAsUploaded {
            file,
            format: noted,
            ..
        }] => {
            assert_eq!(file, &source);
            assert_eq!(noted.extension(), extension);
        }
        other => panic!("a start, then stored as uploaded: {other:?}"),
    }

    // The blob is the upload, byte for byte, and the inbox copy is gone.
    assert!(!source.exists());
    let track = only_track(&heard.rig.service);
    assert_eq!(track.blob_path.extension().unwrap(), extension);
    assert_eq!(
        std::fs::read(heard.rig.music.path().join(&track.blob_path)).unwrap(),
        bytes
    );
    assert_eq!(track.content_hash, hash_of(&bytes));
    assert_eq!(
        done_hash(&heard.rig, name),
        Some(track.content_hash.clone())
    );
    assert_eq!(
        facts_of(&track, |v| matches!(v, MusicValue::Format(_)))
            .map(|(v, _)| v.clone())
            .collect::<Vec<_>>(),
        vec![MusicValue::Format(format)]
    );
    // Its tags and its AudioHash, and no EncodedFrom: nothing was encoded from it.
    let (title, _) = facts_of(&track, |v| matches!(v, MusicValue::Title(_)))
        .next()
        .expect("a Title from the tags");
    assert!(
        matches!(title, MusicValue::Title(t) if t.as_str() == id3_title()),
        "{title:?}"
    );
    assert_eq!(
        facts_of(&track, |v| matches!(v, MusicValue::AudioHash(_))).count(),
        1
    );
    assert_eq!(
        facts_of(&track, |v| matches!(v, MusicValue::EncodedFrom(_))).count(),
        0
    );
    assert_eq!(
        facts_of(&track, |v| matches!(v, MusicValue::PcmHash(_))).count(),
        0,
        "no encode computed it"
    );

    // Its identity item is queued, and it computes the PcmHash the encode would have.
    let mut items = 0;
    let mut acid = None;
    heard.rig.service.identity_lane.work_until_idle(
        |item| {
            items += 1;
            heard.rig.service.work_item(item, &mut acid);
        },
        |_| {},
    );
    assert_eq!(items, 1);
    let copy = heard.rig.music.path().join(format!("copy.{extension}"));
    std::fs::write(&copy, &bytes).unwrap();
    assert_eq!(
        facts_of(&only_track(&heard.rig.service), |v| matches!(
            v,
            MusicValue::PcmHash(_)
        ))
        .map(|(v, _)| v.clone())
        .collect::<Vec<_>>(),
        vec![MusicValue::PcmHash(audio_hash::pcm_hash(&copy).unwrap())]
    );
}

/// A node that never chose stores lossless files as uploaded (Joakim, Ludwig 1479).
#[test]
fn a_node_without_a_settings_file_stores_an_aiff_as_uploaded() {
    let rig = Rig::unset(config(), IdentityLaneConfig::for_tests());
    assert_eq!(
        ingest_settings(&rig.service),
        storing(LosslessStorage::AsUploaded)
    );
    let bytes = tagged_aiff();
    rig.put("a.aiff", &bytes);

    rig.ingest_stored("a.aiff");

    let track = only_track(&rig.service);
    assert_eq!(track.blob_path.extension().unwrap(), "aiff");
    assert_eq!(track.content_hash, hash_of(&bytes));
    assert!(
        !rig.metadata.path().join("settings").exists(),
        "reading the default writes nothing"
    );
}

#[test]
fn the_setting_round_trips_through_the_library_and_a_restart() {
    let rig = Rig::unset(config(), IdentityLaneConfig::for_tests());
    rig.store_lossless(LosslessStorage::Flac);
    assert_eq!(
        ingest_settings(&rig.service),
        storing(LosslessStorage::Flac)
    );
    assert!(rig.metadata.path().join("settings/ingest.json").is_file());

    let restarted = rig.restart(config());
    assert_eq!(ingest_settings(&restarted), storing(LosslessStorage::Flac));

    rig.store_lossless(LosslessStorage::AsUploaded);
    assert_eq!(
        ingest_settings(&restarted),
        storing(LosslessStorage::AsUploaded)
    );
}

/// The worker reads the setting when a job starts: a change while a job is in hand is the
/// next job's.
#[test]
fn a_change_of_the_setting_reaches_only_the_jobs_not_yet_started() {
    let (config, reached, go) = gated_store();
    let rig = Rig::unset(config, IdentityLaneConfig::for_tests());
    let first = AiffBuilder::new()
        .frames(20_000)
        .id3(id3::full_tag(Id3Version::V24))
        .build();
    let second = AiffBuilder::new()
        .frames(20_001)
        .id3(id3::full_tag(Id3Version::V24))
        .build();
    rig.put("first.aiff", &first);
    rig.put("second.aiff", &second);
    assert!(matches!(
        rig.ingest("first.aiff"),
        IngestResult::Pending { .. }
    ));
    assert!(matches!(
        rig.ingest("second.aiff"),
        IngestResult::Pending { .. }
    ));

    // The first job is in hand: it started while the node said "as uploaded".
    reached.recv().unwrap();
    rig.store_lossless(LosslessStorage::Flac);
    go.send(()).unwrap();
    reached.recv().unwrap();
    go.send(()).unwrap();
    wait_for("both outcomes", || {
        done_hash(&rig, "first.aiff").is_some() && done_hash(&rig, "second.aiff").is_some()
    });

    let first_track = track_of(&rig.service, &done_hash(&rig, "first.aiff").unwrap());
    assert_eq!(first_track.blob_path.extension().unwrap(), "aiff");
    assert_eq!(first_track.content_hash, hash_of(&first));
    let second_track = track_of(&rig.service, &done_hash(&rig, "second.aiff").unwrap());
    assert_eq!(second_track.blob_path.extension().unwrap(), "flac");
    assert_eq!(
        facts_of(&second_track, |v| matches!(v, MusicValue::EncodedFrom(_)))
            .map(|(v, _)| v.clone())
            .collect::<Vec<_>>(),
        vec![MusicValue::EncodedFrom(hash_of(&second))]
    );
}

/// A settings file that does not parse is never taken as the default: the library says so, and
/// a lossless job waits for it (the file stays in the inbox) and notes why; a job that needs no
/// setting runs, and notes no settings error it does not have.
#[test]
fn a_broken_settings_file_is_reported_and_holds_only_the_lossless_jobs() {
    let heard = Heard::new(Verdict::Idle);
    let rig = &heard.rig;
    let settings = rig.metadata.path().join("settings");
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::write(settings.join("ingest.json"), "not json").unwrap();

    match rig
        .service
        .handle_request(LibraryRequest::GetIngestSettings)
    {
        LibraryResponse::Error(ProtocolError::Internal { message }) => {
            assert!(message.contains("ingest settings"), "{message}")
        }
        other => panic!("{other:?}"),
    }

    let unreadable = |notes: &[WorkerNote]| {
        notes
            .iter()
            .filter_map(|n| match n {
                WorkerNote::SettingsUnreadable { file, error } => {
                    Some((file.clone(), error.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    // A FLAC needs no setting: stored, and nothing noted about the settings.
    rig.put_flac("b.flac", 4);
    let notes = heard.run(heard.job("b.flac"));
    assert_eq!(unreadable(&notes), Vec::new());
    assert!(done_hash(rig, "b.flac").is_some());
    assert_eq!(rig.service.tracks_count(), 1);

    // An AIFF does: it waits, says why, and is still in the inbox.
    let source = rig.put("a.aiff", &tagged_aiff());
    match rig
        .service
        .convert_job(&Job::new(source.clone(), Some(client()), Vec::new()))
    {
        JobEnd::Retry(error) => assert!(error.contains("ingest settings"), "{error}"),
        other => panic!("{other:?}"),
    }
    let noted = unreadable(&heard.notes.lock().unwrap());
    assert_eq!(noted.len(), 1, "{noted:?}");
    assert_eq!(noted[0].0, source);
    assert!(noted[0].1.contains("ingest settings"), "{noted:?}");
    assert!(source.exists());
    assert_eq!(rig.service.tracks_count(), 1);
    assert_eq!(heard.encodes(), Vec::<String>::new());
}
