//! `mdma recordings export`: render a recording on the node as one normalized file and download
//! it (ADR-039 §9, slice E6).
//!
//! The render runs on the node, in the recordings source (`RecordingsRequest::StartRender`), and
//! the CLI follows it by asking how it goes (`GetRenderStatus`) and says so. When it has finished
//! the console serves the file (`GET /api/recordings/<id>/renders/<key>`), which is downloaded
//! with `download_to`: resumable, and renamed into place only when whole. The recording is named by
//! the start of its id, as `recording_set` does, and resolved against the library's own list.
//!
//! The flags of the format (`--format`, `--rate`, `--depth`, `--bitrate`) are parsed together
//! into one `ExportFormat`, so a combination that means nothing (a bit rate for a FLAC, a depth
//! for an MP3, an MP3 above 48 kHz) is a usage error before anything is sent. What decides what
//! is said is a pure function of the node's status; the loop that polls takes its clock and its
//! sleeper from the caller, so the tests move a number and never wait.

use crate::ctx::Ctx;
use crate::duration::{duration_text, Precision};
use crate::import_view::{
    poll, with_stdout, Clock, LiveKey, Output, Polled, Sleeper, POLL_INTERVAL,
};
use crate::output::library_error;
use crate::recording_set::{self, RecordingRefArg};
use crate::recordings::Pace;
use crate::source::{recordings_call, source_with};
use crate::transfer::{build_http_client, download_to, DownloadError};
use audio_transcoder::{
    pcm_output_size, BitDepth, ExportFormat, Mp3Bitrate, Mp3Rate, Mp3Settings, PcmBits, PcmQuality,
    RateTarget, SampleRate, SourceAudio,
};
use bpaf::{construct, Parser};
use color_eyre::eyre::eyre;
use color_eyre::Result;
use hicli::{Arg, Choice, Success};
use library_ipc_client::{RecordingId, RecordingInfo};
use mdma_client::{SourceClient, SourceName};
use recordings_facts::download_file_name;
use recordings_protocol::{
    Normalize, RecordingsRequest, RecordingsResponse, RenderDone, RenderError, RenderPhase,
    RenderProgress, RenderStatus,
};
use reqwest::StatusCode;
use source_protocol::Capability;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;
use storage_primitives::ByteSize;

/// How long the recordings source may take to answer a render request. It answers at once, but
/// the first look at a recording asks the library.
const RENDER_TIMEOUT: Duration = Duration::from_secs(60);

/// What SoundCloud takes in one file.
const SOUNDCLOUD_LIMIT_BYTES: u64 = 4_000_000_000;

// ---------------------------------------------------------------------------------------------
// The arguments

/// The container and codec of the file
#[derive(Debug, Clone, Copy, PartialEq, Eq, Choice)]
pub(crate) enum FormatChoice {
    /// Lossless and compressed (default)
    Flac,
    /// Uncompressed PCM; cannot carry a cover image
    Wav,
    /// Uncompressed PCM
    Aiff,
    /// Lossy, at a constant bit rate
    Mp3,
}

/// The sample rate the file is at most (never raised above the recording's own)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Choice)]
pub(crate) enum RateChoice {
    /// The recording's own rate
    Keep,
    /// At most 44.1 kHz
    #[choice(name = "44100")]
    Hz44100,
    /// At most 48 kHz (default)
    #[choice(name = "48000")]
    Hz48000,
    /// At most 88.2 kHz
    #[choice(name = "88200")]
    Hz88200,
    /// At most 96 kHz
    #[choice(name = "96000")]
    Hz96000,
}

impl RateChoice {
    fn target(self) -> RateTarget {
        match self {
            RateChoice::Keep => RateTarget::Keep,
            RateChoice::Hz44100 => RateTarget::Limit(SampleRate::HZ_44100),
            RateChoice::Hz48000 => RateTarget::Limit(SampleRate::HZ_48000),
            RateChoice::Hz88200 => RateTarget::Limit(SampleRate::HZ_88200),
            RateChoice::Hz96000 => RateTarget::Limit(SampleRate::HZ_96000),
        }
    }
}

/// The bit depth the file is at most (never made deeper than the recording)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Choice)]
pub(crate) enum DepthChoice {
    /// The recording's own depth
    Keep,
    /// At most 16 bits
    #[choice(name = "16")]
    B16,
    /// At most 24 bits (default)
    #[choice(name = "24")]
    B24,
}

impl DepthChoice {
    fn limit(self) -> BitDepth {
        match self {
            DepthChoice::Keep => BitDepth::Keep,
            DepthChoice::B16 => BitDepth::Max(PcmBits::B16),
            DepthChoice::B24 => BitDepth::Max(PcmBits::B24),
        }
    }
}

/// The bit rate of an MP3, in kbit/s (default: 320)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Choice)]
pub(crate) enum BitrateChoice {
    /// 128 kbit/s: small
    #[choice(name = "128")]
    K128,
    /// 192 kbit/s
    #[choice(name = "192")]
    K192,
    /// 256 kbit/s
    #[choice(name = "256")]
    K256,
    /// 320 kbit/s: the best an MP3 does (default)
    #[choice(name = "320")]
    K320,
}

impl BitrateChoice {
    fn bitrate(self) -> Mp3Bitrate {
        match self {
            BitrateChoice::K128 => Mp3Bitrate::K128,
            BitrateChoice::K192 => Mp3Bitrate::K192,
            BitrateChoice::K256 => Mp3Bitrate::K256,
            BitrateChoice::K320 => Mp3Bitrate::K320,
        }
    }
}

/// Container and codec of the file (default: flac)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "format", metavar = "FORMAT")]
pub(crate) struct FormatOpt(Option<FormatChoice>);

/// Highest sample rate of the file, in Hz, or keep the recording's (default: 48000; an MP3 is at
/// most 48000)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "rate", metavar = "RATE")]
pub(crate) struct RateOpt(Option<RateChoice>);

/// Deepest bit depth of a FLAC, WAV or AIFF, or keep the recording's (default: 24; not for MP3)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "depth", metavar = "DEPTH")]
pub(crate) struct DepthOpt(Option<DepthChoice>);

/// Bit rate of an MP3 in kbit/s (default: 320; only for --format mp3)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "bitrate", metavar = "KBPS")]
pub(crate) struct BitrateOpt(Option<BitrateChoice>);

/// What the flags of the format make: one `ExportFormat`, or why they cannot.
fn shape(
    format: Option<FormatChoice>,
    rate: Option<RateChoice>,
    depth: Option<DepthChoice>,
    bitrate: Option<BitrateChoice>,
) -> Result<ExportFormat, &'static str> {
    // One exhaustive match: a new format must say what it does with each flag.
    match format.unwrap_or(FormatChoice::Flac) {
        FormatChoice::Flac => pcm_quality(rate, depth, bitrate).map(ExportFormat::Flac),
        FormatChoice::Wav => pcm_quality(rate, depth, bitrate).map(ExportFormat::Wav),
        FormatChoice::Aiff => pcm_quality(rate, depth, bitrate).map(ExportFormat::Aiff),
        FormatChoice::Mp3 => mp3_settings(rate, depth, bitrate).map(ExportFormat::Mp3),
    }
}

/// The quality of a FLAC, WAV or AIFF: what the flags leave out is [`PcmQuality::SHARE`]'s.
fn pcm_quality(
    rate: Option<RateChoice>,
    depth: Option<DepthChoice>,
    bitrate: Option<BitrateChoice>,
) -> Result<PcmQuality, &'static str> {
    if bitrate.is_some() {
        return Err("`--bitrate` only applies to `--format mp3`");
    }
    Ok(PcmQuality {
        rate: rate.map_or(PcmQuality::SHARE.rate, RateChoice::target),
        depth: depth.map_or(PcmQuality::SHARE.depth, DepthChoice::limit),
    })
}

/// The settings of an MP3: at most 48 kHz (`keep` and 48000 are the automatic rate), no depth.
fn mp3_settings(
    rate: Option<RateChoice>,
    depth: Option<DepthChoice>,
    bitrate: Option<BitrateChoice>,
) -> Result<Mp3Settings, &'static str> {
    if depth.is_some() {
        return Err("`--depth` does not apply to `--format mp3` (an MP3 has no bit depth)");
    }
    let rate = match rate {
        None | Some(RateChoice::Keep | RateChoice::Hz48000) => Mp3Rate::Auto,
        Some(RateChoice::Hz44100) => Mp3Rate::Hz44100,
        Some(RateChoice::Hz88200 | RateChoice::Hz96000) => return Err(
            "`--rate` above 48000 cannot be used with `--format mp3` (an MP3 is at most 48 kHz)",
        ),
    };
    let bitrate = bitrate.map_or(Mp3Settings::DEFAULT.bitrate, BitrateChoice::bitrate);
    Ok(Mp3Settings { bitrate, rate })
}

/// The format of the file, from `--format`, `--rate`, `--depth` and `--bitrate` read together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExportShape(pub ExportFormat);

// Stays hand-written, like `ExportFormats` of the track export: the four options are read
// together, and which combinations mean something depends on the format.
impl Arg for ExportShape {
    fn parser() -> impl Parser<Self> {
        let format = <FormatOpt as Arg>::parser();
        let rate = <RateOpt as Arg>::parser();
        let depth = <DepthOpt as Arg>::parser();
        let bitrate = <BitrateOpt as Arg>::parser();
        construct!(format, rate, depth, bitrate).parse(
            |(FormatOpt(format), RateOpt(rate), DepthOpt(depth), BitrateOpt(bitrate))| {
                shape(format, rate, depth, bitrate).map(Self)
            },
        )
    }
}

/// How the level of the file is set: `none`, `peak` or `peak:<dBFS>`
///
/// `none` leaves the level as recorded, `peak` raises it until the loudest sample reaches
/// -1 dBFS and `peak:-3` until it reaches the dBFS given, from -96 to -0.1 (default: peak).
/// The level is never lowered: a recording whose peak is already at or above the target is left
/// as recorded. The headroom leaves room for the overs a lower sample rate can make.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct NormalizeMode(pub Normalize);

impl FromStr for NormalizeMode {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "none" => Ok(Self(Normalize::None)),
            "peak" => Ok(Self(Normalize::default())),
            other => {
                let target = other
                    .strip_prefix("peak:")
                    .and_then(|dbfs| dbfs.parse::<f32>().ok())
                    .ok_or("expected `none`, `peak` or `peak:<dBFS>`, such as `peak:-1`")?;
                Normalize::peak(target)
                    .map(Self)
                    .map_err(|_| "the peak target must be from -96 to -0.1 dBFS")
            }
        }
    }
}

