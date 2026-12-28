use thiserror::Error;

#[derive(Error, Debug)]
pub enum PlaybackError {
    #[error(transparent)]
    AudioOutput(#[from] audio_output::AudioOutputError),

    #[error(transparent)]
    Decoder(#[from] audio_decoder::DecoderError),

    /// PipeWire could not be started or did not come up in time.
    #[error("No audio output: {0}")]
    NoAudioOutput(#[source] audio_output::AudioOutputError),

    /// A source did not say how its samples are laid out, so a time in it
    /// cannot be turned into a sample index.
    #[error("The source reports no {0}")]
    NoFormat(&'static str),

    /// The selected speaker is not there (not listed, or PipeWire cannot say):
    /// the node stays on the silent output and muted (ADR-064 §6).
    #[error("No speaker connected")]
    NoSpeaker,

    #[error("No track loaded")]
    NoTrackLoaded,

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Task cancelled")]
    TaskCancelled,

    /// No output opened for a new track, not even the silent one: the one
    /// before is closed, and nothing plays until an output opens.
    #[error("The output is gone, nothing plays: {0}")]
    OutputGone(#[source] Box<PlaybackError>),

    /// The mixer did not answer the promotion of the preloaded track it was
    /// cut to: the old track is cut and the new one may not play.
    #[error("The mixer did not take the preloaded track, and the old one is cut")]
    NotPromoted,

    #[error(transparent)]
    Resampler(#[from] audio_resampler::ResamplerError),
}
