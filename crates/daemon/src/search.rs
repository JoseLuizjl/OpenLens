use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::multipart::{MultipartError, MultipartRejection};
use axum::extract::rejection::QueryRejection;
use axum::extract::{Multipart, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use openlens_core::{
    BinaryDistances, CopyCandidate, ExactMatch, ImageSearchIntent, Index, MAX_QUERY_IMAGES,
    MatchType, MultiImageSearch, Occurrence, QueryCombination, QueryHit, SearchResponse,
    SearchStatus,
};
use serde::{Deserialize, Serialize};

use crate::http_error::ApiError;
use crate::movie_search::MovieResult;
use crate::{ApiState, MAX_UPLOAD_BYTES};

const UPLOAD_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const INTENTS: &[&str] = if cfg!(feature = "regions") {
    &["exact", "copy", "partial", "movie"]
} else {
    &["exact", "copy", "movie"]
};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SearchIntent {
    Exact,
    Copy,
    Partial,
    Movie,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct SearchOptions {
    collection: String,
    intent: SearchIntent,
    limit: u32,
    combine: Option<QueryCombination>,
    #[serde(rename = "async")]
    background: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            collection: "default".into(),
            intent: SearchIntent::Exact,
            limit: 20,
            combine: None,
            background: false,
        }
    }
}

pub(crate) async fn search(
    State(state): State<ApiState>,
    options: Result<Query<SearchOptions>, QueryRejection>,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<Response, ApiError> {
    let Query(options) = options.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_options",
            "Use intent exact, copy, partial, or movie, a collection name, a limit from 1 to 100, and an optional combination of union or intersection.",
        )
    })?;
    if options.collection.len() > 64 || !(1..=100).contains(&options.limit) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_options",
            "Use a collection name of at most 64 bytes and a limit from 1 to 100.",
        ));
    }
    if matches!(options.intent, SearchIntent::Partial | SearchIntent::Movie)
        && options.combine.is_some()
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_options",
            "Use exact or copy intent to combine multiple images.",
        ));
    }
    if matches!(options.intent, SearchIntent::Partial) && !cfg!(feature = "regions") {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "regional_search_unavailable",
            "Partial search requires an OpenLens build with the regions feature.",
        ));
    }
    let multiple = options.combine.is_some();
    let multipart = multipart.map_err(|_| invalid_upload(multiple))?;
    let slot = state.reserve()?;
    let images = tokio::time::timeout(UPLOAD_TIMEOUT, read_images(multipart, multiple))
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::REQUEST_TIMEOUT,
                "upload_timeout",
                "The upload exceeded the time limit.",
            )
        })??;
    let background = options.background;
    let task = move |index: &mut Index| execute_search(index, options, &images);
    if background {
        crate::search_jobs::submit(
            state,
            slot,
            crate::search_jobs::JobKind::Image,
            move |index, _| task(index),
        )
    } else {
        state
            .index(slot, task)
            .await
            .map(|payload| Json(payload).into_response())
    }
}

fn execute_search(
    index: &mut Index,
    options: SearchOptions,
    images: &[Bytes],
) -> Result<SearchPayload, ApiError> {
    let intent = match options.intent {
        SearchIntent::Exact => ImageSearchIntent::Exact,
        SearchIntent::Copy => ImageSearchIntent::Copy,
        SearchIntent::Movie => {
            let result = index
                .search_movie_bytes(&images[0], &options.collection, options.limit)
                .map_err(ApiError::index)?;
            return Ok(SearchPayload::Movie(result.into()));
        }
        SearchIntent::Partial => {
            #[cfg(feature = "regions")]
            {
                let result = index
                    .search_regions_bytes(&images[0], &options.collection, options.limit)
                    .map_err(ApiError::index)?;
                return Ok(SearchPayload::Single(result.into()));
            }
            #[cfg(not(feature = "regions"))]
            unreachable!("regional availability is checked before reading uploads");
        }
    };
    if let Some(combination) = options.combine {
        let result = index
            .search_multiple_image_bytes(
                images,
                &options.collection,
                options.limit,
                intent,
                combination,
            )
            .map_err(ApiError::index)?;
        return Ok(SearchPayload::Multiple(result.into()));
    }
    let result = index
        .search_image_bytes(&images[0], &options.collection, options.limit, intent)
        .map_err(ApiError::index)?;
    Ok(SearchPayload::Single(result.into()))
}

