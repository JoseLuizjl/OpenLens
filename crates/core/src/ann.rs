use std::path::Path;

use rusqlite::Connection;

use crate::index::schema_version;
use crate::vectors::{read_segment_bytes, segment_directory, segment_path};
use crate::{Error, Result};

const MAX_GRAPH_BYTES: usize = 256 * 1024 * 1024;
const MAX_NODES: usize = 250_000;
const GRAPH_FOLDER: &str = "ann-v1";
const MAGIC: &[u8; 8] = b"OLANN1LE";
const HEADER_SIZE: usize = 8 + 8 + 32 + 32 + 4;

struct GraphRecord {
    generation: i64,
    digest: [u8; 32],
    bytes: usize,
    nodes: usize,
}

impl GraphRecord {
    fn read(row: &rusqlite::Row<'_>, start: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            generation: row.get(start)?,
            digest: row.get(start + 1)?,
            bytes: row.get::<_, u32>(start + 2)? as usize,
            nodes: row.get::<_, u32>(start + 3)? as usize,
        })
    }

    fn read_file(&self, directory: &Path, space: &[u8; 32], collection: &str) -> Result<Vec<u8>> {
        let offset = HEADER_SIZE + 32 * self.nodes.min(MAX_NODES);
        if !(1..=MAX_NODES).contains(&self.nodes)
            || !(offset + 1..=MAX_GRAPH_BYTES).contains(&self.bytes)
        {
            return Err(Error::InvalidIndex("invalid ANN segment bounds".into()));
        }
        let root = segment_directory(directory, GRAPH_FOLDER)?;
        let path = segment_path(&root, &self.digest, "ann");
        let data = read_segment_bytes(&path, &self.digest, self.bytes)?;
        if &data[..8] != MAGIC
            || data[8..16] != self.generation.to_le_bytes()
            || &data[16..48] != space
            || &data[48..80] != blake3::hash(collection.as_bytes()).as_bytes()
            || data[80..84] != (self.nodes as u32).to_le_bytes()
        {
            return Err(Error::InvalidIndex(
                "incompatible ANN segment header".into(),
            ));
        }
        Ok(data)
    }
}

pub(crate) fn verify(connection: &Connection, directory: &Path) -> Result<()> {
    if schema_version(connection)? < 4 {
        return Ok(());
    }
    let mut stmt = connection.prepare(
        "SELECT collection, space_id, generation, segment, bytes, nodes FROM ann_graphs_v1",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        GraphRecord::read(row, 2)?.read_file(directory, &row.get(1)?, &row.get::<_, String>(0)?)?;
    }
    Ok(())
}

#[cfg(feature = "ann")]
mod usearch_backend {
    use std::time::Instant;

    use rusqlite::{OptionalExtension, TransactionBehavior, params};
    use serde::Serialize;
    use usearch::{Index as Graph, IndexOptions, MetricKind, ScalarKind};

    use super::*;
    use crate::Index;
    use crate::index::require_collection;
    use crate::models::{Metric, ModelManifest};
    use crate::vectors::{VectorSpace, check_space, publish_segment, read_segment};

    const CONNECTIVITY: usize = 16;
    const EXPANSION_ADD: usize = 128;
    const EXPANSION_SEARCH: usize = 64;
    const ELIGIBLE: &str = "FROM vector_features_v1 f
        WHERE f.space_id = ?1 AND EXISTS (
            SELECT 1 FROM encodings e JOIN occurrences o ON o.byte_hash = e.byte_hash
            WHERE e.pixel_hash = f.pixel_hash AND o.collection = ?2
        )";

    #[derive(Debug, Serialize)]
    pub struct AnnBuildReport {
        pub collection: String,
        pub model_id: String,
        pub revision: String,
        pub generation: i64,
        pub nodes: usize,
        pub segment_bytes: usize,
        pub elapsed_ms: f64,
    }

    impl Index {
        pub fn build_ann(
            &mut self,
            collection: &str,
            manifest: &ModelManifest,
        ) -> Result<AnnBuildReport> {
            let started = Instant::now();
            let space = VectorSpace::from_manifest(manifest)?;
            self.connection.pragma_update(None, "synchronous", "FULL")?;
            let snapshot = self.connection.transaction()?;
            require_collection(&snapshot, collection)?;
            check_space(&snapshot, &space)?;
            let generation = current_generation(&snapshot)?;
            let (nodes, data) = build(&snapshot, &self.directory, collection, generation, &space)?;
            snapshot.commit()?;

            let publication = self
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            if current_generation(&publication)? != generation {
                return Err(Error::InvalidIndex(
                    "index changed during ANN build; run index build-ann again".into(),
                ));
            }
            let digest = blake3::hash(&data);
            publish_segment(
                &self.directory,
                GRAPH_FOLDER,
                "ann",
                digest.as_bytes(),
                &data,
            )?;
            publication.execute(
                "INSERT INTO ann_graphs_v1 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(collection, space_id) DO UPDATE SET generation = excluded.generation,
                    segment = excluded.segment, bytes = excluded.bytes, nodes = excluded.nodes",
                params![
                    collection,
                    space.identity.as_slice(),
                    generation,
                    digest.as_bytes().as_slice(),
                    data.len() as u32,
                    nodes as u32
                ],
            )?;
            publication.commit()?;
            Ok(AnnBuildReport {
                collection: collection.into(),
                model_id: manifest.id.clone(),
                revision: manifest.revision.clone(),
                generation,
                nodes,
                segment_bytes: data.len(),
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            })
        }
    }

    fn current_generation(connection: &Connection) -> Result<i64> {
        Ok(connection.query_row(
            "SELECT generation FROM index_state WHERE singleton = 1",
            [],
            |row| row.get(0),
        )?)
    }

