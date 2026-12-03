//! FLAC: decode with claxon over a synthesized stream (`fLaC`, the file's
//! STREAMINFO, then the audio frames) so the decoder never sees any other
//! metadata or tags.

use std::convert::Infallible;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::panic::{catch_unwind, AssertUnwindSafe};

use music_primitives::PcmHash;

use super::{
    AudioHashError, Channels, DecodeError, PartDigest, PcmHashError, PcmHasher, PcmInfo,
    SampleEncoding, SampleRate, StoredBits, Unsupported,
};
use crate::tags::be_u32;
use crate::{flac, Container};

const C: Container = Container::Flac;
const STREAMINFO_LEN: usize = 34;

// Catching a decoder panic needs unwinding.
#[cfg(panic = "abort")]
compile_error!("pcm::flac relies on catch_unwind");

struct StreamInfo {
    rate: SampleRate,
    channels: Channels,
    bits: StoredBits,
    /// 0 = unknown.
    total_samples: u64,
    /// All zero = not set.
    md5: [u8; 16],
}

/// The bit fields of STREAMINFO that we use, before validation.
#[derive(Debug, PartialEq, Eq)]
struct Unpacked {
    rate: u32,
    channels: u32,
    bits_per_sample: u8,
    total_samples: u64,
    md5: [u8; 16],
}

fn unpack_streaminfo(b: &[u8; STREAMINFO_LEN]) -> Unpacked {
    // bytes 10..18: 20 bits rate, 3 bits channels-1, 5 bits bps-1, 36 bits total
    let mut md5 = [0u8; 16];
    md5.copy_from_slice(&b[18..34]);
    Unpacked {
        rate: (u32::from(b[10]) << 12) | (u32::from(b[11]) << 4) | u32::from(b[12] >> 4),
        channels: u32::from((b[12] >> 1) & 0x07) + 1,
        bits_per_sample: (((b[12] & 1) << 4) | (b[13] >> 4)) + 1,
        total_samples: (u64::from(b[13] & 0x0F) << 32) | u64::from(be_u32(b, 14)),
        md5,
    }
}

fn parse_streaminfo(b: &[u8; STREAMINFO_LEN]) -> Result<StreamInfo, PcmHashError> {
    let u = unpack_streaminfo(b);
    Ok(StreamInfo {
        rate: SampleRate::new(u.rate)
            .ok_or_else(|| PcmHashError::malformed(C, "zero sample rate"))?,
        channels: Channels::from_field(u.channels, C)?,
        // 1..=32 by construction of the 5-bit field.
        bits: StoredBits::new(u.bits_per_sample)
            .ok_or(PcmHashError::Decode("bad bits per sample"))?,
        total_samples: u.total_samples,
        md5: u.md5,
    })
}

fn map_claxon<E>(e: claxon::Error) -> DecodeError<E> {
    DecodeError::Audio(match e {
        claxon::Error::IoError(e) => PcmHashError::Container(AudioHashError::Io(e)),
        claxon::Error::FormatError(s) => PcmHashError::Decode(s),
        claxon::Error::Unsupported(s) => PcmHashError::Unsupported(Unsupported::FlacDecoder(s)),
    })
}

/// Run a call into the decoder in a catch_unwind: a decoder bug must fail this one file, not
/// the caller. Only the decoder is guarded: a panic in the caller's `on_block` is the caller's
/// and goes on unwinding.
fn guarded<T, E>(call: impl FnOnce() -> claxon::Result<T>) -> Result<T, DecodeError<E>> {
    catch_unwind(AssertUnwindSafe(call))
        .map_err(|_| DecodeError::Audio(PcmHashError::DecoderPanic))?
        .map_err(map_claxon)
}

