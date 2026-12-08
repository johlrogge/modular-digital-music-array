//! The quality of an export (rate, depth, MP3 settings) and the one resolver,
//! [`output_shape`], that turns a requested [`ExportFormat`] and what is known of
//! the source into the rate and depth the output gets. The ffmpeg arguments, the
//! size pre-flight, the "serve unchanged" test and the cache key all read that
//! shape, so they cannot disagree.

use serde::{Deserialize, Serialize};
use storage_primitives::ByteSize;
use thiserror::Error;

use crate::{canonical_ext, SourceAudio};

// The formats go over the wire (a render request) and are read back by other versions of the
// software, so their serde form is explicit and pinned by a test: lower-case names for the
// variants, and a plain number for a rate, a depth and a bit rate (checked when read).

// ── Rate ───────────────────────────────────────────────────────────────────────

/// A sample rate an export can target: 44.1, 48, 88.2 or 96 kHz. A number on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct SampleRate(u32);

/// A rate that is not one of the supported export rates.
#[derive(Debug, Error, PartialEq, Eq)]
#[error("unsupported sample rate {0} Hz (use 44100, 48000, 88200 or 96000)")]
pub struct InvalidSampleRate(pub u32);

impl SampleRate {
    pub const HZ_44100: Self = Self(44_100);
    pub const HZ_48000: Self = Self(48_000);
    pub const HZ_88200: Self = Self(88_200);
    pub const HZ_96000: Self = Self(96_000);

    pub fn new(hz: u32) -> Result<Self, InvalidSampleRate> {
        match hz {
            44_100 | 48_000 | 88_200 | 96_000 => Ok(Self(hz)),
            other => Err(InvalidSampleRate(other)),
        }
    }

    pub const fn hz(self) -> u32 {
        self.0
    }
}

impl TryFrom<u32> for SampleRate {
    type Error = InvalidSampleRate;

    fn try_from(hz: u32) -> Result<Self, InvalidSampleRate> {
        Self::new(hz)
    }
}

impl From<SampleRate> for u32 {
    fn from(rate: SampleRate) -> u32 {
        rate.0
    }
}

/// What rate an export aims for. Never upsamples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateTarget {
    /// The source's rate.
    Keep,
    /// At most this rate: a source at or below it is kept, a higher one becomes
    /// exactly this rate.
    Limit(SampleRate),
}

impl RateTarget {
    /// The output rate for a source of `source_hz`; unknown stays unknown (nothing
    /// is resampled when the source rate is not known).
    fn resolve(self, source_hz: Option<u32>) -> Option<u32> {
        match self {
            Self::Keep => source_hz,
            Self::Limit(limit) => source_hz.map(|hz| hz.min(limit.hz())),
        }
    }
}

// ── Depth ──────────────────────────────────────────────────────────────────────

/// The PCM widths an export writes. A number on the wire: 16 or 24.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub enum PcmBits {
    B16,
    B24,
}

/// A depth that is not one an export writes.
#[derive(Debug, Error, PartialEq, Eq)]
#[error("unsupported bit depth {0} (use 16 or 24)")]
pub struct InvalidPcmBits(pub u8);

impl TryFrom<u8> for PcmBits {
    type Error = InvalidPcmBits;

    fn try_from(bits: u8) -> Result<Self, InvalidPcmBits> {
        match bits {
            16 => Ok(Self::B16),
            24 => Ok(Self::B24),
            other => Err(InvalidPcmBits(other)),
        }
    }
}

impl From<PcmBits> for u8 {
    fn from(bits: PcmBits) -> u8 {
        bits.bits()
    }
}

impl PcmBits {
    pub const fn bits(self) -> u8 {
        match self {
            Self::B16 => 16,
            Self::B24 => 24,
        }
    }

    /// The width an export keeps of a source: sources of 16 bits or less stay
    /// 16-bit (no point inflating CD-quality files); anything deeper, or of
    /// unknown depth, is 24-bit.
    fn keeping(source_bits: Option<u8>) -> Self {
        match source_bits {
            Some(depth) if (1..=16).contains(&depth) => Self::B16,
            _ => Self::B24,
        }
    }
}

/// What PCM width an export aims for. Never widens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BitDepth {
    /// 16 bits for sources of 16 bits or less, otherwise 24.
    Keep,
    /// The kept depth, but at most this.
    Max(PcmBits),
}

impl BitDepth {
    fn resolve(self, source_bits: Option<u8>) -> PcmBits {
        let kept = PcmBits::keeping(source_bits);
        match self {
            Self::Keep => kept,
            Self::Max(max) => kept.min(max),
        }
    }
}

