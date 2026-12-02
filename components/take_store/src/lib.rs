//! The take store: where a recorder's takes are copied to, verified and kept (ADR-039 §5, §6.5).
//!
//! No USB and no facts. A caller hands it a byte stream (a file on a mounted card) and gets back
//! a [`Staged`] copy with its hashes ([`TakeStore::stage`]), then a verified take in `takes/`
//! with the `TakeInfo` to state about it ([`TakeStore::store`]). Which takes to copy, when to
//! stop, and what to write to the library are the caller's.
//!
//! **Crash order** (brief §3, steps 1 to 4 and 7): the copy goes to `staging/copy-<pid>-<n>.partial`
//! and is renamed to `staging/<hex>.wav` once complete and synced; encoding happens in `staging/`;
//! the take is renamed into `takes/` and the directory synced. Nothing in `staging/` outlives a
//! run: [`TakeStore::sweep`] empties it, at startup and at the start of a run. There are no drop
//! guards; a caller sweeps (or [`TakeStore::discard`]s) explicitly when a take did not complete.
//! A rename over an existing name of a take is fine: the name is the hash of the content.

use audio_hash::{pcm_hash, pcm_info};
use lossless_encoder::{
    EncodeError, EncodeObserver, Encoder, EnvironmentError, Phase, Refusal, Verified,
};
use music_primitives::{CanonicalHash, ContentHash};
use recordings_facts::{StoredAs, TakeFormat, TakeInfo, TakeLayout};
use retry::{Clock, RealClock};
use sha2::{Digest, Sha256};
use std::cell::{Cell, RefCell};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use storage_primitives::ByteSize;

/// The size of one read, and the length of the head and the tail that are hashed on their own.
const MIB: usize = 1024 * 1024;

/// Bytes available in the directory's file system.
type FreeSpace = Box<dyn Fn(&Path) -> io::Result<ByteSize> + Send + Sync>;

/// A complete, synced copy of a file in `staging/`, with what was learned of it while it was
/// read.
///
/// The copy is complete as far as the stream went: that the card file did not change meanwhile
/// (a re-stat of its length and modification time, the `diskseq` of the medium) is the caller's
/// to check, before and after [`TakeStore::stage`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    /// `staging/<hex>.wav`.
    pub path: PathBuf,
    /// SHA-256 of the whole file.
    pub content_hash: CanonicalHash,
    /// SHA-256 of the first MiB (all of a shorter file), as lowercase hex.
    pub head_sha256: String,
    /// SHA-256 of the last MiB (all of a shorter file), as lowercase hex.
    pub tail_sha256: String,
    pub bytes: u64,
    /// How long the copy took, by phase (`copy`, `sync`), on the store's clock.
    pub timings: Vec<PhaseTiming>,
}

/// A take in `takes/`.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredTake {
    /// The hash of the stored file: the take's subject.
    pub take: CanonicalHash,
    pub stored: StoredAs,
    pub path: PathBuf,
    /// What `recordings.take` states about it.
    pub info: TakeInfo,
    /// How long each step of storing it took, in the order they ran: the encoder's phases (by
    /// [`Phase::name`]), then `sync_flac` and `promote`; for a WAV kept as it is, `rehash`,
    /// `identify` and `promote`. On the store's clock.
    pub timings: Vec<PhaseTiming>,
}

/// How long one phase of a take's copy or storing took, and how much it read or wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhaseTiming {
    pub phase: &'static str,
    pub elapsed: Duration,
    /// The bytes the phase handled, where that is a file's size.
    pub bytes: Option<u64>,
}

impl PhaseTiming {
    /// Megabytes (10^6 bytes) a second, if the phase handled bytes and took time.
    pub fn mb_per_s(&self) -> Option<f64> {
        let seconds = self.elapsed.as_secs_f64();
        self.bytes
            .filter(|_| seconds > 0.0)
            .map(|bytes| bytes as f64 / 1e6 / seconds)
    }
}

/// Run `work`, and say how long it took on `clock`.
pub fn timed<T>(
    clock: &dyn Clock,
    phase: &'static str,
    bytes: Option<u64>,
    work: impl FnOnce() -> T,
) -> (T, PhaseTiming) {
    let start = clock.elapsed();
    let result = work();
    let elapsed = clock.elapsed().saturating_sub(start);
    (
        result,
        PhaseTiming {
            phase,
            elapsed,
            bytes,
        },
    )
}

/// Times the encoder's phases on the store's clock.
struct PhaseClock<'a> {
    clock: &'a dyn Clock,
    started: Cell<Duration>,
    done: RefCell<Vec<(Phase, Duration)>>,
}

