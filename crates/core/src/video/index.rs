use std::fs::{self, File};
use std::path::Path;
use std::time::Instant;

use image::{DynamicImage, RgbaImage};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::index::{advance, require_collection, schema_version};
use crate::media::{decode, read_image_bytes};
use crate::perceptual::BinaryDistances;
use crate::search::validate_occurrence_limit;
use crate::{Error, Index, Result, SearchStatus};

use super::{
    VIDEO_FINGERPRINT_SCHEMA_VERSION, VIDEO_SCHEMA_VERSION, VideoLabels, VideoTools, similar,
};

#[derive(Debug, Serialize)]
pub struct VideoIngest {
    pub video_id: String,
    pub frame_count: u32,
    pub changed: bool,
}

#[derive(Debug, Serialize)]
pub struct VideoSearch {
    pub schema_version: &'static str,
    pub intent: &'static str,
    pub status: SearchStatus,
    pub collection: String,
    pub generation: i64,
    pub matches: Vec<VideoFrameMatch>,
    pub related: Vec<VideoFrameMatch>,
    pub degraded_capabilities: Vec<&'static str>,
    pub elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
pub struct VideoFrameMatch {
    pub video_id: String,
    pub path: String,
    pub title: String,
    #[serde(flatten)]
    pub labels: VideoLabels,
    pub pts: i64,
    pub time_base_numerator: u32,
    pub time_base_denominator: u32,
    pub timestamp_seconds: f64,
    pub verification: &'static str,
    pub confidence: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scores: Option<BinaryDistances>,
}

impl Index {
    pub fn ingest_video(
        &mut self,
        path: &Path,
        collection: &str,
        title: Option<&str>,
        interval_seconds: u32,
        tools: &VideoTools,
    ) -> Result<VideoIngest> {
        self.ingest_video_with_labels(
            path,
            collection,
            title,
            interval_seconds,
            tools,
            &VideoLabels::default(),
        )
    }

    pub fn ingest_video_with_labels(
        &mut self,
        path: &Path,
        collection: &str,
        title: Option<&str>,
        interval_seconds: u32,
        tools: &VideoTools,
        labels: &VideoLabels,
    ) -> Result<VideoIngest> {
        labels.validate()?;
        require_collection(&self.connection, collection)?;
        let metadata = fs::symlink_metadata(path).map_err(|error| Error::io(path, error))?;
        if !metadata.is_file() {
            return Err(Error::InvalidInput(
                "video ingest requires a regular file".into(),
            ));
        }
        let root = fs::canonicalize(path).map_err(|error| Error::io(path, error))?;
        let path_text = root
            .to_str()
            .ok_or_else(|| Error::InvalidInput("video path must be valid Unicode".into()))?;
        let title = title.unwrap_or_else(|| {
            root.file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("")
        });
        if title.trim().is_empty() || title.len() > 512 {
            return Err(Error::InvalidInput(
                "video title must contain 1 to 512 bytes".into(),
            ));
        }
        let digest = source_digest(&root)?;
        if let Some(report) = existing(
            &self.connection,
            collection,
            path_text,
            title,
            interval_seconds,
            &digest,
            labels,
        )? {
            return Ok(report);
        }

        let similar::IndexedFrames {
            video,
            fingerprints,
        } = tools.sample_indexed(&root, interval_seconds)?;
        if source_digest(&root)? != digest {
            return Err(Error::InvalidInput("video changed during ingest".into()));
        }

        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        require_collection(&transaction, collection)?;
        if let Some(report) = existing(
            &transaction,
            collection,
            path_text,
            title,
            interval_seconds,
            &digest,
            labels,
        )? {
            transaction.commit()?;
            return Ok(report);
        }
        let frame_count = video.frames.len() as u32;
        let id: i64 = transaction.query_row(
            "INSERT INTO indexed_videos (
                collection, path, title, byte_hash, width, height, time_base_numerator,
                time_base_denominator, first_pts, interval_seconds, sample_count, season, episode,
                edition, has_frame_fingerprints
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 1)
             ON CONFLICT (collection, path) DO UPDATE SET
                title = excluded.title, byte_hash = excluded.byte_hash, width = excluded.width,
                height = excluded.height, time_base_numerator = excluded.time_base_numerator,
                time_base_denominator = excluded.time_base_denominator,
                first_pts = excluded.first_pts, interval_seconds = excluded.interval_seconds,
                sample_count = excluded.sample_count, season = excluded.season,
                episode = excluded.episode, edition = excluded.edition, has_frame_fingerprints = 1
             RETURNING id",
            params![
                collection,
                path_text,
                title,
                digest.as_bytes().as_slice(),
                video.width,
                video.height,
                video.time_base_numerator,
                video.time_base_denominator,
                video.frames[0].pts,
                interval_seconds,
                frame_count,
                labels.season,
                labels.episode,
                labels.edition,
            ],
            |row| row.get(0),
        )?;
        transaction.execute("DELETE FROM video_frames WHERE video_id = ?1", [id])?;
        {
            let mut insert = transaction.prepare(
                "INSERT INTO video_frames (video_id, pts, pixel_sha256) VALUES (?1, ?2, ?3)",
            )?;
            let mut insert_fingerprint = transaction
                .prepare("INSERT INTO video_frame_fingerprints VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
            for (frame, fingerprint) in video.frames.into_iter().zip(fingerprints) {
                insert.execute(params![id, frame.pts, frame.pixel_sha256.as_slice()])?;
                if let Some(fingerprint) = fingerprint
                    && let Some(pdq) = fingerprint.usable_pdq()
                {
                    insert_fingerprint.execute(params![
                        id,
                        frame.pts,
                        pdq.codes[0].as_slice(),
                        pdq.quality,
                        fingerprint.phash.as_slice(),
                        fingerprint.dhash.as_slice(),
                    ])?;
                }
            }
        }
        advance(&transaction)?;
        transaction.commit()?;
        Ok(VideoIngest {
            video_id: digest.to_hex().to_string(),
            frame_count,
            changed: true,
        })
    }

