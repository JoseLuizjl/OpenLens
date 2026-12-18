use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use image::{Rgb, RgbImage};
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

fn cli(index: &Path, args: &[&str]) -> Value {
    let output = invoke(index, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

struct WatchProcess(Child);

impl Drop for WatchProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn updates_watched_images_and_prunes_only_the_selected_collection() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let root = temp.path().join("photos");
    let nested = root.join("nested");
    fs::create_dir_all(&nested).unwrap();
    let source = nested.join("source.png");
    let added = nested.join("added.png");
    let original = temp.path().join("original.png");
    let edited = temp.path().join("edited.png");
    let cancel = temp.path().join("cancel");
    RgbImage::from_pixel(32, 32, Rgb([20, 40, 60]))
        .save(&original)
        .unwrap();
    RgbImage::from_pixel(32, 32, Rgb([60, 20, 40]))
        .save(&edited)
        .unwrap();
    fs::copy(&original, &source).unwrap();

    cli(&index, &["init"]);
    cli(&index, &["collection", "create", "watch"]);
    cli(&index, &["index", "add", source.to_str().unwrap()]);

    let mut process = WatchProcess(
        Command::new(env!("CARGO_BIN_EXE_openlens"))
            .arg("--index")
            .arg(&index)
            .args(["--offline", "--format", "jsonl", "index", "watch"])
            .arg(&root)
            .args([
                "--collection",
                "watch",
                "--interval-seconds",
                "1",
                "--prune-missing",
                "--cancel-file",
            ])
            .arg(&cancel)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stdout = process.0.stdout.take().unwrap();
    let (send, reports) = mpsc::channel();
    let output = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if send.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let wait_for = |predicate: &dyn Fn(&Value) -> bool| {
        for _ in 0..10 {
            let line = reports.recv_timeout(Duration::from_secs(15)).unwrap();
            let report: Value = serde_json::from_str(&line).unwrap();
            if predicate(&report) {
                return;
            }
        }
        panic!("watcher did not emit the expected change");
    };
    let status = |image: &Path, collection| {
        cli(
            &index,
            &[
                "search",
                image.to_str().unwrap(),
                "--intent",
                "exact",
                "--collection",
                collection,
            ],
        )["status"]
            .clone()
    };

    wait_for(&|report| report["ingest"]["indexed"] == 1);
    assert_eq!(status(&original, "watch"), "match");
    fs::copy(&edited, &source).unwrap();
    wait_for(&|report| report["ingest"]["indexed"] == 1);
    assert_eq!(status(&edited, "watch"), "match");
    assert_eq!(status(&original, "watch"), "no_match");
    fs::copy(&original, &added).unwrap();
    wait_for(&|report| report["ingest"]["indexed"] == 1);
    assert_eq!(status(&original, "watch"), "match");
    fs::remove_file(&source).unwrap();
    wait_for(&|report| report["removed"]["images"] == 1);
    assert_eq!(status(&edited, "watch"), "no_match");
    assert_eq!(status(&original, "default"), "match");
    assert!(added.is_file());

    fs::write(cancel, "").unwrap();
    for _ in 0..100 {
        if let Some(status) = process.0.try_wait().unwrap() {
            assert_eq!(status.code(), Some(130));
            output.join().unwrap();
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("watcher did not stop after the cancellation marker appeared");
}

#[test]
fn previews_and_removes_missing_paths_within_one_collection_and_root() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let root = temp.path().join("photos");
    let neighbor = temp.path().join("photos-old");
    let missing_dir = root.join("nested");
    fs::create_dir_all(&missing_dir).unwrap();
    fs::create_dir(&neighbor).unwrap();
    let original = root.join("source.png");
    let deleted = missing_dir.join("deleted.png");
    let outside = neighbor.join("sibling.png");
    let file = RgbImage::from_fn(40, 32, |x, y| Rgb([x as u8, y as u8, (x * y) as u8]));
    file.save(&original).unwrap();
    fs::copy(&original, &deleted).unwrap();
    fs::copy(&original, &outside).unwrap();
    let bytes = fs::read(&original).unwrap();
    let root_path = root.to_str().unwrap();
    let original_path = original.to_str().unwrap();

    cli(&index, &["init"]);
    cli(&index, &["collection", "create", "private"]);
    cli(&index, &["index", "add", root_path, "--recursive"]);
    cli(&index, &["index", "add", outside.to_str().unwrap()]);
    cli(
        &index,
        &["index", "add", original_path, "--collection", "private"],
    );
    let before = cli(&index, &["index", "stats"]);
    assert_eq!(before["assets"], 1);
    assert_eq!(before["occurrences"], 4);

    let denied = invoke(&index, &["index", "remove", original_path]);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("--yes"));
    fs::remove_file(&deleted).unwrap();
    fs::remove_dir(&missing_dir).unwrap();
    fs::remove_file(&outside).unwrap();

    let preview = cli(&index, &["index", "reconcile", root_path]);
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["removed"]["images"], 0);
    let missing = preview["missing"].as_array().unwrap();
    assert_eq!(missing.len(), 1);
    assert!(Path::new(missing[0].as_str().unwrap()).ends_with("nested/deleted.png"));
    assert_eq!(cli(&index, &["index", "stats"]), before);
    let absent_root = invoke(
        &index,
        &["index", "reconcile", missing_dir.to_str().unwrap(), "--yes"],
    );
    assert!(!absent_root.status.success());
    assert_eq!(cli(&index, &["index", "stats"]), before);

    let applied = cli(&index, &["index", "reconcile", root_path, "--yes"]);
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["removed"]["images"], 1);
    assert_eq!(applied["missing"], preview["missing"]);
    let after = cli(&index, &["index", "stats"]);
    assert_eq!(
        after["generation"],
        before["generation"].as_i64().unwrap() + 1
    );
    assert_eq!(after["occurrences"], 3);
    let empty = cli(&index, &["index", "reconcile", root_path, "--yes"]);
    assert!(empty["missing"].as_array().unwrap().is_empty());
    assert_eq!(cli(&index, &["index", "stats"]), after);

    let removed = cli(&index, &["index", "remove", original_path, "--yes"]);
    assert_eq!(removed["images"], 1);
    assert_eq!(removed["videos"], 0);
    assert_eq!(fs::read(&original).unwrap(), bytes);
    let sibling = cli(
        &index,
        &["index", "reconcile", neighbor.to_str().unwrap(), "--yes"],
    );
    assert_eq!(sibling["removed"]["images"], 1);
    let search = cli(&index, &["search", original_path]);
    assert_eq!(search["status"], "no_match");
    let private = cli(
        &index,
        &["search", original_path, "--collection", "private"],
    );
    assert_eq!(private["status"], "match");
    assert_eq!(cli(&index, &["index", "stats"])["assets"], 1);
    cli(
        &index,
        &[
            "index",
            "remove",
            original_path,
            "--collection",
            "private",
            "--yes",
        ],
    );
    assert_eq!(cli(&index, &["index", "stats"])["assets"], 0);
    assert_eq!(cli(&index, &["index", "stats"])["encodings"], 0);
    assert_eq!(fs::read(&original).unwrap(), bytes);
    cli(&index, &["index", "verify"]);
}