/// How the level is set: none, peak or peak:<dBFS> from -96 to -0.1 (default: peak, which raises
/// the level until the peak reaches -1 dBFS and never lowers it; none leaves the level as recorded)
#[derive(Debug, Clone, Copy, PartialEq, Arg)]
#[arg(long = "normalize", metavar = "MODE")]
pub(crate) struct NormalizeOpt(Option<NormalizeMode>);

/// Directory to save the file in (made if it is missing; default: the current directory)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(short = 'o', long = "output", metavar = "DIR", complete = dirs)]
pub(crate) struct DirOpt(pub Option<PathBuf>);

// No doc comment: a composed struct's doc is a heading above its rows, which would take them out
// of "Available options" and leave only `--help` there.
#[derive(Debug, PartialEq, Arg)]
pub(crate) struct ExportArgs {
    shape: ExportShape,
    normalize: NormalizeOpt,
    output: DirOpt,
    /// The recording: its id from `mdma recordings list` (the 8 characters after `id`), or enough of its start to be unique
    id: RecordingRefArg,
}

/// What `export` is asked to do.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ExportRequest {
    pub(crate) recording: recording_set::RecordingIdPrefix,
    pub(crate) format: ExportFormat,
    pub(crate) normalize: Normalize,
    pub(crate) dir: PathBuf,
}

impl ExportArgs {
    /// The request the arguments make, with the defaults for what they leave out: a FLAC at most
    /// 48 kHz and 24 bits, raised to a peak of -1 dBFS (never lowered), in the current directory.
    pub(crate) fn request(self) -> ExportRequest {
        ExportRequest {
            recording: self.id.0,
            format: self.shape.0,
            normalize: self
                .normalize
                .0
                .map_or_else(Normalize::default, |mode| mode.0),
            dir: self.output.0.unwrap_or_else(|| PathBuf::from(".")),
        }
    }
}

/// The flags that make `format` and `normalize` again, so that a hint can be pasted.
fn flags_text(format: &ExportFormat, normalize: &Normalize) -> String {
    let rate = |target: &RateTarget| match target {
        RateTarget::Keep => "keep".to_string(),
        RateTarget::Limit(rate) => rate.hz().to_string(),
    };
    let formatted = match format {
        ExportFormat::Flac(q) | ExportFormat::Wav(q) | ExportFormat::Aiff(q) => {
            let depth = match q.depth {
                BitDepth::Keep => "keep".to_string(),
                BitDepth::Max(bits) => bits.bits().to_string(),
            };
            format!(
                "--format {} --rate {} --depth {depth}",
                format.extension(),
                rate(&q.rate)
            )
        }
        ExportFormat::Mp3(settings) => {
            let hz = match settings.rate {
                Mp3Rate::Auto => 48_000,
                Mp3Rate::Hz44100 => 44_100,
            };
            format!(
                "--format mp3 --rate {hz} --bitrate {}",
                settings.bitrate.kbps()
            )
        }
    };
    let normalize = match normalize {
        Normalize::None => "none".to_string(),
        Normalize::Peak { target } => format!("peak:{}", target.db()),
    };
    format!("{formatted} --normalize {normalize}")
}

// ---------------------------------------------------------------------------------------------
// What is said

/// The commands the hints tell the user to run. Each repeats the `--node` the user gave, so that
/// running one reaches the same node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExportHints {
    /// The export again, with what it was asked for made explicit.
    repeat: String,
    /// How the node's import goes.
    import_status: String,
}

/// `text` as one word of a shell line: quoted when it holds anything but plain path characters.
fn shell_word(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '~' | '-'));
    if plain {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

impl ExportHints {
    pub(crate) fn new(ctx: &Ctx, recording: RecordingId, request: &ExportRequest) -> Self {
        let mut repeat = format!(
            "recordings export {recording} {}",
            flags_text(&request.format, &request.normalize)
        );
        if request.dir != Path::new(".") {
            repeat.push_str(&format!(
                " -o {}",
                shell_word(&request.dir.to_string_lossy())
            ));
        }
        Self {
            repeat: ctx.command(&repeat),
            import_status: ctx.command("recordings import --status"),
        }
    }
}

/// `48 kHz`, `44.1 kHz`.
fn khz_text(hz: u32) -> String {
    format!("{} kHz", f64::from(hz) / 1000.0)
}

/// What the file will be, in words.
fn format_text(format: &ExportFormat) -> String {
    match format {
        ExportFormat::Flac(q) | ExportFormat::Wav(q) | ExportFormat::Aiff(q) => {
            let rate = match q.rate {
                RateTarget::Keep => "at the recorded rate".to_string(),
                RateTarget::Limit(rate) => format!("at most {}", khz_text(rate.hz())),
            };
            let depth = match q.depth {
                BitDepth::Keep => "at the recorded depth".to_string(),
                BitDepth::Max(bits) => format!("at most {} bits", bits.bits()),
            };
            format!("{}, {rate}, {depth}", format.extension().to_uppercase())
        }
        ExportFormat::Mp3(settings) => {
            let rate = match settings.rate {
                Mp3Rate::Auto => khz_text(48_000),
                Mp3Rate::Hz44100 => khz_text(44_100),
            };
            format!("MP3, {} kbit/s, at most {rate}", settings.bitrate.kbps())
        }
    }
}

fn normalize_text(normalize: &Normalize) -> String {
    match normalize {
        Normalize::None => "level as recorded".to_string(),
        Normalize::Peak { target } => format!("peak up to {} dBFS", target.db()),
    }
}

/// The plan, said once it is known.
fn header_line(recording: RecordingId, format: &ExportFormat, normalize: &Normalize) -> String {
    let id = recording.to_string();
    format!(
        "Exporting {} as {}, {}",
        id.get(..8).unwrap_or(&id),
        format_text(format),
        normalize_text(normalize)
    )
}

/// The word for what the render is doing: its live line's word, and what the live line is keyed on.
fn phase_word(phase: RenderPhase) -> &'static str {
    match phase {
        RenderPhase::Preparing => "preparing",
        RenderPhase::Measuring => "measuring",
        RenderPhase::Mastering => "mastering",
        RenderPhase::Transcoding => "transcoding",
    }
}

/// The line for the render as it is: `mastering 41%  ~3m10s left`. The transcoding is one step
/// for ffmpeg, which reports no progress of its own, so it says no percentage.
fn progress_line(progress: &RenderProgress, left: Option<u64>) -> (LiveKey, String) {
    let word = phase_word(progress.phase);
    let mut text = word.to_string();
    if progress.phase != RenderPhase::Transcoding && progress.frames_total > 0 {
        let percent =
            (u128::from(progress.frames_done) * 100 / u128::from(progress.frames_total)).min(100);
        text.push_str(&format!(" {percent}%"));
    }
    if let Some(seconds) = left {
        text.push_str(&format!(
            "  ~{} left",
            duration_text(seconds, Precision::Minutes)
        ));
    }
    // One recording, so one line for each phase.
    (LiveKey::new(1, word), text)
}

/// The time left of the phase the render is in, from what this command has seen of its frame
/// count: an average over the looks since the phase began, which is steady enough not to jump.
#[derive(Debug, Default)]
struct PhaseEta {
    /// The phase of the first look, and the frames done and the time then.
    first: Option<(RenderPhase, u64, Duration)>,
}

impl PhaseEta {
    /// Seconds left of the phase at `now`, once two looks tell a speed.
    fn observe(&mut self, now: Duration, progress: &RenderProgress) -> Option<u64> {
        if self.first.is_none_or(|(phase, ..)| phase != progress.phase) {
            self.first = Some((progress.phase, progress.frames_done, now));
        }
        let (_, first_done, first_at) = self.first?;
        let gained = progress
            .frames_done
            .checked_sub(first_done)
            .filter(|gained| *gained > 0)?;
        let took = now.checked_sub(first_at).filter(|took| !took.is_zero())?;
        let left = progress.frames_total.saturating_sub(progress.frames_done);
        let seconds = (took.as_secs_f64() * left as f64 / gained as f64).round() as u64;
        (seconds > 0).then_some(seconds)
    }
}

/// What a render that did not start or did not end well says, and what to do about it.
fn error_text(error: &RenderError, hints: &ExportHints) -> String {
    match error {
        RenderError::ImportRunning => format!("{error}; {} shows how it goes", hints.import_status),
        RenderError::AlreadyRunning => format!(
            "{error}; when it has ended, run {} again",
            hints.repeat
        ),
        RenderError::CoverUnsupported { format } => format!(
            "{format} files cannot carry the cover image of this recording; choose --format flac, aiff or mp3"
        ),
        RenderError::TooLarge { format, size } => format!(
            "a {format} file of {size} would not fit the 4 GiB limit of its format; choose --format flac, or a lower --rate or --depth"
        ),
        other => other.to_string(),
    }
}

/// The sample format of the parts of `info`, and its length, as the transcoder's own size
/// prediction wants them: `None` unless every part has a format and they are all the same.
fn source_audio(info: &RecordingInfo) -> Option<SourceAudio> {
    let mut formats = info.parts.iter().map(|part| part.format.as_ref());
    let first = formats.next()??;
    if !formats.all(|format| format == Some(first)) {
        return None;
    }
    Some(SourceAudio {
        ext: "flac".to_string(),
        sample_rate: Some(first.sample_rate),
        bit_depth: u8::try_from(first.bits_per_sample).ok(),
        duration: info.duration_ms.map(Duration::from_millis),
        channels: Some(first.channels),
        ..SourceAudio::default()
    })
}

/// How big the file will be, where that can be known beforehand: the uncompressed PCM of a WAV or
/// AIFF, the bit rate times the length of an MP3. A FLAC is smaller than its PCM, by an amount
/// that cannot be known before it is made, and is not predicted.
fn predicted_bytes(info: &RecordingInfo, format: &ExportFormat) -> Option<u64> {
    match format {
        ExportFormat::Flac(_) => None,
        ExportFormat::Wav(_) | ExportFormat::Aiff(_) => {
            pcm_output_size(format, &source_audio(info)?).map(|size| size.bytes())
        }
        ExportFormat::Mp3(settings) => {
            // kbit/s is 125 bytes a second
            Some(u64::from(settings.bitrate.kbps()) * 125 * info.duration_ms? / 1000)
        }
    }
}

