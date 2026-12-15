//! Copying one file of a drive into the inbox, verified (ADR-048 §3.6).
//!
//! The bytes are hashed while they are copied and the hash must be the one the plan was made of: a
//! file that changed after it was hashed (or was read wrongly) is a failure, never ingested. The
//! copy is written to a hidden `.part` file (the inbox does not show those to the library),
//! flushed to the disk, and put in its place without replacing anything: a name that is taken
//! by other content gets a suffix.

use library_ipc_client::{CanonicalHash, ContentHash, InboxPath};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// How much is read, hashed and written at a time, and how often a cancel is looked for.
pub const CHUNK: usize = 1 << 20;

/// How many names are tried for one file before giving up.
const MAX_SUFFIX: u32 = 99;

/// Why a file was not put in the inbox.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CopyError {
    #[error("cancelled")]
    Cancelled,
    /// What was copied is not what the plan hashed.
    #[error("changed since it was hashed: the copy's hash is not the plan's; plan again")]
    Mismatch,
    /// The drive could not be read (the kind says whether a second read may mend it).
    #[error("cannot read: {message}")]
    Read { kind: ErrorKind, message: String },
    /// The inbox's file system is full.
    #[error("{0}")]
    NoSpace(String),
    /// The inbox cannot take the file, and will not on a second try: every name for it is
    /// taken, the name is not one it can hold, or it may not be written (permissions, a
    /// read-only file system).
    #[error("{0}")]
    Permanent(String),
    /// Writing the inbox failed in a way a second try may mend.
    #[error("{0}")]
    Io(String),
}

fn failed(what: &str, path: &Path, e: &std::io::Error) -> CopyError {
    let message = format!("{what} {}: {e}", path.display());
    if e.kind() == ErrorKind::StorageFull {
        CopyError::NoSpace(message)
    } else if matches!(
        e.kind(),
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
    ) {
        CopyError::Permanent(message)
    } else {
        CopyError::Io(message)
    }
}

/// Where a file was put.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    /// The inbox path the library is asked to ingest.
    pub inbox: InboxPath,
    pub path: PathBuf,
    /// The inbox held this very file already (an earlier import of the same drive): nothing was
    /// copied.
    pub reused: bool,
}

/// The ContentHash of everything `reader` gives.
fn hash_of(reader: impl Read) -> std::io::Result<ContentHash> {
    audio_hash::content_hash_reader(reader).map(ContentHash::from)
}

fn open_nofollow(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// `name` (an inbox path) as its `n`th choice: the first is as it is, then `a (2).flac`,
/// `a (3).flac`...
fn candidate(name: &str, n: u32) -> String {
    if n <= 1 {
        return name.to_string();
    }
    let (dir, file) = name.rsplit_once('/').map_or(("", name), |(d, f)| (d, f));
    let (stem, ext) = match file.rfind('.') {
        Some(dot) if dot > 0 => (&file[..dot], &file[dot..]),
        _ => (file, ""),
    };
    let file = format!("{stem} ({n}){ext}");
    if dir.is_empty() {
        file
    } else {
        format!("{dir}/{file}")
    }
}

/// How `path` stands: free, taken by a file with the content `expected`, or taken by anything else.
enum Slot {
    Free,
    Same,
    Taken,
}

fn slot(path: &Path, expected: &ContentHash) -> Slot {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Slot::Free,
        Ok(meta) if meta.is_file() => match open_nofollow(path).and_then(hash_of) {
            Ok(found) if found == *expected => Slot::Same,
            _ => Slot::Taken,
        },
        _ => Slot::Taken,
    }
}

/// Write everything `source` gives to `part`, hashing it, and flush it to the disk.
fn write_part(
    source: &mut impl Read,
    part: &Path,
    cancel: &AtomicBool,
    chunk: usize,
    progress: &mut impl FnMut(u64),
) -> Result<ContentHash, CopyError> {
    use std::os::unix::fs::OpenOptionsExt;
    // A part left by a run that died is ours to remove.
    let _ = std::fs::remove_file(part);
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .custom_flags(libc::O_NOFOLLOW)
        .open(part)
        .map_err(|e| failed("cannot create", part, &e))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; chunk.max(1)];
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(CopyError::Cancelled);
        }
        let n = match source.read(&mut buffer) {
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(CopyError::Read {
                    kind: e.kind(),
                    message: e.to_string(),
                })
            }
        };
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        out.write_all(&buffer[..n])
            .map_err(|e| failed("cannot write", part, &e))?;
        progress(n as u64);
    }
    out.sync_all()
        .map_err(|e| failed("cannot flush", part, &e))?;
    Ok(ContentHash::from(CanonicalHash::from_sha256(
        hasher.finalize().into(),
    )))
}

fn sync_dir(dir: &Path) {
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
}

