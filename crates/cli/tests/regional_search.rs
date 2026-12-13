#![cfg(feature = "regions")]

use std::fs;
use std::path::Path;
use std::process::Command;

use image::{GrayImage, Luma, imageops};
use serde_json::Value;

fn texture(mut state: u32) -> GrayImage {
    GrayImage::from_fn(320, 264, |_, _| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        Luma([state as u8])
    })
}

#[test]
fn indexed_crops_survive_restart_and_respect_scope_and_replacement() {
    let sandbox = tempfile::tempdir().unwrap();
    let index = sandbox.path().join("index");
    let corpus = sandbox.path().join("corpus");
    let source = corpus.join("source.png");
    let query = sandbox.path().join("crop.png");
    let absent = sandbox.path().join("absent.png");
    let sparse = sandbox.path().join("sparse.png");
    fs::create_dir(&corpus).unwrap();
    let original = texture(147);
    original.save(&source).unwrap();
    texture(202).save(corpus.join("unrelated.png")).unwrap();
    texture(771).save(&absent).unwrap();
    GrayImage::from_pixel(96, 96, Luma([81]))
        .save(&sparse)
        .unwrap();
    imageops::crop_imm(&original, 48, 37, 180, 160)
        .to_image()
        .save(&query)
        .unwrap();

    let invoke_at = |directory: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_openlens"))
            .arg("--index")
            .arg(directory)
            .args(["--offline", "--format", "json"])
            .args(args)
            .output()
            .unwrap()
    };
    let invoke = |args: &[&str]| invoke_at(&index, args);
    let success_at = |directory: &Path, args: &[&str]| -> Value {
        let output = invoke_at(directory, args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let success = |args: &[&str]| success_at(&index, args);
    success(&["init"]);
    success(&["collection", "create", "private"]);
    let query = query.to_str().unwrap();
    let default_query = ["search", query, "--intent", "partial"];
    assert_eq!(success(&default_query)["status"], "regional_index_missing");
    let add = ["index", "add", corpus.to_str().unwrap(), "--regions"];
    assert_eq!(success(&add)["indexed"], 2);
    let initial_generation = success(&["index", "stats"])["generation"].clone();
    assert_eq!(success(&add)["unchanged"], 2);
    assert_eq!(
        success(&["index", "stats"])["generation"],
        initial_generation
    );
    assert_eq!(
        success(&[
            "index",
            "add",
            query,
            "--regions",
            "--collection",
            "private"
        ])["indexed"],
        1
    );

    let result = success(&default_query);
    assert_eq!(result["status"], "matches");
    let backup = sandbox.path().join("backup");
    let restored = sandbox.path().join("restored");
    let exported = success(&["index", "export", backup.to_str().unwrap()]);
    assert_eq!(exported["generation"], result["generation"]);
    assert!(backup.join("regions-v1").is_dir());
    let restored_backup = success_at(&restored, &["index", "import", backup.to_str().unwrap()]);
    assert_eq!(restored_backup, exported);
    success_at(&restored, &["index", "verify"]);
    assert_eq!(
        success_at(&restored, &default_query)["matches"],
        result["matches"]
    );
    let matches = result["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    let found = &matches[0];
    assert!(
        found["example_path"]
            .as_str()
            .unwrap()
            .ends_with("source.png")
    );
    assert_eq!(found["verification"], "geometric");
    assert!(found["confidence"].is_null());
    assert_eq!(found["alignment"]["region_in"], "candidate");
    assert!(found["alignment"]["inliers"].as_u64().unwrap() >= 8);
    let origin = &found["alignment"]["polygon"][0];
    assert!((origin[0].as_f64().unwrap() - 48.0).abs() < 2.0);
    assert!((origin[1].as_f64().unwrap() - 37.0).abs() < 2.0);
    assert_eq!(success(&["search", query])["status"], "no_match");
    let private = success(&[
        "search",
        source.to_str().unwrap(),
        "--intent",
        "partial",
        "--collection",
        "private",
    ]);
    assert_eq!(private["matches"][0]["alignment"]["region_in"], "query");
    assert!(
        private["matches"][0]["example_path"]
            .as_str()
            .unwrap()
            .ends_with("crop.png")
    );
    assert_eq!(
        success(&["search", absent.to_str().unwrap(), "--intent", "partial"])["status"],
        "no_verified_match"
    );
    assert_eq!(
        success(&["search", sparse.to_str().unwrap(), "--intent", "partial"])["status"],
        "insufficient_detail"
    );

    texture(334).save(&source).unwrap();
    assert_eq!(
        success(&["index", "add", source.to_str().unwrap()])["indexed"],
        1
    );
    assert_eq!(success(&default_query)["status"], "no_verified_match");
    assert_eq!(success(&["index", "verify"])["integrity"], "ok");
    for entry in fs::read_dir(index.join("regions-v1")).unwrap() {
        let path = entry.unwrap().path();
        let mut bytes = fs::read(&path).unwrap();
        bytes[0] ^= 1;
        fs::write(path, bytes).unwrap();
    }
    let damaged = invoke(&["index", "verify"]);
    assert_eq!(damaged.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&damaged.stderr).contains("checksum"));
}
