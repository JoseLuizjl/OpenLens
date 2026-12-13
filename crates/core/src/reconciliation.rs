use std::fs;
use std::io::ErrorKind;
use std::path::{Component, MAIN_SEPARATOR, Path, PathBuf};

use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;

use crate::index::{advance, require_collection, schema_version};
use crate::video::VIDEO_SCHEMA_VERSION;
use crate::{Error, Index, Result};

#[derive(Debug, Default, Serialize)]
pub struct RemovedOccurrences {
    pub images: usize,
    pub videos: usize,
}

#[derive(Debug, Serialize)]
pub struct ReconciliationReport {
    pub missing: Vec<PathBuf>,
    pub applied: bool,
    pub removed: RemovedOccurrences,
}

impl Index {
    pub fn remove_local_path(
        &mut self,
        path: &Path,
        collection: &str,
    ) -> Result<RemovedOccurrences> {
        let path = resolve_indexed_path(path)?;
        let path = path_text(&path)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        require_collection(&transaction, collection)?;
        let videos = schema_version(&transaction)? >= VIDEO_SCHEMA_VERSION;
        let mut removed = RemovedOccurrences::default();
        remove_path(&transaction, collection, path, videos, &mut removed)?;
        commit_removal(transaction, &removed)?;
        Ok(removed)
    }

    pub fn reconcile_local(
        &mut self,
        directory: &Path,
        collection: &str,
        apply: bool,
    ) -> Result<ReconciliationReport> {
        let root = canonical_directory(directory)?;
        let mut prefix = path_text(&root)?.to_owned();
        if !prefix.ends_with(MAIN_SEPARATOR) {
            prefix.push(MAIN_SEPARATOR);
        }
        require_collection(&self.connection, collection)?;
        let videos = schema_version(&self.connection)? >= VIDEO_SCHEMA_VERSION;
        let image_paths = "SELECT path FROM occurrences WHERE collection = ?1 AND substr(path, 1, length(?2)) = ?2";
        let video_paths = "SELECT path FROM indexed_videos WHERE collection = ?1 AND substr(path, 1, length(?2)) = ?2";
        let query = if videos {
            format!("{image_paths} UNION {video_paths} ORDER BY path")
        } else {
            format!("{image_paths} ORDER BY path")
        };
        let mut missing = {
            let mut statement = self.connection.prepare(&query)?;
            let mut rows = statement.query(params![collection, prefix])?;
            let mut missing = Vec::new();
            while let Some(row) = rows.next()? {
                let path = PathBuf::from(row.get::<_, String>(0)?);
                if path_is_missing(&root, &path)? {
                    missing.push(path);
                }
            }
            missing
        };
        let mut removed = RemovedOccurrences::default();
        if apply && !missing.is_empty() {
            let transaction = self
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_same_root(directory, &root)?;
            let mut checked = Vec::new();
            for path in missing {
                if path_is_missing(&root, &path)? {
                    remove_path(
                        &transaction,
                        collection,
                        path_text(&path)?,
                        videos,
                        &mut removed,
                    )?;
                    checked.push(path);
                }
            }
            ensure_same_root(directory, &root)?;
            commit_removal(transaction, &removed)?;
            missing = checked;
        } else {
            ensure_same_root(directory, &root)?;
        }
        Ok(ReconciliationReport {
            missing,
            applied: apply,
            removed,
        })
    }
}

pub(crate) fn discard_unreferenced_encoding(
    transaction: &Transaction<'_>,
    byte_hash: &[u8],
) -> Result<()> {
    let pixel_hash: Option<Vec<u8>> = transaction.query_row(
        "DELETE FROM encodings WHERE byte_hash = ?1 AND NOT EXISTS (SELECT 1 FROM occurrences WHERE byte_hash = ?1) RETURNING pixel_hash",
        [byte_hash],
        |row| row.get(0),
    ).optional()?;
    if let Some(pixel_hash) = pixel_hash {
        transaction.execute(
            "DELETE FROM assets WHERE pixel_hash = ?1 AND NOT EXISTS (SELECT 1 FROM encodings WHERE pixel_hash = ?1)",
            [pixel_hash],
        )?;
    }
    Ok(())
}

fn remove_path(
    transaction: &Transaction<'_>,
    collection: &str,
    path: &str,
    videos: bool,
    removed: &mut RemovedOccurrences,
) -> Result<()> {
    let byte_hash: Option<Vec<u8>> = transaction
        .query_row(
            "DELETE FROM occurrences WHERE collection = ?1 AND path = ?2 RETURNING byte_hash",
            params![collection, path],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(byte_hash) = byte_hash {
        removed.images += 1;
        discard_unreferenced_encoding(transaction, &byte_hash)?;
    }
    if videos {
        removed.videos += transaction.execute(
            "DELETE FROM indexed_videos WHERE collection = ?1 AND path = ?2",
            params![collection, path],
        )?;
    }
    Ok(())
}

fn commit_removal(transaction: Transaction<'_>, removed: &RemovedOccurrences) -> Result<()> {
    if removed.images != 0 || removed.videos != 0 {
        advance(&transaction)?;
    }
    transaction.commit()?;
    Ok(())
}

fn resolve_indexed_path(path: &Path) -> Result<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            return fs::canonicalize(path).map_err(|error| Error::io(path, error));
        }
        Ok(metadata) if metadata.is_dir() => {
            return Err(Error::InvalidInput(
                "index remove requires a file path".into(),
            ));
        }
        Ok(_) => {}
        Err(error) if is_missing(&error) => {}
        Err(error) => return Err(Error::io(path, error)),
    }
    let filename = path
        .file_name()
        .ok_or_else(|| Error::InvalidInput("index remove requires a file path".into()))?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(fs::canonicalize(parent)
        .map_err(|error| Error::io(parent, error))?
        .join(filename))
}

fn canonical_directory(path: &Path) -> Result<PathBuf> {
    let metadata = fs::symlink_metadata(path).map_err(|error| Error::io(path, error))?;
    if !metadata.is_dir() {
        return Err(Error::InvalidInput(
            "reconciliation requires a directory".into(),
        ));
    }
    fs::canonicalize(path).map_err(|error| Error::io(path, error))
}

fn ensure_same_root(directory: &Path, expected: &Path) -> Result<()> {
    if canonical_directory(directory)? != expected {
        return Err(Error::InvalidInput(
            "reconciliation directory changed during the scan".into(),
        ));
    }
    Ok(())
}

fn path_is_missing(root: &Path, path: &Path) -> Result<bool> {
    let relative = path.strip_prefix(root).map_err(|_| {
        Error::InvalidIndex("indexed path is outside the reconciliation directory".into())
    })?;
    let mut current = root.to_owned();
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err(Error::InvalidIndex("indexed path is not normalized".into()));
        };
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                let expected_type = if components.peek().is_some() {
                    metadata.is_dir()
                } else {
                    metadata.is_file()
                };
                if !expected_type {
                    return Ok(true);
                }
            }
            Err(error) if is_missing(&error) => return Ok(true),
            Err(error) => return Err(Error::io(&current, error)),
        }
    }
    Ok(false)
}

fn is_missing(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

fn path_text(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| Error::InvalidInput("path must be valid UTF-8".into()))
}
