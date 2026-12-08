//! PcmHash of a WAV while its bytes go by: the copy of a file from a card is read once, and this
//! takes the audio's identity from that same pass, where the file-based [`pcm_hash`] would read
//! the whole file again.
//!
//! The RIFF header and the chunk headers are parsed as the bytes arrive; the `fmt ` chunk is
//! kept, and the samples of `data` are hashed as they come. It answers with exactly the hash the
//! file-based function gives (the same format parse, the same sample decode, the same hasher),
//! or with nothing: whatever it cannot be sure of (not a RIFF/WAVE, an unsupported format, `data`
//! before `fmt `, a truncated or partial-frame `data`) is `None`, and the caller keeps what it
//! has and may ask [`pcm_hash`](super::pcm_hash) for the exact error.

use music_primitives::PcmHash;

use super::raw::{decode_samples, EightBit};
use super::wav::{fmt_bytes_needed, parse_fmt, WavFormat};
use super::PcmHasher;
use crate::iff::Endian;
use crate::tags::le_u32;

const RIFF_HEAD_LEN: usize = 12;
const CHUNK_HEAD_LEN: usize = 8;
/// A `data` size of this means "runs to the end of the file" (a streamed WAV).
const UNBOUNDED_SIZE: u64 = 0xFFFF_FFFF;

/// Hashes the PCM samples of a WAV fed to it in pieces of any size. See the module.
pub struct WavPcmStreamHasher {
    state: State,
    /// The first `fmt ` chunk, once it has been read.
    format: Option<WavFormat>,
}

enum State {
    /// Collecting the 12 bytes of `RIFF`, size, `WAVE`.
    Head(Vec<u8>),
    /// Collecting a chunk's 8 bytes of id and size.
    ChunkHead(Vec<u8>),
    /// Passing over this many bytes of a chunk (and its pad byte) that are of no interest.
    Skip(u64),
    /// Collecting the first bytes of the `fmt ` chunk, which is `len` bytes long.
    Fmt {
        len: u64,
        bytes: Vec<u8>,
    },
    Data(Box<Samples>),
    /// A `data` chunk of its own size was read to its end: the answer is known, the rest of the
    /// file does not matter.
    Done(Option<PcmHash>),
    Failed,
}

impl Default for WavPcmStreamHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl WavPcmStreamHasher {
    pub fn new() -> Self {
        Self {
            state: State::Head(Vec::with_capacity(RIFF_HEAD_LEN)),
            format: None,
        }
    }

    /// The next bytes of the file.
    pub fn update(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            if matches!(self.state, State::Done(_) | State::Failed) {
                return;
            }
            let used = self.step(bytes);
            bytes = &bytes[used..];
        }
    }

    /// The PcmHash of the file that was fed, as the file-based function gives it, or `None` when
    /// this could not tell.
    pub fn finish(self) -> Option<PcmHash> {
        match self.state {
            State::Done(hash) => hash,
            // `data` ran to the end of the file.
            State::Data(samples) if samples.remaining.is_none() => samples.finish(),
            _ => None,
        }
    }

    /// Take what the current state needs from the start of `bytes`, move on, and say how many
    /// bytes that was. Some transitions take none.
    fn step(&mut self, bytes: &[u8]) -> usize {
        match std::mem::replace(&mut self.state, State::Failed) {
            State::Head(mut head) => {
                let used = fill(&mut head, RIFF_HEAD_LEN, bytes);
                self.state = if head.len() < RIFF_HEAD_LEN {
                    State::Head(head)
                } else if &head[0..4] == b"RIFF" && &head[8..12] == b"WAVE" {
                    State::ChunkHead(Vec::with_capacity(CHUNK_HEAD_LEN))
                } else {
                    State::Failed
                };
                used
            }
            State::ChunkHead(mut head) => {
                let used = fill(&mut head, CHUNK_HEAD_LEN, bytes);
                self.state = if head.len() < CHUNK_HEAD_LEN {
                    State::ChunkHead(head)
                } else {
                    self.open_chunk(&head)
                };
                used
            }
            State::Skip(remaining) => {
                let used = remaining.min(bytes.len() as u64);
                self.state = skip(remaining - used);
                used as usize
            }
            State::Fmt {
                len,
                bytes: mut kept,
            } => {
                let wanted = fmt_bytes_needed(len);
                let used = fill(&mut kept, wanted, bytes);
                self.state = if kept.len() < wanted {
                    State::Fmt { len, bytes: kept }
                } else {
                    match parse_fmt(&kept, len) {
                        Ok(format) => {
                            self.format = Some(format);
                            skip(len - wanted as u64 + len % 2)
                        }
                        Err(_) => State::Failed,
                    }
                };
                used
            }
            State::Data(mut samples) => {
                let used = samples.take(bytes);
                self.state = match samples.remaining {
                    Some(0) => State::Done(samples.finish()),
                    _ => State::Data(samples),
                };
                used
            }
            done @ (State::Done(_) | State::Failed) => {
                self.state = done;
                bytes.len()
            }
        }
    }

    /// What follows a chunk's id and size. Only the first `fmt ` and the first `data` matter, as
    /// in the file-based chunk walk; a `data` that comes before `fmt ` cannot be hashed
    /// as it goes by.
    fn open_chunk(&self, head: &[u8]) -> State {
        let size = u64::from(le_u32(head, 4));
        match (&head[0..4], &self.format) {
            (b"fmt ", None) => State::Fmt {
                len: size,
                bytes: Vec::with_capacity(fmt_bytes_needed(size)),
            },
            (b"data", Some(format)) => Samples::open(*format, size)
                .map_or(State::Failed, |samples| State::Data(Box::new(samples))),
            (b"data", None) => State::Failed,
            _ => skip(size + size % 2),
        }
    }
}

