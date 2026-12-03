//! The shape of a PCM stream, validated once, and the PcmHash of samples a caller produces.

use std::fmt;

use music_primitives::PcmHash;

use super::{Channels, PcmHashError, PcmHasher, PcmInfo, SampleRate, StoredBits};
use crate::Container;

/// Channels, sample rate and bit depth of a stream, inside PcmHash's scope: mono or stereo, a
/// non-zero rate, 1 to 32 bits. A value of this type is known to be hashable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmShape {
    channels: Channels,
    rate: SampleRate,
    bits: StoredBits,
}

impl PcmShape {
    /// A refusal is worded as a FLAC's: the container a render is made of.
    pub fn new(channels: u8, sample_rate: u32, bits_per_sample: u8) -> Result<Self, PcmHashError> {
        Self::of(Container::Flac, channels, sample_rate, bits_per_sample)
    }

    fn of(
        container: Container,
        channels: u8,
        sample_rate: u32,
        bits_per_sample: u8,
    ) -> Result<Self, PcmHashError> {
        Ok(PcmShape {
            channels: Channels::from_field(u32::from(channels), container)?,
            rate: SampleRate::new(sample_rate)
                .ok_or_else(|| PcmHashError::malformed(container, "zero sample rate"))?,
            bits: StoredBits::new(bits_per_sample)
                .ok_or(PcmHashError::Decode("bad bits per sample"))?,
        })
    }

    pub fn channels(self) -> u8 {
        self.channels.count() as u8
    }

    pub fn sample_rate(self) -> u32 {
        self.rate.get()
    }

    pub fn bits_per_sample(self) -> u8 {
        self.bits.get()
    }

    /// Bytes of a sample stored as whole bytes: `ceil(bits / 8)`.
    pub fn sample_bytes(self) -> usize {
        self.bits.bytes()
    }

    /// Whether `sample` is representable as a signed sample of this bit depth.
    pub fn contains(self, sample: i32) -> bool {
        self.bits.fits(sample)
    }
}

impl fmt::Display for PcmShape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ch, {} Hz, {}-bit",
            self.channels(),
            self.sample_rate(),
            self.bits_per_sample()
        )
    }
}

impl PcmInfo {
    /// The shape of the stream, when it is inside PcmHash's scope.
    pub fn shape(&self) -> Result<PcmShape, PcmHashError> {
        PcmShape::of(
            self.container,
            self.channels,
            self.sample_rate,
            self.bits_per_sample,
        )
    }
}

/// The PcmHash of samples a caller produces (a render), as they are produced.
pub struct PcmStreamHasher {
    hasher: PcmHasher,
    shape: PcmShape,
}

/// What [`PcmStreamHasher::finish`] says of the samples it was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamDigest {
    pub hash: PcmHash,
    pub frames: u64,
}

impl PcmStreamHasher {
    pub fn new(shape: PcmShape) -> Self {
        PcmStreamHasher {
            hasher: PcmHasher::new(shape.channels, shape.rate, shape.bits),
            shape,
        }
    }

    /// Interleaved samples, right-justified. A sample outside the bit depth is an error and
    /// none of `samples` is hashed.
    pub fn write_interleaved(&mut self, samples: &[i32]) -> Result<(), PcmHashError> {
        if samples.iter().any(|&s| !self.shape.contains(s)) {
            return Err(PcmHashError::SampleOutOfRange {
                bits_per_sample: self.shape.bits_per_sample(),
            });
        }
        self.hasher.write_interleaved(samples);
        Ok(())
    }

    /// Fails when the samples end inside a frame.
    pub fn finish(self) -> Result<StreamDigest, PcmHashError> {
        let digest = self.hasher.finish()?;
        Ok(StreamDigest {
            hash: digest.hash,
            frames: digest.frames,
        })
    }
}
