//! Generated WAV files for tests, built in memory like [`super::AiffBuilder`].
//!
//! ```ignore
//! let bytes = WavBuilder::new()           // 1 s stereo 16-bit 44.1 kHz tone
//!     .rate(96_000)
//!     .bits(24)
//!     .frames(20_000)
//!     .chunk(b"bext", bext_payload())
//!     .build();
//! ```
//!
//! Chunk layout of the output: the [`WavBuilder::leading_chunk`] chunks (where a
//! broadcast WAV has `bext`, `JUNK` or `iXML`), `fmt `, the [`WavBuilder::chunk`]
//! chunks, `data`, then the [`WavBuilder::trailing_chunk`] chunks, in the order
//! they were added. Odd-length payloads get their pad byte.

use crate::{chunk, chunk_sized, le_samples, riff, wav_fmt, wav_fmt_ext};

/// The `fmt ` chunk's format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WavFormat {
    /// Integer PCM (format tag 1).
    Pcm,
    /// IEEE float (format tag 3). A refusal case; use 32 bits.
    Float,
    /// WAVE_FORMAT_EXTENSIBLE (tag 0xFFFE). `valid_bits` is how many bits of the
    /// container carry the sample; `subformat` is the first word of the SubFormat
    /// GUID (1 for PCM, 3 for float).
    Extensible { valid_bits: u16, subformat: u32 },
}

#[derive(Debug, Clone)]
pub struct WavBuilder {
    format: WavFormat,
    channels: u16,
    rate: u32,
    bits: u16,
    container_bytes: Option<u16>,
    block_align: Option<u16>,
    frames: Option<u32>,
    data: Option<Vec<u8>>,
    claimed_data_len: Option<u32>,
    with_fmt: bool,
    with_data: bool,
    before_fmt: Vec<Vec<u8>>,
    before_data: Vec<Vec<u8>>,
    after_data: Vec<Vec<u8>>,
}

impl Default for WavBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl WavBuilder {
    /// One second of a 440 Hz stereo tone, 16-bit, 44.1 kHz, integer PCM.
    pub fn new() -> Self {
        WavBuilder {
            format: WavFormat::Pcm,
            channels: 2,
            rate: 44_100,
            bits: 16,
            container_bytes: None,
            block_align: None,
            frames: None,
            data: None,
            claimed_data_len: None,
            with_fmt: true,
            with_data: true,
            before_fmt: Vec::new(),
            before_data: Vec::new(),
            after_data: Vec::new(),
        }
    }

    pub fn format(mut self, format: WavFormat) -> Self {
        self.format = format;
        self
    }

    pub fn channels(mut self, channels: u16) -> Self {
        assert!(channels > 0);
        self.channels = channels;
        self
    }

    pub fn rate(mut self, rate: u32) -> Self {
        self.rate = rate;
        self
    }

    /// The `fmt ` bits per sample, 1..=32. Also the depth of the generated
    /// samples, unless an EXTENSIBLE format names fewer valid bits.
    pub fn bits(mut self, bits: u16) -> Self {
        assert!((1..=32).contains(&bits));
        self.bits = bits;
        self
    }

    /// Bytes each sample occupies in `data`; the default is `ceil(bits / 8)`.
    pub fn container_bytes(mut self, bytes: u16) -> Self {
        assert!((1..=4).contains(&bytes));
        self.container_bytes = Some(bytes);
        self
    }

    /// The `fmt ` block align field; the default is channels times container bytes.
    pub fn block_align(mut self, block_align: u16) -> Self {
        self.block_align = Some(block_align);
        self
    }

    /// Sample frames; the default is one second (`rate` frames).
    pub fn frames(mut self, frames: u32) -> Self {
        self.frames = Some(frames);
        self
    }

    /// These exact bytes as the audio, instead of the generated tone.
    pub fn data_bytes(mut self, data: Vec<u8>) -> Self {
        self.data = Some(data);
        self
    }

