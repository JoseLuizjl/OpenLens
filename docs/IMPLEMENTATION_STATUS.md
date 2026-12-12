# Implementation status

The requirement IDs track independently verifiable behavior. `verified` requires
an implementation and executed tests. A partially implemented requirement stays
`in_progress` until its remaining acceptance checks pass.

## Requirements

| ID | Capability | State | Evidence or remaining work |
|---|---|---|---|
| FR-01 | Exact file identity | verified | BLAKE3 known vector and offline CLI round trip across processes |
| FR-02 | Exact decoded-image identity | verified | Lossless re-encoding, EXIF rotation, GIF first frame, and decode limits |
| FR-03 | Near-duplicate search | in_progress | pHash, dHash and PDQ candidates and model-assisted rank fusion verified with a generated ONNX fixture. Neural copy verification and held-out evaluation remain pending |
| FR-04 | Partial and collage matching | not_started | Regional descriptors and alignment evidence |
| FR-05 | Instance retrieval | not_started | Instance descriptors and benchmark |
| FR-06 | Semantic retrieval | not_started | Semantic encoder and separate result category |
| FR-07 | Text-to-image | not_started | Compatible text encoder |
| FR-08 | Image and text | not_started | Refinement and fusion |
| FR-09 | Multiple query images | not_started | Grouped results and union/intersection |
| FR-10 | OCR | not_started | Optional engine, indexing and bounding boxes |
| FR-11 | Source discovery | not_started | URL, page and context records |
| FR-12 | Provenance | not_started | Observations and uncertain derivation edges |
| FR-13 | Movie, series and anime matches | not_started | Authorized title and PTS index |
| FR-14 | Clip retrieval | not_started | Temporal alignment and altered clip evaluation |
| FR-15 | Audio-assisted retrieval | not_started | Optional fingerprint backend and evidence fusion |
| FR-16 | Local collections | in_progress | File and recursive folder ingest. Archives, watch, removal and reconciliation pending |
| FR-17 | Web acquisition | not_started | Policy-aware crawling and archive import |
| FR-18 | Bulk operations | not_started | Manifest contracts and persistent jobs |
| FR-19 | Duplicate management | in_progress | Exact occurrences retained. Family management and export pending |
| FR-20 | Result explanation | in_progress | Exact match class, observations and unverified vector scores. Alignment and source evidence pending |
| FR-21 | Index/model administration | in_progress | Init, stats, integrity, schema migrations, and local or explicit HTTPS model installation tested. Backup and optimization pending |
| FR-22 | User interfaces | in_progress | Native CLI, loopback image search and OpenAPI tested. Browser integration and job events remain pending |
| FR-23 | Filters | in_progress | Local collection scope including ANN snapshots. Additional filters and pagination pending |
| FR-24 | Extensibility | not_started | Versioned interfaces at integration boundaries |
| FR-25 | Open-set rejection | in_progress | Exact no-match. Calibrated rejection and hard negatives pending |
| FR-26 | Provenance credentials | not_started | C2PA validation and status |
| FR-27 | Evaluation | in_progress | Release CLI exact, copy and vector smoke baselines. Comparative suites, ablations and larger datasets pending |
| FR-28 | Offline operation | in_progress | Offline local search and verified model downloads denied by offline mode. Extend policy tests as acquisition grows |

## Roadmap

| Phase | State | Exit evidence still required |
|---|---|---|
| 0. Foundation | verified | Configuration, error contracts, fixtures and dependency inventory. CI passed on Windows, Linux and macOS at `b652c4e` |
| 1. Classical core | verified | Offline exact and copy searches, persistent fingerprint vectors and schema migration. CI passed on Windows, Linux and macOS at `f845bd4`. Merged at `a471463` |
| 2. Neural core | in_progress | Registry, CPU inference, exact and ANN vector retrieval, fixture parity, and explicit artifact downloads. Real copy and semantic encoder verification pending |
| 3. Hybrid retrieval | in_progress | Perceptual and neural copy candidates fused in one index snapshot. Instance retrieval, regional verification and held-out rejection remain pending |
| 4. Interfaces | in_progress | Loopback exact and copy API tested against a CLI-created index. Browser and job event verification remains pending |
| 5. Video and audio | not_started | Authorized fixture title/time and edited clip matches |
| 6. Web and provenance | not_started | Policy and provenance fixture tests, opt-in crawl |
| 7. Scaling | not_started | Consistent snapshots, compaction/recovery and quality/resource measurements |
| 8. Research prototypes | not_started | AVF, HRR, ARS, VPG and TVF baseline comparisons and ablations |
| 9. Unified visual encoder | not_started | Reproducible training, export parity and held-out evaluation |
| 10. Release hardening | not_started | Security audit, recovery, accessibility and reproducible packaging |
| 11. Distributed extension | deferred_with_reason | Establish a measured need beyond the single-node design first |

## Current verification

The [loopback HTTP API](operations/api.md) passed its Windows end-to-end test
against an index created by the CLI. The test checked canonical asset IDs,
exact and copy responses, collection isolation, no-match, invalid input,
the 32 MiB upload limit, and rejection of foreign origins and non-loopback
listeners. Private filesystem paths are omitted from HTTP results.

