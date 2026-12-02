//! A recorder's card in a reader, a library that folds what it is told, and a take store in a
//! tempdir: what the import tests (and the service's) run against.

use super::control::ImportControl;
use super::library::fake::FakeLibrary;
use super::worker::ImportSupervisor;
use super::{Aborted, ImportTarget, Importer, Observer, Step, StoreFactory, TakeRecord};
use crate::hardware::fake::FakeHardware;
use crate::hardware::Mounts;
use crate::poller::Poller;
use crate::register::testing::{FixedMint, MINTED};
use crate::table::DeviceTable;
use audio_fixtures::le_samples;
use audio_fixtures::testkit::WavBuilder;
use device_registry::Registry;
use lossless_encoder::Encoder;
use recorder_import::ChainRules;
use recordings_facts::TakeLayout;
use recordings_protocol::ImportProgress;
use removable_media::{DiskSeq, Filesystem, KernelName};
use std::fs::{self, File};
use std::path::Path;
use std::sync::Arc;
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
        )
    }

    pub fn layout(&self) -> TakeLayout {
        TakeLayout::new(self.dir.path().join("recordings"))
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
/// as a crash would.
#[derive(Default)]
pub struct Probe {
    pub steps: Vec<(Step, String)>,
    pub progress: Vec<ImportProgress>,
    /// What each completed take cost, in the order they completed.
    pub records: Vec<TakeRecord>,
    /// Stop the run when this step of this take (a file name) is reached.
    abort_at: Option<(Step, &'static str)>,
    /// Called with every progress report.
    on_progress: Option<ProgressFn>,
    /// Called with every step reached.
    on_step: Option<StepFn>,
}

type ProgressFn = Box<dyn FnMut(&ImportProgress)>;
type StepFn = Box<dyn FnMut(Step, &str)>;

impl Probe {
    pub fn aborting_at(step: Step, take: &'static str) -> Self {
        Self {
            abort_at: Some((step, take)),
            ..Self::default()
        }
    }

    /// Call `f` with every progress report, where the test changes the world under the import.
    pub fn on_progress(f: impl FnMut(&ImportProgress) + 'static) -> Self {
        Self {
            on_progress: Some(Box::new(f)),
            ..Self::default()
        }
    }

    /// Call `f` with every step reached.
    pub fn on_step(f: impl FnMut(Step, &str) + 'static) -> Self {
        Self {
            on_step: Some(Box::new(f)),
            ..Self::default()
        }
    }

    /// The steps reached for `take`, in order.
    pub fn steps_of(&self, take: &str) -> Vec<Step> {
        self.steps
            .iter()
            .filter(|(_, name)| name == take)
            .map(|(step, _)| *step)
            .collect()
    }
}

impl Observer for Probe {
    fn progress(&mut self, progress: &ImportProgress) {
        if let Some(on_progress) = &mut self.on_progress {
            on_progress(progress);
        }
        self.progress.push(progress.clone());
    }

    fn take_done(&mut self, record: &TakeRecord) {
        self.records.push(record.clone());
    }

    fn reached(&mut self, step: Step, take: &str) -> Result<(), Aborted> {
        self.steps.push((step, take.to_string()));
        if let Some(on_step) = &mut self.on_step {
            on_step(step, take);
        }
        match self.abort_at {
            Some((at, name)) if at == step && name == take => Err(Aborted),
            _ => Ok(()),
        }
    }
}
