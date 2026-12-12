use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::index::schema_version;
use crate::{Error, Result};

const SEGMENT_MAGIC: &[u8; 8] = b"OLVEC1LE";
const HEADER_SIZE: usize = 8 + 32 + 32 + 4;
const MAX_DIMENSIONS: usize = 65_536;

#[derive(Serialize)]
pub struct VectorSearch {
    pub schema_version: &'static str,
    pub status: &'static str,
    pub collection: String,
    pub generation: i64,
    pub model_id: String,
    pub revision: String,
    pub representation_id: String,
    pub backend: VectorBackend,
    pub metric: crate::models::Metric,
    pub score_direction: &'static str,
    pub vectors_scanned: usize,
    pub candidates: Vec<VectorCandidate>,
    pub timing_ms: VectorSearchTiming,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VectorBackend {
    Exact,
    Ann,
}

#[derive(Serialize)]
pub struct VectorSearchTiming {
    pub embedding: f64,
    pub scan: f64,
}

#[derive(Serialize)]
pub struct VectorCandidate {
    pub asset_id: String,
    pub score: f64,
    pub confidence: Option<f64>,
    pub verification: &'static str,
    pub example_path: String,
}

pub(crate) struct VectorSpace {
    pub(crate) identity: [u8; 32],
    pub(crate) dimensions: usize,
    contract: String,
    #[cfg(feature = "onnx")]
    pub(crate) metric: crate::models::Metric,
}

pub(crate) struct VectorWrite<'a> {
    space: &'a VectorSpace,
    values: Vec<f32>,
}

#[cfg(feature = "onnx")]
impl VectorSpace {
    pub(crate) fn from_manifest(manifest: &crate::models::ModelManifest) -> Result<Self> {
        use crate::models::{Preprocessing, Provider, Representation, Tensor};

        #[derive(Serialize)]
        struct Contract<'a> {
            adapter: &'static str,
            model_id: &'a str,
            revision: &'a str,
            artifact_sha256: &'a str,
            provider: &'static str,
            inputs: &'a [Tensor],
            output: &'a Tensor,
            preprocessing: &'a Preprocessing,
            representation: &'a Representation,
        }

        let (Preprocessing::Image { .. }, [_, Some(dimensions)]) =
            (&manifest.preprocessing, manifest.output.shape.as_slice())
        else {
            return Err(Error::InvalidInput(
                "expected an image embedding model".into(),
            ));
        };
        let dimensions = *dimensions as usize;
        if !manifest.providers.contains(&Provider::Cpu)
            || !(1..=MAX_DIMENSIONS).contains(&dimensions)
        {
            return Err(Error::InvalidInput(
                "unsupported CPU image embedding contract".into(),
            ));
        }
        let contract = serde_json::to_string(&Contract {
            adapter: "onnx-cpu-image-v1",
            model_id: &manifest.id,
            revision: &manifest.revision,
            artifact_sha256: &manifest.artifact.sha256,
            provider: "cpu",
            inputs: &manifest.inputs,
            output: &manifest.output,
            preprocessing: &manifest.preprocessing,
            representation: &manifest.representation,
        })
        .map_err(|error| Error::InvalidInput(format!("invalid vector contract: {error}")))?;
        Ok(Self {
            identity: *blake3::hash(contract.as_bytes()).as_bytes(),
            dimensions,
            contract,
            metric: manifest.representation.metric,
        })
    }
}

#[cfg(feature = "onnx")]
impl<'a> VectorWrite<'a> {
    pub(crate) fn new(space: &'a VectorSpace, values: Vec<f32>) -> Result<Self> {
        validate_values(&values, space.dimensions)?;
        if space.metric == crate::models::Metric::Cosine && norm(&values) == 0.0 {
            return Err(Error::InvalidInput(
                "cosine vectors must have a nonzero norm".into(),
            ));
        }
        Ok(Self { space, values })
    }
}

fn validate_values(values: &[f32], dimensions: usize) -> Result<()> {
    if !(1..=MAX_DIMENSIONS).contains(&dimensions)
        || values.len() != dimensions
        || values.iter().any(|value| !value.is_finite())
    {
        return Err(Error::InvalidInput(
            "vector dimensions or values are invalid".into(),
        ));
    }
    Ok(())
}

