mod ffmpeg;
mod quality;
mod source;

pub use quality::{
    key_token, output_shape, pcm_output_size, BitDepth, ExportFormat, InvalidMp3Bitrate,
    InvalidPcmBits, InvalidSampleRate, Mp3Bitrate, Mp3Rate, Mp3Settings, PcmBits, PcmQuality,
    RateTarget, SampleRate, Shape, OUTPUT_VERSION,
};
pub use source::{canonical_ext, content_type_for_ext, describe_source, ExportSource};

#[cfg(test)]
mod export_roundtrip_tests;

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use storage_primitives::ByteSize;
use thiserror::Error;

// ── Public types ───────────────────────────────────────────────────────────────

/// Whether an audio format is lossless or lossy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatCategory {
    Lossless,
    Lossy,
}

impl FormatCategory {
    /// Classify a file extension (without leading dot) into a format category.
    /// Returns `None` for unrecognised extensions.
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "flac" | "wav" | "aiff" | "aif" => Some(Self::Lossless),
            // m4a can contain ALAC (lossless) or AAC (lossy), but we cannot
            // distinguish from the extension alone; default to lossy.
            "mp3" | "ogg" | "opus" | "aac" | "m4a" | "wma" => Some(Self::Lossy),
            _ => None,
        }
    }
}

/// Metadata to inject into exported files.
#[derive(Debug, Clone, Default)]
pub struct ExportMetadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub bpm: Option<f64>,
    pub key: Option<String>,
    /// ISO date (`2026-12-03`, or just the year).
    pub date: Option<String>,
    pub genre: Option<String>,
    pub comment: Option<String>,
}

impl ExportMetadata {
    /// The tags an export of a track carries: the one place that says which of a track's tags
    /// the node embeds, and how they are spelled. The node writes them into the file, and
    /// whoever remembers an export (the CDJ stick) keys it on [`Self::key_text`], so a retagged
    /// track is a different file.
    ///
    /// The cover is not among them: `/export` takes it from the source file
    /// ([`Cover::FromSource`]), so the track's content hash fixes it. If an export ever takes a
    /// cover from elsewhere ([`Cover::File`]), the cover's hash must join whatever keys on this.
    pub fn of_tags(
        title: Option<&str>,
        artist: Option<&str>,
        album: Option<&str>,
        bpm: Option<music_primitives::Bpm>,
        key: Option<music_primitives::Key>,
    ) -> Self {
        Self {
            title: title.map(String::from),
            artist: artist.map(String::from),
            album: album.map(String::from),
            bpm: bpm.map(|bpm| f64::from(bpm.as_f32())),
            // Short form (`Abm`, `C`): fits the ID3v2 TKEY frame's three characters.
            key: key.map(|key| key.to_short_flat()),
            ..Self::default()
        }
    }

    /// The metadata as text, for a key: the same metadata gives the same text and another
    /// gives another. Every text is prefixed with its length, so no two field splits meet.
    /// Written by hand, not derived: the text is a promise to whatever stored it.
    pub fn key_text(&self) -> String {
        let text = |value: &Option<String>| match value {
            Some(text) => format!("{}:{text}", text.len()),
            None => "-".to_string(),
        };
        [
            text(&self.title),
            text(&self.artist),
            text(&self.album),
            self.bpm.map_or("-".to_string(), |bpm| bpm.to_string()),
            text(&self.key),
            text(&self.date),
            text(&self.genre),
            text(&self.comment),
        ]
        .join("/")
    }
}

#[cfg(test)]
mod export_metadata_tests {
    use super::*;

    #[test]
    fn the_tags_are_spelled_as_the_export_embeds_them() {
        let bpm = music_primitives::Bpm::from_u32(128).unwrap();
        let key: music_primitives::Key = "Abm".parse().unwrap();
        let tags = ExportMetadata::of_tags(Some("T"), None, Some("A"), Some(bpm), Some(key));
        assert_eq!(tags.title.as_deref(), Some("T"));
        assert_eq!(tags.artist, None);
        assert_eq!(tags.bpm, Some(128.0));
        assert_eq!(tags.key, Some(key.to_short_flat()));
    }

    #[test]
    fn the_key_text_tells_every_field_and_no_split_from_another() {
        let of = |title, artist| ExportMetadata::of_tags(title, artist, None, None, None);
        let texts = [
            of(None, None),
            of(Some("a"), None),
            of(None, Some("a")),
            of(Some("a"), Some("bc")),
            of(Some("ab"), Some("c")),
        ]
        .map(|tags| tags.key_text());
        for (at, text) in texts.iter().enumerate() {
            for other in &texts[at + 1..] {
                assert_ne!(text, other);
            }
        }
        let comment = ExportMetadata {
            comment: Some("x".into()),
            ..ExportMetadata::default()
        };
        assert_ne!(comment.key_text(), ExportMetadata::default().key_text());
    }
}

