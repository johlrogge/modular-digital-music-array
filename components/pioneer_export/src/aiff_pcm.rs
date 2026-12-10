//! What the AIFF MDMA wrote says about its audio (ADR-045 item 3: "audio fields come from the
//! written file, never from the source").
//!
//! The layout comes from `audio-hash`'s strict reader, so the frame count is exactly COMM's and
//! a truncated file is an error. cdj-media wants a plain big-endian AIFF (FORM/AIFF, not AIFC),
//! which is checked here.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use audio_hash::AiffPcmLayout;
use thiserror::Error;

/// The audio of a written AIFF, as its COMM chunk and its size say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiffAudio {
    pub channels: u16,
    /// `numSampleFrames`.
    pub frames: u64,
    /// Whole Hz.
    pub sample_rate: u32,
    /// `sampleSize`, in bits.
    pub depth: u8,
    /// The file's size in bytes.
    pub file_size: u64,
}

/// Why a written file is no AIFF cdj-media can take.
#[derive(Debug, Error)]
pub enum AiffError {
    #[error("cannot read the file: {0}")]
    Io(#[from] std::io::Error),
    #[error("not a plain AIFF (FORM/AIFF) file")]
    NotPlainAiff,
    #[error("unreadable AIFF: {0}")]
    Layout(#[from] audio_hash::PcmHashError),
}

impl AiffAudio {
    /// Read the audio properties of the AIFF at `path`.
    pub fn read(path: &Path) -> Result<Self, AiffError> {
        Self::read_with_layout(path).map(|(audio, _)| audio)
    }

    /// The audio properties and the layout they came from, which the waveform analysis reuses
    /// instead of parsing the file again.
    pub(crate) fn read_with_layout(path: &Path) -> Result<(Self, AiffPcmLayout), AiffError> {
        Self::read_stream_with_layout(File::open(path)?)
    }

    /// [`read_with_layout`](Self::read_with_layout) of any seekable stream; its length is the
    /// file's size.
    pub(crate) fn read_stream_with_layout(
        mut file: impl Read + Seek,
    ) -> Result<(Self, AiffPcmLayout), AiffError> {
        let file_size = file.seek(SeekFrom::End(0))?;
        file.seek(SeekFrom::Start(0))?;
        let mut form = [0u8; 12];
        file.read_exact(&mut form)
            .map_err(|_| AiffError::NotPlainAiff)?;
        if &form[..4] != b"FORM" || &form[8..] != b"AIFF" {
            return Err(AiffError::NotPlainAiff);
        }
        file.seek(SeekFrom::Start(0))?;
        let layout = audio_hash::aiff_pcm_layout(file)?;
        let audio = Self {
            channels: u16::from(layout.channels()),
            frames: layout.frames(),
            sample_rate: layout.sample_rate(),
            depth: layout.significant_bits(),
            file_size,
        };
        Ok((audio, layout))
    }

    /// The exact length, `floor(frames * 1000 / rate)` ms.
    pub fn duration_ms(&self) -> u64 {
        self.frames.saturating_mul(1000) / u64::from(self.sample_rate.max(1))
    }

    /// rekordbox's bitrate in kbps: rate x depth x channels / 1000.
    pub fn bitrate_kbps(&self) -> u32 {
        audio_transcoder::pcm_bitrate_kbps(self.sample_rate, self.depth, self.channels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_fixtures::testkit::{AiffBuilder, Codec};
    use pretty_assertions::assert_eq;

    /// `AiffAudio::read` of `bytes`, held in memory.
    fn read(bytes: &[u8]) -> Result<AiffAudio, AiffError> {
        AiffAudio::read_stream_with_layout(std::io::Cursor::new(bytes)).map(|(audio, _)| audio)
    }

    #[test]
    fn the_comm_chunk_gives_channels_frames_rate_and_depth() {
        let bytes = AiffBuilder::new()
            .bits(24)
            .rate(48_000)
            .frames(48_001)
            .build();
        let audio = read(&bytes).unwrap();
        assert_eq!(
            audio,
            AiffAudio {
                channels: 2,
                frames: 48_001,
                sample_rate: 48_000,
                depth: 24,
                file_size: bytes.len() as u64,
            }
        );
        // 1000.02 ms, rounded down.
        assert_eq!(audio.duration_ms(), 1000);
        assert_eq!(audio.bitrate_kbps(), 2304);
    }

    #[test]
    fn mono_16_bit_44_1_khz_has_the_rekordbox_bitrate() {
        let bytes = AiffBuilder::new().channels(1).frames(441_000).build();
        let audio = read(&bytes).unwrap();
        assert_eq!((audio.depth, audio.sample_rate), (16, 44_100));
        assert_eq!(audio.duration_ms(), 10_000);
        assert_eq!(audio.bitrate_kbps(), 705);
    }

    #[test]
    fn aiff_c_is_refused() {
        let bytes = AiffBuilder::new().aifc(Codec::Twos).frames(10).build();
        let err = read(&bytes).unwrap_err();
        assert!(matches!(err, AiffError::NotPlainAiff), "{err}");
    }

    #[test]
    fn something_else_is_refused() {
        let err = read(b"RIFF....WAVEfmt ").unwrap_err();
        assert!(matches!(err, AiffError::NotPlainAiff), "{err}");
        let err = read(b"FORM").unwrap_err();
        assert!(matches!(err, AiffError::NotPlainAiff), "{err}");
    }

    #[test]
    fn a_truncated_file_is_an_error_not_a_shorter_track() {
        let mut bytes = AiffBuilder::new().frames(1000).build();
        bytes.truncate(bytes.len() - 100);
        let err = read(&bytes).unwrap_err();
        assert!(matches!(err, AiffError::Layout(_)), "{err}");
    }

    /// The path wrapper: a real file is read, and a missing one is an I/O error.
    #[test]
    fn a_file_is_read_by_path_and_a_missing_one_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = AiffBuilder::new().frames(100).build();
        let path = dir.path().join("a.aiff");
        std::fs::write(&path, &bytes).unwrap();
        let audio = AiffAudio::read(&path).unwrap();
        assert_eq!((audio.frames, audio.file_size), (100, bytes.len() as u64));
        let err = AiffAudio::read(&dir.path().join("missing.aiff")).unwrap_err();
        assert!(matches!(err, AiffError::Io(_)), "{err}");
    }
}
