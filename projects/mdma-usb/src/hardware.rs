//! What mdma-usb asks of the machine: the cheap sysfs snapshot it polls, and the admin service for
//! everything privileged (listing, mounting, unmounting). A trait, so the poll loop and the
//! identification are tested against a fake that mounts a tempdir.

use admin_ipc_protocol::{AdminRequest, AdminResponse};
use removable_media::{snapshot, DiskSeq, KernelName, MountMode, RemovableDevice, Roots, Snapshot};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use thiserror::Error;
use usb_protocol::{DeviceId, PowerOutcome};

/// Why the machine could not be asked or did not answer. The text is what to show.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct HardwareError(pub String);

impl HardwareError {
    /// The admin service said the device is busy (it answers in words: `EBUSY` is "Device or
    /// resource busy (os error 16)"). Something still uses what was to be unmounted.
    pub fn is_busy(&self) -> bool {
        let text = self.0.to_lowercase();
        text.contains("busy") || text.contains("os error 16")
    }
}

pub trait Hardware: Send + Sync {
    /// The removable USB disks that have a medium, from sysfs. No privilege.
    fn snapshot(&self) -> Result<Snapshot, HardwareError>;
    /// Every removable USB device with its filesystem facts (`ListRemovable`).
    fn list_removable(&self) -> Result<Vec<RemovableDevice>, HardwareError>;
    /// Mount `device` read-only and say where (`Mount`).
    fn mount_read_only(&self, device: &KernelName) -> Result<PathBuf, HardwareError>;
    /// Mount `device` read-only for an explicit import of its music and say where
    /// (`MountForImport`): the only mount that reaches NTFS and HFS+ (ADR-048 §9).
    fn mount_for_import(&self, device: &KernelName) -> Result<PathBuf, HardwareError>;
    /// Unmount `device` (`Unmount`).
    fn unmount(&self, device: &KernelName) -> Result<(), HardwareError>;
    /// Power the disk `disk` off once everything on it is unmounted, so it is detached and can be
    /// pulled (`PowerOff`). `diskseq` is the medium that was ejected. `Done` means the disk is
    /// gone from the system afterwards; `Skipped` that the admin service left it on the bus for a
    /// reason that is no fault (a card reader, another slot in use).
    fn power_off(&self, disk: &KernelName, diskseq: DiskSeq)
        -> Result<PowerOutcome, HardwareError>;
    /// Write the registration marker carrying `id` to the medium in `device` (`WriteMarker`), if
    /// it is the medium `diskseq` names: the admin service refuses another, mounts it read-write
    /// for that one file and gives it back.
    fn write_marker(
        &self,
        device: &KernelName,
        id: DeviceId,
        diskseq: DiskSeq,
    ) -> Result<Written, HardwareError>;
}

/// How a written marker was left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {
    /// On the medium, which was unmounted again.
    Clean,
    /// On the medium, which could not be unmounted.
    LeftMounted { cause: String },
}

/// The machine's own: sysfs, and the admin service over its socket.
pub struct RealHardware {
    roots: Roots,
    admin: nng_transport::SharedSocket,
}

/// How long to wait for the admin service: a mount can take a moment on a slow card.
const ADMIN_TIMEOUT: Duration = Duration::from_secs(30);

impl RealHardware {
    pub fn connect(admin_socket: &str) -> Result<Self, HardwareError> {
        let admin = nng_transport::SharedSocket::connect_with_timeout(admin_socket, ADMIN_TIMEOUT)
            .map_err(|e| HardwareError(format!("cannot reach the admin service: {e}")))?;
        Ok(Self {
            roots: Roots::system(),
            admin,
        })
    }

    fn ask(&self, request: &AdminRequest) -> Result<AdminResponse, HardwareError> {
        match self
            .admin
            .request_response::<_, AdminResponse>(request)
            .map_err(|e| HardwareError(format!("admin request failed: {e}")))?
        {
            AdminResponse::Error { message } => Err(HardwareError(message)),
            response => Ok(response),
        }
    }
}

impl Hardware for RealHardware {
    fn snapshot(&self) -> Result<Snapshot, HardwareError> {
        snapshot(&self.roots).map_err(|e| HardwareError(format!("cannot read sysfs: {e}")))
    }

    fn list_removable(&self) -> Result<Vec<RemovableDevice>, HardwareError> {
        match self.ask(&AdminRequest::ListRemovable)? {
            AdminResponse::Removable { devices } => Ok(devices),
            other => Err(HardwareError(format!("unexpected admin answer: {other:?}"))),
        }
    }

    fn mount_read_only(&self, device: &KernelName) -> Result<PathBuf, HardwareError> {
        let request = AdminRequest::Mount {
            device: device.clone(),
            mode: MountMode::ReadOnly,
        };
        match self.ask(&request)? {
            AdminResponse::Mounted { path } => Ok(path),
            other => Err(HardwareError(format!("unexpected admin answer: {other:?}"))),
        }
    }

