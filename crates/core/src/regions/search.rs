use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use image::DynamicImage;
use rusqlite::{Connection, params};
use serde::Serialize;

use super::geometry::{RegionalAlignment, align, extract};
use super::{MIN_INLIERS, RegionalFeatures, buckets, storage};
use crate::index::{require_collection, schema_version};
use crate::media::{decode, read_decoded_image};
use crate::{Error, Index, Result};

const SHORTLIST_LIMIT: usize = 32;
const MAX_BUCKET_MATCHES: usize = 128;
const POSTING_BUDGET: usize = 32_768;

#[derive(Serialize)]
pub struct RegionalSearch {
    pub schema_version: &'static str,
    pub status: &'static str,
    pub collection: String,
    pub generation: i64,
    pub query_keypoints: usize,
    pub common_buckets_skipped: usize,
    pub candidate_count: usize,
    pub posting_budget_reached: bool,
    pub shortlist_truncated: bool,
    pub elapsed_ms: f64,
    pub matches: Vec<RegionalMatch>,
}

#[derive(Serialize)]
pub struct RegionalMatch {
    pub asset_id: String,
    pub example_path: String,
    pub matching_buckets: u32,
    pub verification: &'static str,
    pub confidence: Option<f64>,
    pub alignment: RegionalAlignment,
}

impl Index {
    pub fn search_regions(
        &mut self,
        path: &Path,
        collection: &str,
        limit: u32,
    ) -> Result<RegionalSearch> {
        self.search_regions_from(collection, limit, || read_decoded_image(path))
    }

    pub fn search_regions_bytes(
        &mut self,
        bytes: &[u8],
        collection: &str,
        limit: u32,
    ) -> Result<RegionalSearch> {
        self.search_regions_from(collection, limit, || decode(bytes))
    }

    fn search_regions_from(
        &mut self,
        collection: &str,
        limit: u32,
        read_query: impl FnOnce() -> Result<DynamicImage>,
    ) -> Result<RegionalSearch> {
        if !(1..=100).contains(&limit) {
            return Err(Error::InvalidInput(
                "regional result limit must be between 1 and 100".into(),
            ));
        }
        let started = Instant::now();
        let query = extract(&read_query()?)?;
        let snapshot = self.connection.transaction()?;
        require_collection(&snapshot, collection)?;
        let generation = snapshot.query_row(
            "SELECT generation FROM index_state WHERE singleton = 1",
            [],
            |row| row.get(0),
        )?;
        let has_index = schema_version(&snapshot)? >= 5
            && snapshot.query_row(
                "SELECT EXISTS (
                SELECT 1 FROM regional_features_v1 f JOIN encodings e USING (pixel_hash)
                JOIN occurrences o USING (byte_hash) WHERE o.collection = ?1
             )",
                [collection],
                |row| row.get::<_, bool>(0),
            )?;
        let mut metrics = Shortlist::default();
        let matches = if !has_index || query.features.len() < MIN_INLIERS {
            Vec::new()
        } else {
            metrics = shortlist(&snapshot, collection, &query)?;
            verify_matches(
                &snapshot,
                &self.directory,
                collection,
                &query,
                &metrics,
                limit as usize,
            )?
        };
        snapshot.commit()?;
        let status = if !has_index {
            "regional_index_missing"
        } else if query.features.len() < MIN_INLIERS {
            "insufficient_detail"
        } else if matches.is_empty() {
            "no_verified_match"
        } else {
            "matches"
        };
        Ok(RegionalSearch {
            schema_version: "1.0",
            status,
            collection: collection.into(),
            generation,
            query_keypoints: query.features.len(),
            common_buckets_skipped: metrics.common_buckets_skipped,
            candidate_count: metrics.assets.len(),
            posting_budget_reached: metrics.posting_budget_reached,
            shortlist_truncated: metrics.shortlist_truncated,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            matches,
        })
    }
}

#[derive(Default)]
struct Shortlist {
    assets: Vec<([u8; 32], u32)>,
    common_buckets_skipped: usize,
    posting_budget_reached: bool,
    shortlist_truncated: bool,
}

fn shortlist(
    connection: &Connection,
    collection: &str,
    query: &RegionalFeatures,
) -> Result<Shortlist> {
    let mut postings = connection.prepare(
        "SELECT p.pixel_hash FROM regional_postings_v1 p WHERE p.bucket = ?1 AND EXISTS (
             SELECT 1 FROM encodings e JOIN occurrences o USING (byte_hash)
             WHERE e.pixel_hash = p.pixel_hash AND o.collection = ?2
         ) ORDER BY p.pixel_hash LIMIT ?3",
    )?;
    let mut votes: BTreeMap<[u8; 32], u32> = BTreeMap::new();
    let mut visited = 0;
    let mut result = Shortlist::default();
    for bucket in buckets(query) {
        let hits = postings
            .query_map(
                params![bucket, collection, (MAX_BUCKET_MATCHES + 1) as u32],
                |row| row.get(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if visited + hits.len() > POSTING_BUDGET {
            result.posting_budget_reached = true;
            break;
        }
        visited += hits.len();
        if hits.len() > MAX_BUCKET_MATCHES {
            result.common_buckets_skipped += 1;
            continue;
        }
        for asset in hits {
            *votes.entry(asset).or_default() += 1;
        }
    }
    result.assets = votes.into_iter().collect();
    result
        .assets
        .sort_unstable_by(|left, right| right.1.cmp(&left.1).then(left.0.cmp(&right.0)));
    result.shortlist_truncated = result.assets.len() > SHORTLIST_LIMIT;
    result.assets.truncate(SHORTLIST_LIMIT);
    Ok(result)
}

fn verify_matches(
    connection: &Connection,
    directory: &Path,
    collection: &str,
    query: &RegionalFeatures,
    shortlist: &Shortlist,
    limit: usize,
) -> Result<Vec<RegionalMatch>> {
    let mut lookup = connection.prepare(
        "SELECT f.segment, f.bytes, MIN(o.path) FROM regional_features_v1 f
         JOIN encodings e USING (pixel_hash) JOIN occurrences o USING (byte_hash)
         WHERE f.pixel_hash = ?1 AND o.collection = ?2 GROUP BY f.pixel_hash",
    )?;
    let mut matches = Vec::new();
    for (asset, votes) in &shortlist.assets {
        let (digest, bytes, example_path) = lookup
            .query_row(params![asset.as_slice(), collection], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
        let target = storage::read(directory, asset, &digest, bytes)?;
        if let Some(alignment) = align(query, &target)? {
            matches.push(RegionalMatch {
                asset_id: blake3::Hash::from_bytes(*asset).to_hex().to_string(),
                example_path,
                matching_buckets: *votes,
                verification: "geometric",
                confidence: None,
                alignment,
            });
        }
    }
    matches.sort_unstable_by(|left, right| {
        right
            .alignment
            .inliers
            .cmp(&left.alignment.inliers)
            .then(
                right
                    .alignment
                    .inlier_ratio
                    .total_cmp(&left.alignment.inlier_ratio),
            )
            .then(
                left.alignment
                    .reprojection_rmse_px
                    .total_cmp(&right.alignment.reprojection_rmse_px),
            )
            .then(left.asset_id.cmp(&right.asset_id))
    });
    matches.truncate(limit);
    Ok(matches)
}
