//! What an AIFF's or a WAV's own header says of its audio: its channels, its sample rate and how
//! many frames it holds. What the probable tier ([`crate::ladder::probably_the_same`]) compares
//! of a PCM file, since a conversion keeps the length and the channels and changes the rest (bit
//! depth, sample rate, the chunks around the samples). A few small reads of the container; nothing
//! of the audio is read.
//!
//! - AIFF and AIFF-C ([`aiff_header`]): the chunks are walked to `COMM` (an `ID3 ` chunk may come
//!   before it).
//! - WAV ([`wav_header`], WAVE_FORMAT_EXTENSIBLE too): the chunks are walked to `fmt ` and `data`.
//!
//! A file that is not what it says (the wrong form, a chunk that does not fit the file, which is
//! what a `data` chunk of an RF64 or a streamed WAV does, no rate or no channels or no block
//! alignment, a header further in than the first [`MAX_CHUNKS`] chunks, a file that cannot be
//! read) is no answer, and the file is read.

use std::io::{Read, Seek};
use std::num::{NonZeroU16, NonZeroU32};
use std::ops::ControlFlow;

use crate::file_read::read_exact_at;

/// How many chunks are walked looking for the header before giving up.
pub const MAX_CHUNKS: usize = 64;

/// What the header of a PCM file says of its audio: at least a channel, a sample rate above zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmHeader {
    channels: NonZeroU16,
    sample_rate: NonZeroU32,
    frames: u64,
}

impl PcmHeader {
    /// None without channels or without a sample rate.
    pub fn new(channels: u16, sample_rate: u32, frames: u64) -> Option<Self> {
        Some(Self {
            channels: NonZeroU16::new(channels)?,
            sample_rate: NonZeroU32::new(sample_rate)?,
            frames,
        })
    }

    pub fn channels(&self) -> u16 {
        self.channels.get()
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate.get()
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// How long the audio plays, in whole milliseconds.
    pub fn length_ms(&self) -> u64 {
        let ms = u128::from(self.frames) * 1000 / u128::from(self.sample_rate.get());
        u64::try_from(ms).unwrap_or(u64::MAX)
    }
}

/// The two chunked containers: what each says it is, and how it writes the size of a chunk.
#[derive(Debug, Clone, Copy)]
enum Iff {
    /// RIFF, little endian: WAV.
    Riff,
    /// FORM, big endian: AIFF and AIFF-C.
    Form,
}

impl Iff {
    fn magic(self) -> &'static [u8; 4] {
        match self {
            Self::Riff => b"RIFF",
            Self::Form => b"FORM",
        }
    }

    /// The form types a file of this container may be.
    fn kinds(self) -> &'static [&'static [u8; 4]] {
        match self {
            Self::Riff => &[b"WAVE"],
            Self::Form => &[b"AIFF", b"AIFC"],
        }
    }

    fn size(self, bytes: [u8; 4]) -> u64 {
        u64::from(match self {
            Self::Riff => u32::from_le_bytes(bytes),
            Self::Form => u32::from_be_bytes(bytes),
        })
    }
}

struct Chunk {
    id: [u8; 4],
    size: u64,
    /// Where its body starts.
    body: u64,
}

/// The chunks of `file` (of `size` bytes) after its 12 byte start, up to the first `visit` breaks
/// on; at most [`MAX_CHUNKS`], none of which may reach past the end of the file.
fn walk<F: Read + Seek>(
    iff: Iff,
    size: u64,
    file: &mut F,
    mut visit: impl FnMut(&mut F, &Chunk) -> ControlFlow<Option<PcmHeader>>,
) -> Option<PcmHeader> {
    let start = read_exact_at(file, 0, 12)?;
    if start[0..4] != *iff.magic() || !iff.kinds().iter().any(|kind| start[8..12] == **kind) {
        return None;
    }
    let mut at = 12;
    for _ in 0..MAX_CHUNKS {
        let head = read_exact_at(file, at, 8)?;
        let id = [head[0], head[1], head[2], head[3]];
        let chunk_size = iff.size([head[4], head[5], head[6], head[7]]);
        let body = at + 8;
        if body.checked_add(chunk_size)? > size {
            return None;
        }
        let chunk = Chunk {
            id,
            size: chunk_size,
            body,
        };
        if let ControlFlow::Break(done) = visit(file, &chunk) {
            return done;
        }
        // (a chunk of an odd size is padded to an even one)
        at = body + chunk_size + (chunk_size & 1);
    }
    None
}

