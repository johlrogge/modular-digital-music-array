//! Registering a medium (ADR-039 §2.4, slice U2).
//!
//! One path for every medium that can be registered:
//!
//! 1. Find the one attached medium the user named.
//! 2. Take the id it already carries (adopt: nothing is written to the card), or make a new one
//!    and write it as the medium's marker (the only write to a card, through the admin
//!    service's `WriteMarker`).
//! 3. Write the registry, atomically.
//!
//! The marker is written before the registry. A crash in between leaves a marker no registration
//! points at: that medium is `Unregistered` with a marker, and registering it adopts the id. It
//! is never a conflict. (The other order would leave a registration no medium carries.)

use crate::hardware::{Hardware, Mounts, Written};
use crate::table::DeviceTable;
use chrono::{DateTime, Utc};
use device_registry::RegistryStore;
use std::sync::Arc;
use usb_protocol::{
    resolve, DeviceId, DeviceRef, DeviceState, DevicesError, DisplayName, Registration, Role,
    UnreadableCause,
};

/// Where new ids and the time of a registration come from, so that a test is deterministic.
pub trait Mint: Send + Sync {
    fn device_id(&self) -> DeviceId;
    fn now(&self) -> DateTime<Utc>;
}

/// The machine's: a random UUID and the clock.
pub struct SystemMint;

impl Mint for SystemMint {
    fn device_id(&self) -> DeviceId {
        DeviceId::new(uuid::Uuid::new_v4())
    }

    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// Registers media: the only writer of the registry.
pub struct Registrar<H> {
    mounts: Arc<Mounts<H>>,
    table: DeviceTable,
    store: RegistryStore,
    mint: Box<dyn Mint>,
}

impl<H: Hardware> Registrar<H> {
    pub fn new(
        mounts: Arc<Mounts<H>>,
        table: DeviceTable,
        store: RegistryStore,
        mint: Box<dyn Mint>,
    ) -> Self {
        Self {
            mounts,
            table,
            store,
            mint,
        }
    }