On Windows x64 with Rust 1.100.0, `cargo fmt --all -- --check`,
`cargo clippy --workspace --all-targets --locked --offline -- -D warnings`, and
`cargo test --workspace --locked --offline` passed. The suite ran six decoder
and digest unit tests and three real CLI integration tests. It verified restart
persistence, collection scope, re-encoding, valid no-match, replacement, and
configuration precedence. The [dependency inventory](dependencies.md) records
the declared licenses in the resolved Windows graph.

`cargo build --workspace --release --locked --offline` passed. The [release CLI
smoke baseline](../benchmarks/results/exact-smoke-windows.md) verified 60 queries
over 32 generated images. The first macOS CI run could not open SQLite indexes
below `/var`. Canonicalizing the directory while retaining SQLite's database
symlink check resolved the failure. All three GitHub CI jobs passed at `b652c4e`.

The copy-search checkpoint passed the same offline test and Clippy commands on
Windows with 13 tests. The tests exercised schema migration and backfill,
resize and JPEG re-encoding, rotation and reflection, collection isolation, and
low-information queries. The generated pHash and dHash vectors agreed with
Python ImageHash 4.3.2 and Pillow 12.0.0. PDQ vectors came from the ThreatExchange
C++ reference routine exposed by `pdq-rs`.

The [copy smoke benchmark](../benchmarks/results/copy-smoke-windows.md) exposed
five rotation/reflection misses under DCT-estimated PDQ variants. Rehashing
the physically transformed query retrieved all 40 sources and yielded no
candidates for the eight absent queries. The complete Windows format, lint,
test and release build checks passed after the change.

The model registry adds versioned manifests, local artifact installation,
listing, and SHA-256 verification. Two CLI tests passed on Windows. They
covered a digest mismatch after installation, a failed import followed by a
successful retry, an immutable revision conflict, and malformed manifests.

The optional `onnx` build ran the real `models install` and `models embed`
commands on Windows using ONNX Runtime 1.32.0. The test checked all 12 expected
values from known RGB pixels and rejected a manifest with the wrong embedding
shape. The model fixture is a generated 118-byte Flatten graph. This verifies
the CPU path and tensor contract with a synthetic model.

The exact vector checkpoint exercised model-backed ingest and search across
CLI processes, deterministic top-k ranking, collection and model revision
isolation, unchanged writes, replacement, corruption detection, and retry
after a transaction rollback. The [vector smoke benchmark](../benchmarks/results/vector-smoke-windows.md)
verified all 12 release CLI top-ten responses against independent Euclidean
distances. Formatting and all-feature Clippy passed, as did 17 default tests,
20 all-feature tests with the CPU runtime, and the all-feature release build
on Windows.

Exact vector retrieval passed the Windows, Linux, and macOS CI jobs at
`1e099ec`. The Linux job ran the exact retrieval and rollback tests with the
real ONNX Runtime. The reviewed pull request merged at `31462f6`.

The ANN checkpoint tested graph publication, restart, collection and model
revision isolation, stale detection, and recovery after moving a corrupt
graph. The [Windows ANN benchmark](../benchmarks/results/ann-smoke-windows.md)
verified recall@10 of 1.0 over all 12 generated queries with at most 40
full-precision evaluations per query over 128 eligible vectors. Windows format,
strict Clippy, 17 default tests, 20 all-feature tests with ONNX Runtime, and
the all-feature release build passed.

The [offline parity harness](operations/encoder-parity.md) matched all five
generated embeddings at float32 precision and all nearest neighbors in the
Linux CI run. It detected a swapped reference vector and rejected a mismatched
artifact digest. The parity harness merged at `656286b` and ANN merged at
`10d2ba1`. The combined Windows, Linux, and macOS CI run passed at `10d2ba1`.

Model-assisted copy search passed 18 default and 26 all-feature tests on
Windows with ONNX Runtime 1.32.0. The real CLI preserved both channel ranks,
returned identical fused rankings with exact and ANN backends, skipped neural
ranking for exact matches, and scoped candidates to the selected collection.
An absent query with vector candidates produced no accepted identity. This
checkpoint used the generated Flatten graph.

Opt-in HTTPS acquisition passed 22 download-feature tests on Windows. They
covered offline mode, public destination and redirect policy, DNS answers,
robots rules, and registry publication after size or checksum failures. The
real CLI downloaded the 118-byte generated ONNX fixture, verified it offline,
and refused to publish a revision with the wrong SHA-256. The reproduction
uses the manifest source documented in the [model guide](operations/models.md).

Both reference RGB resize profiles matched all 12 independent Pillow 12.0.0
golden cases byte for byte. The real ONNX CLI reproduced both profiles on
Windows and the existing exact and ANN integration tests passed in the same
test run. Approved copy and semantic checkpoints are still required to
measure real encoder parity. Large weights and datasets require explicit
authorization. FFmpeg was absent from PATH.
