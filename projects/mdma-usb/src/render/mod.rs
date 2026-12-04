//! The render job: one recording as a file in the format asked for (ADR-039 §7, §9).
//!
//! A two-stage cached job in `cache/` of the take store, every step of which is idempotent:
//!
//! 1. **Resolve.** The recording's parts in chain order, with the path of each in the take store
//!    and the PcmHash the take store proved for it, and its metadata and cover.
//! 2. **Measure.** The sample peak of the parts, once per set of parts: the fact
//!    `recordings.measurements` says it and of which parts (`PartsKey`), so a later export reuses
//!    it and a changed join measures again. Not taken at all for `Normalize::None`.
//! 3. **Master.** The parts joined, with the gain `normalize_gain` asks for, as a FLAC named by
//!    the recording and the [`MasterKey`] (the parts, the gain, the renderer's version). A master
//!    that is there is not made again; once it is made or found, the recording's other masters
//!    are deleted (one master per recording, #172).
//! 4. **Export.** The master transcoded by `audio_transcoder` to the format, with the tags and
//!    cover, as a file named by the [`ExportKey`] (the master, the format's resolved shape, the
//!    tags, the cover, the transcoder's version). An export that is there ends the job at once.
//!    It is always transcoded, whatever the master already is: that is how the tags and the
//!    cover get in. The export of the recording that it replaces is deleted; the master stays.
//!
//! No file appears under a key but whole (written beside it under a temporary name and renamed),
//! and a cancel, an error or a panic leaves nothing under one. [`recording_render::sweep`] and
//! [`sweep_exports`] clear what a killed run left.
//!
//! The job runs on a thread at the lowest CPU and I/O priority ([`worker`]); the `flac` and
//! `ffmpeg` it starts run so too, with threads from the CPU budget that playback decides.

pub mod worker;

#[cfg(test)]
pub mod testing;
#[cfg(test)]
mod tests;

use crate::import::library::{LibraryError, RecordingsLibrary};
use audio_transcoder::{
    key_token, preflight, transcode_with, Cover, ExportFormat, ExportMetadata, SourceAudio,
    TranscodeOptions, TranscoderError, OUTPUT_VERSION,
};
use chrono::{DateTime, Utc};
use lossless_encoder::{CpuBudget, Encoder};
use music_facts::Subject;
use music_primitives::{CanonicalHash, PcmHash, RecordingId};
use playback_primitives::{normalize_gain, Gain, Measurements, Normalize};
use recording_render::{Plan, RenderError as AudioError, Renderer, RENDER_VERSION};
use recordings_facts::{
    ExportKey, MasterKey, PartsKey, RecordingMeasurements, RecordingMetadata, RecordingsFact,
    SamplePeak, StoredAs, TakeLayout,
};
use recordings_protocol::{RenderDone, RenderError, RenderPhase, RenderProgress};
use std::fs::{self, File};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use storage_primitives::ByteSize;

/// What a render is asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub recording: RecordingId,
    pub format: ExportFormat,
    pub normalize: Normalize,
}

/// How much of the machine the work of one run may take, asked when `flac` and ffmpeg start
/// (playback decides: one core while music plays).
pub type Budget = Arc<dyn Fn() -> CpuBudget + Send + Sync>;

/// Makes the [`Budget`] of one run, so that each run's first decision is logged.
pub type BudgetFactory = Box<dyn Fn() -> Budget + Send + Sync>;

/// Told how far the job has come.
pub trait Observer: Sync {
    fn progress(&self, progress: &RenderProgress);
}

/// Why a job ended before it was done.
#[derive(Debug, PartialEq)]
pub enum Ended {
    /// The `cancel` it was given said so. Nothing is under a key that was not before.
    Cancelled,
    Failed(RenderError),
}

impl From<RenderError> for Ended {
    fn from(error: RenderError) -> Self {
        Ended::Failed(error)
    }
}

