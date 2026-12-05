//! Recording a live input as WAV parts (#177, ADR-044), without knowing where the audio comes
//! from. Pure: the audio arrives through a ring (`Producer::push`, from whatever delivers it),
//! the space is asked of an injected `FreeSpace`, and the files go where the caller says.
//!
//! - [`Producer`] and [`RtCounters`]: the real-time half. Whole frames, drops counted, no
//!   allocation.
//! - [`Recorder`]: the writer half. [`Recorder::pump`] writes the parts, repacks 24-in-32
//!   samples to 24, meters, and at every checkpoint syncs, writes the manifest and looks at the
//!   free space; the session stops at [`DISK_FLOOR`].
//! - [`CaptureManifest`] and [`repair_spool`]: the session's record, and its repair at startup.
//! - [`choose_format`]: what to record from what a device offers.

mod format;
mod manifest;
mod meter;
mod recorder;
mod repair;
mod rt;
#[cfg(test)]
mod tests;

pub use format::{choose_format, Chosen, Layout, OpenSpec};
pub use manifest::{CaptureManifest, MANIFEST_FILE};
pub use meter::{repack, Meters};
pub use recorder::{
    required_space, ClockProbe, Pumped, Recorder, RecorderConfig, CHECKPOINT_SECONDS, DISK_FLOOR,
};
pub use repair::{repair_session, repair_spool, Repair};
pub use rt::{ring, ring_for, Consumer, Producer, RtCounters};

use capture_protocol::{CaptureError, InputName, SessionId};
use chrono::{DateTime, Utc};
use std::fmt;

/// Why an input could not be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputError {
    NotFound(InputName),
    /// The device's playback sink is open at a rate other than the one to record at.
    SinkAtOtherRate {
        sink: String,
        sink_rate: u32,
        rate: u32,
    },
    Failed(String),
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InputError::NotFound(name) => write!(f, "no capture input called {name}"),
            InputError::SinkAtOtherRate {
                sink,
                sink_rate,
                rate,
            } => write!(
                f,
                "the playback sink {sink} is open at {sink_rate} Hz, not {rate} Hz"
            ),
            InputError::Failed(message) => write!(f, "cannot open the input: {message}"),
        }
    }
}

impl std::error::Error for InputError {}

impl From<InputError> for CaptureError {
    /// What a client is told of an input that would not open.
    fn from(error: InputError) -> Self {
        match error {
            InputError::NotFound(name) => CaptureError::NoSuchInput { name },
            InputError::SinkAtOtherRate {
                sink,
                sink_rate,
                rate,
            } => CaptureError::SinkAtOtherRate {
                sink,
                sink_rate,
                rate,
            },
            failed @ InputError::Failed(_) => CaptureError::failed(failed),
        }
    }
}

/// The session id of a session that starts at `time`: `20261205T101500Z`, which sorts by time.
pub fn session_id_at(time: DateTime<Utc>) -> SessionId {
    SessionId::new(time.format("%Y%m%dT%H%M%SZ").to_string())
        .expect("a UTC time stamp is a valid session id")
}

#[cfg(test)]
mod id_tests {
    use super::*;

    #[test]
    fn an_input_that_would_not_open_is_told_to_the_client_in_a_typed_error() {
        let name: InputName = "dac".parse().unwrap();
        assert_eq!(
            CaptureError::from(InputError::NotFound(name.clone())),
            CaptureError::NoSuchInput { name }
        );
        assert_eq!(
            CaptureError::from(InputError::SinkAtOtherRate {
                sink: "out".into(),
                sink_rate: 44_100,
                rate: 48_000
            }),
            CaptureError::SinkAtOtherRate {
                sink: "out".into(),
                sink_rate: 44_100,
                rate: 48_000
            }
        );
        assert!(matches!(
            CaptureError::from(InputError::Failed("x".into())),
            CaptureError::Failed { .. }
        ));
    }

    #[test]
    fn a_session_id_is_the_utc_time_and_sorts_by_it() {
        let early = session_id_at("2026-12-05T10:15:00Z".parse().unwrap());
        let late = session_id_at("2026-12-05T10:15:01Z".parse().unwrap());
        assert_eq!(early.as_str(), "20261205T101500Z");
        assert!(early < late);
    }
}
