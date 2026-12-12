CREATE TABLE vector_spaces_v1 (
    space_id BLOB PRIMARY KEY CHECK (length(space_id) = 32),
    dimensions INTEGER NOT NULL CHECK (dimensions BETWEEN 1 AND 65536),
    contract TEXT NOT NULL
) STRICT;

CREATE TABLE vector_features_v1 (
    space_id BLOB NOT NULL REFERENCES vector_spaces_v1(space_id),
    pixel_hash BLOB NOT NULL REFERENCES assets(pixel_hash) ON DELETE CASCADE,
    segment BLOB NOT NULL CHECK (length(segment) = 32),
    PRIMARY KEY (space_id, pixel_hash)
) WITHOUT ROWID, STRICT;
CREATE INDEX vector_features_by_asset ON vector_features_v1(pixel_hash);
