//! The spectrum store (ADR-054 §2): the fine spectrum of a track held by the hash of its audio,
//! as `<music>/spectra/v1/<audiohash hex>.mdsp`. Modelled on the cover store (ADR-042).
//!
//! Whoever computes a spectrum calls [`SpectrumStore::put`] in its own process; readers open or
//! check files in theirs. Nothing here decodes audio, reads a fact or knows what refers to a
//! spectrum.
//!
//! A file is only ever there whole (written beside its place, synced and renamed), and only a
//! file that is exactly a version-1 `.mdsp` counts: a file that is cut short, is garbage, is of
//! another version or is not a regular file is [`Lookup::Absent`], never an error and never
//! served. Only a failure of the disk itself is a [`StoreError`]. A symlink is never followed.

use music_primitives::AudioHash;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use waveform::spectrum::{DecodeError, EncodeError, Spectrum, SpectrumInfo, HEADER_BYTES, VERSION};

/// The extension of a spectrum file, without the dot.
const EXTENSION: &str = "mdsp";

/// Why a spectrum is not there to be used.
#[derive(Debug, PartialEq, Eq)]
pub enum Absence {
    /// Nothing is stored under the hash.
    Missing,
    /// Something is, but it is not a regular file (a symlink or a directory).
    NotAFile,
    /// A file is there but is not exactly a version-1 spectrum file.
    Invalid(DecodeError),
}

/// What a lookup found.
#[derive(Debug, PartialEq, Eq)]
pub enum Lookup<T> {
    Found(T),
    Absent(Absence),
}

impl<T> Lookup<T> {
    /// The found value, `None` when absent.
    pub fn found(self) -> Option<T> {
        match self {
            Lookup::Found(value) => Some(value),
            Lookup::Absent(_) => None,
        }
    }
}

/// Why the disk could not be used (not why a spectrum is absent: see [`Absence`]).
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error(transparent)]
    Encode(#[from] EncodeError),
}

/// Which file a check looked at: equal stamps mean the same file, unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    dev: u64,
    ino: u64,
    len: u64,
    modified: Option<SystemTime>,
}

/// An opened file, the bytes of its header read, what they say and which file it is.
type Inspected = (File, Vec<u8>, SpectrumInfo, FileStamp);

/// A spectrum file in the store, as the directory lists it (its content is not checked: see
/// [`SpectrumStore::check`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSpectrum {
    pub hash: AudioHash,
    /// When it was last written (`None` when the disk does not say): a sweep gives a young
    /// file a grace period.
    pub modified: Option<SystemTime>,
}

/// A temporary file of a write: one that is not finished, or that did not finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TempFile {
    pub path: PathBuf,
    /// When it was last written: a writer that is still working has a recent one, so whoever
    /// sweeps decides from this whether the file is stale.
    pub modified: Option<SystemTime>,
}

/// What is in the store's directory.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Listing {
    /// The spectrum files, in order of hash.
    pub spectra: Vec<StoredSpectrum>,
    /// The temporary files, in order of path.
    pub temp_files: Vec<TempFile>,
}

/// The spectra directory of a node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpectrumStore {
    dir: PathBuf,
}

