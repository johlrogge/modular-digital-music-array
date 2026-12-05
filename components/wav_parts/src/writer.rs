//! `PartWriter`: one continuous PCM stream as WAV parts, each at most a cap of data bytes.

use crate::error::WavPartsError;
use crate::format::{PartCap, PcmFormat};
use crate::header::{header, HEADER_LEN};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::PathBuf;

/// Where one part's bytes go: seekable, so its header can be rewritten, and able to make
/// what is written durable.
pub trait PartSink: Write + Seek {
    /// Make everything written so far durable (fsync for a file).
    fn sync(&mut self) -> io::Result<()>;
}

impl PartSink for File {
    fn sync(&mut self) -> io::Result<()> {
        self.sync_all()
    }
}

/// Creates the sink of each part, by file name.
pub trait SinkFactory {
    type Sink: PartSink;
    fn create(&mut self, name: &str) -> io::Result<Self::Sink>;
}

impl<S: PartSink, F: FnMut(&str) -> io::Result<S>> SinkFactory for F {
    type Sink = S;
    fn create(&mut self, name: &str) -> io::Result<S> {
        self(name)
    }
}

/// Files in a session directory. A part that already exists is an error, never overwritten.
#[derive(Debug, Clone)]
pub struct DirSinks {
    dir: PathBuf,
}

impl DirSinks {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }
}

impl SinkFactory for DirSinks {
    type Sink = File;
    fn create(&mut self, name: &str) -> io::Result<File> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.dir.join(name))?;
        // The new name must survive a crash too.
        File::open(&self.dir)?.sync_all()?;
        Ok(file)
    }
}

/// What a part holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartInfo {
    pub name: String,
    /// The stream's frame offset of the part's first frame: its bext TimeReference.
    pub start_frame: u64,
    pub frames: u64,
    pub data_bytes: u64,
}

/// What `finish` leaves behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub parts: Vec<PartInfo>,
    /// Bytes of a last, incomplete frame the stream ended in; not written.
    pub dropped_bytes: usize,
}

struct Current<S> {
    sink: S,
    info: PartInfo,
}

/// Writes a stream as parts named `<session>_<NNNN>.wav`.
///
/// The part number is zero-padded to four digits, so a directory listing sorts in stream
/// order for the first 9,999 parts (20 TB at the default cap); the session prefix keeps
/// several sessions apart in one spool directory.
///
/// A part is created when its first frame arrives, so a stream ending exactly at a cap
/// leaves no empty part.
///
/// The writer fails closed: after any `Err`, `write`, `sync` and `finish` answer
/// `WavPartsError::Failed`, and `parts()` still lists the part that failed (with the bytes
/// accounted before the failure; the file may hold more or less). The caller stops, runs
/// `repair` on that part and starts a new session. After a successful `finish` they answer
/// `WavPartsError::Closed`.
pub struct PartWriter<F: SinkFactory> {
    factory: F,
    session: String,
    format: PcmFormat,
    cut: u64,
    next_index: u32,
    frames_total: u64,
    pending: Vec<u8>,
    current: Option<Current<F::Sink>>,
    done: Vec<PartInfo>,
    state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Writing,
    Failed,
    Finished,
}

impl<F: SinkFactory> PartWriter<F> {
    pub fn new(
        factory: F,
        session: &str,
        format: PcmFormat,
        cap: PartCap,
    ) -> Result<Self, WavPartsError> {
        let valid = !session.is_empty()
            && !session.starts_with('.')
            && session
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !valid {
            return Err(WavPartsError::InvalidSession(session.to_string()));
        }
        let cut = cap.cut_for(format)?;
        Ok(Self {
            factory,
            session: session.to_string(),
            format,
            cut,
            next_index: 1,
            frames_total: 0,
            pending: Vec::new(),
            current: None,
            done: Vec::new(),
            state: State::Writing,
        })
    }

    /// Run `op` if the writer is still writing; an `Err` from it fails the writer for good.
    fn run<T>(
        &mut self,
        op: impl FnOnce(&mut Self) -> Result<T, WavPartsError>,
    ) -> Result<T, WavPartsError> {
        match self.state {
            State::Writing => {}
            State::Failed => return Err(WavPartsError::Failed),
            State::Finished => return Err(WavPartsError::Closed),
        }
        let result = op(self);
        if result.is_err() {
            self.state = State::Failed;
        }
        result
    }

