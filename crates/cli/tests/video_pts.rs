#[cfg(feature = "daemon")]
#[path = "support/loopback.rs"]
mod loopback;

use std::path::Path;
use std::process::Command;

use serde_json::Value;

fn run(command: &mut Command) -> Vec<u8> {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn cli(index: &Path, args: &[&str]) -> Value {
    let output = run(Command::new(env!("CARGO_BIN_EXE_openlens"))
        .arg("--index")
        .arg(index)
        .args(["--offline", "--format", "json"])
        .args(args));
    serde_json::from_slice(&output).unwrap()
}

#[test]
#[ignore = "requires FFmpeg and FFprobe through OPENLENS_TEST_FFMPEG_DIR"]
fn finds_a_variable_frame_rate_screenshot_at_its_real_pts() {
    let directory = std::env::var_os("OPENLENS_TEST_FFMPEG_DIR")
        .expect("set OPENLENS_TEST_FFMPEG_DIR to the directory containing FFmpeg and FFprobe");
    let directory = Path::new(&directory);
    let suffix = std::env::consts::EXE_SUFFIX;
    let ffmpeg = directory.join(format!("ffmpeg{suffix}"));
    let ffprobe = directory.join(format!("ffprobe{suffix}"));
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let video = temp.path().join("original edition.mkv");
    let screenshot = temp.path().join("screenshot.png");
    let resized = temp.path().join("resized.jpg");
    let replacement = temp.path().join("replacement.mkv");

    run(Command::new(&ffmpeg)
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=96x64:rate=10:duration=2",
            "-vf",
            "select=eq(n\\,0)+eq(n\\,3)+eq(n\\,11)+eq(n\\,19)",
            "-threads:v",
            "1",
            "-fps_mode",
            "passthrough",
            "-c:v",
            "ffv1",
        ])
        .arg(&video));
    let probe = run(Command::new(&ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "V:0",
            "-show_frames",
            "-show_entries",
            "frame=pts",
            "-of",
            "json",
        ])
        .arg(&video));
    let timestamps: Value = serde_json::from_slice(&probe).unwrap();
    let pts: Vec<_> = timestamps["frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|frame| frame["pts"].as_i64().unwrap())
        .collect();
    assert_eq!(pts, [0, 300, 1100, 1900]);

    run(Command::new(&ffmpeg)
        .args(["-hide_banner", "-v", "error", "-nostdin", "-i"])
        .arg(&video)
        .args([
            "-vf",
            "select=eq(n\\,2)",
            "-frames:v",
            "1",
            "-threads:v",
            "1",
            "-pix_fmt",
            "rgba",
        ])
        .arg(&screenshot));
    run(Command::new(&ffmpeg)
        .args(["-hide_banner", "-v", "error", "-nostdin", "-i"])
        .arg(&screenshot)
        .args(["-vf", "scale=144:100", "-frames:v", "1", "-threads:v", "1"])
        .arg(&resized));

    cli(&index, &["init"]);
    cli(&index, &["collection", "create", "cinema"]);
    let ingest = [
        "index",
        "add",
        video.to_str().unwrap(),
        "--video",
        "--collection",
        "cinema",
        "--ffmpeg-dir",
        directory.to_str().unwrap(),
        "--title",
        "Authorized Fixture",
        "--frame-interval-seconds",
        "0",
        "--season",
        "0",
        "--episode",
        "2",
        "--edition",
        "Trailer",
    ];
    let report = cli(&index, &ingest);
    assert_eq!(report["frame_count"], 4);
    assert_eq!(report["changed"], true);
    let catalogue = openlens_core::Index::open_read_only(&index).unwrap();
    let stats = catalogue.collection_stats("cinema").unwrap().unwrap();
    assert_eq!(
        (
            stats.images,
            stats.occurrences,
            stats.videos,
            stats.video_frames
        ),
        (0, 0, 1, 4)
    );
    let default = catalogue.collection_stats("default").unwrap().unwrap();
    assert_eq!((default.videos, default.video_frames), (0, 0));
    drop(catalogue);
    let again = cli(&index, &ingest);
    assert_eq!(again["changed"], false);
    assert_eq!(again["video_id"], report["video_id"]);

    let search = [
        "search",
        screenshot.to_str().unwrap(),
        "--intent",
        "movie",
        "--collection",
        "cinema",
    ];
    let result = cli(&index, &search);
    assert_eq!(result["status"], "match");
    let hit = &result["matches"][0];
    assert_eq!(hit["title"], "Authorized Fixture");
    assert_eq!(hit["season"], 0);
    assert_eq!(hit["episode"], 2);
    assert_eq!(hit["edition"], "Trailer");
    assert_eq!(hit["video_id"], report["video_id"]);
    assert_eq!(hit["pts"], 1100);
    assert_eq!(hit["time_base_numerator"], 1);
    assert_eq!(hit["time_base_denominator"], 1000);
    assert_eq!(hit["timestamp_seconds"], 1.1);
    assert_eq!(hit["verification"], "exact_decoded_rgba8");
    assert!(hit["confidence"].is_null());
    assert!(result["related"].as_array().unwrap().is_empty());
    let resized_result = cli(
        &index,
        &[
            "search",
            resized.to_str().unwrap(),
            "--intent",
            "movie",
            "--collection",
            "cinema",
        ],
    );
    assert_eq!(resized_result["status"], "partial", "{resized_result}");
    assert!(resized_result["matches"].as_array().unwrap().is_empty());
    assert!(
        resized_result["related"]
            .as_array()
            .unwrap()
            .iter()
            .any(|frame| {
                frame["pts"] == 1100
                    && frame["verification"] == "unverified"
                    && frame["confidence"].is_null()
                    && frame["scores"]["pdq_hamming"].is_number()
            }),
        "{resized_result}"
    );
    #[cfg(feature = "daemon")]
    {
        assert_daemon_video_screenshot(&index, &screenshot, &result, &resized, &resized_result);
        assert_daemon_video_import(&index, &video, directory, &screenshot);
    }
    let backup = index.with_file_name("video-backup");
    let restored = index.with_file_name("restored-video-index");
    let exported = cli(&index, &["index", "export", backup.to_str().unwrap()]);
    assert_eq!(
        exported["schema_version"],
        cli(&index, &["index", "stats"])["schema_version"]
    );
    assert_eq!(
        cli(&restored, &["index", "import", backup.to_str().unwrap()]),
        exported
    );
    cli(&restored, &["index", "verify"]);
    assert_eq!(cli(&restored, &search)["matches"], result["matches"]);
    let original_video_bytes = std::fs::read(&video).unwrap();
    let removed = cli(
        &restored,
        &[
            "index",
            "remove",
            video.to_str().unwrap(),
            "--collection",
            "cinema",
            "--yes",
        ],
    );
    assert_eq!(removed["videos"], 1);
    assert_eq!(removed["images"], 0);
    assert_eq!(cli(&restored, &search)["status"], "no_match");
    assert_eq!(std::fs::read(&video).unwrap(), original_video_bytes);
    cli(&restored, &["index", "verify"]);

    let outside = cli(&index, &search[..4]);
    assert_eq!(outside["status"], "no_match");

    let alternate = temp.path().join("theatrical.mkv");
    std::fs::copy(&video, &alternate).unwrap();
    let mut alternate_ingest = ingest;
    alternate_ingest[2] = alternate.to_str().unwrap();
    *alternate_ingest.last_mut().unwrap() = "Theatrical";
    let separate = cli(&index, &alternate_ingest);
    assert_eq!(separate["video_id"], report["video_id"]);
    let multiple = cli(&index, &search);
    let matches = multiple["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 2);
    for edition in ["Theatrical", "Trailer"] {
        assert!(
            matches
                .iter()
                .any(|hit| hit["edition"] == edition && hit["pts"] == 1100)
        );
    }
    *alternate_ingest.last_mut().unwrap() = "Director's cut";
    assert_eq!(cli(&index, &alternate_ingest)["changed"], true);
    assert_eq!(cli(&index, &alternate_ingest)["changed"], false);
    cli(
        &index,
        &[
            "index",
            "remove",
            alternate.to_str().unwrap(),
            "--collection",
            "cinema",
            "--yes",
        ],
    );

    run(Command::new(&ffmpeg)
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:size=96x64:rate=2:duration=1",
            "-threads:v",
            "1",
            "-c:v",
            "ffv1",
        ])
        .arg(&replacement));
    std::fs::copy(&replacement, &video).unwrap();
    let updated = cli(&index, &ingest);
    assert_eq!(updated["changed"], true);
    assert_ne!(updated["video_id"], report["video_id"]);
    assert_eq!(cli(&index, &search)["status"], "no_match");

    for (extension, codec) in [("mp4", "mpeg4"), ("webm", "libvpx-vp9")] {
        let video = temp.path().join(format!("supported.{extension}"));
        let still = temp.path().join(format!("{extension}-still.png"));
        run(Command::new(&ffmpeg)
            .args([
                "-hide_banner",
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=96x64:rate=2:duration=1",
                "-threads:v",
                "1",
                "-c:v",
                codec,
            ])
            .arg(&video));
        run(Command::new(&ffmpeg)
            .args(["-hide_banner", "-v", "error", "-nostdin", "-i"])
            .arg(&video)
            .args(["-frames:v", "1", "-threads:v", "1", "-pix_fmt", "rgba"])
            .arg(&still));
        let indexed = cli(
            &index,
            &[
                "index",
                "add",
                video.to_str().unwrap(),
                "--video",
                "--ffmpeg-dir",
                directory.to_str().unwrap(),
                "--frame-interval-seconds",
                "0",
            ],
        );
        assert_eq!(indexed["frame_count"], 2, "{extension}");
        let found = cli(
            &index,
            &["search", still.to_str().unwrap(), "--intent", "movie"],
        );
        assert!(
            found["matches"]
                .as_array()
                .unwrap()
                .iter()
                .any(|hit| hit["video_id"] == indexed["video_id"] && hit["pts"] == 0),
            "{extension}: {found}"
        );
    }
    cli(&index, &["index", "verify"]);
}

