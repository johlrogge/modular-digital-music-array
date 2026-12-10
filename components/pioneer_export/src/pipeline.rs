//! ADR-045's pipeline, steps 1 to 6: [`plan`] (preflight, with its warnings and estimates, for
//! the caller to show before anything is downloaded), then [`build_stick`] (stage, add, build,
//! and only then touch the stick, report).
//!
//! The stick is touched only after `build()` has succeeded in memory. From then on a failure (or
//! a crash) leaves a half-written stick: the old `PIONEER/` and `Contents/` may be gone. A
//! marker file, [`INCOMPLETE_MARKER`], is written before the first destructive step and removed
//! after the last, so the next run knows the folders are MDMA's to replace, and the failure is
//! reported as [`StickError::Incomplete`].

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use audio_hash::AiffPcmLayout;
use audio_transcoder::{pcm_output_size, ExportFormat, PcmQuality, SourceAudio};
use cdj_media::anlz::Envelope;
use cdj_media::export::{ExportBuilder, Waveform};
use cdj_media::layout::export_pdb_path;
use cdj_media::pdb::TrackId;
use library_ipc_protocol::ContentHash;
pub use storage_primitives::fs::FsKind;
use storage_primitives::fs::{fs_kind, FreeSpace};
use storage_primitives::ByteSize;
use thiserror::Error;

use crate::aiff_pcm::AiffAudio;
use crate::analysis::{envelope_of, WaveformError};
use crate::artwork::artwork_jpeg;
use crate::key::KeyNotation;
use crate::mapping::{export_date, map_track};
use crate::model::{Day, SkipReason, Skipped, StickPlaylist, StickTrack};

/// The directory under the stick's root where audio is staged.
pub const STAGING_DIR: &str = ".mdma-cdj-staging";

/// Written to the stick's root before the first destructive step and removed after the last.
pub const INCOMPLETE_MARKER: &str = ".mdma-cdj-incomplete";
/// The exact bytes of the marker; a file of that name with other content is not ours.
const INCOMPLETE_MARKER_CONTENT: &[u8] =
    b"MDMA is writing a CDJ export here; run again with --replace\n";

/// What `build_stick` replaces, and nothing else.
const OWNED_DIRS: [&str; 2] = ["PIONEER", "Contents"];

/// The sample rates the CDJ-2000/NXS plays.
const RATES: [u32; 2] = [44_100, 48_000];

/// Room for what cdj-media writes besides audio: `export.pdb` and one `.DAT` and `.EXT` per
/// track (a generous bound).
const PDB_BASE_BYTES: u64 = 1 << 20;
const ANLZ_BYTES_PER_TRACK: u64 = 256 << 10;

/// What the pipeline asks the system; replaceable in tests.
#[derive(Clone)]
pub struct Probes {
    pub free_space: FreeSpace,
    pub filesystem: Arc<dyn Fn(&Path) -> FsKind + Send + Sync>,
}

impl Probes {
    /// The real system: `statvfs` and `statfs`.
    pub fn system() -> Self {
        Self {
            free_space: Arc::new(storage_primitives::fs::available_bytes),
            filesystem: Arc::new(|path| fs_kind(path).unwrap_or(FsKind::Unknown)),
        }
    }
}

/// What to do about a root that is not (known to be) vfat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsPolicy {
    /// Refuse (the Pi).
    Refuse,
    /// Warn (the laptop).
    Warn,
}

/// How a stick is built.
#[derive(Clone)]
pub struct StickOptions {
    /// Replace the `PIONEER/` and `Contents/` of an earlier export.
    pub replace: bool,
    /// Check and plan; write nothing.
    pub dry_run: bool,
    pub fs_policy: FsPolicy,
    /// The date of a track the library has no date added for; also the analysis date of all
    /// (the export builder's date).
    pub today: Day,
    pub probes: Probes,
    /// Analyse each staged file into a waveform envelope (one more read of the file); without,
    /// every waveform is flat.
    pub waveforms: bool,
    /// Turn each track's cover into the stick's artwork; without, no track has any.
    pub artwork: bool,
    /// How the keys are spelled on the stick.
    pub key_notation: KeyNotation,
}

/// A track could not be put at the path the pipeline gave it.
#[derive(Debug, Error)]
#[error("{0}")]
pub struct StageError(pub String);

/// A track that could not be staged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageFailure {
    pub track: String,
    pub reason: String,
}

#[derive(Debug, Error)]
pub enum StickError {
    #[error("{0} is not a directory")]
    RootNotADirectory(PathBuf),
    #[error("{root} is on a {found} file system; the CDJ-2000 reads FAT32 (vfat) only")]
    NotVfat { root: PathBuf, found: FsKind },
    #[error("{0} already on the stick; give --replace to replace it (the players' history on the stick is lost)")]
    ExistingStick(String),
    #[error("{0} on the stick is not an export MDMA can recognise (there is no PIONEER/rekordbox/export.pdb), so it is left alone even with --replace; move it away first")]
    NotAnExport(String),
    #[error("not enough free space on the stick: need at least {needed}, {free} free")]
    NotEnoughSpace { needed: ByteSize, free: ByteSize },
    #[error("nothing to export: no track is left")]
    NothingToExport,
    #[error("{} track(s) could not be staged:{}", .0.len(), staged_failures(.0))]
    StageFailed(Vec<StageFailure>),
    #[error("the export does not build: {0}")]
    Build(String),
    #[error("cannot write the export: {0}")]
    Write(String),
    /// A step after the first destructive one failed.
    #[error("the stick is incomplete ({0}); run again with --replace")]
    Incomplete(Box<StickError>),
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
}

fn staged_failures(failures: &[StageFailure]) -> String {
    failures
        .iter()
        .map(|f| format!("\n  {}: {}", f.track, f.reason))
        .collect()
}

fn io_error(context: impl Into<String>) -> impl FnOnce(io::Error) -> StickError {
    let context = context.into();
    move |source| StickError::Io { context, source }
}

/// A track whose waveform is flat although waveforms were asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaveformFailure {
    pub track: String,
    pub reason: String,
}

/// What became of the waveforms of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaveformSummary {
    /// Switched off (`--no-waveforms`): every track is flat.
    Off,
    /// Tracks with a waveform from their audio, and those that fell back to a flat one.
    Analysed {
        analysed: usize,
        failures: Vec<WaveformFailure>,
    },
}

impl Default for WaveformSummary {
    fn default() -> Self {
        Self::Analysed {
            analysed: 0,
            failures: Vec::new(),
        }
    }
}

impl WaveformSummary {
    /// The tracks that fell back to a flat waveform, with the reasons.
    pub fn failures(&self) -> &[WaveformFailure] {
        match self {
            Self::Off => &[],
            Self::Analysed { failures, .. } => failures,
        }
    }

    fn count_analysed(&mut self) {
        if let Self::Analysed { analysed, .. } = self {
            *analysed += 1;
        }
    }

    fn count_failure(&mut self, track: String, reason: String) {
        if let Self::Analysed { failures, .. } = self {
            failures.push(WaveformFailure { track, reason });
        }
    }
}

/// A track whose cover could not become artwork.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtworkFailure {
    pub track: String,
    pub reason: String,
}

/// What became of the artwork of a run. A track without a cover is neither counted nor a failure.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArtworkSummary {
    /// Covers are turned into artwork (not `--no-artwork`).
    pub enabled: bool,
    /// Tracks that have artwork.
    pub set: usize,
    /// Tracks whose cover could not be decoded or encoded; they have no artwork.
    pub failures: Vec<ArtworkFailure>,
}

/// What a run did, or with `dry_run` would do.
#[derive(Debug, Clone, Default)]
pub struct StickReport {
    pub dry_run: bool,
    /// Tracks on the stick (with `dry_run`: tracks to stage, before any is skipped).
    pub tracks: usize,
    pub playlists: usize,
    /// Playlist entries asked for, and how many of them were of a track already counted.
    pub playlist_entries: usize,
    pub duplicates: usize,
    /// Entries left out because their track was skipped.
    pub entries_dropped: usize,
    /// The audio written (with `dry_run`: the estimate), in bytes.
    pub audio_bytes: u64,
    /// The files cdj-media wrote, and their bytes.
    pub export_files: usize,
    pub export_bytes: u64,
    /// An existing `PIONEER/` and `Contents/` was (with `dry_run`: would be) replaced.
    pub replaced: bool,
    /// What the run needs at most (estimated), and what was free.
    pub needed_bytes: u64,
    pub free_bytes: Option<u64>,
    pub skipped: Vec<Skipped>,
    /// Hot cues that became memory cues, cues past the end that were dropped, and grids left
    /// out for not being 4/4.
    pub hot_to_memory: usize,
    pub dropped_cues: usize,
    pub grids_dropped: usize,
    /// Tracks whose tempo is the library's BPM alone (no beat grid).
    pub tempo_only: usize,
    /// How the waveforms came out.
    pub waveforms: WaveformSummary,
    /// How the artwork came out.
    pub artwork: ArtworkSummary,
    /// How the keys are (with `dry_run`: would be) spelled.
    pub key_notation: KeyNotation,
    /// What the preflight found worth saying. [`Plan::warnings`] shows them before the
    /// download; the `Display` of the report leaves them out.
    pub warnings: Vec<String>,
}

