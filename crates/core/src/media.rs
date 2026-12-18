use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::Path;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

use crate::perceptual::BinaryFingerprints;
use crate::{Error, Result};

pub(crate) const MAX_BYTES: u64 = 32 * 1024 * 1024;
pub(crate) const MAX_SIDE: u32 = 8192;
pub(crate) const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_DECODER_ALLOCATION: u64 = 160 * 1024 * 1024;
const PIXEL_DOMAIN: &[u8] = b"openlens:rgba16le-orientation-v1\0";

pub(crate) struct Fingerprints {
    pub bytes: blake3::Hash,
    pub pixels: blake3::Hash,
    pub size: u32,
    pub width: u32,
    pub height: u32,
    pub binary: Option<BinaryFingerprints>,
}

#[derive(Clone, Copy)]
pub(crate) enum FingerprintMode {
    Exact,
    Index,
    CopyQuery,
}

pub(crate) fn fingerprint_file(path: &Path, mode: FingerprintMode) -> Result<Fingerprints> {
    fingerprint_encoded(&read_image_bytes(path)?, mode)
}

#[cfg(any(feature = "onnx", feature = "regions"))]
pub(crate) fn read_decoded_image(path: &Path) -> Result<DynamicImage> {
    decode(&read_image_bytes(path)?)
}

pub(crate) fn read_image_bytes(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).map_err(|error| Error::io(path, error))?;
    if !metadata.is_file() {
        return Err(Error::InvalidInput("image must be a regular file".into()));
    }
    if metadata.len() > MAX_BYTES {
        return Err(Error::InvalidInput(
            "image exceeds the 32 MiB input limit".into(),
        ));
    }

    let file = File::open(path).map_err(|error| Error::io(path, error))?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| Error::io(path, error))?;
    Ok(bytes)
}

pub(crate) fn decode(bytes: &[u8]) -> Result<DynamicImage> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Error::InvalidInput(
            "image exceeds the 32 MiB input limit".into(),
        ));
    }

    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| Error::Decode(image::ImageError::IoError(error)))?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Gif)
    ) {
        return Err(Error::InvalidInput(
            "expected a PNG, JPEG, WebP, or GIF image".into(),
        ));
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODER_ALLOCATION);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(Error::InvalidInput(
            "image dimensions exceed the 16 Mi-pixel limit".into(),
        ));
    }

    let orientation = decoder.orientation()?;
    let mut decoded = DynamicImage::from_decoder(decoder)?;
    decoded.apply_orientation(orientation);
    Ok(decoded)
}

pub(crate) fn fingerprint_encoded(bytes: &[u8], mode: FingerprintMode) -> Result<Fingerprints> {
    fingerprint_decoded(bytes, &decode(bytes)?, mode)
}

