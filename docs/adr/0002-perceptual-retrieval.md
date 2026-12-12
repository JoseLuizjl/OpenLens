# Perceptual copy candidates

Each oriented asset has one row in `binary_features_v1`, keyed by the canonical
pixel digest. It stores an 8-byte pHash, an 8-byte dHash, and, where available,
a 32-byte PDQ descriptor and a quality score. The pHash and dHash use
`imghash` 2.0.0 with Rec. 601 defaults, 8 × 8 outputs, and row-major bits packed
most significant bit first. pHash uses a 32 × 32 input to the DCT. PDQ uses
the 1.0.0 bindings to the ThreatExchange reference C++ implementation, with the
binding's 512-pixel per-side thumbnail limit. Use a new version if any of these
parameters or implementations change. The binding requires C++ and `libclang`.
The generated texture in the Rust vector test also produced the expected pHash
and dHash in Python ImageHash 4.3.2 with Pillow 12.0.0.

Copy search hashes the bounded query thumbnail in all eight dihedral
orientations. Rehashing transformed pixels avoids drift from estimating variants
in the DCT domain. Indexed PDQ codes keep the original pixel orientation. pHash
and dHash use the oriented input. The initial candidate gate uses PDQ quality of at
least 50 on both sides and either a PDQ distance of at most 31 bits to any
variant or pHash and dHash distances of at most 8 and 12 bits, respectively.
These thresholds are provisional. Scores are lower-is-closer Hamming distances
in `[0, 256]` for PDQ and `[0, 64]` for pHash and dHash. A candidate has nullable
confidence and remains unverified until independent evidence is available.

The baseline scans SQLite rows in collection scope and maintains a bounded top
list, sorted by the distances and then canonical digest. It checks a two-second
scan budget as candidates stream and returns partial results if the budget is
reached. Benchmark the fixed-quality workload before choosing an optimized index.

Writers migrate schema v1 after acquiring the database write transaction. The
migration adds the fingerprint table and leaves original records available to
exact search. Re-ingesting an unchanged path can fill missing fingerprint rows.
Copy queries report missing coverage from an old or incompletely backfilled index.
