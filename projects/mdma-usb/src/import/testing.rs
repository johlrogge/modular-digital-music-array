//! A recorder's card in a reader, a library that folds what it is told, and a take store in a
//! tempdir: what the import tests (and the service's) run against.

use super::control::ImportControl;
use super::library::fake::FakeLibrary;
use super::library::RecordingsLibrary as _;
use super::worker::ImportSupervisor;
use super::{Aborted, ImportTarget, Importer, Observer, Step, StoreFactory, TakeRecord};
use crate::exclusion::JobSlot;
use crate::hardware::fake::FakeHardware;
use crate::hardware::Mounts;
use crate::poller::Poller;
use crate::register::testing::{FixedMint, MINTED};
use crate::table::DeviceTable;
use audio_fixtures::le_samples;
use audio_fixtures::testkit::WavBuilder;
use device_registry::Registry;
use library_ipc_protocol::{RecordingInfo, RecordingState};
use lossless_encoder::Encoder;
use music_facts::{Lifecycle, Subject};
use music_primitives::{CanonicalHash, RecordingId};
use recorder_import::ChainRules;
use recordings_facts::{StoredAs, TakeLayout};
use recordings_protocol::ImportProgress;
use removable_media::{DiskSeq, Filesystem, KernelName};
use std::fs::{self, File};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, UNIX_EPOCH};
use storage_primitives::ByteSize;
use take_store::TakeStore;
use usb_protocol::{DeviceId, Registration, Role};

/// The split size of the tests' recorder: a "full" file is 28 800 bytes of audio (4 800 frames).
pub const SPLIT: u64 = 28_800;
pub const FULL_FRAMES: u32 = 4_800;

/// The rules every test importer joins files by.
pub fn rules() -> ChainRules {
    ChainRules {
        split_data_size: SPLIT,
        ..recorder_import::RecorderProfile::Dr40x.rules()
    }
}

/// 2026-03-14 22:00:00, as the card stores it (the recorder's wall clock read as UTC).
pub const EVENING: u64 = 1_773_525_600;

/// A DR-40X WAV of `frames` frames: 96 kHz, 24 bit, stereo, a tone that `seed` makes unlike any
/// other's, so no two takes of a test share a hash by accident.
pub fn sine_wav(frames: u32, seed: u32) -> Vec<u8> {
    let frequency = 220.0 + 37.0 * f64::from(seed);
    let samples: Vec<i32> = (0..frames)
        .flat_map(|i| {
            let phase = std::f64::consts::TAU * frequency * f64::from(i) / 96_000.0;
            [
                (phase.sin() * 0.5 * 8_388_607.0) as i32,
                ((phase * 1.01).sin() * 0.5 * 8_388_607.0) as i32,
            ]
        })
        .collect();
    WavBuilder::new()
        .channels(2)
        .rate(96_000)
        .bits(24)
        .block_align(6)
        .data_bytes(le_samples(&samples, 3))
        .build()
}

/// One file of the card: its name, its audio, and when the recorder stopped writing it.
pub struct CardFileSpec {
    pub name: &'static str,
    pub wav: Vec<u8>,
    pub mtime: u64,
}

impl CardFileSpec {
    /// A take of `frames` frames, whose tone is `seed`, stopped `offset` seconds after
    /// [`EVENING`].
    pub fn new(name: &'static str, frames: u32, seed: u32, offset: u64) -> Self {
        Self {
            name,
            wav: sine_wav(frames, seed),
            mtime: EVENING + offset,
        }
    }
}

/// Put `file` on the card in `root`.
pub fn write_card_file(root: &Path, file: &CardFileSpec) {
    let path = root.join("MUSIC").join(file.name);
    fs::write(&path, &file.wav).unwrap();
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(file.mtime))
        .unwrap();
}

/// The card of the brief's example: a recording of two full files and a tail, and another that
/// stands alone. Four takes, two recordings.
pub fn two_recordings() -> Vec<CardFileSpec> {
    vec![
        CardFileSpec::new("260314_0098.wav", FULL_FRAMES, 1, 0),
        CardFileSpec::new("260314_0099.wav", FULL_FRAMES, 2, 1),
        CardFileSpec::new("260314_0100.wav", 2_400, 3, 2),
        CardFileSpec::new("260314_0102.wav", 3_000, 4, 600),
    ]
}