/// Where the cover image of an export comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cover {
    /// The source's own cover, when it has one and the container can carry it.
    FromSource,
    /// This image file (JPEG or PNG), copied into the file as is.
    File(PathBuf),
    /// No cover.
    None,
}

// ── Error ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Error)]
pub enum TranscoderError {
    #[error("IO error: {0}")]
    Io(std::io::Error),

    #[error("ffmpeg not found on PATH — install ffmpeg to enable audio export")]
    FfmpegNotFound,

    #[error("ffmpeg failed: {0}")]
    FfmpegFailed(String),

    #[error("{0} files cannot carry a cover image")]
    CoverUnsupported(&'static str),

    #[error("a {format} file of {size} does not fit its 32-bit size fields (4 GiB limit)")]
    TooLarge {
        format: &'static str,
        size: ByteSize,
    },

    /// [`TranscodeOptions::cancel`] said so: ffmpeg was stopped and nothing was kept.
    #[error("the transcode was cancelled")]
    Cancelled,
}

/// How a transcode runs, for a caller that does it in the background. The default is the
/// foreground: ffmpeg's own thread count, normal priority, no way to stop it.
#[derive(Clone, Copy, Default)]
pub struct TranscodeOptions<'a> {
    /// ffmpeg's `-threads`, on the output (what the caller's CPU budget allows).
    pub threads: Option<NonZeroUsize>,
    /// Run ffmpeg at the lowest CPU priority (nice 19) and the idle I/O class, so that playback
    /// always comes first.
    pub low_priority: bool,
    /// Asked while ffmpeg runs; when it says `true`, ffmpeg is killed and the transcode ends in
    /// [`TranscoderError::Cancelled`]. The output file is left as ffmpeg had it (a caller that
    /// wants all or nothing writes to a temporary name and renames).
    pub cancel: Option<&'a dyn Fn() -> bool>,
}

// ── Public API ─────────────────────────────────────────────────────────────────

/// What is known about a source file; the transcoder decides from it the output
/// shape ([`output_shape`]: rate and depth), the size pre-flight and the trimming
/// of encoder padding.
///
/// Every field may be unknown: the file is then exported as-is (risk of
/// "illegal format" on CDJs for high-rate sources).
#[derive(Debug, Clone, Default)]
pub struct SourceAudio {
    /// The source's file extension without the dot (`m4a`, `flac`, ...); empty
    /// when unknown.
    pub ext: String,
    /// Sample rate in Hz.
    pub sample_rate: Option<u32>,
    /// Bit depth.
    pub bit_depth: Option<u8>,
    /// Duration as the container states it; zero counts as unknown.
    pub duration: Option<std::time::Duration>,
    /// Channel count.
    pub channels: Option<u16>,
    /// Sample frames, when the container states them (else the size estimate falls
    /// back to the duration).
    pub frames: Option<u64>,
}

/// Transcode `input` audio to `output` in the given `format`, embedding `meta`
/// tags and the `cover`.
///
/// `source` describes the input; [`output_shape`] resolves from it, for the
/// quality the format carries, the output rate (a higher source is resampled with
/// soxr, logged at `info!` level so the user can audit which tracks were
/// resampled) and the PCM depth (reduced depth gets triangular dither), and AAC
/// sources are cut at their container duration, dropping the trailing encoder
/// padding.
///
/// Refuses before running ffmpeg a WAV or AIFF too large for its 32-bit size
/// fields ([`TranscoderError::TooLarge`]) and a cover for WAV
/// ([`TranscoderError::CoverUnsupported`]): see [`preflight`].
///
/// ffmpeg must be available on `$PATH`.
pub fn transcode(
    input: &Path,
    output: &Path,
    format: &ExportFormat,
    meta: &ExportMetadata,
    source: &SourceAudio,
    cover: &Cover,
) -> Result<(), TranscoderError> {
    transcode_with(
        input,
        output,
        format,
        meta,
        source,
        cover,
        &TranscodeOptions::default(),
    )
}

