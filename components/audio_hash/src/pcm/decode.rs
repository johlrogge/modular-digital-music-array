//! The streaming decode of a FLAC: the one decode behind [`pcm_hash`](super::pcm_hash) and
//! behind callers that need the samples as well as the hash (a render).

use std::fs::File;
use std::io::{self, Seek, SeekFrom};
use std::path::Path;

use music_primitives::PcmHash;

use super::{flac, PcmHashError, PcmInfo};

/// What a streamed decode of a part found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartDigest {
    /// STREAMINFO's properties, with the frames that were decoded.
    pub info: PcmInfo,
    /// PcmHash of the samples as decoded (before anything the caller does to them).
    pub pcm_hash: PcmHash,
}

/// Why a streamed decode ended early.
#[derive(Debug, thiserror::Error)]
pub enum DecodeError<E> {
    /// The file: I/O (`PcmHashError::Container` of an I/O error) is the machine's, the rest is
    /// the file's.
    #[error("{0}")]
    Audio(#[from] PcmHashError),
    /// The caller's block handler said no.
    #[error("{0}")]
    Block(E),
}

impl<E> From<io::Error> for DecodeError<E> {
    fn from(e: io::Error) -> Self {
        DecodeError::Audio(e.into())
    }
}

/// Decode the FLAC at `path`, handing each block of interleaved samples to `on_block` as it is
/// hashed. At the end the file is checked against its STREAMINFO (sample count, MD5), so a
/// handler has seen the samples of a file that then fails: it must not trust them until this
/// returns `Ok`. A decoder panic is an error of the file.
pub fn decode_flac<E>(
    path: &Path,
    on_block: impl FnMut(&[i32]) -> Result<(), E>,
) -> Result<PartDigest, DecodeError<E>> {
    let mut file = File::open(path)?;
    let len = file.seek(SeekFrom::End(0))?;
    flac::decode_blocks(&mut file, len, on_block)
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::*;
    use crate::pcm_hash;
    use pretty_assertions::assert_eq;

    const STEREO_16: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/testdata/pcm/fixtures/s16_l8.flac"
    );

    fn ignore(_: &[i32]) -> Result<(), Infallible> {
        Ok(())
    }

    #[test]
    fn the_blocks_are_interleaved_and_make_the_hash_of_the_file() {
        let mut samples = 0usize;
        let digest = decode_flac(Path::new(STEREO_16), |block| {
            samples += block.len();
            Ok::<(), Infallible>(())
        })
        .unwrap();

        assert_eq!(digest.pcm_hash, pcm_hash(Path::new(STEREO_16)).unwrap());
        assert_eq!(digest.info.channels, 2);
        assert_eq!(samples as u64, digest.info.frames * 2);
    }

    #[test]
    fn a_handler_that_refuses_ends_the_decode_with_its_own_error() {
        let error = decode_flac(Path::new(STEREO_16), |_| Err("enough")).unwrap_err();
        assert!(matches!(error, DecodeError::Block("enough")), "{error}");
    }

    #[test]
    fn a_panic_of_the_handler_is_not_blamed_on_the_decoder() {
        let outcome = std::panic::catch_unwind(|| {
            decode_flac(Path::new(STEREO_16), |_| -> Result<(), Infallible> {
                panic!("the caller's bug")
            })
        });

        let payload = outcome.expect_err("the panic goes on unwinding");
        assert_eq!(
            payload.downcast_ref::<&str>().copied(),
            Some("the caller's bug")
        );
    }

    #[test]
    fn an_io_error_converts_to_an_audio_error_of_the_container() {
        let error: DecodeError<Infallible> = io::Error::other("disk").into();
        assert!(
            matches!(
                error,
                DecodeError::Audio(PcmHashError::Container(crate::AudioHashError::Io(_)))
            ),
            "{error}"
        );
    }

    #[test]
    fn a_decode_without_a_handler_need_has_the_same_hash() {
        let digest = decode_flac(Path::new(STEREO_16), ignore).unwrap();
        assert_eq!(digest.pcm_hash, pcm_hash(Path::new(STEREO_16)).unwrap());
    }

    #[test]
    fn a_missing_file_is_an_io_error_of_the_container() {
        let error = decode_flac(Path::new("/nonexistent/x.flac"), ignore).unwrap_err();
        assert!(
            matches!(
                error,
                DecodeError::Audio(PcmHashError::Container(crate::AudioHashError::Io(_)))
            ),
            "{error}"
        );
    }
}
