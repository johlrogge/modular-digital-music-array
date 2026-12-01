//! The RIFF/WAVE chunk headers of a recorder's WAV file.
//!
//! Only chunk headers and the `fmt ` body are read; the audio is seeked over, never read. A
//! multi-GB take is described by a few hundred bytes of I/O (the card reads at about 10 MB/s).

use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};
use thiserror::Error;

/// The four-character code of a RIFF chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChunkId([u8; 4]);

impl ChunkId {
    pub const fn new(id: [u8; 4]) -> Self {
        Self(id)
    }
}

impl fmt::Display for ChunkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&String::from_utf8_lossy(&self.0))
    }
}

/// How the samples of a stream are laid out. Two files can be one recording only if this is equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StreamFormat {
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
    /// Bytes of one frame (one sample of every channel), as the file says.
    pub block_align: u16,
}

impl StreamFormat {
    /// Bytes of audio per second.
    pub fn bytes_per_second(&self) -> u64 {
        u64::from(self.sample_rate) * u64::from(self.block_align)
    }
}

/// Shared by the tests of every crate that builds takes (feature `test-support`).
#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    use super::StreamFormat;

    /// What the DR-40X records: 24-bit, 96 kHz, stereo.
    pub const DR40X_FORMAT: StreamFormat = StreamFormat {
        channels: 2,
        sample_rate: 96_000,
        bits_per_sample: 24,
        block_align: 6,
    };
}

impl fmt::Display for StreamFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let channels = match self.channels {
            1 => "mono".to_string(),
            2 => "stereo".to_string(),
            n => format!("{n} channels"),
        };
        write!(
            f,
            "{}-bit {} kHz {channels}",
            self.bits_per_sample,
            f64::from(self.sample_rate) / 1000.0
        )
    }
}

/// What the chunk headers of a WAV file say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WavInfo {
    pub format: StreamFormat,
    /// The size of the `data` chunk: the audio, exactly.
    pub data_size: u64,
    /// The chunks after `data`, in order (a recorder's `cue ` markers, for one). A file the
    /// recorder finished writes none: a trailing chunk means something edited it afterwards.
    pub trailing_chunks: Vec<ChunkId>,
    pub file_len: u64,
}

