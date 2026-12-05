//! What `pw-dump` says about the PipeWire graph, parsed without PipeWire running, and the one
//! place the command is run (with a deadline, so a hung daemon cannot hang the caller).
//!
//! - [`parse_entries`] and the raw [`PwEntry`] shape: for callers that read the dump their
//!   own way (the sinks of `audio-output`, the default-sink metadata).
//! - [`extract_rates`], [`extract_formats`], [`extract_channels`]: what an `EnumFormat` list
//!   offers.
//! - [`parse_nodes`] and [`parse_sources`]: the nodes of the graph, and the audio sources with
//!   what they offer (the capture inputs, #177).
//! - [`run_pw_dump`] and [`run_with_deadline`]: running the command.

mod entries;
mod nodes;
mod rates;
mod run;
mod sink_rates;

pub use entries::{parse_entries, PwEntry, PwInfo, PwMetadata};
pub use nodes::{parse_nodes, parse_sources, AudioSource, NodeInfo};
pub use rates::{extract_channels, extract_current_rate, extract_formats, extract_rates};
pub use run::{run_pw_dump, run_with_deadline};
pub use sink_rates::SinkRates;

use thiserror::Error;

/// Why the graph could not be read.
#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum DumpError {
    /// The dump is not the JSON `pw-dump` writes.
    #[error("pw-dump parse error: {0}")]
    Parse(String),
    /// The command could not be run, did not finish in time, or failed.
    #[error("{0}")]
    Run(String),
}

/// Helpers for tests, behind the `test-support` feature.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use std::num::NonZeroU32;

    /// A sample rate. Panics on zero.
    pub fn hz(rate: u32) -> NonZeroU32 {
        NonZeroU32::new(rate).expect("a non-zero rate")
    }
}
