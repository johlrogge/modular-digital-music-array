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
use crate::host::{inbox_path, scanned};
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
                export::StickTrack {
                    info,
                    year: None,
                    comment: None,
                    genre: None,
                    label: None,
                    cover: None,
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
    searched: SearchHook,
}

impl TestNode {
    pub fn new(listed: ContentHash) -> Self {
        let library = FakeLibrary::new();
        let known: Known = Arc::default();
        let conversions: Arc<Mutex<Vec<InboxConversion>>> = Arc::default();
        let converts: Converts = Arc::default();
        let (known_by, list, becomes) = (known.clone(), conversions.clone(), converts.clone());
        let searched: SearchHook = Arc::default();
        let hook = searched.clone();
        library.answer(move |request| match request {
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
            searched,
        }
    }

    /// Call `hook` whenever the library is searched, before it answers.
    pub fn on_search(&self, hook: impl FnMut() + Send + 'static) {
        *self.searched.lock().unwrap() = Some(Box::new(hook));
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
/// path with those errors first.
#[derive(Default)]
pub struct TestInbox {
    pub deliveries: RefCell<Vec<String>>,
    pub refuse: RefCell<HashMap<String, VecDeque<SendError>>>,
}

impl TestInbox {
    /// The deliver port of a transport over this inbox.
    pub fn deliver(
        &self,
        _: &ScanFile,
        _: &ContentHash,
        inbox: &InboxPath,
    ) -> Result<InboxPath, SendError> {
        let path = inbox.as_str().to_string();
        self.deliveries.borrow_mut().push(path);
        if let Some(error) = self
            .refuse
            .borrow_mut()
            .get_mut(inbox.as_str())
            .and_then(VecDeque::pop_front)
        {
            return Err(error);
        }
        Ok(inbox.clone())
    }
}
