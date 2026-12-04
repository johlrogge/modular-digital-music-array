//! The render job against a library that folds what it is told and a take store in a tempdir,
//! with the real `flac` and `ffmpeg`: no clock, no sleep, no retry.

use super::testing::{
    counting, cover_hash, decode, id, quiet, samples, take_hash, write_flac, Fixture, BITS,
    CHANNELS, RATE,
};
use super::*;
use audio_transcoder::{Mp3Bitrate, Mp3Settings, PcmQuality};
use pretty_assertions::assert_eq;
use recording_render::GainStage;
use recordings_facts::{
    RecordingArtist, RecordingCover, RecordingDate, RecordingDescription, RecordingGenre,
    RecordingParts, RecordingTitle, TakeFormat, TakeInfo,
};
use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

type Hook = Box<dyn Fn(&RenderProgress) + Send + Sync>;

/// Notes every report of the job, and can call a hook with each.
#[derive(Default)]
struct Recorder {
    seen: Mutex<Vec<RenderProgress>>,
    on: Option<Hook>,
}

impl Recorder {
    fn on(hook: impl Fn(&RenderProgress) + Send + Sync + 'static) -> Self {
        Self {
            on: Some(Box::new(hook)),
            ..Self::default()
        }
    }

    /// The phases reported, in order, each once.
    fn phases(&self) -> Vec<RenderPhase> {
        let mut phases: Vec<RenderPhase> =
            self.seen.lock().unwrap().iter().map(|p| p.phase).collect();
        phases.dedup();
        phases
    }
}

impl Observer for Recorder {
    fn progress(&self, progress: &RenderProgress) {
        self.seen.lock().unwrap().push(progress.clone());
        if let Some(on) = &self.on {
            on(progress);
        }
    }
}

fn started() -> DateTime<Utc> {
    "2026-12-03T10:00:00Z".parse().unwrap()
}

const SHARE: ExportFormat = ExportFormat::RECORDING_DEFAULT;
const MASTER_FLAC: ExportFormat = ExportFormat::Flac(PcmQuality::MASTER);

fn peak(db: f32) -> Normalize {
    Normalize::peak(db).unwrap()
}

fn request(format: ExportFormat, normalize: Normalize) -> Request {
    Request {
        recording: id(),
        format,
        normalize,
    }
}

fn run(job: &RenderJob, request: &Request) -> Result<RenderDone, Ended> {
    job.run(request, started(), &|| false, &Recorder::default())
}

fn run_observed(
    job: &RenderJob,
    request: &Request,
    recorder: &Recorder,
) -> Result<RenderDone, Ended> {
    job.run(request, started(), &|| false, recorder)
}

fn failed(result: Result<RenderDone, Ended>) -> RenderError {
    match result {
        Err(Ended::Failed(error)) => error,
        other => panic!("expected a failure, got {other:?}"),
    }
}

fn the_takes() -> Vec<CanonicalHash> {
    vec![take_hash(1), take_hash(2)]
}

/// The gain, the master key and the samples a render of the fixture under `normalize` must give,
/// worked out here from the parts alone.
fn expected(fixture: &Fixture, normalize: Normalize) -> (Gain, MasterKey, Vec<i32>) {
    let all = fixture.all_samples();
    let largest = all.iter().map(|s| s.unsigned_abs()).max().unwrap();
    let measured = Measurements::from_sample_peak(f64::from(largest) / 32_768.0).unwrap();
    let gain = normalize_gain(&measured, normalize);
    let master = MasterKey::of(&PartsKey::of(&the_takes()), gain.db(), RENDER_VERSION);
    let shape = audio_hash::PcmShape::new(CHANNELS as u8, RATE, BITS).unwrap();
    let mut normalized = all;
    GainStage::new(shape, gain, master.seed()).apply(&mut normalized);
    (gain, master, normalized)
}

/// The file names in `cache/` that are masters of the recording.
fn masters(fixture: &Fixture) -> Vec<String> {
    masters_of(fixture, &id())
}

fn masters_of(fixture: &Fixture, recording: &RecordingId) -> Vec<String> {
    let prefix = TakeLayout::master_prefix(recording);
    fixture
        .cache_names()
        .into_iter()
        .filter(|name| name.starts_with(&prefix))
        .collect()
}

/// What the library holds as the measurements of the recording.
fn measured(fixture: &Fixture) -> Option<RecordingMeasurements> {
    fixture
        .library
        .projection()
        .recording(&id())
        .unwrap()
        .measurements
}

fn measurement_writes(fixture: &Fixture) -> usize {
    fixture
        .library
        .writes()
        .iter()
        .filter(|write| write.keys == ["recordings.measurements"])
        .count()
}

fn state_measurements(fixture: &Fixture, peak: f64, takes: &[CanonicalHash]) {
    let fact = RecordingMeasurements {
        sample_peak: SamplePeak::new(peak).unwrap(),
        parts_key: PartsKey::of(takes),
    };
    fixture
        .library
        .write(Subject::Recording(id()), vec![fact.encode().unwrap()])
        .unwrap();
}

fn title(text: &str) -> RecordingMetadata {
    RecordingMetadata {
        title: Some(RecordingTitle::new(text).unwrap()),
        ..RecordingMetadata::default()
    }
}

/// The tags `ffprobe` reads from a file, by lower-case name.
fn tags(path: &Path) -> HashMap<String, String> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format_tags"])
        .args(["-of", "default=noprint_wrappers=1"])
        .arg(path)
        .output()
        .expect("ffprobe must be on PATH");
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| {
            (
                key.trim_start_matches("TAG:").to_lowercase(),
                value.to_string(),
            )
        })
        .collect()
}

/// The picture ffmpeg finds in a file, if there is one.
fn cover_in(path: &Path, dir: &Path) -> Option<Vec<u8>> {
    let extracted = dir.join("extracted.png");
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-map", "0:v", "-c", "copy", "-frames:v", "1", "-y"])
        .arg(&extracted)
        .status()
        .unwrap();
    status.success().then(|| fs::read(&extracted).unwrap())
}

// ---- the whole job -------------------------------------------------------------------------

