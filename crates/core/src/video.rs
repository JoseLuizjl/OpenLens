mod clip;
mod index;
mod labels;
mod manifest;
mod process;
mod similar;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::Deserialize;

use crate::media::MAX_PIXELS;
use crate::{Error, Result};

use manifest::{MAX_SAMPLE_FRAMES, SampledVideo, check_dimensions, positive_pair};

pub(crate) const VIDEO_SCHEMA_VERSION: i64 = 6;
pub use clip::{ClipMatch, ClipSearch};
pub(crate) use index::verify;
pub use index::{VideoFrameMatch, VideoIngest, VideoSearch};
pub(crate) use labels::VIDEO_LABEL_SCHEMA_VERSION;
pub use labels::VideoLabels;
pub(crate) use similar::VIDEO_FINGERPRINT_SCHEMA_VERSION;

const MAX_INTERVAL_SECONDS: u32 = 60;
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const DECODE_TIMEOUT: Duration = Duration::from_secs(600);
const PROBE_OUTPUT_LIMIT: u64 = 32 * 1024;
const FRAME_MANIFEST_LIMIT: u64 = 4 * 1024 * 1024;

pub struct VideoTools {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
}

impl VideoTools {
    pub fn locate(directory: Option<&Path>) -> Result<Self> {
        if let Some(directory) = directory {
            let path =
                std::fs::canonicalize(directory).map_err(|error| Error::io(directory, error))?;
            return Self::in_directory(&path).ok_or_else(|| {
                Error::InvalidInput(format!(
                    "FFmpeg and FFprobe are required in {}",
                    path.display()
                ))
            });
        }
        if let Some(path) = std::env::var_os("PATH")
            && let Some(tools) = std::env::split_paths(&path)
                .filter(|directory| directory.is_absolute())
                .find_map(|directory| Self::in_directory(&directory))
        {
            return Ok(tools);
        }
        Err(Error::InvalidInput(
            "FFmpeg and FFprobe are required on PATH or in the directory passed to --ffmpeg-dir"
                .into(),
        ))
    }

    fn in_directory(directory: &Path) -> Option<Self> {
        let suffix = std::env::consts::EXE_SUFFIX;
        let ffmpeg = directory.join(format!("ffmpeg{suffix}"));
        let ffprobe = directory.join(format!("ffprobe{suffix}"));
        if ffmpeg.is_file() && ffprobe.is_file() {
            Some(Self { ffmpeg, ffprobe })
        } else {
            None
        }
    }

    fn sample(&self, source: &Path, interval_seconds: u32) -> Result<SampledVideo> {
        self.sample_outputs(source, interval_seconds, None)
    }

    fn sample_outputs(
        &self,
        source: &Path,
        interval_seconds: u32,
        thumbnails: Option<&Path>,
    ) -> Result<SampledVideo> {
        if interval_seconds > MAX_INTERVAL_SECONDS {
            return Err(Error::InvalidInput(format!(
                "video frame interval must be at most {MAX_INTERVAL_SECONDS} seconds"
            )));
        }
        let format = format_for(source)?;
        let (numerator, denominator) = self.probe(source, format)?;

        let mut command = Command::new(&self.ffmpeg);
        command.args(["-nostdin", "-xerror", "-copyts", "-filter_threads", "1"]);
        input_options(&mut command, format);
        command
            .arg("-max_pixels")
            .arg(MAX_PIXELS.to_string())
            .arg("-i")
            .arg(source);
        let sampler = if interval_seconds > 0 {
            format!("select=isnan(prev_selected_t)+gte(t-prev_selected_t\\,{interval_seconds})")
        } else {
            "null".into()
        };
        if thumbnails.is_some() {
            let side = similar::THUMBNAIL_SIDE;
            command
                .args(["-filter_complex_threads", "1", "-filter_complex"])
                .arg(format!(
                    "[0:V:0]{sampler},split[reference][preview];\
                     [preview]scale={side}:{side}:flags=area,format=gray[thumbnail]"
                ))
                .args(["-map", "[reference]"]);
        } else {
            command.args(["-map", "0:V:0", "-vf"]).arg(sampler);
        }
        let frame_limit = (MAX_SAMPLE_FRAMES + 1).to_string();
        command
            .arg("-frames:v")
            .arg(&frame_limit)
            .arg("-enc_time_base")
            .arg(format!("{numerator}/{denominator}"))
            .args([
                "-fps_mode",
                "passthrough",
                "-avoid_negative_ts",
                "disabled",
                "-sn",
                "-an",
                "-dn",
                "-c:v",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-threads:v",
                "1",
                "-f",
                "framehash",
                "-hash",
                "sha256",
                "pipe:1",
            ]);
        if let Some(path) = thumbnails {
            command
                .args(["-map", "[thumbnail]", "-frames:v"])
                .arg(frame_limit)
                .args([
                    "-fps_mode",
                    "passthrough",
                    "-avoid_negative_ts",
                    "disabled",
                    "-c:v",
                    "rawvideo",
                    "-pix_fmt",
                    "gray",
                    "-threads:v",
                    "1",
                    "-f",
                    "rawvideo",
                ])
                .arg(path);
        }
        let output = process::run(&mut command, DECODE_TIMEOUT, FRAME_MANIFEST_LIMIT)?;
        let manifest = std::str::from_utf8(&output)
            .map_err(|_| Error::InvalidInput("FFmpeg frame metadata is not UTF-8".into()))?;
        let sampled = SampledVideo::parse(manifest)?;
        if u64::from(numerator) * u64::from(sampled.time_base_denominator)
            != u64::from(sampled.time_base_numerator) * u64::from(denominator)
        {
            return Err(Error::InvalidInput(
                "FFmpeg changed the video presentation time base".into(),
            ));
        }
        Ok(sampled)
    }

    fn probe(&self, source: &Path, format: &str) -> Result<(u32, u32)> {
        let mut command = Command::new(&self.ffprobe);
        input_options(&mut command, format);
        command
            .args([
                "-select_streams",
                "V:0",
                "-show_entries",
                "stream=width,height,time_base",
                "-of",
                "json",
            ])
            .arg(source);
        let output = process::run(&mut command, PROBE_TIMEOUT, PROBE_OUTPUT_LIMIT)?;
        let metadata: StreamProbe = serde_json::from_slice(&output).map_err(|_| {
            Error::InvalidInput("FFprobe returned invalid video stream metadata".into())
        })?;
        let [stream] = metadata.streams.as_slice() else {
            return Err(Error::InvalidInput(
                "video has no primary image stream".into(),
            ));
        };
        check_dimensions(stream.width, stream.height)?;
        positive_pair(&stream.time_base, '/')
    }
}

#[derive(Deserialize)]
struct StreamProbe {
    streams: Vec<FrameDimensions>,
}

#[derive(Deserialize)]
struct FrameDimensions {
    width: u32,
    height: u32,
    time_base: String,
}

fn format_for(path: &Path) -> Result<&'static str> {
    match path
        .extension()
        .and_then(OsStr::to_str)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("mp4") => Ok("mov"),
        Some("mkv" | "webm") => Ok("matroska"),
        _ => Err(Error::InvalidInput(
            "video input supports MP4, MKV, and WebM files".into(),
        )),
    }
}

fn input_options(command: &mut Command, format: &str) {
    command.args([
        "-v",
        "error",
        "-max_alloc",
        "167772160",
        "-protocol_whitelist",
        "file,pipe",
        "-threads",
        "1",
        "-f",
        format,
    ]);
    if format == "mov" {
        command.args(["-enable_drefs", "0", "-use_absolute_path", "0"]);
    }
}
