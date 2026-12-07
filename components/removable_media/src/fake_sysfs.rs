//! A tempdir tree that looks like `/sys` and the udev database, for tests.
//!
//! Real sysfs has `block/<name>` as a symlink into the device tree, and the USB device
//! (`idVendor`, `idProduct`, `serial`) several levels above the block device. The fake keeps that
//! shape, because finding the USB ancestor through a symlink is part of what is tested.

use crate::sysfs::Roots;
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// A fake `/sys` and `/run/udev/data`, removed when dropped.
pub struct FakeSysfs {
    dir: TempDir,
    next_minor: Cell<u32>,
    next_usb_bus: Cell<u32>,
    next_diskseq: Cell<u64>,
    next_lun: Cell<u32>,
}

impl Default for FakeSysfs {
    fn default() -> Self {
        Self::new()
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("a parent")).expect("create dirs");
    fs::write(path, text).expect("write file");
}

impl FakeSysfs {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::create_dir_all(dir.path().join("sys/block")).expect("sys/block");
        fs::create_dir_all(dir.path().join("udev")).expect("udev");
        Self {
            dir,
            next_minor: Cell::new(0),
            next_usb_bus: Cell::new(1),
            next_diskseq: Cell::new(100),
            next_lun: Cell::new(1),
        }
    }

    fn block_dir(&self, device: &str) -> PathBuf {
        // A partition is a directory of its disk's, so look for it there if it is not a disk.
        let disk = self.dir.path().join("sys/block").join(device);
        if let Ok(real) = fs::canonicalize(&disk) {
            return real;
        }
        let blocks = self.dir.path().join("sys/block");
        for entry in fs::read_dir(blocks).expect("sys/block").flatten() {
            let real = fs::canonicalize(entry.path()).expect("disk");
            if real.join(device).join("partition").is_file() {
                return real.join(device);
            }
        }
        panic!("no block device {device}");
    }

    /// Give `disk` another `diskseq`: a different medium in the same reader.
    pub fn set_diskseq(&self, disk: &str, seq: u64) {
        write(&self.block_dir(disk).join("diskseq"), &format!("{seq}\n"));
    }

    /// A kernel that does not report `diskseq` for `disk`.
    pub fn remove_diskseq(&self, disk: &str) {
        fs::remove_file(self.block_dir(disk).join("diskseq")).expect("diskseq");
    }

    /// Stack another block device (device-mapper, md) on `device`, a disk or a partition.
    pub fn add_holder(&self, device: &str) {
        let holders = self.block_dir(device).join("holders/dm-0");
        fs::create_dir_all(holders).expect("holders");
    }

    /// The roots to scan.
    pub fn roots(&self) -> Roots {
        Roots {
            sys: self.dir.path().join("sys"),
            udev_data: self.dir.path().join("udev"),
        }
    }

    fn next_dev(&self) -> String {
        let minor = self.next_minor.get();
        self.next_minor.set(minor + 16);
        format!("8:{minor}")
    }

    fn link_block(&self, name: &str, real: &Path) {
        let link = self.dir.path().join("sys/block").join(name);
        let _ = fs::remove_file(&link);
        // Relative, like the kernel's: ../devices/...
        let target = pathdiff(real, &self.dir.path().join("sys/block"));
        symlink(target, link).expect("symlink");
    }

    /// A disk behind a USB device `usb_id` (`058f:6335`). Returns the disk's `major:minor`.
    pub fn usb_disk(
        &self,
        name: &str,
        usb_id: &str,
        serial: Option<&str>,
        removable: bool,
        sectors: u64,
    ) -> String {
        let bus = self.next_usb_bus.get();
        self.next_usb_bus.set(bus + 1);
        let root = self.root_hub(bus);
        let usb = root.join(format!("{bus}-1"));
        self.usb_device(&usb, usb_id, serial, "00");
        self.storage_disk(&usb, name, removable, sectors)
    }

    /// As [`usb_disk`](Self::usb_disk), behind a hub (which has a `remove` file of its own, that
    /// must never be written for the disk).
    pub fn usb_disk_behind_hub(&self, name: &str, usb_id: &str, sectors: u64) -> String {
        let bus = self.next_usb_bus.get();
        self.next_usb_bus.set(bus + 1);
        let hub = self.root_hub(bus).join(format!("{bus}-1"));
        self.usb_device(&hub, "05e3:0608", None, "09");
        let usb = hub.join(format!("{bus}-1.2"));
        self.usb_device(&usb, usb_id, None, "00");
        self.storage_disk(&usb, name, true, sectors)
    }

    /// The root hub of `bus`: a USB device in the tree above every other one, with an id of its own.
    fn root_hub(&self, bus: u32) -> PathBuf {
        let root = self
            .dir
            .path()
            .join(format!("sys/devices/pci0000:00/usb{bus}"));
        self.usb_device(&root, "1d6b:0002", None, "09");
        root
    }

    /// A USB device directory: its ids, device class and the write-only `remove`.
    fn usb_device(&self, dir: &Path, usb_id: &str, serial: Option<&str>, class: &str) {
        let (vendor, product) = usb_id.split_once(':').expect("vendor:product");
        write(&dir.join("idVendor"), &format!("{vendor}\n"));
        write(&dir.join("idProduct"), &format!("{product}\n"));
        write(&dir.join("bDeviceClass"), &format!("{class}\n"));
        if let Some(serial) = serial {
            write(&dir.join("serial"), &format!("{serial}\n"));
        }
        write(&dir.join("remove"), "");
    }

    /// A mass-storage interface (class 08) of the USB device `usb`, with a disk behind it.
    fn storage_disk(&self, usb: &Path, name: &str, removable: bool, sectors: u64) -> String {
        let usb_name = usb
            .file_name()
            .expect("a USB device name")
            .to_string_lossy();
        let interface = usb.join(format!("{usb_name}:1.0"));
        write(&interface.join("bInterfaceClass"), "08\n");
        let real = interface.join(format!("host0/target0:0:0/0:0:0:0/block/{name}"));
        self.disk_files(name, &real, removable, sectors)
    }

    /// What the kernel says of `disk`'s events (`media_change` for a card reader).
    pub fn set_events(&self, disk: &str, events: &str) {
        write(&self.block_dir(disk).join("events"), &format!("{events}\n"));
    }

    /// Another interface of `disk`'s USB device, of `class` (`01` audio, `03` HID).
    pub fn extra_interface(&self, disk: &str, class: &str) {
        let usb = self.usb_dir(disk);
        let name = usb
            .file_name()
            .expect("a name")
            .to_string_lossy()
            .to_string();
        write(
            &usb.join(format!("{name}:1.1/bInterfaceClass")),
            &format!("{class}\n"),
        );
    }

    /// A USB device plugged into `disk`'s USB device (it is a hub, then).
    pub fn child_usb_device(&self, disk: &str) {
        let usb = self.usb_dir(disk);
        let name = usb
            .file_name()
            .expect("a name")
            .to_string_lossy()
            .to_string();
        self.usb_device(&usb.join(format!("{name}.4")), "0781:5567", None, "00");
    }

    /// `disk`'s USB device says it is of device class `class` (`09` is a hub).
    pub fn set_device_class(&self, disk: &str, class: &str) {
        write(
            &self.usb_dir(disk).join("bDeviceClass"),
            &format!("{class}\n"),
        );
    }

    /// `disk`'s `device` link points somewhere that is not under its USB device.
    pub fn misdirect_device(&self, disk: &str) {
        let elsewhere = self.dir.path().join("sys/devices/elsewhere");
        write(&elsewhere.join("delete"), "");
        let link = self.block_dir(disk).join("device");
        fs::remove_file(&link).expect("device link");
        symlink(&elsewhere, link).expect("device link");
    }

    /// A disk that is not behind a USB device.
    pub fn non_usb_disk(&self, name: &str, removable: bool, sectors: u64) -> String {
        let real = self.dir.path().join(format!(
            "sys/devices/pci0000:00/0000:00:1f.2/ata1/block/{name}"
        ));
        self.disk_files(name, &real, removable, sectors)
    }

    fn disk_files(&self, name: &str, real: &Path, removable: bool, sectors: u64) -> String {
        let dev = self.next_dev();
        write(
            &real.join("removable"),
            if removable { "1\n" } else { "0\n" },
        );
        write(&real.join("size"), &format!("{sectors}\n"));
        write(&real.join("dev"), &format!("{dev}\n"));
        let seq = self.next_diskseq.get();
        self.next_diskseq.set(seq + 1);
        write(&real.join("diskseq"), &format!("{seq}\n"));
        // As in the kernel's tree: `block/<name>/device` is the SCSI device (two levels up, past
        // `block`), and it has the write-only `delete` file.
        let scsi = real.parent().and_then(Path::parent).expect("a SCSI device");
        write(&scsi.join("delete"), "");
        symlink("../..", real.join("device")).expect("device link");
        self.link_block(name, real);
        dev
    }

    /// The USB device directory `disk` hangs off (it has the write-only `remove` file).
    pub fn usb_dir(&self, disk: &str) -> PathBuf {
        let real = self.block_dir(disk);
        real.ancestors()
            .find(|dir| dir.join("idVendor").is_file())
            .expect("a USB disk")
            .to_path_buf()
    }

    /// The file written to detach `disk`'s SCSI device.
    pub fn delete_file(&self, disk: &str) -> PathBuf {
        self.block_dir(disk).join("device/delete")
    }

    /// The file written to power off the USB device `disk` hangs off.
    pub fn remove_file(&self, disk: &str) -> PathBuf {
        self.usb_dir(disk).join("remove")
    }

    /// Another slot (logical unit) of the card reader `disk` is a slot of: a disk on the same USB
    /// device.
    pub fn reader_slot(&self, name: &str, beside: &str, sectors: u64) -> String {
        self.slot(name, beside, true, sectors)
    }

    /// Another logical unit of `beside`'s USB device that is not removable (a fixed disk of a
    /// composite drive).
    pub fn fixed_slot(&self, name: &str, beside: &str, sectors: u64) -> String {
        self.slot(name, beside, false, sectors)
    }

    fn slot(&self, name: &str, beside: &str, removable: bool, sectors: u64) -> String {
        let usb = self.usb_dir(beside);
        let lun = self.next_lun.get();
        self.next_lun.set(lun + 1);
        let bus = usb
            .file_name()
            .expect("a USB device name")
            .to_string_lossy()
            .to_string();
        let real = usb.join(format!(
            "{bus}:1.0/host0/target0:0:0/0:0:0:{lun}/block/{name}"
        ));
        self.disk_files(name, &real, removable, sectors)
    }

    /// A partition of `disk`. Returns its `major:minor`.
    pub fn partition(&self, disk: &str, name: &str, sectors: u64) -> String {
        let real = fs::canonicalize(self.dir.path().join("sys/block").join(disk))
            .expect("the disk exists");
        let disk_dev = fs::read_to_string(real.join("dev")).expect("disk dev");
        let (major, minor) = disk_dev.trim().split_once(':').expect("major:minor");
        let index = real
            .read_dir()
            .expect("read disk")
            .filter(|e| {
                e.as_ref()
                    .is_ok_and(|e| e.path().join("partition").is_file())
            })
            .count() as u32
            + 1;
        let dev = format!("{major}:{}", minor.parse::<u32>().expect("minor") + index);
        let part = real.join(name);
        write(&part.join("partition"), &format!("{index}\n"));
        write(&part.join("size"), &format!("{sectors}\n"));
        write(&part.join("dev"), &format!("{dev}\n"));
        dev
    }

    /// What the udev database knows of the block device `dev` (`8:1`).
    pub fn filesystem(&self, dev: &str, fs_type: &str, label: Option<&str>, uuid: Option<&str>) {
        let mut text = format!("S:disk/by-path/fake\nE:ID_BUS=usb\nE:ID_FS_TYPE={fs_type}\n");
        if let Some(label) = label {
            text.push_str(&format!("E:ID_FS_LABEL={label}\n"));
        }
        if let Some(uuid) = uuid {
            text.push_str(&format!("E:ID_FS_UUID={uuid}\n"));
        }
        write(&self.dir.path().join("udev").join(format!("b{dev}")), &text);
    }

    /// Take the card out: the disk stays, its size drops to 0 and its partitions go.
    pub fn eject_medium(&self, disk: &str) {
        let real = fs::canonicalize(self.dir.path().join("sys/block").join(disk))
            .expect("the disk exists");
        write(&real.join("size"), "0\n");
        for entry in real.read_dir().expect("read disk").flatten() {
            if entry.path().join("partition").is_file() {
                fs::remove_dir_all(entry.path()).expect("remove partition");
            }
        }
    }

    /// Unplug the reader: the disk is gone.
    pub fn unplug(&self, disk: &str) {
        fs::remove_file(self.dir.path().join("sys/block").join(disk)).expect("remove link");
    }
}

/// `target` relative to `from` (both under one root, `from` a directory).
fn pathdiff(target: &Path, from: &Path) -> PathBuf {
    let target: Vec<_> = target.components().collect();
    let from: Vec<_> = from.components().collect();
    let common = target.iter().zip(&from).take_while(|(a, b)| a == b).count();
    let mut relative = PathBuf::new();
    for _ in common..from.len() {
        relative.push("..");
    }
    for component in &target[common..] {
        relative.push(component);
    }
    relative
}
