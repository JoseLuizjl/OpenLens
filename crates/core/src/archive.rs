use std::fs::{self, File};
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};

use serde::Serialize;
use tempfile::{Builder, TempDir};
use zip::read::Config;
use zip::unstable::read::ZipIterable;
use zip::{CompressionMethod, ZipReadOptions};

use crate::index::{has_image_extension, require_collection};
use crate::{Error, Index, IngestReport, Result, media};

const ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
const EXPANDED_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

#[derive(Debug, Serialize)]
pub struct ArchiveIngestReport {
    pub extracted_directory: PathBuf,
    #[serde(flatten)]
    pub images: IngestReport,
}

impl Index {
    /// Ingest ZIP image members from a persistent extraction under an existing directory.
    pub fn ingest_archive(
        &mut self,
        source: &Path,
        output: &Path,
        collection: &str,
    ) -> Result<ArchiveIngestReport> {
        require_collection(&self.connection, collection)?;
        let metadata = fs::symlink_metadata(output).map_err(|error| Error::io(output, error))?;
        if !metadata.is_dir() {
            return Err(invalid("the ZIP output must be an existing directory"));
        }
        let output = fs::canonicalize(output).map_err(|error| Error::io(output, error))?;
        let bytes = read_archive(source)?;
        let extracted_directory = output.join(format!("zip-{}", blake3::hash(&bytes)));
        let stage = Builder::new()
            .prefix(".openlens-zip-")
            .tempdir_in(&output)
            .map_err(|error| Error::io(&output, error))?;
        let (members, skipped) = extract(&bytes, &stage)?;
        if members.is_empty() {
            return Err(invalid("the ZIP has no supported image members"));
        }
        publish(&stage, &extracted_directory, &members)?;
        let mut images = self.ingest(&extracted_directory, collection, false)?;
        images.skipped += skipped;
        Ok(ArchiveIngestReport {
            extracted_directory,
            images,
        })
    }
}

fn read_archive(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).map_err(|error| Error::io(path, error))?;
    if !metadata.is_file() {
        return Err(invalid("the ZIP must be a regular file"));
    }
    if metadata.len() > ARCHIVE_BYTES {
        return Err(invalid("the ZIP exceeds the 64 MiB archive limit"));
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(ARCHIVE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| Error::io(path, error))?;
    if bytes.len() as u64 > ARCHIVE_BYTES {
        return Err(invalid("the ZIP exceeds the 64 MiB archive limit"));
    }
    Ok(bytes)
}

fn extract(bytes: &[u8], stage: &TempDir) -> Result<(Vec<String>, u64)> {
    // Check the declared entry count before the reader allocates member metadata.
    let mut archive = ZipIterable::try_new(Cursor::new(bytes), Config::default())
        .map_err(zip_error)?
        .enforce_header_consistency(true);
    if archive.len() > MAX_ENTRIES {
        return Err(invalid("the ZIP exceeds the 4096 member limit"));
    }
    let mut entries = archive
        .files_with_cloned_reader(ZipReadOptions::default())
        .map_err(zip_error)?;
    let mut members = Vec::new();
    let mut skipped = 0;
    let mut expanded = 0;
    let mut ordinal = 0;
    while let Some(entry) = entries.next() {
        ordinal += 1;
        let mut entry = entry.map_err(zip_error)?;
        let name = entry.name().map_err(zip_error)?;
        let filename = member_filename(&name)?;
        let kind = entry.unix_mode().unwrap_or(0) & 0o170000;
        if entry.is_dir() && entry.size() == 0 && matches!(kind, 0 | 0o040000) {
            continue;
        }
        if !entry.is_file() || !matches!(kind, 0 | 0o100000) {
            return Err(invalid(
                "ZIP members must be regular files or empty directories",
            ));
        }
        if entry.encrypted()
            || !matches!(
                entry.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
        {
            return Err(invalid(
                "ZIP members must be unencrypted and use Store or Deflate",
            ));
        }
        let size = entry.size();
        if size > media::MAX_BYTES || size > EXPANDED_BYTES - expanded {
            return Err(invalid(
                "the ZIP exceeds the 32 MiB member or 256 MiB expanded limit",
            ));
        }
        expanded += size;
        let member = Path::new(filename);
        let output = has_image_extension(member).then(|| output_name(ordinal, member));
        let mut bounded = (&mut entry).take(size + 1);
        let copied = if let Some(output) = output {
            let path = stage.path().join(&output);
            let mut file = File::create_new(&path).map_err(|error| Error::io(&path, error))?;
            let copied =
                io::copy(&mut bounded, &mut file).map_err(|error| Error::io(&path, error))?;
            members.push(output);
            copied
        } else {
            skipped += 1;
            io::copy(&mut bounded, &mut io::sink())
                .map_err(|error| invalid(format!("cannot read ZIP member: {error}")))?
        };
        if copied != size {
            return Err(invalid("ZIP member data differs from its declared size"));
        }
    }
    Ok((members, skipped))
}

fn member_filename(name: &str) -> Result<&str> {
    let path = name.trim_end_matches('/');
    if path.contains(['\\', ':'])
        || path.chars().any(char::is_control)
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(invalid("the ZIP contains an unsafe member path"));
    }
    Ok(path
        .rsplit('/')
        .next()
        .expect("a validated path has a name"))
}

fn output_name(ordinal: usize, member: &Path) -> String {
    // Keep archive paths out of filesystem operations and make duplicates distinct.
    let stem = member
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("image")
        .chars()
        .take(60)
        .map(|character| {
            if character.is_alphanumeric() || matches!(character, '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    let extension = member.extension().and_then(|value| value.to_str()).unwrap();
    format!("{ordinal:04}-{stem}.{}", extension.to_ascii_lowercase())
}

fn publish(stage: &TempDir, destination: &Path, members: &[String]) -> Result<()> {
    match fs::symlink_metadata(destination) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match fs::rename(stage.path(), destination) {
                Ok(()) => return Ok(()),
                Err(error) if !destination.exists() => return Err(Error::io(destination, error)),
                Err(_) => {}
            }
        }
        Err(error) => return Err(Error::io(destination, error)),
        Ok(_) => {}
    }
    let metadata =
        fs::symlink_metadata(destination).map_err(|error| Error::io(destination, error))?;
    let mismatch = || invalid("the existing ZIP extraction differs from this archive");
    if !metadata.is_dir() {
        return Err(mismatch());
    }
    let existing = fs::read_dir(destination).map_err(|error| Error::io(destination, error))?;
    if existing.take(members.len() + 1).count() != members.len() {
        return Err(mismatch());
    }
    for member in members {
        let actual = destination.join(member);
        let metadata = fs::symlink_metadata(&actual).map_err(|error| Error::io(&actual, error))?;
        if !metadata.is_file() || metadata.len() > media::MAX_BYTES {
            return Err(mismatch());
        }
        if media::read_image_bytes(&stage.path().join(member))? != media::read_image_bytes(&actual)?
        {
            return Err(mismatch());
        }
    }
    Ok(())
}

fn invalid(message: impl Into<String>) -> Error {
    Error::InvalidInput(message.into())
}

fn zip_error(error: zip::result::ZipError) -> Error {
    invalid(format!("cannot read ZIP archive: {error}"))
}
