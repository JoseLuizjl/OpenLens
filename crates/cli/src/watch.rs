use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use clap::Args;
use openlens_core::{Index, IngestReport, RemovedOccurrences};
use serde::Serialize;

use crate::{CliError, Format, batch::cancellation_requested, output};

#[derive(Args)]
pub(crate) struct WatchArgs {
    directory: PathBuf,
    #[arg(long, default_value = "default")]
    collection: String,
    /// Delay in seconds between recursive scans.
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..=3600))]
    interval_seconds: u64,
    /// Remove missing observations from this collection's index.
    #[arg(long)]
    prune_missing: bool,
    /// Stop after the current scan when this file exists.
    #[arg(long)]
    cancel_file: Option<PathBuf>,
}

#[derive(Serialize)]
struct ScanReport {
    ingest: IngestReport,
    removed: Option<RemovedOccurrences>,
}

pub(crate) fn run(
    args: WatchArgs,
    index_directory: &Path,
    format: Format,
    writer: &mut impl Write,
) -> Result<u8, CliError> {
    if matches!(format, Format::Json) {
        return Err(CliError::Configuration(
            "index watch uses --format human or --format jsonl".into(),
        ));
    }
    let marker = args.cancel_file.as_deref();
    if cancellation_requested(marker)? {
        return Ok(130);
    }
    let root = watch_root(&args.directory)?;
    let mut index = Index::open(index_directory)?;
    let interval = Duration::from_secs(args.interval_seconds);
    loop {
        if watch_root(&args.directory)? != root {
            return Err(CliError::Configuration("watch directory changed".into()));
        }
        let ingest = index.ingest(&root, &args.collection, true)?;
        let removed = if args.prune_missing && ingest.failed == 0 {
            Some(
                index
                    .reconcile_local(&root, &args.collection, true)?
                    .removed,
            )
        } else {
            None
        };
        let report = ScanReport { ingest, removed };
        output(writer, format, &report, |out| {
            write!(
                out,
                "{} indexed, {} unchanged, {} skipped, {} failed",
                report.ingest.indexed,
                report.ingest.unchanged,
                report.ingest.skipped,
                report.ingest.failed
            )?;
            if let Some(removed) = &report.removed {
                write!(
                    out,
                    ", {} image and {} video observations removed",
                    removed.images, removed.videos
                )?;
            }
            writeln!(out)
        })?;
        writer.flush()?;
        if matches!(format, Format::Human) {
            for failure in &report.ingest.errors {
                eprintln!("{}: {}", failure.path.display(), failure.message);
            }
        }

        let deadline = Instant::now() + interval;
        loop {
            if cancellation_requested(marker)? {
                return Ok(130);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            thread::sleep(remaining.min(Duration::from_millis(250)));
        }
    }
}

fn watch_root(path: &Path) -> Result<PathBuf, CliError> {
    let directory_error = |source| openlens_core::Error::Io {
        path: path.to_owned(),
        source,
    };
    let metadata = fs::symlink_metadata(path).map_err(directory_error)?;
    if !metadata.is_dir() {
        return Err(CliError::Configuration(
            "index watch requires a local directory".into(),
        ));
    }
    Ok(fs::canonicalize(path).map_err(directory_error)?)
}
