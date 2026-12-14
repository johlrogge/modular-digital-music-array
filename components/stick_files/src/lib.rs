//! The files of a mounted stick: MDMA's own file access to a rekordbox (or any) USB stick.
//!
//! Every read is confined to the stick. A [`StickPath`] cannot name anything above the root
//! (no `..`, not absolute, not empty); a link on the stick is followed only while it stays on
//! the stick, so a link cannot lead a read to a file elsewhere. Files are only ever opened
//! read-only. The format of what is read (pdb, ANLZ) is not this crate's: it hands out bytes.

use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};

mod path;

pub use path::{StickPath, StickPathError};

/// The files of one mounted stick, read-only.
#[derive(Debug)]
pub struct StickFiles {
    /// Canonical: what every file read must still be below once links are followed.
    root: PathBuf,
    /// The folder of a test stick (`with_files`), removed with the stick.
    #[cfg(any(test, feature = "test-support"))]
    _folder: Option<tempfile::TempDir>,
}

impl StickFiles {
    /// The stick mounted at `root` (a folder).
    pub fn open(root: &Path) -> io::Result<Self> {
        let canonical = root.canonicalize()?;
        if !canonical.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                format!("{}: a stick is a folder", root.display()),
            ));
        }
        Ok(Self {
            root: canonical,
            #[cfg(any(test, feature = "test-support"))]
            _folder: None,
        })
    }

    /// A stick holding `files`, written to a folder that is removed with the stick.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_files(files: impl IntoIterator<Item = (StickPath, Vec<u8>)>) -> io::Result<Self> {
        let folder = tempfile::tempdir()?;
        for (path, bytes) in files {
            let file = folder.path().join(path.as_path());
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(file, bytes)?;
        }
        let mut stick = Self::open(folder.path())?;
        stick._folder = Some(folder);
        Ok(stick)
    }

    /// Where the stick is mounted (canonical): what a file on it is named by, below this.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether a file is at `path`, on the stick.
    pub fn exists(&self, path: &StickPath) -> bool {
        self.open_file(path).is_ok()
    }

    /// The size of the file at `path`, in bytes.
    pub fn size(&self, path: &StickPath) -> io::Result<u64> {
        Ok(self.open_file(path)?.metadata()?.len())
    }

    /// The file at `path`, to read from the start or anywhere (hashing, copying).
    pub fn reader(&self, path: &StickPath) -> io::Result<impl Read + Seek> {
        self.open_file(path)
    }

    /// The bytes of the file at `path`: for small files (the pdb, the analysis files).
    pub fn read(&self, path: &StickPath) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.open_file(path)?.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// The file at `path`, opened read-only: found with links followed, and refused unless
    /// it is still on the stick and is a file.
    fn open_file(&self, path: &StickPath) -> io::Result<File> {
        let real = self.root.join(path.as_path()).canonicalize()?;
        if !real.starts_with(&self.root) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{path}: leads out of the stick"),
            ));
        }
        let file = File::open(&real)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{path}: no such file on the stick"),
            ));
        }
        Ok(file)
    }
}

/// What any stick answers: files, sizes, bytes, readers; folders and missing files.
#[cfg(test)]
mod reading {
    use super::*;
    use std::io::{ErrorKind, Read, Seek, SeekFrom};

    fn path(text: &str) -> StickPath {
        StickPath::new(text).unwrap()
    }

    fn pdb() -> StickPath {
        path("PIONEER/rekordbox/export.pdb")
    }

    fn stick() -> StickFiles {
        StickFiles::with_files([
            (pdb(), b"the pdb".to_vec()),
            (path("Contents/A/b.aiff"), b"0123456789".to_vec()),
            (path("Contents/empty.aiff"), Vec::new()),
        ])
        .unwrap()
    }

    #[test]
    fn a_file_on_the_stick_is_there_with_its_size_and_bytes() {
        let stick = stick();
        assert!(stick.exists(&pdb()));
        assert_eq!(stick.size(&pdb()).unwrap(), 7);
        assert_eq!(stick.read(&pdb()).unwrap(), b"the pdb".to_vec());
    }

    #[test]
    fn a_reader_reads_the_file_from_anywhere() {
        let stick = stick();
        let mut reader = stick.reader(&path("Contents/A/b.aiff")).unwrap();
        let mut all = Vec::new();
        reader.read_to_end(&mut all).unwrap();
        assert_eq!(all, b"0123456789".to_vec());

        reader.seek(SeekFrom::Start(6)).unwrap();
        let mut tail = String::new();
        reader.read_to_string(&mut tail).unwrap();
        assert_eq!(tail, "6789");
    }

