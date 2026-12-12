# Exact vector smoke benchmark

Measured on Windows 11 x64 with Rust 1.100.0, Python 3.14.7, and ONNX Runtime
1.32.0 CPU. The host used an Intel Core i5-1135G7 with four physical cores,
eight logical processors, and 19.7 GiB RAM. The `openlens-vector-rgb-v1`
corpus contains 64 generated 2-by-2 RGB images. The generated
`fixture-flatten@v1` graph emits 12 float32 values per image.

```powershell
cargo build --workspace --release --all-features --locked --offline
python -B benchmarks/vector_smoke.py target/release/openlens.exe path/to/onnxruntime.dll
```

The benchmark restarts the CLI for each query. It runs one warmup and checks
the top ten scores and ranks against a Python Euclidean-distance calculation.
All 12 measured queries agreed with the reference. Ingest processed 13.326
images per second including startup. The 64 segments totaled 7,936 bytes,
excluding SQLite and filesystem allocation.

| Timing (ms) | p50 | p95 | p99 |
|---|---:|---:|---:|
| Query image decode, preprocessing and inference | 1.1120 | 3.5242 | 3.5242 |
| Exact scan including SQLite and segment I/O | 42.6587 | 59.2647 | 59.2647 |
| End-to-end CLI including model verification and session creation | 513.1454 | 751.1540 | 751.1540 |

The repeated query measures this fixture and process-per-query execution path.
The corpus and graph cannot establish neural retrieval quality, latency for
pretrained encoders, or performance at production corpus sizes.
