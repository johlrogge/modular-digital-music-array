//! The MDMA panel protocol, version 1 (ADR-023): the messages and the framing shared by the
//! node-side bridge and the panel firmware.
//!
//! The crate is `no_std` and allocation free. Outside tests it uses only `core`, and its
//! dependencies (`serde`, `postcard`, `heapless`, `crc`) are built without their default
//! features, so firmware outside the Cargo workspace can path-depend on it.
//!
//! `From` conversions for `playback_primitives::Deck` and `music_primitives::{Bpm, Key}`
//! do not live here: those crates need std. The bridge (`projects/mdma-panel`) owns them.

#![cfg_attr(not(test), no_std)]

mod frame;
mod messages;
mod text;

pub use frame::{encode, EncodeError, FrameDecoder, FrameError};
pub use messages::*;
pub use text::truncated;

/// The protocol version a Hello announces and a Welcome answers with.
pub const PROTOCOL: u16 = 1;
/// The longest postcard message, before the CRC and COBS.
pub const MAX_MESSAGE: usize = 256;
/// The receive buffer of a `FrameDecoder`: a COBS-encoded message and CRC fit, the delimiter
/// is not stored.
pub const MAX_FRAME: usize = 272;

#[cfg(test)]
mod wire_tests;
