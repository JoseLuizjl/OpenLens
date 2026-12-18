ALTER TABLE indexed_videos ADD COLUMN has_frame_fingerprints INTEGER NOT NULL DEFAULT 0
    CHECK (has_frame_fingerprints IN (0, 1));
CREATE INDEX indexed_videos_by_collection_id ON indexed_videos(collection, id);

CREATE TABLE video_frame_fingerprints (
    video_id INTEGER NOT NULL,
    pts INTEGER NOT NULL,
    pdq BLOB NOT NULL CHECK (length(pdq) = 32),
    quality INTEGER NOT NULL CHECK (quality BETWEEN 0 AND 100),
    phash BLOB NOT NULL CHECK (length(phash) = 8),
    dhash BLOB NOT NULL CHECK (length(dhash) = 8),
    PRIMARY KEY (video_id, pts),
    FOREIGN KEY (video_id, pts) REFERENCES video_frames(video_id, pts) ON DELETE CASCADE
) WITHOUT ROWID, STRICT;
