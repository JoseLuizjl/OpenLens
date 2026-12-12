"""Compare filtered ANN retrieval with exact search on generated RGB images."""

import argparse
import json
import pathlib
import random
import tempfile

from exact_smoke import invoke, percentiles
from vector_smoke import FIXTURES, write_rgb


def benchmark(binary, runtime, root, count, queries):
    index = root / "index"
    corpus = root / "corpus"
    corpus.mkdir()
    rng = random.Random(8832)
    for item, packed in enumerate(rng.sample(range(1 << 24), count + queries)):
        color = packed.to_bytes(3, "little")
        path = corpus / f"asset-{item}.png" if item < count else root / f"query-{item - count}.png"
        write_rgb(path, color)
    private = root / "private.png"
    private.write_bytes((root / "query-0.png").read_bytes())
    model = ("--model", "fixture-flatten", "--revision", "v1")
    runtime_flags = ("--runtime", str(runtime))
    invoke(binary, index, "init")
    invoke(binary, index, "models", "install", "--manifest", str(FIXTURES / "flatten.json"),
           "--artifact", str(FIXTURES / "flatten.onnx"))
    invoke(binary, index, "collection", "create", "private")
    ingest, _ = invoke(binary, index, "index", "add", str(corpus), *model, *runtime_flags, timeout=180)
    if ingest["indexed"] != count:
        raise RuntimeError(f"incomplete benchmark corpus: {ingest}")
    invoke(binary, index, "index", "add", str(private), "--collection", "private", *model, *runtime_flags)
    graph, build_seconds = invoke(binary, index, "index", "build-ann", *model)
    if graph["nodes"] != count:
        raise RuntimeError(f"ANN build has the wrong number of eligible members: {graph}")
    invoke(binary, index, "index", "verify")

    limit = 10
    exact_times, ann_times, exact_cli, ann_cli, recalls = [], [], [], [], []
    max_reranked = 0
    for query in range(queries):
        args = ("search", str(root / f"query-{query}.png"), "--intent", "vector", "--limit", str(limit),
                *model, *runtime_flags)
        if query % 2:
            ann, ann_seconds = invoke(binary, index, *args, "--backend", "ann")
            exact, exact_seconds = invoke(binary, index, *args)
        else:
            exact, exact_seconds = invoke(binary, index, *args)
            ann, ann_seconds = invoke(binary, index, *args, "--backend", "ann")
        hits = ann["candidates"]
        if (len(hits) != limit or ann["vectors_scanned"] > min(4 * limit, count)
                or exact["vectors_scanned"] != count or ann["backend"] != "ann"):
            raise RuntimeError("unexpected ANN result size, rerank budget, or backend")
        for hit in hits:
            path = pathlib.Path(hit["example_path"])
            if not path.parent.samefile(corpus):
                raise RuntimeError(f"ANN result {path} is outside the default collection directory {corpus}")
        expected = {hit["asset_id"] for hit in exact["candidates"]}
        recalls.append(len(expected.intersection(hit["asset_id"] for hit in hits)) / limit)
        max_reranked = max(max_reranked, ann["vectors_scanned"])
        exact_times.append(exact["timing_ms"]["scan"])
        ann_times.append(ann["timing_ms"]["scan"])
        exact_cli.append(1000 * exact_seconds)
        ann_cli.append(1000 * ann_seconds)
    mean = sum(recalls) / len(recalls)
    if mean < 0.95 or min(recalls) < 0.8:
        raise RuntimeError(f"ANN smoke recall@10 below the fixture threshold: {recalls}")
    return {
        "dataset": "openlens-ann-rgb-8832",
        "model": "fixture-flatten@v1",
        "vectors": count,
        "dimensions": 12,
        "queries": queries,
        "mean_recall_at_10": mean,
        "min_recall_at_10": min(recalls),
        "largest_rerank": max_reranked,
        "graph_bytes": graph["segment_bytes"],
        "graph_build_ms": graph["elapsed_ms"],
        "graph_build_cli_ms": 1000 * build_seconds,
        "exact_search_ms": percentiles(exact_times),
        "ann_search_ms": percentiles(ann_times),
        "exact_cli_ms": percentiles(exact_cli),
        "ann_cli_ms": percentiles(ann_cli),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=pathlib.Path)
    parser.add_argument("runtime", type=pathlib.Path)
    parser.add_argument("--count", type=int, default=128)
    parser.add_argument("--queries", type=int, default=12)
    parser.add_argument("--scratch", type=pathlib.Path, default=pathlib.Path("target"))
    args = parser.parse_args()
    if not (40 <= args.count <= 1024 and 1 <= args.queries <= 100):
        parser.error("use 40 to 1024 images and 1 to 100 queries")
    binary = args.binary.resolve(strict=True)
    runtime = args.runtime.resolve(strict=True)
    args.scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="openlens-ann-smoke-", dir=args.scratch) as folder:
        print(json.dumps(benchmark(binary, runtime, pathlib.Path(folder), args.count, args.queries), indent=2))


if __name__ == "__main__":
    main()
