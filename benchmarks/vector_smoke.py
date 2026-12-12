"""Measure flat vector retrieval with a generated RGB corpus and ONNX graph."""

import argparse
import json
import math
import pathlib
import platform
import struct
import tempfile
import zlib

from exact_smoke import PNG_SIGNATURE, invoke, percentiles, png_chunk


FIXTURES = pathlib.Path(__file__).resolve().parents[1] / "fixtures" / "onnx"


def write_rgb(path, color):
    header = struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0)
    rows = (b"\0" + bytes(color) * 2) * 2
    path.write_bytes(PNG_SIGNATURE + png_chunk(b"IHDR", header)
                     + png_chunk(b"IDAT", zlib.compress(rows)) + png_chunk(b"IEND", b""))


def rgb_vector(color):
    return [struct.unpack("<f", struct.pack("<f", channel / 255))[0]
            for channel in color for _ in range(4)]


def benchmark(binary, runtime, root, count, repetitions):
    index = root / "index"
    corpus = root / "corpus"
    corpus.mkdir()
    colors = {}
    for item in range(count):
        name = f"asset-{item:03}.png"
        colors[name] = tuple((item * factor) % 256 for factor in (53, 29, 97))
        write_rgb(corpus / name, colors[name])
    query = root / "query.png"
    query_color = (253, 80, 26)
    write_rgb(query, query_color)
    query_values = rgb_vector(query_color)
    distances = {name: math.dist(query_values, rgb_vector(color)) for name, color in colors.items()}
    limit = min(count, 10)
    expected = sorted(distances.values())[:limit]

    model = ("--model", "fixture-flatten", "--revision", "v1", "--runtime", str(runtime))
    invoke(binary, index, "init")
    invoke(binary, index, "models", "install", "--manifest", str(FIXTURES / "flatten.json"),
           "--artifact", str(FIXTURES / "flatten.onnx"))
    ingest, ingest_seconds = invoke(binary, index, "index", "add", str(corpus), *model)
    if ingest["indexed"] != count:
        raise RuntimeError(f"unexpected ingest result: {ingest}")
    invoke(binary, index, "index", "verify")

    search = ("search", str(query), "--intent", "vector", "--limit", str(limit), *model)
    invoke(binary, index, *search)
    embedding, scan, cli = [], [], []
    for _ in range(repetitions):
        result, seconds = invoke(binary, index, *search)
        hits = result["candidates"]
        if result["vectors_scanned"] != count or len(hits) != limit:
            raise RuntimeError("unexpected candidate or scan count")
        for hit, distance in zip(hits, expected):
            oracle = distances[pathlib.Path(hit["example_path"]).name]
            if not math.isclose(hit["score"], oracle, abs_tol=1e-6) or not math.isclose(oracle, distance, abs_tol=1e-6):
                raise RuntimeError(f"rank differs from independent distance oracle: {hit}")
        embedding.append(result["timing_ms"]["embedding"])
        scan.append(result["timing_ms"]["scan"])
        cli.append(seconds * 1000)

    return {
        "dataset": "openlens-vector-rgb-v1",
        "model": "fixture-flatten@v1",
        "platform": platform.platform(terse=True),
        "vectors": count,
        "dimensions": 12,
        "metric": "euclidean",
        "segment_bytes": sum(path.stat().st_size for path in (index / "vectors-v1").iterdir()),
        "ingest_images_per_second_including_process_start": round(count / ingest_seconds, 3),
        "warmup_queries": 1,
        "process_per_query": True,
        "queries_verified_at_k": repetitions,
        "k": limit,
        "embedding_ms": percentiles(embedding),
        "exact_scan_ms": percentiles(scan),
        "cli_ms": percentiles(cli),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=pathlib.Path)
    parser.add_argument("runtime", type=pathlib.Path)
    parser.add_argument("--count", type=int, default=64)
    parser.add_argument("--repetitions", type=int, default=12)
    parser.add_argument("--scratch", type=pathlib.Path, default=pathlib.Path("target"))
    args = parser.parse_args()
    if not (1 <= args.count <= 256 and args.repetitions > 0):
        parser.error("use 1–256 images and a positive repetition count")
    binary = args.binary.resolve(strict=True)
    runtime = args.runtime.resolve(strict=True)
    args.scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="openlens-vector-smoke-", dir=args.scratch) as directory:
        print(json.dumps(benchmark(binary, runtime, pathlib.Path(directory), args.count, args.repetitions), indent=2))


if __name__ == "__main__":
    main()
