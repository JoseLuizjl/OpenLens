# Exact search smoke baseline

Measured on Windows 11 x64 with Rust 1.100.0 and Python 3.14.7 on an Intel Core
i5-1135G7 with four physical cores, eight logical processors, and 19.7 GiB RAM.
The CLI build used commit `887e7c8` with its locked dependencies. Other builds
were running on the same host, so process and tail latencies include contention.

```powershell
cargo build --workspace --release --locked --offline
python -B benchmarks/exact_smoke.py target/release/openlens.exe --repetitions 20
```

The corpus contained 32 generated 64 × 64 grayscale PNGs from
`openlens-exact-smoke-v1`. Ingestion ran at 15.863 images/s including CLI launch.
The SQLite index occupied 94,208 bytes with its sidecar files. All 60 measured
queries returned the expected result and the index passed `index verify`.

| Query | Samples | In-process search p50 / p95 / p99 (ms) | CLI p50 / p95 / p99 (ms) |
|---|---:|---:|---:|
| Exact bytes | 20 | 2.3017 / 111.4398 / 114.3734 | 534.1995 / 1104.1880 / 1177.9106 |
| Lossless re-encoding | 20 | 2.3077 / 4.0826 / 47.3114 | 451.9699 / 645.0829 / 717.1040 |
| Absent image | 20 | 2.0326 / 74.2790 / 76.4140 | 583.2411 / 1154.0709 / 1788.7832 |

Each query started a new CLI process. The first query per class warmed the OS
file cache and was excluded. The in-process measurement includes image reading,
decode, fingerprinting, and the SQLite snapshot lookup. A lookup-only timing,
isolated performance run, and larger corpus measurements are pending.
