//! WAV: parse `fmt ` into a [`RawPcmLayout`], reusing AudioHash v1's chunk walk.

use std::io::{Read, Seek, SeekFrom};

use super::raw::{ContainerBytes, EightBit, RawPcmLayout};
use super::{ByteOrder, Channels, PcmHashError, PcmInfo, SampleEncoding, SampleRate, Unsupported};
use crate::iff::Endian;
use crate::tags::{le_u16, le_u32};
use crate::{wav, Container};

const C: Container = Container::Wav;

const FORMAT_PCM: u16 = 1;
const FORMAT_FLOAT: u16 = 3;
const FORMAT_EXTENSIBLE: u16 = 0xFFFE;
/// Bytes 4..16 of the SubFormat GUID `xxxxxxxx-0000-0010-8000-00aa00389b71`.
const GUID_TAIL: [u8; 12] = [
    0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];
/// WAVEFORMATEXTENSIBLE: 18-byte WAVEFORMATEX + 22 bytes.
const EXTENSIBLE_LEN: u64 = 40;

/// The stream properties of a WAV [`layout`] accepts. Bits are the stored
/// width, which is what the hash uses.
pub(crate) fn info<R: Read + Seek>(r: &mut R, file_len: u64) -> Result<PcmInfo, PcmHashError> {
    let l = layout(r, file_len)?;
    Ok(PcmInfo {
        container: C,
        channels: l.channels().count() as u8,
        sample_rate: l.rate().get(),
        frames: l.frames(),
        // At most 32: the container is at most 4 bytes.
        bits_per_sample: (l.container_bytes() * 8) as u8,
        encoding: SampleEncoding::Pcm {
            order: ByteOrder::Little,
        },
    })
}

/// What a WAV's `fmt ` chunk says that the hash needs.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WavFormat {
    pub container: ContainerBytes,
    pub channels: Channels,
    pub rate: SampleRate,
}

/// How many bytes of the `fmt ` payload [`parse_fmt`] reads.
pub(crate) fn fmt_bytes_needed(fmt_len: u64) -> usize {
    fmt_len.min(EXTENSIBLE_LEN) as usize
}

pub(crate) fn layout<R: Read + Seek>(
    r: &mut R,
    file_len: u64,
) -> Result<RawPcmLayout, PcmHashError> {
    let l = wav::layout(r, file_len)?;
    let fmt_len = l.fmt.end - l.fmt.start;
    let mut fmt = vec![0u8; fmt_bytes_needed(fmt_len)];
    r.seek(SeekFrom::Start(l.fmt.start))?;
    r.read_exact(&mut fmt)?;
    let format = parse_fmt(&fmt, fmt_len)?;

    // `data` must be whole frames. With an unbounded (0xFFFFFFFF) data size
    // the payload runs to EOF, so a trailing chunk of whole frames is hashed
    // as audio (consistent with AudioHash v1); anything else is Malformed.
    RawPcmLayout::new(
        Endian::Little,
        EightBit::Unsigned,
        format.container,
        format.channels,
        format.rate,
        l.data,
    )
    .ok_or_else(|| PcmHashError::malformed(C, "data is not a whole number of frames"))
}

/// The format a `fmt ` chunk of `fmt_len` bytes declares, from its first
/// [`fmt_bytes_needed`] bytes. Shared by the file hash and the streaming one.
pub(crate) fn parse_fmt(fmt: &[u8], fmt_len: u64) -> Result<WavFormat, PcmHashError> {
    if fmt_len < 16 {
        return Err(PcmHashError::malformed(
            C,
            "fmt chunk shorter than 16 bytes",
        ));
    }
    let mut tag = le_u16(fmt, 0);
    if tag == FORMAT_EXTENSIBLE {
        if fmt_len < EXTENSIBLE_LEN {
            return Err(PcmHashError::malformed(C, "extensible fmt chunk too short"));
        }
        let guid = &fmt[24..40];
        if guid[4..] != GUID_TAIL {
            return Err(PcmHashError::Unsupported(Unsupported::WavUnknownSubFormat));
        }
        tag = match le_u32(guid, 0) {
            1 => FORMAT_PCM,
            3 => FORMAT_FLOAT,
            _ => return Err(PcmHashError::Unsupported(Unsupported::WavNonPcmSubFormat)),
        };
    }
    match tag {
        FORMAT_PCM => {}
        FORMAT_FLOAT => return Err(PcmHashError::Unsupported(Unsupported::WavFloat)),
        _ => return Err(PcmHashError::Unsupported(Unsupported::WavNonPcmFormat)),
    }

    let channel_count = le_u16(fmt, 2);
    let channels = Channels::from_field(u32::from(channel_count), C)?;
    let rate = SampleRate::new(le_u32(fmt, 4))
        .ok_or_else(|| PcmHashError::malformed(C, "zero sample rate"))?;
    let block_align = le_u16(fmt, 12);
    if block_align == 0 || !block_align.is_multiple_of(channel_count) {
        return Err(PcmHashError::malformed(
            C,
            "block align is not a multiple of the channel count",
        ));
    }
    // ADR-012: stored bits come from the block align; wBitsPerSample,
    // wValidBitsPerSample and dwChannelMask are ignored.
    let container = ContainerBytes::new(block_align / channel_count).ok_or(
        PcmHashError::Unsupported(Unsupported::WavContainerOver4Bytes),
    )?;
    Ok(WavFormat {
        container,
        channels,
        rate,
    })
}
