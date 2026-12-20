//! The USB block devices of `/sys/block`, and what the udev database says is on them.
//!
//! Everything takes its roots as a [`Roots`], so tests read a tempdir tree
//! ([`crate::fake_sysfs::FakeSysfs`]) and never the machine's own devices.
//!
//! A block device counts when a USB device (a directory with `idVendor` and `idProduct`) is among
//! its ancestors in the device tree and none of its parts is the machine's own (see
//! [`SystemDisks`]). The `removable` flag is not asked: USB SSDs say 0. A device that is not USB or
//! is the system's is invisible here, so nothing downstream can mount it. When the system's disks
//! cannot be told, nothing is listed: the read is an error.

use crate::mounts::DevNum;
use crate::system_disks::{disk_in, MountTable, SystemDisks};
use crate::{
    ByteSize, DiskSeq, Filesystem, FsUuid, KernelName, MountState, RemovableDevice, UsbId,
    UsbSerial, VolumeLabel,
};
use std::collections::BTreeMap;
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
    /// The mount table: `/proc/self/mountinfo`. Read to tell the machine's own disks from media,
    /// and what is mounted.
    pub mounts: PathBuf,
    /// The swap table: `/proc/swaps`. No file is no swap.
    pub swaps: PathBuf,
}

impl Roots {
    /// The real machine's.
    pub fn system() -> Self {
        Self {
            sys: PathBuf::from("/sys"),
            udev_data: PathBuf::from("/run/udev/data"),
            mounts: PathBuf::from("/proc/self/mountinfo"),
            swaps: PathBuf::from("/proc/swaps"),
        }
    }
}

/// A USB disk, whole.
pub(crate) struct Disk {
    pub(crate) name: KernelName,
    /// The disk's directory in the device tree, symlinks resolved.
    pub(crate) dir: PathBuf,
    /// The USB device (the directory with `idVendor`) the disk hangs off.
    pub(crate) usb_dir: PathBuf,
    usb_id: UsbId,
    usb_serial: Option<UsbSerial>,
    pub(crate) sectors: u64,
    dev: Option<String>,
    diskseq: Option<DiskSeq>,
    pub(crate) has_holders: bool,
}

/// A partition of a [`Disk`].
pub(crate) struct Partition {
    pub(crate) name: KernelName,
    sectors: u64,
    dev: Option<String>,
    pub(crate) has_holders: bool,
}

impl Disk {
    pub(crate) fn dev_num(&self) -> Option<DevNum> {
        self.dev.as_deref().and_then(|dev| dev.parse().ok())
    }
}

impl Partition {
    pub(crate) fn dev_num(&self) -> Option<DevNum> {
        self.dev.as_deref().and_then(|dev| dev.parse().ok())
    }
}

/// Whether anything is stacked on the block device whose directory is `dir`: its `holders`
/// directory is not empty.
fn has_holders(dir: &Path) -> bool {
    fs::read_dir(dir.join("holders")).is_ok_and(|mut holders| holders.next().is_some())
}

pub(crate) fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
}

/// A `size` file's text: a count of sectors, 0 when it is not one.
fn parse_sectors(text: &str) -> u64 {
    text.trim().parse().unwrap_or(0)
}

/// A `diskseq` file's text, `None` when it is not a number.
fn parse_diskseq(text: &str) -> Option<DiskSeq> {
    text.trim().parse().ok()
}

/// The `vendor:product` id from the text of a USB device's `idVendor` and `idProduct` files.
fn parse_usb_id(vendor: &str, product: &str) -> Option<UsbId> {
    format!("{}:{}", vendor.trim(), product.trim()).parse().ok()
}

pub(crate) fn read_sectors(path: &Path) -> u64 {
    read_trimmed(path).map_or(0, |text| parse_sectors(&text))
}

/// The USB device a block device hangs off: the nearest ancestor, below `sys`, that has an
/// `idVendor` and an `idProduct`.
fn usb_of(dir: &Path, sys: &Path) -> Option<(UsbId, Option<UsbSerial>, PathBuf)> {
    dir.ancestors()
        .take_while(|ancestor| ancestor.starts_with(sys))
        .find_map(|ancestor| {
            let vendor = read_trimmed(&ancestor.join("idVendor"))?;
            let product = read_trimmed(&ancestor.join("idProduct"))?;
            let id = parse_usb_id(&vendor, &product)?;
            let serial = read_trimmed(&ancestor.join("serial")).map(UsbSerial::new);
            Some((id, serial, ancestor.to_path_buf()))
        })
}

