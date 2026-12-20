//! A stick and a node for the tests of a stick host (the shared [`crate::host`], the CLI's
//! transport, the node's job): a stick built by `pioneer_export` in a folder that goes with it,
//! a library in memory that converts what it is handed, and an inbox that keeps what it is
//! given.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};

use audio_fixtures::testkit::AiffBuilder;
use library_ipc_client::{
    ContentHash, ConversionState, FileMatch, InboxConversion, InboxPath, IngestResult, KnownTier,
    LibraryRequest, LibraryResponse, ServiceStatus, TrackInfo, TrackState,
};
use library_scan::{hash_file, ScanFile};
use pioneer_export as export;
use pioneer_import::{StickCollection, StickTrack};
use rekordbox_import_report::TrackRef;
use stick_files::StickFiles;

use super::FakeLibrary;
use crate::host::{inbox_path, scanned, Fetched, Staged};
use crate::job::SendError;
use crate::stick::read_stick_files;

/// The label the stick of these tests is imported as.
pub const LABEL: &str = "STICK";

/// A stick of tracks by "Artist", each its own audio, all in the playlist "Set" (and any more
/// playlists asked for), in a folder called `STICK`.
pub struct TestStick {
    _dir: tempfile::TempDir,
    pub files: StickFiles,
    pub collection: StickCollection,
}

impl TestStick {
    /// Every title in "Set".
    pub fn of(titles: &[&str]) -> Self {
        Self::with_playlists(titles, &[("Set", titles)])
    }

    /// The tracks `titles`, and the playlists named with the titles they list.
    pub fn with_playlists(titles: &[&str], playlists: &[(&str, &[&str])]) -> Self {
        Self::build(titles, playlists, &[])
    }

    /// Every title in "Set", each with the beat `grid` (what the stick lists as its beats).
    pub fn with_grid(titles: &[&str], grid: library_ipc_client::BeatGridInfo) -> Self {
        Self::with_grids(titles, &vec![grid; titles.len()])
    }

    /// Every title in "Set", the n-th with the n-th of `grids`.
    pub fn with_grids(titles: &[&str], grids: &[library_ipc_client::BeatGridInfo]) -> Self {
        Self::build(titles, &[("Set", titles)], grids)
    }

    fn build(
        titles: &[&str],
        playlists: &[(&str, &[&str])],
        grids: &[library_ipc_client::BeatGridInfo],
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(LABEL);
        std::fs::create_dir(&root).unwrap();
        let tracks: Vec<export::StickTrack> = titles
            .iter()
            .enumerate()
            .map(|(at, title)| {
                let mut info = TrackInfo::new(ContentHash::new(format!("sha256:{:064x}", at + 1)));
                info.title = Some(title.to_string());
                info.artist = Some("Artist".to_string());
                info.beat_grid = grids.get(at).copied();
                export::StickTrack {
                    info,
                    year: None,
                    comment: None,
                    genre: None,
                    label: None,
                    cover: None,
                    placed: None,
                }
            })
            .collect();
        let playlists: Vec<export::StickPlaylist> = playlists
            .iter()
            .map(|(name, listed)| export::StickPlaylist {
                name: name.to_string(),
                tracks: listed
                    .iter()
                    .map(|title| {
                        let at = titles.iter().position(|t| t == title).unwrap();
                        tracks[at].clone()
                    })
                    .collect(),
            })
            .collect();
        let options = export::StickOptions {
            replace: false,
            dry_run: false,
            fs_policy: export::FsPolicy::Warn,
            today: export::Day {
                year: 2026,
                month: 12,
                day: 14,
            },
            probes: export::Probes::system(),
            waveforms: false,
            artwork: false,
            key_notation: Default::default(),
            force: false,
        };
        let planned = export::plan(&playlists, &root, &options).unwrap();
        export::build_stick(planned, |track, path| {
            // each its own audio: a frame more per track
            let at = tracks
                .iter()
                .position(|t| t.hash() == track.hash())
                .unwrap();
            let bytes = AiffBuilder::new().frames(4_410 + at as u32).build();
            std::fs::write(path, bytes).map_err(|e| export::StageError(e.to_string()))
        })
        .unwrap();
        let files = StickFiles::open(&root).unwrap();
        let collection = read_stick_files(&files).unwrap();
        Self {
            _dir: dir,
            files,
            collection,
        }
    }

