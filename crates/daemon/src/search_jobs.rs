use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::stream::unfold;
use openlens_core::Index;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};

use crate::ApiState;
use crate::http_error::{ApiError, ErrorDetail};

const MAX_JOBS: usize = 16;
const MAX_STREAMS: usize = 8;
const RESULT_RETENTION: Duration = Duration::from_secs(300);

pub(crate) struct SearchJobs {
    registry: Mutex<Registry>,
    streams: Arc<Semaphore>,
}

#[derive(Default)]
struct Registry {
    last_id: u64,
    entries: BTreeMap<u64, Arc<Job>>,
}

impl Default for SearchJobs {
    fn default() -> Self {
        Self {
            registry: Mutex::default(),
            streams: Arc::new(Semaphore::new(MAX_STREAMS)),
        }
    }
}

pub(crate) enum JobKind {
    Image,
    Batch,
}

pub(crate) struct Job {
    progress: watch::Sender<Progress>,
    removed: Notify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Queued,
    Running,
    Finished,
    Failed,
    Cancelled,
}

impl Phase {
    fn is_terminal(self) -> bool {
        matches!(self, Self::Finished | Self::Failed | Self::Cancelled)
    }
}

#[derive(Clone, Copy, Serialize)]
struct JobEvent {
    id: u64,
    state: Phase,
    #[serde(skip_serializing_if = "Option::is_none")]
    rows_done: Option<u32>,
}

struct Progress {
    events: Vec<JobEvent>,
    result: Option<Value>,
    error: Option<ErrorDetail>,
}

impl Progress {
    fn new(kind: JobKind) -> Self {
        Self {
            events: vec![JobEvent {
                id: 1,
                state: Phase::Queued,
                rows_done: match kind {
                    JobKind::Image => None,
                    JobKind::Batch => Some(0),
                },
            }],
            result: None,
            error: None,
        }
    }

    fn latest(&self) -> JobEvent {
        *self
            .events
            .last()
            .expect("jobs always have an initial event")
    }

    fn phase(&self) -> Phase {
        self.latest().state
    }

    fn record(&mut self, state: Phase, rows_done: Option<u32>) {
        self.events.push(JobEvent {
            id: self.events.len() as u64 + 1,
            state,
            rows_done,
        });
    }
}

impl Job {
    fn start(&self) -> bool {
        self.progress.send_if_modified(|progress| {
            if progress.phase() != Phase::Queued {
                return false;
            }
            progress.record(Phase::Running, progress.latest().rows_done);
            true
        })
    }

    fn finish(&self, result: Result<Value, ApiError>) {
        self.progress.send_if_modified(|progress| {
            if progress.phase().is_terminal() {
                return false;
            }
            match result {
                Ok(result) => {
                    progress.result = Some(result);
                    progress.record(Phase::Finished, progress.latest().rows_done);
                }
                Err(error) => {
                    progress.error = Some(error.detail());
                    progress.record(Phase::Failed, progress.latest().rows_done);
                }
            }
            true
        });
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.progress.borrow().phase() == Phase::Cancelled
    }

    pub(crate) fn complete_row(&self) -> bool {
        self.progress.send_if_modified(|progress| {
            let latest = progress.latest();
            let (Phase::Running, Some(rows_done)) = (latest.state, latest.rows_done) else {
                return false;
            };
            progress.record(Phase::Running, Some(rows_done + 1));
            true
        })
    }

    fn cancel(&self) -> bool {
        self.progress.send_if_modified(|progress| {
            if progress.phase().is_terminal() {
                return false;
            }
            progress.record(Phase::Cancelled, progress.latest().rows_done);
            true
        })
    }
}

impl SearchJobs {
    fn insert(&self, kind: JobKind) -> Result<(u64, Arc<Job>), ApiError> {
        let mut registry = self
            .registry
            .lock()
            .map_err(|_| ApiError::index_unavailable())?;
        if registry.entries.len() >= MAX_JOBS {
            let reclaim = registry
                .entries
                .iter()
                .find_map(|(id, job)| job.progress.borrow().phase().is_terminal().then_some(*id));
            let job = registry
                .entries
                .remove(&reclaim.ok_or_else(ApiError::busy)?)
                .expect("the reclaimed entry was selected under the same lock");
            job.removed.notify_one();
        }

        let id = registry
            .last_id
            .checked_add(1)
            .ok_or_else(ApiError::index_unavailable)?;
        let job = Arc::new(Job {
            progress: watch::Sender::new(Progress::new(kind)),
            removed: Notify::new(),
        });
        registry.last_id = id;
        registry.entries.insert(id, Arc::clone(&job));
        Ok((id, job))
    }

    fn get(&self, id: u64) -> Result<Arc<Job>, ApiError> {
        self.registry
            .lock()
            .map_err(|_| ApiError::index_unavailable())?
            .entries
            .get(&id)
            .cloned()
            .ok_or_else(not_found)
    }

    fn cancel_or_delete(&self, id: u64) -> Result<(), ApiError> {
        let mut registry = self
            .registry
            .lock()
            .map_err(|_| ApiError::index_unavailable())?;
        let job = registry.entries.get(&id).ok_or_else(not_found)?;
        if !job.cancel() {
            job.removed.notify_one();
            registry.entries.remove(&id);
        }
        Ok(())
    }

    fn expire(&self, id: u64) {
        if let Ok(mut registry) = self.registry.lock() {
            registry.entries.remove(&id);
        }
    }
}

#[derive(Serialize)]
struct Accepted {
    id: u64,
    status_url: String,
}