    pub fn search_movie(
        &mut self,
        image: &Path,
        collection: &str,
        limit: u32,
    ) -> Result<VideoSearch> {
        self.search_movie_from(collection, limit, || decode(&read_image_bytes(image)?))
    }

    pub fn search_movie_bytes(
        &mut self,
        bytes: &[u8],
        collection: &str,
        limit: u32,
    ) -> Result<VideoSearch> {
        self.search_movie_from(collection, limit, || decode(bytes))
    }

    fn search_movie_from(
        &mut self,
        collection: &str,
        limit: u32,
        read_query: impl FnOnce() -> Result<DynamicImage>,
    ) -> Result<VideoSearch> {
        validate_occurrence_limit(limit)?;
        let start = Instant::now();
        let pixels = read_query()?.into_rgba8();
        let digest: [u8; 32] = Sha256::digest(pixels.as_raw()).into();
        let snapshot = self.connection.transaction()?;
        let version = schema_version(&snapshot)?;
        if version < VIDEO_SCHEMA_VERSION {
            return Err(Error::InvalidIndex(
                "run openlens init to enable video search in this index".into(),
            ));
        }
        require_collection(&snapshot, collection)?;
        let generation = snapshot.query_row(
            "SELECT generation FROM index_state WHERE singleton = 1",
            [],
            |row| row.get(0),
        )?;
        let matches = {
            let labels = VideoLabels::columns(version);
            let mut statement = snapshot.prepare(&format!(
                "SELECT v.byte_hash, v.path, v.title, f.pts, v.time_base_numerator,
                        v.time_base_denominator, v.first_pts, {labels}
                 FROM video_frames f JOIN indexed_videos v ON f.video_id = v.id
                 WHERE f.pixel_sha256 = ?1 AND v.collection = ?2 AND v.width = ?3 AND v.height = ?4
                 ORDER BY v.title, v.path, f.pts LIMIT ?5"
            ))?;
            let rows = statement.query_map(
                params![
                    digest.as_slice(),
                    collection,
                    pixels.width(),
                    pixels.height(),
                    limit
                ],
                |row| frame_result(row, None),
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let (related, degraded_capabilities) = if matches.is_empty() {
            find_related(&snapshot, version, collection, pixels, limit)?
        } else {
            (Vec::new(), Vec::new())
        };
        snapshot.commit()?;
        Ok(VideoSearch {
            schema_version: "1.0",
            intent: "movie",
            status: if !matches.is_empty() {
                SearchStatus::Match
            } else if !related.is_empty() || !degraded_capabilities.is_empty() {
                SearchStatus::Partial
            } else {
                SearchStatus::NoMatch
            },
            collection: collection.into(),
            generation,
            matches,
            related,
            degraded_capabilities,
            elapsed_ms: start.elapsed().as_secs_f64() * 1_000.0,
        })
    }
}

fn find_related(
    connection: &Connection,
    version: i64,
    collection: &str,
    pixels: RgbaImage,
    limit: u32,
) -> Result<(Vec<VideoFrameMatch>, Vec<&'static str>)> {
    let mut degraded = Vec::new();
    let indexed = version >= VIDEO_FINGERPRINT_SCHEMA_VERSION;
    let missing_query = if indexed {
        "SELECT EXISTS(SELECT 1 FROM indexed_videos WHERE collection = ?1 AND has_frame_fingerprints = 0)"
    } else {
        "SELECT EXISTS(SELECT 1 FROM indexed_videos WHERE collection = ?1)"
    };
    if connection.query_row(missing_query, [collection], |row| row.get::<_, bool>(0))? {
        degraded.push("video_fingerprints_missing");
    }
    if !indexed {
        return Ok((Vec::new(), degraded));
    }

    let (ranked, truncated) = similar::find(connection, collection, pixels, limit)?;
    if truncated {
        degraded.push("video_fingerprint_scan_limit");
    }
    let labels = VideoLabels::columns(version);
    let mut lookup = connection.prepare(&format!(
        "SELECT v.byte_hash, v.path, v.title, ?2, v.time_base_numerator,
                v.time_base_denominator, v.first_pts, {labels}
           FROM indexed_videos v WHERE v.id = ?1"
    ))?;
    let related = ranked
        .into_iter()
        .map(|candidate| {
            lookup.query_row(params![candidate.video_id, candidate.pts], |row| {
                frame_result(row, Some(candidate.scores))
            })
        })
        .collect::<rusqlite::Result<_>>()?;
    Ok((related, degraded))
}

fn frame_result(
    row: &Row<'_>,
    scores: Option<BinaryDistances>,
) -> rusqlite::Result<VideoFrameMatch> {
    let byte_hash: [u8; 32] = row.get(0)?;
    let pts: i64 = row.get(3)?;
    let time_base_numerator: u32 = row.get(4)?;
    let time_base_denominator: u32 = row.get(5)?;
    let first_pts: i64 = row.get(6)?;
    let relative_pts = i128::from(pts) - i128::from(first_pts);
    Ok(VideoFrameMatch {
        video_id: blake3::Hash::from_bytes(byte_hash).to_hex().to_string(),
        path: row.get(1)?,
        title: row.get(2)?,
        labels: VideoLabels::read(row, 7)?,
        pts,
        time_base_numerator,
        time_base_denominator,
        timestamp_seconds: relative_pts as f64 * f64::from(time_base_numerator)
            / f64::from(time_base_denominator),
        verification: if scores.is_some() {
            "unverified"
        } else {
            "exact_decoded_rgba8"
        },
        confidence: None,
        scores,
    })
}

pub(crate) fn verify(connection: &Connection) -> Result<()> {
    if schema_version(connection)? < VIDEO_SCHEMA_VERSION {
        return Ok(());
    }
    let inconsistent: bool = connection.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM indexed_videos v LEFT JOIN video_frames f ON f.video_id = v.id
             GROUP BY v.id
             HAVING count(f.pts) != v.sample_count OR min(f.pts) IS NOT v.first_pts
         )",
        [],
        |row| row.get(0),
    )?;
    if inconsistent {
        return Err(Error::InvalidIndex(
            "video sample counts or initial presentation timestamps are inconsistent".into(),
        ));
    }
    Ok(())
}

fn source_digest(path: &Path) -> Result<blake3::Hash> {
    let file = File::open(path).map_err(|error| Error::io(path, error))?;
    let mut hash = blake3::Hasher::new();
    hash.update_reader(file)
        .map_err(|error| Error::io(path, error))?;
    Ok(hash.finalize())
}

fn existing(
    connection: &Connection,
    collection: &str,
    path: &str,
    title: &str,
    interval: u32,
    digest: &blake3::Hash,
    labels: &VideoLabels,
) -> Result<Option<VideoIngest>> {
    Ok(connection
        .query_row(
            "SELECT sample_count FROM indexed_videos
             WHERE collection = ?1 AND path = ?2 AND title = ?3 AND interval_seconds = ?4
               AND byte_hash = ?5 AND season IS ?6 AND episode IS ?7 AND edition IS ?8
               AND has_frame_fingerprints = 1",
            params![
                collection,
                path,
                title,
                interval,
                digest.as_bytes().as_slice(),
                labels.season,
                labels.episode,
                labels.edition,
            ],
            |row| {
                Ok(VideoIngest {
                    video_id: digest.to_hex().to_string(),
                    frame_count: row.get(0)?,
                    changed: false,
                })
            },
        )
        .optional()?)
}
