# Architecture

```mermaid
flowchart LR
    CLI[OpenLens CLI] --> Core[openlens-core]
    Core --> Decode[Bounded image decoder]
    Decode --> Hash[Byte, pixel and perceptual fingerprints]
    Hash --> Index[(SQLite index)]
    Core --> Registry[Model artifact registry]
    Registry --> ModelFiles[(Local artifacts and manifests)]
    Registry --> Encoder[Optional ONNX CPU image encoder]
    Decode --> Encoder
    Encoder --> Segments[(Immutable vector segments)]
    Index --> Segments
    Index --> Graphs[(Optional USearch snapshots)]
    Encoder --> Runtime[Explicit local ONNX Runtime library]
```

The CLI handles configuration and output. The core validates image inputs,
applies EXIF orientation, and computes fingerprints. Ingest publishes an asset,
its encoding and collection occurrence, and an index generation in one SQLite
write transaction. Search queries read one snapshot and restrict results to the
requested collection. Exact identity is supported by byte or pixel digests.
Perceptual candidates carry Hamming distances and verification status.

The model registry stages artifacts and manifests under the index directory.
It publishes each revision only after checking the byte count and SHA-256
digest. The optional CPU adapter reads a verified model into memory, checks
the graph against the manifest, and encodes one image with the declared
preprocessing. `models embed` emits the vector to stdout. Model-aware ingest
stores full-precision vectors in checksummed segments, with SQLite publishing
the references alongside image metadata. Exact vector search reads the
compatible segments for one collection and returns ranked candidates.
The optional ANN backend loads a graph for the same collection, model space,
and generation, then reranks a bounded shortlist against the original vectors.

The [implementation ledger](IMPLEMENTATION_STATUS.md) tracks real encoder
verification, the shared daemon, and expanded media and acquisition support.
