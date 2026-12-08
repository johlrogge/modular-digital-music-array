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

/// What kind of file system a path is on, as far as the system tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsKind {
    /// FAT (FAT12/16/32: `vfat` and `msdos`).
    Vfat,
    /// exFAT.
    Exfat,
    /// Another file system, by name.
    Other(String),
    /// The system does not say (or not on this platform).
    Unknown,
}

impl std::fmt::Display for FsKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Vfat => f.write_str("vfat"),
            Self::Exfat => f.write_str("exfat"),
            Self::Other(name) => f.write_str(name),
            Self::Unknown => f.write_str("unknown"),
        }
    }
}

/// The kind of a Linux `statfs` `f_type` magic number.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn kind_from_f_type(f_type: u64) -> FsKind {
    // The magic numbers of linux/magic.h; the field is signed and 32 bits wide on some targets.
    match f_type & 0xFFFF_FFFF {
        0x4d44 => FsKind::Vfat,
        0x2011_BAB0 => FsKind::Exfat,
        0xEF53 => FsKind::Other("ext4".into()),
        0x0102_1994 => FsKind::Other("tmpfs".into()),
        0x9123_683E => FsKind::Other("btrfs".into()),
        0x5846_5342 => FsKind::Other("xfs".into()),
        0x5346_544e | 0x7366_746e => FsKind::Other("ntfs".into()),
        0x6573_5546 => FsKind::Other("fuse".into()),
        other => FsKind::Other(format!("type 0x{other:x}")),
    }
}

/// The kind of a macOS `statfs` `f_fstypename`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn kind_from_name(name: &str) -> FsKind {
    match name {
        "msdos" | "vfat" => FsKind::Vfat,
        "exfat" => FsKind::Exfat,
        "" => FsKind::Unknown,
        other => FsKind::Other(other.to_string()),
    }
}

/// The kind of file system holding `path` (`statfs`): `f_type` on Linux, `f_fstypename` on macOS,
/// [`FsKind::Unknown`] elsewhere.
#[allow(clippy::unnecessary_cast)] // the field widths differ by platform
pub fn fs_kind(path: &Path) -> io::Result<FsKind> {
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    // SAFETY: `path` is a valid NUL-terminated string and `stat` is a plain struct that
    // statfs fills in.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(path.as_ptr(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    #[cfg(target_os = "linux")]
    {
        Ok(kind_from_f_type(stat.f_type as u64))
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: f_fstypename is a NUL-terminated C string within its array.
        let name = unsafe { std::ffi::CStr::from_ptr(stat.f_fstypename.as_ptr()) };
        Ok(kind_from_name(&name.to_string_lossy()))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = stat;
        Ok(FsKind::Unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn linux_magic_numbers_map_to_kinds() {
        assert_eq!(kind_from_f_type(0x4d44), FsKind::Vfat);
        assert_eq!(kind_from_f_type(0x2011_BAB0), FsKind::Exfat);
        // Sign-extended on a 32-bit target.
        assert_eq!(kind_from_f_type(0xFFFF_FFFF_2011_BAB0), FsKind::Exfat);
        assert_eq!(kind_from_f_type(0xEF53), FsKind::Other("ext4".into()));
        assert_eq!(
            kind_from_f_type(0x1234),
            FsKind::Other("type 0x1234".into())
        );
    }

    #[test]
    fn macos_type_names_map_to_kinds() {
        assert_eq!(kind_from_name("msdos"), FsKind::Vfat);
        assert_eq!(kind_from_name("exfat"), FsKind::Exfat);
        assert_eq!(kind_from_name("apfs"), FsKind::Other("apfs".into()));
        assert_eq!(kind_from_name(""), FsKind::Unknown);
    }

    #[test]
    fn a_directory_has_a_kind_and_a_missing_path_is_an_error() {
        let dir = TempDir::new().unwrap();
        fs_kind(dir.path()).unwrap();
        let error = fs_kind(&dir.path().join("missing")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn kinds_display_their_names() {
        assert_eq!(FsKind::Vfat.to_string(), "vfat");
        assert_eq!(FsKind::Exfat.to_string(), "exfat");
        assert_eq!(FsKind::Other("ext4".into()).to_string(), "ext4");
        assert_eq!(FsKind::Unknown.to_string(), "unknown");
    }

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
