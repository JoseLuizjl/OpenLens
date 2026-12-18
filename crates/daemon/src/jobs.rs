use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use axum::Json;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::stream::unfold;
use openlens_core::{Error, Index, IngestJobSummary};
use serde::Deserialize;
use tokio::time::{Instant, sleep, timeout_at};

use crate::ApiState;
use crate::http_error::ApiError;

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const STREAM_LIFETIME: Duration = Duration::from_secs(30);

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
    read_job(&state, validate_id(id)?).await.map(Json)
}

pub(crate) async fn events(
    State(state): State<ApiState>,
    id: Result<Path<i64>, PathRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let id = validate_id(id)?;
    let last = last_event(&headers)?;
    let slot = state.reserve_event_stream()?;
    let first = read_job(&state, id).await?;
    let deadline = Instant::now() + STREAM_LIFETIME;
    let events = unfold(Some((Some(first), last, slot)), move |previous| {
        let state = state.clone();
        async move {
            let (mut first, last, slot) = previous?;
            loop {
                let snapshot = match first.take() {
                    Some(first) => first,
                    None => match timeout_at(deadline, async {
                        sleep(POLL_INTERVAL).await;
                        read_job(&state, id).await
                    })
                    .await
                    {
                        Ok(Ok(job)) => job,
                        Ok(Err(error)) => {
                            let event = Event::default().event("error").json_data(error.detail());
                            return Some((event, None));
                        }
                        Err(_) => return None,
                    },
                };
                let cursor = event_id(&snapshot);
                let terminal = matches!(
                    snapshot.state.as_str(),
                    "finished" | "cancelled" | "interrupted"
                );
                if last == Some(cursor) {
                    if terminal {
                        return None;
                    }
                    continue;
                }

                let event = Event::default()
                    .event("state")
                    .id(format!("{cursor:016x}"))
                    .json_data(snapshot);
                return Some((event, (!terminal).then_some((None, Some(cursor), slot))));
            }
        }
    });
    Ok(Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response())
}

async fn read_job(state: &ApiState, id: i64) -> Result<IngestJobSummary, ApiError> {
    state
        .index(state.reserve()?, move |index| {
            index
                .find_ingest_job(id)
                .map_err(|_| ApiError::index_unavailable())?
                .ok_or_else(job_not_found)
        })
        .await
}

fn event_id(job: &IngestJobSummary) -> u64 {
    let mut hasher = DefaultHasher::new();
    (
        job.id,
        &job.state,
        job.rows_done,
        job.failed_rows,
        job.cancel_requested,
        &job.updated_at,
    )
        .hash(&mut hasher);
    hasher.finish()
}

fn last_event(headers: &HeaderMap) -> Result<Option<u64>, ApiError> {
    let values = headers.get_all("last-event-id");
    let mut values = values.iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if let Ok(text) = value.to_str()
        && text.len() == 16
        && text.bytes().all(|byte| byte.is_ascii_hexdigit())
        && let Ok(cursor) = u64::from_str_radix(text, 16)
        && values.next().is_none()
    {
        return Ok(Some(cursor));
    }
    Err(ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_ingest_event_id",
        "Use a single Last-Event-ID from the ingest event stream.",
    ))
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
