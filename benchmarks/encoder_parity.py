"""Compare installed OpenLens embeddings with an offline reference corpus."""

import argparse
import hashlib
import json
import math
import pathlib
import re
import struct
import subprocess
import sys

from exact_smoke import invoke

def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def vector(values, dimensions):
    if not isinstance(values, list) or len(values) != dimensions:
        raise ValueError(f"expected an embedding of {dimensions} values")
    if any(type(value) not in (int, float) or not math.isfinite(value) for value in values):
        raise ValueError("embedding values must be finite numbers")
    encoding = struct.Struct(f"<{dimensions}f")
    try:
        return encoding.unpack(encoding.pack(*values))
    except OverflowError as error:
        raise ValueError("embedding value exceeds the float32 range") from error


def cosine(left, right):
    left_norm, right_norm = math.hypot(*left), math.hypot(*right)
    if not left_norm or not right_norm:
        raise ValueError("cosine parity requires nonzero embeddings")
    return max(-1.0, min(1.0, math.fsum(a / left_norm * (b / right_norm) for a, b in zip(left, right))))


def recall(reference, actual, metric, k):
    def distance(left, right):
        if metric == "euclidean":
            return math.dist(left, right)
        if metric == "cosine":
            return -cosine(left, right)
        return -math.fsum(a * b for a, b in zip(left, right))

    def neighbors(corpus, key):
        ranked = sorted((distance(corpus[key], item), other) for other, item in corpus.items() if other != key)
        return {other for _, other in ranked[:k]}

    return [len(neighbors(reference, key) & neighbors(actual, key)) / k for key in reference]


def reject_constant(value):
    raise ValueError(f"reference contains invalid JSON number {value}")


def evaluate(binary, runtime, index, reference_path):
    reference_bytes = reference_path.read_bytes()
    spec = json.loads(reference_bytes, parse_constant=reject_constant)
    if spec["schema_version"] != 1:
        raise ValueError("unsupported parity reference schema")
    origin = spec["reference"]
    if (not all(isinstance(origin[field], str) and origin[field].strip() for field in ("implementation", "version"))
            or not re.fullmatch(r"[0-9a-f]{64}", origin["checkpoint_sha256"])):
        raise ValueError("reference provenance requires implementation, version and checkpoint SHA-256")
    k = spec["k"]
    examples = spec["examples"]
    limits = spec["tolerances"]
    absolute_limit = limits["max_absolute_error"]
    cosine_limit = limits["min_cosine"]
    recall_limit = limits["min_recall_at_k"]
    if any(type(value) not in (int, float) for value in (absolute_limit, cosine_limit, recall_limit)):
        raise ValueError("parity tolerances must be numbers")
    if (type(k) is not int or not 1 <= k < len(examples) <= 256 or not math.isfinite(absolute_limit)
            or absolute_limit < 0 or not -1 <= cosine_limit <= 1 or not 0 <= recall_limit <= 1):
        raise ValueError("invalid parity fixture count, k, or tolerance")

    model = spec["model"]
    identity = (model["id"], "--revision", model["revision"])
    registered, _ = invoke(binary, index, "models", "verify", *identity)
    if (registered["artifact"]["sha256"] != model["artifact_sha256"]
            or registered["preprocessing"] != model["preprocessing"]
            or registered["representation"] != model["representation"]
            or registered["output"] != model["output"]):
        raise ValueError("installed model does not match the parity reference contract")
    dimensions = registered["output"]["shape"][1]
    metric = model["representation"]["metric"]
    runtime_digest = sha256(runtime)
    reference, actual = {}, {}
    errors, similarities, fixture_hashes = [], [], {}
    fixture_root = reference_path.parent
    seen = set()
    for example in examples:
        name = example["image"]
        relative = pathlib.Path(name)
        image = (fixture_root / relative).resolve(strict=True)
        if relative.is_absolute() or image in seen or not image.is_relative_to(fixture_root) or not image.is_file():
            raise ValueError(f"duplicate image or image outside the fixture directory: {name}")
        seen.add(image)
        digest = sha256(image)
        if digest != example["sha256"]:
            raise ValueError(f"image SHA-256 differs from the parity reference: {name}")
        expected = vector(example["embedding"], dimensions)
        result, _ = invoke(binary, index, "models", "embed", *identity, "--image", str(image), "--runtime", str(runtime))
        if (result["provider"] != "cpu" or result["model_id"] != model["id"]
                or result["revision"] != model["revision"]
                or result["representation_id"] != model["representation"]["id"]):
            raise ValueError(f"embedding reply has the wrong model contract: {name}")
        observed = vector(result["embedding"], dimensions)
        reference[name], actual[name] = expected, observed
        fixture_hashes[name] = digest
        errors.append(max(abs(a - b) for a, b in zip(expected, observed)))
        similarities.append(cosine(expected, observed))

    if sha256(runtime) != runtime_digest:
        raise ValueError("ONNX Runtime library changed during evaluation")
    lowest_recall = min(recall(reference, actual, metric, k))
    highest_error, lowest_cosine = max(errors), min(similarities)
    return {
        "passed": highest_error <= absolute_limit and lowest_cosine >= cosine_limit and lowest_recall >= recall_limit,
        "model": model,
        "reference": origin,
        "reference_document_sha256": hashlib.sha256(reference_bytes).hexdigest(),
        "runtime_sha256": runtime_digest,
        "fixtures": fixture_hashes,
        "dimensions": dimensions,
        "k": k,
        "tolerances": limits,
        "max_absolute_error": highest_error,
        "min_cosine": lowest_cosine,
        "min_recall_at_k": lowest_recall,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=pathlib.Path)
    parser.add_argument("runtime", type=pathlib.Path)
    parser.add_argument("index", type=pathlib.Path)
    parser.add_argument("reference", type=pathlib.Path)
    args = parser.parse_args()
    try:
        result = evaluate(*(path.resolve(strict=True) for path in (args.binary, args.runtime, args.index, args.reference)))
        report = json.dumps(result, indent=2, allow_nan=False)
    except (KeyError, OSError, OverflowError, RuntimeError, subprocess.SubprocessError, TypeError, ValueError) as error:
        parser.exit(2, f"encoder parity: {error}\n")
    print(report)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
