//! What `mdma upload --dry-run` does (ADR-046 S2): scan a folder, a file or a ZIP, hash
//! every audio file, ask the node which of them it already has (`KnownFiles`), and say what
//! an upload would do.
//!
//! The hashes are kept in a cache in the OS cache directory, keyed by (path, size,
//! modification time) and holding paths and hashes only, never audio or tags. What is said
//! while hashing is the shared `recordings_view` words (speed, time left) on the terminal
//! the import uses.

use crate::ctx::Ctx;
use crate::import_view::{LiveKey, Output, Terminal};
use crate::transfer::UploadInput;
use color_eyre::eyre::{bail, eyre};
use color_eyre::Result;
use hicli::Success;
use inbox_utils::{is_audio_file, is_ingestible_audio};
use library_ipc_client::{
    AudioHash, CanonicalHash, ContentHash, FileIdentity, FileMatch, InboxPath, MatchTier,
    TrackState, MAX_KNOWN_FILES,
};
use mdma_client::LibraryBackend;
use recordings_view::duration::{duration_text, Precision};
use recordings_view::rate_text;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, UNIX_EPOCH};
use storage_primitives::ByteSize;
use track_formatter::short_hash;

/// Hashing is bound by the disk, so a few readers are enough.
const HASH_WORKERS: usize = 4;

/// How often a terminal's progress line is rewritten.
const REDRAW: Duration = Duration::from_millis(200);

// ---------------------------------------------------------------------------------------------
// Scanning

/// An audio file to upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScanFile {
    pub(crate) path: PathBuf,
    /// What the file is called in the report: `<folder>/<path inside it>`.
    pub(crate) name: String,
    pub(crate) size: u64,
    /// When the file was last changed, in ns since the epoch, if the file system says.
    pub(crate) mtime_ns: Option<u64>,
}

/// What a scan found.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Scan {
    /// What was scanned: the canonical folder (or file).
    pub(crate) root: PathBuf,
    /// Ingestible audio, in name order.
    pub(crate) files: Vec<ScanFile>,
    /// What was left out, with why: a name the inbox cannot hold (not UTF-8, not an
    /// `InboxPath`), a tree deeper than `InboxPath::MAX_DEPTH`, or audio the library does
    /// not take.
    pub(crate) unsupported: Vec<(String, String)>,
    /// Folders and files that could not be read, with why.
    pub(crate) unreadable: Vec<(String, String)>,
}

impl Scan {
    pub(crate) fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

fn mtime_ns(meta: &std::fs::Metadata) -> Option<u64> {
    let since_epoch = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(since_epoch.as_nanos()).ok()
}

/// Every ingestible audio file under `root`, called `<label>/<path inside root>`.
///
/// Hidden files and folders (a leading dot: `.DS_Store`, `._x`) are skipped without a
/// word, as the inbox cannot hold them, and so is everything that is no audio. A file
/// whose name is not an `InboxPath` (not UTF-8, in a tree deeper than
/// `InboxPath::MAX_DEPTH`) is reported as unsupported, and a folder that deep is not read.
/// Links to folders are not followed; a link to a file is the file, kept by the path of the
/// link.
pub(crate) fn scan_folder(root: &Path, label: &str) -> Scan {
    let mut scan = Scan {
        root: root.to_path_buf(),
        ..Scan::default()
    };
    visit(root, label, &mut scan);
    scan.files.sort_by(|a, b| a.name.cmp(&b.name));
    scan.unsupported.sort();
    scan
}

fn visit(dir: &Path, prefix: &str, scan: &mut Scan) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            scan.unreadable.push((prefix.to_string(), e.to_string()));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                scan.unreadable.push((prefix.to_string(), e.to_string()));
                continue;
            }
        };
        let path = entry.path();
        let Some(file_name) = entry.file_name().to_str().map(str::to_owned) else {
            scan.unsupported.push((
                format!("{prefix}/{}", entry.file_name().to_string_lossy()),
                "the name is not UTF-8".to_string(),
            ));
            continue;
        };
        if file_name.starts_with('.') {
            continue;
        }
        let name = format!("{prefix}/{file_name}");
        let Ok(kind) = entry.file_type() else {
            scan.unreadable
                .push((name, "cannot tell what it is".into()));
            continue;
        };
        if kind.is_dir() {
            if name.matches('/').count() >= InboxPath::MAX_DEPTH {
                scan.unsupported.push((
                    name,
                    format!("more than {} folders deep", InboxPath::MAX_DEPTH),
                ));
            } else {
                visit(&path, &name, scan);
            }
            continue;
        }
        // A link to a file counts as the file; a link to a folder is left alone.
        let meta = match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => continue,
            Err(e) => {
                scan.unreadable.push((name, e.to_string()));
                continue;
            }
        };
        if is_ingestible_audio(&path) {
            // What the inbox will call it: the one rule the node applies too.
            if let Err(e) = InboxPath::new(&name) {
                scan.unsupported.push((name, e.to_string()));
                continue;
            }
            scan.files.push(ScanFile {
                size: meta.len(),
                mtime_ns: mtime_ns(&meta),
                path,
                name,
            });
        } else if is_audio_file(&path) {
            scan.unsupported
                .push((name, "not a format the library takes".to_string()));
        }
    }
}

/// What a scan of an input found, and what keeps it in place while it is hashed.
pub(crate) struct Scanned {
    pub(crate) scan: Scan,
    /// Whether the files are the user's own, and so worth keeping hashes for: those a ZIP
    /// unpacked to are temporary.
    pub(crate) cacheable: bool,
    /// The folder a ZIP was unpacked into, removed when this is dropped.
    _scratch: Option<tempfile::TempDir>,
}

/// A folder for unpacking a ZIP into: inside `base` when there is one (a ZIP of a whole
/// library does not fit in a temp dir on tmpfs), else wherever the system puts temp files.
pub(crate) fn scratch_dir(base: Option<&Path>) -> std::io::Result<tempfile::TempDir> {
    match base {
        Some(base) => {
            std::fs::create_dir_all(base)?;
            tempfile::Builder::new().prefix("unzip-").tempdir_in(base)
        }
        None => tempfile::tempdir(),
    }
}

/// Where a ZIP is unpacked: `<cache dir>/mdma`.
pub(crate) fn default_scratch_base() -> Option<PathBuf> {
    dirs::cache_dir().map(|dir| dir.join("mdma"))
}

/// What `input` at `path` holds. A ZIP is unpacked first, into a folder inside
/// `scratch_base`, flat (as the console does: only the audio, by file name).
pub(crate) fn scan_input(
    path: &Path,
    input: UploadInput,
    scratch_base: Option<&Path>,
) -> Result<Scanned> {
    use inbox_utils::Upload;
    let path = path.canonicalize()?;
    let name_of = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    match input {
        UploadInput::Folder => Ok(Scanned {
            scan: scan_folder(&path, &name_of(&path)),
            cacheable: true,
            _scratch: None,
        }),
        UploadInput::File(Upload::Audio(_)) => {
            let meta = std::fs::metadata(&path)?;
            let name = name_of(&path);
            let mut scan = Scan {
                root: path.clone(),
                ..Scan::default()
            };
            // as the walk checks every file: what the inbox will call it
            match InboxPath::new(&name) {
                Ok(_) => scan.files.push(ScanFile {
                    size: meta.len(),
                    mtime_ns: mtime_ns(&meta),
                    name,
                    path,
                }),
                Err(e) => scan.unsupported.push((name, e.to_string())),
            }
            Ok(Scanned {
                scan,
                cacheable: true,
                _scratch: None,
            })
        }
        UploadInput::File(Upload::Zip) => {
            let label = path
                .file_stem()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let scratch = scratch_dir(scratch_base)?;
            inbox_utils::extract_zip(&path, scratch.path())?;
            Ok(Scanned {
                scan: scan_folder(scratch.path(), &label),
                cacheable: false,
                _scratch: Some(scratch),
            })
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Hashes and their cache

/// What the node is asked about a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hashes {
    pub(crate) content: ContentHash,
    /// `None` when the file has no audio payload the AudioHash can find (it is still
    /// matched by its content).
    pub(crate) audio: Option<AudioHash>,
}

/// The hashes of the file at `path`, from one read of it.
pub(crate) fn hash_file(path: &Path) -> std::io::Result<Hashes> {
    let (content, audio) = audio_hash::hashes(path)?;
    Ok(Hashes {
        content: ContentHash::from(content),
        audio: audio.ok(),
    })
}

const CACHE_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    entries: BTreeMap<String, CacheEntry>,
}

/// What is known of a file as it was: hashes with their version prefix, never audio.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheEntry {
    size: u64,
    mtime_ns: u64,
    content: String,
    audio: Option<String>,
}

