//! The hashes computed for files before, kept in a file so a second scan of the same files
//! reads none of them.

use crate::hash::Hashes;
use crate::scan::ScanFile;
use library_ipc_client::{AudioHash, CanonicalHash, ContentHash, PcmHash};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

const CACHE_VERSION: u32 = 1;

/// The identity of a drive: its file system UUID, as `blkid` says it. It is a part of a
/// cache key, so it is never empty and holds no `:`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsUuid(String);

/// Why a drive identity could not be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FsUuidError {
    #[error("the drive identity is empty")]
    Empty,
    #[error("the drive identity holds a ':'")]
    Colon,
}

impl FsUuid {
    pub fn new(id: &str) -> Result<Self, FsUuidError> {
        if id.is_empty() {
            Err(FsUuidError::Empty)
        } else if id.contains(':') {
            Err(FsUuidError::Colon)
        } else {
            Ok(Self(id.to_string()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why files cannot be cached.
#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    /// A file lies outside the mount point the cache is keyed by.
    #[error("{} is not under the mount point of the drive", .0.display())]
    OutsideMount(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Keys {
    Path,
    Drive { id: FsUuid, mount: PathBuf },
}

/// Whether an entry from before the PcmHash was kept lacks one that the file would have: the
/// file is an AIFF or a WAV (by its extension), the formats whose PcmHash is computed with
/// the others.
fn legacy_entry_lacks_pcm(file: &ScanFile) -> bool {
    use audio_format::AudioFormat;
    file.path
        .extension()
        .and_then(|e| e.to_str())
        .and_then(AudioFormat::from_extension)
        .is_some_and(|format| matches!(format, AudioFormat::Aiff | AudioFormat::Wav))
}

/// What a file is called in the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyScheme(Keys);

impl KeyScheme {
    /// By its path as it is: for the user's own folders.
    pub fn path() -> Self {
        Self(Keys::Path)
    }

    /// By the identity of the drive it lies on and its path under `mount` (`id:path`), so
    /// a drive mounted somewhere else is the same drive. `mount` is made canonical, and the
    /// paths of the files must be under that: those of a scan of the canonical `mount`
    /// are.
    pub fn drive(id: FsUuid, mount: &Path) -> std::io::Result<Self> {
        Ok(Self(Keys::Drive {
            id,
            mount: mount.canonicalize()?,
        }))
    }

    /// What the file at `path` is called, unless it lies outside the mount point.
    fn key(&self, path: &Path) -> Option<String> {
        match &self.0 {
            Keys::Path => Some(path.to_string_lossy().into_owned()),
            Keys::Drive { id, mount } => {
                let rel = path.strip_prefix(mount).ok()?;
                Some(format!("{}:{}", id.as_str(), rel.to_string_lossy()))
            }
        }
    }

    /// Whether the entry `key` is for a file under the folder `root`.
    fn is_under(&self, key: &str, root: &Path) -> bool {
        match &self.0 {
            Keys::Path => Path::new(key).starts_with(root),
            Keys::Drive { id, mount } => {
                let Ok(rel_root) = root.strip_prefix(mount) else {
                    return false;
                };
                key.strip_prefix(&format!("{}:", id.as_str()))
                    .is_some_and(|rel| Path::new(rel).starts_with(rel_root))
            }
        }
    }
}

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
    /// Absent in an entry written before the PcmHash was kept.
    #[serde(default)]
    pcm: CachedPcm,
}

/// What was found out of the PcmHash of a file when its hashes were computed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CachedPcm {
    /// The entry is from before the PcmHash was kept: what it would have is not known.
    #[default]
    NotComputed,
    /// It was looked for, and the file has none (not an AIFF or WAV, or one PcmHash does not
    /// cover): asking again would find none again.
    None,
    Hash(String),
}

/// Why a cache file that is there could not be loaded, and what became of it. The cache is empty
/// for the run either way; whether it is saved depends on the cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheProblem {
    /// Not a cache this version can read, nor one a newer version wrote (bytes that are not its
    /// JSON, an older version): moved aside to `aside` (an older one there is replaced), and a new
    /// cache is saved in its place.
    Damaged { file: PathBuf, aside: PathBuf },
    /// Written by a newer version of MDMA: never saved over, so that version finds it again.
    NewerVersion { file: PathBuf, version: u32 },
    /// It could not be read (or a damaged one could not be moved aside): not saved over in this
    /// run, which may have failed to read a good cache.
    Unreadable {
        file: PathBuf,
        kind: std::io::ErrorKind,
    },
}

impl CacheProblem {
    /// Whether the file is left as it is: nothing of this run is saved over it.
    pub fn refuses_saving(&self) -> bool {
        !matches!(self, Self::Damaged { .. })
    }
}

impl std::fmt::Display for CacheProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Damaged { file, aside } => write!(
                f,
                "the hash cache {} was damaged: it is kept as {}, and a new cache is started \
                 (every file is read again once)",
                file.display(),
                aside.display()
            ),
            Self::NewerVersion { file, version } => write!(
                f,
                "the hash cache {} is of version {version}, newer than this one reads \
                 ({CACHE_VERSION}): every file is read again, and the cache is left for the \
                 newer version",
                file.display()
            ),
            Self::Unreadable { file, kind } => write!(
                f,
                "the hash cache {} could not be read ({kind}): every file is read again, and \
                 nothing is saved over it in this run",
                file.display()
            ),
        }
    }
}

