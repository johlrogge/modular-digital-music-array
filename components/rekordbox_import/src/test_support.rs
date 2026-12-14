//! Helpers for the tests of this crate and of the crates that use it (feature
//! `test-support`): an in-process library that keeps the facts it is sent and projects them
//! back, the way the real one does.

use library_ipc_client::{
    user_fact_source, ContentHash, CueInfo, EnergyLevel, FactSource, LibraryRequest,
    LibraryResponse, MusicValue, OpaqueValue, OpenMusicValue, ProtocolError, ServiceFactList,
    ServiceKey, TrackInfo,
};
use mdma_client::test_support::{serve, track};
use mdma_client::LibraryBackend;
use music_facts::{display_open, FactTag};
use rekordbox_roundtrip::Stars;
use rekordbox_xml::RekordboxTrack;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// The content hash of the track named `c` (`sha256:` and 64 times `c`).
pub fn hash(c: char) -> ContentHash {
    ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
}

/// The facts of each track, each with the source that asserted it.
type Stored = Arc<Mutex<HashMap<String, Vec<(OpenMusicValue, FactSource)>>>>;
/// Every fact ever asserted of each track, in log order: what `GetFacts` lists (a retract
/// does not take an assertion out of the log).
type History = Arc<Mutex<HashMap<String, Vec<OpenMusicValue>>>>;
/// Hashes the library answers to as another track (a short or otherwise spelled hash).
type Aliases = Arc<Mutex<HashMap<String, String>>>;
/// The content of each playlist written, by name.
type Playlists = Arc<Mutex<HashMap<String, String>>>;

/// Projects what was written the way the library does: the last BPM, key, grid, energy and
/// tag, every distinct cue. A service fact (an unknown attribute) shows in no projection.
fn project(key: &str, facts: &[OpenMusicValue]) -> TrackInfo {
    let mut t = track(key);
    for fact in facts {
        let OpenMusicValue::Known(fact) = fact else {
            continue;
        };
        match fact.clone() {
            MusicValue::Title(v) => t.title = Some(v.as_str().to_owned()),
            MusicValue::Artist(v) => t.artist = Some(v.as_str().to_owned()),
            MusicValue::Album(v) => t.album = Some(v.as_str().to_owned()),
            MusicValue::TrackNumber(v) => t.track_number = Some(v.value()),
            MusicValue::DiscNumber(v) => t.disc_number = Some(v.value()),
            MusicValue::AlbumArtist(v) => t.album_artist = Some(v.as_str().to_owned()),
            MusicValue::Year(v) => t.year = Some(v.value()),
            MusicValue::RecordingYear(v) => t.recording_year = Some(v.value()),
            MusicValue::MainGenre(v) => t.genre = Some(v),
            MusicValue::FullGenre(v) => t.full_genre = Some(v),
            MusicValue::Label(v) => t.label = Some(v),
            MusicValue::Comment(v) => t.comment = Some(v),
            MusicValue::Isrc(v) => t.isrc = Some(v.to_string()),
            MusicValue::Bpm(b) => t.bpm = Some(b),
            MusicValue::Key(k) => t.key = Some(k),
            MusicValue::BeatGrid(grid) => t.beat_grid = Some(grid),
            MusicValue::Energy(energy) => t.energy = Some(energy),
            MusicValue::MemoryCue {
                position_ms,
                kind,
                label,
                index,
            } => {
                let cue = CueInfo {
                    position_ms,
                    kind,
                    label,
                    index,
                };
                if !t.memory_cues.contains(&cue) {
                    t.memory_cues.push(cue);
                }
            }
            _ => {}
        }
    }
    t
}