pub(crate) fn fingerprint_decoded(
    bytes: &[u8],
    decoded: &DynamicImage,
    mode: FingerprintMode,
) -> Result<Fingerprints> {
    let binary = match mode {
        FingerprintMode::Exact => None,
        FingerprintMode::Index => Some(BinaryFingerprints::from_image(decoded, false)?),
        FingerprintMode::CopyQuery => Some(BinaryFingerprints::from_image(decoded, true)?),
    };
    let converted;
    let pixels = if let Some(pixels) = decoded.as_rgba16() {
        pixels
    } else {
        converted = decoded.to_rgba16();
        &converted
    };
    let (width, height) = pixels.dimensions();
    let mut digest = blake3::Hasher::new();
    digest.update(PIXEL_DOMAIN);
    digest.update(&width.to_le_bytes());
    digest.update(&height.to_le_bytes());
    let mut buffer = [0_u8; 8192];
    for samples in pixels.as_raw().chunks(buffer.len() / 2) {
        for (sample, dest) in samples.iter().zip(buffer.as_chunks_mut::<2>().0) {
            *dest = sample.to_le_bytes();
        }
        digest.update(&buffer[..samples.len() * 2]);
    }

    Ok(Fingerprints {
        bytes: blake3::hash(bytes),
        pixels: digest.finalize(),
        size: bytes.len().try_into().expect("input is bounded to 32 MiB"),
        width,
        height,
        binary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::{gif::GifEncoder, jpeg::JpegEncoder, png::PngEncoder};
    use image::{ExtendedColorType, Frame, ImageEncoder, Rgba, RgbaImage};

    fn fingerprint(bytes: &[u8]) -> Result<Fingerprints> {
        fingerprint_encoded(bytes, FingerprintMode::Exact)
    }

    fn png(raw: &[u8], width: u32, height: u32, color: ExtendedColorType) -> Vec<u8> {
        let mut encoded = Vec::new();
        PngEncoder::new(&mut encoded)
            .write_image(raw, width, height, color)
            .unwrap();
        encoded
    }

    #[test]
    fn rejects_unknown_and_truncated_images() {
        assert!(fingerprint(b"OpenLens").is_err());
        assert!(fingerprint(b"\x89PNG\r\n\x1a\n").is_err());
    }

    #[test]
    fn rejects_oversized_regular_files() {
        let file = tempfile::NamedTempFile::new().unwrap();
        file.as_file().set_len(MAX_BYTES + 1).unwrap();
        assert!(matches!(
            fingerprint_file(file.path(), FingerprintMode::Exact),
            Err(Error::InvalidInput(_))
        ));
    }

    #[test]
    fn rejects_excessive_dimensions_before_decoding_pixels() {
        let side = MAX_SIDE + 1;
        let too_wide = png(&vec![0; side as usize], side, 1, ExtendedColorType::L8);
        assert!(matches!(
            fingerprint(&too_wide),
            Err(Error::Decode(image::ImageError::Limits(_)))
        ));

        let width = 4097;
        let height = 4096;
        let too_many_pixels = png(
            &vec![0; (width * height) as usize],
            width,
            height,
            ExtendedColorType::L8,
        );
        assert!(matches!(
            fingerprint(&too_many_pixels),
            Err(Error::InvalidInput(_))
        ));
    }

    #[test]
    fn orientation_metadata_matches_explicitly_rotated_pixels() {
        let mut jpeg = Vec::new();
        let mut encoder = JpegEncoder::new(&mut jpeg);
        // Little-endian TIFF header followed by one IFD entry (orientation 6).
        encoder
            .set_exif_metadata(vec![
                b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0, 0x12, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0,
                0, 0,
            ])
            .unwrap();
        encoder
            .write_image(&[10, 40, 80, 120, 160, 200], 3, 2, ExtendedColorType::L8)
            .unwrap();
        let rotated = image::load_from_memory(&jpeg)
            .unwrap()
            .rotate90()
            .into_rgba8();
        let encoded = png(rotated.as_raw(), 2, 3, ExtendedColorType::Rgba8);
        let original = fingerprint(&jpeg).unwrap();
        assert_eq!((original.width, original.height), (2, 3));
        assert_eq!(original.pixels, fingerprint(&encoded).unwrap().pixels);
    }

    #[test]
    fn gif_uses_first_frame() {
        let first = RgbaImage::from_pixel(3, 2, Rgba([70, 40, 200, 255]));
        let second = RgbaImage::from_pixel(3, 2, Rgba([200, 80, 20, 255]));
        let mut gif = Vec::new();
        GifEncoder::new(&mut gif)
            .encode_frames([Frame::new(first.clone()), Frame::new(second)])
            .unwrap();
        let encoded = png(first.as_raw(), 3, 2, ExtendedColorType::Rgba8);
        assert_eq!(
            fingerprint(&gif).unwrap().pixels,
            fingerprint(&encoded).unwrap().pixels
        );
    }

    #[test]
    fn blake3_empty_known_vector() {
        assert_eq!(
            blake3::hash(b"").to_hex().as_str(),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
    }
}
