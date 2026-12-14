//! AudioHash v1 (ADR-010): a container-aware byte-range hash of the encoded
//! audio payload, independent of tags and of any decoder or demuxer.
//!
//! `sha256( b"mdma-audiohash\0v1\0" || container_tag[4]
//!          || for each range: u64_le(len) || bytes )`

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

use music_primitives::{AudioHash, CanonicalHash, PcmHash};
use sha2::{Digest, Sha256};

pub use pcm::{
    aiff_pcm_layout, aiff_pcm_layout_lenient, decode_flac, pcm_hash, pcm_hash_reader, pcm_info,
    pcm_info_reader, stream_info, stream_info_reader, AiffPcmLayout, ByteOrder, DecodeError,
    PartDigest, PcmHashError, PcmInfo, PcmShape, PcmStreamHasher, SampleEncoding, StreamDigest,
    Unsupported, WavPcmStreamHasher, FLAC_HASHABLE_BIT_DEPTHS,
};

mod aiff;
mod flac;
mod iff;
mod mp3;
mod mp4;
mod pcm;
mod sniff;
mod tags;
mod wav;

#[cfg(test)]
mod fixtures;

const DOMAIN: &[u8] = b"mdma-audiohash\0v1\0";
const BUF_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    Flac,
    Mp3,
    Wav,
    Mp4,
    /// AIFF and AIFF-C (ADR-010 note, 2026-11-20).
    Aiff,
}

impl Container {
    fn tag(self) -> [u8; 4] {
        match self {
            Container::Aiff => *b"aif\0",
            Container::Flac => *b"flac",
            Container::Mp3 => *b"mp3\0",
            Container::Wav => *b"wav\0",
            Container::Mp4 => *b"mp4\0",
        }
    }

