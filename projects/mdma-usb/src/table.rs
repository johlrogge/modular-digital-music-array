//! The attached media, as the poll thread last found them and the socket thread reads them, and
//! the registry they are identified against.
//!
//! The table keeps what was *seen* of each medium. What each one *is* is worked out when the
//! table is read (`device_registry::identify`), from what was seen and the registry as it is
//! then, so a registration shows at once and two media carrying one id are a conflict as soon as
//! the second is seen.

use crate::identify::Seen;
use device_registry::{identify, Reading, Registry};
use removable_media::{DiskSeq, KernelName};
use std::sync::{Arc, Mutex};
use usb_protocol::{DeviceEntry, DeviceId};

struct Slot {
    disk: KernelName,
    seen: Seen,
}

#[derive(Default)]
struct Inner {
    slots: Vec<Slot>,
    registry: Registry,
}

/// The attached media, by the disk each is on, and the registry. A clone shares the table.
#[derive(Clone, Default)]
pub struct DeviceTable(Arc<Mutex<Inner>>);

impl DeviceTable {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Every attached medium, by kernel name, each in the state the registry gives it.
    pub fn entries(&self) -> Vec<DeviceEntry> {
        let inner = self.inner();
        let mut seen: Vec<&Seen> = inner.slots.iter().map(|slot| &slot.seen).collect();
        seen.sort_by(|a, b| a.device.cmp(&b.device));
        let readings: Vec<Reading> = seen.iter().map(|seen| seen.reading.clone()).collect();
        let states = identify(&inner.registry, &readings);
        seen.into_iter()
            .zip(states)
            .map(|(seen, state)| seen.entry(state))
            .collect()
    }

    /// What was seen of `device`, if it is attached.
    pub fn reading(&self, device: &KernelName) -> Option<Reading> {
        self.inner()
            .slots
            .iter()
            .find(|slot| &slot.seen.device == device)
            .map(|slot| slot.seen.reading.clone())
    }

    /// Which medium was in `device` when it was looked at.
    pub fn diskseq(&self, device: &KernelName) -> Option<DiskSeq> {
        self.inner()
            .slots
            .iter()
            .find(|slot| &slot.seen.device == device)
            .and_then(|slot| slot.seen.diskseq)
    }

    /// The disk `device` is on, if it is attached.
    pub fn disk_of(&self, device: &KernelName) -> Option<KernelName> {
        self.inner()
            .slots
            .iter()
            .find(|slot| &slot.seen.device == device)
            .map(|slot| slot.disk.clone())
    }

    /// The marker of the medium `diskseq` in `device` is now `id` (it was just written, or is the
    /// one it carries): what was seen is brought up to date, so the medium is not mounted again
    /// to find out. Only for that medium: if another one is in the device now, it is left alone.
    pub fn note_marker(&self, device: &KernelName, diskseq: DiskSeq, id: DeviceId) {
        let mut inner = self.inner();
        for slot in inner
            .slots
            .iter_mut()
            .filter(|s| &s.seen.device == device && s.seen.diskseq == Some(diskseq))
        {
            if let Reading::Read { marker, .. } = &mut slot.seen.reading {
                *marker = Some(id);
            }
        }
    }

    /// The registry the media are identified against.
    pub fn registry(&self) -> Registry {
        self.inner().registry.clone()
    }

    pub fn set_registry(&self, registry: Registry) {
        self.inner().registry = registry;
    }

    /// The media that could not be looked at because their device was held for another medium,
    /// with the medium each is (see [`Seen::pending`]).
    pub fn pending(&self) -> Vec<(KernelName, Option<DiskSeq>)> {
        self.inner()
            .slots
            .iter()
            .filter(|slot| slot.seen.pending)
            .map(|slot| (slot.seen.device.clone(), slot.seen.diskseq))
            .collect()
    }

    /// `seen` replaces what was seen of the same device, on the disk it is on.
    pub fn replace_seen(&self, seen: Seen) {
        let mut inner = self.inner();
        if let Some(slot) = inner
            .slots
            .iter_mut()
            .find(|slot| slot.seen.device == seen.device)
        {
            slot.seen = seen;
        }
    }

    /// What `disk` now holds: `seen`, replacing whatever it held.
    pub fn replace_disk(&self, disk: &KernelName, seen: Vec<Seen>) {
        let mut inner = self.inner();
        inner.slots.retain(|slot| &slot.disk != disk);
        inner.slots.extend(seen.into_iter().map(|seen| Slot {
            disk: disk.clone(),
            seen,
        }));
    }

