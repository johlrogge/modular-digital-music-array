//! Stopping a USB disk (a stick, an SSD or a spinning drive) after it is unmounted, so it is
//! detached from the system and can be pulled without a doubt (the steps udisks2's "power off"
//! takes):
//!
//! 1. write `1` to `manage_system_start_stop` (`manage_start_stop` on older kernels) of the disk's
//!    `scsi_disk`: the disk driver then sends the drive a STOP UNIT when the device is detached, so
//!    a spinning drive spins down (a stick or an SSD ignores it);
//! 2. write `1` to `/sys/block/<disk>/device/delete`: the kernel detaches the SCSI device, syncing
//!    the cache and, after step 1, stopping the drive;
//! 3. write `1` to the `remove` file of the USB device the disk hangs off (kernel ABI
//!    `sysfs-bus-usb`): the kernel disconnects the device and, where the hub can, cuts the port.
//!    (The Pi 5 may keep the port powered: on some sticks the light stays on.)
//!
//! [`power_off_paths`] decides, from a sysfs root and a disk name alone, whether that may be done
//! and to which files. It writes nothing, so it is tested against a fake tree; [`power_off`] is the
//! writes. What is refused, and why, is in [`PowerOffRefusal`]: a disk that is not behind USB (the
//! boot SD card, the NVMe) or is the machine's own is not in the scan at all; a disk with anything
//! mounted from it is not powered off; a USB device that is more than the one disk (a hub, another
//! interface, a device plugged into it, another block device under it) is never removed, because
//! removing it would take the rest with it.

use crate::sysfs::{disks, partitions, read_sectors, read_trimmed, Roots};
use crate::system_disks::{MountTable, SystemDisks};
use crate::KernelName;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// The files that power a disk off, in the order they are written. All are canonical (no symlink
/// left in them) and checked to be where they should be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerOffPaths {
    /// The disk driver's `manage_system_start_stop` (or `manage_start_stop`), which makes the
    /// detach stop the drive. `None` when the kernel has neither.
    pub stop: Option<PathBuf>,
    /// The SCSI device's `delete`.
    pub scsi_delete: PathBuf,
    /// The USB device's `remove`.
    pub usb_remove: PathBuf,
}

/// Why a disk is not powered off. [`is_skip`](Self::is_skip) tells a fault from a disk that just
/// is not powered off.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PowerOffRefusal {
    #[error("{0} is not a USB disk")]
    NotUsbMedia(KernelName),
    /// Something is mounted from the disk (a partition, or a device stacked on it), wherever.
    #[error("{disk} is still mounted at {at}")]
    Mounted { disk: KernelName, at: PathBuf },
    #[error("{disk} has no {file} to write to")]
    NoSwitch { disk: KernelName, file: PathBuf },
    #[error("the USB device of {disk} is not only a storage drive ({class})")]
    Composite { disk: KernelName, class: String },
    #[error("{device} is in use by another block device")]
    InUse { device: KernelName },
    #[error("{disk}'s {file} is not under its own USB device")]
    Misplaced { disk: KernelName, file: PathBuf },
    #[error("failed to read the USB media: {0}")]
    Scan(String),
    /// A card reader stays on the bus: the next card is seen without plugging the reader in again.
    #[error("{disk} is a card reader; it stays on the bus for the next card")]
    Reader { disk: KernelName },
    #[error("{disk} shares its USB device with {other}, which holds a medium")]
    OtherSlot { disk: KernelName, other: KernelName },
}

impl PowerOffRefusal {
    /// The disk is fine as it is: not powering it off is no fault.
    pub fn is_skip(&self) -> bool {
        matches!(self, Self::Reader { .. } | Self::OtherSlot { .. })
    }
}

fn switch(disk: &KernelName, file: PathBuf) -> Result<PathBuf, PowerOffRefusal> {
    fs::canonicalize(&file).map_err(|_| PowerOffRefusal::NoSwitch {
        disk: disk.clone(),
        file,
    })
}

