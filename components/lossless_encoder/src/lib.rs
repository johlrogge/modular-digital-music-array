//! The verified AIFF or WAV to FLAC encoder (ADR-037).
//!
//! [`encode_to_flac`] runs `flac -8 --keep-foreign-metadata --verify`,
//! writes Vorbis comments and PICTURE blocks from the source's tag, then proves
//! the result: stream properties equal, PcmHash equal, the original file
//! rebuilt byte for byte, tag facts and pictures equal. Anything less is an
//! [`EncodeError`]:
//! - [`EncodeError::Refused`]: the file cannot be converted or verified; the
//!   caller keeps the source as the blob it was;
//! - [`EncodeError::Environment`]: the machine failed (no `flac`, disk I/O);
//!   the caller retries later.
//!
//! Home: a component of its own. `audio_transcoder` wraps ffmpeg for export, a
//! lossy path that drops what this one keeps; this one needs libFLAC, `audio_hash`
//! (the independent claxon decode) and the ingestion's tag facts, and nothing of
//! the library service, the fact store or the network.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use audio_hash::{
    pcm_hash, pcm_info, AudioHashError, Container, PcmHashError, PcmInfo, Unsupported,
    FLAC_HASHABLE_BIT_DEPTHS,
};
use library_ingestion::compute_hash;
use library_ingestion::fact_generator::tag_facts;
use music_facts::{ContentHash, FactSource, MusicValue};
use music_primitives::PcmHash;
use storage_primitives::ByteSize;

mod flac_tool;
mod refusal;
mod tags;

#[cfg(test)]
mod tests;

pub use refusal::{EncodeError, EnvironmentError, Refusal, RefusalReason};

use flac_tool::FlacTool;

/// A FLAC that passed every acceptance check. The file is at `flac_path`, in
/// the staging directory; the caller moves it into place.
#[derive(Debug, Clone, PartialEq)]
pub struct Verified {
    /// `<staging>/<source hex>.flac`.
    pub flac_path: PathBuf,
    /// PcmHash of the source and of the FLAC, which are equal.
    pub pcm_hash: PcmHash,
    /// The source file's ContentHash (AIFF or WAV): what `EncodedFrom` records.
    pub source_content_hash: ContentHash,
    /// The FLAC's ContentHash: the blob's entity key.
    pub flac_content_hash: ContentHash,
    /// The tag facts of the source, which check 5.4 proved equal to the FLAC's
    /// (see `check_tag_facts` for the one exception). The caller writes
    /// exactly these, stamped with its own content source, without reading the
    /// tags again.
    pub tag_facts: Vec<MusicValue>,
    pub source_bytes: u64,
    pub flac_bytes: u64,
}

/// Encode an AIFF or a WAV with the `flac` found on PATH.
pub fn encode_to_flac(src: &Path, staging_dir: &Path) -> Result<Verified, EncodeError> {
    Encoder::new().encode(src, staging_dir)
}

/// Alias of [`encode_to_flac`], from when only AIFF was accepted.
pub fn encode_aiff_to_flac(src: &Path, staging_dir: &Path) -> Result<Verified, EncodeError> {
    encode_to_flac(src, staging_dir)
}

/// One timed piece of an encode, named after the code it runs. In the order they run; a refusal
/// ends the sequence early, so a refused file reports only some of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    /// `pcm_info` of the source: the header, and what it is (AIFF or WAV, depth).
    ReadSource,
    /// `pcm_hash` of the source: a full read.
    PcmHashSource,
    /// The tag facts of the source.
    TagFactsSource,
    /// `compute_hash` of the source (its ContentHash): a full read.
    HashSource,
    /// `flac -8 --keep-foreign-metadata --verify`.
    Encode,
    /// `tags::write_from`: the Vorbis comments and pictures (lofty may rewrite the FLAC).
    Tag,
    /// Check 5.1: STREAMINFO equals the source's header.
    StreamInfo,
    /// Check 5.2: `pcm_hash` of the FLAC (claxon, a full decode).
    PcmHashFlac,
    /// Check 5.3, first half: `flac -d` rebuilds the source.
    Rebuild,
    /// Check 5.3, second half: the hash of the rebuilt source.
    HashRebuilt,
    /// Check 5.4 and the picture check: tag facts and pictures of the FLAC.
    CheckTags,
    /// The hash of the FLAC (the blob's entity key): a full read.
    HashFlac,
}

