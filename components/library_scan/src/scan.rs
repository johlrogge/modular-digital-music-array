//! The walk: which audio files lie under a folder, and which are left out and why.

use inbox_utils::{is_audio_file, is_ingestible_audio};
use library_ipc_client::InboxPath;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// What the files of a scan are called in the report, and in the inbox: `<label>/<path
/// inside the folder>`. Always one safe folder name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label(String);

/// The longest label, in bytes.
pub const MAX_LABEL_LEN: usize = 100;

/// Why a label could not be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LabelError {
    /// Nothing is left of the name: it is empty, or all dots.
    #[error("the name is empty")]
    Empty,
}

impl Label {
    /// A label from a name, which may be anything a folder or a file can be called:
    /// `/`, `\` and NUL become `_`, leading dots (hidden, `.` and `..`) are dropped, and
    /// the name is cut to [`MAX_LABEL_LEN`] bytes.
    pub fn new(name: &str) -> Result<Self, LabelError> {
        let cleaned: String = name
            .chars()
            .map(|c| {
                if matches!(c, '/' | '\\' | '\0') {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let mut label = cleaned.trim_start_matches('.');
        if label.is_empty() {
            return Err(LabelError::Empty);
        }
        if label.len() > MAX_LABEL_LEN {
            let mut end = MAX_LABEL_LEN;
            while !label.is_char_boundary(end) {
                end -= 1;
            }
            label = &label[..end];
        }
        Ok(Self(label.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What the walk does with links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Links {
    /// A link to a file is the file, kept by the path of the link; a link to a folder is
    /// left alone, without a word.
    FollowFiles,
    /// A link, to a file or a folder, is not followed: it is reported as unsupported.
    Never,
}

/// An audio file to import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanFile {
    pub path: PathBuf,
    /// What the file is called in the report: `<label>/<path inside it>`.
    pub name: String,
    pub size: u64,
    /// When the file was last changed, in ns since the epoch, if the file system says.
    pub mtime_ns: Option<u64>,
    /// The device and the inode the walk saw: what a later open checks it is still the
    /// same file by (not kept in the hash cache).
    pub dev: u64,
    pub ino: u64,
}

impl ScanFile {
    /// Whether `meta` (of the file, followed) still describes it as it was scanned: the same
    /// size and modification time.
    pub fn is_as_scanned(&self, meta: &std::fs::Metadata) -> bool {
        meta.len() == self.size && mtime_ns(meta) == self.mtime_ns
    }

    /// The file at `path`, called `name`, as `meta` (of the path, followed) describes it.
    pub(crate) fn of(path: PathBuf, name: String, meta: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            path,
            name,
            size: meta.len(),
            mtime_ns: mtime_ns(meta),
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
}

/// What a scan found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Scan {
    /// What was scanned: the folder (or file) as given. The caller canonicalizes it, if
    /// the paths of the files are to be compared with others.
    pub root: PathBuf,
    /// Ingestible audio, in name order.
    pub files: Vec<ScanFile>,
    /// What was left out because the library cannot hold it, with why: a name the inbox
    /// cannot hold (not UTF-8, not an `InboxPath`), a tree deeper than
    /// `InboxPath::MAX_DEPTH`, a link under `Links::Never`, a file that is no regular
    /// file, or audio the library does not take.
    pub unsupported: Vec<(String, String)>,
    /// Folders and files that could not be read, or are empty, with why.
    pub unreadable: Vec<(String, String)>,
}

impl Scan {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

pub(crate) fn mtime_ns(meta: &std::fs::Metadata) -> Option<u64> {
    let since_epoch = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(since_epoch.as_nanos()).ok()
}

const EMPTY: &str = "empty (possibly a compressed macOS file)";

/// A scan of the one audio file at `path`, called by its file name.
///
/// As the walk checks every file: a name the inbox would refuse is unsupported, and an
/// empty file is unreadable.
pub fn scan_single_file(path: &Path) -> std::io::Result<Scan> {
    let meta = std::fs::metadata(path)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut scan = Scan {
        root: path.to_path_buf(),
        ..Scan::default()
    };
    match InboxPath::new(&name) {
        Err(e) => scan.unsupported.push((name, e.to_string())),
        Ok(_) if meta.len() == 0 => scan.unreadable.push((name, EMPTY.to_string())),
        Ok(_) => scan
            .files
            .push(ScanFile::of(path.to_path_buf(), name, &meta)),
    }
    Ok(scan)
}

/// Every ingestible audio file under `root`, called `<label>/<path inside root>`.
///
/// Hidden files and folders (a leading dot: `.DS_Store`, `._x`) are skipped without a
/// word, as the inbox cannot hold them, and so is everything that is no audio. A file
/// whose name is not an `InboxPath` (not UTF-8, in a tree deeper than
/// `InboxPath::MAX_DEPTH`) is reported as unsupported, and a folder that deep is not read.
/// An audio file that is empty is unreadable; one that is no regular file (a pipe, a
/// device) is unsupported. What is done with links is up to `links`.
pub fn scan_folder(root: &Path, label: &Label, links: Links) -> Scan {
    let mut scan = Scan {
        root: root.to_path_buf(),
        ..Scan::default()
    };
    visit(root, label.as_str(), links, &mut scan);
    scan.files.sort_by(|a, b| a.name.cmp(&b.name));
    scan.unsupported.sort();
    scan
}

fn visit(dir: &Path, prefix: &str, links: Links, scan: &mut Scan) {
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
        if kind.is_symlink() && links == Links::Never {
            scan.unsupported.push((name, "a link".to_string()));
            continue;
        }
        if kind.is_dir() {
            if name.matches('/').count() >= InboxPath::MAX_DEPTH {
                scan.unsupported.push((
                    name,
                    format!("more than {} folders deep", InboxPath::MAX_DEPTH),
                ));
            } else {
                visit(&path, &name, links, scan);
            }
            continue;
        }
        // A link to a file counts as the file; a link to a folder is left alone.
        let meta = match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => meta,
            Ok(meta) if meta.is_dir() => continue,
            Ok(_) => {
                if is_audio_file(&path) {
                    scan.unsupported
                        .push((name, "not a regular file".to_string()));
                }
                continue;
            }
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
            if meta.len() == 0 {
                scan.unreadable.push((name, EMPTY.to_string()));
                continue;
            }
            scan.files.push(ScanFile::of(path, name, &meta));
        } else if is_audio_file(&path) {
            scan.unsupported
                .push((name, "not a format the library takes".to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::write;
    use pretty_assertions::assert_eq;

    fn names(scan: &Scan) -> Vec<&str> {
        scan.files.iter().map(|f| f.name.as_str()).collect()
    }

    fn label(name: &str) -> Label {
        Label::new(name).unwrap()
    }

    fn walk(root: &Path, name: &str) -> Scan {
        scan_folder(root, &label(name), Links::FollowFiles)
    }

    // ---- labels -------------------------------------------------------------------------

    #[test]
    fn a_normal_name_is_a_label_as_it_is() {
        for name in ["Music", "Friday Night 2024", "Björk – Vespertine", "a.b"] {
            assert_eq!(label(name).as_str(), name);
        }
    }

    #[test]
    fn a_label_is_one_safe_folder_name() {
        assert_eq!(label("a/b\\c").as_str(), "a_b_c");
        assert_eq!(label("a\0b").as_str(), "a_b");
        assert_eq!(label("..hidden").as_str(), "hidden");
        assert_eq!(label("../../etc").as_str(), "_.._etc");
    }

    #[test]
    fn a_name_with_nothing_in_it_is_no_label() {
        for name in ["", ".", "..", "...."] {
            assert_eq!(Label::new(name), Err(LabelError::Empty), "{name:?}");
        }
    }

    #[test]
    fn a_long_label_is_cut_on_a_character_boundary() {
        let long = "å".repeat(MAX_LABEL_LEN);
        let cut = label(&long);
        assert!(cut.as_str().len() <= MAX_LABEL_LEN);
        assert!(cut.as_str().chars().all(|c| c == 'å'));
        assert_eq!(label(&"x".repeat(500)).as_str().len(), MAX_LABEL_LEN);
    }

    #[test]
    fn a_label_is_never_cut_inside_a_character() {
        // one byte, then two-byte characters: the limit falls inside one
        let name = format!("a{}", "å".repeat(MAX_LABEL_LEN));
        let cut = label(&name);
        assert_eq!(cut.as_str().len(), MAX_LABEL_LEN - 1);
        assert!(cut.as_str().starts_with('a'));
    }

    #[test]
    fn a_link_to_nothing_is_unreadable_and_a_name_that_is_no_text_is_unsupported() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Music");
        write(&root.join("real.flac"), b"x");
        std::os::unix::fs::symlink(dir.path().join("gone.flac"), root.join("dangling.flac"))
            .unwrap();
        write(
            &root.join(std::ffi::OsStr::from_bytes(b"bad-\xff-name.flac")),
            b"x",
        );
        let scan = walk(&root, "Music");
        assert_eq!(names(&scan), vec!["Music/real.flac"]);
        assert_eq!(scan.unreadable.len(), 1, "{:?}", scan.unreadable);
        assert_eq!(scan.unreadable[0].0, "Music/dangling.flac");
        assert_eq!(scan.unsupported.len(), 1, "{:?}", scan.unsupported);
        assert_eq!(scan.unsupported[0].1, "the name is not UTF-8");
    }

    // ---- the walk -----------------------------------------------------------------------

    #[test]
    fn the_walk_keeps_ingestible_audio_in_name_order_and_looks_in_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Music");
        for name in ["b.flac", "a.MP3", "sub/deep/c.wav", "sub/d.m4a", "e.aiff"] {
            write(&root.join(name), b"x");
        }
        let scan = walk(&root, "Music");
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
        let scan = walk(&root, "Music");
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
        let scan = walk(&root, "Music");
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
    fn a_linked_file_is_the_file_and_a_linked_folder_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Music");
        write(&root.join("real.flac"), b"xx");
        write(&dir.path().join("elsewhere/inside.flac"), b"x");
        std::os::unix::fs::symlink(root.join("real.flac"), root.join("link.flac")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("elsewhere"), root.join("linked-dir")).unwrap();
        let scan = walk(&root, "Music");
        assert_eq!(names(&scan), vec!["Music/link.flac", "Music/real.flac"]);
        // kept by the path of the link, as the cache key
        assert_eq!(scan.files[0].path, root.join("link.flac"));
        assert_eq!(scan.files[0].size, 2);
        assert_eq!(scan.unsupported, vec![]);
    }

    #[test]
    fn with_no_links_a_link_is_reported_not_followed_and_a_real_file_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Music");
        write(&root.join("real.flac"), b"xx");
        write(&dir.path().join("elsewhere/inside.flac"), b"x");
        std::os::unix::fs::symlink(root.join("real.flac"), root.join("link.flac")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("elsewhere"), root.join("linked-dir")).unwrap();
        let scan = scan_folder(&root, &label("Music"), Links::Never);
        assert_eq!(names(&scan), vec!["Music/real.flac"]);
        assert_eq!(
            scan.unsupported,
            vec![
                ("Music/link.flac".to_string(), "a link".to_string()),
                ("Music/linked-dir".to_string(), "a link".to_string()),
            ]
        );
    }

    #[test]
    fn an_audio_file_that_is_no_regular_file_is_unsupported_not_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Music");
        write(&root.join("ok.flac"), b"x");
        let pipe = std::ffi::CString::new(root.join("pipe.flac").to_str().unwrap()).unwrap();
        // SAFETY: a valid NUL-terminated path
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        let other = std::ffi::CString::new(root.join("pipe.txt").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(other.as_ptr(), 0o600) }, 0);
        for links in [Links::FollowFiles, Links::Never] {
            let scan = scan_folder(&root, &label("Music"), links);
            assert_eq!(names(&scan), vec!["Music/ok.flac"]);
            assert_eq!(
                scan.unsupported,
                vec![(
                    "Music/pipe.flac".to_string(),
                    "not a regular file".to_string()
                )],
                "{links:?}: what is no audio is still not mentioned"
            );
        }
    }

    #[test]
    fn an_empty_audio_file_is_unreadable_with_a_word_about_macos() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Music");
        write(&root.join("ok.flac"), b"x");
        write(&root.join("empty.flac"), b"");
        write(&root.join("empty.txt"), b"");
        let scan = walk(&root, "Music");
        assert_eq!(names(&scan), vec!["Music/ok.flac"]);
        assert_eq!(
            scan.unreadable,
            vec![(
                "Music/empty.flac".to_string(),
                "empty (possibly a compressed macOS file)".to_string()
            )]
        );
        assert_eq!(scan.unsupported, vec![]);
    }

    #[test]
    fn the_walk_reports_names_the_inbox_cannot_hold() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Music");
        write(&root.join("ok.flac"), b"x");
        let odd = root.join(std::ffi::OsStr::from_bytes(b"caf\xe9.flac"));
        std::fs::write(&odd, b"x").unwrap();
        let scan = walk(&root, "Music");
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
        let scan = walk(Path::new("/definitely/not/here"), "gone");
        assert_eq!(scan.files, vec![]);
        assert_eq!(scan.unreadable.len(), 1);
        assert_eq!(scan.unreadable[0].0, "gone");
    }

    #[test]
    fn a_single_file_is_a_scan_of_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("song.flac");
        write(&file, b"fLaC data");
        let scan = scan_single_file(&file).unwrap();
        assert_eq!(names(&scan), vec!["song.flac"]);
        assert_eq!(scan.files[0].size, 9);
        assert_eq!(scan.root, file);
    }

    #[test]
    fn a_single_file_with_a_name_the_inbox_refuses_is_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".hidden.flac");
        write(&file, b"fLaC data");
        let scan = scan_single_file(&file).unwrap();
        assert_eq!(scan.files, vec![]);
        assert_eq!(scan.unsupported.len(), 1);
        assert_eq!(scan.unsupported[0].0, ".hidden.flac");
        assert!(scan.unsupported[0].1.contains("hidden"));
    }

    #[test]
    fn an_empty_single_file_is_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("song.flac");
        write(&file, b"");
        let scan = scan_single_file(&file).unwrap();
        assert_eq!(scan.files, vec![]);
        assert_eq!(scan.unreadable.len(), 1);
        assert!(scan.unreadable[0].1.contains("empty"));
    }
}
