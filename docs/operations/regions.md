# Indexed crop and collage search

Build with the `regions` feature, compute regional features during ingest, and
search the collection with `--intent partial`.

```sh
cargo build --release --locked --features regions
openlens --offline --index ./data index add ./images --recursive --regions
openlens --offline --index ./data --format json search ./crop.png --intent partial
```

Add `--collection NAME` to ingest and search when using a named collection.
Re-run ingest with `--regions` to backfill previously indexed paths. A build
with `regions` and `onnx` can take `--regions` and an installed model together.

Each asset stores up to 512 ORB features from an oriented grayscale image
at a working size capped at 768 pixels on the longer side. The index uses eight
binary signatures per descriptor to make a collection-scoped shortlist, then
checks up to 32 candidates with Hamming distance, ratio and mutual matching,
and a robust homography. The result reports whether a posting or shortlist
budget limited the search. [PureVision feature API](https://docs.rs/purevision-features/1.0.1/purevision_features/)

`region_in` identifies the candidate or query image that contains the region.
The polygon maps the top-left, top-right, bottom-right and bottom-left image
corners into that image's original oriented pixel coordinates. Inlier count,
inlier ratio, the source inlier bounding-box coverage, and destination
reprojection error explain the geometric result. `confidence` remains null
until calibration is available.

`regional_index_missing` means the selected collection has no recorded regional
features. `insufficient_detail` means the query yielded fewer than eight
keypoints. `no_verified_match` means the sampled candidates failed the geometric
test. Large-corpus recall, small-region recall, and rejection thresholds need
evaluation on held-out data.

Schema 5 records asset references and signature postings in SQLite. Each
`regions-v1` segment contains the format marker, canonical digest, original
and working dimensions, and the point coordinates and little-endian descriptor
words. `index verify` checks the segment checksum, dimensions, and recorded
postings. Unreferenced files can remain pending compaction.

Run the generated-corpus benchmark with a release build that enables `regions`.

```sh
cargo build --release --locked -p openlens --features regions
python benchmarks/regional_smoke.py target/release/openlens --sweep
```

On Windows, pass `target/release/openlens.exe`. The sweep reports rank-one
recall and polygon intersection over union for each visible crop size. The
smoke check still requires all eight standard crops and rejects any matches
for the unrelated queries.
