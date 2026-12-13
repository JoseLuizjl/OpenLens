use std::collections::BinaryHeap;
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::index::{require_collection, schema_version};
use crate::media::{FingerprintMode, Fingerprints, fingerprint_encoded, fingerprint_file};
use crate::perceptual::{BinaryDistances, BinaryFingerprints};
use crate::{Error, Index, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchStatus {
    Match,
    NoMatch,
    Partial,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchType {
    ExactBytes,
    ExactPixels,
    CopyCandidate,
}

#[derive(Debug, Serialize)]
pub struct SearchResponse {
    pub schema_version: &'static str,
    pub status: SearchStatus,
    pub collection: String,
    pub generation: i64,
    pub intent: &'static str,
    pub matches: Vec<ExactMatch>,
    pub related: Vec<CopyCandidate>,
    pub degraded_capabilities: Vec<&'static str>,
    pub elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
pub struct ExactMatch {
    pub asset_id: String,
    pub match_type: MatchType,
    pub width: u32,
    pub height: u32,
    pub confidence: Option<f64>,
    pub occurrence_count: i64,
    pub occurrences: Vec<Occurrence>,
}

#[derive(Debug, Serialize)]
pub struct Occurrence {
    pub path: String,
    pub observed_at: String,
    pub match_type: MatchType,
}

#[derive(Debug, Serialize)]
pub struct CopyCandidate {
    pub asset_id: String,
    pub match_type: MatchType,
    pub verification: &'static str,
    pub confidence: Option<f64>,
    pub scores: BinaryDistances,
    pub example_occurrence: Occurrence,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImageSearchIntent {
    Exact,
    Copy,
}

impl ImageSearchIntent {
    pub(crate) fn fingerprint_mode(self) -> FingerprintMode {
        match self {
            Self::Exact => FingerprintMode::Exact,
            Self::Copy => FingerprintMode::CopyQuery,
        }
    }
}

impl Index {
    pub fn search_exact(
        &mut self,
        path: &Path,
        collection: &str,
        limit: u32,
    ) -> Result<SearchResponse> {
        self.search(path, collection, limit, FingerprintMode::Exact)
    }

    pub fn search_copy(
        &mut self,
        path: &Path,
        collection: &str,
        limit: u32,
    ) -> Result<SearchResponse> {
        self.search(path, collection, limit, FingerprintMode::CopyQuery)
    }

    pub fn search_image_bytes(
        &mut self,
        bytes: &[u8],
        collection: &str,
        limit: u32,
        intent: ImageSearchIntent,
    ) -> Result<SearchResponse> {
        validate_occurrence_limit(limit)?;
        let start = Instant::now();
        let query = fingerprint_encoded(bytes, intent.fingerprint_mode())?;
        self.search_prepared(collection, limit, &query, start)
    }

    fn search(
        &mut self,
        path: &Path,
        collection: &str,
        limit: u32,
        mode: FingerprintMode,
    ) -> Result<SearchResponse> {
        validate_occurrence_limit(limit)?;
        let start = Instant::now();
        let query = fingerprint_file(path, mode)?;
        self.search_prepared(collection, limit, &query, start)
    }

    fn search_prepared(
        &mut self,
        collection: &str,
        limit: u32,
        query: &Fingerprints,
        start: Instant,
    ) -> Result<SearchResponse> {
        let snapshot = self.connection.transaction()?;
        let result = search_fingerprints(&snapshot, collection, limit, query, start)?;
        snapshot.commit()?;
        Ok(result)
    }
}

pub(crate) fn validate_occurrence_limit(limit: u32) -> Result<()> {
    if !(1..=100).contains(&limit) {
        return Err(Error::InvalidInput(
            "occurrence limit must be between 1 and 100".into(),
        ));
    }
    Ok(())
}

pub(crate) fn search_fingerprints(
    snapshot: &Connection,
    collection: &str,
    limit: u32,
    query: &Fingerprints,
    start: Instant,
) -> Result<SearchResponse> {
    require_collection(snapshot, collection)?;
    let generation = snapshot.query_row(
        "SELECT generation FROM index_state WHERE singleton = 1",
        [],
        |row| row.get(0),
    )?;
    let byte_hash = query.bytes.as_bytes().as_slice();
    let pixel_hash = query.pixels.as_bytes().as_slice();
    let occurrence_count: i64 = snapshot.query_row(
            "SELECT count(*) FROM encodings e JOIN occurrences o USING (byte_hash) WHERE e.pixel_hash = ?1 AND o.collection = ?2",
            params![pixel_hash, collection],
            |row| row.get(0),
        )?;
    let mut matches = Vec::new();
    if occurrence_count != 0 {
        let mut statement = snapshot.prepare(
            "SELECT o.path, o.observed_at, o.byte_hash = ?3 AS exact_bytes
                 FROM encodings e JOIN occurrences o USING (byte_hash)
                 WHERE e.pixel_hash = ?1 AND o.collection = ?2
                 ORDER BY exact_bytes DESC, o.path LIMIT ?4",
        )?;
        let occurrences = statement
            .query_map(params![pixel_hash, collection, byte_hash, limit], |row| {
                let exact_bytes: bool = row.get(2)?;
                Ok(Occurrence {
                    path: row.get(0)?,
                    observed_at: row.get(1)?,
                    match_type: if exact_bytes {
                        MatchType::ExactBytes
                    } else {
                        MatchType::ExactPixels
                    },
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        matches.push(ExactMatch {
            asset_id: query.pixels.to_hex().to_string(),
            match_type: occurrences[0].match_type,
            width: query.width,
            height: query.height,
            confidence: None,
            occurrence_count,
            occurrences,
        });
    }
    let mut degraded_capabilities = Vec::new();
    let related = if let Some(binary) = &query.binary {
        copy_candidates(
            snapshot,
            collection,
            limit,
            binary,
            query.pixels.as_bytes(),
            &mut degraded_capabilities,
        )?
    } else {
        Vec::new()
    };
    let status = if !degraded_capabilities.is_empty() || (matches.is_empty() && !related.is_empty())
    {
        SearchStatus::Partial
    } else if matches.is_empty() {
        SearchStatus::NoMatch
    } else {
        SearchStatus::Match
    };
    Ok(SearchResponse {
        schema_version: "1.0",
        status,
        collection: collection.to_owned(),
        generation,
        intent: if query.binary.is_some() {
            "copy"
        } else {
            "exact"
        },
        matches,
        related,
        degraded_capabilities,
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
    })
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct RankedCandidate {
    scores: BinaryDistances,
    pixel_hash: [u8; 32],
}

fn copy_candidates(
    connection: &rusqlite::Connection,
    collection: &str,
    limit: u32,
    query: &BinaryFingerprints,
    exact: &[u8; 32],
    degraded: &mut Vec<&'static str>,
) -> Result<Vec<CopyCandidate>> {
    if schema_version(connection)? < 2 {
        degraded.push("copy index needs migration and re-ingest");
        return Ok(Vec::new());
    }
    if query.usable_pdq().is_none() {
        degraded.push("query has insufficient detail for reliable perceptual retrieval");
        return Ok(Vec::new());
    }
    let missing: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM occurrences o JOIN encodings e USING (byte_hash)
         LEFT JOIN binary_features_v1 b USING (pixel_hash) WHERE o.collection = ?1 AND b.pixel_hash IS NULL)",
        [collection],
        |row| row.get(0),
    )?;
    if missing {
        degraded.push("collection has assets without binary fingerprints; re-ingest to index them");
    }
    let mut statement = connection.prepare(
        "SELECT b.pixel_hash, b.pdq, b.pdq_quality, b.phash, b.dhash FROM binary_features_v1 b
         WHERE b.pixel_hash != ?1 AND b.pdq IS NOT NULL AND EXISTS (
             SELECT 1 FROM encodings e JOIN occurrences o USING (byte_hash)
             WHERE e.pixel_hash = b.pixel_hash AND o.collection = ?2) ORDER BY b.pixel_hash",
    )?;
    let mut rows = statement.query(params![exact.as_slice(), collection])?;
    let limit = limit as usize;
    let mut top = BinaryHeap::with_capacity(limit);
    let scan_started = Instant::now();
    while let Some(row) = rows.next()? {
        if scan_started.elapsed() >= Duration::from_secs(2) {
            degraded.push("perceptual index scan reached its two-second budget");
            break;
        }
        let Some(scores) = query.distances(&row.get(1)?, row.get(2)?, &row.get(3)?, &row.get(4)?)
        else {
            continue;
        };
        let candidate = RankedCandidate {
            scores,
            pixel_hash: row.get(0)?,
        };
        if top.len() < limit {
            top.push(candidate);
        } else if let Some(mut worst) = top.peek_mut()
            && candidate < *worst
        {
            *worst = candidate;
        }
    }

    let mut occurrence = connection.prepare(
        "SELECT o.path, o.observed_at FROM encodings e JOIN occurrences o USING (byte_hash)
         WHERE e.pixel_hash = ?1 AND o.collection = ?2 ORDER BY o.path LIMIT 1",
    )?;
    top.into_sorted_vec()
        .into_iter()
        .map(|candidate| {
            let example_occurrence = occurrence.query_row(
                params![candidate.pixel_hash.as_slice(), collection],
                |row| {
                    Ok(Occurrence {
                        path: row.get(0)?,
                        observed_at: row.get(1)?,
                        match_type: MatchType::CopyCandidate,
                    })
                },
            )?;
            Ok(CopyCandidate {
                asset_id: blake3::Hash::from_bytes(candidate.pixel_hash)
                    .to_hex()
                    .to_string(),
                match_type: MatchType::CopyCandidate,
                verification: "unverified",
                confidence: None,
                scores: candidate.scores,
                example_occurrence,
            })
        })
        .collect()
}
