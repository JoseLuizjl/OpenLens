"""Measure indexed crop localization on generated grayscale images."""

import argparse
import json
import math
import pathlib
import struct
import tempfile
import zlib

from exact_smoke import PNG_SIGNATURE, invoke, percentiles, png_chunk

WIDTH, HEIGHT = 320, 264
CROP_WIDTH, CROP_HEIGHT = 180, 160
COUNT = 8


def texture(seed):
    pixels = bytearray()
    for _ in range(WIDTH * HEIGHT):
        seed ^= (seed << 13) & 0xFFFFFFFF
        seed ^= seed >> 17
        seed ^= (seed << 5) & 0xFFFFFFFF
        pixels.append(seed & 255)
    return pixels


def write_gray(path, pixels, width, height):
    header = struct.pack(">IIBBBBB", width, height, 8, 0, 0, 0, 0)
    rows = b"".join(b"\0" + pixels[y * width:(y + 1) * width] for y in range(height))
    path.write_bytes(PNG_SIGNATURE + png_chunk(b"IHDR", header)
                     + png_chunk(b"IDAT", zlib.compress(rows)) + png_chunk(b"IEND", b""))


def benchmark(binary, root):
    index = root / "index"
    corpus = root / "corpus"
    corpus.mkdir()
    positives, negatives = [], []
    for case in range(COUNT):
        name = f"source-{case}.png"
        pixels = texture(147 + 17 * case)
        write_gray(corpus / name, pixels, WIDTH, HEIGHT)
        x, y = 25 + 6 * case, 31 + 5 * case
        crop = b"".join(pixels[r * WIDTH + x:r * WIDTH + x + CROP_WIDTH] for r in range(y, y + CROP_HEIGHT))
        query = root / f"crop-{case}.png"
        write_gray(query, crop, CROP_WIDTH, CROP_HEIGHT)
        positives.append((query, name, (x, y)))
        absent = root / f"absent-{case}.png"
        write_gray(absent, texture(771 + 11 * case), WIDTH, HEIGHT)
        negatives.append(absent)

    invoke(binary, index, "init")
    ingest, seconds = invoke(binary, index, "index", "add", str(corpus), "--regions")
    if ingest["indexed"] != COUNT:
        raise RuntimeError(f"incomplete corpus ingestion: {ingest}")
    invoke(binary, index, "index", "verify")

    origins, inliers, timing, cli_timing = [], [], [], []
    missed = []
    for query, name, expected in positives:
        found, elapsed = invoke(binary, index, "search", str(query), "--intent", "partial")
        timing.append(found["elapsed_ms"])
        cli_timing.append(1000 * elapsed)
        hits = found["matches"]
        if not hits or pathlib.Path(hits[0]["example_path"]).name != name:
            missed.append(name)
            continue
        alignment = hits[0]["alignment"]
        if alignment["region_in"] != "candidate":
            raise RuntimeError(f"unexpected alignment direction: {alignment}")
        origins.append(math.dist(alignment["polygon"][0], expected))
        inliers.append(alignment["inliers"])

    false_accepts = 0
    for query in negatives:
        found, _ = invoke(binary, index, "search", str(query), "--intent", "partial")
        false_accepts += bool(found["matches"])
    return {
        "dataset": "openlens-regional-texture-v1",
        "corpus_assets": COUNT,
        "positive_queries": len(positives),
        "top_one_matches": len(origins),
        "missed": missed,
        "negative_queries": len(negatives),
        "false_accepts": false_accepts,
        "max_origin_error_px": max(origins, default=None),
        "min_inliers": min(inliers, default=None),
        "segment_bytes": sum(path.stat().st_size for path in (index / "regions-v1").iterdir()),
        "ingest_images_per_second_including_process_start": COUNT / seconds,
        "positive_search_ms": percentiles(timing),
        "positive_cli_ms": percentiles(cli_timing),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=pathlib.Path)
    parser.add_argument("--scratch", type=pathlib.Path, default=pathlib.Path("target"))
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    args.scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="openlens-regional-smoke-", dir=args.scratch) as folder:
        result = benchmark(binary, pathlib.Path(folder))
    print(json.dumps(result, indent=2))
    if result["missed"] or result["false_accepts"] or result["max_origin_error_px"] > 2.0:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
