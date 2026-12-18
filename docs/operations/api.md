# Local HTTP API

Build the CLI with the `daemon` feature and prepare an index with the usual
commands.

```sh
cargo build --release --locked --features daemon
./target/release/openlens --offline --index ./data init
./target/release/openlens --offline --index ./data index add ./images --recursive
./target/release/openlens --offline --index ./data serve --host 127.0.0.1 --port 8080
```

The Windows executable is `target/release/openlens.exe`. The daemon prints
the actual address to stderr. Use that numeric loopback
address for requests. Pass `--port 0` to request a free port.

```sh
curl http://127.0.0.1:8080/v1/health
curl http://127.0.0.1:8080/v1/collections
curl -F 'image=@query.png' 'http://127.0.0.1:8080/v1/search?intent=copy&collection=default&limit=10'
```

To create a local collection, send a JSON name containing 1–64 ASCII letters,
digits, hyphens, or underscores. The daemon returns `201` with `created: true`
for a new name, or `200` with `created: false` for an existing one.

```sh
curl -H 'Content-Type: application/json' -d '{"name":"photos"}' http://127.0.0.1:8080/v1/collections
```

Run the index integrity check with a bodyless local request. It checks SQLite
integrity, foreign keys, video frame counts and starting presentation timestamps,
and indexed feature segments within a consistent database snapshot. The read-only
call returns HTTP 200 with `{"integrity":"ok"}` on success. If verification reports an
inconsistency, HTTP 409 provides a redacted error. Run `openlens index verify`
for diagnostics in the local terminal.

Read `GET /v1/collections/{name}/stats` for a single collection's canonical
images, file occurrences, indexed videos, and sampled video frames. A collection
with no indexed media has zero counts. An unknown name returns `404`.

For crop and collage queries, build with `--features daemon,regions` and index the
collection with `openlens index add --regions`. Check that `/v1/capabilities`
advertises `partial`, then submit the crop to the same search endpoint.

```sh
curl -F 'image=@crop.png' 'http://127.0.0.1:8080/v1/search?intent=partial&collection=default'
```

The response reports a verified polygon for each regional match. The
`region_in` field identifies the image whose original pixel coordinates the
polygon uses.

Add `async=true` to an image search to receive `202` with a job status URI
instead of holding the upload request open. Read the status URI for the
result or error. Append `/events` to stream real state changes. Reconnect
with `Last-Event-ID` to read later transitions. The server closes the stream
at the terminal state.

`DELETE` on the status URI cancels active work and discards its result.
An image decode already in progress can finish before its worker slot is
available. Delete a terminal job to remove its result immediately. The daemon
keeps up to 16 jobs in memory and expires completed results after five minutes.

Use `GET /v1/assets/{id}/occurrences?collection=photos&limit=20` for source
observations of an indexed image. Each row contains a display name and
observation time. For later pages, pass `next_offset` as `offset` and reuse
`generation` from the first response. Start again at offset zero after
`409 index_generation_changed`.

Use `GET /v1/models` to list installed model revisions and their recorded
license, providers, purpose, and expected artifact size. A `present` artifact
is a regular file with the expected size. Run `openlens models verify` to
verify the digest. Continue a list with `after` set to the returned `next_after`
value.

Send `POST /v1/ingest` with `Content-Type: application/json` and a body such as
`{"manifest":"/home/me/images.jsonl","collection":"photos"}`. Use an absolute
path on the daemon's filesystem. Relative rows in the manifest resolve from
the manifest directory. The daemon saves the manifest and returns a job ID
and status URI. When the daemon worker is busy, wait for the active job before
submitting another. A saved job can be resumed through its status controls.

Search for a video frame with `intent=movie` and one screenshot in the multipart
image field. Index the authorized video in the target collection with
`openlens index add --video` or `POST /v1/ingest/video`. For HTTP ingest,
start the server with FFmpeg and FFprobe on PATH or pass `serve --ffmpeg-dir`.
Send JSON with an absolute local `path` and an optional `collection`, `title`,
`season`, `episode`, `edition`, and `frame_interval_seconds`. The response
reports the result after indexing.
The search response contains the indexed title, presentation
timestamp, time base, relative time in seconds, and exact decoded-frame
verification. It includes `season`, `episode`, and `edition` when supplied at
ingest. The same response is available from an asynchronous search job.
When exact matching has no hit, `related` may contain similar frames with
unverified fingerprint distances and the original reference timestamps.
Re-ingest older videos to add their fingerprints.