impl SpectrumStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The store of a node whose music library is at `music_root` (`/music`):
    /// `spectra/v1/` under it.
    pub fn under_music(music_root: impl AsRef<Path>) -> Self {
        Self::new(
            music_root
                .as_ref()
                .join("spectra")
                .join(format!("v{VERSION}")),
        )
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// `<dir>/<hex>.mdsp`: where the spectrum of the audio `hash` names is held.
    pub fn path(&self, hash: &AudioHash) -> PathBuf {
        self.dir.join(format!("{}.{EXTENSION}", hash.hex()))
    }

    /// Hold `spectrum` under `hash`, replacing what is there. The file is written whole beside
    /// its place, synced and renamed into it (a symlink at its place is replaced, never
    /// followed) and the directory is synced after the rename, so no reader sees part of a
    /// spectrum and a power loss after `put` returns cannot lose it. A file is for every
    /// service to read, hence 0644.
    pub fn put(&self, hash: &AudioHash, spectrum: &Spectrum) -> Result<(), StoreError> {
        let bytes = spectrum.encode()?;
        let path = self.path(hash);
        fs::create_dir_all(&self.dir).map_err(io_error(&self.dir))?;
        private_file::write_file_atomic(&path, &bytes, 0o644).map_err(io_error(&path))
    }

    /// The spectrum held under `hash`, read whole and validated. Only a file that is exactly a
    /// version-1 file of the length its header says is returned; the entries of anything else
    /// are not read.
    pub fn open(&self, hash: &AudioHash) -> Result<Lookup<Spectrum>, StoreError> {
        let (mut file, mut bytes, _info, _stamp) = match self.inspect(hash)? {
            Lookup::Found(found) => found,
            Lookup::Absent(absence) => return Ok(Lookup::Absent(absence)),
        };
        file.read_to_end(&mut bytes)
            .map_err(io_error(&self.path(hash)))?;
        // The file may have changed since its header was checked: decode checks it all again.
        Ok(match Spectrum::decode_owned(bytes) {
            Ok(spectrum) => Lookup::Found(spectrum),
            Err(why) => Lookup::Absent(Absence::Invalid(why)),
        })
    }

    /// Whether a valid spectrum is held under `hash`, from its header and its length alone: the
    /// entries are not read.
    pub fn check(&self, hash: &AudioHash) -> Result<Lookup<SpectrumInfo>, StoreError> {
        Ok(match self.check_stamped(hash)? {
            Lookup::Found((info, _)) => Lookup::Found(info),
            Lookup::Absent(absence) => Lookup::Absent(absence),
        })
    }

    /// [`check`](Self::check), with the [`FileStamp`] of the file that was checked: whoever
    /// keeps something decoded from the file compares stamps to know it is still that file.
    /// Files are replaced by rename, so a replacement has another inode even when it has the
    /// same length.
    pub fn check_stamped(
        &self,
        hash: &AudioHash,
    ) -> Result<Lookup<(SpectrumInfo, FileStamp)>, StoreError> {
        Ok(match self.inspect(hash)? {
            Lookup::Found((_, _, info, stamp)) => Lookup::Found((info, stamp)),
            Lookup::Absent(absence) => Lookup::Absent(absence),
        })
    }

    /// Take the spectrum under `hash` out of the store: whether there was one. Only a regular
    /// file is removed; a symlink or a directory at its place is left alone (`false`).
    pub fn remove(&self, hash: &AudioHash) -> Result<bool, StoreError> {
        remove_regular(&self.path(hash))
    }

    /// Remove a temporary file that [`list`](Self::list) gave: whether it was removed. Only a
    /// regular file directly in the store whose name is that of a temporary file of a write
    /// is removed, so nothing else can be removed by passing a path.
    pub fn remove_temp(&self, temp: &TempFile) -> Result<bool, StoreError> {
        let is_ours = temp.path.parent() == Some(self.dir.as_path())
            && temp
                .path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(private_file::temp_target)
                .is_some();
        if is_ours {
            remove_regular(&temp.path)
        } else {
            Ok(false)
        }
    }

    /// The spectrum files and the temporary files, each in order. A store that was never made
    /// is empty. Only regular files count.
    pub fn list(&self) -> Result<Listing, StoreError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Listing::default()),
            Err(e) => return Err(io_error(&self.dir)(e)),
        };
        let mut listing = Listing::default();
        for entry in entries {
            let entry = entry.map_err(io_error(&self.dir))?;
            // The file type of the entry itself: a symlink is not a file.
            let is_file = entry.file_type().is_ok_and(|kind| kind.is_file());
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|_| is_file) else {
                continue;
            };
            // The entry's own metadata: a symlink is not followed.
            let modified = entry.metadata().and_then(|meta| meta.modified()).ok();
            if private_file::temp_target(name).is_some() {
                listing.temp_files.push(TempFile {
                    path: entry.path(),
                    modified,
                });
            } else if let Some(hash) = name
                .strip_suffix(&format!(".{EXTENSION}"))
                .and_then(|hex| AudioHash::from_hex(hex).ok())
            {
                listing.spectra.push(StoredSpectrum { hash, modified });
            }
        }
        listing
            .spectra
            .sort_by(|a, b| a.hash.hex().cmp(b.hash.hex()));
        listing.temp_files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(listing)
    }

    /// The file under `hash`, opened without following a symlink and checked to be a regular
    /// file on the opened handle (so nothing swapped in between can make it serve another
    /// file), with the bytes of its header read and what they say checked against its length.
    /// The open does not block, so a FIFO at the place is refused rather than waited on.
    fn inspect(&self, hash: &AudioHash) -> Result<Lookup<Inspected>, StoreError> {
        let path = self.path(hash);
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Lookup::Absent(Absence::Missing))
            }
            // O_NOFOLLOW on a symlink.
            Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
                return Ok(Lookup::Absent(Absence::NotAFile))
            }
            Err(e) => return Err(io_error(&path)(e)),
        };
        let meta = file.metadata().map_err(io_error(&path))?;
        if !meta.is_file() {
            return Ok(Lookup::Absent(Absence::NotAFile));
        }
        let mut head = Vec::with_capacity(HEADER_BYTES);
        (&file)
            .take(HEADER_BYTES as u64)
            .read_to_end(&mut head)
            .map_err(io_error(&path))?;
        let stamp = FileStamp {
            dev: meta.dev(),
            ino: meta.ino(),
            len: meta.len(),
            modified: meta.modified().ok(),
        };
        Ok(match SpectrumInfo::from_file_head(&head, meta.len()) {
            Ok(info) => Lookup::Found((file, head, info, stamp)),
            Err(why) => Lookup::Absent(Absence::Invalid(why)),
        })
    }
}