    fn mount_for_import(&self, device: &KernelName) -> Result<PathBuf, HardwareError> {
        let request = AdminRequest::MountForImport {
            device: device.clone(),
        };
        match self.ask(&request)? {
            AdminResponse::Mounted { path } => Ok(path),
            other => Err(HardwareError(format!("unexpected admin answer: {other:?}"))),
        }
    }

    fn unmount(&self, device: &KernelName) -> Result<(), HardwareError> {
        match self.ask(&AdminRequest::Unmount {
            device: device.clone(),
        })? {
            AdminResponse::Ok => Ok(()),
            other => Err(HardwareError(format!("unexpected admin answer: {other:?}"))),
        }
    }

    fn power_off(
        &self,
        disk: &KernelName,
        diskseq: DiskSeq,
    ) -> Result<PowerOutcome, HardwareError> {
        let request = AdminRequest::PowerOff {
            disk: disk.clone(),
            diskseq,
        };
        match self.ask(&request)? {
            AdminResponse::Ok => Ok(PowerOutcome::Done),
            AdminResponse::PowerOffSkipped { reason } => Ok(PowerOutcome::Skipped { reason }),
            other => Err(HardwareError(format!("unexpected admin answer: {other:?}"))),
        }
    }

    fn write_marker(
        &self,
        device: &KernelName,
        id: DeviceId,
        diskseq: DiskSeq,
    ) -> Result<Written, HardwareError> {
        let request = AdminRequest::WriteMarker {
            device: device.clone(),
            device_id: id,
            diskseq,
        };
        match self.ask(&request)? {
            AdminResponse::MarkerWritten {
                unmount_error: None,
            } => Ok(Written::Clean),
            AdminResponse::MarkerWritten {
                unmount_error: Some(cause),
            } => Ok(Written::LeftMounted { cause }),
            other => Err(HardwareError(format!("unexpected admin answer: {other:?}"))),
        }
    }
}

/// Why a medium could not be mounted for reading, or its marker not written (ADR-039 §3).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MountError {
    /// The device is mounted for another medium than the one asked for.
    #[error("{device} is busy with another medium")]
    BusyWithAnotherMedium { device: KernelName },
    /// The medium is being read: it is not mounted read-write under a reader.
    #[error("{device} is being read; try again when that is done")]
    Leased { device: KernelName },
    /// The medium was ejected: it is not mounted again (nothing reads it, nothing is imported from
    /// it) until it is taken out and put in again.
    #[error("{device} was ejected; take the medium out and put it in again to use it")]
    Ejected { device: KernelName },
    #[error(transparent)]
    Hardware(#[from] HardwareError),
}

/// What is known of a device that is mounted: where, which medium, and how many leases read it.
struct Held {
    path: PathBuf,
    diskseq: Option<DiskSeq>,
    holders: usize,
}

/// The hardware, with every mount made through a [`MountLease`].
///
/// Identification (the poll thread), a status request (the socket thread) and an import all read
/// a device. A device is mounted when its first lease is taken and unmounted when its last one is
/// dropped, so no reader can unmount a card another is reading, and an import can hold its card
/// for hours while the poll thread and status requests look at it too. The lock covers the admin
/// calls and the count, never a read.
pub struct Mounts<H> {
    hardware: H,
    held: Mutex<HashMap<KernelName, Held>>,
    /// The media that were ejected (device and medium) and are still in: not leased again.
    ejected: Mutex<std::collections::HashSet<(KernelName, Option<DiskSeq>)>>,
}

/// A read-only mount of one medium, shared with every other lease of it. The device is unmounted
/// when the last lease is dropped, if it is still the medium the lease was taken for.
pub struct MountLease<H: Hardware> {
    mounts: Arc<Mounts<H>>,
    device: KernelName,
    diskseq: Option<DiskSeq>,
    path: PathBuf,
}

impl<H: Hardware> MountLease<H> {
    /// Where the medium is mounted.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl<H: Hardware> Drop for MountLease<H> {
    fn drop(&mut self) {
        let mut held = self.mounts.held();
        let Some(entry) = held.get_mut(&self.device) else {
            return;
        };
        // Not the medium this lease was for: that mount is somebody else's to give back.
        if entry.diskseq != self.diskseq {
            tracing::debug!(device = %self.device, "lease dropped for a medium that is gone");
            return;
        }
        entry.holders -= 1;
        if entry.holders == 0 {
            held.remove(&self.device);
            if let Err(e) = self.mounts.hardware.unmount(&self.device) {
                tracing::warn!(device = %self.device, error = %e, "could not unmount after reading");
            }
        }
    }
}

impl<H: Hardware> Mounts<H> {
    pub fn new(hardware: H) -> Self {
        Self {
            hardware,
            held: Mutex::new(HashMap::new()),
            ejected: Mutex::default(),
        }
    }

