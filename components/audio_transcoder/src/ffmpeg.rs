use std::io::Read;
use std::num::NonZeroUsize;
#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

use crate::{
    output_shape, Cover, ExportFormat, ExportMetadata, PcmBits, Shape, SourceAudio,
    TranscodeOptions, TranscoderError,
};

/// soxr precision in bits (28 is "very high quality").
const SOXR_PRECISION: u32 = 28;

/// Where to cut the decode of a source whose decoder emits trailing encoder
/// padding, as a time from the start (so the sample rate, which HE-AAC can
/// report as its core rate, is not involved).
///
/// AAC (`m4a`/`aac`): priming is trimmed on decode but the trailing padding is
/// not (a 1.000 s M4A decodes to 21.7 ms too much). The bound is lofty's
/// container duration, which it rounds to the nearest millisecond; the end is
/// rounded up to a whole millisecond plus one, so real audio is never cut (at
/// most ~1 ms of padding remains). Lossless sources decode to their exact
/// length and need no trim, so they yield `None`, as does MP3 (its duration is
/// only an estimate, not safe to cut at), and a zero or unknown duration (lofty
/// reports zero when it cannot tell, which would cut everything).
pub(crate) fn padded_source_end(source_ext: &str, duration: Option<Duration>) -> Option<Duration> {
    if !matches!(source_ext.to_ascii_lowercase().as_str(), "m4a" | "aac") {
        return None;
    }
    let duration = duration.filter(|d| !d.is_zero())?;
    let millis = duration.as_nanos().div_ceil(1_000_000) as u64;
    Some(Duration::from_millis(millis + 1))
}

/// Build the ffmpeg argument list for a transcode operation.
///
/// The output rate and depth come from [`output_shape`]: a rate that differs from
/// the source's is resampled with soxr, and a 16-bit output from a deeper (or
/// unknown) source is dithered, triangular, in that same `aresample`: the only
/// place the system dithers a depth reduction. For lossy sources the decode is
/// bounded to the source duration ([`padded_source_end`]), before any resample.
///
/// Deliberately not dithered: resampling at the same depth (soxr works in float
/// and the result is written at the source depth, so no bits are dropped by us),
/// and going from 32 bits to 24 (the dropped bits sit below the 24-bit LSB of
/// real recordings, and dithering at the 32-bit scale would do nothing useful).
/// A 24-bit to 16-bit reduction is the case dither exists for.
///
/// Fails with [`TranscoderError::CoverUnsupported`] for a cover file on a format
/// that cannot carry one.
///
/// Extracted into a pure function so the argument construction can be tested
/// without actually running ffmpeg.
pub(crate) fn build_ffmpeg_args(
    input: &Path,
    output: &Path,
    format: &ExportFormat,
    meta: &ExportMetadata,
    source: &SourceAudio,
    cover: &Cover,
) -> Result<Vec<String>, TranscoderError> {
    if matches!(cover, Cover::File(_)) && !format.embeds_cover() {
        return Err(TranscoderError::CoverUnsupported(format.extension()));
    }
    let shape = output_shape(format, source);
    let mut args: Vec<String> = Vec::new();

    // Inputs
    args.push("-i".to_string());
    args.push(input.to_string_lossy().into_owned());
    if let Cover::File(image) = cover {
        args.push("-i".to_string());
        args.push(image.to_string_lossy().into_owned());
    }

    // Codec flags per format
    match (format, shape) {
        (ExportFormat::Aiff(_), Shape::Pcm { bits, .. }) => {
            push_id3v2_flags(&mut args);
            args.push("-c:a".to_string());
            args.push(format!("pcm_s{}be", bits.bits()));
        }
        (ExportFormat::Wav(_), Shape::Pcm { bits, .. }) => {
            args.push("-c:a".to_string());
            args.push(format!("pcm_s{}le", bits.bits()));
        }
        (ExportFormat::Flac(_), Shape::Pcm { bits, .. }) => {
            args.push("-c:a".to_string());
            args.push("flac".to_string());
            // FLAC's encoder takes its width from the sample format: s32 with
            // 24 raw bits is 24-bit FLAC. (A dithered 16-bit gets -sample_fmt s16
            // below, with the dither.)
            if bits == PcmBits::B24 {
                for arg in ["-sample_fmt", "s32", "-bits_per_raw_sample", "24"] {
                    args.push(arg.to_string());
                }
            }
        }
        (ExportFormat::Mp3(settings), Shape::Lossy { .. }) => {
            push_id3v2_flags(&mut args);
            args.push("-c:a".to_string());
            args.push("libmp3lame".to_string());
            args.push("-b:a".to_string());
            args.push(format!("{}k", settings.bitrate.kbps()));
        }
        // `output_shape` gives MP3 a Lossy shape and every other format a Pcm one
        (ExportFormat::Mp3(_), Shape::Pcm { .. })
        | (
            ExportFormat::Aiff(_) | ExportFormat::Wav(_) | ExportFormat::Flac(_),
            Shape::Lossy { .. },
        ) => {
            unreachable!("output_shape pairs MP3 with Lossy and the PCM formats with Pcm")
        }
    }

    // Audio filter chain (one `-af`; the trim runs first).
    let mut filters: Vec<String> = Vec::new();
    if let Some(end) = padded_source_end(&source.ext, source.duration) {
        filters.push(format!("atrim=end={:.6}", end.as_secs_f64()));
    }
    let resample = shape.resamples(source);
    let dither = shape.reduces_to_16(source);
    if resample || dither {
        let mut options: Vec<String> = Vec::new();
        if resample {
            options.push("resampler=soxr".to_string());
            options.push(format!("precision={SOXR_PRECISION}"));
        }
        if dither {
            options.push("osf=s16".to_string());
            options.push("dither_method=triangular".to_string());
        }
        filters.push(format!("aresample={}", options.join(":")));
    }
    if !filters.is_empty() {
        args.push("-af".to_string());
        args.push(filters.join(","));
    }
    if let (true, Some(target_hz)) = (resample, shape.rate()) {
        args.push("-ar".to_string());
        args.push(target_hz.to_string());
    }
    if dither {
        args.push("-sample_fmt".to_string());
        args.push("s16".to_string());
    }

    // Streams: the audio, and the cover per `cover`.
    // (the first audio stream only: `0:a` would map every one of them)
    args.push("-map".to_string());
    args.push("0:a:0".to_string());
    match cover {
        Cover::File(_) => {
            for arg in [
                "-map",
                "1:v",
                "-c:v",
                "copy",
                "-disposition:v",
                "attached_pic",
            ] {
                args.push(arg.to_string());
            }
        }
        // the source's cover, where the container can carry one
        Cover::FromSource if format.embeds_cover() => {
            args.push("-map".to_string());
            args.push("0:v?".to_string());
        }
        Cover::FromSource | Cover::None => {}
    }

    // Always pass through all tags from the source
    args.push("-map_metadata".to_string());
    args.push("0".to_string());

    // Overwrite output without prompting; suppress all output except errors
    args.push("-y".to_string());
    args.push("-loglevel".to_string());
    args.push("error".to_string());

    // Metadata tags
    let mut tag = |key: &str, value: &str| {
        args.push("-metadata".to_string());
        args.push(format!("{key}={value}"));
    };
    if let Some(title) = &meta.title {
        tag("title", title);
    }
    if let Some(artist) = &meta.artist {
        tag("artist", artist);
    }
    if let Some(album) = &meta.album {
        tag("album", album);
    }
    if let Some(date) = &meta.date {
        tag("date", date);
    }
    if let Some(genre) = &meta.genre {
        tag("genre", genre);
    }
    if let Some(comment) = &meta.comment {
        tag("comment", comment);
    }
    match format {
        // ID3v2 has standard frames for BPM (an integer string in v2.3) and key;
        // the generic keys would be written as TXXX user frames. The source's own
        // generic tags, copied by `-map_metadata`, are cleared (an empty value
        // removes a key) so they cannot sit next to ours and disagree.
        ExportFormat::Aiff(_) | ExportFormat::Mp3(_) => {
            if let Some(bpm) = meta.bpm {
                tag("TBPM", &format!("{}", bpm.round()));
                tag("BPM", "");
            }
            if let Some(key) = &meta.key {
                tag("TKEY", key);
                tag("INITIALKEY", "");
                tag("KEY", "");
            }
        }
        ExportFormat::Wav(_) | ExportFormat::Flac(_) => {
            if let Some(bpm) = meta.bpm {
                tag("BPM", &format!("{bpm:.2}"));
            }
            if let Some(key) = &meta.key {
                tag("INITIALKEY", key);
            }
        }
    }

    // Output path
    args.push(output.to_string_lossy().into_owned());

    Ok(args)
}

