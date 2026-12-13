use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::multipart::{MultipartError, MultipartRejection};
use axum::extract::rejection::QueryRejection;
use axum::extract::{Multipart, Query, State};
use axum::http::StatusCode;
use openlens_core::{
    BinaryDistances, ImageSearchIntent, MatchType, Occurrence, SearchResponse, SearchStatus,
};
use serde::{Deserialize, Serialize};

use crate::http_error::ApiError;
use crate::{ApiState, MAX_UPLOAD_BYTES};

const UPLOAD_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const INTENTS: &[&str] = if cfg!(feature = "regions") {
    &["exact", "copy", "partial"]
} else {
    &["exact", "copy"]
};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SearchIntent {
    Exact,
    Copy,
    Partial,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct SearchOptions {
    collection: String,
    intent: SearchIntent,
    limit: u32,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            collection: "default".into(),
            intent: SearchIntent::Exact,
            limit: 20,
        }
    }
}

pub(crate) async fn search(
    State(state): State<ApiState>,
    options: Result<Query<SearchOptions>, QueryRejection>,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<Json<SearchResult>, ApiError> {
    let Query(options) = options.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_options",
            "Use intent exact, copy, or partial, a collection name, and a limit from 1 to 100.",
        )
    })?;
    if options.collection.len() > 64 || !(1..=100).contains(&options.limit) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_options",
            "Use a collection name of at most 64 bytes and a limit from 1 to 100.",
        ));
    }
    if matches!(options.intent, SearchIntent::Partial) && !cfg!(feature = "regions") {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "regional_search_unavailable",
            "Partial search requires an OpenLens build with the regions feature.",
        ));
    }
    let multipart = multipart.map_err(|_| invalid_upload())?;
    let slot = state.reserve()?;
    let image = tokio::time::timeout(UPLOAD_TIMEOUT, read_image(multipart))
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::REQUEST_TIMEOUT,
                "upload_timeout",
                "The upload exceeded the time limit.",
            )
        })??;
    state
        .index(slot, move |index| {
            let intent = match options.intent {
                SearchIntent::Exact => ImageSearchIntent::Exact,
                SearchIntent::Copy => ImageSearchIntent::Copy,
                SearchIntent::Partial => {
                    #[cfg(feature = "regions")]
                    {
                        let result = index
                            .search_regions_bytes(&image, &options.collection, options.limit)
                            .map_err(ApiError::index)?;
                        return Ok(Json(result.into()));
                    }
                    #[cfg(not(feature = "regions"))]
                    unreachable!("regional availability is checked before reading uploads");
                }
            };
            let result = index
                .search_image_bytes(&image, &options.collection, options.limit, intent)
                .map_err(ApiError::index)?;
            Ok(Json(result.into()))
        })
        .await
}

async fn read_image(mut multipart: Multipart) -> Result<Bytes, ApiError> {
    let Some(field) = multipart.next_field().await.map_err(multipart_error)? else {
        return Err(invalid_upload());
    };
    if field.name() != Some("image") {
        return Err(invalid_upload());
    }
    let image = field.bytes().await.map_err(multipart_error)?;
    if image.len() > MAX_UPLOAD_BYTES {
        return Err(payload_too_large());
    }
    if image.is_empty()
        || multipart
            .next_field()
            .await
            .map_err(multipart_error)?
            .is_some()
    {
        return Err(invalid_upload());
    }
    Ok(image)
}

fn multipart_error(error: MultipartError) -> ApiError {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        payload_too_large()
    } else {
        invalid_upload()
    }
}

fn invalid_upload() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_upload",
        "Send one non-empty multipart field named image.",
    )
}

fn payload_too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "upload_too_large",
        "The maximum image upload size is 32 MiB.",
    )
}

#[derive(Serialize)]
pub(crate) struct SearchResult {
    schema_version: &'static str,
    status: SearchStatus,
    collection: String,
    generation: i64,
    intent: &'static str,
    matches: Vec<ExactResult>,
    related: Vec<CopyResult>,
    #[cfg(feature = "regions")]
    #[serde(skip_serializing_if = "Option::is_none")]
    regional: Option<RegionalResult>,
    degraded_capabilities: Vec<&'static str>,
    elapsed_ms: f64,
}

