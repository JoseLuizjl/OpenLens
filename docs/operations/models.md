# Local model artifacts

Import an ONNX artifact and its manifest from local files. OpenLens copies the
artifact into the index directory under `models/` and checks its declared size
and SHA-256 digest before publishing the revision. Importing the same manifest
again verifies the installed bytes. Changes to a manifest require a new revision.

```sh
openlens --offline --index ./data models install --manifest ./encoder.json --artifact ./encoder.onnx
openlens --offline --index ./data models list
openlens --offline --index ./data models verify my-encoder --revision v1
```

An import leaves the source artifact untouched. Failed imports do not produce
visible revisions. `models verify` exits with 3 for a missing revision and 4
when the stored artifact fails verification.

## Manifest version 1

| Field | Contract |
|---|---|
| `schema_version` | Integer `1` |
| `id`, `revision` | 1–64 ASCII letters, digits, hyphens, underscores, or interior dots. Start with a letter or digit |
| `architecture`, `license` | Printable names for the model and its applicable terms |
| `artifact` | `format` is `onnx`. `size_bytes` is positive, `sha256` is 64 lowercase hex characters, and `source` is optional provenance text |
| `providers` | One or more of `cpu`, `cuda`, `directml`, `coreml`, as declared by the publisher |
| `inputs`, `output` | Tensor names, dtypes, and shapes. `null` on the first axis declares dynamic batching. The embedding output has shape `[batch, dimensions]` |
| `representation` | A versioned space identifier `id`, `metric` (`cosine`, `dot`, or `euclidean`), a `unit_normalized` flag, and an optional `purpose` (`copy`, `instance`, or `semantic`) |
| `preprocessing` | Versioned `image` or `text` parameters matching the input tensor contract |

Image manifests declare `kind: image`, a `version`, `width`, `height`, `layout`
(`nchw` or `nhwc`), `resize` (`bilinear_stretch` or `bicubic_center_crop`), and
three `mean` and `std` entries in RGB order. Normalization uses pixel samples
scaled to `[0, 1]`. Text manifests declare `kind: text`, a `version`, a
`tokenizer` identifier, and `max_tokens`. The input tensors have integer dtype
and shape `[batch, max_tokens]`.

## Download an artifact

Build with `--features model-download` and set `artifact.source` in the local
manifest to a permanent public HTTPS URL. Use a URL without credentials, a
query, or a fragment. Record the artifact's license, byte count, and SHA-256
before installing the revision.

```sh
cargo build --release --locked --features model-download
openlens --index ./data models download --manifest ./encoder.json --allow-network
openlens --offline --index ./data models verify my-encoder --revision v1
```

The download command requires `--allow-network`. `--offline` denies it even
with that option. Each HTTPS connection uses public DNS addresses and checks
the destination on redirects. The client connects directly and applies each
origin's `robots.txt` rules for OpenLens. It follows up to five redirects,
limits robots files to 512 KiB, and checks a five-minute download deadline.
Connections allow up to five seconds and individual network waits up to 30
seconds.

The registry streams the response through the declared byte limit and SHA-256
check before publishing the revision. A failed transfer can be retried with
the same manifest. An already installed, matching revision is verified locally.
Search and embedding use installed revisions. Network and policy errors exit
with status 5.

## CPU image inference

Build the optional CPU command and point it at an installed model revision and
a trusted local ONNX Runtime library that exposes API 24 or later.

```sh
cargo build --release --locked -p openlens --features onnx
openlens --offline --index ./data --format json models embed my-encoder --revision v1 --image ./query.png --runtime /path/to/libonnxruntime.so
```

The command loads a verified single-file model, checks its float32 graph inputs
and outputs against the manifest, applies the declared RGB preprocessing, and
returns the embedding on stdout. The current adapter accepts a single image per
call and supports both `nchw` and `nhwc`. It keeps query pixels in memory and
configures ONNX Runtime with telemetry disabled and a single CPU thread. The
adapter reads graphs of up to 512 MiB into memory and limits embeddings to
65,536 dimensions.

The integration test uses a generated Flatten graph and a known RGB fixture.
Set `OPENLENS_TEST_ONNX_RUNTIME` to the absolute native library path before
running the integration test.

```sh
cargo test -p openlens --features onnx --locked --test onnx_cpu -- --ignored
```

## Exact vector retrieval

Use an `onnx` build with the same local model revision and trusted runtime for
indexing and querying. The normal image ingest path computes the fingerprints
and embedding from the same decoded pixels.

```sh
openlens --offline --index ./data index add ./images --recursive --model my-encoder --revision v1 --runtime /path/to/libonnxruntime.so
openlens --offline --index ./data --format json search ./query.png --intent vector --limit 10 --model my-encoder --revision v1 --runtime /path/to/libonnxruntime.so
```

