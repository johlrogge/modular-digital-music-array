//! The shared cover store (ADR-042): cover images held by the hash of their bytes, as
//! `<music>/covers/<sha256 hex>.<ext>`.
//!
//! Whoever holds image bytes calls [`CoverStore::put`] in its own process (the console on an
//! upload, the library at ingest); there is no cover service and no image crosses IPC. Only the
//! library ever removes a file from the store. Nothing here reads a fact or knows what refers to
//! a cover.
//!
//! Only regular files count: a symlink in the store directory is never followed, read or moved.

use audio_hash::{content_hash, content_hash_reader};
pub use music_primitives::CoverHash;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How many leading bytes tell the kind of an image.
const SIGNATURE_BYTES: usize = 16;

/// The kinds of image a cover may be, by what their first bytes say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoverKind {
    Jpeg,
    Png,
    Gif,
    Webp,
}

impl CoverKind {
    /// Every kind, in the order a lookup tries them.
    pub const ALL: [CoverKind; 4] = [
        CoverKind::Jpeg,
        CoverKind::Png,
        CoverKind::Gif,
        CoverKind::Webp,
    ];

    /// The kind `bytes` say they are by their first bytes: only the signature is looked at, so
    /// a file that is cut short is still of its kind.
    pub fn detect(bytes: &[u8]) -> Option<Self> {
        const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF];
        const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        if bytes.starts_with(JPEG) {
            Some(CoverKind::Jpeg)
        } else if bytes.starts_with(PNG) {
            Some(CoverKind::Png)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(CoverKind::Gif)
        } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(CoverKind::Webp)
        } else {
            None
        }
    }

    /// The file extension, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            CoverKind::Jpeg => "jpg",
            CoverKind::Png => "png",
            CoverKind::Gif => "gif",
            CoverKind::Webp => "webp",
        }
    }

    /// The media type.
    pub fn media_type(self) -> &'static str {
        match self {
            CoverKind::Jpeg => "image/jpeg",
            CoverKind::Png => "image/png",
            CoverKind::Gif => "image/gif",
            CoverKind::Webp => "image/webp",
        }
    }
}

/// The most bytes a cover image may have when a person uploads it.
pub const MAX_UPLOAD_BYTES: u64 = 20 * 1024 * 1024;

/// Why an image is not taken as an upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadRefusal {
    TooLarge,
    NotAnImage,
}

/// The one rule for the covers a person uploads (the console route and the CLI): at most
/// [`MAX_UPLOAD_BYTES`], and a JPEG or a PNG by its first bytes (`head`, at least the first 16
/// of the file, or all of it when shorter). The store itself holds GIF and WebP too, for the
/// covers that come out of audio files. `len` is the whole length, and is checked first.
pub fn check_upload(len: u64, head: &[u8]) -> Result<CoverKind, UploadRefusal> {
    if len > MAX_UPLOAD_BYTES {
        return Err(UploadRefusal::TooLarge);
    }
    match CoverKind::detect(head) {
        Some(kind @ (CoverKind::Jpeg | CoverKind::Png)) => Ok(kind),
        _ => Err(UploadRefusal::NotAnImage),
    }
}

/// A cover that is held by the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCover {
    pub hash: CoverHash,
    pub kind: CoverKind,
    /// Whether this call wrote the file: false when the same image was held already.
    pub created: bool,
}

/// Why a cover was not stored.
#[derive(Debug, thiserror::Error)]
pub enum PutError {
    #[error("not a JPEG, PNG, GIF or WebP image")]
    UnknownKind,
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
}

/// What [`CoverStore::adopt_dir`] did with a directory of covers from before the store.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AdoptReport {
    /// Files moved into the store.
    pub adopted: usize,
    /// Files whose image the store held already, removed from the directory.
    pub deduplicated: usize,
    /// Files whose bytes do not hash to their name, or are of no cover kind. Left where they were.
    pub mismatched: Vec<PathBuf>,
    /// Files that could not be moved or removed, with why.
    pub failed: Vec<(PathBuf, String)>,
}

