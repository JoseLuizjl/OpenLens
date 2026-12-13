"""Measure indexed crop localization on generated grayscale images."""

import argparse
import json
import math
import pathlib
import statistics
import struct
import tempfile
import zlib

from exact_smoke import PNG_SIGNATURE, invoke, percentiles, png_chunk

WIDTH, HEIGHT = 320, 264
CROP_WIDTH, CROP_HEIGHT = 180, 160
SMOKE_CROP = (CROP_WIDTH, CROP_HEIGHT)
VISIBILITY_CROPS = ((64, 54), (112, 96), SMOKE_CROP, (240, 192), (280, 224))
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


def polygon_area(vertices):
    edges = zip(vertices, vertices[1:] + vertices[:1])
    return abs(sum(x0 * y1 - x1 * y0 for (x0, y0), (x1, y1) in edges)) / 2


def clip_at_axis(vertices, axis, boundary, direction):
    if not vertices:
        return []
    clipped = []
    previous = vertices[-1]
    previous_distance = direction * (previous[axis] - boundary)
    for current in vertices:
        distance = direction * (current[axis] - boundary)
        if (distance >= 0) != (previous_distance >= 0):
            scale = previous_distance / (previous_distance - distance)
            clipped.append(tuple(a + (b - a) * scale for a, b in zip(previous, current)))
        if distance >= 0:
            clipped.append(current)
        previous, previous_distance = current, distance
    return clipped


def region_iou(vertices, expected):
    left, top, width, height = expected
    inside = clip_at_axis(vertices, 0, left, 1)
    inside = clip_at_axis(inside, 0, left + width, -1)
    inside = clip_at_axis(inside, 1, top, 1)
    inside = clip_at_axis(inside, 1, top + height, -1)
    overlap = polygon_area(inside)
    return overlap / (width * height + polygon_area(vertices) - overlap)


def visibility_metrics(width, height, measurements):
    overlaps = [iou for _, iou in measurements]
    return {
        "crop_width": width,
        "crop_height": height,
        "visible_fraction": width * height / (WIDTH * HEIGHT),
        "positive_queries": COUNT,
        "top_one_matches": len(measurements),
        "recall_at_1": len(measurements) / COUNT,
        "min_polygon_iou": min(overlaps, default=None),
        "mean_polygon_iou": statistics.fmean(overlaps) if overlaps else None,
        "max_origin_error_px": max((error for error, _ in measurements), default=None),
    }


def benchmark(binary, root, crop_sizes=(SMOKE_CROP,)):
    index = root / "index"
    corpus = root / "corpus"
    corpus.mkdir()
    positives, negatives = [], []
    for case in range(COUNT):
        name = f"source-{case}.png"
        pixels = texture(147 + 17 * case)
        write_gray(corpus / name, pixels, WIDTH, HEIGHT)
        for width, height in crop_sizes:
            x = min(25 + 6 * case, WIDTH - width)
            y = min(31 + 5 * case, HEIGHT - height)
            crop = b"".join(
                pixels[row * WIDTH + x:row * WIDTH + x + width] for row in range(y, y + height)
            )
            query = root / f"crop-{case}-{width}x{height}.png"
            write_gray(query, crop, width, height)
            positives.append((query, name, (x, y, width, height)))
        absent = root / f"absent-{case}.png"
        write_gray(absent, texture(771 + 11 * case), WIDTH, HEIGHT)
        negatives.append(absent)

    invoke(binary, index, "init")
    ingest, seconds = invoke(binary, index, "index", "add", str(corpus), "--regions")
    if ingest["indexed"] != COUNT:
        raise RuntimeError(f"incomplete corpus ingestion: {ingest}")
    invoke(binary, index, "index", "verify")

    origins, inliers, timing, cli_timing = [], [], [], []
    measurements = {size: [] for size in crop_sizes}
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
        x, y, width, height = expected
        error = math.dist(alignment["polygon"][0], (x, y))
        origins.append(error)
        measurements[width, height].append((error, region_iou(alignment["polygon"], expected)))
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
        "recall_by_visible_area": [
            visibility_metrics(width, height, measurements[width, height])
            for width, height in crop_sizes
        ],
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
    parser.add_argument("--sweep", action="store_true", help="measure five visible crop sizes")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    args.scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="openlens-regional-smoke-", dir=args.scratch) as folder:
        crop_sizes = VISIBILITY_CROPS if args.sweep else (SMOKE_CROP,)
        result = benchmark(binary, pathlib.Path(folder), crop_sizes)
    print(json.dumps(result, indent=2))
    smoke = next(
        item for item in result["recall_by_visible_area"]
        if (item["crop_width"], item["crop_height"]) == SMOKE_CROP
    )
    if result["false_accepts"] or smoke["top_one_matches"] != COUNT or smoke["max_origin_error_px"] > 2.0:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