#[test]
fn the_export_decodes_to_the_normalized_concatenation_and_carries_its_tags_and_cover() {
    let fixture = Fixture::new();
    let cover = cover_hash(0xcd);
    let image = fixture.hold_cover(&cover);
    // The cover is in the shared store (ADR-042), not under the take store.
    assert_eq!(image.parent(), Some(fixture.covers.dir()));
    assert!(!fixture.layout.cache().join("covers").exists());
    fixture.state(&RecordingMetadata {
        title: Some(RecordingTitle::new("Friday night").unwrap()),
        artist: Some(RecordingArtist::new("DJ Roger").unwrap()),
        genre: Some(RecordingGenre::new("Techno").unwrap()),
        description: Some(RecordingDescription::new("Two hours live").unwrap()),
        cover: Some(RecordingCover(cover)),
        ..RecordingMetadata::default()
    });
    let (gain, master, normalized) = expected(&fixture, peak(-3.0));
    assert!(gain.db() > 10.0, "the parts are quiet: {gain}");

    let done = run(&fixture.job(), &request(SHARE, peak(-3.0))).unwrap();

    assert_eq!(done.recording, id());
    assert_eq!(done.gain, gain);
    assert_eq!(done.clamped, 0);
    assert!(!done.cached);
    assert!(done
        .file_name
        .starts_with(&TakeLayout::export_prefix(&id())));
    assert!(done
        .file_name
        .ends_with(&format!("{}.flac", done.key.hex())));
    let export = fixture.cached(&done.file_name);
    assert_eq!(done.bytes.bytes(), fs::metadata(&export).unwrap().len());
    // The master and the export, and nothing else: no staging file is left.
    let mut names = vec![
        done.file_name.clone(),
        TakeLayout::master_file_name(&id(), &master),
    ];
    names.sort();
    assert_eq!(fixture.cache_names(), names);

    // 44.1 kHz and 16 bits stay as they are under SHARE, so the export is the master sample
    // for sample, which is the parts' samples times the gain with the seeded dither.
    assert_eq!(decode(&export), normalized);
    let tags = tags(&export);
    assert_eq!(tags["title"], "Friday night");
    assert_eq!(tags["artist"], "DJ Roger");
    assert_eq!(tags["genre"], "Techno");
    assert_eq!(tags["comment"], "Two hours live");
    assert_eq!(tags["date"], "2026-03-14", "the day the recorder says");
    let scratch = tempfile::tempdir().unwrap();
    assert_eq!(
        cover_in(&export, scratch.path()),
        Some(fs::read(image).unwrap())
    );
}

#[test]
fn a_none_normalized_flac_export_at_the_master_shape_is_bit_exact_with_the_parts() {
    let fixture = Fixture::new();

    let done = run(&fixture.job(), &request(MASTER_FLAC, Normalize::None)).unwrap();

    assert_eq!(done.gain, Gain::UNITY);
    assert_eq!(done.clamped, 0);
    assert_eq!(
        decode(&fixture.cached(&done.file_name)),
        fixture.all_samples()
    );
    // The master is the parts too.
    let master = MasterKey::of(&PartsKey::of(&the_takes()), 0.0, RENDER_VERSION);
    assert_eq!(
        decode(&fixture.layout.master(&id(), &master)),
        fixture.all_samples()
    );
}

#[test]
fn the_date_stated_wins_over_the_recorders_day() {
    let fixture = Fixture::new();
    fixture.state(&RecordingMetadata {
        date: Some("2026-03-20".parse::<RecordingDate>().unwrap()),
        ..RecordingMetadata::default()
    });
    let done = run(&fixture.job(), &request(SHARE, Normalize::None)).unwrap();
    assert_eq!(tags(&fixture.cached(&done.file_name))["date"], "2026-03-20");
}

#[test]
fn a_recording_with_no_metadata_still_gets_the_day_and_no_cover() {
    let fixture = Fixture::new();
    let done = run(&fixture.job(), &request(SHARE, Normalize::None)).unwrap();
    let export = fixture.cached(&done.file_name);
    let tags = tags(&export);
    assert_eq!(tags["date"], "2026-03-14");
    assert!(!tags.contains_key("title"));
    let scratch = tempfile::tempdir().unwrap();
    assert_eq!(cover_in(&export, scratch.path()), None);
}

#[test]
fn a_render_reports_each_phase_and_counts_frames_up_to_the_recordings_total() {
    let fixture = Fixture::new();
    let recorder = Recorder::default();

    run_observed(&fixture.job(), &request(SHARE, peak(-3.0)), &recorder).unwrap();

    assert_eq!(
        recorder.phases(),
        [
            RenderPhase::Preparing,
            RenderPhase::Measuring,
            RenderPhase::Mastering,
            RenderPhase::Transcoding
        ]
    );
    let seen = recorder.seen.lock().unwrap();
    for phase in [RenderPhase::Measuring, RenderPhase::Mastering] {
        let done: Vec<u64> = seen
            .iter()
            .filter(|p| p.phase == phase)
            .map(|p| p.frames_done)
            .collect();
        assert!(done.windows(2).all(|w| w[0] < w[1]), "{phase:?}: {done:?}");
        assert_eq!(done.last(), Some(&fixture.frames()), "{phase:?}");
    }
    assert!(seen
        .iter()
        .skip(1)
        .all(|p| p.frames_total == fixture.frames()));
    assert!(seen
        .iter()
        .all(|p| p.recording == id() && p.started_at == started()));
}

// ---- keys and the cache --------------------------------------------------------------------

#[test]
fn a_second_identical_request_is_a_cache_hit_that_renders_and_transcodes_nothing() {
    let fixture = Fixture::new();
    let (budget, asked) = counting();
    let job = fixture.job_with(budget);
    let first = run(&job, &request(SHARE, peak(-3.0))).unwrap();
    // The budget is asked once when flac starts and once for ffmpeg's threads.
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    let export = fixture.cached(&first.file_name);
    let (bytes, modified) = (
        fs::read(&export).unwrap(),
        fs::metadata(&export).unwrap().modified().unwrap(),
    );
    let writes = fixture.library.writes().len();
    let recorder = Recorder::default();

    let second = run_observed(&job, &request(SHARE, peak(-3.0)), &recorder).unwrap();

    assert!(second.cached);
    assert_eq!(second.key, first.key);
    assert_eq!(second.file_name, first.file_name);
    assert_eq!(second.bytes, first.bytes);
    assert_eq!(second.gain, first.gain);
    // Nothing was read, rendered or transcoded: no phase but the first, no budget asked, no
    // fact written, and the file is the one that was there.
    assert_eq!(recorder.phases(), [RenderPhase::Preparing]);
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.library.writes().len(), writes);
    assert_eq!(fs::read(&export).unwrap(), bytes);
    assert_eq!(fs::metadata(&export).unwrap().modified().unwrap(), modified);
}

