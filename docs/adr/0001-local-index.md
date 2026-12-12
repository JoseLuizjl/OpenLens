# Local index and CLI

The CLI uses `openlens-core` for media fingerprints, persistence, and matching.
HTTP handlers can call the same service once the daemon is added. The checkout
name determines the package and executable name, `openlens`.

SQLite stores the canonical asset, each distinct encoding of that asset, and
each collection/path occurrence as separate records. An immediate write
transaction publishes these records and the generation together. A read
transaction returns matches, counts, and generation from the same snapshot.
WAL permits reads during ingestion. The schema has an application ID and a
`user_version`. An index with an unrecognized version fails to open.

The first canonical pixel format is `rgba16le-orientation-v1`. Its BLAKE3 input
is the UTF-8 domain string `openlens:rgba16le-orientation-v1` followed by a NUL,
width and height as little-endian `u32`, then row-major, little-endian RGBA
`u16` samples. Image decoder EXIF transforms are applied before hashing. Palette
images expand to RGBA, eight-bit channels scale to 16 bits, missing alpha is
opaque, and RGB samples behind transparent pixels are retained. ICC profiles
are outside this format. Changes to the canonicalization contract require a
new format version and reindexing.

The decoder is limited to 32 MiB of encoded input, 8,192 pixels per side, and
16 Mi pixels in total. The decoder allocation limit is best effort, so these
limits are only one layer of defense when remote uploads are introduced.
Recursive ingestion limits indexing to supported extensions under the selected
directory and skips symbolic links. A path replacement only updates its
collection occurrence and removes records that have no remaining references.