#[cfg(unix)]
#[test]
fn reconciliation_does_not_follow_replacement_directory_links() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let root = temp.path().join("photos");
    let indexed_dir = root.join("nested");
    let moved_dir = temp.path().join("moved");
    fs::create_dir_all(&indexed_dir).unwrap();
    let photo = indexed_dir.join("source.png");
    RgbImage::from_pixel(32, 32, Rgb([80, 32, 11]))
        .save(&photo)
        .unwrap();
    let bytes = fs::read(&photo).unwrap();
    cli(&index, &["init"]);
    cli(
        &index,
        &["index", "add", root.to_str().unwrap(), "--recursive"],
    );

    fs::rename(&indexed_dir, &moved_dir).unwrap();
    std::os::unix::fs::symlink(&moved_dir, &indexed_dir).unwrap();
    assert!(photo.is_file());
    let result = cli(
        &index,
        &["index", "reconcile", root.to_str().unwrap(), "--yes"],
    );
    assert_eq!(result["removed"]["images"], 1);
    assert_eq!(fs::read(moved_dir.join("source.png")).unwrap(), bytes);
    assert_eq!(cli(&index, &["index", "stats"])["occurrences"], 0);
}

#[test]
fn directory_ingest_respects_root_ignore_rules() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let root = temp.path().join("photos");
    let nested = root.join("nested");
    let cache = root.join("cache");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir_all(&cache).unwrap();
    let ignored = nested.join("generated-contact.png");
    let pruned = cache.join("hidden.png");
    let keep = nested.join("keep.png");
    let new = root.join("new.png");
    let rules = root.join(".openlensignore");
    for (number, path) in [&ignored, &pruned, &keep].into_iter().enumerate() {
        RgbImage::from_pixel(32, 32, Rgb([number as u8, 100, 180]))
            .save(path)
            .unwrap();
    }
    fs::write(
        &rules,
        "# Generated output\r\n\r\ncache/\r\n**/generated-*.png\r\n",
    )
    .unwrap();
    cli(&index, &["init"]);

    let scan = ["index", "add", root.to_str().unwrap(), "--recursive"];
    let report = cli(&index, &scan);
    assert_eq!(report["indexed"], 1);
    assert_eq!(
        cli(&index, &["search", keep.to_str().unwrap()])["status"],
        "match"
    );
    for path in [&ignored, &pruned] {
        assert_eq!(
            cli(&index, &["search", path.to_str().unwrap()])["status"],
            "no_match"
        );
        assert!(path.is_file());
    }
    let manual = cli(&index, &["index", "add", ignored.to_str().unwrap()]);
    assert_eq!(manual["indexed"], 1);

    RgbImage::from_pixel(32, 32, Rgb([92, 95, 132]))
        .save(&new)
        .unwrap();
    fs::write(&rules, "# Invalid pattern\n[\n").unwrap();
    let before = cli(&index, &["index", "stats"]);
    let rejected = invoke(&index, &scan);
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains(".openlensignore:2"));
    assert_eq!(cli(&index, &["index", "stats"]), before);
    assert_eq!(
        cli(&index, &["search", new.to_str().unwrap()])["status"],
        "no_match"
    );
}
