//! What mdma-usb remembers about devices (ADR-039 §2): the marker a registered medium carries
//! (read, and written once at registration), the registry of registered media and its store, and
//! the pure `identify(registry, attached) -> DeviceState`.
//!
//! Identification itself (mounting a medium read-only and looking) is I/O around this crate in
//! mdma-usb; what it saw comes here as a [`Reading`], so the decision is a function of values.

pub mod identify;
pub mod marker;
pub mod registry;

pub use identify::{identify, Reading};
pub use marker::{read_marker, write_marker, MarkerWriteError, MARKER_PATH};
pub use registry::{Registry, RegistryStore, StoreError};
