CREATE TABLE indexed_videos (
    id INTEGER PRIMARY KEY,
    collection TEXT NOT NULL REFERENCES collections(name),
    path TEXT NOT NULL,
    title TEXT NOT NULL,
    byte_hash BLOB NOT NULL CHECK (length(byte_hash) = 32),
    width INTEGER NOT NULL CHECK (width > 0),
    height INTEGER NOT NULL CHECK (height > 0),
    time_base_numerator INTEGER NOT NULL CHECK (time_base_numerator > 0),
    time_base_denominator INTEGER NOT NULL CHECK (time_base_denominator > 0),
    first_pts INTEGER NOT NULL,
    interval_seconds INTEGER NOT NULL CHECK (interval_seconds >= 0),
    sample_count INTEGER NOT NULL CHECK (sample_count > 0),
    UNIQUE (collection, path)
) STRICT;

CREATE TABLE video_frames (
    video_id INTEGER NOT NULL REFERENCES indexed_videos(id) ON DELETE CASCADE,
    pts INTEGER NOT NULL,
    pixel_sha256 BLOB NOT NULL CHECK (length(pixel_sha256) = 32),
    PRIMARY KEY (video_id, pts)
) WITHOUT ROWID, STRICT;

CREATE INDEX video_frames_by_pixel ON video_frames(pixel_sha256, video_id);
