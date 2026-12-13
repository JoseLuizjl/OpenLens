use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use rusqlite::backup::{Backup, StepResult};
use serde::{Deserialize, Serialize};

use crate::index::DATABASE_NAME;
use crate::{Error, Index, Result};

const MANIFEST_NAME: &str = "backup.json";
const FORMAT_VERSION: u32 = 1;
const MANIFEST_LIMIT: u64 = 64 * 1024 * 1024;
const SQLITE_TIMEOUT: Duration = Duration::from_secs(120);

struct SegmentFormat {
    table: &'static str,
    query: &'static str,
    folder: &'static str,
    extension: &'static str,
}

const SEGMENTS: [SegmentFormat; 3] = [
    SegmentFormat {
        table: "vector_features_v1",
        query: "SELECT DISTINCT segment FROM vector_features_v1",
        folder: "vectors-v1",
        extension: ".vec",
    },
    SegmentFormat {
        table: "ann_graphs_v1",
        query: "SELECT DISTINCT segment FROM ann_graphs_v1",
        folder: "ann-v1",
        extension: ".ann",
    },
    SegmentFormat {
        table: "regional_features_v1",
        query: "SELECT DISTINCT segment FROM regional_features_v1",
        folder: "regions-v1",
        extension: ".orb",
    },
];

#[derive(Debug, Serialize)]
pub struct BackupReport {
    pub schema_version: i64,
    pub generation: i64,
    pub files: usize,
    pub bytes: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format_version: u32,
    schema_version: i64,
    generation: i64,
    files: Vec<Member>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Member {
    path: String,
    bytes: u64,
    blake3: String,
}

impl Index {
    pub fn export_backup(&mut self, destination: &Path) -> Result<BackupReport> {
        let destination = new_destination(destination)?;
        let stage = staging_directory(&destination)?;
        let database = stage.path().join(DATABASE_NAME);
        let snapshot = self.connection.transaction()?;
        let paths = members(&snapshot)?;
        copy_database(&snapshot, &database)?;

        let mut files = Vec::with_capacity(paths.len());
        for path in &paths {
            let member = if path.as_str() == DATABASE_NAME {
                describe_file(stage.path(), path)?
            } else {
                copy_member(&self.directory, stage.path(), path, None)?
            };
            files.push(member);
        }
        snapshot.commit()?;

        let staged = Index::open_read_only(stage.path())?;
        staged.verify()?;
        let stats = staged.stats()?;
        drop(staged);
        let manifest = Manifest {
            format_version: FORMAT_VERSION,
            schema_version: stats.schema_version,
            generation: stats.generation,
            files,
        };
        let report = manifest.report()?;
        let encoded = serde_json::to_vec_pretty(&manifest).map_err(|error| {
            Error::InvalidIndex(format!("cannot encode backup manifest: {error}"))
        })?;
        if encoded.len() as u64 > MANIFEST_LIMIT {
            return Err(Error::InvalidInput(
                "backup manifest exceeds its size limit".into(),
            ));
        }
        let manifest_path = stage.path().join(MANIFEST_NAME);
        write_file(&manifest_path, &mut encoded.as_slice())?;
        publish(stage.path(), &destination, &paths, MANIFEST_NAME)?;
        Ok(report)
    }

