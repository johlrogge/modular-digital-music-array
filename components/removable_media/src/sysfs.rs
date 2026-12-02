//! The removable USB block devices of `/sys/block`, and what the udev database says is on them.
//!
//! Everything takes its roots as a [`Roots`], so tests read a tempdir tree
//! ([`crate::fake_sysfs::FakeSysfs`]) and never the machine's own devices.
//!
//! A block device counts when `removable` says 1 and a USB device (a directory with `idVendor` and
//! `idProduct`) is among its ancestors in the device tree. A device that is not removable or not
//! USB is invisible here, so nothing downstream can mount it.

use crate::{
    ByteSize, DiskSeq, Filesystem, FsUuid, KernelName, RemovableDevice, UsbId, UsbSerial,
    VolumeLabel,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The size of a sector as `/sys/block/*/size` counts them, whatever the device's own.
const SECTOR_BYTES: u64 = 512;

/// Where the files are read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roots {
    /// The sysfs mount: `/sys`.
    pub sys: PathBuf,
    /// The udev database: `/run/udev/data`, one `b<major>:<minor>` file per block device.
    pub udev_data: PathBuf,
}

impl Roots {
    /// The real machine's.
    pub fn system() -> Self {
        Self {
            sys: PathBuf::from("/sys"),
            udev_data: PathBuf::from("/run/udev/data"),
        }
    }
}

/// A removable USB disk, whole.
struct Disk {
    name: KernelName,
    /// The disk's directory in the device tree, symlinks resolved.
    dir: PathBuf,
    usb_id: UsbId,
    usb_serial: Option<UsbSerial>,
    sectors: u64,
    dev: Option<String>,
    diskseq: Option<DiskSeq>,
    has_holders: bool,
}

/// A partition of a [`Disk`].
struct Partition {
    name: KernelName,
    sectors: u64,
    dev: Option<String>,
    has_holders: bool,
}

/// Whether anything is stacked on the block device whose directory is `dir`: its `holders`
/// directory is not empty.
fn has_holders(dir: &Path) -> bool {
    fs::read_dir(dir.join("holders")).is_ok_and(|mut holders| holders.next().is_some())
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
}

fn read_sectors(path: &Path) -> u64 {
    read_trimmed(path)
        .and_then(|text| text.parse().ok())
        .unwrap_or(0)
}

/// The USB device a block device hangs off: the nearest ancestor, below `sys`, that has an
/// `idVendor` and an `idProduct`.
fn usb_of(dir: &Path, sys: &Path) -> Option<(UsbId, Option<UsbSerial>)> {
    dir.ancestors()
        .take_while(|ancestor| ancestor.starts_with(sys))
        .find_map(|ancestor| {
            let vendor = read_trimmed(&ancestor.join("idVendor"))?;
            let product = read_trimmed(&ancestor.join("idProduct"))?;
            let id = format!("{vendor}:{product}").parse().ok()?;
            let serial = read_trimmed(&ancestor.join("serial")).map(UsbSerial::new);
            Some((id, serial))
        })
}

/// Every removable USB disk, by kernel name. A missing `/sys/block` is no disks.
fn disks(roots: &Roots) -> io::Result<Vec<Disk>> {
    let block = roots.sys.join("block");
    let entries = match fs::read_dir(&block) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let sys = fs::canonicalize(&roots.sys).unwrap_or_else(|_| roots.sys.clone());
    let mut disks = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Ok(name) = KernelName::new(entry.file_name().to_string_lossy()) else {
            continue;
        };
        let Ok(dir) = fs::canonicalize(entry.path()) else {
            continue;
        };
        if read_trimmed(&dir.join("removable")).as_deref() != Some("1") {
            continue;
        }
        let Some((usb_id, usb_serial)) = usb_of(&dir, &sys) else {
            continue;
        };
        disks.push(Disk {
            name,
            usb_id,
            usb_serial,
            sectors: read_sectors(&dir.join("size")),
            dev: read_trimmed(&dir.join("dev")),
            diskseq: read_trimmed(&dir.join("diskseq")).and_then(|text| text.parse().ok()),
            has_holders: has_holders(&dir),
            dir,
        });
    }
    disks.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(disks)
}

