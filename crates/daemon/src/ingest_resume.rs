use std::path::Path as LocalPath;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use openlens_core::{Error, Index, IngestJob, IngestJobInput};
use serde::Serialize;
use tokio::sync::{OwnedSemaphorePermit, oneshot};

use crate::ApiState;
use crate::http_error::ApiError;
use crate::jobs::{job_not_found, validate_id};

#[derive(Serialize)]
struct Accepted {
    id: i64,
    status_url: String,
}

pub(crate) async fn resume(
    State(state): State<ApiState>,
    id: Result<Path<i64>, PathRejection>,
) -> Result<Response, ApiError> {
    let id = validate_id(id)?;
    let slot = Arc::clone(&state.ingest_slots)
        .try_acquire_owned()
        .map_err(|_| {
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "ingest_worker_busy",
                "Wait for the active ingest job to finish before resuming another one.",
            )
        })?;
    let status_url = format!("/v1/jobs/{id}");
    let location =
        HeaderValue::try_from(status_url.as_str()).map_err(|_| ApiError::index_unavailable())?;
    let directory = Arc::clone(&state.index_directory);
    let (notify, ready) = oneshot::channel();
    drop(tokio::task::spawn_blocking(move || {
        run(&directory, id, slot, notify)
    }));
    ready.await.map_err(|_| ApiError::index_unavailable())??;

    let mut response = (StatusCode::ACCEPTED, Json(Accepted { id, status_url })).into_response();
    response.headers_mut().insert(header::LOCATION, location);
    Ok(response)
}

fn run(
    directory: &LocalPath,
    id: i64,
    _slot: OwnedSemaphorePermit,
    notify: oneshot::Sender<Result<(), ApiError>>,
) {
    let mut index = match Index::open(directory) {
        Ok(index) => index,
        Err(_) => {
            let _ = notify.send(Err(ApiError::index_unavailable()));
            return;
        }
    };
    let (worker, saved) = match begin(&mut index, id) {
        Ok(lease) => lease,
        Err(error) => {
            let _ = notify.send(Err(error));
            return;
        }
    };
    let _ = notify.send(Ok(()));
    if worker
        .process_saved::<Error>(saved, || Ok(false), |_| Ok(()))
        .is_err()
    {
        eprintln!("Ingest job {id} was interrupted");
    }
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