/// The hashes computed for files before, in a file in the OS cache directory.
///
/// An entry holds for a file only while its path, size and modification time are the same.
/// A cache that cannot be read is empty, and is written anew.
pub(crate) struct HashCache {
    entries: BTreeMap<String, CacheEntry>,
    /// Where to save; `None` for a cache that is not kept.
    file: Option<PathBuf>,
    changed: bool,
}

impl HashCache {
    /// `<cache dir>/mdma/upload-hashes.json`, if the system has a cache directory.
    pub(crate) fn default_file() -> Option<PathBuf> {
        dirs::cache_dir().map(|dir| dir.join("mdma").join("upload-hashes.json"))
    }

    /// The cache saved in `file`: empty when there is none, or it cannot be read, or it
    /// was written by another version. `None` is a cache that is never saved.
    pub(crate) fn load(file: Option<PathBuf>) -> Self {
        let entries = file
            .as_deref()
            .and_then(|f| std::fs::read(f).ok())
            .and_then(|bytes| serde_json::from_slice::<CacheFile>(&bytes).ok())
            .filter(|cache| cache.version == CACHE_VERSION)
            .map(|cache| cache.entries)
            .unwrap_or_default();
        Self {
            entries,
            file,
            changed: false,
        }
    }

    fn key(file: &ScanFile) -> String {
        file.path.to_string_lossy().into_owned()
    }

    /// The hashes of `file`, if it is the file they were computed for.
    pub(crate) fn get(&self, file: &ScanFile) -> Option<Hashes> {
        let entry = self.entries.get(&Self::key(file))?;
        if entry.size != file.size || Some(entry.mtime_ns) != file.mtime_ns {
            return None;
        }
        // A value that is no hash (a damaged cache) is a miss, never a wrong answer.
        let content = ContentHash::from(
            CanonicalHash::try_from(ContentHash::new(entry.content.clone())).ok()?,
        );
        let audio = match &entry.audio {
            Some(text) => Some(text.parse::<AudioHash>().ok()?),
            None => None,
        };
        Some(Hashes { content, audio })
    }

    /// Remember the hashes of `file`, unless there is no telling when it changes.
    pub(crate) fn put(&mut self, file: &ScanFile, hashes: &Hashes) {
        let Some(mtime_ns) = file.mtime_ns else {
            return;
        };
        self.entries.insert(
            Self::key(file),
            CacheEntry {
                size: file.size,
                mtime_ns,
                content: hashes.content.as_str().to_owned(),
                audio: hashes.audio.as_ref().map(|a| a.as_str().to_owned()),
            },
        );
        self.changed = true;
    }

    /// Forget the files under `root` that this scan (`seen`) did not find: deleted, moved,
    /// or hidden since. What lies outside `root` stays, so a drive that is unplugged keeps
    /// its hashes for when it is back.
    pub(crate) fn forget_unseen_under(&mut self, root: &Path, seen: &[ScanFile]) {
        let seen: HashSet<String> = seen.iter().map(Self::key).collect();
        let before = self.entries.len();
        self.entries
            .retain(|path, _| !Path::new(path).starts_with(root) || seen.contains(path));
        self.changed |= self.entries.len() != before;
    }

    /// Write the cache (when anything changed) in one step: a file beside it, readable by
    /// its owner only, is renamed over it.
    pub(crate) fn save(&mut self) -> std::io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let Some(file) = &self.file else {
            return Ok(());
        };
        if !self.changed {
            return Ok(());
        }
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_vec(&CacheFile {
            version: CACHE_VERSION,
            entries: self.entries.clone(),
        })
        .map_err(std::io::Error::other)?;
        let mut partial = file.clone().into_os_string();
        partial.push(format!(".{}.tmp", std::process::id()));
        let partial = PathBuf::from(partial);
        let _ = std::fs::remove_file(&partial);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&partial)?
            .write_all(&text)
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&partial);
            })?;
        std::fs::rename(&partial, file).inspect_err(|_| {
            let _ = std::fs::remove_file(&partial);
        })?;
        self.changed = false;
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Hashing

/// How far the hashing is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct HashProgress {
    pub(crate) files_done: usize,
    pub(crate) files_total: usize,
    /// Bytes of the files done, those taken from the cache included.
    pub(crate) bytes_done: u64,
    pub(crate) bytes_total: u64,
    /// Bytes actually read, which the speed is of.
    pub(crate) bytes_read: u64,
    pub(crate) cache_hits: usize,
}

/// The hashes of each file, in order, or why a file could not be read.
pub(crate) type HashResults = Vec<std::result::Result<Hashes, String>>;