impl fmt::Display for StickReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (verb, lead) = if self.dry_run {
            ("Would write", "[dry-run] ")
        } else {
            ("Wrote", "")
        };
        writeln!(
            f,
            "{lead}{verb} {} tracks and {} playlists ({} entries, {} of them a track already in an earlier playlist), {:.1} MB of audio.",
            self.tracks,
            self.playlists,
            self.playlist_entries,
            self.duplicates,
            self.audio_bytes as f64 / 1e6
        )?;
        if self.dry_run {
            let free = self.free_bytes.map_or("unknown".to_string(), |b| {
                format!("{:.1} MB", b as f64 / 1e6)
            });
            writeln!(
                f,
                "{lead}Needs up to about {:.1} MB, {free} free.",
                self.needed_bytes as f64 / 1e6
            )?;
        } else {
            writeln!(
                f,
                "{} export files, {:.1} MB.",
                self.export_files,
                self.export_bytes as f64 / 1e6
            )?;
        }
        if self.replaced {
            writeln!(
                f,
                "{lead}An existing PIONEER/ and Contents/ {}.",
                if self.dry_run {
                    "would be replaced"
                } else {
                    "were replaced"
                }
            )?;
        }
        if !self.skipped.is_empty() {
            writeln!(f, "{} track(s) skipped.", self.skipped.len())?;
        }
        if self.entries_dropped > 0 {
            writeln!(
                f,
                "{} playlist entries dropped for skipped tracks.",
                self.entries_dropped
            )?;
        }
        if self.hot_to_memory > 0 {
            writeln!(
                f,
                "{} hot cues beyond the three slots A to C became memory cues.",
                self.hot_to_memory
            )?;
        }
        if self.dropped_cues > 0 {
            writeln!(f, "{} cues at or past the end dropped.", self.dropped_cues)?;
        }
        if self.grids_dropped > 0 {
            writeln!(
                f,
                "{} beat grid(s) left out (not 4/4); those tracks have no grid.",
                self.grids_dropped
            )?;
        }
        if self.tempo_only > 0 {
            writeln!(
                f,
                "{} track(s) have a BPM but no beat grid; the players show the BPM.",
                self.tempo_only
            )?;
        }
        if !self.artwork.enabled {
            writeln!(f, "No artwork (--no-artwork).")?;
        } else if !self.dry_run {
            writeln!(
                f,
                "{} track(s) have artwork, {} cover(s) could not be used.",
                self.artwork.set,
                self.artwork.failures.len()
            )?;
        }
        match &self.waveforms {
            WaveformSummary::Off => writeln!(f, "Waveforms are flat (--no-waveforms).")?,
            WaveformSummary::Analysed { analysed, failures } if !self.dry_run => writeln!(
                f,
                "{analysed} track(s) have a waveform from their audio, {} fell back to a flat one.",
                failures.len()
            )?,
            WaveformSummary::Analysed { .. } => {}
        }
        writeln!(
            f,
            "Keys are spelled in {} notation (--key-notation).",
            self.key_notation
        )?;
        if !self.dry_run {
            writeln!(f, "Eject the stick properly before unplugging it.")?;
        }
        Ok(())
    }
}

/// What `build_stick` is going to do, after the preflight: show its warnings first.
pub struct Plan<'a> {
    selection: &'a [StickPlaylist],
    root: PathBuf,
    unique: Vec<&'a StickTrack>,
    options: StickOptions,
    report: StickReport,
}

impl Plan<'_> {
    /// What the preflight found worth saying (a root that is not vfat or not a mount point, an
    /// incomplete earlier export, sizes that are only estimates), to show before any download.
    pub fn warnings(&self) -> &[String] {
        &self.report.warnings
    }

    /// The numbers known before staging: tracks, playlists, estimates, free space.
    pub fn report(&self) -> &StickReport {
        &self.report
    }
}

/// The first occurrence of each track over the playlists, by content hash, and the number of
/// playlist entries.
fn unique_tracks(selection: &[StickPlaylist]) -> (Vec<&StickTrack>, usize) {
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    let mut entries = 0;
    for track in selection.iter().flat_map(|playlist| &playlist.tracks) {
        entries += 1;
        if seen.insert(track.hash()) {
            unique.push(track);
        }
    }
    (unique, entries)
}

/// The bytes the AIFF of `track` will take at the least and at the most: two channels, at 16
/// bits and at the depth the transcoder resolves (16 for a lossy source, else 24, since the
/// source's depth is not known here). `None` when the length or rate is unknown.
fn estimate_bytes(track: &StickTrack) -> Option<(u64, u64)> {
    let info = &track.info;
    let ext = info
        .blob_path
        .as_deref()
        .and_then(|p| Path::new(p).extension())
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_string();
    let source = SourceAudio {
        ext,
        sample_rate: info.audio.sample_rate.map(|rate| rate.value()),
        bit_depth: None,
        duration: info.length_ms().map(std::time::Duration::from_millis),
        channels: Some(2),
        frames: None,
    };
    let format = ExportFormat::Aiff(PcmQuality::CDJ);
    let most = pcm_output_size(&format, &source)?.bytes();
    let sixteen = SourceAudio {
        bit_depth: Some(16),
        ..source
    };
    let least = pcm_output_size(&format, &sixteen)?.bytes().min(most);
    Some((least, most))
}

/// Whether anything, a dangling symlink included, is at `path`.
fn is_there(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// Whether `path` is the marker MDMA writes: a regular file (not a directory, a symlink or a
/// dangling link) with exactly [`INCOMPLETE_MARKER_CONTENT`].
fn is_incomplete_marker(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| meta.is_file())
        && fs::read(path).is_ok_and(|bytes| bytes == INCOMPLETE_MARKER_CONTENT)
}

/// Warn when `root` is not a mount point: it is on the same device as its parent.
fn not_a_mount_point(root: &Path) -> bool {
    let Ok(root) = root.canonicalize() else {
        return false;
    };
    let (Some(parent), Ok(own)) = (root.parent(), root.metadata()) else {
        return false;
    };
    parent.metadata().is_ok_and(|up| up.dev() == own.dev())
}

/// Step 1. Everything that can be refused is refused here, before anything is written, and what
/// is worth saying is collected as warnings.
pub fn plan<'a>(
    selection: &'a [StickPlaylist],
    root: &Path,
    options: &StickOptions,
) -> Result<Plan<'a>, StickError> {
    if !root.is_dir() {
        return Err(StickError::RootNotADirectory(root.to_path_buf()));
    }
    let (unique, entries) = unique_tracks(selection);
    let mut report = StickReport {
        dry_run: options.dry_run,
        playlists: selection.len(),
        playlist_entries: entries,
        duplicates: entries - unique.len(),
        key_notation: options.key_notation,
        artwork: ArtworkSummary {
            enabled: options.artwork,
            ..ArtworkSummary::default()
        },
        waveforms: if options.waveforms {
            WaveformSummary::default()
        } else {
            WaveformSummary::Off
        },
        ..StickReport::default()
    };

    let kind = (options.probes.filesystem)(root);
    if kind != FsKind::Vfat {
        if options.fs_policy == FsPolicy::Refuse {
            return Err(StickError::NotVfat {
                root: root.to_path_buf(),
                found: kind,
            });
        }
        report.warnings.push(match kind {
            FsKind::Unknown => format!(
                "cannot tell which file system {} is on; the CDJ-2000 reads FAT32 (vfat) only",
                root.display()
            ),
            other => format!(
                "{} is on a {other} file system; the CDJ-2000 reads FAT32 (vfat) only",
                root.display()
            ),
        });
    }
    if not_a_mount_point(root) {
        report.warnings.push(format!(
            "{} is on the same file system as its parent directory, so it is not a mount point; is the stick mounted there?",
            root.display()
        ));
    }

    // Only an export that is recognisably one is replaced: a `Contents/` that is the user's own
    // is never deleted, with or without --replace.
    let existing: Vec<&str> = OWNED_DIRS
        .into_iter()
        .filter(|name| is_there(&root.join(name)))
        .collect();
    if !existing.is_empty() {
        let names = existing
            .iter()
            .map(|name| format!("{name}/"))
            .collect::<Vec<_>>()
            .join(" and ");
        let is_export = export_pdb_path().under(root).is_file();
        let incomplete = is_incomplete_marker(&root.join(INCOMPLETE_MARKER));
        if !is_export && !incomplete {
            return Err(StickError::NotAnExport(names));
        }
        if !options.replace {
            let verb = if existing.len() == 1 { "is" } else { "are" };
            return Err(StickError::ExistingStick(format!("{names} {verb}")));
        }
        if incomplete {
            report.warnings.push(
                "the stick holds an incomplete export of an earlier run; it is replaced".into(),
            );
        }
        report.replaced = true;
    }

    // The old content is deleted only after the build, so while the audio is staged both
    // are on the stick: the new content must fit in what is free now. Sources of unknown depth
    // are 16 or 24 bits: refuse only what cannot fit at 16, warn when 24 might not.
    let mut unknown = 0;
    let (mut least, mut most) = (0u64, 0u64);
    for track in &unique {
        match estimate_bytes(track) {
            Some((low, high)) => {
                least += low;
                most += high;
            }
            None => unknown += 1,
        }
    }
    if unknown > 0 {
        report.warnings.push(format!(
            "the size of {unknown} track(s) is unknown; the free space check leaves them out"
        ));
    }
    let overhead =
        PDB_BASE_BYTES + ANLZ_BYTES_PER_TRACK * u64::try_from(unique.len()).unwrap_or(u64::MAX);
    report.audio_bytes = most;
    report.needed_bytes = most + overhead;
    match (options.probes.free_space)(root) {
        Ok(free) => {
            report.free_bytes = Some(free.bytes());
            if free.bytes() < least + overhead {
                return Err(StickError::NotEnoughSpace {
                    needed: ByteSize::new(least + overhead),
                    free,
                });
            }
            if free.bytes() < most + overhead {
                report.warnings.push(format!(
                    "the stick may not have room if the tracks are 24-bit: up to {:.1} MB needed, {:.1} MB free",
                    (most + overhead) as f64 / 1e6,
                    free.bytes() as f64 / 1e6
                ));
            }
        }
        Err(e) => report.warnings.push(format!(
            "cannot read the free space of {}: {e}",
            root.display()
        )),
    }

    if is_there(&root.join(STAGING_DIR)) {
        let tense = if options.dry_run {
            "would be removed"
        } else {
            "is removed"
        };
        report.warnings.push(format!(
            "a leftover {STAGING_DIR}/ from an earlier run {tense}"
        ));
    }
    Ok(Plan {
        selection,
        root: root.to_path_buf(),
        unique,
        options: options.clone(),
        report,
    })
}