/// What the cache file at `file` holds; none when it is not there; or why it could not be
/// loaded (a damaged one moved aside).
fn read_cache(file: &Path) -> Result<Option<BTreeMap<String, CacheEntry>>, CacheProblem> {
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(CacheProblem::Unreadable {
                file: file.to_path_buf(),
                kind: e.kind(),
            })
        }
    };
    match serde_json::from_slice::<CacheFile>(&bytes) {
        Ok(cache) if cache.version == CACHE_VERSION => Ok(Some(cache.entries)),
        Ok(cache) if cache.version > CACHE_VERSION => Err(CacheProblem::NewerVersion {
            file: file.to_path_buf(),
            version: cache.version,
        }),
        // not JSON, not a cache, or an older version: aside, and anew
        _ => {
            let mut aside = file.as_os_str().to_owned();
            aside.push(".damaged");
            let aside = PathBuf::from(aside);
            match std::fs::rename(file, &aside) {
                Ok(()) => Err(CacheProblem::Damaged {
                    file: file.to_path_buf(),
                    aside,
                }),
                Err(e) => Err(CacheProblem::Unreadable {
                    file: file.to_path_buf(),
                    kind: e.kind(),
                }),
            }
        }
    }
}

/// The hashes computed for files before, in a file chosen by the caller.
///
/// An entry holds for a file only while its key (see [`KeyScheme`]), size and modification
/// time are the same. A cache file that is there and cannot be loaded loads as empty and says
/// why ([`HashCache::problem`]); whether this run saves over it depends on why
/// ([`CacheProblem`]): a cache that only looked empty is never replaced by what one run hashed.
pub struct HashCache {
    entries: BTreeMap<String, CacheEntry>,
    keys: KeyScheme,
    /// Where to save; `None` for a cache that is not kept.
    file: Option<PathBuf>,
    changed: bool,
    problem: Option<CacheProblem>,
}

impl HashCache {
    /// The cache saved in `file`: empty when there is none, or it cannot be loaded (then
    /// [`HashCache::problem`] says why). `None` is a cache that is never saved.
    pub fn load(file: Option<PathBuf>, keys: KeyScheme) -> Self {
        let (entries, problem) = match file.as_deref().map(read_cache) {
            Some(Ok(Some(entries))) => (entries, None),
            Some(Ok(None)) | None => (BTreeMap::new(), None),
            Some(Err(why)) => (BTreeMap::new(), Some(why)),
        };
        Self {
            entries,
            keys,
            file,
            changed: false,
            problem,
        }
    }

    /// Why the cache file could not be loaded, when it is there and could not: for the caller
    /// to say once (a log, a warning).
    pub fn problem(&self) -> Option<&CacheProblem> {
        self.problem.as_ref()
    }