/// Remove the file at `path` if it is itself a regular file: whether it was removed.
fn remove_regular(path: &Path) -> Result<bool, StoreError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => match fs::remove_file(path) {
            Ok(()) => Ok(true),
            // Gone since the look: someone else removed it.
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(io_error(path)(e)),
        },
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_error(path)(e)),
    }
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> StoreError {
    let path = path.to_path_buf();
    move |source| StoreError::Io { path, source }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use waveform::spectrum::{spectrum, HEADER_BYTES};
    use waveform::{Channels, SampleRate};

    fn hash(byte: u8) -> AudioHash {
        AudioHash::from_sha256_v1([byte; 32])
    }

    /// A real spectrum of a short tone: 0.2 s at 44.1 kHz makes 30 entries.
    fn tone() -> Spectrum {
        let samples: Vec<f32> = (0..8_820).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        spectrum(
            &samples,
            Channels::new(1).unwrap(),
            SampleRate::new(44_100).unwrap(),
        )
    }

    fn store() -> (SpectrumStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (SpectrumStore::under_music(dir.path()), dir)
    }

    #[test]
    fn found_gives_the_value_of_a_hit_and_nothing_for_an_absence() {
        let (store, _dir) = store();
        let h = hash(4);
        assert_eq!(store.open(&h).unwrap().found(), None);
        store.put(&h, &tone()).unwrap();
        assert_eq!(store.open(&h).unwrap().found(), Some(tone()));
        assert_eq!(
            store.check(&h).unwrap().found().map(|i| i.entries),
            Some(30)
        );
        assert_eq!(Lookup::<u8>::Absent(Absence::NotAFile).found(), None);
    }

    #[test]
    fn a_stamp_is_the_same_until_the_file_is_replaced_even_by_one_of_the_same_length() {
        let (store, _dir) = store();
        let h = hash(5);
        let tone_of = |amplitude: f32| {
            let samples: Vec<f32> = (0..8_820)
                .map(|i| (i as f32 * 0.05).sin() * amplitude)
                .collect();
            spectrum(
                &samples,
                Channels::new(1).unwrap(),
                SampleRate::new(44_100).unwrap(),
            )
        };
        let (quiet, loud) = (tone_of(0.1), tone_of(0.9));
        assert_eq!(quiet.len(), loud.len());
        assert_ne!(quiet, loud);

        let stamp = |store: &SpectrumStore| match store.check_stamped(&h).unwrap() {
            Lookup::Found((_, stamp)) => stamp,
            Lookup::Absent(absence) => panic!("{absence:?}"),
        };
        store.put(&h, &quiet).unwrap();
        let first = stamp(&store);
        assert_eq!(stamp(&store), first, "unchanged");
        store.put(&h, &loud).unwrap();
        assert_ne!(
            stamp(&store),
            first,
            "replaced by a file of the same length"
        );
    }

    #[test]
    fn the_store_of_a_node_is_spectra_v1_under_the_music_root() {
        assert_eq!(
            SpectrumStore::under_music("/music").dir(),
            Path::new("/music/spectra/v1")
        );
    }

    #[test]
    fn a_path_is_the_hex_of_the_audio_hash_with_the_mdsp_extension() {
        let store = SpectrumStore::new("/s");
        let h = hash(0xab);
        assert_eq!(
            store.path(&h),
            PathBuf::from(format!("/s/{}.mdsp", "ab".repeat(32)))
        );
    }

    #[test]
    fn what_is_put_opens_as_written_and_checks_as_present() {
        let (store, _dir) = store();
        let h = hash(1);
        let spectrum = tone();
        assert_eq!(spectrum.len(), 30);
        store.put(&h, &spectrum).unwrap();

        assert_eq!(store.open(&h).unwrap(), Lookup::Found(spectrum.clone()));
        assert_eq!(
            store.check(&h).unwrap(),
            Lookup::Found(SpectrumInfo {
                rate: spectrum.sample_rate(),
                frames: spectrum.frames(),
                entries: 30
            })
        );
        let file = store.path(&h);
        assert_eq!(fs::read(&file).unwrap(), spectrum.encode().unwrap());
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[test]
    fn put_replaces_and_leaves_no_temporary_file() {
        let (store, _dir) = store();
        let h = hash(2);
        store.put(&h, &tone()).unwrap();
        let empty = spectrum(
            &[],
            Channels::new(1).unwrap(),
            SampleRate::new(44_100).unwrap(),
        );
        store.put(&h, &empty).unwrap();
        assert_eq!(store.open(&h).unwrap(), Lookup::Found(empty));
        assert_eq!(store.list().unwrap().temp_files, vec![]);
    }

    #[test]
    fn nothing_stored_is_missing_and_so_is_a_store_that_was_never_made() {
        let (store, dir) = store();
        assert_eq!(
            store.open(&hash(3)).unwrap(),
            Lookup::Absent(Absence::Missing)
        );
        assert_eq!(
            store.check(&hash(3)).unwrap(),
            Lookup::Absent(Absence::Missing)
        );
        assert!(
            !dir.path().join("spectra").exists(),
            "reading makes nothing"
        );
    }

    fn put_bytes(store: &SpectrumStore, h: &AudioHash, bytes: &[u8]) {
        fs::create_dir_all(store.dir()).unwrap();
        fs::write(store.path(h), bytes).unwrap();
    }

    #[test]
    fn a_truncated_or_garbage_or_longer_file_is_absent_not_an_error() {
        let (store, _dir) = store();
        let whole = tone().encode().unwrap();
        let mut longer = whole.clone();
        longer.push(0);
        let mut other_version = whole.clone();
        other_version[4] = 2;
        let cases: Vec<(Vec<u8>, DecodeError)> = vec![
            (vec![], DecodeError::Truncated { len: 0 }),
            (whole[..10].to_vec(), DecodeError::Truncated { len: 10 }),
            (
                whole[..whole.len() - 1].to_vec(),
                DecodeError::LengthMismatch {
                    expected: whole.len() as u64,
                    actual: whole.len() as u64 - 1,
                },
            ),
            (
                longer,
                DecodeError::LengthMismatch {
                    expected: whole.len() as u64,
                    actual: whole.len() as u64 + 1,
                },
            ),
            (
                b"this is not a spectrum file at all, not even close".to_vec(),
                DecodeError::BadMagic,
            ),
            (other_version, DecodeError::UnsupportedVersion(2)),
        ];
        for (n, (bytes, why)) in cases.into_iter().enumerate() {
            let h = hash(10 + n as u8);
            put_bytes(&store, &h, &bytes);
            assert_eq!(
                store.open(&h).unwrap(),
                Lookup::Absent(Absence::Invalid(why)),
                "case {n}"
            );
            assert!(
                matches!(
                    store.check(&h).unwrap(),
                    Lookup::Absent(Absence::Invalid(_))
                ),
                "case {n}"
            );
        }
    }

    #[test]
    fn a_header_that_is_right_over_a_body_of_the_wrong_length_is_absent() {
        let (store, _dir) = store();
        let h = hash(20);
        let whole = tone().encode().unwrap();
        put_bytes(&store, &h, &whole[..HEADER_BYTES + 5]);
        assert!(matches!(
            store.check(&h).unwrap(),
            Lookup::Absent(Absence::Invalid(DecodeError::LengthMismatch { .. }))
        ));
    }

    #[test]
    fn a_symlink_or_a_directory_is_not_a_file_and_is_not_followed() {
        let (store, dir) = store();
        let whole = tone().encode().unwrap();
        let elsewhere = dir.path().join("elsewhere.mdsp");
        fs::write(&elsewhere, &whole).unwrap();
        fs::create_dir_all(store.dir()).unwrap();

        let linked = hash(30);
        std::os::unix::fs::symlink(&elsewhere, store.path(&linked)).unwrap();
        let directory = hash(31);
        fs::create_dir(store.path(&directory)).unwrap();

        for h in [&linked, &directory] {
            assert_eq!(
                store.open(h).unwrap(),
                Lookup::Absent(Absence::NotAFile),
                "{h}"
            );
            assert_eq!(
                store.check(h).unwrap(),
                Lookup::Absent(Absence::NotAFile),
                "{h}"
            );
        }
    }

    #[test]
    fn put_replaces_a_symlink_with_a_real_file_leaving_its_target() {
        let (store, dir) = store();
        let elsewhere = dir.path().join("elsewhere.mdsp");
        fs::write(&elsewhere, b"untouched").unwrap();
        fs::create_dir_all(store.dir()).unwrap();
        let h = hash(32);
        std::os::unix::fs::symlink(&elsewhere, store.path(&h)).unwrap();

        store.put(&h, &tone()).unwrap();
        assert!(matches!(store.open(&h).unwrap(), Lookup::Found(_)));
        assert_eq!(fs::read(&elsewhere).unwrap(), b"untouched");
    }

    #[test]
    fn a_file_that_cannot_be_read_is_an_io_error_naming_it() {
        let (store, _dir) = store();
        let h = hash(40);
        store.put(&h, &tone()).unwrap();
        let file = store.path(&h);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();

        for result in [store.open(&h).map(|_| ()), store.check(&h).map(|_| ())] {
            let Err(StoreError::Io { path, source }) = result else {
                panic!("expected an Io error");
            };
            assert_eq!(path, file);
            assert_eq!(source.kind(), io::ErrorKind::PermissionDenied);
        }
        let Err(e) = store.open(&h) else {
            panic!("expected an Io error");
        };
        assert!(e.to_string().starts_with(&file.display().to_string()));
    }

    #[test]
    fn a_directory_that_cannot_be_made_is_an_error_naming_it() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("blocked");
        fs::write(&blocked, b"not a directory").unwrap();
        let store = SpectrumStore::new(&blocked);
        let Err(StoreError::Io { path, .. }) = store.put(&hash(50), &tone()) else {
            panic!("expected an Io error");
        };
        assert_eq!(path, blocked);
    }

    #[test]
    fn a_store_that_is_not_a_directory_cannot_be_listed() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("blocked");
        fs::write(&blocked, b"not a directory").unwrap();
        let Err(StoreError::Io { path, .. }) = SpectrumStore::new(&blocked).list() else {
            panic!("expected an Io error");
        };
        assert_eq!(path, blocked);
    }

    #[test]
    fn listing_a_store_that_was_never_made_is_empty() {
        let (store, _dir) = store();
        assert_eq!(store.list().unwrap(), Listing::default());
    }

    #[test]
    fn the_listing_has_the_spectra_in_order_and_the_orphan_temporaries_with_their_mtimes() {
        let (store, _dir) = store();
        let (a, b) = (hash(0x02), hash(0x01));
        store.put(&a, &tone()).unwrap();
        store.put(&b, &tone()).unwrap();
        // A write that died, as private_file leaves it: `.<name>.<random>.tmp`.
        let orphan = store.dir().join(format!(".{}.mdsp.k3j2h1.tmp", a.hex()));
        fs::write(&orphan, b"half a spectru").unwrap();
        // Things that are neither: a foreign file, a bad name, a directory, a link.
        fs::write(store.dir().join("notes.txt"), b"x").unwrap();
        fs::write(store.dir().join("abc.mdsp"), b"x").unwrap();
        fs::write(store.dir().join(format!("{}.MDSP", "cd".repeat(32))), b"x").unwrap();
        fs::create_dir(store.dir().join(format!("{}.mdsp", "ee".repeat(32)))).unwrap();
        std::os::unix::fs::symlink(
            store.path(&a),
            store.dir().join(format!("{}.mdsp", "ff".repeat(32))),
        )
        .unwrap();

        let listing = store.list().unwrap();
        let hashes: Vec<_> = listing.spectra.iter().map(|s| s.hash.clone()).collect();
        assert_eq!(hashes, vec![b, a]);
        for stored in &listing.spectra {
            assert_eq!(
                stored.modified,
                fs::metadata(store.path(&stored.hash))
                    .unwrap()
                    .modified()
                    .ok()
            );
            assert!(stored.modified.is_some());
        }
        assert_eq!(listing.temp_files.len(), 1);
        assert_eq!(listing.temp_files[0].path, orphan);
        assert!(listing.temp_files[0].modified.is_some());
    }

    #[test]
    fn remove_takes_out_a_regular_file_and_says_whether_there_was_one() {
        let (store, _dir) = store();
        let h = hash(60);
        assert!(!store.remove(&h).unwrap(), "nothing to remove");
        store.put(&h, &tone()).unwrap();
        assert!(store.remove(&h).unwrap());
        assert_eq!(store.open(&h).unwrap(), Lookup::Absent(Absence::Missing));
        assert!(!store.remove(&h).unwrap(), "a second time there is none");
    }

    #[test]
    fn remove_leaves_a_symlink_and_a_directory_and_what_a_link_points_at() {
        let (store, dir) = store();
        let elsewhere = dir.path().join("elsewhere.mdsp");
        fs::write(&elsewhere, b"untouched").unwrap();
        fs::create_dir_all(store.dir()).unwrap();
        let (linked, directory) = (hash(61), hash(62));
        std::os::unix::fs::symlink(&elsewhere, store.path(&linked)).unwrap();
        fs::create_dir(store.path(&directory)).unwrap();

        assert!(!store.remove(&linked).unwrap());
        assert!(!store.remove(&directory).unwrap());
        assert!(fs::symlink_metadata(store.path(&linked)).is_ok());
        assert!(store.path(&directory).is_dir());
        assert_eq!(fs::read(&elsewhere).unwrap(), b"untouched");
    }

    #[test]
    fn remove_that_the_disk_refuses_is_an_io_error_naming_the_file() {
        let (store, _dir) = store();
        let h = hash(63);
        store.put(&h, &tone()).unwrap();
        fs::set_permissions(store.dir(), fs::Permissions::from_mode(0o555)).unwrap();
        let result = store.remove(&h);
        fs::set_permissions(store.dir(), fs::Permissions::from_mode(0o755)).unwrap();
        let Err(StoreError::Io { path, source }) = result else {
            panic!("expected an Io error");
        };
        assert_eq!(path, store.path(&h));
        assert_eq!(source.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn remove_temp_removes_what_list_gave_and_nothing_else() {
        let (store, dir) = store();
        let h = hash(64);
        store.put(&h, &tone()).unwrap();
        let orphan = store.dir().join(format!(".{}.mdsp.Zy98xW.tmp", h.hex()));
        fs::write(&orphan, b"half").unwrap();
        let temp = store.list().unwrap().temp_files.remove(0);

        assert!(store.remove_temp(&temp).unwrap());
        assert!(!orphan.exists());
        assert!(!store.remove_temp(&temp).unwrap(), "already gone");

        // A path that is not a temporary file of the store is refused, whatever it is.
        let outside = dir.path().join(".x.Ab12Cd.tmp");
        fs::write(&outside, b"x").unwrap();
        let spectrum_file = TempFile {
            path: store.path(&h),
            modified: None,
        };
        let elsewhere = TempFile {
            path: outside.clone(),
            modified: None,
        };
        let not_a_name = TempFile {
            path: store.dir().join("notes.tmp"),
            modified: None,
        };
        for refused in [&spectrum_file, &elsewhere, &not_a_name] {
            assert!(!store.remove_temp(refused).unwrap(), "{refused:?}");
        }
        assert!(store.path(&h).is_file() && outside.is_file());
    }

    #[test]
    fn a_fifo_in_the_place_is_not_a_file_and_is_not_waited_on() {
        use std::os::unix::ffi::OsStrExt;
        let (store, _dir) = store();
        let h = hash(70);
        fs::create_dir_all(store.dir()).unwrap();
        let c_path = std::ffi::CString::new(store.path(&h).as_os_str().as_bytes()).unwrap();
        // SAFETY: `c_path` is a valid NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o644) }, 0);
        assert_eq!(store.open(&h).unwrap(), Lookup::Absent(Absence::NotAFile));
        assert_eq!(store.check(&h).unwrap(), Lookup::Absent(Absence::NotAFile));
    }
}