    /// The audio of the track `title` becomes `bytes`, a file with the extension `ext` (`mp3`,
    /// `flac`): the file is written under a name of the same length (`One.aiff` becomes
    /// `One.flac`, or `One_.mp3`), and the name in the stick's database is changed in place, so
    /// the stick reads as rekordbox would have written it with that file. The database keeps the
    /// AIFF's size: an import takes a file's size from the file, never from the database.
    pub fn replace_audio(&mut self, title: &str, ext: &str, bytes: &[u8]) {
        let old = self.track(title).audio_path.clone();
        let suffix = if ext.len() == 4 {
            format!(".{ext}")
        } else {
            format!("_.{ext}")
        };
        let new = format!("{}{suffix}", old.strip_suffix(".aiff").expect("an AIFF"));
        assert_eq!(new.len(), old.len());
        let root = self.root().to_path_buf();
        std::fs::remove_file(root.join(old.trim_start_matches('/'))).unwrap();
        std::fs::write(root.join(new.trim_start_matches('/')), bytes).unwrap();
        let pdb = root.join(crate::stick::EXPORT_PDB);
        let mut db = std::fs::read(&pdb).unwrap();
        let utf16 =
            |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let mut patched = 0;
        for (from, to) in [
            (old.as_bytes().to_vec(), new.as_bytes().to_vec()),
            (utf16(&old), utf16(&new)),
        ] {
            let mut at = 0;
            while let Some(found) = db[at..].windows(from.len()).position(|w| w == from) {
                let start = at + found;
                db[start..start + from.len()].copy_from_slice(&to);
                at = start + from.len();
                patched += 1;
            }
        }
        assert!(patched > 0, "{old} is not in the database");
        std::fs::write(&pdb, db).unwrap();
        self.files = StickFiles::open(&root).unwrap();
        self.collection = read_stick_files(&self.files).unwrap();
        assert_eq!(self.track(title).audio_path, new);
    }

    /// Where the stick is (what a node mounts).
    pub fn root(&self) -> &Path {
        self.files.root()
    }

    pub fn track(&self, title: &str) -> &StickTrack {
        self.collection
            .tracks
            .iter()
            .find(|t| t.track.name == title)
            .unwrap()
    }

    pub fn track_ref(&self, title: &str) -> TrackRef {
        crate::track_ref(&self.track(title).track)
    }

    /// The content hash of the file of the track `title`.
    pub fn content(&self, title: &str) -> ContentHash {
        let file = scanned(&self.files, &self.track(title).audio_path).unwrap();
        hash_file(&file).unwrap().content
    }

    /// Where the file of the track `title` goes in the inbox.
    pub fn inbox(&self, title: &str) -> String {
        inbox_path(LABEL, &self.content(title), &self.track(title).audio_path)
            .unwrap()
            .as_str()
            .to_string()
    }

    pub fn refs(&self) -> Vec<TrackRef> {
        crate::host::track_refs(&self.collection)
    }
}

/// What a test does when the library is searched (on the library's thread, before it answers).
type SearchHook = Arc<Mutex<Option<Box<dyn FnMut() + Send>>>>;

/// The library tracks a search or `GetTrack` finds, by their hash.
type Tracks = Arc<Mutex<HashMap<ContentHash, TrackInfo>>>;

/// What a test does when the library is asked its status (on the library's thread, before it
/// answers): the job asks while it waits for its conversions.
type StatusHook = SearchHook;

/// Content hashes the library knows, as the track each is.
type Known = Arc<Mutex<HashMap<ContentHash, ContentHash>>>;
/// By inbox path: the file's content, and the track its conversion becomes.
type Converts = Arc<Mutex<HashMap<String, (ContentHash, ContentHash)>>>;

/// The library: facts kept in memory, `KnownFiles` from `known`, every search finds nothing.
/// Every ingest is a conversion that the next look at the status lists as done as `listed`
/// (what the list says, which a host must not take the track from); only then does `KnownFiles`
/// know the file, as the track `converts` says it became.
pub struct TestNode {
    pub library: FakeLibrary,
    pub known: Known,
    pub conversions: Arc<Mutex<Vec<InboxConversion>>>,
    pub converts: Converts,
    /// What `GetTrack` answers for a track (its audio properties above all).
    pub tracks: Tracks,
    searched: SearchHook,
    statused: StatusHook,
}