/// Removes the staging directory when dropped, so a panic in `stage` leaves none behind.
struct StagingGuard(PathBuf);

impl StagingGuard {
    /// Remove it now, and say whether that failed.
    fn finish(&self) -> io::Result<()> {
        remove_dir_if_there(&self.0)
    }
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        let _ = remove_dir_if_there(&self.0);
    }
}

/// Do what `plan` planned: stage the audio with `stage(track, path)`, build, write.
///
/// `stage` must write the track's AIFF (plain, 44.1 or 48 kHz, 16 or 24 bits) at `path`, which
/// is under `<root>/.mdma-cdj-staging/`: by download or a local transcode. It is asked once per
/// distinct track, whatever the number of playlists the track is in.
///
/// A track whose written file the players cannot take (another rate, 4 GiB or more, refused by
/// cdj-media) is skipped and reported. A track that cannot be staged fails the run before the
/// stick is touched. Only `PIONEER/` and `Contents/` are ever deleted, and only of a recognised
/// export, with `options.replace`. With `options.dry_run` nothing is written.
///
/// With `options.waveforms` each staged file is read once more into a waveform envelope. A track
/// whose analysis fails, or whose envelope cdj-media refuses, goes on the stick with a flat
/// waveform and is listed in [`StickReport::waveforms`]; it never fails the run.
pub fn build_stick(
    plan: Plan<'_>,
    stage: impl FnMut(&StickTrack, &Path) -> Result<(), StageError>,
) -> Result<StickReport, StickError> {
    build_stick_with(plan, stage, &envelope_of)
}

/// How a staged file becomes an envelope; replaceable in tests.
type Analyse<'a> = &'a dyn Fn(&Path, &AiffPcmLayout) -> Result<Envelope, WaveformError>;

fn build_stick_with(
    plan: Plan<'_>,
    mut stage: impl FnMut(&StickTrack, &Path) -> Result<(), StageError>,
    analyse: Analyse<'_>,
) -> Result<StickReport, StickError> {
    let Plan {
        selection,
        root,
        unique,
        options,
        mut report,
    } = plan;
    if options.dry_run {
        report.tracks = unique.len();
        return Ok(report);
    }

    let staging = root.join(STAGING_DIR);
    remove_dir_if_there(&staging)
        .map_err(io_error(format!("cannot remove {}", staging.display())))?;
    let guard = StagingGuard(staging.clone());
    execute(
        selection,
        &unique,
        &root,
        &staging,
        &options,
        &mut stage,
        analyse,
        &mut report,
    )?;
    // Only after a success is a failure to remove the staging directory an error.
    guard
        .finish()
        .map_err(io_error(format!("cannot remove {}", staging.display())))?;
    Ok(report)
}