pub(crate) fn publish(
    connection: &Connection,
    directory: &Path,
    asset: &[u8; 32],
    vector: &VectorWrite<'_>,
) -> Result<bool> {
    let space = vector.space;
    let space_id = space.identity.as_slice();
    connection.execute(
        "INSERT INTO vector_spaces_v1 VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
        params![space_id, space.dimensions as u32, space.contract],
    )?;
    check_space(connection, space)?;
    let existing: Option<[u8; 32]> = connection
        .query_row(
            "SELECT segment FROM vector_features_v1 WHERE space_id = ?1 AND pixel_hash = ?2",
            params![space_id, asset.as_slice()],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(digest) = existing {
        read_segment(directory, &digest, &space.identity, asset, space.dimensions)?;
        return Ok(false);
    }

    let mut segment = Vec::with_capacity(HEADER_SIZE + 4 * space.dimensions);
    segment.extend_from_slice(SEGMENT_MAGIC);
    segment.extend_from_slice(&space.identity);
    segment.extend_from_slice(asset);
    segment.extend_from_slice(&(space.dimensions as u32).to_le_bytes());
    for value in &vector.values {
        segment.extend_from_slice(&value.to_le_bytes());
    }
    let digest = blake3::hash(&segment);
    publish_segment(directory, "vectors-v1", "vec", digest.as_bytes(), &segment)?;
    connection.execute(
        "INSERT INTO vector_features_v1 VALUES (?1, ?2, ?3)",
        params![space_id, asset.as_slice(), digest.as_bytes().as_slice()],
    )?;
    Ok(true)
}

pub(crate) fn publish_segment(
    directory: &Path,
    folder: &str,
    extension: &str,
    digest: &[u8; 32],
    bytes: &[u8],
) -> Result<()> {
    let root = segment_directory(directory, folder)?;
    if !root.is_dir() {
        match fs::create_dir(&root) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                segment_directory(directory, folder)?;
            }
            Err(error) => return Err(Error::io(&root, error)),
        }
    }
    let path = segment_path(&root, digest, extension);
    let mut staged = tempfile::Builder::new()
        .prefix(".staged-")
        .tempfile_in(&root)
        .map_err(|error| Error::io(&root, error))?;
    staged
        .write_all(bytes)
        .and_then(|()| staged.as_file().sync_all())
        .map_err(|error| Error::io(staged.path(), error))?;
    match staged.persist_noclobber(&path) {
        Ok(_) => (),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            read_segment_bytes(&path, digest, bytes.len())?;
        }
        Err(error) => return Err(Error::io(&path, error.error)),
    }
    // Make the file name durable before the SQLite transaction makes it visible to readers.
    #[cfg(unix)]
    for directory in [&root, directory] {
        File::open(directory)
            .and_then(|file| file.sync_all())
            .map_err(|error| Error::io(directory, error))?;
    }
    Ok(())
}