    #[test]
    fn an_empty_file_is_there_and_empty() {
        let stick = stick();
        let empty = path("Contents/empty.aiff");
        assert!(stick.exists(&empty));
        assert_eq!(stick.size(&empty).unwrap(), 0);
        assert_eq!(stick.read(&empty).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn a_file_that_is_not_there_is_not_found() {
        let stick = stick();
        let missing = path("Contents/missing.aiff");
        assert!(!stick.exists(&missing));
        assert_eq!(
            stick.size(&missing).unwrap_err().kind(),
            ErrorKind::NotFound
        );
        assert_eq!(
            stick.read(&missing).unwrap_err().kind(),
            ErrorKind::NotFound
        );
        assert!(stick.reader(&missing).is_err());
    }

    #[test]
    fn a_folder_is_not_a_file() {
        let stick = stick();
        for folder in ["PIONEER", "PIONEER/rekordbox", "Contents/A"] {
            let folder = path(folder);
            assert!(!stick.exists(&folder), "{folder}");
            assert_eq!(
                stick.read(&folder).unwrap_err().kind(),
                ErrorKind::NotFound,
                "{folder}"
            );
        }
    }

    #[test]
    fn nothing_above_the_stick_can_be_named() {
        for outside in ["", "/etc/passwd", "../x", "Contents/../../etc/passwd"] {
            assert!(StickPath::new(outside).is_err(), "{outside}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::os::unix::fs::symlink;

    fn path(text: &str) -> StickPath {
        StickPath::new(text).unwrap()
    }

    /// A stick with `Contents/real.aiff`, and links to a file and a folder outside it.
    fn stick_with_links_out() -> (tempfile::TempDir, tempfile::TempDir, StickFiles) {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.aiff"), b"secret").unwrap();
        let stick = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(stick.path().join("Contents")).unwrap();
        std::fs::write(stick.path().join("Contents/real.aiff"), b"audio").unwrap();
        symlink(
            outside.path().join("secret.aiff"),
            stick.path().join("Contents/link.aiff"),
        )
        .unwrap();
        symlink(outside.path(), stick.path().join("Contents/dir")).unwrap();
        let files = StickFiles::open(stick.path()).unwrap();
        (outside, stick, files)
    }

    #[test]
    fn a_link_that_leads_out_of_the_stick_is_not_followed() {
        let (_outside, _stick, files) = stick_with_links_out();
        assert_eq!(files.read(&path("Contents/real.aiff")).unwrap(), b"audio");

        let link = path("Contents/link.aiff");
        assert!(!files.exists(&link));
        assert_eq!(
            files.read(&link).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(files.size(&link).is_err());
        assert!(files.reader(&link).is_err());
    }

    #[test]
    fn a_folder_link_that_leads_out_of_the_stick_is_not_followed() {
        let (_outside, _stick, files) = stick_with_links_out();
        let through = path("Contents/dir/secret.aiff");
        assert!(!files.exists(&through));
        assert_eq!(
            files.read(&through).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn a_link_that_stays_on_the_stick_is_followed() {
        let (_outside, stick, files) = stick_with_links_out();
        symlink("real.aiff", stick.path().join("Contents/alias.aiff")).unwrap();
        assert_eq!(files.read(&path("Contents/alias.aiff")).unwrap(), b"audio");
    }

    #[test]
    fn a_stick_mounted_through_a_link_is_read_where_it_is() {
        let (_outside, stick, _files) = stick_with_links_out();
        let elsewhere = tempfile::tempdir().unwrap();
        let mount = elsewhere.path().join("mount");
        symlink(stick.path(), &mount).unwrap();

        let files = StickFiles::open(&mount).unwrap();
        assert_eq!(files.root(), stick.path().canonicalize().unwrap());
        assert_eq!(files.read(&path("Contents/real.aiff")).unwrap(), b"audio");
    }

    #[test]
    fn a_stick_is_a_folder() {
        let (_outside, stick, _files) = stick_with_links_out();
        let error = StickFiles::open(&stick.path().join("Contents/real.aiff")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotADirectory);
        let error = StickFiles::open(&stick.path().join("missing")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}
