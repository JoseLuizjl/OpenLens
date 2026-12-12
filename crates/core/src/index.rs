use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, params};
use serde::Serialize;
use walkdir::WalkDir;

use crate::media::{Fingerprints, fingerprint_file};
use crate::{Error, Result};

const DATABASE_NAME: &str = "openlens.sqlite3";
const APPLICATION_ID: i64 = 0x4F4C454E;
const SCHEMA_VERSION: i64 = 1;
const MAX_FAILURE_DETAILS: usize = 50;

pub struct Index {
    pub(crate) connection: Connection,
}

#[derive(Debug, Default, Serialize)]
pub struct IngestReport {
    pub indexed: u64,
    pub unchanged: u64,
    pub skipped: u64,
    pub failed: u64,
    pub errors: Vec<IngestFailure>,
}

#[derive(Debug, Serialize)]
pub struct IngestFailure {
    pub path: PathBuf,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct IndexStats {
    pub schema_version: i64,
    pub generation: i64,
    pub collections: i64,
    pub assets: i64,
    pub encodings: i64,
    pub occurrences: i64,
}

impl Index {
    pub fn initialize(directory: &Path) -> Result<Self> {
        fs::create_dir_all(directory).map_err(|error| Error::io(directory, error))?;
        let mut index = Self::connect(
            directory,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        let transaction = index
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (application, version) = identity(&transaction)?;
        if application == 0 && version == 0 {
            let objects =
                transaction.query_row("SELECT COUNT(*) FROM sqlite_schema", [], |row| {
                    row.get::<_, i64>(0)
                })?;
            if objects != 0 {
                return Err(Error::InvalidIndex(
                    "directory contains an unrelated SQLite database".into(),
                ));
            }
            transaction.execute_batch(include_str!("schema.sql"))?;
            transaction.pragma_update(None, "application_id", APPLICATION_ID)?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        } else {
            validate_identity(application, version)?;
        }
        transaction.commit()?;
        index
            .connection
            .pragma_update(None, "journal_mode", "WAL")?;
        Ok(index)
    }

    pub fn open(directory: &Path) -> Result<Self> {
        Self::open_existing(directory, OpenFlags::SQLITE_OPEN_READ_WRITE)
    }

    pub fn open_read_only(directory: &Path) -> Result<Self> {
        Self::open_existing(directory, OpenFlags::SQLITE_OPEN_READ_ONLY)
    }

    fn open_existing(directory: &Path, flags: OpenFlags) -> Result<Self> {
        let index = Self::connect(directory, flags)?;
        let (application, version) = identity(&index.connection)?;
        validate_identity(application, version)?;
        Ok(index)
    }

    fn connect(directory: &Path, flags: OpenFlags) -> Result<Self> {
        // Resolve directory aliases such as macOS /var while still rejecting a linked database file.
        let resolved = fs::canonicalize(directory).map_err(|error| {
            Error::InvalidIndex(format!(
                "cannot resolve index directory {}: {error}",
                directory.display()
            ))
        })?;
        let path = resolved.join(DATABASE_NAME);
        let connection =
            Connection::open_with_flags(&path, flags.union(OpenFlags::SQLITE_OPEN_NOFOLLOW))?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "foreign_keys", true)?;
        Ok(Self { connection })
    }

    pub fn create_collection(&mut self, name: &str) -> Result<bool> {
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(Error::InvalidInput(
                "collection names must contain 1–64 ASCII letters, digits, hyphens, or underscores"
                    .into(),
            ));
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let inserted = transaction.execute(
            "INSERT INTO collections (name) VALUES (?1) ON CONFLICT DO NOTHING",
            [name],
        )? != 0;
        if inserted {
            advance(&transaction)?;
        }
        transaction.commit()?;
        Ok(inserted)
    }

    pub fn collections(&self) -> Result<Vec<String>> {
        let mut statement = self
            .connection
            .prepare("SELECT name FROM collections ORDER BY name")?;
        let names = statement.query_map([], |row| row.get(0))?;
        Ok(names.collect::<rusqlite::Result<_>>()?)
    }

    pub fn ingest(
        &mut self,
        path: &Path,
        collection: &str,
        recursive: bool,
    ) -> Result<IngestReport> {
        require_collection(&self.connection, collection)?;
        let metadata = fs::symlink_metadata(path).map_err(|error| Error::io(path, error))?;
        if !metadata.is_file() && !metadata.is_dir() {
            return Err(Error::InvalidInput(
                "ingest requires a regular file or directory".into(),
            ));
        }
        let root = fs::canonicalize(path).map_err(|error| Error::io(path, error))?;
        let mut report = IngestReport::default();
        if metadata.is_file() {
            self.ingest_file(&root, collection, &mut report)?;
            return Ok(report);
        }

        let max_depth = if recursive { usize::MAX } else { 1 };
        let entries = WalkDir::new(&root)
            .follow_root_links(false)
            .follow_links(false)
            .min_depth(1)
            .max_depth(max_depth)
            .sort_by_file_name();
        for entry in entries {
            match entry {
                Ok(entry) if entry.file_type().is_file() && has_image_extension(entry.path()) => {
                    match fs::canonicalize(entry.path()) {
                        Ok(path) if path.starts_with(&root) => {
                            self.ingest_file(&path, collection, &mut report)?
                        }
                        Ok(_) => report.failure(
                            entry.path(),
                            "file resolves outside the ingest directory".into(),
                        ),
                        Err(error) => report.failure(entry.path(), error.to_string()),
                    }
                }
                Ok(entry) if !entry.file_type().is_dir() => report.skipped += 1,
                Ok(_) => {}
                Err(error) => report.failure(error.path().unwrap_or(&root), error.to_string()),
            }
        }
        Ok(report)
    }