/// The current service facts of `namespace` among live `facts`: the last value of each key,
/// as the library's `GetServiceFacts` gives them.
fn current_service(namespace: &str, facts: &[OpenMusicValue]) -> ServiceFactList {
    let mut current = ServiceFactList::new();
    for fact in facts {
        let (FactTag::Service(key), OpenMusicValue::Unknown(unknown)) = (FactTag::of(fact), fact)
        else {
            continue;
        };
        if key.namespace() != namespace {
            continue;
        }
        let value = OpaqueValue::new(unknown.v.clone()).expect("a small value");
        current.retain(|(k, _)| *k != key);
        current.push((key, value));
    }
    current
}

/// A library that keeps the facts it is sent per track and source, projects them back (the
/// last of each kind shows), and remembers every request it was sent. A retract removes a
/// fact equal to the value it names and asserted by the same source, as the real store does;
/// `GetFacts` lists the history, retracted assertions included, as the real log does.
pub struct FakeLibrary {
    pub backend: LibraryBackend,
    requests: Arc<Mutex<Vec<LibraryRequest>>>,
    stored: Stored,
    history: History,
    /// `GetServiceFacts` is refused (a node from before it).
    refuse_service: Arc<Mutex<bool>>,
    aliases: Aliases,
    playlists: Playlists,
}

impl Default for FakeLibrary {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeLibrary {
    /// A library that answers for every track, none of which has a fact yet.
    pub fn new() -> Self {
        Self::serving(None)
    }

    /// The tracks given, each with the energy the user has asserted (if any); the library
    /// knows no other track.
    pub fn with(tracks: &[(char, Option<u8>)]) -> Self {
        let user = user_fact_source("0");
        let lib = Self::serving(Some(tracks.iter().map(|(c, _)| hash(*c)).collect()));
        for (c, energy) in tracks {
            let hash = hash(*c);
            if let Some(n) = energy {
                let level = EnergyLevel::new(*n).unwrap();
                lib.seed(&hash, MusicValue::Energy(level), user.clone());
            }
        }
        lib
    }

