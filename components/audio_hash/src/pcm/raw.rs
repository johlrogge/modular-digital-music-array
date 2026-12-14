//! Integer-PCM reader shared by WAV and AIFF: the container parsers describe
//! where the samples are and how they are stored; this module hashes them.

use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;

use music_primitives::PcmHash;

use super::{Channels, PcmHashError, PcmHasher, SampleRate, StoredBits};
use crate::iff::Endian;
use crate::BUF_SIZE;

/// Signedness of 1-byte samples (WAV 8-bit is unsigned, AIFF 8-bit signed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EightBit {
    Signed,
    Unsigned,
}

/// Bytes per stored sample: 1 to 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContainerBytes {
    One,
    Two,
    Three,
    Four,
}

impl ContainerBytes {
    pub fn new(bytes: u16) -> Option<Self> {
        match bytes {
            1 => Some(ContainerBytes::One),
            2 => Some(ContainerBytes::Two),
            3 => Some(ContainerBytes::Three),
            4 => Some(ContainerBytes::Four),
            _ => None,
        }
    }

    pub fn get(self) -> usize {
        match self {
            ContainerBytes::One => 1,
            ContainerBytes::Two => 2,
            ContainerBytes::Three => 3,
            ContainerBytes::Four => 4,
        }
    }

    pub fn stored_bits(self) -> StoredBits {
        StoredBits(self.get() as u8 * 8)
    }
}

/// Where integer PCM samples are and how they are stored. Always describes a
/// whole number of frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawPcmLayout {
    order: Endian,
    eight_bit: EightBit,
    container: ContainerBytes,
    channels: Channels,
    rate: SampleRate,
    data: Range<u64>,
    frames: u64,
}

impl RawPcmLayout {
    /// `None` when `data` is not a whole number of frames.
    pub fn new(
        order: Endian,
        eight_bit: EightBit,
        container: ContainerBytes,
        channels: Channels,
        rate: SampleRate,
        data: Range<u64>,
    ) -> Option<Self> {
        let frame_bytes = (container.get() * channels.count()) as u64;
        let len = data.end.checked_sub(data.start)?;
        (len % frame_bytes == 0).then_some(RawPcmLayout {
            order,
            eight_bit,
            container,
            channels,
            rate,
            frames: len / frame_bytes,
            data,
        })
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn channels(&self) -> Channels {
        self.channels
    }

    pub fn rate(&self) -> SampleRate {
        self.rate
    }

    pub fn order(&self) -> Endian {
        self.order
    }

    pub fn container_bytes(&self) -> usize {
        self.container.get()
    }

    /// Byte range of the sample data in the file.
    pub fn data(&self) -> &Range<u64> {
        &self.data
    }

    /// Decode raw sample bytes into sign-extended values at the container's
    /// full width (a 12-bit sample left-justified in 16 bits keeps its padding
    /// bits, as the hash sees it).
    pub fn decode_into(&self, raw: &[u8], out: &mut Vec<i32>) {
        decode_samples(raw, self.container, self.order, self.eight_bit, out);
    }
}

/// Decode whole samples of `raw` (see [`RawPcmLayout::decode_into`]); a trailing
/// part of a sample is ignored.
pub(crate) fn decode_samples(
    raw: &[u8],
    container: ContainerBytes,
    order: Endian,
    eight_bit: EightBit,
    out: &mut Vec<i32>,
) {
    out.extend(
        raw.chunks_exact(container.get())
            .map(|b| decode_sample(b, order, eight_bit)),
    );
}

/// Sign-extended, right-justified value of one stored sample.
fn decode_sample(bytes: &[u8], order: Endian, eight_bit: EightBit) -> i32 {
    if let [b] = *bytes {
        return match eight_bit {
            EightBit::Unsigned => i32::from(b) - 128,
            EightBit::Signed => i32::from(b as i8),
        };
    }
    let fold = |acc: u32, &b: &u8| (acc << 8) | u32::from(b);
    let raw = match order {
        Endian::Big => bytes.iter().fold(0u32, fold),
        Endian::Little => bytes.iter().rev().fold(0u32, fold),
    };
    let shift = 32 - 8 * bytes.len() as u32;
    ((raw << shift) as i32) >> shift
}

/// Read the layout's samples from `r` in chunks of at most `chunk_frames` frames (at least
/// one), decoded to sign-extended integers, and hand each chunk to `sink`.
pub(crate) fn read_chunks<R: Read + Seek>(
    r: &mut R,
    layout: &RawPcmLayout,
    chunk_frames: usize,
    mut sink: impl FnMut(&[i32]),
) -> std::io::Result<()> {
    let frame_bytes = layout.container.get() * layout.channels.count();
    let chunk_frames = chunk_frames.max(1) as u64;
    r.seek(SeekFrom::Start(layout.data.start))?;
    let mut raw = vec![0u8; chunk_frames as usize * frame_bytes];
    let mut samples: Vec<i32> = Vec::with_capacity(chunk_frames as usize * layout.channels.count());
    let mut remaining = layout.frames;
    while remaining > 0 {
        let n = remaining.min(chunk_frames);
        let len = n as usize * frame_bytes;
        r.read_exact(&mut raw[..len])?;
        samples.clear();
        layout.decode_into(&raw[..len], &mut samples);
        sink(&samples);
        remaining -= n;
    }
    Ok(())
}

pub(crate) fn hash<R: Read + Seek>(
    r: &mut R,
    layout: &RawPcmLayout,
) -> Result<PcmHash, PcmHashError> {
    if layout.frames == 0 {
        return Err(PcmHashError::no_audio());
    }
    let frame_bytes = layout.container.get() * layout.channels.count();
    let mut hasher = PcmHasher::new(layout.channels, layout.rate, layout.container.stored_bits());
    read_chunks(r, layout, BUF_SIZE / frame_bytes, |samples| {
        hasher.write_interleaved(samples);
    })?;
    Ok(hasher.finish()?.hash)
}

/// Hashes the samples of a [`RawPcmLayout`] as their bytes go by, in pieces of any size: the
/// bytes of the file's data range, in order. A sample that straddles two pieces is kept
/// (under four bytes) until the rest of it comes.
pub(crate) struct RawPcmFeeder {
    layout: RawPcmLayout,
    hasher: PcmHasher,
    /// The bytes of a sample cut by the end of the last piece.
    carry: Vec<u8>,
    samples: Vec<i32>,
    fed: u64,
}

impl RawPcmFeeder {
    pub fn new(layout: RawPcmLayout) -> Self {
        let hasher = PcmHasher::new(layout.channels, layout.rate, layout.container.stored_bits());
        RawPcmFeeder {
            layout,
            hasher,
            carry: Vec::new(),
            samples: Vec::new(),
            fed: 0,
        }
    }

