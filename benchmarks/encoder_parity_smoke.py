"""Exercise passing, mismatched, and incompatible encoder parity references."""

import argparse
import json
import pathlib
import subprocess
import sys
import tempfile

from encoder_parity import sha256, vector
from exact_smoke import invoke
from vector_smoke import FIXTURES, rgb_vector, write_rgb


def smoke(binary, runtime, root):
    if vector([3.4028235e38], 1) != (float.fromhex("0x1.fffffep+127"),):
        raise RuntimeError("the largest finite float32 failed to round-trip through JSON")
    index = root / "index"
    invoke(binary, index, "init")
    manifest_path = FIXTURES / "flatten.json"
    invoke(binary, index, "models", "install", "--manifest", str(manifest_path),
           "--artifact", str(FIXTURES / "flatten.onnx"))
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    examples = []
    for number, color in enumerate([(255, 0, 0), (230, 0, 0), (0, 255, 0), (0, 220, 0), (0, 0, 255)]):
        path = root / f"fixture-{number}.png"
        write_rgb(path, color)
        examples.append({"image": path.name, "sha256": sha256(path), "embedding": rgb_vector(color)})
    spec = {
        "schema_version": 1,
        "model": {
            **{name: manifest[name] for name in ("id", "revision", "output", "representation", "preprocessing")},
            "artifact_sha256": manifest["artifact"]["sha256"],
        },
        "reference": {
            "implementation": "independent RGB channel normalization and NCHW flattening",
            "version": "fixture-rgb-v1",
            "checkpoint_sha256": manifest["artifact"]["sha256"],
        },
        "k": 1,
        "tolerances": {"max_absolute_error": 1e-7, "min_cosine": 0.999999, "min_recall_at_k": 1.0},
        "examples": examples,
    }
    reference = root / "reference.json"
    tool = pathlib.Path(__file__).with_name("encoder_parity.py")

    def run():
        reference.write_text(json.dumps(spec), encoding="utf-8")
        return subprocess.run([sys.executable, "-B", str(tool), str(binary), str(runtime), str(index), str(reference)],
                              check=False, capture_output=True, encoding="utf-8", timeout=90)

    success = run()
    if success.returncode != 0:
        raise RuntimeError(f"valid independent parity reference failed: {success.stderr or success.stdout}")
    report = json.loads(success.stdout)
    if not report["passed"] or report["min_recall_at_k"] != 1.0 or len(report["fixtures"]) != 5:
        raise RuntimeError(f"unexpected positive parity report: {report}")

    examples[1]["embedding"], examples[4]["embedding"] = examples[4]["embedding"], examples[1]["embedding"]
    mismatch = run()
    if mismatch.returncode != 1:
        raise RuntimeError(f"embedding mismatches must exit 1: {mismatch.stderr or mismatch.stdout}")
    failure = json.loads(mismatch.stdout)
    if failure["passed"] or failure["min_recall_at_k"] >= 1.0 or failure["max_absolute_error"] <= 0.5:
        raise RuntimeError(f"numerical and ranking regressions went undetected: {failure}")

    spec["model"]["artifact_sha256"] = "0" * 64
    incompatible = run()
    if incompatible.returncode != 2 or "does not match the parity reference contract" not in incompatible.stderr:
        raise RuntimeError(f"incompatible artifact was accepted: {incompatible.stderr or incompatible.stdout}")
    return {
        "fixtures": len(report["fixtures"]),
        "reference_document_sha256": report["reference_document_sha256"],
        "max_absolute_error": report["max_absolute_error"],
        "min_cosine": report["min_cosine"],
        "min_recall_at_1": report["min_recall_at_k"],
        "numerical_mismatch_recall_at_1": failure["min_recall_at_k"],
        "numerical_mismatch_max_error": failure["max_absolute_error"],
        "rejected_incompatible_artifact": True,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=pathlib.Path)
    parser.add_argument("runtime", type=pathlib.Path)
    parser.add_argument("--scratch", type=pathlib.Path, default=pathlib.Path("target"))
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    runtime = args.runtime.resolve(strict=True)
    args.scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="openlens-encoder-parity-", dir=args.scratch) as folder:
        print(json.dumps(smoke(binary, runtime, pathlib.Path(folder)), indent=2))


if __name__ == "__main__":
    main()
