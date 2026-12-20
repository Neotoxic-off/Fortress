//! Small JPEG previews, made from images on the server or video frames sent by the page.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ExtendedColorType, ImageDecoder, ImageReader, ImageResult};
use zeroize::{Zeroize, Zeroizing};

const MAX_EDGE: u32 = 480;
const JPEG_QUALITY: u8 = 82;

/// Decodes any supported image, applies its EXIF rotation and returns a JPEG thumbnail.
/// The decoded pixels, full size and small, are wiped once encoded.
pub fn from_image_bytes(bytes: &[u8]) -> ImageResult<Vec<u8>> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    let small = image.thumbnail(MAX_EDGE, MAX_EDGE);
    image.into_bytes().zeroize();
    let rgb = small.to_rgb8();
    small.into_bytes().zeroize();
    let (width, height) = rgb.dimensions();
    let pixels = Zeroizing::new(rgb.into_raw());
    // Sized so the encoder rarely grows it, which would leave an unwiped copy behind.
    let mut output = Vec::with_capacity(pixels.len());
    JpegEncoder::new_with_quality(&mut output, JPEG_QUALITY).encode(
        &pixels,
        width,
        height,
        ExtendedColorType::Rgb8,
    )?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use image::{ImageFormat, RgbImage};

    use super::*;

    #[test]
    fn from_image_bytes_shrinks_a_large_png_to_the_max_edge()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut png = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::new(1200, 600))
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)?;
        let thumbnail = image::load_from_memory(&from_image_bytes(&png)?)?;
        assert_eq!((thumbnail.width(), thumbnail.height()), (480, 240));
        Ok(())
    }

    #[test]
    fn from_image_bytes_with_garbage_fails() {
        assert!(from_image_bytes(b"not an image").is_err());
    }
}
