//! Removable USB media: what is attached, what changed, and whether it may be mounted
//! (ADR-039 §2.1, §3).
//!
//! Three parts, all on plain files so they need no privilege and no libudev:
//!
//! - [`sysfs`]: the USB block devices of `/sys/block` with their partitions, and
//!   the label, UUID and filesystem the udev database knows for each. [`snapshot`] is the cheap
//!   read the poll loop diffs; [`scan`] is the full answer of `ListRemovable`.
//! - [`diff`]: two snapshots become `Inserted`, `Removed` and `MediumChanged`.
//! - [`mounts`]: `/proc/self/mountinfo`, the mount point of a device and the rule for what may be
//!   mounted; [`system_disks`]: which disks are the machine's own, by device number.
//!
//! The types here are the wire types of the admin API and of the device listing.

pub mod diff;
#[cfg(any(test, feature = "test-support"))]
pub mod fake_sysfs;
pub mod import_fs;
pub mod mounts;
pub mod power_off;
pub mod sysfs;
pub mod system_disks;

pub use diff::{diff, Change};
pub use import_fs::{mount_type_for, FsRefusal, MountIntent, MountType};
pub use mounts::{
    mount_point, parse_mountinfo, validate_mountable, DevNum, MountEntry, MountRefusal,
};
pub use power_off::{power_off, power_off_paths, PowerOffPaths, PowerOffRefusal};
pub use sysfs::{scan, scan_mounted, snapshot, Roots, Snapshot, UdevFacts};
pub use system_disks::{MountTable, SystemDisks};

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;
pub use storage_primitives::ByteSize;
use thiserror::Error;

/// Why a string is not a kernel device name.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KernelNameError {
    #[error("kernel device name is empty")]
    Empty,
    #[error("kernel device name {0:?} is too long")]
    TooLong(String),
    #[error(
        "kernel device name {0:?} must be lowercase letters and digits, starting with a letter"
    )]
    Invalid(String),
}

/// The longest kernel device name accepted (`nvme0n1p1` is 9).
const MAX_KERNEL_NAME: usize = 32;

/// A kernel block device name such as `sda` or `sda1`: the one spelling that may become part of
/// a path (`/dev/<name>`, the mount point), so it is checked once, here. Lowercase letters and
/// digits only, starting with a letter: no separator, dot, NUL or whitespace can be in one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct KernelName(String);

impl KernelName {
    pub fn new(name: impl Into<String>) -> Result<Self, KernelNameError> {
        let name = name.into();
        if name.is_empty() {
            return Err(KernelNameError::Empty);
        }
        if name.len() > MAX_KERNEL_NAME {
            return Err(KernelNameError::TooLong(name));
        }
        let mut chars = name.chars();
        let starts_with_letter = chars.next().is_some_and(|c| c.is_ascii_lowercase());
        if !starts_with_letter || !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) {
            return Err(KernelNameError::Invalid(name));
        }
        Ok(Self(name))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for KernelName {
    type Err = KernelNameError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl TryFrom<String> for KernelName {
    type Error = KernelNameError;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::new(name)
    }
}

impl From<KernelName> for String {
    fn from(name: KernelName) -> Self {
        name.0
    }
}

impl fmt::Display for KernelName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a string is not a USB vendor:product id.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0:?} is not a USB id (four hex digits, a colon, four hex digits)")]
pub struct UsbIdError(String);

/// A USB vendor and product id, written `058f:6335`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct UsbId {
    pub vendor: u16,
    pub product: u16,
}

impl FromStr for UsbId {
    type Err = UsbIdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || UsbIdError(s.to_string());
        let (vendor, product) = s.split_once(':').ok_or_else(invalid)?;
        let hex4 = |text: &str| {
            (text.len() == 4 && text.chars().all(|c| c.is_ascii_hexdigit()))
                .then(|| u16::from_str_radix(text, 16).ok())
                .flatten()
        };
        Ok(Self {
            vendor: hex4(vendor).ok_or_else(invalid)?,
            product: hex4(product).ok_or_else(invalid)?,
        })
    }
}

impl TryFrom<String> for UsbId {
    type Error = UsbIdError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<UsbId> for String {
    fn from(id: UsbId) -> Self {
        id.to_string()
    }
}

impl fmt::Display for UsbId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04x}:{:04x}", self.vendor, self.product)
    }
}

/// The serial number a USB device reports. Generic on many readers: it names the reader, never
/// the medium (ADR-039 §2.2).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UsbSerial(String);

