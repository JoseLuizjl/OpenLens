use crate::media::{MAX_PIXELS, MAX_SIDE};
use crate::{Error, Result};

pub(super) const MAX_SAMPLE_FRAMES: usize = 20_000;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct SampledVideo {
    pub width: u32,
    pub height: u32,
    pub time_base_numerator: u32,
    pub time_base_denominator: u32,
    pub frames: Vec<SampledFrame>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct SampledFrame {
    pub pts: i64,
    pub pixel_sha256: [u8; 32],
}

impl SampledVideo {
    pub(super) fn parse(output: &str) -> Result<Self> {
        let mut dimensions = None;
        let mut time_base = None;
        let mut sha256 = false;
        let mut frames: Vec<SampledFrame> = Vec::new();

        for line in output.lines() {
            if let Some(value) = line.strip_prefix("#dimensions 0: ") {
                let (width, height) = positive_pair(value, 'x')?;
                check_dimensions(width, height)?;
                if dimensions.replace((width, height)).is_some() {
                    return Err(invalid_manifest());
                }
            } else if let Some(value) = line.strip_prefix("#tb 0: ") {
                if time_base.replace(positive_pair(value, '/')?).is_some() {
                    return Err(invalid_manifest());
                }
            } else if line == "#hash: SHA256" {
                sha256 = true;
            } else if !line.starts_with('#') && !line.trim().is_empty() {
                let (width, height) = dimensions.ok_or_else(invalid_manifest)?;
                if !sha256 || time_base.is_none() {
                    return Err(invalid_manifest());
                }
                let frame = parse_frame(line, u64::from(width) * u64::from(height) * 4)?;
                if frames
                    .last()
                    .is_some_and(|previous| previous.pts >= frame.pts)
                {
                    return Err(Error::InvalidInput(
                        "video samples must have strictly increasing presentation timestamps"
                            .into(),
                    ));
                }
                if frames.len() == MAX_SAMPLE_FRAMES {
                    return Err(Error::InvalidInput(format!(
                        "video produced more than {MAX_SAMPLE_FRAMES} sampled frames"
                    )));
                }
                frames.push(frame);
            }
        }

        let (width, height) = dimensions.ok_or_else(invalid_manifest)?;
        let (time_base_numerator, time_base_denominator) =
            time_base.ok_or_else(invalid_manifest)?;
        if frames.is_empty() {
            return Err(Error::InvalidInput(
                "video contained no sampled frames".into(),
            ));
        }
        Ok(Self {
            width,
            height,
            time_base_numerator,
            time_base_denominator,
            frames,
        })
    }
}

pub(super) fn check_dimensions(width: u32, height: u32) -> Result<()> {
    if width == 0
        || height == 0
        || width.max(height) > MAX_SIDE
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(Error::InvalidInput(
            "video frame dimensions exceed the supported decode limits".into(),
        ));
    }
    Ok(())
}

pub(super) fn positive_pair(value: &str, separator: char) -> Result<(u32, u32)> {
    let (first, second) = value.split_once(separator).ok_or_else(invalid_manifest)?;
    let first = first.parse().map_err(|_| invalid_manifest())?;
    let second = second.parse().map_err(|_| invalid_manifest())?;
    if first == 0 || second == 0 {
        return Err(invalid_manifest());
    }
    Ok((first, second))
}

fn parse_frame(line: &str, expected_size: u64) -> Result<SampledFrame> {
    let fields: Vec<_> = line.splitn(7, ',').map(str::trim).collect();
    let ["0", _dts, pts, _duration, size, digest, ..] = fields.as_slice() else {
        return Err(invalid_manifest());
    };
    let pts = pts.parse().map_err(|_| invalid_manifest())?;
    let size: u64 = size.parse().map_err(|_| invalid_manifest())?;
    if size != expected_size
        || digest.len() != 64
        || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(invalid_manifest());
    }
    let mut pixel_sha256 = [0; 32];
    for (index, value) in pixel_sha256.iter_mut().enumerate() {
        *value = u8::from_str_radix(&digest[index * 2..index * 2 + 2], 16)
            .map_err(|_| invalid_manifest())?;
    }
    Ok(SampledFrame { pts, pixel_sha256 })
}

fn invalid_manifest() -> Error {
    Error::InvalidInput("FFmpeg returned an invalid video frame manifest".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str =
        "#format: frame checksums\n#hash: SHA256\n#tb 0: 1/1000\n#dimensions 0: 96x64\n";
    const FIRST: &str = "0, -200, -200, 200, 24576, a4baf174e9eb652f5b90402d643228f02e5168f352596aedeffbb167c11b4823";
    const SECOND: &str =
        "0, 875, 875, 387, 24576, 832e582db6643a8aeb1d956ea055b320cedd9017b75745a6e6d5a1a9443d8108";

    #[test]
    fn keeps_signed_presentation_timestamps_and_original_time_base() {
        let parsed = SampledVideo::parse(&format!("{HEADER}{FIRST}\n{SECOND}\n")).unwrap();
        assert_eq!((parsed.width, parsed.height), (96, 64));
        assert_eq!(
            (parsed.time_base_numerator, parsed.time_base_denominator),
            (1, 1000)
        );
        assert_eq!(parsed.frames.len(), 2);
        assert_eq!(parsed.frames[0].pts, -200);
        assert_eq!(parsed.frames[1].pts, 875);
        assert_eq!(parsed.frames[1].pixel_sha256[0], 0x83);
        assert_eq!(parsed.frames[1].pixel_sha256[31], 0x08);
    }

    #[test]
    fn rejects_ambiguous_timestamps_and_conflicting_pixel_sizes() {
        assert!(SampledVideo::parse(&format!("{HEADER}{SECOND}\n{FIRST}\n")).is_err());
        assert!(SampledVideo::parse(&format!("{HEADER}{FIRST}\n{FIRST}\n")).is_err());
        assert!(
            SampledVideo::parse(&format!("{HEADER}{}", SECOND.replace("24576", "24575"))).is_err()
        );
        assert!(
            SampledVideo::parse(&format!("{}{FIRST}", HEADER.replace("96x64", "20000x64")))
                .is_err()
        );
        assert!(
            SampledVideo::parse(&format!("{}{FIRST}", HEADER.replace("1/1000", "1/0"))).is_err()
        );
    }
}