    /// Make the `data` chunk header claim `len` bytes, however many it holds:
    /// more than the file has makes a truncated file.
    pub fn claim_data_len(mut self, len: u32) -> Self {
        self.claimed_data_len = Some(len);
        self
    }

    /// Leave the `fmt ` chunk out.
    pub fn without_fmt(mut self) -> Self {
        self.with_fmt = false;
        self
    }

    /// Leave the `data` chunk out.
    pub fn without_data(mut self) -> Self {
        self.with_data = false;
        self
    }

    /// An extra chunk before `fmt `, straight after `WAVE`, as broadcast WAV files
    /// have it. The pad byte is added for odd lengths.
    pub fn leading_chunk(mut self, id: &[u8; 4], payload: impl AsRef<[u8]>) -> Self {
        self.before_fmt.push(chunk(id, payload.as_ref()));
        self
    }

    /// An extra chunk between `fmt ` and `data`. The pad byte is added for odd lengths.
    pub fn chunk(mut self, id: &[u8; 4], payload: impl AsRef<[u8]>) -> Self {
        self.before_data.push(chunk(id, payload.as_ref()));
        self
    }

    /// An extra chunk after `data`.
    pub fn trailing_chunk(mut self, id: &[u8; 4], payload: impl AsRef<[u8]>) -> Self {
        self.after_data.push(chunk(id, payload.as_ref()));
        self
    }

    fn container(&self) -> u16 {
        self.container_bytes.unwrap_or(self.bits.div_ceil(8))
    }

    /// Bits of the container that carry the sample.
    fn sample_bits(&self) -> u16 {
        match self.format {
            WavFormat::Extensible { valid_bits, .. } => valid_bits.min(self.container() * 8),
            _ => self.bits.min(self.container() * 8),
        }
    }

    fn is_float(&self) -> bool {
        match self.format {
            WavFormat::Pcm => false,
            WavFormat::Float => true,
            WavFormat::Extensible { subformat, .. } => subformat == 3,
        }
    }

    fn frame_count(&self) -> u32 {
        self.frames.unwrap_or(self.rate)
    }

    /// The interleaved samples the tone carries, `sample_bits` wide and right-aligned.
    fn samples(&self) -> Vec<i32> {
        let bits = self.sample_bits().min(31);
        let max = ((1i64 << (bits - 1)) - 1) as f64;
        let channels = usize::from(self.channels);
        let mut out = Vec::with_capacity(self.frame_count() as usize * channels);
        for i in 0..self.frame_count() {
            for c in 0..channels {
                let phase = std::f64::consts::TAU * 440.0 * f64::from(i) / f64::from(self.rate)
                    + c as f64 * 0.5;
                out.push((phase.sin() * 0.5 * max) as i32);
            }
        }
        out
    }

    /// The `data` payload: the given bytes, or the tone. Integer samples are
    /// left-justified in their container (a 20-bit sample in 3 bytes is shifted
    /// left 4); 8-bit samples are unsigned, as WAV has them.
    pub fn sample_bytes(&self) -> Vec<u8> {
        if let Some(data) = &self.data {
            return data.clone();
        }
        let samples = self.samples();
        let bytes = usize::from(self.container());
        if self.is_float() {
            let scale = (1u64 << (self.sample_bits().min(31) - 1)) as f64;
            return samples
                .iter()
                .flat_map(|s| ((f64::from(*s) / scale) as f32).to_le_bytes())
                .collect();
        }
        let shift = u32::from(self.container() * 8 - self.sample_bits());
        let offset = if bytes == 1 { 128 } else { 0 };
        let justified: Vec<i32> = samples.iter().map(|s| (s << shift) + offset).collect();
        le_samples(&justified, bytes)
    }

    fn fmt_chunk(&self) -> Vec<u8> {
        let natural = self.channels * self.container();
        let block_align = self.block_align.unwrap_or(natural);
        match self.format {
            WavFormat::Pcm => wav_fmt(1, self.channels, self.rate, block_align, self.bits),
            WavFormat::Float => wav_fmt(3, self.channels, self.rate, block_align, self.bits),
            WavFormat::Extensible {
                valid_bits,
                subformat,
            } => wav_fmt_ext(
                self.channels,
                self.rate,
                block_align,
                self.bits,
                valid_bits,
                (1u32 << self.channels.min(31)) - 1,
                subformat,
            ),
        }
    }