    /// That every file can be keyed (lies under the mount point of a drive-keyed cache).
    /// What is not is never found by [`HashCache::get`] and never kept by
    /// [`HashCache::put`], so whoever hashes files for the cache checks first.
    pub fn check(&self, files: &[ScanFile]) -> Result<(), CacheError> {
        match files.iter().find(|f| self.keys.key(&f.path).is_none()) {
            Some(file) => Err(CacheError::OutsideMount(file.path.clone())),
            None => Ok(()),
        }
    }

    /// The hashes of `file`, if it is the file they were computed for.
    pub fn get(&self, file: &ScanFile) -> Option<Hashes> {
        let entry = self.entries.get(&self.keys.key(&file.path)?)?;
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
        let pcm = match &entry.pcm {
            CachedPcm::Hash(text) => Some(text.parse::<PcmHash>().ok()?),
            CachedPcm::None => None,
            // An entry from before the PcmHash was kept is a miss for a file that has one
            // (AIFF, WAV): it is hashed again, which upgrades the entry.
            CachedPcm::NotComputed if legacy_entry_lacks_pcm(file) => return None,
            CachedPcm::NotComputed => None,
        };
        Some(Hashes {
            content,
            audio,
            pcm,
        })
    }

    /// Remember the hashes of `file`, unless there is no telling when it changes.
    pub fn put(&mut self, file: &ScanFile, hashes: &Hashes) {
        let (Some(mtime_ns), Some(key)) = (file.mtime_ns, self.keys.key(&file.path)) else {
            return;
        };
        self.entries.insert(
            key,
            CacheEntry {
                size: file.size,
                mtime_ns,
                content: hashes.content.as_str().to_owned(),
                audio: hashes.audio.as_ref().map(|a| a.as_str().to_owned()),
                pcm: match &hashes.pcm {
                    Some(pcm) => CachedPcm::Hash(pcm.as_str().to_owned()),
                    None => CachedPcm::None,
                },
            },
        );
        self.changed = true;
    }

    /// Forget the files under `root` that this scan (`seen`) did not find: deleted, moved,
    /// or hidden since. What lies outside `root` stays, so a drive that is unplugged keeps
    /// its hashes for when it is back.
    pub fn forget_unseen_under(&mut self, root: &Path, seen: &[ScanFile]) {
        let seen: HashSet<String> = seen.iter().filter_map(|f| self.keys.key(&f.path)).collect();
        let before = self.entries.len();
        let keys = &self.keys;
        self.entries
            .retain(|key, _| !keys.is_under(key, root) || seen.contains(key));
        self.changed |= self.entries.len() != before;
    }

    /// Forget what is known of `file`: the hashes kept for it turned out not to be the file's
    /// (a copy of it did not hash to them), so the next scan reads it again.
    pub fn forget(&mut self, file: &ScanFile) {
        if let Some(key) = self.keys.key(&file.path) {
            self.changed |= self.entries.remove(&key).is_some();
        }
    }