/// The warning for a file that SoundCloud would refuse for its size, said before the render starts.
fn size_warning(info: &RecordingInfo, format: &ExportFormat) -> Option<String> {
    let bytes = predicted_bytes(info, format).filter(|bytes| *bytes > SOUNDCLOUD_LIMIT_BYTES)?;
    let advice = match format {
        ExportFormat::Mp3(_) => "choose a lower --bitrate",
        _ => "choose --format flac or mp3, or a lower --rate or --depth",
    };
    Some(format!(
        "Warning: the {} file will be about {}, over the 4 GB SoundCloud takes in one file; {advice}",
        format.extension(),
        ByteSize::new(bytes)
    ))
}

/// A recording that was exported: the file, and what the node did.
#[derive(Debug)]
pub(crate) struct Exported {
    pub(crate) path: PathBuf,
    pub(crate) size: u64,
    /// A file of that name was there, and is replaced.
    pub(crate) replaced: bool,
    pub(crate) done: RenderDone,
}

/// What is said of an export that was saved (or that replaced a file of the same name).
fn summary_lines(exported: &Exported) -> Vec<String> {
    let done = &exported.done;
    let found = if done.cached {
        " (rendered before, found)"
    } else {
        ""
    };
    let verb = if exported.replaced {
        "Replaced"
    } else {
        "Saved"
    };
    let level = if done.gain.is_unity() {
        match done.normalize {
            Normalize::Peak { .. } if done.sample_peak == Some(0.0) => {
                "Level unchanged (silent recording)".to_string()
            }
            Normalize::Peak { target } => format!(
                "Level unchanged (peak already at or above {} dBFS)",
                target.db()
            ),
            Normalize::None => "Level unchanged (as recorded)".to_string(),
        }
    } else {
        format!("Gain applied: {}", done.gain)
    };
    let mut lines = vec![
        format!(
            "{verb} {} ({}){found}",
            exported.path.display(),
            ByteSize::new(exported.size)
        ),
        level,
    ];
    if done.clamped > 0 {
        lines.push(format!(
            "Warning: {} samples had to be brought back into range; the file may be distorted, check it before sharing",
            done.clamped
        ));
    }
    lines
}

// ---------------------------------------------------------------------------------------------
// Rendering and downloading

/// What is asked of the node, and how its status is told from another render's.
#[derive(Debug, Clone, Copy)]
struct Wanted {
    recording: RecordingId,
    format: ExportFormat,
    normalize: Normalize,
}

impl Wanted {
    /// Whether `status` is of the render this command asked for. The status of the last render
    /// stays until the next starts, and another client may have started one since.
    fn is_for(&self, status: &RenderStatus) -> bool {
        let of = |recording: RecordingId, format: &ExportFormat, normalize: &Normalize| {
            recording == self.recording && *format == self.format && *normalize == self.normalize
        };
        match status {
            RenderStatus::Idle => false,
            RenderStatus::Running(p) | RenderStatus::Stopped(p) => {
                of(p.recording, &p.format, &p.normalize)
            }
            RenderStatus::Finished(d) => of(d.recording, &d.format, &d.normalize),
            RenderStatus::Failed {
                progress: Some(p), ..
            } => of(p.recording, &p.format, &p.normalize),
            // Failed before it made progress: nothing says whose it was, and ours was running.
            RenderStatus::Failed { progress: None, .. } => true,
        }
    }
}

/// What an export needs to reach the node: its recordings source for the render, its console for
/// the file, and a clock for the time left.
pub(crate) struct Exporter<'a> {
    pub(crate) source: &'a SourceClient,
    pub(crate) name: &'a SourceName,
    pub(crate) http: &'a reqwest::blocking::Client,
    /// The console's address: the host, and the port if it is not 80.
    pub(crate) node: &'a str,
    pub(crate) clock: &'a dyn Clock,
    /// Called once the render is done, before the file is downloaded: gives Ctrl-C back its
    /// default effect (see [`Pace::release_interrupt`]).
    pub(crate) release_interrupt: &'a dyn Fn(),
}

impl Exporter<'_> {
    /// Ask the recordings source `request` and read its answer as a render status: a refusal is
    /// the failure, said as [`error_text`] says it.
    fn ask(&self, request: RecordingsRequest, hints: &ExportHints) -> Result<RenderStatus> {
        match recordings_call(self.source, self.name, request)? {
            RecordingsResponse::RenderStatus { status } => Ok(status),
            RecordingsResponse::RenderRefused { error } => {
                Err(eyre!("{}", error_text(&error, hints)))
            }
            RecordingsResponse::Error { error } => Err(eyre!("{error}")),
            RecordingsResponse::ImportStatus { .. }
            | RecordingsResponse::MetadataSet { .. }
            | RecordingsResponse::MetadataRefused { .. } => Err(eyre!(
                "the node answered a render request with the answer to another kind of request"
            )),
        }
    }

    /// The user let go of the render: ask the node to stop it, and say how to start again.
    fn stop_render(&self, hints: &ExportHints, out: &mut dyn FnMut(Output)) {
        match self.ask(RecordingsRequest::StopRender, hints) {
            Ok(_) => out(Output::Line(format!(
                "Stopping the render on the node (nothing half-made is kept); to export again, run {}",
                hints.repeat
            ))),
            Err(e) => out(Output::Line(format!(
                "Could not ask the node to stop the render: {e}"
            ))),
        }
    }

    /// Start the render and follow it until it ends.
    fn render(
        &self,
        wanted: &Wanted,
        hints: &ExportHints,
        sleeper: &mut dyn Sleeper,
        out: &mut dyn FnMut(Output),
    ) -> Result<Polled<RenderDone>> {
        let started = self.ask(
            RecordingsRequest::StartRender {
                recording: wanted.recording,
                format: wanted.format,
                normalize: wanted.normalize,
            },
            hints,
        )?;
        self.follow(wanted, started, hints, sleeper, out)
    }

    /// Say how the render goes until it ends, asking for its status every [`POLL_INTERVAL`].
    /// `first` is the status the start was answered with.
    fn follow(
        &self,
        wanted: &Wanted,
        first: RenderStatus,
        hints: &ExportHints,
        sleeper: &mut dyn Sleeper,
        out: &mut dyn FnMut(Output),
    ) -> Result<Polled<RenderDone>> {
        let mut eta = PhaseEta::default();
        let mut ask = || self.ask(RecordingsRequest::GetRenderStatus, hints);
        let mut step = |status: &RenderStatus| -> ControlFlow<Result<RenderDone>> {
            match status {
                RenderStatus::Idle => ControlFlow::Break(Err(eyre!(
                    "the node has no render running any more (was it restarted?); to export again, run {}",
                    hints.repeat
                ))),
                _ if !wanted.is_for(status) => ControlFlow::Break(Err(eyre!(
                    "the node's render job is working on another export now; when it has ended, run {} again",
                    hints.repeat
                ))),
                RenderStatus::Running(progress) => {
                    let left = eta.observe(self.clock.now(), progress);
                    let (key, text) = progress_line(progress, left);
                    out(Output::Live { key, text });
                    ControlFlow::Continue(())
                }
                RenderStatus::Finished(done) => ControlFlow::Break(Ok(done.clone())),
                RenderStatus::Stopped(_) => ControlFlow::Break(Err(eyre!(
                    "the render was stopped on the node; to export again, run {}",
                    hints.repeat
                ))),
                RenderStatus::Failed { error, .. } => {
                    ControlFlow::Break(Err(eyre!("{}", error_text(error, hints))))
                }
            }
        };
        match poll(first, &mut ask, sleeper, &mut step)? {
            Polled::Done(result) => result.map(Polled::Done),
            Polled::Interrupted => {
                self.stop_render(hints, out);
                Ok(Polled::Interrupted)
            }
        }
    }

    /// Where the console serves the file of `done`.
    fn url(&self, wanted: &Wanted, done: &RenderDone) -> String {
        format!(
            "http://{}/api/recordings/{}/renders/{}",
            self.node,
            wanted.recording,
            done.key.hex()
        )
    }

    /// Download the file of `done` to `dest`. The console answers 404 for a file that a newer
    /// export of the recording replaced: the render is started again, once (it is found, not
    /// made, when nothing changed). It answers 409 while a render of the recording is running:
    /// wait for it, showing how it goes.
    fn fetch(
        &self,
        wanted: &Wanted,
        mut done: RenderDone,
        dest: &Path,
        hints: &ExportHints,
        sleeper: &mut dyn Sleeper,
        out: &mut dyn FnMut(Output),
    ) -> Result<Polled<Exported>> {
        let replaced = dest.exists();
        let mut restarted = false;
        let mut waiting = false;
        let mut eta = PhaseEta::default();
        loop {
            match download_to(self.http, &self.url(wanted, &done), dest) {
                Ok(size) => {
                    return Ok(Polled::Done(Exported {
                        path: dest.to_path_buf(),
                        size,
                        replaced,
                        done,
                    }))
                }
                Err(DownloadError::Http(StatusCode::NOT_FOUND)) if !restarted => {
                    restarted = true;
                    out(Output::Line(
                        "The file is gone from the node (a newer export replaced it); rendering it again"
                            .to_string(),
                    ));
                    done = match self.render(wanted, hints, sleeper, out)? {
                        Polled::Done(done) => done,
                        Polled::Interrupted => return Ok(Polled::Interrupted),
                    };
                }
                Err(DownloadError::Http(StatusCode::NOT_FOUND)) => {
                    return Err(eyre!(
                        "the node does not have the file it just rendered (HTTP 404); run {} again",
                        hints.repeat
                    ))
                }
                Err(DownloadError::Http(StatusCode::CONFLICT)) => {
                    if !std::mem::replace(&mut waiting, true) {
                        out(Output::Line(
                            "The node is making another export of this recording; waiting for it"
                                .to_string(),
                        ));
                    }
                    // The console's 409 carries the render's status; the source has it too.
                    let status = self.ask(RecordingsRequest::GetRenderStatus, hints)?;
                    if let RenderStatus::Running(progress) = &status {
                        if wanted.is_for(&status) {
                            let left = eta.observe(self.clock.now(), progress);
                            let (key, text) = progress_line(progress, left);
                            out(Output::Live { key, text });
                        }
                    }
                    if !sleeper.sleep(POLL_INTERVAL) {
                        out(Output::Line(format!(
                            "Interrupted; the render on the node goes on; to export again, run {}",
                            hints.repeat
                        )));
                        return Ok(Polled::Interrupted);
                    }
                }
                Err(e @ (DownloadError::Incomplete { .. } | DownloadError::Network(_))) => {
                    return Err(eyre!(
                        "the download failed: {e}; the part that came is kept, run {} to resume",
                        hints.repeat
                    ))
                }
                Err(e) => return Err(eyre!("the download failed: {e}")),
            }
        }
    }
}

