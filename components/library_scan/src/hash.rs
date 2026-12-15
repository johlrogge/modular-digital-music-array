//! Hashing the files of a scan, in parallel, with progress told through a callback.

use crate::cache::{CacheError, HashCache};
use crate::scan::{mtime_ns, ScanFile};
use library_ipc_client::{AudioHash, ContentHash, PcmHash};
use std::fs::File;
use std::io::{ErrorKind, Read, Seek};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

/// What the node is asked about a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hashes {
    pub content: ContentHash,
    /// `None` when the file has no audio payload the AudioHash can find (it is still
    /// matched by its content).
    pub audio: Option<AudioHash>,
    /// The PcmHash of the samples of an AIFF or a WAV (the formats whose samples are read
    /// without a decoder, so it matches the PcmHash of a FLAC made of the file). `None` for
    /// every other format: a FLAC's is not computed here.
    pub pcm: Option<PcmHash>,
}

/// The hashes of everything `reader` gives, from one read: the content and audio hashes and,
/// for an AIFF or a WAV, the PcmHash. A FLAC, which would need a decoder, and every other
/// format get none, and so does a file PcmHash does not cover (float, compressed, more than
/// two channels, damaged). An error reading, a cancel included, is an error.
fn hashes_of_reader<R: Read + Seek>(reader: R) -> std::io::Result<Hashes> {
    use audio_hash::{AudioHashError, PcmHashError};
    let found = audio_hash::file_hashes_reader(reader)?;
    let pcm = match found.pcm {
        Some(Ok(pcm)) => Some(pcm),
        Some(Err(PcmHashError::Container(AudioHashError::Io(e)))) => return Err(e),
        Some(Err(_)) | None => None,
    };
    Ok(Hashes {
        content: ContentHash::from(found.content),
        audio: found.audio.ok(),
        pcm,
    })
}

/// The hashes of `file`, from one read of it.
pub fn hash_file(file: &ScanFile) -> std::io::Result<Hashes> {
    hashes_of_reader(File::open(&file.path)?)
}

/// Open `file` for reading, for a file that may not be trusted. It is opened without
/// following a link (`O_NOFOLLOW`) and without waiting for a writer (`O_NONBLOCK`, so a
/// pipe put in its place does not hang the open). On the handle that was opened it must
/// be a regular file, and the same one the scan saw: the same device and inode, size and
/// modification time. Anything else is an error that says what it is.
pub fn open_strict(file: &ScanFile) -> std::io::Result<File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&file.path)
        .map_err(|e| match e.raw_os_error() {
            Some(libc::ELOOP) => std::io::Error::new(e.kind(), "a link"),
            _ => e,
        })?;
    let meta = handle.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let changed = |what: String| {
        std::io::Error::new(
            ErrorKind::InvalidData,
            format!("changed since it was scanned: {what}"),
        )
    };
    if (meta.dev(), meta.ino()) != (file.dev, file.ino) {
        return Err(changed("it is another file".to_string()));
    }
    if meta.len() != file.size {
        return Err(changed(format!(
            "its size is {} bytes, was {}",
            meta.len(),
            file.size
        )));
    }
    if mtime_ns(&meta) != file.mtime_ns {
        return Err(changed("it was modified".to_string()));
    }
    Ok(handle)
}

/// The hashes of `file`, from one read of it, for a file that may not be trusted (see
/// [`open_strict`]): a file that changed since the scan is an error, not a hash of
/// something else.
pub fn hash_file_strict(file: &ScanFile) -> std::io::Result<Hashes> {
    hashes_of_reader(open_strict(file)?)
}

/// A file that stops being read, with an error, once `cancel` is set: checked at each read, so a
/// cancel does not wait for the end of a multi-gigabyte file. (Not `ErrorKind::Interrupted`,
/// which readers retry.)
struct CancelReader<'a> {
    file: File,
    cancel: &'a AtomicBool,
}

impl std::io::Read for CancelReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("cancelled"));
        }
        self.file.read(buf)
    }
}

impl std::io::Seek for CancelReader<'_> {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.file.seek(to)
    }
}

/// [`hash_file_strict`] that gives up with the error "cancelled" as soon as `cancel` is set,
/// in the middle of the file too.
pub fn hash_file_cancellable(file: &ScanFile, cancel: &AtomicBool) -> std::io::Result<Hashes> {
    hash_handle_cancellable(open_strict(file)?, cancel)
}

