//! The take store: where a recorder's takes are copied to, verified and kept (ADR-039 §5, §6.5).
//!
//! No USB and no facts. A caller hands it a byte stream (a file on a mounted card) and gets back
//! a [`Staged`] copy with its hashes ([`TakeStore::stage`]), then a verified take in `takes/`
//! with the `TakeInfo` to state about it ([`TakeStore::store`]). Which takes to copy, when to
//! stop, and what to write to the library are the caller's.
//!
//! **Crash order** (brief §3, steps 1 to 4 and 7): the copy goes to `staging/copy-<pid>-<n>.partial`
//! and is renamed to `staging/<hex>.wav` once complete; encoding happens in `staging/`; the take
//! is renamed into `takes/` and the directory synced. Nothing in `staging/` outlives a run:
//! [`TakeStore::sweep`] empties it, at startup and at the start of a run. There are no drop
//! guards; a caller sweeps (or [`TakeStore::discard`]s) explicitly when a take did not complete.
//! A rename over an existing name of a take is fine: the name is the hash of the content.
//!
//! **Staging is never trusted**, and not synced: the copy is hashed (SHA-256 and PcmHash) as it
//! is read from the card, once, and everything after is proved against those hashes. A FLAC
//! is only accepted if it rebuilds the WAV to the hash of the copy; a WAV kept as it is is read
//! again, to the same hash, before it is synced and promoted.

use audio_hash::{content_hash, pcm_hash, pcm_info, WavPcmStreamHasher};
pub use lossless_encoder::CpuBudget;
use lossless_encoder::{
    BudgetPoint, EncodeError, EncodeObserver, Encoder, EnvironmentError, KnownSource, Phase,
    Refusal, Verified,
};
use music_primitives::{CanonicalHash, ContentHash, PcmHash};
use recordings_facts::{StoredAs, TakeFormat, TakeInfo, TakeLayout};
use retry::{Clock, RealClock};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;
use storage_primitives::fs::FreeSpace;
use storage_primitives::ByteSize;

/// The length of the head and the tail that are hashed on their own.
const MIB: usize = 1024 * 1024;

/// The size of one buffer of the copy: what the reader thread reads, and what is hashed and
/// written, and reported as progress, in one go.
const BUFFER: usize = 4 * MIB;

/// A complete copy of a file in `staging/`, with what was learned of it while it was read. Not
/// synced: it is not trusted until [`TakeStore::store`] has proved it against these hashes.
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
    /// The PcmHash of the audio, taken as the file was read; `None` when the streaming hash could
    /// not take it (no WAV of PCM, or one laid out so that it cannot be hashed as it goes by).
    /// [`TakeStore::store`] then asks the file.
    pub pcm_hash: Option<PcmHash>,
    /// SHA-256 of the first MiB (all of a shorter file), as lowercase hex.
    pub head_sha256: String,
    /// SHA-256 of the last MiB (all of a shorter file), as lowercase hex.
    pub tail_sha256: String,
    pub bytes: u64,
    /// How long the copy took (`copy`), on the store's clock.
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
    /// How long each step of storing it took: the encoder's phases (by [`Phase::name`], in their
    /// order, the parallel checks overlapping), then `sync_flac` and `promote`; for a WAV kept as
    /// it is, `hash_staged`, `sync_wav`, `identify` and `promote`. On the store's clock.
    pub timings: Vec<PhaseTiming>,
    /// The encode's decision, once the encoder asked for one (what `flac` ran with, also for a
    /// WAV that is kept because the checks refused the FLAC); `None` when it never asked (a file
    /// whose audio cannot be hashed, or one refused while its header was read).
    pub budget: Option<CpuBudget>,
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

/// Times the encoder's phases on the store's clock. The encoder's checks run in parallel, so
/// phases overlap: each phase's start is kept on its own, and each is timed from its own start to
/// its own end.
struct PhaseClock<'a> {
    clock: &'a (dyn Clock + Send + Sync),
    started: Mutex<HashMap<Phase, Duration>>,
    done: Mutex<Vec<(Phase, Duration)>>,
    /// The budget the encode ran with ([`BudgetPoint::Encode`]).
    encode_budget: Mutex<Option<CpuBudget>>,
}

impl<'a> PhaseClock<'a> {
    fn new(clock: &'a (dyn Clock + Send + Sync)) -> Self {
        Self {
            clock,
            started: Mutex::new(HashMap::new()),
            done: Mutex::new(Vec::new()),
            encode_budget: Mutex::new(None),
        }
    }

    fn encode_budget(&self) -> Option<CpuBudget> {
        *locked(&self.encode_budget)
    }

