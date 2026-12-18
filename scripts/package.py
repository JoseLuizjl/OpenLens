"""Bundle a native OpenLens build and compiled browser assets."""

import argparse
import gzip
import hashlib
from pathlib import Path
import stat
import tarfile
import tempfile


ROOT = Path(__file__).resolve().parents[1]


def bundle_files(binary, web):
    if binary.name not in {"openlens", "openlens.exe"}:
        raise ValueError("expected a native openlens or openlens.exe executable")
    assets = web / "assets"
    if web.is_symlink() or assets.is_symlink() or not assets.is_dir():
        raise ValueError("expected a compiled web assets directory")
    files = [
        (binary.name, binary, 0o755),
        ("LICENSE", ROOT / "LICENSE", 0o644),
        ("README.md", ROOT / "scripts" / "bundle-readme.md", 0o644),
        ("web/index.html", web / "index.html", 0o644),
    ]
    scripts = [path for path in assets.iterdir() if path.suffix in {".js", ".css"}]
    if not any(path.suffix == ".js" for path in scripts):
        raise ValueError("the web build has no JavaScript files")
    files.extend((f"web/assets/{path.name}", path, 0o644) for path in scripts)
    for _, path, _ in files:
        mode = path.lstat().st_mode
        if not stat.S_ISREG(mode) or path.stat().st_size == 0:
            raise ValueError(f"expected a nonempty regular file at {path}")
    return sorted(files)


def package(binary, web, output):
    if not output.name.endswith(".tar.gz"):
        raise ValueError("the output archive name must end in .tar.gz")
    files = bundle_files(binary, web)
    checksum = output.with_name(f"{output.name}.sha256")
    if output.exists() or checksum.exists():
        raise FileExistsError(f"choose a new output name for {output}")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as directory:
        scratch = Path(directory)
        archive = scratch / output.name
        with archive.open("wb") as stream:
            with gzip.GzipFile(filename="", mode="wb", fileobj=stream, mtime=0) as compressed:
                with tarfile.open(mode="w", fileobj=compressed) as tar:
                    for name, source, mode in files:
                        content = tarfile.TarInfo(name)
                        content.mode = mode
                        with source.open("rb") as payload:
                            content.size = source.stat().st_size
                            tar.addfile(content, payload)
        with archive.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        digest_path = scratch / checksum.name
        digest_path.write_text(f"{digest}  {output.name}\n", encoding="utf-8", newline="\n")
        archive.replace(output)
        digest_path.replace(checksum)
    return digest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--web", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        digest = package(args.binary, args.web, args.output)
    except (OSError, ValueError) as error:
        parser.exit(1, f"openlens package: {error}\n")
    print(f"{digest}  {args.output}")


if __name__ == "__main__":
    main()