/// The hashes of everything an opened `file` holds, from one read, giving up with the error
/// "cancelled" as soon as `cancel` is set: for a file of the caller's own (a copy it made), which
/// needs no check that it is what a scan saw. The format is told by the bytes, not the name.
pub fn hash_handle_cancellable(file: File, cancel: &AtomicBool) -> std::io::Result<Hashes> {
    hashes_of_reader(CancelReader { file, cancel })
}

/// Why a file could not be hashed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashFailure {
    pub kind: ErrorKind,
    pub reason: String,
}

impl From<std::io::Error> for HashFailure {
    fn from(e: std::io::Error) -> Self {
        Self {
            kind: e.kind(),
            reason: e.to_string(),
        }
    }
}

/// What came of hashing a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileHash {
    Hashed(Hashes),
    Failed(HashFailure),
    /// The hashing was cancelled before it came to this file.
    Cancelled,
}

/// The files of a scan with what came of hashing each, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hashed {
    pub files: Vec<ScanFile>,
    pub results: Vec<FileHash>,
}

/// How far the hashing is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HashProgress {
    pub files_done: usize,
    pub files_total: usize,
    /// Bytes of the files done, those taken from the cache included.
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// Bytes actually read, which the speed is of.
    pub bytes_read: u64,
    pub cache_hits: usize,
}

