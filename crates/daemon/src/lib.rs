mod asset_occurrences;
mod http_error;
mod ingest_results;
mod ingest_resume;
mod jobs;
mod local_path;
mod models;
mod movie_search;
mod preview;
mod search;
mod search_batch;
mod search_jobs;
mod static_site;
mod video_ingest;

use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Path as RoutePath, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use openlens_core::video::VideoTools;
use openlens_core::{CollectionStats, Index, IndexStats};
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use http_error::ApiError;

const MAX_UPLOAD_BYTES: usize = 32 * 1024 * 1024;
const MAX_MULTIPART_BODY: usize = MAX_UPLOAD_BYTES + 64 * 1024;
const ACTIVE_REQUESTS: usize = 2;
const MAX_COLLECTION_BODY: usize = 1024;

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("the server requires a loopback listener")]
    NonLoopback,
    #[error(transparent)]
    Index(#[from] openlens_core::Error),
    #[error("cannot load web bundle at {path}: {source}")]
    Web {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("local HTTP server: {0}")]
    Io(#[from] io::Error),
}

pub fn run(
    index_directory: PathBuf,
    address: SocketAddr,
    web_directory: Option<PathBuf>,
    ready: impl FnOnce(SocketAddr),
) -> Result<(), ServerError> {
    run_with_ffmpeg(index_directory, address, web_directory, None, ready)
}

pub fn run_with_ffmpeg(
    index_directory: PathBuf,
    address: SocketAddr,
    web_directory: Option<PathBuf>,
    ffmpeg_directory: Option<&Path>,
    ready: impl FnOnce(SocketAddr),
) -> Result<(), ServerError> {
    if !address.ip().is_loopback() {
        return Err(ServerError::NonLoopback);
    }
    Index::open_read_only(&index_directory)?;
    let video_tools = match ffmpeg_directory {
        Some(directory) => Some(Arc::new(VideoTools::locate(Some(directory))?)),
        None => VideoTools::locate(None).ok().map(Arc::new),
    };
    let site = web_directory
        .map(|path| {
            static_site::Site::read(&path)
                .map(Arc::new)
                .map_err(|source| ServerError::Web { path, source })
        })
        .transpose()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(ACTIVE_REQUESTS)
        .build()?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(address).await?;
        let address = listener.local_addr()?;
        let state = ApiState::new(index_directory, address, site, video_tools);
        let app = Router::new()
            .route("/", get(static_site::index))
            .route("/assets/{name}", get(static_site::asset))
            .route("/v1/health", get(health))
            .route("/v1/capabilities", get(capabilities))
            .route(
                "/v1/collections",
                get(collections)
                    .post(create_collection)
                    .layer(DefaultBodyLimit::max(MAX_COLLECTION_BODY)),
            )
            .route("/v1/collections/{name}/stats", get(collection_stats))
            .route("/v1/models", get(models::list))
            .route("/v1/index/stats", get(index_stats))
            .route("/v1/index/verify", post(verify_index))
            .route(
                "/v1/ingest",
                post(ingest_resume::submit)
                    .layer(DefaultBodyLimit::max(ingest_resume::MAX_SUBMISSION_BODY)),
            )
            .route("/v1/jobs", get(jobs::list))
            .route(
                "/v1/ingest/video",
                post(video_ingest::submit)
                    .layer(DefaultBodyLimit::max(ingest_resume::MAX_SUBMISSION_BODY)),
            )
            .route("/v1/jobs/{id}", get(jobs::status))
            .route("/v1/jobs/{id}/events", get(jobs::events))
            .route("/v1/jobs/{id}/results", get(ingest_results::list))
            .route("/v1/jobs/{id}/cancel", post(jobs::cancel))
            .route("/v1/assets/{id}/occurrences", get(asset_occurrences::list))
            .route("/v1/assets/{id}/preview", get(preview::preview))
            .route("/v1/search", post(search::search))
            .route(
                "/v1/search/batch",
                post(search_batch::submit)
                    .layer(DefaultBodyLimit::max(search_batch::MAX_REQUEST_BODY)),
            )
            .route(
                "/v1/search/{id}",
                get(search_jobs::status).delete(search_jobs::delete),
            )
            .route("/v1/search/{id}/events", get(search_jobs::events))
            .route("/v1/jobs/{id}/resume", post(ingest_resume::resume))
            .route("/v1/openapi.yaml", get(openapi))
            .fallback(not_found)
            .method_not_allowed_fallback(method_not_allowed)
            .layer(DefaultBodyLimit::max(MAX_MULTIPART_BODY))
            .layer(middleware::from_fn_with_state(
                state.clone(),
                enforce_origin,
            ))
            .with_state(state);
        ready(address);
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                if let Err(error) = tokio::signal::ctrl_c().await {
                    eprintln!("Failed to register the server shutdown signal: {error}");
                }
            })
            .await?;
        Ok(())
    })
}

