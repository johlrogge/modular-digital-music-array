//! A cover as the stick carries it (ADR-045 item 5): a 240 by 240 baseline JPEG. cdj-media writes
//! whatever JPEG it is given, so the conversion is MDMA's. Pure: bytes in, bytes out.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::ExtendedColorType;
use thiserror::Error;

/// The side of the square artwork, in pixels.
pub const ARTWORK_SIDE: u32 = 240;

/// The JPEG quality of the artwork.
const QUALITY: u8 = 85;

/// Why a cover could not become artwork.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ArtworkError {
    #[error("the cover cannot be decoded: {0}")]
    Decode(String),
    #[error("the artwork cannot be encoded: {0}")]
    Encode(String),
}

/// `cover` (PNG or JPEG) scaled to fill 240 by 240 and centre-cropped (the aspect ratio is kept;
/// the longer side loses its edges), as a baseline JPEG of quality 85.
pub fn artwork_jpeg(cover: &[u8]) -> Result<Vec<u8>, ArtworkError> {
    let decoded =
        image::load_from_memory(cover).map_err(|e| ArtworkError::Decode(e.to_string()))?;
    let square = decoded
        .resize_to_fill(ARTWORK_SIDE, ARTWORK_SIDE, FilterType::Lanczos3)
        .to_rgb8();
    let mut out = Cursor::new(Vec::new());
    JpegEncoder::new_with_quality(&mut out, QUALITY)
        .encode(
            square.as_raw(),
            square.width(),
            square.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|e| ArtworkError::Encode(e.to_string()))?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgb, RgbImage};
    use pretty_assertions::assert_eq;

    fn encoded(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let image = RgbImage::from_fn(width, height, |x, y| {
            Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, format).unwrap();
        bytes.into_inner()
    }

    /// The first start-of-frame marker of a JPEG and the (width, height) it declares.
    fn frame(jpeg: &[u8]) -> (u8, (u16, u16)) {
        assert_eq!(&jpeg[..2], [0xFF, 0xD8], "starts with SOI");
        let mut at = 2;
        loop {
            assert_eq!(jpeg[at], 0xFF, "a marker at {at}");
            let marker = jpeg[at + 1];
            let length = usize::from(u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]));
            if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
                let height = u16::from_be_bytes([jpeg[at + 5], jpeg[at + 6]]);
                let width = u16::from_be_bytes([jpeg[at + 7], jpeg[at + 8]]);
                return (marker, (width, height));
            }
            at += 2 + length;
        }
    }

    #[test]
    fn a_png_becomes_a_baseline_jpeg_of_240_by_240() {
        let jpeg = artwork_jpeg(&encoded(600, 600, ImageFormat::Png)).unwrap();
        // SOF0 is baseline; SOF2 would be progressive.
        assert_eq!(frame(&jpeg), (0xC0, (240, 240)));
    }

    #[test]
    fn a_jpeg_source_is_converted_too() {
        let jpeg = artwork_jpeg(&encoded(100, 100, ImageFormat::Jpeg)).unwrap();
        assert_eq!(frame(&jpeg), (0xC0, (240, 240)));
    }

    #[test]
    fn a_non_square_cover_is_cropped_to_the_square_not_stretched() {
        for (width, height) in [(800, 300), (300, 800)] {
            let jpeg = artwork_jpeg(&encoded(width, height, ImageFormat::Png)).unwrap();
            assert_eq!(frame(&jpeg), (0xC0, (240, 240)), "{width}x{height}");
        }
    }

    #[test]
    fn bytes_that_are_no_image_are_an_error() {
        let err = artwork_jpeg(b"definitely not an image").unwrap_err();
        assert!(matches!(err, ArtworkError::Decode(_)), "{err}");
        assert!(artwork_jpeg(&[]).is_err());
    }
}
