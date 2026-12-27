//! The node's ingest settings (ADR-074): how a lossless upload is stored. Kept by the library in
//! `settings/ingest.json` under its metadata directory, the place ADR-039 §7.3 planned for node
//! settings. The ingest worker reads them when a job starts; `GetIngestSettings` and
//! `SetIngestSettings` read and write them.
//!
//! A missing file is the default ([`IngestSettings::default`]: as uploaded). A file that cannot
//! be read or parsed is an error, logged and answered, never silently the default.

use super::*;
use crate::ipc::IngestSettings;

/// Where the settings live, under the metadata directory.
const INGEST_SETTINGS_FILE: &str = "settings/ingest.json";
/// Readable by the node's other services, as the playlists are.
const MODE: u32 = 0o644;

/// Why the ingest settings could not be read or kept.
#[derive(Debug, Error)]
pub(super) enum IngestSettingsError {
    #[error("the ingest settings {path} cannot be read: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("the ingest settings {path} are not valid: {source}")]
    Parse {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("the ingest settings {path} cannot be written: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl From<IngestSettingsError> for ProtocolError {
    fn from(e: IngestSettingsError) -> Self {
        ProtocolError::Internal {
            message: e.to_string(),
        }
    }
}

/// The settings file under one metadata directory.
pub(super) struct IngestSettingsFile {
    path: PathBuf,
}

impl IngestSettingsFile {
    pub(super) fn under(metadata_dir: &Path) -> Self {
        Self {
            path: metadata_dir.join(INGEST_SETTINGS_FILE),
        }
    }

    /// The settings kept, or the default when none were ever kept.
    pub(super) fn read(&self) -> Result<IngestSettings, IngestSettingsError> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(IngestSettings::default())
            }
            Err(source) => {
                return Err(IngestSettingsError::Read {
                    path: self.path.clone(),
                    source,
                })
            }
        };
        serde_json::from_slice(&bytes).map_err(|source| IngestSettingsError::Parse {
            path: self.path.clone(),
            source,
        })
    }

    /// Keep `settings`, whole or not at all (a reader never sees half a file).
    pub(super) fn write(&self, settings: IngestSettings) -> Result<(), IngestSettingsError> {
        let failed = |source| IngestSettingsError::Write {
            path: self.path.clone(),
            source,
        };
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(failed)?;
        }
        let bytes = serde_json::to_vec_pretty(&settings).expect("the settings have a JSON form");
        private_file::write_file_atomic(&self.path, &bytes, MODE).map_err(failed)
    }
}

impl LibraryService {
    fn ingest_settings_file(&self) -> IngestSettingsFile {
        IngestSettingsFile::under(&self.metadata_dir)
    }

    /// The node's ingest settings. Whoever needs them logs a file that cannot be read: the
    /// request below, the worker only for a job that needs them.
    pub(super) fn ingest_settings(&self) -> Result<IngestSettings, IngestSettingsError> {
        self.ingest_settings_file().read()
    }

    /// `GetIngestSettings`.
    pub(super) fn get_ingest_settings(&self) -> LibraryResponse {
        match self.ingest_settings() {
            Ok(settings) => LibraryResponse::IngestSettings(settings),
            Err(e) => {
                tracing::error!(error = %e, "The ingest settings cannot be read");
                LibraryResponse::Error(e.into())
            }
        }
    }

    /// `SetIngestSettings`: kept, then answered with what is kept.
    pub(super) fn set_ingest_settings(&self, settings: IngestSettings) -> LibraryResponse {
        match self.ingest_settings_file().write(settings) {
            Ok(()) => {
                tracing::info!(
                    lossless_storage = ?settings.lossless_storage,
                    "Ingest settings changed"
                );
                LibraryResponse::IngestSettings(settings)
            }
            Err(e) => {
                tracing::error!(error = %e, "The ingest settings cannot be kept");
                LibraryResponse::Error(e.into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::LosslessStorage;
    use pretty_assertions::assert_eq;

    fn flac() -> IngestSettings {
        IngestSettings {
            lossless_storage: LosslessStorage::Flac,
        }
    }

    #[test]
    fn a_missing_file_is_as_uploaded() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            IngestSettingsFile::under(dir.path()).read().unwrap(),
            IngestSettings {
                lossless_storage: LosslessStorage::AsUploaded
            }
        );
    }

    #[test]
    fn the_settings_round_trip_through_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = IngestSettingsFile::under(dir.path());
        file.write(flac()).unwrap();
        assert_eq!(file.read().unwrap(), flac());
        assert!(dir.path().join("settings/ingest.json").is_file());
        // Another reader of the same directory (a restart) reads the same.
        assert_eq!(
            IngestSettingsFile::under(dir.path()).read().unwrap(),
            flac()
        );
    }

    #[rstest::rstest]
    #[case::not_json("this is not json")]
    #[case::unknown_choice(r#"{"lossless_storage":"mp3"}"#)]
    #[case::no_choice("{}")]
    fn a_file_that_does_not_parse_is_an_error_naming_it(#[case] text: &str) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("settings")).unwrap();
        std::fs::write(dir.path().join("settings/ingest.json"), text).unwrap();
        let error = IngestSettingsFile::under(dir.path()).read().unwrap_err();
        assert!(
            matches!(error, IngestSettingsError::Parse { .. }),
            "{error:?}"
        );
        assert!(
            error.to_string().contains("settings/ingest.json"),
            "{error}"
        );
    }

    #[test]
    fn a_file_that_cannot_be_read_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        // A directory where the file should be.
        std::fs::create_dir_all(dir.path().join("settings/ingest.json")).unwrap();
        assert!(matches!(
            IngestSettingsFile::under(dir.path()).read(),
            Err(IngestSettingsError::Read { .. })
        ));
    }
}
