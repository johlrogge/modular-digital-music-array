//! The shape of the stream (`PcmFormat`) and the size a part may reach (`PartCap`).

use crate::error::WavPartsError;
use crate::header::HEADER_LEN;
use serde::{Deserialize, Serialize};

/// The Tascam DR-40X's split size: a part holds this many data bytes at most.
pub const DEFAULT_PART_CAP: u64 = 2_146_404_096;

/// The most channels a part may have: keeps the `fmt ` block align inside a `u16`.
const MAX_CHANNELS: u16 = 64;

/// The highest rate: with the most channels and bits, `rate * block_align` (the `fmt ` byte
/// rate) still fits a `u32`.
const MAX_RATE: u32 = 768_000;

/// Integer PCM: 16, 24 or 32 bits per sample, interleaved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "RawPcmFormat")]
pub struct PcmFormat {
    rate: u32,
    channels: u16,
    bits: u16,
}

#[derive(Deserialize)]
struct RawPcmFormat {
    rate: u32,
    channels: u16,
    bits: u16,
}

impl TryFrom<RawPcmFormat> for PcmFormat {
    type Error = WavPartsError;
    fn try_from(raw: RawPcmFormat) -> Result<Self, Self::Error> {
        PcmFormat::new(raw.rate, raw.channels, raw.bits)
    }
}

impl PcmFormat {
    pub fn new(rate: u32, channels: u16, bits: u16) -> Result<Self, WavPartsError> {
        if rate == 0 || rate > MAX_RATE {
            return Err(WavPartsError::InvalidFormat(format!(
                "{rate} Hz (1 to {MAX_RATE} supported)"
            )));
        }
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(WavPartsError::InvalidFormat(format!(
                "{channels} channels (1 to {MAX_CHANNELS} supported)"
            )));
        }
        if !matches!(bits, 16 | 24 | 32) {
            return Err(WavPartsError::InvalidFormat(format!(
                "{bits} bits (16, 24 and 32 supported)"
            )));
        }
        Ok(Self {
            rate,
            channels,
            bits,
        })
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn bits(&self) -> u16 {
        self.bits
    }

    /// Bytes of one frame: a sample of every channel.
    pub fn frame_bytes(&self) -> u64 {
        u64::from(self.channels) * u64::from(self.bits / 8)
    }
}

/// The most data bytes of one part. The part is cut at the last whole frame within it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PartCap(u64);

impl Default for PartCap {
    fn default() -> Self {
        Self(DEFAULT_PART_CAP)
    }
}

impl PartCap {
    pub fn new(data_bytes: u64) -> Self {
        Self(data_bytes)
    }

    pub fn data_bytes(&self) -> u64 {
        self.0
    }

    /// The cut for `format`: the cap rounded down to whole frames. Fails if not one frame
    /// fits, or the part's RIFF size would overflow its `u32` field.
    pub fn cut_for(&self, format: PcmFormat) -> Result<u64, WavPartsError> {
        let frame = format.frame_bytes();
        let cut = self.0 / frame * frame;
        if cut == 0 {
            return Err(WavPartsError::CapTooSmall {
                cap: self.0,
                frame_bytes: frame,
            });
        }
        // Header, data, and a possible pad byte must stay below the u32 RIFF size.
        if cut + HEADER_LEN + 1 > u64::from(u32::MAX) {
            return Err(WavPartsError::CapTooLarge(self.0));
        }
        Ok(cut)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_bytes_follow_channels_and_depth() {
        assert_eq!(PcmFormat::new(48_000, 2, 16).unwrap().frame_bytes(), 4);
        assert_eq!(PcmFormat::new(96_000, 2, 24).unwrap().frame_bytes(), 6);
        assert_eq!(PcmFormat::new(44_100, 1, 32).unwrap().frame_bytes(), 4);
    }

    #[test]
    fn unsupported_formats_are_refused() {
        assert!(PcmFormat::new(0, 2, 16).is_err());
        assert!(PcmFormat::new(48_000, 0, 16).is_err());
        assert!(PcmFormat::new(48_000, 2, 20).is_err());
        assert!(PcmFormat::new(48_000, 65, 16).is_err());
    }

    #[test]
    fn the_default_cap_is_the_tascams_split() {
        assert_eq!(PartCap::default().data_bytes(), 2_146_404_096);
        let dr40x = PcmFormat::new(96_000, 2, 24).unwrap();
        assert_eq!(PartCap::default().cut_for(dr40x).unwrap(), 2_146_404_096);
    }

    #[test]
    fn the_cut_rounds_down_to_whole_frames() {
        let stereo16 = PcmFormat::new(48_000, 2, 16).unwrap();
        assert_eq!(PartCap::new(22).cut_for(stereo16).unwrap(), 20);
        assert_eq!(PartCap::new(23).cut_for(stereo16).unwrap(), 20);
        assert_eq!(PartCap::new(24).cut_for(stereo16).unwrap(), 24);
    }

    #[test]
    fn a_rate_beyond_768_khz_is_refused_so_the_byte_rate_cannot_overflow() {
        assert!(PcmFormat::new(768_000, 64, 32).is_ok());
        assert!(PcmFormat::new(768_001, 2, 16).is_err());
        assert!(PcmFormat::new(u32::MAX, 64, 32).is_err());
        let json = r#"{"rate":4294967295,"channels":64,"bits":32}"#;
        assert!(serde_json::from_str::<PcmFormat>(json).is_err());
    }

    #[test]
    fn a_cap_below_one_frame_is_refused() {
        let stereo24 = PcmFormat::new(48_000, 2, 24).unwrap();
        assert!(matches!(
            PartCap::new(5).cut_for(stereo24),
            Err(WavPartsError::CapTooSmall { .. })
        ));
        assert!(PartCap::new(0).cut_for(stereo24).is_err());
    }

    #[test]
    fn a_cap_that_overflows_the_riff_size_is_refused() {
        let stereo16 = PcmFormat::new(48_000, 2, 16).unwrap();
        assert!(matches!(
            PartCap::new(u64::from(u32::MAX)).cut_for(stereo16),
            Err(WavPartsError::CapTooLarge(_))
        ));
    }
}
