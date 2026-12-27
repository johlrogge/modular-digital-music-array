//! The encoder against generated AIFF files (`audio-fixtures`) and the real
//! `flac` binary. These tests need `flac` 1.5 or newer on PATH (the devenv
//! shell and CI provide it); they fail, not skip, when it is missing.

use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use audio_fixtures::testkit::id3::{self, Id3Version};
use audio_fixtures::testkit::{
    bext_payload, comt_payload, inst_payload, list_info_payload, mark_payload, AiffBuilder, Codec,
    WavBuilder, WavFormat,
};
use library_ingestion::compute_hash;
use library_ingestion::fact_generator::tag_facts;
use lofty::{Accessor, ItemKey, Probe, Tag, TagExt, TaggedFileExt};
use music_facts::{FactSource, MusicValue};
use pretty_assertions::assert_eq;
use rstest::rstest;
use storage_primitives::ByteSize;
use tempfile::TempDir;

use crate::{
    BudgetPoint, CpuBudget, EncodeError, EncodeObserver, Encoder, EnvironmentError, Phase, Refusal,
    RefusalReason, Verified,
};

const QUIET: CpuBudget = CpuBudget::Quiet;
const FULL3: CpuBudget = CpuBudget::Full {
    threads: NonZeroUsize::new(3).unwrap(),
};

fn budgets() -> [CpuBudget; 2] {
    [QUIET, FULL3]
}

/// An encoder whose budget is always `budget`.
fn with_budget(budget: CpuBudget) -> Encoder {
    Encoder::new().with_budget(move || budget)
}

/// An observer that runs `fault` with the staged FLAC at the end of each phase that has one, to
/// damage the file and see the checks catch it. It also writes down the phases, as [`Recorder`]
/// does.
struct Fault<F>(F, Recorder);

impl<F: Fn(Phase, &Path)> Fault<F> {
    fn new(fault: F) -> Self {
        Fault(fault, Recorder::default())
    }
}

impl<F: Fn(Phase, &Path) + Sync> EncodeObserver for Fault<F> {
    fn started(&self, phase: Phase) {
        self.1.started(phase);
    }

    fn finished(&self, phase: Phase, staged_flac: Option<&Path>) {
        self.1.finished(phase, staged_flac);
        if let Some(flac) = staged_flac {
            (self.0)(phase, flac);
        }
    }
}

fn refusal_of(e: EncodeError) -> Refusal {
    match e {
        EncodeError::Refused(r) => r,
        other => panic!("expected a refusal, got {other}"),
    }
}

fn environment_of(e: EncodeError) -> EnvironmentError {
    match e {
        EncodeError::Environment(e) => e,
        other => panic!("expected an environment error, got {other}"),
    }
}

/// A source file and an empty staging directory.
struct Run {
    _src_dir: TempDir,
    staging_dir: TempDir,
    src: PathBuf,
    bytes: Vec<u8>,
}

impl Run {
    fn new(builder: &AiffBuilder) -> Run {
        Self::with_bytes(builder.build())
    }

    fn with_bytes(bytes: Vec<u8>) -> Run {
        Self::with_bytes_named(bytes, "track.aiff")
    }

    fn wav(bytes: Vec<u8>) -> Run {
        Self::with_bytes_named(bytes, "track.wav")
    }

    fn with_bytes_named(bytes: Vec<u8>, name: &str) -> Run {
        let src_dir = TempDir::new().unwrap();
        let src = src_dir.path().join(name);
        fs::write(&src, &bytes).unwrap();
        Run {
            _src_dir: src_dir,
            staging_dir: TempDir::new().unwrap(),
            src,
            bytes,
        }
    }

    fn staging(&self) -> &Path {
        self.staging_dir.path()
    }

    fn encode(&self) -> Result<Verified, EncodeError> {
        crate::encode_aiff_to_flac(&self.src, self.staging())
    }

    fn encode_any(&self) -> Result<Verified, EncodeError> {
        crate::encode_to_flac(&self.src, self.staging())
    }

    fn encode_with(&self, encoder: &Encoder) -> Result<Verified, EncodeError> {
        encoder.encode(&self.src, self.staging())
    }

    fn encode_observed(&self, observer: &dyn EncodeObserver) -> Result<Verified, EncodeError> {
        Encoder::new().encode_observed(&self.src, self.staging(), observer)
    }

    /// The refusal of an encode that must be refused (not an environment error).
    fn refusal(&self) -> Refusal {
        refusal_of(self.encode().expect_err("a refusal"))
    }

    /// The refusal of an observed encode by an encoder that is given `budget`.
    fn refusal_observed_with(&self, budget: CpuBudget, observer: &dyn EncodeObserver) -> Refusal {
        let error = with_budget(budget)
            .encode_observed(&self.src, self.staging(), observer)
            .expect_err("a refusal");
        refusal_of(error)
    }

    fn refusal_with(&self, encoder: &Encoder) -> Refusal {
        refusal_of(self.encode_with(encoder).expect_err("a refusal"))
    }

    fn staged_files(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.staging())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn assert_staging_empty(&self) {
        assert_eq!(self.staged_files(), Vec::<String>::new());
    }
}

fn tagged(version: Id3Version) -> AiffBuilder {
    AiffBuilder::new()
        .frames(20_000)
        .id3(id3::full_tag(version))
}

/// `flac -d --keep-foreign-metadata`, run here independently of the encoder.
fn rebuild(flac: &Path) -> Vec<u8> {
    rebuild_as(flac, "aiff")
}

