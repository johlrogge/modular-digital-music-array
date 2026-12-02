//! The registry of registered media (ADR-039 §2.5): settings, not facts.
//!
//! One file, `registry.json`, versioned and written atomically. mdma-usb is its only writer. A
//! file that is missing is an empty registry (the state before anyone registers); a file that
//! cannot be read or understood is an error, never an empty registry: starting from nothing
//! would let the next registration overwrite what it could not read.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use thiserror::Error;
use usb_protocol::{DeviceId, Registration};

/// The one version of the file there is.
const VERSION: u32 = 1;

/// The registered media, by the id their marker carries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Registry {
    registrations: BTreeMap<DeviceId, Registration>,
}

impl Registry {
    pub fn get(&self, id: &DeviceId) -> Option<&Registration> {
        self.registrations.get(id)
    }

    /// Every registration, by id.
    pub fn iter(&self) -> impl Iterator<Item = &Registration> {
        self.registrations.values()
    }

    pub fn len(&self) -> usize {
        self.registrations.len()
    }

    pub fn is_empty(&self) -> bool {
        self.registrations.is_empty()
    }

    /// This registry with `registration` in it, replacing the one with the same id. A new value:
    /// what is in memory changes only once the new one is saved.
    #[must_use]
    pub fn with(&self, registration: Registration) -> Registry {
        let mut registrations = self.registrations.clone();
        registrations.insert(registration.id, registration);
        Registry { registrations }
    }
}

/// The file as it is written.
#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    registrations: Vec<Registration>,
}

/// Why the registry could not be read or written.
#[derive(Debug, Error)]
pub enum StoreError {
    #[error("cannot read {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("cannot write {}: {source}", path.display())]
    Write { path: PathBuf, source: io::Error },
    #[error("{} is not a registry this version understands: {message}", path.display())]
    Corrupt { path: PathBuf, message: String },
}

/// Where the registry is kept.
#[derive(Debug, Clone)]
pub struct RegistryStore {
    path: PathBuf,
}

