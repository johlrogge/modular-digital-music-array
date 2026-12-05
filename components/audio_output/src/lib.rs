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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dump_error_becomes_an_audio_device_error_with_its_message() {
        let error = AudioOutputError::from(pipewire_dump::DumpError::Run("no pw-dump".into()));
        assert!(matches!(&error, AudioOutputError::AudioDevice(m) if m == "no pw-dump"));
        assert_eq!(error.to_string(), "Audio device error: no pw-dump");
    }

    #[test]
    fn a_parse_error_keeps_its_wording() {
        let error = AudioOutputError::from(pipewire_dump::DumpError::Parse("bad".into()));
        assert_eq!(
            error.to_string(),
            "Audio device error: pw-dump parse error: bad"
        );
    }

    #[test]
    fn hz_is_the_rate_as_a_non_zero_number() {
        assert_eq!(test_support::hz(96_000).get(), 96_000);
    }

    #[test]
    #[should_panic(expected = "a non-zero rate")]
    fn hz_panics_on_zero() {
        test_support::hz(0);
    }
}