/// Rate and depth of a PCM export (FLAC, WAV, AIFF).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PcmQuality {
    pub rate: RateTarget,
    pub depth: BitDepth,
}

impl PcmQuality {
    /// CDJ-safe (at most 48 kHz): track export and rekordbox.
    pub const CDJ: Self = Self {
        rate: RateTarget::Limit(SampleRate::HZ_48000),
        depth: BitDepth::Keep,
    };
    /// For sharing (SoundCloud): at most 48 kHz and 24 bits. The recording export
    /// default.
    pub const SHARE: Self = Self {
        rate: RateTarget::Limit(SampleRate::HZ_48000),
        depth: BitDepth::Max(PcmBits::B24),
    };
    /// Rate and depth as the source has them.
    pub const MASTER: Self = Self {
        rate: RateTarget::Keep,
        depth: BitDepth::Keep,
    };
}

// ── MP3 ────────────────────────────────────────────────────────────────────────

/// Constant bit rates of the MP3 export (libmp3lame CBR). The kbps, as a number, on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub enum Mp3Bitrate {
    K128,
    K192,
    K256,
    K320,
}

/// A bit rate that is not one the MP3 export offers.
#[derive(Debug, Error, PartialEq, Eq)]
#[error("unsupported MP3 bit rate {0} kbps (use 128, 192, 256 or 320)")]
pub struct InvalidMp3Bitrate(pub u32);

impl TryFrom<u32> for Mp3Bitrate {
    type Error = InvalidMp3Bitrate;

    fn try_from(kbps: u32) -> Result<Self, InvalidMp3Bitrate> {
        match kbps {
            128 => Ok(Self::K128),
            192 => Ok(Self::K192),
            256 => Ok(Self::K256),
            320 => Ok(Self::K320),
            other => Err(InvalidMp3Bitrate(other)),
        }
    }
}

impl From<Mp3Bitrate> for u32 {
    fn from(bitrate: Mp3Bitrate) -> u32 {
        bitrate.kbps()
    }
}

impl Mp3Bitrate {
    pub const fn kbps(self) -> u32 {
        match self {
            Self::K128 => 128,
            Self::K192 => 192,
            Self::K256 => 256,
            Self::K320 => 320,
        }
    }
}

/// The rate of an MP3 export. MP3 cannot exceed 48 kHz, so both limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mp3Rate {
    /// At most 48 kHz.
    Auto,
    /// At most 44.1 kHz.
    Hz44100,
}

impl Mp3Rate {
    fn target(self) -> RateTarget {
        match self {
            Self::Auto => RateTarget::Limit(SampleRate::HZ_48000),
            Self::Hz44100 => RateTarget::Limit(SampleRate::HZ_44100),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Mp3Settings {
    pub bitrate: Mp3Bitrate,
    pub rate: Mp3Rate,
}

impl Mp3Settings {
    /// 320 kbps CBR, at most 48 kHz.
    pub const DEFAULT: Self = Self {
        bitrate: Mp3Bitrate::K320,
        rate: Mp3Rate::Auto,
    };
}

impl Default for Mp3Settings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

// ── Format ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    /// Lossless compressed — archival / smaller exports
    Flac(PcmQuality),
    /// Uncompressed PCM, little-endian — universal compatibility
    Wav(PcmQuality),
    /// Uncompressed PCM, big-endian — CDJ/Rekordbox standard
    Aiff(PcmQuality),
    /// Lossy, CBR, with ID3v2.3 tags
    Mp3(Mp3Settings),
}

impl ExportFormat {
    /// The recording export's default: FLAC at [`PcmQuality::SHARE`].
    pub const RECORDING_DEFAULT: Self = Self::Flac(PcmQuality::SHARE);

    /// Return the file extension (without leading dot) for this format.
    pub fn extension(&self) -> &'static str {
        match self {
            Self::Aiff(_) => "aiff",
            Self::Wav(_) => "wav",
            Self::Flac(_) => "flac",
            Self::Mp3(_) => "mp3",
        }
    }

    /// Return the file suffix (with leading dot) for this format.
    pub fn suffix(&self) -> &'static str {
        match self {
            Self::Aiff(_) => ".aiff",
            Self::Wav(_) => ".wav",
            Self::Flac(_) => ".flac",
            Self::Mp3(_) => ".mp3",
        }
    }

