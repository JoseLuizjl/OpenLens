"""Measure the release CLI using deterministic, generated PNG files."""

import argparse
import json
import math
import pathlib
import platform
import struct
import subprocess
import tempfile
import time
import zlib


SIDE = 64
CORPUS_SIZE = 32
DATASET = "openlens-exact-smoke-v1"
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"


def png_chunk(name, data):
    return (
        struct.pack(">I", len(data))
        + name
        + data
        + struct.pack(">I", zlib.crc32(name + data))
    )


def write_image(path, seed, compression=6):
    header = struct.pack(">IIBBBBB", SIDE, SIDE, 8, 0, 0, 0, 0)
    rows = b"".join(
        b"\0" + bytes((3 * x + 5 * y + seed) % 256 for x in range(SIDE))
        for y in range(SIDE)
    )
    path.write_bytes(
        PNG_SIGNATURE
        + png_chunk(b"IHDR", header)
        + png_chunk(b"IDAT", zlib.compress(rows, compression))
        + png_chunk(b"IEND", b"")
    )


def invoke(binary, index, *args, timeout=30):
    started = time.perf_counter()
    completed = subprocess.run(
        [str(binary), "--offline", "--index", str(index), "--format", "json", *args],
        capture_output=True,
        check=False,
        encoding="utf-8",
        timeout=timeout,
    )
    elapsed = time.perf_counter() - started
    if completed.returncode != 0:
        raise RuntimeError(f"{args[0]} exited {completed.returncode}: {completed.stderr.strip()}")
    return json.loads(completed.stdout), elapsed


def percentiles(values):
    ranked = sorted(values)
    return {
        f"p{p}": round(ranked[math.ceil(len(ranked) * p / 100) - 1], 4)
        for p in (50, 95, 99)
    }


def benchmark(binary, root, repetitions):
    corpus = root / "corpus"
    corpus.mkdir()
    for seed in range(CORPUS_SIZE):
        write_image(corpus / f"fixture-{seed:02}.png", seed)
    original = corpus / "fixture-00.png"
    equivalent = root / "equivalent.png"
    absent = root / "absent.png"
    write_image(equivalent, 0, compression=1)
    write_image(absent, CORPUS_SIZE)
    if original.read_bytes() == equivalent.read_bytes():
        raise RuntimeError("lossless re-encoding fixture did not change file bytes")

    index = root / "index"
    invoke(binary, index, "init")
    ingestion, ingest_s = invoke(binary, index, "index", "add", str(corpus))
    stats, _ = invoke(binary, index, "index", "stats")
    if ingestion["indexed"] != CORPUS_SIZE or stats["assets"] != CORPUS_SIZE:
        raise RuntimeError(f"unexpected ingest result: {ingestion}, {stats}")

    cases = [(original, "exact_bytes"), (equivalent, "exact_pixels"), (absent, "no_match")]
    for image, _ in cases:
        invoke(binary, index, "search", str(image), "--intent", "exact")
    result = {}
    for image, expected in cases:
        cli_ms = []
        search_ms = []
        for _ in range(repetitions):
            response, duration_s = invoke(binary, index, "search", str(image), "--intent", "exact")
            actual = response["matches"][0]["match_type"] if response["matches"] else response["status"]
            if actual != expected:
                raise RuntimeError(f"{image.name}: expected {expected}, got {actual}")
            cli_ms.append(duration_s * 1000)
            search_ms.append(response["elapsed_ms"])
        result[expected] = {
            "verified_queries": repetitions,
            "cli_ms": percentiles(cli_ms),
            "search_ms": percentiles(search_ms),
        }
    integrity, _ = invoke(binary, index, "index", "verify")
    if integrity["integrity"] != "ok":
        raise RuntimeError("index verification failed")

    return {
        "dataset": DATASET,
        "platform": {"os": platform.system(), "release": platform.release(), "arch": platform.machine()},
        "fixture_count": CORPUS_SIZE,
        "input_dimensions": [SIDE, SIDE],
        "index_bytes": sum(path.stat().st_size for path in index.iterdir()),
        "ingest_images_per_second_including_process_start": round(CORPUS_SIZE / ingest_s, 3),
        "first_run_per_case_excluded": True,
        "process_per_query": True,
        "retrieval": result,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=pathlib.Path, help="OpenLens release executable")
    parser.add_argument("--repetitions", type=int, default=20, help="samples per query class")
    parser.add_argument("--scratch", type=pathlib.Path, default=pathlib.Path("target"))
    args = parser.parse_args()
    if args.repetitions < 1:
        parser.error("--repetitions must be positive")
    binary = args.binary.resolve(strict=True)
    args.scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="openlens-smoke-", dir=args.scratch) as directory:
        print(json.dumps(benchmark(binary, pathlib.Path(directory), args.repetitions), indent=2))


if __name__ == "__main__":
    main()