/// The partitions of `disk`, by kernel name.
fn partitions(disk: &Disk) -> io::Result<Vec<Partition>> {
    let mut partitions = Vec::new();
    for entry in fs::read_dir(&disk.dir)? {
        let entry = entry?;
        let file_name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        if !file_name.starts_with(disk.name.as_str()) || !path.join("partition").is_file() {
            continue;
        }
        let Ok(name) = KernelName::new(file_name) else {
            continue;
        };
        partitions.push(Partition {
            name,
            sectors: read_sectors(&path.join("size")),
            dev: read_trimmed(&path.join("dev")),
            has_holders: has_holders(&path),
        });
    }
    partitions.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(partitions)
}

/// What the udev database knows of a block device's filesystem.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FsProps {
    pub fs_type: Option<String>,
    pub label: Option<String>,
    pub uuid: Option<String>,
}

/// The filesystem properties in the text of a udev database file (`E:ID_FS_TYPE=exfat` lines).
/// `ID_FS_LABEL` is udev's own safe spelling of the label, which is what is shown.
pub fn parse_udev_props(text: &str) -> FsProps {
    let mut props = FsProps::default();
    for line in text.lines() {
        let Some((key, value)) = line.strip_prefix("E:").and_then(|l| l.split_once('=')) else {
            continue;
        };
        let slot = match key {
            "ID_FS_TYPE" => &mut props.fs_type,
            "ID_FS_LABEL" => &mut props.label,
            "ID_FS_UUID" => &mut props.uuid,
            _ => continue,
        };
        if !value.is_empty() {
            *slot = Some(value.to_string());
        }
    }
    props
}

fn fs_props(roots: &Roots, dev: Option<&str>) -> FsProps {
    dev.and_then(|dev| fs::read_to_string(roots.udev_data.join(format!("b{dev}"))).ok())
        .map(|text| parse_udev_props(&text))
        .unwrap_or_default()
}

/// One entry of `ListRemovable`: a partition, or the disk itself when it has none. A device with
/// no medium has nothing the database could know.
fn device(
    disk: &Disk,
    name: KernelName,
    sectors: u64,
    dev: Option<&str>,
    has_holders: bool,
    roots: &Roots,
) -> RemovableDevice {
    let medium_present = sectors > 0;
    let props = if medium_present {
        fs_props(roots, dev)
    } else {
        FsProps::default()
    };
    RemovableDevice {
        device: name,
        disk: disk.name.clone(),
        diskseq: disk.diskseq,
        has_holders,
        usb_id: disk.usb_id,
        usb_serial: disk.usb_serial.clone(),
        fs: props.fs_type.as_deref().map(Filesystem::from_id_fs_type),
        uuid: props.uuid.map(FsUuid::new),
        label: props.label.map(VolumeLabel::new),
        size: ByteSize::new(sectors.saturating_mul(SECTOR_BYTES)),
        medium_present,
        mounted: None,
    }
}

/// Every removable USB device with its filesystem facts, by kernel name. `mounted` is left
/// `None`: whether something is mounted is `/proc/mounts`' to say (see [`crate::mounts`]).
pub fn scan(roots: &Roots) -> io::Result<Vec<RemovableDevice>> {
    let mut found = Vec::new();
    for disk in disks(roots)? {
        let parts = partitions(&disk)?;
        if parts.is_empty() {
            found.push(device(
                &disk,
                disk.name.clone(),
                disk.sectors,
                disk.dev.as_deref(),
                disk.has_holders,
                roots,
            ));
        }
        for part in parts {
            found.push(device(
                &disk,
                part.name,
                part.sectors,
                part.dev.as_deref(),
                part.has_holders,
                roots,
            ));
        }
    }
    found.sort_by(|a, b| a.device.cmp(&b.device));
    Ok(found)
}

/// What tells one inserted medium from another, as far as sysfs alone can say: its size in
/// sectors, the names of its partitions and its `diskseq`, which differs for every medium ever
/// attached, so a card swapped for one of the same size is seen.
pub(crate) type MediumFingerprint = (u64, BTreeSet<KernelName>, Option<DiskSeq>);

/// The removable USB disks that have a medium in them, with what makes one medium differ from the
/// next. Cheap to read and unprivileged: the poll loop takes one every couple of seconds and
/// asks for a [`scan`] only when the diff of two says something changed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot(pub(crate) BTreeMap<KernelName, MediumFingerprint>);