Add `--collection NAME` to scope either command. The exact scan scores every
compatible indexed vector in the selected collection. Euclidean distance ranks
lower scores first. Dot product and cosine rank higher scores first. Ties use
the canonical asset ID. JSON includes the metric, candidate distances or
similarities, and separate embedding and scan timings. Candidates are
unverified and their confidence remains null.

Schema 3 stores vector contracts and references in SQLite. Each flat segment
contains one little-endian float32 vector, with the `OLVEC1LE` magic, a 32-byte
contract digest, a 32-byte canonical pixel digest, and a 4-byte dimension
count. The filename is the BLAKE3 digest of the complete segment. The contract
covers the model revision and artifact digest, provider, preprocessing, tensor
schema, and representation metadata. `index verify` checks referenced
segments. Existing indexes migrate when opened for writing.

The writer flushes and publishes the immutable segment before committing its
reference with the asset in SQLite. A failed transaction leaves any published
file invisible to readers. Retrying the same write reuses its segment. Files
whose references were removed by rollback or asset replacement may remain on
disk until compaction is available. The reference algorithm is a flat scan for
small corpora.

## Model-assisted copy search

Use the same installed copy model revision for ingest and search. Its manifest
must declare `representation.purpose` as `copy`. Existing manifests without a
purpose still support explicit vector search and keep their stored identities.

```sh
openlens --offline --index ./data --format json search ./query.png --intent copy --limit 10 --model my-copy-encoder --revision v1 --runtime /path/to/libonnxruntime.so
```

An exact result skips neural ranking. Otherwise the two routes read one
collection snapshot and each returns up to `--limit` candidates. Candidates with
the same canonical asset ID share one result. Each available rank contributes
`1 / (60 + rank)` to the rank score, with ranks starting at one. JSON preserves
both ranks, the binary distances, and the underlying vector score and metric
direction. A missing rank is null. Equal rank scores are ordered by asset ID.
ANN is available through `--backend ann` after building the collection graph.

Fused candidates carry null confidence and an `unverified` label. A query can
return these candidates with status `partial` even if its source is absent.
An empty vector route reports missing coverage. Calibration and copy acceptance
thresholds require a held-out evaluation.

The [copy ranking smoke benchmark](../../benchmarks/results/hybrid-smoke-windows.md)
records the comparison with the generated ONNX fixture.

## Approximate vector retrieval

Build with `cargo build --release --locked --features ann`. The ANN feature
includes the CPU inference feature. It uses USearch 2.26.6 and needs the C++
toolchain already used by the PDQ bindings.

```sh
openlens --offline --index ./data index build-ann --model my-encoder --revision v1
openlens --offline --index ./data search ./query.png --intent vector --backend ann --limit 10 --model my-encoder --revision v1 --runtime /path/to/libonnxruntime.so
```

Add `--collection NAME` to both commands to use a named collection. Build the
graph after embedding the collection. The graph belongs to that collection,
model space, and index generation. A missing or stale graph returns an error.
Run `index build-ann` again after an index change. You can still use
`--backend exact` independently of the graph.

Each search asks USearch for at most four times the requested limit and
reranks those members from the original float32 vectors. `vectors_scanned`
counts full-precision evaluations. A CLI invocation reads and validates the
serialized graph before loading it. That cost is included in scan timing.

The build is capped at 250,000 vectors, 256 MiB of serialized graph data, and
a dimension-dependent preflight limit. Those are implementation bounds.
Memory use includes both the serialized file and native graph allocations.
The graph is rebuilt as a whole. An ingest that overlaps the build can make
publication fail with a retryable generation mismatch.

If `index verify` identifies a corrupt `.ann` file, move it out of `ann-v1`
and rebuild the affected collection and model revision from the original
vectors. The rebuild publishes a new valid reference. Run `index verify` again.

## Instance and semantic image search

Install a compatible image encoder with `representation.purpose` set to
`instance` or `semantic`. Index your collection with that model and revision.

```sh
openlens --offline --index ./data index add ./photos --recursive --model vision --revision v1 --runtime ./onnxruntime.dll
openlens --offline --index ./data search ./query.png --intent similar --model vision --revision v1 --runtime ./onnxruntime.dll --format json
```

Use `--intent instance` with an instance encoder to rank same-object candidates
or `--intent similar` with a semantic encoder to rank related images. Results
include the match class, metric direction, model revision, collection, and corpus
generation. Candidates carry raw scores and null confidence. The exact backend
is the default. Use `--backend ann` after building an ANN graph for that model
and collection.