fn rebuild_as(flac: &Path, extension: &str) -> Vec<u8> {
    let dir = TempDir::new().unwrap();
    let out = dir.path().join(format!("out.{extension}"));
    let status = Command::new("flac")
        .args(["-d", "-s", "--keep-foreign-metadata", "-o"])
        .arg(&out)
        .arg(flac)
        .status()
        .expect("flac runs");
    assert!(status.success());
    fs::read(out).unwrap()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn position(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("needle is in the file")
}

fn refused(builder: &AiffBuilder, reason: RefusalReason) -> Refusal {
    let run = Run::new(builder);
    let refusal = run.refusal();
    assert_eq!(refusal.reason, reason, "{refusal}");
    run.assert_staging_empty();
    refusal
}

fn edit_tag(path: &Path, edit: impl FnOnce(&mut Tag)) {
    let mut file = Probe::open(path).unwrap().read().unwrap();
    let tag = file.primary_tag_mut().expect("a tag");
    edit(tag);
    tag.save_to_path(path).unwrap();
}

fn assert_verified(run: &Run, v: &Verified) {
    assert_eq!(v.pcm_hash, audio_hash::pcm_hash(&run.src).unwrap());
    assert_eq!(v.pcm_hash, audio_hash::pcm_hash(&v.flac_path).unwrap());
    assert_eq!(v.source_content_hash, compute_hash(&run.src).unwrap());
    assert_eq!(v.flac_content_hash, compute_hash(&v.flac_path).unwrap());
    assert_eq!(v.source_bytes, run.bytes.len() as u64);
    assert_eq!(v.flac_bytes, fs::metadata(&v.flac_path).unwrap().len());
    let hex = v.source_content_hash.hex();
    assert_eq!(v.flac_path, run.staging().join(format!("{hex}.flac")));
    assert!(v.flac_path.is_absolute());
    // The tag facts are those of the FLAC, bar the vendor's EncoderSoftware.
    let mut from_flac: Vec<MusicValue> = tag_facts(&v.flac_path, &FactSource::new("t", "t", "T"))
        .unwrap()
        .into_iter()
        .map(|(value, _)| value)
        .filter(|value| {
            !matches!(value, MusicValue::EncoderSoftware(_)) || v.tag_facts.contains(value)
        })
        .collect();
    for fact in &v.tag_facts {
        let at = from_flac.iter().position(|f| f == fact);
        assert!(at.is_some(), "{fact:?} is in the FLAC");
        from_flac.swap_remove(at.unwrap());
    }
    assert_eq!(from_flac, vec![]);
    // Only the verified FLAC is left in staging.
    assert_eq!(run.staged_files(), vec![format!("{hex}.flac")]);
    // The original file comes back byte for byte.
    assert!(rebuild(&v.flac_path) == run.bytes, "rebuilt AIFF differs");
}

// --- verified conversions ---

#[rstest]
#[case(16, 1, Id3Version::V23)]
#[case(16, 2, Id3Version::V23)]
#[case(24, 1, Id3Version::V23)]
#[case(24, 2, Id3Version::V23)]
#[case(16, 1, Id3Version::V24)]
#[case(16, 2, Id3Version::V24)]
#[case(24, 1, Id3Version::V24)]
#[case(24, 2, Id3Version::V24)]
fn full_tagged_files_are_verified_and_keep_serato_and_traktor_data(
    #[case] bits: u16,
    #[case] channels: u16,
    #[case] version: Id3Version,
) {
    let run = Run::new(&tagged(version).bits(bits).channels(channels));
    let v = run.encode().expect("verified");
    assert_verified(&run, &v);

    // GEOB (Serato) and PRIV (Traktor) are in the rebuilt AIFF, and in the
    // FLAC's `aiff` APPLICATION block, which holds the chunks verbatim.
    let rebuilt = rebuild(&v.flac_path);
    let flac = fs::read(&v.flac_path).unwrap();
    // (v2.3 writes the GEOB description in UTF-16, so only v2.4 has it as ASCII.)
    let mut needles = vec![id3::GEOB_DATA, id3::PRIV_DATA, id3::PRIV_OWNER.as_bytes()];
    if version == Id3Version::V24 {
        needles.push(id3::GEOB_DESCRIPTION.as_bytes());
    }
    for needle in needles {
        assert!(contains(&rebuilt, needle), "{needle:?} in the rebuilt AIFF");
        assert!(contains(&flac, needle), "{needle:?} in the FLAC");
    }
    assert!(contains(&flac, b"aiff"));
}

#[rstest]
#[case(Id3Version::V23)]
#[case(Id3Version::V24)]
fn the_flac_carries_the_tags_and_pictures_of_the_aiff(#[case] version: Id3Version) {
    let run = Run::new(&tagged(version));
    let v = run.encode().expect("verified");

    let meta = audio_metadata::extract_metadata(&v.flac_path).unwrap();
    assert_eq!(meta.title.as_deref(), Some(id3::TITLE));
    assert_eq!(meta.artist.as_deref(), Some(id3::ARTIST));
    assert_eq!(meta.album.as_deref(), Some(id3::ALBUM));
    assert_eq!(meta.genre.as_deref(), Some(id3::GENRE));
    assert_eq!(meta.track_number, Some(3));
    assert_eq!(meta.disc_number, Some(1));
    assert_eq!(meta.bpm, Some(128.0));
    assert_eq!(meta.key.as_deref(), Some(id3::KEY));
    assert_eq!(meta.comment.as_deref(), Some(id3::COMMENT));
    assert_eq!(meta.year, Some(2024));
    assert!(meta.has_picture);

    let file = Probe::open(&v.flac_path).unwrap().read().unwrap();
    let pictures = file.primary_tag().unwrap().pictures();
    let seen: Vec<_> = pictures
        .iter()
        .map(|p| {
            (
                format!("{:?}", p.pic_type()),
                p.mime_type().map(|m| m.as_str().to_string()),
                p.data().to_vec(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        vec![
            (
                "CoverFront".to_string(),
                Some("image/png".to_string()),
                id3::TINY_PNG.to_vec()
            ),
            (
                "CoverBack".to_string(),
                Some("image/jpeg".to_string()),
                id3::TINY_JPEG.to_vec()
            ),
        ]
    );
}

/// The outcome per AIFF-C codec with libFLAC 1.5.0, pinned: `twos` is rejected
/// at encode, `NONE` and `sowt` cannot be rebuilt byte for byte (check 5.3).
/// So every AIFF-C is refused and stays an AIFF blob. A libFLAC that fixes
/// this flips these to verified: then update the cases (and ADR-037).
#[rstest]
#[case(Codec::None, RefusalReason::RebuildMismatch)]
#[case(Codec::Sowt, RefusalReason::RebuildMismatch)]
#[case(Codec::Twos, RefusalReason::EncoderFailed)]
fn aiff_c_is_refused_by_libflac_1_5(#[case] codec: Codec, #[case] reason: RefusalReason) {
    let run = Run::new(
        &tagged(Id3Version::V24)
            .frames(3_000)
            .aifc(codec)
            .compression_name("not compressed"),
    );
    let refusal = run.refusal();
    assert_eq!(refusal.reason, reason, "{refusal}");
    assert!(!refusal.detail.is_empty());
    run.assert_staging_empty();
}

#[rstest]
#[case(8)]
#[case(12)]
#[case(20)]
fn depths_claxon_reads_are_verified(#[case] bits: u16) {
    let run = Run::new(&tagged(Id3Version::V24).bits(bits).noise());
    let v = run.encode().expect("verified");
    assert_verified(&run, &v);
}

#[test]
fn extra_chunks_and_odd_lengths_survive_the_rebuild() {
    let builder = AiffBuilder::new()
        .frames(5_000)
        .chunk(b"MARK", mark_payload())
        .chunk(b"INST", inst_payload())
        .chunk(b"COMT", even_comt_payload())
        .chunk(b"ANNO", b"odd")
        .chunk(b"APPL", b"MDMAsome application data")
        .trailing_chunk(b"ANNO", b"tail!")
        .id3(id3::full_tag(Id3Version::V23))
        .trailing_chunk(b"ANNO", b"x");
    let run = Run::new(&builder);
    let v = run.encode().expect("verified");
    assert_verified(&run, &v);
    let rebuilt = rebuild(&v.flac_path);
    for needle in [
        b"MARK".as_slice(),
        b"INST",
        b"COMT",
        b"fixture note",
        b"APPL",
        b"tail!",
    ] {
        assert!(
            contains(&rebuilt, needle),
            "{:?}",
            String::from_utf8_lossy(needle)
        );
    }
}

/// A `COMT` of even length: lofty 0.18 skips the pad byte of an odd one twice
/// and loses its place (see the next test).
fn even_comt_payload() -> Vec<u8> {
    let text = b"fixture note";
    let mut p = 1u16.to_be_bytes().to_vec();
    p.extend(0u32.to_be_bytes());
    p.extend(0u16.to_be_bytes());
    p.extend((text.len() as u16).to_be_bytes());
    p.extend(text);
    p
}

#[test]
fn an_odd_comt_chunk_is_refused_because_lofty_misreads_it() {
    // The tag facts cannot be read, so the conversion cannot be verified: the
    // AIFF is kept as it is. Delete this test when lofty reads it.
    let builder = AiffBuilder::new()
        .frames(500)
        .chunk(b"COMT", comt_payload())
        .id3(id3::full_tag(Id3Version::V24));
    refused(&builder, RefusalReason::UnreadableSource);
}

/// An AIFF whose ID3 tag states an encoder (`TSSE`) and a title.
fn run_with_encoder_tag(encoder: &str) -> Run {
    // A hand-built ID3v2.4 tag: TIT2 and TSSE, UTF-8.
    let frame = |id: &[u8; 4], text: &str| {
        let mut f = id.to_vec();
        f.extend(audio_fixtures::syncsafe(text.len() as u32 + 1));
        f.extend([0, 0, 3]); // flags, UTF-8
        f.extend(text.as_bytes());
        f
    };
    let frames = [frame(b"TIT2", "Has an encoder"), frame(b"TSSE", encoder)].concat();
    let mut tag = b"ID3\x04\0\0".to_vec();
    tag.extend(audio_fixtures::syncsafe(frames.len() as u32));
    tag.extend(frames);
    Run::new(&AiffBuilder::new().frames(3_000).id3(tag))
}

#[test]
fn an_id3_encoder_frame_is_kept_in_the_flac_but_is_no_encoder_software_fact() {
    // lofty reads ID3 `TSSE` as EncoderSettings, which is no tag fact, so an
    // AIFF cannot state an EncoderSoftware fact through its ID3 tag.
    let run = run_with_encoder_tag("Fixture Encoder 1.0");
    let v = run.encode().expect("verified");
    assert_verified(&run, &v);
    assert!(!v
        .tag_facts
        .iter()
        .any(|f| matches!(f, MusicValue::EncoderSoftware(_))));
    let flac = Probe::open(&v.flac_path).unwrap().read().unwrap();
    assert_eq!(
        flac.primary_tag()
            .unwrap()
            .get_string(&ItemKey::EncoderSettings),
        Some("Fixture Encoder 1.0")
    );
}

#[test]
fn a_flac_side_encoder_software_the_aiff_does_not_state_is_ignored() {
    // The exception of check 5.4: the vendor string is not a tag the AIFF states.
    let run = run_with_encoder_tag("Fixture Encoder 1.0");
    let fault = Fault::new(|phase, flac| {
        if phase == Phase::Tag {
            edit_tag(flac, |tag| {
                tag.remove_key(&ItemKey::EncoderSoftware);
                tag.insert_text(ItemKey::EncoderSoftware, "Another Encoder".to_string());
            });
        }
    });
    let v = run.encode_observed(&fault).expect("verified");
    let flac = tag_facts(&v.flac_path, &FactSource::new("t", "t", "T")).unwrap();
    assert!(
        flac.iter()
            .any(|(value, _)| *value == MusicValue::EncoderSoftware("Another Encoder".into())),
        "the hook put the vendor in"
    );
}

#[rstest]
#[case(1)]
#[case(12)]
#[case(20)]
#[case(32)]
fn raw_input_of_other_than_whole_bytes_up_to_24_bits_is_refused_before_flac_runs(#[case] bits: u8) {
    // No flac at this path: only a refusal that comes first can be the answer.
    let encoder = crate::Encoder::with_flac_binary("/nonexistent/flac");
    let shape = audio_hash::PcmShape::new(2, 44_100, bits).unwrap();

    let error = encoder
        .start_raw(shape, Path::new("/nonexistent/out.flac"))
        .unwrap_err();

    match error {
        crate::EncodeError::Refused(refusal) => {
            assert_eq!(refusal.reason, crate::RefusalReason::UnsupportedDepth)
        }
        other => panic!("{other}"),
    }
}

#[test]
fn the_flacs_own_vendor_string_is_not_a_tag_the_aiff_states() {
    // No encoder in the AIFF: the FLAC's libFLAC vendor must not count.
    let run = Run::new(&tagged(Id3Version::V24));
    let v = run.encode().expect("verified");
    assert!(!v
        .tag_facts
        .iter()
        .any(|f| matches!(f, MusicValue::EncoderSoftware(_))));
}

#[test]
fn identical_encodes_at_the_same_time_do_not_trample_each_other() {
    let run = Run::new(&AiffBuilder::new().frames(20_000).noise());
    let results: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4).map(|_| scope.spawn(|| run.encode())).collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for result in results {
        assert_verified(&run, &result.expect("verified"));
    }
}

#[test]
fn a_file_without_tags_is_verified() {
    let run = Run::new(&AiffBuilder::new().frames(3_000));
    let v = run.encode().expect("verified");
    assert_verified(&run, &v);
}

/// An AIFF whose ID3 tag has a title and the given `TBPM` text.
fn run_with_bpm(version: Id3Version, bpm: &str) -> Run {
    let frames = [
        id3::text_frame(version, b"TIT2", "Has a BPM"),
        id3::text_frame(version, b"TBPM", bpm),
    ];
    Run::new(
        &AiffBuilder::new()
            .frames(3_000)
            .id3(id3::tag(version, &frames)),
    )
}

#[rstest]
#[case("80")]
#[case("120")]
#[case("134")]
#[case("120.00")]
#[case("123.45")]
#[case("128.5")]
fn a_bpm_of_the_aiff_is_verified_and_kept_in_the_flac(
    #[values(Id3Version::V23, Id3Version::V24)] version: Id3Version,
    #[case] bpm: &str,
) {
    let run = run_with_bpm(version, bpm);
    let v = run.encode().expect("verified");
    assert_verified(&run, &v);
    assert!(
        v.tag_facts.iter().any(|f| matches!(f, MusicValue::Bpm(_))),
        "the source states a BPM"
    );
}

#[rstest]
#[case(Id3Version::V23, 0u8, b"120".to_vec())]
#[case(Id3Version::V24, 0u8, b"120".to_vec())]
#[case(Id3Version::V23, 0u8, b"120\0".to_vec())]
#[case(Id3Version::V24, 3u8, b"120\0".to_vec())]
#[case(Id3Version::V23, 0u8, b"120.00".to_vec())]
fn a_latin1_or_terminated_bpm_is_verified(
    #[case] version: Id3Version,
    #[case] encoding: u8,
    #[case] text: Vec<u8>,
) {
    let mut body = vec![encoding];
    body.extend(text);
    let frames = [
        id3::text_frame(version, b"TIT2", "Has a BPM"),
        id3::frame(version, b"TBPM", &body),
    ];
    let run = Run::new(
        &AiffBuilder::new()
            .frames(3_000)
            .id3(id3::tag(version, &frames)),
    );
    let v = run.encode().expect("verified");
    assert_verified(&run, &v);
}

#[rstest]
#[case("BPM", "120")]
#[case("BPM", "123.45")]
#[case("TBPM", "120")]
fn a_user_text_bpm_of_the_aiff_is_verified_and_kept_in_the_flac(
    #[values(Id3Version::V23, Id3Version::V24)] version: Id3Version,
    #[case] description: &str,
    #[case] bpm: &str,
) {
    let frames = [
        id3::text_frame(version, b"TIT2", "Has a BPM"),
        id3::txxx_frame(version, description, bpm),
    ];
    let run = Run::new(
        &AiffBuilder::new()
            .frames(3_000)
            .id3(id3::tag(version, &frames)),
    );
    let v = run.encode().expect("verified");
    assert_verified(&run, &v);
    assert!(v.tag_facts.iter().any(|f| matches!(f, MusicValue::Bpm(_))));
}

/// The facts `fact_generator` reads from tag fields by name (`Isrc`, `Label`,
/// `EncodedBy`) round-trip through the FLAC. Their TXXX forms are in the tag
/// vocabulary too (see `a_user_text_field_of_the_aiff_is_a_fact_and_kept_in_the_flac`).
#[rstest]
#[case(b"TSRC", "USRC17607839", "Isrc")]
#[case(b"TPUB", "Fixture Label", "Label")]
#[case(b"TENC", "Fixture Encoder", "EncodedBy")]
fn a_named_field_of_the_aiff_is_verified_and_kept_in_the_flac(
    #[values(Id3Version::V23, Id3Version::V24)] version: Id3Version,
    #[case] frame_id: &[u8; 4],
    #[case] text: &str,
    #[case] fact: &str,
) {
    let frames = [
        id3::text_frame(version, b"TIT2", "Has a field"),
        id3::text_frame(version, frame_id, text),
    ];
    let run = Run::new(
        &AiffBuilder::new()
            .frames(3_000)
            .id3(id3::tag(version, &frames)),
    );
    let v = run.encode().expect("verified");
    assert_verified(&run, &v);
    assert!(
        v.tag_facts
            .iter()
            .any(|f| format!("{f:?}").starts_with(fact)),
        "the source states {fact}"
    );
}

#[rstest]
#[case("ISRC")]
#[case("LABEL")]
#[case("ENCODEDBY")]
fn a_user_text_named_field_of_the_aiff_is_verified(
    #[values(Id3Version::V23, Id3Version::V24)] version: Id3Version,
    #[case] description: &str,
) {
    let frames = [
        id3::text_frame(version, b"TIT2", "Has a field"),
        id3::txxx_frame(version, description, "x"),
    ];
    let run = Run::new(
        &AiffBuilder::new()
            .frames(3_000)
            .id3(id3::tag(version, &frames)),
    );
    let v = run.encode().expect("verified");
    assert_verified(&run, &v);
}

/// The fields of the tag vocabulary stated as `TXXX` frames are tag facts of the
/// AIFF, and the FLAC states the same ones (check 5.4 passes): conversion writes
/// them from the table the fact reader reads.
#[rstest]
#[case("isrc", "US83Z2314590", "Isrc")]
#[case("Label", "Fixture Music", "Label")]
#[case("organization", "Fixture Music", "Label")]
#[case("label_url", "https://beatport.example/label/1", "BeatportLabelUrl")]
#[case("Track_URL", "https://beatport.example/track/1", "BeatportTrackUrl")]
#[case("fileowner", "12345", "BeatportTrackId")]
#[case("recording_date", "2023-05-05", "RecordingDate")]
#[case("comment", "Purchased at Beatport.com", "Comment")]
#[case("ENCODEDBY", "Beatport", "EncodedBy")]
fn a_user_text_field_of_the_aiff_is_a_fact_and_kept_in_the_flac(
    #[values(Id3Version::V23, Id3Version::V24)] version: Id3Version,
    #[case] description: &str,
    #[case] value: &str,
    #[case] fact: &str,
) {
    let frames = [
        id3::text_frame(version, b"TIT2", "Has a field"),
        id3::txxx_frame(version, description, value),
    ];
    let run = Run::new(
        &AiffBuilder::new()
            .frames(3_000)
            .id3(id3::tag(version, &frames)),
    );
    let v = run.encode().expect("verified");
    assert_verified(&run, &v);
    assert!(
        v.tag_facts
            .iter()
            .any(|f| format!("{f:?}").starts_with(fact)),
        "the source states {fact}: {:?}",
        v.tag_facts
    );
}

fn fact_named(v: &Verified, name: &str) -> bool {
    v.tag_facts
        .iter()
        .any(|f| format!("{f:?}").starts_with(name))
}

/// A WAV's RIFF INFO states an encoder (ffmpeg's `Lavf...`), a comment and the
/// technician: the facts are verified, and the FLAC keeps the encoder as its vendor
/// string.
#[test]
fn a_wav_with_riff_info_states_encoder_comment_and_encoded_by_and_keeps_them() {
    let mut info = b"INFO".to_vec();
    info.extend(audio_fixtures::chunk(b"ISFT", b"Lavf60.16.101\0"));
    info.extend(audio_fixtures::chunk(b"ICMT", b"A comment\0"));
    info.extend(audio_fixtures::chunk(b"ITCH", b"Beatport\0"));
    let version = Id3Version::V24;
    let frames = [id3::text_frame(version, b"TIT2", "Has info")];
    let bytes = WavBuilder::new()
        .frames(3_000)
        .chunk(b"LIST", info)
        .trailing_chunk(b"id3 ", id3::tag(version, &frames))
        .build();
    let run = Run::wav(bytes);
    let v = run.encode_any().expect("verified");
    assert_wav_verified(&run, &v);
    for name in ["EncoderSoftware", "Comment", "EncodedBy"] {
        assert!(fact_named(&v, name), "the source states {name}");
    }
    let flac = tag_facts(&v.flac_path, &FactSource::new("t", "t", "T")).unwrap();
    assert!(flac
        .iter()
        .any(|(f, _)| *f == MusicValue::EncoderSoftware("Lavf60.16.101".into())));
}

/// An AIFF whose ID3 tag has no `COMM` frame but whose `ANNO` chunk is a comment
/// (AIFF text is the file's primary tag; the ID3 fields fill what it lacks).
#[test]
fn an_aiff_comment_from_an_anno_chunk_and_a_label_from_id3_are_verified_and_kept() {
    let version = Id3Version::V24;
    let frames = [
        id3::text_frame(version, b"TIT2", "Has a comment"),
        id3::text_frame(version, b"TPUB", "Fixture Label"),
    ];
    let run = Run::new(
        &AiffBuilder::new()
            .frames(3_000)
            .chunk(b"ANNO", b"An annotation")
            .id3(id3::tag(version, &frames)),
    );
    let v = run.encode().expect("verified");
    assert_verified(&run, &v);
    assert!(fact_named(&v, "Comment"), "{:?}", v.tag_facts);
    assert!(fact_named(&v, "Label"), "{:?}", v.tag_facts);
}

/// The frame layout of the AIFFs the first real import refused (written by the
/// exporter of that time through ffmpeg, ID3v2.3): the BPM and the key are `TXXX`
/// frames described `BPM` and `INITIALKEY` (with two decimals, and the key in the
/// long form), next to the standard text frames, a cover and `TXXX` frames for
/// the Beatport fields. There is no `TBPM` and no `TKEY`.
#[test]
fn an_aiff_with_txxx_bpm_and_initialkey_as_exported_by_ffmpeg_is_verified() {
    let version = Id3Version::V23;
    let frames = [
        id3::text_frame(version, b"TALB", "Fixture Album"),
        id3::text_frame(version, b"TENC", "Beatport"),
        id3::text_frame(version, b"TSSE", "Lavf60.16.101"),
        id3::text_frame(version, b"TCON", "Indie Dance"),
        id3::text_frame(version, b"TYER", "2023"),
        id3::text_frame(version, b"TPE1", "Fixture Artist"),
        id3::text_frame(version, b"TRCK", "1"),
        id3::text_frame(version, b"TIT2", "Fixture Title (Original Mix)"),
        id3::txxx_frame(version, "BPM", "120.00"),
        id3::txxx_frame(version, "INITIALKEY", "G# Minor"),
        id3::txxx_frame(version, "initial_key", "Ab Major"),
        id3::txxx_frame(version, "comment", "Purchased at Beatport.com"),
        id3::txxx_frame(version, "isrc", "US83Z2314590"),
        id3::txxx_frame(version, "label", "Fixture Music"),
        id3::txxx_frame(version, "recording_date", "2023-05-05"),
        id3::apic_frame(version, "image/png", 3, id3::TINY_PNG),
    ];
    let run = Run::new(
        &AiffBuilder::new()
            .frames(3_000)
            .id3(id3::tag(version, &frames)),
    );

    let v = run.encode().expect("verified");

    assert_verified(&run, &v);
    let fact = |is: fn(&MusicValue) -> bool| v.tag_facts.iter().any(is);
    assert!(fact(|f| matches!(f, MusicValue::Bpm(_))), "the BPM is kept");
    assert!(fact(|f| matches!(f, MusicValue::Key(_))), "the key is kept");
}

#[rstest]
#[case("KEY")]
#[case("INITIALKEY")]
#[case("TKEY")]
fn a_user_text_key_of_the_aiff_is_verified_and_kept_in_the_flac(
    #[values(Id3Version::V23, Id3Version::V24)] version: Id3Version,
    #[case] description: &str,
) {
    let frames = [
        id3::text_frame(version, b"TIT2", "Has a key"),
        id3::txxx_frame(version, description, "Am"),
    ];
    let run = Run::new(
        &AiffBuilder::new()
            .frames(3_000)
            .id3(id3::tag(version, &frames)),
    );
    let v = run.encode().expect("verified");
    assert_verified(&run, &v);
    assert!(v.tag_facts.iter().any(|f| matches!(f, MusicValue::Key(_))));
}

#[test]
fn a_missing_staging_directory_is_created_and_a_stale_file_replaced() {
    let run = Run::new(&AiffBuilder::new().frames(3_000));
    let nested = run.staging().join("a").join("b");
    let hex = compute_hash(&run.src).unwrap();
    let hex = hex.hex().to_string();
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join(format!("{hex}.flac")), b"left by a crash").unwrap();
    let v = crate::encode_aiff_to_flac(&run.src, &nested).expect("verified");
    assert_eq!(v.flac_path, nested.join(format!("{hex}.flac")));
    assert_eq!(audio_hash::pcm_hash(&v.flac_path).unwrap(), v.pcm_hash);
}

#[test]
fn flac_is_smaller_than_the_aiff() {
    let run = Run::new(&tagged(Id3Version::V24).bits(24));
    let v = run.encode().expect("verified");
    let ratio = v.flac_bytes as f64 / v.source_bytes as f64;
    assert!(ratio < 0.8, "ratio {ratio:.3}");
}

// --- WAV (Tascam DR-40X style recordings) ---

/// What the DR-40X records: a 24-bit, 96 kHz stereo tone.
fn dr40x(frames: u32) -> WavBuilder {
    WavBuilder::new().rate(96_000).bits(24).frames(frames)
}

fn assert_wav_verified(run: &Run, v: &Verified) {
    assert_eq!(v.pcm_hash, audio_hash::pcm_hash(&run.src).unwrap());
    assert_eq!(v.pcm_hash, audio_hash::pcm_hash(&v.flac_path).unwrap());
    assert_eq!(v.source_content_hash, compute_hash(&run.src).unwrap());
    assert_eq!(v.source_bytes, run.bytes.len() as u64);
    let hex = v.source_content_hash.hex();
    assert_eq!(run.staged_files(), vec![format!("{hex}.flac")]);
    assert!(
        rebuild_as(&v.flac_path, "wav") == run.bytes,
        "rebuilt WAV differs"
    );
}

#[test]
fn a_24_bit_96k_wav_is_verified_and_rebuilt_byte_for_byte() {
    let run = Run::wav(dr40x(20_000).build());
    let v = run.encode_any().expect("verified");
    assert_wav_verified(&run, &v);
    let info = audio_hash::pcm_info(&v.flac_path).unwrap();
    assert_eq!(
        (info.channels, info.sample_rate, info.bits_per_sample),
        (2, 96_000, 24)
    );
}

#[test]
fn a_wav_keeps_its_bext_and_list_chunks() {
    let bytes = dr40x(20_000)
        .chunk(b"bext", bext_payload())
        .chunk(b"LIST", list_info_payload())
        .build();
    let run = Run::wav(bytes);
    let v = run.encode_any().expect("verified");
    assert_wav_verified(&run, &v);
    let flac = fs::read(&v.flac_path).unwrap();
    let rebuilt = rebuild_as(&v.flac_path, "wav");
    for needle in [&b"DR-40X take 07"[..], b"Tascam", b"Rehearsal take"] {
        assert!(contains(&flac, needle), "{needle:?} is in the FLAC");
        assert!(
            contains(&rebuilt, needle),
            "{needle:?} is in the rebuilt WAV"
        );
    }
}

#[test]
fn a_wav_with_bext_before_fmt_is_verified_and_rebuilt_byte_for_byte() {
    // A broadcast WAV from a field recorder: bext, then fmt and data.
    let bytes = dr40x(20_000)
        .leading_chunk(b"bext", bext_payload())
        .leading_chunk(b"JUNK", [0u8; 7])
        .build();
    let run = Run::wav(bytes);
    let v = run.encode_any().expect("verified");
    assert_wav_verified(&run, &v);
    let rebuilt = rebuild_as(&v.flac_path, "wav");
    assert!(contains(&rebuilt, b"DR-40X take 07"));
    assert!(position(&rebuilt, b"bext") < position(&rebuilt, b"fmt "));
}

#[test]
fn the_dr40x_layout_with_a_cue_chunk_after_the_audio_is_verified() {
    // The DR-40X writes `fmt ` and `data` and nothing else (the plain case above),
    // bar the `cue ` chunk an edit adds after the audio (260309_0094.wav).
    let cue = vec![0u8; 4 + 24 * 3];
    let bytes = dr40x(20_000).trailing_chunk(b"cue ", cue).build();
    let run = Run::wav(bytes);
    let v = run.encode_any().expect("verified");
    assert_wav_verified(&run, &v);
}

#[test]
fn the_aiff_alias_encodes_a_wav_too() {
    let run = Run::wav(WavBuilder::new().frames(5_000).build());
    let v = run.encode().expect("verified");
    assert_wav_verified(&run, &v);
}

#[test]
fn an_extensible_24_bit_wav_is_verified_and_rebuilt_byte_for_byte() {
    let extensible = WavFormat::Extensible {
        valid_bits: 24,
        subformat: 1,
    };
    let run = Run::wav(dr40x(20_000).format(extensible).build());
    let v = run.encode_any().expect("verified");
    assert_wav_verified(&run, &v);
}

#[test]
fn an_extensible_wav_with_fewer_valid_bits_than_its_container_is_refused() {
    // 20 valid bits in a 24-bit container: PcmHash and `PcmInfo` read the stored
    // 24 bits (ADR-012), flac writes a 20-bit FLAC, so the stream properties differ.
    let extensible = WavFormat::Extensible {
        valid_bits: 20,
        subformat: 1,
    };
    let run = Run::wav(dr40x(20_000).format(extensible).build());
    let refusal = refusal_of(run.encode_any().unwrap_err());
    assert_eq!(
        refusal.reason,
        RefusalReason::StreamInfoMismatch,
        "{refusal}"
    );
    run.assert_staging_empty();
}

#[test]
fn a_float_wav_is_refused_as_an_unsupported_format() {
    let run = Run::wav(
        WavBuilder::new()
            .format(WavFormat::Float)
            .bits(32)
            .frames(2_000)
            .build(),
    );
    let refusal = refusal_of(run.encode_any().unwrap_err());
    assert_eq!(
        refusal.reason,
        RefusalReason::UnsupportedFormat,
        "{refusal}"
    );
    run.assert_staging_empty();
}

#[test]
fn a_truncated_wav_is_refused_as_unreadable() {
    // `data` claims 1 MB and the file ends after 4 000 frames.
    let run = Run::wav(dr40x(4_000).claim_data_len(1_000_000).build());
    let refusal = refusal_of(run.encode_any().unwrap_err());
    assert_eq!(
        refusal.reason,
        RefusalReason::UnreadableSource,
        "{refusal:?}"
    );
    run.assert_staging_empty();
}

// --- refusals, before flac runs ---

#[test]
fn float_and_compressed_aiff_c_are_refused() {
    for codec in [Codec::Fl32, Codec::Ulaw] {
        refused(
            &AiffBuilder::new().frames(500).aifc(codec),
            RefusalReason::FloatOrCompressed,
        );
    }
}

#[test]
fn three_channels_are_refused() {
    refused(
        &AiffBuilder::new().frames(500).channels(3),
        RefusalReason::TooManyChannels,
    );
}

#[rstest]
#[case(32)]
#[case(18)]
#[case(4)]
fn depths_claxon_cannot_read_are_refused(#[case] bits: u16) {
    let refusal = refused(
        &AiffBuilder::new().frames(500).bits(bits),
        RefusalReason::UnsupportedDepth,
    );
    assert!(refusal.detail.contains(&bits.to_string()), "{refusal}");
}

#[test]
fn what_is_neither_aiff_nor_wav_is_refused() {
    let junk = Run::with_bytes(vec![7; 100]);
    assert_eq!(junk.refusal().reason, RefusalReason::UnreadableSource);

    let gone = TempDir::new().unwrap();
    let staging = TempDir::new().unwrap();
    let refusal = refusal_of(
        crate::encode_aiff_to_flac(&gone.path().join("nope.aiff"), staging.path()).unwrap_err(),
    );
    assert_eq!(refusal.reason, RefusalReason::UnreadableSource);
}

#[test]
fn a_flac_source_is_an_unsupported_format() {
    let aiff = Run::new(&AiffBuilder::new().frames(3_000));
    let v = aiff.encode().expect("verified");
    let flac = Run::with_bytes(fs::read(&v.flac_path).unwrap());
    let refusal = flac.refusal();
    assert_eq!(
        refusal.reason,
        RefusalReason::UnsupportedFormat,
        "{refusal}"
    );
    flac.assert_staging_empty();
}

#[test]
fn a_fractional_sample_rate_is_refused_with_its_own_reason() {
    let mut bytes = AiffBuilder::new().frames(500).build();
    // COMM starts at 12; its 10-byte rate is at 8 (chunk header) + 8 into it.
    bytes[28..38].copy_from_slice(&[0x40, 0x0E, 0xAC, 0x44, 0x80, 0, 0, 0, 0, 0]); // 44100.5
    let run = Run::with_bytes(bytes);
    assert_eq!(run.refusal().reason, RefusalReason::NonIntegerRate);
    run.assert_staging_empty();
}

#[test]
fn format_refusals_do_not_need_flac() {
    let encoder = Encoder::with_flac_binary("/nonexistent/flac");
    let run = Run::new(&AiffBuilder::new().frames(500).aifc(Codec::Fl32));
    let refusal = run.refusal_with(&encoder);
    assert_eq!(refusal.reason, RefusalReason::FloatOrCompressed);
}

// --- the machine, not the file ---

#[test]
fn a_missing_flac_is_an_environment_error_not_a_refusal() {
    let run = Run::new(&AiffBuilder::new().frames(500));
    let error = environment_of(
        run.encode_with(&Encoder::with_flac_binary("/nonexistent/flac"))
            .unwrap_err(),
    );
    assert!(matches!(error, EnvironmentError::FlacMissing(_)), "{error}");
    assert!(error.to_string().contains("flac program was not found"));
    run.assert_staging_empty();
}

#[test]
fn a_program_that_is_not_a_flac_version_is_an_environment_error() {
    // `echo --version` prints a GNU version line, not `flac x.y`.
    let run = Run::new(&AiffBuilder::new().frames(500));
    let error = environment_of(
        run.encode_with(&Encoder::with_flac_binary("echo"))
            .unwrap_err(),
    );
    assert!(matches!(error, EnvironmentError::FlacTooOld(_)), "{error}");
    run.assert_staging_empty();
}

#[test]
fn a_staging_directory_that_cannot_be_made_is_an_environment_error() {
    let run = Run::new(&AiffBuilder::new().frames(500));
    // A file where a directory is needed.
    let blocker = run.staging().join("blocker");
    fs::write(&blocker, b"x").unwrap();
    let error =
        environment_of(crate::encode_aiff_to_flac(&run.src, &blocker.join("staging")).unwrap_err());
    assert!(matches!(error, EnvironmentError::Staging(_)), "{error}");
}

// --- a full disk is the machine's, not the file's ---

/// What a free-space probe answers when `bytes` are free.
fn space(bytes: u64) -> std::io::Result<ByteSize> {
    Ok(ByteSize::new(bytes))
}

#[test]
fn too_little_free_space_is_a_staging_error_before_flac_runs() {
    let run = Run::new(&AiffBuilder::new().frames(3_000));
    let encoder = Encoder::new().with_free_space(|_| space(0));
    let error = environment_of(run.encode_with(&encoder).unwrap_err());
    assert!(
        matches!(&error, EnvironmentError::Staging(what) if what.contains("not enough space")),
        "{error}"
    );
    run.assert_staging_empty();
}

#[test]
fn a_failing_space_probe_is_a_staging_error() {
    let run = Run::new(&AiffBuilder::new().frames(3_000));
    let encoder =
        Encoder::new().with_free_space(|_| Err(std::io::Error::other("statvfs went wrong")));
    let error = environment_of(run.encode_with(&encoder).unwrap_err());
    assert!(matches!(error, EnvironmentError::Staging(_)), "{error}");
}

#[test]
fn a_refusal_with_the_disk_full_afterwards_is_blamed_on_the_disk() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    // Plenty of room at the start; none once flac has failed. `twos` makes
    // flac fail, which on its own is a refusal (see the AIFF-C test).
    let calls = AtomicUsize::new(0);
    let encoder = Encoder::new().with_free_space(move |_| {
        space(if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            u64::MAX
        } else {
            0
        })
    });
    let run = Run::new(&AiffBuilder::new().frames(3_000).aifc(Codec::Twos));
    let error = environment_of(run.encode_with(&encoder).unwrap_err());
    assert!(
        matches!(&error, EnvironmentError::Staging(what) if what.contains("not enough space")),
        "{error}"
    );
    run.assert_staging_empty();
}

