use std::path::Path;
use std::time::Instant;

use rusqlite::params;
use serde::Serialize;

use crate::index::require_collection;
use crate::media::fingerprint_file;
use crate::{Error, Index, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchStatus {
    Match,
    NoMatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchType {
    ExactBytes,
    ExactPixels,
}

#[derive(Debug, Serialize)]
pub struct SearchResponse {
    pub schema_version: &'static str,
    pub status: SearchStatus,
    pub collection: String,
    pub generation: i64,
    pub intent: &'static str,
    pub matches: Vec<ExactMatch>,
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

impl Index {
    pub fn search_exact(
        &mut self,
        path: &Path,
        collection: &str,
        limit: u32,
    ) -> Result<SearchResponse> {
        if !(1..=100).contains(&limit) {
            return Err(Error::InvalidInput(
                "occurrence limit must be between 1 and 100".into(),
            ));
        }
        let start = Instant::now();
        let query = fingerprint_file(path)?;
        let snapshot = self.connection.transaction()?;
        require_collection(&snapshot, collection)?;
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
        snapshot.commit()?;
        Ok(SearchResponse {
            schema_version: "1.0",
            status: if matches.is_empty() {
                SearchStatus::NoMatch
            } else {
                SearchStatus::Match
            },
            collection: collection.to_owned(),
            generation,
            intent: "exact",
            matches,
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        })
    }
}