    fn build(
        connection: &Connection,
        directory: &Path,
        collection: &str,
        generation: i64,
        space: &VectorSpace,
    ) -> Result<(usize, Vec<u8>)> {
        let eligibility = params![space.identity.as_slice(), collection];
        let nodes =
            connection.query_row(&format!("SELECT count(*) {ELIGIBLE}"), eligibility, |row| {
                row.get::<_, u32>(0)
            })? as usize;
        if nodes == 0 {
            return Err(Error::InvalidInput(
                "collection has no embeddings for this model revision".into(),
            ));
        }
        let max_nodes =
            MAX_NODES.min((MAX_GRAPH_BYTES - HEADER_SIZE) / (4 * space.dimensions + 256));
        if nodes > max_nodes {
            return Err(Error::InvalidInput(format!(
                "ANN graph exceeds the build budget of {max_nodes} vectors for this model"
            )));
        }
        let graph = Graph::new(&options(space)).map_err(native_error)?;
        graph
            .reserve_capacity_and_threads(nodes, 1)
            .map_err(native_error)?;
        let mut data = Vec::with_capacity(HEADER_SIZE + 32 * nodes);
        data.extend_from_slice(MAGIC);
        data.extend_from_slice(&generation.to_le_bytes());
        data.extend_from_slice(&space.identity);
        data.extend_from_slice(blake3::hash(collection.as_bytes()).as_bytes());
        data.extend_from_slice(&(nodes as u32).to_le_bytes());
        let mut stmt = connection.prepare(&format!(
            "SELECT f.pixel_hash, f.segment {ELIGIBLE} ORDER BY f.pixel_hash"
        ))?;
        let mut rows = stmt.query(eligibility)?;
        let mut key = 0u64;
        while let Some(row) = rows.next()? {
            let asset = row.get(0)?;
            let values = read_segment(
                directory,
                &row.get(1)?,
                &space.identity,
                &asset,
                space.dimensions,
            )?;
            graph.add(key, &values).map_err(native_error)?;
            data.extend_from_slice(&asset);
            key += 1;
        }
        let offset = data.len();
        let length = offset
            .checked_add(graph.serialized_length())
            .filter(|&size| size <= MAX_GRAPH_BYTES)
            .ok_or_else(|| {
                Error::InvalidInput("serialized ANN graph exceeds the 256 MiB segment limit".into())
            })?;
        data.resize(length, 0);
        graph
            .save_to_buffer(&mut data[offset..])
            .map_err(native_error)?;
        Ok((nodes, data))
    }

    pub(crate) fn shortlist(
        connection: &Connection,
        directory: &Path,
        collection: &str,
        generation: i64,
        space: &VectorSpace,
        query: &[f32],
        limit: usize,
    ) -> Result<Vec<[u8; 32]>> {
        let missing = || {
            Error::InvalidIndex(
                "no ANN snapshot for this collection and revision; run index build-ann".into(),
            )
        };
        if schema_version(connection)? < 4 {
            return Err(missing());
        }
        check_space(connection, space)?;
        let record = connection.query_row(
            "SELECT generation, segment, bytes, nodes FROM ann_graphs_v1 WHERE collection = ?1 AND space_id = ?2",
            params![collection, space.identity.as_slice()],
            |row| GraphRecord::read(row, 0),
        ).optional()?.ok_or_else(missing)?;
        if record.generation != generation {
            return Err(Error::InvalidIndex(
                "ANN snapshot is stale; run index build-ann again".into(),
            ));
        }
        let data = record.read_file(directory, &space.identity, collection)?;
        let boundary = HEADER_SIZE + 32 * record.nodes;
        let graph = Graph::new(&options(space)).map_err(native_error)?;
        graph
            .load_from_buffer(&data[boundary..])
            .map_err(native_error)?;
        if graph.dimensions() != space.dimensions
            || graph.size() != record.nodes
            || graph.metric_kind() != metric(space.metric)
            || graph.scalar_kind() != ScalarKind::F32
        {
            return Err(Error::InvalidIndex(
                "USearch graph disagrees with the ANN manifest".into(),
            ));
        }
        let count = (4 * limit).min(record.nodes);
        let matches = graph.search(query, count).map_err(native_error)?;
        let assets = data[HEADER_SIZE..boundary].as_chunks::<32>().0;
        matches
            .keys
            .into_iter()
            .map(|key| {
                usize::try_from(key)
                    .ok()
                    .and_then(|key| assets.get(key))
                    .copied()
                    .ok_or_else(|| {
                        Error::InvalidIndex("USearch key does not identify an ANN member".into())
                    })
            })
            .collect()
    }

    fn options(space: &VectorSpace) -> IndexOptions {
        IndexOptions {
            dimensions: space.dimensions,
            metric: metric(space.metric),
            quantization: ScalarKind::F32,
            connectivity: CONNECTIVITY,
            expansion_add: EXPANSION_ADD,
            expansion_search: EXPANSION_SEARCH,
            multi: false,
        }
    }

    fn metric(metric: Metric) -> MetricKind {
        match metric {
            Metric::Cosine => MetricKind::Cos,
            Metric::Dot => MetricKind::IP,
            Metric::Euclidean => MetricKind::L2sq,
        }
    }

    fn native_error(error: impl std::fmt::Display) -> Error {
        Error::InvalidIndex(format!("USearch: {error}"))
    }
}

#[cfg(feature = "ann")]
pub use usearch_backend::AnnBuildReport;
#[cfg(feature = "ann")]
pub(crate) use usearch_backend::shortlist;