#[test]
fn a_master_that_is_there_is_not_rendered_again_for_another_format_and_the_old_export_goes() {
    let fixture = Fixture::new();
    let job = fixture.job();
    let flac = run(&job, &request(SHARE, peak(-3.0))).unwrap();
    let master = masters(&fixture);
    assert_eq!(master.len(), 1);
    let master_bytes = fs::read(fixture.cached(&master[0])).unwrap();
    let recorder = Recorder::default();

    let mp3 = run_observed(
        &job,
        &request(ExportFormat::Mp3(Mp3Settings::DEFAULT), peak(-3.0)),
        &recorder,
    )
    .unwrap();

    assert!(!mp3.cached);
    assert_ne!(mp3.key, flac.key);
    assert_eq!(
        recorder.phases(),
        [RenderPhase::Preparing, RenderPhase::Transcoding],
        "the master and the measurement were found"
    );
    assert_eq!(masters(&fixture), master);
    assert_eq!(fs::read(fixture.cached(&master[0])).unwrap(), master_bytes);
    // One export per recording: the FLAC is gone, the master stays.
    let mut names = vec![mp3.file_name.clone(), master[0].clone()];
    names.sort();
    assert_eq!(fixture.cache_names(), names);
    assert!(mp3.file_name.ends_with(".mp3"));
}

#[test]
fn another_recordings_export_is_left_alone() {
    let fixture = Fixture::new();
    let other = fixture.cached("00000000-0000-0000-0000-000000000009.abc.flac");
    fs::create_dir_all(fixture.layout.cache()).unwrap();
    fs::write(&other, b"someone else's export").unwrap();

    run(&fixture.job(), &request(SHARE, Normalize::None)).unwrap();

    assert_eq!(fs::read(&other).unwrap(), b"someone else's export");
}

#[test]
fn a_new_master_replaces_the_recordings_older_one_and_leaves_other_recordings_masters() {
    let fixture = Fixture::new();
    let job = fixture.job();
    let other = RecordingId::new(uuid::Uuid::from_u128(9));
    let other_master = fixture.cached(&format!(
        "{}{}.flac",
        TakeLayout::master_prefix(&other),
        "ab".repeat(32)
    ));
    fs::create_dir_all(fixture.layout.cache()).unwrap();
    fs::write(&other_master, b"someone else's master").unwrap();

    run(&job, &request(SHARE, peak(-3.0))).unwrap();
    let (_, first, _) = expected(&fixture, peak(-3.0));
    assert_eq!(
        masters(&fixture),
        [TakeLayout::master_file_name(&id(), &first)]
    );

    run(&job, &request(SHARE, peak(-6.0))).unwrap();
    let (_, second, _) = expected(&fixture, peak(-6.0));
    assert_ne!(first, second);
    assert_eq!(
        masters(&fixture),
        [TakeLayout::master_file_name(&id(), &second)],
        "the first master is gone, the one just made is kept"
    );
    assert_eq!(fs::read(&other_master).unwrap(), b"someone else's master");
    assert_eq!(masters_of(&fixture, &other).len(), 1);
}

#[test]
fn a_master_that_is_there_under_its_new_name_is_a_cache_hit() {
    let fixture = Fixture::new();
    let job = fixture.job();
    let first = run(&job, &request(SHARE, peak(-3.0))).unwrap();
    let master = masters(&fixture);
    assert_eq!(master.len(), 1);
    fs::remove_file(fixture.cached(&first.file_name)).unwrap();
    let recorder = Recorder::default();

    run_observed(&job, &request(SHARE, peak(-3.0)), &recorder).unwrap();

    assert_eq!(
        recorder.phases(),
        [RenderPhase::Preparing, RenderPhase::Transcoding],
        "found <uuid>.master.<key>.flac: not mastered again"
    );
    assert_eq!(masters(&fixture), master);
}

#[test]
fn a_master_under_the_old_name_is_a_miss_and_is_rendered_again_under_the_new_one() {
    let fixture = Fixture::new();
    let (_, key, samples) = expected(&fixture, peak(-3.0));
    fs::create_dir_all(fixture.layout.cache()).unwrap();
    let legacy = fixture.cached(&format!("{}.flac", key.hex()));
    fs::write(&legacy, b"not audio").unwrap();
    let recorder = Recorder::default();

    let done = run_observed(&fixture.job(), &request(SHARE, peak(-3.0)), &recorder).unwrap();

    assert!(recorder.phases().contains(&RenderPhase::Mastering));
    assert_eq!(
        masters(&fixture),
        [TakeLayout::master_file_name(&id(), &key)]
    );
    assert_eq!(decode(&fixture.layout.master(&id(), &key)), samples);
    assert_eq!(decode(&fixture.cached(&done.file_name)), samples);
    assert!(
        legacy.exists(),
        "the start-up sweep removes it, not a render"
    );
}

#[test]
fn each_input_of_the_keys_changes_them_and_nothing_else_does() {
    let fixture = Fixture::new();
    let job = fixture.job();
    let key_of = |format, normalize| run(&job, &request(format, normalize)).unwrap().key;
    let wav = ExportFormat::Wav(PcmQuality::SHARE);
    let mp3 = |bitrate| {
        ExportFormat::Mp3(Mp3Settings {
            bitrate,
            ..Mp3Settings::DEFAULT
        })
    };

    let base = key_of(SHARE, peak(-3.0));
    // Stable: the same request, and another that makes the same output (SHARE and MASTER are
    // the same at 44.1 kHz and 16 bits).
    assert_eq!(key_of(SHARE, peak(-3.0)), base);
    assert_eq!(key_of(MASTER_FLAC, peak(-3.0)), base);

    let others = [
        ("wav", key_of(wav, peak(-3.0))),
        ("mp3 320", key_of(mp3(Mp3Bitrate::K320), peak(-3.0))),
        ("mp3 128", key_of(mp3(Mp3Bitrate::K128), peak(-3.0))),
        ("peak -6", key_of(SHARE, peak(-6.0))),
        ("none", key_of(SHARE, Normalize::None)),
    ];
    for (i, (name, key)) in others.iter().enumerate() {
        assert_ne!(key, &base, "{name}");
        for (other_name, other) in &others[i + 1..] {
            assert_ne!(key, other, "{name} and {other_name}");
        }
    }
    // The wav and the mp3 are made from the master of -3 dB; the last render was of "none", so
    // that is the one master the recording keeps.
    assert_eq!(masters(&fixture).len(), 1);

    // The tags and the cover are in the key, one by one; the same ones again are not.
    let mut previous = key_of(SHARE, peak(-3.0));
    let mut states = |metadata: RecordingMetadata, changes: bool| {
        fixture.state(&metadata);
        let key = key_of(SHARE, peak(-3.0));
        assert_eq!(key != previous, changes, "{metadata:?}");
        previous = key;
    };
    states(title("Friday night"), true);
    states(title("Friday night"), false);
    states(title("Saturday"), true);
    states(
        RecordingMetadata {
            artist: Some(RecordingArtist::new("DJ Roger").unwrap()),
            ..RecordingMetadata::default()
        },
        true,
    );
    states(
        RecordingMetadata {
            genre: Some(RecordingGenre::new("Techno").unwrap()),
            ..RecordingMetadata::default()
        },
        true,
    );
    states(
        RecordingMetadata {
            description: Some(RecordingDescription::new("Two hours").unwrap()),
            ..RecordingMetadata::default()
        },
        true,
    );
    states(
        RecordingMetadata {
            date: Some("2026-03-14".parse().unwrap()),
            ..RecordingMetadata::default()
        },
        false, // the day the recorder said, now stated: the same tag
    );
    states(
        RecordingMetadata {
            date: Some("2026-03-15".parse().unwrap()),
            ..RecordingMetadata::default()
        },
        true,
    );
    let cover = cover_hash(0xcd);
    fixture.hold_cover(&cover);
    states(
        RecordingMetadata {
            cover: Some(RecordingCover(cover)),
            ..RecordingMetadata::default()
        },
        true,
    );
    let other_cover = cover_hash(0xce);
    fixture.hold_cover(&other_cover);
    states(
        RecordingMetadata {
            cover: Some(RecordingCover(other_cover)),
            ..RecordingMetadata::default()
        },
        true,
    );
    assert_eq!(masters(&fixture).len(), 1, "the tags never touch a master");
}

