//! What is recorded from what a device offers (#177 design §4), and how the stream is laid out.

use capture_protocol::{CaptureError, InputName, Offered, SampleBits, SampleFormat};
use std::num::NonZeroU32;
use wav_parts::PcmFormat;

/// The default rate is the highest the device offers up to this.
const DEFAULT_RATE_CEILING: u32 = 96_000;

/// What `choose_format` picked: the rate, and the sample format the device is opened with. The
/// file's depth follows from the sample format (`SampleFormat::bits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chosen {
    pub rate: u32,
    pub sample: SampleFormat,
}

fn unsupported(message: String) -> CaptureError {
    CaptureError::UnsupportedFormat { message }
}

/// The sample formats that record at `bits`, best first. A 24-bit device format in 3 bytes is
/// the file's own layout; one in 4 bytes is repacked.
fn formats_at(bits: SampleBits) -> &'static [SampleFormat] {
    match bits {
        SampleBits::B16 => &[SampleFormat::S16Le],
        SampleBits::B24 => &[SampleFormat::S24Le, SampleFormat::S24In32Le],
        SampleBits::B32 => &[SampleFormat::S32Le],
    }
}

/// Choose the rate and format to record: the request where given and offered, else the highest
/// offered rate up to 96 kHz (the lowest, if all are above) and the deepest offered depth. A
/// request the device does not offer is refused, never approximated. Float and big-endian
/// formats are not recorded (the file is integer PCM, bit for bit what the device delivers).
pub fn choose_format(
    offered: &Offered,
    rate: Option<NonZeroU32>,
    bits: Option<SampleBits>,
) -> Result<Chosen, CaptureError> {
    let mut rates: Vec<u32> = offered.rates.iter().copied().filter(|r| *r > 0).collect();
    rates.sort_unstable();
    rates.dedup();
    let rates_text = || {
        rates
            .iter()
            .map(|r| format!("{r} Hz"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let rate = match rate {
        Some(wanted) if rates.contains(&wanted.get()) => wanted.get(),
        Some(wanted) => {
            return Err(unsupported(format!(
                "the input does not offer {wanted} Hz (it offers {})",
                rates_text()
            )))
        }
        None => rates
            .iter()
            .copied()
            .rfind(|r| *r <= DEFAULT_RATE_CEILING)
            .or_else(|| rates.first().copied())
            .ok_or_else(|| unsupported("the input offers no rate".to_string()))?,
    };

    let sample_at = |depth: SampleBits| {
        formats_at(depth)
            .iter()
            .copied()
            .find(|format| offered.formats.contains(format))
    };
    let depth = match bits {
        Some(wanted) if sample_at(wanted).is_some() => wanted,
        Some(wanted) => {
            let have: Vec<String> = SampleBits::ALL
                .into_iter()
                .filter(|depth| sample_at(*depth).is_some())
                .map(|depth| format!("{depth}"))
                .collect();
            return Err(unsupported(if have.is_empty() {
                format!("the input offers no integer format, so not {wanted} bits")
            } else {
                format!(
                    "the input does not offer {wanted} bits (it offers {})",
                    have.join(", ")
                )
            }));
        }
        None => SampleBits::ALL
            .into_iter()
            .rev()
            .find(|depth| sample_at(*depth).is_some())
            .ok_or_else(|| {
                unsupported(
                    "the input offers no integer PCM format (16, 24 or 32 bits)".to_string(),
                )
            })?,
    };
    let sample = sample_at(depth).ok_or_else(|| unsupported("no format".to_string()))?;
    Ok(Chosen { rate, sample })
}

/// The shape of a stream as the device delivers it, and so of the ring and the repack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    rate: NonZeroU32,
    channels: u16,
    sample: SampleFormat,
    /// The depth of the file, and the bytes of a device sample: from the format.
    bits: SampleBits,
    device_bytes: u16,
}

impl Layout {
    /// `sample` must be one that can be recorded.
    pub fn new(rate: u32, channels: u16, sample: SampleFormat) -> Result<Self, CaptureError> {
        let (Some(bits), Some(device_bytes)) = (sample.bits(), sample.device_bytes()) else {
            return Err(unsupported(format!("{sample:?} is not recorded")));
        };
        let rate = NonZeroU32::new(rate).ok_or_else(|| unsupported("a rate of 0".to_string()))?;
        if channels == 0 {
            return Err(unsupported("no channels".to_string()));
        }
        Ok(Self {
            rate,
            channels,
            sample,
            bits,
            device_bytes,
        })
    }

    pub fn rate(&self) -> NonZeroU32 {
        self.rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn sample(&self) -> SampleFormat {
        self.sample
    }

    pub fn bits(&self) -> SampleBits {
        self.bits
    }

    /// Bytes of one frame as the device delivers it.
    pub fn device_frame_bytes(&self) -> usize {
        usize::from(self.channels) * usize::from(self.device_bytes)
    }

    /// Bytes of one frame in the file.
    pub fn file_frame_bytes(&self) -> usize {
        usize::from(self.channels) * usize::from(self.bits.bytes())
    }

    pub fn pcm_format(&self) -> Result<PcmFormat, CaptureError> {
        PcmFormat::new(self.rate.get(), self.channels, self.bits.bits()).map_err(|e| {
            CaptureError::Failed {
                message: e.to_string(),
            }
        })
    }

    pub fn stream_format(&self) -> capture_protocol::StreamFormat {
        capture_protocol::StreamFormat {
            rate: self.rate,
            channels: self.channels,
            bits: self.bits,
        }
    }
}

/// What opening an input needs to know: which, and as what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSpec {
    pub device: InputName,
    pub layout: Layout,
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use SampleFormat::*;

    fn offered(rates: &[u32], formats: &[SampleFormat]) -> Offered {
        Offered {
            rates: rates.to_vec(),
            formats: formats.to_vec(),
        }
    }

    fn hz(rate: u32) -> Option<NonZeroU32> {
        NonZeroU32::new(rate)
    }

    #[test]
    fn the_tascam_offers_48k_in_three_byte_24_bit_and_that_is_what_is_recorded() {
        let tascam = offered(&[48_000], &[S24Le]);
        let chosen = choose_format(&tascam, None, None).unwrap();
        assert_eq!(
            chosen,
            Chosen {
                rate: 48_000,
                sample: S24Le
            }
        );
        assert_eq!(chosen.sample.bits(), Some(SampleBits::B24));
        assert_eq!(
            choose_format(&tascam, hz(48_000), Some(SampleBits::B24)).unwrap(),
            chosen
        );
        for refused in [
            choose_format(&tascam, hz(96_000), None),
            choose_format(&tascam, None, Some(SampleBits::B16)),
            choose_format(&tascam, None, Some(SampleBits::B32)),
        ] {
            assert!(matches!(
                refused,
                Err(CaptureError::UnsupportedFormat { .. })
            ));
        }
    }

    #[test]
    fn a_multi_rate_device_defaults_to_its_highest_rate_up_to_96k_and_deepest_format() {
        let device = offered(
            &[44_100, 48_000, 96_000, 192_000],
            &[S16Le, S24In32Le, S32Le],
        );
        assert_eq!(
            choose_format(&device, None, None).unwrap(),
            Chosen {
                rate: 96_000,
                sample: S32Le
            }
        );
        assert_eq!(
            choose_format(&device, hz(44_100), Some(SampleBits::B24)).unwrap(),
            Chosen {
                rate: 44_100,
                sample: S24In32Le
            }
        );
        assert_eq!(
            choose_format(&device, hz(192_000), Some(SampleBits::B16)).unwrap(),
            Chosen {
                rate: 192_000,
                sample: S16Le
            }
        );
        let error = choose_format(&device, hz(88_200), None).unwrap_err();
        assert!(error.to_string().contains("88200 Hz"), "{error}");
    }

    #[test]
    fn a_device_above_96k_only_defaults_to_its_lowest_rate() {
        let device = offered(&[192_000, 384_000], &[S32Le]);
        assert_eq!(choose_format(&device, None, None).unwrap().rate, 192_000);
    }

    #[test]
    fn three_byte_24_bit_is_preferred_over_the_repacked_one() {
        let device = offered(&[48_000], &[S24In32Le, S24Le]);
        assert_eq!(
            choose_format(&device, None, Some(SampleBits::B24))
                .unwrap()
                .sample,
            S24Le
        );
    }

    #[test]
    fn float_and_unknown_formats_are_refused() {
        let float_only = offered(&[48_000], &[F32Le, Other]);
        for bits in [None, Some(SampleBits::B24), Some(SampleBits::B32)] {
            let error = choose_format(&float_only, None, bits).unwrap_err();
            assert!(
                matches!(error, CaptureError::UnsupportedFormat { .. }),
                "{error}"
            );
        }
        assert!(choose_format(&offered(&[], &[S16Le]), None, None).is_err());
    }

    #[test]
    fn a_layout_knows_the_frame_in_the_device_and_in_the_file() {
        let repacked = Layout::new(48_000, 2, S24In32Le).unwrap();
        assert_eq!(repacked.device_frame_bytes(), 8);
        assert_eq!(repacked.file_frame_bytes(), 6);
        assert_eq!(repacked.bits(), SampleBits::B24);
        let plain = Layout::new(48_000, 2, S24Le).unwrap();
        assert_eq!(
            (plain.device_frame_bytes(), plain.file_frame_bytes()),
            (6, 6)
        );
        assert!(Layout::new(48_000, 2, F32Le).is_err());
        assert!(Layout::new(0, 2, S16Le).is_err());
        assert!(Layout::new(48_000, 0, S16Le).is_err());
    }
}
