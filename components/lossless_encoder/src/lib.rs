//! The verified AIFF or WAV to FLAC encoder (ADR-037).
//!
//! [`encode_to_flac`] runs `flac -8 --keep-foreign-metadata`,
//! writes Vorbis comments and PICTURE blocks from the source's tag, then proves
//! the result: stream properties equal, PcmHash equal, the original file
//! rebuilt byte for byte, tag facts and pictures equal. (No `--verify`: the
//! rebuild check compares every byte against the hash of the source, which is
//! stronger; see ADR-037.) The source's two hashes are read from it in
//! parallel ([`KnownSource`]), or given by whoever read the source already
//! ([`Encoder::encode_known`]). Anything less is an [`EncodeError`]:
//! - [`EncodeError::Refused`]: the file cannot be converted or verified; the
//!   caller keeps the source as the blob it was;
//! - [`EncodeError::Environment`]: the machine failed (no `flac`, disk I/O);
//!   the caller retries later.
//!
//! [`Encoder::start_raw`] is the unverified path: it starts `flac` on raw PCM that the caller
//! streams (a render, whose samples come from decoded parts, not from a file). None of the
//! checks above run; a caller that uses it proves what it wrote for itself.
//!
//! Home: a component of its own. `audio_transcoder` wraps ffmpeg for export, a
//! lossy path that drops what this one keeps; this one needs libFLAC, `audio_hash`
//! (the independent claxon decode) and the ingestion's tag facts, and nothing of
//! the library service, the fact store or the network.

use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use audio_hash::{
    content_hash, pcm_hash, pcm_info, AudioHashError, Container, PcmHashError, PcmInfo, PcmShape,
    Unsupported, FLAC_HASHABLE_BIT_DEPTHS,
};
use library_ingestion::fact_generator::tag_facts;
use music_facts::{ContentHash, FactSource, MusicValue};
use music_primitives::{CanonicalHash, PcmHash};
use storage_primitives::fs::FreeSpace;
use storage_primitives::ByteSize;

mod flac_tool;
mod phase_recorder;
mod refusal;
mod tags;

#[cfg(test)]
mod tests;

pub use phase_recorder::PhaseRecorder;
pub use refusal::{EncodeError, EnvironmentError, Refusal, RefusalReason};

#[cfg(feature = "test-support")]
pub use flac_tool::testing;
pub use flac_tool::RawEncode;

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

/// One timed piece of an encode, named after the code it runs. Ordered as they are reported (the
/// order they run in, but for the four of the parallel checks, which overlap); a refusal ends the
/// sequence early, so a refused file reports only some of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Phase {
    /// `pcm_info` of the source: the header, and what it is (AIFF or WAV, depth).
    ReadSource,
    /// The two reads of the source (in parallel) for its ContentHash and PcmHash. Only
    /// [`Encoder::encode`] has it: [`Encoder::encode_known`] is given them.
    HashSource,
    /// The tag facts of the source.
    TagFactsSource,
    /// `flac -8 -j<N> --keep-foreign-metadata`.
    Encode,
    /// `tags::write_from`: the Vorbis comments and pictures (lofty may rewrite the FLAC).
    Tag,
    /// Check 5.1: STREAMINFO equals the source's header.
    StreamInfo,
    /// Check 5.2: `pcm_hash` of the FLAC (claxon, a full decode). Runs beside [`Phase::Rebuild`]
    /// and [`Phase::HashFlac`].
    PcmHashFlac,
    /// Check 5.3, first half: `flac -d` rebuilds the source. Runs beside the other checks.
    Rebuild,
    /// Check 5.3, second half: the hash of the rebuilt source.
    HashRebuilt,
    /// The hash of the FLAC (the blob's entity key): a full read, beside the checks (a decode
    /// of it by claxon cannot also hash the file, as it skips the metadata and seeks).
    HashFlac,
    /// Check 5.4 and the picture check: tag facts and pictures of the FLAC.
    CheckTags,
}

