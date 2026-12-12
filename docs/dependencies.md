# Dependency inventory

The workspace lockfile records the complete Rust dependency graph. Review the
resolved graph for the target before packaging. This is the Windows x64 command.

```sh
cargo metadata --locked --offline --format-version 1 --filter-platform x86_64-pc-windows-msvc
```

| Direct dependency | Role | Declared license |
|---|---|---|
| `axum` | Loopback HTTP routing and multipart uploads | MIT |
| `blake3` | Byte and pixel digests | CC0-1.0 or Apache-2.0 (with optional LLVM exception) |
| `clap` | Argument parsing | MIT or Apache-2.0 |
| `directories` | Platform-specific data locations | MIT or Apache-2.0 |
| `image` | Decode PNG, JPEG, GIF, WebP | MIT or Apache-2.0 |
| `imghash` | Reference pHash and dHash | MIT |
| `ort` (optional) | Loads an explicitly selected ONNX Runtime library | MIT or Apache-2.0 |
| `pdq-rs` | PDQ bindings | MIT. Vendored ThreatExchange PDQ is BSD-licensed |
| `reqwest` (optional) | HTTPS model downloads and connection policy | MIT or Apache-2.0 |
| `robotstxt` (optional) | Robots exclusion rules for artifact sources | Apache-2.0 |
| `rusqlite` | Index storage | MIT. The `bundled` feature builds public-domain SQLite |
| `serde`, `serde_json` | Configuration and result serialization | MIT or Apache-2.0 |
| `sha2` | Verification of imported model artifacts | MIT or Apache-2.0 |
| `thiserror` | Typed errors | MIT or Apache-2.0 |
| `tokio` | Loopback HTTP runtime and optional DNS lookup for HTTPS downloads | MIT |
| `usearch` (optional) | Persistent HNSW search for a collection and model revision | Apache-2.0 |
| `walkdir` | Directory traversal | MIT or Unlicense |
| `tempfile` | Atomic model staging, local image uploads and isolated test fixtures | MIT or Apache-2.0 |

The Windows graph includes `option-ext` under MPL-2.0 and `unicode-ident` under
MIT or Apache-2.0 together with Unicode-3.0. Include applicable dependency
notices and review source availability requirements before publishing binaries.
Release license notices, an SBOM, and an advisory scan are pending.
