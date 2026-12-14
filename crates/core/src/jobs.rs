use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, Row, params};
use serde::Serialize;
use serde_json::Value;

use crate::index::{require_collection, schema_version};
use crate::manifest::{IngestItem, Record, read_row, resolve_path};
use crate::{Error, Index, IngestReport, Result};

pub(crate) const INGEST_JOB_SCHEMA_VERSION: i64 = 7;
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
const MAX_REPORT_ROWS: u32 = 1000;

#[derive(Debug, Serialize)]
pub struct IngestJobSummary {
    pub id: i64,
    pub state: String,
    pub rows_done: u32,
    pub failed_rows: u32,
    pub cancel_requested: bool,
    pub updated_at: String,
}

pub struct IngestJobInput {
    pub bytes: Vec<u8>,
    pub base: PathBuf,
    pub collection: String,
    pub recursive: bool,
    pub offset: u32,
    pub rows_done: u32,
}

pub struct IngestJob<'a> {
    index: &'a mut Index,
    id: i64,
    _lease: File,
}

impl Index {
    pub fn create_ingest_job(
        &mut self,
        path: &Path,
        collection: &str,
        recursive: bool,
    ) -> Result<IngestJobSummary> {
        require_collection(&self.connection, collection)?;
        if !fs::metadata(path)
            .map_err(|error| Error::io(path, error))?
            .is_file()
        {
            return Err(Error::InvalidInput(
                "persistent ingest requires a regular manifest file".into(),
            ));
        }
        let base = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let base = fs::canonicalize(base).map_err(|error| Error::io(base, error))?;
        let base = base
            .to_str()
            .ok_or_else(|| Error::InvalidInput("manifest directory must be valid UTF-8".into()))?;
        let mut manifest = Vec::new();
        File::open(path)
            .map_err(|error| Error::io(path, error))?
            .take(MAX_MANIFEST_BYTES + 1)
            .read_to_end(&mut manifest)
            .map_err(|error| Error::io(path, error))?;
        if manifest.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(Error::InvalidInput(
                "persistent ingest manifest exceeds the 16 MiB limit".into(),
            ));
        }
        self.connection.execute(
            "INSERT INTO ingest_jobs (base_path, manifest, collection, recursive)
             VALUES (?1, ?2, ?3, ?4)",
            params![base, manifest, collection, recursive],
        )?;
        self.ingest_job(self.connection.last_insert_rowid())
    }

    pub fn ingest_job(&self, id: i64) -> Result<IngestJobSummary> {
        self.find_ingest_job(id)?
            .ok_or_else(|| Error::InvalidInput(format!("unknown ingest job {id}")))
    }

    pub fn find_ingest_job(&self, id: i64) -> Result<Option<IngestJobSummary>> {
        if schema_version(&self.connection)? < INGEST_JOB_SCHEMA_VERSION {
            return Ok(None);
        }
        let summary = self
            .connection
            .query_row(
                "SELECT id, state, rows_done, failed_rows, cancel_requested, updated_at
                 FROM ingest_jobs WHERE id = ?1",
                [id],
                read_summary,
            )
            .optional()?;
        summary
            .map(|summary| self.observed_job(summary))
            .transpose()
    }

    pub fn ingest_jobs(&self, limit: u32) -> Result<Vec<IngestJobSummary>> {
        validate_report_limit(limit)?;
        if schema_version(&self.connection)? < INGEST_JOB_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let mut statement = self.connection.prepare(
            "SELECT id, state, rows_done, failed_rows, cancel_requested, updated_at
             FROM ingest_jobs ORDER BY id DESC LIMIT ?1",
        )?;
        let summaries = statement
            .query_map([limit], read_summary)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        summaries
            .into_iter()
            .map(|summary| self.observed_job(summary))
            .collect()
    }

    pub fn ingest_job_rows(&self, id: i64, after: u32, limit: u32) -> Result<Vec<Value>> {
        validate_report_limit(limit)?;
        self.ingest_job(id)?;
        let mut statement = self.connection.prepare(
            "SELECT record FROM ingest_job_rows
             WHERE job_id = ?1 AND line > ?2 ORDER BY line LIMIT ?3",
        )?;
        let records =
            statement.query_map(params![id, after, limit], |row| row.get::<_, String>(0))?;
        records
            .map(|record| {
                serde_json::from_str(&record?).map_err(|error| {
                    Error::InvalidIndex(format!("cannot decode a stored ingest result: {error}"))
                })
            })
            .collect()
    }

    pub fn cancel_ingest_job(&mut self, id: i64) -> Result<IngestJobSummary> {
        self.connection.execute(
            "UPDATE ingest_jobs SET cancel_requested = 1,
                 state = CASE WHEN state = 'pending' THEN 'cancelled' ELSE state END,
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE id = ?1 AND state <> 'finished'",
            [id],
        )?;
        self.ingest_job(id)
    }

    pub fn begin_ingest_job(
        &mut self,
        id: i64,
        resume: bool,
    ) -> Result<(IngestJob<'_>, IngestJobInput)> {
        self.ingest_job(id)?;
        let lock_path = self.job_lock_path(id);
        let lease = job_lease(&lock_path, id)?;
        let snapshot = self.connection.transaction()?;
        let changed = snapshot.execute(
            "UPDATE ingest_jobs SET state = 'running',
                 cancel_requested = CASE WHEN ?2 THEN 0 ELSE cancel_requested END,
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE id = ?1 AND state <> 'finished'",
            params![id, resume],
        )?;
        if changed == 0 {
            return Err(Error::InvalidInput(format!(
                "ingest job {id} is already finished"
            )));
        }
        let input = snapshot.query_row(
            "SELECT manifest, base_path, collection, recursive, byte_offset, rows_done
             FROM ingest_jobs WHERE id = ?1",
            [id],
            |row| {
                Ok(IngestJobInput {
                    bytes: row.get(0)?,
                    base: PathBuf::from(row.get::<_, String>(1)?),
                    collection: row.get(2)?,
                    recursive: row.get(3)?,
                    offset: row.get(4)?,
                    rows_done: row.get(5)?,
                })
            },
        )?;
        snapshot.commit()?;
        Ok((
            IngestJob {
                index: self,
                id,
                _lease: lease,
            },
            input,
        ))
    }

    fn job_lock_path(&self, id: i64) -> PathBuf {
        self.directory.join(format!("ingest-job-{id}.lock"))
    }

    fn observed_job(&self, mut summary: IngestJobSummary) -> Result<IngestJobSummary> {
        if summary.state == "running" && !lease_active(&self.job_lock_path(summary.id))? {
            summary.state = "interrupted".into();
        }
        Ok(summary)
    }
}

