//! What an import asks of the library, and how it asks (ADR-039 §4, §6.5).
//!
//! A trait, so the importer is tested against a fake that folds what it is told through the real
//! `RecordingsProjection` and answers its reads from that: a test reads back what the importer
//! wrote, not what it meant to write.

use library_ipc_client::LibraryClient;
use library_ipc_protocol::{user_fact_source, LayerName, RecordingInfo, TakeRow};
use music_facts::{FactSource, ServiceValue, Subject};
use recordings_facts::SourceDevice;
use std::time::Duration;
use thiserror::Error;

/// Why the library could not be asked or refused. The text is what to show.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct LibraryError(pub String);

/// The library, as the importer needs it.
pub trait RecordingsLibrary: Send + Sync {
    /// The takes of the recordings layer with their imports; with a `device`, only the takes it
    /// imported, each with that device's imports.
    fn list_takes(&self, device: Option<&SourceDevice>) -> Result<Vec<TakeRow>, LibraryError>;
    /// Every active recording (not binned, not purged), with its parts in chain order.
    fn list_recordings(&self) -> Result<Vec<RecordingInfo>, LibraryError>;
    /// The recordings `list_recordings` hides: the binned and the purged ones, each with its
    /// `state` (ADR-039 §11).
    fn list_binned_recordings(&self) -> Result<Vec<RecordingInfo>, LibraryError>;
    /// Every recording, whatever its state: the binned and purged ones first, then the active.
    ///
    /// The binned list is asked **first** on purpose: a library from before the bin cannot parse
    /// that request and fails here, before anything is written on the strength of a list that
    /// would show a binned recording as active.
    fn list_all_recordings(&self) -> Result<Vec<RecordingInfo>, LibraryError> {
        let mut all = self.list_binned_recordings()?;
        all.extend(self.list_recordings()?);
        Ok(all)
    }
    /// Write `facts` about `subject` to the recordings layer, as one batch: all of them or none.
    fn write(&self, subject: Subject, facts: Vec<ServiceValue>) -> Result<(), LibraryError>;
    /// As [`write`](Self::write), for facts a person stated (a recording's title): written as
    /// the user's source (`library_ipc_protocol::user_fact_source`), shared by every UI, and not
    /// as the importer's, so that an edit is told from what an import wrote.
    fn write_user_edit(
        &self,
        subject: Subject,
        facts: Vec<ServiceValue>,
    ) -> Result<(), LibraryError>;
}

/// The library over its IPC socket.
pub struct IpcLibrary {
    client: LibraryClient,
    source: FactSource,
}

/// The library's socket on the node.
pub const LIBRARY_SOCKET: &str = "ipc:///run/mdma/library.sock";

/// How long a request to the library may take: a fact write is one ACID batch.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

impl IpcLibrary {
    /// Connect to the library at `address`. The dial does not wait for the library: mdma-usb may
    /// start first, and a request made before the library is up fails and is the import's to
    /// report.
    pub fn connect(address: &str) -> Result<Self, LibraryError> {
        let client = LibraryClient::connect_with_timeout(address, REQUEST_TIMEOUT)
            .map_err(|e| LibraryError(format!("cannot reach the library: {e}")))?;
        Ok(Self {
            client,
            source: FactSource::new("mdma-usb", env!("CARGO_PKG_VERSION"), "Import"),
        })
    }
}

impl RecordingsLibrary for IpcLibrary {
    fn list_takes(&self, device: Option<&SourceDevice>) -> Result<Vec<TakeRow>, LibraryError> {
        self.client
            .list_takes(device)
            .map_err(|e| LibraryError(e.to_string()))
    }

    fn list_recordings(&self) -> Result<Vec<RecordingInfo>, LibraryError> {
        self.client
            .list_recordings()
            .map_err(|e| LibraryError(e.to_string()))
    }

    fn list_binned_recordings(&self) -> Result<Vec<RecordingInfo>, LibraryError> {
        self.client
            .list_binned_recordings()
            .map_err(|e| LibraryError(e.to_string()))
    }

    fn write(&self, subject: Subject, facts: Vec<ServiceValue>) -> Result<(), LibraryError> {
        self.client
            .write_subject_facts(LayerName::Recordings, &subject, facts, &self.source)
            .map(|_| ())
            .map_err(|e| LibraryError(e.to_string()))
    }

    fn write_user_edit(
        &self,
        subject: Subject,
        facts: Vec<ServiceValue>,
    ) -> Result<(), LibraryError> {
        let source = user_fact_source(env!("CARGO_PKG_VERSION"));
        self.client
            .write_subject_facts(LayerName::Recordings, &subject, facts, &source)
            .map(|_| ())
            .map_err(|e| LibraryError(e.to_string()))
    }
}

#[cfg(test)]
pub mod fake {
    //! A library that keeps the lines it was written and folds them with the real projection.

    use super::*;
    use chrono::DateTime;
    use library_projection::recordings::RecordingsProjection;
    use music_facts::ContentHash;
    use stainless_facts::{Fact, Operation};
    use std::sync::Mutex;

