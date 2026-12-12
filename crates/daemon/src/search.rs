use std::io::Write;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::multipart::{MultipartError, MultipartRejection};
use axum::extract::rejection::QueryRejection;
use axum::extract::{Multipart, Query, State};
use axum::http::StatusCode;
use openlens_core::{BinaryDistances, MatchType, Occurrence, SearchResponse, SearchStatus};
use serde::{Deserialize, Serialize};

use crate::http_error::ApiError;
use crate::{ApiState, MAX_UPLOAD_BYTES};

const UPLOAD_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct SearchOptions {
    collection: String,
    intent: Intent,
    limit: u32,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            collection: "default".into(),
            intent: Intent::Exact,
            limit: 20,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Intent {
    Exact,
    Copy,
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
            "Use intent exact or copy, a collection name, and a limit from 1 to 100.",
        )
    })?;
    if options.collection.len() > 64 || !(1..=100).contains(&options.limit) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_options",
            "Use a collection name of at most 64 bytes and a limit from 1 to 100.",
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
            let mut upload =
                tempfile::NamedTempFile::new().map_err(|_| ApiError::index_unavailable())?;
            upload
                .write_all(&image)
                .map_err(|_| ApiError::index_unavailable())?;
            let upload = upload.into_temp_path();
            let result = match options.intent {
                Intent::Exact => index.search_exact(&upload, &options.collection, options.limit),
                Intent::Copy => index.search_copy(&upload, &options.collection, options.limit),
            }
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
            degraded_capabilities: response.degraded_capabilities,
            elapsed_ms: response.elapsed_ms,
        }
    }
}

impl From<Occurrence> for PublicOccurrence {
    fn from(occurrence: Occurrence) -> Self {
        Self {
            display_name: occurrence
                .path
                .rsplit(['/', '\\'])
                .next()
                .filter(|name| !name.is_empty())
                .map(str::to_owned),
            observed_at: occurrence.observed_at,
            match_type: occurrence.match_type,
        }
    }
}
