use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use openlens_core::models::{
    ArtifactFormat, ArtifactState, ModelRegistry, Provider, RepresentationPurpose,
};
use serde::{Deserialize, Serialize};

use crate::ApiState;
use crate::http_error::ApiError;

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Options {
    limit: usize,
    after: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            limit: 50,
            after: None,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Inventory {
    models: Vec<PublicModel>,
    next_after: Option<String>,
}

#[derive(Serialize)]
struct PublicModel {
    id: String,
    revision: String,
    architecture: String,
    license: String,
    format: ArtifactFormat,
    size_bytes: u64,
    artifact_state: ArtifactState,
    providers: Vec<Provider>,
    purpose: Option<RepresentationPurpose>,
}

pub(crate) async fn list(
    State(state): State<ApiState>,
    options: Result<Query<Options>, QueryRejection>,
) -> Result<Json<Inventory>, ApiError> {
    let Query(options) = options.map_err(|_| invalid_options())?;
    if !(1..=100).contains(&options.limit) {
        return Err(invalid_options());
    }
    if options
        .after
        .as_deref()
        .is_some_and(|cursor| model_key(cursor).is_none())
    {
        return Err(invalid_options());
    }
    let slot = state.reserve()?;
    let registry = ModelRegistry::new(&state.index_directory.join("models"));
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        read_inventory(&registry, options)
            .map(Json)
            .map_err(|_| registry_unavailable())
    })
    .await
    .map_err(|_| registry_unavailable())?
}

fn read_inventory(
    registry: &ModelRegistry,
    options: Options,
) -> Result<Inventory, openlens_core::models::ModelError> {
    let after = options.after.as_deref().and_then(model_key);
    let mut models = Vec::with_capacity(options.limit);
    let mut candidates = registry.list()?.into_iter().filter(|manifest| {
        after.is_none_or(|key| (manifest.id.as_str(), manifest.revision.as_str()) > key)
    });
    for manifest in candidates.by_ref().take(options.limit) {
        let artifact_state = registry.artifact_state(&manifest)?;
        models.push(PublicModel {
            id: manifest.id,
            revision: manifest.revision,
            architecture: manifest.architecture,
            license: manifest.license,
            format: manifest.artifact.format,
            size_bytes: manifest.artifact.size_bytes,
            artifact_state,
            providers: manifest.providers,
            purpose: manifest.representation.purpose,
        });
    }
    let next_after = candidates.next().and_then(|_| {
        models
            .last()
            .map(|model| format!("{}@{}", model.id, model.revision))
    });
    Ok(Inventory { models, next_after })
}

fn model_key(cursor: &str) -> Option<(&str, &str)> {
    let (id, revision) = cursor.split_once('@')?;
    (!id.is_empty() && !revision.is_empty() && !revision.contains('@')).then_some((id, revision))
}

fn invalid_options() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_model_inventory_request",
        "Use a limit from 1 to 100 and a model cursor from the previous page.",
    )
}

fn registry_unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "model_registry_unavailable",
        "The local model registry could not be read.",
    )
}
