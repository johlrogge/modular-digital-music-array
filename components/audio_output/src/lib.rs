use thiserror::Error;

#[derive(Error, Debug)]
pub enum AudioOutputError {
    #[error("Audio device error: {0}")]
    AudioDevice(String),
}

impl From<pipewire_dump::DumpError> for AudioOutputError {
    fn from(error: pipewire_dump::DumpError) -> Self {
        AudioOutputError::AudioDevice(error.to_string())
    }
}

pub mod pipewire_devices;
pub mod pipewire_output;
pub mod sink_rates;

pub use pipewire_devices::AudioSink;
pub use pipewire_output::{PipewireOutput, StartError};
pub use sink_rates::SinkRates;

/// Helpers for tests, behind the `test-support` feature.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use std::num::NonZeroU32;

    /// A sample rate. Panics on zero.
    pub fn hz(rate: u32) -> NonZeroU32 {
        NonZeroU32::new(rate).expect("a non-zero rate")
    }
}