    /// The encoder's phases as timings, in the order of [`Phase`] (that of the parallel ones
    /// finishing is not fixed), with the size of the file each one handled (the source WAV, or
    /// the FLAC where it is known).
    fn timings(&self, wav_bytes: u64, flac_bytes: Option<u64>) -> Vec<PhaseTiming> {
        let mut done = locked(&self.done).clone();
        done.sort_by_key(|&(phase, _)| phase);
        done.into_iter()
            .map(|(phase, elapsed)| PhaseTiming {
                phase: phase.name(),
                elapsed,
                bytes: match phase {
                    Phase::ReadSource | Phase::TagFactsSource | Phase::StreamInfo => None,
                    Phase::HashSource | Phase::Encode | Phase::Rebuild | Phase::HashRebuilt => {
                        Some(wav_bytes)
                    }
                    Phase::Tag | Phase::PcmHashFlac | Phase::CheckTags | Phase::HashFlac => {
                        flac_bytes
                    }
                },
            })
            .collect()
    }
}

/// The data of a mutex whose holder panicked: a timing is still a timing.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl EncodeObserver for PhaseClock<'_> {
    fn started(&self, phase: Phase) {
        let now = self.clock.elapsed();
        locked(&self.started).insert(phase, now);
    }

    fn finished(&self, phase: Phase, _: Option<&Path>) {
        let now = self.clock.elapsed();
        let started = locked(&self.started).remove(&phase).unwrap_or(now);
        locked(&self.done).push((phase, now.saturating_sub(started)));
    }

    fn budget(&self, at: BudgetPoint, budget: CpuBudget) {
        if at == BudgetPoint::Encode {
            *locked(&self.encode_budget) = Some(budget);
        }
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
    /// What was copied is not what was read from staging afterwards (by the second hashing of a
    /// WAV that the encoder did not turn into a FLAC, which may well be because the copy was
    /// damaged): the staging area is not to be trusted, and no WAV take is made of it.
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
            free_space: Arc::new(storage_primitives::fs::available_bytes),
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
        self.free_space = Arc::new(probe);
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

    /// Copy `src` into `staging/`, hashing as it goes: the SHA-256 of the file, and the PcmHash of
    /// its audio, in this one pass.
    ///
    /// A reader thread (`take-store-read`) reads 4 MiB buffers ahead, at most two waiting (about
    /// 16 MiB in flight with the buffers being reused); this thread hashes and writes them into
    /// `staging/copy-<pid>-<n>.partial` (created exclusively), calling `progress` with the bytes
    /// copied so far once per buffer, and `cancel` before each buffer. When the
    /// stream ends the length must be `expected_len`; the file is then renamed to
    /// `staging/<hex>.wav`, not synced (it is proved against its hashes before it is trusted).
    /// On any error the partial stays for [`sweep`](Self::sweep).
    pub fn stage(
        &self,
        src: impl Read + Send,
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
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&partial)
            .map_err(|source| StageError::Write {
                path: partial.clone(),
                source,
            })?;
        let copied = copy_hashed(
            &*self.clock,
            src,
            &mut file,
            expected_len,
            cancel,
            progress,
            &partial,
        )?;
        drop(file);

        let path = self
            .layout
            .staging()
            .join(format!("{}.wav", copied.content_hash.hex()));
        fs::rename(&partial, &path).map_err(|source| StageError::Write {
            path: path.clone(),
            source,
        })?;
        Ok(Staged {
            path,
            content_hash: copied.content_hash,
            pcm_hash: copied.pcm_hash,
            head_sha256: copied.head_sha256,
            tail_sha256: copied.tail_sha256,
            bytes: copied.bytes,
            timings: vec![copied.timing],
        })
    }

    /// Encode the staged WAV and put the take in `takes/`.
    ///
    /// A FLAC that passed every check becomes the take (`takes/<flac hex>.flac`, encoded from
    /// the WAV). A file the encoder refuses, or whose audio cannot be hashed (then `flac` is not
    /// run), is kept as it is: the staged WAV is moved to `takes/<wav hex>.wav`, and the refusal
    /// is in the take's info. The audio's hash is the one taken while copying, or, for a WAV the
    /// streaming hash does not take (`data` before `fmt `), read from the file. The encoder is
    /// given the hashes taken of the copy, and proves the FLAC against them; a staged WAV that
    /// is not that copy any more is refused by them and then by the second hashing of the kept
    /// WAV ([`StoreError::CopyMismatch`]).
    pub fn store(&self, staged: &Staged) -> Result<StoredTake, StoreError> {
        let identity = staged
            .pcm_hash
            .clone()
            .map_or_else(|| pcm_hash(&staged.path), Ok);
        let pcm_hash = match identity {
            Ok(hash) => hash,
            Err(e) => {
                let refusal = Refusal::from(&e);
                return self.keep_wav(staged, refusal, None, Vec::new(), None);
            }
        };
        let known = KnownSource {
            content_hash: staged.content_hash.clone(),
            pcm_hash: pcm_hash.clone(),
            bytes: staged.bytes,
        };
        let phases = PhaseClock::new(&*self.clock);
        let encoded = self.encoder.encode_known_observed(
            &staged.path,
            &self.layout.staging(),
            known,
            &phases,
        );
        match encoded {
            Ok(verified) => {
                let timings = phases.timings(staged.bytes, Some(verified.flac_bytes));
                self.promote_flac(staged, verified, timings, phases.encode_budget())
            }
            Err(EncodeError::Refused(refusal)) => {
                let timings = phases.timings(staged.bytes, None);
                self.keep_wav(
                    staged,
                    refusal,
                    Some(pcm_hash),
                    timings,
                    phases.encode_budget(),
                )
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
        budget: Option<CpuBudget>,
    ) -> Result<StoredTake, StoreError> {
        // The FLAC rebuilt the staged WAV to the hash taken of the copy (it was given as known),
        // so the WAV it came from is that copy.
        debug_assert_eq!(
            ContentHash::from(staged.content_hash.clone()),
            verified.source_content_hash
        );
        let take =
            CanonicalHash::try_from(verified.flac_content_hash).map_err(|e| StoreError::Io {
                what: "the hash of the encoder's FLAC".to_string(),
                source: io::Error::other(e),
            })?;
        // From the FLAC, whose STREAMINFO check 5.1 proved equal to the WAV's header: no read of
        // the WAV, which is not trusted.
        let (format, frames) = self.format_of(&verified.flac_path)?;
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
            budget,
        })
    }

    /// The encoder refused the WAV: it is the take as it is.
    ///
    /// No recording is lost for being unusual: if its audio cannot be identified either, the WAV
    /// is still the take, with no hash, format or length, and the refusal says both reasons.
    /// `identity` is the audio's hash; with none, `refusal` is the reason.
    fn keep_wav(
        &self,
        staged: &Staged,
        refusal: Refusal,
        identity: Option<PcmHash>,
        mut timings: Vec<PhaseTiming>,
        budget: Option<CpuBudget>,
    ) -> Result<StoredTake, StoreError> {
        // The file's name is its hash, as for a FLAC (whose rebuild is proved against the stage
        // hash): read it again so that what is named by the stage hash is what is kept, and sync
        // it, as staging is not synced and this is its only way into `takes/`. A copy that was
        // damaged also comes here, as the encoder refused what it made of it.
        let (read_back, hash_staged) = self.measure("hash_staged", Some(staged.bytes), || {
            content_hash(&staged.path)
        });
        let read_back = read_back.map_err(io_at(&staged.path, "cannot read"))?;
        timings.push(hash_staged);
        if read_back != staged.content_hash {
            return Err(StoreError::CopyMismatch {
                staged: staged.content_hash.clone(),
                read: read_back.into(),
            });
        }
        let (synced, sync) = self.measure("sync_wav", Some(staged.bytes), || {
            File::open(&staged.path).and_then(|wav| wav.sync_all())
        });
        synced.map_err(io_at(&staged.path, "cannot sync"))?;
        timings.push(sync);
        // The audio's hash is known already (taken while copying, or read for `store`), and the
        // file is the copy now that it has been hashed again: only its header is read here.
        let (identified, identify) = self.measure("identify", None, || {
            // No hash: `refusal` is the reason, and says it already.
            let hash = identity.ok_or_else(String::new)?;
            self.format_of(&staged.path)
                .map(|(format, frames)| (hash, format, frames))
                .map_err(|e| format!(": {e}"))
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
                format!("{refusal}; audio not identifiable{cause}"),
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
            budget,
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

/// What a copy learned of the bytes it moved.
struct Copied {
    content_hash: CanonicalHash,
    pcm_hash: Option<PcmHash>,
    head_sha256: String,
    tail_sha256: String,
    bytes: u64,
    timing: PhaseTiming,
}

/// The copy of [`TakeStore::stage`], into any writer: `src` (read ahead by a thread) is
/// written to `dst` and hashed, in one pass. `partial` is only the name a write error carries.
fn copy_hashed(
    clock: &dyn Clock,
    src: impl Read + Send,
    dst: &mut impl Write,
    expected_len: u64,
    cancel: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
    partial: &Path,
) -> Result<Copied, StageError> {
    let write_error = |source| StageError::Write {
        path: partial.to_path_buf(),
        source,
    };
    // One byte more than expected is enough to tell a file that grew, and no more is read of
    // one that is still being written.
    let src = src.take(expected_len.saturating_add(1));
    let mut whole = Sha256::new();
    let mut audio = WavPcmStreamHasher::new();
    let mut head = Sha256::new();
    let mut head_len = 0;
    let mut tail: Vec<u8> = Vec::new();
    let mut copied = 0u64;
    let copy_started = clock.elapsed();
    // The read waits on the card, the rest on this machine: they run side by side, so the
    // copy goes at the speed of the slower and not at that of the two in turn.
    thread::scope(|scope| {
        let (filled_tx, filled) = mpsc::sync_channel::<io::Result<Vec<u8>>>(2);
        let (spent_tx, spent) = mpsc::channel::<Vec<u8>>();
        thread::Builder::new()
            .name("take-store-read".to_string())
            .spawn_scoped(scope, move || read_ahead(src, &filled_tx, &spent))
            // No thread to read with is this machine's doing, not the card's.
            .map_err(write_error)?;
        // Returning drops `filled`, which ends the reader (its `send` fails): the scope
        // joins it afterwards.
        loop {
            if cancel() {
                return Err(StageError::Cancelled);
            }
            let Ok(chunk) = filled.recv() else {
                break;
            };
            let chunk = chunk.map_err(StageError::Read)?;
            dst.write_all(&chunk).map_err(write_error)?;
            whole.update(&chunk);
            audio.update(&chunk);
            let in_head = chunk.len().min(MIB - head_len);
            head.update(&chunk[..in_head]);
            head_len += in_head;
            keep_last_mib(&mut tail, &chunk);
            copied += chunk.len() as u64;
            progress(copied);
            // The reader may have ended, at the end of the stream: then it wants no buffer.
            let _ = spent_tx.send(chunk);
        }
        Ok(())
    })?;
    let timing = PhaseTiming {
        phase: "copy",
        elapsed: clock.elapsed().saturating_sub(copy_started),
        bytes: Some(copied),
    };
    if copied != expected_len {
        return Err(StageError::LengthMismatch {
            expected: expected_len,
            got: copied,
        });
    }
    Ok(Copied {
        content_hash: CanonicalHash::from_sha256(whole.finalize().into()),
        pcm_hash: audio.finish(),
        head_sha256: hex(head.finalize()),
        tail_sha256: hex(Sha256::digest(&tail)),
        bytes: copied,
        timing,
    })
}

/// The reader of a copy: fill buffers from `src` and send them on, until the end of the stream,
/// an error, or the receiver is gone. Buffers that were spent come back on `spent` to be reused.
fn read_ahead(
    mut src: impl Read,
    filled: &mpsc::SyncSender<io::Result<Vec<u8>>>,
    spent: &mpsc::Receiver<Vec<u8>>,
) {
    loop {
        let mut buffer = spent.try_recv().unwrap_or_default();
        buffer.resize(BUFFER, 0);
        match read_full(&mut src, &mut buffer) {
            Ok(0) => return,
            Ok(read) => {
                buffer.truncate(read);
                if filled.send(Ok(buffer)).is_err() || read < BUFFER {
                    // `read_full` only falls short at the end of the stream.
                    return;
                }
            }
            Err(e) => {
                let _ = filled.send(Err(e));
                return;
            }
        }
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
    tail.extend_from_slice(&chunk[chunk.len().saturating_sub(MIB)..]);
    if tail.len() > MIB {
        tail.drain(..tail.len() - MIB);
    }
}

fn hex(digest: impl AsRef<[u8]>) -> String {
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_fixtures::testkit::{WavBuilder, WavFormat};
    use pretty_assertions::assert_eq;
    use rstest::rstest;
    use std::io::Cursor;
    use tempfile::TempDir;

    fn sha(bytes: &[u8]) -> String {
        hex(Sha256::digest(bytes))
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

    /// The copy of `stage` into memory: its verdict and what it wrote.
    fn copy_mem(
        src: impl Read + Send,
        expected_len: u64,
        cancel: &dyn Fn() -> bool,
        progress: &mut dyn FnMut(u64),
    ) -> (Result<Copied, StageError>, Vec<u8>) {
        let mut out = Cursor::new(Vec::new());
        let result = copy_hashed(
            &RealClock::start(),
            src,
            &mut out,
            expected_len,
            cancel,
            progress,
            Path::new("memory"),
        );
        (result, out.into_inner())
    }

    /// A whole, uncancelled copy of `data` through `src`.
    fn copy_all(src: impl Read + Send, data_len: usize) -> (Copied, Vec<u8>) {
        let (result, written) = copy_mem(src, data_len as u64, &never, &mut |_| {});
        (result.unwrap(), written)
    }

    #[test]
    fn the_copy_hash_is_the_sha256_of_the_source_and_progress_ends_at_the_length() {
        let data = bytes(2 * MIB + 12_345);
        let mut seen = Vec::new();
        let (copied, written) = copy_mem(
            Cursor::new(data.clone()),
            data.len() as u64,
            &never,
            &mut |n| seen.push(n),
        );
        let copied = copied.unwrap();
        assert_eq!(copied.content_hash.hex(), sha(&data));
        assert_eq!(copied.bytes, data.len() as u64);
        assert_eq!(written, data);
        // Progress counts the bytes copied so far, once per buffer, ending at the length.
        assert_eq!(seen, [data.len() as u64]);
    }

    #[test]
    fn staging_names_the_file_by_its_hash_and_leaves_no_partial() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let data = bytes(2 * MIB + 12_345);
        let staged = stage_bytes(&store, &data);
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
    }

    #[test]
    fn progress_is_once_per_4_mib_buffer_and_ends_at_the_length() {
        let data = bytes(9 * MIB + 12_345);
        let mut seen = Vec::new();
        // Whatever size the source gives, the buffers are the reader's 4 MiB.
        let (result, _) = copy_mem(
            Chunked(Cursor::new(data.clone()), 777),
            data.len() as u64,
            &never,
            &mut |n| seen.push(n),
        );
        result.unwrap();
        let buffer = BUFFER as u64;
        assert_eq!(seen, [buffer, 2 * buffer, data.len() as u64]);
    }

    #[rstest]
    fn chunking_makes_no_difference_to_the_copy_or_its_hashes(
        #[values(0, 1, MIB - 1, MIB, MIB + 1, 4 * MIB - 1, 4 * MIB, 4 * MIB + 1, 9 * MIB + 12_345)]
        len: usize,
        #[values(1, 777, MIB, 5 * MIB)] chunk: usize,
    ) {
        let data = bytes(len);
        let (copied, written) = copy_all(Chunked(Cursor::new(data.clone()), chunk), len);
        let mut audio = WavPcmStreamHasher::new();
        audio.update(&data);
        assert_eq!(copied.content_hash.hex(), sha(&data));
        assert_eq!(copied.pcm_hash, audio.finish());
        assert_eq!(copied.head_sha256, sha(&data[..len.min(MIB)]));
        assert_eq!(copied.tail_sha256, sha(&data[len.saturating_sub(MIB)..]));
        assert_eq!(copied.bytes, len as u64);
        assert_eq!(written, data);
    }

    #[rstest]
    fn the_pcm_hash_of_a_wav_is_the_same_whatever_the_chunking(
        #[values(1, 777, MIB, 5 * MIB)] chunk: usize,
    ) {
        // A little over 9 MiB of audio.
        let wav = dr40x(1_572_864 + 2_057);
        let (copied, _) = copy_all(Chunked(Cursor::new(wav.clone()), chunk), wav.len());
        let (whole, _) = copy_all(Cursor::new(wav.clone()), wav.len());
        assert!(copied.pcm_hash.is_some());
        assert_eq!(copied.pcm_hash, whole.pcm_hash);
        assert_eq!(copied.content_hash.hex(), sha(&wav));
    }

    #[test]
    fn the_pcm_hash_taken_while_copying_is_the_one_read_from_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let wav = dr40x(1_572_864 + 2_057);
        let staged = stage_bytes(&store, &wav);
        assert_eq!(staged.pcm_hash, Some(pcm_hash(&staged.path).unwrap()));
    }

    /// Gives its data, then fails.
    struct FailsAfter(Cursor<Vec<u8>>);

    impl Read for FailsAfter {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.read(buf)? {
                0 => Err(io::Error::other("card pulled")),
                n => Ok(n),
            }
        }
    }

    #[test]
    fn a_read_that_fails_after_some_buffers_is_a_read_error_after_their_progress() {
        for buffers in [0, 1, 2] {
            let data = bytes(buffers * BUFFER);
            let mut seen = Vec::new();
            let (result, written) = copy_mem(
                FailsAfter(Cursor::new(data.clone())),
                10 * MIB as u64,
                &never,
                &mut |n| seen.push(n),
            );
            let error = result.err().unwrap();
            assert!(matches!(error, StageError::Read(_)), "{buffers}: {error:?}");
            let want: Vec<u64> = (1..=buffers).map(|i| (i * BUFFER) as u64).collect();
            assert_eq!(seen, want, "{buffers}");
            assert_eq!(written, data, "{buffers}");
        }
    }

    #[test]
    fn a_read_that_fails_leaves_the_partial_for_the_sweep() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        for buffers in [0, 1, 2] {
            let data = bytes(buffers * BUFFER);
            let error = store
                .stage(
                    FailsAfter(Cursor::new(data)),
                    10 * MIB as u64,
                    &never,
                    &mut |_| {},
                )
                .unwrap_err();
            assert!(matches!(error, StageError::Read(_)), "{buffers}: {error:?}");
        }
        // `stage` returned, so the reader ended; what it left is partials, for the sweep.
        let left = names(&store.layout().staging());
        assert_eq!(left.len(), 3);
        assert!(left.iter().all(|n| n.ends_with(".partial")), "{left:?}");
        assert_eq!(store.sweep().unwrap(), 3);
    }

    /// Says on `started` that its second `read` has begun, before it reads.
    struct SignalsSecondRead {
        data: Cursor<Vec<u8>>,
        reads: usize,
        started: std::sync::mpsc::Sender<()>,
    }

    impl Read for SignalsSecondRead {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.reads += 1;
            if self.reads == 2 {
                let _ = self.started.send(());
            }
            self.data.read(buf)
        }
    }

    #[test]
    fn the_next_buffer_is_read_while_the_last_one_is_hashed_and_written() {
        let data = bytes(2 * BUFFER);
        let (started, second_read) = std::sync::mpsc::channel();
        let src = SignalsSecondRead {
            data: Cursor::new(data.clone()),
            reads: 0,
            started,
        };
        // Handling buffer 1 (its progress) waits for the second read to have begun. A serial
        // loop only starts that read after the progress call returns, so it would wait for ever:
        // the timeout is only a hang guard. The pipeline's reader starts it on its own.
        let (result, _) = copy_mem(src, data.len() as u64, &never, &mut |n| {
            if n == BUFFER as u64 {
                second_read.recv_timeout(Duration::from_secs(120)).expect(
                    "the read did not start while buffer 1 was handled: no overlap, or a hang",
                );
            }
        });
        assert_eq!(result.unwrap().content_hash.hex(), sha(&data));
    }

    #[test]
    fn head_and_tail_hash_the_first_and_last_mib() {
        let big = bytes(3 * MIB + 777);
        let (copied, _) = copy_all(Cursor::new(big.clone()), big.len());
        assert_eq!(copied.head_sha256, sha(&big[..MIB]));
        assert_eq!(copied.tail_sha256, sha(&big[big.len() - MIB..]));

        // Exactly one MiB, and one byte over: the tail window slides, the head stays.
        for len in [MIB, MIB + 1, 2 * MIB] {
            let data = bytes(len);
            let (copied, _) = copy_all(Cursor::new(data.clone()), len);
            assert_eq!(copied.head_sha256, sha(&data[..MIB]), "{len}");
            assert_eq!(copied.tail_sha256, sha(&data[len - MIB..]), "{len}");
        }
    }

    #[test]
    fn a_file_shorter_than_a_mib_is_its_own_head_and_tail() {
        let small = bytes(1000);
        let (copied, _) = copy_all(Cursor::new(small.clone()), small.len());
        assert_eq!(copied.head_sha256, sha(&small));
        assert_eq!(copied.tail_sha256, sha(&small));
        assert_eq!(copied.content_hash.hex(), sha(&small));

        let (empty, _) = copy_all(Cursor::new(Vec::new()), 0);
        assert_eq!(empty.bytes, 0);
        assert_eq!(empty.content_hash.hex(), sha(&[]));
    }

    #[test]
    fn a_source_of_the_wrong_length_is_not_copied_whole() {
        let data = bytes(5000);
        for expected in [4999, 5001] {
            let (result, _) = copy_mem(Cursor::new(data.clone()), expected, &never, &mut |_| {});
            let error = result.err().unwrap();
            assert!(
                matches!(error, StageError::LengthMismatch { expected: e, got } if e == expected && got == 5000.min(expected + 1)),
                "{error:?}"
            );
        }
    }

    #[test]
    fn a_source_of_the_wrong_length_is_not_staged() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let data = bytes(5000);
        let error = store
            .stage(Cursor::new(data), 4999, &never, &mut |_| {})
            .unwrap_err();
        assert!(
            matches!(error, StageError::LengthMismatch { .. }),
            "{error:?}"
        );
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
        let (result, _) = copy_mem(Broken, 10, &never, &mut |_| {});
        let error = result.err().unwrap();
        assert!(matches!(error, StageError::Read(_)), "{error:?}");
    }

    #[test]
    fn a_write_that_fails_is_a_write_error_naming_the_partial() {
        // A slice with no room left: its `write_all` fails with `WriteZero`.
        let mut full: &mut [u8] = &mut [];
        let data = bytes(1000);
        let mut calls = 0;
        let result = copy_hashed(
            &RealClock::start(),
            Cursor::new(data.clone()),
            &mut full,
            data.len() as u64,
            &never,
            &mut |_| calls += 1,
            Path::new("p"),
        );
        let error = result.err().unwrap();
        assert!(
            matches!(&error, StageError::Write { path, source }
                if path == Path::new("p") && source.kind() == io::ErrorKind::WriteZero),
            "{error:?}"
        );
        assert_eq!(calls, 0, "no progress for bytes that were not written");
    }

    #[test]
    fn cancel_is_checked_per_buffer() {
        let data = bytes(9 * MIB);
        let copied = std::cell::Cell::new(0u64);
        let cancel = || copied.get() >= BUFFER as u64;
        let (result, written) = copy_mem(
            Cursor::new(data.clone()),
            data.len() as u64,
            &cancel,
            &mut |n| copied.set(n),
        );
        assert!(matches!(result.err(), Some(StageError::Cancelled)));
        assert_eq!(copied.get(), BUFFER as u64, "stopped after one buffer");
        assert_eq!(written, data[..BUFFER]);
    }

    #[test]
    fn cancel_leaves_the_partial_for_the_sweep() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let data = bytes(9 * MIB);
        let copied = std::cell::Cell::new(0u64);
        let cancel = || copied.get() >= BUFFER as u64;
        let error = store
            .stage(
                Cursor::new(data.clone()),
                data.len() as u64,
                &cancel,
                &mut |n| copied.set(n),
            )
            .unwrap_err();
        assert!(matches!(error, StageError::Cancelled), "{error:?}");
        assert_eq!(copied.get(), BUFFER as u64, "stopped after one buffer");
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
    fn a_flac_take_says_the_budget_its_encode_ran_with() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let taken = store.store(&stage_bytes(&store, &dr40x(2_000))).unwrap();
        assert_eq!(taken.budget, Some(CpuBudget::Quiet));

        let full = CpuBudget::full();
        let dir = tempfile::tempdir().unwrap();
        let store = open_with(&dir, Encoder::new().with_budget(move || full));
        let taken = store.store(&stage_bytes(&store, &dr40x(2_000))).unwrap();
        assert_eq!(taken.budget, Some(full));
    }

    #[test]
    fn a_wav_kept_because_the_checks_refused_the_flac_still_has_the_budget_of_its_encode() {
        // The audio hash taken of the copy is another file's: the encoder is asked (the budget
        // is decided), and its checks refuse the FLAC as not the audio that was hashed.
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let mut staged = stage_bytes(&store, &dr40x(2_000));
        let other = stage_bytes(&store, &dr40x(3_000));
        staged.pcm_hash = other.pcm_hash.clone();
        let taken = store.store(&staged).unwrap();
        assert_eq!(taken.stored, StoredAs::Wav);
        assert!(taken.info.refusal.is_some());
        assert_eq!(taken.budget, Some(CpuBudget::Quiet));
    }

    #[test]
    fn a_wav_kept_before_the_encoder_was_asked_has_no_budget() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        // Refused by depth while its header is read: before the budget is asked.
        let wav = WavBuilder::new().bits(32).frames(2_000).build();
        assert_eq!(
            store.store(&stage_bytes(&store, &wav)).unwrap().budget,
            None
        );
        // No audio hash: the encoder is not run at all.
        let staged = stage_bytes(&store, b"not a wav file at all");
        assert_eq!(store.store(&staged).unwrap().budget, None);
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
        // Both facts, the cause once: the refusal states it, the note says what it means.
        assert!(refusal.ends_with("; audio not identifiable"), "{refusal}");
        assert_eq!(refusal.matches("float").count(), 1, "{refusal}");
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
        open_with_ticking(dir, Encoder::new())
    }

    fn open_with_ticking(dir: &TempDir, encoder: Encoder) -> TakeStore {
        open_with(dir, encoder)
            .with_clock(Arc::new(retry::FakeClock::ticking(Duration::from_secs(2))))
    }

    /// A reader that gives at most this many bytes at a time.
    struct Chunked<R>(R, usize);

    impl<R: Read> Read for Chunked<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let len = buf.len().min(self.1);
            self.0.read(&mut buf[..len])
        }
    }

    fn phase_names(timings: &[PhaseTiming]) -> Vec<&'static str> {
        timings.iter().map(|t| t.phase).collect()
    }

    #[test]
    fn a_copy_reports_its_copy_on_the_injected_clock_and_is_not_synced() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_ticking(&dir);
        let staged = stage_bytes(&store, &bytes(3_000_000));
        assert_eq!(
            staged.timings,
            [PhaseTiming {
                phase: "copy",
                elapsed: Duration::from_secs(2),
                bytes: Some(3_000_000)
            }]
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
                "tag_facts_source",
                "encode",
                "tag",
                "stream_info",
                "pcm_hash_flac",
                "rebuild",
                "hash_rebuilt",
                "hash_flac",
                "check_tags",
                "sync_flac",
                "promote",
            ]
        );
        // A phase that runs on its own is its two reads of the clock. The four that run in
        // parallel interleave their reads, so what they took is not fixed here (the
        // `PhaseClock` test times overlapping phases by hand).
        for timing in &taken.timings {
            if !Phase::name_runs_in_parallel(timing.phase) {
                assert_eq!(timing.elapsed, Duration::from_secs(2), "{}", timing.phase);
            }
        }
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
            [
                "read_source",
                "hash_staged",
                "sync_wav",
                "identify",
                "promote"
            ]
        );
        assert_eq!(taken.timings[1].bytes, Some(staged.bytes));
        assert_eq!(taken.timings[2].bytes, Some(staged.bytes));
    }

    #[test]
    fn overlapping_phases_are_each_timed_from_their_own_start_to_their_own_end() {
        // A clock that moves a second at every read, and the reads in a fixed interleaving.
        let clock = retry::FakeClock::ticking(Duration::from_secs(1));
        let phases = PhaseClock::new(&clock);
        phases.started(Phase::PcmHashFlac); // 0
        phases.started(Phase::Rebuild); // 1
        phases.finished(Phase::Rebuild, None); // 2
        phases.started(Phase::HashRebuilt); // 3
        phases.started(Phase::HashFlac); // 4
        phases.finished(Phase::PcmHashFlac, None); // 5
        phases.finished(Phase::HashFlac, None); // 6
        phases.finished(Phase::HashRebuilt, None); // 7
        let seconds = |timings: &[PhaseTiming]| -> Vec<(&'static str, u64)> {
            timings
                .iter()
                .map(|t| (t.phase, t.elapsed.as_secs()))
                .collect()
        };
        // In the order of `Phase`, whatever the order they ended in.
        assert_eq!(
            seconds(&phases.timings(1000, Some(10))),
            [
                ("pcm_hash_flac", 5),
                ("rebuild", 1),
                ("hash_rebuilt", 4),
                ("hash_flac", 2),
            ]
        );
        assert_eq!(
            phases
                .timings(1000, Some(10))
                .iter()
                .map(|t| t.bytes)
                .collect::<Vec<_>>(),
            [Some(10), Some(1000), Some(1000), Some(10)]
        );
    }

    #[test]
    fn a_file_whose_audio_cannot_be_hashed_goes_straight_to_a_kept_wav_without_flac() {
        // No flac to run: a store that tried would fail with an environment error.
        let dir = tempfile::tempdir().unwrap();
        let store = open_with_ticking(&dir, Encoder::with_flac_binary("/nonexistent/flac"));
        let staged = stage_bytes(&store, b"not a wav file at all");
        assert_eq!(staged.pcm_hash, None);
        let taken = store.store(&staged).unwrap();
        assert_eq!(taken.stored, StoredAs::Wav);
        // No `read_source`: the encoder was not asked.
        assert_eq!(
            phase_names(&taken.timings),
            ["hash_staged", "sync_wav", "identify", "promote"]
        );
        // The reason is the one the encoder gives for a file it cannot read.
        let refusal = taken.info.refusal.as_deref().unwrap();
        assert!(
            refusal.starts_with("the source cannot be read as AIFF or WAV"),
            "{refusal}"
        );
    }

    #[test]
    fn a_wav_the_streaming_hash_cannot_take_is_hashed_from_the_file_and_given_to_the_encoder() {
        // `data` before `fmt `: not hashable as it is copied, but a valid WAV for the file hash.
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let wav = dr40x(2_000);
        let (head, rest) = wav.split_at(12);
        let (fmt, data) = rest.split_at(24);
        let swapped = [head, data, fmt].concat();
        let staged = stage_bytes(&store, &swapped);
        assert_eq!(staged.pcm_hash, None);
        let taken = store.store(&staged).unwrap();
        // The encoder ran: the audio's hash came from the file, not from a refusal to hash it.
        let names = phase_names(&taken.timings);
        assert_eq!(names[..3], ["read_source", "tag_facts_source", "encode"]);
        let want = audio_hash::pcm_hash_reader(Cursor::new(&swapped)).unwrap();
        assert_eq!(taken.info.pcm_hash, Some(want));
        // What flac 1.5 does with it, observed: it refuses the layout ("data" chunk before "fmt
        // "), so the WAV is kept, identified, with the encoder's refusal. A libFLAC that takes
        // it turns this into a FLAC: then this test is to be updated, not worked around.
        assert_eq!(taken.stored, StoredAs::Wav);
        let refusal = taken.info.refusal.as_deref().unwrap();
        assert!(refusal.starts_with("the encoder failed"), "{refusal}");
        assert!(
            refusal.contains(r#""data" chunk before "fmt " chunk"#),
            "{refusal}"
        );
        assert!(!refusal.contains("audio not identifiable"), "{refusal}");
    }

    #[test]
    fn a_wav_is_staged_with_the_pcm_hash_of_its_audio_and_a_non_wav_without() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let wav = dr40x(3_000);
        let staged = stage_bytes(&store, &wav);
        assert_eq!(staged.pcm_hash, Some(pcm_hash(&staged.path).unwrap()));
        // Hashed to the end whatever the pieces it came in.
        let in_pieces = store
            .stage(
                Chunked(Cursor::new(wav.clone()), 777),
                wav.len() as u64,
                &never,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(in_pieces.pcm_hash, staged.pcm_hash);
        assert_eq!(stage_bytes(&store, &bytes(5_000)).pcm_hash, None);
    }

    #[test]
    fn a_copy_damaged_outside_its_audio_is_a_copy_mismatch_and_no_take_is_made() {
        // The audio is intact (the PcmHash matches), the trailing chunk is not: only the
        // rebuild can tell, and the WAV the encoder refused must not become a take.
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let wav = WavBuilder::new()
            .rate(96_000)
            .bits(24)
            .frames(3_000)
            .trailing_chunk(b"cue ", vec![0u8; 28])
            .build();
        let staged = stage_bytes(&store, &wav);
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

    #[test]
    fn a_copy_whose_header_is_damaged_is_a_copy_mismatch_and_no_wav_take_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let staged = stage_bytes(&store, &dr40x(3_000));
        let mut damaged = fs::read(&staged.path).unwrap();
        damaged[0] = b'X';
        fs::write(&staged.path, damaged).unwrap();
        let error = store.store(&staged).unwrap_err();
        assert!(
            matches!(error, StoreError::CopyMismatch { .. }),
            "{error:?}"
        );
        assert_eq!(names(&store.layout().takes()), Vec::<String>::new());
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
