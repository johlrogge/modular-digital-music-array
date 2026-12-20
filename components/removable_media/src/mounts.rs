//! What is mounted, where a device's mount point is, and which devices may be mounted at all.

use crate::{
    mount_type_for, FsRefusal, KernelName, MountIntent, MountMode, MountType, RemovableDevice,
};
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use thiserror::Error;

/// A device number as the kernel writes it: `major:minor`, `8:1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DevNum {
    pub major: u32,
    pub minor: u32,
}

impl DevNum {
    pub fn new(major: u32, minor: u32) -> Self {
        Self { major, minor }
    }
}

impl fmt::Display for DevNum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.major, self.minor)
    }
}

/// Why a string is not a device number.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0:?} is not a device number (major:minor)")]
pub struct DevNumError(String);

impl FromStr for DevNum {
    type Err = DevNumError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bad = || DevNumError(text.to_string());
        let (major, minor) = text.trim().split_once(':').ok_or_else(bad)?;
        Ok(Self {
            major: major.parse().map_err(|_| bad())?,
            minor: minor.parse().map_err(|_| bad())?,
        })
    }
}

/// One line of `/proc/self/mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    /// The device number of the mounted filesystem: exact where `source` is only what the mounter
    /// wrote. Major 0 is an anonymous device (btrfs, overlay, tmpfs).
    pub dev: DevNum,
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

/// The kernel writes a space, tab, newline or backslash in a path as a three-digit octal escape
/// (`\040`).
pub(crate) fn unescape(field: &str) -> String {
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

/// The entries of a `/proc/self/mountinfo` text, in table order:
/// `36 35 98:0 /root /mnt rw,noatime master:1 - ext3 /dev/root rw,errors=continue`. The options
/// are those of the mount and of the superblock together. A line that does not parse is skipped.
pub fn parse_mountinfo(text: &str) -> Vec<MountEntry> {
    text.lines()
        .filter_map(|line| {
            let (head, tail) = line.split_once(" - ")?;
            let mut head = head.split_whitespace().skip(2);
            let dev = head.next()?.parse().ok()?;
            let _root = head.next()?;
            let target = PathBuf::from(unescape(head.next()?));
            let mount_options = head.next()?;
            let mut tail = tail.split_whitespace();
            let fs_type = tail.next()?.to_string();
            let source = PathBuf::from(unescape(tail.next()?));
            let super_options = tail.next().unwrap_or_default();
            Some(MountEntry {
                dev,
                source,
                target,
                fs_type,
                options: mount_options
                    .split(',')
                    .chain(super_options.split(','))
                    .filter(|option| !option.is_empty())
                    .map(str::to_string)
                    .collect(),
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
    /// The name is no USB media: not there, not on a USB bus, or the system's own disk.
    #[error("{0} is not a USB media device")]
    NotUsbMedia(KernelName),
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
/// there, not USB or the system's own is refused whatever it looks like. `mount_root` is where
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
        .ok_or_else(|| MountRefusal::NotUsbMedia(name.clone()))?;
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
    fn mountinfo_lines_are_read_with_device_numbers_escapes_and_modes() {
        let text = "41 29 8:1 / /run/mdma/usb/sda1 ro,nosuid,nodev,noexec shared:1 - exfat /dev/sda1 rw,fmask=0022\n\
                    42 29 8:17 / /run/mdma/usb/my\\040card rw,relatime - vfat /dev/disk/by-uuid/ABCD-1234 rw\n\
                    short line\n\
                    29 1 254:1 / / rw - ext4 /dev/root rw,errors=remount-ro\n\
                    30 29 0:45 / /data rw,relatime - overlay overlay rw,lowerdir=/a\n";
        let entries = parse_mountinfo(text);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].dev, DevNum::new(8, 1));
        assert_eq!(entries[0].source, Path::new("/dev/sda1"));
        assert_eq!(entries[0].fs_type, "exfat");
        assert_eq!(entries[0].mode(), MountMode::ReadOnly);
        assert!(entries[0].options.iter().any(|o| o == "noexec"));
        assert_eq!(entries[1].target, Path::new("/run/mdma/usb/my card"));
        assert_eq!(entries[1].source, Path::new("/dev/disk/by-uuid/ABCD-1234"));
        assert_eq!(entries[1].mode(), MountMode::ReadWrite);
        assert_eq!(entries[2].source, Path::new("/dev/root"));
        assert_eq!(entries[2].dev, DevNum::new(254, 1));
        assert_eq!(entries[3].dev.major, 0);
    }

    #[test]
    fn a_device_number_is_major_colon_minor() {
        assert_eq!("8:17".parse::<DevNum>().unwrap().to_string(), "8:17");
        assert!("8".parse::<DevNum>().is_err());
        assert!("a:1".parse::<DevNum>().is_err());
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
        // Not USB, or not there at all: all the same to the caller.
        for not_a_device in ["sdg", "nvme0n1", "sdz", "sda1"] {
            assert_eq!(
                refusal(not_a_device),
                MountRefusal::NotUsbMedia(name(not_a_device))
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