// ---- the measurement -----------------------------------------------------------------------

#[test]
fn the_peak_is_measured_once_and_stated_as_the_importers_fact_for_the_next_export() {
    let fixture = Fixture::new();
    let job = fixture.job();
    assert_eq!(measured(&fixture), None);

    run(&job, &request(SHARE, peak(-3.0))).unwrap();

    let fact = measured(&fixture).expect("the measurement was written");
    assert_eq!(fact.sample_peak.fraction(), 6_000.0 / 32_768.0);
    assert_eq!(fact.parts_key, PartsKey::of(&the_takes()));
    assert_eq!(measurement_writes(&fixture), 1);
    // Derived, not a person's edit: the importer's own source.
    let source = fixture.library.sources().pop().unwrap();
    assert_eq!(source.tool, "mdma-usb");
    assert_eq!(source.origin.kind, "Import");

    // Another target is another master, made from the measurement that is there.
    let recorder = Recorder::default();
    run_observed(&job, &request(SHARE, peak(-6.0)), &recorder).unwrap();
    assert_eq!(measurement_writes(&fixture), 1);
    assert_eq!(
        recorder.phases(),
        [
            RenderPhase::Preparing,
            RenderPhase::Mastering,
            RenderPhase::Transcoding
        ]
    );
}

#[test]
fn a_measurement_of_these_parts_is_trusted_and_not_taken_again() {
    let fixture = Fixture::new();
    // A peak the parts do not have: if it is read from the parts, the gain is not this one.
    state_measurements(&fixture, 0.5, &the_takes());
    let writes = fixture.library.writes().len();

    let done = run(&fixture.job(), &request(SHARE, peak(-3.0))).unwrap();

    let expected = normalize_gain(&Measurements::from_sample_peak(0.5).unwrap(), peak(-3.0));
    assert_eq!(done.gain, expected);
    assert_eq!(fixture.library.writes().len(), writes);
}

#[test]
fn a_stale_measurement_is_taken_again() {
    let fixture = Fixture::new();
    // Measured of other parts: the key of the parts says so.
    state_measurements(&fixture, 0.5, &[take_hash(1)]);
    let (gain, _, _) = expected(&fixture, peak(-3.0));

    let done = run(&fixture.job(), &request(SHARE, peak(-3.0))).unwrap();

    assert_eq!(done.gain, gain, "from the parts, not from the stale fact");
    let fact = measured(&fixture).unwrap();
    assert_eq!(fact.parts_key, PartsKey::of(&the_takes()));
    assert_eq!(fact.sample_peak.fraction(), 6_000.0 / 32_768.0);
}

#[test]
fn a_changed_join_measures_again_and_makes_another_master() {
    let fixture = Fixture::new();
    let job = fixture.job();
    let before = run(&job, &request(SHARE, peak(-3.0))).unwrap();

    // The recording is now its first part alone, whose peak is lower.
    fixture
        .library
        .write(
            Subject::Recording(id()),
            vec![RecordingParts(vec![take_hash(1)]).encode().unwrap()],
        )
        .unwrap();
    let after = run(&job, &request(SHARE, peak(-3.0))).unwrap();

    assert_ne!(after.key, before.key);
    assert_ne!(after.gain, before.gain);
    assert_eq!(measurement_writes(&fixture), 2);
    assert_eq!(
        measured(&fixture).unwrap().parts_key,
        PartsKey::of(&[take_hash(1)])
    );
    assert_eq!(
        masters(&fixture),
        [TakeLayout::master_file_name(
            &id(),
            &MasterKey::of(
                &PartsKey::of(&[take_hash(1)]),
                after.gain.db(),
                RENDER_VERSION
            )
        )],
        "the master of the old join is gone"
    );
    assert_eq!(
        decode(&fixture.cached(&after.file_name)).len(),
        fixture.parts[0].len()
    );
}

#[test]
fn no_normalization_takes_no_measurement() {
    let fixture = Fixture::new();
    // Not even a library that cannot be written gets in the way.
    fixture.library.fail_writes(true);
    let recorder = Recorder::default();

    run_observed(&fixture.job(), &request(SHARE, Normalize::None), &recorder).unwrap();

    assert!(!recorder.phases().contains(&RenderPhase::Measuring));
    assert_eq!(measured(&fixture), None);
}

// ---- cancel --------------------------------------------------------------------------------

/// Run the job, cancelling it as soon as `phase` has begun (`part_way`: has done some of it).
fn cancelled_in(
    fixture: &Fixture,
    phase: RenderPhase,
    part_way: bool,
    request: &Request,
) -> Result<RenderDone, Ended> {
    let flag = Arc::new(AtomicBool::new(false));
    let set = Arc::clone(&flag);
    let recorder = Recorder::on(move |progress| {
        if progress.phase == phase && (!part_way || progress.frames_done > 0) {
            set.store(true, Ordering::SeqCst);
        }
    });
    fixture.job().run(
        request,
        started(),
        &|| flag.load(Ordering::SeqCst),
        &recorder,
    )
}

