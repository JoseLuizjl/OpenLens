import hashlib
from pathlib import Path
import tarfile
import tempfile
import unittest

from package import package


class BundleTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.binary = self.root / "openlens"
        self.binary.write_bytes(b"fixture binary")
        self.web = self.root / "dist"
        assets = self.web / "assets"
        assets.mkdir(parents=True)
        (self.web / "index.html").write_text('<script src="/assets/app.js"></script>', encoding="utf-8")
        (assets / "app.js").write_text("document.title = 'OpenLens';", encoding="utf-8")
        (assets / "app.js.map").write_text("{}", encoding="utf-8")

    def test_deterministic_archive_and_checksum(self):
        first = self.root / "OpenLens-test.tar.gz"
        second = self.root / "OpenLens-repeat.tar.gz"
        digest = package(self.binary, self.web, first)
        self.assertEqual(digest, package(self.binary, self.web, second))
        self.assertEqual(digest, hashlib.sha256(first.read_bytes()).hexdigest())
        self.assertEqual(
            first.with_suffix(".gz.sha256").read_text(encoding="utf-8"),
            f"{digest}  {first.name}\n",
        )
        with tarfile.open(first) as archive:
            self.assertEqual(
                archive.getnames(),
                ["LICENSE", "README.md", "openlens", "web/assets/app.js", "web/index.html"],
            )
            self.assertEqual(archive.getmember("openlens").mode, 0o755)
            self.assertEqual(archive.getmember("web/index.html").mode, 0o644)
        with self.assertRaises(FileExistsError):
            package(self.binary, self.web, first)

    def test_rejects_incomplete_build(self):
        output = self.root / "OpenLens-test.tar.gz"
        (self.web / "assets" / "app.js").unlink()
        with self.assertRaisesRegex(ValueError, "no JavaScript"):
            package(self.binary, self.web, output)
        self.assertFalse(output.exists())