    fn malformed(self, reason: &'static str) -> AudioHashError {
        AudioHashError::Malformed {
            container: self,
            reason,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AudioHashError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("unrecognised or unsupported container")]
    UnsupportedContainer,
    #[error("malformed {container:?}: {reason}")]
    Malformed {
        container: Container,
        reason: &'static str,
    },
    #[error("no audio payload")]
    NoAudio,
}

/// The ContentHash (SHA-256 of the bytes) of everything `reader` gives, read in 1 MiB buffers:
/// the one way files and streams are hashed.
pub fn content_hash_reader(mut reader: impl Read) -> std::io::Result<CanonicalHash> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(CanonicalHash::from_sha256(hasher.finalize().into())),
            Ok(n) => hasher.update(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// [`content_hash_reader`] of the file at `path`.
pub fn content_hash(path: &Path) -> std::io::Result<CanonicalHash> {
    content_hash_reader(File::open(path)?)
}

/// Hash the audio payload of the file at `path`.
pub fn audio_hash(path: &Path) -> Result<AudioHash, AudioHashError> {
    audio_hash_reader(File::open(path)?)
}

/// Hash the audio payload of a seekable byte source.
pub fn audio_hash_reader<R: Read + Seek>(mut r: R) -> Result<AudioHash, AudioHashError> {
    let (container, ranges, _) = payload(&mut r)?;
    hash_ranges(&mut r, container, &ranges)
}

/// The container of a seekable byte source, the byte ranges of its audio payload, and
/// the length of the source.
fn payload<R: Read + Seek>(r: &mut R) -> Result<(Container, Vec<Range<u64>>, u64), AudioHashError> {
    let file_len = r.seek(SeekFrom::End(0))?;
    let container = sniff::sniff(r, file_len)?;
    let ranges = match container {
        Container::Flac => vec![flac::layout(r, file_len)?.audio],
        Container::Mp3 => mp3::layout(r, file_len)?,
        Container::Wav => {
            let l = wav::layout(r, file_len)?;
            vec![l.fmt, l.data]
        }
        Container::Mp4 => mp4::layout(r, file_len)?,
        Container::Aiff => aiff::hash_ranges(r, file_len)?,
    };
    Ok((container, ranges, file_len))
}

/// Both hashes of the file at `path` in one read: see [`hashes_reader`].
pub fn hashes(path: &Path) -> std::io::Result<(CanonicalHash, Result<AudioHash, AudioHashError>)> {
    hashes_reader(File::open(path)?)
}

/// The ContentHash of everything `r` gives and, from the same read, its AudioHash:
/// what [`content_hash_reader`] and [`audio_hash_reader`] answer, with the bytes read
/// once instead of twice (a file on a slow disk is read in full for the one and in
/// part for the other). The layout is parsed first (it reads the headers and seeks);
/// then one sequential pass feeds every byte to the content hasher and the bytes of
/// the audio ranges to the audio hasher. Ranges that are not in order, or reach past
/// the end, take the separate path ([`hash_ranges`]).
///
/// An error of the audio hash (no known container, no audio) is the second answer: the
/// ContentHash is still computed. An error reading the bytes is the first.
pub fn hashes_reader<R: Read + Seek>(
    r: R,
) -> std::io::Result<(CanonicalHash, Result<AudioHash, AudioHashError>)> {
    hash_pass(r, false).map(|h| (h.content, h.audio))
}

/// Every hash a file has in one read: see [`file_hashes_reader`].
#[derive(Debug)]
pub struct FileHashes {
    pub content: CanonicalHash,
    pub audio: Result<AudioHash, AudioHashError>,
    /// The PcmHash of a WAV or an AIFF; `None` when it was not tried (any other container:
    /// a FLAC would need a decoder, which this is not).
    pub pcm: Option<Result<PcmHash, PcmHashError>>,
}

/// [`hashes_reader`] and, for a WAV or an AIFF, the PcmHash too, from the same single pass
/// (the samples are raw bytes in the file, so no decoder is needed and the result is what
/// [`pcm_hash_reader`] gives). The PcmHash layout is read from the headers first (seeks
/// only); a file that ends before its sample data does takes the separate path.
pub fn file_hashes_reader<R: Read + Seek>(r: R) -> std::io::Result<FileHashes> {
    hash_pass(r, true)
}

fn hash_pass<R: Read + Seek>(mut r: R, with_pcm: bool) -> std::io::Result<FileHashes> {
    let pcm_layout = if with_pcm {
        let file_len = r.seek(SeekFrom::End(0))?;
        match sniff::sniff(&mut r, file_len) {
            Ok(container) => pcm::raw_layout(&mut r, container, file_len),
            Err(_) => None,
        }
    } else {
        None
    };
    let mut feeder = match &pcm_layout {
        Some(Ok(layout)) => Some(pcm::RawPcmFeeder::new(layout.clone())),
        _ => None,
    };
    let layout = payload(&mut r);
    r.seek(SeekFrom::Start(0))?;
    let in_order = |ranges: &[Range<u64>], len: u64| {
        ranges.windows(2).all(|w| w[0].end <= w[1].start)
            && ranges.iter().all(|rg| rg.start <= rg.end && rg.end <= len)
    };
    let mut content = Sha256::new();
    let mut audio = match &layout {
        Ok((container, ranges, len))
            if in_order(ranges, *len)
                && ranges.iter().map(|rg| rg.end - rg.start).sum::<u64>() > 0 =>
        {
            Some(AudioHasher::new(*container))
        }
        _ => None,
    };

    let mut buf = vec![0u8; 1024 * 1024];
    let mut position = 0u64;
    let mut headers_fed = 0usize;
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        content.update(&buf[..n]);
        let chunk = position..position + n as u64;
        if let (Some(hasher), Ok((_, ranges, _))) = (audio.as_mut(), &layout) {
            for (k, rg) in ranges.iter().enumerate() {
                let (from, to) = (rg.start.max(chunk.start), rg.end.min(chunk.end));
                if from >= to {
                    continue;
                }
                // each range is announced by its length, empty ones before it included
                while headers_fed <= k {
                    let rg = &ranges[headers_fed];
                    hasher.range_len(rg.end - rg.start);
                    headers_fed += 1;
                }
                hasher.bytes(&buf[(from - chunk.start) as usize..(to - chunk.start) as usize]);
            }
        }
        if let Some(feeder) = feeder.as_mut() {
            feeder.feed_read(position, &buf[..n]);
        }
        position += n as u64;
    }
    let content = CanonicalHash::from_sha256(content.finalize().into());

    let pcm = match (pcm_layout, feeder) {
        (None, _) => None,
        (Some(Err(e)), _) => Some(Err(e)),
        (Some(Ok(layout)), feeder) => Some(match feeder.and_then(pcm::RawPcmFeeder::finish) {
            Some(done) => done,
            None => {
                // the file ends before its sample data does: the separate path says how
                r.seek(SeekFrom::Start(0))?;
                pcm::raw_hash(&mut r, &layout)
            }
        }),
    };

    let audio = match (layout, audio) {
        (Err(e), _) => Err(e),
        (Ok((_, ranges, _)), Some(mut hasher)) => {
            // the ranges that were announced, then any empty ones after the last
            while headers_fed < ranges.len() {
                let rg = &ranges[headers_fed];
                hasher.range_len(rg.end - rg.start);
                headers_fed += 1;
            }
            Ok(hasher.finish())
        }
        (Ok((container, ranges, _)), None) => {
            // no audio, or ranges the one pass cannot follow: the separate path
            r.seek(SeekFrom::Start(0))?;
            hash_ranges(&mut r, container, &ranges)
        }
    };
    Ok(FileHashes {
        content,
        audio,
        pcm,
    })
}

fn hash_ranges<R: Read + Seek>(
    r: &mut R,
    container: Container,
    ranges: &[Range<u64>],
) -> Result<AudioHash, AudioHashError> {
    let total: u64 = ranges
        .iter()
        .map(|rg| rg.end.saturating_sub(rg.start))
        .fold(0, u64::saturating_add);
    if total == 0 {
        return Err(AudioHashError::NoAudio);
    }
    let mut hasher = AudioHasher::new(container);
    let mut buf = vec![0u8; BUF_SIZE];
    for rg in ranges {
        let len = rg.end.saturating_sub(rg.start);
        hasher.range_len(len);
        r.seek(SeekFrom::Start(rg.start))?;
        let mut remaining = len;
        while remaining > 0 {
            let n = remaining.min(BUF_SIZE as u64) as usize;
            r.read_exact(&mut buf[..n])?;
            hasher.bytes(&buf[..n]);
            remaining -= n as u64;
        }
    }
    Ok(hasher.finish())
}

/// AudioHash v1 as a byte stream (the algorithm of the module docs): the domain and the
/// container, then for each range its length and its bytes. The one place the format is
/// written, for both the separate and the one-pass hashing.
struct AudioHasher(Sha256);

impl AudioHasher {
    fn new(container: Container) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(DOMAIN);
        hasher.update(container.tag());
        Self(hasher)
    }