    /// Write the cache (when anything changed) in one step: a file beside it, readable by
    /// its owner only, is renamed over it.
    pub fn save(&mut self) -> std::io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let Some(file) = &self.file else {
            return Ok(());
        };
        if !self.changed {
            return Ok(());
        }
        if let Some(problem) = self.problem.as_ref().filter(|p| p.refuses_saving()) {
            return Err(std::io::Error::other(format!("not saved: {problem}")));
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
        // on the disk before it takes the cache's name, and the name on the disk after
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&partial)
            .and_then(|mut out| {
                out.write_all(&text)?;
                out.sync_all()
            })
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&partial);
            })?;
        std::fs::rename(&partial, file).inspect_err(|_| {
            let _ = std::fs::remove_file(&partial);
        })?;
        if let Some(dir) = file.parent() {
            if let Ok(handle) = std::fs::File::open(dir) {
                let _ = handle.sync_all();
            }
        }
        self.changed = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{hashes, scan_file, write};
    use pretty_assertions::assert_eq;

    fn cache_path(dir: &Path) -> PathBuf {
        dir.join("mdma").join("upload-hashes.json")
    }

    fn drive(id: &str, mount: &Path) -> KeyScheme {
        KeyScheme::drive(FsUuid::new(id).unwrap(), mount).unwrap()
    }

    fn cache_in(dir: &Path) -> HashCache {
        HashCache::load(Some(cache_path(dir)), KeyScheme::path())
    }

    #[test]
    fn a_forgotten_file_is_read_again_and_the_others_are_kept_once_saved() {
        let dir = tempfile::tempdir().unwrap();
        let a = scan_file(dir.path(), "a.flac", b"1");
        let b = scan_file(dir.path(), "b.flac", b"22");
        let mut cache = cache_in(dir.path());
        cache.put(&a, &hashes(1));
        cache.put(&b, &hashes(2));
        cache.save().unwrap();

        let mut later = cache_in(dir.path());
        later.forget(&a);
        later.save().unwrap();
        let reloaded = cache_in(dir.path());
        assert_eq!(reloaded.get(&a), None);
        assert_eq!(reloaded.get(&b), Some(hashes(2)));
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
    fn a_path_keyed_cache_is_keyed_by_the_path_as_it_always_was() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let mut cache = cache_in(dir.path());
        cache.put(&file, &hashes(1));
        cache.save().unwrap();
        let text = std::fs::read_to_string(cache_path(dir.path())).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["version"], 1);
        assert!(
            json["entries"][file.path.to_string_lossy().as_ref()].is_object(),
            "{text}"
        );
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
    fn a_computed_pcm_hash_or_the_lack_of_one_is_a_hit_whatever_the_format() {
        let dir = tempfile::tempdir().unwrap();
        let without = Hashes {
            pcm: None,
            ..hashes(1)
        };
        let files: Vec<ScanFile> = ["a.aiff", "b.WAV", "c.flac", "d.mp3"]
            .iter()
            .map(|name| scan_file(dir.path(), name, b"abc"))
            .collect();
        let mut cache = cache_in(dir.path());
        for file in &files {
            cache.put(file, &without);
        }
        cache.save().unwrap();
        let cache = cache_in(dir.path());
        for file in &files {
            assert_eq!(cache.get(file), Some(without.clone()), "{:?}", file.name);
        }
        // and a hash survives a save and a load
        let mut cache = cache_in(dir.path());
        cache.put(&files[0], &hashes(2));
        cache.save().unwrap();
        assert_eq!(cache_in(dir.path()).get(&files[0]), Some(hashes(2)));
    }

    #[test]
    fn an_entry_from_before_the_pcm_hash_was_kept_is_a_miss_for_an_aiff_or_wav_only() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<ScanFile> = ["a.aiff", "b.WAV", "c.flac", "d.mp3"]
            .iter()
            .map(|name| scan_file(dir.path(), name, b"abc"))
            .collect();
        let mut cache = cache_in(dir.path());
        for file in &files {
            cache.put(file, &hashes(1));
        }
        cache.save().unwrap();
        // the entries as they were written before: no `pcm` at all
        let text = std::fs::read_to_string(cache_path(dir.path())).unwrap();
        let pcm = hashes(1).pcm.unwrap();
        let old = text.replace(&format!(",\"pcm\":{{\"hash\":\"{}\"}}", pcm.as_str()), "");
        assert_ne!(old, text);
        std::fs::write(cache_path(dir.path()), old).unwrap();

        let mut cache = cache_in(dir.path());
        let got: Vec<Option<Hashes>> = files.iter().map(|f| cache.get(f)).collect();
        let old_hashes = Hashes {
            pcm: None,
            ..hashes(1)
        };
        assert_eq!(
            got,
            vec![None, None, Some(old_hashes.clone()), Some(old_hashes)]
        );
        // hashed again, the entry is upgraded
        cache.put(&files[0], &hashes(1));
        assert_eq!(cache.get(&files[0]), Some(hashes(1)));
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
    fn a_drive_keyed_cache_does_not_care_where_the_drive_is_mounted() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let cache_file = base.join("hash-cache.json");
        let first_mount = base.join("mnt1");
        let file = scan_file(&first_mount, "Music/a.flac", b"abc");
        let keys = drive("1234-ABCD", &first_mount);
        let mut cache = HashCache::load(Some(cache_file.clone()), keys);
        cache.put(&file, &hashes(1));
        cache.save().unwrap();

        // the same drive, mounted elsewhere: the same file at the same place on it
        let second_mount = base.join("mnt2");
        std::fs::create_dir_all(&second_mount).unwrap();
        let moved = ScanFile {
            path: second_mount.join("Music/a.flac"),
            ..file.clone()
        };
        let keys = drive("1234-ABCD", &second_mount);
        let again = HashCache::load(Some(cache_file.clone()), keys);
        assert_eq!(again.get(&moved), Some(hashes(1)));

        // another drive with the same file names knows nothing of it
        let other = HashCache::load(Some(cache_file), drive("FFFF-0000", &first_mount));
        assert_eq!(other.get(&file), None);
    }

    #[test]
    fn a_drive_is_identified_by_something_that_can_be_part_of_a_key() {
        assert_eq!(FsUuid::new("1234-ABCD").unwrap().as_str(), "1234-ABCD");
        assert_eq!(FsUuid::new(""), Err(FsUuidError::Empty));
        assert_eq!(FsUuid::new("a:b"), Err(FsUuidError::Colon));
    }

    #[test]
    fn the_mount_point_of_a_drive_is_made_canonical() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let mount = base.join("mnt");
        std::fs::create_dir_all(&mount).unwrap();
        std::os::unix::fs::symlink(&mount, base.join("alias")).unwrap();
        // a file under the real mount point is keyed the same by either name
        let file = scan_file(&mount, "a.flac", b"abc");
        let mut cache = HashCache::load(None, drive("1234-ABCD", &base.join("alias")));
        cache.put(&file, &hashes(1));
        assert_eq!(cache.get(&file), Some(hashes(1)));
        // and a mount point that is not there is an error
        let id = FsUuid::new("1234-ABCD").unwrap();
        assert!(KeyScheme::drive(id, &base.join("nowhere")).is_err());
    }

    #[test]
    fn a_file_outside_the_mount_point_is_an_error_not_a_guess() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let mount = base.join("mnt");
        std::fs::create_dir_all(&mount).unwrap();
        let inside = scan_file(&mount, "a.flac", b"abc");
        let outside = scan_file(&base.join("elsewhere"), "b.flac", b"abc");
        let cache = HashCache::load(None, drive("1234-ABCD", &mount));
        assert!(cache.check(std::slice::from_ref(&inside)).is_ok());
        let err = cache.check(&[inside, outside.clone()]).unwrap_err();
        assert!(err.to_string().contains("b.flac"), "{err}");
        assert_eq!(cache.get(&outside), None);
    }

    #[test]
    fn a_drive_keyed_cache_forgets_only_under_the_root_on_its_own_drive() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let cache_file = base.join("hash-cache.json");
        let mount = base.join("mnt");
        std::fs::create_dir_all(&mount).unwrap();
        let keys = |id: &str| drive(id, &mount);
        let kept = scan_file(&mount, "Music/kept.flac", b"abc");
        let gone = scan_file(&mount, "Music/gone.flac", b"abc");
        let elsewhere = scan_file(&mount, "Other/b.flac", b"abc");

        let mut other_drive = HashCache::load(Some(cache_file.clone()), keys("OTHER"));
        other_drive.put(&gone, &hashes(9));
        other_drive.save().unwrap();

        let mut cache = HashCache::load(Some(cache_file.clone()), keys("MINE"));
        for (file, n) in [(&kept, 1), (&gone, 2), (&elsewhere, 3)] {
            cache.put(file, &hashes(n));
        }
        cache.forget_unseen_under(&mount.join("Music"), std::slice::from_ref(&kept));
        assert_eq!(cache.get(&kept), Some(hashes(1)));
        assert_eq!(cache.get(&gone), None);
        assert_eq!(cache.get(&elsewhere), Some(hashes(3)));
        // what the other drive holds is not this scan's to forget
        assert!(cache.entries.contains_key("OTHER:Music/gone.flac"));
    }

    #[test]
    fn the_cache_file_is_private_to_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let mut cache = cache_in(dir.path());
        cache.put(&file, &hashes(1));
        cache.save().unwrap();
        let mode = std::fs::metadata(cache_path(dir.path()))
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
    fn a_damaged_cache_is_kept_aside_said_once_and_a_new_one_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let aside = cache_path(dir.path()).with_extension("json.damaged");
        for damage in [
            &b"not json at all"[..],
            b"{\"version\":1}",
            b"{\"version\":0,\"entries\":{}}",
            b"",
            b"\xff\xfe",
        ] {
            write(&cache_path(dir.path()), damage);
            let mut cache = cache_in(dir.path());
            assert_eq!(cache.get(&file), None);
            assert_eq!(
                cache.problem(),
                Some(&CacheProblem::Damaged {
                    file: cache_path(dir.path()),
                    aside: aside.clone(),
                })
            );
            assert!(cache.problem().unwrap().to_string().contains(".damaged"));
            // the damaged file is kept (an older one replaced), and a new cache saved
            assert_eq!(std::fs::read(&aside).unwrap(), damage);
            cache.put(&file, &hashes(1));
            cache.save().unwrap();
            let again = cache_in(dir.path());
            assert_eq!(again.problem(), None);
            assert_eq!(again.get(&file), Some(hashes(1)));
        }
    }

    #[test]
    fn a_cache_that_is_not_there_yet_is_no_problem_and_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let mut cache = cache_in(dir.path());
        assert_eq!(cache.problem(), None);
        cache.put(&file, &hashes(1));
        cache.save().unwrap();
        assert_eq!(cache_in(dir.path()).get(&file), Some(hashes(1)));
    }

    #[test]
    fn a_cache_file_that_cannot_be_read_is_not_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        // a folder where the file is: reading it fails, as an I/O error would
        std::fs::create_dir_all(cache_path(dir.path())).unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let mut cache = cache_in(dir.path());
        assert!(matches!(
            cache.problem(),
            Some(CacheProblem::Unreadable { .. })
        ));
        cache.put(&file, &hashes(1));
        assert!(cache.save().is_err());
        assert!(cache_path(dir.path()).is_dir(), "left as it was");
    }

    #[test]
    fn a_cache_of_another_version_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let mut cache = cache_in(dir.path());
        cache.put(&file, &hashes(1));
        cache.save().unwrap();
        let text = std::fs::read_to_string(cache_path(dir.path())).unwrap();
        std::fs::write(
            cache_path(dir.path()),
            text.replace("\"version\":1", "\"version\":2"),
        )
        .unwrap();
        let mut other = cache_in(dir.path());
        assert_eq!(other.get(&file), None);
        assert_eq!(
            other.problem(),
            Some(&CacheProblem::NewerVersion {
                file: cache_path(dir.path()),
                version: 2
            })
        );
        // a newer version's cache is not destroyed by this one
        other.put(&file, &hashes(2));
        assert!(other.save().is_err());
        assert!(std::fs::read_to_string(cache_path(dir.path()))
            .unwrap()
            .contains("\"version\":2"));
    }

    #[test]
    fn an_entry_that_holds_no_hash_is_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let mut cache = cache_in(dir.path());
        cache.put(&file, &hashes(1));
        cache.save().unwrap();
        let text = std::fs::read_to_string(cache_path(dir.path())).unwrap();
        let content = hashes(1).content.as_str().to_owned();
        std::fs::write(
            cache_path(dir.path()),
            text.replace(&content, "sha256:short"),
        )
        .unwrap();
        assert_eq!(cache_in(dir.path()).get(&file), None);
    }

    #[test]
    fn the_cache_holds_hashes_and_never_content() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"SECRET AUDIO BYTES");
        let mut cache = cache_in(dir.path());
        cache.put(&file, &hashes(1));
        cache.save().unwrap();
        let text = std::fs::read_to_string(cache_path(dir.path())).unwrap();
        assert!(!text.contains("SECRET"), "{text}");
        assert!(text.contains(hashes(1).content.as_str()), "{text}");
        assert!(text.contains(hashes(1).audio.unwrap().as_str()), "{text}");
    }

    #[test]
    fn a_cache_that_is_not_kept_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let file = scan_file(dir.path(), "a.flac", b"abc");
        let mut cache = HashCache::load(None, KeyScheme::path());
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
}
