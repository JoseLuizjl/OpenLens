#[cfg(feature = "model-download")]
mod download;
mod manifest;

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use manifest::validate_component;
pub use manifest::{
    Artifact, ArtifactFormat, ImageLayout, ImageResize, Metric, ModelManifest, Preprocessing,
    Provider, Representation, RepresentationPurpose, Tensor, TensorType,
};

const MANIFEST_NAME: &str = "manifest.json";
const ARTIFACT_NAME: &str = "model.onnx";
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("invalid model manifest: {0}")]
    Manifest(String),
    #[error("model {id}@{revision} is not installed")]
    NotInstalled { id: String, revision: String },
    #[error("model artifact integrity check failed: {0}")]
    Integrity(String),
    #[error("model revision {id}@{revision} already has a different manifest")]
    Conflict { id: String, revision: String },
    #[error("model download: {0}")]
    Network(String),
    #[error("cannot access {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactState {
    Present,
    Missing,
    SizeMismatch,
    InvalidType,
}

#[derive(Debug)]
pub struct ModelRegistry {
    root: PathBuf,
}

impl ModelRegistry {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
        }
    }

    pub fn list(&self) -> Result<Vec<ModelManifest>, ModelError> {
        if !directory_exists(&self.root)? {
            return Ok(Vec::new());
        }
        let mut models = Vec::new();
        for model in directories(&self.root, "model-")? {
            for revision in directories(&model, "rev-")? {
                let manifest = read_manifest(&revision.join(MANIFEST_NAME))?;
                if model != self.model_dir(&manifest.id)
                    || revision != self.revision_dir(&manifest.id, &manifest.revision)
                {
                    return Err(ModelError::Integrity(
                        "manifest identity disagrees with its registry path".into(),
                    ));
                }
                models.push(manifest);
            }
        }
        models.sort_by(|left, right| (&left.id, &left.revision).cmp(&(&right.id, &right.revision)));
        Ok(models)
    }

    pub fn install(
        &self,
        manifest_path: &Path,
        artifact_path: &Path,
    ) -> Result<ModelManifest, ModelError> {
        let manifest = read_manifest(manifest_path)?;
        self.install_with(manifest, |manifest, destination, artifact| {
            check_artifact(manifest, artifact_path, Some((destination, artifact)))
        })
    }

    fn install_with(
        &self,
        manifest: ModelManifest,
        transfer: impl FnOnce(&ModelManifest, &Path, &mut File) -> Result<(), ModelError>,
    ) -> Result<ModelManifest, ModelError> {
        let model_dir = self.model_dir(&manifest.id);
        let revision_dir = self.revision_dir(&manifest.id, &manifest.revision);
        if !directory_exists(&self.root)? {
            fs::create_dir_all(&self.root).map_err(|error| file_error(&self.root, error))?;
        }
        match fs::create_dir(&model_dir) {
            Ok(()) => {}
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists
                    && directory_exists(&model_dir)? => {}
            Err(error) => return Err(file_error(&model_dir, error)),
        }
        if directory_exists(&revision_dir)? {
            return self.verify_same_revision(manifest);
        }

        let staging = tempfile::Builder::new()
            .prefix(".install-")
            .tempdir_in(&model_dir)
            .map_err(|error| file_error(&model_dir, error))?;
        let destination = staging.path().join(ARTIFACT_NAME);
        let mut artifact =
            File::create_new(&destination).map_err(|error| file_error(&destination, error))?;
        transfer(&manifest, &destination, &mut artifact)?;
        artifact
            .sync_all()
            .map_err(|error| file_error(&destination, error))?;
        drop(artifact);

        let metadata = staging.path().join(MANIFEST_NAME);
        let mut metadata_file =
            File::create_new(&metadata).map_err(|error| file_error(&metadata, error))?;
        let json = serde_json::to_vec_pretty(&manifest)
            .map_err(|error| ModelError::Manifest(error.to_string()))?;
        metadata_file
            .write_all(&json)
            .and_then(|()| metadata_file.sync_all())
            .map_err(|error| file_error(&metadata, error))?;
        drop(metadata_file);

        match fs::rename(staging.path(), &revision_dir) {
            Ok(()) => Ok(manifest),
            Err(_) if directory_exists(&revision_dir)? => self.verify_same_revision(manifest),
            Err(error) => Err(file_error(&revision_dir, error)),
        }
    }

    /// Check the registered artifact's presence, type, and size without reading the model.
    pub fn artifact_state(&self, manifest: &ModelManifest) -> Result<ArtifactState, ModelError> {
        validate_component(&manifest.id)?;
        validate_component(&manifest.revision)?;
        let path = self
            .revision_dir(&manifest.id, &manifest.revision)
            .join(ARTIFACT_NAME);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if !metadata.is_file() => Ok(ArtifactState::InvalidType),
            Ok(metadata) if metadata.len() != manifest.artifact.size_bytes => {
                Ok(ArtifactState::SizeMismatch)
            }
            Ok(_) => Ok(ArtifactState::Present),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(ArtifactState::Missing),
            Err(error) => Err(file_error(&path, error)),
        }
    }

    pub fn verify(&self, id: &str, revision: &str) -> Result<ModelManifest, ModelError> {
        let (directory, manifest) = self.installed_manifest(id, revision)?;
        check_artifact(&manifest, &directory.join(ARTIFACT_NAME), None)?;
        Ok(manifest)
    }

    #[cfg(feature = "onnx")]
    pub(crate) fn read_verified_artifact(
        &self,
        id: &str,
        revision: &str,
        limit: u64,
    ) -> Result<(ModelManifest, Vec<u8>), ModelError> {
        let (directory, manifest) = self.installed_manifest(id, revision)?;
        let capacity = usize::try_from(manifest.artifact.size_bytes)
            .ok()
            .filter(|capacity| *capacity as u64 <= limit)
            .ok_or_else(|| {
                ModelError::Integrity(format!(
                    "artifact exceeds the in-memory runtime limit of {limit} bytes"
                ))
            })?;
        let mut graph = Vec::new();
        graph.try_reserve_exact(capacity).map_err(|error| {
            ModelError::Integrity(format!("cannot allocate model buffer: {error}"))
        })?;
        let path = directory.join(ARTIFACT_NAME);
        check_artifact(&manifest, &path, Some((&path, &mut graph)))?;
        Ok((manifest, graph))
    }

    fn installed_manifest(
        &self,
        id: &str,
        revision: &str,
    ) -> Result<(PathBuf, ModelManifest), ModelError> {
        validate_component(id)?;
        validate_component(revision)?;
        let directory = self.revision_dir(id, revision);
        if !directory_exists(&self.root)?
            || !directory_exists(&self.model_dir(id))?
            || !directory_exists(&directory)?
        {
            return Err(ModelError::NotInstalled {
                id: id.into(),
                revision: revision.into(),
            });
        }
        let manifest = read_manifest(&directory.join(MANIFEST_NAME))?;
        if manifest.id != id || manifest.revision != revision {
            return Err(ModelError::Integrity(
                "manifest identity disagrees with its registry path".into(),
            ));
        }
        Ok((directory, manifest))
    }

    fn model_dir(&self, id: &str) -> PathBuf {
        self.root.join(format!("model-{id}"))
    }

    fn revision_dir(&self, id: &str, revision: &str) -> PathBuf {
        self.model_dir(id).join(format!("rev-{revision}"))
    }

    fn verify_same_revision(&self, wanted: ModelManifest) -> Result<ModelManifest, ModelError> {
        let installed = self.verify(&wanted.id, &wanted.revision)?;
        if installed != wanted {
            return Err(ModelError::Conflict {
                id: wanted.id,
                revision: wanted.revision,
            });
        }
        Ok(installed)
    }
}

