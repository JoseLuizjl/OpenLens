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
