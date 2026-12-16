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

/// A volume told apart from another by its own serial, not by its label: two sticks may both be
/// called `MDMA_TEST`. For FAT it is the volume serial number (`0123-4567`); on macOS the volume
/// UUID, which is derived from it. Lowercase letters, digits and `-`, so it fits in a fact key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VolumeId(String);

impl VolumeId {
    /// `None` for an empty text or one with anything but letters, digits and `-`.
    pub fn new(text: &str) -> Option<Self> {
        let valid =
            !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        valid.then(|| Self(text.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for VolumeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The volume holding a path: its id, and its label for showing (never for telling volumes apart).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub id: VolumeId,
    pub label: Option<String>,
}

/// The name of the entry among `entries` (name, device number) whose device is `dev`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn name_of_device(entries: impl IntoIterator<Item = (String, u64)>, dev: u64) -> Option<String> {
    entries
        .into_iter()
        .find_map(|(name, device)| (device == dev).then_some(name))
}

/// udev spells a label with `\xNN` for every byte it does not trust (`\x20` is a space).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn unescape_udev(name: &str) -> String {
    let mut out = Vec::with_capacity(name.len());
    let bytes = name.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let escaped = (bytes[at] == b'\\' && bytes.get(at + 1) == Some(&b'x'))
            .then(|| {
                name.get(at + 2..at + 4)
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            })
            .flatten();
        match escaped {
            Some(byte) => {
                out.push(byte);
                at += 4;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The text of a `<key>NAME</key><string>VALUE</string>` pair in the plist `diskutil info` prints.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn plist_string(plist: &str, name: &str) -> Option<String> {
    let after = plist.split_once(&format!("<key>{name}</key>"))?.1;
    let value = after.trim_start().strip_prefix("<string>")?;
    Some(value.split_once("</string>")?.0.to_string())
}

/// The devices a `/dev/disk/by-*` directory names, by name, with the device number each is.
#[cfg(target_os = "linux")]
fn device_links(dir: &Path) -> Vec<(String, u64)> {
    use std::os::unix::fs::MetadataExt;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            // The link is followed: a device node's `rdev` is its device number.
            let meta = std::fs::metadata(entry.path()).ok()?;
            Some((
                entry.file_name().to_string_lossy().into_owned(),
                meta.rdev(),
            ))
        })
        .collect()
}

/// The volume `path` is on, when the system says. `Ok(None)` is a file system without a serial
/// (tmpfs, a network share) or a platform that cannot tell; an `Err` is a path that cannot be
/// read.
///
/// Linux: the device number of the path is looked up among the links udev keeps in
/// `/dev/disk/by-uuid` (and `by-label`); no privileges are needed. macOS: `diskutil info -plist`.
pub fn volume_of(path: &Path) -> io::Result<Option<Volume>> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let dev = std::fs::metadata(path)?.dev();
        let id = name_of_device(device_links(Path::new("/dev/disk/by-uuid")), dev)
            .and_then(|name| VolumeId::new(&name));
        let label = name_of_device(device_links(Path::new("/dev/disk/by-label")), dev)
            .map(|name| unescape_udev(&name));
        Ok(id.map(|id| Volume { id, label }))
    }
    #[cfg(target_os = "macos")]
    {
        std::fs::metadata(path)?;
        let output = std::process::Command::new("diskutil")
            .args(["info", "-plist"])
            .arg(path)
            .output()?;
        let plist = String::from_utf8_lossy(&output.stdout);
        let id = plist_string(&plist, "VolumeUUID").and_then(|uuid| VolumeId::new(&uuid));
        let label = plist_string(&plist, "VolumeName").filter(|name| !name.is_empty());
        Ok(id.map(|id| Volume { id, label }))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        std::fs::metadata(path)?;
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn a_volume_id_is_a_lowercase_serial() {
        assert_eq!(VolumeId::new("0A1B-2C3D").unwrap().as_str(), "0a1b-2c3d");
        assert_eq!(
            VolumeId::new("1B2C3D4E-0000-1111-2222-333344445555")
                .unwrap()
                .to_string(),
            "1b2c3d4e-0000-1111-2222-333344445555"
        );
        for bad in ["", "a b", "a/b", "a.b", "é"] {
            assert_eq!(VolumeId::new(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_device_is_found_by_its_number() {
        let entries = || {
            vec![
                ("0123-4567".to_string(), 2065),
                ("89ab-cdef".to_string(), 2081),
            ]
        };
        assert_eq!(
            name_of_device(entries(), 2081).as_deref(),
            Some("89ab-cdef")
        );
        assert_eq!(name_of_device(entries(), 7), None);
    }

    #[test]
    fn udev_labels_are_unescaped() {
        assert_eq!(unescape_udev("MDMA_TEST"), "MDMA_TEST");
        assert_eq!(unescape_udev("MY\\x20STICK"), "MY STICK");
        // Not an escape: left as it is.
        assert_eq!(unescape_udev("a\\xZZb\\x"), "a\\xZZb\\x");
    }

    #[test]
    fn diskutil_plists_give_their_strings() {
        let plist = "<dict>\n<key>VolumeName</key>\n<string>MDMA_TEST</string>\n\
                     <key>VolumeUUID</key>\n\t<string>AB12-CD34</string>\n</dict>";
        assert_eq!(
            plist_string(plist, "VolumeUUID").as_deref(),
            Some("AB12-CD34")
        );
        assert_eq!(
            plist_string(plist, "VolumeName").as_deref(),
            Some("MDMA_TEST")
        );
        assert_eq!(plist_string(plist, "Missing"), None);
    }

    #[test]
    fn a_directory_has_a_volume_or_none_and_a_missing_path_is_an_error() {
        let dir = TempDir::new().unwrap();
        // Whether the temporary directory's file system has a serial is the machine's business.
        volume_of(dir.path()).unwrap();
        let error = volume_of(&dir.path().join("missing")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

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