    /// The part name for `index` (from 1).
    pub fn part_name(session: &str, index: u32) -> String {
        format!("{session}_{index:04}.wav")
    }

    /// Append stream bytes of any length; a frame split across calls is held until whole.
    pub fn write(&mut self, bytes: &[u8]) -> Result<(), WavPartsError> {
        self.run(|w| w.write_bytes(bytes))
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), WavPartsError> {
        let frame = self.format.frame_bytes() as usize;
        let mut bytes = bytes;
        if !self.pending.is_empty() {
            let take = (frame - self.pending.len()).min(bytes.len());
            self.pending.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
            if self.pending.len() < frame {
                return Ok(());
            }
            let whole = std::mem::take(&mut self.pending);
            self.write_frames(&whole)?;
        }
        let whole = bytes.len() / frame * frame;
        self.write_frames(&bytes[..whole])?;
        self.pending.extend_from_slice(&bytes[whole..]);
        Ok(())
    }

    /// Rewrite the current part's header sizes so the file parses as it is, then `sync` the
    /// sink. How often to call this is the caller's policy.
    pub fn sync(&mut self) -> Result<(), WavPartsError> {
        self.run(|w| {
            if let Some(current) = &mut w.current {
                rewrite_header(&mut current.sink, w.format, &current.info)?;
                current.sink.sync()?;
            }
            Ok(())
        })
    }

    /// Create the next part and write its header. The part is current from the moment its
    /// sink exists, so it is listed even if the header write fails.
    fn open_part(&mut self) -> Result<(), WavPartsError> {
        let name = Self::part_name(&self.session, self.next_index);
        let sink = self.factory.create(&name)?;
        self.next_index += 1;
        let info = PartInfo {
            name,
            start_frame: self.frames_total,
            frames: 0,
            data_bytes: 0,
        };
        let header = header(self.format, self.frames_total, 0);
        self.current
            .insert(Current { sink, info })
            .sink
            .write_all(&header)?;
        Ok(())
    }

    /// Whole frames only; rolls over whenever the cut is reached. The part stays current
    /// until it has been closed successfully.
    fn write_frames(&mut self, mut body: &[u8]) -> Result<(), WavPartsError> {
        let frame = self.format.frame_bytes();
        while !body.is_empty() {
            if self.current.is_none() {
                self.open_part()?;
            }
            let Some(current) = self.current.as_mut() else {
                return Err(WavPartsError::Failed);
            };
            let room = self.cut - current.info.data_bytes;
            let (now, rest) = body.split_at(room.min(body.len() as u64) as usize);
            current.sink.write_all(now)?;
            current.info.data_bytes += now.len() as u64;
            current.info.frames += now.len() as u64 / frame;
            self.frames_total += now.len() as u64 / frame;
            body = rest;
            if current.info.data_bytes == self.cut {
                self.close_current()?;
            }
        }
        Ok(())
    }

    /// Pad an odd `data` chunk, write the final sizes and make them durable; only then does
    /// the part leave `current` for `done`.
    fn close_current(&mut self) -> Result<(), WavPartsError> {
        if let Some(current) = self.current.as_mut() {
            if current.info.data_bytes & 1 == 1 {
                current.sink.write_all(&[0])?;
            }
            rewrite_header(&mut current.sink, self.format, &current.info)?;
            current.sink.sync()?;
        }
        if let Some(current) = self.current.take() {
            self.done.push(current.info);
        }
        Ok(())
    }

    /// Frames written so far, in closed parts and the current one.
    pub fn frames_written(&self) -> u64 {
        self.frames_total
    }

    /// The closed parts, then the current one as far as it has got.
    pub fn parts(&self) -> Vec<PartInfo> {
        let mut parts = self.done.clone();
        parts.extend(self.current.iter().map(|c| c.info.clone()));
        parts
    }

    /// Close the last part. A trailing incomplete frame is dropped and counted. If closing
    /// fails the writer is failed and the part is still listed by `parts()`.
    pub fn finish(&mut self) -> Result<Finished, WavPartsError> {
        self.run(|w| w.close_current())?;
        self.state = State::Finished;
        Ok(Finished {
            parts: self.done.clone(),
            dropped_bytes: self.pending.len(),
        })
    }
}