#[test]
fn a_refusal_with_room_to_spare_stays_a_refusal() {
    let encoder = Encoder::new().with_free_space(|_| space(u64::MAX));
    let run = Run::new(&AiffBuilder::new().frames(3_000).aifc(Codec::Twos));
    let refusal = refusal_of(run.encode_with(&encoder).unwrap_err());
    assert_eq!(refusal.reason, RefusalReason::EncoderFailed);
}

#[test]
fn io_on_the_staged_flac_is_a_staged_file_error() {
    // The staged FLAC vanishes after flac wrote it: tagging fails on I/O.
    let run = Run::new(&tagged(Id3Version::V24));
    let fault = Fault::new(|phase, flac| {
        if phase == Phase::Encode {
            fs::remove_file(flac).unwrap();
        }
    });
    let error = environment_of(run.encode_observed(&fault).unwrap_err());
    assert!(matches!(error, EnvironmentError::StagedFile(_)), "{error}");
    run.assert_staging_empty();
}

#[test]
fn io_errors_are_told_from_parse_errors() {
    use audio_hash::{AudioHashError, PcmHashError};
    let flac = Path::new("/staging/x.encoding.flac");
    let refuse = |d: String| Refusal {
        reason: RefusalReason::PcmMismatch,
        detail: d,
    };

    let io = PcmHashError::Container(AudioHashError::Io(std::io::Error::other("EIO")));
    let classified = crate::staged_pcm_error(flac, io, refuse);
    assert!(
        matches!(
            classified,
            EncodeError::Environment(EnvironmentError::StagedFile(_))
        ),
        "{classified}"
    );

    for parse in [
        PcmHashError::Decode("bad frame"),
        PcmHashError::Md5Mismatch,
        PcmHashError::Container(AudioHashError::NoAudio),
    ] {
        let classified = crate::staged_pcm_error(flac, parse, refuse);
        assert!(
            matches!(classified, EncodeError::Refused(_)),
            "{classified}"
        );
    }

    let lofty_io = audio_metadata::MetadataError::Lofty(lofty::LoftyError::from(
        std::io::Error::other("ENOSPC"),
    ));
    assert!(crate::tags::is_io(&lofty_io));
    assert!(crate::tags::is_io(&audio_metadata::MetadataError::Io(
        std::io::Error::other("EIO")
    )));
    assert!(!crate::tags::is_io(
        &audio_metadata::MetadataError::ParseError("bad".into())
    ));
}

