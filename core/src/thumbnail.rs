//! Small JPEG previews, made from images on the server or video frames sent by the page.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::imageops;
use image::metadata::Orientation;
use image::{
    DynamicImage, ExtendedColorType, ImageBuffer, ImageDecoder, ImageReader, ImageResult, Limits,
    Pixel, RgbImage,
};
use zeroize::{DefaultIsZeroes, Zeroize, Zeroizing};

const MAX_EDGE: u32 = 480;
const JPEG_QUALITY: u8 = 82;
/// Widest and tallest image decoded; a larger one is refused from its header alone.
const MAX_SOURCE_EDGE: u32 = 16_384;
/// Most memory one decode may take, so a few hostile images at once cannot exhaust it.
const MAX_DECODE_BYTES: u64 = 256 * 1024 * 1024;

fn decode_limits() -> Limits {
    let mut limits: Limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_EDGE);
    limits.max_image_height = Some(MAX_SOURCE_EDGE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    limits
}

/// Decodes any supported image, applies its EXIF rotation and returns a JPEG thumbnail.
/// Every pixel buffer Fortress makes on the way is wiped; the decoder's own scratch memory is not.
pub fn from_image_bytes(bytes: &[u8]) -> ImageResult<Vec<u8>> {
    let mut reader: ImageReader<Cursor<&[u8]>> =
        ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits: Limits = decode_limits();
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder()?;
    // Unlike `ImageReader::decode`, `into_decoder` does not count the pixels against the limit.
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    let orientation: Orientation = decoder.orientation()?;
    let mut full: DynamicImage = DynamicImage::from_decoder(decoder)?;
    // Shrunk before it is turned: turning the full image would free an unwiped copy of it.
    let mut small: DynamicImage = full.thumbnail(MAX_EDGE, MAX_EDGE);
    wipe(&mut full);
    let rgb: RgbImage = small.to_rgb8();
    wipe(&mut small);
    let turned: RgbImage = orient(rgb, orientation);
    let (width, height): (u32, u32) = turned.dimensions();
    let pixels: Zeroizing<Vec<u8>> = Zeroizing::new(turned.into_raw());
    // Sized so the encoder rarely grows it, which would leave an unwiped copy behind.
    let mut output: Vec<u8> = Vec::with_capacity(pixels.len());
    JpegEncoder::new_with_quality(&mut output, JPEG_QUALITY).encode(
        &pixels,
        width,
        height,
        ExtendedColorType::Rgb8,
    )?;
    Ok(output)
}

/// Applies the EXIF orientation. A quarter turn makes a new buffer, so the old one is wiped.
fn orient(mut rgb: RgbImage, orientation: Orientation) -> RgbImage {
    let mut turned: RgbImage = match orientation {
        Orientation::Rotate90 | Orientation::Rotate90FlipH => imageops::rotate90(&rgb),
        Orientation::Rotate270 | Orientation::Rotate270FlipH => imageops::rotate270(&rgb),
        _ => {
            // The other orientations work in place.
            let mut image: DynamicImage = DynamicImage::ImageRgb8(rgb);
            image.apply_orientation(orientation);
            return image.into_rgb8();
        }
    };
    wipe_samples(&mut rgb);
    if matches!(
        orientation,
        Orientation::Rotate90FlipH | Orientation::Rotate270FlipH
    ) {
        imageops::flip_horizontal_in_place(&mut turned);
    }
    turned
}

/// Overwrites the pixels where they are; `into_bytes` would wipe only a copy of a 16-bit image.
fn wipe(image: &mut DynamicImage) {
    match image {
        DynamicImage::ImageLuma8(buffer) => wipe_samples(buffer),
        DynamicImage::ImageLumaA8(buffer) => wipe_samples(buffer),
        DynamicImage::ImageRgb8(buffer) => wipe_samples(buffer),
        DynamicImage::ImageRgba8(buffer) => wipe_samples(buffer),
        DynamicImage::ImageLuma16(buffer) => wipe_samples(buffer),
        DynamicImage::ImageLumaA16(buffer) => wipe_samples(buffer),
        DynamicImage::ImageRgb16(buffer) => wipe_samples(buffer),
        DynamicImage::ImageRgba16(buffer) => wipe_samples(buffer),
        DynamicImage::ImageRgb32F(buffer) => wipe_samples(buffer),
        DynamicImage::ImageRgba32F(buffer) => wipe_samples(buffer),
        _ => crate::journal::error("an image of an unknown pixel type was not wiped"),
    }
}