pub(crate) fn check_space(connection: &Connection, space: &VectorSpace) -> Result<()> {
    let recorded: Option<(u32, String)> = connection
        .query_row(
            "SELECT dimensions, contract FROM vector_spaces_v1 WHERE space_id = ?1",
            [space.identity.as_slice()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if recorded.is_some_and(|(dimensions, contract)| {
        dimensions as usize != space.dimensions || contract != space.contract
    }) {
        return Err(Error::InvalidIndex(
            "vector space does not match its recorded contract".into(),
        ));
    }
    Ok(())
}

pub(crate) fn segment_directory(directory: &Path, folder: &str) -> Result<PathBuf> {
    let root = directory.join(folder);
    match fs::symlink_metadata(&root) {
        Ok(metadata) if metadata.is_dir() => Ok(root),
        Ok(_) => Err(Error::InvalidIndex(format!(
            "segment directory must be an unlinked directory: {}",
            root.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(root),
        Err(error) => Err(Error::io(&root, error)),
    }
}

pub(crate) fn segment_path(root: &Path, digest: &[u8; 32], extension: &str) -> PathBuf {
    root.join(format!(
        "{}.{extension}",
        blake3::Hash::from_bytes(*digest).to_hex()
    ))
}

pub(crate) fn read_segment(
    directory: &Path,
    digest: &[u8; 32],
    space: &[u8; 32],
    asset: &[u8; 32],
    dimensions: usize,
) -> Result<Vec<f32>> {
    let root = segment_directory(directory, "vectors-v1")?;
    let path = segment_path(&root, digest, "vec");
    let invalid =
        |detail: &str| Error::InvalidIndex(format!("vector segment {}: {detail}", path.display()));
    if !(1..=MAX_DIMENSIONS).contains(&dimensions) {
        return Err(invalid("invalid dimension"));
    }
    let bytes = read_segment_bytes(&path, digest, HEADER_SIZE + 4 * dimensions)?;
    if &bytes[..8] != SEGMENT_MAGIC
        || &bytes[8..40] != space
        || &bytes[40..72] != asset
        || bytes[72..76] != (dimensions as u32).to_le_bytes()
    {
        return Err(invalid("incompatible header"));
    }
    let values = bytes[HEADER_SIZE..]
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(f32::from_le_bytes)
        .collect::<Vec<_>>();
    validate_values(&values, dimensions).map_err(|error| invalid(&error.to_string()))?;
    Ok(values)
}

pub(crate) fn read_segment_bytes(path: &Path, digest: &[u8; 32], size: usize) -> Result<Vec<u8>> {
    let invalid =
        |detail: &str| Error::InvalidIndex(format!("segment {}: {detail}", path.display()));
    let metadata = fs::symlink_metadata(path).map_err(|error| invalid(&error.to_string()))?;
    if !metadata.is_file() || metadata.len() != size as u64 {
        return Err(invalid("unexpected file type or length"));
    }
    let mut bytes = Vec::with_capacity(size);
    File::open(path)
        .and_then(|file| file.take(size as u64 + 1).read_to_end(&mut bytes))
        .map_err(|error| invalid(&error.to_string()))?;
    if bytes.len() != size || blake3::hash(&bytes).as_bytes() != digest {
        return Err(invalid("checksum or length mismatch"));
    }
    Ok(bytes)
}

pub(crate) fn verify(connection: &Connection, directory: &Path) -> Result<()> {
    if schema_version(connection)? < 3 {
        return Ok(());
    }
    let mut spaces = connection.prepare("SELECT space_id, contract FROM vector_spaces_v1")?;
    let mut rows = spaces.query([])?;
    while let Some(row) = rows.next()? {
        let space: [u8; 32] = row.get(0)?;
        let contract: String = row.get(1)?;
        if blake3::hash(contract.as_bytes()).as_bytes() != &space {
            return Err(Error::InvalidIndex(
                "vector space contract checksum mismatch".into(),
            ));
        }
    }
    let mut features = connection.prepare(
        "SELECT segment, space_id, pixel_hash, dimensions FROM vector_features_v1 JOIN vector_spaces_v1 USING (space_id)",
    )?;
    let mut rows = features.query([])?;
    while let Some(row) = rows.next()? {
        read_segment(
            directory,
            &row.get(0)?,
            &row.get(1)?,
            &row.get(2)?,
            row.get::<_, u32>(3)? as usize,
        )?;
    }
    Ok(())
}

#[cfg(feature = "onnx")]
mod retrieval {
    use std::cmp::Ordering;
    use std::collections::BinaryHeap;
    use std::time::Instant;

    use super::*;
    use crate::Index;
    use crate::index::require_collection;
    use crate::inference::OnnxImageEncoder;
    use crate::models::Metric;

    struct Ranked {
        score: f64,
        sort_key: f64,
        asset: [u8; 32],
        path: String,
    }

    impl PartialEq for Ranked {
        fn eq(&self, other: &Self) -> bool {
            self.cmp(other) == Ordering::Equal
        }
    }

    impl Eq for Ranked {}

    impl PartialOrd for Ranked {
        fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
            Some(self.cmp(other))
        }
    }

    impl Ord for Ranked {
        fn cmp(&self, other: &Self) -> Ordering {
            self.sort_key
                .total_cmp(&other.sort_key)
                .then(self.asset.cmp(&other.asset))
        }
    }

    impl Ranked {
        fn into_candidate(self) -> VectorCandidate {
            VectorCandidate {
                asset_id: blake3::Hash::from_bytes(self.asset).to_hex().to_string(),
                score: self.score,
                confidence: None,
                verification: "unverified",
                example_path: self.path,
            }
        }
    }

    struct Scorer<'a> {
        query: &'a VectorWrite<'a>,
        norm: f64,
    }

    impl<'a> Scorer<'a> {
        fn new(query: &'a VectorWrite<'a>) -> Self {
            Self {
                query,
                norm: if query.space.metric == Metric::Cosine {
                    norm(&query.values)
                } else {
                    1.0
                },
            }
        }

        fn rank(
            &self,
            directory: &Path,
            asset: [u8; 32],
            digest: &[u8; 32],
            path: String,
        ) -> Result<Ranked> {
            let space = self.query.space;
            let values =
                read_segment(directory, digest, &space.identity, &asset, space.dimensions)?;
            let score = score(space.metric, &self.query.values, self.norm, &values)?;
            let sort_key = if space.metric == Metric::Euclidean {
                score
            } else {
                -score
            } + 0.0;
            Ok(Ranked {
                score,
                sort_key,
                asset,
                path,
            })
        }
    }

    impl Index {
        pub fn search_vectors(
            &mut self,
            path: &Path,
            collection: &str,
            limit: u32,
            encoder: &mut OnnxImageEncoder,
        ) -> Result<VectorSearch> {
            self.search_vectors_with(path, collection, limit, encoder, VectorBackend::Exact)
        }

        pub fn search_vectors_with(
            &mut self,
            path: &Path,
            collection: &str,
            limit: u32,
            encoder: &mut OnnxImageEncoder,
            backend: VectorBackend,
        ) -> Result<VectorSearch> {
            if !(1..=100).contains(&limit) {
                return Err(Error::InvalidInput(
                    "vector limit must be between 1 and 100".into(),
                ));
            }
            require_collection(&self.connection, collection)?;
            let space = VectorSpace::from_manifest(encoder.manifest())?;
            let embedding = encoder
                .encode(path)
                .map_err(|error| Error::InvalidInput(error.to_string()))?;
            let query = VectorWrite::new(&space, embedding.embedding)?;
            let started = Instant::now();
            let transaction = self.connection.transaction()?;
            let generation = transaction.query_row(
                "SELECT generation FROM index_state WHERE singleton = 1",
                [],
                |row| row.get(0),
            )?;
            let (candidates, vectors_scanned) = rank_vectors(
                &transaction,
                &self.directory,
                collection,
                generation,
                &query,
                limit as usize,
                backend,
            )?;
            transaction.commit()?;
            Ok(VectorSearch {
                schema_version: "1.0",
                status: if candidates.is_empty() {
                    "no_candidates"
                } else {
                    "candidates"
                },
                collection: collection.into(),
                generation,
                model_id: embedding.model_id,
                revision: embedding.revision,
                representation_id: embedding.representation_id,
                backend,
                metric: space.metric,
                score_direction: score_direction(space.metric),
                vectors_scanned,
                candidates,
                timing_ms: VectorSearchTiming {
                    embedding: embedding.elapsed_ms,
                    scan: started.elapsed().as_secs_f64() * 1000.0,
                },
            })
        }
    }

    pub(crate) fn rank_vectors(
        connection: &Connection,
        directory: &Path,
        collection: &str,
        #[cfg_attr(not(feature = "ann"), allow(unused_variables))] generation: i64,
        query: &VectorWrite<'_>,
        limit: usize,
        backend: VectorBackend,
    ) -> Result<(Vec<VectorCandidate>, usize)> {
        match backend {
            VectorBackend::Exact if schema_version(connection)? < 3 => Ok((Vec::new(), 0)),
            VectorBackend::Exact => scan(connection, directory, collection, query, limit),
            #[cfg(feature = "ann")]
            VectorBackend::Ann => {
                scan_ann(connection, directory, collection, generation, query, limit)
            }
            #[cfg(not(feature = "ann"))]
            VectorBackend::Ann => Err(Error::InvalidInput(
                "ANN search requires an OpenLens build with --features ann".into(),
            )),
        }
    }

    fn scan(
        connection: &Connection,
        directory: &Path,
        collection: &str,
        query: &VectorWrite<'_>,
        limit: usize,
    ) -> Result<(Vec<VectorCandidate>, usize)> {
        let space = query.space;
        check_space(connection, space)?;
        let mut stmt = connection.prepare(
            "SELECT f.pixel_hash, f.segment, MIN(o.path)
             FROM vector_features_v1 f JOIN encodings e ON e.pixel_hash = f.pixel_hash
             JOIN occurrences o ON o.byte_hash = e.byte_hash
             WHERE f.space_id = ?1 AND o.collection = ?2
             GROUP BY f.pixel_hash, f.segment",
        )?;
        let mut rows = stmt.query(params![space.identity.as_slice(), collection])?;
        let scorer = Scorer::new(query);
        let mut heap = BinaryHeap::with_capacity(limit);
        let mut scanned = 0;
        while let Some(row) = rows.next()? {
            let candidate = scorer.rank(directory, row.get(0)?, &row.get(1)?, row.get(2)?)?;
            if heap.len() < limit {
                heap.push(candidate);
            } else if let Some(mut worst) = heap.peek_mut()
                && candidate < *worst
            {
                *worst = candidate;
            }
            scanned += 1;
        }
        let candidates = heap
            .into_sorted_vec()
            .into_iter()
            .map(Ranked::into_candidate)
            .collect();
        Ok((candidates, scanned))
    }

    #[cfg(feature = "ann")]
    fn scan_ann(
        connection: &Connection,
        directory: &Path,
        collection: &str,
        generation: i64,
        query: &VectorWrite<'_>,
        limit: usize,
    ) -> Result<(Vec<VectorCandidate>, usize)> {
        let keys = crate::ann::shortlist(
            connection,
            directory,
            collection,
            generation,
            query.space,
            &query.values,
            limit,
        )?;
        let mut stmt = connection.prepare(
            "SELECT f.segment, (SELECT MIN(o.path) FROM encodings e JOIN occurrences o ON o.byte_hash = e.byte_hash
                 WHERE e.pixel_hash = f.pixel_hash AND o.collection = ?2)
             FROM vector_features_v1 f WHERE f.space_id = ?1 AND f.pixel_hash = ?3",
        )?;
        let scorer = Scorer::new(query);
        let mut ranked = Vec::with_capacity(keys.len());
        for asset in keys {
            let (digest, path): ([u8; 32], Option<String>) = stmt.query_row(
                params![
                    query.space.identity.as_slice(),
                    collection,
                    asset.as_slice()
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let path = path.ok_or_else(|| {
                Error::InvalidIndex("ANN member is outside the selected collection".into())
            })?;
            ranked.push(scorer.rank(directory, asset, &digest, path)?);
        }
        let scanned = ranked.len();
        ranked.sort_unstable();
        ranked.truncate(limit);
        Ok((
            ranked.into_iter().map(Ranked::into_candidate).collect(),
            scanned,
        ))
    }

    fn score(metric: Metric, query: &[f32], query_norm: f64, values: &[f32]) -> Result<f64> {
        let pairs = query
            .iter()
            .zip(values)
            .map(|(&a, &b)| (f64::from(a), f64::from(b)));
        if metric == Metric::Euclidean {
            return Ok(pairs.map(|(a, b)| (a - b).powi(2)).sum::<f64>().sqrt());
        }
        let dot = pairs.map(|(a, b)| a * b).sum::<f64>();
        if metric == Metric::Dot {
            return Ok(dot);
        }
        let candidate_norm = norm(values);
        if candidate_norm == 0.0 {
            return Err(Error::InvalidIndex(
                "stored cosine vector has zero norm".into(),
            ));
        }
        Ok((dot / (query_norm * candidate_norm)).clamp(-1.0, 1.0))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn measures_dot_cosine_and_euclidean_in_their_native_units() {
            let a = [3., 4.];
            let b = [0., -2.];
            assert_eq!(score(Metric::Dot, &a, norm(&a), &b).unwrap(), -8.);
            assert_eq!(score(Metric::Cosine, &a, norm(&a), &b).unwrap(), -0.8);
            assert_eq!(
                score(Metric::Euclidean, &a, norm(&a), &b).unwrap(),
                45_f64.sqrt()
            );
            assert!(score(Metric::Cosine, &a, norm(&a), &[0., 0.]).is_err());
            assert!(validate_values(&[f32::NAN], 1).is_err());
            assert!(validate_values(&[0.], 2).is_err());
        }
    }
}

#[cfg(feature = "onnx")]
pub(crate) use retrieval::rank_vectors;

#[cfg(feature = "onnx")]
pub(crate) fn score_direction(metric: crate::models::Metric) -> &'static str {
    if metric == crate::models::Metric::Euclidean {
        "lower_is_closer"
    } else {
        "higher_is_closer"
    }
}

#[cfg(feature = "onnx")]
fn norm(values: &[f32]) -> f64 {
    values
        .iter()
        .map(|&value| f64::from(value).powi(2))
        .sum::<f64>()
        .sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Index;

    #[test]
    fn rollback_keeps_segment_invisible_and_retry_reuses_it() {
        let directory = tempfile::tempdir().unwrap();
        let mut index = Index::initialize(directory.path()).unwrap();
        let contract = String::from("rollback fixture");
        let space = VectorSpace {
            identity: *blake3::hash(contract.as_bytes()).as_bytes(),
            dimensions: 2,
            contract,
            #[cfg(feature = "onnx")]
            metric: crate::models::Metric::Dot,
        };
        let asset = [7; 32];
        let write = VectorWrite {
            space: &space,
            values: vec![1.0, 2.0],
        };
        for commit in [false, true] {
            let tx = index.connection.transaction().unwrap();
            tx.execute("INSERT INTO assets VALUES (?1, 2, 2)", [asset.as_slice()])
                .unwrap();
            assert!(publish(&tx, &index.directory, &asset, &write).unwrap());
            if commit {
                tx.commit().unwrap();
            } else {
                tx.rollback().unwrap();
            }
            let count: u32 = index
                .connection
                .query_row("SELECT count(*) FROM vector_features_v1", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, u32::from(commit));
            assert_eq!(
                fs::read_dir(index.directory.join("vectors-v1"))
                    .unwrap()
                    .count(),
                1
            );
            index.verify().unwrap();
        }
    }
}