// --- acceptance fails: the checks catch damage ---

#[rstest]
#[case::quiet(QUIET)]
#[case::full(FULL3)]
fn a_flipped_audio_byte_is_caught_and_staging_is_cleaned(#[case] budget: CpuBudget) {
    let run = Run::new(&tagged(Id3Version::V24).noise());
    let fault = Fault::new(|phase, flac| {
        if phase == Phase::Encode {
            let mut bytes = fs::read(flac).unwrap();
            let at = bytes.len() * 9 / 10;
            bytes[at] ^= 0x55;
            fs::write(flac, bytes).unwrap();
        }
    });
    let refusal = run.refusal_observed_with(budget, &fault);
    // Both checks see the damage; the first (5.2) is the one reported, in turn or in parallel.
    assert_eq!(refusal.reason, RefusalReason::PcmMismatch, "{refusal}");
    run.assert_staging_empty();
}

#[rstest]
#[case::quiet(QUIET)]
#[case::full(FULL3)]
fn a_damaged_aiff_block_fails_the_rebuild_check(#[case] budget: CpuBudget) {
    // The audio is intact, the stored chunks are not: only 5.3 can tell.
    let run = Run::new(&tagged(Id3Version::V24));
    let fault = Fault::new(|phase, flac| {
        if phase == Phase::Encode {
            let mut bytes = fs::read(flac).unwrap();
            let at = position(&bytes, id3::PRIV_DATA);
            bytes[at] ^= 0x01;
            fs::write(flac, bytes).unwrap();
        }
    });
    let refusal = run.refusal_observed_with(budget, &fault);
    assert_eq!(refusal.reason, RefusalReason::RebuildMismatch, "{refusal}");
    run.assert_staging_empty();
}

