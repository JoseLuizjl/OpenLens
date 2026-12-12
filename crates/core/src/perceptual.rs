use image::DynamicImage;
use imghash::{ImageHash, ImageHasher, difference::DifferenceHasher, perceptual::PerceptualHasher};
use serde::Serialize;

const MIN_QUALITY: u8 = 50;
const MAX_PDQ_DISTANCE: u32 = 31;
const MAX_PHASH_DISTANCE: u32 = 8;
const MAX_DHASH_DISTANCE: u32 = 12;
const PDQ_THUMBNAIL_LIMIT: u32 = 512;

pub(crate) struct BinaryFingerprints {
    pub phash: [u8; 8],
    pub dhash: [u8; 8],
    pub pdq: Option<PdqSignatures>,
}

pub(crate) struct PdqSignatures {
    pub quality: u8,
    pub codes: Vec<[u8; 32]>,
}

#[derive(Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct BinaryDistances {
    pub pdq_hamming: u32,
    pub phash_hamming: u32,
    pub dhash_hamming: u32,
}

impl BinaryFingerprints {
    pub fn from_image(
        image: &DynamicImage,
        dihedral: bool,
    ) -> Result<Self, imghash::ImageHashError> {
        let phash = pack(PerceptualHasher::default().hash_from_img(image)?);
        let dhash = pack(DifferenceHasher::default().hash_from_img(image)?);
        let pdq = pdq_signatures(image, dihedral);
        Ok(Self { phash, dhash, pdq })
    }

    pub fn usable_pdq(&self) -> Option<&PdqSignatures> {
        self.pdq.as_ref().filter(|pdq| pdq.quality >= MIN_QUALITY)
    }

    pub fn distances(
        &self,
        pdq: &[u8; 32],
        quality: u8,
        phash: &[u8; 8],
        dhash: &[u8; 8],
    ) -> Option<BinaryDistances> {
        if quality < MIN_QUALITY {
            return None;
        }
        let pdq_hamming = self
            .usable_pdq()?
            .codes
            .iter()
            .map(|query| hamming(query, pdq))
            .min()?;
        let phash_hamming = hamming(&self.phash, phash);
        let dhash_hamming = hamming(&self.dhash, dhash);
        if pdq_hamming > MAX_PDQ_DISTANCE
            && (phash_hamming > MAX_PHASH_DISTANCE || dhash_hamming > MAX_DHASH_DISTANCE)
        {
            return None;
        }
        Some(BinaryDistances {
            pdq_hamming,
            phash_hamming,
            dhash_hamming,
        })
    }
}

fn pdq_signatures(image: &DynamicImage, dihedral: bool) -> Option<PdqSignatures> {
    let width = image.width().min(PDQ_THUMBNAIL_LIMIT);
    let height = image.height().min(PDQ_THUMBNAIL_LIMIT);
    let thumbnail = ((width, height) != (image.width(), image.height()))
        .then(|| image.thumbnail_exact(width, height));
    let bounded_image = thumbnail.as_ref().unwrap_or(image);
    let (native, quality) = pdq_rs::pdq_hash_rgb_full(bounded_image)?;
    let quality = quality.clamp(0, 100) as u8;
    let mut codes = vec![native.bits];
    if dihedral && quality >= MIN_QUALITY {
        // Reference PDQ's DCT-only variants can drift from rehashing the transformed pixels.
        let transforms: [fn(&DynamicImage) -> DynamicImage; 7] = [
            DynamicImage::rotate90,
            DynamicImage::rotate180,
            DynamicImage::rotate270,
            DynamicImage::fliph,
            DynamicImage::flipv,
            |image| image.rotate90().fliph(),
            |image| image.rotate90().flipv(),
        ];
        codes.reserve(transforms.len());
        for transform in transforms {
            let (hash, _) = pdq_rs::pdq_hash_rgb_full(&transform(bounded_image))?;
            codes.push(hash.bits);
        }
    }
    Some(PdqSignatures { quality, codes })
}

fn pack(hash: ImageHash) -> [u8; 8] {
    hash.iter_bool()
        .fold(0_u64, |bits, bit| (bits << 1) | u64::from(bit))
        .to_be_bytes()
}

fn hamming<const N: usize>(left: &[u8; N], right: &[u8; N]) -> u32 {
    left.iter()
        .zip(right)
        .map(|(left, right)| (left ^ right).count_ones())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_match_reference_vectors_for_synthetic_texture() {
        let image = DynamicImage::ImageRgb8(image::RgbImage::from_fn(64, 64, |x, y| {
            let value = ((x * 5 + y * 13 + (x ^ y) * 3 + (x * y) % 37) % 256) as u8;
            image::Rgb([value; 3])
        }));
        let indexed = BinaryFingerprints::from_image(&image, false).unwrap();
        assert_eq!(
            indexed.phash,
            [0xf0, 0x93, 0x65, 0x37, 0x53, 0x85, 0x2d, 0x87]
        );
        assert_eq!(
            indexed.dhash,
            [0xcc, 0x19, 0xa7, 0x18, 0xc9, 0x17, 0xa6, 0x02]
        );
        let pdq = indexed.pdq.unwrap();
        assert_eq!(pdq.quality, 100);
        assert_eq!(
            pdq.codes,
            [[
                0x33, 0x98, 0x85, 0x93, 0x95, 0xa4, 0x25, 0x2f, 0xab, 0x1c, 0xf4, 0x3b, 0xd5, 0x6c,
                0x42, 0x5b, 0xb2, 0xfa, 0xbb, 0x30, 0xd9, 0x1a, 0x77, 0x10, 0x66, 0xe5, 0xce, 0xe6,
                0xab, 0x13, 0x25, 0x24,
            ]]
        );

        let query = BinaryFingerprints::from_image(&image, true).unwrap();
        assert_eq!(query.pdq.as_ref().unwrap().codes.len(), 8);
        assert_eq!(
            query.distances(&pdq.codes[0], pdq.quality, &indexed.phash, &indexed.dhash),
            Some(BinaryDistances {
                pdq_hamming: 0,
                phash_hamming: 0,
                dhash_hamming: 0,
            })
        );
    }

    #[test]
    fn binary_hamming_is_symmetric_and_bounded() {
        let zero = [0; 32];
        let one = [255; 32];
        let mixed = [0b0011_1111; 32];
        assert_eq!(hamming(&zero, &zero), 0);
        assert_eq!(hamming(&zero, &one), 256);
        assert_eq!(hamming(&zero, &mixed), 192);
        assert_eq!(hamming(&mixed, &zero), hamming(&zero, &mixed));
    }
}