    fn ejected(&self) -> MutexGuard<'_, std::collections::HashSet<(KernelName, Option<DiskSeq>)>> {
        self.ejected.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The medium in `device` is out or another one is in: it may be leased again.
    pub fn clear_ejected(&self, device: &KernelName) {
        self.ejected().retain(|(ejected, _)| ejected != device);
    }

    /// Whether the medium `diskseq` names in `device` was ejected and is still in.
    pub fn is_ejected(&self, device: &KernelName, diskseq: Option<DiskSeq>) -> bool {
        self.ejected().contains(&(device.clone(), diskseq))
    }

    pub fn hardware(&self) -> &H {
        &self.hardware
    }

    fn held(&self) -> MutexGuard<'_, HashMap<KernelName, Held>> {
        self.held.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A read-only mount of the medium `diskseq` names in `device`. A device that is already
    /// mounted for that medium is shared: nothing is asked of the admin service. One that is
    /// mounted for another medium is refused.
    pub fn lease(
        self: &Arc<Self>,
        device: &KernelName,
        diskseq: Option<DiskSeq>,
    ) -> Result<MountLease<H>, MountError> {
        self.lease_via(device, diskseq, H::mount_read_only)
    }

    /// As [`lease`](Self::lease), for an explicit import: the mount is the one that reaches
    /// NTFS and HFS+ (`MountForImport`). A device that is held already is shared, whatever it was
    /// mounted for: the admin service makes one read-only mount of a device for both.
    pub fn lease_for_import(
        self: &Arc<Self>,
        device: &KernelName,
        diskseq: Option<DiskSeq>,
    ) -> Result<MountLease<H>, MountError> {
        self.lease_via(device, diskseq, H::mount_for_import)
    }

    fn lease_via(
        self: &Arc<Self>,
        device: &KernelName,
        diskseq: Option<DiskSeq>,
        mount: fn(&H, &KernelName) -> Result<PathBuf, HardwareError>,
    ) -> Result<MountLease<H>, MountError> {
        let mut held = self.held();
        // Looked at under the lock `eject` holds when it adds the medium, so a lease is refused or
        // the eject saw it.
        if self.ejected().contains(&(device.clone(), diskseq)) {
            return Err(MountError::Ejected {
                device: device.clone(),
            });
        }
        let path = match held.get_mut(device) {
            Some(entry) if entry.diskseq == diskseq => {
                entry.holders += 1;
                entry.path.clone()
            }
            Some(_) => {
                return Err(MountError::BusyWithAnotherMedium {
                    device: device.clone(),
                })
            }
            None => {
                let path = mount(&self.hardware, device)?;
                held.insert(
                    device.clone(),
                    Held {
                        path: path.clone(),
                        diskseq,
                        holders: 1,
                    },
                );
                path
            }
        };
        Ok(MountLease {
            mounts: Arc::clone(self),
            device: device.clone(),
            diskseq,
            path,
        })
    }

    /// Lease `device`, run `read` on where it is mounted and give the lease back, whatever `read`
    /// found. The device is unmounted then unless something else is reading it; a failed unmount
    /// is logged: `read`'s result is still good.
    pub fn with_mounted<T>(
        self: &Arc<Self>,
        device: &KernelName,
        diskseq: Option<DiskSeq>,
        read: impl FnOnce(&Path) -> T,
    ) -> Result<T, MountError> {
        let lease = self.lease(device, diskseq)?;
        Ok(read(lease.path()))
    }

    /// Make `device` safe to unplug: flush and unmount it if it is mounted. Refused while a lease
    /// holds it (a reader is still using it: the caller stops what it can first). The lock is held
    /// meanwhile, so no lease starts in the middle of it.
    ///
    /// The medium `diskseq` names stays ejected: it is not leased again until it is out and in
    /// again ([`clear_ejected`](Self::clear_ejected), by the poll thread), so that a status
    /// request cannot mount what the person was told was safe to unplug.
    ///
    /// True if it was mounted and has been unmounted.
    pub fn eject(&self, device: &KernelName, diskseq: Option<DiskSeq>) -> Result<bool, MountError> {
        let held = self.held();
        if held.contains_key(device) {
            return Err(MountError::Leased {
                device: device.clone(),
            });
        }
        let mounted = self
            .hardware
            .list_removable()?
            .iter()
            .any(|d| &d.device == device && d.mounted.is_some());
        if mounted {
            self.hardware.unmount(device)?;
        }
        self.ejected().insert((device.clone(), diskseq));
        Ok(mounted)
    }

