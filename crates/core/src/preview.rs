use std::path::Path;

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use rusqlite::params;

use crate::index::require_collection;
use crate::media::{decode, read_image_bytes};
use crate::{Error, Index, Result};

const MAX_PREVIEW_SIDE: u32 = 512;
const PREVIEW_SOURCE_LIMIT: u32 = 8;

pub enum AssetPreview {
    Available(Vec<u8>),
    NotIndexed,
    SourceUnavailable,
}

impl Index {
    pub fn asset_preview(&mut self, collection: &str, asset_id: &str) -> Result<AssetPreview> {
        let asset = blake3::Hash::from_hex(asset_id)
            .map_err(|_| Error::InvalidInput("asset ID must be a 64-digit hex digest".into()))?;
        let snapshot = self.connection.transaction()?;
        require_collection(&snapshot, collection)?;
        let sources = {
            let mut statement = snapshot.prepare(
                "SELECT o.path, e.byte_hash FROM encodings e JOIN occurrences o USING (byte_hash)
                 WHERE o.collection = ?1 AND e.pixel_hash = ?2
                 ORDER BY o.path LIMIT ?3",
            )?;
            let rows = statement.query_map(
                params![
                    collection,
                    asset.as_bytes().as_slice(),
                    PREVIEW_SOURCE_LIMIT
                ],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, [u8; 32]>(1)?)),
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        snapshot.commit()?;

        if sources.is_empty() {
            return Ok(AssetPreview::NotIndexed);
        }
        for (path, digest) in sources {
            let Ok(bytes) = read_image_bytes(Path::new(&path)) else {
                continue;
            };
            if blake3::hash(&bytes).as_bytes() == &digest {
                return encode_preview(&bytes).map(AssetPreview::Available);
            }
        }
        Ok(AssetPreview::SourceUnavailable)
    }
}

fn encode_preview(bytes: &[u8]) -> Result<Vec<u8>> {
    let source = decode(bytes)?;
    let image = if source.width().max(source.height()) > MAX_PREVIEW_SIDE {
        source.thumbnail(MAX_PREVIEW_SIDE, MAX_PREVIEW_SIDE)
    } else {
        source
    };
    let pixels = image.into_rgba8();
    let mut png = Vec::new();
    PngEncoder::new(&mut png).write_image(
        pixels.as_raw(),
        pixels.width(),
        pixels.height(),
        ExtendedColorType::Rgba8,
    )?;
    Ok(png)
}
