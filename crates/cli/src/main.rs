mod config;
mod models;

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use openlens_core::models::ModelError;
use openlens_core::{Index, MatchType};
use serde::Serialize;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// JSON configuration file.
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Local index directory.
    #[arg(long, global = true)]
    index: Option<PathBuf>,
    /// Restrict operations to local data.
    #[arg(long, global = true)]
    offline: bool,
    /// Output format.
    #[arg(long, global = true, value_enum, default_value = "human")]
    format: Format,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Human,
    Json,
    Jsonl,
}

#[derive(Subcommand)]
enum Command {
    /// Initialize a persistent local index.
    Init {
        /// Index directory, with precedence over configured locations.
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Report available capabilities and the configured index location.
    Doctor,
    /// Manage local collections.
    Collection {
        #[command(subcommand)]
        command: CollectionCommand,
    },
    /// Ingest images or inspect the index.
    Index {
        #[command(subcommand)]
        command: IndexCommand,
    },
    /// Manage local model artifacts.
    Models {
        #[command(subcommand)]
        command: models::ModelCommand,
    },
    /// Find exact image matches or perceptual copy candidates.
    Search {
        image: PathBuf,
        #[arg(long, default_value = "default")]
        collection: String,
        #[arg(long, value_enum, default_value = "exact")]
        intent: Intent,
        /// Maximum exact occurrences and copy candidates to return.
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Intent {
    Exact,
    Copy,
}

#[derive(Subcommand)]
enum CollectionCommand {
    /// Create a named collection.
    Create { name: String },
    /// List collection names.
    List,
}

#[derive(Subcommand)]
enum IndexCommand {
    /// Ingest an image or directory into a collection.
    Add {
        path: PathBuf,
        #[arg(long, default_value = "default")]
        collection: String,
        /// Include subdirectories.
        #[arg(long)]
        recursive: bool,
    },
    /// Show generation and record counts.
    Stats,
    /// Check database integrity and references.
    Verify,
}

#[derive(Debug, thiserror::Error)]
enum CliError {
    #[error("{0}")]
    Configuration(String),
    #[error(transparent)]
    Core(#[from] openlens_core::Error),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error("{0}")]
    Capability(String),
    #[error("cannot write output: {0}")]
    Output(#[from] io::Error),
    #[error("cannot encode output: {0}")]
    Serialization(#[from] serde_json::Error),
}

fn main() -> ExitCode {
    match run(Cli::parse(), &mut io::stdout().lock()) {
        Ok(code) => ExitCode::from(code),
        Err(CliError::Output(error)) if error.kind() == io::ErrorKind::BrokenPipe => {
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("openlens: {error}");
            ExitCode::from(match error {
                CliError::Core(
                    openlens_core::Error::Database(_) | openlens_core::Error::InvalidIndex(_),
                ) => 4,
                CliError::Model(ModelError::Manifest(_)) => 2,
                CliError::Model(ModelError::NotInstalled { .. }) | CliError::Capability(_) => 3,
                CliError::Model(_) => 4,
                CliError::Configuration(_) | CliError::Core(_) => 2,
                _ => 1,
            })
        }
    }
}

fn run(cli: Cli, writer: &mut impl Write) -> Result<u8, CliError> {
    let format = cli.format;
    let data_dir = match &cli.command {
        Command::Init { data_dir } => data_dir.clone(),
        _ => None,
    };
    if data_dir.is_some() && cli.index.is_some() {
        return Err(CliError::Configuration(
            "use either --data-dir or --index".into(),
        ));
    }
    let directory = config::resolve_index(data_dir.or(cli.index), cli.config.as_deref())?;

    match cli.command {
        Command::Init { .. } => {
            Index::initialize(&directory)?;
            output(
                writer,
                format,
                &serde_json::json!({"index": directory}),
                |out| writeln!(out, "Index ready at {}", directory.display()),
            )?;
        }
        Command::Doctor => {
            let (state, diagnostic) = match Index::open_read_only(&directory) {
                Ok(_) => ("ready", None),
                Err(error) => ("unavailable", Some(error.to_string())),
            };
            output(
                writer,
                format,
                &serde_json::json!({"index": directory, "index_state": state, "diagnostic": diagnostic, "offline_requested": cli.offline, "network": false, "image_formats": ["jpeg", "png", "webp", "gif"], "retrieval": ["exact_bytes", "exact_pixels", "copy_candidates"], "onnx_cpu_build": cfg!(feature = "onnx")}),
                |out| {
                    writeln!(out, "Index at {} ({state})", directory.display())?;
                    if let Some(diagnostic) = &diagnostic {
                        writeln!(out, "{diagnostic}")?;
                    }
                    writeln!(
                        out,
                        "Local formats: JPEG, PNG, WebP, GIF\nRetrieval: exact bytes, canonical pixels, and copy candidates"
                    )
                },
            )?;
        }
        Command::Collection { command } => match command {
            CollectionCommand::Create { name } => {
                let mut index = Index::open(&directory)?;
                let created = index.create_collection(&name)?;
                output(
                    writer,
                    format,
                    &serde_json::json!({"name": name, "created": created}),
                    |out| {
                        if created {
                            writeln!(out, "Created {name}")
                        } else {
                            writeln!(out, "Collection {name} already exists")
                        }
                    },
                )?;
            }
            CollectionCommand::List => {
                let names = Index::open_read_only(&directory)?.collections()?;
                output(writer, format, &names, |out| {
                    for name in &names {
                        writeln!(out, "{name}")?;
                    }
                    Ok(())
                })?;
            }
        },
        Command::Index { command } => match command {
            IndexCommand::Add {
                path,
                collection,
                recursive,
            } => {
                let mut index = Index::open(&directory)?;
                let report = index.ingest(&path, &collection, recursive)?;
                output(writer, format, &report, |out| {
                    writeln!(
                        out,
                        "{} indexed, {} unchanged, {} skipped, {} failed",
                        report.indexed, report.unchanged, report.skipped, report.failed
                    )
                })?;
                for error in &report.errors {
                    eprintln!("{}: {}", error.path.display(), error.message);
                }
                if report.failed > 0 {
                    return Ok(2);
                }
            }
            IndexCommand::Stats => {
                let stats = Index::open_read_only(&directory)?.stats()?;
                output(writer, format, &stats, |out| {
                    writeln!(
                        out,
                        "Generation {}: {} assets, {} encodings, {} occurrences in {} collections",
                        stats.generation,
                        stats.assets,
                        stats.encodings,
                        stats.occurrences,
                        stats.collections
                    )
                })?;
            }
            IndexCommand::Verify => {
                Index::open_read_only(&directory)?.verify()?;
                output(
                    writer,
                    format,
                    &serde_json::json!({"integrity": "ok"}),
                    |out| writeln!(out, "Index integrity check passed"),
                )?;
            }
        },
        Command::Models { command } => models::run(command, &directory, writer, format)?,
        Command::Search {
            image,
            collection,
            intent,
            limit,
        } => {
            let mut index = Index::open_read_only(&directory)?;
            let result = match intent {
                Intent::Exact => index.search_exact(&image, &collection, limit)?,
                Intent::Copy => index.search_copy(&image, &collection, limit)?,
            };
            output(writer, format, &result, |out| {
                if result.matches.is_empty() {
                    writeln!(out, "No exact match in {}", result.collection)?;
                }
                for hit in &result.matches {
                    writeln!(
                        out,
                        "{} exact occurrences ({} × {})",
                        hit.occurrence_count, hit.width, hit.height
                    )?;
                    for occurrence in &hit.occurrences {
                        let evidence = match occurrence.match_type {
                            MatchType::ExactBytes => "same bytes",
                            MatchType::ExactPixels => "same pixels",
                            MatchType::CopyCandidate => "candidate",
                        };
                        writeln!(out, "  {} ({evidence})", occurrence.path)?;
                    }
                }
                for candidate in &result.related {
                    writeln!(
                        out,
                        "  {} (unverified copy candidate, PDQ distance {})",
                        candidate.example_occurrence.path, candidate.scores.pdq_hamming
                    )?;
                }
                for reason in &result.degraded_capabilities {
                    writeln!(out, "Partial search: {reason}")?;
                }
                Ok(())
            })?;
        }
    }
    Ok(0)
}

fn output<T: Serialize, W: Write>(
    writer: &mut W,
    format: Format,
    value: &T,
    human: impl FnOnce(&mut W) -> io::Result<()>,
) -> Result<(), CliError> {
    match format {
        Format::Human => human(writer)?,
        Format::Json => {
            serde_json::to_writer_pretty(&mut *writer, value)?;
            writeln!(writer)?;
        }
        Format::Jsonl => {
            serde_json::to_writer(&mut *writer, value)?;
            writeln!(writer)?;
        }
    }
    Ok(())
}
