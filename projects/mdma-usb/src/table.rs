//! The attached media, as the poll thread last found them and the socket thread reads them.

use removable_media::KernelName;
use std::sync::{Arc, Mutex};
use usb_protocol::DeviceEntry;

struct Slot {
    disk: KernelName,
    entry: DeviceEntry,
}

/// The attached media, by the disk each is on. A clone shares the table.
#[derive(Clone, Default)]
pub struct DeviceTable(Arc<Mutex<Vec<Slot>>>);

impl DeviceTable {
    fn slots(&self) -> std::sync::MutexGuard<'_, Vec<Slot>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Every attached medium, by kernel name.
    pub fn entries(&self) -> Vec<DeviceEntry> {
        let mut entries: Vec<_> = self.slots().iter().map(|slot| slot.entry.clone()).collect();
        entries.sort_by(|a, b| a.device.cmp(&b.device));
        entries
    }

    /// What `disk` now holds: `entries`, replacing whatever it held.
    pub fn replace_disk(&self, disk: &KernelName, entries: Vec<DeviceEntry>) {
        let mut slots = self.slots();
        slots.retain(|slot| &slot.disk != disk);
        slots.extend(entries.into_iter().map(|entry| Slot {
            disk: disk.clone(),
            entry,
        }));
    }

    /// `disk` is gone.
    pub fn remove_disk(&self, disk: &KernelName) {
        self.slots().retain(|slot| &slot.disk != disk);
    }
}