impl<'a> PhaseClock<'a> {
    fn new(clock: &'a dyn Clock) -> Self {
        Self {
            clock,
            started: Cell::new(Duration::ZERO),
            done: RefCell::new(Vec::new()),
        }
    }

    /// The encoder's phases as timings, with the size of the file each one handled (the source
    /// WAV, or the FLAC where it is known).
    fn timings(&self, wav_bytes: u64, flac_bytes: Option<u64>) -> Vec<PhaseTiming> {
        self.done
            .borrow()
            .iter()
            .map(|&(phase, elapsed)| PhaseTiming {
                phase: phase.name(),
                elapsed,
                bytes: match phase {
                    Phase::ReadSource | Phase::TagFactsSource | Phase::StreamInfo => None,
                    Phase::PcmHashSource
                    | Phase::HashSource
                    | Phase::Encode
                    | Phase::Rebuild
                    | Phase::HashRebuilt => Some(wav_bytes),
                    Phase::Tag | Phase::PcmHashFlac | Phase::CheckTags | Phase::HashFlac => {
                        flac_bytes
                    }
                },
            })
            .collect()
    }
}

impl EncodeObserver for PhaseClock<'_> {
    fn started(&self, _: Phase) {
        self.started.set(self.clock.elapsed());
    }

    fn finished(&self, phase: Phase, _: Option<&Path>) {
        let elapsed = self.clock.elapsed().saturating_sub(self.started.get());
        self.done.borrow_mut().push((phase, elapsed));
    }
}

/// Why a copy was not made. Whatever it left in `staging/` is for [`TakeStore::sweep`].
#[derive(Debug, thiserror::Error)]
pub enum StageError {
    /// The source could not be read: the card's doing.
    #[error("cannot read the source: {0}")]
    Read(io::Error),
    /// The copy could not be written: this machine's doing.
    #[error("cannot write {}: {source}", path.display())]
    Write { path: PathBuf, source: io::Error },
    #[error("the copy was cancelled")]
    Cancelled,
    /// The stream ended early, or went on after the length the card file had.
    #[error("the source gave {got} bytes, not the {expected} it had")]
    LengthMismatch { expected: u64, got: u64 },
}

/// Why a staged file was not stored as a take. Whatever it left in `staging/` is for
/// [`TakeStore::sweep`] or [`TakeStore::discard`].
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The machine, not the file: no `flac`, a full disk. The run stops and can be resumed.
    #[error("{0}")]
    Environment(#[from] EnvironmentError),
    /// What was copied is not what was read from staging afterwards (by the encoder, or by a
    /// second hashing for a WAV kept as it is): the staging area is not to be trusted.
    #[error("the copy hashed to {staged} but staging held {read}")]
    CopyMismatch {
        staged: CanonicalHash,
        read: ContentHash,
    },
    #[error("{what}: {source}")]
    Io { what: String, source: io::Error },
}

fn io_at(path: &Path, what: &str) -> impl FnOnce(io::Error) -> StoreError {
    let what = format!("{what} {}", path.display());
    move |source| StoreError::Io { what, source }
}

/// The take store under a [`TakeLayout`].
pub struct TakeStore {
    layout: TakeLayout,
    encoder: Encoder,
    free_space: FreeSpace,
    /// Where the timings come from: the wall clock, from the store's opening, in production.
    clock: Arc<dyn Clock + Send + Sync>,
}

