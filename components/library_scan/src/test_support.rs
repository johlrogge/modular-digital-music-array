//! Helpers for tests of this crate and of the crates that use it (feature `test-support`).

use crate::hash::Hashes;
use crate::scan::ScanFile;
use library_ipc_client::{AudioHash, CanonicalHash, ContentHash, PcmHash};
use std::path::Path;

/// `bytes` written to `path`, with the folders above it made.
pub fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// A file written under `dir`, as the walk would find it.
pub fn scan_file(dir: &Path, name: &str, bytes: &[u8]) -> ScanFile {
    let path = dir.join(name);
    write(&path, bytes);
    let meta = std::fs::metadata(&path).unwrap();
    ScanFile::of(path, name.to_string(), &meta)
}

/// Hashes that differ by `n`.
pub fn hashes(n: u8) -> Hashes {
    Hashes {
        content: ContentHash::from(CanonicalHash::from_sha256([n; 32])),
        audio: Some(AudioHash::from_sha256_v1([n; 32])),
        pcm: Some(PcmHash::from_sha256_v1([n; 32])),
    }
}
