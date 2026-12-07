//! Powering a removable USB disk off after it is unmounted, so its light goes dark and it can be
//! pulled without a doubt (the same two steps udisks2's "power off" takes):
//!
//! 1. write `1` to `/sys/block/<disk>/device/delete`: the kernel detaches the SCSI device, which
//!    syncs and stops it;
//! 2. write `1` to the `remove` file of the USB device the disk hangs off (kernel ABI
//!    `sysfs-bus-usb`): the kernel disconnects the device and, where the hub can, cuts the port.
//!
//! [`power_off_paths`] decides, from a sysfs root and a disk name alone, whether that may be done
//! and to which files. It writes nothing, so it is tested against a fake tree; [`power_off`] is the
//! two writes. A disk that is not removable or not behind USB (the boot SD card, the NVMe) is
//! refused here, because it is not in the scan at all.

use crate::sysfs::{disks, Roots};
use crate::KernelName;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// The two files that power a disk off, in the order they are written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerOffPaths {
    /// `/sys/block/<disk>/device/delete`.
    pub scsi_delete: PathBuf,
    /// The USB device's `remove`.
    pub usb_remove: PathBuf,
}

/// Why a disk is not powered off.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PowerOffRefusal {
    #[error("{0} is not a removable USB disk")]
    NotRemovableUsb(KernelName),
    #[error("{disk} has no {file} to write to")]
    NoSwitch { disk: KernelName, file: PathBuf },
    #[error("{disk} shares its USB device with {other}, which holds a medium")]
    SharedWith { disk: KernelName, other: KernelName },
    #[error("failed to read the removable media: {0}")]
    Scan(String),
}

fn switch(disk: &KernelName, file: PathBuf) -> Result<PathBuf, PowerOffRefusal> {
    if file.is_file() {
        Ok(file)
    } else {
        Err(PowerOffRefusal::NoSwitch {
            disk: disk.clone(),
            file,
        })
    }
}

/// The files to write to power `disk` off. Only a removable disk behind a USB device is ever
/// answered, and not one that shares its USB device with another slot that holds a medium (a
/// reader with two cards in it): powering it off would pull the other card out.
pub fn power_off_paths(roots: &Roots, disk: &KernelName) -> Result<PowerOffPaths, PowerOffRefusal> {
    let all = disks(roots).map_err(|e| PowerOffRefusal::Scan(e.to_string()))?;
    let this = all
        .iter()
        .find(|d| &d.name == disk)
        .ok_or_else(|| PowerOffRefusal::NotRemovableUsb(disk.clone()))?;
    if let Some(other) = all
        .iter()
        .find(|d| &d.name != disk && d.usb_dir == this.usb_dir && d.sectors > 0)
    {
        return Err(PowerOffRefusal::SharedWith {
            disk: disk.clone(),
            other: other.name.clone(),
        });
    }
    Ok(PowerOffPaths {
        scsi_delete: switch(disk, this.dir.join("device/delete"))?,
        usb_remove: switch(disk, this.usb_dir.join("remove"))?,
    })
}

fn write_one(path: &Path) -> io::Result<()> {
    // No create, no truncate: these are attributes of the kernel, and must exist.
    OpenOptions::new().write(true).open(path)?.write_all(b"1")
}

/// Detach the SCSI device, then remove the USB device. The first failing write stops it: a disk
/// whose SCSI device could not be detached is not pulled off the bus under it.
pub fn power_off(paths: &PowerOffPaths) -> io::Result<()> {
    write_one(&paths.scsi_delete)?;
    write_one(&paths.usb_remove)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_sysfs::FakeSysfs;
    use pretty_assertions::assert_eq;
    use std::fs;

    fn name(text: &str) -> KernelName {
        KernelName::new(text).unwrap()
    }

    fn contents(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_usb_stick_is_powered_off_through_its_scsi_device_and_its_usb_device() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        let paths = power_off_paths(&sys.roots(), &name("sda")).unwrap();
        assert_eq!(paths.scsi_delete, sys.delete_file("sda"));
        assert_eq!(paths.usb_remove, sys.remove_file("sda"));
        // The files are the kernel's: the SCSI device, and the USB device above it.
        assert!(paths
            .scsi_delete
            .ends_with("0:0:0:0/block/sda/device/delete"));
        assert!(paths.usb_remove.ends_with("1-1/remove"), "{paths:?}");
        assert_eq!(contents(&paths.scsi_delete), "");
        power_off(&paths).unwrap();
        assert_eq!(contents(&paths.scsi_delete), "1");
        assert_eq!(contents(&paths.usb_remove), "1");
    }

    #[test]
    fn a_card_reader_with_an_empty_second_slot_is_powered_off() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", Some("058F63356336"), true, 62_333_952);
        sys.reader_slot("sdb", "sda", 0);
        assert!(power_off_paths(&sys.roots(), &name("sda")).is_ok());
    }

    #[test]
    fn a_card_reader_whose_other_slot_holds_a_card_is_not_powered_off() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, true, 1000);
        sys.reader_slot("sdb", "sda", 2000);
        assert_eq!(
            power_off_paths(&sys.roots(), &name("sda")),
            Err(PowerOffRefusal::SharedWith {
                disk: name("sda"),
                other: name("sdb")
            })
        );
        assert_eq!(
            power_off_paths(&sys.roots(), &name("sdb")),
            Err(PowerOffRefusal::SharedWith {
                disk: name("sdb"),
                other: name("sda")
            })
        );
    }

    #[test]
    fn a_disk_with_partitions_is_powered_off_as_the_whole_disk() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        sys.partition("sda", "sda1", 400);
        sys.partition("sda", "sda2", 400);
        let paths = power_off_paths(&sys.roots(), &name("sda")).unwrap();
        assert_eq!(paths.scsi_delete, sys.delete_file("sda"));
    }

    #[test]
    fn the_nvme_the_boot_sd_card_and_a_fixed_or_non_usb_disk_are_refused() {
        let sys = FakeSysfs::new();
        sys.non_usb_disk("nvme0n1", false, 1000);
        // The SD card slot is not behind USB, whatever it says of being removable.
        sys.non_usb_disk("mmcblk0", true, 1000);
        sys.non_usb_disk("sdz", true, 1000);
        sys.usb_disk("sdc", "0781:5567", None, false, 1000);
        for refused in ["nvme0n1", "mmcblk0", "sdz", "sdc", "sdq"] {
            assert_eq!(
                power_off_paths(&sys.roots(), &name(refused)),
                Err(PowerOffRefusal::NotRemovableUsb(name(refused))),
                "{refused}"
            );
        }
        // And nothing was written to anything.
        assert_eq!(contents(&sys.delete_file("nvme0n1")), "");
        assert_eq!(contents(&sys.delete_file("mmcblk0")), "");
    }

    #[test]
    fn a_disk_without_the_kernels_switches_is_refused() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        fs::remove_file(sys.remove_file("sda")).unwrap();
        assert!(matches!(
            power_off_paths(&sys.roots(), &name("sda")),
            Err(PowerOffRefusal::NoSwitch { .. })
        ));
    }

    #[test]
    fn the_usb_device_is_left_alone_when_the_scsi_device_cannot_be_detached() {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "0781:5567", None, true, 1000);
        let paths = power_off_paths(&sys.roots(), &name("sda")).unwrap();
        fs::remove_file(&paths.scsi_delete).unwrap();
        assert!(power_off(&paths).is_err());
        assert_eq!(contents(&paths.usb_remove), "");
    }
}
