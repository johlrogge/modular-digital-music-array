//! Render one recording: its FLAC parts, in order, as one sample-exact lossless FLAC master
//! (ADR-039 section 7).
//!
//! A [`Plan`] is made from the parts and the PcmHash the take store recorded for each; it reads
//! only headers. [`Renderer::render_through`] then decodes each part to PCM
//! ([`audio_hash::decode_flac`], the one streaming decode), passes the samples through Rust, and
//! encodes them once with the `flac` program, fed raw PCM on stdin. Other formats (AIFF, WAV,
//! MP3, tags, cover art) are made from the master afterwards, by `audio_transcoder`; nothing of
//! that is here. The samples pass through the transform given to `render_through`: that is where
//! a gain stage goes ([`GainStage`], through [`Renderer::render_normalized`]), and
//! [`Plan::for_each_block`] is the pass before it ([`measure`]: the sample peak). Only that
//! stage changes a sample, and not at 0 dB.
//!
//! What is promised:
//! - all parts share one sample rate, bit depth and channel count, or nothing is written
//!   ([`RenderError::FormatMismatch`]);
//! - each part decodes to the PcmHash recorded for it, and to the frames and MD5 its header
//!   says ([`RenderError::PartHashMismatch`], [`RenderError::PartLength`]);
//! - frames out are the sum of the frames in;
//! - the PcmHash of the samples fed to the encoder, taken as they go by, equals the PcmHash of
//!   the file that was written, or the file is removed ([`RenderError::HashMismatch`]);
//! - the output appears under its final name only whole: it is written beside it under a
//!   temporary name and renamed. A render that was killed leaves its temporary file, which
//!   [`sweep`] removes.

use std::convert::Infallible;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use audio_hash::{
    decode_flac, pcm_hash, pcm_info, AudioHashError, Container, DecodeError, PcmHashError,
    PcmShape, PcmStreamHasher,
};
use lossless_encoder::{raw_input_supported, EncodeError, Encoder};
use music_primitives::PcmHash;
use playback_primitives::{Gain, Measurements};
use storage_primitives::ByteSize;

/// Ends the name of a render that is not whole yet.
const STAGING_SUFFIX: &str = ".rendering";

/// The version of what a render writes for the same parts and gain: part of a master's cache key
/// (`recordings_facts::MasterKey`). Bump it when a change here (the dither, the encoder's
/// settings, the order of the samples) would give other bytes, so that a cached master made by
/// the old code is not served for the new.
pub const RENDER_VERSION: u32 = 1;