#[derive(Clone)]
struct ApiState {
    index_directory: Arc<PathBuf>,
    authority: Arc<str>,
    default_authority: Option<Arc<str>>,
    origin: Arc<str>,
    slots: Arc<Semaphore>,
    ingest_slots: Arc<Semaphore>,
    event_streams: Arc<Semaphore>,
    search_jobs: Arc<search_jobs::SearchJobs>,
    site: Option<Arc<static_site::Site>>,
    video_tools: Option<Arc<VideoTools>>,
}

impl ApiState {
    fn new(
        index_directory: PathBuf,
        address: SocketAddr,
        site: Option<Arc<static_site::Site>>,
        video_tools: Option<Arc<VideoTools>>,
    ) -> Self {
        let authority = address.to_string();
        let default_authority: Option<Arc<str>> = (address.port() == 80)
            .then(|| authority.strip_suffix(":80").unwrap().to_owned().into());
        Self {
            index_directory: Arc::new(index_directory),
            origin: format!(
                "http://{}",
                default_authority.as_deref().unwrap_or(&authority)
            )
            .into(),
            authority: authority.into(),
            default_authority,
            slots: Arc::new(Semaphore::new(ACTIVE_REQUESTS)),
            ingest_slots: Arc::new(Semaphore::new(1)),
            event_streams: Arc::new(Semaphore::new(8)),
            search_jobs: Arc::default(),
            site,
            video_tools,
        }
    }

    fn reserve(&self) -> Result<OwnedSemaphorePermit, ApiError> {
        self.slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::busy())
    }

    fn reserve_event_stream(&self) -> Result<OwnedSemaphorePermit, ApiError> {
        Arc::clone(&self.event_streams)
            .try_acquire_owned()
            .map_err(|_| ApiError::busy())
    }

    fn reserve_ingest(&self) -> Result<OwnedSemaphorePermit, ApiError> {
        Arc::clone(&self.ingest_slots)
            .try_acquire_owned()
            .map_err(|_| {
                ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "ingest_worker_busy",
                    "Wait for the active ingest operation to finish before starting another one.",
                )
            })
    }

    async fn index<T: Send + 'static>(
        &self,
        slot: OwnedSemaphorePermit,
        action: impl FnOnce(&mut Index) -> Result<T, ApiError> + Send + 'static,
    ) -> Result<T, ApiError> {
        self.index_with(slot, Index::open_read_only, action).await
    }

    async fn index_with<T: Send + 'static>(
        &self,
        slot: OwnedSemaphorePermit,
        open: fn(&Path) -> openlens_core::Result<Index>,
        action: impl FnOnce(&mut Index) -> Result<T, ApiError> + Send + 'static,
    ) -> Result<T, ApiError> {
        let directory = Arc::clone(&self.index_directory);
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            let mut index = open(&directory).map_err(ApiError::index)?;
            action(&mut index)
        })
        .await
        .map_err(|_| ApiError::index_unavailable())?
    }
}