/// Hash `files` with `workers` readers, taking from `cache` what is known and adding what
/// is computed. `on_progress` is told at the start and after every file.
pub(crate) fn hash_all(
    files: &[ScanFile],
    cache: &mut HashCache,
    workers: usize,
    hasher: &(dyn Fn(&Path) -> std::io::Result<Hashes> + Sync),
    on_progress: &mut dyn FnMut(&HashProgress),
) -> HashResults {
    let mut results: Vec<Option<std::result::Result<Hashes, String>>> = vec![None; files.len()];
    let mut progress = HashProgress {
        files_total: files.len(),
        bytes_total: files.iter().map(|f| f.size).sum(),
        ..HashProgress::default()
    };
    for (slot, file) in results.iter_mut().zip(files) {
        if let Some(hashes) = cache.get(file) {
            *slot = Some(Ok(hashes));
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
            let (sender, next, todo) = (sender.clone(), &next, &todo);
            scope.spawn(move || {
                while let Some(&i) = todo.get(next.fetch_add(1, Ordering::SeqCst)) {
                    let hashed = hasher(&files[i].path).map_err(|e| e.to_string());
                    if sender.send((i, hashed)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        for (i, hashed) in receiver {
            if let Ok(hashes) = &hashed {
                cache.put(&files[i], hashes);
            }
            results[i] = Some(hashed);
            progress.files_done += 1;
            progress.bytes_done += files[i].size;
            progress.bytes_read += files[i].size;
            on_progress(&progress);
        }
    });
    results
        .into_iter()
        .map(|r| r.unwrap_or_else(|| Err("not hashed".to_string())))
        .collect()
}

/// `hashing 12/450 files  1.2 GB / 45.6 GB  85 MB/s  ~7m12s left  (31 from the cache)`.
pub(crate) fn progress_text(progress: &HashProgress, elapsed: Duration) -> String {
    let mut text = format!(
        "hashing {}/{} files  {} / {}",
        progress.files_done,
        progress.files_total,
        ByteSize::new(progress.bytes_done),
        ByteSize::new(progress.bytes_total),
    );
    let seconds = elapsed.as_secs_f64();
    if progress.bytes_read > 0 && seconds >= 1.0 {
        let rate = progress.bytes_read as f64 / seconds;
        text.push_str(&format!("  {}", rate_text(rate)));
        let left = progress.bytes_total.saturating_sub(progress.bytes_done);
        if left > 0 {
            let left_seconds = (left as f64 / rate).ceil() as u64;
            text.push_str(&format!(
                "  ~{} left",
                duration_text(left_seconds, Precision::Minutes)
            ));
        }
    }
    if progress.cache_hits > 0 {
        text.push_str(&format!("  ({} from the cache)", progress.cache_hits));
    }
    text
}

// ---------------------------------------------------------------------------------------------
// Asking the node

/// What the node holds of each of `identities`, asking `ask` for at most `MAX_KNOWN_FILES`
/// at a time.
pub(crate) fn ask_known(
    identities: &[FileIdentity],
    mut ask: impl FnMut(&[FileIdentity]) -> Result<Vec<FileMatch>>,
) -> Result<Vec<FileMatch>> {
    let mut matches = Vec::with_capacity(identities.len());
    for batch in identities.chunks(MAX_KNOWN_FILES) {
        let answer = ask(batch)?;
        if answer.len() != batch.len() {
            bail!(
                "the node answered {} files for {} asked",
                answer.len(),
                batch.len()
            );
        }
        matches.extend(answer);
    }
    Ok(matches)
}

// ---------------------------------------------------------------------------------------------
// The plan

/// What an upload would do with a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The node has nothing like it: it would be uploaded.
    New,
    /// The node has this very file, or the original it was converted from.
    Have {
        converted: bool,
        entity: ContentHash,
    },
    /// The node has the same audio (under other tags).
    Retagged { by: MatchTier, entity: ContentHash },
    /// The node had it and it is deleted there: skipped.
    Deleted { entity: ContentHash },
    /// The same bytes as an earlier file of this scan, which stands for both.
    SameAsEarlier { first: String },
    /// The file could not be read.
    Unreadable(String),
}

impl Outcome {
    fn of(found: &FileMatch) -> Self {
        match found {
            FileMatch::New => Self::New,
            FileMatch::Known {
                entity,
                state: TrackState::Deleted,
                ..
            } => Self::Deleted {
                entity: entity.clone(),
            },
            FileMatch::Known {
                entity,
                by: MatchTier::Content,
                ..
            } => Self::Have {
                converted: false,
                entity: entity.clone(),
            },
            FileMatch::Known {
                entity,
                by: MatchTier::EncodedFrom,
                ..
            } => Self::Have {
                converted: true,
                entity: entity.clone(),
            },
            FileMatch::Known {
                entity,
                by: by @ (MatchTier::Audio | MatchTier::Pcm),
                ..
            } => Self::Retagged {
                by: *by,
                entity: entity.clone(),
            },
        }
    }
}

/// A file and what an upload would do with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Planned {
    pub(crate) file: ScanFile,
    pub(crate) outcome: Outcome,
}

/// For each file, the earlier file with the same ContentHash, if there is one. Such a
/// file is no news to the node: the earlier one stands for both.
fn earlier_twin(hashed: &HashResults) -> Vec<Option<usize>> {
    let mut first: HashMap<&str, usize> = HashMap::new();
    hashed
        .iter()
        .enumerate()
        .map(|(i, h)| match h {
            Ok(h) => {
                let twin = *first.entry(h.content.as_str()).or_insert(i);
                (twin != i).then_some(twin)
            }
            Err(_) => None,
        })
        .collect()
}

/// The identities to ask the node about: those of the files that could be read, each
/// content once.
pub(crate) fn identities(hashed: &HashResults) -> Vec<FileIdentity> {
    hashed
        .iter()
        .zip(earlier_twin(hashed))
        .filter(|(_, twin)| twin.is_none())
        .filter_map(|(h, _)| h.as_ref().ok())
        .map(|h| FileIdentity {
            content: h.content.clone(),
            audio: h.audio.clone(),
            pcm: None,
        })
        .collect()
}

/// What to do with each file, from the hashes and the node's answer for the identities
/// asked ([`identities`], in order).
pub(crate) fn plan(
    files: Vec<ScanFile>,
    hashed: HashResults,
    matches: Vec<FileMatch>,
) -> Result<Vec<Planned>> {
    let twins = earlier_twin(&hashed);
    let names: Vec<String> = files.iter().map(|f| f.name.clone()).collect();
    let mut matches = matches.into_iter();
    files
        .into_iter()
        .zip(hashed)
        .zip(twins)
        .map(|((file, hashed), twin)| {
            let outcome = match (hashed, twin) {
                (Err(reason), _) => Outcome::Unreadable(reason),
                (Ok(_), Some(first)) => Outcome::SameAsEarlier {
                    first: names[first].clone(),
                },
                (Ok(_), None) => Outcome::of(
                    &matches
                        .next()
                        .ok_or_else(|| eyre!("the node answered fewer files than it was asked"))?,
                ),
            };
            Ok(Planned { file, outcome })
        })
        .collect()
}

/// How many files, and how many bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    pub(crate) files: usize,
    pub(crate) bytes: u64,
}

impl Tally {
    fn add(&mut self, file: &ScanFile) {
        self.files += 1;
        self.bytes += file.size;
    }
}

/// The plan in numbers.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Summary {
    pub(crate) total: Tally,
    pub(crate) new: Tally,
    pub(crate) by_content: usize,
    pub(crate) converted: usize,
    pub(crate) retagged: usize,
    pub(crate) deleted: usize,
    /// Files with the same bytes as an earlier one of the scan.
    pub(crate) twins: usize,
    /// Files that could not be read, and those the library does not take.
    pub(crate) skipped: usize,
}

impl Summary {
    /// `skipped` counts what the scan left out (unsupported audio, unreadable folders).
    pub(crate) fn of(planned: &[Planned], skipped: usize) -> Self {
        let mut summary = Self {
            skipped,
            ..Self::default()
        };
        for Planned { file, outcome } in planned {
            summary.total.add(file);
            match outcome {
                Outcome::New => summary.new.add(file),
                Outcome::Have {
                    converted: false, ..
                } => summary.by_content += 1,
                Outcome::Have {
                    converted: true, ..
                } => summary.converted += 1,
                Outcome::Retagged { .. } => summary.retagged += 1,
                Outcome::Deleted { .. } => summary.deleted += 1,
                Outcome::SameAsEarlier { .. } => summary.twins += 1,
                Outcome::Unreadable(_) => summary.skipped += 1,
            }
        }
        summary
    }

    /// What is said of the plan.
    pub(crate) fn lines(&self) -> Vec<String> {
        let width = self.total.files.max(self.skipped).to_string().len();
        let there = self.by_content + self.converted;
        let mut lines = vec![
            format!(
                "{:>width$} new ({})",
                self.new.files,
                ByteSize::new(self.new.bytes)
            ),
            format!(
                "{there:>width$} already there ({} by content, {} converted from this original)",
                self.by_content, self.converted
            ),
            format!(
                "{:>width$} retagged (the audio is there under other tags; tags will be compared and sent as facts in a later version)",
                self.retagged
            ),
            format!(
                "{:>width$} deleted on the node (skipped; `mdma library track restore` brings one back)",
                self.deleted
            ),
            format!(
                "{:>width$} unreadable or unsupported (skipped)",
                self.skipped
            ),
        ];
        if self.twins > 0 {
            lines.insert(
                4,
                format!(
                    "{:>width$} the same file as an earlier one here (counted once; see --list)",
                    self.twins
                ),
            );
        }
        lines
    }
}

/// One line of `--list`: what would happen to the file.
pub(crate) fn list_line(planned: &Planned) -> String {
    let name = &planned.file.name;
    match &planned.outcome {
        Outcome::New => format!("new       {name}  ({})", ByteSize::new(planned.file.size)),
        Outcome::Have {
            converted: false,
            entity,
        } => format!("there     {name}  (same file as {})", short_hash(entity)),
        Outcome::Have {
            converted: true,
            entity,
        } => format!("there     {name}  (converted to {})", short_hash(entity)),
        Outcome::Retagged { entity, .. } => {
            format!("retagged  {name}  (same audio as {})", short_hash(entity))
        }
        Outcome::Deleted { entity } => {
            format!(
                "deleted   {name}  (deleted on the node: {})",
                short_hash(entity)
            )
        }
        Outcome::SameAsEarlier { first } => {
            format!("twin      {name}  (the same file as {first})")
        }
        Outcome::Unreadable(reason) => format!("skipped   {name}  ({reason})"),
    }
}

// ---------------------------------------------------------------------------------------------
// The command

fn files_text(count: usize) -> String {
    format!("{count} file{}", if count == 1 { "" } else { "s" })
}