#[rstest]
#[case::quiet(QUIET)]
#[case::full(FULL3)]
fn changed_tags_fail_the_tag_check(#[case] budget: CpuBudget) {
    let run = Run::new(&tagged(Id3Version::V24));
    let fault = Fault::new(|phase, flac| {
        if phase == Phase::Tag {
            edit_tag(flac, |tag| {
                tag.set_title("Another title".to_string());
            });
        }
    });
    let refusal = run.refusal_observed_with(budget, &fault);
    assert_eq!(refusal.reason, RefusalReason::TagMismatch, "{refusal}");
    run.assert_staging_empty();
}

#[rstest]
#[case::quiet(QUIET)]
#[case::full(FULL3)]
fn missing_pictures_fail_the_picture_check(#[case] budget: CpuBudget) {
    let run = Run::new(&tagged(Id3Version::V23));
    let fault = Fault::new(|phase, flac| {
        if phase == Phase::Tag {
            edit_tag(flac, |tag| {
                tag.remove_picture(1);
            });
        }
    });
    let refusal = run.refusal_observed_with(budget, &fault);
    assert_eq!(refusal.reason, RefusalReason::PictureMismatch, "{refusal}");
    assert!(refusal.detail.contains("2 in the source, 1 in the FLAC"));
    run.assert_staging_empty();
}