/// Renders recordings: the library it reads and writes facts of, the take store whose `cache/`
/// holds the files, and how much of the machine it may take.
pub struct RenderJob {
    library: Arc<dyn RecordingsLibrary>,
    layout: TakeLayout,
    budget: BudgetFactory,
    /// The `flac` to encode with; the one on PATH if none.
    flac: Option<PathBuf>,
}

/// The parts of a recording as the take store holds them, and what goes into the file.
struct Resolved {
    /// The content hash of each take, in chain order.
    takes: Vec<CanonicalHash>,
    /// The file of each take and the PcmHash proved for it.
    parts: Vec<(PathBuf, PcmHash)>,
    /// With the date the recorder's clock says when none is stated.
    metadata: RecordingMetadata,
    cover: Cover,
    measurements: Option<RecordingMeasurements>,
}

impl RenderJob {
    pub fn new(
        library: Arc<dyn RecordingsLibrary>,
        layout: TakeLayout,
        budget: BudgetFactory,
    ) -> Self {
        Self {
            library,
            layout,
            budget,
            flac: None,
        }
    }

    /// Encode with this `flac` binary (a test's stand-in).
    #[cfg(test)]
    pub fn with_flac_binary(mut self, flac: impl Into<PathBuf>) -> Self {
        self.flac = Some(flac.into());
        self
    }

    fn renderer(&self, budget: &Budget) -> Renderer {
        let budget = Arc::clone(budget);
        let encoder = match &self.flac {
            Some(path) => Encoder::with_flac_binary(path),
            None => Encoder::new(),
        };
        Renderer::with_encoder(encoder.with_budget(move || budget()))
    }

    /// Do the job, to the end or until `cancel` says so (asked between blocks of audio and
    /// while ffmpeg runs). `observer` is told the phase and the frames done, out of the
    /// recording's frames.
    pub fn run(
        &self,
        request: &Request,
        started_at: DateTime<Utc>,
        cancel: &dyn Fn() -> bool,
        observer: &dyn Observer,
    ) -> Result<RenderDone, Ended> {
        let id = request.recording;
        let report = |phase, done, total| {
            observer.progress(&RenderProgress {
                recording: id,
                format: request.format,
                normalize: request.normalize,
                phase,
                frames_done: done,
                frames_total: total,
                started_at,
            })
        };
        report(RenderPhase::Preparing, 0, 0);
        let budget = (self.budget)();
        let cache = self.layout.cache();
        prepare_cache(&cache)?;

        let resolved = self.resolve(id)?;
        let plan = Plan::of(&resolved.parts).map_err(audio_ended)?;
        let total = plan.frames();
        // What the master is, for the format to resolve against and the size to be checked.
        let shape = plan.format();
        let source = SourceAudio {
            ext: "flac".to_string(),
            sample_rate: Some(shape.sample_rate()),
            bit_depth: Some(shape.bits_per_sample()),
            duration: None,
            channels: Some(u16::from(shape.channels())),
            frames: Some(total),
        };
        // Before the hours of work: what the format cannot hold is known now.
        preflight(&request.format, &source, &resolved.cover).map_err(transcoder_ended)?;
        check(cancel)?;

        let parts_key = PartsKey::of(&resolved.takes);
        let (gain, sample_peak) = match request.normalize {
            Normalize::None => (Gain::UNITY, None),
            Normalize::Peak { .. } => {
                let measurements =
                    self.measurements(id, &resolved, &parts_key, &plan, cancel, &report)?;
                (
                    normalize_gain(&measurements, request.normalize),
                    Some(measurements.sample_peak),
                )
            }
        };

        let master_key = MasterKey::of(&parts_key, gain.db(), RENDER_VERSION);
        let export_key = ExportKey::of(
            &master_key,
            &key_token(&request.format, &source),
            &resolved.metadata,
            OUTPUT_VERSION,
        );
        let extension = request.format.extension();
        let file_name = TakeLayout::export_file_name(&id, &export_key, extension);
        let export_path = cache.join(&file_name);
        let done = |bytes: u64, clamped: u64, cached: bool| RenderDone {
            recording: id,
            format: request.format,
            normalize: request.normalize,
            key: export_key.clone(),
            file_name: file_name.clone(),
            bytes: ByteSize::new(bytes),
            gain,
            sample_peak,
            clamped,
            cached,
        };

        if export_path.is_file() {
            drop_superseded(&cache, &id, &file_name);
            return Ok(done(file_len(&export_path)?, 0, true));
        }

        let master_path = self.layout.master(&id, &master_key);
        let mut clamped = 0;
        if !master_path.is_file() {
            check(cancel)?;
            report(RenderPhase::Mastering, 0, total);
            let rendered = self
                .renderer(&budget)
                .render_normalized_observed(
                    &plan,
                    &master_path,
                    gain,
                    master_key.seed(),
                    cancel,
                    &mut |frames| report(RenderPhase::Mastering, frames, total),
                )
                .map_err(audio_ended)?;
            clamped = rendered.clamped;
            if clamped > 0 {
                tracing::warn!(
                    recording = %id, %gain, clamped,
                    "the gain stage clamped samples: a normalizing gain should never"
                );
            }
        }
        // One master per recording: the older ones are of no use to the next render.
        drop_superseded_masters(&cache, &id, &TakeLayout::master_file_name(&id, &master_key));

        check(cancel)?;
        report(RenderPhase::Transcoding, 0, total);
        let staged = Staged(staging_name(&cache, &file_name));
        let options = TranscodeOptions {
            threads: Some(budget().threads()),
            low_priority: true,
            cancel: Some(cancel),
        };
        transcode_with(
            &master_path,
            &staged.0,
            &request.format,
            &export_metadata(&resolved.metadata),
            &source,
            &resolved.cover,
            &options,
        )
        .map_err(transcoder_ended)?;
        publish(&staged.0, &export_path)?;
        drop_superseded(&cache, &id, &file_name);
        Ok(done(file_len(&export_path)?, clamped, false))
    }

