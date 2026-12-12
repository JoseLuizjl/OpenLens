# Exact and ANN vector smoke benchmark

Measured on Windows 11 x64 with Rust 1.100.0, Python 3.14.7, ONNX Runtime
1.32.0 CPU, and USearch 2.26.6. The host used an Intel Core i5-1135G7 with four
physical cores, eight logical processors, and 19.7 GiB RAM.

```powershell
cargo build --workspace --release --all-features --locked --offline
python -B benchmarks/ann_smoke.py target/release/openlens.exe path/to/onnxruntime.dll
```

The `openlens-ann-rgb-8832` workload uses 128 generated 2-by-2 RGB images,
12 held-out generated queries, and `fixture-flatten@v1` with 12 float32 values
per image. The private collection has a copy of the first query. Each ANN
candidate belonged to the default corpus directory, and it reranked at most
40 original vectors. Both mean and minimum recall@10 were 1.0 against exact
search. Running 40 images and one query also passed separately.

The graph contained 128 members and occupied 29,684 bytes in addition to the
original vector segments and SQLite data. Building it took 154.4447 ms, or
289.9908 ms including the `index build-ann` CLI process.

| Timing (ms) | p50 | p95 | p99 |
|---|---:|---:|---:|
| Exact scan | 80.9450 | 268.3074 | 268.3074 |
| ANN graph validation, load, search and rerank | 35.6692 | 75.9905 | 75.9905 |
| Exact end-to-end CLI | 556.6577 | 1052.2143 | 1052.2143 |
| ANN end-to-end CLI | 495.7253 | 610.5764 | 610.5764 |

Each query starts a fresh CLI process. The runner alternates backend order.
The first Windows run exposed two spellings of the same directory, with and
without a verbatim path prefix. Comparing filesystem identity resolved the
benchmark failure. The small RGB corpus measures the mechanics of the search
path. Higher-dimensional descriptors, larger collections, native peak memory,
and resident serving latency remain unmeasured.