#[test]
fn a_cancel_while_measuring_leaves_no_file_and_no_fact() {
    let fixture = Fixture::new();
    let result = cancelled_in(
        &fixture,
        RenderPhase::Measuring,
        true,
        &request(SHARE, peak(-3.0)),
    );
    assert_eq!(result, Err(Ended::Cancelled));
    assert_eq!(fixture.cache_names(), Vec::<String>::new());
    assert_eq!(measured(&fixture), None);
}

#[test]
fn a_cancel_while_mastering_stops_flac_and_leaves_no_file() {
    let fixture = Fixture::new();
    let result = cancelled_in(
        &fixture,
        RenderPhase::Mastering,
        true,
        &request(SHARE, peak(-3.0)),
    );
    assert_eq!(result, Err(Ended::Cancelled));
    assert_eq!(fixture.cache_names(), Vec::<String>::new());
    // The measurement was taken and stays: it is true whatever happens to a render.
    assert!(measured(&fixture).is_some());
}

#[test]
fn a_cancel_while_transcoding_leaves_the_master_and_no_export_or_staging_file() {
    let fixture = Fixture::new();
    let result = cancelled_in(
        &fixture,
        RenderPhase::Transcoding,
        false,
        &request(SHARE, peak(-3.0)),
    );
    assert_eq!(result, Err(Ended::Cancelled));
    let names = fixture.cache_names();
    assert_eq!(names, masters(&fixture), "only the whole master: {names:?}");
    assert_eq!(names.len(), 1);

    // The next request starts from that master and finishes.
    let recorder = Recorder::default();
    let done = run_observed(&fixture.job(), &request(SHARE, peak(-3.0)), &recorder).unwrap();
    assert!(!done.cached);
    assert_eq!(
        recorder.phases(),
        [RenderPhase::Preparing, RenderPhase::Transcoding]
    );
}

#[test]
fn a_cancel_before_any_work_does_nothing_but_prepare_the_cache() {
    let fixture = Fixture::new();
    let result = fixture.job().run(
        &request(SHARE, peak(-3.0)),
        started(),
        &|| true,
        &Recorder::default(),
    );
    assert_eq!(result, Err(Ended::Cancelled));
    assert_eq!(fixture.cache_names(), Vec::<String>::new());
}

// ---- refusals ------------------------------------------------------------------------------

#[test]
fn a_wav_with_a_cover_is_a_typed_error_before_any_work() {
    let fixture = Fixture::new();
    let cover = cover_hash(0xcd);
    fixture.hold_cover(&cover);
    fixture.state(&RecordingMetadata {
        cover: Some(RecordingCover(cover)),
        ..RecordingMetadata::default()
    });
    let recorder = Recorder::default();

    let error = failed(run_observed(
        &fixture.job(),
        &request(ExportFormat::Wav(PcmQuality::SHARE), peak(-3.0)),
        &recorder,
    ));

    assert_eq!(
        error,
        RenderError::CoverUnsupported {
            format: "wav".to_string()
        }
    );
    // Neither measured nor mastered: the hours were not spent on a file that cannot be made.
    assert_eq!(recorder.phases(), [RenderPhase::Preparing]);
    assert_eq!(fixture.cache_names(), Vec::<String>::new());
    assert_eq!(measured(&fixture), None);
}

#[test]
fn a_wav_too_large_for_its_size_fields_is_the_typed_too_large_error() {
    // The job's pre-flight is the transcoder's: a master of 2 billion frames of stereo 16 bits
    // is 8 GB, which a WAV cannot hold. (The error is what is asked here, not the size of a
    // fixture.)
    let source = SourceAudio {
        ext: "flac".to_string(),
        sample_rate: Some(RATE),
        bit_depth: Some(BITS),
        duration: None,
        channels: Some(CHANNELS as u16),
        frames: Some(2_000_000_000),
    };
    let error = preflight(
        &ExportFormat::Wav(PcmQuality::MASTER),
        &source,
        &Cover::None,
    )
    .unwrap_err();
    let Ended::Failed(error) = transcoder_ended(error) else {
        panic!("expected a failure");
    };
    assert!(
        matches!(&error, RenderError::TooLarge { format, .. } if format == "wav"),
        "{error}"
    );
    // FLAC has no such limit.
    assert!(preflight(&MASTER_FLAC, &source, &Cover::None).is_ok());
}

#[test]
fn a_recording_nobody_stated_is_not_found() {
    let fixture = Fixture::new();
    let other = RecordingId::new(uuid::Uuid::from_u128(1));
    let error = failed(run(
        &fixture.job(),
        &Request {
            recording: other,
            ..request(SHARE, Normalize::None)
        },
    ));
    assert_eq!(error, RenderError::RecordingNotFound { id: other });
}

#[test]
fn a_recording_with_no_parts_has_nothing_to_render() {
    let fixture = Fixture::with_parts(vec![]);
    let error = failed(run(&fixture.job(), &request(SHARE, Normalize::None)));
    assert_eq!(error, RenderError::NoParts);
}

fn state_take(fixture: &Fixture, n: u8, change: impl FnOnce(&mut TakeInfo)) {
    let hash = take_hash(n);
    let path = fixture.layout.take(&hash, StoredAs::Flac);
    let mut info = TakeInfo {
        stored: StoredAs::Flac,
        stored_bytes: fs::metadata(&path).unwrap().len(),
        encoded_from: None,
        pcm_hash: Some(audio_hash::pcm_hash(&path).unwrap()),
        format: Some(TakeFormat {
            channels: CHANNELS as u16,
            sample_rate: RATE,
            bits_per_sample: u16::from(BITS),
        }),
        frames: Some((fixture.parts[usize::from(n) - 1].len() / CHANNELS) as u64),
        refusal: None,
    };
    change(&mut info);
    fixture
        .library
        .write(Subject::Content(hash), vec![info.encode().unwrap()])
        .unwrap();
}

#[test]
fn a_part_that_cannot_be_rendered_from_is_named_with_the_reason() {
    let reasons =
        |fixture: &Fixture| match failed(run(&fixture.job(), &request(SHARE, Normalize::None))) {
            RenderError::PartNotReady { take, reason } => (take, reason),
            other => panic!("expected PartNotReady, got {other:?}"),
        };

    let wav = Fixture::new();
    state_take(&wav, 2, |info| info.stored = StoredAs::Wav);
    let (take, reason) = reasons(&wav);
    assert_eq!(take, take_hash(2));
    assert!(reason.contains("WAV"), "{reason}");

    let unidentified = Fixture::new();
    state_take(&unidentified, 1, |info| info.pcm_hash = None);
    let (take, reason) = reasons(&unidentified);
    assert_eq!(take, take_hash(1));
    assert!(reason.contains("not identified"), "{reason}");

    let gone = Fixture::new();
    fs::remove_file(gone.layout.take(&take_hash(2), StoredAs::Flac)).unwrap();
    let (take, reason) = reasons(&gone);
    assert_eq!(take, take_hash(2));
    assert!(reason.contains("not in the take store"), "{reason}");

    let unstated = Fixture::new();
    unstated
        .library
        .write(
            Subject::Recording(id()),
            vec![RecordingParts(vec![take_hash(1), take_hash(9)])
                .encode()
                .unwrap()],
        )
        .unwrap();
    let (take, reason) = reasons(&unstated);
    assert_eq!(take, take_hash(9));
    assert!(reason.contains("no facts"), "{reason}");
}

