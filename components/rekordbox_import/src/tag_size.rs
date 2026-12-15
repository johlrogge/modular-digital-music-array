//! How many bytes of a lossy file are its audio, from a few small reads of its container: what
//! the probable tier ([`crate::ladder::probably_the_same`]) compares, so that rekordbox's tags and
//! artwork do not count. Nothing of the audio is read.
//!
//! - MP3: the file without its ID3v2 tag at the start (the header says its size; a footer adds
//!   10 bytes), and at the end without its ID3v1 tag (128 bytes, and the 227 of an extended
//!   `TAG+` before it) and an APEv2 tag before that (its `APETAGEX` footer says its size, which
//!   covers its items and the footer; a header adds 32 bytes). A Lyrics3 tag is not taken off:
//!   the file is then too large to be probable, and is read.
//! - M4A: the payload of its `mdat` boxes, found by walking the top-level box headers.
//!
//! A header that is not what it says (a version byte 0xFF, a size that is not syncsafe, a box
//! that does not fit the file) is no answer, and the file is read. Any other format has no answer
//! here.

use std::io::{Read, Seek, SeekFrom};

use audio_format::AudioFormat;

const ID3V1: u64 = 128;
const ID3V1_EXTENDED: u64 = 227;

/// The bytes of audio in `file` (of `size` bytes, in `format`); `None` for a format this does not
/// look into, or a container it cannot make out.
pub fn audio_bytes<F: Read + Seek>(
    format: AudioFormat,
    size: u64,
    file: &mut F,
) -> std::io::Result<Option<u64>> {
    match format {
        AudioFormat::Mp3 => mp3_audio(size, file),
        AudioFormat::M4a => mp4_audio(size, file),
        AudioFormat::Aiff | AudioFormat::Wav | AudioFormat::Flac => Ok(None),
    }
}

