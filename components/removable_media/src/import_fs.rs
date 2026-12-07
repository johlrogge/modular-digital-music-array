//! Which filesystems may be mounted, and for what (ADR-048).
//!
//! Recordings, registration and stick sync mount FAT and exFAT only (ADR-039 §3). A one-off import
//! of somebody's music drive also reads NTFS and HFS+, read-only, so a person can plug in the drive
//! they have. That widening is tied to an explicit import: [`MountIntent::Import`] is the only
//! thing that widens it, and identify and plug-in never ask for it.

use crate::Filesystem;
use std::fmt;
use thiserror::Error;

/// The filesystem driver a medium is mounted with. Closed on purpose: a driver is listed here
/// only after its mount options are known, and everything that mounts matches on it exhaustively.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MountType {
    Vfat,
    Exfat,
    /// The kernel's NTFS driver. Import only, read-only only.
    Ntfs3,
    /// The kernel's HFS+ driver. Import only, read-only only.
    Hfsplus,
}

impl MountType {
    /// The type name `mount` takes.
    pub fn as_str(self) -> &'static str {
        match self {
            MountType::Vfat => "vfat",
            MountType::Exfat => "exfat",
            MountType::Ntfs3 => "ntfs3",
            MountType::Hfsplus => "hfsplus",
        }
    }

    /// Whether the driver may ever be mounted read-write: only the two the recorder card and
    /// stick use. The import drivers are read-only by construction.
    pub fn may_write(self) -> bool {
        matches!(self, MountType::Vfat | MountType::Exfat)
    }
}

impl fmt::Display for MountType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a medium is mounted for. It decides which filesystems are acceptable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MountIntent {
    /// Recordings, registration and sync: vfat and exfat only.
    Standard,
    /// An explicit import of the medium's music: also ntfs3 and hfsplus, read-only.
    Import,
}

/// Why a filesystem is not mounted for an intent.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FsRefusal {
    /// The udev database knows no filesystem on it.
    #[error("no filesystem is known on it; an import reads exFAT, FAT, NTFS and HFS+ drives")]
    NoFilesystem,
    /// A filesystem the intent does not mount.
    #[error("{0} is not a filesystem an import reads (exFAT, FAT, NTFS and HFS+)")]
    Unsupported(String),
    #[error("APFS drives can't be read on the node; copy the music over the network drive, or reformat as exFAT")]
    Apfs,
    /// Plain HFS, before HFS+.
    #[error("Mac OS Standard (HFS) is too old to read; copy the music over the network")]
    Hfs,
    #[error("{0} is a Linux filesystem; an import reads exFAT, FAT, NTFS and HFS+ drives")]
    Linux(String),
}

impl FsRefusal {
    /// What to call the filesystem when the refusal is shown as "has X; only vfat and exfat are
    /// mounted".
    pub fn filesystem_name(&self) -> String {
        match self {
            FsRefusal::NoFilesystem => "no known filesystem".to_string(),
            FsRefusal::Unsupported(name) | FsRefusal::Linux(name) => name.clone(),
            FsRefusal::Apfs => "apfs".to_string(),
            FsRefusal::Hfs => "hfs".to_string(),
        }
    }
}

/// The udev `ID_FS_TYPE` names of the Linux filesystems an import refuses by name.
const LINUX_FILESYSTEMS: [&str; 5] = ["ext2", "ext3", "ext4", "btrfs", "xfs"];

