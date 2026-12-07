//! Watching for media (ADR-039 §2.1): a cheap sysfs snapshot every couple of seconds, diffed
//! against the last. Only a change costs anything: one `ListRemovable` and one identification
//! (a read-only mount) per medium that came or changed.
//!
//! Time is injected. [`Poller::tick`] is told what time it is and decides whether a poll is due;
//! the real loop is a sleep around it ([`run`]), so tests move a [`Duration`] and never wait.

use crate::drive_import::DriveImporter;
use crate::hardware::{Hardware, HardwareError, Mounts};
use crate::identify::{observe, Seen};
use crate::import::control::{Cancel, ImportControl, CANCEL_WAIT};
use crate::table::DeviceTable;
use device_registry::Reading;
use removable_media::{diff, Change, RemovableDevice, Snapshot};
use std::sync::Arc;
use std::time::{Duration, Instant};
use usb_protocol::UnreadableCause;

/// How often sysfs is read.
pub const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// What time it is, as a monotonic count since something fixed. Only differences matter.
pub trait Clock {
    fn now(&self) -> Duration;
}

/// The machine's monotonic clock, counted from when it was made.
pub struct SystemClock(Instant);

impl SystemClock {
    pub fn new() -> Self {
        Self(Instant::now())
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
}

/// Whether the machine could be read at the last poll, so that a failure is reported when it
/// starts and again when it ends, and not at every poll in between (an admin service that is
/// down would fill the log twice a second otherwise).
#[derive(Debug, Default)]
struct Health {
    failing: bool,
}

impl Health {
    /// A poll failed. True the first time in a row: the one to report.
    fn failed(&mut self) -> bool {
        !std::mem::replace(&mut self.failing, true)
    }

    /// A poll worked. True if the one before it failed: the recovery to report.
    fn worked(&mut self) -> bool {
        std::mem::replace(&mut self.failing, false)
    }
}

/// What to say in the log about a medium that was looked at.
#[derive(Debug, PartialEq, Eq)]
enum Report<'a> {
    /// It could not be read: the mount failed.
    Warn(&'a UnreadableCause),
    /// udev knows no filesystem on it (yet).
    NoFilesystemYet,
}

/// What, if anything, to log about `seen`: a failed mount is a warning, no filesystem known to
/// udev (yet) is news. A medium that is only waiting for its device to be free is neither.
fn unreadable_report(seen: &Seen) -> Option<Report<'_>> {
    if seen.pending {
        return None;
    }
    match &seen.reading {
        Reading::Unreadable(cause @ UnreadableCause::Failed { .. }) => Some(Report::Warn(cause)),
        Reading::Unreadable(UnreadableCause::UnsupportedFilesystem { filesystem: None }) => {
            Some(Report::NoFilesystemYet)
        }
        _ => None,
    }
}

/// Look at `device` ([`observe`]) and log what [`unreadable_report`] says of it.
fn observe_and_report<H: Hardware>(mounts: &Arc<Mounts<H>>, device: &RemovableDevice) -> Seen {
    let seen = observe(mounts, device);
    match unreadable_report(&seen) {
        Some(Report::Warn(cause)) => {
            tracing::warn!(device = %device.device, ?cause, "a medium could not be read");
        }
        Some(Report::NoFilesystemYet) => {
            tracing::info!(device = %device.device, "udev knows no filesystem on it yet");
        }
        None => {}
    }
    seen
}

/// Keeps a [`DeviceTable`] in step with the machine.
pub struct Poller<H: Hardware> {
    mounts: Arc<Mounts<H>>,
    table: DeviceTable,
    interval: Duration,
    /// Not before this time is the next poll due.
    next_poll: Duration,
    last: Snapshot,
    health: Health,
    /// The import that may be reading a card that goes away.
    control: Option<Arc<ImportControl>>,
    /// The import of a drive's music, which may be reading a drive that goes away.
    drive_import: Option<DriveImporter<H>>,
}