    /// The part of a read of `bytes` that starts at file position `start` and lies in the
    /// data range, fed in.
    pub fn feed_read(&mut self, start: u64, bytes: &[u8]) {
        let data = self.layout.data();
        let (from, to) = (
            data.start.max(start),
            data.end.min(start + bytes.len() as u64),
        );
        if from < to {
            self.feed(&bytes[(from - start) as usize..(to - start) as usize]);
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.fed += bytes.len() as u64;
        let width = self.layout.container.get();
        let whole = if self.carry.is_empty() {
            bytes
        } else {
            // complete the cut sample from the front of the new bytes
            let missing = (width - self.carry.len()).min(bytes.len());
            self.carry.extend_from_slice(&bytes[..missing]);
            if self.carry.len() < width {
                return;
            }
            self.samples.clear();
            self.layout.decode_into(&self.carry, &mut self.samples);
            self.hasher.write_interleaved(&self.samples);
            self.carry.clear();
            &bytes[missing..]
        };
        let usable = whole.len() - whole.len() % width;
        self.samples.clear();
        self.layout.decode_into(&whole[..usable], &mut self.samples);
        self.hasher.write_interleaved(&self.samples);
        self.carry.extend_from_slice(&whole[usable..]);
    }

    /// The hash, once all the data range has been fed. `None` when what was fed is not the
    /// whole range (the file ends early: the caller hashes it by the separate path).
    pub fn finish(self) -> Option<Result<PcmHash, PcmHashError>> {
        if self.fed != self.layout.data.end - self.layout.data.start {
            return None;
        }
        if self.layout.frames == 0 {
            return Some(Err(PcmHashError::no_audio()));
        }
        Some(self.hasher.finish().map(|digest| digest.hash))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_feeder_gives_the_hash_of_the_whole_in_pieces_of_any_size() {
        let layout = RawPcmLayout::new(
            Endian::Little,
            EightBit::Signed,
            ContainerBytes::Three,
            Channels::Stereo,
            SampleRate::new(44100).unwrap(),
            5..5 + 6 * 40,
        )
        .unwrap();
        let file: Vec<u8> = (0..300u32).map(|i| (i * 7 % 256) as u8).collect();
        let whole = hash(&mut std::io::Cursor::new(&file), &layout).unwrap();
        for piece in [1usize, 2, 3, 4, 5, 7, 100, 1000] {
            let mut feeder = RawPcmFeeder::new(layout.clone());
            for (n, part) in file.chunks(piece).enumerate() {
                feeder.feed_read((n * piece) as u64, part);
            }
            assert_eq!(
                feeder.finish().unwrap().unwrap(),
                whole,
                "pieces of {piece}"
            );
        }
        // a file that ends before its data does is not hashed this way
        let mut feeder = RawPcmFeeder::new(layout);
        feeder.feed_read(0, &file[..100]);
        assert!(feeder.finish().is_none());
    }

    #[test]
    fn layout_derives_frames_and_rejects_partial_frames() {
        let rate = SampleRate::new(44100).unwrap();
        let mk = |len: u64| {
            RawPcmLayout::new(
                Endian::Little,
                EightBit::Signed,
                ContainerBytes::Three,
                Channels::Stereo,
                rate,
                10..10 + len,
            )
        };
        assert_eq!(mk(18).unwrap().frames(), 3);
        assert_eq!(mk(0).unwrap().frames(), 0);
        assert!(mk(17).is_none());
        assert_eq!(ContainerBytes::new(0), None);
        assert_eq!(ContainerBytes::new(5), None);
    }

    #[test]
    fn decodes_every_width_and_order() {
        use EightBit::{Signed, Unsigned};
        use Endian::{Big, Little};
        assert_eq!(decode_sample(&[0x00], Little, Unsigned), -128);
        assert_eq!(decode_sample(&[0xFF], Little, Unsigned), 127);
        assert_eq!(decode_sample(&[0x80], Big, Signed), -128);
        assert_eq!(decode_sample(&[0x7F], Big, Signed), 127);
        assert_eq!(decode_sample(&[0xFE, 0xFF], Little, Signed), -2);
        assert_eq!(decode_sample(&[0xFF, 0xFE], Big, Signed), -2);
        assert_eq!(
            decode_sample(&[0x00, 0x00, 0x80], Little, Signed),
            -8_388_608
        );
        assert_eq!(decode_sample(&[0x7F, 0xFF, 0xFF], Big, Signed), 8_388_607);
        assert_eq!(decode_sample(&[0, 0, 0, 0x80], Little, Signed), i32::MIN);
        assert_eq!(
            decode_sample(&[0x7F, 0xFF, 0xFF, 0xFF], Big, Signed),
            i32::MAX
        );
    }
}