/// `n` bytes at `at`, or fewer at the end of the file.
fn read_at<F: Read + Seek>(file: &mut F, at: u64, n: usize) -> std::io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(at))?;
    let mut bytes = Vec::with_capacity(n);
    file.take(n as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

const APE_FOOTER: u64 = 32;

fn mp3_audio<F: Read + Seek>(size: u64, file: &mut F) -> std::io::Result<Option<u64>> {
    let head = read_at(file, 0, 10)?;
    let v2 = match head.as_slice() {
        [b'I', b'D', b'3', major, minor, flags, s0, s1, s2, s3] => {
            if *major == 0xFF || *minor == 0xFF || [s0, s1, s2, s3].iter().any(|b| **b & 0x80 != 0)
            {
                return Ok(None);
            }
            let body = (u64::from(*s0) << 21)
                | (u64::from(*s1) << 14)
                | (u64::from(*s2) << 7)
                | u64::from(*s3);
            let footer = if flags & 0x10 != 0 { 10 } else { 0 };
            10 + body + footer
        }
        _ => 0,
    };
    // the end of the audio, the tags at the end taken off one after the other
    let mut end = size;
    if end >= v2 + ID3V1 && read_at(file, end - ID3V1, 3)? == b"TAG" {
        end -= ID3V1;
        if end >= v2 + ID3V1_EXTENDED && read_at(file, end - ID3V1_EXTENDED, 4)? == b"TAG+" {
            end -= ID3V1_EXTENDED;
        }
    }
    if end >= v2 + APE_FOOTER {
        let footer = read_at(file, end - APE_FOOTER, APE_FOOTER as usize)?;
        if footer.len() == APE_FOOTER as usize && &footer[..8] == b"APETAGEX" {
            let le = |at: usize| {
                u64::from(u32::from_le_bytes([
                    footer[at],
                    footer[at + 1],
                    footer[at + 2],
                    footer[at + 3],
                ]))
            };
            let (tag, flags) = (le(12), le(20));
            let header = if flags & 0x8000_0000 != 0 { 32 } else { 0 };
            let ape = tag + header;
            if tag < APE_FOOTER || ape > end - v2 {
                return Ok(None);
            }
            end -= ape;
        }
    }
    Ok(end.checked_sub(v2))
}

fn mp4_audio<F: Read + Seek>(size: u64, file: &mut F) -> std::io::Result<Option<u64>> {
    let mut at = 0;
    let mut audio: Option<u64> = None;
    while size - at >= 8 {
        let head = read_at(file, at, 16)?;
        if head.len() < 8 {
            return Ok(None);
        }
        let short = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
        let kind = &head[4..8];
        let (length, header) = match short {
            0 => (size - at, 8),
            1 if head.len() >= 16 => (
                u64::from_be_bytes([
                    head[8], head[9], head[10], head[11], head[12], head[13], head[14], head[15],
                ]),
                16,
            ),
            1 => return Ok(None),
            n => (n, 8),
        };
        // (`size - at` cannot overflow: `at` stays within the file)
        if length < header || length > size - at {
            return Ok(None);
        }
        if kind == b"mdat" {
            audio = Some(audio.unwrap_or(0) + (length - header));
        }
        at += length;
    }
    Ok(audio)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn id3v2(body: u32, footer: bool) -> Vec<u8> {
        let mut tag = b"ID3\x04\x00".to_vec();
        tag.push(if footer { 0x10 } else { 0 });
        tag.extend((0..4).rev().map(|i| ((body >> (7 * i)) & 0x7f) as u8));
        tag.extend(vec![0; body as usize]);
        if footer {
            tag.extend(b"3DI\x04\x00\x10\x00\x00\x00\x00");
        }
        tag
    }

    fn audio_of(format: AudioFormat, bytes: Vec<u8>) -> Option<u64> {
        let size = bytes.len() as u64;
        audio_bytes(format, size, &mut Cursor::new(bytes)).unwrap()
    }

    #[test]
    fn an_mp3_is_its_bytes_without_its_id3_tags() {
        let frames = vec![0xFF; 10_000];
        assert_eq!(audio_of(AudioFormat::Mp3, frames.clone()), Some(10_000));

        let mut tagged = id3v2(500_000, false);
        tagged.extend(&frames);
        let mut v1 = b"TAG".to_vec();
        v1.resize(128, 0);
        tagged.extend(&v1);
        assert_eq!(audio_of(AudioFormat::Mp3, tagged), Some(10_000));

        let mut with_footer = id3v2(300, true);
        with_footer.extend(&frames);
        let mut extended = b"TAG+".to_vec();
        extended.resize(227, 0);
        extended.extend(&v1);
        with_footer.extend(&extended);
        assert_eq!(audio_of(AudioFormat::Mp3, with_footer), Some(10_000));
    }

    #[test]
    fn an_id3_size_that_is_not_syncsafe_is_no_answer() {
        let mut bad = b"ID3\x04\x00\x00\x80\x00\x00\x00".to_vec();
        bad.extend(vec![0xFF; 100]);
        assert_eq!(audio_of(AudioFormat::Mp3, bad), None);
    }

    fn mp4_box(kind: &[u8; 4], payload: usize) -> Vec<u8> {
        let mut b = ((payload + 8) as u32).to_be_bytes().to_vec();
        b.extend(kind);
        b.extend(vec![0; payload]);
        b
    }

    #[test]
    fn an_m4a_is_the_payload_of_its_mdat_boxes() {
        let mut file = mp4_box(b"ftyp", 24);
        file.extend(mp4_box(b"moov", 600_000)); // the tags and the artwork
        file.extend(mp4_box(b"mdat", 4_000_000));
        file.extend(mp4_box(b"free", 100));
        assert_eq!(audio_of(AudioFormat::M4a, file), Some(4_000_000));
        // a box that claims more than the file holds: no answer
        let mut broken = mp4_box(b"ftyp", 24);
        broken.extend(&100_000u32.to_be_bytes());
        broken.extend(b"mdat");
        assert_eq!(audio_of(AudioFormat::M4a, broken), None);
    }

    #[test]
    fn other_formats_are_not_looked_into() {
        assert_eq!(audio_of(AudioFormat::Aiff, vec![1; 100]), None);
        assert_eq!(audio_of(AudioFormat::Flac, vec![1; 100]), None);
    }

    fn big_box(kind: &[u8; 4], payload: usize) -> Vec<u8> {
        let mut b = 1u32.to_be_bytes().to_vec();
        b.extend(kind);
        b.extend(((payload + 16) as u64).to_be_bytes());
        b.extend(vec![0; payload]);
        b
    }

    #[test]
    fn an_m4a_box_with_a_64_bit_size_is_read_as_such() {
        let mut file = mp4_box(b"ftyp", 24);
        file.extend(big_box(b"mdat", 5_000));
        assert_eq!(audio_of(AudioFormat::M4a, file), Some(5_000));
    }

    #[test]
    fn an_m4a_box_of_size_0_runs_to_the_end_of_the_file() {
        let mut file = mp4_box(b"ftyp", 24);
        file.extend(0u32.to_be_bytes());
        file.extend(b"mdat");
        file.extend(vec![0; 3_000]);
        assert_eq!(audio_of(AudioFormat::M4a, file), Some(3_000));
    }

    #[test]
    fn an_m4a_shorter_than_its_boxes_say_or_with_a_huge_size_is_no_answer() {
        let mut short = mp4_box(b"ftyp", 24);
        short.extend(mp4_box(b"mdat", 4_000));
        short.truncate(short.len() - 100);
        assert_eq!(audio_of(AudioFormat::M4a, short), None);

        let mut huge = mp4_box(b"ftyp", 24);
        huge.extend(1u32.to_be_bytes());
        huge.extend(b"mdat");
        huge.extend(u64::MAX.to_be_bytes());
        huge.extend(vec![0; 100]);
        assert_eq!(audio_of(AudioFormat::M4a, huge), None);

        // a 64-bit size cut off by the end of the file
        let mut cut = mp4_box(b"ftyp", 24);
        cut.extend(1u32.to_be_bytes());
        cut.extend(b"mdat");
        cut.extend([0, 0]);
        assert_eq!(audio_of(AudioFormat::M4a, cut), None);
    }

    #[test]
    fn an_id3v2_version_of_0xff_is_no_answer() {
        let mut bad = b"ID3\xFF\x00\x00\x00\x00\x00\x10".to_vec();
        bad.extend(vec![0xFF; 100]);
        assert_eq!(audio_of(AudioFormat::Mp3, bad), None);
    }

    fn ape(items: u32, header: bool) -> Vec<u8> {
        let size = items + 32;
        let flags: u32 = if header { 0x8000_0000 } else { 0 };
        let footer = |is_header: bool| {
            let mut f = b"APETAGEX".to_vec();
            f.extend(2000u32.to_le_bytes());
            f.extend(size.to_le_bytes());
            f.extend(1u32.to_le_bytes());
            f.extend((flags | if is_header { 0x2000_0000 } else { 0 }).to_le_bytes());
            f.extend([0; 8]);
            f
        };
        let mut tag = if header { footer(true) } else { Vec::new() };
        tag.extend(vec![b'x'; items as usize]);
        tag.extend(footer(false));
        tag
    }

    #[test]
    fn an_mp3_is_its_bytes_without_an_ape_tag_before_its_id3v1() {
        let frames = vec![0xFF; 10_000];
        let mut v1 = b"TAG".to_vec();
        v1.resize(128, 0);

        let mut with_header = id3v2(1_000, false);
        with_header.extend(&frames);
        with_header.extend(ape(5_000, true));
        with_header.extend(&v1);
        assert_eq!(audio_of(AudioFormat::Mp3, with_header), Some(10_000));

        let mut footer_only = frames.clone();
        footer_only.extend(ape(700, false));
        assert_eq!(audio_of(AudioFormat::Mp3, footer_only), Some(10_000));

        // an APE size larger than the file: no answer
        let mut lying = frames.clone();
        let mut tag = ape(10, false);
        let at = tag.len() - 32 + 12;
        tag[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        lying.extend(tag);
        assert_eq!(audio_of(AudioFormat::Mp3, lying), None);
    }
}