/// ID3v2.3 tags, for the containers that carry them (AIFF, MP3).
fn push_id3v2_flags(args: &mut Vec<String>) {
    for arg in ["-write_id3v2", "1", "-id3v2_version", "3"] {
        args.push(arg.to_string());
    }
}

/// What a failure to start ffmpeg means: no binary on `$PATH`, or an I/O error.
fn spawn_error(error: std::io::Error) -> TranscoderError {
    if error.kind() == std::io::ErrorKind::NotFound {
        TranscoderError::FfmpegNotFound
    } else {
        TranscoderError::Io(error)
    }
}

/// How often a running ffmpeg is asked whether it is to be cancelled.
const CANCEL_POLL: Duration = Duration::from_millis(100);

/// `args` with ffmpeg's `-threads` put before the output file (the last argument), where it is
/// the encoder's.
fn with_threads(args: &[String], threads: Option<NonZeroUsize>) -> Vec<String> {
    let mut args = args.to_vec();
    if let Some(threads) = threads {
        let at = args.len().saturating_sub(1);
        args.splice(at..at, ["-threads".to_string(), threads.to_string()]);
    }
    args
}

/// Run ffmpeg with the arguments `build_ffmpeg_args` built, as `options` say.
///
/// Captures ffmpeg's stderr; on a non-zero exit code the stderr content is
/// returned as `TranscoderError::FfmpegFailed`.
pub(crate) fn run_ffmpeg(
    args: &[String],
    options: &TranscodeOptions<'_>,
) -> Result<(), TranscoderError> {
    run_program("ffmpeg", &with_threads(args, options.threads), options)
}