#[cfg(feature = "daemon")]
fn assert_daemon_video_import(index: &Path, video: &Path, tools: &Path, screenshot: &Path) {
    cli(index, &["collection", "create", "imported"]);
    let mut command = loopback::cli(index);
    command
        .args(["serve", "--port", "0", "--ffmpeg-dir"])
        .arg(tools);
    let (_daemon, address) = loopback::launch(command);
    let host = address.to_string();
    let (status, body) = loopback::request(address, &host, "GET", "/v1/capabilities", "", b"");
    assert_eq!(status, 200);
    let capabilities: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(capabilities["video_ingest"], true);

    let post = |input: Value, origin: &str| {
        let headers = format!("Content-Type: application/json\r\n{origin}");
        let (status, body) = loopback::request(
            address,
            &host,
            "POST",
            "/v1/ingest/video",
            &headers,
            &serde_json::to_vec(&input).unwrap(),
        );
        (status, serde_json::from_slice::<Value>(&body).unwrap())
    };
    let (status, result) = post(serde_json::json!({"path": "relative.mkv"}), "");
    assert_eq!(status, 422);
    assert_eq!(result["error"]["code"], "invalid_video_path");
    let input = serde_json::json!({
        "path": video, "collection": "imported", "frame_interval_seconds": 0,
        "title": "Browser import", "season": 0, "episode": 2, "edition": "Preview"
    });
    assert_eq!(
        post(input.clone(), "Origin: https://example.invalid\r\n").0,
        403
    );
    let (status, indexed) = post(input.clone(), "");
    assert_eq!(status, 200, "{indexed}");
    assert_eq!(indexed["frame_count"], 4);
    assert_eq!(indexed["changed"], true);
    assert_eq!(post(input, "").1["changed"], false);
    let result = cli(
        index,
        &[
            "search",
            screenshot.to_str().unwrap(),
            "--intent",
            "movie",
            "--collection",
            "imported",
        ],
    );
    assert_eq!(result["matches"][0]["pts"], 1100);
    assert_eq!(result["matches"][0]["title"], "Browser import");
    assert_eq!(result["matches"][0]["edition"], "Preview");
}