/// Hash with the progress said on stderr: a line rewritten on a terminal, and elsewhere
/// now and then and once more, as a line, at the end.
fn hash_with_progress(files: &[ScanFile], cache: &mut HashCache) -> HashResults {
    use std::io::IsTerminal;

    let start = Instant::now();
    let tty = std::io::stderr().is_terminal();
    let mut terminal = Terminal::new(tty);
    let key = LiveKey::new(0, "hashing");
    let say = |text: String| {
        let mut stderr = std::io::stderr().lock();
        let _ = stderr
            .write_all(text.as_bytes())
            .and_then(|()| stderr.flush());
    };
    let mut last_drawn: Option<Instant> = None;
    let mut last = HashProgress::default();
    let results = hash_all(
        files,
        cache,
        HASH_WORKERS,
        &hash_file,
        &mut |progress: &HashProgress| {
            last = *progress;
            let finished = progress.files_done == progress.files_total;
            if !finished && last_drawn.is_some_and(|at| at.elapsed() < REDRAW) {
                return;
            }
            last_drawn = Some(Instant::now());
            say(terminal.render(
                &Output::Live {
                    key,
                    text: progress_text(progress, start.elapsed()),
                },
                start.elapsed(),
            ));
        },
    );
    if !tty {
        // a pipe or a log shows how it ended, whatever was said on the way
        say(terminal.render(
            &Output::Line(progress_text(&last, start.elapsed())),
            start.elapsed(),
        ));
    }
    say(terminal.finish());
    results
}

/// A file that no hash of can match, to ask the node about before any hashing: a node
/// that does not know `KnownFiles` fails here, not after an hour.
fn probe_identity() -> FileIdentity {
    FileIdentity {
        content: ContentHash::from(CanonicalHash::from_sha256([0; 32])),
        audio: None,
        pcm: None,
    }
}

/// `mdma upload PATH --dry-run`: say what an upload would do, and send nothing.
pub(crate) fn dry_run(ctx: &Ctx, path: &Path, input: UploadInput, list: bool) -> Result<Success> {
    // Fail before the scan and the hashing when the node is not there.
    let library = ctx.node().library()?;
    dry_run_on(
        &library,
        path,
        input,
        list,
        HashCache::default_file(),
        default_scratch_base().as_deref(),
        &mut std::io::stdout(),
    )?;
    Ok(Success::OK)
}

