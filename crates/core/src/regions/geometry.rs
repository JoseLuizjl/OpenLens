use std::collections::BTreeSet;

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView};
use purevision_core::{Gray8, Image, Point2f};
use purevision_features::{
    BinaryDescriptor, OrbParams, RansacParams, detect_and_compute_orb, find_homography,
    match_hamming, match_hamming_cross_check,
};
use serde::Serialize;

use super::{LocalFeature, MAX_FEATURES, MAX_SIDE, MIN_INLIERS, RegionalFeatures};
use crate::{Error, Result};

const ORB_MIN_SIDE: u32 = 33;
const MAX_HAMMING: u32 = 64;
const MATCH_RATIO: f32 = 0.75;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionIn {
    Candidate,
    Query,
}

#[derive(Serialize)]
pub struct RegionalAlignment {
    pub region_in: RegionIn,
    pub image_width: u32,
    pub image_height: u32,
    pub polygon: [[f64; 2]; 4],
    pub tentative_matches: usize,
    pub inliers: usize,
    pub inlier_ratio: f64,
    pub source_coverage: f64,
    pub reprojection_rmse_px: f64,
}

pub(crate) fn extract(image: &DynamicImage) -> Result<RegionalFeatures> {
    let (width, height) = image.dimensions();
    let mut gray = image.to_luma8();
    if width.max(height) > MAX_SIDE {
        gray = DynamicImage::ImageLuma8(gray)
            .resize(MAX_SIDE, MAX_SIDE, FilterType::Triangle)
            .into_luma8();
    }
    let (working_width, working_height) = gray.dimensions();
    let mut result = RegionalFeatures {
        width,
        height,
        working_width,
        working_height,
        features: Vec::new(),
    };
    if working_width.min(working_height) < ORB_MIN_SIDE {
        return Ok(result);
    }
    let source = Image::<Gray8>::from_vec(
        working_width as usize,
        working_height as usize,
        gray.into_raw(),
    )
    .map_err(backend_error)?;
    let params = OrbParams {
        max_features: MAX_FEATURES,
        levels: 6,
        ..OrbParams::default()
    };
    let (points, descriptors) =
        detect_and_compute_orb(source.as_view(), params).map_err(backend_error)?;
    result.features = points
        .into_iter()
        .zip(descriptors)
        .map(|(point, descriptor)| LocalFeature {
            x: point.pt.x,
            y: point.pt.y,
            words: descriptor.words,
        })
        .collect();
    Ok(result)
}

pub(super) fn align(
    query: &RegionalFeatures,
    candidate: &RegionalFeatures,
) -> Result<Option<RegionalAlignment>> {
    if query.features.len().min(candidate.features.len()) < MIN_INLIERS {
        return Ok(None);
    }
    let describe = |features: &RegionalFeatures| {
        features
            .features
            .iter()
            .map(|feature| BinaryDescriptor {
                words: feature.words,
            })
            .collect::<Vec<_>>()
    };
    let query_descriptors = describe(query);
    let candidate_descriptors = describe(candidate);
    let mutual: BTreeSet<_> =
        match_hamming_cross_check(&query_descriptors, &candidate_descriptors, MAX_HAMMING)
            .into_iter()
            .map(|pair| (pair.query_idx, pair.train_idx))
            .collect();
    let matches = match_hamming(
        &query_descriptors,
        &candidate_descriptors,
        MAX_HAMMING,
        Some(MATCH_RATIO),
    );
    let (query_points, candidate_points): (Vec<_>, Vec<_>) = matches
        .into_iter()
        .filter(|pair| mutual.contains(&(pair.query_idx, pair.train_idx)))
        .map(|pair| {
            let q = &query.features[pair.query_idx];
            let c = &candidate.features[pair.train_idx];
            (Point2f::new(q.x, q.y), Point2f::new(c.x, c.y))
        })
        .unzip();
    if query_points.len() < MIN_INLIERS {
        return Ok(None);
    }
    if let Some(alignment) = fit(
        query,
        candidate,
        &query_points,
        &candidate_points,
        RegionIn::Candidate,
    )? {
        return Ok(Some(alignment));
    }
    fit(
        candidate,
        query,
        &candidate_points,
        &query_points,
        RegionIn::Query,
    )
}

