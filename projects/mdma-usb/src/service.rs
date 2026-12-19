//! What mdma-usb answers (ADR-039 §13, slices U1, R1 and U2): it describes itself, lists the
//! attached media, shows what a recorder's card holds (read-only) and registers a medium.

use crate::drive_import::partition::named;
use crate::drive_import::DriveImporter;
use crate::handlers::RecordingsHandlers;
use crate::hardware::{Hardware, MountError, Mounts};
use crate::import::control::{Cancel, ImportControl, CANCEL_WAIT};
use crate::register::{Mint, Registrar};
use crate::table::DeviceTable;
use device_registry::{Reading, RegistryStore};
use recorder_import::list_card;
use removable_media::KernelName;
use source_protocol::{
    Capability, DevicesRequest, DevicesResponse, LayerName, SourceDescription, SourceError,
    SourceName, SourceRequest, SourceResponse, DESCRIBE_PROTO,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use usb_protocol::{
    resolve, DeviceDetail, DeviceEntry, DeviceRef, DeviceState, DeviceStatus, DevicesError,
    PowerOutcome, RoleSuggestion,
};

/// What this service answers to `Describe`: the source `usb`, which writes the `recordings`
/// layer, lists devices, imports a recorder's card and imports the music of a drive.
pub fn description() -> SourceDescription {
    SourceDescription {
        name: SourceName::new("usb").expect("'usb' is a valid source name"),
        version: env!("CARGO_PKG_VERSION").to_string(),
        proto: DESCRIBE_PROTO,
        capabilities: [
            Capability::Devices,
            Capability::Recordings,
            Capability::Import,
        ]
        .into(),
        writes: [LayerName::Recordings].into(),
        config: None,
    }
}

/// The service: the attached media the poll thread keeps current, and the way to look at one.
///
/// It needs no time zone: a card's times are the recorder's wall-clock readings and are listed
/// as such (`recorder_import::RecorderTime`). A zone is for the edge that wants an instant.
pub struct UsbService<H: Hardware> {
    mounts: Arc<Mounts<H>>,
    table: DeviceTable,
    registrar: Registrar<H>,
    recordings: RecordingsHandlers<H>,
    drive_imports: DriveImporter<H>,
    /// The import of a recorder's card: an eject stops it if it reads the medium.
    control: Arc<ImportControl>,
    /// How long an eject waits for a job on the medium to let go of it.
    eject_wait: Duration,
}

impl<H: Hardware + 'static> UsbService<H> {
    pub fn new(
        mounts: Arc<Mounts<H>>,
        table: DeviceTable,
        store: RegistryStore,
        mint: Arc<dyn Mint>,
        recordings: RecordingsHandlers<H>,
        drive_imports: DriveImporter<H>,
        control: Arc<ImportControl>,
    ) -> Self {
        Self {
            registrar: Registrar::new(Arc::clone(&mounts), table.clone(), store, mint),
            mounts,
            table,
            recordings,
            drive_imports,
            control,
            eject_wait: CANCEL_WAIT,
        }
    }

    /// Wait this long, not the default, for a job to let go of a medium that is ejected.
    #[cfg(test)]
    fn with_eject_wait(mut self, wait: Duration) -> Self {
        self.eject_wait = wait;
        self
    }

    /// Make a medium (or every partition of a drive) safe to unplug: stop what runs on it, let go
    /// of every mount, flush and unmount (ADR-039 §1). A job that does not stop in time is `Busy`,
    /// and nothing is unmounted under it. The whole eject has one budget of waiting
    /// (`eject_wait`), whatever the number of partitions and jobs.
    fn eject(&self, device: &DeviceRef) -> DevicesResponse {
        let entries = self.table.entries();
        let named = match named(&entries, |d| self.table.disk_of(d), device) {
            Ok(named) => named,
            Err(error) => return DevicesResponse::Error { error },
        };
        let deadline = Instant::now() + self.eject_wait;
        let left = || deadline.saturating_duration_since(Instant::now());
        let mut unmounted = 0;
        for entry in &named.partitions {
            let name = &entry.device;
            let busy = |what: &str| DevicesResponse::Error {
                error: DevicesError::Busy {
                    device: name.clone(),
                    what: what.to_string(),
                },
            };
            if let Some(disk) = self.table.disk_of(name) {
                if !self.control.cancel_and_wait(&disk, Cancel::Stop, left()) {
                    return busy("an import of a recorder's card");
                }
            }
            if !self.drive_imports.release_device(name, left()) {
                return busy("an import of a drive");
            }
            match self.mounts.eject(name, self.table.diskseq(name)) {
                Ok(was_mounted) => unmounted += usize::from(was_mounted),
                Err(MountError::Leased { .. }) => return busy("a read of the medium"),
                Err(MountError::Hardware(e)) if e.is_busy() => {
                    return busy("something that still uses the medium")
                }
                Err(e) => {
                    return DevicesResponse::Error {
                        error: DevicesError::EjectFailed {
                            device: name.clone(),
                            message: e.to_string(),
                        },
                    }
                }
            }
        }
        // Every partition is unmounted, and `Mounts::eject` has let go of its lock: the power-off
        // runs outside it on purpose. It is slow (the kernel syncs and disconnects), and nothing
        // can start a lease meanwhile: the media are in the ejected set, which `lease` refuses.
        let power = self.power_off(&entries, &named.partitions);
        tracing::info!(
            device = %named.device,
            label = %named.name,
            unmounted,
            ?power,
            "ejected"
        );
        DevicesResponse::Ejected {
            device: named.device,
            name: named.name,
            power,
        }
    }

    /// Power the drive of `partitions` off, now that all of them are unmounted, if they are the
    /// whole drive: ejecting one of several partitions leaves the drive on (no call, no
    /// warning). A failure is a warning and `Failed`: the medium is unmounted and safe to unplug
    /// all the same. A powered-off drive disappears from the system, and the poller then drops it
    /// from the table. Why a drive was left on is logged once, with the eject.
    fn power_off(&self, entries: &[DeviceEntry], partitions: &[DeviceEntry]) -> PowerOutcome {
        let skipped = |reason: &str| PowerOutcome::Skipped {
            reason: reason.to_string(),
        };
        let Some(first) = partitions.first() else {
            return PowerOutcome::Failed;
        };
        let Some(disk) = self.table.disk_of(&first.device) else {
            return PowerOutcome::Failed;
        };
        let whole_drive = entries
            .iter()
            .filter(|entry| self.table.disk_of(&entry.device).as_ref() == Some(&disk))
            .all(|entry| partitions.iter().any(|p| p.device == entry.device));
        if !whole_drive {
            return skipped("other partitions of the drive are still attached");
        }
        let Some(diskseq) = self.table.diskseq(&first.device) else {
            return skipped("the kernel reports no medium number for the drive");
        };
        match self.mounts.hardware().power_off(&disk, diskseq) {
            Ok(outcome) => outcome,
            Err(e) => {
                tracing::warn!(%disk, error = %e, "ejected, but could not power the drive off");
                PowerOutcome::Failed
            }
        }
    }

    /// The answer to one raw request. Every request gets one: on a REP socket a message without
    /// a reply stalls the gateway until its timeout.
    pub fn answer(&self, request: &[u8]) -> SourceResponse {
        let request: SourceRequest = match serde_json::from_slice(request) {
            Ok(request) => request,
            Err(e) => {
                return SourceResponse::Error(SourceError::unsupported(format!(
                    "unparseable request: {e}"
                )))
            }
        };
        let description = description();
        if !description.allows(&request) {
            return SourceResponse::Error(SourceError::unsupported(format!(
                "{:?}",
                request.kind()
            )));
        }
        match request {
            SourceRequest::Ping => SourceResponse::Pong,
            SourceRequest::Describe => SourceResponse::Description(description),
            SourceRequest::Devices(request) => SourceResponse::Devices(self.devices(request)),
            SourceRequest::Recordings(request) => {
                SourceResponse::Recordings(self.recordings.handle(request))
            }
            SourceRequest::Import(request) => {
                SourceResponse::Import(self.drive_imports.handle(request))
            }
            // Allowed by a capability this service does not have.
            other => SourceResponse::Error(SourceError::unsupported(format!("{:?}", other.kind()))),
        }
    }

    /// The attached media as listed to a client: the table's entries, each saying whether its
    /// medium was ejected (and so is safe to unplug).
    fn listed(&self) -> Vec<DeviceEntry> {
        let mut entries = self.table.entries();
        for entry in &mut entries {
            entry.ejected = self
                .mounts
                .is_ejected(&entry.device, self.table.diskseq(&entry.device));
        }
        entries
    }

    fn devices(&self, request: DevicesRequest) -> DevicesResponse {
        match request {
            DevicesRequest::ListDevices => DevicesResponse::Devices {
                devices: self.listed(),
            },
            DevicesRequest::GetDeviceStatus { device } => {
                let entries = self.listed();
                match resolve(&entries, &device) {
                    Ok(entry) => DevicesResponse::DeviceStatus {
                        status: DeviceStatus {
                            detail: self.detail(&entry.device, &entry.state),
                            entry: entry.clone(),
                        },
                    },
                    Err(error) => DevicesResponse::Error { error },
                }
            }
            DevicesRequest::Eject { device } => self.eject(&device),
            DevicesRequest::Register { device, role, name } => {
                match self.registrar.register(&device, role, name) {
                    Ok(registration) => DevicesResponse::Registered { registration },
                    Err(error) => DevicesResponse::Error { error },
                }
            }
        }
    }

    /// What a medium holds, where what was seen of it suggests how to look: a recorder's card is
    /// mounted read-only, its chunk headers read and its takes joined into recordings. Looking is
    /// not acting, so it is done for a registered medium too; not for a conflict or a medium that
    /// could not be read.
    fn detail(&self, device: &KernelName, state: &DeviceState) -> DeviceDetail {
        if matches!(
            state,
            DeviceState::Conflict { .. } | DeviceState::Unreadable { .. }
        ) {
            return DeviceDetail::None;
        }
        let Some(Reading::Read {
            suggestion: Some(RoleSuggestion::Recordings { profile }),
            ..
        }) = self.table.reading(device)
        else {
            return DeviceDetail::None;
        };
        let listed = self
            .mounts
            .with_mounted(device, self.table.diskseq(device), |root| {
                list_card(root, profile)
            });
        match listed {
            Ok(Ok(listing)) => DeviceDetail::Recordings { listing },
            Ok(Err(e)) => DeviceDetail::ListingFailed {
                message: format!("cannot read the card: {e}"),
            },
            Err(e) => DeviceDetail::ListingFailed {
                message: e.to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bin::RecordingBin;
    use crate::drive_import::library::fake::FakeImportLibrary;
    use crate::exclusion::JobSlot;
    use crate::hardware::fake::FakeHardware;
    use crate::import::control::ImportControl;
    use crate::import::library::fake::FakeLibrary;
    use crate::import::testing::roomy_store;
    use crate::import::worker::ImportSupervisor;
    use crate::import::{Importer, StoreFactory};
    use crate::metadata::MetadataWriter;
    use crate::poller::Poller;
    use crate::register::testing::FixedMint;
    use crate::render::worker::RenderSupervisor;
    use crate::render::RenderJob;
    use cover_store::CoverStore;
    use pretty_assertions::assert_eq;
    use recorder_import::riff::testing::{take, DR40X_FORMAT};
    use recorder_import::RecorderProfile;
    use recordings_facts::TakeLayout;
    use recordings_protocol::{ImportError, ImportStatus, RecordingsRequest, RecordingsResponse};
    use removable_media::Filesystem;
    use source_protocol::{RequestKind, SourceError};
    use std::fs::{self, File};
    use std::time::{Duration, UNIX_EPOCH};
    use usb_protocol::DeviceRef;

    fn reference(text: &str) -> DeviceRef {
        text.parse().unwrap()
    }

    struct Rig {
        service: UsbService<FakeHardware>,
        mounts: Arc<Mounts<FakeHardware>>,
        table: DeviceTable,
        control: Arc<ImportControl>,
        slot: Arc<JobSlot>,
        library: Arc<FakeLibrary>,
        registry_dir: tempfile::TempDir,
        _recordings_dir: tempfile::TempDir,
    }

    fn rig() -> Rig {
        rig_with_store(|root| roomy_store(root.join("recordings"), None))
    }

    /// A rig whose take store opens as `open_store` says, given a directory of its own.
    fn rig_with_store(open_store: impl FnOnce(&std::path::Path) -> StoreFactory) -> Rig {
        let mounts = Arc::new(Mounts::new(FakeHardware::default()));
        let table = DeviceTable::default();
        let registry_dir = tempfile::tempdir().unwrap();
        let recordings_dir = tempfile::tempdir().unwrap();
        let mint = Arc::<FixedMint>::default();
        let control = Arc::<ImportControl>::default();
        let slot = Arc::<JobSlot>::default();
        let library = Arc::new(FakeLibrary::new());
        let importer = Arc::new(Importer::new(
            Arc::clone(&mounts),
            table.clone(),
            open_store(recordings_dir.path()),
            library.clone(),
            mint.clone(),
        ));
        let adopts = Arc::new(crate::adopt::worker::AdoptSupervisor::new(
            Arc::new(crate::adopt::Adopter::new(
                recordings_dir.path().join("spool"),
                recordings_dir.path().join("inputs.json"),
                roomy_store(recordings_dir.path().join("recordings"), None),
                library.clone(),
                mint.clone(),
            )),
            Arc::clone(&slot),
        ));
        Rig {
            service: UsbService::new(
                Arc::clone(&mounts),
                table.clone(),
                RegistryStore::new(registry_dir.path().join("registry.json")),
                mint,
                RecordingsHandlers {
                    adopts,
                    imports: ImportSupervisor::new(
                        importer,
                        table.clone(),
                        Arc::clone(&control),
                        Arc::clone(&slot),
                    ),
                    metadata: MetadataWriter::new(
                        library.clone(),
                        CoverStore::under_music(recordings_dir.path()),
                    ),
                    bin: RecordingBin::new(
                        library.clone(),
                        TakeLayout::new(recordings_dir.path()),
                        Arc::clone(&slot),
                    ),
                    renders: RenderSupervisor::new(
                        Arc::new(RenderJob::new(
                            library.clone(),
                            TakeLayout::new(recordings_dir.path()),
                            CoverStore::under_music(recordings_dir.path()),
                            crate::render::testing::quiet(),
                        )),
                        Arc::clone(&slot),
                    ),
                },
                DriveImporter::new(
                    Arc::clone(&mounts),
                    table.clone(),
                    Arc::new(FakeImportLibrary::default()),
                    Arc::clone(&slot),
                    recordings_dir.path().join("inbox"),
                    None,
                ),
                Arc::clone(&control),
            )
            .with_eject_wait(Duration::from_millis(200)),
            mounts,
            table,
            control,
            slot,
            library,
            registry_dir,
            _recordings_dir: recordings_dir,
        }
    }

    impl Rig {
        fn ask(&self, request: &SourceRequest) -> SourceResponse {
            self.service.answer(&serde_json::to_vec(request).unwrap())
        }

        fn devices(&self, request: DevicesRequest) -> DevicesResponse {
            match self.ask(&SourceRequest::Devices(request)) {
                SourceResponse::Devices(response) => response,
                other => panic!("expected Devices, got {other:?}"),
            }
        }

        /// Let the poller find what is plugged in.
        fn poll(&self) {
            let mut poller = Poller::new(
                Arc::clone(&self.mounts),
                self.table.clone(),
                Duration::from_secs(2),
            );
            poller.tick(Duration::ZERO);
        }
    }

    fn write_take(card: &std::path::Path, name: &str, audio: usize, mtime: u64) {
        let path = card.join("MUSIC").join(name);
        fs::write(&path, take(DR40X_FORMAT, audio).build()).unwrap();
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(mtime))
            .unwrap();
    }

    fn recorder_card() -> tempfile::TempDir {
        let card = tempfile::tempdir().unwrap();
        fs::create_dir(card.path().join("MUSIC")).unwrap();
        write_take(card.path(), "260314_0098.wav", 576, 1_773_529_896);
        write_take(card.path(), "260320_0106.wav", 576, 1_774_035_266);
        card
    }

    #[test]
    fn it_describes_itself_as_the_usb_source_with_devices_and_recordings() {
        let rig = rig();
        let SourceResponse::Description(d) = rig.ask(&SourceRequest::Describe) else {
            panic!("expected a Description");
        };
        assert_eq!(d.name.as_str(), "usb");
        assert_eq!(d.proto, DESCRIBE_PROTO);
        assert_eq!(d.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(d.writes, [LayerName::Recordings].into());
        assert_eq!(
            d.capabilities,
            [
                Capability::Devices,
                Capability::Recordings,
                Capability::Import
            ]
            .into()
        );
        assert!(d.config.is_none());
        assert_eq!(d, description());
    }

    #[test]
    fn it_answers_ping() {
        assert!(matches!(
            rig().ask(&SourceRequest::Ping),
            SourceResponse::Pong
        ));
    }

    #[test]
    fn a_request_outside_its_capabilities_is_unsupported() {
        let rig = rig();
        for request in [
            SourceRequest::Sync,
            SourceRequest::GetConfig,
            SourceRequest::ListPlaylists,
        ] {
            assert!(
                matches!(
                    rig.ask(&request),
                    SourceResponse::Error(SourceError::Unsupported { .. })
                ),
                "{request:?}"
            );
        }
        assert!(!description().allows(&SourceRequest::Sync));
        assert!(description().allows_kind(RequestKind::Describe));
        assert!(description().allows_kind(RequestKind::Devices));
        assert!(description().allows_kind(RequestKind::Recordings));
        assert!(description().allows_kind(RequestKind::Import));
        assert!(!description().capabilities.contains(&Capability::Config));
    }

    fn eject(rig: &Rig, typed: &str) -> DevicesResponse {
        rig.devices(DevicesRequest::Eject {
            device: reference(typed),
        })
    }

    fn plugged_card(rig: &Rig) -> tempfile::TempDir {
        let card = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        rig.poll();
        card
    }

    #[test]
    fn an_eject_of_a_mounted_medium_unmounts_it_and_says_it_is_safe_to_unplug() {
        let rig = rig();
        let _card = plugged_card(&rig);
        rig.mounts.hardware().leave_mounted("sda1");
        rig.mounts.hardware().clear_log();
        assert_eq!(
            eject(&rig, "DR-40X"),
            DevicesResponse::Ejected {
                device: KernelName::new("sda1").unwrap(),
                name: "DR-40X".into(),
                power: PowerOutcome::Done
            }
        );
        // Unmounted first, and only then is the drive powered off (the disk, not the partition,
        // and the medium that was ejected).
        assert_eq!(
            rig.mounts.hardware().log(),
            ["list", "unmount sda1", "power_off sda 1"]
        );
    }

    #[test]
    fn an_eject_of_one_partition_of_a_drive_with_two_leaves_the_drive_on_without_a_call() {
        let rig = rig();
        let _card = plugged_card(&rig);
        // A second partition on the same drive.
        {
            let mut state = rig.mounts.hardware().state.lock().unwrap();
            let name = |t: &str| KernelName::new(t).unwrap();
            let mut second = state.devices[0].clone();
            second.device = name("sda2");
            second.label = Some(removable_media::VolumeLabel::new("OTHER"));
            state.devices.push(second);
            state
                .disks
                .get_mut(&name("sda"))
                .unwrap()
                .1
                .push(name("sda2"));
            state.cards.insert(name("sda2"), _card.path().to_path_buf());
        }
        rig.poll();
        rig.mounts.hardware().clear_log();
        let DevicesResponse::Ejected { power, .. } = eject(&rig, "DR-40X") else {
            panic!("expected Ejected");
        };
        assert!(matches!(power, PowerOutcome::Skipped { .. }), "{power:?}");
        assert!(
            !rig.mounts
                .hardware()
                .log()
                .iter()
                .any(|l| l.starts_with("power_off")),
            "{:?}",
            rig.mounts.hardware().log()
        );
        // Both together, the drive is powered off.
        let DevicesResponse::Ejected { power, .. } = eject(&rig, "sda") else {
            panic!("expected Ejected");
        };
        assert_eq!(power, PowerOutcome::Done);
    }

    #[test]
    fn a_drive_the_admin_service_leaves_on_the_bus_is_ejected_and_says_why_it_was_skipped() {
        let rig = rig();
        let _card = plugged_card(&rig);
        rig.mounts.hardware().state.lock().unwrap().skip_power_off =
            Some("sda is a card reader".into());
        assert_eq!(
            eject(&rig, "sda1"),
            DevicesResponse::Ejected {
                device: KernelName::new("sda1").unwrap(),
                name: "DR-40X".into(),
                power: PowerOutcome::Skipped {
                    reason: "sda is a card reader".into()
                }
            }
        );
    }

    #[test]
    fn a_drive_with_no_medium_number_is_ejected_without_a_power_off_call_and_says_why() {
        let rig = rig();
        let card = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        {
            let mut state = rig.mounts.hardware().state.lock().unwrap();
            for (_, _, seq) in state.disks.values_mut() {
                *seq = None;
            }
            for device in state.devices.iter_mut() {
                device.diskseq = None;
            }
        }
        rig.poll();
        rig.mounts.hardware().clear_log();
        let DevicesResponse::Ejected { power, .. } = eject(&rig, "DR-40X") else {
            panic!("expected Ejected");
        };
        assert_eq!(
            power,
            PowerOutcome::Skipped {
                reason: "the kernel reports no medium number for the drive".into()
            }
        );
        assert!(
            !rig.mounts
                .hardware()
                .log()
                .iter()
                .any(|l| l.starts_with("power_off")),
            "{:?}",
            rig.mounts.hardware().log()
        );
    }

    #[test]
    fn an_eject_that_cannot_ask_the_admin_service_fails_with_its_words_and_powers_nothing_off() {
        let rig = rig();
        let _card = plugged_card(&rig);
        rig.mounts.hardware().state.lock().unwrap().fail_list = true;
        rig.mounts.hardware().clear_log();
        assert_eq!(
            eject(&rig, "DR-40X"),
            DevicesResponse::Error {
                error: DevicesError::EjectFailed {
                    device: KernelName::new("sda1").unwrap(),
                    message: "admin is down".into()
                }
            }
        );
        assert_eq!(rig.mounts.hardware().log(), ["list"]);
    }

    #[test]
    fn an_eject_whose_power_off_fails_is_still_an_eject_and_says_it_was_not_powered_off() {
        let rig = rig();
        let _card = plugged_card(&rig);
        rig.mounts.hardware().leave_mounted("sda1");
        rig.mounts.hardware().state.lock().unwrap().fail_power_off = true;
        assert_eq!(
            eject(&rig, "DR-40X"),
            DevicesResponse::Ejected {
                device: KernelName::new("sda1").unwrap(),
                name: "DR-40X".into(),
                power: PowerOutcome::Failed
            }
        );
        // It was unmounted, and it is still ejected: not mounted again.
        assert_eq!(
            rig.mounts.hardware().log().last().map(String::as_str),
            Some("power_off sda 1")
        );
        let sda1 = KernelName::new("sda1").unwrap();
        assert!(matches!(
            rig.mounts.lease(&sda1, rig.table.diskseq(&sda1)).err(),
            Some(MountError::Ejected { .. })
        ));
    }

    #[test]
    fn a_drive_that_is_powered_off_vanishes_cleanly_and_comes_back_when_plugged_in_again() {
        let rig = rig();
        let card = plugged_card(&rig);
        let sda1 = KernelName::new("sda1").unwrap();
        let seq = rig.table.diskseq(&sda1);
        // One poller for the whole story, as the service has: it remembers what it saw.
        let mut poller = Poller::new(
            Arc::clone(&rig.mounts),
            rig.table.clone(),
            Duration::from_secs(2),
        );
        poller.tick(Duration::ZERO);
        assert!(matches!(
            eject(&rig, "sda1"),
            DevicesResponse::Ejected {
                power: PowerOutcome::Done,
                ..
            }
        ));
        // The kernel takes the device away after the write: the poller sees it go.
        rig.mounts.hardware().unplug("sda");
        poller.tick(Duration::from_secs(2));
        assert_eq!(rig.table.entries(), vec![]);
        assert_eq!(
            eject(&rig, "sda1"),
            DevicesResponse::Error {
                error: DevicesError::NotFound {
                    device: reference("sda1")
                }
            }
        );
        // What was ejected is forgotten with the drive: plugged in again, it is leased again.
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        poller.tick(Duration::from_secs(4));
        assert!(rig.mounts.lease(&sda1, seq).is_ok());
        assert_eq!(rig.table.entries().len(), 1);
    }

    #[test]
    fn an_eject_of_a_medium_that_is_not_mounted_unmounts_nothing_and_is_still_safe() {
        let rig = rig();
        let _card = plugged_card(&rig);
        rig.mounts.hardware().clear_log();
        assert!(matches!(
            eject(&rig, "sda1"),
            DevicesResponse::Ejected { .. }
        ));
        // Nothing to unmount, and still powered off: an eject ends in a dark light.
        assert_eq!(rig.mounts.hardware().log(), ["list", "power_off sda 1"]);
    }

    #[test]
    fn an_eject_of_an_unknown_device_is_not_found() {
        let rig = rig();
        assert_eq!(
            eject(&rig, "nothing"),
            DevicesResponse::Error {
                error: DevicesError::NotFound {
                    device: reference("nothing")
                }
            }
        );
    }

    #[test]
    fn an_eject_while_a_job_will_not_let_go_is_busy_and_nothing_is_unmounted() {
        let rig = rig();
        let _card = plugged_card(&rig);
        rig.mounts.hardware().leave_mounted("sda1");
        rig.mounts.hardware().clear_log();
        // an import of the card that is in a step that cannot be interrupted
        let _running = rig
            .control
            .begin(&KernelName::new("sda").unwrap())
            .expect("no import ran");
        assert_eq!(
            eject(&rig, "sda1"),
            DevicesResponse::Error {
                error: DevicesError::Busy {
                    device: KernelName::new("sda1").unwrap(),
                    what: "an import of a recorder's card".into()
                }
            }
        );
        assert_eq!(rig.mounts.hardware().log(), Vec::<String>::new());
    }

    #[test]
    fn a_whole_drive_can_be_ejected_by_its_kernel_name() {
        let rig = rig();
        let _card = plugged_card(&rig);
        rig.mounts.hardware().leave_mounted("sda1");
        rig.mounts.hardware().clear_log();
        assert_eq!(
            eject(&rig, "sda"),
            DevicesResponse::Ejected {
                device: KernelName::new("sda").unwrap(),
                name: "DR-40X".into(),
                power: PowerOutcome::Done
            }
        );
        assert_eq!(
            rig.mounts.hardware().log(),
            ["list", "unmount sda1", "power_off sda 1"]
        );
    }

    #[test]
    fn an_unmount_the_admin_service_finds_busy_is_busy_not_a_failure() {
        let rig = rig();
        let _card = plugged_card(&rig);
        rig.mounts.hardware().leave_mounted("sda1");
        rig.mounts
            .hardware()
            .state
            .lock()
            .unwrap()
            .fail_unmount_request = true;
        assert_eq!(
            eject(&rig, "sda1"),
            DevicesResponse::Error {
                error: DevicesError::Busy {
                    device: KernelName::new("sda1").unwrap(),
                    what: "something that still uses the medium".into()
                }
            }
        );
    }

    #[test]
    fn an_ejected_medium_is_not_mounted_again_until_it_is_out_and_in_again() {
        let rig = rig();
        let _card = plugged_card(&rig);
        let sda1 = KernelName::new("sda1").unwrap();
        let seq = rig.table.diskseq(&sda1);
        assert!(matches!(
            eject(&rig, "sda1"),
            DevicesResponse::Ejected { .. }
        ));
        rig.mounts.hardware().clear_log();
        // a status request, a plan: neither mounts what the person was told is safe to unplug
        assert!(matches!(
            rig.mounts.lease(&sda1, seq).err(),
            Some(MountError::Ejected { .. })
        ));
        assert!(matches!(
            rig.mounts.lease_for_import(&sda1, seq).err(),
            Some(MountError::Ejected { .. })
        ));
        assert_eq!(rig.mounts.hardware().log(), Vec::<String>::new());
        // the poll thread sees the medium come in again: it may be leased
        rig.poll();
        assert!(rig.mounts.lease(&sda1, seq).is_ok());
    }

    #[test]
    fn a_listed_medium_says_it_is_ejected_until_it_is_out_and_in_again() {
        let rig = rig();
        let _card = plugged_card(&rig);
        let listed = |rig: &Rig| {
            let DevicesResponse::Devices { devices } = rig.devices(DevicesRequest::ListDevices)
            else {
                panic!("expected Devices");
            };
            devices.iter().map(|e| e.ejected).collect::<Vec<_>>()
        };
        assert_eq!(listed(&rig), [false]);
        assert!(matches!(
            eject(&rig, "sda1"),
            DevicesResponse::Ejected { .. }
        ));
        assert_eq!(listed(&rig), [true]);
        // the poll thread sees the medium come in again
        rig.poll();
        assert_eq!(listed(&rig), [false]);
    }

    #[test]
    fn an_eject_while_something_still_reads_the_medium_is_busy() {
        let rig = rig();
        let _card = plugged_card(&rig);
        rig.mounts.hardware().leave_mounted("sda1");
        let lease = rig
            .mounts
            .lease(
                &KernelName::new("sda1").unwrap(),
                rig.table.diskseq(&KernelName::new("sda1").unwrap()),
            )
            .unwrap();
        rig.mounts.hardware().clear_log();
        assert!(matches!(
            eject(&rig, "sda1"),
            DevicesResponse::Error {
                error: DevicesError::Busy { .. }
            }
        ));
        assert_eq!(rig.mounts.hardware().log(), Vec::<String>::new());
        drop(lease);
        assert!(matches!(
            eject(&rig, "sda1"),
            DevicesResponse::Ejected { .. }
        ));
    }

    #[test]
    fn the_drive_import_is_answered_over_the_wire_and_is_idle_until_a_plan_is_asked_for() {
        use usb_protocol::{ImportRefusal, ImportRequest, ImportResponse};
        let rig = rig();
        let import = |request: ImportRequest| match rig.ask(&SourceRequest::Import(request)) {
            SourceResponse::Import(response) => response,
            other => panic!("expected Import, got {other:?}"),
        };
        let nothing = ImportResponse::Status {
            status: None,
            lines: vec![],
        };
        assert_eq!(import(ImportRequest::Status), nothing);
        assert_eq!(import(ImportRequest::Cancel), nothing);
        // A drive that is not attached is a refusal that says so, not a dropped request.
        assert!(matches!(
            import(ImportRequest::Plan {
                device: reference("nothing")
            }),
            ImportResponse::Refused {
                error: ImportRefusal::Device { .. }
            }
        ));
    }

    fn recordings(rig: &Rig, request: RecordingsRequest) -> RecordingsResponse {
        match rig.ask(&SourceRequest::Recordings(request)) {
            SourceResponse::Recordings(response) => response,
            other => panic!("expected Recordings, got {other:?}"),
        }
    }

    #[test]
    fn the_import_status_is_idle_until_one_starts_and_stopping_nothing_changes_nothing() {
        let rig = rig();
        let idle = RecordingsResponse::ImportStatus {
            status: ImportStatus::Idle,
        };
        assert_eq!(recordings(&rig, RecordingsRequest::GetImportStatus), idle);
        assert_eq!(recordings(&rig, RecordingsRequest::StopImport), idle);
    }

    #[test]
    fn an_import_with_no_recorder_attached_is_a_typed_refusal_over_the_wire() {
        let rig = rig();
        rig.poll();
        assert_eq!(
            recordings(&rig, RecordingsRequest::StartImport { device: None }),
            RecordingsResponse::Error {
                error: ImportError::NoRecorderAttached
            }
        );
    }

    #[test]
    fn a_card_udev_had_not_probed_yet_can_be_imported_once_udev_has() {
        let rig = rig();
        let card = recorder_card();
        let hardware = rig.mounts.hardware();
        hardware.plug("sda", "sda1", None, Filesystem::Exfat, card.path());
        hardware.state.lock().unwrap().devices[0].fs = None;
        let mut poller = Poller::new(
            Arc::clone(&rig.mounts),
            rig.table.clone(),
            Duration::from_secs(2),
        );
        poller.tick(Duration::ZERO);
        assert_eq!(
            recordings(&rig, RecordingsRequest::StartImport { device: None }),
            RecordingsResponse::Error {
                error: ImportError::NoRecorderAttached
            }
        );

        // udev finishes: the same poller sees a change and identifies the card.
        {
            let mut state = hardware.state.lock().unwrap();
            state.devices[0].fs = Some(Filesystem::Exfat);
            state.devices[0].label = Some(removable_media::VolumeLabel::new("DR-40X"));
        }
        poller.tick(Duration::from_secs(2));
        assert!(matches!(
            rig.devices(register_request("DR-40X")),
            DevicesResponse::Registered { .. }
        ));
        assert!(matches!(
            recordings(&rig, RecordingsRequest::StartImport { device: None }),
            RecordingsResponse::ImportStatus {
                status: ImportStatus::Running(_)
            }
        ));
        rig.control.wait_until_idle();
    }

    #[test]
    fn a_take_store_that_cannot_be_opened_fails_the_import_and_leaves_the_service_working() {
        let rig = rig_with_store(|root| {
            // A file where the store's directory should go: it cannot be made.
            let blocked = root.join("blocked");
            fs::write(&blocked, b"not a directory").unwrap();
            roomy_store(blocked.join("recordings"), None)
        });
        let card = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        rig.poll();
        assert!(matches!(
            rig.devices(register_request("DR-40X")),
            DevicesResponse::Registered { .. }
        ));

        assert!(matches!(
            recordings(&rig, RecordingsRequest::StartImport { device: None }),
            RecordingsResponse::ImportStatus {
                status: ImportStatus::Running(_)
            }
        ));
        rig.control.wait_until_idle();
        let RecordingsResponse::ImportStatus {
            status: ImportStatus::Failed { error, progress },
        } = recordings(&rig, RecordingsRequest::GetImportStatus)
        else {
            panic!("expected the import to have failed");
        };
        let ImportError::Environment { message } = error else {
            panic!("expected an Environment error, got {error:?}");
        };
        assert!(message.contains("cannot open the take store"), "{message}");
        assert_eq!(progress, None);

        // Devices are still listed, and the registration stands.
        let DevicesResponse::Devices { devices } = rig.devices(DevicesRequest::ListDevices) else {
            panic!("expected Devices");
        };
        assert_eq!(
            devices.iter().map(|e| e.summary()).collect::<Vec<_>>(),
            ["Recordings: DR-40X (registered)"]
        );
    }

    #[test]
    fn an_unregistered_recorder_card_is_not_imported_and_registering_is_what_to_do() {
        let rig = rig();
        let card = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        rig.poll();
        assert_eq!(
            recordings(&rig, RecordingsRequest::StartImport { device: None }),
            RecordingsResponse::Error {
                error: ImportError::NotRegistered {
                    device: "DR-40X".into()
                }
            }
        );
    }

    #[test]
    fn set_metadata_is_answered_over_the_wire_with_a_typed_refusal() {
        let rig = rig();
        let id = music_primitives::RecordingId::new(uuid::Uuid::from_u128(7));
        let fields = recordings_protocol::RecordingMetadata {
            title: Some("Friday night".parse().unwrap()),
            ..Default::default()
        };
        // The library holds no recording of that id.
        assert_eq!(
            recordings(
                &rig,
                RecordingsRequest::SetMetadata {
                    id,
                    fields: fields.clone()
                }
            ),
            RecordingsResponse::MetadataRefused {
                error: recordings_protocol::MetadataError::RecordingNotFound { id }
            }
        );
        assert_eq!(
            recordings(
                &rig,
                RecordingsRequest::SetMetadata {
                    id,
                    fields: Default::default()
                }
            ),
            RecordingsResponse::MetadataRefused {
                error: recordings_protocol::MetadataError::NothingToSet
            }
        );
    }

    #[test]
    fn adopting_a_capture_that_the_spool_does_not_hold_is_a_typed_refusal_over_the_wire() {
        let rig = rig();
        let session: recordings_protocol::SessionId = "20261205T101500Z".parse().unwrap();
        assert_eq!(
            recordings(
                &rig,
                RecordingsRequest::AdoptCapture {
                    session: session.clone()
                }
            ),
            RecordingsResponse::AdoptRefused {
                error: recordings_protocol::AdoptError::NotFound { session }
            }
        );
        assert_eq!(rig.library.writes(), vec![]);
    }

    #[test]
    fn listing_the_pending_captures_is_answered_over_the_wire_and_an_empty_spool_has_none() {
        let rig = rig();
        assert_eq!(
            recordings(&rig, RecordingsRequest::ListPendingCaptures),
            RecordingsResponse::PendingCaptures { sessions: vec![] }
        );
        assert_eq!(rig.library.writes(), vec![]);
    }

    #[test]
    fn bin_and_restore_are_answered_over_the_wire_and_write_the_users_facts() {
        use crate::import::library::RecordingsLibrary as _;
        use recordings_facts::{RecordingParts, RecordingsFact};
        let rig = rig();
        let id = music_primitives::RecordingId::new(uuid::Uuid::from_u128(7));
        // The library holds no recording of that id.
        for request in [
            RecordingsRequest::Bin { id },
            RecordingsRequest::Restore { id },
        ] {
            assert_eq!(
                recordings(&rig, request),
                RecordingsResponse::BinRefused {
                    error: recordings_protocol::BinError::NotFound { id }
                }
            );
        }
        rig.library
            .write(
                music_facts::Subject::Recording(id),
                vec![RecordingParts(vec![]).encode().unwrap()],
            )
            .unwrap();
        assert_eq!(
            recordings(&rig, RecordingsRequest::Bin { id }),
            RecordingsResponse::Binned { id }
        );
        assert_eq!(rig.library.projection().recordings(), vec![]);
        assert!(rig
            .library
            .sources()
            .last()
            .unwrap()
            .same_source(&library_ipc_protocol::user_fact_source("0")));
        assert_eq!(
            recordings(&rig, RecordingsRequest::Restore { id }),
            RecordingsResponse::Restored { id }
        );
        assert_eq!(rig.library.projection().recordings().len(), 1);
        assert_eq!(
            recordings(&rig, RecordingsRequest::Restore { id }),
            RecordingsResponse::BinRefused {
                error: recordings_protocol::BinError::NotBinned { id }
            }
        );
    }

    #[test]
    fn a_running_job_does_not_stop_a_bin_or_the_restore_of_a_binned_recording() {
        use crate::import::library::RecordingsLibrary as _;
        use recordings_facts::{RecordingParts, RecordingsFact};
        let rig = rig();
        let id = music_primitives::RecordingId::new(uuid::Uuid::from_u128(7));
        rig.library
            .write(
                music_facts::Subject::Recording(id),
                vec![RecordingParts(vec![]).encode().unwrap()],
            )
            .unwrap();
        // Neither touches a byte, so neither waits for the job that holds the slot.
        let _lease = rig.slot.claim(crate::exclusion::Job::Import).unwrap();
        assert_eq!(
            recordings(&rig, RecordingsRequest::Bin { id }),
            RecordingsResponse::Binned { id }
        );
        assert_eq!(
            recordings(&rig, RecordingsRequest::Restore { id }),
            RecordingsResponse::Restored { id }
        );
        assert_eq!(rig.library.projection().recordings().len(), 1);
    }

    #[test]
    fn restoring_a_purged_recording_names_the_recorder_it_needs() {
        use crate::import::library::RecordingsLibrary as _;
        use recordings_facts::{RecordingOrigin, RecordingsFact, SourceDevice};
        let rig = rig();
        let id = music_primitives::RecordingId::new(uuid::Uuid::from_u128(7));
        let origin = RecordingOrigin {
            device: SourceDevice::new(uuid::Uuid::from_u128(9)),
            device_name: "DR-40X".into(),
            profile: "dr-40x".into(),
            continuation_missing: false,
        };
        rig.library
            .write(
                music_facts::Subject::Recording(id),
                vec![origin.encode().unwrap()],
            )
            .unwrap();
        rig.library
            .write_user_edit(
                music_facts::Subject::Recording(id),
                vec![music_facts::Lifecycle::Purged.encode().unwrap()],
            )
            .unwrap();
        let writes = rig.library.writes().len();
        assert_eq!(
            recordings(&rig, RecordingsRequest::Restore { id }),
            RecordingsResponse::BinRefused {
                error: recordings_protocol::BinError::PurgedNeedsCard {
                    id,
                    device_name: Some("DR-40X".into())
                }
            }
        );
        assert_eq!(rig.library.writes().len(), writes, "nothing was written");
    }

    fn render_status(rig: &Rig) -> recordings_protocol::RenderStatus {
        match recordings(rig, RecordingsRequest::GetRenderStatus) {
            RecordingsResponse::RenderStatus { status } => status,
            other => panic!("expected a render status, got {other:?}"),
        }
    }

    fn render_request(id: music_primitives::RecordingId) -> RecordingsRequest {
        RecordingsRequest::StartRender {
            recording: id,
            format: recordings_protocol::ExportFormat::RECORDING_DEFAULT,
            normalize: recordings_protocol::Normalize::None,
        }
    }

    #[test]
    fn the_render_status_is_idle_until_one_starts_and_stopping_nothing_changes_nothing() {
        use recordings_protocol::RenderStatus;
        let rig = rig();
        assert_eq!(render_status(&rig), RenderStatus::Idle);
        assert_eq!(
            recordings(&rig, RecordingsRequest::StopRender),
            RecordingsResponse::RenderStatus {
                status: RenderStatus::Idle
            }
        );
    }

    #[test]
    fn a_render_of_a_recording_nobody_stated_ends_in_a_typed_failure_over_the_wire() {
        use recordings_protocol::{RenderError, RenderStatus};
        let rig = rig();
        let id = music_primitives::RecordingId::new(uuid::Uuid::from_u128(7));
        assert!(matches!(
            recordings(&rig, render_request(id)),
            RecordingsResponse::RenderStatus {
                status: RenderStatus::Running(_)
            }
        ));
        rig.slot.wait_until_free();
        let RenderStatus::Failed { error, .. } = render_status(&rig) else {
            panic!("expected Failed, got {:?}", render_status(&rig));
        };
        assert_eq!(error, RenderError::RecordingNotFound { id });
    }

    #[test]
    fn a_render_is_refused_over_the_wire_while_an_import_holds_the_slot_and_an_import_while_a_render(
    ) {
        use crate::exclusion::Job;
        use recordings_protocol::RenderError;
        let rig = rig();
        let id = music_primitives::RecordingId::new(uuid::Uuid::from_u128(7));
        let import = rig.slot.claim(Job::Import).unwrap();
        assert_eq!(
            recordings(&rig, render_request(id)),
            RecordingsResponse::RenderRefused {
                error: RenderError::ImportRunning
            }
        );
        drop(import);
        let _render = rig.slot.claim(Job::Render).unwrap();
        assert_eq!(
            recordings(&rig, render_request(id)),
            RecordingsResponse::RenderRefused {
                error: RenderError::AlreadyRunning
            }
        );
        assert_eq!(
            recordings(&rig, RecordingsRequest::StartImport { device: None }),
            RecordingsResponse::Error {
                error: ImportError::RenderRunning
            }
        );
    }

    #[test]
    fn a_request_it_cannot_parse_is_answered_unsupported_not_dropped() {
        let rig = rig();
        for bytes in [&b"not json"[..], br#"{"type":"QuantumFlux","x":1}"#] {
            match rig.service.answer(bytes) {
                SourceResponse::Error(SourceError::Unsupported { request }) => {
                    assert!(request.starts_with("unparseable request"), "{request}")
                }
                other => panic!("unexpected answer: {other:?}"),
            }
        }
    }

    #[test]
    fn a_recordings_request_it_does_not_know_is_refused_and_starts_no_import() {
        // What a node from before `StartImportRecording` makes of it: an `op` it has no variant
        // for. The refusal is the answer, and nothing runs (least of all a full import).
        let rig = rig();
        let card = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        rig.poll();
        assert!(matches!(
            rig.devices(register_request("DR-40X")),
            DevicesResponse::Registered { .. }
        ));
        let unknown =
            br#"{"type":"Recordings","op":"StartImportSomethingNew","take":"260320_0106.wav"}"#;
        match rig.service.answer(unknown) {
            SourceResponse::Error(SourceError::Unsupported { request }) => {
                assert!(request.starts_with("unparseable request"), "{request}");
                assert!(request.contains("StartImportSomethingNew"), "{request}");
            }
            other => panic!("unexpected answer: {other:?}"),
        }
        assert!(!rig.control.is_running());
        assert_eq!(
            recordings(&rig, RecordingsRequest::GetImportStatus),
            RecordingsResponse::ImportStatus {
                status: ImportStatus::Idle
            }
        );
    }

    #[test]
    fn the_polls_of_the_console_are_answered_from_memory_and_touch_no_hardware() {
        // ADR-049 section 3.1: the drives entry asks `ListDevices` every 10 s (2 s while busy)
        // and the import `Status`. Neither may spawn, mount or read the medium.
        use usb_protocol::ImportRequest;
        let rig = rig();
        let _card = plugged_card(&rig);
        rig.mounts.hardware().clear_log();
        for _ in 0..5 {
            assert!(matches!(
                rig.devices(DevicesRequest::ListDevices),
                DevicesResponse::Devices { devices } if devices.len() == 1
            ));
            assert!(matches!(
                rig.ask(&SourceRequest::Import(ImportRequest::Status)),
                SourceResponse::Import(_)
            ));
        }
        assert_eq!(rig.mounts.hardware().log(), Vec::<String>::new());
    }

    #[test]
    fn with_nothing_attached_the_list_is_empty() {
        let rig = rig();
        rig.poll();
        assert_eq!(
            rig.devices(DevicesRequest::ListDevices),
            DevicesResponse::Devices { devices: vec![] }
        );
    }

    #[test]
    fn the_recorder_card_is_listed_as_unregistered_with_a_suggestion() {
        let rig = rig();
        let card = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        rig.poll();
        let DevicesResponse::Devices { devices: entries } =
            rig.devices(DevicesRequest::ListDevices)
        else {
            panic!("expected Devices");
        };
        let lines: Vec<_> = entries.iter().map(|e| e.summary()).collect();
        assert_eq!(lines, ["DR-40X (unregistered, suggested: recordings)"]);
    }

    #[test]
    fn show_lists_the_card_grouped_into_recordings() {
        let rig = rig();
        let card = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        rig.poll();
        rig.mounts.hardware().clear_log();

        let status = rig.devices(DevicesRequest::GetDeviceStatus {
            device: reference("DR-40X"),
        });
        let DevicesResponse::DeviceStatus { status } = status else {
            panic!("expected DeviceStatus");
        };
        assert_eq!(status.entry.device.as_str(), "sda1");
        let DeviceDetail::Recordings { listing } = status.detail else {
            panic!("expected a recorder listing, got {:?}", status.detail);
        };
        assert_eq!(listing.profile, RecorderProfile::Dr40x);
        let names: Vec<Vec<String>> = listing
            .chains
            .iter()
            .map(|chain| chain.parts().iter().map(|p| p.name.file_name()).collect())
            .collect();
        assert_eq!(names, [["260314_0098.wav"], ["260320_0106.wav"]]);
        // Read once, read-only, and given back.
        assert_eq!(rig.mounts.hardware().log(), ["mount sda1", "unmount sda1"]);
    }

    #[test]
    fn show_of_an_unknown_or_ambiguous_device_says_so() {
        let rig = rig();
        let first = recorder_card();
        let second = recorder_card();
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
        rig.poll();
        let error = |typed: &str| match rig.devices(DevicesRequest::GetDeviceStatus {
            device: reference(typed),
        }) {
            DevicesResponse::Error { error } => error.to_string(),
            other => panic!("expected an error, got {other:?}"),
        };
        assert_eq!(error("nothing"), "no attached device is named nothing");
        assert_eq!(
            error("DR-40X"),
            "DR-40X names more than one attached device (sda1, sdb1); use a kernel name"
        );
        // The kernel name is not ambiguous.
        assert!(matches!(
            rig.devices(DevicesRequest::GetDeviceStatus {
                device: reference("sdb1")
            }),
            DevicesResponse::DeviceStatus { .. }
        ));
    }

    #[test]
    fn show_of_a_medium_with_no_suggestion_lists_nothing_and_mounts_nothing() {
        let rig = rig();
        let card = tempfile::tempdir().unwrap();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("HOLIDAY"),
            Filesystem::Vfat,
            card.path(),
        );
        rig.poll();
        rig.mounts.hardware().clear_log();
        let DevicesResponse::DeviceStatus { status } =
            rig.devices(DevicesRequest::GetDeviceStatus {
                device: reference("HOLIDAY"),
            })
        else {
            panic!("expected DeviceStatus");
        };
        assert_eq!(status.detail, DeviceDetail::None);
        assert_eq!(rig.mounts.hardware().log(), Vec::<String>::new());
    }

    fn register_request(device: &str) -> DevicesRequest {
        DevicesRequest::Register {
            device: reference(device),
            role: usb_protocol::Role::recordings(usb_protocol::dr40x()),
            name: None,
        }
    }

    #[test]
    fn a_card_is_registered_over_the_wire_and_listed_as_registered() {
        let rig = rig();
        let card = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        rig.poll();
        let DevicesResponse::Registered { registration } = rig.devices(register_request("DR-40X"))
        else {
            panic!("expected Registered");
        };
        assert_eq!(registration.name.as_str(), "DR-40X");
        let DevicesResponse::Devices { devices } = rig.devices(DevicesRequest::ListDevices) else {
            panic!("expected Devices");
        };
        let lines: Vec<_> = devices.iter().map(|e| e.summary()).collect();
        assert_eq!(lines, ["Recordings: DR-40X (registered)"]);
        assert!(rig.registry_dir.path().join("registry.json").is_file());
    }

    #[test]
    fn a_refused_registration_is_an_error_answer_that_says_why() {
        let rig = rig();
        let DevicesResponse::Error { error } = rig.devices(register_request("nothing")) else {
            panic!("expected an error");
        };
        assert_eq!(error.to_string(), "no attached device is named nothing");
    }

    #[test]
    fn show_still_lists_the_card_once_it_is_registered_but_not_for_a_conflict() {
        let rig = rig();
        let (first, clone) = (recorder_card(), recorder_card());
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            first.path(),
        );
        rig.poll();
        rig.devices(register_request("sda1"));
        let status = |device: &str| match rig.devices(DevicesRequest::GetDeviceStatus {
            device: reference(device),
        }) {
            DevicesResponse::DeviceStatus { status } => status,
            other => panic!("expected DeviceStatus, got {other:?}"),
        };
        let registered = status("sda1");
        assert!(matches!(
            registered.entry.state,
            DeviceState::Registered { .. }
        ));
        assert!(matches!(registered.detail, DeviceDetail::Recordings { .. }));

        // A copy of the card, marker and all, plugged in beside it.
        for entry in fs::read_dir(first.path().join(".mdma")).unwrap() {
            let entry = entry.unwrap();
            fs::create_dir_all(clone.path().join(".mdma")).unwrap();
            fs::copy(
                entry.path(),
                clone.path().join(".mdma").join(entry.file_name()),
            )
            .unwrap();
        }
        rig.mounts.hardware().plug(
            "sdb",
            "sdb1",
            Some("DR-40X"),
            Filesystem::Exfat,
            clone.path(),
        );
        rig.poll();
        rig.mounts.hardware().clear_log();
        let conflicted = status("sdb1");
        assert!(matches!(
            conflicted.entry.state,
            DeviceState::Conflict { .. }
        ));
        assert_eq!(conflicted.detail, DeviceDetail::None);
        assert_eq!(rig.mounts.hardware().log(), Vec::<String>::new());
    }

    #[test]
    fn a_card_that_cannot_be_mounted_for_the_listing_says_why() {
        let rig = rig();
        let card = recorder_card();
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        rig.poll();
        rig.mounts.hardware().state.lock().unwrap().fail_mount = true;
        let DevicesResponse::DeviceStatus { status } =
            rig.devices(DevicesRequest::GetDeviceStatus {
                device: reference("sda1"),
            })
        else {
            panic!("expected DeviceStatus");
        };
        assert_eq!(
            status.detail,
            DeviceDetail::ListingFailed {
                message: "failed to mount sda1: no driver".into()
            }
        );
    }
}