/// Hash `files` with `workers` readers (at least one), taking from `cache` what is known
/// and adding what is computed. `on_progress` is told at the start and after every file.
///
/// Once `cancel` is set no file is started: those not hashed by then are
/// [`FileHash::Cancelled`]. Files that lie where the cache cannot key them are an error
/// before anything is hashed.
pub fn hash_all<H, P>(
    files: Vec<ScanFile>,
    cache: &mut HashCache,
    workers: usize,
    cancel: &AtomicBool,
    hasher: &H,
    mut on_progress: P,
) -> Result<Hashed, CacheError>
where
    H: Fn(&ScanFile) -> std::io::Result<Hashes> + Sync,
    P: FnMut(&HashProgress),
{
    cache.check(&files)?;
    let mut results: Vec<Option<FileHash>> = (0..files.len()).map(|_| None).collect();
    let mut progress = HashProgress {
        files_total: files.len(),
        bytes_total: files.iter().map(|f| f.size).sum(),
        ..HashProgress::default()
    };
    for (slot, file) in results.iter_mut().zip(&files) {
        if let Some(hashes) = cache.get(file) {
            *slot = Some(FileHash::Hashed(hashes));
            progress.files_done += 1;
            progress.bytes_done += file.size;
            progress.cache_hits += 1;
        }
    }
    on_progress(&progress);

    let todo: Vec<usize> = (0..files.len()).filter(|&i| results[i].is_none()).collect();
    let next = AtomicUsize::new(0);
    let (sender, receiver) = mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..workers.max(1).min(todo.len()) {
            let (sender, next, todo, files) = (sender.clone(), &next, &todo, &files);
            scope.spawn(move || {
                while !cancel.load(Ordering::Relaxed) {
                    let Some(&i) = todo.get(next.fetch_add(1, Ordering::SeqCst)) else {
                        break;
                    };
                    let hashed = hasher(&files[i]);
                    if sender.send((i, hashed)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        for (i, hashed) in receiver {
            let result = match hashed {
                Ok(hashes) => {
                    cache.put(&files[i], &hashes);
                    FileHash::Hashed(hashes)
                }
                Err(e) => FileHash::Failed(e.into()),
            };
            results[i] = Some(result);
            progress.files_done += 1;
            progress.bytes_done += files[i].size;
            progress.bytes_read += files[i].size;
            on_progress(&progress);
        }
    });
    let results = results
        .into_iter()
        .map(|r| r.unwrap_or(FileHash::Cancelled))
        .collect();
    Ok(Hashed { files, results })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::KeyScheme;
    use crate::test_support::{hashes, scan_file};
    use pretty_assertions::assert_eq;
    use std::path::Path;

    fn cache_in(dir: &Path) -> HashCache {
        HashCache::load(Some(dir.join("hashes.json")), KeyScheme::path())
    }

    /// Hashes that depend on the file's size alone, counting the files it reads.
    fn counting(reads: &AtomicUsize) -> impl Fn(&ScanFile) -> std::io::Result<Hashes> + Sync + '_ {
        move |file| {
            reads.fetch_add(1, Ordering::SeqCst);
            let len = std::fs::metadata(&file.path)?.len();
            Ok(hashes(len as u8))
        }
    }

    fn all(
        files: Vec<ScanFile>,
        cache: &mut HashCache,
        hasher: &(impl Fn(&ScanFile) -> std::io::Result<Hashes> + Sync),
    ) -> Hashed {
        hash_all(files, cache, 4, &AtomicBool::new(false), hasher, |_| {}).unwrap()
    }

    fn done(hashed: &Hashed) -> Vec<FileHash> {
        hashed.results.clone()
    }

    #[test]
    fn a_file_is_hashed_in_one_read_to_what_the_two_hashes_say() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let got = hash_file(&file).unwrap();
        assert_eq!(
            got.content,
            ContentHash::from(audio_hash::content_hash(&file.path).unwrap())
        );
        assert_eq!(got.audio, audio_hash::audio_hash(&file.path).ok());
    }

    /// The same 600 stereo 16-bit frames, as an AIFF and as a WAV (the two raw containers a
    /// FLAC of the same samples has its PcmHash equal to: see the `audio_hash` tests).
    fn same_samples() -> (Vec<u8>, Vec<u8>) {
        use audio_fixtures::testkit::{AiffBuilder, WavBuilder};
        let samples: Vec<i32> = (0..1200).map(|i| (i * 37) % 20_000 - 10_000).collect();
        let aiff = AiffBuilder::new().pcm(samples.clone()).build();
        let wav = WavBuilder::new()
            .frames(600)
            .data_bytes(audio_fixtures::le_samples(&samples, 2))
            .build();
        (aiff, wav)
    }

    #[test]
    fn an_aiff_and_a_wav_of_the_same_samples_have_the_same_pcm_hash_and_other_hashes() {
        let dir = tempfile::tempdir().unwrap();
        let (aiff, wav) = same_samples();
        let a = hash_file(&scan_file(dir.path(), "a.aiff", &aiff)).unwrap();
        let w = hash_file(&scan_file(dir.path(), "w.wav", &wav)).unwrap();
        assert!(a.pcm.is_some());
        // what the separate PcmHash of each file says
        assert_eq!(a.pcm, audio_hash::pcm_hash(&dir.path().join("a.aiff")).ok());
        assert_eq!(w.pcm, audio_hash::pcm_hash(&dir.path().join("w.wav")).ok());
        assert_eq!(a.pcm, w.pcm);
        assert_ne!(a.content, w.content);
        assert_ne!(a.audio, w.audio);
        // the same through the strict and the cancellable hashers
        let file = scan_file(dir.path(), "again.aiff", &aiff);
        assert_eq!(hash_file_strict(&file).unwrap().pcm, a.pcm);
        let cancel = AtomicBool::new(false);
        assert_eq!(hash_file_cancellable(&file, &cancel).unwrap().pcm, a.pcm);
        // other samples, another hash
        let other = audio_fixtures::testkit::AiffBuilder::new()
            .frames(600)
            .build();
        let o = hash_file(&scan_file(dir.path(), "o.aiff", &other)).unwrap();
        assert_ne!(o.pcm, a.pcm);
    }

    #[test]
    fn a_file_the_pcm_hash_does_not_cover_has_none_and_is_still_hashed() {
        use audio_fixtures::testkit::{AiffBuilder, Codec};
        let dir = tempfile::tempdir().unwrap();
        let float = AiffBuilder::new().aifc(Codec::Fl32).frames(100).build();
        let got = hash_file(&scan_file(dir.path(), "float.aiff", &float)).unwrap();
        assert_eq!(got.pcm, None);
        assert!(got.audio.is_some());
        let junk = hash_file(&scan_file(dir.path(), "junk.wav", b"not audio")).unwrap();
        assert_eq!(junk.pcm, None);
    }

    #[test]
    fn a_file_that_has_no_pcm_hash_is_hashed_once_and_not_again() {
        use audio_fixtures::testkit::{AiffBuilder, Codec};
        let dir = tempfile::tempdir().unwrap();
        let float = AiffBuilder::new().aifc(Codec::Fl32).frames(100).build();
        let files = vec![scan_file(dir.path(), "float.aiff", &float)];
        let reads = AtomicUsize::new(0);
        let hasher = |file: &ScanFile| {
            reads.fetch_add(1, Ordering::SeqCst);
            hash_file(file)
        };
        let mut cache = cache_in(dir.path());
        let first = all(files.clone(), &mut cache, &hasher);
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        let FileHash::Hashed(h) = &first.results[0] else {
            panic!("{:?}", first.results[0]);
        };
        assert_eq!(h.pcm, None);
        all(files, &mut cache, &hasher);
        assert_eq!(
            reads.load(Ordering::SeqCst),
            1,
            "the cache knows it has none"
        );
    }

    #[test]
    fn hashing_reads_each_file_once_in_order_and_the_cache_spares_the_next_run() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<ScanFile> = (1..=9u8)
            .map(|n| scan_file(dir.path(), &format!("{n}.flac"), &vec![0; n as usize]))
            .collect();
        let reads = AtomicUsize::new(0);
        let mut cache = cache_in(dir.path());

        let first = all(files.clone(), &mut cache, &counting(&reads));
        assert_eq!(reads.load(Ordering::SeqCst), 9);
        let expected: Vec<_> = (1..=9u8).map(|n| FileHash::Hashed(hashes(n))).collect();
        assert_eq!(done(&first), expected);
        assert_eq!(first.files, files);

        let mut seen = Vec::new();
        let second = hash_all(
            files,
            &mut cache,
            4,
            &AtomicBool::new(false),
            &counting(&reads),
            |p| seen.push(*p),
        )
        .unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 9, "nothing read again");
        assert_eq!(done(&second), expected);
        let last = seen.last().unwrap();
        assert_eq!(
            (last.files_done, last.cache_hits, last.bytes_read),
            (9, 9, 0)
        );
    }

    #[test]
    fn a_changed_file_is_hashed_again_and_the_others_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let a = scan_file(dir.path(), "a.flac", b"1");
        let b = scan_file(dir.path(), "b.flac", b"22");
        let reads = AtomicUsize::new(0);
        let mut cache = cache_in(dir.path());
        all(vec![a.clone(), b], &mut cache, &counting(&reads));
        assert_eq!(reads.load(Ordering::SeqCst), 2);

        let b2 = scan_file(dir.path(), "b.flac", b"333");
        let again = all(vec![a, b2], &mut cache, &counting(&reads));
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        assert_eq!(
            done(&again),
            vec![FileHash::Hashed(hashes(1)), FileHash::Hashed(hashes(3))]
        );
    }

    #[test]
    fn a_file_that_cannot_be_read_is_reported_with_its_kind_and_the_rest_go_on() {
        let dir = tempfile::tempdir().unwrap();
        let good = scan_file(dir.path(), "good.flac", b"abc");
        let missing = ScanFile {
            path: dir.path().join("missing.flac"),
            name: "missing.flac".into(),
            size: 5,
            mtime_ns: Some(1),
            dev: 0,
            ino: 0,
        };
        let mut cache = HashCache::load(None, KeyScheme::path());
        let hashed = all(vec![missing, good], &mut cache, &hash_file);
        match &hashed.results[0] {
            FileHash::Failed(failure) => assert_eq!(failure.kind, ErrorKind::NotFound),
            other => panic!("{other:?}"),
        }
        let FileHash::Hashed(ok) = &hashed.results[1] else {
            panic!("{:?}", hashed.results[1]);
        };
        assert_eq!(
            ok.content.as_str(),
            // sha256("abc")
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(ok.audio, None, "not a container the AudioHash knows");
    }

    #[test]
    fn nothing_to_hash_is_fine() {
        let mut cache = HashCache::load(None, KeyScheme::path());
        let mut told = 0;
        let hashed = hash_all(
            vec![],
            &mut cache,
            4,
            &AtomicBool::new(false),
            &hash_file,
            |_| told += 1,
        )
        .unwrap();
        assert_eq!(hashed.results, vec![]);
        assert_eq!(told, 1);
    }

    #[test]
    fn a_cancelled_hashing_starts_no_file_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<ScanFile> = (1..=3u8)
            .map(|n| scan_file(dir.path(), &format!("{n}.flac"), &vec![0; n as usize]))
            .collect();
        let reads = AtomicUsize::new(0);
        let mut cache = HashCache::load(None, KeyScheme::path());
        let hashed = hash_all(
            files,
            &mut cache,
            4,
            &AtomicBool::new(true),
            &counting(&reads),
            |_| {},
        )
        .unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        assert_eq!(hashed.results, vec![FileHash::Cancelled; 3]);
    }

    #[test]
    fn a_cancel_in_the_middle_leaves_the_rest_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<ScanFile> = (1..=5u8)
            .map(|n| scan_file(dir.path(), &format!("{n}.flac"), &vec![0; n as usize]))
            .collect();
        let cancel = AtomicBool::new(false);
        let mut cache = HashCache::load(None, KeyScheme::path());
        // one reader, which asks for the cancel while it hashes the second file
        let hasher = |file: &ScanFile| {
            if file.size == 2 {
                cancel.store(true, Ordering::SeqCst);
            }
            Ok(hashes(file.size as u8))
        };
        let hashed = hash_all(files, &mut cache, 1, &cancel, &hasher, |_| {}).unwrap();
        assert_eq!(
            hashed.results,
            vec![
                FileHash::Hashed(hashes(1)),
                FileHash::Hashed(hashes(2)),
                FileHash::Cancelled,
                FileHash::Cancelled,
                FileHash::Cancelled,
            ]
        );
    }

    #[test]
    fn the_strict_hasher_hashes_a_regular_file_as_the_plain_one_does() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        assert_eq!(hash_file_strict(&file).unwrap(), hash_file(&file).unwrap());
    }

    #[test]
    fn a_cancellable_hash_is_the_strict_one_until_the_cancel_comes_and_then_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", &vec![7u8; 100_000]);
        let cancel = AtomicBool::new(false);
        assert_eq!(
            hash_file_cancellable(&file, &cancel).unwrap(),
            hash_file_strict(&file).unwrap()
        );
        cancel.store(true, Ordering::SeqCst);
        let err = hash_file_cancellable(&file, &cancel).unwrap_err();
        assert_eq!(err.to_string(), "cancelled");
        assert_ne!(err.kind(), ErrorKind::Interrupted);
    }

    #[test]
    fn a_strict_open_does_not_follow_a_link_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let real = scan_file(dir.path(), "real.flac", b"abc");
        let link = ScanFile {
            path: dir.path().join("link.flac"),
            name: "link.flac".into(),
            ..real.clone()
        };
        std::os::unix::fs::symlink(&real.path, &link.path).unwrap();
        assert!(hash_file(&link).is_ok(), "the plain hasher follows it");
        let err = open_strict(&link).unwrap_err();
        assert_eq!(err.to_string(), "a link");
        assert!(hash_file_strict(&link).is_err());
    }

    #[test]
    fn a_strict_open_refuses_what_is_no_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let folder = ScanFile {
            path: dir.path().to_path_buf(),
            name: "folder".into(),
            size: 0,
            mtime_ns: Some(1),
            dev: 0,
            ino: 0,
        };
        let err = open_strict(&folder).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
    }

    #[test]
    fn a_pipe_put_in_the_place_of_the_file_is_refused_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let scanned = scan_file(dir.path(), "a.flac", b"abc");
        std::fs::remove_file(&scanned.path).unwrap();
        let pipe = std::ffi::CString::new(scanned.path.to_str().unwrap()).unwrap();
        // SAFETY: a valid NUL-terminated path
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        // (without O_NONBLOCK this open waits for a writer, for ever)
        let err = open_strict(&scanned).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
    }

    #[test]
    fn a_strict_open_refuses_another_file_in_the_same_place() {
        let dir = tempfile::tempdir().unwrap();
        let scanned = scan_file(dir.path(), "a.flac", b"abc");
        // the same bytes, put in its place while the first still exists: another inode
        let other = scan_file(dir.path(), "other.flac", b"abc");
        std::fs::rename(&other.path, &scanned.path).unwrap();
        let err = open_strict(&scanned).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert!(err.to_string().contains("another file"), "{err}");
    }

    #[test]
    fn a_strict_open_refuses_a_file_on_another_device() {
        let dir = tempfile::tempdir().unwrap();
        let scanned = scan_file(dir.path(), "a.flac", b"abc");
        let elsewhere = ScanFile {
            dev: scanned.dev + 1,
            ..scanned
        };
        let err = open_strict(&elsewhere).unwrap_err();
        assert!(err.to_string().contains("another file"), "{err}");
    }

    #[test]
    fn a_strict_open_refuses_a_file_that_changed_size_since_the_scan() {
        let dir = tempfile::tempdir().unwrap();
        let scanned = scan_file(dir.path(), "a.flac", b"abc");
        std::fs::write(&scanned.path, b"abcdef").unwrap();
        let err = open_strict(&scanned).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert!(err.to_string().contains("size"), "{err}");
        assert!(hash_file_strict(&scanned).is_err());
    }

    #[test]
    fn a_strict_open_refuses_a_file_that_was_modified_since_the_scan() {
        let dir = tempfile::tempdir().unwrap();
        let scanned = scan_file(dir.path(), "a.flac", b"abc");
        // the same size, the same inode, another time
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(&scanned.path)
            .unwrap()
            .set_modified(later)
            .unwrap();
        let err = open_strict(&scanned).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert!(err.to_string().contains("modified"), "{err}");
    }

    #[test]
    fn a_strict_open_of_the_file_as_scanned_is_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let scanned = scan_file(dir.path(), "a.flac", b"abc");
        assert!(open_strict(&scanned).is_ok());
    }
}