    /// The length that announces a range.
    fn range_len(&mut self, len: u64) {
        self.0.update(len.to_le_bytes());
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn finish(self) -> AudioHash {
        AudioHash::from_sha256_v1(self.0.finalize().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::*;
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;
    use std::io::Cursor;

    // TODO(R-1): retag real files (e.g. with ffmpeg/mutagen) and assert the
    // AudioHash is unchanged. Needs checked-in real-file fixtures, which are
    // out of scope for this branch.

    fn payload() -> Vec<u8> {
        flac_frames(3)
    }

    #[test]
    fn a_reader_hashes_to_the_sha256_of_what_it_gives() {
        // sha256("abc"), and of nothing.
        let hash = |bytes: &[u8]| content_hash_reader(bytes).unwrap().to_string();
        assert_eq!(
            hash(b"abc"),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hash(b""),
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        // Longer than one buffer.
        let long = vec![7u8; 2 * 1024 * 1024 + 5];
        let mut whole = Sha256::new();
        whole.update(&long);
        assert_eq!(
            content_hash_reader(&long[..]).unwrap(),
            CanonicalHash::from_sha256(whole.finalize().into())
        );
    }

    #[test]
    fn a_file_hashes_like_its_bytes_and_a_failing_reader_is_an_error() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("gone"))
            }
        }
        assert!(content_hash_reader(Broken).is_err());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(
            content_hash(&path).unwrap(),
            content_hash_reader(&b"abc"[..]).unwrap()
        );
        assert!(content_hash(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn x1_container_tag_separates_formats() {
        let as_flac = hash_of(&flac(&[streaminfo()], &payload()));
        let as_wav = hash_of(&riff(&[fmt_chunk(1), chunk(b"data", &payload())]));
        assert_ne!(as_flac, as_wav);
    }

    #[test]
    fn x2_zero_length_audio_is_no_audio() {
        let cases: Vec<Vec<u8>> = vec![
            flac(&[streaminfo()], &[]),
            riff(&[fmt_chunk(1), chunk(b"data", &[])]),
            mp4(&[ftyp(), mp4_box(b"mdat", &[])]),
            mp4(&[ftyp()]),
        ];
        for bytes in cases {
            assert!(
                matches!(
                    audio_hash_reader(Cursor::new(&bytes)),
                    Err(AudioHashError::NoAudio)
                ),
                "{bytes:?}"
            );
        }
        let id3_only = id3v2(20, false);
        assert!(matches!(
            mp3::layout(&mut Cursor::new(&id3_only), id3_only.len() as u64),
            Err(AudioHashError::NoAudio)
        ));
    }

    /// `hashes_reader` is the two separate hashes, from one pass.
    fn assert_one_pass_equals_two(bytes: &[u8]) {
        let (content, audio) = hashes_reader(Cursor::new(bytes)).unwrap();
        assert_eq!(content, content_hash_reader(bytes).unwrap());
        match (audio, audio_hash_reader(Cursor::new(bytes))) {
            (Ok(one), Ok(two)) => assert_eq!(one, two),
            (Err(one), Err(two)) => assert_eq!(one.to_string(), two.to_string()),
            (one, two) => panic!("{one:?} vs {two:?}"),
        }
    }

    #[test]
    fn one_pass_hashes_equal_the_two_separate_hashes() {
        let mut padded_mp3 = id3v2(50, false);
        padded_mp3.extend(vec![0u8; 700]);
        padded_mp3.extend(mp3_frames(4));
        let mut tagged_mp3 = id3v2(30, false);
        tagged_mp3.extend(mp3_frames(3));
        tagged_mp3.extend(id3v1());
        let big: Vec<u8> = [0xFF, 0xF8]
            .into_iter()
            .chain((0..300_000u32).map(|i| (i % 251) as u8))
            .collect();
        for bytes in [
            flac(&[streaminfo(), vorbis(10), picture(5000)], &payload()),
            flac(&[streaminfo(), padding(100)], &big),
            padded_mp3,
            tagged_mp3,
            riff(&[fmt_chunk(1), chunk(b"data", &payload())]),
            riff(&[fmt_chunk(1), chunk(b"LIST", b"tags"), chunk(b"data", &big)]),
            mp4(&[ftyp(), mp4_box(b"mdat", &payload())]),
            golden_aiff(),
            // no audio, an unknown container, nothing at all
            flac(&[streaminfo()], &[]),
            b"not audio at all".to_vec(),
            Vec::new(),
        ] {
            assert_one_pass_equals_two(&bytes);
        }
    }

    #[test]
    fn a_sample_and_a_frame_cut_by_the_buffer_boundary_are_hashed_whole() {
        use audio_fixtures::testkit::{AiffBuilder, WavBuilder};
        // 24-bit stereo: 3-byte samples in 6-byte frames, over 1 MiB, and the data starting
        // at every alignment a few chunk sizes give, so the 1 MiB read ends inside a sample
        // for some
        let mut cut = 0;
        for k in 0..4usize {
            let junk = vec![0u8; 2 * k];
            let wav = WavBuilder::new()
                .bits(24)
                .frames(200_000)
                .leading_chunk(b"JUNK", junk.clone())
                .build();
            let aiff = AiffBuilder::new()
                .bits(24)
                .frames(200_000)
                .chunk(b"JUNK", junk)
                .build();
            for bytes in [wav, aiff] {
                assert!(bytes.len() > 1 << 20);
                let got = file_hashes_reader(Cursor::new(&bytes)).unwrap();
                let want = pcm_hash_reader(Cursor::new(&bytes)).unwrap();
                assert_eq!(got.pcm.unwrap().unwrap(), want, "k={k}");
                let layout_start = bytes.len() - 200_000 * 6;
                cut += usize::from((1usize << 20).saturating_sub(layout_start) % 3 != 0);
            }
        }
        assert!(cut > 0, "no case had the boundary inside a sample");
    }

    #[test]
    fn a_truncated_wav_gives_the_pcm_error_of_the_separate_path() {
        use audio_fixtures::testkit::WavBuilder;
        let mut bytes = WavBuilder::new().frames(1000).build();
        bytes.truncate(bytes.len() - 100);
        let got = file_hashes_reader(Cursor::new(&bytes)).unwrap();
        let want = pcm_hash_reader(Cursor::new(&bytes));
        assert_eq!(
            got.pcm.unwrap().is_ok(),
            want.is_ok(),
            "same verdict as the separate path"
        );
        assert!(want.is_err());
    }

    fn pcm_of(bytes: &[u8]) -> Option<Result<PcmHash, PcmHashError>> {
        let got = file_hashes_reader(Cursor::new(bytes)).unwrap();
        assert_eq!(got.content, content_hash_reader(bytes).unwrap());
        got.pcm
    }

    #[test]
    fn file_hashes_leave_the_pcm_untried_for_other_containers_and_non_audio() {
        assert!(pcm_of(&flac(&[streaminfo()], &payload())).is_none());
        assert!(pcm_of(&mp3_frames(3)).is_none());
        assert!(pcm_of(b"not audio at all").is_none());
        assert!(pcm_of(&[]).is_none());
        // without the PcmHash asked for, it is never tried
        let wav = riff(&[fmt_chunk(1), chunk(b"data", &payload())]);
        assert!(hash_pass(Cursor::new(&wav), false).unwrap().pcm.is_none());
    }

    #[test]
    fn file_hashes_give_the_pcm_error_of_the_separate_path_for_unusable_layouts() {
        use audio_fixtures::testkit::{AiffBuilder, WavBuilder};
        let same_error = |bytes: &[u8]| {
            let got = pcm_of(bytes).unwrap().unwrap_err();
            let want = pcm_hash_reader(Cursor::new(bytes)).unwrap_err();
            assert_eq!(got.to_string(), want.to_string());
            got
        };
        // outside the scope: three channels
        assert!(matches!(
            same_error(&WavBuilder::new().channels(3).frames(10).build()),
            PcmHashError::Unsupported(Unsupported::MoreThanTwoChannels)
        ));
        // AIFF-C float
        let float = AiffBuilder::new()
            .aifc(audio_fixtures::testkit::Codec::Fl32)
            .frames(10)
            .build();
        assert!(matches!(
            same_error(&float),
            PcmHashError::Unsupported(Unsupported::CompressedAiffC)
        ));
        // a layout that does not parse: no sample chunk
        let mut no_ssnd = b"FORM\0\0\0\x04AIFF".to_vec();
        no_ssnd.extend([0u8; 64]);
        same_error(&no_ssnd);
        // the AudioHash is still answered
        let got = file_hashes_reader(Cursor::new(
            WavBuilder::new().channels(3).frames(10).build(),
        ))
        .unwrap();
        assert!(got.audio.is_ok());
    }

    #[test]
    fn file_hashes_of_empty_sample_data_are_no_audio() {
        use audio_fixtures::testkit::{AiffBuilder, WavBuilder};
        for bytes in [
            WavBuilder::new().frames(0).build(),
            AiffBuilder::new().frames(0).build(),
        ] {
            assert!(matches!(
                pcm_of(&bytes),
                Some(Err(PcmHashError::Container(AudioHashError::NoAudio)))
            ));
            let got = file_hashes_reader(Cursor::new(&bytes)).unwrap();
            assert!(matches!(got.audio, Err(AudioHashError::NoAudio)));
        }
    }

    /// Says it is `bytes.len()` long when seeked, but reads end at `cut`.
    struct EndsEarly {
        inner: Cursor<Vec<u8>>,
        cut: u64,
    }

    impl Read for EndsEarly {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let left = self.cut.saturating_sub(self.inner.position()) as usize;
            let n = buf.len().min(left);
            self.inner.read(&mut buf[..n])
        }
    }

    impl Seek for EndsEarly {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(to)
        }
    }

    #[test]
    fn a_file_that_ends_before_its_data_does_takes_the_separate_path() {
        use audio_fixtures::testkit::{AiffBuilder, WavBuilder};
        for bytes in [
            WavBuilder::new().frames(1000).build(),
            AiffBuilder::new().frames(1000).build(),
        ] {
            let cut = bytes.len() as u64 - 100;
            let got = file_hashes_reader(EndsEarly {
                inner: Cursor::new(bytes),
                cut,
            })
            .unwrap();
            // the separate path reads to the end of the data and finds it missing
            assert!(matches!(
                got.pcm,
                Some(Err(PcmHashError::Container(AudioHashError::Io(_))))
            ));
        }
    }

    #[test]
    fn file_hashes_retry_an_interrupted_read_and_fail_on_a_broken_one() {
        use audio_fixtures::testkit::WavBuilder;
        struct Flaky {
            inner: Cursor<Vec<u8>>,
            interrupt: bool,
            break_after: Option<u64>,
        }
        impl Read for Flaky {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.interrupt && self.inner.position() == 0 {
                    self.interrupt = false;
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                if self
                    .break_after
                    .is_some_and(|at| self.inner.position() >= at)
                {
                    return Err(std::io::Error::other("gone"));
                }
                let n = buf.len().min(7);
                self.inner.read(&mut buf[..n])
            }
        }
        impl Seek for Flaky {
            fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
                self.inner.seek(to)
            }
        }
        let bytes = WavBuilder::new().frames(100).build();
        let flaky = |interrupt, break_after| Flaky {
            inner: Cursor::new(bytes.clone()),
            interrupt,
            break_after,
        };
        let got = file_hashes_reader(flaky(true, None)).unwrap();
        assert_eq!(got.content, content_hash_reader(&bytes[..]).unwrap());
        assert_eq!(
            got.pcm.unwrap().unwrap(),
            pcm_hash_reader(Cursor::new(&bytes)).unwrap()
        );
        assert!(file_hashes_reader(flaky(false, Some(50))).is_err());
    }