/// Run `program` with `args` to its end: the one place a child is started and waited for, with
/// the program a parameter so that a test runs it against stand-ins.
fn run_program(
    program: &str,
    args: &[String],
    options: &TranscodeOptions<'_>,
) -> Result<(), TranscoderError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if options.low_priority {
        background_priority::lower_child(&mut command);
    }
    let mut child = command.spawn().map_err(spawn_error)?;
    // Read beside the wait: a full pipe would stop ffmpeg.
    let stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_end(&mut text);
        }
        text
    });
    let status = wait(&mut child, options.cancel);
    let stderr = reader.join().unwrap_or_default();
    if status?.success() {
        Ok(())
    } else {
        Err(TranscoderError::FfmpegFailed(
            String::from_utf8_lossy(&stderr).into_owned(),
        ))
    }
}

/// Wait for `child` to end; with a `cancel`, ask it between short waits and kill the child if it
/// says so.
///
/// A short wait is a `poll` on the child's pidfd, which wakes the moment the child ends, so a
/// transcode that finishes is not held up by the poll period. The child is still reaped by
/// `try_wait` (a pidfd of a child that has ended and is not yet reaped is still readable), so the
/// kill cannot hit a process id that was reused. Where the kernel has no pidfd, the wait is a
/// plain sleep of the same period.
fn wait(
    child: &mut Child,
    cancel: Option<&dyn Fn() -> bool>,
) -> Result<ExitStatus, TranscoderError> {
    let Some(cancel) = cancel else {
        return child.wait().map_err(TranscoderError::Io);
    };
    let pause = Pause::of(child);
    loop {
        if cancel() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(TranscoderError::Cancelled);
        }
        match child.try_wait().map_err(TranscoderError::Io)? {
            Some(status) => return Ok(status),
            None => pause.wait_up_to(CANCEL_POLL),
        }
    }
}

/// How a short wait between two looks at a child is spent: on Linux a `poll` on the child's
/// pidfd where the kernel gives one, everywhere else a plain sleep.
#[cfg(target_os = "linux")]
struct Pause(Option<PidFd>);

#[cfg(target_os = "linux")]
impl Pause {
    fn of(child: &Child) -> Self {
        Pause(PidFd::of(child))
    }

    fn wait_up_to(&self, timeout: Duration) {
        match &self.0 {
            Some(pidfd) => pidfd.wait_up_to(timeout),
            None => std::thread::sleep(timeout),
        }
    }
}

#[cfg(not(target_os = "linux"))]
struct Pause;

#[cfg(not(target_os = "linux"))]
impl Pause {
    fn of(_child: &Child) -> Self {
        Pause
    }

    fn wait_up_to(&self, timeout: Duration) {
        std::thread::sleep(timeout);
    }
}

/// A file descriptor that becomes readable when a child process ends (Linux 5.3 and later).
#[cfg(target_os = "linux")]
struct PidFd(OwnedFd);

#[cfg(target_os = "linux")]
impl PidFd {
    /// The pidfd of `child`, or `None` where the kernel will not give one.
    fn of(child: &Child) -> Option<Self> {
        // SAFETY: `pidfd_open` takes integers only. On success the descriptor is new and owned
        // by nobody else, so `OwnedFd` may take it.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, libc::c_long::from(child.id()), 0) };
        (fd >= 0).then(|| PidFd(unsafe { OwnedFd::from_raw_fd(fd as RawFd) }))
    }

