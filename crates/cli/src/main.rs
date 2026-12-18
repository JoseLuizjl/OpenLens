mod batch;
mod config;
mod duplicates;
mod jobs;
mod models;
mod watch;

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand, ValueEnum};
use openlens_core::models::ModelError;
use openlens_core::video::{VideoLabels, VideoTools};
use openlens_core::{ImageSearchIntent, QueryCombination};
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
    /// Report exact duplicate families in a collection.
    Duplicates {
        #[arg(long, default_value = "default")]
        collection: String,
    },
    /// Inspect, cancel, or resume persistent ingest jobs.
    Jobs {
        #[command(subcommand)]
        command: jobs::JobCommand,
    },
    /// Manage local model artifacts.
    Models {
        #[command(subcommand)]
        command: models::ModelCommand,
    },
    /// Serve the loopback HTTP API.
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        host: std::net::IpAddr,
        #[arg(long, default_value_t = 8080)]
        port: u16,
        /// Serve a built browser workspace from this directory.
        #[arg(long, value_name = "DIST")]
        web_dir: Option<PathBuf>,
        /// Directory containing FFmpeg and FFprobe for local video import.
        #[arg(long, value_name = "DIRECTORY")]
        ffmpeg_dir: Option<PathBuf>,
    },
    /// Search for images, image regions, video frames, or clip segments.
    Search {
        #[arg(required_unless_present = "batch")]
        image: Option<PathBuf>,
        /// Include another query image. Repeat up to seven times.
        #[arg(long = "with", value_name = "IMAGE", conflicts_with_all = ["batch", "backend", "model"])]
        additional_images: Vec<PathBuf>,
        /// Combine results from any query or require evidence from every query.
        #[arg(long = "combine", value_enum, requires = "additional_images")]
        combination: Option<Combination>,
        /// Run searches from a local JSONL manifest.
        #[arg(long, conflicts_with_all = ["image", "backend", "model"])]
        batch: Option<PathBuf>,
        /// Stop the batch before the next row when this file exists.
        #[arg(long, requires = "batch")]
        cancel_file: Option<PathBuf>,
        #[arg(long, default_value = "default")]
        collection: String,
        #[arg(long, value_enum, default_value = "exact")]
        intent: Intent,
        /// Maximum matching occurrences or candidates to return.
        #[arg(long, default_value_t = 20)]
        limit: u32,
        /// Select the backend for model-assisted retrieval.
        #[arg(long, value_enum)]
        backend: Option<VectorSearchBackend>,
        /// Directory containing FFmpeg and FFprobe for clip search.
        #[arg(long, conflicts_with_all = ["batch", "additional_images", "model", "backend"])]
        ffmpeg_dir: Option<PathBuf>,
        #[command(flatten)]
        encoder: EncoderArgs,
    },
}

#[derive(Clone, Copy, ValueEnum, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Intent {
    Exact,
    Copy,
    Partial,
    Vector,
    /// Rank candidates using an installed instance encoder.
    Instance,
    /// Rank related images using an installed semantic encoder.
    Similar,
    Movie,
    /// Match an ordered sequence of decoded frames from a local clip.
    Video,
}

#[derive(Clone, Copy, ValueEnum)]
enum Combination {
    Union,
    Intersection,
}

#[derive(Clone, Copy, ValueEnum)]
enum VectorSearchBackend {
    Exact,
    Ann,
}

#[derive(Args)]
struct EncoderArgs {
    /// Use this locally installed image encoder.
    #[arg(long, requires_all = ["revision", "runtime"])]
    model: Option<String>,
    #[arg(long, requires = "model")]
    revision: Option<String>,
    #[arg(long, requires = "model", value_name = "LIBRARY")]
    runtime: Option<PathBuf>,
}