// --- the observer ---

/// Writes down each phase that starts or ends, in order. The checks run in parallel, so the
/// events of their phases interleave.
#[derive(Default)]
struct Recorder(std::sync::Mutex<Vec<(Phase, &'static str)>>);

impl EncodeObserver for Recorder {
    fn started(&self, phase: Phase) {
        self.0.lock().unwrap().push((phase, "start"));
    }

    fn finished(&self, phase: Phase, _: Option<&Path>) {
        self.0.lock().unwrap().push((phase, "end"));
    }
}

impl Recorder {
    /// The phases that ran, in the order of [`Phase`] (the order of the parallel ones is not
    /// fixed): each started once, and ended after it started.
    fn phases(&self) -> Vec<Phase> {
        let events = self.0.lock().unwrap();
        let mut phases: Vec<Phase> = events
            .iter()
            .filter(|(_, what)| *what == "start")
            .map(|(phase, _)| *phase)
            .collect();
        phases.sort();
        for phase in &phases {
            let at = |what: &str| events.iter().position(|e| *e == (*phase, what));
            assert!(at("start") < at("end"), "{phase:?} did not end: {events:?}");
            assert_eq!(
                events.iter().filter(|e| e.0 == *phase).count(),
                2,
                "{phase:?} more than once: {events:?}"
            );
        }
        phases
    }
}

/// Every phase of [`Encoder::encode`], in the order they are reported.
const ALL_PHASES: [Phase; 11] = Phase::ALL;

fn dr40x_wav_bytes(frames: u32) -> Vec<u8> {
    WavBuilder::new()
        .rate(96_000)
        .bits(24)
        .frames(frames)
        .build()
}

fn dr40x_wav_of(frames: u32) -> Run {
    Run::wav(dr40x_wav_bytes(frames))
}

fn dr40x_wav() -> Run {
    dr40x_wav_of(20_000)
}

#[test]
fn a_real_wav_encode_reports_every_phase_in_order_each_started_and_ended() {
    let run = dr40x_wav();
    let recorder = Recorder::default();
    Encoder::new()
        .encode_observed(&run.src, run.staging(), &recorder)
        .expect("verified");
    assert_eq!(recorder.phases(), ALL_PHASES);
}

/// Writes down each budget the encoder was asked for, and where.
#[derive(Default)]
struct BudgetLog(std::sync::Mutex<Vec<(BudgetPoint, CpuBudget)>>);

impl EncodeObserver for BudgetLog {
    fn started(&self, _: Phase) {}

    fn finished(&self, _: Phase, _: Option<&Path>) {}

    fn budget(&self, at: BudgetPoint, budget: CpuBudget) {
        self.0.lock().unwrap().push((at, budget));
    }
}

#[test]
fn the_observer_is_told_the_budget_of_the_encode_and_of_the_checks() {
    let run = dr40x_wav();
    let log = BudgetLog::default();
    run.encode_observed(&log).expect("verified");
    assert_eq!(
        *log.0.lock().unwrap(),
        [
            (BudgetPoint::Encode, CpuBudget::Quiet),
            (BudgetPoint::Checks, CpuBudget::Quiet)
        ]
    );
}

#[test]
fn a_slow_budget_probe_is_timed_at_both_points_and_in_no_phase() {
    // The clock moves only when the probe answers: two seconds, as a probe of a playback
    // service that is down waits for its timeouts.
    let clock = Arc::new(retry::FakeClock::default());
    let probe_clock = Arc::clone(&clock);
    let run = dr40x_wav();
    let recorder = crate::PhaseRecorder::new(&*clock);
    Encoder::new()
        .with_budget(move || {
            probe_clock.advance(std::time::Duration::from_secs(2));
            CpuBudget::Quiet
        })
        .encode_observed(&run.src, run.staging(), &recorder)
        .expect("verified");
    for at in [BudgetPoint::Encode, BudgetPoint::Checks] {
        assert_eq!(
            recorder.budget_took(at),
            Some(std::time::Duration::from_secs(2)),
            "{at:?}"
        );
    }
    assert!(
        recorder.phases().iter().all(|(_, took)| took.is_zero()),
        "{:?}",
        recorder.phases()
    );
}

#[test]
fn the_observer_is_told_the_budget_of_a_known_source_too() {
    let run = dr40x_wav();
    let log = BudgetLog::default();
    Encoder::new()
        .with_budget(|| FULL3)
        .encode_known_observed(&run.src, run.staging(), known_of(&run), &log)
        .expect("verified");
    assert_eq!(
        *log.0.lock().unwrap(),
        [(BudgetPoint::Encode, FULL3), (BudgetPoint::Checks, FULL3)]
    );
}

#[test]
fn a_file_refused_before_flac_runs_reports_only_the_phases_it_got_to() {
    // 32-bit integer PCM: refused by depth once the header is read.
    let run = Run::wav(WavBuilder::new().bits(32).frames(2_000).build());
    let recorder = Recorder::default();
    let error = Encoder::new()
        .encode_observed(&run.src, run.staging(), &recorder)
        .unwrap_err();
    assert_eq!(refusal_of(error).reason, RefusalReason::UnsupportedDepth);
    assert_eq!(recorder.phases(), [Phase::ReadSource]);
}

// --- a source whose hashes are known ---

fn canonical_hash_of(run: &Run) -> music_primitives::CanonicalHash {
    music_primitives::CanonicalHash::try_from(compute_hash(&run.src).unwrap()).unwrap()
}

/// What a copy would have taken of `run`'s source.
fn known_of(run: &Run) -> crate::KnownSource {
    crate::KnownSource {
        content_hash: canonical_hash_of(run),
        pcm_hash: audio_hash::pcm_hash(&run.src).unwrap(),
        bytes: run.bytes.len() as u64,
    }
}

#[test]
fn encode_known_gives_what_encode_gives_for_a_wav_and_an_aiff() {
    for run in [
        dr40x_wav(),
        Run::new(&tagged(Id3Version::V24)),
        Run::new(&AiffBuilder::new().frames(3_000).bits(24)),
    ] {
        let from_pass = Encoder::new()
            .encode(&run.src, run.staging())
            .expect("verified");
        let known = Encoder::new()
            .encode_known(&run.src, run.staging(), known_of(&run))
            .expect("verified");
        assert_eq!(known, from_pass);
        assert_eq!(known.source_content_hash, compute_hash(&run.src).unwrap());
    }
}

#[test]
fn encode_known_reads_no_source_but_the_header_and_the_tags() {
    let run = dr40x_wav();
    let recorder = Recorder::default();
    Encoder::new()
        .encode_known_observed(&run.src, run.staging(), known_of(&run), &recorder)
        .expect("verified");
    let without_the_pass: Vec<Phase> = ALL_PHASES
        .into_iter()
        .filter(|phase| *phase != Phase::HashSource)
        .collect();
    assert_eq!(recorder.phases(), without_the_pass);
}

#[test]
fn a_pcm_hash_that_is_not_the_audios_is_refused_as_a_pcm_mismatch() {
    let run = dr40x_wav();
    let other = dr40x_wav_of(1_000);
    let known = crate::KnownSource {
        pcm_hash: audio_hash::pcm_hash(&other.src).unwrap(),
        ..known_of(&run)
    };
    let refusal = refusal_of(
        Encoder::new()
            .encode_known(&run.src, run.staging(), known)
            .unwrap_err(),
    );
    assert_eq!(refusal.reason, RefusalReason::PcmMismatch, "{refusal}");
    run.assert_staging_empty();
}

#[test]
fn a_content_hash_that_is_not_the_files_is_refused_as_a_rebuild_mismatch() {
    // The audio is what was hashed, the file is not (damaged outside the samples, say).
    let run = dr40x_wav();
    let other = dr40x_wav_of(1_000);
    let known = crate::KnownSource {
        content_hash: canonical_hash_of(&other),
        ..known_of(&run)
    };
    let refusal = refusal_of(
        Encoder::new()
            .encode_known(&run.src, run.staging(), known)
            .unwrap_err(),
    );
    assert_eq!(refusal.reason, RefusalReason::RebuildMismatch, "{refusal}");
    run.assert_staging_empty();
}

#[test]
fn when_both_parallel_checks_fail_the_pcm_check_is_reported() {
    let run = dr40x_wav();
    let other = dr40x_wav_of(1_000);
    let known = crate::KnownSource {
        content_hash: canonical_hash_of(&other),
        pcm_hash: audio_hash::pcm_hash(&other.src).unwrap(),
        bytes: run.bytes.len() as u64,
    };
    let refusal = refusal_of(
        Encoder::new()
            .encode_known(&run.src, run.staging(), known)
            .unwrap_err(),
    );
    assert_eq!(refusal.reason, RefusalReason::PcmMismatch, "{refusal}");
    run.assert_staging_empty();
}

#[test]
fn the_library_path_hashes_a_wav_an_odd_wav_and_an_aiff_to_what_the_files_hash_to() {
    let wav = dr40x_wav_bytes(2_000);
    let (head, rest) = wav.split_at(12);
    let (fmt, data) = rest.split_at(24);
    let swapped = [head, data, fmt].concat();
    for run in [
        Run::wav(wav.clone()),
        Run::wav(swapped),
        Run::new(&tagged(Id3Version::V24)),
    ] {
        for budget in budgets() {
            let known = crate::known_source(&run.src, budget).expect("hashable");
            assert_eq!(known, known_of(&run));
        }
    }
}

#[test]
fn what_cannot_be_hashed_is_refused_as_encode_always_did() {
    let float = Run::wav(
        WavBuilder::new()
            .format(WavFormat::Float)
            .bits(32)
            .frames(50)
            .build(),
    );
    let gone = TempDir::new().unwrap().path().join("gone.wav");
    for budget in budgets() {
        let refusal = crate::known_source(&float.src, budget).unwrap_err();
        assert_eq!(refusal.reason, RefusalReason::UnsupportedFormat);
        let refusal = crate::known_source(&gone, budget).unwrap_err();
        assert_eq!(refusal.reason, RefusalReason::UnreadableSource);
    }
}

#[test]
fn a_file_refused_by_the_tag_check_has_run_the_parallel_checks_to_the_end() {
    let run = Run::new(&tagged(Id3Version::V24));
    let fault = Fault::new(|phase, flac| {
        if phase == Phase::Tag {
            edit_tag(flac, |tag| {
                tag.set_title("Another title".to_string());
            });
        }
    });
    let error = run.encode_observed(&fault).unwrap_err();
    assert_eq!(refusal_of(error).reason, RefusalReason::TagMismatch);
    // The hash of the FLAC runs beside the checks, so it is reported though the file is refused.
    assert_eq!(fault.1.phases(), ALL_PHASES);
}

#[test]
fn a_refusal_in_the_decode_check_still_ends_its_phase_and_stops_before_the_tag_check() {
    let run = Run::new(&tagged(Id3Version::V24).noise());
    let fault = Fault::new(|phase, flac| {
        if phase == Phase::Encode {
            let mut bytes = fs::read(flac).unwrap();
            let at = bytes.len() * 9 / 10;
            bytes[at] ^= 0x55;
            fs::write(flac, bytes).unwrap();
        }
    });
    run.encode_observed(&fault).unwrap_err();
    // `phases` checks that every started phase ended.
    let phases = fault.1.phases();
    assert!(phases.starts_with(&ALL_PHASES[..6]), "{phases:?}");
    assert!(phases.contains(&Phase::PcmHashFlac), "{phases:?}");
    assert!(phases.contains(&Phase::HashFlac), "{phases:?}");
    assert!(!phases.contains(&Phase::CheckTags), "{phases:?}");
}

#[test]
fn all_phases_are_in_reporting_order_and_four_run_in_parallel() {
    assert!(Phase::ALL.windows(2).all(|pair| pair[0] < pair[1]));
    let parallel: Vec<&str> = Phase::ALL
        .into_iter()
        .filter(|phase| phase.runs_in_parallel())
        .map(Phase::name)
        .collect();
    assert_eq!(
        parallel,
        ["pcm_hash_flac", "rebuild", "hash_rebuilt", "hash_flac"]
    );
    assert!(Phase::name_runs_in_parallel("rebuild"));
    assert!(!Phase::name_runs_in_parallel("encode"));
    assert!(!Phase::name_runs_in_parallel("promote"));
}

#[test]
fn phase_names_are_distinct_words_for_the_log() {
    let names: std::collections::HashSet<_> = ALL_PHASES.iter().map(|p| p.name()).collect();
    assert_eq!(names.len(), ALL_PHASES.len());
    assert_eq!(Phase::PcmHashFlac.name(), "pcm_hash_flac");
}

#[test]
fn refusals_read_well() {
    let refusal = Refusal {
        reason: RefusalReason::UnsupportedDepth,
        detail: "32-bit".to_string(),
    };
    assert_eq!(refusal.to_string(), "unsupported bit depth: 32-bit");
}

// --- the budget: how much of the machine an encode takes ---

/// One log of what an encode asks and reports, in the order it happens.
#[derive(Debug, Clone, PartialEq)]
enum Event {
    Asked,
    Phase(Phase, &'static str),
}

#[derive(Default, Clone)]
struct Log(Arc<Mutex<Vec<Event>>>);

impl Log {
    fn events(&self) -> Vec<Event> {
        self.0.lock().unwrap().clone()
    }

    fn push(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }

    /// An encoder that answers `budget` and writes each ask into this log.
    fn encoder(&self, budget: CpuBudget) -> Encoder {
        let log = self.clone();
        Encoder::new().with_budget(move || {
            log.push(Event::Asked);
            budget
        })
    }
}

impl EncodeObserver for Log {
    fn started(&self, phase: Phase) {
        self.push(Event::Phase(phase, "start"));
    }

    fn finished(&self, phase: Phase, _: Option<&Path>) {
        self.push(Event::Phase(phase, "end"));
    }
}

fn at(events: &[Event], wanted: Event) -> usize {
    events
        .iter()
        .position(|e| *e == wanted)
        .unwrap_or_else(|| panic!("{wanted:?} is in {events:?}"))
}

#[rstest]
#[case::quiet(QUIET)]
#[case::full(FULL3)]
fn the_budget_is_asked_twice_per_take_before_the_encode_and_when_the_checks_start(
    #[case] budget: CpuBudget,
) {
    let run = dr40x_wav();
    let log = Log::default();
    log.encoder(budget)
        .encode_known_observed(&run.src, run.staging(), known_of(&run), &log)
        .expect("verified");
    let events = log.events();

    let asks: Vec<usize> = (0..events.len())
        .filter(|i| events[*i] == Event::Asked)
        .collect();
    assert_eq!(asks.len(), 2, "{events:?}");
    assert!(
        asks[0] < at(&events, Event::Phase(Phase::Encode, "start")),
        "{events:?}"
    );
    assert!(
        at(&events, Event::Phase(Phase::StreamInfo, "end")) < asks[1],
        "{events:?}"
    );
    for check in [Phase::PcmHashFlac, Phase::Rebuild, Phase::HashFlac] {
        assert!(
            asks[1] < at(&events, Event::Phase(check, "start")),
            "{events:?}"
        );
    }
}

#[test]
fn the_library_path_asks_twice_too() {
    let run = dr40x_wav();
    let log = Log::default();
    log.encoder(QUIET)
        .encode_observed(&run.src, run.staging(), &log)
        .expect("verified");
    let events = log.events();
    assert_eq!(
        events.iter().filter(|e| **e == Event::Asked).count(),
        2,
        "{events:?}"
    );
}

#[test]
fn a_quiet_encode_never_runs_two_checks_at_once() {
    let run = dr40x_wav();
    let log = Log::default();
    log.encoder(QUIET)
        .encode_observed(&run.src, run.staging(), &log)
        .expect("verified");
    let mut running = 0;
    let mut checks = 0;
    for event in log.events() {
        match event {
            Event::Phase(phase, what) if phase.runs_in_parallel() => {
                if what == "start" {
                    running += 1;
                    checks += 1;
                } else {
                    running -= 1;
                }
                assert!(running <= 1, "two checks overlap");
            }
            Event::Phase(..) | Event::Asked => {}
        }
    }
    assert_eq!(checks, 4, "every check ran");
}

#[rstest]
#[case::aiff(Run::new(&tagged(Id3Version::V24)))]
#[case::wav(dr40x_wav())]
fn quiet_and_full_give_the_same_verified(#[case] run: Run) {
    let quiet = with_budget(QUIET)
        .encode(&run.src, run.staging())
        .expect("verified");
    let full = with_budget(FULL3)
        .encode(&run.src, run.staging())
        .expect("verified");
    assert_eq!(quiet, full);
}

/// `flac` that writes down its arguments, one line per run, then is the real `flac`.
fn recording_flac(dir: &Path) -> (PathBuf, PathBuf) {
    let log = dir.join("argv.log");
    let script = crate::flac_tool::testing::script(
        dir,
        &format!("echo \"$*\" >> '{}'\nexec flac \"$@\"", log.display()),
    );
    (script, log)
}

#[rstest]
#[case::quiet(QUIET, "-8 -j1 -s")]
#[case::full(FULL3, "-8 -j3 -s")]
fn flac_is_run_with_the_threads_of_the_budget(#[case] budget: CpuBudget, #[case] start: &str) {
    let tools = TempDir::new().unwrap();
    let (flac, log) = recording_flac(tools.path());
    let run = dr40x_wav();
    Encoder::with_flac_binary(flac)
        .with_budget(move || budget)
        .encode(&run.src, run.staging())
        .expect("verified");
    let runs: Vec<String> = fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let encodes: Vec<&String> = runs.iter().filter(|l| l.starts_with("-8")).collect();
    assert_eq!(encodes.len(), 1, "{runs:?}");
    assert!(encodes[0].starts_with(start), "{runs:?}");
    // The rebuild is no encode: no `-j`.
    assert!(runs
        .iter()
        .filter(|l| l.starts_with("-d"))
        .all(|l| !l.contains("-j")));
}

#[test]
fn an_old_flac_is_an_environment_error_that_says_what_is_needed() {
    let tools = TempDir::new().unwrap();
    let flac = crate::flac_tool::testing::saying(tools.path(), "1.4.3");
    let run = Run::new(&AiffBuilder::new().frames(500));
    let error = environment_of(
        run.encode_with(&Encoder::with_flac_binary(flac))
            .unwrap_err(),
    );
    assert!(matches!(error, EnvironmentError::FlacTooOld(_)), "{error}");
    assert!(error.to_string().contains("need 1.5"), "{error}");
    run.assert_staging_empty();
}

#[rstest]
#[case(1, 1)]
#[case(2, 1)]
#[case(4, 3)]
fn the_full_budget_is_every_core_but_one_and_at_least_one(
    #[case] cores: usize,
    #[case] threads: usize,
) {
    let want = CpuBudget::Full {
        threads: NonZeroUsize::new(threads).unwrap(),
    };
    assert_eq!(CpuBudget::for_cores(cores), want);
}

#[test]
fn the_full_budget_is_a_full_budget_of_this_machine() {
    assert!(matches!(CpuBudget::full(), CpuBudget::Full { .. }));
}

// --- real files ---

/// `MDMA_REAL_AIFF_DIR=/path cargo test -p lossless-encoder -- --ignored --nocapture`
///
/// Every `*.aif` / `*.aiff` of the directory goes through the encoder. Refusals
/// are outcomes, not failures; a panic is.
#[test]
#[ignore = "needs MDMA_REAL_AIFF_DIR, real files that are not in the repo"]
fn real_files() {
    let dir = std::env::var("MDMA_REAL_AIFF_DIR").expect("MDMA_REAL_AIFF_DIR is set");
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("the directory reads")
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("aif") || e.eq_ignore_ascii_case("aiff"))
        })
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no .aif or .aiff files in {dir}");

    let staging = TempDir::new().unwrap();
    println!(
        "{:<40} {:<9} {:<22} {:>9} {:>9} {:>6} {:>8}",
        "file", "outcome", "reason", "aiff MB", "flac MB", "ratio", "seconds"
    );
    for file in &files {
        let started = Instant::now();
        let result = crate::encode_aiff_to_flac(file, staging.path());
        let seconds = started.elapsed().as_secs_f64();
        let name = file.file_name().unwrap().to_string_lossy();
        let name: String = name.chars().take(40).collect();
        let size = |bytes: u64| bytes as f64 / 1_048_576.0;
        let aiff_mb = size(fs::metadata(file).unwrap().len());
        match result {
            Ok(v) => {
                println!(
                    "{name:<40} {:<9} {:<22} {:>9.2} {:>9.2} {:>6.2} {seconds:>8.1}",
                    "verified",
                    "",
                    aiff_mb,
                    size(v.flac_bytes),
                    v.flac_bytes as f64 / v.source_bytes as f64,
                );
                fs::remove_file(&v.flac_path).unwrap();
            }
            Err(EncodeError::Refused(refusal)) => {
                println!(
                    "{name:<40} {:<9} {:<22} {:>9.2} {:>9} {:>6} {seconds:>8.1}   {}",
                    "refused",
                    format!("{:?}", refusal.reason),
                    aiff_mb,
                    "-",
                    "-",
                    refusal.detail,
                );
            }
            Err(EncodeError::Environment(error)) => {
                println!(
                    "{name:<40} {:<9} {:<22} {:>9.2} {:>9} {:>6} {seconds:>8.1}   {error}",
                    "retry", "Environment", aiff_mb, "-", "-",
                );
            }
        }
        assert_eq!(
            fs::read_dir(staging.path()).unwrap().count(),
            0,
            "staging is clean after {name}"
        );
    }
}
