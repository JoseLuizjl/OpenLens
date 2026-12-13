use serde::Serialize;

use crate::index::require_collection;
use crate::{Error, Index};

#[derive(Debug, Serialize)]
pub struct DuplicateOccurrence<'a> {
    pub schema_version: &'static str,
    pub collection: &'a str,
    pub generation: i64,
    pub asset_id: String,
    pub byte_hash: String,
    pub path: String,
    pub observed_at: String,
    pub earliest_observed_at: String,
    pub occurrence_count: i64,
}

impl Index {
    pub fn visit_duplicate_occurrences<E: From<Error>>(
        &mut self,
        collection: &str,
        mut visit: impl FnMut(DuplicateOccurrence<'_>) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let snapshot = self.connection.transaction().map_err(Error::from)?;
        require_collection(&snapshot, collection)?;
        let generation = snapshot
            .query_row(
                "SELECT generation FROM index_state WHERE singleton = 1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map_err(Error::from)?;
        {
            let mut statement = snapshot
                .prepare(
                    "SELECT pixel_hash, byte_hash, path, observed_at, earliest, occurrence_count
                     FROM (
                         SELECT e.pixel_hash, o.byte_hash, o.path, o.observed_at,
                                min(o.observed_at) OVER family AS earliest,
                                count(*) OVER family AS occurrence_count
                         FROM occurrences o JOIN encodings e USING (byte_hash)
                         WHERE o.collection = ?1
                         WINDOW family AS (PARTITION BY e.pixel_hash)
                     )
                     WHERE occurrence_count > 1
                     ORDER BY pixel_hash, observed_at, path",
                )
                .map_err(Error::from)?;
            let occurrences = statement
                .query_map([collection], |row| {
                    let pixel_hash = blake3::Hash::from_bytes(row.get(0)?);
                    let byte_hash = blake3::Hash::from_bytes(row.get(1)?);
                    Ok(DuplicateOccurrence {
                        schema_version: "1.0",
                        collection,
                        generation,
                        asset_id: pixel_hash.to_hex().to_string(),
                        byte_hash: byte_hash.to_hex().to_string(),
                        path: row.get(2)?,
                        observed_at: row.get(3)?,
                        earliest_observed_at: row.get(4)?,
                        occurrence_count: row.get(5)?,
                    })
                })
                .map_err(Error::from)?;
            for occurrence in occurrences {
                visit(occurrence.map_err(Error::from)?)?;
            }
        }
        snapshot.commit().map_err(Error::from)?;
        Ok(())
    }
}