/// The header of the AIFF or AIFF-C `file` of `size` bytes.
pub fn aiff_header<F: Read + Seek>(size: u64, file: &mut F) -> Option<PcmHeader> {
    walk(Iff::Form, size, file, |file, chunk| {
        if &chunk.id != b"COMM" {
            return ControlFlow::Continue(());
        }
        ControlFlow::Break(comm(file, chunk))
    })
}

/// The `COMM` chunk: channels, frames, sample size, and the rate as an 80 bit extended float.
fn comm<F: Read + Seek>(file: &mut F, chunk: &Chunk) -> Option<PcmHeader> {
    if chunk.size < 18 {
        return None;
    }
    let body = read_exact_at(file, chunk.body, 18)?;
    let channels = u16::from_be_bytes([body[0], body[1]]);
    let frames = u32::from_be_bytes([body[2], body[3], body[4], body[5]]);
    let rate = extended(body[8..18].try_into().ok()?)?;
    PcmHeader::new(channels, rate, u64::from(frames))
}

/// A whole, positive sample rate from an 80 bit IEEE extended float (big endian: a sign and a
/// 15 bit exponent, then a 64 bit mantissa with its leading one).
fn extended(bytes: &[u8; 10]) -> Option<u32> {
    let [e0, e1, m0, m1, m2, m3, m4, m5, m6, m7] = *bytes;
    let sign_and_exponent = u16::from_be_bytes([e0, e1]);
    if sign_and_exponent & 0x8000 != 0 {
        return None;
    }
    let mantissa = u64::from_be_bytes([m0, m1, m2, m3, m4, m5, m6, m7]);
    // the value is mantissa × 2^(exponent − 16383 − 63): shifted right by 63 − (exponent − 16383)
    let shift = 63 - (i32::from(sign_and_exponent) - 16383);
    if !(0..64).contains(&shift) {
        return None;
    }
    u32::try_from(mantissa >> shift)
        .ok()
        .filter(|rate| *rate > 0)
}

/// The header of the WAV `file` of `size` bytes.
pub fn wav_header<F: Read + Seek>(size: u64, file: &mut F) -> Option<PcmHeader> {
    // (channels, sample rate, bytes of a frame) of `fmt `, and the bytes of `data`
    let mut format = None;
    let mut data = None;
    walk(Iff::Riff, size, file, |file, chunk| {
        match &chunk.id {
            b"fmt " => match fmt(file, chunk) {
                Some(found) => format = Some(found),
                None => return ControlFlow::Break(None),
            },
            b"data" => data = Some(chunk.size),
            _ => {}
        }
        match (format, data) {
            (Some((channels, sample_rate, frame_bytes)), Some(bytes)) => ControlFlow::Break(
                PcmHeader::new(channels, sample_rate, bytes / u64::from(frame_bytes.get())),
            ),
            _ => ControlFlow::Continue(()),
        }
    })
}

