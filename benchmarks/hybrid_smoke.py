"""Compare copy rankings with a generated ONNX encoder on four fixture families."""

import argparse
import json
import pathlib
import tempfile

from copy_smoke import fixture, write_queries
from exact_smoke import invoke

ROOT = pathlib.Path(__file__).resolve().parents[1]
FAMILIES = 4
TOP_K = 3


def benchmark(cli, runtime, root):
    encoder = ["--model", "fixture-flatten", "--revision", "v1", "--runtime", str(runtime)]
    routes = {"classical": [], "hybrid": encoder}
    index = root / "index"
    corpus = root / "corpus"
    corpus.mkdir()
    model_fixture = ROOT / "fixtures" / "onnx"
    manifest = json.loads((model_fixture / "flatten.json").read_text(encoding="utf8"))
    manifest["representation"]["purpose"] = "copy"
    manifest_path = root / "copy-manifest.json"
    manifest_path.write_text(json.dumps(manifest), encoding="utf8")
    invoke(cli, index, "init")
    invoke(cli, index, "models", "install", "--manifest", str(manifest_path),
           "--artifact", str(model_fixture / "flatten.onnx"))
    for seed in range(FAMILIES):
        fixture(seed).save(corpus / f"family-{seed}.png")
    report, _ = invoke(cli, index, "index", "add", str(corpus), *encoder)
    if report["indexed"] != FAMILIES:
        raise RuntimeError(f"incomplete corpus ingestion: {report}")

    ranks = {name: [] for name in routes}
    absent = {name: {"candidate_queries": 0, "accepted": 0} for name in routes}
    for seed in range(FAMILIES):
        exact, _ = invoke(cli, index, "search", str(corpus / f"family-{seed}.png"))
        asset = exact["matches"][0]["asset_id"]
        for _, path in write_queries(fixture(seed), root / f"query-{seed}"):
            for name, options in routes.items():
                found, _ = invoke(cli, index, "search", str(path), "--intent", "copy",
                                  "--limit", str(TOP_K), *options)
                candidates = found["matches"] + found["related"]
                rank = next((position for position, hit in enumerate(candidates[:TOP_K], 1)
                             if hit["asset_id"] == asset), None)
                ranks[name].append(rank)
        unknown = root / f"absent-{seed}.png"
        fixture(seed + 1000).save(unknown)
        for name, options in routes.items():
            found, _ = invoke(cli, index, "search", str(unknown), "--intent", "copy",
                              "--limit", str(TOP_K), *options)
            absent[name]["candidate_queries"] += bool(found["related"])
            absent[name]["accepted"] += bool(found["matches"])
    return {
        "fixture": "four families and five transforms from openlens-copy-smoke-v1",
        "checkpoint": "generated fixture-flatten@v1, 12-dimensional RGB tensor",
        "positives": {name: {
            "queries": len(values),
            "top1": values.count(1),
            "top3": sum(rank is not None for rank in values),
            "mrr_at_3": sum(1 / rank for rank in values if rank) / len(values),
        } for name, values in ranks.items()},
        "absent_queries": absent,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=pathlib.Path)
    parser.add_argument("runtime", type=pathlib.Path)
    parser.add_argument("--scratch", type=pathlib.Path, default=ROOT / "target" / "temp")
    args = parser.parse_args()
    args.scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="hybrid-quality-", dir=args.scratch) as directory:
        result = benchmark(args.binary.resolve(strict=True), args.runtime.resolve(strict=True),
                           pathlib.Path(directory).resolve())
    print(json.dumps(result, indent=2))
    if any(outcome["accepted"] for outcome in result["absent_queries"].values()):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
