//! Repair of a part a crash left behind: stale header sizes, perhaps a half frame at the end.

use crate::error::WavPartsError;
use crate::header::{read_header, riff_size, DATA_SIZE_AT, HEADER_LEN, RIFF_SIZE_AT};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// What `repair` found and fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repaired {
    /// Whole frames the part holds now.
    pub frames: u64,
    /// Bytes of a trailing partial frame cut off.
    pub truncated_bytes: u64,
}

/// Make the part at `path` a valid WAV again: cut it to whole frames and patch the RIFF and
/// data sizes. The bext (and so its TimeReference) is kept. Only parts written by this crate
/// are accepted, since the fixed layout is what makes the patch possible without parsing.
///
/// A file shorter than the header (empty, or the start of one) is what a crash right after
/// a rollover leaves. It holds no audio and is reported as `IncompleteHeader`, untouched, so
/// the caller can delete it. Short files that do not start like a part are `NotAPart`.
pub fn repair(path: &Path) -> Result<Repaired, WavPartsError> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let len = file.metadata()?.len();
    let repaired = repair_stream(&mut file, len, |file, len| file.set_len(len))?;
    file.sync_all()?;
    Ok(repaired)
}

/// `repair` on any seekable stream of `len` bytes. `set_len` cuts the stream to a length
/// (`File::set_len`, or `Vec::truncate` for a `Cursor`); making the result durable is the
/// caller's.
pub(crate) fn repair_stream<S: Read + Write + Seek>(
    file: &mut S,
    len: u64,
    set_len: impl FnOnce(&mut S, u64) -> std::io::Result<()>,
) -> Result<Repaired, WavPartsError> {
    if len < HEADER_LEN {
        // Our own part, if what is there is the start of a part header: the file is created
        // (and its name made durable) before its header is written.
        let mut head = vec![0u8; len as usize];
        file.read_exact(&mut head)?;
        return if is_header_prefix(&head) {
            Err(WavPartsError::IncompleteHeader { len })
        } else {
            Err(WavPartsError::NotAPart("shorter than a part header"))
        };
    }
    let mut head = vec![0u8; HEADER_LEN as usize];
    file.read_exact(&mut head)?;
    let (format, _) = read_header(&head).map_err(WavPartsError::NotAPart)?;

    let frame = format.frame_bytes();
    let audio = len - HEADER_LEN;
    let frames = audio / frame;
    let data = frames * frame;
    if HEADER_LEN + data + 1 > u64::from(u32::MAX) {
        return Err(WavPartsError::NotAPart("more audio than a part can hold"));
    }

    // Cut the partial frame, then pad an odd data chunk as a finished part is.
    set_len(file, HEADER_LEN + data)?;
    if data & 1 == 1 {
        file.seek(SeekFrom::End(0))?;
        file.write_all(&[0])?;
    }
    file.seek(SeekFrom::Start(RIFF_SIZE_AT))?;
    file.write_all(&riff_size(data).to_le_bytes())?;
    file.seek(SeekFrom::Start(DATA_SIZE_AT))?;
    file.write_all(&(data as u32).to_le_bytes())?;
    Ok(Repaired {
        frames,
        truncated_bytes: audio - data,
    })
}