fn remove_dir_if_there(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// A staged and added track: its id, and the bytes of its audio.
struct Added {
    id: TrackId,
    audio_bytes: u64,
}

/// Read the staged file, map the track and add it to the builder.
fn add_staged(
    builder: &mut ExportBuilder,
    track: &StickTrack,
    path: &Path,
    today: Day,
    notation: KeyNotation,
    analyse: Analyse<'_>,
    report: &mut StickReport,
) -> Result<Added, SkipReason> {
    let (audio, layout) =
        AiffAudio::read_with_layout(path).map_err(|e| SkipReason::BadAudio(e.to_string()))?;
    if !RATES.contains(&audio.sample_rate) {
        return Err(SkipReason::UnsupportedRate(audio.sample_rate));
    }
    if !matches!(audio.depth, 16 | 24) {
        return Err(SkipReason::UnsupportedDepth(audio.depth));
    }
    let mut mapped = map_track(track, &audio, today, notation)?;
    let waveforms = !matches!(report.waveforms, WaveformSummary::Off);
    let mut analysed = false;
    // Why the track is flat although waveforms were asked for.
    let mut failure: Option<String> = None;
    if waveforms {
        // A track without an envelope still goes on the stick, with a flat waveform.
        match analyse(path, &layout) {
            Ok(envelope) => {
                mapped.track.waveform = Waveform::Envelope(envelope);
                analysed = true;
            }
            Err(e) => failure = Some(e.to_string()),
        }
    }
    // A cover that cannot be used leaves the track without artwork; it never fails the run.
    let mut artwork_failure: Option<String> = None;
    if report.artwork.enabled {
        if let Some(cover) = &track.cover {
            match artwork_jpeg(cover) {
                Ok(jpeg) => mapped.track.artwork = Some(jpeg),
                Err(e) => artwork_failure = Some(e.to_string()),
            }
        }
    }
    let has_artwork = mapped.track.artwork.is_some();
    let id = match builder.add_track(mapped.track.clone()) {
        Ok(id) => id,
        // cdj-media refused the envelope: try again flat. A refusal for another reason
        // is the same again, and the track is skipped.
        Err(e) if analysed => {
            analysed = false;
            failure = Some(format!("cdj-media refused the envelope: {e}"));
            mapped.track.waveform = Waveform::Flat;
            builder
                .add_track(mapped.track)
                .map_err(|e| SkipReason::Refused(e.to_string()))?
        }
        Err(e) => return Err(SkipReason::Refused(e.to_string())),
    };
    // Counted only once the builder has taken the track.
    if analysed {
        report.waveforms.count_analysed();
    } else if let Some(reason) = failure {
        report.waveforms.count_failure(track.display_name(), reason);
    }
    if has_artwork {
        report.artwork.set += 1;
    }
    if let Some(reason) = artwork_failure {
        report.artwork.failures.push(ArtworkFailure {
            track: track.display_name(),
            reason,
        });
    }
    report.tempo_only += usize::from(mapped.notes.tempo_only);
    report.hot_to_memory += mapped.notes.hot_to_memory;
    report.dropped_cues += mapped.notes.dropped_cues;
    report.grids_dropped += usize::from(mapped.notes.grid_dropped);
    Ok(Added {
        id,
        audio_bytes: audio.file_size,
    })
}

/// Steps 2 to 5: stage, add, build, then touch the stick.
#[allow(clippy::too_many_arguments)]
fn execute(
    selection: &[StickPlaylist],
    unique: &[&StickTrack],
    root: &Path,
    staging: &Path,
    options: &StickOptions,
    stage: &mut impl FnMut(&StickTrack, &Path) -> Result<(), StageError>,
    analyse: Analyse<'_>,
    report: &mut StickReport,
) -> Result<(), StickError> {
    fs::create_dir_all(staging)
        .map_err(io_error(format!("cannot create {}", staging.display())))?;
    let mut builder = ExportBuilder::new(export_date(options.today));
    let mut ids: HashMap<&ContentHash, TrackId> = HashMap::new();
    let mut staged: HashMap<TrackId, PathBuf> = HashMap::new();
    let mut failures = Vec::new();
    report.audio_bytes = 0;

    for (n, track) in unique.iter().enumerate() {
        let path = staging.join(format!("{}.aiff", n + 1));
        if let Err(e) = stage(track, &path) {
            let _ = fs::remove_file(&path);
            failures.push(StageFailure {
                track: track.display_name(),
                reason: e.0,
            });
            continue;
        }
        match add_staged(
            &mut builder,
            track,
            &path,
            options.today,
            options.key_notation,
            analyse,
            report,
        ) {
            Ok(added) => {
                ids.insert(track.hash(), added.id);
                staged.insert(added.id, path);
                report.audio_bytes += added.audio_bytes;
            }
            Err(reason) => {
                let _ = fs::remove_file(&path);
                report.skipped.push(Skipped {
                    hash: track.hash().clone(),
                    name: track.display_name(),
                    reason,
                });
            }
        }
    }
    if !failures.is_empty() {
        return Err(StickError::StageFailed(failures));
    }
    if ids.is_empty() {
        return Err(StickError::NothingToExport);
    }

    for playlist in selection {
        let id = builder
            .add_playlist(&playlist.name, None)
            .map_err(|e| StickError::Build(format!("playlist '{}': {e}", playlist.name)))?;
        for track in &playlist.tracks {
            match ids.get(track.hash()) {
                Some(&track_id) => builder
                    .add_to_playlist(id, track_id)
                    .map_err(|e| StickError::Build(format!("playlist '{}': {e}", playlist.name)))?,
                None => report.entries_dropped += 1,
            }
        }
    }
    report.tracks = ids.len();

    // In memory: nothing on the stick has changed if this fails.
    let export = builder
        .build()
        .map_err(|e| StickError::Build(e.to_string()))?;

    // Only now does the stick change. The marker says so, until the last step is done.
    with_marker(root, || write_stick(root, &export, &staged, report))
}

/// Write the marker and make it durable, then run `destructive`, then remove the marker.
/// A failure of `destructive` leaves the marker and is reported as [`StickError::Incomplete`].
fn with_marker<T>(
    root: &Path,
    destructive: impl FnOnce() -> Result<T, StickError>,
) -> Result<T, StickError> {
    let marker = root.join(INCOMPLETE_MARKER);
    // Durable before the first deletion: a power loss must not leave a half-deleted export
    // without the marker that says so.
    let write = || -> io::Result<()> {
        let file = File::create(&marker)?;
        (&file).write_all(INCOMPLETE_MARKER_CONTENT)?;
        file.sync_all()?;
        sync_dir(root)
    };
    write().map_err(io_error(format!("cannot write {}", marker.display())))?;
    destructive()
        .and_then(|value| {
            fs::remove_file(&marker)
                .map_err(io_error(format!("cannot remove {}", marker.display())))?;
            Ok(value)
        })
        .map_err(|e| StickError::Incomplete(Box::new(e)))
}

/// The destructive steps: delete the old export, write the new one, move the audio, sync.
fn write_stick(
    root: &Path,
    export: &cdj_media::export::Export,
    staged: &HashMap<TrackId, PathBuf>,
    report: &mut StickReport,
) -> Result<(), StickError> {
    if report.replaced {
        for name in OWNED_DIRS {
            // A symlink is removed itself, never followed.
            let dir = root.join(name);
            remove_dir_if_there(&dir)
                .map_err(io_error(format!("cannot remove {}", dir.display())))?;
        }
    }
    export
        .write_to(root)
        .map_err(|e| StickError::Write(e.to_string()))?;
    let mut synced_dirs: HashSet<PathBuf> = HashSet::from([root.to_path_buf()]);
    for (id, content) in export.audio_destinations() {
        let from = staged
            .get(&id)
            .ok_or_else(|| StickError::Write("a track in the export has no staged audio".into()))?;
        let to = content.as_stick_path().under(root);
        if let Some(dir) = to.parent() {
            fs::create_dir_all(dir)
                .map_err(io_error(format!("cannot create {}", dir.display())))?;
            synced_dirs.insert(dir.to_path_buf());
        }
        // Same file system as the staging directory: a rename, not a copy.
        fs::rename(from, &to)
            .map_err(io_error(format!("cannot move audio to {}", to.display())))?;
        sync_path(&to)?;
    }
    for (path, bytes) in export.files() {
        let file = path.under(root);
        sync_path(&file)?;
        if let Some(dir) = file.parent() {
            synced_dirs.insert(dir.to_path_buf());
        }
        report.export_files += 1;
        report.export_bytes += bytes.len() as u64;
    }
    // The directory entries too: a rename or a new file is not durable until its directory is.
    for dir in &synced_dirs {
        sync_dir(dir).map_err(io_error(format!("cannot sync {}", dir.display())))?;
    }
    Ok(())
}

/// A strict sync of a file.
fn sync_path(path: &Path) -> Result<(), StickError> {
    File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(io_error(format!("cannot sync {}", path.display())))
}

#[cfg(target_vendor = "apple")]
const ENOTSUP: i32 = 45;
#[cfg(not(target_vendor = "apple"))]
const ENOTSUP: i32 = 95;
const EINVAL: i32 = 22;

/// On Apple targets `sync_all` is `F_FULLFSYNC`, which a directory on msdosfs may refuse.
/// Refusing to sync a directory is then not a failure; anything else is.
fn dir_sync_error_is_tolerable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
    ) || matches!(error.raw_os_error(), Some(ENOTSUP | EINVAL))
}