    /// Register the medium `device` names as a source of `role`, called `name` (its label, or
    /// its kernel name, if none is given). A medium already registered as `role` is answered
    /// with its registration and nothing is written.
    pub fn register(
        &self,
        device: &DeviceRef,
        role: Role,
        name: Option<DisplayName>,
    ) -> Result<Registration, DevicesError> {
        let entries = self.table.entries();
        let entry = resolve(&entries, device)?;
        // The medium that was looked at: every write, and every note of its marker, is for that
        // one, never for whatever is in the device by the time the request comes.
        let Some(diskseq) = self.table.diskseq(&entry.device) else {
            return Err(DevicesError::Unreadable {
                device: entry.device.clone(),
                cause: UnreadableCause::Failed {
                    message: "it reports no diskseq, so it cannot be told from another card"
                        .to_string(),
                },
            });
        };
        // The id to register, and whether the card has to be given it.
        let (id, write_marker) = match &entry.state {
            DeviceState::Registered { registration } if registration.role == role => {
                return Ok(registration.clone())
            }
            DeviceState::Registered { registration } => {
                return Err(DevicesError::AlreadyRegistered {
                    device: entry.device.clone(),
                    id: registration.id,
                    name: registration.name.clone(),
                    role: registration.role,
                })
            }
            DeviceState::Conflict { id } => {
                return Err(DevicesError::Conflict {
                    device: entry.device.clone(),
                    id: *id,
                })
            }
            DeviceState::Unreadable { cause } => {
                return Err(DevicesError::Unreadable {
                    device: entry.device.clone(),
                    cause: cause.clone(),
                })
            }
            DeviceState::Unregistered {
                marker: Some(id), ..
            } => (*id, false),
            DeviceState::Unregistered { marker: None, .. } => (self.mint.device_id(), true),
        };
        if write_marker {
            let written = self
                .mounts
                .write_marker(&entry.device, id, diskseq)
                .map_err(|e| DevicesError::MarkerNotWritten {
                    device: entry.device.clone(),
                    message: e.to_string(),
                })?;
            // The marker is on the card even if the card could not be unmounted afterwards:
            // that is not a failure to register, but it is worth saying.
            if let Written::LeftMounted { cause } = written {
                tracing::warn!(device = %entry.device, %cause, "marker written, card left mounted");
            }
        }
        // The card carries `id` from here on, whatever happens to the registry: a registration
        // that is tried again adopts it instead of writing another.
        self.table.note_marker(&entry.device, diskseq, id);
        let registration = Registration {
            id,
            name: name.unwrap_or_else(|| {
                entry
                    .fingerprint
                    .label
                    .as_ref()
                    .and_then(|label| label.as_str().parse().ok())
                    .unwrap_or_else(|| DisplayName::from(&entry.device))
            }),
            role,
            registered_at: self.mint.now(),
        };
        let registry = self.table.registry().with(registration.clone());
        self.store
            .save(&registry)
            .map_err(|e| DevicesError::RegistryNotSaved {
                message: e.to_string(),
            })?;
        self.table.set_registry(registry);
        tracing::info!(device = %entry.device, %id, %role, "registered");
        Ok(registration)
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// The id every registration is given in tests.
    pub const MINTED: &str = "67e55044-10b1-426f-9247-bb680e5fe0c8";

    /// A mint that always gives the same id and the same time.
    pub struct FixedMint;

    impl Mint for FixedMint {
        fn device_id(&self) -> DeviceId {
            MINTED.parse().unwrap()
        }

        fn now(&self) -> DateTime<Utc> {
            "2026-12-01T10:30:00Z".parse().unwrap()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{FixedMint, MINTED};
    use super::*;
    use crate::hardware::fake::FakeHardware;
    use crate::poller::Poller;
    use device_registry::{read_marker, Reading};
    use pretty_assertions::assert_eq;
    use removable_media::Filesystem;
    use std::fs;
    use std::path::Path;
    use std::time::Duration;

    /// The id a card of Joakim's already carries (a spike marker).
    const SPIKE: &str = "5b1ce000-0000-4000-8000-000020261201";

    struct Rig {
        mounts: Arc<Mounts<FakeHardware>>,
        table: DeviceTable,
        poller: Poller<FakeHardware>,
        registrar: Registrar<FakeHardware>,
        dir: tempfile::TempDir,
        ticks: u64,
    }

    fn rig() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let mounts = Arc::new(Mounts::new(FakeHardware::default()));
        let table = DeviceTable::default();
        Rig {
            poller: Poller::new(Arc::clone(&mounts), table.clone(), Duration::from_secs(2)),
            registrar: Registrar::new(
                Arc::clone(&mounts),
                table.clone(),
                RegistryStore::new(dir.path().join("registry.json")),
                Box::new(FixedMint),
            ),
            mounts,
            table,
            dir,
            ticks: 0,
        }
    }

    fn card(marker: Option<&str>) -> tempfile::TempDir {
        let card = tempfile::tempdir().unwrap();
        fs::create_dir(card.path().join("MUSIC")).unwrap();
        if let Some(id) = marker {
            fs::create_dir(card.path().join(".mdma")).unwrap();
            fs::write(
                card.path().join(device_registry::MARKER_PATH),
                format!(r#"{{"version":1,"device_id":"{id}"}}"#),
            )
            .unwrap();
        }
        card
    }

    fn reference(text: &str) -> DeviceRef {
        text.parse().unwrap()
    }

    impl Rig {
        fn plug(&self, disk: &str, partition: &str, label: Option<&str>, root: &Path) {
            self.mounts
                .hardware()
                .plug(disk, partition, label, Filesystem::Exfat, root);
        }

        /// Let the poller look at what changed.
        fn poll(&mut self) {
            self.ticks += 2;
            self.poller.tick(Duration::from_secs(self.ticks));
        }

        fn register(&self, device: &str) -> Result<Registration, DevicesError> {
            self.registrar
                .register(&reference(device), Role::Recordings, None)
        }

        fn writes(&self) -> Vec<String> {
            self.mounts
                .hardware()
                .log()
                .into_iter()
                .filter(|line| line.starts_with("write_marker"))
                .collect()
        }

        fn store(&self) -> RegistryStore {
            RegistryStore::new(self.dir.path().join("registry.json"))
        }

        fn lines(&self) -> Vec<String> {
            self.table.entries().iter().map(|e| e.summary()).collect()
        }
    }

    #[test]
    fn a_card_without_a_marker_gets_one_and_is_registered() {
        let mut rig = rig();
        let card = card(None);
        rig.plug("sda", "sda1", Some("DR-40X"), card.path());
        rig.poll();
        assert_eq!(
            rig.lines(),
            ["DR-40X (unregistered, suggested: recordings)"]
        );

        let registration = rig.register("DR-40X").unwrap();
        assert_eq!(registration.id, MINTED.parse().unwrap());
        assert_eq!(registration.name.as_str(), "DR-40X");
        assert_eq!(registration.role, Role::Recordings);
        // The card carries the marker, the registry the entry, and the list shows it at once.
        assert_eq!(read_marker(card.path()), Some(MINTED.parse().unwrap()));
        assert_eq!(rig.store().load().unwrap().len(), 1);
        assert_eq!(rig.lines(), ["Recordings: DR-40X (registered)"]);
        assert_eq!(rig.writes(), [format!("write_marker sda1 {MINTED}")]);
    }

    #[test]
    fn a_card_that_carries_a_valid_marker_is_adopted_and_never_written_to() {
        let mut rig = rig();
        let card = card(Some(SPIKE));
        rig.plug("sda", "sda1", Some("DR-40X"), card.path());
        rig.poll();
        rig.mounts.hardware().clear_log();

        let registration = rig.register("sda1").unwrap();
        assert_eq!(registration.id, SPIKE.parse().unwrap());
        // No write, and so no read-write mount: nothing at all was asked of the machine.
        assert_eq!(rig.mounts.hardware().log(), Vec::<String>::new());
        assert_eq!(read_marker(card.path()), Some(SPIKE.parse().unwrap()));
        assert_eq!(
            rig.store().load().unwrap().get(&SPIKE.parse().unwrap()),
            Some(&registration)
        );
        assert_eq!(rig.lines(), ["Recordings: DR-40X (registered)"]);
    }

    #[test]
    fn a_registration_is_still_there_after_an_unplug_and_a_replug_and_a_restart() {
        let mut rig = rig();
        let card = card(None);
        rig.plug("sda", "sda1", Some("DR-40X"), card.path());
        rig.poll();
        rig.register("DR-40X").unwrap();

        rig.mounts.hardware().unplug("sda");
        rig.poll();
        assert_eq!(rig.lines(), Vec::<String>::new());
        rig.plug("sda", "sda1", Some("DR-40X"), card.path());
        rig.poll();
        assert_eq!(rig.lines(), ["Recordings: DR-40X (registered)"]);

        // A service that starts again reads the registry from disk and finds the same.
        let restarted = DeviceTable::default();
        restarted.set_registry(rig.store().load().unwrap());
        let mut poller = Poller::new(
            Arc::clone(&rig.mounts),
            restarted.clone(),
            Duration::from_secs(2),
        );
        poller.tick(Duration::ZERO);
        let lines: Vec<_> = restarted.entries().iter().map(|e| e.summary()).collect();
        assert_eq!(lines, ["Recordings: DR-40X (registered)"]);
    }

    #[test]
    fn a_crash_between_the_marker_and_the_registry_leaves_a_marker_that_is_adopted_later() {
        let mut rig = rig();
        let card = card(None);
        rig.plug("sda", "sda1", Some("DR-40X"), card.path());
        rig.poll();
        // The registry cannot be written: the marker already is by then.
        let missing = rig.dir.path().join("not-there/registry.json");
        let broken = Registrar::new(
            Arc::clone(&rig.mounts),
            rig.table.clone(),
            RegistryStore::new(missing),
            Box::new(FixedMint),
        );
        let error = broken
            .register(&reference("sda1"), Role::Recordings, None)
            .unwrap_err();
        assert!(
            matches!(error, DevicesError::RegistryNotSaved { .. }),
            "{error}"
        );
        assert_eq!(read_marker(card.path()), Some(MINTED.parse().unwrap()));
        assert!(rig.store().load().unwrap().is_empty());
        assert_eq!(rig.writes().len(), 1);

        // The card goes out and comes back: a marker no registration points at. Not a conflict.
        rig.mounts.hardware().unplug("sda");
        rig.poll();
        rig.plug("sda", "sda1", Some("DR-40X"), card.path());
        rig.poll();
        let [entry] = &rig.table.entries()[..] else {
            panic!("one medium");
        };
        assert!(
            matches!(
                entry.state,
                DeviceState::Unregistered { marker: Some(id), .. } if id == MINTED.parse().unwrap()
            ),
            "{:?}",
            entry.state
        );

        // Registered then, it adopts the marker: the card is not written to again.
        let registration = rig.register("sda1").unwrap();
        assert_eq!(registration.id, MINTED.parse().unwrap());
        assert_eq!(rig.writes().len(), 1);
        assert_eq!(rig.lines(), ["Recordings: DR-40X (registered)"]);
    }

    #[test]
    fn a_registration_that_is_tried_again_after_a_failed_save_adopts_without_replugging() {
        let mut rig = rig();
        let card = card(None);
        rig.plug("sda", "sda1", Some("DR-40X"), card.path());
        rig.poll();
        let broken = Registrar::new(
            Arc::clone(&rig.mounts),
            rig.table.clone(),
            RegistryStore::new(rig.dir.path().join("not-there/registry.json")),
            Box::new(FixedMint),
        );
        assert!(broken
            .register(&reference("sda1"), Role::Recordings, None)
            .is_err());
        rig.register("sda1").unwrap();
        assert_eq!(rig.writes().len(), 1, "one marker, adopted the second time");
    }

    #[test]
    fn registering_a_registered_medium_again_changes_nothing() {
        let mut rig = rig();
        let card = card(None);
        rig.plug("sda", "sda1", Some("DR-40X"), card.path());
        rig.poll();
        let first = rig.register("sda1").unwrap();
        rig.mounts.hardware().clear_log();
        let again = rig
            .registrar
            .register(
                &reference("sda1"),
                Role::Recordings,
                Some("Another name".parse().unwrap()),
            )
            .unwrap();
        assert_eq!(again, first);
        assert_eq!(rig.mounts.hardware().log(), Vec::<String>::new());
        assert_eq!(rig.store().load().unwrap().len(), 1);
    }

    #[test]
    fn the_name_is_the_one_given_else_the_label_else_the_kernel_name() {
        let mut rig = rig();
        let (first, second, third) = (card(None), card(None), card(None));
        rig.plug("sda", "sda1", Some("DR-40X"), first.path());
        rig.plug("sdb", "sdb1", Some("MUSIC"), second.path());
        rig.plug("sdc", "sdc1", None, third.path());
        rig.poll();
        let named = rig
            .registrar
            .register(
                &reference("sda1"),
                Role::Recordings,
                Some("Booth recorder".parse().unwrap()),
            )
            .unwrap();
        assert_eq!(named.name.as_str(), "Booth recorder");
        assert_eq!(rig.register("sdb1").unwrap().name.as_str(), "MUSIC");
        assert_eq!(rig.register("sdc1").unwrap().name.as_str(), "sdc1");
    }

    #[test]
    fn a_label_that_is_not_a_good_name_is_not_made_one() {
        let mut rig = rig();
        let card = card(None);
        rig.plug("sda", "sda1", Some(" padded "), card.path());
        rig.poll();
        assert_eq!(rig.register("sda1").unwrap().name.as_str(), "sda1");
    }

    #[test]
    fn two_media_with_one_marker_are_a_conflict_and_neither_is_registered() {
        let mut rig = rig();
        let (first, clone) = (card(Some(SPIKE)), card(Some(SPIKE)));
        rig.plug("sda", "sda1", Some("DR-40X"), first.path());
        rig.plug("sdb", "sdb1", Some("DR-40X"), clone.path());
        rig.poll();
        rig.mounts.hardware().clear_log();
        let error = rig.register("sda1").unwrap_err();
        assert_eq!(
            error,
            DevicesError::Conflict {
                device: removable_media::KernelName::new("sda1").unwrap(),
                id: SPIKE.parse().unwrap()
            }
        );
        assert_eq!(rig.mounts.hardware().log(), Vec::<String>::new());
        assert!(rig.store().load().unwrap().is_empty());
    }

    #[test]
    fn a_medium_that_cannot_be_read_or_is_not_there_is_not_registered() {
        let mut rig = rig();
        let card = card(None);
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("BACKUP"),
            Filesystem::Other("ntfs".into()),
            card.path(),
        );
        rig.poll();
        let error = rig.register("sda1").unwrap_err();
        assert!(
            matches!(
                error,
                DevicesError::Unreadable {
                    cause: UnreadableCause::UnsupportedFilesystem { .. },
                    ..
                }
            ),
            "{error}"
        );
        assert!(matches!(
            rig.register("nothing").unwrap_err(),
            DevicesError::NotFound { .. }
        ));
        assert_eq!(rig.writes(), Vec::<String>::new());
    }

    #[test]
    fn a_label_two_cards_share_is_ambiguous_and_nothing_is_written() {
        let mut rig = rig();
        let (first, second) = (card(None), card(None));
        rig.plug("sda", "sda1", Some("DR-40X"), first.path());
        rig.plug("sdb", "sdb1", Some("DR-40X"), second.path());
        rig.poll();
        assert!(matches!(
            rig.register("DR-40X").unwrap_err(),
            DevicesError::Ambiguous { .. }
        ));
        assert_eq!(rig.writes(), Vec::<String>::new());
        // The kernel name picks one.
        assert!(rig.register("sdb1").is_ok());
        assert_eq!(rig.writes().len(), 1);
    }

    #[test]
    fn a_card_that_cannot_be_written_is_not_registered() {
        let mut rig = rig();
        let card = card(None);
        rig.plug("sda", "sda1", Some("DR-40X"), card.path());
        rig.poll();
        rig.mounts.hardware().state.lock().unwrap().fail_write = true;
        let error = rig.register("sda1").unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot write the marker to sda1: failed to mount sda1: read-only"
        );
        assert!(rig.store().load().unwrap().is_empty());
        assert_eq!(read_marker(card.path()), None);
        assert_eq!(
            rig.lines(),
            ["DR-40X (unregistered, suggested: recordings)"]
        );
        // The card is still as it was seen: nothing is noted for it.
        assert!(matches!(
            rig.table
                .reading(&removable_media::KernelName::new("sda1").unwrap()),
            Some(Reading::Read { marker: None, .. })
        ));
    }

    #[test]
    fn the_system_mint_makes_distinct_ids_and_tells_the_time() {
        let mint = SystemMint;
        assert_ne!(mint.device_id(), mint.device_id());
    }

    #[test]
    fn a_card_swapped_after_the_poll_and_before_register_gets_no_marker() {
        let mut rig = rig();
        let listed = card(None);
        rig.plug("sda", "sda1", Some("DR-40X"), listed.path());
        rig.poll();
        // Somebody else's card goes into the reader after the list, before the registration.
        let stranger = card(None);
        rig.mounts.hardware().swap_card("sda", stranger.path(), 2);
        let error = rig.register("sda1").unwrap_err();
        assert_eq!(
            error,
            DevicesError::MarkerNotWritten {
                device: removable_media::KernelName::new("sda1").unwrap(),
                message: "the medium in sda1 is not the one that was listed; list again".into(),
            }
        );
        assert_eq!(read_marker(stranger.path()), None);
        assert_eq!(read_marker(listed.path()), None);
        assert!(rig.store().load().unwrap().is_empty());
        // Not noted for the card that is in there now either: it is looked at again.
        assert_eq!(
            rig.lines(),
            ["DR-40X (unregistered, suggested: recordings)"]
        );
        // Once the poll has seen the new card, it registers like any other.
        rig.poll();
        rig.poll();
        assert!(rig.register("sda1").is_ok());
        assert_eq!(read_marker(stranger.path()), Some(MINTED.parse().unwrap()));
    }

    #[test]
    fn a_medium_that_reports_no_diskseq_is_not_registered() {
        let mut rig = rig();
        let card = card(None);
        rig.plug("sda", "sda1", Some("DR-40X"), card.path());
        rig.mounts.hardware().state.lock().unwrap().devices[0].diskseq = None;
        rig.poll();
        let error = rig.register("sda1").unwrap_err();
        assert_eq!(
            error.to_string(),
            "sda1 cannot be registered: it reports no diskseq, so it cannot be told from another card"
        );
        assert_eq!(rig.writes(), Vec::<String>::new());
    }

    #[test]
    fn a_card_that_was_written_but_could_not_be_unmounted_is_registered_all_the_same() {
        let mut rig = rig();
        let card = card(None);
        rig.plug("sda", "sda1", Some("DR-40X"), card.path());
        rig.poll();
        rig.mounts.hardware().state.lock().unwrap().fail_unmount = true;
        let registration = rig.register("sda1").unwrap();
        assert_eq!(registration.id, MINTED.parse().unwrap());
        assert_eq!(read_marker(card.path()), Some(MINTED.parse().unwrap()));
        assert_eq!(rig.store().load().unwrap().len(), 1);
        assert_eq!(rig.lines(), ["Recordings: DR-40X (registered)"]);
    }
}
