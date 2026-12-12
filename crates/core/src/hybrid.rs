use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use serde::Serialize;

use crate::inference::OnnxImageEncoder;
use crate::media::{FingerprintMode, decode, fingerprint_decoded, read_image_bytes};
use crate::models::{Metric, RepresentationPurpose};
use crate::search::{search_fingerprints, validate_occurrence_limit};
use crate::vectors::{VectorSpace, VectorWrite, rank_vectors, score_direction};
use crate::{
    BinaryDistances, CopyCandidate, Error, ExactMatch, Index, MatchType, Result, SearchStatus,
    VectorBackend, VectorCandidate, VectorSearchTiming,
};

const RRF_OFFSET: f64 = 60.0;

#[derive(Serialize)]
pub struct HybridCopySearch {
    pub schema_version: &'static str,
    pub status: SearchStatus,
    pub intent: &'static str,
    pub collection: String,
    pub generation: i64,
    pub matches: Vec<ExactMatch>,
    pub related: Vec<HybridCopyCandidate>,
    pub vector_route: Option<CopyVectorRoute>,
    pub degraded_capabilities: Vec<&'static str>,
    pub elapsed_ms: f64,
}

#[derive(Serialize)]
pub struct CopyVectorRoute {
    pub model_id: String,
    pub revision: String,
    pub representation_id: String,
    pub metric: Metric,
    pub score_direction: &'static str,
    pub backend: VectorBackend,
    pub vectors_scanned: usize,
    pub timing_ms: VectorSearchTiming,
}

#[derive(Serialize)]
pub struct HybridCopyCandidate {
    pub asset_id: String,
    pub match_type: MatchType,
    pub example_path: String,
    pub rank_score: f64,
    pub confidence: Option<f64>,
    pub verification: &'static str,
    pub perceptual: Option<PerceptualRank>,
    pub vector: Option<VectorRank>,
}

#[derive(Serialize)]
pub struct PerceptualRank {
    pub rank: usize,
    pub scores: BinaryDistances,
}

#[derive(Serialize)]
pub struct VectorRank {
    pub rank: usize,
    pub score: f64,
}

impl Index {
    pub fn search_hybrid_copy(
        &mut self,
        path: &Path,
        collection: &str,
        limit: u32,
        encoder: &mut OnnxImageEncoder,
        backend: VectorBackend,
    ) -> Result<HybridCopySearch> {
        validate_occurrence_limit(limit)?;
        if encoder.manifest().representation.purpose != Some(RepresentationPurpose::Copy) {
            return Err(Error::InvalidInput(
                "hybrid copy search requires a model declaring representation.purpose = copy"
                    .into(),
            ));
        }

        let start = Instant::now();
        let bytes = read_image_bytes(path)?;
        let decoded = decode(&bytes)?;
        let fingerprints = fingerprint_decoded(&bytes, &decoded, FingerprintMode::CopyQuery)?;
        let snapshot = self.connection.transaction()?;
        let classical = search_fingerprints(&snapshot, collection, limit, &fingerprints, start)?;
        let mut degraded = classical.degraded_capabilities;
        let (vector_route, vectors) = if classical.matches.is_empty() {
            let space = VectorSpace::from_manifest(encoder.manifest())?;
            let encoding = Instant::now();
            let values = encoder
                .encode_pixels(&decoded)
                .map_err(|error| Error::InvalidInput(error.to_string()))?;
            let query = VectorWrite::new(&space, values)?;
            let embedding = encoding.elapsed().as_secs_f64() * 1000.0;
            let scanning = Instant::now();
            let (hits, vectors_scanned) = rank_vectors(
                &snapshot,
                &self.directory,
                collection,
                classical.generation,
                &query,
                limit as usize,
                backend,
            )?;
            let scan = scanning.elapsed().as_secs_f64() * 1000.0;
            if vectors_scanned == 0 {
                degraded.push("collection has no vectors for the selected copy model");
            }
            let manifest = encoder.manifest();
            let route = CopyVectorRoute {
                model_id: manifest.id.clone(),
                revision: manifest.revision.clone(),
                representation_id: manifest.representation.id.clone(),
                metric: space.metric,
                score_direction: score_direction(space.metric),
                backend,
                vectors_scanned,
                timing_ms: VectorSearchTiming { embedding, scan },
            };
            (Some(route), hits)
        } else {
            (None, Vec::new())
        };
        snapshot.commit()?;

        let related = fuse(classical.related, vectors, limit as usize);
        let status =
            if !degraded.is_empty() || (classical.matches.is_empty() && !related.is_empty()) {
                SearchStatus::Partial
            } else {
                classical.status
            };
        Ok(HybridCopySearch {
            schema_version: classical.schema_version,
            status,
            intent: "copy",
            collection: classical.collection,
            generation: classical.generation,
            matches: classical.matches,
            related,
            vector_route,
            degraded_capabilities: degraded,
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        })
    }
}

fn fuse(
    perceptual: Vec<CopyCandidate>,
    vectors: Vec<VectorCandidate>,
    limit: usize,
) -> Vec<HybridCopyCandidate> {
    let mut candidates = BTreeMap::new();
    for (index, candidate) in perceptual.into_iter().enumerate() {
        let rank = index + 1;
        let mut entry =
            HybridCopyCandidate::new(candidate.asset_id, candidate.example_occurrence.path);
        entry.perceptual = Some(PerceptualRank {
            rank,
            scores: candidate.scores,
        });
        entry.rank_score = 1.0 / (RRF_OFFSET + rank as f64);
        candidates.insert(entry.asset_id.clone(), entry);
    }
    for (index, candidate) in vectors.into_iter().enumerate() {
        let rank = index + 1;
        let entry = candidates
            .entry(candidate.asset_id.clone())
            .or_insert_with(|| {
                HybridCopyCandidate::new(candidate.asset_id, candidate.example_path)
            });
        entry.vector = Some(VectorRank {
            rank,
            score: candidate.score,
        });
        entry.rank_score += 1.0 / (RRF_OFFSET + rank as f64);
    }
    let mut results: Vec<_> = candidates.into_values().collect();
    results.sort_unstable_by(|a, b| {
        b.rank_score
            .total_cmp(&a.rank_score)
            .then_with(|| a.asset_id.cmp(&b.asset_id))
    });
    results.truncate(limit);
    results
}

impl HybridCopyCandidate {
    fn new(asset_id: String, example_path: String) -> Self {
        Self {
            asset_id,
            example_path,
            match_type: MatchType::CopyCandidate,
            rank_score: 0.0,
            confidence: None,
            verification: "unverified",
            perceptual: None,
            vector: None,
        }
    }
}
