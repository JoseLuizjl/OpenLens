use openlens_core::video::{VideoFrameMatch, VideoLabels, VideoSearch};
use openlens_core::{BinaryDistances, SearchStatus};
use serde::Serialize;

#[derive(Serialize)]
pub(crate) struct MovieResult {
    schema_version: &'static str,
    intent: &'static str,
    status: SearchStatus,
    collection: String,
    generation: i64,
    matches: Vec<FrameResult>,
    related: Vec<FrameResult>,
    degraded_capabilities: Vec<&'static str>,
    elapsed_ms: f64,
}

#[derive(Serialize)]
struct FrameResult {
    video_id: String,
    title: String,
    #[serde(flatten)]
    labels: VideoLabels,
    pts: i64,
    time_base_numerator: u32,
    time_base_denominator: u32,
    timestamp_seconds: f64,
    verification: &'static str,
    confidence: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scores: Option<BinaryDistances>,
}

impl From<VideoSearch> for MovieResult {
    fn from(search: VideoSearch) -> Self {
        Self {
            schema_version: search.schema_version,
            intent: search.intent,
            status: search.status,
            collection: search.collection,
            generation: search.generation,
            matches: search.matches.into_iter().map(FrameResult::from).collect(),
            related: search.related.into_iter().map(FrameResult::from).collect(),
            degraded_capabilities: search.degraded_capabilities,
            elapsed_ms: search.elapsed_ms,
        }
    }
}

impl From<VideoFrameMatch> for FrameResult {
    fn from(hit: VideoFrameMatch) -> Self {
        Self {
            video_id: hit.video_id,
            title: hit.title,
            labels: hit.labels,
            pts: hit.pts,
            time_base_numerator: hit.time_base_numerator,
            time_base_denominator: hit.time_base_denominator,
            timestamp_seconds: hit.timestamp_seconds,
            verification: hit.verification,
            confidence: hit.confidence,
            scores: hit.scores,
        }
    }
}
