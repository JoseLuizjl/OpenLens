use axum::Json;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use openlens_core::Error;
use serde::{Deserialize, Serialize};

use crate::ApiState;
use crate::http_error::ApiError;
use crate::jobs::{job_not_found, validate_id};

const MAX_LIMIT: u32 = 100;

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Options {
    after: u32,
    limit: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            after: 0,
            limit: 20,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Page {
    job_id: i64,
    rows: Vec<Row>,
    next_after: Option<u32>,
}

#[derive(Deserialize, Serialize)]
struct Row {
    line: u32,
    status: RowStatus,
    #[serde(
        rename(deserialize = "result"),
        skip_serializing_if = "Option::is_none"
    )]
    counts: Option<Counts>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum RowStatus {
    Ok,
    Partial,
    Error,
}

#[derive(Deserialize, Serialize)]
struct Counts {
    indexed: u64,
    unchanged: u64,
    skipped: u64,
    failed: u64,
}

pub(crate) async fn list(
    State(state): State<ApiState>,
    id: Result<Path<i64>, PathRejection>,
    options: Result<Query<Options>, QueryRejection>,
) -> Result<Json<Page>, ApiError> {
    let id = validate_id(id)?;
    let Query(options) = options.map_err(|_| invalid_options())?;
    if !(1..=MAX_LIMIT).contains(&options.limit) {
        return Err(invalid_options());
    }
    state
        .index(state.reserve()?, move |index| {
            let stored = index
                .ingest_job_rows(id, options.after, options.limit + 1)
                .map_err(|error| match error {
                    Error::InvalidInput(_) => job_not_found(),
                    _ => ApiError::index_unavailable(),
                })?;
            let count = options.limit as usize;
            let mut rows: Vec<Row> = stored
                .into_iter()
                .map(serde_json::from_value)
                .collect::<Result<_, _>>()
                .map_err(|_| ApiError::index_unavailable())?;
            let next_after = rows
                .get(count - 1)
                .filter(|_| rows.len() > count)
                .map(|row| row.line);
            rows.truncate(count);
            Ok(Json(Page {
                job_id: id,
                rows,
                next_after,
            }))
        })
        .await
}

fn invalid_options() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_job_results_query",
        "Use a row limit from 1 to 100 and a non-negative after cursor.",
    )
}
