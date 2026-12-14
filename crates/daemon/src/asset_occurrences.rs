use axum::Json;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use openlens_core::{AssetOccurrence, AssetOccurrences, Error};
use serde::{Deserialize, Serialize};

use crate::ApiState;
use crate::http_error::ApiError;
use crate::search::display_name;

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Options {
    collection: String,
    limit: u32,
    offset: i64,
    generation: Option<i64>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            collection: "default".into(),
            limit: 20,
            offset: 0,
            generation: None,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Page {
    asset_id: String,
    collection: String,
    generation: i64,
    occurrence_count: i64,
    next_offset: Option<i64>,
    occurrences: Vec<Observation>,
}

#[derive(Serialize)]
struct Observation {
    display_name: Option<String>,
    observed_at: String,
}

impl From<AssetOccurrence> for Observation {
    fn from(occurrence: AssetOccurrence) -> Self {
        Self {
            display_name: display_name(&occurrence.path),
            observed_at: occurrence.observed_at,
        }
    }
}

pub(crate) async fn list(
    State(state): State<ApiState>,
    id: Result<Path<String>, PathRejection>,
    options: Result<Query<Options>, QueryRejection>,
) -> Result<Json<Page>, ApiError> {
    let Path(id) = id.map_err(|_| invalid_request())?;
    let Query(options) = options.map_err(|_| invalid_request())?;
    state
        .index(state.reserve()?, move |index| {
            let page = index
                .asset_occurrences(
                    &options.collection,
                    &id,
                    options.limit,
                    options.offset,
                    options.generation,
                )
                .map_err(|error| match error {
                    Error::InvalidInput(_) => invalid_request(),
                    _ => ApiError::index_unavailable(),
                })?;
            match page {
                AssetOccurrences::Page {
                    asset_id,
                    generation,
                    occurrence_count,
                    next_offset,
                    occurrences,
                } => Ok(Json(Page {
                    asset_id,
                    collection: options.collection,
                    generation,
                    occurrence_count,
                    next_offset,
                    occurrences: occurrences.into_iter().map(Observation::from).collect(),
                })),
                AssetOccurrences::NotIndexed => Err(ApiError::new(
                    StatusCode::NOT_FOUND,
                    "asset_not_found",
                    "The collection has no matching asset.",
                )),
                AssetOccurrences::GenerationChanged => Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "index_generation_changed",
                    "The index changed. Read the first page again.",
                )),
            }
        })
        .await
}

fn invalid_request() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_occurrence_request",
        "Use a valid asset ID, collection, and limit from 1 to 100. Include the generation for later pages.",
    )
}
