CREATE TABLE regional_features_v1 (
    pixel_hash BLOB PRIMARY KEY REFERENCES assets(pixel_hash) ON DELETE CASCADE,
    segment BLOB NOT NULL CHECK (length(segment) = 32),
    bytes INTEGER NOT NULL CHECK (bytes BETWEEN 60 AND 20540)
) WITHOUT ROWID, STRICT;

CREATE TABLE regional_postings_v1 (
    bucket INTEGER NOT NULL CHECK (bucket BETWEEN 0 AND 524287),
    pixel_hash BLOB NOT NULL REFERENCES regional_features_v1(pixel_hash) ON DELETE CASCADE,
    PRIMARY KEY (bucket, pixel_hash)
) WITHOUT ROWID, STRICT;
CREATE INDEX regional_postings_by_asset ON regional_postings_v1(pixel_hash);