impl TakeStore {
    /// The store at `layout`, with `takes/` and `staging/` made (mode 0755) if they are not there.
    pub fn open(layout: TakeLayout, encoder: Encoder) -> io::Result<Self> {
        for dir in [layout.takes(), layout.staging()] {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o755)
                .create(&dir)?;
            // The umask may have taken bits off; the directories are for every service to read.
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
        }
        Ok(Self {
            layout,
            encoder,
            free_space: Box::new(storage_primitives::fs::available_bytes),
            clock: Arc::new(RealClock::start()),
        })
    }

    /// Takes the timings from `clock` (tests move one by fixed amounts).
    pub fn with_clock(mut self, clock: Arc<dyn Clock + Send + Sync>) -> Self {
        self.clock = clock;
        self
    }

    /// Run `work`, and say how long it took on the store's clock.
    fn measure<T>(
        &self,
        phase: &'static str,
        bytes: Option<u64>,
        work: impl FnOnce() -> T,
    ) -> (T, PhaseTiming) {
        timed(&*self.clock, phase, bytes, work)
    }

    /// Replaces the free-space probe (tests of the callers, which cannot fill a disk).
    pub fn with_free_space(
        mut self,
        probe: impl Fn(&Path) -> io::Result<ByteSize> + Send + Sync + 'static,
    ) -> Self {
        self.free_space = Box::new(probe);
        self
    }

    pub fn layout(&self) -> &TakeLayout {
        &self.layout
    }

    /// Bytes free for the store: `takes/` and `staging/` share a file system.
    pub fn available(&self) -> io::Result<ByteSize> {
        (self.free_space)(&self.layout.staging())
    }

    /// Delete everything in `staging/`, and return how many entries that was. `takes/` is never
    /// touched. Only for when no copy or encode is running.
    pub fn sweep(&self) -> io::Result<usize> {
        let mut removed = 0;
        for entry in fs::read_dir(self.layout.staging())? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                fs::remove_dir_all(entry.path())?;
            } else {
                fs::remove_file(entry.path())?;
            }
            removed += 1;
        }
        Ok(removed)
    }

    /// Copy `src` into `staging/`, hashing as it goes.
    ///
    /// Reads in 1 MiB buffers into `staging/copy-<pid>-<n>.partial` (created exclusively),
    /// calling `progress` with the bytes copied so far, and `cancel` before each buffer. When the
    /// stream ends the length must be `expected_len`; the file is then synced and renamed to
    /// `staging/<hex>.wav`. On any error the partial stays for [`sweep`](Self::sweep).
    pub fn stage(
        &self,
        src: impl Read,
        expected_len: u64,
        cancel: &dyn Fn() -> bool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<Staged, StageError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let partial = self.layout.staging().join(format!(
            "copy-{}-{}.partial",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let write_error = |source| StageError::Write {
            path: partial.clone(),
            source,
        };
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&partial)
            .map_err(write_error)?;

        // One byte more than expected is enough to tell a file that grew, and no more is read of
        // one that is still being written.
        let mut src = src.take(expected_len.saturating_add(1));
        let mut whole = Sha256::new();
        let mut head = None;
        let mut tail: Vec<u8> = Vec::new();
        let mut buffer = vec![0u8; MIB];
        let mut copied = 0u64;
        let copy_started = self.clock.elapsed();
        loop {
            if cancel() {
                return Err(StageError::Cancelled);
            }
            let read = read_full(&mut src, &mut buffer).map_err(StageError::Read)?;
            if read == 0 {
                break;
            }
            let chunk = &buffer[..read];
            file.write_all(chunk).map_err(write_error)?;
            whole.update(chunk);
            head.get_or_insert_with(|| hex(Sha256::digest(chunk)));
            keep_last_mib(&mut tail, chunk);
            copied += read as u64;
            progress(copied);
            if read < MIB {
                // `read_full` only falls short at the end of the stream.
                break;
            }
        }
        let copy = PhaseTiming {
            phase: "copy",
            elapsed: self.clock.elapsed().saturating_sub(copy_started),
            bytes: Some(copied),
        };
        if copied != expected_len {
            return Err(StageError::LengthMismatch {
                expected: expected_len,
                got: copied,
            });
        }
        let (synced, sync) = self.measure("sync", Some(copied), || file.sync_all());
        synced.map_err(write_error)?;
        drop(file);

        let digest = hex(whole.finalize());
        let path = self.layout.staging().join(format!("{digest}.wav"));
        fs::rename(&partial, &path).map_err(|source| StageError::Write {
            path: path.clone(),
            source,
        })?;
        Ok(Staged {
            path,
            content_hash: canonical(&digest),
            head_sha256: head.unwrap_or_else(|| hex(Sha256::digest([]))),
            tail_sha256: hex(Sha256::digest(&tail)),
            bytes: copied,
            timings: vec![copy, sync],
        })
    }

    /// Encode the staged WAV and put the take in `takes/`.
    ///
    /// A FLAC that passed every check becomes the take (`takes/<flac hex>.flac`, encoded from
    /// the WAV). A file the encoder refuses is kept as it is: the staged WAV is moved to
    /// `takes/<wav hex>.wav`, and the refusal is in the take's info. The staged WAV is the file
    /// the encoder read, and its hash must be the one it computed.
    pub fn store(&self, staged: &Staged) -> Result<StoredTake, StoreError> {
        let phases = PhaseClock::new(&*self.clock);
        let encoded = self
            .encoder
            .encode_observed(&staged.path, &self.layout.staging(), &phases);
        match encoded {
            Ok(verified) => {
                let timings = phases.timings(staged.bytes, Some(verified.flac_bytes));
                self.promote_flac(staged, verified, timings)
            }
            Err(EncodeError::Refused(refusal)) => {
                let timings = phases.timings(staged.bytes, None);
                self.keep_wav(staged, refusal, timings)
            }
            Err(EncodeError::Environment(e)) => Err(e.into()),
        }
    }

    /// Remove what is left of `staged` in `staging/`: the WAV (if it has not become the take)
    /// and anything the encoder left under its hash.
    pub fn discard(&self, staged: &Staged) -> io::Result<()> {
        let prefix = format!("{}.", staged.content_hash.hex());
        for entry in fs::read_dir(self.layout.staging())? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                match fs::remove_file(entry.path()) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn promote_flac(
        &self,
        staged: &Staged,
        verified: Verified,
        mut timings: Vec<PhaseTiming>,
    ) -> Result<StoredTake, StoreError> {
        // The encoder hashed the file it read; the copy was hashed as it was written. The same
        // file has one hash, so a difference is damage between the two.
        if verified.source_content_hash != staged.content_hash {
            return Err(StoreError::CopyMismatch {
                staged: staged.content_hash.clone(),
                read: verified.source_content_hash,
            });
        }
        let take =
            CanonicalHash::try_from(verified.flac_content_hash).map_err(|e| StoreError::Io {
                what: "the hash of the encoder's FLAC".to_string(),
                source: io::Error::other(e),
            })?;
        let (format, frames) = self.format_of(&staged.path)?;
        let path = self.layout.take(&take, StoredAs::Flac);
        let (synced, sync) = self.measure("sync_flac", Some(verified.flac_bytes), || {
            File::open(&verified.flac_path).and_then(|flac| flac.sync_all())
        });
        synced.map_err(io_at(&verified.flac_path, "cannot sync"))?;
        timings.push(sync);
        timings.push(self.promote(&verified.flac_path, &path)?);
        Ok(StoredTake {
            timings,
            info: TakeInfo {
                stored: StoredAs::Flac,
                stored_bytes: verified.flac_bytes,
                encoded_from: Some(staged.content_hash.clone()),
                pcm_hash: Some(verified.pcm_hash),
                format: Some(format),
                frames: Some(frames),
                refusal: None,
            },
            take,
            stored: StoredAs::Flac,
            path,
        })
    }

    /// The encoder refused the WAV: it is the take as it is.
    ///
    /// No recording is lost for being unusual: if its audio cannot be identified either, the WAV
    /// is still the take, with no hash, format or length, and the refusal says both reasons.
    fn keep_wav(
        &self,
        staged: &Staged,
        refusal: Refusal,
        mut timings: Vec<PhaseTiming>,
    ) -> Result<StoredTake, StoreError> {
        // The file's name is its hash, as for a FLAC (whose hash the encoder computed): read it
        // again so that what is named by the stage hash is what is kept.
        let (read_back, rehash) =
            self.measure("rehash", Some(staged.bytes), || hash_file(&staged.path));
        let read_back = read_back.map_err(io_at(&staged.path, "cannot read"))?;
        timings.push(rehash);
        if read_back != staged.content_hash {
            return Err(StoreError::CopyMismatch {
                staged: staged.content_hash.clone(),
                read: read_back.into(),
            });
        }
        let (identified, identify) = self.measure("identify", Some(staged.bytes), || {
            pcm_hash(&staged.path)
                .map_err(|e| e.to_string())
                .and_then(|hash| {
                    self.format_of(&staged.path)
                        .map(|(format, frames)| (hash, format, frames))
                        .map_err(|e| e.to_string())
                })
        });
        timings.push(identify);
        let (pcm_hash, format, frames, refusal) = match identified {
            Ok((hash, format, frames)) => {
                (Some(hash), Some(format), Some(frames), refusal.to_string())
            }
            Err(cause) => (
                None,
                None,
                None,
                format!("{refusal}; audio not identifiable: {cause}"),
            ),
        };
        let path = self.layout.take(&staged.content_hash, StoredAs::Wav);
        timings.push(self.promote(&staged.path, &path)?);
        Ok(StoredTake {
            timings,
            info: TakeInfo {
                stored: StoredAs::Wav,
                stored_bytes: staged.bytes,
                encoded_from: None,
                pcm_hash,
                format,
                frames,
                refusal: Some(refusal),
            },
            take: staged.content_hash.clone(),
            stored: StoredAs::Wav,
            path,
        })
    }

    /// The layout and length of the audio in the WAV, from its header.
    fn format_of(&self, wav: &Path) -> Result<(TakeFormat, u64), StoreError> {
        let info = pcm_info(wav).map_err(|e| StoreError::Io {
            what: format!("cannot read the header of {}", wav.display()),
            source: io::Error::other(e),
        })?;
        let format = TakeFormat {
            channels: u16::from(info.channels),
            sample_rate: info.sample_rate,
            bits_per_sample: u16::from(info.bits_per_sample),
        };
        Ok((format, info.frames))
    }

    /// Rename `from` to `to` (over an identical file, if there is one) and sync `takes/`.
    fn promote(&self, from: &Path, to: &Path) -> Result<PhaseTiming, StoreError> {
        let (moved, timing) = self.measure("promote", None, || {
            fs::rename(from, to).map_err(io_at(to, "cannot move the take to"))?;
            let takes = self.layout.takes();
            File::open(&takes)
                .and_then(|dir| dir.sync_all())
                .map_err(io_at(&takes, "cannot sync"))
        });
        moved.map(|()| timing)
    }
}

/// Fill `buffer` from `src`, short only at the end of the stream.
fn read_full(src: &mut impl Read, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match src.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// `tail` is the last MiB of what has been read, or all of it while that is less.
fn keep_last_mib(tail: &mut Vec<u8>, chunk: &[u8]) {
    tail.extend_from_slice(chunk);
    if tail.len() > MIB {
        tail.drain(..tail.len() - MIB);
    }
}

fn hex(digest: impl AsRef<[u8]>) -> String {
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// The SHA-256 of a whole file.
fn hash_file(path: &Path) -> io::Result<CanonicalHash> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; MIB];
    loop {
        let read = read_full(&mut file, &mut buffer)?;
        hasher.update(&buffer[..read]);
        if read < MIB {
            return Ok(canonical(&hex(hasher.finalize())));
        }
    }
}

/// The hash of a SHA-256 digest in hex.
fn canonical(digest_hex: &str) -> CanonicalHash {
    CanonicalHash::try_from(ContentHash::new(format!("sha256:{digest_hex}")))
        .expect("a SHA-256 digest in lowercase hex is a canonical hash")
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_fixtures::testkit::{WavBuilder, WavFormat};
    use pretty_assertions::assert_eq;
    use std::io::Cursor;
    use tempfile::TempDir;

    fn sha(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn open_with(dir: &TempDir, encoder: Encoder) -> TakeStore {
        TakeStore::open(TakeLayout::new(dir.path().join("recordings")), encoder).unwrap()
    }

    fn open(dir: &TempDir) -> TakeStore {
        open_with(dir, Encoder::new())
    }

    fn never() -> bool {
        false
    }

    fn stage_bytes(store: &TakeStore, bytes: &[u8]) -> Staged {
        store
            .stage(
                Cursor::new(bytes.to_vec()),
                bytes.len() as u64,
                &never,
                &mut |_| {},
            )
            .unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// A DR-40X-like take: 24-bit stereo at 96 kHz.
    fn dr40x(frames: u32) -> Vec<u8> {
        WavBuilder::new()
            .rate(96_000)
            .bits(24)
            .frames(frames)
            .build()
    }

    /// Not an integer amount of MiB, over two reads, with no structure to hash by accident.
    fn bytes(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 + i / 7) as u8).collect()
    }

    #[test]
    fn open_makes_takes_and_staging_with_mode_0755() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        for path in [store.layout().takes(), store.layout().staging()] {
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755, "{}", path.display());
        }
        // Opening again changes nothing.
        let again = open(&dir);
        assert_eq!(again.sweep().unwrap(), 0);
    }

    #[test]
    fn sweep_empties_staging_and_never_touches_takes() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let (takes, staging) = (store.layout().takes(), store.layout().staging());
        fs::write(takes.join("keep.flac"), b"a take").unwrap();
        fs::write(staging.join("copy-1-0.partial"), b"half").unwrap();
        fs::write(staging.join("abc.wav"), b"staged").unwrap();
        fs::create_dir(staging.join("leftover")).unwrap();
        fs::write(staging.join("leftover").join("x"), b"x").unwrap();
        assert_eq!(store.sweep().unwrap(), 3);
        assert_eq!(names(&staging), Vec::<String>::new());
        assert_eq!(names(&takes), ["keep.flac"]);
        assert_eq!(store.sweep().unwrap(), 0);
    }

    #[test]
    fn the_stage_hash_is_the_sha256_of_the_source_and_the_name_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let data = bytes(2 * MIB + 12_345);
        let mut seen = Vec::new();
        let staged = store
            .stage(
                Cursor::new(data.clone()),
                data.len() as u64,
                &never,
                &mut |n| seen.push(n),
            )
            .unwrap();
        assert_eq!(staged.content_hash.hex(), sha(&data));
        assert_eq!(staged.bytes, data.len() as u64);
        assert_eq!(
            staged.path,
            store.layout().staging().join(format!("{}.wav", sha(&data)))
        );
        assert_eq!(fs::read(&staged.path).unwrap(), data);
        // The partial is gone: only the staged file is in staging/.
        assert_eq!(
            names(&store.layout().staging()),
            [format!("{}.wav", sha(&data))]
        );
        // Progress counts the bytes copied so far, ending at the length.
        assert_eq!(seen, [MIB as u64, 2 * MIB as u64, data.len() as u64]);
    }

    #[test]
    fn head_and_tail_hash_the_first_and_last_mib() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let big = bytes(3 * MIB + 777);
        let staged = stage_bytes(&store, &big);
        assert_eq!(staged.head_sha256, sha(&big[..MIB]));
        assert_eq!(staged.tail_sha256, sha(&big[big.len() - MIB..]));

        // Exactly one MiB, and one byte over: the tail window slides, the head stays.
        for len in [MIB, MIB + 1, 2 * MIB] {
            let data = bytes(len);
            let staged = stage_bytes(&store, &data);
            assert_eq!(staged.head_sha256, sha(&data[..MIB]), "{len}");
            assert_eq!(staged.tail_sha256, sha(&data[len - MIB..]), "{len}");
        }
    }

    #[test]
    fn a_file_shorter_than_a_mib_is_its_own_head_and_tail() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let small = bytes(1000);
        let staged = stage_bytes(&store, &small);
        assert_eq!(staged.head_sha256, sha(&small));
        assert_eq!(staged.tail_sha256, sha(&small));
        assert_eq!(staged.content_hash.hex(), sha(&small));

        let empty = stage_bytes(&store, &[]);
        assert_eq!(empty.bytes, 0);
        assert_eq!(empty.content_hash.hex(), sha(&[]));
    }

    #[test]
    fn a_source_of_the_wrong_length_is_not_staged() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let data = bytes(5000);
        for expected in [4999, 5001] {
            let error = store
                .stage(Cursor::new(data.clone()), expected, &never, &mut |_| {})
                .unwrap_err();
            assert!(
                matches!(error, StageError::LengthMismatch { expected: e, got } if e == expected && got == 5000.min(expected + 1)),
                "{error:?}"
            );
        }
        // Nothing but partials, for the sweep: no staged file was made.
        assert!(names(&store.layout().staging())
            .iter()
            .all(|n| n.ends_with(".partial")));
        store.sweep().unwrap();
        assert_eq!(names(&store.layout().staging()), Vec::<String>::new());
    }

    #[test]
    fn a_read_that_fails_is_a_read_error() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("card pulled"))
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let error = store.stage(Broken, 10, &never, &mut |_| {}).unwrap_err();
        assert!(matches!(error, StageError::Read(_)), "{error:?}");
    }

    #[test]
    fn cancel_is_checked_per_buffer_and_leaves_the_partial_for_the_sweep() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let data = bytes(3 * MIB);
        let copied = std::cell::Cell::new(0u64);
        let cancel = || copied.get() >= MIB as u64;
        let error = store
            .stage(
                Cursor::new(data.clone()),
                data.len() as u64,
                &cancel,
                &mut |n| copied.set(n),
            )
            .unwrap_err();
        assert!(matches!(error, StageError::Cancelled), "{error:?}");
        assert_eq!(copied.get(), MIB as u64, "stopped after one buffer");
        let left = names(&store.layout().staging());
        assert_eq!(left.len(), 1);
        assert!(
            left[0].starts_with("copy-") && left[0].ends_with(".partial"),
            "{left:?}"
        );
        assert_eq!(store.sweep().unwrap(), 1);
        assert_eq!(names(&store.layout().staging()), Vec::<String>::new());
    }

    #[test]
    fn two_copies_never_share_a_partial() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let data = bytes(2 * MIB);
        for _ in 0..2 {
            let cancel = || true;
            let _ = store.stage(
                Cursor::new(data.clone()),
                data.len() as u64,
                &cancel,
                &mut |_| {},
            );
        }
        assert_eq!(names(&store.layout().staging()).len(), 2);
    }

    #[test]
    fn a_dr40x_wav_becomes_a_flac_take_with_what_the_encoder_proved() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let wav = dr40x(20_000);
        let staged = stage_bytes(&store, &wav);
        let taken = store.store(&staged).unwrap();

        assert_eq!(taken.stored, StoredAs::Flac);
        assert_eq!(taken.path, store.layout().take(&taken.take, StoredAs::Flac));
        assert!(taken.path.is_file());
        assert_eq!(taken.info.stored, StoredAs::Flac);
        assert_eq!(taken.info.encoded_from, Some(staged.content_hash.clone()));
        assert_eq!(taken.info.refusal, None);
        assert_eq!(taken.info.frames, Some(20_000));
        assert_eq!(
            taken.info.format,
            Some(TakeFormat {
                channels: 2,
                sample_rate: 96_000,
                bits_per_sample: 24
            })
        );
        let flac_len = fs::metadata(&taken.path).unwrap().len();
        assert_eq!(taken.info.stored_bytes, flac_len);
        assert_eq!(taken.take.hex(), sha(&fs::read(&taken.path).unwrap()));
        // The pcm hash is that of the audio: the WAV's.
        assert_eq!(taken.info.pcm_hash, Some(pcm_hash(&staged.path).unwrap()));
        // The encoder's leftovers are in staging/ for the caller to discard, the take is in takes/.
        assert_eq!(
            names(&store.layout().takes()),
            [format!("{}.flac", taken.take.hex())]
        );
        store.discard(&staged).unwrap();
        assert_eq!(names(&store.layout().staging()), Vec::<String>::new());
        assert!(
            taken.path.is_file(),
            "discarding the staging leaves the take"
        );
    }

    #[test]
    fn storing_the_same_wav_again_promotes_over_the_identical_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let wav = dr40x(5_000);
        let first = store.store(&stage_bytes(&store, &wav)).unwrap();
        let second = store.store(&stage_bytes(&store, &wav)).unwrap();
        assert_eq!(first.take, second.take);
        assert_eq!(first.info, second.info);
        assert_eq!(names(&store.layout().takes()).len(), 1);
    }

    #[test]
    fn a_wav_the_encoder_refuses_is_kept_as_the_take_with_the_refusal() {
        // 32-bit integer PCM: a valid WAV that libFLAC's verified path does not take.
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let wav = WavBuilder::new().bits(32).frames(2_000).build();
        let staged = stage_bytes(&store, &wav);
        let taken = store.store(&staged).unwrap();

        assert_eq!(taken.stored, StoredAs::Wav);
        assert_eq!(taken.take, staged.content_hash);
        assert_eq!(
            taken.path,
            store.layout().take(&staged.content_hash, StoredAs::Wav)
        );
        assert_eq!(fs::read(&taken.path).unwrap(), wav);
        assert_eq!(taken.info.stored, StoredAs::Wav);
        assert_eq!(taken.info.stored_bytes, wav.len() as u64);
        assert_eq!(taken.info.encoded_from, None);
        assert_eq!(taken.info.frames, Some(2_000));
        assert_eq!(taken.info.format.unwrap().bits_per_sample, 32);
        assert!(taken.info.pcm_hash.is_some());
        let refusal = taken.info.refusal.as_deref().unwrap();
        assert!(refusal.contains("unsupported bit depth"), "{refusal}");
        // The staged file was moved, so nothing is left to discard.
        assert_eq!(names(&store.layout().staging()), Vec::<String>::new());
        store.discard(&staged).unwrap();
    }

    #[test]
    fn a_missing_flac_is_an_environment_error_and_the_caller_sweeps() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_with(&dir, Encoder::with_flac_binary("/nonexistent/flac"));
        let staged = stage_bytes(&store, &dr40x(2_000));
        let error = store.store(&staged).unwrap_err();
        assert!(
            matches!(
                error,
                StoreError::Environment(EnvironmentError::FlacMissing(_))
            ),
            "{error:?}"
        );
        assert_eq!(names(&store.layout().takes()), Vec::<String>::new());
        assert_eq!(store.sweep().unwrap(), 1, "the staged WAV");
        assert_eq!(names(&store.layout().staging()), Vec::<String>::new());
    }

    #[test]
    fn a_copy_that_is_not_what_the_encoder_read_is_refused_and_nothing_is_promoted() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let staged = stage_bytes(&store, &dr40x(3_000));
        // The staged file changes after it was hashed.
        let mut damaged = fs::read(&staged.path).unwrap();
        *damaged.last_mut().unwrap() ^= 0xff;
        fs::write(&staged.path, damaged).unwrap();
        let error = store.store(&staged).unwrap_err();
        assert!(
            matches!(error, StoreError::CopyMismatch { .. }),
            "{error:?}"
        );
        assert_eq!(names(&store.layout().takes()), Vec::<String>::new());
        store.sweep().unwrap();
        assert_eq!(names(&store.layout().staging()), Vec::<String>::new());
    }

    #[test]
    fn a_float_wav_is_kept_as_a_take_with_both_reasons_and_no_audio_identity() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let wav = WavBuilder::new()
            .format(WavFormat::Float)
            .bits(32)
            .frames(500)
            .build();
        let staged = stage_bytes(&store, &wav);
        let taken = store.store(&staged).unwrap();
        assert_eq!(taken.stored, StoredAs::Wav);
        assert_eq!(
            taken.path,
            store.layout().take(&staged.content_hash, StoredAs::Wav)
        );
        assert_eq!(fs::read(&taken.path).unwrap(), wav);
        assert_eq!(taken.info.pcm_hash, None);
        assert_eq!(taken.info.format, None);
        assert_eq!(taken.info.frames, None);
        assert_eq!(taken.info.stored_bytes, wav.len() as u64);
        let refusal = taken.info.refusal.as_deref().unwrap();
        assert!(refusal.contains("; audio not identifiable: "), "{refusal}");
        assert_eq!(names(&store.layout().staging()), Vec::<String>::new());
    }

    #[test]
    fn bytes_that_are_no_wav_at_all_are_still_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let staged = stage_bytes(&store, b"not a wav file at all");
        let taken = store.store(&staged).unwrap();
        assert_eq!(fs::read(&taken.path).unwrap(), b"not a wav file at all");
        assert_eq!(taken.info.pcm_hash, None);
        assert!(taken.info.refusal.is_some());
    }

    #[test]
    fn a_kept_wav_damaged_after_staging_is_a_copy_mismatch_and_not_promoted() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let staged = stage_bytes(&store, &WavBuilder::new().bits(32).frames(500).build());
        let mut damaged = fs::read(&staged.path).unwrap();
        *damaged.last_mut().unwrap() ^= 0xff;
        fs::write(&staged.path, damaged).unwrap();
        let error = store.store(&staged).unwrap_err();
        assert!(
            matches!(error, StoreError::CopyMismatch { .. }),
            "{error:?}"
        );
        assert_eq!(names(&store.layout().takes()), Vec::<String>::new());
    }

    /// A store whose clock moves by two seconds every time it is read.
    fn open_ticking(dir: &TempDir) -> TakeStore {
        open(dir).with_clock(Arc::new(retry::FakeClock::ticking(Duration::from_secs(2))))
    }

    fn phase_names(timings: &[PhaseTiming]) -> Vec<&'static str> {
        timings.iter().map(|t| t.phase).collect()
    }

    #[test]
    fn a_copy_reports_its_copy_and_its_sync_on_the_injected_clock() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_ticking(&dir);
        let staged = stage_bytes(&store, &bytes(3_000_000));
        assert_eq!(
            staged.timings,
            [
                PhaseTiming {
                    phase: "copy",
                    elapsed: Duration::from_secs(2),
                    bytes: Some(3_000_000)
                },
                PhaseTiming {
                    phase: "sync",
                    elapsed: Duration::from_secs(2),
                    bytes: Some(3_000_000)
                },
            ]
        );
        // 3 MB in 2 s.
        assert_eq!(staged.timings[0].mb_per_s(), Some(1.5));
    }

    #[test]
    fn a_flac_take_reports_the_encoders_phases_then_the_sync_and_the_promote() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_ticking(&dir);
        let staged = stage_bytes(&store, &dr40x(20_000));
        let taken = store.store(&staged).unwrap();
        assert_eq!(
            phase_names(&taken.timings),
            [
                "read_source",
                "pcm_hash_source",
                "tag_facts_source",
                "hash_source",
                "encode",
                "tag",
                "stream_info",
                "pcm_hash_flac",
                "rebuild",
                "hash_rebuilt",
                "check_tags",
                "hash_flac",
                "sync_flac",
                "promote",
            ]
        );
        assert!(taken
            .timings
            .iter()
            .all(|t| t.elapsed == Duration::from_secs(2)));
        let bytes_of = |phase| {
            taken
                .timings
                .iter()
                .find(|t| t.phase == phase)
                .unwrap()
                .bytes
        };
        // The passes over the WAV say its size, those over the FLAC its own.
        assert_eq!(bytes_of("encode"), Some(staged.bytes));
        assert_eq!(bytes_of("hash_rebuilt"), Some(staged.bytes));
        assert_eq!(bytes_of("hash_flac"), Some(taken.info.stored_bytes));
        assert_eq!(bytes_of("sync_flac"), Some(taken.info.stored_bytes));
        assert_eq!(bytes_of("read_source"), None);
        assert_eq!(bytes_of("promote"), None);
    }

    #[test]
    fn a_kept_wav_reports_the_phases_the_encoder_got_to_then_its_own_steps() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_ticking(&dir);
        let staged = stage_bytes(&store, &WavBuilder::new().bits(32).frames(2_000).build());
        let taken = store.store(&staged).unwrap();
        assert_eq!(
            phase_names(&taken.timings),
            ["read_source", "rehash", "identify", "promote"]
        );
        assert_eq!(taken.timings[1].bytes, Some(staged.bytes));
    }

    #[test]
    fn available_is_the_injected_free_space_of_the_staging_directory() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("recordings").join("staging");
        let expected = staging.clone();
        let store = open(&dir).with_free_space(move |path| {
            assert_eq!(path, expected);
            Ok(ByteSize::new(123))
        });
        assert_eq!(store.available().unwrap(), ByteSize::new(123));
        let failing = open(&dir).with_free_space(|_| Err(io::Error::other("no statvfs")));
        assert!(failing.available().is_err());
    }

    #[test]
    fn the_real_free_space_is_what_the_file_system_reports() {
        let dir = tempfile::tempdir().unwrap();
        assert!(open(&dir).available().unwrap() > ByteSize::new(0));
    }
}
