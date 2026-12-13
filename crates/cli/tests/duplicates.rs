use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, Rgb, RgbImage};
use serde_json::Value;

fn cli(index: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_openlens"))
        .arg("--index")
        .arg(index)
        .arg("--offline")
        .args(args)
        .output()
        .unwrap()
}

fn run(index: &Path, args: &[&str]) -> Output {
    let output = cli(index, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn streams_exact_duplicate_families_with_collection_scope() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let photos = temp.path().join("photos");
    let private = temp.path().join("private");
    fs::create_dir(&photos).unwrap();
    fs::create_dir(&private).unwrap();
    let pixels = RgbImage::from_fn(48, 36, |x, y| Rgb([x as u8, y as u8, (x * y) as u8]));
    let original = photos.join("a.png");
    let copy = photos.join("b copy.png");
    let reencoded = photos.join("c.png");
    let singleton = photos.join("single.png");
    pixels.save(&original).unwrap();
    fs::copy(&original, &copy).unwrap();
    PngEncoder::new_with_quality(
        fs::File::create(&reencoded).unwrap(),
        CompressionType::Best,
        FilterType::NoFilter,
    )
    .write_image(
        pixels.as_raw(),
        pixels.width(),
        pixels.height(),
        ExtendedColorType::Rgb8,
    )
    .unwrap();
    let original_bytes = fs::read(&original).unwrap();
    assert_ne!(original_bytes, fs::read(&reencoded).unwrap());
    RgbImage::from_pixel(24, 16, Rgb([12, 22, 32]))
        .save(&singleton)
        .unwrap();
    fs::copy(&original, private.join("private duplicate.png")).unwrap();
    fs::copy(&singleton, private.join("private singleton.png")).unwrap();

    run(&index, &["init"]);
    run(&index, &["collection", "create", "private"]);
    run(
        &index,
        &["index", "add", photos.to_str().unwrap(), "--recursive"],
    );
    run(
        &index,
        &[
            "index",
            "add",
            private.to_str().unwrap(),
            "--collection",
            "private",
            "--recursive",
        ],
    );
    let stats = ["--format", "json", "index", "stats"];
    let before = run(&index, &stats).stdout;
    let generation = serde_json::from_slice::<Value>(&before).unwrap()["generation"].clone();

    let output = run(&index, &["--format", "jsonl", "duplicates"]);
    let rows: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 3);
    let first = &rows[0];
    let mut files: Vec<_> = rows
        .iter()
        .map(|row| {
            assert_eq!(row["schema_version"], "1.0");
            assert_eq!(row["collection"], "default");
            assert_eq!(row["generation"], generation);
            assert_eq!(row["asset_id"], first["asset_id"]);
            assert_eq!(row["occurrence_count"], 3);
            assert_eq!(row["earliest_observed_at"], first["observed_at"]);
            let name = Path::new(row["path"].as_str().unwrap())
                .file_name()
                .unwrap()
                .to_str()
                .unwrap();
            (name, &row["byte_hash"])
        })
        .collect();
    files.sort_unstable_by_key(|(name, _)| *name);
    assert_eq!(
        [files[0].0, files[1].0, files[2].0],
        ["a.png", "b copy.png", "c.png"]
    );
    assert_eq!(files[0].1, files[1].1);
    assert_ne!(files[0].1, files[2].1);
    let json = run(&index, &["--format", "json", "duplicates"]);
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&json.stdout).unwrap(),
        rows
    );
    let human = run(&index, &["duplicates"]);
    let display = std::str::from_utf8(&human.stdout).unwrap();
    assert_eq!(display.matches("Family ").count(), 1);
    assert!(display.contains("b copy.png"));

    let empty = run(
        &index,
        &["--format", "json", "duplicates", "--collection", "private"],
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&empty.stdout).unwrap(),
        serde_json::json!([])
    );
    let missing = cli(
        &index,
        &["--format", "json", "duplicates", "--collection", "missing"],
    );
    assert_eq!(missing.status.code(), Some(2));
    assert!(missing.stdout.is_empty());
    assert_eq!(run(&index, &stats).stdout, before);
    assert_eq!(fs::read(&original).unwrap(), original_bytes);
    assert_eq!(fs::read(&copy).unwrap(), original_bytes);
}