    fn ingest_file(
        &mut self,
        path: &Path,
        collection: &str,
        report: &mut IngestReport,
    ) -> Result<()> {
        let Some(path_string) = path.to_str() else {
            report.failure(path, "file path is not valid Unicode".into());
            return Ok(());
        };
        match fingerprint_file(path) {
            Ok(fingerprints) => {
                if self.store(collection, path_string, &fingerprints)? {
                    report.indexed += 1;
                } else {
                    report.unchanged += 1;
                }
            }
            Err(error) => report.failure(path, error.to_string()),
        }
        Ok(())
    }

    fn store(&mut self, collection: &str, path: &str, key: &Fingerprints) -> Result<bool> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let byte_hash = key.bytes.as_bytes().as_slice();
        let pixel_hash = key.pixels.as_bytes().as_slice();
        let previous: Option<Vec<u8>> = transaction.query_row(
            "SELECT (SELECT byte_hash FROM occurrences WHERE collection = ?1 AND path = ?2)",
            params![collection, path],
            |row| row.get(0),
        )?;
        if previous.as_deref() == Some(byte_hash) {
            return Ok(false);
        }
        transaction.execute(
            "INSERT INTO assets VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
            params![pixel_hash, key.width, key.height],
        )?;
        transaction.execute(
            "INSERT INTO encodings VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
            params![byte_hash, pixel_hash, key.size],
        )?;
        transaction.execute(
            "INSERT INTO occurrences (collection, path, byte_hash) VALUES (?1, ?2, ?3)
             ON CONFLICT (collection, path) DO UPDATE SET byte_hash = excluded.byte_hash, observed_at = excluded.observed_at",
            params![collection, path, byte_hash],
        )?;
        if let Some(previous) = previous {
            use rusqlite::OptionalExtension;

            let old_asset: Option<Vec<u8>> = transaction.query_row(
                "DELETE FROM encodings WHERE byte_hash = ?1 AND NOT EXISTS (SELECT 1 FROM occurrences WHERE byte_hash = ?1) RETURNING pixel_hash",
                [previous],
                |row| row.get(0),
            ).optional()?;
            if let Some(old_asset) = old_asset {
                transaction.execute(
                    "DELETE FROM assets WHERE pixel_hash = ?1 AND NOT EXISTS (SELECT 1 FROM encodings WHERE pixel_hash = ?1)",
                    [old_asset],
                )?;
            }
        }
        advance(&transaction)?;
        transaction.commit()?;
        Ok(true)
    }

    pub fn stats(&self) -> Result<IndexStats> {
        Ok(self.connection.query_row(
            "SELECT generation, (SELECT count(*) FROM collections), (SELECT count(*) FROM assets),
                    (SELECT count(*) FROM encodings), (SELECT count(*) FROM occurrences) FROM index_state WHERE singleton = 1",
            [],
            |row| Ok(IndexStats { schema_version: SCHEMA_VERSION, generation: row.get(0)?, collections: row.get(1)?, assets: row.get(2)?, encodings: row.get(3)?, occurrences: row.get(4)? }),
        )?)
    }

    pub fn verify(&self) -> Result<()> {
        let integrity: String =
            self.connection
                .pragma_query_value(None, "integrity_check", |row| row.get(0))?;
        if integrity != "ok" {
            return Err(Error::InvalidIndex(integrity));
        }
        let invalid: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
            [],
            |row| row.get(0),
        )?;
        if invalid {
            return Err(Error::InvalidIndex(
                "index contains inconsistent references".into(),
            ));
        }
        Ok(())
    }
}

impl IngestReport {
    fn failure(&mut self, path: &Path, message: String) {
        self.failed += 1;
        if self.errors.len() < MAX_FAILURE_DETAILS {
            self.errors.push(IngestFailure {
                path: path.into(),
                message,
            });
        }
    }
}

fn identity(connection: &Connection) -> Result<(i64, i64)> {
    let application = connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let version = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    Ok((application, version))
}

fn validate_identity(application: i64, version: i64) -> Result<()> {
    if application != APPLICATION_ID {
        return Err(Error::InvalidIndex(
            "database is not an OpenLens index".into(),
        ));
    }
    if version != SCHEMA_VERSION {
        return Err(Error::InvalidIndex(format!(
            "unsupported OpenLens index schema version {version}"
        )));
    }
    Ok(())
}

pub(crate) fn require_collection(connection: &Connection, name: &str) -> Result<()> {
    let exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM collections WHERE name = ?1)",
        [name],
        |row| row.get(0),
    )?;
    if !exists {
        return Err(Error::InvalidInput(format!("unknown collection: {name}")));
    }
    Ok(())
}

fn advance(transaction: &Transaction<'_>) -> Result<()> {
    transaction.execute(
        "UPDATE index_state SET generation = generation + 1 WHERE singleton = 1",
        [],
    )?;
    Ok(())
}

fn has_image_extension(path: &Path) -> bool {
    const EXTENSIONS: [&str; 6] = ["png", "jpeg", "jpg", "jfif", "webp", "gif"];
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            EXTENSIONS
                .iter()
                .any(|supported| extension.eq_ignore_ascii_case(supported))
        })
}