/// Why a file is not a WAV this crate can describe.
#[derive(Debug, Error)]
pub enum RiffError {
    #[error("read failed: {0}")]
    Io(#[from] io::Error),
    #[error("not a RIFF file")]
    NotRiff,
    #[error("a RIFF file, but not WAVE")]
    NotWave,
    #[error("RF64 and streaming sizes are not supported")]
    UnsupportedSize,
    #[error("no `fmt ` chunk")]
    NoFormat,
    #[error("`fmt ` chunk is not PCM or its fields are zero")]
    BadFormat,
    #[error("no `data` chunk")]
    NoData,
    #[error("a chunk runs past the end of the file")]
    Truncated,
    #[error("more than {MAX_CHUNKS} chunks")]
    TooManyChunks,
    #[error("more than one `data` chunk")]
    DuplicateData,
}

/// The most chunk headers read. A recorder's file has two or three; a hostile one must not make
/// the service walk a whole card's worth of tiny chunks.
const MAX_CHUNKS: usize = 64;
const PCM: u16 = 1;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
/// The size of a chunk header: id and little-endian u32 size.
const CHUNK_HEADER: u64 = 8;
const MIN_FMT_BODY: u64 = 16;
const STREAMING_SIZE: u32 = u32::MAX;

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// The chunk headers of the WAV file in `source`.
pub fn parse_wav<R: Read + Seek>(source: &mut R) -> Result<WavInfo, RiffError> {
    let file_len = source.seek(SeekFrom::End(0))?;
    source.seek(SeekFrom::Start(0))?;
    let mut riff = [0u8; 12];
    if source.read_exact(&mut riff).is_err() {
        return Err(RiffError::NotRiff);
    }
    match &riff[0..4] {
        b"RIFF" => {}
        b"RF64" => return Err(RiffError::UnsupportedSize),
        _ => return Err(RiffError::NotRiff),
    }
    if &riff[8..12] != b"WAVE" {
        return Err(RiffError::NotWave);
    }

    let mut format = None;
    let mut data_size = None;
    let mut trailing = Vec::new();
    let mut at = 12u64;
    let mut chunks = 0;
    while at + CHUNK_HEADER <= file_len {
        chunks += 1;
        if chunks > MAX_CHUNKS {
            return Err(RiffError::TooManyChunks);
        }
        source.seek(SeekFrom::Start(at))?;
        let mut header = [0u8; 8];
        source.read_exact(&mut header)?;
        let id = [header[0], header[1], header[2], header[3]];
        let size = u32_at(&header, 4);
        if size == STREAMING_SIZE {
            return Err(RiffError::UnsupportedSize);
        }
        let size = u64::from(size);
        let body = at + CHUNK_HEADER;
        match &id {
            b"fmt " => {
                if size < MIN_FMT_BODY || body + size > file_len {
                    return Err(RiffError::BadFormat);
                }
                let mut fmt = [0u8; 16];
                source.read_exact(&mut fmt)?;
                let tag = u16_at(&fmt, 0);
                let parsed = StreamFormat {
                    channels: u16_at(&fmt, 2),
                    sample_rate: u32_at(&fmt, 4),
                    bits_per_sample: u16_at(&fmt, 14),
                    block_align: u16_at(&fmt, 12),
                };
                if (tag != PCM && tag != WAVE_FORMAT_EXTENSIBLE) || parsed.bytes_per_second() == 0 {
                    return Err(RiffError::BadFormat);
                }
                format = Some(parsed);
            }
            b"data" => {
                if data_size.is_some() {
                    return Err(RiffError::DuplicateData);
                }
                if body + size > file_len {
                    return Err(RiffError::Truncated);
                }
                data_size = Some(size);
            }
            _ if data_size.is_some() => trailing.push(ChunkId::new(id)),
            _ => {}
        }
        // Chunks are padded to an even size.
        at = body + size + (size & 1);
    }
    Ok(WavInfo {
        format: format.ok_or(RiffError::NoFormat)?,
        data_size: data_size.ok_or(RiffError::NoData)?,
        trailing_chunks: trailing,
        file_len,
    })
}

/// Bytes of a WAV file with the given chunks, for tests: `RIFF`, `WAVE`, then the chunks.
#[cfg(any(test, feature = "test-support"))]
pub fn wav_bytes(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut body = b"WAVE".to_vec();
    for (id, data) in chunks {
        body.extend_from_slice(*id);
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(data);
        if data.len() % 2 == 1 {
            body.push(0);
        }
    }
    let mut file = b"RIFF".to_vec();
    file.extend_from_slice(&(body.len() as u32).to_le_bytes());
    file.extend(body);
    file
}

/// A PCM `fmt ` chunk body.
#[cfg(any(test, feature = "test-support"))]
pub fn fmt_body(format: StreamFormat) -> Vec<u8> {
    let block_align = format.block_align;
    let mut body = Vec::new();
    body.extend_from_slice(&PCM.to_le_bytes());
    body.extend_from_slice(&format.channels.to_le_bytes());
    body.extend_from_slice(&format.sample_rate.to_le_bytes());
    body.extend_from_slice(&(format.sample_rate * u32::from(block_align)).to_le_bytes());
    body.extend_from_slice(&block_align.to_le_bytes());
    body.extend_from_slice(&format.bits_per_sample.to_le_bytes());
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::io::Cursor;

    use super::testing::DR40X_FORMAT as DR40X;

    fn parse(bytes: Vec<u8>) -> Result<WavInfo, RiffError> {
        parse_wav(&mut Cursor::new(bytes))
    }

    fn plain(audio_bytes: usize) -> Vec<u8> {
        wav_bytes(&[
            (b"fmt ", fmt_body(DR40X)),
            (b"data", vec![0u8; audio_bytes]),
        ])
    }

    #[test]
    fn a_recorder_file_is_44_bytes_of_header_then_the_audio() {
        let bytes = plain(600);
        assert_eq!(bytes.len(), 44 + 600);
        assert_eq!(
            parse(bytes).unwrap(),
            WavInfo {
                format: DR40X,
                data_size: 600,
                trailing_chunks: vec![],
                file_len: 644,
            }
        );
    }

    #[test]
    fn chunks_after_the_audio_are_named_in_order_and_the_data_size_stays_the_audios() {
        // What 260309_0094.wav looks like: a `cue ` chunk after the data, and more after it.
        let cue = vec![0u8; 4 + 24 * 3];
        let bytes = wav_bytes(&[
            (b"fmt ", fmt_body(DR40X)),
            (b"data", vec![0u8; 600]),
            (b"cue ", cue),
            (b"LIST", vec![1u8; 31]),
        ]);
        let info = parse(bytes.clone()).unwrap();
        assert_eq!(info.data_size, 600);
        assert_eq!(
            info.trailing_chunks,
            [ChunkId::new(*b"cue "), ChunkId::new(*b"LIST")]
        );
        assert_eq!(info.file_len, bytes.len() as u64);
        assert!(info.file_len > 44 + 600);
    }

    #[test]
    fn chunks_before_the_audio_are_not_trailing() {
        let bytes = wav_bytes(&[
            (b"bext", vec![0u8; 602]),
            (b"fmt ", fmt_body(DR40X)),
            (b"data", vec![0u8; 8]),
        ]);
        assert_eq!(parse(bytes).unwrap().trailing_chunks, []);
    }

    #[test]
    fn an_odd_sized_chunk_is_followed_by_its_pad_byte() {
        let bytes = wav_bytes(&[
            (b"odd ", vec![7u8; 5]),
            (b"fmt ", fmt_body(DR40X)),
            (b"data", vec![0u8; 8]),
        ]);
        assert_eq!(parse(bytes).unwrap().data_size, 8);
    }

    #[test]
    fn only_headers_are_read_never_the_audio() {
        struct Counting<R> {
            inner: R,
            read: u64,
        }
        impl<R: Read> Read for Counting<R> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let n = self.inner.read(buf)?;
                self.read += n as u64;
                Ok(n)
            }
        }
        impl<R: Seek> Seek for Counting<R> {
            fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
                self.inner.seek(to)
            }
        }
        let mut source = Counting {
            inner: Cursor::new(plain(1_000_000)),
            read: 0,
        };
        parse_wav(&mut source).unwrap();
        // RIFF header, two chunk headers and the 16-byte fmt body.
        assert_eq!(source.read, 12 + 8 + 16 + 8);
    }

    #[test]
    fn what_is_not_a_pcm_wav_is_refused_with_the_reason() {
        assert!(matches!(
            parse(b"RIFX\0\0\0\0WAVE".to_vec()),
            Err(RiffError::NotRiff)
        ));
        assert!(matches!(parse(vec![1, 2, 3]), Err(RiffError::NotRiff)));
        assert!(matches!(
            parse(b"RF64\0\0\0\0WAVE".to_vec()),
            Err(RiffError::UnsupportedSize)
        ));
        assert!(matches!(
            parse(b"RIFF\0\0\0\0AVI ".to_vec()),
            Err(RiffError::NotWave)
        ));
        assert!(matches!(
            parse(wav_bytes(&[(b"data", vec![0u8; 8])])),
            Err(RiffError::NoFormat)
        ));
        assert!(matches!(
            parse(wav_bytes(&[(b"fmt ", fmt_body(DR40X))])),
            Err(RiffError::NoData)
        ));
        let mut compressed = fmt_body(DR40X);
        compressed[0] = 3; // IEEE float
        assert!(matches!(
            parse(wav_bytes(&[(b"fmt ", compressed), (b"data", vec![0u8; 8])])),
            Err(RiffError::BadFormat)
        ));
    }

    #[test]
    fn a_second_data_chunk_is_refused() {
        let bytes = wav_bytes(&[
            (b"fmt ", fmt_body(DR40X)),
            (b"data", vec![0u8; 8]),
            (b"data", vec![0u8; 8]),
        ]);
        assert!(matches!(parse(bytes), Err(RiffError::DuplicateData)));
    }

    #[test]
    fn a_file_of_endless_tiny_chunks_is_refused_after_64() {
        let mut chunks = vec![(b"fmt ", fmt_body(DR40X)), (b"data", vec![0u8; 8])];
        chunks.extend((0..70).map(|_| (b"junk", vec![0u8; 2])));
        assert!(matches!(
            parse(wav_bytes(&chunks)),
            Err(RiffError::TooManyChunks)
        ));
        // Sixty-odd is still read.
        let mut ok = vec![(b"fmt ", fmt_body(DR40X)), (b"data", vec![0u8; 8])];
        ok.extend((0..50).map(|_| (b"junk", vec![0u8; 2])));
        assert_eq!(parse(wav_bytes(&ok)).unwrap().trailing_chunks.len(), 50);
    }

    #[test]
    fn the_rate_of_the_audio_comes_from_the_block_align_the_file_says() {
        let odd = StreamFormat {
            block_align: 8,
            ..DR40X
        };
        assert_eq!(odd.bytes_per_second(), 768_000);
        let mut zero = DR40X;
        zero.block_align = 0;
        assert!(matches!(
            parse(wav_bytes(&[
                (b"fmt ", fmt_body(zero)),
                (b"data", vec![0u8; 8])
            ])),
            Err(RiffError::BadFormat)
        ));
    }

    #[test]
    fn a_data_chunk_longer_than_the_file_is_truncated() {
        let mut bytes = plain(600);
        bytes.truncate(300);
        assert!(matches!(parse(bytes), Err(RiffError::Truncated)));
    }

    #[test]
    fn a_stream_format_says_what_it_is() {
        assert_eq!(DR40X.to_string(), "24-bit 96 kHz stereo");
        assert_eq!(DR40X.bytes_per_second(), 576_000);
    }
}