    /// The recording's parts, in order, with where each is held and what it must hold; its
    /// metadata and cover.
    fn resolve(&self, id: RecordingId) -> Result<Resolved, RenderError> {
        let info = self
            .library
            .list_recordings()
            .map_err(library_error)?
            .into_iter()
            .find(|recording| recording.id == id)
            .ok_or(RenderError::RecordingNotFound { id })?;
        if info.parts.is_empty() {
            return Err(RenderError::NoParts);
        }
        let mut takes = Vec::with_capacity(info.parts.len());
        let mut parts = Vec::with_capacity(info.parts.len());
        for part in &info.parts {
            let not_ready = |reason: &str| RenderError::PartNotReady {
                take: part.take.clone(),
                reason: reason.to_string(),
            };
            match part.stored {
                Some(StoredAs::Flac) => {}
                Some(StoredAs::Wav) => {
                    return Err(not_ready("it is held as a WAV, not converted to FLAC"))
                }
                None => return Err(not_ready("the library holds no facts about it")),
            }
            let pcm_hash = part
                .pcm_hash
                .clone()
                .ok_or_else(|| not_ready("its audio was not identified"))?;
            let path = self.layout.take(&part.take, StoredAs::Flac);
            if !path.is_file() {
                return Err(not_ready("its file is not in the take store"));
            }
            takes.push(part.take.clone());
            parts.push((path, pcm_hash));
        }
        let cover = match &info.metadata.cover {
            Some(cover) => {
                let held = self
                    .layout
                    .cover_paths(&cover.0)
                    .into_iter()
                    .map(|(_, path)| path)
                    .find(|path| path.is_file());
                match held {
                    Some(path) => Cover::File(path),
                    None => {
                        return Err(RenderError::CoverNotFound {
                            hash: cover.0.clone(),
                        })
                    }
                }
            }
            None => Cover::None,
        };
        let mut metadata = info.metadata.clone();
        metadata.date = info.date();
        Ok(Resolved {
            takes,
            parts,
            metadata,
            cover,
            measurements: info.measurements.clone(),
        })
    }