/// Decode every frame of `stream` into `hasher`, checking each block against
/// STREAMINFO, and hand each block, interleaved, to `on_block`.
fn decode<R: Read, E>(
    stream: R,
    si: &StreamInfo,
    hasher: &mut PcmHasher,
    on_block: &mut impl FnMut(&[i32]) -> Result<(), E>,
) -> Result<(), DecodeError<E>> {
    let mut reader = guarded(|| claxon::FlacReader::new(stream))?;
    let mut frames = reader.blocks();
    let mut buf: Vec<i32> = Vec::new();
    let mut interleaved: Vec<i32> = Vec::new();
    let channels = si.channels.count();
    while let Some(block) = guarded(|| frames.read_next_or_eof(buf))? {
        if block.channels() as usize != channels {
            return Err(PcmHashError::Decode("frame channel count differs from STREAMINFO").into());
        }
        let planes: [&[i32]; 2] = [block.channel(0), block.channel(channels as u32 - 1)];
        // Mono: both entries are channel 0, only the first is used.
        let planes = &planes[..channels];
        if planes
            .iter()
            .flat_map(|p| p.iter())
            .any(|&s| !si.bits.fits(s))
        {
            return Err(PcmHashError::Decode("sample exceeds STREAMINFO bits per sample").into());
        }
        interleaved.clear();
        for i in 0..planes[0].len() {
            interleaved.extend(planes.iter().map(|p| p[i]));
        }
        hasher.write_interleaved(&interleaved);
        on_block(&interleaved).map_err(DecodeError::Block)?;
        buf = block.into_buffer();
    }
    Ok(())
}

/// The audio range, the raw STREAMINFO bytes and the parsed STREAMINFO.
fn load_streaminfo<R: Read + Seek>(
    r: &mut R,
    file_len: u64,
) -> Result<(std::ops::Range<u64>, [u8; STREAMINFO_LEN], StreamInfo), PcmHashError> {
    let l = flac::layout(r, file_len)?;
    let range = l
        .streaminfo
        .ok_or_else(|| PcmHashError::malformed(C, "STREAMINFO is not the first metadata block"))?;
    let mut si_bytes = [0u8; STREAMINFO_LEN];
    r.seek(SeekFrom::Start(range.start))?;
    r.read_exact(&mut si_bytes)?;
    let si = parse_streaminfo(&si_bytes)?;
    Ok((l.audio, si_bytes, si))
}

/// The stream properties STREAMINFO declares. No samples are decoded.
pub(crate) fn info<R: Read + Seek>(r: &mut R, file_len: u64) -> Result<PcmInfo, PcmHashError> {
    let (_, _, si) = load_streaminfo(r, file_len)?;
    Ok(PcmInfo {
        container: C,
        channels: si.channels.count() as u8,
        sample_rate: si.rate.get(),
        frames: si.total_samples,
        bits_per_sample: si.bits.get(),
        encoding: SampleEncoding::Other(*b"flac"),
    })
}

pub(crate) fn hash<R: Read + Seek>(r: &mut R, file_len: u64) -> Result<PcmHash, PcmHashError> {
    match decode_blocks(r, file_len, |_| Ok::<(), Infallible>(())) {
        Ok(digest) => Ok(digest.pcm_hash),
        Err(DecodeError::Audio(e)) => Err(e),
        Err(DecodeError::Block(never)) => match never {},
    }
}

