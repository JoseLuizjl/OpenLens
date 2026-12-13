use axum::Json;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use openlens_core::{Error, Index, IngestJobSummary};
use serde::Deserialize;

use crate::ApiState;
use crate::http_error::ApiError;

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ListOptions {
    limit: u32,
}

impl Default for ListOptions {
    fn default() -> Self {
        Self { limit: 50 }
    }
}

pub(crate) async fn list(
    State(state): State<ApiState>,
    options: Result<Query<ListOptions>, QueryRejection>,
) -> Result<Json<Vec<IngestJobSummary>>, ApiError> {
    let invalid_limit = || {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_job_limit",
            "Use a job list limit from 1 to 1000.",
        )
    };
    let Query(options) = options.map_err(|_| invalid_limit())?;
    state
        .index(state.reserve()?, move |index| {
            index
                .ingest_jobs(options.limit)
                .map(Json)
                .map_err(|error| match error {
                    Error::InvalidInput(_) => invalid_limit(),
                    _ => ApiError::index_unavailable(),
                })
        })
        .await
}

pub(crate) async fn status(
    State(state): State<ApiState>,
    id: Result<Path<i64>, PathRejection>,
) -> Result<Json<IngestJobSummary>, ApiError> {
    let id = validate_id(id)?;
    state
        .index(state.reserve()?, move |index| {
            index
                .find_ingest_job(id)
                .map_err(|_| ApiError::index_unavailable())?
                .map(Json)
                .ok_or_else(job_not_found)
        })
        .await
}

pub(crate) async fn cancel(
    State(state): State<ApiState>,
    id: Result<Path<i64>, PathRejection>,
) -> Result<Json<IngestJobSummary>, ApiError> {
    let id = validate_id(id)?;
    state
        .index_with(state.reserve()?, Index::open, move |index| {
            index
                .cancel_ingest_job(id)
                .map(Json)
                .map_err(|error| match error {
                    Error::InvalidInput(_) => job_not_found(),
                    _ => ApiError::index_unavailable(),
                })
        })
        .await
}

pub(crate) fn validate_id(id: Result<Path<i64>, PathRejection>) -> Result<i64, ApiError> {
    match id {
        Ok(Path(id)) if id > 0 => Ok(id),
        _ => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_job_id",
            "Use a positive numeric ingest job ID.",
        )),
    }
}

pub(crate) fn job_not_found() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "job_not_found",
        "The ingest job does not exist.",
    )
}