/// A finished render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub format: PcmShape,
    /// Sum of the frames of the parts.
    pub frames: u64,
    /// Size of the written file.
    pub bytes: ByteSize,
    /// PcmHash of the samples written, proved equal to that of the file.
    pub pcm_hash: PcmHash,
    /// Samples a gain stage had to bring back into range (clipping): 0 unless a gain was applied
    /// through [`Renderer::render_normalized`]. A job reports a non-zero count.
    pub clamped: u64,
    /// Samples a gain stage dithered: 0 at 0 dB and in a render without one.
    pub dithered: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("a recording has no parts to render")]
    NoParts,
    /// A part that cannot be read: I/O is the machine's, anything else (a damaged frame, a
    /// wrong MD5) is the part's.
    #[error("{}: {source}", path.display())]
    Part {
        path: PathBuf,
        #[source]
        source: PcmHashError,
    },
    #[error("{}: not a FLAC ({container:?})", path.display())]
    NotFlac { path: PathBuf, container: Container },
    #[error("{}: the header does not say how long the part is", path.display())]
    UnknownLength { path: PathBuf },
    #[error("{}: {found}, but the first part is {expected}", path.display())]
    FormatMismatch {
        path: PathBuf,
        expected: PcmShape,
        found: PcmShape,
    },
    /// `flac` reads raw PCM of whole bytes.
    #[error("the render cannot hold {shape}: only 8, 16 or 24 bits")]
    UnsupportedDepth { shape: PcmShape },
    #[error("{}: the header says {declared} frames, the audio has {decoded}", path.display())]
    PartLength {
        path: PathBuf,
        declared: u64,
        decoded: u64,
    },
    /// The part is not the audio the take store recorded for it (ADR-039 section 7.4).
    #[error("{}: its audio is {found}, the recording has {expected} for it", path.display())]
    PartHashMismatch {
        path: PathBuf,
        expected: PcmHash,
        found: PcmHash,
    },
    #[error("a transform left a sample outside {bits_per_sample} bits")]
    SampleOutOfRange { bits_per_sample: u8 },
    /// The hash of the samples could not be taken: a bug of the caller or of this crate.
    #[error("hashing the samples: {0}")]
    Hash(#[source] PcmHashError),
    /// ADR-037's two kinds: `Refused` is `flac` running and rejecting what it was fed (asking
    /// again gives the same answer), `Environment` is the machine (no `flac`, a killed child).
    #[error("encoder: {0}")]
    Encoder(#[from] EncodeError),
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the output has no file name: {}", path.display())]
    NoFileName { path: PathBuf },
    /// The caller's `cancel` said so: the encoder was stopped and nothing was written.
    #[error("the render was cancelled")]
    Cancelled,
    #[error("reading back the render: {0}")]
    Verify(#[source] PcmHashError),
    #[error("the written file holds other audio than was fed to the encoder: fed {fed} ({fed_frames} frames), written {written} ({written_frames} frames)")]
    HashMismatch {
        fed: PcmHash,
        fed_frames: u64,
        written: PcmHash,
        written_frames: u64,
    },
}

impl RenderError {
    /// Whether the machine failed (I/O, no `flac`) rather than the parts or the render: the
    /// same render may well succeed later. Every other error says the same again when asked
    /// again.
    pub fn is_environment(&self) -> bool {
        let is_io = |e: &PcmHashError| matches!(e, PcmHashError::Container(AudioHashError::Io(_)));
        match self {
            RenderError::Io { .. } => true,
            RenderError::Part { source, .. }
            | RenderError::Hash(source)
            | RenderError::Verify(source) => is_io(source),
            RenderError::Encoder(EncodeError::Environment(_)) => true,
            RenderError::Encoder(EncodeError::Refused(_))
            | RenderError::NoParts
            | RenderError::NotFlac { .. }
            | RenderError::UnknownLength { .. }
            | RenderError::FormatMismatch { .. }
            | RenderError::UnsupportedDepth { .. }
            | RenderError::PartLength { .. }
            | RenderError::PartHashMismatch { .. }
            | RenderError::SampleOutOfRange { .. }
            | RenderError::NoFileName { .. }
            | RenderError::Cancelled
            | RenderError::HashMismatch { .. } => false,
        }
    }

    /// `source` is why the part at `path` did not decode.
    fn of_part(path: &Path, source: PcmHashError) -> Self {
        match source {
            PcmHashError::SampleCountMismatch { declared, decoded } => RenderError::PartLength {
                path: path.to_path_buf(),
                declared,
                decoded,
            },
            source => RenderError::Part {
                path: path.to_path_buf(),
                source,
            },
        }
    }
}

#[derive(Debug)]
struct PlannedPart {
    path: PathBuf,
    /// The PcmHash the take store recorded for the part.
    expected: PcmHash,
}

/// The parts of a recording, in order, as their headers say: one format, and how long each part
/// is. Making a plan reads headers only.
#[derive(Debug)]
pub struct Plan {
    format: PcmShape,
    frames: u64,
    parts: Vec<PlannedPart>,
}

/// Why a block handler stopped a decode of the parts: the parts failed, or the handler did.
enum Stop<E> {
    Render(RenderError),
    Caller(E),
}

/// What a handler of blocks that watches for a cancel stops a decode with.
struct Cancelled;

impl Plan {
    /// `parts` are the paths of the parts in order, each with the PcmHash recorded for it.
    pub fn of(parts: &[(PathBuf, PcmHash)]) -> Result<Self, RenderError> {
        let mut format: Option<PcmShape> = None;
        let mut frames = 0u64;
        let mut planned = Vec::with_capacity(parts.len());
        for (path, expected) in parts {
            let part_error = |source| RenderError::Part {
                path: path.clone(),
                source,
            };
            let info = pcm_info(path).map_err(part_error)?;
            if info.container != Container::Flac {
                return Err(RenderError::NotFlac {
                    path: path.clone(),
                    container: info.container,
                });
            }
            if info.frames == 0 {
                return Err(RenderError::UnknownLength { path: path.clone() });
            }
            let found = info.shape().map_err(part_error)?;
            match format {
                None if !raw_input_supported(found) => {
                    return Err(RenderError::UnsupportedDepth { shape: found })
                }
                None => format = Some(found),
                Some(expected) if expected != found => {
                    return Err(RenderError::FormatMismatch {
                        path: path.clone(),
                        expected,
                        found,
                    })
                }
                Some(_) => {}
            }
            frames = frames.saturating_add(info.frames);
            planned.push(PlannedPart {
                path: path.clone(),
                expected: expected.clone(),
            });
        }
        Ok(Plan {
            format: format.ok_or(RenderError::NoParts)?,
            frames,
            parts: planned,
        })
    }

    /// The format of every part, and so of the render.
    pub fn format(&self) -> PcmShape {
        self.format
    }

    /// Sum of the frames of the parts.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Decode the parts in order and hand each block of interleaved samples to `on_block` (an
    /// analysis pass before the render, for a gain). The parts are checked as in a render.
    pub fn for_each_block(&self, mut on_block: impl FnMut(&[i32])) -> Result<(), RenderError> {
        match self.decode(|block| {
            on_block(block);
            Ok::<(), Infallible>(())
        }) {
            Ok(()) => Ok(()),
            Err(Stop::Render(error)) => Err(error),
            Err(Stop::Caller(never)) => match never {},
        }
    }

    /// The one decode of the parts: each is decoded by [`decode_flac`], which checks its frames
    /// and MD5, and its PcmHash (as decoded, before any transform) must be the recorded one.
    /// The blocks of a part have been handed on before its checks are made.
    fn decode<E>(&self, mut on_block: impl FnMut(&[i32]) -> Result<(), E>) -> Result<(), Stop<E>> {
        for part in &self.parts {
            let digest = decode_flac(&part.path, &mut on_block).map_err(|error| match error {
                DecodeError::Block(error) => Stop::Caller(error),
                DecodeError::Audio(source) => {
                    Stop::Render(RenderError::of_part(&part.path, source))
                }
            })?;
            if digest.pcm_hash != part.expected {
                return Err(Stop::Render(RenderError::PartHashMismatch {
                    path: part.path.clone(),
                    expected: part.expected.clone(),
                    found: digest.pcm_hash,
                }));
            }
        }
        Ok(())
    }
}

impl Plan {
    /// The pass before a gain: the sample peak of the parts as a fraction of full scale. The
    /// parts are checked as in a render.
    pub fn measure(&self) -> Result<Measurements, RenderError> {
        self.measure_observed(&|| false, &mut |_| {})
    }

    /// [`measure`](Self::measure) that asks `cancel` before each block (and ends in
    /// [`RenderError::Cancelled`] if it says so) and tells `progress` the frames done so far
    /// after each: out of [`frames`](Self::frames). The shape of `TakeStore::stage`.
    pub fn measure_observed(
        &self,
        cancel: &dyn Fn() -> bool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<Measurements, RenderError> {
        let channels = usize::from(self.format.channels());
        let mut peak = 0u32;
        let mut done = 0u64;
        match self.decode(|block| {
            if cancel() {
                return Err(Cancelled);
            }
            for sample in block {
                peak = peak.max(sample.unsigned_abs());
            }
            done += (block.len() / channels) as u64;
            progress(done);
            Ok(())
        }) {
            Ok(()) => {}
            Err(Stop::Render(error)) => return Err(error),
            Err(Stop::Caller(Cancelled)) => return Err(RenderError::Cancelled),
        }
        // At most 2^(bits-1) over 2^(bits-1): finite and not negative.
        Ok(Measurements::from_sample_peak(
            f64::from(peak) / full_scale(self.format.bits_per_sample()),
        )
        .expect("a peak of samples is a finite, non-negative fraction"))
    }
}

/// The size of one side of the range of a sample of `bits`: what a peak is a fraction of.
fn full_scale(bits: u8) -> f64 {
    f64::from(1u32 << (bits - 1))
}

/// The smallest and the largest sample of `bits`.
fn sample_range(bits: u8) -> (i64, i64) {
    let max = (1i64 << (bits - 1)) - 1;
    (-max - 1, max)
}

/// A seeded generator (SplitMix64): the dither must be the same for the same seed, on every
/// machine and in every version of this program, so it is not borrowed from a crate.
struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    fn next_unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// The gain stage of a render: multiplies each sample by a gain and requantizes to the master's
/// depth with TPDF dither (the difference of two uniform draws, +-1 LSB) from a seeded
/// generator, so that the same seed gives the same samples. A gain of exactly 0 dB is the
/// identity: no dither, no change.
///
/// Every output is within 1.5 LSB of `sample * gain` (0.5 from rounding, under 1 from dither).
/// The clamp to the depth's range is a guard, counted in [`clamped`](Self::clamped): a sample
/// whose scaled value is at least 2 LSB inside the range is never clamped. A normalizing gain
/// either leaves the signal untouched (0 dB, the identity) or raises its peak to a `Dbfs` target
/// at least 0.1 dB below full scale, which is enough room from 16 bits up.
pub struct GainStage {
    gain: Gain,
    factor: f64,
    min: i64,
    max: i64,
    rng: SplitMix64,
    clamped: u64,
    dithered: u64,
}

impl GainStage {
    /// For samples of `format`. The caller derives `seed` (the master's key, in a render job).
    pub fn new(format: PcmShape, gain: Gain, seed: u64) -> Self {
        let (min, max) = sample_range(format.bits_per_sample());
        GainStage {
            gain,
            factor: gain.linear(),
            min,
            max,
            rng: SplitMix64(seed),
            clamped: 0,
            dithered: 0,
        }
    }

    /// Apply the gain to a block of interleaved samples.
    pub fn apply(&mut self, block: &mut [i32]) {
        if self.gain.is_unity() {
            return;
        }
        for sample in block {
            let dither = self.rng.next_unit() - self.rng.next_unit();
            self.dithered += 1;
            let scaled = (f64::from(*sample) * self.factor + dither).round() as i64;
            let clamped = scaled.clamp(self.min, self.max);
            if clamped != scaled {
                self.clamped += 1;
            }
            *sample = clamped as i32;
        }
    }

    /// How many samples the clamp had to bring back into range.
    pub fn clamped(&self) -> u64 {
        self.clamped
    }

    /// How many samples were dithered: none at 0 dB.
    pub fn dithered(&self) -> u64 {
        self.dithered
    }
}

/// Why a block could not be passed on in a render.
enum FeedError {
    /// The encoder's input broke: a `flac` that died shows so first.
    Sink(io::Error),
    Hash(PcmHashError),
    Cancelled,
}

/// Render the parts, in order, to the FLAC `out`, with the `flac` on PATH.
pub fn render(parts: &[(PathBuf, PcmHash)], out: &Path) -> Result<Rendered, RenderError> {
    Renderer::new().render(&Plan::of(parts)?, out)
}

pub struct Renderer {
    encoder: Encoder,
}

impl Default for Renderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Renderer {
    /// Encodes with the `flac` on PATH.
    pub fn new() -> Self {
        Self::with_encoder(Encoder::new())
    }

    /// Encodes with this encoder (its binary, its CPU budget).
    pub fn with_encoder(encoder: Encoder) -> Self {
        Renderer { encoder }
    }

    pub fn render(&self, plan: &Plan, out: &Path) -> Result<Rendered, RenderError> {
        self.render_through(plan, out, |_| {})
    }

    /// [`render`](Self::render) with `gain` applied by a [`GainStage`] seeded with `seed`. At
    /// 0 dB the samples pass bit-exact.
    pub fn render_normalized(
        &self,
        plan: &Plan,
        out: &Path,
        gain: Gain,
        seed: u64,
    ) -> Result<Rendered, RenderError> {
        self.render_normalized_observed(plan, out, gain, seed, &|| false, &mut |_| {})
    }

    /// [`render_normalized`](Self::render_normalized) that asks `cancel` before each block (a
    /// `true` stops `flac`, removes what was written and ends in [`RenderError::Cancelled`]) and
    /// tells `progress` the frames done so far, out of [`Plan::frames`].
    pub fn render_normalized_observed(
        &self,
        plan: &Plan,
        out: &Path,
        gain: Gain,
        seed: u64,
        cancel: &dyn Fn() -> bool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<Rendered, RenderError> {
        let mut stage = GainStage::new(plan.format, gain, seed);
        let rendered =
            self.render_watched(plan, out, |block| stage.apply(block), cancel, progress)?;
        Ok(Rendered {
            clamped: stage.clamped(),
            dithered: stage.dithered(),
            ..rendered
        })
    }

    /// [`render`](Self::render), with `transform` applied to each block of interleaved samples
    /// (right-justified, and to stay within [`Plan::format`]'s bit depth) before they are hashed
    /// and encoded. The checks hold for the samples as transformed.
    pub fn render_through(
        &self,
        plan: &Plan,
        out: &Path,
        transform: impl FnMut(&mut [i32]),
    ) -> Result<Rendered, RenderError> {
        self.render_watched(plan, out, transform, &|| false, &mut |_| {})
    }

    /// [`render_through`](Self::render_through), watched by `cancel` and `progress` as in
    /// [`render_normalized_observed`](Self::render_normalized_observed).
    fn render_watched(
        &self,
        plan: &Plan,
        out: &Path,
        mut transform: impl FnMut(&mut [i32]),
        cancel: &dyn Fn() -> bool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<Rendered, RenderError> {
        let shape = plan.format;
        let channels = usize::from(shape.channels());
        let mut done = 0u64;
        // `staged` is declared before `encode` so that the encoder is dropped (and `flac`
        // killed) before the file it writes is removed.
        let staged = Staged(staging_path(out)?);
        let mut encode = self.encoder.start_raw(shape, &staged.0)?;

        let mut hasher = PcmStreamHasher::new(shape);
        let mut samples: Vec<i32> = Vec::new();
        let mut bytes: Vec<u8> = Vec::new();
        let decoded = plan.decode(|block| {
            if cancel() {
                return Err(FeedError::Cancelled);
            }
            samples.clear();
            samples.extend_from_slice(block);
            transform(&mut samples);
            hasher
                .write_interleaved(&samples)
                .map_err(FeedError::Hash)?;
            bytes.clear();
            for sample in &samples {
                bytes.extend_from_slice(&sample.to_le_bytes()[..shape.sample_bytes()]);
            }
            encode.write_all(&bytes).map_err(FeedError::Sink)?;
            done += (samples.len() / channels) as u64;
            progress(done);
            Ok(())
        });
        match decoded {
            Ok(()) => {}
            Err(Stop::Render(error)) => return Err(error),
            Err(Stop::Caller(FeedError::Cancelled)) => return Err(RenderError::Cancelled),
            Err(Stop::Caller(FeedError::Hash(PcmHashError::SampleOutOfRange {
                bits_per_sample,
            }))) => return Err(RenderError::SampleOutOfRange { bits_per_sample }),
            Err(Stop::Caller(FeedError::Hash(error))) => return Err(RenderError::Hash(error)),
            Err(Stop::Caller(FeedError::Sink(source))) => {
                // A write that failed is how a flac that died shows first: its own words
                // explain it better than the broken pipe does.
                encode.finish()?;
                return Err(RenderError::Io {
                    path: out.to_path_buf(),
                    source,
                });
            }
        }
        let fed = hasher.finish().map_err(RenderError::Hash)?;
        encode.finish()?;

        let written = pcm_hash(&staged.0).map_err(RenderError::Verify)?;
        let written_frames = pcm_info(&staged.0).map_err(RenderError::Verify)?.frames;
        if written != fed.hash || written_frames != fed.frames {
            return Err(RenderError::HashMismatch {
                fed: fed.hash,
                fed_frames: fed.frames,
                written,
                written_frames,
            });
        }

        let io = |source| RenderError::Io {
            path: out.to_path_buf(),
            source,
        };
        let size = fs::metadata(&staged.0).map_err(io)?.len();
        File::open(&staged.0)
            .and_then(|file| file.sync_all())
            .map_err(io)?;
        fs::rename(&staged.0, out).map_err(io)?;
        File::open(parent_of(out))
            .and_then(|dir| dir.sync_all())
            .map_err(io)?;
        Ok(Rendered {
            format: shape,
            frames: fed.frames,
            bytes: ByteSize::new(size),
            pcm_hash: fed.hash,
            clamped: 0,
            dithered: 0,
        })
    }
}

/// The directory `out` is in.
fn parent_of(out: &Path) -> &Path {
    out.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// The name the render is written under until it is whole: beside `out`, so that the rename
/// stays within one file system, and never the same twice.
fn staging_path(out: &Path) -> Result<PathBuf, RenderError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = out.file_name().ok_or_else(|| RenderError::NoFileName {
        path: out.to_path_buf(),
    })?;
    Ok(parent_of(out).join(format!(
        ".{}.{}-{}{STAGING_SUFFIX}",
        name.to_string_lossy(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )))
}

/// Remove the temporary files that renders killed before they were whole left in `dir`; how
/// many. Call it when no render is running there (a service starting): it cannot tell a live
/// render's file from an orphan.
pub fn sweep(dir: &Path) -> io::Result<usize> {
    let mut removed = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') && name.ends_with(STAGING_SUFFIX) {
            fs::remove_file(entry.path())?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// The temporary file, removed on drop: after the rename there is nothing left to remove, and on
/// every error and panic the partial file goes.
struct Staged(PathBuf);

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;
    use audio_fixtures::{chunk, le_samples, riff, wav_fmt};
    use lossless_encoder::testing;
    use pretty_assertions::assert_eq;
    use rstest::rstest;
    use tempfile::TempDir;

    fn shape(channels: u8, sample_rate: u32, bits: u8) -> PcmShape {
        PcmShape::new(channels, sample_rate, bits).unwrap()
    }

    /// Deterministic samples that stay within `shape`, and reach both ends of its range.
    fn samples(shape: PcmShape, frames: usize, seed: u32) -> Vec<i32> {
        let (min, max) = sample_range(shape.bits_per_sample());
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        let mut out: Vec<i32> = (0..frames * usize::from(shape.channels()))
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let span = (max - min + 1) as u64;
                (min + (u64::from(state >> 8) * span / (1 << 24)) as i64) as i32
            })
            .collect();
        out[0] = max as i32;
        let last = out.len() - 1;
        out[last] = min as i32;
        out
    }

    /// The raw bytes `flac` takes and gives: signed little-endian, whole bytes per sample.
    fn raw(shape: PcmShape, samples: &[i32]) -> Vec<u8> {
        le_samples(samples, shape.sample_bytes())
    }

    /// A part as the recorder import stores it: a FLAC made by `flac` itself.
    fn part(dir: &Path, name: &str, shape: PcmShape, samples: &[i32]) -> PathBuf {
        let path = dir.join(name);
        let mut flac = Command::new("flac")
            .args([
                "-s",
                "-f",
                "-8",
                "--force-raw-format",
                "--endian=little",
                "--sign=signed",
            ])
            .arg(format!("--channels={}", shape.channels()))
            .arg(format!("--bps={}", shape.bits_per_sample()))
            .arg(format!("--sample-rate={}", shape.sample_rate()))
            .arg("-o")
            .arg(&path)
            .arg("-")
            .stdin(Stdio::piped())
            .spawn()
            .expect("flac on PATH");
        flac.stdin
            .take()
            .unwrap()
            .write_all(&raw(shape, samples))
            .unwrap();
        assert!(flac.wait().unwrap().success());
        path
    }

    /// What `flac` decodes `path` to: the oracle, independent of the code that decodes parts.
    fn decoded(path: &Path) -> Vec<u8> {
        let output = Command::new("flac")
            .args([
                "-d",
                "-s",
                "-c",
                "--force-raw-format",
                "--endian=little",
                "--sign=signed",
            ])
            .arg(path)
            .output()
            .unwrap();
        assert!(output.status.success());
        output.stdout
    }

    fn flac_accepts(path: &Path) {
        let status = Command::new("flac")
            .args(["-t", "-s"])
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success(), "flac -t {}", path.display());
    }

    fn hash_of(shape: PcmShape, samples: &[i32]) -> PcmHash {
        let mut hasher = PcmStreamHasher::new(shape);
        hasher.write_interleaved(samples).unwrap();
        hasher.finish().unwrap().hash
    }

    struct Parts {
        dir: TempDir,
        /// Each part's file and the samples it was made from.
        parts: Vec<(PathBuf, Vec<i32>)>,
        shape: PcmShape,
    }

    impl Parts {
        /// Three parts of different lengths, none a multiple of a FLAC block.
        fn of(shape: PcmShape) -> Self {
            Self::with_frames(shape, &[3_000, 4_609, 777])
        }

        fn with_frames(shape: PcmShape, frames: &[usize]) -> Self {
            Self::from_samples(
                shape,
                frames
                    .iter()
                    .enumerate()
                    .map(|(i, &frames)| samples(shape, frames, i as u32 + 1))
                    .collect(),
            )
        }

        /// One part for each of `parts`.
        fn from_samples(shape: PcmShape, parts: Vec<Vec<i32>>) -> Self {
            let dir = TempDir::new().unwrap();
            let parts = parts
                .into_iter()
                .enumerate()
                .map(|(i, s)| (part(dir.path(), &format!("part{i}.flac"), shape, &s), s))
                .collect();
            Parts { dir, parts, shape }
        }

        fn path(&self, i: usize) -> &Path {
            &self.parts[i].0
        }

        /// The parts as the take store hands them over: with the hash of what is in them.
        fn pairs(&self) -> Vec<(PathBuf, PcmHash)> {
            self.parts
                .iter()
                .map(|(path, s)| (path.clone(), hash_of(self.shape, s)))
                .collect()
        }

        fn plan(&self) -> Plan {
            Plan::of(&self.pairs()).unwrap()
        }

        fn all_samples(&self) -> Vec<i32> {
            self.parts.iter().flat_map(|(_, s)| s.clone()).collect()
        }

        fn frames(&self) -> u64 {
            (self.all_samples().len() / usize::from(self.shape.channels())) as u64
        }

        fn out_dir(&self) -> PathBuf {
            let out = self.dir.path().join("out");
            fs::create_dir_all(&out).unwrap();
            out
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn nothing() -> Vec<String> {
        Vec::new()
    }

    /// Change the 34 bytes of STREAMINFO of the FLAC at `path` (`fLaC`, a block header, then it).
    fn patch_streaminfo(path: &Path, patch: impl FnOnce(&mut [u8])) {
        let mut bytes = fs::read(path).unwrap();
        patch(&mut bytes[8..42]);
        fs::write(path, bytes).unwrap();
    }

    #[rstest]
    #[case::dr40x(shape(2, 96_000, 24))]
    #[case::cd(shape(2, 44_100, 16))]
    #[case::mono(shape(1, 48_000, 24))]
    #[case::eight_bit(shape(2, 22_050, 8))]
    fn the_output_decodes_to_the_parts_concatenated(#[case] format: PcmShape) {
        let parts = Parts::of(format);
        let out = parts.out_dir().join("all.flac");

        let rendered = render(&parts.pairs(), &out).unwrap();

        assert_eq!(rendered.frames, parts.frames());
        assert_eq!(rendered.format, format);
        assert_eq!(rendered.pcm_hash, hash_of(format, &parts.all_samples()));
        assert_eq!(rendered.bytes.bytes(), fs::metadata(&out).unwrap().len());
        assert_eq!(decoded(&out), raw(format, &parts.all_samples()));
        flac_accepts(&out);
        assert_eq!(pcm_hash(&out).unwrap(), rendered.pcm_hash);
        let info = pcm_info(&out).unwrap();
        assert_eq!(info.shape().unwrap(), format);
        assert_eq!(info.frames, parts.frames());
        assert_eq!(names(&parts.out_dir()), ["all.flac"]);
    }

    #[test]
    fn the_plan_knows_the_format_and_the_frames_before_anything_is_decoded() {
        let format = shape(2, 96_000, 24);
        let parts = Parts::of(format);
        let plan = parts.plan();
        assert_eq!(plan.format(), format);
        assert_eq!(plan.frames(), parts.frames());
    }

    #[test]
    fn for_each_block_hands_over_the_parts_samples_in_order() {
        let format = shape(2, 44_100, 16);
        let parts = Parts::of(format);
        let mut seen = Vec::new();

        parts
            .plan()
            .for_each_block(|block| seen.extend_from_slice(block))
            .unwrap();

        assert_eq!(seen, parts.all_samples());
    }

    mod normalize {
        use super::*;
        use playback_primitives::{normalize_gain, Normalize};
        use pretty_assertions::assert_eq;

        const SEED: u64 = 0x5EED;

        /// One part, quiet noise with a single sample at 60% of full scale: the render's peak
        /// is that sample, and no other sample is near it.
        fn peaked(shape: PcmShape) -> Parts {
            let full = 1i64 << (shape.bits_per_sample() - 1);
            let mut s: Vec<i32> = samples(shape, 5_000, 3)
                .iter()
                .map(|s| s >> (shape.bits_per_sample() - 1 - 12))
                .collect();
            s[10] = (full * 6 / 10) as i32;
            Parts::from_samples(shape, vec![s])
        }

        fn peak_at(db: f32) -> Normalize {
            Normalize::peak(db).unwrap()
        }

        fn measured(peak: f64) -> Measurements {
            Measurements::from_sample_peak(peak).unwrap()
        }

        fn render_gain(parts: &Parts, name: &str, gain: Gain, seed: u64) -> (PathBuf, Rendered) {
            let out = parts.out_dir().join(name);
            let rendered = Renderer::new()
                .render_normalized(&parts.plan(), &out, gain, seed)
                .unwrap();
            (out, rendered)
        }

        #[rstest]
        #[case::dr40x(shape(2, 96_000, 24))]
        #[case::cd(shape(2, 44_100, 16))]
        fn measure_finds_the_largest_sample_as_a_fraction_of_full_scale(#[case] format: PcmShape) {
            let parts = Parts::of(format);
            // `samples` reaches both ends of the range: the negative end is full scale.
            assert_eq!(parts.plan().measure().unwrap().sample_peak, 1.0);

            let peaked = peaked(format);
            let measured = peaked.plan().measure().unwrap();
            // The sample is 60% of full scale, to a whole number of LSBs.
            let lsb = 1.0 / full_scale(format.bits_per_sample());
            assert!((measured.sample_peak - 0.6).abs() < lsb, "{measured:?}");
        }

        #[test]
        fn measure_refuses_parts_that_are_not_the_audio_recorded() {
            let parts = Parts::of(shape(2, 44_100, 16));
            let mut pairs = parts.pairs();
            pairs[0].1 = pairs[1].1.clone();
            let plan = Plan::of(&pairs).unwrap();
            assert!(matches!(
                plan.measure(),
                Err(RenderError::PartHashMismatch { .. })
            ));
        }

        #[rstest]
        #[case::dr40x(shape(2, 96_000, 24))]
        #[case::cd(shape(2, 44_100, 16))]
        fn zero_db_is_bit_exact(#[case] format: PcmShape) {
            let parts = Parts::of(format);

            let (out, rendered) = render_gain(&parts, "all.flac", Gain::UNITY, SEED);

            assert_eq!(rendered.pcm_hash, hash_of(format, &parts.all_samples()));
            assert_eq!(decoded(&out), raw(format, &parts.all_samples()));
            assert_eq!(pcm_hash(&out).unwrap(), rendered.pcm_hash);
        }

        #[test]
        fn none_normalizes_to_a_bit_exact_copy() {
            let format = shape(2, 44_100, 16);
            let parts = Parts::of(format);
            let gain = normalize_gain(&parts.plan().measure().unwrap(), Normalize::None);

            let (_, rendered) = render_gain(&parts, "all.flac", gain, SEED);

            assert_eq!(rendered.pcm_hash, hash_of(format, &parts.all_samples()));
            assert_eq!((rendered.clamped, rendered.dithered), (0, 0));
        }

        #[test]
        fn a_render_reports_what_its_gain_stage_clamped_and_dithered() {
            let format = shape(2, 44_100, 16);
            let parts = peaked(format);
            let samples = parts.all_samples().len() as u64;

            // 20 dB is more than the signal can take: its loudest samples are clamped.
            let (_, loud) = render_gain(&parts, "loud.flac", Gain::new(20.0).unwrap(), SEED);
            assert!(loud.clamped > 0);
            assert_eq!(loud.dithered, samples);

            let (_, quiet) = render_gain(&parts, "quiet.flac", Gain::new(-6.0).unwrap(), SEED);
            assert_eq!((quiet.clamped, quiet.dithered), (0, samples));
        }

        #[rstest]
        #[case::dr40x(shape(2, 96_000, 24))]
        #[case::cd(shape(2, 44_100, 16))]
        fn a_quiet_signal_is_boosted_to_within_the_stage_error_of_peak_minus_one(
            #[case] format: PcmShape,
        ) {
            let parts = peaked(format);
            let gain = normalize_gain(&parts.plan().measure().unwrap(), peak_at(-1.0));
            assert!(gain.db() > 0.0, "the signal is quiet: {gain}");

            let (out, rendered) = render_gain(&parts, "all.flac", gain, SEED);

            let output_plan = Plan::of(&[(out, rendered.pcm_hash)]).unwrap();
            let peak = output_plan.measure().unwrap().sample_peak;
            let full = full_scale(format.bits_per_sample());
            let target = 10f64.powf(-1.0 / 20.0);
            // The stage's error is under 1.5 LSB (0.5 of rounding, under 1 of dither), and the
            // peak sample is the only one near the peak: not 1 LSB, whatever the seed gives.
            assert!(
                (peak - target).abs() * full < 1.5,
                "peak {peak} is {} LSB from {target}",
                (peak - target).abs() * full
            );
        }

        #[rstest]
        #[case::dr40x(shape(2, 96_000, 24))]
        #[case::cd(shape(2, 44_100, 16))]
        fn a_hot_signal_renders_bit_exact_whatever_the_target(#[case] format: PcmShape) {
            // `Parts::of` reaches full scale: above every target, so nothing is lowered.
            let parts = Parts::of(format);
            let gain = normalize_gain(&parts.plan().measure().unwrap(), Normalize::default());
            assert_eq!(gain, Gain::UNITY);

            let (out, rendered) = render_gain(&parts, "all.flac", gain, SEED);

            assert_eq!(rendered.pcm_hash, hash_of(format, &parts.all_samples()));
            assert_eq!(rendered.dithered, 0);
            assert_eq!(decoded(&out), raw(format, &parts.all_samples()));
        }

        /// What a gain stage promises whatever the seed: every output is within 1.5 LSB of the
        /// sample times the gain, and a sample at least 2 LSB inside the range is not clamped.
        #[rstest]
        #[case::cd(shape(2, 44_100, 16))]
        #[case::dr40x(shape(2, 96_000, 24))]
        fn every_output_is_within_one_and_a_half_lsb_of_the_scaled_sample(
            #[case] format: PcmShape,
        ) {
            let (min, max) = sample_range(format.bits_per_sample());
            for db in [-20.0, -6.0, -3.0, -0.5, 0.5, 3.0, 6.0] {
                let gain = Gain::new(db).unwrap();
                let factor = gain.linear();
                // Only samples whose scaled value is 2 LSB or more inside the range.
                let inside: Vec<i32> = samples(format, 4_000, 7)
                    .into_iter()
                    .filter(|&s| {
                        let scaled = f64::from(s) * factor;
                        scaled >= (min + 2) as f64 && scaled <= (max - 2) as f64
                    })
                    .collect();
                assert!(
                    inside.len() > 100,
                    "{db} dB leaves {} samples",
                    inside.len()
                );
                for seed in [0, 1, SEED, 0xDEAD_BEEF_CAFE_F00D, u64::MAX] {
                    let mut block = inside.clone();
                    let mut stage = GainStage::new(format, gain, seed);
                    stage.apply(&mut block);
                    for (out, s) in block.iter().zip(&inside) {
                        let error = (f64::from(*out) - f64::from(*s) * factor).abs();
                        assert!(error < 1.5, "{db} dB, seed {seed}: {s} gave {out}");
                    }
                    assert_eq!(stage.clamped(), 0, "{db} dB, seed {seed}");
                }
            }
        }

        #[test]
        fn the_dither_is_pinned_by_its_generator() {
            // SplitMix64's reference outputs for seed 0.
            let mut rng = SplitMix64(0);
            assert_eq!(rng.next_u64(), 0xE220_A839_7B1D_CDAF);
            assert_eq!(rng.next_u64(), 0x6E78_9E6A_A1B9_65F4);
            assert_eq!(rng.next_u64(), 0x06C4_5D18_8009_454F);
            let mut rng = SplitMix64(0);
            let unit = rng.next_unit();
            assert_eq!(
                unit,
                (0xE220_A839_7B1D_CDAFu64 >> 11) as f64 / (1u64 << 53) as f64
            );
            assert!((0.0..1.0).contains(&unit));
        }

        #[test]
        fn the_same_seed_gives_byte_identical_files_and_another_seed_does_not() {
            let parts = peaked(shape(2, 96_000, 24));
            let gain = Gain::new(-4.5).unwrap();

            let (a, _) = render_gain(&parts, "a.flac", gain, SEED);
            let (b, _) = render_gain(&parts, "b.flac", gain, SEED);
            let (c, _) = render_gain(&parts, "c.flac", gain, SEED + 1);

            assert_eq!(fs::read(&a).unwrap(), fs::read(&b).unwrap());
            assert_ne!(fs::read(&a).unwrap(), fs::read(&c).unwrap());
        }

        #[test]
        fn dither_never_runs_at_zero_db_and_always_does_otherwise() {
            let format = shape(2, 44_100, 16);
            let original = samples(format, 100, 1);

            let mut unity = GainStage::new(format, Gain::UNITY, SEED);
            let mut block = original.clone();
            unity.apply(&mut block);
            assert_eq!(block, original);
            assert_eq!(unity.dithered(), 0);

            let mut other = GainStage::new(format, Gain::new(-3.0).unwrap(), SEED);
            let mut block = original.clone();
            other.apply(&mut block);
            assert_eq!(other.dithered(), original.len() as u64);
        }

        #[rstest]
        #[case::sixteen(shape(2, 44_100, 16))]
        #[case::twenty_four(shape(2, 96_000, 24))]
        #[case::eight(shape(1, 22_050, 8))]
        fn the_clamp_is_never_hit_by_a_normalizing_gain(#[case] format: PcmShape) {
            let full = full_scale(format.bits_per_sample());
            let (min, max) = sample_range(format.bits_per_sample());
            for target in [-3.0f32, -1.0, -6.0] {
                for peak in [1.0, 0.9, 0.5, 0.1, 0.01, 0.001] {
                    let gain = normalize_gain(&measured(peak), peak_at(target));
                    let top = (peak * full).round() as i64;
                    // Both signs of the peak (the positive side stops at the range's end).
                    let mut block = vec![top.min(max) as i32, (-top).max(min) as i32, 0];
                    let mut stage = GainStage::new(format, gain, SEED);
                    stage.apply(&mut block);
                    assert_eq!(stage.clamped(), 0, "peak {peak}, target {target}, {gain}");
                }
            }
        }

        #[test]
        fn the_clamp_guards_a_gain_that_does_not_fit() {
            let format = shape(1, 44_100, 16);
            let mut stage = GainStage::new(format, Gain::new(12.0).unwrap(), SEED);
            let mut block = vec![32_767, -32_768, 100];
            stage.apply(&mut block);
            assert_eq!(block[..2], [32_767, -32_768]);
            assert_eq!(stage.clamped(), 2);
        }
    }

    mod watched {
        use super::*;
        use pretty_assertions::assert_eq;
        use std::cell::Cell;
        use std::rc::Rc;

        /// A cancel that says yes from the `n`th time it is asked, and how often it was asked.
        fn cancel_from(n: u32) -> (Rc<Cell<u32>>, impl Fn() -> bool) {
            let asked = Rc::new(Cell::new(0));
            let shared = Rc::clone(&asked);
            (asked, move || {
                shared.set(shared.get() + 1);
                shared.get() >= n
            })
        }

        #[test]
        fn progress_counts_frames_up_to_the_plans_total_and_never_back() {
            let parts = Parts::of(shape(2, 44_100, 16));
            let plan = parts.plan();
            let mut seen = Vec::new();
            Renderer::new()
                .render_normalized_observed(
                    &plan,
                    &parts.out_dir().join("all.flac"),
                    Gain::UNITY,
                    0,
                    &|| false,
                    &mut |done| seen.push(done),
                )
                .unwrap();
            assert!(seen.len() >= 3, "a report per block: {seen:?}");
            assert!(seen.windows(2).all(|w| w[0] < w[1]), "{seen:?}");
            assert_eq!(seen.last(), Some(&plan.frames()));

            let mut measured = Vec::new();
            plan.measure_observed(&|| false, &mut |done| measured.push(done))
                .unwrap();
            assert_eq!(measured, seen);
        }

        #[test]
        fn a_cancel_during_a_render_stops_flac_and_leaves_no_file() {
            let parts = Parts::of(shape(2, 96_000, 24));
            let out_dir = parts.out_dir();
            let out = out_dir.join("all.flac");
            fs::write(&out, b"an earlier render").unwrap();
            let (asked, cancel) = cancel_from(2);
            let mut done = 0;

            let error = Renderer::new()
                .render_normalized_observed(
                    &parts.plan(),
                    &out,
                    Gain::UNITY,
                    0,
                    &cancel,
                    &mut |frames| done = frames,
                )
                .unwrap_err();

            assert!(matches!(error, RenderError::Cancelled), "{error}");
            assert!(!error.is_environment());
            assert_eq!(asked.get(), 2, "it stopped at the first yes");
            assert!(
                done > 0 && done < parts.frames(),
                "stopped part-way: {done}"
            );
            // The earlier file is as it was, and no staging file is left.
            assert_eq!(fs::read(&out).unwrap(), b"an earlier render");
            assert_eq!(names(&out_dir), ["all.flac"]);
        }

        #[test]
        fn a_cancel_during_the_measure_ends_it_part_way() {
            let parts = Parts::of(shape(2, 44_100, 16));
            let (asked, cancel) = cancel_from(2);
            let mut done = 0;
            let error = parts
                .plan()
                .measure_observed(&cancel, &mut |frames| done = frames)
                .unwrap_err();
            assert!(matches!(error, RenderError::Cancelled), "{error}");
            assert_eq!(asked.get(), 2);
            assert!(done > 0 && done < parts.frames());
        }

        #[test]
        fn a_cancel_that_never_says_yes_changes_nothing() {
            let format = shape(2, 44_100, 16);
            let parts = Parts::of(format);
            let out = parts.out_dir().join("all.flac");
            let rendered = Renderer::new()
                .render_normalized_observed(
                    &parts.plan(),
                    &out,
                    Gain::UNITY,
                    0,
                    &|| false,
                    &mut |_| {},
                )
                .unwrap();
            assert_eq!(rendered.pcm_hash, hash_of(format, &parts.all_samples()));
        }
    }

    #[test]
    fn a_render_replaces_an_earlier_one_whole() {
        let format = shape(2, 44_100, 16);
        let parts = Parts::of(format);
        let out = parts.out_dir().join("all.flac");
        fs::write(&out, b"an earlier render").unwrap();

        render(&parts.pairs(), &out).unwrap();

        flac_accepts(&out);
        assert_eq!(names(&parts.out_dir()), ["all.flac"]);
    }

    #[rstest]
    #[case::rate(shape(2, 44_100, 24))]
    #[case::depth(shape(2, 96_000, 16))]
    #[case::channels(shape(1, 96_000, 24))]
    fn parts_of_different_formats_are_refused_before_any_output(#[case] other: PcmShape) {
        let first = shape(2, 96_000, 24);
        let parts = Parts::of(first);
        let odd_samples = samples(other, 100, 9);
        let odd = part(parts.dir.path(), "odd.flac", other, &odd_samples);
        let mut pairs = parts.pairs();
        pairs.insert(2, (odd.clone(), hash_of(other, &odd_samples)));
        let out_dir = parts.out_dir();
        let out = out_dir.join("all.flac");
        fs::write(&out, b"an earlier render").unwrap();

        let error = render(&pairs, &out).unwrap_err();

        match error {
            RenderError::FormatMismatch {
                path,
                expected,
                found,
            } => {
                assert_eq!(path, odd);
                assert_eq!(expected, first);
                assert_eq!(found, other);
            }
            other => panic!("{other}"),
        }
        assert_eq!(fs::read(&out).unwrap(), b"an earlier render");
        assert_eq!(names(&out_dir), ["all.flac"]);
    }

    #[test]
    fn parts_that_are_not_the_audio_recorded_for_them_are_refused() {
        let format = shape(2, 44_100, 16);
        let parts = Parts::of(format);
        let mut pairs = parts.pairs();
        // The first two parts have the same shape, and are swapped.
        let (first, second) = (pairs[0].1.clone(), pairs[1].1.clone());
        pairs[0].1 = second.clone();
        pairs[1].1 = first.clone();
        let out_dir = parts.out_dir();

        let error = render(&pairs, &out_dir.join("all.flac")).unwrap_err();

        match &error {
            RenderError::PartHashMismatch {
                path,
                expected,
                found,
            } => {
                assert_eq!(path, parts.path(0));
                assert_eq!(expected, &second);
                assert_eq!(found, &first);
            }
            other => panic!("{other}"),
        }
        assert!(!error.is_environment());
        assert_eq!(names(&out_dir), nothing());
    }

    #[test]
    fn no_parts_is_an_error() {
        let error = Plan::of(&[]).unwrap_err();
        assert!(matches!(error, RenderError::NoParts), "{error}");
    }

    #[test]
    fn a_part_that_is_not_a_flac_is_refused() {
        let format = shape(2, 44_100, 16);
        let dir = TempDir::new().unwrap();
        let wav = dir.path().join("a.wav");
        let data = [0, 0];
        fs::write(
            &wav,
            riff(&[
                wav_fmt(1, 2, 44_100, 4, 16),
                chunk(b"data", &le_samples(&data, 2)),
            ]),
        )
        .unwrap();

        let error = Plan::of(&[(wav, hash_of(format, &data))]).unwrap_err();

        assert!(matches!(error, RenderError::NotFlac { .. }), "{error}");
    }

    /// A FLAC that is only a STREAMINFO claiming `frames`: all a [`Plan`] reads.
    fn header_only_flac(path: &Path, shape: PcmShape, frames: u64) -> PathBuf {
        let mut bytes = b"fLaC".to_vec();
        bytes.extend([0x80, 0, 0, 34]);
        let mut info = vec![0u8; 34];
        info[0..2].copy_from_slice(&4096u16.to_be_bytes());
        info[2..4].copy_from_slice(&4096u16.to_be_bytes());
        let packed: u64 = (u64::from(shape.sample_rate()) << 44)
            | (u64::from(shape.channels() - 1) << 41)
            | (u64::from(shape.bits_per_sample() - 1) << 36)
            | frames;
        info[10..18].copy_from_slice(&packed.to_be_bytes());
        bytes.extend(info);
        // Something after the metadata, so that there is an audio payload to find; never decoded.
        bytes.extend([0xFF, 0xF8, 0, 0]);
        fs::write(path, bytes).unwrap();
        path.to_path_buf()
    }

    #[test]
    fn a_depth_flac_cannot_take_as_raw_input_is_refused_before_any_output() {
        let format = shape(2, 44_100, 20);
        let dir = TempDir::new().unwrap();
        let p = header_only_flac(&dir.path().join("p.flac"), format, 100);
        let error = Plan::of(&[(p, hash_of(format, &[0, 0]))]).unwrap_err();
        assert!(
            matches!(error, RenderError::UnsupportedDepth { .. }),
            "{error}"
        );
    }

    #[test]
    fn a_part_of_unknown_length_is_refused() {
        let format = shape(2, 44_100, 16);
        let dir = TempDir::new().unwrap();
        let p = header_only_flac(&dir.path().join("p.flac"), format, 0);
        let error = Plan::of(&[(p, hash_of(format, &[0, 0]))]).unwrap_err();
        assert!(
            matches!(error, RenderError::UnknownLength { .. }),
            "{error}"
        );
    }

    #[test]
    fn a_part_that_cannot_be_opened_is_the_machines_error() {
        let format = shape(2, 44_100, 16);
        let error = Plan::of(&[(
            PathBuf::from("/nonexistent/part.flac"),
            hash_of(format, &[0, 0]),
        )])
        .unwrap_err();
        assert!(matches!(error, RenderError::Part { .. }), "{error}");
        assert!(error.is_environment());
    }

    #[test]
    fn a_part_with_fewer_frames_than_its_header_says_is_refused() {
        let format = shape(2, 96_000, 24);
        let parts = Parts::of(format);
        let pairs = parts.pairs();
        // What a part cut at a frame boundary reads like: STREAMINFO claims 10 frames more.
        patch_streaminfo(parts.path(1), |info| {
            let packed = u64::from_be_bytes(info[10..18].try_into().unwrap()) + 10;
            info[10..18].copy_from_slice(&packed.to_be_bytes());
        });
        let out_dir = parts.out_dir();

        let error = render(&pairs, &out_dir.join("all.flac")).unwrap_err();

        match &error {
            RenderError::PartLength {
                path,
                declared,
                decoded,
            } => {
                assert_eq!(path, parts.path(1));
                assert_eq!(*declared, *decoded + 10);
            }
            other => panic!("{other}"),
        }
        assert!(!error.is_environment());
        assert_eq!(names(&out_dir), nothing());
    }

    #[test]
    fn a_corrupt_frame_is_a_decode_error_of_the_part() {
        let format = shape(2, 96_000, 24);
        let parts = Parts::of(format);
        let pairs = parts.pairs();
        let mut bytes = fs::read(parts.path(1)).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0xFF;
        fs::write(parts.path(1), bytes).unwrap();
        let out_dir = parts.out_dir();

        let error = render(&pairs, &out_dir.join("all.flac")).unwrap_err();

        match &error {
            RenderError::Part { path, source } => {
                assert_eq!(path, parts.path(1));
                assert!(matches!(source, PcmHashError::Decode(_)), "{source}");
            }
            other => panic!("{other}"),
        }
        assert!(!error.is_environment());
        assert_eq!(names(&out_dir), nothing());
    }

    #[test]
    fn a_part_whose_stored_md5_is_wrong_is_refused() {
        let format = shape(2, 96_000, 24);
        let parts = Parts::of(format);
        let pairs = parts.pairs();
        patch_streaminfo(parts.path(2), |info| info[18] ^= 0xFF);
        let out_dir = parts.out_dir();

        let error = render(&pairs, &out_dir.join("all.flac")).unwrap_err();

        match &error {
            RenderError::Part { path, source } => {
                assert_eq!(path, parts.path(2));
                assert!(matches!(source, PcmHashError::Md5Mismatch), "{source}");
            }
            other => panic!("{other}"),
        }
        assert!(!error.is_environment());
        assert_eq!(names(&out_dir), nothing());
    }

    #[test]
    fn the_transform_sees_every_sample_once_and_the_checks_hold_for_what_it_leaves() {
        let format = shape(2, 44_100, 16);
        let parts = Parts::of(format);
        let out = parts.out_dir().join("all.flac");
        let mut seen = 0usize;

        let rendered = Renderer::new()
            .render_through(&parts.plan(), &out, |block| {
                seen += block.len();
                for s in block {
                    *s >>= 1;
                }
            })
            .unwrap();

        let all = parts.all_samples();
        assert_eq!(seen, all.len());
        let halved: Vec<i32> = all.iter().map(|s| s >> 1).collect();
        assert_eq!(rendered.pcm_hash, hash_of(format, &halved));
        assert_eq!(decoded(&out), raw(format, &halved));
    }

    #[test]
    fn a_transform_that_leaves_the_depth_is_refused_and_leaves_nothing() {
        let format = shape(2, 44_100, 16);
        let parts = Parts::of(format);
        let out_dir = parts.out_dir();

        let error = Renderer::new()
            .render_through(&parts.plan(), &out_dir.join("all.flac"), |block| {
                for s in block {
                    *s = s.saturating_mul(4);
                }
            })
            .unwrap_err();

        assert!(
            matches!(
                error,
                RenderError::SampleOutOfRange {
                    bits_per_sample: 16
                }
            ),
            "{error}"
        );
        assert_eq!(names(&out_dir), nothing());
    }

    /// A `flac` that makes `decoy` of whatever it is given.
    fn flac_writing(tool_dir: &Path, decoy: &Path) -> PathBuf {
        testing::script(
            tool_dir,
            &format!(
                r#"if [ "$1" = "--version" ]; then echo "flac 1.5.0"; exit 0; fi
while [ $# -gt 0 ]; do if [ "$1" = "-o" ]; then out="$2"; fi; shift; done
cat > /dev/null
cp '{}' "$out""#,
                decoy.display()
            ),
        )
    }

    /// A `flac` that says it is 1.5 and then runs `body`.
    fn flac_doing(tool_dir: &Path, body: &str) -> PathBuf {
        testing::script(
            tool_dir,
            &format!("if [ \"$1\" = \"--version\" ]; then echo \"flac 1.5.0\"; exit 0; fi\n{body}"),
        )
    }

    #[test]
    fn an_encoder_that_writes_other_audio_is_caught_and_its_output_removed() {
        let format = shape(2, 96_000, 24);
        let parts = Parts::of(format);
        // Same shape and length as the render, other samples.
        let decoy = part(
            parts.dir.path(),
            "decoy.flac",
            format,
            &samples(format, parts.frames() as usize, 99),
        );
        let tool_dir = TempDir::new().unwrap();
        let flac = flac_writing(tool_dir.path(), &decoy);
        let out_dir = parts.out_dir();
        let out = out_dir.join("all.flac");
        fs::write(&out, b"an earlier render").unwrap();

        let error = Renderer::with_encoder(Encoder::with_flac_binary(flac))
            .render(&parts.plan(), &out)
            .unwrap_err();

        match error {
            RenderError::HashMismatch {
                fed,
                written,
                fed_frames,
                written_frames,
            } => {
                assert_eq!(fed, hash_of(format, &parts.all_samples()));
                assert_eq!(written, pcm_hash(&decoy).unwrap());
                assert_eq!(fed_frames, written_frames);
            }
            other => panic!("{other}"),
        }
        assert_eq!(names(&out_dir), ["all.flac"]);
        assert_eq!(fs::read(&out).unwrap(), b"an earlier render");
    }

    #[test]
    fn an_encoder_that_writes_a_file_of_the_wrong_length_is_caught() {
        let format = shape(2, 44_100, 16);
        let parts = Parts::of(format);
        let short = part(
            parts.dir.path(),
            "short.flac",
            format,
            &samples(format, 10, 5),
        );
        let tool_dir = TempDir::new().unwrap();
        let flac = flac_writing(tool_dir.path(), &short);
        let out_dir = parts.out_dir();

        let error = Renderer::with_encoder(Encoder::with_flac_binary(flac))
            .render(&parts.plan(), &out_dir.join("all.flac"))
            .unwrap_err();

        assert!(matches!(error, RenderError::HashMismatch { .. }), "{error}");
        assert_eq!(names(&out_dir), nothing());
    }

    #[test]
    fn a_missing_flac_is_an_environment_error_and_leaves_nothing() {
        let format = shape(2, 44_100, 16);
        let parts = Parts::of(format);
        let out_dir = parts.out_dir();

        let error = Renderer::with_encoder(Encoder::with_flac_binary("/nonexistent/flac"))
            .render(&parts.plan(), &out_dir.join("all.flac"))
            .unwrap_err();

        assert!(matches!(error, RenderError::Encoder(_)), "{error}");
        assert!(error.is_environment());
        assert_eq!(names(&out_dir), nothing());
    }

    #[test]
    fn an_encoder_that_reads_everything_and_then_fails_is_reported_when_it_is_finished() {
        let format = shape(2, 44_100, 16);
        let parts = Parts::of(format);
        let tool_dir = TempDir::new().unwrap();
        let flac = flac_doing(
            tool_dir.path(),
            "cat > /dev/null\necho \"ERROR: out of ideas\" >&2\nexit 1",
        );
        let out_dir = parts.out_dir();

        let error = Renderer::with_encoder(Encoder::with_flac_binary(flac))
            .render(&parts.plan(), &out_dir.join("all.flac"))
            .unwrap_err();

        assert!(matches!(error, RenderError::Encoder(_)), "{error}");
        assert!(error.to_string().contains("out of ideas"), "{error}");
        assert!(!error.is_environment());
        assert_eq!(names(&out_dir), nothing());
    }

    /// 160 kB of raw PCM, more than a pipe holds: an encoder that stops reading must make a
    /// write fail.
    fn parts_larger_than_a_pipe() -> Parts {
        Parts::with_frames(shape(2, 44_100, 16), &[20_000, 20_000])
    }

    #[test]
    fn an_encoder_that_stops_reading_and_fails_is_reported_by_its_own_words() {
        let parts = parts_larger_than_a_pipe();
        let tool_dir = TempDir::new().unwrap();
        let flac = flac_doing(
            tool_dir.path(),
            "head -c 1 > /dev/null\necho \"ERROR: gave up\" >&2\nexit 1",
        );
        let out_dir = parts.out_dir();

        let error = Renderer::with_encoder(Encoder::with_flac_binary(flac))
            .render(&parts.plan(), &out_dir.join("all.flac"))
            .unwrap_err();

        assert!(matches!(error, RenderError::Encoder(_)), "{error}");
        assert!(error.to_string().contains("gave up"), "{error}");
        assert_eq!(names(&out_dir), nothing());
    }

    #[test]
    fn an_encoder_that_stops_reading_but_says_it_succeeded_is_an_io_error() {
        let parts = parts_larger_than_a_pipe();
        let tool_dir = TempDir::new().unwrap();
        let flac = flac_doing(tool_dir.path(), "head -c 1 > /dev/null\nexit 0");
        let out_dir = parts.out_dir();
        let out = out_dir.join("all.flac");

        let error = Renderer::with_encoder(Encoder::with_flac_binary(flac))
            .render(&parts.plan(), &out)
            .unwrap_err();

        match &error {
            RenderError::Io { path, .. } => assert_eq!(path, &out),
            other => panic!("{other}"),
        }
        assert!(error.is_environment());
        assert_eq!(names(&out_dir), nothing());
    }

    #[test]
    fn an_output_without_a_file_name_is_refused_before_any_work() {
        let parts = Parts::of(shape(2, 44_100, 16));
        let error = Renderer::new()
            .render(&parts.plan(), Path::new("/"))
            .unwrap_err();
        assert!(matches!(error, RenderError::NoFileName { .. }), "{error}");
    }

    #[test]
    fn sweep_removes_the_staging_files_of_killed_renders_and_nothing_else() {
        let dir = TempDir::new().unwrap();
        for name in [
            ".a.flac.123-0.rendering",
            ".b.flac.9-4.rendering",
            "a.flac",
            ".hidden",
            "notes.rendering",
        ] {
            fs::write(dir.path().join(name), b"x").unwrap();
        }

        assert_eq!(sweep(dir.path()).unwrap(), 2);

        assert_eq!(names(dir.path()), [".hidden", "a.flac", "notes.rendering"]);
        assert_eq!(sweep(dir.path()).unwrap(), 0);
    }
}
