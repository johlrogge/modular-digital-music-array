//! What mdma-usb remembers about devices (ADR-039 §2): the marker a registered medium carries,
//! and, from slice U2, the registry model and store and the pure
//! `identify(registry, attached) -> DeviceState`.
//!
//! Slice U1 has only the read side of the marker. The pure `identify` arrives in U2, with the
//! registry it looks the marker up in: until then mdma-usb's identification (mount read-only,
//! read the marker, look at the layout) is I/O around this crate's `read_marker`, and every
//! medium comes out unregistered.

pub mod marker;

pub use marker::{read_marker, MARKER_PATH};
