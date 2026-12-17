//! Generated MP3 streams for tests: real, decodable MPEG-1 Layer III, built in memory.
//!
//! The stream is silence: every frame is a valid header (128 kbit/s, 44.1 kHz, stereo, no CRC,
//! no padding) followed by zeros, 417 bytes in all. It has no tags and no Xing header, so there
//! is no encoder delay or padding to trim: a stream of `n` frames decodes to exactly
//! `n * 1152` sample frames.
//!
//! ```ignore
//! let bytes = Mp3Builder::new().frames(12).build();
//! ```

/// A silent MPEG-1 Layer III stream.
#[derive(Debug, Clone)]
pub struct Mp3Builder {
    frames: usize,
}

impl Default for Mp3Builder {
    fn default() -> Self {
        Self::new()
    }
}

impl Mp3Builder {
    /// Sample rate of every stream.
    pub const RATE: u32 = 44_100;
    /// Sample frames one MP3 frame decodes to.
    pub const SAMPLES_PER_FRAME: u64 = 1152;
    /// Bytes of one MP3 frame: `144 * 128000 / 44100`.
    const FRAME_BYTES: usize = 417;

    /// Ten MP3 frames, enough for a decoder to find the stream.
    pub fn new() -> Self {
        Self { frames: 10 }
    }

    /// MP3 frames in the stream.
    pub fn frames(mut self, frames: usize) -> Self {
        self.frames = frames;
        self
    }

    /// Sample frames the stream decodes to.
    pub fn decoded_frames(&self) -> u64 {
        self.frames as u64 * Self::SAMPLES_PER_FRAME
    }

    pub fn build(&self) -> Vec<u8> {
        let mut frame = vec![0u8; Self::FRAME_BYTES];
        frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        frame.repeat(self.frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_is_whole_frames_each_starting_with_the_sync_header() {
        let bytes = Mp3Builder::new().frames(3).build();
        assert_eq!(bytes.len(), 3 * 417);
        for frame in bytes.chunks(417) {
            assert_eq!(&frame[..4], &[0xFF, 0xFB, 0x90, 0x00]);
            assert!(frame[4..].iter().all(|b| *b == 0));
        }
        assert_eq!(Mp3Builder::new().build().len(), 10 * 417);
        assert_eq!(Mp3Builder::default().frames(2).decoded_frames(), 2304);
    }
}
