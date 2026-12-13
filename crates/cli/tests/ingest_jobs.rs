use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use image::{Rgb, RgbImage};
use openlens_core::Index;
use serde_json::Value;

fn command(index: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_openlens"));
    command.arg("--index").arg(index).arg("--offline");
    command
}

fn cli(index: &Path, args: &[&str]) -> Output {
    command(index)
        .args(["--format", "json"])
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

fn images(root: &Path) {
    for (name, color) in [("first.png", [10, 120, 50]), ("second.png", [180, 40, 20])] {
        RgbImage::from_pixel(48, 36, Rgb(color))
            .save(root.join(name))
            .unwrap();
    }
}

#[test]
fn resumes_a_cancelled_job_from_the_saved_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let manifest = temp.path().join("images.jsonl");
    let cancel = temp.path().join("cancel");
    images(temp.path());
    fs::write(
        &manifest,
        b"{\"path\":\"first.png\"}\n{\"path\":\"second.png\"}\n",
    )
    .unwrap();
    fs::write(&cancel, b"").unwrap();
    json(&index, &["init"]);
    let submitted = cli(
        &index,
        &[
            "index",
            "add",
            "--manifest",
            manifest.to_str().unwrap(),
            "--job",
            "--cancel-file",
            cancel.to_str().unwrap(),
        ],
    );
    assert_eq!(submitted.status.code(), Some(130));
    assert_eq!(
        serde_json::from_slice::<Value>(&submitted.stdout).unwrap(),
        serde_json::json!([])
    );

    let listed = json(&index, &["jobs", "list"]);
    let job = &listed[0];
    assert_eq!(job["state"], "cancelled");
    assert_eq!(job["rows_done"], 0);
    let id = job["id"].as_i64().unwrap().to_string();
    fs::write(&manifest, b"overwritten after submission").unwrap();
    let results = json(&index, &["jobs", "resume", &id]);
    assert_eq!(results.as_array().unwrap().len(), 2);
    assert_eq!(results[0]["line"], 1);
    assert_eq!(results[1]["line"], 2);
    assert_eq!(results[0]["result"]["indexed"], 1);
    assert_eq!(results[1]["result"]["indexed"], 1);

    let progress = json(&index, &["jobs", "list"]);
    assert_eq!(progress[0]["state"], "finished");
    assert_eq!(progress[0]["rows_done"], 2);
    assert_eq!(progress[0]["failed_rows"], 0);
    assert_eq!(json(&index, &["jobs", "results", &id]), results);
    assert_eq!(json(&index, &["index", "stats"])["occurrences"], 2);

    let paged = command(&index)
        .args(["--format", "jsonl", "jobs", "results", &id, "--after", "1"])
        .output()
        .unwrap();
    assert!(paged.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&paged.stdout).unwrap(),
        results[1]
    );
}

#[test]
fn resumes_after_a_committed_ingest_loses_its_checkpoint() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("index");
    let manifest = temp.path().join("images.jsonl");
    let first = "{\"path\":\"first.png\"}\n";
    images(temp.path());
    fs::write(&manifest, format!("{first}{{\"path\":\"second.png\"}}\n")).unwrap();

    Index::initialize(&directory).unwrap();
    let mut index = Index::open(&directory).unwrap();
    let summary = index
        .create_ingest_job(&manifest, "default", false)
        .unwrap();
    let id = summary.id.to_string();
    let (mut worker, input) = index.begin_ingest_job(summary.id, false).unwrap();
    let locked = cli(&directory, &["jobs", "resume", &id]);
    assert_eq!(locked.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&locked.stderr).contains("already running"));

    let report = worker
        .ingest(&input.base.join("first.png"), "default", false)
        .unwrap();
    let record = serde_json::json!({"line": 1, "status": "ok", "result": report});
    worker
        .checkpoint(
            1,
            u32::try_from(first.len()).unwrap(),
            &record.to_string(),
            false,
        )
        .unwrap();
    let report = worker
        .ingest(&input.base.join("second.png"), "default", false)
        .unwrap();
    assert_eq!(report.indexed, 1);
    let cancelled = json(&directory, &["jobs", "cancel", &id]);
    assert_eq!(cancelled["state"], "running");
    assert_eq!(cancelled["cancel_requested"], true);
    assert!(worker.cancellation_requested().unwrap());
    drop(worker);

    let progress = json(&directory, &["jobs", "list"]);
    assert_eq!(progress[0]["state"], "interrupted");
    assert_eq!(progress[0]["rows_done"], 1);
    let before = json(&directory, &["index", "stats"]);

    let resumed = json(&directory, &["jobs", "resume", &id]);
    assert_eq!(resumed.as_array().unwrap().len(), 1);
    assert_eq!(resumed[0]["line"], 2);
    assert_eq!(resumed[0]["result"]["unchanged"], 1);
    assert_eq!(json(&directory, &["index", "stats"]), before);
    assert_eq!(
        json(&directory, &["jobs", "results", &id]),
        serde_json::json!([record, resumed[0].clone()])
    );
    let completed = json(&directory, &["jobs", "list"]);
    assert_eq!(completed[0]["state"], "finished");
    assert_eq!(completed[0]["cancel_requested"], false);
    json(&directory, &["index", "verify"]);
}