pub fn device_id() -> DeviceId {
    MINTED.parse().unwrap()
}

pub struct Rig {
    pub mounts: Arc<Mounts<FakeHardware>>,
    pub table: DeviceTable,
    pub library: Arc<FakeLibrary>,
    pub mint: Arc<FixedMint>,
    pub control: Arc<ImportControl>,
    /// The node's slot for a background job, which every supervisor of the rig shares.
    pub slot: Arc<JobSlot>,
    pub importer: Arc<Importer<FakeHardware>>,
    pub card: tempfile::TempDir,
    pub dir: tempfile::TempDir,
    pub target: ImportTarget,
}

impl Rig {
    /// A registered recorder's card in reader `sda`, holding `files`.
    pub fn new(files: &[CardFileSpec]) -> Self {
        Self::with_flac(files, None)
    }

    /// Like [`Rig::new`], encoding with the `flac` at `flac` if one is given.
    pub fn with_flac(files: &[CardFileSpec], flac: Option<&'static str>) -> Self {
        let card = tempfile::tempdir().unwrap();
        fs::create_dir(card.path().join("MUSIC")).unwrap();
        for file in files {
            write_card_file(card.path(), file);
        }
        device_registry::write_marker(card.path(), device_id()).unwrap();

        let mounts = Arc::new(Mounts::new(FakeHardware::default()));
        mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            card.path(),
        );
        let table = DeviceTable::default();
        table.set_registry(Registry::default().with(Registration {
            id: device_id(),
            name: "DR-40X".parse().unwrap(),
            role: Role::recordings(usb_protocol::dr40x()),
            registered_at: "2026-12-01T10:30:00Z".parse().unwrap(),
        }));
        // Let the poller identify the card, as it does on the node.
        Poller::new(Arc::clone(&mounts), table.clone(), Duration::from_secs(2))
            .tick(Duration::ZERO);
        mounts.hardware().clear_log();

        let dir = tempfile::tempdir().unwrap();
        let library = Arc::new(FakeLibrary::new());
        let mint = Arc::new(FixedMint::default());
        let control = Arc::new(ImportControl::default());
        let open_store = roomy_store(dir.path().join("recordings"), flac);
        // The directories exist from the start, as they do on a node that has imported before.
        open_store().unwrap();
        let importer = Arc::new(
            Importer::new(
                Arc::clone(&mounts),
                table.clone(),
                open_store,
                library.clone(),
                mint.clone(),
            )
            .with_rules(rules()),
        );
        Self {
            mounts,
            table,
            library,
            mint,
            control,
            slot: Arc::default(),
            importer,
            card,
            dir,
            target: ImportTarget {
                device: KernelName::new("sda1").unwrap(),
                disk: KernelName::new("sda").unwrap(),
                diskseq: DiskSeq::new(1),
                id: device_id(),
                name: "DR-40X".to_string(),
            },
        }
    }

    /// A new importer over the same card, library, mint and store directory: the service after
    /// a restart.
    pub fn restarted(&self) -> Importer<FakeHardware> {
        self.importer_over(roomy_store(self.dir.path().join("recordings"), None))
    }

    /// An importer over the same card and library whose disk has `free` bytes free.
    pub fn restarted_with_free(&self, free: u64) -> Importer<FakeHardware> {
        let layout = self.layout();
        self.importer_over(Box::new(move || {
            TakeStore::open(layout.clone(), Encoder::new())
                .map(|store| store.with_free_space(move |_| Ok(ByteSize::new(free))))
        }))
    }

    /// An importer over the same card and library whose take store opens as `open_store` says.
    pub fn importer_over(&self, open_store: StoreFactory) -> Importer<FakeHardware> {
        Importer::new(
            Arc::clone(&self.mounts),
            self.table.clone(),
            open_store,
            self.library.clone(),
            self.mint.clone(),
        )
        .with_rules(rules())
    }

    /// A supervisor over this rig's importer.
    pub fn supervisor(&self) -> ImportSupervisor<FakeHardware> {
        ImportSupervisor::new(
            Arc::clone(&self.importer),
            self.table.clone(),
            Arc::clone(&self.control),
            Arc::clone(&self.slot),
        )
    }

    /// A supervisor of capture adoptions over this rig's library, store and job slot.
    pub fn adopts(&self) -> Arc<crate::adopt::worker::AdoptSupervisor> {
        Arc::new(crate::adopt::worker::AdoptSupervisor::new(
            Arc::new(crate::adopt::Adopter::new(
                self.dir.path().join("spool"),
                self.dir.path().join("metadata/capture/inputs.json"),
                roomy_store(self.dir.path().join("recordings"), None),
                self.library.clone(),
                self.mint.clone(),
            )),
            Arc::clone(&self.slot),
        ))
    }

    pub fn layout(&self) -> TakeLayout {
        TakeLayout::new(self.dir.path().join("recordings"))
    }

    /// The shared cover store of this rig's node.
    pub fn covers(&self) -> cover_store::CoverStore {
        cover_store::CoverStore::under_music(self.dir.path())
    }

    /// The names in `takes/`, sorted.
    pub fn takes_on_disk(&self) -> Vec<String> {
        names(&self.layout().takes())
    }

    /// The names in `staging/`, sorted.
    pub fn staging_on_disk(&self) -> Vec<String> {
        names(&self.layout().staging())
    }

    /// What the importer asked of the admin service, without the sysfs snapshots it also takes.
    pub fn admin_log(&self) -> Vec<String> {
        self.mounts
            .hardware()
            .log()
            .into_iter()
            .filter(|entry| entry != "snapshot")
            .collect()
    }
}

