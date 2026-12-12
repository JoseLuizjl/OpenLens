use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use openlens_core::{AssetPreview, Error};
use serde::Deserialize;

use crate::ApiState;
use crate::http_error::ApiError;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PreviewOptions {
    collection: Option<String>,
}

pub(crate) async fn preview(
    State(state): State<ApiState>,
    asset: Result<Path<String>, PathRejection>,
    options: Result<Query<PreviewOptions>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Path(id) = asset.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_asset_id",
            "The asset ID is invalid.",
        )
    })?;
    let Query(options) = options.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_options",
            "Use a collection name.",
        )
    })?;
    state
        .index(state.reserve()?, move |index| {
            let collection = options.collection.as_deref().unwrap_or("default");
            let preview = index
                .asset_preview(collection, &id)
                .map_err(|error| match error {
                    Error::InvalidInput(_) => ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid_preview_request",
                        "Use a valid asset ID and an indexed collection name.",
                    ),
                    _ => ApiError::index_unavailable(),
                })?;
            match preview {
                AssetPreview::Available(png) => {
                    Ok(([(header::CONTENT_TYPE, "image/png")], png).into_response())
                }
                AssetPreview::NotIndexed => Err(ApiError::new(
                    StatusCode::NOT_FOUND,
                    "asset_not_found",
                    "The collection has no matching asset.",
                )),
                AssetPreview::SourceUnavailable => Err(ApiError::new(
                    StatusCode::GONE,
                    "preview_unavailable",
                    "A verified local source for this preview is unavailable.",
                )),
            }
        })
        .await
}