    pub fn content_type(&self) -> &'static str {
        match self {
            Self::Aiff(_) => "audio/aiff",
            Self::Wav(_) => "audio/wav",
            Self::Flac(_) => "audio/flac",
            Self::Mp3(_) => "audio/mpeg",
        }
    }

    /// Whether the container can carry a cover image. WAV cannot.
    pub fn embeds_cover(&self) -> bool {
        !matches!(self, Self::Wav(_))
    }

    /// RIFF and FORM sizes are 32 bits: WAV and AIFF cannot hold 4 GiB or more.
    fn has_u32_size_limit(&self) -> bool {
        matches!(self, Self::Wav(_) | Self::Aiff(_))
    }

    fn pcm_quality(&self) -> Option<PcmQuality> {
        match self {
            Self::Flac(q) | Self::Wav(q) | Self::Aiff(q) => Some(*q),
            Self::Mp3(_) => None,
        }
    }

    fn rate_target(&self) -> RateTarget {
        match self {
            Self::Flac(q) | Self::Wav(q) | Self::Aiff(q) => q.rate,
            Self::Mp3(settings) => settings.rate.target(),
        }
    }
}

// ── The resolver ───────────────────────────────────────────────────────────────

/// What the output of an export looks like, resolved against its source. The rate
/// is `None` when the source rate is unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shape {
    /// FLAC, WAV or AIFF at a PCM width.
    Pcm { rate: Option<u32>, bits: PcmBits },
    /// MP3: no PCM width.
    Lossy { rate: Option<u32> },
}

/// The one resolver: the rate and depth `format` gives an export of `source`.
///
/// A lossy source (MP3, AAC) has no PCM width of its own, so it is exported at 16 bits
/// (ADR-045, decided 2026-12-07): 24 bits would only double the size of a decode. Lossless
/// sources of unknown depth stay 24-bit.
///
/// "Lossy" is judged by the extension and only when the source's depth is unknown: a source that
/// reports a depth keeps it. (An ALAC `.m4a` whose probing failed has no depth and would be
/// treated as lossy, so exported at 16 bits.)
pub fn output_shape(format: &ExportFormat, source: &SourceAudio) -> Shape {
    let rate = format.rate_target().resolve(source.sample_rate);
    match format.pcm_quality() {
        Some(quality) => {
            let lossy = crate::FormatCategory::from_extension(&source.ext)
                == Some(crate::FormatCategory::Lossy);
            let depth = source.bit_depth.or(lossy.then_some(16));
            Shape::Pcm {
                rate,
                bits: quality.depth.resolve(depth),
            }
        }
        None => Shape::Lossy { rate },
    }
}

/// The canonical text of what `format` makes of `source`, for a cache key: the container, the
/// resolved rate (`src` when the source's is unknown) and the resolved depth, or for MP3 the bit
/// rate. Built from the resolved [`Shape`] and the bit rate, so two formats that make the same
/// output have the same token, and a format that makes another output never does.
///
/// Never derived (`Hash`, `Debug`): the text is a promise that outlives a compiler version. A
/// change to what is written for the same token must bump [`OUTPUT_VERSION`].
pub fn key_token(format: &ExportFormat, source: &SourceAudio) -> String {
    let rate = |rate: Option<u32>| rate.map_or("src".to_string(), |hz| hz.to_string());
    match (output_shape(format, source), format) {
        (Shape::Pcm { rate: hz, bits }, _) => {
            format!("{}-{}-{}", format.extension(), rate(hz), bits.bits())
        }
        (Shape::Lossy { rate: hz }, ExportFormat::Mp3(settings)) => {
            format!("mp3-{}-k{}", rate(hz), settings.bitrate.kbps())
        }
        // `output_shape` gives only MP3 a lossy shape
        (Shape::Lossy { .. }, _) => unreachable!("only MP3 has a lossy shape"),
    }
}

/// The version of what the transcoder writes for a format and a source. Part of every export's
/// cache key: bump it when a change to the ffmpeg arguments (resampler, dither, tags, cover
/// handling) would give other bytes for the same request, so a cached file is not served for it.
pub const OUTPUT_VERSION: u32 = 1;

impl Shape {
    pub fn rate(&self) -> Option<u32> {
        match self {
            Self::Pcm { rate, .. } | Self::Lossy { rate } => *rate,
        }
    }

    /// The output differs in rate from the source, which is known.
    pub(crate) fn resamples(&self, source: &SourceAudio) -> bool {
        self.rate().is_some() && self.rate() != source.sample_rate
    }