/// State `lifecycle` about the recording `id`, as the user.
pub fn state_fact(rig: &Rig, id: RecordingId, lifecycle: Lifecycle) {
    rig.library
        .write_user_edit(Subject::Recording(id), vec![lifecycle.encode().unwrap()])
        .unwrap();
}

/// Every recording the library holds, whatever its state.
pub fn all_recordings(rig: &Rig) -> Vec<RecordingInfo> {
    rig.library.list_all_recordings().unwrap()
}

/// The recording whose first part came from the file `first_part`.
pub fn recording_id(rig: &Rig, first_part: &str) -> RecordingId {
    all_recordings(rig)
        .into_iter()
        .find(|recording| {
            recording
                .parts
                .first()
                .and_then(|part| part.original_name.as_deref())
                == Some(first_part)
        })
        .expect("a recording that starts with that file")
        .id
}

/// The takes of the recording `id`, in order.
pub fn parts_of(rig: &Rig, id: RecordingId) -> Vec<CanonicalHash> {
    all_recordings(rig)
        .into_iter()
        .find(|recording| recording.id == id)
        .expect("the recording")
        .parts
        .into_iter()
        .map(|part| part.take)
        .collect()
}

pub fn state_of(rig: &Rig, id: RecordingId) -> RecordingState {
    all_recordings(rig)
        .into_iter()
        .find(|recording| recording.id == id)
        .expect("the recording")
        .state
}

/// Remove the blob of `take` from the store, as a purge does.
pub fn remove_blob(rig: &Rig, take: &CanonicalHash) {
    for stored in [StoredAs::Flac, StoredAs::Wav] {
        let _ = fs::remove_file(rig.layout().take(take, stored));
    }
}

/// Purge the recording `id` as D4 will: `Purged` is stated first, then the blobs of its parts go.
pub fn purge(rig: &Rig, id: RecordingId) {
    let parts = parts_of(rig, id);
    state_fact(rig, id, Lifecycle::Purged);
    for take in parts {
        remove_blob(rig, &take);
    }
}