/// That the USB device `usb_dir` is a mass-storage drive and nothing else: not a hub, only
/// interfaces of class 08 and no USB device plugged into it.
fn check_storage_only(disk: &KernelName, usb_dir: &Path) -> Result<(), PowerOffRefusal> {
    let composite = |class: String| PowerOffRefusal::Composite {
        disk: disk.clone(),
        class,
    };
    if read_trimmed(&usb_dir.join("bDeviceClass")).as_deref() == Some("09") {
        return Err(composite("a hub".into()));
    }
    let usb_name = usb_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let interface_prefix = format!("{usb_name}:");
    let entries = fs::read_dir(usb_dir).map_err(|e| PowerOffRefusal::Scan(e.to_string()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(&interface_prefix) {
            match read_trimmed(&path.join("bInterfaceClass")) {
                Some(class) if class != "08" => {
                    return Err(composite(format!("interface of class {class}")))
                }
                _ => {}
            }
        } else if path.join("idVendor").is_file() {
            return Err(composite("another USB device is plugged into it".into()));
        }
    }
    Ok(())
}

/// Another block device than `disk` under `usb_dir` that holds a medium, whatever it says of being
/// removable: its own LUN of the same USB device.
fn other_block_device(
    roots: &Roots,
    disk_dir: &Path,
    usb_dir: &Path,
) -> Result<Option<KernelName>, PowerOffRefusal> {
    let entries = match fs::read_dir(roots.sys.join("block")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(PowerOffRefusal::Scan(e.to_string())),
    };
    for entry in entries.flatten() {
        let Ok(dir) = fs::canonicalize(entry.path()) else {
            continue;
        };
        if dir == disk_dir || !dir.starts_with(usb_dir) || read_sectors(&dir.join("size")) == 0 {
            continue;
        }
        if let Ok(name) = KernelName::new(entry.file_name().to_string_lossy()) {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

/// The files to write to power `disk` off, or why not (see [`PowerOffRefusal`]).
pub fn power_off_paths(roots: &Roots, disk: &KernelName) -> Result<PowerOffPaths, PowerOffRefusal> {
    let scan = |e: io::Error| PowerOffRefusal::Scan(e.to_string());
    let table = MountTable::read(roots).map_err(scan)?;
    let system = SystemDisks::from_table(&table).map_err(scan)?;
    let all = disks(roots, &system).map_err(scan)?;
    let this = all
        .iter()
        .find(|d| &d.name == disk)
        .ok_or_else(|| PowerOffRefusal::NotUsbMedia(disk.clone()))?;
    // A reader reports `media_change`: the card goes in and out, and the reader stays.
    if read_trimmed(&this.dir.join("events")).is_some_and(|e| e.contains("media_change")) {
        return Err(PowerOffRefusal::Reader { disk: disk.clone() });
    }
    check_storage_only(disk, &this.usb_dir)?;
    if let Some(other) = other_block_device(roots, &this.dir, &this.usb_dir)? {
        return Err(PowerOffRefusal::OtherSlot {
            disk: disk.clone(),
            other,
        });
    }
    if this.has_holders {
        return Err(PowerOffRefusal::InUse {
            device: disk.clone(),
        });
    }
    let parts = partitions(this).map_err(scan)?;
    if let Some(held) = parts.iter().find(|p| p.has_holders) {
        return Err(PowerOffRefusal::InUse {
            device: held.name.clone(),
        });
    }
    // Mounted from any part of the disk, by device number: whatever the source says, and through
    // device-mapper or md.
    let devs = this
        .dev_num()
        .into_iter()
        .chain(parts.iter().filter_map(|p| p.dev_num()));
    if let Some(mount) = devs.into_iter().find_map(|dev| table.mounts_of(dev).next()) {
        return Err(PowerOffRefusal::Mounted {
            disk: disk.clone(),
            at: mount.target.clone(),
        });
    }

    let scsi_delete = switch(disk, this.dir.join("device/delete"))?;
    let usb_remove = switch(disk, this.usb_dir.join("remove"))?;
    let stop = stop_file(&scsi_delete);
    // Defence in depth: the files really are the disk's own SCSI device and USB device.
    let sys = fs::canonicalize(&roots.sys).unwrap_or_else(|_| roots.sys.clone());
    let misplaced = |file: &Path| PowerOffRefusal::Misplaced {
        disk: disk.clone(),
        file: file.to_path_buf(),
    };
    if !scsi_delete.starts_with(&this.usb_dir) {
        return Err(misplaced(&scsi_delete));
    }
    if !usb_remove.starts_with(&sys) || usb_remove.parent() != Some(this.usb_dir.as_path()) {
        return Err(misplaced(&usb_remove));
    }
    if let Some(stop) = stop.as_ref().filter(|s| !s.starts_with(&this.usb_dir)) {
        return Err(misplaced(stop));
    }
    Ok(PowerOffPaths {
        stop,
        scsi_delete,
        usb_remove,
    })
}

/// The switch of the disk driver that makes a detach stop the drive: in the `scsi_disk` directory
/// of the SCSI device whose `delete` is `scsi_delete`. `manage_system_start_stop` is the newer
/// name, `manage_start_stop` the older one.
fn stop_file(scsi_delete: &Path) -> Option<PathBuf> {
    let scsi_disk = fs::read_dir(scsi_delete.parent()?.join("scsi_disk")).ok()?;
    scsi_disk.flatten().find_map(|entry| {
        ["manage_system_start_stop", "manage_start_stop"]
            .iter()
            .find_map(|name| fs::canonicalize(entry.path().join(name)).ok())
    })
}

fn write_one(path: &Path) -> io::Result<()> {
    // No create, no truncate: these are attributes of the kernel, and must exist.
    OpenOptions::new().write(true).open(path)?.write_all(b"1")
}

/// Make the detach stop the drive, detach the SCSI device, then remove the USB device. The first
/// failing write stops it: a disk whose SCSI device could not be detached is not pulled off the bus
/// under it. The error says which step failed.
pub fn power_off(paths: &PowerOffPaths) -> io::Result<()> {
    let step = |what: &str, path: &Path, e: io::Error| {
        io::Error::new(e.kind(), format!("{what} ({}) failed: {e}", path.display()))
    };
    if let Some(stop) = &paths.stop {
        write_one(stop).map_err(|e| step("telling the drive to stop on detach", stop, e))?;
    }
    write_one(&paths.scsi_delete)
        .map_err(|e| step("detaching the SCSI device", &paths.scsi_delete, e))?;
    write_one(&paths.usb_remove).map_err(|e| step("removing the USB device", &paths.usb_remove, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_sysfs::FakeSysfs;
    use pretty_assertions::assert_eq;

    fn name(text: &str) -> KernelName {
        KernelName::new(text).unwrap()
    }

    fn contents(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    fn paths(sys: &FakeSysfs, disk: &str) -> Result<PowerOffPaths, PowerOffRefusal> {
        power_off_paths(&sys.roots(), &name(disk))
    }

    #[test]
    fn a_usb_stick_is_powered_off_through_its_scsi_device_and_its_usb_device() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        let paths = paths(&sys, "sda").unwrap();
        // The files are the kernel's: the SCSI device, and the USB device above it.
        assert!(paths.scsi_delete.ends_with("0:0:0:0/delete"), "{paths:?}");
        assert!(paths.usb_remove.ends_with("1-1/remove"), "{paths:?}");
        assert_eq!(contents(&paths.scsi_delete), "");
        power_off(&paths).unwrap();
        assert_eq!(contents(&sys.delete_file("sda")), "1");
        assert_eq!(contents(&sys.remove_file("sda")), "1");
    }

    #[test]
    fn a_stick_behind_a_hub_is_removed_by_its_own_usb_device_never_the_hubs() {
        let sys = FakeSysfs::new();
        sys.usb_disk_behind_hub("sda", "0781:5567", 1000);
        let paths = paths(&sys, "sda").unwrap();
        assert!(paths.usb_remove.ends_with("1-1/1-1.2/remove"), "{paths:?}");
        power_off(&paths).unwrap();
        assert_eq!(contents(&sys.remove_file("sda")), "1");
        let hub = sys.usb_dir("sda").parent().unwrap().join("remove");
        assert_eq!(contents(&hub), "", "the hub stays");
    }

    #[test]
    fn a_card_reader_is_not_powered_off_it_stays_for_the_next_card() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", Some("058F63356336"), true, 62_333_952);
        sys.set_events("sda", "media_change");
        let refusal = paths(&sys, "sda").unwrap_err();
        assert_eq!(refusal, PowerOffRefusal::Reader { disk: name("sda") });
        assert!(refusal.is_skip());
    }

    #[test]
    fn an_empty_second_slot_does_not_keep_a_disk_from_being_powered_off() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, true, 1000);
        sys.reader_slot("sdb", "sda", 0);
        assert!(paths(&sys, "sda").is_ok());
    }

    #[test]
    fn another_slot_of_the_same_usb_device_that_holds_a_medium_is_not_powered_off() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, true, 1000);
        sys.reader_slot("sdb", "sda", 2000);
        for (disk, other) in [("sda", "sdb"), ("sdb", "sda")] {
            let refusal = paths(&sys, disk).unwrap_err();
            assert_eq!(
                refusal,
                PowerOffRefusal::OtherSlot {
                    disk: name(disk),
                    other: name(other)
                }
            );
            assert!(refusal.is_skip());
        }
    }

    #[test]
    fn a_fixed_lun_of_the_same_usb_device_that_has_sectors_stops_it_too() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        sys.fixed_slot("sdb", "sda", 5000);
        assert_eq!(
            paths(&sys, "sda"),
            Err(PowerOffRefusal::OtherSlot {
                disk: name("sda"),
                other: name("sdb")
            })
        );
    }

    #[test]
    fn a_usb_device_that_is_more_than_storage_is_never_removed() {
        let composite = |sys: &FakeSysfs| match paths(sys, "sda") {
            Err(PowerOffRefusal::Composite { class, .. }) => class,
            other => panic!("expected Composite, got {other:?}"),
        };
        // An audio interface next to the storage.
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        sys.extra_interface("sda", "01");
        assert_eq!(composite(&sys), "interface of class 01");
        // Another USB device plugged into it.
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        sys.child_usb_device("sda");
        assert_eq!(composite(&sys), "another USB device is plugged into it");
        // A hub.
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        sys.set_device_class("sda", "09");
        assert_eq!(composite(&sys), "a hub");
        // A second mass-storage interface is storage still.
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        sys.extra_interface("sda", "08");
        assert!(paths(&sys, "sda").is_ok());
    }

    #[test]
    fn a_disk_with_partitions_is_powered_off_as_the_whole_disk() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        sys.partition("sda", "sda1", 400);
        sys.partition("sda", "sda2", 400);
        assert!(paths(&sys, "sda").is_ok());
    }

    #[test]
    fn a_disk_or_partition_with_another_block_device_stacked_on_it_is_in_use() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        sys.partition("sda", "sda1", 400);
        sys.add_holder("sda1");
        assert_eq!(
            paths(&sys, "sda").unwrap_err().to_string(),
            "sda1 is in use by another block device"
        );
        let sys = FakeSysfs::new();
        sys.usb_disk("sdb", "0781:5567", None, true, 1000);
        sys.add_holder("sdb");
        assert_eq!(
            paths(&sys, "sdb"),
            Err(PowerOffRefusal::InUse {
                device: name("sdb")
            })
        );
    }

    #[test]
    fn the_nvme_the_boot_sd_card_and_a_fixed_or_non_usb_disk_are_refused() {
        let sys = FakeSysfs::new();
        sys.non_usb_disk("nvme0n1", false, 1000);
        // The SD card slot is not behind USB, whatever it says of being removable.
        sys.non_usb_disk("mmcblk0", true, 1000);
        sys.non_usb_disk("sdz", true, 1000);
        for refused in ["nvme0n1", "mmcblk0", "sdz", "sdq"] {
            assert_eq!(
                paths(&sys, refused),
                Err(PowerOffRefusal::NotUsbMedia(name(refused))),
                "{refused}"
            );
        }
        // And nothing was written to anything.
        assert_eq!(contents(&sys.delete_file("nvme0n1")), "");
        assert_eq!(contents(&sys.delete_file("mmcblk0")), "");
    }

    #[test]
    fn a_usb_disk_that_says_it_is_not_removable_is_powered_off_like_any_other() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, false, 1000);
        assert!(paths(&sys, "sda").is_ok());
    }

    #[test]
    fn a_usb_disk_the_system_runs_on_is_never_powered_off() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, false, 1000);
        sys.partition("sda", "sda1", 400);
        sys.mount_at("sda1", "/dev/root", "/");
        assert_eq!(
            paths(&sys, "sda"),
            Err(PowerOffRefusal::NotUsbMedia(name("sda")))
        );
        assert_eq!(contents(&sys.delete_file("sda")), "");
        assert_eq!(contents(&sys.remove_file("sda")), "");
    }

    #[test]
    fn a_table_that_cannot_be_read_is_a_refusal_not_a_go_ahead() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, false, 1000);
        let mut roots = sys.roots();
        roots.mounts = roots.sys.clone();
        assert!(matches!(
            power_off_paths(&roots, &name("sda")),
            Err(PowerOffRefusal::Scan(_))
        ));
    }

    #[test]
    fn a_disk_with_anything_mounted_from_it_is_not_powered_off_whatever_the_source_says() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, false, 1000);
        sys.partition("sda", "sda1", 400);
        sys.partition("sda", "sda2", 400);
        sys.mount_at("sda1", "/dev/disk/by-uuid/ABCD-1234", "/media/stick");
        assert_eq!(
            paths(&sys, "sda"),
            Err(PowerOffRefusal::Mounted {
                disk: name("sda"),
                at: PathBuf::from("/media/stick")
            })
        );
        // Mounted through a device stacked on the other partition.
        sys.unmount("/media/stick");
        assert!(paths(&sys, "sda").is_ok());
        sys.stack_on("dm0", "253:0", "sda2");
        sys.mount_dev("253:0", "/dev/mapper/data", "/data", "rw");
        assert_eq!(
            paths(&sys, "sda"),
            Err(PowerOffRefusal::Mounted {
                disk: name("sda"),
                at: PathBuf::from("/data")
            })
        );
    }

    #[test]
    fn a_spinning_drive_is_told_to_stop_before_it_is_detached() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, false, 1000);
        let paths = paths(&sys, "sda").unwrap();
        let stop = paths.stop.clone().expect("the drive's stop switch");
        assert!(
            stop.ends_with("scsi_disk/0:0:0:0/manage_system_start_stop"),
            "{stop:?}"
        );
        power_off(&paths).unwrap();
        assert_eq!(contents(&sys.stop_file("sda")), "1");
        assert_eq!(contents(&sys.delete_file("sda")), "1");
    }

    #[test]
    fn an_older_kernel_has_manage_start_stop_and_one_without_either_stops_nothing() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, false, 1000);
        let old = sys.stop_file("sda");
        let dir = fs::canonicalize(old.parent().unwrap()).unwrap();
        fs::remove_file(dir.join("manage_system_start_stop")).unwrap();
        assert_eq!(paths(&sys, "sda").unwrap().stop, None);
        fs::write(dir.join("manage_start_stop"), "").unwrap();
        let found = paths(&sys, "sda").unwrap().stop.unwrap();
        assert!(found.ends_with("manage_start_stop"), "{found:?}");
    }

    #[test]
    fn a_stop_switch_outside_the_usb_device_is_refused_and_a_failing_one_stops_everything() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, false, 1000);
        let stop = fs::canonicalize(sys.stop_file("sda")).unwrap();
        let outside = sys.roots().sys.join("elsewhere-stop");
        fs::write(&outside, "").unwrap();
        fs::remove_file(&stop).unwrap();
        std::os::unix::fs::symlink(&outside, &stop).unwrap();
        assert!(matches!(
            paths(&sys, "sda"),
            Err(PowerOffRefusal::Misplaced { .. })
        ));

        let sys = FakeSysfs::new();
        sys.usb_disk("sdb", "0781:5567", None, false, 1000);
        let paths = self::paths(&sys, "sdb").unwrap();
        fs::remove_file(paths.stop.as_ref().unwrap()).unwrap();
        let error = power_off(&paths).unwrap_err().to_string();
        assert!(
            error.starts_with("telling the drive to stop on detach ("),
            "{error}"
        );
        assert_eq!(contents(&paths.scsi_delete), "", "nothing is detached");
    }

    #[test]
    fn a_disk_without_the_kernels_switches_is_refused() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        fs::remove_file(sys.remove_file("sda")).unwrap();
        assert!(matches!(
            paths(&sys, "sda"),
            Err(PowerOffRefusal::NoSwitch { .. })
        ));
    }

    #[test]
    fn a_scsi_device_that_is_not_under_the_usb_device_is_refused() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        sys.misdirect_device("sda");
        assert!(matches!(
            paths(&sys, "sda"),
            Err(PowerOffRefusal::Misplaced { .. })
        ));
    }

    #[test]
    fn a_failed_step_is_named_and_the_usb_device_is_left_alone_when_the_scsi_device_stays() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        let paths = paths(&sys, "sda").unwrap();
        fs::remove_file(&paths.scsi_delete).unwrap();
        let error = power_off(&paths).unwrap_err().to_string();
        assert!(error.starts_with("detaching the SCSI device ("), "{error}");
        assert_eq!(contents(&paths.usb_remove), "");

        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        let paths = self::paths(&sys, "sda").unwrap();
        fs::remove_file(&paths.usb_remove).unwrap();
        let error = power_off(&paths).unwrap_err().to_string();
        assert!(error.starts_with("removing the USB device ("), "{error}");
    }

    #[test]
    fn a_usb_device_that_is_not_the_parent_of_the_remove_file_is_refused() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        // `remove` is a link to a file that is in the tree, but of another directory.
        let elsewhere = sys.roots().sys.join("elsewhere-remove");
        fs::write(&elsewhere, "").unwrap();
        let remove = sys.remove_file("sda");
        fs::remove_file(&remove).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &remove).unwrap();
        match paths(&sys, "sda") {
            Err(PowerOffRefusal::Misplaced { disk, file }) => {
                assert_eq!(disk, name("sda"));
                assert!(file.ends_with("elsewhere-remove"), "{file:?}");
            }
            other => panic!("expected Misplaced, got {other:?}"),
        }
    }

    #[test]
    fn a_remove_file_outside_sysfs_is_refused() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("remove");
        fs::write(&target, "").unwrap();
        let remove = sys.remove_file("sda");
        fs::remove_file(&remove).unwrap();
        std::os::unix::fs::symlink(&target, &remove).unwrap();
        assert!(matches!(
            paths(&sys, "sda"),
            Err(PowerOffRefusal::Misplaced { .. })
        ));
    }

    #[test]
    fn a_disk_with_events_that_are_not_media_change_is_not_a_reader() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        // No events file at all.
        assert!(paths(&sys, "sda").is_ok());
        sys.set_events("sda", "eject_request");
        assert!(paths(&sys, "sda").is_ok());
    }

    #[test]
    fn a_missing_or_unreadable_interface_class_does_not_make_a_device_composite() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        let usb = sys.usb_dir("sda");
        let name = usb.file_name().unwrap().to_string_lossy().to_string();
        // An interface directory without a bInterfaceClass, and a plain file of the other kind.
        fs::create_dir_all(usb.join(format!("{name}:1.1"))).unwrap();
        fs::write(usb.join("power_note"), "x").unwrap();
        assert!(paths(&sys, "sda").is_ok());
    }

    #[test]
    fn a_usb_device_without_a_product_id_is_not_the_disks_own_and_the_hub_above_refuses() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        fs::remove_file(sys.usb_dir("sda").join("idProduct")).unwrap();
        // The nearest complete USB device is now the root hub.
        match paths(&sys, "sda") {
            Err(PowerOffRefusal::Composite { class, .. }) => assert_eq!(class, "a hub"),
            other => panic!("expected Composite, got {other:?}"),
        }
    }

    #[test]
    fn a_dangling_block_entry_does_not_keep_a_disk_from_being_powered_off() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        std::os::unix::fs::symlink("../devices/gone", sys.roots().sys.join("block/sdgone"))
            .unwrap();
        assert!(paths(&sys, "sda").is_ok());
    }

    #[test]
    fn a_missing_scsi_delete_names_the_file_in_the_refusal() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        fs::remove_file(sys.delete_file("sda")).unwrap();
        match paths(&sys, "sda") {
            Err(PowerOffRefusal::NoSwitch { disk, file }) => {
                assert_eq!(disk, name("sda"));
                assert!(file.ends_with("device/delete"), "{file:?}");
            }
            other => panic!("expected NoSwitch, got {other:?}"),
        }
    }

    #[test]
    fn every_refusal_says_what_is_wrong() {
        let disk = name("sda");
        let cases = [
            (
                PowerOffRefusal::NotUsbMedia(disk.clone()),
                "sda is not a USB disk",
                false,
            ),
            (
                PowerOffRefusal::Mounted {
                    disk: disk.clone(),
                    at: PathBuf::from("/media/x"),
                },
                "sda is still mounted at /media/x",
                false,
            ),
            (
                PowerOffRefusal::NoSwitch {
                    disk: disk.clone(),
                    file: PathBuf::from("/x/delete"),
                },
                "sda has no /x/delete to write to",
                false,
            ),
            (
                PowerOffRefusal::Composite {
                    disk: disk.clone(),
                    class: "a hub".into(),
                },
                "the USB device of sda is not only a storage drive (a hub)",
                false,
            ),
            (
                PowerOffRefusal::InUse {
                    device: disk.clone(),
                },
                "sda is in use by another block device",
                false,
            ),
            (
                PowerOffRefusal::Misplaced {
                    disk: disk.clone(),
                    file: PathBuf::from("/x/remove"),
                },
                "sda's /x/remove is not under its own USB device",
                false,
            ),
            (
                PowerOffRefusal::Scan("boom".into()),
                "failed to read the USB media: boom",
                false,
            ),
            (
                PowerOffRefusal::Reader { disk: disk.clone() },
                "sda is a card reader; it stays on the bus for the next card",
                true,
            ),
            (
                PowerOffRefusal::OtherSlot {
                    disk: disk.clone(),
                    other: name("sdb"),
                },
                "sda shares its USB device with sdb, which holds a medium",
                true,
            ),
        ];
        for (refusal, text, skip) in cases {
            assert_eq!(refusal.to_string(), text);
            assert_eq!(refusal.is_skip(), skip, "{text}");
        }
    }
}