    /// One write the library was given: the subject's entity and the keys, in order.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Written {
        pub entity: String,
        pub keys: Vec<String>,
    }

    #[derive(Default)]
    struct State {
        lines: Vec<String>,
        writes: Vec<Written>,
        asks: Vec<String>,
        fail_writes: bool,
        fail_reads: bool,
        /// A library from before the bin: it cannot parse `ListBinnedRecordings`.
        fail_binned_reads: bool,
    }

    pub struct FakeLibrary {
        state: Mutex<State>,
        source: FactSource,
    }

    impl FakeLibrary {
        pub fn new() -> Self {
            Self {
                state: Mutex::default(),
                source: FactSource::new("mdma-usb", env!("CARGO_PKG_VERSION"), "Import"),
            }
        }

        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(|p| p.into_inner())
        }

        /// The layer's log folded, as the library's own reads fold it.
        pub fn projection(&self) -> RecordingsProjection {
            let state = self.state();
            RecordingsProjection::project(state.lines.iter().map(String::as_str))
        }

        pub fn lines(&self) -> Vec<String> {
            self.state().lines.clone()
        }

        /// The source of every line written, in order.
        pub fn sources(&self) -> Vec<FactSource> {
            self.lines()
                .iter()
                .map(|line| {
                    let fact: Fact<ContentHash, ServiceValue, FactSource> =
                        serde_json::from_str(line).expect("a fact line");
                    fact.source().clone()
                })
                .collect()
        }

        /// The `recordings.take` facts written, as `(entity, info)`, in order.
        pub fn take_infos(&self) -> Vec<(String, recordings_facts::TakeInfo)> {
            use recordings_facts::{RecordingsFact, TakeInfo};
            self.lines()
                .iter()
                .filter_map(|line| {
                    let fact: Fact<ContentHash, ServiceValue, FactSource> =
                        serde_json::from_str(line).ok()?;
                    let info = TakeInfo::decode(fact.value())?.ok()?;
                    Some((fact.entity().as_str().to_string(), info))
                })
                .collect()
        }

        /// The writes made, in order.
        pub fn writes(&self) -> Vec<Written> {
            self.state().writes.clone()
        }

        /// What was asked: `list_takes device`, `list_takes all`, `list_recordings`.
        pub fn asks(&self) -> Vec<String> {
            self.state().asks.clone()
        }

        pub fn fail_writes(&self, fail: bool) {
            self.state().fail_writes = fail;
        }

        pub fn fail_reads(&self, fail: bool) {
            self.state().fail_reads = fail;
        }

        /// Make only the binned list fail, as an old library's does.
        pub fn fail_binned_reads(&self, fail: bool) {
            self.state().fail_binned_reads = fail;
        }
    }

    impl RecordingsLibrary for FakeLibrary {
        fn list_takes(&self, device: Option<&SourceDevice>) -> Result<Vec<TakeRow>, LibraryError> {
            {
                let mut state = self.state();
                state.asks.push(match device {
                    Some(_) => "list_takes device".to_string(),
                    None => "list_takes all".to_string(),
                });
                if state.fail_reads {
                    return Err(LibraryError("the library is down".into()));
                }
            }
            Ok(self.projection().takes(device))
        }

        fn list_recordings(&self) -> Result<Vec<RecordingInfo>, LibraryError> {
            {
                let mut state = self.state();
                state.asks.push("list_recordings".to_string());
                if state.fail_reads {
                    return Err(LibraryError("the library is down".into()));
                }
            }
            Ok(self.projection().recordings())
        }

        fn list_binned_recordings(&self) -> Result<Vec<RecordingInfo>, LibraryError> {
            {
                let mut state = self.state();
                state.asks.push("list_binned_recordings".to_string());
                if state.fail_reads || state.fail_binned_reads {
                    return Err(LibraryError("the library is down".into()));
                }
            }
            Ok(self.projection().binned_recordings())
        }

        fn write(&self, subject: Subject, facts: Vec<ServiceValue>) -> Result<(), LibraryError> {
            self.write_as(&self.source, subject, facts)
        }

        fn write_user_edit(
            &self,
            subject: Subject,
            facts: Vec<ServiceValue>,
        ) -> Result<(), LibraryError> {
            self.write_as(&user_fact_source(env!("CARGO_PKG_VERSION")), subject, facts)
        }
    }

    impl FakeLibrary {
        fn write_as(
            &self,
            source: &FactSource,
            subject: Subject,
            facts: Vec<ServiceValue>,
        ) -> Result<(), LibraryError> {
            let mut state = self.state();
            if state.fail_writes {
                return Err(LibraryError("the library is down".into()));
            }
            let entity = subject.entity();
            // One batch: every line, or (a failure above) none.
            let mut lines = Vec::new();
            for fact in &facts {
                let line = Fact::new(
                    ContentHash::new(entity.clone()),
                    fact.clone(),
                    DateTime::from_timestamp(1_780_000_000, 0).unwrap(),
                    source.clone(),
                    Operation::Assert,
                );
                lines.push(serde_json::to_string(&line).expect("a fact line"));
            }
            state.lines.extend(lines);
            state.writes.push(Written {
                entity,
                keys: facts.iter().map(|f| f.key.as_str().to_string()).collect(),
            });
            Ok(())
        }
    }
}
