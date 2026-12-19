//! Shared inbox utilities for ZIP extraction, audio detection, and filename handling.

use std::path::{Path, PathBuf};

pub use audio_format::AudioFormat;

fn audio_format(path: &Path) -> Option<AudioFormat> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .and_then(AudioFormat::from_extension)
}

/// Check if a file has any recognized audio extension.
pub fn is_audio_file(path: &Path) -> bool {
    audio_format(path).is_some()
}

/// Check if a file has an ingestible audio extension (case-insensitive).
///
/// The policy is `AudioFormat::is_ingestible`, the single source of truth; nothing
/// here lists extensions.
pub fn is_ingestible_audio(path: &Path) -> bool {
    audio_format(path).is_some_and(|f| f.is_ingestible())
}

/// The extensions an upload accepts, for a file input's `accept` attribute: every
/// ingestible extension with its dot, and `.zip`.
pub fn upload_accept() -> Vec<String> {
    AudioFormat::ingestible_extensions()
        .into_iter()
        .map(|ext| format!(".{ext}"))
        .chain(std::iter::once(".zip".to_string()))
        .collect()
}

/// The console route that takes one file into the inbox (`PUT <route>/<inbox path>`,
/// ADR-046 §5): the node's side and the client's, from one definition.
pub const UPLOAD_ROUTE: &str = "/api/inbox/files";

/// The header that carries the SHA-256 of the whole file, in lowercase hex.
pub const UPLOAD_SHA256_HEADER: &str = "x-content-sha256";

/// The most bytes one uploaded file may have.
pub const UPLOAD_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// What must stay free on the music volume after a file is written into the inbox (ADR-046):
/// every writer of the inbox keeps it (the console's upload, the node's import of a stick).
pub const FREE_RESERVE_BYTES: u64 = 1024 * 1024 * 1024;

/// Whether a file of `length` bytes may be written with `free` bytes free and still leave
/// [`FREE_RESERVE_BYTES`].
pub fn leaves_reserve(length: u64, free: u64) -> bool {
    free.saturating_sub(length) >= FREE_RESERVE_BYTES
}

/// What an uploaded or downloaded file holds, by its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upload {
    /// A ZIP archive of audio files.
    Zip,
    /// A single audio file of this format.
    Audio(AudioFormat),
}

/// Detect what a file is by magic bytes: a ZIP archive, or audio as `audio_format::sniff`
/// (the one sniffer) identifies it. `None` for anything else, or if it cannot be read.
pub fn detect_file_type(path: &Path) -> Option<Upload> {
    use std::io::{Read, Seek};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut magic = [0u8; 4];
    if file.read_exact(&mut magic).is_ok() && magic == *b"PK\x03\x04" {
        return Some(Upload::Zip);
    }
    file.rewind().ok()?;
    let audio_format::Sniffed::Format(format) = audio_format::sniff(&mut file, len).ok()? else {
        return None;
    };
    // The sniffer says "MP4 container"; uploads only take what ingest takes, and an
    // MP4 that is a picture or a video is not an `.m4a`.
    if !format.is_ingestible() {
        return None;
    }
    if format == AudioFormat::M4a {
        file.rewind().ok()?;
        let mut head = Vec::new();
        file.take(FTYP_READ_LIMIT).read_to_end(&mut head).ok()?;
        if !is_audio_mp4(&head) {
            return None;
        }
    }
    Some(Upload::Audio(format))
}

/// How much of the head is read to see the `ftyp` brands.
const FTYP_READ_LIMIT: u64 = 256;

/// Major brands of an MP4 that holds audio, or may (`isom`, `mp42`, ... name the
/// ISO base format, which carries audio or video; only the codec tells, and the
/// ingest reads that).
const AUDIO_MP4_BRANDS: [&[u8; 4]; 9] = [
    b"M4A ", b"M4B ", b"M4P ", b"mp41", b"mp42", b"isom", b"iso2", b"iso4", b"dash",
];