/// Move bytes from `bytes` to `kept` until it holds `wanted`; how many were moved.
fn fill(kept: &mut Vec<u8>, wanted: usize, bytes: &[u8]) -> usize {
    let used = (wanted - kept.len()).min(bytes.len());
    kept.extend_from_slice(&bytes[..used]);
    used
}

fn skip(remaining: u64) -> State {
    match remaining {
        0 => State::ChunkHead(Vec::with_capacity(CHUNK_HEAD_LEN)),
        n => State::Skip(n),
    }
}

/// The samples of a `data` chunk, hashed as their bytes arrive.
struct Samples {
    format: WavFormat,
    hasher: PcmHasher,
    /// Bytes of `data` still to come; `None` when it runs to the end of the file.
    remaining: Option<u64>,
    /// The start of a sample whose end has not arrived yet.
    pending: Vec<u8>,
    decoded: Vec<i32>,
}

impl Samples {
    /// `None` for a `data` the file-based hash refuses: empty, or not whole frames.
    fn open(format: WavFormat, size: u64) -> Option<Self> {
        let remaining = (size != UNBOUNDED_SIZE).then_some(size);
        let frame_bytes = (format.container.get() * format.channels.count()) as u64;
        let refused = size == 0 || remaining.is_some_and(|n| n % frame_bytes != 0);
        (!refused).then(|| Samples {
            hasher: PcmHasher::new(format.channels, format.rate, format.container.stored_bits()),
            format,
            remaining,
            pending: Vec::new(),
            decoded: Vec::new(),
        })
    }

    /// Hash what belongs to `data` of the start of `bytes`; how many bytes that was.
    fn take(&mut self, bytes: &[u8]) -> usize {
        let used = self
            .remaining
            .map_or(bytes.len(), |n| n.min(bytes.len() as u64) as usize);
        self.push(&bytes[..used]);
        if let Some(n) = &mut self.remaining {
            *n -= used as u64;
        }
        used
    }

    fn push(&mut self, mut data: &[u8]) {
        let width = self.format.container.get();
        if !self.pending.is_empty() {
            let used = (width - self.pending.len()).min(data.len());
            self.pending.extend_from_slice(&data[..used]);
            data = &data[used..];
            if self.pending.len() < width {
                return;
            }
            let sample = std::mem::take(&mut self.pending);
            self.write(&sample);
            self.pending = sample;
            self.pending.clear();
        }
        let whole = data.len() / width * width;
        self.write(&data[..whole]);
        self.pending.extend_from_slice(&data[whole..]);
    }

    fn write(&mut self, raw: &[u8]) {
        self.decoded.clear();
        decode_samples(
            raw,
            self.format.container,
            Endian::Little,
            EightBit::Unsigned,
            &mut self.decoded,
        );
        self.hasher.write_interleaved(&self.decoded);
    }