impl TestNode {
    pub fn new(listed: ContentHash) -> Self {
        let library = FakeLibrary::new();
        let known: Known = Arc::default();
        let conversions: Arc<Mutex<Vec<InboxConversion>>> = Arc::default();
        let converts: Converts = Arc::default();
        let tracks: Tracks = Arc::default();
        let (known_by, list, becomes) = (known.clone(), conversions.clone(), converts.clone());
        let by_hash = tracks.clone();
        let searched: SearchHook = Arc::default();
        let hook = searched.clone();
        let statused: StatusHook = Arc::default();
        let status_hook = statused.clone();
        library.answer(move |request| match request {
            LibraryRequest::GetTrack { hash } => by_hash
                .lock()
                .unwrap()
                .get(hash)
                .map(|info| LibraryResponse::Track(Box::new(info.clone()))),
            LibraryRequest::KnownFiles { files } => {
                let known = known_by.lock().unwrap();
                Some(LibraryResponse::KnownFilesResult(
                    files
                        .iter()
                        .map(|file| match known.get(&file.content) {
                            Some(entity) => FileMatch::Known {
                                entity: entity.clone(),
                                by: KnownTier::Content,
                                state: TrackState::Live,
                                others: 0,
                            },
                            None => FileMatch::New,
                        })
                        .collect(),
                ))
            }
            LibraryRequest::Search { .. } => {
                if let Some(hook) = hook.lock().unwrap().as_mut() {
                    hook();
                }
                Some(LibraryResponse::SearchResults(Vec::new()))
            }
            LibraryRequest::IngestFile { path, .. } => {
                list.lock().unwrap().push(InboxConversion {
                    path: path.clone(),
                    state: ConversionState::Queued,
                });
                Some(LibraryResponse::IngestResult(IngestResult::Pending {
                    message: "queued".into(),
                }))
            }
            LibraryRequest::GetStatus => {
                if let Some(hook) = status_hook.lock().unwrap().as_mut() {
                    hook();
                }
                let mut list = list.lock().unwrap();
                let said = list.clone();
                // what is queued now is done the next time, and known since
                for conversion in list.iter_mut() {
                    if conversion.state != ConversionState::Queued {
                        continue;
                    }
                    conversion.state = ConversionState::Done {
                        hash: listed.clone(),
                        warnings: Vec::new(),
                        already_in_library: false,
                    };
                    if let Some((content, entity)) =
                        becomes.lock().unwrap().get(conversion.path.as_str())
                    {
                        known_by
                            .lock()
                            .unwrap()
                            .insert(content.clone(), entity.clone());
                    }
                }
                Some(LibraryResponse::Status(ServiceStatus {
                    version: "0.61.0".into(),
                    tracks_indexed: 0,
                    facts_count: 0,
                    inbox_queue_size: 0,
                    uptime_seconds: 0,
                    unparseable_lines: 0,
                    newer_kinds: 0,
                    conversions: said,
                }))
            }
            _ => None,
        });
        Self {
            library,
            known,
            conversions,
            converts,
            tracks,
            searched,
            statused,
        }
    }

    /// The library has the track `entity`, as long as the file of `title` on the stick plays
    /// (and as many channels): what makes a stick file probably it.
    pub fn weighs_as(&self, stick: &TestStick, title: &str, entity: ContentHash) {
        let file = scanned(&stick.files, &stick.track(title).audio_path).unwrap();
        let mut opened = std::fs::File::open(&file.path).unwrap();
        let header = crate::pcm_header::aiff_header(file.size, &mut opened)
            .expect("the stick file is an AIFF with a header");
        self.track_of_length(entity, header.length_ms());
    }

    /// The library has the track `entity`, `length_ms` long: 44.1 kHz 16-bit stereo.
    pub fn track_of_length(&self, entity: ContentHash, length_ms: u64) {
        use library_ipc_client::{BitDepth, Channels, DurationMs, SampleRate};
        let mut info = TrackInfo::new(entity.clone());
        info.audio.sample_rate = Some(SampleRate::new(44_100));
        info.audio.bit_depth = Some(BitDepth::new(16));
        info.audio.channels = Some(Channels::new(2));
        info.audio.duration_ms = Some(DurationMs::new(length_ms));
        self.tracks.lock().unwrap().insert(entity, info);
    }

    /// Call `hook` whenever the library is searched, before it answers.
    pub fn on_search(&self, hook: impl FnMut() + Send + 'static) {
        *self.searched.lock().unwrap() = Some(Box::new(hook));
    }