/// [`dry_run`] against `library`, keeping hashes in `cache_file` (not for what a ZIP
/// unpacks to), unpacking ZIPs under `scratch_base`, and writing the plan to `out`.
pub(crate) fn dry_run_on(
    library: &LibraryBackend,
    path: &Path,
    input: UploadInput,
    list: bool,
    cache_file: Option<PathBuf>,
    scratch_base: Option<&Path>,
    out: &mut dyn Write,
) -> Result<()> {
    // An old node fails now, with the words for it.
    ask_known(&[probe_identity()], |batch| Ok(library.known_files(batch)?))?;

    // (kept whole until the end: it holds the folder a ZIP was unpacked into)
    let scanned = scan_input(path, input, scratch_base)?;
    let (scan, cacheable) = (&scanned.scan, scanned.cacheable);
    let skipped = scan.unsupported.len() + scan.unreadable.len();
    let say_skipped = |out: &mut dyn Write| -> std::io::Result<()> {
        for (name, reason) in scan.unsupported.iter().chain(&scan.unreadable) {
            writeln!(out, "skipped   {name}  ({reason})")?;
        }
        Ok(())
    };
    if scan.files.is_empty() {
        say_skipped(out)?;
        for line in Summary::of(&[], skipped).lines() {
            writeln!(out, "{line}")?;
        }
        bail!("no audio files to upload in {}", path.display());
    }
    eprintln!(
        "Found {} ({})",
        files_text(scan.files.len()),
        ByteSize::new(scan.bytes())
    );

    let mut cache = HashCache::load(cache_file.filter(|_| cacheable));
    let hashed = hash_with_progress(&scan.files, &mut cache);
    cache.forget_unseen_under(&scan.root, &scan.files);
    if let Err(e) = cache.save() {
        eprintln!("Could not keep the hashes for next time: {e}");
    }

    let matches = ask_known(
        &identities(&hashed),
        |batch| Ok(library.known_files(batch)?),
    )?;
    let planned = plan(scan.files.clone(), hashed, matches)?;

    if list {
        for planned in &planned {
            writeln!(out, "{}", list_line(planned))?;
        }
        say_skipped(out)?;
    }
    for line in Summary::of(&planned, skipped).lines() {
        writeln!(out, "{line}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_utils::{AudioFormat, Upload};
    use pretty_assertions::assert_eq;
    use std::io::Write;
    use std::sync::atomic::AtomicUsize;

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn names(scan: &Scan) -> Vec<&str> {
        scan.files.iter().map(|f| f.name.as_str()).collect()
    }

    // ---- the walk ----------------------------------------------------------------------

    #[test]
    fn the_walk_keeps_ingestible_audio_in_name_order_and_looks_in_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Music");
        for name in ["b.flac", "a.MP3", "sub/deep/c.wav", "sub/d.m4a", "e.aiff"] {
            write(&root.join(name), b"x");
        }
        let scan = scan_folder(&root, "Music");
        assert_eq!(
            names(&scan),
            vec![
                "Music/a.MP3",
                "Music/b.flac",
                "Music/e.aiff",
                "Music/sub/d.m4a",
                "Music/sub/deep/c.wav"
            ]
        );
        assert_eq!(scan.bytes(), 5);
    }

    #[test]
    fn the_walk_skips_hidden_files_and_folders_and_what_is_no_audio() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Music");
        for name in [
            "keep.flac",
            ".hidden.flac",
            "._keep.flac",
            ".git/inside.flac",
            "sub/.cache/inside.mp3",
            "sub/cover.jpg",
            "notes.txt",
        ] {
            write(&root.join(name), b"x");
        }
        let scan = scan_folder(&root, "Music");
        assert_eq!(names(&scan), vec!["Music/keep.flac"]);
        assert_eq!(scan.unsupported, vec![], "hidden is skipped without a word");
        assert_eq!(scan.unreadable, vec![]);
    }

    #[test]
    fn the_walk_reports_a_tree_too_deep_for_the_inbox_and_does_not_read_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Music");
        // `Music/` plus 15 more folders is the deepest a file can sit in
        let folders = |n: usize| "d/".repeat(n);
        write(
            &root.join(format!("{}ok.flac", folders(InboxPath::MAX_DEPTH - 1))),
            b"x",
        );
        write(
            &root.join(format!("{}too-deep.flac", folders(InboxPath::MAX_DEPTH))),
            b"x",
        );
        let scan = scan_folder(&root, "Music");
        assert_eq!(scan.files.len(), 1, "{:?}", names(&scan));
        assert!(names(&scan)[0].ends_with("/ok.flac"));
        assert_eq!(scan.unsupported.len(), 1, "{:?}", scan.unsupported);
        assert!(
            scan.unsupported[0].1.contains("16 folders deep"),
            "{:?}",
            scan.unsupported
        );
    }

    #[test]
    fn a_name_the_inbox_would_refuse_is_unsupported_not_hashed() {
        // an empty label makes the name absolute: the same refusal the node would give
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("a.flac"), b"x");
        let scan = scan_folder(dir.path(), "");
        assert_eq!(scan.files, vec![]);
        assert_eq!(scan.unsupported.len(), 1);
        assert_eq!(scan.unsupported[0].0, "/a.flac");
        assert!(
            scan.unsupported[0].1.contains("absolute"),
            "{:?}",
            scan.unsupported
        );
    }

    #[test]
    fn a_linked_file_is_the_file_and_a_linked_folder_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Music");
        write(&root.join("real.flac"), b"xx");
        write(&dir.path().join("elsewhere/inside.flac"), b"x");
        std::os::unix::fs::symlink(root.join("real.flac"), root.join("link.flac")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("elsewhere"), root.join("linked-dir")).unwrap();
        let scan = scan_folder(&root, "Music");
        assert_eq!(names(&scan), vec!["Music/link.flac", "Music/real.flac"]);
        // kept by the path of the link, as the cache key
        assert_eq!(scan.files[0].path, root.join("link.flac"));
        assert_eq!(scan.files[0].size, 2);
    }

    #[test]
    fn the_walk_reports_names_the_inbox_cannot_hold() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Music");
        write(&root.join("ok.flac"), b"x");
        let odd = root.join(std::ffi::OsStr::from_bytes(b"caf\xe9.flac"));
        std::fs::write(&odd, b"x").unwrap();
        let scan = scan_folder(&root, "Music");
        assert_eq!(names(&scan), vec!["Music/ok.flac"]);
        assert_eq!(scan.unsupported.len(), 1);
        assert!(
            scan.unsupported[0].0.starts_with("Music/caf"),
            "{:?}",
            scan.unsupported
        );
        assert!(scan.unsupported[0].1.contains("UTF-8"));
    }

    #[test]
    fn an_unreadable_folder_is_reported_not_fatal() {
        let scan = scan_folder(Path::new("/definitely/not/here"), "gone");
        assert_eq!(scan.files, vec![]);
        assert_eq!(scan.unreadable.len(), 1);
        assert_eq!(scan.unreadable[0].0, "gone");
    }

    #[test]
    fn a_single_file_is_a_folder_of_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("song.flac");
        write(&file, b"fLaC data");
        let scanned = scan_input(
            &file,
            UploadInput::File(Upload::Audio(AudioFormat::Flac)),
            None,
        )
        .unwrap();
        assert_eq!(names(&scanned.scan), vec!["song.flac"]);
        assert_eq!(scanned.scan.files[0].size, 9);
        assert_eq!(scanned.scan.root, file.canonicalize().unwrap());
        assert!(scanned.cacheable, "a file of the user's own is cached");
    }

    #[test]
    fn a_single_file_with_a_name_the_inbox_refuses_is_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".hidden.flac");
        write(&file, b"fLaC data");
        let scanned = scan_input(
            &file,
            UploadInput::File(Upload::Audio(AudioFormat::Flac)),
            None,
        )
        .unwrap();
        assert_eq!(scanned.scan.files, vec![]);
        assert_eq!(scanned.scan.unsupported.len(), 1);
        assert_eq!(scanned.scan.unsupported[0].0, ".hidden.flac");
        assert!(scanned.scan.unsupported[0].1.contains("hidden"));
    }

    #[test]
    fn a_zip_is_unpacked_and_its_files_are_not_cached() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("Album.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in [
            ("one.flac", &b"fLaC 1"[..]),
            ("cover.jpg", b"jpg"),
            ("d/two.mp3", b"ID3 2"),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();

        // flat: the folder in the ZIP is gone, as the console unpacks it
        let base = dir.path().join("scratch-base");
        let scanned = scan_input(&zip_path, UploadInput::File(Upload::Zip), Some(&base)).unwrap();
        assert_eq!(
            names(&scanned.scan),
            vec!["Album/one.flac", "Album/two.mp3"]
        );
        assert!(!scanned.cacheable, "what a ZIP unpacks to is temporary");
        // unpacked under the base given, not in the system's temp dir
        assert!(
            scanned.scan.files[0].path.starts_with(&base),
            "{:?}",
            scanned.scan.files[0].path
        );
        let unpacked = scanned.scan.files[0].path.clone();
        drop(scanned);
        assert!(!unpacked.exists(), "the unpacked files go with the scan");
        assert!(base.exists());
    }

    #[test]
    fn the_scratch_dir_is_inside_the_base_and_made_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("a").join("b");
        let scratch = scratch_dir(Some(&base)).unwrap();
        assert!(scratch.path().starts_with(&base));
        assert!(scratch.path().is_dir());
        // without a base the system's temp dir is used
        assert!(scratch_dir(None).unwrap().path().is_dir());
    }

    #[test]
    fn a_folder_is_called_by_its_own_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Friday");
        write(&root.join("a.flac"), b"x");
        let scanned = scan_input(&root, UploadInput::Folder, None).unwrap();
        assert_eq!(names(&scanned.scan), vec!["Friday/a.flac"]);
        assert_eq!(scanned.scan.root, root.canonicalize().unwrap());
        assert!(scanned.cacheable);
    }

    // ---- the cache ----------------------------------------------------------------------

    fn scan_file(dir: &Path, name: &str, bytes: &[u8]) -> ScanFile {
        let path = dir.join(name);
        write(&path, bytes);
        let meta = std::fs::metadata(&path).unwrap();
        ScanFile {
            path,
            name: name.to_string(),
            size: meta.len(),
            mtime_ns: mtime_ns(&meta),
        }
    }

    fn hashes(n: u8) -> Hashes {
        Hashes {
            content: ContentHash::from(CanonicalHash::from_sha256([n; 32])),
            audio: Some(AudioHash::from_sha256_v1([n; 32])),
        }
    }

    fn cache_in(dir: &Path) -> HashCache {
        HashCache::load(Some(dir.join("mdma").join("upload-hashes.json")))
    }

    #[test]
    fn the_cache_answers_what_it_was_given_and_nothing_for_a_stranger() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let other = scan_file(dir.path(), "b.flac", b"abc");
        let mut cache = cache_in(dir.path());
        assert_eq!(cache.get(&file), None);
        cache.put(&file, &hashes(1));
        assert_eq!(cache.get(&file), Some(hashes(1)));
        assert_eq!(cache.get(&other), None);
    }

    #[test]
    fn a_hit_survives_a_save_and_a_load() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let mut cache = cache_in(dir.path());
        cache.put(&file, &hashes(1));
        cache.save().unwrap();
        assert_eq!(cache_in(dir.path()).get(&file), Some(hashes(1)));
    }

    #[test]
    fn a_file_without_audio_hash_is_cached_as_such() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let bare = Hashes {
            audio: None,
            ..hashes(1)
        };
        let mut cache = cache_in(dir.path());
        cache.put(&file, &bare);
        cache.save().unwrap();
        assert_eq!(cache_in(dir.path()).get(&file), Some(bare));
    }

    #[test]
    fn a_changed_size_or_time_is_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let mut cache = cache_in(dir.path());
        cache.put(&file, &hashes(1));

        let bigger = ScanFile {
            size: file.size + 1,
            ..file.clone()
        };
        assert_eq!(cache.get(&bigger), None);
        let later = ScanFile {
            mtime_ns: file.mtime_ns.map(|t| t + 1),
            ..file.clone()
        };
        assert_eq!(cache.get(&later), None);
        let unknown_time = ScanFile {
            mtime_ns: None,
            ..file.clone()
        };
        assert_eq!(cache.get(&unknown_time), None);
        assert_eq!(cache.get(&file), Some(hashes(1)));
    }

    #[test]
    fn a_file_without_a_known_time_is_never_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let file = ScanFile {
            mtime_ns: None,
            ..scan_file(dir.path(), "a.flac", b"abc")
        };
        let mut cache = cache_in(dir.path());
        cache.put(&file, &hashes(1));
        assert_eq!(cache.get(&file), None);
    }

    #[test]
    fn a_scan_forgets_the_files_under_its_root_that_it_did_not_find() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Music");
        let kept = scan_file(&root, "kept.flac", b"abc");
        let gone = scan_file(&root, "gone.flac", b"abc");
        let hidden_since = scan_file(&root, "hidden-since.flac", b"abc");
        let mut cache = cache_in(dir.path());
        for (file, n) in [(&kept, 1), (&gone, 2), (&hidden_since, 3)] {
            cache.put(file, &hashes(n));
        }
        cache.save().unwrap();
        std::fs::remove_file(&gone.path).unwrap();

        let mut again = cache_in(dir.path());
        assert_eq!(again.get(&gone), Some(hashes(2)), "still in the file");
        // this scan found `kept` only (`hidden-since` is there, but is no longer audio)
        again.forget_unseen_under(&root, std::slice::from_ref(&kept));
        again.save().unwrap();
        let after = cache_in(dir.path());
        assert_eq!(after.get(&gone), None);
        assert_eq!(after.get(&hidden_since), None);
        assert_eq!(after.get(&kept), Some(hashes(1)));
    }

    #[test]
    fn a_scan_keeps_what_lies_outside_its_root_even_when_the_file_is_missing() {
        // an unplugged drive: its files are not there now, and its hashes are kept
        let dir = tempfile::tempdir().unwrap();
        let unplugged = scan_file(&dir.path().join("Drive"), "a.flac", b"abc");
        let here = scan_file(&dir.path().join("Music"), "b.flac", b"abc");
        let mut cache = cache_in(dir.path());
        cache.put(&unplugged, &hashes(1));
        cache.put(&here, &hashes(2));
        cache.save().unwrap();
        std::fs::remove_dir_all(dir.path().join("Drive")).unwrap();

        let mut again = cache_in(dir.path());
        again.forget_unseen_under(&dir.path().join("Music"), std::slice::from_ref(&here));
        again.save().unwrap();
        let after = cache_in(dir.path());
        assert_eq!(after.get(&unplugged), Some(hashes(1)));
        assert_eq!(after.get(&here), Some(hashes(2)));
    }

    #[test]
    fn a_root_is_a_folder_not_a_name_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let sibling = scan_file(&dir.path().join("Music2"), "a.flac", b"abc");
        let mut cache = cache_in(dir.path());
        cache.put(&sibling, &hashes(1));
        cache.forget_unseen_under(&dir.path().join("Music"), &[]);
        assert_eq!(cache.get(&sibling), Some(hashes(1)));
    }

    #[test]
    fn the_cache_file_is_private_to_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let mut cache = cache_in(dir.path());
        cache.put(&file, &hashes(1));
        cache.save().unwrap();
        let mode = std::fs::metadata(dir.path().join("mdma").join("upload-hashes.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn saving_leaves_no_temporary_file_beside_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let mut cache = cache_in(dir.path());
        cache.put(&file, &hashes(1));
        cache.save().unwrap();
        let names: Vec<_> = std::fs::read_dir(dir.path().join("mdma"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["upload-hashes.json".to_string()]);
    }

    #[test]
    fn a_damaged_cache_is_empty_and_is_written_anew() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let cache_file = dir.path().join("mdma").join("upload-hashes.json");
        for damage in [
            &b"not json at all"[..],
            b"{\"version\":1}",
            b"",
            b"\xff\xfe",
        ] {
            write(&cache_file, damage);
            let mut cache = cache_in(dir.path());
            assert_eq!(cache.get(&file), None);
            cache.put(&file, &hashes(1));
            cache.save().unwrap();
            assert_eq!(cache_in(dir.path()).get(&file), Some(hashes(1)));
        }
    }

    #[test]
    fn a_cache_of_another_version_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let mut cache = cache_in(dir.path());
        cache.put(&file, &hashes(1));
        cache.save().unwrap();
        let cache_file = dir.path().join("mdma").join("upload-hashes.json");
        let text = std::fs::read_to_string(&cache_file).unwrap();
        std::fs::write(&cache_file, text.replace("\"version\":1", "\"version\":2")).unwrap();
        assert_eq!(cache_in(dir.path()).get(&file), None);
    }

    #[test]
    fn an_entry_that_holds_no_hash_is_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let mut cache = cache_in(dir.path());
        cache.put(&file, &hashes(1));
        cache.save().unwrap();
        let cache_file = dir.path().join("mdma").join("upload-hashes.json");
        let text = std::fs::read_to_string(&cache_file).unwrap();
        let content = hashes(1).content.as_str().to_owned();
        std::fs::write(&cache_file, text.replace(&content, "sha256:short")).unwrap();
        assert_eq!(cache_in(dir.path()).get(&file), None);
    }

    #[test]
    fn the_cache_holds_hashes_and_never_content() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"SECRET AUDIO BYTES");
        let mut cache = cache_in(dir.path());
        cache.put(&file, &hashes(1));
        cache.save().unwrap();
        let text =
            std::fs::read_to_string(dir.path().join("mdma").join("upload-hashes.json")).unwrap();
        assert!(!text.contains("SECRET"), "{text}");
        assert!(text.contains(hashes(1).content.as_str()), "{text}");
        assert!(text.contains(hashes(1).audio.unwrap().as_str()), "{text}");
    }

    #[test]
    fn a_cache_that_is_not_kept_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let mut cache = HashCache::load(None);
        cache.put(&file, &hashes(1));
        cache.save().unwrap();
        // it remembers within the run, and leaves nothing behind
        assert_eq!(cache.get(&file), Some(hashes(1)));
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.flac".to_string()]);
    }

    #[test]
    fn a_file_is_hashed_in_one_read_to_what_the_two_hashes_say() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.flac");
        std::fs::write(&path, b"abc").unwrap();
        let got = hash_file(&path).unwrap();
        assert_eq!(
            got.content,
            ContentHash::from(audio_hash::content_hash(&path).unwrap())
        );
        assert_eq!(got.audio, audio_hash::audio_hash(&path).ok());
    }

    // ---- hashing ------------------------------------------------------------------------

    /// Hashes that depend on the file's size alone, counting the files it reads.
    fn counting(reads: &AtomicUsize) -> impl Fn(&Path) -> std::io::Result<Hashes> + Sync + '_ {
        move |path| {
            reads.fetch_add(1, Ordering::SeqCst);
            let len = std::fs::metadata(path)?.len();
            Ok(hashes(len as u8))
        }
    }

    #[test]
    fn hashing_reads_each_file_once_in_order_and_the_cache_spares_the_next_run() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<ScanFile> = (1..=9u8)
            .map(|n| scan_file(dir.path(), &format!("{n}.flac"), &vec![0; n as usize]))
            .collect();
        let reads = AtomicUsize::new(0);
        let mut cache = cache_in(dir.path());

        let first = hash_all(&files, &mut cache, 4, &counting(&reads), &mut |_| {});
        assert_eq!(reads.load(Ordering::SeqCst), 9);
        let expected: Vec<_> = (1..=9u8).map(|n| Ok(hashes(n))).collect();
        assert_eq!(first, expected);

        let mut seen = Vec::new();
        let second = hash_all(&files, &mut cache, 4, &counting(&reads), &mut |p| {
            seen.push(*p)
        });
        assert_eq!(reads.load(Ordering::SeqCst), 9, "nothing read again");
        assert_eq!(second, expected);
        let done = seen.last().unwrap();
        assert_eq!(
            (done.files_done, done.cache_hits, done.bytes_read),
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
        hash_all(
            &[a.clone(), b.clone()],
            &mut cache,
            2,
            &counting(&reads),
            &mut |_| {},
        );
        assert_eq!(reads.load(Ordering::SeqCst), 2);

        let b2 = scan_file(dir.path(), "b.flac", b"333");
        let again = hash_all(&[a, b2], &mut cache, 2, &counting(&reads), &mut |_| {});
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        assert_eq!(again, vec![Ok(hashes(1)), Ok(hashes(3))]);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_reported_and_the_rest_go_on() {
        let dir = tempfile::tempdir().unwrap();
        let good = scan_file(dir.path(), "good.flac", b"abc");
        let missing = ScanFile {
            path: dir.path().join("missing.flac"),
            name: "missing.flac".into(),
            size: 5,
            mtime_ns: Some(1),
        };
        let mut cache = HashCache::load(None);
        let results = hash_all(&[missing, good], &mut cache, 4, &hash_file, &mut |_| {});
        assert!(results[0].is_err());
        let ok = results[1].as_ref().unwrap();
        assert_eq!(
            ok.content.as_str(),
            // sha256("abc")
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(ok.audio, None, "not a container the AudioHash knows");
    }

    #[test]
    fn nothing_to_hash_is_fine() {
        let mut cache = HashCache::load(None);
        let mut told = 0;
        let results = hash_all(&[], &mut cache, 4, &hash_file, &mut |_| told += 1);
        assert_eq!(results, vec![]);
        assert_eq!(told, 1);
    }

    #[test]
    fn progress_says_files_bytes_speed_time_left_and_cache_hits() {
        let progress = HashProgress {
            files_done: 12,
            files_total: 450,
            bytes_done: 1_200_000_000,
            bytes_total: 45_600_000_000,
            bytes_read: 1_000_000_000,
            cache_hits: 31,
        };
        // 1 GB read in 10 s is 100 MB/s; 44.4 GB left is 444 s.
        assert_eq!(
            progress_text(&progress, Duration::from_secs(10)),
            "hashing 12/450 files  1.2 GB / 45.6 GB  100 MB/s  ~7m24s left  (31 from the cache)"
        );
    }

    #[test]
    fn progress_gives_no_speed_before_there_is_one() {
        let progress = HashProgress {
            files_done: 0,
            files_total: 3,
            bytes_done: 0,
            bytes_total: 3_000_000,
            bytes_read: 0,
            cache_hits: 0,
        };
        assert_eq!(
            progress_text(&progress, Duration::from_millis(100)),
            "hashing 0/3 files  0 bytes / 3 MB"
        );
    }

    // ---- asking the node ----------------------------------------------------------------

    fn identity(n: u8) -> FileIdentity {
        FileIdentity {
            content: ContentHash::from(CanonicalHash::from_sha256([n; 32])),
            audio: None,
            pcm: None,
        }
    }

    #[test]
    fn the_node_is_asked_a_thousand_files_at_a_time_and_answers_join_in_order() {
        let asked: Vec<FileIdentity> = (0..2500).map(|i| identity((i % 250) as u8)).collect();
        let mut batches = Vec::new();
        let answers = ask_known(&asked, |batch| {
            batches.push(batch.len());
            Ok(batch.iter().map(|_| FileMatch::New).collect::<Vec<_>>())
        })
        .unwrap();
        assert_eq!(batches, vec![1000, 1000, 500]);
        assert_eq!(answers.len(), 2500);
    }

    #[test]
    fn nothing_asked_asks_nothing() {
        let answers = ask_known(&[], |_| panic!("no request")).unwrap();
        assert_eq!(answers, vec![]);
    }

    #[test]
    fn an_answer_of_the_wrong_length_is_an_error() {
        let err = ask_known(&[identity(1), identity(2)], |_| Ok(vec![FileMatch::New]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("answered 1 files for 2 asked"), "{err}");
    }

    #[test]
    fn a_failing_request_fails_the_ask() {
        let err = ask_known(&[identity(1)], |_| Err(eyre!("node gone"))).unwrap_err();
        assert_eq!(err.to_string(), "node gone");
    }

    // ---- the plan -----------------------------------------------------------------------

    fn planned_file(name: &str, size: u64) -> ScanFile {
        ScanFile {
            path: PathBuf::from(format!("/m/{name}")),
            name: name.to_string(),
            size,
            mtime_ns: Some(1),
        }
    }

    fn entity(n: u8) -> ContentHash {
        ContentHash::from(CanonicalHash::from_sha256([n; 32]))
    }

    fn known(by: MatchTier, state: TrackState) -> FileMatch {
        FileMatch::Known {
            entity: entity(7),
            by,
            state,
            others: 0,
        }
    }

    /// A fake answer of the node, one per readable file, and the plan made of it.
    fn planned_from(answer: Vec<FileMatch>, sizes: &[Option<u64>]) -> Vec<Planned> {
        let files: Vec<ScanFile> = sizes
            .iter()
            .enumerate()
            .map(|(i, size)| planned_file(&format!("f{i}.flac"), size.unwrap_or(1)))
            .collect();
        let hashed: HashResults = sizes
            .iter()
            .enumerate()
            .map(|(i, size)| match size {
                Some(_) => Ok(hashes(i as u8)),
                None => Err("permission denied".to_string()),
            })
            .collect();
        plan(files, hashed, answer).unwrap()
    }

    #[test]
    fn every_kind_of_answer_has_its_place_in_the_summary() {
        let answer = vec![
            FileMatch::New,
            FileMatch::New,
            known(MatchTier::Content, TrackState::Live),
            known(MatchTier::EncodedFrom, TrackState::Live),
            known(MatchTier::Audio, TrackState::Live),
            known(MatchTier::Pcm, TrackState::Live),
            known(MatchTier::Content, TrackState::Deleted),
            known(MatchTier::Audio, TrackState::Deleted),
        ];
        let sizes = [
            Some(1_000_000_000),
            Some(500_000_000),
            Some(10),
            Some(10),
            Some(10),
            Some(10),
            Some(10),
            Some(10),
            None,
        ];
        let planned = planned_from(answer, &sizes);
        let summary = Summary::of(&planned, 2);
        assert_eq!(
            summary,
            Summary {
                total: Tally {
                    files: 9,
                    bytes: 1_500_000_061
                },
                new: Tally {
                    files: 2,
                    bytes: 1_500_000_000
                },
                by_content: 1,
                converted: 1,
                retagged: 2,
                deleted: 2,
                twins: 0,
                skipped: 3,
            }
        );
        assert_eq!(
            summary.lines(),
            vec![
                "2 new (1.5 GB)",
                "2 already there (1 by content, 1 converted from this original)",
                "2 retagged (the audio is there under other tags; tags will be compared and sent as facts in a later version)",
                "2 deleted on the node (skipped; `mdma library track restore` brings one back)",
                "3 unreadable or unsupported (skipped)",
            ]
        );
    }

    #[test]
    fn the_unreadable_file_takes_no_answer() {
        let planned = planned_from(vec![FileMatch::New], &[None, Some(5), None]);
        assert_eq!(
            planned[0].outcome,
            Outcome::Unreadable("permission denied".into())
        );
        assert_eq!(planned[1].outcome, Outcome::New);
        assert_eq!(
            planned[2].outcome,
            Outcome::Unreadable("permission denied".into())
        );
    }

    #[test]
    fn a_short_answer_is_an_error() {
        let files = vec![planned_file("a.flac", 1)];
        let err = plan(files, vec![Ok(hashes(1))], vec![]).unwrap_err();
        assert!(err.to_string().contains("fewer files"), "{err}");
    }

    #[test]
    fn only_readable_files_are_asked_about() {
        let hashed: HashResults = vec![Ok(hashes(1)), Err("x".into()), Ok(hashes(2))];
        let asked = identities(&hashed);
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[0].content, hashes(1).content);
        assert_eq!(asked[0].audio, hashes(1).audio);
        assert_eq!(asked[1].content, hashes(2).content);
        assert!(asked.iter().all(|a| a.pcm.is_none()));
    }

    #[test]
    fn list_lines_say_what_happens_to_each_file() {
        let answer = vec![
            FileMatch::New,
            known(MatchTier::Content, TrackState::Live),
            known(MatchTier::EncodedFrom, TrackState::Live),
            known(MatchTier::Audio, TrackState::Live),
            known(MatchTier::Content, TrackState::Deleted),
        ];
        let planned = planned_from(
            answer,
            &[Some(2_000_000), Some(1), Some(1), Some(1), Some(1), None],
        );
        let short = short_hash(&entity(7)).to_string();
        let lines: Vec<String> = planned.iter().map(list_line).collect();
        assert_eq!(
            lines,
            vec![
                "new       f0.flac  (2 MB)".to_string(),
                format!("there     f1.flac  (same file as {short})"),
                format!("there     f2.flac  (converted to {short})"),
                format!("retagged  f3.flac  (same audio as {short})"),
                format!("deleted   f4.flac  (deleted on the node: {short})"),
                "skipped   f5.flac  (permission denied)".to_string(),
            ]
        );
    }

    #[test]
    fn a_folder_that_is_all_new_has_nothing_else() {
        let planned = planned_from(vec![FileMatch::New, FileMatch::New], &[Some(3), Some(4)]);
        let summary = Summary::of(&planned, 0);
        assert_eq!((summary.new.files, summary.new.bytes), (2, 7));
        assert_eq!(
            (
                summary.by_content,
                summary.converted,
                summary.retagged,
                summary.deleted,
                summary.skipped
            ),
            (0, 0, 0, 0, 0)
        );
    }

    // ---- the same bytes twice in one scan -----------------------------------------------

    #[test]
    fn a_file_twice_in_a_scan_is_asked_about_and_counted_once_and_listed() {
        let files = vec![
            planned_file("a.flac", 10),
            planned_file("b.flac", 20),
            planned_file("copy-of-a.flac", 10),
        ];
        // a and its copy have the same hashes
        let hashed: HashResults = vec![Ok(hashes(1)), Ok(hashes(2)), Ok(hashes(1))];
        let asked = identities(&hashed);
        assert_eq!(asked.len(), 2, "the copy is not asked");
        assert_eq!(asked[0].content, hashes(1).content);
        assert_eq!(asked[1].content, hashes(2).content);

        let planned = plan(files, hashed, vec![FileMatch::New, FileMatch::New]).unwrap();
        assert_eq!(
            planned[2].outcome,
            Outcome::SameAsEarlier {
                first: "a.flac".to_string()
            }
        );
        let summary = Summary::of(&planned, 0);
        assert_eq!(
            (summary.new.files, summary.new.bytes),
            (2, 30),
            "{summary:?}"
        );
        assert_eq!(summary.twins, 1);
        assert_eq!(
            summary.lines().last().unwrap(),
            "0 unreadable or unsupported (skipped)"
        );
        assert!(
            summary
                .lines()
                .iter()
                .any(|l| l == "1 the same file as an earlier one here (counted once; see --list)"),
            "{:?}",
            summary.lines()
        );
        assert_eq!(
            list_line(&planned[2]),
            "twin      copy-of-a.flac  (the same file as a.flac)"
        );
    }

    #[test]
    fn a_twin_of_a_file_that_cannot_be_read_is_not_a_twin() {
        let hashed: HashResults = vec![Err("x".into()), Ok(hashes(1)), Ok(hashes(1))];
        let twins = earlier_twin(&hashed);
        assert_eq!(twins, vec![None, None, Some(1)]);
    }

    // ---- the command, against a fake node -----------------------------------------------

    use crate::test_support::{failure_text, local_ctx, FakeServices, Setup};
    use library_ipc_client::{LibraryRequest, LibraryResponse};
    use std::sync::{Arc, Mutex};

    /// A fake node that says `answers` (one per file, in order) to the first request that
    /// is no probe, and answers a probe (one file) with `New`. It keeps how many files each
    /// request asked about.
    fn fake_node(answers: Vec<FileMatch>) -> (FakeServices, Arc<Mutex<Vec<usize>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        let answers = Mutex::new(Some(answers));
        let node = FakeServices::start(Setup {
            library: Some(Box::new(move |request| match request {
                LibraryRequest::KnownFiles { files } => {
                    log.lock().unwrap().push(files.len());
                    if files.len() == 1 && log.lock().unwrap().len() == 1 {
                        return LibraryResponse::KnownFilesResult(vec![FileMatch::New]);
                    }
                    LibraryResponse::KnownFilesResult(
                        answers.lock().unwrap().take().expect("one ask"),
                    )
                }
                other => panic!("unexpected {other:?}"),
            })),
            ..Setup::default()
        });
        (node, asked)
    }

    fn lines_of(out: Vec<u8>) -> Vec<String> {
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn a_dry_run_probes_the_node_hashes_asks_once_and_says_the_plan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Friday");
        // five audio files (no real audio: they are matched by content), one hidden, one text
        for (name, bytes) in [
            ("a-new.flac", &b"new one"[..]),
            ("b-there.flac", b"there one"),
            ("c-retagged.mp3", b"retagged one"),
            ("d-deleted.wav", b"deleted one"),
            ("e-twin.flac", b"new one"),
            (".hidden.flac", b"hidden"),
            ("notes.txt", b"text"),
        ] {
            write(&root.join(name), bytes);
        }
        let (node, asked) = fake_node(vec![
            FileMatch::New,
            known(MatchTier::Content, TrackState::Live),
            known(MatchTier::Audio, TrackState::Live),
            known(MatchTier::Content, TrackState::Deleted),
        ]);
        let cache_file = dir.path().join("cache").join("upload-hashes.json");
        let mut out = Vec::new();
        dry_run_on(
            &node.library,
            &root,
            UploadInput::Folder,
            true,
            Some(cache_file.clone()),
            None,
            &mut out,
        )
        .unwrap();

        // the probe first, then the identities of the four distinct files
        assert_eq!(*asked.lock().unwrap(), vec![1, 4]);
        let short = short_hash(&entity(7)).to_string();
        assert_eq!(
            lines_of(out),
            vec![
                "new       Friday/a-new.flac  (7 bytes)".to_string(),
                format!("there     Friday/b-there.flac  (same file as {short})"),
                format!("retagged  Friday/c-retagged.mp3  (same audio as {short})"),
                format!("deleted   Friday/d-deleted.wav  (deleted on the node: {short})"),
                "twin      Friday/e-twin.flac  (the same file as Friday/a-new.flac)".to_string(),
                "1 new (7 bytes)".to_string(),
                "1 already there (1 by content, 0 converted from this original)".to_string(),
                "1 retagged (the audio is there under other tags; tags will be compared and sent as facts in a later version)".to_string(),
                "1 deleted on the node (skipped; `mdma library track restore` brings one back)".to_string(),
                "1 the same file as an earlier one here (counted once; see --list)".to_string(),
                "0 unreadable or unsupported (skipped)".to_string(),
            ]
        );
        // the hashes are kept, for the next run
        assert!(cache_file.is_file());
    }

    #[test]
    fn a_dry_run_without_list_says_only_the_summary() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Friday");
        write(&root.join("a.flac"), b"one");
        let (node, _) = fake_node(vec![FileMatch::New]);
        let mut out = Vec::new();
        dry_run_on(
            &node.library,
            &root,
            UploadInput::Folder,
            false,
            None,
            None,
            &mut out,
        )
        .unwrap();
        let lines = lines_of(out);
        assert_eq!(lines.len(), 5, "{lines:?}");
        assert_eq!(lines[0], "1 new (3 bytes)");
    }

    #[test]
    fn a_dry_run_of_nothing_to_upload_says_what_was_skipped_before_it_fails() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Empty");
        write(&root.join("notes.txt"), b"text");
        write(&root.join(".hidden.flac"), b"x");
        // (the probe is the only request)
        let (node, asked) = fake_node(vec![]);
        let mut out = Vec::new();
        let err = dry_run_on(
            &node.library,
            &root,
            UploadInput::Folder,
            false,
            None,
            None,
            &mut out,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("no audio files to upload"),
            "{err}"
        );
        assert_eq!(*asked.lock().unwrap(), vec![1]);
        let lines = lines_of(out);
        assert_eq!(
            lines.last().unwrap(),
            "0 unreadable or unsupported (skipped)"
        );
    }

    #[test]
    fn a_dry_run_of_a_zip_unpacks_it_under_the_scratch_base() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("Album.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("d/one.flac", options).unwrap();
        zip.write_all(b"fLaC 1").unwrap();
        zip.finish().unwrap();
        let (node, _) = fake_node(vec![FileMatch::New]);
        let base = dir.path().join("base");
        let cache_file = dir.path().join("cache.json");
        let mut out = Vec::new();
        dry_run_on(
            &node.library,
            &zip_path,
            UploadInput::File(Upload::Zip),
            true,
            Some(cache_file.clone()),
            Some(&base),
            &mut out,
        )
        .unwrap();
        assert_eq!(lines_of(out)[0], "new       Album/one.flac  (6 bytes)");
        assert!(!cache_file.exists(), "what a ZIP unpacks to is not cached");
        // nothing is left behind in the base
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), 0);
    }

    #[test]
    fn a_node_that_cannot_be_asked_fails_the_dry_run_before_any_scan() {
        let dir = tempfile::tempdir().unwrap();
        // an empty folder: a scan first would say there is nothing to upload
        let err = dry_run(&local_ctx(), dir.path(), UploadInput::Folder, false);
        let text = failure_text(err);
        assert!(!text.contains("no audio files"), "{text}");
    }
}