fn wipe_samples<P: Pixel>(buffer: &mut ImageBuffer<P, Vec<P::Subpixel>>)
where
    P::Subpixel: DefaultIsZeroes,
{
    let samples: &mut [P::Subpixel] = buffer;
    samples.zeroize();
}

#[cfg(test)]
mod tests {
    use image::error::LimitErrorKind;
    use image::{ImageBuffer, ImageError, ImageFormat, Rgb};

    use super::*;

    #[test]
    fn from_image_bytes_shrinks_a_large_png_to_the_max_edge()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut png: Vec<u8> = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::new(1200, 600))
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)?;
        let thumbnail: DynamicImage = image::load_from_memory(&from_image_bytes(&png)?)?;
        assert_eq!((thumbnail.width(), thumbnail.height()), (480, 240));
        Ok(())
    }

    /// The 54-byte header of a 24-bit BMP of `width` x `height`, with no pixels after it.
    fn bmp_header(width: u32, height: u32) -> Vec<u8> {
        let mut header: Vec<u8> = b"BM".to_vec();
        header.extend_from_slice(&[0; 8]);
        header.extend_from_slice(&54_u32.to_le_bytes());
        header.extend_from_slice(&40_u32.to_le_bytes());
        header.extend_from_slice(&width.to_le_bytes());
        header.extend_from_slice(&height.to_le_bytes());
        header.extend_from_slice(&1_u16.to_le_bytes());
        header.extend_from_slice(&24_u16.to_le_bytes());
        header.extend_from_slice(&[0; 24]);
        header
    }

    #[test]
    fn from_image_bytes_refuses_a_header_over_the_limits_before_decoding() {
        let kinds: Vec<Option<LimitErrorKind>> = [(20_000, 20_000), (20_000, 1), (16_384, 16_384)]
            .iter()
            .map(
                |(width, height)| match from_image_bytes(&bmp_header(*width, *height)) {
                    Err(ImageError::Limits(error)) => Some(error.kind()),
                    _ => None,
                },
            )
            .collect();
        assert_eq!(
            kinds,
            [
                Some(LimitErrorKind::DimensionError),
                Some(LimitErrorKind::DimensionError),
                Some(LimitErrorKind::InsufficientMemory),
            ]
        );
    }

    #[test]
    fn from_image_bytes_with_garbage_fails() {
        assert!(from_image_bytes(b"not an image").is_err());
    }

    /// A 2×1 image: red on the left, blue on the right.
    fn red_blue() -> RgbImage {
        RgbImage::from_fn(2, 1, |x, _| {
            if x == 0 {
                Rgb([255, 0, 0])
            } else {
                Rgb([0, 0, 255])
            }
        })
    }

    macro_rules! orient_tests {
        ($($name:ident: $orientation:expr => $expected:expr,)*) => {$(
            #[test]
            fn $name() {
                let turned: RgbImage = orient(red_blue(), $orientation);
                let samples: Vec<u8> = turned.pixels().map(|pixel| pixel.0[0]).collect();
                assert_eq!((turned.dimensions(), samples), $expected);
            }
        )*};
    }

    orient_tests! {
        orient_without_a_transform_keeps_the_image: Orientation::NoTransforms => ((2, 1), vec![255, 0]),
        orient_by_a_quarter_turn_puts_the_left_on_top: Orientation::Rotate90 => ((1, 2), vec![255, 0]),
        orient_by_three_quarter_turns_puts_the_left_below: Orientation::Rotate270 => ((1, 2), vec![0, 255]),
        orient_by_a_quarter_turn_and_flip_keeps_one_column: Orientation::Rotate90FlipH => ((1, 2), vec![255, 0]),
        orient_with_a_flip_swaps_left_and_right: Orientation::FlipHorizontal => ((2, 1), vec![0, 255]),
    }

    #[test]
    fn wipe_zeroes_a_16_bit_image_in_place() {
        let mut image: DynamicImage =
            DynamicImage::ImageRgb16(ImageBuffer::from_pixel(3, 2, Rgb([65_535_u16; 3])));
        wipe(&mut image);
        assert!(image.as_bytes().iter().all(|byte| *byte == 0));
    }
}