pub(crate) fn submit<R: Serialize>(
    state: ApiState,
    slot: OwnedSemaphorePermit,
    kind: JobKind,
    search: impl FnOnce(&mut Index, &Job) -> Result<R, ApiError> + Send + 'static,
) -> Result<Response, ApiError> {
    let (id, job) = state.search_jobs.insert(kind)?;
    let jobs = Arc::clone(&state.search_jobs);
    let worker = Arc::clone(&job);
    tokio::spawn(async move {
        let result = state
            .index(slot, move |index| {
                if !worker.start() {
                    return Ok(None);
                }
                let payload = search(index, &worker)?;
                let encoded =
                    serde_json::to_value(payload).map_err(|_| ApiError::index_unavailable())?;
                Ok(Some(encoded))
            })
            .await;
        match result {
            Ok(Some(payload)) => job.finish(Ok(payload)),
            Err(error) => job.finish(Err(error)),
            Ok(None) => {}
        }
        if tokio::time::timeout(RESULT_RETENTION, job.removed.notified())
            .await
            .is_err()
        {
            jobs.expire(id);
        }
    });

    let status_url = format!("/v1/search/{id}");
    let location =
        HeaderValue::try_from(status_url.as_str()).map_err(|_| ApiError::index_unavailable())?;
    let mut response = (StatusCode::ACCEPTED, Json(Accepted { id, status_url })).into_response();
    response.headers_mut().insert(header::LOCATION, location);
    Ok(response)
}

#[derive(Serialize)]
pub(crate) struct JobStatus {
    id: u64,
    state: Phase,
    #[serde(skip_serializing_if = "Option::is_none")]
    rows_done: Option<u32>,
    result: Option<Value>,
    error: Option<ErrorDetail>,
}

pub(crate) async fn status(
    State(state): State<ApiState>,
    id: Result<Path<u64>, PathRejection>,
) -> Result<Json<JobStatus>, ApiError> {
    let id = query_id(id)?;
    let job = state.search_jobs.get(id)?;
    let progress = job.progress.borrow();
    Ok(Json(JobStatus {
        id,
        state: progress.phase(),
        rows_done: progress.latest().rows_done,
        result: progress.result.clone(),
        error: progress.error,
    }))
}

pub(crate) async fn delete(
    State(state): State<ApiState>,
    id: Result<Path<u64>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    state.search_jobs.cancel_or_delete(query_id(id)?)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn events(
    State(state): State<ApiState>,
    id: Result<Path<u64>, PathRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let job = state.search_jobs.get(query_id(id)?)?;
    let last = last_event(&headers)?;
    let slot = Arc::clone(&state.search_jobs.streams)
        .try_acquire_owned()
        .map_err(|_| ApiError::busy())?;
    let updates = job.progress.subscribe();
    let events = unfold(
        (updates, last, slot),
        |(mut updates, last, slot)| async move {
            loop {
                let (event, terminal) = {
                    let progress = updates.borrow_and_update();
                    (
                        progress
                            .events
                            .iter()
                            .find(|event| event.id > last)
                            .copied(),
                        progress.phase().is_terminal(),
                    )
                };
                if let Some(event) = event {
                    let frame = Event::default()
                        .id(event.id.to_string())
                        .event("state")
                        .json_data(event);
                    return Some((frame, (updates, event.id, slot)));
                }
                if terminal || updates.changed().await.is_err() {
                    return None;
                }
            }
        },
    );
    Ok(Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response())
}

fn query_id(id: Result<Path<u64>, PathRejection>) -> Result<u64, ApiError> {
    match id {
        Ok(Path(id)) if id > 0 => Ok(id),
        _ => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_search_job_id",
            "Use a positive numeric search job ID.",
        )),
    }
}

fn last_event(headers: &HeaderMap) -> Result<u64, ApiError> {
    let values = headers.get_all("last-event-id");
    let mut values = values.iter();
    let id = values
        .next()
        .map_or(Some(0), |value| value.to_str().ok()?.parse().ok());
    match id {
        Some(id) if values.next().is_none() => Ok(id),
        _ => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_search_event_id",
            "Use a single numeric Last-Event-ID from the search event stream.",
        )),
    }
}

fn not_found() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "search_job_not_found",
        "The search job does not exist or has expired.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_cancellation_preserves_completed_rows_and_rejects_further_progress() {
        let job = Job {
            progress: watch::Sender::new(Progress::new(JobKind::Batch)),
            removed: Notify::new(),
        };
        assert!(job.start());
        assert!(job.complete_row());
        assert!(job.cancel());
        assert!(job.is_cancelled());
        assert!(!job.complete_row());
        job.finish(Ok(serde_json::json!({"rows": []})));
        let progress = job.progress.borrow();
        assert_eq!(progress.phase(), Phase::Cancelled);
        assert_eq!(progress.latest().rows_done, Some(1));
        assert!(progress.result.is_none());
    }

    #[test]
    fn cancellation_prevents_start_or_publishing_a_late_result() {
        for running in [false, true] {
            let job = Job {
                progress: watch::Sender::new(Progress::new(JobKind::Image)),
                removed: Notify::new(),
            };
            if running {
                assert!(job.start());
            }
            assert!(job.cancel());
            assert!(!job.start());
            job.finish(Ok(serde_json::json!({"status":"match"})));

            let progress = job.progress.borrow();
            assert_eq!(progress.phase(), Phase::Cancelled);
            assert!(progress.result.is_none());
            assert!(progress.error.is_none());
            assert_eq!(progress.events.len(), if running { 3 } else { 2 });
        }
    }
}
