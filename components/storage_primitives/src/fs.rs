//! What the file system says about itself. Apart from the pure types in the
//! crate root because it asks the operating system.

use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;

use crate::ByteSize;

/// Bytes available in the directory's file system: [`available_bytes`] in production, an
/// injected probe in tests.
pub type FreeSpace = Arc<dyn Fn(&Path) -> io::Result<ByteSize> + Send + Sync>;

/// Bytes available to an unprivileged writer in the file system holding `path`
/// (`statvfs`).
#[allow(clippy::unnecessary_cast)] // the field widths differ by platform
pub fn available_bytes(path: &Path) -> io::Result<ByteSize> {
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    // SAFETY: `path` is a valid NUL-terminated string and `stat` is a plain
    // struct that statvfs fills in.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(ByteSize::new(
        (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn a_directory_reports_the_space_of_its_file_system() {
        let dir = TempDir::new().unwrap();
        assert!(available_bytes(dir.path()).unwrap() > ByteSize::new(0));
    }

    #[test]
    fn a_missing_path_is_an_error() {
        let dir = TempDir::new().unwrap();
        let error = available_bytes(&dir.path().join("missing")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn a_path_with_a_nul_byte_is_invalid_input() {
        let error = available_bytes(Path::new("a\0b")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}