    pub fn restore_backup(source: &Path, destination: &Path) -> Result<BackupReport> {
        let destination = new_destination(destination)?;
        let source_metadata =
            fs::symlink_metadata(source).map_err(|error| Error::io(source, error))?;
        if !source_metadata.is_dir() {
            return Err(Error::InvalidInput(
                "backup source must be a real directory".into(),
            ));
        }
        let source = fs::canonicalize(source).map_err(|error| Error::io(source, error))?;
        let manifest = read_manifest(&source)?;
        let expected = manifest.paths()?;
        let report = manifest.report()?;
        let stage = staging_directory(&destination)?;
        for entry in &manifest.files {
            copy_member(&source, stage.path(), &entry.path, Some(entry))?;
        }

        let staged = Index::open_read_only(stage.path())?;
        let stats = staged.stats()?;
        if stats.schema_version != manifest.schema_version
            || stats.generation != manifest.generation
            || members(&staged.connection)? != expected
        {
            return Err(Error::InvalidIndex(
                "backup manifest disagrees with its index snapshot".into(),
            ));
        }
        staged.verify()?;
        drop(staged);

        let database = stage.path().join(DATABASE_NAME);
        let connection = Connection::open(&database)?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        drop(connection);
        sync_file(&database)?;
        publish(stage.path(), &destination, &expected, DATABASE_NAME)?;
        Ok(report)
    }
}

impl Manifest {
    fn paths(&self) -> Result<BTreeSet<String>> {
        let mut paths = BTreeSet::new();
        for member in &self.files {
            if !valid_member(&member.path)
                || blake3::Hash::from_hex(&member.blake3).is_err()
                || !paths.insert(member.path.clone())
            {
                return Err(Error::InvalidIndex(
                    "backup manifest contains an invalid file entry".into(),
                ));
            }
        }
        if !paths.contains(DATABASE_NAME) {
            return Err(Error::InvalidIndex(
                "backup manifest has no SQLite snapshot".into(),
            ));
        }
        Ok(paths)
    }

    fn report(&self) -> Result<BackupReport> {
        let bytes = self.files.iter().try_fold(0_u64, |total, member| {
            total.checked_add(member.bytes).ok_or_else(|| {
                Error::InvalidIndex("backup size exceeds the supported range".into())
            })
        })?;
        Ok(BackupReport {
            schema_version: self.schema_version,
            generation: self.generation,
            files: self.files.len(),
            bytes,
        })
    }
}

fn members(connection: &Connection) -> Result<BTreeSet<String>> {
    let mut paths = BTreeSet::from([DATABASE_NAME.to_owned()]);
    for format in &SEGMENTS {
        let installed: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
            [format.table],
            |row| row.get(0),
        )?;
        if installed {
            let mut statement = connection.prepare(format.query)?;
            let rows = statement.query_map([], |row| row.get::<_, [u8; 32]>(0))?;
            for digest in rows {
                let digest = blake3::Hash::from_bytes(digest?);
                paths.insert(format!(
                    "{}/{}{}",
                    format.folder,
                    digest.to_hex(),
                    format.extension
                ));
            }
        }
    }
    Ok(paths)
}

fn valid_member(path: &str) -> bool {
    if path == DATABASE_NAME {
        return true;
    }
    let Some((folder, name)) = path.split_once('/') else {
        return false;
    };
    SEGMENTS.iter().any(|format| {
        folder == format.folder
            && name
                .strip_suffix(format.extension)
                .is_some_and(|digest| blake3::Hash::from_hex(digest).is_ok())
    })
}

fn copy_database(source: &Connection, destination: &Path) -> Result<()> {
    let mut output = Connection::open(destination)?;
    {
        let backup = Backup::new(source, &mut output)?;
        let start = Instant::now();
        loop {
            match backup.step(1024)? {
                StepResult::Done => break,
                _ if start.elapsed() >= SQLITE_TIMEOUT => {
                    return Err(Error::InvalidInput(
                        "SQLite snapshot exceeded its execution limit".into(),
                    ));
                }
                StepResult::More => {}
                _ => thread::sleep(Duration::from_millis(20)),
            }
        }
    }
    output.pragma_update(None, "journal_mode", "DELETE")?;
    drop(output);
    sync_file(destination)
}

fn read_manifest(directory: &Path) -> Result<Manifest> {
    let path = directory.join(MANIFEST_NAME);
    let mut file = regular_file(&path)?.take(MANIFEST_LIMIT + 1);
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| Error::io(&path, error))?;
    if bytes.len() as u64 > MANIFEST_LIMIT {
        return Err(Error::InvalidIndex(
            "backup manifest exceeds its size limit".into(),
        ));
    }
    let manifest: Manifest = serde_json::from_slice(&bytes)
        .map_err(|error| Error::InvalidIndex(format!("invalid backup manifest: {error}")))?;
    if manifest.format_version != FORMAT_VERSION {
        return Err(Error::InvalidIndex(
            "unsupported backup format version".into(),
        ));
    }
    Ok(manifest)
}

