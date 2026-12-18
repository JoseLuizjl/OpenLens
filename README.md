# OpenLens

OpenLens is a local reverse image search engine. The CLI currently indexes PNG,
JPEG, WebP, and GIF files and retrieves exact file matches, exact decoded-pixel
matches, and perceptual copy candidates from a local SQLite index.

## Build and search

Install Rust 1.89 or newer, a C/C++ toolchain for SQLite and PDQ, and LLVM's
`libclang` for the PDQ bindings. On Windows, use the MSVC toolchain with Visual
Studio Build Tools and the Windows SDK. Use the repository lockfile when building.

```sh
cargo build --release --locked -p openlens
cargo run --locked -p openlens -- init --data-dir ./data
cargo run --locked -p openlens -- --index ./data collection create photos
cargo run --locked -p openlens -- --index ./data index add ./images --recursive --collection photos
cargo run --locked -p openlens -- --index ./data --offline --format json search ./query.png --collection photos
cargo run --locked -p openlens -- --index ./data --offline --format json search ./query.jpg --intent copy --collection photos
cargo run --locked -p openlens -- --index ./data index verify
```

Use `openlens --help` and `openlens <command> --help` for options. The CLI resolves
the index directory from `--index`, `OPENLENS_INDEX`, `config.json`, or the platform
data directory, in that order. `--config` selects a JSON file. A file such as
`{"index":"data"}` resolves the relative directory beside the config file.
`doctor` reports the resolved index location and available retrieval methods.

Search exits with status 0 for both a match and a valid no-match. Invalid input
exits with 2 and index errors with 4. JSON and JSONL write structured results to
stdout and diagnostics to stderr. To retry partial directory ingestion, rerun
the same command. Existing records with unchanged bytes are counted once.

Use JSON Lines for non-interactive ingestion and search across many files.
Each relative image or directory path resolves from its manifest's directory.

```sh
openlens --index ./data --offline index add --manifest ./assets.jsonl --format jsonl
openlens --index ./data --offline search --batch ./queries.jsonl --format jsonl
```

An ingest row can look like `{"path":"images","collection":"photos","recursive":true}`.
A query row can look like `{"image":"query.png","collection":"photos","intent":"copy","limit":10}`.
Omitted options use the command-line defaults. Manifest ingestion stores
classical fingerprints and batch search supports the `exact` and `copy` intents.

Each row produces an output record with its one-based line number and a status
of `ok`, `partial`, or `error`. Rows are capped at 64 KiB. Invalid rows produce
errors and processing continues. The command exits with 2 if any rows failed
or were partial. When the path provided to `--cancel-file` exists, the command stops
before the next row and exits with 130. Completed results remain available, and
completed ingest rows can be rerun. Use `--format jsonl` to read records as they
are produced, or `--format json` for an array.

Combine evidence from two to eight local query images with repeated `--with`.
The default union includes assets retrieved by any query. Intersection requires
evidence from every query, within the per-query candidate limit. Evidence records
the one-based position of each query in the command.

```sh
openlens --index ./data --offline search ./front.png --with ./side.png --intent copy --combine intersection --format json
```

Export exact duplicate families from a collection with
`openlens --index ./data --format jsonl duplicates --collection photos > duplicates.jsonl`.
Each row records a path, its byte digest, the shared pixel-based asset ID, and
when the index first observed a member of the family. The report includes
lossless re-encodings and reads one index generation without editing the files
or the index.

Use `--job` to retain a manifest and resume its ingestion after cancellation or
an interruption. The job saves manifests up to 16 MiB and writes a checkpoint
and a result record for each completed row.

```sh
openlens --index ./data --offline index add --manifest ./assets.jsonl --job --format jsonl
openlens --index ./data --offline jobs list
openlens --index ./data --offline jobs cancel 1
openlens --index ./data --offline jobs resume 1 --format jsonl
openlens --index ./data --offline jobs results 1 --format jsonl
```

Use the job ID reported by the ingest command. Cancellation takes effect before
the next manifest row. Resume uses the submitted manifest and the original base
directory. A row interrupted after ingest can run again against the existing
indexed occurrences. Use `jobs results --after` to continue paging the results.

`--intent copy` returns perceptual candidates in `related` with Hamming distances
and an `unverified` label. Lower distances indicate closer fingerprints. Re-run
`index add` on previously indexed paths to populate copy fingerprints when
upgrading a schema v1 index. Exact search still reads the existing records.

The index stores fingerprints, dimensions, local paths, and observation times.
Keep the data directory private if the paths identify sensitive material. Search
queries are processed in memory. GIF search uses the decoded first frame.

The [architecture overview](docs/architecture.md) describes how the pieces fit together.

The optional `daemon` feature provides a loopback HTTP API for the same local
index. Setup and request examples are in the [HTTP API guide](docs/operations/api.md).
The [browser workspace guide](apps/web/README.md) shows how to build and open
the search interface.

Optional builds support model-backed image retrieval. Use `--features onnx`
for exact vector search or `--features ann` for collection-scoped HNSW with
full-precision reranking. Setup and commands are in the [local model guide](docs/operations/models.md).

Use `--features regions` to index local features and find crop or collage
matches with geometric evidence. [Indexed crop search](docs/operations/regions.md)

## Build an offline bundle

Build the native executable and web assets, then package them with Python 3.11
or later. On Windows, use `target/release/openlens.exe` for `--binary`.

```sh
cargo build --release --locked -p openlens --features daemon,regions
npm --prefix apps/web ci --ignore-scripts --no-audit --no-fund
npm --prefix apps/web run build
python -B scripts/package.py --binary target/release/openlens --web apps/web/dist --output target/OpenLens-0.1.0.tar.gz
```

