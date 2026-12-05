//! A recording of two FLAC parts in a take store in a tempdir, and a library that holds the facts
//! an import left about it: what the render tests run against.

use super::{Budget, BudgetFactory, RenderJob};
use crate::import::library::fake::FakeLibrary;
use crate::import::library::RecordingsLibrary;
use audio_fixtures::le_samples;
use chrono::NaiveDate;
use cover_store::{CoverHash, CoverKind, CoverStore};
use lossless_encoder::CpuBudget;
use music_facts::Subject;
use music_primitives::{CanonicalHash, RecordingId};
use recordings_facts::{
    RecordedReading, RecordingParts, RecordingsFact, StoredAs, TakeFormat, TakeInfo, TakeLayout,
};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tempfile::TempDir;

pub const RATE: u32 = 44_100;
pub const CHANNELS: usize = 2;
pub const BITS: u8 = 16;

/// The recording of the tests.
pub fn id() -> RecordingId {
    RecordingId::new(uuid::Uuid::from_u128(0xCAFE))
}

/// The content hash the take `n` is stored under (no file hashes to it: a render trusts the
/// PcmHash the library holds, and the name only has to be a take's).
pub fn take_hash(n: u8) -> CanonicalHash {
    CanonicalHash::from_sha256([n; 32])
}

/// A cover hash for the tests (no image hashes to it: a render only looks the name up).
pub fn cover_hash(n: u8) -> CoverHash {
    CoverHash::from(CanonicalHash::from_sha256([n; 32]))
}

/// Quiet, noise-like samples for `frames` frames, seeded, with one sample at `peak` (a sixth of
/// full scale: there is room to bring it up to -1 dBFS), so the sample peak of a part is known.
pub fn samples(frames: usize, seed: u32, peak: i32) -> Vec<i32> {
    let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    let mut out: Vec<i32> = (0..frames * CHANNELS)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            i32::from((state >> 16) as u16 % 6_000) - 3_000
        })
        .collect();
    out[CHANNELS * (frames / 2)] = peak;
    out
}

/// A FLAC of `samples` as the take store makes them: encoded by `flac` itself.
pub fn write_flac(path: &Path, samples: &[i32]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut flac = Command::new("flac")
        .args([
            "-s",
            "-f",
            "-8",
            "--force-raw-format",
            "--endian=little",
            "--sign=signed",
        ])
        .arg(format!("--channels={CHANNELS}"))
        .arg(format!("--bps={BITS}"))
        .arg(format!("--sample-rate={RATE}"))
        .arg("-o")
        .arg(path)
        .arg("-")
        .stdin(Stdio::piped())
        .spawn()
        .expect("flac on PATH");
    flac.stdin
        .take()
        .unwrap()
        .write_all(&le_samples(samples, usize::from(BITS / 8)))
        .unwrap();
    assert!(flac.wait().unwrap().success());
}

/// The samples of a FLAC, by the decode the render itself uses.
pub fn decode(path: &Path) -> Vec<i32> {
    let mut out = Vec::new();
    audio_hash::decode_flac(path, |block: &[i32]| {
        out.extend_from_slice(block);
        Ok::<(), std::convert::Infallible>(())
    })
    .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    out
}

/// A budget that is always quiet.
pub fn quiet() -> BudgetFactory {
    Box::new(|| {
        let quiet: Budget = Arc::new(|| CpuBudget::Quiet);
        quiet
    })
}

/// A budget that is always quiet, and how many times it was asked.
pub fn counting() -> (BudgetFactory, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&asked);
    let factory: BudgetFactory = Box::new(move || {
        let counter = Arc::clone(&counter);
        let budget: Budget = Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            CpuBudget::Quiet
        });
        budget
    });
    (factory, asked)
}

/// The recording `id()`: two parts in a take store under `dir`, and the facts that say so.
pub struct Fixture {
    /// Holds the take store and the covers for as long as the fixture lives.
    _dir: TempDir,
    pub layout: TakeLayout,
    pub covers: CoverStore,
    pub library: Arc<FakeLibrary>,
    /// The samples of each part, in chain order.
    pub parts: Vec<Vec<i32>>,
}

impl Fixture {
    /// Two parts of 5 000 and 3 000 frames, whose peaks are 4 000 and 6 000.
    pub fn new() -> Self {
        Self::with_parts(vec![samples(5_000, 1, 4_000), samples(3_000, 2, 6_000)])
    }

    pub fn with_parts(parts: Vec<Vec<i32>>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let layout = TakeLayout::new(dir.path().join("recordings"));
        let covers = CoverStore::under_music(dir.path());
        let library = Arc::new(FakeLibrary::new());
        let fixture = Fixture {
            _dir: dir,
            layout,
            covers,
            library,
            parts,
        };
        fixture.store_parts();
        fixture
    }

    /// Store each part as a take and state it, and the recording of them, as an import does.
    fn store_parts(&self) {
        let mut takes = Vec::new();
        for (n, part) in self.parts.iter().enumerate() {
            let hash = take_hash(n as u8 + 1);
            let path = self.layout.take(&hash, StoredAs::Flac);
            write_flac(&path, part);
            let info = TakeInfo {
                stored: StoredAs::Flac,
                stored_bytes: fs::metadata(&path).unwrap().len(),
                encoded_from: None,
                pcm_hash: Some(audio_hash::pcm_hash(&path).unwrap()),
                format: Some(TakeFormat {
                    channels: CHANNELS as u16,
                    sample_rate: RATE,
                    bits_per_sample: u16::from(BITS),
                }),
                frames: Some((part.len() / CHANNELS) as u64),
                refusal: None,
            };
            self.library
                .write(Subject::Content(hash.clone()), vec![info.encode().unwrap()])
                .unwrap();
            takes.push(hash);
        }
        self.library
            .write(
                Subject::Recording(id()),
                vec![
                    RecordingParts(takes).encode().unwrap(),
                    RecordedReading::Date(NaiveDate::from_ymd_opt(2026, 3, 14).unwrap())
                        .encode()
                        .unwrap(),
                ],
            )
            .unwrap();
    }

    pub fn job(&self) -> RenderJob {
        self.job_with(quiet())
    }

    pub fn job_with(&self, budget: BudgetFactory) -> RenderJob {
        RenderJob::new(
            Arc::clone(&self.library) as Arc<dyn RecordingsLibrary>,
            self.layout.clone(),
            self.covers.clone(),
            budget,
        )
    }

    /// Every sample of the recording, in order.
    pub fn all_samples(&self) -> Vec<i32> {
        self.parts.iter().flatten().copied().collect()
    }

    pub fn frames(&self) -> u64 {
        (self.all_samples().len() / CHANNELS) as u64
    }

    /// The names in `cache/`, sorted (none if it is not made yet).
    pub fn cache_names(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.layout.cache()) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// The path of `name` in `cache/`.
    pub fn cached(&self, name: &str) -> PathBuf {
        self.layout.cache().join(name)
    }

    /// State `metadata` about the recording, as the user would.
    pub fn state(&self, metadata: &recordings_facts::RecordingMetadata) {
        self.library
            .write_user_edit(Subject::Recording(id()), metadata.facts().unwrap())
            .unwrap();
    }

    /// A small PNG made by ffmpeg itself, held as the cover whose hash is `hash`.
    pub fn hold_cover(&self, hash: &CoverHash) -> PathBuf {
        let path = self.covers.path(hash, CoverKind::Png);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=16x16",
                "-frames:v",
                "1",
                "-y",
            ])
            .arg(&path)
            .status()
            .expect("ffmpeg must be on PATH");
        assert!(status.success());
        path
    }
}