impl IngestJob<'_> {
    pub fn process_saved<E: From<Error>>(
        self,
        saved: IngestJobInput,
        cancellation_requested: impl FnMut() -> std::result::Result<bool, E>,
        emit: impl FnMut(&Record<IngestReport>) -> std::result::Result<(), E>,
    ) -> std::result::Result<IngestJobSummary, E> {
        self.process_saved_with_path_check(saved, |_| Ok(()), cancellation_requested, emit)
    }

    /// Apply a caller's path policy before ingesting each resolved manifest row.
    pub fn process_saved_with_path_check<E: From<Error>>(
        mut self,
        saved: IngestJobInput,
        mut validate_path: impl FnMut(&Path) -> Result<()>,
        mut cancellation_requested: impl FnMut() -> std::result::Result<bool, E>,
        mut emit: impl FnMut(&Record<IngestReport>) -> std::result::Result<(), E>,
    ) -> std::result::Result<IngestJobSummary, E> {
        let mut reader = Cursor::new(saved.bytes);
        reader.set_position(u64::from(saved.offset));
        let mut line = saved.rows_done;
        let mut buffer = Vec::new();
        let cancelled = loop {
            if self.cancellation_requested()? || cancellation_requested()? {
                break true;
            }
            let row = read_row::<IngestItem>(&mut reader, &mut buffer).map_err(|error| {
                Error::InvalidIndex(format!(
                    "cannot read saved manifest for job {}: {error}",
                    self.id
                ))
            })?;
            let Some(row) = row else { break false };
            line += 1;
            let result = row.and_then(|item| {
                let result = (|| {
                    let path = resolve_path(&saved.base, &item.path)?;
                    validate_path(&path)?;
                    let collection = item.collection.as_deref().unwrap_or(&saved.collection);
                    self.ingest(&path, collection, item.recursive.unwrap_or(saved.recursive))
                })();
                result
                    .map(|report| {
                        let partial = report.failed > 0;
                        (report, partial)
                    })
                    .map_err(|error| error.to_string())
            });
            let record = Record::from_result(u64::from(line), result);
            let encoded = serde_json::to_string(&record).map_err(|error| {
                Error::InvalidIndex(format!("cannot encode an ingest result: {error}"))
            })?;
            let offset = u32::try_from(reader.position()).map_err(|_| {
                Error::InvalidIndex("saved manifest position exceeds its limit".into())
            })?;
            self.checkpoint(line, offset, &encoded, record.failed())?;
            emit(&record)?;
        };
        Ok(self.finish(cancelled)?)
    }

    pub fn cancellation_requested(&self) -> Result<bool> {
        Ok(self.index.connection.query_row(
            "SELECT cancel_requested FROM ingest_jobs WHERE id = ?1",
            [self.id],
            |row| row.get(0),
        )?)
    }

    pub fn ingest(
        &mut self,
        path: &Path,
        collection: &str,
        recursive: bool,
    ) -> Result<IngestReport> {
        self.index.ingest(path, collection, recursive)
    }

    pub fn checkpoint(&mut self, line: u32, offset: u32, record: &str, failed: bool) -> Result<()> {
        let commit = self.index.connection.transaction()?;
        let changed = commit.execute(
            "UPDATE ingest_jobs
             SET byte_offset = ?2, rows_done = ?3, failed_rows = failed_rows + ?4,
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE id = ?1 AND state = 'running' AND rows_done + 1 = ?3 AND byte_offset < ?2",
            params![self.id, offset, line, failed],
        )?;
        if changed != 1 {
            return Err(Error::InvalidIndex(
                "ingest checkpoint is out of sequence".into(),
            ));
        }
        commit.execute(
            "INSERT INTO ingest_job_rows (job_id, line, record) VALUES (?1, ?2, ?3)",
            params![self.id, line, record],
        )?;
        commit.commit()?;
        Ok(())
    }

    pub fn finish(self, cancelled: bool) -> Result<IngestJobSummary> {
        let changed = self.index.connection.execute(
            "UPDATE ingest_jobs SET
                 state = CASE WHEN ?2 OR cancel_requested THEN 'cancelled' ELSE 'finished' END,
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE id = ?1 AND state = 'running'
                 AND (?2 OR cancel_requested OR byte_offset = length(manifest))",
            params![self.id, cancelled],
        )?;
        if changed != 1 {
            return Err(Error::InvalidIndex(
                "ingest job still has unprocessed rows".into(),
            ));
        }
        self.index.ingest_job(self.id)
    }
}