#[test]
fn a_recording_whose_blob_is_missing_is_not_rendered_nor_served_from_its_cached_export() {
    // A recording whose audio was freed (purged) and not yet restored: the render must refuse,
    // and say which part, whether or not an export of it was made before.
    let fixture = Fixture::new();
    let job = fixture.job();
    let first = run(&job, &request(SHARE, Normalize::None)).unwrap();
    assert!(!first.cached);
    assert!(fixture.cached(&first.file_name).is_file());

    fs::remove_file(fixture.layout.take(&take_hash(1), StoredAs::Flac)).unwrap();
    let error = failed(run(&job, &request(SHARE, Normalize::None)));
    let RenderError::PartNotReady { take, reason } = error else {
        panic!("expected PartNotReady, got {error:?}");
    };
    assert_eq!(take, take_hash(1));
    assert!(reason.contains("not in the take store"), "{reason}");
}

#[test]
fn parts_that_are_not_the_audio_recorded_for_them_are_unrenderable_and_nothing_is_written() {
    let fixture = Fixture::new();
    // The library holds the other part's audio hash for the first.
    let other = audio_hash::pcm_hash(&fixture.layout.take(&take_hash(2), StoredAs::Flac)).unwrap();
    state_take(&fixture, 1, |info| info.pcm_hash = Some(other));

    let error = failed(run(&fixture.job(), &request(SHARE, Normalize::None)));

    let RenderError::Unrenderable { message } = error else {
        panic!("expected Unrenderable, got {error:?}");
    };
    assert!(message.contains("the recording has"), "{message}");
    assert_eq!(masters(&fixture), Vec::<String>::new());
}

#[test]
fn a_cover_the_node_does_not_hold_is_named() {
    let fixture = Fixture::new();
    let cover = cover_hash(0xcd);
    fixture.state(&RecordingMetadata {
        cover: Some(RecordingCover(cover.clone())),
        ..RecordingMetadata::default()
    });
    let error = failed(run(&fixture.job(), &request(SHARE, Normalize::None)));
    assert_eq!(error, RenderError::CoverNotFound { hash: cover });
}

#[test]
fn a_library_that_is_down_is_the_error_with_its_text() {
    let fixture = Fixture::new();
    fixture.library.fail_reads(true);
    let error = failed(run(&fixture.job(), &request(SHARE, Normalize::None)));
    assert_eq!(
        error,
        RenderError::Library {
            message: "the library is down".into()
        }
    );
    fixture.library.fail_reads(false);
    fixture.library.fail_writes(true);
    let error = failed(run(&fixture.job(), &request(SHARE, peak(-3.0))));
    assert_eq!(
        error,
        RenderError::Library {
            message: "the library is down".into()
        }
    );
    assert_eq!(
        masters(&fixture),
        Vec::<String>::new(),
        "no master after it"
    );
}

#[test]
fn an_unusable_flac_is_the_machines_error_and_leaves_nothing() {
    let fixture = Fixture::new();
    let job = fixture.job().with_flac_binary("/nonexistent/flac");
    let error = failed(run(&job, &request(SHARE, Normalize::None)));
    let RenderError::Environment { message } = error else {
        panic!("expected Environment, got {error:?}");
    };
    assert!(message.contains("flac"), "{message}");
    assert_eq!(fixture.cache_names(), Vec::<String>::new());
}

// ---- the cache directory -------------------------------------------------------------------

#[test]
fn what_killed_runs_left_in_the_cache_is_swept_at_the_start_and_the_rest_is_not() {
    let fixture = Fixture::new();
    let cache = fixture.layout.cache();
    fs::create_dir_all(&cache).unwrap();
    for name in [
        ".abc.flac.12-0.rendering",
        ".uuid.hash.12-0.exporting.flac",
        "keep.flac",
        ".hidden",
    ] {
        fs::write(cache.join(name), b"x").unwrap();
    }

    run(&fixture.job(), &request(SHARE, Normalize::None)).unwrap();

    let names = fixture.cache_names();
    assert!(names.contains(&"keep.flac".to_string()));
    assert!(names.contains(&".hidden".to_string()));
    assert!(!names
        .iter()
        .any(|n| n.ends_with(".rendering") || n.contains(".exporting.")));
}

#[test]
fn the_staging_name_of_an_export_is_hidden_unique_and_ends_in_the_real_extension() {
    let cache = Path::new("/music/recordings/cache");
    let a = staging_name(cache, "u.k.mp3");
    let b = staging_name(cache, "u.k.mp3");
    assert_ne!(a, b);
    for staged in [&a, &b] {
        let name = staged.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with(".u.k."), "{name}");
        assert!(name.ends_with(".exporting.mp3"), "{name}");
        assert_eq!(staged.parent(), Some(cache));
    }
}

#[test]
fn a_cache_that_is_not_there_is_made() {
    let fixture = Fixture::new();
    assert!(!fixture.layout.cache().exists());
    run(&fixture.job(), &request(SHARE, Normalize::None)).unwrap();
    assert!(fixture.layout.cache().is_dir());
}

#[test]
fn the_fixtures_parts_are_quiet_with_the_peaks_the_tests_rely_on() {
    let part = samples(100, 1, 4_000);
    assert_eq!(part.len(), 200);
    assert_eq!(part.iter().map(|s| s.unsigned_abs()).max(), Some(4_000));
    let dir = tempfile::tempdir().unwrap();
    write_flac(&dir.path().join("a.flac"), &part);
    assert_eq!(decode(&dir.path().join("a.flac")), part);
    assert_eq!((quiet())()(), CpuBudget::Quiet);
}

// ---- the supervisor ------------------------------------------------------------------------

mod supervisor {
    use super::*;
    use crate::exclusion::{Job, JobSlot};
    use crate::import::testing::{two_recordings, Rig};
    use crate::import::worker::StepHook;
    use crate::import::{Aborted, Step};
    use crate::render::worker::{ProgressHook, RenderSupervisor};
    use background_priority::read;
    use pretty_assertions::assert_eq;
    use recordings_protocol::{
        ImportError, ImportStatus, RecordingsRequest, RecordingsResponse, RenderStatus,
    };
    use std::sync::mpsc;
    use std::time::Duration;