impl Phase {
    /// Every phase, in the order they are reported.
    pub const ALL: [Phase; 11] = [
        Phase::ReadSource,
        Phase::HashSource,
        Phase::TagFactsSource,
        Phase::Encode,
        Phase::Tag,
        Phase::StreamInfo,
        Phase::PcmHashFlac,
        Phase::Rebuild,
        Phase::HashRebuilt,
        Phase::HashFlac,
        Phase::CheckTags,
    ];

    /// Whether the phase named `name` (see [`Phase::name`]) runs in parallel with others.
    pub fn name_runs_in_parallel(name: &str) -> bool {
        Phase::ALL
            .into_iter()
            .any(|phase| phase.name() == name && phase.runs_in_parallel())
    }

    /// Whether the phase runs beside others (the checks after 5.1), so that its start and end
    /// interleave with theirs.
    pub fn runs_in_parallel(self) -> bool {
        match self {
            Phase::PcmHashFlac | Phase::Rebuild | Phase::HashRebuilt | Phase::HashFlac => true,
            Phase::ReadSource
            | Phase::HashSource
            | Phase::TagFactsSource
            | Phase::Encode
            | Phase::Tag
            | Phase::StreamInfo
            | Phase::CheckTags => false,
        }
    }

    /// The name in logs.
    pub fn name(self) -> &'static str {
        match self {
            Phase::ReadSource => "read_source",
            Phase::HashSource => "hash_source",
            Phase::TagFactsSource => "tag_facts_source",
            Phase::Encode => "encode",
            Phase::Tag => "tag",
            Phase::StreamInfo => "stream_info",
            Phase::PcmHashFlac => "pcm_hash_flac",
            Phase::Rebuild => "rebuild",
            Phase::HashRebuilt => "hash_rebuilt",
            Phase::HashFlac => "hash_flac",
            Phase::CheckTags => "check_tags",
        }
    }
}

/// Who is told when each [`Phase`] of an encode starts and ends, also when it ends in a refusal
/// or an error (the time was spent). The encoder has no clock: the observer takes the time.
///
/// The checks run in parallel, so these are called from several threads (`Sync`) and phases
/// overlap: an observer keeps each phase's start apart, and takes the times itself.
///
/// `finished` is given the staged FLAC once there is one to name (from the phase that writes it
/// on). Only a test has a use for it, to damage the file and see the checks catch it; the
/// observer cannot stop the encode.
///
/// `budget` tells what the machine was asked to give at each of the two points the encoder asks
/// ([`BudgetPoint`]), and `asking` comes just before the ask, so that the ask itself can be timed
/// (a probe of playback may wait for an answer); an observer that does not log or record them
/// need not implement them.
pub trait EncodeObserver: Sync {
    fn started(&self, phase: Phase);
    fn finished(&self, phase: Phase, staged_flac: Option<&Path>);
    fn asking(&self, _at: BudgetPoint) {}
    fn budget(&self, _at: BudgetPoint, _budget: CpuBudget) {}
}

/// Where the encoder asks how much of the machine it may take (see [`CpuBudget`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetPoint {
    /// Before `flac` encodes: its thread count.
    Encode,
    /// When the checks start: in parallel or in turn.
    Checks,
}

/// The observer of [`Encoder::encode`]: tells nobody.
struct NoObserver;

impl EncodeObserver for NoObserver {
    fn started(&self, _: Phase) {}
    fn finished(&self, _: Phase, _: Option<&Path>) {}
}

/// Ask `probe` how much of the machine the encode may take at `at`, and tell `observer`.
fn ask_budget(
    probe: &dyn Fn() -> CpuBudget,
    at: BudgetPoint,
    observer: &dyn EncodeObserver,
) -> CpuBudget {
    observer.asking(at);
    let budget = probe();
    observer.budget(at, budget);
    budget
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

/// Spare space on top of twice the source (the FLAC, the rebuilt source and
/// tag rewrites), and what must still be free after a failure for it not to be
/// blamed on a full disk.
const SPACE_MARGIN: ByteSize = ByteSize::new(16 * 1024 * 1024);

/// How much of the machine an encode may take (ADR-039 section 5: background work yields to
/// playback). Asked per take, never mid-run (`flac` cannot change `-j` while running).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuBudget {
    /// One core's worth: `flac -j1`, and the checks and the source hashes run one after another.
    Quiet,
    /// `flac -j threads`, and the checks and the source hashes run in parallel.
    Full { threads: NonZeroUsize },
}