    /// Write the registration marker to `device`. Refused while the device is leased: the admin
    /// service mounts it read-write for the write, under a reader that would be unmounted. The
    /// lock is held for the write, so no lease starts in the middle of it.
    pub fn write_marker(
        &self,
        device: &KernelName,
        id: DeviceId,
        diskseq: DiskSeq,
    ) -> Result<Written, MountError> {
        let held = self.held();
        if held.contains_key(device) {
            return Err(MountError::Leased {
                device: device.clone(),
            });
        }
        Ok(self.hardware.write_marker(device, id, diskseq)?)
    }
}

#[cfg(test)]
pub mod fake {
    //! A machine with cards in readers: each card is a tempdir that "mounting" hands out.

    use super::*;
    use removable_media::{ByteSize, Filesystem, FsUuid, UdevFacts, VolumeLabel};
    use std::collections::BTreeMap;

    #[derive(Default)]
    pub struct State {
        /// Per disk: size in sectors, partitions and `diskseq`.
        pub disks: BTreeMap<KernelName, (u64, Vec<KernelName>, Option<DiskSeq>)>,
        pub devices: Vec<RemovableDevice>,
        pub cards: BTreeMap<KernelName, PathBuf>,
        /// What was asked, in order: `snapshot`, `list`, `mount sda1`, `unmount sda1`.
        pub log: Vec<String>,
        pub fail_list: bool,
        pub fail_mount: bool,
        /// The admin service cannot write the marker.
        pub fail_write: bool,
        /// The admin service wrote the marker but could not unmount the card.
        pub fail_unmount: bool,
        /// The admin service refuses an `Unmount` request.
        pub fail_unmount_request: bool,
        /// The admin service refuses a `PowerOff` request.
        pub fail_power_off: bool,
        /// The admin service leaves the disk on the bus, for this reason.
        pub skip_power_off: Option<String>,
    }

    /// Called with the device when it is unmounted. The hook's own slot is locked meanwhile (so
    /// it must not set another hook), and so is the lock of `Mounts` that the last lease dropped
    /// holds; the state of the fake is not locked.
    type UnmountHook = Box<dyn Fn(&KernelName) + Send + Sync>;

    #[derive(Default)]
    pub struct FakeHardware {
        pub state: Mutex<State>,
        on_unmount: Mutex<Option<UnmountHook>>,
    }

    impl FakeHardware {
        /// Call `hook` whenever a device is unmounted, to see what else is so at that moment.
        pub fn on_unmount(&self, hook: impl Fn(&KernelName) + Send + Sync + 'static) {
            *self.on_unmount.lock().unwrap() = Some(Box::new(hook));
        }

        /// A card with one partition `partition` in reader `disk`, mounted at `root` when asked.
        pub fn plug(
            &self,
            disk: &str,
            partition: &str,
            label: Option<&str>,
            fs: Filesystem,
            root: &Path,
        ) {
            let mut state = self.state.lock().unwrap();
            let name = |text: &str| KernelName::new(text).unwrap();
            state.disks.insert(
                name(disk),
                (1000, vec![name(partition)], Some(DiskSeq::new(1))),
            );
            state.devices.push(RemovableDevice {
                device: name(partition),
                disk: name(disk),
                diskseq: Some(DiskSeq::new(1)),
                has_holders: false,
                usb_id: "058f:6335".parse().unwrap(),
                usb_serial: None,
                fs: Some(fs),
                uuid: Some(FsUuid::new("0123-4567")),
                label: label.map(VolumeLabel::new),
                size: ByteSize::new(512_000),
                medium_present: true,
                mounted: None,
            });
            state.cards.insert(name(partition), root.to_path_buf());
        }

        /// The card goes out of the reader.
        pub fn unplug(&self, disk: &str) {
            let mut state = self.state.lock().unwrap();
            let disk = KernelName::new(disk).unwrap();
            if let Some((_, partitions, _)) = state.disks.remove(&disk) {
                state.devices.retain(|d| !partitions.contains(&d.device));
            }
        }

        /// Another card goes into reader `disk`, at `root`: a new `diskseq`, as the kernel gives.
        pub fn swap_card(&self, disk: &str, root: &Path, diskseq: u64) {
            let mut guard = self.state.lock().unwrap();
            let state = &mut *guard;
            let disk = KernelName::new(disk).unwrap();
            let seq = Some(DiskSeq::new(diskseq));
            if let Some((_, partitions, disk_seq)) = state.disks.get_mut(&disk) {
                *disk_seq = seq;
                let partitions = partitions.clone();
                for device in state
                    .devices
                    .iter_mut()
                    .filter(|d| partitions.contains(&d.device))
                {
                    device.diskseq = seq;
                }
                for partition in partitions {
                    state.cards.insert(partition, root.to_path_buf());
                }
            }
        }

        /// `device` is mounted, as a service that died without unmounting left it.
        pub fn leave_mounted(&self, device: &str) {
            let mut state = self.state.lock().unwrap();
            let device = KernelName::new(device).unwrap();
            for entry in state.devices.iter_mut().filter(|d| d.device == device) {
                entry.mounted = Some(removable_media::MountState {
                    path: PathBuf::from("/run/mdma-usb").join(device.as_str()),
                    mode: MountMode::ReadOnly,
                });
            }
        }

