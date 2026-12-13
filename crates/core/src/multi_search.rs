use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::index::require_collection;
use crate::media::{Fingerprints, fingerprint_encoded, fingerprint_file};
use crate::search::{search_fingerprints, validate_occurrence_limit};
use crate::{CopyCandidate, Error, ExactMatch, ImageSearchIntent, Index, Result, SearchStatus};

pub const MAX_QUERY_IMAGES: usize = 8;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryCombination {
    Union,
    Intersection,
}

#[derive(Debug, Serialize)]
pub struct MultiImageSearch {
    pub schema_version: &'static str,
    pub status: SearchStatus,
    pub collection: String,
    pub generation: i64,
    pub intent: &'static str,
    pub combination: QueryCombination,
    pub query_count: usize,
    pub groups: Vec<AssetGroup>,
    pub degraded_capabilities: Vec<&'static str>,
    pub elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
pub struct AssetGroup {
    pub asset_id: String,
    pub exact_queries: usize,
    pub verification: &'static str,
    pub evidence: Vec<QueryEvidence>,
}

#[derive(Debug, Serialize)]
pub struct QueryEvidence {
    pub query: usize,
    pub rank: usize,
    #[serde(flatten)]
    pub hit: QueryHit,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "result")]
pub enum QueryHit {
    Exact(ExactMatch),
    CopyCandidate(CopyCandidate),
}

impl Index {
    pub fn search_multiple_images(
        &mut self,
        paths: &[PathBuf],
        collection: &str,
        limit: u32,
        intent: ImageSearchIntent,
        combination: QueryCombination,
    ) -> Result<MultiImageSearch> {
        validate_query_count(paths.len(), limit)?;
        let started = Instant::now();
        let prepared = paths
            .iter()
            .map(|path| fingerprint_file(path, intent.fingerprint_mode()))
            .collect::<Result<Vec<_>>>()?;
        self.combine_image_fingerprints(prepared, collection, limit, intent, combination, started)
    }

    pub fn search_multiple_image_bytes(
        &mut self,
        images: &[impl AsRef<[u8]>],
        collection: &str,
        limit: u32,
        intent: ImageSearchIntent,
        combination: QueryCombination,
    ) -> Result<MultiImageSearch> {
        validate_query_count(images.len(), limit)?;
        let started = Instant::now();
        let prepared = images
            .iter()
            .map(|image| fingerprint_encoded(image.as_ref(), intent.fingerprint_mode()))
            .collect::<Result<Vec<_>>>()?;
        self.combine_image_fingerprints(prepared, collection, limit, intent, combination, started)
    }

    fn combine_image_fingerprints(
        &mut self,
        prepared: Vec<Fingerprints>,
        collection: &str,
        limit: u32,
        intent: ImageSearchIntent,
        combination: QueryCombination,
        started: Instant,
    ) -> Result<MultiImageSearch> {
        let query_count = prepared.len();
        let snapshot = self.connection.transaction()?;
        require_collection(&snapshot, collection)?;
        let generation = snapshot.query_row(
            "SELECT generation FROM index_state WHERE singleton = 1",
            [],
            |row| row.get(0),
        )?;
        let mut groups = BTreeMap::<String, Vec<QueryEvidence>>::new();
        let mut degraded = BTreeSet::new();
        for (query, fingerprints) in prepared.iter().enumerate() {
            let result = search_fingerprints(&snapshot, collection, limit, fingerprints, started)?;
            degraded.extend(result.degraded_capabilities);
            let evidence = result
                .matches
                .into_iter()
                .map(QueryHit::Exact)
                .chain(result.related.into_iter().map(QueryHit::CopyCandidate));
            for (rank, hit) in evidence.enumerate() {
                let asset_id = match &hit {
                    QueryHit::Exact(result) => &result.asset_id,
                    QueryHit::CopyCandidate(result) => &result.asset_id,
                };
                groups
                    .entry(asset_id.clone())
                    .or_default()
                    .push(QueryEvidence {
                        query: query + 1,
                        rank: rank + 1,
                        hit,
                    });
            }
        }
        snapshot.commit()?;

        let required = match combination {
            QueryCombination::Union => 1,
            QueryCombination::Intersection => query_count,
        };
        let mut groups: Vec<_> = groups
            .into_iter()
            .filter(|(_, evidence)| evidence.len() >= required)
            .map(|(asset_id, evidence)| {
                let exact_queries = evidence
                    .iter()
                    .filter(|entry| matches!(&entry.hit, QueryHit::Exact(_)))
                    .count();
                AssetGroup {
                    asset_id,
                    exact_queries,
                    verification: if exact_queries >= required {
                        "exact"
                    } else {
                        "unverified"
                    },
                    evidence,
                }
            })
            .collect();
        groups.sort_unstable_by(|left, right| {
            right
                .exact_queries
                .cmp(&left.exact_queries)
                .then_with(|| right.evidence.len().cmp(&left.evidence.len()))
                .then_with(|| left.total_rank().cmp(&right.total_rank()))
                .then_with(|| left.asset_id.cmp(&right.asset_id))
        });
        groups.truncate(limit as usize);
        let status = if !degraded.is_empty() {
            SearchStatus::Partial
        } else if groups.iter().any(|group| group.verification == "exact") {
            SearchStatus::Match
        } else if groups.is_empty() {
            SearchStatus::NoMatch
        } else {
            SearchStatus::Partial
        };
        Ok(MultiImageSearch {
            schema_version: "1.0",
            status,
            collection: collection.to_owned(),
            generation,
            intent: match intent {
                ImageSearchIntent::Exact => "exact",
                ImageSearchIntent::Copy => "copy",
            },
            combination,
            query_count,
            groups,
            degraded_capabilities: degraded.into_iter().collect(),
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }
}

fn validate_query_count(count: usize, limit: u32) -> Result<()> {
    validate_occurrence_limit(limit)?;
    if !(2..=MAX_QUERY_IMAGES).contains(&count) {
        return Err(Error::InvalidInput(format!(
            "multi-image search requires between 2 and {MAX_QUERY_IMAGES} images"
        )));
    }
    Ok(())
}

impl AssetGroup {
    fn total_rank(&self) -> usize {
        self.evidence.iter().map(|entry| entry.rank).sum()
    }
}