impl Phase {
    /// The name in logs.
    pub fn name(self) -> &'static str {
        match self {
            Phase::ReadSource => "read_source",
            Phase::PcmHashSource => "pcm_hash_source",
            Phase::TagFactsSource => "tag_facts_source",
            Phase::HashSource => "hash_source",
            Phase::Encode => "encode",
            Phase::Tag => "tag",
            Phase::StreamInfo => "stream_info",
            Phase::PcmHashFlac => "pcm_hash_flac",
            Phase::Rebuild => "rebuild",
            Phase::HashRebuilt => "hash_rebuilt",
            Phase::CheckTags => "check_tags",
            Phase::HashFlac => "hash_flac",
        }
    }
}

/// Who is told when each [`Phase`] of an encode starts and ends, also when it ends in a refusal
/// or an error (the time was spent). The encoder has no clock: the observer takes the time.
///
/// `finished` is given the staged FLAC once there is one to name (from the phase that writes it
/// on). Only a test has a use for it, to damage the file and see the checks catch it; the
/// observer cannot stop the encode.
pub trait EncodeObserver {
    fn started(&self, phase: Phase);
    fn finished(&self, phase: Phase, staged_flac: Option<&Path>);
}

/// The observer of [`Encoder::encode`]: tells nobody.
struct NoObserver;

impl EncodeObserver for NoObserver {
    fn started(&self, _: Phase) {}
    fn finished(&self, _: Phase, _: Option<&Path>) {}
}

/// Run `work` as `phase`.
fn timed<T>(
    observer: &dyn EncodeObserver,
    phase: Phase,
    staged_flac: Option<&Path>,
    work: impl FnOnce() -> T,
) -> T {
    observer.started(phase);
    let result = work();
    observer.finished(phase, staged_flac);
    result
}

/// Bytes available to an unprivileged writer in the directory's file system.
type FreeSpace = Box<dyn Fn(&Path) -> io::Result<ByteSize> + Send + Sync>;

/// Spare space on top of twice the source (the FLAC, the rebuilt source and
/// tag rewrites), and what must still be free after a failure for it not to be
/// blamed on a full disk.
const SPACE_MARGIN: ByteSize = ByteSize::new(16 * 1024 * 1024);

pub struct Encoder {
    tool: FlacTool,
    free_space: FreeSpace,
}

impl Default for Encoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Encoder {
    /// Uses the `flac` on PATH.
    pub fn new() -> Self {
        Self::with_tool(FlacTool::on_path())
    }

    /// Uses this `flac` binary.
    pub fn with_flac_binary(binary: impl Into<PathBuf>) -> Self {
        Self::with_tool(FlacTool::at(binary))
    }

    fn with_tool(tool: FlacTool) -> Self {
        Encoder {
            tool,
            free_space: Box::new(storage_primitives::fs::available_bytes),
        }
    }

    /// Test hook: replaces the free-space probe.
    #[cfg(test)]
    pub(crate) fn with_free_space(
        mut self,
        probe: impl Fn(&Path) -> io::Result<ByteSize> + Send + Sync + 'static,
    ) -> Self {
        self.free_space = Box::new(probe);
        self
    }

    /// Encode `src` into `staging_dir/<source hex>.flac` and verify it.
    ///
    /// Refusals that need no encoder (float, compressed, more than 2 channels,
    /// unsupported depth, unreadable source) come before `flac` runs. The work
    /// happens in uniquely named files and the FLAC is renamed to its final
    /// name only once verified, so encodes of the same content at the same
    /// time do not trample each other. On every path the staging directory
    /// keeps nothing but the returned FLAC.
    pub fn encode(&self, src: &Path, staging_dir: &Path) -> Result<Verified, EncodeError> {
        self.encode_observed(src, staging_dir, &NoObserver)
    }

