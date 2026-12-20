//! Which block devices the machine itself stands on, and which are mounted, found from device
//! numbers and never from names.
//!
//! A mount's source is whatever its mounter wrote (`/dev/root`, `/dev/mapper/x`,
//! `/dev/disk/by-uuid/...`, `overlay`), so it tells nothing about the disk. What the kernel keeps
//! exact is the `major:minor` of the mounted device (field 3 of `/proc/self/mountinfo`). That number
//! is looked up under `<sys>/dev/block/` and followed down through `slaves/` (device-mapper, md,
//! LVM) to the physical partitions, and from a partition to its disk.
//!
//! Anything that cannot be traced fails closed: [`SystemDisks::read`] is an error, and no USB disk
//! is offered while it is.

use crate::mounts::{parse_mountinfo, unescape, DevNum, MountEntry};
use crate::sysfs::{read_trimmed, Roots};
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Where the system keeps what it runs on: a disk any part of which is mounted at one of these, or
/// is swap, is the machine's own and never media. Anything else that is mounted is found by
/// [`MountTable::mount_of`] and refused where it matters (mount, power off), not hidden.
pub(crate) const SYSTEM_MOUNTS: [&str; 3] = ["/", "/boot", "/music"];

fn cannot_tell(what: impl std::fmt::Display, source: &Path) -> io::Error {
    io::Error::other(format!(
        "cannot tell which disk {what} is on (source {})",
        source.display()
    ))
}