/// Brands that say audio outright, wherever they stand in the list.
const AUDIO_ONLY_BRANDS: [&[u8; 4]; 2] = [b"M4A ", b"M4B "];

/// Whether the `ftyp` box at the start of `head` is that of an audio MP4: its major
/// brand is an ISO/audio one, or an M4A/M4B brand is among the compatible ones. A HEIC
/// (`heic`, `mif1`), QuickTime (`qt  `) or 3GP (`3gp4`) file is not.
fn is_audio_mp4(head: &[u8]) -> bool {
    if head.len() < 16 || &head[4..8] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    let end = size.clamp(16, head.len());
    let major = &head[8..12];
    AUDIO_MP4_BRANDS.iter().any(|b| major == &b[..])
        || head[16..end]
            .as_chunks::<4>()
            .0
            .iter()
            .any(|c| AUDIO_ONLY_BRANDS.contains(&c))
}

/// Sanitize a string for use in filenames.
pub fn sanitize_filename(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect()
}

/// Generate a unique path, adding a numeric suffix if a file already exists.
pub fn unique_path(dir: &Path, filename: &str) -> PathBuf {
    // (a link, even a dangling one, is a name that is taken)
    let taken = |path: &Path| std::fs::symlink_metadata(path).is_ok();
    let dest_path = dir.join(filename);
    if !taken(&dest_path) {
        return dest_path;
    }

    let path = Path::new(filename);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("flac");

    let mut counter = 1;
    loop {
        let new_name = format!("{}_{}.{}", stem, counter, ext);
        let new_path = dir.join(&new_name);
        if !taken(&new_path) {
            return new_path;
        }
        counter += 1;
    }
}

/// What an archive may hold: how many entries, and how many bytes the audio in it unpacks
/// to. An archive is untrusted, and a few KB can claim (and unpack to) terabytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZipLimits {
    pub max_entries: usize,
    pub max_bytes: u64,
}

impl ZipLimits {
    /// Enough for a whole library in one archive, and not for a bomb.
    pub const DEFAULT: Self = Self {
        max_entries: 100_000,
        max_bytes: 500_000_000_000,
    };
}

/// Why a ZIP could not be unpacked.
#[derive(Debug, thiserror::Error)]
pub enum ZipError {
    /// It is no ZIP, or an entry of it cannot be read (a bad checksum, a cut archive).
    #[error("the ZIP cannot be read: {0}")]
    Corrupt(String),
    #[error("the archive holds more than {max} entries")]
    TooManyEntries { max: usize },
    #[error("the archive unpacks to more than {max_bytes} bytes")]
    TooLarge { max_bytes: u64 },
    #[error("cannot open the archive: {0}")]
    Io(#[from] std::io::Error),
}

/// What ended [`for_each_audio_entry`] before the end: the archive, or the caller.
#[derive(Debug)]
pub enum UnpackStop<E> {
    Zip(ZipError),
    Stopped(E),
}

impl<E> From<ZipError> for UnpackStop<E> {
    fn from(e: ZipError) -> Self {
        Self::Zip(e)
    }
}

/// How an entry's bytes failed to arrive, as [`Counted`] saw it.
enum Fault {
    OverLimit,
    Unreadable(String),
}

/// An entry's bytes, counted against what the whole archive may unpack to. The bytes are counted
/// as they arrive, not as the archive declares them, so a lying header cannot get past; no byte
/// over the limit is ever handed on.
struct Counted<'a, R> {
    inner: R,
    left: &'a std::cell::Cell<u64>,
    fault: &'a std::cell::RefCell<Option<Fault>>,
}