/// The refusals [`transcode`] makes before it runs ffmpeg, for a caller that has hours of work
/// to do first and wants to know now: a cover for a format that cannot carry one
/// ([`TranscoderError::CoverUnsupported`]) and a WAV or AIFF too large for its 32-bit size
/// fields ([`TranscoderError::TooLarge`], counting the cover image, which is read for its size).
pub fn preflight(
    format: &ExportFormat,
    source: &SourceAudio,
    cover: &Cover,
) -> Result<(), TranscoderError> {
    if matches!(cover, Cover::File(_)) && !format.embeds_cover() {
        return Err(TranscoderError::CoverUnsupported(format.extension()));
    }
    let cover_bytes = match cover {
        Cover::File(path) => std::fs::metadata(path).map_err(TranscoderError::Io)?.len(),
        Cover::FromSource | Cover::None => 0,
    };
    quality::check_size(format, source, cover_bytes)
}

/// [`transcode`] run as `options` say: with a thread count, at background priority, and
/// stoppable.
pub fn transcode_with(
    input: &Path,
    output: &Path,
    format: &ExportFormat,
    meta: &ExportMetadata,
    source: &SourceAudio,
    cover: &Cover,
    options: &TranscodeOptions<'_>,
) -> Result<(), TranscoderError> {
    let args = ffmpeg::build_ffmpeg_args(input, output, format, meta, source, cover)?;
    preflight(format, source, cover)?;
    let shape = output_shape(format, source);
    if let (Some(src_hz), true) = (source.sample_rate, shape.resamples(source)) {
        tracing::info!(
            source = %input.display(),
            src_hz,
            target_hz = shape.rate(),
            "resampling to the export rate"
        );
    }
    ffmpeg::run_ffmpeg(&args, options)
}

/// The bit rate in kbps of uncompressed PCM, as rekordbox writes it to the
/// `BitRate` attribute: `sample_rate × bit_depth × channels / 1000`
/// (1411 for 16-bit/44.1 kHz stereo, 2116 for 24-bit).
pub fn pcm_bitrate_kbps(sample_rate: u32, bit_depth: u8, channels: u16) -> u32 {
    (u64::from(sample_rate) * u64::from(bit_depth) * u64::from(channels) / 1000) as u32
}

// ── Tests ──────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    #[rstest]
    #[case(ExportFormat::Aiff(PcmQuality::CDJ))]
    #[case(ExportFormat::Wav(PcmQuality::CDJ))]
    #[case(ExportFormat::Flac(PcmQuality::CDJ))]
    #[case(ExportFormat::Mp3(Mp3Settings::DEFAULT))]
    fn export_format_suffix_has_leading_dot(#[case] fmt: ExportFormat) {
        assert!(
            fmt.suffix().starts_with('.'),
            "suffix() must start with '.' for {:?}",
            fmt
        );
    }

    #[rstest]
    #[case(ExportFormat::Aiff(PcmQuality::CDJ))]
    #[case(ExportFormat::Wav(PcmQuality::CDJ))]
    #[case(ExportFormat::Flac(PcmQuality::CDJ))]
    #[case(ExportFormat::Mp3(Mp3Settings::DEFAULT))]
    fn export_format_extension_matches_suffix_without_dot(#[case] fmt: ExportFormat) {
        assert_eq!(
            fmt.extension(),
            &fmt.suffix()[1..],
            "extension() must equal suffix() without leading dot for {:?}",
            fmt
        );
    }

    #[rstest]
    #[case(44_100, 16, 2, 1411)]
    #[case(48_000, 16, 2, 1536)]
    #[case(44_100, 24, 2, 2116)]
    #[case(48_000, 24, 2, 2304)]
    #[case(44_100, 16, 1, 705)]
    fn pcm_bitrate(#[case] rate: u32, #[case] depth: u8, #[case] ch: u16, #[case] kbps: u32) {
        assert_eq!(pcm_bitrate_kbps(rate, depth, ch), kbps);
    }

    // ── FormatCategory ────────────────────────────────────────────────────────

    #[rstest]
    #[case("flac", Some(FormatCategory::Lossless))]
    #[case("wav", Some(FormatCategory::Lossless))]
    #[case("aiff", Some(FormatCategory::Lossless))]
    #[case("mp3", Some(FormatCategory::Lossy))]
    #[case("ogg", Some(FormatCategory::Lossy))]
    #[case("opus", Some(FormatCategory::Lossy))]
    #[case("txt", None)]
    #[case("FLAC", Some(FormatCategory::Lossless))]
    #[case("MP3", Some(FormatCategory::Lossy))]
    fn format_category_from_extension(#[case] ext: &str, #[case] expected: Option<FormatCategory>) {
        assert_eq!(FormatCategory::from_extension(ext), expected);
    }
}