    /// [`encode`](Self::encode), telling `observer` when each [`Phase`] starts and ends.
    pub fn encode_observed(
        &self,
        src: &Path,
        staging_dir: &Path,
        observer: &dyn EncodeObserver,
    ) -> Result<Verified, EncodeError> {
        // Absolute paths: flac must never take a name for an option.
        let src = std::path::absolute(src).map_err(|e| {
            Refusal::new(
                RefusalReason::UnreadableSource,
                format!("{}: {e}", src.display()),
            )
        })?;
        let source = read_source(&src, observer)?;
        self.tool.ensure_usable()?;

        let staging = std::path::absolute(staging_dir)
            .and_then(|dir| fs::create_dir_all(&dir).map(|()| dir))
            .map_err(|e| EnvironmentError::Staging(format!("{}: {e}", staging_dir.display())))?;
        let hex = source.content_hash.hex();
        let unique = unique_suffix();
        let staged = Staged {
            flac: staging.join(format!("{hex}.{unique}.encoding.flac")),
            rebuilt: staging.join(format!("{hex}.{unique}.rebuilt.{}", source.extension)),
        };
        let final_path = staging.join(format!("{hex}.flac"));

        // A full disk must not look like a bad file: check before, and again
        // when something failed.
        let need = ByteSize::new(source.bytes)
            .saturating_mul(2)
            .saturating_add(SPACE_MARGIN);
        let free = (self.free_space)(&staging).map_err(|e| {
            EnvironmentError::Staging(format!("free space of {}: {e}", staging.display()))
        })?;
        if free < need {
            return Err(EnvironmentError::Staging(format!(
                "not enough space: {free} free in {}, need {need}",
                staging.display()
            ))
            .into());
        }

        self.encode_staged(&src, source, &staged, &final_path, observer)
            .map_err(|e| self.blame_the_disk(e, &staging))
    }

    /// The work, in the staged files. `staged` removes what is left on failure.
    fn encode_staged(
        &self,
        src: &Path,
        source: Source,
        staged: &Staged,
        final_path: &Path,
        observer: &dyn EncodeObserver,
    ) -> Result<Verified, EncodeError> {
        let flac = Some(staged.flac.as_path());
        timed(observer, Phase::Encode, flac, || {
            self.tool.encode(src, &staged.flac)
        })?;
        timed(observer, Phase::Tag, flac, || {
            tags::write_from(src, &staged.flac)
        })?;

        accept(&self.tool, src, &source, staged, observer)?;

        let (flac_content_hash, flac_bytes) = timed(observer, Phase::HashFlac, flac, || {
            Ok::<_, EnvironmentError>((staged_hash(&staged.flac)?, staged_len(&staged.flac)?))
        })?;
        fs::rename(&staged.flac, final_path)
            .map_err(|e| EnvironmentError::StagedFile(format!("{}: {e}", final_path.display())))?;
        // `staged` still names the work file, which the rename has moved away:
        // dropping it removes the rebuilt source and nothing else.

        Ok(Verified {
            flac_path: final_path.to_path_buf(),
            pcm_hash: source.pcm_hash,
            source_content_hash: source.content_hash,
            flac_content_hash,
            tag_facts: source.tag_facts.into_iter().map(|(v, _)| v).collect(),
            source_bytes: source.bytes,
            flac_bytes,
        })
    }

    /// A refusal that arose while writing, with the disk (nearly) full, is the
    /// disk's doing: flac failing on ENOSPC or a truncated file looks like a
    /// bad file. Report the machine instead, so the ingest is retried.
    fn blame_the_disk(&self, error: EncodeError, staging: &Path) -> EncodeError {
        let EncodeError::Refused(refusal) = &error else {
            return error;
        };
        match (self.free_space)(staging) {
            Ok(free) if free < SPACE_MARGIN => EnvironmentError::Staging(format!(
                "not enough space: {free} free in {} after: {refusal}",
                staging.display()
            ))
            .into(),
            _ => error,
        }
    }
}

/// A name part that no other encode in this process or on this machine uses at
/// the same time.
fn unique_suffix() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// What is known of the source before anything is encoded.
struct Source {
    info: PcmInfo,
    /// `aiff` or `wav`: flac rebuilds the file as the kind it came from.
    extension: &'static str,
    pcm_hash: PcmHash,
    content_hash: ContentHash,
    tag_facts: Vec<(MusicValue, FactSource)>,
    bytes: u64,
}

/// The source of the tag facts compared in check 5.4. Both sides use it, so
/// only the facts differ.
fn comparison_source() -> FactSource {
    FactSource::new("lossless-encoder", env!("CARGO_PKG_VERSION"), "Acceptance")
}