    const LONG: Duration = Duration::from_secs(60);

    fn supervisor(fixture: &Fixture, slot: &Arc<JobSlot>) -> RenderSupervisor {
        RenderSupervisor::new(Arc::new(fixture.job()), Arc::clone(slot))
    }

    fn start(supervisor: &RenderSupervisor, format: ExportFormat) -> RecordingsResponse {
        supervisor.handle(RecordingsRequest::StartRender {
            recording: id(),
            format,
            normalize: peak(-3.0),
        })
    }

    fn status(supervisor: &RenderSupervisor, request: RecordingsRequest) -> RenderStatus {
        match supervisor.handle(request) {
            RecordingsResponse::RenderStatus { status } => status,
            other => panic!("expected a status, got {other:?}"),
        }
    }

    fn current(supervisor: &RenderSupervisor) -> RenderStatus {
        status(supervisor, RecordingsRequest::GetRenderStatus)
    }

    fn running(response: RecordingsResponse) -> RenderProgress {
        match response {
            RecordingsResponse::RenderStatus {
                status: RenderStatus::Running(progress),
            } => progress,
            other => panic!("expected the render to be running, got {other:?}"),
        }
    }

    fn refused(response: RecordingsResponse) -> RenderError {
        match response {
            RecordingsResponse::RenderRefused { error } => error,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    /// Holds the render at the first report of `phase` that has frames done, until the test
    /// lets it go.
    struct Hold {
        at: RenderPhase,
        closed: AtomicBool,
        entered: Mutex<mpsc::Sender<()>>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl ProgressHook for Hold {
        fn reached(&self, progress: &RenderProgress) {
            if progress.phase == self.at
                && progress.frames_done > 0
                && !self.closed.swap(true, Ordering::SeqCst)
            {
                self.entered.lock().unwrap().send(()).unwrap();
                self.release.lock().unwrap().recv().unwrap();
            }
        }
    }

    fn hold(at: RenderPhase) -> (Arc<Hold>, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered) = mpsc::channel();
        let (release_tx, release) = mpsc::channel();
        let hold = Arc::new(Hold {
            at,
            closed: AtomicBool::new(false),
            entered: Mutex::new(entered_tx),
            release: Mutex::new(release),
        });
        (hold, entered, release_tx)
    }

    #[test]
    fn nothing_has_run_until_a_render_starts() {
        let fixture = Fixture::new();
        let supervisor = supervisor(&fixture, &Arc::default());
        assert_eq!(current(&supervisor), RenderStatus::Idle);
    }

    #[test]
    fn start_answers_at_once_with_the_render_running_and_the_work_ends_in_a_finished_status() {
        let fixture = Fixture::new();
        let slot = Arc::<JobSlot>::default();
        let supervisor = supervisor(&fixture, &slot);

        let started = running(start(&supervisor, SHARE));
        assert_eq!(started.recording, id());
        assert_eq!(started.phase, RenderPhase::Preparing);

        assert!(slot.wait_until_free(LONG));
        let RenderStatus::Finished(done) = current(&supervisor) else {
            panic!("expected Finished, got {:?}", current(&supervisor));
        };
        assert!(fixture.cached(&done.file_name).is_file());
        assert!(!done.cached);
        // The status stays until the next render starts, which finds the file.
        assert!(matches!(current(&supervisor), RenderStatus::Finished(_)));
        running(start(&supervisor, SHARE));
        assert!(slot.wait_until_free(LONG));
        let RenderStatus::Finished(again) = current(&supervisor) else {
            panic!("expected Finished");
        };
        assert!(again.cached);
        assert_eq!(again.key, done.key);
    }

    #[test]
    fn a_render_that_fails_ends_in_a_failed_status_with_its_typed_error() {
        let fixture = Fixture::new();
        let slot = Arc::<JobSlot>::default();
        let supervisor = supervisor(&fixture, &slot);
        let unknown = RecordingId::new(uuid::Uuid::from_u128(1));

        running(supervisor.handle(RecordingsRequest::StartRender {
            recording: unknown,
            format: SHARE,
            normalize: Normalize::None,
        }));
        assert!(slot.wait_until_free(LONG));

        let RenderStatus::Failed { error, progress } = current(&supervisor) else {
            panic!("expected Failed");
        };
        assert_eq!(error, RenderError::RecordingNotFound { id: unknown });
        assert_eq!(progress.unwrap().recording, unknown);
    }

    #[test]
    fn a_second_start_while_one_runs_is_refused_and_so_is_an_import_and_the_status_counts_frames() {
        let fixture = Fixture::new();
        let rig = Rig::new(&two_recordings());
        let (hold, entered, release) = hold(RenderPhase::Mastering);
        let supervisor =
            RenderSupervisor::new(Arc::new(fixture.job()), Arc::clone(&rig.slot)).with_hook(hold);
        running(start(&supervisor, SHARE));
        entered.recv().unwrap();

        assert_eq!(
            refused(start(&supervisor, SHARE)),
            RenderError::AlreadyRunning
        );
        let imports = rig.supervisor();
        assert_eq!(
            imports.handle(RecordingsRequest::StartImport { device: None }),
            RecordingsResponse::Error {
                error: ImportError::RenderRunning
            }
        );
        assert_eq!(
            imports.handle(RecordingsRequest::GetImportStatus),
            RecordingsResponse::ImportStatus {
                status: ImportStatus::Idle
            }
        );
        let RenderStatus::Running(progress) = current(&supervisor) else {
            panic!("expected Running");
        };
        assert_eq!(progress.phase, RenderPhase::Mastering);
        assert_eq!(progress.frames_total, fixture.frames());
        assert!(progress.frames_done > 0 && progress.frames_done <= fixture.frames());

        release.send(()).unwrap();
        assert!(rig.slot.wait_until_free(LONG));
        assert!(matches!(current(&supervisor), RenderStatus::Finished(_)));
        // The import that was refused is not started by the end of the render, and can be.
        assert!(matches!(
            imports.handle(RecordingsRequest::StartImport { device: None }),
            RecordingsResponse::ImportStatus {
                status: ImportStatus::Running(_)
            }
        ));
        assert!(rig.control.wait_until_idle(LONG));
    }

    /// Holds the import at the encode of its first take, until the test lets it go.
    struct HoldImport {
        closed: AtomicBool,
        entered: Mutex<mpsc::Sender<()>>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl StepHook for HoldImport {
        fn reached(&self, step: Step, _take: &str) -> Result<(), Aborted> {
            if step == Step::Encoded && !self.closed.swap(true, Ordering::SeqCst) {
                self.entered.lock().unwrap().send(()).unwrap();
                self.release.lock().unwrap().recv().unwrap();
            }
            Ok(())
        }
    }

    #[test]
    fn a_render_is_refused_while_an_import_runs_and_can_start_when_it_has_ended() {
        let fixture = Fixture::new();
        let rig = Rig::new(&two_recordings());
        let (entered_tx, entered) = mpsc::channel();
        let (release_tx, release) = mpsc::channel();
        let imports = rig.supervisor().with_hook(Arc::new(HoldImport {
            closed: AtomicBool::new(false),
            entered: Mutex::new(entered_tx),
            release: Mutex::new(release),
        }));
        let renders = supervisor(&fixture, &rig.slot);
        assert!(matches!(
            imports.handle(RecordingsRequest::StartImport { device: None }),
            RecordingsResponse::ImportStatus {
                status: ImportStatus::Running(_)
            }
        ));
        entered.recv().unwrap();

        assert_eq!(refused(start(&renders, SHARE)), RenderError::ImportRunning);
        assert_eq!(current(&renders), RenderStatus::Idle, "it did not start");
        assert_eq!(rig.slot.running(), Some(Job::Import));

        release_tx.send(()).unwrap();
        assert!(rig.control.wait_until_idle(LONG));
        assert!(rig.slot.wait_until_free(LONG));
        running(start(&renders, SHARE));
        assert!(rig.slot.wait_until_free(LONG));
        assert!(matches!(current(&renders), RenderStatus::Finished(_)));
    }

    #[test]
    fn a_stop_ends_the_render_part_way_and_leaves_nothing_under_a_key() {
        let fixture = Fixture::new();
        let slot = Arc::<JobSlot>::default();
        let (hold, entered, release) = hold(RenderPhase::Mastering);
        let supervisor = supervisor(&fixture, &slot).with_hook(hold);
        running(start(&supervisor, SHARE));
        entered.recv().unwrap();

        // A stop is a request: the render is still running until it sees it.
        assert!(matches!(
            status(&supervisor, RecordingsRequest::StopRender),
            RenderStatus::Running(_)
        ));
        release.send(()).unwrap();
        assert!(slot.wait_until_free(LONG));

        let RenderStatus::Stopped(progress) = current(&supervisor) else {
            panic!("expected Stopped, got {:?}", current(&supervisor));
        };
        assert_eq!(progress.phase, RenderPhase::Mastering);
        assert!(progress.frames_done < fixture.frames());
        assert_eq!(fixture.cache_names(), Vec::<String>::new());

        // A new render is not stopped by the old request.
        running(start(&supervisor, SHARE));
        assert!(slot.wait_until_free(LONG));
        assert!(matches!(current(&supervisor), RenderStatus::Finished(_)));
    }

    #[test]
    fn stopping_with_nothing_running_changes_nothing_and_stops_no_later_render() {
        let fixture = Fixture::new();
        let slot = Arc::<JobSlot>::default();
        let supervisor = supervisor(&fixture, &slot);
        assert_eq!(
            status(&supervisor, RecordingsRequest::StopRender),
            RenderStatus::Idle
        );
        running(start(&supervisor, SHARE));
        assert!(slot.wait_until_free(LONG));
        assert!(matches!(current(&supervisor), RenderStatus::Finished(_)));
        assert!(matches!(
            status(&supervisor, RecordingsRequest::StopRender),
            RenderStatus::Finished(_)
        ));
    }

    /// Reads the thread's priority, at every report.
    #[derive(Default)]
    struct ReadPriority(Mutex<Vec<(String, i32, Option<i64>)>>);

    impl ProgressHook for ReadPriority {
        fn reached(&self, _: &RenderProgress) {
            self.0.lock().unwrap().push((
                std::thread::current().name().unwrap_or("").to_string(),
                read::nice(),
                read::ioprio(),
            ));
        }
    }

    #[test]
    fn the_render_and_its_flac_run_at_nice_19_and_the_idle_io_class_and_the_caller_does_not() {
        let fixture = Fixture::new();
        let slot = Arc::<JobSlot>::default();
        let tools = tempfile::tempdir().unwrap();
        let nice_log = tools.path().join("flac-nice");
        // A flac that writes its own nice value, and is the real one for the rest.
        let flac = lossless_encoder::testing::script(
            tools.path(),
            &format!(
                "if [ \"$1\" = \"--version\" ]; then exec flac --version; fi\nnice > '{}'\nexec flac \"$@\"",
                nice_log.display()
            ),
        );
        let reader = Arc::new(ReadPriority::default());
        let job = fixture.job().with_flac_binary(flac);
        let supervisor =
            RenderSupervisor::new(Arc::new(job), Arc::clone(&slot)).with_hook(reader.clone());
        let mine = (read::nice(), read::ioprio());

        running(start(&supervisor, SHARE));
        assert!(slot.wait_until_free(LONG));
        assert!(matches!(current(&supervisor), RenderStatus::Finished(_)));

        let seen = reader.0.lock().unwrap();
        assert!(!seen.is_empty());
        for (thread, nice, ioprio) in seen.iter() {
            assert_eq!(thread, "usb-render");
            assert_eq!(*nice, 19, "{thread}");
            if let Some(ioprio) = ioprio {
                assert_eq!(*ioprio, read::IDLE);
            }
        }
        assert_eq!(fs::read_to_string(&nice_log).unwrap().trim(), "19");
        assert_eq!((read::nice(), read::ioprio()), mine);
    }

    #[test]
    fn a_job_that_panics_is_a_failed_status_and_frees_the_slot() {
        let fixture = Fixture::new();
        let slot = Arc::<JobSlot>::default();
        let job = fixture.job_with(Box::new(|| panic!("the budget broke")));
        let supervisor = RenderSupervisor::new(Arc::new(job), Arc::clone(&slot));

        running(start(&supervisor, SHARE));
        assert!(slot.wait_until_free(LONG));

        let RenderStatus::Failed { error, .. } = current(&supervisor) else {
            panic!("expected Failed");
        };
        assert_eq!(
            error,
            RenderError::Environment {
                message: "the render thread panicked".into()
            }
        );
        assert_eq!(slot.running(), None);
    }

    #[test]
    fn a_request_that_is_not_about_a_render_is_refused() {
        let fixture = Fixture::new();
        let supervisor = supervisor(&fixture, &Arc::default());
        assert!(matches!(
            refused(supervisor.handle(RecordingsRequest::GetImportStatus)),
            RenderError::Environment { .. }
        ));
    }
}
