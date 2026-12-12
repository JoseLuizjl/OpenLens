"""Regenerate RGB resize fixtures with Pillow 12.0.0."""

import json
import random
from pathlib import Path

from PIL import Image, __version__


def cover(image, size):
    width, height = size
    source_width, source_height = image.size
    if width * source_height >= height * source_width:
        scaled = (width, width * source_height // source_width)
    else:
        scaled = (height * source_width // source_height, height)
    left = round((scaled[0] - width) / 2)
    top = round((scaled[1] - height) / 2)
    return image.resize(scaled, Image.Resampling.BICUBIC).crop((left, top, left + width, top + height))


def main():
    if __version__ != "12.0.0":
        raise RuntimeError(f"expected reference Pillow 12.0.0, found {__version__}")
    rng = random.Random(416)
    reduction = [((w, h), (2, 2)) for w, h in [(7, 5), (5, 7), (1, 5), (5, 2), (2, 3), (8, 8)]]
    other = [((1, 1), (4, 3)), ((3, 2), (4, 3)), ((2, 3), (4, 3)), ((31, 2), (3, 3)), ((2, 31), (3, 3)), ((2, 2), (2, 2))]
    cases = []
    for source, target in reduction + other:
        pixels = rng.randbytes(source[0] * source[1] * 3)
        image = Image.frombytes("RGB", source, pixels)
        cases.append({
            "source": source,
            "target": target,
            "pixels": list(pixels),
            "bilinear": list(image.resize(target, Image.Resampling.BILINEAR).tobytes()),
            "bicubic": list(cover(image, target).tobytes()),
        })
    output = "[\n" + ",\n".join("  " + json.dumps(case) for case in cases) + "\n]\n"
    Path(__file__).with_name("pillow_resize.json").write_text(output, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