    /// What was measured of these parts: the fact if it is of these parts, else the parts are
    /// read for their sample peak and the fact is written (as the importer's own, since it is
    /// derived and not a person's edit) for the next export.
    fn measurements(
        &self,
        id: RecordingId,
        resolved: &Resolved,
        parts_key: &PartsKey,
        plan: &Plan,
        cancel: &dyn Fn() -> bool,
        report: &dyn Fn(RenderPhase, u64, u64),
    ) -> Result<Measurements, Ended> {
        let unreadable = |e: playback_primitives::PlaybackError| RenderError::Unrenderable {
            message: format!("the measured peak is not a peak: {e}"),
        };
        if let Some(known) = resolved
            .measurements
            .as_ref()
            .filter(|known| known.is_current(parts_key))
        {
            return Ok(
                Measurements::from_sample_peak(known.sample_peak.fraction()).map_err(unreadable)?
            );
        }
        let total = plan.frames();
        report(RenderPhase::Measuring, 0, total);
        let measured = plan
            .measure_observed(cancel, &mut |frames| {
                report(RenderPhase::Measuring, frames, total)
            })
            .map_err(audio_ended)?;
        let sample_peak =
            SamplePeak::new(measured.sample_peak).map_err(|e| RenderError::Unrenderable {
                message: e.to_string(),
            })?;
        let fact = RecordingMeasurements {
            sample_peak,
            parts_key: parts_key.clone(),
        }
        .encode()
        .map_err(|e| RenderError::Library {
            message: e.to_string(),
        })?;
        self.library
            .write(Subject::Recording(id), vec![fact])
            .map_err(library_error)?;
        Ok(measured)
    }
}

fn check(cancel: &dyn Fn() -> bool) -> Result<(), Ended> {
    if cancel() {
        Err(Ended::Cancelled)
    } else {
        Ok(())
    }
}

fn library_error(error: LibraryError) -> RenderError {
    RenderError::Library {
        message: error.to_string(),
    }
}

fn environment(what: &str, error: impl std::fmt::Display) -> RenderError {
    RenderError::Environment {
        message: format!("{what}: {error}"),
    }
}

/// What a failed render of the parts says: the machine's, or the parts'.
fn audio_ended(error: AudioError) -> Ended {
    match error {
        AudioError::Cancelled => Ended::Cancelled,
        AudioError::NoParts => RenderError::NoParts.into(),
        error if error.is_environment() => RenderError::Environment {
            message: error.to_string(),
        }
        .into(),
        error => RenderError::Unrenderable {
            message: error.to_string(),
        }
        .into(),
    }
}

/// What a failed transcode says. A failed ffmpeg is the machine's, like a missing one: its input
/// is the master this job has just made or found, never the person's file, so there is nothing
/// about the parts for asking again to change.
fn transcoder_ended(error: TranscoderError) -> Ended {
    match error {
        TranscoderError::Cancelled => Ended::Cancelled,
        TranscoderError::CoverUnsupported(format) => RenderError::CoverUnsupported {
            format: format.to_string(),
        }
        .into(),
        TranscoderError::TooLarge { format, size } => RenderError::TooLarge {
            format: format.to_string(),
            size,
        }
        .into(),
        error @ (TranscoderError::FfmpegNotFound
        | TranscoderError::Io(_)
        | TranscoderError::FfmpegFailed(_)) => RenderError::Environment {
            message: error.to_string(),
        }
        .into(),
    }
}

/// The tags of the file: what the recording is called and described as, and the day. Every field
/// of the metadata is named, so that a field added to it does not compile until this decides
/// whether it is a tag (and `ExportKey::of`, which reads the same fields, is changed with it).
fn export_metadata(metadata: &RecordingMetadata) -> ExportMetadata {
    let RecordingMetadata {
        title,
        artist,
        genre,
        date,
        description,
        // The cover is the image beside the tags, not a tag: the job passes it as `Cover::File`.
        cover: _,
    } = metadata;
    ExportMetadata {
        title: title.as_ref().map(ToString::to_string),
        artist: artist.as_ref().map(ToString::to_string),
        genre: genre.as_ref().map(ToString::to_string),
        date: date.map(|date| date.to_string()),
        comment: description.as_ref().map(ToString::to_string),
        ..ExportMetadata::default()
    }
}