async fn enforce_origin(State(state): State<ApiState>, request: Request, next: Next) -> Response {
    let mut response = if has_local_origin(request.headers(), &state) {
        next.run(request).await
    } else {
        ApiError::forbidden_origin().into_response()
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

fn has_local_origin(headers: &HeaderMap, state: &ApiState) -> bool {
    let hosts = headers.get_all(header::HOST);
    let mut hosts = hosts.iter();
    let Some(host) = hosts.next() else {
        return false;
    };
    if hosts.next().is_some()
        || (host != state.authority.as_ref()
            && state
                .default_authority
                .as_deref()
                .is_none_or(|authority| host != authority))
    {
        return false;
    }
    let origins = headers.get_all(header::ORIGIN);
    let mut origins = origins.iter();
    if origins
        .next()
        .is_some_and(|origin| origin != state.origin.as_ref())
        || origins.next().is_some()
    {
        return false;
    }
    let sites = headers.get_all("sec-fetch-site");
    let mut sites = sites.iter();
    !sites
        .next()
        .is_some_and(|site| site != "same-origin" && site != "none")
        && sites.next().is_none()
}

#[derive(Serialize)]
struct Health {
    ready: bool,
}

async fn health(State(state): State<ApiState>) -> Result<Json<Health>, ApiError> {
    state
        .index(state.reserve()?, |_| Ok(Json(Health { ready: true })))
        .await
}

#[derive(Serialize)]
struct Capabilities {
    schema_version: &'static str,
    intents: &'static [&'static str],
    max_upload_bytes: usize,
    max_query_images: usize,
    network_acquisition: bool,
    video_ingest: bool,
}

async fn capabilities(State(state): State<ApiState>) -> Json<Capabilities> {
    Json(Capabilities {
        schema_version: "1.0",
        intents: search::INTENTS,
        max_upload_bytes: MAX_UPLOAD_BYTES,
        max_query_images: openlens_core::MAX_QUERY_IMAGES,
        network_acquisition: false,
        video_ingest: state.video_tools.is_some(),
    })
}

async fn collections(State(state): State<ApiState>) -> Result<Json<Vec<String>>, ApiError> {
    state
        .index(state.reserve()?, |index| {
            index.collections().map(Json).map_err(ApiError::index)
        })
        .await
}

async fn collection_stats(
    State(state): State<ApiState>,
    RoutePath(name): RoutePath<String>,
) -> Result<Json<CollectionStats>, ApiError> {
    state
        .index(state.reserve()?, move |index| {
            index
                .collection_stats(&name)
                .map_err(ApiError::index)?
                .map(Json)
                .ok_or_else(|| {
                    ApiError::new(
                        StatusCode::NOT_FOUND,
                        "collection_not_found",
                        "This collection does not exist.",
                    )
                })
        })
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CollectionInput {
    name: String,
}

#[derive(Serialize)]
struct CollectionCreation {
    name: String,
    created: bool,
}

async fn create_collection(
    State(state): State<ApiState>,
    input: Result<Json<CollectionInput>, JsonRejection>,
) -> Result<(StatusCode, Json<CollectionCreation>), ApiError> {
    let Json(CollectionInput { name }) = input.map_err(|error| match error.status() {
        StatusCode::PAYLOAD_TOO_LARGE => ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "collection_request_too_large",
            "The collection request may contain up to 1024 bytes.",
        ),
        StatusCode::UNSUPPORTED_MEDIA_TYPE => ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "invalid_collection_request",
            "Send the collection name as an application/json body.",
        ),
        _ => ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_collection_request",
            "Send a JSON object containing a collection name.",
        ),
    })?;
    state
        .index_with(state.reserve()?, Index::open, move |index| {
            let created = index
                .create_collection(&name)
                .map_err(|error| match error {
                    openlens_core::Error::InvalidInput(_) => ApiError::new(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "invalid_collection_name",
                        "Use 1–64 ASCII letters, digits, hyphens, or underscores.",
                    ),
                    error => ApiError::index(error),
                })?;
            let status = if created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            Ok((status, Json(CollectionCreation { name, created })))
        })
        .await
}

async fn index_stats(State(state): State<ApiState>) -> Result<Json<IndexStats>, ApiError> {
    state
        .index(state.reserve()?, |index| {
            index.stats().map(Json).map_err(ApiError::index)
        })
        .await
}

#[derive(Serialize)]
struct IndexIntegrity {
    integrity: &'static str,
}

async fn verify_index(State(state): State<ApiState>) -> Result<Json<IndexIntegrity>, ApiError> {
    state
        .index(state.reserve()?, |index| {
            index.verify().map_err(|error| match error {
                openlens_core::Error::InvalidIndex(_) => ApiError::new(
                    StatusCode::CONFLICT,
                    "index_integrity_failed",
                    "The index failed verification. Run openlens index verify for local diagnostics.",
                ),
                error => ApiError::index(error),
            })?;
            Ok(Json(IndexIntegrity { integrity: "ok" }))
        })
        .await
}

async fn openapi() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/yaml")],
        include_str!("../openapi.yaml"),
    )
}

async fn not_found() -> ApiError {
    ApiError::not_found()
}

async fn method_not_allowed() -> ApiError {
    ApiError::method_not_allowed()
}
