# Perceptual copy smoke benchmark

Measured on Windows 11 x64 with Rust 1.100.0, Python 3.14.7, and Pillow 12.0.0.
The host used an Intel Core i5-1135G7 with four physical cores, eight logical
processors, and 19.7 GiB RAM. The dataset `openlens-copy-smoke-v1` contains eight
generated 128 × 128 source families, five transforms per family, and eight
absent families. A query succeeds at rank five when its source appears among
the first five candidates. The labels come from the image generator.

```powershell
cargo build --workspace --release --locked --offline
python -B benchmarks/copy_smoke.py target/release/openlens.exe
```

| Transform | DCT-estimated variants, debug | Rehashed orientations, release |
|---|---:|---:|
| JPEG quality 60 | 8/8 | 8/8 |
| Resize to 180 × 180 | 8/8 | 8/8 |
| Rotation and reflection | 3/8 | 8/8 |
| Reduced brightness | 8/8 | 8/8 |
| Watermark | 8/8 | 8/8 |
| All positive queries | 35/40 | 40/40 |
| Absent queries with any candidate | 0/8 | 0/8 |

The original implementation reached a reciprocal rank at five of 0.875. The
release build with transformed-pixel rehashing reached 1.0. Its positive query
latency, including file reading, decode, fingerprinting and index search, was
39.3025 ms p50, 93.5005 ms p95 and 104.7918 ms p99. The two builds used different
optimization profiles, so no latency comparison is reported.

In a targeted probe, the closest DCT estimate for the eight transposed query
images differed by 20–46 bits. Reversing the pixel transform and rehashing gave
distance zero in all eight cases. The candidate thresholds stayed the same.
The smoke corpus is too small to estimate general recall or false acceptance.
