# Offline image encoder parity

Compare an installed ONNX revision with embeddings generated independently by
its upstream reference. Use Python 3.11 or newer, approved local checkpoints,
and lossless images.
Include images of different shapes and content so the suite can detect resize,
normalization, orientation, layout, and ranking drift.

```sh
cargo build --workspace --release --features onnx --locked
python -B benchmarks/encoder_parity.py target/release/openlens /path/to/libonnxruntime.so ./data ./fixtures/reference.json
```

Place the reference JSON beside the fixture images. Use these fields.

| Field | Value |
|---|---|
| `schema_version` | `1` |
| `model` | Registry `id`, `revision`, `output`, `representation`, and `preprocessing`, plus the installed ONNX `artifact_sha256` |
| `reference` | Independent reference `implementation`, `version`, and `checkpoint_sha256` |
| `examples` | Two to 256 records with relative `image`, file `sha256`, and reference `embedding` |
| `k` | Neighborhood size from one through the fixture count minus one |
| `tolerances` | `max_absolute_error`, `min_cosine`, and `min_recall_at_k` |

Generate the reference embeddings with the original model and preprocessing in
a pinned CPU environment. Record versions, model provenance, fixture licenses
and the intended interpolation and postprocessing with the reference. Set
tolerances before running the comparison. The runner checks every image hash
and compares each output and reference at the graph's float32 precision. It reports the worst
absolute error, lowest cosine similarity, and lowest neighborhood recall
across fixtures. Both neighborhood rankings use the representation's native
metric, with relative image paths as the tie breaker. Use nonzero vectors so
cosine similarity is defined.

The report includes the reference document digest, both checkpoint digests, the ONNX
Runtime library digest, the installed model contract, input hashes, and
observed scores. Exit 0 means all thresholds passed, 1 means at least one
threshold failed, and 2 means the input, model contract, or CLI failed.

## Generated fixture

The smoke script installs the local Flatten graph, generates five RGB fixtures,
and compares the CLI output with independent channel normalization and layout
calculations. It also checks a swapped embedding and a mismatched model digest.

```sh
python -B benchmarks/encoder_parity_smoke.py target/release/openlens /path/to/libonnxruntime.so
```

## Upstream checkpoints

The SSCD square-resize reference uses RGB input, a direct resize to 320 by 320,
and channel normalization with means `[0.485, 0.456, 0.406]` and standard
deviations `[0.229, 0.224, 0.225]`. Select `pillow_bilinear_stretch` in the
manifest for this profile. Record the TorchScript and exported ONNX digests separately.
SSCD preprocessing and output parity still require approved checkpoint tests.
[SSCD inference documentation](https://github.com/facebookresearch/sscd-copy-detection#inference-using-sscd-models)

For a semantic model, record the exact OpenCLIP architecture and pretrained tag,
then generate references with the image preprocessing returned by that model's
upstream loader. Use `pillow_bicubic_center_crop` for a checkpoint that calls
for a Pillow bicubic resize to cover the target and a torchvision center crop.
Audit the checkpoint's license and source before using it.
Measure image/text projection parity separately when the text adapter is
available. [OpenCLIP documentation](https://github.com/mlfoundations/open_clip#usage)

The `pillow_*` profiles work on decoded 8-bit RGB pixels. The bicubic profile
rounds resized dimensions down and centers using ties-to-even crop offsets.
Install a new model revision to select a different preprocessing contract.
With Pillow 12.0.0 installed, regenerate the golden fixtures using
`python -B fixtures/onnx/generate_resize_golden.py`.
[Pillow RGB resampling](https://github.com/python-pillow/Pillow/blob/12.0.0/src/libImaging/Resample.c)
[torchvision center crop](https://github.com/pytorch/vision/blob/v0.24.0/torchvision/transforms/functional.py)
