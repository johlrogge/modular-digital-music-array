//! The spectrum of an audio file (ADR-054 §1): the file is decoded by playback's decoder
//! ([`audio_decoder::AudioSource`], gapless trim included, so the spectrum is of the audio as it
//! plays) and its samples are fed, chunk by chunk, to the [`waveform::spectrum::SpectrumBuilder`].
//! A whole track is never in memory.
//!
//! This is the one place that pairs the decoder with the waveform maths, so that whoever stores
//! or serves spectra (`spectrum_store`, the console) never depends on a decoder.

use audio_decoder::{AudioSource, DecoderError, Source};
use std::path::Path;
use waveform::spectrum::{Spectrum, SpectrumBuilder};
use waveform::{Channels, SampleRate};

/// Why a spectrum could not be made.
#[derive(Debug, thiserror::Error)]
pub enum ComputeError {
    #[error("cannot decode: {0}")]
    Decode(#[from] DecoderError),
    #[error("a track of {0} channels cannot be described")]
    Channels(u16),
    #[error("a sample rate of {0} Hz cannot be described")]
    SampleRate(u32),
    /// The source was read (or seeked) before: the spectrum would miss the start of the track.
    #[error("the source is at sample {0}, not at the start")]
    NotAtStart(usize),
}

/// The spectrum of the audio file at `path`.
pub fn spectrum_of_file(path: impl AsRef<Path>) -> Result<Spectrum, ComputeError> {
    spectrum_of(&AudioSource::new(path)?)
}

/// The spectrum of everything `source` decodes, from its start to its end. A source that is not
/// at its start ([`ComputeError::NotAtStart`]) is refused: the spectrum of part of a track is
/// not the spectrum of the track.
pub fn spectrum_of(source: &dyn Source) -> Result<Spectrum, ComputeError> {
    if source.current_position() != 0 {
        return Err(ComputeError::NotAtStart(source.current_position()));
    }
    let channels = u8::try_from(source.audio_channels())
        .ok()
        .and_then(Channels::new)
        .ok_or(ComputeError::Channels(source.audio_channels()))?;
    let rate = SampleRate::new(source.sample_rate())
        .ok_or(ComputeError::SampleRate(source.sample_rate()))?;
    let mut builder = SpectrumBuilder::new(channels, rate);
    // An empty result is the end of the stream. The segments of a packet are consecutive runs
    // of the stream, so the valid part of each, in order, is the stream.
    loop {
        let segments = source.decode_next_frame()?;
        if segments.is_empty() {
            return Ok(builder.finish());
        }
        for segment in &segments {
            builder.push(&segment.segment.samples[..segment.valid_samples]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_decoder::{AudioSegment, DecodedSegment, SegmentIndex, SEGMENT_SIZE};
    use audio_fixtures::testkit::{AiffBuilder, Codec, Mp3Builder};
    use pretty_assertions::assert_eq;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use waveform::spectrum::spectrum;

    /// What a scripted source hands out for one `decode_next_frame`.
    enum Step {
        Samples(Vec<f32>),
        Fail,
    }

    /// A source that decodes nothing: it hands out what it was given, in packets.
    struct Scripted {
        rate: u32,
        channels: u16,
        position: usize,
        steps: Mutex<VecDeque<Step>>,
    }

    impl Scripted {
        fn new(rate: u32, channels: u16, steps: Vec<Step>) -> Self {
            Self {
                rate,
                channels,
                position: 0,
                steps: Mutex::new(steps.into()),
            }
        }

        /// `samples` cut into packets of `packet` samples.
        fn packets(rate: u32, channels: u16, samples: &[f32], packet: usize) -> Self {
            Self::new(
                rate,
                channels,
                samples
                    .chunks(packet)
                    .map(|chunk| Step::Samples(chunk.to_vec()))
                    .collect(),
            )
        }
    }

    /// The segments the decoder cuts a packet into: whole ones of `SEGMENT_SIZE` and a last one
    /// that is not full.
    fn segments(samples: &[f32]) -> Vec<DecodedSegment> {
        samples
            .chunks(SEGMENT_SIZE)
            .enumerate()
            .map(|(n, chunk)| {
                let mut segment = AudioSegment {
                    samples: [0.0; SEGMENT_SIZE],
                };
                segment.samples[..chunk.len()].copy_from_slice(chunk);
                DecodedSegment {
                    index: SegmentIndex(n),
                    segment,
                    valid_samples: chunk.len(),
                }
            })
            .collect()
    }

    impl Source for Scripted {
        fn decode_next_frame(&self) -> Result<Vec<DecodedSegment>, DecoderError> {
            match self.steps.lock().unwrap().pop_front() {
                Some(Step::Samples(samples)) => Ok(segments(&samples)),
                Some(Step::Fail) => Err(DecoderError::Decode("scripted".into())),
                None => Ok(Vec::new()),
            }
        }
        fn seek(&self, _: usize) -> Result<(), DecoderError> {
            unreachable!("a spectrum is made by reading on")
        }
        fn sample_rate(&self) -> u32 {
            self.rate
        }
        fn audio_channels(&self) -> u16 {
            self.channels
        }
        fn current_position(&self) -> usize {
            self.position
        }
        fn duration_ms(&self) -> Option<u64> {
            None
        }
    }

    fn tone(frames: usize, channels: usize) -> Vec<f32> {
        (0..frames * channels)
            .map(|i| ((i / channels) as f32 * 0.03).sin() * 0.4)
            .collect()
    }

    fn entries(frames: u64, rate: u32) -> usize {
        (frames * 150).div_ceil(u64::from(rate)) as usize
    }

    #[test]
    fn packets_of_any_size_make_the_spectrum_of_the_whole_signal() {
        let samples = tone(10_000, 2);
        let whole = spectrum(
            &samples,
            Channels::new(2).unwrap(),
            SampleRate::new(44_100).unwrap(),
        );
        // Packets that end mid-frame, mid-segment, and a packet bigger than a segment.
        for packet in [1_023, 4_097, 2_000, 5_000] {
            let source = Scripted::packets(44_100, 2, &samples, packet);
            assert_eq!(spectrum_of(&source).unwrap(), whole, "packet {packet}");
        }
        assert_eq!(whole.frames(), 10_000);
        assert_eq!(whole.len(), entries(10_000, 44_100));
    }

    #[test]
    fn a_source_with_nothing_in_it_has_an_empty_spectrum() {
        let source = Scripted::new(48_000, 1, vec![]);
        let spectrum = spectrum_of(&source).unwrap();
        assert_eq!((spectrum.frames(), spectrum.len()), (0, 0));
    }

    #[test]
    fn a_decode_failure_part_way_is_an_error_not_a_short_spectrum() {
        let source = Scripted::new(44_100, 1, vec![Step::Samples(tone(3_000, 1)), Step::Fail]);
        assert!(matches!(
            spectrum_of(&source),
            Err(ComputeError::Decode(DecoderError::Decode(_)))
        ));
    }

    #[test]
    fn a_track_that_cannot_be_described_is_refused_before_reading() {
        for channels in [0u16, 256, 1000] {
            let source = Scripted::new(44_100, channels, vec![Step::Fail]);
            assert!(
                matches!(spectrum_of(&source), Err(ComputeError::Channels(n)) if n == channels),
                "{channels}"
            );
        }
        let source = Scripted::new(0, 2, vec![Step::Fail]);
        assert!(matches!(
            spectrum_of(&source),
            Err(ComputeError::SampleRate(0))
        ));
    }

    #[test]
    fn a_source_that_was_read_before_is_refused() {
        let mut source = Scripted::new(44_100, 2, vec![Step::Fail]);
        source.position = 2048;
        assert!(matches!(
            spectrum_of(&source),
            Err(ComputeError::NotAtStart(2048))
        ));
    }

    fn write(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn an_aiff_has_ceil_frames_times_150_over_rate_entries() {
        let dir = tempfile::tempdir().unwrap();
        for (rate, frames, channels) in [(44_100u32, 22_187u32, 2u16), (48_000, 10_001, 1)] {
            let bytes = AiffBuilder::new()
                .rate(rate)
                .frames(frames)
                .channels(channels)
                .build();
            let spectrum = spectrum_of_file(write(&dir, "a.aiff", &bytes)).unwrap();
            assert_eq!(spectrum.frames(), u64::from(frames));
            assert_eq!(spectrum.sample_rate().get(), rate);
            assert_eq!(spectrum.len(), entries(u64::from(frames), rate));
        }
    }

    #[test]
    fn an_aifc_and_an_aiff_of_the_same_samples_have_the_same_spectrum() {
        let dir = tempfile::tempdir().unwrap();
        let aiff = AiffBuilder::new().frames(9_000);
        let aifc = aiff.clone().aifc(Codec::Twos);
        let a = spectrum_of_file(write(&dir, "a.aiff", &aiff.build())).unwrap();
        let c = spectrum_of_file(write(&dir, "a.aifc", &aifc.build())).unwrap();
        assert_eq!(a, c);
    }

    /// Frames and rate a FLAC says it has: its STREAMINFO, the first block after `fLaC`.
    fn flac_streaminfo(bytes: &[u8]) -> (u64, u32) {
        assert_eq!(&bytes[..4], b"fLaC");
        let packed = u64::from_be_bytes(bytes[18..26].try_into().unwrap());
        (packed & ((1 << 36) - 1), (packed >> 44) as u32)
    }

    #[test]
    fn a_flac_has_ceil_frames_times_150_over_rate_entries() {
        let bytes = include_bytes!("../../audio_hash/testdata/pcm/fixtures/s16_l8.flac");
        let (frames, rate) = flac_streaminfo(bytes);
        assert!(frames > 0);
        let dir = tempfile::tempdir().unwrap();
        let spectrum = spectrum_of_file(write(&dir, "a.flac", bytes)).unwrap();
        assert_eq!(spectrum.frames(), frames);
        assert_eq!(spectrum.sample_rate().get(), rate);
        assert_eq!(spectrum.len(), entries(frames, rate));
    }

    #[test]
    fn an_mp3_has_ceil_frames_times_150_over_rate_entries() {
        let dir = tempfile::tempdir().unwrap();
        let mp3 = Mp3Builder::new().frames(12);
        let spectrum = spectrum_of_file(write(&dir, "a.mp3", &mp3.build())).unwrap();
        assert_eq!(spectrum.sample_rate().get(), Mp3Builder::RATE);
        assert_eq!(spectrum.frames(), mp3.decoded_frames());
        assert_eq!(
            spectrum.len(),
            entries(mp3.decoded_frames(), Mp3Builder::RATE)
        );
    }

    #[test]
    fn a_file_that_is_not_audio_or_not_there_is_a_decode_error() {
        let dir = tempfile::tempdir().unwrap();
        let garbage = write(
            &dir,
            "a.flac",
            b"this is not audio at all, not even a little",
        );
        assert!(matches!(
            spectrum_of_file(garbage),
            Err(ComputeError::Decode(_))
        ));
        assert!(matches!(
            spectrum_of_file(dir.path().join("missing.flac")),
            Err(ComputeError::Decode(DecoderError::Io(_)))
        ));
    }
}
