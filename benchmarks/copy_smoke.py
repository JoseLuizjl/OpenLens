"""Evaluate copy candidate recall and absent-query behavior on generated images."""

import argparse
import json
import pathlib
import random
import tempfile

from PIL import Image, ImageDraw, ImageEnhance

from exact_smoke import invoke, percentiles


SIDE = 128
FAMILIES = 8
TOP_K = 5


def fixture(seed):
    rng = random.Random(seed)
    background = rng.randrange(25, 70)
    image = Image.new("L", (SIDE, SIDE), background)
    draw = ImageDraw.Draw(image)
    for _ in range(24):
        x, y = rng.randrange(SIDE - 20), rng.randrange(SIDE - 20)
        box = (x, y, x + rng.randrange(8, 50), y + rng.randrange(8, 50))
        shade = rng.randrange(50, 230)
        if rng.randrange(2):
            draw.rectangle(box, fill=shade)
        else:
            draw.ellipse(box, fill=shade)
    image.putdata([min(255, max(0, sample + rng.randrange(-9, 10))) for sample in image.getdata()])
    return image


def write_queries(image, directory):
    directory.mkdir()
    watermark = image.copy()
    draw = ImageDraw.Draw(watermark)
    draw.rectangle((SIDE - 32, SIDE - 12, SIDE - 5, SIDE - 4), outline=255)
    transforms = {
        "jpeg": ("jpg", image),
        "resize": ("png", image.resize((180, 180), Image.Resampling.LANCZOS)),
        "rotation_reflection": ("png", image.transpose(Image.Transpose.TRANSVERSE)),
        "brightness": ("png", ImageEnhance.Brightness(image).enhance(0.75)),
        "watermark": ("png", watermark),
    }
    for name, (extension, transformed) in transforms.items():
        path = directory / f"{name}.{extension}"
        if extension == "jpg":
            transformed.save(path, quality=60)
        else:
            transformed.save(path)
        yield name, path


def benchmark(binary, workspace):
    index = workspace / "index"
    corpus = workspace / "corpus"
    corpus.mkdir()
    invoke(binary, index, "init")
    for seed in range(FAMILIES):
        fixture(seed).save(corpus / f"family-{seed}.png")
    report, _ = invoke(binary, index, "index", "add", str(corpus))
    if report["indexed"] != FAMILIES:
        raise RuntimeError(f"expected {FAMILIES} indexed families, found {report}")

    ranks_by_transform = {}
    absent_candidates = 0
    timings = []
    for seed in range(FAMILIES):
        original = corpus / f"family-{seed}.png"
        response, _ = invoke(binary, index, "search", str(original), "--intent", "exact")
        expected = response["matches"][0]["asset_id"]
        queries = write_queries(fixture(seed), workspace / f"query-{seed}")
        for transform, path in queries:
            response, _ = invoke(binary, index, "search", str(path), "--intent", "copy", "--limit", str(TOP_K))
            returned = response["matches"] + response["related"]
            rank = next((i for i, candidate in enumerate(returned[:TOP_K], start=1) if candidate["asset_id"] == expected), None)
            ranks_by_transform.setdefault(transform, []).append(rank)
            timings.append(response["elapsed_ms"])

        absent = workspace / f"absent-{seed}.png"
        fixture(seed + 1000).save(absent)
        response, _ = invoke(binary, index, "search", str(absent), "--intent", "copy", "--limit", str(TOP_K))
        if response["matches"]:
            raise RuntimeError("exact match for a generated absent family")
        absent_candidates += bool(response["related"])

    ranks = [rank for values in ranks_by_transform.values() for rank in values]
    return {
        "dataset": "openlens-copy-smoke-v1",
        "index_size": FAMILIES,
        "top_k": TOP_K,
        "positive_queries": len(ranks),
        "retrieved_sources": sum(rank is not None for rank in ranks),
        "mean_reciprocal_rank_at_k": sum(1 / rank for rank in ranks if rank) / len(ranks),
        "retrieved_sources_by_transform": {name: sum(rank is not None for rank in values) for name, values in ranks_by_transform.items()},
        "absent_queries": FAMILIES,
        "absent_queries_with_unverified_candidates": absent_candidates,
        "positive_search_ms": percentiles(timings),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=pathlib.Path)
    parser.add_argument("--scratch", type=pathlib.Path, default=pathlib.Path("target"))
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    args.scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="openlens-copy-", dir=args.scratch) as directory:
        print(json.dumps(benchmark(binary, pathlib.Path(directory)), indent=2))


if __name__ == "__main__":
    main()