impl RegistryStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The registry on disk: empty if there is no file yet.
    pub fn load(&self) -> Result<Registry, StoreError> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Registry::default()),
            Err(source) => {
                return Err(StoreError::Read {
                    path: self.path.clone(),
                    source,
                })
            }
        };
        let corrupt = |message: String| StoreError::Corrupt {
            path: self.path.clone(),
            message,
        };
        let file: File = serde_json::from_str(&text).map_err(|e| corrupt(e.to_string()))?;
        if file.version != VERSION {
            return Err(corrupt(format!("version {}", file.version)));
        }
        let mut registry = Registry::default();
        for registration in file.registrations {
            if registry.get(&registration.id).is_some() {
                return Err(corrupt(format!("{} is registered twice", registration.id)));
            }
            registry = registry.with(registration);
        }
        Ok(registry)
    }

    /// Write `registry` atomically (a temporary file in the same directory, synced, renamed over
    /// the old one): a failure leaves the old file as it was. Owner only.
    pub fn save(&self, registry: &Registry) -> Result<(), StoreError> {
        let file = File {
            version: VERSION,
            registrations: registry.iter().cloned().collect(),
        };
        let json = serde_json::to_vec_pretty(&file).map_err(|e| StoreError::Write {
            path: self.path.clone(),
            source: io::Error::other(e),
        })?;
        private_file::write_private_file(&self.path, &json).map_err(|source| StoreError::Write {
            path: self.path.clone(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn registration(id: &str, name: &str) -> Registration {
        Registration {
            id: id.parse().unwrap(),
            name: name.parse().unwrap(),
            role: usb_protocol::Role::recordings(usb_protocol::dr40x()),
            registered_at: "2026-12-01T10:30:00Z".parse().unwrap(),
        }
    }

    const FIRST: &str = "67e55044-10b1-426f-9247-bb680e5fe0c8";
    const SECOND: &str = "5b1ce000-0000-4000-8000-000020261201";

    fn store() -> (tempfile::TempDir, RegistryStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = RegistryStore::new(dir.path().join("registry.json"));
        (dir, store)
    }

    #[test]
    fn a_registry_that_was_never_saved_is_empty() {
        let (_dir, store) = store();
        let registry = store.load().unwrap();
        assert!(registry.is_empty());
        assert_eq!(registry.len(), 0);
    }

    #[test]
    fn a_registry_survives_a_save_and_a_load() {
        let (_dir, store) = store();
        let registry = Registry::default()
            .with(registration(FIRST, "DR-40X"))
            .with(registration(SECOND, "Booth"));
        store.save(&registry).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded, registry);
        assert_eq!(loaded.len(), 2);
        assert_eq!(
            loaded.get(&FIRST.parse().unwrap()).unwrap().name.as_str(),
            "DR-40X"
        );
        // Listed by id.
        let names: Vec<_> = loaded.iter().map(|r| r.name.to_string()).collect();
        assert_eq!(names, ["Booth", "DR-40X"]);
    }

    #[test]
    fn the_file_is_versioned_readable_json_for_the_owner_alone() {
        let (_dir, store) = store();
        store
            .save(&Registry::default().with(registration(FIRST, "DR-40X")))
            .unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(store.path()).unwrap()).unwrap();
        assert_eq!(json["version"], 1);
        assert_eq!(json["registrations"][0]["id"], FIRST);
        assert_eq!(json["registrations"][0]["role"], "recordings");
        assert_eq!(json["registrations"][0]["profile"], "dr-40x");
        let mode = fs::metadata(store.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_registry_written_before_profiles_loads_as_dr40x_and_is_saved_with_the_profile() {
        let (_dir, store) = store();
        fs::write(
            store.path(),
            format!(
                r#"{{"version":1,"registrations":[
                {{"id":"{FIRST}","name":"DR-40X","role":"recordings","registered_at":"2026-12-01T10:30:00Z"}}]}}"#
            ),
        )
        .unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(
            loaded.get(&FIRST.parse().unwrap()),
            Some(&registration(FIRST, "DR-40X"))
        );
        store.save(&loaded).unwrap();
        assert!(fs::read_to_string(store.path())
            .unwrap()
            .contains(r#""profile": "dr-40x""#));
    }

    #[test]
    fn registering_an_id_again_replaces_it_and_leaves_the_old_registry_alone() {
        let old = Registry::default().with(registration(FIRST, "DR-40X"));
        let new = old.with(registration(FIRST, "Renamed"));
        assert_eq!(new.len(), 1);
        assert_eq!(
            new.get(&FIRST.parse().unwrap()).unwrap().name.as_str(),
            "Renamed"
        );
        assert_eq!(
            old.get(&FIRST.parse().unwrap()).unwrap().name.as_str(),
            "DR-40X"
        );
    }

    #[test]
    fn a_save_that_fails_leaves_what_was_there_and_no_temporary_file() {
        let (dir, store) = store();
        // Something that cannot be replaced by a file stands where the registry goes.
        fs::create_dir(store.path()).unwrap();
        fs::write(store.path().join("keep"), "x").unwrap();
        let error = store
            .save(&Registry::default().with(registration(FIRST, "DR-40X")))
            .unwrap_err();
        assert!(matches!(error, StoreError::Write { .. }), "{error}");
        assert_eq!(fs::read_to_string(store.path().join("keep")).unwrap(), "x");
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["registry.json"]);
    }

    #[test]
    fn a_save_replaces_the_whole_file_and_leaves_only_it() {
        let (dir, store) = store();
        store
            .save(&Registry::default().with(registration(FIRST, "DR-40X")))
            .unwrap();
        store
            .save(&Registry::default().with(registration(SECOND, "Booth")))
            .unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded.len(), 1);
        assert!(loaded.get(&SECOND.parse().unwrap()).is_some());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_save_into_a_missing_directory_fails_and_says_where() {
        let dir = tempfile::tempdir().unwrap();
        let store = RegistryStore::new(dir.path().join("missing/registry.json"));
        let error = store.save(&Registry::default()).unwrap_err();
        assert!(matches!(error, StoreError::Write { .. }), "{error}");
        assert!(
            error.to_string().contains("missing/registry.json"),
            "{error}"
        );
    }

    #[test]
    fn a_file_that_cannot_be_understood_is_an_error_never_an_empty_registry() {
        let (_dir, store) = store();
        let twice = format!(
            r#"{{"version":1,"registrations":[
                {{"id":"{FIRST}","name":"a","role":"recordings","registered_at":"2026-12-01T10:30:00Z"}},
                {{"id":"{FIRST}","name":"b","role":"recordings","registered_at":"2026-12-01T10:30:00Z"}}]}}"#
        );
        for bad in [
            "",
            "not json",
            "{}",
            r#"{"version":2,"registrations":[]}"#,
            twice.as_str(),
        ] {
            fs::write(store.path(), bad).unwrap();
            let error = store.load().unwrap_err();
            assert!(
                matches!(error, StoreError::Corrupt { .. }),
                "{bad}: {error}"
            );
            assert!(error.to_string().contains("registry.json"), "{error}");
        }
    }

    #[test]
    fn a_file_that_cannot_be_read_is_an_error() {
        let (_dir, store) = store();
        // A directory where the file should be.
        fs::create_dir(store.path()).unwrap();
        assert!(matches!(store.load().unwrap_err(), StoreError::Read { .. }));
    }
}
