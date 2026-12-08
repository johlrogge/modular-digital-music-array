//! What is mounted, where a device's mount point is, and which devices may be mounted at all.

use crate::{
    mount_type_for, FsRefusal, KernelName, MountIntent, MountMode, MountType, RemovableDevice,
};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// One line of `/proc/mounts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    pub source: PathBuf,
    pub target: PathBuf,
    pub fs_type: String,
    pub options: Vec<String>,
}

impl MountEntry {
    /// Read-only when the options say `ro`, read-write otherwise.
    pub fn mode(&self) -> MountMode {
        if self.options.iter().any(|option| option == "ro") {
            MountMode::ReadOnly
        } else {
            MountMode::ReadWrite
        }
    }
}

/// `/proc/mounts` writes a space, tab, newline or backslash in a path as a three-digit octal
/// escape (`\040`).
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let octal = (bytes[i] == b'\\')
            .then(|| bytes.get(i + 1..i + 4))
            .flatten()
            .filter(|digits| digits.iter().all(|d| (b'0'..=b'7').contains(d)))
            .and_then(|digits| u32::from_str_radix(std::str::from_utf8(digits).ok()?, 8).ok())
            .and_then(|value| u8::try_from(value).ok());
        match octal {
            Some(byte) => {
                out.push(byte);
                i += 4;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The entries of a `/proc/mounts` text. A line with fewer than four fields is skipped.
pub fn parse_mounts(text: &str) -> Vec<MountEntry> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some(MountEntry {
                source: PathBuf::from(unescape(fields.next()?)),
                target: PathBuf::from(unescape(fields.next()?)),
                fs_type: fields.next()?.to_string(),
                options: fields.next()?.split(',').map(str::to_string).collect(),
            })
        })
        .collect()
}

/// The one mount point of device `name` under `root`: `/run/mdma/usb/sda1`. It is keyed by kernel
/// name, not by UUID, because two DR-40X cards attached at once share one (ADR-039 §3.2).
pub fn mount_point(root: &Path, name: &KernelName) -> PathBuf {
    root.join(name.as_str())
}

fn filesystem_message(device: &KernelName, intent: MountIntent, refusal: &FsRefusal) -> String {
    match intent {
        MountIntent::Standard => format!(
            "{device} has {}; only vfat and exfat are mounted",
            refusal.filesystem_name()
        ),
        MountIntent::Import => format!("{device}: {refusal}"),
    }
}

/// Why a device may not be mounted.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MountRefusal {
    /// The name is no removable USB device: not there, not removable, or not on a USB bus.
    #[error("{0} is not a removable USB device")]
    NotRemovableUsb(KernelName),
    #[error("{0} has no medium")]
    NoMedium(KernelName),
    /// The filesystem is none the intent mounts. Read for a plain mount as "has ext4; only vfat
    /// and exfat are mounted"; for an import the refusal says what to do about it.
    #[error("{}", filesystem_message(.device, *.intent, .refusal))]
    Filesystem {
        device: KernelName,
        intent: MountIntent,
        refusal: FsRefusal,
    },
    /// The kernel gave no `diskseq`, so the medium cannot be pinned and a swap could not be
    /// seen: fail closed.
    #[error("{0} reports no diskseq, so its medium cannot be pinned")]
    NoDiskseq(KernelName),
    /// Another block device (device-mapper, md, loop) is stacked on it.
    #[error("{0} has other block devices stacked on it")]
    HasHolders(KernelName),
    /// Another part of the same disk is mounted somewhere that is not the mount root, so the
    /// disk is in use by something else.
    #[error("{device} is on a disk whose {other} is mounted at {at}")]
    DiskInUse {
        device: KernelName,
        other: KernelName,
        at: String,
    },
}

