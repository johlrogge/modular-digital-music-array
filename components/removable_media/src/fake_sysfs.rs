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
        let sys = Self {
            dir,
            next_minor: Cell::new(0),
            next_usb_bus: Cell::new(1),
            next_diskseq: Cell::new(100),
            next_lun: Cell::new(1),
        };
        sys.system_disk();
        sys
    }

    /// The machine's own disk, as every real machine has one: `vda`, not behind USB, with `vda1`
    /// mounted at `/` (device 254:1, as `/dev/root`).
    fn system_disk(&self) {
        let real = self.dir.path().join("sys/devices/platform/vda");
        write(&real.join("removable"), "0\n");
        write(&real.join("size"), "100000\n");
        write(&real.join("dev"), "254:0\n");
        let part = real.join("vda1");
        write(&part.join("partition"), "1\n");
        write(&part.join("size"), "99000\n");
        write(&part.join("dev"), "254:1\n");
        self.link_block("vda", &real);
        self.link_dev("254:0", "vda", &real);
        self.link_dev("254:1", "vda1", &part);
        self.mount_dev("254:1", "/dev/root", "/", "rw,relatime");
    }

    /// Make `real`, the block device `name` of device number `dev`, findable the way the kernel
    /// lets it be found: `dev/block/<major>:<minor>` and `class/block/<name>`.
    fn link_dev(&self, dev: &str, name: &str, real: &Path) {
        for link in [
            self.dir.path().join("sys/dev/block").join(dev),
            self.dir.path().join("sys/class/block").join(name),
        ] {
            fs::create_dir_all(link.parent().expect("a parent")).expect("link dir");
            let _ = fs::remove_file(&link);
            symlink(real, link).expect("symlink");
        }
    }

    /// The device number `device` (a disk or a partition) has.
    pub fn dev_of(&self, device: &str) -> String {
        fs::read_to_string(self.block_dir(device).join("dev"))
            .expect("dev")
            .trim()
            .to_string()
    }

    /// A line of the mount table: the filesystem of device number `dev`, whose mounter wrote
    /// `source`, mounted at `target`.
    pub fn mount_dev(&self, dev: &str, source: &str, target: &str, options: &str) {
        let path = self.dir.path().join("proc/mountinfo");
        let mut text = fs::read_to_string(&path).unwrap_or_default();
        let id = text.lines().count() + 20;
        text.push_str(&format!(
            "{id} 1 {dev} / {target} {options} - ext4 {source} rw\n"
        ));
        write(&path, &text);
    }

    /// The machine mounts `/dev/<device>` at `target`.
    pub fn system_mount(&self, device: &str, target: &str) {
        self.mount_at(device, &format!("/dev/{device}"), target);
    }

    /// `device` is mounted at `target` by a mounter that wrote `source` for it (`/dev/root`,
    /// `/dev/disk/by-uuid/...`): only its device number says which it is.
    pub fn mount_at(&self, device: &str, source: &str, target: &str) {
        self.mount_dev(&self.dev_of(device), source, target, "ro,nosuid");
    }

    /// Take the mounts at `target` out of the table.
    pub fn unmount(&self, target: &str) {
        let path = self.dir.path().join("proc/mountinfo");
        let text = fs::read_to_string(&path).unwrap_or_default();
        let kept: String = text
            .lines()
            .filter(|line| line.split_whitespace().nth(4) != Some(target))
            .map(|line| format!("{line}\n"))
            .collect();
        write(&path, &kept);
    }

    /// A device-mapper device `name` (device number `dev`) stacked on `under`, a disk or partition:
    /// it lists it in its `slaves`.
    pub fn stack_on(&self, name: &str, dev: &str, under: &str) {
        let real = self.dir.path().join("sys/devices/virtual/block").join(name);
        write(&real.join("dev"), &format!("{dev}\n"));
        fs::create_dir_all(real.join("slaves")).expect("slaves");
        symlink(self.block_dir(under), real.join("slaves").join(under)).expect("slave link");
        self.link_block(name, &real);
        self.link_dev(dev, name, &real);
    }

    /// Swapping on `/dev/<device>`, or on any `source`, one more line of `/proc/swaps`.
    pub fn swap_on(&self, device: &str) {
        self.swap_source(&format!("/dev/{device}"));
    }

    pub fn swap_source(&self, source: &str) {
        let path = self.dir.path().join("proc/swaps");
        let mut text = fs::read_to_string(&path)
            .unwrap_or_else(|_| "Filename Type Size Used Priority\n".to_string());
        text.push_str(&format!("{source} partition 1024 0 -2\n"));
        write(&path, &text);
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
            mounts: self.dir.path().join("proc/mountinfo"),
            swaps: self.dir.path().join("proc/swaps"),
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
        self.link_dev(&dev, name, real);
        let seq = self.next_diskseq.get();
        self.next_diskseq.set(seq + 1);
        write(&real.join("diskseq"), &format!("{seq}\n"));
        // As in the kernel's tree: `block/<name>/device` is the SCSI device (two levels up, past
        // `block`), and it has the write-only `delete` file.
        let scsi = real.parent().and_then(Path::parent).expect("a SCSI device");
        write(&scsi.join("delete"), "");
        // The disk driver's switch that makes a detach stop the drive.
        let hctl = scsi.file_name().expect("a SCSI address").to_string_lossy();
        write(
            &scsi
                .join("scsi_disk")
                .join(hctl.as_ref())
                .join("manage_system_start_stop"),
            "",
        );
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
        self.link_dev(&dev, name, &part);
        dev
    }

    /// The file written to make a detach of `disk` stop the drive.
    pub fn stop_file(&self, disk: &str) -> PathBuf {
        let scsi = self.block_dir(disk).join("device");
        let hctl = fs::canonicalize(&scsi)
            .expect("the SCSI device")
            .file_name()
            .expect("a SCSI address")
            .to_string_lossy()
            .to_string();
        scsi.join("scsi_disk")
            .join(hctl)
            .join("manage_system_start_stop")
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