/// The driver for `fs` under `intent`, or why it is not mounted. Pure: the one place the
/// classification lives.
///
/// - [`MountIntent::Standard`]: `vfat` and `exfat`; everything else is `Unsupported`.
/// - [`MountIntent::Import`]: those, `ntfs` as the kernel's `ntfs3` and `hfsplus`. APFS, plain
///   HFS and the Linux filesystems are refused by name, with a message for the person.
pub fn mount_type_for(
    fs: Option<&Filesystem>,
    intent: MountIntent,
) -> Result<MountType, FsRefusal> {
    let Some(fs) = fs else {
        return Err(FsRefusal::NoFilesystem);
    };
    if let Some(mount_type) = fs.mountable_type() {
        return Ok(mount_type);
    }
    let name = fs.to_string();
    match (intent, name.as_str()) {
        (MountIntent::Import, "ntfs") => Ok(MountType::Ntfs3),
        (MountIntent::Import, "hfsplus") => Ok(MountType::Hfsplus),
        (MountIntent::Import, "apfs") => Err(FsRefusal::Apfs),
        (MountIntent::Import, "hfs") => Err(FsRefusal::Hfs),
        (MountIntent::Import, linux) if LINUX_FILESYSTEMS.contains(&linux) => {
            Err(FsRefusal::Linux(name))
        }
        _ => Err(FsRefusal::Unsupported(name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn fs(id: &str) -> Filesystem {
        Filesystem::from_id_fs_type(id)
    }

    #[test]
    fn an_import_reads_fat_exfat_ntfs_and_hfs_plus() {
        let mount = |id: &str| mount_type_for(Some(&fs(id)), MountIntent::Import);
        assert_eq!(mount("vfat"), Ok(MountType::Vfat));
        assert_eq!(mount("exfat"), Ok(MountType::Exfat));
        assert_eq!(mount("ntfs"), Ok(MountType::Ntfs3));
        assert_eq!(mount("hfsplus"), Ok(MountType::Hfsplus));
    }

    #[test]
    fn nothing_but_an_import_mounts_ntfs_or_hfs_plus() {
        for id in ["ntfs", "hfsplus", "apfs", "hfs", "ext4"] {
            assert_eq!(
                mount_type_for(Some(&fs(id)), MountIntent::Standard),
                Err(FsRefusal::Unsupported(id.to_string())),
                "{id}"
            );
        }
        assert_eq!(
            mount_type_for(Some(&fs("exfat")), MountIntent::Standard),
            Ok(MountType::Exfat)
        );
    }

    #[test]
    fn apfs_is_refused_with_what_to_do_instead() {
        let refusal = mount_type_for(Some(&fs("apfs")), MountIntent::Import).unwrap_err();
        assert_eq!(refusal, FsRefusal::Apfs);
        assert_eq!(
            refusal.to_string(),
            "APFS drives can't be read on the node; copy the music over the network drive, \
             or reformat as exFAT"
        );
    }

    #[test]
    fn plain_hfs_is_too_old() {
        let refusal = mount_type_for(Some(&fs("hfs")), MountIntent::Import).unwrap_err();
        assert_eq!(refusal, FsRefusal::Hfs);
        assert_eq!(
            refusal.to_string(),
            "Mac OS Standard (HFS) is too old to read; copy the music over the network"
        );
    }

    #[test]
    fn linux_filesystems_are_refused_by_name() {
        for id in ["ext2", "ext3", "ext4", "btrfs", "xfs"] {
            let refusal = mount_type_for(Some(&fs(id)), MountIntent::Import).unwrap_err();
            assert_eq!(refusal, FsRefusal::Linux(id.to_string()), "{id}");
            assert!(refusal.to_string().contains("Linux filesystem"));
        }
    }

    #[test]
    fn other_filesystems_and_none_are_unsupported() {
        for id in ["iso9660", "swap", ""] {
            assert_eq!(
                mount_type_for(Some(&fs(id)), MountIntent::Import),
                Err(FsRefusal::Unsupported(id.to_string())),
                "{id:?}"
            );
        }
        for intent in [MountIntent::Import, MountIntent::Standard] {
            assert_eq!(mount_type_for(None, intent), Err(FsRefusal::NoFilesystem));
        }
    }

    #[test]
    fn only_fat_and_exfat_may_be_written() {
        let writable: Vec<_> = [
            MountType::Vfat,
            MountType::Exfat,
            MountType::Ntfs3,
            MountType::Hfsplus,
        ]
        .into_iter()
        .filter(|t| t.may_write())
        .collect();
        assert_eq!(writable, [MountType::Vfat, MountType::Exfat]);
        assert_eq!(MountType::Ntfs3.as_str(), "ntfs3");
    }
}
