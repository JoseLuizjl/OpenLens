use std::io::Write;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use openlens_core::models::{ModelError, ModelRegistry};

use crate::{CliError, Format, output};

#[derive(Subcommand)]
pub(super) enum ModelCommand {
    /// List local model revisions.
    List,
    /// Install an explicit local artifact after checking its manifest and digest.
    Install {
        #[arg(long, value_name = "FILE")]
        manifest: PathBuf,
        #[arg(long, value_name = "FILE")]
        artifact: PathBuf,
    },
    /// Download the public HTTPS artifact in a local manifest and verify it before installing.
    Download {
        #[arg(long, value_name = "FILE")]
        manifest: PathBuf,
        /// Permit HTTPS requests for this artifact.
        #[arg(long)]
        allow_network: bool,
    },
    /// Verify an installed model artifact against its recorded digest.
    Verify {
        id: String,
        #[arg(long)]
        revision: String,
    },
    /// Encode an image with a checked local model and an explicitly selected CPU runtime.
    Embed {
        id: String,
        #[arg(long)]
        revision: String,
        #[arg(long, value_name = "FILE")]
        image: PathBuf,
        #[arg(long, value_name = "LIBRARY")]
        runtime: PathBuf,
    },
}

pub(super) fn run(
    command: ModelCommand,
    directory: &Path,
    offline: bool,
    writer: &mut impl Write,
    format: Format,
) -> Result<(), CliError> {
    let registry = ModelRegistry::new(&directory.join("models"));
    match command {
        ModelCommand::List => {
            let manifests = registry.list()?;
            output(writer, format, &manifests, |out| {
                if manifests.is_empty() {
                    writeln!(out, "No local model artifacts installed")?;
                }
                for manifest in &manifests {
                    writeln!(
                        out,
                        "{}@{}\t{}\t{} bytes",
                        manifest.id,
                        manifest.revision,
                        manifest.license,
                        manifest.artifact.size_bytes
                    )?;
                }
                Ok(())
            })?;
        }
        ModelCommand::Install { manifest, artifact } => {
            let installed = registry.install(&manifest, &artifact)?;
            output(writer, format, &installed, |out| {
                writeln!(
                    out,
                    "Local artifact ready for {}@{}",
                    installed.id, installed.revision
                )
            })?;
        }
        ModelCommand::Download {
            manifest,
            allow_network,
        } => {
            if offline {
                return Err(
                    ModelError::Network("downloads are disabled by --offline".into()).into(),
                );
            }
            if !allow_network {
                return Err(ModelError::Network("downloads require --allow-network".into()).into());
            }
            #[cfg(feature = "model-download")]
            {
                let installed = registry.download(&manifest)?;
                output(writer, format, &installed, |out| {
                    writeln!(
                        out,
                        "Verified artifact ready for {}@{}",
                        installed.id, installed.revision
                    )
                })?;
            }
            #[cfg(not(feature = "model-download"))]
            {
                let _ = manifest;
                return Err(CliError::Capability(
                    "downloads require an OpenLens build with --features model-download".into(),
                ));
            }
        }
        ModelCommand::Verify { id, revision } => {
            let verified = registry.verify(&id, &revision)?;
            output(writer, format, &verified, |out| {
                writeln!(out, "Verified artifact for {id}@{revision}")
            })?;
        }
        ModelCommand::Embed {
            id,
            revision,
            image,
            runtime,
        } => {
            #[cfg(feature = "onnx")]
            {
                use openlens_core::inference::{InferenceError, OnnxImageEncoder};

                let embedding = OnnxImageEncoder::open(&registry, &id, &revision, &runtime)
                    .and_then(|mut encoder| encoder.encode(&image))
                    .map_err(|error| match error {
                        InferenceError::Registry(error) => CliError::Model(error),
                        InferenceError::Image(error) => CliError::Core(error),
                        error => CliError::Capability(error.to_string()),
                    })?;
                output(writer, format, &embedding, |out| {
                    writeln!(
                        out,
                        "Encoded {} values with {id}@{revision} on CPU in {:.3} ms",
                        embedding.embedding.len(),
                        embedding.elapsed_ms
                    )
                })?;
            }
            #[cfg(not(feature = "onnx"))]
            {
                let _ = (id, revision, image, runtime);
                return Err(CliError::Capability(
                    "ONNX CPU inference requires an OpenLens build with --features onnx".into(),
                ));
            }
        }
    }
    Ok(())
}
