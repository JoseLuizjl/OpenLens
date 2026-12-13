use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use image::{Rgb, RgbImage};
use serde_json::Value;

fn cli(index: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_openlens"))
        .arg("--index")
        .arg(index)
        .args(["--offline", "--format", "json"])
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

#[test]
fn restores_the_exported_generation_and_rejects_corruption() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let backup = temp.path().join("backup");
    let restored = temp.path().join("restored");
    let rejected = temp.path().join("rejected");
    let image = temp.path().join("indexed.png");
    let query = temp.path().join("query.png");
    RgbImage::from_fn(80, 60, |x, y| Rgb([x as u8, y as u8, (x * y) as u8]))
        .save(&image)
        .unwrap();
    fs::copy(&image, &query).unwrap();

    json(&source, &["init"]);
    json(&source, &["collection", "create", "photos"]);
    json(
        &source,
        &[
            "index",
            "add",
            image.to_str().unwrap(),
            "--collection",
            "photos",
        ],
    );
    let search = ["search", query.to_str().unwrap(), "--collection", "photos"];
    let expected = json(&source, &search);
    let stats = json(&source, &["index", "stats"]);
    let exported = json(&source, &["index", "export", backup.to_str().unwrap()]);
    assert_eq!(exported["generation"], stats["generation"]);
    assert_eq!(exported["files"], 1);
    assert!(backup.join("backup.json").is_file());

    json(
        &source,
        &[
            "index",
            "add",
            query.to_str().unwrap(),
            "--collection",
            "photos",
        ],
    );
    let updated_stats = json(&source, &["index", "stats"]);
    assert!(updated_stats["generation"].as_i64().unwrap() > stats["generation"].as_i64().unwrap());
    assert_ne!(json(&source, &search)["matches"], expected["matches"]);

    let import = ["index", "import", backup.to_str().unwrap()];
    let restored_backup = json(&restored, &import);
    assert_eq!(restored_backup, exported);
    json(&restored, &["index", "verify"]);
    assert_eq!(json(&restored, &["index", "stats"]), stats);
    assert_eq!(json(&restored, &search)["matches"], expected["matches"]);

    let existing = cli(&source, &import);
    assert_eq!(existing.status.code(), Some(2));
    assert_eq!(json(&source, &["index", "stats"]), updated_stats);

    let database = backup.join("openlens.sqlite3");
    let mut bytes = fs::read(&database).unwrap();
    bytes.push(0);
    fs::write(&database, &bytes).unwrap();
    let wrong_size = cli(&rejected, &import);
    assert_eq!(wrong_size.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&wrong_size.stderr).contains("wrong size or digest"));
    assert!(!rejected.exists());

    bytes.pop();
    bytes[32] ^= 1;
    fs::write(&database, bytes).unwrap();
    let damaged = cli(&rejected, &import);
    assert_eq!(damaged.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&damaged.stderr).contains("wrong size or digest"));
    assert!(!rejected.exists());

    let manifest_path = backup.join("backup.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest["files"][0]["path"] = "../escape.sqlite3".into();
    fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let invalid = cli(&rejected, &import);
    assert_eq!(invalid.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid file entry"));
    assert!(!rejected.exists());
    assert!(!temp.path().join("escape.sqlite3").exists());
}
