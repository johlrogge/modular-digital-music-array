//! The stick input of `mdma rekordbox import` (ADR-057, release 1), its host side: detect
//! (a folder holding `PIONEER/rekordbox/export.pdb`) and identify (hash the audio the pdb
//! lists, ask the node's `KnownFiles`). Reading and resolving the stick are
//! `rekordbox_import::stick`'s.
//!
//! The stick is only ever read through `stick-files` (read-only, confined to the stick), and
//! the hash cache is the OS cache's, never a file on the stick.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use color_eyre::Result;
use hicli::Arg;
use library_scan::{scan_single_file, Outcome, ScanFile};
use mdma_client::LibraryBackend;
use pioneer_import::StickTrack;
use rekordbox_import::ladder::{Bucket, L0Facts, Stat};
use rekordbox_import::stick::{states_of, stick_path, EXPORT_PDB};
use stick_files::StickFiles;

use crate::upload_plan::{plan_files, require_known_files};

// ---------------------------------------------------------------------------------------------
// Detect

/// What the import path names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ImportSource {
    /// A rekordbox XML file.
    Xml(PathBuf),
    /// The root of a rekordbox USB stick.
    Stick(PathBuf),
}

impl ImportSource {
    /// A file is an XML import; a folder with `PIONEER/rekordbox/export.pdb` is a stick; any
    /// other folder is refused (more likely a mistake than an XML import).
    pub(crate) fn of(path: &Path) -> Result<Self, String> {
        if path.is_file() {
            Ok(Self::Xml(path.to_path_buf()))
        } else if path.is_dir() {
            let pdb = path.join(EXPORT_PDB);
            if pdb.is_file() {
                Ok(Self::Stick(path.to_path_buf()))
            } else {
                Err(format!(
                    "not a rekordbox stick: {} not found (an XML import takes the .xml file)",
                    pdb.display()
                ))
            }
        } else if path.exists() {
            Err("not a file or a folder".to_string())
        } else {
            Err("file does not exist".to_string())
        }
    }
}

/// A rekordbox XML file, or the root folder of a rekordbox USB stick (the one holding PIONEER/)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "PATH", complete = files)]
pub(crate) struct ImportPath(pub ImportSource);

impl FromStr for ImportPath {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        ImportSource::of(Path::new(s)).map(Self)
    }
}

// ---------------------------------------------------------------------------------------------
// Identify

/// What the node says about each audio file the stick's tracks name, by stick path.
///
/// The files are hashed through the shared scan (the OS hash cache, never a file on the
/// stick) and the node is asked through `KnownFiles`, as `mdma upload` does. A file that
/// cannot be read is warned about on `err` and has no state: its track goes through the
/// metadata ladder.
pub(crate) fn identify(
    library: &LibraryBackend,
    stick: &StickFiles,
    tracks: &[StickTrack],
    cache_file: Option<PathBuf>,
    err: &mut dyn Write,
) -> Result<HashMap<String, Bucket>> {
    // An old node fails now, not after the hashing.
    require_known_files(library)?;

    let mut seen = HashSet::new();
    let mut files: Vec<ScanFile> = Vec::new();
    for track in tracks {
        let stick_path = &track.audio_path;
        if !seen.insert(stick_path) {
            continue;
        }
        match scanned(stick, stick_path) {
            Ok(mut file) => {
                // Called by its stick path: unique, and what the plan is keyed by.
                file.name = stick_path.clone();
                files.push(file);
            }
            Err(reason) => writeln!(err, "warning: {stick_path}: {reason}; not hashed")?,
        }
    }
    if files.is_empty() {
        return Ok(HashMap::new());
    }
    let planned = plan_files(library, files, cache_file, None)?;
    for planned in &planned {
        if let Outcome::Unreadable(failure) = &planned.outcome {
            writeln!(
                err,
                "warning: {}: {}; not hashed",
                planned.file.name, failure.reason
            )?;
        }
    }
    // (the metadata ladder is asked after, by `resolve`: nothing is probed here)
    let sizes: HashMap<&str, u64> = planned
        .iter()
        .map(|planned| (planned.file.name.as_str(), planned.file.size))
        .collect();
    Ok(states_of(&planned, |name| {
        L0Facts::unprobed(Stat::of(sizes.get(name).copied()))
    }))
}

/// The audio file at `pdb_path` on `stick`, as the walk of an upload would find it.
///
/// The shared scan hashes by file-system path, so the file is named below the stick's root
/// once `stick` has confirmed it is a file on the stick (links that lead out are refused).
fn scanned(stick: &StickFiles, pdb_path: &str) -> Result<ScanFile, String> {
    let path = stick_path(pdb_path)
        .filter(|path| stick.exists(path))
        .map(|path| stick.root().join(path.as_path()))
        .ok_or_else(|| "the file is not on the stick".to_string())?;
    let scan = scan_single_file(&path).map_err(|e| e.to_string())?;
    let left_out = scan
        .unsupported
        .into_iter()
        .chain(scan.unreadable)
        .next()
        .map(|(_, reason)| reason);
    scan.files
        .into_iter()
        .next()
        .ok_or_else(|| left_out.unwrap_or_else(|| "the file is left out".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_stick_root_is_a_stick_a_file_is_xml_and_other_folders_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let stick = dir.path().join("stick");
        std::fs::create_dir_all(stick.join("PIONEER/rekordbox")).unwrap();
        std::fs::write(stick.join(EXPORT_PDB), b"pdb").unwrap();
        let xml = dir.path().join("rekordbox.xml");
        std::fs::write(&xml, b"<DJ_PLAYLISTS/>").unwrap();
        let empty = dir.path().join("empty");
        std::fs::create_dir(&empty).unwrap();

        assert_eq!(ImportSource::of(&stick), Ok(ImportSource::Stick(stick)));
        assert_eq!(ImportSource::of(&xml), Ok(ImportSource::Xml(xml)));
        assert_eq!(
            ImportSource::of(&empty),
            Err(format!(
                "not a rekordbox stick: {}/PIONEER/rekordbox/export.pdb not found \
                 (an XML import takes the .xml file)",
                empty.display()
            ))
        );
        assert_eq!(
            "/definitely/not/here.xml".parse::<ImportPath>(),
            Err("file does not exist".to_string())
        );
    }
}