impl<H: Hardware + 'static> Poller<H> {
    /// A poller that has seen nothing: the first poll finds everything attached as inserted, so
    /// a medium plugged in before the service started is identified too.
    pub fn new(mounts: Arc<Mounts<H>>, table: DeviceTable, interval: Duration) -> Self {
        Self {
            mounts,
            table,
            interval,
            next_poll: Duration::ZERO,
            last: Snapshot::default(),
            health: Health::default(),
            control: None,
            drive_import: None,
        }
    }

    /// Tell `importer`, the import of a drive, when the drive it reads goes or changes: it ends as
    /// cancelled, instead of failing a file at a time on a medium that is not there.
    pub fn with_drive_import(mut self, importer: DriveImporter<H>) -> Self {
        self.drive_import = Some(importer);
        self
    }

    /// Tell `control`'s import when the card it reads goes or changes, and wait for it to let go
    /// before the reader is looked at again: the import holds a lease of the old card, and a new
    /// card is only identified once that is given back.
    pub fn with_control(mut self, control: Arc<ImportControl>) -> Self {
        self.control = Some(control);
        self
    }

    /// If an import reads `disk`, which has gone or changed (`why`), stop it and wait for it to
    /// end. A wait that runs out is a warning: the import is in a step that cannot be
    /// interrupted, and the new card is identified when it lets go (`identify_pending`).
    fn release_disk(&self, disk: &removable_media::KernelName, why: Cancel) {
        // What was ejected there may be leased again once the medium is out or another is in.
        for entry in self.table.entries() {
            if self.table.disk_of(&entry.device).as_ref() == Some(disk) {
                self.mounts.clear_ejected(&entry.device);
            }
        }
        if let Some(control) = &self.control {
            if !control.cancel_and_wait(disk, why, CANCEL_WAIT) {
                tracing::warn!(%disk, ?why, "the import still holds the card; going on without it");
            }
        }
        if let Some(importer) = &self.drive_import {
            if !importer.release_disk(disk, CANCEL_WAIT) {
                tracing::warn!(%disk, ?why, "the import of a drive still holds it; going on without it");
            }
        }
    }

    fn report_failure(&mut self, what: &str, error: &HardwareError) {
        if self.health.failed() {
            tracing::warn!(%error, "{what}; will try again");
        }
    }

    fn report_recovery(&mut self) {
        if self.health.worked() {
            tracing::info!("the removable media can be read again");
        }
    }

    /// Identify again the media that were waiting because their device was held for another
    /// medium (an import holds its card, and a swap under it gets no look until it lets go). Run
    /// at a quiet poll, so a held device is asked about once per poll and costs nothing else: the
    /// admin service is only asked to list devices, and only while something is waiting. A
    /// medium that is gone or changed again is left: its own change event replaces it.
    fn identify_pending(&mut self) {
        let pending = self.table.pending();
        if pending.is_empty() {
            return;
        }
        let mounts = Arc::clone(&self.mounts);
        let devices = match mounts.hardware().list_removable() {
            Ok(devices) => devices,
            Err(e) => {
                self.report_failure("cannot list the removable media", &e);
                return;
            }
        };
        for (name, diskseq) in pending {
            let waiting = devices.iter().find(|device| {
                device.device == name && device.medium_present && device.diskseq == diskseq
            });
            if let Some(device) = waiting {
                self.table.replace_seen(observe_and_report(&mounts, device));
            }
        }
    }

    /// Identify the media of `disk` among `devices` again and replace what the table has of it.
    fn identify_disk(
        &mut self,
        disk: &removable_media::KernelName,
        devices: &[RemovableDevice],
        after: &Snapshot,
    ) {
        let entries = devices
            .iter()
            .filter(|device| device.medium_present)
            .filter(|device| after.disk_of(&device.device) == Some(disk))
            .map(|device| observe_and_report(&self.mounts, device))
            .collect();
        self.table.replace_disk(disk, entries);
    }

    /// Poll if a poll is due at `now`, and return what changed. A poll that could not read
    /// sysfs, or could not list the media after a change, changes nothing and is tried again at
    /// the next one.
    pub fn tick(&mut self, now: Duration) -> Vec<Change> {
        if now < self.next_poll {
            return Vec::new();
        }
        self.next_poll = now + self.interval;
        let mounts = Arc::clone(&self.mounts);
        let hardware = mounts.hardware();
        let after = match hardware.snapshot() {
            Ok(snapshot) => snapshot,
            Err(e) => {
                self.report_failure("cannot read the removable media", &e);
                return Vec::new();
            }
        };
        let changes = diff(&self.last, &after);
        if changes.is_empty() {
            self.report_recovery();
            self.identify_pending();
            return changes;
        }
        let devices = match hardware.list_removable() {
            Ok(devices) => devices,
            Err(e) => {
                self.report_failure("cannot list the removable media", &e);
                return Vec::new();
            }
        };
        self.report_recovery();
        for change in &changes {
            match change {
                Change::Removed(disk) => {
                    tracing::info!(%disk, "medium removed");
                    self.release_disk(disk, Cancel::CardRemoved);
                    self.table.remove_disk(disk);
                }
                Change::Inserted(disk) | Change::MediumChanged(disk) => {
                    tracing::info!(%disk, ?change, "medium found");
                    self.release_disk(disk, Cancel::MediumChanged);
                    self.identify_disk(disk, &devices, &after);
                }
                // The same medium: an import reading it carries on, sharing its mount.
                Change::Probed(disk) => {
                    tracing::info!(%disk, "udev changed what it knows of the medium");
                    self.identify_disk(disk, &devices, &after);
                }
            }
        }
        self.last = after;
        changes
    }
}