        pub fn log(&self) -> Vec<String> {
            self.state.lock().unwrap().log.clone()
        }

        pub fn clear_log(&self) {
            self.state.lock().unwrap().log.clear();
        }
    }

    impl Hardware for FakeHardware {
        fn snapshot(&self) -> Result<Snapshot, HardwareError> {
            let mut state = self.state.lock().unwrap();
            state.log.push("snapshot".into());
            let snapshot = Snapshot::from_disks(state.disks.iter().map(
                |(disk, (sectors, partitions, seq))| {
                    (disk.clone(), *sectors, partitions.clone(), *seq)
                },
            ));
            // What udev says of each partition is what the devices say.
            Ok(state.devices.iter().fold(snapshot, |snapshot, device| {
                snapshot.with_udev_facts(&device.device, UdevFacts::from(device))
            }))
        }

        fn list_removable(&self) -> Result<Vec<RemovableDevice>, HardwareError> {
            let mut state = self.state.lock().unwrap();
            state.log.push("list".into());
            if state.fail_list {
                return Err(HardwareError("admin is down".into()));
            }
            Ok(state.devices.clone())
        }

        fn mount_read_only(&self, device: &KernelName) -> Result<PathBuf, HardwareError> {
            let mut state = self.state.lock().unwrap();
            state.log.push(format!("mount {device}"));
            if state.fail_mount {
                return Err(HardwareError(format!(
                    "failed to mount {device}: no driver"
                )));
            }
            state
                .cards
                .get(device)
                .cloned()
                .ok_or_else(|| HardwareError(format!("{device} is not a removable USB device")))
        }

        /// As `mount_read_only`, and logged apart: a test sees which mount was asked for.
        fn mount_for_import(&self, device: &KernelName) -> Result<PathBuf, HardwareError> {
            let mut state = self.state.lock().unwrap();
            state.log.push(format!("mount-for-import {device}"));
            if state.fail_mount {
                return Err(HardwareError(format!(
                    "failed to mount {device}: no driver"
                )));
            }
            state
                .cards
                .get(device)
                .cloned()
                .ok_or_else(|| HardwareError(format!("{device} is not a removable USB device")))
        }

        fn unmount(&self, device: &KernelName) -> Result<(), HardwareError> {
            if let Some(hook) = &*self.on_unmount.lock().unwrap() {
                hook(device);
            }
            let mut state = self.state.lock().unwrap();
            state.log.push(format!("unmount {device}"));
            if state.fail_unmount_request {
                return Err(HardwareError(format!("failed to unmount {device}: busy")));
            }
            Ok(())
        }

        /// Logged, and refused when `fail_power_off`. The disk stays listed: a test that wants it
        /// to vanish unplugs it, as the kernel does a moment after the write.
        fn power_off(
            &self,
            disk: &KernelName,
            diskseq: DiskSeq,
        ) -> Result<PowerOutcome, HardwareError> {
            let mut state = self.state.lock().unwrap();
            state.log.push(format!("power_off {disk} {diskseq}"));
            if state.fail_power_off {
                return Err(HardwareError(format!(
                    "failed to power off {disk}: sda1 is still mounted"
                )));
            }
            Ok(match &state.skip_power_off {
                Some(reason) => PowerOutcome::Skipped {
                    reason: reason.clone(),
                },
                None => PowerOutcome::Done,
            })
        }