impl CpuBudget {
    /// Every core but one (the one is left to the rest of the node), at least one thread.
    pub fn full() -> Self {
        Self::for_cores(std::thread::available_parallelism().map_or(1, NonZeroUsize::get))
    }

    /// [`full`](Self::full) on a machine of `cores` cores.
    fn for_cores(cores: usize) -> Self {
        CpuBudget::Full {
            threads: NonZeroUsize::new(cores.saturating_sub(1)).unwrap_or(NonZeroUsize::MIN),
        }
    }

    /// The threads this budget allows: the `-j` of `flac`, and what any other background program
    /// of the same work (the export's ffmpeg) is given.
    pub fn threads(self) -> NonZeroUsize {
        match self {
            CpuBudget::Quiet => NonZeroUsize::MIN,
            CpuBudget::Full { threads } => threads,
        }
    }
}

/// `quiet -j1` or `full -j<threads>`: the budget in a log line.
impl std::fmt::Display for CpuBudget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CpuBudget::Quiet => write!(f, "quiet -j1"),
            CpuBudget::Full { threads } => write!(f, "full -j{threads}"),
        }
    }
}

/// Who says how much of the machine an encode may take, asked twice per encode: before `flac`
/// encodes (its thread count) and when the checks start (in parallel or in turn).
type BudgetProbe = Box<dyn Fn() -> CpuBudget + Send + Sync>;

