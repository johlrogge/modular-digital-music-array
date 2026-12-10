//! Helpers for the tests of this crate and of the crates that use it (feature
//! `test-support`): an in-process library that keeps the energy it is sent.

use library_ipc_client::{
    user_fact_source, ContentHash, EnergyLevel, FactSource, LibraryRequest, LibraryResponse,
    MusicValue, OpenMusicValue, ProtocolError, TrackInfo,
};
use mdma_client::test_support::{serve, track};
use mdma_client::LibraryBackend;
use rekordbox_roundtrip::Stars;
use rekordbox_xml::RekordboxTrack;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// The content hash of the track named `c` (`sha256:` and 64 times `c`).
pub fn hash(c: char) -> ContentHash {
    ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
}

/// A library that keeps the energy asserted per track and source, shows the last
/// live one, and remembers every request it was sent.
pub struct FakeLibrary {
    pub backend: LibraryBackend,
    requests: Arc<Mutex<Vec<LibraryRequest>>>,
}

impl FakeLibrary {
    /// The tracks given, each with the energy the user has asserted (if any).
    pub fn with(tracks: &[(char, Option<u8>)]) -> Self {
        let user = user_fact_source("0");
        let state: Mutex<HashMap<String, Vec<(u8, FactSource)>>> = Mutex::new(
            tracks
                .iter()
                .map(|(c, e)| {
                    let asserted = e.iter().map(|n| (*n, user.clone())).collect();
                    (hash(*c).as_str().to_string(), asserted)
                })
                .collect(),
        );
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let address = nng_transport::unique_inproc("exchange-library");
        serve(&address, move |request| {
            let request: LibraryRequest = serde_json::from_slice(request).expect("a request");
            log.lock().unwrap().push(request.clone());
            let mut state = state.lock().unwrap();
            let response = match request {
                LibraryRequest::GetTrack { hash } => match state.get(hash.as_str()) {
                    Some(asserted) => LibraryResponse::Track(Box::new(TrackInfo {
                        energy: asserted.last().map(|(n, _)| EnergyLevel::new(*n).unwrap()),
                        ..track(hash.as_str())
                    })),
                    None => LibraryResponse::Error(ProtocolError::TrackNotFound {
                        hash: hash.as_str().to_owned(),
                    }),
                },
                LibraryRequest::WriteFact {
                    hash,
                    fact: OpenMusicValue::Known(MusicValue::Energy(level)),
                    source,
                    ..
                } => {
                    state.entry(hash.as_str().to_owned()).or_default().push((
                        level.value(),
                        source.unwrap_or_else(|| user_fact_source("0")),
                    ));
                    LibraryResponse::FactWritten
                }
                LibraryRequest::RetractFact {
                    hash,
                    fact: OpenMusicValue::Known(MusicValue::Energy(level)),
                    source,
                    ..
                } => {
                    let by = source.unwrap_or_else(|| user_fact_source("0"));
                    let asserted = state.entry(hash.as_str().to_owned()).or_default();
                    let before = asserted.len();
                    asserted.retain(|(n, s)| *n != level.value() || !s.same_source(&by));
                    if asserted.len() < before {
                        LibraryResponse::FactRetracted
                    } else {
                        LibraryResponse::NothingToRetract
                    }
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
        }
    }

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