    /// `disk` is gone.
    pub fn remove_disk(&self, disk: &KernelName) {
        self.inner().slots.retain(|slot| &slot.disk != disk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use removable_media::{ByteSize, Filesystem, FsUuid, UsbSerial, VolumeLabel};
    use usb_protocol::{DeviceFingerprint, DeviceState, Registration, Role};

    const ID: &str = "67e55044-10b1-426f-9247-bb680e5fe0c8";

    fn name(text: &str) -> KernelName {
        KernelName::new(text).unwrap()
    }

    fn seen(device: &str, marker: Option<&str>) -> Seen {
        Seen {
            device: name(device),
            fingerprint: DeviceFingerprint {
                usb_id: "058f:6335".parse().unwrap(),
                usb_serial: Some(UsbSerial::new("058F63356336")),
                fs: Some(Filesystem::Exfat),
                fs_uuid: Some(FsUuid::new("0123-4567")),
                label: Some(VolumeLabel::new("DR-40X")),
                size: ByteSize::new(1),
            },
            diskseq: Some(DiskSeq::new(1)),
            reading: Reading::Read {
                marker: marker.map(|m| m.parse().unwrap()),
                suggestion: None,
            },
            content: None,
            pending: false,
        }
    }

    fn registry() -> Registry {
        Registry::default().with(Registration {
            id: ID.parse().unwrap(),
            name: "DR-40X".parse().unwrap(),
            role: Role::recordings(usb_protocol::dr40x()),
            registered_at: "2026-12-01T10:30:00Z".parse().unwrap(),
        })
    }

    fn states(table: &DeviceTable) -> Vec<&'static str> {
        table
            .entries()
            .iter()
            .map(|e| match e.state {
                DeviceState::Registered { .. } => "registered",
                DeviceState::Unregistered { .. } => "unregistered",
                DeviceState::Conflict { .. } => "conflict",
                DeviceState::Unreadable { .. } => "unreadable",
            })
            .collect()
    }

    #[test]
    fn what_a_medium_is_follows_the_registry_at_once() {
        let table = DeviceTable::default();
        table.replace_disk(&name("sda"), vec![seen("sda1", Some(ID))]);
        assert_eq!(states(&table), ["unregistered"]);
        table.set_registry(registry());
        assert_eq!(states(&table), ["registered"]);
        assert_eq!(table.registry(), registry());
    }

    #[test]
    fn two_media_with_one_id_are_a_conflict_until_one_leaves() {
        let table = DeviceTable::default();
        table.set_registry(registry());
        table.replace_disk(&name("sda"), vec![seen("sda1", Some(ID))]);
        table.replace_disk(&name("sdb"), vec![seen("sdb1", Some(ID))]);
        assert_eq!(states(&table), ["conflict", "conflict"]);
        table.remove_disk(&name("sdb"));
        assert_eq!(states(&table), ["registered"]);
    }

    #[test]
    fn entries_are_listed_by_kernel_name_and_a_disk_is_replaced_whole() {
        let table = DeviceTable::default();
        table.replace_disk(&name("sdb"), vec![seen("sdb1", None)]);
        table.replace_disk(&name("sda"), vec![seen("sda2", None), seen("sda1", None)]);
        let names: Vec<_> = table
            .entries()
            .iter()
            .map(|e| e.device.to_string())
            .collect();
        assert_eq!(names, ["sda1", "sda2", "sdb1"]);
        table.replace_disk(&name("sda"), vec![seen("sda1", None)]);
        let names: Vec<_> = table
            .entries()
            .iter()
            .map(|e| e.device.to_string())
            .collect();
        assert_eq!(names, ["sda1", "sdb1"]);
    }

    #[test]
    fn a_device_knows_the_disk_it_is_on() {
        let table = DeviceTable::default();
        table.replace_disk(&name("sda"), vec![seen("sda1", None), seen("sda2", None)]);
        assert_eq!(table.disk_of(&name("sda2")), Some(name("sda")));
        assert_eq!(table.disk_of(&name("sdb1")), None);
    }

    #[test]
    fn a_marker_noted_for_a_medium_shows_without_looking_again() {
        let table = DeviceTable::default();
        table.replace_disk(&name("sda"), vec![seen("sda1", None)]);
        table.set_registry(registry());
        assert_eq!(states(&table), ["unregistered"]);
        // Another medium in the device: not this one's marker.
        table.note_marker(&name("sda1"), DiskSeq::new(2), ID.parse().unwrap());
        assert_eq!(states(&table), ["unregistered"]);
        table.note_marker(&name("sda1"), DiskSeq::new(1), ID.parse().unwrap());
        assert_eq!(states(&table), ["registered"]);
        let Some(Reading::Read { marker, .. }) = table.reading(&name("sda1")) else {
            panic!("a medium that was read");
        };
        assert_eq!(marker, Some(ID.parse().unwrap()));
        assert_eq!(table.reading(&name("sdz")), None);
    }

    #[test]
    fn a_medium_waiting_to_be_identified_is_listed_until_it_is_replaced() {
        let table = DeviceTable::default();
        let mut waiting = seen("sda1", None);
        waiting.pending = true;
        waiting.diskseq = Some(DiskSeq::new(2));
        table.replace_disk(&name("sda"), vec![waiting]);
        table.replace_disk(&name("sdb"), vec![seen("sdb1", None)]);
        assert_eq!(table.pending(), [(name("sda1"), Some(DiskSeq::new(2)))]);

        // Identified: no longer waiting. A device that is not in the table is not added.
        table.replace_seen(seen("sda1", Some(ID)));
        table.replace_seen(seen("sdz1", None));
        assert_eq!(table.pending(), []);
        assert_eq!(table.entries().len(), 2);
    }

    #[test]
    fn a_marker_is_never_noted_for_a_medium_that_could_not_be_read() {
        let table = DeviceTable::default();
        let mut unreadable = seen("sda1", None);
        unreadable.reading = Reading::Unreadable(usb_protocol::UnreadableCause::NoMedium);
        table.replace_disk(&name("sda"), vec![unreadable]);
        table.note_marker(&name("sda1"), DiskSeq::new(1), ID.parse().unwrap());
        assert_eq!(states(&table), ["unreadable"]);
    }
}
