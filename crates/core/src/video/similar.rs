use std::collections::BinaryHeap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use image::{DynamicImage, GrayImage, RgbaImage, imageops};
use rusqlite::{Connection, params};

use super::{VideoTools, manifest::SampledVideo};
use crate::perceptual::{BinaryDistances, BinaryFingerprints};
use crate::{Error, Result};

pub(crate) const VIDEO_FINGERPRINT_SCHEMA_VERSION: i64 = 9;
pub(super) const THUMBNAIL_SIDE: u32 = 64;
const THUMBNAIL_BYTES: usize = (THUMBNAIL_SIDE * THUMBNAIL_SIDE) as usize;
const MAX_SCANNED_FRAMES: usize = 100_000;

pub(super) struct IndexedFrames {
    pub video: SampledVideo,
    pub fingerprints: Vec<Option<BinaryFingerprints>>,
}

impl VideoTools {
    pub(super) fn sample_indexed(&self, path: &Path, interval: u32) -> Result<IndexedFrames> {
        let directory = tempfile::tempdir().map_err(|error| Error::io(path, error))?;
        let thumbnails = directory.path().join("thumbnails.gray");
        let video = self.sample_outputs(path, interval, Some(&thumbnails))?;
        let file = File::open(&thumbnails).map_err(|error| Error::io(path, error))?;
        let size = file
            .metadata()
            .map_err(|error| Error::io(path, error))?
            .len();
        if size != (video.frames.len() * THUMBNAIL_BYTES) as u64 {
            return Err(Error::InvalidInput(
                "FFmpeg returned a different number of thumbnails and frame timestamps".into(),
            ));
        }
        let mut reader = BufReader::new(file);
        let mut pixels = [0; THUMBNAIL_BYTES];
        let mut fingerprints = Vec::with_capacity(video.frames.len());
        for _ in &video.frames {
            reader
                .read_exact(&mut pixels)
                .map_err(|error| Error::io(path, error))?;
            let image = GrayImage::from_raw(THUMBNAIL_SIDE, THUMBNAIL_SIDE, pixels.to_vec())
                .expect("each thumbnail contains exactly one frame");
            let fingerprint =
                BinaryFingerprints::from_image(&DynamicImage::ImageLuma8(image), false)?;
            fingerprints.push(fingerprint.usable_pdq().is_some().then_some(fingerprint));
        }
        Ok(IndexedFrames {
            video,
            fingerprints,
        })
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Candidate {
    pub scores: BinaryDistances,
    pub video_id: i64,
    pub pts: i64,
}

pub(super) fn find(
    connection: &Connection,
    collection: &str,
    pixels: RgbaImage,
    limit: u32,
) -> Result<(Vec<Candidate>, bool)> {
    let gray = DynamicImage::ImageRgba8(pixels).into_luma8();
    let thumbnail = imageops::resize(
        &gray,
        THUMBNAIL_SIDE,
        THUMBNAIL_SIDE,
        imageops::FilterType::Triangle,
    );
    let query = BinaryFingerprints::from_image(&DynamicImage::ImageLuma8(thumbnail), false)?;
    if query.usable_pdq().is_none() {
        return Ok((Vec::new(), false));
    }

    let mut statement = connection.prepare(
        "SELECT f.video_id, f.pts, f.pdq, f.quality, f.phash, f.dhash
           FROM indexed_videos v CROSS JOIN video_frame_fingerprints f ON f.video_id = v.id
          WHERE v.collection = ?1 ORDER BY v.id, f.pts LIMIT ?2",
    )?;
    let mut rows = statement.query(params![collection, (MAX_SCANNED_FRAMES + 1) as u32])?;
    let mut best = BinaryHeap::new();
    let mut scanned = 0;
    while let Some(row) = rows.next()? {
        if scanned == MAX_SCANNED_FRAMES {
            return Ok((best.into_sorted_vec(), true));
        }
        scanned += 1;
        let Some(scores) = query.distances(&row.get(2)?, row.get(3)?, &row.get(4)?, &row.get(5)?)
        else {
            continue;
        };
        let candidate = Candidate {
            scores,
            video_id: row.get(0)?,
            pts: row.get(1)?,
        };
        if best.len() < limit as usize {
            best.push(candidate);
        } else if let Some(mut worst) = best.peek_mut()
            && candidate < *worst
        {
            *worst = candidate;
        }
    }
    Ok((best.into_sorted_vec(), false))
}