        /// Writes the marker for real, into the tempdir that stands for the card.
        fn write_marker(
            &self,
            device: &KernelName,
            id: DeviceId,
            diskseq: DiskSeq,
        ) -> Result<Written, HardwareError> {
            let mut state = self.state.lock().unwrap();
            state.log.push(format!("write_marker {device} {id}"));
            if state.fail_write {
                return Err(HardwareError(format!(
                    "failed to mount {device}: read-only"
                )));
            }
            // As the admin service does: not the medium that was listed, nothing is touched.
            let listed = state
                .devices
                .iter()
                .find(|d| &d.device == device)
                .and_then(|d| d.diskseq);
            if listed != Some(diskseq) {
                return Err(HardwareError(format!(
                    "the medium in {device} is not the one that was listed; list again"
                )));
            }
            let root =
                state.cards.get(device).cloned().ok_or_else(|| {
                    HardwareError(format!("{device} is not a removable USB device"))
                })?;
            device_registry::write_marker(&root, id).map_err(|e| HardwareError(e.to_string()))?;
            Ok(if state.fail_unmount {
                Written::LeftMounted {
                    cause: format!("failed to unmount {device}: busy"),
                }
            } else {
                Written::Clean
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeHardware;
    use super::*;
    use pretty_assertions::assert_eq;
    use removable_media::Filesystem;
    use std::sync::mpsc;

    fn name(text: &str) -> KernelName {
        KernelName::new(text).unwrap()
    }

    fn seq(n: u64) -> Option<DiskSeq> {
        Some(DiskSeq::new(n))
    }

    /// One card (diskseq 1) in reader `sda`; the tempdir is what "mounting" hands out.
    fn rig() -> (Arc<Mounts<FakeHardware>>, tempfile::TempDir) {
        let card = tempfile::tempdir().unwrap();
        let hardware = FakeHardware::default();
        hardware.plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        (Arc::new(Mounts::new(hardware)), card)
    }

    fn log(mounts: &Mounts<FakeHardware>) -> Vec<String> {
        mounts.hardware().log()
    }

    #[test]
    fn a_lease_mounts_the_card_and_gives_it_back_when_dropped() {
        let (mounts, card) = rig();
        let lease = mounts.lease(&name("sda1"), seq(1)).unwrap();
        assert_eq!(lease.path(), card.path());
        assert_eq!(log(&mounts), ["mount sda1"]);
        drop(lease);
        assert_eq!(log(&mounts), ["mount sda1", "unmount sda1"]);
    }

    #[test]
    fn two_leases_share_one_mount_and_the_last_to_drop_unmounts() {
        let (mounts, _card) = rig();
        let first = mounts.lease(&name("sda1"), seq(1)).unwrap();
        let second = mounts.lease(&name("sda1"), seq(1)).unwrap();
        assert_eq!(first.path(), second.path());
        assert_eq!(log(&mounts), ["mount sda1"]);
        drop(first);
        assert_eq!(log(&mounts), ["mount sda1"], "still read by the second");
        drop(second);
        assert_eq!(log(&mounts), ["mount sda1", "unmount sda1"]);
    }

    #[test]
    fn a_read_while_a_lease_is_held_asks_nothing_of_the_admin_service() {
        let (mounts, card) = rig();
        let lease = mounts.lease(&name("sda1"), seq(1)).unwrap();
        mounts.hardware().clear_log();
        let seen = mounts
            .with_mounted(&name("sda1"), seq(1), |root| root.to_path_buf())
            .unwrap();
        assert_eq!(seen, card.path());
        assert_eq!(log(&mounts), Vec::<String>::new());
        // The read gave back its share only: the lease still has the card.
        assert!(mounts.held().contains_key(&name("sda1")));
        drop(lease);
        assert_eq!(log(&mounts), ["unmount sda1"]);
    }

    #[test]
    fn a_read_with_nothing_else_holding_mounts_reads_and_unmounts() {
        let (mounts, card) = rig();
        let read = mounts.with_mounted(&name("sda1"), seq(1), |root| {
            assert_eq!(log(&mounts), ["mount sda1"]);
            root.to_path_buf()
        });
        assert_eq!(read, Ok(card.path().to_path_buf()));
        assert_eq!(log(&mounts), ["mount sda1", "unmount sda1"]);
    }

    #[test]
    fn a_mount_that_fails_leaves_nothing_held() {
        let (mounts, _card) = rig();
        mounts.hardware().state.lock().unwrap().fail_mount = true;
        let error = mounts.lease(&name("sda1"), seq(1)).err().unwrap();
        assert_eq!(error.to_string(), "failed to mount sda1: no driver");
        assert!(mounts.held().is_empty());
    }

    #[test]
    fn another_medium_in_a_held_device_is_refused_and_nothing_is_asked() {
        let (mounts, _card) = rig();
        let _lease = mounts.lease(&name("sda1"), seq(1)).unwrap();
        mounts.hardware().clear_log();
        let error = mounts.lease(&name("sda1"), seq(2)).err().unwrap();
        assert_eq!(
            error,
            MountError::BusyWithAnotherMedium {
                device: name("sda1")
            }
        );
        assert_eq!(error.to_string(), "sda1 is busy with another medium");
        let read = mounts.with_mounted(&name("sda1"), None, |_| ());
        assert!(matches!(
            read,
            Err(MountError::BusyWithAnotherMedium { .. })
        ));
        assert_eq!(log(&mounts), Vec::<String>::new());
    }

    #[test]
    fn the_marker_is_not_written_while_the_card_is_leased() {
        let (mounts, card) = rig();
        let id: DeviceId = "67e55044-10b1-426f-9247-bb680e5fe0c8".parse().unwrap();
        let lease = mounts.lease(&name("sda1"), seq(1)).unwrap();
        mounts.hardware().clear_log();
        let refused = mounts.write_marker(&name("sda1"), id, DiskSeq::new(1));
        assert_eq!(
            refused,
            Err(MountError::Leased {
                device: name("sda1")
            })
        );
        assert_eq!(log(&mounts), Vec::<String>::new());
        assert_eq!(device_registry::read_marker(card.path()), None);
        // Once the reading is done the write goes through.
        drop(lease);
        assert_eq!(
            mounts.write_marker(&name("sda1"), id, DiskSeq::new(1)),
            Ok(Written::Clean)
        );
        assert_eq!(device_registry::read_marker(card.path()), Some(id));
    }

    #[test]
    fn a_lease_of_a_medium_that_is_gone_does_not_unmount_the_one_in_its_place() {
        let (mounts, _card) = rig();
        let stale = mounts.lease(&name("sda1"), seq(1)).unwrap();
        // The device is held for another medium by the time the stale lease is dropped.
        {
            let mut held = mounts.held();
            let entry = held.get_mut(&name("sda1")).unwrap();
            entry.diskseq = seq(2);
            entry.holders = 1;
        }
        mounts.hardware().clear_log();
        drop(stale);
        assert_eq!(log(&mounts), Vec::<String>::new());
        let held = mounts.held();
        let entry = held.get(&name("sda1")).unwrap();
        assert_eq!((entry.diskseq, entry.holders), (seq(2), 1));
    }

    /// What the tracing subscriber wrote.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn an_unmount_that_fails_when_the_lease_drops_is_logged_and_the_read_stands() {
        let (mounts, card) = rig();
        mounts.hardware().state.lock().unwrap().fail_unmount_request = true;
        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let read = tracing::subscriber::with_default(subscriber, || {
            mounts.with_mounted(&name("sda1"), seq(1), |root| root.to_path_buf())
        });
        // The result of the read is good, and the device is not held any more.
        assert_eq!(read, Ok(card.path().to_path_buf()));
        assert!(mounts.held().is_empty());
        let text = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
        assert!(text.contains("could not unmount after reading"), "{text}");
        assert!(text.contains("failed to unmount sda1: busy"), "{text}");
        // The next lease mounts afresh.
        mounts.hardware().clear_log();
        let _again = mounts.lease(&name("sda1"), seq(1)).unwrap();
        assert_eq!(log(&mounts), ["mount sda1"]);
    }

    #[test]
    fn leases_taken_and_dropped_on_two_threads_unmount_once_after_the_last() {
        let (mounts, _card) = rig();
        let (first_has_it, first_has_it_rx) = mpsc::channel();
        let (first_may_drop, first_may_drop_rx) = mpsc::channel::<()>();
        let (second_has_it, second_has_it_rx) = mpsc::channel();
        let (second_may_drop, second_may_drop_rx) = mpsc::channel::<()>();

        let first = {
            let mounts = Arc::clone(&mounts);
            std::thread::spawn(move || {
                let lease = mounts.lease(&name("sda1"), seq(1)).unwrap();
                first_has_it.send(()).unwrap();
                first_may_drop_rx.recv().unwrap();
                drop(lease);
            })
        };
        first_has_it_rx.recv().unwrap();
        let second = {
            let mounts = Arc::clone(&mounts);
            std::thread::spawn(move || {
                let lease = mounts.lease(&name("sda1"), seq(1)).unwrap();
                second_has_it.send(()).unwrap();
                second_may_drop_rx.recv().unwrap();
                drop(lease);
            })
        };
        second_has_it_rx.recv().unwrap();
        assert_eq!(log(&mounts), ["mount sda1"]);

        first_may_drop.send(()).unwrap();
        first.join().unwrap();
        assert_eq!(log(&mounts), ["mount sda1"], "the second still reads");

        second_may_drop.send(()).unwrap();
        second.join().unwrap();
        assert_eq!(log(&mounts), ["mount sda1", "unmount sda1"]);
        assert!(mounts.held().is_empty());
    }

    #[test]
    fn the_admin_service_saying_busy_in_words_or_as_errno_is_busy_and_nothing_else_is() {
        for text in [
            "Device or resource busy (os error 16)",
            "target is BUSY",
            "failed: os error 16",
        ] {
            assert!(HardwareError(text.into()).is_busy(), "{text}");
        }
        assert!(!HardwareError("no such device".into()).is_busy());
    }

    #[test]
    fn a_lease_for_import_asks_for_the_import_mount_and_shares_a_held_device() {
        let (mounts, card) = rig();
        let first = mounts.lease_for_import(&name("sda1"), seq(1)).unwrap();
        assert_eq!(first.path(), card.path());
        // Held already: shared, whichever mount it was made with.
        let second = mounts.lease(&name("sda1"), seq(1)).unwrap();
        assert_eq!(log(&mounts), ["mount-for-import sda1"]);
        drop(first);
        drop(second);
        assert_eq!(log(&mounts), ["mount-for-import sda1", "unmount sda1"]);
    }

    #[test]
    fn an_eject_of_a_device_that_is_leased_is_refused_and_asks_nothing() {
        let (mounts, _card) = rig();
        let _lease = mounts.lease(&name("sda1"), seq(1)).unwrap();
        mounts.hardware().clear_log();
        assert_eq!(
            mounts.eject(&name("sda1"), seq(1)),
            Err(MountError::Leased {
                device: name("sda1")
            })
        );
        assert_eq!(log(&mounts), Vec::<String>::new());
        assert!(!mounts.is_ejected(&name("sda1"), seq(1)));
    }

    #[test]
    fn an_eject_that_cannot_list_the_devices_fails_and_does_not_mark_the_medium_ejected() {
        let (mounts, _card) = rig();
        mounts.hardware().state.lock().unwrap().fail_list = true;
        assert_eq!(
            mounts.eject(&name("sda1"), seq(1)),
            Err(MountError::Hardware(HardwareError("admin is down".into())))
        );
        assert!(!mounts.is_ejected(&name("sda1"), seq(1)));
    }

    #[test]
    fn an_eject_whose_unmount_fails_is_an_error_and_the_medium_stays_leasable() {
        let (mounts, _card) = rig();
        mounts.hardware().leave_mounted("sda1");
        mounts.hardware().state.lock().unwrap().fail_unmount_request = true;
        let error = mounts.eject(&name("sda1"), seq(1)).unwrap_err();
        assert_eq!(error.to_string(), "failed to unmount sda1: busy");
        assert!(!mounts.is_ejected(&name("sda1"), seq(1)));
    }

    #[test]
    fn an_ejected_medium_is_refused_a_lease_until_the_device_is_cleared() {
        let (mounts, _card) = rig();
        mounts.hardware().leave_mounted("sda1");
        assert_eq!(mounts.eject(&name("sda1"), seq(1)), Ok(true));
        assert!(mounts.is_ejected(&name("sda1"), seq(1)));
        assert!(!mounts.is_ejected(&name("sda1"), seq(2)));
        mounts.hardware().clear_log();

        let error = mounts.lease(&name("sda1"), seq(1)).err().unwrap();
        assert_eq!(
            error,
            MountError::Ejected {
                device: name("sda1")
            }
        );
        assert_eq!(
            error.to_string(),
            "sda1 was ejected; take the medium out and put it in again to use it"
        );
        assert!(matches!(
            mounts.lease_for_import(&name("sda1"), seq(1)),
            Err(MountError::Ejected { .. })
        ));
        assert_eq!(log(&mounts), Vec::<String>::new());

        mounts.clear_ejected(&name("sda1"));
        assert!(!mounts.is_ejected(&name("sda1"), seq(1)));
        assert!(mounts.lease(&name("sda1"), seq(1)).is_ok());
    }

    #[test]
    fn an_eject_of_an_unmounted_medium_unmounts_nothing_and_says_so() {
        let (mounts, _card) = rig();
        assert_eq!(mounts.eject(&name("sda1"), seq(1)), Ok(false));
        assert_eq!(log(&mounts), ["list"]);
    }

    #[test]
    fn a_marker_the_admin_service_cannot_write_or_leaves_mounted_says_which() {
        let (mounts, card) = rig();
        let id: DeviceId = "67e55044-10b1-426f-9247-bb680e5fe0c8".parse().unwrap();
        mounts.hardware().state.lock().unwrap().fail_write = true;
        assert_eq!(
            mounts.write_marker(&name("sda1"), id, DiskSeq::new(1)),
            Err(MountError::Hardware(HardwareError(
                "failed to mount sda1: read-only".into()
            )))
        );
        mounts.hardware().state.lock().unwrap().fail_write = false;
        // Another medium than the one that was listed: nothing is written.
        assert!(mounts
            .write_marker(&name("sda1"), id, DiskSeq::new(9))
            .is_err());
        assert_eq!(device_registry::read_marker(card.path()), None);

        mounts.hardware().state.lock().unwrap().fail_unmount = true;
        assert_eq!(
            mounts.write_marker(&name("sda1"), id, DiskSeq::new(1)),
            Ok(Written::LeftMounted {
                cause: "failed to unmount sda1: busy".into()
            })
        );
    }

    #[test]
    fn a_power_off_is_logged_done_skipped_or_refused_by_the_fake_as_the_admin_service_would() {
        let hardware = FakeHardware::default();
        let sda = name("sda");
        assert_eq!(
            hardware.power_off(&sda, DiskSeq::new(1)),
            Ok(PowerOutcome::Done)
        );
        hardware.state.lock().unwrap().skip_power_off = Some("a card reader".into());
        assert_eq!(
            hardware.power_off(&sda, DiskSeq::new(1)),
            Ok(PowerOutcome::Skipped {
                reason: "a card reader".into()
            })
        );
        hardware.state.lock().unwrap().fail_power_off = true;
        assert_eq!(
            hardware.power_off(&sda, DiskSeq::new(1)),
            Err(HardwareError(
                "failed to power off sda: sda1 is still mounted".into()
            ))
        );
        assert_eq!(hardware.log().len(), 3);
    }
}
