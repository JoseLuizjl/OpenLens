use std::path::Path;

use serde::Serialize;

use crate::inference::OnnxImageEncoder;
use crate::models::RepresentationPurpose;
use crate::{Error, Index, Result, VectorBackend, VectorSearch};

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualIntent {
    Instance,
    Similar,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualCandidateClass {
    InstanceCandidate,
    SemanticSimilarity,
}

#[derive(Serialize)]
pub struct VisualSearch {
    pub intent: VisualIntent,
    pub match_type: VisualCandidateClass,
    #[serde(flatten)]
    pub ranking: VectorSearch,
}

impl Index {
    pub fn search_visual(
        &mut self,
        path: &Path,
        collection: &str,
        limit: u32,
        encoder: &mut OnnxImageEncoder,
        backend: VectorBackend,
        intent: VisualIntent,
    ) -> Result<VisualSearch> {
        let (purpose, match_type, name) = match intent {
            VisualIntent::Instance => (
                RepresentationPurpose::Instance,
                VisualCandidateClass::InstanceCandidate,
                "instance",
            ),
            VisualIntent::Similar => (
                RepresentationPurpose::Semantic,
                VisualCandidateClass::SemanticSimilarity,
                "semantic",
            ),
        };
        if encoder.manifest().representation.purpose != Some(purpose) {
            return Err(Error::InvalidInput(format!(
                "search requires a model with {name} representation purpose"
            )));
        }
        let ranking = self.search_vectors_with(path, collection, limit, encoder, backend)?;
        Ok(VisualSearch {
            intent,
            match_type,
            ranking,
        })
    }
}
