use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use axum::Json;
use axum::extract::{State, rejection::JsonRejection};
use axum::http::StatusCode;
use axum::response::Response;
use openlens_core::manifest::{Record, SearchItem, read_row, resolve_path};
use openlens_core::{ImageSearchIntent, Index, SearchStatus};
use serde::{Deserialize, Serialize};

use crate::ApiState;
use crate::http_error::ApiError;
use crate::local_path::validate_local_path;
use crate::search::SearchResult;
use crate::search_jobs::{self, Job, JobKind};

pub(crate) const MAX_REQUEST_BODY: usize = 16 * 1024;
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_ROWS: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Submission {
    manifest: PathBuf,
    collection: Option<String>,
    intent: Option<ImageSearchIntent>,
    limit: Option<u32>,
}

#[derive(Serialize)]
struct BatchResult {
    rows: Vec<Record<SearchResult>>,
    failed_rows: usize,
}

pub(crate) async fn submit(
    State(state): State<ApiState>,
    submission: Result<Json<Submission>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(submission) = submission.map_err(|error| match error.status() {
        StatusCode::PAYLOAD_TOO_LARGE => ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "batch_request_too_large",
            "The batch request may contain up to 16 KiB.",
        ),
        StatusCode::UNSUPPORTED_MEDIA_TYPE => ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "invalid_batch_request",
            "Send the local batch manifest path as an application/json body.",
        ),
        _ => ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_batch_request",
            "Send the manifest path with optional collection, exact or copy intent, and limit.",
        ),
    })?;
    validate_local_path(&submission.manifest).map_err(|_| invalid_manifest())?;
    let collection = submission.collection.as_deref().unwrap_or("default");
    if collection.len() > 64 || !(1..=100).contains(&submission.limit.unwrap_or(20)) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_batch_options",
            "Use a collection name of at most 64 bytes and a limit from 1 to 100.",
        ));
    }
    let slot = state.reserve()?;
    search_jobs::submit(state, slot, JobKind::Batch, move |index, job| {
        run(index, job, submission)
    })
}

fn run(index: &mut Index, job: &Job, submission: Submission) -> Result<BatchResult, ApiError> {
    let bytes = manifest_bytes(&submission.manifest)?;
    let base = submission.manifest.parent().unwrap_or(Path::new(""));
    let mut reader = Cursor::new(bytes);
    let mut buffer = Vec::new();
    let mut rows = Vec::new();
    while !job.is_cancelled() {
        let Some(row) = read_row::<SearchItem<ImageSearchIntent>>(&mut reader, &mut buffer)
            .map_err(|_| invalid_manifest())?
        else {
            break;
        };
        let result = row
            .map_err(|_| "Use a valid image search manifest row.".to_owned())
            .and_then(|item| search_row(index, item, base, &submission));
        rows.push(Record::from_result(rows.len() as u64 + 1, result));
        if !job.complete_row() {
            break;
        }
    }
    let failed_rows = rows.iter().filter(|row| row.failed()).count();
    Ok(BatchResult { rows, failed_rows })
}

fn manifest_bytes(path: &Path) -> Result<Vec<u8>, ApiError> {
    let metadata = std::fs::metadata(path).map_err(|_| invalid_manifest())?;
    if !metadata.is_file() || metadata.len() > MAX_MANIFEST_BYTES {
        return Err(invalid_manifest());
    }
    let file = File::open(path).map_err(|_| invalid_manifest())?;
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid_manifest())?;
    if bytes.is_empty()
        || bytes.len() as u64 > MAX_MANIFEST_BYTES
        || bytes.split_inclusive(|byte| *byte == b'\n').count() > MAX_ROWS
    {
        return Err(invalid_manifest());
    }
    Ok(bytes)
}

fn search_row(
    index: &mut Index,
    item: SearchItem<ImageSearchIntent>,
    base: &Path,
    defaults: &Submission,
) -> Result<(SearchResult, bool), String> {
    let path = resolve_path(base, &item.image)
        .and_then(|path| validate_local_path(&path).map(|()| path))
        .map_err(|_| {
            "Use an absolute local image path or a path relative to the manifest.".to_owned()
        })?;
    let collection = item
        .collection
        .as_deref()
        .or(defaults.collection.as_deref())
        .unwrap_or("default");
    let limit = item.limit.or(defaults.limit).unwrap_or(20);
    let result = match item
        .intent
        .or(defaults.intent)
        .unwrap_or(ImageSearchIntent::Exact)
    {
        ImageSearchIntent::Exact => index.search_exact(&path, collection, limit),
        ImageSearchIntent::Copy => index.search_copy(&path, collection, limit),
    }
    .map_err(|error| ApiError::index(error).message().to_owned())?;
    let partial = result.status == SearchStatus::Partial;
    Ok((result.into(), partial))
}

fn invalid_manifest() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_batch_manifest",
        "Use an existing absolute local JSONL manifest with 1 to 64 rows and at most 1 MiB.",
    )
}