/// The one decode of a FLAC: every block, interleaved, goes to `on_block` as it is hashed, and
/// the file is checked against its STREAMINFO (sample count, MD5) when the last block is read.
/// A decoder panic is an error of this file; a panic of `on_block` is not caught.
pub(crate) fn decode_blocks<R: Read + Seek, E>(
    r: &mut R,
    file_len: u64,
    mut on_block: impl FnMut(&[i32]) -> Result<(), E>,
) -> Result<PartDigest, DecodeError<E>> {
    let (audio, si_bytes, si) = load_streaminfo(r, file_len)?;

    let mut head = b"fLaC".to_vec();
    head.extend([0x80, 0, 0, STREAMINFO_LEN as u8]);
    head.extend(si_bytes);
    r.seek(SeekFrom::Start(audio.start))?;
    let stream = Cursor::new(head).chain(r.by_ref().take(audio.end - audio.start));

    let mut hasher = PcmHasher::new(si.channels, si.rate, si.bits);
    if si.md5 != [0u8; 16] {
        hasher = hasher.with_md5();
    }
    decode(stream, &si, &mut hasher, &mut on_block)?;
    let digest = hasher.finish()?;

    if digest.frames == 0 {
        return Err(PcmHashError::no_audio().into());
    }
    if si.total_samples != 0 && si.total_samples != digest.frames {
        return Err(PcmHashError::SampleCountMismatch {
            declared: si.total_samples,
            decoded: digest.frames,
        }
        .into());
    }
    if let Some(md5) = digest.md5 {
        if md5 != si.md5 {
            return Err(PcmHashError::Md5Mismatch.into());
        }
    }
    Ok(PartDigest {
        info: PcmInfo {
            container: C,
            channels: si.channels.count() as u8,
            sample_rate: si.rate.get(),
            frames: digest.frames,
            bits_per_sample: si.bits.get(),
            encoding: SampleEncoding::Other(*b"flac"),
        },
        pcm_hash: digest.hash,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::flac_streaminfo;
    use pretty_assertions::assert_eq;

    fn unpack(rate: u32, channels: u8, bits: u8, total: u64, md5: [u8; 16]) -> Unpacked {
        let b: [u8; STREAMINFO_LEN] = flac_streaminfo(rate, channels, bits, total, md5)
            .try_into()
            .unwrap();
        unpack_streaminfo(&b)
    }

    #[test]
    fn a_decoder_panic_is_an_error_of_the_file() {
        let error = guarded::<(), Infallible>(|| panic!("decoder bug")).unwrap_err();
        assert!(
            matches!(error, DecodeError::Audio(PcmHashError::DecoderPanic)),
            "{error}"
        );
    }

    #[test]
    fn a_decoder_result_passes_through_the_guard() {
        assert_eq!(guarded::<_, Infallible>(|| Ok(7)).unwrap(), 7);
    }

    #[test]
    fn each_kind_of_claxon_error_maps_to_its_own_error() {
        let io = map_claxon::<Infallible>(claxon::Error::IoError(std::io::Error::other("disk")));
        assert!(
            matches!(
                io,
                DecodeError::Audio(PcmHashError::Container(AudioHashError::Io(_)))
            ),
            "{io}"
        );

        let format = map_claxon::<Infallible>(claxon::Error::FormatError("bad frame"));
        assert!(
            matches!(
                format,
                DecodeError::Audio(PcmHashError::Decode("bad frame"))
            ),
            "{format}"
        );

        let unsupported = map_claxon::<Infallible>(claxon::Error::Unsupported("exotic"));
        assert!(
            matches!(
                unsupported,
                DecodeError::Audio(PcmHashError::Unsupported(Unsupported::FlacDecoder(
                    "exotic"
                )))
            ),
            "{unsupported}"
        );
    }

    #[test]
    fn streaminfo_fields_unpack_at_their_bit_positions() {
        let md5 = [0xA5; 16];
        // Every field at its maximum: exercises the low nibble of byte 12
        // (rate), the bps MSB in byte 12, and the high nibble of total in
        // byte 13.
        assert_eq!(
            unpack(0xF_FFFF, 8, 32, (1 << 36) - 1, md5),
            Unpacked {
                rate: 0xF_FFFF,
                channels: 8,
                bits_per_sample: 32,
                total_samples: (1 << 36) - 1,
                md5,
            }
        );
        // Distinct values in every field, bps MSB set (17 = 0b10001).
        assert_eq!(
            unpack(0x1_2345, 3, 17, 0x9_8765_4321, [7; 16]),
            Unpacked {
                rate: 0x1_2345,
                channels: 3,
                bits_per_sample: 17,
                total_samples: 0x9_8765_4321,
                md5: [7; 16],
            }
        );
        // bps MSB clear, total high nibble clear.
        assert_eq!(
            unpack(44100, 2, 16, 3, md5),
            Unpacked {
                rate: 44100,
                channels: 2,
                bits_per_sample: 16,
                total_samples: 3,
                md5,
            }
        );
    }
}