/// Every USB disk that is not the machine's own (`system`), by kernel name. A missing `/sys/block`
/// is no disks.
pub(crate) fn disks(roots: &Roots, system: &SystemDisks) -> io::Result<Vec<Disk>> {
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
        let Some((usb_id, usb_serial, usb_dir)) = usb_of(&dir, &sys) else {
            continue;
        };
        if disk_in(system, &dir) {
            continue;
        }
        disks.push(Disk {
            name,
            usb_dir,
            usb_id,
            usb_serial,
            sectors: read_sectors(&dir.join("size")),
            dev: read_trimmed(&dir.join("dev")),
            diskseq: read_trimmed(&dir.join("diskseq")).and_then(|text| parse_diskseq(&text)),
            has_holders: has_holders(&dir),
            dir,
        });
    }
    disks.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(disks)
}

/// The partitions of `disk`, by kernel name.
pub(crate) fn partitions(disk: &Disk) -> io::Result<Vec<Partition>> {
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

/// What the udev database says of one partition (or of the disk, when it has none): filesystem,
/// UUID and label. A medium is identified from these, so udev finishing its probe of a partition
/// is something to look again for (see `Change::Probed`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UdevFacts {
    pub fs: Option<Filesystem>,
    pub uuid: Option<FsUuid>,
    pub label: Option<VolumeLabel>,
}

impl From<&RemovableDevice> for UdevFacts {
    fn from(device: &RemovableDevice) -> Self {
        Self {
            fs: device.fs.clone(),
            uuid: device.uuid.clone(),
            label: device.label.clone(),
        }
    }
}

/// The filesystem facts in the text of a udev database file (`E:ID_FS_TYPE=exfat` lines).
/// `ID_FS_LABEL` is udev's own safe spelling of the label, which is what is shown.
pub fn parse_udev_props(text: &str) -> UdevFacts {
    let mut facts = UdevFacts::default();
    for line in text.lines() {
        let Some((key, value)) = line.strip_prefix("E:").and_then(|l| l.split_once('=')) else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        match key {
            "ID_FS_TYPE" => facts.fs = Some(Filesystem::from_id_fs_type(value)),
            "ID_FS_LABEL" => facts.label = Some(VolumeLabel::new(value)),
            "ID_FS_UUID" => facts.uuid = Some(FsUuid::new(value)),
            _ => {}
        }
    }
    facts
}

fn udev_facts(roots: &Roots, dev: Option<&str>) -> UdevFacts {
    dev.and_then(|dev| fs::read_to_string(roots.udev_data.join(format!("b{dev}"))).ok())
        .map(|text| parse_udev_props(&text))
        .unwrap_or_default()
}

/// The block devices of `disk` that carry a filesystem: its partitions, or the disk itself when
/// it has none.
fn devices_of(disk: &Disk) -> io::Result<Vec<Partition>> {
    let parts = partitions(disk)?;
    if !parts.is_empty() {
        return Ok(parts);
    }
    Ok(vec![Partition {
        name: disk.name.clone(),
        sectors: disk.sectors,
        dev: disk.dev.clone(),
        has_holders: disk.has_holders,
    }])
}

/// One entry of `ListRemovable`. A device with no medium has nothing the database could know.
fn device(disk: &Disk, part: Partition, roots: &Roots) -> RemovableDevice {
    let medium_present = part.sectors > 0;
    let facts = if medium_present {
        udev_facts(roots, part.dev.as_deref())
    } else {
        UdevFacts::default()
    };
    RemovableDevice {
        device: part.name,
        disk: disk.name.clone(),
        diskseq: disk.diskseq,
        has_holders: part.has_holders,
        usb_id: disk.usb_id,
        usb_serial: disk.usb_serial.clone(),
        fs: facts.fs,
        uuid: facts.uuid,
        label: facts.label,
        size: ByteSize::new(part.sectors.saturating_mul(SECTOR_BYTES)),
        medium_present,
        mounted: None,
    }
}