/// The `fmt ` chunk: channels, sample rate and the bytes of a frame (its block alignment). The
/// leading fields are the same in a WAVE_FORMAT_EXTENSIBLE.
fn fmt<F: Read + Seek>(file: &mut F, chunk: &Chunk) -> Option<(u16, u32, NonZeroU16)> {
    if chunk.size < 16 {
        return None;
    }
    let body = read_exact_at(file, chunk.body, 16)?;
    let channels = u16::from_le_bytes([body[2], body[3]]);
    let sample_rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
    let block_align = NonZeroU16::new(u16::from_le_bytes([body[12], body[13]]))?;
    Some((channels, sample_rate, block_align))
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_fixtures::testkit::{AiffBuilder, Codec};
    use pretty_assertions::assert_eq;
    use std::io::Cursor;

    fn of_aiff(bytes: Vec<u8>) -> Option<PcmHeader> {
        let size = bytes.len() as u64;
        aiff_header(size, &mut Cursor::new(bytes))
    }

    fn of_wav(bytes: Vec<u8>) -> Option<PcmHeader> {
        let size = bytes.len() as u64;
        wav_header(size, &mut Cursor::new(bytes))
    }

    fn header(channels: u16, sample_rate: u32, frames: u64) -> Option<PcmHeader> {
        PcmHeader::new(channels, sample_rate, frames)
    }

    // ---- building containers by hand -----------------------------------------------------

    fn be_chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut chunk = id.to_vec();
        chunk.extend((body.len() as u32).to_be_bytes());
        chunk.extend(body);
        if body.len() % 2 == 1 {
            chunk.push(0);
        }
        chunk
    }

    /// The 80 bit extended float of a whole `rate`.
    fn ext80(rate: u32) -> [u8; 10] {
        let log = rate.ilog2();
        let mut bytes = [0; 10];
        bytes[..2].copy_from_slice(&(16_383 + log as u16).to_be_bytes());
        bytes[2..].copy_from_slice(&((u64::from(rate)) << (63 - log)).to_be_bytes());
        bytes
    }

    fn comm_body(channels: u16, frames: u32, rate: [u8; 10]) -> Vec<u8> {
        let mut body = channels.to_be_bytes().to_vec();
        body.extend(frames.to_be_bytes());
        body.extend(16u16.to_be_bytes());
        body.extend(rate);
        body
    }

    fn form(kind: &[u8; 4], chunks: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = chunks.concat();
        let mut file = b"FORM".to_vec();
        file.extend((body.len() as u32 + 4).to_be_bytes());
        file.extend(kind);
        file.extend(body);
        file
    }

    fn aiff_of(chunks: &[Vec<u8>]) -> Vec<u8> {
        form(b"AIFF", chunks)
    }

    fn comm_chunk(channels: u16, frames: u32, rate: u32) -> Vec<u8> {
        be_chunk(b"COMM", &comm_body(channels, frames, ext80(rate)))
    }

    fn le_chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut chunk = id.to_vec();
        chunk.extend((body.len() as u32).to_le_bytes());
        chunk.extend(body);
        if body.len() % 2 == 1 {
            chunk.push(0);
        }
        chunk
    }

    fn fmt_body(tag: u16, channels: u16, rate: u32, block_align: u16, bits: u16) -> Vec<u8> {
        let mut body = tag.to_le_bytes().to_vec();
        body.extend(channels.to_le_bytes());
        body.extend(rate.to_le_bytes());
        body.extend((rate * u32::from(block_align)).to_le_bytes());
        body.extend(block_align.to_le_bytes());
        body.extend(bits.to_le_bytes());
        body
    }

    fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = chunks.concat();
        let mut file = b"RIFF".to_vec();
        file.extend((body.len() as u32 + 4).to_le_bytes());
        file.extend(b"WAVE");
        file.extend(body);
        file
    }

    // ---- the header ------------------------------------------------------------------------

    #[test]
    fn a_header_needs_channels_and_a_rate_and_tells_its_length_in_milliseconds() {
        assert_eq!(header(0, 44_100, 1), None);
        assert_eq!(header(2, 0, 1), None);
        let at = |rate, frames| header(2, rate, frames).unwrap();
        assert_eq!(at(44_100, 44_100 * 360).length_ms(), 360_000);
        assert_eq!(at(48_000, 48_000 * 360).length_ms(), 360_000);
        assert_eq!(at(1_000, 1).length_ms(), 1);
        // (no overflow however many frames)
        assert_eq!(at(1, u64::MAX).length_ms(), u64::MAX);
        let one = at(96_000, 5);
        assert_eq!(
            (one.channels(), one.sample_rate(), one.frames()),
            (2, 96_000, 5)
        );
    }

    // ---- AIFF ------------------------------------------------------------------------------

    #[test]
    fn an_aiff_says_its_channels_rate_and_frames() {
        let bytes = AiffBuilder::new().frames(4_410).build();
        assert_eq!(of_aiff(bytes), header(2, 44_100, 4_410));
        assert_eq!(
            of_aiff(AiffBuilder::new().bits(24).rate(96_000).channels(1).build()),
            header(1, 96_000, 96_000),
            "the bit depth is not asked"
        );
    }

    #[test]
    fn the_header_is_found_after_the_chunks_before_it_and_the_samples_are_never_walked() {
        let id3 = be_chunk(b"ID3 ", &vec![7; 5_001]);
        let ssnd = be_chunk(b"SSND", &[0; 40]);
        let comm = comm_chunk(2, 10, 44_100);
        // COMM, then ID3
        assert_eq!(
            of_aiff(aiff_of(&[comm.clone(), id3.clone(), ssnd.clone()])),
            header(2, 44_100, 10)
        );
        // ID3 (of an odd size, so padded), then COMM
        assert_eq!(
            of_aiff(aiff_of(&[id3, comm.clone(), ssnd])),
            header(2, 44_100, 10)
        );
        // nothing but COMM: a file that is cut short after it still tells
        assert_eq!(of_aiff(aiff_of(&[comm])), header(2, 44_100, 10));
    }

    #[test]
    fn an_aifc_of_little_endian_samples_is_read_like_an_aiff() {
        let bytes = AiffBuilder::new()
            .aifc(Codec::Sowt)
            .frames(1_000)
            .rate(48_000)
            .build();
        assert_eq!(of_aiff(bytes), header(2, 48_000, 1_000));
    }

    #[test]
    fn the_sample_rate_is_read_from_the_extended_float() {
        for rate in [8_000, 44_100, 48_000, 88_200, 96_000, 192_000] {
            assert_eq!(
                of_aiff(aiff_of(&[comm_chunk(2, 5, rate)])),
                header(2, rate, 5),
                "{rate}"
            );
        }
    }

    // ---- WAV -------------------------------------------------------------------------------

    #[test]
    fn a_wav_says_its_channels_rate_and_frames_from_fmt_and_data() {
        let wav = riff(&[
            le_chunk(b"fmt ", &fmt_body(1, 2, 44_100, 4, 16)),
            le_chunk(b"LIST", &[1; 7]),
            le_chunk(b"data", &[0; 400]),
        ]);
        assert_eq!(of_wav(wav), header(2, 44_100, 100));
    }

    #[test]
    fn a_wav_may_say_data_before_fmt_and_be_extensible() {
        let mut extensible = fmt_body(0xFFFE, 2, 96_000, 6, 24);
        extensible.extend([0; 24]); // cbSize, valid bits, channel mask, GUID
        let wav = riff(&[le_chunk(b"data", &[0; 600]), le_chunk(b"fmt ", &extensible)]);
        assert_eq!(of_wav(wav), header(2, 96_000, 100));
    }

    // ---- what is no answer -----------------------------------------------------------------

    #[test]
    fn a_chunk_longer_than_the_file_is_no_answer() {
        let mut comm = comm_chunk(2, 10, 44_100);
        comm[4..8].copy_from_slice(&1_000_000u32.to_be_bytes());
        assert_eq!(of_aiff(aiff_of(&[comm])), None);
        // a chunk walked past on the way is no more allowed to
        let mut id3 = be_chunk(b"ID3 ", &[1; 10]);
        id3[4..8].copy_from_slice(&1_000_000u32.to_be_bytes());
        assert_eq!(of_aiff(aiff_of(&[id3, comm_chunk(2, 10, 44_100)])), None);
        let mut fmt = le_chunk(b"fmt ", &fmt_body(1, 2, 44_100, 4, 16));
        fmt[4..8].copy_from_slice(&1_000_000u32.to_le_bytes());
        assert_eq!(of_wav(riff(&[fmt])), None);
    }

    #[test]
    fn a_wav_whose_data_runs_past_the_file_as_in_a_streamed_one_is_no_answer() {
        // (a `data` of 0xFFFFFFFF, as a streamed WAV says, is longer than any file read here)
        let mut data = le_chunk(b"data", &[0; 8]);
        data[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        let wav = riff(&[le_chunk(b"fmt ", &fmt_body(1, 2, 44_100, 4, 16)), data]);
        assert_eq!(of_wav(wav), None);
        // and RF64 does not even say RIFF
        let mut rf64 = riff(&[
            le_chunk(b"fmt ", &fmt_body(1, 2, 44_100, 4, 16)),
            le_chunk(b"data", &[0; 8]),
        ]);
        rf64[..4].copy_from_slice(b"RF64");
        assert_eq!(of_wav(rf64), None);
    }

    #[test]
    fn no_channels_no_rate_and_no_block_alignment_are_no_answer() {
        assert_eq!(of_aiff(aiff_of(&[comm_chunk(0, 10, 44_100)])), None);
        let no_rate = be_chunk(b"COMM", &comm_body(2, 10, [0; 10]));
        assert_eq!(of_aiff(aiff_of(&[no_rate])), None);
        let wav = |channels, rate, block_align| {
            riff(&[
                le_chunk(b"fmt ", &fmt_body(1, channels, rate, block_align, 16)),
                le_chunk(b"data", &[0; 8]),
            ])
        };
        assert_eq!(of_wav(wav(0, 44_100, 4)), None);
        assert_eq!(of_wav(wav(2, 0, 4)), None);
        assert_eq!(of_wav(wav(2, 44_100, 0)), None);
        assert_eq!(of_wav(wav(2, 44_100, 4)), header(2, 44_100, 2));
    }

    #[test]
    fn a_rate_that_is_negative_fractional_or_beyond_32_bits_is_no_answer() {
        let with = |rate: [u8; 10]| aiff_of(&[be_chunk(b"COMM", &comm_body(2, 10, rate))]);
        let mut negative = ext80(44_100);
        negative[0] |= 0x80;
        assert_eq!(of_aiff(with(negative)), None);
        let mut half = [0; 10]; // 0.5
        half[..2].copy_from_slice(&16_382u16.to_be_bytes());
        half[2] = 0x80;
        assert_eq!(of_aiff(with(half)), None);
        let mut huge = [0; 10]; // 2^40
        huge[..2].copy_from_slice(&(16_383u16 + 40).to_be_bytes());
        huge[2] = 0x80;
        assert_eq!(of_aiff(with(huge)), None);
    }

    #[test]
    fn a_missing_chunk_or_a_short_comm_is_no_answer() {
        let ssnd = be_chunk(b"SSND", &[0; 8]);
        assert_eq!(of_aiff(aiff_of(&[ssnd])), None);
        assert_eq!(of_aiff(aiff_of(&[])), None);
        assert_eq!(of_aiff(aiff_of(&[be_chunk(b"COMM", &[0; 10])])), None);
        let fmt = le_chunk(b"fmt ", &fmt_body(1, 2, 44_100, 4, 16));
        let data = le_chunk(b"data", &[0; 8]);
        assert_eq!(of_wav(riff(std::slice::from_ref(&fmt))), None);
        assert_eq!(of_wav(riff(std::slice::from_ref(&data))), None);
        assert_eq!(of_wav(riff(&[le_chunk(b"fmt ", &[0; 8]), data])), None);
    }

    #[test]
    fn another_form_or_another_container_is_no_answer() {
        assert_eq!(of_aiff(form(b"8SVX", &[comm_chunk(2, 10, 44_100)])), None);
        assert_eq!(of_aiff(vec![]), None);
        assert_eq!(of_aiff(b"FORM".to_vec()), None);
        let aiff = AiffBuilder::new().build();
        assert_eq!(of_wav(aiff.clone()), None, "an AIFF is not a WAV");
        let wav = riff(&[
            le_chunk(b"fmt ", &fmt_body(1, 2, 44_100, 4, 16)),
            le_chunk(b"data", &[0; 8]),
        ]);
        assert_eq!(of_aiff(wav), None, "a WAV is not an AIFF");
    }

    #[test]
    fn the_walk_stops_at_the_cap() {
        let tiny = || be_chunk(b"JUNK", &[]);
        let with_comm_after = |chunks: usize| {
            let mut all: Vec<Vec<u8>> = (0..chunks).map(|_| tiny()).collect();
            all.push(comm_chunk(2, 10, 44_100));
            aiff_of(&all)
        };
        assert_eq!(
            of_aiff(with_comm_after(MAX_CHUNKS - 1)),
            header(2, 44_100, 10)
        );
        assert_eq!(of_aiff(with_comm_after(MAX_CHUNKS)), None);
    }
}