/// The store of a test, under `root`: as roomy as a terabyte, so that no test depends on the disk
/// it runs on, and using the `flac` at that path if one is given (else the one on PATH).
pub fn roomy_store(root: std::path::PathBuf, flac: Option<&'static str>) -> StoreFactory {
    Box::new(move || {
        let encoder = match flac {
            Some(path) => Encoder::with_flac_binary(path),
            None => Encoder::new(),
        };
        TakeStore::open(TakeLayout::new(root.clone()), encoder)
            .map(|store| store.with_free_space(|_| Ok(ByteSize::from_tb(1))))
    })
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// An observer for tests: it notes what it is told, and can stop the run at a step of a take,
/// as a crash would. The two stages of the import call it from their own threads, so what it
/// keeps is behind mutexes and what it calls is `Fn`: a hook that blocks (a latch, a gate) must
/// not keep the other stage from reaching its own steps.
#[derive(Default)]
pub struct Probe {
    steps: Mutex<Vec<(Step, String)>>,
    progress: Mutex<Vec<ImportProgress>>,
    /// What each completed take cost, in the order they completed.
    records: Mutex<Vec<TakeRecord>>,
    /// Stop the run when this step of this take (a file name) is reached.
    abort_at: Option<(Step, &'static str)>,
    /// Called with every progress report.
    on_progress: Option<ProgressFn>,
    /// Called with every step reached.
    on_step: Option<StepFn>,
}

type ProgressFn = Box<dyn Fn(&ImportProgress) + Send + Sync>;
type StepFn = Box<dyn Fn(Step, &str) + Send + Sync>;

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

impl Probe {
    pub fn aborting_at(step: Step, take: &'static str) -> Self {
        Self {
            abort_at: Some((step, take)),
            ..Self::default()
        }
    }

    /// Call `f` with every progress report, where the test changes the world under the import.
    pub fn on_progress(f: impl Fn(&ImportProgress) + Send + Sync + 'static) -> Self {
        Self {
            on_progress: Some(Box::new(f)),
            ..Self::default()
        }
    }

    /// Call `f` with every step reached.
    pub fn on_step(f: impl Fn(Step, &str) + Send + Sync + 'static) -> Self {
        Self::default().and_on_step(f)
    }

    /// Also call `f` with every step reached (before the run is stopped at one).
    pub fn and_on_step(mut self, f: impl Fn(Step, &str) + Send + Sync + 'static) -> Self {
        self.on_step = Some(Box::new(f));
        self
    }

    /// Every step reached, in the order the stages reached them.
    pub fn steps(&self) -> Vec<(Step, String)> {
        locked(&self.steps).clone()
    }

    /// The steps reached for `take`, in the order they were reached. The copying stage's and the
    /// finishing stage's interleave as they happen to: see [`Probe::copy_steps_of`] and
    /// [`Probe::finish_steps_of`].
    pub fn steps_of(&self, take: &str) -> Vec<Step> {
        self.steps()
            .into_iter()
            .filter(|(_, name)| name == take)
            .map(|(step, _)| step)
            .collect()
    }

    /// The steps of `take` that the copying stage reached, in order.
    pub fn copy_steps_of(&self, take: &str) -> Vec<Step> {
        let mut steps = self.steps_of(take);
        steps.retain(|step| COPY_STEPS.contains(step));
        steps
    }

    /// The steps of `take` that the finishing stage reached, in order.
    pub fn finish_steps_of(&self, take: &str) -> Vec<Step> {
        let mut steps = self.steps_of(take);
        steps.retain(|step| !COPY_STEPS.contains(step));
        steps
    }

    /// Every progress report, in the order they were made.
    pub fn progress(&self) -> Vec<ImportProgress> {
        locked(&self.progress).clone()
    }

    /// What each completed take cost, in the order they completed.
    pub fn records(&self) -> Vec<TakeRecord> {
        locked(&self.records).clone()
    }
}

/// The steps the copying stage reaches (on the `usb-import-copy` thread).
pub const COPY_STEPS: [Step; 3] = [Step::Copied, Step::Staged, Step::Handed];

impl Observer for Probe {
    fn progress(&self, progress: &ImportProgress) {
        if let Some(on_progress) = &self.on_progress {
            on_progress(progress);
        }
        locked(&self.progress).push(progress.clone());
    }

    fn take_done(&self, record: &TakeRecord) {
        locked(&self.records).push(record.clone());
    }

    fn reached(&self, step: Step, take: &str) -> Result<(), Aborted> {
        locked(&self.steps).push((step, take.to_string()));
        if let Some(on_step) = &self.on_step {
            on_step(step, take);
        }
        match self.abort_at {
            Some((at, name)) if at == step && name == take => Err(Aborted),
            _ => Ok(()),
        }
    }
}