    fn serving(only: Option<HashSet<ContentHash>>) -> Self {
        let stored: Stored = Arc::new(Mutex::new(HashMap::new()));
        let facts = stored.clone();
        let history: History = Arc::new(Mutex::new(HashMap::new()));
        let log_of = history.clone();
        let refuse_service = Arc::new(Mutex::new(false));
        let refusing = refuse_service.clone();
        let aliases: Aliases = Arc::new(Mutex::new(HashMap::new()));
        let names = aliases.clone();
        let playlists: Playlists = Arc::new(Mutex::new(HashMap::new()));
        let lists = playlists.clone();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let address = nng_transport::unique_inproc("rekordbox-library");
        serve(&address, move |request| {
            let request: LibraryRequest = serde_json::from_slice(request).expect("a request");
            log.lock().unwrap().push(request.clone());
            let mut facts = facts.lock().unwrap();
            let key_of = |hash: &ContentHash| {
                names
                    .lock()
                    .unwrap()
                    .get(hash.as_str())
                    .cloned()
                    .unwrap_or_else(|| hash.as_str().to_owned())
            };
            let unknown = |hash: &ContentHash| {
                only.as_ref()
                    .is_some_and(|only| !only.contains(&ContentHash::new(key_of(hash))))
            };
            let response = match request {
                LibraryRequest::GetTrack { hash } if unknown(&hash) => {
                    LibraryResponse::Error(ProtocolError::TrackNotFound {
                        hash: hash.as_str().to_owned(),
                    })
                }
                LibraryRequest::GetTrack { hash } => {
                    let key = key_of(&hash);
                    let values: Vec<OpenMusicValue> = facts
                        .get(&key)
                        .map_or_else(Vec::new, |f| f.iter().map(|(v, _)| v.clone()).collect());
                    LibraryResponse::Track(Box::new(project(&key, &values)))
                }
                // The raw list of the facts, as the library gives it: the history, in log
                // order, as display name and text.
                LibraryRequest::GetFacts { hash, .. } if unknown(&hash) => {
                    LibraryResponse::Error(ProtocolError::TrackNotFound {
                        hash: hash.as_str().to_owned(),
                    })
                }
                LibraryRequest::GetFacts { hash, .. } => {
                    let key = key_of(&hash);
                    LibraryResponse::Facts {
                        hash: ContentHash::new(key.clone()),
                        facts: log_of
                            .lock()
                            .unwrap()
                            .get(&key)
                            .map_or_else(Vec::new, |f| f.iter().map(display_open).collect()),
                    }
                }
                LibraryRequest::GetServiceFacts { .. } if *refusing.lock().unwrap() => {
                    LibraryResponse::Error(ProtocolError::InvalidRequest {
                        message: "unknown variant `GetServiceFacts`".into(),
                    })
                }
                LibraryRequest::GetServiceFacts {
                    hash, namespace, ..
                } => {
                    let key = key_of(&hash);
                    let live: Vec<OpenMusicValue> = facts
                        .get(&key)
                        .map_or_else(Vec::new, |f| f.iter().map(|(v, _)| v.clone()).collect());
                    LibraryResponse::ServiceFacts {
                        hash: ContentHash::new(key),
                        facts: current_service(&namespace, &live),
                    }
                }
                LibraryRequest::WriteFact {
                    hash, fact, source, ..
                } => {
                    let key = key_of(&hash);
                    log_of
                        .lock()
                        .unwrap()
                        .entry(key.clone())
                        .or_default()
                        .push(fact.clone());
                    facts
                        .entry(key)
                        .or_default()
                        .push((fact, source.unwrap_or_else(|| user_fact_source("0"))));
                    LibraryResponse::FactWritten
                }
                LibraryRequest::RetractFact {
                    hash, fact, source, ..
                } => {
                    let by = source.unwrap_or_else(|| user_fact_source("0"));
                    let stored = facts.entry(key_of(&hash)).or_default();
                    match stored
                        .iter()
                        .position(|(f, s)| *f == fact && s.same_source(&by))
                    {
                        Some(at) => {
                            stored.remove(at);
                            LibraryResponse::FactRetracted
                        }
                        None => LibraryResponse::NothingToRetract,
                    }
                }
                LibraryRequest::PlaylistNew { name, content } => {
                    let mut lists = lists.lock().unwrap();
                    if lists.contains_key(name.as_str()) {
                        LibraryResponse::Error(ProtocolError::PlaylistAlreadyExists {
                            name: name.to_string(),
                        })
                    } else {
                        lists.insert(name.as_str().to_owned(), content.clone());
                        LibraryResponse::PlaylistContent(content)
                    }
                }
                LibraryRequest::PlaylistReplace { name, content } => {
                    lists
                        .lock()
                        .unwrap()
                        .insert(name.as_str().to_owned(), content.clone());
                    LibraryResponse::PlaylistContent(content)
                }
                other => LibraryResponse::Error(ProtocolError::Internal {
                    message: format!("unexpected {other:?}"),
                }),
            };
            serde_json::to_vec(&response).expect("a response")
        });
        Self {
            backend: LibraryBackend::connect_direct(&address).expect("connect"),
            requests,
            stored,
            history,
            refuse_service,
            aliases,
            playlists,
        }
    }

    /// The content of the playlist `name`, as the last write left it.
    pub fn playlist(&self, name: &str) -> Option<String> {
        self.playlists.lock().unwrap().get(name).cloned()
    }

    /// The library answers to `spelling` as it does to `track`: the same library track by
    /// another hash (a short one, a hash it merged).
    pub fn alias(&self, spelling: &ContentHash, track: &ContentHash) {
        self.aliases
            .lock()
            .unwrap()
            .insert(spelling.as_str().to_owned(), track.as_str().to_owned());
    }

    /// A fact the library already holds for `hash`, asserted by `source` (not by the import
    /// under test: an earlier import, the user).
    pub fn seed(&self, hash: &ContentHash, fact: MusicValue, source: FactSource) {
        self.seed_open(hash, fact.into(), source);
    }