    /// The hash, unless the samples end inside a frame or there are none.
    fn finish(self) -> Option<PcmHash> {
        if !self.pending.is_empty() {
            return None;
        }
        let digest = self.hasher.finish().ok()?;
        (digest.frames > 0).then_some(digest.hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pcm_hash_reader;
    use audio_fixtures::testkit::{WavBuilder, WavFormat};
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;
    use std::io::Cursor;

    /// The file's bytes in pieces of the given sizes, repeated as long as needed.
    fn streamed(bytes: &[u8], pieces: &[usize]) -> Option<PcmHash> {
        let mut hasher = WavPcmStreamHasher::new();
        let mut rest = bytes;
        for &size in pieces.iter().cycle() {
            if rest.is_empty() {
                break;
            }
            let (piece, tail) = rest.split_at(size.min(rest.len()));
            hasher.update(piece);
            rest = tail;
        }
        hasher.finish()
    }

    fn from_file(bytes: &[u8]) -> Option<PcmHash> {
        pcm_hash_reader(Cursor::new(bytes)).ok()
    }

    fn dr40x() -> WavBuilder {
        WavBuilder::new().rate(96_000).bits(24).frames(700)
    }

    #[test]
    fn a_plain_wav_hashes_as_the_file_does_in_any_piece_size() {
        let wav = dr40x().build();
        let want = from_file(&wav).expect("a hashable WAV");
        for size in [1, 2, 3, 5, 7, 11, 12, 13, 44, 4096, wav.len()] {
            assert_eq!(streamed(&wav, &[size]), Some(want.clone()), "{size}");
        }
    }

    #[test]
    fn a_default_hasher_is_a_new_one() {
        let wav = dr40x().build();
        let mut hasher = WavPcmStreamHasher::default();
        hasher.update(&wav);
        assert_eq!(hasher.finish(), from_file(&wav));
        assert_eq!(WavPcmStreamHasher::default().finish(), None);
    }

    #[test]
    fn chunks_around_the_audio_do_not_matter() {
        let wav = dr40x()
            .leading_chunk(b"bext", [7u8; 601])
            .chunk(b"LIST", b"INFOabc")
            .trailing_chunk(b"cue ", [0u8; 76])
            .build();
        assert_eq!(streamed(&wav, &[5]), from_file(&wav));
        assert!(from_file(&wav).is_some());
        // The same audio without them is the same hash.
        assert_eq!(streamed(&wav, &[5]), streamed(&dr40x().build(), &[5]));
    }

    #[test]
    fn a_data_chunk_that_runs_to_the_end_of_the_file_is_hashed_to_the_end() {
        let wav = dr40x().claim_data_len(0xFFFF_FFFF).build();
        assert_eq!(streamed(&wav, &[9]), from_file(&wav));
        assert!(from_file(&wav).is_some());
    }

    #[test]
    fn what_the_file_hash_refuses_is_nothing() {
        let float = WavBuilder::new()
            .format(WavFormat::Float)
            .bits(32)
            .frames(50)
            .build();
        let empty = WavBuilder::new().frames(0).build();
        let truncated = dr40x().claim_data_len(1_000_000).build();
        let cut = dr40x().build()[..200].to_vec();
        let three = WavBuilder::new().channels(3).frames(50).build();
        let partial = WavBuilder::new()
            .data_bytes(vec![1; 6])
            .claim_data_len(0xFFFF_FFFF)
            .build();
        let no_fmt = dr40x().without_fmt().build();
        let no_data = dr40x().without_data().build();
        for (what, bytes) in [
            ("float", float),
            ("empty", empty),
            ("truncated", truncated),
            ("cut short", cut),
            ("three channels", three),
            ("partial frame", partial),
            ("no fmt", no_fmt),
            ("no data", no_data),
            ("not a wav", b"fLaC and then some bytes".to_vec()),
            ("nothing", Vec::new()),
        ] {
            assert_eq!(from_file(&bytes), None, "{what}: the file hash refuses it");
            assert_eq!(streamed(&bytes, &[6]), None, "{what}");
        }
    }

    #[test]
    fn data_before_fmt_is_nothing_even_though_the_file_hash_can_read_it() {
        let wav = dr40x().build();
        // Swap the `fmt ` (8 + 16) and `data` chunks of 12 + 24 + (8 + data).
        let (head, rest) = wav.split_at(12);
        let (fmt, data) = rest.split_at(24);
        let swapped = [head, data, fmt].concat();
        assert!(from_file(&swapped).is_some());
        assert_eq!(streamed(&swapped, &[100]), None);
    }

    #[test]
    fn bytes_after_the_data_chunk_are_not_looked_at() {
        let mut wav = dr40x().build();
        let want = from_file(&wav);
        wav.extend_from_slice(b"trailing garbage that is no chunk at all");
        assert_eq!(streamed(&wav, &[13]), want);
    }

    /// Chunks of hand-made shape: what `iff::walk` and `parse_fmt` decide, the streaming
    /// parse must decide the same.
    fn fmt16() -> Vec<u8> {
        crate::fixtures::wav_fmt(1, 2, 44_100, 4, 16)[8..].to_vec()
    }

    fn data_of(values: &[i32]) -> Vec<u8> {
        crate::fixtures::chunk(b"data", &crate::fixtures::le_samples(values, 2))
    }

    #[test]
    fn fmt_chunks_of_odd_or_long_length_are_read_as_the_file_hash_reads_them() {
        use crate::fixtures::{chunk, riff};
        let data = data_of(&[0, -1, 32_767, -32_768, 1, 256]);
        let mut odd = fmt16();
        odd.push(0);
        let mut long = fmt16();
        long.extend([0u8; 40]);
        for (what, fmt) in [("odd", odd), ("longer than 40", long), ("plain", fmt16())] {
            let wav = riff(&[chunk(b"fmt ", &fmt), data.clone()]);
            let want = from_file(&wav);
            assert!(want.is_some(), "{what}: the file hash reads it");
            for pieces in [[1usize], [7], [4096]] {
                assert_eq!(streamed(&wav, &pieces), want, "{what} {pieces:?}");
            }
        }
    }

    #[test]
    fn the_first_fmt_and_the_first_data_chunk_win() {
        use crate::fixtures::{chunk, riff, wav_fmt};
        let first = data_of(&[1, 2, 3, 4]);
        let second = data_of(&[9, 9, 9, 9]);
        let other_fmt = wav_fmt(1, 1, 8_000, 2, 16);
        let wav = riff(&[chunk(b"fmt ", &fmt16()), other_fmt, first.clone(), second]);
        let want = from_file(&wav);
        assert!(want.is_some());
        assert_eq!(streamed(&wav, &[3]), want);
        // Only the first `data` is hashed: the same as a file without the second.
        let plain = riff(&[chunk(b"fmt ", &fmt16()), first]);
        assert_eq!(streamed(&wav, &[3]), from_file(&plain));
    }

    fn builders() -> impl Strategy<Value = WavBuilder> {
        let format = prop_oneof![
            Just(WavFormat::Pcm),
            Just(WavFormat::Float),
            Just(WavFormat::Extensible {
                valid_bits: 16,
                subformat: 1
            }),
        ];
        let bits = prop_oneof![Just(8u16), Just(12), Just(16), Just(20), Just(24), Just(32)];
        (
            format,
            1u16..=3,
            bits,
            prop_oneof![Just(8_000u32), Just(44_100), Just(96_000)],
            0u32..400,
            proptest::collection::vec((0usize..3, 0usize..40), 0..4),
            any::<bool>(),
        )
            .prop_map(
                |(format, channels, bits, rate, frames, chunks, unbounded)| {
                    let mut builder = WavBuilder::new()
                        .format(format)
                        .channels(channels)
                        .bits(bits)
                        .rate(rate)
                        .frames(frames);
                    for (place, len) in chunks {
                        let payload = vec![0xA5u8; len];
                        builder = match place {
                            0 => builder.leading_chunk(b"JUNK", payload),
                            1 => builder.chunk(b"LIST", payload),
                            _ => builder.trailing_chunk(b"cue ", payload),
                        };
                    }
                    if unbounded {
                        builder = builder.claim_data_len(0xFFFF_FFFF);
                    }
                    builder
                },
            )
    }

    proptest! {
        // A fixed seed: every run explores the same cases, so coverage is repeatable.
        #![proptest_config(ProptestConfig {
            cases: 256,
            rng_seed: proptest::test_runner::RngSeed::Fixed(0x4d44_4d41),
            ..ProptestConfig::default()
        })]

        /// Whatever the chunking, and wherever the file is cut, the streamed hash is the
        /// file-based one.
        #[test]
        fn streaming_equals_the_file_hash_for_any_chunking(
            builder in builders(),
            pieces in proptest::collection::vec(1usize..3000, 1..6),
            cut in proptest::option::of(any::<usize>()),
        ) {
            let mut bytes = builder.build();
            if let Some(cut) = cut {
                let len = cut % (bytes.len() + 1);
                bytes.truncate(len);
            }
            prop_assert_eq!(streamed(&bytes, &pieces), from_file(&bytes));
        }
    }
}
