use std::collections::BTreeSet;

#[cfg(feature = "regions")]
mod geometry;
#[cfg(feature = "regions")]
mod search;
mod storage;

#[cfg(feature = "regions")]
pub(crate) use geometry::extract;
#[cfg(feature = "regions")]
pub use geometry::{RegionIn, RegionalAlignment};
#[cfg(feature = "regions")]
pub use search::{RegionalMatch, RegionalSearch};
pub(crate) use storage::{publish, verify};

const MAX_FEATURES: usize = 512;
const MAX_SIDE: u32 = 768;
#[cfg(feature = "regions")]
const MIN_INLIERS: usize = 8;

struct LocalFeature {
    x: f32,
    y: f32,
    words: [u64; 4],
}

pub(crate) struct RegionalFeatures {
    width: u32,
    height: u32,
    working_width: u32,
    working_height: u32,
    features: Vec<LocalFeature>,
}

fn buckets(features: &RegionalFeatures) -> BTreeSet<u32> {
    features
        .features
        .iter()
        .flat_map(|feature| {
            feature
                .words
                .into_iter()
                .enumerate()
                .flat_map(|(word, bits)| {
                    [bits as u16, (bits >> 32) as u16]
                        .into_iter()
                        .enumerate()
                        .map(move |(half, signature)| {
                            (((2 * word + half) as u32) << 16) | u32::from(signature)
                        })
                })
        })
        .collect()
}