/// Read what the acceptance needs from the source, refusing what cannot be
/// verified. Runs no external program.
fn read_source(src: &Path, observer: &dyn EncodeObserver) -> Result<Source, Refusal> {
    let info =
        timed(observer, Phase::ReadSource, None, || pcm_info(src)).map_err(source_refusal)?;
    let extension = match info.container {
        Container::Aiff => "aiff",
        Container::Wav => "wav",
        other => {
            return Err(Refusal::new(
                RefusalReason::UnsupportedFormat,
                format!("{other:?}, not AIFF or WAV"),
            ))
        }
    };
    if !FLAC_HASHABLE_BIT_DEPTHS.contains(&info.bits_per_sample) {
        return Err(Refusal::new(
            RefusalReason::UnsupportedDepth,
            format!(
                "{}-bit (the independent decode reads {:?})",
                info.bits_per_sample, FLAC_HASHABLE_BIT_DEPTHS
            ),
        ));
    }
    let pcm_hash =
        timed(observer, Phase::PcmHashSource, None, || pcm_hash(src)).map_err(source_refusal)?;
    let tag_facts = timed(observer, Phase::TagFactsSource, None, || {
        tag_facts(src, &comparison_source())
    })
    .map_err(|e| Refusal::new(RefusalReason::UnreadableSource, format!("tags: {e}")))?;
    let content_hash =
        timed(observer, Phase::HashSource, None, || compute_hash(src)).map_err(unreadable)?;
    let bytes = fs::metadata(src).map_err(unreadable)?.len();
    Ok(Source {
        info,
        extension,
        pcm_hash,
        content_hash,
        tag_facts,
        bytes,
    })
}

/// What `PcmHash` says about the source, as a reason. Exhaustive: a new
/// `Unsupported` must be placed here.
fn source_refusal(e: PcmHashError) -> Refusal {
    let reason = match &e {
        PcmHashError::Unsupported(why) => match why {
            Unsupported::MoreThanTwoChannels => RefusalReason::TooManyChannels,
            Unsupported::CompressedAiffC => RefusalReason::FloatOrCompressed,
            Unsupported::SampleSizeOver32 => RefusalReason::UnsupportedDepth,
            Unsupported::NonIntegerRate => RefusalReason::NonIntegerRate,
            Unsupported::Mp3Lossy
            | Unsupported::Mp4
            | Unsupported::StreamInfoContainer
            | Unsupported::NotAiff
            | Unsupported::WavUnknownSubFormat
            | Unsupported::WavNonPcmSubFormat
            | Unsupported::WavFloat
            | Unsupported::WavNonPcmFormat
            | Unsupported::WavContainerOver4Bytes
            | Unsupported::FlacDecoder(_) => RefusalReason::UnsupportedFormat,
        },
        PcmHashError::Container(_)
        | PcmHashError::Decode(_)
        | PcmHashError::Md5Mismatch
        | PcmHashError::SampleCountMismatch { .. }
        | PcmHashError::DecoderPanic => RefusalReason::UnreadableSource,
    };
    Refusal::new(reason, e)
}

/// The source could not be read.
fn unreadable(e: impl std::fmt::Display) -> Refusal {
    Refusal::new(RefusalReason::UnreadableSource, e)
}

/// ContentHash of a file this encoder wrote: failing to read it is the
/// machine's doing.
fn staged_hash(path: &Path) -> Result<ContentHash, EnvironmentError> {
    compute_hash(path).map_err(|e| EnvironmentError::StagedFile(format!("{}: {e}", path.display())))
}

fn staged_len(path: &Path) -> Result<u64, EnvironmentError> {
    fs::metadata(path)
        .map(|m| m.len())
        .map_err(|e| EnvironmentError::StagedFile(format!("{}: {e}", path.display())))
}

/// The files of one encode, removed on drop (also on a panic or an early
/// return). A successful encode renames the FLAC to its final name first, so
/// the drop finds nothing of it.
struct Staged {
    flac: PathBuf,
    rebuilt: PathBuf,
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.rebuilt);
        let _ = fs::remove_file(&self.flac);
    }
}

/// ADR-037 decision 5, every check on the final file.
fn accept(
    tool: &FlacTool,
    src: &Path,
    source: &Source,
    staged: &Staged,
    observer: &dyn EncodeObserver,
) -> Result<(), EncodeError> {
    let flac = Some(staged.flac.as_path());
    timed(observer, Phase::StreamInfo, flac, || {
        check_stream_info(&source.info, &staged.flac)
    })?;
    timed(observer, Phase::PcmHashFlac, flac, || {
        check_pcm_hash(&source.pcm_hash, &staged.flac)
    })?;
    check_rebuild(tool, &source.content_hash, staged, observer)?;
    timed(observer, Phase::CheckTags, flac, || {
        check_tag_facts(&source.tag_facts, &staged.flac)?;
        tags::check_pictures(src, &staged.flac)?;
        Ok::<(), EncodeError>(())
    })
}