/// Export `info`: say what is planned, render it on the node, download it into the directory of
/// `request`. The file is named after the recording, as the console names it.
pub(crate) fn export_recording(
    exporter: &Exporter<'_>,
    info: &RecordingInfo,
    request: &ExportRequest,
    hints: &ExportHints,
    sleeper: &mut dyn Sleeper,
    out: &mut dyn FnMut(Output),
) -> Result<Polled<Exported>> {
    let wanted = Wanted {
        recording: info.id,
        format: request.format,
        normalize: request.normalize,
    };
    out(Output::Line(header_line(
        info.id,
        &request.format,
        &request.normalize,
    )));
    if let Some(warning) = size_warning(info, &request.format) {
        out(Output::Line(warning));
    }
    let dest = request.dir.join(download_file_name(
        &info.metadata,
        info.recorded.as_ref(),
        request.format.extension(),
    ));
    let done = match exporter.render(&wanted, hints, sleeper, out)? {
        Polled::Done(done) => done,
        Polled::Interrupted => return Ok(Polled::Interrupted),
    };
    // The download does not look at the interrupt flag: Ctrl-C must end the command, leaving the
    // part that came (and its ETag) to resume from.
    (exporter.release_interrupt)();
    exporter.fetch(&wanted, done, &dest, hints, sleeper, out)
}

/// The exit code of a command that Ctrl-C ended: 128 and SIGINT.
const INTERRUPTED_EXIT_CODE: u8 = 130;