fn job_lease(path: &Path, id: i64) -> Result<File> {
    let lease = open_lease(path, true)?.expect("create acquires a lease handle");
    match lease.try_lock() {
        Ok(()) => Ok(lease),
        Err(TryLockError::WouldBlock) => Err(Error::InvalidInput(format!(
            "ingest job {id} is already running"
        ))),
        Err(TryLockError::Error(error)) => Err(Error::io(path, error)),
    }
}

fn lease_active(path: &Path) -> Result<bool> {
    let Some(lease) = open_lease(path, false)? else {
        return Ok(false);
    };
    match lease.try_lock() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(Error::io(path, error)),
    }
}

fn open_lease(path: &Path, create: bool) -> Result<Option<File>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(Error::InvalidIndex(
                "ingest lease must be a regular file".into(),
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(Error::io(path, error)),
    }
    let lease = OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .open(path);
    match lease {
        Ok(lease) => Ok(Some(lease)),
        Err(error) if !create && error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::io(path, error)),
    }
}

fn read_summary(row: &Row<'_>) -> rusqlite::Result<IngestJobSummary> {
    Ok(IngestJobSummary {
        id: row.get(0)?,
        state: row.get(1)?,
        rows_done: row.get(2)?,
        failed_rows: row.get(3)?,
        cancel_requested: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

fn validate_report_limit(limit: u32) -> Result<()> {
    if !(1..=MAX_REPORT_ROWS).contains(&limit) {
        return Err(Error::InvalidInput(format!(
            "job report limit must be between 1 and {MAX_REPORT_ROWS}"
        )));
    }
    Ok(())
}