#[cfg(feature = "onnx")]
impl EncoderArgs {
    fn open(
        &self,
        directory: &std::path::Path,
    ) -> Result<openlens_core::inference::OnnxImageEncoder, CliError> {
        use openlens_core::inference::{InferenceError, OnnxImageEncoder};
        use openlens_core::models::ModelRegistry;

        let (Some(model), Some(revision), Some(runtime)) =
            (&self.model, &self.revision, &self.runtime)
        else {
            return Err(CliError::Configuration(
                "vector retrieval requires --model, --revision, and --runtime".into(),
            ));
        };
        let registry = ModelRegistry::new(&directory.join("models"));
        OnnxImageEncoder::open(&registry, model, revision, runtime).map_err(|error| match error {
            InferenceError::Registry(error) => CliError::Model(error),
            InferenceError::Image(error) => CliError::Core(error),
            error => CliError::Capability(error.to_string()),
        })
    }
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
    /// Extract images from a local ZIP and index them in a collection.
    AddArchive {
        /// Local ZIP file.
        archive: PathBuf,
        /// Existing directory in which to keep the extracted images.
        #[arg(long, value_name = "DIRECTORY")]
        output: PathBuf,
        #[arg(long, default_value = "default")]
        collection: String,
    },
    /// Ingest an image or directory into a collection.
    Add {
        #[arg(required_unless_present = "manifest")]
        path: Option<PathBuf>,
        /// Add paths from a local JSONL manifest.
        #[arg(long, conflicts_with_all = ["path", "model"])]
        manifest: Option<PathBuf>,
        /// Retain the manifest and checkpoints for resume.
        #[arg(long = "job", requires = "manifest")]
        persistent_job: bool,
        /// Stop the manifest before the next row when this file exists.
        #[arg(long, requires = "manifest")]
        cancel_file: Option<PathBuf>,
        #[arg(long, default_value = "default")]
        collection: String,
        /// Include subdirectories.
        #[arg(long)]
        recursive: bool,
        /// Index local features for partial and collage search.
        #[arg(long, conflicts_with = "manifest")]
        regions: bool,
        /// Index sampled frames from a local video.
        #[arg(long, conflicts_with_all = ["recursive", "model", "manifest", "regions"])]
        video: bool,
        /// Directory containing both FFmpeg and FFprobe.
        #[arg(long, requires = "video", value_name = "DIRECTORY")]
        ffmpeg_dir: Option<PathBuf>,
        /// Display title for the indexed video.
        #[arg(long, requires = "video")]
        title: Option<String>,
        /// Season number. Use zero for specials.
        #[arg(long, requires = "video")]
        season: Option<u32>,
        /// Episode number, starting at one.
        #[arg(long, requires = "video", value_parser = clap::value_parser!(u32).range(1..))]
        episode: Option<u32>,
        /// Reference edition or cut, such as trailer or theatrical.
        #[arg(long, requires = "video")]
        edition: Option<String>,
        /// Seconds between samples. Zero indexes every decoded frame.
        #[arg(long, requires = "video", value_parser = clap::value_parser!(u32).range(0..=60))]
        frame_interval_seconds: Option<u32>,
        #[command(flatten)]
        encoder: Box<EncoderArgs>,
    },
    /// Remove one indexed path while preserving the source file.
    Remove {
        path: PathBuf,
        #[arg(long, default_value = "default")]
        collection: String,
        /// Confirm removal from the index.
        #[arg(long)]
        yes: bool,
    },
    /// Keep a local image directory indexed while the command runs.
    Watch(watch::WatchArgs),
    /// Scan indexed paths under a local directory for missing files.
    Reconcile {
        directory: PathBuf,
        #[arg(long, default_value = "default")]
        collection: String,
        /// Apply the scan's removals. Omit to preview them.
        #[arg(long)]
        yes: bool,
    },
    /// Publish an ANN graph for one collection and installed model revision.
    BuildAnn {
        #[arg(long, default_value = "default")]
        collection: String,
        #[arg(long)]
        model: String,
        #[arg(long)]
        revision: String,
    },
    /// Show generation and record counts.
    Stats,
    /// Check database integrity and references.
    Verify,
    /// Update SQLite query planner statistics when needed.
    Optimize,
    /// Export a verified snapshot to a new backup directory.
    Export { destination: PathBuf },
    /// Restore a verified backup into the directory selected by --index.
    Import { source: PathBuf },
}