fn read_manifest(path: &Path) -> Result<ModelManifest, ModelError> {
    let mut bytes = Vec::new();
    regular_file(path)?
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| file_error(path, error))?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(ModelError::Manifest("model manifest exceeds 64 KiB".into()));
    }
    let manifest: ModelManifest = serde_json::from_slice(&bytes)
        .map_err(|error| ModelError::Manifest(format!("{}: {error}", path.display())))?;
    manifest.validate()?;
    Ok(manifest)
}

fn check_artifact(
    manifest: &ModelManifest,
    path: &Path,
    destination: Option<(&Path, &mut dyn Write)>,
) -> Result<(), ModelError> {
    let file = regular_file(path)?;
    check_stream(manifest, file, |error| file_error(path, error), destination)
}

fn check_stream(
    manifest: &ModelManifest,
    stream: impl Read,
    read_error: impl Fn(io::Error) -> ModelError,
    mut destination: Option<(&Path, &mut dyn Write)>,
) -> Result<(), ModelError> {
    let expected = manifest.artifact.size_bytes;
    let mut stream = stream.take(expected.saturating_add(1));
    let mut checksum = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    let mut size = 0_u64;
    loop {
        let count = stream.read(&mut buffer).map_err(&read_error)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        if size > expected {
            return Err(ModelError::Integrity(format!(
                "artifact exceeds the declared size of {expected} bytes"
            )));
        }
        checksum.update(&buffer[..count]);
        if let Some((destination, writer)) = &mut destination {
            writer
                .write_all(&buffer[..count])
                .map_err(|error| file_error(destination, error))?;
        }
    }
    if size != expected {
        return Err(ModelError::Integrity(format!(
            "artifact has {size} bytes, expected {expected}"
        )));
    }
    let mut calculated = String::with_capacity(64);
    for byte in checksum.finalize() {
        write!(calculated, "{byte:02x}").expect("writing to a String is infallible");
    }
    if calculated != manifest.artifact.sha256 {
        return Err(ModelError::Integrity(
            "SHA-256 does not match the manifest".into(),
        ));
    }
    Ok(())
}

fn regular_file(path: &Path) -> Result<File, ModelError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| file_error(path, error))?;
    if !metadata.is_file() {
        return Err(file_error(
            path,
            io::Error::new(io::ErrorKind::InvalidInput, "expected a regular file"),
        ));
    }
    File::open(path).map_err(|error| file_error(path, error))
}

fn directory_exists(path: &Path) -> Result<bool, ModelError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err(file_error(
            path,
            io::Error::new(io::ErrorKind::InvalidInput, "expected a registry directory"),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(file_error(path, error)),
    }
}

fn directories(parent: &Path, prefix: &str) -> Result<Vec<PathBuf>, ModelError> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(parent).map_err(|error| file_error(parent, error))? {
        let entry = entry.map_err(|error| file_error(parent, error))?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(prefix))
        {
            let path = entry.path();
            if directory_exists(&path)? {
                paths.push(path);
            }
        }
    }
    Ok(paths)
}

fn file_error(path: &Path, source: io::Error) -> ModelError {
    ModelError::Io {
        path: path.into(),
        source,
    }
}