/// The device named `name` among `devices` (what a fresh scan found) and the type to mount it
/// as, or why not. The only gate for a mount: the caller passes a scan, so a name that is not
/// there, not removable or not USB is refused whatever it looks like. `mount_root` is where
/// this service mounts: a part of the same disk mounted anywhere else is somebody else's.
/// `intent` decides which filesystems are acceptable (ADR-048): an import also reads NTFS and
/// HFS+.
pub fn validate_mountable<'a>(
    devices: &'a [RemovableDevice],
    name: &KernelName,
    mount_root: &Path,
    intent: MountIntent,
) -> Result<(&'a RemovableDevice, MountType), MountRefusal> {
    let device = devices
        .iter()
        .find(|device| &device.device == name)
        .ok_or_else(|| MountRefusal::NotRemovableUsb(name.clone()))?;
    if !device.medium_present {
        return Err(MountRefusal::NoMedium(name.clone()));
    }
    if device.diskseq.is_none() {
        return Err(MountRefusal::NoDiskseq(name.clone()));
    }
    if device.has_holders {
        return Err(MountRefusal::HasHolders(name.clone()));
    }
    let elsewhere = devices.iter().find(|other| {
        other.disk == device.disk
            && other.device != device.device
            && other
                .mounted
                .as_ref()
                .is_some_and(|state| !state.path.starts_with(mount_root))
    });
    if let Some(other) = elsewhere {
        return Err(MountRefusal::DiskInUse {
            device: name.clone(),
            other: other.device.clone(),
            at: other
                .mounted
                .as_ref()
                .map_or_else(String::new, |state| state.path.display().to_string()),
        });
    }
    let fs_type =
        mount_type_for(device.fs.as_ref(), intent).map_err(|refusal| MountRefusal::Filesystem {
            device: name.clone(),
            intent,
            refusal,
        })?;
    Ok((device, fs_type))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_sysfs::FakeSysfs;
    use crate::sysfs::scan;
    use pretty_assertions::assert_eq;

    fn name(text: &str) -> KernelName {
        KernelName::new(text).unwrap()
    }

    #[test]
    fn proc_mounts_lines_are_read_with_escapes_and_modes() {
        let text = "/dev/sda1 /run/mdma/usb/sda1 exfat ro,nosuid,nodev,noexec,fmask=0022 0 0\n\
                    /dev/sdb1 /run/mdma/usb/my\\040card vfat rw,relatime 0 0\n\
                    short line\n\
                    proc /proc proc rw 0 0\n";
        let entries = parse_mounts(text);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].source, Path::new("/dev/sda1"));
        assert_eq!(entries[0].fs_type, "exfat");
        assert_eq!(entries[0].mode(), MountMode::ReadOnly);
        assert_eq!(entries[1].target, Path::new("/run/mdma/usb/my card"));
        assert_eq!(entries[1].mode(), MountMode::ReadWrite);
    }

    #[test]
    fn a_mount_point_is_the_kernel_name_under_the_root() {
        assert_eq!(
            mount_point(Path::new("/run/mdma/usb"), &name("sda1")),
            Path::new("/run/mdma/usb/sda1")
        );
    }

    /// A fake machine with every kind of disk the gate must tell apart.
    fn machine() -> Vec<RemovableDevice> {
        let sys = FakeSysfs::new();
        let dev = sys.usb_disk("sda", "058f:6335", Some("S"), true, 1000);
        sys.filesystem(&dev, "exfat", Some("DR-40X"), Some("0123-4567"));
        let dev = sys.usb_disk("sdb", "0781:5567", None, true, 1000);
        sys.filesystem(&dev, "vfat", Some("USB"), None);
        let dev = sys.usb_disk("sdc", "0781:5567", None, true, 1000);
        sys.filesystem(&dev, "ext4", None, None);
        sys.usb_disk("sdd", "0781:5567", None, true, 1000);
        sys.usb_disk("sde", "0781:5567", None, true, 0);
        let dev = sys.usb_disk("sdf", "0781:5567", None, false, 1000);
        sys.filesystem(&dev, "exfat", None, None);
        let dev = sys.non_usb_disk("sdg", true, 1000);
        sys.filesystem(&dev, "exfat", None, None);
        let dev = sys.non_usb_disk("nvme0n1", false, 1000);
        sys.filesystem(&dev, "vfat", None, None);
        scan(&sys.roots()).unwrap()
    }

    const ROOT: &str = "/run/mdma-usb";

    fn validate<'a>(
        devices: &'a [RemovableDevice],
        device: &str,
    ) -> Result<(&'a RemovableDevice, MountType), MountRefusal> {
        validate_mountable(
            devices,
            &name(device),
            Path::new(ROOT),
            MountIntent::Standard,
        )
    }

    fn validate_import<'a>(
        devices: &'a [RemovableDevice],
        device: &str,
    ) -> Result<(&'a RemovableDevice, MountType), MountRefusal> {
        validate_mountable(devices, &name(device), Path::new(ROOT), MountIntent::Import)
    }

    /// An NTFS drive and an APFS drive. The filesystem matrix is tested in `import_fs`.
    fn drives() -> Vec<RemovableDevice> {
        let sys = FakeSysfs::new();
        for (disk, fs) in [("sda", "ntfs"), ("sdc", "apfs")] {
            let dev = sys.usb_disk(disk, "0781:5567", None, true, 1000);
            sys.filesystem(&dev, fs, None, None);
        }
        scan(&sys.roots()).unwrap()
    }

    #[test]
    fn an_import_mounts_ntfs_and_a_standard_mount_refuses_it_in_the_old_words() {
        let devices = drives();
        assert_eq!(
            validate_import(&devices, "sda").unwrap().1,
            MountType::Ntfs3
        );
        assert_eq!(
            validate(&devices, "sda").unwrap_err().to_string(),
            "sda has ntfs; only vfat and exfat are mounted"
        );
    }

    #[test]
    fn an_import_refusal_says_what_to_do() {
        let refusal = validate_import(&drives(), "sdc").unwrap_err();
        assert_eq!(
            refusal,
            MountRefusal::Filesystem {
                device: name("sdc"),
                intent: MountIntent::Import,
                refusal: FsRefusal::Apfs
            }
        );
        assert_eq!(
            refusal.to_string(),
            "sdc: APFS drives can't be read on the node; copy the music over the network drive, \
             or reformat as exFAT"
        );
    }

    #[test]
    fn exfat_and_vfat_on_a_removable_usb_disk_may_be_mounted() {
        let devices = machine();
        assert_eq!(validate(&devices, "sda").unwrap().1, MountType::Exfat);
        assert_eq!(validate(&devices, "sdb").unwrap().1, MountType::Vfat);
    }

    /// Two partitions on one disk, and a holder on a third device.
    fn two_partitions() -> (FakeSysfs, Vec<RemovableDevice>) {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", None, true, 1000);
        for (partition, number) in [("sda1", 1), ("sda2", 2)] {
            let dev = sys.partition("sda", partition, 400);
            sys.filesystem(&dev, "exfat", Some(format!("P{number}").as_str()), None);
        }
        let devices = scan(&sys.roots()).unwrap();
        (sys, devices)
    }

    fn mounted_at(devices: &mut [RemovableDevice], device: &str, path: &str) {
        let device = devices
            .iter_mut()
            .find(|d| d.device.as_str() == device)
            .unwrap();
        device.mounted = Some(crate::MountState {
            path: PathBuf::from(path),
            mode: MountMode::ReadOnly,
        });
    }

    #[test]
    fn a_device_the_kernel_gave_no_diskseq_is_refused() {
        let (sys, _) = two_partitions();
        sys.remove_diskseq("sda");
        let devices = scan(&sys.roots()).unwrap();
        assert_eq!(
            validate(&devices, "sda1").unwrap_err(),
            MountRefusal::NoDiskseq(name("sda1"))
        );
    }

    #[test]
    fn a_device_with_something_stacked_on_it_is_refused() {
        let (sys, _) = two_partitions();
        sys.add_holder("sda1");
        let devices = scan(&sys.roots()).unwrap();
        assert_eq!(
            validate(&devices, "sda1").unwrap_err(),
            MountRefusal::HasHolders(name("sda1"))
        );
        assert!(validate(&devices, "sda2").is_ok());
    }

    #[test]
    fn a_disk_with_a_part_mounted_outside_the_mount_root_is_refused() {
        let (_sys, mut devices) = two_partitions();
        mounted_at(&mut devices, "sda2", "/media/sda2");
        let refusal = validate(&devices, "sda1").unwrap_err();
        assert_eq!(
            refusal.to_string(),
            "sda1 is on a disk whose sda2 is mounted at /media/sda2"
        );
        // Its own sibling under the root is ours: fine.
        mounted_at(&mut devices, "sda2", "/run/mdma-usb/sda2");
        assert!(validate(&devices, "sda1").is_ok());
        // Mounted itself elsewhere is for the caller to say (it names where).
        mounted_at(&mut devices, "sda1", "/media/sda1");
        mounted_at(&mut devices, "sda2", "/run/mdma-usb/sda2");
        assert!(validate(&devices, "sda1").is_ok());
    }

    #[test]
    fn everything_else_is_refused_with_the_reason() {
        let devices = machine();
        let refusal = |device: &str| validate(&devices, device).unwrap_err();
        // Not removable, not USB, or not there at all: all the same to the caller.
        for not_a_device in ["sdf", "sdg", "nvme0n1", "sdz", "sda1"] {
            assert_eq!(
                refusal(not_a_device),
                MountRefusal::NotRemovableUsb(name(not_a_device))
            );
        }
        assert_eq!(refusal("sde"), MountRefusal::NoMedium(name("sde")));
        assert_eq!(
            refusal("sdc"),
            MountRefusal::Filesystem {
                device: name("sdc"),
                intent: MountIntent::Standard,
                refusal: FsRefusal::Unsupported("ext4".to_string())
            }
        );
        assert_eq!(
            refusal("sdd").to_string(),
            "sdd has no known filesystem; only vfat and exfat are mounted"
        );
    }
}
