//! The capture inputs registry (ADR-044 §3): which recording device each capture input is.
//!
//! A card is a device because its marker says which (ADR-039 §2.2); a capture input has no
//! medium to carry one, so mdma-usb mints a UUID the first time it adopts a session from a
//! PipeWire `node.name`, and keeps it in `/metadata/capture/inputs.json` (settings, not facts,
//! like the registry of cards, ADR-039 §2.5). The same input is then the same device in every
//! recording it makes.

use crate::register::Mint;
use capture_protocol::InputName;
use recordings_facts::SourceDevice;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use thiserror::Error;

/// Why the registry could not be read or kept. The text says which file and why.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct RegistryError(String);

/// What the file holds: the device of each input, by `node.name`.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    inputs: BTreeMap<String, SourceDevice>,
}

/// The registry of capture inputs: the only writer of `inputs.json`.
pub struct InputRegistry {
    path: PathBuf,
    /// Reading, minting and writing are one step: two adoptions never mint twice for one input.
    lock: Mutex<()>,
}

impl InputRegistry {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
        }
    }

    /// The device `input` is: the one minted for it before, else a new one, kept before it is
    /// returned. A file that cannot be read or parsed is an error and is never overwritten: a
    /// fresh start would give a known input another device.
    pub fn device_for(
        &self,
        input: &InputName,
        mint: &dyn Mint,
    ) -> Result<SourceDevice, RegistryError> {
        let _held = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut stored = self.load()?;
        if let Some(device) = stored.inputs.get(input.as_str()) {
            return Ok(*device);
        }
        let device = SourceDevice::from(mint.device_id());
        stored.inputs.insert(input.as_str().to_string(), device);
        self.save(&stored)?;
        tracing::info!(input = %input, device = %device.uuid(), "minted a device for a capture input");
        Ok(device)
    }

    /// The devices minted so far, by input name: nothing is minted or written. Read once for
    /// many looks.
    pub fn known_devices(&self) -> Result<BTreeMap<String, SourceDevice>, RegistryError> {
        let _held = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        Ok(self.load()?.inputs)
    }

    fn load(&self) -> Result<Stored, RegistryError> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| self.error("cannot parse", e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Stored::default()),
            Err(e) => Err(self.error("cannot read", e)),
        }
    }

    fn save(&self, stored: &Stored) -> Result<(), RegistryError> {
        let json = serde_json::to_vec_pretty(stored).map_err(|e| self.error("cannot write", e))?;
        if let Some(parent) = self.path.parent().filter(|p| p != &Path::new("")) {
            std::fs::create_dir_all(parent)
                .map_err(|e| self.error("cannot make the directory of", e))?;
        }
        private_file::write_file_atomic(&self.path, &json, 0o644)
            .map_err(|e| self.error("cannot write", e))
    }

    fn error(&self, what: &str, cause: impl std::fmt::Display) -> RegistryError {
        RegistryError(format!(
            "{what} the capture inputs registry {}: {cause}",
            self.path.display()
        ))
    }
}
