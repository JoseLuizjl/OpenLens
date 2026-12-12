# Local model artifacts

The [offline encoder parity guide](encoder-parity.md) describes comparing an
installed ONNX revision with embeddings from an independent reference.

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
| `representation` | A versioned space identifier `id`, `metric` (`cosine`, `dot`, or `euclidean`), and a `unit_normalized` flag |
| `preprocessing` | Versioned `image` or `text` parameters matching the input tensor contract |

Image manifests declare `kind: image`, a `version`, `width`, `height`, `layout`
(`nchw` or `nhwc`), `resize` (`bilinear_stretch` or `bicubic_center_crop`), and
three `mean` and `std` entries in RGB order. Normalization uses pixel samples
scaled to `[0, 1]`. Text manifests declare `kind: text`, a `version`, a
`tokenizer` identifier, and `max_tokens`. The input tensors have integer dtype
and shape `[batch, max_tokens]`.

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
