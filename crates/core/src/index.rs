use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::Serialize;
use walkdir::WalkDir;

use crate::media::{FingerprintMode, Fingerprints, fingerprint_file};
use crate::reconciliation::discard_unreferenced_encoding;
use crate::regions::{self, RegionalFeatures};
use crate::vectors::{self, VectorWrite};
use crate::{Error, Result};

pub(crate) const DATABASE_NAME: &str = "openlens.sqlite3";
const APPLICATION_ID: i64 = 0x4F4C454E;
const SCHEMA_VERSION: i64 = crate::video::VIDEO_FINGERPRINT_SCHEMA_VERSION;
const MAX_FAILURE_DETAILS: usize = 50;

pub struct Index {
    pub(crate) connection: Connection,
    pub(crate) directory: PathBuf,
}

struct AnalyzedImage<'a> {
    fingerprints: Fingerprints,
    vector: Option<VectorWrite<'a>>,
    regional: Option<RegionalFeatures>,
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

#[derive(Debug, Serialize)]
pub struct CollectionStats {
    pub images: i64,
    pub occurrences: i64,
    pub videos: i64,
    pub video_frames: i64,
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
        } else {
            validate_identity(application, version)?;
        }
        migrate(&transaction, version)?;
        transaction.commit()?;
        index
            .connection
            .pragma_update(None, "journal_mode", "WAL")?;
        Ok(index)
    }

    pub fn open(directory: &Path) -> Result<Self> {
        let mut index = Self::open_existing(directory, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        if schema_version(&index.connection)? < SCHEMA_VERSION {
            let transaction = index
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let version = schema_version(&transaction)?;
            migrate(&transaction, version)?;
            transaction.commit()?;
        }
        Ok(index)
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
        Ok(Self {
            connection,
            directory: resolved,
        })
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

    pub fn collection_stats(&self, name: &str) -> Result<Option<CollectionStats>> {
        let snapshot = self.connection.unchecked_transaction()?;
        let images = snapshot
            .query_row(
                "SELECT (
                            SELECT count(DISTINCT encodings.pixel_hash)
                              FROM occurrences JOIN encodings USING (byte_hash)
                             WHERE collection = ?1
                        ), (
                            SELECT count(*) FROM occurrences WHERE collection = ?1
                        )
                   FROM collections WHERE name = ?1",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((images, occurrences)) = images else {
            return Ok(None);
        };
        let (videos, video_frames) =
            if schema_version(&snapshot)? >= crate::video::VIDEO_SCHEMA_VERSION {
                snapshot.query_row(
                    "SELECT count(*), coalesce(sum(sample_count), 0)
                   FROM indexed_videos WHERE collection = ?1",
                    [name],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?
            } else {
                (0, 0)
            };
        snapshot.commit()?;
        Ok(Some(CollectionStats {
            images,
            occurrences,
            videos,
            video_frames,
        }))
    }

    pub fn ingest(
        &mut self,
        path: &Path,
        collection: &str,
        recursive: bool,
    ) -> Result<IngestReport> {
        self.ingest_images(path, collection, recursive, |path| {
            Ok(AnalyzedImage {
                fingerprints: fingerprint_file(path, FingerprintMode::Index)?,
                vector: None,
                regional: None,
            })
        })
    }

    #[cfg(feature = "onnx")]
    pub fn ingest_vectors(
        &mut self,
        path: &Path,
        collection: &str,
        recursive: bool,
        encoder: &mut crate::inference::OnnxImageEncoder,
    ) -> Result<IngestReport> {
        self.ingest_with_vectors(path, collection, recursive, encoder, |_| Ok(None))
    }

    #[cfg(feature = "regions")]
    pub fn ingest_regions(
        &mut self,
        path: &Path,
        collection: &str,
        recursive: bool,
    ) -> Result<IngestReport> {
        use crate::media::{decode, fingerprint_decoded, read_image_bytes};

        self.connection.pragma_update(None, "synchronous", "FULL")?;
        self.ingest_images(path, collection, recursive, |path| {
            let bytes = read_image_bytes(path)?;
            let image = decode(&bytes)?;
            let regional = regions::extract(&image)?;
            Ok(AnalyzedImage {
                fingerprints: fingerprint_decoded(&bytes, &image, FingerprintMode::Index)?,
                vector: None,
                regional: Some(regional),
            })
        })
    }

    #[cfg(all(feature = "onnx", feature = "regions"))]
    pub fn ingest_vectors_and_regions(
        &mut self,
        path: &Path,
        collection: &str,
        recursive: bool,
        encoder: &mut crate::inference::OnnxImageEncoder,
    ) -> Result<IngestReport> {
        self.ingest_with_vectors(path, collection, recursive, encoder, |image| {
            Ok(Some(regions::extract(image)?))
        })
    }

    #[cfg(feature = "onnx")]
    fn ingest_with_vectors(
        &mut self,
        path: &Path,
        collection: &str,
        recursive: bool,
        encoder: &mut crate::inference::OnnxImageEncoder,
        analyze_regions: impl Fn(&image::DynamicImage) -> Result<Option<RegionalFeatures>>,
    ) -> Result<IngestReport> {
        use crate::media::{decode, fingerprint_decoded, read_image_bytes};

        let space = vectors::VectorSpace::from_manifest(encoder.manifest())?;
        self.connection.pragma_update(None, "synchronous", "FULL")?;
        self.ingest_images(path, collection, recursive, |path| {
            let bytes = read_image_bytes(path)?;
            let image = decode(&bytes)?;
            let values = encoder
                .encode_pixels(&image)
                .map_err(|error| Error::InvalidInput(error.to_string()))?;
            let regional = analyze_regions(&image)?;
            Ok(AnalyzedImage {
                fingerprints: fingerprint_decoded(&bytes, &image, FingerprintMode::Index)?,
                vector: Some(VectorWrite::new(&space, values)?),
                regional,
            })
        })
    }

    fn ingest_images<'a>(
        &mut self,
        path: &Path,
        collection: &str,
        recursive: bool,
        mut analyze: impl FnMut(&Path) -> Result<AnalyzedImage<'a>>,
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
            self.ingest_file(&root, collection, &mut report, &mut analyze)?;
            return Ok(report);
        }

        let rules = crate::ingest_rules::IngestRules::load(&root)?;
        let max_depth = if recursive { usize::MAX } else { 1 };
        let entries = WalkDir::new(&root)
            .follow_root_links(false)
            .follow_links(false)
            .min_depth(1)
            .max_depth(max_depth)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|entry| {
                entry
                    .path()
                    .strip_prefix(&root)
                    .is_ok_and(|relative| !rules.excludes(relative, entry.file_type().is_dir()))
            });
        for entry in entries {
            match entry {
                Ok(entry) if entry.file_type().is_file() && has_image_extension(entry.path()) => {
                    match fs::canonicalize(entry.path()) {
                        Ok(path) if path.starts_with(&root) => {
                            self.ingest_file(&path, collection, &mut report, &mut analyze)?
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

    fn ingest_file<'a>(
        &mut self,
        path: &Path,
        collection: &str,
        report: &mut IngestReport,
        analyze: &mut impl FnMut(&Path) -> Result<AnalyzedImage<'a>>,
    ) -> Result<()> {
        let Some(path_string) = path.to_str() else {
            report.failure(path, "file path is not valid Unicode".into());
            return Ok(());
        };
        match analyze(path) {
            Ok(image) => {
                if self.store(collection, path_string, &image)? {
                    report.indexed += 1;
                } else {
                    report.unchanged += 1;
                }
            }
            Err(error) => report.failure(path, error.to_string()),
        }
        Ok(())
    }

    fn store(&mut self, collection: &str, path: &str, image: &AnalyzedImage<'_>) -> Result<bool> {
        let key = &image.fingerprints;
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
        let unchanged = previous.as_deref() == Some(byte_hash);
        transaction.execute(
            "INSERT INTO assets VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
            params![pixel_hash, key.width, key.height],
        )?;
        transaction.execute(
            "INSERT INTO encodings VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
            params![byte_hash, pixel_hash, key.size],
        )?;
        let mut features_added = false;
        if let Some(binary) = &key.binary {
            let pdq = binary.pdq.as_ref();
            let code = pdq
                .and_then(|pdq| pdq.codes.first())
                .map(|code| code.as_slice());
            let quality = pdq.map(|pdq| pdq.quality);
            features_added = transaction.execute(
                "INSERT INTO binary_features_v1 VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING",
                params![
                    pixel_hash,
                    binary.phash.as_slice(),
                    binary.dhash.as_slice(),
                    code,
                    quality
                ],
            )? != 0;
        }
        if let Some(vector) = &image.vector {
            features_added |=
                vectors::publish(&transaction, &self.directory, key.pixels.as_bytes(), vector)?;
        }
        if let Some(regional) = &image.regional {
            features_added |= regions::publish(
                &transaction,
                &self.directory,
                key.pixels.as_bytes(),
                regional,
            )?;
        }
        if unchanged {
            if features_added {
                advance(&transaction)?;
                transaction.commit()?;
            }
            return Ok(features_added);
        }
        transaction.execute(
            "INSERT INTO occurrences (collection, path, byte_hash) VALUES (?1, ?2, ?3)
             ON CONFLICT (collection, path) DO UPDATE SET byte_hash = excluded.byte_hash, observed_at = excluded.observed_at",
            params![collection, path, byte_hash],
        )?;
        if let Some(previous) = previous {
            discard_unreferenced_encoding(&transaction, &previous)?;
        }
        advance(&transaction)?;
        transaction.commit()?;
        Ok(true)
    }

    pub fn stats(&self) -> Result<IndexStats> {
        let version = schema_version(&self.connection)?;
        Ok(self.connection.query_row(
            "SELECT generation, (SELECT count(*) FROM collections), (SELECT count(*) FROM assets),
                    (SELECT count(*) FROM encodings), (SELECT count(*) FROM occurrences) FROM index_state WHERE singleton = 1",
            [],
            |row| Ok(IndexStats { schema_version: version, generation: row.get(0)?, collections: row.get(1)?, assets: row.get(2)?, encodings: row.get(3)?, occurrences: row.get(4)? }),
        )?)
    }

    pub fn optimize(&self) -> Result<()> {
        // Consider every table and keep SQLite's temporary analysis limit enabled.
        self.connection
            .execute_batch("PRAGMA main.optimize = 0x10012;")?;
        Ok(())
    }

    pub fn verify(&self) -> Result<()> {
        let snapshot = self.connection.unchecked_transaction()?;
        let integrity: String =
            snapshot.pragma_query_value(None, "integrity_check", |row| row.get(0))?;
        if integrity != "ok" {
            return Err(Error::InvalidIndex(integrity));
        }
        let invalid: bool = snapshot.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
            [],
            |row| row.get(0),
        )?;
        if invalid {
            return Err(Error::InvalidIndex(
                "index contains inconsistent references".into(),
            ));
        }
        vectors::verify(&snapshot, &self.directory)?;
        crate::ann::verify(&snapshot, &self.directory)?;
        regions::verify(&snapshot, &self.directory)?;
        crate::video::verify(&snapshot)?;
        snapshot.commit()?;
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
    let version = schema_version(connection)?;
    Ok((application, version))
}

pub(crate) fn schema_version(connection: &Connection) -> Result<i64> {
    Ok(connection.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

fn migrate(transaction: &Transaction<'_>, version: i64) -> Result<()> {
    if version < 2 {
        transaction.execute_batch(include_str!("schema_v2.sql"))?;
        transaction.pragma_update(None, "user_version", 2)?;
    }
    if version < 3 {
        transaction.execute_batch(include_str!("schema_v3.sql"))?;
        transaction.pragma_update(None, "user_version", 3)?;
    }
    if version < 4 {
        transaction.execute_batch(include_str!("schema_v4.sql"))?;
        transaction.pragma_update(None, "user_version", 4)?;
    }
    if version < 5 {
        transaction.execute_batch(include_str!("schema_v5.sql"))?;
        transaction.pragma_update(None, "user_version", 5)?;
    }
    if version < crate::video::VIDEO_SCHEMA_VERSION {
        transaction.execute_batch(include_str!("schema_video.sql"))?;
        transaction.pragma_update(None, "user_version", crate::video::VIDEO_SCHEMA_VERSION)?;
    }
    if version < crate::jobs::INGEST_JOB_SCHEMA_VERSION {
        transaction.execute_batch(include_str!("schema_v7.sql"))?;
        transaction.pragma_update(None, "user_version", crate::jobs::INGEST_JOB_SCHEMA_VERSION)?;
    }
    if version < crate::video::VIDEO_LABEL_SCHEMA_VERSION {
        transaction.execute_batch(include_str!("schema_v8.sql"))?;
        transaction.pragma_update(
            None,
            "user_version",
            crate::video::VIDEO_LABEL_SCHEMA_VERSION,
        )?;
    }
    if version < crate::video::VIDEO_FINGERPRINT_SCHEMA_VERSION {
        transaction.execute_batch(include_str!("schema_v9.sql"))?;
        transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    Ok(())
}

fn validate_identity(application: i64, version: i64) -> Result<()> {
    if application != APPLICATION_ID {
        return Err(Error::InvalidIndex(
            "database is not an OpenLens index".into(),
        ));
    }
    if !(1..=SCHEMA_VERSION).contains(&version) {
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

pub(crate) fn advance(transaction: &Transaction<'_>) -> Result<()> {
    transaction.execute(
        "UPDATE index_state SET generation = generation + 1 WHERE singleton = 1",
        [],
    )?;
    Ok(())
}

pub(crate) fn has_image_extension(path: &Path) -> bool {
    const EXTENSIONS: [&str; 6] = ["png", "jpeg", "jpg", "jfif", "webp", "gif"];
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            EXTENSIONS
                .iter()
                .any(|supported| extension.eq_ignore_ascii_case(supported))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MatchType, SearchStatus};

    #[test]
    fn verify_detects_inconsistent_video_sample_counts_and_timestamps() {
        let sandbox = tempfile::tempdir().unwrap();
        let directory = sandbox.path().join("index");
        let index = Index::initialize(&directory).unwrap();
        index
            .connection
            .execute_batch(
                "INSERT INTO indexed_videos (
                     id, collection, path, title, byte_hash, width, height,
                     time_base_numerator, time_base_denominator, first_pts,
                     interval_seconds, sample_count
                 ) VALUES (1, 'default', 'sample.mkv', 'Sample', zeroblob(32),
                           96, 64, 1, 1000, -200, 0, 2);
                 INSERT INTO video_frames VALUES (1, -200, zeroblob(32)), (1, 300, zeroblob(32));",
            )
            .unwrap();
        let reader = Index::open_read_only(&directory).unwrap();
        reader.verify().unwrap();
        index
            .connection
            .execute("UPDATE indexed_videos SET first_pts = 0 WHERE id = 1", [])
            .unwrap();
        assert!(matches!(reader.verify(), Err(Error::InvalidIndex(_))));
        index
            .connection
            .execute(
                "UPDATE indexed_videos SET first_pts = -200 WHERE id = 1",
                [],
            )
            .unwrap();
        index
            .connection
            .execute(
                "DELETE FROM video_frames WHERE video_id = 1 AND pts = 300",
                [],
            )
            .unwrap();
        assert!(matches!(reader.verify(), Err(Error::InvalidIndex(_))));
    }

    #[test]
    fn optimizes_query_planner_statistics_without_advancing_generation() {
        let sandbox = tempfile::tempdir().unwrap();
        let directory = sandbox.path().join("index");
        Index::initialize(&directory).unwrap();
        let mut index = Index::open(&directory).unwrap();
        index.create_collection("private").unwrap();
        let generation = index.stats().unwrap().generation;

        index.optimize().unwrap();
        let analyzed: i64 = index
            .connection
            .query_row(
                "SELECT count(*) FROM sqlite_stat1 WHERE tbl = 'collections'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(analyzed > 0);
        index.optimize().unwrap();
        assert_eq!(index.stats().unwrap().generation, generation);
        index.verify().unwrap();
    }

    #[test]
    fn legacy_versions_keep_exact_results_and_accept_perceptual_backfill() {
        for version in [1, 4, 5, 6, 7, 8] {
            verify_image_migration(version);
        }
    }

    fn verify_image_migration(version: i64) {
        let root = tempfile::tempdir().unwrap();
        let image = root.path().join("source.png");
        image::GrayImage::from_fn(32, 32, |x, y| {
            image::Luma([((x * 37 + y * 11) % 256) as u8])
        })
        .save(&image)
        .unwrap();
        let key = fingerprint_file(&image, FingerprintMode::Exact).unwrap();
        let bytes = key.bytes.as_bytes().as_slice();
        let pixels = key.pixels.as_bytes().as_slice();
        let connection = Connection::open(root.path().join(DATABASE_NAME)).unwrap();
        connection
            .execute_batch(include_str!("schema.sql"))
            .unwrap();
        let migrations = [
            include_str!("schema_v2.sql"),
            include_str!("schema_v3.sql"),
            include_str!("schema_v4.sql"),
            include_str!("schema_v5.sql"),
            include_str!("schema_video.sql"),
            include_str!("schema_v7.sql"),
            include_str!("schema_v8.sql"),
        ];
        for migration in &migrations[..(version - 1) as usize] {
            connection.execute_batch(migration).unwrap();
        }
        connection
            .pragma_update(None, "application_id", APPLICATION_ID)
            .unwrap();
        connection
            .pragma_update(None, "user_version", version)
            .unwrap();
        connection
            .execute("INSERT INTO assets VALUES (?1, 32, 32)", [pixels])
            .unwrap();
        connection
            .execute(
                "INSERT INTO encodings VALUES (?1, ?2, ?3)",
                params![bytes, pixels, key.size],
            )
            .unwrap();
        let path = fs::canonicalize(&image).unwrap();
        connection
            .execute(
                "INSERT INTO occurrences (collection, path, byte_hash) VALUES ('default', ?1, ?2)",
                params![path.to_str().unwrap(), bytes],
            )
            .unwrap();
        let has_video = version >= crate::video::VIDEO_SCHEMA_VERSION;
        if has_video {
            use sha2::{Digest, Sha256};

            let rgba = image::open(&image).unwrap().into_rgba8();
            let hash: [u8; 32] = Sha256::digest(rgba.as_raw()).into();
            connection
                .execute(
                    "INSERT INTO indexed_videos (
                         id, collection, path, title, byte_hash, width, height, time_base_numerator,
                         time_base_denominator, first_pts, interval_seconds, sample_count
                     ) VALUES
                     (1, 'default', 'legacy.mkv', 'Legacy', zeroblob(32), 32, 32, 1, 1000, 300, 0, 1)",
                    [],
                )
                .unwrap();
            connection
                .execute("INSERT INTO video_frames VALUES (1, 300, ?1)", [hash])
                .unwrap();
        }
        drop(connection);

        let assert_legacy_video = |index: &mut Index| {
            let result = index.search_movie(&image, "default", 1).unwrap();
            let hit = result.matches.first().unwrap();
            assert_eq!(hit.title, "Legacy");
            assert_eq!(hit.pts, 300);
            assert!(hit.labels.season.is_none());
            assert!(hit.labels.episode.is_none());
            assert!(hit.labels.edition.is_none());
        };
        let mut reader = Index::open_read_only(root.path()).unwrap();
        assert_eq!(reader.stats().unwrap().schema_version, version);
        let counts = reader.collection_stats("default").unwrap().unwrap();
        assert_eq!((counts.images, counts.occurrences), (1, 1));
        let samples = i64::from(has_video);
        assert_eq!((counts.videos, counts.video_frames), (samples, samples));
        assert!(reader.collection_stats("missing").unwrap().is_none());
        assert!(reader.find_ingest_job(1).unwrap().is_none());
        assert!(reader.ingest_jobs(1).unwrap().is_empty());
        let exact = reader.search_exact(&image, "default", 20).unwrap();
        assert_eq!(exact.matches[0].match_type, MatchType::ExactBytes);
        if has_video {
            assert_legacy_video(&mut reader);
            let resized = root.path().join("resized.png");
            image::open(&image)
                .unwrap()
                .thumbnail_exact(48, 48)
                .save(&resized)
                .unwrap();
            let result = reader.search_movie(&resized, "default", 1).unwrap();
            assert_eq!(result.status, SearchStatus::Partial);
            assert_eq!(result.degraded_capabilities, ["video_fingerprints_missing"]);
            assert!(result.related.is_empty());
        }
        if version == 1 {
            assert_eq!(
                reader.search_copy(&image, "default", 20).unwrap().status,
                SearchStatus::Partial
            );
        }
        drop(reader);

        let mut writer = Index::open(root.path()).unwrap();
        assert_eq!(writer.stats().unwrap().schema_version, SCHEMA_VERSION);
        assert_eq!(writer.ingest(&image, "default", false).unwrap().indexed, 1);
        assert_eq!(
            writer.ingest(&image, "default", false).unwrap().unchanged,
            1
        );
        assert_eq!(writer.stats().unwrap().occurrences, 1);
        let count: i64 = writer
            .connection
            .query_row("SELECT count(*) FROM binary_features_v1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 1);
        let movies: i64 = writer
            .connection
            .query_row("SELECT count(*) FROM indexed_videos", [], |row| row.get(0))
            .unwrap();
        assert_eq!(movies, i64::from(has_video));
        if has_video {
            assert_legacy_video(&mut writer);
        }
        writer.verify().unwrap();
    }
}
