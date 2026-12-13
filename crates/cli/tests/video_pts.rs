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
    ];
    let report = cli(&index, &ingest);
    assert_eq!(report["frame_count"], 4);
    assert_eq!(report["changed"], true);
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
    assert_eq!(hit["video_id"], report["video_id"]);
    assert_eq!(hit["pts"], 1100);
    assert_eq!(hit["time_base_numerator"], 1);
    assert_eq!(hit["time_base_denominator"], 1000);
    assert_eq!(hit["timestamp_seconds"], 1.1);
    assert_eq!(hit["verification"], "exact_decoded_rgba8");
    assert!(hit["confidence"].is_null());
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