    #[test]
    fn the_one_pass_hashes_of_a_file_are_the_hashes_of_its_path_functions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.flac");
        let bytes = flac(&[streaminfo(), vorbis(10)], &payload());
        std::fs::write(&path, &bytes).unwrap();
        let (content, audio) = hashes(&path).unwrap();
        assert_eq!(content, content_hash(&path).unwrap());
        assert_eq!(audio.unwrap(), audio_hash(&path).unwrap());
        assert!(hashes(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn extension_is_irrelevant_and_path_api_works() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = flac(&[streaminfo(), vorbis(10)], &payload());
        let a = dir.path().join("a.mp3");
        let b = dir.path().join("b.wav");
        std::fs::write(&a, &bytes).unwrap();
        std::fs::write(&b, &bytes).unwrap();
        assert_eq!(audio_hash(&a).unwrap(), hash_of(&bytes));
        assert_eq!(audio_hash(&b).unwrap(), hash_of(&bytes));
        assert!(matches!(
            audio_hash(&dir.path().join("missing")),
            Err(AudioHashError::Io(_))
        ));
    }

    #[test]
    fn padded_mp3_is_recognised_through_public_api() {
        let frames = mp3_frames(4);
        let mut padded = id3v2(50, false);
        padded.extend(vec![0u8; 700]);
        padded.extend(&frames);
        assert_eq!(hash_of(&padded), hash_of(&frames));
        // Padding alone, or padding before non-MP3 bytes, is not audio.
        let mut junk = vec![0u8; 700];
        junk.extend(b"fLaC");
        assert!(matches!(
            audio_hash_reader(Cursor::new(junk)),
            Err(AudioHashError::UnsupportedContainer)
        ));
    }

    #[test]
    fn aiff_without_chunks_is_malformed_through_public_api() {
        let mut aiff = b"FORM\0\0\0\x04AIFF".to_vec();
        aiff.extend([0u8; 64]);
        assert!(matches!(
            audio_hash_reader(Cursor::new(aiff)),
            Err(AudioHashError::Malformed { .. })
        ));
    }

    #[test]
    fn large_ranges_stream_through_buffer() {
        let frames: Vec<u8> = [0xFF, 0xF8]
            .into_iter()
            .chain((0..200_000u32).map(|i| (i % 251) as u8))
            .collect();
        let a = hash_of(&flac(&[streaminfo()], &frames));
        let b = hash_of(&flac(&[streaminfo(), padding(100)], &frames));
        assert_eq!(a, b);
    }

    // G-1: golden hashes. They freeze algorithm v1 (ADR-010). Changing any of
    // them means changing the algorithm, which requires a v2 prefix and an ADR
    // update, not an edit of these strings.
    const GOLDEN_FLAC: &str =
        "audio-sha256-v1:5bea0244e801fe98b4f845b98ef25f5846eefaba1619da0c16f5260c8ec7d75c";
    const GOLDEN_MP3: &str =
        "audio-sha256-v1:45ed07547ac44ba67e233a0537b5ebfca7e54a134cf3a9ce51f2a908227e74d2";
    const GOLDEN_WAV: &str =
        "audio-sha256-v1:59168282d97863fe19a2798e1b34feb99f88f6e93b63edfcdb85311dc2b9a70f";
    const GOLDEN_MP4: &str =
        "audio-sha256-v1:74c2aa21653be59c02bd6f2b3a88e2d8e6a64d9af6af28b12d8c5bfbf7d5e20a";

    const GOLDEN_AIFF: &str =
        "audio-sha256-v1:605f17d3e74497a329c3529fb8c2d04a7f7a3578139b1c9ec701ecd3d300a73d";

    // Golden inputs are spelled out byte by byte on purpose: they must not
    // depend on `fixtures`, whose builders may change.
    fn golden_flac() -> Vec<u8> {
        let mut v = b"fLaC".to_vec();
        v.extend([0x00, 0, 0, 34]); // STREAMINFO, not last
        v.extend([0x11; 34]);
        v.extend([0x84, 0, 0, 12]); // VORBIS_COMMENT, last
        v.extend([b'v'; 12]);
        for fill in 1..=4u8 {
            v.extend([0xFF, 0xF8]);
            v.extend([fill; 30]);
        }
        v
    }

    fn golden_mp3() -> Vec<u8> {
        let mut v = Vec::new();
        for fill in [1u8, 1, 3, 3, 5] {
            v.extend([0xFF, 0xFB, 0x90, 0x04]);
            v.extend([fill; 96]);
        }
        v
    }

    fn golden_wav() -> Vec<u8> {
        let mut v = b"RIFF".to_vec();
        v.extend(292u32.to_le_bytes());
        v.extend(b"WAVE");
        v.extend(b"fmt ");
        v.extend(16u32.to_le_bytes());
        v.extend([1u8; 16]);
        v.extend(b"data");
        v.extend(256u32.to_le_bytes());
        v.extend(0..=255u8);
        v
    }

    fn golden_aiff() -> Vec<u8> {
        let mut v = b"FORM".to_vec();
        v.extend(70u32.to_be_bytes()); // "AIFF" + COMM (26) + ANNO (16) + SSND (24)
        v.extend(b"AIFF");
        v.extend(b"COMM");
        v.extend(18u32.to_be_bytes());
        v.extend(1u16.to_be_bytes()); // channels
        v.extend(4u32.to_be_bytes()); // frames
        v.extend(16u16.to_be_bytes()); // sample size
        v.extend([0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]); // 44100 Hz, 80-bit extended
        v.extend(b"ANNO");
        v.extend(7u32.to_be_bytes());
        v.extend(b"ignored\0"); // odd length, with its pad byte
        v.extend(b"SSND");
        v.extend(16u32.to_be_bytes());
        v.extend([0u8; 8]); // offset, blockSize
        v.extend([0, 1, 0, 2, 0, 3, 0, 4]);
        v
    }

    fn golden_mp4() -> Vec<u8> {
        let mut v = 24u32.to_be_bytes().to_vec();
        v.extend(b"ftypM4A \0\0\0\0M4A isom");
        v.extend(24u32.to_be_bytes());
        v.extend(b"mdat");
        v.extend(b"mdat-payload-one");
        v.extend(11u32.to_be_bytes());
        v.extend(b"mdat");
        v.extend(b"two");
        v
    }

    #[test]
    fn g1_golden_hashes() {
        assert_eq!(hash_of(&golden_flac()).as_str(), GOLDEN_FLAC);
        assert_eq!(hash_of(&golden_mp3()).as_str(), GOLDEN_MP3);
        assert_eq!(hash_of(&golden_wav()).as_str(), GOLDEN_WAV);
        assert_eq!(hash_of(&golden_mp4()).as_str(), GOLDEN_MP4);
        assert_eq!(hash_of(&golden_aiff()).as_str(), GOLDEN_AIFF);
    }

    // Hand-built ADR-010 preimage:
    //   sha256( "mdma-audiohash\0v1\0" || tag[4] || for each range: u64_le(len) || bytes )
    fn spec_hash(tag: &[u8; 4], ranges: &[&[u8]]) -> String {
        let mut h = Sha256::new();
        h.update(b"mdma-audiohash\0v1\0");
        h.update(tag);
        for r in ranges {
            h.update((r.len() as u64).to_le_bytes());
            h.update(r);
        }
        let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        format!("audio-sha256-v1:{hex}")
    }

    #[test]
    fn preimage_matches_adr_for_wav() {
        let data: Vec<u8> = (0..=255u8).collect();
        let want = spec_hash(b"wav\0", &[&[1u8; 16], &data]);
        assert_eq!(hash_of(&golden_wav()).as_str(), want);
        assert_eq!(want, GOLDEN_WAV);
    }

    #[test]
    fn preimage_matches_adr_for_mp4_with_two_mdat_ranges() {
        let want = spec_hash(b"mp4\0", &[b"mdat-payload-one", b"two"]);
        assert_eq!(hash_of(&golden_mp4()).as_str(), want);
        assert_eq!(want, GOLDEN_MP4);
    }

    #[test]
    fn preimage_matches_adr_for_aiff() {
        let b = golden_aiff();
        // the COMM payload, then the SSND samples (not the offset/blockSize header)
        let comm_payload = &b[20..38];
        let samples = &b[b.len() - 8..];
        assert_eq!(comm_payload.len(), 18);
        let want = spec_hash(b"aif\0", &[comm_payload, samples]);
        assert_eq!(hash_of(&b).as_str(), want);
        assert_eq!(want, GOLDEN_AIFF);
    }

    #[test]
    fn preimage_matches_adr_for_flac_and_mp3() {
        let flac_b = golden_flac();
        // "fLaC" + STREAMINFO block (4 + 34) + last VORBIS block (4 + 12)
        let frames = &flac_b[4 + 38 + 16..];
        assert_eq!(frames.len(), 4 * 32);
        assert_eq!(hash_of(&flac_b).as_str(), spec_hash(b"flac", &[frames]));
        let mp3_b = golden_mp3();
        assert_eq!(hash_of(&mp3_b).as_str(), spec_hash(b"mp3\0", &[&mp3_b]));
    }

    #[test]
    fn id3v1_extended_is_stripped_through_public_api() {
        let frames = mp3_frames(4);
        let mut tagged = frames.clone();
        tagged.extend(id3v1_extended());
        tagged.extend(id3v1());
        assert_eq!(hash_of(&tagged), hash_of(&frames));
        let mut f = flac(&[streaminfo()], &flac_frames(3));
        let bare = hash_of(&f);
        f.extend(id3v1_extended());
        f.extend(id3v1());
        assert_eq!(hash_of(&f), bare);
    }

    // Base inputs for mutation fuzzing and invariance properties.
    fn valid_inputs() -> Vec<Vec<u8>> {
        let mut flac_tagged = id3v2(40, false);
        flac_tagged.extend(flac(
            &[streaminfo(), vorbis(30), picture(100)],
            &flac_frames(3),
        ));
        flac_tagged.extend(id3v1());
        let mut mp3_tagged = id3v2(40, true);
        mp3_tagged.extend(mp3_frames(4));
        mp3_tagged.extend(ape(120, true));
        mp3_tagged.extend(id3v1());
        vec![
            flac(&[streaminfo()], &flac_frames(2)),
            flac_tagged,
            mp3_frames(3),
            mp3_tagged,
            riff(&[fmt_chunk(1), chunk(b"data", &[1, 2, 3, 4, 5])]),
            riff(&[
                chunk(b"LIST", b"INFOabc"),
                fmt_chunk(1),
                chunk(b"data", &[9; 33]),
                chunk(b"id3 ", &[1; 11]),
            ]),
            mp4(&[
                ftyp(),
                mp4_box(b"mdat", b"abcdef"),
                mp4_box(b"moov", b"xyz"),
            ]),
            mp4(&[
                ftyp(),
                mp4_box_large(b"mdat", b"abc"),
                mp4_box_to_eof(b"mdat", b"de"),
            ]),
        ]
    }

    fn trailer(kind: usize, n: usize) -> Vec<u8> {
        match kind {
            0 => id3v1(),
            1 => ape(n, n.is_multiple_of(2)),
            2 => lyrics3v2(n),
            _ => id3v2(n, true),
        }
    }

    fn magic(i: usize) -> Vec<u8> {
        match i {
            0 => vec![],
            1 => b"fLaC".to_vec(),
            2 => b"RIFF\0\0\0\0WAVE".to_vec(),
            3 => b"\0\0\0\x18ftypM4A ".to_vec(),
            4 => vec![0xFF, 0xFB],
            _ => b"ID3\x04\0\0\0\0\0\x05".to_vec(),
        }
    }

    proptest! {
        // A fixed seed: every run explores the same cases, so coverage is repeatable.
        #![proptest_config(ProptestConfig {
            cases: 256,
            rng_seed: proptest::test_runner::RngSeed::Fixed(0x4d44_4d41),
            ..ProptestConfig::default()
        })]

        // Mutate valid files (4- and 8-byte windows, truncation): never panic.
        #[test]
        fn mutated_valid_files_never_panic(
            base in 0usize..8,
            edits in proptest::collection::vec(
                (any::<usize>(), any::<[u8; 8]>(), any::<bool>()),
                0..4,
            ),
            trunc in proptest::option::of(any::<usize>()),
        ) {
            let mut bytes = valid_inputs().swap_remove(base);
            for (at, window, wide) in edits {
                let len = if wide { 8 } else { 4 };
                if bytes.len() >= len {
                    let at = at % (bytes.len() - len + 1);
                    bytes[at..at + len].copy_from_slice(&window[..len]);
                }
            }
            if let Some(t) = trunc {
                let t = t % (bytes.len() + 1);
                bytes.truncate(t);
            }
            // (a broken layout included: the one pass answers what the two reads answer)
            assert_one_pass_equals_two(&bytes);
        }

        // Any sequence of trailing tags leaves the hash unchanged.
        #[test]
        fn trailers_never_change_the_hash(
            use_flac in any::<bool>(),
            frames in 1usize..6,
            trailers in proptest::collection::vec((0usize..4, 0usize..400), 0..4),
        ) {
            let audio = if use_flac {
                flac(&[streaminfo(), vorbis(9)], &flac_frames(frames))
            } else {
                mp3_frames(frames)
            };
            let mut tagged = audio.clone();
            for (kind, n) in trailers {
                tagged.extend(trailer(kind, n));
            }
            prop_assert_eq!(hash_of(&tagged), hash_of(&audio));
        }

        #[test]
        fn x3_never_panics(
            data in proptest::collection::vec(any::<u8>(), 0..65536),
            which in 0usize..6,
        ) {
            let mut bytes = magic(which);
            bytes.extend(data);
            let _ = audio_hash_reader(Cursor::new(bytes));
        }
    }
}