async fn read_images(mut multipart: Multipart, multiple: bool) -> Result<Vec<Bytes>, ApiError> {
    let accepted = if multiple {
        2..=MAX_QUERY_IMAGES
    } else {
        1..=1
    };
    let mut images = Vec::new();
    let mut total = 0;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|error| multipart_error(error, multiple))?
    {
        if field.name() != Some("image") || images.len() == *accepted.end() {
            return Err(invalid_upload(multiple));
        }
        let image = field
            .bytes()
            .await
            .map_err(|error| multipart_error(error, multiple))?;
        if image.is_empty() {
            return Err(invalid_upload(multiple));
        }
        total += image.len();
        if total > MAX_UPLOAD_BYTES {
            return Err(payload_too_large());
        }
        images.push(image);
    }
    if !accepted.contains(&images.len()) {
        return Err(invalid_upload(multiple));
    }
    Ok(images)
}

fn multipart_error(error: MultipartError, multiple: bool) -> ApiError {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        payload_too_large()
    } else {
        invalid_upload(multiple)
    }
}

fn invalid_upload(multiple: bool) -> ApiError {
    let message = if multiple {
        "Send between two and eight non-empty multipart fields named image."
    } else {
        "Send one non-empty multipart field named image."
    };
    ApiError::new(StatusCode::BAD_REQUEST, "invalid_upload", message)
}

fn payload_too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "upload_too_large",
        "The maximum total image upload size is 32 MiB.",
    )
}

#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum SearchPayload {
    Single(SearchResult),
    Multiple(MultiSearchResult),
    Movie(MovieResult),
}

#[derive(Serialize)]
pub(crate) struct MultiSearchResult {
    schema_version: &'static str,
    status: SearchStatus,
    collection: String,
    generation: i64,
    intent: &'static str,
    combination: QueryCombination,
    query_count: usize,
    groups: Vec<PublicAssetGroup>,
    degraded_capabilities: Vec<&'static str>,
    elapsed_ms: f64,
}

#[derive(Serialize)]
struct PublicAssetGroup {
    asset_id: String,
    exact_queries: usize,
    verification: &'static str,
    evidence: Vec<PublicEvidence>,
}

#[derive(Serialize)]
struct PublicEvidence {
    query: usize,
    rank: usize,
    #[serde(flatten)]
    hit: PublicHit,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "result")]
enum PublicHit {
    Exact(ExactResult),
    CopyCandidate(CopyResult),
}

impl From<MultiImageSearch> for MultiSearchResult {
    fn from(response: MultiImageSearch) -> Self {
        Self {
            schema_version: response.schema_version,
            status: response.status,
            collection: response.collection,
            generation: response.generation,
            intent: response.intent,
            combination: response.combination,
            query_count: response.query_count,
            groups: response
                .groups
                .into_iter()
                .map(|group| PublicAssetGroup {
                    asset_id: group.asset_id,
                    exact_queries: group.exact_queries,
                    verification: group.verification,
                    evidence: group
                        .evidence
                        .into_iter()
                        .map(|evidence| PublicEvidence {
                            query: evidence.query,
                            rank: evidence.rank,
                            hit: match evidence.hit {
                                QueryHit::Exact(result) => PublicHit::Exact(result.into()),
                                QueryHit::CopyCandidate(result) => {
                                    PublicHit::CopyCandidate(result.into())
                                }
                            },
                        })
                        .collect(),
                })
                .collect(),
            degraded_capabilities: response.degraded_capabilities,
            elapsed_ms: response.elapsed_ms,
        }
    }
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
                .map(ExactResult::from)
                .collect(),
            related: response.related.into_iter().map(CopyResult::from).collect(),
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

impl From<ExactMatch> for ExactResult {
    fn from(result: ExactMatch) -> Self {
        Self {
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
        }
    }
}

impl From<CopyCandidate> for CopyResult {
    fn from(result: CopyCandidate) -> Self {
        Self {
            asset_id: result.asset_id,
            match_type: result.match_type,
            verification: result.verification,
            confidence: result.confidence,
            scores: result.scores,
            example_occurrence: result.example_occurrence.into(),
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

pub(crate) fn display_name(path: &str) -> Option<String> {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}