/// Copy `source` (a file opened by `library_scan::open_strict`) into `inbox_root` as `wanted`,
/// checking it is the content `expected`; `progress` is told the bytes of each chunk.
///
/// Nothing in the inbox is replaced: a name taken by other content gives way to `a (2).flac`.
/// A file of the same content that is there already is left as it is (`reused`). On a failure or
/// a cancel no part of the copy stays.
pub fn copy_into_inbox(
    mut source: impl Read,
    inbox_root: &Path,
    wanted: &InboxPath,
    expected: &ContentHash,
    cancel: &AtomicBool,
    chunk: usize,
    mut progress: impl FnMut(u64),
) -> Result<Placed, CopyError> {
    let placed = |name: &str, reused: bool| -> Result<Placed, CopyError> {
        Ok(Placed {
            inbox: InboxPath::new(name).map_err(|e| CopyError::Permanent(e.to_string()))?,
            path: inbox_root.join(name),
            reused,
        })
    };
    // The first name that is free; one that holds this very file is as good as a copy.
    let mut n = 1;
    let free = loop {
        let name = candidate(wanted.as_str(), n);
        match slot(&inbox_root.join(&name), expected) {
            Slot::Same => return placed(&name, true),
            Slot::Free => break n,
            Slot::Taken if n < MAX_SUFFIX => n += 1,
            Slot::Taken => {
                return Err(CopyError::Permanent(format!(
                    "{} and {MAX_SUFFIX} other names for it are taken in the inbox",
                    wanted.as_str()
                )))
            }
        }
    };
    let first = inbox_root.join(candidate(wanted.as_str(), free));
    let dir = first.parent().unwrap_or(inbox_root).to_path_buf();
    std::fs::create_dir_all(&dir).map_err(|e| failed("cannot make", &dir, &e))?;
    let file_name = first
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let part = dir.join(format!(".{file_name}.part"));

    let result = write_part(&mut source, &part, cancel, chunk, &mut progress).and_then(|got| {
        if got == *expected {
            Ok(())
        } else {
            Err(CopyError::Mismatch)
        }
    });
    if let Err(e) = result {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    // Put it in its place without replacing: a link fails if the name was taken meanwhile.
    for n in free..=MAX_SUFFIX {
        let name = candidate(wanted.as_str(), n);
        let target = inbox_root.join(&name);
        match std::fs::hard_link(&part, &target) {
            Ok(()) => {
                let _ = std::fs::remove_file(&part);
                sync_dir(&dir);
                return placed(&name, false);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                if matches!(slot(&target, expected), Slot::Same) {
                    let _ = std::fs::remove_file(&part);
                    return placed(&name, true);
                }
            }
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                return Err(failed("cannot put the copy in place at", &target, &e));
            }
        }
    }
    let _ = std::fs::remove_file(&part);
    Err(CopyError::Permanent(format!(
        "{} and {MAX_SUFFIX} other names for it are taken in the inbox",
        wanted.as_str()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::io::Cursor;

    fn content(bytes: &[u8]) -> ContentHash {
        hash_of(Cursor::new(bytes)).unwrap()
    }

    fn wanted(name: &str) -> InboxPath {
        InboxPath::new(name).unwrap()
    }

    /// Every file under `dir`, relative, sorted: hidden ones too.
    fn tree(dir: &Path) -> Vec<String> {
        fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, base, out);
                } else {
                    out.push(
                        path.strip_prefix(base)
                            .unwrap()
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, dir, &mut out);
        out.sort();
        out
    }

    fn copy(inbox: &Path, name: &str, bytes: &[u8]) -> Result<Placed, CopyError> {
        copy_into_inbox(
            Cursor::new(bytes.to_vec()),
            inbox,
            &wanted(name),
            &content(bytes),
            &AtomicBool::new(false),
            4,
            |_| {},
        )
    }

    #[test]
    fn a_file_is_copied_hashed_and_put_in_place_with_no_part_left() {
        let inbox = tempfile::tempdir().unwrap();
        let mut told = 0;
        let placed = copy_into_inbox(
            Cursor::new(b"0123456789".to_vec()),
            inbox.path(),
            &wanted("usb/MUSIC/a/b.flac"),
            &content(b"0123456789"),
            &AtomicBool::new(false),
            4,
            |n| told += n,
        )
        .unwrap();
        assert_eq!(placed.inbox.as_str(), "usb/MUSIC/a/b.flac");
        assert!(!placed.reused);
        assert_eq!(std::fs::read(&placed.path).unwrap(), b"0123456789");
        assert_eq!(told, 10, "the bytes are told as they are copied");
        assert_eq!(tree(inbox.path()), ["usb/MUSIC/a/b.flac"]);
    }

    #[test]
    fn a_copy_whose_hash_is_not_the_plans_is_a_failure_and_leaves_nothing() {
        let inbox = tempfile::tempdir().unwrap();
        let err = copy_into_inbox(
            Cursor::new(b"what the drive gives now".to_vec()),
            inbox.path(),
            &wanted("usb/MUSIC/a.flac"),
            &content(b"what the plan hashed"),
            &AtomicBool::new(false),
            4,
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err, CopyError::Mismatch);
        assert_eq!(tree(inbox.path()), Vec::<String>::new());
    }

    #[test]
    fn a_cancel_in_the_middle_of_a_copy_leaves_no_partial_file() {
        let inbox = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let mut chunks = 0;
        let err = copy_into_inbox(
            Cursor::new(vec![7u8; 40]),
            inbox.path(),
            &wanted("usb/MUSIC/big.flac"),
            &content(&[7u8; 40]),
            &cancel,
            4,
            |_| {
                chunks += 1;
                if chunks == 3 {
                    cancel.store(true, Ordering::SeqCst);
                }
            },
        )
        .unwrap_err();
        assert_eq!(err, CopyError::Cancelled);
        assert_eq!(chunks, 3, "stopped at the next chunk, not at the end");
        assert_eq!(tree(inbox.path()), Vec::<String>::new());
    }

    #[test]
    fn a_name_taken_by_other_content_gets_a_suffix_and_is_never_overwritten() {
        let inbox = tempfile::tempdir().unwrap();
        copy(inbox.path(), "usb/MUSIC/a.flac", b"first drive").unwrap();
        let second = copy(inbox.path(), "usb/MUSIC/a.flac", b"another drive").unwrap();
        assert_eq!(second.inbox.as_str(), "usb/MUSIC/a (2).flac");
        let third = copy(inbox.path(), "usb/MUSIC/a.flac", b"and a third").unwrap();
        assert_eq!(third.inbox.as_str(), "usb/MUSIC/a (3).flac");
        assert_eq!(
            std::fs::read(inbox.path().join("usb/MUSIC/a.flac")).unwrap(),
            b"first drive"
        );
        assert_eq!(
            tree(inbox.path()),
            [
                "usb/MUSIC/a (2).flac",
                "usb/MUSIC/a (3).flac",
                "usb/MUSIC/a.flac"
            ]
        );
    }

    #[test]
    fn the_same_file_again_lands_on_the_same_name_and_is_not_copied() {
        let inbox = tempfile::tempdir().unwrap();
        copy(inbox.path(), "usb/MUSIC/a.flac", b"first drive").unwrap();
        copy(inbox.path(), "usb/MUSIC/a.flac", b"another drive").unwrap();
        // the earlier file of this drive is found under its suffix as well
        let again = copy(inbox.path(), "usb/MUSIC/a.flac", b"another drive").unwrap();
        assert_eq!(
            (again.inbox.as_str(), again.reused),
            ("usb/MUSIC/a (2).flac", true)
        );
        let first = copy(inbox.path(), "usb/MUSIC/a.flac", b"first drive").unwrap();
        assert_eq!(
            (first.inbox.as_str(), first.reused),
            ("usb/MUSIC/a.flac", true)
        );
        assert_eq!(tree(inbox.path()).len(), 2);
    }

    #[test]
    fn a_link_in_the_way_is_not_followed_and_is_never_written_through() {
        let inbox = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(inbox.path().join("usb/MUSIC")).unwrap();
        let target = elsewhere.path().join("victim");
        std::fs::write(&target, b"precious").unwrap();
        std::os::unix::fs::symlink(&target, inbox.path().join("usb/MUSIC/a.flac")).unwrap();
        let placed = copy(inbox.path(), "usb/MUSIC/a.flac", b"music").unwrap();
        assert_eq!(placed.inbox.as_str(), "usb/MUSIC/a (2).flac");
        assert_eq!(std::fs::read(&target).unwrap(), b"precious");
    }

    #[test]
    fn a_stale_part_of_a_run_that_died_is_replaced() {
        let inbox = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(inbox.path().join("usb/MUSIC")).unwrap();
        std::fs::write(inbox.path().join("usb/MUSIC/.a.flac.part"), b"half").unwrap();
        let placed = copy(inbox.path(), "usb/MUSIC/a.flac", b"whole").unwrap();
        assert_eq!(std::fs::read(&placed.path).unwrap(), b"whole");
        assert_eq!(tree(inbox.path()), ["usb/MUSIC/a.flac"]);
    }

    #[test]
    fn suffixes_go_before_the_extension_and_keep_the_folder() {
        assert_eq!(candidate("usb/M/a.flac", 1), "usb/M/a.flac");
        assert_eq!(candidate("usb/M/a.flac", 2), "usb/M/a (2).flac");
        assert_eq!(candidate("usb/M/a.b.mp3", 3), "usb/M/a.b (3).mp3");
        assert_eq!(candidate("a.wav", 2), "a (2).wav");
        assert_eq!(candidate("usb/M/noext", 2), "usb/M/noext (2)");
    }
}
