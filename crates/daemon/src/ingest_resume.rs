use std::path::{Path as LocalPath, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use openlens_core::{Error, Index, IngestJob, IngestJobInput};
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, oneshot};

use crate::ApiState;
use crate::http_error::ApiError;
use crate::jobs::{job_not_found, validate_id};

pub(crate) const MAX_SUBMISSION_BODY: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Submission {
    manifest: PathBuf,
    collection: Option<String>,
    #[serde(default)]
    recursive: bool,
}

enum Start {
    Submit(Submission),
    Resume(i64),
}

#[derive(Serialize)]
struct Accepted {
    id: i64,
    status_url: String,
}

pub(crate) async fn submit(
    State(state): State<ApiState>,
    input: Result<Json<Submission>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(input) = input.map_err(|rejection| match rejection.status() {
        StatusCode::PAYLOAD_TOO_LARGE => ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "ingest_request_too_large",
            "The submission JSON may contain up to 64 KiB.",
        ),
        StatusCode::UNSUPPORTED_MEDIA_TYPE => ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "invalid_ingest_request",
            "Send the local manifest path as an application/json body.",
        ),
        _ => ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_ingest_request",
            "Send a JSON object with a local manifest path.",
        ),
    })?;
    validate_local_path(&input.manifest).map_err(|_| invalid_manifest())?;
    start(state, Start::Submit(input)).await
}

pub(crate) async fn resume(
    State(state): State<ApiState>,
    id: Result<Path<i64>, PathRejection>,
) -> Result<Response, ApiError> {
    start(state, Start::Resume(validate_id(id)?)).await
}

async fn start(state: ApiState, request: Start) -> Result<Response, ApiError> {
    let slot = Arc::clone(&state.ingest_slots)
        .try_acquire_owned()
        .map_err(|_| {
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "ingest_worker_busy",
                "Wait for the active ingest job to finish before starting another one.",
            )
        })?;
    let directory = Arc::clone(&state.index_directory);
    let (notify, ready) = oneshot::channel();
    drop(tokio::task::spawn_blocking(move || {
        run(&directory, request, slot, notify)
    }));
    let id = ready.await.map_err(|_| ApiError::index_unavailable())??;
    let status_url = format!("/v1/jobs/{id}");
    let location =
        HeaderValue::try_from(status_url.as_str()).map_err(|_| ApiError::index_unavailable())?;

    let mut response = (StatusCode::ACCEPTED, Json(Accepted { id, status_url })).into_response();
    response.headers_mut().insert(header::LOCATION, location);
    Ok(response)
}

fn run(
    directory: &LocalPath,
    request: Start,
    slot: OwnedSemaphorePermit,
    notify: oneshot::Sender<Result<i64, ApiError>>,
) {
    let mut index = match Index::open(directory) {
        Ok(index) => index,
        Err(_) => {
            drop(slot);
            let _ = notify.send(Err(ApiError::index_unavailable()));
            return;
        }
    };
    let (id, submitted) = match request {
        Start::Submit(input) => match index.create_ingest_job(
            &input.manifest,
            input.collection.as_deref().unwrap_or("default"),
            input.recursive,
        ) {
            Ok(summary) => (summary.id, true),
            Err(error) => {
                let result = match error {
                    Error::InvalidInput(_) | Error::Io { .. } => invalid_manifest(),
                    _ => ApiError::index_unavailable(),
                };
                drop(slot);
                let _ = notify.send(Err(result));
                return;
            }
        },
        Start::Resume(id) => (id, false),
    };
    let (worker, saved) = match begin(&mut index, id) {
        Ok(lease) => lease,
        Err(error) => {
            // A rejected startup must release the worker before returning to the client.
            drop(slot);
            if submitted {
                // The durable job is available even if another process claimed it first.
                let _ = notify.send(Ok(id));
            } else {
                let _ = notify.send(Err(error));
            }
            return;
        }
    };
    let _ = notify.send(Ok(id));
    if worker
        .process_saved_with_path_check::<Error>(
            saved,
            validate_local_path,
            || Ok(false),
            |_| Ok(()),
        )
        .is_err()
    {
        eprintln!("Ingest job {id} was interrupted");
    }
}

fn validate_local_path(path: &LocalPath) -> openlens_core::Result<()> {
    #[cfg(windows)]
    let local = matches!(
        path.components().next(),
        Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))
    );
    #[cfg(not(windows))]
    let local = !path.as_os_str().to_string_lossy().starts_with("//");

    if path.is_absolute() && local {
        Ok(())
    } else {
        Err(Error::InvalidInput(
            "daemon ingest requires an absolute local filesystem path".into(),
        ))
    }
}

fn invalid_manifest() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_ingest_manifest",
        "Use an existing absolute local manifest path, a known collection, and a manifest up to 16 MiB.",
    )
}

fn begin(index: &mut Index, id: i64) -> Result<(IngestJob<'_>, IngestJobInput), ApiError> {
    let summary = index
        .find_ingest_job(id)
        .map_err(|_| ApiError::index_unavailable())?
        .ok_or_else(job_not_found)?;
    if matches!(summary.state.as_str(), "running" | "finished") {
        return Err(job_conflict());
    }
    index
        .begin_ingest_job(id, true)
        .map_err(|error| match error {
            Error::InvalidInput(_) => job_conflict(),
            _ => ApiError::index_unavailable(),
        })
}

fn job_conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "job_not_resumable",
        "The ingest job is running or already finished.",
    )
}