/// The device at `dir` (a directory of the device tree) and everything it stands on: the disk of a
/// partition, and the `slaves` of a stacked device, all the way down.
fn stand_on(dir: &Path, out: &mut BTreeSet<DevNum>) -> io::Result<()> {
    let dir = fs::canonicalize(dir)?;
    let dev: DevNum = fs::read_to_string(dir.join("dev"))?
        .trim()
        .parse()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{e}")))?;
    if !out.insert(dev) {
        return Ok(());
    }
    if dir.join("partition").is_file() {
        if let Some(disk) = dir.parent() {
            stand_on(disk, out)?;
        }
    }
    match fs::read_dir(dir.join("slaves")) {
        Ok(slaves) => {
            for slave in slaves {
                stand_on(&slave?.path(), out)?;
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// The block devices `dir` stands on, `None` when there is no such device in sysfs. Only a missing
/// `dir` itself is that: a device the walk below it cannot read or find is an error, so a chain
/// that cannot be followed is never taken for a shorter one.
fn stands_on_at(dir: &Path) -> io::Result<Option<BTreeSet<DevNum>>> {
    let dir = match fs::canonicalize(dir) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut found = BTreeSet::new();
    stand_on(&dir, &mut found)?;
    Ok(Some(found))
}

/// The directory in `<sys>/class/block` of `/dev/<name>`: a kernel name, nothing with a separator.
fn class_block(sys: &Path, source: &Path) -> Option<PathBuf> {
    let name = source.strip_prefix("/dev").ok()?;
    let single = name.components().count() == 1 && name.file_name().is_some();
    single.then(|| sys.join("class/block").join(name))
}

/// The devices a mount stands on: by its device number, or when that is the anonymous major 0
/// (btrfs, overlay) by a `/dev/<kernel name>` source that is in sysfs. `None` is unresolved.
fn resolve(sys: &Path, entry: &MountEntry) -> io::Result<Option<BTreeSet<DevNum>>> {
    let dir = if entry.dev.major != 0 {
        Some(sys.join("dev/block").join(entry.dev.to_string()))
    } else {
        class_block(sys, &entry.source)
    };
    dir.map_or(Ok(None), |dir| stands_on_at(&dir))
}

struct Mounted {
    entry: MountEntry,
    /// `None`: not traced to block devices (a pseudo filesystem, a network share).
    stands_on: Option<BTreeSet<DevNum>>,
}

/// The mount table (`mountinfo`), each mount with the block devices it stands on.
pub struct MountTable {
    mounts: Vec<Mounted>,
    sys: PathBuf,
    swaps: PathBuf,
}

impl MountTable {
    /// Read the table. An unreadable one is an error, never an empty table.
    pub fn read(roots: &Roots) -> io::Result<Self> {
        let text = fs::read_to_string(&roots.mounts)?;
        let mounts = parse_mountinfo(&text)
            .into_iter()
            .map(|entry| {
                Ok(Mounted {
                    stands_on: resolve(&roots.sys, &entry)?,
                    entry,
                })
            })
            .collect::<io::Result<_>>()?;
        Ok(Self {
            mounts,
            sys: roots.sys.clone(),
            swaps: roots.swaps.clone(),
        })
    }

    /// Every mount that stands on the block device `dev`, in table order: mounted directly, or
    /// through a device stacked on it.
    pub fn mounts_of(&self, dev: DevNum) -> impl Iterator<Item = &MountEntry> {
        self.mounts
            .iter()
            .filter(move |m| m.stands_on.as_ref().is_some_and(|s| s.contains(&dev)))
            .map(|m| &m.entry)
    }

    /// The mount to report for `dev`: one outside `mount_root` (somebody else's) if there is one,
    /// so the mount this service made itself cannot hide it, else the first.
    pub fn mount_of(&self, dev: DevNum, mount_root: &Path) -> Option<&MountEntry> {
        self.mounts_of(dev)
            .find(|entry| !entry.target.starts_with(mount_root))
            .or_else(|| self.mounts_of(dev).next())
    }

    /// The block devices swap on `source` stands on: a device by its kernel name in sysfs, a file
    /// by the mount it lies on. An error when that cannot be traced.
    fn swap_devices(&self, source: &Path) -> io::Result<BTreeSet<DevNum>> {
        let found = if source.starts_with("/dev") {
            match class_block(&self.sys, source) {
                Some(dir) => stands_on_at(&dir)?,
                None => None,
            }
        } else {
            self.mount_holding(source).and_then(|m| m.stands_on.clone())
        };
        found.ok_or_else(|| cannot_tell("swap", source))
    }

    /// The mount a file is on: the one whose target is the longest path prefix of it, the top one
    /// when several share the target.
    fn mount_holding(&self, file: &Path) -> Option<&Mounted> {
        self.mounts
            .iter()
            .filter(|m| file.starts_with(&m.entry.target))
            .max_by_key(|m| m.entry.target.components().count())
    }
}

/// The block devices (disks and partitions) the machine runs on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SystemDisks(BTreeSet<DevNum>);

impl SystemDisks {
    /// Read the mount table, the swap table and sysfs. An error when any of them cannot be read, or
    /// when `/` or another system mount or swap cannot be traced to a block device: then no disk can
    /// be told from the system's, and none is offered.
    pub fn read(roots: &Roots) -> io::Result<Self> {
        Self::from_table(&MountTable::read(roots)?)
    }

    pub(crate) fn from_table(table: &MountTable) -> io::Result<Self> {
        let mut devices = BTreeSet::new();
        for target in SYSTEM_MOUNTS {
            let mut at_target = table
                .mounts
                .iter()
                .filter(|m| m.entry.target == Path::new(target))
                .peekable();
            if at_target.peek().is_none() {
                if target == "/" {
                    return Err(io::Error::other(
                        "cannot tell which disk / is on (no mount of / found)",
                    ));
                }
                continue;
            }
            // Mounts stack: all of them are the system's, and the top one (the last) must be
            // traced. One it covers that cannot be (the initramfs's `rootfs`) has no disk to add.
            let mut top = None;
            for mount in at_target {
                devices.extend(mount.stands_on.iter().flatten());
                top = Some(mount);
            }
            if let Some(top) = top.filter(|m| m.stands_on.is_none()) {
                return Err(cannot_tell(target, &top.entry.source));
            }
        }
        for source in swap_sources(&table.swaps)? {
            devices.extend(table.swap_devices(&source)?);
        }
        Ok(Self(devices))
    }

    pub fn holds(&self, dev: DevNum) -> bool {
        self.0.contains(&dev)
    }
}

/// The devices or files swapped on, from `/proc/swaps`. No file is no swap; any other trouble
/// reading it is an error.
fn swap_sources(swaps: &Path) -> io::Result<Vec<PathBuf>> {
    let text = match fs::read_to_string(swaps) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    Ok(text
        .lines()
        .filter(|line| !line.starts_with("Filename"))
        .filter_map(|line| line.split_whitespace().next())
        .map(|source| PathBuf::from(unescape(source)))
        .collect())
}

/// The disk directory of `dir` has a `dev` that is one of `devs`, or one of its partitions has.
pub(crate) fn disk_in(devs: &SystemDisks, dir: &Path) -> bool {
    let holds = |dir: &Path| {
        read_trimmed(&dir.join("dev"))
            .and_then(|text| text.parse().ok())
            .is_some_and(|dev| devs.holds(dev))
    };
    holds(dir)
        || fs::read_dir(dir).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|e| e.path().join("partition").is_file() && holds(&e.path()))
        })
}
