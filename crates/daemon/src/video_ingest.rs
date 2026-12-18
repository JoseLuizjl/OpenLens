use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::{State, rejection::JsonRejection};
use axum::http::StatusCode;
use openlens_core::video::{VideoIngest, VideoLabels};
use openlens_core::{Error, Index};
use serde::Deserialize;

use crate::ApiState;
use crate::http_error::ApiError;
use crate::local_path::validate_local_path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct VideoSubmission {
    path: PathBuf,
    collection: Option<String>,
    title: Option<String>,
    season: Option<u32>,
    episode: Option<u32>,
    edition: Option<String>,
    frame_interval_seconds: Option<u32>,
}

pub(crate) async fn submit(
    State(state): State<ApiState>,
    input: Result<Json<VideoSubmission>, JsonRejection>,
) -> Result<Json<VideoIngest>, ApiError> {
    let Json(input) = input.map_err(|error| {
        ApiError::new(
            error.status(),
            "invalid_video_request",
            "Send JSON containing the absolute path to a local video.",
        )
    })?;
    validate_local_path(&input.path).map_err(|_| invalid_path())?;
    let tools = state.video_tools.as_ref().map(Arc::clone).ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "ffmpeg_unavailable",
            "Start OpenLens with FFmpeg and FFprobe available to import videos.",
        )
    })?;
    state
        .index_with(state.reserve_ingest()?, Index::open, move |index| {
            let metadata = fs::symlink_metadata(&input.path).map_err(|_| invalid_path())?;
            if !metadata.is_file() {
                return Err(invalid_path());
            }
            let path = fs::canonicalize(&input.path).map_err(|_| invalid_path())?;
            validate_local_path(&path).map_err(|_| invalid_path())?;
            index
                .ingest_video_with_labels(
                    &path,
                    input.collection.as_deref().unwrap_or("default"),
                    input.title.as_deref(),
                    input.frame_interval_seconds.unwrap_or(1),
                    &tools,
                    &VideoLabels {
                        season: input.season,
                        episode: input.episode,
                        edition: input.edition,
                    },
                )
                .map(Json)
                .map_err(|error| match error {
                    Error::InvalidIndex(_) | Error::Database(_) => ApiError::index_unavailable(),
                    _ => ApiError::new(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "video_ingest_failed",
                        "Check the video format, collection, and frame sampling options.",
                    ),
                })
        })
        .await
}

fn invalid_path() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_video_path",
        "Specify an absolute local path to a regular MP4, MKV, or WebM file.",
    )
}