/// Every USB device with its filesystem facts, by kernel name, and its device number.
fn scan_devices(
    roots: &Roots,
    system: &SystemDisks,
) -> io::Result<Vec<(RemovableDevice, Option<DevNum>)>> {
    let mut found = Vec::new();
    for disk in disks(roots, system)? {
        for part in devices_of(&disk)? {
            let dev = part.dev_num();
            found.push((device(&disk, part, roots), dev));
        }
    }
    found.sort_by(|a, b| a.0.device.cmp(&b.0.device));
    Ok(found)
}

/// Every USB device with its filesystem facts, by kernel name. `mounted` is left `None`: see
/// [`scan_mounted`]. An error when the system's own disks cannot be told (see [`SystemDisks`]).
pub fn scan(roots: &Roots) -> io::Result<Vec<RemovableDevice>> {
    let system = SystemDisks::read(roots)?;
    Ok(scan_devices(roots, &system)?
        .into_iter()
        .map(|(device, _)| device)
        .collect())
}

/// As [`scan`], with `mounted` filled from the mount table: a device is mounted where any mount
/// stands on it, by device number whatever the mount's source says, and through a stacked device
/// (device-mapper, md) as well. A device mounted both under `mount_root` (this service's) and
/// elsewhere is reported mounted elsewhere.
pub fn scan_mounted(roots: &Roots, mount_root: &Path) -> io::Result<Vec<RemovableDevice>> {
    let table = MountTable::read(roots)?;
    let system = SystemDisks::from_table(&table)?;
    let mut found = scan_devices(roots, &system)?;
    for (device, dev) in &mut found {
        device.mounted = dev
            .and_then(|dev| table.mount_of(dev, mount_root))
            .map(|entry| MountState {
                path: entry.target.clone(),
                mode: entry.mode(),
            });
    }
    Ok(found.into_iter().map(|(device, _)| device).collect())
}

/// What tells one inserted medium from another, as far as sysfs alone can say: its size in
/// sectors, its `diskseq` (which differs for every medium ever attached, so a card swapped for one
/// of the same size is seen) and its devices (the partitions, or the disk itself without a
/// table). What udev says of each device rides along, but is no part of which medium it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Medium {
    pub(crate) sectors: u64,
    pub(crate) diskseq: Option<DiskSeq>,
    /// By device name.
    pub(crate) facts: BTreeMap<KernelName, UdevFacts>,
}

impl Medium {
    /// Whether `other` is the same medium as this one, laid out the same: the udev facts may
    /// differ (udev may not have finished with it yet, or may probe it again).
    pub(crate) fn is_same_medium(&self, other: &Self) -> bool {
        self.sectors == other.sectors
            && self.diskseq == other.diskseq
            && self.facts.keys().eq(other.facts.keys())
    }
}

/// The USB disks that have a medium in them, with what makes one medium differ from the
/// next, and what the udev database says of their devices. Cheap to read and unprivileged: the
/// poll loop takes one every couple of seconds and asks for a [`scan`] only when the diff of two
/// says something changed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot(pub(crate) BTreeMap<KernelName, Medium>);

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
                    // A disk without partitions is its own device.
                    let devices = if partitions.is_empty() {
                        vec![disk.clone()]
                    } else {
                        partitions
                    };
                    let facts = devices
                        .into_iter()
                        .map(|device| (device, UdevFacts::default()))
                        .collect();
                    (
                        disk,
                        Medium {
                            sectors,
                            diskseq,
                            facts,
                        },
                    )
                })
                .collect(),
        )
    }

    /// This snapshot with what udev says of `device`, a partition (or a disk with none) of one of
    /// its disks. A device that is none of them changes nothing.
    pub fn with_udev_facts(mut self, device: &KernelName, facts: UdevFacts) -> Self {
        if let Some(known) = self
            .0
            .values_mut()
            .find_map(|medium| medium.facts.get_mut(device))
        {
            *known = facts;
        }
        self
    }

    /// The disks with a medium, by name.
    pub fn disks(&self) -> impl Iterator<Item = &KernelName> {
        self.0.keys()
    }

    /// Which medium `disk` holds now: its `diskseq`, if the kernel reports one. `None` for a disk
    /// with no medium in this snapshot, and for one that reports no `diskseq`.
    pub fn diskseq_of(&self, disk: &KernelName) -> Option<DiskSeq> {
        self.0.get(disk).and_then(|medium| medium.diskseq)
    }

    /// The disk `device` is, or is a partition of. A partition name is not told from a disk
    /// name by its spelling (`sdaa1` begins like `sda`), only by this.
    pub fn disk_of(&self, device: &KernelName) -> Option<&KernelName> {
        self.0
            .iter()
            .find(|(disk, medium)| *disk == device || medium.facts.contains_key(device))
            .map(|(disk, _)| disk)
    }
}