/// Unmount what an earlier run left mounted, at startup: a service that died between a mount and
/// its unmount leaves the medium mounted. The admin service unmounts only what it mounted itself
/// and refuses the rest, so asking for every mounted device is safe; a refusal is not an error.
pub fn unmount_leftovers<H: Hardware>(mounts: &Mounts<H>) {
    let hardware = mounts.hardware();
    let devices = match hardware.list_removable() {
        Ok(devices) => devices,
        Err(e) => {
            tracing::warn!(error = %e, "cannot look for mounts left by an earlier run");
            return;
        }
    };
    for device in devices.iter().filter(|device| device.mounted.is_some()) {
        match hardware.unmount(&device.device) {
            Ok(()) => {
                tracing::info!(device = %device.device, "unmounted a mount left by an earlier run")
            }
            Err(e) => tracing::debug!(device = %device.device, error = %e, "left mounted"),
        }
    }
}

/// Poll forever, sleeping a quarter of the interval between looks at the clock.
pub fn run<H: Hardware + 'static>(mut poller: Poller<H>, clock: &impl Clock) {
    let nap = POLL_INTERVAL / 4;
    loop {
        poller.tick(clock.now());
        std::thread::sleep(nap);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::fake::FakeHardware;
    use pretty_assertions::assert_eq;
    use removable_media::{Filesystem, KernelName};
    use std::fs;
    use usb_protocol::{DeviceState, RoleSuggestion};

    fn name(text: &str) -> KernelName {
        KernelName::new(text).unwrap()
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    struct Rig {
        mounts: Arc<Mounts<FakeHardware>>,
        table: DeviceTable,
        poller: Poller<FakeHardware>,
    }

    fn rig() -> Rig {
        let mounts = Arc::new(Mounts::new(FakeHardware::default()));
        let table = DeviceTable::default();
        let poller = Poller::new(Arc::clone(&mounts), table.clone(), secs(2));
        Rig {
            mounts,
            table,
            poller,
        }
    }

    fn recorder_card() -> tempfile::TempDir {
        let card = tempfile::tempdir().unwrap();
        fs::create_dir(card.path().join("MUSIC")).unwrap();
        card
    }

    #[test]
    fn nothing_is_asked_before_a_poll_is_due() {
        let mut rig = rig();
        rig.poller.tick(secs(0));
        rig.mounts.hardware().clear_log();
        for early in [1, 1, 1] {
            assert_eq!(rig.poller.tick(secs(early)), []);
        }
        assert_eq!(rig.mounts.hardware().log(), Vec::<String>::new());
        rig.poller.tick(secs(2));
        assert_eq!(rig.mounts.hardware().log(), ["snapshot"]);
    }

    #[test]
    fn a_quiet_poll_reads_sysfs_and_asks_for_nothing_else() {
        let mut rig = rig();
        rig.poller.tick(secs(0));
        rig.mounts.hardware().clear_log();
        rig.poller.tick(secs(2));
        rig.poller.tick(secs(4));
        assert_eq!(rig.mounts.hardware().log(), ["snapshot", "snapshot"]);
    }

    #[test]
    fn a_card_that_is_plugged_in_is_listed_and_identified_at_the_next_poll() {
        let mut rig = rig();
        rig.poller.tick(secs(0));
        let card = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        rig.mounts.hardware().clear_log();

        // Not due yet at 1 s: it is not seen.
        assert_eq!(rig.poller.tick(secs(1)), []);
        assert_eq!(rig.table.entries(), []);

        let changes = rig.poller.tick(secs(2));
        assert_eq!(changes, [Change::Inserted(name("sda"))]);
        assert_eq!(
            rig.mounts.hardware().log(),
            ["snapshot", "list", "mount sda1", "unmount sda1"]
        );
        let entries = rig.table.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].summary(),
            "DR-40X (unregistered, suggested: recordings)"
        );
        assert!(matches!(
            entries[0].state,
            DeviceState::Unregistered {
                suggestion: Some(RoleSuggestion::Recordings { .. }),
                ..
            }
        ));
    }

    #[test]
    fn a_card_in_the_reader_when_the_service_starts_is_found_by_the_first_poll() {
        let mounts = Arc::new(Mounts::new(FakeHardware::default()));
        let card = recorder_card();
        mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        let table = DeviceTable::default();
        let mut poller = Poller::new(Arc::clone(&mounts), table.clone(), secs(2));
        poller.tick(secs(0));
        assert_eq!(table.entries().len(), 1);
    }

    #[test]
    fn an_unchanged_card_is_identified_once_not_every_poll() {
        let mut rig = rig();
        let card = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        rig.poller.tick(secs(0));
        rig.mounts.hardware().clear_log();
        for t in [2, 4, 6] {
            assert_eq!(rig.poller.tick(secs(t)), []);
        }
        assert_eq!(
            rig.mounts.hardware().log(),
            ["snapshot", "snapshot", "snapshot"]
        );
        assert_eq!(rig.table.entries().len(), 1);
    }

    #[test]
    fn a_card_udev_had_not_probed_yet_is_identified_when_udev_has() {
        let mut rig = rig();
        let card = recorder_card();
        let hardware = rig.mounts.hardware();
        hardware.plug("sda", "sda1", None, Filesystem::Exfat, card.path());
        // udev has written no ID_FS_TYPE yet.
        hardware.state.lock().unwrap().devices[0].fs = None;
        hardware.clear_log();

        assert_eq!(rig.poller.tick(secs(0)), [Change::Inserted(name("sda"))]);
        assert_eq!(hardware.log(), ["snapshot", "list"]);
        assert!(matches!(
            rig.table.entries()[0].state,
            DeviceState::Unreadable { .. }
        ));

        // udev settles: the filesystem and the label are there.
        {
            let mut state = hardware.state.lock().unwrap();
            state.devices[0].fs = Some(Filesystem::Exfat);
            state.devices[0].label = Some(removable_media::VolumeLabel::new("DR-40X"));
        }
        hardware.clear_log();
        assert_eq!(rig.poller.tick(secs(2)), [Change::Probed(name("sda"))]);
        assert_eq!(
            hardware.log(),
            ["snapshot", "list", "mount sda1", "unmount sda1"]
        );
        assert!(matches!(
            rig.table.entries()[0].state,
            DeviceState::Unregistered {
                suggestion: Some(RoleSuggestion::Recordings { .. }),
                ..
            }
        ));

        // Settled: nothing is asked again.
        hardware.clear_log();
        assert_eq!(rig.poller.tick(secs(4)), []);
        assert_eq!(hardware.log(), ["snapshot"]);
    }

    #[test]
    fn udev_facts_that_flap_under_a_running_import_do_not_cancel_it_or_mount_again() {
        let rig = rig();
        let card = recorder_card();
        let hardware = rig.mounts.hardware();
        hardware.plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        let control = Arc::<ImportControl>::default();
        let mut poller = Poller::new(Arc::clone(&rig.mounts), rig.table.clone(), secs(2))
            .with_control(Arc::clone(&control));
        poller.tick(secs(0));

        // An import reads the card: it holds a lease and is marked as running.
        let _lease = rig
            .mounts
            .lease(&name("sda1"), Some(removable_media::DiskSeq::new(1)))
            .unwrap();
        let _running = control.begin(&name("sda")).unwrap();
        hardware.clear_log();

        // udev's database is missing for one poll, then it is back.
        hardware.state.lock().unwrap().devices[0].fs = None;
        assert_eq!(poller.tick(secs(2)), [Change::Probed(name("sda"))]);
        assert_eq!(control.cancelled(), None);
        assert_eq!(hardware.log(), ["snapshot", "list"]);
        assert!(matches!(
            rig.table.entries()[0].state,
            DeviceState::Unreadable { .. }
        ));

        hardware.state.lock().unwrap().devices[0].fs = Some(Filesystem::Exfat);
        hardware.clear_log();
        assert_eq!(poller.tick(secs(4)), [Change::Probed(name("sda"))]);
        assert_eq!(control.cancelled(), None);
        // Read through the import's own mount: no mount of its own.
        assert_eq!(hardware.log(), ["snapshot", "list"]);
        assert!(matches!(
            rig.table.entries()[0].state,
            DeviceState::Unregistered { .. }
        ));
        assert!(control.is_running());
    }

    #[test]
    fn another_card_swapped_in_under_a_running_import_cancels_it() {
        let rig = rig();
        let card = recorder_card();
        let hardware = rig.mounts.hardware();
        hardware.plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        let control = Arc::<ImportControl>::default();
        let mut poller = Poller::new(Arc::clone(&rig.mounts), rig.table.clone(), secs(2))
            .with_control(Arc::clone(&control));
        poller.tick(secs(0));

        // An import reads the card: it holds a lease and runs until it is told to stop.
        let _lease = rig
            .mounts
            .lease(&name("sda1"), Some(removable_media::DiskSeq::new(1)))
            .unwrap();
        let (running, running_rx) = std::sync::mpsc::channel();
        let import = {
            let control = Arc::clone(&control);
            std::thread::spawn(move || {
                let run = control.begin(&name("sda")).unwrap();
                running.send(()).unwrap();
                while control.cancelled().is_none() {
                    std::thread::yield_now();
                }
                drop(run);
            })
        };
        running_rx.recv().unwrap();

        // Another card goes into the reader: a new diskseq.
        let second = recorder_card();
        hardware.swap_card("sda", second.path(), 2);
        assert_eq!(poller.tick(secs(2)), [Change::MediumChanged(name("sda"))]);
        import.join().unwrap();
        assert_eq!(control.cancelled(), Some(Cancel::MediumChanged));
    }

    /// `sda1` plugged in with a recorder card, looked at as `observe` sees it.
    fn seen_after(change: impl FnOnce(&Arc<Mounts<FakeHardware>>)) -> Seen {
        let mounts = Arc::new(Mounts::new(FakeHardware::default()));
        let card = recorder_card();
        mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        change(&mounts);
        let device = mounts.hardware().state.lock().unwrap().devices[0].clone();
        observe(&mounts, &device)
    }

    #[test]
    fn a_medium_that_could_not_be_mounted_is_a_warning() {
        let seen = seen_after(|mounts| mounts.hardware().state.lock().unwrap().fail_mount = true);
        assert!(matches!(
            unreadable_report(&seen),
            Some(Report::Warn(UnreadableCause::Failed { .. }))
        ));
    }

    #[test]
    fn a_medium_waiting_for_a_busy_device_is_not_reported() {
        let held = std::cell::RefCell::new(None);
        let seen = seen_after(|mounts| {
            *held.borrow_mut() = Some(
                mounts
                    .lease(&name("sda1"), Some(removable_media::DiskSeq::new(1)))
                    .unwrap(),
            );
            // Another medium is in the device by now.
            mounts.hardware().state.lock().unwrap().devices[0].diskseq =
                Some(removable_media::DiskSeq::new(2));
        });
        assert!(seen.pending);
        assert_eq!(unreadable_report(&seen), None);
    }

    #[test]
    fn a_medium_udev_knows_no_filesystem_on_is_news_not_a_warning() {
        let seen =
            seen_after(|mounts| mounts.hardware().state.lock().unwrap().devices[0].fs = None);
        assert_eq!(unreadable_report(&seen), Some(Report::NoFilesystemYet));
    }

    #[test]
    fn a_medium_that_was_read_is_not_reported() {
        let seen = seen_after(|_| {});
        assert_eq!(unreadable_report(&seen), None);
    }

    #[test]
    fn a_card_that_is_taken_out_leaves_the_table() {
        let mut rig = rig();
        let card = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        rig.poller.tick(secs(0));
        rig.mounts.hardware().unplug("sda");
        rig.mounts.hardware().clear_log();
        assert_eq!(rig.poller.tick(secs(2)), [Change::Removed(name("sda"))]);
        assert_eq!(rig.table.entries(), []);
        // Removing needs no mount: the card is gone.
        assert_eq!(rig.mounts.hardware().log(), ["snapshot", "list"]);
    }

    #[test]
    fn two_readers_are_two_media_and_each_is_dropped_on_its_own() {
        let mut rig = rig();
        let first = recorder_card();
        let second = tempfile::tempdir().unwrap();
        let hardware = rig.mounts.hardware();
        hardware.plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            first.path(),
        );
        hardware.plug(
            "sdb",
            "sdb1",
            Some("DR-40X"),
            Filesystem::Exfat,
            second.path(),
        );
        rig.poller.tick(secs(0));
        let names: Vec<_> = rig
            .table
            .entries()
            .iter()
            .map(|e| e.device.to_string())
            .collect();
        assert_eq!(names, ["sda1", "sdb1"]);
        // Only the first has the recorder's layout: two cards, one label, told apart.
        let suggested: Vec<_> = rig
            .table
            .entries()
            .iter()
            .map(|e| {
                matches!(
                    e.state,
                    DeviceState::Unregistered {
                        suggestion: Some(_),
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(suggested, [true, false]);

        rig.mounts.hardware().unplug("sda");
        rig.poller.tick(secs(2));
        let names: Vec<_> = rig
            .table
            .entries()
            .iter()
            .map(|e| e.device.to_string())
            .collect();
        assert_eq!(names, ["sdb1"]);
    }

    #[test]
    fn a_list_that_fails_is_tried_again_at_the_next_poll() {
        let mut rig = rig();
        let card = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        rig.mounts.hardware().state.lock().unwrap().fail_list = true;
        assert_eq!(rig.poller.tick(secs(0)), []);
        assert_eq!(rig.table.entries(), []);

        rig.mounts.hardware().state.lock().unwrap().fail_list = false;
        assert_eq!(rig.poller.tick(secs(2)), [Change::Inserted(name("sda"))]);
        assert_eq!(rig.table.entries().len(), 1);
    }

    #[test]
    fn a_swapped_card_is_identified_again() {
        let mut rig = rig();
        let first = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            first.path(),
        );
        rig.poller.tick(secs(0));
        // Another card, same reader, same poll gap: a different size.
        let second = tempfile::tempdir().unwrap();
        {
            let mut state = rig.mounts.hardware().state.lock().unwrap();
            state.disks.get_mut(&name("sda")).unwrap().0 = 2000;
            state
                .cards
                .insert(name("sda1"), second.path().to_path_buf());
        }
        assert_eq!(
            rig.poller.tick(secs(2)),
            [Change::MediumChanged(name("sda"))]
        );
        let entries = rig.table.entries();
        assert_eq!(entries.len(), 1);
        assert!(matches!(
            entries[0].state,
            DeviceState::Unregistered {
                suggestion: None,
                ..
            }
        ));
    }

    #[test]
    fn a_card_of_the_same_size_swapped_between_polls_is_seen_by_its_diskseq() {
        let mut rig = rig();
        let first = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            first.path(),
        );
        rig.poller.tick(secs(0));
        let second = recorder_card();
        {
            let mut state = rig.mounts.hardware().state.lock().unwrap();
            state.disks.get_mut(&name("sda")).unwrap().2 = Some(removable_media::DiskSeq::new(2));
            state
                .cards
                .insert(name("sda1"), second.path().to_path_buf());
        }
        assert_eq!(
            rig.poller.tick(secs(2)),
            [Change::MediumChanged(name("sda"))]
        );
        assert_eq!(rig.table.entries().len(), 1);
    }

    #[test]
    fn a_card_swapped_under_a_lease_is_identified_once_the_lease_is_dropped() {
        let mut rig = rig();
        let first = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            first.path(),
        );
        rig.poller.tick(secs(0));
        // An import holds the first card; the card is swapped for another under it.
        let lease = rig
            .mounts
            .lease(&name("sda1"), Some(removable_media::DiskSeq::new(1)))
            .unwrap();
        let second = recorder_card();
        rig.mounts.hardware().swap_card("sda", second.path(), 2);
        rig.mounts.hardware().clear_log();
        assert_eq!(
            rig.poller.tick(secs(2)),
            [Change::MediumChanged(name("sda"))]
        );
        // Not mounted again, and not left as unreadable for good: it is waiting.
        assert_eq!(rig.mounts.hardware().log(), ["snapshot", "list"]);
        assert!(matches!(
            rig.table.entries()[0].state,
            DeviceState::Unreadable { .. }
        ));

        // Still held at the next poll: asked once more, nothing mounted, still waiting.
        rig.mounts.hardware().clear_log();
        assert_eq!(rig.poller.tick(secs(4)), []);
        assert_eq!(rig.mounts.hardware().log(), ["snapshot", "list"]);
        assert!(matches!(
            rig.table.entries()[0].state,
            DeviceState::Unreadable { .. }
        ));

        // The lease is dropped: the next poll, with no change event, identifies the new card.
        drop(lease);
        rig.mounts.hardware().clear_log();
        assert_eq!(rig.poller.tick(secs(6)), []);
        assert_eq!(
            rig.mounts.hardware().log(),
            ["snapshot", "list", "mount sda1", "unmount sda1"]
        );
        assert!(matches!(
            rig.table.entries()[0].state,
            DeviceState::Unregistered { .. }
        ));

        // Identified: nothing is retried any more.
        rig.mounts.hardware().clear_log();
        rig.poller.tick(secs(8));
        assert_eq!(rig.mounts.hardware().log(), ["snapshot"]);
    }

    #[test]
    fn a_card_that_goes_while_waiting_to_be_identified_is_not_asked_for_again() {
        let mut rig = rig();
        let first = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            first.path(),
        );
        rig.poller.tick(secs(0));
        let _lease = rig
            .mounts
            .lease(&name("sda1"), Some(removable_media::DiskSeq::new(1)))
            .unwrap();
        rig.mounts
            .hardware()
            .swap_card("sda", recorder_card().path(), 2);
        rig.poller.tick(secs(2));
        rig.mounts.hardware().unplug("sda");
        assert_eq!(rig.poller.tick(secs(4)), [Change::Removed(name("sda"))]);
        assert_eq!(rig.table.entries(), []);
        rig.mounts.hardware().clear_log();
        rig.poller.tick(secs(6));
        assert_eq!(rig.mounts.hardware().log(), ["snapshot"]);
    }

    #[test]
    fn a_failure_is_reported_once_until_it_ends() {
        let mut health = Health::default();
        assert!(health.failed(), "the first failure is reported");
        assert!(!health.failed());
        assert!(!health.failed());
        assert!(health.worked(), "the recovery is reported");
        assert!(!health.worked());
        assert!(health.failed(), "a new failure is reported again");
    }

    #[test]
    fn an_admin_service_that_stays_down_is_one_failure_not_one_per_poll() {
        let mut rig = rig();
        let card = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        rig.mounts.hardware().state.lock().unwrap().fail_list = true;
        for t in [0, 2, 4, 6] {
            rig.poller.tick(secs(t));
        }
        assert!(rig.poller.health.failing);
        rig.mounts.hardware().state.lock().unwrap().fail_list = false;
        rig.poller.tick(secs(8));
        assert!(!rig.poller.health.failing);
        assert_eq!(rig.table.entries().len(), 1);
    }

    #[test]
    fn what_an_earlier_run_left_mounted_is_unmounted_at_startup_and_nothing_else() {
        let mounts = Mounts::new(FakeHardware::default());
        let (first, second) = (recorder_card(), recorder_card());
        mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            first.path(),
        );
        mounts.hardware().plug(
            "sdb",
            "sdb1",
            Some("DR-40X"),
            Filesystem::Exfat,
            second.path(),
        );
        mounts.hardware().leave_mounted("sdb1");
        mounts.hardware().clear_log();
        unmount_leftovers(&mounts);
        assert_eq!(mounts.hardware().log(), ["list", "unmount sdb1"]);
    }

    #[test]
    fn the_system_clock_only_moves_forward() {
        let clock = SystemClock::new();
        let first = clock.now();
        assert!(clock.now() >= first);
    }
}
