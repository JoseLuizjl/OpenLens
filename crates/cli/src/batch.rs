use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{CliError, Format, Intent};

const MAX_LINE_BYTES: u64 = 64 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SearchItem {
    pub image: PathBuf,
    pub collection: Option<String>,
    pub intent: Option<Intent>,
    pub limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IngestItem {
    pub path: PathBuf,
    pub collection: Option<String>,
    pub recursive: Option<bool>,
}

#[derive(Serialize)]
pub(crate) struct Record<T> {
    line: u64,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl<T> Record<T> {
    pub(crate) fn from_result(line: u64, result: Result<(T, bool), String>) -> Self {
        match result {
            Ok((result, partial)) => Self {
                line,
                status: if partial { "partial" } else { "ok" },
                result: Some(result),
                error: None,
            },
            Err(error) => Self {
                line,
                status: "error",
                result: None,
                error: Some(error),
            },
        }
    }

    pub(crate) fn failed(&self) -> bool {
        self.status != "ok"
    }
}

pub(crate) fn read_row<I: DeserializeOwned>(
    reader: &mut impl BufRead,
    buffer: &mut Vec<u8>,
) -> io::Result<Option<Result<I, String>>> {
    buffer.clear();
    let bytes = reader
        .by_ref()
        .take(MAX_LINE_BYTES + 1)
        .read_until(b'\n', buffer)?;
    if bytes == 0 {
        return Ok(None);
    }
    if bytes as u64 > MAX_LINE_BYTES {
        if buffer.last() != Some(&b'\n') {
            reader.skip_until(b'\n')?;
        }
        return Ok(Some(Err(format!(
            "manifest row exceeds {MAX_LINE_BYTES} bytes"
        ))));
    }
    Ok(Some(
        serde_json::from_slice(buffer).map_err(|error| format!("invalid manifest row: {error}")),
    ))
}

pub(crate) fn cancellation_requested(cancel_file: Option<&Path>) -> Result<bool, CliError> {
    let Some(marker) = cancel_file else {
        return Ok(false);
    };
    marker.try_exists().map_err(|error| {
        CliError::Configuration(format!(
            "cannot check cancellation file {}: {error}",
            marker.display()
        ))
    })
}

pub(crate) fn write_record<T: Serialize>(
    writer: &mut impl Write,
    format: Format,
    record: &Record<T>,
    preceding: bool,
) -> Result<(), CliError> {
    match format {
        Format::Human => {
            write!(writer, "Line {}: {}", record.line, record.status)?;
            if let Some(error) = &record.error {
                write!(writer, " ({error})")?;
            }
        }
        Format::Json => {
            if preceding {
                writeln!(writer, ",")?;
            }
            serde_json::to_writer(&mut *writer, record)?;
            writer.flush()?;
            return Ok(());
        }
        Format::Jsonl => serde_json::to_writer(&mut *writer, record)?,
    }
    writeln!(writer)?;
    writer.flush()?;
    Ok(())
}

pub(crate) fn run<I: DeserializeOwned, O: Serialize>(
    manifest: &Path,
    cancel_file: Option<&Path>,
    format: Format,
    writer: &mut impl Write,
    mut process: impl FnMut(I, &Path) -> Result<(O, bool), openlens_core::Error>,
) -> Result<u8, CliError> {
    let input_error = |source| CliError::Manifest {
        path: manifest.to_path_buf(),
        source,
    };
    let mut reader = BufReader::new(File::open(manifest).map_err(input_error)?);
    let base = manifest.parent().unwrap_or(Path::new(""));
    let mut buffer = Vec::new();
    let mut line = 0;
    let mut failed = 0;
    if matches!(format, Format::Json) {
        writeln!(writer, "[")?;
    }

    let cancelled = loop {
        if cancellation_requested(cancel_file)? {
            break true;
        }
        let Some(row) = read_row::<I>(&mut reader, &mut buffer).map_err(input_error)? else {
            break false;
        };
        line += 1;
        let result = row.and_then(|item| process(item, base).map_err(|error| error.to_string()));
        let record = Record::from_result(line, result);
        failed += u64::from(record.failed());
        write_record(writer, format, &record, line > 1)?;
    };

    if matches!(format, Format::Json) {
        writeln!(writer, "\n]")?;
    }
    let status = if cancelled { "cancelled" } else { "finished" };
    eprintln!("Batch {status} after {line} rows ({failed} with errors)");
    if cancelled {
        return Ok(130);
    }
    Ok(u8::from(failed != 0) * 2)
}

pub(crate) fn resolve_path(base: &Path, path: &Path) -> openlens_core::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(openlens_core::Error::InvalidInput(
            "manifest paths must not be empty".into(),
        ));
    }
    Ok(base.join(path))
}

pub(crate) fn batch_intent(intent: Intent) -> openlens_core::Result<Intent> {
    match intent {
        Intent::Exact | Intent::Copy => Ok(intent),
        Intent::Vector
        | Intent::Instance
        | Intent::Similar
        | Intent::Partial
        | Intent::Movie
        | Intent::Video => Err(openlens_core::Error::InvalidInput(
            "batch intent must be exact or copy".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_preserves_emitted_rows_and_stops_before_the_next_item() {
        let temp = tempfile::tempdir().unwrap();
        let manifest = temp.path().join("rows.jsonl");
        let marker = temp.path().join("cancel");
        std::fs::write(&manifest, b"1\n2\n").unwrap();
        let mut output = Vec::new();
        let result = run(
            &manifest,
            Some(&marker),
            Format::Json,
            &mut output,
            |row: i32, _| {
                File::create(&marker).unwrap();
                Ok((row, false))
            },
        )
        .unwrap();
        assert_eq!(result, 130);
        let rows: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(
            rows,
            serde_json::json!([{"line": 1, "status": "ok", "result": 1}])
        );
    }
}