/// Read a [`Snapshot`]. A disk with no medium (size 0) is left out: a reader that appears empty
/// is not an insertion yet, and the card going in is (ADR-039 §2.1).
pub fn snapshot(roots: &Roots) -> io::Result<Snapshot> {
    let system = SystemDisks::read(roots)?;
    let mut media = BTreeMap::new();
    for disk in disks(roots, &system)? {
        if disk.sectors == 0 {
            continue;
        }
        let facts = devices_of(&disk)?
            .into_iter()
            .map(|part| (part.name, udev_facts(roots, part.dev.as_deref())))
            .collect();
        media.insert(
            disk.name,
            Medium {
                sectors: disk.sectors,
                diskseq: disk.diskseq,
                facts,
            },
        );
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
        let snapshot_before = snapshot(&sys.roots()).unwrap();
        assert_eq!(before.disk, name("sda"));
        assert_eq!(before.diskseq, Some(DiskSeq::new(100)));
        assert!(!before.has_holders);

        sys.add_holder("sda1");
        sys.set_diskseq("sda", 250);
        let after = scan(&sys.roots()).unwrap().remove(0);
        assert!(after.has_holders);
        assert_eq!(after.diskseq, Some(DiskSeq::new(250)));
        // The snapshot sees the new medium too, and only that.
        assert_eq!(
            crate::diff(&snapshot_before, &snapshot(&sys.roots()).unwrap()),
            [crate::Change::MediumChanged(name("sda"))]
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
    fn only_usb_disks_are_seen_whether_or_not_they_say_removable() {
        let sys = FakeSysfs::new();
        // A USB SSD says it is not removable; a card reader says it is.
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.non_usb_disk("sdb", true, 1000);
        sys.non_usb_disk("nvme0n1", false, 1000);
        sys.usb_disk("sdc", "058f:6335", None, true, 1000);
        let seen: Vec<_> = scan(&sys.roots())
            .unwrap()
            .into_iter()
            .map(|d| d.device)
            .collect();
        assert_eq!(seen, [name("sda"), name("sdc")]);
        assert_eq!(
            snapshot(&sys.roots()).unwrap().disks().collect::<Vec<_>>(),
            [&name("sda"), &name("sdc")]
        );
    }

    #[test]
    fn a_usb_disk_holding_the_system_is_never_media() {
        let sys = FakeSysfs::new();
        for (disk, part) in [
            ("sda", "sda1"),
            ("sdb", "sdb1"),
            ("sdc", "sdc1"),
            ("sdd", "sdd1"),
            ("sde", "sde1"),
        ] {
            sys.usb_disk(disk, "058f:6335", None, false, 1000);
            sys.partition(disk, part, 900);
        }
        sys.system_mount("sda1", "/");
        sys.system_mount("sdb1", "/music");
        sys.system_mount("sdc1", "/boot");
        sys.swap_on("sdd1");
        // Mounted somewhere that is not the system's own: still media.
        sys.system_mount("sde1", "/run/mdma-usb/sde1");
        let seen: Vec<_> = scan(&sys.roots())
            .unwrap()
            .into_iter()
            .map(|d| d.device)
            .collect();
        assert_eq!(seen, [name("sde1")]);
        assert_eq!(
            snapshot(&sys.roots()).unwrap().disks().collect::<Vec<_>>(),
            [&name("sde")]
        );
    }

    fn names(devices: Vec<RemovableDevice>) -> Vec<String> {
        devices.iter().map(|d| d.device.to_string()).collect()
    }

    #[test]
    fn a_root_the_mounter_called_dev_root_is_found_by_its_device_number() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.partition("sda", "sda1", 900);
        sys.usb_disk("sdb", "058f:6335", None, false, 1000);
        sys.mount_at("sda1", "/dev/root", "/");
        assert_eq!(names(scan(&sys.roots()).unwrap()), ["sdb"]);
        assert_eq!(
            snapshot(&sys.roots()).unwrap().disks().collect::<Vec<_>>(),
            [&name("sdb")]
        );
        // And by a stable alias just the same.
        sys.unmount("/");
        sys.mount_at("sda1", "/dev/disk/by-uuid/0123-4567", "/");
        assert_eq!(names(scan(&sys.roots()).unwrap()), ["sdb"]);
    }

    #[test]
    fn a_root_on_device_mapper_over_a_usb_partition_is_the_system() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.partition("sda", "sda1", 400);
        sys.partition("sda", "sda2", 400);
        sys.usb_disk("sdb", "058f:6335", None, false, 1000);
        sys.stack_on("dm0", "253:0", "sda2");
        sys.mount_dev("253:0", "/dev/mapper/vg-root", "/", "rw");
        assert_eq!(names(scan(&sys.roots()).unwrap()), ["sdb"]);
        // Stacked twice: a device-mapper device on another.
        sys.stack_on("dm1", "253:1", "dm0");
        sys.unmount("/");
        sys.mount_dev("253:1", "/dev/mapper/vg-crypt", "/", "rw");
        assert_eq!(names(scan(&sys.roots()).unwrap()), ["sdb"]);
    }

    #[test]
    fn a_system_mount_that_cannot_be_traced_to_a_disk_offers_no_usb_disk() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.unmount("/");
        // An overlay root has an anonymous device and no block device as its source.
        sys.mount_dev("0:45", "overlay", "/", "rw");
        let refusal = scan(&sys.roots()).unwrap_err().to_string();
        assert_eq!(refusal, "cannot tell which disk / is on (source overlay)");
        assert!(snapshot(&sys.roots()).is_err());
        // A major-0 root whose source is a kernel name that is in sysfs is traced by the name.
        sys.unmount("/");
        sys.mount_dev("0:46", "/dev/vda1", "/", "rw");
        assert_eq!(names(scan(&sys.roots()).unwrap()), ["sda"]);
        // Another system mount that cannot be traced is as bad.
        sys.mount_dev("0:47", "nas:/music", "/music", "rw");
        assert_eq!(
            scan(&sys.roots()).unwrap_err().to_string(),
            "cannot tell which disk /music is on (source nas:/music)"
        );
    }

    #[test]
    fn a_swap_that_cannot_be_traced_to_a_disk_offers_no_usb_disk() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        // A swap file on a mount that cannot be traced to a disk.
        sys.mount_dev("0:50", "tmpfs", "/scratch", "rw");
        sys.swap_source("/scratch/swapfile");
        assert_eq!(
            scan(&sys.roots()).unwrap_err().to_string(),
            "cannot tell which disk swap is on (source /scratch/swapfile)"
        );
        // So is a swap device that is not a kernel name in sysfs.
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.swap_source("/dev/mapper/swap");
        assert!(scan(&sys.roots()).is_err());
        // A swap device in sysfs is traced, and two swaps are two lines.
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.usb_disk("sdb", "058f:6335", None, false, 1000);
        sys.usb_disk("sdc", "058f:6335", None, false, 1000);
        sys.partition("sda", "sda1", 100);
        sys.partition("sdb", "sdb1", 100);
        sys.swap_on("sda1");
        assert_eq!(names(scan(&sys.roots()).unwrap()), ["sdb1", "sdc"]);
        // A second swap is one more line, not a replacement of the first.
        sys.swap_on("sdb1");
        assert_eq!(names(scan(&sys.roots()).unwrap()), ["sdc"]);
    }

    #[test]
    fn a_swap_file_is_on_the_disk_of_the_mount_it_lies_on() {
        // On a USB disk mounted somewhere the system does not name: the disk is the system's.
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.partition("sda", "sda1", 400);
        sys.usb_disk("sdb", "058f:6335", None, false, 1000);
        sys.mount_at("sda1", "/dev/disk/by-uuid/ABCD-1234", "/data");
        assert_eq!(names(scan(&sys.roots()).unwrap()), ["sda1", "sdb"]);
        sys.swap_source("/data/deep/swapfile");
        assert_eq!(names(scan(&sys.roots()).unwrap()), ["sdb"]);
        // The longest prefix wins: a nested mount on the other disk is not the first's.
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.usb_disk("sdb", "058f:6335", None, false, 1000);
        sys.mount_at("sda", "/dev/x", "/data");
        sys.mount_at("sdb", "/dev/y", "/data/swaps");
        sys.swap_source("/data/swaps/file");
        assert_eq!(names(scan(&sys.roots()).unwrap()), ["sda"]);
        // A swap file on the (non-USB) root says nothing against a USB disk.
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.swap_source("/swapfile");
        assert_eq!(names(scan(&sys.roots()).unwrap()), ["sda"]);
    }

    #[test]
    fn a_chain_that_cannot_be_followed_is_an_error_and_not_a_shorter_chain() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.partition("sda", "sda1", 400);
        sys.stack_on("dm0", "253:0", "sda1");
        sys.mount_dev("253:0", "/dev/mapper/data", "/data", "rw");
        assert!(scan(&sys.roots()).is_ok());
        // Its slave is a link to nothing.
        let slave = sys
            .roots()
            .sys
            .join("devices/virtual/block/dm0/slaves/sda1");
        fs::remove_file(&slave).unwrap();
        std::os::unix::fs::symlink("/nonexistent", &slave).unwrap();
        assert!(scan(&sys.roots()).is_err());
        assert!(snapshot(&sys.roots()).is_err());
        // A mount of a device that is not in sysfs at all is no chain: it is skipped.
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.mount_dev("8:250", "/dev/gone", "/data", "rw");
        assert_eq!(names(scan(&sys.roots()).unwrap()), ["sda"]);
    }

    #[test]
    fn every_mount_at_a_system_target_is_the_systems() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.partition("sda", "sda1", 400);
        sys.usb_disk("sdb", "058f:6335", None, false, 1000);
        sys.usb_disk("sdc", "058f:6335", None, false, 1000);
        // /music is mounted twice, the USB disk first and the root's disk over it.
        sys.mount_at("sda1", "/dev/x", "/music");
        sys.mount_at("sdb", "/dev/y", "/music");
        sys.mount_dev("254:1", "/dev/vda1", "/music", "rw");
        assert_eq!(names(scan(&sys.roots()).unwrap()), ["sdc"]);
        // The initramfs's rootfs under the real root has no disk and does not fail it.
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.mount_dev("0:2", "rootfs", "/", "rw");
        sys.mount_dev("254:1", "/dev/root", "/", "rw");
        assert_eq!(names(scan(&sys.roots()).unwrap()), ["sda"]);
    }

    #[test]
    fn a_device_mounted_in_and_out_of_the_mount_root_is_reported_mounted_outside_it() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.partition("sda", "sda1", 400);
        sys.mount_at("sda1", "/dev/sda1", "/run/mdma-usb/sda1");
        sys.mount_at("sda1", "/dev/sda1", "/media/stick");
        let found = scan_mounted(&sys.roots(), Path::new("/run/mdma-usb")).unwrap();
        assert_eq!(
            found[0].mounted.as_ref().unwrap().path,
            PathBuf::from("/media/stick")
        );
        // Only ours: ours.
        sys.unmount("/media/stick");
        let found = scan_mounted(&sys.roots(), Path::new("/run/mdma-usb")).unwrap();
        assert_eq!(
            found[0].mounted.as_ref().unwrap().path,
            PathBuf::from("/run/mdma-usb/sda1")
        );
    }

    #[test]
    fn a_mount_or_swap_table_that_cannot_be_read_offers_no_usb_disk() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        // Not there at all: the root cannot be told.
        let mut roots = sys.roots();
        roots.mounts = roots.mounts.with_file_name("gone");
        assert!(scan(&roots).is_err());
        assert!(snapshot(&roots).is_err());
        // A directory where the table should be.
        let mut roots = sys.roots();
        roots.mounts = roots.sys.clone();
        assert!(scan(&roots).is_err());
        assert!(snapshot(&roots).is_err());
        // No swap file is no swap; anything else wrong with it is an error.
        let mut roots = sys.roots();
        roots.swaps = roots.swaps.with_file_name("no-swaps-here");
        assert_eq!(names(scan(&roots).unwrap()), ["sda"]);
        roots.swaps = roots.sys.clone();
        assert!(scan(&roots).is_err());
        assert!(snapshot(&roots).is_err());
    }

    #[test]
    fn a_machine_whose_root_is_not_in_the_mount_table_offers_no_usb_disk() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.unmount("/");
        assert_eq!(
            scan(&sys.roots()).unwrap_err().to_string(),
            "cannot tell which disk / is on (no mount of / found)"
        );
    }

    #[test]
    fn a_device_is_mounted_where_a_mount_stands_on_it_whatever_the_source_says() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.partition("sda", "sda1", 400);
        sys.partition("sda", "sda2", 400);
        sys.usb_disk("sdb", "058f:6335", None, false, 1000);
        sys.mount_at("sda1", "/dev/disk/by-uuid/ABCD-1234", "/media/stick");
        sys.stack_on("dm0", "253:0", "sda2");
        sys.mount_dev("253:0", "/dev/mapper/data", "/data", "rw");
        let found = scan_mounted(&sys.roots(), Path::new("/run/mdma-usb")).unwrap();
        let mounted = |device: &str| {
            found
                .iter()
                .find(|d| d.device.as_str() == device)
                .unwrap()
                .mounted
                .clone()
                .map(|m| (m.path, m.mode))
        };
        assert_eq!(
            mounted("sda1"),
            Some((PathBuf::from("/media/stick"), crate::MountMode::ReadOnly))
        );
        assert_eq!(
            mounted("sda2"),
            Some((PathBuf::from("/data"), crate::MountMode::ReadWrite))
        );
        assert_eq!(mounted("sdb"), None);
        // `scan` alone leaves it for the caller.
        assert!(scan(&sys.roots())
            .unwrap()
            .iter()
            .all(|d| d.mounted.is_none()));
    }

    #[test]
    fn a_whole_usb_disk_without_a_table_mounted_at_root_is_the_system_too() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, false, 1000);
        sys.system_mount("sda", "/");
        assert_eq!(scan(&sys.roots()).unwrap(), []);
    }

    #[test]
    fn a_machine_without_sysfs_block_has_no_usb_media() {
        let sys = FakeSysfs::new();
        fs::remove_dir_all(sys.roots().sys.join("block")).unwrap();
        assert_eq!(scan(&sys.roots()).unwrap(), []);
        assert_eq!(snapshot(&sys.roots()).unwrap(), Snapshot::default());
    }

    #[test]
    fn a_machine_that_cannot_tell_its_own_disks_offers_none() {
        let nothing = tempfile::tempdir().unwrap();
        let roots = Roots {
            sys: nothing.path().join("sys"),
            udev_data: nothing.path().join("udev"),
            mounts: nothing.path().join("mounts"),
            swaps: nothing.path().join("swaps"),
        };
        assert!(scan(&roots).is_err());
        assert!(snapshot(&roots).is_err());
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
    fn the_snapshot_holds_size_partitions_and_udev_facts() {
        let sys = dr40x();
        assert_eq!(
            snapshot(&sys.roots()).unwrap(),
            Snapshot::from_disks([(
                name("sda"),
                62_333_952,
                vec![name("sda1")],
                Some(DiskSeq::new(100))
            )])
            .with_udev_facts(
                &name("sda1"),
                UdevFacts {
                    fs: Some(Filesystem::Exfat),
                    uuid: Some(FsUuid::new("0123-4567")),
                    label: Some(VolumeLabel::new("DR-40X")),
                }
            )
        );
    }

    #[test]
    fn udev_finishing_its_probe_of_a_partition_is_probed_and_not_a_change_of_the_medium() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", Some("058F63356336"), true, 62_333_952);
        let dev = sys.partition("sda", "sda1", 62_332_928);
        let before = snapshot(&sys.roots()).unwrap();
        // Nothing changed: the same facts read twice are the same snapshot.
        assert_eq!(crate::diff(&before, &snapshot(&sys.roots()).unwrap()), []);

        sys.filesystem(&dev, "exfat", Some("DR-40X"), Some("0123-4567"));
        let after = snapshot(&sys.roots()).unwrap();
        assert_eq!(
            crate::diff(&before, &after),
            [crate::Change::Probed(name("sda"))]
        );
        assert_eq!(
            before.diskseq_of(&name("sda")),
            after.diskseq_of(&name("sda"))
        );
        assert!(before.0[&name("sda")].is_same_medium(&after.0[&name("sda")]));
        // And once settled, it stays settled.
        assert_eq!(crate::diff(&after, &snapshot(&sys.roots()).unwrap()), []);
    }

    #[test]
    fn the_facts_of_a_disk_without_a_partition_table_are_in_the_snapshot_too() {
        let sys = FakeSysfs::new();
        let dev = sys.usb_disk("sdb", "0781:5567", None, true, 1000);
        let before = snapshot(&sys.roots()).unwrap();
        sys.filesystem(&dev, "vfat", Some("USB"), Some("ABCD-1234"));
        assert_eq!(
            crate::diff(&before, &snapshot(&sys.roots()).unwrap()),
            [crate::Change::Probed(name("sdb"))]
        );
    }

    #[test]
    fn facts_of_a_device_that_is_not_in_the_snapshot_change_nothing() {
        let snap = Snapshot::of([("sda", 1, &["sda1"][..])]);
        let facts = UdevFacts {
            fs: Some(Filesystem::Vfat),
            ..UdevFacts::default()
        };
        assert_eq!(snap.clone().with_udev_facts(&name("sdb1"), facts), snap);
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
    fn a_diskseq_or_size_that_does_not_parse_is_unknown_and_empty() {
        assert_eq!(parse_diskseq("junk\n"), None);
        assert_eq!(parse_diskseq("250\n"), Some(DiskSeq::new(250)));
        assert_eq!(parse_sectors("junk\n"), 0);
        assert_eq!(parse_sectors("1000\n"), 1000);
    }

    #[test]
    fn a_usb_id_is_vendor_and_product_trimmed_and_none_when_malformed() {
        assert_eq!(
            parse_usb_id("058f\n", "6335\n").unwrap().to_string(),
            "058f:6335"
        );
        assert_eq!(parse_usb_id("zz\n", "6335\n"), None);
    }

    #[test]
    fn a_disk_with_a_medium_but_no_diskseq_file_has_no_diskseq() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        sys.remove_diskseq("sda");
        let snap = snapshot(&sys.roots()).unwrap();
        assert_eq!(snap.diskseq_of(&name("sda")), None);
        assert_eq!(snap.disks().count(), 1);
    }

    #[test]
    fn a_usb_device_with_an_unparsable_id_is_skipped_for_the_one_above() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        fs::write(sys.usb_dir("sda").join("idVendor"), "zz\n").unwrap();
        // The root hub above is the nearest USB device with a valid id.
        let found = scan(&sys.roots()).unwrap();
        assert_eq!(found[0].usb_id.to_string(), "1d6b:0002");
    }

    #[test]
    fn udev_properties_are_read_from_e_lines_only() {
        let text = "S:disk/by-uuid/0123-4567\nI:1234\nE:ID_FS_TYPE=exfat\nE:ID_FS_LABEL=DR-40X\n\
                    E:ID_FS_LABEL_ENC=DR-40X\nE:ID_FS_UUID=0123-4567\nE:ID_BUS=usb\nG:systemd\n";
        assert_eq!(
            parse_udev_props(text),
            UdevFacts {
                fs: Some(Filesystem::Exfat),
                label: Some(VolumeLabel::new("DR-40X")),
                uuid: Some(FsUuid::new("0123-4567")),
            }
        );
        assert_eq!(parse_udev_props("E:ID_FS_LABEL=\n"), UdevFacts::default());
    }
}
