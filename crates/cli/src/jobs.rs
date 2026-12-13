use std::io::Write;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use openlens_core::{Index, IngestJobSummary};

use crate::batch;
use crate::{CliError, Format, output};

#[derive(Subcommand)]
pub(crate) enum JobCommand {
    /// List persistent ingest jobs.
    List {
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Request cancellation before the next manifest row.
    Cancel { id: i64 },
    /// Resume processing the saved manifest.
    Resume {
        id: i64,
        #[arg(long)]
        cancel_file: Option<PathBuf>,
    },
    /// Read the results already committed for an ingest job.
    Results {
        id: i64,
        /// Return rows after this line number.
        #[arg(long, default_value_t = 0)]
        after: u32,
        #[arg(long, default_value_t = 100)]
        limit: u32,
    },
}

pub(crate) fn run(
    command: JobCommand,
    directory: &Path,
    format: Format,
    writer: &mut impl Write,
) -> Result<u8, CliError> {
    let mut index = Index::open(directory)?;
    match command {
        JobCommand::List { limit } => {
            let jobs = index.ingest_jobs(limit)?;
            output(writer, format, &jobs, |out| {
                if jobs.is_empty() {
                    return writeln!(out, "No ingest jobs");
                }
                for job in &jobs {
                    write_summary(out, job)?;
                }
                Ok(())
            })?;
        }
        JobCommand::Cancel { id } => {
            let job = index.cancel_ingest_job(id)?;
            output(writer, format, &job, |out| write_summary(out, &job))?;
        }
        JobCommand::Resume { id, cancel_file } => {
            return execute(&mut index, id, true, cancel_file.as_deref(), format, writer);
        }
        JobCommand::Results { id, after, limit } => {
            let rows = index.ingest_job_rows(id, after, limit)?;
            if matches!(format, Format::Jsonl) {
                for row in rows {
                    serde_json::to_writer(&mut *writer, &row)?;
                    writeln!(writer)?;
                }
            } else {
                output(writer, format, &rows, |out| {
                    for row in &rows {
                        write!(
                            out,
                            "Line {}: {}",
                            row["line"],
                            row["status"].as_str().unwrap_or("unknown")
                        )?;
                        if let Some(error) = row["error"].as_str() {
                            write!(out, " ({error})")?;
                        }
                        writeln!(out)?;
                    }
                    Ok(())
                })?;
            }
        }
    }
    Ok(0)
}

pub(crate) fn execute(
    index: &mut Index,
    id: i64,
    resume: bool,
    cancel_file: Option<&Path>,
    format: Format,
    writer: &mut impl Write,
) -> Result<u8, CliError> {
    let (job, saved) = index.begin_ingest_job(id, resume)?;
    let mut emitted = false;
    eprintln!("Ingest job {id}");
    if matches!(format, Format::Json) {
        writeln!(writer, "[")?;
    }

    let summary = job.process_saved(
        saved,
        || batch::cancellation_requested(cancel_file),
        |record| {
            batch::write_record(writer, format, record, emitted)?;
            emitted = true;
            Ok(())
        },
    )?;
    if matches!(format, Format::Json) {
        writeln!(writer, "\n]")?;
    }
    write_summary(&mut std::io::stderr().lock(), &summary)?;
    if summary.state == "cancelled" {
        return Ok(130);
    }
    Ok(u8::from(summary.failed_rows != 0) * 2)
}

fn write_summary(out: &mut impl Write, summary: &IngestJobSummary) -> std::io::Result<()> {
    let cancellation = if summary.cancel_requested && summary.state == "running" {
        " (cancellation requested)"
    } else {
        ""
    };
    writeln!(
        out,
        "Job {} {}{} after {} rows ({} with errors)",
        summary.id, summary.state, cancellation, summary.rows_done, summary.failed_rows
    )
}
