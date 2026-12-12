use std::io::Write;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use openlens_core::models::ModelRegistry;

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
    /// Verify an installed model artifact against its recorded digest.
    Verify {
        id: String,
        #[arg(long)]
        revision: String,
    },
}

pub(super) fn run(
    command: ModelCommand,
    directory: &Path,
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
        ModelCommand::Verify { id, revision } => {
            let verified = registry.verify(&id, &revision)?;
            output(writer, format, &verified, |out| {
                writeln!(out, "Verified artifact for {id}@{revision}")
            })?;
        }
    }
    Ok(())
}
