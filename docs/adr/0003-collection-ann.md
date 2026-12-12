# Collection-scoped ANN snapshots

OpenLens uses USearch 2.26.6 for its first approximate backend. Its Rust
bindings build with the workspace C++ toolchain. The initial build disables
NumKong and OpenMP to keep the feature dependency graph small. The native
graph uses float32 and HNSW parameters of 16 links, 128 expansion at ingest,
and 64 expansion at search. Benchmark these settings before tuning them for
larger or higher dimensional collections.

Each snapshot contains only vectors in one collection and representation
space. This keeps collection filters out of the recall budget and permits
independent graphs for different revisions. An asset in several collections
can occupy several graphs. Graph construction reads a single SQLite snapshot.
Publication takes the writer lock, rechecks that generation, flushes the
immutable segment, and records its reference in schema 4. A racing writer
forces a rebuild. All changes that advance the global generation invalidate
existing graphs, including changes in another collection.

The `OLANN1LE` segment starts with the 8-byte magic, an 8-byte little-endian
generation, the 32-byte model space ID, the 32-byte BLAKE3 collection-name
digest, and a 4-byte little-endian node count. It then stores the canonical
asset IDs in graph key order, followed by a native USearch payload. The
SQLite reference records the size and BLAKE3 digest of the complete segment.
Changing the native format or key mapping requires a new segment version.

Queries validate the snapshot and load the native graph into memory. Selected
members are reranked using the exact metric on the original vectors. The
candidate set is approximate and the score calculation uses full-precision
input. Serialized files are retained after reference replacement pending
compaction. A resident graph cache, incremental updates and larger benchmarks
remain scaling work.
