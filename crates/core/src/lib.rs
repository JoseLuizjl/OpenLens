mod ann;
mod archive;
mod asset_occurrences;
mod backup;
mod duplicates;
#[cfg(feature = "onnx")]
mod hybrid;
mod index;
#[cfg(feature = "onnx")]
pub mod inference;
mod ingest_rules;
mod jobs;
pub mod manifest;
mod media;
pub mod models;
mod multi_search;
mod perceptual;
#[cfg(feature = "onnx")]
mod pillow_resize;
mod preview;
mod reconciliation;
mod regions;
mod search;
mod vectors;
pub mod video;
#[cfg(feature = "onnx")]
mod visual;

#[cfg(feature = "ann")]
pub use ann::AnnBuildReport;
pub use archive::ArchiveIngestReport;
pub use asset_occurrences::{AssetOccurrence, AssetOccurrences};
pub use backup::BackupReport;
pub use duplicates::DuplicateOccurrence;
#[cfg(feature = "onnx")]
pub use hybrid::{
    CopyVectorRoute, HybridCopyCandidate, HybridCopySearch, PerceptualRank, VectorRank,
};
pub use index::{CollectionStats, Index, IndexStats, IngestFailure, IngestReport};
pub use jobs::{IngestJob, IngestJobInput, IngestJobSummary};
pub use multi_search::{
    AssetGroup, MAX_QUERY_IMAGES, MultiImageSearch, QueryCombination, QueryEvidence, QueryHit,
};
pub use perceptual::BinaryDistances;
pub use preview::AssetPreview;
pub use reconciliation::{ReconciliationReport, RemovedOccurrences};
#[cfg(feature = "regions")]
pub use regions::{RegionIn, RegionalAlignment, RegionalMatch, RegionalSearch};
pub use search::{
    CopyCandidate, ExactMatch, ImageSearchIntent, MatchType, Occurrence, SearchResponse,
    SearchStatus,
};
pub use vectors::{VectorBackend, VectorCandidate, VectorSearch, VectorSearchTiming};
#[cfg(feature = "onnx")]
pub use visual::{VisualCandidateClass, VisualIntent, VisualSearch};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    InvalidInput(String),
    #[error("{0}")]
    InvalidIndex(String),
    #[error("cannot access {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot decode image: {0}")]
    Decode(#[from] image::ImageError),
    #[error("cannot fingerprint image: {0}")]
    Fingerprint(#[from] imghash::ImageHashError),
    #[error("index database error: {0}")]
    Database(#[from] rusqlite::Error),
}

impl Error {
    fn io(path: &std::path::Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.to_owned(),
            source,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
