//! What the import of a drive asks of the library: which files it holds (`KnownFiles`, ADR-046)
//! and to ingest a copy from the inbox (`IngestFile`, ADR-020).
//!
//! A trait, so the import is tested against a fake that answers as it is told.

use crate::import::library::LibraryError;
use library_ipc_client::{FileIdentity, FileMatch, InboxPath, IngestResult, LibraryClient};
use music_facts::{FactSource, MusicValue};
use std::time::Duration;

/// The library, as the import of a drive needs it.
pub trait ImportLibrary: Send + Sync {
    /// What the library holds of each of `files` (at most `MAX_KNOWN_FILES`), in order.
    fn known_files(&self, files: &[FileIdentity]) -> Result<Vec<FileMatch>, LibraryError>;
    /// Ingest the file at `path` of the inbox, as the import's own source.
    fn ingest(&self, path: &InboxPath) -> Result<IngestResult, LibraryError>;
}

/// The facts the import states about each file it ingests: where it came from.
pub(crate) fn provenance() -> Vec<MusicValue> {
    vec![MusicValue::Source("usb".to_string())]
}

/// Who ingests the files an import of a drive copies: the music import and the rekordbox import
/// alike.
pub(crate) fn import_writer() -> FactSource {
    FactSource::new("mdma-usb", env!("CARGO_PKG_VERSION"), "Import")
}

/// The library over its IPC socket.
pub struct IpcImportLibrary {
    client: LibraryClient,
    writer: FactSource,
}

/// An ingest reads the whole file and may start a conversion: it takes a while on a big one.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

impl IpcImportLibrary {
    /// Connect to the library at `address`. The dial does not wait for the library: a request made
    /// before it is up fails, and is the import's to report.
    pub fn connect(address: &str) -> Result<Self, LibraryError> {
        let client = LibraryClient::connect_with_timeout(address, REQUEST_TIMEOUT)
            .map_err(|e| LibraryError(format!("cannot reach the library: {e}")))?;
        Ok(Self {
            client,
            writer: import_writer(),
        })
    }
}

impl ImportLibrary for IpcImportLibrary {
    fn known_files(&self, files: &[FileIdentity]) -> Result<Vec<FileMatch>, LibraryError> {
        self.client
            .known_files(files)
            .map_err(|e| LibraryError(e.to_string()))
    }

    fn ingest(&self, path: &InboxPath) -> Result<IngestResult, LibraryError> {
        self.client
            .ingest_file_as(path, &self.writer, provenance())
            .map_err(|e| LibraryError(e.to_string()))
    }
}

/// The library over its IPC socket at `address`, as the rekordbox import connects to it: a
/// connection per job, made on the job's thread (`mdma_client`'s backend, which the shared host
/// of the stick import takes).
pub fn rekordbox_library(address: String) -> super::ConnectLibrary {
    std::sync::Arc::new(move || {
        LibraryClient::connect_with_timeout(&address, REQUEST_TIMEOUT)
            .map(mdma_client::LibraryBackend::Direct)
            .map_err(|e| format!("cannot reach the library: {e}"))
    })
}

#[cfg(test)]
pub mod fake {
    //! A library that knows what it is told, and notes what it is asked to ingest.

    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct State {
        /// What `known_files` says of a content hash; `New` for the rest.
        known: HashMap<String, FileMatch>,
        /// What `ingest` answers for an inbox path that ends with the key; success for the rest.
        ingests: Vec<(String, Result<IngestResult, LibraryError>)>,
        asked: Vec<usize>,
        ingested: Vec<String>,
        fail_known: bool,
    }

    type Hook = std::sync::Arc<dyn Fn() + Send + Sync>;

    #[derive(Default)]
    pub struct FakeImportLibrary {
        state: Mutex<State>,
        on_ingest: Mutex<Option<Hook>>,
        on_known: Mutex<Option<Hook>>,
    }

    impl FakeImportLibrary {
        /// Call `hook` after every `known_files` (on the plan's thread, nothing of the fake locked).
        pub fn after_each_known_files(&self, hook: impl Fn() + Send + Sync + 'static) {
            *self.on_known.lock().unwrap() = Some(std::sync::Arc::new(hook));
        }

        /// Call `hook` after every ingest (on the import's thread, with nothing of the fake
        /// locked): the way a test does something at a known point of the copy.
        pub fn after_each_ingest(&self, hook: impl Fn() + Send + Sync + 'static) {
            *self.on_ingest.lock().unwrap() = Some(std::sync::Arc::new(hook));
        }

        /// The library holds `content` as `found`.
        pub fn knows(&self, content: &str, found: FileMatch) {
            self.state
                .lock()
                .unwrap()
                .known
                .insert(content.to_string(), found);
        }

        /// An ingest of a path ending in `suffix` answers `result` (the latest said wins).
        pub fn ingest_answers(&self, suffix: &str, result: Result<IngestResult, LibraryError>) {
            self.state
                .lock()
                .unwrap()
                .ingests
                .push((suffix.to_string(), result));
        }

        pub fn fail_known_files(&self) {
            self.state.lock().unwrap().fail_known = true;
        }

        /// The inbox paths asked to be ingested, in order.
        pub fn ingested(&self) -> Vec<String> {
            self.state.lock().unwrap().ingested.clone()
        }

        /// How many files each `known_files` request asked about.
        pub fn asked(&self) -> Vec<usize> {
            self.state.lock().unwrap().asked.clone()
        }
    }

    impl ImportLibrary for FakeImportLibrary {
        fn known_files(&self, files: &[FileIdentity]) -> Result<Vec<FileMatch>, LibraryError> {
            let answer = {
                let mut state = self.state.lock().unwrap();
                state.asked.push(files.len());
                if state.fail_known {
                    return Err(LibraryError("cannot reach the library: gone".into()));
                }
                files
                    .iter()
                    .map(|f| {
                        state
                            .known
                            .get(f.content.as_str())
                            .cloned()
                            .unwrap_or(FileMatch::New)
                    })
                    .collect()
            };
            let hook = self.on_known.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook();
            }
            Ok(answer)
        }

        fn ingest(&self, path: &InboxPath) -> Result<IngestResult, LibraryError> {
            let found = {
                let mut state = self.state.lock().unwrap();
                state.ingested.push(path.as_str().to_string());
                state
                    .ingests
                    .iter()
                    .rev()
                    .find(|(suffix, _)| path.as_str().ends_with(suffix.as_str()))
                    .map(|(_, result)| result.clone())
            };
            let hook = self.on_ingest.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook();
            }
            found.unwrap_or_else(|| {
                Ok(IngestResult::Success {
                    hash: None,
                    message: "ingested".into(),
                    warnings: Vec::new(),
                })
            })
        }
    }
}