#[cfg(feature = "daemon")]
fn assert_daemon_video_screenshot(
    index: &Path,
    screenshot: &Path,
    expected: &Value,
    resized: &Path,
    resized_expected: &Value,
) {
    let (_daemon, address) = loopback::serve(index);
    let host = address.to_string();
    let body = loopback::upload(&std::fs::read(screenshot).unwrap());
    let headers = "Content-Type: multipart/form-data; boundary=openlens-boundary\r\n";
    let post = |route| loopback::request(address, &host, "POST", route, headers, &body);
    let (status, matched) = post("/v1/search?intent=movie&collection=cinema");
    assert_eq!(status, 200);
    let matched: Value = serde_json::from_slice(&matched).unwrap();
    assert_eq!(matched["intent"], "movie");
    assert_eq!(matched["status"], "match");
    assert_eq!(matched["collection"], "cinema");
    assert_eq!(matched["generation"], expected["generation"]);
    let mut hit = expected["matches"][0].clone();
    hit.as_object_mut().unwrap().remove("path").unwrap();
    assert_eq!(matched["matches"], serde_json::json!([hit]));
    assert_eq!(matched["related"], serde_json::json!([]));

    let resized_body = loopback::upload(&std::fs::read(resized).unwrap());
    let (status, resized_result) = loopback::request(
        address,
        &host,
        "POST",
        "/v1/search?intent=movie&collection=cinema",
        headers,
        &resized_body,
    );
    assert_eq!(status, 200);
    let resized_result: Value = serde_json::from_slice(&resized_result).unwrap();
    assert_eq!(resized_result["status"], "partial");
    assert_eq!(resized_result["matches"], serde_json::json!([]));
    let mut expected_related = resized_expected["related"].clone();
    for hit in expected_related.as_array_mut().unwrap() {
        hit.as_object_mut().unwrap().remove("path").unwrap();
    }
    assert_eq!(resized_result["related"], expected_related);

    let (status, no_match) = post("/v1/search?intent=movie&collection=default");
    assert_eq!(status, 200);
    let no_match: Value = serde_json::from_slice(&no_match).unwrap();
    assert_eq!(no_match["status"], "no_match");
    assert_eq!(no_match["matches"], serde_json::json!([]));
    assert_eq!(post("/v1/search?intent=movie&combine=union").0, 400);

    let (status, accepted) = post("/v1/search?intent=movie&collection=cinema&async=true");
    assert_eq!(status, 202);
    let accepted: Value = serde_json::from_slice(&accepted).unwrap();
    let path = accepted["status_url"].as_str().unwrap();
    let events = format!("{path}/events");
    assert_eq!(
        loopback::request(address, &host, "GET", &events, "", b"").0,
        200
    );
    let (status, completed) = loopback::request(address, &host, "GET", path, "", b"");
    assert_eq!(status, 200);
    let completed: Value = serde_json::from_slice(&completed).unwrap();
    assert_eq!(completed["state"], "finished");
    assert_eq!(completed["result"]["matches"], matched["matches"]);
}