    /// Return when the child has ended or `timeout` has passed, whichever is first (a signal
    /// that interrupts the wait just ends it early: the caller looks again).
    fn wait_up_to(&self, timeout: Duration) {
        let mut poll = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let millis = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
        // SAFETY: `poll` is given one valid `pollfd` and its count.
        unsafe { libc::poll(&mut poll, 1, millis) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BitDepth, Mp3Bitrate, Mp3Rate, Mp3Settings, PcmQuality, RateTarget, SampleRate};
    use pretty_assertions::assert_eq;
    use rstest::rstest;
    use std::path::PathBuf;

    const AIFF: ExportFormat = ExportFormat::Aiff(PcmQuality::CDJ);
    const WAV: ExportFormat = ExportFormat::Wav(PcmQuality::CDJ);
    const FLAC: ExportFormat = ExportFormat::Flac(PcmQuality::CDJ);

    fn mp3(bitrate: Mp3Bitrate) -> ExportFormat {
        ExportFormat::Mp3(Mp3Settings {
            bitrate,
            rate: Mp3Rate::Auto,
        })
    }

    fn source() -> PathBuf {
        PathBuf::from("/input/track.flac")
    }

    fn output_for(format: &ExportFormat) -> PathBuf {
        PathBuf::from(format!("/output/track{}", format.suffix()))
    }

    fn full_meta() -> ExportMetadata {
        ExportMetadata {
            title: Some("Test Track".to_string()),
            artist: Some("Test Artist".to_string()),
            album: Some("Test Album".to_string()),
            bpm: Some(128.0),
            key: Some("Am".to_string()),
            ..ExportMetadata::default()
        }
    }

    fn empty_meta() -> ExportMetadata {
        ExportMetadata::default()
    }

    /// A FLAC source of unknown format.
    fn unknown() -> SourceAudio {
        SourceAudio::default()
    }

    fn rate(hz: u32) -> SourceAudio {
        SourceAudio {
            sample_rate: Some(hz),
            ..SourceAudio::default()
        }
    }

    fn depth(bits: Option<u8>) -> SourceAudio {
        SourceAudio {
            bit_depth: bits,
            ..SourceAudio::default()
        }
    }

    fn rate_depth(hz: u32, bits: u8) -> SourceAudio {
        SourceAudio {
            sample_rate: Some(hz),
            bit_depth: Some(bits),
            ..SourceAudio::default()
        }
    }

    fn aac(secs: f64, hz: u32) -> SourceAudio {
        SourceAudio {
            ext: "m4a".to_string(),
            sample_rate: Some(hz),
            duration: Some(Duration::from_secs_f64(secs)),
            ..SourceAudio::default()
        }
    }

    fn build_with(
        format: &ExportFormat,
        meta: &ExportMetadata,
        src: &SourceAudio,
        cover: &Cover,
    ) -> Vec<String> {
        build_ffmpeg_args(&source(), &output_for(format), format, meta, src, cover).unwrap()
    }

    fn build(format: &ExportFormat, meta: &ExportMetadata, src: &SourceAudio) -> Vec<String> {
        build_with(format, meta, src, &Cover::FromSource)
    }

    fn has_tag(args: &[String], tag: &str) -> bool {
        args.windows(2).any(|w| w[0] == "-metadata" && w[1] == tag)
    }

    fn has(args: &[String], flag: &str) -> bool {
        args.iter().any(|a| a == flag)
    }

    fn value_after<'a>(args: &'a [String], flag: &str) -> Option<&'a String> {
        args.iter().position(|a| a == flag).map(|p| &args[p + 1])
    }

    /// Every value following `flag`, in order (for repeated flags such as `-map`).
    fn values_after<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
        args.windows(2)
            .filter(|w| w[0] == flag)
            .map(|w| w[1].as_str())
            .collect()
    }

    // ── AIFF tests ────────────────────────────────────────────────────────────

    #[test]
    fn aiff_args_start_with_input() {
        let args = build(&AIFF, &empty_meta(), &unknown());
        assert_eq!(args[0], "-i");
        assert_eq!(args[1], "/input/track.flac");
    }

    #[test]
    fn aiff_args_include_write_id3v2() {
        let args = build(&AIFF, &empty_meta(), &unknown());
        assert_eq!(value_after(&args, "-write_id3v2").unwrap(), "1");
    }

    #[test]
    fn aiff_args_include_id3v2_version_3() {
        let args = build(&AIFF, &empty_meta(), &unknown());
        assert_eq!(value_after(&args, "-id3v2_version").unwrap(), "3");
    }

    fn codec_of(format: &ExportFormat, bit_depth: Option<u8>) -> String {
        let args = build(format, &empty_meta(), &depth(bit_depth));
        value_after(&args, "-c:a")
            .expect("-c:a must be present")
            .clone()
    }

    #[rstest]
    #[case(None, "pcm_s24be")]
    #[case(Some(24), "pcm_s24be")]
    #[case(Some(32), "pcm_s24be")]
    #[case(Some(16), "pcm_s16be")]
    #[case(Some(8), "pcm_s16be")]
    fn aiff_args_codec_follows_source_bit_depth(#[case] depth: Option<u8>, #[case] expected: &str) {
        assert_eq!(codec_of(&AIFF, depth), expected);
    }

    #[rstest]
    #[case(None, "pcm_s24le")]
    #[case(Some(24), "pcm_s24le")]
    #[case(Some(16), "pcm_s16le")]
    fn wav_args_codec_follows_source_bit_depth(#[case] depth: Option<u8>, #[case] expected: &str) {
        assert_eq!(codec_of(&WAV, depth), expected);
    }

    #[test]
    fn flac_codec_ignores_source_bit_depth() {
        assert_eq!(codec_of(&FLAC, Some(16)), "flac");
    }

    #[rstest]
    #[case(None, true)]
    #[case(Some(24), true)]
    #[case(Some(32), true)]
    #[case(Some(16), false)]
    fn flac_24_bit_sets_the_sample_format_and_raw_bits(
        #[case] bits: Option<u8>,
        #[case] is_24: bool,
    ) {
        let args = build(&FLAC, &empty_meta(), &depth(bits));
        assert_eq!(
            value_after(&args, "-sample_fmt").map(String::as_str),
            is_24.then_some("s32")
        );
        assert_eq!(
            value_after(&args, "-bits_per_raw_sample").map(String::as_str),
            is_24.then_some("24")
        );
    }

    #[test]
    fn the_codec_follows_the_requested_max_depth() {
        let max16 = PcmQuality {
            rate: RateTarget::Keep,
            depth: BitDepth::Max(PcmBits::B16),
        };
        let args = build(
            &ExportFormat::Wav(max16),
            &empty_meta(),
            &rate_depth(44_100, 24),
        );
        assert_eq!(value_after(&args, "-c:a").unwrap(), "pcm_s16le");
    }

    #[rstest]
    #[case(WAV)]
    #[case(FLAC)]
    fn only_aiff_and_mp3_get_id3v2_flags(#[case] format: ExportFormat) {
        let args = build(&format, &empty_meta(), &unknown());
        assert!(!has(&args, "-write_id3v2"));
        assert!(!has(&args, "-id3v2_version"));
    }

    // ── common flags ──────────────────────────────────────────────────────────

    #[rstest]
    #[case(AIFF)]
    #[case(WAV)]
    #[case(FLAC)]
    #[case(ExportFormat::Mp3(Mp3Settings::DEFAULT))]
    fn all_formats_include_common_flags(#[case] format: ExportFormat) {
        let args = build(&format, &empty_meta(), &unknown());
        assert_eq!(value_after(&args, "-map_metadata").unwrap(), "0");
        assert_eq!(value_after(&args, "-loglevel").unwrap(), "error");
        assert!(has(&args, "-y"));
        assert_eq!(
            args.last().expect("args must not be empty"),
            output_for(&format).to_str().unwrap(),
            "last arg must be output path for {:?}",
            format
        );
    }

    // ── metadata injection ────────────────────────────────────────────────────

    #[test]
    fn full_metadata_produces_text_tags() {
        let args = build(&AIFF, &full_meta(), &unknown());
        assert!(has_tag(&args, "title=Test Track"));
        assert!(has_tag(&args, "artist=Test Artist"));
        assert!(has_tag(&args, "album=Test Album"));
    }

    #[test]
    fn date_genre_and_comment_are_tagged_for_every_format() {
        let meta = ExportMetadata {
            date: Some("2026-12-03".to_string()),
            genre: Some("Techno".to_string()),
            comment: Some("Live at home".to_string()),
            ..ExportMetadata::default()
        };
        for format in [AIFF, WAV, FLAC, ExportFormat::Mp3(Mp3Settings::DEFAULT)] {
            let args = build(&format, &meta, &unknown());
            assert!(has_tag(&args, "date=2026-12-03"), "{format:?}");
            assert!(has_tag(&args, "genre=Techno"), "{format:?}");
            assert!(has_tag(&args, "comment=Live at home"), "{format:?}");
        }
    }

    #[rstest]
    #[case(AIFF)]
    #[case(ExportFormat::Mp3(Mp3Settings::DEFAULT))]
    fn id3_formats_bpm_and_key_are_the_standard_id3v2_frames(#[case] format: ExportFormat) {
        let args = build(&format, &full_meta(), &unknown());
        assert!(has_tag(&args, "TBPM=128"), "TBPM is an integer string");
        assert!(has_tag(&args, "TKEY=Am"));
    }

    #[test]
    fn aiff_clears_the_generic_bpm_and_key_tags_copied_from_the_source() {
        let args = build(&AIFF, &full_meta(), &unknown());
        for cleared in ["BPM=", "INITIALKEY=", "KEY="] {
            assert!(has_tag(&args, cleared), "{cleared} must be cleared");
        }
        assert!(!args.iter().any(|a| a.starts_with("BPM=") && a != "BPM="));
    }

    #[test]
    fn aiff_leaves_the_generic_tags_alone_when_it_sets_neither() {
        let args = build(&AIFF, &empty_meta(), &unknown());
        assert!(!has(&args, "-metadata"));
    }

    #[test]
    fn aiff_bpm_is_rounded_to_an_integer() {
        let meta = ExportMetadata {
            bpm: Some(140.5),
            ..ExportMetadata::default()
        };
        let args = build(&AIFF, &meta, &unknown());
        assert!(has_tag(&args, "TBPM=141"));
    }

    #[rstest]
    #[case(WAV)]
    #[case(FLAC)]
    fn wav_and_flac_keep_the_generic_bpm_and_key_tags(#[case] format: ExportFormat) {
        let meta = ExportMetadata {
            bpm: Some(140.5),
            key: Some("Am".to_string()),
            ..ExportMetadata::default()
        };
        let args = build(&format, &meta, &unknown());
        assert!(has_tag(&args, "BPM=140.50"));
        assert!(has_tag(&args, "INITIALKEY=Am"));
        assert!(!args.iter().any(|a| a.starts_with("TBPM=")));
    }

    #[test]
    fn empty_metadata_produces_no_metadata_args() {
        let args = build(&AIFF, &empty_meta(), &unknown());
        assert_eq!(args.iter().filter(|a| *a == "-metadata").count(), 0);
    }

    #[test]
    fn partial_metadata_only_includes_present_fields() {
        let meta = ExportMetadata {
            title: Some("Only Title".to_string()),
            ..ExportMetadata::default()
        };
        let args = build(&AIFF, &meta, &unknown());
        assert!(has_tag(&args, "title=Only Title"));
        assert_eq!(args.iter().filter(|a| *a == "-metadata").count(), 1);
    }

    #[test]
    fn a_missing_binary_is_ffmpeg_not_found() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file not found");
        assert!(matches!(
            spawn_error(io_err),
            TranscoderError::FfmpegNotFound
        ));
    }

    #[test]
    fn other_spawn_failures_are_io_errors() {
        let io_err = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied");
        assert!(matches!(spawn_error(io_err), TranscoderError::Io(_)));
    }

    // ── sample-rate limit, CDJ parity ─────────────────────────────────────────

    #[rstest]
    #[case(AIFF, 96_000, "48000")]
    #[case(WAV, 96_000, "48000")]
    // today's halving loop gave 44100 here; the Limit(48k) rule gives 48000
    #[case(AIFF, 88_200, "48000")]
    #[case(AIFF, 192_000, "48000")]
    fn high_rate_sources_are_downsampled_with_soxr(
        #[case] format: ExportFormat,
        #[case] hz: u32,
        #[case] target: &str,
    ) {
        let args = build(&format, &empty_meta(), &rate(hz));
        assert_eq!(value_after(&args, "-ar").unwrap(), target);
        let filter = value_after(&args, "-af").unwrap();
        assert!(filter.contains("resampler=soxr:precision=28"), "{filter}");
    }

    #[rstest]
    #[case(Some(48_000))]
    #[case(Some(44_100))]
    #[case(None)]
    fn cdj_safe_or_unknown_rates_produce_no_resample(#[case] hz: Option<u32>) {
        let src = SourceAudio {
            sample_rate: hz,
            ..SourceAudio::default()
        };
        let args = build(&AIFF, &empty_meta(), &src);
        assert!(!has(&args, "-ar"));
        assert!(!has(&args, "-af"));
    }

    #[test]
    fn the_cdj_limit_now_applies_to_flac_too() {
        // before the quality types a FLAC was never resampled; the callers that
        // use FLAC ask for MASTER or SHARE explicitly
        let args = build(&FLAC, &empty_meta(), &rate(96_000));
        assert_eq!(value_after(&args, "-ar").unwrap(), "48000");
    }

    #[test]
    fn master_never_resamples() {
        let format = ExportFormat::Flac(PcmQuality::MASTER);
        let args = build(&format, &empty_meta(), &rate_depth(96_000, 24));
        assert!(!has(&args, "-ar"));
        assert!(!has(&args, "-af"));
    }

    #[test]
    fn a_limit_above_the_source_does_not_upsample() {
        let quality = PcmQuality {
            rate: RateTarget::Limit(SampleRate::HZ_96000),
            depth: BitDepth::Keep,
        };
        let args = build(
            &ExportFormat::Wav(quality),
            &empty_meta(),
            &rate_depth(44_100, 16),
        );
        assert!(!has(&args, "-ar"));
        assert!(!has(&args, "-af"));
    }

    // ── dither: only when the depth is reduced to 16 ──────────────────────────

    fn max16_format() -> ExportFormat {
        ExportFormat::Wav(PcmQuality {
            rate: RateTarget::Keep,
            depth: BitDepth::Max(PcmBits::B16),
        })
    }

    #[test]
    fn reducing_24_to_16_dithers_triangular_to_s16() {
        let args = build(&max16_format(), &empty_meta(), &rate_depth(44_100, 24));
        let filter = value_after(&args, "-af").unwrap();
        assert_eq!(filter, "aresample=osf=s16:dither_method=triangular");
        assert_eq!(value_after(&args, "-sample_fmt").unwrap(), "s16");
        assert!(!has(&args, "-ar"), "the rate is unchanged");
    }

    #[test]
    fn resample_and_dither_share_one_aresample() {
        let args = build(&max16_format(), &empty_meta(), &rate_depth(96_000, 24));
        // Keep rate: no resample here; with a limit both are in one filter
        assert!(!has(&args, "-ar"));
        let format = ExportFormat::Wav(PcmQuality {
            rate: RateTarget::Limit(SampleRate::HZ_48000),
            depth: BitDepth::Max(PcmBits::B16),
        });
        let args = build(&format, &empty_meta(), &rate_depth(96_000, 24));
        assert_eq!(
            value_after(&args, "-af").unwrap(),
            "aresample=resampler=soxr:precision=28:osf=s16:dither_method=triangular"
        );
        assert_eq!(value_after(&args, "-ar").unwrap(), "48000");
        assert_eq!(value_after(&args, "-sample_fmt").unwrap(), "s16");
    }

    #[rstest]
    #[case::same_16_bit(rate_depth(44_100, 16))]
    #[case::lower_than_16(rate_depth(44_100, 12))]
    fn no_dither_when_the_output_is_not_a_reduction(#[case] src: SourceAudio) {
        let args = build(&max16_format(), &empty_meta(), &src);
        assert!(!has(&args, "-sample_fmt"));
        assert!(!args.iter().any(|a| a.contains("dither")));
    }

    #[test]
    fn no_dither_without_depth_reduction_even_when_resampling() {
        let args = build(&AIFF, &empty_meta(), &rate_depth(96_000, 24));
        assert!(!has(&args, "-sample_fmt"));
        assert!(!args.iter().any(|a| a.contains("dither")));
    }

    #[test]
    fn keeping_24_bit_from_a_deeper_source_adds_no_dither() {
        let args = build(&AIFF, &empty_meta(), &rate_depth(44_100, 32));
        assert!(!has(&args, "-sample_fmt"));
        assert!(!has(&args, "-af"));
    }

    // ── MP3 ───────────────────────────────────────────────────────────────────

    #[rstest]
    #[case(Mp3Bitrate::K128, "128k")]
    #[case(Mp3Bitrate::K192, "192k")]
    #[case(Mp3Bitrate::K256, "256k")]
    #[case(Mp3Bitrate::K320, "320k")]
    fn mp3_is_cbr_libmp3lame_with_id3v23(#[case] bitrate: Mp3Bitrate, #[case] expected: &str) {
        let args = build(&mp3(bitrate), &empty_meta(), &rate_depth(44_100, 16));
        assert_eq!(value_after(&args, "-b:a").unwrap(), expected);
        assert_eq!(value_after(&args, "-c:a").unwrap(), "libmp3lame");
        assert_eq!(value_after(&args, "-write_id3v2").unwrap(), "1");
        assert_eq!(value_after(&args, "-id3v2_version").unwrap(), "3");
        assert!(!args.iter().any(|a| a.starts_with("pcm_")));
    }

    #[test]
    fn mp3_from_96k_resamples_to_48k_and_from_44k_does_not() {
        let high = build(
            &mp3(Mp3Bitrate::K320),
            &empty_meta(),
            &rate_depth(96_000, 24),
        );
        assert_eq!(value_after(&high, "-ar").unwrap(), "48000");
        let cd = build(
            &mp3(Mp3Bitrate::K320),
            &empty_meta(),
            &rate_depth(44_100, 16),
        );
        assert!(!has(&cd, "-ar"));
        assert!(!has(&cd, "-af"));
    }

    #[test]
    fn mp3_never_dithers_in_pcm_terms() {
        // the encoder takes the decoder's samples; no PCM depth is reduced here
        let args = build(
            &mp3(Mp3Bitrate::K320),
            &empty_meta(),
            &rate_depth(44_100, 24),
        );
        assert!(!has(&args, "-sample_fmt"));
        assert!(!args.iter().any(|a| a.contains("dither")));
    }

    // ── cover ─────────────────────────────────────────────────────────────────

    fn with_cover(format: &ExportFormat, cover: &Cover) -> Vec<String> {
        build_with(format, &empty_meta(), &unknown(), cover)
    }

    #[rstest]
    #[case(AIFF)]
    #[case(FLAC)]
    #[case(ExportFormat::Mp3(Mp3Settings::DEFAULT))]
    fn a_cover_file_is_a_second_input_copied_as_the_attached_picture(#[case] format: ExportFormat) {
        let args = with_cover(&format, &Cover::File(PathBuf::from("/in/cover.jpg")));
        assert_eq!(
            values_after(&args, "-i"),
            ["/input/track.flac", "/in/cover.jpg"]
        );
        assert_eq!(values_after(&args, "-map"), ["0:a:0", "1:v"]);
        assert_eq!(value_after(&args, "-c:v").unwrap(), "copy");
        assert_eq!(
            value_after(&args, "-disposition:v").unwrap(),
            "attached_pic"
        );
    }

    #[rstest]
    #[case(AIFF)]
    #[case(WAV)]
    #[case(FLAC)]
    #[case(ExportFormat::Mp3(Mp3Settings::DEFAULT))]
    fn no_cover_maps_only_the_audio(#[case] format: ExportFormat) {
        let args = with_cover(&format, &Cover::None);
        assert_eq!(values_after(&args, "-map"), ["0:a:0"]);
        assert!(!has(&args, "-c:v"));
        assert!(!has(&args, "-disposition:v"));
        assert_eq!(values_after(&args, "-i").len(), 1);
    }

    #[rstest]
    #[case(AIFF)]
    #[case(FLAC)]
    #[case(ExportFormat::Mp3(Mp3Settings::DEFAULT))]
    fn the_source_cover_is_an_optional_video_map(#[case] format: ExportFormat) {
        let args = with_cover(&format, &Cover::FromSource);
        assert_eq!(values_after(&args, "-map"), ["0:a:0", "0:v?"]);
        assert!(!has(&args, "-disposition:v"));
    }

    #[test]
    fn a_wav_takes_no_cover_from_the_source() {
        let args = with_cover(&WAV, &Cover::FromSource);
        assert_eq!(values_after(&args, "-map"), ["0:a:0"]);
    }

    #[test]
    fn a_cover_file_on_wav_is_refused_not_dropped() {
        let result = build_ffmpeg_args(
            &source(),
            &output_for(&WAV),
            &WAV,
            &empty_meta(),
            &unknown(),
            &Cover::File(PathBuf::from("/in/cover.png")),
        );
        assert!(matches!(
            result,
            Err(TranscoderError::CoverUnsupported("wav"))
        ));
    }

    // ── trimming encoder padding of lossy sources ─────────────────────────────

    #[test]
    fn aac_source_is_trimmed_by_time() {
        let args = build(&AIFF, &empty_meta(), &aac(1.0, 44_100));
        // A lossy source is written at 16 bits, dithered (ADR-045).
        assert_eq!(
            value_after(&args, "-af").unwrap(),
            "atrim=end=1.001000,aresample=osf=s16:dither_method=triangular"
        );
        assert!(!has(&args, "-ar"), "no resample at 44.1 kHz");
    }

    #[test]
    fn trim_does_not_depend_on_the_reported_sample_rate() {
        // HE-AAC may report its core rate (22.05 kHz) while decoding at 44.1 kHz.
        let core = build(&AIFF, &empty_meta(), &aac(2.0, 22_050));
        let full = build(&AIFF, &empty_meta(), &aac(2.0, 44_100));
        assert_eq!(value_after(&core, "-af"), value_after(&full, "-af"));
    }

    #[test]
    fn trim_comes_before_the_resample_in_one_filter_chain() {
        let args = build(&AIFF, &empty_meta(), &aac(1.0, 96_000));
        assert_eq!(args.iter().filter(|a| *a == "-af").count(), 1);
        assert_eq!(
            value_after(&args, "-af").unwrap(),
            "atrim=end=1.001000,aresample=resampler=soxr:precision=28:osf=s16:dither_method=triangular"
        );
        assert_eq!(value_after(&args, "-ar").unwrap(), "48000");
    }

    #[test]
    fn zero_duration_is_unknown_and_not_trimmed() {
        let src = SourceAudio {
            ext: "m4a".to_string(),
            duration: Some(Duration::ZERO),
            ..SourceAudio::default()
        };
        let args = build(&AIFF, &empty_meta(), &src);
        // Only the 16-bit dither of a lossy source, no trim.
        assert_eq!(
            value_after(&args, "-af").unwrap(),
            "aresample=osf=s16:dither_method=triangular"
        );
    }

    #[rstest]
    #[case("m4a", Some(1.0), Some(1_001))]
    #[case("M4A", Some(0.5), Some(501))]
    #[case("aac", Some(2.0), Some(2_001))]
    #[case("flac", Some(1.0), None)]
    #[case("aiff", Some(1.0), None)]
    #[case("wav", Some(1.0), None)]
    #[case("mp3", Some(1.0), None)]
    #[case("m4a", Some(0.0), None)]
    #[case("m4a", None, None)]
    fn padded_source_end_rule(
        #[case] ext: &str,
        #[case] secs: Option<f64>,
        #[case] expected_ms: Option<u64>,
    ) {
        let duration = secs.map(Duration::from_secs_f64);
        assert_eq!(
            padded_source_end(ext, duration),
            expected_ms.map(Duration::from_millis)
        );
    }

    #[test]
    fn padded_source_end_rounds_up_to_the_next_millisecond() {
        let end = padded_source_end("m4a", Some(Duration::from_micros(1_000_400)));
        assert_eq!(end, Some(Duration::from_millis(1_002)));
    }

    // ── running the child: threads, priority, cancel ─────────────────────────

    fn strings(words: &[&str]) -> Vec<String> {
        words.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn threads_go_before_the_output_file_and_only_when_given() {
        let args = strings(&["-i", "in.flac", "-y", "out.flac"]);
        assert_eq!(
            with_threads(&args, NonZeroUsize::new(3)),
            strings(&["-i", "in.flac", "-y", "-threads", "3", "out.flac"])
        );
        assert_eq!(with_threads(&args, None), args);
    }

    #[test]
    fn a_built_command_line_keeps_its_output_last_after_the_threads() {
        let args = build_with(&FLAC, &empty_meta(), &unknown(), &Cover::None);
        let threaded = with_threads(&args, NonZeroUsize::new(2));
        assert_eq!(threaded.last(), args.last());
        assert_eq!(value_after(&threaded, "-threads").unwrap(), "2");
    }

    #[test]
    fn the_low_priority_option_has_run_program_start_the_child_at_nice_19() {
        // The shell succeeds only if it was started at nice 19. (The other half, that a child
        // that is not lowered is not, depends on how the test process is started, and is not
        // asked; the priority itself is the background_priority component's test.)
        let options = TranscodeOptions {
            low_priority: true,
            ..TranscodeOptions::default()
        };
        let probe = sh("test \"$(nice)\" = 19");
        assert!(run_program("sh", &probe, &options).is_ok());
    }

    fn sh(script: &str) -> Vec<String> {
        strings(&["-c", script])
    }

    #[test]
    fn a_program_that_succeeds_is_ok_and_one_that_fails_gives_its_stderr() {
        let options = TranscodeOptions::default();
        assert!(run_program("sh", &sh("exit 0"), &options).is_ok());
        let error = run_program("sh", &sh("echo boom >&2; exit 3"), &options).unwrap_err();
        assert!(
            matches!(&error, TranscoderError::FfmpegFailed(text) if text.trim() == "boom"),
            "{error}"
        );
    }

    #[test]
    fn a_program_that_is_not_there_is_ffmpeg_not_found() {
        let error =
            run_program("/nonexistent/ffmpeg", &[], &TranscodeOptions::default()).unwrap_err();
        assert!(matches!(error, TranscoderError::FfmpegNotFound), "{error}");
    }

    #[test]
    fn a_cancel_kills_a_program_that_would_never_end() {
        // A loop that only a kill ends: the cancel is asked first, before anything is waited for.
        let cancel = || true;
        let options = TranscodeOptions {
            cancel: Some(&cancel),
            ..TranscodeOptions::default()
        };
        let error = run_program("sh", &sh("while :; do :; done"), &options).unwrap_err();
        assert!(matches!(error, TranscoderError::Cancelled), "{error}");
    }

    #[test]
    fn a_cancel_that_never_says_so_lets_the_program_finish() {
        let cancel = || false;
        let options = TranscodeOptions {
            cancel: Some(&cancel),
            ..TranscodeOptions::default()
        };
        assert!(run_program("sh", &sh("exit 0"), &options).is_ok());
        let error = run_program("sh", &sh("exit 1"), &options).unwrap_err();
        assert!(matches!(error, TranscoderError::FfmpegFailed(_)), "{error}");
    }

    #[test]
    fn a_program_that_writes_much_to_stderr_does_not_stall() {
        // More than a pipe holds (64 KiB), written before the program ends.
        let options = TranscodeOptions::default();
        let error = run_program(
            "sh",
            &sh("head -c 300000 /dev/zero | tr '\\0' 'x' >&2; exit 1"),
            &options,
        )
        .unwrap_err();
        assert!(
            matches!(&error, TranscoderError::FfmpegFailed(text) if text.len() == 300_000),
            "{error}"
        );
    }
}