impl<R: std::io::Read> std::io::Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf).inspect_err(|e| {
            *self.fault.borrow_mut() = Some(Fault::Unreadable(e.to_string()));
        })?;
        if n as u64 > self.left.get() {
            *self.fault.borrow_mut() = Some(Fault::OverLimit);
            return Err(std::io::Error::other("the archive unpacks to too much"));
        }
        self.left.set(self.left.get() - n as u64);
        Ok(n)
    }
}

/// Hand each audio entry of the ZIP at `zip_path` to `each`, as its bare file name (the folders
/// of the archive are dropped) and a reader of its bytes, one after the other, never holding more
/// than a buffer. What is not audio the library ingests, a dot-file (a macOS `._x.flac`), or an
/// entry whose name leaves the archive is passed by. `each` stops it by returning an error.
///
/// What the archive may hold is `limits`: more entries, or more bytes in all than `max_bytes`
/// (counted as they are read), end it with the matching [`ZipError`], whatever `each` did with
/// the bytes it got.
pub fn for_each_audio_entry<E>(
    zip_path: &Path,
    limits: ZipLimits,
    mut each: impl FnMut(&str, &mut dyn std::io::Read) -> Result<(), E>,
) -> Result<(), UnpackStop<E>> {
    let corrupt = |e: zip::result::ZipError| ZipError::Corrupt(e.to_string());
    let file = std::fs::File::open(zip_path).map_err(ZipError::Io)?;
    let mut archive = zip::ZipArchive::new(file).map_err(corrupt)?;
    if archive.len() > limits.max_entries {
        return Err(ZipError::TooManyEntries {
            max: limits.max_entries,
        }
        .into());
    }

    let left = std::cell::Cell::new(limits.max_bytes);
    let fault = std::cell::RefCell::new(None);
    let faulted = |fault: &std::cell::RefCell<Option<Fault>>| {
        fault.borrow_mut().take().map(|f| match f {
            Fault::OverLimit => ZipError::TooLarge {
                max_bytes: limits.max_bytes,
            },
            Fault::Unreadable(why) => ZipError::Corrupt(why),
        })
    };
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(corrupt)?;
        if entry.is_dir() {
            continue;
        }
        // (an entry whose name leaves the archive has no enclosed name)
        let Some(path) = entry.enclosed_name() else {
            continue;
        };
        let Some(name) = path.file_name().and_then(|f| f.to_str()).map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.') || !is_ingestible_audio(Path::new(&name)) {
            tracing::debug!(path = %path.display(), "Skipping what is no ingestible audio");
            continue;
        }
        let mut reader = Counted {
            inner: entry,
            left: &left,
            fault: &fault,
        };
        let outcome = each(&name, &mut reader);
        if let Some(zip) = faulted(&fault) {
            return Err(zip.into());
        }
        outcome.map_err(UnpackStop::Stopped)?;
    }
    Ok(())
}

/// The folder a ZIP's files go into: the ZIP's own name without the extension (`Album.zip` is
/// `Album`). The one rule, for the CLI's report and the node's inbox alike.
pub fn zip_folder_name(zip_name: &Path) -> Option<&std::ffi::OsStr> {
    zip_name.file_stem()
}