/// The covers directory of a node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverStore {
    dir: PathBuf,
}

impl CoverStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The store of a node whose music library is at `music_root` (`/music`): `covers/` under it.
    pub fn under_music(music_root: impl AsRef<Path>) -> Self {
        Self::new(music_root.as_ref().join("covers"))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// `<dir>/<hex>.<ext>`: where the image `hash` of `kind` is held.
    pub fn path(&self, hash: &CoverHash, kind: CoverKind) -> PathBuf {
        self.dir
            .join(format!("{}.{}", hash.hex(), kind.extension()))
    }

    /// Hold `bytes` under their hash, if they are a cover image. A refused image leaves nothing
    /// behind, not even the directory. The file is written whole beside its place, synced and
    /// renamed into it, and the directory is synced after the rename, so no reader sees part of
    /// an image and a power loss after `put` returns cannot lose the file a fact will name.
    ///
    /// Holding the same image again only touches the modification time of its file (the sweep's
    /// grace period counts from it). A file of the right name but another length is not that
    /// image (it is cut short) and is written again, and so is a symlink or a file that went
    /// missing meanwhile. A file that exists but cannot be touched (it is not writable) is an
    /// `Io` error: the grace period could not be renewed, and saying "held" would be a promise
    /// the sweep may break.
    pub fn put(&self, bytes: &[u8]) -> Result<StoredCover, PutError> {
        self.put_with(bytes, || {})
    }

    /// [`put`](Self::put), calling `after_touch` between the touch of a file that is held and
    /// the look at it that decides whether it still is (a seam for tests).
    fn put_with(&self, bytes: &[u8], after_touch: impl FnOnce()) -> Result<StoredCover, PutError> {
        let kind = CoverKind::detect(bytes).ok_or(PutError::UnknownKind)?;
        let hash = CoverHash::from(content_hash_reader(bytes).map_err(|source| PutError::Io {
            path: self.dir.clone(),
            source,
        })?);
        let dest = self.path(&hash, kind);
        let io = |path: &Path| {
            let path = path.to_path_buf();
            move |source| PutError::Io { path, source }
        };

        let is_held = || {
            fs::symlink_metadata(&dest)
                .is_ok_and(|meta| meta.file_type().is_file() && meta.len() == bytes.len() as u64)
        };
        if is_held() {
            match touch(&dest) {
                Ok(()) => {
                    after_touch();
                    // The file may have been moved away (a sweep) between the touch and now:
                    // only a file that is still there, whole, is held.
                    if is_held() {
                        return Ok(StoredCover {
                            hash,
                            kind,
                            created: false,
                        });
                    }
                }
                // Moved away between the check and the touch: write it.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(io(&dest)(e)),
            }
        }
        fs::create_dir_all(&self.dir).map_err(io(&self.dir))?;
        // Written whole beside its place, synced, renamed (replacing a symlink, never following
        // it) and the directory synced, a failure of which is an error: a fact may name this
        // file next. A cover is for every service to read, hence 0644.
        private_file::write_file_atomic(&dest, bytes, 0o644).map_err(io(&dest))?;
        Ok(StoredCover {
            hash,
            kind,
            created: true,
        })
    }

    /// The held image `hash` names, and where: the regular file under its name, of whichever kind.
    pub fn find(&self, hash: &CoverHash) -> Option<(CoverKind, PathBuf)> {
        CoverKind::ALL.into_iter().find_map(|kind| {
            let path = self.path(hash, kind);
            is_regular_file(&path).then_some((kind, path))
        })
    }

    /// The held image `hash` names, opened for reading: what a server reads from. The file is
    /// opened without following a symlink and checked to be a regular file on the opened handle,
    /// so nothing swapped in between a lookup and the read can make it serve another file (as
    /// [`find`](Self::find) followed by opening the path could). The open does not block, so a
    /// FIFO put in a cover's place is refused rather than waited on.
    pub fn open(&self, hash: &CoverHash) -> Option<(CoverKind, File)> {
        CoverKind::ALL.into_iter().find_map(|kind| {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(self.path(hash, kind))
                .ok()?;
            file.metadata().ok()?.is_file().then_some((kind, file))
        })
    }

    /// Move the covers of a directory from before the store into it (the library calls this at
    /// start, for `recordings/covers`). A file is moved when its bytes hash to its name; when the
    /// store holds the image already the file is removed instead, and when the store's file of
    /// that name is corrupt (its bytes do not hash to its name) the verified file replaces it. A
    /// file that does not hash to its name stays and is reported. Symlinks, subdirectories and
    /// hidden files (a temporary file's debris) are ignored. The directory must be on the
    /// store's filesystem, and is removed when nothing is left in it. Running it again finds
    /// nothing to do.
    pub fn adopt_dir(&self, legacy_dir: &Path) -> AdoptReport {
        let mut report = AdoptReport::default();
        let entries = match fs::read_dir(legacy_dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return report,
            Err(e) => {
                report
                    .failed
                    .push((legacy_dir.to_path_buf(), e.to_string()));
                return report;
            }
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            let hidden = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_none_or(|name| name.starts_with('.'));
            if hidden || !is_regular_file(&path) {
                continue;
            }
            self.adopt_file(&path, &mut report);
        }
        // Only an empty directory goes: a file that stayed keeps it.
        let _ = fs::remove_dir(legacy_dir);
        report
    }

    fn adopt_file(&self, path: &Path, report: &mut AdoptReport) {
        let Some(stem) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.split('.').next())
        else {
            report.mismatched.push(path.to_path_buf());
            return;
        };
        let checked = (|| -> io::Result<Option<(CoverHash, CoverKind)>> {
            let mut head = Vec::with_capacity(SIGNATURE_BYTES);
            File::open(path)?
                .take(SIGNATURE_BYTES as u64)
                .read_to_end(&mut head)?;
            let Some(kind) = CoverKind::detect(&head) else {
                return Ok(None);
            };
            let hash = CoverHash::from(content_hash(path)?);
            Ok((hash.hex() == stem).then_some((hash, kind)))
        })();
        let (hash, kind) = match checked {
            Ok(Some(found)) => found,
            Ok(None) => {
                report.mismatched.push(path.to_path_buf());
                return;
            }
            Err(e) => {
                report.failed.push((path.to_path_buf(), e.to_string()));
                return;
            }
        };

        let dest = self.path(&hash, kind);
        if is_regular_file(&dest) {
            match content_hash(&dest).map(CoverHash::from) {
                // The same bytes under the same name: the store has it already.
                Ok(held) if held == hash => {
                    match fs::remove_file(path) {
                        Ok(()) => report.deduplicated += 1,
                        Err(e) => report.failed.push((path.to_path_buf(), e.to_string())),
                    }
                    return;
                }
                // The store's file is corrupt and the legacy file is verified: it replaces it.
                Ok(_) => {}
                Err(e) => {
                    report.failed.push((dest, e.to_string()));
                    return;
                }
            }
        }
        let moved = fs::create_dir_all(&self.dir).and_then(|()| fs::rename(path, &dest));
        match moved {
            Ok(()) => report.adopted += 1,
            Err(e) => report.failed.push((path.to_path_buf(), e.to_string())),
        }
    }
}