fn copy_member(
    source: &Path,
    stage: &Path,
    relative: &str,
    expected: Option<&Member>,
) -> Result<Member> {
    if let Some((folder, _)) = relative.split_once('/') {
        crate::vectors::segment_directory(source, folder)?;
        let target = stage.join(folder);
        fs::create_dir_all(&target).map_err(|error| Error::io(&target, error))?;
    }
    let path = source.join(relative);
    let input = regular_file(&path)?;
    let copy_limit = match expected {
        Some(entry) => {
            let bytes = input
                .metadata()
                .map_err(|error| Error::io(&path, error))?
                .len();
            if bytes != entry.bytes {
                return Err(member_mismatch(relative));
            }
            entry.bytes.saturating_add(1)
        }
        None => u64::MAX,
    };
    write_file(&stage.join(relative), &mut input.take(copy_limit))?;
    let member = describe_file(stage, relative)?;
    if expected.is_some_and(|entry| *entry != member) {
        return Err(member_mismatch(relative));
    }
    Ok(member)
}

fn member_mismatch(relative: &str) -> Error {
    Error::InvalidIndex(format!(
        "backup file has the wrong size or digest: {relative}"
    ))
}

fn regular_file(path: &Path) -> Result<File> {
    let metadata = fs::symlink_metadata(path).map_err(|error| Error::io(path, error))?;
    if !metadata.is_file() {
        return Err(Error::InvalidIndex(format!(
            "backup requires a regular file at {}",
            path.display()
        )));
    }
    File::open(path).map_err(|error| Error::io(path, error))
}

fn describe_file(directory: &Path, relative: &str) -> Result<Member> {
    let path = directory.join(relative);
    let file = regular_file(&path)?;
    let bytes = file
        .metadata()
        .map_err(|error| Error::io(&path, error))?
        .len();
    let mut digest = blake3::Hasher::new();
    digest
        .update_reader(file)
        .map_err(|error| Error::io(&path, error))?;
    Ok(Member {
        path: relative.into(),
        bytes,
        blake3: digest.finalize().to_hex().to_string(),
    })
}

fn write_file(path: &Path, source: &mut impl Read) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| Error::io(path, error))?;
    io::copy(source, &mut file).map_err(|error| Error::io(path, error))?;
    file.sync_all().map_err(|error| Error::io(path, error))
}

fn sync_file(path: &Path) -> Result<()> {
    OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|file| file.sync_all())
        .map_err(|error| Error::io(path, error))
}

fn new_destination(path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| Error::InvalidInput("backup destination needs a directory name".into()))?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = fs::canonicalize(parent).map_err(|error| Error::io(parent, error))?;
    let destination = parent.join(name);
    match fs::symlink_metadata(&destination) {
        Ok(_) => Err(Error::InvalidInput(format!(
            "destination already exists: {}",
            destination.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(destination),
        Err(error) => Err(Error::io(&destination, error)),
    }
}

fn staging_directory(destination: &Path) -> Result<tempfile::TempDir> {
    let parent = destination
        .parent()
        .expect("destination has a canonical parent");
    tempfile::Builder::new()
        .prefix(".openlens-backup-")
        .tempdir_in(parent)
        .map_err(|error| Error::io(parent, error))
}

fn publish(stage: &Path, destination: &Path, paths: &BTreeSet<String>, last: &str) -> Result<()> {
    fs::create_dir(destination).map_err(|error| Error::io(destination, error))?;
    let entries: BTreeSet<_> = paths
        .iter()
        .map(|path| {
            path.split_once('/')
                .map_or(path.as_str(), |(folder, _)| folder)
        })
        .filter(|entry| *entry != last)
        .collect();
    for entry in entries {
        let target = destination.join(entry);
        fs::rename(stage.join(entry), &target).map_err(|error| Error::io(&target, error))?;
    }
    // Readers see the manifest or restored database only after the other files are in place.
    let target = destination.join(last);
    fs::rename(stage.join(last), &target).map_err(|error| Error::io(&target, error))
}
