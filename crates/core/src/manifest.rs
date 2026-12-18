use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

const MAX_LINE_BYTES: u64 = 64 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IngestItem {
    pub path: PathBuf,
    pub collection: Option<String>,
    pub recursive: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchItem<I> {
    pub image: PathBuf,
    pub collection: Option<String>,
    pub intent: Option<I>,
    pub limit: Option<u32>,
}

#[derive(Serialize)]
pub struct Record<T> {
    pub line: u64,
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl<T> Record<T> {
    pub fn from_result(line: u64, result: Result<(T, bool), String>) -> Self {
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

    pub fn failed(&self) -> bool {
        self.status != "ok"
    }
}

pub fn read_row<I: DeserializeOwned>(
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

pub fn resolve_path(base: &Path, path: &Path) -> crate::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(crate::Error::InvalidInput(
            "manifest paths must not be empty".into(),
        ));
    }
    Ok(base.join(path))
}
