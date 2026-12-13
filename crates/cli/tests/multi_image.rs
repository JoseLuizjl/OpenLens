use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use image::{DynamicImage, Rgb, RgbImage};
use serde_json::Value;

fn cli(index: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_openlens"))
        .arg("--index")
        .arg(index)
        .args(["--offline", "--format", "jsonl"])
        .args(args)
        .output()
        .unwrap()
}

fn json(index: &Path, args: &[&str]) -> Value {
    let output = cli(index, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn texture(mut seed: u32) -> RgbImage {
    RgbImage::from_fn(128, 128, |_, _| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        Rgb([seed as u8, (seed >> 8) as u8, (seed >> 16) as u8])
    })
}

#[test]
fn combines_scoped_exact_and_copy_evidence_across_query_images() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let corpus = temp.path().join("corpus");
    fs::create_dir(&corpus).unwrap();
    let first = corpus.join("first.png");
    let second = corpus.join("second.png");
    let reencoded = temp.path().join("rgba.png");
    let altered = temp.path().join("altered.png");
    let mut pixels = texture(103);
    pixels.save(&first).unwrap();
    texture(219).save(&second).unwrap();
    DynamicImage::ImageRgb8(pixels.clone())
        .to_rgba8()
        .save(&reencoded)
        .unwrap();
    pixels.put_pixel(16, 16, Rgb([255, 10, 0]));
    pixels.save(&altered).unwrap();
    let first = first.to_str().unwrap();
    let second = second.to_str().unwrap();
    let reencoded = reencoded.to_str().unwrap();
    let altered = altered.to_str().unwrap();

    json(&index, &["init"]);
    json(&index, &["collection", "create", "private"]);
    json(
        &index,
        &["index", "add", corpus.to_str().unwrap(), "--recursive"],
    );
    json(&index, &["index", "add", second, "--collection", "private"]);
    let generation = json(&index, &["index", "stats"])["generation"].clone();

    let union = json(&index, &["search", first, "--with", second]);
    assert_eq!(union["combination"], "union");
    assert_eq!(union["status"], "match");
    assert_eq!(union["generation"], generation);
    assert_eq!(union["query_count"], 2);
    let groups = union["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    let mut queries: Vec<_> = groups
        .iter()
        .map(|group| {
            assert_eq!(group["exact_queries"], 1);
            assert_eq!(group["verification"], "exact");
            assert_eq!(group["evidence"].as_array().unwrap().len(), 1);
            group["evidence"][0]["query"].as_u64().unwrap()
        })
        .collect();
    queries.sort_unstable();
    assert_eq!(queries, [1, 2]);

    let distinct = json(
        &index,
        &[
            "search",
            first,
            "--with",
            second,
            "--combine",
            "intersection",
        ],
    );
    assert_eq!(distinct["status"], "no_match");
    assert_eq!(distinct["groups"], serde_json::json!([]));

    let same = json(
        &index,
        &[
            "search",
            first,
            "--with",
            reencoded,
            "--combine",
            "intersection",
        ],
    );
    assert_eq!(same["status"], "match");
    assert_eq!(same["combination"], "intersection");
    assert_eq!(same["groups"].as_array().unwrap().len(), 1);
    let group = &same["groups"][0];
    assert_eq!(group["exact_queries"], 2);
    assert_eq!(group["verification"], "exact");
    assert_eq!(group["evidence"][0]["result"]["match_type"], "exact_bytes");
    assert_eq!(group["evidence"][1]["result"]["match_type"], "exact_pixels");

    let copy = json(
        &index,
        &[
            "search",
            first,
            "--with",
            altered,
            "--combine",
            "intersection",
            "--intent",
            "copy",
        ],
    );
    assert_eq!(copy["status"], "partial");
    let candidate = copy["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["asset_id"] == same["groups"][0]["asset_id"])
        .unwrap();
    assert_eq!(candidate["exact_queries"], 1);
    assert_eq!(candidate["verification"], "unverified");
    assert_eq!(candidate["evidence"][1]["kind"], "copy_candidate");
    assert_eq!(
        candidate["evidence"][1]["result"]["verification"],
        "unverified"
    );

    let private = json(
        &index,
        &["search", first, "--with", second, "--collection", "private"],
    );
    assert_eq!(private["groups"].as_array().unwrap().len(), 1);
    assert_eq!(private["groups"][0]["evidence"][0]["query"], 2);
    assert_eq!(private["generation"], generation);
    assert_eq!(
        cli(&index, &["search", first, "--combine", "intersection"])
            .status
            .code(),
        Some(2)
    );
    let mut too_many = vec!["search", first];
    for _ in 0..8 {
        too_many.extend(["--with", second]);
    }
    assert_eq!(cli(&index, &too_many).status.code(), Some(2));
}