/// Sync a directory, tolerating a file system that cannot. Files use the strict [`sync_path`].
fn sync_dir(dir: &Path) -> io::Result<()> {
    match File::open(dir).and_then(|handle| handle.sync_all()) {
        Err(e) if dir_sync_error_is_tolerable(&e) => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use audio_fixtures::testkit::AiffBuilder;
    use cdj_media::pdb::{Database, Pdb};
    use library_ipc_protocol::{BeatGridInfo, Bpm, CueInfo, CueKind, DurationMs, SampleRate};
    use pretty_assertions::assert_eq;

    const TODAY: Day = Day {
        year: 2026,
        month: 12,
        day: 7,
    };

    fn probes(kind: FsKind, free: u64) -> Probes {
        Probes {
            free_space: Arc::new(move |_| Ok(ByteSize::new(free))),
            filesystem: Arc::new(move |_| kind.clone()),
        }
    }

    fn options() -> StickOptions {
        StickOptions {
            replace: false,
            dry_run: false,
            fs_policy: FsPolicy::Warn,
            today: TODAY,
            probes: probes(FsKind::Vfat, 100 << 30),
            waveforms: true,
            artwork: true,
            key_notation: KeyNotation::default(),
        }
    }

    fn track(hash: &str, title: &str) -> StickTrack {
        let mut info = library_ipc_protocol::TrackInfo::new(ContentHash::new(hash));
        info.title = Some(title.to_string());
        info.artist = Some("Artist".to_string());
        info.album = Some("Album".to_string());
        StickTrack {
            info,
            year: Some(2025),
            comment: None,
            genre: None,
            label: None,
            cover: None,
        }
    }

    fn playlist(name: &str, tracks: &[&StickTrack]) -> StickPlaylist {
        StickPlaylist {
            name: name.to_string(),
            tracks: tracks.iter().map(|t| (*t).clone()).collect(),
        }
    }

    /// `plan`, then `build_stick`.
    fn run(
        selection: &[StickPlaylist],
        root: &Path,
        options: &StickOptions,
        stage: impl FnMut(&StickTrack, &Path) -> Result<(), StageError>,
    ) -> Result<StickReport, StickError> {
        build_stick(plan(selection, root, options)?, stage)
    }

    /// A stage that writes a 0.1 s stereo 16-bit AIFF at the rate listed for the track's hash
    /// (44.1 kHz otherwise) and records the hashes it was asked for.
    fn stage<'a>(
        calls: &'a RefCell<Vec<String>>,
        rates: &'a [(&'a str, u32)],
    ) -> impl FnMut(&StickTrack, &Path) -> Result<(), StageError> + 'a {
        move |track, path| {
            let hash = track.hash().as_str().to_string();
            let rate = rates
                .iter()
                .find(|(h, _)| *h == hash)
                .map_or(44_100, |(_, rate)| *rate);
            calls.borrow_mut().push(hash);
            let bytes = AiffBuilder::new().rate(rate).frames(rate / 10).build();
            fs::write(path, bytes).map_err(|e| StageError(e.to_string()))
        }
    }

    /// Every file under `dir`, by relative path, with its bytes.
    fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let name = path.strip_prefix(base).unwrap().display().to_string();
                if path.is_dir() {
                    out.insert(format!("{name}/"), Vec::new());
                    walk(base, &path, out);
                } else {
                    out.insert(name, fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(dir, dir, &mut out);
        out
    }

    fn read_db(root: &Path) -> Database {
        let bytes = fs::read(export_pdb_path().under(root)).unwrap();
        let pdb = Pdb::from_bytes(&bytes).unwrap();
        Database::from_pdb(&pdb).unwrap()
    }

    fn playlist_titles(db: &Database, name: &str) -> Vec<String> {
        let playlist = db.playlists().find(|p| p.name() == name).unwrap();
        db.playlist_tracks(playlist.id())
            .map(|id| db.track(id).unwrap().title().to_string())
            .collect()
    }

    fn put(root: &Path, files: &[(&str, &str)]) {
        for (path, bytes) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
    }

    /// A root that holds an export of an earlier run and files of the user's.
    fn root_with_old_stick() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        put(
            root.path(),
            &[
                ("PIONEER/rekordbox/export.pdb", "old pdb"),
                ("PIONEER/old.txt", "old"),
                ("Contents/old.aiff", "old audio"),
                ("Music/keep.mp3", "keep"),
                ("notes.txt", "keep"),
            ],
        );
        root
    }

    #[test]
    fn a_fresh_stick_gets_its_tracks_playlists_and_audio() {
        let root = tempfile::tempdir().unwrap();
        let (a, b, c) = (
            track("aaaa1111", "One"),
            track("bbbb2222", "Two"),
            track("cccc3333", "Three"),
        );
        let selection = [playlist("first", &[&a, &b]), playlist("second", &[&c, &b])];
        let calls = RefCell::new(Vec::new());

        let report = run(&selection, root.path(), &options(), stage(&calls, &[])).unwrap();

        // `b` is in both playlists and staged once.
        assert_eq!(*calls.borrow(), ["aaaa1111", "bbbb2222", "cccc3333"]);
        assert_eq!(
            (
                report.tracks,
                report.playlists,
                report.playlist_entries,
                report.duplicates
            ),
            (3, 2, 4, 1)
        );
        assert!(report.skipped.is_empty());
        assert!(!report.replaced);
        let db = read_db(root.path());
        assert_eq!(db.tracks().len(), 3);
        assert_eq!(playlist_titles(&db, "first"), ["One", "Two"]);
        assert_eq!(playlist_titles(&db, "second"), ["Three", "Two"]);
        // The audio is where the rows say it is, and the staging directory and the marker are
        // gone.
        for row in db.tracks() {
            let path = root.path().join(row.file_path().trim_start_matches('/'));
            assert!(path.is_file(), "{}", path.display());
        }
        assert!(!root.path().join(STAGING_DIR).exists());
        assert!(!root.path().join(INCOMPLETE_MARKER).exists());
        assert!(report.export_files > 0 && report.audio_bytes > 0);
        assert!(report.to_string().contains("Eject the stick"));
    }

    #[test]
    fn mapped_fields_reach_the_export() {
        let root = tempfile::tempdir().unwrap();
        let mut t = track("aaaa1111", "One");
        t.info.energy = Some(library_ipc_protocol::EnergyLevel::new(7).unwrap());
        t.info.beat_grid = Some(BeatGridInfo {
            first_beat_ms: 10,
            bpm: Bpm::from_f32(126.0).unwrap(),
            beats_per_bar: 4,
            method: None,
        });
        let cue = |position_ms, kind, index| CueInfo {
            position_ms,
            kind,
            label: None,
            index,
        };
        t.info.memory_cues = vec![
            cue(5, CueKind::Hot, Some(3)),
            cue(6, CueKind::Memory, None),
            cue(200_000, CueKind::Memory, None),
        ];
        let calls = RefCell::new(Vec::new());
        let report = run(
            &[playlist("p", &[&t])],
            root.path(),
            &options(),
            stage(&calls, &[]),
        )
        .unwrap();
        assert_eq!((report.hot_to_memory, report.dropped_cues), (1, 1));
        let db = read_db(root.path());
        let row = db.tracks().next().unwrap();
        assert_eq!(row.rating(), 4);
        assert_eq!(row.tempo(), cdj_media::encoding::Bpm::from_centi(12_600));
    }

    #[test]
    fn the_warnings_are_known_before_the_first_stage_call() {
        let root = tempfile::tempdir().unwrap();
        let a = track("aaaa1111", "One");
        let calls = RefCell::new(Vec::new());
        let options = StickOptions {
            probes: probes(FsKind::Exfat, 100 << 30),
            ..options()
        };
        let selection = [playlist("p", &[&a])];

        let planned = plan(&selection, root.path(), &options).unwrap();

        assert!(calls.borrow().is_empty(), "nothing is staged by plan");
        assert!(
            planned.warnings().iter().any(|w| w.contains("exfat")),
            "{:?}",
            planned.warnings()
        );
        // The caller shows them, and only then builds.
        build_stick(planned, stage(&calls, &[])).unwrap();
        assert_eq!(calls.borrow().len(), 1);
    }

    #[test]
    fn an_existing_stick_without_replace_is_refused_and_nothing_is_touched() {
        let root = root_with_old_stick();
        let before = snapshot(root.path());
        let a = track("aaaa1111", "One");
        let calls = RefCell::new(Vec::new());

        let err = run(
            &[playlist("p", &[&a])],
            root.path(),
            &options(),
            stage(&calls, &[]),
        )
        .unwrap_err();

        assert!(matches!(err, StickError::ExistingStick(_)), "{err}");
        assert!(err.to_string().contains("--replace"), "{err}");
        assert!(calls.borrow().is_empty(), "nothing was staged");
        assert_eq!(snapshot(root.path()), before);
    }

    #[test]
    fn replace_replaces_only_pioneer_and_contents() {
        let root = root_with_old_stick();
        let a = track("aaaa1111", "One");
        let calls = RefCell::new(Vec::new());
        let options = StickOptions {
            replace: true,
            ..options()
        };

        let report = run(
            &[playlist("p", &[&a])],
            root.path(),
            &options,
            stage(&calls, &[]),
        )
        .unwrap();

        assert!(report.replaced);
        let after = snapshot(root.path());
        assert!(!after.contains_key("PIONEER/old.txt"));
        assert!(!after.contains_key("Contents/old.aiff"));
        assert_eq!(after["Music/keep.mp3"], b"keep");
        assert_eq!(after["notes.txt"], b"keep");
        assert_eq!(read_db(root.path()).tracks().len(), 1);
    }

    #[test]
    fn a_contents_folder_that_is_no_export_is_never_deleted_even_with_replace() {
        let root = tempfile::tempdir().unwrap();
        put(root.path(), &[("Contents/user-stuff/song.wav", "mine")]);
        let before = snapshot(root.path());
        let a = track("aaaa1111", "One");
        let calls = RefCell::new(Vec::new());
        let options = StickOptions {
            replace: true,
            ..options()
        };

        let err = run(
            &[playlist("p", &[&a])],
            root.path(),
            &options,
            stage(&calls, &[]),
        )
        .unwrap_err();

        assert!(matches!(err, StickError::NotAnExport(_)), "{err}");
        assert!(err.to_string().contains("Contents/"), "{err}");
        assert!(calls.borrow().is_empty());
        assert_eq!(snapshot(root.path()), before);

        // A PIONEER/ without an export.pdb is no export either.
        let other = tempfile::tempdir().unwrap();
        put(other.path(), &[("PIONEER/notes.txt", "mine")]);
        let err = run(
            &[playlist("p", &[&a])],
            other.path(),
            &options,
            stage(&calls, &[]),
        )
        .unwrap_err();
        assert!(err.to_string().contains("PIONEER/"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_pioneer_is_replaced_itself_and_its_target_survives() {
        let outside = tempfile::tempdir().unwrap();
        put(
            outside.path(),
            &[("rekordbox/export.pdb", "old pdb"), ("keep.txt", "keep")],
        );
        let root = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("PIONEER")).unwrap();
        let a = track("aaaa1111", "One");
        let calls = RefCell::new(Vec::new());
        let options = StickOptions {
            replace: true,
            ..options()
        };

        run(
            &[playlist("p", &[&a])],
            root.path(),
            &options,
            stage(&calls, &[]),
        )
        .unwrap();

        assert_eq!(fs::read(outside.path().join("keep.txt")).unwrap(), b"keep");
        assert!(outside.path().join("rekordbox/export.pdb").is_file());
        let pioneer = root.path().join("PIONEER");
        assert!(!pioneer.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(read_db(root.path()).tracks().len(), 1);
    }

    #[test]
    fn a_dry_run_writes_and_stages_nothing() {
        let root = root_with_old_stick();
        let before = snapshot(root.path());
        let (a, b) = (track("aaaa1111", "One"), track("bbbb2222", "Two"));
        let calls = RefCell::new(Vec::new());
        let options = StickOptions {
            dry_run: true,
            replace: true,
            ..options()
        };

        let report = run(
            &[playlist("p", &[&a, &b]), playlist("q", &[&b])],
            root.path(),
            &options,
            stage(&calls, &[]),
        )
        .unwrap();

        assert!(report.dry_run && report.replaced);
        assert_eq!((report.tracks, report.duplicates), (2, 1));
        assert!(calls.borrow().is_empty());
        assert_eq!(snapshot(root.path()), before);
        assert!(report.to_string().contains("[dry-run]"));
    }

    #[test]
    fn the_summary_names_the_key_notation_in_a_dry_run_and_a_real_run() {
        for notation in [
            KeyNotation::Camelot,
            KeyNotation::Standard,
            KeyNotation::OpenKey,
        ] {
            for dry_run in [true, false] {
                let root = tempfile::tempdir().unwrap();
                let a = track("aaaa1111", "One");
                let calls = RefCell::new(Vec::new());
                let options = StickOptions {
                    dry_run,
                    key_notation: notation,
                    ..options()
                };
                let report = run(
                    &[playlist("p", &[&a])],
                    root.path(),
                    &options,
                    stage(&calls, &[]),
                )
                .unwrap();
                assert_eq!(report.key_notation, notation);
                let text = report.to_string();
                assert!(
                    text.contains(&format!("Keys are spelled in {notation} notation")),
                    "{text}"
                );
            }
        }
    }

    #[test]
    fn a_dry_run_refuses_what_the_real_run_would_refuse() {
        let root = root_with_old_stick();
        let a = track("aaaa1111", "One");
        let calls = RefCell::new(Vec::new());
        let options = StickOptions {
            dry_run: true,
            ..options()
        };
        let err = run(
            &[playlist("p", &[&a])],
            root.path(),
            &options,
            stage(&calls, &[]),
        )
        .unwrap_err();
        assert!(matches!(err, StickError::ExistingStick(_)), "{err}");
    }

    #[test]
    fn a_playlist_the_export_refuses_aborts_before_the_stick_is_touched() {
        let root = root_with_old_stick();
        let before = snapshot(root.path());
        let a = track("aaaa1111", "One");
        let calls = RefCell::new(Vec::new());
        let options = StickOptions {
            replace: true,
            ..options()
        };
        // A playlist name no database row can hold.
        let selection = [playlist(&"x".repeat(100_000), &[&a])];

        let err = run(&selection, root.path(), &options, stage(&calls, &[])).unwrap_err();

        assert!(matches!(err, StickError::Build(_)), "{err}");
        assert_eq!(*calls.borrow(), ["aaaa1111"], "the audio was staged first");
        // The old stick and the user's files are as they were; the staging is gone.
        assert_eq!(snapshot(root.path()), before);
    }

    #[test]
    fn a_failure_after_the_first_destructive_step_leaves_a_marker_and_a_rerun_repairs_it() {
        let root = tempfile::tempdir().unwrap();
        put(root.path(), &[("PIONEER/rekordbox/export.pdb", "old pdb")]);
        // `Contents` is a file: removing it as a folder fails after PIONEER/ is gone.
        put(root.path(), &[("Contents", "not a folder")]);
        let a = track("aaaa1111", "One");
        let calls = RefCell::new(Vec::new());
        let replace = StickOptions {
            replace: true,
            ..options()
        };

        let err = run(
            &[playlist("p", &[&a])],
            root.path(),
            &replace,
            stage(&calls, &[]),
        )
        .unwrap_err();

        assert!(matches!(err, StickError::Incomplete(_)), "{err}");
        assert!(err.to_string().contains("incomplete"), "{err}");
        assert!(err.to_string().contains("--replace"), "{err}");
        assert!(root.path().join(INCOMPLETE_MARKER).exists());
        assert!(!root.path().join(STAGING_DIR).exists());

        // The user fixes the cause; PIONEER/ is half written (no export.pdb).
        fs::remove_file(root.path().join("Contents")).unwrap();
        put(root.path(), &[("PIONEER/partial.txt", "half")]);
        let err = run(
            &[playlist("p", &[&a])],
            root.path(),
            &options(),
            stage(&calls, &[]),
        )
        .unwrap_err();
        assert!(matches!(err, StickError::ExistingStick(_)), "{err}");
        let report = run(
            &[playlist("p", &[&a])],
            root.path(),
            &replace,
            stage(&calls, &[]),
        )
        .unwrap();
        assert!(report.replaced);
        assert!(!root.path().join(INCOMPLETE_MARKER).exists());
        assert_eq!(read_db(root.path()).tracks().len(), 1);
    }

    #[test]
    fn directory_sync_tolerates_only_what_a_fat_directory_may_refuse() {
        assert!(dir_sync_error_is_tolerable(&io::Error::from(
            io::ErrorKind::Unsupported
        )));
        assert!(dir_sync_error_is_tolerable(&io::Error::from(
            io::ErrorKind::InvalidInput
        )));
        assert!(dir_sync_error_is_tolerable(&io::Error::from_raw_os_error(
            ENOTSUP
        )));
        assert!(dir_sync_error_is_tolerable(&io::Error::from_raw_os_error(
            EINVAL
        )));
        assert!(!dir_sync_error_is_tolerable(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
        assert!(!dir_sync_error_is_tolerable(&io::Error::from_raw_os_error(
            5 // EIO
        )));
    }

    fn not_an_export_with_marker(set_up: impl FnOnce(&Path)) {
        let root = tempfile::tempdir().unwrap();
        put(root.path(), &[("PIONEER/mine.txt", "users own")]);
        set_up(&root.path().join(INCOMPLETE_MARKER));
        let replace = StickOptions {
            replace: true,
            ..options()
        };
        let err = plan(&[], root.path(), &replace).err().unwrap();
        assert!(matches!(err, StickError::NotAnExport(_)), "{err}");
    }

    #[test]
    fn a_directory_named_like_the_marker_is_not_a_marker() {
        not_an_export_with_marker(|marker| fs::create_dir(marker).unwrap());
    }

    #[test]
    fn a_symlink_named_like_the_marker_is_not_a_marker() {
        let target = tempfile::tempdir().unwrap();
        let real = target.path().join("real");
        fs::write(&real, INCOMPLETE_MARKER_CONTENT).unwrap();
        not_an_export_with_marker(|marker| std::os::unix::fs::symlink(&real, marker).unwrap());
    }

    #[test]
    fn a_dangling_symlink_named_like_the_marker_is_not_a_marker() {
        not_an_export_with_marker(|marker| {
            std::os::unix::fs::symlink("/nonexistent/mdma-marker", marker).unwrap();
        });
    }

    #[test]
    fn a_marker_file_with_other_content_is_not_a_marker() {
        not_an_export_with_marker(|marker| fs::write(marker, b"something else").unwrap());
    }

    #[test]
    fn the_exact_marker_file_is_accepted() {
        let root = tempfile::tempdir().unwrap();
        put(root.path(), &[("PIONEER/half.txt", "half")]);
        fs::write(
            root.path().join(INCOMPLETE_MARKER),
            INCOMPLETE_MARKER_CONTENT,
        )
        .unwrap();
        let replace = StickOptions {
            replace: true,
            ..options()
        };
        assert!(plan(&[], root.path(), &replace).is_ok());
    }

    #[test]
    fn the_marker_is_on_the_stick_before_anything_is_deleted() {
        let root = tempfile::tempdir().unwrap();
        let seen = RefCell::new(None);
        let result: Result<(), StickError> = with_marker(root.path(), || {
            *seen.borrow_mut() = fs::read(root.path().join(INCOMPLETE_MARKER)).ok();
            Ok(())
        });
        result.unwrap();
        assert_eq!(
            seen.into_inner().as_deref(),
            Some(INCOMPLETE_MARKER_CONTENT)
        );
        assert!(!root.path().join(INCOMPLETE_MARKER).exists());
    }

    #[test]
    fn a_leftover_staging_warning_says_would_in_a_dry_run_only() {
        let warning = |dry_run: bool| {
            let root = tempfile::tempdir().unwrap();
            fs::create_dir_all(root.path().join(STAGING_DIR)).unwrap();
            let options = StickOptions {
                dry_run,
                ..options()
            };
            plan(&[], root.path(), &options)
                .unwrap()
                .report
                .warnings
                .into_iter()
                .find(|w| w.contains("leftover"))
                .unwrap()
        };
        assert!(warning(true).contains("would be removed"));
        let real = warning(false);
        assert!(
            real.contains("is removed") && !real.contains("would"),
            "{real}"
        );
    }

    #[test]
    fn a_track_that_cannot_be_staged_fails_the_run_before_the_stick_is_touched() {
        let root = root_with_old_stick();
        let before = snapshot(root.path());
        let (a, b) = (track("aaaa1111", "One"), track("bbbb2222", "Two"));
        let options = StickOptions {
            replace: true,
            ..options()
        };
        let failing = |track: &StickTrack, path: &Path| {
            if track.hash().as_str() == "bbbb2222" {
                Err(StageError("download failed".into()))
            } else {
                fs::write(path, AiffBuilder::new().frames(10).build())
                    .map_err(|e| StageError(e.to_string()))
            }
        };

        let err = run(&[playlist("p", &[&a, &b])], root.path(), &options, failing).unwrap_err();

        let StickError::StageFailed(failures) = &err else {
            panic!("{err}");
        };
        assert_eq!(
            failures,
            &[StageFailure {
                track: "Artist - Two".to_string(),
                reason: "download failed".to_string()
            }]
        );
        assert_eq!(snapshot(root.path()), before);
    }

    #[test]
    fn a_panic_in_stage_leaves_no_staging_directory() {
        let root = tempfile::tempdir().unwrap();
        let a = track("aaaa1111", "One");
        let selection = [playlist("p", &[&a])];
        let planned = plan(&selection, root.path(), &options()).unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = build_stick(planned, |_, path: &Path| {
                fs::write(path, b"half").unwrap();
                panic!("stage panicked");
            });
        }));
        assert!(result.is_err());
        assert!(!root.path().join(STAGING_DIR).exists());
    }

    #[test]
    fn a_32_khz_file_is_skipped_and_reported_and_the_rest_is_written() {
        let root = tempfile::tempdir().unwrap();
        let (a, b, c) = (
            track("aaaa1111", "One"),
            track("bbbb2222", "Two"),
            track("cccc3333", "Three"),
        );
        let calls = RefCell::new(Vec::new());

        let report = run(
            &[playlist("p", &[&a, &b, &c])],
            root.path(),
            &options(),
            stage(&calls, &[("bbbb2222", 32_000)]),
        )
        .unwrap();

        assert_eq!(report.tracks, 2);
        assert_eq!(report.entries_dropped, 1);
        assert_eq!(report.skipped.len(), 1);
        assert_eq!(report.skipped[0].name, "Artist - Two");
        assert_eq!(
            report.skipped[0].reason,
            SkipReason::UnsupportedRate(32_000)
        );
        let db = read_db(root.path());
        assert_eq!(playlist_titles(&db, "p"), ["One", "Three"]);
        let files = snapshot(root.path());
        assert!(
            !files.keys().any(|k| k.starts_with(STAGING_DIR)),
            "staging is gone: {:?}",
            files.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn when_every_track_is_skipped_nothing_is_written() {
        let root = root_with_old_stick();
        let before = snapshot(root.path());
        let a = track("aaaa1111", "One");
        let calls = RefCell::new(Vec::new());
        let options = StickOptions {
            replace: true,
            ..options()
        };
        let err = run(
            &[playlist("p", &[&a])],
            root.path(),
            &options,
            stage(&calls, &[("aaaa1111", 32_000)]),
        )
        .unwrap_err();
        assert!(matches!(err, StickError::NothingToExport), "{err}");
        assert_eq!(snapshot(root.path()), before);
    }

    #[test]
    fn a_leftover_staging_directory_is_removed() {
        let root = tempfile::tempdir().unwrap();
        let leftover = root.path().join(STAGING_DIR);
        fs::create_dir_all(&leftover).unwrap();
        fs::write(leftover.join("1.aiff"), b"half a file").unwrap();
        let a = track("aaaa1111", "One");
        let calls = RefCell::new(Vec::new());

        run(
            &[playlist("p", &[&a])],
            root.path(),
            &options(),
            stage(&calls, &[]),
        )
        .unwrap();

        assert!(!leftover.exists());
    }

    #[test]
    fn a_root_that_is_not_vfat_is_refused_on_the_pi_and_warned_about_on_the_laptop() {
        let a = track("aaaa1111", "One");
        let calls = RefCell::new(Vec::new());
        let exfat = probes(FsKind::Exfat, 100 << 30);

        let root = tempfile::tempdir().unwrap();
        let strict = StickOptions {
            fs_policy: FsPolicy::Refuse,
            probes: exfat.clone(),
            ..options()
        };
        let err = run(
            &[playlist("p", &[&a])],
            root.path(),
            &strict,
            stage(&calls, &[]),
        )
        .unwrap_err();
        assert!(matches!(err, StickError::NotVfat { .. }), "{err}");
        assert!(err.to_string().contains("exfat"), "{err}");
        assert!(snapshot(root.path()).is_empty());

        let lax = StickOptions {
            probes: exfat,
            ..options()
        };
        let report = run(
            &[playlist("p", &[&a])],
            root.path(),
            &lax,
            stage(&calls, &[]),
        )
        .unwrap();
        assert!(
            report.warnings.iter().any(|w| w.contains("exfat")),
            "{:?}",
            report.warnings
        );

        let unknown = StickOptions {
            probes: probes(FsKind::Unknown, 100 << 30),
            replace: true,
            ..options()
        };
        let report = run(
            &[playlist("p", &[&a])],
            root.path(),
            &unknown,
            stage(&calls, &[]),
        )
        .unwrap();
        assert!(
            report.warnings.iter().any(|w| w.contains("cannot tell")),
            "{:?}",
            report.warnings
        );
    }

    #[test]
    fn a_root_on_the_device_of_its_parent_is_warned_about_as_no_mount_point() {
        // A temp dir is a plain directory of /tmp.
        let root = tempfile::tempdir().unwrap();
        let a = track("aaaa1111", "One");
        let selection = [playlist("p", &[&a])];
        let planned = plan(&selection, root.path(), &options()).unwrap();
        assert!(
            planned
                .warnings()
                .iter()
                .any(|w| w.contains("not a mount point")),
            "{:?}",
            planned.warnings()
        );
        assert!(
            !not_a_mount_point(Path::new("/proc")),
            "/proc is a mount point"
        );
    }

    #[test]
    fn too_little_free_space_is_refused_before_anything_is_staged() {
        let root = root_with_old_stick();
        let before = snapshot(root.path());
        let mut a = track("aaaa1111", "One");
        // 10 minutes at 44.1 kHz: at least 106 MB of 16-bit stereo, 159 MB at 24 bits.
        a.info.audio.duration_ms = Some(DurationMs::new(600_000));
        a.info.audio.sample_rate = Some(SampleRate::new(44_100));
        let calls = RefCell::new(Vec::new());
        let options = StickOptions {
            replace: true,
            probes: probes(FsKind::Vfat, 50 << 20),
            ..options()
        };

        let err = run(
            &[playlist("p", &[&a])],
            root.path(),
            &options,
            stage(&calls, &[]),
        )
        .unwrap_err();

        assert!(matches!(err, StickError::NotEnoughSpace { .. }), "{err}");
        assert!(calls.borrow().is_empty());
        assert_eq!(snapshot(root.path()), before);
    }

    #[test]
    fn between_the_16_and_24_bit_sizes_the_run_goes_on_with_a_warning() {
        let root = tempfile::tempdir().unwrap();
        let mut a = track("aaaa1111", "One");
        a.info.audio.duration_ms = Some(DurationMs::new(600_000));
        a.info.audio.sample_rate = Some(SampleRate::new(44_100));
        let selection = [playlist("p", &[&a])];
        let options = StickOptions {
            // 130 MB: above the 16-bit size (106 MB), below the 24-bit one (159 MB).
            probes: probes(FsKind::Vfat, 130_000_000),
            dry_run: true,
            ..options()
        };
        let planned = plan(&selection, root.path(), &options).unwrap();
        assert!(
            planned.warnings().iter().any(|w| w.contains("24-bit")),
            "{:?}",
            planned.warnings()
        );
    }

    #[test]
    fn the_estimate_follows_the_transcoders_size() {
        let mut a = track("aaaa1111", "One");
        assert_eq!(estimate_bytes(&a), None, "no duration, no estimate");
        a.info.audio.duration_ms = Some(DurationMs::new(10_000));
        a.info.audio.sample_rate = Some(SampleRate::new(96_000));
        // 96 kHz goes to 48 kHz: 10 s x 48000 x 2 channels x 2 or 3 bytes, and an allowance for
        // headers and tags.
        let (least, most) = estimate_bytes(&a).unwrap();
        assert!(
            (1_920_000..1_920_000 + (16 << 20)).contains(&least),
            "{least}"
        );
        assert!(
            (2_880_000..2_880_000 + (16 << 20)).contains(&most),
            "{most}"
        );
    }

    #[test]
    fn a_lossy_source_is_estimated_at_16_bits() {
        let mut a = track("aaaa1111", "One");
        a.info.blob_path = Some("blobs/ab/abcd.mp3".into());
        a.info.audio.duration_ms = Some(DurationMs::new(10_000));
        a.info.audio.sample_rate = Some(SampleRate::new(44_100));
        let (least, most) = estimate_bytes(&a).unwrap();
        // 10 s x 44100 x 2 channels x 2 bytes, plus the allowance.
        assert_eq!(least, most);
        assert!(
            (1_764_000..1_764_000 + (16 << 20)).contains(&most),
            "{most}"
        );
        a.info.blob_path = Some("blobs/ab/abcd.flac".into());
        assert!(estimate_bytes(&a).unwrap().1 >= 2_646_000);
    }

    /// The analysis files of a stick, by path.
    fn anlz_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
        snapshot(root)
            .into_iter()
            .filter(|(name, bytes)| name.contains("ANLZ") && !bytes.is_empty())
            .collect()
    }

    fn one_track_stick(
        options: &StickOptions,
        analyse: Analyse<'_>,
    ) -> (tempfile::TempDir, StickReport) {
        let root = tempfile::tempdir().unwrap();
        let a = track("aaaa1111", "One");
        let calls = RefCell::new(Vec::new());
        let selection = [playlist("p", &[&a])];
        let planned = plan(&selection, root.path(), options).unwrap();
        let report = build_stick_with(planned, stage(&calls, &[]), analyse).unwrap();
        (root, report)
    }

    #[test]
    fn waveforms_come_from_the_staged_audio_and_are_counted() {
        let (on, report) = one_track_stick(&options(), &envelope_of);
        assert_eq!(
            report.waveforms,
            WaveformSummary::Analysed {
                analysed: 1,
                failures: vec![]
            }
        );
        assert!(
            report
                .to_string()
                .contains("1 track(s) have a waveform from their audio, 0 fell back"),
            "{report}"
        );
        let off_options = StickOptions {
            waveforms: false,
            ..options()
        };
        let (off, _) = one_track_stick(&off_options, &envelope_of);
        let (on_files, off_files) = (anlz_files(on.path()), anlz_files(off.path()));
        assert!(!on_files.is_empty());
        assert_eq!(
            on_files.keys().collect::<Vec<_>>(),
            off_files.keys().collect::<Vec<_>>()
        );
        assert_ne!(
            on_files, off_files,
            "the envelope changes the analysis files"
        );
    }

    #[test]
    fn no_waveforms_keeps_them_flat_and_does_not_analyse() {
        let options = StickOptions {
            waveforms: false,
            ..options()
        };
        let analyse = |_: &Path, _: &AiffPcmLayout| -> Result<Envelope, WaveformError> {
            panic!("the audio must not be analysed")
        };
        let (_root, report) = one_track_stick(&options, &analyse);
        assert_eq!(report.waveforms, WaveformSummary::Off);
        assert!(
            report.to_string().contains("flat (--no-waveforms)"),
            "{report}"
        );
    }

    #[test]
    fn a_failed_analysis_falls_back_to_flat_and_is_reported() {
        let failing = |_: &Path, _: &AiffPcmLayout| -> Result<Envelope, WaveformError> {
            Err(WaveformError::Params)
        };
        let (fallback, report) = one_track_stick(&options(), &failing);
        assert_eq!(
            report.waveforms,
            WaveformSummary::Analysed {
                analysed: 0,
                failures: vec![WaveformFailure {
                    track: "Artist - One".to_string(),
                    reason: "no channels or no sample rate".to_string()
                }]
            }
        );
        assert_eq!(report.tracks, 1, "the stick still gets the track");
        assert!(
            report
                .to_string()
                .contains("0 track(s) have a waveform from their audio, 1 fell back"),
            "{report}"
        );
        // The same as a stick made without waveforms.
        let off_options = StickOptions {
            waveforms: false,
            ..options()
        };
        let (flat, _) = one_track_stick(&off_options, &envelope_of);
        assert_eq!(anlz_files(fallback.path()), anlz_files(flat.path()));
    }

    #[test]
    fn an_envelope_cdj_media_refuses_falls_back_to_flat() {
        // An envelope of the wrong length.
        let wrong = |_: &Path, _: &AiffPcmLayout| -> Result<Envelope, WaveformError> {
            Envelope::new(vec![0.5; 3], None).map_err(|e| WaveformError::Refused(e.to_string()))
        };
        let (_root, report) = one_track_stick(&options(), &wrong);
        assert_eq!(report.tracks, 1);
        let failures = report.waveforms.failures();
        assert_eq!(failures.len(), 1, "{:?}", report.waveforms);
        assert_eq!(failures[0].track, "Artist - One");
        assert!(
            failures[0]
                .reason
                .starts_with("cdj-media refused the envelope: "),
            "{}",
            failures[0].reason
        );
    }

    #[test]
    fn an_analysed_track_refused_for_another_reason_is_skipped_and_not_counted() {
        let root = tempfile::tempdir().unwrap();
        let good = track("aaaa1111", "One");
        // A title no database row can hold.
        let bad = track("bbbb2222", &"x".repeat(100_000));
        let calls = RefCell::new(Vec::new());
        let selection = [playlist("p", &[&good, &bad])];
        let planned = plan(&selection, root.path(), &options()).unwrap();

        let report = build_stick_with(planned, stage(&calls, &[]), &envelope_of).unwrap();

        assert_eq!(report.skipped.len(), 1);
        assert!(
            matches!(report.skipped[0].reason, SkipReason::Refused(_)),
            "{:?}",
            report.skipped[0].reason
        );
        assert_eq!(
            report.waveforms,
            WaveformSummary::Analysed {
                analysed: 1,
                failures: vec![]
            }
        );
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbImage::from_pixel(width, height, image::Rgb([200, 30, 30]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    /// The artwork images on the stick, by path.
    fn artwork_files(root: &Path) -> Vec<(String, Vec<u8>)> {
        snapshot(root)
            .into_iter()
            .filter(|(path, _)| path.contains("Artwork/") && path.ends_with(".jpg"))
            .collect()
    }

    fn stick_of(track: &StickTrack, options: &StickOptions) -> (tempfile::TempDir, StickReport) {
        let root = tempfile::tempdir().unwrap();
        let calls = RefCell::new(Vec::new());
        let report = run(
            &[playlist("p", &[track])],
            root.path(),
            options,
            stage(&calls, &[]),
        )
        .unwrap();
        (root, report)
    }

    #[test]
    fn a_cover_becomes_artwork_on_the_stick_and_is_counted() {
        let mut t = track("aaaa1111", "One");
        t.cover = Some(png(500, 300));
        let (root, report) = stick_of(&t, &options());
        assert_eq!((report.artwork.set, report.artwork.failures.len()), (1, 0));
        let files = artwork_files(root.path());
        assert_eq!(files.len(), 1, "{files:?}");
        assert_eq!(files[0].1[..2], [0xFF, 0xD8]);
        assert!(
            report
                .to_string()
                .contains("1 track(s) have artwork, 0 cover(s) could not be used"),
            "{report}"
        );
    }

    #[test]
    fn a_track_without_a_cover_has_no_artwork_and_is_no_failure() {
        let (root, report) = stick_of(&track("aaaa1111", "One"), &options());
        assert_eq!((report.artwork.set, report.artwork.failures.len()), (0, 0));
        assert!(artwork_files(root.path()).is_empty());
    }

    #[test]
    fn a_cover_that_cannot_be_decoded_is_reported_and_the_track_stays() {
        let mut t = track("aaaa1111", "One");
        t.cover = Some(b"not an image".to_vec());
        let (root, report) = stick_of(&t, &options());
        assert_eq!(report.tracks, 1);
        assert_eq!(report.artwork.set, 0);
        assert_eq!(report.artwork.failures.len(), 1);
        assert_eq!(report.artwork.failures[0].track, "Artist - One");
        assert!(artwork_files(root.path()).is_empty());
        assert!(
            report
                .to_string()
                .contains("0 track(s) have artwork, 1 cover(s) could not be used"),
            "{report}"
        );
    }

    #[test]
    fn no_artwork_leaves_the_covers_alone() {
        let mut t = track("aaaa1111", "One");
        t.cover = Some(png(100, 100));
        let options = StickOptions {
            artwork: false,
            ..options()
        };
        let (root, report) = stick_of(&t, &options);
        assert_eq!(report.artwork, ArtworkSummary::default());
        assert!(artwork_files(root.path()).is_empty());
        assert!(report.to_string().contains("--no-artwork"), "{report}");
    }

    #[test]
    fn tracks_with_a_bpm_and_no_grid_are_counted() {
        let mut t = track("aaaa1111", "One");
        t.info.bpm = Some(Bpm::from_f32(125.0).unwrap());
        let (root, report) = stick_of(&t, &options());
        assert_eq!(report.tempo_only, 1);
        assert!(
            report
                .to_string()
                .contains("1 track(s) have a BPM but no beat grid"),
            "{report}"
        );
        let db = read_db(root.path());
        assert_eq!(
            db.tracks().next().unwrap().tempo(),
            cdj_media::encoding::Bpm::from_centi(12_500)
        );
    }

    #[test]
    fn a_root_that_is_not_a_directory_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let a = track("aaaa1111", "One");
        let calls = RefCell::new(Vec::new());
        let missing = root.path().join("missing");
        let err = run(
            &[playlist("p", &[&a])],
            &missing,
            &options(),
            stage(&calls, &[]),
        )
        .unwrap_err();
        assert!(matches!(err, StickError::RootNotADirectory(_)), "{err}");
    }
}