impl Snapshot {
    /// A snapshot of the given disks: name, size in sectors and partition names. For tests of
    /// code that reacts to a diff.
    pub fn of<'a>(media: impl IntoIterator<Item = (&'a str, u64, &'a [&'a str])>) -> Self {
        let name = |text: &str| KernelName::new(text).expect("a kernel name");
        Self::from_disks(media.into_iter().map(|(disk, sectors, partitions)| {
            (
                name(disk),
                sectors,
                partitions.iter().map(|partition| name(partition)).collect(),
                None,
            )
        }))
    }

    /// A snapshot of the given disks: name, size in sectors, partitions and `diskseq`.
    pub fn from_disks(
        disks: impl IntoIterator<Item = (KernelName, u64, Vec<KernelName>, Option<DiskSeq>)>,
    ) -> Self {
        Self(
            disks
                .into_iter()
                .map(|(disk, sectors, partitions, diskseq)| {
                    (disk, (sectors, partitions.into_iter().collect(), diskseq))
                })
                .collect(),
        )
    }

    /// The disks with a medium, by name.
    pub fn disks(&self) -> impl Iterator<Item = &KernelName> {
        self.0.keys()
    }

    /// Which medium `disk` holds now: its `diskseq`, if the kernel reports one. `None` for a disk
    /// with no medium in this snapshot, and for one that reports no `diskseq`.
    pub fn diskseq_of(&self, disk: &KernelName) -> Option<DiskSeq> {
        self.0.get(disk).and_then(|(_, _, diskseq)| *diskseq)
    }

    /// The disk `device` is, or is a partition of. A partition name is not told from a disk
    /// name by its spelling (`sdaa1` begins like `sda`), only by this.
    pub fn disk_of(&self, device: &KernelName) -> Option<&KernelName> {
        self.0
            .iter()
            .find(|(disk, (_, partitions, _))| *disk == device || partitions.contains(device))
            .map(|(disk, _)| disk)
    }
}

