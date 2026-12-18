use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use image::{GrayImage, Luma};
use serde_json::Value;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

struct Fixture {
    _sandbox: tempfile::TempDir,
    index: PathBuf,
    images: PathBuf,
    archive: PathBuf,
    query: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let sandbox = tempfile::tempdir().unwrap();
        let index = sandbox.path().join("index");
        let images = sandbox.path().join("extracted");
        let archive = sandbox.path().join("images.zip");
        let query = sandbox.path().join("image.png");
        fs::create_dir(&images).unwrap();
        GrayImage::from_fn(32, 32, |x, y| Luma([(x * 5 + y * 2) as u8]))
            .save(&query)
            .unwrap();
        let fixture = Self {
            _sandbox: sandbox,
            index,
            images,
            archive,
            query,
        };
        success(fixture.cli(&["init"]));
        success(fixture.cli(&["collection", "create", "references"]));
        fixture
    }

    fn cli(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_openlens"))
            .arg("--index")
            .arg(&self.index)
            .args(["--offline", "--format", "json"])
            .args(args)
            .output()
            .unwrap()
    }

    fn ingest(&self) -> Output {
        self.cli(&[
            "index",
            "add-archive",
            self.archive.to_str().unwrap(),
            "--output",
            self.images.to_str().unwrap(),
            "--collection",
            "references",
        ])
    }
}

fn success(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let mut archive = ZipWriter::new(File::create(path).unwrap());
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, bytes) in entries {
        archive.start_file(*name, options).unwrap();
        archive.write_all(bytes).unwrap();
    }
    archive.finish().unwrap();
}

#[test]
fn imports_duplicate_images_with_scoped_search_and_stable_retries() {
    let fixture = Fixture::new();
    let image = fs::read(&fixture.query).unwrap();
    let entries = [("a/photo.PNG", &image[..]), ("b/photo.PNG", &image[..])];
    write_zip(
        &fixture.archive,
        &[entries[0], entries[1], ("metadata.txt", b"notes")],
    );
    let first = success(fixture.ingest());
    assert_eq!(first["indexed"], 2);
    assert_eq!(first["skipped"], 1);
    let directory = Path::new(first["extracted_directory"].as_str().unwrap());
    assert_eq!(fs::read_dir(directory).unwrap().count(), 2);
    let generation = success(fixture.cli(&["index", "stats"]))["generation"].clone();
    let retry = success(fixture.ingest());
    assert_eq!(retry["extracted_directory"], first["extracted_directory"]);
    assert_eq!(retry["unchanged"], 2);
    assert_eq!(
        success(fixture.cli(&["index", "stats"]))["generation"],
        generation
    );

    let query = fixture.query.to_str().unwrap();
    let result = success(fixture.cli(&["search", query, "--collection", "references"]));
    assert_eq!(result["matches"][0]["match_type"], "exact_bytes");
    assert_eq!(result["matches"][0]["occurrence_count"], 2);
    assert_eq!(
        success(fixture.cli(&["search", query]))["status"],
        "no_match"
    );

    write_zip(&fixture.archive, &entries);
    let revision = success(fixture.ingest());
    assert_ne!(
        revision["extracted_directory"],
        first["extracted_directory"]
    );
    assert!(directory.is_dir());
    assert_eq!(
        success(fixture.cli(&["index", "verify"]))["integrity"],
        "ok"
    );
}

#[test]
fn rejects_unsafe_members_and_capacity_before_publishing() {
    let fixture = Fixture::new();
    let image = fs::read(&fixture.query).unwrap();
    let generation = success(fixture.cli(&["index", "stats"]))["generation"].clone();
    let rejected = |reason: &str| {
        let output = fixture.ingest();
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(reason), "{stderr}");
        assert_eq!(fs::read_dir(&fixture.images).unwrap().count(), 0);
        assert_eq!(
            success(fixture.cli(&["index", "stats"]))["generation"],
            generation
        );
    };
    write_zip(
        &fixture.archive,
        &[("first.png", &image), ("../outside.png", &image)],
    );
    rejected("unsafe member path");
    assert!(
        !fixture
            .images
            .parent()
            .unwrap()
            .join("outside.png")
            .exists()
    );

    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut archive = ZipWriter::new(File::create(&fixture.archive).unwrap());
    archive
        .add_symlink("pointer.png", "ordinary.png", stored)
        .unwrap();
    archive.finish().unwrap();
    rejected("regular files");

    let deflated = stored.compression_method(CompressionMethod::Deflated);
    let mut archive = ZipWriter::new(File::create(&fixture.archive).unwrap());
    archive.start_file("oversized.png", deflated).unwrap();
    let zeroes = vec![0; 1024 * 1024];
    for _ in 0..33 {
        archive.write_all(&zeroes).unwrap();
    }
    archive.finish().unwrap();
    rejected("expanded limit");

    let mut archive = ZipWriter::new(File::create(&fixture.archive).unwrap());
    for ordinal in 0..4097 {
        archive
            .start_file(format!("{ordinal}.png"), stored)
            .unwrap();
    }
    archive.finish().unwrap();
    rejected("4096 member limit");

    fs::write(&fixture.archive, b"incomplete ZIP").unwrap();
    rejected("cannot read ZIP archive");
}

#[test]
fn reports_bad_images_and_preserves_verified_extractions() {
    let fixture = Fixture::new();
    let image = fs::read(&fixture.query).unwrap();
    write_zip(
        &fixture.archive,
        &[("good.png", &image), ("bad.jpg", b"unreadable")],
    );
    let first = fixture.ingest();
    assert_eq!(first.status.code(), Some(2));
    let first: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first["indexed"], 1);
    assert_eq!(first["failed"], 1);
    let retry = fixture.ingest();
    assert_eq!(retry.status.code(), Some(2));
    let retry: Value = serde_json::from_slice(&retry.stdout).unwrap();
    assert_eq!(retry["unchanged"], 1);
    let extracted = Path::new(first["extracted_directory"].as_str().unwrap());
    fs::write(extracted.join("0001-good.png"), b"modified by caller").unwrap();
    let mismatch = fixture.ingest();
    assert!(!mismatch.status.success());
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("ZIP extraction differs"));
    assert_eq!(
        fs::read(extracted.join("0001-good.png")).unwrap(),
        b"modified by caller"
    );
}
