use std::path::{Path, PathBuf};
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
fn aligns_a_losslessly_trimmed_clip_to_original_pts() {
    let tools = PathBuf::from(std::env::var_os("OPENLENS_TEST_FFMPEG_DIR").unwrap());
    let ffmpeg = tools.join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX));
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let movie = temp.path().join("source.mkv");
    let clip = temp.path().join("clip.mkv");
    let fast = temp.path().join("fast.mkv");
    let slow = temp.path().join("slow.mkv");
    let slightly_fast = temp.path().join("slightly-fast.mkv");
    let absent = temp.path().join("absent.mkv");
    let repeated = temp.path().join("repeated.mkv");
    for (input, path) in [
        ("testsrc=size=144x96:rate=10:duration=1.2", &movie),
        ("testsrc2=size=144x96:rate=10:duration=0.6", &absent),
        ("color=c=black:size=144x96:rate=10:duration=0.6", &repeated),
    ] {
        run(Command::new(&ffmpeg)
            .args([
                "-hide_banner",
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                input,
                "-threads:v",
                "1",
                "-c:v",
                "ffv1",
                "-pix_fmt",
                "yuv444p",
            ])
            .arg(path));
    }
    run(Command::new(&ffmpeg)
        .args(["-hide_banner", "-v", "error", "-nostdin", "-i"])
        .arg(&movie)
        .args([
            "-vf",
            "trim=start_frame=3:end_frame=9,setpts=PTS-STARTPTS",
            "-fps_mode",
            "passthrough",
            "-threads:v",
            "1",
            "-c:v",
            "ffv1",
            "-pix_fmt",
            "yuv444p",
        ])
        .arg(&clip));
    for (path, filter) in [
        (
            &fast,
            "trim=start_frame=3:end_frame=9,select='not(eq(n,2))',settb=1/1000,setpts=(PTS-STARTPTS)/2",
        ),
        (
            &slow,
            "trim=start_frame=3:end_frame=9,settb=1/1000,setpts=2*(PTS-STARTPTS)",
        ),
        (
            &slightly_fast,
            "trim=start_frame=3:end_frame=9,settb=1/1000,setpts=(PTS-STARTPTS)*19/20",
        ),
    ] {
        run(Command::new(&ffmpeg)
            .args(["-hide_banner", "-v", "error", "-nostdin", "-i"])
            .arg(&movie)
            .args([
                "-vf",
                filter,
                "-fps_mode",
                "passthrough",
                "-enc_time_base",
                "1:1000",
                "-threads:v",
                "1",
                "-c:v",
                "ffv1",
                "-pix_fmt",
                "yuv444p",
            ])
            .arg(path));
    }
    cli(&index, &["init"]);
    cli(&index, &["collection", "create", "cinema"]);
    let indexed = cli(
        &index,
        &[
            "index",
            "add",
            movie.to_str().unwrap(),
            "--video",
            "--collection",
            "cinema",
            "--title",
            "Fixture Film",
            "--edition",
            "Theatrical",
            "--frame-interval-seconds",
            "0",
            "--ffmpeg-dir",
            tools.to_str().unwrap(),
        ],
    );
    assert_eq!(indexed["frame_count"], 12);

    let search = |path: &Path, collection: &str| {
        cli(
            &index,
            &[
                "search",
                path.to_str().unwrap(),
                "--intent",
                "video",
                "--collection",
                collection,
                "--ffmpeg-dir",
                tools.to_str().unwrap(),
            ],
        )
    };
    let result = search(&clip, "cinema");
    assert_eq!(result["status"], "match", "{result}");
    assert_eq!(result["query_frames"], 6);
    let hit = &result["matches"][0];
    assert_eq!(hit["video_id"], indexed["video_id"]);
    assert_eq!(hit["title"], "Fixture Film");
    assert_eq!(hit["edition"], "Theatrical");
    assert!(hit.get("episode").is_none());
    assert_eq!(hit["matched_frames"], 6);
    assert_eq!(hit["reference_start_pts"], 300);
    assert_eq!(hit["reference_end_pts"], 800);
    assert_eq!(hit["reference_time_base_numerator"], 1);
    assert_eq!(hit["reference_time_base_denominator"], 1000);
    assert_eq!(hit["timestamp_start_seconds"], 0.3);
    assert_eq!(hit["timestamp_end_seconds"], 0.8);
    assert_eq!(hit["query_start_pts"], 0);
    assert_eq!(hit["query_end_pts"], 500);
    assert_eq!(hit["offset_seconds"], 0.3);
    assert_eq!(hit["reference_seconds_per_query_second"], 1.0);
    assert_eq!(hit["max_alignment_error_ms"], 0.0);
    assert_eq!(hit["verification"], "ordered_exact_decoded_frames");
    assert!(hit["confidence"].is_null());
    for (path, scale, frames, final_query_pts) in [
        (&fast, 2.0, 5, 250),
        (&slow, 0.5, 6, 1000),
        (&slightly_fast, 20.0 / 19.0, 6, 475),
    ] {
        let result = search(path, "cinema");
        assert_eq!(result["status"], "match", "{result}");
        assert_eq!(result["query_frames"], frames, "{result}");
        let hit = &result["matches"][0];
        assert_eq!(hit["video_id"], indexed["video_id"]);
        assert_eq!(hit["title"], "Fixture Film");
        assert_eq!(hit["matched_frames"], frames);
        assert_eq!(hit["reference_start_pts"], 300);
        assert_eq!(hit["reference_end_pts"], 800);
        assert_eq!(hit["query_start_pts"], 0);
        assert_eq!(hit["query_end_pts"], final_query_pts);
        assert_eq!(hit["reference_seconds_per_query_second"], scale);
        assert_eq!(hit["offset_seconds"], 0.3);
        assert_eq!(hit["max_alignment_error_ms"], 0.0);
        assert_eq!(
            hit["verification"],
            "ordered_exact_decoded_frames_time_scaled"
        );
        assert!(hit["confidence"].is_null());
        assert_eq!(search(path, "default")["status"], "no_match");
    }
    assert_eq!(search(&clip, "default")["status"], "no_match");
    assert_eq!(search(&absent, "cinema")["status"], "no_match");
    let ambiguous = search(&repeated, "cinema");
    assert_eq!(ambiguous["status"], "partial");
    assert_eq!(ambiguous["distinct_frames_considered"], 1);
    assert!(ambiguous["matches"].as_array().unwrap().is_empty());
}