/// Read a [`Snapshot`]. A disk with no medium (size 0) is left out: a reader that appears empty
/// is not an insertion yet, and the card going in is (ADR-039 §2.1).
pub fn snapshot(roots: &Roots) -> io::Result<Snapshot> {
    let mut media = BTreeMap::new();
    for disk in disks(roots)? {
        if disk.sectors == 0 {
            continue;
        }
        let parts = partitions(&disk)?
            .into_iter()
            .map(|part| part.name)
            .collect();
        media.insert(disk.name, (disk.sectors, parts, disk.diskseq));
    }
    Ok(Snapshot(media))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_sysfs::FakeSysfs;
    use pretty_assertions::assert_eq;

    fn name(text: &str) -> KernelName {
        KernelName::new(text).unwrap()
    }

    /// The DR-40X card as stage2 saw it: an Alcor reader, one exFAT partition.
    fn dr40x() -> FakeSysfs {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", Some("058F63356336"), true, 62_333_952);
        let dev = sys.partition("sda", "sda1", 62_332_928);
        sys.filesystem(&dev, "exfat", Some("DR-40X"), Some("0123-4567"));
        sys
    }

    #[test]
    fn a_card_in_a_reader_is_one_device_per_partition_with_the_udev_facts() {
        let sys = dr40x();
        let found = scan(&sys.roots()).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        let device = &found[0];
        assert_eq!(device.device, name("sda1"));
        assert_eq!(device.usb_id.to_string(), "058f:6335");
        assert_eq!(device.usb_serial.as_ref().unwrap().as_str(), "058F63356336");
        assert_eq!(device.fs, Some(Filesystem::Exfat));
        assert_eq!(device.label.as_ref().unwrap().as_str(), "DR-40X");
        assert_eq!(device.uuid.as_ref().unwrap().as_str(), "0123-4567");
        assert_eq!(device.size.bytes(), 62_332_928 * 512);
        assert!(device.medium_present);
        assert_eq!(device.mounted, None);
    }

    #[test]
    fn the_disk_the_diskseq_and_the_holders_of_a_partition_are_read() {
        let sys = dr40x();
        let before = scan(&sys.roots()).unwrap().remove(0);
        assert_eq!(before.disk, name("sda"));
        assert_eq!(before.diskseq, Some(DiskSeq::new(100)));
        assert!(!before.has_holders);

        sys.add_holder("sda1");
        sys.set_diskseq("sda", 250);
        let after = scan(&sys.roots()).unwrap().remove(0);
        assert!(after.has_holders);
        assert_eq!(after.diskseq, Some(DiskSeq::new(250)));
        // The snapshot sees the new medium too.
        assert_ne!(
            snapshot(&sys.roots()).unwrap(),
            Snapshot::from_disks([(
                name("sda"),
                62_333_952,
                vec![name("sda1")],
                Some(DiskSeq::new(100))
            )])
        );
    }

    #[test]
    fn a_disk_without_a_partition_table_is_the_device() {
        let sys = FakeSysfs::new();
        let dev = sys.usb_disk("sdb", "0781:5567", None, true, 1000);
        sys.filesystem(&dev, "vfat", Some("USB"), Some("ABCD-1234"));
        let found = scan(&sys.roots()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].device, name("sdb"));
        assert_eq!(found[0].fs, Some(Filesystem::Vfat));
        assert_eq!(found[0].usb_serial, None);
    }

    #[test]
    fn an_empty_reader_is_listed_without_a_medium_and_not_in_the_snapshot() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, true, 0);
        let found = scan(&sys.roots()).unwrap();
        assert_eq!(found.len(), 1);
        assert!(!found[0].medium_present);
        assert_eq!(found[0].fs, None);
        assert_eq!(snapshot(&sys.roots()).unwrap(), Snapshot::default());
    }

    #[test]
    fn only_removable_usb_disks_are_seen() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.non_usb_disk("sdb", true, 1000);
        sys.non_usb_disk("nvme0n1", false, 1000);
        sys.usb_disk("sdc", "058f:6335", None, true, 1000);
        let seen: Vec<_> = scan(&sys.roots())
            .unwrap()
            .into_iter()
            .map(|d| d.device)
            .collect();
        assert_eq!(seen, [name("sdc")]);
        assert_eq!(
            snapshot(&sys.roots()).unwrap().disks().collect::<Vec<_>>(),
            [&name("sdc")]
        );
    }

    #[test]
    fn a_machine_without_sysfs_block_has_no_removable_media() {
        let nothing = tempfile::tempdir().unwrap();
        let roots = Roots {
            sys: nothing.path().join("sys"),
            udev_data: nothing.path().join("udev"),
        };
        assert_eq!(scan(&roots).unwrap(), []);
        assert_eq!(snapshot(&roots).unwrap(), Snapshot::default());
    }

    #[test]
    fn a_filesystem_the_database_does_not_know_is_none() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, true, 1000);
        let found = scan(&sys.roots()).unwrap();
        assert_eq!(found[0].fs, None);
        assert_eq!(found[0].label, None);
        assert!(found[0].medium_present);
    }

    #[test]
    fn the_snapshot_holds_size_and_partitions() {
        let sys = dr40x();
        assert_eq!(
            snapshot(&sys.roots()).unwrap(),
            Snapshot::from_disks([(
                name("sda"),
                62_333_952,
                vec![name("sda1")],
                Some(DiskSeq::new(100))
            )])
        );
    }

    #[test]
    fn a_partition_belongs_to_the_disk_that_lists_it_whatever_the_names_look_like() {
        let snap = Snapshot::of([
            ("sda", 1, &["sda1"][..]),
            ("sdaa", 1, &["sdaa1", "sdaa2"][..]),
        ]);
        assert_eq!(snap.disk_of(&name("sda1")), Some(&name("sda")));
        assert_eq!(snap.disk_of(&name("sdaa2")), Some(&name("sdaa")));
        assert_eq!(snap.disk_of(&name("sdaa")), Some(&name("sdaa")));
        assert_eq!(snap.disk_of(&name("sdb1")), None);
    }

    #[test]
    fn a_disk_says_which_medium_it_holds_by_its_diskseq() {
        let snap = Snapshot::from_disks([
            (name("sda"), 1, vec![name("sda1")], Some(DiskSeq::new(7))),
            (name("sdb"), 1, vec![name("sdb1")], None),
        ]);
        assert_eq!(snap.diskseq_of(&name("sda")), Some(DiskSeq::new(7)));
        // No diskseq reported, and no such disk, and a partition name (not a disk).
        assert_eq!(snap.diskseq_of(&name("sdb")), None);
        assert_eq!(snap.diskseq_of(&name("sdc")), None);
        assert_eq!(snap.diskseq_of(&name("sda1")), None);
    }

    #[test]
    fn udev_properties_are_read_from_e_lines_only() {
        let text = "S:disk/by-uuid/0123-4567\nI:1234\nE:ID_FS_TYPE=exfat\nE:ID_FS_LABEL=DR-40X\n\
                    E:ID_FS_LABEL_ENC=DR-40X\nE:ID_FS_UUID=0123-4567\nE:ID_BUS=usb\nG:systemd\n";
        assert_eq!(
            parse_udev_props(text),
            FsProps {
                fs_type: Some("exfat".into()),
                label: Some("DR-40X".into()),
                uuid: Some("0123-4567".into()),
            }
        );
        assert_eq!(parse_udev_props("E:ID_FS_LABEL=\n"), FsProps::default());
    }
}