    /// Call `hook` whenever the library is asked its status, before it answers.
    pub fn on_status(&self, hook: impl FnMut() + Send + 'static) {
        *self.statused.lock().unwrap() = Some(Box::new(hook));
    }

    /// Once converted, the file of `title` is the track `entity`.
    pub fn converts(&self, stick: &TestStick, title: &str, entity: ContentHash) {
        self.converts
            .lock()
            .unwrap()
            .insert(stick.inbox(title), (stick.content(title), entity));
    }

    /// The library has the file `content` as the track `entity`.
    pub fn has(&self, content: ContentHash, entity: ContentHash) {
        self.known.lock().unwrap().insert(content, entity);
    }

    /// The library tracks a fact was written to.
    pub fn written_to(&self) -> HashSet<ContentHash> {
        self.library
            .writes()
            .into_iter()
            .filter_map(|request| match request {
                LibraryRequest::WriteFact { hash, .. } => Some(hash),
                _ => None,
            })
            .collect()
    }

    /// The inbox paths the library was asked to ingest, in order.
    pub fn ingested(&self) -> Vec<String> {
        self.library
            .requests()
            .into_iter()
            .filter_map(|request| match request {
                LibraryRequest::IngestFile { path, .. } => Some(path.as_str().to_string()),
                _ => None,
            })
            .collect()
    }
}

/// An inbox: every delivery is kept by its inbox path; `refuse` answers the deliveries of a
/// path with those errors first. Every fetch hashes the stick file where it is (as the CLI
/// does); one that `stages` leaves a copy too, as the node does, named by the file's pdb path,
/// and the copies put in place and let go are kept.
#[derive(Default)]
pub struct TestInbox {
    pub deliveries: RefCell<Vec<String>>,
    pub refuse: RefCell<HashMap<String, VecDeque<SendError>>>,
    /// The files fetched (read), by pdb path, in order; and what a fetch of one answers first.
    pub fetches: RefCell<Vec<String>>,
    pub refuse_fetch: RefCell<HashMap<String, VecDeque<SendError>>>,
    pub stages: bool,
    /// Staged copies put in place by a delivery, and let go, by pdb path.
    pub placed: RefCell<Vec<String>>,
    /// Whether each delivery was handed a staged copy, in order.
    pub with_copy: RefCell<Vec<bool>>,
    pub discarded: RefCell<Vec<String>>,
}

impl TestInbox {
    /// An inbox whose fetches leave a copy, as the node's do.
    pub fn staging() -> Self {
        Self {
            stages: true,
            ..Self::default()
        }
    }

    /// The fetch port of a transport over this inbox: a copy is left only when one is kept and
    /// the inbox stages.
    pub fn fetch(&self, file: &ScanFile, keep: crate::job::Keep) -> Result<Fetched, SendError> {
        self.fetches.borrow_mut().push(file.name.clone());
        if let Some(error) = self
            .refuse_fetch
            .borrow_mut()
            .get_mut(&file.name)
            .and_then(VecDeque::pop_front)
        {
            return Err(error);
        }
        let hashes = hash_file(file)
            .map_err(|e| SendError::Failed(crate::host::read_failure(e.kind(), &e.to_string())))?;
        Ok(Fetched {
            hashes,
            staged: (self.stages && keep == crate::job::Keep::Copy)
                .then(|| Staged(file.name.clone().into())),
        })
    }

    /// The deliver port of a transport over this inbox.
    pub fn deliver(
        &self,
        _: &ScanFile,
        _: &ContentHash,
        inbox: &InboxPath,
        staged: Option<&Staged>,
    ) -> Result<InboxPath, SendError> {
        let path = inbox.as_str().to_string();
        self.deliveries.borrow_mut().push(path);
        self.with_copy.borrow_mut().push(staged.is_some());
        if let Some(error) = self
            .refuse
            .borrow_mut()
            .get_mut(inbox.as_str())
            .and_then(VecDeque::pop_front)
        {
            return Err(error);
        }
        if let Some(staged) = staged {
            self.placed
                .borrow_mut()
                .push(staged.0.to_string_lossy().into_owned());
        }
        Ok(inbox.clone())
    }

    /// The discard port of a transport over this inbox.
    pub fn discard(&self, staged: &Staged) {
        self.discarded
            .borrow_mut()
            .push(staged.0.to_string_lossy().into_owned());
    }
}