    pub fn build(&self) -> Vec<u8> {
        let mut chunks = self.before_fmt.clone();
        if self.with_fmt {
            chunks.push(self.fmt_chunk());
        }
        chunks.extend(self.before_data.iter().cloned());
        if self.with_data {
            let audio = self.sample_bytes();
            chunks.push(match self.claimed_data_len {
                Some(len) => chunk_sized(b"data", len, &audio),
                None => chunk(b"data", &audio),
            });
        }
        chunks.extend(self.after_data.iter().cloned());
        riff(&chunks)
    }
}

/// A BWF `bext` payload (602 bytes, no coding history) with recognisable text:
/// a description, an originator and an origination date and time.
pub fn bext_payload() -> Vec<u8> {
    let mut payload = vec![0u8; 602];
    payload[..14].copy_from_slice(b"DR-40X take 07");
    payload[256..262].copy_from_slice(b"Tascam");
    payload[338..348].copy_from_slice(b"2026-12-02");
    payload[348..356].copy_from_slice(b"09:30:00");
    payload
}

/// A `LIST`/`INFO` payload with a title and an artist.
pub fn list_info_payload() -> Vec<u8> {
    let mut payload = b"INFO".to_vec();
    payload.extend(chunk(b"INAM", b"Rehearsal take\0\0"));
    payload.extend(chunk(b"IART", b"The Band\0"));
    payload
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn u16_at(bytes: &[u8], at: usize) -> u16 {
        u16::from_le_bytes([bytes[at], bytes[at + 1]])
    }

    fn u32_at(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
    }

    /// `fmt ` starts at 12 (after `RIFF`, size and `WAVE`), its payload at 20.
    #[test]
    fn a_default_file_is_a_riff_wave_with_pcm_fmt_then_data() {
        let bytes = WavBuilder::new().frames(10).build();
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(u32_at(&bytes, 4) as usize, bytes.len() - 8);
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(u32_at(&bytes, 16), 16);
        assert_eq!(u16_at(&bytes, 20), 1);
        assert_eq!(u16_at(&bytes, 22), 2);
        assert_eq!(u32_at(&bytes, 24), 44_100);
        assert_eq!(u32_at(&bytes, 28), 44_100 * 4);
        assert_eq!(u16_at(&bytes, 32), 4);
        assert_eq!(u16_at(&bytes, 34), 16);
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(u32_at(&bytes, 40), 40);
        assert_eq!(bytes.len(), 44 + 40);
    }

    #[test]
    fn depth_container_and_block_align_follow_the_settings() {
        let bytes = WavBuilder::new().bits(24).rate(96_000).frames(5).build();
        assert_eq!(u16_at(&bytes, 32), 6);
        assert_eq!(u16_at(&bytes, 34), 24);
        assert_eq!(u32_at(&bytes, 40), 30);

        let wide = WavBuilder::new().bits(20).container_bytes(4).frames(1);
        assert_eq!(u16_at(&wide.build(), 32), 8);
        let odd = WavBuilder::new().block_align(0).frames(1).build();
        assert_eq!(u16_at(&odd, 32), 0);
    }

    #[test]
    fn float_and_extensible_formats_write_their_tags() {
        let float = WavBuilder::new()
            .format(WavFormat::Float)
            .bits(32)
            .frames(2)
            .build();
        assert_eq!(u16_at(&float, 20), 3);
        assert_eq!(u32_at(&float, 40), 16);

        let ext = WavBuilder::new()
            .format(WavFormat::Extensible {
                valid_bits: 20,
                subformat: 1,
            })
            .bits(24)
            .frames(2)
            .build();
        assert_eq!(u16_at(&ext, 20), 0xFFFE);
        assert_eq!(u32_at(&ext, 16), 40);
        assert_eq!(u16_at(&ext, 38), 20); // valid bits
        assert_eq!(u32_at(&ext, 40), 3); // channel mask
        assert_eq!(u32_at(&ext, 44), 1); // SubFormat
                                         // The audio follows the 48-byte fmt chunk: header 12 + 8 + 40, then `data`.
        assert_eq!(&ext[60..64], b"data");
    }

    #[test]
    fn extensible_float_writes_float_samples() {
        let bytes = WavBuilder::new()
            .format(WavFormat::Extensible {
                valid_bits: 32,
                subformat: 3,
            })
            .bits(32)
            .frames(3)
            .build();
        assert_eq!(bytes.len(), 68 + 3 * 8);
    }

    #[test]
    fn valid_bits_below_the_container_leave_the_low_bits_zero() {
        let bytes = WavBuilder::new()
            .format(WavFormat::Extensible {
                valid_bits: 20,
                subformat: 1,
            })
            .bits(24)
            .frames(50)
            .sample_bytes();
        assert!(bytes.chunks(3).any(|s| s != [0, 0, 0]));
        assert!(bytes.chunks(3).all(|s| s[0] & 0x0f == 0));
    }

    #[test]
    fn eight_bit_samples_are_unsigned() {
        let bytes = WavBuilder::new().bits(8).frames(4).sample_bytes();
        assert_eq!(bytes.len(), 8);
        assert_eq!(bytes[0], 128); // the tone starts at zero
    }

    #[test]
    fn extra_chunks_land_before_and_after_the_audio_with_padding() {
        let bytes = WavBuilder::new()
            .frames(1)
            .chunk(b"odd ", [1, 2, 3])
            .trailing_chunk(b"cue ", [9])
            .build();
        let at = |id: &[u8; 4]| {
            bytes
                .windows(4)
                .position(|w| w == id)
                .expect("chunk is in the file")
        };
        assert!(at(b"fmt ") < at(b"odd "));
        assert!(at(b"odd ") < at(b"data"));
        assert!(at(b"data") < at(b"cue "));
        // 3 bytes and a pad byte; 1 byte and a pad byte.
        assert_eq!(u32_at(&bytes, at(b"odd ") + 4), 3);
        assert_eq!(bytes[at(b"odd ") + 11], 0);
        assert_eq!(bytes.len() % 2, 0);
    }

    #[test]
    fn a_leading_chunk_sits_between_wave_and_fmt() {
        let bytes = WavBuilder::new()
            .frames(1)
            .leading_chunk(b"JUNK", [1, 2, 3])
            .build();
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"JUNK");
        assert_eq!(u32_at(&bytes, 16), 3);
        // 3 bytes and a pad byte, then `fmt ` at 12 + 8 + 4.
        assert_eq!(&bytes[20..24], [1, 2, 3, 0]);
        assert_eq!(&bytes[24..28], b"fmt ");
        assert_eq!(u32_at(&bytes, 4) as usize, bytes.len() - 8);
    }

    #[test]
    fn chunks_can_be_left_out_and_the_audio_given_and_over_claimed() {
        let no_fmt = WavBuilder::new().without_fmt().frames(1).build();
        assert!(!no_fmt.windows(4).any(|w| w == b"fmt "));
        let no_data = WavBuilder::new().without_data().build();
        assert!(!no_data.windows(4).any(|w| w == b"data"));

        let claimed = WavBuilder::new()
            .data_bytes(vec![7; 8])
            .claim_data_len(1_000)
            .build();
        assert_eq!(u32_at(&claimed, 40), 1_000);
        assert_eq!(claimed.len(), 44 + 8);
    }

    #[test]
    fn the_payload_helpers_have_recognisable_text() {
        assert_eq!(bext_payload().len(), 602);
        assert!(bext_payload().windows(6).any(|w| w == b"Tascam"));
        assert_eq!(&list_info_payload()[..4], b"INFO");
    }
}