impl UsbSerial {
    pub fn new(serial: impl Into<String>) -> Self {
        Self(serial.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why a string is not a volume label a person can type.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("a label cannot be empty, have spaces at either end or contain control characters")]
pub struct VolumeLabelError;

/// A filesystem volume label, as the udev database reports it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VolumeLabel(String);

impl VolumeLabel {
    /// A label as the database reports it: taken as it is.
    pub fn new(label: impl Into<String>) -> Self {
        Self(label.into())
    }

    /// A label as a person types it: not empty, no space at either end, no control characters.
    pub fn parse(text: &str) -> Result<Self, VolumeLabelError> {
        if text.is_empty() || text.trim() != text || text.chars().any(char::is_control) {
            return Err(VolumeLabelError);
        }
        Ok(Self(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for VolumeLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A filesystem UUID (for FAT and exFAT the volume serial, `0123-4567`). A fingerprint detail:
/// the recorder writes the same one to every card it formats, so it is never an identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FsUuid(String);

impl FsUuid {
    pub fn new(uuid: impl Into<String>) -> Self {
        Self(uuid.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The filesystem of a medium. FAT and exFAT are mounted for everything; NTFS and HFS+ only for an
/// import (see [`mount_type_for`]); anything else is named so it can be shown and refused. NTFS
/// and HFS+ stay `Other` here: the wire format is unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Filesystem {
    Vfat,
    Exfat,
    Other(String),
}

impl Filesystem {
    /// The filesystem the udev `ID_FS_TYPE` names.
    pub fn from_id_fs_type(id: &str) -> Self {
        match id {
            "vfat" => Filesystem::Vfat,
            "exfat" => Filesystem::Exfat,
            other => Filesystem::Other(other.to_string()),
        }
    }

    /// The driver for the filesystems every mount accepts (FAT and exFAT). Import-only drivers
    /// are decided by [`mount_type_for`].
    pub fn mountable_type(&self) -> Option<MountType> {
        match self {
            Filesystem::Vfat => Some(MountType::Vfat),
            Filesystem::Exfat => Some(MountType::Exfat),
            Filesystem::Other(_) => None,
        }
    }
}

impl fmt::Display for Filesystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Filesystem::Vfat => f.write_str("vfat"),
            Filesystem::Exfat => f.write_str("exfat"),
            Filesystem::Other(other) => f.write_str(other),
        }
    }
}

/// The kernel's count of media ever attached (`diskseq`): no two media share one, so it tells a
/// swapped card from the one that was there, even when everything else is equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DiskSeq(u64);

impl DiskSeq {
    pub fn new(seq: u64) -> Self {
        Self(seq)
    }
}

impl FromStr for DiskSeq {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse().map(Self)
    }
}

impl fmt::Display for DiskSeq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// How a medium is mounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MountMode {
    ReadOnly,
    ReadWrite,
}

/// Where and how a medium is mounted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountState {
    pub path: PathBuf,
    pub mode: MountMode,
}

/// One mountable thing on a USB device: a partition, or a whole disk with no partition
/// table, or a reader with no medium (`medium_present` false, nothing else known).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovableDevice {
    pub device: KernelName,
    /// The disk this is, or a partition of.
    pub disk: KernelName,
    /// Which medium is in the device now.
    pub diskseq: Option<DiskSeq>,
    /// Another block device (device-mapper, md, loop) is stacked on this one.
    pub has_holders: bool,
    pub usb_id: UsbId,
    pub usb_serial: Option<UsbSerial>,
    /// `None` when the udev database knows no filesystem on it.
    pub fs: Option<Filesystem>,
    pub uuid: Option<FsUuid>,
    pub label: Option<VolumeLabel>,
    pub size: ByteSize,
    /// The kernel reports a size above zero: a card is in the reader.
    pub medium_present: bool,
    pub mounted: Option<MountState>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_diskseq_is_a_number_on_the_wire_and_in_text() {
        let seq: DiskSeq = "250".parse().unwrap();
        assert_eq!(seq, DiskSeq::new(250));
        assert_eq!(seq.to_string(), "250");
        assert_eq!(serde_json::to_string(&seq).unwrap(), "250");
        assert_eq!(
            serde_json::from_str::<DiskSeq>("7").unwrap(),
            DiskSeq::new(7)
        );
        assert!("seven".parse::<DiskSeq>().is_err());
        assert!(DiskSeq::new(1) < DiskSeq::new(2));
    }

    #[test]
    fn kernel_names_are_letters_and_digits_only() {
        for good in ["sda", "sda1", "mmcblk0p1", "nvme0n1p1"] {
            assert_eq!(KernelName::new(good).unwrap().as_str(), good);
        }
        for bad in [
            "",
            "1sda",
            "SDA1",
            "sda-1",
            "sda 1",
            "sda\0",
            "../sda1",
            "sda1/..",
            "/dev/sda1",
            ".sda1",
            "sda1\n",
            "sdä",
        ] {
            assert!(KernelName::new(bad).is_err(), "{bad:?}");
        }
        assert!(matches!(
            KernelName::new("a".repeat(33)),
            Err(KernelNameError::TooLong(_))
        ));
    }

    #[test]
    fn a_kernel_name_is_checked_when_deserialized() {
        assert!(serde_json::from_str::<KernelName>("\"sda1\"").is_ok());
        assert!(serde_json::from_str::<KernelName>("\"../etc\"").is_err());
    }

    #[test]
    fn usb_ids_read_and_write_four_hex_digits_each() {
        let id: UsbId = "058f:6335".parse().unwrap();
        assert_eq!((id.vendor, id.product), (0x058f, 0x6335));
        assert_eq!(id.to_string(), "058f:6335");
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"058f:6335\"");
        for bad in [
            "",
            "058f",
            "058f:633",
            "058f:63355",
            "058g:6335",
            "058f-6335",
        ] {
            assert!(bad.parse::<UsbId>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_typed_label_is_checked_and_a_reported_one_is_not() {
        assert_eq!(VolumeLabel::parse("DR-40X").unwrap().as_str(), "DR-40X");
        assert_eq!(VolumeLabel::parse("MY CARD").unwrap().as_str(), "MY CARD");
        for bad in ["", " DR-40X", "DR-40X ", "a\nb", "\0"] {
            assert!(VolumeLabel::parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(VolumeLabel::new(" odd ").as_str(), " odd ");
    }

    #[test]
    fn only_vfat_and_exfat_are_mountable() {
        assert_eq!(
            Filesystem::from_id_fs_type("exfat").mountable_type(),
            Some(MountType::Exfat)
        );
        assert_eq!(
            Filesystem::from_id_fs_type("vfat").mountable_type(),
            Some(MountType::Vfat)
        );
        for other in ["ext4", "ntfs", "iso9660", ""] {
            assert_eq!(
                Filesystem::from_id_fs_type(other).mountable_type(),
                None,
                "{other}"
            );
        }
    }
}
