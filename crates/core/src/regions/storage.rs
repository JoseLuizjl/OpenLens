use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use super::{LocalFeature, MAX_FEATURES, MAX_SIDE, RegionalFeatures, buckets};
use crate::index::schema_version;
use crate::vectors::{read_segment_bytes, segment_directory, segment_path};
use crate::{Error, Result};

const FOLDER: &str = "regions-v1";
const MAGIC: &[u8; 8] = b"OLORB1LE";
const HEADER: usize = 60;
const RECORD: usize = 40;

pub(crate) fn publish(
    connection: &Connection,
    directory: &Path,
    asset: &[u8; 32],
    features: &RegionalFeatures,
) -> Result<bool> {
    let existing: Option<([u8; 32], u32)> = connection
        .query_row(
            "SELECT segment, bytes FROM regional_features_v1 WHERE pixel_hash = ?1",
            [asset.as_slice()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((digest, size)) = existing {
        read(directory, asset, &digest, size)?;
        return Ok(false);
    }
    let mut data = Vec::with_capacity(HEADER + RECORD * features.features.len());
    data.extend_from_slice(MAGIC);
    data.extend_from_slice(asset);
    for value in [
        features.width,
        features.height,
        features.working_width,
        features.working_height,
        features.features.len() as u32,
    ] {
        data.extend_from_slice(&value.to_le_bytes());
    }
    for feature in &features.features {
        data.extend_from_slice(&feature.x.to_le_bytes());
        data.extend_from_slice(&feature.y.to_le_bytes());
        for word in feature.words {
            data.extend_from_slice(&word.to_le_bytes());
        }
    }
    let digest = blake3::hash(&data);
    crate::vectors::publish_segment(directory, FOLDER, "orb", digest.as_bytes(), &data)?;
    connection.execute(
        "INSERT INTO regional_features_v1 VALUES (?1, ?2, ?3)",
        params![
            asset.as_slice(),
            digest.as_bytes().as_slice(),
            data.len() as u32
        ],
    )?;
    let mut insert = connection.prepare("INSERT INTO regional_postings_v1 VALUES (?1, ?2)")?;
    for bucket in buckets(features) {
        insert.execute(params![bucket, asset.as_slice()])?;
    }
    Ok(true)
}

pub(super) fn read(
    directory: &Path,
    asset: &[u8; 32],
    digest: &[u8; 32],
    size: u32,
) -> Result<RegionalFeatures> {
    let size = size as usize;
    let root = segment_directory(directory, FOLDER)?;
    let path = segment_path(&root, digest, "orb");
    let invalid = || Error::InvalidIndex(format!("invalid regional segment {}", path.display()));
    if !(HEADER..=HEADER + RECORD * MAX_FEATURES).contains(&size) {
        return Err(invalid());
    }
    let bytes = read_segment_bytes(&path, digest, size)?;
    if &bytes[..8] != MAGIC || &bytes[8..40] != asset {
        return Err(invalid());
    }
    let dimensions = bytes[40..HEADER].as_chunks::<4>().0;
    let width = u32::from_le_bytes(dimensions[0]);
    let height = u32::from_le_bytes(dimensions[1]);
    let working_width = u32::from_le_bytes(dimensions[2]);
    let working_height = u32::from_le_bytes(dimensions[3]);
    let count = u32::from_le_bytes(dimensions[4]) as usize;
    if !(1..=MAX_SIDE.min(width)).contains(&working_width)
        || !(1..=MAX_SIDE.min(height)).contains(&working_height)
        || count > MAX_FEATURES
        || size != HEADER + RECORD * count
    {
        return Err(invalid());
    }
    let mut features = Vec::with_capacity(count);
    for record in bytes[HEADER..].as_chunks::<RECORD>().0 {
        let positions = record[..8].as_chunks::<4>().0;
        let x = f32::from_le_bytes(positions[0]);
        let y = f32::from_le_bytes(positions[1]);
        if !(x >= 0.0 && x < working_width as f32 && y >= 0.0 && y < working_height as f32) {
            return Err(invalid());
        }
        let words = record[8..].as_chunks::<8>().0;
        features.push(LocalFeature {
            x,
            y,
            words: std::array::from_fn(|i| u64::from_le_bytes(words[i])),
        });
    }
    Ok(RegionalFeatures {
        width,
        height,
        working_width,
        working_height,
        features,
    })
}

pub(crate) fn verify(connection: &Connection, directory: &Path) -> Result<()> {
    if schema_version(connection)? < 5 {
        return Ok(());
    }
    let mut features = connection.prepare(
        "SELECT f.pixel_hash, f.segment, f.bytes, a.width, a.height
         FROM regional_features_v1 f JOIN assets a USING (pixel_hash)",
    )?;
    let mut postings =
        connection.prepare("SELECT bucket FROM regional_postings_v1 WHERE pixel_hash = ?1")?;
    let mut rows = features.query([])?;
    while let Some(row) = rows.next()? {
        let asset = row.get(0)?;
        let set = read(directory, &asset, &row.get(1)?, row.get(2)?)?;
        let observed: BTreeSet<u32> = postings
            .query_map([asset.as_slice()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if set.width != row.get::<_, u32>(3)?
            || set.height != row.get::<_, u32>(4)?
            || observed != buckets(&set)
        {
            return Err(Error::InvalidIndex(
                "regional features disagree with their indexed dimensions or postings".into(),
            ));
        }
    }
    Ok(())
}