    /// The output is 16-bit from a source that is deeper or of unknown depth: the
    /// one case that gets dither.
    pub(crate) fn reduces_to_16(&self, source: &SourceAudio) -> bool {
        matches!(
            self,
            Self::Pcm {
                bits: PcmBits::B16,
                ..
            }
        ) && source.bit_depth.is_none_or(|d| d > 16)
    }
}

// ── Size ───────────────────────────────────────────────────────────────────────

/// Room for the headers and ordinary tags of a PCM file in the size estimate.
const HEADER_ALLOWANCE: u64 = 4096;

/// WAV (RIFF) and AIFF (FORM) sizes are 32 bits.
const U32_LIMIT: u64 = u32::MAX as u64;

impl SourceAudio {
    /// Frames of the source: the container's count, else duration times rate.
    fn frame_count(&self) -> Option<u64> {
        if let Some(frames) = self.frames {
            return Some(frames);
        }
        let duration = self.duration.filter(|d| !d.is_zero())?;
        let rate = self.sample_rate?;
        Some((duration.as_secs_f64() * f64::from(rate)).round() as u64)
    }

    /// Whether a source already is what `format` would produce, so that the file
    /// can be served as it is: the same container, and the resolved shape equals
    /// the source's own rate and depth ([`output_shape`]). Unknown properties, and
    /// MP3 (whose bit rate is not known), count as not ready.
    pub fn is_export_ready(&self, format: &ExportFormat) -> bool {
        let Shape::Pcm {
            rate: out_rate,
            bits,
        } = output_shape(format, self)
        else {
            return false;
        };
        let (Some(rate), Some(depth)) = (self.sample_rate, self.bit_depth) else {
            return false;
        };
        canonical_ext(&self.ext.to_ascii_lowercase()) == format.extension()
            && out_rate == Some(rate)
            && bits.bits() == depth
    }
}

/// The size of the uncompressed PCM an export of `source` holds (plus an
/// allowance for headers and tags): what WAV and AIFF files are, an upper bound
/// for FLAC. `None` for MP3 and when the source's length, rate or channel count
/// is unknown.
pub fn pcm_output_size(format: &ExportFormat, source: &SourceAudio) -> Option<ByteSize> {
    let Shape::Pcm {
        rate: Some(out_rate),
        bits,
    } = output_shape(format, source)
    else {
        return None;
    };
    let channels = source.channels?;
    let frames = source.frame_count()?;
    let src_rate = source.sample_rate?;
    // frames scale with the rate, rounded up
    let out_frames = (u128::from(frames) * u128::from(out_rate)).div_ceil(u128::from(src_rate));
    let data = out_frames * u128::from(channels) * u128::from(bits.bits() / 8);
    let total = u64::try_from(data).unwrap_or(u64::MAX);
    Some(ByteSize::new(total.saturating_add(HEADER_ALLOWANCE)))
}