    fn seed_open(&self, hash: &ContentHash, fact: OpenMusicValue, source: FactSource) {
        self.history
            .lock()
            .unwrap()
            .entry(hash.as_str().to_owned())
            .or_default()
            .push(fact.clone());
        self.stored
            .lock()
            .unwrap()
            .entry(hash.as_str().to_owned())
            .or_default()
            .push((fact, source));
    }

    /// The service fact `key` with the JSON `value` (dotted tag, as the owned log holds it).
    fn service_value(key: &str, value: serde_json::Value) -> OpenMusicValue {
        music_facts::dotted_service_value(
            &ServiceKey::new(key).expect("a service key"),
            OpaqueValue::new(value).expect("a small value"),
        )
    }

    /// A service fact (`key` and its JSON `value`) the library already holds for `hash`, as
    /// the user's.
    pub fn seed_service(&self, hash: &ContentHash, key: &str, value: serde_json::Value) {
        self.seed_open(hash, Self::service_value(key, value), user_fact_source("0"));
    }

    /// The user retracts the service fact `key` with `value` that [`Self::seed_service`] seeded.
    pub fn retract_service(&self, hash: &ContentHash, key: &str, value: serde_json::Value) {
        let fact = Self::service_value(key, value);
        let mut stored = self.stored.lock().unwrap();
        let facts = stored.entry(hash.as_str().to_owned()).or_default();
        let at = facts
            .iter()
            .position(|(f, _)| *f == fact)
            .expect("the seeded fact");
        facts.remove(at);
    }

    /// From now on `GetServiceFacts` is refused, as a node from before it refuses it.
    pub fn refuse_service_facts(&self) {
        *self.refuse_service.lock().unwrap() = true;
    }

    /// The typed facts the library holds for `hash` now.
    pub fn facts_of(&self, hash: &ContentHash) -> Vec<MusicValue> {
        self.stored
            .lock()
            .unwrap()
            .get(hash.as_str())
            .map_or_else(Vec::new, |facts| {
                facts
                    .iter()
                    .filter_map(|(f, _)| match f {
                        OpenMusicValue::Known(value) => Some(value.clone()),
                        OpenMusicValue::Unknown(_) => None,
                    })
                    .collect()
            })
    }

    /// The text of the service fact `key` of `hash`, as `GetFacts` lists it (compact JSON),
    /// every value ever written, in the order written.
    pub fn service_facts_of(&self, hash: &ContentHash, key: &str) -> Vec<String> {
        let (_, facts) = self.backend.get_facts(hash).expect("facts");
        facts
            .into_iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v)
            .collect()
    }

    /// Every write and retract the library was sent.
    pub fn writes(&self) -> Vec<LibraryRequest> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| {
                matches!(
                    r,
                    LibraryRequest::WriteFact { .. } | LibraryRequest::RetractFact { .. }
                )
            })
            .cloned()
            .collect()
    }

    /// How many writes and retracts the library was sent.
    pub fn write_count(&self) -> usize {
        self.writes().len()
    }

    pub fn energy(&self, c: char) -> Option<EnergyLevel> {
        self.backend.get_track(&hash(c)).unwrap().energy
    }
}

/// A rekordbox track by `Artist` called `name`, with rekordbox's `rating` (0 to 255).
pub fn rb(name: &str, rating: u32) -> RekordboxTrack {
    RekordboxTrack {
        name: name.to_string(),
        artist: "Artist".to_string(),
        rating,
        ..RekordboxTrack::default()
    }
}

/// `n` stars (0 to 5).
pub fn stars(n: u8) -> Stars {
    Stars::new(n).unwrap()
}

/// Energy level `n` (1 to 10).
pub fn level(n: u8) -> EnergyLevel {
    EnergyLevel::new(n).unwrap()
}