/// Do what `request` says: find the recording, render it on the node, download the file. Says
/// where it was saved, on stdout. Ctrl-C ends it with exit code 130.
pub(crate) fn run(ctx: &Ctx, request: ExportRequest) -> Result<Success> {
    let library = ctx.node().library()?;
    let recordings = library.list_recordings().map_err(library_error)?;
    let id = recording_set::resolve(&recordings, &request.recording)?;
    let info = recordings
        .iter()
        .find(|recording| recording.id == id)
        .ok_or_else(|| eyre!("no recording has the id {id}"))?;

    let (node, node_ip) = ctx.node().require_node()?;
    let http = build_http_client(&node, node_ip)?;
    let (name, source) = source_with(ctx, Capability::Recordings, Some(RENDER_TIMEOUT))?;
    let hints = ExportHints::new(ctx, id, &request);

    let pace = Pace::new();
    let mut sleeper = pace;
    let exporter = Exporter {
        source: &source,
        name: &name,
        http: &http,
        node: &node,
        clock: &pace,
        release_interrupt: &Pace::release_interrupt,
    };
    with_stdout(&pace, |out| {
        match export_recording(&exporter, info, &request, &hints, &mut sleeper, out)? {
            Polled::Done(exported) => {
                summary_lines(&exported)
                    .into_iter()
                    .for_each(|line| out(Output::Line(line)));
                Ok(Success::OK)
            }
            Polled::Interrupted => Ok(Success::code(INTERRUPTED_EXIT_CODE)),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_view::testing::{FakeClock, FakeSleeper};
    use crate::test_support::{
        ctx_named, ctx_with_sources_on, failure_text, fake_source_answering, help, parses, run_arg,
        usage_error,
    };
    use pretty_assertions::assert_eq;
    use recordings_protocol::Gain;
    use source_protocol::{SourceRequest, SourceResponse};
    use std::cell::Cell;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn flac(rate: RateTarget, depth: BitDepth) -> ExportFormat {
        ExportFormat::Flac(PcmQuality { rate, depth })
    }

    fn limit(rate: SampleRate) -> RateTarget {
        RateTarget::Limit(rate)
    }

    fn max(bits: PcmBits) -> BitDepth {
        BitDepth::Max(bits)
    }

    fn shape_of(flags: &[&str]) -> Result<ExportFormat, String> {
        run_arg::<ExportShape>(flags).map(|shape| shape.0)
    }

    // ---- parsing the format -----------------------------------------------------------------

    #[test]
    fn every_valid_combination_of_the_format_flags_is_one_export_format() {
        let share = PcmQuality::SHARE;
        let table: Vec<(&[&str], ExportFormat)> = vec![
            (&[], ExportFormat::RECORDING_DEFAULT),
            (&["--format", "flac"], ExportFormat::Flac(share)),
            (&["--format", "wav"], ExportFormat::Wav(share)),
            (&["--format", "aiff"], ExportFormat::Aiff(share)),
            (
                &["--format", "wav", "--rate", "keep", "--depth", "keep"],
                ExportFormat::Wav(PcmQuality::MASTER),
            ),
            (
                &["--rate", "96000"],
                flac(limit(SampleRate::HZ_96000), max(PcmBits::B24)),
            ),
            (
                &["--rate", "88200"],
                flac(limit(SampleRate::HZ_88200), max(PcmBits::B24)),
            ),
            (
                &["--rate", "44100", "--depth", "16"],
                flac(limit(SampleRate::HZ_44100), max(PcmBits::B16)),
            ),
            (
                &["--depth", "keep"],
                flac(limit(SampleRate::HZ_48000), BitDepth::Keep),
            ),
            (
                &["--rate", "keep"],
                flac(RateTarget::Keep, max(PcmBits::B24)),
            ),
            (
                &["--format", "aiff", "--depth", "16", "--rate", "48000"],
                ExportFormat::Aiff(PcmQuality {
                    rate: limit(SampleRate::HZ_48000),
                    depth: max(PcmBits::B16),
                }),
            ),
            (
                &["--format", "mp3"],
                ExportFormat::Mp3(Mp3Settings::DEFAULT),
            ),
            (
                &["--format", "mp3", "--bitrate", "128"],
                ExportFormat::Mp3(Mp3Settings {
                    bitrate: Mp3Bitrate::K128,
                    rate: Mp3Rate::Auto,
                }),
            ),
            (
                &["--format", "mp3", "--rate", "44100", "--bitrate", "256"],
                ExportFormat::Mp3(Mp3Settings {
                    bitrate: Mp3Bitrate::K256,
                    rate: Mp3Rate::Hz44100,
                }),
            ),
            (
                &["--format", "mp3", "--rate", "48000"],
                ExportFormat::Mp3(Mp3Settings::DEFAULT),
            ),
            (
                &["--format", "mp3", "--rate", "keep", "--bitrate", "192"],
                ExportFormat::Mp3(Mp3Settings {
                    bitrate: Mp3Bitrate::K192,
                    rate: Mp3Rate::Auto,
                }),
            ),
        ];
        for (flags, expected) in table {
            assert_eq!(shape_of(flags), Ok(expected), "{flags:?}");
        }
    }

    #[test]
    fn a_combination_that_means_nothing_is_a_usage_error_that_says_why() {
        let table: &[(&[&str], &str)] = &[
            (
                &["--bitrate", "192"],
                "`--bitrate` only applies to `--format mp3`",
            ),
            (
                &["--format", "wav", "--bitrate", "320"],
                "`--bitrate` only applies to `--format mp3`",
            ),
            (
                &["--format", "aiff", "--bitrate", "128"],
                "`--bitrate` only applies to `--format mp3`",
            ),
            (
                &["--format", "mp3", "--depth", "16"],
                "`--depth` does not apply to `--format mp3`",
            ),
            (
                &["--format", "mp3", "--depth", "keep"],
                "`--depth` does not apply to `--format mp3`",
            ),
            (
                &["--format", "mp3", "--rate", "88200"],
                "`--rate` above 48000 cannot be used with `--format mp3`",
            ),
            (
                &["--format", "mp3", "--rate", "96000", "--bitrate", "320"],
                "`--rate` above 48000 cannot be used with `--format mp3`",
            ),
        ];
        for (flags, wanted) in table {
            let error = shape_of(flags).unwrap_err();
            assert!(error.contains(wanted), "{flags:?}: {error}");
        }
    }

    #[test]
    fn a_word_that_is_not_one_of_the_choices_names_the_choices() {
        for (flags, wanted) in [
            (&["--format", "ogg"][..], "`flac`, `wav`, `aiff` or `mp3`"),
            (
                &["--rate", "22050"],
                "`keep`, `44100`, `48000`, `88200` or `96000`",
            ),
            (&["--depth", "32"], "`keep`, `16` or `24`"),
            (&["--bitrate", "200"], "`128`, `192`, `256` or `320`"),
        ] {
            let error = shape_of(flags).unwrap_err();
            assert!(error.contains(wanted), "{flags:?}: {error}");
        }
    }

    #[test]
    fn normalize_is_none_peak_or_a_peak_target_in_range() {
        let table: &[(&str, Normalize)] = &[
            ("none", Normalize::None),
            ("peak", Normalize::default()),
            ("peak:-1", Normalize::default()),
            ("peak:-3", Normalize::peak(-3.0).unwrap()),
            ("peak:-1.5", Normalize::peak(-1.5).unwrap()),
            ("peak:-96", Normalize::peak(-96.0).unwrap()),
            ("peak:-0.1", Normalize::peak(-0.1).unwrap()),
        ];
        for (text, expected) in table {
            assert_eq!(
                run_arg::<NormalizeOpt>(&["--normalize", text]),
                Ok(NormalizeOpt(Some(NormalizeMode(*expected)))),
                "{text}"
            );
        }
        assert_eq!(run_arg::<NormalizeOpt>(&[]), Ok(NormalizeOpt(None)));
        for text in [
            "peak:0",
            "peak:-0.05",
            "peak:-97",
            "peak:3",
            "peak:nan",
            "peak:-inf",
        ] {
            let error = run_arg::<NormalizeOpt>(&["--normalize", text]).unwrap_err();
            assert!(error.contains("from -96 to -0.1 dBFS"), "{text}: {error}");
        }
        for text in ["peak:", "peak:loud", "loud", "none:1", "Peak", ""] {
            let error = run_arg::<NormalizeOpt>(&["--normalize", text]).unwrap_err();
            assert!(
                error.contains("expected `none`, `peak` or `peak:<dBFS>`"),
                "{text:?}: {error}"
            );
        }
    }

    #[test]
    fn the_defaults_are_the_share_flac_peak_normalized_in_the_current_directory() {
        let request = run_arg::<ExportArgs>(&["1b2c3d4e"]).unwrap().request();
        assert_eq!(
            request,
            ExportRequest {
                recording: "1b2c3d4e".parse().unwrap(),
                format: ExportFormat::RECORDING_DEFAULT,
                normalize: Normalize::default(),
                dir: PathBuf::from("."),
            }
        );
        // 48 kHz and 24 bits, peak up to -1 dBFS: what the ADR names.
        assert_eq!(
            request.format,
            flac(limit(SampleRate::HZ_48000), max(PcmBits::B24))
        );
        assert_eq!(request.normalize, Normalize::peak(-1.0).unwrap());
    }

    #[test]
    fn the_command_parses_with_every_option_and_needs_a_recording() {
        assert_eq!(
            parses(&["recordings", "export", "1b2c3d4e"]),
            ["recordings", "export"]
        );
        assert_eq!(
            parses(&[
                "recordings",
                "export",
                "--format",
                "mp3",
                "--rate",
                "44100",
                "--bitrate",
                "192",
                "--normalize",
                "peak:-1",
                "-o",
                "out",
                "1b2c3d4e",
            ]),
            ["recordings", "export"]
        );
        // Options may follow the id.
        assert_eq!(
            parses(&["recordings", "export", "1b2c3d4e", "--output", "out"]),
            ["recordings", "export"]
        );
        usage_error(&["recordings", "export"]);
        usage_error(&["recordings", "export", "--format", "wav"]);
        let text = usage_error(&["recordings", "export", "zz"]);
        assert!(text.contains("recording's id"), "{text}");
        let text = usage_error(&["recordings", "export", "--bitrate", "192", "1b2c3d4e"]);
        assert!(text.contains("only applies to `--format mp3`"), "{text}");
    }

    #[test]
    fn the_output_directory_and_the_normalization_reach_the_request() {
        let request = run_arg::<ExportArgs>(&[
            "--normalize",
            "none",
            "-o",
            "somewhere/else",
            "--format",
            "mp3",
            "1b2c3d4e",
        ])
        .unwrap()
        .request();
        assert_eq!(request.normalize, Normalize::None);
        assert_eq!(request.dir, PathBuf::from("somewhere/else"));
        assert_eq!(request.format, ExportFormat::Mp3(Mp3Settings::DEFAULT));
    }

    #[test]
    fn the_help_has_a_row_for_every_option_and_the_id_with_its_choices() {
        let text = help(&["recordings", "export", "--help"]);
        // The positional under "Available positional items", the options (with `--help`) under
        // "Available options": not under a heading made of a struct's doc comment.
        for heading in ["Available positional items:", "Available options:"] {
            assert!(text.contains(heading), "{heading}: {text}");
        }
        let rows = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for wanted in [
            "--format=FORMAT Container and codec of the file (default: flac) [flac, wav, aiff, mp3]",
            "--rate=RATE Highest sample rate of the file",
            "[keep, 44100, 48000, 88200, 96000]",
            "--depth=DEPTH Deepest bit depth of a FLAC, WAV or AIFF",
            "[keep, 16, 24]",
            "--bitrate=KBPS Bit rate of an MP3 in kbit/s (default: 320; only for --format mp3) [128, 192, 256, 320]",
            "--normalize=MODE How the level is set: none, peak or peak:<dBFS>",
            "-o, --output=DIR Directory to save the file in",
            "ID The recording: its id from `mdma recordings list` (the 8 characters after `id`), or enough of its start to be unique",
            "-h, --help",
        ] {
            assert!(rows.contains(wanted), "{wanted}: {text}");
        }
    }

    #[test]
    fn the_help_has_examples_and_says_what_soundcloud_takes() {
        let text = help(&["recordings", "export", "--help"]);
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for wanted in [
            "--format",
            "--rate",
            "--depth",
            "--bitrate",
            "--normalize",
            "-o",
            "SoundCloud",
            "up to 4 GB",
            "Ctrl-C asks the node to stop the render",
            "Ctrl-C during the download keeps the part; run the command again to resume",
            "mdma recordings export 1b2c3d4e",
            "mdma recordings export 1b2c3d4e --format mp3 --bitrate 192",
            "mdma recordings export 1b2c3d4e --format flac -o ~/soundcloud",
            "mdma recordings list",
        ] {
            assert!(flat.contains(wanted), "{wanted}: {text}");
        }
    }

    #[test]
    fn the_flags_of_a_hint_make_the_same_format_and_normalization_again() {
        let formats = [
            ExportFormat::RECORDING_DEFAULT,
            ExportFormat::Wav(PcmQuality::MASTER),
            ExportFormat::Aiff(PcmQuality::CDJ),
            flac(limit(SampleRate::HZ_96000), max(PcmBits::B16)),
            ExportFormat::Mp3(Mp3Settings::DEFAULT),
            ExportFormat::Mp3(Mp3Settings {
                bitrate: Mp3Bitrate::K128,
                rate: Mp3Rate::Hz44100,
            }),
        ];
        for format in formats {
            for normalize in [
                Normalize::None,
                Normalize::default(),
                Normalize::peak(-1.5).unwrap(),
            ] {
                let flags = flags_text(&format, &normalize);
                let words: Vec<&str> = flags.split(' ').collect();
                let args = run_arg::<ExportArgs>(&[&words[..], &["1b2c3d4e"]].concat())
                    .unwrap()
                    .request();
                assert_eq!(
                    (args.format, args.normalize),
                    (format, normalize),
                    "{flags}"
                );
            }
        }
    }

    // ---- what is said -----------------------------------------------------------------------

    fn recording_id() -> RecordingId {
        "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap()
    }

    fn recording_with(
        parts: serde_json::Value,
        duration_ms: Option<u64>,
        metadata: serde_json::Value,
    ) -> RecordingInfo {
        serde_json::from_value(serde_json::json!({
            "id": recording_id(),
            "recorded": {"Date": "2026-03-14"},
            "origin": null,
            "parts": parts,
            "duration_ms": duration_ms,
            "continuation_missing": false,
            "metadata": metadata,
        }))
        .unwrap()
    }

    fn part(sample_rate: u32, bits: u16) -> serde_json::Value {
        serde_json::json!({
            "take": format!("sha256:{}", "ab".repeat(32)),
            "original_name": "260314_0099.wav",
            "duration_ms": 3_600_000,
            "stored": "flac",
            "stored_bytes": 1,
            "format": {"channels": 2, "sample_rate": sample_rate, "bits_per_sample": bits},
        })
    }

    /// A recording of two hours of 96 kHz 24-bit stereo, in two parts.
    fn two_hours() -> RecordingInfo {
        recording_with(
            serde_json::json!([part(96_000, 24), part(96_000, 24)]),
            Some(7_200_000),
            serde_json::json!({}),
        )
    }

    #[test]
    fn a_wav_or_aiff_over_4_gb_is_warned_about_by_its_predicted_size() {
        let info = two_hours();
        // 2 h at 96 kHz, 24 bits, two channels: 4.1 GB.
        for format in [
            ExportFormat::Wav(PcmQuality::MASTER),
            ExportFormat::Aiff(PcmQuality::MASTER),
        ] {
            let warning = size_warning(&info, &format).expect("a warning");
            assert_eq!(
                warning,
                format!(
                    "Warning: the {} file will be about 4.1 GB, over the 4 GB SoundCloud takes in one file; choose --format flac or mp3, or a lower --rate or --depth",
                    format.extension()
                )
            );
        }
    }

    #[test]
    fn what_fits_or_cannot_be_known_is_not_warned_about() {
        let info = two_hours();
        // At 48 kHz the same recording is 2.1 GB; 16 bits make it smaller still.
        assert_eq!(
            size_warning(&info, &ExportFormat::Wav(PcmQuality::SHARE)),
            None
        );
        assert_eq!(
            size_warning(&info, &ExportFormat::Aiff(PcmQuality::CDJ)),
            None
        );
        // A FLAC is not predicted, however large its PCM would be.
        assert_eq!(
            size_warning(&info, &ExportFormat::Flac(PcmQuality::MASTER)),
            None
        );
        // 2 h of 320 kbit/s is 288 MB.
        assert_eq!(
            size_warning(&info, &ExportFormat::Mp3(Mp3Settings::DEFAULT)),
            None
        );
        // No length, no parts, or parts that differ: nothing to go by.
        let unknown_length = recording_with(
            serde_json::json!([part(96_000, 24)]),
            None,
            serde_json::json!({}),
        );
        let no_parts = recording_with(
            serde_json::json!([]),
            Some(7_200_000),
            serde_json::json!({}),
        );
        let differing = recording_with(
            serde_json::json!([part(96_000, 24), part(48_000, 24)]),
            Some(7_200_000),
            serde_json::json!({}),
        );
        for info in [unknown_length, no_parts, differing] {
            assert_eq!(
                size_warning(&info, &ExportFormat::Wav(PcmQuality::MASTER)),
                None
            );
        }
    }

    #[test]
    fn an_mp3_is_predicted_from_its_bit_rate_and_the_advice_is_a_lower_one() {
        // 30 h at 320 kbit/s: 4.3 GB.
        let long = recording_with(
            serde_json::json!([part(48_000, 24)]),
            Some(30 * 3_600_000),
            serde_json::json!({}),
        );
        let warning = size_warning(&long, &ExportFormat::Mp3(Mp3Settings::DEFAULT)).unwrap();
        assert!(
            warning.contains("the mp3 file will be about 4.3 GB"),
            "{warning}"
        );
        assert!(warning.ends_with("choose a lower --bitrate"), "{warning}");
        let at_128 = ExportFormat::Mp3(Mp3Settings {
            bitrate: Mp3Bitrate::K128,
            rate: Mp3Rate::Auto,
        });
        assert_eq!(size_warning(&long, &at_128), None);
    }

    fn progress(phase: RenderPhase, done: u64, total: u64) -> RenderProgress {
        RenderProgress {
            recording: recording_id(),
            format: ExportFormat::RECORDING_DEFAULT,
            normalize: Normalize::default(),
            phase,
            frames_done: done,
            frames_total: total,
            started_at: "2026-12-03T10:00:00Z".parse().unwrap(),
        }
    }

    #[test]
    fn the_progress_line_says_the_phase_the_percent_and_the_time_left_when_known() {
        let (key, text) = progress_line(&progress(RenderPhase::Mastering, 41, 100), Some(190));
        assert_eq!(text, "mastering 41%  ~3m10s left");
        assert_eq!(key, LiveKey::new(1, "mastering"));
        let (_, text) = progress_line(&progress(RenderPhase::Measuring, 0, 100), None);
        assert_eq!(text, "measuring 0%");
        let (_, text) = progress_line(&progress(RenderPhase::Preparing, 0, 0), None);
        assert_eq!(text, "preparing");
        // ffmpeg reports no progress: no percentage to be wrong about.
        let (key, text) = progress_line(&progress(RenderPhase::Transcoding, 0, 100), None);
        assert_eq!(text, "transcoding");
        assert_ne!(key, LiveKey::new(1, "mastering"));
        // A count past the total is whole, not more.
        let (_, text) = progress_line(&progress(RenderPhase::Mastering, 150, 100), None);
        assert_eq!(text, "mastering 100%");
    }

    #[test]
    fn the_time_left_comes_from_the_frames_gained_since_the_phase_began() {
        let mut eta = PhaseEta::default();
        let at = Duration::from_secs;
        assert_eq!(
            eta.observe(at(0), &progress(RenderPhase::Mastering, 10, 100)),
            None
        );
        // 40 frames in 2 s, 50 to go: 2.5 s, rounded.
        assert_eq!(
            eta.observe(at(2), &progress(RenderPhase::Mastering, 50, 100)),
            Some(3)
        );
        // Another phase starts the average again.
        assert_eq!(
            eta.observe(at(4), &progress(RenderPhase::Transcoding, 0, 100)),
            None
        );
        assert_eq!(
            eta.observe(at(6), &progress(RenderPhase::Transcoding, 0, 100)),
            None
        );
        // Nothing left is not said as "0 s".
        let mut eta = PhaseEta::default();
        eta.observe(at(0), &progress(RenderPhase::Mastering, 0, 100));
        assert_eq!(
            eta.observe(at(2), &progress(RenderPhase::Mastering, 100, 100)),
            None
        );
    }

    #[test]
    fn the_header_says_what_the_file_will_be() {
        assert_eq!(
            header_line(
                recording_id(),
                &ExportFormat::RECORDING_DEFAULT,
                &Normalize::default()
            ),
            "Exporting 1b2c3d4e as FLAC, at most 48 kHz, at most 24 bits, peak up to -1 dBFS"
        );
        assert_eq!(
            header_line(
                recording_id(),
                &ExportFormat::Mp3(Mp3Settings {
                    bitrate: Mp3Bitrate::K192,
                    rate: Mp3Rate::Hz44100
                }),
                &Normalize::None
            ),
            "Exporting 1b2c3d4e as MP3, 192 kbit/s, at most 44.1 kHz, level as recorded"
        );
        assert_eq!(
            header_line(
                recording_id(),
                &ExportFormat::Wav(PcmQuality::MASTER),
                &Normalize::peak(-1.5).unwrap()
            ),
            "Exporting 1b2c3d4e as WAV, at the recorded rate, at the recorded depth, peak up to -1.5 dBFS"
        );
    }

    fn hints() -> ExportHints {
        ExportHints {
            repeat: "mdma --node n.local recordings export 1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9"
                .to_string(),
            import_status: "mdma --node n.local recordings import --status".to_string(),
        }
    }

    #[test]
    fn every_render_error_says_what_it_is_and_the_typed_ones_name_what_to_choose() {
        let take = recordings_protocol::RenderError::PartNotReady {
            take: library_ipc_client::CanonicalHash::from_sha256([1; 32]),
            reason: "it is stored as a WAV".into(),
        };
        let others = [
            take,
            RenderError::NoParts,
            RenderError::RecordingNotFound { id: recording_id() },
            RenderError::CoverNotFound {
                hash: library_ipc_client::CanonicalHash::from_sha256([2; 32]),
            },
            RenderError::Unrenderable {
                message: "the parts differ in format".into(),
            },
            RenderError::Library {
                message: "timed out".into(),
            },
            RenderError::Environment {
                message: "ffmpeg not found".into(),
            },
        ];
        for error in others {
            assert_eq!(error_text(&error, &hints()), error.to_string());
        }
        let cover = error_text(
            &RenderError::CoverUnsupported {
                format: "wav".into(),
            },
            &hints(),
        );
        assert_eq!(
            cover,
            "wav files cannot carry the cover image of this recording; choose --format flac, aiff or mp3"
        );
        let large = error_text(
            &RenderError::TooLarge {
                format: "wav".into(),
                size: ByteSize::new(5_000_000_000),
            },
            &hints(),
        );
        assert_eq!(
            large,
            "a wav file of 5.0 GB would not fit the 4 GiB limit of its format; choose --format flac, or a lower --rate or --depth"
        );
        let import = error_text(&RenderError::ImportRunning, &hints());
        assert_eq!(
            import,
            "an import is running; render when it has ended; mdma --node n.local recordings import --status shows how it goes"
        );
        let running = error_text(&RenderError::AlreadyRunning, &hints());
        assert!(
            running.starts_with(
                "a render is already running; when it has ended, run mdma --node n.local recordings export"
            ),
            "{running}"
        );
    }

    #[test]
    fn the_hints_repeat_the_node_the_user_named_and_what_was_asked() {
        let request = ExportRequest {
            recording: "1b2c".parse().unwrap(),
            format: ExportFormat::Mp3(Mp3Settings::DEFAULT),
            normalize: Normalize::peak(-1.0).unwrap(),
            dir: PathBuf::from("my music/out"),
        };
        let named = ExportHints::new(
            &ctx_named(Some("mdma-stage2.local")),
            recording_id(),
            &request,
        );
        assert_eq!(
            named.repeat,
            "mdma --node mdma-stage2.local recordings export 1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9 \
             --format mp3 --rate 48000 --bitrate 320 --normalize peak:-1 -o 'my music/out'"
        );
        assert_eq!(
            named.import_status,
            "mdma --node mdma-stage2.local recordings import --status"
        );
        let plain = ExportHints::new(
            &ctx_named(None),
            recording_id(),
            &ExportRequest {
                dir: PathBuf::from("."),
                ..request
            },
        );
        assert!(
            plain.repeat.starts_with("mdma recordings export 1b2c3d4e"),
            "{}",
            plain.repeat
        );
        assert!(!plain.repeat.contains("-o"), "{}", plain.repeat);
    }

    fn done(recording: RecordingId, key: &str) -> RenderDone {
        RenderDone {
            recording,
            format: ExportFormat::RECORDING_DEFAULT,
            normalize: Normalize::default(),
            key: recordings_protocol::ExportKey::from_hex(key).unwrap(),
            file_name: format!("{recording}.{key}.flac"),
            bytes: ByteSize::new(1_200_000_000),
            gain: Gain::new(2.5).unwrap(),
            sample_peak: Some(0.1),
            clamped: 0,
            cached: false,
        }
    }

    #[test]
    fn a_level_left_unchanged_says_so_instead_of_a_gain() {
        let mut exported = Exported {
            path: PathBuf::from("./mix.flac"),
            size: 1_200_000_000,
            replaced: false,
            done: done(recording_id(), &"ab".repeat(32)),
        };
        exported.done.gain = Gain::UNITY;
        exported.done.sample_peak = Some(0.99);
        assert_eq!(
            summary_lines(&exported),
            [
                "Saved ./mix.flac (1.2 GB)",
                "Level unchanged (peak already at or above -1 dBFS)"
            ]
        );
        exported.done.normalize = Normalize::peak(-3.0).unwrap();
        assert_eq!(
            summary_lines(&exported)[1],
            "Level unchanged (peak already at or above -3 dBFS)"
        );
        exported.done.sample_peak = Some(0.0);
        assert_eq!(
            summary_lines(&exported)[1],
            "Level unchanged (silent recording)"
        );
        exported.done.normalize = Normalize::None;
        exported.done.sample_peak = None;
        assert_eq!(summary_lines(&exported)[1], "Level unchanged (as recorded)");
    }

    #[test]
    fn a_saved_export_says_where_how_big_the_gain_and_warns_of_clamping() {
        let mut exported = Exported {
            path: PathBuf::from("./DJ Roger - Friday night.flac"),
            size: 1_200_000_000,
            replaced: false,
            done: done(recording_id(), &"ab".repeat(32)),
        };
        assert_eq!(
            summary_lines(&exported),
            [
                "Saved ./DJ Roger - Friday night.flac (1.2 GB)",
                "Gain applied: +2.50 dB"
            ]
        );
        exported.done.cached = true;
        exported.done.clamped = 12;
        exported.replaced = true;
        assert_eq!(
            summary_lines(&exported),
            [
                "Replaced ./DJ Roger - Friday night.flac (1.2 GB) (rendered before, found)",
                "Gain applied: +2.50 dB",
                "Warning: 12 samples had to be brought back into range; the file may be distorted, check it before sharing",
            ]
        );
    }

    // ---- against a node ---------------------------------------------------------------------

    const KEY: &str = "ab";

    fn key() -> String {
        KEY.repeat(32)
    }

    fn titled() -> RecordingInfo {
        recording_with(
            serde_json::json!([part(96_000, 24)]),
            Some(3_600_000),
            serde_json::json!({"title": "Friday night", "artist": "DJ Roger"}),
        )
    }

    fn status(status: RenderStatus) -> SourceResponse {
        SourceResponse::Recordings(RecordingsResponse::RenderStatus { status })
    }

    fn running(done: u64) -> RenderStatus {
        RenderStatus::Running(progress(RenderPhase::Mastering, done, 100))
    }

    fn finished() -> RenderStatus {
        RenderStatus::Finished(done(recording_id(), &key()))
    }

    /// One answer of the fake console.
    struct Reply {
        status: &'static str,
        headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
        /// The length the head promises, when it is not the body's.
        promised: Option<usize>,
    }

    fn file(body: &[u8]) -> Reply {
        Reply {
            status: "200 OK",
            headers: vec![("etag", format!("\"{}\"", key()))],
            body: body.to_vec(),
            promised: None,
        }
    }

    fn refusal(status: &'static str) -> Reply {
        Reply {
            status,
            headers: vec![("content-type", "application/json".to_string())],
            body: b"{\"error\":\"no\"}".to_vec(),
            promised: None,
        }
    }

    /// The request heads a fake console read, once it has answered all it was given replies for.
    struct Served(std::sync::mpsc::Receiver<Vec<String>>);

    impl Served {
        /// The heads. A console that was asked for fewer requests than it has replies never
        /// finishes: that is a failure of the test, said after a deadline, not a hang.
        fn heads(self) -> Vec<String> {
            self.0
                .recv_timeout(Duration::from_secs(10))
                .expect("the console was asked for fewer requests than the test expects")
        }
    }

    /// A console that answers one request on a connection of its own for each of `replies`; the
    /// address to ask it at, and what it read.
    fn console(replies: Vec<Reply>) -> (String, Served) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let node = listener.local_addr().unwrap().to_string();
        let (done, served) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut heads = Vec::new();
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut received = Vec::new();
                let mut chunk = [0u8; 4096];
                while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = stream.read(&mut chunk).unwrap();
                    received.extend_from_slice(&chunk[..n]);
                }
                heads.push(String::from_utf8_lossy(&received).to_string());
                let mut head = format!(
                    "HTTP/1.1 {}\r\ncontent-length: {}\r\nconnection: close\r\n",
                    reply.status,
                    reply.promised.unwrap_or(reply.body.len())
                );
                for (name, value) in &reply.headers {
                    head.push_str(&format!("{name}: {value}\r\n"));
                }
                head.push_str("\r\n");
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(&reply.body).unwrap();
            }
            // The test may be gone already.
            let _ = done.send(heads);
        });
        (node, Served(served))
    }

    /// What an export did against a fake node.
    struct Ran {
        result: Result<Polled<Exported>>,
        outputs: Vec<Output>,
        requests: Vec<RecordingsRequest>,
        /// The request heads the console read.
        gets: Vec<String>,
        /// How many times the fake sleeper was asked to wait.
        slept: usize,
        /// How many times Ctrl-C was given back its default effect.
        released: usize,
        dir: tempfile::TempDir,
    }

    impl Ran {
        /// The export that was saved (the run was not interrupted).
        fn saved(&self) -> &Exported {
            match self.result.as_ref().expect("the export did not fail") {
                Polled::Done(exported) => exported,
                Polled::Interrupted => panic!("the export was interrupted"),
            }
        }

        fn interrupted(&self) -> bool {
            matches!(self.result, Ok(Polled::Interrupted))
        }

        fn lines(&self) -> Vec<String> {
            self.outputs
                .iter()
                .map(|output| match output {
                    Output::Line(text) | Output::Live { text, .. } => text.clone(),
                })
                .collect()
        }

        fn failure(self) -> String {
            failure_text(self.result.map(|_| ()))
        }
    }

    /// Export `info` against a recordings source that answers with `answer` and a console that
    /// answers with `replies`, a sleeper that lets go after `patience` sleeps.
    fn export_against(
        info: &RecordingInfo,
        replies: Vec<Reply>,
        patience: usize,
        answer: impl Fn(RecordingsRequest) -> SourceResponse + Send + 'static,
    ) -> Ran {
        export_against_as(
            info,
            ExportFormat::RECORDING_DEFAULT,
            replies,
            patience,
            answer,
        )
    }

    /// As [`export_against`], for a file in `format`.
    fn export_against_as(
        info: &RecordingInfo,
        format: ExportFormat,
        replies: Vec<Reply>,
        patience: usize,
        answer: impl Fn(RecordingsRequest) -> SourceResponse + Send + 'static,
    ) -> Ran {
        let dir = tempfile::tempdir().unwrap();
        export_into(info, format, dir, replies, patience, answer)
    }

    /// As [`export_against_as`], saving into `dir`.
    fn export_into(
        info: &RecordingInfo,
        format: ExportFormat,
        dir: tempfile::TempDir,
        replies: Vec<Reply>,
        patience: usize,
        answer: impl Fn(RecordingsRequest) -> SourceResponse + Send + 'static,
    ) -> Ran {
        let sources = tempfile::tempdir().unwrap();
        let received = fake_source_answering(
            sources.path(),
            "usb",
            &[Capability::Recordings],
            move |request| match request {
                SourceRequest::Recordings(request) => answer(request),
                other => panic!("the CLI asked for something else: {other:?}"),
            },
        );
        let ctx = ctx_with_sources_on(sources.path(), Some("mdma-stage2.local"));
        let (name, source) =
            source_with(&ctx, Capability::Recordings, Some(RENDER_TIMEOUT)).unwrap();
        let (node, served) = console(replies);
        // The console is on this machine: no proxy from the environment may stand in between.
        let http = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap();
        let request = ExportRequest {
            recording: "1b2c".parse().unwrap(),
            format,
            normalize: Normalize::default(),
            dir: dir.path().to_path_buf(),
        };
        let hints = ExportHints::new(&ctx, info.id, &request);
        let clock = FakeClock(Cell::new(0));
        let mut sleeper = FakeSleeper::new(&clock, patience);
        let released = Cell::new(0);
        let release = || released.set(released.get() + 1);
        let exporter = Exporter {
            source: &source,
            name: &name,
            http: &http,
            node: &node,
            clock: &clock,
            release_interrupt: &release,
        };
        let mut outputs = Vec::new();
        let result = export_recording(
            &exporter,
            info,
            &request,
            &hints,
            &mut sleeper,
            &mut |output| outputs.push(output),
        );
        let requests = received
            .try_iter()
            .map(|bytes| match serde_json::from_slice(&bytes).unwrap() {
                SourceRequest::Recordings(request) => request,
                other => panic!("not a recordings request: {other:?}"),
            })
            .collect();
        Ran {
            result,
            outputs,
            requests,
            gets: served.heads(),
            slept: sleeper.slept.len(),
            released: released.get(),
            dir,
        }
    }

    fn start_render() -> RecordingsRequest {
        RecordingsRequest::StartRender {
            recording: recording_id(),
            format: ExportFormat::RECORDING_DEFAULT,
            normalize: Normalize::default(),
        }
    }

    /// The statuses a fake source answers one after the other, the last one for every request
    /// after it.
    fn statuses(
        script: Vec<RenderStatus>,
    ) -> impl Fn(RecordingsRequest) -> SourceResponse + Send + 'static {
        let script = Arc::new(Mutex::new(
            script
                .into_iter()
                .collect::<std::collections::VecDeque<_>>(),
        ));
        move |_| {
            let mut script = script.lock().unwrap();
            let next = if script.len() > 1 {
                script.pop_front().unwrap()
            } else {
                script.front().cloned().unwrap()
            };
            status(next)
        }
    }

    #[test]
    fn the_render_is_polled_to_the_end_and_the_file_is_downloaded_under_a_friendly_name() {
        let ran = export_against(
            &titled(),
            vec![file(b"fLaC the whole file")],
            100,
            statuses(vec![running(10), running(50), finished()]),
        );
        let path = ran.saved().path.clone();
        assert_eq!(path, ran.dir.path().join("DJ Roger - Friday night.flac"));
        assert_eq!(std::fs::read(&path).unwrap(), b"fLaC the whole file");
        assert_eq!(ran.saved().size, 19);
        assert!(!ran.saved().replaced);
        // Ctrl-C was given back its default effect once, for the download.
        assert_eq!(ran.released, 1);
        assert!(!path
            .with_file_name("DJ Roger - Friday night.flac.part")
            .exists());

        assert_eq!(
            ran.requests,
            [
                start_render(),
                RecordingsRequest::GetRenderStatus,
                RecordingsRequest::GetRenderStatus,
            ]
        );
        assert_eq!(ran.slept, 2);
        assert_eq!(
            ran.gets[0].lines().next().unwrap(),
            format!(
                "GET /api/recordings/{}/renders/{} HTTP/1.1",
                recording_id(),
                key()
            )
        );
        let lines = ran.lines();
        assert_eq!(
            lines[0],
            "Exporting 1b2c3d4e as FLAC, at most 48 kHz, at most 24 bits, peak up to -1 dBFS"
        );
        // The live line shows the phase and the percent; once there are two looks, the time left.
        assert_eq!(lines[1], "mastering 10%");
        assert_eq!(lines[2], "mastering 50%  ~3s left");
        // The summary is `run`'s: the export itself says no more.
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn a_render_that_was_made_before_is_downloaded_at_once() {
        let ran = export_against(&titled(), vec![file(b"x")], 100, statuses(vec![finished()]));
        assert!(ran.result.is_ok());
        assert_eq!(ran.requests, [start_render()]);
        assert_eq!(ran.slept, 0);
    }

    #[test]
    fn ctrl_c_is_given_back_only_once_the_render_is_over() {
        // Interrupted or failed while it renders: the flag is still the one that is looked at.
        let ran = export_against(&titled(), vec![], 1, statuses(vec![running(10)]));
        assert!(ran.interrupted());
        assert_eq!(ran.released, 0);
        let failed = RenderStatus::Failed {
            error: RenderError::NoParts,
            progress: None,
        };
        let ran = export_against(&titled(), vec![], 100, statuses(vec![failed]));
        assert_eq!(ran.released, 0);
    }

    #[test]
    fn a_file_of_that_name_that_is_there_is_replaced_and_it_says_so() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("DJ Roger - Friday night.flac"), b"old").unwrap();
        let ran = export_into(
            &titled(),
            ExportFormat::RECORDING_DEFAULT,
            dir,
            vec![file(b"new file")],
            100,
            statuses(vec![finished()]),
        );
        assert!(ran.saved().replaced);
        assert_eq!(std::fs::read(&ran.saved().path).unwrap(), b"new file");
        assert!(summary_lines(ran.saved())[0].starts_with("Replaced "));
    }

    #[test]
    fn a_recording_with_no_title_is_saved_under_its_date() {
        let untitled = recording_with(
            serde_json::json!([part(96_000, 24)]),
            Some(3_600_000),
            serde_json::json!({}),
        );
        let ran = export_against(&untitled, vec![file(b"x")], 100, statuses(vec![finished()]));
        assert_eq!(
            ran.saved().path,
            ran.dir.path().join("recording-2026-03-14.flac")
        );
    }

    #[test]
    fn a_size_warning_is_said_before_the_render_starts() {
        let info = two_hours();
        // The node refuses a WAV this large; the warning came first, so it is no surprise.
        let ran = export_against_as(
            &info,
            ExportFormat::Wav(PcmQuality::MASTER),
            vec![],
            100,
            |_| {
                SourceResponse::Recordings(RecordingsResponse::RenderRefused {
                    error: RenderError::TooLarge {
                        format: "wav".into(),
                        size: ByteSize::new(4_147_204_096),
                    },
                })
            },
        );
        let lines = ran.lines();
        assert_eq!(
            lines[0],
            "Exporting 1b2c3d4e as WAV, at the recorded rate, at the recorded depth, peak up to -1 dBFS"
        );
        assert!(
            lines[1].starts_with("Warning: the wav file will be about 4.1 GB"),
            "{lines:?}"
        );
        assert!(ran.failure().contains("--format flac"));
    }

    #[test]
    fn a_failed_render_says_its_error_for_each_error() {
        let errors = [
            RenderError::AlreadyRunning,
            RenderError::ImportRunning,
            RenderError::RecordingNotFound { id: recording_id() },
            RenderError::NoParts,
            RenderError::CoverNotFound {
                hash: library_ipc_client::CanonicalHash::from_sha256([2; 32]),
            },
            RenderError::CoverUnsupported {
                format: "wav".into(),
            },
            RenderError::TooLarge {
                format: "wav".into(),
                size: ByteSize::new(5_000_000_000),
            },
            RenderError::Unrenderable {
                message: "the parts differ in format".into(),
            },
            RenderError::Library {
                message: "timed out".into(),
            },
            RenderError::Environment {
                message: "ffmpeg not found".into(),
            },
        ];
        for error in errors {
            // Failing while it ran, with how far it had come...
            let failed = RenderStatus::Failed {
                error: error.clone(),
                progress: Some(progress(RenderPhase::Mastering, 10, 100)),
            };
            let ran = export_against(&titled(), vec![], 100, statuses(vec![running(5), failed]));
            let text = ran.failure();
            // ... is the node's own message, which the typed ones put in the CLI's words.
            if !matches!(
                error,
                RenderError::CoverUnsupported { .. } | RenderError::TooLarge { .. }
            ) {
                assert!(text.starts_with(&error.to_string()), "{error:?}: {text}");
            }
            // The same error refused at the start says the same.
            let refused = error.clone();
            let ran = export_against(&titled(), vec![], 100, move |_| {
                SourceResponse::Recordings(RecordingsResponse::RenderRefused {
                    error: refused.clone(),
                })
            });
            assert_eq!(ran.requests, [start_render()]);
            // (Up to the `-o` of the hints: each run has a directory of its own.)
            let again = ran.failure();
            assert_eq!(
                again.split(" -o ").next(),
                text.split(" -o ").next(),
                "{error:?}"
            );
        }
    }

    #[test]
    fn the_typed_errors_name_what_to_choose_and_a_busy_node_says_how_to_look() {
        let cover = RenderStatus::Failed {
            error: RenderError::CoverUnsupported {
                format: "wav".into(),
            },
            progress: None,
        };
        let text = export_against(&titled(), vec![], 100, statuses(vec![cover])).failure();
        assert!(text.contains("flac, aiff or mp3"), "{text}");
        let large = RenderStatus::Failed {
            error: RenderError::TooLarge {
                format: "wav".into(),
                size: ByteSize::new(5_000_000_000),
            },
            progress: None,
        };
        let text = export_against(&titled(), vec![], 100, statuses(vec![large])).failure();
        assert!(text.contains("--format flac"), "{text}");
        let busy = RenderStatus::Failed {
            error: RenderError::ImportRunning,
            progress: None,
        };
        let text = export_against(&titled(), vec![], 100, statuses(vec![busy])).failure();
        assert!(
            text.contains("mdma --node mdma-stage2.local recordings import --status"),
            "{text}"
        );
    }

    #[test]
    fn a_status_of_another_export_or_none_at_all_is_not_followed() {
        let other_recording = {
            let mut p = progress(RenderPhase::Mastering, 1, 100);
            p.recording = "00000000-0000-4000-8000-000000000009".parse().unwrap();
            RenderStatus::Running(p)
        };
        let other_format = {
            let mut p = progress(RenderPhase::Mastering, 1, 100);
            p.format = ExportFormat::Mp3(Mp3Settings::DEFAULT);
            RenderStatus::Running(p)
        };
        let other_normalize = {
            let mut p = progress(RenderPhase::Mastering, 1, 100);
            p.normalize = Normalize::None;
            RenderStatus::Running(p)
        };
        for other in [other_recording, other_format, other_normalize] {
            let text = export_against(&titled(), vec![], 100, statuses(vec![other])).failure();
            assert!(text.contains("working on another export"), "{text}");
            assert!(
                text.contains("mdma --node mdma-stage2.local recordings export"),
                "{text}"
            );
        }
        // Ours running, then the node forgot (restarted).
        let forgotten = statuses(vec![running(1), RenderStatus::Idle]);
        let text = export_against(&titled(), vec![], 100, forgotten).failure();
        assert!(text.contains("no render running any more"), "{text}");
        // Stopped by someone else.
        let stopped = RenderStatus::Stopped(progress(RenderPhase::Mastering, 1, 100));
        let stopped = statuses(vec![running(1), stopped]);
        let text = export_against(&titled(), vec![], 100, stopped).failure();
        assert!(text.contains("stopped on the node"), "{text}");
    }

    #[test]
    fn ctrl_c_asks_the_node_to_stop_the_render_and_says_how_to_start_again() {
        // The sleeper lets go at the first sleep: the user pressed Ctrl-C.
        let ran = export_against(&titled(), vec![], 1, statuses(vec![running(10)]));
        assert_eq!(
            ran.requests,
            [start_render(), RecordingsRequest::StopRender]
        );
        let lines = ran.lines();
        let said = lines.last().unwrap();
        assert!(
            said.starts_with("Stopping the render on the node"),
            "{said}"
        );
        assert!(
            said.contains("run mdma --node mdma-stage2.local recordings export 1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9 --format flac --rate 48000 --depth 24 --normalize peak:-1"),
            "{said}"
        );
        // Not a failure: the command ends with the exit code of Ctrl-C.
        assert!(ran.interrupted());
        assert_eq!(INTERRUPTED_EXIT_CODE, 130);
    }

    #[test]
    fn a_file_that_a_newer_export_replaced_is_rendered_again_once() {
        let ran = export_against(
            &titled(),
            vec![refusal("404 Not Found"), file(b"the new file")],
            100,
            statuses(vec![finished()]),
        );
        assert_eq!(std::fs::read(&ran.saved().path).unwrap(), b"the new file");
        assert_eq!(ran.requests, [start_render(), start_render()]);
        assert_eq!(ran.gets.len(), 2);
        assert!(ran
            .lines()
            .iter()
            .any(|line| line.starts_with("The file is gone from the node")));
    }

    #[test]
    fn a_second_404_is_the_end_of_it() {
        let ran = export_against(
            &titled(),
            vec![refusal("404 Not Found"), refusal("404 Not Found")],
            100,
            statuses(vec![finished()]),
        );
        assert_eq!(ran.requests, [start_render(), start_render()]);
        assert_eq!(ran.gets.len(), 2);
        let text = ran.failure();
        assert!(
            text.starts_with("the node does not have the file it just rendered (HTTP 404); run mdma --node mdma-stage2.local recordings export"),
            "{text}"
        );
    }

    #[test]
    fn a_409_keeps_polling_until_the_file_is_there() {
        let ran = export_against(
            &titled(),
            vec![
                refusal("409 Conflict"),
                refusal("409 Conflict"),
                file(b"done"),
            ],
            100,
            // The first answer is the start's; the render that is running then is what the
            // 409 is about.
            statuses(vec![finished(), running(40)]),
        );
        assert_eq!(std::fs::read(&ran.saved().path).unwrap(), b"done");
        assert_eq!(
            ran.requests,
            [
                start_render(),
                RecordingsRequest::GetRenderStatus,
                RecordingsRequest::GetRenderStatus
            ],
            "no new render for a 409"
        );
        assert_eq!(ran.slept, 2);
        assert_eq!(ran.gets.len(), 3);
        let lines = ran.lines();
        let waits = lines
            .iter()
            .filter(|line| line.starts_with("The node is making another export"))
            .count();
        assert_eq!(waits, 1, "said once");
        // How far it is, as the live line.
        assert_eq!(
            lines.iter().filter(|line| *line == "mastering 40%").count(),
            2,
            "{lines:?}"
        );
    }

    #[test]
    fn ctrl_c_ends_the_wait_for_a_409_and_says_how_to_export_again() {
        let ran = export_against(
            &titled(),
            vec![refusal("409 Conflict")],
            1,
            statuses(vec![finished()]),
        );
        // Not stopped: that render is not this command's to stop.
        assert_eq!(
            ran.requests,
            [start_render(), RecordingsRequest::GetRenderStatus]
        );
        assert!(ran.interrupted());
        let lines = ran.lines();
        let said = lines.last().unwrap();
        assert!(
            said.starts_with("Interrupted; the render on the node goes on; to export again, run mdma --node mdma-stage2.local recordings export"),
            "{said}"
        );
    }

    #[test]
    fn a_409_that_becomes_a_404_restarts_the_render_exactly_once() {
        let ran = export_against(
            &titled(),
            vec![
                refusal("409 Conflict"),
                refusal("404 Not Found"),
                file(b"rendered again"),
            ],
            100,
            statuses(vec![finished()]),
        );
        assert_eq!(std::fs::read(&ran.saved().path).unwrap(), b"rendered again");
        assert_eq!(
            ran.requests,
            [
                start_render(),
                RecordingsRequest::GetRenderStatus,
                start_render()
            ]
        );
        assert_eq!(ran.gets.len(), 3);
    }

    #[test]
    fn a_download_that_ends_short_keeps_its_part_and_says_how_to_resume() {
        let mut short = file(b"half");
        short.promised = Some(100);
        let ran = export_against(&titled(), vec![short], 100, statuses(vec![finished()]));
        // (Looked at before `failure` consumes the run and its directory.)
        assert!(ran
            .dir
            .path()
            .join("DJ Roger - Friday night.flac.part")
            .exists());
        assert!(!ran.dir.path().join("DJ Roger - Friday night.flac").exists());
        let text = ran.failure();
        // Whether hyper says the connection closed or the length is counted, the part is kept.
        assert!(text.starts_with("the download failed: "), "{text}");
        assert!(
            text.contains(
                "; the part that came is kept, run mdma --node mdma-stage2.local recordings export"
            ),
            "{text}"
        );
    }

    #[test]
    fn another_refusal_of_the_console_is_the_failure_with_its_status() {
        let ran = export_against(
            &titled(),
            vec![refusal("400 Bad Request")],
            100,
            statuses(vec![finished()]),
        );
        assert_eq!(ran.failure(), "the download failed: HTTP 400 Bad Request");
    }
}