#[derive(Debug, thiserror::Error)]
enum CliError {
    #[error("{0}")]
    Configuration(String),
    #[error(transparent)]
    Core(#[from] openlens_core::Error),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[cfg(feature = "daemon")]
    #[error(transparent)]
    Server(#[from] openlens_daemon::ServerError),
    #[error("{0}")]
    Capability(String),
    #[error("cannot read manifest {}: {source}", path.display())]
    Manifest {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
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
                CliError::Model(ModelError::Network(_)) => 5,
                CliError::Model(ModelError::NotInstalled { .. }) | CliError::Capability(_) => 3,
                CliError::Model(_) => 4,
                #[cfg(feature = "daemon")]
                CliError::Server(openlens_daemon::ServerError::NonLoopback) => 2,
                #[cfg(feature = "daemon")]
                CliError::Server(_) => 4,
                CliError::Configuration(_) | CliError::Core(_) | CliError::Manifest { .. } => 2,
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
            let mut retrieval = vec![
                "exact_bytes",
                "exact_pixels",
                "copy_candidates",
                "movie_screenshots",
            ];
            let ffmpeg_on_path = VideoTools::locate(None).is_ok();
            if cfg!(feature = "onnx") {
                retrieval.push("exact_vectors");
            }
            if cfg!(feature = "ann") {
                retrieval.push("ann_vectors");
            }
            if cfg!(feature = "regions") {
                retrieval.push("regional_matches");
            }
            output(
                writer,
                format,
                &serde_json::json!({
                    "index": directory,
                    "index_state": state,
                    "diagnostic": diagnostic,
                    "offline_requested": cli.offline,
                    "network": false,
                    "image_formats": ["jpeg", "png", "webp", "gif"],
                    "retrieval": retrieval,
                    "onnx_cpu_build": cfg!(feature = "onnx"),
                    "ffmpeg_on_path": ffmpeg_on_path,
                }),
                |out| {
                    writeln!(out, "Index at {} ({state})", directory.display())?;
                    if let Some(diagnostic) = &diagnostic {
                        writeln!(out, "{diagnostic}")?;
                    }
                    writeln!(out, "Local formats: JPEG, PNG, WebP, GIF")?;
                    writeln!(out, "FFmpeg and FFprobe on PATH: {ffmpeg_on_path}")?;
                    writeln!(out, "Retrieval: {}", retrieval.join(", "))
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
            IndexCommand::Watch(args) => return watch::run(args, &directory, format, writer),
            IndexCommand::AddArchive {
                archive,
                output: extract_to,
                collection,
            } => {
                let report =
                    Index::open(&directory)?.ingest_archive(&archive, &extract_to, &collection)?;
                output(writer, format, &report, |out| {
                    writeln!(
                        out,
                        "{} indexed, {} unchanged, {} skipped, {} failed in {}",
                        report.images.indexed,
                        report.images.unchanged,
                        report.images.skipped,
                        report.images.failed,
                        report.extracted_directory.display()
                    )
                })?;
                for error in &report.images.errors {
                    eprintln!("{}: {}", error.path.display(), error.message);
                }
                return Ok(if report.images.failed > 0 { 2 } else { 0 });
            }
            IndexCommand::Add {
                path,
                manifest,
                persistent_job,
                cancel_file,
                collection,
                recursive,
                regions,
                video,
                ffmpeg_dir,
                title,
                season,
                episode,
                edition,
                frame_interval_seconds,
                encoder,
            } => {
                if let Some(manifest) = manifest {
                    let mut index = Index::open(&directory)?;
                    if persistent_job {
                        let job = index.create_ingest_job(&manifest, &collection, recursive)?;
                        return jobs::execute(
                            &mut index,
                            job.id,
                            false,
                            cancel_file.as_deref(),
                            format,
                            writer,
                        );
                    }
                    return batch::run(
                        &manifest,
                        cancel_file.as_deref(),
                        format,
                        writer,
                        |item: batch::IngestItem, base| {
                            let path = batch::resolve_path(base, &item.path)?;
                            let collection = item.collection.as_deref().unwrap_or(&collection);
                            let report = index.ingest(
                                &path,
                                collection,
                                item.recursive.unwrap_or(recursive),
                            )?;
                            let partial = report.failed > 0;
                            Ok((report, partial))
                        },
                    );
                }
                let path = path.expect("clap requires a path when no manifest is supplied");
                if regions && !cfg!(feature = "regions") {
                    return Err(CliError::Capability(
                        "regional indexing requires an OpenLens build with --features regions"
                            .into(),
                    ));
                }
                if video {
                    let tools = VideoTools::locate(ffmpeg_dir.as_deref())
                        .map_err(|error| CliError::Capability(error.to_string()))?;
                    let report = Index::open(&directory)?.ingest_video_with_labels(
                        &path,
                        &collection,
                        title.as_deref(),
                        frame_interval_seconds.unwrap_or(1),
                        &tools,
                        &VideoLabels {
                            season,
                            episode,
                            edition,
                        },
                    )?;
                    output(writer, format, &report, |out| {
                        let action = if report.changed {
                            "Indexed"
                        } else {
                            "Already indexed"
                        };
                        writeln!(
                            out,
                            "{action} {} frames from {}",
                            report.frame_count,
                            path.display()
                        )
                    })?;
                    return Ok(0);
                }
                let report = if encoder.model.is_some() {
                    #[cfg(feature = "onnx")]
                    {
                        let mut model = encoder.open(&directory)?;
                        let mut index = Index::open(&directory)?;
                        #[cfg(feature = "regions")]
                        let report = if regions {
                            index.ingest_vectors_and_regions(
                                &path,
                                &collection,
                                recursive,
                                &mut model,
                            )?
                        } else {
                            index.ingest_vectors(&path, &collection, recursive, &mut model)?
                        };
                        #[cfg(not(feature = "regions"))]
                        let report =
                            index.ingest_vectors(&path, &collection, recursive, &mut model)?;
                        report
                    }
                    #[cfg(not(feature = "onnx"))]
                    return Err(CliError::Capability(
                        "vector indexing requires an OpenLens build with --features onnx".into(),
                    ));
                } else if regions {
                    #[cfg(feature = "regions")]
                    {
                        Index::open(&directory)?.ingest_regions(&path, &collection, recursive)?
                    }
                    #[cfg(not(feature = "regions"))]
                    unreachable!("regional builds are checked before ingestion");
                } else {
                    Index::open(&directory)?.ingest(&path, &collection, recursive)?
                };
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
            IndexCommand::BuildAnn {
                collection,
                model,
                revision,
            } => {
                #[cfg(feature = "ann")]
                {
                    let manifest =
                        openlens_core::models::ModelRegistry::new(&directory.join("models"))
                            .verify(&model, &revision)?;
                    let report = Index::open(&directory)?.build_ann(&collection, &manifest)?;
                    output(writer, format, &report, |out| {
                        writeln!(
                            out,
                            "Published {} ANN nodes for {} at generation {}",
                            report.nodes, report.collection, report.generation
                        )
                    })?;
                }
                #[cfg(not(feature = "ann"))]
                {
                    let _ = (collection, model, revision);
                    return Err(CliError::Capability(
                        "ANN indexing requires an OpenLens build with --features ann".into(),
                    ));
                }
            }
            IndexCommand::Remove {
                path,
                collection,
                yes,
            } => {
                if !yes {
                    return Err(CliError::Configuration(
                        "pass --yes to remove the path from the selected collection".into(),
                    ));
                }
                let removed = Index::open(&directory)?.remove_local_path(&path, &collection)?;
                output(writer, format, &removed, |out| {
                    writeln!(
                        out,
                        "Removed {} image and {} video occurrences",
                        removed.images, removed.videos
                    )
                })?;
            }
            IndexCommand::Reconcile {
                directory: root,
                collection,
                yes,
            } => {
                let mut index = if yes {
                    Index::open(&directory)?
                } else {
                    Index::open_read_only(&directory)?
                };
                let report = index.reconcile_local(&root, &collection, yes)?;
                output(writer, format, &report, |out| {
                    for path in &report.missing {
                        writeln!(out, "Missing {}", path.display())?;
                    }
                    if report.applied {
                        writeln!(
                            out,
                            "Removed {} image and {} video occurrences",
                            report.removed.images, report.removed.videos
                        )
                    } else {
                        writeln!(
                            out,
                            "{} missing paths. Use --yes to apply.",
                            report.missing.len()
                        )
                    }
                })?;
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
            IndexCommand::Optimize => {
                Index::open(&directory)?.optimize()?;
                output(
                    writer,
                    format,
                    &serde_json::json!({"optimization": "complete"}),
                    |out| writeln!(out, "SQLite query planner optimization complete"),
                )?;
            }
            IndexCommand::Export { destination } => {
                let report = Index::open_read_only(&directory)?.export_backup(&destination)?;
                output(writer, format, &report, |out| {
                    writeln!(
                        out,
                        "Exported generation {} to {}",
                        report.generation,
                        destination.display()
                    )
                })?;
            }
            IndexCommand::Import { source } => {
                let report = Index::restore_backup(&source, &directory)?;
                output(writer, format, &report, |out| {
                    writeln!(
                        out,
                        "Restored generation {} to {}",
                        report.generation,
                        directory.display()
                    )
                })?;
            }
        },
        Command::Duplicates { collection } => {
            let mut index = Index::open_read_only(&directory)?;
            duplicates::run(&mut index, &collection, writer, format)?;
        }
        Command::Jobs { command } => return jobs::run(command, &directory, format, writer),
        Command::Models { command } => {
            models::run(command, &directory, cli.offline, writer, format)?
        }
        Command::Serve {
            host,
            port,
            web_dir,
            ffmpeg_dir,
        } => {
            #[cfg(feature = "daemon")]
            openlens_daemon::run_with_ffmpeg(
                directory,
                (host, port).into(),
                web_dir,
                ffmpeg_dir.as_deref(),
                |address| eprintln!("OpenLens listening at http://{address}"),
            )?;
            #[cfg(not(feature = "daemon"))]
            {
                let _ = (host, port, web_dir, ffmpeg_dir);
                return Err(CliError::Capability(
                    "serve requires an OpenLens build with --features daemon".into(),
                ));
            }
        }
        Command::Search {
            image,
            additional_images,
            combination,
            batch,
            cancel_file,
            collection,
            intent,
            limit,
            backend,
            ffmpeg_dir,
            encoder,
        } => {
            if ffmpeg_dir.is_some() && !matches!(intent, Intent::Video) {
                return Err(CliError::Configuration(
                    "use --ffmpeg-dir with --intent video".into(),
                ));
            }
            if let Some(batch) = batch {
                batch::batch_intent(intent)?;
                let mut index = Index::open_read_only(&directory)?;
                return batch::run(
                    &batch,
                    cancel_file.as_deref(),
                    format,
                    writer,
                    |item: batch::SearchItem, base| {
                        let path = batch::resolve_path(base, &item.image)?;
                        let collection = item.collection.as_deref().unwrap_or(&collection);
                        let limit = item.limit.unwrap_or(limit);
                        let result = match batch::batch_intent(item.intent.unwrap_or(intent))? {
                            Intent::Exact => index.search_exact(&path, collection, limit)?,
                            Intent::Copy => index.search_copy(&path, collection, limit)?,
                            Intent::Vector
                            | Intent::Instance
                            | Intent::Similar
                            | Intent::Partial
                            | Intent::Movie
                            | Intent::Video => {
                                unreachable!("unsupported batch intent")
                            }
                        };
                        let partial = result.status == openlens_core::SearchStatus::Partial;
                        Ok((result, partial))
                    },
                );
            }
            let image = image.expect("clap requires an image when no batch is supplied");
            if !additional_images.is_empty() {
                let intent = match intent {
                    Intent::Exact => ImageSearchIntent::Exact,
                    Intent::Copy => ImageSearchIntent::Copy,
                    _ => {
                        return Err(CliError::Configuration(
                            "multi-image search supports the exact and copy intents".into(),
                        ));
                    }
                };
                let combination = match combination.unwrap_or(Combination::Union) {
                    Combination::Union => QueryCombination::Union,
                    Combination::Intersection => QueryCombination::Intersection,
                };
                let mut paths = vec![image];
                paths.extend(additional_images);
                let result = Index::open_read_only(&directory)?.search_multiple_images(
                    &paths,
                    &collection,
                    limit,
                    intent,
                    combination,
                )?;
                output(writer, format, &result, |out| {
                    if result.groups.is_empty() {
                        return writeln!(out, "No grouped matches in {}", result.collection);
                    }
                    for group in &result.groups {
                        writeln!(
                            out,
                            "{}  {}/{} queries, {} exact, {}",
                            group.asset_id,
                            group.evidence.len(),
                            result.query_count,
                            group.exact_queries,
                            group.verification
                        )?;
                    }
                    Ok(())
                })?;
                return Ok(0);
            }
            if matches!(intent, Intent::Partial) {
                if backend.is_some() || encoder.model.is_some() {
                    return Err(CliError::Configuration(
                        "use vector, instance, similar, or copy intent for encoder-backed search"
                            .into(),
                    ));
                }
                #[cfg(feature = "regions")]
                {
                    let result = Index::open_read_only(&directory)?.search_regions(
                        &image,
                        &collection,
                        limit,
                    )?;
                    output(writer, format, &result, |out| {
                        writeln!(
                            out,
                            "{} regional matches in {} ({} candidates checked)",
                            result.matches.len(),
                            result.collection,
                            result.candidate_count
                        )?;
                        if result.status == "regional_index_missing" {
                            writeln!(
                                out,
                                "Run index add with --regions to populate this collection"
                            )?;
                        }
                        if result.status == "insufficient_detail" {
                            writeln!(out, "The query has too few local features")?;
                        }
                        for candidate in &result.matches {
                            writeln!(
                                out,
                                "  {} inliers, {:.2} px reprojection error  {}",
                                candidate.alignment.inliers,
                                candidate.alignment.reprojection_rmse_px,
                                candidate.example_path
                            )?;
                        }
                        Ok(())
                    })?;
                    return Ok(0);
                }
                #[cfg(not(feature = "regions"))]
                return Err(CliError::Capability(
                    "partial search requires an OpenLens build with --features regions".into(),
                ));
            }
            let hybrid = matches!(intent, Intent::Copy) && encoder.model.is_some();
            if matches!(intent, Intent::Vector | Intent::Instance | Intent::Similar) || hybrid {
                #[cfg(feature = "onnx")]
                {
                    use openlens_core::{VectorBackend, VisualIntent};

                    let backend = match backend.unwrap_or(VectorSearchBackend::Exact) {
                        VectorSearchBackend::Exact => VectorBackend::Exact,
                        VectorSearchBackend::Ann if cfg!(feature = "ann") => VectorBackend::Ann,
                        VectorSearchBackend::Ann => {
                            return Err(CliError::Capability(
                                "ANN search requires an OpenLens build with --features ann".into(),
                            ));
                        }
                    };
                    let mut model = encoder.open(&directory)?;
                    let mut index = Index::open_read_only(&directory)?;
                    if hybrid {
                        let result = index.search_hybrid_copy(
                            &image,
                            &collection,
                            limit,
                            &mut model,
                            backend,
                        )?;
                        output(writer, format, &result, |out| {
                            writeln!(
                                out,
                                "{} exact matches and {} unverified copy candidates in {}",
                                result.matches.len(),
                                result.related.len(),
                                result.collection,
                            )?;
                            for hit in &result.matches {
                                for occurrence in &hit.occurrences {
                                    writeln!(out, "  {} (exact)", occurrence.path)?;
                                }
                            }
                            for hit in &result.related {
                                writeln!(out, "  {:.6}  {}", hit.rank_score, hit.example_path)?;
                            }
                            for reason in &result.degraded_capabilities {
                                writeln!(out, "Partial search: {reason}")?;
                            }
                            Ok(())
                        })?;
                        return Ok(0);
                    }
                    let visual = match intent {
                        Intent::Instance => Some((VisualIntent::Instance, "instance candidates")),
                        Intent::Similar => Some((VisualIntent::Similar, "related images")),
                        _ => None,
                    };
                    if let Some((intent, label)) = visual {
                        let result = index.search_visual(
                            &image,
                            &collection,
                            limit,
                            &mut model,
                            backend,
                            intent,
                        )?;
                        output(writer, format, &result, |out| {
                            write_vector_candidates(out, &result.ranking, label)
                        })?;
                        return Ok(0);
                    }

                    let result = index.search_vectors_with(
                        &image,
                        &collection,
                        limit,
                        &mut model,
                        backend,
                    )?;
                    output(writer, format, &result, |out| {
                        write_vector_candidates(out, &result, "vector candidates")
                    })?;
                    return Ok(0);
                }
                #[cfg(not(feature = "onnx"))]
                return Err(CliError::Capability(
                    "model-assisted search requires an OpenLens build with --features onnx".into(),
                ));
            }
            if backend.is_some() {
                return Err(CliError::Configuration(
                    "select vector, instance, similar, or copy intent with --model when using --backend".into(),
                ));
            }
            if encoder.model.is_some() {
                return Err(CliError::Configuration(
                    "select vector, instance, similar, or copy intent when using --model".into(),
                ));
            }
            let mut index = Index::open_read_only(&directory)?;
            if matches!(intent, Intent::Video) {
                let tools = VideoTools::locate(ffmpeg_dir.as_deref())?;
                let result = index.search_video_clip(&image, &collection, limit, &tools)?;
                output(writer, format, &result, |out| {
                    if result.matches.is_empty() {
                        let message = if result.status == openlens_core::SearchStatus::Partial {
                            "Limited aligned frame evidence"
                        } else {
                            "No matching video segment"
                        };
                        return writeln!(out, "{message} in {}", result.collection);
                    }
                    for hit in &result.matches {
                        writeln!(
                            out,
                            "{}{}  {:.3} to {:.3}s  {} aligned frames  {}",
                            hit.title,
                            hit.labels,
                            hit.timestamp_start_seconds,
                            hit.timestamp_end_seconds,
                            hit.matched_frames,
                            hit.path
                        )?;
                        if hit.reference_seconds_per_query_second != 1.0 {
                            writeln!(
                                out,
                                "  {:.3} indexed seconds per query second",
                                hit.reference_seconds_per_query_second
                            )?;
                        }
                    }
                    Ok(())
                })?;
                return Ok(0);
            }

            if matches!(intent, Intent::Movie) {
                let result = index.search_movie(&image, &collection, limit)?;
                output(writer, format, &result, |out| {
                    if result.matches.is_empty() && result.related.is_empty() {
                        writeln!(out, "No matching video frame in {}", result.collection)?;
                    }
                    for hit in &result.matches {
                        writeln!(
                            out,
                            "{:.3}s  {}{} ({})",
                            hit.timestamp_seconds, hit.title, hit.labels, hit.path
                        )?;
                    }
                    for hit in &result.related {
                        writeln!(
                            out,
                            "{:.3}s  {}{} ({})  Similar frame, unverified",
                            hit.timestamp_seconds, hit.title, hit.labels, hit.path
                        )?;
                    }
                    for capability in &result.degraded_capabilities {
                        let message = match *capability {
                            "video_fingerprints_missing" => {
                                "Re-index older videos to enable similar-frame search."
                            }
                            "video_fingerprint_scan_limit" => {
                                "Reached the frame scan limit. Search a smaller collection for broader coverage."
                            }
                            _ => capability,
                        };
                        writeln!(out, "{message}")?;
                    }
                    Ok(())
                })?;
                return Ok(0);
            }
            let result = match intent {
                Intent::Exact => index.search_exact(&image, &collection, limit)?,
                Intent::Copy => index.search_copy(&image, &collection, limit)?,
                Intent::Partial => unreachable!("partial search returns separately"),
                Intent::Vector | Intent::Instance | Intent::Similar => {
                    unreachable!("vector search returns separately")
                }
                Intent::Movie | Intent::Video => unreachable!("video search returns separately"),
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

#[cfg(feature = "onnx")]
fn write_vector_candidates(
    out: &mut impl Write,
    result: &openlens_core::VectorSearch,
    label: &str,
) -> io::Result<()> {
    writeln!(
        out,
        "{} {label} in {} ({} vectors scanned)",
        result.candidates.len(),
        result.collection,
        result.vectors_scanned
    )?;
    for candidate in &result.candidates {
        writeln!(
            out,
            "  {:.6}  {} (unverified)",
            candidate.score, candidate.example_path
        )?;
    }
    Ok(())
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