/// Whether `bytes` could be the start of a part header: the fixed text (`RIFF`, `WAVE`,
/// `fmt ` and its size) of the part, as far as the bytes reach.
fn is_header_prefix(bytes: &[u8]) -> bool {
    // The bytes 4..8 are the RIFF size, which is stale or not yet written.
    const START: &[u8; 20] = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0";
    [0..4, 8..20].into_iter().all(|range| {
        let end = range.end.min(bytes.len());
        range.start >= end || bytes[range.start..end] == START[range.start..end]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{PartCap, PcmFormat};
    use crate::writer::testing::Store;
    use crate::writer::PartWriter;
    use pretty_assertions::assert_eq;
    use recorder_import::parse_wav;
    use std::io::Cursor;

    fn counting(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    /// `repair_stream` on `bytes` held in memory: the verdict and the bytes afterwards.
    fn repair_bytes(bytes: Vec<u8>) -> (Result<Repaired, WavPartsError>, Vec<u8>) {
        let len = bytes.len() as u64;
        let mut cursor = Cursor::new(bytes);
        let result = repair_stream(&mut cursor, len, |c, len| {
            c.get_mut().truncate(len as usize);
            Ok(())
        });
        (result, cursor.into_inner())
    }

    /// A session killed mid-write: three parts, the last never synced or finished, ending
    /// in `extra` stray bytes. Returns the bytes of the last part.
    fn crashed(format: PcmFormat, stream: &[u8], extra: &[u8]) -> Vec<u8> {
        let store = Store::default();
        let mut w = PartWriter::new(store.factory(), "s", format, PartCap::new(40)).unwrap();
        w.write(stream).unwrap();
        drop(w);
        assert_eq!(store.names()[2], "s_0003.wav");
        let mut last = store.file(2);
        last.extend_from_slice(extra);
        last
    }

    #[test]
    fn stale_sizes_and_a_half_frame_are_repaired_to_the_whole_frame_prefix() {
        let format = PcmFormat::new(96_000, 2, 24).unwrap();
        // 40 bytes cap rounds to 36 (6 frames): parts of 36, 36 and 20 bytes.
        let stream = counting(92);
        let last = crashed(format, &stream[..92 / 6 * 6], &[9, 9, 9]);
        // The header still says no data at all.
        let stale = parse_wav(&mut Cursor::new(&last)).unwrap();
        assert_eq!(stale.data_size, 0);

        let (repaired, file) = repair_bytes(last);
        // 15 whole frames in all: 6 + 6 + 3, a 3-byte stray half frame cut.
        assert_eq!(
            repaired.unwrap(),
            Repaired {
                frames: 3,
                truncated_bytes: 3
            }
        );

        let info = parse_wav(&mut Cursor::new(&file)).unwrap();
        assert_eq!(info.data_size, 18);
        assert_eq!(&file[654..], &stream[72..90]);
        // bext TimeReference kept: this part starts at frame 12.
        assert_eq!(u64::from_le_bytes(file[382..390].try_into().unwrap()), 12);
        assert_eq!(
            u32::from_le_bytes(file[4..8].try_into().unwrap()) as usize,
            file.len() - 8
        );
    }

    #[test]
    fn repair_is_idempotent_and_leaves_a_finished_part_alone() {
        let format = PcmFormat::new(48_000, 2, 16).unwrap();
        let store = Store::default();
        let mut w = PartWriter::new(store.factory(), "s", format, PartCap::new(40)).unwrap();
        w.write(&counting(40)).unwrap();
        w.finish().unwrap();
        let before = store.file(0);
        let (repaired, after) = repair_bytes(before.clone());
        assert_eq!(
            repaired.unwrap(),
            Repaired {
                frames: 10,
                truncated_bytes: 0
            }
        );
        assert_eq!(after, before);
        let (again, after) = repair_bytes(after);
        again.unwrap();
        assert_eq!(after, before);
    }

    #[test]
    fn a_part_with_a_synced_header_but_more_audio_after_it_gets_all_whole_frames() {
        let format = PcmFormat::new(48_000, 2, 16).unwrap();
        let store = Store::default();
        let mut w = PartWriter::new(store.factory(), "s", format, PartCap::new(400)).unwrap();
        w.write(&counting(20)).unwrap();
        w.sync().unwrap();
        w.write(&counting(30)).unwrap();
        drop(w);
        let (repaired, _) = repair_bytes(store.file(0));
        // 50 bytes written: 12 whole frames in the file, the other 2 bytes held by the writer.
        assert_eq!(
            repaired.unwrap(),
            Repaired {
                frames: 12,
                truncated_bytes: 0
            }
        );
    }

    #[test]
    fn an_odd_data_chunk_is_padded_as_a_finished_part_is() {
        // Mono 24-bit: 3 bytes a frame, so 3 frames are 9 bytes of data.
        let format = PcmFormat::new(48_000, 1, 24).unwrap();
        let store = Store::default();
        let mut w = PartWriter::new(store.factory(), "s", format, PartCap::new(400)).unwrap();
        w.write(&counting(9)).unwrap();
        drop(w);
        let (repaired, file) = repair_bytes(store.file(0));
        assert_eq!(repaired.unwrap().frames, 3);
        assert_eq!(file.len(), 654 + 9 + 1);
        assert_eq!(file.last(), Some(&0));
        assert_eq!(
            u32::from_le_bytes(file[4..8].try_into().unwrap()) as usize,
            file.len() - 8
        );
    }

    #[test]
    fn a_part_cut_short_of_its_header_is_reported_not_refused() {
        // A crash after the file was created and its name made durable, before or during the
        // header write: 0 to 653 bytes of our own part.
        let format = PcmFormat::new(48_000, 2, 16).unwrap();
        let store = Store::default();
        let mut w = PartWriter::new(store.factory(), "s", format, PartCap::new(40)).unwrap();
        w.write(&counting(8)).unwrap();
        let whole = store.file(0);

        let (result, bytes) = repair_bytes(Vec::new());
        assert!(matches!(
            result,
            Err(WavPartsError::IncompleteHeader { len: 0 })
        ));
        assert_eq!(bytes, [0u8; 0]);

        let (result, bytes) = repair_bytes(whole[..300].to_vec());
        assert!(matches!(
            result,
            Err(WavPartsError::IncompleteHeader { len: 300 })
        ));
        assert_eq!(bytes, &whole[..300]);

        // One byte short of a header is still ours.
        let (result, _) = repair_bytes(whole[..653].to_vec());
        assert!(matches!(
            result,
            Err(WavPartsError::IncompleteHeader { len: 653 })
        ));
    }

    #[test]
    fn a_short_file_that_is_not_the_start_of_a_part_is_refused() {
        let (result, _) = repair_bytes(b"RIFF\0\0\0\0AVI LIST".to_vec());
        assert!(matches!(result, Err(WavPartsError::NotAPart(_))));
    }

    #[test]
    fn a_file_that_is_not_a_part_is_refused_and_untouched() {
        let bytes = vec![1u8; 700];
        let (result, after) = repair_bytes(bytes.clone());
        assert!(matches!(result, Err(WavPartsError::NotAPart(_))));
        assert_eq!(after, bytes);
        let (result, after) = repair_bytes(vec![0u8; 10]);
        assert!(matches!(result, Err(WavPartsError::NotAPart(_))));
        assert_eq!(after, [0u8; 10]);
    }

    /// The path wrapper: opens the file, cuts it on disk and syncs.
    #[test]
    fn repair_by_path_cuts_the_file_on_disk() {
        let format = PcmFormat::new(96_000, 2, 24).unwrap();
        let stream = counting(92);
        let last = crashed(format, &stream[..92 / 6 * 6], &[9, 9, 9]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s_0003.wav");
        std::fs::write(&path, &last).unwrap();
        let repaired = repair(&path).unwrap();
        assert_eq!(
            repaired,
            Repaired {
                frames: 3,
                truncated_bytes: 3
            }
        );
        let (_, expected) = repair_bytes(last);
        assert_eq!(std::fs::read(&path).unwrap(), expected);
        assert!(repair(&dir.path().join("missing.wav")).is_err());
    }
}