The [OpenAPI schema](../../crates/daemon/openapi.yaml) is also available at
`GET /v1/openapi.yaml`. JSON results contain the same canonical asset IDs,
generation, match classes, and distances as the offline CLI. Each occurrence
includes its display name and observation time. A valid no-match uses HTTP
200 with `status: no_match`. Copy candidates remain unverified and can produce
`status: partial`.

Use `combine=union` or `combine=intersection` with two to eight `image` fields
for exact and copy search. The response groups findings by canonical asset ID.
Each group gives the one-based query position, rank, and supporting evidence.
Intersection requires evidence from all submitted images within the candidate
limit. The request body limit covers both modes.

~~~sh
curl -F 'image=@front.png' -F 'image=@side.png' 'http://127.0.0.1:8080/v1/search?intent=copy&combine=intersection'
~~~

Submit up to 32 MiB of image data per request. Uploads have a 15-second
deadline, and the daemon processes query bytes in memory. An invalid request
returns a JSON error envelope with a stable code
and message. A busy daemon returns HTTP 429. Requests can retry when another
operation finishes.

The server is for local single-user access. It accepts loopback listeners and
checks the HTTP host, browser origin, and fetch metadata against that
listener. Browser calls use the same origin as the server. HTTP responses
avoid caches, and the API exposes display names in place of filesystem paths.
Network acquisition is disabled for this API.

Submit a local batch to `POST /v1/search/batch` with an absolute JSONL
manifest path. Each row supplies `image` and may override the collection,
intent, or limit. Relative image paths resolve from the manifest directory.
The submission body can contain up to 16 KiB. A manifest may contain up to
64 rows and 1 MiB. Exact and copy intents are supported.

```sh
curl -H 'Content-Type: application/json' -d '{"manifest":"/home/me/queries.jsonl","intent":"copy"}' http://127.0.0.1:8080/v1/search/batch
```

The search status and event endpoints report `rows_done` as each batch row
finishes. The final result includes ordered rows and a count of errors or
partially evaluated rows. Each successful row includes the collection and
generation it searched. Cancellation stops at the next row boundary.

## Manifest ingest jobs

Use `GET /v1/jobs` to list local manifest jobs and `GET /v1/jobs/{id}` for
progress on a job from `openlens index add --manifest … --job`. Each summary
includes the state, completed and failed row counts, and last update time.

Use `GET /v1/jobs/{id}/events` to follow changes as server-sent events. Each
`state` event contains the current job summary. Reconnect with the last event's
`id` in the `Last-Event-ID` header to receive the latest changed snapshot.
Streams close at a terminal state or after 30 seconds. On a read failure, the
stream sends a redacted `error` event before closing.

Use `GET /v1/jobs/{id}/results?limit=20` to read saved row outcomes in manifest line order.
Pass `next_after` as `after` to continue. The response includes indexed, unchanged,
skipped, and failed file counts when the worker produced an ingest report.
For complete local error details, use `openlens jobs results ID`.

Send `POST /v1/jobs/{id}/cancel` to request a stop before the next manifest row.
Send `POST /v1/jobs/{id}/resume` to continue a cancelled or interrupted job.
A `202 Accepted` response means the worker acquired the lease. Read the job
URI in the `Location` header to track progress. Each daemon runs one manifest
worker at a time. A running or finished job returns `409 Conflict` when
another resume request targets it.

The CLI can also resume a job with `openlens jobs resume ID`.


## Indexed image previews

Request `GET /v1/assets/{id}/preview?collection=default` with an asset ID
returned by search. A successful response is a PNG with up to 512 pixels per
side. The daemon checks up to eight local occurrences in the requested
collection and displays a source only when its bytes still match the index.
The response omits original file metadata and uses `Cache-Control: no-store`.
An asset absent from the collection returns HTTP 404. If the named collection
contains the asset and the checked sources are missing or changed, the request
returns HTTP 410.
