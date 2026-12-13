use std::collections::{BTreeMap, HashSet, btree_map::Entry};
use std::fs;
use std::path::Path;
use std::time::Instant;

use rusqlite::{Connection, Row, params};
use serde::Serialize;

use super::manifest::SampledVideo;
use super::{VIDEO_SCHEMA_VERSION, VideoTools};
use crate::index::{require_collection, schema_version};
use crate::search::validate_occurrence_limit;
use crate::{Error, Index, Result, SearchStatus};

const MAX_CLIP_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_QUERY_SAMPLES: usize = 512;
const MAX_FRAME_POSTINGS: usize = 96;
const MIN_ALIGNED_FRAMES: usize = 3;
const OFFSET_BIN_US: i128 = 20_000;

#[derive(Debug, Serialize)]
pub struct ClipSearch {
    pub schema_version: &'static str,
    pub intent: &'static str,
    pub status: SearchStatus,
    pub collection: String,
    pub generation: i64,
    pub query_frames: usize,
    pub distinct_frames_considered: usize,
    pub common_frames_skipped: usize,
    pub query_time_base_numerator: u32,
    pub query_time_base_denominator: u32,
    pub matches: Vec<ClipMatch>,
    pub elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
pub struct ClipMatch {
    pub video_id: String,
    pub path: String,
    pub title: String,
    pub reference_start_pts: i64,
    pub reference_end_pts: i64,
    pub reference_time_base_numerator: u32,
    pub reference_time_base_denominator: u32,
    pub timestamp_start_seconds: f64,
    pub timestamp_end_seconds: f64,
    pub query_start_pts: i64,
    pub query_end_pts: i64,
    pub matched_frames: usize,
    pub offset_seconds: f64,
    pub max_alignment_error_ms: f64,
    pub verification: &'static str,
    pub confidence: Option<f64>,
}

struct FramePosting {
    occurrence: i64,
    id: [u8; 32],
    path: String,
    title: String,
    pts: i64,
    first_pts: i64,
    numerator: u32,
    denominator: u32,
}

struct VideoEvidence {
    reference: FramePosting,
    offsets: BTreeMap<i128, Vec<FrameLink>>,
}

#[derive(Clone, Copy)]
struct FrameLink {
    query_pts: i64,
    reference_pts: i64,
    offset: i128,
}

struct Alignment {
    start: FrameLink,
    end: FrameLink,
    count: usize,
    offset: i128,
    max_error: i128,
}

impl Index {
    pub fn search_video_clip(
        &mut self,
        clip: &Path,
        collection: &str,
        limit: u32,
        tools: &VideoTools,
    ) -> Result<ClipSearch> {
        validate_occurrence_limit(limit)?;
        let started = Instant::now();
        let metadata = fs::symlink_metadata(clip).map_err(|error| Error::io(clip, error))?;
        if !metadata.is_file() || !(1..=MAX_CLIP_BYTES).contains(&metadata.len()) {
            return Err(Error::InvalidInput(
                "clip search requires a non-empty video file up to 1 GiB".into(),
            ));
        }
        let path = fs::canonicalize(clip).map_err(|error| Error::io(clip, error))?;
        let clip = tools.sample(&path, 0)?;

        let snapshot = self.connection.transaction()?;
        if schema_version(&snapshot)? < VIDEO_SCHEMA_VERSION {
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
        let (evidence, distinct_frames_considered, common_frames_skipped) =
            gather_evidence(&snapshot, &clip, collection)?;
        snapshot.commit()?;

        let mut matches: Vec<_> = evidence.into_values().filter_map(best_match).collect();
        matches.sort_by(|left, right| {
            right
                .matched_frames
                .cmp(&left.matched_frames)
                .then_with(|| {
                    left.max_alignment_error_ms
                        .total_cmp(&right.max_alignment_error_ms)
                })
                .then_with(|| left.path.cmp(&right.path))
                .then_with(|| left.reference_start_pts.cmp(&right.reference_start_pts))
        });
        matches.truncate(limit as usize);
        let status = if !matches.is_empty() {
            SearchStatus::Match
        } else if distinct_frames_considered.saturating_sub(common_frames_skipped)
            < MIN_ALIGNED_FRAMES
            || common_frames_skipped > 0
            || clip.frames.len() > MAX_QUERY_SAMPLES
        {
            SearchStatus::Partial
        } else {
            SearchStatus::NoMatch
        };
        Ok(ClipSearch {
            schema_version: "1.0",
            intent: "video",
            status,
            collection: collection.into(),
            generation,
            query_frames: clip.frames.len(),
            distinct_frames_considered,
            common_frames_skipped,
            query_time_base_numerator: clip.time_base_numerator,
            query_time_base_denominator: clip.time_base_denominator,
            matches,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }
}

fn gather_evidence(
    connection: &Connection,
    clip: &SampledVideo,
    collection: &str,
) -> Result<(BTreeMap<i64, VideoEvidence>, usize, usize)> {
    let mut statement = connection.prepare(
        "SELECT v.id, v.byte_hash, v.path, v.title, f.pts, v.first_pts,
                v.time_base_numerator, v.time_base_denominator
         FROM video_frames f JOIN indexed_videos v ON f.video_id = v.id
         WHERE f.pixel_sha256 = ?1 AND v.collection = ?2 AND v.width = ?3 AND v.height = ?4
         LIMIT ?5",
    )?;
    let mut videos = BTreeMap::new();
    let mut hashes = HashSet::new();
    let mut common = 0;
    let sample_count = clip.frames.len().min(MAX_QUERY_SAMPLES);
    for position in 0..sample_count {
        let frame = &clip.frames[position * clip.frames.len() / sample_count];
        if !hashes.insert(frame.pixel_sha256) {
            continue;
        }
        let postings = statement
            .query_map(
                params![
                    frame.pixel_sha256.as_slice(),
                    collection,
                    clip.width,
                    clip.height,
                    (MAX_FRAME_POSTINGS + 1) as u32
                ],
                read_posting,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if postings.len() > MAX_FRAME_POSTINGS {
            common += 1;
            continue;
        }
        let query_time = relative_us(
            frame.pts,
            clip.frames[0].pts,
            clip.time_base_numerator,
            clip.time_base_denominator,
        );
        for posting in postings {
            if posting.numerator == 0 || posting.denominator == 0 {
                return Err(Error::InvalidIndex(
                    "invalid indexed video time base".into(),
                ));
            }
            let reference_time = relative_us(
                posting.pts,
                posting.first_pts,
                posting.numerator,
                posting.denominator,
            );
            let offset = reference_time - query_time;
            let link = FrameLink {
                query_pts: frame.pts,
                reference_pts: posting.pts,
                offset,
            };
            let video = match videos.entry(posting.occurrence) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(VideoEvidence {
                    reference: posting,
                    offsets: BTreeMap::new(),
                }),
            };
            video
                .offsets
                .entry(offset.div_euclid(OFFSET_BIN_US))
                .or_default()
                .push(link);
        }
    }
    Ok((videos, hashes.len(), common))
}

fn read_posting(row: &Row<'_>) -> rusqlite::Result<FramePosting> {
    Ok(FramePosting {
        occurrence: row.get(0)?,
        id: row.get(1)?,
        path: row.get(2)?,
        title: row.get(3)?,
        pts: row.get(4)?,
        first_pts: row.get(5)?,
        numerator: row.get(6)?,
        denominator: row.get(7)?,
    })
}

fn best_match(video: VideoEvidence) -> Option<ClipMatch> {
    let best = video
        .offsets
        .iter()
        .filter_map(|(key, first)| {
            let second = video.offsets.get(&(key + 1)).map_or(&[][..], Vec::as_slice);
            align(first, second)
        })
        .max_by(|left, right| {
            left.count
                .cmp(&right.count)
                .then_with(|| right.max_error.cmp(&left.max_error))
                .then_with(|| right.start.reference_pts.cmp(&left.start.reference_pts))
        })?;
    let reference = video.reference;
    let seconds = |pts| {
        relative_us(
            pts,
            reference.first_pts,
            reference.numerator,
            reference.denominator,
        ) as f64
            / 1_000_000.0
    };
    Some(ClipMatch {
        video_id: blake3::Hash::from_bytes(reference.id).to_hex().to_string(),
        path: reference.path,
        title: reference.title,
        reference_start_pts: best.start.reference_pts,
        reference_end_pts: best.end.reference_pts,
        reference_time_base_numerator: reference.numerator,
        reference_time_base_denominator: reference.denominator,
        timestamp_start_seconds: seconds(best.start.reference_pts),
        timestamp_end_seconds: seconds(best.end.reference_pts),
        query_start_pts: best.start.query_pts,
        query_end_pts: best.end.query_pts,
        matched_frames: best.count,
        offset_seconds: best.offset as f64 / 1_000_000.0,
        max_alignment_error_ms: best.max_error as f64 / 1_000.0,
        verification: "ordered_exact_decoded_frames",
        confidence: None,
    })
}

fn align(first: &[FrameLink], second: &[FrameLink]) -> Option<Alignment> {
    if first.len() + second.len() < MIN_ALIGNED_FRAMES {
        return None;
    }
    let mut links: Vec<_> = first.iter().chain(second).copied().collect();
    links.sort_unstable_by_key(|link| (link.query_pts, link.reference_pts));
    let start = links[0];
    let mut end = start;
    let mut count = 1;
    let mut min_offset = start.offset;
    let mut max_offset = start.offset;
    for link in links.into_iter().skip(1) {
        if link.query_pts <= end.query_pts || link.reference_pts <= end.reference_pts {
            continue;
        }
        count += 1;
        end = link;
        min_offset = min_offset.min(link.offset);
        max_offset = max_offset.max(link.offset);
    }
    if count < MIN_ALIGNED_FRAMES {
        return None;
    }
    let max_error = (max_offset - min_offset + 1) / 2;
    Some(Alignment {
        start,
        end,
        count,
        offset: min_offset + max_error,
        max_error,
    })
}

fn relative_us(pts: i64, first: i64, numerator: u32, denominator: u32) -> i128 {
    (i128::from(pts) - i128::from(first)) * i128::from(numerator) * 1_000_000
        / i128::from(denominator)
}
