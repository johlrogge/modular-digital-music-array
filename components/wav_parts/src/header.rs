//! The fixed 654-byte header of a part:
//!
//! ```text
//!   0  RIFF <size> WAVE
//!  12  fmt  <16>   PCM format
//!  36  bext <602>  broadcast extension; TimeReference at body offset 338
//!  646 data <size> the audio follows
//! ```
//!
//! Every part has this layout, so a size can be patched without parsing: that is what
//! `sync` and `repair` do.

use crate::format::PcmFormat;

pub(crate) const HEADER_LEN: u64 = 654;
pub(crate) const RIFF_SIZE_AT: u64 = 4;
pub(crate) const DATA_SIZE_AT: u64 = 650;
const FMT_AT: usize = 20;
const BEXT_AT: usize = 36;
const BEXT_BODY: usize = 44;
const BEXT_BODY_LEN: usize = 602;
const BEXT_ORIGINATOR: usize = BEXT_BODY + 256;
const TIME_REFERENCE_AT: usize = BEXT_BODY + 338;
const BEXT_VERSION_AT: usize = BEXT_BODY + 346;
const DATA_AT: usize = 646;
const PCM: u16 = 1;
const ORIGINATOR: &[u8] = b"mdma-capture";

/// The RIFF size field for `data_bytes` of audio: everything after the first 8 bytes, with
/// the pad byte an odd-sized `data` chunk is followed by.
pub(crate) fn riff_size(data_bytes: u64) -> u32 {
    (HEADER_LEN - 8 + data_bytes + (data_bytes & 1)) as u32
}

pub(crate) fn header(format: PcmFormat, time_reference: u64, data_bytes: u64) -> Vec<u8> {
    let mut h = vec![0u8; HEADER_LEN as usize];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&riff_size(data_bytes).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    let block_align = format.frame_bytes() as u16;
    h[FMT_AT..FMT_AT + 2].copy_from_slice(&PCM.to_le_bytes());
    h[FMT_AT + 2..FMT_AT + 4].copy_from_slice(&format.channels().to_le_bytes());
    h[FMT_AT + 4..FMT_AT + 8].copy_from_slice(&format.rate().to_le_bytes());
    let byte_rate = format.rate() * u32::from(block_align);
    h[FMT_AT + 8..FMT_AT + 12].copy_from_slice(&byte_rate.to_le_bytes());
    h[FMT_AT + 12..FMT_AT + 14].copy_from_slice(&block_align.to_le_bytes());
    h[FMT_AT + 14..FMT_AT + 16].copy_from_slice(&format.bits().to_le_bytes());
    h[BEXT_AT..BEXT_AT + 4].copy_from_slice(b"bext");
    h[BEXT_AT + 4..BEXT_AT + 8].copy_from_slice(&(BEXT_BODY_LEN as u32).to_le_bytes());
    h[BEXT_ORIGINATOR..BEXT_ORIGINATOR + ORIGINATOR.len()].copy_from_slice(ORIGINATOR);
    h[TIME_REFERENCE_AT..TIME_REFERENCE_AT + 4]
        .copy_from_slice(&(time_reference as u32).to_le_bytes());
    h[TIME_REFERENCE_AT + 4..TIME_REFERENCE_AT + 8]
        .copy_from_slice(&((time_reference >> 32) as u32).to_le_bytes());
    h[BEXT_VERSION_AT..BEXT_VERSION_AT + 2].copy_from_slice(&1u16.to_le_bytes());
    h[DATA_AT..DATA_AT + 4].copy_from_slice(b"data");
    h[DATA_SIZE_AT as usize..DATA_SIZE_AT as usize + 4]
        .copy_from_slice(&(data_bytes as u32).to_le_bytes());
    h
}

/// The format and TimeReference of a header this module wrote, or why it is not one.
pub(crate) fn read_header(h: &[u8]) -> Result<(PcmFormat, u64), &'static str> {
    if h.len() < HEADER_LEN as usize {
        return Err("shorter than a part header");
    }
    let u16_at = |at: usize| u16::from_le_bytes([h[at], h[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes([h[at], h[at + 1], h[at + 2], h[at + 3]]);
    if &h[0..4] != b"RIFF" || &h[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file");
    }
    if &h[12..16] != b"fmt " || u32_at(16) != 16 || u16_at(FMT_AT) != PCM {
        return Err("no PCM fmt chunk where a part has it");
    }
    if &h[BEXT_AT..BEXT_AT + 4] != b"bext" || u32_at(BEXT_AT + 4) != BEXT_BODY_LEN as u32 {
        return Err("no bext chunk where a part has it");
    }
    if &h[DATA_AT..DATA_AT + 4] != b"data" {
        return Err("no data chunk where a part has it");
    }
    let format = PcmFormat::new(u32_at(FMT_AT + 4), u16_at(FMT_AT + 2), u16_at(FMT_AT + 14))
        .map_err(|_| "unsupported PCM format")?;
    let time_reference =
        u64::from(u32_at(TIME_REFERENCE_AT)) | (u64::from(u32_at(TIME_REFERENCE_AT + 4)) << 32);
    Ok((format, time_reference))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_is_654_bytes_and_reads_back() {
        let format = PcmFormat::new(96_000, 2, 24).unwrap();
        let h = header(format, 0x1_0000_0002, 600);
        assert_eq!(h.len(), 654);
        assert_eq!(read_header(&h).unwrap(), (format, 0x1_0000_0002));
    }

    #[test]
    fn sizes_cover_the_audio_and_its_pad_byte() {
        assert_eq!(riff_size(600), 646 + 600);
        assert_eq!(riff_size(9), 646 + 10);
    }

    #[test]
    fn a_foreign_header_is_refused() {
        let mut h = header(PcmFormat::new(48_000, 2, 16).unwrap(), 0, 0);
        h[36] = b'X';
        assert!(read_header(&h).is_err());
        assert!(read_header(&h[..100]).is_err());
    }
}