/// `Err(TooLarge)` when a WAV or AIFF export of `source` (plus `extra` bytes,
/// such as a cover image) would not fit its 32-bit size fields.
pub(crate) fn check_size(
    format: &ExportFormat,
    source: &SourceAudio,
    extra: u64,
) -> Result<(), crate::TranscoderError> {
    if !format.has_u32_size_limit() {
        return Ok(());
    }
    match pcm_output_size(format, source) {
        Some(size) if size.bytes().saturating_add(extra) > U32_LIMIT => {
            Err(crate::TranscoderError::TooLarge {
                format: format.extension(),
                size: ByteSize::new(size.bytes().saturating_add(extra)),
            })
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    fn src(rate: u32, bits: u8) -> SourceAudio {
        SourceAudio {
            ext: "flac".to_string(),
            sample_rate: Some(rate),
            bit_depth: Some(bits),
            ..SourceAudio::default()
        }
    }

    fn shape(rate: u32, bits: PcmBits) -> Shape {
        Shape::Pcm {
            rate: Some(rate),
            bits,
        }
    }

    fn mp3(rate: Mp3Rate) -> ExportFormat {
        ExportFormat::Mp3(Mp3Settings {
            bitrate: Mp3Bitrate::K320,
            rate,
        })
    }

    #[rstest]
    #[case::share_downsamples(PcmQuality::SHARE, 96_000, 24, 48_000, PcmBits::B24)]
    #[case::share_keeps_cd(PcmQuality::SHARE, 44_100, 16, 44_100, PcmBits::B16)]
    #[case::master_keeps_everything(PcmQuality::MASTER, 96_000, 24, 96_000, PcmBits::B24)]
    #[case::limit_and_max16(
        PcmQuality { rate: RateTarget::Limit(SampleRate::HZ_48000), depth: BitDepth::Max(PcmBits::B16) },
        96_000, 24, 48_000, PcmBits::B16
    )]
    #[case::cdj_88k_goes_to_48k(PcmQuality::CDJ, 88_200, 24, 48_000, PcmBits::B24)]
    #[case::cdj_192k(PcmQuality::CDJ, 192_000, 24, 48_000, PcmBits::B24)]
    #[case::cdj_keeps_48k(PcmQuality::CDJ, 48_000, 24, 48_000, PcmBits::B24)]
    #[case::cdj_20_bit_is_24(PcmQuality::CDJ, 44_100, 20, 44_100, PcmBits::B24)]
    #[case::cdj_12_bit_is_16(PcmQuality::CDJ, 44_100, 12, 44_100, PcmBits::B16)]
    #[case::cdj_32_bit_is_24(PcmQuality::CDJ, 44_100, 32, 44_100, PcmBits::B24)]
    #[case::max_never_widens(
        PcmQuality { rate: RateTarget::Keep, depth: BitDepth::Max(PcmBits::B24) },
        44_100, 16, 44_100, PcmBits::B16
    )]
    #[case::limit_never_upsamples(
        PcmQuality { rate: RateTarget::Limit(SampleRate::HZ_96000), depth: BitDepth::Keep },
        44_100, 24, 44_100, PcmBits::B24
    )]
    fn pcm_shape_table(
        #[case] quality: PcmQuality,
        #[case] rate: u32,
        #[case] bits: u8,
        #[case] out_rate: u32,
        #[case] out_bits: PcmBits,
    ) {
        for format in [
            ExportFormat::Flac(quality),
            ExportFormat::Wav(quality),
            ExportFormat::Aiff(quality),
        ] {
            assert_eq!(
                output_shape(&format, &src(rate, bits)),
                shape(out_rate, out_bits)
            );
        }
    }

    #[rstest]
    #[case(Mp3Rate::Auto, 96_000, 48_000)]
    #[case(Mp3Rate::Auto, 44_100, 44_100)]
    #[case(Mp3Rate::Hz44100, 96_000, 44_100)]
    #[case(Mp3Rate::Hz44100, 48_000, 44_100)]
    #[case(Mp3Rate::Auto, 88_200, 48_000)]
    fn mp3_shape_table(#[case] rate: Mp3Rate, #[case] source_hz: u32, #[case] expected: u32) {
        assert_eq!(
            output_shape(&mp3(rate), &src(source_hz, 24)),
            Shape::Lossy {
                rate: Some(expected)
            }
        );
    }

    #[test]
    fn unknown_source_properties_stay_unknown_or_24_bit() {
        let shape = output_shape(
            &ExportFormat::Aiff(PcmQuality::CDJ),
            &SourceAudio::default(),
        );
        assert_eq!(
            shape,
            Shape::Pcm {
                rate: None,
                bits: PcmBits::B24
            }
        );
    }

    #[rstest]
    #[case::mp3("mp3", None, PcmBits::B16)]
    #[case::mp3_upper("MP3", None, PcmBits::B16)]
    #[case::aac("m4a", None, PcmBits::B16)]
    #[case::flac_unknown_depth("flac", None, PcmBits::B24)]
    #[case::flac_24("flac", Some(24), PcmBits::B24)]
    #[case::flac_16("flac", Some(16), PcmBits::B16)]
    #[case::lossy_with_a_depth_keeps_the_rule_for_it("m4a", Some(24), PcmBits::B24)]
    fn lossy_sources_are_16_bit_and_lossless_keeps_its_depth(
        #[case] ext: &str,
        #[case] depth: Option<u8>,
        #[case] bits: PcmBits,
    ) {
        let source = SourceAudio {
            ext: ext.to_string(),
            sample_rate: Some(44_100),
            bit_depth: depth,
            ..SourceAudio::default()
        };
        for format in [
            ExportFormat::Aiff(PcmQuality::CDJ),
            ExportFormat::Wav(PcmQuality::CDJ),
        ] {
            assert_eq!(
                output_shape(&format, &source),
                Shape::Pcm {
                    rate: Some(44_100),
                    bits
                }
            );
        }
    }

    #[test]
    fn a_lossy_source_reduced_to_16_bit_is_dithered() {
        let source = SourceAudio {
            ext: "mp3".to_string(),
            sample_rate: Some(44_100),
            ..SourceAudio::default()
        };
        let shape = output_shape(&ExportFormat::Aiff(PcmQuality::CDJ), &source);
        assert!(shape.reduces_to_16(&source));
    }

    #[rstest]
    #[case(44_100, true)]
    #[case(48_000, true)]
    #[case(88_200, true)]
    #[case(96_000, true)]
    #[case(32_000, false)]
    #[case(0, false)]
    fn sample_rate_is_validated(#[case] hz: u32, #[case] valid: bool) {
        assert_eq!(SampleRate::new(hz).is_ok(), valid);
    }

    #[rstest]
    #[case(ExportFormat::Aiff(PcmQuality::CDJ), "aiff", ".aiff", "audio/aiff")]
    #[case(ExportFormat::Wav(PcmQuality::CDJ), "wav", ".wav", "audio/wav")]
    #[case(ExportFormat::Flac(PcmQuality::CDJ), "flac", ".flac", "audio/flac")]
    #[case(ExportFormat::Mp3(Mp3Settings::DEFAULT), "mp3", ".mp3", "audio/mpeg")]
    fn format_names(
        #[case] format: ExportFormat,
        #[case] ext: &str,
        #[case] suffix: &str,
        #[case] content_type: &str,
    ) {
        assert_eq!(format.extension(), ext);
        assert_eq!(format.suffix(), suffix);
        assert_eq!(format.content_type(), content_type);
    }

    #[test]
    fn defaults_are_the_documented_presets() {
        assert_eq!(
            ExportFormat::RECORDING_DEFAULT,
            ExportFormat::Flac(PcmQuality::SHARE)
        );
        assert_eq!(Mp3Settings::default().bitrate.kbps(), 320);
        assert_eq!(Mp3Settings::default().rate, Mp3Rate::Auto);
    }

    #[test]
    fn only_wav_cannot_embed_a_cover() {
        assert!(!ExportFormat::Wav(PcmQuality::CDJ).embeds_cover());
        assert!(ExportFormat::Aiff(PcmQuality::CDJ).embeds_cover());
        assert!(ExportFormat::Flac(PcmQuality::CDJ).embeds_cover());
        assert!(ExportFormat::Mp3(Mp3Settings::DEFAULT).embeds_cover());
    }

    // ── wire form and key token ───────────────────────────────────────────────

    #[test]
    fn the_wire_form_is_pinned() {
        use serde_json::json;
        let flac = ExportFormat::Flac(PcmQuality::SHARE);
        assert_eq!(
            serde_json::to_value(flac).unwrap(),
            json!({"flac": {"rate": {"limit": 48000}, "depth": {"max": 24}}})
        );
        assert_eq!(
            serde_json::to_value(ExportFormat::Aiff(PcmQuality::MASTER)).unwrap(),
            json!({"aiff": {"rate": "keep", "depth": "keep"}})
        );
        assert_eq!(
            serde_json::to_value(ExportFormat::Wav(PcmQuality::CDJ)).unwrap(),
            json!({"wav": {"rate": {"limit": 48000}, "depth": "keep"}})
        );
        assert_eq!(
            serde_json::to_value(ExportFormat::Mp3(Mp3Settings {
                bitrate: Mp3Bitrate::K256,
                rate: Mp3Rate::Hz44100
            }))
            .unwrap(),
            json!({"mp3": {"bitrate": 256, "rate": "hz44100"}})
        );
        assert_eq!(
            serde_json::to_value(Mp3Settings::DEFAULT).unwrap(),
            json!({"bitrate": 320, "rate": "auto"})
        );
    }

    #[test]
    fn every_format_round_trips_through_its_wire_form() {
        for format in [
            ExportFormat::Flac(PcmQuality::SHARE),
            ExportFormat::Flac(PcmQuality::CDJ),
            ExportFormat::Wav(PcmQuality::MASTER),
            ExportFormat::Aiff(PcmQuality {
                rate: RateTarget::Limit(SampleRate::HZ_96000),
                depth: BitDepth::Max(PcmBits::B16),
            }),
            ExportFormat::Mp3(Mp3Settings::DEFAULT),
            ExportFormat::Mp3(Mp3Settings {
                bitrate: Mp3Bitrate::K128,
                rate: Mp3Rate::Hz44100,
            }),
        ] {
            let json = serde_json::to_string(&format).unwrap();
            assert_eq!(serde_json::from_str::<ExportFormat>(&json).unwrap(), format);
        }
    }

    #[rstest]
    #[case::rate(r#"{"flac":{"rate":{"limit":32000},"depth":"keep"}}"#)]
    #[case::depth(r#"{"flac":{"rate":"keep","depth":{"max":20}}}"#)]
    #[case::bitrate(r#"{"mp3":{"bitrate":200,"rate":"auto"}}"#)]
    #[case::unknown_format(r#"{"ogg":{"rate":"keep","depth":"keep"}}"#)]
    #[case::mp3_with_a_depth(r#"{"mp3":{"rate":"auto","depth":"keep"}}"#)]
    fn a_format_that_does_not_fit_is_refused_when_read(#[case] json: &str) {
        assert!(
            serde_json::from_str::<ExportFormat>(json).is_err(),
            "{json}"
        );
    }

    #[rstest]
    #[case::share_downsamples(ExportFormat::Flac(PcmQuality::SHARE), 96_000, 24, "flac-48000-24")]
    #[case::share_keeps_cd(ExportFormat::Flac(PcmQuality::SHARE), 44_100, 16, "flac-44100-16")]
    #[case::master(ExportFormat::Wav(PcmQuality::MASTER), 96_000, 24, "wav-96000-24")]
    #[case::aiff(ExportFormat::Aiff(PcmQuality::CDJ), 88_200, 24, "aiff-48000-24")]
    #[case::reduced(
        ExportFormat::Flac(PcmQuality { rate: RateTarget::Keep, depth: BitDepth::Max(PcmBits::B16) }),
        96_000, 24, "flac-96000-16"
    )]
    #[case::mp3_downsamples(ExportFormat::Mp3(Mp3Settings::DEFAULT), 96_000, 24, "mp3-48000-k320")]
    #[case::mp3_cd(ExportFormat::Mp3(Mp3Settings::DEFAULT), 44_100, 16, "mp3-44100-k320")]
    #[case::mp3_bitrate(
        ExportFormat::Mp3(Mp3Settings { bitrate: Mp3Bitrate::K128, rate: Mp3Rate::Auto }),
        44_100, 16, "mp3-44100-k128"
    )]
    fn the_key_token_is_the_resolved_shape_and_the_bit_rate(
        #[case] format: ExportFormat,
        #[case] rate: u32,
        #[case] bits: u8,
        #[case] token: &str,
    ) {
        assert_eq!(key_token(&format, &src(rate, bits)), token);
    }

    #[test]
    fn formats_that_make_the_same_output_share_a_token_and_others_do_not() {
        // SHARE and CDJ both give 48 kHz / 24 bit from a 96 kHz / 24 bit master.
        let source = src(96_000, 24);
        assert_eq!(
            key_token(&ExportFormat::Flac(PcmQuality::SHARE), &source),
            key_token(&ExportFormat::Flac(PcmQuality::CDJ), &source)
        );
        // The container is part of it.
        assert_ne!(
            key_token(&ExportFormat::Flac(PcmQuality::SHARE), &source),
            key_token(&ExportFormat::Wav(PcmQuality::SHARE), &source)
        );
        // And the source decides what a quality resolves to.
        assert_ne!(
            key_token(&ExportFormat::Flac(PcmQuality::MASTER), &src(96_000, 24)),
            key_token(&ExportFormat::Flac(PcmQuality::MASTER), &src(48_000, 24))
        );
    }

    #[test]
    fn an_unknown_source_rate_has_a_token_of_its_own() {
        assert_eq!(
            key_token(
                &ExportFormat::Aiff(PcmQuality::CDJ),
                &SourceAudio::default()
            ),
            "aiff-src-24"
        );
    }

    // ── serve unchanged: today's pcm_export_ready rule, against CDJ ───────────

    #[rstest]
    #[case(Some(44_100), Some(16), true)]
    #[case(Some(48_000), Some(24), true)]
    #[case(Some(96_000), Some(24), false)]
    #[case(Some(44_100), Some(32), false)]
    #[case(Some(44_100), Some(8), false)]
    #[case(Some(44_100), Some(20), false)]
    #[case(None, Some(16), false)]
    #[case(Some(44_100), None, false)]
    fn export_ready_rule_under_cdj(
        #[case] rate: Option<u32>,
        #[case] depth: Option<u8>,
        #[case] expected: bool,
    ) {
        let source = SourceAudio {
            ext: "aiff".to_string(),
            sample_rate: rate,
            bit_depth: depth,
            ..Default::default()
        };
        assert_eq!(
            source.is_export_ready(&ExportFormat::Aiff(PcmQuality::CDJ)),
            expected
        );
    }

    #[test]
    fn export_ready_needs_the_same_container() {
        let source = SourceAudio {
            ext: "aif".to_string(),
            ..src(44_100, 16)
        };
        assert!(source.is_export_ready(&ExportFormat::Aiff(PcmQuality::CDJ)));
        assert!(!source.is_export_ready(&ExportFormat::Wav(PcmQuality::CDJ)));
    }

    #[test]
    fn export_ready_follows_the_requested_quality() {
        let source = SourceAudio {
            ext: "wav".to_string(),
            ..src(96_000, 24)
        };
        assert!(!source.is_export_ready(&ExportFormat::Wav(PcmQuality::SHARE)));
        assert!(source.is_export_ready(&ExportFormat::Wav(PcmQuality::MASTER)));
    }

    #[test]
    fn an_mp3_is_never_ready() {
        let source = SourceAudio {
            ext: "mp3".to_string(),
            ..src(44_100, 16)
        };
        assert!(!source.is_export_ready(&mp3(Mp3Rate::Auto)));
    }

    // ── size ──────────────────────────────────────────────────────────────────

    /// Stereo, 2.5 hours. (2 h of 96 kHz/24-bit stereo is 4.147 GB: just under the
    /// 4.295 GB limit, so it would fit even under MASTER.)
    const LONG_SECS: u64 = 9000;

    fn long_recording(rate: u32, bits: u8) -> SourceAudio {
        SourceAudio {
            channels: Some(2),
            frames: Some(u64::from(rate) * LONG_SECS),
            ..src(rate, bits)
        }
    }

    #[test]
    fn two_and_a_half_hours_of_96_24_wav_is_refused_under_master_and_accepted_under_share() {
        let source = long_recording(96_000, 24);
        let master = ExportFormat::Wav(PcmQuality::MASTER);
        let share = ExportFormat::Wav(PcmQuality::SHARE);
        assert!(matches!(
            check_size(&master, &source, 0),
            Err(crate::TranscoderError::TooLarge { format: "wav", .. })
        ));
        // 2.5 h * 48 kHz * 2 ch * 3 B = 2.59 GB
        assert!(check_size(&share, &source, 0).is_ok());
    }

    #[test]
    fn flac_and_mp3_are_not_size_limited() {
        let source = long_recording(96_000, 24);
        assert!(check_size(&ExportFormat::Flac(PcmQuality::MASTER), &source, 0).is_ok());
        assert!(check_size(&mp3(Mp3Rate::Auto), &source, 0).is_ok());
    }

    #[test]
    fn size_counts_the_output_shape_not_the_source() {
        let source = long_recording(96_000, 24);
        let size = pcm_output_size(&ExportFormat::Wav(PcmQuality::SHARE), &source).unwrap();
        assert_eq!(size.bytes(), LONG_SECS * 48_000 * 2 * 3 + HEADER_ALLOWANCE);
    }

    #[test]
    fn size_boundary_is_exact() {
        let format = ExportFormat::Wav(PcmQuality::MASTER);
        // mono 16-bit: 2 bytes per frame
        let at = |frames: u64| SourceAudio {
            channels: Some(1),
            frames: Some(frames),
            ..src(44_100, 16)
        };
        let max_frames = (U32_LIMIT - HEADER_ALLOWANCE) / 2;
        assert!(check_size(&format, &at(max_frames), 0).is_ok());
        assert!(matches!(
            check_size(&format, &at(max_frames + 1), 0),
            Err(crate::TranscoderError::TooLarge { .. })
        ));
    }

    #[test]
    fn a_cover_counts_towards_the_boundary() {
        let format = ExportFormat::Aiff(PcmQuality::MASTER);
        let source = SourceAudio {
            channels: Some(1),
            frames: Some((U32_LIMIT - HEADER_ALLOWANCE) / 2),
            ..src(44_100, 16)
        };
        assert!(check_size(&format, &source, 0).is_ok());
        assert!(check_size(&format, &source, 2).is_err());
    }

    #[test]
    fn size_falls_back_to_duration_and_is_unknown_without_channels() {
        let format = ExportFormat::Wav(PcmQuality::MASTER);
        let by_duration = SourceAudio {
            channels: Some(2),
            duration: Some(std::time::Duration::from_secs(10)),
            ..src(44_100, 16)
        };
        assert_eq!(
            pcm_output_size(&format, &by_duration).unwrap().bytes(),
            10 * 44_100 * 2 * 2 + HEADER_ALLOWANCE
        );
        assert_eq!(pcm_output_size(&format, &src(44_100, 16)), None);
        assert_eq!(pcm_output_size(&mp3(Mp3Rate::Auto), &by_duration), None);
    }
}
