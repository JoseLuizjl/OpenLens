use image::{Rgb, RgbImage};

// Pillow rounds each RGB pass using signed, 22-bit fixed-point filter weights.
const PRECISION: u32 = 22;
const WEIGHT_SCALE: i64 = 1 << PRECISION;
const ROUND_PIXEL: i64 = WEIGHT_SCALE / 2;
const ROW_CACHE: usize = 4;

#[derive(Clone, Copy)]
enum Kernel {
    Bilinear,
    Bicubic,
}

impl Kernel {
    fn radius(self) -> f64 {
        match self {
            Self::Bilinear => 1.0,
            Self::Bicubic => 2.0,
        }
    }

    fn evaluate(self, x: f64) -> f64 {
        let x = x.abs();
        match self {
            Self::Bilinear => (1.0 - x).max(0.0),
            Self::Bicubic if x < 1.0 => (1.5 * x - 2.5) * x * x + 1.0,
            Self::Bicubic if x < 2.0 => ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0,
            Self::Bicubic => 0.0,
        }
    }
}

struct Taps {
    first: u32,
    weights: Vec<i32>,
}

pub(crate) fn bilinear_stretch(image: &RgbImage, width: u32, height: u32) -> RgbImage {
    resize(
        image,
        (u64::from(width), u64::from(height)),
        (width, height),
        (0, 0),
        Kernel::Bilinear,
    )
}

pub(crate) fn bicubic_center_crop(image: &RgbImage, width: u32, height: u32) -> RgbImage {
    let (input_width, input_height) = (u64::from(image.width()), u64::from(image.height()));
    let (crop_width, crop_height) = (u64::from(width), u64::from(height));
    let scaled = if crop_width * input_height >= crop_height * input_width {
        (crop_width, crop_width * input_height / input_width)
    } else {
        (crop_height * input_width / input_height, crop_height)
    };
    let offset = (
        center_offset(scaled.0 - crop_width),
        center_offset(scaled.1 - crop_height),
    );
    resize(image, scaled, (width, height), offset, Kernel::Bicubic)
}

fn center_offset(extra: u64) -> u64 {
    let half = extra / 2;
    half + (extra % 2) * (half % 2)
}

fn axis(input: u32, scaled: u64, first: u64, size: u32, kernel: Kernel) -> Vec<Taps> {
    let scale = f64::from(input) / scaled as f64;
    let filter_scale = scale.max(1.0);
    let support = kernel.radius() * filter_scale;
    let reciprocal = filter_scale.recip();
    (first..first + u64::from(size))
        .map(|position| {
            let center = (position as f64 + 0.5) * scale;
            let first = (center - support + 0.5) as u32;
            let end = ((center + support + 0.5) as u32).min(input);
            let values: Vec<_> = (first..end)
                .map(|sample| kernel.evaluate((f64::from(sample) - center + 0.5) * reciprocal))
                .collect();
            let sum: f64 = values.iter().sum();
            let weights = values
                .into_iter()
                .map(|value| {
                    let normalized = if sum == 0.0 { value } else { value / sum };
                    let scaled = normalized * WEIGHT_SCALE as f64;
                    (scaled + 0.5_f64.copysign(scaled)) as i32
                })
                .collect();
            Taps { first, weights }
        })
        .collect()
}

fn resize(
    image: &RgbImage,
    scaled: (u64, u64),
    size: (u32, u32),
    offset: (u64, u64),
    kernel: Kernel,
) -> RgbImage {
    let horizontal = axis(image.width(), scaled.0, offset.0, size.0, kernel);
    let vertical = axis(image.height(), scaled.1, offset.1, size.1, kernel);
    let mut output = RgbImage::new(size.0, size.1);
    let mut accumulators = vec![[ROUND_PIXEL; 3]; size.0 as usize];
    // Crops need only listed rows and columns, even when the scaled image is very wide or tall.
    let mut cached: [(u32, Vec<Rgb<u8>>); ROW_CACHE] =
        std::array::from_fn(|_| (u32::MAX, Vec::with_capacity(size.0 as usize)));

    for (y, taps) in vertical.iter().enumerate() {
        accumulators.fill([ROUND_PIXEL; 3]);
        for (offset, &weight) in taps.weights.iter().enumerate() {
            let source_y = taps.first + offset as u32;
            let (cached_y, row) = &mut cached[source_y as usize % ROW_CACHE];
            if *cached_y != source_y {
                *cached_y = source_y;
                row.clear();
                row.extend(
                    horizontal
                        .iter()
                        .map(|taps| horizontal_pixel(image, source_y, taps)),
                );
            }
            for (sum, pixel) in accumulators.iter_mut().zip(row) {
                accumulate(sum, *pixel, weight);
            }
        }
        for (x, &sum) in accumulators.iter().enumerate() {
            output.put_pixel(x as u32, y as u32, finish(sum));
        }
    }
    output
}

fn horizontal_pixel(image: &RgbImage, y: u32, taps: &Taps) -> Rgb<u8> {
    let mut sum = [ROUND_PIXEL; 3];
    for (offset, &weight) in taps.weights.iter().enumerate() {
        accumulate(
            &mut sum,
            *image.get_pixel(taps.first + offset as u32, y),
            weight,
        );
    }
    finish(sum)
}

fn accumulate(sum: &mut [i64; 3], pixel: Rgb<u8>, weight: i32) {
    for (total, channel) in sum.iter_mut().zip(pixel.0) {
        *total += i64::from(channel) * i64::from(weight);
    }
}

fn finish(sum: [i64; 3]) -> Rgb<u8> {
    Rgb(sum.map(|value| (value >> PRECISION).clamp(0, 255) as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Golden {
        source: (u32, u32),
        target: (u32, u32),
        pixels: Vec<u8>,
        bilinear: Vec<u8>,
        bicubic: Vec<u8>,
    }

    #[test]
    fn matches_independent_pillow_rgb_pixels() {
        let cases: Vec<Golden> =
            serde_json::from_str(include_str!("../../../fixtures/onnx/pillow_resize.json"))
                .unwrap();
        for case in cases {
            let image = RgbImage::from_raw(case.source.0, case.source.1, case.pixels).unwrap();
            let label = format!("{:?} to {:?}", case.source, case.target);
            assert_eq!(
                bilinear_stretch(&image, case.target.0, case.target.1).into_raw(),
                case.bilinear,
                "bilinear {label}"
            );
            assert_eq!(
                bicubic_center_crop(&image, case.target.0, case.target.1).into_raw(),
                case.bicubic,
                "bicubic {label}"
            );
        }
    }
}
