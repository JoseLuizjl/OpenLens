CREATE TABLE index_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    generation INTEGER NOT NULL CHECK (generation >= 0)
) STRICT;
INSERT INTO index_state VALUES (1, 0);

CREATE TABLE collections (
    name TEXT PRIMARY KEY,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
) STRICT;
INSERT INTO collections (name) VALUES ('default');

CREATE TABLE assets (
    pixel_hash BLOB PRIMARY KEY CHECK (length(pixel_hash) = 32),
    width INTEGER NOT NULL CHECK (width > 0),
    height INTEGER NOT NULL CHECK (height > 0)
) STRICT;

CREATE TABLE encodings (
    byte_hash BLOB PRIMARY KEY CHECK (length(byte_hash) = 32),
    pixel_hash BLOB NOT NULL REFERENCES assets(pixel_hash),
    size INTEGER NOT NULL CHECK (size > 0)
) STRICT;
CREATE INDEX encodings_by_asset ON encodings(pixel_hash);

CREATE TABLE occurrences (
    collection TEXT NOT NULL REFERENCES collections(name),
    path TEXT NOT NULL,
    byte_hash BLOB NOT NULL REFERENCES encodings(byte_hash),
    observed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (collection, path)
) WITHOUT ROWID, STRICT;
CREATE INDEX occurrences_by_encoding ON occurrences(byte_hash, collection);
