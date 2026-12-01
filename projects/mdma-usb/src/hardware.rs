//! What mdma-usb asks of the machine: the cheap sysfs snapshot it polls, and the admin service for
//! everything privileged (listing, mounting, unmounting). A trait, so the poll loop and the
//! identification are tested against a fake that mounts a tempdir.

use admin_ipc_protocol::{AdminRequest, AdminResponse};
use removable_media::{snapshot, DiskSeq, KernelName, MountMode, RemovableDevice, Roots, Snapshot};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use thiserror::Error;
use usb_protocol::DeviceId;

/// Why the machine could not be asked or did not answer. The text is what to show.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct HardwareError(pub String);

pub trait Hardware: Send + Sync {
    /// The removable USB disks that have a medium, from sysfs. No privilege.
    fn snapshot(&self) -> Result<Snapshot, HardwareError>;
    /// Every removable USB device with its filesystem facts (`ListRemovable`).
    fn list_removable(&self) -> Result<Vec<RemovableDevice>, HardwareError>;
    /// Mount `device` read-only and say where (`Mount`).
    fn mount_read_only(&self, device: &KernelName) -> Result<PathBuf, HardwareError>;
    /// Unmount `device` (`Unmount`).
    fn unmount(&self, device: &KernelName) -> Result<(), HardwareError>;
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

    fn unmount(&self, device: &KernelName) -> Result<(), HardwareError> {
        match self.ask(&AdminRequest::Unmount {
            device: device.clone(),
        })? {
            AdminResponse::Ok => Ok(()),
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

/// The hardware, with every mount made through [`Mounts::with_mounted`].
///
/// Identification (the poll thread) and a status request (the socket thread) both mount a
/// device, read it and unmount it. One lock makes each such sequence whole, so neither can
/// unmount a card the other is reading.
pub struct Mounts<H> {
    hardware: H,
    lock: Mutex<()>,
}

impl<H: Hardware> Mounts<H> {
    pub fn new(hardware: H) -> Self {
        Self {
            hardware,
            lock: Mutex::new(()),
        }
    }

    pub fn hardware(&self) -> &H {
        &self.hardware
    }

    /// Mount `device` read-only, run `read` on where it is mounted and unmount it again,
    /// whatever `read` found. A failed unmount is logged: `read`'s result is still good.
    pub fn with_mounted<T>(
        &self,
        device: &KernelName,
        read: impl FnOnce(&Path) -> T,
    ) -> Result<T, HardwareError> {
        let _whole = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let path = self.hardware.mount_read_only(device)?;
        let result = read(&path);
        if let Err(e) = self.hardware.unmount(device) {
            tracing::warn!(%device, error = %e, "could not unmount after reading");
        }
        Ok(result)
    }

    /// Write the registration marker to `device`, under the same lock as every other mount, so
    /// that no read of the card is under way while the admin service mounts it read-write.
    pub fn write_marker(
        &self,
        device: &KernelName,
        id: DeviceId,
        diskseq: DiskSeq,
    ) -> Result<Written, HardwareError> {
        let _whole = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        self.hardware.write_marker(device, id, diskseq)
    }
}

#[cfg(test)]
pub mod fake {
    //! A machine with cards in readers: each card is a tempdir that "mounting" hands out.

    use super::*;
    use removable_media::{ByteSize, Filesystem, FsUuid, VolumeLabel};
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
    }

    #[derive(Default)]
    pub struct FakeHardware {
        pub state: Mutex<State>,
    }

    impl FakeHardware {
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
            Ok(Snapshot::from_disks(state.disks.iter().map(
                |(disk, (sectors, partitions, seq))| {
                    (disk.clone(), *sectors, partitions.clone(), *seq)
                },
            )))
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

        fn unmount(&self, device: &KernelName) -> Result<(), HardwareError> {
            self.state
                .lock()
                .unwrap()
                .log
                .push(format!("unmount {device}"));
            Ok(())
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