#[derive(Serialize)]
struct ExactResult {
    asset_id: String,
    match_type: MatchType,
    width: u32,
    height: u32,
    confidence: Option<f64>,
    occurrence_count: i64,
    occurrences: Vec<PublicOccurrence>,
}

#[derive(Serialize)]
struct CopyResult {
    asset_id: String,
    match_type: MatchType,
    verification: &'static str,
    confidence: Option<f64>,
    scores: BinaryDistances,
    example_occurrence: PublicOccurrence,
}

#[derive(Serialize)]
struct PublicOccurrence {
    display_name: Option<String>,
    observed_at: String,
    match_type: MatchType,
}

#[cfg(feature = "regions")]
#[derive(Serialize)]
struct RegionalResult {
    status: &'static str,
    query_keypoints: usize,
    common_buckets_skipped: usize,
    candidate_count: usize,
    posting_budget_reached: bool,
    shortlist_truncated: bool,
    matches: Vec<RegionalMatchResult>,
}

#[cfg(feature = "regions")]
#[derive(Serialize)]
struct RegionalMatchResult {
    asset_id: String,
    display_name: Option<String>,
    matching_buckets: u32,
    verification: &'static str,
    confidence: Option<f64>,
    alignment: openlens_core::RegionalAlignment,
}

impl From<SearchResponse> for SearchResult {
    fn from(response: SearchResponse) -> Self {
        Self {
            schema_version: response.schema_version,
            status: response.status,
            collection: response.collection,
            generation: response.generation,
            intent: response.intent,
            matches: response
                .matches
                .into_iter()
                .map(|result| ExactResult {
                    asset_id: result.asset_id,
                    match_type: result.match_type,
                    width: result.width,
                    height: result.height,
                    confidence: result.confidence,
                    occurrence_count: result.occurrence_count,
                    occurrences: result
                        .occurrences
                        .into_iter()
                        .map(PublicOccurrence::from)
                        .collect(),
                })
                .collect(),
            related: response
                .related
                .into_iter()
                .map(|result| CopyResult {
                    asset_id: result.asset_id,
                    match_type: result.match_type,
                    verification: result.verification,
                    confidence: result.confidence,
                    scores: result.scores,
                    example_occurrence: result.example_occurrence.into(),
                })
                .collect(),
            #[cfg(feature = "regions")]
            regional: None,
            degraded_capabilities: response.degraded_capabilities,
            elapsed_ms: response.elapsed_ms,
        }
    }
}

#[cfg(feature = "regions")]
impl From<openlens_core::RegionalSearch> for SearchResult {
    fn from(response: openlens_core::RegionalSearch) -> Self {
        let mut degraded_capabilities = Vec::new();
        let status = match response.status {
            "matches" => SearchStatus::Match,
            "regional_index_missing" => {
                degraded_capabilities.push("regional_index_missing");
                SearchStatus::Partial
            }
            _ => SearchStatus::NoMatch,
        };
        if response.posting_budget_reached {
            degraded_capabilities.push("regional_posting_budget");
        }
        if response.shortlist_truncated {
            degraded_capabilities.push("regional_shortlist_limit");
        }
        Self {
            schema_version: response.schema_version,
            status,
            collection: response.collection,
            generation: response.generation,
            intent: "partial",
            matches: Vec::new(),
            related: Vec::new(),
            regional: Some(RegionalResult {
                status: response.status,
                query_keypoints: response.query_keypoints,
                common_buckets_skipped: response.common_buckets_skipped,
                candidate_count: response.candidate_count,
                posting_budget_reached: response.posting_budget_reached,
                shortlist_truncated: response.shortlist_truncated,
                matches: response
                    .matches
                    .into_iter()
                    .map(|result| RegionalMatchResult {
                        asset_id: result.asset_id,
                        display_name: display_name(&result.example_path),
                        matching_buckets: result.matching_buckets,
                        verification: result.verification,
                        confidence: result.confidence,
                        alignment: result.alignment,
                    })
                    .collect(),
            }),
            degraded_capabilities,
            elapsed_ms: response.elapsed_ms,
        }
    }
}

impl From<Occurrence> for PublicOccurrence {
    fn from(occurrence: Occurrence) -> Self {
        Self {
            display_name: display_name(&occurrence.path),
            observed_at: occurrence.observed_at,
            match_type: occurrence.match_type,
        }
    }
}

fn display_name(path: &str) -> Option<String> {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}
