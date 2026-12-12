CREATE TABLE ann_graphs_v1 (
    collection TEXT NOT NULL REFERENCES collections(name) ON DELETE CASCADE,
    space_id BLOB NOT NULL REFERENCES vector_spaces_v1(space_id),
    generation INTEGER NOT NULL CHECK (generation >= 0),
    segment BLOB NOT NULL CHECK (length(segment) = 32),
    bytes INTEGER NOT NULL CHECK (bytes BETWEEN 1 AND 268435456),
    nodes INTEGER NOT NULL CHECK (nodes BETWEEN 1 AND 250000),
    PRIMARY KEY (collection, space_id)
) WITHOUT ROWID, STRICT;