The archive contains the CLI, browser assets, setup guide and license. Keep its
`.sha256` file alongside it. Extract with `tar -xzf` and follow the included
setup guide. Build on the target platform to produce its native executable.

## Find an indexed video frame

Install FFmpeg and FFprobe in the same directory. OpenLens looks for them on
`PATH`, and `--ffmpeg-dir` can select a specific installation. See the
[FFmpeg downloads](https://ffmpeg.org/download.html) for packages.

In the browser, open **Collections**, expand **Import a video reference**,
and paste the absolute path to a local video. Start the server with
`serve --ffmpeg-dir` if the tools are outside `PATH`.

```sh
openlens --index ./data --offline collection create cinema
openlens --index ./data --offline index add "./authorized-edition.mkv" --video --collection cinema --title "Authorized Edition"
openlens --index ./data --offline search ./screenshot.png --intent movie --collection cinema --format json
```

Video ingest supports MP4, MKV, and WebM. It samples approximately once per
second by default. Set `--frame-interval-seconds 0` to sample every frame. Ingest
allows up to 20,000 sampled frames and ten minutes of decoding per file.
Search first compares decoded 8-bit RGBA pixels to the indexed samples.
When an exact frame is unavailable, frame fingerprints can suggest timestamps
for resized or recompressed screenshots. These suggestions appear as unverified
similar frames. Results include the original stream PTS and time base, plus
the time from the first sampled frame. A video with repeated pixels can return
multiple timestamps. Re-run the same video ingest command to add fingerprints
to older video indexes.
Use `--season`, `--episode`, and `--edition` to label a reference. Season zero
is valid for specials. Search results include the supplied labels alongside the
timestamp in that exact reference. Re-index the path with the labels you want
to retain. Omitted labels are cleared on re-index.

To run the native video integration test, set `OPENLENS_TEST_FFMPEG_DIR` to
the directory containing FFmpeg and FFprobe.

```sh
cargo test --locked -p openlens --test video_pts -- --include-ignored
```

### Find a matching clip segment

Index all decoded frames for files you plan to search with short clips, then
submit an MP4, MKV, or WebM clip using `--intent video`.

```sh
openlens --index ./data --offline index add ./authorized-film.mkv --video --frame-interval-seconds 0 --collection cinema
openlens --index ./data --offline search ./excerpt.mkv --intent video --collection cinema --format json
```

Clip search accepts files up to 1 GiB and considers up to 512 evenly spaced query
frames. It requires at least three distinct decoded frames with increasing
timestamps and a consistent time offset. Results give the timestamps of the
first and last observed matches in the indexed video, their original PTS values,
and the number of aligned frames. Clip search supports trimming and lossless
re-encoding that preserves decoded pixels. It also verifies constant playback
rate changes from 0.5× to 2× when at least four distinct decoded frames support
the same timing. JSON reports the indexed seconds per query second in
`reference_seconds_per_query_second`, alongside the time offset and largest
residual on the verified frames.


## Reconcile local collections

Keep a local image folder indexed with a foreground watcher:

```sh
openlens --index ./data --offline collection create photos
openlens --index ./data --offline --format jsonl index watch ./photos --collection photos --interval-seconds 30
```

The watcher rescans the tree after each interval, honors `.openlensignore`, and
prints one report per scan. Add `--prune-missing` to remove missing observations
from the selected collection after a successful scan. Stop with Ctrl+C, or
provide `--cancel-file ./stop-watch` and create the marker to stop between scans.

After moving or deleting local files, preview the affected indexed paths under
an existing directory and apply the removals when ready.

```sh
openlens --index ./data --offline index reconcile ./images --collection photos
openlens --index ./data --offline index reconcile ./images --collection photos --yes
openlens --index ./data --offline index remove ./images/old.png --collection photos --yes
```

These commands update index records only. Originals and occurrences in other
collections are preserved. Reconciliation checks that indexed paths still name
regular files and skips directory links. Run `index add` again to update the
records for files whose contents have changed.

Put a UTF-8 `.openlensignore` file at the directory passed to `index add` to
exclude local paths. Use one case-sensitive, root-relative glob per line with
`/` separators. For example, `cache/` skips that directory and its contents,
and `**/generated-*.png` skips generated PNGs at any depth. Blank lines and
lines beginning with `#` are comments. The file supports up to 256 rules and
64 KiB. The complete rules file is checked before any entries are ingested.
To ingest an excluded file on purpose, pass the file directly to `index add`.

## Index a local ZIP

Choose an existing output directory for the extracted images and a collection
for their search results.

```sh
openlens --index ./data --offline index add-archive ./photos.zip --output ./extracted --collection photos
openlens --index ./data --offline search ./query.jpg --intent copy --collection photos
```

ZIP import accepts stored or Deflate-compressed entries up to 64 MiB per archive,
4,096 members, 32 MiB per member, and 256 MiB expanded. It checks archive paths
and ignores non-image files. Nested ZIPs are not expanded. An unreadable image
is reported as a failed image, while other valid images can still be indexed.

Keep the extracted directory for previews. The same archive and destination
reuse the existing files after checking their contents. A changed archive is
kept in its own directory and adds separate observations to the collection.

## Optimize the index

Run `openlens --offline --index ./data index optimize` to let SQLite update query
planner statistics where needed. The operation preserves the search generation
and supports JSON output with `--format json`.

## Back up and restore an index

Choose new export and restore directories with an existing parent.

```sh
openlens --index ./data --offline index export ./backup
openlens --index ./restored --offline index import ./backup
openlens --index ./restored --offline index verify
```

An export contains a consistent SQLite snapshot and its referenced feature
files. The manifest records the index generation, file sizes, and BLAKE3 digests.
Restore checks the manifest and index integrity before publishing the database.
Keep original media and local model artifacts available separately for previews
and model-assisted retrieval from the restored index.
