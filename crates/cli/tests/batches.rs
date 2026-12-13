use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use image::{Rgb, RgbImage};
use serde_json::Value;

fn cli(base: &Path, index: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_openlens"))
        .current_dir(base)
        .arg("--index")
        .arg(index)
        .arg("--offline")
        .args(args)
        .output()
        .unwrap()
}

fn assert_exit(output: &Output, expected: i32) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn rows(output: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn streams_real_searches_and_manifest_ingest_with_collection_scope() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let index = base.join("index");
    let files = base.join("fixtures");
    fs::create_dir(&files).unwrap();
    RgbImage::from_fn(96, 96, |x, y| Rgb([(x * y) as u8, x as u8, y as u8]))
        .save(files.join("source.png"))
        .unwrap();

    assert_exit(&cli(base, &index, &["init"]), 0);
    assert_exit(&cli(base, &index, &["collection", "create", "private"]), 0);
    fs::write(
        files.join("assets.jsonl"),
        concat!(
            "{\"path\":\"source.png\"}\r\n",
            "{\"path\":\"source.png\",\"collection\":\"private\"}\n",
            "{\"path\":\"missing.png\"}\n",
            "{\"path\":\"source.png\"}"
        ),
    )
    .unwrap();
    let unsupported = cli(
        base,
        &index,
        &[
            "index",
            "add",
            "--manifest",
            "fixtures/assets.jsonl",
            "--regions",
        ],
    );
    assert_exit(&unsupported, 2);
    let ingest = cli(
        base,
        &index,
        &[
            "index",
            "add",
            "--manifest",
            "fixtures/assets.jsonl",
            "--format",
            "jsonl",
        ],
    );
    assert_exit(&ingest, 2);
    let rows = rows(&ingest);
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["result"]["indexed"], 1);
    assert_eq!(rows[1]["result"]["indexed"], 1);
    assert_ne!(rows[2]["status"], "ok");
    assert_eq!(rows[3]["result"]["unchanged"], 1);

    let expected = cli(
        base,
        &index,
        &["search", "fixtures/source.png", "--format", "json"],
    );
    assert_exit(&expected, 0);
    let expected: Value = serde_json::from_slice(&expected.stdout).unwrap();
    let id = expected["matches"][0]["asset_id"].as_str().unwrap();

    let mut queries = b"{\"image\":\"source.png\"}\ninvalid\n".to_vec();
    queries.extend(std::iter::repeat_n(b' ', 65_537));
    queries.extend_from_slice(
        concat!(
            "\n{\"image\":\"source.png\",\"collection\":\"private\",\"intent\":\"copy\"}\n",
            "{\"image\":\"missing.png\"}\n",
            "{\"image\":\"source.png\",\"collection\":\"unknown\"}\n",
            "{\"image\":\"source.png\",\"intent\":\"vector\"}\n",
            "{\"image\":\"source.png\",\"intent\":\"partial\"}\n",
            "{\"image\":\"source.png\"}"
        )
        .as_bytes(),
    );
    fs::write(files.join("queries.jsonl"), queries).unwrap();

    let search = cli(
        base,
        &index,
        &[
            "search",
            "--batch",
            "fixtures/queries.jsonl",
            "--format",
            "json",
        ],
    );
    assert_exit(&search, 2);
    let rows: Vec<Value> = serde_json::from_slice(&search.stdout).unwrap();
    assert_eq!(rows.len(), 9);
    for (line, row) in rows.iter().enumerate() {
        assert_eq!(row["line"], line + 1);
    }
    for line in [1, 2, 4, 5, 6, 7] {
        assert_eq!(rows[line]["status"], "error");
        assert!(rows[line]["error"].is_string());
    }
    assert!(rows[2]["error"].as_str().unwrap().contains("exceeds 65536"));
    assert_eq!(rows[0]["result"]["matches"][0]["asset_id"], id);
    assert_eq!(rows[3]["result"]["collection"], "private");
    assert_eq!(rows[3]["result"]["matches"][0]["asset_id"], id);
    assert_eq!(rows[8]["result"]["matches"][0]["asset_id"], id);
    assert!(String::from_utf8_lossy(&search.stderr).contains("9 rows (6 with errors)"));

    fs::write(base.join("stop"), b"").unwrap();
    let cancelled = cli(
        base,
        &index,
        &[
            "search",
            "--batch",
            "fixtures/queries.jsonl",
            "--format",
            "jsonl",
            "--cancel-file",
            "stop",
        ],
    );
    assert_exit(&cancelled, 130);
    assert!(cancelled.stdout.is_empty());
    assert!(String::from_utf8_lossy(&cancelled.stderr).contains("cancelled after 0 rows"));
}