/// Put the sizes of `info` in the header, and the position back after the audio.
fn rewrite_header<S: PartSink>(sink: &mut S, format: PcmFormat, info: &PartInfo) -> io::Result<()> {
    sink.seek(SeekFrom::Start(0))?;
    sink.write_all(&header(format, info.start_frame, info.data_bytes))?;
    sink.seek(SeekFrom::Start(HEADER_LEN + info.data_bytes))?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    pub type Bytes = Rc<RefCell<Vec<u8>>>;

    /// An in-memory part.
    pub struct Mem {
        buf: Bytes,
        pos: u64,
        syncs: Rc<Cell<u32>>,
        writes: Rc<Cell<u32>>,
        fail_on: Rc<Cell<Option<u32>>>,
    }

    impl Write for Mem {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            let n = self.writes.get() + 1;
            self.writes.set(n);
            if self.fail_on.get() == Some(n) {
                return Err(io::Error::other("injected write failure"));
            }
            let mut buf = self.buf.borrow_mut();
            let at = self.pos as usize;
            if buf.len() < at + data.len() {
                buf.resize(at + data.len(), 0);
            }
            buf[at..at + data.len()].copy_from_slice(data);
            self.pos += data.len() as u64;
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Seek for Mem {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.pos = match to {
                SeekFrom::Start(n) => n,
                SeekFrom::End(d) => (self.buf.borrow().len() as i64 + d) as u64,
                SeekFrom::Current(d) => (self.pos as i64 + d) as u64,
            };
            Ok(self.pos)
        }
    }

    impl PartSink for Mem {
        fn sync(&mut self) -> io::Result<()> {
            self.syncs.set(self.syncs.get() + 1);
            Ok(())
        }
    }

    /// The parts a writer made, readable while the writer still owns them.
    #[derive(Clone, Default)]
    pub struct Store {
        pub files: Rc<RefCell<Vec<(String, Bytes)>>>,
        pub syncs: Rc<Cell<u32>>,
        /// Calls of `write` on any part so far.
        pub writes: Rc<Cell<u32>>,
        /// The numbered `write` call (from 1, across parts) that fails.
        pub fail_on: Rc<Cell<Option<u32>>>,
    }

    impl Store {
        pub fn factory(&self) -> impl FnMut(&str) -> io::Result<Mem> {
            let store = self.clone();
            move |name: &str| {
                let buf = Bytes::default();
                store
                    .files
                    .borrow_mut()
                    .push((name.to_string(), buf.clone()));
                Ok(Mem {
                    buf,
                    pos: 0,
                    syncs: store.syncs.clone(),
                    writes: store.writes.clone(),
                    fail_on: store.fail_on.clone(),
                })
            }
        }

        pub fn file(&self, n: usize) -> Vec<u8> {
            self.files.borrow()[n].1.borrow().clone()
        }

        pub fn names(&self) -> Vec<String> {
            self.files.borrow().iter().map(|(n, _)| n.clone()).collect()
        }

        pub fn count(&self) -> usize {
            self.files.borrow().len()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Store;
    use super::*;
    use pretty_assertions::assert_eq;
    use recorder_import::parse_wav;
    use std::io::Cursor;

    const H: usize = HEADER_LEN as usize;

    /// 0, 1, 2 ... 250, 0, 1 ...: any lost, repeated or reordered byte shows.
    fn counting(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    /// Chunk lengths from a fixed-seed xorshift: 0 to 40 bytes, so frames split anywhere.
    fn chunk_lengths() -> impl Iterator<Item = usize> {
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        std::iter::repeat_with(move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % 41) as usize
        })
    }

    fn write_in_chunks<F: SinkFactory>(w: &mut PartWriter<F>, stream: &[u8]) {
        let mut at = 0;
        for len in chunk_lengths() {
            if at >= stream.len() {
                break;
            }
            let end = (at + len).min(stream.len());
            w.write(&stream[at..end]).unwrap();
            at = end;
        }
    }

    fn time_reference(file: &[u8]) -> u64 {
        u64::from_le_bytes(file[382..390].try_into().unwrap())
    }

    /// Parse with the import path's parser; the data of the part, or a panic.
    fn parse(file: &[u8], format: PcmFormat) -> Vec<u8> {
        let info = parse_wav(&mut Cursor::new(file)).unwrap();
        assert_eq!(info.format.channels, format.channels());
        assert_eq!(info.format.sample_rate, format.rate());
        assert_eq!(info.format.bits_per_sample, format.bits());
        assert_eq!(u64::from(info.format.block_align), format.frame_bytes());
        assert_eq!(info.trailing_chunks, []);
        assert_eq!(info.data_size % format.frame_bytes(), 0);
        let data = &file[H..H + info.data_size as usize];
        // RIFF size is the file after its first 8 bytes.
        let riff = u32::from_le_bytes(file[4..8].try_into().unwrap()) as usize;
        assert_eq!(riff, file.len() - 8);
        data.to_vec()
    }

    fn roundtrip(format: PcmFormat, cap_bytes: u64, stream_len: usize) {
        let store = Store::default();
        let mut w =
            PartWriter::new(store.factory(), "take", format, PartCap::new(cap_bytes)).unwrap();
        let stream = counting(stream_len);
        write_in_chunks(&mut w, &stream);
        let finished = w.finish().unwrap();
        assert_eq!(finished.dropped_bytes, 0);

        let cut = cap_bytes / format.frame_bytes() * format.frame_bytes();
        assert_eq!(store.count() as u64, (stream_len as u64).div_ceil(cut));
        let mut joined = Vec::new();
        let mut expected_start = 0;
        for n in 0..store.count() {
            let file = store.file(n);
            assert_eq!(time_reference(&file), expected_start, "part {n}");
            let data = parse(&file, format);
            assert!(data.len() as u64 <= cut);
            if n + 1 < store.count() {
                assert_eq!(data.len() as u64, cut, "only the last part is short");
            }
            expected_start += data.len() as u64 / format.frame_bytes();
            let info = &finished.parts[n];
            assert_eq!(info.start_frame, time_reference(&file));
            assert_eq!(info.data_bytes, data.len() as u64);
            assert_eq!(info.frames * format.frame_bytes(), info.data_bytes);
            joined.extend(data);
        }
        assert_eq!(joined, stream);
        assert_eq!(finished.parts.len(), store.count());
    }

    #[test]
    fn a_16_bit_stereo_stream_rolls_over_at_a_tiny_cap() {
        // 5 frames per part, 250 frames: 50 parts.
        roundtrip(PcmFormat::new(48_000, 2, 16).unwrap(), 20, 1000);
    }

    #[test]
    fn a_24_bit_stereo_stream_rolls_over_at_a_tiny_cap() {
        // 5 frames per part, 100 frames: 20 parts.
        roundtrip(PcmFormat::new(96_000, 2, 24).unwrap(), 30, 600);
    }

    #[test]
    fn a_last_short_part_is_valid_too() {
        roundtrip(PcmFormat::new(96_000, 2, 24).unwrap(), 30, 6 * 13);
    }

    #[test]
    fn a_cap_not_divisible_by_the_frame_rounds_down() {
        let format = PcmFormat::new(48_000, 2, 16).unwrap();
        roundtrip(format, 22, 200);
        let store = Store::default();
        let mut w = PartWriter::new(store.factory(), "s", format, PartCap::new(22)).unwrap();
        w.write(&counting(40)).unwrap();
        assert_eq!(w.parts()[0].data_bytes, 20);
    }

    #[test]
    fn a_stream_ending_exactly_at_the_cap_leaves_no_empty_part() {
        let format = PcmFormat::new(48_000, 2, 16).unwrap();
        let store = Store::default();
        let mut w = PartWriter::new(store.factory(), "s", format, PartCap::new(20)).unwrap();
        w.write(&counting(40)).unwrap();
        let finished = w.finish().unwrap();
        assert_eq!(finished.parts.len(), 2);
        assert_eq!(store.count(), 2);
    }

    #[test]
    fn an_empty_stream_makes_no_part() {
        let format = PcmFormat::new(48_000, 2, 16).unwrap();
        let store = Store::default();
        let mut w = PartWriter::new(store.factory(), "s", format, PartCap::default()).unwrap();
        assert_eq!(w.finish().unwrap().parts, []);
        assert_eq!(store.count(), 0);
    }

    #[test]
    fn an_incomplete_last_frame_is_dropped_and_counted() {
        let format = PcmFormat::new(48_000, 2, 16).unwrap();
        let store = Store::default();
        let mut w = PartWriter::new(store.factory(), "s", format, PartCap::new(20)).unwrap();
        w.write(&counting(10)).unwrap();
        let finished = w.finish().unwrap();
        assert_eq!(finished.dropped_bytes, 2);
        assert_eq!(parse(&store.file(0), format), counting(8));
    }

    #[test]
    fn a_frame_split_across_calls_is_written_whole() {
        let format = PcmFormat::new(96_000, 2, 24).unwrap();
        let store = Store::default();
        let mut w = PartWriter::new(store.factory(), "s", format, PartCap::default()).unwrap();
        let stream = counting(12);
        for byte in &stream {
            w.write(std::slice::from_ref(byte)).unwrap();
        }
        assert_eq!(w.frames_written(), 2);
        w.finish().unwrap();
        assert_eq!(parse(&store.file(0), format), stream);
    }

    #[test]
    fn parts_are_named_session_then_a_four_digit_number() {
        let format = PcmFormat::new(48_000, 2, 16).unwrap();
        let store = Store::default();
        let mut w = PartWriter::new(store.factory(), "rec-1", format, PartCap::new(4)).unwrap();
        w.write(&counting(12)).unwrap();
        assert_eq!(
            store.names(),
            ["rec-1_0001.wav", "rec-1_0002.wav", "rec-1_0003.wav"]
        );
    }

    #[test]
    fn sync_mid_part_leaves_a_parseable_file_and_calls_the_hook() {
        let format = PcmFormat::new(48_000, 2, 16).unwrap();
        let store = Store::default();
        let mut w = PartWriter::new(store.factory(), "s", format, PartCap::new(400)).unwrap();
        // Three whole frames and half of a fourth.
        w.write(&counting(14)).unwrap();
        let before = store.syncs.get();
        w.sync().unwrap();
        assert_eq!(store.syncs.get(), before + 1);
        assert_eq!(parse(&store.file(0), format), counting(12));
        assert_eq!(w.parts()[0].frames, 3);

        // Writing on after a sync continues where it was.
        w.write(&[0, 0]).unwrap();
        w.sync().unwrap();
        assert_eq!(parse(&store.file(0), format).len(), 16);
        w.finish().unwrap();
    }

    #[test]
    fn an_odd_sized_part_is_padded_so_the_riff_stays_even() {
        // 24-bit mono: a 3-byte frame, three frames is 9 bytes.
        let format = PcmFormat::new(48_000, 1, 24).unwrap();
        let store = Store::default();
        let mut w = PartWriter::new(store.factory(), "s", format, PartCap::new(9)).unwrap();
        w.write(&counting(9)).unwrap();
        w.finish().unwrap();
        let file = store.file(0);
        assert_eq!(file.len(), H + 9 + 1);
        assert_eq!(parse(&file, format), counting(9));
    }

    #[test]
    fn a_session_name_that_is_a_path_is_refused() {
        let format = PcmFormat::new(48_000, 2, 16).unwrap();
        let store = Store::default();
        for bad in ["", "a/b", "..", "a b"] {
            assert!(
                PartWriter::new(store.factory(), bad, format, PartCap::default()).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_cap_below_one_frame_is_refused_up_front() {
        let format = PcmFormat::new(48_000, 2, 24).unwrap();
        let store = Store::default();
        assert!(matches!(
            PartWriter::new(store.factory(), "s", format, PartCap::new(5)),
            Err(WavPartsError::CapTooSmall { .. })
        ));
    }

    #[test]
    fn files_in_a_session_directory_are_never_overwritten() {
        let format = PcmFormat::new(48_000, 2, 16).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut w =
            PartWriter::new(DirSinks::new(dir.path()), "s", format, PartCap::new(8)).unwrap();
        w.write(&counting(16)).unwrap();
        w.finish().unwrap();
        let first = std::fs::read(dir.path().join("s_0001.wav")).unwrap();
        assert_eq!(parse(&first, format), counting(8));
        let mut again =
            PartWriter::new(DirSinks::new(dir.path()), "s", format, PartCap::new(8)).unwrap();
        assert!(again.write(&counting(4)).is_err());
    }

    fn failing_writer(cap: u64, fail_on: u32) -> (Store, PartWriter<impl SinkFactory>) {
        let store = Store::default();
        store.fail_on.set(Some(fail_on));
        let format = PcmFormat::new(48_000, 2, 16).unwrap();
        let w = PartWriter::new(store.factory(), "s", format, PartCap::new(cap)).unwrap();
        (store, w)
    }

    fn part_1(frames: u64) -> PartInfo {
        PartInfo {
            name: "s_0001.wav".into(),
            start_frame: 0,
            frames,
            data_bytes: frames * 4,
        }
    }

    /// Every operation refuses, with `Failed`.
    fn assert_poisoned<F: SinkFactory>(w: &mut PartWriter<F>) {
        assert!(matches!(w.write(&counting(8)), Err(WavPartsError::Failed)));
        assert!(matches!(w.sync(), Err(WavPartsError::Failed)));
        assert!(matches!(w.finish(), Err(WavPartsError::Failed)));
    }

    #[test]
    fn a_failed_data_write_poisons_the_writer_and_the_part_stays_listed() {
        // Write calls: 1 header, 2 first data, 3 second data.
        let (store, mut w) = failing_writer(20, 3);
        w.write(&counting(8)).unwrap();
        assert!(matches!(w.write(&counting(8)), Err(WavPartsError::Io(_))));
        assert_poisoned(&mut w);
        assert_eq!(w.parts(), [part_1(2)]);
        assert_eq!(store.count(), 1, "no part 2 is opened after a failure");
    }

    #[test]
    fn a_failed_close_at_rollover_leaves_the_part_current_and_listed() {
        // Write calls: 1 header, 2 the data up to the cap, 3 the final header.
        let (store, mut w) = failing_writer(8, 3);
        assert!(matches!(w.write(&counting(8)), Err(WavPartsError::Io(_))));
        assert_poisoned(&mut w);
        assert_eq!(w.parts(), [part_1(2)]);
        assert_eq!(store.count(), 1);
    }

    #[test]
    fn a_failed_header_write_on_a_new_part_lists_that_part() {
        let (store, mut w) = failing_writer(20, 1);
        assert!(matches!(w.write(&counting(4)), Err(WavPartsError::Io(_))));
        assert_poisoned(&mut w);
        assert_eq!(w.parts(), [part_1(0)]);
        assert_eq!(store.count(), 1);
    }

    #[test]
    fn a_failed_finish_is_an_error_and_the_part_stays_listed() {
        let (_store, mut w) = failing_writer(400, 3);
        w.write(&counting(8)).unwrap();
        assert!(matches!(w.finish(), Err(WavPartsError::Io(_))));
        assert_eq!(w.parts(), [part_1(2)]);
        assert!(matches!(w.finish(), Err(WavPartsError::Failed)));
    }

    #[test]
    fn a_sink_that_cannot_be_created_poisons_the_writer() {
        let format = PcmFormat::new(48_000, 2, 16).unwrap();
        let mut w = PartWriter::new(
            |_: &str| -> io::Result<testing::Mem> { Err(io::Error::other("no space")) },
            "s",
            format,
            PartCap::new(20),
        )
        .unwrap();
        assert!(matches!(w.write(&counting(8)), Err(WavPartsError::Io(_))));
        assert_poisoned(&mut w);
        assert_eq!(w.parts(), []);
    }

    #[test]
    fn a_finished_writer_refuses_more() {
        let format = PcmFormat::new(48_000, 2, 16).unwrap();
        let store = Store::default();
        let mut w = PartWriter::new(store.factory(), "s", format, PartCap::new(20)).unwrap();
        w.write(&counting(8)).unwrap();
        assert_eq!(w.finish().unwrap().parts, [part_1(2)]);
        assert!(matches!(w.write(&counting(8)), Err(WavPartsError::Closed)));
        assert!(matches!(w.sync(), Err(WavPartsError::Closed)));
        assert!(matches!(w.finish(), Err(WavPartsError::Closed)));
        assert_eq!(w.parts(), [part_1(2)]);
    }
}
