CREATE TABLE ingest_jobs (
    id INTEGER PRIMARY KEY,
    base_path TEXT NOT NULL,
    manifest BLOB NOT NULL CHECK (length(manifest) <= 16777216),
    collection TEXT NOT NULL REFERENCES collections(name),
    recursive INTEGER NOT NULL CHECK (recursive IN (0, 1)),
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'running', 'cancelled', 'finished')),
    cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK (cancel_requested IN (0, 1)),
    byte_offset INTEGER NOT NULL DEFAULT 0 CHECK (byte_offset BETWEEN 0 AND length(manifest)),
    rows_done INTEGER NOT NULL DEFAULT 0 CHECK (rows_done >= 0),
    failed_rows INTEGER NOT NULL DEFAULT 0 CHECK (failed_rows BETWEEN 0 AND rows_done),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
) STRICT;

CREATE TABLE ingest_job_rows (
    job_id INTEGER NOT NULL REFERENCES ingest_jobs(id) ON DELETE CASCADE,
    line INTEGER NOT NULL CHECK (line > 0),
    record TEXT NOT NULL CHECK (json_valid(record)),
    PRIMARY KEY (job_id, line)
) WITHOUT ROWID, STRICT;