fn fit(
    source: &RegionalFeatures,
    destination: &RegionalFeatures,
    from: &[Point2f],
    to: &[Point2f],
    region_in: RegionIn,
) -> Result<Option<RegionalAlignment>> {
    let params = RansacParams {
        max_iters: 400,
        reproj_threshold: 2.5,
        ..RansacParams::default()
    };
    let Some(fit) = find_homography(from, to, params).map_err(backend_error)? else {
        return Ok(None);
    };
    let ratio = fit.inlier_count as f64 / from.len() as f64;
    if fit.inlier_count < MIN_INLIERS || ratio < 0.35 {
        return Ok(None);
    }
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    let (width, height) = (source.working_width as f32, source.working_height as f32);
    let mut quadrants = 0u32;
    let mut squared_error = 0.0;
    for ((&left, &right), &inlier) in from.iter().zip(to).zip(&fit.inliers) {
        if inlier {
            min[0] = min[0].min(left.x);
            min[1] = min[1].min(left.y);
            max[0] = max[0].max(left.x);
            max[1] = max[1].max(left.y);
            let quadrant =
                usize::from(left.x >= width / 2.0) + 2 * usize::from(left.y >= height / 2.0);
            quadrants |= 1 << quadrant;
            let Some(projected) = fit.homography.apply(left) else {
                return Ok(None);
            };
            let [px, py] = pixel_coordinates(destination, projected);
            let [rx, ry] = pixel_coordinates(destination, right);
            squared_error += (px - rx).powi(2) + (py - ry).powi(2);
        }
    }
    let coverage = f64::from((max[0] - min[0]) * (max[1] - min[1]) / (width * height));
    if quadrants.count_ones() < 3 || coverage < 0.08 || !squared_error.is_finite() {
        return Ok(None);
    }
    let mut polygon = [[0.0; 2]; 4];
    for (vertex, (x, y)) in
        polygon
            .iter_mut()
            .zip([(0.0, 0.0), (width, 0.0), (width, height), (0.0, height)])
    {
        let Some(projected) = fit.homography.apply(Point2f::new(x - 0.5, y - 0.5)) else {
            return Ok(None);
        };
        *vertex = pixel_coordinates(destination, projected);
    }
    if !valid_polygon(&polygon, destination.width, destination.height) {
        return Ok(None);
    }
    Ok(Some(RegionalAlignment {
        region_in,
        image_width: destination.width,
        image_height: destination.height,
        polygon,
        tentative_matches: from.len(),
        inliers: fit.inlier_count,
        inlier_ratio: ratio,
        source_coverage: coverage,
        reprojection_rmse_px: (squared_error / fit.inlier_count as f64).sqrt(),
    }))
}

fn pixel_coordinates(image: &RegionalFeatures, point: Point2f) -> [f64; 2] {
    [
        (f64::from(point.x) + 0.5) * f64::from(image.width) / f64::from(image.working_width),
        (f64::from(point.y) + 0.5) * f64::from(image.height) / f64::from(image.working_height),
    ]
}

fn valid_polygon(polygon: &[[f64; 2]; 4], width: u32, height: u32) -> bool {
    let (width, height) = (f64::from(width), f64::from(height));
    let tolerance = 4.0 + 0.01 * width.max(height);
    if polygon.iter().any(|&[x, y]| {
        !x.is_finite()
            || !y.is_finite()
            || x < -tolerance
            || y < -tolerance
            || x > width + tolerance
            || y > height + tolerance
    }) {
        return false;
    }
    let turns = std::array::from_fn::<_, 4, _>(|i| {
        let [ax, ay] = polygon[i];
        let [bx, by] = polygon[(i + 1) % 4];
        let [cx, cy] = polygon[(i + 2) % 4];
        (bx - ax) * (cy - by) - (by - ay) * (cx - bx)
    });
    turns.iter().all(|&turn| turn > 8.0) || turns.iter().all(|&turn| turn < -8.0)
}

fn backend_error(error: purevision_core::VisionError) -> Error {
    Error::InvalidInput(format!("regional image features: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GrayImage;

    fn generated(seed: u32) -> DynamicImage {
        let mut state = seed;
        let pixels = (0..320 * 264)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect();
        DynamicImage::ImageLuma8(GrayImage::from_raw(320, 264, pixels).unwrap())
    }

    #[test]
    fn localizes_crop_in_either_direction_and_rejects_unrelated_pixels() {
        let source = generated(147);
        let region = source.crop_imm(48, 37, 180, 160);
        let source = extract(&source).unwrap();
        let region = extract(&region).unwrap();
        let unrelated = extract(&generated(202)).unwrap();
        let forward = align(&region, &source).unwrap().unwrap();
        assert_eq!(forward.region_in, RegionIn::Candidate);
        assert!(forward.inliers >= 8);
        assert!((forward.polygon[0][0] - 48.0).abs() < 2.0);
        assert!((forward.polygon[0][1] - 37.0).abs() < 2.0);
        let reverse = align(&source, &region).unwrap().unwrap();
        assert_eq!(reverse.region_in, RegionIn::Query);
        assert!(align(&region, &unrelated).unwrap().is_none());
    }

    #[test]
    fn repeated_texture_does_not_produce_an_ambiguous_region() {
        let sample = generated(25).into_luma8();
        let repeated = DynamicImage::ImageLuma8(GrayImage::from_fn(320, 264, |x, y| {
            *sample.get_pixel(x % 16, y % 16)
        }));
        let crop = repeated.crop_imm(48, 37, 180, 160);
        let repeated = extract(&repeated).unwrap();
        let crop = extract(&crop).unwrap();
        assert!(crop.features.len() >= MIN_INLIERS);
        assert!(repeated.features.len() >= MIN_INLIERS);
        assert!(align(&crop, &repeated).unwrap().is_none());
    }
}
