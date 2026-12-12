CREATE TABLE binary_features_v1 (
    pixel_hash BLOB PRIMARY KEY REFERENCES assets(pixel_hash) ON DELETE CASCADE,
    phash BLOB NOT NULL CHECK (length(phash) = 8),
    dhash BLOB NOT NULL CHECK (length(dhash) = 8),
    pdq BLOB CHECK (length(pdq) = 32),
    pdq_quality INTEGER CHECK (pdq_quality BETWEEN 0 AND 100),
    CHECK ((pdq IS NULL) = (pdq_quality IS NULL))
) STRICT;
