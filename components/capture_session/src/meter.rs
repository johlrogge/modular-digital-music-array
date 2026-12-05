//! The audio between the ring and the file: repacking 24-bit samples that a device delivers in
//! 4 bytes, and the meters (peak of each channel, samples at full scale).

use capture_protocol::{SampleBits, SampleFormat};

/// Copy `input` (whole device frames) to `out` in the file's layout; the bytes written.
/// `out` must hold the repacked bytes (3 of every 4 for a 24-bit sample in 4 bytes, else as
/// many as `input`). No allocation.
///
/// A 24-bit sample in 4 bytes (`S24_32LE`) keeps its value in the low 3 bytes, which are the
/// ones written. Everything else is already the file's layout.
pub fn repack(sample: SampleFormat, input: &[u8], out: &mut [u8]) -> usize {
    match sample {
        SampleFormat::S24In32Le => {
            let mut written = 0;
            for word in input.as_chunks::<4>().0 {
                out[written..written + 3].copy_from_slice(&word[..3]);
                written += 3;
            }
            written
        }
        _ => {
            out[..input.len()].copy_from_slice(input);
            input.len()
        }
    }
}

/// Peak and clips of the samples written, per channel.
#[derive(Debug, Clone)]
pub struct Meters {
    channels: usize,
    bits: SampleBits,
    /// The largest magnitude seen, per channel, in sample units.
    peaks: Vec<i64>,
    clips: u64,
}

impl Meters {
    pub fn new(channels: u16, bits: SampleBits) -> Self {
        Self {
            channels: usize::from(channels),
            bits,
            peaks: vec![0; usize::from(channels)],
            clips: 0,
        }
    }

    fn sample(&self, bytes: &[u8]) -> i64 {
        match self.bits {
            SampleBits::B16 => i64::from(i16::from_le_bytes([bytes[0], bytes[1]])),
            SampleBits::B24 => {
                let sign = if bytes[2] & 0x80 != 0 { 0xFF } else { 0 };
                i64::from(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], sign]))
            }
            SampleBits::B32 => {
                i64::from(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            }
        }
    }

    fn full_scale(&self) -> i64 {
        1i64 << (self.bits.bits() - 1)
    }

    /// Account for `data`: whole frames of the file's layout, interleaved.
    pub fn update(&mut self, data: &[u8]) {
        let width = usize::from(self.bits.bytes());
        let full = self.full_scale();
        for (n, bytes) in data.chunks_exact(width).enumerate() {
            let value = self.sample(bytes);
            let channel = n % self.channels;
            self.peaks[channel] = self.peaks[channel].max(value.abs());
            // A sample at either end of the range: what a converter that clipped delivers.
            if value == full - 1 || value == -full {
                self.clips += 1;
            }
        }
    }

    /// The peak of each channel, linear: 1.0 is full scale.
    pub fn peaks(&self) -> Vec<f32> {
        let full = self.full_scale() as f64;
        self.peaks
            .iter()
            .map(|magnitude| (*magnitude as f64 / full) as f32)
            .collect()
    }

    pub fn clips(&self) -> u64 {
        self.clips
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_24_bit_sample_in_4_bytes_is_written_as_its_low_3_bytes() {
        let input = [1, 2, 3, 0xFF, 4, 5, 6, 0x00, 7, 8, 9, 0x7F];
        let mut out = [0u8; 12];
        let n = repack(SampleFormat::S24In32Le, &input, &mut out);
        assert_eq!(&out[..n], &[1, 2, 3, 4, 5, 6, 7, 8, 9]);
    }

    #[test]
    fn every_other_format_is_copied_as_it_is() {
        let input = [1, 2, 3, 4, 5, 6];
        for format in [
            SampleFormat::S16Le,
            SampleFormat::S24Le,
            SampleFormat::S32Le,
        ] {
            let mut out = [0u8; 8];
            let n = repack(format, &input, &mut out);
            assert_eq!(&out[..n], &input);
        }
    }

    #[test]
    fn peaks_are_per_channel_and_clips_are_samples_at_the_ends_of_the_range() {
        let mut meters = Meters::new(2, SampleBits::B16);
        // Channel 0: 100, -200, 32767 (clip). Channel 1: 0, -32768 (clip), 50.
        let samples: [i16; 6] = [100, 0, -200, -32768, 32767, 50];
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        meters.update(&data);
        assert_eq!(meters.clips(), 2);
        let peaks = meters.peaks();
        assert_eq!(peaks[0], 32767.0 / 32768.0);
        assert_eq!(peaks[1], 1.0);
    }

    #[test]
    fn a_24_bit_sample_is_sign_extended() {
        let mut meters = Meters::new(1, SampleBits::B24);
        // -1 and +1 in 24 bits, and the most negative value (a clip).
        meters.update(&[0xFF, 0xFF, 0xFF, 0x01, 0x00, 0x00, 0x00, 0x00, 0x80]);
        assert_eq!(meters.clips(), 1);
        assert_eq!(meters.peaks(), [1.0]);
        let mut quiet = Meters::new(1, SampleBits::B24);
        quiet.update(&[0xFF, 0xFF, 0xFF]);
        assert_eq!(quiet.peaks(), [1.0 / 8_388_608.0]);
        assert_eq!(quiet.clips(), 0);
    }

    #[test]
    fn a_32_bit_sample_peaks_and_clips() {
        let mut meters = Meters::new(1, SampleBits::B32);
        let data: Vec<u8> = [i32::MAX, 5, i32::MIN]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        meters.update(&data);
        assert_eq!(meters.clips(), 2);
        assert_eq!(meters.peaks(), [1.0]);
    }

    #[test]
    fn silence_has_no_peak() {
        let mut meters = Meters::new(2, SampleBits::B16);
        meters.update(&[0; 8]);
        assert_eq!(meters.peaks(), [0.0, 0.0]);
        assert_eq!(meters.clips(), 0);
    }
}