pub struct Encoder {
    tool: FlacTool,
    free_space: FreeSpace,
    budget: BudgetProbe,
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
            free_space: Arc::new(storage_primitives::fs::available_bytes),
            // Quiet unless told otherwise: the library's conversions run while music may play.
            budget: Box::new(|| CpuBudget::Quiet),
        }
    }

    /// Asks `budget` how much of the machine each encode may take (twice per encode, see
    /// [`CpuBudget`]).
    pub fn with_budget(mut self, budget: impl Fn() -> CpuBudget + Send + Sync + 'static) -> Self {
        self.budget = Box::new(budget);
        self
    }

    /// Test hook: replaces the free-space probe.
    #[cfg(test)]
    pub(crate) fn with_free_space(
        mut self,
        probe: impl Fn(&Path) -> std::io::Result<ByteSize> + Send + Sync + 'static,
    ) -> Self {
        self.free_space = Arc::new(probe);
        self
    }

    /// Start `flac` writing `out` from raw PCM that the caller streams to the result (a render:
    /// the PCM does not come from a file). Nothing is verified here; the caller proves what it
    /// wrote. Uses the thread count of the current [`CpuBudget`].
    ///
    /// `flac` reads raw PCM of whole bytes: a depth other than 8, 16 or 24 bits is refused
    /// ([`RefusalReason::UnsupportedDepth`]) before `flac` runs.
    pub fn start_raw(&self, shape: PcmShape, out: &Path) -> Result<RawEncode, EncodeError> {
        if !raw_input_supported(shape) {
            return Err(Refusal::new(
                RefusalReason::UnsupportedDepth,
                format!("{shape}: raw input is 8, 16 or 24 bits"),
            )
            .into());
        }
        self.tool.ensure_usable()?;
        self.tool.start_raw(shape, out, (self.budget)().threads())
    }

    /// Encode `src` into `staging_dir/<source hex>.flac` and verify it.
    ///
    /// Refusals that need no encoder (float, compressed, more than 2 channels,
    /// unsupported depth, unreadable source) come before `flac` runs. The work
    /// happens in uniquely named files and the FLAC is renamed to its final
    /// name only once verified, so encodes of the same content at the same
    /// time do not trample each other. On every path the staging directory
    /// keeps nothing but the returned FLAC.
    ///
    /// The source's hashes are read from it (two reads in parallel), then this is
    /// [`encode_known`](Self::encode_known).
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
        let src = absolute_source(src)?;
        let info = read_source(&src, observer)?;
        // The one ask before `flac` encodes: it also sizes the source hashing.
        let budget = ask_budget(&*self.budget, BudgetPoint::Encode, observer);
        let known = timed(observer, Phase::HashSource, None, || {
            known_source(&src, budget)
        })?;
        self.encode_checked(&src, staging_dir, info, known, budget, observer)
    }

    /// [`encode`](Self::encode) of a source whose hashes (and length) the caller took while it
    /// read it, with a pass over it that the caller made anyway (a copy). Nothing here reads the
    /// source but `flac`: if the file is not what `known` says, the checks refuse the FLAC.
    pub fn encode_known(
        &self,
        src: &Path,
        staging_dir: &Path,
        known: KnownSource,
    ) -> Result<Verified, EncodeError> {
        self.encode_known_observed(src, staging_dir, known, &NoObserver)
    }

    /// [`encode_known`](Self::encode_known), telling `observer` when each [`Phase`] starts and ends.
    pub fn encode_known_observed(
        &self,
        src: &Path,
        staging_dir: &Path,
        known: KnownSource,
        observer: &dyn EncodeObserver,
    ) -> Result<Verified, EncodeError> {
        let src = absolute_source(src)?;
        let info = read_source(&src, observer)?;
        let budget = ask_budget(&*self.budget, BudgetPoint::Encode, observer);
        self.encode_checked(&src, staging_dir, info, known, budget, observer)
    }

    /// The one path both come to: `info` is what the header of the source says, `known` what the
    /// hashes say, `budget` what the machine may give `flac`'s encode.
    fn encode_checked(
        &self,
        src: &Path,
        staging_dir: &Path,
        info: SourceInfo,
        known: KnownSource,
        budget: CpuBudget,
        observer: &dyn EncodeObserver,
    ) -> Result<Verified, EncodeError> {
        let tag_facts = timed(observer, Phase::TagFactsSource, None, || {
            tag_facts(src, &comparison_source())
        })
        .map_err(|e| Refusal::new(RefusalReason::UnreadableSource, format!("tags: {e}")))?;
        let source = Source {
            info,
            known,
            tag_facts,
        };
        self.tool.ensure_usable()?;

        let staging = std::path::absolute(staging_dir)
            .and_then(|dir| fs::create_dir_all(&dir).map(|()| dir))
            .map_err(|e| EnvironmentError::Staging(format!("{}: {e}", staging_dir.display())))?;
        let hex = source.known.content_hash.hex();
        let unique = unique_suffix();
        let staged = Staged {
            flac: staging.join(format!("{hex}.{unique}.encoding.flac")),
            rebuilt: staging.join(format!("{hex}.{unique}.rebuilt.{}", source.info.extension)),
        };
        let final_path = staging.join(format!("{hex}.flac"));

        // A full disk must not look like a bad file: check before, and again
        // when something failed.
        let need = ByteSize::new(source.known.bytes)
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

        self.encode_staged(src, source, &staged, &final_path, budget, observer)
            .map_err(|e| self.blame_the_disk(e, &staging))
    }

    /// The work, in the staged files. `staged` removes what is left on failure.
    fn encode_staged(
        &self,
        src: &Path,
        source: Source,
        staged: &Staged,
        final_path: &Path,
        budget: CpuBudget,
        observer: &dyn EncodeObserver,
    ) -> Result<Verified, EncodeError> {
        let flac = Some(staged.flac.as_path());
        timed(observer, Phase::Encode, flac, || {
            self.tool.encode(src, &staged.flac, budget.threads())
        })?;
        timed(observer, Phase::Tag, flac, || {
            tags::write_from(src, &staged.flac)
        })?;

        let (flac_content_hash, flac_bytes) =
            accept(&self.tool, src, &source, staged, &*self.budget, observer)?;
        fs::rename(&staged.flac, final_path)
            .map_err(|e| EnvironmentError::StagedFile(format!("{}: {e}", final_path.display())))?;
        // `staged` still names the work file, which the rename has moved away:
        // dropping it removes the rebuilt source and nothing else.

        Ok(Verified {
            flac_path: final_path.to_path_buf(),
            pcm_hash: source.known.pcm_hash,
            source_content_hash: source.known.content_hash.into(),
            flac_content_hash: flac_content_hash.into(),
            tag_facts: source.tag_facts.into_iter().map(|(v, _)| v).collect(),
            source_bytes: source.known.bytes,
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

/// Whether [`Encoder::start_raw`] takes `shape`: `flac` reads raw PCM of whole bytes, 8, 16 or 24
/// bits. For callers that want to know before they decode anything.
pub fn raw_input_supported(shape: PcmShape) -> bool {
    matches!(shape.bits_per_sample(), 8 | 16 | 24)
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

/// What the hashes say about a source: the ContentHash and the PcmHash of the file, and its
/// length. Whoever read the file once already (a copy from a card) hands them to
/// [`Encoder::encode_known`], and no pass over the source is made again. They are not trusted
/// against the file: the FLAC is proved against them (PcmHash equal, the rebuilt file hashing to
/// `content_hash`), so a file that is not what they say is refused.
#[derive(Debug, Clone, PartialEq)]
pub struct KnownSource {
    pub content_hash: CanonicalHash,
    pub pcm_hash: PcmHash,
    pub bytes: u64,
}

/// What is known of the source before anything is encoded.
struct Source {
    info: SourceInfo,
    known: KnownSource,
    tag_facts: Vec<(MusicValue, FactSource)>,
}

/// What the header of the source says.
struct SourceInfo {
    info: PcmInfo,
    /// `aiff` or `wav`: flac rebuilds the file as the kind it came from.
    extension: &'static str,
}

/// The source of the tag facts compared in check 5.4. Both sides use it, so
/// only the facts differ.
fn comparison_source() -> FactSource {
    FactSource::new("lossless-encoder", env!("CARGO_PKG_VERSION"), "Acceptance")
}

/// An absolute path: flac must never take a name for an option.
fn absolute_source(src: &Path) -> Result<PathBuf, Refusal> {
    std::path::absolute(src).map_err(|e| {
        Refusal::new(
            RefusalReason::UnreadableSource,
            format!("{}: {e}", src.display()),
        )
    })
}

/// Read what the header of the source says, refusing what cannot be verified. Reads only the
/// header and runs no external program.
fn read_source(src: &Path, observer: &dyn EncodeObserver) -> Result<SourceInfo, Refusal> {
    let info = timed(observer, Phase::ReadSource, None, || pcm_info(src))
        .map_err(|e| Refusal::from(&e))?;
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
    Ok(SourceInfo { info, extension })
}

/// The hashes of the source (the library path, which has not read it before): the ContentHash
/// and the PcmHash are two reads of it, in parallel with a full budget (the one that is a
/// decode of the AIFF or WAV is the slower of the two and the page cache serves both), one
/// after the other when quiet.
fn known_source(src: &Path, budget: CpuBudget) -> Result<KnownSource, Refusal> {
    let (content, pcm) = match budget {
        CpuBudget::Quiet => (content_hash(src), pcm_hash(src)),
        CpuBudget::Full { .. } => std::thread::scope(|scope| {
            let content = scope.spawn(|| content_hash(src));
            let pcm = pcm_hash(src);
            (joined(content), pcm)
        }),
    };
    // The refusal of the audio first, as when the header was read before the file was hashed.
    let pcm_hash = pcm.map_err(|e| Refusal::from(&e))?;
    Ok(KnownSource {
        content_hash: content.map_err(unreadable)?,
        pcm_hash,
        bytes: fs::metadata(src).map_err(unreadable)?.len(),
    })
}

/// What `PcmHash` says about the source, as a reason. Exhaustive: a new
/// `Unsupported` must be placed here.
impl From<&PcmHashError> for Refusal {
    fn from(e: &PcmHashError) -> Self {
        let reason = match e {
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
            | PcmHashError::SampleOutOfRange { .. }
            | PcmHashError::DecoderPanic => RefusalReason::UnreadableSource,
        };
        Refusal::new(reason, e)
    }
}

/// The source could not be read.
fn unreadable(e: impl std::fmt::Display) -> Refusal {
    Refusal::new(RefusalReason::UnreadableSource, e)
}

/// ContentHash of a file this encoder wrote: failing to read it is the
/// machine's doing.
fn staged_hash(path: &Path) -> Result<CanonicalHash, EnvironmentError> {
    content_hash(path).map_err(|e| EnvironmentError::StagedFile(format!("{}: {e}", path.display())))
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

/// ADR-037 decision 5, every check on the final file; the hash and length of the FLAC (the
/// blob's entity key) if it passes them.
///
/// After 5.1, the long checks read the FLAC (or rebuild from it) independently, so they run
/// in parallel: 5.2 (claxon decode), 5.3 (`flac -d`, then the hash of what it wrote) and
/// the hash of the FLAC. The refusal is the first of 5.2, 5.3, then 5.4 and the pictures, as
/// when they ran in turn; the hash of the FLAC is the machine's to fail, and last.
///
/// `budget` is asked once the header is checked: with a full budget the three run in parallel,
/// when quiet they run in turn (5.2, 5.3, the hash), all to the end, so that the result is the
/// same either way.
fn accept(
    tool: &FlacTool,
    src: &Path,
    source: &Source,
    staged: &Staged,
    budget: &dyn Fn() -> CpuBudget,
    observer: &dyn EncodeObserver,
) -> Result<(CanonicalHash, u64), EncodeError> {
    let flac = Some(staged.flac.as_path());
    timed(observer, Phase::StreamInfo, flac, || {
        check_stream_info(&source.info.info, &staged.flac)
    })?;
    let pcm_check = || {
        timed(observer, Phase::PcmHashFlac, flac, || {
            check_pcm_hash(&source.known.pcm_hash, &staged.flac)
        })
    };
    let rebuild_check = || check_rebuild(tool, &source.known.content_hash, staged, observer);
    let hash_flac = || {
        timed(observer, Phase::HashFlac, flac, || {
            Ok::<_, EnvironmentError>((staged_hash(&staged.flac)?, staged_len(&staged.flac)?))
        })
    };
    let (pcm, rebuild, hashed) = match ask_budget(budget, BudgetPoint::Checks, observer) {
        CpuBudget::Quiet => (pcm_check(), rebuild_check(), hash_flac()),
        CpuBudget::Full { .. } => std::thread::scope(|scope| {
            let pcm = scope.spawn(pcm_check);
            let rebuild = scope.spawn(rebuild_check);
            let hashed = scope.spawn(hash_flac);
            (joined(pcm), joined(rebuild), joined(hashed))
        }),
    };
    pcm?;
    rebuild?;
    timed(observer, Phase::CheckTags, flac, || {
        check_tag_facts(&source.tag_facts, &staged.flac)?;
        tags::check_pictures(src, &staged.flac)?;
        Ok::<(), EncodeError>(())
    })?;
    Ok(hashed?)
}

/// The result of a check thread; a panic in it is the panic of the caller.
fn joined<T>(handle: std::thread::ScopedJoinHandle<'_, T>) -> T {
    handle
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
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
    want: &CanonicalHash,
    staged: &Staged,
    observer: &dyn EncodeObserver,
) -> Result<(), EncodeError> {
    let flac = Some(staged.flac.as_path());
    // The rebuilt file is written, then hashed: flac 1.5.0 refuses `--keep-foreign-metadata`
    // when decoding to stdout ("cannot be used when decoding from stdin or to stdout"), so it
    // cannot be piped into the hash.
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
    // not what the source's tags state. One the source does state (a WAV's RIFF
    // INFO `ISFT`, an MP4 `(c)too`) is written as the vendor and still has to
    // match. (ID3 `TSSE` is lofty's EncoderSettings, which is no tag fact.)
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