/// 5.1: the source's header (COMM, `fmt `) and STREAMINFO agree on channels,
/// rate, frames and depth.
fn check_stream_info(source: &PcmInfo, flac: &Path) -> Result<(), EncodeError> {
    let mismatch = |detail: String| Refusal::new(RefusalReason::StreamInfoMismatch, detail);
    let got = pcm_info(flac).map_err(|e| staged_pcm_error(flac, e, mismatch))?;
    let same = got.channels == source.channels
        && got.sample_rate == source.sample_rate
        && got.frames == source.frames
        && got.bits_per_sample == source.bits_per_sample;
    if same {
        return Ok(());
    }
    let show = |i: &PcmInfo| {
        format!(
            "{} ch, {} Hz, {} frames, {} bits",
            i.channels, i.sample_rate, i.frames, i.bits_per_sample
        )
    };
    Err(mismatch(format!("source {}, FLAC {}", show(source), show(&got))).into())
}

/// A `PcmHash` failure on a file this encoder wrote. I/O says nothing about the
/// file (`StagedFile`: the machine's); parse and decode errors do (`refusal`).
fn staged_pcm_error(
    flac: &Path,
    e: PcmHashError,
    refusal: impl FnOnce(String) -> Refusal,
) -> EncodeError {
    match e {
        PcmHashError::Container(AudioHashError::Io(io)) => {
            EnvironmentError::StagedFile(format!("{}: {io}", flac.display())).into()
        }
        other => refusal(format!("FLAC: {other}")).into(),
    }
}

/// 5.2: PcmHash of the FLAC, decoded by claxon, equals the source's.
fn check_pcm_hash(want: &PcmHash, flac: &Path) -> Result<(), EncodeError> {
    match pcm_hash(flac) {
        Ok(got) if got == *want => Ok(()),
        Ok(got) => Err(Refusal::new(
            RefusalReason::PcmMismatch,
            format!("source {}, FLAC {}", want.as_str(), got.as_str()),
        )
        .into()),
        Err(PcmHashError::Unsupported(why)) => Err(Refusal::new(
            RefusalReason::UnsupportedFormat,
            format!("the FLAC is outside PcmHash's scope: {why}"),
        )
        .into()),
        Err(e) => Err(staged_pcm_error(flac, e, |detail| {
            Refusal::new(RefusalReason::PcmMismatch, detail)
        })),
    }
}

/// 5.3: `flac -d --keep-foreign-metadata` rebuilds the source byte for byte.
fn check_rebuild(
    tool: &FlacTool,
    want: &ContentHash,
    staged: &Staged,
    observer: &dyn EncodeObserver,
) -> Result<(), EncodeError> {
    let flac = Some(staged.flac.as_path());
    timed(observer, Phase::Rebuild, flac, || {
        tool.decode(&staged.flac, &staged.rebuilt)
    })?;
    let got = timed(observer, Phase::HashRebuilt, flac, || {
        staged_hash(&staged.rebuilt)
    })?;
    if got == *want {
        return Ok(());
    }
    Err(Refusal::new(
        RefusalReason::RebuildMismatch,
        format!("source {want}, rebuilt {got}"),
    )
    .into())
}

/// 5.4: the tag facts of the FLAC are those of the source, as sets of facts.
fn check_tag_facts(want: &[(MusicValue, FactSource)], flac: &Path) -> Result<(), EncodeError> {
    let mismatch = |detail: String| Refusal::new(RefusalReason::TagMismatch, detail);
    // `tag_facts` flattens its errors to text; read the tag once here so that
    // an I/O failure on the staged FLAC is told from a parse failure.
    tags::check_staged_readable(flac)?;
    let mut got = tag_facts(flac, &comparison_source())
        .map_err(|e| mismatch(format!("reading the FLAC's tags: {e}")))?;
    // A Vorbis vendor string reads back as an EncoderSoftware fact. It names
    // what wrote the FLAC (libFLAC, or nothing once lofty rewrote the block),
    // not what the source's tags state. One the source does state would be written
    // as the vendor and still has to match. (With lofty 0.18 none can: it reads
    // ID3 `TSSE` as EncoderSettings, which is no tag fact.)
    got.retain(|g| !matches!(g.0, MusicValue::EncoderSoftware(_)) || want.contains(g));
    let mut unmatched: Vec<&(MusicValue, FactSource)> = got.iter().collect();
    for fact in want {
        match unmatched.iter().position(|g| **g == *fact) {
            Some(i) => {
                unmatched.swap_remove(i);
            }
            None => return Err(mismatch(format!("not in the FLAC: {:?}", fact.0)).into()),
        }
    }
    match unmatched.first() {
        Some(extra) => Err(mismatch(format!("not in the source: {:?}", extra.0)).into()),
        None => Ok(()),
    }
}