fn file_len(path: &Path) -> Result<u64, RenderError> {
    fs::metadata(path)
        .map(|meta| meta.len())
        .map_err(|e| environment(&path.display().to_string(), e))
}

/// `cache/`, made if it is not there, with what runs that were killed left in it removed. Only
/// one job runs at a time, so what is left there is nobody's.
fn prepare_cache(cache: &Path) -> Result<(), RenderError> {
    let fail = |e| environment(&format!("cannot prepare {}", cache.display()), e);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(cache)
        .map_err(fail)?;
    recording_render::sweep(cache).map_err(fail)?;
    sweep_exports(cache).map_err(fail)?;
    Ok(())
}

/// Between the dot and the extension of an export that is not whole yet.
const STAGING_MARK: &str = ".exporting.";

/// Remove the temporary files of exports that were killed before they were whole; how many.
pub fn sweep_exports(cache: &Path) -> std::io::Result<usize> {
    let mut removed = 0;
    for entry in fs::read_dir(cache)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') && name.contains(STAGING_MARK) {
            fs::remove_file(entry.path())?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// Where an export is written until it is whole: beside its name (one file system, so the rename
/// is atomic), hidden, never the same twice, and ending in the real extension, which is how
/// ffmpeg tells the container.
fn staging_name(cache: &Path, file_name: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (stem, extension) = file_name.rsplit_once('.').unwrap_or((file_name, ""));
    cache.join(format!(
        ".{stem}.{}-{}{STAGING_MARK}{extension}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// A temporary file, removed on drop: after the rename there is nothing left to remove, and on
/// every error, cancel and panic the partial file goes.
struct Staged(PathBuf);

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Make `staged` the file `export_path`, whole and on disk.
fn publish(staged: &Path, export_path: &Path) -> Result<(), RenderError> {
    let fail = |e| environment(&export_path.display().to_string(), e);
    File::open(staged)
        .and_then(|file| file.sync_all())
        .map_err(fail)?;
    fs::rename(staged, export_path).map_err(fail)?;
    let dir = export_path.parent().unwrap_or_else(|| Path::new("."));
    File::open(dir).and_then(|dir| dir.sync_all()).map_err(fail)
}

/// One export per recording: remove the other exports of `recording` from `cache/`, the ones the
/// file `keep` replaces. The masters stay (they have their own rule,
/// [`drop_superseded_masters`]). A file that cannot be removed is a warning, not the render's
/// failure: the export is made.
fn drop_superseded(cache: &Path, recording: &RecordingId, keep: &str) {
    let masters = TakeLayout::master_prefix(recording);
    remove_others(
        cache,
        &TakeLayout::export_prefix(recording),
        |name| name != keep && !name.starts_with(&masters),
        "an export",
    );
}

/// One master per recording: remove the other masters of `recording` from `cache/`, the ones the
/// file `keep` replaces. An export that was made from one is a file of its own and stays.
fn drop_superseded_masters(cache: &Path, recording: &RecordingId, keep: &str) {
    remove_others(
        cache,
        &TakeLayout::master_prefix(recording),
        |name| name != keep,
        "a master",
    );
}

/// Remove the files of `cache/` that start with `prefix` and that `superseded` says go. A file
/// that cannot be removed is a warning.
fn remove_others(cache: &Path, prefix: &str, superseded: impl Fn(&str) -> bool, what: &str) {
    let Ok(entries) = fs::read_dir(cache) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(prefix) && superseded(&name) {
            if let Err(e) = fs::remove_file(entry.path()) {
                tracing::warn!(file = %name, error = %e, "cannot remove a superseded {what}");
            }
        }
    }
}