/// Whether `path` is itself a regular file: a symlink is not, whatever it points at.
fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

fn touch(path: &Path) -> io::Result<()> {
    OpenOptions::new()
        .write(true)
        .open(path)?
        .set_modified(SystemTime::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, UNIX_EPOCH};

    fn jpeg(extra: usize) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
        bytes.extend(std::iter::repeat_n(7, extra));
        bytes
    }

    fn png() -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        bytes.extend_from_slice(b"rest of the image");
        bytes
    }

    fn gif() -> Vec<u8> {
        b"GIF89a and the rest".to_vec()
    }

    fn webp() -> Vec<u8> {
        b"RIFF\x10\0\0\0WEBPVP8 data".to_vec()
    }

    fn hash_of(bytes: &[u8]) -> CoverHash {
        CoverHash::from(audio_hash::content_hash_reader(bytes).unwrap())
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn mtime(path: &Path) -> SystemTime {
        fs::metadata(path).unwrap().modified().unwrap()
    }

    fn long_ago() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_000_000)
    }

    fn set_mtime(path: &Path, time: SystemTime) {
        OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    #[test]
    fn the_store_of_a_node_is_covers_under_the_music_root() {
        assert_eq!(
            CoverStore::under_music("/music").dir(),
            Path::new("/music/covers")
        );
    }

    #[test]
    fn the_kind_is_told_by_the_first_bytes() {
        for (bytes, kind) in [
            (jpeg(0), CoverKind::Jpeg),
            (png(), CoverKind::Png),
            (gif(), CoverKind::Gif),
            (b"GIF87a".to_vec(), CoverKind::Gif),
            (webp(), CoverKind::Webp),
        ] {
            assert_eq!(CoverKind::detect(&bytes), Some(kind));
        }
        for other in [
            &b""[..],
            b"<svg></svg>",
            &[0xFF, 0xD8],
            b"GIF88a",
            b"RIFF\0\0\0\0WAVEfmt ",
            b"RIFF....WEB",
        ] {
            assert_eq!(CoverKind::detect(other), None, "{other:?}");
        }
        assert_eq!(CoverKind::Webp.extension(), "webp");
        assert_eq!(CoverKind::Png.media_type(), "image/png");
    }

    #[test]
    fn an_upload_is_a_jpeg_or_png_of_at_most_20_mb() {
        let at_cap = MAX_UPLOAD_BYTES;
        assert_eq!(check_upload(at_cap, &jpeg(0)), Ok(CoverKind::Jpeg));
        assert_eq!(check_upload(10, &png()), Ok(CoverKind::Png));
        assert_eq!(
            check_upload(at_cap + 1, &jpeg(0)),
            Err(UploadRefusal::TooLarge)
        );
        // Too large is said before not an image.
        assert_eq!(
            check_upload(at_cap + 1, b"<svg>"),
            Err(UploadRefusal::TooLarge)
        );
        // The store holds a GIF or a WebP, but a person may not upload one.
        for head in [
            gif(),
            webp(),
            b"<svg></svg>".to_vec(),
            vec![],
            vec![0xFF, 0xD8],
        ] {
            assert_eq!(
                check_upload(10, &head),
                Err(UploadRefusal::NotAnImage),
                "{head:?}"
            );
        }
    }

    #[test]
    fn put_holds_the_image_under_its_hash_readable_by_others() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let image = jpeg(100);
        let stored = store.put(&image).unwrap();
        assert_eq!(stored.hash, hash_of(&image));
        assert_eq!(stored.kind, CoverKind::Jpeg);
        assert!(stored.created);
        let path = store.path(&stored.hash, CoverKind::Jpeg);
        assert_eq!(fs::read(&path).unwrap(), image);
        assert_eq!(
            path.file_name().unwrap().to_str().unwrap(),
            format!("{}.jpg", stored.hash.hex())
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );
        // No temporary file is left.
        assert_eq!(names(store.dir()).len(), 1);
    }

    #[test]
    fn put_is_idempotent_and_the_second_put_touches_the_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let image = png();
        let first = store.put(&image).unwrap();
        assert!(first.created);
        let path = store.path(&first.hash, CoverKind::Png);
        set_mtime(&path, long_ago());

        let second = store.put(&image).unwrap();
        assert_eq!(second.hash, first.hash);
        assert!(!second.created);
        assert!(mtime(&path) > long_ago());
        assert_eq!(fs::read(&path).unwrap(), image);
        assert_eq!(names(store.dir()).len(), 1, "one file for the same bytes");
    }

    /// What is done to a held file between the put's touch and its second look at it.
    /// The last element is the music directory: keep it alive while the store is used.
    fn put_after_touch_does(
        change: impl FnOnce(&Path),
    ) -> (CoverStore, Vec<u8>, StoredCover, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let image = png();
        let first = store.put(&image).unwrap();
        let path = store.path(&first.hash, CoverKind::Png);
        let again = store.put_with(&image, || change(&path)).unwrap();
        (store, image, again, dir)
    }

    #[test]
    fn a_held_file_moved_away_after_the_touch_is_written_again() {
        let (store, image, again, _dir) =
            put_after_touch_does(|path| fs::remove_file(path).unwrap());
        assert!(again.created, "the touch was of a file that is gone now");
        assert_eq!(
            fs::read(store.path(&again.hash, CoverKind::Png)).unwrap(),
            image
        );
    }

    #[test]
    fn a_held_file_cut_short_or_swapped_for_a_link_after_the_touch_is_written_again() {
        for swap in [
            (|path: &Path| fs::write(path, b"cut").unwrap()) as fn(&Path),
            |path: &Path| {
                fs::remove_file(path).unwrap();
                std::os::unix::fs::symlink("/nonexistent", path).unwrap();
            },
        ] {
            let (store, image, again, _dir) = put_after_touch_does(swap);
            assert!(again.created);
            let place = store.path(&again.hash, CoverKind::Png);
            assert!(fs::symlink_metadata(&place).unwrap().file_type().is_file());
            assert_eq!(fs::read(&place).unwrap(), image);
        }
    }

    #[test]
    fn a_held_file_that_stays_is_only_touched() {
        let (_store, _image, again, _dir) = put_after_touch_does(|_| {});
        assert!(!again.created);
    }

    #[test]
    fn put_replaces_a_symlink_at_its_place_with_a_real_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let image = png();
        let hash = hash_of(&image);
        let elsewhere = dir.path().join("elsewhere.png");
        fs::write(&elsewhere, &image).unwrap();
        fs::create_dir_all(store.dir()).unwrap();
        let place = store.path(&hash, CoverKind::Png);
        std::os::unix::fs::symlink(&elsewhere, &place).unwrap();

        assert!(store.put(&image).unwrap().created);
        assert!(fs::symlink_metadata(&place).unwrap().file_type().is_file());
        assert_eq!(fs::read(&place).unwrap(), image);
        assert!(
            elsewhere.is_file(),
            "what the link pointed at is not touched"
        );
    }

    #[test]
    fn put_writes_again_over_a_file_of_the_wrong_length() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let image = jpeg(50);
        let hash = hash_of(&image);
        fs::create_dir_all(store.dir()).unwrap();
        let place = store.path(&hash, CoverKind::Jpeg);
        fs::write(&place, &image[..10]).unwrap();

        let stored = store.put(&image).unwrap();
        assert!(stored.created);
        assert_eq!(fs::read(&place).unwrap(), image);
        assert_eq!(names(store.dir()).len(), 1);
    }

    #[test]
    fn put_of_a_file_that_cannot_be_touched_is_an_io_error_naming_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let image = png();
        let stored = store.put(&image).unwrap();
        let place = store.path(&stored.hash, CoverKind::Png);
        fs::set_permissions(&place, fs::Permissions::from_mode(0o444)).unwrap();

        let Err(PutError::Io { path, source }) = store.put(&image) else {
            panic!("expected an Io error");
        };
        assert_eq!(path, place);
        assert_eq!(source.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn find_works_across_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        for (image, kind) in [
            (jpeg(1), CoverKind::Jpeg),
            (png(), CoverKind::Png),
            (gif(), CoverKind::Gif),
            (webp(), CoverKind::Webp),
        ] {
            let hash = hash_of(&image);
            assert_eq!(store.find(&hash), None);
            store.put(&image).unwrap();
            assert_eq!(store.find(&hash), Some((kind, store.path(&hash, kind))));
        }
    }

    #[test]
    fn find_does_not_follow_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let image = png();
        let hash = hash_of(&image);
        let elsewhere = dir.path().join("elsewhere.png");
        fs::write(&elsewhere, &image).unwrap();
        fs::create_dir_all(store.dir()).unwrap();
        std::os::unix::fs::symlink(&elsewhere, store.path(&hash, CoverKind::Png)).unwrap();
        assert_eq!(store.find(&hash), None);
    }

    #[test]
    fn open_reads_the_held_image_of_any_kind() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        assert!(store.open(&hash_of(&png())).is_none());
        for (image, kind) in [(jpeg(1), CoverKind::Jpeg), (webp(), CoverKind::Webp)] {
            store.put(&image).unwrap();
            let (found, mut file) = store.open(&hash_of(&image)).unwrap();
            let mut read = Vec::new();
            file.read_to_end(&mut read).unwrap();
            assert_eq!((found, read), (kind, image));
        }
    }

    #[test]
    fn open_does_not_follow_a_symlink_or_open_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let image = png();
        let hash = hash_of(&image);
        let elsewhere = dir.path().join("elsewhere.png");
        fs::write(&elsewhere, &image).unwrap();
        fs::create_dir_all(store.dir()).unwrap();
        std::os::unix::fs::symlink(&elsewhere, store.path(&hash, CoverKind::Png)).unwrap();
        assert!(store.open(&hash).is_none());

        let other = gif();
        fs::create_dir(store.path(&hash_of(&other), CoverKind::Gif)).unwrap();
        assert!(store.open(&hash_of(&other)).is_none());
    }

    #[test]
    fn open_refuses_a_fifo_instead_of_waiting_on_it() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let hash = hash_of(&png());
        fs::create_dir_all(store.dir()).unwrap();
        let place = store.path(&hash, CoverKind::Png);
        let c_path = std::ffi::CString::new(place.as_os_str().as_bytes()).unwrap();
        // SAFETY: `c_path` is a valid NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o644) }, 0);
        assert!(store.open(&hash).is_none());
    }

    #[test]
    fn an_unknown_kind_is_refused_leaving_no_file_and_no_directory() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        for bytes in [&b"<svg></svg>"[..], b"", &[0xFF, 0xD8], b"RIFF\0\0\0\0WAVE"] {
            assert!(
                matches!(store.put(bytes), Err(PutError::UnknownKind)),
                "{bytes:?}"
            );
        }
        assert_eq!(names(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn a_directory_that_cannot_be_made_is_an_error_naming_it() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("blocked");
        fs::write(&blocked, b"not a directory").unwrap();
        let store = CoverStore::new(&blocked);
        let Err(PutError::Io { path, .. }) = store.put(&png()) else {
            panic!("expected an Io error");
        };
        assert_eq!(path, blocked);
    }

    #[test]
    fn adopt_moves_a_matching_file_into_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let legacy = dir.path().join("recordings").join("covers");
        fs::create_dir_all(&legacy).unwrap();
        let image = jpeg(30);
        let hash = hash_of(&image);
        fs::write(legacy.join(format!("{}.jpg", hash.hex())), &image).unwrap();

        let report = store.adopt_dir(&legacy);
        assert_eq!(
            report,
            AdoptReport {
                adopted: 1,
                ..AdoptReport::default()
            }
        );
        assert!(!legacy.exists(), "an emptied directory is removed");
        assert_eq!(fs::read(store.find(&hash).unwrap().1).unwrap(), image);
    }

    #[test]
    fn adopt_replaces_a_corrupt_file_of_the_store_with_the_verified_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let legacy = dir.path().join("old");
        fs::create_dir_all(&legacy).unwrap();
        let image = png();
        let hash = hash_of(&image);
        fs::write(legacy.join(format!("{}.png", hash.hex())), &image).unwrap();
        fs::create_dir_all(store.dir()).unwrap();
        let place = store.path(&hash, CoverKind::Png);
        fs::write(&place, b"\x89PNG\r\n\x1a\n cut sho").unwrap();

        let report = store.adopt_dir(&legacy);
        assert_eq!(
            report,
            AdoptReport {
                adopted: 1,
                ..AdoptReport::default()
            }
        );
        assert_eq!(fs::read(&place).unwrap(), image);
        assert!(!legacy.exists());
    }

    #[test]
    fn adopt_ignores_hidden_files_and_keeps_the_directory_they_are_in() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let legacy = dir.path().join("old");
        fs::create_dir_all(&legacy).unwrap();
        let debris = legacy.join(".tmpAbC123");
        fs::write(&debris, b"half an image").unwrap();

        assert_eq!(store.adopt_dir(&legacy), AdoptReport::default());
        assert!(debris.is_file());
    }

    #[test]
    fn adopt_deduplicates_against_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let legacy = dir.path().join("old");
        fs::create_dir_all(&legacy).unwrap();
        let image = png();
        let stored = store.put(&image).unwrap();
        fs::write(legacy.join(format!("{}.png", stored.hash.hex())), &image).unwrap();

        let report = store.adopt_dir(&legacy);
        assert_eq!(
            report,
            AdoptReport {
                deduplicated: 1,
                ..AdoptReport::default()
            }
        );
        assert!(!legacy.exists());
        assert_eq!(names(store.dir()).len(), 1);
    }

    #[test]
    fn adopt_leaves_and_reports_a_file_that_does_not_hash_to_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let legacy = dir.path().join("old");
        fs::create_dir_all(&legacy).unwrap();
        let wrong = legacy.join(format!("{}.jpg", "ab".repeat(32)));
        fs::write(&wrong, jpeg(5)).unwrap();
        let not_an_image = legacy.join("notes.txt");
        fs::write(&not_an_image, b"hello").unwrap();

        let report = store.adopt_dir(&legacy);
        assert_eq!(report.adopted, 0);
        assert_eq!(report.deduplicated, 0);
        assert_eq!(report.mismatched, vec![wrong.clone(), not_an_image.clone()]);
        assert!(wrong.is_file() && not_an_image.is_file());
        assert!(!store.dir().exists(), "nothing was adopted");
    }

    #[test]
    fn adopt_ignores_symlinks_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let legacy = dir.path().join("old");
        fs::create_dir_all(legacy.join("sub")).unwrap();
        let image = png();
        let target = dir.path().join("target.png");
        fs::write(&target, &image).unwrap();
        let link = legacy.join(format!("{}.png", hash_of(&image).hex()));
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert_eq!(store.adopt_dir(&legacy), AdoptReport::default());
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(target.is_file());
        assert!(!store.dir().exists());
    }

    #[test]
    fn adopt_a_second_time_is_a_no_op_and_a_missing_directory_is_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let legacy = dir.path().join("old");
        fs::create_dir_all(&legacy).unwrap();
        let image = gif();
        let hash = hash_of(&image);
        fs::write(legacy.join(format!("{}.gif", hash.hex())), &image).unwrap();

        assert_eq!(store.adopt_dir(&legacy).adopted, 1);
        let path = store.find(&hash).unwrap().1;
        set_mtime(&path, long_ago());
        assert_eq!(store.adopt_dir(&legacy), AdoptReport::default());
        assert_eq!(mtime(&path), long_ago());
        assert_eq!(
            store.adopt_dir(&dir.path().join("never-made")),
            AdoptReport::default()
        );
    }
}