/// Make a new file called `name` in `dir`, or the first of `name`, `name_1`, ... that is free.
/// The file is created exclusively, so nothing that is there (or a link in its place) is
/// written through.
fn create_unique(dir: &Path, name: &str) -> std::io::Result<(std::fs::File, PathBuf)> {
    loop {
        let path = unique_path(dir, name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Extract audio files from a ZIP archive to the output directory.
/// Returns the list of extracted file paths. An archive past [`ZipLimits::DEFAULT`] is
/// refused as `InvalidData`.
pub fn extract_zip(zip_path: &Path, output_dir: &Path) -> Result<Vec<PathBuf>, std::io::Error> {
    extract_zip_within(zip_path, output_dir, ZipLimits::DEFAULT)
}

/// [`extract_zip`] with the limits given. Whatever fails, no file of this call is left.
pub fn extract_zip_within(
    zip_path: &Path,
    output_dir: &Path,
    limits: ZipLimits,
) -> Result<Vec<PathBuf>, std::io::Error> {
    let mut extracted: Vec<PathBuf> = Vec::new();
    let result = for_each_audio_entry(zip_path, limits, |name, reader| {
        let (mut out, path) = create_unique(output_dir, name)?;
        extracted.push(path.clone());
        std::io::copy(reader, &mut out)?;
        tracing::info!(dest = %path.display(), "Extracted audio file");
        Ok::<(), std::io::Error>(())
    });
    match result {
        Ok(()) => Ok(extracted),
        Err(stop) => {
            for path in &extracted {
                let _ = std::fs::remove_file(path);
            }
            Err(match stop {
                UnpackStop::Zip(ZipError::Io(e)) | UnpackStop::Stopped(e) => e,
                UnpackStop::Zip(zip) => {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, zip.to_string())
                }
            })
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_file_may_be_written_only_when_the_reserve_stays_free() {
        let reserve = super::FREE_RESERVE_BYTES;
        assert!(super::leaves_reserve(10, reserve + 10));
        assert!(!super::leaves_reserve(11, reserve + 10));
        assert!(!super::leaves_reserve(0, reserve - 1));
        assert!(!super::leaves_reserve(u64::MAX, 0));
    }

    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::rstest;
    use std::io::Write;

    #[rstest]
    #[case("track.flac", true)]
    #[case("track.FLAC", true)]
    #[case("track.mp3", true)]
    #[case("track.wav", true)]
    #[case("track.aif", true)]
    #[case("track.aiff", true)]
    #[case("track.m4a", true)]
    #[case("track.M4A", true)]
    #[case("cover.jpg", false)]
    #[case("notes.txt", false)]
    #[case("noext", false)]
    fn audio_extension_recognition(#[case] filename: &str, #[case] expected: bool) {
        assert_eq!(is_audio_file(Path::new(filename)), expected);
    }

    #[rstest]
    #[case("track.flac", true)]
    #[case("track.FLAC", true)]
    #[case("track.mp3", true)]
    #[case("track.MP3", true)]
    #[case("track.wav", true)]
    #[case("track.WAV", true)]
    #[case("track.m4a", true)]
    #[case("track.M4A", true)]
    #[case("track.aif", true)]
    #[case("track.AIF", true)]
    #[case("track.aiff", true)]
    #[case("track.AIFF", true)]
    #[case("cover.jpg", false)]
    #[case("noext", false)]
    fn ingestible_audio_follows_the_ingest_policy(#[case] filename: &str, #[case] expected: bool) {
        assert_eq!(is_ingestible_audio(Path::new(filename)), expected);
    }

    #[test]
    fn upload_accept_lists_the_ingestible_extensions_and_zip() {
        let accept = upload_accept();
        for ext in [".flac", ".mp3", ".wav", ".m4a", ".aiff", ".aif", ".zip"] {
            assert!(accept.iter().any(|a| a == ext), "{ext} missing: {accept:?}");
        }
        // Everything listed but `.zip` is ingestible per `is_ingestible_audio`.
        for ext in accept.iter().filter(|a| *a != ".zip") {
            assert!(is_ingestible_audio(Path::new(&format!("x{ext}"))));
        }
    }

    #[rstest]
    #[case(b"fLaC\x00\x00" as &[u8], Some(Upload::Audio(AudioFormat::Flac)))]
    #[case(b"\x50\x4B\x03\x04extra", Some(Upload::Zip))]
    #[case(b"\xFF\xFBdata\x00", Some(Upload::Audio(AudioFormat::Mp3)))]
    #[case(b"RIFF\x04\0\0\0WAVEfmt ", Some(Upload::Audio(AudioFormat::Wav)))]
    #[case(b"FORM\0\0\0\x04AIFF", Some(Upload::Audio(AudioFormat::Aiff)))]
    #[case(b"FORM\0\0\0\x04AIFCCOMM", Some(Upload::Audio(AudioFormat::Aiff)))]
    #[case(b"\0\0\0\x18ftypM4A \0\0\0\0", Some(Upload::Audio(AudioFormat::M4a)))]
    #[case(
        b"\0\0\0\x18ftypisom\0\0\0\0mp42",
        Some(Upload::Audio(AudioFormat::M4a))
    )]
    // a 3GP whose compatible brands say M4A is audio
    #[case(
        b"\0\0\0\x18ftyp3gp4\0\0\0\0M4A ",
        Some(Upload::Audio(AudioFormat::M4a))
    )]
    // MP4 containers that are not audio: HEIC, QuickTime MOV, 3GP
    #[case(b"\0\0\0\x18ftypheic\0\0\0\0mif1", None)]
    #[case(b"\0\0\0\x18ftypqt  \0\0\0\0qt  ", None)]
    #[case(b"\0\0\0\x18ftyp3gp4\x00\x00\x00\x003gp4", None)]
    // not audio: an 8SVX IFF, a non-WAVE RIFF, a bare ID3 stub, zeros
    #[case(b"FORM\0\0\0\x048SVXVHDR", None)]
    #[case(b"RIFF\x04\0\0\0AVI LIST", None)]
    #[case(b"\x49\x44\x33\x04data", None)]
    #[case(b"\x00\x00\x00\x00", None)]
    fn magic_byte_detection(#[case] bytes: &[u8], #[case] expected: Option<Upload>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test_file");
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(detect_file_type(&path), expected);
    }

    #[test]
    fn id3_prefixed_flac_and_mp3_are_told_apart() {
        // A 20-byte ID3v2.4 tag (10-byte header, 10 bytes of body), then the audio.
        let tag = |body: &[u8]| {
            let mut v = b"ID3\x04\0\0\0\0\0\x0a".to_vec();
            v.extend([0u8; 10]);
            v.extend(body);
            v
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test_file");
        std::fs::write(&path, tag(b"fLaC\0\0\0\0")).unwrap();
        assert_eq!(
            detect_file_type(&path),
            Some(Upload::Audio(AudioFormat::Flac))
        );
        std::fs::write(&path, tag(&[0xFF, 0xFB, 0x90, 0x00])).unwrap();
        assert_eq!(
            detect_file_type(&path),
            Some(Upload::Audio(AudioFormat::Mp3))
        );
    }

    #[rstest]
    #[case("a/b\\c:d", "a_b_c_d")]
    #[case("ok name", "ok name")]
    #[case("a*b?c\"d<e>f|g", "a_b_c_d_e_f_g")]
    fn sanitize_special_chars(#[case] input: &str, #[case] expected: &str) {
        assert_eq!(sanitize_filename(input), expected);
    }

    #[test]
    fn unique_path_no_collision() {
        let dir = tempfile::tempdir().unwrap();
        let result = unique_path(dir.path(), "track.flac");
        assert_eq!(result, dir.path().join("track.flac"));
    }

    #[test]
    fn unique_path_with_collision() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("track.flac"), b"").unwrap();
        let result = unique_path(dir.path(), "track.flac");
        assert_eq!(result, dir.path().join("track_1.flac"));
    }

    #[test]
    fn unique_path_multiple_collisions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("track.flac"), b"").unwrap();
        std::fs::write(dir.path().join("track_1.flac"), b"").unwrap();
        let result = unique_path(dir.path(), "track.flac");
        assert_eq!(result, dir.path().join("track_2.flac"));
    }

    fn zip_of(path: &Path, entries: &[(&str, &[u8])]) {
        let mut writer = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn extract_zip_refuses_more_entries_than_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("many.zip");
        zip_of(
            &zip_path,
            &[("a.flac", b"x"), ("b.flac", b"x"), ("c.flac", b"x")],
        );
        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let limits = ZipLimits {
            max_entries: 2,
            max_bytes: u64::MAX,
        };
        let err = extract_zip_within(&zip_path, &out, limits).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("more than 2 entries"), "{err}");
        // exactly at the limit is fine
        let limits = ZipLimits {
            max_entries: 3,
            max_bytes: u64::MAX,
        };
        assert_eq!(
            extract_zip_within(&zip_path, &out, limits).unwrap().len(),
            3
        );
    }

    #[test]
    fn extract_zip_refuses_more_bytes_than_the_limit_and_leaves_no_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("bomb.zip");
        // compresses to almost nothing, unpacks to 100 KB
        let big = vec![0u8; 100_000];
        zip_of(&zip_path, &[("a.flac", &big), ("b.flac", &big)]);
        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let limits = ZipLimits {
            max_entries: 10,
            max_bytes: 150_000,
        };
        let err = extract_zip_within(&zip_path, &out, limits).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("more than 150000 bytes"), "{err}");
        // what was written before the limit is no more than the limit
        let written: u64 = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().metadata().unwrap().len())
            .sum();
        assert!(written <= 150_000, "{written}");
    }

    #[test]
    fn the_entries_of_a_zip_are_audio_by_bare_name_without_dot_files() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("a.zip");
        zip_of(
            &zip_path,
            &[
                ("Album/01 One.flac", b"fLaC1"),
                ("__MACOSX/Album/._01 One.flac", b"junk"),
                ("Album/cover.jpg", b"img"),
                ("Album/.hidden.flac", b"fLaC2"),
            ],
        );
        let mut seen = Vec::new();
        for_each_audio_entry(&zip_path, ZipLimits::DEFAULT, |name, reader| {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(reader, &mut bytes)?;
            seen.push((name.to_owned(), bytes));
            Ok::<(), std::io::Error>(())
        })
        .unwrap();
        assert_eq!(seen, vec![("01 One.flac".to_owned(), b"fLaC1".to_vec())]);
    }

    #[test]
    fn a_zip_that_is_none_is_corrupt_and_the_limits_have_their_own_errors() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.zip");
        std::fs::write(&bad, b"not a zip at all").unwrap();
        let each = |_: &str, _: &mut dyn std::io::Read| Ok::<(), std::io::Error>(());
        assert!(matches!(
            for_each_audio_entry(&bad, ZipLimits::DEFAULT, each),
            Err(UnpackStop::Zip(ZipError::Corrupt(_)))
        ));

        let zip_path = dir.path().join("a.zip");
        zip_of(&zip_path, &[("a.flac", &[0u8; 1000]), ("b.flac", b"x")]);
        let few = ZipLimits {
            max_entries: 1,
            max_bytes: u64::MAX,
        };
        assert!(matches!(
            for_each_audio_entry(&zip_path, few, each),
            Err(UnpackStop::Zip(ZipError::TooManyEntries { max: 1 }))
        ));
        let small = ZipLimits {
            max_entries: 10,
            max_bytes: 10,
        };
        let read_all = |_: &str, reader: &mut dyn std::io::Read| {
            std::io::copy(reader, &mut std::io::sink()).map(|_| ())
        };
        assert!(matches!(
            for_each_audio_entry(&zip_path, small, read_all),
            Err(UnpackStop::Zip(ZipError::TooLarge { max_bytes: 10 }))
        ));
    }

    #[test]
    fn extract_zip_removes_what_it_unpacked_when_it_fails() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("a.zip");
        zip_of(&zip_path, &[("a.flac", b"fLaC"), ("b.flac", &[0u8; 1000])]);
        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let limits = ZipLimits {
            max_entries: 10,
            max_bytes: 100,
        };
        assert!(extract_zip_within(&zip_path, &out, limits).is_err());
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);
    }

    #[test]
    fn extract_zip_never_writes_through_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("a.zip");
        zip_of(&zip_path, &[("a.flac", b"fLaC")]);
        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let elsewhere = dir.path().join("elsewhere");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&elsewhere, out.join("a.flac")).unwrap();
        let extracted = extract_zip(&zip_path, &out).unwrap();
        assert!(!elsewhere.exists(), "nothing is written through the link");
        assert_eq!(extracted, vec![out.join("a_1.flac")]);
    }

    #[test]
    fn a_zip_goes_to_the_folder_of_its_name() {
        assert_eq!(
            zip_folder_name(Path::new("dir/Album.v2.zip")),
            Some(std::ffi::OsStr::new("Album.v2"))
        );
    }

    #[test]
    fn extract_zip_filters_audio_only() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("test.zip");
        let output_dir = dir.path().join("output");
        std::fs::create_dir(&output_dir).unwrap();

        // Create a ZIP with one audio file and one non-audio file
        let file = std::fs::File::create(&zip_path).unwrap();
        let mut zip_writer = zip::ZipWriter::new(file);

        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);

        zip_writer.start_file("track.flac", options).unwrap();
        // Write FLAC-like content
        zip_writer.write_all(b"fLaC fake audio data").unwrap();

        zip_writer.start_file("cover.jpg", options).unwrap();
        zip_writer.write_all(b"fake image data").unwrap();

        zip_writer
            .start_file("subfolder/other.mp3", options)
            .unwrap();
        zip_writer.write_all(b"ID3 fake mp3 data").unwrap();

        zip_writer.finish().unwrap();

        let extracted = extract_zip(&zip_path, &output_dir).unwrap();
        assert_eq!(extracted.len(), 2);

        // Should have extracted track.flac and other.mp3 (flattened from subfolder)
        let names: Vec<String> = extracted
            .iter()
            .filter_map(|p| {
                p.file_name()
                    .and_then(|f| f.to_str())
                    .map(|s| s.to_string())
            })
            .collect();
        assert!(names.contains(&"track.flac".to_string()));
        assert!(names.contains(&"other.mp3".to_string()));
    }

    #[test]
    fn extract_zip_extracts_audio_including_aiff_and_skips_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("test.zip");
        let output_dir = dir.path().join("output");
        std::fs::create_dir(&output_dir).unwrap();

        let file = std::fs::File::create(&zip_path).unwrap();
        let mut zip_writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);

        zip_writer.start_file("track.flac", options).unwrap();
        zip_writer.write_all(b"fLaC fake audio data").unwrap();

        zip_writer.start_file("track.wav", options).unwrap();
        zip_writer.write_all(b"RIFF fake wav data").unwrap();

        zip_writer.start_file("track.m4a", options).unwrap();
        zip_writer
            .write_all(b"\x00\x00\x00\x20ftyp fake m4a data")
            .unwrap();

        zip_writer.start_file("track.aiff", options).unwrap();
        zip_writer.write_all(b"FORM fake aiff data").unwrap();

        zip_writer.start_file("Other.AIF", options).unwrap();
        zip_writer.write_all(b"FORM fake aiff data").unwrap();

        zip_writer.start_file("cover.jpg", options).unwrap();
        zip_writer.write_all(b"fake image data").unwrap();

        zip_writer.finish().unwrap();

        let extracted = extract_zip(&zip_path, &output_dir).unwrap();
        assert_eq!(extracted.len(), 5);
        let names: Vec<String> = extracted
            .iter()
            .filter_map(|p| {
                p.file_name()
                    .and_then(|f| f.to_str())
                    .map(|s| s.to_string())
            })
            .collect();
        assert!(names.contains(&"track.flac".to_string()));
        assert!(names.contains(&"track.wav".to_string()));
        assert!(names.contains(&"track.m4a".to_string()));
        assert!(names.contains(&"track.aiff".to_string()));
        assert!(names.contains(&"Other.AIF".to_string()));
    }
}
