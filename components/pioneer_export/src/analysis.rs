//! The waveform of a staged AIFF (ADR-045 B2): its PCM read in chunks into
//! [`waveform::EnvelopeBuilder`], and the result as a cdj-media [`Envelope`].
//!
//! Streaming: only one chunk of the file is in memory at a time. The decoding (sign, byte order,
//! scale to `[-1, 1)`) is `audio_hash`'s [`AiffPcmLayout::read_f32`], the one decoder.

use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::Path;

use audio_hash::AiffPcmLayout;
use cdj_media::anlz::{Bands, Envelope, WaveformDetail};
use thiserror::Error;
use waveform::{Channels, EnvelopeBuilder, SampleRate};

/// Frames read at a time.
const CHUNK_FRAMES: usize = 16 * 1024;

/// Why a track gets no envelope (its waveform is flat instead).
#[derive(Debug, Error)]
pub(crate) enum WaveformError {
    #[error("cannot read the audio: {0}")]
    Io(#[from] io::Error),
    #[error("no channels or no sample rate")]
    Params,
    #[error("envelope of {got} entries, {want} expected")]
    Length { got: usize, want: usize },
    #[error("cdj-media refuses the envelope: {0}")]
    Refused(String),
}

/// The envelope of the AIFF at `path`, whose layout is `layout` (parsed once by the caller):
/// 150 entries a second, `ceil(frames * 150 / rate)` of them, peak plus the low, mid and high
/// bands, all of the mono sum (L+R)/2 as cdj-media 0.2.0 is calibrated on.
pub(crate) fn envelope_of(path: &Path, layout: &AiffPcmLayout) -> Result<Envelope, WaveformError> {
    envelope_from(File::open(path)?, layout)
}

/// [`envelope_of`] the AIFF in any seekable stream.
pub(crate) fn envelope_from(
    mut file: impl Read + Seek,
    layout: &AiffPcmLayout,
) -> Result<Envelope, WaveformError> {
    let channels = Channels::new(layout.channels()).ok_or(WaveformError::Params)?;
    let rate = SampleRate::new(layout.sample_rate()).ok_or(WaveformError::Params)?;
    let want = WaveformDetail::entries_for(layout.frames(), layout.sample_rate())
        .ok_or(WaveformError::Params)?;

    let mut builder = EnvelopeBuilder::new(channels, rate);
    layout.read_f32(&mut file, CHUNK_FRAMES, |chunk| {
        builder.push(chunk);
    })?;
    let envelope = builder.finish();
    if envelope.len() != want {
        return Err(WaveformError::Length {
            got: envelope.len(),
            want,
        });
    }
    let bands = Bands {
        low: envelope.low().to_vec(),
        mid: envelope.mid().to_vec(),
        high: envelope.high().to_vec(),
    };
    Envelope::new(envelope.peak().to_vec(), Some(bands))
        .map_err(|e| WaveformError::Refused(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aiff_pcm::AiffAudio;
    use audio_fixtures::testkit::AiffBuilder;
    use rstest::rstest;
    use std::io::Cursor;

    /// The AIFF `builder` makes, in memory, with the layout of its header.
    fn stage(builder: AiffBuilder) -> (Vec<u8>, AiffAudio, AiffPcmLayout) {
        let bytes = builder.build();
        let (audio, layout) = AiffAudio::read_stream_with_layout(Cursor::new(&bytes)).unwrap();
        (bytes, audio, layout)
    }

    #[rstest]
    fn the_length_is_what_cdj_media_expects(
        #[values(1u16, 2)] channels: u16,
        #[values(44_100u32, 48_000)] rate: u32,
        #[values(16u16, 24)] bits: u16,
    ) {
        // Not a whole number of windows.
        let frames = rate * 2 / 3 + 7;
        let (bytes, _, layout) = stage(
            AiffBuilder::new()
                .channels(channels)
                .bits(bits)
                .rate(rate)
                .frames(frames),
        );
        let envelope = envelope_from(Cursor::new(bytes), &layout).unwrap();
        let want = WaveformDetail::entries_for(u64::from(frames), rate).unwrap();
        assert_eq!(envelope.peak().len(), want);
        assert_eq!(
            want,
            (u64::from(frames) * 150).div_ceil(u64::from(rate)) as usize
        );
        let bands = envelope.bands().unwrap();
        assert_eq!(
            [bands.low.len(), bands.mid.len(), bands.high.len()],
            [want; 3]
        );
        // The tone has half scale; the stereo channels are phase shifted, so their mean is lower.
        let max = envelope.peak().iter().copied().fold(0.0, f32::max);
        let range = if channels == 1 {
            0.45..=0.51
        } else {
            0.05..=0.51
        };
        assert!(range.contains(&max), "{max}");
    }

    #[rstest]
    fn a_known_level_is_read_at_the_right_scale(#[values(16u16, 24)] bits: u16) {
        // Left silent, right at half scale, over several chunks.
        let half = 1i32 << (bits - 2);
        let samples: Vec<i32> = (0..40_000).flat_map(|_| [0, half]).collect();
        let (bytes, _, layout) = stage(AiffBuilder::new().bits(bits).rate(44_100).pcm(samples));
        let envelope = envelope_from(Cursor::new(bytes), &layout).unwrap();
        // The stick's envelope is of the mono sum (L+R)/2, as cdj-media 0.2.0 expects.
        assert!(envelope.peak().iter().all(|p| (*p - 0.25).abs() < 1e-6));
    }

    #[test]
    fn a_file_that_ends_inside_its_samples_is_an_io_error() {
        let (bytes, _, layout) = stage(AiffBuilder::new().frames(1000));
        let cut = Cursor::new(&bytes[..bytes.len() - 100]);
        let err = envelope_from(cut, &layout).unwrap_err();
        assert!(
            matches!(&err, WaveformError::Io(e) if e.kind() == io::ErrorKind::UnexpectedEof),
            "{err}"
        );
    }

    /// The path wrapper: a real file gives the envelope, a missing one an I/O error.
    #[test]
    fn a_file_is_analysed_by_path_and_a_missing_one_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let (bytes, _, layout) = stage(AiffBuilder::new().frames(1000));
        let path = dir.path().join("t.aiff");
        std::fs::write(&path, &bytes).unwrap();
        let from_file = envelope_of(&path, &layout).unwrap();
        let from_memory = envelope_from(Cursor::new(bytes), &layout).unwrap();
        assert_eq!(from_file.peak(), from_memory.peak());
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(
            envelope_of(&path, &layout),
            Err(WaveformError::Io(_))
        ));
    }
}
