use rusqlite::params;

use crate::index::require_collection;
use crate::search::validate_occurrence_limit;
use crate::{Error, Index, Result};

pub struct AssetOccurrence {
    pub path: String,
    pub observed_at: String,
}

pub enum AssetOccurrences {
    Page {
        asset_id: String,
        generation: i64,
        occurrence_count: i64,
        next_offset: Option<i64>,
        occurrences: Vec<AssetOccurrence>,
    },
    NotIndexed,
    GenerationChanged,
}

impl Index {
    pub fn asset_occurrences(
        &mut self,
        collection: &str,
        asset_id: &str,
        limit: u32,
        offset: i64,
        expected_generation: Option<i64>,
    ) -> Result<AssetOccurrences> {
        validate_occurrence_limit(limit)?;
        if offset < 0
            || expected_generation.is_some_and(|generation| generation < 0)
            || (offset > 0 && expected_generation.is_none())
        {
            return Err(Error::InvalidInput(
                "use a nonnegative offset and include the generation for later pages".into(),
            ));
        }
        let asset = blake3::Hash::from_hex(asset_id)
            .map_err(|_| Error::InvalidInput("asset ID must be a 64-digit hex digest".into()))?;
        let snapshot = self.connection.transaction()?;
        require_collection(&snapshot, collection)?;
        let generation = snapshot.query_row(
            "SELECT generation FROM index_state WHERE singleton = 1",
            [],
            |row| row.get(0),
        )?;
        if expected_generation.is_some_and(|expected| expected != generation) {
            return Ok(AssetOccurrences::GenerationChanged);
        }

        let digest = asset.as_bytes().as_slice();
        let occurrence_count: i64 = snapshot.query_row(
            "SELECT count(*) FROM encodings e JOIN occurrences o USING (byte_hash)
             WHERE e.pixel_hash = ?1 AND o.collection = ?2",
            params![digest, collection],
            |row| row.get(0),
        )?;
        if occurrence_count == 0 {
            return Ok(AssetOccurrences::NotIndexed);
        }
        let occurrences = {
            let mut statement = snapshot.prepare(
                "SELECT o.path, o.observed_at FROM encodings e JOIN occurrences o USING (byte_hash)
                 WHERE e.pixel_hash = ?1 AND o.collection = ?2
                 ORDER BY o.path LIMIT ?3 OFFSET ?4",
            )?;
            statement
                .query_map(params![digest, collection, limit, offset], |row| {
                    Ok(AssetOccurrence {
                        path: row.get(0)?,
                        observed_at: row.get(1)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        snapshot.commit()?;
        let page_size = i64::from(limit);
        let next_offset = (offset < occurrence_count - page_size).then(|| offset + page_size);
        Ok(AssetOccurrences::Page {
            asset_id: asset.to_hex().to_string(),
            generation,
            occurrence_count,
            next_offset,
            occurrences,
        })
    }
}
