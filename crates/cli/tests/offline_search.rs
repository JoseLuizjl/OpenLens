use std::path::Path;
use std::process::{Command, Output};

use image::{DynamicImage, GrayImage, Luma, Rgb, RgbImage};
use serde_json::Value;

fn invoke(index: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_openlens"))
        .arg("--index")
        .arg(index)
        .args(["--offline", "--format", "json"])
        .args(args)
        .output()
        .unwrap()
}

fn success(index: &Path, args: &[&str]) -> Value {
    let output = invoke(index, args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    serde_json::from_slice(&output.stdout).unwrap()
}

fn fixture(path: &Path, delta: u8) {
    GrayImage::from_fn(8, 8, |x, y| Luma([(x * 16 + y) as u8 + delta]))
        .save(path)
        .unwrap();
}

#[test]
fn offline_index_round_trip_across_processes() {
    let sandbox = tempfile::tempdir().unwrap();
    let index = sandbox.path().join("index");
    let originals = sandbox.path().join("originals");
    std::fs::create_dir_all(originals.join("nested")).unwrap();
    let original = originals.join("original.png");
    let duplicate = originals.join("nested/duplicate.png");
    let equivalent = sandbox.path().join("equivalent.png");
    let absent = sandbox.path().join("absent.png");
    fixture(&original, 0);
    std::fs::copy(&original, &duplicate).unwrap();
    RgbImage::from_fn(8, 8, |x, y| Rgb([(x * 16 + y) as u8; 3]))
        .save(&equivalent)
        .unwrap();
    fixture(&absent, 2);
    assert_ne!(
        std::fs::read(&original).unwrap(),
        std::fs::read(&equivalent).unwrap()
    );

    success(&index, &["init"]);
    success(&index, &["collection", "create", "private"]);
    let args = ["index", "add", originals.to_str().unwrap(), "--recursive"];
    assert_eq!(success(&index, &args)["indexed"], 2);
    let generation = success(&index, &["index", "stats"])["generation"].clone();
    assert_eq!(success(&index, &args)["unchanged"], 2);
    assert_eq!(
        success(&index, &["index", "stats"])["generation"],
        generation
    );

    assert_eq!(
        success(&index, &["index", "optimize"])["optimization"],
        "complete"
    );
    assert_eq!(
        success(&index, &["index", "stats"])["generation"],
        generation
    );
    assert_eq!(success(&index, &["index", "verify"])["integrity"], "ok");

    let exact = success(
        &index,
        &["search", original.to_str().unwrap(), "--limit", "1"],
    );
    let asset = &exact["matches"][0];
    assert_eq!(exact["status"], "match");
    assert_eq!(asset["match_type"], "exact_bytes");
    assert_eq!(asset["occurrence_count"], 2);
    assert_eq!(asset["occurrences"].as_array().unwrap().len(), 1);
    assert!(asset["confidence"].is_null());

    let reencoded = success(&index, &["search", equivalent.to_str().unwrap()]);
    assert_eq!(reencoded["matches"][0]["match_type"], "exact_pixels");
    assert_eq!(reencoded["matches"][0]["asset_id"], asset["asset_id"]);
    let private = success(
        &index,
        &[
            "search",
            original.to_str().unwrap(),
            "--collection",
            "private",
        ],
    );
    assert_eq!(private["status"], "no_match");
    let absent_result = success(&index, &["search", absent.to_str().unwrap()]);
    assert_eq!(absent_result["status"], "no_match");
    assert_eq!(absent_result["matches"].as_array().unwrap().len(), 0);

    assert_eq!(success(&index, &["index", "verify"])["integrity"], "ok");
    assert_eq!(success(&index, &["index", "stats"])["assets"], 1);
}

#[test]
fn failed_input_does_not_mutate_index_and_replacement_updates_occurrence() {
    let sandbox = tempfile::tempdir().unwrap();
    let index = sandbox.path().join("index");
    let image = sandbox.path().join("image.png");
    let previous = sandbox.path().join("previous.png");
    fixture(&image, 0);
    std::fs::copy(&image, &previous).unwrap();
    let path = image.to_str().unwrap();
    success(&index, &["init"]);
    success(&index, &["index", "add", path]);
    std::fs::write(&image, b"broken input").unwrap();

    let failed = invoke(&index, &["index", "add", path]);
    assert_eq!(failed.status.code(), Some(2));
    assert!(!failed.stderr.is_empty());
    let report: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(report["failed"], 1);
    assert_eq!(
        success(&index, &["search", previous.to_str().unwrap()])["status"],
        "match"
    );

    fixture(&image, 2);
    success(&index, &["index", "add", path]);
    assert_eq!(
        success(&index, &["search", previous.to_str().unwrap()])["status"],
        "no_match"
    );
    let stats = success(&index, &["index", "stats"]);
    assert_eq!(stats["assets"], 1);
    assert_eq!(stats["encodings"], 1);
    assert_eq!(stats["occurrences"], 1);
}

#[test]
fn resolves_index_by_flag_environment_then_config() {
    let sandbox = tempfile::tempdir().unwrap();
    let config_dir = sandbox.path().join("config");
    std::fs::create_dir(&config_dir).unwrap();
    let config = config_dir.join("config.json");
    std::fs::write(&config, r#"{"index":"from_file"}"#).unwrap();
    let flag = sandbox.path().join("from_flag");
    let environment = sandbox.path().join("from_environment");
    let cases = [
        (
            Some(flag.as_path()),
            Some(environment.as_path()),
            flag.clone(),
        ),
        (None, Some(environment.as_path()), environment.clone()),
        (None, None, config_dir.join("from_file")),
    ];
    for (flag, environment, expected) in cases {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_openlens"));
        cmd.env_remove("OPENLENS_INDEX")
            .arg("--config")
            .arg(&config);
        if let Some(flag) = flag {
            cmd.arg("--index").arg(flag);
        }
        if let Some(environment) = environment {
            cmd.env("OPENLENS_INDEX", environment);
        }
        let output = cmd.args(["--format", "jsonl", "init"]).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["index"], expected.to_str().unwrap());
        assert!(expected.join("openlens.sqlite3").is_file());
    }
}

#[test]
fn copy_search_reports_transforms_as_unverified_candidates() {
    let sandbox = tempfile::tempdir().unwrap();
    let index = sandbox.path().join("index");
    let original = sandbox.path().join("original.png");
    let resized = sandbox.path().join("resized.jpg");
    let rotated = sandbox.path().join("rotated.png");
    let flat = sandbox.path().join("flat.png");
    let image = DynamicImage::ImageRgb8(RgbImage::from_fn(96, 96, |x, y| {
        let a = ((x * 5 + y * 13 + (x ^ y) * 3 + (x * y) % 37) % 256) as u8;
        let b = if (12..44).contains(&x) && (17..69).contains(&y) {
            230
        } else {
            20
        };
        Rgb([a, b, a.saturating_add(40)])
    }));
    image.save(&original).unwrap();
    image
        .resize_exact(144, 144, image::imageops::FilterType::Lanczos3)
        .save(&resized)
        .unwrap();
    image.rotate90().fliph().save(&rotated).unwrap();
    GrayImage::from_pixel(96, 96, Luma([10]))
        .save(&flat)
        .unwrap();

    success(&index, &["init"]);
    success(&index, &["collection", "create", "empty"]);
    success(&index, &["index", "add", original.to_str().unwrap()]);
    let original_match = success(&index, &["search", original.to_str().unwrap()]);
    let original_id = &original_match["matches"][0]["asset_id"];
    for transformed in [&resized, &rotated] {
        let search = ["search", transformed.to_str().unwrap(), "--intent", "copy"];
        let result = success(&index, &search);
        assert_eq!(result["status"], "partial", "{result}");
        assert!(result["matches"].as_array().unwrap().is_empty());
        let candidate = &result["related"][0];
        assert_eq!(candidate["asset_id"], *original_id);
        assert_eq!(candidate["match_type"], "copy_candidate");
        assert_eq!(candidate["verification"], "unverified");
        assert!(candidate["confidence"].is_null());
        let scores = &candidate["scores"];
        let pdq = scores["pdq_hamming"].as_u64().unwrap();
        let phash = scores["phash_hamming"].as_u64().unwrap();
        let dhash = scores["dhash_hamming"].as_u64().unwrap();
        assert!(
            pdq <= 31 || (phash <= 8 && dhash <= 12),
            "{transformed:?}: {scores}"
        );
        if transformed == &rotated {
            assert_eq!(pdq, 0, "rotated and mirrored fixture: {scores}");
        }
    }
    let hidden = success(
        &index,
        &[
            "search",
            rotated.to_str().unwrap(),
            "--intent",
            "copy",
            "--collection",
            "empty",
        ],
    );
    assert_eq!(hidden["status"], "no_match");
    assert!(hidden["related"].as_array().unwrap().is_empty());

    let low_quality = success(
        &index,
        &["search", flat.to_str().unwrap(), "--intent", "copy"],
    );
    assert_eq!(low_quality["status"], "partial");
    assert!(low_quality["related"].as_array().unwrap().is_empty());
    assert!(
        !low_quality["degraded_capabilities"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}
