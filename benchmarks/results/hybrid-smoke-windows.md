# Model-assisted copy ranking smoke benchmark

Measured with the Windows 11 x64 release CLI, Rust 1.100.0, ONNX Runtime 1.32.0
CPU, Python 3.14.7, and Pillow 12.0.0.

```powershell
cargo build --workspace --release --all-features --locked --offline
python -B benchmarks/hybrid_smoke.py target/release/openlens.exe path/to/onnxruntime.dll
```

The runner uses the first four families of `openlens-copy-smoke-v1`. It tests
five transformations per source and four independently generated absent
queries. The neural route uses the generated `fixture-flatten@v1` graph,
which exposes a 12-dimensional RGB tensor. Both methods query the same
collection and request three candidates.

| Route | Top-one sources | Top-three sources | MRR@3 | Absent queries with candidates | Absent queries with an identity match |
|---|---:|---:|---:|---:|---:|
| Perceptual | 20/20 | 20/20 | 1.0 | 0/4 | 0/4 |
| Fused | 20/20 | 20/20 | 1.0 | 4/4 | 0/4 |

The four absent-query fused responses contained unverified candidates.
Copy acceptance thresholds and calibrated confidence require an evaluation
with a trained copy encoder and a larger held-out corpus.
